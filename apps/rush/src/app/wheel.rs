//! A roda, os botões laterais do mouse e a barra de rolagem horizontal, do
//! lado da janela.
//!
//! O que `Ctrl`+roda e os botões laterais fazem é da janela, mas a página é
//! perguntada antes (`rush_ipc::Unhandled`). A resposta só vale para o que a
//! pessoa acabou de fazer nesta aba: um processo hostil não dá zoom nem
//! volta no histórico por conta própria.

use std::time::{Duration, Instant};

use rush_ipc::{Button, Unhandled, Wheel};

use super::*;

/// Quanto a página tem para dizer se usou o botão lateral. Depois disso (um
/// script a ocupa, ou ela travou) o navegador anda no histórico assim mesmo.
const SIDE_WAIT: Duration = Duration::from_millis(500);
/// Um `Ctrl`+roda sem resposta neste tempo já não dá zoom.
const ZOOM_WAIT: Duration = Duration::from_secs(2);
/// Grossura da faixa em que a barra horizontal responde.
const BAR: f32 = 12.0;

/// Botão lateral apertado, ou solto e à espera da página (`until`).
struct Side {
    tab: TabId,
    button: Button,
    /// Apertado na página: ela decide.
    page: bool,
    until: Option<Instant>,
}

#[derive(Default)]
pub(super) struct WheelUi {
    /// `Ctrl`+roda que a aba recebeu e ainda não respondeu (px), e quando.
    asked: Option<(TabId, f32, Instant)>,
    /// Pedaço de degrau de zoom já girado (px).
    turned: f32,
    side: Option<Side>,
    /// Arrastando a barra horizontal: onde ela foi pega.
    bar_drag: Option<f32>,
}

/// Com `Shift`, a roda comum anda para o lado.
fn across(dx: f32, dy: f32, mods: Mods) -> (f32, f32) {
    if mods.shift && !mods.ctrl && dx == 0.0 {
        (dy, 0.0)
    } else {
        (dx, dy)
    }
}

/// Botão lateral do mouse.
pub(super) fn side_button(b: MouseButton) -> Option<Button> {
    match b {
        MouseButton::Back => Some(Button::Back),
        MouseButton::Forward => Some(Button::Forward),
        _ => None,
    }
}

/// A barra horizontal: `(polegar, sobra do trilho, quanto a página rola)`.
fn bar(card: Rect, view_w: f32, page_w: f32, scroll_x: f32) -> Option<(Rect, f32, f32)> {
    let max = page_w - view_w;
    if max <= 0.5 || view_w <= 0.0 {
        return None;
    }
    // O canto fica para a barra vertical.
    let track = card.w - BAR;
    let w = (track * view_w / page_w).max(28.0).min(track);
    let free = (track - w).max(1.0);
    let x = card.x + free * (scroll_x / max).clamp(0.0, 1.0);
    Some((Rect::new(x, card.bottom() - BAR, w, BAR), free, max))
}

impl WheelUi {
    /// Conta um `Ctrl`+roda mandado à aba.
    fn ask(&mut self, tab: TabId, dy: f32) {
        let now = Instant::now();
        let old = self.asked.filter(|a| a.0 == tab && now - a.2 < ZOOM_WAIT);
        self.asked = Some((tab, old.map_or(0.0, |a| a.1) + dy.abs(), now));
    }

    /// Degraus de zoom (positivo aumenta) da resposta `dy` da aba: nunca mais
    /// do que a pessoa girou.
    fn answer(&mut self, tab: TabId, dy: f32) -> i32 {
        let ours = |a: &&mut (TabId, f32, Instant)| a.0 == tab && a.2.elapsed() < ZOOM_WAIT;
        let Some((_, left, _)) = self.asked.as_mut().filter(ours) else {
            return 0;
        };
        let dy = dy.clamp(-*left, *left);
        *left -= dy.abs();
        if self.turned * dy < 0.0 {
            self.turned = 0.0;
        }
        self.turned += dy;
        let steps = (self.turned / WHEEL_STEP).trunc();
        self.turned -= steps * WHEEL_STEP;
        -steps as i32
    }
}

impl App {
    /// A roda sobre a página.
    pub(super) fn page_wheel(&mut self, dx: f32, dy: f32, smooth: bool) {
        if self.tabs.is_empty() {
            return;
        }
        let mods = self.page_mods();
        let (dx, dy) = across(dx, dy, mods);
        if mods.ctrl {
            let id = self.tabs.active().id;
            self.x.wheel.ask(id, dy);
        }
        let w = Wheel {
            dx,
            dy,
            smooth,
            silent: false,
            mods,
        };
        self.send_input(InputEvent::Wheel(w), true);
    }

    /// A página não quis o que é da janela, ou já usou.
    pub(super) fn on_unhandled(&mut self, id: TabId, u: Unhandled) {
        match u {
            Unhandled::Zoom(dy) => {
                let steps = self.x.wheel.answer(id, dy);
                if self.is_active(id) {
                    self.zoom_by(steps);
                }
            }
            Unhandled::Side { canceled } => {
                let ours = |s: &Side| s.tab == id && s.until.is_some();
                if self.x.wheel.side.as_ref().is_some_and(ours) {
                    let side = self.x.wheel.side.take();
                    if !canceled {
                        self.side_go(side);
                    }
                }
            }
        }
    }

    // --------------------------------------------------- botões laterais

    pub(super) fn side_press(&mut self, button: Button, on_page: bool) {
        if self.tabs.is_empty() {
            return;
        }
        let id = self.tabs.active().id;
        // Com um cartão pedindo resposta, a página não recebe o apertar.
        let page = on_page && !self.sheet_shown() && self.host_of_tab(id).is_some_and(Host::alive);
        self.x.wheel.side = Some(Side {
            tab: id,
            button,
            page,
            until: None,
        });
        if page {
            self.note_activation();
            let (x, y) = self.page_point();
            let mods = self.page_mods();
            self.send_input(InputEvent::MouseDown { x, y, button, mods }, true);
        }
    }

