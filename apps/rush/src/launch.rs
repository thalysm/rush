//! Abrir o Rush: linha de comando, pedidos a uma instância já aberta e
//! pedidos que chegam dela.
//!
//! ```text
//! rush [url|arquivo|busca]…        abre (na instância aberta, se houver)
//! rush --new-window [url…]         numa janela nova
//! rush --private [url…]            numa janela privada
//! rush --open-url <url|arquivo>    como o Windows chama o navegador: um
//!                                  argumento só, não confiável
//! ```
//!
//! Uma instância por perfil (o canal é [`rush_sys::instance`]). O que chega
//! pelo canal ou por `--open-url` passa por [`external_url`]: só `http`,
//! `https`, `file` e `about` abrem, e nada disso vira opção do programa.

use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Mutex;
use std::time::Duration;

use rush_sys::instance;
use winit::event_loop::EventLoopProxy;

use crate::app::UserEvent;
use crate::json::Json;
use crate::profile;

/// Endereços por pedido, no máximo.
const MAX_URLS: usize = 100;
const MAX_URL: usize = 32 * 1024;
/// Quanto esperar a instância aberta confirmar que atendeu.
const REPLY_TIMEOUT: Duration = Duration::from_secs(6);

/// Um pedido de abertura.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub urls: Vec<String>,
    pub new_window: bool,
    pub private: bool,
}

impl Launch {
    /// Lê a linha de comando (sem o nome do programa).
    pub fn from_args(args: &[String]) -> Launch {
        let mut l = Launch::default();
        // Chamado pelo Windows: o que vier depois do endereço não é nosso
        // (um link com aspas poderia tentar acrescentar opções).
        if args.first().map(String::as_str) == Some("--open-url") {
            l.urls
                .extend(args.get(1).and_then(|a| external_url(a)));
            return l;
        }
        for a in args {
            match a.as_str() {
                "--private" => l.private = true,
                "--new-window" => l.new_window = true,
                _ if a.starts_with("--") => {}
                _ => l.urls.extend(typed_url(a)),
            }
        }
        l.urls.truncate(MAX_URLS);
        l
    }

    /// A primeira opção que ninguém conhece: melhor avisar do que abrir o
    /// perfil da pessoa por causa de um erro de digitação.
    pub fn unknown_flag(args: &[String]) -> Option<&str> {
        const KNOWN: [&str; 6] = [
            "--private",
            "--new-window",
            "--js",
            "--isolated",
            "--single-process",
            "--open-url",
        ];
        if args.first().map(String::as_str) == Some("--open-url") {
            return None;
        }
        args.iter()
            .map(String::as_str)
            .find(|a| {
                matches!(*a, "-h" | "-?" | "-V") || a.starts_with("--") && !KNOWN.contains(a)
            })
    }

    fn to_json(&self) -> String {
        Json::obj()
            .with("v", 1.0)
            .with(
                "urls",
                Json::Arr(self.urls.iter().map(Json::str).collect()),
            )
            .with("new_window", self.new_window)
            .to_compact()
    }

    /// O que chegou pelo canal: outro processo do mesmo usuário, mas não
    /// necessariamente o Rush.
    fn from_message(b: &[u8]) -> Option<Launch> {
        let j = Json::parse(std::str::from_utf8(b).ok()?).ok()?;
        if j.u64("v")? != 1 {
            return None;
        }
        Some(Launch {
            urls: j
                .arr("urls")
                .iter()
                .take(MAX_URLS)
                .filter_map(|u| external_url(u.as_str()?))
                .collect(),
            new_window: j.bool("new_window").unwrap_or(false),
            private: false,
        })
    }

    fn to_args(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.private {
            v.push("--private".to_string());
        }
        if self.new_window {
            v.push("--new-window".to_string());
        }
        v.extend(self.urls.iter().cloned());
        v
    }
}

