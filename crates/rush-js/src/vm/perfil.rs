//! Perfil por amostragem do JS (só com a feature `perfil`): uma thread
//! levanta um sinal a cada milissegundo e o motor anota, no próximo ponto,
//! a função em que está. A cada 2 s
//! de JS imprime no stderr as mais caras, por tempo
//! próprio e por tempo total. Uso: `cargo build -p rush --features perfil`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Once;
use std::time::Duration;

use super::Runtime;
use crate::value::ObjRef;

/// Milissegundos desde a última amostra.
static DUE: AtomicU32 = AtomicU32::new(0);
static START: Once = Once::new();

#[derive(Default)]
struct Data {
    sum: u32,
    own: HashMap<String, u32>,
    total: HashMap<String, u32>,
}

thread_local! {
    static DATA: RefCell<Data> = RefCell::default();
}

/// Entrada no motor; `fresh`: vindo de fora do JS, cujo tempo não conta.
pub(super) fn start(fresh: bool) {
    if fresh {
        DUE.store(0, Ordering::Relaxed);
    }
    START.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("rush-js-perfil".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_millis(1));
                DUE.fetch_add(1, Ordering::Relaxed);
            });
    });
}

thread_local! {
    /// Nome e posição das funções já vistas.
    static NAMES: RefCell<HashMap<usize, String>> = RefCell::default();
}

impl Runtime {
    #[inline(always)]
    pub(super) fn sample(&mut self, native: Option<ObjRef>, what: &str) {
        if DUE.load(Ordering::Relaxed) != 0 {
            self.take_sample(native, what);
        }
    }

    #[cold]
    fn take_sample(&mut self, native: Option<ObjRef>, what: &str) {
        let n = DUE.swap(0, Ordering::Relaxed);
        let mut stack: Vec<String> = Vec::new();
        if let Some(o) = native {
            let name = match super::props::get_data_quiet(self, o, self.atoms.name) {
                Some(crate::Value::String(s)) => self.heap.str(s).to_rust(),
                _ => "?".into(),
            };
            stack.push(format!("[nativa] {name}"));
        } else if !what.is_empty() {
            stack.push(format!("[{what}]"));
        }
        for f in self.frames.iter().rev().take(60) {
            // Achar a linha percorre o arquivo: uma vez por função.
            let key = std::rc::Rc::as_ptr(&f.code) as usize;
            let known = NAMES.with(|n| n.borrow().get(&key).cloned());
            stack.push(known.unwrap_or_else(|| {
                let (l, c) = f.code.script.line_col(f.code.pos_at(0));
                let file = &f.code.script.name;
                let short = file.rsplit('/').next().unwrap_or(file);
                let short: String = short.chars().take(40).collect();
                let name = format!("{} {short}:{l}:{c}", f.code.name);
                NAMES.with(|n| n.borrow_mut().insert(key, name.clone()));
                name
            }));
        }
        let print = DATA.with(|d| {
            let mut d = d.borrow_mut();
            let before = d.sum / 2000;
            d.sum += n;
            if let Some(t) = stack.first() {
                *d.own.entry(t.clone()).or_default() += n;
            }
            stack.sort();
            stack.dedup();
            for s in stack {
                *d.total.entry(s).or_default() += n;
            }
            d.sum / 2000 != before
        });
        // A cada 2 s de JS: o processo da página pode sair sem aviso.
        if print {
            print_profile();
        }
    }
}

fn print_profile() {
    DATA.with(|d| {
        let d = d.borrow();
        let all = d.sum;
        for (title, m) in [("próprio", &d.own), ("total", &d.total)] {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by(|a, b| b.1.cmp(a.1));
            eprintln!("[perfil] tempo {title} (JS: {all} ms)");
            for (k, n) in v.iter().take(200) {
                eprintln!("[perfil] {n:6} ms  {k}");
            }
        }
    });
}
