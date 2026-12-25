//! Serviços de plataforma do lado do navegador.
//!
//! O renderer pede pela porta de plataforma (`ToBrowser::Platform`) e o
//! navegador atende aqui, sempre com a origem travada no host (nunca a que
//! o renderer diz):
//!
//! - armazenamento (`idb.*`, `cache.*`, `bc.*`, `storage.estimate`,
//!   `storage.persisted`): o [`StorageService`] único do perfil, atendido
//!   direto na thread do leitor do host;
//! - Service Worker (`sw.*`): [`crate::sw`];
//! - folha do bloqueador de anúncios (`filter.*`): [`crate::adblock`];
//! - o que mexe com a janela ou o sistema (notificações, área de
//!   transferência, Wake Lock, Media Session, `storage.persist`): vai para a
//!   thread da janela (`app.rs` → [`crate::platform_ui`]).
//!
//! Permissões passam por um ponto só, [`decide`], com política padrão
//! segura; a interface instala o pedido visual com [`set_prompt_hook`]. As
//! decisões do usuário ficam no perfil (`permissions.json`, gravação
//! atômica) e aparecem em `about:settings` ("Permissões dos sites").

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rush_ipc::{PVal, PermissionKind, PermissionState, ToRenderer};
use rush_storage::StorageService;

use crate::json::Json;

/// Quem recebe mensagens para um documento (o renderer dele).
pub type Sender = Arc<dyn Fn(&ToRenderer) -> bool + Send + Sync>;

/// O serviço de armazenamento do perfil (`<perfil>/site-storage`).
pub fn service() -> &'static Arc<StorageService> {
    static S: OnceLock<Arc<StorageService>> = OnceLock::new();
    S.get_or_init(|| Arc::new(StorageService::new(storage_root())))
}

fn storage_root() -> Option<PathBuf> {
    if std::env::var_os("RUSH_NO_SITE_STORAGE").is_some() {
        return None;
    }
    crate::internal::profile_dir().map(|p| p.join("site-storage"))
}

/// Destino de um método da porta.
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    Storage,
    ServiceWorker,
    /// Folha de usuário do bloqueador (`adblock.rs`).
    Filter,
    /// Thread da janela.
    Window,
    Unknown,
}

pub fn route_of(method: &str) -> Route {
    if method.starts_with("idb.")
        || method.starts_with("cache.")
        || method == "bc.post"
        || method == "storage.estimate"
        || method == "storage.persisted"
    {
        Route::Storage
    } else if method.starts_with("sw.") {
        Route::ServiceWorker
    } else if matches!(method, "filter.page" | "filter.more") {
        Route::Filter
    } else if method.starts_with("notify.")
        || method.starts_with("clipboard.")
        || method.starts_with("media.")
        || method == "wakelock.set"
        || method == "storage.persist"
        || method == "page.print"
        || matches!(method, "pip.open" | "pip.state" | "pip.close")
    {
        Route::Window
    } else {
        Route::Unknown
    }
}

// ------------------------------------------------------------ documentos

/// Um documento vivo (aba ou Service Worker) e como falar com ele.
#[derive(Clone)]
pub struct Client {
    pub origin: String,
    /// Tem armazenamento (documentos de origem opaca não têm).
    pub storage: bool,
    /// Está dentro de um `<iframe>`.
    pub framed: bool,
    pub url: String,
    pub send: Sender,
    /// Registro de Service Worker que controla o documento.
    pub controller: Option<u64>,
    /// É um Service Worker (não é cliente de `clients.matchAll`).
    pub worker: bool,
    pub visible: bool,
}

fn clients() -> &'static Mutex<HashMap<u64, Client>> {
    static C: OnceLock<Mutex<HashMap<u64, Client>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Liga o documento `id` (host) à origem dele, depois do `Commit`.
/// `frame`: a origem e a chave de armazenamento de um `<iframe>`
/// ([`crate::host::FrameLock`]); num documento de aba as duas são a origem.
pub fn attach(
    id: u64,
    url: &str,
    send: Sender,
    controller: Option<u64>,
    worker: bool,
    frame: Option<(String, Option<String>)>,
) {
    let framed = frame.is_some();
    let (origin, key) = frame.unwrap_or_else(|| {
        let o = rush_engine::origin_of(url).unwrap_or_else(|| "null".into());
        (o.clone(), Some(o))
    });
    let storage = key.is_some();
    let s2 = send.clone();
    service().attach(
        id,
        key.as_deref().unwrap_or("null"),
        Arc::new(move |name: &str, data: PVal| {
            s2(&ToRenderer::PlatformEvent {
                name: name.to_string(),
                data,
            });
        }),
    );
    if let Ok(mut c) = clients().lock() {
        c.insert(
            id,
            Client {
                origin,
                storage,
                framed,
                url: url.to_string(),
                send,
                controller,
                worker,
                visible: true,
            },
        );
    }
}

