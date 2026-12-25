//! Um pedido de rede em curso, visto de quem o controla: o ritmo em que a
//! página consome o corpo e a desistência.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use rush_net::Cancel;

/// Quanto do corpo pode estar a caminho da página sem ela ter confirmado.
/// Cheio, a leitura da rede para: um corpo que ninguém lê não enche a memória
/// de nenhum dos dois processos.
pub(super) const WINDOW: usize = 4 << 20;

pub(super) struct Flow {
    /// Interrompe a espera pelo servidor.
    pub cancel: Arc<Cancel>,
    /// Um envio (`POST` e afins): vai até o fim mesmo que a página saia.
    keep: bool,
    /// Ninguém mais quer a resposta.
    unwanted: AtomicBool,
    pending: Mutex<usize>,
    cv: Condvar,
}

impl Flow {
    pub fn new(method: &str) -> Arc<Flow> {
        Arc::new(Flow {
            cancel: Arc::default(),
            keep: !matches!(method, "GET" | "HEAD"),
            unwanted: AtomicBool::new(false),
            pending: Mutex::new(0),
            cv: Condvar::new(),
        })
    }

    /// A página cancelou o pedido.
    pub fn abort(&self) {
        self.cancel.cancel();
        self.forget();
    }

    /// O documento que pediu saiu.
    pub fn leave(&self) {
        if !self.keep {
            self.cancel.cancel();
        }
        self.forget();
    }

    fn forget(&self) {
        self.unwanted.store(true, Ordering::SeqCst);
        drop(self.pending.lock());
        self.cv.notify_all();
    }

    pub fn wanted(&self) -> bool {
        !self.unwanted.load(Ordering::SeqCst)
    }

    /// Espera caber mais `n` bytes. `false`: ninguém mais os quer.
    pub fn room(&self, n: usize) -> bool {
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        while self.wanted() {
            if *p == 0 || *p + n <= WINDOW {
                *p += n;
                return true;
            }
            p = self.cv.wait(p).unwrap_or_else(|e| e.into_inner());
        }
        false
    }

    /// A página recebeu `n` bytes.
    pub fn ack(&self, n: usize) {
        if let Ok(mut p) = self.pending.lock() {
            *p = p.saturating_sub(n);
        }
        self.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_network_waits_for_the_page() {
        let f = Flow::new("GET");
        assert!(f.room(WINDOW));
        let (tx, rx) = std::sync::mpsc::channel();
        let g = f.clone();
        std::thread::spawn(move || {
            let _ = tx.send(g.room(1));
            let _ = tx.send(g.room(WINDOW));
        });
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        f.ack(1);
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(true));
        // Com a página fora, quem espera desiste.
        f.leave();
        assert_eq!(rx.recv_timeout(Duration::from_secs(20)), Ok(false));
        assert!(f.cancel.canceled());
    }

    #[test]
    fn a_form_on_its_way_is_not_cut() {
        let f = Flow::new("POST");
        f.leave();
        assert!(!f.cancel.canceled() && !f.wanted());
        f.abort();
        assert!(f.cancel.canceled());
    }
}
