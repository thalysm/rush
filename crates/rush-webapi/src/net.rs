//! Rede dos scripts (`fetch`, XHR, `EventSource`, `WebSocket`, scripts e
//! folhas inseridos por JS): threads ([`Crew`]) chamam a porta
//! `ResourceLoader` do motor e devolvem as respostas por um canal. O laço de
//! eventos recolhe o que chegou (`poll`) e transforma em tarefas na thread
//! da página.
//!
//! A fila tem prioridade: `fetch`/XHR, folhas e os scripts de que o
//! documento precisa passam à frente das pré-cargas especulativas (as rotas
//! preguiçosas achadas em `import("...")`), e uma pré-carga que vira
//! necessária é promovida ([`Net::promote`]). Pedidos abortados que ainda
//! não saíram nem chegam à rede.
//!
//! `fetch` recebe o corpo em fluxo ([`Net::start_stream`]): o cabeçalho
//! resolve a promessa e os pedaços vêm depois, cada um guardado aqui (o JS
//! recebe só o id) até alguém pedir os bytes ou o texto. Assim
//! `response.text()` decodifica tudo de uma vez no lado Rust, e
//! `response.body.getReader()` vê os pedaços à medida que chegam. O que
//! ninguém consome segura a rede ([`Backlog`]).
//!
//! WebSockets ([`Net::open_socket`]) entregam os eventos pelo mesmo canal;
//! não contam como pedido em curso (a página não fica "carregando" por
//! causa de um socket aberto).

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rush_engine::crew::{Crew, Turn};
use rush_engine::{
    BodySink, Destination, Encoding, Request, ResourceLoader, Response, ResponseType, SocketEvent,
    SocketHandle, SocketRequest,
};
use rush_js::embed as E;
use rush_js::{Root, Runtime, Value};

use crate::backlog::{self, Added, Backlog};
use crate::dom::{arg, js_str, num_arg, str_arg, to_str, R};
use crate::state::{with, Purpose, State, Task};

/// Pedidos em curso ao mesmo tempo. O carregador limita as conexões por
/// servidor; aqui cada pedido só precisa de uma thread que espere.
const WORKERS: usize = 256;

/// Quantos de uma origem (fora os que já estão recebendo o corpo).
/// Especulativos deixam vaga para o que a página precisa agora.
fn per_origin(prio: u8) -> usize {
    match prio {
        PRIO_HIGH => 32,
        _ => 6,
    }
}

/// Pedaços seguidos do mesmo corpo viram um só até este tamanho: uma tarefa
/// por pedaço do soquete deixaria o corpo tão lento quanto o JS.
const JOIN: usize = 1 << 20;

/// Prioridades da fila (maior primeiro).
pub(crate) const PRIO_HIGH: u8 = 3;
pub(crate) const PRIO_PRELOAD: u8 = 2;
pub(crate) const PRIO_SPECULATIVE: u8 = 1;

/// Erro de um pedido abortado antes de sair (não vai ao log).
pub(crate) const ABORTED: &str = "abortado";

pub(crate) type Waker = Arc<dyn Fn() + Send + Sync>;

struct Job {
    id: u32,
    req: Request,
    loader: Arc<dyn ResourceLoader>,
    stream: bool,
    /// Um script clássico: vale aprontar o código antes de entregá-lo.
    classic: bool,
    encoding: &'static Encoding,
}

/// Uma folha pronta para valer em qualquer lugar: o que ela importa no lugar
/// dos `@import` e as `url()` absolutas.
fn whole_sheet(mut r: Response, job: &Job) -> Response {
    if !(200..300).contains(&r.status) {
        return r;
    }
    let css = rush_engine::decode_in(&r.body, &r.content_type(), Some(job.encoding)).0;
    let page = job.req.referrer.as_deref().unwrap_or(&r.url);
    r.body = rush_engine::css::flatten(&css, &r.url, page, job.loader.as_ref()).into_bytes();
    r.headers.retain(|(k, _)| k != "content-type");
    r.headers
        .push(("content-type".into(), "text/css; charset=utf-8".into()));
    r
}

