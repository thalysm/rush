//! Quais abas em segundo plano dormem (soltam o processo e recarregam ao
//! voltar) e quais ficam acordadas porque dormir perderia algo.
//!
//! Aqui ficam a regra ([`victim`]), os tetos conforme a memória do
//! computador ([`auto_limits`]) e o que o processo da página anota sobre
//! si ([`Busy`]). Quem aplica é a janela (`app/naps.rs`).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Um WebSocket que falou há menos que isto está em uso (conversa, jogo).
const SOCKET_RECENT_MS: u64 = 60_000;
/// Sem uso por tanto tempo, a aba dorme mesmo com espaço de sobra.
pub const IDLE: Duration = Duration::from_secs(60 * 60);
/// Uma janela aberta por outra (login, pagamento) espera a resposta.
pub const OPENER_RECENT: Duration = Duration::from_secs(10 * 60);
/// Quanto uma aba aberta em segundo plano tem para carregar.
pub const OPENING: Duration = Duration::from_secs(30);
/// De quanto em quanto tempo conferir com abas vivas em segundo plano.
pub const CHECK: Duration = Duration::from_secs(60);

/// Quanto uma aba faz questão de ficar acordada.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Keep {
    No,
    /// Só dorme se faltar memória.
    Soft,
    /// Dormir perderia algo da pessoa.
    Hard,
}

/// O que um processo de página está fazendo, visto do navegador.
#[derive(Default)]
pub struct Busy {
    typed: AtomicBool,
    uploads: AtomicUsize,
    socket_ms: AtomicU64,
}

/// Envio em curso; acaba ao sair de cena.
pub struct Upload(Arc<Busy>);

