//! Permissões por origem: notificações, localização, câmera, microfone,
//! leitura da área de transferência, pop-ups, reprodução automática e tela
//! cheia.
//!
//! Cada origem guarda só o que difere do padrão (`permissions.json`, gravação
//! atômica). Uma decisão sem "lembrar" vale até o navegador fechar.
//!
//! Para quem precisa pedir uma permissão (as outras frentes):
//!
//! ```ignore
//! permissions::request(tab, &origin, Kind::Camera, move |d| {
//!     if d.granted() { /* liga a câmera */ }
//! });
//! ```
//!
//! A resposta é assíncrona: se a origem já decidiu, o retorno vem na hora;
//! se não, a janela mostra um cartão no topo da página (Permitir /
//! Bloquear / lembrar) e o retorno vem quando a pessoa escolher, ou com
//! [`Decision::Dismissed`] se a aba fechar ou mudar de site antes. Do lado
//! das páginas, o protocolo é `ToBrowser::PermissionRequest` /
//! `ToRenderer::PermissionResult` (o navegador decide a origem pelo
//! documento entregue, nunca pelo que o renderer diz).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use rush_core::TabId;

use crate::json::{self, Json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Notifications,
    Geolocation,
    Camera,
    Microphone,
    ClipboardRead,
    Popups,
    Autoplay,
    Fullscreen,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Kind::Notifications,
        Kind::Geolocation,
        Kind::Camera,
        Kind::Microphone,
        Kind::ClipboardRead,
        Kind::Popups,
        Kind::Autoplay,
        Kind::Fullscreen,
    ];

    /// Nome no arquivo e na API de permissões da web (`PermissionName`).
    pub fn key(self) -> &'static str {
        match self {
            Kind::Notifications => "notifications",
            Kind::Geolocation => "geolocation",
            Kind::Camera => "camera",
            Kind::Microphone => "microphone",
            Kind::ClipboardRead => "clipboard-read",
            Kind::Popups => "popups",
            Kind::Autoplay => "autoplay",
            Kind::Fullscreen => "fullscreen",
        }
    }

    pub fn from_key(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.key() == s)
    }

    /// Código no fio (IPC).
    #[cfg(test)]
    pub fn code(self) -> u8 {
        Kind::ALL.iter().position(|k| *k == self).unwrap_or(0) as u8
    }

    #[cfg(test)]
    pub fn from_code(c: u8) -> Option<Kind> {
        Kind::ALL.get(c as usize).copied()
    }

    /// Rótulo curto (lista do painel do site).
    pub fn label(self) -> &'static str {
        match self {
            Kind::Notifications => "Notificações",
            Kind::Geolocation => "Localização",
            Kind::Camera => "Câmera",
            Kind::Microphone => "Microfone",
            Kind::ClipboardRead => "Área de transferência",
            Kind::Popups => "Pop-ups e redirecionamentos",
            Kind::Autoplay => "Reprodução automática",
            Kind::Fullscreen => "Tela cheia",
        }
    }

    /// Frase do pedido ("quer ...").
    pub fn ask(self) -> &'static str {
        match self {
            Kind::Notifications => "mostrar notificações",
            Kind::Geolocation => "saber sua localização",
            Kind::Camera => "usar sua câmera",
            Kind::Microphone => "usar seu microfone",
            Kind::ClipboardRead => "ver o texto e as imagens copiados",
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
            _ => Setting::Ask,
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
}

/// Resposta a um pedido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Granted,
    Denied,
    /// A pessoa não respondeu (aba fechada, outro site, cartão dispensado).
    Dismissed,
}

impl Decision {
    pub fn granted(self) -> bool {
        self == Decision::Granted
    }
}

type Reply = Box<dyn FnOnce(Decision) + Send>;

/// Um pedido esperando a pessoa.
pub struct Prompt {
    pub id: u64,
    pub tab: TabId,
    pub origin: String,
    pub kind: Kind,
    replies: Vec<Reply>,
}

pub struct Permissions {
    /// Decisões lembradas (persistidas), por origem.
    saved: HashMap<String, Vec<(Kind, Setting)>>,
    /// Decisões desta sessão (sem "lembrar").
    session: HashMap<String, Vec<(Kind, Setting)>>,
    prompts: Vec<Prompt>,
    next_id: u64,
    path: Option<PathBuf>,
    pub version: u64,
}