    pub(super) fn side_release(&mut self, button: Button) {
        let down = |s: &Side| s.button == button && s.until.is_none();
        let Some(side) = self.x.wheel.side.as_mut().filter(|s| down(s)) else {
            return;
        };
        if !side.page {
            let side = self.x.wheel.side.take();
            self.side_go(side);
            return;
        }
        side.until = Some(Instant::now() + SIDE_WAIT);
        let (x, y) = self.page_point();
        let mods = self.page_mods();
        self.send_input(InputEvent::MouseUp { x, y, button, mods }, true);
    }

    fn side_go(&mut self, side: Option<Side>) {
        if let Some(s) = side {
            let delta = if s.button == Button::Back { -1 } else { 1 };
            self.traverse(s.tab, delta);
        }
    }

    /// O prazo da página para o botão lateral.
    pub(super) fn side_deadline(&mut self) -> Option<Instant> {
        let until = self.x.wheel.side.as_ref()?.until?;
        if Instant::now() < until {
            return Some(until);
        }
        let side = self.x.wheel.side.take();
        self.side_go(side);
        None
    }

    /// O ponteiro em px CSS da página.
    fn page_point(&self) -> (f32, f32) {
        let (card, zoom) = (self.geom().card, self.active_zoom());
        (
            (self.mouse.0 - card.x) / zoom,
            (self.mouse.1 - card.y) / zoom,
        )
    }

    // ------------------------------------------------ barra horizontal

    fn page_bar(&self) -> Option<(Rect, f32, f32)> {
        if self.tabs.is_empty() || !self.page_valid {
            return None;
        }
        let (page_w, scroll_x) = self.tabs.active().content.as_ref()?.across;
        let card = self.geom().card;
        bar(card, card.w / self.active_zoom(), page_w, scroll_x)
    }

    /// Clique na barra horizontal (na página não chega).
    pub(super) fn bar_press(&mut self, x: f32, y: f32) -> bool {
        let Some((thumb, ..)) = self.page_bar().filter(|b| y >= b.0.y) else {
            return false;
        };
        let inside = x >= thumb.x && x <= thumb.right();
        self.x.wheel.bar_drag = Some(if inside { x - thumb.x } else { thumb.w / 2.0 });
        if !inside {
            self.bar_move(x);
        }
        true
    }

    /// Movimento com a barra presa.
    pub(super) fn bar_move(&mut self, x: f32) -> bool {
        let Some(at) = self.x.wheel.bar_drag else {
            return false;
        };
        if let Some((_, free, max)) = self.page_bar() {
            let pos = ((x - at - self.geom().card.x) / free).clamp(0.0, 1.0);
            self.send_input(InputEvent::ScrollToX(pos * max), true);
        }
        true
    }

    pub(super) fn bar_release(&mut self) -> bool {
        self.x.wheel.bar_drag.take().is_some()
    }

    pub(super) fn paint_bar(&self, p: &mut Painter, card: Rect, view_w: f32) {
        let t = self.tabs.active().content.as_ref();
        let (page_w, scroll_x) = t.map_or((0.0, 0.0), |c| c.across);
        if let Some((r, ..)) = bar(card, view_w, page_w, scroll_x) {
            p.rrect(
                Rect::new(r.x + 3.0, card.bottom() - 7.0, r.w - 6.0, 4.0),
                2.0,
                Color::rgba(0, 0, 0, 70),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_turns_a_plain_wheel_sideways() {
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        let both = Mods {
            ctrl: true,
            ..shift
        };
        assert_eq!(across(0.0, 100.0, shift), (100.0, 0.0));
        assert_eq!(across(30.0, 100.0, shift), (30.0, 100.0));
        assert_eq!(across(0.0, 100.0, both), (0.0, 100.0));
        assert_eq!(across(0.0, 100.0, Mods::default()), (0.0, 100.0));
    }

    #[test]
    fn a_page_cannot_zoom_more_than_the_person_turned() {
        let mut tabs = Tabs::<()>::new();
        let (a, b) = (tabs.open(), tabs.open());
        let mut w = WheelUi::default();
        // Sem ninguém girar a roda, nada acontece.
        assert_eq!(w.answer(a, -500.0), 0);
        w.ask(a, -100.0);
        assert_eq!(w.answer(b, -100.0), 0);
        assert_eq!(w.answer(a, -900.0), 1);
        assert_eq!(w.answer(a, -900.0), 0);
        // O touchpad manda pedaços: um degrau a cada dente inteiro.
        let mut steps = 0;
        for _ in 0..10 {
            w.ask(a, 25.0);
            steps += w.answer(a, 25.0);
        }
        assert_eq!(steps, -2);
        // Mudou de lado: o pedaço que sobrou não conta.
        w.ask(a, -90.0);
        assert_eq!(w.answer(a, -90.0), 0);
        w.ask(a, -10.0);
        assert_eq!(w.answer(a, -10.0), 1);
    }

    #[test]
    fn sideways_bar_covers_the_scroll_range() {
        let card = Rect::new(200.0, 10.0, 812.0, 600.0);
        assert!(bar(card, 812.0, 812.0, 0.0).is_none());
        let (r, free, max) = bar(card, 812.0, 1624.0, 0.0).unwrap();
        assert_eq!((r.x, r.w, free, max), (200.0, 400.0, 400.0, 812.0));
        let (r, ..) = bar(card, 812.0, 1624.0, 812.0).unwrap();
        assert_eq!(r.right(), card.right() - BAR);
    }
}
