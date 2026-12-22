//! DOM e Web APIs sobre o `rush-js` (marco 4 do ADR 0004; ver ADR 0011).
//!
//! # Arquitetura
//!
//! - **Uma página, uma thread.** O [`WebRuntime`] (e o `Runtime` JS dentro
//!   dele) mora na thread da página e não é `Send`. A rede de `fetch`/scripts
//!   roda num pequeno grupo de threads ([`net`]) e volta por canal; o
//!   embutidor é acordado por um *waker* ([`WebRuntime::set_waker`]).
//! - **O documento continua na `Page`.** Cada chamada que roda JS recebe a
//!   `Page`, empresta o `Document` e as folhas para o estado da página (um
//!   `thread_local`, já que as nativas do `rush-js` não têm contexto) e
//!   devolve no fim. Entre chamadas, o motor diagrama e pinta a `Page` como
//!   sempre.
//! - **Identidade dos nós.** Cada nó tem no máximo um objeto JS (guardado
//!   por `NodeId` e enraizado), então `a.firstChild === a.firstChild`.
//!   Protótipos seguem a cadeia do navegador: `EventTarget → Node → Element
//!   → HTMLElement → HTMLDivElement`.
//! - **Laço de eventos dirigido pelo embutidor.** Tarefas, microtarefas,
//!   timers, quadros de animação e entrada são passos explícitos
//!   ([`WebRuntime::run_tasks`], [`WebRuntime::run_timers`],
//!   [`WebRuntime::run_animation_frame`], [`WebRuntime::click`]...), e
//!   [`WebRuntime::next_wake_time`] diz quando acordar.

mod canvas;
mod compose;
mod computed;
pub mod debugger;
mod devtools;
mod dom;
mod embedder;
mod eme;
pub mod frames;
mod geom;
pub mod idna;
mod importmap;
mod mo;
mod modules;
mod mse;
mod net;
mod nodes;
mod platform;
mod ranges;
mod scripts;
mod sheets;
mod state;
mod style_decl;
pub mod subtle;
pub mod url;
mod wasm;
mod webgl;
mod window;
mod worker;
mod wrap;

use std::sync::Arc;
use std::time::Duration;

use rush_dom::{NodeData, NodeId};
use rush_engine::{LayoutTree, Page, ResourceLoader, TextMeasurer};
use rush_js::embed as E;
use rush_js::{ConsoleLevel, JsError, Runtime, Value};
use rush_style::{Position, StyleContext};

pub use platform::{Inbox, PlatformPort, PlatformReply};
pub use rush_ipc::{PVal, PermissionKind, PermissionState};
/// Contadores de desempenho do motor JS (parser, compilador, coletor).
pub use rush_js::perf as js_perf;

/// Nomes das propriedades CSS conhecidas (autocompletar das ferramentas).
pub fn css_properties() -> &'static [&'static str] {
    style_decl::PROPERTIES
}
pub use state::{
    BoxRect, DomMutation, LogFn, MediaCmd, MseSample, MseTrack, NavRequest, PickedFileData, Stats,
    WindowOp,
};

use state::{with, Purpose, State, Target, Task};

/// Intervalo entre quadros de animação (120 Hz), em ms.
pub const FRAME_MS: f64 = 1000.0 / 120.0;

const PRELUDE: &str = include_str!("prelude.js");
/// Partes do prelúdio em arquivos próprios, coladas nas marcas de lá.
const STREAMS: &str = include_str!("streams.js");
const SOCKETS: &str = include_str!("sockets.js");
const CANVAS: &str = include_str!("canvas.js");
const XPATH: &str = include_str!("xpath.js");
const EME: &str = include_str!("eme.js");
/// Serviços de plataforma (platform.js) e as partes dele: IndexedDB, Cache
/// API e Service Worker (colados nas marcas `@plataforma:...@`).
const PLATFORM: &str = include_str!("platform.js");
const IDB: &str = include_str!("idb.js");
const CACHES: &str = include_str!("caches.js");
const SW: &str = include_str!("sw.js");
const WEBGL: &str = include_str!("webgl.js");

/// O prelúdio completo (com Streams/Blob e EventSource/WebSocket colados
/// nas marcas `@rede:...@`), montado uma vez.
/// Nós, componentes, travessias e CSSOM, colados nas marcas do prelúdio.
const DOM: &str = include_str!("dom.js");
const CSSOM: &str = include_str!("cssom.js");
const SVG: &str = include_str!("svg.js");
/// Interfaces menores: listas de arquivos, formulários, desempenho...
const IFACES: &str = include_str!("ifaces.js");
/// Clone estruturado, MessageChannel e Web Workers.
const MESSAGES: &str = include_str!("messages.js");
const FRAMES: &str = include_str!("frames.js");
fn prelude_source() -> &'static str {
    static SRC: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SRC.get_or_init(|| {
        let mut out = String::with_capacity(
            PRELUDE.len()
                + DOM.len()
                + CSSOM.len()
                + SVG.len()
                + IFACES.len()
                + MESSAGES.len()
                + FRAMES.len()
                + STREAMS.len()
                + SOCKETS.len()
                + CANVAS.len()
                + XPATH.len()
                + EME.len()
                + PLATFORM.len()
                + IDB.len()
                + CACHES.len()
                + SW.len()
                + WEBGL.len(),
        );
        for line in PRELUDE.split_inclusive('\n') {
            if line.trim_start().starts_with("// @dom:nos@") {
                out.push_str(DOM);
            } else if line.trim_start().starts_with("// @dom:svg@") {
                out.push_str(SVG);
            } else if line.trim_start().starts_with("// @dom:interfaces@") {
                out.push_str(IFACES);
            } else if line.trim_start().starts_with("// @dom:quadros@") {
                out.push_str(FRAMES);
            } else if line.trim_start().starts_with("// @dom:mensagens@") {
                out.push_str(MESSAGES);
            } else if line.trim_start().starts_with("// @dom:cssom@") {
                out.push_str(CSSOM);
            } else if line.trim_start().starts_with("// @rede:fluxos@") {
                out.push_str(STREAMS);
            } else if line.trim_start().starts_with("// @rede:soquetes@") {
                out.push_str(SOCKETS);
            } else if line.trim_start().starts_with("// @dom:canvas@") {
                out.push_str(CANVAS);
            } else if line.trim_start().starts_with("// @dom:webgl@") {
                out.push_str(WEBGL);
            } else if line.trim_start().starts_with("// @dom:xpath@") {
                out.push_str(XPATH);
            } else if line.trim_start().starts_with("// @midia:eme@") {
                out.push_str(EME);
            } else if line.trim_start().starts_with("// @plataforma@") {
                for l in PLATFORM.split_inclusive('\n') {
                    match l.trim() {
                        "// @plataforma:idb@" => out.push_str(IDB),
                        "// @plataforma:caches@" => out.push_str(CACHES),
                        "// @plataforma:sw@" => out.push_str(SW),
                        _ => out.push_str(l),
                    }
                }
            } else {
                out.push_str(line);
            }
        }
        out
    })
}

/// Momento de um gesto de toque ([`WebRuntime::touch`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Start,
    Move,
    /// O navegador assumiu o gesto para rolar a página (`pointercancel`).
    Take,
    End,
    Cancel,
}

/// Configuração de uma página com JS.
pub struct Options {
    /// Tamanho da janela em px CSS.
    pub viewport: (f32, f32),
    pub dark: bool,
    /// `localStorage` da origem (o embutidor persiste; ver
    /// [`WebRuntime::take_local_storage`]).
    pub local_storage: Vec<(String, String)>,
    /// Cookies visíveis ao JS (`document.cookie`).
    pub cookies: Vec<(String, String)>,
    /// Destino do log (console, erros). Sem isto, vai para o stderr.
    pub log: Option<LogFn>,
    /// Serviços de plataforma (IndexedDB, Cache API, permissões...). Sem
    /// porta, essas APIs não existem na página.
    pub platform: Option<Arc<dyn PlatformPort>>,
    /// O documento é o escopo global de um Service Worker (sw.js).
    pub service_worker: bool,
    /// A página é um quadro da aba (a de cima inclusive), num embutidor com
    /// quadros vivos: os `<iframe>` de outros endereços saem em
    /// [`WebRuntime::take_frame_out`]. `None`: eles ficam vazios.
    pub frame: Option<frames::FrameSelf>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            viewport: (1280.0, 800.0),
            dark: false,
            local_storage: Vec::new(),
            cookies: Vec::new(),
            log: None,
            platform: None,
            service_worker: false,
            frame: None,
        }
    }
}

/// Memória usada pela página com JS.
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryReport {
    /// Heap do `rush-js` (objetos, strings, código).
    pub js_heap: usize,
    /// Nós do DOM (arena).
    pub dom_nodes: usize,
    pub dom_bytes: usize,
    /// Objetos JS de nós (wrappers).
    pub wrappers: usize,
    /// Scripts em cache (texto).
    pub script_cache: usize,
    /// Contagens do heap JS: objetos, strings, ambientes, formas.
    pub js_counts: (usize, usize, usize, usize),
}

/// Botões do mouse (`MouseEvent.button`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

/// Teclas modificadoras.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

/// JS de uma página.
pub struct WebRuntime {
    rt: Runtime,
    state: Option<Box<State>>,
}

impl WebRuntime {
    /// Prepara o JS da página (protótipos, prelúdio, scripts encontrados).
    /// Nenhum script roda aqui: o primeiro [`WebRuntime::run_tasks`] começa.
    pub fn new(page: &mut Page, loader: Arc<dyn ResourceLoader>, opts: Options) -> WebRuntime {
        Self::with_worker(page, loader, opts, None)
    }

    /// `side`: o runtime é o escopo global de um Web Worker (worker.rs).
    fn with_worker(
        page: &mut Page,
        loader: Arc<dyn ResourceLoader>,
        opts: Options,
        side: Option<worker::Side>,
    ) -> WebRuntime {
        let url = url::Url::parse(&page.url)
            .unwrap_or_else(|| url::Url::parse("about:blank").expect("about:blank"));
        page.doc.scripted = true;
        let mut s = State::new(url, loader);
        s.viewport = opts.viewport;
        s.dark = opts.dark;
        s.local_storage = opts.local_storage;
        s.cookies = opts.cookies;
        s.log = opts.log;
        s.platform.port = opts.platform;
        s.platform.service_worker = opts.service_worker;
        s.worker_side = side;
        s.frames = frames::FrameState::new(opts.frame);
        let mut rt = Runtime::new();
        rt.set_auto_microtasks(false);
        rt.set_console(|level, msg| {
            let tag = match level {
                ConsoleLevel::Error => "error",
                ConsoleLevel::Warn => "warn",
                _ => "log",
            };
            let line = format!("[console.{tag}] {msg}");
            with(|s| {
                if s.stats.console.len() < 500 {
                    s.stats.console.push(line.clone());
                }
                s.log(&line);
            });
        });
        rt.set_console_hook(devtools::on_console);
        rt.set_exception_handler(report_error);
        rt.set_rejection_handler(|rt, p, reason| {
            dom::call_hook(rt, "rejection", &[p, reason]);
        });
        let mut w = WebRuntime {
            rt,
            state: Some(Box::new(s)),
        };
        let base = page.sheets.len();
        w.enter(page);
        with(|s| sheets::init(s, base));
        setup(&mut w.rt);
        // Antes de qualquer script da página (ver devtools.rs).
        devtools::install(&mut w.rt);
        with(|s| {
            scripts::discover(s);
            s.parser_script_count = s.scripts.len();
            //Elementos já presentes no HTML não passam pelo `on_connected`
            //do wrapper: sem isto um `<video src>` da primeira tela nunca
            //chega ao motor de mídia.
            let media: Vec<_> = s
                .doc
                .descendants(NodeId::ROOT)
                .filter(|&n| {
                    s.doc.element(n).is_some_and(|e| {
                        matches!(&*e.tag, "audio" | "video") && e.attr("src").is_some()
                    })
                })
                .collect();
            for n in media {
                dom::media_load(s, n);
            }
            frames::discover(s);
        });
        w.exit(page);
        w
    }

    fn enter(&mut self, page: &mut Page) {
        let mut s = self
            .state
            .take()
            .expect("WebRuntime: estado ausente (entrada aninhada?)");
        std::mem::swap(&mut s.doc, &mut page.doc);
        std::mem::swap(&mut s.sheets, &mut page.sheets);
        std::mem::swap(&mut s.images, &mut page.images);
        webgl::enter(&mut s);
        state::install(s);
    }

