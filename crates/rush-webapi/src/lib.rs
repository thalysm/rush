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

mod anim_text;
mod anims;
mod autofill;
mod autofocus;
mod backlog;
mod canvas;
mod cng;
mod compose;
mod computed;
mod crypto;
mod csp;
mod ctxmenu;
pub mod debugger;
mod devtools;
mod dialogs;
mod dom;
mod drag;
mod edit;
mod embedder;
mod eme;
mod fields;
mod flate;
mod fontset;
pub mod frames;
mod geom;
mod icu;
pub mod idna;
mod imgs;
mod importmap;
mod intersect;
mod keyfmt;
mod media_ui;
mod mo;
mod modules;
mod motion;
mod mse;
mod net;
mod nodes;
mod pip;
mod platform;
mod play;
mod pointer;
mod ranges;
mod rendered;
mod resolved;
mod restore;
mod scripts;
mod select;
mod sheets;
mod spell;
mod state;
mod style_decl;
pub mod subtle;
mod tracks;
mod typed;
pub mod url;
mod wasm;
mod webgl;
mod webvtt;
mod wheel;
mod window;
mod worker;
mod wrap;
mod write;

use std::sync::Arc;
use std::time::Duration;

use rush_dom::{NodeData, NodeId};
use rush_engine::{LayoutTree, Page, ResourceLoader, TextMeasurer};
use rush_js::embed as E;
use rush_js::{ConsoleLevel, JsError, Runtime, Value};
use rush_style::{Position, StyleContext};

pub use autofill::{Polled, Visible};
pub use ctxmenu::EditCmd;
pub use dialogs::DialogPort;
pub use dom::is_contenteditable;
pub use drag::{DragContent, DragItem, DragPicture, DragReply, DragStart};
pub use fields::PickerAsk;
pub use fontset::FontWork;
pub use icu::{set_local_zone, system_zone_name};
pub use platform::{Inbox, PlatformPort, PlatformReply};
pub use rush_ipc::{DialogKind, PVal, PermissionKind, PermissionState};
/// Contadores de desempenho do motor JS (parser, compilador, coletor).
pub use rush_js::breathe;
pub use rush_js::perf as js_perf;
pub use rush_js::{build_code, set_stack_budget, store_key};

/// Nomes das propriedades CSS conhecidas (autocompletar das ferramentas).
pub fn css_properties() -> &'static [&'static str] {
    rush_css::property_names()
}
pub use sheets::SheetTexts;
pub use state::{
    BoxRect, DomMutation, HistoryOp, LogFn, MediaCmd, MseSample, MseTrack, NavRequest,
    PickedFileData, Stats, WindowOp,
};

pub use wheel::WheelListening;

use state::{with, Purpose, State, Target, Task};

/// Intervalo entre quadros de animação (120 Hz), em ms.
pub const FRAME_MS: f64 = 1000.0 / 120.0;

/// O prelúdio completo e o bytecode dele e dos embutidos em JS do motor,
/// feitos na compilação (`build.rs`): a página não os analisa ao nascer.
const PRELUDE: &str = include_str!(concat!(env!("OUT_DIR"), "/prelude.js"));
const PRELUDE_CODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/prelude.rbc"));
const EXTRAS_CODE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/extras.rbc"));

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
    /// Medidas de texto do motor: as leituras de geometria (`offsetWidth`,
    /// `getBoundingClientRect`) saem iguais ao que vai para a tela.
    pub measurer: Option<std::rc::Rc<dyn TextMeasurer>>,
    /// O embutidor busca as imagens do documento e avisa em
    /// [`WebRuntime::images_settled`] e [`WebRuntime::images_wanted`]. Sem
    /// isto, os `load` e `error` dos `<img>` saem de pedidos feitos aqui.
    pub page_images: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            viewport: (1280.0, 800.0),
            dark: rush_css::prefers_dark(),
            local_storage: Vec::new(),
            cookies: Vec::new(),
            log: None,
            platform: None,
            service_worker: false,
            frame: None,
            measurer: None,
            page_images: false,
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
    /// Pixels dos canvas, na árvore ou não.
    pub canvas: usize,
    /// Contagens do heap JS: objetos, strings, ambientes, formas.
    pub js_counts: (usize, usize, usize, usize),
}

/// Botões do mouse (`MouseEvent.button`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    /// Laterais: voltar e avançar.
    Back,
    Forward,
}

impl Button {
    /// `MouseEvent.button`.
    fn number(self) -> u8 {
        match self {
            Button::Left => 0,
            Button::Middle => 1,
            Button::Right => 2,
            Button::Back => 3,
            Button::Forward => 4,
        }
    }
}

/// Teclas modificadoras.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Modifiers {
    /// Um bit por tecla, como os ganchos do prelúdio esperam.
    pub(crate) fn bits(self) -> u8 {
        self.ctrl as u8 | (self.shift as u8) << 1 | (self.alt as u8) << 2 | (self.meta as u8) << 3
    }
}

/// JS de uma página.
pub struct WebRuntime {
    rt: Runtime,
    state: Option<Box<State>>,
}

/// Ambiente JS pronto antes do documento: protótipos e prelúdio já rodaram,
/// e falta a página ([`WarmRuntime::adopt`]). Quem abre uma página prepara
/// isto enquanto o HTML e o CSS são lidos noutra thread.
pub struct WarmRuntime(WebRuntime);

/// O código pronto dos scripts, pedido a quem carrega a página.
struct StoredCode(Arc<dyn ResourceLoader>);

impl rush_js::CodeStore for StoredCode {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.0.compiled(key)
    }

    fn missing(&self, key: &str, src: &str) {
        self.0.compile_later(key, src)
    }
}

impl WarmRuntime {
    /// `url` é o endereço final do documento que vem aí.
    pub fn new(url: &str, loader: Arc<dyn ResourceLoader>, opts: Options) -> WarmRuntime {
        Self::with_worker(url, loader, opts, None)
    }

    /// O endereço com que o ambiente foi criado.
    pub fn url(&self) -> String {
        self.0.st().url.href()
    }

    /// Caixa de entrada da porta de plataforma deste documento.
    pub fn platform_inbox(&self) -> Arc<Inbox> {
        self.0.platform_inbox()
    }

    /// Tamanho da janela, se mudou desde que o ambiente foi criado.
    pub fn set_viewport(&mut self, w: f32, h: f32) {
        self.0.st_mut().viewport = (w, h);
    }

    /// `localStorage` que chegou depois de o ambiente ser criado.
    pub fn set_local_storage(&mut self, entries: Vec<(String, String)>) {
        self.0.st_mut().local_storage = entries;
    }

    /// `side`: o runtime é o escopo global de um Web Worker (worker.rs).
    fn with_worker(
        url: &str,
        loader: Arc<dyn ResourceLoader>,
        opts: Options,
        side: Option<worker::Side>,
    ) -> WarmRuntime {
        let url = url::Url::parse(url)
            .unwrap_or_else(|| url::Url::parse("about:blank").expect("about:blank"));
        // As páginas do Rush e as sem endereço não têm onde guardar.
        let code: Option<std::rc::Rc<dyn rush_js::CodeStore>> = match url.scheme.as_str() {
            "http" | "https" => Some(std::rc::Rc::new(StoredCode(loader.clone()))),
            _ => None,
        };
        let mut s = State::new(url, loader);
        s.viewport = opts.viewport;
        s.dark = opts.dark;
        s.local_storage = opts.local_storage;
        s.cookies = opts.cookies;
        s.log = opts.log;
        s.measurer = opts.measurer;
        s.imgs.embedder = opts.page_images;
        s.platform.port = opts.platform;
        s.platform.service_worker = opts.service_worker;
        s.worker_side = side;
        s.frames = frames::FrameState::new(opts.frame);
        icu::install();
        let mut rt = Runtime::new();
        // O mesmo de `navigator.language`.
        rt.set_default_locale("pt-BR");
        rt.set_code_store(code);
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
        // Com o documento vazio: nada aqui depende do conteúdo da página.
        state::install(w.state.take().expect("WebRuntime: estado ausente"));
        w.rt.host_scope(setup);
        // Antes de qualquer script da página (ver devtools.rs).
        w.rt.host_scope(devtools::install);
        w.state = Some(state::uninstall());
        WarmRuntime(w)
    }

