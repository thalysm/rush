//! Rolagens pedidas pelo JS: onde descansam (encaixe), se vão aos poucos
//! (`behavior: 'smooth'`, `scroll-behavior`) e o aviso de que pararam
//! (`scrollend`).

use rush_dom::NodeId;
use rush_gfx::Rect;
use rush_js::Runtime;
use rush_layout::snap;

use crate::geom::{self, scroll_node, scroll_pos};
use crate::state::{with, State};

/// Quem rola com a roda faz pausas menores que esta (ms) no mesmo gesto.
const USER_PAUSE: f64 = 100.0;

/// `behavior` de uma chamada de rolagem.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Behavior {
    /// O que o `scroll-behavior` de quem rola disser.
    #[default]
    Auto,
    Instant,
    Smooth,
}

impl Behavior {
    pub(crate) fn parse(v: &str) -> Option<Behavior> {
        Some(match v {
            "auto" => Behavior::Auto,
            "instant" => Behavior::Instant,
            "smooth" => Behavior::Smooth,
            _ => return None,
        })
    }
}

/// Uma rolagem suave em curso.
struct Glide {
    node: NodeId,
    from: [f32; 2],
    to: [f32; 2],
    /// Onde o último passo deixou a caixa: noutro lugar, alguém a rolou.
    at: [f32; 2],
    start: f64,
    ms: f64,
}

/// Um `scrollend` à espera de a rolagem parar.
struct End {
    node: NodeId,
    due: f64,
    by_user: bool,
}

#[derive(Default)]
pub(crate) struct Motion {
    glides: Vec<Glide>,
    ends: Vec<End>,
}

impl Motion {
    pub(crate) fn gliding(&self) -> bool {
        !self.glides.is_empty()
    }

    /// Quando há o que fazer, no relógio da página.
    pub(crate) fn wake(&self, frame: f64) -> Option<f64> {
        let glide = self.gliding().then_some(frame);
        let ends = self.ends.iter().map(|e| e.due.max(frame));
        ends.chain(glide).reduce(f64::min)
    }

    fn end(&mut self, node: NodeId, due: f64, by_user: bool) {
        self.ends.retain(|e| e.node != node);
        self.ends.push(End { node, due, by_user });
    }
}

/// O elemento que rola: a janela é o elemento raiz.
fn scroller(s: &State, id: NodeId) -> NodeId {
    match s.doc.document_element() {
        Some(root) if geom::is_root_scroller(s, id) => root,
        _ => id,
    }
}

fn smooth(s: &mut State, id: NodeId, how: Behavior) -> bool {
    let wants = match how {
        Behavior::Instant => false,
        Behavior::Smooth => true,
        Behavior::Auto => crate::computed::value(s, id, "scroll-behavior") == "smooth",
    };
    wants && !rush_css::prefers_reduced_motion()
}

/// Onde a rolagem de `id` até `to` descansa, com os encaixes dela.
fn snapped(s: &mut State, id: NodeId, to: [f32; 2], by: bool) -> Option<[f32; 2]> {
    crate::computed::ensure_styles(s);
    let snaps = |s: &State| {
        let st = s.styles().and_then(|x| x.get(id));
        st.is_some_and(|st| st.ext().scroll.snap_axes != [false; 2])
    };
    if !snaps(s) {
        return None;
    }
    geom::rect_in_sync(s, id);
    let s = &*s;
    let styles = s.styles()?;
    let style = styles.get(id)?;
    let scroll = scroll_pos(s, id);
    let place = |n: NodeId| {
        let b = geom::flow_rect(s, n)?;
        let [dx, dy] = geom::unlaid_scroll(s, n);
        Some(Rect::new(b.x - dx, b.y - dy, b.w, b.h))
    };
    let (rect, max) = if geom::is_root_scroller(s, id) {
        let (w, h) = s.viewport;
        let end = [(s.doc_width - w).max(0.0), (s.doc_height - h).max(0.0)];
        (Rect::new(scroll[0], scroll[1], w, h), end)
    } else {
        let c = s.box_scrolls.get(&id)?;
        let r = place(id)?;
        let at = |side: usize| style.border_width[side];
        let (x, y) = (r.x + at(rush_style::LEFT), r.y + at(rush_style::TOP));
        (Rect::new(x, y, c.size[0], c.size[1]), c.max)
    };
    let port = snap::Port {
        node: id,
        style,
        rect,
        scroll,
        max,
    };
    // Num `scrollBy`, o ponto onde já está não serve: anda até o próximo.
    let dir = [to[0] - scroll[0], to[1] - scroll[1]];
    let ahead = by.then(|| snap::Ahead {
        from: [0, 1].map(|i| scroll[i] + dir[i].signum()),
        dir,
    });
    let of = |n: NodeId| styles.get(n);
    snap::rest(&s.doc, &port, to, ahead.as_ref(), &of, &place)
}

