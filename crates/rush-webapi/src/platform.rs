//! Porta para os serviços de plataforma (IndexedDB, Cache API, Service
//! Worker, BroadcastChannel, notificações, permissões, área de
//! transferência, Media Session, Wake Lock, cota).
//!
//! O documento não tem disco nem janela (ADR 0005): o embutidor entrega uma
//! [`PlatformPort`] (no renderer, o IPC com o navegador; no modo sem janela,
//! o serviço direto) e o JS chama `N.platformCall(método, args, cb)`. A
//! resposta chega de qualquer thread numa caixa de entrada ([`Inbox`]) e vira
//! tarefa no laço da página, como as respostas da rede. Sem porta, as APIs
//! que dependem dela não são instaladas (detecção de recurso honesta).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rush_engine::Page;
use rush_ipc::{PVal, PermissionKind, PermissionState};
use rush_js::embed as E;
use rush_js::{Root, Runtime, Value};

use crate::dom::{arg, js_str, str_arg, R};
use crate::state::with;
use crate::WebRuntime;

/// Resposta de uma chamada de plataforma.
pub type PlatformReply = Box<dyn FnOnce(Result<PVal, String>) + Send>;

/// Serviços de plataforma oferecidos pelo embutidor.
pub trait PlatformPort: Send + Sync {
    /// Chama `method` com `args`; a resposta vem por `reply` (de qualquer
    /// thread, possivelmente bem depois: `open` bloqueado, transação na fila).
    fn call(&self, method: &str, args: PVal, reply: PlatformReply);
    /// Ponto único de permissão: consulta (`prompt: false`) ou pedido.
    fn permission(
        &self,
        kind: PermissionKind,
        prompt: bool,
        gesture: bool,
        reply: Box<dyn FnOnce(PermissionState) + Send>,
    );
    /// Dado entregue antes do documento existir (por exemplo, o
    /// `controller` do Service Worker, que a página lê de forma síncrona).
    fn sticky(&self, _name: &str) -> Option<PVal> {
        None
    }
}

enum Incoming {
    Reply(u32, Result<PVal, String>),
    Perm(u32, PermissionState),
    Event(String, PVal),
}

/// Caixa de entrada das respostas e eventos (qualquer thread → página).
#[derive(Default)]
pub struct Inbox {
    q: Mutex<VecDeque<Incoming>>,
    in_flight: AtomicUsize,
}

impl Inbox {
    fn push(&self, m: Incoming) {
        if let Ok(mut q) = self.q.lock() {
            q.push_back(m);
        }
    }

    /// Evento de plataforma vindo do embutidor (por exemplo, do IPC).
    pub fn push_event(&self, name: &str, data: PVal) {
        self.push(Incoming::Event(name.to_string(), data));
    }

    fn pop(&self) -> Option<Incoming> {
        self.q.lock().ok()?.pop_front()
    }

    fn is_empty(&self) -> bool {
        self.q.lock().map_or(true, |q| q.is_empty())
    }
}

/// Estado da porta dentro da página.
#[derive(Default)]
pub struct PlatformState {
    pub port: Option<Arc<dyn PlatformPort>>,
    /// O documento é o escopo global de um Service Worker.
    pub service_worker: bool,
    pub inbox: Arc<Inbox>,
    callbacks: HashMap<u32, Root>,
    next: u32,
}

impl PlatformState {
    /// Chamadas sem resposta ainda (o modo sem janela espera por elas).
    pub fn pending(&self) -> usize {
        self.inbox.in_flight.load(Ordering::Relaxed)
    }

    pub fn has_work(&self) -> bool {
        !self.inbox.is_empty()
    }
}

// ------------------------------------------------------ JS ↔ PVal