impl Permissions {
    pub fn new(path: Option<PathBuf>) -> Permissions {
        let mut p = Permissions {
            saved: HashMap::new(),
            session: HashMap::new(),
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
                            Some((Kind::from_key(k)?, Setting::from_key(s.as_str()?)?))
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
                perms.set(k.key(), s.key());
            }
            root.set(o, perms);
        }
        if let Err(e) = json::write_atomic(path, &root.dump_pretty()) {
            eprintln!("rush: não foi possível gravar as permissões: {e}");
        }
    }

    /// O que vale agora para a origem (sessão, depois lembrado, depois padrão).
    pub fn setting(&self, origin: &str, kind: Kind) -> Setting {
        let find = |m: &HashMap<String, Vec<(Kind, Setting)>>| {
            m.get(origin)
                .and_then(|v| v.iter().find(|(k, _)| *k == kind).map(|(_, s)| *s))
        };
        find(&self.session)
            .or_else(|| find(&self.saved))
            .unwrap_or_else(|| kind.default_setting())
    }

    /// Decide (e lembra, se `remember`). `Setting::Ask` volta ao padrão.
    pub fn set(&mut self, origin: &str, kind: Kind, setting: Setting, remember: bool) {
        let put = |m: &mut HashMap<String, Vec<(Kind, Setting)>>| {
            let v = m.entry(origin.to_string()).or_default();
            v.retain(|(k, _)| *k != kind);
            if setting != Setting::Ask {
                v.push((kind, setting));
            }
            if v.is_empty() {
                m.remove(origin);
            }
        };
        put(&mut self.session);
        if remember || setting == Setting::Ask {
            put(&mut self.saved);
            self.save();
        }
        self.version += 1;
    }

    /// Esquece tudo o que foi decidido para a origem.
    pub fn reset_origin(&mut self, origin: &str) {
        let had = self.saved.remove(origin).is_some();
        self.session.remove(origin);
        if had {
            self.save();
        }
        self.version += 1;
    }

    /// Decisões fora do padrão de uma origem (para o painel do site).
    pub fn for_origin(&self, origin: &str) -> Vec<(Kind, Setting)> {
        Kind::ALL
            .into_iter()
            .filter_map(|k| {
                let s = self.setting(origin, k);
                (s != k.default_setting()).then_some((k, s))
            })
            .collect()
    }

    /// Todas as origens com decisões (para a página de configurações).
    pub fn all_json(&self) -> Json {
        let mut origins: Vec<&String> = self.saved.keys().chain(self.session.keys()).collect();
        origins.sort();
        origins.dedup();
        Json::Arr(
            origins
                .into_iter()
                .map(|o| {
                    let perms = self
                        .for_origin(o)
                        .into_iter()
                        .map(|(k, s)| {
                            Json::obj()
                                .with("kind", k.key())
                                .with("label", k.label())
                                .with("setting", s.key())
                        })
                        .collect();
                    Json::obj()
                        .with("origin", o.as_str())
                        .with("perms", Json::Arr(perms))
                })
                .collect(),
        )
    }

    /// Pedido de permissão. Com decisão já tomada, `reply` roda na hora e
    /// devolve `None`; senão o pedido entra na fila e devolve o id dele.
    /// Pedidos iguais (mesma aba, origem e tipo) esperam juntos.
    pub fn request(
        &mut self,
        tab: TabId,
        origin: &str,
        kind: Kind,
        reply: impl FnOnce(Decision) + Send + 'static,
    ) -> Option<u64> {
        // Origem opaca (`about:`, `data:`, arquivos) não recebe nada sensível.
        if origin.is_empty() || origin == "null" {
            reply(Decision::Denied);
            return None;
        }
        match self.setting(origin, kind) {
            Setting::Allow => {
                reply(Decision::Granted);
                None
            }
            Setting::Block => {
                reply(Decision::Denied);
                None
            }
            Setting::Ask => {
                if let Some(p) = self
                    .prompts
                    .iter_mut()
                    .find(|p| p.tab == tab && p.origin == origin && p.kind == kind)
                {
                    p.replies.push(Box::new(reply));
                    return Some(p.id);
                }
                let id = self.next_id;
                self.next_id += 1;
                self.prompts.push(Prompt {
                    id,
                    tab,
                    origin: origin.to_string(),
                    kind,
                    replies: vec![Box::new(reply)],
                });
                self.version += 1;
                Some(id)
            }
        }
    }

    /// O pedido que a aba mostra agora (o mais antigo dela).
    pub fn prompt_for(&self, tab: TabId) -> Option<&Prompt> {
        self.prompts.iter().find(|p| p.tab == tab)
    }

    #[cfg(test)]
    pub fn pending(&self) -> usize {
        self.prompts.len()
    }

    /// A pessoa respondeu ao cartão. Pedidos da mesma origem e tipo em
    /// outras abas recebem a mesma resposta.
    pub fn answer(&mut self, id: u64, allow: bool, remember: bool) {
        let Some(p) = self.prompts.iter().find(|p| p.id == id) else {
            return;
        };
        let (origin, kind) = (p.origin.clone(), p.kind);
        let setting = if allow {
            Setting::Allow
        } else {
            Setting::Block
        };
        self.set(&origin, kind, setting, remember);
        let decision = if allow {
            Decision::Granted
        } else {
            Decision::Denied
        };
        let (done, keep): (Vec<Prompt>, Vec<Prompt>) = std::mem::take(&mut self.prompts)
            .into_iter()
            .partition(|p| p.origin == origin && p.kind == kind);
        self.prompts = keep;
        for p in done {
            for r in p.replies {
                r(decision);
            }
        }
        self.version += 1;
    }

    /// Dispensa os pedidos de uma aba (fechou, ou foi para outro site).
    /// Com `keep_origin`, mantém os da origem que continua na aba.
    pub fn dismiss_tab(&mut self, tab: TabId, keep_origin: Option<&str>) {
        let (done, keep): (Vec<Prompt>, Vec<Prompt>) = std::mem::take(&mut self.prompts)
            .into_iter()
            .partition(|p| p.tab == tab && keep_origin != Some(p.origin.as_str()));
        self.prompts = keep;
        if !done.is_empty() {
            self.version += 1;
        }
        for p in done {
            for r in p.replies {
                r(Decision::Dismissed);
            }
        }
    }

    /// Fecha só o cartão (o "x"): o pedido termina sem decisão.
    pub fn dismiss(&mut self, id: u64) {
        if let Some(i) = self.prompts.iter().position(|p| p.id == id) {
            let p = self.prompts.remove(i);
            for r in p.replies {
                r(Decision::Dismissed);
            }
            self.version += 1;
        }
    }
}

