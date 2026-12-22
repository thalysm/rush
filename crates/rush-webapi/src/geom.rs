//! Geometria vinda do layout: `getBoundingClientRect`, `offset*`,
//! `client*`, `scroll*`.
//!
//! As caixas vêm do último layout, entregue pelo embutidor com
//! [`crate::WebRuntime::set_boxes`]. Sem caixa conhecida, os valores são
//! zero (como um elemento ainda não diagramado), exceto o `<html>`, que
//! mede a janela.

use rush_dom::{NodeData, NodeId};
use rush_js::embed as E;
use rush_js::{Runtime, Value};

use crate::dom::{arg, num_arg, R};
use crate::state::{with, BoxRect, State};
use crate::wrap::{this_node, wrap_opt};

/// Caixa do nó no último layout (coordenadas do documento).
pub(crate) fn rect_of(_rt: &Runtime, id: NodeId) -> Option<BoxRect> {
    with(|s| {
        s.geometry_used = true;
        rect_in(s, id)
    })
}

/// Caixa em coordenadas da janela (`getBoundingClientRect`).
fn client_rect(s: &mut State, id: NodeId) -> Option<BoxRect> {
    s.geometry_used = true;
    let mut b = rect_in_sync(s, id)?;
    if !b.fixed {
        b.x -= s.scroll.0;
        b.y -= s.scroll.1;
    }
    Some(b)
}

pub(crate) fn rect_in(s: &State, id: NodeId) -> Option<BoxRect> {
    if Some(id) == s.doc.document_element() {
        return Some(BoxRect {
            x: 0.0,
            y: 0.0,
            w: s.viewport.0,
            h: s.doc_height.max(s.viewport.1),
            fixed: false,
        });
    }
    s.boxes.as_ref().and_then(|(_, m)| m.get(&id).copied())
}

struct FallbackMeasurer;

impl rush_gfx::TextMeasurer for FallbackMeasurer {
    fn advance(&self, text: &str, font: &rush_gfx::FontSpec) -> f32 {
        text.chars().count() as f32 * font.size * 0.55
    }
    fn line_metrics(&self, font: &rush_gfx::FontSpec) -> rush_gfx::LineMetrics {
        rush_gfx::LineMetrics {
            ascent: font.size * 0.85,
            descent: font.size * 0.2,
            line_gap: (font.size * 0.15).max(0.0),
        }
    }
}

fn is_connected_in_doc(doc: &rush_dom::Document, id: NodeId) -> bool {
    let mut cur = Some(id);
    while let Some(n) = cur {
        if n == NodeId::ROOT {
            return true;
        }
        cur = doc.parent(n);
    }
    false
}

fn is_fixed_in_doc(doc: &rush_dom::Document, styles: &rush_style::Styles, mut id: NodeId) -> bool {
    loop {
        if styles
            .get(id)
            .is_some_and(|st| st.position == rush_style::Position::Fixed)
        {
            return true;
        }
        match doc.parent(id) {
            Some(p) if p != NodeId::ROOT => id = p,
            _ => return false,
        }
    }
}

fn needs_sync_layout(s: &State, id: NodeId) -> bool {
    if s.doc.body().is_none() || !is_connected_in_doc(&s.doc, id) {
        return false;
    }
    if s.boxes.is_some() {
        if let Some(last) = s.last_sync_layout {
            if last.elapsed().as_millis() < 120 {
                return false;
            }
        }
    }
    if s.sheets_dirty || s.sync_layout_sheets_gen != s.sheets_gen {
        return true;
    }
    match &s.boxes {
        None => true,
        Some((epoch, _)) => *epoch != s.doc.epoch(),
    }
}

/// Estilos guardados entre layouts síncronos (ver [`sync_styles`]).
pub(crate) struct SyncStyles {
    styles: rush_style::Styles,
    memo: rush_style::StyleMemo,
    /// Documento e posição do diário dele quando os estilos foram feitos.
    doc: (u64, u64),
    /// Janela, tema e geração das folhas.
    key: (u32, u32, bool, u64),
    /// Conjuntos de invalidação das folhas (alcance de cada atributo).
    inv: rush_style::Invalidation,
    /// Subárvores já diagramadas que não mudaram.
    layout_cache: rush_layout::LayoutCache,
}

