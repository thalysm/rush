//! Rede dos scripts (`fetch`, XHR, scripts e folhas inseridos por JS): um
//! pequeno grupo de threads chama a porta `ResourceLoader` do motor e
//! devolve as respostas por um canal. O laço de eventos recolhe as
//! respostas (`poll`) e as transforma em tarefas na thread da página.
//!
//! A fila tem prioridade: `fetch`/XHR, folhas e os scripts de que o
//! documento precisa passam à frente das pré-cargas especulativas (as rotas
//! preguiçosas achadas em `import("...")`), e uma pré-carga que vira
//! necessária é promovida ([`Net::promote`]). Pedidos abortados que ainda
//! não saíram nem chegam à rede.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use rush_engine::{Request, ResourceLoader, Response};

/// Threads de rede. O carregador limita as conexões por host (6, como o
/// navegador); mais threads deixam hosts diferentes andarem juntos.
const WORKERS: usize = 8;

/// Prioridades da fila (maior primeiro).
pub(crate) const PRIO_HIGH: u8 = 3;
pub(crate) const PRIO_PRELOAD: u8 = 2;
pub(crate) const PRIO_SPECULATIVE: u8 = 1;

/// Erro de um pedido abortado antes de sair (não vai ao log).
pub(crate) const ABORTED: &str = "abortado";

pub(crate) type Waker = Arc<dyn Fn() + Send + Sync>;

struct Job {
    id: u32,
    prio: u8,
    req: Request,
    loader: Arc<dyn ResourceLoader>,
}

#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    closed: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    cv: Condvar,
    aborted: Mutex<HashSet<u32>>,
}

pub(crate) struct Done {
    pub id: u32,
    pub result: Result<Response, String>,
}

pub(crate) struct Net {
    shared: Arc<Shared>,
    workers: usize,
    done_tx: Sender<Done>,
    done_rx: Receiver<Done>,
    next_id: u32,
    /// Pedidos enviados e ainda não recolhidos.
    pub in_flight: usize,
    /// URL de cada pedido em curso (diagnóstico).
    urls: HashMap<u32, String>,
    pub waker: Arc<Mutex<Option<Waker>>>,
}

impl Drop for Net {
    fn drop(&mut self) {
        if let Ok(mut q) = self.shared.queue.lock() {
            q.closed = true;
            q.jobs.clear();
        }
        self.shared.cv.notify_all();
    }
}

impl Net {
    pub fn new() -> Net {
        let (done_tx, done_rx) = mpsc::channel();
        Net {
            shared: Arc::new(Shared {
                queue: Mutex::new(Queue::default()),
                cv: Condvar::new(),
                aborted: Mutex::new(HashSet::new()),
            }),
            workers: 0,
            done_tx,
            done_rx,
            next_id: 1,
            in_flight: 0,
            urls: HashMap::new(),
            waker: Arc::new(Mutex::new(None)),
        }
    }

