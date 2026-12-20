//! Porta de plataforma do renderer: as chamadas da página viram
//! `ToBrowser::Platform`/`RequestPermission`, e as respostas e eventos que o
//! navegador manda voltam pela thread que lê o cano (sem esperar o laço
//! principal, que pode estar ocupado com layout).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use rush_ipc::{PVal, PermissionKind, PermissionState, ToBrowser};
use rush_webapi::{Inbox, PlatformPort, PlatformReply};

use crate::renderer::Out;

type PermReply = Box<dyn FnOnce(PermissionState) + Send>;
type Wake = Arc<dyn Fn() + Send + Sync>;

pub struct IpcPlatform {
    out: Arc<Out>,
    next: AtomicU32,
    pending: Mutex<HashMap<u32, PlatformReply>>,
    perms: Mutex<HashMap<u32, PermReply>>,
    /// Dados que a página lê de forma síncrona ao nascer (`sw.init`).
    sticky: Mutex<HashMap<String, PVal>>,
    /// Caixa de entrada do documento atual e como acordar o laço.
    target: Mutex<Option<(Arc<Inbox>, Wake)>>,
}

impl IpcPlatform {
    pub fn new(out: Arc<Out>) -> Arc<IpcPlatform> {
        Arc::new(IpcPlatform {
            out,
            next: AtomicU32::new(1),
            pending: Mutex::new(HashMap::new()),
            perms: Mutex::new(HashMap::new()),
            sticky: Mutex::new(HashMap::new()),
            target: Mutex::new(None),
        })
    }

    fn id(&self) -> u32 {
        self.next.fetch_add(1, Ordering::Relaxed).max(1)
    }

    /// O documento novo passa a receber os eventos.
    pub fn bind(&self, inbox: Arc<Inbox>, wake: Wake) {
        if let Ok(mut t) = self.target.lock() {
            *t = Some((inbox, wake));
        }
    }

    /// Resposta de uma chamada (thread do leitor).
    pub fn reply(&self, id: u32, result: Result<PVal, String>) {
        let f = self.pending.lock().ok().and_then(|mut p| p.remove(&id));
        if let Some(f) = f {
            f(result);
        }
    }

    pub fn permission_result(&self, id: u32, state: PermissionState) {
        let f = self.perms.lock().ok().and_then(|mut p| p.remove(&id));
        if let Some(f) = f {
            f(state);
        }
    }

    /// Evento do navegador (thread do leitor).
    pub fn event(&self, name: String, data: PVal) {
        if name == "sw.init" {
            if let Ok(mut s) = self.sticky.lock() {
                s.insert(name, data);
            }
            return;
        }
        let t = self.target.lock().ok().and_then(|t| t.clone());
        if let Some((inbox, wake)) = t {
            inbox.push_event(&name, data);
            wake();
        }
    }
}

impl PlatformPort for IpcPlatform {
    fn call(&self, method: &str, args: PVal, reply: PlatformReply) {
        let id = self.id();
        if let Ok(mut p) = self.pending.lock() {
            p.insert(id, reply);
        }
        let sent = self.out.send(&ToBrowser::Platform {
            id,
            method: method.to_string(),
            args,
        });
        if !sent {
            self.reply(id, Err("UnknownError: o navegador não respondeu".into()));
        }
    }

    fn permission(&self, kind: PermissionKind, prompt: bool, gesture: bool, reply: PermReply) {
        let id = self.id();
        if let Ok(mut p) = self.perms.lock() {
            p.insert(id, reply);
        }
        if !self.out.send(&ToBrowser::RequestPermission {
            id,
            kind,
            prompt,
            gesture,
        }) {
            self.permission_result(id, PermissionState::Denied);
        }
    }

    fn sticky(&self, name: &str) -> Option<PVal> {
        self.sticky.lock().ok()?.get(name).cloned()
    }
}