/// Nós a recalcular pelas mudanças do diário, com as mesmas regras do
/// motor (`Live::invalidate_change`/`invalidate_subtree`): atributo → o
/// alcance dos conjuntos de invalidação (o nó; a subárvore; também os
/// irmãos seguintes); filhos → a subárvore. `None` = recalcular tudo.
fn forced_nodes(
    doc: &rush_dom::Document,
    inv: &rush_style::Invalidation,
    changes: &[rush_dom::Change],
) -> Option<Vec<NodeId>> {
    use rush_dom::Change;
    let n = doc.len();
    // `whole[i]`: a subárvore de `i` inteira já entrou (não percorre de novo).
    let mut whole = vec![false; n];
    let mut mark = vec![false; n];
    let covered = |whole: &[bool], x: NodeId| {
        let mut cur = Some(x);
        while let Some(c) = cur {
            if whole.get(c.index()).copied().unwrap_or(false) {
                return true;
            }
            cur = doc.parent(c);
        }
        false
    };
    let subtree = |whole: &mut Vec<bool>, mark: &mut Vec<bool>, x: NodeId| {
        if x.index() >= n || covered(whole, x) {
            return;
        }
        whole[x.index()] = true;
        mark[x.index()] = true;
        for d in doc.descendants(x) {
            if let Some(m) = mark.get_mut(d.index()) {
                *m = true;
            }
        }
    };
    // `:has()` no sujeito: ancestrais e irmãos anteriores do nó.
    let has_context = |mark: &mut Vec<bool>, node: NodeId| {
        let mut cur = Some(node);
        while let Some(c) = cur {
            let mut sib = doc.prev_element_sibling(c);
            while let Some(x) = sib {
                if let Some(m) = mark.get_mut(x.index()) {
                    *m = true;
                }
                sib = doc.prev_element_sibling(x);
            }
            cur = doc.parent(c);
            if let Some(m) = cur.and_then(|p| mark.get_mut(p.index())) {
                *m = true;
            }
        }
    };
    for c in changes {
        let ancestors = match c {
            Change::Attr { node, detail, .. } => inv
                .attr_reaches_ancestors(detail.as_deref())
                .then_some(*node),
            Change::Subtree(node) | Change::Children(node) => {
                inv.children_reach_ancestors().then_some(*node)
            }
            Change::Full => None,
        };
        if let Some(node) = ancestors {
            has_context(&mut mark, node);
        }
        match c {
            Change::Full => return None,
            Change::Attr { node, detail, .. } => {
                let node = *node;
                match inv.scope(detail.as_deref()) {
                    rush_style::Scope::Document => return None,
                    rush_style::Scope::Node => {
                        if let Some(m) = mark.get_mut(node.index()) {
                            *m = true;
                        }
                    }
                    rush_style::Scope::Subtree => subtree(&mut whole, &mut mark, node),
                    rush_style::Scope::Siblings => {
                        subtree(&mut whole, &mut mark, node);
                        let mut sib = doc.next_element_sibling(node);
                        while let Some(x) = sib {
                            subtree(&mut whole, &mut mark, x);
                            sib = doc.next_element_sibling(x);
                        }
                    }
                }
            }
            Change::Subtree(node) => subtree(&mut whole, &mut mark, *node),
            Change::Children(node) if inv.children_flip_deep_has(doc, *node) => return None,
            Change::Children(node) if inv.children_reach_subtrees() => {
                subtree(&mut whole, &mut mark, *node)
            }
            Change::Children(node) => {
                for x in std::iter::once(*node).chain(doc.element_children(*node)) {
                    if let Some(m) = mark.get_mut(x.index()) {
                        *m = true;
                    }
                }
            }
        }
    }
    let out: Vec<NodeId> = (0..n)
        .filter(|&i| mark[i])
        .map(|i| NodeId(i as u32))
        .collect();
    // Metade do documento ou mais: a cascata inteira sai mais barata.
    (out.len() <= n / 2).then_some(out)
}

