//! As janelas do navegador. [`App`] é **uma** janela (abas, barra, painéis);
//! [`Browser`] é o conjunto: cria e fecha janelas, entrega cada evento à
//! dona dele e cuida do que é de todas — a sessão gravada, o teto de abas
//! vivas, as mensagens entre abas, os pedidos de outros processos do Rush.
//!
//! O que as janelas dividem fica em [`Shared`]. Uma janela que precisa de
//! algo de fora dela (abrir outra, passar uma aba adiante) deixa um
//! [`Request`] na fila; o `Browser` atende ao fim de cada evento, quando
//! nenhuma janela está emprestada. Assim nenhuma guarda referência a outra.
//!
//! Aba que muda de janela leva o processo junto ([`App::take_tab`] e
//! [`App::adopt_tab`]): nada recarrega.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rush_core::{Tab, TabId};
use rush_ipc::{ToRenderer, WindowOp};
use rush_text::Fonts;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::window::{CursorIcon, CustomCursor, Window, WindowId};

use super::{window_hwnd, window_icon, App, TabContent, UserEvent, Win, MAX_CLOSED_TABS};
use crate::crashes::Running;
use crate::host::{self, Isolation};
use crate::internal::AppLoader;
use crate::launch::{self, Launch};
use crate::omnibox::OpenTab;
use crate::session::{self, Bounds, SavedTab, Session, State};
use crate::settings::{self, StartupMode};

/// Abertas de uma vez no máximo (uma página não enche a tela de janelas).
const MAX_WINDOWS: usize = 40;

/// O que foi fechado e pode voltar (`Ctrl+Shift+T`), do mais antigo ao mais
/// recente, de todas as janelas.
pub(super) enum Closed {
    Tab(SavedTab),
    Window(Session),
}

/// Uma janela aberta, para as outras (menu "Mover para a janela", busca de
/// abas e sugestões da barra).
pub(super) struct WinInfo {
    pub id: WindowId,
    pub title: String,
    pub tabs: Vec<OpenTab>,
}

/// Dividido por todas as janelas (tudo na thread da interface).
pub(super) struct Shared {
    pub fonts: Rc<Fonts>,
    /// Notificações, área de transferência, Wake Lock, Media Session.
    pub platform_ui: RefCell<crate::platform_ui::PlatformUi>,
    pub closed: RefCell<VecDeque<Closed>>,
    /// Conferir o teto de abas vivas nesta volta do laço.
    pub budget_dirty: Cell<bool>,
    pub list: RefCell<Vec<WinInfo>>,
    /// Janela com a pré-visualização de impressão aberta.
    pub printing: Cell<Option<WindowId>>,
    /// O que estava aberto quando o navegador caiu, até a pessoa decidir.
    pub recover: RefCell<Option<State>>,
    requests: RefCell<Vec<Request>>,
    clock: Cell<u64>,
    windows: Cell<u32>,
    /// Muda quando a pessoa decide ficar: o que outras abas já tinham
    /// autorizado para fechar tudo é perguntado de novo.
    pub leave_round: Cell<u64>,
    /// Ponteiros desenhados pelo Rush, por escala (em %).
    cursors: RefCell<HashMap<(CursorIcon, u32), Option<CustomCursor>>>,
    /// Picture-in-picture: a janela aberta e onde ela esteve.
    pub pip: RefCell<Option<super::pip::Pip>>,
    pub pip_place: Cell<Option<super::pip::Place>>,
}

impl Shared {
    fn new(fonts: Fonts, platform_ui: crate::platform_ui::PlatformUi) -> Shared {
        Shared {
            fonts: Rc::new(fonts),
            platform_ui: RefCell::new(platform_ui),
            closed: RefCell::new(VecDeque::new()),
            budget_dirty: Cell::new(false),
            list: RefCell::new(Vec::new()),
            printing: Cell::new(None),
            recover: RefCell::new(None),
            requests: RefCell::new(Vec::new()),
            clock: Cell::new(0),
            windows: Cell::new(0),
            leave_round: Cell::new(0),
            cursors: RefCell::default(),
            pip: RefCell::new(None),
            pip_place: Cell::new(None),
        }
    }

    /// O ponteiro do Rush para o que o sistema não tem. Só o laço de eventos
    /// o cria: da primeira vez fica o do sistema, até a próxima volta.
    pub fn cursor(&self, icon: CursorIcon, scale: f32) -> Option<CustomCursor> {
        if !crate::cursors::is_drawn(icon) {
            return None;
        }
        let key = (icon, (scale * 100.0).round() as u32);
        let mut made = self.cursors.borrow_mut();
        if let Some(c) = made.get(&key) {
            return c.clone();
        }
        made.insert(key, None);
        self.requests
            .borrow_mut()
            .push(Request::Cursor(icon, scale));
        None
    }

    /// Relógio lógico das abas (a usada mais recentemente tem o maior).
    pub fn tick(&self) -> u64 {
        self.clock.set(self.clock.get().wrapping_add(1));
        self.clock.get()
    }

    /// Número de ordem da próxima janela (1, 2…).
    pub fn next_number(&self) -> u32 {
        self.windows.set(self.windows.get() + 1);
        self.windows.get()
    }

    pub fn ask(&self, r: Request) {
        self.requests.borrow_mut().push(r);
    }

    /// Uma aba vai fechar: a página que a abriu fica sabendo (`w.closed`).
    pub fn tab_gone(&self, c: Option<&TabContent>) {
        let Some(c) = c.filter(|c| c.child_no != 0) else {
            return;
        };
        if let Some(opener) = c.opener {
            self.ask(Request::ChildGone {
                opener,
                child: c.child_no,
            });
        }
    }

    pub fn remember_closed(&self, c: Closed) {
        let mut v = self.closed.borrow_mut();
        if v.len() >= MAX_CLOSED_TABS {
            v.pop_front();
        }
        v.push_back(c);
    }
}