// ------------------------------------------------------------ instância global

pub fn store() -> &'static Mutex<Permissions> {
    static STORE: OnceLock<Mutex<Permissions>> = OnceLock::new();
    STORE.get_or_init(|| {
        let path = crate::internal::profile_dir().map(|d| d.join("permissions.json"));
        Mutex::new(Permissions::new(path))
    })
}

pub fn lock() -> std::sync::MutexGuard<'static, Permissions> {
    store().lock().unwrap_or_else(|e| e.into_inner())
}

/// API para as outras frentes: pede `kind` para `origin` na aba `tab`. A
/// janela é avisada para mostrar o cartão; `reply` roda (em qualquer thread)
/// quando houver resposta.
pub fn request(
    tab: TabId,
    origin: &str,
    kind: Kind,
    reply: impl FnOnce(Decision) + Send + 'static,
) -> Option<u64> {
    // A resposta imediata roda fora da trava (quem responde pode pedir de novo).
    let (tx, rx) = std::sync::mpsc::channel::<Decision>();
    let id = lock().request(tab, origin, kind, move |d| {
        let _ = tx.send(d);
    });
    match id {
        None => {
            if let Ok(d) = rx.recv() {
                reply(d);
            }
            None
        }
        Some(id) => {
            std::thread::Builder::new()
                .name("rush-perm".into())
                .spawn(move || {
                    let d = rx.recv().unwrap_or(Decision::Dismissed);
                    reply(d);
                })
                .ok();
            crate::notify::send(crate::notify::Notice::Permissions);
            Some(id)
        }
    }
}

