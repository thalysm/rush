//! Web Workers (`new Worker(url)`) executando `rush-js` em thread dedicada.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use rush_engine::ResourceLoader;
use rush_js::embed as E;
use rush_js::{Runtime, Value};

use crate::dom::{arg, call_hook, js_str, num_arg, str_arg, to_str, R};
use crate::state::with;
use crate::window::{bytes_of, bytes_value, fill_os_random};

pub(crate) enum WorkerIn {
    Msg(String),
    Terminate,
}

pub(crate) enum WorkerOut {
    Msg(String),
    Error(String),
    Closed,
}

pub(crate) struct WorkerHost {
    pub tx: mpsc::Sender<WorkerIn>,
    pub rx: mpsc::Receiver<WorkerOut>,
    pub alive: Arc<AtomicBool>,
}

struct WorkerState {
    tx: mpsc::Sender<WorkerOut>,
    waker: Option<Arc<dyn Fn() + Send + Sync>>,
    loader: Arc<dyn ResourceLoader>,
    base_url: String,
    start: Instant,
    closed: bool,
    timers: Vec<(u32, Instant, Option<u64>, rush_js::Root)>,
    next_timer: u32,
}

thread_local! {
    static WST: std::cell::RefCell<Option<WorkerState>> = const { std::cell::RefCell::new(None) };
}

fn with_w<R>(f: impl FnOnce(&mut WorkerState) -> R) -> R {
    WST.with(|c| {
        let mut g = c.borrow_mut();
        f(g.as_mut().expect("worker state"))
    })
}

fn wake() {
    let w = with_w(|s| s.waker.clone());
    if let Some(w) = w {
        w();
    }
}

fn send_out(ev: WorkerOut) {
    with_w(|s| {
        let _ = s.tx.send(ev);
    });
    wake();
}

const WORKER_PRELUDE: &str = r#"
(function (G) {
  G.self = G;
  var listeners = { message: [], error: [] };
  G.onmessage = null;
  G.onerror = null;
  G.addEventListener = function (t, fn) {
    if (typeof fn === 'function' && listeners[t]) listeners[t].push(fn);
  };
  G.removeEventListener = function (t, fn) {
    if (!listeners[t]) return;
    listeners[t] = listeners[t].filter(function (f) { return f !== fn; });
  };
  G.postMessage = function (data) {
    N.post(JSON.stringify(data === undefined ? null : data));
  };
  G.close = function () { N.close(); };
  G.importScripts = function () {
    for (var i = 0; i < arguments.length; i++) N.importScript(String(arguments[i]));
  };
  G.atob = function (s) { return N.atob(String(s)); };
  G.btoa = function (s) { return N.btoa(String(s)); };
  G.setTimeout = function (fn, ms) {
    if (typeof fn === 'string') fn = Function(fn);
    return N.timer(fn, Number(ms) || 0, false);
  };
  G.setInterval = function (fn, ms) {
    if (typeof fn === 'string') fn = Function(fn);
    return N.timer(fn, Math.max(1, Number(ms) || 1), true);
  };
  G.clearTimeout = G.clearInterval = function (id) { N.clearTimer(Number(id) || 0); };
  G.crypto = {
    getRandomValues: function (a) {
      var per = a.BYTES_PER_ELEMENT || 1;
      var b = N.rand(a.length * per);
      for (var i = 0; i < a.length; i++) {
        var v = 0;
        for (var j = per - 1; j >= 0; j--) v = v * 256 + b[i * per + j];
        a[i] = v;
      }
      return a;
    },
    randomUUID: function () {
      var b = N.rand(16);
      b[6] = (b[6] & 15) | 64;
      b[8] = (b[8] & 63) | 128;
      var h = b.map(function (x) { return (x + 256).toString(16).slice(1); }).join('');
      return h.slice(0, 8) + '-' + h.slice(8, 12) + '-' + h.slice(12, 16) + '-' + h.slice(16, 20) + '-' + h.slice(20);
    }
  };
  G.performance = { now: function () { return N.now(); } };
  G.TextEncoder = function TextEncoder() {};
  G.TextEncoder.prototype.encode = function (s) { return new Uint8Array(N.encode(s == null ? '' : String(s))); };
  G.TextDecoder = function TextDecoder() {};
  G.TextDecoder.prototype.decode = function (b) { return N.decode(b); };
  G.__dispatchMsg = function (raw) {
    var ev = { type: 'message', data: JSON.parse(raw), origin: '' };
    if (typeof G.onmessage === 'function') G.onmessage.call(G, ev);
    listeners.message.slice().forEach(function (fn) { fn.call(G, ev); });
  };
})(globalThis);
"#;

fn w_post(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let json = str_arg(rt, args, 0)?;
    send_out(WorkerOut::Msg(json));
    Ok(Value::Undefined)
}

fn w_close(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    with_w(|s| s.closed = true);
    Ok(Value::Undefined)
}

fn w_now(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    let ms = with_w(|s| s.start.elapsed().as_secs_f64() * 1000.0);
    Ok(Value::Number(ms))
}