/// Pedido de uma janela ao conjunto.
pub(super) enum Request {
    /// `Ctrl+N` (com endereços, abre-os).
    NewWindow(Vec<String>),
    /// `Ctrl+Shift+N`, ou "abrir link em janela privada".
    Private(Vec<String>),
    /// Na janela privada: algo que é do navegador normal (configurações,
    /// favoritos, `Ctrl+N`).
    Normal(Launch),
    /// Cria um ponteiro que o sistema não tem.
    Cursor(CursorIcon, f32),
    /// Reabre uma janela fechada.
    Reopen(Session),
    /// A aba foi solta em `at` (px físicos da tela) ou, sem ponto, vai para
    /// uma janela nova.
    Detach {
        tab: TabId,
        at: Option<(i32, i32)>,
    },
    MoveTab {
        tab: TabId,
        to: WindowId,
    },
    /// Um vídeo vai para a janela flutuante (já conferido).
    Pip(Box<super::pip::Ask>),
    /// `window.open` com tamanho.
    Popup {
        opener: TabId,
        child: u32,
        url: String,
        features: String,
    },
    /// `w.close()`, `w.focus()`, `w.location = …` (0: a própria).
    WindowOp {
        from: TabId,
        child: u32,
        op: WindowOp,
    },
    /// A aba `child` aberta por `opener` fechou.
    ChildGone {
        opener: TabId,
        child: u32,
    },
    PostMessage {
        from: TabId,
        opener: Option<TabId>,
        target_origin: String,
        data: String,
        source_url: String,
        to_opener: bool,
    },
    /// Reabre o que estava aberto antes da queda.
    Recover,
    /// A sessão anterior, pedida na nova aba.
    Resume,
    /// Traz uma aba (de qualquer janela) para a frente.
    ShowTab(TabId),
    Close(WindowId),
    /// Fecha o navegador com todas as janelas na sessão.
    Quit,
}

/// O que toda janela precisa para nascer.
pub(super) struct Ctx {
    pub proxy: EventLoopProxy<UserEvent>,
    pub sink: host::Sink,
    pub loader: Arc<AppLoader>,
    pub iso: Isolation,
    pub shared: Rc<Shared>,
}

/// Como abrir uma janela.
#[derive(Default)]
struct Open {
    bounds: Option<Bounds>,
    popup: bool,
    /// Canto superior esquerdo (px físicos), sem tamanho definido.
    at: Option<(i32, i32)>,
}

/// O navegador: todas as janelas deste processo.
pub struct Browser {
    pub(super) ctx: Ctx,
    pub(super) wins: Vec<App>,
    /// A última que teve o foco.
    front: Option<WindowId>,
    start: Launch,
    session: session::Writer,
    running: Running,
    /// Retrato da última janela comum fechada enquanto só restam pop-ups:
    /// é o que "continuar de onde parei" deve reabrir.
    last_normal: Option<Session>,
    exited: bool,
    /// Quando conferir de novo as abas que podem dormir (`naps.rs`).
    pub(super) nap_check: Option<Instant>,
}

impl Browser {
    pub fn new(
        proxy: EventLoopProxy<UserEvent>,
        fonts: Fonts,
        loader: AppLoader,
        start: Launch,
        iso: Isolation,
    ) -> Browser {
        let p = Mutex::new(proxy.clone());
        let sink: host::Sink = Arc::new(move |id, ev| {
            if let Ok(p) = p.lock() {
                let _ = p.send_event(UserEvent::Host { id, ev });
            }
        });
        let loader = Arc::new(loader);
        App::install_notices(&proxy, loader.clone());
        // O cartão de permissão responde aos pedidos da plataforma.
        crate::permissions::install_prompt_hook();
        // Só o processo ganha a identidade (barra de tarefas); o registro
        // dela no Windows fica para a primeira notificação ou a instalação.
        rush_sys::set_process_app_id();
        crate::sw::init(loader.clone(), iso);
        let fp = Mutex::new(proxy.clone());
        let focus: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(move |host| {
            if let Ok(p) = fp.lock() {
                let _ = p.send_event(UserEvent::FocusHost(host));
            }
        });
        // Pedidos de outros processos do Rush para este.
        launch::connect(proxy.clone());
        super::script::start(proxy.clone());
        let platform_ui = crate::platform_ui::PlatformUi::new(loader.clone(), focus);
        Browser {
            ctx: Ctx {
                proxy,
                sink,
                loader,
                iso,
                shared: Rc::new(Shared::new(fonts, platform_ui)),
            },
            wins: Vec::new(),
            front: None,
            start,
            session: session::Writer::new(session::path()),
            running: Running::start(),
            last_normal: None,
            exited: false,
            nap_check: None,
        }
    }

    // ------------------------------------------------------------ janelas

    pub(super) fn index_of(&self, id: WindowId) -> Option<usize> {
        self.wins.iter().position(|w| w.window_id() == Some(id))
    }

    pub(super) fn index_of_tab(&self, tab: TabId) -> Option<usize> {
        self.wins.iter().position(|w| w.tabs.get(tab).is_some())
    }

    /// A janela que recebe o que não tem dona: a da frente ou, se ela é um
    /// pop-up, a comum mais recente.
    fn front_index(&self) -> Option<usize> {
        let front = self.front.and_then(|f| self.index_of(f));
        front
            .filter(|&i| !self.wins[i].popup)
            .or_else(|| self.wins.iter().rposition(|w| !w.popup))
            .or(front)
    }

    /// Cria uma janela vazia (quem chama põe as abas). Devolve o índice.
    fn create(&mut self, el: &ActiveEventLoop, how: &Open) -> Option<usize> {
        if self.wins.len() >= MAX_WINDOWS {
            return None;
        }
        let mut app = App::new(&self.ctx);
        app.popup = how.popup;
        app.compact = how.popup || app.cfg.s.appearance.start_compact;
        if let Err(e) = app.open_window(el, how, self.cascade_from()) {
            crate::fatal(&format!("rush: {e}"));
            return None;
        }
        self.wins.push(app);
        Some(self.wins.len() - 1)
    }

    /// Canto da janela da frente, para a nova não cobri-la por inteiro.
    fn cascade_from(&self) -> Option<(i32, i32)> {
        let w = &self.wins[self.front_index()?];
        let p = w.win.as_ref()?.window.outer_position().ok()?;
        Some((p.x, p.y))
    }

