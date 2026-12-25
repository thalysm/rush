//! Edição de texto rico (`contenteditable`) e a seleção do documento.
//!
//! A seleção em si é um `Range` do JS (`dom.js`), espelhado aqui em
//! [`State::sel`]. Este módulo cuida do que depende da posição na tela: onde
//! o cursor cai com o mouse e as setas, as caixas de um intervalo e o que o
//! layout pinta. As mudanças na árvore ficam em `edit.js`.

use std::rc::Rc;
use std::time::{Duration, Instant};

use rush_dom::{Document, NodeData, NodeId};
use rush_gfx::Rect;
use rush_js::{Runtime, Value};
use rush_layout::selection::{self, piece_for, Shown};
use rush_layout::{LayoutTree, TextRun};

use crate::dom::{self, arg, num_arg, R};
use crate::fields;
use crate::ranges::Point;
use crate::state::{with, State};
use crate::wrap::{this_node, wrap};
use crate::Modifiers;

/// Ponto na tela: nó e byte do texto (num `<br>` ou imagem, 0 antes e 1
/// depois).
type Spot = (NodeId, u32);

/// Estado da edição guardado entre eventos.
#[derive(Default)]
pub(crate) struct Edit {
    /// `Range` da seleção feita por script ou num lugar editável, e se o
    /// foco dela está no começo.
    pub sel: Option<(u32, bool)>,
    /// Textos na tela.
    map: Option<Map>,
    /// O próximo layout síncrono deve guardar os textos.
    want: bool,
    /// Arraste em curso: o lugar editável, a âncora e a unidade (1 letra,
    /// 2 palavra, 3 bloco).
    drag: Option<(NodeId, (Point, Point), u8)>,
    click: Option<(Instant, f32, f32, u8)>,
    /// Coluna que as setas para cima e para baixo procuram.
    goal: Option<f32>,
    /// O que decidiu a última publicação.
    key: Option<ShownKey>,
    /// Pontas da seleção feita com o mouse fora de lugares editáveis.
    page: Option<(Spot, Spot)>,
    /// O clique em curso não mexe na seleção (um botão, `user-select: none`).
    pub keeps: bool,
    /// O cursor da última vez que apareceu, para a lista do IME.
    pub caret: Option<(Rect, bool)>,
}

/// Textos medidos numa época do documento e com as caixas numa posição.
struct Map {
    epoch: u64,
    scrolls: Vec<(NodeId, [f32; 2])>,
    runs: Rc<Vec<TextRun>>,
}

type ShownKey = (u64, Option<(Point, Point)>, Option<NodeId>, bool);

// ------------------------------------------------------------------ árvore