/// O documento foi embora (navegou, fechou ou o processo caiu).
pub fn detach(id: u64) {
    service().detach(id);
    let gone = clients().lock().ok().and_then(|mut c| c.remove(&id));
    // Só documentos (workers são parados pelo próprio gerenciador, que
    // está com a trava dele nessa hora).
    if gone.is_some_and(|c| !c.worker) {
        crate::sw::client_gone(id);
    }
}

pub fn client(id: u64) -> Option<Client> {
    clients().lock().ok()?.get(&id).cloned()
}

/// URL nova do mesmo documento (`pushState`). Outra origem é ignorada.
pub fn set_url(id: u64, url: &str) {
    if let Ok(mut c) = clients().lock() {
        if let Some(cl) = c.get_mut(&id) {
            if rush_engine::origin_of(url).as_deref() == Some(cl.origin.as_str()) {
                cl.url = url.to_string();
            }
        }
    }
}

pub fn set_visible(id: u64, visible: bool) {
    if let Ok(mut c) = clients().lock() {
        if let Some(cl) = c.get_mut(&id) {
            cl.visible = visible;
        }
    }
}

pub fn set_controller(id: u64, reg: Option<u64>) {
    if let Ok(mut c) = clients().lock() {
        if let Some(cl) = c.get_mut(&id) {
            cl.controller = reg;
        }
    }
}

/// Documentos (não workers) de uma origem.
pub fn clients_of(origin: &str) -> Vec<(u64, Client)> {
    clients()
        .lock()
        .map(|c| {
            let mut v: Vec<(u64, Client)> = c
                .iter()
                .filter(|(_, cl)| !cl.worker && !cl.framed && cl.origin == origin)
                .map(|(id, cl)| (*id, cl.clone()))
                .collect();
            v.sort_by_key(|(id, _)| *id);
            v
        })
        .unwrap_or_default()
}

/// Os documentos abertos e a chave de armazenamento de cada um.
pub fn storage_keys() -> Vec<(u64, String)> {
    let ids: Vec<u64> = clients()
        .lock()
        .map(|c| {
            c.iter()
                .filter(|(_, c)| c.storage)
                .map(|(id, _)| *id)
                .collect()
        })
        .unwrap_or_default();
    ids.into_iter()
        .filter_map(|id| Some((id, service().origin_of(id)?)))
        .collect()
}

/// Evento de plataforma para um documento.
pub fn event(id: u64, name: &str, data: PVal) -> bool {
    match client(id) {
        Some(c) => (c.send)(&ToRenderer::PlatformEvent {
            name: name.to_string(),
            data,
        }),
        None => false,
    }
}

/// Atende uma chamada da porta na thread do leitor do host. `false` se o
/// método é da janela (quem chamou repassa ao app).
pub fn call(
    id: u64,
    method: &str,
    args: PVal,
    reply: Box<dyn FnOnce(Result<PVal, String>) + Send>,
) -> bool {
    let who = client(id);
    match route_of(method) {
        Route::Storage if who.as_ref().is_some_and(|c| !c.storage) => {
            reply(Err(
                "SecurityError: um documento de origem opaca não tem armazenamento".into(),
            ));
            true
        }
        Route::ServiceWorker if who.as_ref().is_some_and(|c| c.framed) => {
            reply(Err(
                "SecurityError: Service Workers não estão disponíveis num quadro".into(),
            ));
            true
        }
        Route::Storage => {
            service().call(id, method, args, reply);
            true
        }
        Route::ServiceWorker => {
            crate::sw::call(id, method, args, reply);
            true
        }
        Route::Filter => {
            // Fora do leitor: a primeira consulta pode esperar as listas.
            let url = client(id).map(|c| c.url).unwrap_or_default();
            if !crate::adblock::applies(id, &url) {
                reply(Ok(PVal::Null));
                return true;
            }
            let method = method.to_string();
            let _ = std::thread::Builder::new()
                .name("rush-cosmeticas".into())
                .spawn(move || reply(Ok(crate::adblock::cosmetics(&url, &method, &args))));
            true
        }
        Route::Window => false,
        Route::Unknown => {
            reply(Err(
                "NotSupportedError: método de plataforma desconhecido".into()
            ));
            true
        }
    }
}

