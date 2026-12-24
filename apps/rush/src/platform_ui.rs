//! Serviços de plataforma que pertencem à janela (thread da interface):
//! notificações (toasts do sistema), área de transferência, Wake Lock,
//! Media Session (controles de mídia do sistema) e `storage.persist`, além
//! das respostas aos pedidos de permissão.
//!
//! Tudo passa pela política de [`crate::platform::decide`]: o renderer não
//! é confiável, então o navegador confere permissão, visibilidade e origem
//! (a do host, nunca a que a página diz) antes de agir.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rush_engine::ResourceLoader;
use rush_ipc::{PVal, PermissionKind, PermissionState, ToRenderer};

use crate::internal::AppLoader;
use crate::platform::{self, PermissionRequest, Sender};

/// Quem pediu (a aba e o renderer dela).
pub struct Caller {
    pub host: u64,
    /// A aba está na frente (visível).
    pub visible: bool,
    pub send: Sender,
}

struct Media {
    /// Janela a que os controles estão ligados.
    hwnd: isize,
    controls: Arc<Mutex<rush_sys::MediaControls>>,
    /// Host da aba dona dos controles (a última que tocou).
    owner: Arc<Mutex<Option<u64>>>,
    artwork_url: String,
    /// Arte já baixada para `artwork_url`.
    artwork: Arc<Mutex<Option<Vec<u8>>>>,
}

pub struct PlatformUi {
    loader: Arc<AppLoader>,
    /// (host, id da página) → id do toast.
    toasts: Arc<Mutex<HashMap<(u64, u32), u64>>>,
    /// Hosts segurando o Wake Lock de tela.
    wake: HashSet<u64>,
    /// Janela → host com vídeo protegido (PlayReady) tocando na frente.
    video_wake: HashMap<isize, u64>,
    media: Option<Media>,
    /// Traz a aba do host para a frente (clique numa notificação).
    focus: Arc<dyn Fn(u64) + Send + Sync>,
}

fn reply(c: &Caller, id: u32, result: Result<PVal, String>) {
    (c.send)(&ToRenderer::PlatformReply { id, result });
}

fn not_allowed(msg: &str) -> Result<PVal, String> {
    Err(format!("NotAllowedError: {msg}"))
}

impl PlatformUi {
    pub fn new(loader: Arc<AppLoader>, focus: Arc<dyn Fn(u64) + Send + Sync>) -> PlatformUi {
        PlatformUi {
            loader,
            toasts: Arc::new(Mutex::new(HashMap::new())),
            wake: HashSet::new(),
            video_wake: HashMap::new(),
            media: None,
            focus,
        }
    }

    fn origin(host: u64) -> String {
        platform::client(host).map_or_else(|| "null".into(), |c| c.origin)
    }

    /// `ToBrowser::RequestPermission`: o ponto único de permissão.
    pub fn permission(
        &mut self,
        c: &Caller,
        id: u32,
        kind: PermissionKind,
        prompt: bool,
        gesture: bool,
    ) {
        let send = c.send.clone();
        platform::decide(
            PermissionRequest {
                client: c.host,
                origin: Self::origin(c.host),
                kind,
                prompt,
                gesture,
                visible: c.visible,
            },
            Box::new(move |state| {
                send(&ToRenderer::PermissionResult { id, state });
            }),
        );
    }

    fn granted(c: &Caller, kind: PermissionKind) -> bool {
        platform::query_state(&Self::origin(c.host), kind, c.visible) == PermissionState::Granted
    }

