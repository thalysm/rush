//! Permissões por site, do lado da interface.
//!
//! - Permissões da web (notificações, localização, câmera, microfone, área de
//!   transferência...): a decisão é de `platform.rs` (`decide`,
//!   `query_state`, `set_decision`, gravadas em `permissions.json`). Aqui
//!   fica o **cartão de pedido**: [`install_prompt_hook`] pendura a fila de
//!   pedidos em `platform::set_prompt_hook`, e a janela mostra o cartão
//!   (Permitir / Bloquear / fechar) do documento que pediu. `Granted` e
//!   `Denied` ficam gravados pela plataforma; fechar o cartão responde
//!   `Prompt` ("agora não"), que não grava nada.
//! - Ajustes do site que não são permissões da web (pop-ups, reprodução
//!   automática, tela cheia): guardados aqui, só o que difere do padrão, em
//!   `site_settings.json` (gravação atômica).
//!
//! O painel do cadeado lê e muda os dois pelo mesmo [`Permissions::setting`]
//! / [`Permissions::set`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use rush_ipc::{PermissionKind, PermissionState};

use crate::json::{self, Json};
use crate::platform;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Permissão da web (decidida em `platform.rs`).
    Web(PermissionKind),
    Popups,
    Autoplay,
    Fullscreen,
}

/// Ajustes próprios do navegador (fora da Permissions API).
const SITE_KINDS: [Kind; 3] = [Kind::Popups, Kind::Autoplay, Kind::Fullscreen];

impl Kind {
    /// Nome no arquivo (`site_settings.json`) e na Permissions API.
    pub fn key(self) -> &'static str {
        match self {
            Kind::Web(k) => k.name(),
            Kind::Popups => "popups",
            Kind::Autoplay => "autoplay",
            Kind::Fullscreen => "fullscreen",
        }
    }

    pub fn from_key(s: &str) -> Option<Kind> {
        SITE_KINDS
            .into_iter()
            .find(|k| k.key() == s)
            .or_else(|| PermissionKind::from_name(s).map(Kind::Web))
    }

    /// Rótulo curto (lista do painel do site).
    pub fn label(self) -> &'static str {
        match self {
            Kind::Web(k) => crate::privileged::permission_label(k),
            Kind::Popups => "Pop-ups e redirecionamentos",
            Kind::Autoplay => "Reprodução automática",
            Kind::Fullscreen => "Tela cheia",
        }
    }

    /// Ícone do pedido e da lista.
    pub fn icon(self) -> crate::icons::Icon {
        use crate::icons::Icon;
        match self {
            Kind::Web(PermissionKind::Notifications) => Icon::Bell,
            Kind::Web(PermissionKind::Geolocation) => Icon::Location,
            Kind::Web(PermissionKind::Camera | PermissionKind::DisplayCapture) => Icon::Camera,
            Kind::Web(PermissionKind::Microphone) => Icon::Microphone,
            Kind::Web(PermissionKind::ClipboardRead | PermissionKind::ClipboardWrite) => Icon::Copy,
            Kind::Web(PermissionKind::WindowManagement) => Icon::NewWindow,
            Kind::Web(_) => Icon::Shield,
            Kind::Popups => Icon::NewWindow,
            Kind::Autoplay => Icon::Speaker,
            Kind::Fullscreen => Icon::Fullscreen,
        }
    }

    /// Frase do pedido ("quer ...").
    pub fn ask(self) -> &'static str {
        match self {
            Kind::Web(k) => match k {
                PermissionKind::Notifications => "mostrar notificações",
                PermissionKind::Geolocation => "saber sua localização",
                PermissionKind::Camera => "usar sua câmera",
                PermissionKind::Microphone => "usar seu microfone",
                PermissionKind::ClipboardRead => "ver o texto e as imagens copiados",
                PermissionKind::ClipboardWrite => "escrever na área de transferência",
                PermissionKind::PersistentStorage => "guardar dados de forma permanente",
                PermissionKind::ScreenWakeLock => "manter a tela ligada",
                PermissionKind::Midi => "usar seus dispositivos MIDI",
                PermissionKind::StorageAccess => "usar os cookies dele em outros sites",
                PermissionKind::LocalFonts => "ver as fontes instaladas",
                PermissionKind::WindowManagement => "abrir e posicionar janelas",
                PermissionKind::IdleDetection => "saber quando você está inativo",
                PermissionKind::DisplayCapture => "gravar a sua tela",
            },
            Kind::Popups => "abrir janelas pop-up",
            Kind::Autoplay => "reproduzir mídia sozinho",
            Kind::Fullscreen => "ocupar a tela inteira",
        }
    }

    /// O que vale sem decisão da pessoa.
    pub fn default_setting(self) -> Setting {
        match self {
            Kind::Popups => Setting::Block,
            Kind::Autoplay | Kind::Fullscreen => Setting::Allow,
            Kind::Web(_) => Setting::Ask,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Ask,
    Allow,
    Block,
}

impl Setting {
    pub fn key(self) -> &'static str {
        match self {
            Setting::Ask => "ask",
            Setting::Allow => "allow",
            Setting::Block => "block",
        }
    }

    pub fn from_key(s: &str) -> Option<Setting> {
        match s {
            "ask" => Some(Setting::Ask),
            "allow" => Some(Setting::Allow),
            "block" => Some(Setting::Block),
            _ => None,
        }
    }

    fn of_state(s: PermissionState) -> Setting {
        match s {
            PermissionState::Granted => Setting::Allow,
            PermissionState::Denied => Setting::Block,
            PermissionState::Prompt => Setting::Ask,
        }
    }

    fn to_state(self) -> Option<PermissionState> {
        match self {
            Setting::Allow => Some(PermissionState::Granted),
            Setting::Block => Some(PermissionState::Denied),
            Setting::Ask => None,
        }
    }
}