pub(crate) fn to_pval(rt: &mut Runtime, v: Value, depth: usize) -> Result<PVal, Value> {
    if depth > rush_ipc::platform::MAX_PVAL_DEPTH {
        return Err(rt.type_error("valor aninhado demais"));
    }
    Ok(match v {
        Value::Undefined | Value::Null => PVal::Null,
        Value::Bool(b) => PVal::Bool(b),
        Value::Number(n) => PVal::Num(n),
        Value::String(_) => PVal::Str(rt.to_rust_string(v).map_err(|e| e.value)?),
        Value::Object(_) => {
            if let Some(b) = E::buffer_bytes(rt, v) {
                PVal::Bytes(b)
            } else if E::is_array(rt, v) {
                let items = E::array_values(rt, v);
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(to_pval(rt, it, depth + 1)?);
                }
                PVal::List(out)
            } else {
                return Err(rt.type_error("valor de plataforma inválido"));
            }
        }
        _ => return Err(rt.type_error("valor de plataforma inválido")),
    })
}

pub(crate) fn from_pval(rt: &mut Runtime, v: &PVal) -> Value {
    match v {
        PVal::Null => Value::Null,
        PVal::Bool(b) => Value::Bool(*b),
        PVal::Num(n) => Value::Number(*n),
        PVal::Str(s) => js_str(rt, s),
        PVal::Bytes(b) => E::new_uint8_array(rt, b).unwrap_or(Value::Null),
        PVal::List(l) => {
            let items: Vec<Value> = l.iter().map(|x| from_pval(rt, x)).collect();
            for &i in &items {
                rt.temp_root(i);
            }
            rt.new_array(&items)
        }
    }
}

// ------------------------------------------------------------ nativas

/// Como acordar o laço do documento quando chega resposta.
type Waker = Option<Arc<dyn Fn() + Send + Sync>>;

fn register(rt: &mut Runtime, cb: Value) -> Option<(u32, Arc<Inbox>, Waker)> {
    if !E::is_callable(rt, cb) {
        return None;
    }
    let root = rt.root(cb);
    Some(with(|s| {
        s.platform.next = s.platform.next.wrapping_add(1).max(1);
        let id = s.platform.next;
        s.platform.callbacks.insert(id, root);
        s.platform.inbox.in_flight.fetch_add(1, Ordering::Relaxed);
        (id, s.platform.inbox.clone(), s.waker.clone())
    }))
}

/// `N.platformCall(método, args, cb)`: `false` se não há porta.
fn platform_call(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(port) = with(|s| s.platform.port.clone()) else {
        return Ok(Value::Bool(false));
    };
    let method = str_arg(rt, args, 0)?;
    let a = to_pval(rt, arg(args, 1), 0)?;
    let Some((id, inbox, waker)) = register(rt, arg(args, 2)) else {
        return Err(rt.type_error("callback inválido"));
    };
    port.call(
        &method,
        a,
        Box::new(move |r| {
            inbox.in_flight.fetch_sub(1, Ordering::Relaxed);
            inbox.push(Incoming::Reply(id, r));
            if let Some(w) = waker {
                w();
            }
        }),
    );
    Ok(Value::Bool(true))
}

/// `N.permission(nome, pedir, gesto, cb)`: `false` se não há porta ou o
/// nome não é de um recurso com permissão.
fn permission(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(port) = with(|s| s.platform.port.clone()) else {
        return Ok(Value::Bool(false));
    };
    let name = str_arg(rt, args, 0)?;
    let Some(kind) = PermissionKind::from_name(&name) else {
        return Ok(Value::Bool(false));
    };
    let prompt = crate::dom::rt_bool(rt, arg(args, 1));
    let gesture = crate::dom::rt_bool(rt, arg(args, 2));
    let Some((id, inbox, waker)) = register(rt, arg(args, 3)) else {
        return Err(rt.type_error("callback inválido"));
    };
    port.permission(
        kind,
        prompt,
        gesture,
        Box::new(move |st| {
            inbox.in_flight.fetch_sub(1, Ordering::Relaxed);
            inbox.push(Incoming::Perm(id, st));
            if let Some(w) = waker {
                w();
            }
        }),
    );
    Ok(Value::Bool(true))
}

