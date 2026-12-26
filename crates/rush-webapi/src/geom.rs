//! Geometria vinda do layout: `getBoundingClientRect`, `offset*`,
//! `client*`, `scroll*`.
//!
//! As caixas vêm do último layout, entregue pelo embutidor com
//! [`crate::WebRuntime::set_boxes`]. Sem caixa conhecida, os valores são
//! zero (como um elemento ainda não diagramado), exceto o `<html>`, que
//! mede a janela.

use std::sync::Arc;

use rush_dom::NodeId;
use rush_js::embed as E;
use rush_js::{Runtime, Value};
use rush_style::anim::{self, Prop};
use rush_style::registered::{changed, with_animated, Animated};
use rush_style::{part, ComputedStyle};

use crate::dom::{arg, num_arg, R};
use crate::motion::{self, Behavior};
use crate::state::{with, BoxRect, BoxScroll, State};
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
    let b = box_in_sync(s, id)?;
    Some(to_window(s, id, b))
}

/// De coordenadas do documento para as da janela.
fn to_window(s: &State, id: NodeId, mut b: BoxRect) -> BoxRect {
    if !b.fixed {
        let [dx, dy] = unlaid_scroll(s, id);
        b.x -= s.scroll.0 + dx;
        b.y -= s.scroll.1 + dy;
    }
    b
}

/// Como `getBoundingClientRect`, com as caixas do último layout (não pede um
/// novo).
pub(crate) fn shown_rect(s: &State, id: NodeId) -> Option<BoxRect> {
    rect_in(s, id).map(|b| to_window(s, id, b))
}

/// [`shown_rect`] sem as bordas: a área que o `overflow` deixa ver.
pub(crate) fn padding_box(s: &State, id: NodeId) -> Option<BoxRect> {
    let mut b = shown_rect(s, id)?;
    if let Some(st) = s.styles().and_then(|x| x.get(id)) {
        let [t, r, btm, l] = [0, 1, 2, 3].map(|i| border(st, i));
        b.x += l;
        b.y += t;
        b.w = (b.w - l - r).max(0.0);
        b.h = (b.h - t - btm).max(0.0);
    }
    Some(b)
}

/// Os `sticky` do último layout, com os deslocamentos da rolagem em `at`.
#[derive(Default)]
pub struct StuckAt {
    stuck: rush_layout::sticky::Stuck,
    /// Janela para a qual valem os deslocamentos (`None`: a calcular).
    at: Option<[f32; 4]>,
}

impl From<rush_layout::sticky::Stuck> for StuckAt {
    fn from(stuck: rush_layout::sticky::Stuck) -> Self {
        StuckAt { stuck, at: None }
    }
}

/// Os `sticky` com a página e as caixas roladas como estão agora.
pub(crate) fn stuck_now(s: &State) -> std::cell::Ref<'_, rush_layout::sticky::Stuck> {
    let view = [s.scroll.0, s.scroll.1, s.viewport.0, s.viewport.1];
    let stale = {
        let c = s.stuck.borrow();
        !c.stuck.is_empty() && c.at != Some(view)
    };
    if stale {
        let c = &mut *s.stuck.borrow_mut();
        let [x, y, w, h] = view;
        c.stuck.scrolled(rush_gfx::Rect::new(x, y, w, h), &|n| {
            let to = scroll_pos(s, n);
            let laid = s.box_scrolls.get(&n).map_or([0.0; 2], |b| b.boxed);
            [to[0] - laid[0], to[1] - laid[1]]
        });
        c.at = Some(view);
    }
    std::cell::Ref::map(s.stuck.borrow(), |c| &c.stuck)
}

/// Uma caixa rolou: os `sticky` dela mudam de lugar.
pub(crate) fn unstick(s: &mut State) {
    s.stuck.get_mut().at = None;
}

/// Alguma caixa rolou pelo JS desde que as caixas foram medidas?
pub(crate) fn rolled_unlaid(s: &State) -> bool {
    let mut boxes = s.box_scrolls.iter();
    boxes.any(|(&n, b)| scroll_pos(s, n) != b.boxed)
}

/// Quanto as caixas em volta de `id` já rolaram (pelo JS) desde que as
/// caixas foram medidas.
pub(crate) fn unlaid_scroll(s: &State, id: NodeId) -> [f32; 2] {
    let mut d = [0.0; 2];
    if s.box_scrolls.is_empty() {
        return d;
    }
    let mut cur = s.doc.parent(id);
    while let Some(n) = cur {
        if let Some(b) = s.box_scrolls.get(&n) {
            let to = scroll_pos(s, n);
            d[0] += to[0] - b.boxed[0];
            d[1] += to[1] - b.boxed[1];
        }
        cur = s.doc.parent(n);
    }
    d
}

/// Caixa em coordenadas do documento, onde ela aparece: a de um `sticky`
/// acompanha a rolagem, e as transformações em curso contam.
pub(crate) fn rect_in(s: &State, id: NodeId) -> Option<BoxRect> {
    stuck_rect(s, id).map(|b| placed(s, id, b))
}

/// Caixa sem as transformações em curso, com a rolagem do `sticky`.
fn stuck_rect(s: &State, id: NodeId) -> Option<BoxRect> {
    let mut b = flow_rect(s, id)?;
    let [dx, dy] = stuck_now(s).shift(id, b.fixed);
    b.x += dx;
    b.y += dy;
    Some(b)
}

/// As caixas do motor não contam a transformação de quem tem camada
/// própria (ela muda sem layout); ela está em `s.moves`.
fn floats(s: &State, id: NodeId) -> bool {
    !s.boxes_own && s.moves.contains_key(&id)
}

/// `b`, caixa de `id` (ou dentro dele), pelas transformações dele e de quem
/// o contém.
pub(crate) fn placed(s: &State, id: NodeId, mut b: BoxRect) -> BoxRect {
    if s.boxes_own || s.moves.is_empty() {
        return b;
    }
    let mut up = Some(id);
    while let Some(n) = up {
        if let Some(t) = s.moves.get(&n) {
            let r = t.map_rect(&rush_gfx::Rect::new(b.x, b.y, b.w, b.h));
            (b.x, b.y, b.w, b.h) = (r.x, r.y, r.w, r.h);
        }
        up = s.doc.flat_parent(n);
    }
    b
}

/// Como [`placed`], para perguntar por muitos: `near` guarda quem já subiu.
pub(crate) fn placed_by(s: &State, near: &rush_dom::Near, id: NodeId, mut b: BoxRect) -> BoxRect {
    if s.boxes_own || s.moves.is_empty() {
        return b;
    }
    let mut up = Some(id);
    let moved = |n: NodeId| s.moves.contains_key(&n);
    while let Some(n) = up.and_then(|n| near.find(&s.doc, n, moved)) {
        let r = s.moves[&n].map_rect(&rush_gfx::Rect::new(b.x, b.y, b.w, b.h));
        (b.x, b.y, b.w, b.h) = (r.x, r.y, r.w, r.h);
        up = s.doc.flat_parent(n);
    }
    b
}

/// As transformações das camadas do motor neste instante.
pub(crate) fn set_moves(s: &mut State, moves: rush_dom::NodeMap<rush_gfx::Affine>) {
    if moves != s.moves {
        s.moves = moves;
        s.moved_pending = true;
    }
}

/// Tamanho da caixa de `n` no layout (para as porcentagens de `translate`).
pub(crate) fn raw_size(s: &State, n: NodeId) -> (f32, f32) {
    untransformed(s, n).map_or((0.0, 0.0), |[w, h]| (w, h))
}

/// O estilo de `n` com o que as animações mostram agora.
pub(crate) fn shown_style(s: &State, n: NodeId) -> Option<std::sync::Arc<ComputedStyle>> {
    let mut st = s.styles()?.shared(n)?;
    if s.anims.tracks.contains_key(&n) {
        let size = flow_rect(s, n).map_or((0.0, 0.0), |b| (b.w, b.h));
        for (p, v) in s.anims.shown(n, &st, size) {
            anim::write(p, std::sync::Arc::make_mut(&mut st), &v);
        }
    }
    Some(st)
}