    /// Janela nova com `urls` (sem nenhum: a página de nova aba).
    fn new_window(&mut self, el: &ActiveEventLoop, urls: &[String]) {
        let Some(i) = self.create(el, &Open::default()) else {
            return;
        };
        let w = &mut self.wins[i];
        if urls.is_empty() {
            let u = w.cfg.new_tab_url();
            w.new_tab(&u, true);
        } else {
            for u in urls {
                w.new_tab(u, false);
            }
        }
        w.bring_to_front();
    }

    fn reopen(&mut self, el: &ActiveEventLoop, saved: &Session) -> bool {
        let how = Open {
            bounds: saved.bounds,
            ..Open::default()
        };
        let Some(i) = self.create(el, &how) else {
            return false;
        };
        self.wins[i].restore_window(saved);
        true
    }

    /// As janelas do início: a sessão inteira ("continuar de onde parei"),
    /// ou uma com o que as configurações ou a linha de comando pedem.
    fn open_startup(&mut self, el: &ActiveEventLoop) {
        let mut saved = session::path().and_then(|p| session::load(&p));
        let crashes = self.running.crashes;
        // Caiu de novo antes de a pessoa decidir: vale o retrato da primeira.
        let mut lost = (crashes > 0)
            .then(|| session::load(&session::recover_path()?).or_else(|| saved.clone()))
            .flatten();
        let s = settings::store().get();
        let restore = !crate::profile::is_private()
            && self.start.urls.is_empty()
            && !settings::store().first_run()
            && matches!(s.startup.mode, StartupMode::Restore)
            // Caindo em seguida: a culpa pode ser de uma das abas; pergunta
            // em vez de abrir tudo e cair outra vez.
            && crashes < 3;
        if restore {
            // A própria sessão volta; não há o que perguntar.
            saved = lost.take().or(saved);
            if let Some(saved) = &saved {
                for w in &saved.windows {
                    self.reopen(el, w);
                }
                if let Some(w) = self.wins.get(saved.focused) {
                    w.bring_to_front();
                }
            }
        }
        if self.wins.is_empty() {
            // Uma janela só, no lugar da última vez.
            let bounds = saved
                .as_ref()
                .and_then(|s| s.windows.get(s.focused))
                .and_then(|w| w.bounds);
            let how = Open {
                bounds,
                ..Open::default()
            };
            let Some(i) = self.create(el, &how) else {
                el.exit();
                return;
            };
            let mut urls = std::mem::take(&mut self.start.urls);
            if urls.is_empty() && crate::profile::is_private() {
                urls.push(super::HOME.to_string());
            }
            // Só abas em branco: nada a recuperar.
            let lost = lost.filter(session::State::worth_restoring);
            if let (Some(l), Some(p)) = (&lost, session::recover_path()) {
                let _ = session::save(&p, l);
            }
            // A sessão de antes não volta sozinha, mas `Ctrl+Shift+T` a traz.
            let previous = (lost.is_none() && !crate::profile::is_private())
                .then(|| session::keep_previous(saved.as_ref()))
                .flatten();
            self.wins[i].x.offer_restore = lost.is_some();
            *self.ctx.shared.recover.borrow_mut() = lost;
            self.wins[i].open_startup_tabs(&urls, saved.as_ref());
            if let Some(mut p) = previous {
                self.drop_open_pinned(&mut p);
                crate::newtab::offer_previous(&p);
                // A que estava na frente é a primeira a voltar.
                if p.focused < p.windows.len() {
                    p.windows[p.focused..].rotate_left(1);
                }
                for w in p.windows {
                    self.ctx.shared.remember_closed(Closed::Window(w));
                }
            }
        }
    }

    /// "Restaurar", depois de uma queda: as janelas de antes voltam e a que
    /// perguntou sai, se só tinha uma aba em branco.
    fn recover(&mut self, el: &ActiveEventLoop) {
        let Some(saved) = self.ctx.shared.recover.borrow_mut().take() else {
            return;
        };
        session::forget_recover();
        self.bring_back(el, saved);
    }

    /// "Continuar de onde parei", na nova aba: a sessão que não voltou
    /// sozinha. Sai também da fila do `Ctrl+Shift+T`.
    fn resume(&mut self, el: &ActiveEventLoop) {
        let Some(saved) = crate::newtab::take_previous() else {
            return;
        };
        self.ctx
            .shared
            .closed
            .borrow_mut()
            .retain(|c| !matches!(c, Closed::Window(w) if saved.windows.contains(w)));
        self.bring_back(el, saved);
    }

    /// Reabre as janelas de uma sessão no lugar da que pediu, se ela só tem
    /// uma aba em branco.
    fn bring_back(&mut self, el: &ActiveEventLoop, mut saved: session::State) {
        self.drop_open_pinned(&mut saved);
        let asked = self
            .front_index()
            .map(|i| &self.wins[i])
            .filter(|w| !w.worth_reopening())
            .and_then(App::window_id);
        let first = self.wins.len();
        for w in &saved.windows {
            self.reopen(el, w);
        }
        if self.wins.len() == first {
            return;
        }
        if let Some(w) = self.wins.get(first + saved.focused) {
            w.bring_to_front();
        }
        if let Some(i) = asked.and_then(|id| self.index_of(id)) {
            self.close(el, i);
        }
        self.save_session();
    }

    /// Tira de `saved` as abas fixadas que já voltaram na partida.
    fn drop_open_pinned(&self, saved: &mut session::State) {
        let pinned: Vec<String> = self
            .wins
            .iter()
            .flat_map(|w| w.tabs.iter())
            .filter(|t| t.pinned)
            .map(|t| t.url().to_string())
            .collect();
        for w in &mut saved.windows {
            w.tabs
                .retain(|t| !t.pinned || !t.url().is_some_and(|u| pinned.iter().any(|p| p == u)));
            w.active = w.active.min(w.tabs.len().saturating_sub(1));
        }
        saved.windows.retain(|w| !w.tabs.is_empty());
    }