    /// `ToBrowser::Platform` com método da janela.
    pub fn call(&mut self, c: &Caller, hwnd: Option<isize>, id: u32, method: &str, args: PVal) {
        match method {
            "notify.show" => {
                let r = self.notify(c, &args);
                reply(c, id, r);
            }
            "notify.close" => {
                let jid = args.at(0).as_num().unwrap_or(0.0) as u32;
                let t = self
                    .toasts
                    .lock()
                    .ok()
                    .and_then(|t| t.get(&(c.host, jid)).copied());
                if let Some(t) = t {
                    rush_sys::toast_close(t);
                }
                reply(c, id, Ok(PVal::Null));
            }
            "clipboard.write" => {
                let r = if !c.visible {
                    not_allowed("o documento não está em foco")
                } else if !Self::granted(c, PermissionKind::ClipboardWrite) {
                    not_allowed("escrita na área de transferência negada")
                } else {
                    rush_sys::clipboard_set(args.at(0).as_str().unwrap_or(""));
                    Ok(PVal::Null)
                };
                reply(c, id, r);
            }
            "clipboard.read" => {
                let r = if !c.visible {
                    not_allowed("o documento não está em foco")
                } else if !Self::granted(c, PermissionKind::ClipboardRead) {
                    not_allowed("leitura da área de transferência negada")
                } else {
                    Ok(rush_sys::clipboard_get().unwrap_or_default().into())
                };
                reply(c, id, r);
            }
            "wakelock.set" => {
                let on = args.at(0).as_bool().unwrap_or(false);
                let r = if on && !(c.visible && Self::granted(c, PermissionKind::ScreenWakeLock)) {
                    not_allowed("Wake Lock negado")
                } else {
                    self.set_wake(c.host, on);
                    Ok(PVal::Null)
                };
                reply(c, id, r);
            }
            "storage.persist" => {
                let gesture = args.at(0).as_bool().unwrap_or(false);
                let send = c.send.clone();
                let origin = Self::origin(c.host);
                if platform::service().is_persisted(&origin) {
                    return reply(c, id, Ok(true.into()));
                }
                platform::decide(
                    PermissionRequest {
                        client: c.host,
                        origin: origin.clone(),
                        kind: PermissionKind::PersistentStorage,
                        prompt: true,
                        gesture,
                        visible: c.visible,
                    },
                    Box::new(move |st| {
                        let ok = st == PermissionState::Granted;
                        if ok {
                            platform::service().set_persisted(&origin, true);
                        }
                        send(&ToRenderer::PlatformReply {
                            id,
                            result: Ok(ok.into()),
                        });
                    }),
                );
            }
            "media.session" => {
                self.media_session(c, hwnd, &args);
                reply(c, id, Ok(PVal::Null));
            }
            _ => reply(c, id, Err("NotSupportedError: método desconhecido".into())),
        }
    }

    // ------------------------------------------------------- notificações

    fn notify(&mut self, c: &Caller, a: &PVal) -> Result<PVal, String> {
        let origin = Self::origin(c.host);
        if platform::query_state(&origin, PermissionKind::Notifications, c.visible)
            != PermissionState::Granted
        {
            return not_allowed("notificações não permitidas para este site");
        }
        let jid = a.at(0).as_num().unwrap_or(0.0) as u32;
        let site = origin
            .split_once("://")
            .map_or(origin.as_str(), |(_, h)| h)
            .to_string();
        let spec = rush_sys::ToastSpec {
            title: a.at(1).as_str().unwrap_or("").chars().take(256).collect(),
            body: a.at(2).as_str().unwrap_or("").chars().take(1024).collect(),
            attribution: site,
            icon_png: None,
            tag: a.at(3).as_str().unwrap_or("").chars().take(64).collect(),
            silent: a.at(5).as_bool().unwrap_or(false),
            require_interaction: a.at(6).as_bool().unwrap_or(false),
        };
        let send = c.send.clone();
        let host = c.host;
        let focus = self.focus.clone();
        let toasts = self.toasts.clone();
        let tid = rush_sys::toast_show(
            &spec,
            Box::new(move |ev| {
                let kind = match ev {
                    rush_sys::ToastEvent::Shown => "show",
                    rush_sys::ToastEvent::Clicked => {
                        focus(host);
                        "click"
                    }
                    rush_sys::ToastEvent::Dismissed => "close",
                    rush_sys::ToastEvent::Failed => "error",
                };
                if kind == "close" || kind == "error" {
                    if let Ok(mut t) = toasts.lock() {
                        t.remove(&(host, jid));
                    }
                }
                send(&ToRenderer::PlatformEvent {
                    name: "notify.event".into(),
                    data: PVal::list([(jid as f64).into(), kind.into()]),
                });
            }),
        )
        .map_err(|e| format!("UnknownError: {e}"))?;
        if let Ok(mut t) = self.toasts.lock() {
            t.insert((c.host, jid), tid);
        }
        Ok(PVal::Null)
    }

