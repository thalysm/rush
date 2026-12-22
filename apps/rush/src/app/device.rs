//! Modo de tela responsiva das ferramentas de desenvolvedor: a página é
//! desenhada no tamanho de outra tela (celular, tablet), com o px por px CSS
//! e o toque dela. O User-Agent continua sendo o do Rush.

use super::devtools::Pane;
use super::App;
use crate::json::Json;
use crate::ui::Geom;
use rush_core::TabId;
use rush_gfx::Rect;
use rush_ipc::ToRenderer;
use winit::event::MouseButton;
use winit::window::CursorIcon;

const MIN_SIDE: f32 = 50.0;
const MAX_SIDE: f32 = 4096.0;
/// Folga em volta da tela imitada, onde ficam as alças (px lógicos).
const MARGIN: f32 = 18.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Device {
    pub w: f32,
    pub h: f32,
    pub dpr: f32,
    pub touch: bool,
}

/// Borda da tela imitada que está sendo arrastada, com o ajuste do começo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Edge {
    right: bool,
    bottom: bool,
    fit: f32,
}

impl Device {
    fn parse(j: &Json) -> Option<Device> {
        let num = |k: &str| j.num(k).map(|v| v as f32).filter(|v| v.is_finite());
        Some(Device {
            w: num("w")?.round().clamp(MIN_SIDE, MAX_SIDE),
            h: num("h")?.round().clamp(MIN_SIDE, MAX_SIDE),
            dpr: num("dpr").unwrap_or(1.0).clamp(0.5, 4.0),
            touch: j.bool("touch").unwrap_or(false),
        })
    }

    /// Quanto a tela encolhe para caber em `stage` (nunca aumenta).
    fn fit(&self, stage: Rect) -> f32 {
        let (w, h) = (
            (stage.w - 2.0 * MARGIN).max(20.0),
            (stage.h - 2.0 * MARGIN).max(20.0),
        );
        (w / self.w).min(h / self.h).min(1.0)
    }

    fn rect(&self, stage: Rect) -> Rect {
        let f = self.fit(stage);
        let (w, h) = (self.w * f, self.h * f);
        Rect::new(
            (stage.x + (stage.w - w) / 2.0).round(),
            (stage.y + (stage.h - h) / 2.0).round(),
            w,
            h,
        )
    }

    pub fn message(d: Option<&Device>) -> ToRenderer {
        ToRenderer::Device(d.map(|d| (d.dpr, d.touch)))
    }
}

impl App {
    fn device(&self) -> Option<Device> {
        self.active_pane()?.device
    }

    /// Encolhe o cartão da página para a tela imitada.
    pub(super) fn device_place(&self, g: &mut Geom) {
        if let Some(d) = self.device() {
            g.card = d.rect(g.stage);
        }
    }

    /// Tamanho da tela imitada (px CSS) e o ajuste em que ela aparece.
    pub(super) fn device_view(&self) -> Option<(f32, f32, f32)> {
        if self.tabs.is_empty() || self.fullscreen.is_some() {
            return None;
        }
        let d = self.device()?;
        Some((d.w, d.h, d.fit(self.geom().stage)))
    }

    /// `Device.set` (`w`, `h`, `dpr`, `touch`; sem `w`, volta à tela de
    /// verdade) e `Device.get`.
    pub(super) fn device_call(
        &mut self,
        tab: TabId,
        method: &str,
        params: &Json,
    ) -> Result<Json, String> {
        if method == "Device.set" {
            let new = Device::parse(params);
            let p = self.pane_mut(tab).ok_or("painel fechado")?;
            if p.device != new {
                p.device = new;
                p.device_drag = None;
                if let Some(h) = self.host_of_tab(tab) {
                    h.send(&Device::message(new.as_ref()));
                }
                self.device_moved();
            }
        } else if method != "Device.get" {
            return Err(format!("método desconhecido: {method}"));
        }
        Ok(self
            .pane(tab)
            .map_or(Json::Null, |p| Self::device_json(p, self.geom().stage)))
    }

    fn device_json(p: &Pane, stage: Rect) -> Json {
        match &p.device {
            None => Json::obj().with("on", false),
            Some(d) => Json::obj()
                .with("on", true)
                .with("w", d.w)
                .with("h", d.h)
                .with("dpr", ((d.dpr as f64) * 1000.0).round() / 1000.0)
                .with("touch", d.touch)
                .with("fit", (d.fit(stage) as f64 * 100.0).round() / 100.0),
        }
    }

    fn device_moved(&mut self) {
        self.page_valid = false;
        self.full = true;
        self.sync_visibility();
        self.redraw();
    }

