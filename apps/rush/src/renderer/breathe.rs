//! A página rola mesmo com um script no meio.
//!
//! O JS e a pintura dividem esta thread. Enquanto um script roda, a página
//! (`Page` e `PageJs`) fica fora do `Renderer`; quando chega uma rolagem, o
//! motor para no próximo ponto seguro (`rush_webapi::breathe`) e o gancho
//! daqui anda com ela e pinta um quadro com o layout que já existe. O que
//! depende do documento (cliques, teclas, ponteiro) espera o script acabar,
//! na ordem em que chegou.

use std::time::{Duration, Instant};

use rush_core::motion::SCROLL_MS;
use rush_engine::Page;
use rush_ipc::frames::FrameOut;
use rush_ipc::{InputEvent, ToBrowser, ToRenderer};
use rush_webapi::breathe;

use super::{Event, Renderer};
use crate::js::PageJs;

/// Mais que isto sem um quadro e a rolagem parece travada: o próximo respiro
/// acontece mesmo sem evento novo.
const STEP: Duration = Duration::from_millis(4);

/// O que chegou do navegador não pode esperar o script acabar.
pub(super) fn urgent(m: &ToRenderer) -> bool {
    matches!(
        m,
        ToRenderer::Input {
            event: InputEvent::Wheel { .. },
            ..
        } | ToRenderer::FrameAck
            | ToRenderer::Ping(_)
    )
}

impl Renderer {
    /// Roda `f` com o JS da página, atendendo a rolagem no meio dele.
    pub(super) fn run_js<R>(&mut self, f: impl FnOnce(&mut PageJs, &mut Page) -> R) -> Option<R> {
        let can = self.can_breathe();
        let p = self.page.as_mut()?;
        let mut js = p.js.take()?;
        if !can {
            // Um pedido que ninguém atende tiraria o motor do caminho rápido
            // até o fim do script.
            let r = breathe::with_hook(|| {}, || f(&mut js, &mut p.page));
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
        if let Some(p) = me.page.as_mut() {
            me.blank = Some(std::mem::replace(&mut p.page, page));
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
                    event: InputEvent::Wheel { dy, smooth },
                }) if !self.breath_over && self.wheel_is_ours() => {
                    self.last_input = seq;
                    if self.frames.any() {
                        let node = 0;
                        self.out
                            .send(&ToBrowser::Frames(FrameOut::Target { seq, node }));
                    }
                    self.scroll_page(dy, if smooth { SCROLL_MS } else { 0.0 });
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
        if self.can_frame() {
            let now = self.now();
            let moving = self.page.as_ref().is_some_and(|p| p.scroll.animating());
            if (moving || self.scrolled()) && self.last_breath.elapsed() >= STEP {
                self.last_breath = Instant::now();
                self.render(now);
            } else if moving {
                breathe::ask();
            }
        }
    }

    /// A roda é da página (nenhuma caixa com rolagem própria sob o mouse).
    fn wheel_is_ours(&self) -> bool {
        let (Some((x, y)), Some(p)) = (self.mouse, self.page.as_ref()) else {
            return true;
        };
        let Some(live) = p.live.as_ref() else {
            return false;
        };
        !live.tree.scrolls.iter().any(|b| {
            let y = if b.fixed { y } else { y + p.scroll_y };
            b.max[1] > 0.0 && b.rect.contains(x, y)
        })
    }
}