    fn exit(&mut self, page: &mut Page) {
        self.rt.debug_end_turn();
        let mut s = state::uninstall();
        sheets::ensure(&mut s);
        std::mem::swap(&mut s.images, &mut page.images);
        crate::canvas::sync_to_page(&mut s, &mut page.images);
        webgl::sync_to_page(&mut s, &mut page.images);
        // Sincroniza `<iframe srcdoc>` novos/editados para `page.frames`.
        let mut iframes: Vec<(NodeId, String)> = s.iframe_pending.drain().collect();
        // Só percorre o documento se ele mudou desde a última saída do JS
        // (antes: a árvore inteira, ~3700 nós no tikritica, a cada rodada de
        // timers, tarefas ou rAF).
        let mark = (s.doc.serial(), s.doc.epoch());
        let all: Vec<NodeId> = if s.iframe_scanned != mark {
            s.doc.descendants(NodeId::ROOT).collect()
        } else {
            Vec::new()
        };
        s.iframe_scanned = mark;
        frames::sync(&mut s, page);
        iframes.retain(|(n, _)| !s.frames.holds(*n));
        for n in all {
            if s.frames.holds(n) {
                continue;
            }
            if let Some(e) = s.doc.element(n).filter(|e| &*e.tag == "iframe") {
                if let Some(sd) = e.attr("srcdoc") {
                    if s.iframe_srcdoc_cache.get(&n).map(String::as_str) != Some(sd) {
                        s.iframe_srcdoc_cache.insert(n, sd.to_string());
                        iframes.push((n, sd.to_string()));
                    }
                }
            }
        }
        if !iframes.is_empty() {
            let base = s.base_url();
            for (n, html) in iframes {
                let sub = Page::from_html(&base, &html, &*s.loader);
                page.frames.insert(
                    n,
                    rush_layout::FrameDoc {
                        doc: sub.doc,
                        sheets: sub.sheets,
                        images: sub.images,
                        live: None,
                    },
                );
            }
            s.canvas_dirty = true;
        }
        std::mem::swap(&mut s.doc, &mut page.doc);
        std::mem::swap(&mut s.sheets, &mut page.sheets);
        if let Some(t) = page.doc.title() {
            if t != page.title {
                page.title = t;
            }
        }
        self.state = Some(s);
    }

    /// Roda `f` com o documento da página emprestado ao JS.
    fn inside<R>(&mut self, page: &mut Page, f: impl FnOnce(&mut Runtime) -> R) -> R {
        self.enter(page);
        let r = f(&mut self.rt);
        self.exit(page);
        r
    }

    fn st(&self) -> &State {
        self.state.as_ref().expect("WebRuntime: estado ausente")
    }

    fn st_mut(&mut self) -> &mut State {
        self.state.as_mut().expect("WebRuntime: estado ausente")
    }

    /// Decodificador de imagens para as texturas WebGL (`texImage2D` com
    /// `<img>`): o núcleo não decodifica (ADR 0002), o embutidor fornece.
    pub fn set_image_decoder(&mut self, d: Arc<dyn rush_engine::ImageDecoder>) {
        self.st_mut().webgl.decoder = Some(d);
    }

    /// Função chamada (de qualquer thread) quando chega resposta da rede.
    pub fn set_waker(&mut self, f: Arc<dyn Fn() + Send + Sync>) {
        self.st_mut().waker = Some(f.clone());
        if let Ok(mut w) = self.st_mut().net.waker.lock() {
            *w = Some(f);
        }
    }

    /// Relógio da página em ms (o mesmo de `performance.now()`).
    pub fn now(&self) -> f64 {
        self.st().now()
    }

    /// Adianta o relógio da página (o modo sem janela pula esperas longas
    /// de timers em vez de dormir).
    pub fn advance_clock(&mut self, ms: f64) {
        if ms > 0.0 {
            self.st_mut().skew_ms += ms;
        }
    }

    /// Recolhe as respostas de rede já chegadas (viram tarefas).
    fn poll_network(&mut self) {
        let s = self.st_mut();
        for ev in s.net.poll() {
            net::route(s, ev);
        }
    }

    /// Espera até `timeout` por uma resposta de rede. `true` se chegou.
    pub fn wait_network(&mut self, timeout: Duration) -> bool {
        let s = self.st_mut();
        match s.net.wait(timeout) {
            Some(ev) => {
                net::route(s, ev);
                true
            }
            None => false,
        }
    }

    /// Pedidos de rede em curso.
    pub fn network_pending(&self) -> usize {
        self.st().net.in_flight
    }

    /// URLs dos pedidos de rede em curso (diagnóstico).
    pub fn pending_urls(&self) -> Vec<String> {
        self.st().net.pending_urls()
    }

    /// Roda tarefas prontas (scripts, respostas, eventos) até esvaziar a
    /// fila ou passar `budget`. Devolve quantas rodaram.
    pub fn run_tasks(&mut self, page: &mut Page, budget: Duration) -> usize {
        self.poll_network();
        let t0 = std::time::Instant::now();
        self.inside(page, |rt| {
            crate::worker::poll(rt);
            crate::platform::poll(rt);
            let mut n = 0;
            if with(|s| std::mem::take(&mut s.after_layout_pending)) {
                dom::call_hook(rt, "afterLayout", &[]);
            }
            scripts::pump(rt);
            checkpoint(rt);
            while let Some(task) = with(|s| s.tasks.pop_front()) {
                run_task(rt, task);
                checkpoint(rt);
                scripts::pump(rt);
                n += 1;
                if t0.elapsed() > budget {
                    break;
                }
            }
            crate::worker::poll(rt);
            checkpoint(rt);
            with(|s| s.stats.tasks += n as u64);
            maybe_collect_detached(rt);
            n
        })
    }

    /// Roda os timers vencidos (cada um como tarefa). Devolve quantos.
    pub fn run_timers(&mut self, page: &mut Page) -> usize {
        let has_playing_media = self
            .st()
            .media
            .values()
            .any(|m| !m.paused && !m.has_external_engine);
        if self.st().timers.heap.is_empty() && !has_playing_media {
            return 0;
        }
        self.inside(page, |rt| {
            with(dom::media_tick);
            let now_us = with(|s| (s.now() * 1000.0) as u64);
            let mut fired = 0;
            while fired < 1000 {
                let next = with(|s| {
                    let std::cmp::Reverse((due, _, id)) = *s.timers.heap.peek()?;
                    if due > now_us {
                        return None;
                    }
                    s.timers.heap.pop();
                    let t = s.timers.map.get(&id)?;
                    let cb = t.callback;
                    let args = t.args.clone();
                    let nesting = t.nesting;
                    match t.interval {
                        Some(iv) => {
                            s.timers.seq += 1;
                            let due = ((s.now() + iv.max(1.0)) * 1000.0) as u64;
                            let seq = s.timers.seq;
                            s.timers.heap.push(std::cmp::Reverse((due, seq, id)));
                            Some((cb, args, nesting, false))
                        }
                        None => {
                            s.timers.map.remove(&id);
                            Some((cb, args, nesting, true))
                        }
                    }
                });
                let Some((cb, args, nesting, once)) = next else {
                    if with(|s| s.timers.heap.peek().is_some_and(|k| k.0 .0 <= now_us)) {
                        continue;
                    }
                    break;
                };
                let f = rt.rooted(cb);
                let a: Vec<Value> = args.iter().map(|r| rt.rooted(*r)).collect();
                if once {
                    rt.unroot(cb);
                    for r in &args {
                        rt.unroot(*r);
                    }
                }
                let f = rt.temp_root(f);
                for v in &a {
                    rt.temp_root(*v);
                }
                with(|s| s.timers.nesting = nesting);
                if let Err(e) = rt.call(f, Value::Undefined, &a) {
                    report_error(rt, &e);
                }
                with(|s| {
                    s.timers.nesting = 0;
                    s.stats.timers_fired += 1;
                });
                checkpoint(rt);
                scripts::pump(rt);
                fired += 1;
            }
            fired
        })
    }

    /// Um quadro: callbacks de `requestAnimationFrame` (e de ócio, se
    /// houver tempo). No máximo um a cada [`FRAME_MS`] do relógio da página.
    pub fn run_animation_frame(&mut self, page: &mut Page) {
        let s = self.st();
        if s.raf.is_empty() && s.idle.is_empty() {
            return;
        }
        let now = s.now();
        if now - s.last_frame < s.frame_ms - 0.5 {
            return;
        }
        self.st_mut().last_frame = now;
        self.inside(page, |rt| {
            let (cbs, now) = with(|s| {
                s.stats.frames += 1;
                (std::mem::take(&mut s.raf), s.now())
            });
            for (_, r) in cbs {
                let f = rt.rooted(r);
                rt.unroot(r);
                let f = rt.temp_root(f);
                if let Err(e) = rt.call(f, Value::Undefined, &[Value::Number(now)]) {
                    report_error(rt, &e);
                }
                checkpoint(rt);
            }
            let idle = with(|s| std::mem::take(&mut s.idle));
            for (_, r) in idle {
                let f = rt.rooted(r);
                rt.unroot(r);
                let f = rt.temp_root(f);
                let deadline = dom::call_hook(rt, "idleDeadline", &[]);
                if let Err(e) = rt.call(f, Value::Undefined, &[deadline]) {
                    report_error(rt, &e);
                }
                checkpoint(rt);
            }
            scripts::pump(rt);
        });
    }

    /// Intervalo mínimo entre quadros de animação (ms): o da taxa de quadros
    /// escolhida nas configurações (60, 120 ou sem limite). O
    /// `requestAnimationFrame` não roda mais vezes do que a tela é pintada.
    pub fn set_frame_interval(&mut self, ms: f64) {
        self.st_mut().frame_ms = ms.clamp(1.0, 1000.0);
    }

    /// Há `requestAnimationFrame` esperando quadro (ver
    /// [`WebRuntime::next_wake_time`] para quando).
    pub fn wants_frame(&self) -> bool {
        !self.st().raf.is_empty() || !self.st().idle.is_empty()
    }

    /// Quando há trabalho (relógio da página, ms): já (`now`) se há
    /// tarefas ou quadros pedidos; senão o próximo timer.
    pub fn next_wake_time(&self) -> Option<f64> {
        let s = self.st();
        let now = s.now();
        if !s.tasks.is_empty() || !s.box_scrolled.is_empty() || s.platform.has_work() {
            return Some(now);
        }
        let mut t: Option<f64> = s
            .timers
            .heap
            .iter()
            .filter(|k| s.timers.map.contains_key(&k.0 .2))
            .map(|k| k.0 .0 as f64 / 1000.0)
            .reduce(f64::min);
        if !s.raf.is_empty() || !s.idle.is_empty() {
            let frame = now.max(s.last_frame + s.frame_ms - 0.5);
            t = Some(t.map_or(frame, |x| x.min(frame)));
        }
        if s.media
            .values()
            .any(|m| !m.paused && !m.has_external_engine)
        {
            let tick = now + 100.0;
            t = Some(t.map_or(tick, |x| x.min(tick)));
        }
        t
    }

    /// Nada pronto para rodar nem chegando da rede (timers e quadros de
    /// animação futuros podem existir: ver [`WebRuntime::next_wake_time`]).
    pub fn is_quiet(&self) -> bool {
        let s = self.st();
        s.tasks.is_empty()
            && s.net.in_flight == 0
            && s.platform.pending() == 0
            && !s.platform.has_work()
    }

    /// Timers ainda agendados.
    pub fn pending_timers(&self) -> usize {
        self.st().timers.map.len()
    }

    /// O documento (ou as folhas) mudou desde o último [`WebRuntime::mark_rendered`]
    /// / [`WebRuntime::layout`].
    pub fn is_dirty(&self, page: &Page) -> bool {
        let s = self.st();
        s.canvas_dirty
            || page.doc.epoch() != s.rendered_epoch
            || s.sheets_gen != s.rendered_sheets_gen
    }

    /// O embutidor diagramou a página no estado atual.
    pub fn mark_rendered(&mut self, page: &Page) {
        let epoch = page.doc.epoch();
        let s = self.st_mut();
        s.canvas_dirty = false;
        s.rendered_epoch = epoch;
        s.rendered_sheets_gen = s.sheets_gen;
    }

    /// Mutações granulares acumuladas desde a última coleta.
    pub fn take_mutations(&mut self) -> Vec<DomMutation> {
        std::mem::take(&mut self.st_mut().mutations)
    }

    /// Compartilha as caixas calculadas pelo motor (`Live`) com o JS,
    /// evitando refazer o layout do zero apenas para consultas de geometria.
    pub fn set_boxes(
        &mut self,
        page: &Page,
        doc_height: f32,
        boxes: std::collections::HashMap<NodeId, BoxRect>,
        scrolls: &[rush_layout::ScrollBox],
    ) {
        let epoch = page.doc.epoch();
        let s = self.st_mut();
        s.boxes = Some((epoch, boxes));
        geom::set_box_scrolls(s, scrolls);
        s.sync_layout_sheets_gen = s.sheets_gen;
        s.after_layout_pending = true;
        s.doc_height = doc_height;
        s.canvas_dirty = false;
        s.rendered_epoch = epoch;
        s.rendered_sheets_gen = s.sheets_gen;
    }

    /// As caixas do último [`WebRuntime::layout`] valem para o documento
    /// atual (o alvo dos cliques depende delas).
    pub fn boxes_current(&self, page: &Page) -> bool {
        self.st()
            .boxes
            .as_ref()
            .is_some_and(|(e, _)| *e == page.doc.epoch())
    }

    /// O embutidor aplicou as mudanças do documento sem mexer no layout
    /// (só opacidade, transformação, cores): as caixas que ele deu por
    /// [`WebRuntime::set_boxes`] seguem valendo para o documento atual.
    pub fn boxes_unchanged(&mut self, page: &Page) {
        let epoch = page.doc.epoch();
        if let Some((e, _)) = self.st_mut().boxes.as_mut() {
            *e = epoch;
        }
    }