/// Resposta inteira de um pedido.
pub(crate) struct Done {
    pub id: u32,
    pub result: Result<Response, String>,
}

/// Parte de uma resposta em fluxo.
pub(crate) enum Part {
    /// Cabeçalho (corpo vazio).
    Head(Response),
    Data(Vec<u8>),
    /// Fim (ou falha, antes ou depois do cabeçalho).
    End(Result<(), String>),
}

/// O que chega da rede.
pub(crate) enum Event {
    Done(Done),
    Part(u32, Part),
    Socket(u32, SocketEvent),
}

/// O que um callback de fluxo/socket recebe (ver [`run_feed`]).
pub(crate) enum Feed {
    Head(Response),
    /// Id do pedaço guardado e o tamanho.
    Data(u32, usize),
    End,
    Error(String),
    Socket(SocketEvent),
}

pub(crate) struct Net {
    crew: Arc<Crew<String, Job>>,
    backlog: Arc<Backlog>,
    done_tx: Sender<Event>,
    done_rx: Receiver<Event>,
    next_id: u32,
    /// Pedidos enviados e ainda não terminados.
    pub in_flight: usize,
    /// Codificação do documento: a das folhas e scripts que não dizem a sua.
    pub encoding: &'static Encoding,
    /// URL de cada pedido em curso (diagnóstico).
    urls: HashMap<u32, String>,
    pub waker: Arc<Mutex<Option<Waker>>>,
    /// Pedidos em curso que se interrompem quando a página acaba (os envios
    /// vão até o fim).
    droppable: HashSet<u32>,
    /// Pedaços de corpo à espera do JS: id → (pedido, bytes).
    chunks: HashMap<u32, (u32, Vec<u8>)>,
    next_chunk: u32,
    sockets: HashMap<u32, Arc<dyn SocketHandle>>,
}

impl Drop for Net {
    fn drop(&mut self) {
        self.crew.close();
        self.backlog.close();
        for id in self.droppable.drain() {
            self.backlog.abort(id);
        }
        for s in self.sockets.values() {
            s.close(1001, "");
        }
    }
}

fn wake(waker: &Mutex<Option<Waker>>) {
    if let Ok(w) = waker.lock() {
        if let Some(w) = w.as_ref() {
            w();
        }
    }
}

/// O canal até a thread da página.
struct Out {
    tx: Sender<Event>,
    waker: Arc<Mutex<Option<Waker>>>,
    backlog: Arc<Backlog>,
}

impl Out {
    fn send(&self, e: Event) -> bool {
        let ok = self.tx.send(e).is_ok();
        wake(&self.waker);
        ok
    }
}

/// Recebe as partes de um pedido e as passa adiante (`fetch`) ou junta.
struct Sink<'a> {
    id: u32,
    out: &'a Out,
    turn: &'a Turn<String, Job>,
    whole: Option<Response>,
    too_big: bool,
}

impl BodySink for Sink<'_> {
    fn head(&mut self, resp: &Response) -> bool {
        // O servidor respondeu: não é ele que prende a origem.
        self.turn.loosen();
        if self.out.backlog.is_aborted(self.id) {
            return false;
        }
        if let Some(w) = &mut self.whole {
            *w = resp.clone();
        } else if !self
            .out
            .send(Event::Part(self.id, Part::Head(resp.clone())))
        {
            return false;
        }
        // Resposta opaca: o JS não vê o corpo, então nem o lê.
        !matches!(
            resp.kind,
            ResponseType::Opaque | ResponseType::OpaqueRedirect
        )
    }

    fn data(&mut self, chunk: &[u8]) -> bool {
        if let Some(w) = &mut self.whole {
            self.too_big = w.body.len() + chunk.len() > backlog::WHOLE;
            if self.too_big || self.out.backlog.is_aborted(self.id) {
                return false;
            }
            w.body.extend_from_slice(chunk);
            return true;
        }
        let added = self.out.backlog.add(self.id, chunk.len());
        self.too_big = added == Added::TooBig;
        added == Added::Yes
            && self
                .out
                .send(Event::Part(self.id, Part::Data(chunk.to_vec())))
    }

    fn on_cancel(&mut self, stop: Box<dyn Fn() + Send>) {
        self.out.backlog.on_abort(self.id, stop);
    }
}

