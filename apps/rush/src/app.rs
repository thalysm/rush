//! Aplicação: janela, eventos, abas e ligação com o motor.
//!
//! O laço de eventos usa `ControlFlow::Wait`: sem eventos, a aplicação não
//! consome CPU (nada de polling nem de redesenho contínuo). Carregamentos
//! rodam em threads e acordam a interface por `EventLoopProxy`. Só enquanto
//! há animação visível ou rolagem suave em curso o laço acorda por relógio
//! (`ControlFlow::WaitUntil`, no máximo ~60 quadros/s), e cada quadro pinta
//! só o que mudou (ver `raster` e o ADR 0010).

use std::num::NonZeroU32;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rush_core::motion::{SCROLL_MS, SCROLL_PAGE_MS};
use rush_core::{display_host, resolve_input, FrameClock, SmoothScroll, TabId, Tabs};
use rush_engine::{Images, Live, Page, Update, WebFont};
use rush_gfx::{Color, FontSpec, Rect};
use rush_paint::Canvas;
use rush_text::Fonts;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{
    ElementState, KeyEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

use crate::internal::{error_page, AppLoader, HOME};
use crate::raster::{self, PageRaster};
use crate::ui::{self, Geom, Painter, CARD_RADIUS, SIDEBAR_W, THEME};
use crate::webfonts::{self, Fetch};

pub enum UserEvent {
    Loaded {
        tab: TabId,
        seq: u64,
        url: String,
        result: Result<Box<Page>, String>,
        /// Fontes da web que chegaram dentro do prazo do primeiro desenho.
        fonts: Vec<WebFont>,
    },
    /// Imagens da página, que chegam depois do texto.
    Images {
        tab: TabId,
        seq: u64,
        images: Images,
    },
    /// Fontes da web que chegaram depois do primeiro desenho.
    Fonts {
        tab: TabId,
        seq: u64,
        fonts: Vec<WebFont>,
    },
    /// O JS de uma página tem trabalho (resposta de rede): ver `crate::js`.
    Js,
}

pub struct TabContent {
    page: Page,
    /// Dono das fontes da web desta página no registro de fontes.
    font_owner: u64,
    /// Documento vivo: layout corrente (para o viewport em que foi
    /// calculado), `:hover`, animações e transições. Abas em segundo plano o
    /// descartam para economizar memória.
    live: Option<Live>,
    layout_ms: u32,
    /// Identidade do layout corrente: muda a cada layout novo, e o raster da
    /// página então repinta tudo (ver [`next_gen`]).
    generation: u64,
    /// Rolagem suave (a posição exibida fica em `Tab::scroll_y`).
    scroll: SmoothScroll,
}

/// Px CSS por "dente" da roda do mouse (o mesmo do Chrome).
const WHEEL_STEP: f32 = 100.0;

/// Gerações de layout, únicas entre abas.
fn next_gen() -> u64 {
    static GEN: AtomicU64 = AtomicU64::new(1);
    GEN.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    None,
    Back,
    Forward,
    Reload,
    Compact,
    Url,
    Tab(usize),
    TabClose(usize),
    NewTab,
    Page,
}

struct Win {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    _context: softbuffer::Context<Rc<Window>>,
}

pub struct App {
    proxy: EventLoopProxy<UserEvent>,
    loader: Arc<AppLoader>,
    fonts: Fonts,
    win: Option<Win>,
    tabs: Tabs<TabContent>,
    start_url: String,
    mouse: (f32, f32),
    hover: Hit,
    hover_link: Option<String>,
    mods: ModifiersState,
    url_focus: bool,
    url_text: String,
    url_cursor: usize,
    url_all: bool,
    compact: bool,
    peek: bool,
    scale: f32,
    /// Origem do relógio dos quadros e das animações.
    epoch: Instant,
    clock: FrameClock,
    /// Janela minimizada ou coberta: nada de quadros.
    hidden: bool,
    /// Quadro inteiro da janela (px físicos), mantido entre quadros para
    /// recompor só o que mudou.
    frame: Vec<u32>,
    frame_size: (u32, u32),
    raster: PageRaster,
    /// A interface mudou: o próximo quadro recompõe a janela inteira.
    full: bool,
    /// Áreas do documento (px CSS) a repintar no raster.
    damage: Vec<Rect>,
    /// Áreas do cartão (px CSS da janela da página) a recompor (`fixed`).
    fixed_damage: Vec<Rect>,
    /// Rolagem (px físicos) do último quadro composto.
    shown_scroll: Option<i32>,
    /// Tempo do último quadro (ms), para o rodapé.
    frame_ms: f32,
    /// Reavaliar o que está sob o ponteiro (a rolagem suave terminou).
    rehover: bool,
    /// JS das páginas (`RUSH_JS=1`, ADR 0011).
    js: crate::js::Pages,
}

impl App {
    pub fn new(
        proxy: EventLoopProxy<UserEvent>,
        fonts: Fonts,
        loader: AppLoader,
        start_url: String,
    ) -> Self {
        let js = crate::js::Pages::new(proxy.clone());
        Self {
            js,
            proxy,
            loader: Arc::new(loader),
            fonts,
            win: None,
            tabs: Tabs::new(),
            start_url,
            mouse: (0.0, 0.0),
            hover: Hit::None,
            hover_link: None,
            mods: ModifiersState::empty(),
            url_focus: false,
            url_text: String::new(),
            url_cursor: 0,
            url_all: false,
            compact: false,
            peek: false,
            scale: 1.0,
            epoch: Instant::now(),
            clock: FrameClock::new(60.0),
            hidden: false,
            frame: Vec::new(),
            frame_size: (0, 0),
            raster: PageRaster::new(),
            full: true,
            damage: Vec::new(),
            fixed_damage: Vec::new(),
            shown_scroll: None,
            frame_ms: 0.0,
            rehover: false,
        }
    }

    // ------------------------------------------------------------ helpers

    fn scale(&self) -> f32 {
        self.scale
    }

    fn logical_size(&self) -> (f32, f32) {
        let Some(w) = &self.win else {
            return (1280.0, 800.0);
        };
        let s = w.window.inner_size();
        let k = self.scale();
        (s.width as f32 / k, s.height as f32 / k)
    }

    fn geom(&self) -> Geom {
        let (w, h) = self.logical_size();
        Geom::new(w, h, self.tabs.len(), self.compact, self.peek)
    }

    /// A interface mudou: recompõe a janela inteira no próximo quadro (a
    /// página em si só é repintada se o conteúdo dela mudou).
    fn redraw(&mut self) {
        self.full = true;
        self.request_frame();
    }

    fn request_frame(&self) {
        if let Some(w) = &self.win {
            w.window.request_redraw();
        }
    }

    /// Relógio das animações e da rolagem (ms desde o início).
    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64() * 1000.0
    }

    /// Guarda o que um quadro ou o hover mudou na página ativa (para o
    /// próximo quadro).
    fn absorb(&mut self, up: Update) {
        if up.is_empty() {
            return;
        }
        if up.full {
            if let Some(c) = self.tabs.active_mut().content.as_mut() {
                c.generation = next_gen();
            }
            self.damage.clear();
            self.fixed_damage.clear();
        } else {
            self.damage.extend(up.page);
            self.fixed_damage.extend(up.fixed);
        }
    }

    fn reduced_motion() -> bool {
        rush_engine::prefers_reduced_motion()
    }

    fn update_title(&self) {
        if let Some(w) = &self.win {
            if !self.tabs.is_empty() {
                w.window
                    .set_title(&format!("{} — Rush", self.tabs.active().title));
            }
        }
    }

    /// Descarta o layout das abas que não estão visíveis.
    fn trim_inactive(&mut self) {
        let active = self.tabs.active_index();
        for (i, t) in self.tabs.iter_mut().enumerate() {
            if i != active {
                if let Some(c) = &mut t.content {
                    c.live = None;
                }
            }
        }
    }

    fn sync_url_text(&mut self) {
        if !self.url_focus && !self.tabs.is_empty() {
            self.url_text = self.tabs.active().url().to_string();
            self.url_cursor = self.url_text.len();
        }
    }

    // --------------------------------------------------------- navigation

    fn navigate_tab(&mut self, id: TabId, url: String, push: bool) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if push {
            tab.history.push(&url);
        }
        tab.loading = true;
        tab.nav_seq += 1;
        if tab.content.is_none() {
            tab.title = display_host(&url).to_string();
        }
        let seq = tab.nav_seq;
        let loader = self.loader.clone();
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("rush-load".into())
            .spawn(move || {
                let decoder = rush_image::Decoder;
                // Documento (texto e CSS) primeiro. As fontes da web seguram
                // o primeiro desenho por até `FONT_BUDGET` (como o bloqueio
                // de texto do navegador); as imagens vêm depois, sem segurar.
                let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    rush_engine::load_document(&url, &*loader, Some(&decoder)).map(|page| {
                        let (images, fonts) = page.subresource_requests(&*loader);
                        (page, images, fonts)
                    })
                }));
                let (result, images, fonts) = match outcome {
                    Ok(Ok((page, images, fonts))) => (Ok(Box::new(page)), images, fonts),
                    Ok(Err(e)) => (Err(e.to_string()), Vec::new(), Vec::new()),
                    Err(_) => (
                        Err("falha interna do motor ao processar a página".to_string()),
                        Vec::new(),
                        Vec::new(),
                    ),
                };
                let fonts = if webfonts::disabled() {
                    Vec::new()
                } else {
                    fonts
                };
                let t0 = Instant::now();
                let mut loaded = Some((url, result));
                webfonts::fetch_all(
                    loader,
                    fonts,
                    images,
                    decoder,
                    webfonts::FONT_BUDGET,
                    |ev| {
                        let ev = match ev {
                            Fetch::Early(fonts) => {
                                let Some((url, mut result)) = loaded.take() else {
                                    return;
                                };
                                if let Ok(page) = &mut result {
                                    page.stats.font_ms = t0.elapsed().as_millis() as u32;
                                }
                                UserEvent::Loaded {
                                    tab: id,
                                    seq,
                                    url,
                                    result,
                                    fonts,
                                }
                            }
                            Fetch::Late(f) => UserEvent::Fonts {
                                tab: id,
                                seq,
                                fonts: vec![f],
                            },
                            Fetch::Images(images) => UserEvent::Images {
                                tab: id,
                                seq,
                                images,
                            },
                        };
                        let _ = proxy.send_event(ev);
                    },
                );
            });
        if spawned.is_err() {
            if let Some(tab) = self.tabs.get_mut(id) {
                tab.loading = false;
            }
        }
        self.sync_url_text();
        self.redraw();
    }

    fn navigate(&mut self, url: String) {
        if self.tabs.is_empty() {
            return;
        }
        let id = self.tabs.active().id;
        self.navigate_tab(id, url, true);
    }

    fn new_tab(&mut self, url: &str, focus: bool) {
        let id = self.tabs.open();
        self.trim_inactive();
        self.navigate_tab(id, url.to_string(), true);
        if focus {
            self.focus_url();
        }
        self.update_title();
    }

    fn new_background_tab(&mut self, url: String) {
        let active = self.tabs.active_index();
        let id = self.tabs.open();
        self.tabs.activate(active);
        self.navigate_tab(id, url, true);
    }

    fn close_tab(&mut self, index: usize) {
        let Some(id) = self.tabs.iter().nth(index).map(|t| t.id) else {
            return;
        };
        if self.tabs.len() == 1 {
            // Como no Zen: fechar a última aba não fecha o navegador,
            // abre uma aba nova no lugar.
            self.tabs.activate(index);
            self.new_tab(HOME, true);
        }
        self.tabs.close(id);
        self.drop_unused_fonts();
        self.after_switch();
        if self.tabs.active().url() == HOME {
            self.focus_url();
        }
    }

    fn after_switch(&mut self) {
        self.trim_inactive();
        self.url_focus = false;
        self.sync_url_text();
        self.update_title();
        self.redraw();
    }

    fn back(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let tab = self.tabs.active_mut();
        if let Some(u) = tab.history.back().map(str::to_owned) {
            let id = tab.id;
            self.navigate_tab(id, u, false);
        }
    }

    fn forward(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let tab = self.tabs.active_mut();
        if let Some(u) = tab.history.forward().map(str::to_owned) {
            let id = tab.id;
            self.navigate_tab(id, u, false);
        }
    }

    fn reload(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let tab = self.tabs.active();
        let (id, url) = (tab.id, tab.url().to_string());
        if !url.is_empty() {
            self.navigate_tab(id, url, false);
        }
    }

    fn on_loaded(
        &mut self,
        id: TabId,
        seq: u64,
        url: String,
        result: Result<Box<Page>, String>,
        fonts: Vec<WebFont>,
    ) {
        let loader = self.loader.clone();
        let card = self.geom().card;
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if tab.nav_seq != seq {
            return; // resposta de uma navegação já substituída
        }
        let mut page = match result {
            Ok(p) => *p,
            Err(msg) => {
                let mut p = Page::from_html(&url, &error_page(&url, &msg), &*loader);
                p.title = "Erro ao carregar".into();
                p
            }
        };
        tab.history.replace(&page.url);
        tab.title = if page.title == page.url {
            display_host(&page.url).to_string()
        } else {
            page.title.clone()
        };
        tab.loading = false;
        tab.scroll_y = 0.0;
        let font_owner = webfonts::owner(id.0, seq);
        let t0 = Instant::now();
        page.stats.fonts = webfonts::register(&self.fonts, font_owner, fonts);
        page.stats.font_ms += t0.elapsed().as_millis() as u32;
        tab.content = Some(TabContent {
            page,
            font_owner,
            live: None,
            generation: next_gen(),
            scroll: SmoothScroll::new(),
            layout_ms: 0,
        });
        if let Some(c) = tab.content.as_mut() {
            self.js.attach(id, &mut c.page, (card.w, card.h));
        }
        self.drop_unused_fonts();
        let is_active = self.tabs.active().id == id;
        if is_active {
            self.sync_url_text();
            self.update_title();
        } else {
            self.trim_inactive();
        }
        self.redraw();
    }

    fn on_images(&mut self, id: TabId, seq: u64, images: Images) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if tab.nav_seq != seq {
            return;
        }
        if let Some(c) = tab.content.as_mut() {
            c.page.stats.images = images.len();
            c.page.images.extend(images);
            // As imagens mudam tamanhos: o próximo quadro refaz o layout.
            if let Some(l) = c.live.as_mut() {
                l.invalidate();
            }
        }
        if self.tabs.active().id == id {
            self.redraw();
        }
    }

    /// Fontes que chegaram depois do primeiro desenho: registra e refaz o
    /// layout (as medidas do texto mudam).
    fn on_fonts(&mut self, id: TabId, seq: u64, fonts: Vec<WebFont>) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if tab.nav_seq != seq {
            return;
        }
        let Some(c) = tab.content.as_mut() else {
            return;
        };
        let n = webfonts::register(&self.fonts, c.font_owner, fonts);
        if n > 0 {
            c.page.stats.fonts += n;
            if let Some(l) = c.live.as_mut() {
                l.invalidate();
            }
            if self.tabs.active().id == id {
                self.redraw();
            }
        }
    }

    /// Solta as fontes da web de páginas que não estão mais em nenhuma aba.
    fn drop_unused_fonts(&self) {
        let live: Vec<u64> = self
            .tabs
            .iter()
            .filter_map(|t| t.content.as_ref().map(|c| c.font_owner))
            .collect();
        self.fonts.retain_owners(|o| live.contains(&o));
    }

    // ------------------------------------------------------------- url bar

    fn focus_url(&mut self) {
        self.url_focus = true;
        self.url_text = if self.tabs.is_empty() || self.tabs.active().url() == HOME {
            String::new()
        } else {
            self.tabs.active().url().to_string()
        };
        self.url_cursor = self.url_text.len();
        self.url_all = true;
        self.redraw();
    }

    fn blur_url(&mut self) {
        self.url_focus = false;
        self.url_all = false;
        self.sync_url_text();
        self.redraw();
    }

    fn url_key(&mut self, ev: &KeyEvent) -> bool {
        let ctrl = self.mods.control_key() || self.mods.super_key();
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => {
                let target = resolve_input(&self.url_text);
                self.url_focus = false;
                self.url_all = false;
                self.navigate(target);
            }
            Key::Named(NamedKey::Escape) => self.blur_url(),
            Key::Named(NamedKey::Backspace) => {
                if self.url_all {
                    self.url_text.clear();
                    self.url_cursor = 0;
                } else if let Some((i, _)) =
                    self.url_text[..self.url_cursor].char_indices().next_back()
                {
                    self.url_text.replace_range(i..self.url_cursor, "");
                    self.url_cursor = i;
                }
                self.url_all = false;
            }
            Key::Named(NamedKey::Delete) => {
                if self.url_all {
                    self.url_text.clear();
                    self.url_cursor = 0;
                } else if let Some(ch) = self.url_text[self.url_cursor..].chars().next() {
                    let end = self.url_cursor + ch.len_utf8();
                    self.url_text.replace_range(self.url_cursor..end, "");
                }
                self.url_all = false;
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if let Some((i, _)) = self.url_text[..self.url_cursor].char_indices().next_back() {
                    self.url_cursor = if self.url_all { 0 } else { i };
                }
                self.url_all = false;
            }
            Key::Named(NamedKey::ArrowRight) => {
                if let Some(ch) = self.url_text[self.url_cursor..].chars().next() {
                    self.url_cursor += ch.len_utf8();
                }
                if self.url_all {
                    self.url_cursor = self.url_text.len();
                }
                self.url_all = false;
            }
            Key::Named(NamedKey::Home) => {
                self.url_cursor = 0;
                self.url_all = false;
            }
            Key::Named(NamedKey::End) => {
                self.url_cursor = self.url_text.len();
                self.url_all = false;
            }
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("a") => self.url_all = true,
            _ => {
                let Some(text) = ev.text.as_ref().filter(|_| !ctrl) else {
                    return false;
                };
                let insert: String = text.chars().filter(|c| !c.is_control()).collect();
                if insert.is_empty() {
                    return false;
                }
                if self.url_all {
                    self.url_text.clear();
                    self.url_cursor = 0;
                    self.url_all = false;
                }
                self.url_text.insert_str(self.url_cursor, &insert);
                self.url_cursor += insert.len();
            }
        }
        true
    }

    // ------------------------------------------------------------- input

    fn hit(&self, x: f32, y: f32) -> Hit {
        let g = self.geom();
        if let Some(panel) = g.panel {
            if panel.contains(x, y) {
                for (r, h) in [
                    (g.back, Hit::Back),
                    (g.forward, Hit::Forward),
                    (g.reload, Hit::Reload),
                    (g.compact, Hit::Compact),
                    (g.url, Hit::Url),
                    (g.new_tab, Hit::NewTab),
                ] {
                    if r.contains(x, y) {
                        return h;
                    }
                }
                for (i, r) in g.tabs.iter().enumerate() {
                    if r.contains(x, y) {
                        let close = Rect::new(r.right() - 28.0, r.y + 5.0, 24.0, 24.0);
                        return if close.contains(x, y) {
                            Hit::TabClose(i)
                        } else {
                            Hit::Tab(i)
                        };
                    }
                }
                return Hit::None;
            }
        }
        if g.card.contains(x, y) {
            return Hit::Page;
        }
        Hit::None
    }

    fn page_link_at(&self, x: f32, y: f32) -> Option<String> {
        let g = self.geom();
        let tab = self.tabs.active();
        let c = tab.content.as_ref()?;
        let layout = &c.live.as_ref()?.tree;
        let href = layout.link_at(x - g.card.x, y - g.card.y + tab.scroll_y)?;
        c.page.resolve(href, &*self.loader)
    }

    fn on_mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        let mut changed = false;
        if self.compact {
            let peek = if self.peek {
                x < SIDEBAR_W + 12.0
            } else {
                x < 8.0
            };
            if peek != self.peek {
                self.peek = peek;
                changed = true;
            }
        }
        let hit = self.hit(x, y);
        self.page_hover(hit == Hit::Page);
        if hit == Hit::Page {
            self.js_mouse(x, y);
        }
        let link = if hit == Hit::Page {
            self.page_link_at(x, y)
        } else {
            None
        };
        if hit != self.hover || link != self.hover_link {
            self.hover = hit;
            self.hover_link = link;
            changed = true;
            if let Some(w) = &self.win {
                let icon = match hit {
                    Hit::Url => CursorIcon::Text,
                    Hit::Page if self.hover_link.is_some() => CursorIcon::Pointer,
                    Hit::None | Hit::Page => CursorIcon::Default,
                    _ => CursorIcon::Pointer,
                };
                w.window.set_cursor(icon);
            }
        }
        if changed {
            self.redraw();
        }
    }

    /// Atualiza `:hover` da página com o ponteiro (`inside` = sobre ela).
    fn page_hover(&mut self, inside: bool) {
        if self.tabs.is_empty() {
            return;
        }
        let now = self.now();
        let card = self.geom().card;
        let (mx, my) = self.mouse;
        let fonts = &self.fonts;
        let tab = self.tabs.active_mut();
        let scroll_y = tab.scroll_y;
        let Some(c) = tab.content.as_mut() else {
            return;
        };
        let Some(live) = c.live.as_mut() else {
            return;
        };
        let (vx, vy) = (mx - card.x, my - card.y);
        let point = inside.then_some(((vx, vy + scroll_y), (vx, vy)));
        fonts.set_scope(Some(c.font_owner));
        let t0 = Instant::now();
        if let Some(up) = live.hover_at(&c.page, point, fonts, now) {
            if up.full {
                c.layout_ms = t0.elapsed().as_millis() as u32;
            }
            self.absorb(up);
            self.request_frame();
        }
    }

    fn on_click(&mut self, button: MouseButton) {
        let (x, y) = self.mouse;
        let hit = self.hit(x, y);
        if button == MouseButton::Middle {
            match hit {
                Hit::Tab(i) | Hit::TabClose(i) => self.close_tab(i),
                Hit::Page => {
                    if !self.js_click(x, y, true) {
                        return;
                    }
                    if let Some(url) = self.page_link_at(x, y) {
                        self.new_background_tab(url);
                    }
                }
                _ => {}
            }
            return;
        }
        if button != MouseButton::Left {
            return;
        }
        if hit != Hit::Url && self.url_focus {
            self.blur_url();
        }
        match hit {
            Hit::Back => self.back(),
            Hit::Forward => self.forward(),
            Hit::Reload => self.reload(),
            Hit::Compact => {
                self.compact = !self.compact;
                self.peek = false;
                self.redraw();
            }
            Hit::Url => {
                if !self.url_focus {
                    self.focus_url();
                }
            }
            Hit::Tab(i) => {
                self.tabs.activate(i);
                self.after_switch();
            }
            Hit::TabClose(i) => self.close_tab(i),
            Hit::NewTab => self.new_tab(HOME, true),
            Hit::Page => {
                // Eventos do DOM antes do padrão: o JS pode cancelar o link.
                if !self.js_click(x, y, false) {
                    return;
                }
                if let Some(url) = self.page_link_at(x, y) {
                    let ctrl = self.mods.control_key() || self.mods.super_key();
                    if ctrl {
                        self.new_background_tab(url);
                    } else if !same_document(&url, self.tabs.active().url()) {
                        self.navigate(url);
                    }
                }
            }
            Hit::None => {}
        }
    }

    /// Rola `dy` px CSS. `dur` > 0 anima (rolagem suave, desligada com
    /// `prefers-reduced-motion`); 0 vai direto (trackpad, que já é suave).
    fn scroll_by(&mut self, dy: f32, dur: f64) {
        if self.tabs.is_empty() {
            return;
        }
        let now = self.now();
        let g = self.geom();
        let dur = if Self::reduced_motion() { 0.0 } else { dur };
        let tab = self.tabs.active_mut();
        let scroll_y = tab.scroll_y;
        let Some(c) = tab.content.as_mut() else {
            return;
        };
        let max = c
            .live
            .as_ref()
            .map_or(0.0, |l| (l.tree.height - g.card.h).max(0.0));
        if dur > 0.0 {
            c.scroll.scroll_by(dy, max, now, dur);
        } else {
            let target = (c.scroll.target() + dy).clamp(0.0, max);
            c.scroll.jump(target);
        }
        let pos = c.scroll.tick(now);
        if pos != scroll_y {
            tab.scroll_y = pos;
        }
        let animating = c.scroll.animating();
        if animating || pos != scroll_y {
            self.request_frame();
        }
        if !animating && pos != scroll_y {
            // Fim da rolagem: o que está sob o ponteiro mudou.
            let (x, y) = self.mouse;
            self.on_mouse_move(x, y);
        }
    }

    fn on_key(&mut self, ev: KeyEvent) {
        if ev.state != ElementState::Pressed {
            return;
        }
        let ctrl = self.mods.control_key() || self.mods.super_key();
        let alt = self.mods.alt_key();
        let shift = self.mods.shift_key();

        // Atalhos globais.
        match &ev.logical_key {
            Key::Named(NamedKey::F5) => return self.reload(),
            Key::Named(NamedKey::F6) => return self.focus_url(),
            Key::Named(NamedKey::BrowserBack) => return self.back(),
            Key::Named(NamedKey::BrowserForward) => return self.forward(),
            Key::Named(NamedKey::ArrowLeft) if alt => return self.back(),
            Key::Named(NamedKey::ArrowRight) if alt => return self.forward(),
            Key::Named(NamedKey::Tab) if ctrl => {
                self.tabs.activate_next(if shift { -1 } else { 1 });
                return self.after_switch();
            }
            Key::Character(c) if ctrl => match c.to_ascii_lowercase().as_str() {
                "l" => return self.focus_url(),
                "t" => return self.new_tab(HOME, true),
                "w" => {
                    let i = self.tabs.active_index();
                    return self.close_tab(i);
                }
                "r" => return self.reload(),
                "b" => {
                    self.compact = !self.compact;
                    self.peek = false;
                    return self.redraw();
                }
                _ => {}
            },
            _ => {}
        }

        if self.url_focus {
            if self.url_key(&ev) {
                self.redraw();
            }
            return;
        }
        // A página vê a tecla antes (e pode cancelar a rolagem).
        if !self.js_key(&ev) {
            return;
        }

        let (_, h) = self.logical_size();
        let page = (h - 2.0 * ui::GAP) * 0.9;
        match &ev.logical_key {
            Key::Named(NamedKey::ArrowDown) => self.scroll_by(48.0, SCROLL_MS),
            Key::Named(NamedKey::ArrowUp) => self.scroll_by(-48.0, SCROLL_MS),
            Key::Named(NamedKey::PageDown) => self.scroll_by(page, SCROLL_PAGE_MS),
            Key::Named(NamedKey::PageUp) => self.scroll_by(-page, SCROLL_PAGE_MS),
            Key::Named(NamedKey::Space) => {
                self.scroll_by(if shift { -page } else { page }, SCROLL_PAGE_MS)
            }
            Key::Named(NamedKey::Home) => self.scroll_by(-1e9, SCROLL_PAGE_MS),
            Key::Named(NamedKey::End) => self.scroll_by(1e9, SCROLL_PAGE_MS),
            Key::Named(NamedKey::Backspace) if alt => self.back(),
            _ => {}
        }
    }

    // ------------------------------------------------------------- render

    fn ensure_layout(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let now = self.now();
        let card = self.geom().card;
        let (vw, vh) = (card.w, card.h);
        let fonts = &self.fonts;
        let tab = self.tabs.active_mut();
        let Some(c) = &mut tab.content else {
            return;
        };
        // Só as fontes da web desta navegação entram na escolha de faces.
        fonts.set_scope(Some(c.font_owner));
        let t0 = Instant::now();
        match c.live.as_mut() {
            Some(l) if (l.width - vw).abs() <= 0.5 && (l.height - vh).abs() <= 0.5 => {}
            Some(l) => {
                l.resize(&c.page, vw, vh, fonts, now);
                c.layout_ms = t0.elapsed().as_millis() as u32;
                c.generation = next_gen();
            }
            None => {
                c.live = Some(Live::new(&c.page, vw, vh, fonts, now));
                c.layout_ms = t0.elapsed().as_millis() as u32;
                c.generation = next_gen();
            }
        }
        if let Some(l) = &c.live {
            c.scroll.clamp((l.tree.height - vh).max(0.0));
            tab.scroll_y = c.scroll.pos();
        }
    }

    /// Avança a rolagem suave e as animações da aba ativa até `now` e
    /// acumula o que precisa ser repintado.
    fn tick(&mut self, now: f64) {
        if self.tabs.is_empty() {
            return;
        }
        let card = self.geom().card;
        let fonts = &self.fonts;
        let tab = self.tabs.active_mut();
        let Some(c) = tab.content.as_mut() else {
            return;
        };
        let Some(live) = c.live.as_mut() else {
            return;
        };
        let was_scrolling = c.scroll.animating();
        c.scroll.clamp((live.tree.height - card.h).max(0.0));
        tab.scroll_y = c.scroll.tick(now);
        fonts.set_scope(Some(c.font_owner));
        let view = Rect::new(0.0, tab.scroll_y, card.w, card.h);
        let t0 = Instant::now();
        let up = live.frame(&c.page, now, view, fonts);
        if up.full {
            c.layout_ms = t0.elapsed().as_millis() as u32;
            // A altura da página pode ter mudado.
            c.scroll.clamp((live.tree.height - card.h).max(0.0));
            tab.scroll_y = c.scroll.pos();
        }
        if was_scrolling && !c.scroll.animating() {
            // Fim da rolagem: o que está sob o ponteiro mudou.
            self.rehover = true;
        }
        self.absorb(up);
    }

    /// Quando a aba ativa quer o próximo quadro (ms do relógio), se quer.
    fn wanted_frame(&self, now: f64) -> Option<f64> {
        if self.tabs.is_empty() {
            return None;
        }
        let card = self.geom().card;
        let tab = self.tabs.active();
        let c = tab.content.as_ref()?;
        let scroll = c.scroll.animating().then_some(now);
        let view = Rect::new(0.0, tab.scroll_y, card.w, card.h);
        let anim = c.live.as_ref().and_then(|l| l.next_frame(now, view));
        match (scroll, anim) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Atualiza o raster da página e recompõe no quadro da janela o que
    /// mudou. Devolve a região mudada (px físicos), ou `None`.
    fn prepare(&mut self, fw: u32, fh: u32) -> Option<Rect> {
        if (fw, fh) != self.frame_size {
            self.frame = vec![0; fw as usize * fh as usize];
            self.frame_size = (fw, fh);
            self.full = true;
        }
        let s = self.scale;
        let g = Geom::new(
            fw as f32 / s,
            fh as f32 / s,
            self.tabs.len(),
            self.compact,
            self.peek,
        );
        let card = card_px(g.card, s);
        let (cw, ch) = (card.w as u32, card.h as u32);
        let mut region: Option<Rect> = None;
        let damage = std::mem::take(&mut self.damage);
        let fixed = std::mem::take(&mut self.fixed_damage);
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let current = tab.and_then(|t| {
            let c = t.content.as_ref()?;
            Some((t, c, c.live.as_ref()?))
        });
        match current {
            Some((tab, c, live)) => {
                let scroll = (tab.scroll_y * s).round() as i32;
                self.fonts.set_scope(Some(c.font_owner));
                let (_, changed) = self.raster.update(
                    &live.tree,
                    c.generation,
                    (cw, ch),
                    s,
                    scroll,
                    &damage,
                    &self.fonts,
                );
                let mut add = |r: Rect| region = Some(region.map_or(r, |x| x.union(&r)));
                if let Some(r) = changed {
                    add(r.translate(card.x, card.y));
                }
                for f in fixed {
                    let r = Rect::new(f.x * s, f.y * s, f.w * s, f.h * s).outset(2.0);
                    add(raster::snap(r).translate(card.x, card.y));
                }
                if self.shown_scroll != Some(scroll) {
                    // A barra de rolagem e o que está sob os `fixed` mudaram.
                    add(card);
                    self.shown_scroll = Some(scroll);
                }
            }
            None => {
                self.raster.release();
                self.shown_scroll = None;
            }
        }
        let mut px = std::mem::take(&mut self.frame);
        let out = if self.full {
            self.full = false;
            self.compose(&mut px, None);
            Some(Rect::new(0.0, 0.0, fw as f32, fh as f32))
        } else {
            region
                .map(|r| r.intersect(&card))
                .filter(|r| r.w > 0.0 && r.h > 0.0)
                .inspect(|r| self.compose(&mut px, Some(*r)))
        };
        self.frame = px;
        out
    }

    /// Compõe o quadro da janela: tudo (`region = None`) ou só `region`
    /// (px físicos, dentro do cartão da página).
    fn compose(&self, px: &mut [u32], region: Option<Rect>) {
        let (fw, fh) = self.frame_size;
        let s = self.scale;
        let g = Geom::new(
            fw as f32 / s,
            fh as f32 / s,
            self.tabs.len(),
            self.compact,
            self.peek,
        );
        let phys = card_px(g.card, s);
        let th = THEME;
        let ph = fh as f32;
        let clip = region.unwrap_or(Rect::new(0.0, 0.0, fw as f32, fh as f32));
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let live = tab
            .and_then(|t| t.content.as_ref())
            .and_then(|c| c.live.as_ref());

        if region.is_none() {
            let mut canvas = Canvas::new(px, fw, fh);
            // Fundo da janela em degradê suave.
            for y in 0..fh {
                canvas.fill_rect(
                    Rect::new(0.0, y as f32, fw as f32, 1.0),
                    th.frame_at(y as f32, ph),
                );
            }
            let mut p = Painter {
                c: &mut canvas,
                s,
                fonts: &self.fonts,
            };
            let card = g.card;
            p.rrect(
                Rect::new(card.x - 1.0, card.y - 1.0, card.w + 2.0, card.h + 2.0),
                CARD_RADIUS + 1.0,
                th.outline,
            );
            let bg = live.map_or(Color::WHITE, |l| l.tree.background);
            p.rrect(card, CARD_RADIUS, bg);
        }
        // Conteúdo que rola: vem pronto do raster.
        if live.is_some() && self.raster.size() == (phys.w as u32, phys.h as u32) {
            raster::blit(
                self.raster.pixels(),
                phys.w as u32,
                clip.translate(-phys.x, -phys.y),
                px,
                fw,
                fh,
                phys.x as i32,
                phys.y as i32,
            );
        }
        let mut canvas = Canvas::new(px, fw, fh);
        canvas.set_clip(clip);
        let mut p = Painter {
            c: &mut canvas,
            s,
            fonts: &self.fonts,
        };
        self.paint_card(&mut p, &g, phys, clip);
        if let Some(panel) = g.panel {
            // Fora do modo compacto a barra lateral não encosta no cartão.
            if region.is_none() || self.compact {
                if self.compact {
                    // Barra flutuante sobre a página (modo compacto).
                    p.rrect(
                        Rect::new(panel.x - 1.0, panel.y - 1.0, panel.w + 2.0, panel.h + 2.0),
                        12.0,
                        th.outline,
                    );
                    p.rrect(panel, 12.0, th.frame_at(panel.y * s, ph));
                }
                self.paint_sidebar(&mut p, &g);
            }
        }
    }

    /// O que fica por cima do conteúdo da página no cartão: elementos
    /// `fixed`, barra de rolagem, cantos e a pílula do link.
    fn paint_card(&self, p: &mut Painter, g: &Geom, phys: Rect, clip: Rect) {
        let s = p.s;
        let card = g.card;
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let content = tab.and_then(|t| t.content.as_ref());
        let live = content.and_then(|c| c.live.as_ref());

        if let (Some(tab), Some(c), Some(live)) = (tab, content, live) {
            let l = &live.tree;
            p.fonts.set_scope(Some(c.font_owner));
            p.c.set_clip(phys.intersect(&clip));
            // `position: fixed` não rola com a página: é composto por cima
            // do raster a cada quadro (pode depender do que está embaixo).
            p.c.draw_list(&l.fixed, phys.x, phys.y, s, p.fonts);
            // Barra de rolagem fina, só quando há o que rolar.
            if l.height > card.h + 1.0 {
                let ratio = card.h / l.height;
                let th_h = (card.h * ratio).max(28.0);
                let ty = card.y + (card.h - th_h) * (tab.scroll_y / (l.height - card.h));
                p.rrect(
                    Rect::new(card.right() - 7.0, ty + 3.0, 4.0, th_h - 6.0),
                    2.0,
                    Color::rgba(0, 0, 0, 70),
                );
            }
            p.c.set_clip(clip);
        } else if tab.is_some_and(|t| t.loading) {
            let f = FontSpec::new(13.0);
            let msg = "Carregando…";
            let tw = p.measure(msg, f);
            p.text(
                card.x + (card.w - tw) / 2.0,
                card.y + card.h / 2.0,
                msg,
                f,
                Color::rgb(0x9a, 0x96, 0xaa),
            );
        }

        let ph = p.c.height() as f32;
        p.c.mask_round_corners(phys, CARD_RADIUS * s, &|y| THEME.frame_at(y as f32, ph));

        // Pílula de status com o destino do link sob o mouse.
        if let Some(link) = &self.hover_link {
            let f = FontSpec::new(12.0);
            let text = p.ellipsize(link, f, (card.w * 0.6).max(120.0));
            let tw = p.measure(&text, f);
            let r = Rect::new(card.x + 8.0, card.bottom() - 30.0, tw + 20.0, 22.0);
            p.rrect(r, 8.0, Color::rgba(28, 26, 36, 235));
            p.text_in(r, r.x + 10.0, &text, f, Color::rgb(0xee, 0xec, 0xf6));
        }
    }

    fn paint_sidebar(&self, p: &mut Painter, g: &Geom) {
        let th = THEME;
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let can_back = tab.is_some_and(|t| t.history.can_back());
        let can_fwd = tab.is_some_and(|t| t.history.can_forward());
        let loading = tab.is_some_and(|t| t.loading);
        let off = Color::rgba(th.dim.r, th.dim.g, th.dim.b, 90);

        hover_bg(p, g.back, self.hover == Hit::Back && can_back);
        ui::icon_back(p, g.back, if can_back { th.text } else { off });
        hover_bg(p, g.forward, self.hover == Hit::Forward && can_fwd);
        ui::icon_forward(p, g.forward, if can_fwd { th.text } else { off });
        hover_bg(p, g.reload, self.hover == Hit::Reload);
        if loading {
            ui::icon_stop(p, g.reload, th.text);
        } else {
            ui::icon_reload(p, g.reload, th.text);
        }
        hover_bg(p, g.compact, self.hover == Hit::Compact);
        ui::icon_sidebar(p, g.compact, th.dim);

        // Campo de endereço.
        let url = g.url;
        let field = if self.url_focus {
            th.field_focus
        } else if self.hover == Hit::Url {
            th.active
        } else {
            th.field
        };
        p.rrect(url, 10.0, field);
        let f = FontSpec::new(13.0);
        let pad = 12.0;
        let inner = url.w - 2.0 * pad;
        if self.url_focus {
            let before = p.measure(&self.url_text[..self.url_cursor], f);
            let shift = (before - inner + 2.0).max(0.0);
            let phys = Rect::new(
                (url.x + pad - 2.0) * p.s,
                url.y * p.s,
                (inner + 4.0) * p.s,
                url.h * p.s,
            );
            p.c.set_clip(phys);
            if self.url_all && !self.url_text.is_empty() {
                let tw = p.measure(&self.url_text, f);
                p.rrect(
                    Rect::new(
                        url.x + pad - 2.0 - shift,
                        url.y + 9.0,
                        tw + 4.0,
                        url.h - 18.0,
                    ),
                    3.0,
                    th.accent.with_alpha(110),
                );
            }
            p.text_in(url, url.x + pad - shift, &self.url_text, f, th.text);
            if !self.url_all {
                let cx = url.x + pad + before - shift;
                p.rect(Rect::new(cx, url.y + 10.0, 1.2, url.h - 20.0), th.accent);
            }
            p.c.reset_clip();
            if self.url_text.is_empty() {
                p.text_in(
                    url,
                    url.x + pad,
                    "Pesquise ou digite um endereço",
                    f,
                    th.dim,
                );
            }
        } else if let Some(t) = tab {
            let shown = if t.url() == HOME {
                "Pesquise ou digite um endereço".to_string()
            } else {
                display_host(t.url()).to_string()
            };
            let color = if t.url() == HOME { th.dim } else { th.text };
            let mut x = url.x + pad;
            if t.url().starts_with("https://") {
                // Cadeado discreto para conexões HTTPS.
                let (lx, ly) = (x + 1.0, url.y + url.h / 2.0);
                p.rrect(Rect::new(lx, ly - 1.0, 8.0, 6.5), 1.5, th.dim);
                p.polyline(
                    &[
                        (lx + 1.8, ly - 1.0),
                        (lx + 1.8, ly - 3.5),
                        (lx + 4.0, ly - 5.2),
                        (lx + 6.2, ly - 3.5),
                        (lx + 6.2, ly - 1.0),
                    ],
                    1.2,
                    th.dim,
                );
                x += 16.0;
            }
            let text = p.ellipsize(&shown, f, url.right() - pad - x);
            p.text_in(url, x, &text, f, color);
            if loading {
                p.rrect(
                    Rect::new(url.x + 10.0, url.bottom() - 3.0, url.w * 0.35, 2.0),
                    1.0,
                    th.accent,
                );
            }
        }

        // Abas verticais.
        let tf = FontSpec::new(13.0);
        let active = self.tabs.active_index();
        for (i, (t, r)) in self.tabs.iter().zip(g.tabs.iter()).enumerate() {
            let hovered = matches!(self.hover, Hit::Tab(j) | Hit::TabClose(j) if j == i);
            if i == active {
                p.rrect(*r, 9.0, th.active);
            } else if hovered {
                p.rrect(*r, 9.0, th.hover);
            }
            let host = display_host(t.url());
            ui::site_badge(
                p,
                r.x + 10.0,
                r.y + r.h / 2.0,
                if t.url() == HOME { "rush" } else { host },
            );
            let show_close = i == active || hovered;
            let max_w = r.w - 44.0 - if show_close { 24.0 } else { 0.0 };
            let title = p.ellipsize(&t.title, tf, max_w);
            let color = if i == active { th.text } else { th.dim };
            p.text_in(*r, r.x + 34.0, &title, tf, color);
            if t.loading {
                p.c.fill_circle((r.x + 25.0) * p.s, (r.y + 9.0) * p.s, 2.5 * p.s, th.accent);
            }
            if show_close {
                let cr = Rect::new(r.right() - 28.0, r.y + 5.0, 24.0, 24.0);
                if self.hover == Hit::TabClose(i) {
                    p.rrect(cr, 6.0, th.hover);
                }
                ui::icon_close(p, cr, 3.8, th.dim);
            }
        }
        if self.hover == Hit::NewTab {
            p.rrect(g.new_tab, 9.0, th.hover);
        }
        ui::icon_plus(
            p,
            g.new_tab.x + 18.0,
            g.new_tab.y + g.new_tab.h / 2.0,
            th.dim,
        );
        p.text_in(g.new_tab, g.new_tab.x + 34.0, "Nova aba", tf, th.dim);

        // Rodapé com diagnóstico do motor (medir é parte do projeto).
        if let Some(c) = tab.and_then(|t| t.content.as_ref()) {
            let st = &c.page.stats;
            let info = format!(
                "{} nós · html {} ms · layout {:.0} ms · quadro {:.1} ms",
                st.nodes,
                st.parse_ms,
                c.live
                    .as_ref()
                    .map_or(c.layout_ms as f32, |l| l.stats.layout_ms),
                self.frame_ms
            );
            let x = g.panel.map_or(10.0, |r| r.x + 14.0);
            p.text(
                x,
                g.footer_y,
                &info,
                FontSpec::new(11.0),
                Color::rgba(th.dim.r, th.dim.g, th.dim.b, 150),
            );
        }
    }
}