/// Estilos para o layout síncrono. Leituras de geometria em sequência (um
/// carrossel medindo os cartões a cada troca) refaziam a cascata inteira;
/// agora só o que mudou desde a última é recalculado, e o cache de layout
/// guarda as subárvores que não mudaram. Deixa os estilos em
/// `s.sync_styles`.
fn sync_styles(s: &mut State, ctx: &rush_style::StyleContext) {
    let key = (
        ctx.viewport_w.to_bits(),
        ctx.viewport_h.to_bits(),
        ctx.dark,
        s.sheets_gen,
    );
    let doc = &s.doc;
    let mut old_inv = None;
    if let Some(mut c) = s.sync_styles.take() {
        let forced = (c.key == key && c.doc.0 == doc.serial())
            .then(|| doc.changes_since(c.doc.1))
            .flatten()
            .and_then(|ch| forced_nodes(doc, &c.inv, ch));
        if let Some(forced) = forced {
            let changed =
                rush_style::restyle(doc, &s.sheets, ctx, &mut c.styles, &mut c.memo, &forced);
            c.layout_cache.invalidate_nodes(doc, &forced);
            let moved: Vec<NodeId> = changed.into_iter().map(|(n, _)| n).collect();
            c.layout_cache.invalidate_nodes(doc, &moved);
            c.doc.1 = doc.journal_pos();
            s.sync_styles = Some(c);
            return;
        }
        if c.key.3 == key.3 {
            old_inv = Some(c.inv);
        }
    }
    let (styles, memo) = rush_style::compute_styles_memo(doc, &s.sheets, ctx);
    let inv = old_inv.unwrap_or_else(|| rush_style::Invalidation::new(&s.sheets));
    s.sync_styles = Some(Box::new(SyncStyles {
        styles,
        memo,
        doc: (doc.serial(), doc.journal_pos()),
        key,
        inv,
        layout_cache: rush_layout::LayoutCache::new(),
    }));
}

/// `id` ou um ancestral não gera caixa (`display: none`) nos estilos do
/// layout síncrono.
fn hidden_in_sync_styles(s: &State, id: NodeId) -> bool {
    let Some(c) = s.sync_styles.as_ref() else {
        return false;
    };
    let mut cur = Some(id);
    while let Some(n) = cur {
        if s.doc.element(n).is_some()
            && c.styles
                .get(n)
                .is_some_and(|st| st.display == rush_style::Display::None)
        {
            return true;
        }
        cur = s.doc.parent(n);
    }
    false
}

/// Layout síncrono. Com `want`, se o elemento não gera caixa
/// (`display: none` nele ou num ancestral) devolve `false` sem diagramar:
/// o framer-motion mede a "pílula" de uma barra de navegação escondida a
/// cada render, e cada leitura refazia o layout da página (~200 ms).
fn flush_sync_layout_for(s: &mut State, want: Option<NodeId>) -> bool {
    let t0 = std::time::Instant::now();
    crate::sheets::ensure(s);
    let (width, height) = s.viewport;
    let ctx = rush_style::StyleContext {
        viewport_w: width,
        viewport_h: height,
        dark: s.dark,
    };
    sync_styles(s, &ctx);
    if want.is_some_and(|id| hidden_in_sync_styles(s, id)) {
        return false;
    }
    let Some(mut c) = s.sync_styles.take() else {
        return false;
    };
    let elements: Vec<NodeId> = s
        .doc
        .descendants(NodeId::ROOT)
        .filter(|&n| matches!(s.doc.data(n), NodeData::Element(_)))
        .collect();
    // As caixas saem como âncoras numa cópia: os estilos guardados ficam
    // iguais aos da cascata, para o próximo recálculo parcial comparar.
    let mut styles = c.styles.clone();
    for &n in &elements {
        let visible = styles
            .get(n)
            .is_some_and(|st| st.display != rush_style::Display::None);
        if visible {
            if let Some(st) = styles.get_mut(n) {
                st.anchor = true;
            }
        }
    }
    let empty_images = std::collections::HashMap::new();
    let mut tree = rush_layout::layout_with_cache(
        &s.doc,
        &styles,
        width,
        height,
        &FallbackMeasurer,
        &empty_images,
        None,
        [0.0, 0.0],
        &s.box_scrolls,
        Some(&mut c.layout_cache),
    );
    let mut boxes = std::collections::HashMap::new();
    for l in std::mem::take(&mut tree.links) {
        if let Some(n) = rush_style::anchor_node(&l.href) {
            let fixed = is_fixed_in_doc(&s.doc, &styles, n);
            boxes.insert(
                n,
                BoxRect {
                    x: l.rect.x,
                    y: l.rect.y,
                    w: l.rect.w,
                    h: l.rect.h,
                    fixed,
                },
            );
        }
    }
    s.sync_styles = Some(c);
    note_scroll_boxes(s, &tree.scrolls);
    let epoch = s.doc.epoch();
    s.boxes = Some((epoch, boxes));
    s.sync_layout_sheets_gen = s.sheets_gen;
    s.last_sync_layout = Some(std::time::Instant::now());
    s.doc_height = tree.height;
    s.stats.sync_layouts += 1;
    s.stats.sync_layout_ms += t0.elapsed().as_secs_f64() * 1000.0;
    true
}