fn has_platform(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Bool(with(|s| s.platform.port.is_some())))
}

/// Bytes (array tipado, `ArrayBuffer` ou array de números) → base64.
fn b64_enc(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let b = crate::window::bytes_of(rt, arg(args, 0))?;
    let s = crate::window::base64_encode(&b);
    Ok(js_str(rt, &s))
}

/// base64 → `Uint8Array` (`null` se inválido).
fn b64_dec(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let s = str_arg(rt, args, 0)?;
    match crate::window::base64_decode(&s) {
        Some(b) => E::new_uint8_array(rt, &b),
        None => Ok(Value::Null),
    }
}

/// Empacota texto em bytes sem perder nada: `1` + UTF-8 quando o texto é
/// UTF-16 bem formado, senão `2` + UTF-16LE cru (surrogates isolados).
fn pack_text(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let units = E::string_units(rt, arg(args, 0)).unwrap_or_default();
    let b = match String::from_utf16(&units) {
        Ok(s) => {
            let mut b = Vec::with_capacity(s.len() + 1);
            b.push(1);
            b.extend_from_slice(s.as_bytes());
            b
        }
        Err(_) => {
            let mut b = Vec::with_capacity(units.len() * 2 + 1);
            b.push(2);
            for u in units {
                b.extend_from_slice(&u.to_le_bytes());
            }
            b
        }
    };
    E::new_uint8_array(rt, &b)
}

fn unpack_text(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let b = crate::window::bytes_of(rt, arg(args, 0))?;
    match b.split_first() {
        Some((2, rest)) => {
            let units: Vec<u16> = rest
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Ok(E::string_from_units(rt, units))
        }
        Some((_, rest)) => Ok(js_str(rt, &String::from_utf8_lossy(rest))),
        None => Ok(js_str(rt, "")),
    }
}

fn is_service_worker(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Bool(with(|s| s.platform.service_worker)))
}

/// `N.platformSticky(nome)`: dado que o embutidor deixou pronto.
fn platform_sticky(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let name = str_arg(rt, args, 0)?;
    let v = with(|s| s.platform.port.clone()).and_then(|p| p.sticky(&name));
    Ok(match v {
        Some(v) => from_pval(rt, &v),
        None => Value::Null,
    })
}

/// `N.evalGlobal(código, nome)`: roda um script clássico no escopo global
/// (`importScripts`). Exceções sobem para quem chamou.
fn eval_global(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let src = str_arg(rt, args, 0)?;
    let name = str_arg(rt, args, 1)?;
    rt.eval_script(&src, &name).map_err(|e| e.value)
}

/// Busca síncrona (o `importScripts` do Service Worker).
fn fetch_sync(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    let (loader, doc) = with(|s| (s.loader.clone(), s.url.href()));
    let dest = rush_engine::Destination::Script;
    let req = rush_engine::Request::subresource(&url, dest, Some(&doc));
    match loader
        .request(&req)
        .map(rush_engine::Response::into_resource)
    {
        Ok(r) if (200..300).contains(&r.status) => {
            let text = String::from_utf8_lossy(&r.body).to_string();
            let a = js_str(rt, &r.url);
            let b = js_str(rt, &text);
            Ok(rt.new_array(&[a, b]))
        }
        Ok(r) => Err(rt.type_error(&format!("importScripts: {} respondeu {}", url, r.status))),
        Err(e) => Err(rt.type_error(&format!("importScripts: {e}"))),
    }
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("platformCall", platform_call as rush_js::NativeFn, 3),
        ("permission", permission, 4),
        ("hasPlatform", has_platform, 0),
        ("b64enc", b64_enc, 1),
        ("b64dec", b64_dec, 1),
        ("packText", pack_text, 1),
        ("unpackText", unpack_text, 1),
        ("fetchSync", fetch_sync, 1),
        ("isServiceWorker", is_service_worker, 0),
        ("platformSticky", platform_sticky, 1),
        ("evalGlobal", eval_global, 2),
    ] {
        rt.define_function(n, name, f, len);
    }
}

