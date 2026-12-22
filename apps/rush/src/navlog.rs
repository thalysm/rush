//! `RUSH_NAV_LOG=1`: a linha do tempo de cada navegação no stderr, do clique
//! à primeira pintura, nos dois processos. O relógio é o do sistema, para as
//! linhas do navegador e do renderer se encaixarem.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_NAV_LOG").is_some())
}

pub fn mark(what: impl FnOnce() -> String) {
    if on() {
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        eprintln!("[nav] {} {}", t % 10_000_000, what());
    }
}