/// Como `rect_in`, mas força um layout síncrono leve quando o elemento está
/// conectado ao documento e ainda não tem caixa atualizada (ex.: componente
/// recém-inserido lendo `clientWidth`).
pub(crate) fn rect_in_sync(s: &mut State, id: NodeId) -> Option<BoxRect> {
    if Some(id) == s.doc.document_element() {
        return rect_in(s, id);
    }
    if let Some(b) = s.boxes.as_ref().and_then(|(_, m)| m.get(&id).copied()) {
        return Some(b);
    }
    if needs_sync_layout(s, id) {
        let t0 = std::time::Instant::now();
        if !flush_sync_layout_for(s, Some(id)) {
            // Sem caixa: as próximas leituras na mesma época não refazem
            // nada (`needs_sync_layout` compara a época das caixas).
            if let Some((epoch, _)) = s.boxes.as_mut() {
                *epoch = s.doc.epoch();
            }
            if debug_geometry() {
                eprintln!(
                    "[geom] <{}> sem caixa (display: none): {:.1} ms",
                    s.doc.tag(id).unwrap_or("?"),
                    t0.elapsed().as_secs_f64() * 1000.0
                );
            }
            return None;
        }
        if debug_geometry() {
            let class = s
                .doc
                .element(id)
                .and_then(|e| e.attr("class"))
                .unwrap_or("");
            eprintln!(
                "[geom] layout síncrono por <{} class=\"{}\">: {:.1} ms, caixa {}",
                s.doc.tag(id).unwrap_or("?"),
                &class[..class.len().min(60)],
                t0.elapsed().as_secs_f64() * 1000.0,
                s.boxes.as_ref().is_some_and(|(_, m)| m.contains_key(&id)),
            );
        }
        return s.boxes.as_ref().and_then(|(_, m)| m.get(&id).copied());
    }
    None
}

/// `RUSH_DEBUG_GEOMETRY=1`: cada layout síncrono pedido pelo JS no stderr.
fn debug_geometry() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_DEBUG_GEOMETRY").is_some())
}

fn make_rect(rt: &mut Runtime, x: f32, y: f32, w: f32, h: f32) -> Value {
    let proto = rt
        .get(rt.global(), "DOMRect")
        .ok()
        .and_then(|c| rt.get(c, "prototype").ok())
        .filter(|p| p.is_object());
    let o = match proto {
        Some(p) => E::new_object_with_proto(rt, p),
        None => rt.new_object(),
    };
    let (x, y, w, h) = (x as f64, y as f64, w as f64, h as f64);
    for (k, v) in [
        ("x", x),
        ("y", y),
        ("width", w),
        ("height", h),
        ("top", y.min(y + h)),
        ("left", x.min(x + w)),
        ("right", x.max(x + w)),
        ("bottom", y.max(y + h)),
    ] {
        E::define_value(rt, o, k, Value::Number(v), true);
    }
    o
}

fn bounding_rect(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let b = with(|s| client_rect(s, id)).unwrap_or_default();
    Ok(make_rect(rt, b.x, b.y, b.w, b.h))
}

