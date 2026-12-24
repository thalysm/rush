//! Armazenamento das páginas do Rush, no processo do navegador.
//!
//! O renderer não tem disco (ADR 0005): IndexedDB, Cache API e a estimativa
//! de cota passam pelo IPC como chamadas de plataforma
//! ([`rush_ipc::platform`]) e caem aqui. Um [`StorageService`] por
//! navegador guarda tudo por **origem** (a da trava do processo, nunca a que
//! a página diz), persiste no perfil e entrega eventos (`versionchange`,
//! `blocked`, `BroadcastChannel`) aos documentos certos, em qualquer
//! processo.
//!
//! - `idb.rs`: bancos, transações, índices e cursores;
//! - `cache.rs`: `caches`/`Cache`;
//! - `log.rs`: arquivos à prova de queda (log com CRC, compactação,
//!   gravação atômica);
//! - `key.rs`: chaves codificadas para comparação byte a byte.
//!
//! Sem dependências além do protocolo (`rush-ipc`) e da biblioteca padrão.

mod cache;
mod idb;
pub mod key;
pub mod log;
mod names;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub use names::{Names, Pick};
pub use rush_ipc::PVal;

/// Identifica um documento cliente (no navegador, o id do `Host`).
pub type ClientId = u64;
/// Resposta de uma chamada (pode vir mais tarde, de outra thread).
pub type Reply = Box<dyn FnOnce(Result<PVal, String>) + Send>;
/// Entrega de eventos a um cliente (`nome`, dados).
pub type EventSink = Arc<dyn Fn(&str, PVal) + Send + Sync>;

/// Cota padrão por origem (2 GiB); `RUSH_QUOTA_MB` muda.
pub const DEFAULT_QUOTA: u64 = 2 << 30;

/// Saídas juntadas com a trava pega e entregues depois de soltá-la (uma
/// resposta pode chamar de volta o serviço).
#[derive(Default)]
pub struct Out {
    replies: Vec<(Reply, Result<PVal, String>)>,
    events: Vec<(ClientId, String, PVal)>,
}

impl Out {
    pub(crate) fn reply(&mut self, r: Reply, v: Result<PVal, String>) {
        self.replies.push((r, v));
    }

    pub(crate) fn event(&mut self, client: ClientId, name: &str, data: PVal) {
        self.events.push((client, name.to_string(), data));
    }
}

struct Client {
    origin: String,
    sink: EventSink,
}

struct Inner {
    root: Option<PathBuf>,
    idb: idb::Idb,
    caches: cache::Caches,
    clients: HashMap<ClientId, Client>,
    quota: u64,
    persisted: HashSet<String>,
    /// Origens com dados (as pastas têm só o hash).
    names: Names,
    /// Nada mais é gravado ([`StorageService::freeze`]).
    frozen: bool,
}

impl Inner {
    fn usage(&mut self, origin: &str) -> (u64, u64, u64) {
        let i = self.idb.usage(origin);
        let c = self.caches.usage(origin);
        (i + c, i, c)
    }

    fn quota_left(&mut self, origin: &str) -> i64 {
        let (used, _, _) = self.usage(origin);
        self.quota as i64 - used as i64
    }

    fn save_persisted(&self) {
        if let Some(r) = &self.root {
            let mut list: Vec<&String> = self.persisted.iter().collect();
            list.sort();
            let text: String = list.iter().map(|o| format!("{o}\n")).collect();
            let _ = log::write_atomic(&r.join("persisted.txt"), text.as_bytes());
        }
    }
}

/// Serviço de armazenamento do navegador (uma instância, várias threads).
pub struct StorageService {
    inner: Mutex<Inner>,
}

