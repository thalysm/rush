//! O cofre do perfil no processo do navegador: quem o abre, quem confirma
//! a identidade da pessoa e por quanto tempo uma senha copiada fica na área
//! de transferência. O formato e a cifra estão em `rush-vault`; o modelo de
//! ameaça, na ADR 0017.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use rush_sys::secret::Verdict;
use rush_vault::{Secret, Vault};

pub mod page;

const FILE: &str = "cofre.bin";
/// Uma confirmação do Windows vale por este tempo, só para a página que a
/// pediu.
const VALID_FOR: Duration = Duration::from_secs(60);
/// Uma senha copiada sai da área de transferência depois disto.
pub const CLIPBOARD_FOR: Duration = Duration::from_secs(45);

/// Uma sessão privada lê o cofre do perfil e não grava nada.
fn open() -> Vault {
    if crate::profile::is_private() {
        Vault::open(crate::profile::real_dir().map(|d| d.join(FILE)), true)
    } else {
        Vault::open(crate::internal::profile_dir().map(|d| d.join(FILE)), false)
    }
}

pub fn lock() -> MutexGuard<'static, Vault> {
    static VAULT: OnceLock<Mutex<Vault>> = OnceLock::new();
    VAULT
        .get_or_init(|| Mutex::new(open()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Uma sessão privada é outro processo: relê o que as janelas normais
/// gravaram desde a última vez.
pub fn refresh() {
    if crate::profile::is_private() {
        *lock() = open();
    }
}

/// Origem do endereço que a pessoa digitou ou que veio num CSV, com o host
/// em ASCII como o da trava (`https://ação.com.br`).
pub fn origin_of(url: &str) -> Option<String> {
    let url = url.trim();
    let url = if url.contains("://") {
        url.to_string()
    } else {
        format!("https://{url}")
    };
    rush_vault::origin_of(&rush_net::resolve_url(&url, &url)?)
}

// ------------------------------------------------------------------ sistema

/// O que sai do navegador: a confirmação do Windows, a área de
/// transferência e os diálogos de arquivo. Os testes trocam por outro.
pub trait System: Sync {
    fn verify(&self, why: &str) -> Verdict;
    fn copy(&self, secret: &Secret) -> Result<(), String>;
    fn pick_csv(&self) -> Option<PathBuf>;
    fn save_csv(&self) -> Option<PathBuf>;
}

/// Janela que abre o pedido do Windows por cima dela.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

pub fn note_window(hwnd: isize) {
    WINDOW.store(hwnd, Ordering::Relaxed);
}

#[cfg_attr(feature = "ui-teste", allow(dead_code))]
pub struct Windows;

impl System for Windows {
    fn verify(&self, why: &str) -> Verdict {
        rush_sys::secret::verify_user(WINDOW.load(Ordering::Relaxed), why)
    }

    fn copy(&self, secret: &Secret) -> Result<(), String> {
        rush_sys::secret::clipboard_set(secret.reveal())?;
        let seq = {
            let mut c = copied().lock().unwrap_or_else(|e| e.into_inner());
            c.0 += 1;
            c.1 = Some(secret.clone());
            c.0
        };
        let _ = std::thread::Builder::new()
            .name("rush-senha-copiada".into())
            .spawn(move || {
                std::thread::sleep(CLIPBOARD_FOR);
                forget_copied(Some(seq));
            });
        Ok(())
    }

    fn pick_csv(&self) -> Option<PathBuf> {
        rush_sys::open_file_dialog(".csv", false).into_iter().next()
    }

    fn save_csv(&self) -> Option<PathBuf> {
        rush_sys::save_file_dialog_filtered("senhas.csv", &[("Planilha CSV (*.csv)", "*.csv")])
    }
}

/// Quantas cópias já houve e a senha da última.
fn copied() -> &'static Mutex<(u64, Option<Secret>)> {
    static COPIED: Mutex<(u64, Option<Secret>)> = Mutex::new((0, None));
    &COPIED
}

/// Tira a senha copiada da área de transferência, se ela ainda está lá.
/// `seq`: só se nenhuma outra foi copiada depois.
fn forget_copied(seq: Option<u64>) {
    let mut c = copied().lock().unwrap_or_else(|e| e.into_inner());
    if seq.is_some_and(|s| s != c.0) {
        return;
    }
    if let Some(s) = c.1.take() {
        rush_sys::secret::clipboard_clear_if(s.reveal());
    }
}

/// Fechando o navegador: a senha copiada não fica para trás.
pub fn on_exit() {
    forget_copied(None);
}

/// Com `--features ui-teste` (nunca na versão distribuída), a janela pode
/// ser conferida sem abrir o Windows Hello nem mexer na área de
/// transferência de quem usa a máquina.
#[cfg(feature = "ui-teste")]
mod fake {
    use super::*;

    pub struct Fake;

    impl System for Fake {
        fn verify(&self, why: &str) -> Verdict {
            eprintln!("ui-teste: confirmação pedida para {why}");
            match std::env::var("RUSH_TESTE_IDENTIDADE").as_deref() {
                Ok("sim") => Verdict::Verified,
                _ => Verdict::Refused,
            }
        }
        fn copy(&self, _: &Secret) -> Result<(), String> {
            Ok(())
        }
        fn pick_csv(&self) -> Option<PathBuf> {
            std::env::var_os("RUSH_TESTE_CSV").map(Into::into)
        }
        fn save_csv(&self) -> Option<PathBuf> {
            std::env::var_os("RUSH_TESTE_CSV_SAIDA").map(Into::into)
        }
    }
}

pub fn system() -> &'static dyn System {
    #[cfg(feature = "ui-teste")]
    return &fake::Fake;
    #[cfg(not(feature = "ui-teste"))]
    &Windows
}

// ------------------------------------------------------------- confirmações

/// Quem já confirmou a identidade, por processo de página.
#[derive(Default)]
pub struct Gate {
    until: HashMap<u64, Instant>,
}

impl Gate {
    fn open(&mut self, who: u64) -> bool {
        let now = Instant::now();
        self.until.retain(|_, t| *t > now);
        self.until.contains_key(&who)
    }

    /// O próximo pedido de `who` pergunta de novo.
    fn close(&mut self, who: u64) {
        self.until.remove(&who);
    }
}

pub fn gate() -> &'static Mutex<Gate> {
    static GATE: OnceLock<Mutex<Gate>> = OnceLock::new();
    GATE.get_or_init(Default::default)
}

/// Só segue se a pessoa confirmou agora ou há pouco. Pode esperar por ela:
/// nunca na thread da janela.
fn confirm(sys: &dyn System, gate: &Mutex<Gate>, who: u64, why: &str) -> Result<(), String> {
    let open = |g: &Mutex<Gate>| g.lock().unwrap_or_else(|e| e.into_inner()).open(who);
    if open(gate) {
        return Ok(());
    }
    match sys.verify(why) {
        Verdict::Verified => {
            let mut g = gate.lock().unwrap_or_else(|e| e.into_inner());
            g.until.insert(who, Instant::now() + VALID_FOR);
            Ok(())
        }
        Verdict::Refused => Err("não confirmado".into()),
        Verdict::Unavailable(e) => Err(format!("o Windows não conseguiu confirmar: {e}")),
    }
}