    /// Algum script usou geometria (`getBoundingClientRect`, observadores):
    /// o embutidor deve preferir [`WebRuntime::layout`] ao layout comum.
    pub fn geometry_used(&self) -> bool {
        self.st().geometry_used
    }

    /// Diagrama a página registrando a caixa de cada elemento (para
    /// `getBoundingClientRect`, `offset*`, observadores e o alvo dos
    /// cliques), roda os observadores de interseção/tamanho e devolve a
    /// árvore para pintar.
    pub fn layout(
        &mut self,
        page: &mut Page,
        width: f32,
        height: f32,
        m: &dyn TextMeasurer,
    ) -> LayoutTree {
        let resized = {
            let s = self.st_mut();
            let r = s.viewport != (width, height);
            s.viewport = (width, height);
            r
        };
        let ctx = StyleContext {
            viewport_w: width,
            viewport_h: height,
            dark: self.st().dark,
        };
        let mut styles = rush_style::compute_styles(&page.doc, &page.sheets, &ctx);
        let elements: Vec<NodeId> = page
            .doc
            .descendants(NodeId::ROOT)
            .filter(|&n| matches!(page.doc.data(n), NodeData::Element(_)))
            .collect();
        for &n in &elements {
            let visible = styles
                .get(n)
                .is_some_and(|st| st.display != rush_style::Display::None);
            if visible {
                if let Some(st) = styles.get_mut(n) {
                    st.anchor = true;
                }
            }
        }
        let positions = {
            let s = self.st_mut();
            s.box_scroll_requests.clear();
            geom::box_positions(s)
        };
        let mut tree = rush_layout::layout_with_frames(
            &page.doc,
            &styles,
            width,
            height,
            m,
            &page.images,
            Some(&page.frames),
            [0.0, 0.0],
            &positions,
        );
        let mut boxes = std::collections::HashMap::new();
        let mut links = Vec::with_capacity(tree.links.len());
        for l in std::mem::take(&mut tree.links) {
            match rush_style::anchor_node(&l.href) {
                Some(n) => {
                    let fixed = is_fixed(page, &styles, n);
                    boxes.insert(
                        n,
                        BoxRect {
                            x: l.rect.x,
                            y: l.rect.y,
                            w: l.rect.w,
                            h: l.rect.h,
                            fixed,
                        },
                    );
                }
                None => links.push(l),
            }
        }
        tree.links = links;
        let epoch = page.doc.epoch();
        {
            let s = self.st_mut();
            s.boxes = Some((epoch, boxes));
            geom::set_box_scrolls(s, &tree.scrolls);
            s.sync_layout_sheets_gen = s.sheets_gen;
            s.doc_height = tree.height;
            s.canvas_dirty = false;
            s.rendered_epoch = epoch;
            s.rendered_sheets_gen = s.sheets_gen;
        }
        self.inside(page, |rt| {
            if resized {
                dom::call_hook(rt, "resized", &[]);
            } else {
                dom::call_hook(rt, "afterLayout", &[]);
            }
            checkpoint(rt);
        });
        self.fire_box_scrolls(page);
        tree
    }

    /// A janela mudou de tamanho (sem layout ainda): `matchMedia` e `resize`.
    pub fn resize(&mut self, page: &mut Page, width: f32, height: f32) {
        if self.st().viewport == (width, height) {
            return;
        }
        self.st_mut().viewport = (width, height);
        self.inside(page, |rt| {
            dom::call_hook(rt, "resized", &[]);
            checkpoint(rt);
        });
    }

    /// O modo responsivo trocou a tela imitada ([`rush_css::set_device`]).
    pub fn device_changed(&mut self, page: &mut Page) {
        self.st_mut().computed = None;
        self.inside(page, |rt| {
            dom::call_hook(rt, "deviceChanged", &[]);
            checkpoint(rt);
        });
    }

    /// Dedo na tela: eventos de ponteiro e de toque, sempre no elemento onde
    /// ele desceu. Devolve `false` se a página cancelou o evento de toque.
    pub fn touch(
        &mut self,
        page: &mut Page,
        phase: TouchPhase,
        x: f32,
        y: f32,
        mods: Modifiers,
        scrolling: bool,
    ) -> bool {
        if phase == TouchPhase::Start {
            let t = self.hit_test(page, x, y);
            self.st_mut().touch_target = t;
        }
        let Some(target) = self.st().touch_target else {
            return true;
        };
        if matches!(phase, TouchPhase::End | TouchPhase::Cancel) {
            self.st_mut().touch_target = None;
        }
        let name = match phase {
            TouchPhase::Start => "start",
            TouchPhase::Move => "move",
            TouchPhase::Take => "take",
            TouchPhase::End => "end",
            TouchPhase::Cancel => "cancel",
        };
        let bits = mods.ctrl as u8
            | (mods.shift as u8) << 1
            | (mods.alt as u8) << 2
            | (mods.meta as u8) << 3;
        self.inside(page, |rt| {
            let t = wrap::wrap(rt, target);
            let name = rt.new_string(name);
            let args = [
                name,
                t,
                Value::Number(x as f64),
                Value::Number(y as f64),
                Value::Number(bits as f64),
                Value::Bool(scrolling),
            ];
            let r = dom::call_hook(rt, "touch", &args);
            checkpoint(rt);
            scripts::pump(rt);
            !matches!(r, Value::Bool(false))
        })
    }

    /// Enquanto ligado, os eventos de mouse são os que seguem um toque.
    pub fn set_tapping(&mut self, on: bool) {
        self.st_mut().tapping = on;
    }

    /// A página rolou (pelo usuário): atualiza `scrollY` e dispara `scroll`.
    pub fn scrolled(&mut self, page: &mut Page, x: f32, y: f32) {
        if self.st().scroll == (x, y) {
            return;
        }
        self.st_mut().scroll = (x, y);
        self.inside(page, |rt| {
            dom::call_hook(rt, "scrolled", &[]);
            checkpoint(rt);
        });
    }

    /// Dispara `scroll` nas caixas que mudaram de posição no último layout.
    pub fn fire_box_scrolls(&mut self, page: &mut Page) {
        let nodes = std::mem::take(&mut self.st_mut().box_scrolled);
        if nodes.is_empty() {
            return;
        }
        self.inside(page, |rt| {
            for n in nodes {
                let t = wrap::wrap(rt, n);
                dom::call_hook(rt, "boxScrolled", &[t]);
            }
            checkpoint(rt);
        });
    }

    /// Rolagens de caixas pedidas pelo JS (`scrollTop = ...`) desde a última
    /// chamada, para o motor aplicar.
    pub fn take_box_scroll_requests(&mut self) -> Vec<(NodeId, [f32; 2])> {
        std::mem::take(&mut self.st_mut().box_scroll_requests)
            .into_iter()
            .collect()
    }

    pub fn has_box_scroll_requests(&self) -> bool {
        !self.st().box_scroll_requests.is_empty()
    }

    /// O motor soltou o layout e fez outro: as posições das caixas voltam a
    /// ser pedidas (e são devolvidas, para o primeiro quadro já sair certo).
    pub fn restore_box_scrolls(&mut self) -> Vec<(NodeId, [f32; 2])> {
        let s = self.st_mut();
        let all = geom::box_positions(s);
        s.box_scroll_requests
            .extend(all.iter().map(|(&n, &p)| (n, p)));
        all.into_iter().collect()
    }

    /// Elemento mais profundo sob o ponto (coordenadas da janela).
    pub fn hit_test(&self, page: &Page, x: f32, y: f32) -> Option<NodeId> {
        let s = self.st();
        let aimed = s.pointer_target.filter(|&n| {
            n.index() < page.doc.len() && page.doc.element(n).is_some() && page.doc.is_connected(n)
        });
        // Fora de qualquer caixa (abaixo do `<body>`), o alvo é a raiz.
        aimed
            .or_else(|| self.hit_tests(page, x, y).into_iter().next())
            .or_else(|| page.doc.document_element())
    }

    /// O embutidor diz qual elemento está pintado sob o ponteiro (ele tem os
    /// estilos e o layout que estão na tela); vale até a próxima chamada.
    pub fn aim(&mut self, target: Option<NodeId>) {
        self.st_mut().pointer_target = target;
    }

    /// Todos os elementos sob o ponto (coordenadas da janela), do mais alto ao mais baixo.
    pub fn hit_tests(&self, page: &Page, x: f32, y: f32) -> Vec<NodeId> {
        let s = self.st();
        hit_tests_in(s, s.computed.as_ref().map(|(_, st)| st), &page.doc, x, y)
    }

