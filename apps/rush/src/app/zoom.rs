//! Zoom da página: um valor por site (`site_zoom.rs`), igual em todas as
//! abas e janelas dele, e o cartão que mostra o valor quando ele muda.

use std::time::{Duration, Instant};

use super::panels::panel_bg;
use super::*;
use crate::site_zoom;

/// Quanto o cartão fica depois da última mudança.
const STAY: Duration = Duration::from_millis(2500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Out,
    In,
    Reset,
}

type Key = (Rect, &'static str, Act);

/// O cartão do zoom.
#[derive(Default)]
pub(super) struct ZoomUi {
    /// Some nesta hora.
    until: Option<Instant>,
    /// O ponteiro está nele (não some).
    over: bool,
    hover: Option<Act>,
}

impl App {
    pub(super) fn zoom_of(&self, url: &str) -> f32 {
        site_zoom::lock().of(url, self.cfg.default_zoom())
    }

    /// Anda `n` degraus.
    pub(super) fn zoom_by(&mut self, n: i32) {
        if n != 0 {
            self.set_zoom(site_zoom::step(self.active_zoom(), n));
        }
    }

    pub(super) fn zoom_reset(&mut self) {
        self.set_zoom(self.cfg.default_zoom());
    }

    fn set_zoom(&mut self, z: f32) {
        // A tela imitada tem o próprio ajuste.
        if self.tabs.is_empty() || self.device_view().is_some() {
            return;
        }
        let default = self.cfg.default_zoom();
        let tab = self.tabs.active_mut();
        let url = tab.history.shown_url().to_string();
        let Some(c) = tab.content.as_mut() else {
            return;
        };
        c.zoom = z;
        site_zoom::remember(&url, z, default);
        self.sync_visibility();
        self.show_zoom();
    }

    /// O documento novo está na aba: vale o zoom do site dele, mesmo que a
    /// pessoa tenha mexido no do anterior enquanto este chegava.
    pub(super) fn zoom_committed(&mut self, id: TabId, url: &str) {
        let z = self.zoom_of(url);
        let c = self.tabs.get_mut(id).and_then(|t| t.content.as_mut());
        if let Some(c) = c.filter(|c| c.zoom != z && site_zoom::key(url).is_some()) {
            c.zoom = z;
            self.sync_visibility();
        }
    }

    /// O zoom de algum site (ou o padrão) mudou: nesta janela, só as abas
    /// dele mudam.
    pub(super) fn refresh_zoom(&mut self) {
        let default = self.cfg.default_zoom();
        let store = site_zoom::lock();
        for t in self.tabs.iter_mut() {
            let url = t.history.shown_url();
            if site_zoom::key(url).is_none() {
                continue;
            }
            let z = store.of(url, default);
            if let Some(c) = t.content.as_mut() {
                c.zoom = z;
            }
        }
        drop(store);
        self.sync_visibility();
        self.redraw();
    }

    // ------------------------------------------------------------ cartão

    pub(super) fn show_zoom(&mut self) {
        self.x.zoom.until = Some(Instant::now() + STAY);
        self.redraw();
    }

    pub(super) fn zoom_shown(&self) -> bool {
        self.x.zoom.until.is_some()
    }

    pub(super) fn close_zoom(&mut self) {
        if self.x.zoom.until.is_some() {
            self.x.zoom = ZoomUi::default();
            self.redraw();
        }
    }

    /// Hora de o cartão sumir.
    pub(super) fn zoom_deadline(&mut self) -> Option<Instant> {
        let until = self.x.zoom.until.filter(|_| !self.x.zoom.over)?;
        if Instant::now() < until {
            return Some(until);
        }
        self.close_zoom();
        None
    }

    fn zoom_card(&self) -> Option<(Rect, [Key; 3])> {
        if !self.zoom_shown() || self.tabs.is_empty() {
            return None;
        }
        let c = self.geom().card;
        let r = Rect::new(c.x + 12.0, c.y + 12.0, 236.0, 48.0);
        let b = |x: f32, w: f32| Rect::new(r.x + x, r.y + 9.0, w, 30.0);
        Some((
            r,
            [
                (b(66.0, 30.0), "−", Act::Out),
                (b(100.0, 30.0), "+", Act::In),
                (b(138.0, 88.0), "Restaurar", Act::Reset),
            ],
        ))
    }

    pub(super) fn zoom_move(&mut self, x: f32, y: f32) -> bool {
        let Some((r, buttons)) = self.zoom_card() else {
            return false;
        };
        let over = r.contains(x, y);
        let hover = buttons.iter().find(|b| b.0.contains(x, y)).map(|b| b.2);
        if self.x.zoom.over && !over {
            self.x.zoom.until = Some(Instant::now() + STAY);
        }
        self.x.zoom.over = over;
        if hover != self.x.zoom.hover {
            self.x.zoom.hover = hover;
            self.redraw();
        }
        over
    }

    pub(super) fn zoom_click(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.mouse;
        let Some((_, buttons)) = self.zoom_card().filter(|c| c.0.contains(x, y)) else {
            // Clique fora fecha, sem deixar de ser clique.
            self.close_zoom();
            return false;
        };
        let hit = buttons.iter().find(|b| b.0.contains(x, y));
        if let (MouseButton::Left, Some(b)) = (button, hit) {
            match b.2 {
                Act::Out => self.zoom_by(-1),
                Act::In => self.zoom_by(1),
                Act::Reset => self.zoom_reset(),
            }
        }
        true
    }

    pub(super) fn paint_zoom(&self, p: &mut Painter) {
        let Some((r, buttons)) = self.zoom_card() else {
            return;
        };
        let th = self.cfg.theme;
        panel_bg(p, r, 12.0);
        let bold = FontSpec::new(14.0).bold();
        p.text_in(r, r.x + 14.0, &self.zoom_label(), bold, th.text);
        for (b, label, act) in buttons {
            let bg = if self.x.zoom.hover == Some(act) {
                th.active
            } else {
                th.field
            };
            p.rrect(b, 8.0, bg);
            let f = FontSpec::new(if act == Act::Reset { 12.5 } else { 16.0 });
            let w = p.measure(label, f);
            p.text_in(b, b.x + (b.w - w) / 2.0, label, f, th.text);
        }
    }

    /// `125%`.
    pub(super) fn zoom_label(&self) -> String {
        format!("{}%", (self.active_zoom() * 100.0).round() as u32)
    }

    /// O zoom da aba é outro que o padrão?
    pub(super) fn zoomed(&self) -> bool {
        (self.active_zoom() - self.cfg.default_zoom()).abs() > 0.005
    }
}