    /// Tira a janela da tela. A última encerra o navegador (com ela ainda
    /// na sessão).
    fn close(&mut self, el: &ActiveEventLoop, i: usize) {
        if self.wins.len() == 1 {
            el.exit();
            return;
        }
        let w = self.wins.remove(i);
        if !w.popup {
            let snap = w.session_snapshot();
            if self.wins.iter().all(|w| w.popup) {
                self.last_normal = Some(snap.clone());
            }
            if w.worth_reopening() {
                self.ctx.shared.remember_closed(Closed::Window(snap));
            }
        }
        if let Some(h) = w.win.as_ref().and_then(|w| window_hwnd(&w.window)) {
            self.ctx.shared.platform_ui.borrow_mut().window_closed(h);
        }
        for t in w.tabs.iter() {
            self.ctx.shared.tab_gone(t.content.as_ref());
        }
        // Fecha os processos das abas (`Drop` de cada `Host`).
        drop(w);
        self.save_session();
    }

    // --------------------------------------------------------------- abas

    /// Passa a aba para a janela `to`, em `at` (px lógicos dela), e fecha a
    /// de origem se ela ficou vazia.
    fn move_tab(&mut self, el: &ActiveEventLoop, tab: TabId, to: usize, at: Option<(f32, f32)>) {
        let Some(from) = self.index_of_tab(tab) else {
            return;
        };
        if from == to {
            return;
        }
        let Some(t) = self.wins[from].take_tab(tab) else {
            return;
        };
        self.wins[to].adopt_tab(t, at);
        self.wins[to].bring_to_front();
        self.after_take(el, from);
    }

    fn after_take(&mut self, el: &ActiveEventLoop, from: usize) {
        if self.wins[from].tabs.is_empty() {
            self.close(el, from);
        } else {
            self.wins[from].settle_after_take();
        }
    }

    /// Aba arrastada para fora: cai em outra janela do Rush sob o ponteiro,
    /// ou ganha a própria.
    fn detach(&mut self, el: &ActiveEventLoop, tab: TabId, at: Option<(i32, i32)>) {
        let Some(from) = self.index_of_tab(tab) else {
            return;
        };
        if let Some((x, y)) = at {
            let under = rush_sys::window_from_point(x, y);
            let target = self.wins.iter().position(|w| {
                under.is_some() && w.win.as_ref().and_then(|w| window_hwnd(&w.window)) == under
            });
            if let Some(to) = target.filter(|&t| t != from && !self.wins[t].popup) {
                let p = self.wins[to].screen_to_logical(x, y);
                self.move_tab(el, tab, to, p);
                return;
            }
        }
        let alone = self.wins[from].tabs.len() == 1;
        if alone {
            // A janela inteira vai para o ponto (destacar criaria outra
            // igual).
            if let (Some((x, y)), Some(w)) = (at, &self.wins[from].win) {
                w.window
                    .set_outer_position(PhysicalPosition::new(x - 60, y - 16));
            }
            return;
        }
        let how = Open {
            at: at.map(|(x, y)| (x - 60, y - 16)),
            bounds: self.wins[from].bounds.map(|b| Bounds {
                maximized: false,
                ..b
            }),
            popup: false,
        };
        let Some(to) = self.create(el, &how) else {
            return;
        };
        self.move_tab(el, tab, to, None);
    }

    /// `window.open(url, nome, "width=…,height=…")`.
    fn popup(
        &mut self,
        el: &ActiveEventLoop,
        opener: TabId,
        child: u32,
        url: &str,
        features: &str,
    ) {
        let Some(src) = self.index_of_tab(opener) else {
            return;
        };
        let f = PopupFeatures::parse(features);
        let scale = self.wins[src].scale;
        let origin = self.cascade_from().unwrap_or((0, 0));
        let px = |v: f32| (v * scale).round() as i32;
        let bounds = Bounds {
            x: f.left.map_or(origin.0 + px(80.0), px),
            y: f.top.map_or(origin.1 + px(60.0), px),
            w: px(f.width.unwrap_or(500.0).clamp(300.0, 4000.0)) as u32,
            h: px(f.height.unwrap_or(600.0).clamp(240.0, 4000.0)) as u32,
            maximized: false,
        };
        let how = Open {
            bounds: Some(bounds),
            popup: true,
            at: None,
        };
        let Some(i) = self.create(el, &how) else {
            return;
        };
        let w = &mut self.wins[i];
        w.new_tab(url, false);
        if !no_opener(features) {
            w.link_opener(opener, child);
        }
        w.bring_to_front();
    }

    fn window_op(&mut self, el: &ActiveEventLoop, from: TabId, child: u32, op: WindowOp) {
        let found = self.wins.iter().enumerate().find_map(|(wi, w)| {
            let ti = w.tabs.iter().position(|t| {
                if child == 0 {
                    t.id == from
                } else {
                    t.content
                        .as_ref()
                        .is_some_and(|c| c.opener == Some(from) && c.child_no == child)
                }
            })?;
            Some((wi, ti))
        });
        let Some((wi, ti)) = found else { return };
        let from_url = self
            .wins
            .iter()
            .flat_map(|w| w.tabs.iter())
            .find(|t| t.id == from)
            .map(|t| t.url().to_string())
            .unwrap_or_default();
        let many = self.wins.len() > 1;
        let w = &mut self.wins[wi];
        let Some(tab) = w.tabs.iter().nth(ti).map(|t| t.id) else {
            return;
        };
        match op {
            WindowOp::Close => {
                // Como no HTML: um script só fecha o que um script abriu.
                let scripted = w
                    .tabs
                    .get(tab)
                    .is_some_and(|t| t.content.as_ref().is_some_and(|c| c.opener.is_some()));
                if !scripted {
                    return;
                }
                if w.hold_leave(tab, super::dialogs::Leave::Close) {
                    return;
                }
                if w.tabs.len() == 1 && many {
                    self.close(el, wi);
                } else {
                    w.close_tab(ti);
                }
            }
            WindowOp::Focus if child != 0 => {
                w.tabs.activate(ti);
                w.after_switch();
                w.bring_to_front();
            }
            WindowOp::Navigate(u)
                if child != 0
                    && super::navigable(&u)
                    && !super::panels::web_to_disk(&from_url, &u) =>
            {
                w.navigate_tab(tab, u, true);
            }
            _ => {}
        }
    }