    // ---------------------------------------------------------- Wake Lock

    fn held(&self) -> bool {
        !self.wake.is_empty() || !self.video_wake.is_empty()
    }

    fn set_wake(&mut self, host: u64, on: bool) {
        let before = self.held();
        if on {
            self.wake.insert(host);
        } else {
            self.wake.remove(&host);
        }
        if before != self.held() {
            rush_sys::keep_display_on(!before);
        }
    }

    /// O vídeo protegido da aba da frente de uma janela (`None`: nenhum
    /// tocando). Chamado a cada quadro: só fala com o sistema quando muda.
    pub fn set_video_wake(&mut self, hwnd: isize, host: Option<u64>) {
        if self.video_wake.get(&hwnd).copied() == host {
            return;
        }
        let before = self.held();
        match host {
            Some(h) => self.video_wake.insert(hwnd, h),
            None => self.video_wake.remove(&hwnd),
        };
        if before != self.held() {
            rush_sys::keep_display_on(!before);
        }
    }

    /// A janela fechou: os controles de mídia presos a ela vão junto (a
    /// próxima aba que tocar cria outros).
    pub fn window_closed(&mut self, hwnd: isize) {
        self.set_video_wake(hwnd, None);
        if self.media.as_ref().is_some_and(|m| m.hwnd == hwnd) {
            if let Some(m) = self.media.take() {
                if let Ok(c) = m.controls.lock() {
                    c.clear();
                }
            }
        }
    }

    /// A aba saiu da frente ou o documento foi embora: solta o que era dela.
    pub fn host_hidden(&mut self, host: u64) {
        self.set_wake(host, false);
    }

    pub fn host_gone(&mut self, host: u64) {
        self.set_wake(host, false);
        let window = self
            .video_wake
            .iter()
            .find(|(_, h)| **h == host)
            .map(|(w, _)| *w);
        if let Some(w) = window {
            self.set_video_wake(w, None);
        }
        if let Some(m) = &self.media {
            let mine = m.owner.lock().ok().is_some_and(|o| *o == Some(host));
            if mine {
                if let Ok(c) = m.controls.lock() {
                    c.clear();
                }
                if let Ok(mut o) = m.owner.lock() {
                    *o = None;
                }
            }
        }
        if let Ok(mut t) = self.toasts.lock() {
            t.retain(|(h, _), _| *h != host);
        }
    }

    // ------------------------------------------------------- Media Session