type Reply = Box<dyn FnOnce(PermissionState) + Send>;

/// Um pedido esperando a pessoa.
pub struct Prompt {
    pub id: u64,
    /// O documento que pediu (`Host::id`, o `client` da plataforma).
    pub host: u64,
    pub origin: String,
    pub kind: Kind,
    replies: Vec<Reply>,
}

pub struct Permissions {
    /// Ajustes do site fora do padrão (pop-ups, reprodução automática, tela
    /// cheia), por origem.
    saved: HashMap<String, Vec<(Kind, Setting)>>,
    prompts: Vec<Prompt>,
    next_id: u64,
    path: Option<PathBuf>,
    pub version: u64,
}

impl Permissions {
    pub fn new(path: Option<PathBuf>) -> Permissions {
        let mut p = Permissions {
            saved: HashMap::new(),
            prompts: Vec::new(),
            next_id: 1,
            path,
            version: 1,
        };
        if let Some(v) = p.path.as_deref().and_then(json::read_file) {
            for (origin, perms) in match &v {
                Json::Obj(f) => f.as_slice(),
                _ => &[],
            } {
                let list: Vec<(Kind, Setting)> = match perms {
                    Json::Obj(f) => f
                        .iter()
                        .filter_map(|(k, s)| {
                            let k = Kind::from_key(k).filter(|k| SITE_KINDS.contains(k))?;
                            Some((k, Setting::from_key(s.as_str()?)?))
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                if !list.is_empty() {
                    p.saved.insert(origin.clone(), list);
                }
            }
        }
        p
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let mut origins: Vec<&String> = self.saved.keys().collect();
        origins.sort();
        let mut root = Json::obj();
        for o in origins {
            let mut perms = Json::obj();
            for (k, s) in &self.saved[o] {
                perms.put(k.key(), s.key());
            }
            root.set(o, perms);
        }
        if let Err(e) = json::write_atomic(path, &root.to_pretty()) {
            eprintln!("rush: não foi possível gravar os ajustes dos sites: {e}");
        }
    }

    /// O que vale agora para a origem.
    pub fn setting(&self, origin: &str, kind: Kind) -> Setting {
        if let Kind::Web(k) = kind {
            return Setting::of_state(platform::query_state(origin, k, true));
        }
        self.saved
            .get(origin)
            .and_then(|v| v.iter().find(|(k, _)| *k == kind).map(|(_, s)| *s))
            .unwrap_or_else(|| kind.default_setting())
    }

    /// Decide para a origem. `Setting::Ask` (ou o padrão) volta ao padrão;
    /// permissões da web passam por `platform::set_decision` (que avisa as
    /// páginas abertas da origem).
    pub fn set(&mut self, origin: &str, kind: Kind, setting: Setting) {
        if let Kind::Web(k) = kind {
            platform::set_decision(origin, k, setting.to_state());
            self.version += 1;
            return;
        }
        let v = self.saved.entry(origin.to_string()).or_default();
        v.retain(|(k, _)| *k != kind);
        if setting != kind.default_setting() && setting != Setting::Ask {
            v.push((kind, setting));
        }
        if v.is_empty() {
            self.saved.remove(origin);
        }
        self.save();
        self.version += 1;
    }

    /// Esquece tudo o que foi decidido para a origem (os dois lados).
    pub fn reset_origin(&mut self, origin: &str) {
        if self.saved.remove(origin).is_some() {
            self.save();
        }
        let web: Vec<PermissionKind> = platform::decisions()
            .get(origin)
            .map(|m| m.keys().copied().collect())
            .unwrap_or_default();
        for k in web {
            platform::set_decision(origin, k, None);
        }
        self.version += 1;
    }

    /// Decisões fora do padrão de uma origem (para o painel do site): as da
    /// web gravadas na plataforma, depois os ajustes do navegador.
    pub fn for_origin(&self, origin: &str) -> Vec<(Kind, Setting)> {
        let mut out: Vec<(Kind, Setting)> = platform::decisions()
            .get(origin)
            .map(|m| {
                m.iter()
                    .map(|(k, s)| (Kind::Web(*k), Setting::of_state(*s)))
                    .collect()
            })
            .unwrap_or_default();
        for k in SITE_KINDS {
            let s = self.setting(origin, k);
            if s != k.default_setting() {
                out.push((k, s));
            }
        }
        out
    }

    /// Novo pedido vindo da plataforma (o gancho). Pedidos iguais (mesmo
    /// documento, origem e tipo) esperam juntos.
    pub fn push_prompt(&mut self, host: u64, origin: &str, kind: PermissionKind, reply: Reply) {
        let kind = Kind::Web(kind);
        if let Some(p) = self
            .prompts
            .iter_mut()
            .find(|p| p.host == host && p.origin == origin && p.kind == kind)
        {
            p.replies.push(reply);
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.prompts.push(Prompt {
            id,
            host,
            origin: origin.to_string(),
            kind,
            replies: vec![reply],
        });
        self.version += 1;
    }

    /// O pedido que o documento mostra agora (o mais antigo dele).
    pub fn prompt_for(&self, host: u64) -> Option<&Prompt> {
        self.prompts.iter().find(|p| p.host == host)
    }

    #[cfg(test)]
    pub fn pending(&self) -> usize {
        self.prompts.len()
    }

    /// A pessoa respondeu ao cartão. Pedidos da mesma origem e tipo em
    /// outras abas recebem a mesma resposta (a plataforma grava a decisão).
    pub fn answer(&mut self, id: u64, allow: bool) {
        let Some(p) = self.prompts.iter().find(|p| p.id == id) else {
            return;
        };
        let (origin, kind) = (p.origin.clone(), p.kind);
        let state = if allow {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        };
        let (done, keep): (Vec<Prompt>, Vec<Prompt>) = std::mem::take(&mut self.prompts)
            .into_iter()
            .partition(|p| p.origin == origin && p.kind == kind);
        self.prompts = keep;
        for p in done {
            for r in p.replies {
                r(state);
            }
        }
        self.version += 1;
    }

    /// Dispensa os pedidos de um documento (aba fechou, ou foi para outro
    /// site). Com `keep_origin`, mantém os da origem que continua nele.
    pub fn dismiss_host(&mut self, host: u64, keep_origin: Option<&str>) {
        let (done, keep): (Vec<Prompt>, Vec<Prompt>) = std::mem::take(&mut self.prompts)
            .into_iter()
            .partition(|p| p.host == host && keep_origin != Some(p.origin.as_str()));
        self.prompts = keep;
        if !done.is_empty() {
            self.version += 1;
        }
        for p in done {
            for r in p.replies {
                r(PermissionState::Prompt);
            }
        }
    }

    /// Fecha só o cartão (o "x"): "agora não", nada fica gravado.
    pub fn dismiss(&mut self, id: u64) {
        if let Some(i) = self.prompts.iter().position(|p| p.id == id) {
            let p = self.prompts.remove(i);
            for r in p.replies {
                r(PermissionState::Prompt);
            }
            self.version += 1;
        }
    }
}

// ------------------------------------------------------------ instância global

pub fn store() -> &'static Mutex<Permissions> {
    static STORE: OnceLock<Mutex<Permissions>> = OnceLock::new();
    STORE.get_or_init(|| {
        // Os testes nunca leem nem gravam o perfil de verdade.
        let path = if cfg!(test) {
            None
        } else {
            crate::internal::profile_dir().map(|d| d.join("site_settings.json"))
        };
        Mutex::new(Permissions::new(path))
    })
}

pub fn lock() -> std::sync::MutexGuard<'static, Permissions> {
    store().lock().unwrap_or_else(|e| e.into_inner())
}

/// Pendura o cartão de permissão no ponto único de decisão da plataforma.
/// O gancho roda na thread da janela (dentro de `platform::decide`); a
/// resposta vem depois, quando a pessoa clicar.
pub fn install_prompt_hook() {
    platform::set_prompt_hook(Box::new(|req, reply| {
        lock().push_prompt(req.client, &req.origin, req.kind, reply);
        crate::notify::send(crate::notify::Notice::Permissions);
    }));
}

/// Origem (`esquema://host[:porta]`) de uma URL, ou vazio se for opaca.
pub fn origin_of(url: &str) -> String {
    rush_engine::origin_of(url).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex as M};

    type Log = Arc<M<Vec<PermissionState>>>;

    fn recorder() -> (Log, impl Fn() -> Reply) {
        let log = Arc::new(M::new(Vec::new()));
        let l = log.clone();
        (log, move || {
            let l = l.clone();
            Box::new(move |d| l.lock().unwrap().push(d))
        })
    }

    #[test]
    fn site_defaults_and_settings_persist() {
        let dir = std::env::temp_dir().join(format!("rush-site-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("site_settings.json");
        {
            let mut p = Permissions::new(Some(path.clone()));
            assert_eq!(p.setting("https://a.test", Kind::Popups), Setting::Block);
            assert_eq!(
                p.setting("https://a.test", Kind::Fullscreen),
                Setting::Allow
            );
            p.set("https://b.test", Kind::Popups, Setting::Allow);
            p.set("https://b.test", Kind::Autoplay, Setting::Block);
            // Voltar ao padrão apaga a entrada.
            p.set("https://b.test", Kind::Autoplay, Setting::Allow);
        }
        let mut p = Permissions::new(Some(path));
        assert_eq!(p.setting("https://b.test", Kind::Popups), Setting::Allow);
        assert_eq!(p.setting("https://b.test", Kind::Autoplay), Setting::Allow);
        assert!(p
            .for_origin("https://b.test")
            .contains(&(Kind::Popups, Setting::Allow)));
        p.reset_origin("https://b.test");
        assert_eq!(p.setting("https://b.test", Kind::Popups), Setting::Block);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prompt_queue_merges_and_answers_all_tabs() {
        let mut p = Permissions::new(None);
        let (log, r) = recorder();
        let cam = PermissionKind::Camera;
        p.push_prompt(1, "https://q.test", cam, r());
        p.push_prompt(1, "https://q.test", cam, r());
        p.push_prompt(2, "https://q.test", cam, r());
        p.push_prompt(1, "https://q.test", PermissionKind::Microphone, r());
        assert_eq!(p.pending(), 3);
        let a = p.prompt_for(1).unwrap().id;
        p.answer(a, true);
        assert_eq!(*log.lock().unwrap(), [PermissionState::Granted; 3]);
        assert_eq!(
            p.prompt_for(1).unwrap().kind,
            Kind::Web(PermissionKind::Microphone)
        );
        p.dismiss_host(1, None);
        assert_eq!(log.lock().unwrap().last(), Some(&PermissionState::Prompt));
        assert_eq!(p.pending(), 0);
    }

    #[test]
    fn dismiss_keeps_prompts_of_current_origin() {
        let mut p = Permissions::new(None);
        let (_, r) = recorder();
        p.push_prompt(1, "https://a.test", PermissionKind::Camera, r());
        p.push_prompt(1, "https://b.test", PermissionKind::Camera, r());
        p.dismiss_host(1, Some("https://b.test"));
        assert_eq!(p.prompt_for(1).unwrap().origin, "https://b.test");
        assert_eq!(Kind::from_key("autoplay"), Some(Kind::Autoplay));
        assert_eq!(
            Kind::from_key("clipboard-read"),
            Some(Kind::Web(PermissionKind::ClipboardRead))
        );
    }

    #[test]
    fn web_permissions_go_through_the_platform() {
        let mut p = Permissions::new(None);
        let o = "https://web-perm.test";
        let k = Kind::Web(PermissionKind::Geolocation);
        assert_eq!(p.setting(o, k), Setting::Ask);
        p.set(o, k, Setting::Block);
        assert_eq!(
            platform::query_state(o, PermissionKind::Geolocation, true),
            PermissionState::Denied
        );
        assert!(p.for_origin(o).contains(&(k, Setting::Block)));
        p.reset_origin(o);
        assert_eq!(p.setting(o, k), Setting::Ask);
    }
}