/// Faz um pedido, numa thread da rede.
fn run(out: &Out, turn: &Turn<String, Job>, job: Job) {
    let id = job.id;
    let mut sink = Sink {
        id,
        out,
        turn,
        // XHR e afins querem a resposta inteira, mas podem desistir dela no
        // meio como o `fetch`.
        whole: (!job.stream).then(Response::default),
        too_big: false,
    };
    let mut res = Ok(());
    let mut other = None;
    if out.backlog.is_aborted(id) {
        res = Err(ABORTED.to_string());
    } else if job.stream || job.req.destination == Destination::Fetch {
        res = job.loader.request_streaming(&job.req, &mut sink);
    } else {
        let r = job.loader.request(&job.req);
        other = Some(match job.req.destination {
            Destination::Style => r.map(|r| whole_sheet(r, &job)),
            Destination::Script if job.classic => {
                if let Some(r) = r.as_ref().ok().filter(|r| r.ok()) {
                    let page = Some(job.encoding);
                    let src = rush_engine::decode_in(&r.body, &r.content_type(), page).0;
                    job.loader.prepare_code(&src);
                }
                r
            }
            _ => r,
        });
    }
    if sink.too_big {
        res = Err(backlog::TOO_BIG.into());
    }
    if out.backlog.finish(id) {
        res = Err(ABORTED.into());
    }
    out.send(match (other, sink.whole) {
        (Some(result), _) => Event::Done(Done { id, result }),
        (None, Some(w)) => Event::Done(Done {
            id,
            result: res.map(|()| w),
        }),
        (None, None) => Event::Part(id, Part::End(res)),
    });
}

impl Net {
    pub fn new() -> Net {
        let (done_tx, done_rx) = mpsc::channel();
        let waker = Arc::new(Mutex::new(None));
        let backlog = Arc::new(Backlog::default());
        let out = Out {
            tx: done_tx.clone(),
            waker: waker.clone(),
            backlog: backlog.clone(),
        };
        Net {
            crew: Crew::new("rush-js-net", WORKERS, per_origin, move |turn, job| {
                run(&out, turn, job)
            }),
            backlog,
            done_tx,
            done_rx,
            next_id: 1,
            in_flight: 0,
            encoding: &rush_engine::encoding::UTF_8,
            urls: HashMap::new(),
            waker,
            droppable: HashSet::new(),
            chunks: HashMap::new(),
            next_chunk: 1,
            sockets: HashMap::new(),
        }
    }

    fn new_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Começa a buscar (resposta inteira); devolve o id do pedido.
    pub fn start(&mut self, req: Request, prio: u8, loader: Arc<dyn ResourceLoader>) -> u32 {
        self.enqueue(req, prio, loader, false, false)
    }

    /// Como [`Net::start`], para um script clássico: ele chega com o código
    /// já compilado.
    pub fn start_script(&mut self, req: Request, prio: u8, loader: Arc<dyn ResourceLoader>) -> u32 {
        self.enqueue(req, prio, loader, false, true)
    }

    /// Começa a buscar entregando o corpo em fluxo ([`Part`]).
    pub fn start_stream(&mut self, req: Request, prio: u8, loader: Arc<dyn ResourceLoader>) -> u32 {
        self.enqueue(req, prio, loader, true, false)
    }

