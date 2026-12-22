//! Respiro: quem embute o motor atende a pessoa no meio de um script longo.
//!
//! Um script que roda 2 s segura a thread da página, e com ela a rolagem.
//! Outra thread chama [`ask`] quando chega algo que não pode esperar; o
//! interpretador vê o pedido no próximo ponto seguro (volta de laço,
//! alocação, chamada: os mesmos do coletor) e roda o gancho de
//! [`with_hook`]. O gancho não pode tocar no motor nem no documento: o
//! script continua exatamente de onde estava.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static ASKED: AtomicBool = AtomicBool::new(false);

type Hook = Rc<RefCell<dyn FnMut()>>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

/// Pede um respiro ao script que estiver rodando (de qualquer thread).
pub fn ask() {
    ASKED.store(true, Relaxed);
}

/// Não há mais o que atender (o laço principal já viu os eventos).
pub fn clear() {
    ASKED.store(false, Relaxed);
}

#[inline(always)]
pub(crate) fn asked() -> bool {
    ASKED.load(Relaxed)
}

/// Roda `f` com `hook` atendendo os pedidos desta thread.
pub fn with_hook<R>(hook: impl FnMut() + 'static, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Hook>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let old = self.0.take();
            HOOK.with(|h| *h.borrow_mut() = old);
        }
    }
    let hook: Hook = Rc::new(RefCell::new(hook));
    let _restore = Restore(HOOK.with(|h| h.borrow_mut().replace(hook)));
    f()
}

/// Ponto seguro com um pedido à espera. Numa thread sem gancho (um worker)
/// o pedido fica para quem o tem.
#[cold]
pub(crate) fn run() {
    let hook = HOOK.with(|h| h.borrow().clone());
    if let Some(hook) = hook {
        clear();
        // Um respiro dentro do outro não faz nada.
        if let Ok(mut f) = hook.try_borrow_mut() {
            f();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Runtime;
    use std::cell::Cell;

    #[test]
    fn a_long_script_stops_to_breathe_and_goes_on() {
        let n = Rc::new(Cell::new(0));
        let seen = n.clone();
        let mut rt = Runtime::new();
        ask();
        let v = with_hook(
            move || {
                seen.set(seen.get() + 1);
                if seen.get() < 3 {
                    ask();
                }
            },
            || {
                rt.eval_script(
                    "var s = 0; for (var i = 0; i < 100000; i++) s += i; s",
                    "a.js",
                )
            },
        );
        assert_eq!(v.unwrap().as_number(), Some(4999950000.0));
        assert_eq!(n.get(), 3);
        // Sem gancho, o pedido não atrapalha o script.
        ask();
        assert!(rt
            .eval_script("for (var i = 0; i < 1000; i++);", "b.js")
            .is_ok());
        clear();
    }
}