fn hover_bg(p: &mut Painter, r: Rect, on: bool) {
    if on {
        p.rrect(r, 8.0, THEME.hover);
    }
}

/// Mesma URL a menos do fragmento (`#...`): não recarrega a página.
fn same_document(a: &str, b: &str) -> bool {
    let strip = |u: &str| u.split('#').next().unwrap_or(u).to_string();
    a.contains('#') && strip(a) == strip(b)
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.win.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Rush")
            .with_inner_size(LogicalSize::new(1280.0, 820.0))
            .with_min_inner_size(LogicalSize::new(520.0, 360.0))
            .with_theme(Some(winit::window::Theme::Dark));
        let window = match el.create_window(attrs) {
            Ok(w) => Rc::new(w),
            Err(e) => {
                crate::fatal(&format!("rush: não foi possível criar a janela: {e}"));
                el.exit();
                return;
            }
        };
        let context = match softbuffer::Context::new(window.clone()) {
            Ok(c) => c,
            Err(e) => {
                crate::fatal(&format!(
                    "rush: falha ao iniciar a superfície de desenho: {e}"
                ));
                el.exit();
                return;
            }
        };
        let surface = match softbuffer::Surface::new(&context, window.clone()) {
            Ok(s) => s,
            Err(e) => {
                crate::fatal(&format!(
                    "rush: falha ao criar a superfície de desenho: {e}"
                ));
                el.exit();
                return;
            }
        };
        self.scale = window.scale_factor() as f32;
        // Quadros no ritmo da tela, até 60 por segundo.
        let hz = window
            .current_monitor()
            .and_then(|m| m.refresh_rate_millihertz())
            .map_or(60.0, |mhz| (mhz as f64 / 1000.0).min(60.0));
        self.clock = FrameClock::new(hz);
        self.win = Some(Win {
            window,
            surface,
            _context: context,
        });
        if self.tabs.is_empty() {
            let url = self.start_url.clone();
            self.new_tab(&url, url == HOME);
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        // Hora do quadro pedido em `about_to_wait`.
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            self.request_frame();
        }
    }

    /// Antes de dormir: decide se o laço acorda por relógio (animação ou
    /// rolagem em curso, janela visível) ou só com o próximo evento.
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.pump_js();
        if std::mem::take(&mut self.rehover) {
            let (x, y) = self.mouse;
            self.on_mouse_move(x, y);
        }
        let now = self.now();
        let visible = !self.hidden
            && self.win.as_ref().is_some_and(|w| {
                let s = w.window.inner_size();
                s.width > 0 && s.height > 0
            });
        let wanted = if visible {
            self.wanted_frame(now)
        } else {
            None
        };
        match self.clock.next(now, wanted, visible) {
            Some(t) => el.set_control_flow(ControlFlow::WaitUntil(
                self.epoch + Duration::from_secs_f64(t.max(0.0) / 1000.0),
            )),
            None => el.set_control_flow(ControlFlow::Wait),
        }
        // Timers e quadros de animação do JS acordam o laço.
        if let Some(w) = self.js_wake() {
            let sooner = match el.control_flow() {
                ControlFlow::WaitUntil(t) => w < t,
                _ => true,
            };
            if sooner {
                el.set_control_flow(ControlFlow::WaitUntil(w));
            }
        }
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Loaded {
                tab,
                seq,
                url,
                result,
                fonts,
            } => self.on_loaded(tab, seq, url, result, fonts),
            UserEvent::Images { tab, seq, images } => self.on_images(tab, seq, images),
            UserEvent::Fonts { tab, seq, fonts } => self.on_fonts(tab, seq, fonts),
            // O JS roda em `about_to_wait`, logo depois deste evento.
            UserEvent::Js => {}
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(_) => self.redraw(),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = scale_factor as f32;
                self.raster.invalidate();
                self.redraw();
            }
            // Janela coberta ou minimizada: nenhum quadro até voltar.
            WindowEvent::Occluded(hidden) => {
                self.hidden = hidden;
                if hidden {
                    self.raster.release();
                } else {
                    self.redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let s = self.scale();
                self.on_mouse_move(position.x as f32 / s, position.y as f32 / s);
            }
            WindowEvent::CursorLeft { .. } => {
                self.page_hover(false);
                if self.hover_link.take().is_some() || self.hover != Hit::None {
                    self.hover = Hit::None;
                    self.redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => self.on_click(button),
            WindowEvent::MouseWheel { delta, .. } => {
                // Roda com "dentes": rolagem animada. Trackpad (pixels): o
                // sistema já suaviza, então vai direto.
                let (dy, dur) = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (-y * WHEEL_STEP, SCROLL_MS),
                    MouseScrollDelta::PixelDelta(p) => (-(p.y as f32) / self.scale(), 0.0),
                };
                if self.hit(self.mouse.0, self.mouse.1) == Hit::Page {
                    self.scroll_by(dy, dur);
                }
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => self.on_key(event),
            WindowEvent::RedrawRequested => self.render(),
            _ => {}
        }
    }
}