// ------------------------------------------------------------ permissões

/// Um pedido (ou consulta) de permissão.
#[derive(Clone, Debug)]
#[allow(dead_code)] // `client` é para o pedido visual saber de que aba veio
pub struct PermissionRequest {
    /// Documento que pediu (id do host).
    pub client: u64,
    pub origin: String,
    pub kind: PermissionKind,
    /// `true`: a página pediu (`requestPermission`, `readText`...); `false`:
    /// só consulta (`permissions.query`).
    pub prompt: bool,
    /// Ativação transitória do usuário (o gesto que pediu).
    pub gesture: bool,
    /// A aba está visível.
    pub visible: bool,
}

/// O pedido visual: recebe o pedido e responde depois (a decisão do
/// usuário). Instalado pela interface ([`set_prompt_hook`]).
pub type PromptHook =
    Box<dyn Fn(PermissionRequest, Box<dyn FnOnce(PermissionState) + Send>) + Send + Sync>;

/// Decisões do usuário: origem → permissão → estado (só `Granted` ou
/// `Denied`; "perguntar" é a ausência). Ordenado para a lista das
/// configurações e para o arquivo sair estável.
pub type Decisions = BTreeMap<String, BTreeMap<PermissionKind, PermissionState>>;

struct Perms {
    decided: Decisions,
    hook: Option<Arc<PromptHook>>,
    /// `<perfil>/permissions.json`; `None`: só memória (sem perfil, testes).
    path: Option<PathBuf>,
}

impl Perms {
    fn get(&self, origin: &str, kind: PermissionKind) -> Option<PermissionState> {
        self.decided.get(origin)?.get(&kind).copied()
    }

    /// Grava (ou apaga, com `None`) e salva o arquivo se algo mudou.
    fn put(&mut self, origin: &str, kind: PermissionKind, state: Option<PermissionState>) {
        let changed = match state.filter(|s| *s != PermissionState::Prompt) {
            Some(s) => {
                let site = self.decided.entry(origin.to_string()).or_default();
                site.insert(kind, s) != Some(s)
            }
            None => {
                let gone = self
                    .decided
                    .get_mut(origin)
                    .and_then(|site| site.remove(&kind))
                    .is_some();
                if self.decided.get(origin).is_some_and(BTreeMap::is_empty) {
                    self.decided.remove(origin);
                }
                gone
            }
        };
        if changed {
            if let Some(p) = &self.path {
                if let Err(e) = save_decisions(p, &self.decided) {
                    eprintln!("rush: permissões dos sites: {e}");
                }
            }
        }
    }
}

fn perms() -> &'static Mutex<Perms> {
    static P: OnceLock<Mutex<Perms>> = OnceLock::new();
    P.get_or_init(|| {
        // Os testes nunca leem nem gravam o perfil de verdade.
        let path = if cfg!(test) {
            None
        } else {
            crate::internal::profile_dir().map(|d| d.join("permissions.json"))
        };
        Mutex::new(Perms {
            decided: path.as_deref().map(load_decisions).unwrap_or_default(),
            hook: None,
            path,
        })
    })
}

/// Origem aceitável no arquivo e nas configurações: `http(s)://host[:porta]`
/// já serializada, sem caminho nem caracteres de controle.
pub fn origin_ok(origin: &str) -> bool {
    origin.len() <= 2048
        && (origin.starts_with("https://") || origin.starts_with("http://"))
        && !origin.chars().any(|c| c.is_control() || c.is_whitespace())
        && rush_engine::origin_of(origin).as_deref() == Some(origin)
}

/// Lê `permissions.json`. Arquivo ausente ou estragado: nenhuma decisão
/// (o estragado fica guardado como `.bad`); entradas inválidas são puladas.
pub fn load_decisions(path: &Path) -> Decisions {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Decisions::new();
    };
    let Ok(j) = Json::parse(&text) else {
        let _ = std::fs::copy(path, path.with_extension("json.bad"));
        return Decisions::new();
    };
    let mut out = Decisions::new();
    if let Some(Json::Obj(sites)) = j.get("sites") {
        for (origin, kinds) in sites {
            let Json::Obj(kinds) = kinds else { continue };
            if !origin_ok(origin) {
                continue;
            }
            for (k, v) in kinds {
                let kind = PermissionKind::from_name(k);
                let state = v.as_str().and_then(PermissionState::from_name);
                if let (Some(kind), Some(st)) = (kind, state) {
                    if st != PermissionState::Prompt {
                        out.entry(origin.clone()).or_default().insert(kind, st);
                    }
                }
            }
        }
    }
    out
}