    /// Entrega o documento ao ambiente e procura os scripts dele. Nenhum
    /// roda aqui: o primeiro [`WebRuntime::run_tasks`] começa.
    pub fn adopt(self, page: &mut Page) -> WebRuntime {
        let mut w = self.0;
        page.doc.scripted = true;
        rush_css::set_scripting(true);
        let base = page.sheets.len();
        let blocked = std::mem::take(&mut page.blocked);
        let page_encoding = page.encoding;
        let s = w.st_mut();
        s.denied = blocked;
        debug_assert_eq!(s.doc.len(), 1, "o prelúdio criou nós no documento vazio");
        s.nodes.forget_document();
        s.sync_styles = None;
        s.boxes = None;
        w.enter(page);
        with(|s| {
            s.net.encoding = page_encoding;
            sheets::init(s, base);
            scripts::discover(s);
            s.parser_script_count = s.scripts.len();
            //Elementos já presentes no HTML não passam pelo `on_connected`
            //do wrapper: sem isto um `<video src>` da primeira tela nunca
            //chega ao motor de mídia.
            let nodes = s.doc.deep_nodes();
            imgs::discover(s, &nodes);
            anims::discover(s, &nodes);
            for &n in &nodes {
                if s.doc.is_tag(n, "track") {
                    tracks::track_changed(s, n);
                }
            }
            let media: Vec<_> = nodes
                .into_iter()
                .filter(|&n| tracks::is_media(s, n) && !dom::resolve_media_src(s, n).is_empty())
                .collect();
            for n in media {
                dom::media_source_changed(s, n);
            }
            frames::discover(s);
            autofocus::discover(s);
        });
        w.rt.host_scope(sheets::init_shadows);
        w.exit(page);
        w
    }
}

impl WebRuntime {
    /// Prepara o JS da página (protótipos, prelúdio, scripts encontrados).
    /// Nenhum script roda aqui: o primeiro [`WebRuntime::run_tasks`] começa.
    pub fn new(page: &mut Page, loader: Arc<dyn ResourceLoader>, opts: Options) -> WebRuntime {
        WarmRuntime::new(&page.url, loader, opts).adopt(page)
    }

    /// Aproveita os estilos que a carga da página já calculou.
    pub fn seed_styles(&mut self, page: &mut Page, seed: rush_engine::live::StyleSeed) {
        self.enter(page);
        with(|s| geom::seed_styles(s, seed));
        self.exit(page);
    }

