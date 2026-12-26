//! Processo de página (renderer), ADR 0005.
//!
//! Roda o documento de uma aba: HTML, CSS, layout, JS, animações, rolagem e
//! pintura. Não tem rede nem disco: todo pedido vai ao navegador pelo IPC
//! ([`IpcLoader`]), e o documento chega pronto no `Commit` (quem busca a
//! navegação é o navegador). Os quadros vão para a superfície de memória
//! compartilhada que o navegador entrega no `Resize` (ou, sem ela, os
//! pixels vão na mensagem), com os retângulos que mudaram.
//!
//! O mesmo código roda como processo (`rush --renderer`, com sandbox) ou
//! numa thread do navegador (`--single-process`), sobre um cano em memória.
//!
//! Threads: a principal (laço de eventos e tudo do documento), a leitora do
//! cano (entrega respostas de rede às threads que esperam e o resto ao
//! laço), a de carregamento de cada navegação e as de busca de fontes e
//! imagens (que esperam respostas do navegador).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_core::motion::{SCROLL_MS, SCROLL_PAGE_MS};
use rush_core::{FrameClock, SmoothScroll};
use rush_engine::live::{Prepared, StyleSeed};
use rush_engine::Change;
use rush_engine::{
    BodySink, Destination, FetchTiming, FetchedImage, Guarded, ImageStore, Live, Page, Request,
    Resource, ResourceLoader, Response, SocketEvent, SocketHandle, SocketRequest, TextPos, TextRun,
    Update, WebFont,
};
use rush_gfx::{Color, DisplayItem, Rect};
use rush_ipc::{
    read_message, write_message, Button, Commit, Disposition, FetchResponse, FormState, Frame,
    IRect, InputEvent, MediaCommandKind, Mods, PageStats, ToBrowser, ToRenderer, Viewport,
    WsEventMsg,
};
use rush_net::csp::{Policy, Referrer};
use rush_paint::Canvas;
use rush_text::{DocFonts, Fonts};
use rush_webapi::{DomMutation, MediaCmd, Modifiers, PickedFileData};

use crate::convert;
use crate::js::{PageJs, WarmJs};
use crate::platform_ipc::IpcPlatform;
use crate::raster::{self, PageRaster};
use crate::webfonts::{self, Fetch, FirstFonts};

// ------------------------------------------------------------ saída

/// Ponta de escrita do cano, dividida entre as threads.
pub struct Out {
    w: Mutex<Box<dyn Write + Send>>,
    broken: AtomicBool,
}

impl Out {
    fn new(w: Box<dyn Write + Send>) -> Arc<Out> {
        Arc::new(Out {
            w: Mutex::new(w),
            broken: AtomicBool::new(false),
        })
    }

    /// Última palavra de um processo que está caindo: se o cano está
    /// ocupado (a queda foi durante um envio), desiste em vez de travar.
    fn send_last(&self, m: &ToBrowser) {
        if let Ok(mut w) = self.w.try_lock() {
            let _ = write_message(&mut **w, &m.encode());
        }
    }

    pub fn send(&self, m: &ToBrowser) -> bool {
        if self.broken.load(Ordering::Relaxed) {
            return false;
        }
        let frame = m.encode();
        if let Err(e) = m.accepted(&frame) {
            eprintln!("rush: mensagem da página descartada: {}", e.0);
            return false;
        }
        let ok = match self.w.lock() {
            Ok(mut w) => write_message(&mut **w, &frame).is_ok(),
            Err(_) => false,
        };
        if !ok {
            self.broken.store(true, Ordering::Relaxed);
        }
        ok
    }
}

// ------------------------------------------------- rede pelo navegador

enum Reply {
    Fetch(Result<FetchResponse, String>),
    Cookie(Option<String>),
    Dialog(rush_ipc::DialogAnswer),
    Code(Option<Vec<u8>>),
}

enum StreamEv {
    Head(FetchResponse),
    Chunk(Vec<u8>),
    End(Option<String>),
}

type WsCb = Box<dyn FnMut(SocketEvent) + Send>;
/// Respostas em partes por vir: id → (navegação, quem espera).
type StreamMap = HashMap<u32, (u64, mpsc::Sender<StreamEv>)>;

struct IpcSocketHandle {
    id: u32,
    out: Arc<Out>,
    closed: AtomicBool,
}

impl SocketHandle for IpcSocketHandle {
    fn send_text(&self, text: &str) -> bool {
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        self.out.send(&ToBrowser::WsSend {
            id: self.id,
            binary: false,
            data: text.as_bytes().to_vec(),
        })
    }

    fn send_binary(&self, data: &[u8]) -> bool {
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        self.out.send(&ToBrowser::WsSend {
            id: self.id,
            binary: true,
            data: data.to_vec(),
        })
    }

    fn close(&self, code: u16, reason: &str) {
        if !self.closed.swap(true, Ordering::Relaxed) {
            self.out.send(&ToBrowser::WsClose {
                id: self.id,
                code,
                reason: reason.to_string(),
            });
        }
    }

    fn buffered(&self) -> usize {
        0
    }
}

/// Porta de rede do renderer: cada pedido vira uma mensagem `Fetch` e a
/// thread que pediu espera a resposta (o motor e o JS já chamam a porta de
/// várias threads). O navegador aplica as regras (CORS, cookies, origem
/// travada do processo) e pode recusar.
pub struct IpcLoader {
    out: Arc<Out>,
    next: AtomicU32,
    nav: Arc<AtomicU64>,
    waiting: Mutex<HashMap<u32, (u64, mpsc::Sender<Reply>)>>,
    streams: Arc<Mutex<StreamMap>>,
    sockets: Mutex<HashMap<u32, WsCb>>,
    /// Documento da navegação em curso, entregue pelo navegador.
    doc: Mutex<Option<Resource>>,
    /// Pedidos terminados, para o `performance` da página.
    timings: Mutex<Vec<FetchTiming>>,
    cookies: Cookies,
    code: code::Builder,
    closed: AtomicBool,
}

/// O navegador sabe do que a página já recebeu de um corpo a cada tantos bytes.
const ACK_EVERY: usize = 256 << 10;

/// Teto de [`IpcLoader::timings`] à espera da página.
const MAX_TIMINGS: usize = 1000;

/// O último `document.cookie` lido. Há páginas que o leem centenas de vezes
/// seguidas, e cada leitura é uma ida ao processo do navegador. Só vale até
/// a página escrever um cookie ou chegar algo do navegador (uma resposta
/// pode trazer cookies, um aviso de outra aba pode falar de um deles).
#[derive(Default)]
struct Cookies {
    turn: AtomicU64,
    last: Mutex<Option<SeenCookies>>,
}

struct SeenCookies {
    turn: u64,
    at: Instant,
    url: String,
    value: Option<String>,
}

impl Cookies {
    /// O que muda sem aviso (outra aba, o prazo de um cookie) aparece em:
    const FRESH: Duration = Duration::from_millis(50);

    fn forget(&self) {
        self.turn.fetch_add(1, Ordering::AcqRel);
    }

    fn get(&self, url: &str, ask: impl FnOnce() -> Option<String>) -> Option<String> {
        let turn = self.turn.load(Ordering::Acquire);
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = &*last {
            if c.turn == turn && c.url == url && c.at.elapsed() < Self::FRESH {
                return c.value.clone();
            }
        }
        let at = Instant::now();
        let value = ask();
        *last = Some(SeenCookies {
            turn,
            at,
            url: url.to_string(),
            value: value.clone(),
        });
        value
    }
}

impl IpcLoader {
    fn new(out: Arc<Out>) -> Arc<IpcLoader> {
        Arc::new(IpcLoader {
            out,
            next: AtomicU32::new(1),
            nav: Arc::default(),
            waiting: Mutex::new(HashMap::new()),
            streams: Arc::default(),
            sockets: Mutex::new(HashMap::new()),
            doc: Mutex::new(None),
            timings: Mutex::default(),
            cookies: Cookies::default(),
            code: Default::default(),
            closed: AtomicBool::new(false),
        })
    }

    fn set_nav(&self, nav: u64) {
        self.nav.store(nav, Ordering::SeqCst);
        drop(self.take_timings());
        if let Ok(mut w) = self.waiting.lock() {
            w.retain(|_, (n, _)| *n >= nav);
        }
        if let Ok(mut s) = self.streams.lock() {
            s.retain(|_, (n, _)| *n >= nav);
        }
        if let Ok(mut ws) = self.sockets.lock() {
            for (_, mut cb) in ws.drain() {
                cb(SocketEvent::Closed {
                    code: 1001,
                    reason: String::new(),
                    clean: true,
                });
            }
        }
    }

    fn timed(&self, t: FetchTiming) {
        if let Ok(mut l) = self.timings.lock() {
            if !t.initiator.is_empty() && l.len() < MAX_TIMINGS {
                l.push(t);
            }
        }
    }

    fn nav(&self) -> u64 {
        self.nav.load(Ordering::Acquire)
    }

    fn call(&self, make: impl FnOnce(u32) -> ToBrowser) -> Option<Reply> {
        if self.closed.load(Ordering::Relaxed) {
            return None;
        }
        let nav = self.nav.load(Ordering::Acquire);
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.waiting.lock().ok()?.insert(id, (nav, tx));
        if !self.out.send(&make(id)) {
            self.waiting.lock().ok()?.remove(&id);
            return None;
        }
        rx.recv().ok()
    }

    fn complete(&self, id: u32, reply: Reply) {
        let entry = self.waiting.lock().ok().and_then(|mut w| w.remove(&id));
        if let Some((nav, tx)) = entry {
            if nav >= self.nav.load(Ordering::Acquire) {
                let _ = tx.send(reply);
            }
        }
    }

    fn stream_event(&self, id: u32, ev: StreamEv) {
        let done = matches!(ev, StreamEv::End(_));
        let entry = self.streams.lock().ok().and_then(|mut s| {
            if done {
                s.remove(&id)
            } else {
                s.get(&id).cloned()
            }
        });
        if let Some((nav, tx)) = entry {
            if nav >= self.nav.load(Ordering::Acquire) {
                let _ = tx.send(ev);
            }
        }
    }

    fn ws_event(&self, id: u32, ev: WsEventMsg) {
        let closed = matches!(ev, WsEventMsg::Closed { .. });
        let ev = match ev {
            WsEventMsg::Open {
                protocol,
                extensions,
            } => SocketEvent::Open {
                protocol,
                extensions,
            },
            WsEventMsg::Text(t) => SocketEvent::Text(t),
            WsEventMsg::Binary(b) => SocketEvent::Binary(b),
            WsEventMsg::Error(e) => SocketEvent::Error(e),
            WsEventMsg::Closed {
                code,
                reason,
                clean,
            } => SocketEvent::Closed {
                code,
                reason,
                clean,
            },
        };
        if closed {
            let cb = self.sockets.lock().ok().and_then(|mut s| s.remove(&id));
            if let Some(mut cb) = cb {
                cb(ev);
            }
        } else if let Ok(mut s) = self.sockets.lock() {
            if let Some(cb) = s.get_mut(&id) {
                cb(ev);
            }
        }
    }

    /// O navegador foi embora: solta todas as threads que esperam.
    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Ok(mut w) = self.waiting.lock() {
            w.clear();
        }
        if let Ok(mut s) = self.streams.lock() {
            s.clear();
        }
        if let Ok(mut ws) = self.sockets.lock() {
            for (_, mut cb) in ws.drain() {
                cb(SocketEvent::Closed {
                    code: 1006,
                    reason: String::new(),
                    clean: false,
                });
            }
        }
    }
}

impl ResourceLoader for IpcLoader {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        // Só o documento entregue no `Commit`: navegações são do navegador.
        let mut doc = self.doc.lock().map_err(|_| "carregador envenenado")?;
        match doc.take() {
            Some(d) if d.url == url => Ok(d),
            other => {
                *doc = other;
                Err("o processo de página não busca documentos".into())
            }
        }
    }

    fn fetch_subresource(&self, url: &str) -> Result<Resource, String> {
        self.request(&Request::subresource(url, Destination::Other, None))
            .map(Response::into_resource)
    }

    fn request(&self, req: &Request) -> Result<Response, String> {
        // `blob:` vive aqui mesmo, no processo da página.
        if let Some(r) = rush_engine::blob::response(&req.url) {
            return r;
        }
        let start = Instant::now();
        let ipc = convert::request_to_ipc(req);
        match self.call(|id| ToBrowser::Fetch { id, req: ipc }) {
            Some(Reply::Fetch(r)) => r.map(|r| {
                let r = convert::response_from_ipc(r);
                self.timed(FetchTiming::new(req, &r, start));
                r
            }),
            _ => Err("sem conexão com o navegador".into()),
        }
    }

    fn take_timings(&self) -> Vec<FetchTiming> {
        let l = self.timings.lock();
        l.map(|mut l| std::mem::take(&mut *l)).unwrap_or_default()
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_net::resolve_url(base, href)
    }

    fn document_cookie(&self, url: &str) -> Option<String> {
        let ask = || match self.call(|id| ToBrowser::GetCookie {
            id,
            url: url.to_string(),
        }) {
            Some(Reply::Cookie(c)) => c,
            _ => None,
        };
        self.cookies.get(url, ask)
    }

    fn compiled(&self, key: &str) -> Option<Vec<u8>> {
        if let Some(c) = self.code.take(self.nav.load(Ordering::Acquire), key) {
            return Some(c);
        }
        let key = key.to_string();
        match self.call(|id| ToBrowser::GetCode { id, key }) {
            Some(Reply::Code(c)) => c,
            _ => None,
        }
    }

    fn compile_later(&self, key: &str, src: &str) {
        self.code.add(&self.out, &self.nav, key, src);
    }

    fn prepare_code(&self, src: &str) {
        let Some(key) = rush_webapi::store_key(src) else {
            return;
        };
        let nav = self.nav.load(Ordering::Acquire);
        let known = self.compiled(&key);
        self.code
            .prepare(&self.out, &self.nav, (nav, key), src, known);
    }

    fn set_document_cookie(&self, url: &str, cookie: &str) -> bool {
        let sent = self.out.send(&ToBrowser::SetCookie {
            url: url.to_string(),
            cookie: cookie.chars().take(rush_ipc::MAX_TEXT / 4).collect(),
        });
        self.cookies.forget();
        sent
    }

    fn request_streaming(&self, req: &Request, sink: &mut dyn BodySink) -> Result<(), String> {
        if self.closed.load(Ordering::Relaxed) {
            return Err("sem conexão com o navegador".into());
        }
        let nav = self.nav.load(Ordering::Acquire);
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.streams
            .lock()
            .map_err(|_| "carregador envenenado")?
            .insert(id, (nav, tx));
        let ipc = convert::request_to_ipc(req);
        if !self.out.send(&ToBrowser::FetchStream { id, req: ipc }) {
            if let Ok(mut s) = self.streams.lock() {
                s.remove(&id);
            }
            return Err("sem conexão com o navegador".into());
        }
        let (streams, out) = (self.streams.clone(), self.out.clone());
        sink.on_cancel(Box::new(move || {
            // Sem quem mande, a espera abaixo acaba.
            let gone = streams.lock().ok().and_then(|mut s| s.remove(&id));
            if gone.is_some() {
                let _ = out.send(&ToBrowser::StreamCancel(id));
            }
        }));
        let start = Instant::now();
        let mut timing = None;
        // Acabar sem o `End` é um corpo pela metade, nunca um fim normal.
        let mut res = Err("a resposta foi interrompida".to_string());
        let mut aborted = false;
        let mut taken = 0;
        while let Ok(ev) = rx.recv() {
            match ev {
                StreamEv::Head(r) => {
                    let r = convert::response_from_ipc(r);
                    timing = Some(FetchTiming::new(req, &r, start));
                    if !sink.head(&r) {
                        aborted = true;
                        let _ = self.out.send(&ToBrowser::StreamCancel(id));
                        break;
                    }
                }
                StreamEv::Chunk(c) => {
                    if let Some(t) = &mut timing {
                        t.decoded += c.len();
                    }
                    if !sink.data(&c) {
                        aborted = true;
                        let _ = self.out.send(&ToBrowser::StreamCancel(id));
                        break;
                    }
                    taken += c.len();
                    if taken >= ACK_EVERY {
                        let bytes = std::mem::take(&mut taken) as u32;
                        let _ = self.out.send(&ToBrowser::StreamAck { id, bytes });
                    }
                }
                StreamEv::End(err) => {
                    res = err.map_or(Ok(()), Err);
                    if let (Ok(()), Some(mut t)) = (&res, timing.take()) {
                        t.end = Instant::now();
                        if t.encoded == 0 {
                            t.encoded = t.decoded;
                        }
                        self.timed(t);
                    }
                    break;
                }
            }
        }
        if aborted {
            res = Ok(());
            if let Ok(mut s) = self.streams.lock() {
                s.remove(&id);
            }
        }
        res
    }

    fn open_socket(
        &self,
        req: &SocketRequest,
        on_event: Box<dyn FnMut(SocketEvent) + Send>,
    ) -> Result<Arc<dyn SocketHandle>, String> {
        if self.closed.load(Ordering::Relaxed) {
            return Err("sem conexão com o navegador".into());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.sockets
            .lock()
            .map_err(|_| "carregador envenenado")?
            .insert(id, on_event);
        if !self.out.send(&ToBrowser::WsOpen {
            id,
            url: req.url.clone(),
            protocols: req.protocols.clone(),
        }) {
            if let Ok(mut s) = self.sockets.lock() {
                s.remove(&id);
            }
            return Err("sem conexão com o navegador".into());
        }
        Ok(Arc::new(IpcSocketHandle {
            id,
            out: self.out.clone(),
            closed: AtomicBool::new(false),
        }))
    }
}

// ------------------------------------------------------------ eventos

enum Event {
    Msg(ToRenderer),
    Loaded {
        nav: u64,
        url: String,
        error: bool,
        result: Result<Box<Page>, String>,
        fonts: FirstFonts,
        requested_images: HashSet<String>,
        cosmetics: Option<filter::Cosmetics>,
        /// Um PDF: `result` é a página do leitor e este, o arquivo.
        pdf: Option<Vec<u8>>,
        prepared: Option<Box<(Prepared, StyleSeed)>>,
    },
    /// Resultado da thread do PDF aberto.
    Pdf {
        nav: u64,
        out: pdf::Out,
    },
    /// Regras do bloqueador para o que o JS acrescentou.
    Cosmetics {
        nav: u64,
        css: String,
    },
    Images {
        nav: u64,
        images: Vec<FetchedImage>,
        /// Chaves das que falharam.
        failed: Vec<String>,
        dynamic: bool,
    },
    Fonts {
        nav: u64,
        fonts: Vec<WebFont>,
        /// Todas as de um pedido feito depois da carga
        /// ([`Renderer::fetch_fonts`]): as que faltam aqui falharam.
        asked: Option<Vec<String>>,
    },
    /// Um desenho de outro arquivo (`None`: acabaram os pedidos).
    Sprite {
        nav: u64,
        got: Option<(String, Arc<rush_engine::Document>)>,
    },
    LoadDone {
        nav: u64,
    },
    /// Próximo quadro de uma imagem animada.
    Anim(anim::Ready),
    /// O JS tem trabalho (resposta de rede).
    Js,
    Quit,
}

/// Onde os quadros são entregues.
enum Surface {
    Shared {
        shm: rush_sys::Shm,
        w: u32,
        h: u32,
    },
    /// Sem memória compartilhada: o quadro fica aqui e os retângulos
    /// mudados vão na mensagem.
    Inline {
        px: Vec<u32>,
        w: u32,
        h: u32,
    },
}