/// Grava `permissions.json` de forma atômica (temporário + `rename`).
pub fn save_decisions(path: &Path, d: &Decisions) -> std::io::Result<()> {
    let mut sites = Json::obj();
    for (origin, kinds) in d {
        let mut o = Json::obj();
        for (k, st) in kinds {
            o.set(k.name(), Json::str(st.name()));
        }
        sites.set(origin, o);
    }
    let mut root = Json::obj();
    root.set("version", Json::Num(1.0));
    root.set("sites", sites);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, root.to_pretty())?;
    std::fs::rename(&tmp, path)
}

/// Todas as decisões gravadas (lista das configurações).
pub fn decisions() -> Decisions {
    perms()
        .lock()
        .map(|p| p.decided.clone())
        .unwrap_or_default()
}

/// Liga o pedido visual de permissão (o modelo de permissões da interface).
/// **Ponto de integração** da barra de permissão: o gancho recebe o pedido
/// (com o `client` para achar a aba) e chama a resposta com a escolha do
/// usuário; `Granted`/`Denied` ficam gravados para a origem no perfil,
/// `Prompt` ("agora não") não grava nada. Sem gancho, todo pedido que
/// precisaria perguntar ao usuário é negado.
#[allow(dead_code)]
pub fn set_prompt_hook(hook: PromptHook) {
    if let Ok(mut p) = perms().lock() {
        p.hook = Some(Arc::new(hook));
    }
}

/// Grava a decisão do usuário para uma origem (`None` ou `Prompt`: volta a
/// perguntar) e avisa os documentos dela. Usado por `about:settings`.
pub fn set_decision(origin: &str, kind: PermissionKind, state: Option<PermissionState>) {
    if let Ok(mut p) = perms().lock() {
        p.put(origin, kind, state);
    }
    let now = query_state(origin, kind, true);
    for (id, _) in clients_of(origin) {
        event(
            id,
            "permission.changed",
            PVal::list([kind.name().into(), now.name().into()]),
        );
    }
}

/// `RUSH_GRANT=notifications,clipboard-read` (testes e automação).
fn env_granted(kind: PermissionKind) -> bool {
    std::env::var("RUSH_GRANT")
        .map(|v| {
            v.split(',')
                .any(|n| n.trim() == kind.name() || n.trim() == "all")
        })
        .unwrap_or(false)
}

/// Estado atual sem perguntar nada (o que `permissions.query` mostra).
pub fn query_state(origin: &str, kind: PermissionKind, visible: bool) -> PermissionState {
    // Notificações ficam guardadas na central do Windows, com o nome do
    // site: numa sessão privada, não.
    if kind == PermissionKind::Notifications && crate::profile::is_private() {
        return PermissionState::Denied;
    }
    if let Some(s) = perms().lock().ok().and_then(|p| p.get(origin, kind)) {
        return s;
    }
    if env_granted(kind) {
        return PermissionState::Granted;
    }
    match kind {
        // Concedidas ao documento visível, como no Chrome.
        PermissionKind::ClipboardWrite => PermissionState::Granted,
        PermissionKind::ScreenWakeLock if visible => PermissionState::Granted,
        _ => PermissionState::Prompt,
    }
}