fn w_rand(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = num_arg(rt, args, 0)?.clamp(0.0, 65536.0) as usize;
    let mut b = vec![0u8; n];
    let _ = fill_os_random(&mut b);
    Ok(bytes_value(rt, &b))
}

fn w_encode(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let s = str_arg(rt, args, 0)?;
    Ok(bytes_value(rt, s.as_bytes()))
}

fn w_decode(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let b = bytes_of(rt, arg(args, 0))?;
    Ok(js_str(rt, &String::from_utf8_lossy(&b)))
}

fn w_timer(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let f = arg(args, 0);
    if !E::is_callable(rt, f) {
        return Ok(Value::Number(0.0));
    }
    let ms = num_arg(rt, args, 1)?.max(0.0) as u64;
    let repeat = crate::dom::rt_bool(rt, arg(args, 2));
    let root = rt.root(f);
    let id = with_w(|s| {
        s.next_timer += 1;
        let id = s.next_timer;
        s.timers.push((
            id,
            Instant::now() + Duration::from_millis(ms),
            repeat.then_some(ms.max(1)),
            root,
        ));
        id
    });
    Ok(Value::Number(id as f64))
}

fn w_clear_timer(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let drop_roots: Vec<rush_js::Root> = with_w(|s| {
        let mut rm = Vec::new();
        s.timers.retain(|t| {
            if t.0 == id {
                rm.push(t.3);
                false
            } else {
                true
            }
        });
        rm
    });
    for r in drop_roots {
        rt.unroot(r);
    }
    Ok(Value::Undefined)
}

fn w_import_script(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let rel = str_arg(rt, args, 0)?;
    let (base, loader) = with_w(|s| (s.base_url.clone(), s.loader.clone()));
    let abs = loader.resolve(&base, &rel).unwrap_or(rel);
    let res = loader
        .fetch_subresource(&abs)
        .map_err(|e| rt.type_error(&e))?;
    let code = String::from_utf8_lossy(&res.body).into_owned();
    rt.eval_script(&code, &abs).map_err(|e| e.value)
}