impl Surface {
    fn size(&self) -> (u32, u32) {
        match self {
            Surface::Shared { w, h, .. } | Surface::Inline { w, h, .. } => (*w, *h),
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        match self {
            Surface::Shared { shm, w, h } => {
                let n = *w as usize * *h as usize;
                &mut shm.pixels_mut()[..n]
            }
            Surface::Inline { px, .. } => px,
        }
    }
}

mod anim;
mod autofill;
mod breathe;
mod code;
mod ctxmenu;
mod debug;
mod devtools;
mod dialogs;
mod drag;
mod filter;
mod find;
mod fontset;
mod forms;
mod frames;
mod history;
mod img_events;
mod inspect;
mod late;
mod over;
mod pdf;
mod reading;
mod save;
mod savepage;
pub(crate) mod share;
mod shot;
mod spell;
mod sprites;
mod video;
mod wheel;

struct PageState {
    page: Page,
    live: Option<Live>,
    /// Estilos do primeiro quadro, vindos da thread de carga.
    prepared: Option<Box<Prepared>>,
    generation: u64,
    scroll: SmoothScroll,
    scroll_y: f32,
    /// O mesmo na horizontal (páginas mais largas que a janela).
    across: SmoothScroll,
    scroll_x: f32,
    /// Posição pedida pela página além do fim do layout atual.
    want_scroll: Option<f32>,
    /// Onde a página deve aparecer (`renderer/history.rs`).
    aim: Option<history::Aim>,
    js: Option<PageJs>,
    layout_ms: u32,
    font_owner: u64,
    /// O JS mudou o documento e o layout ainda não refletiu.
    dom_dirty: bool,
    /// Mutações granulares acumuladas para invalidação incremental.
    dom_mutations: Vec<DomMutation>,
    /// Posição do diário do documento já passada ao `live` (ver
    /// `apply_dom_changes`).
    journal_pos: u64,
    /// Folha do bloqueador de anúncios (`None`: não age nesta página).
    cosmetics: Option<filter::Cosmetics>,
    /// O JS pode ter inserido novas imagens.
    images_dirty: bool,
    /// Chaves de imagem já pedidas ao carregador (iniciais e dinâmicas).
    requested_images: HashSet<String>,
    /// Buscas em segundo plano de imagens dinâmicas em andamento.
    pending_images: usize,
    /// Fontes pedidas com a página que ainda não chegaram.
    first_fonts: HashSet<String>,
    /// Cache LRU (48 MiB) de imagens decodificadas + metadados para re-decodificar.
    image_store: ImageStore,
    /// Controle de cadência da sincronização de imagens do viewport.
    last_image_sync_y: Option<f32>,
    last_image_sync_at: Instant,
    force_image_sync: bool,
    pending_image_keys: HashSet<String>,
    restoring_images: HashSet<String>,
    /// Último layout do zero e quanto custou (para espaçar os próximos).
    last_rebuild: Instant,
    rebuild_cost: Duration,
    /// Busca na página (`Ctrl+F`).
    find: find::Find,
    /// Seleção de texto na página.
    text_runs: Vec<TextRun>,
    text_runs_gen: u64,
    sel_anchor: Option<TextPos>,
    sel_focus: Option<TextPos>,
    sel_rects: Vec<Rect>,
    sel_text: String,
    sel_dragging: bool,
    sel_drag_origin: (f32, f32),
    sel_moved: bool,
    sel_last_click: Option<(Instant, f32, f32)>,
}

/// Espaço entre layouts durante a rolagem: cada um atrasa um quadro, e o
/// conteúdo novo tem de aparecer enquanto se rola.
fn scroll_layout_gap(p: &PageState) -> Duration {
    (p.rebuild_cost * 8).clamp(SCROLL_JS_GAP, Duration::from_secs(1))
}

/// Mudanças do documento ainda não passadas ao `live`; `None` se o diário
/// já as descartou ou se alguma não diz onde foi (`Document::touch`).
fn journal_changes(p: &PageState) -> Option<&[Change]> {
    let ch = p.page.doc.changes_since(p.journal_pos)?;
    (!ch.iter().any(|c| matches!(c, Change::Full))).then_some(ch)
}

struct CaptureReq {
    max_height: u32,
    deadline: Instant,
}

/// Ambiente JS criado enquanto o documento da navegação `nav` é lido.
struct Warm {
    nav: u64,
    url: String,
    privileged: bool,
    guard: Arc<Guarded>,
    js: WarmJs,
}

/// Opções vindas do navegador (`Init`).
#[derive(Clone, Copy)]
struct Config {
    js: bool,
    spell: bool,
}

/// Contadores de `RUSH_VIDEO_STATS` (ver `vstats`).
static VS_RX_GAP_MS: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_CONV_US: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_PAINT_US: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_OVERWRITTEN: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_ACK_MS: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_LAYOUT_US: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_RASTER_US: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_FULL: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_TICK_US: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_REBUILD: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// Gesto de toque em curso (o botão esquerdo do mouse no modo responsivo).
struct Finger {
    start: (f32, f32),
    last: (f32, f32),
    at: Instant,
    /// Velocidade vertical (px por ms), para o deslize ao soltar.
    speed: f32,
    /// A página cancelou o começo do gesto: a rolagem é dela.
    claimed: bool,
    moved: bool,
    scrolling: bool,
}

/// Quanto o dedo pode tremer e ainda ser um toque (px CSS).
const TOUCH_SLOP: f32 = 10.0;

struct Renderer {
    /// Agente das ferramentas de desenvolvedor (`renderer/devtools.rs`).
    devtools: devtools::Agent,
    /// Modo leitura: quando conferir de novo se a página é um artigo.
    reading: reading::Watch,
    /// Ícones candidatos já pedidos para esta página.
    icon_urls: Vec<String>,
    /// O PDF aberto, se o documento é um.
    pdf: Option<pdf::Viewer>,
    /// Captura de tela (`renderer/shot.rs`).
    shot: shot::Shot,
    /// `<iframe>` em outros processos (`renderer/frames.rs`).
    frames: frames::Side,
    fill: autofill::Autofill,
    forms: forms::Forms,
    /// Quando olhar de novo a ortografia (`renderer/spell.rs`).
    spell_due: Option<Instant>,
    /// Imagens animadas (`renderer/anim.rs`).
    anims: anim::Anims,
    out: Arc<Out>,
    tx: Sender<Event>,
    loader: Arc<IpcLoader>,
    /// A mesma porta, com a política de segurança (CSP) do documento: tudo
    /// o que a página pede passa por aqui.
    guard: Arc<Guarded>,
    /// Também medem o texto para o JS (`rush_text::DocFonts`).
    fonts: Rc<Fonts>,
    cfg: Config,
    thread_mode: bool,
    nav: u64,
    page: Option<PageState>,
    loaded_nav: u64,
    /// Navegação que já contou ao navegador que escuta `beforeunload`.
    guard_told: Option<u64>,
    /// Link em que o botão do mouse desceu.
    link_down: Option<rush_dom::NodeId>,
    /// Arrastar e soltar (`renderer/drag.rs`).
    drag: drag::Drag,
    /// A roda do mouse e os botões laterais (`renderer/wheel.rs`).
    wheels: wheel::Wheels,
    /// Lugar do próximo documento no histórico da aba.
    entry: Option<history::Entry>,
    view: Viewport,
    surface: Option<Surface>,
    visible: bool,
    raster: PageRaster,
    damage: Vec<Rect>,
    fixed_damage: Vec<Rect>,
    full: bool,
    shown_scroll: Option<(i32, i32)>,
    shown_gen: u64,
    frame_seq: u64,
    /// Vídeos que a janela compõe (id → recorte e destino do último quadro):
    /// os quadros novos deles não repintam a página.
    composited: video::Shown,
    /// Vídeos de que a página precisa de todos os quadros.
    feed: video::Feed,
    /// `RUSH_VIDEO_STATS`: último quadro de vídeo recebido, se ainda não
    /// pintado, e quando o último quadro da página foi enviado.
    vstat_rx: Option<Instant>,
    vstat_pending: bool,
    vstat_sent: Option<Instant>,
    awaiting_ack: bool,
    last_input: u64,
    mouse: Option<(f32, f32)>,
    /// Depurador da página.
    debug: debug::Debug,
    /// Dedo na tela (modo responsivo com toque).
    finger: Option<Finger>,
    hover_link: Option<String>,
    /// A dica que o navegador tem.
    hint: Option<String>,
    /// O ponteiro que o navegador tem.
    cursor: &'static str,
    /// O layout com que ele foi escolhido, e quando.
    cursor_seen: (u64, Instant),
    rehover: bool,
    epoch: Instant,
    clock: FrameClock,
    capture: Option<CaptureReq>,
    next_gen: u64,
    last_hidden_pump: Instant,
    /// Última rodada do JS e última entrada de rolagem (a rolagem tem
    /// prioridade sobre o JS).
    last_js_pump: Instant,
    last_scroll_input: Instant,
    quit: bool,
    /// `RUSH_PROFILE_RENDERER=1`: tempo do laço por segundo no stderr.
    profile: Option<Profile>,
    has_opener: bool,
    /// O último [`ToBrowser::Typed`] enviado.
    typed: bool,
    /// A página já aparece e o JS dela ainda vai entrar (`renderer/late.rs`).
    late_js: bool,
    preloaded_storage: Option<Vec<(String, String)>>,
    /// Ambiente JS da página que está sendo lida (`warm_js`).
    warm: Option<Warm>,
    /// Último clique ou tecla da pessoa (ativação para `window.open`).
    last_gesture: Option<Instant>,
    /// Porta de plataforma (IndexedDB, Cache API, permissões...).
    platform: Arc<IpcPlatform>,
    /// `StartServiceWorker` recebido: o laço da página termina e o processo
    /// vira Service Worker.
    service_worker: Option<(String, Vec<u8>)>,
    /// Linha do tempo e custos da navegação atual (`perf.rs`).
    perf: crate::perf::NavPerf,
    /// Um script está rodando com a página (`renderer/breathe.rs`).
    in_js: bool,
    /// Ocupa o lugar da página enquanto ela está com o script.
    blank: Option<Page>,
    /// Chegou um clique ou tecla: nada mais rola até o script acabar.
    breath_over: bool,
    last_breath: Instant,
    /// Quanto custou o último quadro no meio de um script.
    breath_cost: Duration,
    /// Divisão do tempo entre tarefas e quadros (`renderer/share.rs`).
    share: share::Share,
    /// Impressão em andamento: escolhas e páginas já paginadas.
    print: Option<PrintSession>,
}

/// Pré-visualização aberta: `beforeprint` já disparou; a paginação fica
/// guardada enquanto as escolhas não mudam.
struct PrintSession {
    nav: u64,
    options: String,
    doc: Option<rush_engine::print::PrintDoc>,
}

struct Profile {
    since: Instant,
    js: Duration,
    frame: Duration,
    turns: u32,
    frames: u64,
    /// Dentro de `render`: estilo/remendos (`tick`), raster e composição.
    tick: Duration,
    raster: Duration,
    compose: Duration,
    /// Área danificada somada (milhares de px CSS).
    damage_kpx: f64,
    /// Contadores do JS no começo do segundo (tarefas, timers, quadros de
    /// animação, layouts síncronos e o tempo deles).
    js_stats: (u64, u64, u64, u64, f64),
}

impl Profile {
    fn new(frames: u64) -> Profile {
        Profile {
            since: Instant::now(),
            js: Duration::ZERO,
            frame: Duration::ZERO,
            turns: 0,
            frames,
            tick: Duration::ZERO,
            raster: Duration::ZERO,
            compose: Duration::ZERO,
            damage_kpx: 0.0,
            js_stats: (0, 0, 0, 0, 0.0),
        }
    }
}

/// `RUSH_PROFILE_DAMAGE=1`: ticks lentos e áreas repintadas por quadro.
fn profile_damage() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_PROFILE_DAMAGE").is_some())
}

/// `rush --renderer`: processo de página.
pub fn run_process() -> i32 {
    let (input, output) = match rush_sys::renderer_stdio() {
        Ok(io) => io,
        Err(e) => {
            eprintln!("rush --renderer: {e}");
            return 2;
        }
    };
    run(input, output, false);
    0
}

/// Panics deste processo vão para o navegador, que os guarda no registro
/// local de falhas se a página cair.
fn report_panics(out: Arc<Out>) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let mut text = format!("{info}\n{}", std::backtrace::Backtrace::force_capture());
        let mut end = text.len().min(rush_ipc::MAX_PANIC);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        out.send_last(&ToBrowser::Panic(text));
        default(info);
    }));
}

/// Laço do renderer sobre um par de canos (processo ou thread).
pub fn run(input: Box<dyn Read + Send>, output: Box<dyn Write + Send>, thread_mode: bool) {
    let out = Out::new(output);
    if !thread_mode {
        report_panics(out.clone());
    }
    out.send(&ToBrowser::Hello {
        version: rush_ipc::VERSION,
        pid: std::process::id(),
    });
    let (tx, rx) = mpsc::channel::<Event>();
    let loader = IpcLoader::new(out.clone());
    let platform = IpcPlatform::new(out.clone());
    let share = share::Share::default();
    spawn_reader(
        input,
        share.knock(),
        tx.clone(),
        loader.clone(),
        platform.clone(),
        thread_mode,
    );

    let fonts = match Fonts::system() {
        Ok(f) => Rc::new(f),
        Err(e) => {
            eprintln!("rush --renderer: {e}");
            return;
        }
    };
    let mut r = Renderer {
        devtools: Default::default(),
        reading: Default::default(),
        icon_urls: Vec::new(),
        pdf: None,
        out,
        tx,
        guard: guard(&loader, "about:blank"),
        loader,
        fonts,
        cfg: Config {
            js: false,
            spell: false,
        },
        thread_mode,
        nav: 0,
        page: None,
        loaded_nav: 0,
        guard_told: None,
        entry: None,
        link_down: None,
        drag: Default::default(),
        wheels: Default::default(),
        view: Viewport {
            width: 800.0,
            height: 600.0,
            scale: 1.0,
        },
        surface: None,
        visible: true,
        raster: PageRaster::new(),
        damage: Vec::new(),
        fixed_damage: Vec::new(),
        full: true,
        shown_scroll: None,
        shown_gen: 0,
        frame_seq: 0,
        composited: HashMap::new(),
        feed: video::Feed::default(),
        vstat_rx: None,
        vstat_pending: false,
        vstat_sent: None,
        awaiting_ack: false,
        last_input: 0,
        mouse: None,
        finger: None,
        debug: Default::default(),
        hover_link: None,
        hint: None,
        cursor: "default",
        cursor_seen: (0, Instant::now()),
        rehover: false,
        shot: shot::Shot::default(),
        frames: frames::Side::default(),
        fill: autofill::Autofill::default(),
        forms: forms::Forms::default(),
        spell_due: None,
        anims: anim::Anims::default(),
        epoch: Instant::now(),
        clock: FrameClock::new(120.0),
        capture: None,
        next_gen: 1,
        last_hidden_pump: Instant::now(),
        last_js_pump: Instant::now(),
        last_scroll_input: Instant::now() - Duration::from_secs(10),
        quit: false,
        profile: std::env::var_os("RUSH_PROFILE_RENDERER").map(|_| Profile::new(0)),
        has_opener: false,
        typed: false,
        late_js: false,
        preloaded_storage: None,
        warm: None,
        last_gesture: None,
        platform,
        service_worker: None,
        print: None,
        perf: Default::default(),
        in_js: false,
        blank: None,
        breath_over: false,
        last_breath: Instant::now(),
        breath_cost: Duration::ZERO,
        share,
    };
    let rx = std::rc::Rc::new(rx);
    r.debug.rx = Some(rx.clone());
    r.main_loop(&rx);
    if let Some((url, script)) = r.service_worker.take() {
        run_service_worker(&r, &rx, url, script);
    }
}

