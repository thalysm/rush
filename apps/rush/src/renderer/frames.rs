//! Quadros vivos do lado da página (ver `crate::frames`): onde está a caixa
//! de cada `<iframe>`, a transparência do que a página pinta por cima, quem
//! está embaixo do ponteiro e o que chega dos outros quadros.

use std::collections::HashSet;

use rush_dom::NodeId;
use rush_engine::LayoutTree;
use rush_gfx::Affine;
use rush_ipc::frames::{
    FrameContext, FrameIn, FrameInfo, FrameOut, FrameRef, FrameSlot, MAX_SLOTS, ROOT_FRAME,
};
use rush_ipc::{DragIn, DragOver, Wheel};
use rush_webapi::frames::{dest_of, target_of, Dest, FrameSelf};

use super::*;

#[derive(Default)]
pub(super) struct Side {
    /// Quem esta página é (`None`: a de cima da aba).
    me: Option<FrameContext>,
    tree: Vec<FrameInfo>,
    /// O que chegou antes de o documento ficar pronto.
    queue: Vec<FrameIn>,
    /// Caixas (e fundo) do último aviso ao navegador.
    sent: Option<(bool, Vec<FrameSlot>)>,
    sent_scroll: (i32, i32),
    /// O documento atual já pediu algum quadro.
    any: bool,
    /// Quadro sob o ponteiro.
    over: u32,
    /// O botão desceu na própria página: o arraste é dela.
    held: bool,
    load_sent: bool,
    /// Sem JS: quadros que ainda seguram o `load`.
    waiting: HashSet<u32>,
}

impl Side {
    /// O documento já pediu algum quadro.
    pub fn any(&self) -> bool {
        self.any
    }

    /// Há um quadro à vista: o lugar dele sai do documento.
    pub fn showing(&self) -> bool {
        let sent = self.sent.as_ref();
        sent.is_some_and(|(_, s)| s.iter().any(|o| o.clip.w > 0 && o.clip.h > 0))
    }

    pub fn inner(&self) -> bool {
        self.me.is_some()
    }

    pub fn itself(&self) -> FrameSelf {
        FrameSelf {
            ctx: self.me.clone().unwrap_or_else(|| FrameSelf::root().ctx),
            tree: self.tree.clone(),
        }
    }

    fn id(&self) -> u32 {
        self.me.as_ref().map_or(ROOT_FRAME, |m| m.id)
    }

    /// Documento novo a caminho.
    pub fn reset(&mut self) {
        let (me, tree) = (self.me.take(), std::mem::take(&mut self.tree));
        *self = Side {
            me,
            tree,
            ..Side::default()
        };
    }
}

/// O fundo do documento cobre tudo?
pub(super) fn opaque(tree: &LayoutTree) -> bool {
    tree.canvas.a == 255
}

fn bbox(m: &Affine, r: &Rect) -> Rect {
    let at = |x: f32, y: f32| (m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f);
    let pts = [
        at(r.x, r.y),
        at(r.right(), r.y),
        at(r.x, r.bottom()),
        at(r.right(), r.bottom()),
    ];
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (x, y) in pts {
        (x0, y0) = (x0.min(x), y0.min(y));
        (x1, y1) = (x1.max(x), y1.max(y));
    }
    Rect::new(x0, y0, x1 - x0, y1 - y0)
}

