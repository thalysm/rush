//! Arrastar e soltar do lado da página: o começo do arrasto (com a imagem
//! que acompanha o ponteiro), a resposta a quem passa por cima, a repetição
//! do `dragover` com o ponteiro parado e a rolagem perto das bordas.

use std::time::{Duration, Instant};

use rush_gfx::Rect;
use rush_ipc::{
    DragDrop, DragImage, DragIn, DragOut, DragOver, Effects, Mods, ToBrowser, Verdict,
    MAX_DRAG_ITEMS, MAX_DRAG_KIND, MAX_DRAG_SIDE, MAX_DRAG_TEXT,
};
use rush_paint::Canvas;
use rush_webapi::{DragContent, DragPicture, DragReply, DragStart, PickedFileData};

use super::{mods, Renderer};

/// De quanto em quanto tempo o `dragover` se repete com o ponteiro parado.
const REPEAT: Duration = Duration::from_millis(350);
/// Faixa junto à borda em que a rolagem anda sozinha, em px CSS, e o passo
/// máximo por quadro.
const EDGE: f32 = 32.0;
const EDGE_STEP: f32 = 14.0;
const FRAME: Duration = Duration::from_millis(16);

#[derive(Default)]
pub(super) struct Drag {
    /// O arrasto saiu deste documento.
    source: bool,
    /// Modificadores do botão que desceu.
    pub(super) mods: Mods,
    /// O que está sobre a página.
    over: Option<DragOver>,
    /// Quando repetir o `dragover`, e quando dar o próximo passo da rolagem.
    again: Option<Instant>,
    step: Option<Instant>,
}

impl Drag {
    /// O mouse é do arrasto até ele acabar.
    pub(super) fn holds(&self) -> bool {
        self.source
    }

    pub(super) fn wake(&self) -> Option<Instant> {
        [self.again, self.step].into_iter().flatten().min()
    }
}

/// Quanto rolar com o ponteiro em `p`, entre `a` e `b`.
fn edge(p: f32, a: f32, b: f32) -> f32 {
    let zone = EDGE.min((b - a) / 4.0).max(1.0);
    let k = if p < a + zone {
        (p - a - zone) / zone
    } else if p > b - zone {
        (p - b + zone) / zone
    } else {
        return 0.0;
    };
    k.clamp(-1.0, 1.0) * EDGE_STEP
}

/// O que não cabe na mensagem não vai: o navegador a recusaria inteira.
fn fit(items: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut left = MAX_DRAG_TEXT;
    items
        .into_iter()
        .filter(|(k, v)| {
            let ok = k.len() <= MAX_DRAG_KIND && v.len() <= left;
            left -= if ok { v.len() } else { 0 };
            ok
        })
        .take(MAX_DRAG_ITEMS)
        .collect()
}

impl Renderer {
    /// Depois de um movimento com o botão apertado: começou um arrasto?
    pub(super) fn drag_check(&mut self, x: f32, y: f32) {
        let m = self.drag.mods;
        let armed = self
            .page
            .as_ref()
            .and_then(|p| p.js.as_ref())
            .is_some_and(|js| js.drag_armed().is_some());
        if !armed {
            return;
        }
        let d = self.run_js(|js, page| js.web().drag_begin(page, x, y, mods(m)));
        let Some(d) = d.flatten() else { return };
        // O arrasto vale por este aperto: nem clique, nem seleção.
        self.press(None);
        self.link_down = None;
        if let Some(p) = self.page.as_mut() {
            p.sel_dragging = false;
            p.sel_moved = true;
            // A página pode ter montado a imagem no `dragstart`.
            p.dom_dirty = true;
        }
        self.apply_changes_now();
        let image = self.drag_image(&d, x, y);
        self.drag.source = true;
        self.out.send(&ToBrowser::Drag(DragOut::Begin {
            items: fit(d.items),
            allowed: Effects(d.allowed),
            image,
        }));
    }

