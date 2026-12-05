//! Aplicação: janela, eventos, abas e ligação com o motor.
//!
//! O laço de eventos usa `ControlFlow::Wait`: sem eventos, a aplicação não
//! consome CPU (nada de polling nem de redesenho contínuo). Carregamentos
//! rodam em threads e acordam a interface por `EventLoopProxy`.

use std::num::NonZeroU32;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use rush_core::{display_host, resolve_input, TabId, Tabs};
use rush_engine::{Images, LayoutTree, Page, WebFont};
use rush_gfx::{Color, FontSpec, Rect};
use rush_paint::Canvas;
use rush_text::Fonts;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window, WindowId};

use crate::internal::{error_page, AppLoader, HOME};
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
}

pub struct TabContent {
    page: Page,
    /// Dono das fontes da web desta página no registro de fontes.
    font_owner: u64,
    /// Layout em cache e o viewport para o qual foi calculado. Abas em
    /// segundo plano descartam o layout para economizar memória.
    layout: Option<(LayoutTree, f32, f32)>,
    layout_ms: u32,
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
}

impl App {
    pub fn new(
        proxy: EventLoopProxy<UserEvent>,
        fonts: Fonts,
        loader: AppLoader,
        start_url: String,
    ) -> Self {
        Self {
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

    fn redraw(&self) {
        if let Some(w) = &self.win {
            w.window.request_redraw();
        }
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
                    c.layout = None;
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
            layout: None,
            layout_ms: 0,
        });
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
            c.layout = None; // as imagens mudam tamanhos: refaz o layout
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
            c.layout = None;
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
        let (layout, _, _) = c.layout.as_ref()?;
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

    fn on_click(&mut self, button: MouseButton) {
        let (x, y) = self.mouse;
        let hit = self.hit(x, y);
        if button == MouseButton::Middle {
            match hit {
                Hit::Tab(i) | Hit::TabClose(i) => self.close_tab(i),
                Hit::Page => {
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

    fn scroll_by(&mut self, dy: f32) {
        if self.tabs.is_empty() {
            return;
        }
        let g = self.geom();
        let tab = self.tabs.active_mut();
        let max = tab
            .content
            .as_ref()
            .and_then(|c| c.layout.as_ref())
            .map_or(0.0, |(l, _, _)| (l.height - g.card.h).max(0.0));
        let ny = (tab.scroll_y + dy).clamp(0.0, max);
        if ny != tab.scroll_y {
            tab.scroll_y = ny;
            self.redraw();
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

        let (_, h) = self.logical_size();
        let page = (h - 2.0 * ui::GAP) * 0.9;
        match &ev.logical_key {
            Key::Named(NamedKey::ArrowDown) => self.scroll_by(48.0),
            Key::Named(NamedKey::ArrowUp) => self.scroll_by(-48.0),
            Key::Named(NamedKey::PageDown) => self.scroll_by(page),
            Key::Named(NamedKey::PageUp) => self.scroll_by(-page),
            Key::Named(NamedKey::Space) => self.scroll_by(if shift { -page } else { page }),
            Key::Named(NamedKey::Home) => self.scroll_by(-1e9),
            Key::Named(NamedKey::End) => self.scroll_by(1e9),
            Key::Named(NamedKey::Backspace) if alt => self.back(),
            _ => {}
        }
    }

    // ------------------------------------------------------------- render

    fn ensure_layout(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let card = self.geom().card;
        let (vw, vh) = (card.w, card.h);
        let fonts = &self.fonts;
        let tab = self.tabs.active_mut();
        if let Some(c) = &mut tab.content {
            let stale = c.layout.as_ref().map_or(true, |(_, w, h)| {
                (w - vw).abs() > 0.5 || (h - vh).abs() > 0.5
            });
            if stale {
                let t0 = Instant::now();
                let tree = c.page.layout(vw, vh, fonts);
                c.layout_ms = t0.elapsed().as_millis() as u32;
                c.layout = Some((tree, vw, vh));
            }
            if let Some((l, _, _)) = &c.layout {
                tab.scroll_y = tab.scroll_y.clamp(0.0, (l.height - vh).max(0.0));
            }
        }
    }

    fn paint(&self, canvas: &mut Canvas) {
        let s = self.scale();
        let (w, h) = (canvas.width() as f32 / s, canvas.height() as f32 / s);
        let g = Geom::new(w, h, self.tabs.len(), self.compact, self.peek);
        let th = THEME;
        let ph = canvas.height() as f32;

        // Fundo da janela em degradê suave.
        for y in 0..canvas.height() {
            canvas.fill_rect(
                Rect::new(0.0, y as f32, canvas.width() as f32, 1.0),
                th.frame_at(y as f32, ph),
            );
        }

        let mut p = Painter {
            c: canvas,
            s,
            fonts: &self.fonts,
        };
        self.paint_card(&mut p, &g);
        if let Some(panel) = g.panel {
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

    fn paint_card(&self, p: &mut Painter, g: &Geom) {
        let th = THEME;
        let s = p.s;
        let card = g.card;
        let phys = Rect::new(card.x * s, card.y * s, card.w * s, card.h * s);
        p.rrect(
            Rect::new(card.x - 1.0, card.y - 1.0, card.w + 2.0, card.h + 2.0),
            CARD_RADIUS + 1.0,
            th.outline,
        );

        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let content = tab.and_then(|t| t.content.as_ref());
        let layout = content.and_then(|c| c.layout.as_ref());
        let bg = layout.map_or(Color::WHITE, |(l, _, _)| l.background);
        p.rrect(card, CARD_RADIUS, bg);

        if let (Some(tab), Some((l, _, _))) = (tab, layout) {
            p.c.set_clip(phys);
            p.c.draw_list(&l.items, phys.x, phys.y - tab.scroll_y * s, s, p.fonts);
            // `position: fixed` não rola com a página.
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
            p.c.reset_clip();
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
                "{} nós · html {} ms · layout {} ms",
                st.nodes, st.parse_ms, c.layout_ms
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
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(_) => self.redraw(),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = scale_factor as f32;
                self.redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let s = self.scale();
                self.on_mouse_move(position.x as f32 / s, position.y as f32 / s);
            }
            WindowEvent::CursorLeft { .. } => {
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
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y * 48.0,
                    MouseScrollDelta::PixelDelta(p) => -(p.y as f32) / self.scale(),
                };
                if self.hit(self.mouse.0, self.mouse.1) == Hit::Page {
                    self.scroll_by(dy);
                    let (x, y) = self.mouse;
                    self.on_mouse_move(x, y);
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
        self.ensure_layout();
        let Some(mut win) = self.win.take() else {
            return;
        };
        let size = win.window.inner_size();
        if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
            if win.surface.resize(w, h).is_ok() {
                if let Ok(mut buffer) = win.surface.buffer_mut() {
                    {
                        let mut canvas = Canvas::new(&mut buffer[..], w.get(), h.get());
                        // `paint` só lê o estado; a janela volta logo abaixo.
                        self.paint(&mut canvas);
                    }
                    let _ = buffer.present();
                }
            }
        }
        self.win = Some(win);
    }
}