    fn enter(&mut self, page: &mut Page) {
        rush_style::validity::set_checks(fields::CHECKS);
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
        if s.policy.pending() && !s.tasks.iter().any(|t| matches!(t, Task::Violations)) {
            s.tasks.push_back(Task::Violations);
        }
        edit::publish(&mut s);
        typed::refresh(&mut s);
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
            s.doc.deep_nodes()
        } else {
            Vec::new()
        };
        // O que os scripts mudaram por dentro (`contentDocument`).
        if s.iframe_scanned != mark && !s.iframe_docs.is_empty() {
            let mut docs = std::mem::take(&mut s.iframe_docs);
            docs.retain(|n, (root, seen)| {
                if !s.doc.is_connected(*n) {
                    return false;
                }
                let html = rush_html::serialize_children(&s.doc, *root);
                let now = window::frame_digest(&html);
                if std::mem::replace(seen, now) != now {
                    iframes.push((*n, html));
                }
                true
            });
            s.iframe_docs = docs;
        }
        s.iframe_scanned = mark;
        frames::sync(&mut s, page);
        iframes.retain(|(n, _)| !s.frames.remote(*n));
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
                let sub = Page::from_srcdoc(&base, &html, &*s.loader);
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
        let moved = page.settle_pictures(s.viewport.0, s.viewport.1);
        if imgs::flushes(&s, &moved) {
            with_page(&mut s, page, |s| imgs::flush(s, &moved));
        }
        for node in moved {
            let name = "srcset".to_string();
            s.record_mutation(DomMutation::Attr { node, name });
        }
        if let Some(t) = page.doc.title() {
            if t != page.title {
                page.title = t;
            }
        }
        self.state = Some(s);
    }

    /// O que os scripts mudaram nas folhas (ver [`SheetTexts`]).
    pub fn sheet_texts(&mut self, page: &mut Page) -> SheetTexts {
        self.inside(page, |_| with(|s| sheets::texts(s)))
    }

    /// Roda `f` com o documento da página emprestado ao JS.
    fn inside<R>(&mut self, page: &mut Page, f: impl FnOnce(&mut Runtime) -> R) -> R {
        self.enter(page);
        let r = self.rt.host_scope(f);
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

    /// Para o relógio da página: daqui em diante ele só anda por
    /// [`WebRuntime::advance_clock`]. É como os testes não dependem da carga
    /// da máquina.
    pub fn hold_clock(&mut self) {
        let s = self.st_mut();
        s.held_ms = Some(s.now() - s.skew_ms);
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
        let t0 = std::time::Instant::now();
        self.run_tasks_while(page, || t0.elapsed() <= budget)
    }

    /// Como [`WebRuntime::run_tasks`], perguntando a `more` depois de cada
    /// tarefa se dá para rodar outra.
    pub fn run_tasks_while(&mut self, page: &mut Page, more: impl Fn() -> bool) -> usize {
        // O que chegar durante um script daqui para baixo ainda não está na
        // fila: ela só responde pelo que veio antes desta hora.
        let seen = self.st().now();
        self.poll_network();
        self.inside(page, |rt| {
            crate::worker::poll(rt);
            crate::platform::poll(rt);
            let mut n = 0;
            if with(|s| std::mem::take(&mut s.fonts.news)) {
                dom::call_hook(rt, "fontsChanged", &[]);
            }
            if with(|s| std::mem::take(&mut s.after_layout_pending)) {
                dom::call_hook(rt, "afterLayout", &[]);
            }
            with(anims::alone);
            if with(|s| std::mem::take(&mut s.moved_pending) && s.geo_watch) {
                dom::call_hook(rt, "boxesMoved", &[]);
            }
            let timed = with(|s| {
                let fresh = s.loader.take_timings();
                s.timings.extend(fresh);
                !s.timings.is_empty()
            });
            if timed {
                dom::call_hook(rt, "resourceTimings", &[]);
            }
            scripts::pump(rt);
            checkpoint(rt);
            with(|s| s.served.count(s.tasks.len(), seen));
            while let Some(task) = with(|s| s.tasks.pop_front()) {
                run_task(rt, task);
                checkpoint(rt);
                scripts::pump(rt);
                with(|s| s.served.ran());
                n += 1;
                if !more() {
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

    /// Roda os timers vencidos (cada um como tarefa). Devolve quantos. Com
    /// tarefas na fila, só os que venceram antes de elas chegarem.
    pub fn run_timers(&mut self, page: &mut Page) -> usize {
        let now = self.st().now();
        let fades = self.st().media_ui.wake(now).is_some_and(|t| t <= now);
        let cues = tracks::wake(self.st(), now).is_some_and(|t| t <= now);
        if self.st().timers.heap.is_empty() && !fades && !cues {
            return 0;
        }
        self.poll_network();
        self.inside(page, |rt| {
            with(media_ui::tick);
            with(tracks::tick);
            let now_us = with(|s| {
                let until = match s.tasks.is_empty() {
                    true => s.now(),
                    false => s.served.until(),
                };
                (until * 1000.0) as u64
            });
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
        anims::alone(self.st_mut());
        let s = self.st();
        let now = s.now();
        let moves = s.motion.wake(now).is_some_and(|t| t <= now);
        if s.raf.is_empty() && s.idle.is_empty() && !moves {
            return;
        }
        if now - s.last_frame < s.frame_ms - 0.5 {
            return;
        }
        self.st_mut().last_frame = now;
        self.inside(page, |rt| {
            if moves {
                motion::step(rt);
                checkpoint(rt);
            }
            let cbs = with(|s| {
                s.stats.frames += 1;
                std::mem::take(&mut s.raf)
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
        let s = self.st();
        !s.raf.is_empty() || !s.idle.is_empty() || s.motion.gliding()
    }

    /// Quando há trabalho (relógio da página, ms): já (`now`) se há
    /// tarefas ou quadros pedidos; senão o próximo timer.
    pub fn next_wake_time(&self) -> Option<f64> {
        let s = self.st();
        let now = s.now();
        if !s.tasks.is_empty()
            || !s.box_scrolled.is_empty()
            || s.after_layout_pending
            || s.fonts.news
            || s.platform.has_work()
        {
            return Some(now);
        }
        let mut t: Option<f64> = s
            .timers
            .heap
            .iter()
            .filter(|k| s.timers.map.contains_key(&k.0 .2))
            .map(|k| k.0 .0 as f64 / 1000.0)
            .reduce(f64::min);
        let frame = now.max(s.last_frame + s.frame_ms - 0.5);
        if !s.raf.is_empty() || !s.idle.is_empty() {
            t = Some(t.map_or(frame, |x| x.min(frame)));
        }
        if let Some(due) = s.anims.alone_due() {
            t = Some(t.map_or(due, |x| x.min(due)));
        }
        if let Some(m) = s.motion.wake(frame) {
            t = Some(t.map_or(m, |x| x.min(m)));
        }
        if let Some(m) = s.media_ui.wake(frame) {
            t = Some(t.map_or(m, |x| x.min(m)));
        }
        if let Some(m) = tracks::wake(s, frame) {
            t = Some(t.map_or(m, |x| x.min(m)));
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

    /// O embutidor mudou uma folha de `Page::sheets` (a do usuário): os
    /// estilos e a geometria guardados não valem mais.
    pub fn sheets_touched(&mut self) {
        self.st_mut().sheets_gen += 1;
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
        doc_size: (f32, f32),
        boxes: rush_dom::NodeMap<BoxRect>,
        scrolls: &[rush_layout::ScrollBox],
    ) {
        let epoch = page.doc.epoch();
        let s = self.st_mut();
        s.boxes = Some((epoch, boxes));
        s.boxes_own = false;
        geom::boxes_arrived(s, &page.doc);
        s.anim_boxes = false;
        geom::set_box_scrolls(s, scrolls);
        s.sync_layout_sheets_gen = s.sheets_gen;
        s.extents_old = false;
        s.after_layout_pending = true;
        (s.doc_width, s.doc_height) = doc_size;
        s.canvas_dirty = false;
        s.rendered_epoch = epoch;
        s.rendered_sheets_gen = s.sheets_gen;
    }

    /// Os elementos presos na rolagem do layout dado a [`WebRuntime::set_boxes`].
    pub fn set_stuck(&mut self, stuck: rush_layout::sticky::Stuck) {
        self.st_mut().stuck = std::cell::RefCell::new(stuck.into());
    }

    /// A árvore que está na tela, para saber onde cai o cursor de quem edita.
    pub fn set_texts(&mut self, page: &Page, tree: &LayoutTree) {
        let s = self.st_mut();
        s.spills = tree.spills.iter().copied().collect();
        s.grids = tree.grids.clone();
        edit::note_tree(s, page.doc.epoch(), tree);
    }

    /// Chegaram fontes ou imagens: o layout síncrono guardado não vale mais.
    pub fn layout_inputs_changed(&mut self) {
        geom::forget_layout(self.st_mut());
    }

    /// Como [`WebRuntime::layout_inputs_changed`], quando o que mudou foi a
    /// chegada das imagens `keys`.
    pub fn images_arrived(&mut self, page: &Page, keys: &std::collections::HashSet<String>) {
        geom::images_arrived(self.st_mut(), &page.doc, keys);
    }

    /// O embutidor começou a buscar as fontes `keys`
    /// ([`rush_engine::FontRequest::key`]).
    pub fn fonts_loading(&mut self, keys: impl IntoIterator<Item = String>) {
        self.st_mut().fonts.loading(keys);
    }

    /// Terminou a busca de fontes: a chave de cada uma e se ela serviu.
    pub fn fonts_settled(&mut self, list: impl IntoIterator<Item = (String, bool)>) {
        self.st_mut().fonts.settled(list);
    }

    /// O que os scripts pediram a `document.fonts` desde a última pergunta.
    pub fn take_font_work(&mut self, page: &mut Page) -> FontWork {
        let f = &mut self.st_mut().fonts;
        let work = f.take_work();
        if work.changed {
            page.script_faces = f.script_faces();
        }
        work
    }

    /// O embutidor terminou de buscar estas imagens: a chave e o tamanho
    /// natural (`None`: falhou). Saem o `load` e o `error` dos `<img>`.
    pub fn images_settled(&mut self, page: &mut Page, got: &[(String, Option<(f32, f32)>)]) {
        with_page(self.st_mut(), page, |s| imgs::settled(s, got));
    }

    /// O embutidor pediu as imagens que o layout usa; `requested` são todas
    /// as chaves já pedidas. As que ficaram de fora (`display: none`) são
    /// buscadas aqui, só para os eventos.
    pub fn images_wanted(
        &mut self,
        page: &mut Page,
        requested: &std::collections::HashSet<String>,
    ) {
        with_page(self.st_mut(), page, |s| imgs::wanted(s, requested));
    }

    /// Imagens que falharam e que a página pôs de novo: o embutidor deve
    /// pedi-las outra vez.
    pub fn images_again(&mut self) -> Vec<String> {
        imgs::take_again(self.st_mut())
    }

    /// Põe em dia a cópia que a página tem das animações do motor (`now`: a
    /// linha do tempo dele). Antes de rodar scripts.
    pub fn sync_tracks(&mut self, live: &mut rush_engine::live::Live, now: f64) {
        anims::sync(self.st_mut(), live, now);
    }

    /// Leva ao motor o que o script fez com as animações. Depois de rodar.
    /// `true`: algo mudou.
    pub fn give_tracks(&mut self, live: &mut rush_engine::live::Live, now: f64) -> bool {
        anims::give(self.st_mut(), live, now)
    }

    /// O embutidor soltou o motor (aba escondida): as animações seguem pelo
    /// relógio da página até o próximo [`WebRuntime::sync_tracks`].
    pub fn engine_gone(&mut self) {
        anims::engine_gone(self.st_mut());
    }

    /// Há alguma animação em curso?
    pub fn has_tracks(&self) -> bool {
        !self.st().anims.tracks.is_empty()
    }

    /// As animações e transições do CSS em curso, para os eventos.
    pub fn anim_effects(&self) -> Vec<rush_engine::live::Effect> {
        anims::effects(self.st())
    }

    /// Quando a página tem de rodar por causa das animações que segura em
    /// objetos, na linha do tempo do motor.
    pub fn next_anim_due(&self) -> Option<f64> {
        self.st().anims.next_due()
    }

    /// Há observadores de geometria: camadas em movimento os acordam.
    pub fn watches_geometry(&self) -> bool {
        self.st().geo_watch
    }

    /// Que eventos de animação a página ouve (`now`: a linha do tempo do
    /// motor). `None`: nenhum.
    pub fn anim_interest(&self, now: f64) -> Option<rush_engine::live::Interest> {
        self.st().anims.interest(now)
    }

    /// Eventos de animação a entregar na próxima rodada.
    pub fn animation_events(&mut self, events: Vec<rush_engine::live::AnimEvent>) {
        let s = self.st_mut();
        s.tasks.extend(events.into_iter().map(Task::Anim));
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
    /// `false`: a página trocou essas caixas pelas de um layout dela, e
    /// precisa das do motor de novo. `slid`: as que só mudaram de lugar, e
    /// se até onde o contêiner rola pode ter mudado com elas.
    pub fn boxes_unchanged(
        &mut self,
        page: &Page,
        slid: impl Iterator<Item = (NodeId, BoxRect, bool)>,
    ) -> bool {
        let epoch = page.doc.epoch();
        let s = self.st_mut();
        if s.boxes_own {
            return false;
        }
        let mut moved = false;
        if let Some((e, boxes)) = s.boxes.as_mut() {
            *e = epoch;
            for (n, b, out) in slid {
                let new = boxes.insert(n, b) != Some(b);
                moved |= new;
                s.extents_old |= new && out;
            }
        }
        if moved {
            geom::boxes_arrived(s, &page.doc);
            s.after_layout_pending = true;
        }
        edit::map_unchanged(s, epoch);
        true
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
            .deep_nodes()
            .into_iter()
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
        let mut boxes = rush_dom::NodeMap::default();
        let mut links = Vec::with_capacity(tree.links.len());
        for l in std::mem::take(&mut tree.links) {
            match l.node {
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
            s.boxes_own = true;
            let stuck = rush_layout::sticky::Stuck::new(&page.doc, &tree.sticky);
            s.stuck = std::cell::RefCell::new(stuck.into());
            s.spills = tree.spills.iter().copied().collect();
            s.grids = tree.grids.clone();
            geom::set_box_scrolls(s, &tree.scrolls);
            s.sync_layout_sheets_gen = s.sheets_gen;
            s.doc_height = tree.height;
            s.doc_width = tree.scroll_width;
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

    /// A preferência por cores escuras mudou ([`rush_css::set_prefers_dark`]):
    /// `matchMedia` avisa a página.
    pub fn scheme_changed(&mut self, page: &mut Page) {
        self.st_mut().dark = rush_css::prefers_dark();
        self.device_changed(page);
    }

    /// O modo responsivo trocou a tela imitada ([`rush_css::set_device`]).
    pub fn device_changed(&mut self, page: &mut Page) {
        self.st_mut().sync_styles = None;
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
        let bits = mods.bits();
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
            with(|s| {
                if let Some(root) = s.doc.document_element() {
                    motion::note(s, root);
                }
            });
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
                with(|s| motion::note(s, n));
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
        hit_tests_in(s, s.styles(), &page.doc, x, y)
    }

    /// Movimento do ponteiro: `pointermove`/`mousemove` e, se o elemento sob
    /// o ponteiro mudou, `mouseout`/`mouseover` (e os `*leave`/`*enter`).
    pub fn mouse_move(&mut self, page: &mut Page, x: f32, y: f32) {
        if self.st().drag_field.is_some() {
            self.inside(page, |_| {
                with(|s| {
                    fields::drag(s, (x, y));
                    dom::sync_caret(s);
                });
            });
        }
        if edit::dragging(self.st()) {
            self.inside(page, |rt| {
                edit::drag(rt, (x, y));
                with(dom::sync_caret);
            });
        }
        if let Some(range_id) = self.st().active_range {
            self.inside(page, |rt| {
                update_range_from_x(rt, range_id, x, false);
                checkpoint(rt);
                scripts::pump(rt);
            });
        }
        let media = self.st().media_ui.dragging();
        if media.is_some() {
            self.inside(page, |rt| {
                with(|s| media_ui::drag(s, x));
                checkpoint(rt);
                scripts::pump(rt);
            });
        }
        // Um controle arrastado segura o ponteiro.
        let own = self.st().active_range.or(media);
        let Some(hit) = own.or_else(|| self.hit_test(page, x, y)) else {
            return;
        };
        let mods = Modifiers::default();
        self.inside(page, |rt| {
            let ev = |rt: &mut Runtime, class: &str, n: NodeId, kind: &str, bubbles: bool| {
                mouse_event(
                    rt,
                    class,
                    n,
                    kind,
                    x,
                    y,
                    pointer::NONE,
                    mods,
                    bubbles,
                    bubbles,
                );
            };
            let moved = with(|s| s.pointer.moved(x, y) || s.tapping);
            pointer::settle(rt, x, y, mods);
            let target = with(|s| pointer::held(s)).unwrap_or(hit);
            let prev = with(|s| s.hover.replace(target));
            if prev != Some(target) {
                let prev =
                    prev.filter(|p| with(|s| p.index() < s.doc.len() && s.doc.is_connected(*p)));
                if let Some(p) = prev {
                    with(|s| s.pointer.related = Some(target));
                    ev(rt, "PointerEvent", p, "pointerout", true);
                    ev(rt, "MouseEvent", p, "mouseout", true);
                    for n in leave_chain(p, target) {
                        ev(rt, "PointerEvent", n, "pointerleave", false);
                        ev(rt, "MouseEvent", n, "mouseleave", false);
                    }
                }
                with(|s| s.pointer.related = prev);
                ev(rt, "PointerEvent", target, "pointerover", true);
                ev(rt, "MouseEvent", target, "mouseover", true);
                let mut enter = leave_chain(target, prev.unwrap_or(NodeId::ROOT));
                enter.reverse();
                for n in enter {
                    ev(rt, "PointerEvent", n, "pointerenter", false);
                    ev(rt, "MouseEvent", n, "mouseenter", false);
                }
                with(|s| s.pointer.related = None);
            }
            if moved {
                ev(rt, "PointerEvent", target, "pointermove", true);
                if !with(|s| s.pointer.muted) {
                    ev(rt, "MouseEvent", target, "mousemove", true);
                }
            }
            with(|s| media_ui::hover(s, Some(target), x, y));
            checkpoint(rt);
            scripts::pump(rt);
        });
    }

    /// O ponteiro saiu da página: os controles da mídia deixam de segurá-lo.
    pub fn mouse_leave(&mut self, page: &mut Page) {
        self.inside(page, |_| with(|s| media_ui::hover(s, None, 0.0, 0.0)));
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
        autofocus::cancel(self.st_mut());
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
        let b = button.number();
        self.inside(page, |rt| {
            pointer::settle(rt, x, y, mods);
            let target = with(|s| pointer::held(s)).unwrap_or(target);
            let first = with(|s| pointer::pressed(s, target, b, (x, y)));
            let kind = if first { "pointerdown" } else { "pointermove" };
            let p_ok = mouse_event(rt, "PointerEvent", target, kind, x, y, b, mods, true, true);
            if first {
                with(|s| s.pointer.muted = !p_ok);
            }
            let m_ok = with(|s| s.pointer.muted)
                || mouse_event(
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
            with(|s| s.edit.keeps = edit::keeps_selection(s, target));
            // Na seleção, mexer nela fica para quando soltar: pode ser o
            // começo de um arrasto.
            let held = button == Button::Left && ok && first && drag::press(rt, target, (x, y));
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
                    } else if with(|s| {
                        media_ui::press(s, target, x, y);
                        s.media_ui.dragging().is_some()
                    }) {
                        // A barra ficou presa ao ponteiro.
                        with(|s| s.drag.disarm());
                    } else if let Some(sel) = with(|s| select::enabled_at(s, target)) {
                        select::press(sel, target, mods);
                    } else if held {
                        // Ver `drag::lifted`.
                    } else if let Some(root) = with(|s| {
                        edit::focused_host(s).filter(|_| ft == target || s.focused == Some(ft))
                    }) {
                        // Uma ilha `contenteditable=false` não recebe o cursor.
                        if with(|s| edit::host_of(&s.doc, target) == Some(root)) {
                            edit::press(rt, root, (x, y), mods);
                        }
                    } else if with(|s| dom::is_editable_or_select(&s.doc, ft)) {
                        let double = with(|s| s.pointer.count() == 2);
                        fields::press(rt, ft, (x, y), mods, double);
                    }
                }
            }
            if button == Button::Right && ok {
                ctxmenu::press(rt, target, (x, y));
            }
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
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
        self.st_mut().drag_field = None;
        edit::release(self.st_mut());
        if self.st().select.pressing() {
            self.inside(page, |rt| {
                select::release(rt);
                checkpoint(rt);
                scripts::pump(rt);
            });
        }
        let was_range = self.st_mut().active_range.take();
        if let Some(range_id) = was_range {
            self.inside(page, |rt| {
                update_range_from_x(rt, range_id, x, true);
                checkpoint(rt);
                scripts::pump(rt);
            });
        }
        let was_media_drag = self.st().media_ui.dragging().is_some();
        if was_media_drag {
            self.inside(page, |rt| {
                with(|s| media_ui::release(s, x));
                checkpoint(rt);
                scripts::pump(rt);
            });
        }
        let Some(target) = self.hit_test(page, x, y) else {
            return true;
        };
        let b = button.number();
        self.inside(page, |rt| {
            if b == 0 {
                drag::lifted(rt, (x, y), mods);
            }
            let send = |rt: &mut Runtime, class: &str, n: NodeId, kind: &str| {
                mouse_event(rt, class, n, kind, x, y, b, mods, true, true)
            };
            pointer::settle(rt, x, y, mods);
            let target = with(|s| pointer::held(s)).unwrap_or(target);
            if b == 0 {
                autofill::pressed(target);
            }
            let last = with(|s| pointer::lifted(s, b));
            let kind = if last { "pointerup" } else { "pointermove" };
            let p_ok = send(rt, "PointerEvent", target, kind);
            if last {
                pointer::release_all(rt, x, y, mods);
            }
            let m_ok = with(|s| s.pointer.muted) || send(rt, "MouseEvent", target, "mouseup");
            if last {
                with(|s| s.pointer.muted = false);
            }
            checkpoint(rt);
            // O clique é de quem viu descer e subir; ninguém, sem clique.
            let clicked = with(|s| pointer::click_target(s, b, target));
            let ok = match clicked {
                Some(n) if b == 0 => send(rt, "PointerEvent", n, "click"),
                Some(n) => send(rt, "PointerEvent", n, "auxclick"),
                None => true,
            };
            // Com Shift o menu do navegador abre mesmo onde a página põe o dela.
            let ok = if b == 2 {
                mods.shift || send(rt, "PointerEvent", target, "contextmenu")
            } else {
                ok
            };
            // Voltar e avançar são do soltar: cancelar qualquer um dos três
            // eventos dele segura a página.
            let ok = ok && (b < 3 || p_ok && m_ok);
            let target = clicked.unwrap_or(target);
            if b == 0
                && ok
                && clicked.is_some()
                && was_range.is_none()
                && !was_media_drag
                && !media_ui::click(rt, target, x, y)
            {
                fields::clicked(target, (x, y));
            }
            // Dentro de um lugar editável, um link é só texto.
            let ok = ok && (b == 2 || with(|s| edit::host_of(&s.doc, target).is_none()));
            if b == 0 && clicked.is_some() && with(|s| s.pointer.count() == 2) {
                send(rt, "MouseEvent", target, "dblclick");
            }
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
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
        autofocus::cancel(self.st_mut());
        self.inside(page, |rt| {
            let target = with(|s| {
                s.focused
                    .filter(|f| s.doc.is_connected(*f))
                    .or_else(|| s.doc.body())
                    .unwrap_or(NodeId::ROOT)
            });
            if down && key == "Enter" {
                autofill::entered(target);
            }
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
            if down && ok {
                // O tratador pode ter mudado o foco: a letra vai para lá.
                let target = with(|s| {
                    let f = s.focused.filter(|f| s.doc.is_connected(*f));
                    f.or_else(|| s.doc.body()).unwrap_or(target)
                });
                ok = key_press(rt, target, key, code, text, repeat, mods)
                    && !handle_default_key(rt, target, key, text, mods);
            }
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
            ok
        })
    }

    /// Texto colado ou de composição (IME) para o elemento em foco.
    pub fn text_input(&mut self, page: &mut Page, text: &str) {
        if text.is_empty() {
            return;
        }
        self.inside(page, |rt| {
            if let Some(root) = with(|s| edit::focused_host(s)) {
                edit::command(rt, root, "insertText", Some(text), None);
            } else if let Some(f) = with(|s| s.focused.filter(|f| s.doc.is_connected(*f))) {
                insert_text_into(rt, f, text, "insertText", false);
            }
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
        });
    }

    /// Cola texto da área de transferência: o evento `paste` e, se a página
    /// não o tratar, o texto no lugar editável em foco.
    pub fn paste(&mut self, page: &mut Page, text: &str) {
        self.paste_clip(page, text, None, None);
    }

    /// Colagem que também pode ter html e uma imagem (arquivo PNG).
    pub fn paste_clip(
        &mut self,
        page: &mut Page,
        text: &str,
        html: Option<&str>,
        image: Option<&[u8]>,
    ) {
        if text.is_empty() && html.is_none() && image.is_none() {
            return;
        }
        self.inside(page, |rt| {
            let t = rt.new_string(text);
            let h = html.map_or(Value::Null, |h| rt.new_string(h));
            let i = image.map_or(Value::Null, |b| window::bytes_value(rt, b));
            let go = matches!(dom::call_hook(rt, "paste", &[t, h, i]), Value::Bool(true));
            let f = with(|s| s.focused.filter(|f| go && s.doc.is_connected(*f)));
            if let Some(f) = f.filter(|_| !text.is_empty()) {
                let single_line = with(|s| s.doc.is_tag(f, "input"));
                let clean = if single_line {
                    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
                } else {
                    text.replace("\r\n", "\n")
                };
                insert_text_into(rt, f, &clean, "insertFromPaste", false);
            }
            with(edit::reveal);
            checkpoint(rt);
            scripts::pump(rt);
            with(dom::sync_caret);
        });
    }

    /// Texto copiado/recortado para a área de transferência do sistema.
    /// O JS pôs ou trocou um `<link rel="icon">` desde a última pergunta?
    pub fn take_icon_changed(&mut self) -> bool {
        std::mem::take(&mut self.st_mut().icon_changed)
    }

    pub fn take_clipboard(&mut self) -> Option<String> {
        self.st_mut().clipboard_out.take()
    }

    /// A pessoa selecionou texto da página com o mouse: o texto e as pontas
    /// (nó e byte, ver `TextRun::spot`), da âncora ao foco. `None` desfaz.
    pub fn select_text(
        &mut self,
        page: &mut Page,
        text: String,
        at: Option<((NodeId, u32), (NodeId, u32))>,
    ) {
        let s = self.st();
        if at.is_none() && s.edit.sel.is_none() && s.selection_text.is_empty() {
            return;
        }
        self.inside(page, |rt| {
            with(|s| edit::page_selected(s, text, at));
            dom::call_hook(rt, "pageSelected", &[]);
            with(dom::sync_caret);
        });
    }

    /// O último clique caiu onde a seleção não muda (um botão, um texto com
    /// `user-select: none`).
    pub fn click_keeps_selection(&self) -> bool {
        self.st().edit.keeps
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
        if !is_text || rush_style::fields::disabled(&page.doc, f) {
            return None;
        }
        let pos = s.carets.get(&f).map_or_else(
            || {
                let v = if &*el.tag == "textarea" {
                    el.value()
                        .map(str::to_string)
                        .unwrap_or_else(|| page.doc.text_content(f))
                } else {
                    el.value().unwrap_or("").to_string()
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

    /// O que o JS fez com o histórico desde a última vez, em ordem.
    pub fn take_history(&mut self) -> Vec<HistoryOp> {
        std::mem::take(&mut self.st_mut().history_ops)
    }

    /// Há uma aba com histórico, e quantas entradas dela vêm antes e depois
    /// das deste documento.
    pub fn set_history_around(&mut self, before: u32, after: u32) {
        self.st_mut().history_around = Some((before, after));
    }

    /// A página cuida da própria rolagem ao voltar
    /// (`history.scrollRestoration = 'manual'`).
    pub fn scroll_manual(&self) -> bool {
        self.st().scroll_manual
    }

    /// Clique num link que não sai deste documento: outro ponto dele ou
    /// `javascript:`.
    pub fn go_fragment(&mut self, page: &mut Page, url: &str) {
        self.inside(page, |rt| {
            let u = dom::js_str(rt, url);
            dom::call_hook(rt, "goFragment", &[u]);
            checkpoint(rt);
        });
    }

    /// Rola até o `#fragmento` do endereço (documento que acabou de abrir).
    /// `false` se o elemento ainda não existe.
    pub fn to_fragment(&mut self, page: &mut Page) -> bool {
        self.inside(page, |_| {
            with(|s| geom::to_fragment(s, motion::Behavior::Instant))
        })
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

    /// Vídeos cujo quadro um script leu (`drawImage`, `texImage2D`).
    pub fn take_video_reads(&mut self) -> std::collections::HashSet<u32> {
        std::mem::take(&mut self.st_mut().webgl.read)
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
            rush_layout::media_ui::show(NodeId(id), None);
        }
        for id in s.tracks.info.keys() {
            rush_layout::cues::show(*id, Vec::new());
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
    pub fn set_video_size(&mut self, page: &mut Page, id: u32, w: u32, h: u32) {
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
        // O botão de picture-in-picture só aparece com imagem.
        self.inside(page, |_| with(|s| media_ui::refresh(s, node)));
    }

    /// Como vai a carga do arquivo de um `<audio>`/`<video>`, antes do
    /// [`WebRuntime::apply_media_state`] que veio junto. `false`: o aviso é
    /// de uma carga que já não vale, e o estado também não.
    pub fn apply_media_file(&mut self, id: u32, f: rush_ipc::MediaFileMsg) -> bool {
        let s = self.st_mut();
        let (node, now) = (NodeId(id), s.now());
        let Some(st) = s.media.get_mut(&node) else {
            return false;
        };
        if st.mse.is_some() || f.load != st.load_no {
            return false;
        }
        let mut events: Vec<&'static str> = Vec::new();
        let before = st.file.as_ref();
        let loading = before.map_or(true, |b| b.loading);
        // Pelo menos a cada 350 ms, e um no fim da carga (HTML § 4.8.11.5).
        let done = loading && !f.loading && f.failure == 0;
        if f.progress && (done || now - st.progress_at >= 350.0) {
            st.progress_at = now;
            events.push("progress");
        }
        if done {
            events.push("suspend");
        }
        if f.stalled && !before.is_some_and(|b| b.stalled) {
            events.push("stalled");
        }
        if f.size.is_some() && f.size != st.video_size {
            st.video_size = f.size;
            events.push("resize");
        }
        st.file = Some(f);
        for kind in events {
            s.tasks.push_back(Task::Event {
                target: Target::Node(node),
                kind,
                bubbles: false,
            });
        }
        true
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
        let waiting = s.tasks.iter().any(|t| {
            matches!(t, Task::Event { target: Target::Node(n), kind: "timeupdate", .. } if *n == node)
        });
        {
            let st = s.media.entry(node).or_default();
            let was_ready = st.ready_state;
            let was_paused = st.paused;
            let was_ended = st.ended;
            let was_long = st.duration;
            let prev_time = st.current_time;
            // Um aviso de antes de a busca chegar lá não desfaz o novo
            // `currentTime`.
            let away = !mse
                && st.seeking
                && st
                    .file
                    .as_ref()
                    .is_some_and(|f| f.seeks != st.seeks || f.seeking);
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
                // Sem a duração não há metadados: `loadedmetadata` espera.
                st.ready_state = if duration.is_nan() { 0 } else { ready_state };
                st.duration = duration;
                if away {
                    st.ready_state = st.ready_state.min(1);
                } else {
                    st.current_time = current_time;
                }
                // Um `play()` recente pode ainda não ter chegado lá.
                st.engine_plays |= !paused;
                st.paused = paused && (st.engine_plays || st.paused || ended || error);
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
                events.extend(["durationchange", "loadedmetadata"]);
            } else if !mse && ready_state >= 1 && was_long != duration {
                events.push("durationchange");
            }
            if !mse && st.seeking && !away {
                st.seeking = false;
                events.extend(["seeked", "timeupdate"]);
            }
            if was_ready < 2 && ready_state >= 2 {
                events.push("loadeddata");
            }
            if was_ready < 3 && ready_state >= 3 {
                events.push("canplay");
            }
            if was_ready < 4 && ready_state >= 4 {
                events.push("canplaythrough");
            }
            if st.running && !mse && ready_state < 3 && !paused && !ended && !error {
                events.push("waiting");
            }
            let running = !mse && !paused && !ended && ready_state >= 3;
            if running && !st.running {
                events.push("playing");
            }
            // Com MSE, quem diz é `mse::update_ready`.
            if !mse {
                st.running = running;
            }
            // Um aviso só na fila: com a página ocupada eles se acumulavam, e
            // cada um roda os mesmos ouvintes para ler a mesma posição.
            if (current_time - prev_time).abs() > 0.01 && !waiting {
                events.push("timeupdate");
            }
            if !was_paused && paused {
                events.push("pause");
            }
            if !was_ended && ended {
                events.push("ended");
            }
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
        play::settle(s, node);
        tracks::moved(self.st_mut(), node);
        self.inside(page, |_| with(|s| media_ui::refresh(s, node)));
    }

    /// `play()` recusado pelo navegador (reprodução automática bloqueada).
    pub fn refuse_play(&mut self, id: u32) {
        play::refuse(self.st_mut(), NodeId(id));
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
                s.doc.set_value(node, Some(&fakepath));
                rush_style::fields::set_files(node, files.len());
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
            canvas: canvas::bytes(s),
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
    csp::install(rt, n);
    nodes::install(rt, n);
    sheets::install(rt, n);
    ranges::install(rt, n);
    edit::install(rt, n);
    modules::install_loader(rt);
    let wasm_ctx = wasm::install(rt);
    if let Some(c) = &wasm_ctx {
        wasm::guard(c, csp::may_wasm);
    }
    with(|s| s.wasm = wasm_ctx);

    if let Err(e) = rt.install_extras_ready(EXTRAS_CODE) {
        with(|s| s.log(&format!("[js] embutidos falharam: {e}\n{}", e.stack)));
    }

    let doc = wrap::wrap(rt, NodeId::ROOT);
    let f = match rt.eval_ready(PRELUDE, "rush:prelude.js", PRELUDE_CODE) {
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
        Some(Purpose::Sheet(url)) => {
            sheets::on_sheet_response(s, &url, d.result.map(rush_engine::Response::into_resource))
        }
        Some(Purpose::Preload(url)) => {
            let ok = d.result.is_ok_and(|r| r.ok());
            sheets::preloaded(s, &url, ok);
        }
        Some(Purpose::Image(hash, url)) => imgs::on_response(s, hash, url, d.result),
        Some(Purpose::Callback(r)) => s.tasks.push_back(Task::Net(r, d.result)),
        Some(Purpose::Stream(_) | Purpose::Socket(_)) | None => {}
    }
}

fn run_task(rt: &mut Runtime, task: Task) {
    match task {
        Task::Violations => csp::deliver(rt),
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
        Task::Anim(e) => anims::fire(rt, &e),
        Task::AnimDue(id) => anims::due(rt, id),
        Task::Frame(n) => with(|s| frames::open_now(s, n)),
        Task::Cues(n) => tracks::run(rt, n),
        Task::Pip => pip::run(rt),
        Task::Played(n, how) => play::run(rt, n, how),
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
    // Um erro no próprio aviso (sem pilha para chamar a página, por exemplo)
    // só vai para o console: avisar de novo não teria fim.
    thread_local! {
        static REPORTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if !REPORTING.with(|r| r.replace(true)) {
        dom::call_hook(rt, "errorEvent", &[e.value]);
        REPORTING.with(|r| r.set(false));
    }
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
    if kind.starts_with("pointer") && with(|s| s.tapping) {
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
    pointer::fill(rt, init, class, kind, button);
    if class == "PointerEvent" {
        let touch = with(|s| s.tapping);
        let id = if touch { 2.0 } else { 1.0 };
        let kind = rt.new_string(if touch { "touch" } else { "mouse" });
        let _ = rt.set(init, "pointerId", Value::Number(id));
        let _ = rt.set(init, "pointerType", kind);
        let _ = rt.set(init, "isPrimary", Value::Bool(true));
    }
    set_mods(rt, init, mods);
    let c = rt.new_string(class);
    let ty = rt.new_string(kind);
    let r = if kind == "click" {
        dom::call_hook(rt, "click", &[t, init, Value::Bool(true)])
    } else {
        dom::call_hook(rt, "input", &[c, t, ty, init])
    };
    !matches!(r, Value::Bool(false))
}

/// Clique feito pelo teclado: o mesmo evento e a mesma ação do ponteiro.
fn key_click(rt: &mut Runtime, id: NodeId) {
    let t = wrap::wrap(rt, id);
    dom::call_hook(rt, "click", &[t, Value::Null, Value::Bool(false)]);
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
    let stuck = geom::stuck_now(s);
    let rolled = geom::rolled_unlaid(s);
    let near = rush_dom::Near::default();
    let to_hit = |n: NodeId, b: &BoxRect| {
        let [mut dx, mut dy] = stuck.shift(n, b.fixed);
        if rolled {
            let [x, y] = geom::unlaid_scroll(s, n);
            (dx, dy) = (dx - x, dy - y);
        }
        rush_style::hit::HitBox {
            rect: rush_gfx::Rect::new(b.x + dx, b.y + dy, b.w, b.h),
            fixed: b.fixed,
        }
    };
    rush_style::hit::hits_at(
        doc,
        styles,
        &mut boxes
            .iter()
            .map(|(&n, b)| (n, to_hit(n, &geom::placed_by(s, &near, n, *b)))),
        &|n| Some(to_hit(n, &geom::placed_by(s, &near, n, *boxes.get(&n)?))),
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

/// Roda `f` com o documento e as imagens da página emprestados ao estado.
fn with_page(s: &mut State, page: &mut Page, f: impl FnOnce(&mut State)) {
    std::mem::swap(&mut s.doc, &mut page.doc);
    std::mem::swap(&mut s.images, &mut page.images);
    f(s);
    std::mem::swap(&mut s.doc, &mut page.doc);
    std::mem::swap(&mut s.images, &mut page.images);
}

/// Nós removidos que disparam a coleta de destacados com a página em uso.
const DETACHED_GC_NODES: usize = 2000;

/// Coleta os nós destacados quando muitos foram removidos (páginas como o
/// YouTube trocam milhares de nós por minuto; os objetos deles têm raiz e o
/// coletor comum nunca os solta) ou quando os canvas soltos pesam. O intervalo
/// mínimo é 20× a última pausa, para a coleta não pesar mais de ~5% do tempo,
/// e, para os nós, 5 s.
fn maybe_collect_detached(rt: &mut Runtime) {
    let now = std::time::Instant::now();
    let due = with(|s| {
        let (rest, pause) = match s.detached_gc {
            Some((end, pause)) => (now.saturating_duration_since(end), pause),
            None => (Duration::MAX, Duration::ZERO),
        };
        let nodes = s.removed_since_gc >= DETACHED_GC_NODES && rest >= Duration::from_secs(5);
        // Pixels soltos enchem a memória em segundos: não esperam os 5 s.
        let pixels = &s.loose_bitmaps;
        pixels.urgent() || (nodes || pixels.grown()) && rest >= pause * 20
    });
    if !due {
        return;
    }
    collect_detached(rt);
    let end = std::time::Instant::now();
    with(|s| s.detached_gc = Some((end, end - now)));
}

/// Libera nós destacados sem objeto JS vivo. Os objetos de nós destacados
/// perdem a raiz, o coletor roda, e quem sobreviveu (alcançável pelo JS)
/// volta a ter raiz; árvores destacadas sem nenhum objeto vivo voltam para
/// a lista livre do documento.
fn collect_detached(rt: &mut Runtime) {
    // Raízes das árvores destacadas.
    let detached: Vec<NodeId> = with(|s| {
        // `new Image()` largado com o `onload` por vir: fica até carregar.
        let busy: rush_dom::NodeSet = s
            .imgs
            .busy()
            .filter(|&n| !s.doc.is_connected(n))
            .map(|n| {
                std::iter::successors(Some(n), |&n| s.doc.parent(n))
                    .last()
                    .unwrap_or(n)
            })
            .collect();
        let free: rush_dom::NodeSet = s.doc.free_ids().iter().copied().collect();
        (0..s.doc.len() as u32)
            .map(NodeId)
            .filter(|&n| {
                n != NodeId::ROOT
                    && s.doc.parent(n).is_none()
                    && !free.contains(&n)
                    && !busy.contains(&n)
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
                unroot.extend(
                    s.classlist_objs
                        .remove(id)
                        .into_iter()
                        .flatten()
                        .map(|(_, r)| r),
                );
                unroot.extend(s.dataset_objs.remove(id));
                s.nodes.forget(*id);
                s.cssom.forget(*id);
                s.base_nodes.remove(id);
                s.link_loads.remove(id);
                s.started_scripts.remove(id);
                s.async_unforced.remove(id);
                s.img_blobs.remove(id);
                s.imgs.forget(*id);
                s.carets.remove(id);
                s.field_scroll.remove(id);
                s.pointer.forget(*id);
                s.drag.forget(*id);
                canvas::forget(s, *id);
                s.wheel.forget(*id);
            }
            freed += ids.len();
            s.doc.free_subtree(root);
        }
        s.removed_since_gc = 0;
        let left = canvas::loose_left(s);
        s.loose_bitmaps.collected(left);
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
            let freeset: rush_dom::NodeSet = s.doc.free_ids().iter().copied().collect();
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

fn update_range_from_x(rt: &mut Runtime, id: NodeId, x: f32, fire_change: bool) {
    let changed = with(|s| {
        let b = geom::rect_in(s, id)?;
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
        let old = e.value().unwrap_or("").to_string();
        let diff = old != formatted;
        Some((formatted, diff))
    });
    if let Some((val, diff)) = changed {
        if diff {
            dom::set_editable_text(rt, id, &val);
            dom::fire(rt, Target::Node(id), "input", true);
        }
        if fire_change {
            dom::fire(rt, Target::Node(id), "change", true);
        }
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
        // Com um diálogo modal aberto, o Tab anda só dentro dele.
        let modal = rush_style::hit::top_modal(&s.doc);
        for (order, d) in s.doc.deep_nodes().into_iter().enumerate() {
            let frame = s.frames.holds(d).then_some(0);
            let ti = dom::is_tabbable(&s.doc, d).or(frame);
            if let Some(ti) = ti.filter(|_| !rush_style::hit::inert(&s.doc, modal, d)) {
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
        // Chegando pelo teclado, o texto vem selecionado (digitar troca
        // tudo) e a data começa na ponta por onde se entrou.
        with(|s| {
            if s.focused != Some(n) {
                return;
            }
            fields::focused(s, n, reverse);
            if s.doc.is_tag(n, "input") {
                let len = dom::editable_text(s, n).chars().count();
                s.carets.insert(n, (0, len));
            }
            dom::sync_caret(s);
        });
    }
}

fn handle_default_key(
    rt: &mut Runtime,
    target: NodeId,
    key: &str,
    text: &str,
    mods: Modifiers,
) -> bool {
    let date = fields::date_kind(target);
    if let Some(kind) = date.filter(|_| key != "Escape") {
        if fields::date_key(rt, target, kind, key, text, mods) {
            return true;
        }
    }
    if key == "Tab" && !mods.ctrl && !mods.alt && !mods.meta {
        cycle_tab_focus(rt, mods.shift);
        return true;
    }
    if key == "Escape" && matches!(dom::call_hook(rt, "escape", &[]), Value::Bool(true)) {
        return true;
    }

    let ctrl = mods.ctrl || mods.meta;
    if let Some(root) = with(|s| edit::focused_host(s)) {
        return edit::key(rt, root, key, text, mods);
    }
    let clip = key.eq_ignore_ascii_case("c") || key.eq_ignore_ascii_case("x");
    if ctrl && !mods.alt && clip {
        return edit::copy(rt, key.eq_ignore_ascii_case("x"));
    }

    let info = with(|s| {
        let e = s.doc.element(target)?;
        if rush_style::fields::disabled(&s.doc, target) {
            return None;
        }
        let ro = e.attr("readonly").is_some();
        let tag = e.tag.to_string();
        let ty = if tag == "input" {
            e.attr("type").unwrap_or("text").to_ascii_lowercase()
        } else {
            String::new()
        };
        Some((tag, ty, ro))
    });
    let Some((tag, ty, readonly)) = info else {
        return false;
    };

    if tag == "input" && (ty == "checkbox" || ty == "radio") {
        if key == " " {
            key_click(rt, target);
            return true;
        }
        if key == "Enter" {
            let t = wrap::wrap(rt, target);
            dom::call_hook(rt, "implicitSubmit", &[t]);
            return true;
        }
        return false;
    }
    if key == "Enter" && matches!(tag.as_str(), "a" | "area") {
        key_click(rt, target);
        return true;
    }
    if !ctrl && !mods.alt && media_ui::key(rt, target, key) {
        return true;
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
                let cur = e.value().and_then(|v| v.trim().parse::<f32>().ok());
                let cur = cur.unwrap_or((lo + hi) / 2.0);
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
                dom::set_editable_text(rt, target, &v);
                dom::fire(rt, Target::Node(target), "input", true);
                dom::fire(rt, Target::Node(target), "change", true);
            }
            return true;
        }
        return false;
    }

    if tag == "select" {
        return select::key(rt, target, key, mods);
    }

    if matches!(tag.as_str(), "button" | "summary")
        || (tag == "input"
            && matches!(
                ty.as_str(),
                "submit" | "button" | "reset" | "image" | "file" | "color"
            ))
    {
        if key == "Enter" || key == " " {
            key_click(rt, target);
            return true;
        }
        return false;
    }

    let is_text = tag == "textarea" || (tag == "input" && dom::is_text_input_type(&ty));
    if !is_text {
        return false;
    }

    if date.is_some() && key != "Enter" {
        return false;
    }
    if fields::move_key(target, key, mods) {
        return true;
    }
    if tag == "input" && ty == "number" && !ctrl && matches!(key, "ArrowUp" | "ArrowDown") {
        fields::step_number(rt, target, if key == "ArrowUp" { 1 } else { -1 });
        return true;
    }
    if matches!(key, "Backspace" | "Delete") {
        let back = key == "Backspace";
        if !back && mods.shift && !ctrl {
            return edit::copy(rt, true);
        }
        let key = if back { "Backspace" } else { "Delete" };
        fields::erase(rt, target, key, ctrl, false);
        return true;
    }
    if ctrl {
        if key.eq_ignore_ascii_case("a") {
            with(|s| {
                let len = dom::editable_text(s, target).chars().count();
                s.carets.insert(target, (0, len));
                s.doc.touch_node(target);
            });
            return true;
        }
        let undo = key.eq_ignore_ascii_case("z");
        if (undo || key.eq_ignore_ascii_case("y")) && !mods.alt {
            fields::time_travel(rt, target, undo && !mods.shift, false);
            return true;
        }
        return false;
    }

    match key {
        "Enter" => {
            if tag == "textarea" {
                if !readonly {
                    insert_text_into(rt, target, "\n", "insertLineBreak", false);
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
                let t = wrap::wrap(rt, target);
                dom::call_hook(rt, "implicitSubmit", &[t]);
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
                insert_text_into(rt, target, txt, "insertText", false);
                return true;
            }
            false
        }
    }
}

/// Digita ou cola `text` no campo. `quiet`: sem `beforeinput`.
fn insert_text_into(
    rt: &mut Runtime,
    target: NodeId,
    text: &str,
    kind: &'static str,
    quiet: bool,
) -> bool {
    if let Some(kind) = fields::date_kind(target) {
        fields::date_text(rt, target, kind, text);
        return true;
    }
    if !with(|s| dom::is_editable_or_select(&s.doc, target) && !s.doc.is_tag(target, "select")) {
        return false;
    }
    let data = (kind != "insertLineBreak").then_some(text);
    fields::change(rt, target, kind, data, quiet, |s| {
        let e = s.doc.element(target)?;
        let max: Option<usize> = e.attr("maxlength").and_then(|v| v.trim().parse().ok());
        let val = dom::editable_text(s, target);
        let mut text = fields::filter_typed(s, target, text);
        let len = val.chars().count();
        let (a, c) = s.carets.get(&target).copied().unwrap_or((len, len));
        let (lo, hi) = (a.min(c).min(len), a.max(c).min(len));
        if let Some(max) = max {
            // `maxlength` conta em unidades UTF-16, como o `length` do JS.
            let kept = val.chars().take(lo).chain(val.chars().skip(hi));
            let mut room = usize::saturating_sub(max, kept.map(char::len_utf16).sum());
            text = text
                .chars()
                .take_while(|c| {
                    let fits = c.len_utf16() <= room;
                    room -= if fits { c.len_utf16() } else { 0 };
                    fits
                })
                .collect();
        }
        (!text.is_empty()).then_some((lo, hi, text))
    })
}

/// `keypress` das teclas que escrevem e do Enter. `false`: cancelado.
fn key_press(
    rt: &mut Runtime,
    target: NodeId,
    key: &str,
    code: &str,
    text: &str,
    repeat: bool,
    mods: Modifiers,
) -> bool {
    let ch = if key == "Enter" {
        Some('\r')
    } else {
        let one = |t: &str| t.chars().next().filter(|c| !c.is_control());
        one(text).or_else(|| one(key).filter(|_| key.chars().count() == 1))
    };
    let Some(ch) = ch.filter(|_| !mods.ctrl && !mods.meta && !mods.alt) else {
        return true;
    };
    let init = rt.new_object();
    let (k, c) = (rt.new_string(key), rt.new_string(code));
    let n = Value::Number(f64::from(ch as u32));
    for (name, v) in [
        ("key", k),
        ("code", c),
        ("keyCode", n),
        ("charCode", n),
        ("repeat", Value::Bool(repeat)),
        ("bubbles", Value::Bool(true)),
        ("cancelable", Value::Bool(true)),
        ("composed", Value::Bool(true)),
    ] {
        let _ = rt.set(init, name, v);
    }
    set_mods(rt, init, mods);
    let t = wrap::wrap(rt, target);
    let args = [
        rt.new_string("KeyboardEvent"),
        t,
        rt.new_string("keypress"),
        init,
    ];
    !matches!(dom::call_hook(rt, "input", &args), Value::Bool(false))
}