/// As caixas dos quadros vivos na superfície (`s` px por px CSS, rolada em
/// `scroll` px), pela lista de exibição: é nela que estão as transformações
/// e os recortes. As que não são pintadas (`visibility: hidden`) entram com
/// recorte vazio, para o documento de dentro ter o tamanho certo.
pub(super) fn slots(
    page: &Page,
    live: Option<&Live>,
    tree: &LayoutTree,
    s: f32,
    scroll: (i32, i32),
    (pw, ph): (u32, u32),
) -> Vec<FrameSlot> {
    let mut out: Vec<FrameSlot> = Vec::new();
    if !page.frames.values().any(|f| f.live.is_some()) {
        return out;
    }
    let whole = Rect::new(0.0, 0.0, pw as f32, ph as f32);
    let (left, top) = (scroll.0 as f32, scroll.1 as f32);
    for (list, (dx, dy)) in [(&tree.items, (-left, -top)), (&tree.fixed, (0.0, 0.0))] {
        let mut m = Affine::new(s, 0.0, 0.0, s, dx, dy);
        let mut outer = whole;
        let mut clip: Option<Rect> = None;
        let mut stack = Vec::new();
        for item in list.iter() {
            match item {
                DisplayItem::PushLayer(l) => {
                    stack.push((m, outer, clip));
                    for r in [clip, l.clip, l.round_clip.as_ref().map(|c| c.0)]
                        .into_iter()
                        .flatten()
                    {
                        outer = outer.intersect(&bbox(&m, &r));
                    }
                    if let Some(t) = &l.transform {
                        m = m.then(t);
                    }
                    clip = None;
                }
                DisplayItem::PopLayer => {
                    if let Some(v) = stack.pop() {
                        (m, outer, clip) = v;
                    }
                }
                DisplayItem::Clip(c) => clip = *c,
                DisplayItem::Frame {
                    rect, id, opaque, ..
                } => {
                    if out.len() >= MAX_SLOTS || out.iter().any(|o| o.node == *id) {
                        continue;
                    }
                    let mut vis = outer.intersect(&bbox(&m, rect));
                    if let Some(c) = &clip {
                        vis = vis.intersect(&bbox(&m, c));
                    }
                    let vis = if vis.w > 0.0 && vis.h > 0.0 {
                        raster::snap(vis).intersect(&whole)
                    } else {
                        Rect::default()
                    };
                    let at = m.then(&Affine::translate(rect.x, rect.y));
                    out.push(FrameSlot {
                        node: *id,
                        width: rect.w,
                        height: rect.h,
                        matrix: [at.a, at.b, at.c, at.d, at.e, at.f],
                        clip: IRect {
                            x: vis.x.max(0.0) as u32,
                            y: vis.y.max(0.0) as u32,
                            w: vis.w.max(0.0) as u32,
                            h: vis.h.max(0.0) as u32,
                        },
                        opaque: *opaque,
                    });
                }
                _ => {}
            }
        }
    }
    for (n, f) in &page.frames {
        if f.live.is_none() || out.len() >= MAX_SLOTS || out.iter().any(|o| o.node == n.0) {
            continue;
        }
        if let Some(a) = live.and_then(|l| l.anchor(*n)) {
            out.push(FrameSlot {
                node: n.0,
                width: a.rect.w,
                height: a.rect.h,
                matrix: [s, 0.0, 0.0, s, a.rect.x * s - left, a.rect.y * s - top],
                clip: IRect::default(),
                opaque: false,
            });
        }
    }
    out.retain(|o| {
        o.matrix.iter().all(|v| v.is_finite() && v.abs() < 1.0e9)
            && o.width < 1.0e6
            && o.height < 1.0e6
    });
    out.sort_by_key(|o| o.node);
    out
}

/// Põe no byte alto dos pixels já pintados a transparência do que a página
/// pinta sobre cada quadro, em `rects` (px da superfície).
#[allow(clippy::too_many_arguments)]
pub(super) fn planes(
    px: &mut [u32],
    pw: u32,
    rects: &[Rect],
    slots: &[FrameSlot],
    tree: &LayoutTree,
    s: f32,
    scroll: (i32, i32),
    fonts: &Fonts,
    clear: bool,
) {
    for slot in slots.iter().filter(|o| o.clip.w > 0 && o.clip.h > 0) {
        // Numa superfície com cobertura própria, só o quadro opaco precisa
        // da transparência (ver `crate::frames`).
        if clear && !slot.opaque {
            continue;
        }
        let area = Rect::new(
            slot.clip.x as f32,
            slot.clip.y as f32,
            slot.clip.w as f32,
            slot.clip.h as f32,
        );
        for r in rects {
            let q = area.intersect(r);
            if q.w < 1.0 || q.h < 1.0 {
                continue;
            }
            let (w, h) = (q.w as u32, q.h as u32);
            let plane = Canvas::hole_plane(w, h, clear, &|c| {
                let (dx, dy) = (-(scroll.0 as f32) - q.x, -(scroll.1 as f32) - q.y);
                c.draw_list(&tree.items, dx, dy, s, fonts);
                c.draw_list(&tree.fixed, -q.x, -q.y, s, fonts);
            });
            for (y, row) in plane.chunks_exact(w as usize).enumerate() {
                let at = (q.y as usize + y) * pw as usize + q.x as usize;
                for (p, t) in px[at..at + w as usize].iter_mut().zip(row) {
                    *p = *p & 0x00ff_ffff | u32::from(*t) << 24;
                }
            }
        }
    }
}