impl Drop for Upload {
    fn drop(&mut self) {
        self.0.uploads.fetch_sub(1, Ordering::Relaxed);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Busy {
    /// Há (ou não há mais) texto digitado que a página ainda não enviou.
    pub fn set_typed(&self, on: bool) {
        self.typed.store(on, Ordering::Relaxed);
    }

    pub fn note_socket(&self) {
        self.socket_ms.store(now_ms(), Ordering::Relaxed);
    }

    /// Um pedido que leva dados ao servidor começou.
    pub fn upload(self: &Arc<Self>) -> Upload {
        self.uploads.fetch_add(1, Ordering::Relaxed);
        Upload(self.clone())
    }

    pub fn keep(&self) -> Keep {
        self.keep_at(now_ms())
    }

    fn keep_at(&self, now: u64) -> Keep {
        let socket = self.socket_ms.load(Ordering::Relaxed);
        if self.typed.load(Ordering::Relaxed) || self.uploads.load(Ordering::Relaxed) > 0 {
            Keep::Hard
        } else if socket != 0 && now.saturating_sub(socket) < SOCKET_RECENT_MS {
            Keep::Soft
        } else {
            Keep::No
        }
    }
}

/// Uma aba viva em segundo plano.
#[derive(Clone, Copy, Debug)]
pub struct Tab {
    pub idle: Duration,
    /// Relógio de uso: desempata abas abertas juntas (menor, mais antiga).
    pub seen: u64,
    pub mem: u64,
    pub keep: Keep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub tabs: usize,
    pub mb: usize,
}

/// Tetos para um computador com `ram` bytes: 1/8 da memória (de 1 a 4 GB) e
/// de 4 a 16 abas vivas em segundo plano.
pub fn auto_limits(ram: Option<u64>) -> Limits {
    // Sem saber, vale um computador de 8 GB.
    let gb = ram.map_or(8, |b| {
        ((b as f64 / (1u64 << 30) as f64).round() as usize).max(1)
    });
    Limits {
        tabs: (gb / 2 + 2).clamp(4, 16),
        mb: (gb * 1024 / 8).clamp(1024, 4096),
    }
}

/// A próxima aba a dormir, se alguma deve. `total` é a memória de tudo.
pub fn victim(bg: &[Tab], total: u64, lim: Limits) -> Option<usize> {
    let short = total > lim.mb as u64 * 1024 * 1024;
    let crowded = bg.len() > lim.tabs;
    let worst = |keep: Keep| {
        bg.iter()
            .enumerate()
            .filter(|(_, t)| t.keep == keep)
            .max_by(|(_, a), (_, b)| {
                weight(a)
                    .total_cmp(&weight(b))
                    .then_with(|| b.seen.cmp(&a.seen))
            })
            .map(|(i, _)| i)
    };
    if short || crowded {
        return worst(Keep::No).or_else(|| worst(Keep::Soft).filter(|_| short));
    }
    bg.iter().position(|t| t.keep == Keep::No && t.idle >= IDLE)
}

/// Tempo parada vezes memória: entre duas igualmente esquecidas, dorme a
/// que devolve mais.
fn weight(t: &Tab) -> f64 {
    let mb = t.mem as f64 / (1024.0 * 1024.0);
    (t.idle.as_secs() as f64 + 1.0) * (mb + 32.0)
}

/// O site de `url` está na lista de "nunca adormecer"?
pub fn never(list: &[String], url: &str) -> bool {
    let host = site_of(url);
    !host.is_empty()
        && list.iter().any(|s| {
            let s = s.trim_start_matches("www.");
            host.eq_ignore_ascii_case(s)
                || host.len().checked_sub(s.len() + 1).is_some_and(|i| {
                    host.is_char_boundary(i) && {
                        let (_, tail) = host.split_at(i);
                        tail.strip_prefix('.')
                            .is_some_and(|t| t.eq_ignore_ascii_case(s))
                    }
                })
        })
}

/// O nome que entra na lista para o site de `url` (vazio: não é da web).
pub fn site_of(url: &str) -> &str {
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return "";
    }
    let host = rush_core::display_host(url);
    let host = match host.rsplit_once(':') {
        Some((h, port)) if port.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => host,
    };
    host.trim_start_matches("www.")
}

/// Quando conferir de novo: só com abas vivas em segundo plano.
pub fn next_check(now: Instant, live: usize) -> Option<Instant> {
    (live > 0).then(|| now + CHECK)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;
    const LIM: Limits = Limits { tabs: 3, mb: 512 };

    fn tab(idle: u64, seen: u64, mb: u64, keep: Keep) -> Tab {
        Tab {
            idle: Duration::from_secs(idle),
            seen,
            mem: mb * MB,
            keep,
        }
    }

    #[test]
    fn within_the_limits_everyone_stays_awake() {
        let bg = [tab(60, 1, 20, Keep::No), tab(30, 2, 20, Keep::No)];
        assert_eq!(victim(&bg, 100 * MB, LIM), None);
        assert_eq!(victim(&[], 9000 * MB, LIM), None);
    }

    #[test]
    fn the_oldest_goes_first_and_memory_weighs_in() {
        let bg = [
            tab(100, 3, 20, Keep::No),
            tab(900, 1, 20, Keep::No),
            tab(10, 4, 20, Keep::No),
            tab(300, 2, 20, Keep::No),
        ];
        assert_eq!(victim(&bg, 100 * MB, LIM), Some(1));
        // Igualmente paradas: a mais pesada.
        let bg = [tab(300, 1, 40, Keep::No), tab(290, 2, 400, Keep::No)];
        assert_eq!(victim(&bg, 600 * MB, LIM), Some(1));
        // Abertas juntas, com o mesmo peso: a primeira.
        let bg = [tab(0, 7, 20, Keep::No), tab(0, 6, 20, Keep::No)];
        assert_eq!(victim(&bg, 600 * MB, LIM), Some(1));
    }

    #[test]
    fn what_would_be_lost_never_sleeps() {
        let music = tab(5000, 1, 300, Keep::Hard);
        let bg = [
            music,
            tab(5, 2, 20, Keep::No),
            tab(4, 3, 20, Keep::No),
            tab(3, 4, 20, Keep::No),
        ];
        assert_eq!(victim(&bg, 100 * MB, LIM), Some(1));
        let only = [music, music, music, music, music];
        assert_eq!(victim(&only, 9000 * MB, LIM), None);
    }

    #[test]
    fn soft_reasons_give_way_only_when_memory_runs_out() {
        let bg = [tab(500, 1, 50, Keep::Soft); 5];
        assert_eq!(victim(&bg, 100 * MB, LIM), None);
        assert!(victim(&bg, 600 * MB, LIM).is_some());
    }

    #[test]
    fn a_forgotten_tab_sleeps_even_with_room() {
        let old = IDLE.as_secs() + 1;
        let bg = [tab(20, 1, 20, Keep::No), tab(old, 2, 20, Keep::No)];
        assert_eq!(victim(&bg, 100 * MB, LIM), Some(1));
        assert_eq!(victim(&[tab(old, 1, 20, Keep::Soft)], 100 * MB, LIM), None);
    }

    #[test]
    fn limits_follow_the_computer() {
        let l = |gb: u64| auto_limits(Some(gb << 30));
        assert_eq!(l(4), Limits { tabs: 4, mb: 1024 });
        assert_eq!(l(8), Limits { tabs: 6, mb: 1024 });
        assert_eq!(l(16), Limits { tabs: 10, mb: 2048 });
        assert_eq!(l(64), Limits { tabs: 16, mb: 4096 });
        // O Windows desconta a memória reservada (15,8 de 16 GB).
        assert_eq!(auto_limits(Some(16_900_000_000)), l(16));
        assert_eq!(auto_limits(None), l(8));
    }

    #[test]
    fn busy_page_says_why() {
        let b = Arc::new(Busy::default());
        assert_eq!(b.keep(), Keep::No);
        b.note_socket();
        assert_eq!(b.keep(), Keep::Soft);
        assert_eq!(b.keep_at(now_ms() + SOCKET_RECENT_MS + 5), Keep::No);
        let up = b.upload();
        assert_eq!(b.keep(), Keep::Hard);
        drop(up);
        assert_eq!(b.keep(), Keep::Soft);
        b.set_typed(true);
        assert_eq!(b.keep(), Keep::Hard);
    }

    #[test]
    fn never_sleep_list_covers_subdomains_only() {
        let list = vec!["musica.test".to_string()];
        assert!(never(&list, "https://musica.test/album"));
        assert!(never(&list, "https://www.musica.test/"));
        assert!(never(&list, "https://ouvir.musica.test:8443/"));
        assert!(!never(&list, "https://outramusica.test/"));
        assert!(!never(&list, "https://musica.test.mal.test/"));
        assert!(!never(&list, "about:home"));
        assert_eq!(site_of("http://127.0.0.1:8080/x"), "127.0.0.1");
    }
}