fn client_rects(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let b = with(|s| client_rect(s, id));
    let items: Vec<Value> = match b {
        Some(b) => vec![make_rect(rt, b.x, b.y, b.w, b.h)],
        None => Vec::new(),
    };
    Ok(rt.new_array(&items))
}

fn is_root_scroller(s: &State, id: NodeId) -> bool {
    Some(id) == s.doc.document_element() || Some(id) == s.doc.body()
}

macro_rules! dim {
    ($name:ident, |$s:ident, $id:ident, $b:ident| $e:expr) => {
        fn $name(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
            let $id = this_node(rt, this)?;
            let v = with(|$s| {
                $s.geometry_used = true;
                let $b = rect_in_sync($s, $id).unwrap_or_default();
                $e
            });
            Ok(Value::Number((v as f64).round()))
        }
    };
}

dim!(offset_width, |s, id, b| b.w);
dim!(offset_height, |s, id, b| b.h);
dim!(offset_left, |s, id, b| {
    let p = offset_parent_of(s, id)
        .and_then(|p| rect_in(s, p))
        .unwrap_or_default();
    b.x - p.x
});
dim!(offset_top, |s, id, b| {
    let p = offset_parent_of(s, id)
        .and_then(|p| rect_in(s, p))
        .unwrap_or_default();
    b.y - p.y
});
dim!(client_width, |s, id, b| {
    if Some(id) == s.doc.document_element() {
        s.viewport.0
    } else {
        s.scroll_boxes.get(&id).map_or(b.w, |e| e.client[0])
    }
});
dim!(client_height, |s, id, b| {
    if Some(id) == s.doc.document_element() {
        s.viewport.1
    } else {
        s.scroll_boxes.get(&id).map_or(b.h, |e| e.client[1])
    }
});
dim!(scroll_width, |s, id, b| if is_root_scroller(s, id) {
    s.viewport.0
} else {
    content_extent(s, id, b)[0]
});
dim!(scroll_height, |s, id, b| if is_root_scroller(s, id) {
    s.doc_height.max(s.viewport.1)
} else {
    content_extent(s, id, b)[1]
});

/// Tamanho do conteúdo de um elemento (`scrollWidth`/`scrollHeight`): o da
/// caixa rolável, ou até onde vão as caixas dos descendentes (um acordeão
/// com `height: 0` mede assim a altura que vai abrir).
fn content_extent(s: &State, id: NodeId, b: BoxRect) -> [f32; 2] {
    if let Some(e) = s.scroll_boxes.get(&id) {
        return [e.client[0] + e.max[0], e.client[1] + e.max[1]];
    }
    let (mut right, mut bottom) = (b.x + b.w, b.y + b.h);
    if let Some((_, boxes)) = s.boxes.as_ref() {
        let mut stack: Vec<NodeId> = s.doc.children(id).collect();
        while let Some(n) = stack.pop() {
            let Some(r) = boxes.get(&n) else { continue };
            if r.fixed != b.fixed {
                continue;
            }
            right = right.max(r.x + r.w);
            bottom = bottom.max(r.y + r.h);
            // O que passa da borda de uma caixa rolável não conta.
            if !s.scroll_boxes.contains_key(&n) {
                stack.extend(s.doc.children(n));
            }
        }
    }
    [right - b.x, bottom - b.y]
}

fn offset_parent_of(s: &State, id: NodeId) -> Option<NodeId> {
    let mut cur = s.doc.parent(id);
    while let Some(c) = cur {
        if s.doc.is_tag(c, "body") {
            return Some(c);
        }
        if let Some(st) = s
            .doc
            .element(c)
            .and_then(|e| e.attr("style"))
            .filter(|st| st.contains("position"))
        {
            if !st.contains("static") {
                return Some(c);
            }
        }
        cur = s.doc.parent(c);
    }
    None
}

fn offset_parent(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let p = with(|s| offset_parent_of(s, id));
    Ok(wrap_opt(rt, p))
}

fn zero(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Number(0.0))
}

