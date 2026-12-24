//! Rolagem automática com o botão do meio: clicar num lugar sem link põe
//! uma marca, e a página rola na direção do ponteiro, tão rápido quanto ele
//! se afasta. Segurar e arrastar rola até soltar; um clique solto deixa
//! ligada até o próximo clique, tecla ou giro da roda.

use std::time::{Duration, Instant};

use rush_gfx::{Color, Rect};
use rush_ipc::InputEvent;

use super::App;
use crate::ui::Painter;

/// Perto da marca a página fica parada (px lógicos).
const DEAD: f32 = 14.0;
/// Px de página por segundo para cada px além da zona parada.
const SPEED: f32 = 9.0;
const MAX_SPEED: f32 = 5000.0;
const TICK: Duration = Duration::from_millis(16);

pub(super) struct AutoScroll {
    origin: (f32, f32),
    /// O botão ainda está apertado desde o começo.
    held: bool,
    /// Já saiu da zona parada: soltar o botão encerra.
    moved: bool,
    last: Instant,
}

/// Velocidade (px/s, com sinal) para o ponteiro a `dy` da marca.
fn speed(dy: f32) -> f32 {
    let far = (dy.abs() - DEAD).max(0.0);
    (far * SPEED * (1.0 + far / 120.0))
        .min(MAX_SPEED)
        .copysign(dy)
}

impl App {
    pub(super) fn autoscrolling(&self) -> bool {
        self.autoscroll.is_some()
    }

    /// Aperto do botão do meio na página, fora de um link. `false`: a
    /// página cabe inteira na janela.
    pub(super) fn start_autoscroll(&mut self) -> bool {
        let view_h = self.geom().card.h / self.active_zoom();
        let page_h = (!self.tabs.is_empty())
            .then(|| self.tabs.active())
            .and_then(|t| t.content.as_ref())
            .map_or(0.0, |c| c.page_h);
        if page_h <= view_h + 0.5 {
            return false;
        }
        self.autoscroll = Some(AutoScroll {
            origin: self.mouse,
            held: true,
            moved: false,
            last: Instant::now(),
        });
        self.redraw();
        true
    }

    /// `true` se havia uma (o evento que a encerra não faz mais nada).
    pub(super) fn stop_autoscroll(&mut self) -> bool {
        let had = self.autoscroll.take().is_some();
        if had {
            self.redraw();
        }
        had
    }

    pub(super) fn release_autoscroll(&mut self) -> bool {
        let Some(a) = self.autoscroll.as_mut() else {
            return false;
        };
        a.held = false;
        if a.moved {
            self.stop_autoscroll();
        }
        true
    }

    /// Uma volta do laço: rola o que falta e diz quando voltar.
    pub(super) fn tick_autoscroll(&mut self, now: Instant) -> Option<Instant> {
        let y = self.mouse.1;
        let a = self.autoscroll.as_mut()?;
        let dt = now.saturating_duration_since(a.last);
        if dt < TICK {
            return Some(a.last + TICK);
        }
        a.last = now;
        let v = speed(y - a.origin.1);
        if v == 0.0 {
            // Parado na marca: só o mouse muda isso.
            return None;
        }
        a.moved |= a.held;
        // Depois de uma pausa (janela presa), não dá um salto.
        let dy = v * dt.as_secs_f32().min(0.05) / self.active_zoom();
        self.send_input(InputEvent::Wheel(rush_ipc::Wheel::silent(dy)), true);
        Some(now + TICK)
    }

    pub(super) fn paint_autoscroll(&self, p: &mut Painter) {
        let Some(a) = &self.autoscroll else { return };
        let (x, y) = a.origin;
        let th = self.cfg.theme;
        p.circle(x, y, 15.0, th.outline);
        p.circle(x, y, 14.0, th.popup);
        p.circle(x, y, 2.2, th.text);
        let dir = speed(self.mouse.1 - y);
        let c = |on: bool| if on { th.accent } else { th.dim };
        let mut arrow = |tip: f32, base: f32, c: Color| {
            p.line((x - 4.0, base), (x, tip), 1.8, c);
            p.line((x + 4.0, base), (x, tip), 1.8, c);
        };
        arrow(y - 10.0, y - 6.0, c(dir < 0.0));
        arrow(y + 10.0, y + 6.0, c(dir > 0.0));
    }

    /// A marca, para compor por cima do vídeo protegido.
    pub(super) fn autoscroll_rect(&self) -> Option<Rect> {
        let (x, y) = self.autoscroll.as_ref()?.origin;
        Some(Rect::new(x - 16.0, y - 16.0, 32.0, 32.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rests_near_the_mark_and_grows_with_distance() {
        assert_eq!(speed(0.0), 0.0);
        assert_eq!(speed(DEAD).abs(), 0.0);
        assert!(speed(40.0) > 0.0 && speed(-40.0) < 0.0);
        assert!(speed(200.0) > 2.0 * speed(100.0));
        assert_eq!(speed(-9000.0), -MAX_SPEED);
    }
}