/// Este processo roda um Service Worker (`StartServiceWorker`): um escopo
/// global sem documento visível, só tarefas, timers e eventos da porta.
fn run_service_worker(r: &Renderer, rx: &Receiver<Event>, url: String, script: Vec<u8>) {
    use rush_webapi::{Options, PVal, PlatformPort, WebRuntime};
    let loader: Arc<dyn ResourceLoader> = r.loader.clone();
    let mut page = Page::from_html(
        &url,
        "<!doctype html><html><head></head><body></body></html>",
        loader.as_ref(),
    );
    let tx = Mutex::new(r.tx.clone());
    let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Ok(t) = tx.lock() {
            let _ = t.send(Event::Js);
        }
    });
    let mut web = WebRuntime::new(
        &mut page,
        loader,
        Options {
            platform: Some(r.platform.clone() as Arc<dyn PlatformPort>),
            service_worker: true,
            log: Some(Box::new(|m| eprintln!("[service worker] {m}"))),
            ..Options::default()
        },
    );
    web.set_waker(wake.clone());
    r.platform.bind(web.platform_inbox(), wake);
    let src = String::from_utf8_lossy(&script).into_owned();
    let res = web.run_worker_script(&mut page, &src, &url);
    let (ok, msg) = match res {
        Ok(()) => (true, String::new()),
        Err(e) => (false, e),
    };
    r.platform.call(
        "sw.ready",
        PVal::list([ok.into(), msg.into()]),
        Box::new(|_| {}),
    );
    loop {
        web.run_tasks(&mut page, Duration::from_millis(50));
        web.run_timers(&mut page);
        let wait = match web.next_wake_time() {
            Some(t) => Duration::from_secs_f64(((t - web.now()) / 1000.0).clamp(0.0, 1.0)),
            None => Duration::from_secs(1),
        };
        match rx.recv_timeout(wait) {
            Ok(Event::Msg(ToRenderer::Shutdown)) | Ok(Event::Quit) => break,
            Ok(Event::Msg(ToRenderer::Ping(n))) => {
                r.out.send(&ToBrowser::Pong(n));
            }
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn spawn_reader(
    mut input: Box<dyn Read + Send>,
    knock: share::Knock,
    tx: Sender<Event>,
    loader: Arc<IpcLoader>,
    platform: Arc<IpcPlatform>,
    thread_mode: bool,
) {
    let _ = std::thread::Builder::new()
        .name("rush-ipc-in".into())
        .spawn(move || {
            // Até o navegador fechar o canal (ou morrer).
            while let Ok(Some(b)) = read_message(&mut input) {
                let msg = ToRenderer::decode(&b);
                if !matches!(
                    msg,
                    Ok(ToRenderer::CookieValue { .. }
                        | ToRenderer::CodeValue { .. }
                        | ToRenderer::StreamChunk { .. })
                ) {
                    loader.cookies.forget();
                }
                match msg {
                    Ok(ToRenderer::FetchDone { id, result }) => {
                        loader.complete(id, Reply::Fetch(result))
                    }
                    Ok(ToRenderer::CodeValue { id, code }) => {
                        loader.complete(id, Reply::Code(code))
                    }
                    Ok(ToRenderer::CookieValue { id, value }) => {
                        loader.complete(id, Reply::Cookie(value))
                    }
                    Ok(ToRenderer::DialogDone(a)) => loader.complete(a.id, Reply::Dialog(a)),
                    Ok(ToRenderer::StorageData { id, entries }) => {
                        if tx
                            .send(Event::Msg(ToRenderer::StorageData { id, entries }))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(ToRenderer::StreamHead { id, resp }) => {
                        loader.stream_event(id, StreamEv::Head(resp))
                    }
                    Ok(ToRenderer::StreamChunk { id, data }) => {
                        loader.stream_event(id, StreamEv::Chunk(data))
                    }
                    Ok(ToRenderer::StreamEnd { id, error }) => {
                        loader.stream_event(id, StreamEv::End(error))
                    }
                    Ok(ToRenderer::WsEvent { id, event }) => loader.ws_event(id, event),
                    Ok(ToRenderer::PlatformReply { id, result }) => platform.reply(id, result),
                    Ok(ToRenderer::PermissionResult { id, state }) => {
                        platform.permission_result(id, state)
                    }
                    Ok(ToRenderer::PlatformEvent { name, data }) => platform.event(name, data),
                    Ok(m) => {
                        let urgent = breathe::urgent(&m);
                        knock.hear(&m);
                        if tx.send(Event::Msg(m)).is_err() {
                            break;
                        }
                        if urgent {
                            rush_webapi::breathe::ask();
                        }
                    }
                    Err(e) => {
                        eprintln!("rush --renderer: {e}");
                        break;
                    }
                }
            }
            loader.close();
            let _ = tx.send(Event::Quit);
            if !thread_mode {
                // Sem navegador não há o que fazer: sai sem esperar threads
                // presas em buscas.
                std::thread::sleep(Duration::from_millis(200));
                std::process::exit(0);
            }
        });
}

/// Durante a rolagem, intervalo mínimo entre rodadas do JS e entre
/// refações do layout pedidas pelo JS.
const SCROLL_JS_GAP: Duration = Duration::from_millis(150);

/// Mesma URL a menos do fragmento (`#...`): não recarrega a página.
fn same_document(a: &str, b: &str) -> bool {
    let strip = |u: &str| u.split('#').next().unwrap_or(u).to_string();
    a.contains('#') && strip(a) == strip(b)
}

fn mods(m: Mods) -> Modifiers {
    Modifiers {
        ctrl: m.ctrl,
        shift: m.shift,
        alt: m.alt,
        meta: m.meta,
    }
}

/// Agrupa eventos consecutivos de ponteiro (`MouseMove`) e rolagem (`Wheel`)
/// recebidos no mesmo quadro para evitar múltiplos hit-tests e layouts.
fn coalesce_events(events: Vec<Event>) -> Vec<Event> {
    let mut out: Vec<Event> = Vec::with_capacity(events.len());
    for ev in events {
        match (out.last_mut(), &ev) {
            (
                Some(Event::Msg(ToRenderer::Input {
                    seq: prev_seq,
                    event: InputEvent::MouseMove { x: px, y: py },
                })),
                Event::Msg(ToRenderer::Input {
                    seq,
                    event: InputEvent::MouseMove { x, y },
                }),
            ) => {
                *prev_seq = *seq;
                *px = *x;
                *py = *y;
            }
            (
                Some(Event::Msg(ToRenderer::Input {
                    seq: prev_seq,
                    event: InputEvent::Drag(rush_ipc::DragIn::Over(prev)),
                })),
                Event::Msg(ToRenderer::Input {
                    seq,
                    event: InputEvent::Drag(rush_ipc::DragIn::Over(o)),
                }),
            ) => {
                *prev_seq = *seq;
                prev.clone_from(o);
            }
            (
                Some(Event::Msg(ToRenderer::Input {
                    seq: prev_seq,
                    event: InputEvent::Wheel(prev),
                })),
                Event::Msg(ToRenderer::Input {
                    seq,
                    event: InputEvent::Wheel(w),
                }),
            ) if prev.joins(w) => {
                *prev_seq = *seq;
                prev.join(w);
            }
            (
                Some(Event::Msg(ToRenderer::Resize {
                    view: prev_view,
                    surface: prev_surface,
                })),
                Event::Msg(ToRenderer::Resize { view, surface }),
            ) => {
                // Fecha o handle de Shm descartado para não vazar na fila de resize.
                if let Some(old) = prev_surface.take() {
                    if old.handle != 0 {
                        let _ = unsafe { rush_sys::Shm::open(old.handle, old.bytes as usize) };
                    }
                }
                *prev_view = *view;
                *prev_surface = *surface;
            }
            _ => out.push(ev),
        }
    }
    out
}

impl Renderer {
    fn now(&self) -> f64 {
        let t = self.shot.frozen_at().unwrap_or_else(Instant::now);
        t.saturating_duration_since(self.epoch).as_secs_f64() * 1000.0
    }

    fn gen(&mut self) -> u64 {
        self.next_gen += 1;
        self.next_gen
    }

    fn main_loop(&mut self, rx: &Receiver<Event>) {
        let mut batch = Vec::new();
        loop {
            let wait = if self.debug.has_deferred() {
                batch = self.debug.take_deferred();
                Duration::ZERO
            } else {
                self.wait_time()
            };
            if wait.is_zero() {
                match rx.try_recv() {
                    Ok(ev) => batch.push(ev),
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => break,
                }
            } else {
                let deadline = Instant::now() + wait;
                // Dorme o intervalo inteiro: com o timer do sistema em 1 ms
                // (`enable_high_res_timer`) o quadro sai no máximo ~1 ms
                // depois. Antes os últimos 2 ms eram girados com
                // `yield_now`, ~25% de um núcleo a 120 quadros/s.
                if wait >= Duration::from_millis(1) {
                    match rx.recv_timeout(wait) {
                        Ok(ev) => batch.push(ev),
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                if batch.is_empty() {
                    let mut disconnected = false;
                    while Instant::now() < deadline {
                        match rx.try_recv() {
                            Ok(ev) => {
                                batch.push(ev);
                                break;
                            }
                            Err(TryRecvError::Empty) => std::thread::yield_now(),
                            Err(TryRecvError::Disconnected) => {
                                disconnected = true;
                                break;
                            }
                        }
                    }
                    if disconnected {
                        break;
                    }
                }
            }
            rush_webapi::breathe::clear();
            self.share.heard();
            while let Ok(ev) = rx.try_recv() {
                batch.push(ev);
            }
            for ev in coalesce_events(std::mem::take(&mut batch)) {
                self.handle(ev);
                if self.quit || self.service_worker.is_some() {
                    break;
                }
            }
            if self.quit || self.service_worker.is_some() {
                break;
            }
            let t0 = Instant::now();
            self.anim_step();
            if self.scrolling() {
                self.maybe_frame();
            }
            let t_js = Instant::now();
            self.pump_js();
            let t1 = Instant::now();
            self.perf.js(t1 - t_js);
            if self.scroll_layout_due() {
                if let Some(p) = self.page.as_mut() {
                    let keys = std::mem::take(&mut p.pending_image_keys);
                    if let (false, Some(l)) = (keys.is_empty(), p.live.as_mut()) {
                        l.images_arrived(&p.page, &keys);
                        p.force_image_sync = true;
                    }
                }
            }
            self.apply_dom_changes();
            self.maybe_frame();
            self.share.frame(t1.elapsed() + (t_js - t0));
            self.ask_frames();
            self.drag_tick();
            self.fill_tick();
            self.queue_fonts();
            self.forms_tick();
            self.spell_tick();
            self.find_refresh();
            self.queue_dynamic_images();
            if let Some(pr) = self.profile.as_mut() {
                pr.js += t1 - t_js;
                // Rolando, o quadro sai antes dos scripts.
                pr.frame += t1.elapsed() + (t_js - t0);
                pr.turns += 1;
                if pr.since.elapsed() >= Duration::from_secs(1) {
                    let js = self
                        .page
                        .as_ref()
                        .and_then(|p| p.js.as_ref())
                        .map(|j| {
                            let s = j.stats();
                            (
                                s.tasks,
                                s.timers_fired,
                                s.frames,
                                s.sync_layouts,
                                s.sync_layout_ms,
                            )
                        })
                        .unwrap_or_default();
                    let o = pr.js_stats;
                    eprintln!(
                        "rush --renderer: 1 s: {} voltas · JS {:.0} ms (tarefas {} · timers {} · rAF {} · layouts síncronos {} em {:.0} ms) · quadros {:.0} ms ({} enviados; tick {:.0} · raster {:.0} · composição {:.0}; dano {:.0} kpx)",
                        pr.turns,
                        pr.js.as_secs_f64() * 1000.0,
                        js.0.saturating_sub(o.0),
                        js.1.saturating_sub(o.1),
                        js.2.saturating_sub(o.2),
                        js.3.saturating_sub(o.3),
                        (js.4 - o.4).max(0.0),
                        pr.frame.as_secs_f64() * 1000.0,
                        self.frame_seq - pr.frames,
                        pr.tick.as_secs_f64() * 1000.0,
                        pr.raster.as_secs_f64() * 1000.0,
                        pr.compose.as_secs_f64() * 1000.0,
                        pr.damage_kpx,
                    );
                    *pr = Profile::new(self.frame_seq);
                    pr.js_stats = js;
                }
            }
            if std::mem::take(&mut self.rehover) {
                if let Some((x, y)) = self.mouse {
                    self.mouse_move(x, y);
                    self.maybe_frame();
                }
            }
            self.renew_cursor();
            self.maybe_capture();
            self.shot_step();
            self.observe_idle();
            self.report_typed();
            self.attach_late_js();
            self.devtools_tick();
            self.reader_tick();
        }
    }

    /// Avisa o navegador quando passa a haver (ou não) texto digitado que
    /// se perderia com a página: a aba não dorme.
    fn report_typed(&mut self) {
        let on = self
            .page
            .as_ref()
            .and_then(|p| p.js.as_ref())
            .is_some_and(PageJs::has_typed);
        if on != std::mem::replace(&mut self.typed, on) {
            self.out.send(&ToBrowser::Typed(on));
        }
    }

    /// Marca quando a página fica ociosa (`perf.rs`).
    fn observe_idle(&mut self) {
        let quiet = self.loaded_nav == self.nav
            && self.page.as_ref().is_some_and(|p| {
                p.pending_images == 0
                    && !p.dom_dirty
                    && p.js.as_ref().map_or(true, PageJs::quiet)
                    && p.live.is_some()
            })
            && !(self.visible && self.dirty());
        let live = self
            .page
            .as_ref()
            .and_then(|p| p.live.as_ref())
            .map(|l| l.stats);
        self.perf.observe(quiet, live.as_ref());
    }

    /// Quanto dormir até o próximo trabalho com hora marcada.
    fn wait_time(&self) -> Duration {
        let now_i = Instant::now();
        let mut until = now_i + Duration::from_secs(1);
        let mut sooner = |t: Instant| {
            if t < until {
                until = t;
            }
        };
        if let Some(t) = self.shot.wake() {
            sooner(t);
        }
        if let Some(t) = self.forms.wake() {
            sooner(t);
        }
        if let Some(t) = self.drag.wake() {
            sooner(t);
        }
        if let Some(t) = self.spell_due {
            sooner(t);
        }
        let running = self
            .page
            .as_ref()
            .filter(|_| !self.shot.frozen())
            .and_then(|p| p.js.as_ref());
        if let Some(js) = running {
            // Passos da roda por contar valem como um timer vencido.
            let told = self.wheels.untold().then_some(now_i);
            if let Some(w) = told.or_else(|| js.next_wake()) {
                // Em segundo plano, timers no máximo uma vez por segundo.
                let w = if self.visible {
                    w
                } else {
                    w.max(self.last_hidden_pump + Duration::from_secs(1))
                };
                let w = if self.scrolling() && self.pdf.is_none() {
                    // O mesmo intervalo de `pump_js`.
                    w.max(self.last_js_pump + SCROLL_JS_GAP)
                } else {
                    w
                };
                sooner(w);
            }
        }
        if let Some(t) = self.rebuild_due() {
            sooner(t);
        }
        if let Some(p) = self.page.as_ref() {
            if !p.pending_image_keys.is_empty() {
                sooner(p.last_rebuild + scroll_layout_gap(p));
            }
        }
        if let Some(t) = self.devtools_wake() {
            sooner(t);
        }
        if let Some(t) = self.reading.wake() {
            sooner(t);
        }
        if self.can_frame() {
            if self.dirty() {
                return Duration::ZERO;
            }
            if let Some(t) = self.anims.wake() {
                sooner(t);
            }
            let now = self.now();
            if let Some(t) = self.clock.next(now, self.wanted_frame(now), true) {
                sooner(self.epoch + Duration::from_secs_f64(t.max(0.0) / 1000.0));
            }
        }
        if let Some(c) = &self.capture {
            sooner(c.deadline.min(now_i + Duration::from_millis(50)));
        }
        if let Some(t) = self.perf.wake() {
            sooner(t);
        }
        until.saturating_duration_since(now_i)
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Msg(m) => self.message(m),
            Event::Loaded {
                nav,
                url,
                error,
                result,
                fonts,
                requested_images,
                cosmetics,
                pdf,
                prepared,
            } => {
                self.on_loaded(
                    nav,
                    url,
                    error,
                    result,
                    fonts,
                    requested_images,
                    pdf,
                    prepared,
                );
                if let Some(p) = self.page.as_mut().filter(|_| nav == self.nav) {
                    p.cosmetics = cosmetics;
                }
            }
            Event::Pdf { nav, out } => {
                if nav == self.nav {
                    self.pdf_result(out);
                }
            }
            Event::Cosmetics { nav, css } => {
                if let Some(p) = self.page.as_mut().filter(|_| nav == self.nav) {
                    let new = p
                        .cosmetics
                        .as_ref()
                        .is_some_and(|c| c.add(&mut p.page, &css));
                    if new {
                        if let Some(l) = p.live.as_mut() {
                            l.invalidate_style_sheets();
                        }
                        if let Some(js) = p.js.as_mut() {
                            js.web().sheets_touched();
                        }
                    }
                }
            }
            Event::Images {
                nav,
                images,
                failed,
                dynamic,
            } => {
                self.tell_images(nav, &images, failed);
                let scrolling = self.scrolling();
                if let Some(p) = self.page.as_mut().filter(|_| nav == self.nav) {
                    if dynamic {
                        p.pending_images = p.pending_images.saturating_sub(1);
                    }
                    if !images.is_empty() {
                        let mut keys: HashSet<String> =
                            images.iter().map(|i| i.key.clone()).collect();
                        let had: Vec<Box<str>> = p.page.images.keys().cloned().collect();
                        for mut item in images {
                            p.restoring_images.remove(&item.key);
                            if let Some(bytes) = item.animated.take() {
                                let img = &item.picture.image;
                                let size = (img.width, img.height);
                                self.anims.start(item.key.clone(), bytes, size, &self.tx);
                            }
                            p.image_store.insert_fetched(item, &mut p.page.images);
                        }
                        p.page.stats.images = p.page.images.len();
                        // Alguma saiu para dar lugar a estas: quem a usava
                        // também muda.
                        // E as que não couberam não mudam nada.
                        keys.retain(|k| p.page.images.contains_key(k.as_str()));
                        let gone = had.into_iter().map(String::from);
                        keys.extend(gone.filter(|k| !p.page.images.contains_key(k.as_str())));
                        if let Some(js) = p.js.as_mut() {
                            js.web().images_arrived(&p.page, &keys);
                        }
                        // Fora da vista ninguém tem pressa: vão juntas.
                        let wait = scrolling || !p.image_store.needs_any(&keys);
                        p.pending_image_keys.extend(keys);
                        if let (false, Some(l)) = (wait, p.live.as_mut()) {
                            let keys = std::mem::take(&mut p.pending_image_keys);
                            l.images_arrived(&p.page, &keys);
                            // Só depois do layout se sabe se o tamanho em que
                            // foram decodificadas basta.
                            p.force_image_sync = true;
                        }
                    }
                }
            }
            Event::Anim(r) => self.anims.ready(r),
            Event::Fonts { nav, fonts, asked } => self.fonts_arrived(nav, fonts, asked),
            Event::Sprite { nav, got } => self.sprite_arrived(nav, got),
            Event::LoadDone { nav } => {
                if nav == self.nav {
                    self.first_fonts_done();
                    self.loaded_nav = nav;
                    if let Some(a) = self.page.as_mut().and_then(|p| p.aim.as_mut()) {
                        a.loaded();
                    }
                    self.forms_loaded();
                    self.perf.loaded();
                    self.out.send(&ToBrowser::Loaded { nav });
                    self.frames_loaded();
                }
            }
            Event::Js => {}
            Event::Quit => self.quit = true,
        }
    }

    fn message(&mut self, m: ToRenderer) {
        match m {
            ToRenderer::Init { js, reduced_motion } => {
                self.cfg.js = js;
                rush_engine::set_prefers_reduced_motion(reduced_motion);
            }
            ToRenderer::Prefs(p) => self.apply_prefs(&p),
            ToRenderer::Privileged(msg) => {
                // Só a página interna com o canal instalado recebe.
                if let Some(p) = self.page.as_mut() {
                    if crate::privileged::is_privileged(&p.page.url) {
                        if let Some(js) = p.js.as_mut() {
                            js.dispatch_embedder(&mut p.page, &msg);
                            let _ = self.tx.send(Event::Js);
                        }
                    }
                }
            }
            ToRenderer::Devtools(msg) => self.devtools_message(&msg),
            ToRenderer::Frames(m) => self.frames_message(m),
            ToRenderer::Fill(c) => {
                self.forms.touched();
                self.fill_command(&c)
            }
            ToRenderer::Picked(a) => {
                self.forms.touched();
                self.picked(&a)
            }
            ToRenderer::BeforeUnload(id) => self.before_unload(id),
            ToRenderer::Reader(msg) => self.reader_message(&msg),
            ToRenderer::Commit(c) => self.commit(c),
            ToRenderer::Expect { nav, url } => self.expect(nav, url),
            ToRenderer::Entry {
                before,
                after,
                scroll,
                form,
            } => {
                self.entry = Some(history::Entry {
                    before,
                    after,
                    scroll,
                    form,
                })
            }
            ToRenderer::Resize { view, surface } => {
                self.view = view;
                self.surface = surface.and_then(|s| {
                    if s.handle == 0 {
                        Some(Surface::Inline {
                            px: vec![0; s.width as usize * s.height as usize],
                            w: s.width,
                            h: s.height,
                        })
                    } else {
                        // SAFETY: o handle veio do navegador para este processo
                        // (ou para esta thread) e só este `Shm` o usa.
                        match unsafe { rush_sys::Shm::open(s.handle, s.bytes as usize) } {
                            Ok(shm) if shm.len() >= s.width as usize * s.height as usize * 4 => {
                                Some(Surface::Shared {
                                    shm,
                                    w: s.width,
                                    h: s.height,
                                })
                            }
                            _ => None,
                        }
                    }
                });
                if self.surface.is_none() {
                    self.raster.release();
                }
                // Superfície nova: nada pendente de confirmação nela.
                self.awaiting_ack = false;
                self.full = true;
            }
            ToRenderer::Visibility(v) => {
                self.visible = v;
                if let Some(p) = self.page.as_mut() {
                    if let Some(js) = p.js.as_mut() {
                        js.set_visible(&mut p.page, v);
                    }
                }
                if !v {
                    // Segundo plano: solta layout, raster, bitmaps decodificados e
                    // roda GC no runtime JS para devolver memória ao SO.
                    self.raster.release();
                    self.anims.clear();
                    if let Some(p) = self.page.as_mut() {
                        p.live = None;
                        p.image_store.evict_all(&mut p.page.images);
                        p.restoring_images.clear();
                        p.last_image_sync_y = None;
                        p.page.stats.images = p.page.images.len();
                        if let Some(js) = p.js.as_mut() {
                            js.gc(&mut p.page);
                        }
                    }
                    if !self.thread_mode {
                        rush_sys::trim_memory();
                    }
                } else if let Some(p) = self.page.as_mut() {
                    p.force_image_sync = true;
                }
                self.full = true;
            }
            ToRenderer::Input { seq, event } => {
                self.last_input = seq;
                if matches!(
                    event,
                    InputEvent::Click { .. }
                        | InputEvent::MouseDown { .. }
                        | InputEvent::MouseUp { .. }
                        | InputEvent::Key { .. }
                        | InputEvent::KeyDown { .. }
                        | InputEvent::Compose { .. }
                        | InputEvent::PasteClip(_)
                        | InputEvent::Drag(
                            rush_ipc::DragIn::Drop(_) | rush_ipc::DragIn::End { .. }
                        )
                ) {
                    self.last_gesture = Some(Instant::now());
                    self.forms.touched();
                }
                if !self.frame_input(seq, &event) {
                    self.input(event);
                }
            }
            ToRenderer::FrameAck => {
                self.awaiting_ack = false;
                if let Some(t) = self.vstat_sent.take() {
                    VS_ACK_MS.add(t.elapsed().as_millis() as u64);
                }
            }
            ToRenderer::Ping(n) => {
                self.out.send(&ToBrowser::Pong(n));
            }
            ToRenderer::Capture {
                max_height,
                js_wait_ms,
            } => {
                self.capture = Some(CaptureReq {
                    max_height: max_height.max(1),
                    deadline: Instant::now() + Duration::from_millis(js_wait_ms as u64),
                });
            }
            ToRenderer::Shutdown => self.quit = true,
            ToRenderer::Print { id, options, job } => {
                let result = self.print_job(&options, job);
                self.out.send(&ToBrowser::Printed { id, result });
            }
            ToRenderer::PrintEnd => self.end_print(),
            ToRenderer::StartServiceWorker { url, script } => {
                self.service_worker = Some((url, script));
            }
            ToRenderer::FullscreenChanged(on) => {
                if let Some(p) = self.page.as_mut() {
                    if let Some(js) = p.js.as_mut() {
                        js.fullscreen_changed(&mut p.page, on);
                        let _ = self.tx.send(Event::Js);
                    }
                }
            }
            ToRenderer::Stop => {
                self.warm = None;
                self.nav = self.nav.saturating_add(1);
                self.loader.set_nav(self.nav);
            }
            ToRenderer::Find(c) => self.find_command(c),
            ToRenderer::Menu(o) => self.menu_order(o),
            ToRenderer::Spelled(r) => self.spelled(r),
            ToRenderer::SavePage(o) => self.save_page(o.id, &o.dir),
            ToRenderer::WindowClosed(id) => {
                if let Some(p) = self.page.as_mut() {
                    if let Some(js) = p.js.as_mut() {
                        js.window_closed(&mut p.page, id);
                        let _ = self.tx.send(Event::Js);
                    }
                }
            }
            ToRenderer::SetOpener(v) => {
                self.has_opener = v;
                if let Some(p) = self.page.as_mut() {
                    if let Some(js) = p.js.as_mut() {
                        js.set_has_opener(&mut p.page, v);
                    }
                }
            }
            ToRenderer::PostMessage {
                data,
                origin,
                source_is_opener,
            } => {
                if let Some(p) = self.page.as_mut() {
                    if let Some(js) = p.js.as_mut() {
                        js.dispatch_post_message(&mut p.page, &data, &origin, source_is_opener);
                        let _ = self.tx.send(Event::Js);
                    }
                }
            }
            ToRenderer::FilePicked { id, files } => {
                if let Some(p) = self.page.as_mut() {
                    if let Some(js) = p.js.as_mut() {
                        let data = files
                            .into_iter()
                            .map(|f| PickedFileData {
                                name: f.name,
                                mime: f.mime,
                                bytes: f.bytes,
                                last_modified: f.last_modified,
                            })
                            .collect();
                        js.apply_picked_files(&mut p.page, id, data);
                        p.dom_dirty = true;
                        let _ = self.tx.send(Event::Js);
                    }
                }
            }
            ToRenderer::MediaState(st) => {
                if let Some(p) = self.page.as_mut() {
                    if let Some(js) = p.js.as_mut() {
                        if st.file.is_some_and(|f| !js.apply_media_file(st.id, f)) {
                            return;
                        }
                        js.apply_media_state(
                            &mut p.page,
                            st.id,
                            st.ready_state,
                            st.duration,
                            st.current_time,
                            st.paused,
                            st.ended,
                            st.error,
                        );
                        js.apply_waiting_for_key(st.id, st.waiting_for_key);
                        // Não marca `dom_dirty` sem mutações: `MediaState` chega a cada 100ms
                        // durante o vídeo e `Event::Js` já dispara `js.pump()`, que só invalida
                        // o DOM de forma granular se algum listener realmente alterou o documento.
                        let _ = self.tx.send(Event::Js);
                    }
                }
            }
            ToRenderer::MediaRefused(id) => {
                if let Some(js) = self.page.as_mut().and_then(|p| p.js.as_mut()) {
                    js.refuse_play(id);
                    let _ = self.tx.send(Event::Js);
                }
            }
            ToRenderer::Cdm(reply) => {
                if let Some(js) = self.page.as_mut().and_then(|p| p.js.as_mut()) {
                    js.apply_cdm_reply(reply);
                    let _ = self.tx.send(Event::Js);
                }
            }
            ToRenderer::MediaFrame { id, w, h, rgba } if self.shot.frozen() => {
                self.shot.hold_frame(id, w, h, rgba);
            }
            ToRenderer::MediaFrame { id, w, h, rgba } => {
                self.feed.came(id);
                if crate::vstats::on() {
                    let now_i = Instant::now();
                    if let Some(t) = self.vstat_rx {
                        VS_RX_GAP_MS.add(now_i.duration_since(t).as_millis() as u64);
                    }
                    self.vstat_rx = Some(now_i);
                    if self.vstat_pending {
                        VS_OVERWRITTEN.add(1);
                    }
                    self.vstat_pending = true;
                }
                let t_conv = Instant::now();
                let Some(p) = self.page.as_mut() else { return };
                // Quadros de vídeo são opacos: empacota direto (sem a
                // pré-multiplicação de `from_rgba8`).
                let px: Vec<u32> = rgba
                    .chunks_exact(4)
                    .map(|c| 0xff00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32)
                    .collect();
                let img = std::sync::Arc::new(rush_gfx::Image {
                    width: w,
                    height: h,
                    px,
                });
                if crate::vstats::on() {
                    VS_CONV_US.add(t_conv.elapsed().as_micros() as u64);
                }
                let key: Box<str> = format!("__video:{id}").into_boxed_str();
                let old = p.page.images.get(&key).map(|pic| pic.image.clone());
                if old.is_none() {
                    if let Some(js) = p.js.as_mut() {
                        js.set_video_size(&mut p.page, id, w, h);
                    }
                }
                p.page.images.insert(
                    key,
                    rush_engine::Picture {
                        svg_meet: false,
                        ratio_only: false,
                        image: img.clone(),
                        width: w as f32,
                        height: h as f32,
                    },
                );
                p.page.stats.images = p.page.images.len();
                // Mesmo tamanho do quadro anterior: troca a imagem na display
                // list e repinta só a caixa do vídeo (sem layout). O
                // primeiro quadro (ou uma mudança de tamanho) refaz o layout,
                // que lê esta chave em `paint_replaced`.
                let composited = self.composited.contains_key(&id);
                let known = old.as_ref().is_some_and(|o| (o.width, o.height) == (w, h));
                let swapped = match (old, p.live.as_mut()) {
                    (Some(old), Some(l)) if (old.width, old.height) == (w, h) => {
                        let new = HashMap::from([(Arc::as_ptr(&old), img)]);
                        let mut hit = false;
                        let (page, fixed) = (&mut self.damage, &mut self.fixed_damage);
                        let lists = [(&mut l.tree.items, page), (&mut l.tree.fixed, fixed)];
                        for (items, damage) in lists {
                            anim::swap(items, &new, |_, r| {
                                hit = true;
                                if !composited {
                                    damage.push(r);
                                }
                            });
                        }
                        hit
                    }
                    _ => false,
                };
                if !swapped {
                    // Fora da página (escondido, lido por um canvas), nada na
                    // tela depende dele: o próximo layout lê o quadro novo.
                    if !known {
                        if let Some(l) = p.live.as_mut() {
                            l.invalidate();
                        }
                        self.full = true;
                    }
                }
            }
            ToRenderer::StorageData { id: 0, entries } => {
                self.preloaded_storage = Some(entries);
            }
            // Tratadas na thread do leitor (platform_ipc).
            ToRenderer::PlatformReply { .. }
            | ToRenderer::PlatformEvent { .. }
            | ToRenderer::PermissionResult { .. } => {}
            ToRenderer::HistoryGo { delta, url, scroll } => self.history_go(delta, &url, scroll),
            ToRenderer::Shot(c) => self.shot_command(c),
            ToRenderer::Device(d) => self.set_device(d),
            // Respondidos na thread leitora.
            ToRenderer::FetchDone { .. }
            | ToRenderer::CodeValue { .. }
            | ToRenderer::CookieValue { .. }
            | ToRenderer::DialogDone(_)
            | ToRenderer::StorageData { .. }
            | ToRenderer::StreamHead { .. }
            | ToRenderer::StreamChunk { .. }
            | ToRenderer::StreamEnd { .. }
            | ToRenderer::WsEvent { .. } => {}
        }
    }

    // ---------------------------------------------------- navegação

    fn commit(&mut self, c: Commit) {
        // Páginas de teste do isolamento (só derrubam este processo).
        match c.url.as_str() {
            "about:crash" => {
                if self.thread_mode {
                    panic!("about:crash");
                }
                rush_sys::crash();
            }
            "about:hang" => loop {
                std::thread::sleep(Duration::from_secs(3600));
            },
            _ => {}
        }
        if c.nav < self.nav {
            return;
        }
        crate::navlog::mark(|| format!("renderer: recebeu {}", c.url));
        self.nav = c.nav;
        self.shot_release();
        self.perf.reset();
        let mut media_cmds = Vec::new();
        if let Some(p) = self.page.as_mut() {
            if let Some(js) = p.js.as_mut() {
                media_cmds = js.dispose_media();
            }
        }
        self.send_media_cmds(media_cmds);
        let old = self.page.take();
        self.frames.reset();
        self.pdf = None;
        self.hover_link = None;
        self.full = true;
        self.loader.set_nav(c.nav);
        let nav = c.nav;
        let url = c.url.clone();
        let error = c.error.clone();
        let is_error = error.is_some();
        let privileged = !is_error && crate::privileged::is_privileged(&url);
        let ready = self
            .warm
            .take()
            .filter(|w| w.nav == nav && w.url == url && w.privileged == privileged);
        self.guard = match &ready {
            Some(w) => w.guard.clone(),
            None => guard(
                &self.loader,
                if c.owner.is_empty() { &url } else { &c.owner },
            ),
        };
        // Os leitores (imagem, texto, PDF) são nossos: a política do arquivo
        // não vale para eles.
        if !is_error && rush_engine::is_markup(&c.content_type, &c.body) {
            for (report_only, p) in &c.policy {
                self.guard.rules().add(p, *report_only);
            }
            if let Some(p) = Referrer::from_code(c.referrer) {
                self.guard.rules().set_referrer(p);
            }
        }
        let js = self.wants_js(&url, is_error, pdf::is_pdf(&c.content_type));
        self.late_js = false;
        let plan = LoadPlan {
            js,
            viewport: (self.view.width, self.view.height),
            device: rush_css::device(),
            units: rush_style::export_units(),
        };
        if error.is_none() {
            if let Ok(mut d) = self.loader.doc.lock() {
                *d = Some(Resource {
                    url: c.url,
                    status: c.status,
                    content_type: c.content_type,
                    body: c.body,
                });
            }
        } else if let Ok(mut d) = self.loader.doc.lock() {
            *d = None;
        }
        let loader = (self.loader.clone(), self.guard.clone());
        let platform = self.platform.clone();
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("rush-load".into())
            // Estilo e layout descem a árvore da página; os 2 MB de costume
            // não chegam para uma árvore funda.
            .stack_size(16 << 20)
            .spawn({
                let url = url.clone();
                move || load(nav, url, error, loader, &platform, tx, plan)
            });
        if spawned.is_err() {
            eprintln!("rush --renderer: não foi possível criar a thread de carga");
        }
        // Enquanto a outra thread lê o HTML e o CSS, esta não tem o que
        // fazer: o ambiente JS leva mais de 100 ms para nascer.
        // Se o pedido foi anunciado ([`Self::expect`]), já nasceu.
        if js && !late::can_wait(&url, is_error) {
            let warm = ready.unwrap_or_else(|| Warm {
                nav,
                js: self.warm_js(&url, nav, privileged),
                url,
                privileged,
                guard: self.guard.clone(),
            });
            self.platform
                .bind(warm.js.platform_inbox(), warm.js.waker());
            self.warm = Some(warm);
            crate::navlog::mark(|| "renderer: ambiente JS pronto".into());
        }
        // Soltar uma página grande leva dezenas de ms: só agora, com a outra
        // thread já lendo a nova.
        drop(old);
        crate::navlog::mark(|| "renderer: página anterior solta".into());
    }

    /// O documento de `url` foi pedido à rede: o ambiente JS dele nasce
    /// enquanto isso. A página que está aí continua valendo.
    fn expect(&mut self, nav: u64, url: String) {
        self.warm = None;
        if nav < self.nav || self.frames.inner() || !self.wants_js(&url, false, false) {
            return;
        }
        let privileged = crate::privileged::is_privileged(&url);
        let guard = guard(&self.loader, &url);
        self.warm = Some(Warm {
            nav,
            js: self.warm_js_with(&url, nav, privileged, guard.clone()),
            url,
            privileged,
            guard,
        });
        crate::navlog::mark(|| "renderer: ambiente JS adiantado".into());
    }

    /// A página roda JS? As internas não, exceto as privilegiadas
    /// (configurações, histórico, favoritos, downloads) e o leitor de PDF,
    /// que sempre rodam. As de erro do navegador seguem a preferência (o
    /// script delas é nosso: "Avançado").
    fn wants_js(&self, url: &str, error: bool, pdf: bool) -> bool {
        // `srcdoc` num quadro é conteúdo do site, com os scripts dele.
        let page = !url.starts_with("about:") || (url == "about:srcdoc" && self.frames.inner());
        (self.cfg.js && (error || page)) || (!error && crate::privileged::is_privileged(url)) || pdf
    }

    fn warm_js(&self, url: &str, nav: u64, privileged: bool) -> WarmJs {
        self.warm_js_with(url, nav, privileged, self.guard.clone())
    }

    fn warm_js_with(&self, url: &str, nav: u64, privileged: bool, guard: Arc<Guarded>) -> WarmJs {
        let tx = Mutex::new(self.tx.clone());
        let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Ok(t) = tx.lock() {
                let _ = t.send(Event::Js);
            }
        });
        let loader: Arc<dyn ResourceLoader> = guard;
        let fonts = DocFonts::new(self.fonts.clone(), webfonts::owner(0, nav));
        WarmJs::new(
            url,
            loader,
            (self.view.width, self.view.height),
            waker,
            Some(self.platform.clone() as Arc<dyn rush_webapi::PlatformPort>),
            (!privileged).then(|| self.frames.itself()),
            Rc::new(fonts),
        )
    }

    /// Preferências do usuário: JS e movimento valem na próxima página; o
    /// esquema de cores, já; as fontes e o tamanho mínimo, nos próximos estilos; os quadros, já.
    fn apply_prefs(&mut self, p: &rush_ipc::RendererPrefs) {
        self.cfg.js = p.js;
        self.cfg.spell = p.spellcheck;
        rush_engine::set_prefers_reduced_motion(p.reduced_motion);
        if rush_engine::prefers_dark() != p.dark || rush_engine::forced_colors() != p.contrast {
            rush_engine::set_prefers_dark(p.dark);
            rush_engine::set_forced_colors(p.contrast);
            self.warm = None;
            self.full = true;
            if let Some(page) = self.page.as_mut() {
                // Como na troca de tela: estilos e layout do zero.
                page.live = None;
                page.force_image_sync = true;
                if let Some(js) = page.js.as_mut() {
                    js.scheme_changed(&mut page.page);
                }
            }
            let _ = self.tx.send(Event::Js);
        }
        let hz = if p.frame_rate == 0 {
            240.0
        } else {
            p.frame_rate as f64
        };
        self.clock.interval = 1000.0 / hz;
        use rush_gfx::family;
        let mut changed = false;
        for (id, name) in [
            (family::SERIF, &p.font_serif),
            (family::SANS_SERIF, &p.font_sans),
            (family::MONOSPACE, &p.font_mono),
        ] {
            changed |= self.fonts.set_generic_family(id, Some(name));
        }
        if (rush_style::minimum_font_size() - p.min_font_size).abs() > f32::EPSILON {
            rush_style::set_minimum_font_size(p.min_font_size);
            changed = true;
        }
        if changed {
            self.full = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_loaded(
        &mut self,
        nav: u64,
        url: String,
        error: bool,
        result: Result<Box<Page>, String>,
        fonts: FirstFonts,
        mut requested_images: HashSet<String>,
        pdf: Option<Vec<u8>>,
        prepared: Option<Box<(Prepared, StyleSeed)>>,
    ) {
        if nav != self.nav {
            return;
        }
        crate::navlog::mark(|| "renderer: página montada (fontes)".into());
        self.fill = autofill::Autofill::start(nav);
        let mut error = error;
        let mut page = match result {
            Ok(p) => *p,
            Err(msg) => {
                error = true;
                error_page(&url, &msg, &*self.loader)
            }
        };
        requested_images.extend(page.images.keys().map(|k| k.to_string()));
        let font_owner = webfonts::owner(0, nav);
        let t0 = Instant::now();
        self.fonts.expect_web_fonts(font_owner, fonts.asked);
        let early = webfonts::register(&self.fonts, font_owner, fonts.ready);
        let failed = early.iter().filter(|f| !f.1).map(|f| f.0.as_str());
        self.fonts.web_fonts_failed(font_owner, failed);
        page.stats.fonts = early.iter().filter(|f| f.1).count();
        page.stats.font_ms += t0.elapsed().as_millis() as u32;
        self.fonts.retain_owners(|o| o == font_owner);
        let privileged = !error && crate::privileged::is_privileged(&page.url);
        let warm = self
            .warm
            .take()
            .filter(|w| w.nav == nav && w.url == page.url && w.privileged == privileged);
        let late = late::can_wait(&page.url, error);
        self.late_js = late && page.doc.find_element("script").is_some();
        let js = (!late && self.wants_js(&page.url, error, pdf.is_some()))
            .then(|| match warm {
                Some(w) => w.js,
                None => {
                    let w = self.warm_js(&page.url, nav, privileged);
                    self.platform.bind(w.platform_inbox(), w.waker());
                    w
                }
            })
            .map(|mut w| {
                w.set_viewport((self.view.width, self.view.height));
                w.set_local_storage(self.preloaded_storage.take().unwrap_or_default());
                PageJs::attach(w, &mut page)
            });
        // O foco e o que estava sendo digitado eram do documento anterior.
        rush_style::set_focus(None, false);
        rush_style::fields::reset();
        let js = js.map(|mut j| {
            if !privileged {
                self.debug_new_page(&mut j);
            }
            self.attach_dialogs(&mut j);
            if self.has_opener {
                j.set_has_opener(&mut page, true);
            }
            if privileged {
                match j.install_embedder(&mut page, crate::privileged::bootstrap()) {
                    Ok(()) => {
                        for m in j.take_embedder() {
                            self.out.send(&ToBrowser::Privileged(m));
                        }
                    }
                    Err(e) => eprintln!("rush --renderer: canal interno: {e}"),
                }
            } else if pdf.is_some() {
                // O canal do leitor termina neste processo (`pdf.rs`).
                if let Err(e) = j.install_embedder(&mut page, pdf::bootstrap()) {
                    eprintln!("rush --renderer: leitor de PDF: {e}");
                }
            }
            j
        });
        let mut entry = self.entry.take().unwrap_or_default();
        let (prepared, seed) = prepared.map(|b| (Box::new(b.0), b.1)).unzip();
        let js = js.map(|mut j| {
            // O ambiente foi montado no pedido; os quadros da aba podem ter
            // mudado até o documento chegar.
            if !privileged {
                let tree = self.frames.itself().tree;
                j.web().set_frame_tree(&mut page, tree);
            }
            if !self.frames.inner() {
                j.web().set_history_around(entry.before, entry.after);
                let form = std::mem::take(&mut entry.form);
                let rest = if form.0.is_empty() {
                    FormState::default()
                } else {
                    j.web().restore_form(&mut page, form.clone())
                };
                self.forms = forms::Forms::start(form, rest);
            }
            let (w, h) = (self.view.width, self.view.height);
            if let Some(seed) =
                seed.filter(|_| prepared.as_ref().is_some_and(|r| r.fits(&page, w, h)))
            {
                j.seed_styles(&mut page, seed);
            }
            j
        });
        let has_js = js.is_some();
        crate::navlog::mark(|| "renderer: página entregue ao JS".into());
        self.out.send(&ToBrowser::Committed {
            nav,
            url: page.url.clone(),
            title: clip(&page.title, 2048),
        });
        self.icon_urls.clear();
        if !error && !self.frames.inner() {
            let urls = page.favicon_urls(&*self.loader);
            self.fetch_icon(urls);
        }
        self.reading = reading::Watch::new(&page.url, error || pdf.is_some());
        let aim = history::Aim::new(&page.url, entry.scroll);
        let generation = self.gen();
        self.page = Some(PageState {
            page,
            live: None,
            prepared,
            generation,
            scroll: SmoothScroll::new(),
            scroll_y: 0.0,
            across: SmoothScroll::new(),
            scroll_x: 0.0,
            want_scroll: None,
            aim,
            js,
            layout_ms: 0,
            font_owner,
            dom_dirty: false,
            dom_mutations: Vec::new(),
            journal_pos: 0,
            cosmetics: None,
            images_dirty: has_js,
            requested_images,
            pending_images: 0,
            first_fonts: HashSet::new(),
            image_store: ImageStore::default(),
            last_image_sync_y: None,
            last_image_sync_at: Instant::now(),
            force_image_sync: true,
            pending_image_keys: HashSet::new(),
            restoring_images: HashSet::new(),
            last_rebuild: Instant::now(),
            rebuild_cost: Duration::ZERO,
            find: find::Find::default(),
            text_runs: Vec::new(),
            text_runs_gen: u64::MAX,
            sel_anchor: None,
            sel_focus: None,
            sel_rects: Vec::new(),
            sel_text: String::new(),
            sel_dragging: false,
            sel_drag_origin: (0.0, 0.0),
            sel_moved: false,
            sel_last_click: None,
        });
        self.anims.clear();
        // Uma imagem aberta direto entra no mesmo armazém das outras: volta
        // depois de a aba ficar escondida, e anima.
        if let Some(p) = self.page.as_mut() {
            if let Some(mut item) = p.page.doc_image.take() {
                if let Some(bytes) = item.animated.take() {
                    let size = (item.picture.image.width, item.picture.image.height);
                    self.anims.start(item.key.clone(), bytes, size, &self.tx);
                }
                p.image_store.insert_fetched(item, &mut p.page.images);
            }
        }
        self.first_fonts_asked(early);
        if let Some(p) = self.page.as_mut() {
            p.leave_images();
        }
        self.hover_link = None;
        self.wheels.new_page();
        self.full = true;
        if let Some(data) = pdf {
            self.pdf_start(data);
        }
        self.devtools_page_loaded();
        self.frames_ready();
    }

    // ------------------------------------------------------------- JS

    /// Quando refazer estilo e layout depois de mudanças do JS. Sem
    /// invalidação incremental vinda do DOM, cada refação é do zero (dezenas
    /// de ms numa página grande): com a página mudando sem parar (contadores,
    /// carrosséis por timer), refazer a cada quadro derrubaria a rolagem.
    /// Então as mudanças se juntam: no máximo uma refação a cada
    /// max(100 ms, 4 × o custo da última) (≤ 20% de CPU), e durante a
    /// rolagem a página rola com o layout que tem por mais tempo
    /// ([`scroll_layout_gap`]).
    fn rebuild_due(&self) -> Option<Instant> {
        let p = self.page.as_ref()?;
        if !p.dom_dirty || p.live.is_none() || !self.visible {
            return None;
        }
        let granular = journal_changes(p).is_some_and(|c| !c.is_empty())
            && !p
                .dom_mutations
                .iter()
                .any(|m| matches!(m, DomMutation::StyleSheets));
        let mut gap = if granular {
            Duration::from_millis(16)
        } else {
            (p.rebuild_cost * 4).max(Duration::from_millis(16))
        };
        // As páginas de um PDF entram enquanto ele rola.
        if self.scrolling() && self.pdf.is_none() {
            gap = gap.max(scroll_layout_gap(p));
        }
        Some(p.last_rebuild + gap)
    }

    /// Já dá para refazer o layout com as imagens que esperam?
    fn scroll_layout_due(&self) -> bool {
        self.page
            .as_ref()
            .is_some_and(|p| p.last_rebuild.elapsed() >= scroll_layout_gap(p))
    }

    /// O usuário está rolando (animação de rolagem ou roda há pouco).
    fn scrolling(&self) -> bool {
        self.last_scroll_input.elapsed() < Duration::from_millis(200)
            || self.page.as_ref().is_some_and(PageState::moving)
    }

    /// O clique vale para o que a página é agora: se o que está desenhado sob
    /// o ponteiro já saiu do documento (menus que se refazem ao passar o
    /// mouse), o layout não espera a vez dele.
    fn catch_up(&mut self, x: f32, y: f32) {
        let now = self.now();
        let Some(p) = self.page.as_mut() else { return };
        if devtools::stale_at(p, now, x, y) {
            p.dom_dirty = true;
            self.apply_changes_now();
            let now = self.now();
            self.tick(now);
        }
    }

    fn apply_dom_changes(&mut self) {
        let due = self.rebuild_due();
        let unlaid = self.page.as_ref().is_some_and(|p| p.live.is_none());
        if unlaid || due.is_some_and(|t| Instant::now() >= t) {
            self.apply_changes_now();
        }
    }

    fn apply_changes_now(&mut self) {
        let Some(p) = self.page.as_mut() else { return };
        if !p.dom_dirty {
            return;
        }
        let mutations = std::mem::take(&mut p.dom_mutations);
        // O diário do documento diz onde ele mudou (até 4096 mudanças,
        // inclusive as feitas fora do JS); a lista do runtime desiste
        // em 64 e virava uma cascata inteira a cada troca de slide de
        // um carrossel React. Dela só vale a troca de folhas de estilo.
        let changes = journal_changes(p).map(<[Change]>::to_vec);
        p.journal_pos = p.page.doc.journal_pos();
        if let Some(c) = p.cosmetics.as_mut() {
            let all = [Change::Subtree(rush_dom::NodeId::ROOT)];
            let nodes = changes
                .as_deref()
                .unwrap_or(&all)
                .iter()
                .filter_map(|c| match c {
                    Change::Attr { node, style, .. } => (!style).then_some((*node, false)),
                    Change::Subtree(node) | Change::Children(node) => Some((*node, true)),
                    Change::Full => None,
                });
            c.changed(&p.page.doc, nodes, self.nav, &self.platform, &self.tx);
        }
        if mutations
            .iter()
            .any(|m| matches!(m, DomMutation::StyleSheets))
        {
            p.prepared = None;
        }
        if let Some(l) = p.live.as_mut() {
            match changes {
                Some(ch) if !ch.is_empty() || !mutations.is_empty() => {
                    l.apply_changes(&p.page, &ch);
                    if mutations
                        .iter()
                        .any(|m| matches!(m, DomMutation::StyleSheets))
                    {
                        l.invalidate_style_sheets();
                    }
                }
                _ => l.invalidate_dom(),
            }
        }
        p.dom_dirty = false;
        self.rehover = true;
    }

    fn queue_dynamic_images(&mut self) {
        let can_frame = self.can_frame();
        let capturing = self.capture.is_some();
        let Some(p) = self.page.as_mut() else { return };
        if !p.images_dirty {
            return;
        }
        // Espera o próximo layout para reaproveitar os estilos de `live`, a menos
        // que não haja quadro ativo (captura).
        if p.dom_dirty && can_frame && !capturing {
            return;
        }
        // Sem `live` (aba em segundo plano, que solta o layout, ou antes do
        // primeiro quadro), os estilos sairiam de uma cascata inteira só
        // para achar imagens novas: centenas de ms numa página grande a
        // cada rodada do JS. As imagens esperam a aba voltar à frente (lá
        // elas seriam soltas de qualquer jeito); `images_dirty` fica.
        if p.live.is_none() && !capturing {
            // Os `load` e `error` delas não esperam.
            p.leave_images();
            return;
        }
        p.images_dirty = false;
        p.retry_images();
        // O conteúdo criado por JS também estreia pesos e famílias.
        if !webfonts::disabled() {
            let styles = p.live.as_ref().map(Live::styles);
            let fonts = p.page.font_requests_unseen(styles, &p.requested_images);
            self.fetch_fonts(fonts);
        }
        self.queue_sprites();
        let Some(p) = self.page.as_mut() else { return };
        let mut reqs = p.page.image_requests_unseen(
            p.live.as_ref().map(Live::styles),
            &*self.guard,
            &p.requested_images,
        );
        reqs.retain(|r| !r.lazy);
        for r in &reqs {
            p.requested_images.insert(r.key.clone());
        }
        p.leave_images();
        if reqs.is_empty() {
            return;
        }
        p.pending_images += 1;
        let nav = self.nav;
        let loader = self.guard.clone();
        let tx = self.tx.clone();
        let spawned = std::thread::Builder::new()
            .name("rush-dyn-images".into())
            .spawn(move || {
                let decoder = rush_image::Decoder;
                fetch_images_to(&tx, nav, &reqs, &*loader, &decoder);
            });
        if spawned.is_err() {
            p.pending_images = p.pending_images.saturating_sub(1);
        }
    }

    fn pump_js(&mut self) {
        if self.shot.frozen() {
            return;
        }
        let visible = self.visible;
        if !visible {
            if self.last_hidden_pump.elapsed() < Duration::from_secs(1) {
                // Só tarefas de rede em segundo plano: timers esperam.
                return;
            }
            self.last_hidden_pump = Instant::now();
        } else if self.scrolling()
            && self.pdf.is_none()
            && self.last_js_pump.elapsed() < SCROLL_JS_GAP
        {
            // Rolando: os quadros primeiro. Tarefas, timers e
            // `requestAnimationFrame` da página (que em sites reais forçam
            // layouts de centenas de ms) rodam só a cada
            // `SCROLL_JS_GAP` até a rolagem parar, como a rolagem assíncrona dos
            // outros navegadores: a página vê a rolagem com atraso.
            return;
        }
        self.last_js_pump = Instant::now();
        self.tell_wheels();
        let view = (self.view.width, self.view.height);
        let Some(p) = self.page.as_mut() else { return };
        let Some(js) = p.js.as_mut() else { return };
        self.fonts.set_scope(Some(p.font_owner));
        let live_boxes = p.live.is_some();
        js.set_frame_interval(self.clock.interval);
        let at = (p.scroll_x, p.want_scroll.unwrap_or(p.scroll_y));
        let fonts = self.fonts.clone();
        let share = self.share.slice(self.scrolling());
        let out =
            self.run_js(|js, page| js.pump(page, view, at, visible, live_boxes, &share, &*fonts));
        self.tell_unload_guard();
        let (Some(out), Some(p)) = (out, self.page.as_mut()) else {
            return;
        };
        if out.dirty {
            // Documento mudou: estilos e layout incrementais/do zero, quando couber
            // (`apply_dom_changes`).
            p.dom_dirty = true;
            // Imagens novas só podem vir de algo além de um `style` sem
            // `url(`: uma animação feita em JS (opacidade, transformação a
            // cada quadro) não refaz a varredura do documento atrás delas.
            let doc = &p.page.doc;
            let style_only = !out.mutations.is_empty()
                && out.mutations.iter().all(|m| match m {
                    DomMutation::Attr { node, name } if name == "style" => !doc
                        .element(*node)
                        .and_then(|e| e.attr("style"))
                        .is_some_and(|v| v.contains("url(")),
                    _ => false,
                });
            if !style_only {
                p.images_dirty = true;
            }
            if !out.mutations.is_empty() {
                if p.dom_mutations.len() + out.mutations.len() > 512 {
                    p.dom_mutations.clear();
                    p.dom_mutations.push(DomMutation::Full);
                } else {
                    p.dom_mutations.extend(out.mutations);
                }
            }
        }
        // `window.open` sem um clique ou tecla recente (ativação
        // transitória, 5 s como no HTML) é pop-up: o navegador decide.
        let activated = self
            .last_gesture
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        for w in out.windows {
            use rush_ipc::WindowOp as Op;
            use rush_webapi::{NavRequest, WindowOp};
            let m = match w {
                NavRequest::Window { id, url, features } => ToBrowser::OpenWindow {
                    id,
                    url,
                    features: clip(&features, 4096),
                    gesture: activated,
                },
                NavRequest::WindowOp { id, op } => ToBrowser::WindowOp {
                    id,
                    op: match op {
                        WindowOp::Close => Op::Close,
                        WindowOp::Focus => Op::Focus,
                        WindowOp::Navigate(u) => Op::Navigate(u),
                    },
                },
                NavRequest::Download { url, name, made } => {
                    save::send(&self.out, url, name, made);
                    continue;
                }
                _ => continue,
            };
            self.out.send(&m);
        }
        if let Some((x, y)) = out.scroll {
            p.across.jump(x);
            p.scroll_x = x;
            p.scroll.jump(y);
            p.scroll_y = y;
            // Conteúdo criado agora e ainda sem layout: a posição volta a
            // valer quando a página crescer.
            let end = p
                .live
                .as_ref()
                .map_or(0.0, |l| l.tree.height - self.view.height);
            p.want_scroll = (p.dom_dirty && y > end).then_some(y);
            p.aim = None;
        }
        if let Some(live) = p.live.as_mut() {
            for (n, to) in out.box_scrolls {
                live.set_box_scroll(n, to);
            }
        }
        if let Some(t) = out.title {
            self.out.send(&ToBrowser::Title(clip(&t, 2048)));
        }
        let icons = (out.icon && !self.frames.inner() && p.page.status == 200)
            .then(|| p.page.favicon_urls(&*self.loader));
        self.fill.leaving |= out.navigate.is_some();
        if out.navigate.is_none() && out.reload {
            self.out.send(&ToBrowser::Reload);
        }
        if let Some(clip) = out.clipboard {
            self.out.send(&ToBrowser::Copy(clip));
        }
        if out.selection_cleared && forget_page_selection(p) {
            self.full = true;
        }
        if let Some(entries) = out.local_storage {
            self.out.send(&ToBrowser::SetStorage {
                url: p.page.url.clone(),
                entries,
            });
        }
        let pdf_messages = if self.pdf.is_some() {
            out.embedder
        } else {
            for m in out.embedder {
                self.out.send(&ToBrowser::Privileged(m));
            }
            Vec::new()
        };
        for (target_origin, data, to_opener) in out.post_messages {
            self.out.send(&ToBrowser::PostMessage {
                target_origin,
                data,
                source_url: p.page.url.clone(),
                to_opener,
            });
        }
        for (id, accept, multiple) in out.file_picks {
            self.out.send(&ToBrowser::PickFile {
                id,
                accept,
                multiple,
            });
        }
        if let Some(a) = out.picker {
            // Um limite absurdo do HTML não vale nada: vai vazio.
            let short = |s: String| {
                if s.len() > rush_ipc::MAX_PICKER_TEXT {
                    String::new()
                } else {
                    s
                }
            };
            self.out.send(&ToBrowser::Picker(rush_ipc::PickerAsk {
                nav: self.nav,
                node: a.node,
                kind: a.kind,
                rect: [a.rect.x, a.rect.y, a.rect.w, a.rect.h],
                value: short(a.value),
                min: short(a.min),
                max: short(a.max),
                step: short(a.step),
                options: a.options,
            }));
        }
        self.send_media_cmds(out.media_commands);
        self.history_ops(out.history);
        if let Some((url, replace)) = out.navigate {
            self.forms_flush();
            match out.post {
                Some(post) => {
                    self.out.send(&ToBrowser::NavigatePost { url, post });
                }
                None => {
                    if !self.go_fragment(&url) {
                        let replace = replace || self.redirecting();
                        self.go(url, replace);
                    }
                }
            }
        }
        if let Some(urls) = icons {
            self.fetch_icon(urls);
        }
        self.frames_flush();
        for m in pdf_messages {
            self.pdf_message(&m);
        }
    }

    /// Busca o primeiro dos `urls` que for um ícone e o manda à janela.
    fn fetch_icon(&mut self, urls: Vec<String>) {
        if urls.is_empty() || urls == self.icon_urls {
            return;
        }
        self.icon_urls = urls.clone();
        let (nav, loader, out) = (self.nav, self.loader.clone(), self.out.clone());
        let _ = std::thread::Builder::new()
            .name("rush-favicon".into())
            .spawn(move || {
                let current = || loader.nav.load(Ordering::Acquire) == nav;
                for url in urls {
                    if !current() {
                        return;
                    }
                    let Ok(res) = loader.fetch_subresource(&url) else {
                        continue;
                    };
                    if !(200..300).contains(&res.status) {
                        continue;
                    }
                    let side = rush_ipc::MAX_FAVICON_SIDE;
                    let ct = &res.content_type;
                    let dec = rush_image::Decoder;
                    if let Some(img) = rush_engine::icon_from_bytes(&res.body, ct, &dec, side) {
                        if current() {
                            out.send(&ToBrowser::Favicon {
                                width: img.width,
                                height: img.height,
                                rgba: img.to_rgba8(),
                            });
                        }
                        return;
                    }
                }
            });
    }

    fn send_media_cmds(&mut self, cmds: Vec<(u32, MediaCmd)>) {
        for (id, cmd) in cmds {
            let ipc_cmd = match cmd {
                MediaCmd::Load(load) => MediaCommandKind::Load(load),
                MediaCmd::Play => MediaCommandKind::Play,
                MediaCmd::Pause => MediaCommandKind::Pause,
                MediaCmd::Seek(time_secs) => MediaCommandKind::Seek { time_secs },
                MediaCmd::SetVolume(volume, muted) => MediaCommandKind::SetVolume { volume, muted },
                MediaCmd::Dispose => MediaCommandKind::Dispose,
                MediaCmd::MseOpen => MediaCommandKind::MseOpen,
                MediaCmd::MseTracks(tracks) => MediaCommandKind::MseTracks(
                    tracks
                        .into_iter()
                        .map(|t| rush_ipc::MseTrackMsg {
                            key: t.key,
                            video: t.video,
                            codec: t.codec,
                            config: t.config,
                            width: t.width,
                            height: t.height,
                            sample_rate: t.sample_rate,
                            channels: t.channels,
                        })
                        .collect(),
                ),
                MediaCmd::MseSamples(samples) => {
                    // Mensagens de até ~16 MB (o teto do IPC é 64 MB).
                    let mut batch = Vec::new();
                    let mut size = 0usize;
                    for s in samples {
                        size += s.data.len() + 64;
                        batch.push(rush_ipc::MseSampleMsg {
                            key: s.key,
                            pts: s.pts,
                            dts: s.dts,
                            duration: s.duration,
                            keyframe: s.keyframe,
                            data: s.data,
                            enc: s.enc.as_ref().map(rush_cdm::encryption_to_msg),
                        });
                        if size >= 16 << 20 || batch.len() >= rush_ipc::MAX_MSE_SAMPLES {
                            let cmd = MediaCommandKind::MseSamples(std::mem::take(&mut batch));
                            self.out.send(&ToBrowser::MediaCommand { id, cmd });
                            size = 0;
                        }
                    }
                    if batch.is_empty() {
                        continue;
                    }
                    MediaCommandKind::MseSamples(batch)
                }
                MediaCmd::MseRemove { keys, start, end } => {
                    MediaCommandKind::MseRemove { keys, start, end }
                }
                MediaCmd::MseDuration(d) => MediaCommandKind::MseDuration(d),
                MediaCmd::MseEnd(b) => MediaCommandKind::MseEnd(b),
                MediaCmd::SetPlaybackRate(r) => MediaCommandKind::SetPlaybackRate(r),
                MediaCmd::SetMediaKeys(k) => MediaCommandKind::SetMediaKeys(k),
                // Caminho protegido: conferido contra os tetos do IPC (fora
                // deles, não vai).
                other => match other.into_protected_ipc() {
                    Some(c) => c,
                    None => continue,
                },
            };
            self.out.send(&ToBrowser::MediaCommand { id, cmd: ipc_cmd });
        }
        // EME: pedidos ao CDM (que mora no processo do navegador).
        let cdm = self
            .page
            .as_mut()
            .and_then(|p| p.js.as_mut())
            .map(|js| js.take_cdm_requests())
            .unwrap_or_default();
        for req in cdm {
            self.out.send(&ToBrowser::Cdm(req));
        }
        if let Some(on) = self
            .page
            .as_mut()
            .and_then(|p| p.js.as_mut())
            .and_then(|js| js.take_fullscreen_request())
        {
            self.out.send(&ToBrowser::Fullscreen(on));
        }
    }

    // ---------------------------------------------------------- entrada

    fn input(&mut self, ev: InputEvent) {
        // Congelada para a captura de tela: só rola.
        if self.shot.frozen() && !matches!(ev, InputEvent::Wheel(_) | InputEvent::ScrollTo(_)) {
            return;
        }
        if matches!(
            ev,
            InputEvent::Click { .. }
                | InputEvent::MouseDown { .. }
                | InputEvent::KeyDown { .. }
                | InputEvent::Compose { .. }
        ) {
            self.fill.urgent = true;
        }
        // Modo "selecionar elemento" das ferramentas de desenvolvedor: o
        // ponteiro é delas até o botão soltar.
        if self.devtools.inspecting || self.devtools.swallow {
            match ev {
                InputEvent::MouseMove { x, y } => {
                    if self.devtools_pointer(x, y, false) {
                        return;
                    }
                }
                InputEvent::MouseDown { x, y, .. } => {
                    if self.devtools_pointer(x, y, true) {
                        self.devtools.swallow = true;
                        return;
                    }
                }
                InputEvent::MouseUp { .. } | InputEvent::Click { .. } if self.devtools.swallow => {
                    self.devtools.swallow = false;
                    return;
                }
                _ => {}
            }
        }
        let touch = rush_css::device().is_some_and(|d| d.touch);
        match ev {
            InputEvent::Drag(d) => self.drag_event(d),
            // Já estavam a caminho quando o arrasto começou.
            InputEvent::MouseMove { .. } | InputEvent::MouseUp { .. } if self.drag.holds() => {}
            InputEvent::MouseMove { x, y } if touch => self.finger_move(x, y),
            InputEvent::MouseDown {
                x,
                y,
                button: Button::Left,
                mods: m,
            } if touch => self.finger_down(x, y, m),
            InputEvent::MouseUp {
                x,
                y,
                button: Button::Left,
                mods: m,
            } if touch => self.finger_up(x, y, m),
            InputEvent::MouseMove { x, y } => {
                self.mouse = Some((x, y));
                self.mouse_move(x, y);
            }
            InputEvent::MouseLeave => {
                self.mouse = None;
                self.hover(None);
                self.run_js(|js, page| js.mouse_leave(page));
                self.spin_hover(None);
                self.over(None);
            }
            InputEvent::Click {
                x,
                y,
                button,
                mods: m,
            } => self.click(x, y, button, m),
            InputEvent::MouseDown {
                x,
                y,
                button,
                mods: m,
            } => {
                self.mouse_down(x, y, button, m);
                self.over(self.mouse);
            }
            InputEvent::MouseUp {
                x,
                y,
                button,
                mods: m,
            } => {
                self.mouse_up(x, y, button, m);
                self.over(self.mouse);
            }
            InputEvent::Wheel(w) => self.wheel(w),
            InputEvent::ScrollTo(y) => self.scroll_to(y),
            InputEvent::ScrollToX(x) => self.scroll_to_x(x),
            InputEvent::Key { key, mods: m } => self.key(&key, m),
            InputEvent::KeyDown {
                key,
                code,
                text,
                mods: m,
                repeat,
            } => self.key_down(&key, &code, &text, m, repeat),
            InputEvent::KeyUp { key, code, mods: m } => self.key_up(&key, &code, m),
            InputEvent::TextInput(s) => self.text_input(&s),
            InputEvent::Paste(s) => self.paste(&s),
            InputEvent::PasteClip(c) => self.paste_clip(&c),
            InputEvent::Compose { text, commit } => self.compose(&text, commit),
        }
    }

    /// Texto do IME no campo em foco.
    fn compose(&mut self, text: &str, commit: bool) {
        let Some(p) = self.page.as_mut() else { return };
        let Some(js) = p.js.as_mut() else { return };
        js.compose(&mut p.page, text, commit);
        if let Some((x, y, w, h)) = js.compose_area() {
            self.out.send(&ToBrowser::ComposeArea { x, y, w, h });
        }
    }

    fn hover(&mut self, point: Option<(f32, f32)>) {
        let now = self.now();
        let Some(p) = self.page.as_mut() else { return };
        let Some(live) = p.live.as_mut() else { return };
        let point = point.map(|(x, y)| ((x + p.scroll_x, y + p.scroll_y), (x, y)));
        self.fonts.set_scope(Some(p.font_owner));
        let t0 = Instant::now();
        if let Some(up) = live.hover_at(&p.page, point, &*self.fonts, now) {
            if up.full {
                p.layout_ms = t0.elapsed().as_millis() as u32;
                if let Some(js) = p.js.as_mut() {
                    js.sync_boxes(&p.page, live);
                }
            }
            self.absorb(up);
        }
    }

    /// Um estado de fora do documento (`:active`, forçado pelas ferramentas)
    /// mudou em `nodes`.
    fn states_changed(&mut self, nodes: &[rush_dom::NodeId], press: bool) {
        if nodes.is_empty() {
            return;
        }
        let now = self.now();
        let Some(p) = self.page.as_mut() else { return };
        let Some(live) = p.live.as_mut() else { return };
        self.fonts.set_scope(Some(p.font_owner));
        let up = if press {
            live.pressed(&p.page, nodes, &*self.fonts, now)
        } else {
            live.states_changed(&p.page, nodes, &*self.fonts, now)
        };
        if let Some(up) = up {
            if up.full {
                if let Some(js) = p.js.as_mut() {
                    js.sync_boxes(&p.page, live);
                }
            }
            self.absorb(up);
        }
    }

    /// Botão esquerdo apertado no ponto (`None`: soltou): `:active`.
    fn press(&mut self, point: Option<(f32, f32)>) {
        let node = point.and_then(|(x, y)| self.node_at(x, y));
        let Some(p) = self.page.as_ref() else { return };
        let changed = rush_style::state::set_pressed(&p.page.doc, &p.page.sheets, node);
        self.states_changed(&changed, true);
    }

    /// O `<a>` (ou `<area>`) com `href` em volta do que está sob o ponto. O
    /// que cobre um link esconde o link.
    fn link_node_at(&self, x: f32, y: f32) -> Option<rush_dom::NodeId> {
        self.link_above(self.node_at(x, y)?)
    }

    /// O link em que `n` está.
    fn link_above(&self, mut n: rush_dom::NodeId) -> Option<rush_dom::NodeId> {
        let doc = &self.page.as_ref()?.page.doc;
        while !doc.element(n).is_some_and(|e| {
            matches!(&*e.tag, "a" | "area") && (e.attr("href").or(e.attr("xlink:href"))).is_some()
        }) {
            n = doc.flat_parent(n)?;
        }
        Some(n)
    }

    /// O `href` do link `n`, como está escrito.
    fn href_of(&self, n: rush_dom::NodeId) -> Option<&str> {
        let e = self.page.as_ref()?.page.doc.element(n)?;
        e.attr("href").or_else(|| e.attr("xlink:href"))
    }

    /// Atende um pedido da pré-visualização de impressão.
    fn print_job(
        &mut self,
        options: &str,
        job: rush_ipc::PrintJob,
    ) -> Result<rush_ipc::PrintOut, String> {
        use rush_engine::print;
        if self.pdf.is_some() {
            return self.pdf_print(job);
        }
        let nav = self.loaded_nav;
        let Some(p) = self.page.as_mut() else {
            return Err("a página ainda não carregou".into());
        };
        // Outra navegação desde a última: sessão nova.
        if self.print.as_ref().is_some_and(|s| s.nav != nav) {
            self.print = None;
        }
        if self.print.is_none() {
            if let Some(js) = p.js.as_mut() {
                js.print_event(&mut p.page, true);
                let _ = self.tx.send(Event::Js);
            }
            self.print = Some(PrintSession {
                nav,
                options: String::new(),
                doc: None,
            });
        }
        let Some(session) = self.print.as_mut() else {
            return Err("sem sessão de impressão".into());
        };
        if session.doc.is_none() || session.options != options {
            let choice =
                crate::json::Json::parse(options).unwrap_or_else(|_| crate::json::Json::obj());
            let o = crate::printing::options_from(
                &choice,
                &p.page.title,
                &p.page.url,
                crate::json::now_secs(),
            );
            self.fonts.set_scope(Some(p.font_owner));
            session.doc = Some(p.page.print(&*self.fonts, &o, &*self.loader));
            session.options = options.to_string();
        }
        let Some(doc) = session.doc.as_ref() else {
            return Err("paginação falhou".into());
        };
        let pages = doc.pages.len() as u32;
        let mut out = rush_ipc::PrintOut {
            pages,
            page_mm: doc.page_mm,
            width: 0,
            height: 0,
            data: Vec::new(),
        };
        let raster = |page: &print::PrintPage, scale: f32, out: &mut rush_ipc::PrintOut| {
            let (w, h, px) = print::rasterize_page(page, scale, &*self.fonts);
            out.width = w;
            out.height = h;
            out.data = px.iter().flat_map(|v| v.to_le_bytes()).collect();
        };
        match job {
            rush_ipc::PrintJob::Layout => {}
            rush_ipc::PrintJob::Thumb { page, width } => {
                let pg = doc.pages.get(page as usize).ok_or("página inexistente")?;
                raster(pg, width as f32 / pg.width.max(1.0), &mut out);
            }
            rush_ipc::PrintJob::Raster { page, dpi } => {
                let pg = doc.pages.get(page as usize).ok_or("página inexistente")?;
                let mut scale = dpi as f32 / 96.0;
                let px = pg.width * pg.height * scale * scale;
                if px > rush_ipc::MAX_PRINT_PX as f32 * 0.98 {
                    scale *= (rush_ipc::MAX_PRINT_PX as f32 * 0.98 / px).sqrt();
                }
                raster(pg, scale, &mut out);
            }
            rush_ipc::PrintJob::Pdf { pages } => {
                let which = print::parse_ranges(&pages, doc.pages.len());
                let jpeg = p.page.jpeg_source(&*self.loader);
                out.data = print::write_pdf(
                    doc,
                    &which,
                    &*self.fonts,
                    &*self.fonts,
                    &jpeg,
                    Some(crate::json::now_secs() as i64),
                );
                if out.data.len() > rush_ipc::MAX_BODY {
                    return Err("o PDF passou do tamanho máximo".into());
                }
            }
        }
        Ok(out)
    }

    /// Pré-visualização fechada: `afterprint`.
    fn end_print(&mut self) {
        if self.print.take().is_none() {
            return;
        }
        if let Some(p) = self.page.as_mut() {
            if let Some(js) = p.js.as_mut() {
                js.print_event(&mut p.page, false);
                // A página pode ter mudado no `afterprint`: quadro novo.
                let _ = self.tx.send(Event::Js);
            }
        }
    }

    fn set_link(&mut self, link: Option<String>) {
        if link != self.hover_link {
            self.hover_link = link.clone();
            self.out.send(&ToBrowser::HoverLink(link));
        }
    }

    /// O que a pessoa escolheu no calendário (ou nas horas, ou na cor).
    fn picked(&mut self, a: &rush_ipc::PickerAnswer) {
        // Escolha feita para um documento que já saiu.
        if a.nav != self.nav {
            return;
        }
        let Some(p) = self.page.as_mut() else { return };
        let Some(js) = p.js.as_mut() else { return };
        js.web().picker_value(&mut p.page, a.node, &a.value, a.done);
        let _ = self.tx.send(Event::Js);
    }

    /// Diz ao JS quem está pintado sob o ponteiro.
    fn aim(&mut self, x: f32, y: f32) -> Option<rush_dom::NodeId> {
        let target = self.node_at(x, y);
        if let Some(js) = self.page.as_mut().and_then(|p| p.js.as_mut()) {
            js.aim(target);
            self.spin_hover(target);
        }
        target
    }

    /// As setas de um número aparecem com o ponteiro em cima dele.
    fn spin_hover(&mut self, target: Option<rush_dom::NodeId>) {
        let Some(p) = self.page.as_mut() else { return };
        let doc = &mut p.page.doc;
        let number = target.filter(|n| {
            doc.element(*n).is_some_and(|e| {
                &*e.tag == "input"
                    && e.attr("type")
                        .is_some_and(|t| t.eq_ignore_ascii_case("number"))
            })
        });
        let old = rush_style::fields::spin_hover();
        if number == old {
            return;
        }
        rush_style::fields::set_spin_hover(number);
        let known = old.filter(|n| n.index() < doc.len());
        for n in known.into_iter().chain(number) {
            doc.touch_node(n);
        }
        p.dom_dirty = true;
    }

    fn mouse_move(&mut self, x: f32, y: f32) {
        let mut updated_sel = false;
        if let Some(p) = self.page.as_mut() {
            if p.sel_dragging {
                let dx = x - p.sel_drag_origin.0;
                let dy = y - p.sel_drag_origin.1;
                if p.sel_moved || (dx * dx + dy * dy).sqrt() > 3.0 {
                    p.sel_moved = true;
                    ensure_text_runs(p, &self.fonts);
                    if let Some(anchor) = p.sel_anchor {
                        self.fonts.set_scope(Some(p.font_owner));
                        if let Some(focus) = rush_engine::hit_test_text(
                            &p.text_runs,
                            x + p.scroll_x,
                            y + p.scroll_y,
                            &*self.fonts,
                        ) {
                            apply_page_selection(p, anchor, focus, &self.fonts);
                            updated_sel = true;
                        }
                    }
                }
            }
        }
        if updated_sel {
            self.full = true;
        }
        self.hover(Some((x, y)));
        let target = self.aim(x, y);
        // O cursor não espera os ouvintes da página.
        self.over_node(Some((x, y)), target);
        self.run_js(|js, page| js.mouse_move(page, x, y));
        self.drag_check(x, y);
        self.over(Some((x, y)));
    }

    fn mouse_down(&mut self, x: f32, y: f32, button: Button, m: Mods) {
        let view = (self.view.width, self.view.height);
        let b = wheel::js_button(button);
        let mut text_focus = false;
        let mut js_cleared_sel = false;
        let mut keeps_sel = false;
        let mut side_kept = false;
        let mut armed = None;
        self.drag_abandoned();
        self.drag.mods = m;
        if button == Button::Left {
            self.press(Some((x, y)));
        }
        self.catch_up(x, y);
        self.link_down = self.link_node_at(x, y);
        self.aim(x, y);
        let on_sel = self.page.as_ref().is_some_and(|p| {
            let at = (x + p.scroll_x, y + p.scroll_y);
            !p.sel_text.is_empty() && p.sel_rects.iter().any(|r| r.contains(at.0, at.1))
        });
        let fonts = self.fonts.clone();
        fonts.set_scope(self.page.as_ref().map(|p| p.font_owner));
        self.run_js(|js, page| {
            js.web().press_on_selection(on_sel);
            let ok = js.mouse_down(page, x, y, b, mods(m), view, &*fonts);
            armed = js.drag_armed();
            keeps_sel = !ok || js.click_keeps_selection();
            text_focus = js.has_text_focus(page);
            js_cleared_sel = js.take_selection_cleared();
            side_kept = !ok;
        });
        self.wheels.side_kept = side_kept;
        if button != Button::Left {
            if js_cleared_sel {
                if let Some(p) = self.page.as_mut() {
                    if forget_page_selection(p) {
                        self.full = true;
                    }
                }
            } else if button == Button::Right && !keeps_sel {
                self.right_press(x, y);
            }
            return;
        }
        let Some(p) = self.page.as_mut() else {
            return;
        };
        if armed == Some(true) {
            // Em cima da seleção: ela fica, e só o soltar a desfaz.
            p.sel_dragging = false;
            p.sel_moved = false;
            p.sel_last_click = None;
            return;
        }
        if text_focus {
            p.sel_dragging = false;
            p.sel_moved = false;
            p.sel_last_click = None;
            // A seleção nova é do lugar em que se digita.
            let had = if js_cleared_sel {
                forget_page_selection(p)
            } else {
                !keeps_sel && clear_page_selection(p)
            };
            if had {
                self.full = true;
            }
            return;
        }
        if keeps_sel {
            p.sel_dragging = false;
            p.sel_moved = true;
            return;
        }
        let doc_x = x + p.scroll_x;
        let doc_y = y + p.scroll_y;
        let now = Instant::now();
        let is_dbl = p.sel_last_click.as_ref().is_some_and(|(t, lx, ly)| {
            now.duration_since(*t) <= Duration::from_millis(500)
                && (*lx - x).abs() <= 4.0
                && (*ly - y).abs() <= 4.0
        });
        ensure_text_runs(p, &self.fonts);
        self.fonts.set_scope(Some(p.font_owner));
        if is_dbl {
            p.sel_last_click = None;
            p.sel_dragging = false;
            p.sel_moved = true;
            if let Some((a, b)) =
                rush_engine::word_range_at(&p.text_runs, doc_x, doc_y, &*self.fonts)
            {
                apply_page_selection(p, a, b, &self.fonts);
            } else {
                clear_page_selection(p);
            }
            self.full = true;
            return;
        }
        p.sel_last_click = Some((now, x, y));
        // Arrastar a partir de um link não seleciona texto.
        p.sel_dragging = self.link_down.is_none() && armed.is_none();
        p.sel_drag_origin = (x, y);
        p.sel_moved = false;
        if clear_page_selection(p) {
            self.full = true;
        }
        p.sel_anchor = rush_engine::hit_test_text(&p.text_runs, doc_x, doc_y, &*self.fonts);
        p.sel_focus = p.sel_anchor;
    }

    fn mouse_up(&mut self, x: f32, y: f32, button: Button, m: Mods) {
        let middle = button == Button::Middle;
        let view = (self.view.width, self.view.height);
        let b = wheel::js_button(button);
        self.aim(x, y);
        // Clicar logo depois de rolar: o que o clique faz não espera a
        // rolagem parar.
        if let Some(t) = Instant::now().checked_sub(SCROLL_JS_GAP) {
            self.last_js_pump = self.last_js_pump.min(t);
        }
        // O link é o de antes dos scripts, que podem trocar o que há no ponto;
        // o endereço, o de depois.
        let link = self.link_node_at(x, y);
        let link = link.filter(|_| link == self.link_down.take());
        if button == Button::Left {
            self.press(None);
            if let Some(p) = self.page.as_mut() {
                let was_dragged = p.sel_moved;
                p.sel_dragging = false;
                p.sel_moved = false;
                let own = p.sel_anchor.is_some() || !p.sel_text.is_empty();
                if !was_dragged && own && clear_page_selection(p) {
                    self.full = true;
                }
            }
        }
        let fonts = self.fonts.clone();
        fonts.set_scope(self.page.as_ref().map(|p| p.font_owner));
        let done = self.run_js(|js, page| {
            let ok = js.mouse_up(page, x, y, b, mods(m), view, &*fonts);
            (ok, js.take_selection_cleared())
        });
        if let Some((ok, cleared)) = done {
            if cleared && self.page.as_mut().is_some_and(forget_page_selection) {
                self.full = true;
            }
            if wheel::is_side(button) {
                self.side_released(ok);
            }
            if !ok {
                return;
            }
        }
        if button == Button::Right {
            return self.ask_menu(x, y);
        }
        if wheel::is_side(button) {
            if done.is_none() {
                self.side_released(true);
            }
            return;
        }
        // Apertar e soltar no mesmo link é clicar nele, mesmo que a mão tenha
        // tremido ou que a página impeça a seleção de texto.
        let Some(link) = link else {
            return;
        };
        let Some(href) = self.href_of(link).map(str::to_string) else {
            return;
        };
        let plain = !middle && !m.ctrl && !m.meta;
        if history::script_url(&href) {
            if plain {
                self.run_link_script(&href);
            }
            return;
        }
        let Some(p) = self.page.as_ref() else { return };
        let Some(resolved) = p.page.resolve(&href, &*self.loader) else {
            return;
        };
        let download = p.page.doc.element(link).and_then(|e| e.attr("download"));
        if let Some(name) = download.filter(|_| plain) {
            let name = name.trim();
            let name = (!name.is_empty()).then(|| name.to_string());
            save::send(&self.out, resolved, name, None);
            return;
        }
        let disposition = if middle || m.ctrl || m.meta {
            if m.shift {
                Disposition::Foreground
            } else {
                Disposition::Background
            }
        } else if m.shift {
            Disposition::NewWindow
        } else {
            self.follow(resolved, link);
            return;
        };
        self.out.send(&ToBrowser::Open {
            url: resolved,
            disposition,
        });
    }

    // -------------------------------------------- modo de tela responsiva

    fn set_device(&mut self, d: Option<(f32, bool)>) {
        let new = d.map(|(dpr, touch)| rush_css::Device {
            dpr: dpr.clamp(0.25, 8.0),
            touch,
        });
        if rush_css::device() == new {
            return;
        }
        rush_css::set_device(new);
        self.warm = None;
        self.finger = None;
        self.full = true;
        if let Some(p) = self.page.as_mut() {
            // As media queries mudaram: estilos e layout do zero.
            p.live = None;
            p.force_image_sync = true;
            if let Some(js) = p.js.as_mut() {
                js.device_changed(&mut p.page);
            }
        }
        if new.is_some_and(|d| d.touch) {
            self.mouse = None;
            self.hover(None);
            self.over(None);
        }
        let _ = self.tx.send(Event::Js);
    }

    fn touch_event(&mut self, phase: rush_webapi::TouchPhase, x: f32, y: f32, m: Mods) -> bool {
        let view = (self.view.width, self.view.height);
        let scrolling = self.finger.as_ref().is_some_and(|f| f.scrolling);
        let Some(p) = self.page.as_mut() else {
            return true;
        };
        let Some(js) = p.js.as_mut() else { return true };
        self.fonts.set_scope(Some(p.font_owner));
        js.touch(
            &mut p.page,
            phase,
            x,
            y,
            mods(m),
            scrolling,
            view,
            &*self.fonts,
        )
    }

    /// O botão do mouse faz as vezes do dedo.
    fn finger_down(&mut self, x: f32, y: f32, m: Mods) {
        self.finger = None;
        self.aim(x, y);
        let ok = self.touch_event(rush_webapi::TouchPhase::Start, x, y, m);
        self.finger = Some(Finger {
            start: (x, y),
            last: (x, y),
            at: Instant::now(),
            speed: 0.0,
            claimed: !ok,
            moved: false,
            scrolling: false,
        });
    }

    fn finger_move(&mut self, x: f32, y: f32) {
        use rush_webapi::TouchPhase;
        let Some(f) = self.finger.as_mut() else {
            return;
        };
        let (dx, dy) = (x - f.last.0, y - f.last.1);
        let ms = f.at.elapsed().as_secs_f32() * 1000.0;
        f.speed = f.speed * 0.4 + dy / ms.max(1.0) * 0.6;
        f.last = (x, y);
        f.at = Instant::now();
        let first = !f.moved;
        f.moved |= (x - f.start.0).hypot(y - f.start.1) > TOUCH_SLOP;
        if !f.moved {
            return;
        }
        let ok = self.touch_event(TouchPhase::Move, x, y, Mods::default());
        let Some(f) = self.finger.as_mut() else {
            return;
        };
        if first && !ok {
            f.claimed = true;
        }
        if f.claimed || !ok {
            return;
        }
        let start = f.start;
        if !f.scrolling {
            f.scrolling = true;
            self.touch_event(TouchPhase::Take, x, y, Mods::default());
        }
        // O conteúdo acompanha o dedo; a caixa que rola é a de onde ele
        // desceu.
        let here = self.mouse.replace(start);
        if dx != 0.0 {
            if let Some(p) = self.page.as_mut() {
                if let Some(live) = p.live.as_mut() {
                    let at = (p.scroll_x, p.scroll_y);
                    live.scroll_box_at(&p.page.doc, start, at, (-dx, 0.0));
                }
            }
        }
        if dy != 0.0 {
            self.scroll_by((0.0, -dy), 0.0);
        }
        self.mouse = here;
    }

    fn finger_up(&mut self, x: f32, y: f32, m: Mods) {
        let ok = self.touch_event(rush_webapi::TouchPhase::End, x, y, m);
        let Some(f) = self.finger.take() else { return };
        if f.moved {
            // Solto em movimento, o conteúdo desliza mais um pouco.
            if f.scrolling && f.speed.abs() > 0.2 && f.at.elapsed() < Duration::from_millis(80) {
                let here = self.mouse.replace(f.start);
                self.scroll_by((0.0, -f.speed * 260.0), 600.0);
                self.mouse = here;
            }
            return;
        }
        if !ok || f.claimed {
            return;
        }
        // Toque parado: os eventos de mouse vêm depois, como em um celular.
        self.set_tapping(true);
        self.mouse_move(x, y);
        self.mouse_down(x, y, Button::Left, m);
        self.mouse_up(x, y, Button::Left, m);
        self.set_tapping(false);
    }

    fn set_tapping(&mut self, on: bool) {
        if let Some(js) = self.page.as_mut().and_then(|p| p.js.as_mut()) {
            js.set_tapping(on);
        }
    }

    fn click(&mut self, x: f32, y: f32, button: Button, m: Mods) {
        self.mouse_down(x, y, button, m);
        self.mouse_up(x, y, button, m);
    }

    fn key(&mut self, key: &str, m: Mods) {
        self.key_down(key, "", "", m, false);
        self.key_up(key, "", m);
    }

    fn key_down(&mut self, key: &str, code: &str, text: &str, m: Mods, repeat: bool) {
        let mut text_focus = false;
        if let Some(p) = self.page.as_mut() {
            if let Some(js) = p.js.as_mut() {
                let ok = js.key_event(&mut p.page, key, code, text, true, repeat, mods(m));
                if let Some(clip) = js.take_clipboard() {
                    self.out.send(&ToBrowser::Copy(clip));
                }
                if !ok {
                    return;
                }
                text_focus = js.has_text_focus(&p.page);
            }
        }
        if m.ctrl {
            self.out.send(&ToBrowser::KeyFree(self.last_input));
        }
        if key == "ContextMenu" || (key == "F10" && m.shift) {
            return self.menu_key(m);
        }
        if text_focus {
            return;
        }
        if (m.ctrl || m.meta) && !m.alt {
            if key.eq_ignore_ascii_case("c") || code == "KeyC" {
                if self.copy_selection() {
                    return;
                }
            } else if key.eq_ignore_ascii_case("a") || code == "KeyA" {
                return self.select_page();
            }
        }
        let page = self.view.height * 0.9;
        match key {
            "ArrowDown" => self.scroll_by((0.0, 48.0), SCROLL_MS),
            "ArrowUp" => self.scroll_by((0.0, -48.0), SCROLL_MS),
            "ArrowRight" if !m.alt => self.scroll_by((48.0, 0.0), SCROLL_MS),
            "ArrowLeft" if !m.alt => self.scroll_by((-48.0, 0.0), SCROLL_MS),
            "PageDown" => self.scroll_by((0.0, page), SCROLL_PAGE_MS),
            "PageUp" => self.scroll_by((0.0, -page), SCROLL_PAGE_MS),
            " " => self.scroll_by((0.0, if m.shift { -page } else { page }), SCROLL_PAGE_MS),
            "Home" => self.scroll_by((0.0, -1e9), SCROLL_PAGE_MS),
            "End" => self.scroll_by((0.0, 1e9), SCROLL_PAGE_MS),
            _ => {}
        }
    }

    fn key_up(&mut self, key: &str, code: &str, m: Mods) {
        if let Some(p) = self.page.as_mut() {
            if let Some(js) = p.js.as_mut() {
                js.key_event(&mut p.page, key, code, "", false, false, mods(m));
            }
        }
    }

    fn text_input(&mut self, text: &str) {
        if let Some(p) = self.page.as_mut() {
            if let Some(js) = p.js.as_mut() {
                js.text_input(&mut p.page, text);
            }
        }
    }

    fn paste_clip(&mut self, c: &rush_ipc::Clip) {
        if let Some(p) = self.page.as_mut() {
            if let Some(js) = p.js.as_mut() {
                let (html, image) = (c.html.as_deref(), c.image.as_deref());
                js.web().paste_clip(&mut p.page, &c.text, html, image);
            }
        }
    }

    fn paste(&mut self, text: &str) {
        if let Some(p) = self.page.as_mut() {
            if let Some(js) = p.js.as_mut() {
                js.paste(&mut p.page, text);
            }
        }
    }

    fn scroll_to(&mut self, y: f32) {
        let vh = self.view.height;
        let Some(p) = self.page.as_mut() else { return };
        let max = p
            .live
            .as_ref()
            .map_or(0.0, |l| (l.tree.height - vh).max(0.0));
        let target = y.clamp(0.0, max);
        p.aim = None;
        p.scroll.jump(target);
        p.scroll_y = target;
    }

    fn scroll_to_x(&mut self, x: f32) {
        let vw = self.view.width;
        let Some(p) = self.page.as_mut() else { return };
        p.scroll_x = x.clamp(0.0, p.max_x(vw));
        p.across.jump(p.scroll_x);
    }

    /// Rola `(dx, dy)` px CSS. `dur` > 0 anima (desligada com
    /// `prefers-reduced-motion`); 0 vai direto (trackpad).
    fn scroll_by(&mut self, (mut dx, mut dy): (f32, f32), dur: f64) {
        let mouse = self.mouse;
        let dur = if rush_engine::prefers_reduced_motion() || self.shot.frozen() {
            0.0
        } else {
            dur
        };
        let Some(p) = self.page.as_mut() else { return };
        p.want_scroll = None;
        p.aim = None;
        if let (Some(at), Some(live)) = (mouse, p.live.as_mut()) {
            // Cada eixo com quem tiver para onde ir nele: um carrossel leva
            // o lado, e a página segue descendo.
            let page = (p.scroll_x, p.scroll_y);
            let mut take =
                |d: (f32, f32)| d != (0.0, 0.0) && live.scroll_box_at(&p.page.doc, at, page, d);
            let (across, down) = (take((dx, 0.0)), take((0.0, dy)));
            if across || down {
                // A página acompanha a rolagem de uma caixa dela a cada
                // quadro (listas virtuais): não entra em `scrolling`.
                self.rehover = true;
            }
            if across {
                dx = 0.0;
            }
            if down {
                dy = 0.0;
            }
        }
        if (dx, dy) != (0.0, 0.0) {
            self.scroll_page((dx, dy), dur);
        }
    }

    /// Rola a página, sem olhar para o documento.
    fn scroll_page(&mut self, (dx, dy): (f32, f32), dur: f64) {
        let (now, vw, vh) = (self.now(), self.view.width, self.view.height);
        let Some(p) = self.page.as_mut() else { return };
        p.want_scroll = None;
        p.aim = None;
        self.last_scroll_input = Instant::now();
        let max = p
            .live
            .as_ref()
            .map_or(0.0, |l| (l.tree.height - vh).max(0.0));
        let max_x = p.max_x(vw);
        let step = |s: &mut SmoothScroll, d: f32, max: f32| {
            if d == 0.0 {
                return 0.0;
            }
            let from = s.target();
            if dur > 0.0 {
                s.scroll_by(d, max, now, dur);
            } else {
                s.jump((from + d).clamp(0.0, max));
            }
            // O que não teve para onde ir.
            if s.target() == from {
                d
            } else {
                0.0
            }
        };
        let left = (step(&mut p.across, dx, max_x), step(&mut p.scroll, dy, max));
        let before = (p.scroll_x, p.scroll_y);
        (p.scroll_x, p.scroll_y) = (p.across.tick(now), p.scroll.tick(now));
        if !p.moving() && (p.scroll_x, p.scroll_y) != before {
            self.rehover = true;
        }
        if left != (0.0, 0.0) {
            self.wheel_unused(left, dur > 0.0);
        }
    }

    // ----------------------------------------------------------- quadros

    fn absorb(&mut self, up: Update) {
        if up.is_empty() {
            return;
        }
        if up.full {
            let g = self.gen();
            let Some(p) = self.page.as_mut() else { return };
            let old = std::mem::replace(&mut p.generation, g);
            let changes = p.live.as_mut().and_then(Live::take_changes);
            match changes {
                Some((page, fixed)) if self.raster.rekey(old, g) => {
                    if self.shown_gen == old {
                        self.shown_gen = g;
                    }
                    self.damage.extend(page.into_iter().chain(up.page));
                    self.fixed_damage.extend(fixed.into_iter().chain(up.fixed));
                }
                _ => {
                    self.damage.clear();
                    self.fixed_damage.clear();
                }
            }
        } else {
            self.damage.extend(up.page);
            self.fixed_damage.extend(up.fixed);
        }
    }

    fn can_frame(&self) -> bool {
        self.visible
            && !self.awaiting_ack
            && self.surface.is_some()
            && self.page.is_some()
            && !self.shot.painting()
    }

    /// A rolagem andou desde o último quadro.
    fn scrolled(&self) -> bool {
        self.page
            .as_ref()
            .is_some_and(|p| self.shown_scroll != Some(p.scroll_px(self.view.scale)))
    }

    /// Há mudança à espera de um quadro.
    fn dirty(&self) -> bool {
        let Some(p) = self.page.as_ref() else {
            return false;
        };
        self.full
            || p.live.is_none()
            || p.generation != self.shown_gen
            || !self.damage.is_empty()
            || !self.fixed_damage.is_empty()
            || p.live.as_ref().is_some_and(|l| l.needs_layout())
            || self.scrolled()
    }

    /// Quando a página quer o próximo quadro (rolagem suave, animações).
    fn wanted_frame(&self, now: f64) -> Option<f64> {
        // Congelada, nada anda sozinho (e `now` não passa).
        if self.shot.frozen() {
            return None;
        }
        let p = self.page.as_ref()?;
        let scroll = p.moving().then_some(now);
        let view = Rect::new(p.scroll_x, p.scroll_y, self.view.width, self.view.height);
        let anim = p.live.as_ref().and_then(|l| l.next_frame(now, view));
        match (scroll, anim) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn maybe_frame(&mut self) {
        if crate::vstats::on() {
            crate::vstats::report(
                "renderer",
                &VS_LAST,
                &[
                    ("chegada intervalo ms", &VS_RX_GAP_MS),
                    ("conversão µs", &VS_CONV_US),
                    ("pintura µs", &VS_PAINT_US),
                    ("sobrescritos", &VS_OVERWRITTEN),
                    ("ack ms", &VS_ACK_MS),
                    ("layout µs", &VS_LAYOUT_US),
                    ("raster µs", &VS_RASTER_US),
                    ("cheio", &VS_FULL),
                    ("tick µs", &VS_TICK_US),
                    ("reconstruções", &VS_REBUILD),
                ],
            );
        }
        if !self.can_frame() {
            return;
        }
        let now = self.now();
        let due = self.dirty()
            || self
                .clock
                .next(now, self.wanted_frame(now), true)
                .is_some_and(|t| t <= now + 0.5);
        if due {
            self.render(now);
        }
    }

    fn ensure_layout(&mut self, now: f64) {
        let (vw, vh) = (self.view.width, self.view.height);
        let g = self.next_gen + 1;
        let Some(p) = self.page.as_mut() else { return };
        self.fonts.set_scope(Some(p.font_owner));
        let t0 = Instant::now();
        let mut fresh = false;
        let remade = p.live.is_none();
        match p.live.as_mut() {
            Some(l) if (l.width - vw).abs() <= 0.5 && (l.height - vh).abs() <= 0.5 => {}
            Some(l) => {
                l.resize(&p.page, vw, vh, &*self.fonts, now);
                fresh = true;
            }
            None => {
                let page = &p.page;
                let ready = p.prepared.take().filter(|r| r.fits(page, vw, vh));
                if ready.is_none() {
                    crate::navlog::mark(|| "renderer: estilos do zero".into());
                }
                let ready = ready.and_then(|r| {
                    let ch = page.doc.changes_since(r.journal_pos())?;
                    (!ch.iter().any(|c| matches!(c, Change::Full))).then_some((r, ch))
                });
                p.live = Some(match ready {
                    Some((r, ch)) => Live::from_prepared(page, *r, &*self.fonts, now, true, ch),
                    None => Live::new_with_boxes(page, vw, vh, &*self.fonts, now, true),
                });
                p.journal_pos = p.page.doc.journal_pos();
                fresh = true;
            }
        }
        if fresh {
            p.last_rebuild = Instant::now();
            p.rebuild_cost = t0.elapsed();
            p.layout_ms = t0.elapsed().as_millis() as u32;
            p.generation = g;
            self.next_gen = g;
            if let Some(l) = p.live.as_mut() {
                if let Some(js) = p.js.as_mut() {
                    if remade {
                        js.restore_box_scrolls(l);
                    }
                    js.sync_boxes(&p.page, l);
                }
                if let Some(y) = p.want_scroll.take() {
                    p.scroll.jump(y);
                }
                p.scroll.clamp((l.tree.height - vh).max(0.0));
                p.scroll_y = p.scroll.pos();
                p.across.clamp((l.tree.scroll_width - vw).max(0.0));
                p.scroll_x = p.across.pos();
                let st = &p.page.stats;
                self.out.send(&ToBrowser::Stats(PageStats {
                    nodes: st.nodes as u32,
                    parse_ms: st.parse_ms,
                    layout_ms: l.stats.layout_ms,
                }));
            }
            history::settle(p, vh);
        }
    }

    fn tick(&mut self, now: f64) {
        let (vw, vh) = (self.view.width, self.view.height);
        let Some(p) = self.page.as_mut() else { return };
        let Some(live) = p.live.as_mut() else { return };
        let was_scrolling = p.scroll.animating() || p.across.animating();
        p.scroll.clamp((live.tree.height - vh).max(0.0));
        p.scroll_y = p.scroll.tick(now);
        p.across.clamp((live.tree.scroll_width - vw).max(0.0));
        p.scroll_x = p.across.tick(now);
        if self.in_js {
            // O documento está com o script: só a rolagem anda.
            return;
        }
        self.fonts.set_scope(Some(p.font_owner));
        let view = Rect::new(p.scroll_x, p.scroll_y, vw, vh);
        let t0 = Instant::now();
        let up = live.frame(&p.page, now, view, &*self.fonts);
        if crate::vstats::on() {
            VS_REBUILD.add(up.full as u64);
        }
        if profile_damage() && t0.elapsed().as_millis() >= 8 {
            eprintln!(
                "rush --renderer: tick lento {:.1} ms · cheio {} · layouts {} · estilo {:.1} ms · layout {:.1} ms",
                t0.elapsed().as_secs_f64() * 1000.0,
                up.full,
                live.stats.layouts,
                live.stats.style_ms,
                live.stats.layout_ms
            );
        }
        if up.full {
            let cost = t0.elapsed();
            // O layout de uma animação não passa na frente do que já espera a
            // vez: um a cada quadro adiaria a espera enquanto se rolasse.
            if !p.dom_dirty && p.pending_image_keys.is_empty() {
                p.last_rebuild = Instant::now();
            }
            p.rebuild_cost = cost;
            p.layout_ms = cost.as_millis() as u32;
            if let Some(y) = p.want_scroll.take_if(|_| !p.dom_dirty) {
                p.scroll.jump(y);
            }
            p.scroll.clamp((live.tree.height - vh).max(0.0));
            p.scroll_y = p.scroll.pos();
            p.across.clamp((live.tree.scroll_width - vw).max(0.0));
            p.scroll_x = p.across.pos();
            if let Some(js) = p.js.as_mut() {
                js.sync_boxes(&p.page, live);
            }
            history::settle(p, vh);
        } else if !p.dom_dirty && !live.needs_layout() {
            // Mudanças do JS só remendadas: o layout (e as caixas) seguem.
            if let Some(js) = p.js.as_mut() {
                js.boxes_unchanged(&p.page, live);
            }
        }
        if was_scrolling && !p.moving() {
            self.rehover = true;
        }
        self.absorb(up);
    }

    fn sync_viewport_images(&mut self) {
        let Some(p) = self.page.as_mut() else { return };
        if p.live.is_none() {
            return;
        }
        p.last_image_sync_y = Some(p.scroll_y);
        p.last_image_sync_at = Instant::now();
        p.force_image_sync = false;
        let y_min = (p.scroll_y - self.view.height).max(0.0);
        let y_max = p.scroll_y + self.view.height * 2.0;
        self.sync_images_in(y_min, y_max);
    }

    /// Busca ou redecodifica as imagens da faixa `[y_min, y_max]` do
    /// documento que não estão na memória.
    fn sync_images_in(&mut self, y_min: f32, y_max: f32) {
        let Some(p) = self.page.as_mut() else { return };
        let Some(live) = p.live.as_mut() else { return };
        let view = Rect::new(p.scroll_x, p.scroll_y, self.view.width, self.view.height);
        let nodes = live.image_nodes(&p.page);
        let keys = p.page.viewport_image_keys(
            nodes,
            live.styles(),
            live.anchors(),
            &live.placer(&p.page.doc),
            view,
            (y_min, y_max),
        );
        let (mut restore_tasks, mut missing) = p.image_store.plan_restore(&keys, &p.page.images);
        // As que aparecem maiores do que foram decodificadas.
        let lists = [&live.tree.items[..], &live.tree.fixed[..]];
        for (key, need) in rush_engine::undersized(lists, &p.page.images, self.view.scale) {
            match p.image_store.enlarge(&key, need) {
                Some(Ok(t)) => restore_tasks.push(t),
                Some(Err(r)) => missing.push(r),
                None => {}
            }
        }
        restore_tasks.retain(|t| p.restoring_images.insert(t.key.clone()));
        let lazy_reqs = p.page.viewport_image_requests(
            nodes,
            live.styles(),
            live.anchors(),
            &*self.guard,
            &p.requested_images,
            (y_min, y_max),
        );
        for r in lazy_reqs {
            if p.requested_images.insert(r.key.clone()) {
                missing.push(r);
            }
        }
        if !restore_tasks.is_empty() || !missing.is_empty() {
            p.pending_images += 1;
            let nav = self.nav;
            let loader = self.guard.clone();
            let tx = self.tx.clone();
            let spawned = std::thread::Builder::new()
                .name("rush-view-images".into())
                .spawn(move || {
                    let decoder = rush_image::Decoder;
                    let mut got = Vec::with_capacity(restore_tasks.len() + missing.len());
                    for task in restore_tasks {
                        match std::panic::catch_unwind(AssertUnwindSafe(|| task.decode(&decoder))) {
                            Ok(Ok(fetched)) => got.push(fetched),
                            Ok(Err(req)) => missing.push(req),
                            Err(_) => {}
                        }
                    }
                    if !got.is_empty() {
                        let _ = tx.send(Event::Images {
                            nav,
                            images: got,
                            failed: Vec::new(),
                            dynamic: false,
                        });
                    }
                    fetch_images_to(&tx, nav, &missing, &*loader, &decoder);
                });
            if spawned.is_err() {
                p.pending_images = p.pending_images.saturating_sub(1);
            }
        }
    }

    fn render(&mut self, now: f64) {
        let t0 = Instant::now();
        // Uma camada `sticky`/`fixed` (ou qualquer filtro/backdrop) é
        // composta por cima do conteúdo que rola. O deslocamento em-lugar
        // da superfície só é seguro quando o dano de todas essas camadas é
        // perfeito; um único retângulo perdido deixa um "fantasma" do quadro
        // anterior. Nesses casos, quando a página rolou, repintamos o cartão
        // inteiro: o buffer do raster continua incremental, só a cópia final
        // passa a ser cheia. Sem rolagem, só o dano é copiado (com as fixas
        // por cima dele): antes o cartão inteiro era recomposto a cada
        // quadro de qualquer animação (~2 ms de cópia mais as fixas).
        let has_overlays = self
            .page
            .as_ref()
            .and_then(|p| p.live.as_ref())
            .is_some_and(|l| !l.tree.sticky.is_empty() || !l.tree.fixed.is_empty());
        let t_lay = Instant::now();
        if !self.in_js {
            self.ensure_layout(now);
        }
        if self.perf.first_frame.is_none() {
            let st = self.page.as_ref().and_then(|p| p.live.as_ref());
            let st = st.map(|l| {
                (
                    l.stats.style_total_ms,
                    l.stats.layout_total_ms,
                    l.stats.layouts,
                )
            });
            crate::navlog::mark(|| format!("renderer: primeiro layout {st:?}"));
        }
        if crate::vstats::on() && self.vstat_pending {
            VS_LAYOUT_US.add(t_lay.elapsed().as_micros() as u64);
        }
        self.anims.unpark();
        let t_tick = Instant::now();
        self.tick(now);
        // O quadro conta mesmo que nada visível mude (animação parada num
        // trecho constante, dano fora da tela): sem isso o relógio pede o
        // mesmo quadro de novo na hora e o laço gira sem dormir.
        self.clock.frame(now);
        // Um layout que ninguém contou à pintura.
        let replaced = |p: &PageState| p.live.as_ref().is_some_and(Live::replaced);
        if !self.in_js && self.page.as_ref().is_some_and(replaced) {
            self.absorb(Update {
                full: true,
                ..Default::default()
            });
        }
        if crate::vstats::on() && self.vstat_pending {
            VS_TICK_US.add(t_tick.elapsed().as_micros() as u64);
        }
        if let Some(pr) = self.profile.as_mut() {
            pr.tick += t_tick.elapsed();
        }
        let should_sync_images = self.page.as_ref().is_some_and(|p| {
            p.force_image_sync
                || p.last_image_sync_y
                    .map_or(true, |y| (p.scroll_y - y).abs() >= 160.0)
                || p.last_image_sync_at.elapsed() >= Duration::from_millis(120)
        });
        let s = self.view.scale;
        let Some(size) = self.surface.as_ref().map(Surface::size) else {
            return;
        };
        // As caixas dos quadros vão antes do quadro pintado com elas.
        let (slots, redo) = self.frames_layout(size);
        self.full |= redo;
        // Documento de um quadro sem fundo próprio: o que ele não pinta
        // deixa ver a página de fora.
        let clear = self.frames.inner()
            && self
                .page
                .as_ref()
                .and_then(|p| p.live.as_ref())
                .is_some_and(|l| !frames::opaque(&l.tree));
        self.full |= self.raster.set_clear(clear);
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let (pw, ph) = size;
        let Some(p) = self.page.as_ref() else { return };
        let Some(live) = p.live.as_ref() else { return };
        let whole = Rect::new(0.0, 0.0, pw as f32, ph as f32);
        let scroll = p.scroll_px(s);
        let damage = std::mem::take(&mut self.damage);
        let fixed = std::mem::take(&mut self.fixed_damage);
        self.fonts.set_scope(Some(p.font_owner));
        let t_ras = Instant::now();
        let (_, changed) = self.raster.update(
            &live.tree,
            p.generation,
            (pw, ph),
            s,
            scroll,
            &damage,
            &*self.fonts,
        );
        self.perf.frame(t_ras.elapsed());
        if crate::vstats::on() && self.vstat_pending {
            VS_RASTER_US.add(t_ras.elapsed().as_micros() as u64);
            VS_FULL.add(self.full as u64);
        }
        let t_comp = Instant::now();
        if let Some(pr) = self.profile.as_mut() {
            pr.raster += t_ras.elapsed();
            pr.damage_kpx += damage.iter().map(|r| (r.w * r.h) as f64).sum::<f64>() / 1000.0;
            if profile_damage() {
                eprintln!(
                    "rush --renderer: raster {:.1} ms dano {:?}",
                    t_ras.elapsed().as_secs_f64() * 1000.0,
                    damage
                        .iter()
                        .map(|r| (r.x as i32, r.y as i32, r.w as i32, r.h as i32))
                        .collect::<Vec<_>>()
                );
            }
        }
        let glass: Vec<Rect> = rush_engine::repaint::frosted(&live.tree.fixed)
            .iter()
            .map(|r| raster::snap(Rect::new(r.x * s, r.y * s, r.w * s, r.h * s)))
            .map(|r| r.intersect(&whole))
            .collect();
        // O que mudou por cima dos vídeos compostos pela janela.
        let mut video_damage = changed.clone();
        for f in &fixed {
            video_damage.push(Rect::new(f.x * s, f.y * s, f.w * s, f.h * s));
        }
        let mut video_damage = raster::coalesce(video_damage);
        raster::whole_glass(&mut video_damage, &glass);
        let scroll_delta = (!self.full && !has_overlays && self.shown_gen == p.generation)
            .then_some(self.shown_scroll)
            .flatten()
            .filter(|old| old.0 == scroll.0)
            .map(|old| scroll.1 - old.1)
            .filter(|&d| d != 0 && d.unsigned_abs() < ph);
        let mut rects_to_paint: Vec<Rect> = if let Some(d) = scroll_delta {
            let n = d.unsigned_abs();
            let mut dirty_rects = Vec::new();
            let strip = if d > 0 {
                Rect::new(0.0, (ph - n) as f32, pw as f32, n as f32)
            } else {
                Rect::new(0.0, 0.0, pw as f32, n as f32)
            };
            dirty_rects.push(strip);
            for r in &damage {
                let m = raster::snap(
                    Rect::new(
                        r.x * s - scroll.0 as f32,
                        r.y * s - scroll.1 as f32,
                        r.w * s,
                        r.h * s,
                    )
                    .outset(2.0),
                )
                .intersect(&whole);
                if m.w > 0.0 && m.h > 0.0 {
                    dirty_rects.push(m);
                }
            }
            for f in &fixed {
                let m = raster::snap(Rect::new(f.x * s, f.y * s, f.w * s, f.h * s).outset(2.0))
                    .intersect(&whole);
                if m.w > 0.0 && m.h > 0.0 {
                    dirty_rects.push(m);
                }
            }
            for item in &live.tree.fixed {
                if matches!(item, DisplayItem::Clip(_) | DisplayItem::PopLayer) {
                    continue;
                }
                let b = item.bounds();
                let fr = raster::snap(Rect::new(b.x * s, b.y * s, b.w * s, b.h * s).outset(2.0))
                    .intersect(&whole);
                if fr.w > 0.0 && fr.h > 0.0 {
                    dirty_rects.push(fr);
                    let fr_shifted = raster::snap(Rect::new(fr.x, fr.y - d as f32, fr.w, fr.h))
                        .intersect(&whole);
                    if fr_shifted.w > 0.0 && fr_shifted.h > 0.0 {
                        dirty_rects.push(fr_shifted);
                    }
                }
            }
            self.full = false;
            self.shown_scroll = Some(scroll);
            self.shown_gen = p.generation;
            let coalesced = raster::coalesce(dirty_rects);
            if coalesced.is_empty() {
                return;
            }
            coalesced
        } else {
            // Cada área por si: a união de um relógio num canto com um menu
            // no outro é a janela toda.
            let mut areas = changed;
            for f in fixed {
                areas.push(Rect::new(f.x * s, f.y * s, f.w * s, f.h * s).outset(2.0));
            }
            if self.full || self.shown_scroll != Some(scroll) || self.shown_gen != p.generation {
                areas = vec![whole];
            }
            self.full = false;
            self.shown_scroll = Some(scroll);
            self.shown_gen = p.generation;
            let areas = areas.iter().map(|r| raster::snap(*r).intersect(&whole));
            let areas = raster::coalesce(areas.filter(|r| r.w > 0.0 && r.h > 0.0).collect());
            if areas.is_empty() {
                return;
            }
            areas
        };
        let (left, top) = (scroll.0 as f32, scroll.1 as f32);
        find::whole_boxes(p, &mut rects_to_paint, whole, s, (left, top));
        raster::whole_glass(&mut rects_to_paint, &glass);
        // Compõe na superfície: desloca em-lugar na rolagem e repinta só as faixas/fixed/danos.
        let px = surface.pixels();
        if let Some(d) = scroll_delta {
            let row = pw as usize;
            let total = row * ph as usize;
            let shift_px = d.unsigned_abs() as usize * row;
            if d > 0 {
                px.copy_within(shift_px..total, 0);
            } else {
                px.copy_within(0..total - shift_px, shift_px);
            }
        }
        for &r in &rects_to_paint {
            raster::blit(self.raster.pixels(), pw, r, px, pw, ph, 0, 0);
            let mut c = raster::canvas(px, pw, ph, clear);
            c.set_clip(r);
            for m in &p.sel_rects {
                let sr = Rect::new(m.x * s - left, m.y * s - top, m.w * s, m.h * s);
                let hit = sr.intersect(&r);
                if hit.w > 0.0 && hit.h > 0.0 {
                    c.fill_rect(sr, Color::rgba(76, 132, 255, 95));
                }
            }
            find::paint(p, px, pw as usize, r, s, (left, top), false);
            let mut c = raster::canvas(px, pw, ph, clear);
            c.set_clip(r);
            if r.w * r.h > 256.0 * 256.0 {
                c.draw_list_parallel(&live.tree.fixed, 0.0, 0.0, s, &*self.fonts);
            } else {
                c.draw_list(&live.tree.fixed, 0.0, 0.0, s, &*self.fonts);
            }
            find::paint(p, px, pw as usize, r, s, (left, top), true);
            let mut c = raster::canvas(px, pw, ph, clear);
            c.set_clip(r);
            devtools::paint(
                &self.devtools,
                p,
                &self.fonts,
                (s, self.view.width, self.view.height),
                &mut c,
                (left, top),
            );
        }
        frames::planes(
            px,
            pw,
            &rects_to_paint,
            &slots,
            &live.tree,
            s,
            scroll,
            &self.fonts,
            clear,
        );
        // A rolagem mexeu na superfície inteira (o deslocamento acima), não só
        // nas faixas repintadas: a janela tem de copiar tudo.
        let sent: &[Rect] = if scroll_delta.is_some() {
            std::slice::from_ref(&whole)
        } else {
            &rects_to_paint
        };
        let rects: Vec<IRect> = sent
            .iter()
            .map(|r| IRect {
                x: r.x as u32,
                y: r.y as u32,
                w: r.w as u32,
                h: r.h as u32,
            })
            .collect();
        let pixels = match surface {
            Surface::Shared { .. } => None,
            Surface::Inline { px, w, .. } => {
                let total: usize = rects.iter().map(|r| r.w as usize * r.h as usize).sum();
                let mut v = Vec::with_capacity(total);
                for rect in &rects {
                    for y in rect.y..rect.y + rect.h {
                        let at = y as usize * *w as usize + rect.x as usize;
                        v.extend_from_slice(&px[at..at + rect.w as usize]);
                    }
                }
                Some(v)
            }
        };
        self.frame_seq += 1;
        let video::Layers {
            videos,
            stale,
            mine,
        } = video::layers(
            &live.tree,
            &p.page.images,
            s,
            scroll,
            (pw, ph),
            &video_damage,
            &self.fonts,
            &mut self.composited,
            clear,
        );
        let boxes = self.composited.values();
        self.raster.cover(boxes.map(|v| video::to_rect(&v.clip)));
        // Vídeos que a janela deixou de compor: o próximo quadro os pinta.
        self.feed.mine = mine;
        let [page, pinned] = stale;
        self.damage.extend(page);
        self.fixed_damage.extend(pinned);
        let paint_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
        self.clock.frame(now);
        self.clock.cost(paint_us as f64 / 1000.0);
        let frame = Frame {
            seq: self.frame_seq,
            input: self.last_input,
            width: pw,
            height: ph,
            rects,
            pixels,
            page_height: live.tree.height.clamp(0.0, MAX_PAGE),
            scroll_y: p.scroll_y.clamp(0.0, MAX_PAGE),
            page_width: live.tree.scroll_width.clamp(0.0, MAX_PAGE),
            scroll_x: p.scroll_x.clamp(0.0, MAX_PAGE),
            paint_us,
            videos,
        };
        if crate::vstats::on() {
            if std::mem::take(&mut self.vstat_pending) {
                VS_PAINT_US.add(paint_us as u64);
            }
            self.vstat_sent = Some(Instant::now());
        }
        if let Some(pr) = self.profile.as_mut() {
            pr.compose += t_comp.elapsed();
        }
        if self.out.send(&ToBrowser::Frame(frame)) {
            self.awaiting_ack = true;
        }
        if should_sync_images && !self.in_js {
            self.sync_viewport_images();
        }
    }

    // ------------------------------------------------- captura sem janela

    fn maybe_capture(&mut self) {
        if self.capture.is_none()
            || self.page.is_none()
            || self.loaded_nav != self.nav
            || self.nav == 0
        {
            return;
        }
        self.queue_dynamic_images();
        let Some(c) = &self.capture else { return };
        let js_quiet = self
            .page
            .as_ref()
            .and_then(|p| p.js.as_ref())
            .map_or(true, PageJs::quiet);
        let pending_images = self.page.as_ref().is_some_and(|p| p.pending_images > 0);
        if (!js_quiet || pending_images) && Instant::now() < c.deadline {
            return;
        }
        let max_h = c.max_height;
        self.capture = None;
        let (w, vh) = (self.view.width, self.view.height);
        let Some(p) = self.page.as_mut() else { return };
        self.fonts.set_scope(Some(p.font_owner));
        let t0 = Instant::now();
        let tree = p.page.layout(w, vh, &*self.fonts);
        let layout_ms = t0.elapsed().as_millis();
        let pw = w.round().max(1.0) as u32;
        let h = (tree.height.ceil() as u32).clamp(vh.round().max(1.0) as u32, max_h);
        let mut px = vec![0u32; pw as usize * h as usize];
        let clear = self.frames.inner() && !frames::opaque(&tree);
        {
            let mut c = raster::canvas(&mut px, pw, h, clear);
            if clear {
                c.fill_rect(Rect::new(0.0, 0.0, pw as f32, h as f32), tree.canvas);
            } else {
                c.clear(tree.background);
            }
            c.draw_list(&tree.items, 0.0, 0.0, 1.0, &*self.fonts);
            c.draw_list(&tree.fixed, 0.0, 0.0, 1.0, &*self.fonts);
        }
        let slots = frames::slots(&p.page, None, &tree, 1.0, (0, 0), (pw, h));
        if !slots.is_empty() || self.frames.inner() {
            let whole = Rect::new(0.0, 0.0, pw as f32, h as f32);
            frames::planes(
                &mut px,
                pw,
                &[whole],
                &slots,
                &tree,
                1.0,
                (0, 0),
                &self.fonts,
                clear,
            );
            self.out
                .send(&ToBrowser::Frames(rush_ipc::frames::FrameOut::Layout {
                    opaque: !clear,
                    capture: true,
                    slots,
                }));
        }
        let st = &p.page.stats;
        let mut report = format!(
            "  título: {}\n  nós: {} · fontes da web: {} · imagens: {} · layout: {layout_ms} ms · itens: {} · altura: {:.0}px",
            p.page.title,
            st.nodes,
            st.fonts,
            st.images,
            tree.items.len(),
            tree.height
        );
        // Custos até ficar ociosa (ou até o prazo) e até agora.
        let now_report = self.perf.report(p.live.as_ref().map(|l| &l.stats));
        report.push('\n');
        report.push_str(self.perf.snapshot().unwrap_or(&now_report));
        report.push_str("\n  até a captura:");
        report.push_str(now_report.trim_start().trim_start_matches("desempenho:"));
        if let Some(js) = p.js.as_mut() {
            report.push('\n');
            report.push_str(&js.report(&mut p.page));
        }
        // Para onde vai a memória do renderer.
        let images: usize = p
            .page
            .images
            .values()
            .map(|pic| pic.image.px.len() * 4)
            .sum();
        let (rw, rh) = self.raster.size();
        report.push_str(&format!(
            "\n  partes: imagens decodificadas {:.1} MB ({}) · raster {:.1} MB · cache de camadas {:.1} MB · faces de fonte abertas {}",
            images as f64 / 1048576.0,
            p.page.images.len(),
            (rw as usize * rh as usize * 4) as f64 / 1048576.0,
            rush_paint::cache_bytes() as f64 / 1048576.0,
            self.fonts.loaded_faces(),
        ));
        if let Some(m) = rush_sys::self_memory() {
            report.push_str(&format!(
                "\n  renderer: conjunto de trabalho {:.1} MB (pico {:.1}) · privada {:.1} MB",
                m.working_set as f64 / 1048576.0,
                m.peak_working_set as f64 / 1048576.0,
                m.private as f64 / 1048576.0
            ));
        }
        if std::env::var_os("RUSH_SANDBOX_PROBE").is_some() {
            report.push_str(&probe());
        }
        self.out.send(&ToBrowser::Captured {
            width: pw,
            height: h,
            pixels: px,
            report: clip(&report, rush_ipc::MAX_TEXT - 16),
        });
    }
}

/// Texto cortado em `max` bytes (na fronteira de um caractere).
/// A maior altura de página que vai para a janela (a do Chrome); o CSS aceita
/// qualquer número.
const MAX_PAGE: f32 = 33_554_428.0;

fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn error_page(url: &str, msg: &str, loader: &dyn ResourceLoader) -> Page {
    let mut p = Page::from_html(url, &crate::internal::error_page(url, msg), loader);
    p.title = "Erro ao carregar".into();
    p
}

/// O que a thread de carga precisa saber da janela para adiantar os estilos.
struct LoadPlan {
    /// A página vai rodar JS (`<noscript>` some, por exemplo).
    js: bool,
    viewport: (f32, f32),
    device: Option<rush_css::Device>,
    units: Vec<(rush_gfx::FontSpec, rush_style::FontUnits)>,
}

/// A porta de rede de um documento novo; `base`: o que `'self'` quer dizer.
fn guard(loader: &Arc<IpcLoader>, base: &str) -> Arc<Guarded> {
    Guarded::new(loader.clone(), Policy::new(base))
}

/// Thread de carga de uma navegação: monta o documento (as folhas de
/// estilo vêm pelo IPC), depois fontes (até o prazo do primeiro desenho) e
/// imagens.
fn load(
    nav: u64,
    url: String,
    error: Option<String>,
    (ipc, loader): (Arc<IpcLoader>, Arc<Guarded>),
    platform: &Arc<IpcPlatform>,
    tx: Sender<Event>,
    plan: LoadPlan,
) {
    rush_css::set_device(plan.device);
    rush_style::import_units(&plan.units);
    let decoder = rush_image::Decoder;
    let is_error = error.is_some();
    let mut pdf = None;
    if !is_error {
        if let Ok(mut d) = ipc.doc.lock() {
            if let Some(d) = d.as_mut().filter(|d| pdf::is_pdf(&d.content_type)) {
                d.content_type = "text/html; charset=utf-8".into();
                pdf = Some(std::mem::replace(
                    &mut d.body,
                    pdf::viewer_html().into_bytes(),
                ));
            }
        }
    }
    let is_pdf = pdf.is_some();
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let page = match &error {
            Some(msg) => Ok(error_page(&url, msg, &*loader)),
            None => rush_engine::load_document(&url, &*loader, Some(&decoder)),
        };
        page.map(|mut page| {
            // Antes de escolher as imagens: o que o bloqueador esconde não
            // é nem pedido.
            let cosmetics = if is_error || is_pdf {
                None
            } else {
                filter::first(&mut page, platform)
            };
            crate::navlog::mark(|| "renderer: HTML e CSS lidos".into());
            page.doc.scripted = plan.js;
            rush_css::set_scripting(plan.js);
            let target = history::target_of(&page.doc, &page.url);
            page.doc.set_target(target);
            let (w, h) = plan.viewport;
            page.settle_pictures(w, h);
            let ready = Prepared::new(&page, w, h).detached();
            let seed = ready.seed();
            crate::navlog::mark(|| "renderer: estilos prontos".into());
            let (mut images, fonts) = page.subresource_requests_with(ready.styles(), &*loader);
            images.retain(|r| !r.lazy);
            (page, images, fonts, cosmetics, Box::new((ready, seed)))
        })
    }));
    crate::navlog::mark(|| {
        let (h, c, b) = match &outcome {
            Ok(Ok((p, ..))) => (p.stats.parse_ms, p.stats.css_ms, p.stats.bytes >> 10),
            _ => (0, 0, 0),
        };
        format!("renderer: HTML e CSS prontos ({b} KB: HTML {h} ms, CSS {c} ms)")
    });
    let (result, images, fonts, mut cosmetics, mut prepared) = match outcome {
        Ok(Ok((page, images, fonts, c, r))) => (Ok(Box::new(page)), images, fonts, c, Some(r)),
        Ok(Err(e)) => (Err(e.to_string()), Vec::new(), Vec::new(), None, None),
        Err(_) => (
            Err("falha interna do motor ao processar a página".to_string()),
            Vec::new(),
            Vec::new(),
            None,
            None,
        ),
    };
    let fonts = if webfonts::disabled() {
        Vec::new()
    } else {
        fonts
    };
    let t0 = Instant::now();
    let requested_images: HashSet<String> = images
        .iter()
        .map(|r| r.key.clone())
        .chain(fonts.iter().map(|f| f.key()))
        .collect();
    let mut loaded = Some((url, result, requested_images));
    webfonts::fetch_all(
        loader,
        fonts,
        images,
        decoder,
        webfonts::FONT_BUDGET,
        |ev| {
            let ev = match ev {
                Fetch::Early(fonts) => {
                    let Some((url, mut result, requested_images)) = loaded.take() else {
                        return;
                    };
                    if let Ok(page) = &mut result {
                        page.stats.font_ms = t0.elapsed().as_millis() as u32;
                    }
                    Event::Loaded {
                        nav,
                        url,
                        error: is_error,
                        result,
                        fonts,
                        requested_images,
                        cosmetics: cosmetics.take(),
                        pdf: pdf.take(),
                        prepared: prepared.take(),
                    }
                }
                Fetch::Late(f) => Event::Fonts {
                    nav,
                    fonts: vec![f],
                    asked: None,
                },
                Fetch::Images(images, failed) => Event::Images {
                    nav,
                    images,
                    failed,
                    dynamic: false,
                },
            };
            let _ = tx.send(ev);
        },
    );
    let _ = tx.send(Event::LoadDone { nav });
}

/// Busca `reqs` e manda as imagens conforme chegam; a última mensagem é a
/// única `dynamic`: encerra o pedido contado em `pending_images`.
fn fetch_images_to(
    tx: &Sender<Event>,
    nav: u64,
    reqs: &[rush_engine::ImageRequest],
    loader: &dyn ResourceLoader,
    decoder: &rush_image::Decoder,
) {
    let send = |images, failed, dynamic| {
        let _ = tx.send(Event::Images {
            nav,
            images,
            failed,
            dynamic,
        });
    };
    let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
        rush_engine::fetch_images_in_parts(reqs, loader, Some(decoder), &mut |got, failed| {
            send(got, failed, false)
        })
    }));
    send(Vec::new(), Vec::new(), true);
}