impl App {
    fn render(&mut self) {
        let t0 = Instant::now();
        let now = self.now();
        self.ensure_layout();
        self.tick(now);
        self.clock.frame(now);
        let Some(mut win) = self.win.take() else {
            return;
        };
        let size = win.window.inner_size();
        if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
            let changed = self.prepare(w.get(), h.get());
            if win.surface.resize(w, h).is_ok() {
                if let Ok(mut buffer) = win.surface.buffer_mut() {
                    let whole = Rect::new(0.0, 0.0, w.get() as f32, h.get() as f32);
                    // `age() == 1`: o buffer tem o quadro anterior, então basta
                    // copiar a parte mudada. Sem mudança (pedido do sistema),
                    // reapresenta o quadro inteiro.
                    let r = match changed {
                        Some(r) if buffer.age() == 1 => r,
                        _ => whole,
                    };
                    raster::blit(&self.frame, w.get(), r, &mut buffer, w.get(), h.get(), 0, 0);
                    let r = raster::snap(r).intersect(&whole);
                    let damage = softbuffer::Rect {
                        x: r.x as u32,
                        y: r.y as u32,
                        width: NonZeroU32::new(r.w as u32).unwrap_or(w),
                        height: NonZeroU32::new(r.h as u32).unwrap_or(h),
                    };
                    let _ = buffer.present_with_damage(&[damage]);
                }
            }
        }
        self.win = Some(win);
        self.frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.clock.cost(self.frame_ms as f64);
    }
}

