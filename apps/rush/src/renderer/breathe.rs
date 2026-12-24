//! A página rola mesmo com um script no meio.
//!
//! O JS e a pintura dividem esta thread. Enquanto um script roda, a página
//! (`Page` e `PageJs`) fica fora do `Renderer`; quando chega uma rolagem, o
//! motor para no próximo ponto seguro (`rush_webapi::breathe`) e o gancho
//! daqui anda com ela e pinta um quadro com o layout que já existe. O que
//! depende do documento (cliques, teclas, ponteiro) espera o script acabar,
//! na ordem em que chegou.

use std::time::{Duration, Instant};

use rush_engine::Page;
use rush_ipc::frames::FrameOut;
use rush_ipc::{InputEvent, ToBrowser, ToRenderer, Wheel};
use rush_webapi::breathe;

use super::{wheel, Event, PageState, Renderer};
use crate::js::PageJs;

/// Mais que isto sem um quadro e a rolagem parece travada, por mais que ele
/// custe.
const MAX_STEP: Duration = Duration::from_millis(33);

/// Do começo de um quadro ao do seguinte: nunca mais do que a tela mostra, e
/// dois terços do tempo ficam para o script (a 250 quadros por segundo, um
/// de 1 s demorava 5 s para acabar).
fn step(interval_ms: f64, cost: Duration) -> Duration {
    let screen = Duration::from_secs_f64(interval_ms.clamp(4.0, 33.0) / 1000.0);
    screen.max(cost * 3).min(MAX_STEP)
}

/// O que chegou do navegador não pode esperar o script acabar.
pub(super) fn urgent(m: &ToRenderer) -> bool {
    matches!(
        m,
        ToRenderer::Input {
            event: InputEvent::Wheel(_),
            ..
        } | ToRenderer::FrameAck
            | ToRenderer::Ping(_)
    )
}

impl Renderer {
    /// Roda `f` com o JS da página, atendendo a rolagem no meio dele.
    pub(super) fn run_js<R>(&mut self, f: impl FnOnce(&mut PageJs, &mut Page) -> R) -> Option<R> {
        let can = self.can_breathe();
        let now = self.now();
        let p = self.page.as_mut()?;
        let mut js = p.js.take()?;
        js.sync_animated(p.live.as_mut(), now);
        self.wheels.note_listeners(&mut js, &p.page);
        if !can {
            // Um pedido que ninguém atende tiraria o motor do caminho rápido
            // até o fim do script.
            let r = breathe::with_hook(|| {}, || f(&mut js, &mut p.page));
            js.give_animated(p.live.as_mut(), now);
            p.js = Some(js);
            return Some(r);
        }
        let blank = self.blank.take().unwrap_or_else(Page::blank);
        let mut page = std::mem::replace(&mut p.page, blank);
        self.in_js = true;
        self.breath_over = false;
        let me: *mut Renderer = self;
        let r = breathe::with_hook(
            // SAFETY: `me` só é usado aqui e, depois de `with_hook`, abaixo.
            // `f` recebe `js` e `page`, que saíram do `Renderer`, e nada
            // mais dele; o gancho roda nesta thread, dentro de `f`.
            move || unsafe { (*me).breathe() },
            || f(&mut js, &mut page),
        );
        // SAFETY: o gancho já foi solto.
        let me = unsafe { &mut *me };
        me.in_js = false;
        let at = me.now();
        if let Some(p) = me.page.as_mut() {
            me.blank = Some(std::mem::replace(&mut p.page, page));
            js.give_animated(p.live.as_mut(), at);
            p.js = Some(js);
        }
        Some(r)
    }

    /// O quadro depende só do que o layout deixou pronto?
    fn can_breathe(&self) -> bool {
        self.visible
            && self.pdf.is_none()
            && self.capture.is_none()
            && !self.shot.frozen()
            && !self.devtools.attached
            && !self.debug.on()
            && !self.frames.showing()
            && self.page.as_ref().is_some_and(|p| {
                p.live.is_some() && !p.page.images.keys().any(|k| k.starts_with("__video:"))
            })
    }

    /// Um respiro: atende a fila e pinta, se há o que andar.
    fn breathe(&mut self) {
        let Some(rx) = self.debug.rx.clone() else {
            return;
        };
        while let Ok(ev) = rx.try_recv() {
            match ev {
                Event::Msg(ToRenderer::FrameAck) => self.awaiting_ack = false,
                Event::Msg(ToRenderer::Ping(n)) => {
                    self.out.send(&ToBrowser::Pong(n));
                }
                Event::Msg(ToRenderer::Input {
                    seq,
                    event: InputEvent::Wheel(w),
                }) if !self.breath_over && !w.mods.ctrl && self.wheel_is_ours(&w) => {
                    if self.wheel_in_breath(&w) {
                        self.wheel_taken(seq);
                    } else {
                        self.debug.defer(ev);
                    }
                }
                ev => {
                    // Um clique mira a página como ela está: nada rola
                    // depois dele até o script acabar.
                    self.breath_over |= !matches!(
                        ev,
                        Event::Js
                            | Event::Anim(_)
                            | Event::Images { .. }
                            | Event::Fonts { .. }
                            | Event::Sprite { .. }
                            | Event::Msg(ToRenderer::Input {
                                event: InputEvent::MouseMove { .. },
                                ..
                            })
                    );
                    self.debug.defer(ev);
                }
            }
        }
        if self.breath_over {
            return;
        }
        self.overdue_wheels();
        if self.can_frame() {
            let now = self.now();
            let moving = self.page.as_ref().is_some_and(PageState::moving);
            let step = step(self.clock.interval, self.breath_cost);
            if (moving || self.scrolled()) && self.last_breath.elapsed() >= step {
                let t0 = Instant::now();
                self.last_breath = t0;
                self.render(now);
                self.breath_cost = t0.elapsed();
            } else if moving {
                breathe::ask();
            }
        }
    }

    /// O próximo quadro já mostra a entrada `seq`, que é desta página.
    pub(super) fn wheel_taken(&mut self, seq: u64) {
        self.last_input = seq;
        if self.frames.any() {
            let node = 0;
            self.out
                .send(&ToBrowser::Frames(FrameOut::Target { seq, node }));
        }
    }

    /// A roda é da página (nenhuma caixa sob o mouse rola nesse sentido).
    pub(super) fn wheel_is_ours(&self, w: &Wheel) -> bool {
        let (dx, dy) = wheel::rail(w);
        let (Some((x, y)), Some(p)) = (self.mouse, self.page.as_ref()) else {
            return true;
        };
        let Some(live) = p.live.as_ref() else {
            return false;
        };
        !live.tree.scrolls.iter().any(|b| {
            let (x, y) = if b.fixed { (x, y) } else { p.on_page((x, y)) };
            let takes = (dx != 0.0 && b.max[0] > 0.0) || (dy != 0.0 && b.max[1] > 0.0);
            takes && b.rect.contains(x, y)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_keep_most_of_the_time() {
        let ms = |v: u64| Duration::from_millis(v);
        // 60 Hz e quadro barato: o ritmo da tela.
        assert!(step(1000.0 / 60.0, ms(1)) >= ms(16));
        assert!(step(1000.0 / 60.0, ms(1)) < ms(17));
        // Quadro caro: três vezes o custo, até o limite.
        assert_eq!(step(7.0, ms(4)), ms(12));
        assert_eq!(step(7.0, ms(40)), MAX_STEP);
    }
}