/// Rola `id` até `to` (`by`: um tanto a partir de onde está) e diz onde ele
/// vai parar.
pub(crate) fn go(s: &mut State, id: NodeId, to: [f32; 2], how: Behavior, by: bool) -> [f32; 2] {
    let id = scroller(s, id);
    s.motion.glides.retain(|g| g.node != id);
    let to = snapped(s, id, to, by).unwrap_or(to);
    let from = scroll_pos(s, id);
    if smooth(s, id, how) {
        // O fim da linha: até onde dá para ir.
        geom::rect_in_sync(s, id);
        let to = geom::reachable(s, id, to);
        let far = (to[0] - from[0]).abs().max((to[1] - from[1]).abs());
        if far >= 1.0 {
            let start = s.now();
            // A duração do Chrome: cresce com a raiz da distância.
            let ms = (f64::from(far).sqrt() / 60.0).min(0.72) * 1000.0;
            s.motion.glides.push(Glide {
                node: id,
                from,
                to,
                at: from,
                start,
                ms,
            });
            return to;
        }
    }
    scroll_node(s, id, to);
    let at = scroll_pos(s, id);
    if at != from {
        let due = s.now();
        s.motion.end(id, due, false);
    }
    at
}

/// `node` rolou na tela sem o JS pedir (ou o pedido dele chegou).
pub(crate) fn note(s: &mut State, node: NodeId) {
    let node = scroller(s, node);
    if s.motion.glides.iter().any(|g| g.node == node) {
        return;
    }
    let now = s.now();
    match s.motion.ends.iter_mut().find(|e| e.node == node) {
        Some(e) if !e.by_user => e.due = e.due.max(now),
        _ => s.motion.end(node, now + USER_PAUSE, true),
    }
}

/// Um passo das rolagens suaves e os `scrollend` das que pararam.
pub(crate) fn step(rt: &mut Runtime) {
    let (window, ended) = with(|s| {
        let now = s.now();
        let mut window = false;
        for mut g in std::mem::take(&mut s.motion.glides) {
            if !s.doc.is_connected(g.node) {
                continue;
            }
            let cur = scroll_pos(s, g.node);
            if (0..2).any(|i| (cur[i] - g.at[i]).abs() > 1.0) {
                // A pessoa (ou outro script) assumiu.
                s.motion.end(g.node, now + USER_PAUSE, true);
                continue;
            }
            let t = ((now - g.start) / g.ms).clamp(0.0, 1.0) as f32;
            let k = t * t * (3.0 - 2.0 * t);
            scroll_node(
                s,
                g.node,
                [0, 1].map(|i| g.from[i] + (g.to[i] - g.from[i]) * k),
            );
            g.at = scroll_pos(s, g.node);
            window |= g.at != cur && geom::is_root_scroller(s, g.node);
            if t < 1.0 {
                s.motion.glides.push(g);
            } else {
                s.motion.end(g.node, now, false);
            }
        }
        // O `scrollend` de uma caixa vem depois do último `scroll` dela, que
        // espera o layout.
        let waits =
            |s: &State, n| s.box_scroll_requests.contains_key(&n) || s.box_scrolled.contains(&n);
        let mut ended = Vec::new();
        for e in std::mem::take(&mut s.motion.ends) {
            if !s.doc.is_connected(e.node) {
                continue;
            }
            if e.due > now || waits(s, e.node) {
                s.motion.ends.push(e);
            } else {
                ended.push(e.node);
            }
        }
        (window, ended)
    });
    if window {
        crate::dom::call_hook(rt, "scrolled", &[]);
    }
    for n in ended {
        let root = with(|s| geom::is_root_scroller(s, n));
        let t = if root {
            rush_js::Value::Null
        } else {
            crate::wrap::wrap(rt, n)
        };
        crate::dom::call_hook(rt, "scrollEnded", &[t]);
    }
}
