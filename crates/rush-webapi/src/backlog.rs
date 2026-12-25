//! Corpos que chegaram da rede e a página ainda não consumiu, com os pedidos
//! abortados.
//!
//! Um corpo que ninguém lê não pode encher a memória, e um que alguém lê não
//! pode perder pedaços: quando há bytes demais à espera, a thread que recebe
//! para até a página tirar alguns ([`Backlog::add`]), e com ela a rede.

use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex, MutexGuard};

/// O que um corpo pode ter à espera mesmo com a página cheia. Sem isto dois
/// corpos lidos juntos se travariam, cada um esperando o outro.
const EACH: usize = 4 << 20;
/// À espera na página inteira.
const PAGE: usize = 128 << 20;
/// Maior corpo pedido de uma vez (`text()`, `arrayBuffer()`, XHR). Um texto
/// maior também não caberia numa string do motor.
pub(crate) const WHOLE: usize = 500 << 20;

pub(crate) const TOO_BIG: &str = "o corpo da resposta não cabe na memória";

pub(crate) type Stop = Box<dyn Fn() + Send>;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Added {
    Yes,
    /// Ninguém mais quer o corpo.
    Gone,
    TooBig,
}

#[derive(Default)]
struct Inner {
    total: usize,
    /// Bytes à espera por pedido.
    held: HashMap<u32, usize>,
    /// Pedidos cujo corpo a página quer inteiro.
    whole: HashSet<u32>,
    aborted: HashSet<u32>,
    /// Como interromper cada pedido em curso.
    stops: HashMap<u32, Stop>,
    closed: bool,
}

#[derive(Default)]
pub(crate) struct Backlog {
    m: Mutex<Inner>,
    cv: Condvar,
}

impl Backlog {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.m.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Conta mais `n` bytes do pedido; espera enquanto não cabem.
    pub fn add(&self, id: u32, n: usize) -> Added {
        let mut g = self.lock();
        loop {
            if g.closed || g.aborted.contains(&id) {
                return Added::Gone;
            }
            let held = g.held.get(&id).copied().unwrap_or(0);
            let whole = g.whole.contains(&id);
            if whole && held + n > WHOLE {
                return Added::TooBig;
            }
            if whole || held == 0 || held + n <= EACH || g.total + n <= PAGE {
                g.total += n;
                *g.held.entry(id).or_insert(0) += n;
                return Added::Yes;
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// A página tirou (ou largou) `n` bytes do pedido.
    pub fn sub(&self, id: u32, n: usize) {
        let mut g = self.lock();
        g.total = g.total.saturating_sub(n);
        if let Some(h) = g.held.get_mut(&id) {
            *h = h.saturating_sub(n);
            if *h == 0 {
                g.held.remove(&id);
            }
        }
        drop(g);
        self.cv.notify_all();
    }

    /// A página espera o corpo inteiro: ele não para mais no meio.
    pub fn want_all(&self, id: u32) {
        self.lock().whole.insert(id);
        self.cv.notify_all();
    }

    pub fn is_aborted(&self, id: u32) -> bool {
        let g = self.lock();
        g.closed || g.aborted.contains(&id)
    }

    /// Ninguém mais quer o pedido.
    pub fn abort(&self, id: u32) {
        let mut g = self.lock();
        g.aborted.insert(id);
        let stop = g.stops.remove(&id);
        drop(g);
        self.cv.notify_all();
        if let Some(s) = stop {
            s();
        }
    }

    /// `stop` interrompe o pedido em curso `id`.
    pub fn on_abort(&self, id: u32, stop: Stop) {
        let mut g = self.lock();
        if g.aborted.contains(&id) {
            drop(g);
            stop();
        } else {
            g.stops.insert(id, stop);
        }
    }

    /// O pedido acabou. `true` se tinha sido abortado.
    pub fn finish(&self, id: u32) -> bool {
        let mut g = self.lock();
        g.stops.remove(&id);
        g.whole.remove(&id);
        g.aborted.remove(&id)
    }

    /// A página acabou: solta quem espera.
    pub fn close(&self) {
        self.lock().closed = true;
        self.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::sync::Arc;
    use std::time::Duration;

    const SOON: Duration = Duration::from_millis(100);
    const LONG: Duration = Duration::from_secs(20);

    fn adding(b: &Arc<Backlog>, id: u32, n: usize) -> std::sync::mpsc::Receiver<Added> {
        let (tx, rx) = channel();
        let b = b.clone();
        std::thread::spawn(move || {
            let _ = tx.send(b.add(id, n));
        });
        rx
    }

    #[test]
    fn a_full_page_waits_for_the_reader() {
        let b = Arc::new(Backlog::default());
        assert_eq!(b.add(1, PAGE), Added::Yes);
        // Outro corpo ainda anda, até a cota dele.
        assert_eq!(b.add(2, EACH), Added::Yes);
        let more = adding(&b, 2, 1);
        assert!(more.recv_timeout(SOON).is_err());
        b.sub(2, EACH);
        assert_eq!(more.recv_timeout(LONG), Ok(Added::Yes));
        // Quem espera e é abortado sai.
        let more = adding(&b, 1, 1);
        assert!(more.recv_timeout(SOON).is_err());
        b.abort(1);
        assert_eq!(more.recv_timeout(LONG), Ok(Added::Gone));
    }

    #[test]
    fn a_whole_body_has_a_limit_and_never_a_hole() {
        let b = Arc::new(Backlog::default());
        assert_eq!(b.add(1, PAGE), Added::Yes);
        let more = adding(&b, 1, 1);
        assert!(more.recv_timeout(SOON).is_err());
        b.want_all(1);
        assert_eq!(more.recv_timeout(LONG), Ok(Added::Yes));
        assert_eq!(b.add(1, WHOLE - PAGE - 1), Added::Yes);
        assert_eq!(b.add(1, 1), Added::TooBig);
    }

    #[test]
    fn stops_run_once_even_when_late() {
        let b = Backlog::default();
        let (tx, rx) = channel();
        let stop = |n: u32| {
            let tx = tx.clone();
            Box::new(move || tx.send(n).unwrap()) as Stop
        };
        b.on_abort(1, stop(1));
        b.abort(1);
        b.on_abort(1, stop(2));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [1, 2]);
        assert!(b.finish(1) && !b.finish(1));
    }
}