fn scroll_of(s: &State, id: NodeId) -> [f32; 2] {
    if is_root_scroller(s, id) {
        [s.scroll.0, s.scroll.1]
    } else {
        s.box_scrolls.get(&id).copied().unwrap_or_default()
    }
}

fn scroll_top(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| scroll_of(s, id)[1]) as f64))
}

fn scroll_left(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| scroll_of(s, id)[0]) as f64))
}

fn set_scroll_top(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let y = num_arg(rt, args, 0)? as f32;
    with(|s| {
        let [x, _] = scroll_of(s, id);
        scroll_element(s, id, x, y);
    });
    Ok(Value::Undefined)
}

fn set_scroll_left(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let x = num_arg(rt, args, 0)? as f32;
    with(|s| {
        let [_, y] = scroll_of(s, id);
        scroll_element(s, id, x, y);
    });
    Ok(Value::Undefined)
}

/// Rola um elemento (ou a página, no elemento raiz).
fn scroll_element(s: &mut State, id: NodeId, x: f32, y: f32) {
    if is_root_scroller(s, id) {
        request_scroll(s, x, y);
        return;
    }
    s.geometry_used = true;
    if rect_in_sync(s, id).is_none() {
        return;
    }
    let ok = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let mut to = [ok(x), ok(y)];
    let current = s
        .boxes
        .as_ref()
        .is_some_and(|(epoch, _)| *epoch == s.doc.epoch());
    // Com o layout em dia, o limite é conhecido. Se o documento mudou depois
    // dele (`append` e `scrollTop = scrollHeight`, como num bate-papo), quem
    // limita é o próximo layout.
    if current {
        let Some(e) = s.scroll_boxes.get(&id) else {
            return;
        };
        to = [to[0].min(e.max[0]), to[1].min(e.max[1])];
    }
    if move_box(s, id, to) {
        s.box_scroll_requests.retain(|(n, _)| *n != id);
        s.box_scroll_requests.push((id, to));
    }
}

/// Registra a rolagem de uma caixa e desloca a geometria do conteúdo dela.
/// `false` se nada mudou.
pub(crate) fn move_box(s: &mut State, id: NodeId, to: [f32; 2]) -> bool {
    let from = s.box_scrolls.get(&id).copied().unwrap_or_default();
    if (from[0] - to[0]).abs() < 0.01 && (from[1] - to[1]).abs() < 0.01 {
        return false;
    }
    s.box_scrolls.insert(id, to);
    if !s.box_scroll_events.contains(&id) {
        s.box_scroll_events.push(id);
    }
    if let Some((_, boxes)) = s.boxes.as_mut() {
        let fixed = boxes.get(&id).is_some_and(|b| b.fixed);
        for n in s.doc.descendants(id) {
            if n == id {
                continue;
            }
            if let Some(b) = boxes.get_mut(&n).filter(|b| b.fixed == fixed) {
                b.x += from[0] - to[0];
                b.y += from[1] - to[1];
            }
        }
    }
    true
}

/// Caixas roláveis de um layout recém-feito.
pub(crate) fn note_scroll_boxes(s: &mut State, scrolls: &[rush_layout::ScrollBox]) {
    s.scroll_boxes.clear();
    let pending = std::mem::take(&mut s.box_scrolls);
    for b in scrolls {
        s.scroll_boxes.insert(
            b.node,
            crate::state::ScrollExtent {
                client: [b.rect.w, b.rect.h],
                max: b.max,
            },
        );
        s.box_scrolls.insert(b.node, b.scroll);
    }
    // O que a página pediu e ainda não foi entregue continua valendo.
    for (n, _) in &s.box_scroll_requests {
        if let Some(v) = pending.get(n) {
            s.box_scrolls.entry(*n).or_insert(*v);
        }
    }
}

pub(crate) fn request_scroll(s: &mut State, x: f32, y: f32) {
    // Além do fim conhecido e com o documento mudado desde o layout: pode
    // haver mais página agora (conteúdo criado logo antes de rolar).
    if y > s.doc_height - s.viewport.1
        && s.boxes
            .as_ref()
            .is_some_and(|(epoch, _)| *epoch != s.doc.epoch())
    {
        flush_sync_layout_for(s, None);
    }
    let max_y = (s.doc_height - s.viewport.1).max(0.0);
    let x = if x.is_finite() { x.max(0.0) } else { 0.0 };
    let y = if y.is_finite() {
        y.clamp(0.0, max_y.max(y.min(0.0)))
    } else {
        0.0
    };
    s.scroll = (x, y);
    s.scroll_request = Some((x, y));
}