/// Testa o que a sandbox bloqueia (`RUSH_SANDBOX_PROBE=1`, só na captura).
fn probe() -> String {
    let mut out = String::from("\n  sandbox (testado de dentro do renderer):");
    let mut line = |what: &str, allowed: bool| {
        out.push_str(&format!(
            "\n    {what}: {}",
            if allowed { "PERMITIDO" } else { "bloqueado" }
        ));
    };
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    if let Some(h) = &home {
        line(
            "listar a pasta do usuário",
            std::fs::read_dir(h).is_ok_and(|mut d| d.next().is_some()),
        );
    }
    if let Some(p) = std::env::var_os("LOCALAPPDATA") {
        let f = std::path::Path::new(&p).join("Rush").join("Cookies.txt");
        line("ler os cookies do perfil", std::fs::read(&f).is_ok());
    }
    let tmp = std::env::temp_dir().join(format!("rush-probe-{}.txt", std::process::id()));
    let wrote = std::fs::write(&tmp, b"x").is_ok();
    let _ = std::fs::remove_file(&tmp);
    line("gravar na pasta temporária", wrote);
    if let Some(h) = &home {
        let f = std::path::Path::new(h).join(format!("rush-probe-{}.txt", std::process::id()));
        let wrote = std::fs::write(&f, b"x").is_ok();
        let _ = std::fs::remove_file(&f);
        line("gravar na pasta do usuário", wrote);
    }
    let sysfont = std::path::Path::new("C:\\Windows\\Fonts\\segoeui.ttf");
    if cfg!(windows) {
        line("ler fontes do sistema", std::fs::metadata(sysfont).is_ok());
    }
    let spawned = std::process::Command::new(if cfg!(windows) { "cmd.exe" } else { "sh" })
        .arg(if cfg!(windows) { "/c" } else { "-c" })
        .arg("exit 0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok();
    line("criar processos", spawned);
    let net = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([1, 1, 1, 1], 443)),
        Duration::from_millis(1500),
    )
    .is_ok();
    line("abrir conexão TCP direta (1.1.1.1:443)", net);
    let udp = std::net::UdpSocket::bind("0.0.0.0:0").is_ok();
    line("criar socket UDP", udp);
    out
}

