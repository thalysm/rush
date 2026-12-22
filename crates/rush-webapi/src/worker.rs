//! Web Workers (`new Worker(url)`): cada um é um [`WebRuntime`] numa thread
//! própria, sobre um documento vazio, com o prelúdio em modo de worker
//! (`enterDedicatedWorker` em messages.js). Assim o worker tem as mesmas
//! APIs da página que fazem sentido lá: `fetch`, Streams, `crypto`, Blob,
//! WebSocket, `OffscreenCanvas`...

use std::sync::{mpsc, Arc};
use std::time::Duration;

use rush_engine::{Page, ResourceLoader};
use rush_js::{Runtime, Value};

use crate::dom::{arg, call_hook, js_str, num_arg, rt_bool, str_arg, R};
use crate::state::with;
use crate::{Options, WebRuntime};

pub(crate) enum WorkerIn {
    /// Mensagem no formato de `Link` (messages.js).
    Msg(String),
    /// Chegou algo da rede: há tarefa nova.
    Wake,
    Terminate,
}

pub(crate) enum WorkerOut {
    Msg(String),
    /// `[mensagem, arquivo, linha, coluna]` em JSON.
    Error(String),
    Log(String),
    Closed,
}

/// Um worker visto pela página. Largar encerra a thread.
pub(crate) struct WorkerHost {
    tx: mpsc::Sender<WorkerIn>,
    rx: mpsc::Receiver<WorkerOut>,
}

impl Drop for WorkerHost {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkerIn::Terminate);
    }
}

type Waker = Arc<dyn Fn() + Send + Sync>;

/// O lado do worker: por onde ele fala com quem o criou.
#[derive(Clone)]
pub(crate) struct Side {
    tx: mpsc::Sender<WorkerOut>,
    waker: Option<Waker>,
    name: String,
    closed: bool,
    /// O módulo de entrada ainda não rodou: as mensagens esperam.
    starting: bool,
}

impl Side {
    fn send(&self, m: WorkerOut) {
        let _ = self.tx.send(m);
        if let Some(w) = &self.waker {
            w();
        }
    }
}

fn load(loader: &dyn ResourceLoader, url: &str) -> Result<(String, String), String> {
    let r = match rush_engine::blob::resource(url) {
        Some(r) => r?,
        None => loader.fetch_subresource(url)?,
    };
    if !(200..300).contains(&r.status) {
        return Err(format!("HTTP {}", r.status));
    }
    Ok((String::from_utf8_lossy(&r.body).into_owned(), r.url))
}

fn run(
    url: String,
    module: bool,
    side: Side,
    rx: mpsc::Receiver<WorkerIn>,
    wake: Waker,
    loader: Arc<dyn ResourceLoader>,
    mut hold: Option<rush_engine::blob::Hold>,
) {
    let source = if module {
        Ok((String::new(), url.clone()))
    } else {
        load(&*loader, &url)
    };
    let (src, name) = match source {
        Ok(s) => s,
        Err(e) => {
            side.send(WorkerOut::Log(format!("[worker] {url}: {e}")));
            side.send(WorkerOut::Error("[null]".into()));
            return;
        }
    };
    let mut page = Page::from_html(&url, "<!doctype html>", &*loader);
    let log = side.clone();
    let opts = Options {
        log: Some(Box::new(move |m| log.send(WorkerOut::Log(m.to_string())))),
        ..Options::default()
    };
    let mut web =
        crate::WarmRuntime::with_worker(&page.url, loader, opts, Some(side)).adopt(&mut page);
    web.set_waker(wake);
    if module {
        web.inside(&mut page, |rt| {
            let u = js_str(rt, &url);
            call_hook(rt, "workerModule", &[u]);
            crate::checkpoint(rt);
        });
    } else {
        let _ = web.run_worker_script(&mut page, &src, &name);
    }
    let mut waiting: Vec<String> = Vec::new();
    loop {
        web.run_tasks(&mut page, Duration::from_millis(50));
        web.run_timers(&mut page);
        web.run_animation_frame(&mut page);
        let (closed, starting) = web
            .st()
            .worker_side
            .as_ref()
            .map_or((true, false), |s| (s.closed, s.starting));
        if closed {
            return;
        }
        if !starting {
            drop(hold.take());
            for m in std::mem::take(&mut waiting) {
                receive(&mut web, &mut page, &m);
            }
        }
        let more = !web.st().tasks.is_empty();
        let wait = match web.next_wake_time() {
            _ if more => Duration::ZERO,
            Some(t) => Duration::from_secs_f64(((t - web.now()) / 1000.0).clamp(0.0, 60.0)),
            None => Duration::from_secs(60),
        };
        let mut next = rx.recv_timeout(wait).ok();
        while let Some(m) = next {
            match m {
                WorkerIn::Msg(m) => waiting.push(m),
                WorkerIn::Wake => {}
                WorkerIn::Terminate => return,
            }
            next = rx.try_recv().ok();
        }
    }
}