    fn enqueue(
        &mut self,
        req: Request,
        prio: u8,
        loader: Arc<dyn ResourceLoader>,
        stream: bool,
        classic: bool,
    ) -> u32 {
        let id = self.new_id();
        self.in_flight += 1;
        self.urls.insert(id, req.url.clone());
        // `data:` e `blob:` se respondem daqui mesmo.
        let local = match req.url.strip_prefix("data:") {
            Some(rest) => {
                let ok = match loader.policy() {
                    Some(p) => rush_engine::may_request(&p, &req),
                    None => Ok(()),
                };
                Some(ok.and_then(|()| data_url(&req.url, rest)))
            }
            None => rush_engine::blob::response(&req.url),
        };
        if let Some(result) = local {
            let tx = &self.done_tx;
            if stream {
                let _ = match result {
                    Ok(mut r) => {
                        let body = std::mem::take(&mut r.body);
                        let _ = tx.send(Event::Part(id, Part::Head(r)));
                        self.backlog.want_all(id);
                        if self.backlog.add(id, body.len()) == Added::Yes {
                            let _ = tx.send(Event::Part(id, Part::Data(body)));
                        }
                        self.backlog.finish(id);
                        tx.send(Event::Part(id, Part::End(Ok(()))))
                    }
                    Err(e) => tx.send(Event::Part(id, Part::End(Err(e)))),
                };
            } else {
                let _ = tx.send(Event::Done(Done { id, result }));
            }
            return id;
        }
        if matches!(req.method.as_str(), "GET" | "HEAD") {
            self.droppable.insert(id);
        }
        let origin = rush_engine::origin_of(&req.url).unwrap_or_default();
        let job = Job {
            id,
            req,
            loader,
            stream,
            classic,
            encoding: self.encoding,
        };
        self.crew.push(origin, prio, job);
        id
    }

    /// Sobe a prioridade de um pedido ainda na fila (pré-carga que virou
    /// necessária).
    pub fn promote(&mut self, url: &str) {
        self.crew.reprioritize(|j, prio| match j.req.url == url {
            true => prio.max(PRIO_HIGH),
            false => prio,
        });
    }

    /// URLs dos pedidos em curso (para diagnóstico).
    pub fn pending_urls(&self) -> Vec<String> {
        let mut v: Vec<(u32, String)> = self.urls.iter().map(|(k, u)| (*k, u.clone())).collect();
        v.sort();
        v.into_iter().map(|p| p.1).collect()
    }

    /// Aborta um pedido: se ainda não saiu, nem vai à rede; se saiu, a
    /// espera pelo servidor acaba.
    pub fn abort(&mut self, id: u32) {
        if !self.urls.contains_key(&id) {
            return;
        }
        if let Some(j) = self.crew.take_waiting(|j| j.id == id).pop() {
            let e = Err(ABORTED.to_string());
            let _ = self.done_tx.send(match j.stream {
                true => Event::Part(id, Part::End(e)),
                false => Event::Done(Done {
                    id,
                    result: Err(ABORTED.into()),
                }),
            });
            wake(&self.waker);
            return;
        }
        self.backlog.abort(id);
    }

    /// A página quer o corpo inteiro do pedido.
    fn want_all(&mut self, id: u32) {
        if self.urls.contains_key(&id) {
            self.backlog.want_all(id);
        }
    }

    /// Conta o fim de um pedido.
    fn finished(&mut self, e: &Event) {
        let id = match e {
            Event::Done(d) => d.id,
            Event::Part(id, Part::End(_)) => *id,
            _ => return,
        };
        self.in_flight = self.in_flight.saturating_sub(1);
        self.urls.remove(&id);
        self.droppable.remove(&id);
    }

    /// O que já chegou (sem esperar).
    pub fn poll(&mut self) -> Vec<Event> {
        let v: Vec<Event> = self.done_rx.try_iter().collect();
        for e in &v {
            self.finished(e);
        }
        v
    }

    /// Espera até `timeout` pelo próximo evento (se há pedido em curso).
    pub fn wait(&mut self, timeout: Duration) -> Option<Event> {
        if self.in_flight == 0 {
            return None;
        }
        let e = self.done_rx.recv_timeout(timeout).ok()?;
        self.finished(&e);
        Some(e)
    }

