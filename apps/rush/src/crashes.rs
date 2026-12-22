//! Falhas: o registro em `<perfil>/crashes` e a marca que conta se o
//! navegador fechou direito da última vez.
//!
//! Tudo fica no computador — nada é enviado — e uma sessão privada não
//! grava nada. O registro de uma página diz o site, nunca o endereço
//! inteiro.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Registros guardados; os mais antigos saem.
const KEEP: usize = 30;

fn dir() -> Option<PathBuf> {
    crate::internal::profile_dir().map(|d| d.join("crashes"))
}

/// Guarda uma falha (`kind`: `navegador`, `pagina`, `erro`).
pub fn record(kind: &str, text: &str) {
    if let Some(d) = dir() {
        let _ = record_in(&d, kind, text);
    }
}

fn record_in(d: &Path, kind: &str, text: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(d)?;
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_millis());
    let head = format!(
        "Rush {} ({} {})\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    // O número do processo separa duas falhas no mesmo milissegundo.
    let name = format!("{ms}-{}-{kind}.txt", std::process::id());
    std::fs::write(d.join(name), head + text)?;
    let mut all: Vec<PathBuf> = std::fs::read_dir(d)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "txt"))
        .collect();
    // O nome começa pela hora: a ordem do nome é a do tempo.
    all.sort();
    for old in all.iter().take(all.len().saturating_sub(KEEP)) {
        let _ = std::fs::remove_file(old);
    }
    Ok(())
}

/// Panics (de qualquer thread) vão para o registro, com a pilha: em release
/// não há console.
pub fn install_panic_log() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        record(
            "navegador",
            &format!(
                "thread '{}': {info}\n{}\n",
                thread.name().unwrap_or("?"),
                std::backtrace::Backtrace::force_capture()
            ),
        );
        default(info);
    }));
}

/// `<perfil>/running`: existe enquanto o navegador está aberto. Se ainda
/// está lá na partida, o anterior caiu ou foi encerrado à força.
pub struct Running {
    path: Option<PathBuf>,
    /// Quedas seguidas antes desta partida.
    pub crashes: u32,
    since: std::time::Instant,
}

/// A marca desta execução, para `session_ended`.
static MARKER: Mutex<Option<PathBuf>> = Mutex::new(None);

/// O Windows está desligando: foi uma saída normal, embora sem passar pelo
/// fim do navegador (a sessão já está no disco).
pub fn session_ended() {
    if let Some(p) = MARKER.lock().ok().and_then(|mut m| m.take()) {
        let _ = std::fs::remove_file(p);
    }
}

/// Aberto há este tempo, a partida deu certo: a conta de quedas zera.
const STABLE: std::time::Duration = std::time::Duration::from_secs(60);

impl Running {
    /// Chamar uma vez, já como dono do perfil (`launch::claim_or_forward`).
    pub fn start() -> Running {
        let r = Running::start_in(crate::internal::profile_dir());
        if let Ok(mut m) = MARKER.lock() {
            m.clone_from(&r.path);
        }
        r
    }

    fn start_in(profile: Option<PathBuf>) -> Running {
        let path = profile.map(|d| d.join("running"));
        let crashes = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map_or(0, |s| s.trim().parse::<u32>().unwrap_or(0).min(1000) + 1);
        let r = Running {
            path,
            crashes,
            since: std::time::Instant::now(),
        };
        r.write(crashes);
        r
    }

    fn write(&self, n: u32) {
        if let Some(p) = &self.path {
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::write(p, n.to_string());
        }
    }

    /// Chamado de vez em quando (a cada gravação da sessão).
    pub fn check_stable(&mut self) {
        if self.crashes > 0 && self.since.elapsed() > STABLE {
            self.crashes = 0;
            self.write(0);
        }
    }

    /// Saída normal.
    pub fn finish(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rush-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn keeps_only_the_latest_records() {
        let d = temp("falhas");
        std::fs::create_dir_all(&d).unwrap();
        for i in 0..KEEP + 5 {
            std::fs::write(d.join(format!("{:013}-1-pagina.txt", i)), "x").unwrap();
        }
        std::fs::write(d.join("nota.md"), "não é nosso").unwrap();
        record_in(&d, "pagina", "motivo\n").unwrap();
        let mut left: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left.len(), KEEP + 1);
        assert!(left.contains(&"nota.md".to_string()));
        let new = &left[KEEP - 1];
        let text = std::fs::read_to_string(d.join(new)).unwrap();
        assert!(
            text.starts_with("Rush ") && text.ends_with("motivo\n"),
            "{text}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn marker_counts_crashes_in_a_row() {
        let d = temp("marca");
        assert_eq!(Running::start_in(Some(d.clone())).crashes, 0);
        // Caiu duas vezes: a marca ficou.
        assert_eq!(Running::start_in(Some(d.clone())).crashes, 1);
        let mut r = Running::start_in(Some(d.clone()));
        assert_eq!(r.crashes, 2);
        r.finish();
        assert_eq!(Running::start_in(Some(d.clone())).crashes, 0);
        let _ = std::fs::remove_dir_all(&d);
        // Janela privada: nada no disco.
        assert_eq!(Running::start_in(None).crashes, 0);
    }
}