    /// Movimento do ponteiro: `pointermove`/`mousemove` e, se o elemento sob
    /// o ponteiro mudou, `mouseout`/`mouseover` (e os `*leave`/`*enter`).
    pub fn mouse_move(&mut self, page: &mut Page, x: f32, y: f32) {
        if let Some(range_id) = self.st().active_range {
            self.inside(page, |rt| {
                update_range_from_x(rt, range_id, x, false);
                checkpoint(rt);
                scripts::pump(rt);
            });
            return;
        }
        if let Some(media_id) = self.st().active_media_scrub {
            self.inside(page, |rt| {
                scrub_media_from_x(media_id, x);
                checkpoint(rt);
                scripts::pump(rt);
            });
            return;
        }
        let Some(target) = self.hit_test(page, x, y) else {
            return;
        };
        let prev = self.st().hover;
        self.inside(page, |rt| {
            if prev != Some(target) {
                with(|s| s.hover = Some(target));
                if let Some(p) =
                    prev.filter(|p| with(|s| p.index() < s.doc.len() && s.doc.is_connected(*p)))
                {
                    mouse_event(
                        rt,
                        "PointerEvent",
                        p,
                        "pointerout",
                        x,
                        y,
                        0,
                        Modifiers::default(),
                        true,
                        true,
                    );
                    mouse_event(
                        rt,
                        "MouseEvent",
                        p,
                        "mouseout",
                        x,
                        y,
                        0,
                        Modifiers::default(),
                        true,
                        true,
                    );
                    for n in leave_chain(p, target) {
                        mouse_event(
                            rt,
                            "PointerEvent",
                            n,
                            "pointerleave",
                            x,
                            y,
                            0,
                            Modifiers::default(),
                            false,
                            false,
                        );
                        mouse_event(
                            rt,
                            "MouseEvent",
                            n,
                            "mouseleave",
                            x,
                            y,
                            0,
                            Modifiers::default(),
                            false,
                            false,
                        );
                    }
                }
                mouse_event(
                    rt,
                    "PointerEvent",
                    target,
                    "pointerover",
                    x,
                    y,
                    0,
                    Modifiers::default(),
                    true,
                    true,
                );
                mouse_event(
                    rt,
                    "MouseEvent",
                    target,
                    "mouseover",
                    x,
                    y,
                    0,
                    Modifiers::default(),
                    true,
                    true,
                );
                let mut enter = match prev {
                    Some(p) => leave_chain(target, p),
                    None => leave_chain(target, NodeId::ROOT),
                };
                enter.reverse();
                for n in enter {
                    mouse_event(
                        rt,
                        "PointerEvent",
                        n,
                        "pointerenter",
                        x,
                        y,
                        0,
                        Modifiers::default(),
                        false,
                        false,
                    );
                    mouse_event(
                        rt,
                        "MouseEvent",
                        n,
                        "mouseenter",
                        x,
                        y,
                        0,
                        Modifiers::default(),
                        false,
                        false,
                    );
                }
            }
            mouse_event(
                rt,
                "PointerEvent",
                target,
                "pointermove",
                x,
                y,
                0,
                Modifiers::default(),
                true,
                true,
            );
            mouse_event(
                rt,
                "MouseEvent",
                target,
                "mousemove",
                x,
                y,
                0,
                Modifiers::default(),
                true,
                true,
            );
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Pressionar botão do ponteiro (`pointerdown`, `mousedown`, foco).
    pub fn mouse_down(
        &mut self,
        page: &mut Page,
        x: f32,
        y: f32,
        button: Button,
        mods: Modifiers,
    ) -> bool {
        let Some(target) = self.hit_test(page, x, y) else {
            if button == Button::Left {
                self.inside(page, |rt| {
                    dom::set_focus_node(rt, None, false);
                    checkpoint(rt);
                    scripts::pump(rt);
                });
            }
            return true;
        };
        let b = match button {
            Button::Left => 0,
            Button::Middle => 1,
            Button::Right => 2,
        };
        self.inside(page, |rt| {
            let p_ok = mouse_event(
                rt,
                "PointerEvent",
                target,
                "pointerdown",
                x,
                y,
                b,
                mods,
                true,
                true,
            );
            let m_ok = mouse_event(
                rt,
                "MouseEvent",
                target,
                "mousedown",
                x,
                y,
                b,
                mods,
                true,
                true,
            );
            let ok = p_ok && m_ok;
            if button == Button::Left && ok {
                let focus_target = find_focus_target(target);
                dom::set_focus_node(rt, focus_target, false);
                if let Some(ft) = focus_target {
                    let is_range = with(|s| {
                        s.doc.is_tag(ft, "input")
                            && s.doc
                                .element(ft)
                                .and_then(|e| e.attr("type"))
                                .is_some_and(|t| t.eq_ignore_ascii_case("range"))
                    });
                    if is_range {
                        with(|s| s.active_range = Some(ft));
                        update_range_from_x(rt, ft, x, false);
                    } else if is_media_track_hit(target, x, y) {
                        with(|s| s.active_media_scrub = Some(target));
                        scrub_media_from_x(target, x);
                    } else if with(|s| dom::is_editable_or_select(&s.doc, ft)) {
                        position_caret_from_x(ft, x);
                    }
                }
            }
            checkpoint(rt);
            scripts::pump(rt);
            with(|s| dom::sync_caret(s));
            ok
        })
    }

    /// Soltar botão do ponteiro (`pointerup`, `mouseup`, `click`/`auxclick`/`contextmenu`, `dblclick`).
    pub fn mouse_up(
        &mut self,
        page: &mut Page,
        x: f32,
        y: f32,
        button: Button,
        mods: Modifiers,
    ) -> bool {
        let was_range = self.st_mut().active_range.take();
        if let Some(range_id) = was_range {
            self.inside(page, |rt| {
                update_range_from_x(rt, range_id, x, true);
                checkpoint(rt);
                scripts::pump(rt);
            });
        }
        let was_media_scrub = self.st_mut().active_media_scrub.take();
        if let Some(media_id) = was_media_scrub {
            self.inside(page, |rt| {
                scrub_media_from_x(media_id, x);
                checkpoint(rt);
                scripts::pump(rt);
            });
        }
        let Some(target) = self.hit_test(page, x, y) else {
            return true;
        };
        let b = match button {
            Button::Left => 0,
            Button::Middle => 1,
            Button::Right => 2,
        };
        self.inside(page, |rt| {
            mouse_event(
                rt,
                "PointerEvent",
                target,
                "pointerup",
                x,
                y,
                b,
                mods,
                true,
                true,
            );
            mouse_event(
                rt,
                "MouseEvent",
                target,
                "mouseup",
                x,
                y,
                b,
                mods,
                true,
                true,
            );
            checkpoint(rt);
            let kind = if b == 0 {
                "click"
            } else if b == 2 {
                "contextmenu"
            } else {
                "auxclick"
            };
            let ok = mouse_event(rt, "MouseEvent", target, kind, x, y, b, mods, true, true);
            if b == 0
                && ok
                && was_range.is_none()
                && was_media_scrub.is_none()
                && !handle_media_control_click(target, x, y)
            {
                activate_target(rt, target);
            }
            if b == 0 {
                let now = std::time::Instant::now();
                let is_dbl = with(|s| {
                    let hit = s.last_click.as_ref().is_some_and(|(t, lx, ly, ln)| {
                        *ln == target
                            && now.duration_since(*t) <= Duration::from_millis(500)
                            && (*lx - x).abs() <= 4.0
                            && (*ly - y).abs() <= 4.0
                    });
                    if hit {
                        s.last_click = None;
                    } else {
                        s.last_click = Some((now, x, y, target));
                    }
                    hit
                });
                if is_dbl {
                    mouse_event(
                        rt,
                        "MouseEvent",
                        target,
                        "dblclick",
                        x,
                        y,
                        b,
                        mods,
                        true,
                        true,
                    );
                }
            }
            checkpoint(rt);
            scripts::pump(rt);
            with(|s| dom::sync_caret(s));
            ok
        })
    }

    /// Clique completo (pointerdown, mousedown, foco, pointerup, mouseup,
    /// click) no ponto (coordenadas da janela). Devolve `false` se o JS
    /// cancelou o padrão (o embutidor não deve seguir o link).
    pub fn click(
        &mut self,
        page: &mut Page,
        x: f32,
        y: f32,
        button: Button,
        mods: Modifiers,
    ) -> bool {
        self.mouse_down(page, x, y, button, mods);
        self.mouse_up(page, x, y, button, mods)
    }

    /// Tecla (`keydown` com `down`, senão `keyup`) no elemento em foco.
    /// `key` segue `KeyboardEvent.key` ("a", "Enter", "Backspace"...).
    /// Devolve `false` se o JS cancelou o padrão.
    pub fn key(
        &mut self,
        page: &mut Page,
        key: &str,
        code: &str,
        down: bool,
        mods: Modifiers,
    ) -> bool {
        self.key_with_text(page, key, code, "", down, false, mods)
    }

    /// Tecla com texto gerado (`ev.text` do sistema) e `repeat`.
    #[allow(clippy::too_many_arguments)]
    pub fn key_with_text(
        &mut self,
        page: &mut Page,
        key: &str,
        code: &str,
        text: &str,
        down: bool,
        repeat: bool,
        mods: Modifiers,
    ) -> bool {
        self.inside(page, |rt| {
            let target = with(|s| {
                s.focused
                    .filter(|f| s.doc.is_connected(*f))
                    .or_else(|| s.doc.body())
                    .unwrap_or(NodeId::ROOT)
            });
            let t = wrap::wrap(rt, target);
            let init = rt.new_object();
            let k = rt.new_string(key);
            let c = rt.new_string(code);
            let _ = rt.set(init, "key", k);
            let _ = rt.set(init, "code", c);
            let kc = key_code(key);
            let _ = rt.set(init, "keyCode", Value::Number(kc as f64));
            let _ = rt.set(init, "repeat", Value::Bool(repeat));
            let _ = rt.set(init, "bubbles", Value::Bool(true));
            let _ = rt.set(init, "cancelable", Value::Bool(true));
            let _ = rt.set(init, "composed", Value::Bool(true));
            set_mods(rt, init, mods);
            let kind = rt.new_string("KeyboardEvent");
            let ty = rt.new_string(if down { "keydown" } else { "keyup" });
            let r = dom::call_hook(rt, "input", &[kind, t, ty, init]);
            let mut ok = !matches!(r, Value::Bool(false));
            if down && ok && handle_default_key(rt, target, key, text, mods) {
                ok = false;
            }
            checkpoint(rt);
            scripts::pump(rt);
            with(|s| dom::sync_caret(s));
            ok
        })
    }

    /// Texto colado ou de composição (IME) para o elemento em foco.
    pub fn text_input(&mut self, page: &mut Page, text: &str) {
        if text.is_empty() {
            return;
        }
        self.inside(page, |rt| {
            if let Some(f) = with(|s| s.focused.filter(|f| s.doc.is_connected(*f))) {
                insert_text_into(rt, f, text);
            }
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Cola texto da área de transferência no elemento editável em foco.
    pub fn paste(&mut self, page: &mut Page, text: &str) {
        if text.is_empty() {
            return;
        }
        self.inside(page, |rt| {
            if let Some(f) = with(|s| s.focused.filter(|f| s.doc.is_connected(*f))) {
                let single_line = with(|s| s.doc.is_tag(f, "input"));
                let clean = if single_line {
                    text.replace(['\r', '\n'], " ")
                } else {
                    text.replace("\r\n", "\n")
                };
                insert_text_into(rt, f, &clean);
            }
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Texto copiado/recortado para a área de transferência do sistema.
    pub fn take_clipboard(&mut self) -> Option<String> {
        self.st_mut().clipboard_out.take()
    }

    /// Atualiza o texto selecionado na página (para `window.getSelection()`).
    pub fn set_selection_text(&mut self, text: String) {
        let s = self.st_mut();
        s.selection_text = text;
        s.selection_seq += 1;
        s.selection_cleared = false;
    }

    /// Texto selecionado na página atualmente sincronizado com o JS.
    pub fn selection_text(&self) -> &str {
        &self.st().selection_text
    }

    /// `true` se o JS pediu para limpar a seleção (`removeAllRanges()` / `empty()`).
    pub fn take_selection_cleared(&mut self) -> bool {
        std::mem::take(&mut self.st_mut().selection_cleared)
    }

    /// `true` se o foco está em um campo de texto, `<textarea>`, `<select>` ou `[contenteditable]`.
    pub fn has_text_focus(&self, page: &Page) -> bool {
        let s = self.st();
        let Some(f) = s.focused else {
            return false;
        };
        f.index() < page.doc.len()
            && page.doc.is_connected(f)
            && dom::is_editable_or_select(&page.doc, f)
    }

    /// Nó editável em foco e posição do cursor (índice de `char`), para pintar o caret.
    pub fn focused_caret(&self, page: &Page) -> Option<(NodeId, usize)> {
        let s = self.st();
        let f = s.focused?;
        if f.index() >= page.doc.len() || !page.doc.is_connected(f) {
            return None;
        }
        let el = page.doc.element(f)?;
        let is_text = match &*el.tag {
            "textarea" => true,
            "input" => dom::is_text_input_type(el.attr("type").unwrap_or("text")),
            _ => false,
        };
        if !is_text || el.attr("disabled").is_some() {
            return None;
        }
        let pos = s.carets.get(&f).map_or_else(
            || {
                let v = if &*el.tag == "textarea" {
                    el.attr("value")
                        .map(str::to_string)
                        .unwrap_or_else(|| page.doc.text_content(f))
                } else {
                    el.attr("value").unwrap_or("").to_string()
                };
                v.chars().count()
            },
            |(_, c)| *c,
        );
        Some((f, pos))
    }

    /// Navegações pedidas pelo JS desde a última chamada.
    pub fn take_nav_requests(&mut self) -> Vec<NavRequest> {
        std::mem::take(&mut self.st_mut().nav_requests)
    }

    /// Rolagem pedida pelo JS (`scrollTo`...), em px CSS do documento.
    pub fn take_scroll_request(&mut self) -> Option<(f32, f32)> {
        self.st_mut().scroll_request.take()
    }

    /// Nova URL se o JS mudou a URL sem navegar (`history.pushState`).
    pub fn take_url_change(&mut self) -> Option<String> {
        let s = self.st_mut();
        if std::mem::take(&mut s.url_changed) {
            Some(s.url.href())
        } else {
            None
        }
    }

    /// URL atual do documento.
    pub fn url(&self) -> String {
        self.st().url.href()
    }

    /// `localStorage`, se mudou desde a última chamada (para persistir).
    pub fn take_local_storage(&mut self) -> Option<Vec<(String, String)>> {
        let s = self.st_mut();
        if std::mem::take(&mut s.storage_dirty) {
            Some(s.local_storage.clone())
        } else {
            None
        }
    }

    /// Mensagens `postMessage` pendentes para outras abas (`(target_origin, json_data, to_opener)`).
    pub fn take_post_messages(&mut self) -> Vec<(String, String, bool)> {
        std::mem::take(&mut self.st_mut().post_messages)
    }

    /// Uma janela aberta por esta página fechou (`w.closed`).
    pub fn window_closed(&mut self, page: &mut Page, id: u32) {
        self.inside(page, |rt| {
            let g = rt.global();
            if let Ok(Value::Object(f)) = rt.get(g, "__rush_window_closed") {
                let _ = rt.call(Value::Object(f), g, &[Value::Number(f64::from(id))]);
            }
            checkpoint(rt);
        });
    }

    /// Informa ao JS se a aba tem um `window.opener`.
    pub fn set_has_opener(&mut self, page: &mut Page, has_opener: bool) {
        self.inside(page, |rt| {
            with(|s| s.has_opener = has_opener);
            let g = rt.global();
            if let Ok(Value::Object(f)) = rt.get(g, "__rush_set_opener") {
                let _ = rt.call(Value::Object(f), g, &[Value::Bool(has_opener)]);
            }
            checkpoint(rt);
        });
    }

    /// Entrega um `MessageEvent` vindo de outra aba (`window.opener` ou aba filha).
    pub fn dispatch_post_message(
        &mut self,
        page: &mut Page,
        data_json: &str,
        origin: &str,
        source_is_opener: bool,
    ) {
        self.inside(page, |rt| {
            let g = rt.global();
            if let Ok(Value::Object(f)) = rt.get(g, "__rush_dispatch_message") {
                let d = rt.new_string(data_json);
                let o = rt.new_string(origin);
                let s = Value::Bool(source_is_opener);
                let _ = rt.call(Value::Object(f), g, &[d, o, s]);
            }
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// Pedidos pendentes de abertura do seletor nativo de arquivos (`id, accept, multiple`).
    pub fn take_file_picks(&mut self) -> Vec<(u32, String, bool)> {
        std::mem::take(&mut self.st_mut().pending_file_picks)
            .into_iter()
            .map(|r| (r.id, r.accept, r.multiple))
            .collect()
    }

    /// Comandos pendentes para o motor de mídia externo (`(node_id, MediaCmd)`).
    pub fn take_media_commands(&mut self) -> Vec<(u32, MediaCmd)> {
        std::mem::take(&mut self.st_mut().media_cmds)
    }

    /// Pedido pendente de tela cheia (`requestFullscreen` / `exitFullscreen`).
    pub fn take_fullscreen_request(&mut self) -> Option<bool> {
        self.st_mut().fullscreen_req.take()
    }

    /// Tenta navegar no histórico SPA (`history.go(delta)` -> `popstate`).
    /// Devolve `true` se a entrada existia na sessão SPA da página.
    pub fn history_go(&mut self, page: &mut Page, delta: i32) -> bool {
        let code = format!("typeof __rushHistoryGo==='function'&&__rushHistoryGo({delta})");
        self.eval(page, &code).ok().is_some_and(|v| v == "true")
    }

    /// Encerra os players externos antes de trocar de página: sem isto as
    /// threads de áudio/vídeo sobrevivem à navegação.
    pub fn dispose_all_media(&mut self) {
        let s = self.st_mut();
        let ids: Vec<u32> = s.media.keys().map(|n| n.0).collect();
        for id in ids {
            s.media_cmds.push((id, MediaCmd::Dispose));
        }
        // Os `MediaKeys` da página morrem com ela (o CDM do navegador solta
        // as chaves e as sessões).
        for keys in std::mem::take(&mut s.eme_keys) {
            s.cdm_requests
                .push(rush_ipc::eme::CdmRequest::DestroyKeys { keys });
        }
    }

    /// Pedidos de EME pendentes para o CDM do processo do navegador.
    pub fn take_cdm_requests(&mut self) -> Vec<rush_ipc::eme::CdmRequest> {
        std::mem::take(&mut self.st_mut().cdm_requests)
    }

    /// Resposta ou evento do CDM do navegador (resolve a promessa do pedido,
    /// dispara `message`/`keystatuseschange`/fecha a sessão).
    pub fn apply_cdm_reply(&mut self, reply: rush_ipc::eme::CdmReply) {
        eme::post(self.st_mut(), eme::Inbox::Reply(reply));
    }

    /// O player do elemento parou (ou voltou a andar) esperando uma chave da
    /// EME: ao parar, dispara `waitingforkey` (e `waiting` se tocava).
    pub fn apply_waiting_for_key(&mut self, id: u32, waiting: bool) {
        let s = self.st_mut();
        let node = NodeId(id);
        let Some(st) = s.media.get_mut(&node) else {
            return;
        };
        if st.waiting_for_key == waiting {
            return;
        }
        st.waiting_for_key = waiting;
        if waiting {
            s.tasks.push_back(Task::Event {
                target: Target::Node(node),
                kind: "waitingforkey",
                bubbles: false,
            });
        }
    }

    /// Dimensão dos quadros de um `<video>` vinda do motor (`videoWidth`/
    /// `videoHeight`); a do MSE vem do segmento de inicialização e manda.
    pub fn set_video_size(&mut self, id: u32, w: u32, h: u32) {
        let s = self.st_mut();
        let node = NodeId(id);
        let Some(st) = s.media.get_mut(&node) else {
            return;
        };
        if st.video_size.is_some() {
            return;
        }
        st.video_size = Some((w, h));
        s.tasks.push_back(Task::Event {
            target: Target::Node(node),
            kind: "resize",
            bubbles: false,
        });
    }

    /// Atualiza o estado de um `<audio>`/`<video>` a partir do motor de mídia externo.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_media_state(
        &mut self,
        page: &mut Page,
        id: u32,
        ready_state: u8,
        duration: f64,
        current_time: f64,
        paused: bool,
        ended: bool,
        error: bool,
    ) {
        let node = NodeId(id);
        let s = self.st_mut();
        let now = s.now();
        let mut events: Vec<&'static str> = Vec::new();
        let autoplay;
        let repeat;
        let mse = s.media.get(&node).is_some_and(|st| st.mse.is_some());
        {
            let st = s.media.entry(node).or_default();
            st.has_external_engine = true;
            let was_ready = st.ready_state;
            let was_paused = st.paused;
            let was_ended = st.ended;
            let prev_time = st.current_time;
            if mse {
                // MSE: `readyState`, duração e `paused` são da página (o
                // que foi anexado e o que o script pediu); do motor vêm o
                // tempo e o fim. Um aviso atrasado durante a busca não
                // pode desfazer o novo `currentTime`.
                if !st.seeking {
                    st.current_time = current_time;
                }
                st.ended = ended && st.mse_ended;
                if st.ended {
                    st.paused = true;
                }
            } else {
                st.ready_state = ready_state;
                st.duration = duration;
                st.current_time = current_time;
                st.paused = paused;
                st.ended = ended;
            }
            st.reported_at = Some(now);
            let ready_state = st.ready_state;
            let paused = st.paused;
            let ended = st.ended;
            let current_time = st.current_time;
            let was_error = st.error;
            st.error = error;
            if error && !was_error {
                events.push("error");
            }
            let el = page.doc.element(node);
            let wants_autoplay = el.is_some_and(|e| e.attr("autoplay").is_some());
            let wants_loop = el.is_some_and(|e| e.attr("loop").is_some());
            autoplay = wants_autoplay && !st.autoplay_started && !error && ready_state >= 2;
            if autoplay {
                st.autoplay_started = true;
            }
            repeat = wants_loop && ended && !error;
            if repeat {
                st.ended = false;
            }
            if was_ready == 0 && ready_state >= 1 {
                events.push("loadedmetadata");
            }
            if was_ready < 4 && ready_state >= 4 {
                events.push("canplay");
            }
            if (current_time - prev_time).abs() > 0.01 {
                events.push("timeupdate");
            }
            if !was_paused && paused {
                events.push("pause");
            }
            if !was_ended && ended {
                events.push("ended");
            }
            rush_layout::set_media_ui_state(
                node,
                Some(rush_layout::MediaUiState {
                    current_time: st.current_time,
                    duration: st.duration,
                    paused: st.paused,
                    muted: st.muted,
                }),
            );
        }
        for kind in events {
            s.tasks.push_back(Task::Event {
                target: Target::Node(node),
                kind,
                bubbles: false,
            });
        }
        if autoplay || repeat {
            crate::dom::media_play_node(s, node);
        }
        if mse {
            mse::update_ready(s, node);
        }
        page.doc.touch();
    }

    /// Aplica os arquivos selecionados no seletor nativo para o `<input type="file">` correspondente.
    pub fn apply_picked_files(&mut self, page: &mut Page, id: u32, files: Vec<PickedFileData>) {
        self.inside(page, |rt| {
            let node = with(|s| s.file_pick_nodes.remove(&id));
            let Some(node) = node else {
                return;
            };
            if files.is_empty() || !with(|s| s.doc.is_connected(node)) {
                return;
            }
            let first_name = files[0].name.clone();
            let fakepath = format!("C:\\fakepath\\{first_name}");
            with(|s| {
                s.doc.set_attr(node, "value", &fakepath);
                s.input_files.insert(node, files);
                s.files_seq += 1;
            });
            dom::fire(rt, Target::Node(node), "input", true);
            dom::fire(rt, Target::Node(node), "change", true);
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    pub fn cookies(&self) -> &[(String, String)] {
        &self.st().cookies
    }

    pub fn stats(&self) -> &Stats {
        &self.st().stats
    }

    /// Memória usada agora (o `page` só é lido para medir o DOM).
    pub fn memory(&self, page: &Page) -> MemoryReport {
        let s = self.st();
        MemoryReport {
            js_heap: self.rt.heap_bytes(),
            dom_nodes: page.doc.live_nodes(),
            dom_bytes: page.doc.heap_bytes(),
            wrappers: s.wrappers.iter().filter(|w| w.is_some()).count(),
            script_cache: s
                .script_cache
                .values()
                .map(|v| match v {
                    Some(Ok(t)) => t.len(),
                    _ => 0,
                })
                .sum(),
            js_counts: {
                let h = self.rt.heap_stats();
                (h.objects, h.strings, h.envs, h.shapes)
            },
        }
    }

    /// Roda o coletor do JS, libera os nós destacados que nenhum objeto
    /// JS alcança mais e descarta fontes de scripts já executados.
    pub fn collect_garbage(&mut self, page: &mut Page) {
        self.inside(page, collect_detached);
        let s = self.st_mut();
        // Estilos do layout síncrono (refeitos do zero na próxima leitura).
        s.sync_styles = None;
        if s.script_waiters.is_empty() && s.modules_pending == 0 {
            s.script_cache.retain(|_, v| v.is_none());
        }
    }

    /// Avalia um script avulso (depuração e testes).
    pub fn eval(&mut self, page: &mut Page, src: &str) -> Result<String, String> {
        self.inside(page, |rt| {
            let r = rt.eval_script(src, "rush:eval");
            checkpoint(rt);
            match r {
                Ok(v) => Ok(rt.display(v)),
                Err(e) => Err(format!("{e}")),
            }
        })
    }

    /// O documento terminou de carregar (`load` disparado).
    pub fn loaded(&self) -> bool {
        self.st().load_fired
    }
}

// ------------------------------------------------------------ montagem

fn illegal_ctor(rt: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
    Err(rt.type_error("Illegal constructor"))
}

fn event_target_ctor(rt: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
    let nt = E::new_target(rt);
    let proto = rt.get(nt, "prototype").map_err(|e| e.value)?;
    Ok(if proto.is_object() {
        E::new_object_with_proto(rt, proto)
    } else {
        rt.new_object()
    })
}

pub(crate) fn nodelist_item(rt: &mut Runtime, this: Value, args: &[Value]) -> Result<Value, Value> {
    let i = dom::num_arg(rt, args, 0)?;
    if i < 0.0 || !i.is_finite() {
        return Ok(Value::Null);
    }
    let v = rt.get_index(this, i as u32).map_err(|e| e.value)?;
    Ok(if v.is_undefined() { Value::Null } else { v })
}

pub(crate) fn nodelist_named(
    rt: &mut Runtime,
    this: Value,
    args: &[Value],
) -> Result<Value, Value> {
    let name = dom::str_arg(rt, args, 0)?;
    for v in E::array_values(rt, this) {
        if let Some(id) = wrap::node_of(rt, v) {
            let hit = with(|s| {
                s.doc.element(id).is_some_and(|e| {
                    e.attr("id") == Some(name.as_str()) || e.attr("name") == Some(name.as_str())
                })
            });
            if hit {
                return Ok(v);
            }
        }
    }
    Ok(Value::Null)
}

/// Protótipos, construtores, nativas e prelúdio.
fn setup(rt: &mut Runtime) {
    let g = rt.global();
    let object_proto = {
        let o = rt.new_object();
        E::get_prototype(rt, o)
    };
    let ifaces = wrap::all_ifaces();
    let mut protos: Vec<Value> = Vec::with_capacity(ifaces.len());
    for (i, (name, parent)) in ifaces.iter().enumerate() {
        let parent_proto = if *parent == usize::MAX {
            object_proto
        } else {
            protos[*parent]
        };
        let p = E::new_object_with_proto(rt, parent_proto);
        let f: rush_js::NativeFn = if i == wrap::I_EVENT_TARGET {
            event_target_ctor
        } else {
            illegal_ctor
        };
        let c = E::new_constructor(rt, name, f, 0, p);
        if *parent != usize::MAX {
            let pc = rt.get(g, ifaces[*parent].0).unwrap_or(Value::Undefined);
            if pc.is_object() {
                E::set_prototype(rt, c, pc);
            }
        }
        E::define_value(rt, g, name, c, false);
        protos.push(p);
    }
    // Constantes de Node também no construtor.
    let node_ctor = rt.get(g, "Node").unwrap_or(Value::Undefined);
    for (n, v) in dom::node_constants() {
        E::define_const(rt, node_ctor, n, Value::Number(*v as f64));
    }
    // A janela herda de Window.prototype.
    E::set_prototype(rt, g, protos[wrap::I_WINDOW]);
    // Os nomes do documento ficam depois das propriedades de verdade: na
    // cadeia da janela e na do documento.
    for (i, parent, tag) in [
        (
            wrap::I_WINDOW,
            wrap::I_EVENT_TARGET,
            nodes::TAG_WINDOW_NAMES,
        ),
        (wrap::I_DOCUMENT, wrap::I_NODE, nodes::TAG_DOC_NAMES),
    ] {
        let target = E::new_object_with_proto(rt, protos[parent]);
        let names = rt.new_exotic_object(tag, 0, target);
        E::set_prototype(rt, protos[i], names);
    }

    // Protótipos auxiliares.
    let style_proto = rt.new_object();
    let css_ctor = E::new_constructor(rt, "CSSStyleDeclaration", illegal_ctor, 0, style_proto);
    E::define_value(rt, g, "CSSStyleDeclaration", css_ctor, false);
    let computed_proto = E::new_object_with_proto(rt, style_proto);
    let token_proto = rt.new_object();
    let tl_ctor = E::new_constructor(rt, "DOMTokenList", illegal_ctor, 0, token_proto);
    E::define_value(rt, g, "DOMTokenList", tl_ctor, false);
    let array_proto = {
        let a = rt.new_array(&[]);
        E::get_prototype(rt, a)
    };
    nodes::install_protos(rt, g, array_proto);
    let roots: Vec<rush_js::Root> = protos.iter().map(|&p| rt.root(p)).collect();
    let (sr, cr, tr) = (
        rt.root(style_proto),
        rt.root(computed_proto),
        rt.root(token_proto),
    );
    with(|s| {
        s.protos = roots;
        s.style_proto = Some(sr);
        s.computed_proto = Some(cr);
        s.token_list_proto = Some(tr);
    });

    let by_name = |name: &str| -> Value {
        ifaces
            .iter()
            .position(|(n, _)| *n == name)
            .map_or(protos[wrap::I_HTML_ELEMENT], |i| protos[i])
    };
    dom::install(rt, &protos, &by_name);
    dom::install_style(rt, style_proto, token_proto);
    computed::install(rt, computed_proto);

    let n = rt.new_object();
    window::install(rt, n);
    frames::install(rt, n);
    nodes::install(rt, n);
    sheets::install(rt, n);
    ranges::install(rt, n);
    modules::install_loader(rt);
    let wasm_ctx = wasm::install(rt);
    with(|s| s.wasm = wasm_ctx);

    if let Err(e) = rt.install_extras() {
        with(|s| s.log(&format!("[js] embutidos falharam: {e}\n{}", e.stack)));
    }

    let doc = wrap::wrap(rt, NodeId::ROOT);
    let f = match rt.eval_script(prelude_source(), "rush:prelude.js") {
        Ok(f) => f,
        Err(e) => {
            with(|s| s.log(&format!("[js] prelúdio não compilou: {e}\n{}", e.stack)));
            return;
        }
    };
    match rt.call(f, Value::Undefined, &[n, g, doc]) {
        Ok(hooks) => {
            let r = rt.root(hooks);
            with(|s| s.hooks = Some(r));
        }
        Err(e) => {
            with(|s| {
                let msg = format!("[js] prelúdio falhou: {e}\n{}", e.stack);
                s.log(&msg);
                s.stats.errors.push(msg);
            });
        }
    }
    checkpoint(rt);
}

// ------------------------------------------------------------ laço

/// Ponto de verificação de microtarefas (depois de cada tarefa/callback).
pub(crate) fn checkpoint(rt: &mut Runtime) {
    for _ in 0..1000 {
        mo::sched(rt);
        if !rt.has_pending_jobs() {
            break;
        }
        rt.run_microtasks();
    }
}

/// Resposta da rede: scripts e folhas vão para os caches; `fetch` vira
/// tarefa.
pub(crate) fn route_done(s: &mut State, d: net::Done) {
    match s.requests.remove(&d.id) {
        Some(Purpose::Prefetch(url)) => {
            scripts::on_response(s, &url, d.result.map(rush_engine::Response::into_resource))
        }
        Some(Purpose::Sheet(n)) => {
            sheets::on_sheet_response(s, n, d.result.map(rush_engine::Response::into_resource))
        }
        Some(Purpose::Callback(r)) => s.tasks.push_back(Task::Net(r, d.result)),
        Some(Purpose::Stream(_) | Purpose::Socket(_)) | None => {}
    }
}

fn run_task(rt: &mut Runtime, task: Task) {
    match task {
        Task::MediaCheck(id) => with(|s| mse::update_ready(s, id)),
        Task::Eme => eme::run_hook(rt),
        Task::Notify(f, n) => {
            let fv = rt.rooted(f);
            let fv = rt.temp_root(fv);
            if let Err(e) = rt.call(fv, Value::Undefined, &[Value::Number(n)]) {
                report_error(rt, &e);
            }
            with(|s| {
                if let Some(i) = s.mse_pending.iter().position(|&r| r == f) {
                    s.mse_pending.swap_remove(i);
                }
            });
            mse::release_root(rt, f);
        }
        Task::Call(f, args) => {
            let fv = rt.rooted(f);
            rt.unroot(f);
            let a: Vec<Value> = args
                .into_iter()
                .map(|r| {
                    let v = rt.rooted(r);
                    rt.unroot(r);
                    rt.temp_root(v)
                })
                .collect();
            let fv = rt.temp_root(fv);
            if let Err(e) = rt.call(fv, Value::Undefined, &a) {
                report_error(rt, &e);
            }
        }
        Task::Event {
            target,
            kind,
            bubbles,
        } => {
            let ok = match target {
                Target::Node(n) => with(|s| n.index() < s.doc.len()),
                Target::Window => true,
            };
            if ok {
                dom::fire(rt, target, kind, bubbles);
            }
        }
        Task::Frame(n) => with(|s| frames::open_now(s, n)),
        Task::Net(cb, result) => {
            let f = rt.rooted(cb);
            rt.unroot(cb);
            let f = rt.temp_root(f);
            let args = net_args(rt, result);
            for v in &args {
                rt.temp_root(*v);
            }
            if let Err(e) = rt.call(f, Value::Undefined, &args) {
                report_error(rt, &e);
            }
        }
        Task::Feed(cb, feed, last) => net::run_feed(rt, cb, feed, last),
        Task::Script(idx) => {
            scripts::run(rt, idx);
            with(|s| scripts::async_done(s, idx));
        }
        Task::ModuleCheck(i, url) => modules::check(rt, i, &url),
        Task::Module(i) => modules::evaluate(rt, i),
        Task::DynImportCheck(i, url) => modules::check_dynamic(rt, i, &url),
        Task::DynImport(i) => modules::evaluate_dynamic(rt, i),
    }
}

/// Argumentos do callback de `N.fetch`: `(null, status, statusText, url,
/// cabeçalhos, idDoCorpo, redirecionado, tipo)` ou `(mensagemDeErro)`.
pub(crate) fn net_args(
    rt: &mut Runtime,
    result: Result<rush_engine::Response, String>,
) -> Vec<Value> {
    match result {
        Ok(res) => {
            let js = net::for_script(res);
            let id = with(|s| {
                let id = s.next_body;
                s.next_body += 1;
                s.bodies.push_back((id, js.content_type.clone(), js.body));
                while s.bodies.len() > 64 {
                    s.bodies.pop_front();
                }
                id
            });
            let st = rt.new_string(&js.status_text);
            let url = rt.new_string(&js.url);
            let hd = rt.new_string(&js.headers);
            let kind = rt.new_string(js.kind);
            vec![
                Value::Null,
                Value::Number(js.status as f64),
                st,
                url,
                hd,
                Value::Number(id as f64),
                Value::Bool(js.redirected),
                kind,
            ]
        }
        Err(e) => {
            if e != net::ABORTED {
                with(|s| s.log(&format!("[js] fetch falhou: {e}")));
            }
            vec![rt.new_string(&e)]
        }
    }
}

/// Erro não capturado: vai para o relatório (com a pilha) e dispara
/// `error` na janela.
pub(crate) fn report_error(rt: &mut Runtime, e: &JsError) {
    devtools::record_exception(rt, e);
    let mut msg = format!("Uncaught {e}");
    if !e.stack.is_empty() && !msg.contains(&e.stack) {
        msg.push('\n');
        msg.push_str(&e.stack);
    }
    with(|s| {
        s.log(&format!("[js] {msg}"));
        if s.stats.errors.len() < 200 {
            s.stats.errors.push(msg);
        }
    });
    dom::call_hook(rt, "errorEvent", &[e.value]);
}

fn set_mods(rt: &mut Runtime, init: Value, m: Modifiers) {
    let _ = rt.set(init, "ctrlKey", Value::Bool(m.ctrl));
    let _ = rt.set(init, "shiftKey", Value::Bool(m.shift));
    let _ = rt.set(init, "altKey", Value::Bool(m.alt));
    let _ = rt.set(init, "metaKey", Value::Bool(m.meta));
}

#[allow(clippy::too_many_arguments)]
fn mouse_event(
    rt: &mut Runtime,
    class: &str,
    target: NodeId,
    kind: &str,
    x: f32,
    y: f32,
    button: u8,
    mods: Modifiers,
    bubbles: bool,
    cancelable: bool,
) -> bool {
    if class == "PointerEvent" && with(|s| s.tapping) {
        return true;
    }
    let t = wrap::wrap(rt, target);
    let init = rt.new_object();
    let _ = rt.set(init, "bubbles", Value::Bool(bubbles));
    let _ = rt.set(init, "cancelable", Value::Bool(cancelable));
    let _ = rt.set(init, "composed", Value::Bool(true));
    let _ = rt.set(init, "clientX", Value::Number(x as f64));
    let _ = rt.set(init, "clientY", Value::Number(y as f64));
    let _ = rt.set(init, "screenX", Value::Number(x as f64));
    let _ = rt.set(init, "screenY", Value::Number(y as f64 + 85.0));
    let _ = rt.set(init, "button", Value::Number(button as f64));
    let pressed = matches!(kind, "mousedown" | "pointerdown");
    let buttons = if pressed { 1u32 << button.min(2) } else { 0 };
    let _ = rt.set(init, "buttons", Value::Number(buttons as f64));
    let _ = rt.set(
        init,
        "detail",
        Value::Number(
            if kind.contains("click") || kind.ends_with("down") || kind.ends_with("up") {
                1.0
            } else {
                0.0
            },
        ),
    );
    set_mods(rt, init, mods);
    let c = rt.new_string(class);
    let ty = rt.new_string(kind);
    let r = dom::call_hook(rt, "input", &[c, t, ty, init]);
    !matches!(r, Value::Bool(false))
}

/// Ancestrais de `from` (inclusive) que não contêm `to`.
fn leave_chain(from: NodeId, to: NodeId) -> Vec<NodeId> {
    with(|s| {
        let mut out = Vec::new();
        let mut cur = Some(from);
        while let Some(c) = cur {
            if c == NodeId::ROOT || s.doc.contains(c, to) {
                break;
            }
            if s.doc.element(c).is_some() {
                out.push(c);
            }
            cur = s.doc.parent(c);
        }
        out
    })
}

/// Elementos sob o ponto, do que está por cima ao de baixo, na ordem de
/// pintura (`rush_style::hit`).
pub(crate) fn hit_tests_in(
    s: &State,
    styles: Option<&rush_style::Styles>,
    doc: &rush_dom::Document,
    x: f32,
    y: f32,
) -> Vec<NodeId> {
    let Some((_, boxes)) = s.boxes.as_ref() else {
        return Vec::new();
    };
    let to_hit = |b: &BoxRect| rush_style::hit::HitBox {
        rect: rush_gfx::Rect::new(b.x, b.y, b.w, b.h),
        fixed: b.fixed,
    };
    rush_style::hit::hits_at(
        doc,
        styles,
        &mut boxes.iter().map(|(&n, b)| (n, to_hit(b))),
        &|n| boxes.get(&n).map(to_hit),
        (x, y),
        s.scroll,
    )
}

fn is_fixed(page: &Page, styles: &rush_style::Styles, n: NodeId) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if styles
            .get(c)
            .is_some_and(|st| st.position == Position::Fixed)
        {
            return true;
        }
        cur = page.doc.parent(c);
    }
    false
}

fn key_code(key: &str) -> u32 {
    match key {
        "Enter" => 13,
        "Backspace" => 8,
        "Tab" => 9,
        "Escape" => 27,
        " " => 32,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "Delete" => 46,
        "Insert" => 45,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ContextMenu" => 93,
        k if k.len() > 1 && k.starts_with('F') && k[1..].parse::<u32>().is_ok() => {
            111 + k[1..].parse::<u32>().unwrap_or(0).min(24)
        }
        "Shift" => 16,
        "Control" => 17,
        "Alt" => 18,
        k if k.chars().count() == 1 => {
            let c = k.chars().next().unwrap_or('\0').to_ascii_uppercase();
            c as u32
        }
        _ => 0,
    }
}

/// Nós removidos que disparam a coleta de destacados com a página em uso.
const DETACHED_GC_NODES: usize = 2000;

/// Coleta os nós destacados quando muitos foram removidos (páginas como o
/// YouTube trocam milhares de nós por minuto; os objetos deles têm raiz e o
/// coletor comum nunca os solta). O intervalo mínimo é 5 s ou 20× a última
/// pausa, para a coleta não pesar mais de ~5% do tempo.
fn maybe_collect_detached(rt: &mut Runtime) {
    let now = std::time::Instant::now();
    let due = with(|s| s.removed_since_gc >= DETACHED_GC_NODES && now >= s.next_detached_gc);
    if !due {
        return;
    }
    collect_detached(rt);
    let pause = now.elapsed();
    let wait = (pause * 20).max(Duration::from_secs(5));
    with(|s| s.next_detached_gc = std::time::Instant::now() + wait);
}

/// Libera nós destacados sem objeto JS vivo. Os objetos de nós destacados
/// perdem a raiz, o coletor roda, e quem sobreviveu (alcançável pelo JS)
/// volta a ter raiz; árvores destacadas sem nenhum objeto vivo voltam para
/// a lista livre do documento.
fn collect_detached(rt: &mut Runtime) {
    // Raízes das árvores destacadas.
    let detached: Vec<NodeId> = with(|s| {
        let free: std::collections::HashSet<NodeId> = s.doc.free_ids().iter().copied().collect();
        (0..s.doc.len() as u32)
            .map(NodeId)
            .filter(|&n| {
                n != NodeId::ROOT
                    && s.doc.parent(n).is_none()
                    && !free.contains(&n)
                    // Shadow roots e conteúdos de `<template>` vão com o dono.
                    && s.doc.shadow_host(n).is_none()
                    && s.doc.template_of(n).is_none()
            })
            .collect()
    });
    if detached.is_empty() {
        rt.gc();
        return;
    }
    // Tira a raiz dos objetos dessas árvores (guardando o índice do objeto).
    let mut weak: Vec<(NodeId, u32)> = Vec::new();
    for &root in &detached {
        let nodes: Vec<NodeId> = with(|s| s.doc.owned_nodes(root));
        let mut group: Vec<Value> = Vec::new();
        for n in nodes {
            let r = with(|s| s.wrappers.get_mut(n.index()).and_then(Option::take));
            if let Some(r) = r {
                let v = rt.rooted(r);
                rt.unroot(r);
                if let Some(i) = E::object_index(v) {
                    weak.push((n, i));
                }
                group.push(v);
            }
        }
        // Quem guarda um nó da árvore alcança os outros (`firstChild`...):
        // os objetos deles, com os ouvintes, vivem ou morrem juntos.
        if group.len() > 1 {
            let arr = rt.new_array(&group);
            for v in group {
                E::define_value(rt, v, "__group", arr, false);
            }
        }
    }
    rt.gc();
    let mut alive_roots = std::collections::HashSet::new();
    for (n, i) in weak {
        if E::object_alive(rt, i) {
            if let Some(v) = E::object_from_index(rt, i) {
                let r = rt.root(v);
                with(|s| {
                    s.wrappers[n.index()] = Some(r);
                    alive_roots.insert(s.doc.owner_root(n));
                });
            }
        }
    }
    let unroot = with(|s| {
        let mut unroot = Vec::new();
        let mut freed = 0;
        for root in detached {
            if alive_roots.contains(&root) {
                continue;
            }
            // Nós ainda em uso pelo Rust (foco, observadores) ficam.
            if s.focused.is_some_and(|f| s.doc.owner_root(f) == root)
                || s.ranges.nodes().any(|n| s.doc.owner_root(n) == root)
                || s.mutation_regs
                    .iter()
                    .any(|r| s.doc.owner_root(r.target) == root)
            {
                continue;
            }
            let ids: Vec<NodeId> = s.doc.owned_nodes(root);
            for id in &ids {
                unroot.extend(s.style_objs.remove(id));
                unroot.extend(s.classlist_objs.remove(id));
                unroot.extend(s.dataset_objs.remove(id));
                s.nodes.forget(*id);
                s.cssom.forget(*id);
                s.base_nodes.remove(id);
                s.started_scripts.remove(id);
                s.canvases.remove(id);
                webgl::forget(s, *id);
            }
            freed += ids.len();
            s.doc.free_subtree(root);
        }
        s.removed_since_gc = 0;
        s.detached_wrapped = 0;
        if freed > 0 {
            s.log(&format!("[js] coleta: {freed} nós destacados liberados"));
        }
        if std::env::var_os("RUSH_JS_DIAG").is_some() {
            let free = s.doc.free_ids().len();
            let wrapped = s.wrappers.iter().filter(|w| w.is_some()).count();
            let line = format!(
                "[js] DOM {} nós ({} livres) · wrappers {wrapped} · style {} · classList {} · dataset {} · timers {} · raf {} · tarefas {}",
                s.doc.len(),
                free,
                s.style_objs.len(),
                s.classlist_objs.len(),
                s.dataset_objs.len(),
                s.timers.map.len(),
                s.raf.len(),
                s.tasks.len(),
            );
            s.log(&line);
            // Histograma "pai > nó" dos nós ligados e dos destacados.
            let freeset: std::collections::HashSet<NodeId> =
                s.doc.free_ids().iter().copied().collect();
            let label = |n: NodeId| -> String {
                match s.doc.data(n) {
                    rush_dom::NodeData::Element(e) => {
                        let mut l = e.tag.to_string();
                        if let Some(c) = e.attr("class") {
                            l.push('.');
                            l.push_str(c.split_whitespace().next().unwrap_or(""));
                        }
                        l
                    }
                    rush_dom::NodeData::Text(_) => "#text".into(),
                    rush_dom::NodeData::Comment(_) => "#comment".into(),
                    _ => "#outro".into(),
                }
            };
            let mut hist: std::collections::HashMap<String, usize> =
                std::collections::HashMap::new();
            for i in 1..s.doc.len() as u32 {
                let n = NodeId(i);
                if freeset.contains(&n) {
                    continue;
                }
                let conn = if s.doc.is_connected(n) { "L" } else { "D" };
                let par = s.doc.parent(n).map_or("-".to_string(), label);
                *hist
                    .entry(format!("{conn} {par} > {}", label(n)))
                    .or_default() += 1;
            }
            let mut v: Vec<_> = hist.into_iter().collect();
            v.sort_by_key(|e| std::cmp::Reverse(e.1));
            for (k, c) in v.into_iter().take(15) {
                s.log(&format!("[js]   {c:6} {k}"));
            }
        }
        unroot
    });
    for r in unroot {
        rt.unroot(r);
    }
}

// ------------------------------------------------------------------ Fase 2: interação

fn find_focus_target(mut cur: NodeId) -> Option<NodeId> {
    with(|s| loop {
        if dom::is_focusable(&s.doc, cur) {
            return Some(cur);
        }
        cur = s.doc.parent(cur)?;
    })
}

fn position_caret_from_x(id: NodeId, x: f32) {
    with(|s| {
        let len = dom::editable_text(s, id).chars().count();
        let pos = if let Some((_, boxes)) = &s.boxes {
            if let Some(b) = boxes.get(&id) {
                let rel = (x + s.scroll.0 - b.x - 4.0).max(0.0);
                let approx = (rel / 8.0).round() as usize;
                approx.min(len)
            } else {
                len
            }
        } else {
            len
        };
        s.carets.insert(id, (pos, pos));
        s.doc.touch();
    });
}

fn media_controls_for_node(
    s: &State,
    id: NodeId,
    x: f32,
    y: f32,
) -> Option<(bool, rush_layout::MediaControlsLayout, f32, f32)> {
    let e = s.doc.element(id)?;
    let is_video = match &*e.tag {
        "video" => true,
        "audio" => false,
        _ => return None,
    };
    e.attr("controls")?;
    let (_, boxes) = s.boxes.as_ref()?;
    let b = boxes.get(&id)?;
    let px = if b.fixed { x } else { x + s.scroll.0 };
    let py = if b.fixed { y } else { y + s.scroll.1 };
    let rect = rush_gfx::Rect::new(b.x, b.y, b.w, b.h);
    Some((
        is_video,
        rush_layout::media_controls_layout(rect, is_video),
        px,
        py,
    ))
}

fn point_in_rect(r: rush_gfx::Rect, x: f32, y: f32, pad_y: f32) -> bool {
    x >= r.x && x <= r.right() && y >= r.y - pad_y && y <= r.bottom() + pad_y
}

fn is_media_track_hit(id: NodeId, x: f32, y: f32) -> bool {
    with(|s| {
        let Some((_, lay, px, py)) = media_controls_for_node(s, id, x, y) else {
            return false;
        };
        lay.track.w >= 8.0 && point_in_rect(lay.track, px, py, 6.0)
    })
}

fn scrub_media_from_x(id: NodeId, x: f32) {
    with(|s| {
        let Some((_, lay, px, _)) = media_controls_for_node(s, id, x, 0.0) else {
            return;
        };
        if lay.track.w < 1.0 {
            return;
        }
        let frac = ((px - lay.track.x) / lay.track.w).clamp(0.0, 1.0) as f64;
        let dur = s.media.get(&id).map_or(f64::NAN, |m| m.duration);
        if dur.is_finite() && dur > 0.0 {
            dom::media_seek_node(s, id, frac * dur);
        }
    });
}

fn handle_media_control_click(id: NodeId, x: f32, y: f32) -> bool {
    with(|s| {
        let Some((is_video, lay, px, py)) = media_controls_for_node(s, id, x, y) else {
            return false;
        };
        if point_in_rect(lay.play_btn, px, py, 4.0) {
            let paused = s.media.get(&id).map_or(true, |m| m.paused);
            if paused {
                dom::media_play_node(s, id);
            } else {
                dom::media_pause_node(s, id);
            }
            return true;
        }
        if point_in_rect(lay.mute_btn, px, py, 4.0) {
            dom::media_toggle_mute_node(s, id);
            return true;
        }
        if lay.track.w >= 8.0 && point_in_rect(lay.track, px, py, 6.0) {
            let frac = ((px - lay.track.x) / lay.track.w).clamp(0.0, 1.0) as f64;
            let dur = s.media.get(&id).map_or(f64::NAN, |m| m.duration);
            if dur.is_finite() && dur > 0.0 {
                dom::media_seek_node(s, id, frac * dur);
            }
            return true;
        }
        if is_video {
            let paused = s.media.get(&id).map_or(true, |m| m.paused);
            if paused {
                dom::media_play_node(s, id);
            } else {
                dom::media_pause_node(s, id);
            }
            return true;
        }
        false
    })
}

fn update_range_from_x(rt: &mut Runtime, id: NodeId, x: f32, fire_change: bool) {
    let changed = with(|s| {
        let Some((_, boxes)) = &s.boxes else {
            return None;
        };
        let b = boxes.get(&id)?;
        let e = s.doc.element(id)?;
        let num = |n: &str, d: f32| {
            e.attr(n)
                .and_then(|v| v.trim().parse::<f32>().ok())
                .unwrap_or(d)
        };
        let lo = num("min", 0.0);
        let hi = num("max", 100.0);
        let step = num("step", 1.0).max(0.0001);
        let px = if b.fixed { x } else { x + s.scroll.0 };
        let frac = if b.w > 1.0 {
            ((px - b.x) / b.w).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw = lo + frac * (hi - lo);
        let stepped = (lo + ((raw - lo) / step).round() * step).clamp(lo, hi);
        let formatted = if (stepped - stepped.round()).abs() < 1e-4 {
            format!("{}", stepped.round() as i64)
        } else {
            format!("{stepped:.4}")
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_string()
        };
        let old = e.attr("value").unwrap_or("").to_string();
        let diff = old != formatted;
        Some((formatted, diff))
    });
    if let Some((val, diff)) = changed {
        if diff {
            dom::set_attr(rt, id, "value", &val);
            dom::fire(rt, Target::Node(id), "input", true);
        }
        if fire_change {
            dom::fire(rt, Target::Node(id), "change", true);
        }
    }
}

fn toggle_check_or_radio(rt: &mut Runtime, id: NodeId) {
    let action = with(|s| {
        let e = s.doc.element(id)?;
        if !s.doc.is_tag(id, "input") || e.attr("disabled").is_some() {
            return None;
        }
        let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
        let checked = e.attr("checked").is_some();
        match ty.as_str() {
            "checkbox" => Some((false, !checked, Vec::new())),
            "radio" => {
                let name = e.attr("name").map(str::to_string);
                let others = match name {
                    Some(n) if !n.is_empty() => s
                        .doc
                        .descendants(NodeId::ROOT)
                        .filter(|&d| {
                            d != id
                                && s.doc.is_tag(d, "input")
                                && s.doc
                                    .element(d)
                                    .is_some_and(|el| el.attr("name") == Some(n.as_str()))
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                Some((true, true, others))
            }
            _ => None,
        }
    });
    if let Some((is_radio, next, others)) = action {
        if is_radio {
            for o in others {
                dom::remove_attr(rt, o, "checked");
            }
        }
        if next {
            dom::set_attr(rt, id, "checked", "");
        } else {
            dom::remove_attr(rt, id, "checked");
        }
        dom::fire(rt, Target::Node(id), "input", true);
        dom::fire(rt, Target::Node(id), "change", true);
    }
}

fn activate_target(rt: &mut Runtime, mut target: NodeId) {
    // Verifica se o clique caiu em um <label> (ou dentro dele).
    let label_target = with(|s| {
        let mut cur = Some(target);
        while let Some(c) = cur {
            if s.doc.is_tag(c, "label") {
                if let Some(for_id) = s.doc.element(c).and_then(|e| e.attr("for")) {
                    if !for_id.is_empty() {
                        return s
                            .doc
                            .descendants(NodeId::ROOT)
                            .find(|&d| s.doc.element(d).and_then(|e| e.id()) == Some(for_id));
                    }
                }
                return s.doc.descendants(c).find(|&d| {
                    matches!(
                        s.doc.tag(d),
                        Some("input" | "textarea" | "select" | "button")
                    )
                });
            }
            cur = s.doc.parent(c);
        }
        None
    });
    if let Some(lt) = label_target {
        if lt != target {
            dom::set_focus_node(rt, Some(lt), false);
            target = lt;
        }
    }

    let kind = with(|s| {
        let mut cur = Some(target);
        while let Some(c) = cur {
            if let Some(e) = s.doc.element(c) {
                match &*e.tag {
                    "input" => {
                        let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
                        return Some((c, ty));
                    }
                    "button" => {
                        let ty = e.attr("type").unwrap_or("submit").to_ascii_lowercase();
                        return Some((c, format!("button:{ty}")));
                    }
                    "select" => return Some((c, "select".into())),
                    _ => {}
                }
            }
            cur = s.doc.parent(c);
        }
        None
    });

    let Some((ctl, kind)) = kind else {
        return;
    };
    match kind.as_str() {
        "checkbox" | "radio" => toggle_check_or_radio(rt, ctl),
        "select" => cycle_select(rt, ctl, 1),
        "submit" | "button:submit" => {
            if let Some(form_id) = find_form_ancestor(ctl) {
                dom::submit_form(rt, form_id, Some(ctl), true);
            }
        }
        "reset" | "button:reset" => {
            if let Some(form_id) = find_form_ancestor(ctl) {
                dom::fire(rt, Target::Node(form_id), "reset", true);
            }
        }
        "file" => with(|s| s.queue_file_pick(ctl)),
        _ => {}
    }
}

fn find_form_ancestor(id: NodeId) -> Option<NodeId> {
    with(|s| {
        if let Some(fid) = s.doc.element(id).and_then(|e| e.attr("form")) {
            if !fid.is_empty() {
                if let Some(f) = s.doc.descendants(NodeId::ROOT).find(|&d| {
                    s.doc.is_tag(d, "form") && s.doc.element(d).and_then(|e| e.id()) == Some(fid)
                }) {
                    return Some(f);
                }
            }
        }
        let mut cur = s.doc.parent(id);
        while let Some(c) = cur {
            if s.doc.is_tag(c, "form") {
                return Some(c);
            }
            cur = s.doc.parent(c);
        }
        None
    })
}

fn cycle_select(rt: &mut Runtime, select_id: NodeId, delta: isize) {
    let next_opt = with(|s| {
        let opts: Vec<NodeId> = s
            .doc
            .descendants(select_id)
            .filter(|&d| s.doc.is_tag(d, "option"))
            .collect();
        if opts.is_empty() {
            return None;
        }
        let cur = opts
            .iter()
            .position(|&o| {
                s.doc
                    .element(o)
                    .is_some_and(|e| e.attr("selected").is_some())
            })
            .unwrap_or(0);
        let next = (cur as isize + delta).rem_euclid(opts.len() as isize) as usize;
        Some((opts, next))
    });
    if let Some((opts, next)) = next_opt {
        for (i, o) in opts.into_iter().enumerate() {
            if i == next {
                dom::set_attr(rt, o, "selected", "");
            } else {
                dom::remove_attr(rt, o, "selected");
            }
        }
        dom::fire(rt, Target::Node(select_id), "input", true);
        dom::fire(rt, Target::Node(select_id), "change", true);
    }
}

fn cycle_tab_focus(rt: &mut Runtime, reverse: bool) {
    cycle_tab_focus_from(rt, reverse, TabFrom::Key);
}

/// De onde vem o `Tab`: da tecla nesta página, da página de fora (o quadro
/// ganhou a vez) ou de um quadro daqui que chegou à ponta.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum TabFrom {
    Key,
    Outside,
    Frame,
}

pub(crate) fn cycle_tab_focus_from(rt: &mut Runtime, reverse: bool, from: TabFrom) {
    let mut ends = false;
    let next = with(|s| {
        let mut list: Vec<(i32, usize, NodeId)> = Vec::new();
        for (order, d) in s.doc.descendants(NodeId::ROOT).enumerate() {
            let frame = s.frames.holds(d).then_some(0);
            if let Some(ti) = dom::is_tabbable(&s.doc, d).or(frame) {
                list.push((ti, order, d));
            }
        }
        if list.is_empty() {
            ends = true;
            return None;
        }
        list.sort_by_key(|&(ti, order, _)| (if ti == 0 { i32::MAX } else { ti }, order));
        let cur_idx = s
            .focused
            .and_then(|f| list.iter().position(|&(_, _, d)| d == f));
        let idx = match cur_idx {
            Some(i) => {
                ends = if reverse { i == 0 } else { i + 1 == list.len() };
                if reverse {
                    (i + list.len() - 1) % list.len()
                } else {
                    (i + 1) % list.len()
                }
            }
            None => {
                if reverse {
                    list.len() - 1
                } else {
                    0
                }
            }
        };
        Some(list[idx].2)
    });
    if ends && frames::tab_out(rt, reverse) {
        return;
    }
    if ends && from == TabFrom::Frame {
        // Deu a volta: ninguém em foco (quadros vazios não ficam passando a
        // vez um ao outro).
        dom::set_focus_node(rt, None, false);
        return;
    }
    if let Some(n) = next {
        with(|s| frames::entering(s, reverse));
        dom::set_focus_node(rt, Some(n), true);
    }
}

fn handle_default_key(
    rt: &mut Runtime,
    target: NodeId,
    key: &str,
    text: &str,
    mods: Modifiers,
) -> bool {
    if key == "Tab" && !mods.ctrl && !mods.alt && !mods.meta {
        cycle_tab_focus(rt, mods.shift);
        return true;
    }

    let info = with(|s| {
        let e = s.doc.element(target)?;
        if e.attr("disabled").is_some() {
            return None;
        }
        let ro = e.attr("readonly").is_some();
        let tag = e.tag.to_string();
        let ty = if tag == "input" {
            e.attr("type").unwrap_or("text").to_ascii_lowercase()
        } else {
            String::new()
        };
        let ce = dom::is_contenteditable(&s.doc, target);
        Some((tag, ty, ro, ce))
    });
    let Some((tag, ty, readonly, contenteditable)) = info else {
        return false;
    };

    if tag == "input" && (ty == "checkbox" || ty == "radio") {
        if key == " " {
            toggle_check_or_radio(rt, target);
            return true;
        }
        return false;
    }

    if tag == "input" && ty == "range" {
        let delta = match key {
            "ArrowLeft" | "ArrowDown" => Some(-1.0f32),
            "ArrowRight" | "ArrowUp" => Some(1.0f32),
            "Home" => Some(-1e9),
            "End" => Some(1e9),
            _ => None,
        };
        if let Some(dir) = delta {
            let next_val = with(|s| {
                let e = s.doc.element(target)?;
                let num = |n: &str, d: f32| {
                    e.attr(n)
                        .and_then(|v| v.trim().parse::<f32>().ok())
                        .unwrap_or(d)
                };
                let lo = num("min", 0.0);
                let hi = num("max", 100.0);
                let step = num("step", 1.0).max(0.0001);
                let cur = num("value", (lo + hi) / 2.0);
                let next = if dir < -1e6 {
                    lo
                } else if dir > 1e6 {
                    hi
                } else {
                    (cur + dir * step).clamp(lo, hi)
                };
                Some(if (next - next.round()).abs() < 1e-4 {
                    format!("{}", next.round() as i64)
                } else {
                    format!("{next:.4}")
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_string()
                })
            });
            if let Some(v) = next_val {
                dom::set_attr(rt, target, "value", &v);
                dom::fire(rt, Target::Node(target), "input", true);
                dom::fire(rt, Target::Node(target), "change", true);
            }
            return true;
        }
        return false;
    }

    if tag == "select" {
        match key {
            "ArrowDown" | "ArrowRight" => {
                cycle_select(rt, target, 1);
                return true;
            }
            "ArrowUp" | "ArrowLeft" => {
                cycle_select(rt, target, -1);
                return true;
            }
            _ => return false,
        }
    }

    if tag == "button" || (tag == "input" && matches!(ty.as_str(), "submit" | "button" | "reset")) {
        if key == "Enter" || key == " " {
            activate_target(rt, target);
            return true;
        }
        return false;
    }

    let is_text =
        tag == "textarea" || (tag == "input" && dom::is_text_input_type(&ty)) || contenteditable;
    if !is_text {
        return false;
    }

    let ctrl = mods.ctrl || mods.meta;
    if ctrl {
        if key.eq_ignore_ascii_case("a") {
            with(|s| {
                let len = dom::editable_text(s, target).chars().count();
                s.carets.insert(target, (0, len));
                s.doc.touch();
            });
            return true;
        }
        if key.eq_ignore_ascii_case("c") || key.eq_ignore_ascii_case("x") {
            let cut = key.eq_ignore_ascii_case("x") && !readonly;
            if ty != "password" {
                let copied = with(|s| {
                    let val = dom::editable_text(s, target);
                    let len = val.chars().count();
                    let (a, b) = s.carets.get(&target).copied().unwrap_or((len, len));
                    let (lo, hi) = (a.min(b).min(len), a.max(b).min(len));
                    if lo == hi {
                        return None;
                    }
                    let slice: String = val.chars().skip(lo).take(hi - lo).collect();
                    s.clipboard_out = Some(slice);
                    if cut {
                        let mut new_val = String::new();
                        new_val.extend(val.chars().take(lo));
                        new_val.extend(val.chars().skip(hi));
                        s.carets.insert(target, (lo, lo));
                        s.dirty_value = Some(target);
                        Some(new_val)
                    } else {
                        None
                    }
                });
                if let Some(new_val) = copied {
                    dom::set_editable_text(rt, target, &new_val);
                    dom::fire(rt, Target::Node(target), "input", true);
                }
            }
            return true;
        }
        return false;
    }

    match key {
        "ArrowLeft" => {
            with(|s| {
                let len = dom::editable_text(s, target).chars().count();
                let (a, c) = s.carets.get(&target).copied().unwrap_or((len, len));
                let nc = if !mods.shift && a != c {
                    a.min(c)
                } else {
                    c.saturating_sub(1)
                };
                let na = if mods.shift { a } else { nc };
                s.carets.insert(target, (na, nc));
                s.doc.touch();
            });
            true
        }
        "ArrowRight" => {
            with(|s| {
                let len = dom::editable_text(s, target).chars().count();
                let (a, c) = s.carets.get(&target).copied().unwrap_or((len, len));
                let nc = if !mods.shift && a != c {
                    a.max(c).min(len)
                } else {
                    (c + 1).min(len)
                };
                let na = if mods.shift { a } else { nc };
                s.carets.insert(target, (na, nc));
                s.doc.touch();
            });
            true
        }
        "Home" => {
            with(|s| {
                let len = dom::editable_text(s, target).chars().count();
                let (a, _) = s.carets.get(&target).copied().unwrap_or((len, len));
                let na = if mods.shift { a } else { 0 };
                s.carets.insert(target, (na, 0));
                s.doc.touch();
            });
            true
        }
        "End" => {
            with(|s| {
                let len = dom::editable_text(s, target).chars().count();
                let (a, _) = s.carets.get(&target).copied().unwrap_or((len, len));
                let na = if mods.shift { a } else { len };
                s.carets.insert(target, (na, len));
                s.doc.touch();
            });
            true
        }
        "Backspace" => {
            if !readonly {
                let next = with(|s| {
                    let val = dom::editable_text(s, target);
                    let len = val.chars().count();
                    let (a, c) = s.carets.get(&target).copied().unwrap_or((len, len));
                    let (lo, hi) = (a.min(c).min(len), a.max(c).min(len));
                    let (del_lo, del_hi) = if lo != hi {
                        (lo, hi)
                    } else if lo > 0 {
                        (lo - 1, lo)
                    } else {
                        return None;
                    };
                    let mut out = String::new();
                    out.extend(val.chars().take(del_lo));
                    out.extend(val.chars().skip(del_hi));
                    s.carets.insert(target, (del_lo, del_lo));
                    s.dirty_value = Some(target);
                    Some(out)
                });
                if let Some(v) = next {
                    dom::set_editable_text(rt, target, &v);
                    dom::fire(rt, Target::Node(target), "input", true);
                }
            }
            true
        }
        "Delete" => {
            if !readonly {
                let next = with(|s| {
                    let val = dom::editable_text(s, target);
                    let len = val.chars().count();
                    let (a, c) = s.carets.get(&target).copied().unwrap_or((len, len));
                    let (lo, hi) = (a.min(c).min(len), a.max(c).min(len));
                    let (del_lo, del_hi) = if lo != hi {
                        (lo, hi)
                    } else if hi < len {
                        (hi, hi + 1)
                    } else {
                        return None;
                    };
                    let mut out = String::new();
                    out.extend(val.chars().take(del_lo));
                    out.extend(val.chars().skip(del_hi));
                    s.carets.insert(target, (del_lo, del_lo));
                    s.dirty_value = Some(target);
                    Some(out)
                });
                if let Some(v) = next {
                    dom::set_editable_text(rt, target, &v);
                    dom::fire(rt, Target::Node(target), "input", true);
                }
            }
            true
        }
        "Enter" => {
            if tag == "textarea" || contenteditable {
                if !readonly {
                    insert_text_into(rt, target, "\n");
                }
            } else if tag == "input" {
                let dirty = with(|s| {
                    if s.dirty_value == Some(target) {
                        s.dirty_value = None;
                        true
                    } else {
                        false
                    }
                });
                if dirty {
                    dom::fire(rt, Target::Node(target), "change", true);
                }
                if let Some(form_id) = find_form_ancestor(target) {
                    dom::submit_form(rt, form_id, None, true);
                }
            }
            true
        }
        _ => {
            let txt = if !text.is_empty() {
                text
            } else if key.chars().count() == 1 && !key.chars().next().is_some_and(char::is_control)
            {
                key
            } else {
                ""
            };
            if !txt.is_empty() && !mods.alt && !readonly {
                insert_text_into(rt, target, txt);
                return true;
            }
            false
        }
    }
}

fn insert_text_into(rt: &mut Runtime, target: NodeId, text: &str) {
    let next = with(|s| {
        let e = s.doc.element(target)?;
        if e.attr("disabled").is_some() || e.attr("readonly").is_some() {
            return None;
        }
        if !dom::is_editable_or_select(&s.doc, target) || s.doc.is_tag(target, "select") {
            return None;
        }
        let val = dom::editable_text(s, target);
        let len = val.chars().count();
        let (a, c) = s.carets.get(&target).copied().unwrap_or((len, len));
        let (lo, hi) = (a.min(c).min(len), a.max(c).min(len));
        let mut out = String::new();
        out.extend(val.chars().take(lo));
        out.push_str(text);
        out.extend(val.chars().skip(hi));
        let new_pos = lo + text.chars().count();
        s.carets.insert(target, (new_pos, new_pos));
        s.dirty_value = Some(target);
        Some(out)
    });
    if let Some(v) = next {
        dom::set_editable_text(rt, target, &v);
        dom::fire(rt, Target::Node(target), "input", true);
    }
}