/// Mudar `p` move caixas?
fn moves_box(p: &Prop) -> bool {
    turns(p) || !p.is_patchable()
}

fn turns(p: &Prop) -> bool {
    matches!(
        p,
        Prop::Transform | Prop::Translate | Prop::Scale | Prop::Rotate
    )
}

/// O script mexeu nas animações de `n`, que mostram `props`.
pub(crate) fn tracks_changed(s: &mut State, n: NodeId, props: &[Prop]) {
    if !props.iter().any(moves_box) {
        return;
    }
    if part::split(n).is_some() {
        // A caixa de um pseudo-elemento não tem como ser medida.
        s.anim_boxes |= props.iter().any(|p| moves_box(p) && !turns(p));
        return;
    }
    let baked = || {
        let st = s.styles().and_then(|x| x.get(n));
        !s.moves.contains_key(&n) && st.is_some_and(|st| st.has_transform())
    };
    if s.boxes_own || !props.iter().filter(|p| moves_box(p)).all(turns) || baked() {
        s.anim_boxes = true;
        return;
    }
    // Só a transformação: a caixa do layout serve.
    let (Some(b), Some(st)) = (flow_rect(s, n), shown_style(s, n)) else {
        return;
    };
    let m = st.transform_matrix(b.w, b.h);
    let at = rush_gfx::Affine::translate(b.x, b.y)
        .then(&m)
        .then(&rush_gfx::Affine::translate(-b.x, -b.y));
    s.moves.insert(n, at);
}

