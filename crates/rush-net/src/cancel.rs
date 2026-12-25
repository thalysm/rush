//! Desistir de um pedido no meio: quem o faz roda dentro de
//! [`Cancel::scope`], e quem não o quer mais chama [`Cancel::cancel`] de outra
//! thread. Sem isto, um servidor que não responde segura a thread e a conexão
//! até o prazo, mesmo depois de a página ter saído.
//!
//! Cada espera da rede deixa aqui como ser acordada ([`watch`]): fechar o
//! soquete ou avisar a variável de condição. Nada fica perguntando.

use std::cell::RefCell;
use std::io;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Erro de um pedido de que se desistiu.
pub const CANCELED: &str = "pedido cancelado";

type Wake = Box<dyn Fn() + Send>;

#[derive(Default)]
pub struct Cancel {
    on: AtomicBool,
    /// A espera de agora e o número dela.
    wake: Mutex<(u64, Option<Wake>)>,
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Cancel>>> = const { RefCell::new(None) };
}

impl Cancel {
    pub fn cancel(&self) {
        self.on.store(true, Ordering::SeqCst);
        if let Some(w) = &self.lock().1 {
            w();
        }
    }

    pub fn canceled(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// Roda `f`; os pedidos que ele fizer nesta thread param com
    /// [`Cancel::cancel`].
    pub fn scope<R>(self: &Arc<Cancel>, f: impl FnOnce() -> R) -> R {
        struct Back(Option<Arc<Cancel>>);
        impl Drop for Back {
            fn drop(&mut self) {
                CURRENT.with(|c| *c.borrow_mut() = self.0.take());
            }
        }
        let _back = Back(CURRENT.with(|c| c.borrow_mut().replace(self.clone())));
        f()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, (u64, Option<Wake>)> {
        self.wake.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// O pedido desta thread já não interessa a ninguém?
pub(crate) fn canceled() -> bool {
    CURRENT.with(|c| c.borrow().as_ref().is_some_and(|c| c.canceled()))
}

pub(crate) fn error() -> io::Error {
    // Não é `Interrupted`: esse os leitores repetem.
    io::Error::new(io::ErrorKind::ConnectionAborted, CANCELED)
}

/// Enquanto existir, [`Cancel::cancel`] acorda a espera.
pub(crate) struct Watch(Arc<Cancel>, u64);

impl Drop for Watch {
    fn drop(&mut self) {
        let mut w = self.0.lock();
        if w.0 == self.1 {
            w.1 = None;
        }
    }
}

/// `wake` acorda a espera que vem a seguir. Se o pedido já foi cancelado, roda
/// na hora. Crie antes de tomar a trava que `wake` toma.
pub(crate) fn watch(wake: impl Fn() + Send + 'static) -> Option<Watch> {
    let c = CURRENT.with(|c| c.borrow().clone())?;
    let mut w = c.lock();
    if c.canceled() {
        wake();
    }
    *w = (w.0 + 1, Some(Box::new(wake)));
    let n = w.0;
    drop(w);
    Some(Watch(c, n))
}

/// Uma leitura presa em `tcp` termina quando o pedido é cancelado.
pub(crate) fn watch_socket(tcp: &TcpStream) -> Option<Watch> {
    CURRENT.with(|c| c.borrow().is_some()).then_some(())?;
    let tcp = tcp.try_clone().ok()?;
    watch(move || {
        let _ = tcp.shutdown(Shutdown::Both);
        interrupt(&tcp);
    })
}

/// No Windows, fechar o soquete não acorda a leitura que já esperava nele: só
/// as seguintes.
#[cfg(windows)]
fn interrupt(tcp: &TcpStream) {
    use std::os::windows::io::AsRawSocket;
    #[link(name = "kernel32")]
    extern "system" {
        fn CancelIoEx(file: usize, overlapped: *mut core::ffi::c_void) -> i32;
    }
    // SAFETY: o soquete está aberto (`tcp` é dono dele) e o ponteiro nulo quer
    // dizer "todas as operações".
    unsafe {
        CancelIoEx(tcp.as_raw_socket() as usize, std::ptr::null_mut());
    }
}

#[cfg(not(windows))]
fn interrupt(_: &TcpStream) {}
