//! Prepara o código dos scripts da página fora da thread dela. O que chega da
//! rede é compilado na hora, em outros núcleos, e a página o recebe pronto;
//! depois ele vai para o disco, para a próxima visita. Um script que ela já
//! começou a rodar sem isso (o do próprio HTML) só é preparado para depois.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rush_ipc::ToBrowser;

use super::Out;

/// A página ainda está abrindo: deixa o processador e o disco para ela.
const WAIT: Duration = Duration::from_secs(4);
/// A análise desce por funções e expressões aninhadas.
const STACK: usize = 64 << 20;

enum What {
    Source(String),
    Code(Vec<u8>),
}

struct Job {
    nav: u64,
    key: String,
    what: What,
    at: Instant,
}

#[derive(Default)]
pub(super) struct Builder {
    later: OnceLock<Option<Sender<Job>>>,
    /// Prontos, à espera de a página rodar o script: navegação, chave, código.
    ready: Mutex<Vec<(u64, String, Vec<u8>)>>,
}

impl Builder {
    pub(super) fn add(&self, out: &Arc<Out>, nav: &Arc<AtomicU64>, key: &str, src: &str) {
        self.push(out, nav, key, What::Source(src.into()));
    }

    fn push(&self, out: &Arc<Out>, nav: &Arc<AtomicU64>, key: &str, what: What) {
        let tx = self.later.get_or_init(|| start(out.clone(), nav.clone()));
        let Some(tx) = tx else { return };
        let _ = tx.send(Job {
            nav: nav.load(Ordering::Acquire),
            key: key.into(),
            what,
            at: Instant::now() + WAIT,
        });
    }

    /// O código aprontado para `key` nesta navegação.
    pub(super) fn take(&self, nav: u64, key: &str) -> Option<Vec<u8>> {
        let mut all = self.ready.lock().ok()?;
        let at = all.iter().position(|(n, k, _)| *n == nav && k == key)?;
        Some(all.swap_remove(at).2)
    }

    /// Apronta `src`, pedido na navegação `at.0`: com `known`, o que já
    /// estava guardado; senão compila agora, nesta thread e em outras.
    pub(super) fn prepare(
        &self,
        out: &Arc<Out>,
        nav: &Arc<AtomicU64>,
        at: (u64, String),
        src: &str,
        known: Option<Vec<u8>>,
    ) {
        let (asked, key) = at;
        let code = match known {
            Some(c) => c,
            None => {
                let build = || {
                    rush_webapi::set_stack_budget(STACK * 3 / 4);
                    rush_webapi::build_code(src)
                };
                let built = std::thread::scope(|s| {
                    let t = std::thread::Builder::new()
                        .name("rush-code".into())
                        .stack_size(STACK);
                    t.spawn_scoped(s, build).ok()?.join().ok()
                });
                let Some(code) = built else { return };
                self.push(out, nav, &key, What::Code(code.clone()));
                code
            }
        };
        if let Ok(mut all) = self.ready.lock() {
            // O de uma página que já saiu ninguém mais pede.
            all.retain(|(n, k, _)| *n == asked && *k != key);
            all.push((asked, key, code));
        }
    }
}

fn start(out: Arc<Out>, nav: Arc<AtomicU64>) -> Option<Sender<Job>> {
    let (tx, rx) = mpsc::channel::<Job>();
    let run = move || {
        rush_webapi::set_stack_budget(STACK * 3 / 4);
        for job in rx {
            std::thread::sleep(job.at.saturating_duration_since(Instant::now()));
            // A pessoa já foi para outra página.
            let gone = || nav.load(Ordering::Acquire) != job.nav;
            if gone() {
                continue;
            }
            let code = match job.what {
                What::Source(src) => rush_webapi::build_code(&src),
                What::Code(c) => c,
            };
            if code.len() <= rush_ipc::MAX_CODE && !gone() {
                out.send(&ToBrowser::PutCode {
                    nav: job.nav,
                    key: job.key,
                    code,
                });
            }
        }
    };
    std::thread::Builder::new()
        .name("rush-code".into())
        .stack_size(STACK)
        .spawn(run)
        .ok()
        .map(|_| tx)
}