impl Renderer {
    /// Mensagem do navegador sobre os quadros da aba.
    pub(super) fn frames_message(&mut self, m: FrameIn) {
        match m {
            FrameIn::Context(c) => {
                self.frames.me = Some(c);
                return;
            }
            FrameIn::Tree(t) => {
                self.frames.tree = t.clone();
                let Some(p) = self.page.as_mut() else { return };
                if let Some(js) = p.js.as_mut() {
                    js.web().set_frame_tree(&mut p.page, t);
                }
                return;
            }
            m if self.page.is_none() => {
                self.frames.queue.push(m);
                return;
            }
            m => self.frame_in(m),
        }
        let _ = self.tx.send(Event::Js);
    }

    fn frame_in(&mut self, m: FrameIn) {
        if let FrameIn::Wheel(w) = m {
            self.wheel_default(&w);
            return;
        }
        let Some(p) = self.page.as_mut() else { return };
        match m {
            FrameIn::Opaque { node, opaque } => {
                let n = NodeId(node);
                let live = p.page.frames.get_mut(&n).and_then(|f| f.live.as_mut());
                if let Some(f) = live.filter(|f| f.opaque != opaque) {
                    f.opaque = opaque;
                    if let Some(l) = p.live.as_mut() {
                        l.invalidate_subtree(&p.page, n);
                    }
                }
                return;
            }
            FrameIn::Loaded { node, .. } if p.js.is_none() => {
                self.frames.waiting.remove(&node);
                self.frames_loaded();
                return;
            }
            _ => {}
        }
        let Some(js) = p.js.as_mut() else { return };
        self.fonts.set_scope(Some(p.font_owner));
        let web = js.web();
        match m {
            FrameIn::Loaded { node, gen } => web.frame_loaded(&mut p.page, node, gen),
            FrameIn::Here {
                node,
                gen,
                url,
                html,
            } => web.frame_here(&mut p.page, node, gen, &url, &html),
            FrameIn::Message(m) => web.frame_message(&mut p.page, &m),
            FrameIn::Port { from, doc, data } => {
                web.frame_port_message(&mut p.page, from, doc, &data)
            }
            FrameIn::Focus(m) => web.frame_focus(&mut p.page, m),
            _ => {}
        }
    }

    /// O documento está pronto (depois do `Committed`): sem JS, pede os
    /// quadros dele; entrega o que esperava.
    pub(super) fn frames_ready(&mut self) {
        if let Some(p) = self.page.as_mut().filter(|p| p.js.is_none()) {
            let base = p.page.base().to_string();
            for o in rush_webapi::frames::open_static(&mut p.page, &base) {
                if let FrameOut::Open { node, .. } = &o {
                    self.frames.waiting.insert(*node);
                }
                self.frames.any = true;
                self.out.send(&ToBrowser::Frames(o));
            }
        }
        for m in std::mem::take(&mut self.frames.queue) {
            self.frame_in(m);
        }
    }