    /// `postMessage` entre a aba que abriu e as que ela abriu.
    #[allow(clippy::too_many_arguments)]
    fn post_message(
        &self,
        from: TabId,
        opener: Option<TabId>,
        target_origin: &str,
        data: String,
        source_url: &str,
        to_opener: bool,
    ) {
        let origin = rush_engine::origin_of(source_url).unwrap_or_default();
        for t in self.wins.iter().flat_map(|w| w.tabs.iter()) {
            let wanted = if to_opener {
                opener == Some(t.id)
            } else {
                t.content.as_ref().is_some_and(|c| c.opener == Some(from))
            };
            if !wanted || !origin_matches(target_origin, t.url()) {
                continue;
            }
            if let Some(h) = t.content.as_ref().and_then(|c| c.host.as_ref()) {
                h.send(&ToRenderer::PostMessage {
                    data: data.clone(),
                    origin: origin.clone(),
                    source_is_opener: !to_opener,
                });
            }
        }
    }

    /// Uma linha de `RUSH_UI_SCRIPT`.
    fn script(&mut self, el: &ActiveEventLoop, line: &str) {
        if line == "quit" {
            el.exit();
            return;
        }
        if line == "dump" {
            for (i, w) in self.wins.iter().enumerate() {
                w.script_dump(i + 1);
            }
            return;
        }
        let (n, rest) = line.split_once(' ').unwrap_or((line, ""));
        let (op, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        if n == "pip" {
            return self.pip_script(line.split_once(' ').map_or("", |l| l.1));
        }
        let i = n.parse::<usize>().unwrap_or(0).wrapping_sub(1);
        match self.wins.get_mut(i) {
            Some(w) => w.script(op, rest),
            None => eprintln!("roteiro: não há janela {n}"),
        }
    }

    // ------------------------------------------------------------- sessão

    fn state(&self) -> State {
        let mut s = State::default();
        let front = self.front_index();
        for (i, w) in self.wins.iter().enumerate() {
            if w.popup {
                continue;
            }
            let snap = w.session_snapshot();
            if snap.tabs.is_empty() {
                continue;
            }
            if front == Some(i) {
                s.focused = s.windows.len();
            }
            s.windows.push(snap);
        }
        if s.windows.is_empty() {
            s.windows.extend(self.last_normal.clone());
        }
        s
    }

    fn save_session(&mut self) {
        let s = self.state();
        if !s.windows.is_empty() {
            self.session.update(s);
        }
    }

    /// Fechando o navegador: sessão, limpezas pedidas e configurações.
    fn on_exit(&mut self) {
        if std::mem::replace(&mut self.exited, true) {
            return;
        }
        self.save_session();
        let p = settings::store().get().privacy.clone();
        if let Some(w) = self.wins.first_mut() {
            if p.clear_history_on_exit {
                w.clear_data("history");
            }
            if p.clear_cookies_on_exit {
                crate::site_data::clear_for_good();
                w.clear_data("cookies");
            }
            if p.clear_cache_on_exit {
                w.clear_data("cache");
            }
        }
        if p.clear_history_on_exit {
            self.session.forget();
        } else {
            self.session.flush();
        }
        crate::passwords::on_exit();
        settings::store().flush();
        session::forget_recover();
        self.running.finish();
    }

    // ------------------------------------------------------------ pedidos

    fn serve(&mut self, el: &ActiveEventLoop) {
        loop {
            let list = std::mem::take(&mut *self.ctx.shared.requests.borrow_mut());
            if list.is_empty() {
                break;
            }
            for r in list {
                self.serve_one(el, r);
            }
        }
    }

    fn serve_one(&mut self, el: &ActiveEventLoop, r: Request) {
        match r {
            Request::NewWindow(urls) => {
                if crate::profile::is_private() && urls.is_empty() {
                    // `Ctrl+N` é sempre uma janela comum.
                    launch::open_normal(Launch {
                        new_window: true,
                        ..Launch::default()
                    });
                } else {
                    self.new_window(el, &urls);
                }
            }
            Request::Private(urls) => {
                if crate::profile::is_private() {
                    self.new_window(el, &urls);
                } else {
                    launch::open_private(urls);
                }
            }
            Request::Normal(l) => launch::open_normal(l),
            Request::Reopen(s) => {
                crate::newtab::reopened(&s);
                self.reopen(el, &s);
            }
            Request::Recover => self.recover(el),
            Request::Cursor(icon, scale) => {
                let made = crate::cursors::draw(icon, scale).and_then(|a| {
                    let hot = a.hot;
                    CustomCursor::from_rgba(a.px, a.side, a.side, hot.0, hot.1).ok()
                });
                let made = made.map(|c| el.create_custom_cursor(c));
                let key = (icon, (scale * 100.0).round() as u32);
                self.ctx.shared.cursors.borrow_mut().insert(key, made);
                for w in &self.wins {
                    w.update_cursor();
                    w.devtools_cursor();
                }
            }
            Request::Resume => self.resume(el),
            Request::Detach { tab, at } => self.detach(el, tab, at),
            Request::MoveTab { tab, to } => {
                if let Some(i) = self.index_of(to) {
                    self.move_tab(el, tab, i, None);
                }
            }
            Request::Popup {
                opener,
                child,
                url,
                features,
            } => self.popup(el, opener, child, &url, &features),
            Request::WindowOp { from, child, op } => self.window_op(el, from, child, op),
            Request::ChildGone { opener, child } => {
                if let Some(i) = self.index_of_tab(opener) {
                    if let Some(h) = self.wins[i].host_of_tab(opener) {
                        h.send(&ToRenderer::WindowClosed(child));
                    }
                }
            }
            Request::PostMessage {
                from,
                opener,
                target_origin,
                data,
                source_url,
                to_opener,
            } => self.post_message(from, opener, &target_origin, data, &source_url, to_opener),
            Request::Close(id) => {
                if let Some(i) = self.index_of(id) {
                    if !self.wins[i].hold_window(super::dialogs::Leave::Window) {
                        self.close(el, i);
                    }
                }
            }
            Request::ShowTab(tab) => {
                if let Some(w) = self.index_of_tab(tab).map(|i| &mut self.wins[i]) {
                    if let Some(i) = w.tabs.index_of(tab) {
                        w.tabs.activate(i);
                        w.after_switch();
                    }
                    w.bring_to_front();
                }
            }
            Request::Pip(ask) => self.open_pip(el, *ask),
            Request::Quit => {
                let quit = super::dialogs::Leave::Quit;
                if !self.wins.iter_mut().any(|w| w.hold_window(quit.clone())) {
                    el.exit();
                }
            }
        }
    }

    /// Outro processo do Rush (um link clicado em outro programa, a lista
    /// da barra de tarefas, abrir o Rush de novo).
    fn on_remote(&mut self, el: &ActiveEventLoop, l: Launch) {
        let target = self
            .front_index()
            .filter(|_| !l.new_window && !l.urls.is_empty());
        match target {
            Some(i) => {
                for u in &l.urls {
                    self.wins[i].new_tab(u, false);
                }
                self.wins[i].blur_url();
                self.wins[i].bring_to_front();
            }
            None => self.new_window(el, &l.urls),
        }
    }
}

/// A origem `target` (`*`, uma origem ou uma URL) aceita a página `url`?
fn origin_matches(target: &str, url: &str) -> bool {
    if target == "*" {
        return true;
    }
    let tab = rush_engine::origin_of(url).unwrap_or_default();
    let want = rush_engine::origin_of(target).unwrap_or_else(|| target.to_string());
    !tab.is_empty() && tab == want
}

/// `noopener`/`noreferrer`: a janela nova não sabe quem a abriu.
pub(super) fn no_opener(features: &str) -> bool {
    features.split([',', ';', ' ']).any(|p| {
        let (k, v) = p.split_once('=').unwrap_or((p, "1"));
        matches!(
            k.trim().to_ascii_lowercase().as_str(),
            "noopener" | "noreferrer"
        ) && !matches!(v.trim(), "0" | "no" | "false")
    })
}

/// Medidas do terceiro argumento de `window.open` (px CSS).
#[derive(Debug, Default, PartialEq)]
pub(super) struct PopupFeatures {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub left: Option<f32>,
    pub top: Option<f32>,
}

impl PopupFeatures {
    pub fn parse(s: &str) -> PopupFeatures {
        let mut f = PopupFeatures::default();
        for part in s.split([',', ';', ' ']) {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let v = v.trim().trim_end_matches("px").parse::<f32>().ok();
            let v = v.filter(|v| v.is_finite() && v.abs() < 100_000.0);
            match k.trim().to_ascii_lowercase().as_str() {
                "width" | "innerwidth" => f.width = v.filter(|v| *v > 0.0),
                "height" | "innerheight" => f.height = v.filter(|v| *v > 0.0),
                "left" | "screenx" => f.left = v,
                "top" | "screeny" => f.top = v,
                _ => {}
            }
        }
        f
    }