impl StorageService {
    /// `root`: pasta no perfil (`<perfil>/site-storage`); `None` guarda só
    /// na memória (perfil desligado, testes).
    pub fn new(root: Option<PathBuf>) -> StorageService {
        let quota = std::env::var("RUSH_QUOTA_MB")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map_or(DEFAULT_QUOTA, |mb| mb << 20);
        let persisted = root
            .as_ref()
            .and_then(|r| std::fs::read_to_string(r.join("persisted.txt")).ok())
            .map(|t| {
                t.lines()
                    .filter(|l| !l.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let names = Names::open(root.as_ref().map(|r| r.join("origins.txt")));
        StorageService {
            inner: Mutex::new(Inner {
                idb: idb::Idb::new(root.clone()),
                caches: cache::Caches::new(root.clone()),
                root,
                clients: HashMap::new(),
                quota,
                persisted,
                names,
                frozen: false,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn deliver(&self, out: Out) {
        let sinks: Vec<(EventSink, String, PVal)> = {
            let g = self.lock();
            out.events
                .into_iter()
                .filter_map(|(c, n, d)| g.clients.get(&c).map(|cl| (cl.sink.clone(), n, d)))
                .collect()
        };
        for (r, v) in out.replies {
            r(v);
        }
        for (s, n, d) in sinks {
            s(&n, d);
        }
    }

    /// Liga um documento a uma origem (cada navegação de novo). O que o
    /// documento anterior deixou aberto é encerrado.
    pub fn attach(&self, client: ClientId, origin: &str, sink: EventSink) {
        self.detach(client);
        self.lock().clients.insert(
            client,
            Client {
                origin: origin.to_string(),
                sink,
            },
        );
    }

    /// O documento foi embora (navegou, fechou ou caiu).
    pub fn detach(&self, client: ClientId) {
        let mut out = Out::default();
        {
            let mut g = self.lock();
            g.idb.detach(client, &mut out);
            g.clients.remove(&client);
        }
        self.deliver(out);
    }

    /// Origem ligada a um cliente.
    pub fn origin_of(&self, client: ClientId) -> Option<String> {
        self.lock().clients.get(&client).map(|c| c.origin.clone())
    }

    /// Atende `method` para o documento `client`. Métodos: `idb.*`,
    /// `cache.*`, `bc.post`, `storage.estimate`, `storage.persisted`.
    pub fn call(&self, client: ClientId, method: &str, args: PVal, reply: Reply) {
        let mut out = Out::default();
        {
            let mut g = self.lock();
            let Some(origin) = g.clients.get(&client).map(|c| c.origin.clone()) else {
                drop(g);
                reply(Err("SecurityError: documento sem origem".into()));
                return;
            };
            if origin.is_empty() || origin == "null" {
                drop(g);
                reply(Err(
                    "SecurityError: origem opaca não tem armazenamento".into()
                ));
                return;
            }
            let stores = method.starts_with("idb.") || method.starts_with("cache.");
            if stores && g.frozen {
                drop(g);
                reply(Err("InvalidStateError: o navegador está fechando".into()));
                return;
            }
            if stores {
                g.names.note(&origin);
            }
            if method.starts_with("idb.") {
                let left = g.quota_left(&origin);
                g.idb
                    .call(client, &origin, method, args, reply, left, &mut out);
            } else if method.starts_with("cache.") {
                let left = g.quota_left(&origin);
                let r = g.caches.call(&origin, method, &args, left);
                out.reply(reply, r);
            } else {
                match method {
                    "bc.post" => {
                        // BroadcastChannel: todos os documentos da mesma origem
                        // (menos quem mandou; os objetos do próprio documento
                        // são servidos lá mesmo).
                        let targets: Vec<ClientId> = g
                            .clients
                            .iter()
                            .filter(|(id, c)| **id != client && c.origin == origin)
                            .map(|(id, _)| *id)
                            .collect();
                        for t in targets {
                            out.event(t, "bc.message", args.clone());
                        }
                        out.reply(reply, Ok(PVal::Null));
                    }
                    "storage.estimate" => {
                        let (u, i, c) = g.usage(&origin);
                        let q = g.quota;
                        out.reply(
                            reply,
                            Ok(PVal::list([
                                (u as f64).into(),
                                (q as f64).into(),
                                (i as f64).into(),
                                (c as f64).into(),
                            ])),
                        );
                    }
                    "storage.persisted" => {
                        let p = g.persisted.contains(&origin);
                        out.reply(reply, Ok(p.into()));
                    }
                    _ => out.reply(reply, Err("NotSupportedError: método desconhecido".into())),
                }
            }
        }
        self.deliver(out);
    }

    /// Retrato só de leitura do IndexedDB e do Cache Storage da origem,
    /// para as ferramentas de desenvolvedor (JSON). Valores do IndexedDB
    /// aparecem só pelo tamanho: estão serializados pela página.
    pub fn inspect(&self, origin: &str) -> String {
        let mut g = self.lock();
        let idb = g.idb.inspect(origin);
        let caches = g.caches.inspect(origin);
        format!("{{\"indexedDB\":{idb},\"caches\":{caches}}}")
    }

    /// Marca a origem como armazenamento persistente
    /// (`navigator.storage.persist()` concedido).
    pub fn set_persisted(&self, origin: &str, on: bool) {
        let mut g = self.lock();
        let changed = if on {
            g.persisted.insert(origin.to_string())
        } else {
            g.persisted.remove(origin)
        };
        if changed {
            g.save_persisted();
        }
    }

    pub fn is_persisted(&self, origin: &str) -> bool {
        self.lock().persisted.contains(origin)
    }

    /// Uso (bytes) e cota da origem.
    pub fn estimate(&self, origin: &str) -> (u64, u64) {
        let mut g = self.lock();
        let (u, _, _) = g.usage(origin);
        (u, g.quota)
    }

    pub fn set_quota(&self, bytes: u64) {
        self.lock().quota = bytes;
    }

    /// O navegador está fechando: nada mais é gravado.
    pub fn freeze(&self) {
        self.lock().frozen = true;
    }

    /// Apaga IndexedDB e Cache API ("limpar dados"). O que os documentos
    /// abertos tinham em curso é encerrado.
    pub fn clear(&self, pick: &Pick) {
        let mut out = Out::default();
        {
            let mut g = self.lock();
            let g = &mut *g;
            let dirs: Vec<PathBuf> = g
                .root
                .iter()
                .flat_map(|r| ["idb", "cache"].map(|d| r.join(d)))
                .collect();
            let gone: BTreeSet<String> = g
                .names
                .iter()
                .chain(&g.persisted)
                .chain(pick.old)
                .filter(|o| pick.wants(o))
                .filter(|o| {
                    let mut own = dirs.iter().map(|d| d.join(log::hash_name(o)));
                    dirs.is_empty() || pick.since.is_none() || own.any(|d| pick.recent(&d))
                })
                .cloned()
                .collect();
            for (id, c) in &g.clients {
                if gone.contains(&c.origin) {
                    g.idb.detach(*id, &mut out);
                }
            }
            for o in &gone {
                g.idb.clear_origin(o);
                g.caches.clear_origin(o);
                g.persisted.remove(o);
            }
            g.names.forget(&gone);
            g.save_persisted();
            // Pastas de antes da lista de nomes: de quem são, não se sabe.
            if pick.of.is_none() {
                for d in dirs {
                    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                        if pick.recent(&e.path()) {
                            let _ = std::fs::remove_dir_all(e.path());
                        }
                    }
                }
            }
        }
        self.deliver(out);
    }
}

#[cfg(test)]
mod tests;

/// Texto JSON com aspas e escapes (para `inspect`).
pub(crate) fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