    /// Os pixels do que está sendo levado.
    fn drag_image(&mut self, d: &DragStart, x: f32, y: f32) -> Option<DragImage> {
        let now = self.now();
        self.ensure_layout(now);
        let s = self.view.scale;
        let texts = match d.image {
            DragPicture::Text => self
                .run_js(|js, page| js.web().drag_text_boxes(page))
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let p = self.page.as_ref()?;
        let live = p.live.as_ref()?;
        let (sx, sy) = (p.scroll_x, p.scroll_y);
        // A caixa na janela, em px CSS, e o ponto dela que fica no ponteiro.
        let shown = |n| {
            let a = live.anchor(n)?;
            Some(match a.fixed {
                true => a.rect,
                false => a.rect.translate(-sx, -sy),
            })
        };
        let (area, at) = match d.image {
            DragPicture::Given(n, dx, dy) => {
                if !p.page.doc.is_connected(n) {
                    return self.loose_image(n, dx, dy);
                }
                (shown(n)?, (dx as f32, dy as f32))
            }
            DragPicture::Source(n) => {
                let r = shown(n)?;
                (r, (x - r.x, y - r.y))
            }
            DragPicture::Text => {
                let page: Vec<Rect> = p.sel_rects.iter().map(|r| r.translate(-sx, -sy)).collect();
                let list = if page.is_empty() { texts } else { page };
                let view = Rect::new(0.0, 0.0, self.view.width, self.view.height);
                let r = list
                    .iter()
                    .map(|r| r.intersect(&view))
                    .filter(|r| r.w > 0.0 && r.h > 0.0)
                    .reduce(|a, b| a.union(&b))?;
                (r, (x - r.x, y - r.y))
            }
        };
        // De um elemento grande, o pedaço em volta do ponteiro.
        let max = MAX_DRAG_SIDE as f32;
        let cut = |from: f32, len: f32, at: f32| {
            let len = (len * s).ceil();
            let off = (at * s - max / 2.0)
                .clamp(0.0, (len - max).max(0.0))
                .floor();
            ((from * s).floor() + off, len.min(max), off)
        };
        let (x0, w, ox) = cut(area.x, area.w, at.0);
        let (y0, h, oy) = cut(area.y, area.h, at.1);
        if w < 1.0 || h < 1.0 {
            return None;
        }
        let (w, h) = (w as u32, h as u32);
        let mut px = vec![0u32; w as usize * h as usize];
        self.fonts.set_scope(Some(p.font_owner));
        let mut c = Canvas::new_transparent(&mut px, w, h);
        let (rx, ry) = p.scroll_px(s);
        let (dx, dy) = (-(rx as f32) - x0, -(ry as f32) - y0);
        c.draw_list(&live.tree.items, dx, dy, s, &*self.fonts);
        c.draw_list(&live.tree.fixed, -x0, -y0, s, &*self.fonts);
        let far = MAX_DRAG_SIDE as f32 * 4.0;
        let point = |at: f32, off: f32| (at * s - off).clamp(-far, far) as i32;
        Some(DragImage {
            w,
            h,
            dx: point(at.0, ox),
            dy: point(at.1, oy),
            px,
        })
    }

    /// `setDragImage` com um `<img>` fora do documento: a imagem, se já
    /// chegou. (Um pixel transparente é o jeito comum de não mostrar nada.)
    fn loose_image(&self, n: rush_dom::NodeId, dx: i32, dy: i32) -> Option<DragImage> {
        let p = self.page.as_ref()?;
        let key = rush_layout::img_key(p.page.doc.element(n)?)?;
        let img = &p.page.images.get(key)?.image;
        let s = self.view.scale;
        let side = |v: u32| ((v as f32 * s).round() as u32).clamp(1, MAX_DRAG_SIDE);
        let (w, h) = (side(img.width), side(img.height));
        let mut px = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let sx = ((x as f32 + 0.5) / s) as u32;
                let sy = ((y as f32 + 0.5) / s) as u32;
                let i = sy.min(img.height - 1) * img.width + sx.min(img.width - 1);
                px.push(img.px.get(i as usize).copied().unwrap_or(0));
            }
        }
        let far = MAX_DRAG_SIDE as f32 * 4.0;
        let at = |v: i32| (v as f32 * s).clamp(-far, far) as i32;
        Some(DragImage {
            w,
            h,
            dx: at(dx),
            dy: at(dy),
            px,
        })
    }

    pub(super) fn drag_event(&mut self, e: DragIn) {
        match e {
            DragIn::Over(o) => {
                self.drag.over = Some(o);
                self.drag_ask();
            }
            DragIn::Leave => self.drag_out(),
            DragIn::Moved { x, y, mods: m } => {
                self.run_js(|js, page| js.web().drag_moved(page, x, y, mods(m)));
            }
            DragIn::Drop(d) => self.drag_drop(*d),
            DragIn::End {
                x,
                y,
                mods: m,
                effect,
            } => {
                self.drag.source = false;
                self.drag_forget();
                self.run_js(|js, page| js.web().drag_end(page, x, y, mods(m), effect.0));
            }
        }
    }

    /// Outro movimento do mouse acabou com a espera: o navegador já não
    /// conduz nada.
    pub(super) fn drag_abandoned(&mut self) {
        if std::mem::take(&mut self.drag.source) {
            self.drag_forget();
            let m = mods(self.drag.mods);
            self.run_js(|js, page| js.web().drag_end(page, 0.0, 0.0, m, 0));
        }
    }

    /// O ponteiro saiu desta página (ou entrou num quadro dela).
    pub(super) fn drag_out(&mut self) {
        if self.drag.over.is_some() {
            self.drag_forget();
            self.run_js(|js, page| js.web().drag_leave(page));
        }
    }

    fn drag_forget(&mut self) {
        self.drag.over = None;
        self.drag.again = None;
        self.drag.step = None;
        // O navegador trocou o ponteiro por conta própria.
        self.cursor = "";
    }

    /// Pergunta à página se ela quer o que está em cima dela e conta ao
    /// navegador.
    fn drag_ask(&mut self) {
        let Some(o) = self.drag.over.clone() else {
            return;
        };
        self.catch_up(o.x, o.y);
        self.aim(o.x, o.y);
        let kinds: Vec<_> = o.kinds.iter().map(|k| (k.file, k.mime.clone())).collect();
        let reply = self.run_js(|js, page| {
            let m = mods(o.mods);
            js.web().drag_over(page, (o.x, o.y), m, &kinds, o.allowed.0)
        });
        let verdict = match reply {
            Some(DragReply::Take(e)) => Verdict::Take(Effects(e)),
            Some(DragReply::Refused) => Verdict::Refused,
            _ => Verdict::Unwanted,
        };
        self.out.send(&ToBrowser::Drag(DragOut::Verdict {
            step: o.step,
            verdict,
        }));
        let now = Instant::now();
        self.drag.again = Some(now + REPEAT);
        let (dx, dy) = self.drag_scroll_step(o.x, o.y);
        self.drag.step = ((dx, dy) != (0.0, 0.0)).then_some(now + FRAME);
    }

    /// Quanto a caixa (ou a página) embaixo do ponteiro anda sozinha.
    fn drag_scroll_step(&self, x: f32, y: f32) -> (f32, f32) {
        let Some(p) = self.page.as_ref() else {
            return (0.0, 0.0);
        };
        let Some(live) = p.live.as_ref() else {
            return (0.0, 0.0);
        };
        let (vw, vh) = (self.view.width, self.view.height);
        // Quem está na beirada de uma caixa e ainda tem para onde ir.
        let room = |d: f32, at: f32, max: f32| if d < 0.0 { at > 0.5 } else { at < max - 0.5 };
        for b in &live.tree.scrolls {
            let r = match b.fixed {
                true => b.rect,
                false => b.rect.translate(-p.scroll_x, -p.scroll_y),
            };
            if !r.contains(x, y) {
                continue;
            }
            let d = (edge(x, r.x, r.right()), edge(y, r.y, r.bottom()));
            let d = (
                if room(d.0, b.scroll[0], b.max[0]) {
                    d.0
                } else {
                    0.0
                },
                if room(d.1, b.scroll[1], b.max[1]) {
                    d.1
                } else {
                    0.0
                },
            );
            if d != (0.0, 0.0) {
                return d;
            }
        }
        let d = (edge(x, 0.0, vw), edge(y, 0.0, vh));
        let max = (p.max_x(vw), (live.tree.height - vh).max(0.0));
        (
            if room(d.0, p.scroll_x, max.0) {
                d.0
            } else {
                0.0
            },
            if room(d.1, p.scroll_y, max.1) {
                d.1
            } else {
                0.0
            },
        )
    }

    /// O que tem hora marcada durante um arrasto.
    pub(super) fn drag_tick(&mut self) {
        let now = Instant::now();
        let due = |t: Option<Instant>| t.is_some_and(|t| t <= now);
        let Some((x, y)) = self.drag.over.as_ref().map(|o| (o.x, o.y)) else {
            return;
        };
        if due(self.drag.step) {
            let (dx, dy) = self.drag_scroll_step(x, y);
            let was = self.mouse.replace((x, y));
            self.scroll_by((dx, dy), 0.0);
            self.mouse = was;
            // O que está embaixo do ponteiro mudou.
            self.drag_ask();
        } else if due(self.drag.again) {
            self.drag_ask();
        }
    }

    fn drag_drop(&mut self, d: DragDrop) {
        self.drag_forget();
        self.catch_up(d.x, d.y);
        self.aim(d.x, d.y);
        let files = d.files.into_iter().map(|f| PickedFileData {
            name: f.name,
            mime: f.mime,
            bytes: f.bytes,
            last_modified: f.last_modified,
        });
        let content = DragContent {
            items: d.items,
            files: files.collect(),
        };
        let effects = (d.effect.0, d.allowed.0);
        let took = self.run_js(|js, page| {
            let took = js
                .web()
                .drag_drop(page, (d.x, d.y), mods(d.mods), effects, content);
            (took, js.take_selection_cleared())
        });
        if took.is_some_and(|t| t.1) && self.page.as_mut().is_some_and(super::forget_page_selection)
        {
            self.full = true;
        }
        let effect = match took {
            Some((true, _)) => d.effect,
            _ => Effects::NONE,
        };
        self.out.send(&ToBrowser::Drag(DragOut::Dropped { effect }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_edges_scroll() {
        assert_eq!(edge(200.0, 0.0, 400.0), 0.0);
        assert!(edge(2.0, 0.0, 400.0) < -10.0);
        assert!(edge(399.0, 0.0, 400.0) > 10.0);
        // Fora da caixa, o passo não passa do máximo.
        assert_eq!(edge(900.0, 0.0, 400.0), EDGE_STEP);
        // Uma caixa baixa ainda tem um meio que não rola.
        assert_eq!(edge(20.0, 0.0, 40.0), 0.0);
    }

    #[test]
    fn what_does_not_fit_stays_home() {
        let big = "x".repeat(MAX_DRAG_TEXT);
        let v = fit(vec![
            ("a".into(), "1".into()),
            ("b".into(), big),
            ("c".into(), "3".into()),
        ]);
        assert_eq!(v.len(), 2);
        assert_eq!(fit(vec![(String::new(), String::new()); 90]).len(), 64);
    }
}