    /// Pede janela própria? Regra do HTML ("is popup"): `popup` manda; sem
    /// ele, quem pede tamanho quer uma janela.
    pub fn wants_window(s: &str) -> bool {
        for part in s.split([',', ';', ' ']) {
            let (k, v) = part.split_once('=').unwrap_or((part, "1"));
            if k.trim().eq_ignore_ascii_case("popup") {
                return !matches!(v.trim(), "0" | "no" | "false");
            }
        }
        let f = PopupFeatures::parse(s);
        f.width.is_some() || f.height.is_some()
    }
}

/// O retângulo aparece em algum monitor (`(x, y, w, h)` de cada um)? Uma
/// tira de pelo menos 100×40 px basta para a pessoa alcançar a janela.
fn reachable(b: &Bounds, monitors: &[(i32, i32, u32, u32)]) -> bool {
    monitors.iter().any(|&(mx, my, mw, mh)| {
        let w = (b.x + b.w as i32).min(mx + mw as i32) - b.x.max(mx);
        let top_inside = b.y >= my - 8 && b.y + 40 <= my + mh as i32;
        w >= 100 && top_inside
    })
}

impl ApplicationHandler<UserEvent> for Browser {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.wins.is_empty() {
            self.open_startup(el);
            self.serve(el);
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        for w in &mut self.wins {
            w.on_wake(cause);
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.serve(el);
        let mut next: Option<Instant> = None;
        let mut dirty = false;
        for w in &mut self.wins {
            if let Some(at) = w.before_wait() {
                next = Some(next.map_or(at, |n| n.min(at)));
            }
            dirty |= w.cfg.take_session_dirty();
        }
        // Uma configuração mudada pode ter deixado pedidos.
        self.serve(el);
        if dirty {
            self.save_session();
        }
        self.running.check_stable();
        self.check_pip();
        self.enforce_budget();
        if let Some(at) = self.nap_check {
            next = Some(next.map_or(at, |n| n.min(at)));
        }
        *self.ctx.shared.list.borrow_mut() = self
            .wins
            .iter()
            .filter(|w| !w.popup && !w.tabs.is_empty())
            .filter_map(|w| {
                Some(WinInfo {
                    id: w.window_id()?,
                    title: w.tabs.active().title.clone(),
                    tabs: w.tabs.iter().map(OpenTab::of).collect(),
                })
            })
            .collect();
        self.ctx.shared.printing.set(
            self.wins
                .iter()
                .find(|w| w.is_printing())
                .and_then(App::window_id),
        );
        el.set_control_flow(match next {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }

    fn user_event(&mut self, el: &ActiveEventLoop, ev: UserEvent) {
        use crate::notify::Notice;
        let to = match &ev {
            UserEvent::Remote(..) => {
                if let UserEvent::Remote(l, ack) = ev {
                    self.on_remote(el, l);
                    self.serve(el);
                    if let Some(a) = ack {
                        let _ = a.try_send(());
                    }
                }
                return;
            }
            UserEvent::Script(line) => {
                self.script(el, line);
                return self.serve(el);
            }
            UserEvent::Fetched { tab, .. }
            | UserEvent::Login { tab, .. }
            | UserEvent::FilePicked { tab, .. }
            | UserEvent::SavePage { tab, .. }
            | UserEvent::DropRead { tab, .. }
            | UserEvent::Pasted { tab, .. }
            | UserEvent::PrivilegedReply { tab, .. } => self.index_of_tab(*tab),
            UserEvent::Dropped(id, _)
            | UserEvent::DropLate(id, _)
            | UserEvent::Shot(id, _)
            | UserEvent::Suggest(id, _)
            | UserEvent::Spelling(id, ..) => self.index_of(*id),
            // Só uma janela imprime de cada vez.
            UserEvent::Print(_) => self.wins.iter().position(App::is_printing),
            UserEvent::Host { id, .. } | UserEvent::FocusHost(id) => {
                self.wins.iter().position(|w| w.owns_host(*id))
            }
            UserEvent::Notice(Notice::Open(..) | Notice::DownloadDone(..)) => self.front_index(),
            // Favoritos, permissões…: todas as janelas mostram.
            UserEvent::Notice(n) => {
                for w in &mut self.wins {
                    w.on_notice(n.clone());
                }
                return self.serve(el);
            }
        };
        if let Some(i) = to {
            self.wins[i].on_user_event(ev);
        }
        self.serve(el);
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.pip_event(id, &event) {
            return self.serve(el);
        }
        let Some(i) = self.index_of(id) else { return };
        // Num roteiro de teste, o mouse de quem usa a máquina não entra.
        if super::script::on()
            && matches!(
                event,
                WindowEvent::CursorMoved { .. }
                    | WindowEvent::CursorLeft { .. }
                    | WindowEvent::MouseInput { .. }
                    | WindowEvent::MouseWheel { .. }
            )
        {
            return;
        }
        if let WindowEvent::Focused(true) = event {
            self.front = Some(id);
        }
        self.wins[i].on_window_event(event);
        self.serve(el);
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.on_exit();
    }
}

// ----------------------------------------------------- o lado de uma janela

impl App {
    /// Cria a janela do sistema.
    fn open_window(
        &mut self,
        el: &ActiveEventLoop,
        how: &Open,
        cascade: Option<(i32, i32)>,
    ) -> Result<(), String> {
        let mut attrs = Window::default_attributes()
            .with_title(crate::profile::app_name())
            .with_window_icon(window_icon())
            .with_inner_size(LogicalSize::new(1280.0, 820.0))
            .with_min_inner_size(if how.popup {
                LogicalSize::new(260.0, 200.0)
            } else {
                LogicalSize::new(520.0, 360.0)
            })
            // Num roteiro de teste, a janela não toma o foco de ninguém.
            .with_active(!super::script::on())
            .with_theme(self.cfg.window_theme());
        attrs = super::topbar::attributes(attrs, &self.cfg.s);
        #[cfg(windows)]
        {
            // O alvo de arrastar e soltar é o nosso (`dropin.rs`).
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs.with_drag_and_drop(false);
        }
        let monitors: Vec<_> = el
            .available_monitors()
            .map(|m| {
                let (p, s) = (m.position(), m.size());
                (p.x, p.y, s.width, s.height)
            })
            .collect();
        if let Some(b) = how.bounds {
            attrs = attrs.with_inner_size(PhysicalSize::new(b.w, b.h));
            if how.at.is_none() && reachable(&b, &monitors) {
                attrs = attrs.with_position(PhysicalPosition::new(b.x, b.y));
            }
            attrs = attrs.with_maximized(b.maximized);
        }
        if let Some((x, y)) = how.at {
            attrs = attrs.with_position(PhysicalPosition::new(x, y));
        } else if let (Some((x, y)), None) = (cascade, how.bounds) {
            attrs = attrs.with_position(PhysicalPosition::new(x + 32, y + 32));
        }
        let window = el
            .create_window(attrs)
            .map(Rc::new)
            .map_err(|e| format!("não foi possível criar a janela: {e}"))?;
        let context = softbuffer::Context::new(window.clone())
            .map_err(|e| format!("falha ao iniciar a superfície de desenho: {e}"))?;
        let surface = softbuffer::Surface::new(&context, window.clone())
            .map_err(|e| format!("falha ao criar a superfície de desenho: {e}"))?;
        // Acentos e teclados com IME (japonês, chinês…).
        window.set_ime_allowed(true);
        self.scale = window.scale_factor() as f32;
        self.id = Some(window.id());
        if let Some(h) = window_hwnd(&window) {
            rush_sys::on_session_end(h, crate::crashes::session_ended);
        }
        self.win = Some(Win {
            drops: None,
            window,
            surface,
            _context: context,
        });
        self.note_bounds();
        if let (Some(b), Some(cur)) = (how.bounds, self.bounds.as_mut()) {
            // Nasceu maximizada: guarda o tamanho "restaurado" certo.
            if b.maximized {
                *cur = b;
            }
        }
        let drops = self.accept_drops();
        if let Some(w) = &mut self.win {
            w.drops = drops;
        }
        self.apply_runtime_prefs();
        self.sync_frame();
        Ok(())
    }

    pub(super) fn window_id(&self) -> Option<WindowId> {
        self.id
    }

    /// O processo é de uma aba desta janela (ou do painel dela)?
    fn owns_host(&self, hid: u64) -> bool {
        self.tab_of_host(hid).is_some() || self.devtools_owns(hid) || self.print_owns(hid)
    }

    pub(super) fn bring_to_front(&self) {
        if let Some(w) = &self.win {
            w.window.set_minimized(false);
            w.window.focus_window();
        }
    }

    pub(super) fn request_close_window(&self) {
        if let Some(id) = self.window_id() {
            self.shared.ask(Request::Close(id));
        }
    }

    /// Lembra posição e tamanho (o "restaurado", não o de maximizada nem o
    /// de tela cheia).
    pub(super) fn note_bounds(&mut self) {
        let Some(w) = &self.win else { return };
        let maximized = w.window.is_maximized();
        if w.window.is_minimized() == Some(true) || self.fullscreen.is_some() {
            return;
        }
        if maximized {
            if let Some(b) = self.bounds.as_mut() {
                if !b.maximized {
                    b.maximized = true;
                    self.cfg.mark_session();
                }
                return;
            }
        }
        let Ok(p) = w.window.outer_position() else {
            return;
        };
        let s = w.window.inner_size();
        let b = Bounds {
            x: p.x,
            y: p.y,
            w: s.width,
            h: s.height,
            maximized,
        };
        if s.width > 0 && self.bounds != Some(b) {
            self.bounds = Some(b);
            self.cfg.mark_session();
        }
    }

    /// Ponto da tela (px físicos) → px lógicos desta janela.
    pub(super) fn screen_to_logical(&self, x: i32, y: i32) -> Option<(f32, f32)> {
        let p = self.win.as_ref()?.window.inner_position().ok()?;
        Some(((x - p.x) as f32 / self.scale, (y - p.y) as f32 / self.scale))
    }

    /// Ponto desta janela (px lógicos) → tela (px físicos).
    pub(super) fn logical_to_screen(&self, x: f32, y: f32) -> Option<(i32, i32)> {
        let p = self.win.as_ref()?.window.inner_position().ok()?;
        Some((
            p.x + (x * self.scale).round() as i32,
            p.y + (y * self.scale).round() as i32,
        ))
    }

    /// Vale oferecer de volta no `Ctrl+Shift+T`?
    fn worth_reopening(&self) -> bool {
        self.tabs
            .iter()
            .any(|t| !t.url().is_empty() && t.url() != super::HOME)
    }

    /// Tira a aba desta janela, com o processo e tudo (ele solta a
    /// superfície e ganha outra na janela nova).
    fn take_tab(&mut self, id: TabId) -> Option<Tab<TabContent>> {
        if self.print.as_ref().is_some_and(|p| p.src == id) {
            self.close_print();
        }
        let mut t = self.tabs.take(id)?;
        if let Some(c) = t.content.as_mut() {
            if let Some(h) = c.host.as_mut().filter(|_| c.shown) {
                h.hide();
            }
            c.shown = false;
            c.frames.set_visible(false);
            c.videos.clear();
            if let Some(p) = c.devtools.as_deref_mut() {
                p.conceal();
            }
        }
        self.x.popups.remove(&id);
        self.x.drag = None;
        self.page_valid = false;
        self.cfg.mark_session();
        Some(t)
    }

    fn settle_after_take(&mut self) {
        if self.tabs.visible_indices().is_empty() {
            // Só sobraram abas de outros espaços de trabalho.
            let u = self.cfg.new_tab_url();
            self.new_tab(&u, false);
        } else {
            self.after_switch();
        }
    }

    /// Recebe uma aba de outra janela; `at` (px lógicos) é onde ela foi
    /// solta na barra.
    fn adopt_tab(&mut self, tab: Tab<TabContent>, at: Option<(f32, f32)>) {
        let id = tab.id;
        let slot = at.and_then(|(x, y)| {
            let g = self.geom();
            self.drop_target(&g, x, y, id)
        });
        let index = slot.map(|d| {
            d.before
                .and_then(|b| self.tabs.index_of(b))
                .unwrap_or(self.tabs.len())
        });
        self.tabs.adopt(tab, index);
        if let Some(d) = slot {
            if d.pin {
                self.tabs.set_pinned(id, true);
            }
        }
        self.sync_tab_audio(id);
        self.after_switch();
        self.blur_url();
    }

    /// A aba ativa foi aberta pela página `opener`.
    fn link_opener(&mut self, opener: TabId, child: u32) {
        if self.tabs.is_empty() {
            return;
        }
        if let Some(c) = self.tabs.active_mut().content.as_mut() {
            c.opener = Some(opener);
            c.child_no = child;
            if let Some(h) = &c.host {
                h.send(&ToRenderer::SetOpener(true));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_features_follow_the_html_rules() {
        let f = PopupFeatures::parse("width=520, height=640px,left=-10,top=0,noopener");
        assert_eq!(
            f,
            PopupFeatures {
                width: Some(520.0),
                height: Some(640.0),
                left: Some(-10.0),
                top: Some(0.0),
            }
        );
        assert!(PopupFeatures::wants_window("width=520,height=640"));
        assert!(PopupFeatures::wants_window("popup"));
        assert!(PopupFeatures::wants_window("popup=yes"));
        assert!(!PopupFeatures::wants_window("popup=0,width=300"));
        assert!(!PopupFeatures::wants_window(""));
        assert!(!PopupFeatures::wants_window("noopener,noreferrer"));
        assert!(!PopupFeatures::wants_window("width=abc"));
        assert!(no_opener("width=1,noopener") && no_opener("noreferrer=1"));
        assert!(!no_opener("width=1") && !no_opener("noopener=0"));
    }

    #[test]
    fn saved_position_must_be_reachable() {
        let mons = [(0, 0, 1920, 1080), (-1280, 0, 1280, 1024)];
        let b = |x, y| Bounds {
            x,
            y,
            w: 1000,
            h: 700,
            maximized: false,
        };
        assert!(reachable(&b(100, 100), &mons));
        assert!(reachable(&b(-1200, 50), &mons));
        // Monitor desligado, só uma beirada, ou barra de título fora.
        assert!(!reachable(&b(2500, 100), &mons));
        assert!(!reachable(&b(1880, 100), &mons));
        assert!(!reachable(&b(100, -300), &mons));
        assert!(!reachable(&b(100, 1070), &mons));
        assert!(!reachable(&b(0, 0), &[]));
    }

    #[test]
    fn message_target_origin() {
        assert!(origin_matches("*", "https://a.test/x"));
        assert!(origin_matches("https://a.test", "https://a.test/x"));
        assert!(origin_matches("https://a.test/y", "https://a.test/x"));
        assert!(!origin_matches("https://b.test", "https://a.test/x"));
        assert!(!origin_matches("https://b.test", "about:blank"));
    }
}