/// `scrollTo(x, y)` ou `scrollTo({top, left})` (também `window.scrollTo`).
pub(crate) fn scroll_args(
    rt: &mut Runtime,
    args: &[Value],
    cur: (f32, f32),
) -> Result<(f32, f32), Value> {
    let a0 = arg(args, 0);
    if a0.is_object() {
        let left = rt.get(a0, "left").map_err(|e| e.value)?;
        let top = rt.get(a0, "top").map_err(|e| e.value)?;
        let x = if left.is_undefined() {
            cur.0
        } else {
            rt.to_f64(left).map_err(|e| e.value)? as f32
        };
        let y = if top.is_undefined() {
            cur.1
        } else {
            rt.to_f64(top).map_err(|e| e.value)? as f32
        };
        return Ok((x, y));
    }
    let x = num_arg(rt, args, 0)? as f32;
    let y = num_arg(rt, args, 1)? as f32;
    Ok((x, y))
}

fn el_scroll_to(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let cur = with(|s| scroll_of(s, id));
    let (x, y) = scroll_args(rt, args, (cur[0], cur[1]))?;
    with(|s| scroll_element(s, id, x, y));
    Ok(Value::Undefined)
}

fn el_scroll_by(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let (dx, dy) = scroll_args(rt, args, (0.0, 0.0))?;
    with(|s| {
        let [x, y] = scroll_of(s, id);
        scroll_element(s, id, x + dx, y + dy);
    });
    Ok(Value::Undefined)
}

/// Onde o elemento deve parar na área visível (`scrollIntoView`).
#[derive(Clone, Copy, PartialEq)]
enum Align {
    Start,
    Center,
    End,
    Nearest,
}

impl Align {
    fn read(rt: &mut Runtime, o: Value, key: &str, default: Align) -> Result<Align, Value> {
        let v = rt.get(o, key).map_err(|e| e.value)?;
        if v.is_undefined() {
            return Ok(default);
        }
        let t = rt.to_rust_string(v).map_err(|e| e.value)?;
        Ok(match t.as_str() {
            "start" => Align::Start,
            "center" => Align::Center,
            "end" => Align::End,
            "nearest" => Align::Nearest,
            _ => default,
        })
    }

    /// Quanto rolar para levar `at..at + len` à área `0..view`.
    fn delta(self, at: f32, len: f32, view: f32) -> f32 {
        match self {
            Align::Start => at,
            Align::Center => at + (len - view) / 2.0,
            Align::End => at + len - view,
            Align::Nearest => {
                let (a, b) = (at, at + len - view);
                if (a >= 0.0 && b <= 0.0) || (a <= 0.0 && b >= 0.0) {
                    0.0
                } else if a.abs() < b.abs() {
                    a
                } else {
                    b
                }
            }
        }
    }
}

fn scroll_into_view(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let a0 = arg(args, 0);
    let (mut block, mut inline) = (Align::Start, Align::Nearest);
    if a0.is_object() {
        block = Align::read(rt, a0, "block", block)?;
        inline = Align::read(rt, a0, "inline", inline)?;
    } else if matches!(a0, Value::Bool(false)) {
        block = Align::End;
    }
    with(|s| {
        s.geometry_used = true;
        if rect_in_sync(s, id).is_none() {
            return;
        }
        // De dentro para fora: cada caixa rolável, depois a página.
        let mut cur = s.doc.parent(id);
        while let Some(p) = cur {
            cur = s.doc.parent(p);
            let Some(e) = s.scroll_boxes.get(&p).copied() else {
                continue;
            };
            let (Some(b), Some(o)) = (rect_in(s, id), rect_in(s, p)) else {
                continue;
            };
            let [x, y] = scroll_of(s, p);
            let dx = inline.delta(b.x - o.x, b.w, e.client[0]);
            let dy = block.delta(b.y - o.y, b.h, e.client[1]);
            let to = [
                (x + dx).clamp(0.0, e.max[0]),
                (y + dy).clamp(0.0, e.max[1]),
            ];
            scroll_element(s, p, to[0], to[1]);
        }
        if let Some(b) = rect_in(s, id).filter(|b| !b.fixed) {
            let (x, y) = s.scroll;
            let dy = block.delta(b.y - y, b.h, s.viewport.1);
            request_scroll(s, x, y + dy);
        }
    });
    Ok(Value::Undefined)
}