/// Endereço vindo de fora (outro programa): só o que uma pessoa abriria.
pub fn external_url(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() || s.len() > MAX_URL || s.chars().any(char::is_control) {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let ok = ["http://", "https://", "file://", "about:"]
        .iter()
        .any(|p| lower.starts_with(p));
    if ok {
        return Some(s.to_string());
    }
    file_url(s)
}

/// Argumento digitado pela pessoa: endereço, arquivo ou busca.
fn typed_url(s: &str) -> Option<String> {
    if s.trim().is_empty() {
        return None;
    }
    Some(external_url(s).unwrap_or_else(|| rush_core::resolve_input(s)))
}

/// Um arquivo que existe → `file:///…`.
pub fn file_url(path: &str) -> Option<String> {
    let p = std::path::Path::new(path);
    if !p.is_file() {
        return None;
    }
    let abs = std::path::absolute(p).ok()?;
    let s = abs.to_string_lossy().replace('\\', "/");
    // `//servidor/pasta` já traz as barras; `C:/…` e `/home/…`, não.
    let (head, rest) = if s.starts_with("//") {
        ("file:", s.as_str())
    } else {
        ("file:///", s.trim_start_matches('/'))
    };
    let mut out = String::from(head);
    for b in rest.bytes() {
        match b {
            b' ' | b'%' | b'#' | b'?' | b'"' | b'<' | b'>' => out.push_str(&format!("%{b:02X}")),
            b if b.is_ascii() => out.push(b as char),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    Some(out)
}

// ------------------------------------------------------- recebendo pedidos

/// Pedidos que chegam antes de a janela existir esperam aqui.
enum Inbox {
    Waiting(Vec<Launch>),
    Ready(EventLoopProxy<UserEvent>),
}

static INBOX: Mutex<Inbox> = Mutex::new(Inbox::Waiting(Vec::new()));

/// A janela está pronta para receber: entrega o que esperava.
pub fn connect(proxy: EventLoopProxy<UserEvent>) {
    let Ok(mut i) = INBOX.lock() else { return };
    if let Inbox::Waiting(v) = &mut *i {
        for l in v.drain(..) {
            let _ = proxy.send_event(UserEvent::Remote(l, None));
        }
    }
    *i = Inbox::Ready(proxy);
}

/// Avisa quem mandou que o pedido foi atendido.
pub type Ack = Option<SyncSender<()>>;

fn on_message(b: Vec<u8>) -> bool {
    let Some(l) = Launch::from_message(&b) else {
        return true;
    };
    let rx = {
        let Ok(mut i) = INBOX.lock() else {
            return false;
        };
        match &mut *i {
            Inbox::Waiting(v) => {
                v.push(l);
                return true;
            }
            Inbox::Ready(p) => {
                let (tx, rx) = sync_channel(1);
                if p.send_event(UserEvent::Remote(l, Some(tx))).is_err() {
                    return false;
                }
                rx
            }
        }
    };
    // Só confirma o que a janela atendeu: se ela travou, quem mandou avisa
    // a pessoa em vez de sumir.
    rx.recv_timeout(REPLY_TIMEOUT).is_ok()
}

/// O que fazer depois de [`claim_or_forward`].
pub enum Next {
    /// Seguir e abrir a janela.
    Run,
    /// Outra instância atendeu.
    Done,
    /// Há outra, mas ela não responde.
    Stuck,
}

/// Toma o lugar de instância do perfil ou passa o pedido à que já o tem.
pub fn claim_or_forward(l: &Launch) -> Next {
    let Some(name) = profile::channel(l.private) else {
        return Next::Run;
    };
    // Duas voltas: a instância pode estar justamente fechando.
    for _ in 0..20 {
        match instance::claim(&name, Box::new(on_message)) {
            Ok(instance::Claim::First) => return Next::Run,
            Ok(instance::Claim::Taken) => {}
            Err(e) => {
                crate::fatal(&format!("rush: instância única indisponível: {e}"));
                return Next::Run;
            }
        }
        match instance::send(&name, l.to_json().as_bytes(), REPLY_TIMEOUT) {
            Ok(()) => return Next::Done,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => {
                eprintln!("rush: {e}");
                return Next::Stuck;
            }
        }
    }
    Next::Stuck
}

/// Passa o pedido ao processo do outro tipo (privado ↔ normal), abrindo-o
/// se preciso. Fora da thread da janela: o outro pode demorar a responder.
fn hand_over(l: Launch) {
    std::thread::spawn(move || {
        if let Some(name) = profile::channel(l.private) {
            if instance::send(&name, l.to_json().as_bytes(), REPLY_TIMEOUT).is_ok() {
                return;
            }
        }
        // Sem ninguém no canal: um processo novo (que confere o canal de
        // novo ao abrir).
        let r = std::env::current_exe()
            .and_then(|exe| std::process::Command::new(exe).args(l.to_args()).spawn());
        if let Err(e) = r {
            crate::fatal(&format!("rush: não foi possível abrir a janela: {e}"));
        }
    });
}

/// Do navegador normal: uma janela privada.
pub fn open_private(urls: Vec<String>) {
    hand_over(Launch {
        urls,
        new_window: true,
        private: true,
    });
}

/// Da janela privada: algo no navegador normal.
pub fn open_normal(l: Launch) {
    hand_over(Launch {
        private: false,
        ..l
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Launch {
        Launch::from_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn unknown_flags_are_caught() {
        let f = |v: &[&str]| {
            let v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
            Launch::unknown_flag(&v).map(String::from)
        };
        assert_eq!(f(&["--help"]).as_deref(), Some("--help"));
        assert_eq!(f(&["--private", "--novo", "x"]).as_deref(), Some("--novo"));
        assert_eq!(f(&["--private", "--new-window", "a.test", "-busca"]), None);
        // O que o Windows passa é endereço, mesmo que pareça opção.
        assert_eq!(f(&["--open-url", "--help"]), None);
    }

    #[test]
    fn command_line() {
        let l = args(&["--private", "exemplo.com", "https://a.test/?q=1"]);
        assert!(l.private && !l.new_window);
        assert_eq!(l.urls, ["https://exemplo.com", "https://a.test/?q=1"]);
        assert!(args(&["--new-window"]).new_window);
        assert_eq!(args(&["--isolated", ""]), Launch::default());
    }

    #[test]
    fn link_from_windows_is_one_untrusted_address() {
        let l = args(&["--open-url", "https://a.test/", "--private", "b.test"]);
        assert_eq!(l.urls, ["https://a.test/"]);
        assert!(!l.private);
        for bad in [
            "javascript:alert(1)",
            "data:text/html,x",
            "view-source:https://a.test",
            "--private",
            "vbscript:x",
            "ms-settings:privacy",
            "busca qualquer",
            "https://a.test/\nX",
            "",
        ] {
            assert!(args(&["--open-url", bad]).urls.is_empty(), "{bad:?}");
        }
        assert_eq!(args(&["--open-url", "HTTPS://A.test/"]).urls.len(), 1);
    }

    #[test]
    fn message_roundtrip_filters_addresses() {
        let l = Launch {
            urls: vec!["https://a.test/ç".into(), "javascript:1".into()],
            new_window: true,
            private: true,
        };
        let r = Launch::from_message(l.to_json().as_bytes()).unwrap();
        assert_eq!(r.urls, ["https://a.test/ç"]);
        assert!(r.new_window);
        for bad in ["", "{}", "[1]", r#"{"v":2,"urls":["https://a.test"]}"#] {
            assert_eq!(Launch::from_message(bad.as_bytes()), None, "{bad}");
        }
        let many = format!(
            r#"{{"v":1,"urls":[{}]}}"#,
            vec![r#""https://a.test""#; 500].join(",")
        );
        assert_eq!(
            Launch::from_message(many.as_bytes()).unwrap().urls.len(),
            MAX_URLS
        );
    }

    #[test]
    fn local_file_becomes_a_url() {
        let dir = std::env::temp_dir().join(format!("rush launch {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("página #1.html");
        std::fs::write(&f, "x").unwrap();
        let u = external_url(&f.to_string_lossy()).unwrap();
        assert!(u.starts_with("file:///"), "{u}");
        assert!(u.ends_with("p%C3%A1gina%20%231.html"), "{u}");
        assert_eq!(file_url(&dir.join("nada.html").to_string_lossy()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