/// `contenteditable` do próprio elemento: `Some(false)` desliga.
fn own_flag(doc: &Document, id: NodeId) -> Option<bool> {
    let v = doc.element(id)?.attr("contenteditable")?.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("plaintext-only") {
        Some(true)
    } else if v.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// O elemento de fora do trecho editável em que `id` está.
pub(crate) fn host_of(doc: &Document, id: NodeId) -> Option<NodeId> {
    let mut host = None;
    let mut cur = Some(id);
    while let Some(n) = cur {
        match own_flag(doc, n) {
            Some(true) => host = Some(n),
            Some(false) => break,
            None => {}
        }
        cur = doc.parent(n);
    }
    host
}

/// O lugar editável em foco.
pub(crate) fn focused_host(s: &State) -> Option<NodeId> {
    let f = s.focused.filter(|f| s.doc.is_connected(*f))?;
    if matches!(s.doc.tag(f), Some("input" | "textarea" | "select")) {
        return None;
    }
    host_of(&s.doc, f)
}

pub(crate) fn text(doc: &Document, n: NodeId) -> Option<&str> {
    match doc.data(n) {
        NodeData::Text(t) => Some(t),
        _ => None,
    }
}

fn to_byte(t: &str, units: u32) -> u32 {
    let mut left = units as usize;
    for (i, c) in t.char_indices() {
        if left < c.len_utf16() {
            return i as u32;
        }
        left -= c.len_utf16();
    }
    t.len() as u32
}

fn to_units(t: &str, byte: u32) -> u32 {
    let mut b = (byte as usize).min(t.len());
    while !t.is_char_boundary(b) {
        b -= 1;
    }
    t[..b].encode_utf16().count() as u32
}

fn child_index(doc: &Document, n: NodeId) -> u32 {
    doc.parent(n)
        .and_then(|p| doc.children(p).position(|c| c == n))
        .unwrap_or(0) as u32
}

/// Elemento que ocupa um lugar no texto como se fosse uma letra.
pub(crate) fn is_atom(doc: &Document, n: NodeId) -> bool {
    matches!(
        doc.tag(n),
        Some(
            "br" | "img"
                | "video"
                | "audio"
                | "canvas"
                | "iframe"
                | "object"
                | "embed"
                | "svg"
                | "input"
                | "textarea"
                | "select"
                | "button"
                | "hr"
        )
    ) || own_flag(doc, n) == Some(false)
}

/// Primeira (ou última) folha de `n`, sem entrar no que vale por uma letra.
fn leaf(doc: &Document, n: NodeId, last: bool) -> NodeId {
    let mut n = n;
    while !is_atom(doc, n) {
        let next = if last {
            doc.children(n).last()
        } else {
            doc.children(n).next()
        };
        let Some(c) = next else { break };
        n = c;
    }
    n
}

fn spot_of_leaf(doc: &Document, n: NodeId, end: bool) -> Spot {
    match text(doc, n) {
        Some(t) => (n, if end { t.len() as u32 } else { 0 }),
        None => (n, u32::from(end && is_atom(doc, n) && !doc.is_tag(n, "br"))),
    }
}

/// Lugares em que o cursor do ponto pode aparecer, do melhor ao pior.
fn spots(doc: &Document, root: NodeId, (n, off): Point) -> Vec<Spot> {
    let mut out = Vec::new();
    if let Some(t) = text(doc, n) {
        out.push((n, to_byte(t, off)));
    } else {
        let after = doc.children(n).nth(off as usize);
        let before = off
            .checked_sub(1)
            .and_then(|i| doc.children(n).nth(i as usize));
        if let Some(c) = after {
            out.push(spot_of_leaf(doc, leaf(doc, c, false), false));
        }
        if let Some(c) = before {
            out.push(spot_of_leaf(doc, leaf(doc, c, true), true));
        }
        if after.is_none() && before.is_none() {
            out.push((n, 0));
        }
    }
    // Um nó sem lugar na tela (só espaços): o vizinho mais perto.
    let all: Vec<NodeId> = doc.descendants(root).collect();
    let from = out.first().map_or(n, |s| s.0);
    if let Some(i) = all.iter().position(|&x| x == from) {
        let near = |x: &&NodeId| text(doc, **x).is_some() || is_atom(doc, **x);
        let back = all[..i].iter().rev().filter(near).take(2);
        out.extend(back.map(|&x| spot_of_leaf(doc, x, true)));
        let next = all[i + 1..].iter().filter(near).take(2);
        out.extend(next.map(|&x| spot_of_leaf(doc, x, false)));
    }
    out.push((root, 0));
    out
}

/// O ponto do documento que um lugar da tela representa.
fn point_of(doc: &Document, (n, raw): Spot, root: NodeId) -> Point {
    if let Some(t) = text(doc, n) {
        return (n, to_units(t, raw));
    }
    match doc.parent(n) {
        Some(p) if n != root => (p, child_index(doc, n) + u32::from(raw > 0)),
        _ => (n, 0),
    }
}

// ----------------------------------------------------------------- seleção

/// Âncora e foco da seleção espelhada.
pub(crate) fn points(s: &State) -> Option<(Point, Point)> {
    let (id, back) = s.edit.sel?;
    let (a, b) = s.ranges.get(id)?;
    if !s.doc.is_connected(a.0) || !s.doc.is_connected(b.0) {
        return None;
    }
    Some(if back { (b, a) } else { (a, b) })
}

/// Os bytes que o intervalo pega de cada nó de texto (e os `<br>`).
fn covered(doc: &Document, a: Point, b: Point) -> rush_dom::NodeMap<(u32, u32)> {
    let mut out = rush_dom::NodeMap::default();
    let end = |n: NodeId| text(doc, n).map(|t| t.len() as u32);
    let mut add = |n: NodeId, from: u32, to: u32| {
        if from < to {
            out.insert(n, (from, to));
        }
    };
    if let (true, Some(t)) = (a.0 == b.0, text(doc, a.0)) {
        add(a.0, to_byte(t, a.1), to_byte(t, b.1));
        return out;
    }
    let after = |n: NodeId| {
        let mut n = n;
        loop {
            if let Some(x) = doc.next_sibling(n) {
                return Some(x);
            }
            n = doc.parent(n)?;
        }
    };
    let start_at = |(n, off): Point| match text(doc, n) {
        Some(_) => Some(n),
        None => doc
            .children(n)
            .nth(off as usize)
            .or_else(|| doc.children(n).last().map_or(after(n), after)),
    };
    let mut cur = start_at(a);
    let stop = if text(doc, b.0).is_some() {
        Some(b.0)
    } else {
        start_at(b)
    };
    while let Some(n) = cur {
        if Some(n) == stop {
            if let (true, Some(t)) = (n == b.0, text(doc, n)) {
                add(n, 0, to_byte(t, b.1));
            }
            break;
        }
        if let Some(len) = end(n) {
            let from = if n == a.0 {
                to_byte(text(doc, n).unwrap_or(""), a.1)
            } else {
                0
            };
            add(n, from, len);
        } else if doc.is_tag(n, "br") {
            add(n, 0, 1);
        }
        cur = doc.children(n).next().or_else(|| after(n));
    }
    out
}

/// Entrega ao layout a seleção e o cursor de agora.
pub(crate) fn publish(s: &mut State) {
    if s.edit.sel.is_none() && s.edit.key.is_none() {
        return;
    }
    let sel = points(s);
    let active = !s.frames.inactive;
    let host = focused_host(s);
    let key: ShownKey = (s.doc.epoch(), sel, host, active);
    if s.edit.key.as_ref() == Some(&key) {
        return;
    }
    let shown = sel.map(|(a, f)| {
        let mut v = Shown::default();
        if a == f {
            let root = host.filter(|h| active && host_of(&s.doc, f.0) == Some(*h));
            if let Some(root) = root {
                v.caret = spots(&s.doc, root, f);
            }
        } else {
            let (from, to) = in_order(s, a, f);
            v.ranges = covered(&s.doc, from, to);
        }
        v
    });
    let node = sel.map(|p| p.1 .0).or(host).or_else(|| s.doc.body());
    if selection::show(shown.filter(|v| *v != Shown::default())) {
        if let Some(n) = node {
            repaint(s, n);
        }
    }
    s.edit.key = sel.map(|_| (s.doc.epoch(), sel, host, active));
}

fn in_order(s: &State, a: Point, b: Point) -> (Point, Point) {
    if crate::ranges::is_after(s, a, b) {
        (b, a)
    } else {
        (a, b)
    }
}

/// Pede uma pintura sem invalidar as posições já medidas.
pub(crate) fn repaint(s: &mut State, n: NodeId) {
    let before = s.doc.epoch();
    let el = if s.doc.element(n).is_some() {
        n
    } else {
        s.doc.parent(n).unwrap_or(n)
    };
    s.doc.touch_node(el);
    let now = s.doc.epoch();
    if let Some(m) = s.edit.map.as_mut().filter(|m| m.epoch == before) {
        m.epoch = now;
    }
    if let Some((e, _)) = s.boxes.as_mut().filter(|b| b.0 == before) {
        *e = now;
    }
}

// --------------------------------------------------------- textos na tela

/// Alguém edita ou tem uma seleção: os textos na tela serão pedidos.
fn in_use(s: &State) -> bool {
    s.edit.sel.is_some()
}

/// Este layout síncrono deve guardar os textos.
pub(crate) fn wants_texts(s: &mut State) -> bool {
    std::mem::take(&mut s.edit.want) || (s.edit.map.is_some() && in_use(s))
}

/// O embutidor acabou de diagramar: guarda os textos se alguém os usa.
pub(crate) fn note_tree(s: &mut State, epoch: u64, tree: &LayoutTree) {
    if s.edit.map.is_none() {
        return;
    }
    if in_use(s) {
        keep_tree(s, epoch, tree);
    } else {
        // Ninguém mais edita: mede de novo quando pedirem.
        s.edit.map = None;
    }
}

pub(crate) fn keep_tree(s: &mut State, epoch: u64, tree: &LayoutTree) {
    let m = crate::geom::measurer(s);
    let runs = Rc::new(rush_layout::document_runs(tree, &*m));
    let moved = tree.scrolls.iter().filter(|b| b.scroll != [0.0; 2]);
    let scrolls = moved.map(|b| (b.node, b.scroll)).collect();
    s.edit.map = Some(Map {
        epoch,
        scrolls,
        runs,
    });
}

/// O documento mudou sem mexer no layout.
pub(crate) fn map_unchanged(s: &mut State, epoch: u64) {
    if let Some(m) = s.edit.map.as_mut() {
        m.epoch = epoch;
    }
}

fn map_current(s: &State) -> bool {
    let Some(m) = &s.edit.map else {
        return false;
    };
    m.epoch == s.doc.epoch()
        && s.box_scrolls.iter().all(|(n, b)| {
            let was = m.scrolls.iter().find(|x| x.0 == *n);
            let was = was.map_or([0.0; 2], |x| x.1);
            (0..2).all(|i| (b.pos[i].min(b.max[i]).max(0.0) - was[i]).abs() < 0.5)
        })
}

fn text_map(s: &mut State) -> Rc<Vec<TextRun>> {
    if !map_current(s) {
        s.edit.want = true;
        crate::geom::flush_text(s);
        s.edit.want = false;
    }
    let m = s.edit.map.as_ref();
    m.map(|m| m.runs.clone()).unwrap_or_default()
}

/// Um lugar em que o cursor para: o ponto, onde aparece e a letra seguinte
/// (`\n` no fim de uma linha de verdade, `\u{FFFC}` antes de uma imagem).
struct Stop {
    at: Spot,
    order: u32,
    x: f32,
    mid: f32,
    top: f32,
    bottom: f32,
    block: NodeId,
    next: char,
}

impl Stop {
    fn same_line(&self, o: &Stop) -> bool {
        self.block == o.block && self.top < o.mid && o.mid < self.bottom
    }
}

/// Os lugares do cursor em `root`, na ordem do documento.
fn stops(s: &mut State, root: NodeId) -> Vec<Stop> {
    let map = text_map(s);
    let m = crate::geom::measurer(s);
    let order: rush_dom::NodeMap<u32> = std::iter::once(root)
        .chain(s.doc.descendants(root))
        .zip(0..)
        .collect();
    let mut runs: Vec<(u32, u32, &TextRun)> = map
        .iter()
        .filter_map(|r| {
            let p = r.pieces().first()?;
            Some((*order.get(&p.node)?, p.raw, r))
        })
        .collect();
    runs.sort_by_key(|r| (r.0, r.1));
    let mut out: Vec<Stop> = Vec::new();
    // O fim do trecho anterior e se nele há texto.
    let mut open: Option<(f32, bool)> = None;
    for (_, _, r) in runs {
        let src = r.pieces();
        let end = src.iter().map(|p| p.at + p.len).max().unwrap_or(0);
        let mut shown = String::from(&*r.text);
        while (shown.len() as u32) < end {
            shown.push(' ');
        }
        let marker = end == 0;
        let mk = |at: Spot, x: f32, next: char| Stop {
            at,
            order: order.get(&at.0).copied().unwrap_or(0),
            x,
            mid: r.top + r.height / 2.0,
            top: r.top,
            bottom: r.bottom(),
            block: r.block(),
            next,
        };
        let first = src[0];
        let here = mk((first.node, first.raw), r.x, ' ');
        let joined = match (out.last(), open) {
            (Some(l), Some((x, _))) => {
                l.same_line(&here) && (x - r.x).abs() < 0.75 && {
                    // Espaços sumidos na virada separam as duas posições.
                    l.at.0 != here.at.0 || l.at.1 == here.at.1
                }
            }
            _ => false,
        };
        let atom_next = |raw: u32| if raw == 0 { '\u{FFFC}' } else { '\n' };
        if marker {
            let is_br = s.doc.is_tag(first.node, "br") || text(&s.doc, first.node).is_some();
            let next = if is_br || first.node == root {
                '\n'
            } else {
                atom_next(first.raw)
            };
            // O fim de uma linha com texto já é um lugar.
            let had_text = open.is_some_and(|o| o.1);
            // Depois de uma imagem, mesmo sem largura, é outro lugar.
            if joined && (had_text || !is_br) && (is_br || first.raw == 0) {
                if let Some(l) = out.last_mut() {
                    l.next = next;
                }
                open = Some((r.x, !is_br));
                continue;
            }
            out.push(mk(here.at, r.x, next));
            open = Some((r.x, !is_br));
            continue;
        }
        let mut b = 0u32;
        for g in rush_unicode::grapheme::graphemes(&shown) {
            let ch = g.chars().next().unwrap_or(' ');
            let here = src.iter().find(|p| p.at <= b && b < p.at + p.len);
            let at = b;
            b += g.len() as u32;
            let Some(p) = here else { continue };
            if p.len != p.raw_len && at != p.at {
                continue;
            }
            if at == 0 && joined {
                if let Some(l) = out.last_mut() {
                    l.next = ch;
                }
                continue;
            }
            let spot = (p.node, p.raw_of(at));
            let x = r.caret(&*m, spot).map_or(r.x, |c| c.x);
            out.push(mk(spot, x, ch));
        }
        let last = src[src.len() - 1];
        let spot = (last.node, last.raw_end());
        let x = r.caret(&*m, spot).map_or(r.right(), |c| c.x);
        out.push(mk(spot, x, '\n'));
        open = Some((x, true));
    }
    // Entre duas linhas do mesmo texto não há quebra: o fim da primeira vale
    // pelo espaço que sumiu ali, ou é o começo da segunda.
    let mut i = 0;
    while i + 1 < out.len() {
        let (a, b) = (&out[i], &out[i + 1]);
        if a.next == '\n' && a.at.0 == b.at.0 && a.block == b.block && !a.same_line(b) {
            let raw = text(&s.doc, a.at.0).unwrap_or("");
            let gap = raw.get(a.at.1 as usize..b.at.1 as usize).unwrap_or("");
            if gap.is_empty() {
                out.remove(i);
                continue;
            }
            let hard = b.at.1 - a.at.1 == 1 && gap == "\n" && keeps_lines(s, a.at.0);
            if !hard {
                out[i].next = ' ';
            }
        }
        i += 1;
    }
    out
}

/// O texto do nó mostra as quebras de linha dele (`white-space: pre`).
fn keeps_lines(s: &State, n: NodeId) -> bool {
    let st = s.doc.parent(n).and_then(|p| s.styles()?.get(p));
    st.is_some_and(|c| c.white_space.keeps_newlines())
}

/// Índice do lugar em que o ponto está.
fn stop_at(s: &State, list: &[Stop], root: NodeId, p: Point) -> usize {
    let all = spots(&s.doc, root, p);
    for at in &all[..all.len().min(2)] {
        if let Some(i) = list.iter().position(|x| x.at == *at) {
            return i;
        }
    }
    let order: rush_dom::NodeMap<u32> = std::iter::once(root)
        .chain(s.doc.descendants(root))
        .zip(0..)
        .collect();
    let at = all[0];
    let key = (order.get(&at.0).copied().unwrap_or(0), at.1);
    list.partition_point(|x| (x.order, x.at.1) <= key)
        .saturating_sub(1)
}

/// O ponto de `root` mais perto de `(x, y)` (coordenadas da janela).
fn hit(s: &mut State, root: NodeId, (x, y): (f32, f32)) -> Option<Point> {
    let map = text_map(s);
    let m = crate::geom::measurer(s);
    let (sx, sy) = s.scroll;
    let inside = |r: &&TextRun| {
        r.pieces()
            .first()
            .is_some_and(|p| s.doc.contains(root, p.node))
    };
    let mut best: Option<((f32, f32), &TextRun, f32)> = None;
    for r in map.iter().filter(inside) {
        let (px, py) = if r.fixed { (x, y) } else { (x + sx, y + sy) };
        let far = |v: f32, a: f32, b: f32| (a - v).max(v - b).max(0.0);
        let dy = far(py, r.top, r.bottom());
        let dx = far(px, r.x, r.right());
        // Linhas a menos de 2 px são a mesma: decide a coluna.
        let better = best.as_ref().map_or(true, |b| {
            if (dy - b.0 .0).abs() < 2.0 {
                dx < b.0 .1
            } else {
                dy < b.0 .0
            }
        });
        if better {
            best = Some(((dy, dx), r, px));
        }
    }
    let (_, r, px) = best?;
    let at = r.point_at(px, &*m)?;
    Some(point_of(&s.doc, at, root))
}

/// O traço do cursor no ponto, em px do documento, e se é de caixa fixa.
fn caret_rect(s: &mut State, root: NodeId, p: Point) -> Option<(Rect, bool)> {
    let map = text_map(s);
    let m = crate::geom::measurer(s);
    let all = map.iter().enumerate().map(|(i, r)| (i, r.pieces()));
    spots(&s.doc, root, p).into_iter().find_map(|at| {
        let r = &map[piece_for(all.clone(), at)?];
        Some((r.caret(&*m, at)?, r.fixed))
    })
}

/// Rola as caixas e a página até o cursor aparecer.
pub(crate) fn reveal(s: &mut State) {
    let Some((_, f)) = points(s) else { return };
    let Some(root) = host_of(&s.doc, f.0) else {
        return;
    };
    let Some((mut c, fixed)) = caret_rect(s, root, f) else {
        return;
    };
    let mut cur = Some(f.0);
    while let Some(n) = cur {
        cur = s.doc.parent(n);
        let Some(sc) = s.box_scrolls.get(&n).copied() else {
            continue;
        };
        let Some(b) = crate::geom::flow_rect(s, n) else {
            continue;
        };
        let mut to = sc.pos;
        for (i, (lo, len, from, size)) in [(c.x, c.w, b.x, b.w), (c.y, c.h, b.y, b.h)]
            .into_iter()
            .enumerate()
        {
            let pad = 4.0f32.min((size - len).max(0.0) / 2.0);
            let over = if lo < from + pad {
                lo - from - pad
            } else {
                (lo + len - from - size + pad).max(0.0)
            };
            to[i] = (sc.pos[i] + over).clamp(0.0, sc.max[i].max(0.0));
        }
        if to != sc.pos {
            c = c.translate(sc.pos[0] - to[0], sc.pos[1] - to[1]);
            if let Some(b) = s.box_scrolls.get_mut(&n) {
                b.pos = to;
            }
            s.box_scroll_requests.insert(n, to);
            crate::geom::unstick(s);
        }
    }
    s.edit.caret = Some((c, fixed));
    if fixed {
        return;
    }
    let [_, dy] = crate::geom::stuck_now(s).shift(root, false);
    c.y += dy;
    let (top, h) = (s.scroll.1, s.viewport.1);
    let to = if c.y < top {
        c.y - 8.0
    } else if c.bottom() > top + h {
        c.bottom() - h + 8.0
    } else {
        return;
    };
    s.scroll_request = Some((s.scroll.0, to.max(0.0)));
}

// ------------------------------------------------------------------- mouse

fn select(rt: &mut Runtime, a: Point, f: Point) {
    let args = [
        wrap(rt, a.0),
        Value::Number(f64::from(a.1)),
        wrap(rt, f.0),
        Value::Number(f64::from(f.1)),
    ];
    dom::call_hook(rt, "select", &args);
}

/// A palavra ou o bloco em volta do ponto.
fn unit(s: &mut State, root: NodeId, p: Point, clicks: u8) -> (Point, Point) {
    let list = stops(s, root);
    if clicks < 2 || list.is_empty() {
        return (p, p);
    }
    let i = stop_at(s, &list, root, p);
    let (a, b) = if clicks == 2 {
        let t: Vec<char> = list.iter().map(|x| x.next).collect();
        let (a, b) = fields::word_at(&t, i);
        // O fim da linha não faz parte da palavra.
        if t[a] == '\n' {
            (i, i)
        } else {
            (a, b.min(list.len() - 1))
        }
    } else {
        let block = list[i].block;
        let same = |x: &Stop| x.block == block;
        let a = list[..i].iter().rev().take_while(|x| same(x)).count();
        let b = list[i..].iter().take_while(|x| same(x)).count();
        (i - a, i + b.max(1) - 1)
    };
    let at = |k: usize| point_of(&s.doc, list[k].at, root);
    (at(a), at(b))
}

/// Botão esquerdo num lugar editável: põe o cursor e começa a seleção.
pub(crate) fn press(rt: &mut Runtime, root: NodeId, at: (f32, f32), mods: Modifiers) {
    let now = Instant::now();
    let to = with(|s| {
        s.edit.goal = None;
        let p = hit(s, root, at)?;
        let near = s.edit.click.filter(|(t, x, y, _)| {
            now.duration_since(*t) <= Duration::from_millis(500)
                && (x - at.0).abs() <= 4.0
                && (y - at.1).abs() <= 4.0
        });
        let clicks = near.map_or(1, |c| c.3 % 3 + 1);
        s.edit.click = Some((now, at.0, at.1, clicks));
        let (mut a, b) = unit(s, root, p, clicks);
        if mods.shift {
            if let Some((anchor, _)) = points(s) {
                a = anchor;
            }
        }
        s.edit.drag = Some((root, (a, if clicks > 1 { b } else { a }), clicks));
        Some((a, b))
    });
    if let Some((a, b)) = to {
        select(rt, a, b);
    }
}

/// Botão direito: o cursor vai para o ponto, a não ser que ele esteja
/// dentro da seleção.
pub(crate) fn context_press(rt: &mut Runtime, root: NodeId, at: (f32, f32)) {
    use crate::ranges::is_after;
    let to = with(|s| {
        let p = hit(s, root, at)?;
        let kept = points(s).is_some_and(|(a, b)| {
            let (a, b) = in_order(s, a, b);
            a != b && !is_after(s, a, p) && !is_after(s, p, b)
        });
        (!kept).then_some(p)
    });
    if let Some(p) = to {
        select(rt, p, p);
    }
}

/// O ponto está em cima do que está selecionado?
pub(crate) fn on_selection(rt: &mut Runtime, target: NodeId, (x, y): (f32, f32)) -> bool {
    // Num lugar editável, só a seleção dele.
    let same =
        with(|s| points(s).is_some_and(|(a, _)| host_of(&s.doc, target) == host_of(&s.doc, a.0)));
    same && selection_boxes(rt).iter().any(|r| r.contains(x, y))
}

/// As caixas do que está selecionado, na janela.
pub(crate) fn selection_boxes(rt: &mut Runtime) -> Vec<Rect> {
    let id = with(|s| {
        let (a, b) = points(s)?;
        (a != b).then_some(s.edit.sel?.0)
    });
    let Some(id) = id else { return Vec::new() };
    let id = Value::Number(f64::from(id));
    let Ok(v) = range_boxes(rt, Value::Undefined, &[id]) else {
        return Vec::new();
    };
    let v: Vec<f32> = rush_js::embed::array_values(rt, v)
        .into_iter()
        .filter_map(|v| match v {
            Value::Number(n) => Some(n as f32),
            _ => None,
        })
        .collect();
    v.chunks_exact(4)
        .map(|b| Rect::new(b[0], b[1], b[2], b[3]))
        .collect()
}

pub(crate) fn dragging(s: &State) -> bool {
    s.edit.drag.is_some()
}

pub(crate) fn release(s: &mut State) {
    s.edit.drag = None;
}

/// Ponteiro andando com o botão apertado: a seleção vai até ele.
pub(crate) fn drag(rt: &mut Runtime, at: (f32, f32)) {
    let to = with(|s| {
        let (root, (a, b), clicks) = s.edit.drag?;
        if !s.doc.is_connected(root) || !s.doc.is_connected(a.0) || !s.doc.is_connected(b.0) {
            s.edit.drag = None;
            return None;
        }
        let p = hit(s, root, at)?;
        let (from, to) = unit(s, root, p, clicks);
        let next = if crate::ranges::is_after(s, a, from) {
            (b, from)
        } else {
            (a, to)
        };
        (points(s) != Some(next)).then_some(next)
    });
    if let Some((a, b)) = to {
        select(rt, a, b);
        with(reveal);
    }
}

/// Seleção feita com o mouse no texto da página, ou nenhuma.
pub(crate) fn page_selected(s: &mut State, text: String, at: Option<(Spot, Spot)>) {
    s.selection_text = text;
    s.selection_seq = s.selection_seq.wrapping_add(1);
    s.selection_cleared = false;
    s.edit.sel = None;
    s.edit.page = at;
}

/// Onde um clique não muda a seleção: botões e `user-select: none`.
pub(crate) fn keeps_selection(s: &mut State, target: NodeId) -> bool {
    if host_of(&s.doc, target).is_some() {
        return false;
    }
    crate::computed::ensure_styles(s);
    let el = std::iter::successors(Some(target), |&n| s.doc.parent(n))
        .find(|&n| s.doc.element(n).is_some());
    let none = el.and_then(|n| s.styles()?.get(n)).is_some_and(|c| {
        let inh = c.inh.as_deref();
        inh.is_some_and(|i| i.user_select_none)
    });
    none || std::iter::successors(el, |&n| s.doc.parent(n))
        .any(|n| matches!(s.doc.tag(n), Some("button" | "select" | "input")))
}

/// O foco chegou: num lugar editável, o cursor vai para o começo se não
/// estava dentro; num campo, a seleção do documento acaba.
pub(crate) fn focused(rt: &mut Runtime, id: NodeId) {
    let start = with(|s| {
        if focused_host(s) != Some(id) {
            let field = matches!(s.doc.tag(id), Some("input" | "textarea"));
            return (field && s.edit.sel.is_some()).then_some(None);
        }
        if points(s).is_some_and(|(_, f)| host_of(&s.doc, f.0) == Some(id)) {
            return None;
        }
        let doc = &s.doc;
        let first = doc.descendants(id).find(|&n| match text(doc, n) {
            Some(t) => !t.trim_matches([' ', '\n', '\t']).is_empty(),
            None => is_atom(doc, n),
        });
        Some(Some(match first {
            Some(n) => point_of(doc, (n, 0), id),
            None => {
                let n = leaf(doc, id, false);
                (if text(doc, n).is_some() { id } else { n }, 0)
            }
        }))
    });
    match start {
        Some(Some(p)) => select(rt, p, p),
        Some(None) => {
            dom::call_hook(rt, "select", &[]);
        }
        None => {}
    }
}

// ----------------------------------------------------------------- teclado

/// Para onde a tecla leva o foco da seleção.
fn moved(s: &mut State, root: NodeId, key: &str, ctrl: bool) -> Option<Point> {
    let (_, f) = points(s)?;
    let list = stops(s, root);
    if list.is_empty() {
        return None;
    }
    let i = stop_at(s, &list, root, f);
    let last = list.len() - 1;
    let goal = s.edit.goal.take();
    let chars = || -> Vec<char> { list.iter().map(|x| x.next).collect() };
    let line = |i: usize| {
        let a = (0..i).rev().take_while(|&k| list[k].same_line(&list[i]));
        let b = (i..=last).take_while(|&k| list[k].same_line(&list[i]));
        (i - a.count(), i + b.count() - 1)
    };
    let to = match key {
        "ArrowLeft" if ctrl => fields::word_left(&chars(), i),
        "ArrowRight" if ctrl => fields::word_right(&chars(), i).min(last),
        "ArrowLeft" => i.saturating_sub(1),
        "ArrowRight" => (i + 1).min(last),
        "Home" if ctrl => 0,
        "End" if ctrl => last,
        "Home" => line(i).0,
        "End" => line(i).1,
        "ArrowUp" | "ArrowDown" | "PageUp" | "PageDown" => {
            let up = key.ends_with("Up");
            let x = goal.unwrap_or(list[i].x);
            s.edit.goal = Some(x);
            let page = key.starts_with("Page");
            let from = &list[i];
            let far = if page {
                (s.viewport.1 * 0.8).max(from.bottom - from.top)
            } else {
                0.0
            };
            // A linha mais perto do outro lado do cursor.
            let dist = |k: &Stop| {
                let d = if up {
                    from.mid - k.mid
                } else {
                    k.mid - from.mid
                };
                (d > 2.0 && (k.top - from.top).abs() > 1.0).then_some((d - far).abs())
            };
            let near = list.iter().filter_map(dist).reduce(f32::min);
            match near {
                None if up => line(i).0,
                None => line(i).1,
                Some(near) => {
                    let row = |k: &usize| dist(&list[*k]).is_some_and(|d| d < near + 3.0);
                    let off = |k: &usize| (list[*k].x - x).abs();
                    let hit = (0..=last)
                        .filter(row)
                        .min_by(|a, b| off(a).total_cmp(&off(b)));
                    hit.unwrap_or(i)
                }
            }
        }
        _ => return None,
    };
    Some(point_of(&s.doc, list[to].at, root))
}

/// O que `Backspace`/`Delete` apaga a partir do cursor.
fn erase_range(s: &mut State, root: NodeId, back: bool, ctrl: bool) -> Option<(Point, Point)> {
    let (a, f) = points(s)?;
    if a != f {
        return Some(in_order(s, a, f));
    }
    let list = stops(s, root);
    if list.is_empty() {
        return None;
    }
    let i = stop_at(s, &list, root, f);
    let t: Vec<char> = list.iter().map(|x| x.next).collect();
    let to = match (back, ctrl) {
        (true, true) => {
            let k = fields::word_left(&t, i);
            // A quebra antes do cursor sai sozinha.
            if i > 0 && t[i - 1] == '\n' {
                i - 1
            } else {
                (k..i).rev().find(|&j| t[j] == '\n').map_or(k, |j| j + 1)
            }
        }
        (true, false) => i.checked_sub(1)?,
        (false, true) if t[i] == '\n' => i + 1,
        (false, true) => {
            let k = fields::word_right(&t, i);
            (i..k).find(|&j| t[j] == '\n').unwrap_or(k)
        }
        (false, false) => i + 1,
    };
    let to = to.min(list.len() - 1);
    if to == i {
        return None;
    }
    let (lo, hi) = (to.min(i), to.max(i));
    let at = |k: usize| point_of(&s.doc, list[k].at, root);
    let own = |k: usize| if k == i { f } else { at(k) };
    Some((own(lo), own(hi)))
}

/// Pede a `edit.js` uma mudança: o `inputType`, o texto e o trecho atingido.
pub(crate) fn command(
    rt: &mut Runtime,
    root: NodeId,
    kind: &str,
    data: Option<&str>,
    range: Option<(Point, Point)>,
) -> bool {
    let mut args = vec![wrap(rt, root), rt.new_string(kind)];
    args.push(match data {
        Some(d) => rt.new_string(d),
        None => Value::Null,
    });
    if let Some((a, b)) = range {
        args.push(wrap(rt, a.0));
        args.push(Value::Number(f64::from(a.1)));
        args.push(wrap(rt, b.0));
        args.push(Value::Number(f64::from(b.1)));
    }
    let done = !matches!(dom::call_hook(rt, "edit", &args), Value::Bool(false));
    with(|s| {
        s.edit.goal = None;
        crate::typed::note(s, root);
        reveal(s);
    });
    done
}

/// Tecla num lugar editável. `false`: não é com ele.
pub(crate) fn key(rt: &mut Runtime, root: NodeId, key: &str, text: &str, mods: Modifiers) -> bool {
    let ctrl = mods.ctrl || mods.meta;
    let is = |k: &str| ctrl && !mods.alt && key.eq_ignore_ascii_case(k);
    match key {
        "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" | "PageUp"
        | "PageDown" => {
            let Some((a, f)) = with(|s| points(s)) else {
                return false;
            };
            if a != f && !mods.shift && !ctrl && matches!(key, "ArrowLeft" | "ArrowRight") {
                // Sem Shift, a seleção vira cursor na ponta da seta.
                let (lo, hi) = with(|s| in_order(s, a, f));
                let to = if key == "ArrowLeft" { lo } else { hi };
                select(rt, to, to);
                return true;
            }
            if let Some(to) = with(|s| moved(s, root, key, ctrl)) {
                select(rt, if mods.shift { a } else { to }, to);
                with(reveal);
            }
            return true;
        }
        "Backspace" | "Delete" => {
            let back = key == "Backspace";
            if !back && mods.shift {
                copy(rt, true);
                return true;
            }
            let collapsed = with(|s| points(s).map_or(true, |(a, f)| a == f));
            let kind = match (back, ctrl && collapsed) {
                (true, true) => "deleteWordBackward",
                (true, false) => "deleteContentBackward",
                (false, true) => "deleteWordForward",
                (false, false) => "deleteContentForward",
            };
            let range = with(|s| erase_range(s, root, back, ctrl));
            command(rt, root, kind, None, range);
            return true;
        }
        "Enter" if !ctrl => {
            let kind = if mods.shift {
                "insertLineBreak"
            } else {
                "insertParagraph"
            };
            command(rt, root, kind, None, None);
            return true;
        }
        _ => {}
    }
    if is("a") {
        let args = [wrap(rt, root)];
        dom::call_hook(rt, "selectAll", &args);
        return true;
    }
    if is("c") || is("x") {
        copy(rt, is("x"));
        return true;
    }
    let format = [
        ("b", "formatBold"),
        ("i", "formatItalic"),
        ("u", "formatUnderline"),
        ("y", "historyRedo"),
        (
            "z",
            if mods.shift {
                "historyRedo"
            } else {
                "historyUndo"
            },
        ),
    ];
    if let Some((_, kind)) = format.iter().find(|(k, _)| is(k)) {
        command(rt, root, kind, None, None);
        return true;
    }
    if ctrl {
        return false;
    }
    let one = key.chars().count() == 1 && !key.chars().any(char::is_control);
    let txt = if !text.is_empty() {
        text
    } else if one {
        key
    } else {
        ""
    };
    if txt.is_empty() || mods.alt || txt.chars().any(char::is_control) {
        return false;
    }
    command(rt, root, "insertText", Some(txt), None);
    true
}

/// `copy` (ou `cut`) da seleção, com o evento que a página pode tratar.
pub(crate) fn copy(rt: &mut Runtime, cut: bool) -> bool {
    let k = rt.new_string(if cut { "cut" } else { "copy" });
    matches!(dom::call_hook(rt, "copy", &[k]), Value::Bool(true))
}

// ------------------------------------------------------------ para o JS

fn edit_host(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = this_node(rt, arg(args, 0))?;
    Ok(match with(|s| host_of(&s.doc, n)) {
        Some(h) => wrap(rt, h),
        None => Value::Null,
    })
}

/// `selMirror(range, para_trás)`: a seleção mudou; `0` tira.
fn sel_mirror(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let back = matches!(arg(args, 1), Value::Bool(true));
    let host = with(|s| {
        s.edit.sel = (id != 0).then_some((id, back));
        let (_, f) = points(s)?;
        let host = host_of(&s.doc, f.0)?;
        (s.focused != Some(host)).then_some(host)
    });
    if let Some(h) = host {
        // No Chrome, selecionar dentro de um lugar editável dá foco a ele.
        dom::set_focus_node(rt, Some(h), false);
    }
    Ok(Value::Undefined)
}

fn page_selection(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let Some((a, b)) = with(|s| {
        let live = |p: Spot| {
            let known = p.0.index() < s.doc.len() && s.doc.is_connected(p.0);
            known.then(|| point_of(&s.doc, p, NodeId::ROOT))
        };
        let (a, b) = s.edit.page?;
        Some((live(a)?, live(b)?))
    }) else {
        return Ok(Value::Null);
    };
    let (x, y) = (wrap(rt, a.0), wrap(rt, b.0));
    let n = |v: u32| Value::Number(f64::from(v));
    Ok(rt.new_array(&[x, n(a.1), y, n(b.1)]))
}

/// O texto da seleção como aparece na tela, ou `null` se nada dela aparece.
fn shown_text(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let t = with(|s| {
        let (a, f) = points(s)?;
        let (a, b) = in_order(s, a, f);
        let ranges = covered(&s.doc, a, b);
        let map = text_map(s);
        let t = selection::selected_text(&map, &ranges);
        (!t.is_empty()).then_some(t)
    });
    Ok(match t {
        Some(t) => rt.new_string(&t),
        None => Value::Null,
    })
}

/// Caixas do intervalo na janela: `[x, y, l, a, …]`, uma por linha.
fn range_boxes(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let boxes = with(|s| {
        s.geometry_used = true;
        let Some((a, b)) = s.ranges.get(id) else {
            return Vec::new();
        };
        if !s.doc.is_connected(a.0) {
            return Vec::new();
        }
        let map = text_map(s);
        let m = crate::geom::measurer(s);
        let (sx, sy) = s.scroll;
        let mut out: Vec<Rect> = Vec::new();
        let mut add = |r: Rect, fixed: bool| {
            let r = if fixed { r } else { r.translate(-sx, -sy) };
            out.push(r);
        };
        if a == b {
            // Um intervalo vazio num texto tem a caixa do cursor.
            if text(&s.doc, a.0).is_some() {
                let root = s.doc.parent(a.0).unwrap_or(a.0);
                if let Some((mut r, fixed)) = caret_rect(s, root, a) {
                    r.w = 0.0;
                    add(r, fixed);
                }
            }
        } else {
            let ranges = covered(&s.doc, a, b);
            for r in map.iter() {
                let mut seen = None;
                for p in r.pieces() {
                    if seen == Some(p.node) {
                        continue;
                    }
                    seen = Some(p.node);
                    // Um `<br>` conta como elemento, não como texto.
                    let hit = ranges.get(&p.node);
                    let Some(&(from, to)) = hit.filter(|_| text(&s.doc, p.node).is_some()) else {
                        continue;
                    };
                    for b in r.rects(&*m, p.node, from, to) {
                        add(b, r.fixed);
                    }
                }
            }
        }
        out
    });
    let flat: Vec<Value> = boxes
        .iter()
        .flat_map(|r| [r.x, r.y, r.w, r.h])
        .map(|v| Value::Number(f64::from(v)))
        .collect();
    Ok(rt.new_array(&flat))
}

/// `caretRangeFromPoint`: o ponto do texto em `(x, y)`.
fn caret_from_point(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let (x, y) = (num_arg(rt, args, 0)? as f32, num_arg(rt, args, 1)? as f32);
    let p = with(|s| {
        let (w, h) = s.viewport;
        if !(0.0..=w).contains(&x) || !(0.0..=h).contains(&y) {
            return None;
        }
        let el = crate::geom::hits_now(s, x, y).into_iter().next()?;
        let found = hit(s, el, (x, y));
        found.or_else(|| Some((s.doc.parent(el)?, child_index(&s.doc, el))))
    });
    Ok(match p {
        Some((n, off)) => {
            let n = wrap(rt, n);
            rt.new_array(&[n, Value::Number(f64::from(off))])
        }
        None => Value::Null,
    })
}

/// `modify`: para onde a seleção vai com a tecla equivalente.
fn sel_modify(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let key = dom::str_arg(rt, args, 0)?;
    let ctrl = matches!(arg(args, 1), Value::Bool(true));
    let p = with(|s| {
        let (_, f) = points(s)?;
        let root = host_of(&s.doc, f.0).or_else(|| s.doc.body())?;
        moved(s, root, &key, ctrl)
    });
    Ok(match p {
        Some((n, off)) => {
            let n = wrap(rt, n);
            rt.new_array(&[n, Value::Number(f64::from(off))])
        }
        None => Value::Null,
    })
}

/// `selErase(para_trás)`: o que `delete`/`forwardDelete` apaga.
fn sel_erase(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let back = matches!(arg(args, 0), Value::Bool(true));
    let r = with(|s| {
        let (_, f) = points(s)?;
        let root = host_of(&s.doc, f.0)?;
        erase_range(s, root, back, false)
    });
    let Some((a, b)) = r else {
        return Ok(Value::Null);
    };
    let (x, y) = (wrap(rt, a.0), wrap(rt, b.0));
    let n = |v: u32| Value::Number(f64::from(v));
    Ok(rt.new_array(&[x, n(a.1), y, n(b.1)]))
}

fn focused_node(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(
        match with(|s| s.focused.filter(|f| s.doc.is_connected(*f))) {
            Some(n) => wrap(rt, n),
            None => Value::Null,
        },
    )
}

fn set_clipboard(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let t = dom::str_arg(rt, args, 0)?;
    with(|s| s.clipboard_out = Some(t));
    Ok(Value::Undefined)
}

/// Como o elemento aparece: `[bloco?, espaços preservados?]`.
fn edit_style(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = this_node(rt, arg(args, 0))?;
    let (block, keeps) = with(|s| {
        crate::computed::ensure_styles(s);
        let st = s.styles().and_then(|st| st.get(n));
        st.map_or((false, false), |c| {
            (
                c.display.is_block_level(),
                !c.white_space.collapses_spaces(),
            )
        })
    });
    Ok(rt.new_array(&[Value::Bool(block), Value::Bool(keeps)]))
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("editHost", edit_host as rush_js::NativeFn, 1),
        ("selMirror", sel_mirror, 2),
        ("pageSelection", page_selection, 0),
        ("shownText", shown_text, 0),
        ("rangeBoxes", range_boxes, 1),
        ("caretFromPoint", caret_from_point, 2),
        ("selModify", sel_modify, 2),
        ("selErase", sel_erase, 1),
        ("focusedNode", focused_node, 0),
        ("fieldText", fields::js_selected, 0),
        ("setClipboard", set_clipboard, 1),
        ("editStyle", edit_style, 1),
        ("fieldCommand", fields::js_command, 2),
    ] {
        rt.define_function(n, name, f, len);
    }
}