fn receive(web: &mut WebRuntime, page: &mut Page, m: &str) {
    web.inside(page, |rt| {
        let m = js_str(rt, m);
        call_hook(rt, "workerReceive", &[m]);
        crate::checkpoint(rt);
    });
}

fn spawn(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    let module = rt_bool(rt, arg(args, 1));
    let name = str_arg(rt, args, 2)?;
    let id = with(|s| {
        s.next_worker += 1;
        let id = s.next_worker;
        let (in_tx, in_rx) = mpsc::channel();
        let (out_tx, out_rx) = mpsc::channel();
        let side = Side {
            tx: out_tx,
            waker: s.waker.clone(),
            name,
            closed: false,
            starting: module,
        };
        // A página costuma revogar a URL logo depois de criar o worker.
        let hold = rush_engine::blob::hold(&url);
        let loader = s.loader.clone();
        let wake_tx = std::sync::Mutex::new(in_tx.clone());
        let wake: Waker = Arc::new(move || {
            if let Ok(t) = wake_tx.lock() {
                let _ = t.send(WorkerIn::Wake);
            }
        });
        let end = side.clone();
        let spawned = std::thread::Builder::new()
            .name("rush-worker".into())
            .stack_size(16 << 20)
            .spawn(move || {
                rush_js::set_stack_budget(12 << 20);
                run(url, module, side, in_rx, wake, loader, hold);
                end.send(WorkerOut::Closed);
            });
        if let Err(e) = spawned {
            s.log(&format!("[worker] não iniciou: {e}"));
        }
        s.workers.insert(
            id,
            WorkerHost {
                tx: in_tx,
                rx: out_rx,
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
    with(|s| s.workers.remove(&id));
    Ok(Value::Undefined)
}

// ------------------------------------------------------- lado do worker

fn worker_name(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    match with(|s| s.worker_side.as_ref().map(|w| w.name.clone())) {
        Some(n) => Ok(js_str(rt, &n)),
        None => Ok(Value::Null),
    }
}

fn post(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let m = str_arg(rt, args, 0)?;
    with(|s| {
        if let Some(w) = &s.worker_side {
            w.send(WorkerOut::Msg(m));
        }
    });
    Ok(Value::Undefined)
}

fn post_error(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let m = str_arg(rt, args, 0)?;
    with(|s| {
        if let Some(w) = &s.worker_side {
            w.send(WorkerOut::Error(m));
        }
    });
    Ok(Value::Undefined)
}

fn started(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    with(|s| {
        if let Some(w) = &mut s.worker_side {
            w.starting = false;
        }
    });
    Ok(Value::Undefined)
}

fn close(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    with(|s| {
        if let Some(w) = &mut s.worker_side {
            w.closed = true;
        }
    });
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("workerSpawn", spawn as rush_js::NativeFn, 3),
        ("workerSend", send, 2),
        ("workerTerminate", terminate, 1),
        ("workerName", worker_name, 0),
        ("workerPost", post, 1),
        ("workerError", post_error, 1),
        ("workerClose", close, 0),
        ("workerStarted", started, 0),
    ] {
        rt.define_function(n, name, f, len);
    }
}

/// Entrega na página o que os workers mandaram.
pub(crate) fn poll(rt: &mut Runtime) {
    let events: Vec<(u32, WorkerOut)> = with(|s| {
        let mut out = Vec::new();
        let mut logs = Vec::new();
        let mut closed = Vec::new();
        for (&id, w) in &s.workers {
            while let Ok(ev) = w.rx.try_recv() {
                match ev {
                    WorkerOut::Closed => closed.push(id),
                    WorkerOut::Log(m) => logs.push(m),
                    ev => out.push((id, ev)),
                }
            }
        }
        for id in closed {
            s.workers.remove(&id);
        }
        for m in logs {
            s.log(&m);
        }
        out
    });
    for (id, ev) in events {
        let (kind, payload) = match ev {
            WorkerOut::Msg(m) => ("message", m),
            WorkerOut::Error(e) => ("error", e),
            _ => continue,
        };
        let k = js_str(rt, kind);
        let p = js_str(rt, &payload);
        call_hook(rt, "workerDispatch", &[Value::Number(id as f64), k, p]);
        crate::checkpoint(rt);
    }
}
