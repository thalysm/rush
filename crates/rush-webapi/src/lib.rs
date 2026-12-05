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

mod computed;
mod dom;
mod geom;
mod mo;
mod modules;
mod net;
mod scripts;
mod sheets;
mod state;
mod style_decl;
pub mod url;
mod window;
mod wrap;

use std::sync::Arc;
use std::time::Duration;

use rush_dom::{NodeData, NodeId};
use rush_engine::{LayoutTree, Page, ResourceLoader, TextMeasurer};
use rush_js::embed as E;
use rush_js::{ConsoleLevel, JsError, Runtime, Value};
use rush_style::{Position, StyleContext};

pub use state::{BoxRect, LogFn, NavRequest, Stats};

use state::{with, Purpose, State, Target, Task};

/// Intervalo entre quadros de animação (60 Hz), em ms.
pub const FRAME_MS: f64 = 1000.0 / 60.0;

const PRELUDE: &str = include_str!("prelude.js");
/// Embutidos da linguagem que o `rush-js` ainda não tem (só os que faltam).
const BUILTINS: &str = include_str!("builtins.js");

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
}

impl Default for Options {
    fn default() -> Self {
        Options {
            viewport: (1280.0, 800.0),
            dark: false,
            local_storage: Vec::new(),
            cookies: Vec::new(),
            log: None,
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
        let url = url::Url::parse(&page.url)
            .unwrap_or_else(|| url::Url::parse("about:blank").expect("about:blank"));
        let mut s = State::new(url, loader);
        s.viewport = opts.viewport;
        s.dark = opts.dark;
        s.local_storage = opts.local_storage;
        s.cookies = opts.cookies;
        s.log = opts.log;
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
        with(|s| {
            scripts::discover(s);
            s.parser_script_count = s.scripts.len();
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
        state::install(s);
    }

    fn exit(&mut self, page: &mut Page) {
        let mut s = state::uninstall();
        sheets::ensure(&mut s);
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

    /// Função chamada (de qualquer thread) quando chega resposta da rede.
    pub fn set_waker(&mut self, f: Arc<dyn Fn() + Send + Sync>) {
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
        for d in s.net.poll() {
            route_done(s, d);
        }
    }

    /// Espera até `timeout` por uma resposta de rede. `true` se chegou.
    pub fn wait_network(&mut self, timeout: Duration) -> bool {
        let s = self.st_mut();
        match s.net.wait(timeout) {
            Some(d) => {
                route_done(s, d);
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
            let mut n = 0;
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
            with(|s| s.stats.tasks += n as u64);
            n
        })
    }

    /// Roda os timers vencidos (cada um como tarefa). Devolve quantos.
    pub fn run_timers(&mut self, page: &mut Page) -> usize {
        if self.st().timers.heap.is_empty() {
            return 0;
        }
        self.inside(page, |rt| {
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
        if now - s.last_frame < FRAME_MS {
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
                let deadline = idle_deadline(rt);
                if let Err(e) = rt.call(f, Value::Undefined, &[deadline]) {
                    report_error(rt, &e);
                }
                checkpoint(rt);
            }
            scripts::pump(rt);
        });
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
        if !s.tasks.is_empty() {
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
            let frame = now.max(s.last_frame + FRAME_MS);
            t = Some(t.map_or(frame, |x| x.min(frame)));
        }
        t
    }

    /// Nada pronto para rodar nem chegando da rede (timers e quadros de
    /// animação futuros podem existir: ver [`WebRuntime::next_wake_time`]).
    pub fn is_quiet(&self) -> bool {
        let s = self.st();
        s.tasks.is_empty() && s.net.in_flight == 0
    }

    /// Timers ainda agendados.
    pub fn pending_timers(&self) -> usize {
        self.st().timers.map.len()
    }

    /// O documento (ou as folhas) mudou desde o último [`WebRuntime::mark_rendered`]
    /// / [`WebRuntime::layout`].
    pub fn is_dirty(&self, page: &Page) -> bool {
        let s = self.st();
        page.doc.epoch() != s.rendered_epoch || s.sheets_gen != s.rendered_sheets_gen
    }

    /// O embutidor diagramou a página no estado atual.
    pub fn mark_rendered(&mut self, page: &Page) {
        let epoch = page.doc.epoch();
        let s = self.st_mut();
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
        let mut tree = rush_layout::layout_with(&page.doc, &styles, width, height, m, &page.images);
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
            s.doc_height = tree.height;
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

    /// Elemento mais profundo sob o ponto (coordenadas da janela).
    pub fn hit_test(&self, page: &Page, x: f32, y: f32) -> Option<NodeId> {
        let s = self.st();
        let (_, boxes) = s.boxes.as_ref()?;
        let (sx, sy) = s.scroll;
        let mut best: Option<(NodeId, usize, bool)> = None;
        for (&n, b) in boxes {
            if n.index() >= page.doc.len() || !page.doc.is_connected(n) {
                continue;
            }
            let (px, py) = if b.fixed { (x, y) } else { (x + sx, y + sy) };
            if px < b.x || py < b.y || px >= b.x + b.w || py >= b.y + b.h {
                continue;
            }
            // Mais fundo na árvore ganha; `fixed` ganha do fluxo normal.
            let depth = depth_of(page, n);
            let better = match best {
                None => true,
                Some((_, d, f)) => (b.fixed && !f) || (b.fixed == f && depth > d),
            };
            if better {
                best = Some((n, depth, b.fixed));
            }
        }
        best.map(|b| b.0)
    }

    /// Movimento do ponteiro: `pointermove`/`mousemove` e, se o elemento sob
    /// o ponteiro mudou, `mouseout`/`mouseover` (e os `*leave`/`*enter`).
    pub fn mouse_move(&mut self, page: &mut Page, x: f32, y: f32) {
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
                "pointerdown",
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
                "mousedown",
                x,
                y,
                b,
                mods,
                true,
                true,
            );
            checkpoint(rt);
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
            checkpoint(rt);
            scripts::pump(rt);
            ok
        })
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
            let _ = rt.set(init, "bubbles", Value::Bool(true));
            let _ = rt.set(init, "cancelable", Value::Bool(true));
            let _ = rt.set(init, "composed", Value::Bool(true));
            set_mods(rt, init, mods);
            let kind = rt.new_string("KeyboardEvent");
            let ty = rt.new_string(if down { "keydown" } else { "keyup" });
            let r = dom::call_hook(rt, "input", &[kind, t, ty, init]);
            checkpoint(rt);
            scripts::pump(rt);
            !matches!(r, Value::Bool(false))
        })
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

    /// Roda o coletor do JS e libera os nós destacados que nenhum objeto
    /// JS alcança mais.
    pub fn collect_garbage(&mut self, page: &mut Page) {
        self.inside(page, collect_detached);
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

fn nodelist_item(rt: &mut Runtime, this: Value, args: &[Value]) -> Result<Value, Value> {
    let i = dom::num_arg(rt, args, 0)?;
    if i < 0.0 || !i.is_finite() {
        return Ok(Value::Null);
    }
    let v = rt.get_index(this, i as u32).map_err(|e| e.value)?;
    Ok(if v.is_undefined() { Value::Null } else { v })
}

fn nodelist_named(rt: &mut Runtime, this: Value, args: &[Value]) -> Result<Value, Value> {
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
    let nodelist_proto = E::new_object_with_proto(rt, array_proto);
    rt.define_function(nodelist_proto, "item", nodelist_item, 1);
    rt.define_function(nodelist_proto, "namedItem", nodelist_named, 1);
    for name in [
        "NodeList",
        "HTMLCollection",
        "HTMLAllCollection",
        "HTMLFormControlsCollection",
        "HTMLOptionsCollection",
        "RadioNodeList",
    ] {
        let c = E::new_constructor(rt, name, illegal_ctor, 0, nodelist_proto);
        E::define_value(rt, g, name, c, false);
    }
    let roots: Vec<rush_js::Root> = protos.iter().map(|&p| rt.root(p)).collect();
    let (sr, cr, tr, nr) = (
        rt.root(style_proto),
        rt.root(computed_proto),
        rt.root(token_proto),
        rt.root(nodelist_proto),
    );
    with(|s| {
        s.protos = roots;
        s.style_proto = Some(sr);
        s.computed_proto = Some(cr);
        s.token_list_proto = Some(tr);
        s.nodelist_proto = Some(nr);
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
    modules::install_loader(rt);

    match rt.eval_script(BUILTINS, "rush:builtins.js") {
        Ok(f) => {
            if let Err(e) = rt.call(f, Value::Undefined, &[g, n]) {
                with(|s| {
                    s.log(&format!(
                        "[js] embutidos falharam: {e}
{}",
                        e.stack
                    ))
                });
            }
        }
        Err(e) => with(|s| s.log(&format!("[js] embutidos não compilaram: {e}"))),
    }

    let doc = wrap::wrap(rt, NodeId::ROOT);
    let f = match rt.eval_script(PRELUDE, "rush:prelude.js") {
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
        None => {}
    }
}

fn run_task(rt: &mut Runtime, task: Task) {
    match task {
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
        Task::Script(idx) => {
            scripts::run(rt, idx);
            with(|s| scripts::async_done(s, idx));
        }
        Task::ModuleCheck(i, url) => modules::check(rt, i, &url),
        Task::Module(i) => modules::evaluate(rt, i),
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

fn idle_deadline(rt: &mut Runtime) -> Value {
    fn time_remaining(_: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
        Ok(Value::Number(15.0))
    }
    let o = rt.new_object();
    let _ = rt.set(o, "didTimeout", Value::Bool(false));
    rt.define_function(o, "timeRemaining", time_remaining, 0);
    o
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

fn depth_of(page: &Page, n: NodeId) -> usize {
    let mut d = 0;
    let mut cur = page.doc.parent(n);
    while let Some(c) = cur {
        d += 1;
        cur = page.doc.parent(c);
    }
    d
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
            .filter(|&n| n != NodeId::ROOT && s.doc.parent(n).is_none() && !free.contains(&n))
            .collect()
    });
    if detached.is_empty() {
        rt.gc();
        return;
    }
    // Tira a raiz dos objetos dessas árvores (guardando o índice do objeto).
    let mut weak: Vec<(NodeId, u32)> = Vec::new();
    for &root in &detached {
        let nodes: Vec<NodeId> = with(|s| {
            std::iter::once(root)
                .chain(s.doc.descendants(root))
                .collect()
        });
        for n in nodes {
            let r = with(|s| s.wrappers.get_mut(n.index()).and_then(Option::take));
            if let Some(r) = r {
                let v = rt.rooted(r);
                rt.unroot(r);
                if let Some(i) = E::object_index(v) {
                    weak.push((n, i));
                }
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
                    alive_roots.insert(s.doc.root_of(n));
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
            if s.focused.is_some_and(|f| s.doc.root_of(f) == root)
                || s.mutation_regs
                    .iter()
                    .any(|r| s.doc.root_of(r.target) == root)
            {
                continue;
            }
            let ids: Vec<NodeId> = std::iter::once(root)
                .chain(s.doc.descendants(root))
                .collect();
            for id in &ids {
                unroot.extend(s.style_objs.remove(id));
                unroot.extend(s.classlist_objs.remove(id));
                unroot.extend(s.dataset_objs.remove(id));
                s.cssom_text.remove(id);
                s.started_scripts.remove(id);
            }
            s.initial_styles.retain(|n| !ids.contains(n));
            freed += ids.len();
            s.doc.free_subtree(root);
        }
        s.removed_since_gc = 0;
        s.detached_wrapped = 0;
        if freed > 0 {
            s.log(&format!("[js] coleta: {freed} nós destacados liberados"));
        }
        unroot
    });
    for r in unroot {
        rt.unroot(r);
    }
}
