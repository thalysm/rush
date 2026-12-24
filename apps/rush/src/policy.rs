//! Regras de conteúdo que as configurações ligam no processo do navegador:
//! imagens desligadas, bloqueio de reprodução automática e de pop-ups (pela
//! ativação do usuário em cada processo de página) e o modo só HTTPS.
//!
//! As threads de rede e as leitoras dos renderers consultam daqui; o `App`
//! atualiza quando as configurações mudam e anota as ativações (cliques e
//! teclas na página).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rush_engine::{Destination, Request};

static IMAGES_OFF: AtomicBool = AtomicBool::new(false);
static AUTOPLAY_BLOCKED: AtomicBool = AtomicBool::new(false);

/// Janela da ativação "transitória" (pop-ups), como a do Chrome.
pub const TRANSIENT: Duration = Duration::from_secs(5);

struct Activation {
    /// Último gesto do usuário em cada processo de página (`Host::id`).
    last: HashMap<u64, Instant>,
}

fn activation() -> &'static Mutex<Activation> {
    static A: std::sync::OnceLock<Mutex<Activation>> = std::sync::OnceLock::new();
    A.get_or_init(|| {
        Mutex::new(Activation {
            last: HashMap::new(),
        })
    })
}

pub fn set_images(on: bool) {
    IMAGES_OFF.store(!on, Ordering::Relaxed);
}

pub fn set_autoplay_blocked(blocked: bool) {
    AUTOPLAY_BLOCKED.store(blocked, Ordering::Relaxed);
}

/// Filtro de conteúdo sobre um pedido já policiado: imagens desligadas não
/// saem para a rede.
pub fn content_filter(req: Request) -> Result<Request, String> {
    if IMAGES_OFF.load(Ordering::Relaxed) && req.destination == Destination::Image {
        return Err("imagens desligadas nas configurações".into());
    }
    Ok(req)
}

/// Gesto do usuário (clique, tecla) na página do processo `host`.
pub fn note_activation(host: u64) {
    if let Ok(mut a) = activation().lock() {
        a.last.insert(host, Instant::now());
    }
}

/// Quando foi o último gesto naquele processo.
pub fn last_activation(host: u64) -> Option<Instant> {
    activation().lock().ok()?.last.get(&host).copied()
}

/// Documento novo no processo: a ativação "pegajosa" recomeça.
pub fn clear_activation(host: u64) {
    if let Ok(mut a) = activation().lock() {
        a.last.remove(&host);
    }
}

/// Quando foi o último gesto da pessoa no processo.
pub fn last_gesture(host: u64) -> Option<Instant> {
    activation().lock().ok()?.last.get(&host).copied()
}

/// Houve gesto do usuário no processo dentro de `within` (`None`: desde
/// que o documento abriu).
pub fn activated(host: u64, within: Option<Duration>) -> bool {
    activation().lock().is_ok_and(|a| {
        a.last
            .get(&host)
            .is_some_and(|t| within.map_or(true, |w| t.elapsed() <= w))
    })
}

/// Mídia de um processo (lado do navegador): quais estão mudas.
#[derive(Default)]
pub struct AutoplayGate {
    muted: HashSet<u32>,
}

impl AutoplayGate {
    /// Decide sobre um comando de mídia: com o bloqueio ligado, `Play` de
    /// mídia com som sem gesto do usuário vira `Pause` (o elemento fica
    /// pausado, como no Chrome). Mídia muda toca.
    pub fn filter(
        &mut self,
        host: u64,
        media: u32,
        cmd: rush_ipc::MediaCommandKind,
    ) -> rush_ipc::MediaCommandKind {
        use rush_ipc::MediaCommandKind as K;
        match cmd {
            K::SetVolume { volume, muted } => {
                if muted || volume <= 0.0 {
                    self.muted.insert(media);
                } else {
                    self.muted.remove(&media);
                }
                K::SetVolume { volume, muted }
            }
            K::Dispose => {
                self.muted.remove(&media);
                K::Dispose
            }
            K::Play
                if AUTOPLAY_BLOCKED.load(Ordering::Relaxed)
                    && !self.muted.contains(&media)
                    && !activated(host, None) =>
            {
                K::Pause
            }
            other => other,
        }
    }
}