/// Caixa no lugar dela no fluxo, como o layout a deu.
pub(crate) fn flow_rect(s: &State, id: NodeId) -> Option<BoxRect> {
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

/// Tamanho da caixa antes das transformações. O layout entrega o retângulo
/// que a envolve já transformada: com a parte linear `[a c; b d]` das
/// matrizes dela e dos ancestrais, ele mede `|a|w + |c|h` por
/// `|b|w + |d|h`, e as duas contas se resolvem para `w` e `h`.
pub(crate) fn untransformed(s: &State, id: NodeId) -> Option<[f32; 2]> {
    let r = flow_rect(s, id)?;
    let Some(styles) = s.styles() else {
        return Some([r.w, r.h]);
    };
    let mut m = rush_gfx::Affine::IDENTITY;
    let mut cur = Some(id);
    while let Some(n) = cur {
        // Só a parte linear interessa: ela não depende do tamanho.
        if s.boxes_own && s.anims.tracks.contains_key(&n) {
            if let Some(st) = shown_style(s, n) {
                m = st.transform_matrix(0.0, 0.0).then(&m);
            }
        } else if let Some(st) = styles.get(n).filter(|st| st.has_transform()) {
            if !floats(s, n) {
                m = st.transform_matrix(0.0, 0.0).then(&m);
            }
        }
        cur = s.doc.parent(n);
    }
    let [a, b, c, d] = [m.a, m.b, m.c, m.d].map(f32::abs);
    let det = a * d - b * c;
    if (a, b, c, d) == (1.0, 0.0, 0.0, 1.0) || det.abs() < 1e-4 {
        return Some([r.w, r.h]);
    }
    let w = (d * r.w - c * r.h) / det;
    let h = (a * r.h - b * r.w) / det;
    Some([w.max(0.0), h.max(0.0)])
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

/// As fontes de verdade, se o embutidor as deu.
pub(crate) fn measurer(s: &State) -> std::rc::Rc<dyn rush_gfx::TextMeasurer> {
    match &s.measurer {
        Some(m) => m.clone(),
        None => std::rc::Rc::new(FallbackMeasurer),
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

/// Teto de tempo (ms) em layouts síncronos a cada [`SYNC_WINDOW_MS`]. Acima
/// dele, as leituras devolvem as caixas de antes: uma página que muda e mede
/// sem parar não trava a aba. Uma medida velha é uma resposta errada (a lista
/// virtual fica com buracos), então o teto só pega quem passa de dois terços
/// do tempo nisso.
const SYNC_BUDGET_MS: f64 = 2000.0;
const SYNC_WINDOW_MS: u128 = 3000;

/// A janela que começou em `since` ainda corre em `now`?
fn same_window(since: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    since.is_some_and(|t| now.duration_since(t).as_millis() < SYNC_WINDOW_MS)
}

/// Os layouts síncronos desta janela já gastaram o teto?
fn over_budget((since, spent): (Option<std::time::Instant>, f64), now: std::time::Instant) -> bool {
    spent > SYNC_BUDGET_MS && same_window(since, now)
}

/// As caixas são de antes da última mudança do documento ou das folhas?
fn needs_sync_layout(s: &State, id: NodeId) -> bool {
    if s.doc.body().is_none() || !is_connected_in_doc(&s.doc, id) {
        return false;
    }
    let Some((epoch, _)) = &s.boxes else {
        return true;
    };
    let stale = s.sheets_dirty
        || s.anim_boxes
        || s.sync_layout_sheets_gen != s.sheets_gen
        || *epoch != s.doc.epoch();
    stale && !over_budget(s.sync_spent, std::time::Instant::now())
}

/// Soma `ms` ao tempo gasto em layouts síncronos nesta janela.
fn spend(s: &mut State, ms: f64) {
    let now = std::time::Instant::now();
    if !same_window(s.sync_spent.0, now) {
        s.sync_spent = (Some(now), 0.0);
    }
    s.sync_spent.1 += ms;
}

/// Fontes ou imagens mudaram: as medidas guardadas não valem mais.
pub(crate) fn forget_layout(s: &mut State) {
    if let Some(c) = s.sync_styles.as_mut() {
        c.layout_cache.clear();
        c.moved.all = true;
    }
}

/// As imagens `keys` chegaram: só quem as usa é medido de novo.
pub(crate) fn images_arrived(
    s: &mut State,
    doc: &rush_dom::Document,
    keys: &std::collections::HashSet<String>,
) {
    if let Some(c) = s.sync_styles.as_mut() {
        let users = rush_engine::image_users(doc, &c.styles, keys);
        c.layout_cache.invalidate_nodes(doc, &users);
        // Estilos atrasados podem não citar uma imagem que já é usada.
        c.moved.all = true;
    }
}

/// As caixas do motor chegaram, medidas com o documento `doc`.
pub(crate) fn boxes_arrived(s: &mut State, doc: &rush_dom::Document) {
    if let Some(c) = s.sync_styles.as_mut() {
        if c.doc == (doc.serial(), doc.journal_pos()) && c.sheets_gen == s.sheets_gen {
            c.moved = Moved::default();
        }
    }
}

/// Quem pode ter saído do lugar desde que as caixas foram medidas.
#[derive(Default)]
struct Moved {
    /// Qualquer um.
    all: bool,
    /// Só quem está dentro destes, que saíram do fluxo: o que muda neles não
    /// empurra ninguém de fora.
    inside: rush_dom::NodeSet,
}

impl Moved {
    fn none(&self) -> bool {
        !self.all && self.inside.is_empty()
    }

    /// Algo em `n` mudou (`old`: o estilo dele, que era este).
    fn mark(
        &mut self,
        doc: &rush_dom::Document,
        styles: &rush_style::Styles,
        n: NodeId,
        old: Option<&ComputedStyle>,
    ) {
        use rush_style::Display;
        let mut cur = Some(n).filter(|n| n.index() < doc.len());
        while let Some(c) = cur.filter(|_| !self.all) {
            let was = old.filter(|_| c == n);
            if let Some(st) = styles.get(c).filter(|_| doc.element(c).is_some()) {
                // Quem não aparece não ocupa lugar.
                if st.display == Display::None && was.map_or(true, |w| w.display == Display::None) {
                    return;
                }
                let loose = |s: &ComputedStyle| {
                    s.is_out_of_flow() && !matches!(s.display, Display::None | Display::Contents)
                };
                if loose(st) && was.map_or(true, loose) {
                    self.inside.insert(c);
                    return;
                }
            }
            cur = doc.flat_parent(c);
        }
        self.all = true;
    }
}

/// Estilos guardados entre layouts síncronos (ver [`sync_styles`]).
pub(crate) struct SyncStyles {
    pub(crate) styles: rush_style::Styles,
    pub(crate) memo: rush_style::StyleMemo,
    /// Documento e posição do diário dele quando os estilos foram feitos.
    doc: (u64, u64),
    /// Janela e tema.
    key: (u32, u32, bool),
    /// As folhas e a geração delas.
    sheets: rush_style::SheetSet,
    sheets_gen: u64,
    /// Elemento com o foco no último cálculo.
    focus: Option<NodeId>,
    /// Contêineres com que os estilos foram calculados.
    containers: Vec<rush_style::ContainerBox>,
    /// Propriedades personalizadas com valor de animação nos estilos.
    vars: Arc<Animated>,
    /// Conjuntos de invalidação das folhas (alcance de cada atributo).
    inv: rush_style::Invalidation,
    /// Subárvores já diagramadas que não mudaram.
    layout_cache: rush_layout::LayoutCache,
    /// Quem teve valores animados postos no estilo do último layout.
    animated: Vec<NodeId>,
    /// O que mudou desde o último layout síncrono pode ter movido estes.
    moved: Moved,
    /// Quem está dentro de um `display: none`, à medida que perguntam.
    pub(crate) hidden: rush_style::hidden::Hidden,
    /// Regras que casam cada elemento, à medida que perguntam.
    pub(crate) matched: rush_style::matched::Matched,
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
    let here = rush_style::Present::new(changes.iter().filter_map(|c| match c {
        Change::Attr { detail, .. } => detail.as_deref(),
        _ => None,
    }));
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
    // `:has()` no sujeito: ancestrais e irmãos anteriores do nó. Quem já
    // teve os seus marcados encerra a subida (uma lista que chega inteira).
    let mut walked = rush_dom::NodeSet::default();
    let mut has_context = |mark: &mut Vec<bool>, node: NodeId| {
        let mut cur = Some(node);
        while let Some(c) = cur.filter(|c| walked.insert(*c)) {
            let mut sib = doc.prev_element_sibling(c);
            while let Some(x) = sib {
                if let Some(m) = mark.get_mut(x.index()) {
                    *m = true;
                }
                if !walked.insert(x) {
                    break;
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
            Change::Full => {
                why_full(|| "mudança do documento inteiro".into());
                return None;
            }
            Change::Attr { node, detail, .. } => {
                let node = *node;
                let to = inv.targets(doc, &here, detail.as_deref());
                // Só quem os seletores alcançam (os filhos herdam à parte).
                let reached = |mark: &mut Vec<bool>, whole: &[bool], x: NodeId| {
                    if x.index() >= n || covered(whole, x) {
                        return;
                    }
                    for d in std::iter::once(x).chain(doc.descendants(x)) {
                        if let Some(m) = mark.get_mut(d.index()).filter(|_| to.hit(doc, d)) {
                            *m = true;
                        }
                    }
                };
                if let Some(m) = mark.get_mut(node.index()) {
                    *m = true;
                }
                match inv.scope(detail.as_deref()) {
                    rush_style::Scope::Node => {}
                    rush_style::Scope::Subtree => reached(&mut mark, &whole, node),
                    rush_style::Scope::Siblings => {
                        reached(&mut mark, &whole, node);
                        let mut sib = doc.next_element_sibling(node);
                        while let Some(x) = sib {
                            reached(&mut mark, &whole, x);
                            sib = doc.next_element_sibling(x);
                        }
                    }
                }
            }
            Change::Subtree(node) => subtree(&mut whole, &mut mark, *node),
            Change::Children(node) => {
                if !covered(&whole, *node) {
                    inv.children_reach(doc, *node, &mut |d| {
                        if let Some(m) = mark.get_mut(d.index()) {
                            *m = true;
                        }
                    });
                }
                for x in std::iter::once(*node).chain(doc.element_children(*node)) {
                    if let Some(m) = mark.get_mut(x.index()) {
                        *m = true;
                    }
                }
            }
        }
    }
    if inv.has_deep() {
        let touched: Vec<rush_style::Touch> = changes
            .iter()
            .filter_map(|c| match c {
                Change::Attr { node, detail, .. } => {
                    Some(rush_style::Touch::Attr(*node, detail.clone()))
                }
                Change::Children(n) => Some(rush_style::Touch::Children(*n)),
                Change::Subtree(n) => Some(rush_style::Touch::Subtree(*n)),
                Change::Full => None,
            })
            .collect();
        let Some(flips) = inv.flips(doc, &touched) else {
            why_full(|| ":has() dentro de :has()".into());
            return None;
        };
        for x in flips.into_iter().flat_map(|n| inv.flip_reach(doc, n)) {
            subtree(&mut whole, &mut mark, x);
        }
    }
    let out: Vec<NodeId> = (0..n)
        .filter(|&i| mark[i])
        .map(|i| NodeId(i as u32))
        .collect();
    // Metade do documento ou mais: a cascata inteira sai mais barata.
    if out.len() > n / 2 {
        why_full(|| format!("{} de {n} nós, por {changes:.6?}", out.len()));
        return None;
    }
    Some(out)
}

/// A mudança pode mover caixas sem mudar o estilo de ninguém (texto, filhos,
/// atributos que o layout lê direto)?
fn moves_boxes(doc: &rush_dom::Document, change: &rush_dom::Change) -> bool {
    match change {
        rush_dom::Change::Attr {
            node,
            detail: Some(d),
            ..
        } => rush_engine::live::laid_out(doc, *node, &d.name),
        rush_dom::Change::Attr { style: true, .. } => false,
        _ => true,
    }
}

/// `RUSH_DEBUG_STYLE=1`: por que o layout síncrono refez a cascata inteira.
fn why_full(why: impl FnOnce() -> String) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("RUSH_DEBUG_STYLE").is_some()) {
        let w: String = why().chars().take(400).collect();
        eprintln!("[estilo] cascata inteira (leitura do JS): {w}");
    }
}

/// Estilos para o layout síncrono. Leituras de geometria em sequência (um
/// carrossel medindo os cartões a cada troca) refaziam a cascata inteira;
/// agora só o que mudou desde a última é recalculado, e o cache de layout
/// guarda as subárvores que não mudaram. Deixa os estilos em
/// `s.sync_styles`.
pub(crate) fn sync_styles(s: &mut State, ctx: &rush_style::StyleContext) {
    refresh_styles(s, ctx);
    // Uma propriedade personalizada pode ter começado a animar agora.
    let seen = s.sync_styles.as_ref().map(|c| &c.vars);
    if seen.is_some_and(|v| *v != s.animated_vars) {
        refresh_styles(s, ctx);
    }
}

fn refresh_styles(s: &mut State, ctx: &rush_style::StyleContext) {
    let key = (ctx.viewport_w.to_bits(), ctx.viewport_h.to_bits(), ctx.dark);
    let doc = &s.doc;
    let focus = rush_style::focused();
    let mut old_inv = None;
    let mut old_styles = None;
    if let Some(mut c) = s.sync_styles.take() {
        let same = c.key == key && c.doc.0 == doc.serial();
        let resized = if same && rush_style::uses_containers() {
            let now = rush_style::containers();
            let inside = rush_style::container_changes(doc, &c.containers, &now);
            c.containers = now;
            inside
        } else {
            Vec::new()
        };
        let known = |n: &NodeId| n.index() < doc.len();
        let mut animated = changed(&c.vars, &s.animated_vars);
        animated.iter_mut().for_each(|n| *n = part::owner(*n));
        animated.retain(known);
        c.vars = s.animated_vars.clone();
        let same_sheets = c.sheets_gen == s.sheets_gen;
        let same_doc = c.doc.1 == doc.journal_pos();
        let same_page = same && same_sheets && same_doc && c.focus == focus;
        if same_page && resized.is_empty() && animated.is_empty() {
            s.sync_styles = Some(c);
            return;
        }
        let log = same.then(|| doc.changes_since(c.doc.1)).flatten();
        let forced = log
            .and_then(|ch| forced_nodes(doc, &c.inv, ch))
            .map(|mut f| {
                f.extend(resized);
                f.extend(animated);
                f
            });
        // As folhas mudaram: só quem as regras trocadas alcançam.
        let forced = match forced {
            Some(mut f) if !same_sheets => c.sheets.diff(doc, &s.sheets, ctx).map(|ch| {
                c.sheets = rush_style::SheetSet::of(&s.sheets);
                c.sheets_gen = s.sheets_gen;
                f.extend(ch.forced);
                let learn = match ch.removed {
                    true => c.inv.replace(&s.sheets, &ch.added),
                    false => c.inv.extend(&ch.added),
                };
                if learn {
                    c.inv.learn(doc);
                }
                f
            }),
            f => f,
        };
        if let Some(forced) = forced {
            c.hidden.clear();
            c.matched.clear();
            let changed = with_animated(&s.animated_vars, || {
                rush_style::restyle(doc, &s.sheets, ctx, &mut c.styles, &mut c.memo, &forced)
            });
            // O layout só esquece o que mudou de estilo, de texto ou de
            // filhos (não todo mundo que foi conferido).
            for ch in doc.changes_since(c.doc.1).into_iter().flatten() {
                use rush_dom::Change;
                match ch {
                    Change::Attr { node, .. } | Change::Subtree(node) => {
                        c.layout_cache.invalidate_node(doc, *node);
                    }
                    Change::Children(node) => c.layout_cache.invalidate_children(doc, *node),
                    Change::Full => c.layout_cache.clear(),
                }
            }
            for ch in log.into_iter().flatten().filter(|c| moves_boxes(doc, c)) {
                use rush_dom::Change;
                match ch {
                    // Um filho a mais ou a menos é com o pai, que vem em
                    // outra mudança.
                    Change::Attr { node, .. } | Change::Subtree(node) | Change::Children(node) => {
                        c.moved.mark(doc, &c.styles, *node, None);
                    }
                    Change::Full => c.moved.all = true,
                }
            }
            for (n, old) in &changed {
                let cur = c.styles.get(*n);
                if cur.map_or(true, |cur| rush_engine::live::moves_boxes(old, cur)) {
                    c.moved.mark(doc, &c.styles, *n, Some(old));
                }
            }
            let moved: Vec<NodeId> = changed.iter().map(|(n, _)| *n).collect();
            c.layout_cache.invalidate_nodes(doc, &moved);
            c.doc.1 = doc.journal_pos();
            c.focus = focus;
            s.sync_styles = Some(c);
            crate::anims::restyled(s, changed, &forced);
            return;
        }
        if !same {
            why_full(|| format!("chave {:?} → {key:?}, ou outro documento", c.key));
        } else if doc.changes_since(c.doc.1).is_none() {
            why_full(|| "diário do documento já descartado".into());
        } else {
            why_full(|| "folhas mexem com a cascata toda".into());
        }
        if c.doc.0 == doc.serial() {
            old_styles = Some(c.styles);
        }
        if same_sheets {
            old_inv = Some(c.inv);
        }
    }
    let (styles, memo) = with_animated(&s.animated_vars, || {
        rush_style::compute_styles_memo(doc, &s.sheets, ctx)
    });
    let inv = old_inv.unwrap_or_else(|| rush_style::Invalidation::new(&s.sheets));
    inv.learn(doc);
    let all: Vec<NodeId> = doc.deep_nodes();
    let old = old_styles.unwrap_or_default();
    let changed = all
        .iter()
        .filter_map(|&n| match (old.get(n), styles.get(n)) {
            (Some(a), Some(b)) if a != b => old.shared(n).map(|a| (n, a)),
            _ => None,
        });
    let changed = changed.collect();
    let c = Box::new(SyncStyles {
        styles,
        memo,
        doc: (doc.serial(), doc.journal_pos()),
        key,
        sheets: rush_style::SheetSet::of(&s.sheets),
        sheets_gen: s.sheets_gen,
        focus,
        containers: rush_style::containers(),
        vars: s.animated_vars.clone(),
        inv,
        layout_cache: rush_layout::LayoutCache::new(),
        moved: Moved {
            all: true,
            ..Default::default()
        },
        animated: Vec::new(),
        hidden: Default::default(),
        matched: Default::default(),
    });
    s.sync_styles = Some(c);
    crate::anims::restyled(s, changed, &all);
}

/// Começa com os estilos que o motor já calculou para o documento, se são
/// os desta janela e destas folhas.
pub(crate) fn seed_styles(s: &mut State, seed: rush_engine::live::StyleSeed) {
    let (w, h, dark) = seed.window;
    if seed.doc.0 != s.doc.serial()
        || (w, h) != s.viewport
        || dark != s.dark
        || !seed.sheets.same(&s.sheets)
    {
        return;
    }
    s.sync_styles = Some(Box::new(SyncStyles {
        styles: seed.styles,
        memo: seed.memo,
        doc: seed.doc,
        key: (w.to_bits(), h.to_bits(), dark),
        sheets: seed.sheets,
        sheets_gen: s.sheets_gen,
        // Uma página recém-aberta não tem foco.
        focus: None,
        // Com contêineres, vale a medida do primeiro layout de verdade.
        containers: Vec::new(),
        // Os estilos são de antes da primeira animação.
        vars: Default::default(),
        inv: seed.invalidation,
        layout_cache: rush_layout::LayoutCache::new(),
        moved: Moved {
            all: true,
            ..Default::default()
        },
        animated: Vec::new(),
        hidden: Default::default(),
        matched: Default::default(),
    }));
}

/// Regras das folhas do documento que casam `id`.
pub(crate) fn matched_rules(
    s: &mut State,
    id: NodeId,
) -> Option<std::sync::Arc<[rush_style::matched::Rule]>> {
    let ctx = rush_style::StyleContext {
        viewport_w: s.viewport.0,
        viewport_h: s.viewport.1,
        dark: s.dark,
    };
    let c = s.sync_styles.as_deref_mut()?;
    Some(c.matched.rules(&s.doc, &s.sheets, &ctx, &c.memo, id))
}

/// Calcula o estilo de `id` se ele está dentro de um `display: none`.
pub(crate) fn hidden_style(s: &mut State, ctx: &rush_style::StyleContext, id: NodeId) -> bool {
    let Some(c) = s.sync_styles.as_deref_mut() else {
        return false;
    };
    c.hidden
        .ensure(&s.doc, &s.sheets, ctx, &c.styles, &mut c.memo, id)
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
    for _ in 0..rush_engine::live::CONTAINER_PASSES {
        if !flush_once(s, want) {
            return false;
        }
        if !containers_moved(s) {
            break;
        }
    }
    true
}

/// Mede os contêineres de consulta no layout que acabou de sair. `true`: os
/// estilos de dentro de algum deles precisam ser refeitos.
fn containers_moved(s: &mut State) -> bool {
    if !rush_style::uses_containers() {
        return false;
    }
    let (Some(c), Some((_, boxes))) = (s.sync_styles.as_deref(), s.boxes.as_ref()) else {
        return false;
    };
    let found = rush_style::measure_containers(&s.doc, &c.styles, |n| {
        let b = boxes.get(&n)?;
        Some(rush_engine::live::content_size(c.styles.get(n)?, b.w, b.h))
    });
    let moved = !rush_style::container_changes(&s.doc, &c.containers, &found).is_empty();
    if moved {
        rush_style::set_containers(found);
    }
    moved
}

/// O estilo de `id` depende do tamanho de um contêiner que ainda não foi
/// medido depois da última mudança: mede agora.
pub(crate) fn settle_containers(s: &mut State, id: NodeId) {
    if !rush_style::uses_containers() || !needs_sync_layout(s, id) {
        return;
    }
    let Some(c) = s.sync_styles.as_deref() else {
        return;
    };
    // Contêiner agora, ou o que acaba de deixar de ser.
    let sized = |n: NodeId| {
        let ext = c.styles.get(n).and_then(|st| st.ext.as_ref());
        ext.is_some_and(|e| e.container.as_ref().is_some_and(|c| c.kind != 0))
            || c.containers.iter().any(|b| b.node == n && b.kind != 0)
    };
    let up = std::iter::successors(s.doc.flat_parent(id), |&n| s.doc.flat_parent(n));
    if up.into_iter().any(sized) {
        flush_sync_layout_for(s, None);
    }
}

fn flush_once(s: &mut State, want: Option<NodeId>) -> bool {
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
    let texts = crate::edit::wants_texts(s);
    if std::mem::take(&mut c.moved).none()
        && !texts
        && !s.anim_boxes
        && s.sync_layout_sheets_gen == s.sheets_gen
        && s.boxes.is_some()
    {
        // Só cores, opacidade ou atributos sem efeito: as caixas valem.
        s.sync_styles = Some(c);
        if let Some((epoch, _)) = s.boxes.as_mut() {
            *epoch = s.doc.epoch();
        }
        spend(s, t0.elapsed().as_secs_f64() * 1000.0);
        return true;
    }
    let mut styles = c.styles.clone();
    styles.all_boxes = true;
    // As caixas saem com o que as animações mostram agora.
    let mut animated = Vec::new();
    for (&n, t) in &s.anims.tracks {
        let owner = part::owner(n);
        if owner.index() >= s.doc.len() || !t.props().any(|p| moves_box(&p)) {
            continue;
        }
        let Some(base) = c.styles.get(n) else {
            continue;
        };
        let vals = s.anims.shown(n, base, raw_size(s, n));
        let Some(st) = styles.get_mut(n) else {
            continue;
        };
        for (p, v) in vals.iter().filter(|(p, _)| moves_box(p)) {
            anim::write(*p, st, v);
        }
        animated.push(owner);
    }
    c.animated.extend(&animated);
    c.animated.retain(|n| n.index() < s.doc.len());
    c.layout_cache.invalidate_nodes(&s.doc, &c.animated);
    c.animated = animated;
    let positions = box_positions(s);
    let mut tree = rush_layout::layout_with_cache(
        &s.doc,
        &styles,
        width,
        height,
        s.measurer.as_deref().unwrap_or(&FallbackMeasurer),
        &s.images,
        None,
        [0.0, 0.0],
        &positions,
        Some(&mut c.layout_cache),
    );
    let mut boxes: rush_dom::NodeMap<BoxRect> = Default::default();
    let any_fixed = |n: NodeId| is_fixed_in_doc(&s.doc, &styles, n);
    for l in std::mem::take(&mut tree.links) {
        let Some(n) = l.node else {
            continue;
        };
        let mut r = l.rect;
        // Elemento inline: um retângulo por linha, a caixa é a união.
        if let Some(b) = boxes.get(&n) {
            r = r.union(&rush_gfx::Rect::new(b.x, b.y, b.w, b.h));
        }
        let fixed = any_fixed(n);
        let b = BoxRect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
            fixed,
        };
        boxes.insert(n, b);
    }
    s.sync_styles = Some(c);
    let epoch = s.doc.epoch();
    s.boxes = Some((epoch, boxes));
    s.boxes_own = true;
    s.anim_boxes = false;
    let stuck = rush_layout::sticky::Stuck::new(&s.doc, &tree.sticky);
    s.stuck = std::cell::RefCell::new(stuck.into());
    s.spills = tree.spills.iter().copied().collect();
    s.grids = std::mem::take(&mut tree.grids);
    // As medidas de texto daqui podem ser aproximadas: valem os limites, mas quem
    // diz a posição (e se houve rolagem) é o layout do motor.
    for sc in &tree.scrolls {
        let b = s.box_scrolls.entry(sc.node).or_insert(BoxScroll {
            pos: [0.0; 2],
            laid: [0.0; 2],
            boxed: [0.0; 2],
            max: [0.0; 2],
            size: [0.0; 2],
        });
        b.boxed = sc.scroll;
        b.max = sc.max;
        b.size = [sc.rect.w, sc.rect.h];
    }
    s.sync_layout_sheets_gen = s.sheets_gen;
    s.extents_old = false;
    if texts {
        crate::edit::keep_tree(s, epoch, &tree);
    }
    s.doc_height = tree.height;
    s.doc_width = tree.scroll_width;
    s.stats.sync_layouts += 1;
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    s.stats.sync_layout_ms += ms;
    spend(s, ms);
    true
}

/// Diagrama só para saber onde está cada texto (`edit.rs`).
pub(crate) fn flush_text(s: &mut State) {
    flush_sync_layout_for(s, None);
}

/// Elementos sob o ponto (`elementsFromPoint`), com os estilos e as caixas do
/// documento como ele está agora: as do último quadro podem ser de antes de o
/// elemento entrar no documento.
pub(crate) fn hits_now(s: &mut State, x: f32, y: f32) -> Vec<NodeId> {
    crate::sheets::ensure(s);
    let ctx = rush_style::StyleContext {
        viewport_w: s.viewport.0,
        viewport_h: s.viewport.1,
        dark: s.dark,
    };
    let epoch = s.doc.epoch();
    if s.boxes.as_ref().map_or(true, |(e, _)| *e != epoch) {
        flush_sync_layout_for(s, None);
    }
    sync_styles(s, &ctx);
    let styles = s.sync_styles.as_ref().map(|c| &c.styles);
    crate::hit_tests_in(s, styles, &s.doc, x, y)
}

/// Como `rect_in`, com um layout síncrono antes se o documento mudou desde
/// que as caixas foram medidas.
///
/// As outras medidas da página ficam em dia também (o quanto se rola, as
/// caixas de dentro); quem só quer a de `id` usa [`box_in_sync`].
pub(crate) fn rect_in_sync(s: &mut State, id: NodeId) -> Option<BoxRect> {
    if Some(id) == s.doc.document_element() {
        return rect_in(s, id);
    }
    if needs_sync_layout(s, id) {
        let t0 = std::time::Instant::now();
        if !flush_sync_layout_for(s, Some(id)) {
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
    }
    rect_in(s, id)
}

/// A caixa de `id`. Se o que mudou está todo dentro de quem saiu do fluxo (a
/// dica e a barra de tempo de um vídeo), a de quem está fora ainda vale, e
/// nada é diagramado.
pub(crate) fn box_in_sync(s: &mut State, id: NodeId) -> Option<BoxRect> {
    let root = Some(id) == s.doc.document_element();
    if !root && needs_sync_layout(s, id) && !still_there(s, id) {
        return rect_in_sync(s, id);
    }
    rect_in(s, id)
}

/// As caixas são antigas, mas nada do que mudou alcança `id`?
fn still_there(s: &mut State, id: NodeId) -> bool {
    if s.anim_boxes || s.boxes.is_none() || crate::edit::wants_texts(s) {
        return false;
    }
    crate::sheets::ensure(s);
    if s.sync_layout_sheets_gen != s.sheets_gen {
        return false;
    }
    let ctx = rush_style::StyleContext {
        viewport_w: s.viewport.0,
        viewport_h: s.viewport.1,
        dark: s.dark,
    };
    sync_styles(s, &ctx);
    let Some(moved) = s.sync_styles.as_ref().map(|c| &c.moved) else {
        return false;
    };
    let up = |&n: &NodeId| s.doc.flat_parent(n);
    !moved.none()
        && !moved.all
        && !hidden_in_sync_styles(s, id)
        && !std::iter::successors(Some(id), up).any(|n| moved.inside.contains(&n))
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

/// Posições das caixas roladas, para um layout feito aqui.
pub(crate) fn box_positions(s: &State) -> rush_dom::NodeMap<[f32; 2]> {
    s.box_scrolls
        .iter()
        .filter(|(_, b)| b.pos != [0.0; 2])
        .map(|(&n, b)| (n, b.pos))
        .chain(s.field_scroll.iter().map(|(&n, &p)| (n, p)))
        .collect()
}

/// As caixas roláveis do layout que está na tela. As que mudaram de posição
/// entram na fila do evento `scroll`.
pub(crate) fn set_box_scrolls(s: &mut State, scrolls: &[rush_layout::ScrollBox]) {
    let mut old = std::mem::take(&mut s.box_scrolls);
    for sc in scrolls {
        let before = old.remove(&sc.node);
        let mut b = BoxScroll {
            pos: sc.scroll,
            laid: sc.scroll,
            boxed: sc.scroll,
            max: sc.max,
            size: [sc.rect.w, sc.rect.h],
        };
        let laid = before.map_or([0.0; 2], |o| o.laid);
        if let Some(&want) = s.box_scroll_requests.get(&sc.node) {
            // O pedido ainda não chegou ao motor.
            b.pos = want;
            b.laid = laid;
        } else if laid != sc.scroll && !s.box_scrolled.contains(&sc.node) {
            s.box_scrolled.push(sc.node);
        }
        s.box_scrolls.insert(sc.node, b);
    }
    old.retain(|n, _| s.box_scroll_requests.contains_key(n));
    s.box_scrolls.extend(old);
    unstick(s);
}

/// Posição da rolagem de `id` (`scrollLeft`, `scrollTop`).
pub(crate) fn scroll_pos(s: &State, id: NodeId) -> [f32; 2] {
    if is_root_scroller(s, id) {
        return [s.scroll.0, s.scroll.1];
    }
    let Some(b) = s.box_scrolls.get(&id) else {
        return [0.0; 2];
    };
    if boxes_fresh(s) {
        [b.pos[0].min(b.max[0]), b.pos[1].min(b.max[1])]
    } else {
        let at = |i: usize| b.pos[i].min(b.max[i] + b.size[i]);
        [at(0), at(1)]
    }
}

/// O documento não mudou desde o último layout.
fn boxes_fresh(s: &State) -> bool {
    s.boxes.as_ref().is_some_and(|(e, _)| *e == s.doc.epoch())
}

/// Rola `id` até `to` (a janela, se for a raiz). O motor aplica no próximo
/// quadro, e o evento `scroll` sai depois dele.
pub(crate) fn scroll_node(s: &mut State, id: NodeId, to: [f32; 2]) {
    if is_root_scroller(s, id) {
        request_scroll(s, to[0], to[1]);
        return;
    }
    s.geometry_used = true;
    rect_in_sync(s, id);
    let fresh = boxes_fresh(s);
    let mut b = match s.box_scrolls.get(&id) {
        Some(b) => *b,
        // Conteúdo cabe na caixa (ou ela não rola): nada a fazer.
        None if fresh => return,
        None => {
            let r = rect_in(s, id).unwrap_or_default();
            BoxScroll {
                pos: [0.0; 2],
                laid: [0.0; 2],
                boxed: [0.0; 2],
                max: [0.0; 2],
                size: [r.w, r.h],
            }
        }
    };
    // Com o layout em atraso, quem limita é o motor, com o conteúdo novo. E
    // `append` seguido de `scrollTop = scrollHeight` lê a altura de antes:
    // dali para a frente, o pedido é "o fim".
    let limit = |i: usize| {
        let v = if to[i].is_nan() { 0.0 } else { to[i].max(0.0) };
        if fresh {
            v.min(b.max[i])
        } else if v > 0.0 && v >= b.max[i] + b.size[i] - 1.0 {
            1e9
        } else {
            v
        }
    };
    let to = [limit(0), limit(1)];
    if to != b.pos {
        b.pos = to;
        s.box_scrolls.insert(id, b);
        s.box_scroll_requests.insert(id, to);
        unstick(s);
    }
}

pub(crate) fn is_root_scroller(s: &State, id: NodeId) -> bool {
    Some(id) == s.doc.document_element() || Some(id) == s.doc.body()
}

/// O `zoom` que as medidas lidas pela página descontam (CSSOM View). A raiz
/// mede a janela, que não aumenta.
fn zoom_of(s: &State, id: NodeId) -> f32 {
    let own = s.styles().and_then(|x| x.get(id));
    own.filter(|_| Some(id) != s.doc.document_element())
        .map_or(1.0, |st| st.zoom())
}

/// A rolagem como a página a vê: [`scroll_pos`] sem o `zoom`.
fn js_scroll(s: &mut State, id: NodeId) -> [f32; 2] {
    let at = scroll_pos(s, id);
    if at == [0.0; 2] {
        return at;
    }
    let z = scroll_zoom(s, id);
    at.map(|v| v / z)
}

/// Rola até onde a página pediu, nas medidas dela.
fn js_scroll_to(s: &mut State, id: NodeId, to: [f32; 2], how: Behavior, by: bool) {
    let z = scroll_zoom(s, id);
    motion::go(s, id, to.map(|v| v * z), how, by);
}

fn scroll_zoom(s: &mut State, id: NodeId) -> f32 {
    if is_root_scroller(s, id) {
        return 1.0;
    }
    if s.styles().is_none() {
        crate::computed::ensure_styles(s);
    }
    zoom_of(s, id)
}

/// O mais perto de `to` que `id` alcança.
pub(crate) fn reachable(s: &State, id: NodeId, to: [f32; 2]) -> [f32; 2] {
    let max = if is_root_scroller(s, id) {
        [
            (s.doc_width - s.viewport.0).max(0.0),
            (s.doc_height - s.viewport.1).max(0.0),
        ]
    } else {
        s.box_scrolls.get(&id).map_or([0.0; 2], |b| b.max)
    };
    // `NaN` vira zero.
    [0, 1].map(|i| to[i].max(0.0).min(max[i]))
}

macro_rules! dim {
    ($name:ident, |$s:ident, $id:ident, $b:ident| $e:expr) => {
        dim!($name, box_in_sync, |$s, $id, $b| $e);
    };
    ($name:ident, $flush:ident, |$s:ident, $id:ident, $b:ident| $e:expr) => {
        fn $name(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
            let $id = this_node(rt, this)?;
            let v = with(|$s| {
                $s.geometry_used = true;
                let $b = $flush($s, $id).unwrap_or_default();
                if $s.styles().is_none() {
                    crate::computed::ensure_styles($s);
                }
                let v: f32 = $e;
                v / zoom_of($s, $id)
            });
            Ok(Value::Number((v as f64).round()))
        }
    };
}

dim!(offset_width, |s, id, b| untransformed(s, id)
    .map_or(b.w, |z| z[0]));
dim!(offset_height, |s, id, b| untransformed(s, id)
    .map_or(b.h, |z| z[1]));
dim!(offset_left, |s, id, b| {
    let _ = b;
    offset_pos(s, id)[0]
});
dim!(offset_top, |s, id, b| {
    let _ = b;
    offset_pos(s, id)[1]
});
dim!(
    client_width,
    |s, id, b| if Some(id) == s.doc.document_element() {
        s.viewport.0
    } else {
        s.box_scrolls
            .get(&id)
            .map_or_else(|| inner_size(s, id, b)[0], |c| c.size[0])
    }
);
dim!(
    client_height,
    |s, id, b| if Some(id) == s.doc.document_element() {
        s.viewport.1
    } else {
        s.box_scrolls
            .get(&id)
            .map_or_else(|| inner_size(s, id, b)[1], |c| c.size[1])
    }
);
/// Tamanho do conteúdo de um elemento (`scrollWidth`/`scrollHeight`): o da
/// caixa rolável, ou até onde vão as caixas dos descendentes (um acordeão
/// com `height: 0` mede assim a altura que vai abrir).
fn content_extent(s: &State, id: NodeId, b: BoxRect) -> [f32; 2] {
    // As caixas de dentro também estão no lugar do fluxo.
    let b = flow_rect(s, id).unwrap_or(b);
    let (left, top) = s
        .styles()
        .and_then(|x| x.get(id))
        .map_or((b.x, b.y), |st| (b.x + border(st, 3), b.y + border(st, 0)));
    // As linhas dele mesmo, inteiras.
    let own = s.spills.get(&id);
    let own = own.map_or([0.0; 2], |r| [r.right() - left, r.bottom() - top]);
    if let Some(c) = s.box_scrolls.get(&id) {
        return [0, 1].map(|i| (c.size[i] + c.max[i]).max(own[i]));
    }
    // Sem as bordas; num elemento de linha é zero, como `clientWidth`.
    let inner = inner_size(s, id, b);
    if inner == [0.0; 2] {
        return inner;
    }
    let (mut right, mut bottom) = (left + inner[0].max(own[0]), top + inner[1].max(own[1]));
    if let Some((_, boxes)) = s.boxes.as_ref() {
        let mut stack: Vec<NodeId> = s.doc.children(id).collect();
        while let Some(n) = stack.pop() {
            let Some(r) = boxes.get(&n) else { continue };
            if r.fixed != b.fixed {
                continue;
            }
            right = right.max(r.x + r.w);
            bottom = bottom.max(r.y + r.h);
            // O que passa da borda de uma caixa que recorta não conta.
            let clips = s
                .styles()
                .and_then(|x| x.get(n))
                .is_some_and(|st| st.clips());
            if !clips && !s.box_scrolls.contains_key(&n) {
                if let Some(r) = s.spills.get(&n) {
                    right = right.max(r.right());
                    bottom = bottom.max(r.bottom());
                }
                stack.extend(s.doc.children(n));
            }
        }
    }
    [right - left, bottom - top]
}

/// Como [`rect_in_sync`], para quem mede até onde o conteúdo vai.
fn extent_in_sync(s: &mut State, id: NodeId) -> Option<BoxRect> {
    if std::mem::take(&mut s.extents_old) {
        if let Some((epoch, _)) = s.boxes.as_mut() {
            *epoch = u64::MAX;
        }
        if let Some(c) = s.sync_styles.as_mut() {
            c.moved.all = true;
        }
    }
    rect_in_sync(s, id)
}

dim!(
    scroll_width,
    extent_in_sync,
    |s, id, b| if is_root_scroller(s, id) {
        s.doc_width.max(s.viewport.0)
    } else {
        content_extent(s, id, b)[0]
    }
);
dim!(
    scroll_height,
    extent_in_sync,
    |s, id, b| if is_root_scroller(s, id) {
        s.doc_height.max(s.viewport.1)
    } else {
        content_extent(s, id, b)[1]
    }
);

/// `clientWidth`/`clientHeight`: a caixa sem as bordas (zero num elemento
/// de linha, como manda o CSSOM View).
fn inner_size(s: &State, id: NodeId, b: BoxRect) -> [f32; 2] {
    let [w, h] = untransformed(s, id).unwrap_or([b.w, b.h]);
    let Some(st) = s.styles().and_then(|x| x.get(id)) else {
        return [w, h];
    };
    let item = s
        .doc
        .parent(id)
        .and_then(|p| s.styles()?.get(p))
        .is_some_and(|p| p.display.is_flex() || p.display.is_grid());
    if st.display == rush_style::Display::Inline && !item {
        return [0.0; 2];
    }
    [
        (w - border(st, 1) - border(st, 3)).max(0.0),
        (h - border(st, 0) - border(st, 2)).max(0.0),
    ]
}

fn border(st: &rush_style::ComputedStyle, i: usize) -> f32 {
    if st.border_style[i].on() {
        st.border_width[i]
    } else {
        0.0
    }
}

/// `offsetLeft`/`offsetTop`: da borda interna do `offsetParent` até a caixa
/// antes da transformação dela mesma.
fn offset_pos(s: &State, id: NodeId) -> [f32; 2] {
    let Some(b) = stuck_rect(s, id) else {
        return [0.0; 2];
    };
    let mut at = [b.x, b.y];
    let own = shown_style(s, id).filter(|_| !floats(s, id));
    if let Some(st) = own.filter(|st| st.has_transform()) {
        let [w, h] = untransformed(s, id).unwrap_or([b.w, b.h]);
        let m = st.transform_matrix(w, h);
        // Canto do retângulo que envolve a caixa transformada.
        let corner = |a: f32, c: f32, e: f32| e + (a * w).min(0.0) + (c * h).min(0.0);
        at[0] -= corner(m.a, m.c, m.e);
        at[1] -= corner(m.b, m.d, m.f);
    }
    let Some(p) = offset_parent_of(s, id) else {
        return at;
    };
    let r = stuck_rect(s, p).unwrap_or_default();
    let (left, top) = s
        .styles()
        .and_then(|x| x.get(p))
        // O `<body>` sem posição mede a partir da página.
        .filter(|st| !s.doc.is_tag(p, "body") || st.position != rush_style::Position::Static)
        .map_or((0.0, 0.0), |st| (r.x + border(st, 3), r.y + border(st, 0)));
    [at[0] - left, at[1] - top]
}

/// CSSOM View: o ancestral posicionado (ou que contém posicionados) mais
/// próximo, a célula ou a tabela, ou o `<body>`. `None` para quem não tem
/// caixa, para o `<body>` e para `position: fixed`.
fn offset_parent_of(s: &State, id: NodeId) -> Option<NodeId> {
    use rush_style::Position;
    let styles = s.styles();
    let own = styles.and_then(|x| x.get(id));
    if s.doc.is_tag(id, "body")
        || Some(id) == s.doc.document_element()
        || own.is_some_and(|st| {
            st.position == Position::Fixed || st.display == rush_style::Display::None
        })
    {
        return None;
    }
    let fixed_flow = own.map_or(true, |st| st.position == Position::Static);
    let mut cur = s.doc.parent(id);
    while let Some(c) = cur {
        let cell = fixed_flow && ["td", "th", "table"].iter().any(|t| s.doc.is_tag(c, t));
        let holds = styles
            .and_then(|x| x.get(c))
            .is_some_and(|st| st.position != Position::Static || st.contains_fixed());
        if cell || holds || s.doc.is_tag(c, "body") {
            return s.doc.element(c).map(|_| c);
        }
        cur = s.doc.parent(c);
    }
    None
}

fn offset_parent(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let p = with(|s| {
        crate::computed::ensure_styles(s);
        offset_parent_of(s, id)
    });
    Ok(wrap_opt(rt, p))
}

fn scroll_top(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| js_scroll(s, id))[1] as f64))
}

fn scroll_left(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_node(rt, this)?;
    Ok(Value::Number(with(|s| js_scroll(s, id))[0] as f64))
}

fn set_scroll_top(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let y = num_arg(rt, args, 0)?;
    with(|s| {
        let x = js_scroll(s, id)[0];
        js_scroll_to(s, id, [x, y as f32], Behavior::Auto, false);
    });
    Ok(Value::Undefined)
}

fn set_scroll_left(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let x = num_arg(rt, args, 0)?;
    with(|s| {
        let y = js_scroll(s, id)[1];
        js_scroll_to(s, id, [x as f32, y], Behavior::Auto, false);
    });
    Ok(Value::Undefined)
}

pub(crate) fn request_scroll(s: &mut State, x: f32, y: f32) {
    // Além do fim conhecido e com o documento mudado desde o layout: pode
    // haver mais página agora (conteúdo criado logo antes de rolar).
    let past = y > s.doc_height - s.viewport.1 || x > (s.doc_width - s.viewport.0).max(0.0);
    if past && s.boxes.is_some() && !boxes_fresh(s) {
        flush_sync_layout_for(s, None);
    }
    let max_y = (s.doc_height - s.viewport.1).max(0.0);
    let max_x = (s.doc_width - s.viewport.0).max(0.0);
    let x = if x.is_finite() {
        x.clamp(0.0, max_x)
    } else {
        0.0
    };
    let y = if y.is_finite() {
        y.clamp(0.0, max_y.max(y.min(0.0)))
    } else {
        0.0
    };
    s.scroll = (x, y);
    s.scroll_request = Some((x, y));
}

/// `scrollTo(x, y)` ou `scrollTo({top, left, behavior})` (também
/// `window.scrollTo`).
pub(crate) fn scroll_args(
    rt: &mut Runtime,
    args: &[Value],
    cur: (f32, f32),
) -> Result<(f32, f32, Behavior), Value> {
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
        return Ok((x, y, behavior(rt, a0)?));
    }
    let x = num_arg(rt, args, 0)? as f32;
    let y = num_arg(rt, args, 1)? as f32;
    Ok((x, y, Behavior::Auto))
}

/// `behavior` das opções de uma rolagem.
fn behavior(rt: &mut Runtime, options: Value) -> Result<Behavior, Value> {
    let v = rt.get(options, "behavior").map_err(|e| e.value)?;
    if v.is_undefined() {
        return Ok(Behavior::Auto);
    }
    let v = crate::dom::to_str(rt, v)?;
    let why = format!("'{v}' is not a valid enum value of type ScrollBehavior.");
    Behavior::parse(&v).ok_or_else(|| rt.type_error(&why))
}

fn el_scroll_to(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let [x, y] = with(|s| js_scroll(s, id));
    let (x, y, how) = scroll_args(rt, args, (x, y))?;
    with(|s| js_scroll_to(s, id, [x, y], how, false));
    Ok(Value::Undefined)
}

fn el_scroll_by(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let (dx, dy, how) = scroll_args(rt, args, (0.0, 0.0))?;
    with(|s| {
        let [x, y] = js_scroll(s, id);
        js_scroll_to(s, id, [x + dx, y + dy], how, true);
    });
    Ok(Value::Undefined)
}

/// Quanto rolar para `scrollIntoView` pôr `len` px em `at` dentro da janela
/// `view` (início, tamanho), conforme `block`/`inline`.
fn align(mode: &str, at: f32, len: f32, view: (f32, f32)) -> f32 {
    let start = at - view.0;
    let end = start + len - view.1;
    match mode {
        "center" => start + (len - view.1) / 2.0,
        "end" => end,
        "nearest" if start >= 0.0 && end <= 0.0 => 0.0,
        // A borda mais perto; maior que a janela, a que rola menos.
        "nearest" if (start < 0.0) == (len <= view.1) => start,
        "nearest" => end,
        _ => start,
    }
}

/// Rola a caixa `outer` só o que falta para `item` aparecer inteiro.
pub(crate) fn reveal(s: &mut State, outer: NodeId, item: NodeId) {
    let Some(sc) = s.box_scrolls.get(&outer).copied() else {
        return;
    };
    let (Some(view), Some(b)) = (rect_in_sync(s, outer), rect_in_sync(s, item)) else {
        return;
    };
    let from = scroll_pos(s, outer);
    let dy = align("nearest", b.y, b.h, (view.y, sc.size[1]));
    if dy != 0.0 {
        scroll_node(s, outer, [from[0], from[1] + dy]);
    }
}

fn scroll_into_view(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_node(rt, this)?;
    let a0 = arg(args, 0);
    let mut block = "start".to_string();
    let mut inline = "nearest".to_string();
    let mut how = Behavior::Auto;
    if a0.is_object() {
        how = behavior(rt, a0)?;
        for (key, out) in [("block", &mut block), ("inline", &mut inline)] {
            let v = rt.get(a0, key).map_err(|e| e.value)?;
            if !v.is_undefined() {
                *out = crate::dom::to_str(rt, v)?;
            }
        }
    } else if matches!(a0, Value::Bool(false)) {
        block = "end".into();
    }
    let moved = with(|s| {
        let before = s.scroll;
        bring_into_view(s, id, &block, &inline, how);
        s.scroll != before
    });
    if moved {
        crate::dom::call_hook(rt, "scrolled", &[]);
    }
    Ok(Value::Undefined)
}

/// Uma medida em px já calculada (`auto` e o que não for px valem 0), com o
/// `zoom`, como as caixas do layout.
fn px_of(s: &mut State, id: NodeId, name: &str) -> f32 {
    let v = crate::computed::value(s, id, name);
    let v = v.strip_suffix("px").and_then(|v| v.parse().ok());
    let zoom = s.styles().and_then(|x| x.get(id)).map_or(1.0, |t| t.zoom());
    v.unwrap_or(0.0) * zoom
}

/// Rola as caixas em volta de `id` e, por fim, a janela.
fn bring_into_view(s: &mut State, id: NodeId, block: &str, inline: &str, how: Behavior) {
    let Some(mut b) = rect_in_sync(s, id) else {
        return;
    };
    let [dx, dy] = unlaid_scroll(s, id);
    b.x -= dx;
    b.y -= dy;
    // `scroll-margin`: a folga que o elemento pede em volta.
    let [t, r, d, l] = ["top", "right", "bottom", "left"]
        .map(|side| px_of(s, id, &format!("scroll-margin-{side}")));
    b.x -= l;
    b.y -= t;
    b.w += l + r;
    b.h += t + d;
    // De dentro para fora: cada caixa rolável e, no fim, a janela.
    let mut cur = s.doc.parent(id);
    while let Some(n) = cur {
        cur = s.doc.parent(n);
        if is_root_scroller(s, n) || !s.box_scrolls.contains_key(&n) {
            continue;
        }
        let (Some(view), Some(sc)) = (rect_in(s, n), s.box_scrolls.get(&n).copied()) else {
            continue;
        };
        let from = scroll_pos(s, n);
        let [vx, vy] = unlaid_scroll(s, n);
        let [top, right, bottom, left] = scroll_padding(s, n);
        let across = (view.x - vx + left, sc.size[0] - left - right);
        let dx = align(inline, b.x, b.w, across);
        let down = (view.y - vy + top, sc.size[1] - top - bottom);
        let dy = align(block, b.y, b.h, down);
        let mut to = from;
        if [dx, dy] != [0.0; 2] {
            to = motion::go(s, n, [from[0] + dx, from[1] + dy], how, false);
        }
        b.x -= to[0] - from[0];
        b.y -= to[1] - from[1];
    }
    if !b.fixed {
        let (x, y) = s.scroll;
        let Some(root) = s.doc.document_element() else {
            return;
        };
        let [top, _, bottom, _] = scroll_padding(s, root);
        let view = (y + top, s.viewport.1 - top - bottom);
        let dy = align(block, b.y, b.h, view);
        if dy != 0.0 {
            motion::go(s, root, [x, y + dy], how, false);
        }
    }
}

/// `scroll-padding` de `id` (topo, direita, base, esquerda).
fn scroll_padding(s: &mut State, id: NodeId) -> [f32; 4] {
    ["top", "right", "bottom", "left"].map(|side| px_of(s, id, &format!("scroll-padding-{side}")))
}

/// O elemento do `#fragmento` do endereço.
pub(crate) fn fragment_target(s: &State) -> Option<NodeId> {
    let raw = s.url.fragment.as_deref()?;
    let name = crate::url::percent_decode(raw);
    s.doc.find_target(raw).or_else(|| s.doc.find_target(&name))
}

/// O elemento do `#fragmento` do endereço vira o `:target`.
pub(crate) fn mark_target(s: &mut State) -> Option<NodeId> {
    let found = fragment_target(s);
    s.doc.set_target(found);
    found
}

/// Vai ao `#fragmento` do endereço e faz dele o `:target`. `false` se o
/// documento não tem (ainda) esse elemento. `#` e `#top` são o começo.
pub(crate) fn to_fragment(s: &mut State, how: Behavior) -> bool {
    let found = mark_target(s);
    let Some(name) = s.url.fragment.as_deref() else {
        return false;
    };
    match found {
        Some(id) => bring_into_view(s, id, "start", "nearest", how),
        None if name.is_empty() || name.eq_ignore_ascii_case("top") => {
            let x = s.scroll.0;
            if let Some(root) = s.doc.document_element() {
                motion::go(s, root, [x, 0.0], how, false);
            }
        }
        None => return false,
    }
    true
}

/// Largura da borda do lado `i` (0 = cima, 3 = esquerda).
fn border_side(rt: &mut Runtime, this: Value, i: usize) -> R {
    let id = this_node(rt, this)?;
    let w = with(|s| {
        crate::computed::ensure_styles(s);
        let st = s.styles()?.get(id)?;
        (st.border_style[i].on() && st.display != rush_style::Display::Inline)
            .then(|| st.border_width[i].round())
    });
    Ok(Value::Number(w.unwrap_or(0.0) as f64))
}

fn client_top(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    border_side(rt, this, 0)
}

fn client_left(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    border_side(rt, this, 3)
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
    acc(rt, element, "clientTop", client_top, None);
    acc(rt, element, "clientLeft", client_left, None);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn measures_stay_exact_until_the_budget_is_gone() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        assert!(!over_budget((None, 0.0), t0));
        // Doze trocas de uma lista de 5.000 itens cabem.
        assert!(!over_budget((Some(t0), 1500.0), at(1600)));
        assert!(over_budget((Some(t0), 2100.0), at(2200)));
        // Na janela seguinte volta a medir de verdade.
        assert!(!over_budget((Some(t0), 2100.0), at(3000)));
    }
}