    /// Começa a buscar; devolve o identificador do pedido.
    pub fn start(&mut self, req: Request, prio: u8, loader: Arc<dyn ResourceLoader>) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.in_flight += 1;
        self.urls.insert(id, req.url.clone());
        if let Some(rest) = req.url.strip_prefix("data:") {
            let _ = self.done_tx.send(Done {
                id,
                result: data_url(&req.url, rest),
            });
            return id;
        }
        if self.workers < WORKERS && self.in_flight > self.workers {
            self.spawn_worker();
        }
        if let Ok(mut q) = self.shared.queue.lock() {
            q.jobs.push(Job {
                id,
                prio,
                req,
                loader,
            });
        }
        self.shared.cv.notify_one();
        id
    }

    /// Sobe a prioridade de um pedido ainda na fila (pré-carga que virou
    /// necessária).
    pub fn promote(&mut self, url: &str) {
        if let Ok(mut q) = self.shared.queue.lock() {
            for j in q.jobs.iter_mut().filter(|j| j.req.url == url) {
                j.prio = j.prio.max(PRIO_HIGH);
            }
        }
    }

    /// URLs dos pedidos em curso (para diagnóstico).
    pub fn pending_urls(&self) -> Vec<String> {
        let mut v: Vec<(u32, String)> = self.urls.iter().map(|(k, u)| (*k, u.clone())).collect();
        v.sort();
        v.into_iter().map(|p| p.1).collect()
    }

    /// Aborta um pedido: se ainda não saiu, nem vai à rede.
    pub fn abort(&mut self, id: u32) {
        if let Ok(mut a) = self.shared.aborted.lock() {
            a.insert(id);
        }
    }

    fn spawn_worker(&mut self) {
        let shared = self.shared.clone();
        let done = self.done_tx.clone();
        let waker = self.waker.clone();
        let ok = std::thread::Builder::new()
            .name("rush-js-net".into())
            .spawn(move || loop {
                let job = {
                    let Ok(mut q) = shared.queue.lock() else {
                        return;
                    };
                    loop {
                        if q.closed {
                            return;
                        }
                        // Maior prioridade; empate: quem chegou antes.
                        let best = q
                            .jobs
                            .iter()
                            .enumerate()
                            .max_by(|a, b| a.1.prio.cmp(&b.1.prio).then(b.1.id.cmp(&a.1.id)))
                            .map(|(i, _)| i);
                        if let Some(i) = best {
                            break q.jobs.remove(i);
                        }
                        q = match shared.cv.wait(q) {
                            Ok(g) => g,
                            Err(_) => return,
                        };
                    }
                };
                let aborted = shared
                    .aborted
                    .lock()
                    .map(|mut a| a.remove(&job.id))
                    .unwrap_or(false);
                let result = if aborted {
                    Err(ABORTED.to_string())
                } else {
                    job.loader.request(&job.req)
                };
                if done.send(Done { id: job.id, result }).is_err() {
                    return;
                }
                if let Ok(w) = waker.lock() {
                    if let Some(w) = w.as_ref() {
                        w();
                    }
                }
            })
            .is_ok();
        if ok {
            self.workers += 1;
        }
    }

    /// Respostas já chegadas (sem esperar).
    pub fn poll(&mut self) -> Vec<Done> {
        let v: Vec<Done> = self.done_rx.try_iter().collect();
        self.in_flight -= v.len().min(self.in_flight);
        for d in &v {
            self.urls.remove(&d.id);
        }
        v
    }

    /// Espera até `timeout` pela próxima resposta.
    pub fn wait(&mut self, timeout: Duration) -> Option<Done> {
        if self.in_flight == 0 {
            return None;
        }
        let d = self.done_rx.recv_timeout(timeout).ok()?;
        self.in_flight -= 1;
        self.urls.remove(&d.id);
        Some(d)
    }
}

/// Resposta como o JS a vê (Fetch, "filtered response").
pub(crate) struct ScriptResponse {
    pub status: u16,
    pub status_text: String,
    pub url: String,
    /// `nome: valor\r\n...`, como `getAllResponseHeaders`.
    pub headers: String,
    pub content_type: String,
    pub body: Vec<u8>,
    pub redirected: bool,
    pub kind: &'static str,
}

/// Filtra a resposta para o JS: opaca não mostra nada; `Set-Cookie` nunca
/// aparece.
pub(crate) fn for_script(res: Response) -> ScriptResponse {
    use rush_engine::ResponseType;
    let kind = res.kind.as_str();
    match res.kind {
        ResponseType::Opaque | ResponseType::OpaqueRedirect => ScriptResponse {
            status: 0,
            status_text: String::new(),
            url: if res.kind == ResponseType::Opaque {
                String::new()
            } else {
                res.url
            },
            headers: String::new(),
            content_type: String::new(),
            body: Vec::new(),
            redirected: false,
            kind,
        },
        ResponseType::Basic | ResponseType::Cors => {
            let mut headers = String::new();
            for (k, v) in &res.headers {
                let k = k.to_ascii_lowercase();
                if k == "set-cookie" || k == "set-cookie2" {
                    continue;
                }
                headers.push_str(&k);
                headers.push_str(": ");
                headers.push_str(v);
                headers.push_str("\r\n");
            }
            ScriptResponse {
                status: res.status,
                status_text: res.status_text.clone(),
                content_type: res.content_type(),
                url: res.url,
                headers,
                body: res.body,
                redirected: res.redirected,
                kind,
            }
        }
    }
}

fn data_url(full: &str, rest: &str) -> Result<Response, String> {
    let (meta, data) = rest.split_once(',').ok_or("data: URL inválida")?;
    let mime = meta.split(';').next().unwrap_or("").to_string();
    let body = if meta.ends_with(";base64") {
        crate::window::base64_decode(&crate::url::percent_decode(data)).ok_or("base64 inválido")?
    } else {
        crate::url::percent_decode_bytes(data.as_bytes())
    };
    let ct = if mime.is_empty() {
        "text/plain;charset=US-ASCII".to_string()
    } else {
        mime
    };
    Ok(Response {
        url: full.to_string(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-type".into(), ct)],
        body,
        ..Response::default()
    })
}