/// Ponto único de decisão de permissão. Política padrão (sem decisão do
/// usuário gravada):
///
/// - escrita na área de transferência: concedida com gesto e aba visível;
/// - Wake Lock de tela: concedido à aba visível;
/// - o resto (notificações, localização, câmera, microfone, leitura da área
///   de transferência, MIDI, armazenamento persistente...): só com
///   consentimento. Sem gesto ou sem pedido visual instalado, **negado**.
///
/// Com pedido e gesto, o pedido visual ([`set_prompt_hook`]) pergunta ao
/// usuário e a resposta fica gravada para a origem.
pub fn decide(req: PermissionRequest, reply: Box<dyn FnOnce(PermissionState) + Send>) {
    let now = query_state(&req.origin, req.kind, req.visible);
    if now != PermissionState::Prompt {
        let ok = match req.kind {
            PermissionKind::ClipboardWrite | PermissionKind::ScreenWakeLock => req.visible,
            _ => true,
        };
        return reply(if ok || now == PermissionState::Denied {
            now
        } else {
            PermissionState::Denied
        });
    }
    if !req.prompt {
        return reply(now);
    }
    let hook = perms().lock().ok().and_then(|p| p.hook.clone());
    match hook {
        Some(h) if req.gesture && req.visible && !req.origin.is_empty() && req.origin != "null" => {
            let origin = req.origin.clone();
            let kind = req.kind;
            h(
                req,
                Box::new(move |st| {
                    if st != PermissionState::Prompt {
                        if let Ok(mut p) = perms().lock() {
                            p.put(&origin, kind, Some(st));
                        }
                    }
                    reply(st);
                }),
            );
        }
        _ => reply(PermissionState::Denied),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(kind: PermissionKind, prompt: bool, gesture: bool) -> PermissionRequest {
        PermissionRequest {
            client: 1,
            origin: "https://perm.test".into(),
            kind,
            prompt,
            gesture,
            visible: true,
        }
    }

    fn ask(r: PermissionRequest) -> PermissionState {
        let out = Arc::new(Mutex::new(None));
        let o = out.clone();
        decide(r, Box::new(move |s| *o.lock().unwrap() = Some(s)));
        let v = *out.lock().unwrap();
        v.expect("resposta imediata")
    }

    #[test]
    fn decisions_persist_atomically_and_skip_garbage() {
        let dir = std::env::temp_dir().join(format!("rush-perms-{}", std::process::id()));
        let path = dir.join("permissions.json");
        let mut d = Decisions::new();
        d.entry("https://a.test".into())
            .or_default()
            .insert(PermissionKind::Notifications, PermissionState::Granted);
        d.entry("http://b.test:8080".into())
            .or_default()
            .insert(PermissionKind::Geolocation, PermissionState::Denied);
        save_decisions(&path, &d).unwrap();
        assert!(!path.with_extension("json.tmp").exists());
        assert_eq!(load_decisions(&path), d);
        // Entradas inválidas são puladas; o resto fica.
        std::fs::write(
            &path,
            r#"{"version":1,"sites":{
                "https://a.test":{"notifications":"granted","nada":"granted","camera":"prompt"},
                "https://a.test/caminho":{"camera":"granted"},
                "javascript:alert(1)":{"camera":"granted"},
                "https://c.test":{"camera":"talvez"}}}"#,
        )
        .unwrap();
        let got = load_decisions(&path);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got["https://a.test"].len(), 1);
        // Estragado: nada, e a cópia `.bad` fica para conferir.
        std::fs::write(&path, "{nao e json").unwrap();
        assert!(load_decisions(&path).is_empty());
        assert!(path.with_extension("json.bad").exists());
        assert!(load_decisions(&dir.join("nao-existe.json")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_decision_overrides_policy_and_revoke_returns_to_prompt() {
        let o = "https://decide.test";
        set_decision(
            o,
            PermissionKind::Geolocation,
            Some(PermissionState::Granted),
        );
        let mut r = req(PermissionKind::Geolocation, true, false);
        r.origin = o.into();
        assert_eq!(ask(r.clone()), PermissionState::Granted);
        set_decision(o, PermissionKind::Geolocation, None);
        assert_eq!(ask(r), PermissionState::Denied);
        assert!(!decisions().contains_key(o));
        assert!(origin_ok("https://a.test") && origin_ok("http://a.test:81"));
        for bad in [
            "https://a.test/",
            "about:settings",
            "null",
            "",
            "https://a b.test",
        ] {
            assert!(!origin_ok(bad), "{bad}");
        }
    }

    #[test]
    fn default_policy_is_safe() {
        assert_eq!(
            ask(req(PermissionKind::Notifications, false, false)),
            PermissionState::Prompt
        );
        assert_eq!(
            ask(req(PermissionKind::Notifications, true, false)),
            PermissionState::Denied
        );
        assert_eq!(
            ask(req(PermissionKind::Geolocation, true, true)),
            PermissionState::Denied
        );
        assert_eq!(
            ask(req(PermissionKind::ClipboardWrite, true, true)),
            PermissionState::Granted
        );
        assert_eq!(
            ask(req(PermissionKind::ScreenWakeLock, true, false)),
            PermissionState::Granted
        );
        let mut hidden = req(PermissionKind::ScreenWakeLock, true, false);
        hidden.visible = false;
        assert_eq!(ask(hidden), PermissionState::Denied);
        assert_eq!(route_of("idb.open"), Route::Storage);
        assert_eq!(route_of("notify.show"), Route::Window);
        assert_eq!(route_of("pip.open"), Route::Window);
        assert_eq!(route_of("pip.outro"), Route::Unknown);
        assert_eq!(route_of("sw.register"), Route::ServiceWorker);
        assert_eq!(route_of("rede.x"), Route::Unknown);
    }
}
