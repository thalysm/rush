//! A roda do mouse (e o touchpad) a caminho da página, e o que a página
//! deixou para o navegador fazer.

use crate::msg::Mods;
use crate::wire::{Dec, DecodeError, Enc, Result};

/// Um passo da roda.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wheel {
    /// Px CSS; positivo rola para a direita e para baixo.
    pub dx: f32,
    pub dy: f32,
    /// Anima (roda com dentes); o touchpad já vem suavizado pelo sistema.
    pub smooth: bool,
    /// Só rola, sem o evento `wheel`: arrasto do botão do meio, captura de
    /// tela, o que um quadro de dentro não usou.
    pub silent: bool,
    pub mods: Mods,
}

impl Wheel {
    /// Rolagem sem `wheel` para a página.
    pub fn silent(dy: f32) -> Wheel {
        Wheel {
            dy,
            silent: true,
            ..Wheel::default()
        }
    }

    /// O passo seguinte é do mesmo jeito, e os dois podem virar um?
    pub fn joins(&self, next: &Wheel) -> bool {
        (self.smooth, self.silent, self.mods) == (next.smooth, next.silent, next.mods)
    }

    /// Soma um passo seguinte (ver [`Wheel::joins`]).
    pub fn join(&mut self, next: &Wheel) {
        self.dx += next.dx;
        self.dy += next.dy;
    }

    pub(crate) fn put(&self, e: &mut Enc) {
        e.f32(self.dx);
        e.f32(self.dy);
        e.bool(self.smooth);
        e.bool(self.silent);
        crate::msg::put_mods(e, self.mods);
    }

    pub(crate) fn get(d: &mut Dec) -> Result<Wheel> {
        Ok(Wheel {
            dx: d.f32_in(-MAX_STEP, MAX_STEP)?,
            dy: d.f32_in(-MAX_STEP, MAX_STEP)?,
            smooth: d.bool()?,
            silent: d.bool()?,
            mods: crate::msg::get_mods(d)?,
        })
    }
}

/// Teto de um passo (px CSS).
const MAX_STEP: f32 = 1.0e6;

/// O que a página fez com uma entrada cujo efeito é da janela. O navegador
/// só atende ao que a pessoa acabou de fazer: a página não dá zoom nem volta
/// no histórico por aqui.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Unhandled {
    /// `Ctrl`+roda que a página não cancelou (px CSS).
    Zoom(f32),
    /// Botão lateral solto; `canceled`: a página já o usou.
    Side { canceled: bool },
}

impl Unhandled {
    pub(crate) fn put(&self, e: &mut Enc) {
        match self {
            Unhandled::Zoom(dy) => {
                e.u8(0);
                e.f32(*dy);
            }
            Unhandled::Side { canceled } => {
                e.u8(1);
                e.bool(*canceled);
            }
        }
    }

    pub(crate) fn get(d: &mut Dec) -> Result<Unhandled> {
        Ok(match d.u8()? {
            0 => Unhandled::Zoom(d.f32_in(-MAX_STEP, MAX_STEP)?),
            1 => Unhandled::Side {
                canceled: d.bool()?,
            },
            _ => return Err(DecodeError("ação da janela inválida")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_steps_of_the_same_gesture_add_up() {
        let mut a = Wheel {
            dy: 100.0,
            smooth: true,
            ..Wheel::default()
        };
        let b = Wheel {
            dx: 5.0,
            dy: 50.0,
            smooth: true,
            ..Wheel::default()
        };
        assert!(a.joins(&b));
        a.join(&b);
        assert_eq!((a.dx, a.dy), (5.0, 150.0));
        let ctrl = Wheel {
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            ..a
        };
        assert!(!a.joins(&ctrl) && !a.joins(&Wheel::silent(1.0)));
    }

    #[test]
    fn hostile_values_are_refused() {
        let mut e = Enc::new(0);
        Unhandled::Zoom(MAX_STEP * 2.0).put(&mut e);
        let b = e.finish();
        let mut d = Dec::new(&b[5..]);
        assert!(Unhandled::get(&mut d).is_err());
    }
}