fn ensure_text_runs(p: &mut PageState, fonts: &Fonts) {
    if p.text_runs_gen != p.generation {
        p.text_runs = p.live.as_ref().map_or_else(Vec::new, |live| {
            fonts.set_scope(Some(p.font_owner));
            let mut runs = rush_engine::document_runs(&live.tree, fonts);
            runs.retain(|r| !r.fixed && !r.text.is_empty() && r.selectable());
            runs
        });
        p.text_runs_gen = p.generation;
    }
}

/// Desfaz a seleção do mouse, na tela e para a página.
fn clear_page_selection(p: &mut PageState) -> bool {
    let had = forget_page_selection(p);
    if let Some(js) = p.js.as_mut() {
        js.select_text(&mut p.page, String::new(), None);
    }
    had
}

/// Só na tela: a página já tem outra seleção, ou nenhuma.
fn forget_page_selection(p: &mut PageState) -> bool {
    let had = !p.sel_rects.is_empty() || !p.sel_text.is_empty() || p.sel_anchor.is_some();
    p.sel_anchor = None;
    p.sel_focus = None;
    p.sel_rects.clear();
    p.sel_text.clear();
    had
}

fn apply_page_selection(p: &mut PageState, a: TextPos, b: TextPos, fonts: &Fonts) {
    p.sel_anchor = Some(a);
    p.sel_focus = Some(b);
    if a == b {
        p.sel_rects.clear();
        p.sel_text.clear();
    } else {
        fonts.set_scope(Some(p.font_owner));
        p.sel_rects = rush_engine::selection_rects(&p.text_runs, a, b, fonts);
        p.sel_text = rush_engine::extract_selected_text(&p.text_runs, a, b);
    }
    if let Some(js) = p.js.as_mut() {
        let spot = |t: TextPos| p.text_runs.get(t.run_idx)?.spot(t.byte_idx);
        let at = spot(a).zip(spot(b)).filter(|_| a != b);
        js.select_text(&mut p.page, p.sel_text.clone(), at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_engine::TextMeasurer;

    #[test]
    fn cookies_are_asked_again_after_any_change() {
        let c = Cookies::default();
        let asked = std::cell::Cell::new(0);
        let read = |url: &str| {
            c.get(url, || {
                asked.set(asked.get() + 1);
                Some(format!("n={}", asked.get()))
            })
        };
        // O prazo é curto: a segunda leitura pode cair fora dele.
        let twice = (0..50).any(|_| read("https://a.test/") == read("https://a.test/"));
        assert!(twice);
        let before = asked.get();
        c.forget();
        let v = read("https://a.test/");
        assert_eq!(v, Some(format!("n={}", before + 1)));
        let other = read("https://b.test/");
        assert_eq!(other, Some(format!("n={}", before + 2)));
        std::thread::sleep(Cookies::FRESH);
        let late = read("https://b.test/");
        assert_eq!(late, Some(format!("n={}", before + 3)));
    }

    #[test]
    fn coalesce_events_merges_mousemove_and_wheel() {
        let wheel = |dy| rush_ipc::Wheel {
            dy,
            smooth: true,
            ..Default::default()
        };
        let events = vec![
            Event::Msg(ToRenderer::Input {
                seq: 1,
                event: InputEvent::MouseMove { x: 1.0, y: 2.0 },
            }),
            Event::Msg(ToRenderer::Input {
                seq: 2,
                event: InputEvent::MouseMove { x: 10.0, y: 20.0 },
            }),
            Event::Msg(ToRenderer::Input {
                seq: 3,
                event: InputEvent::Wheel(wheel(30.0)),
            }),
            Event::Msg(ToRenderer::Input {
                seq: 4,
                event: InputEvent::Wheel(wheel(45.0)),
            }),
            Event::Msg(ToRenderer::Input {
                seq: 5,
                event: InputEvent::Click {
                    x: 10.0,
                    y: 20.0,
                    button: Button::Left,
                    mods: Mods::default(),
                },
            }),
            Event::Msg(ToRenderer::Input {
                seq: 6,
                event: InputEvent::MouseMove { x: 15.0, y: 25.0 },
            }),
        ];
        let out = coalesce_events(events);
        assert_eq!(out.len(), 4);
        assert!(matches!(
            out[0],
            Event::Msg(ToRenderer::Input {
                seq: 2,
                event: InputEvent::MouseMove { x: 10.0, y: 20.0 }
            })
        ));
        assert!(matches!(
            out[1],
            Event::Msg(ToRenderer::Input {
                seq: 4,
                event: InputEvent::Wheel(rush_ipc::Wheel { dy: 75.0, .. })
            })
        ));
        assert!(matches!(
            out[2],
            Event::Msg(ToRenderer::Input {
                seq: 5,
                event: InputEvent::Click { .. }
            })
        ));
        assert!(matches!(
            out[3],
            Event::Msg(ToRenderer::Input {
                seq: 6,
                event: InputEvent::MouseMove { x: 15.0, y: 25.0 }
            })
        ));
    }

    struct SharedWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    pub(super) fn decode_sent(buf: &[u8]) -> Vec<ToBrowser> {
        let mut cur = std::io::Cursor::new(buf);
        let mut msgs = Vec::new();
        while let Ok(Some(frame)) = read_message(&mut cur) {
            if let Ok(msg) = ToBrowser::decode(&frame) {
                msgs.push(msg);
            }
        }
        msgs
    }

    pub(super) fn test_renderer(html: &str, with_js: bool) -> (Renderer, Arc<Mutex<Vec<u8>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let out = Out::new(Box::new(SharedWriter(sent.clone())));
        let loader = IpcLoader::new(out.clone());
        let platform = IpcPlatform::new(out.clone());
        let (tx, _rx) = mpsc::channel();
        let fonts = Rc::new(Fonts::system().expect("system fonts"));
        let mut r = Renderer {
            out,
            tx,
            loader: loader.clone(),
            guard: guard(&loader, "about:blank"),
            fonts,
            cfg: Config {
                js: with_js,
                spell: false,
            },
            thread_mode: true,
            nav: 1,
            page: None,
            loaded_nav: 1,
            guard_told: None,
            entry: None,
            link_down: None,
            drag: Default::default(),
            wheels: Default::default(),
            view: Viewport {
                width: 800.0,
                height: 600.0,
                scale: 1.0,
            },
            surface: Some(Surface::Inline {
                px: vec![0; 800 * 600],
                w: 800,
                h: 600,
            }),
            visible: true,
            raster: PageRaster::new(),
            damage: Vec::new(),
            fixed_damage: Vec::new(),
            full: true,
            shown_scroll: None,
            shown_gen: 0,
            frame_seq: 0,
            composited: HashMap::new(),
            feed: video::Feed::default(),
            vstat_rx: None,
            vstat_pending: false,
            vstat_sent: None,
            awaiting_ack: false,
            last_input: 0,
            mouse: None,
            finger: None,
            debug: Default::default(),
            hover_link: None,
            hint: None,
            cursor: "default",
            cursor_seen: (0, Instant::now()),
            rehover: false,
            icon_urls: Vec::new(),
            shot: shot::Shot::default(),
            frames: frames::Side::default(),
            fill: autofill::Autofill::default(),
            forms: forms::Forms::default(),
            spell_due: None,
            anims: anim::Anims::default(),
            epoch: Instant::now(),
            clock: FrameClock::new(60.0),
            capture: None,
            next_gen: 1,
            last_hidden_pump: Instant::now(),
            last_js_pump: Instant::now(),
            last_scroll_input: Instant::now() - Duration::from_secs(10),
            devtools: Default::default(),
            reading: Default::default(),
            pdf: None,
            quit: false,
            profile: None,
            has_opener: false,
            typed: false,
            late_js: false,
            preloaded_storage: None,
            warm: None,
            last_gesture: None,
            platform,
            service_worker: None,
            perf: Default::default(),
            in_js: false,
            blank: None,
            breath_over: false,
            last_breath: Instant::now(),
            breath_cost: Duration::ZERO,
            share: Default::default(),
            print: None,
        };
        let mut page = Page::from_html("https://exemplo.test/", html, loader.as_ref());
        let js = if with_js {
            let warm = WarmJs::new(
                &page.url,
                loader,
                (800.0, 600.0),
                Arc::new(|| {}),
                None,
                None,
                r.fonts.clone(),
            );
            let mut pj = PageJs::attach(warm, &mut page);
            let _ = pj.pump(
                &mut page,
                (800.0, 600.0),
                (0.0, 0.0),
                false,
                false,
                &Default::default(),
                &*r.fonts,
            );
            Some(pj)
        } else {
            None
        };
        let live = Live::new_with_boxes(&page, 800.0, 600.0, &*r.fonts, 0.0, true);
        let generation = r.gen();
        r.page = Some(PageState {
            cosmetics: None,
            page,
            live: Some(live),
            prepared: None,
            generation,
            scroll: SmoothScroll::new(),
            scroll_y: 0.0,
            across: SmoothScroll::new(),
            scroll_x: 0.0,
            want_scroll: None,
            aim: None,
            js,
            layout_ms: 0,
            font_owner: 0,
            dom_dirty: false,
            dom_mutations: Vec::new(),
            journal_pos: 0,
            images_dirty: false,
            requested_images: HashSet::new(),
            pending_images: 0,
            first_fonts: HashSet::new(),
            image_store: ImageStore::default(),
            last_image_sync_y: None,
            last_image_sync_at: Instant::now(),
            force_image_sync: false,
            pending_image_keys: HashSet::new(),
            restoring_images: HashSet::new(),
            last_rebuild: Instant::now(),
            rebuild_cost: Duration::ZERO,
            find: find::Find::default(),
            text_runs: Vec::new(),
            text_runs_gen: u64::MAX,
            sel_anchor: None,
            sel_focus: None,
            sel_rects: Vec::new(),
            sel_text: String::new(),
            sel_dragging: false,
            sel_drag_origin: (0.0, 0.0),
            sel_moved: false,
            sel_last_click: None,
        });
        (r, sent)
    }

    #[test]
    fn a_layout_animation_does_not_postpone_waiting_changes() {
        let css = "@keyframes k{from{width:9px}to{width:99px}} p{animation:k 9s infinite}";
        let (mut r, _) = test_renderer(&format!("<style>{css}</style><p>a</p>"), false);
        let mut since = |waiting: bool, now: f64| {
            let past = Instant::now() - Duration::from_millis(50);
            let p = r.page.as_mut().unwrap();
            (p.dom_dirty, p.last_rebuild) = (waiting, past);
            let layouts = p.live.as_ref().unwrap().stats.layouts;
            r.tick(now);
            let p = r.page.as_ref().unwrap();
            assert!(p.live.as_ref().unwrap().stats.layouts > layouts);
            p.last_rebuild == past
        };
        assert!(!since(false, 1000.0));
        assert!(since(true, 3000.0));
    }

    #[test]
    fn page_text_selection_drag_dblclick_ctrl_a_ctrl_c() {
        let (mut r, sent) = test_renderer("<p>Hello world</p>", false);
        {
            let p = r.page.as_mut().unwrap();
            ensure_text_runs(p, &r.fonts);
            assert!(!p.text_runs.is_empty());
        }
        let run = r.page.as_ref().unwrap().text_runs[0].clone();
        let mid_y = run.top + run.height * 0.5;
        let x_start = run.x;
        let x_end = run.x + run.width;

        // Drag across the text run
        r.mouse_down(x_start, mid_y, Button::Left, Mods::default());
        r.mouse_move(x_end, mid_y);
        r.mouse_up(x_end, mid_y, Button::Left, Mods::default());
        assert_eq!(r.page.as_ref().unwrap().sel_text, "Hello world");
        assert!(!r.page.as_ref().unwrap().sel_rects.is_empty());

        // Ctrl+C emits ToBrowser::Copy("Hello world")
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        r.key_down("c", "KeyC", "", ctrl, false);
        let msgs = decode_sent(&sent.lock().unwrap());
        assert!(msgs
            .iter()
            .any(|m| matches!(m, ToBrowser::Copy(t) if t == "Hello world")));

        // Click without drag on empty space clears selection
        r.click(700.0, 500.0, Button::Left, Mods::default());
        assert!(r.page.as_ref().unwrap().sel_text.is_empty());
        assert!(r.page.as_ref().unwrap().sel_rects.is_empty());

        // Double-click selects the word under cursor ("Hello")
        let hello_x = run.x + r.fonts.advance("He", &run.font);
        r.click(hello_x, mid_y, Button::Left, Mods::default());
        r.click(hello_x, mid_y, Button::Left, Mods::default());
        assert_eq!(r.page.as_ref().unwrap().sel_text, "Hello");

        // Ctrl+A selects all document text
        r.key_down("a", "KeyA", "", ctrl, false);
        assert_eq!(r.page.as_ref().unwrap().sel_text, "Hello world");
    }

    #[test]
    fn scrolled_frames_reach_the_window_whole() {
        let lines: String = (0..200).map(|i| format!("<p>Linha {i}</p>")).collect();
        let (mut r, sent) = test_renderer(&lines, false);
        let mut window = vec![0u32; 800 * 600];
        for (step, y) in [0.0f32, 57.0, 190.0, 130.0].into_iter().enumerate() {
            sent.lock().unwrap().clear();
            r.page.as_mut().unwrap().scroll_y = y;
            r.render(step as f64 * 0.1);
            for m in decode_sent(&sent.lock().unwrap()) {
                let ToBrowser::Frame(f) = m else { continue };
                // Como `Host::take_frame` com os pixels na mensagem.
                let px = f.pixels.unwrap();
                let mut at = 0;
                for q in &f.rects {
                    for row in 0..q.h as usize {
                        let d = (q.y as usize + row) * 800 + q.x as usize;
                        window[d..d + q.w as usize].copy_from_slice(&px[at..at + q.w as usize]);
                        at += q.w as usize;
                    }
                }
            }
            let shown = r.surface.as_mut().unwrap().pixels();
            let wrong = window
                .iter()
                .zip(shown.iter())
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(wrong, 0, "rolagem {y}");
        }
    }

    /// Carrega `html` em `url` pelo caminho normal (`on_loaded`), roda o JS
    /// e devolve o título e as mensagens mandadas ao navegador.
    fn load_and_probe(url: &str, html: &str, js: bool) -> (String, Vec<ToBrowser>) {
        let (mut r, sent) = test_renderer("", false);
        r.cfg.js = js;
        sent.lock().unwrap().clear();
        let page = Page::from_html(url, html, r.loader.as_ref());
        r.on_loaded(
            1,
            url.into(),
            false,
            Ok(Box::new(page)),
            Default::default(),
            HashSet::new(),
            None,
            None,
        );
        for _ in 0..4 {
            r.last_js_pump = Instant::now() - Duration::from_secs(5);
            r.pump_js();
        }
        let title = r
            .page
            .as_ref()
            .and_then(|p| p.page.doc.title())
            .unwrap_or_default();
        let msgs = decode_sent(&sent.lock().unwrap());
        (title, msgs)
    }

    const PROBE: &str = "<title>x</title><script>document.title = typeof rushSettings + ',' + \
        typeof __rush_embedder_recv + ',' + typeof send;</script>";

    #[test]
    fn web_pages_never_get_the_settings_bridge() {
        for url in [
            "https://exemplo.test/",
            "https://exemplo.test/about:settings",
            "http://about:settings@exemplo.test/",
            "file:///C:/about/settings.html",
        ] {
            let (title, msgs) = load_and_probe(url, PROBE, true);
            assert_eq!(title, "undefined,undefined,undefined", "{url}");
            assert!(
                !msgs.iter().any(|m| matches!(m, ToBrowser::Privileged(_))),
                "{url} mandou mensagem privilegiada"
            );
        }
        // Outra página interna (sem canal) nem roda JS.
        let (title, _) = load_and_probe("about:blank", PROBE, true);
        assert_eq!(title, "x");
    }

    #[test]
    fn the_new_tab_paints_before_its_script_runs() {
        let load = |html: &str| {
            let (mut r, sent) = test_renderer("", false);
            sent.lock().unwrap().clear();
            let page = Page::from_html("about:home", html, r.loader.as_ref());
            r.on_loaded(
                1,
                "about:home".into(),
                false,
                Ok(Box::new(page)),
                Default::default(),
                HashSet::new(),
                None,
                None,
            );
            r.attach_late_js();
            assert!(r.page.as_ref().unwrap().js.is_none(), "antes do quadro");
            r.maybe_frame();
            assert!(r.perf.first_frame.is_some());
            r.attach_late_js();
            for _ in 0..4 {
                r.last_js_pump = Instant::now() - Duration::from_secs(5);
                r.pump_js();
            }
            r
        };
        let title = |r: &Renderer| r.page.as_ref().unwrap().page.doc.title();
        assert!(title(&load(PROBE)).unwrap().starts_with("object"));
        // Sem script (janela privada) o ambiente nem nasce.
        let r = load("<title>x</title><p>oi");
        assert!(r.page.as_ref().unwrap().js.is_none());
    }

    /// Respostas do agente das ferramentas (`ToBrowser::Devtools`) desde a
    /// última limpeza de `sent`.
    fn devtools_sent(sent: &Arc<Mutex<Vec<u8>>>) -> Vec<String> {
        let msgs = decode_sent(&sent.lock().unwrap());
        sent.lock().unwrap().clear();
        msgs.into_iter()
            .filter_map(|m| match m {
                ToBrowser::Devtools(t) => Some(t),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn devtools_agent_reads_dom_styles_and_console_and_page_sees_nothing() {
        const HTML: &str = "<title>x</title><style>\n.caixa { color: red; padding: 4px }\n\
            #alvo { color: blue }</style><div id=alvo class=caixa style='margin: 2px'>oi</div>\
            <script>console.log('antes do painel', {a: 1});\
            window.addEventListener('message', function () { document.title = 'vazou'; });\
            </script>";
        let (mut r, sent) = test_renderer("", false);
        r.cfg.js = true;
        let page = Page::from_html("https://exemplo.test/", HTML, r.loader.as_ref());
        r.on_loaded(
            1,
            "https://exemplo.test/".into(),
            false,
            Ok(Box::new(page)),
            Default::default(),
            HashSet::new(),
            None,
            None,
        );
        for _ in 0..4 {
            r.last_js_pump = Instant::now() - Duration::from_secs(5);
            r.pump_js();
        }
        sent.lock().unwrap().clear();
        // Painel fechado: nenhum evento sai do renderer.
        r.devtools_tick();
        assert!(devtools_sent(&sent).is_empty());

        r.devtools_message(r#"{"id":0,"method":"Agent.attach","params":{"on":true}}"#);
        r.devtools_message(r#"{"id":1,"method":"DOM.getDocument","params":{}}"#);
        let out = devtools_sent(&sent);
        let doc = out
            .iter()
            .find(|t| t.starts_with("{\"id\":1,"))
            .expect("resposta 1");
        assert!(
            doc.contains("\"result\"") && doc.contains("\"html\""),
            "{doc}"
        );

        let alvo = {
            let p = r.page.as_ref().unwrap();
            let d = &p.page.doc;
            d.descendants(rush_dom::NodeId::ROOT)
                .find(|&n| d.element(n).is_some_and(|e| e.attr("id") == Some("alvo")))
                .unwrap()
        };
        r.devtools_message(&format!(
            r#"{{"id":2,"method":"CSS.getMatched","params":{{"id":{}}}}}"#,
            alvo.0
        ));
        let out = devtools_sent(&sent);
        let css = out
            .iter()
            .find(|t| t.starts_with("{\"id\":2,"))
            .expect("resposta 2");
        assert!(css.contains("#alvo") && css.contains(".caixa"), "{css}");
        assert!(
            css.contains("\"overridden\":true"),
            "color de .caixa perde: {css}"
        );
        assert!(css.contains("margin"), "estilo inline: {css}");

        // O console guardado desde antes de o painel abrir.
        r.devtools_message(r#"{"id":3,"method":"Console.getMessages","params":{}}"#);
        let out = devtools_sent(&sent);
        let con = out
            .iter()
            .find(|t| t.starts_with("{\"id\":3,"))
            .expect("resposta 3");
        assert!(con.contains("antes do painel"), "{con}");

        // Edição pelo painel muda o DOM.
        r.devtools_message(&format!(
            r#"{{"id":4,"method":"DOM.setAttribute","params":{{"id":{},"name":"data-x","value":"1"}}}}"#,
            alvo.0
        ));
        let p = r.page.as_ref().unwrap();
        assert_eq!(
            p.page.doc.element(alvo).and_then(|e| e.attr("data-x")),
            Some("1")
        );
        // Nada disso chega ao JS da página nem vira mensagem privilegiada.
        r.pump_js();
        let p = r.page.as_ref().unwrap();
        assert_eq!(p.page.doc.title().as_deref(), Some("x"));
        let msgs = decode_sent(&sent.lock().unwrap());
        assert!(!msgs.iter().any(|m| matches!(m, ToBrowser::Privileged(_))));
    }

    #[test]
    fn history_bookmarks_and_downloads_get_the_data_bridge() {
        const CALL: &str = "<title>x</title><script>document.title = typeof rushSettings + ',' + \
            typeof rushSettings.call;</script>";
        for url in ["about:history", "about:bookmarks", "about:downloads"] {
            let (title, _) = load_and_probe(url, CALL, false);
            assert_eq!(title, "object,function", "{url}");
        }
    }

    #[test]
    fn settings_page_gets_bridge_even_with_js_off() {
        let (title, msgs) = load_and_probe("about:settings", PROBE, false);
        // O canal existe; a nativa `send` não tem nome global.
        assert_eq!(title, "object,function,undefined");
        assert!(msgs
            .iter()
            .any(|m| matches!(m, ToBrowser::Privileged(t) if t.contains("\"hello\""))));
    }

    #[test]
    fn iframes_and_opened_windows_of_web_pages_have_no_bridge() {
        // `window.open` de uma página comum vira pedido ao navegador (que
        // recusa about:settings, ver `navigable`); o iframe interno não
        // recebe o canal nem enxerga o do topo.
        let html = "<title>x</title><iframe srcdoc=\"<script>parent.document.title = \
            typeof rushSettings + ',' + typeof parent.rushSettings</script>\"></iframe>\
            <script>window.open('about:settings');</script>";
        let (title, msgs) = load_and_probe("https://exemplo.test/", html, true);
        assert!(title == "x" || title == "undefined,undefined", "{title}");
        assert!(!msgs.iter().any(|m| matches!(m, ToBrowser::Privileged(_))));
        assert!(!crate::app::navigable("about:settings"));
        assert!(!crate::app::navigable("about:welcome"));
        assert!(!crate::app::navigable("about:https-only?u=http%3A%2F%2Fa"));
        assert!(crate::app::navigable("https://exemplo.test/"));
    }

    #[test]
    fn settings_page_builds_from_browser_state() {
        // Caminho inteiro do lado da página: HTML servido, canal instalado,
        // estado vindo do navegador por `ToRenderer::Privileged`.
        let url = crate::privileged::SETTINGS;
        let html = crate::privileged::page_html(url).expect("página interna");
        let (mut r, sent) = test_renderer("", false);
        let page = Page::from_html(url, &html, r.loader.as_ref());
        r.on_loaded(
            1,
            url.into(),
            false,
            Ok(Box::new(page)),
            Default::default(),
            HashSet::new(),
            None,
            None,
        );
        let s = crate::settings::Settings::default();
        let theme = crate::theme::Theme::from_settings(&s, true);
        let meta = crate::privileged::Meta {
            fonts: &[],
            first_run: false,
            profile: None,
        };
        let state = crate::privileged::state_message(&s, &theme, &meta);
        r.message(ToRenderer::Privileged(state));
        for _ in 0..4 {
            r.last_js_pump = Instant::now() - Duration::from_secs(5);
            r.pump_js();
        }
        let p = r.page.as_ref().unwrap();
        let doc = &p.page.doc;
        let by_id = |id: &str| {
            doc.descendants(rush_dom::NodeId::ROOT)
                .find(|&n| doc.element(n).is_some_and(|e| e.attr("id") == Some(id)))
                .map(|n| doc.text_content(n))
                .unwrap_or_default()
        };
        assert!(
            by_id("ver").starts_with("Rush "),
            "versão: {:?}",
            by_id("ver")
        );
        let nav = by_id("navitems");
        for sec in [
            "Aparência",
            "Busca",
            "Privacidade",
            "Permissões dos sites",
            "Atalhos de teclado",
        ] {
            assert!(nav.contains(sec), "{sec} ausente em {nav:?}");
        }
        // A página pediu o estado (hello) e a lista de permissões, e nada
        // além do canal saiu.
        let msgs = decode_sent(&sent.lock().unwrap());
        assert!(msgs
            .iter()
            .any(|m| matches!(m, ToBrowser::Privileged(t) if t.contains("\"hello\""))));
        let perm_id = msgs
            .iter()
            .find_map(|m| match m {
                ToBrowser::Privileged(t) => {
                    let j = crate::json::Json::parse(t).ok()?;
                    (j.path("op").and_then(crate::json::Json::as_str) == Some("permissions"))
                        .then(|| j.path("id").and_then(crate::json::Json::as_f64))
                        .flatten()
                }
                _ => None,
            })
            .expect("pedido da lista de permissões");
        // A resposta do navegador vira a lista na seção.
        let mut d = crate::platform::Decisions::new();
        d.entry("https://site.test".into()).or_default().insert(
            rush_ipc::PermissionKind::Notifications,
            rush_ipc::PermissionState::Granted,
        );
        let list = crate::privileged::permissions_json(&d);
        r.message(ToRenderer::Privileged(crate::privileged::reply(
            perm_id,
            Ok(list),
        )));
        for _ in 0..4 {
            r.last_js_pump = Instant::now() - Duration::from_secs(5);
            r.pump_js();
        }
        let p = r.page.as_ref().unwrap();
        let doc = &p.page.doc;
        let sec = doc
            .descendants(rush_dom::NodeId::ROOT)
            .find(|&n| {
                doc.element(n)
                    .is_some_and(|e| e.attr("id") == Some("permissoes"))
            })
            .map(|n| doc.text_content(n))
            .unwrap_or_default();
        assert!(
            sec.contains("https://site.test") && sec.contains("Notificações"),
            "seção de permissões: {sec:?}"
        );
    }
}