/// `innerText` aproximado: texto sem `<script>`/`<style>`, com espaços
/// colapsados e quebras nos blocos comuns.
pub(crate) fn inner_text(s: &State, id: NodeId) -> String {
    fn walk(s: &State, id: NodeId, out: &mut String) {
        for c in s.doc.children(id) {
            match s.doc.data(c) {
                NodeData::Text(t) => {
                    for w in t.split_ascii_whitespace() {
                        if !out.is_empty() && !out.ends_with([' ', '\n']) {
                            out.push(' ');
                        }
                        out.push_str(w);
                    }
                    if t.ends_with(|c: char| c.is_ascii_whitespace())
                        && !out.ends_with([' ', '\n'])
                        && !out.is_empty()
                    {
                        out.push(' ');
                    }
                }
                NodeData::Element(e) => {
                    let tag = &*e.tag;
                    if matches!(tag, "script" | "style" | "template" | "noscript") {
                        continue;
                    }
                    if tag == "br" {
                        while out.ends_with(' ') {
                            out.pop();
                        }
                        out.push('\n');
                        continue;
                    }
                    let block = matches!(
                        tag,
                        "div"
                            | "p"
                            | "li"
                            | "ul"
                            | "ol"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                            | "section"
                            | "article"
                            | "header"
                            | "footer"
                            | "tr"
                            | "table"
                            | "nav"
                            | "main"
                            | "aside"
                            | "form"
                            | "blockquote"
                            | "pre"
                    );
                    if block && !out.is_empty() && !out.ends_with('\n') {
                        while out.ends_with(' ') {
                            out.pop();
                        }
                        out.push('\n');
                    }
                    walk(s, c, out);
                    if block && !out.ends_with('\n') {
                        while out.ends_with(' ') {
                            out.pop();
                        }
                        out.push('\n');
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = String::new();
    walk(s, id, &mut out);
    out.trim().to_string()
}

pub(crate) fn install(rt: &mut Runtime, element: Value, html: Value) {
    let acc = |rt: &mut Runtime,
               p: Value,
               n: &str,
               g: rush_js::NativeFn,
               set: Option<rush_js::NativeFn>| {
        E::define_accessor(rt, p, n, Some(g), set);
    };
    rt.define_function(element, "getBoundingClientRect", bounding_rect, 0);
    rt.define_function(element, "getClientRects", client_rects, 0);
    rt.define_function(element, "scrollIntoView", scroll_into_view, 0);
    rt.define_function(element, "scrollTo", el_scroll_to, 2);
    rt.define_function(element, "scroll", el_scroll_to, 2);
    rt.define_function(element, "scrollBy", el_scroll_by, 2);
    acc(rt, element, "clientWidth", client_width, None);
    acc(rt, element, "clientHeight", client_height, None);
    acc(rt, element, "clientTop", zero, None);
    acc(rt, element, "clientLeft", zero, None);
    acc(rt, element, "scrollWidth", scroll_width, None);
    acc(rt, element, "scrollHeight", scroll_height, None);
    acc(rt, element, "scrollTop", scroll_top, Some(set_scroll_top));
    acc(
        rt,
        element,
        "scrollLeft",
        scroll_left,
        Some(set_scroll_left),
    );
    acc(rt, html, "offsetWidth", offset_width, None);
    acc(rt, html, "offsetHeight", offset_height, None);
    acc(rt, html, "offsetLeft", offset_left, None);
    acc(rt, html, "offsetTop", offset_top, None);
    acc(rt, html, "offsetParent", offset_parent, None);
}