    /// Manda ao navegador o que o JS pediu dos quadros.
    pub(super) fn frames_flush(&mut self) {
        let Some(js) = self.page.as_mut().and_then(|p| p.js.as_mut()) else {
            return;
        };
        for o in js.web().take_frame_out() {
            self.frames.any |= matches!(o, FrameOut::Open { .. });
            self.out.send(&ToBrowser::Frames(o));
        }
        self.frames_loaded();
    }

    /// Avisa, uma vez, que o `load` da janela deste quadro disparou.
    pub(super) fn frames_loaded(&mut self) {
        if self.frames.load_sent || !self.frames.inner() {
            return;
        }
        let Some(p) = self.page.as_mut() else { return };
        let done = match p.js.as_mut() {
            Some(js) => js.web().load_fired(),
            None => self.loaded_nav == self.nav && self.frames.waiting.is_empty(),
        };
        if done {
            self.frames.load_sent = true;
            self.out
                .send(&ToBrowser::Frames(FrameOut::WindowLoad { nav: self.nav }));
        }
    }

    /// A rolagem não tinha para onde ir: num quadro, é da página de fora.
    pub(super) fn wheel_unused(&self, (dx, dy): (f32, f32), smooth: bool) {
        if self.frames.inner() {
            self.out
                .send(&ToBrowser::Frames(FrameOut::WheelUnused(Wheel {
                    dx,
                    dy,
                    smooth,
                    silent: true,
                    ..Wheel::default()
                })));
        }
    }

    /// Quadro vivo pintado no ponto (px CSS da janela).
    fn frame_at(&self, x: f32, y: f32) -> Option<NodeId> {
        let p = self.page.as_ref()?;
        let live = |n: &NodeId| p.page.frames.get(n).is_some_and(|f| f.live.is_some());
        if p.js.is_some() {
            return self.node_at(x, y).filter(live);
        }
        // Sem JS não há caixas por elemento: vale a área visível.
        let s = self.view.scale;
        let (px, py) = ((x * s).max(0.0) as u32, (y * s).max(0.0) as u32);
        let (_, slots) = self.frames.sent.as_ref()?;
        slots
            .iter()
            .rev()
            .find(|o| {
                let c = &o.clip;
                px >= c.x && py >= c.y && px < c.x + c.w && py < c.y + c.h
            })
            .map(|o| NodeId(o.node))
            .filter(live)
    }

    /// Diz ao navegador quem está embaixo do ponteiro nesta entrada. `true`:
    /// é um quadro, e a entrada não é desta página.
    pub(super) fn frame_input(&mut self, seq: u64, ev: &InputEvent) -> bool {
        if !self.frames.any {
            return false;
        }
        let at = match ev {
            InputEvent::MouseMove { x, y }
            | InputEvent::Click { x, y, .. }
            | InputEvent::MouseDown { x, y, .. }
            | InputEvent::MouseUp { x, y, .. }
            | InputEvent::Drag(DragIn::Over(DragOver { x, y, .. })) => Some((*x, *y)),
            InputEvent::Wheel(_) => self.mouse,
            _ => return false,
        };
        let down = matches!(ev, InputEvent::MouseDown { .. });
        // Num arrasto o botão já não segura o ponteiro nesta página.
        let drag = matches!(ev, InputEvent::Drag(_));
        self.frames.held &= !drag;
        let own = (self.frames.held && !down)
            || self.devtools.inspecting
            || self.devtools.swallow
            || self.shot.frozen();
        let hit = at.filter(|_| !own).and_then(|(x, y)| self.frame_at(x, y));
        let node = hit.map_or(0, |n| n.0);
        self.out
            .send(&ToBrowser::Frames(FrameOut::Target { seq, node }));
        if down {
            self.frames.held = node == 0;
        } else if matches!(ev, InputEvent::MouseUp { .. }) {
            self.frames.held = false;
        }
        let entered = self.frames.over != node;
        self.frames.over = node;
        let Some(n) = hit else {
            return false;
        };
        if drag {
            self.drag_out();
            return true;
        }
        if let (InputEvent::MouseMove { x, y }, true) = (ev, entered) {
            // A página vê o ponteiro chegar ao elemento, e mais nada.
            self.mouse = Some((*x, *y));
            self.mouse_move(*x, *y);
            self.set_link(None);
        } else if let InputEvent::MouseMove { x, y } = ev {
            self.mouse = Some((*x, *y));
        }
        if down {
            if let Some(p) = self.page.as_mut() {
                if clear_page_selection(p) {
                    self.full = true;
                }
                if let Some(js) = p.js.as_mut() {
                    js.web().focus_frame(&mut p.page, n);
                }
            }
        }
        true
    }