// ------------------------------------------------------- modo só HTTPS

/// Sites (host) liberados para HTTP nesta sessão pelo aviso.
fn http_allowed() -> &'static Mutex<HashSet<String>> {
    static S: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let auth = &rest[..end];
    let host = auth.rsplit_once('@').map_or(auth, |p| p.1);
    Some(host.to_ascii_lowercase())
}

/// Libera HTTP para o site de `url` até o navegador fechar.
pub fn allow_http(url: &str) {
    if let (Some(h), Ok(mut s)) = (host_of(url), http_allowed().lock()) {
        s.insert(h);
    }
}

/// Endereço local, onde HTTPS raramente existe (e não sai da máquina).
fn local_host(h: &str) -> bool {
    let name = h.rsplit_once(':').map_or(h, |p| {
        if p.1.bytes().all(|b| b.is_ascii_digit()) {
            p.0
        } else {
            h
        }
    });
    matches!(name, "localhost" | "127.0.0.1" | "[::1]")
        || name.ends_with(".localhost")
        || name.starts_with("127.")
}

/// `url` é de um endereço local?
pub fn is_local(url: &str) -> bool {
    host_of(url).is_some_and(|h| local_host(&h))
}

/// Com o modo só HTTPS: `http://x` vira `https://x` (exceto endereços
/// locais e sites liberados). `None` se não muda.
pub fn upgrade(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let h = host_of(url)?;
    if local_host(&h) || http_allowed().lock().is_ok_and(|s| s.contains(&h)) {
        return None;
    }
    Some(format!("https://{rest}"))
}

/// Página de aviso para o HTTPS que falhou de `http_url`.
pub fn https_warning_url(http_url: &str) -> String {
    format!(
        "{}?u={}",
        crate::privileged::HTTPS_ONLY,
        rush_core::percent_encode(http_url)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_ipc::MediaCommandKind as K;

    #[test]
    fn https_upgrade_skips_local_and_allowed_hosts() {
        assert_eq!(
            upgrade("http://exemplo.com/a?b").as_deref(),
            Some("https://exemplo.com/a?b")
        );
        assert_eq!(upgrade("https://exemplo.com/"), None);
        assert_eq!(upgrade("http://localhost:8080/"), None);
        assert_eq!(upgrade("http://127.0.0.1/"), None);
        allow_http("http://liberado.test/x");
        assert_eq!(upgrade("http://liberado.test/y"), None);
        assert!(https_warning_url("http://a.b/?c=d").starts_with("about:https-only?u=http%3A"));
    }

    #[test]
    fn autoplay_gate_needs_gesture_unless_muted() {
        set_autoplay_blocked(true);
        let host = 0xA0_70;
        let mut g = AutoplayGate::default();
        assert_eq!(g.filter(host, 1, K::Play), K::Pause);
        g.filter(
            host,
            2,
            K::SetVolume {
                volume: 1.0,
                muted: true,
            },
        );
        assert_eq!(g.filter(host, 2, K::Play), K::Play, "muda toca sozinha");
        note_activation(host);
        assert_eq!(g.filter(host, 1, K::Play), K::Play);
        clear_activation(host);
        assert_eq!(g.filter(host, 1, K::Play), K::Pause);
        set_autoplay_blocked(false);
        assert_eq!(g.filter(host, 1, K::Play), K::Play);
    }

    #[test]
    fn images_can_be_refused() {
        let img = Request::subresource("https://a.com/x.png", Destination::Image, None);
        let js = Request::subresource("https://a.com/x.js", Destination::Script, None);
        set_images(false);
        let refused = content_filter(img.clone()).is_err();
        let script_ok = content_filter(js).is_ok();
        set_images(true);
        assert!(refused && script_ok);
        assert!(content_filter(img).is_ok());
    }
}