/// Origem (`esquema://host[:porta]`) de uma URL, ou vazio se for opaca.
pub fn origin_of(url: &str) -> String {
    rush_engine::origin_of(url).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex as M};

    type Log = Arc<M<Vec<Decision>>>;

    fn recorder() -> (Log, impl Fn() -> Box<dyn FnOnce(Decision) + Send>) {
        let log = Arc::new(M::new(Vec::new()));
        let l = log.clone();
        (log, move || {
            let l = l.clone();
            Box::new(move |d| l.lock().unwrap().push(d))
        })
    }

    #[test]
    fn defaults_and_immediate_answers() {
        let mut p = Permissions::new(None);
        assert_eq!(p.setting("https://a.test", Kind::Popups), Setting::Block);
        assert_eq!(p.setting("https://a.test", Kind::Camera), Setting::Ask);
        assert_eq!(
            p.setting("https://a.test", Kind::Fullscreen),
            Setting::Allow
        );
        let (log, r) = recorder();
        assert_eq!(
            p.request(TabId(1), "https://a.test", Kind::Popups, r()),
            None
        );
        assert_eq!(p.request(TabId(1), "", Kind::Camera, r()), None);
        assert_eq!(*log.lock().unwrap(), [Decision::Denied, Decision::Denied]);
    }

    #[test]
    fn prompt_queue_merges_and_answers_all_tabs() {
        let mut p = Permissions::new(None);
        let (log, r) = recorder();
        let a = p
            .request(TabId(1), "https://a.test", Kind::Camera, r())
            .unwrap();
        let a2 = p
            .request(TabId(1), "https://a.test", Kind::Camera, r())
            .unwrap();
        assert_eq!(a, a2);
        let b = p
            .request(TabId(2), "https://a.test", Kind::Camera, r())
            .unwrap();
        assert_ne!(a, b);
        let other = p
            .request(TabId(1), "https://a.test", Kind::Microphone, r())
            .unwrap();
        assert_eq!(p.prompt_for(TabId(1)).unwrap().id, a);
        p.answer(a, true, false);
        assert_eq!(*log.lock().unwrap(), [Decision::Granted; 3]);
        assert_eq!(p.prompt_for(TabId(1)).unwrap().id, other);
        // Sem "lembrar": vale na sessão.
        assert_eq!(p.setting("https://a.test", Kind::Camera), Setting::Allow);
        assert!(p.saved.is_empty());
        p.dismiss_tab(TabId(1), None);
        assert_eq!(log.lock().unwrap().last(), Some(&Decision::Dismissed));
        assert_eq!(p.pending(), 0);
    }

    #[test]
    fn remembered_decisions_persist_and_reset() {
        let dir = std::env::temp_dir().join(format!("rush-perm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("permissions.json");
        {
            let mut p = Permissions::new(Some(path.clone()));
            let id = p
                .request(TabId(1), "https://a.test", Kind::Notifications, |_| {})
                .unwrap();
            p.answer(id, false, true);
            p.set("https://b.test", Kind::Popups, Setting::Allow, true);
            p.set("https://c.test", Kind::Camera, Setting::Allow, false);
        }
        let mut p = Permissions::new(Some(path));
        assert_eq!(
            p.setting("https://a.test", Kind::Notifications),
            Setting::Block
        );
        assert_eq!(p.setting("https://b.test", Kind::Popups), Setting::Allow);
        assert_eq!(p.setting("https://c.test", Kind::Camera), Setting::Ask);
        assert_eq!(
            p.for_origin("https://b.test"),
            vec![(Kind::Popups, Setting::Allow)]
        );
        p.reset_origin("https://b.test");
        assert_eq!(p.setting("https://b.test", Kind::Popups), Setting::Block);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dismiss_keeps_prompts_of_current_origin() {
        let mut p = Permissions::new(None);
        p.request(TabId(1), "https://a.test", Kind::Camera, |_| {});
        p.request(TabId(1), "https://b.test", Kind::Camera, |_| {});
        p.dismiss_tab(TabId(1), Some("https://b.test"));
        assert_eq!(p.prompt_for(TabId(1)).unwrap().origin, "https://b.test");
        assert_eq!(Kind::from_code(Kind::Autoplay.code()), Some(Kind::Autoplay));
        assert_eq!(Kind::from_key("clipboard-read"), Some(Kind::ClipboardRead));
    }
}