    /// A tela ou o espaço dela mudou: o painel mostra os números novos.
    pub(super) fn device_report(&mut self) {
        let stage = self.geom().stage;
        let Some(p) = self.active_pane_mut() else {
            return;
        };
        if p.device.is_none() {
            return;
        }
        let j = Self::device_json(p, stage);
        let text = j.to_compact();
        if p.device_told == text {
            return;
        }
        p.device_told = text;
        let msg = Json::obj().with("type", "devtools").with(
            "msg",
            Json::obj().with("event", "Device.changed").with("data", j),
        );
        if let Some(h) = p.host.as_ref() {
            h.send(&ToRenderer::Privileged(msg.to_compact()));
        }
    }

    // ------------------------------------------------------------ alças

    fn device_edge_at(&self, g: &Geom, x: f32, y: f32) -> Option<Edge> {
        let d = self.device()?;
        let c = g.card;
        if !g.stage.contains(x, y) || c.contains(x, y) {
            return None;
        }
        let near = MARGIN - 4.0;
        let right = x >= c.right() && x < c.right() + near && y > c.y && y < c.bottom() + near;
        let bottom = y >= c.bottom() && y < c.bottom() + near && x > c.x && x < c.right() + near;
        (right || bottom).then(|| Edge {
            right,
            bottom,
            fit: d.fit(g.stage),
        })
    }

    pub(super) fn device_cursor(&self) -> Option<CursorIcon> {
        let (x, y) = self.mouse;
        let e = self
            .active_pane()?
            .device_drag
            .or_else(|| self.device_edge_at(&self.geom(), x, y))?;
        Some(match (e.right, e.bottom) {
            (true, true) => CursorIcon::NwseResize,
            (true, false) => CursorIcon::EwResize,
            _ => CursorIcon::NsResize,
        })
    }

    pub(super) fn device_press(&mut self, button: MouseButton) -> bool {
        let g = self.geom();
        if self.device().is_none() || button != MouseButton::Left {
            return false;
        }
        let edge = self.device_edge_at(&g, self.mouse.0, self.mouse.1);
        if let (Some(e), Some(p)) = (edge, self.active_pane_mut()) {
            p.device_drag = Some(e);
        }
        edge.is_some()
    }

    pub(super) fn device_drag(&mut self, x: f32, y: f32) -> bool {
        let stage = self.geom().stage;
        let Some(p) = self.active_pane_mut() else {
            return false;
        };
        let (Some(e), Some(d)) = (p.device_drag, p.device.as_mut()) else {
            return false;
        };
        // A tela fica centrada: a borda anda metade do que o lado cresce.
        let side = |at: f32, center: f32| {
            (2.0 * (at - center).max(0.0) / e.fit)
                .round()
                .clamp(MIN_SIDE, MAX_SIDE)
        };
        let before = *d;
        if e.right {
            d.w = side(x, stage.x + stage.w / 2.0);
        }
        if e.bottom {
            d.h = side(y, stage.y + stage.h / 2.0);
        }
        if *d != before {
            self.device_moved();
        }
        true
    }

    pub(super) fn device_release(&mut self) -> bool {
        self.active_pane_mut()
            .is_some_and(|p| p.device_drag.take().is_some())
    }

    /// Alças da tela imitada (px lógicos).
    pub(super) fn device_grips(&self, g: &Geom) -> Vec<Rect> {
        if self.device().is_none() {
            return Vec::new();
        }
        let c = g.card;
        vec![
            Rect::new(c.right() + 6.0, c.y + c.h / 2.0 - 16.0, 2.0, 32.0),
            Rect::new(c.x + c.w / 2.0 - 16.0, c.bottom() + 6.0, 32.0, 2.0),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone() -> Device {
        Device {
            w: 390.0,
            h: 844.0,
            dpr: 3.0,
            touch: true,
        }
    }

    #[test]
    fn fits_and_centers_without_growing() {
        let d = phone();
        let stage = Rect::new(100.0, 10.0, 1000.0, 458.0);
        assert!((d.fit(stage) - 0.5).abs() < 0.001);
        let r = d.rect(stage);
        assert!((r.w - 195.0).abs() < 0.01 && (r.h - 422.0).abs() < 0.01);
        assert!((r.x + r.w / 2.0 - 600.0).abs() < 1.0);
        let big = Rect::new(0.0, 0.0, 2000.0, 2000.0);
        assert_eq!(d.fit(big), 1.0);
    }

    #[test]
    fn parameters_are_bounded() {
        let j = Json::parse(r#"{"w":10,"h":99999,"dpr":50}"#).unwrap();
        let d = Device::parse(&j).unwrap();
        assert_eq!((d.w, d.h, d.dpr), (MIN_SIDE, MAX_SIDE, 4.0));
        assert!(!d.touch);
        assert!(Device::parse(&Json::obj()).is_none());
    }
}
