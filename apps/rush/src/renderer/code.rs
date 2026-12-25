//! Prepara o código dos scripts da página para a próxima visita, numa thread
//! à parte: o motor compila cada função só quando ela é chamada, e guardar
//! exige todas.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rush_ipc::ToBrowser;

use super::Out;

/// A página ainda está abrindo: deixa o processador para ela.
const WAIT: Duration = Duration::from_secs(4);
/// A análise desce por funções e expressões aninhadas.
const STACK: usize = 64 << 20;

struct Job {
    nav: u64,
    key: String,
    src: String,
    at: Instant,
}

#[derive(Default)]
pub(super) struct Builder(OnceLock<Option<Sender<Job>>>);

impl Builder {
    pub(super) fn add(&self, out: &Arc<Out>, nav: &Arc<AtomicU64>, key: &str, src: &str) {
        let tx = self.0.get_or_init(|| start(out.clone(), nav.clone()));
        let Some(tx) = tx else { return };
        let _ = tx.send(Job {
            nav: nav.load(Ordering::Acquire),
            key: key.into(),
            src: src.into(),
            at: Instant::now() + WAIT,
        });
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
            let code = rush_webapi::build_code(&job.src);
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