/// Cartão da página em px físicos inteiros (o raster é alinhado a eles).
fn card_px(card: Rect, s: f32) -> Rect {
    let x0 = (card.x * s).round();
    let y0 = (card.y * s).round();
    let x1 = (card.right() * s).round();
    let y1 = (card.bottom() * s).round();
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

// ------------------------------------------------- JS das páginas (ADR 0011)

impl App {
    /// Roda o JS da aba ativa e aplica o que ele pediu (layout novo,
    /// título, URL, rolagem, navegação).
    fn pump_js(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let alive: Vec<TabId> = self.tabs.iter().map(|t| t.id).collect();
        self.js.retain(|id| alive.contains(&id));
        let card = self.geom().card;
        let fonts = &self.fonts;
        let tab = self.tabs.active_mut();
        let id = tab.id;
        let scroll_y = tab.scroll_y;
        let Some(c) = tab.content.as_mut() else {
            return;
        };
        fonts.set_scope(Some(c.font_owner));
        let out = self
            .js
            .pump(id, &mut c.page, (card.w, card.h), scroll_y, fonts);
        let mut changed = false;
        if out.dirty {
            // Documento mudou: estilos e layout do zero no próximo quadro.
            c.live = None;
            changed = true;
        }
        if let Some(y) = out.scroll_y {
            c.scroll.jump(y);
            tab.scroll_y = y;
            changed = true;
        }
        if let Some(t) = out.title {
            tab.title = t;
            changed = true;
        }
        if let Some(u) = &out.url {
            tab.history.replace(u);
            changed = true;
        }
        if out.url.is_some() {
            self.sync_url_text();
        }
        if changed {
            self.update_title();
            self.redraw();
        }
        if let Some(u) = out.navigate {
            self.navigate(u);
        } else if out.reload {
            self.reload();
        }
    }

    /// Próximo despertar pedido pelo JS da aba ativa.
    fn js_wake(&self) -> Option<Instant> {
        if self.tabs.is_empty() {
            return None;
        }
        self.js.next_wake(self.tabs.active().id)
    }

    /// Clique na página para o DOM; `false` se o JS cancelou o padrão.
    fn js_click(&mut self, x: f32, y: f32, middle: bool) -> bool {
        if self.tabs.is_empty() {
            return true;
        }
        let card = self.geom().card;
        let mods = crate::js::mods(self.mods);
        let fonts = &self.fonts;
        let tab = self.tabs.active_mut();
        let id = tab.id;
        let Some(c) = tab.content.as_mut() else {
            return true;
        };
        fonts.set_scope(Some(c.font_owner));
        let (vx, vy) = (x - card.x, y - card.y);
        self.js.click(
            id,
            &mut c.page,
            vx,
            vy,
            middle,
            mods,
            (card.w, card.h),
            fonts,
        )
    }

    fn js_mouse(&mut self, x: f32, y: f32) {
        if self.tabs.is_empty() {
            return;
        }
        let card = self.geom().card;
        let tab = self.tabs.active_mut();
        let id = tab.id;
        if let Some(c) = tab.content.as_mut() {
            self.js.mouse_move(id, &mut c.page, x - card.x, y - card.y);
        }
    }

    /// Tecla para a página; `false` se o JS cancelou o padrão.
    fn js_key(&mut self, ev: &KeyEvent) -> bool {
        if self.tabs.is_empty() {
            return true;
        }
        let Some(key) = crate::js::key_name(&ev.logical_key) else {
            return true;
        };
        let mods = crate::js::mods(self.mods);
        let tab = self.tabs.active_mut();
        let id = tab.id;
        match tab.content.as_mut() {
            Some(c) => self.js.key(id, &mut c.page, &key, mods),
            None => true,
        }
    }
}