    /// `[título, artista, álbum, arteURL, estado, ações, duração, posição, taxa]`
    fn media_session(&mut self, c: &Caller, hwnd: Option<isize>, a: &PVal) {
        if self.media.is_none() {
            let Some(hwnd) = hwnd else { return };
            let owner: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
            let o2 = owner.clone();
            let on_button = Box::new(move |b: rush_sys::MediaButton| {
                let action = match b {
                    rush_sys::MediaButton::Play => "play",
                    rush_sys::MediaButton::Pause => "pause",
                    rush_sys::MediaButton::Stop => "stop",
                    rush_sys::MediaButton::Next => "nexttrack",
                    rush_sys::MediaButton::Previous => "previoustrack",
                    rush_sys::MediaButton::FastForward => "seekforward",
                    rush_sys::MediaButton::Rewind => "seekbackward",
                };
                let host = o2.lock().ok().and_then(|o| *o);
                if let Some(h) = host {
                    platform::event(h, "media.action", PVal::list([action.into()]));
                }
            });
            match rush_sys::MediaControls::for_window(hwnd, on_button) {
                Ok(ctl) => {
                    self.media = Some(Media {
                        hwnd,
                        controls: Arc::new(Mutex::new(ctl)),
                        owner,
                        artwork_url: String::new(),
                        artwork: Arc::new(Mutex::new(None)),
                    })
                }
                Err(e) => {
                    eprintln!("rush: controles de mídia do sistema indisponíveis: {e}");
                    return;
                }
            }
        }
        let Some(m) = self.media.as_mut() else { return };
        let state = a.at(4).as_str().unwrap_or("none");
        let mut title = a.at(0).as_str().unwrap_or("").to_string();
        // Os controles do sistema aparecem na tela de bloqueio: numa sessão
        // privada não dizem o que toca.
        let private = crate::profile::is_private();
        if private && !title.is_empty() {
            title = "Uma página está tocando mídia".into();
        }
        let detail = |i: usize| match a.at(i).as_str() {
            Some(s) if !private => s.to_string(),
            _ => String::new(),
        };
        let owner = m.owner.lock().ok().and_then(|o| *o);
        if state == "none" && title.is_empty() {
            if owner == Some(c.host) {
                if let Ok(ctl) = m.controls.lock() {
                    ctl.clear();
                }
                if let Ok(mut o) = m.owner.lock() {
                    *o = None;
                }
            }
            return;
        }
        // Outra aba tocando agora tira os controles da anterior.
        if owner.is_some() && owner != Some(c.host) && state != "playing" {
            return;
        }
        if let Ok(mut o) = m.owner.lock() {
            *o = Some(c.host);
        }
        let actions: Vec<&str> = a
            .at(5)
            .as_list()
            .unwrap_or(&[])
            .iter()
            .filter_map(PVal::as_str)
            .collect();
        let has = |n: &str| actions.is_empty() || actions.contains(&n);
        let meta = rush_sys::MediaMetadata {
            title,
            artist: detail(1),
            album: detail(2),
            artwork: None,
        };
        let art_url = detail(3);
        let same_art = art_url == m.artwork_url;
        let mut meta_now = meta.clone();
        if same_art {
            meta_now.artwork = m.artwork.lock().ok().and_then(|a| a.clone());
        }
        if let Ok(ctl) = m.controls.lock() {
            ctl.set_actions(
                has("play"),
                has("pause"),
                actions.contains(&"stop"),
                actions.contains(&"nexttrack"),
                actions.contains(&"previoustrack"),
                actions.contains(&"seekforward")
                    || actions.contains(&"seekbackward")
                    || actions.contains(&"seekto"),
            );
            ctl.set_playback(match state {
                "playing" => rush_sys::MediaPlayback::Playing,
                "paused" => rush_sys::MediaPlayback::Paused,
                _ => rush_sys::MediaPlayback::Stopped,
            });
            ctl.set_metadata(&meta_now);
            let dur = a.at(6).as_num().unwrap_or(-1.0);
            let pos = a.at(7).as_num().unwrap_or(-1.0);
            if dur > 0.0 && pos >= 0.0 {
                ctl.set_timeline(pos, dur);
            }
        }
        // A arte vem da rede (com a origem do documento), fora da thread da
        // janela.
        if !same_art {
            m.artwork_url = art_url.clone();
            if let Ok(mut a) = m.artwork.lock() {
                *a = None;
            }
            let http = art_url.starts_with("https://") || art_url.starts_with("http://");
            // O pedido é da página: leva a origem dela.
            let req =
                rush_engine::Request::subresource(&art_url, rush_engine::Destination::Image, None);
            let at = platform::client(c.host).map(|c| c.url);
            let req = crate::host::police(at.as_deref(), req).ok();
            if let Some(req) = req.filter(|_| http) {
                let loader = self.loader.clone();
                let controls = m.controls.clone();
                let owner = m.owner.clone();
                let cache = m.artwork.clone();
                let host = c.host;
                std::thread::spawn(move || {
                    let Ok(res) = loader.request(&req) else {
                        return;
                    };
                    if !(200..300).contains(&res.status) || res.body.len() > (8 << 20) {
                        return;
                    }
                    if let Ok(mut a) = cache.lock() {
                        *a = Some(res.body.clone());
                    }
                    let still = owner.lock().ok().is_some_and(|o| *o == Some(host));
                    if still {
                        let mut meta = meta;
                        meta.artwork = Some(res.body);
                        if let Ok(ctl) = controls.lock() {
                            ctl.set_metadata(&meta);
                        }
                    }
                });
            }
        }
    }
}