/// Entrega respostas e eventos que chegaram (chamado em `run_tasks`).
pub(crate) fn poll(rt: &mut Runtime) {
    let inbox = with(|s| s.platform.inbox.clone());
    for _ in 0..10_000 {
        let Some(m) = inbox.pop() else { break };
        match m {
            Incoming::Reply(id, r) => {
                let Some(cb) = with(|s| s.platform.callbacks.remove(&id)) else {
                    continue;
                };
                let f = rt.rooted(cb);
                rt.unroot(cb);
                let f = rt.temp_root(f);
                let (e, v) = match &r {
                    Ok(v) => (Value::Null, from_pval(rt, v)),
                    Err(msg) => (js_str(rt, msg), Value::Undefined),
                };
                rt.temp_root(e);
                rt.temp_root(v);
                if let Err(err) = rt.call(f, Value::Undefined, &[e, v]) {
                    crate::report_error(rt, &err);
                }
            }
            Incoming::Perm(id, st) => {
                let Some(cb) = with(|s| s.platform.callbacks.remove(&id)) else {
                    continue;
                };
                let f = rt.rooted(cb);
                rt.unroot(cb);
                let f = rt.temp_root(f);
                let v = js_str(rt, st.name());
                if let Err(err) = rt.call(f, Value::Undefined, &[Value::Null, v]) {
                    crate::report_error(rt, &err);
                }
            }
            Incoming::Event(name, data) => {
                let n = js_str(rt, &name);
                rt.temp_root(n);
                let d = from_pval(rt, &data);
                rt.temp_root(d);
                crate::dom::call_hook(rt, "platform", &[n, d]);
            }
        }
        crate::checkpoint(rt);
    }
}

impl WebRuntime {
    /// Caixa de entrada da porta (para o embutidor entregar eventos de
    /// qualquer thread).
    pub fn platform_inbox(&self) -> Arc<Inbox> {
        self.st().platform.inbox.clone()
    }

    /// Evento de plataforma (IPC `PlatformEvent`) entregue agora.
    pub fn platform_event(&mut self, page: &mut Page, name: &str, data: PVal) {
        self.st().platform.inbox.push_event(name, data);
        self.run_tasks(page, std::time::Duration::from_millis(50));
    }

    /// Impressão: `beforeprint` (`true`, antes de paginar) ou `afterprint`.
    pub fn print_event(&mut self, page: &mut Page, before: bool) {
        self.platform_event(page, "page.print", PVal::Bool(before));
    }

    /// A aba ficou visível ou foi para o segundo plano (Page Visibility).
    pub fn set_visible(&mut self, page: &mut Page, visible: bool) {
        self.platform_event(page, "page.visibility", PVal::Bool(visible));
    }

    /// Roda o script de um Service Worker no escopo global. `Err` com a
    /// mensagem se a avaliação lançou (a instalação falha).
    pub fn run_worker_script(
        &mut self,
        page: &mut Page,
        src: &str,
        url: &str,
    ) -> Result<(), String> {
        let r = self.inside(page, |rt| {
            let r = rt.eval_script(src, url);
            let out = match r {
                Ok(_) => Ok(()),
                Err(e) => {
                    let msg = format!("{e}");
                    crate::report_error(rt, &e);
                    Err(msg)
                }
            };
            crate::checkpoint(rt);
            out
        });
        self.run_tasks(page, std::time::Duration::from_millis(50));
        r
    }

    /// A janela saiu (ou entrou) da tela cheia por fora da página.
    pub fn fullscreen_changed(&mut self, page: &mut Page, on: bool) {
        self.platform_event(page, "page.fullscreen", PVal::Bool(on));
    }
}