    /// Guarda um pedaço do corpo do pedido `req`; devolve o id.
    fn keep_chunk(&mut self, req: u32, b: Vec<u8>) -> u32 {
        let id = self.next_chunk;
        self.next_chunk = self.next_chunk.wrapping_add(1).max(1);
        self.chunks.insert(id, (req, b));
        id
    }

    /// Junta `b` ao pedaço `id`, se couber. Devolve o tamanho novo.
    fn grow_chunk(&mut self, id: u32, b: &[u8]) -> Option<usize> {
        let (_, c) = self.chunks.get_mut(&id)?;
        if c.len() + b.len() > JOIN {
            return None;
        }
        c.extend_from_slice(b);
        Some(c.len())
    }

    /// Tira (e esquece) os pedaços `ids`, concatenados.
    fn take_chunks(&mut self, ids: &[u32]) -> Vec<u8> {
        let size = |id| {
            self.chunks
                .get(id)
                .map_or(0, |c: &(u32, Vec<u8>)| c.1.len())
        };
        let total = ids.iter().map(size).sum();
        let mut out = Vec::new();
        for id in ids {
            let Some((req, b)) = self.chunks.remove(id) else {
                continue;
            };
            self.backlog.sub(req, b.len());
            if b.len() == total {
                out = b;
            } else {
                out.reserve_exact(total - out.len());
                out.extend_from_slice(&b);
            }
        }
        out
    }

    /// Larga os pedaços `ids`.
    fn free_chunks(&mut self, ids: &[u32]) {
        for id in ids {
            if let Some((req, b)) = self.chunks.remove(id) {
                self.backlog.sub(req, b.len());
            }
        }
    }

    /// Abre um WebSocket; os eventos chegam como [`Event::Socket`].
    pub fn open_socket(&mut self, req: SocketRequest, loader: Arc<dyn ResourceLoader>) -> u32 {
        let id = self.new_id();
        let tx = self.done_tx.clone();
        let waker = self.waker.clone();
        let on_event = Box::new(move |e: SocketEvent| {
            let _ = tx.send(Event::Socket(id, e));
            wake(&waker);
        });
        match loader.open_socket(&req, on_event) {
            Ok(h) => {
                self.sockets.insert(id, h);
            }
            Err(e) => {
                let _ = self.done_tx.send(Event::Socket(id, SocketEvent::Error(e)));
                let _ = self.done_tx.send(Event::Socket(
                    id,
                    SocketEvent::Closed {
                        code: 1006,
                        reason: String::new(),
                        clean: false,
                    },
                ));
                wake(&self.waker);
            }
        }
        id
    }
}

/// Encaminha o que chegou: respostas inteiras para o caminho de sempre,
/// partes de fluxo e eventos de socket para os callbacks JS.
pub(crate) fn route(s: &mut State, ev: Event) {
    match ev {
        Event::Done(d) => crate::route_done(s, d),
        Event::Part(id, part) => {
            let Some(Purpose::Stream(cb)) = s.requests.get(&id) else {
                if let Part::Data(b) = part {
                    s.net.backlog.sub(id, b.len());
                }
                return;
            };
            let cb = *cb;
            // Continua o pedaço que ainda está na fila.
            if let (Part::Data(b), Some(Task::Feed(of, Feed::Data(chunk, n), _))) =
                (&part, s.tasks.back_mut())
            {
                if *of == cb {
                    if let Some(len) = s.net.grow_chunk(*chunk, b) {
                        *n = len;
                        return;
                    }
                }
            }
            let (feed, last) = match part {
                Part::Head(r) => (Feed::Head(r), false),
                Part::Data(b) => {
                    let n = b.len();
                    (Feed::Data(s.net.keep_chunk(id, b), n), false)
                }
                Part::End(Ok(())) => (Feed::End, true),
                Part::End(Err(e)) => (Feed::Error(e), true),
            };
            if last {
                s.requests.remove(&id);
            }
            s.tasks.push_back(Task::Feed(cb, feed, last));
        }
        Event::Socket(id, e) => {
            let Some(Purpose::Socket(cb)) = s.requests.get(&id) else {
                return;
            };
            let cb = *cb;
            let last = matches!(e, SocketEvent::Closed { .. });
            if last {
                s.requests.remove(&id);
                s.net.sockets.remove(&id);
            }
            s.tasks.push_back(Task::Feed(cb, Feed::Socket(e), last));
        }
    }
}

