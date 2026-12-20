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
//! - o que mexe com a janela ou o sistema (notificações, área de
//!   transferência, Wake Lock, Media Session, `storage.persist`): vai para a
//!   thread da janela (`app.rs` → [`crate::platform_ui`]).
//!
//! Permissões passam por um ponto só, [`decide`], com política padrão
//! segura; a interface instala o pedido visual com [`set_prompt_hook`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use rush_ipc::{PVal, PermissionKind, PermissionState, ToRenderer};
use rush_storage::StorageService;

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
    } else if method.starts_with("notify.")
        || method.starts_with("clipboard.")
        || method.starts_with("media.")
        || method == "wakelock.set"
        || method == "storage.persist"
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
pub fn attach(id: u64, url: &str, send: Sender, controller: Option<u64>, worker: bool) {
    let origin = rush_engine::origin_of(url).unwrap_or_else(|| "null".into());
    let s2 = send.clone();
    service().attach(
        id,
        &origin,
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
                .filter(|(_, cl)| !cl.worker && cl.origin == origin)
                .map(|(id, cl)| (*id, cl.clone()))
                .collect();
            v.sort_by_key(|(id, _)| *id);
            v
        })
        .unwrap_or_default()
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
    match route_of(method) {
        Route::Storage => {
            service().call(id, method, args, reply);
            true
        }
        Route::ServiceWorker => {
            crate::sw::call(id, method, args, reply);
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

struct Perms {
    /// Decisões do usuário (origem, permissão).
    decided: HashMap<(String, PermissionKind), PermissionState>,
    hook: Option<Arc<PromptHook>>,
}

fn perms() -> &'static Mutex<Perms> {
    static P: OnceLock<Mutex<Perms>> = OnceLock::new();
    P.get_or_init(|| {
        Mutex::new(Perms {
            decided: HashMap::new(),
            hook: None,
        })
    })
}

/// Liga o pedido visual de permissão (o modelo de permissões da interface).
/// **Ponto de integração**: sem ele, todo pedido que precisaria perguntar
/// ao usuário é negado.
#[allow(dead_code)]
pub fn set_prompt_hook(hook: PromptHook) {
    if let Ok(mut p) = perms().lock() {
        p.hook = Some(Arc::new(hook));
    }
}

/// Grava a decisão do usuário para uma origem (por exemplo, das
/// configurações do site) e avisa os documentos dela.
#[allow(dead_code)]
pub fn set_decision(origin: &str, kind: PermissionKind, state: Option<PermissionState>) {
    if let Ok(mut p) = perms().lock() {
        match state {
            Some(s) => p.decided.insert((origin.to_string(), kind), s),
            None => p.decided.remove(&(origin.to_string(), kind)),
        };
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
    if let Some(s) = perms()
        .lock()
        .ok()
        .and_then(|p| p.decided.get(&(origin.to_string(), kind)).copied())
    {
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
                            p.decided.insert((origin, kind), st);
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
        assert_eq!(route_of("sw.register"), Route::ServiceWorker);
        assert_eq!(route_of("rede.x"), Route::Unknown);
    }
}
