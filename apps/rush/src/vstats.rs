//! Depuração da fluidez do vídeo: `RUSH_VIDEO_STATS=1` imprime, a cada
//! segundo, contadores do caminho dos quadros (decodificação no navegador,
//! chegada e pintura no renderer). Cada processo conta os seus.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_VIDEO_STATS").is_some())
}

/// Contador com soma, máximo e número de amostras.
pub struct Stat {
    n: AtomicU64,
    sum: AtomicU64,
    max: AtomicU64,
}

impl Stat {
    pub const fn new() -> Stat {
        Stat {
            n: AtomicU64::new(0),
            sum: AtomicU64::new(0),
            max: AtomicU64::new(0),
        }
    }
    pub fn add(&self, v: u64) {
        self.n.fetch_add(1, Relaxed);
        self.sum.fetch_add(v, Relaxed);
        self.max.fetch_max(v, Relaxed);
    }
    fn take(&self) -> (u64, u64, u64) {
        (
            self.n.swap(0, Relaxed),
            self.sum.swap(0, Relaxed),
            self.max.swap(0, Relaxed),
        )
    }
}

/// Imprime e zera os contadores se passou um segundo desde o último relatório.
pub fn report(tag: &str, last: &Mutex<Option<Instant>>, stats: &[(&str, &Stat)]) {
    let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    match *last {
        Some(t) if now.duration_since(t).as_secs_f64() < 1.0 => return,
        None => {
            *last = Some(now);
            return;
        }
        _ => {}
    }
    *last = Some(now);
    let mut out = format!("[vídeo {tag}]");
    for (name, s) in stats {
        let (n, sum, max) = s.take();
        let avg = if n > 0 { sum as f64 / n as f64 } else { 0.0 };
        out.push_str(&format!(" {name} {n} (méd {avg:.1} máx {max})"));
    }
    eprintln!("{out}");
}