/// Chama o callback de um fluxo (`'head'|'data'|'end'|'error', ...`) ou de
/// um socket (`'open'|'text'|'binary'|'error'|'close', ...`). `last`:
/// solta a raiz do callback.
pub(crate) fn run_feed(rt: &mut Runtime, cb: Root, feed: Feed, last: bool) {
    let f = rt.rooted(cb);
    if last {
        rt.unroot(cb);
    }
    let f = rt.temp_root(f);
    let mut args: Vec<Value> = Vec::new();
    let push_str = |rt: &mut Runtime, args: &mut Vec<Value>, s: &str| {
        let v = rt.new_string(s);
        args.push(rt.temp_root(v));
    };
    match feed {
        Feed::Head(res) => {
            let js = for_script(res);
            push_str(rt, &mut args, "head");
            args.push(Value::Number(js.status as f64));
            push_str(rt, &mut args, &js.status_text);
            push_str(rt, &mut args, &js.url);
            push_str(rt, &mut args, &js.headers);
            args.push(Value::Bool(js.redirected));
            push_str(rt, &mut args, js.kind);
        }
        Feed::Data(id, n) => {
            push_str(rt, &mut args, "data");
            args.push(Value::Number(id as f64));
            args.push(Value::Number(n as f64));
        }
        Feed::End => push_str(rt, &mut args, "end"),
        Feed::Error(e) => {
            if e != ABORTED {
                with(|s| s.log(&format!("[js] fetch falhou: {e}")));
            }
            push_str(rt, &mut args, "error");
            push_str(rt, &mut args, &e);
        }
        Feed::Socket(e) => match e {
            SocketEvent::Open {
                protocol,
                extensions,
            } => {
                push_str(rt, &mut args, "open");
                push_str(rt, &mut args, &protocol);
                push_str(rt, &mut args, &extensions);
            }
            SocketEvent::Text(t) => {
                push_str(rt, &mut args, "text");
                push_str(rt, &mut args, &t);
            }
            SocketEvent::Binary(b) => {
                push_str(rt, &mut args, "binary");
                let v = crate::window::bytes_vec(rt, b);
                args.push(rt.temp_root(v));
            }
            SocketEvent::Error(m) => {
                with(|s| s.log(&format!("[js] WebSocket: {m}")));
                push_str(rt, &mut args, "error");
                push_str(rt, &mut args, &m);
            }
            SocketEvent::Closed {
                code,
                reason,
                clean,
            } => {
                push_str(rt, &mut args, "close");
                args.push(Value::Number(code as f64));
                push_str(rt, &mut args, &reason);
                args.push(Value::Bool(clean));
            }
        },
    }
    if let Err(e) = rt.call(f, Value::Undefined, &args) {
        crate::report_error(rt, &e);
    }
}

// ------------------------------------------------------------- nativas

/// Ids de um array JS.
fn ids_arg(rt: &mut Runtime, v: Value) -> Result<Vec<u32>, Value> {
    if !v.is_object() {
        return Ok(Vec::new());
    }
    let items = E::array_values(rt, v);
    let mut out = Vec::with_capacity(items.len());
    for x in items {
        out.push(rt.to_f64(x).map_err(|e| e.value)? as u32);
    }
    Ok(out)
}

/// `N.chunkBytes(id)`: os bytes de um pedaço (e o esquece).
fn chunk_bytes(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let b = with(|s| s.net.take_chunks(&[id]));
    Ok(crate::window::bytes_vec(rt, b))
}

/// `N.chunksBytes([ids])`: os pedaços concatenados.
fn chunks_bytes(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ids = ids_arg(rt, arg(args, 0))?;
    let b = with(|s| s.net.take_chunks(&ids));
    Ok(crate::window::bytes_vec(rt, b))
}