fn decode_data_url(u: &str) -> Option<String> {
    let rest = u.strip_prefix("data:")?;
    let (meta, body) = rest.split_once(',')?;
    if meta.ends_with(";base64") {
        let bytes = crate::window::base64_decode(body)?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        Some(percent_decode(body))
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (
                (b[i + 1] as char).to_digit(16),
                (b[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn run_worker(
    url: String,
    inline_src: Option<String>,
    rx: mpsc::Receiver<WorkerIn>,
    tx: mpsc::Sender<WorkerOut>,
    waker: Option<Arc<dyn Fn() + Send + Sync>>,
    alive: Arc<AtomicBool>,
    loader: Arc<dyn ResourceLoader>,
) {
    let last_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut rt = Runtime::new();
    let err_slot = last_err.clone();
    rt.set_exception_handler(move |rt, e| {
        let msg = rt
            .to_rust_string(e.value)
            .unwrap_or_else(|_| "Worker error".into());
        if let Ok(mut g) = err_slot.lock() {
            *g = Some(msg);
        }
    });
    let n_obj = rt.new_object();
    for (name, f, len) in [
        ("post", w_post as rush_js::NativeFn, 1),
        ("close", w_close, 0),
        ("now", w_now, 0),
        ("rand", w_rand, 1),
        ("encode", w_encode, 1),
        ("decode", w_decode, 1),
        ("timer", w_timer, 3),
        ("clearTimer", w_clear_timer, 1),
        ("importScript", w_import_script, 1),
    ] {
        rt.define_function(n_obj, name, f, len);
    }
    let g = rt.global();
    E::define_value(&mut rt, g, "N", n_obj, false);
    WST.with(|c| {
        *c.borrow_mut() = Some(WorkerState {
            tx: tx.clone(),
            waker: waker.clone(),
            loader: loader.clone(),
            base_url: url.clone(),
            start: Instant::now(),
            closed: false,
            timers: Vec::new(),
            next_timer: 0,
        });
    });

    if rt.install_extras().is_err() || rt.eval_script(WORKER_PRELUDE, "rush:worker.js").is_err() {
        let _ = tx.send(WorkerOut::Closed);
        alive.store(false, Ordering::Release);
        return;
    }
    // A loja de wasm vive enquanto a thread do worker.
    let _wasm = crate::wasm::install(&mut rt);

    let source = if let Some(s) = inline_src {
        Ok(s)
    } else if let Some(d) = decode_data_url(&url) {
        Ok(d)
    } else {
        loader
            .fetch_subresource(&url)
            .map(|r| String::from_utf8_lossy(&r.body).into_owned())
    };
    match source {
        Ok(code) => {
            if rt.eval_script(&code, &url).is_err() {
                let msg = last_err
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take())
                    .unwrap_or_else(|| "Worker script error".into());
                send_out(WorkerOut::Error(msg));
            }
        }
        Err(e) => {
            send_out(WorkerOut::Error(e));
            let _ = tx.send(WorkerOut::Closed);
            alive.store(false, Ordering::Release);
            return;
        }
    }

    loop {
        if with_w(|s| s.closed) || !alive.load(Ordering::Acquire) {
            break;
        }
        let next_wait = with_w(|s| {
            s.timers
                .iter()
                .map(|t| t.1.saturating_duration_since(Instant::now()))
                .min()
                .unwrap_or(Duration::from_millis(50))
        });
        match rx.recv_timeout(next_wait.min(Duration::from_millis(50))) {
            Ok(WorkerIn::Msg(json)) => {
                let f = rt
                    .get(rt.global(), "__dispatchMsg")
                    .unwrap_or(Value::Undefined);
                if E::is_callable(&rt, f) {
                    let arg = rt.new_string(&json);
                    if rt.call(f, Value::Undefined, &[arg]).is_err() {
                        let msg = last_err
                            .lock()
                            .ok()
                            .and_then(|mut g| g.take())
                            .unwrap_or_else(|| "Worker handler error".into());
                        send_out(WorkerOut::Error(msg));
                    }
                }
                rt.run_microtasks();
            }
            Ok(WorkerIn::Terminate) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        // Dispara timers vencidos do worker.
        let now = Instant::now();
        let due: Vec<(u32, rush_js::Root, bool)> = with_w(|s| {
            let mut run = Vec::new();
            let mut keep = Vec::new();
            for (id, at, iv, r) in s.timers.drain(..) {
                if at <= now {
                    run.push((id, r, iv.is_none()));
                    if let Some(ms) = iv {
                        keep.push((id, now + Duration::from_millis(ms), Some(ms), r));
                    }
                } else {
                    keep.push((id, at, iv, r));
                }
            }
            s.timers = keep;
            run
        });
        for (_, r, once) in due {
            let cb = rt.rooted(r);
            if once {
                rt.unroot(r);
            }
            if E::is_callable(&rt, cb) && rt.call(cb, Value::Undefined, &[]).is_err() {
                let msg = last_err
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take())
                    .unwrap_or_else(|| "Worker timer error".into());
                send_out(WorkerOut::Error(msg));
            }
            rt.run_microtasks();
        }
    }
    alive.store(false, Ordering::Release);
    let _ = tx.send(WorkerOut::Closed);
    WST.with(|c| *c.borrow_mut() = None);
}

fn spawn(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let raw_url = str_arg(rt, args, 0)?;
    let inline = {
        let v = arg(args, 1);
        if v.is_nullish() {
            None
        } else {
            Some(to_str(rt, v)?)
        }
    };
    let id = with(|s| {
        s.next_worker += 1;
        let id = s.next_worker;
        let resolved = if inline.is_some() || raw_url.starts_with("data:") {
            raw_url
        } else {
            s.loader.resolve(&s.base_url(), &raw_url).unwrap_or(raw_url)
        };
        let (in_tx, in_rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));
        let alive_t = alive.clone();
        let waker = s.waker.clone();
        let loader = s.loader.clone();
        std::thread::spawn(move || {
            run_worker(resolved, inline, in_rx, out_tx, waker, alive_t, loader)
        });
        s.workers.insert(
            id,
            WorkerHost {
                tx: in_tx,
                rx: out_rx,
                alive,
            },
        );
        id
    });
    Ok(Value::Number(id as f64))
}

fn send(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let json = str_arg(rt, args, 1)?;
    with(|s| {
        if let Some(w) = s.workers.get(&id) {
            let _ = w.tx.send(WorkerIn::Msg(json));
        }
    });
    Ok(Value::Undefined)
}

fn terminate(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    with(|s| {
        if let Some(w) = s.workers.remove(&id) {
            w.alive.store(false, Ordering::Release);
            let _ = w.tx.send(WorkerIn::Terminate);
        }
    });
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("workerSpawn", spawn as rush_js::NativeFn, 2),
        ("workerSend", send, 2),
        ("workerTerminate", terminate, 1),
    ] {
        rt.define_function(n, name, f, len);
    }
}

/// Drena mensagens/erros dos Web Workers e entrega na thread da página.
pub(crate) fn poll(rt: &mut Runtime) {
    let events: Vec<(u32, WorkerOut)> = with(|s| {
        let mut out = Vec::new();
        let mut closed = Vec::new();
        for (&id, w) in &mut s.workers {
            while let Ok(ev) = w.rx.try_recv() {
                if matches!(ev, WorkerOut::Closed) {
                    closed.push(id);
                } else {
                    out.push((id, ev));
                }
            }
        }
        for id in closed {
            s.workers.remove(&id);
        }
        out
    });
    for (id, ev) in events {
        let (kind, payload) = match ev {
            WorkerOut::Msg(m) => ("message", m),
            WorkerOut::Error(e) => ("error", e),
            WorkerOut::Closed => continue,
        };
        let k = js_str(rt, kind);
        let p = js_str(rt, &payload);
        call_hook(rt, "workerDispatch", &[Value::Number(id as f64), k, p]);
    }
}

/// Mapa opcional de blobs criados por JS.
#[allow(dead_code)]
fn _keep_hashmap(_: &HashMap<u32, WorkerHost>) {}