    /// Leva esta página, um quadro da aba ou uma aba nova a `url`, conforme
    /// o `target` do link.
    pub(super) fn follow(&mut self, url: String, link: NodeId) {
        let target = self.page.as_ref().map(|p| target_of(&p.page.doc, link));
        let dest = target.map_or(Dest::Here, |t| dest_of(&t, &self.frames.itself()));
        let disposition = match dest {
            Dest::Tab => Disposition::NewTab,
            Dest::Here => {
                if !self.go_fragment(&url) {
                    self.go(url, false);
                }
                return;
            }
            Dest::Frame(to) => {
                self.out.send(&ToBrowser::Frames(FrameOut::Navigate {
                    to,
                    url,
                    replace: false,
                    post: None,
                    gesture: true,
                }));
                return;
            }
        };
        self.out.send(&ToBrowser::Open { url, disposition });
    }

    /// Navega este documento.
    pub(super) fn go(&mut self, url: String, replace: bool) {
        if !self.frames.inner() {
            self.open_here(url, replace);
            return;
        }
        self.out.send(&ToBrowser::Frames(FrameOut::Navigate {
            to: FrameRef::Id(self.frames.id()),
            url,
            replace,
            post: None,
            gesture: false,
        }));
    }

    /// Avisa o navegador se as caixas dos quadros (ou o fundo desta página)
    /// mudaram. Devolve as caixas, e se o que está pintado tem de ser refeito
    /// por inteiro (mudou mais que a rolagem).
    pub(super) fn frames_layout(&mut self, size: (u32, u32)) -> (Vec<FrameSlot>, bool) {
        if self.in_js {
            // Só há quadros fora da tela (`Side::showing`).
            let sent = self.frames.sent.as_ref();
            return (sent.map(|s| s.1.clone()).unwrap_or_default(), false);
        }
        let Some(p) = self.page.as_ref() else {
            return Default::default();
        };
        let Some(live) = p.live.as_ref() else {
            return Default::default();
        };
        let s = self.view.scale;
        let scroll = p.scroll_px(s);
        let now = slots(&p.page, Some(live), &live.tree, s, scroll, size);
        let bg = !self.frames.inner() || opaque(&live.tree);
        let Some((old_bg, old)) = &self.frames.sent else {
            if now.is_empty() && !self.frames.inner() {
                return (now, false);
            }
            self.send_slots(bg, scroll, &now);
            return (now, true);
        };
        if *old_bg == bg && *old == now {
            return (now, false);
        }
        let was = self.frames.sent_scroll;
        let d = ((scroll.0 - was.0) as f32, (scroll.1 - was.1) as f32);
        let same = old.len() == now.len()
            && old.iter().zip(&now).all(|(a, b)| {
                let mut m = a.matrix;
                m[4] -= d.0;
                m[5] -= d.1;
                a.node == b.node
                    && a.opaque == b.opaque
                    && (a.width, a.height) == (b.width, b.height)
                    && m.iter().zip(&b.matrix).all(|(u, v)| (u - v).abs() < 0.01)
            });
        self.send_slots(bg, scroll, &now);
        (now, !same)
    }

    fn send_slots(&mut self, opaque: bool, scroll: (i32, i32), slots: &[FrameSlot]) {
        self.out.send(&ToBrowser::Frames(FrameOut::Layout {
            opaque,
            capture: false,
            slots: slots.to_vec(),
        }));
        self.frames.sent = Some((opaque, slots.to_vec()));
        self.frames.sent_scroll = scroll;
    }
}