/// `N.chunksText([ids])`: os pedaços concatenados, como UTF-8 (o
/// `Response.text()` do Fetch: sempre UTF-8, BOM ignorado).
fn chunks_text(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ids = ids_arg(rt, arg(args, 0))?;
    let b = with(|s| s.net.take_chunks(&ids));
    let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&b);
    Ok(js_str(rt, &String::from_utf8_lossy(b)))
}

/// `N.bodyAll(pedido)`: a página vai juntar o corpo inteiro.
fn body_all(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    with(|s| s.net.want_all(id));
    Ok(Value::Undefined)
}

/// `N.chunksFree([ids])`.
fn chunks_free(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ids = ids_arg(rt, arg(args, 0))?;
    with(|s| s.net.free_chunks(&ids));
    Ok(Value::Undefined)
}

/// `N.wsOpen(url, [protocolos], callback)` → id. A URL já vem absoluta e
/// validada (`ws:`/`wss:`) do prelúdio.
fn ws_open(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    let protocols = {
        let v = arg(args, 1);
        let mut out = Vec::new();
        if v.is_object() {
            for x in E::array_values(rt, v) {
                out.push(to_str(rt, x)?);
            }
        }
        out
    };
    let cb = arg(args, 2);
    if !E::is_callable(rt, cb) {
        return Err(rt.type_error("WebSocket: callback"));
    }
    let r = rt.root(cb);
    let id = with(|s| {
        let origin = rush_engine::origin_of(&s.url.href());
        s.stats.fetches += 1;
        let loader = s.loader.clone();
        let id = s.net.open_socket(
            SocketRequest {
                url,
                protocols,
                origin,
                top_site: None,
            },
            loader,
        );
        s.requests.insert(id, Purpose::Socket(r));
        id
    });
    Ok(Value::Number(id as f64))
}

fn socket_of(rt: &mut Runtime, args: &[Value]) -> Result<Option<Arc<dyn SocketHandle>>, Value> {
    let id = num_arg(rt, args, 0)? as u32;
    Ok(with(|s| s.net.sockets.get(&id).cloned()))
}

/// `N.wsSend(id, dados)` → `false` se já não está aberto. Texto vai como
/// texto; arrays/`ArrayBuffer`/visões, como binário.
fn ws_send(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(h) = socket_of(rt, args)? else {
        return Ok(Value::Bool(false));
    };
    let v = arg(args, 1);
    let ok = if v.is_object() {
        let b = crate::window::bytes_of(rt, v)?;
        h.send_binary(&b)
    } else {
        let t = to_str(rt, v)?;
        h.send_text(&t)
    };
    Ok(Value::Bool(ok))
}

/// `N.wsClose(id, código, motivo)`.
fn ws_close(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    if let Some(h) = socket_of(rt, args)? {
        let code = match arg(args, 1) {
            Value::Undefined => 1000.0,
            v => rt.to_f64(v).map_err(|e| e.value)?,
        };
        let reason = match arg(args, 2) {
            Value::Undefined => String::new(),
            v => to_str(rt, v)?,
        };
        h.close(code as u16, &reason);
    }
    Ok(Value::Undefined)
}

/// `N.wsBuffered(id)`: bytes na fila de envio.
fn ws_buffered(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = socket_of(rt, args)?.map_or(0, |h| h.buffered());
    Ok(Value::Number(n as f64))
}

/// Registra as nativas de rede em fluxo e de WebSocket em `n`.
pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("chunkBytes", chunk_bytes as rush_js::NativeFn, 1),
        ("chunksBytes", chunks_bytes, 1),
        ("chunksText", chunks_text, 1),
        ("chunksFree", chunks_free, 1),
        ("bodyAll", body_all, 1),
        ("wsOpen", ws_open, 3),
        ("wsSend", ws_send, 2),
        ("wsClose", ws_close, 3),
        ("wsBuffered", ws_buffered, 1),
    ] {
        rt.define_function(n, name, f, len);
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
