//! Quanto do tempo é das tarefas da página e quanto é dos quadros.
//!
//! O JS e a pintura dividem esta thread. Com um teto fixo de tarefas por
//! volta, uma animação cara (80 ms por quadro) deixava 8 ms em cada 90 para
//! o JS: trocar de tela no React, que se fatia em tarefas de 5 ms, levava
//! segundos. Aqui a vez das tarefas acompanha o custo do quadro: metade do
//! tempo para cada lado. Rolando, ou com a pessoa esperando resposta, vale a
//! fatia curta.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::Duration;

use rush_ipc::{InputEvent, ToRenderer};

/// Vez mínima das tarefas em cada volta do laço.
const SHORT: Duration = Duration::from_millis(8);
/// Vez máxima: a animação cara fica mais lenta, não para.
const LONG: Duration = Duration::from_millis(80);

/// Entrada da pessoa esperando na fila (a thread que lê o canal avisa).
#[derive(Clone, Default)]
pub(crate) struct Knock(Arc<AtomicBool>);

impl Knock {
    pub(super) fn hear(&self, m: &ToRenderer) {
        // O ponteiro passando não conta: ele não para de chegar.
        if matches!(m, ToRenderer::Input { event, .. }
            if !matches!(event, InputEvent::MouseMove { .. } | InputEvent::MouseLeave))
        {
            self.0.store(true, Relaxed);
        }
    }
}

#[derive(Default)]
pub(super) struct Share {
    knock: Knock,
    /// Custo do último quadro (com o layout que ele pediu).
    cost: Duration,
}

impl Share {
    pub(super) fn knock(&self) -> Knock {
        self.knock.clone()
    }

    /// O laço vai atender a fila.
    pub(super) fn heard(&self) {
        self.knock.0.store(false, Relaxed);
    }

    /// A volta gastou `cost` com quadros.
    pub(super) fn frame(&mut self, cost: Duration) {
        self.cost = cost;
    }

    /// A vez das tarefas nesta volta.
    pub(super) fn slice(&self, scrolling: bool) -> Slice {
        Slice {
            budget: if scrolling {
                SHORT
            } else {
                self.cost.clamp(SHORT, LONG)
            },
            knock: self.knock.clone(),
        }
    }
}

pub(crate) struct Slice {
    budget: Duration,
    knock: Knock,
}

impl Default for Slice {
    fn default() -> Slice {
        Share::default().slice(false)
    }
}

impl Slice {
    /// Cabe outra tarefa depois de `spent`?
    pub(crate) fn more(&self, spent: Duration) -> bool {
        spent <= SHORT || (spent <= self.budget && !self.knock.0.load(Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tasks_get_as_much_time_as_an_expensive_frame() {
        let ms = Duration::from_millis;
        let mut s = Share::default();
        assert!(s.slice(false).more(ms(8)));
        assert!(!s.slice(false).more(ms(9)));
        s.frame(ms(50));
        assert!(s.slice(false).more(ms(50)));
        assert!(!s.slice(false).more(ms(51)));
        // A rolagem continua com a fatia curta.
        assert!(!s.slice(true).more(ms(9)));
        s.frame(ms(900));
        assert!(!s.slice(false).more(LONG + ms(1)));
        // O quadro ficou barato: a fatia encolhe.
        s.frame(ms(1));
        assert!(!s.slice(false).more(ms(9)));
    }

    #[test]
    fn a_click_ends_the_long_slice_and_the_pointer_does_not() {
        let ms = Duration::from_millis;
        let mut s = Share::default();
        s.frame(ms(50));
        let slice = s.slice(false);
        let input = |event| ToRenderer::Input { seq: 1, event };
        s.knock()
            .hear(&input(InputEvent::MouseMove { x: 1.0, y: 1.0 }));
        assert!(slice.more(ms(20)));
        s.knock().hear(&input(InputEvent::Wheel {
            dy: 100.0,
            smooth: true,
        }));
        assert!(!slice.more(ms(20)));
        s.heard();
        assert!(slice.more(ms(20)));
    }
}
