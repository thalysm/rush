//! Processo do navegador: janela, eventos, abas, rede e composição.
//!
//! As páginas rodam em processos de página (renderers, ADR 0005): cada aba
//! tem o seu ([`Host`]); a janela manda a entrada do usuário e o tamanho do
//! viewport, e recebe quadros prontos (memória compartilhada com os
//! retângulos que mudaram), título, URL, cursor e pedidos de navegação. O
//! navegador busca o documento de cada navegação e escolhe o processo: o do
//! mesmo site é reaproveitado, outro site ganha processo novo.
//!
//! O laço de eventos usa `ControlFlow::Wait`: sem eventos, a aplicação não
//! consome CPU. Animação e rolagem rodam no renderer, que manda quadros no
//! próprio ritmo (até ~60/s); a janela só recompõe o que mudou.

use std::collections::VecDeque;
use std::io::Write as _;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_core::{display_host, TabId, Tabs};
use rush_engine::{Request, ResourceLoader};
use rush_gfx::{Color, FontSpec, Image, Radii, Rect, TextMeasurer};
use rush_ipc::{
    Button, Cursor, Disposition, InputEvent, Mods, PageStats, ToBrowser, ToRenderer, Viewport,
};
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

use crate::host::{self, Host, HostEvent, Isolation};
use crate::hud::{self, Target};
use crate::icons::{self, Icon};
use crate::internal::{AppLoader, HOME};
use crate::raster;
use crate::ui::{self, Geom, Painter};

#[path = "app_settings.rs"]
mod app_settings;

mod hud_glue;

pub enum UserEvent {
    /// Documento de uma navegação buscado pelo navegador.
    Fetched {
        tab: TabId,
        seq: u64,
        url: String,
        result: Result<host::NavFetch, String>,
    },
    /// Download concluído (sucesso ou erro).
    DownloadFinished {
        filename: String,
        error: Option<String>,
    },
    /// Mensagem (ou fim) de um renderer.
    Host { id: u64, ev: HostEvent },
    /// Resultado do seletor nativo de arquivos para `<input type="file">`.
    FilePicked {
        tab: TabId,
        id: u32,
        files: Vec<rush_ipc::PickedFile>,
    },
    /// Resposta atrasada (diálogo do sistema) para uma página interna.
    PrivilegedReply { tab: TabId, text: String },
    /// Clique numa notificação: traz a aba do host (renderer) para a frente.
    FocusHost(u64),
}

/// Tela cheia da janela.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FullscreenMode {
    /// Pedida pela página (`requestFullscreen`) do host: sai com `Esc`,
    /// troca de aba ou navegação.
    Page(u64),
    /// `F11`: a interface some, a página continua igual.
    Browser,
}

/// HWND da janela (controles de mídia do sistema).
fn window_hwnd(w: &Window) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

const MAX_CLOSED_TABS: usize = 16;
const MAX_HISTORY_ENTRIES: usize = 2000;
const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 2.5;
const ZOOM_STEP: f32 = 0.1;
const LOGO_SVG: &str = include_str!("../../../rush-logo.svg");

fn rasterize_logo(size: u32) -> Option<Image> {
    let doc = rush_html::parse(LOGO_SVG);
    let root = doc.find_element("svg")?;
    let img = rush_svg::rasterize(&doc, root, size, size, Color::BLACK);
    (!img.px.is_empty()).then_some(img)
}

fn window_icon() -> Option<winit::window::Icon> {
    let img = rasterize_logo(64)?;
    let mut rgba = Vec::with_capacity(img.px.len() * 4);
    for &p in &img.px {
        let a = ((p >> 24) & 0xff) as u8;
        let (r, g, b) = if a == 0 {
            (0, 0, 0)
        } else if a == 255 {
            (
                ((p >> 16) & 0xff) as u8,
                ((p >> 8) & 0xff) as u8,
                (p & 0xff) as u8,
            )
        } else {
            let af = a as f32 / 255.0;
            (
                (((p >> 16) & 0xff) as f32 / af).round().clamp(0.0, 255.0) as u8,
                (((p >> 8) & 0xff) as f32 / af).round().clamp(0.0, 255.0) as u8,
                ((p & 0xff) as f32 / af).round().clamp(0.0, 255.0) as u8,
            )
        };
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    winit::window::Icon::from_rgba(rgba, img.width, img.height).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClosedTab {
    url: String,
    title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub ts: u64,
}

#[derive(Clone, Debug)]
struct ContextMenuState {
    x: f32,
    y: f32,
    link: Option<String>,
    hover: Option<usize>,
}

/// Aba do lado do navegador: o processo da página e o que a janela mostra
/// dela.
pub struct TabContent {
    host: Option<Host>,
    /// O renderer está com a superfície (aba visível).
    shown: bool,
    /// Altura do documento (px CSS), do último quadro.
    page_h: f32,
    stats: PageStats,
    /// O processo da página caiu ou travou: motivo.
    crashed: Option<String>,
    /// Aba descartada em segundo plano (recarrega ao ser ativada).
    discarded: bool,
    /// Relógio lógico do último uso (para eviction LRU de abas em segundo plano).
    last_active: u64,
    /// Fator de zoom por aba (1.0 = 100%).
    zoom: f32,
    /// Favicon decodificado (até 32x32) da página atual.
    favicon: Option<Image>,
    /// Aba que abriu esta aba via `window.open` / `target="_blank"`.
    opener: Option<TabId>,
    /// Vídeos compostos pela janela (ver [`ShownVideo`]).
    videos: Vec<ShownVideo>,
}

impl TabContent {
    /// Aba ainda sem processo.
    fn fresh(last_active: u64, zoom: f32) -> TabContent {
        TabContent {
            host: None,
            shown: false,
            page_h: 0.0,
            stats: PageStats::default(),
            crashed: None,
            discarded: false,
            last_active,
            zoom,
            favicon: None,
            opener: None,
            videos: Vec::new(),
        }
    }
}

/// Um `<video>` que a janela compõe sobre a página: o quadro mais recente
/// do decodificador (deste processo) em `dest`, recortado em `clip`, e por
/// cima o que a página pinta sobre ele. Coordenadas da superfície da página.
struct ShownVideo {
    id: u32,
    dest: Rect,
    clip: Rect,
    frame: Option<Arc<Image>>,
    overlay: Option<Image>,
    /// Muda quando `overlay` muda (a sobreposição de vídeo protegido só
    /// reenvia a camada nesse caso).
    #[cfg_attr(not(windows), allow(dead_code))]
    overlay_gen: u64,
}

/// Contador das camadas sobre vídeos recebidas.
static OVERLAY_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

const DEFAULT_MAX_BG_TABS: usize = 3;
const DEFAULT_MAX_MB: usize = 512;

/// Abas vivas em segundo plano: `RUSH_MAX_BG_TABS`, senão as configurações.
fn max_bg_tabs(configured: usize) -> usize {
    std::env::var("RUSH_MAX_BG_TABS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(if configured == 0 {
            DEFAULT_MAX_BG_TABS
        } else {
            configured
        })
}

/// Teto de memória (MiB): `RUSH_MAX_MB`, senão as configurações.
fn max_total_mb(configured: usize) -> usize {
    std::env::var("RUSH_MAX_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(if configured == 0 {
            DEFAULT_MAX_MB
        } else {
            configured
        })
}

/// Escolhe o índice da aba em segundo plano a descartar (LRU) quando há mais
/// de `max_bg` renderers vivos em segundo plano ou o uso total ultrapassa
/// `max_mb` MiB.
fn pick_discard_victim(
    bg_live: &[(usize, u64, u64)],
    total_bytes: u64,
    max_bg: usize,
    max_mb: usize,
) -> Option<usize> {
    if bg_live.is_empty() {
        return None;
    }
    let total_mb = (total_bytes / (1024 * 1024)) as usize;
    if bg_live.len() <= max_bg && total_mb <= max_mb {
        return None;
    }
    bg_live
        .iter()
        .min_by_key(|&&(_, last, _)| last)
        .map(|&(idx, _, _)| idx)
}

/// Px CSS por "dente" da roda do mouse (o mesmo do Chrome).
const WHEEL_STEP: f32 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Hit {
    None,
    Back,
    Forward,
    Reload,
    Compact,
    Bookmark,
    Url,
    Tab(usize),
    TabClose(usize),
    NewTab,
    Page,
    CrashReload,
    Home,
    Settings,
    Downloads,
}

struct Win {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    _context: softbuffer::Context<Rc<Window>>,
}

pub struct App {
    proxy: EventLoopProxy<UserEvent>,
    sink: host::Sink,
    /// Notificações, área de transferência, Wake Lock, Media Session.
    platform_ui: crate::platform_ui::PlatformUi,
    /// Janela em tela cheia (página ou `F11`).
    fullscreen: Option<FullscreenMode>,
    loader: Arc<AppLoader>,
    iso: Isolation,
    js: bool,
    fonts: Fonts,
    win: Option<Win>,
    tabs: Tabs<TabContent>,
    start_url: String,
    mouse: (f32, f32),
    mouse_in_page: bool,
    hover: Hit,
    hover_link: Option<String>,
    page_cursor: Cursor,
    mods: ModifiersState,
    url_focus: bool,
    url_text: String,
    url_cursor: usize,
    url_anchor: usize,
    url_drag: bool,
    /// Histórico persistido (`history.jsonl`) e sugestões de autocomplete.
    history_path: Option<PathBuf>,
    history: Vec<HistoryEntry>,
    /// Favoritos persistidos (`bookmarks.jsonl`, `Ctrl+D`).
    bookmarks_path: Option<PathBuf>,
    bookmarks: Vec<HistoryEntry>,
    /// HUD animada: ícones, abas e modo compacto (custo zero quando parada).
    ui_anim: hud::Hud,
    ac_items: Vec<HistoryEntry>,
    ac_sel: Option<usize>,
    /// Pilha limitada de abas fechadas (`Ctrl+Shift+T`).
    closed_tabs: VecDeque<ClosedTab>,
    /// Barra de busca na página (`Ctrl+F`).
    find_open: bool,
    find_query: String,
    find_cursor: usize,
    find_current: u32,
    find_total: u32,
    /// Menu de contexto flutuante (botão direito na página).
    ctx_menu: Option<ContextMenuState>,
    ctx_seq: u32,
    /// Aviso breve de download concluído/falho.
    download_notice: Option<(String, Instant)>,
    /// Lote de downloads (concluídos, iniciados): o anel do botão de
    /// downloads. Zera quando o lote termina.
    downloads_batch: (u32, u32),
    compact: bool,
    peek: bool,
    scale: f32,
    /// Janela minimizada ou coberta: nada de quadros.
    hidden: bool,
    /// Quadro inteiro da janela (px físicos), mantido entre quadros para
    /// recompor só o que mudou.
    frame: Vec<u32>,
    frame_size: (u32, u32),
    /// Pixels da página ativa (px físicos do cartão), cópia do último
    /// quadro do renderer.
    page_px: Vec<u32>,
    page_size: (u32, u32),
    /// `page_px` tem conteúdo da página ativa.
    page_valid: bool,
    /// A interface mudou: o próximo quadro recompõe a janela inteira.
    full: bool,
    /// Áreas do cartão (px físicos, relativas ao cartão) a recompor.
    page_damage: Option<Rect>,
    /// Tempo do último quadro da janela (ms), para o rodapé.
    frame_ms: f32,
    /// Entradas (rolagem, teclas) à espera do quadro que as mostra.
    input_seq: u64,
    inputs: VecDeque<(u64, Instant)>,
    /// Entrada → quadro na tela (ms), a última medida.
    input_ms: f32,
    latency_from: Option<Instant>,
    /// Arrasto da barra de rolagem: deslocamento Y dentro do polegar.
    scroll_drag: Option<f32>,
    page_mouse_down: bool,
    /// Configurações aplicadas: tema, medidas, atalhos, fundo, sessão.
    cfg: app_settings::Prefs,
    /// Cache do logotipo rasterizado da barra lateral (`(tamanho_px, imagem)`).
    logo_img: std::cell::RefCell<(u32, Option<Image>)>,
    /// Relógio lógico para rastrear a aba usada mais recentemente (LRU).
    tab_clock: u64,
    /// `RUSH_VIDEO_STATS`: chegada do último quadro de vídeo.
    vstat_video_at: Option<Instant>,
    /// Vídeos protegidos (DRM) por cima da janela, via DirectComposition.
    #[cfg(windows)]
    protected: crate::overlay::ProtectedOverlays,
}

static VS_WIN_GAP_MS: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_WIN_DRAW_US: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_WIN_LAST: Mutex<Option<Instant>> = Mutex::new(None);

impl App {
    pub fn new(
        proxy: EventLoopProxy<UserEvent>,
        fonts: Fonts,
        loader: AppLoader,
        start_url: String,
        iso: Isolation,
    ) -> Self {
        let p = Mutex::new(proxy.clone());
        let sink: host::Sink = Arc::new(move |id, ev| {
            if let Ok(p) = p.lock() {
                let _ = p.send_event(UserEvent::Host { id, ev });
            }
        });
        let cfg = app_settings::Prefs::load(&fonts);
        let loader = Arc::new(loader);
        // Identidade do app no Windows (toasts com nome e ícone do Rush).
        if let Err(e) = rush_sys::register_app_identity() {
            eprintln!("rush: identidade do app para notificações: {e}");
        }
        crate::sw::init(loader.clone(), iso);
        let fp = Mutex::new(proxy.clone());
        let focus: Arc<dyn Fn(u64) + Send + Sync> = Arc::new(move |host| {
            if let Ok(p) = fp.lock() {
                let _ = p.send_event(UserEvent::FocusHost(host));
            }
        });
        Self {
            cfg,
            proxy,
            sink,
            platform_ui: crate::platform_ui::PlatformUi::new(loader.clone(), focus),
            fullscreen: None,
            loader,
            js: crate::js::enabled(iso.isolated()),
            iso,
            fonts,
            win: None,
            tabs: Tabs::new(),
            start_url,
            mouse: (0.0, 0.0),
            mouse_in_page: false,
            hover: Hit::None,
            hover_link: None,
            page_cursor: Cursor::Default,
            mods: ModifiersState::empty(),
            url_focus: false,
            url_text: String::new(),
            url_cursor: 0,
            url_anchor: 0,
            url_drag: false,
            history_path: crate::internal::profile_dir().map(|d| d.join("history.jsonl")),
            history: crate::internal::profile_dir()
                .map(|d| load_history(&d.join("history.jsonl")))
                .unwrap_or_default(),
            bookmarks_path: crate::internal::profile_dir().map(|d| d.join("bookmarks.jsonl")),
            bookmarks: crate::internal::profile_dir()
                .map(|d| load_history(&d.join("bookmarks.jsonl")))
                .unwrap_or_default(),
            ui_anim: hud::Hud::new(),
            ac_items: Vec::new(),
            ac_sel: None,
            closed_tabs: VecDeque::new(),
            find_open: false,
            find_query: String::new(),
            find_cursor: 0,
            find_current: 0,
            find_total: 0,
            ctx_menu: None,
            ctx_seq: 0,
            download_notice: None,
            downloads_batch: (0, 0),
            compact: false,
            peek: false,
            scale: 1.0,
            hidden: false,
            frame: Vec::new(),
            frame_size: (0, 0),
            page_px: Vec::new(),
            page_size: (0, 0),
            page_valid: false,
            full: true,
            page_damage: None,
            frame_ms: 0.0,
            input_seq: 0,
            inputs: VecDeque::new(),
            input_ms: 0.0,
            latency_from: None,
            scroll_drag: None,
            page_mouse_down: false,
            logo_img: std::cell::RefCell::new((0, None)),
            tab_clock: 0,
            vstat_video_at: None,
            #[cfg(windows)]
            protected: crate::overlay::ProtectedOverlays::new(),
        }
    }

    // ------------------------------------------------------------ helpers

    fn logical_size(&self) -> (f32, f32) {
        let win_size = self.win.as_ref().map(|w| {
            let s = w.window.inner_size();
            (s.width, s.height)
        });
        logical_size_of(win_size, self.frame_size, self.scale)
    }

    fn geom(&self) -> Geom {
        let (w, h) = self.logical_size();
        self.geom_for(w, h)
    }

    /// Em tela cheia a barra lateral, as bordas e os cantos arredondados
    /// somem: o cartão da página ocupa a janela inteira (com a barra à
    /// direita ou à esquerda, e qualquer métrica das configurações).
    fn geom_for(&self, w: f32, h: f32) -> Geom {
        let mut g = Geom::new(
            w,
            h,
            self.tabs.len(),
            self.compact,
            self.peek && self.fullscreen.is_none(),
            &self.cfg.metrics,
        );
        if self.fullscreen.is_some() {
            g.panel = None;
            g.card = Rect::new(0.0, 0.0, w.max(1.0), h.max(1.0));
            g.m.card_radius = 0.0;
        }
        g
    }

    /// Entra ou sai da tela cheia da janela.
    fn set_fullscreen(&mut self, mode: Option<FullscreenMode>) {
        let was = self.fullscreen;
        if was == mode {
            return;
        }
        self.fullscreen = mode;
        self.peek = false;
        self.ctx_menu = None;
        // O cartão não desliza para a tela cheia (nem volta deslizando): a
        // janela muda de tamanho de uma vez.
        let g = self.geom();
        self.ui_anim.snap_slide(&g);
        if let Some(w) = &self.win {
            w.window
                .set_fullscreen(mode.map(|_| winit::window::Fullscreen::Borderless(None)));
        }
        // A página saiu da tela cheia por fora (Esc, F11, troca de aba).
        if let Some(FullscreenMode::Page(hid)) = was {
            if mode != was {
                if let Some(h) = self.tab_of_host(hid).and_then(|t| self.host_of_tab(t)) {
                    h.send(&ToRenderer::FullscreenChanged(false));
                }
            }
        }
        self.page_valid = false;
        self.redraw();
    }

    /// Ação "Tela cheia" (`F11` por padrão): liga a do navegador ou sai de
    /// qualquer uma (inclusive a pedida pela página).
    fn toggle_fullscreen(&mut self) {
        let next = match self.fullscreen {
            None => Some(FullscreenMode::Browser),
            Some(_) => None,
        };
        self.set_fullscreen(next);
    }

    fn host_of_tab(&self, id: TabId) -> Option<&Host> {
        self.tabs
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.content.as_ref())
            .and_then(|c| c.host.as_ref())
    }

    /// A interface mudou: recompõe a janela inteira no próximo quadro.
    fn redraw(&mut self) {
        self.full = true;
        self.request_frame();
    }

    fn request_frame(&self) {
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

    fn sync_url_text(&mut self) {
        if !self.url_focus && !self.tabs.is_empty() {
            self.url_text = self.tabs.active().url().to_string();
            self.url_cursor = self.url_text.len();
            self.url_anchor = self.url_cursor;
        }
    }

    fn active_zoom(&self) -> f32 {
        if self.tabs.is_empty() {
            1.0
        } else {
            self.tabs
                .active()
                .content
                .as_ref()
                .map_or(1.0, |c| c.zoom)
                .clamp(ZOOM_MIN, ZOOM_MAX)
        }
    }

    fn set_zoom(&mut self, new_zoom: f32) {
        if self.tabs.is_empty() {
            return;
        }
        let z = ((new_zoom * 10.0).round() / 10.0).clamp(ZOOM_MIN, ZOOM_MAX);
        if let Some(c) = self.tabs.active_mut().content.as_mut() {
            if (c.zoom - z).abs() < 0.001 {
                return;
            }
            c.zoom = z;
            self.sync_visibility();
            self.redraw();
        }
    }

    /// Viewport (px CSS) e tamanho em px físicos do cartão da página.
    fn viewport(&self) -> (Viewport, (u32, u32)) {
        let zoom = self.active_zoom();
        let card = self.geom().card;
        let phys = card_px(card, self.scale);
        (
            Viewport {
                width: (card.w / zoom).max(1.0),
                height: (card.h / zoom).max(1.0),
                scale: self.scale * zoom,
            },
            (phys.w.max(1.0) as u32, phys.h.max(1.0) as u32),
        )
    }

    /// Só a aba ativa (com a janela visível) tem superfície; as outras
    /// soltam layout, raster e memória compartilhada.
    fn sync_visibility(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let (view, size) = self.viewport();
        let active = self.tabs.active_index();
        let hidden = self.hidden;
        for (i, t) in self.tabs.iter_mut().enumerate() {
            let Some(c) = t.content.as_mut() else {
                continue;
            };
            if i == active {
                self.tab_clock = self.tab_clock.wrapping_add(1);
                c.last_active = self.tab_clock;
            }
            let Some(h) = c.host.as_mut() else { continue };
            let want = i == active && !hidden;
            if want && !c.shown {
                h.show(view, size);
                c.shown = true;
            } else if want {
                h.resize(view, size);
            } else if c.shown {
                h.hide();
                self.platform_ui.host_hidden(h.id);
                c.shown = false;
            }
        }
    }

    /// Descarta abas em segundo plano menos recentemente usadas quando o número
    /// de renderers em segundo plano excede `RUSH_MAX_BG_TABS` (padrão 3) ou o
    /// uso total de memória excede `RUSH_MAX_MB` (padrão 512 MiB).
    fn enforce_tab_budget(&mut self) {
        let max_bg = max_bg_tabs(self.cfg.s.performance.max_bg_tabs as usize);
        let max_mb = max_total_mb(self.cfg.s.performance.max_memory_mb as usize);
        let active = if self.tabs.is_empty() {
            usize::MAX
        } else {
            self.tabs.active_index()
        };
        let browser_bytes = rush_sys::self_memory().map_or(0, |m| m.working_set);
        loop {
            let mut bg_live = Vec::new();
            let mut total_bytes = browser_bytes;
            for (i, t) in self.tabs.iter().enumerate() {
                let Some(c) = t.content.as_ref() else {
                    continue;
                };
                let Some(h) = c.host.as_ref() else { continue };
                let mem = h.memory().map_or(0, |m| m.working_set);
                total_bytes += mem;
                if i != active {
                    bg_live.push((i, c.last_active, mem));
                }
            }
            let Some(victim) = pick_discard_victim(&bg_live, total_bytes, max_bg, max_mb) else {
                break;
            };
            if let Some(t) = self.tabs.iter_mut().nth(victim) {
                t.loading = false;
                if let Some(c) = t.content.as_mut() {
                    c.host = None;
                    c.shown = false;
                    c.discarded = true;
                }
            }
        }
    }

    fn spawn_host(&self) -> Result<Host, String> {
        let h = Host::spawn(self.iso, self.loader.clone(), self.sink.clone(), self.js)
            .map_err(|e| format!("não foi possível criar o processo da página: {e}"))?;
        h.send(&ToRenderer::Prefs(self.cfg.renderer_prefs()));
        Ok(h)
    }

    fn tab_of_host(&self, id: u64) -> Option<TabId> {
        self.tabs
            .iter()
            .find(|t| {
                t.content
                    .as_ref()
                    .and_then(|c| c.host.as_ref())
                    .is_some_and(|h| h.id == id)
            })
            .map(|t| t.id)
    }

    fn is_active(&self, id: TabId) -> bool {
        !self.tabs.is_empty() && self.tabs.active().id == id
    }

    /// Manda uma entrada para o renderer da aba ativa.
    fn send_input(&mut self, event: InputEvent, measure: bool) {
        if self.tabs.is_empty() {
            return;
        }
        self.input_seq += 1;
        let seq = self.input_seq;
        let sent = self
            .tabs
            .active()
            .content
            .as_ref()
            .and_then(|c| c.host.as_ref())
            .is_some_and(|h| h.send(&ToRenderer::Input { seq, event }));
        if sent && measure {
            self.inputs.push_back((seq, Instant::now()));
            if self.inputs.len() > 64 {
                self.inputs.pop_front();
            }
        }
    }

    // --------------------------------------------------------- navigation

    fn navigate_tab(&mut self, id: TabId, url: String, push: bool) {
        let missing = self
            .tabs
            .get_mut(id)
            .is_some_and(|t| needs_host(t.content.as_ref()));
        // Processo novo já em paralelo com a busca do documento.
        let fresh = missing.then(|| self.spawn_host());
        self.tab_clock = self.tab_clock.wrapping_add(1);
        let clock = self.tab_clock;
        let zoom = self.cfg.default_zoom();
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
        let c = tab
            .content
            .get_or_insert_with(|| TabContent::fresh(clock, zoom));
        c.discarded = false;
        c.last_active = clock;
        c.favicon = None;
        match fresh {
            Some(Ok(h)) => {
                c.host = Some(h);
                c.shown = false;
                c.crashed = None;
            }
            Some(Err(e)) => {
                c.crashed = Some(e);
                tab.loading = false;
            }
            None => {}
        }
        let seq = tab.nav_seq;
        let loader = self.loader.clone();
        let proxy = self.proxy.clone();
        // Modo só HTTPS: busca a versão segura (o histórico fica com o
        // endereço final que chegar).
        let url = self.upgrade_url(url);
        let _ = std::thread::Builder::new()
            .name("rush-nav".into())
            .spawn(move || {
                let result = host::fetch_document_or_download(&loader, &url);
                let _ = proxy.send_event(UserEvent::Fetched {
                    tab: id,
                    seq,
                    url,
                    result,
                });
            });
        self.sync_visibility();
        self.enforce_tab_budget();
        self.sync_url_text();
        self.redraw();
    }

    /// O documento chegou: escolhe o processo (mesmo site reaproveita) e
    /// entrega (ou inicia download se for `Content-Disposition: attachment`).
    fn on_fetched(
        &mut self,
        id: TabId,
        seq: u64,
        url: String,
        result: Result<host::NavFetch, String>,
    ) {
        let result = match result {
            Ok(nav) => {
                if let Some(att_name) = nav.attachment {
                    if let Some(tab) = self.tabs.get_mut(id) {
                        if tab.nav_seq == seq {
                            tab.loading = false;
                            if tab.history.can_back() {
                                tab.history.back();
                            }
                        }
                    }
                    let final_url = nav.resource.url;
                    self.start_download(final_url, att_name, Some(nav.resource.body));
                    if self.is_active(id) {
                        self.sync_url_text();
                    }
                    self.redraw();
                    return;
                }
                Ok(nav.resource)
            }
            Err(e) => match self.https_fallback(&url) {
                // A versão segura falhou: o aviso do modo só HTTPS.
                Some(warn) => self.loader.fetch(&warn).map_err(|_| e),
                None => Err(e),
            },
        };
        let site = host::site_of(result.as_ref().map_or(&url, |r| &r.url));
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if tab.nav_seq != seq {
            return; // resposta de uma navegação já substituída
        }
        if let Ok(r) = &result {
            tab.history.replace(&r.url);
        }
        let swap = tab
            .content
            .as_ref()
            .and_then(|c| c.host.as_ref())
            .map_or(true, |h| {
                !h.alive() || (!h.site.is_empty() && h.site != site)
            });
        let fresh = swap.then(|| self.spawn_host());
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        let Some(c) = tab.content.as_mut() else {
            return;
        };
        match fresh {
            // Outro site: processo novo (o antigo morre com o `Host`).
            Some(Ok(h)) => {
                c.host = Some(h);
                c.shown = false;
            }
            Some(Err(e)) => {
                c.host = None;
                c.crashed = Some(e);
                tab.loading = false;
            }
            None => {}
        }
        if swap {
            if self.is_active(id) {
                self.page_valid = false;
            }
            self.sync_visibility();
        }
        if let Some(h) = self
            .tabs
            .get_mut(id)
            .and_then(|t| t.content.as_mut())
            .and_then(|c| c.host.as_mut())
        {
            h.commit(seq, &url, result);
        }
        if !swap {
            self.sync_visibility();
        }
        self.enforce_tab_budget();
        if self.is_active(id) {
            self.sync_url_text();
        }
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
        self.after_switch();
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
        let Some((id, closed)) = self.tabs.iter().nth(index).map(|t| {
            (
                t.id,
                ClosedTab {
                    url: t.url().to_string(),
                    title: t.title.clone(),
                },
            )
        }) else {
            return;
        };
        if !closed.url.is_empty() && closed.url != HOME {
            push_closed_tab(&mut self.closed_tabs, closed);
        }
        if self.tabs.len() == 1 {
            // Como no Zen: fechar a última aba não fecha o navegador,
            // abre uma aba nova no lugar.
            self.tabs.activate(index);
            let u = self.cfg.new_tab_url();
            self.new_tab(&u, true);
        }
        // Fechar a aba encerra o processo dela (`Drop` do `Host`).
        self.tabs.close(id);
        self.after_switch();
        if self.tabs.active().url() == HOME {
            self.focus_url();
        }
    }

    fn reopen_closed_tab(&mut self) {
        if let Some(closed) = self.closed_tabs.pop_back() {
            self.new_tab(&closed.url, false);
            self.blur_url();
        }
    }

    fn after_switch(&mut self) {
        // A tela cheia da página fica com a aba que pediu.
        if let Some(FullscreenMode::Page(hid)) = self.fullscreen {
            let still = !self.tabs.is_empty()
                && self
                    .host_of_tab(self.tabs.active().id)
                    .is_some_and(|h| h.id == hid);
            if !still {
                self.set_fullscreen(None);
            }
        }
        // Os pixels guardados eram da aba anterior.
        self.page_valid = false;
        self.hover_link = None;
        self.url_focus = false;
        let reload_id = (!self.tabs.is_empty())
            .then(|| {
                let t = self.tabs.active();
                t.content
                    .as_ref()
                    .filter(|c| {
                        c.discarded
                            && c.host.is_none()
                            && c.crashed.is_none()
                            && !t.url().is_empty()
                    })
                    .map(|_| t.id)
            })
            .flatten();
        if let Some(id) = reload_id {
            if let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) {
                c.discarded = false;
            }
            self.reload_tab(id);
        }
        self.sync_visibility();
        self.enforce_tab_budget();
        self.sync_url_text();
        self.update_title();
        self.cfg.mark_session();
        self.redraw();
    }

    fn back(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let tab = self.tabs.active_mut();
        let cur = tab.url().to_string();
        if let Some(u) = tab.history.back().map(str::to_owned) {
            if rush_engine::same_origin(&u, &cur) {
                if let Some(h) = tab.content.as_ref().and_then(|c| c.host.as_ref()) {
                    h.send(&ToRenderer::HistoryGo(-1));
                    self.sync_url_text();
                    self.redraw();
                    return;
                }
            }
            let id = tab.id;
            self.navigate_tab(id, u, false);
        }
    }

    fn forward(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let tab = self.tabs.active_mut();
        let cur = tab.url().to_string();
        if let Some(u) = tab.history.forward().map(str::to_owned) {
            if rush_engine::same_origin(&u, &cur) {
                if let Some(h) = tab.content.as_ref().and_then(|c| c.host.as_ref()) {
                    h.send(&ToRenderer::HistoryGo(1));
                    self.sync_url_text();
                    self.redraw();
                    return;
                }
            }
            let id = tab.id;
            self.navigate_tab(id, u, false);
        }
    }

    fn reload_tab(&mut self, id: TabId) {
        let Some(url) = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.url().to_string())
        else {
            return;
        };
        if !url.is_empty() {
            self.navigate_tab(id, url, false);
        }
    }

    fn reload(&mut self) {
        if !self.tabs.is_empty() {
            let id = self.tabs.active().id;
            self.reload_tab(id);
        }
    }

    fn stop_loading(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let tab = self.tabs.active_mut();
        if !tab.loading {
            return;
        }
        tab.nav_seq += 1;
        tab.loading = false;
        if let Some(h) = tab.content.as_ref().and_then(|c| c.host.as_ref()) {
            h.send(&ToRenderer::Stop);
        }
        self.redraw();
    }

    // ------------------------------------------------- mensagens das páginas

    fn on_host(&mut self, hid: u64, ev: HostEvent) {
        let Some(id) = self.tab_of_host(hid) else {
            return; // processo de uma navegação já trocada
        };
        let active = self.is_active(id);
        match ev {
            HostEvent::Gone(reason) => {
                eprintln!("rush: {reason}");
                #[cfg(windows)]
                crate::overlay::unregister_host(hid);
                self.platform_ui.host_gone(hid);
                if self.fullscreen == Some(FullscreenMode::Page(hid)) {
                    self.set_fullscreen(None);
                }
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.loading = false;
                    if let Some(c) = tab.content.as_mut() {
                        c.host = None;
                        c.shown = false;
                        c.crashed = Some(reason);
                    }
                }
                if active {
                    self.page_valid = false;
                    self.hover_link = None;
                    self.redraw();
                }
            }
            HostEvent::Msg(m) => self.on_message(id, active, m),
            HostEvent::VideoFrame { media, image } => {
                let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) else {
                    return;
                };
                let Some(v) = c.videos.iter_mut().find(|v| v.id == media) else {
                    return;
                };
                v.frame = Some(image);
                if crate::vstats::on() {
                    let now = Instant::now();
                    if let Some(t) = self.vstat_video_at.replace(now) {
                        VS_WIN_GAP_MS.add(now.duration_since(t).as_millis() as u64);
                    }
                    crate::vstats::report(
                        "janela",
                        &VS_WIN_LAST,
                        &[
                            ("quadros intervalo ms", &VS_WIN_GAP_MS),
                            ("desenho µs", &VS_WIN_DRAW_US),
                        ],
                    );
                }
                if active && self.page_valid {
                    let r = v.clip;
                    self.page_damage = Some(self.page_damage.map_or(r, |d| d.union(&r)));
                    self.request_frame();
                }
            }
        }
    }

    fn on_message(&mut self, id: TabId, active: bool, m: ToBrowser) {
        match m {
            ToBrowser::Frame(f) => {
                let (pw, ph) = self.page_size;
                let Some(tab) = self.tabs.get_mut(id) else {
                    return;
                };
                let Some(c) = tab.content.as_mut() else {
                    return;
                };
                let Some(h) = c.host.as_ref() else { return };
                if !active || !h.take_frame(&f, &mut self.page_px, pw, ph) {
                    return;
                }
                tab.scroll_y = f.scroll_y;
                c.page_h = f.page_height;
                // Vídeos compostos aqui: posição nova e, se mudou, a camada
                // que fica por cima. A área deles entra no dano.
                let mut videos = Vec::with_capacity(f.videos.len());
                for l in f.videos {
                    let clip = Rect::new(
                        l.clip.x as f32,
                        l.clip.y as f32,
                        l.clip.w as f32,
                        l.clip.h as f32,
                    );
                    let old = c
                        .videos
                        .iter()
                        .position(|v| v.id == l.id)
                        .map(|i| c.videos.swap_remove(i));
                    let (frame, old_overlay, old_clip, old_gen) = match old {
                        Some(v) => (v.frame, v.overlay, Some(v.clip), v.overlay_gen),
                        None => (None, None, None, 0),
                    };
                    let mut overlay_gen = old_gen;
                    let overlay = match l.overlay {
                        Some(px) => {
                            overlay_gen = OVERLAY_GEN
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            Some(Image {
                                width: l.clip.w,
                                height: l.clip.h,
                                px,
                            })
                        }
                        None => old_overlay.filter(|o| (o.width, o.height) == (l.clip.w, l.clip.h)),
                    };
                    for r in [Some(clip), old_clip].into_iter().flatten() {
                        self.page_damage = Some(self.page_damage.map_or(r, |d| d.union(&r)));
                    }
                    videos.push(ShownVideo {
                        id: l.id,
                        dest: Rect::new(l.dest[0], l.dest[1], l.dest[2], l.dest[3]),
                        clip,
                        frame,
                        overlay,
                        overlay_gen,
                    });
                }
                for v in &c.videos {
                    let r = v.clip;
                    self.page_damage = Some(self.page_damage.map_or(r, |d| d.union(&r)));
                }
                c.videos = videos;
                let first = !self.page_valid;
                self.page_valid = true;
                for r in &f.rects {
                    let r = Rect::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32);
                    self.page_damage = Some(self.page_damage.map_or(r, |d| d.union(&r)));
                }
                // Entrada → quadro: a mais antiga que este quadro já mostra.
                while self.inputs.front().is_some_and(|(s, _)| *s <= f.input) {
                    if let Some((_, at)) = self.inputs.pop_front() {
                        self.latency_from = Some(self.latency_from.map_or(at, |x| x.min(at)));
                    }
                }
                if first {
                    self.full = true;
                }
                self.request_frame();
            }
            ToBrowser::Committed { nav, url, title } => {
                if let Some(FullscreenMode::Page(hid)) = self.fullscreen {
                    if self.host_of_tab(id).is_some_and(|h| h.id == hid) {
                        self.set_fullscreen(None);
                    }
                }
                let resolved_title = {
                    let Some(tab) = self.tabs.get_mut(id) else {
                        return;
                    };
                    if tab.nav_seq != nav {
                        return;
                    }
                    tab.loading = false;
                    tab.scroll_y = 0.0;
                    tab.title = tab_title(&title, tab.url());
                    tab.title.clone()
                };
                self.record_history(&url, &resolved_title);
                self.cfg.mark_session();
                if active {
                    self.update_title();
                    self.sync_url_text();
                    if self.find_open && !self.find_query.is_empty() {
                        self.send_find(true, false);
                    }
                }
                self.redraw();
            }
            ToBrowser::Loaded { .. } => {}
            ToBrowser::Title(t) => {
                let info = if let Some(tab) = self.tabs.get_mut(id) {
                    tab.title = tab_title(&t, tab.url());
                    Some((tab.url().to_string(), tab.title.clone()))
                } else {
                    None
                };
                if let Some((u, title)) = info {
                    self.record_history(&u, &title);
                }
                self.update_title();
                self.redraw();
            }
            ToBrowser::Url(u) => {
                if let Some(h) = self.host_of_tab(id) {
                    crate::platform::set_url(h.id, &u);
                }
                if let Some(tab) = self.tabs.get_mut(id) {
                    if rush_engine::same_origin(&u, tab.url()) {
                        tab.history.replace(&u);
                    }
                }
                self.cfg.mark_session();
                if active {
                    self.sync_url_text();
                    self.redraw();
                }
            }
            ToBrowser::HistoryPush(u) => {
                if let Some(h) = self.host_of_tab(id) {
                    crate::platform::set_url(h.id, &u);
                }
                if let Some(tab) = self.tabs.get_mut(id) {
                    if rush_engine::same_origin(&u, tab.url()) {
                        tab.history.push(&u);
                    }
                }
                self.cfg.mark_session();
                if active {
                    self.sync_url_text();
                    self.redraw();
                }
            }
            ToBrowser::Cursor(c) => {
                if active {
                    self.page_cursor = c;
                    self.update_cursor();
                }
            }
            ToBrowser::HoverLink(l) => {
                if active && self.mouse_in_page && l != self.hover_link {
                    self.hover_link = l;
                    self.redraw();
                }
            }
            ToBrowser::Open { url, disposition } => {
                if !navigable(&url) {
                    return;
                }
                // Abas novas sem gesto do usuário: pop-up bloqueado.
                if disposition != Disposition::Current && !self.popup_allowed(id) {
                    self.download_notice = Some((
                        format!("Pop-up bloqueado: {}", display_host(&url)),
                        Instant::now(),
                    ));
                    self.redraw();
                    return;
                }
                match disposition {
                    Disposition::Background => self.new_background_tab(url),
                    Disposition::NewTab => {
                        self.new_tab(&url, true);
                        let child_id = self.tabs.active().id;
                        if let Some(c) =
                            self.tabs.get_mut(child_id).and_then(|t| t.content.as_mut())
                        {
                            c.opener = Some(id);
                            if let Some(h) = &c.host {
                                h.send(&ToRenderer::SetOpener(true));
                            }
                        }
                    }
                    Disposition::Current => {
                        if self.tabs.get_mut(id).is_some() {
                            self.navigate_tab(id, url, true);
                        }
                    }
                }
            }
            ToBrowser::Reload => self.reload_tab(id),
            ToBrowser::Stats(s) => {
                if let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) {
                    c.stats = s;
                }
            }
            ToBrowser::Copy(text) => {
                rush_sys::clipboard_set(&text);
            }
            ToBrowser::FindResult { current, total } => {
                if active {
                    self.find_current = current;
                    self.find_total = total;
                    self.redraw();
                }
            }
            ToBrowser::ContextMenu {
                id: req_id,
                x,
                y,
                link,
            } => {
                if active && req_id == self.ctx_seq {
                    let g = self.geom();
                    let zoom = self.active_zoom();
                    let (lw, lh) = self.logical_size();
                    let sx = (g.card.x + x * zoom).clamp(8.0, (lw - 230.0).max(8.0));
                    let sy = (g.card.y + y * zoom).clamp(8.0, (lh - 180.0).max(8.0));
                    self.ctx_menu = Some(ContextMenuState {
                        x: sx,
                        y: sy,
                        link,
                        hover: None,
                    });
                    self.redraw();
                }
            }
            ToBrowser::Favicon {
                width,
                height,
                rgba,
            } => {
                if let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) {
                    let img = Image::from_rgba8(width, height, &rgba).downscale(16, 16);
                    c.favicon = Some(img);
                    self.redraw();
                }
            }
            ToBrowser::Download { url, filename } => {
                self.start_download(url, filename, None);
            }
            ToBrowser::PickFile {
                id: pick_id,
                accept,
                multiple,
            } => {
                let proxy = self.proxy.clone();
                let _ = std::thread::Builder::new()
                    .name("rush-file-picker".into())
                    .spawn(move || {
                        let paths = rush_sys::open_file_dialog(&accept, multiple);
                        let mut files = Vec::new();
                        for path in paths.into_iter().take(rush_ipc::MAX_PICKED_FILES) {
                            let Ok(meta) = std::fs::metadata(&path) else {
                                continue;
                            };
                            if meta.len() as usize > rush_ipc::MAX_PICKED_FILE_BYTES {
                                continue;
                            }
                            let Ok(bytes) = std::fs::read(&path) else {
                                continue;
                            };
                            if bytes.len() > rush_ipc::MAX_PICKED_FILE_BYTES {
                                continue;
                            }
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "file".into());
                            let mime = guess_picked_mime(&path).to_string();
                            let last_modified = meta
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                                .map_or(0, |d| d.as_millis() as u64);
                            files.push(rush_ipc::PickedFile {
                                name,
                                mime,
                                bytes,
                                last_modified,
                            });
                        }
                        let _ = proxy.send_event(UserEvent::FilePicked {
                            tab: id,
                            id: pick_id,
                            files,
                        });
                    });
            }
            ToBrowser::PostMessage {
                target_origin,
                data,
                source_url,
                to_opener,
            } => {
                let origin = rush_engine::origin_of(&source_url).unwrap_or_default();
                let matches_target = |tab_url: &str| -> bool {
                    if target_origin == "*" {
                        return true;
                    }
                    let tab_orig = rush_engine::origin_of(tab_url).unwrap_or_default();
                    let tgt_orig = rush_engine::origin_of(&target_origin)
                        .unwrap_or_else(|| target_origin.clone());
                    !tab_orig.is_empty() && tab_orig == tgt_orig
                };
                if to_opener {
                    let opener = self
                        .tabs
                        .get_mut(id)
                        .and_then(|t| t.content.as_ref())
                        .and_then(|c| c.opener);
                    if let Some(op_id) = opener {
                        if let Some(op_tab) = self.tabs.get_mut(op_id) {
                            let url = op_tab.url().to_string();
                            if matches_target(&url) {
                                if let Some(h) =
                                    op_tab.content.as_ref().and_then(|c| c.host.as_ref())
                                {
                                    h.send(&ToRenderer::PostMessage {
                                        data,
                                        origin,
                                        source_is_opener: false,
                                    });
                                }
                            }
                        }
                    }
                } else {
                    let children: Vec<TabId> = self
                        .tabs
                        .iter()
                        .filter(|t| t.content.as_ref().is_some_and(|c| c.opener == Some(id)))
                        .map(|t| t.id)
                        .collect();
                    for cid in children {
                        if let Some(ctab) = self.tabs.get_mut(cid) {
                            let url = ctab.url().to_string();
                            if matches_target(&url) {
                                if let Some(h) = ctab.content.as_ref().and_then(|c| c.host.as_ref())
                                {
                                    h.send(&ToRenderer::PostMessage {
                                        data: data.clone(),
                                        origin: origin.clone(),
                                        source_is_opener: true,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            // Respondidos pelo `Host` ou só do modo sem janela.
            ToBrowser::Hello { .. }
            | ToBrowser::Fetch { .. }
            | ToBrowser::FetchStream { .. }
            | ToBrowser::StreamCancel(_)
            | ToBrowser::WsOpen { .. }
            | ToBrowser::WsSend { .. }
            | ToBrowser::WsClose { .. }
            | ToBrowser::GetCookie { .. }
            | ToBrowser::SetCookie { .. }
            | ToBrowser::GetStorage { .. }
            | ToBrowser::SetStorage { .. }
            | ToBrowser::Pong(_)
            | ToBrowser::Captured { .. }
            | ToBrowser::MediaCommand { .. }
            | ToBrowser::Cdm(_) => {}
            ToBrowser::Privileged(text) => self.on_privileged(id, text),
            ToBrowser::Fullscreen(on) => {
                let hid = self.host_of_tab(id).map(|h| h.id);
                if let (true, Some(hid)) = (active, hid) {
                    let page_fs = matches!(self.fullscreen, Some(FullscreenMode::Page(_)));
                    if on {
                        self.set_fullscreen(Some(FullscreenMode::Page(hid)));
                    } else if page_fs {
                        self.set_fullscreen(None);
                    }
                } else if let Some(h) = self.host_of_tab(id) {
                    // Aba em segundo plano não vai para tela cheia.
                    h.send(&ToRenderer::FullscreenChanged(false));
                }
            }
            ToBrowser::Platform {
                id: rid,
                method,
                args,
            } => {
                let hwnd = self.win.as_ref().and_then(|w| window_hwnd(&w.window));
                let visible = active && !self.hidden;
                if let Some(h) = self.host_of_tab(id) {
                    let caller = crate::platform_ui::Caller {
                        host: h.id,
                        visible,
                        send: h.sender(),
                    };
                    self.platform_ui.call(&caller, hwnd, rid, &method, args);
                }
            }
            ToBrowser::RequestPermission {
                id: rid,
                kind,
                prompt,
                gesture,
            } => {
                let visible = active && !self.hidden;
                if let Some(h) = self.host_of_tab(id) {
                    let caller = crate::platform_ui::Caller {
                        host: h.id,
                        visible,
                        send: h.sender(),
                    };
                    self.platform_ui
                        .permission(&caller, rid, kind, prompt, gesture);
                }
            }
        }
    }

    // ------------------------------------------------------------- url bar

    fn focus_url(&mut self) {
        self.url_focus = true;
        self.ctx_menu = None;
        self.url_text = if self.tabs.is_empty() || self.tabs.active().url() == HOME {
            String::new()
        } else {
            self.tabs.active().url().to_string()
        };
        self.url_cursor = self.url_text.len();
        self.url_anchor = 0;
        self.update_autocomplete();
        self.redraw();
    }

    fn blur_url(&mut self) {
        self.url_focus = false;
        self.url_drag = false;
        self.ac_items.clear();
        self.ac_sel = None;
        self.sync_url_text();
        self.redraw();
    }

    fn url_sel_range(&self) -> Option<(usize, usize)> {
        (self.url_anchor != self.url_cursor).then(|| {
            (
                self.url_anchor.min(self.url_cursor),
                self.url_anchor.max(self.url_cursor),
            )
        })
    }

    fn url_selected_text(&self) -> Option<&str> {
        let (a, b) = self.url_sel_range()?;
        self.url_text.get(a..b)
    }

    fn url_delete_selection(&mut self) -> bool {
        let Some((a, b)) = self.url_sel_range() else {
            return false;
        };
        self.url_text.replace_range(a..b, "");
        self.url_cursor = a;
        self.url_anchor = a;
        true
    }

    fn url_index_at_x(&self, x: f32) -> usize {
        let g = self.geom();
        let f = g.m.font(13.0);
        let pad = 12.0;
        let inner = g.url.w - 2.0 * pad;
        let before = self.fonts.advance(&self.url_text[..self.url_cursor], &f);
        let shift = (before - inner + 2.0).max(0.0);
        let rel = x - (g.url.x + pad - shift);
        if rel <= 0.0 {
            return 0;
        }
        let mut best = 0;
        let mut prev_w = 0.0f32;
        for (idx, ch) in self.url_text.char_indices() {
            let next = idx + ch.len_utf8();
            let w = self.fonts.advance(&self.url_text[..next], &f);
            let mid = (prev_w + w) * 0.5;
            if rel < mid {
                return best;
            }
            best = next;
            prev_w = w;
        }
        self.url_text.len()
    }

    fn update_autocomplete(&mut self) {
        if !self.url_focus {
            self.ac_items.clear();
            self.ac_sel = None;
            return;
        }
        let mut pool = self.history.clone();
        for b in &self.bookmarks {
            if !pool.iter().any(|e| e.url == b.url) {
                pool.push(b.clone());
            }
        }
        self.ac_items = autocomplete_matches(&pool, &self.url_text, 6);
        self.ac_sel = None;
    }

    fn is_bookmarked(&self, url: &str) -> bool {
        !url.is_empty() && !url.starts_with("about:") && self.bookmarks.iter().any(|b| b.url == url)
    }

    fn toggle_bookmark(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let url = self.tabs.active().url().to_string();
        let title = self.tabs.active().title.clone();
        if url.is_empty() || url.starts_with("about:") {
            return;
        }
        if let Some(pos) = self.bookmarks.iter().position(|b| b.url == url) {
            self.bookmarks.remove(pos);
        } else {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            self.bookmarks.push(HistoryEntry { url, title, ts });
        }
        self.ui_anim.trigger_star_pop();
        if let Some(path) = &self.bookmarks_path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let mut body = String::new();
            for b in &self.bookmarks {
                body.push_str(&encode_history_line(b));
                body.push('\n');
            }
            let _ = std::fs::write(path, body);
        }
        self.redraw();
    }

    fn record_history(&mut self, url: &str, title: &str) {
        if url.is_empty() || url.starts_with("about:") {
            return;
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        if let Some(pos) = self.history.iter().position(|e| e.url == url) {
            self.history.remove(pos);
        }
        let entry = HistoryEntry {
            url: url.to_string(),
            title: title.to_string(),
            ts,
        };
        self.history.push(entry.clone());
        if self.history.len() > MAX_HISTORY_ENTRIES {
            let extra = self.history.len() - MAX_HISTORY_ENTRIES;
            self.history.drain(..extra);
        }
        if let Some(path) = &self.history_path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let _ = writeln!(f, "{}", encode_history_line(&entry));
            }
        }
    }

    fn url_key(&mut self, ev: &KeyEvent) -> bool {
        let ctrl = self.mods.control_key() || self.mods.super_key();
        let shift = self.mods.shift_key();
        let mut text_changed = false;
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => {
                let target = if let Some(idx) = self.ac_sel {
                    self.ac_items
                        .get(idx)
                        .map(|e| e.url.clone())
                        .unwrap_or_else(|| self.resolve_typed(&self.url_text))
                } else {
                    self.resolve_typed(&self.url_text)
                };
                self.url_focus = false;
                self.url_drag = false;
                self.ac_items.clear();
                self.ac_sel = None;
                self.navigate(target);
            }
            Key::Named(NamedKey::Escape) => {
                self.blur_url();
                return false;
            }
            Key::Named(NamedKey::ArrowDown) => {
                if !self.ac_items.is_empty() {
                    self.ac_sel = Some(match self.ac_sel {
                        None => 0,
                        Some(i) => (i + 1) % self.ac_items.len(),
                    });
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                if !self.ac_items.is_empty() {
                    let n = self.ac_items.len();
                    self.ac_sel = Some(match self.ac_sel {
                        None => n - 1,
                        Some(i) => (i + n - 1) % n,
                    });
                }
            }
            Key::Named(NamedKey::Backspace) => {
                if !self.url_delete_selection() {
                    if let Some((i, _)) =
                        self.url_text[..self.url_cursor].char_indices().next_back()
                    {
                        self.url_text.replace_range(i..self.url_cursor, "");
                        self.url_cursor = i;
                        self.url_anchor = i;
                    }
                }
                text_changed = true;
            }
            Key::Named(NamedKey::Delete) => {
                if !self.url_delete_selection() {
                    if let Some(ch) = self.url_text[self.url_cursor..].chars().next() {
                        let end = self.url_cursor + ch.len_utf8();
                        self.url_text.replace_range(self.url_cursor..end, "");
                    }
                }
                text_changed = true;
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if shift {
                    if let Some((i, _)) =
                        self.url_text[..self.url_cursor].char_indices().next_back()
                    {
                        self.url_cursor = i;
                    }
                } else if let Some((a, _)) = self.url_sel_range() {
                    self.url_cursor = a;
                    self.url_anchor = a;
                } else if let Some((i, _)) =
                    self.url_text[..self.url_cursor].char_indices().next_back()
                {
                    self.url_cursor = i;
                    self.url_anchor = i;
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                if shift {
                    if let Some(ch) = self.url_text[self.url_cursor..].chars().next() {
                        self.url_cursor += ch.len_utf8();
                    }
                } else if let Some((_, b)) = self.url_sel_range() {
                    self.url_cursor = b;
                    self.url_anchor = b;
                } else if let Some(ch) = self.url_text[self.url_cursor..].chars().next() {
                    self.url_cursor += ch.len_utf8();
                    self.url_anchor = self.url_cursor;
                }
            }
            Key::Named(NamedKey::Home) => {
                self.url_cursor = 0;
                if !shift {
                    self.url_anchor = 0;
                }
            }
            Key::Named(NamedKey::End) => {
                self.url_cursor = self.url_text.len();
                if !shift {
                    self.url_anchor = self.url_cursor;
                }
            }
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("a") => {
                self.url_anchor = 0;
                self.url_cursor = self.url_text.len();
            }
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("c") => {
                if let Some(sel) = self.url_selected_text() {
                    rush_sys::clipboard_set(sel);
                }
                return false;
            }
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("x") => {
                if let Some(sel) = self.url_selected_text().map(str::to_string) {
                    rush_sys::clipboard_set(&sel);
                    self.url_delete_selection();
                    text_changed = true;
                }
            }
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("v") => {
                if let Some(clip) = rush_sys::clipboard_get() {
                    let clean: String = clip.chars().filter(|ch| !ch.is_control()).collect();
                    self.url_delete_selection();
                    self.url_text.insert_str(self.url_cursor, &clean);
                    self.url_cursor += clean.len();
                    self.url_anchor = self.url_cursor;
                    text_changed = true;
                }
            }
            _ => {
                let Some(text) = ev.text.as_ref().filter(|_| !ctrl) else {
                    return false;
                };
                let insert: String = text.chars().filter(|c| !c.is_control()).collect();
                if insert.is_empty() {
                    return false;
                }
                self.url_delete_selection();
                self.url_text.insert_str(self.url_cursor, &insert);
                self.url_cursor += insert.len();
                self.url_anchor = self.url_cursor;
                text_changed = true;
            }
        }
        if text_changed {
            self.update_autocomplete();
        }
        true
    }

    // ------------------------------------------------------------- input

    fn crashed(&self) -> Option<&str> {
        if self.tabs.is_empty() {
            return None;
        }
        self.tabs.active().content.as_ref()?.crashed.as_deref()
    }

    fn hit(&self, x: f32, y: f32) -> Hit {
        let g = self.geom();
        if let Some(panel) = g.panel {
            if panel.contains(x, y) {
                if !self.url_focus
                    && g.m.show_bookmark
                    && !self.tabs.is_empty()
                    && !self.tabs.active().url().starts_with("about:")
                    && g.bookmark.contains(x, y)
                {
                    return Hit::Bookmark;
                }
                for (r, h) in [
                    (Some(g.back), Hit::Back),
                    (Some(g.forward), Hit::Forward),
                    (Some(g.reload), Hit::Reload),
                    (g.home, Hit::Home),
                    (Some(g.compact), Hit::Compact),
                    (Some(g.url), Hit::Url),
                    (Some(g.new_tab), Hit::NewTab),
                    (Some(g.settings), Hit::Settings),
                    (g.downloads, Hit::Downloads),
                ] {
                    if r.is_some_and(|r| r.contains(x, y)) {
                        return h;
                    }
                }
                for (i, r) in g.tabs.iter().enumerate() {
                    if r.contains(x, y) {
                        let close = hud::Hud::tab_close_rect(*r);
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
            if self.crashed().is_some() {
                return if crash_button(g.card).contains(x, y) {
                    Hit::CrashReload
                } else {
                    Hit::None
                };
            }
            return Hit::Page;
        }
        Hit::None
    }

    fn update_cursor(&self) {
        if let Some(w) = &self.win {
            let icon = match self.hover {
                Hit::Url => CursorIcon::Text,
                Hit::Page => match self.page_cursor {
                    Cursor::Pointer => CursorIcon::Pointer,
                    Cursor::Text => CursorIcon::Text,
                    Cursor::Default => CursorIcon::Default,
                },
                Hit::None => CursorIcon::Default,
                _ => CursorIcon::Pointer,
            };
            w.window.set_cursor(icon);
        }
    }

    fn on_mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if self.url_drag && self.url_focus {
            self.url_cursor = self.url_index_at_x(x);
            self.redraw();
            return;
        }
        if let Some(menu_r) = self.context_menu_rect() {
            let mut new_hover = None;
            if menu_r.contains(x, y) {
                let items = self.context_menu_items();
                let rel_y = y - (menu_r.y + 6.0);
                if rel_y >= 0.0 {
                    let idx = (rel_y / 30.0) as usize;
                    if idx < items.len() && items[idx].enabled {
                        new_hover = Some(idx);
                    }
                }
            }
            if let Some(m) = self.ctx_menu.as_mut() {
                if m.hover != new_hover {
                    m.hover = new_hover;
                    self.redraw();
                }
            }
            return;
        }
        if let Some(ac_r) = self.autocomplete_rect() {
            if ac_r.contains(x, y) {
                let idx = ((y - (ac_r.y + 4.0)) / 38.0).max(0.0) as usize;
                let new_sel = (idx < self.ac_items.len()).then_some(idx);
                if new_sel != self.ac_sel {
                    self.ac_sel = new_sel;
                    self.redraw();
                }
                return;
            }
        }
        let zoom = self.active_zoom();
        if let Some(drag_off) = self.scroll_drag {
            let card = self.geom().card;
            let view_h = card.h / zoom;
            if let Some((page_h, _)) = (!self.tabs.is_empty())
                .then(|| self.tabs.active())
                .and_then(|t| t.content.as_ref().map(|c| (c.page_h, t.scroll_y)))
            {
                if page_h > view_h + 0.5 {
                    let ratio = view_h / page_h;
                    let th_h = (card.h * ratio).max(28.0);
                    let track = (card.h - th_h).max(1.0);
                    let ty = (y - drag_off).clamp(card.y, card.y + track);
                    let pos = (ty - card.y) / track;
                    let target = pos * (page_h - view_h);
                    self.send_input(InputEvent::ScrollTo(target), true);
                    return;
                }
            }
        }
        let mut changed = false;
        if self.compact && self.fullscreen.is_none() {
            let w = self.logical_size().0;
            let peek = self.cfg.metrics.peek_zone(x, w, self.peek);
            if peek != self.peek {
                self.peek = peek;
                changed = true;
            }
        }
        let hit = self.hit(x, y);
        let card = self.geom().card;
        if hit == Hit::Page {
            self.mouse_in_page = true;
            self.send_input(
                InputEvent::MouseMove {
                    x: (x - card.x) / zoom,
                    y: (y - card.y) / zoom,
                },
                false,
            );
        } else if self.mouse_in_page {
            self.mouse_in_page = false;
            self.send_input(InputEvent::MouseLeave, false);
            if self.hover_link.take().is_some() {
                changed = true;
            }
        }
        if hit != self.hover {
            self.hover = hit;
            changed = true;
            self.update_cursor();
        }
        if changed {
            self.redraw();
        }
    }

    fn page_mods(&self) -> Mods {
        Mods {
            ctrl: self.mods.control_key(),
            shift: self.mods.shift_key(),
            alt: self.mods.alt_key(),
            meta: self.mods.super_key(),
        }
    }

    fn on_click(&mut self, button: MouseButton) {
        let (x, y) = self.mouse;
        if button == MouseButton::Left {
            let t = self.hud_target();
            self.ui_anim.press(t, Instant::now());
        }
        if let Some(menu_r) = self.context_menu_rect() {
            if button == MouseButton::Left && menu_r.contains(x, y) {
                let items = self.context_menu_items();
                let rel_y = y - (menu_r.y + 6.0);
                let idx = (rel_y / 30.0).max(0.0) as usize;
                let action = items
                    .get(idx)
                    .filter(|it| it.enabled)
                    .map(|it| it.action.clone());
                self.ctx_menu = None;
                if let Some(act) = action {
                    self.run_context_action(act);
                }
                self.redraw();
                return;
            }
            self.ctx_menu = None;
            self.redraw();
            if button != MouseButton::Right {
                return;
            }
        }
        if button == MouseButton::Left {
            if let Some(ac_r) = self.autocomplete_rect() {
                if ac_r.contains(x, y) {
                    let idx = ((y - (ac_r.y + 4.0)) / 38.0).max(0.0) as usize;
                    if let Some(item) = self.ac_items.get(idx).cloned() {
                        self.url_focus = false;
                        self.url_drag = false;
                        self.ac_items.clear();
                        self.ac_sel = None;
                        self.navigate(item.url);
                        return;
                    }
                }
            }
            if let Some(fb) = self.find_bar_rect() {
                if fb.contains(x, y) {
                    let btn_prev = Rect::new(fb.right() - 78.0, fb.y + 6.0, 22.0, 26.0);
                    let btn_next = Rect::new(fb.right() - 54.0, fb.y + 6.0, 22.0, 26.0);
                    let btn_close = Rect::new(fb.right() - 28.0, fb.y + 6.0, 22.0, 26.0);
                    if btn_prev.contains(x, y) {
                        self.send_find(false, true);
                    } else if btn_next.contains(x, y) {
                        self.send_find(true, true);
                    } else if btn_close.contains(x, y) {
                        self.close_find();
                    }
                    return;
                }
            }
        }
        let hit = self.hit(x, y);
        let card = self.geom().card;
        let zoom = self.active_zoom();
        let page_click = |s: &mut Self, b: Button| {
            let mods = s.page_mods();
            s.page_mouse_down = true;
            s.note_activation();
            s.send_input(
                InputEvent::MouseDown {
                    x: (x - card.x) / zoom,
                    y: (y - card.y) / zoom,
                    button: b,
                    mods,
                },
                true,
            );
        };
        if button == MouseButton::Middle {
            match hit {
                Hit::Tab(i) | Hit::TabClose(i) => self.close_tab(i),
                // O renderer responde com `Open` em segundo plano.
                Hit::Page => page_click(self, Button::Middle),
                _ => {}
            }
            return;
        }
        if button == MouseButton::Right {
            if hit == Hit::Page && !self.tabs.is_empty() {
                page_click(self, Button::Right);
                self.ctx_seq = self.ctx_seq.wrapping_add(1);
                let id = self.ctx_seq;
                let px = (x - card.x) / zoom;
                let py = (y - card.y) / zoom;
                if let Some(h) = self
                    .tabs
                    .active_mut()
                    .content
                    .as_mut()
                    .and_then(|c| c.host.as_mut())
                {
                    h.send(&ToRenderer::ContextQuery { id, x: px, y: py });
                }
            }
            return;
        }
        if button != MouseButton::Left {
            return;
        }
        if hit == Hit::Page {
            let view_h = card.h / zoom;
            if let Some((page_h, scroll_y)) = (!self.tabs.is_empty())
                .then(|| self.tabs.active())
                .and_then(|t| t.content.as_ref().map(|c| (c.page_h, t.scroll_y)))
            {
                if page_h > view_h + 0.5 && x >= card.right() - 12.0 {
                    let ratio = view_h / page_h;
                    let th_h = (card.h * ratio).max(28.0);
                    let track = (card.h - th_h).max(1.0);
                    let pos = (scroll_y / (page_h - view_h)).clamp(0.0, 1.0);
                    let ty = card.y + track * pos;
                    if y >= ty && y <= ty + th_h {
                        self.scroll_drag = Some(y - ty);
                    } else {
                        let new_ty = (y - th_h / 2.0).clamp(card.y, card.y + track);
                        self.scroll_drag = Some(y - new_ty);
                        let target = ((new_ty - card.y) / track) * (page_h - view_h);
                        self.send_input(InputEvent::ScrollTo(target), true);
                    }
                    return;
                }
            }
        }
        if hit != Hit::Url && self.url_focus {
            self.blur_url();
        }
        match hit {
            Hit::Back => self.back(),
            Hit::Forward => self.forward(),
            Hit::Reload => {
                if !self.tabs.is_empty() && self.tabs.active().loading {
                    self.stop_loading();
                } else {
                    self.ui_anim.trigger_reload_spin();
                    self.reload();
                }
            }
            Hit::Bookmark => self.toggle_bookmark(),
            Hit::CrashReload => self.reload(),
            Hit::Compact => {
                self.compact = !self.compact;
                self.peek = false;
                self.redraw();
            }
            Hit::Url => {
                if !self.url_focus {
                    self.focus_url();
                } else {
                    let idx = self.url_index_at_x(x);
                    self.url_cursor = idx;
                    self.url_anchor = idx;
                    self.url_drag = true;
                    self.redraw();
                }
            }
            Hit::Tab(i) => {
                self.tabs.activate(i);
                self.after_switch();
            }
            Hit::TabClose(i) => self.close_tab(i),
            Hit::NewTab => {
                let u = self.cfg.new_tab_url();
                self.new_tab(&u, true);
            }
            Hit::Home => self.go_home(),
            Hit::Settings => self.open_settings(),
            Hit::Downloads => self.new_tab("about:downloads", false),
            Hit::Page => page_click(self, Button::Left),
            Hit::None => {}
        }
    }

    fn on_mouse_release(&mut self, button: MouseButton) {
        if button == MouseButton::Left {
            self.ui_anim.release_all(Instant::now());
            self.request_frame();
        }
        let b = match button {
            MouseButton::Left => {
                self.url_drag = false;
                if self.scroll_drag.take().is_some() {
                    return;
                }
                Button::Left
            }
            MouseButton::Middle => Button::Middle,
            MouseButton::Right => Button::Right,
            _ => return,
        };
        let (x, y) = self.mouse;
        let hit = self.hit(x, y);
        if hit == Hit::Page || self.page_mouse_down {
            self.page_mouse_down = false;
            let card = self.geom().card;
            let zoom = self.active_zoom();
            let mods = self.page_mods();
            self.send_input(
                InputEvent::MouseUp {
                    x: (x - card.x) / zoom,
                    y: (y - card.y) / zoom,
                    button: b,
                    mods,
                },
                true,
            );
        }
    }

    fn on_key(&mut self, ev: KeyEvent) {
        if ev.state == ElementState::Released {
            if !self.url_focus && !self.find_open {
                if let Some(key) = key_name(&ev.logical_key) {
                    let mods = self.page_mods();
                    let code = format!("{:?}", ev.physical_key);
                    self.send_input(InputEvent::KeyUp { key, code, mods }, true);
                }
            }
            return;
        }
        let ctrl = self.mods.control_key() || self.mods.super_key();
        let alt = self.mods.alt_key();
        let shift = self.mods.shift_key();

        // Atalhos do navegador (tabela das configurações, remapeável) e
        // gravação de atalho pedida por about:settings. O botão da HUD que
        // equivale ao atalho "afunda" (`run_action`).
        if self.shortcut_key(&ev) {
            return;
        }
        // Atalhos fixos.
        match &ev.logical_key {
            // Esc sai da tela cheia (da página ou do F11) antes de fechar
            // menu, busca ou parar o carregamento; a página não o recebe.
            Key::Named(NamedKey::Escape) if self.fullscreen.is_some() => {
                return self.set_fullscreen(None);
            }
            Key::Named(NamedKey::F3) if self.find_open => {
                self.send_find(!shift, true);
                return;
            }
            Key::Named(NamedKey::Escape) => {
                if self.ctx_menu.take().is_some() {
                    self.redraw();
                    return;
                }
                if self.find_open && !self.url_focus {
                    self.close_find();
                    return;
                }
                if !self.url_focus && !self.tabs.is_empty() && self.tabs.active().loading {
                    self.stop_loading();
                    return;
                }
            }
            Key::Named(NamedKey::BrowserBack) => {
                self.tap_target(Target::Back);
                return self.back();
            }
            Key::Named(NamedKey::BrowserForward) => {
                self.tap_target(Target::Forward);
                return self.forward();
            }
            Key::Named(NamedKey::Backspace) if alt && !self.url_focus => return self.back(),
            Key::Character(c) if ctrl && !alt && !shift => {
                let low = c.to_ascii_lowercase();
                match low.as_str() {
                    s if s.len() == 1 && matches!(s.as_bytes()[0], b'1'..=b'9') => {
                        let digit = s.as_bytes()[0] - b'0';
                        if let Some(idx) = tab_index_for_shortcut(digit, self.tabs.len()) {
                            self.tabs.activate(idx);
                            self.after_switch();
                        }
                        return;
                    }
                    _ => {}
                }
            }
            _ => {}
        }

        if self.url_focus {
            if self.url_key(&ev) {
                self.redraw();
            }
            return;
        }
        if self.find_open {
            if self.find_key(&ev) {
                self.redraw();
            }
            return;
        }
        if ctrl {
            if let Key::Character(c) = &ev.logical_key {
                if c.eq_ignore_ascii_case("v") {
                    if let Some(clip) = rush_sys::clipboard_get() {
                        self.send_input(InputEvent::Paste(clip), true);
                        return;
                    }
                }
            }
        }
        // A página decide: eventos do DOM e, sem cancelamento, a rolagem.
        self.note_activation();
        if let Some(key) = key_name(&ev.logical_key) {
            let mods = self.page_mods();
            let code = format!("{:?}", ev.physical_key);
            let text = ev.text.as_deref().unwrap_or("").to_string();
            self.send_input(
                InputEvent::KeyDown {
                    key,
                    code,
                    text,
                    mods,
                    repeat: ev.repeat,
                },
                true,
            );
        }
    }

    // ------------------------------------------------------------- render

    /// Compõe no quadro da janela o que mudou. Devolve a região mudada (px
    /// físicos), ou `None`.
    fn prepare(&mut self, fw: u32, fh: u32) -> Option<Rect> {
        if (fw, fh) != self.frame_size {
            self.frame = vec![0; fw as usize * fh as usize];
            self.frame_size = (fw, fh);
            self.full = true;
        }
        let s = self.scale;
        let g = self.geom_for(fw as f32 / s, fh as f32 / s);
        let card = card_px(g.card, s);
        let size = (card.w.max(1.0) as u32, card.h.max(1.0) as u32);
        if size != self.page_size {
            // Cartão mudou de tamanho: preserva o conteúdo anterior no canto
            // superior esquerdo enquanto o renderer rasteriza o quadro novo
            // (evita piscar tela branca ao redimensionar a janela).
            let (ow, oh) = self.page_size;
            let mut next = vec![0xffff_ffffu32; size.0 as usize * size.1 as usize];
            if self.page_valid && ow > 0 && oh > 0 {
                let cw = ow.min(size.0) as usize;
                let ch = oh.min(size.1) as usize;
                for y in 0..ch {
                    let src = y * ow as usize;
                    let dst = y * size.0 as usize;
                    next[dst..dst + cw].copy_from_slice(&self.page_px[src..src + cw]);
                }
            }
            self.page_px = next;
            self.page_size = size;
            self.full = true;
        }
        self.sync_visibility();
        if self.ui_anim.is_sliding() {
            // O cartão está deslizando: a posição muda a cada quadro.
            self.full = true;
        }
        let damage = self.page_damage.take();
        let mut px = std::mem::take(&mut self.frame);
        let out = if self.full {
            self.full = false;
            self.compose(&mut px, None);
            Some(Rect::new(0.0, 0.0, fw as f32, fh as f32))
        } else {
            damage
                .map(|r| r.translate(card.x, card.y).intersect(&card))
                .filter(|r| r.w > 0.0 && r.h > 0.0)
                .inspect(|r| self.compose(&mut px, Some(*r)))
        };
        self.frame = px;
        out
    }

    /// Depuração: `RUSH_WINDOW_SHOT=<arquivo.png>` grava o quadro da janela
    /// (no máximo a cada 0,5 s), para conferir a composição sem captura de tela.
    fn debug_window_shot(&self) {
        static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        let Some(path) = PATH.get_or_init(|| std::env::var("RUSH_WINDOW_SHOT").ok()) else {
            return;
        };
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        *last = Some(Instant::now());
        let (w, h) = self.frame_size;
        let png = crate::headless::encode_png(&self.frame, w, h);
        let _ = std::fs::write(path, png);
    }

    /// Vídeos da aba ativa sobre a página já copiada em `px`: o quadro do
    /// decodificador e, por cima, o que a página pinta sobre ele.
    fn compose_videos(&self, px: &mut [u32], clip: Rect, phys: Rect) {
        if self.tabs.is_empty() {
            return;
        }
        let Some(c) = self.tabs.active().content.as_ref() else {
            return;
        };
        if c.videos.is_empty() {
            return;
        }
        let (fw, fh) = self.frame_size;
        let mut canvas = Canvas::new(px, fw, fh);
        let none = Radii::default();
        #[cfg(windows)]
        let host = c.host.as_ref().map(|h| h.id);
        for v in &c.videos {
            // Vídeo protegido: a imagem fica na sobreposição do sistema.
            #[cfg(windows)]
            if host.is_some_and(|h| crate::overlay::is_protected(h, v.id)) {
                continue;
            }
            let Some(frame) = v.frame.as_ref() else {
                continue;
            };
            let vclip = v
                .clip
                .translate(phys.x, phys.y)
                .intersect(&clip)
                .intersect(&phys);
            if vclip.w <= 0.0 || vclip.h <= 0.0 {
                continue;
            }
            canvas.set_clip(vclip);
            let t = Instant::now();
            canvas.draw_image(frame, v.dest.translate(phys.x, phys.y), vclip, &none, 1.0);
            if crate::vstats::on() {
                VS_WIN_DRAW_US.add(t.elapsed().as_micros() as u64);
            }
            if let Some(o) = v.overlay.as_ref() {
                let at = v.clip.translate(phys.x, phys.y);
                canvas.draw_image(o, at, vclip, &none, 1.0);
            }
        }
    }

    /// Compõe o quadro da janela: tudo (`region = None`) ou só `region`
    /// (px físicos, dentro do cartão da página).
    fn compose(&self, px: &mut [u32], region: Option<Rect>) {
        let (fw, fh) = self.frame_size;
        let s = self.scale;
        let (lw, lh) = (fw as f32 / s, fh as f32 / s);
        let final_g = self.geom_for(lw, lh);
        // Transição do modo compacto: o cartão desliza até a posição final.
        let mut g = final_g.clone();
        g.card = g
            .card
            .translate(self.ui_anim.card_shift(hud::card_edge(&g)), 0.0);
        let phys = card_px(g.card, s);
        let th = self.cfg.theme;
        let ph = fh as f32;
        let radius = g.m.card_radius;
        let clip = region.unwrap_or(Rect::new(0.0, 0.0, fw as f32, fh as f32));

        if region.is_none() {
            // Fundo da janela: degradê, cor ou papel de parede (com cache).
            self.cfg
                .backdrop
                .borrow_mut()
                .fill(px, fw, fh, &th, &self.cfg.s);
            let mut canvas = Canvas::new(px, fw, fh);
            let mut p = Painter {
                c: &mut canvas,
                s,
                fonts: &self.fonts,
            };
            let card = g.card;
            p.rrect(
                Rect::new(card.x - 1.0, card.y - 1.0, card.w + 2.0, card.h + 2.0),
                radius + 1.0,
                th.outline,
            );
            p.rrect(card, radius, Color::WHITE);
        }
        // A página: vem pronta do renderer.
        if self.page_valid && self.crashed().is_none() {
            raster::blit(
                &self.page_px,
                self.page_size.0,
                clip.translate(-phys.x, -phys.y),
                px,
                fw,
                fh,
                phys.x as i32,
                phys.y as i32,
            );
            self.compose_videos(px, clip, phys);
        } else if region.is_some() {
            Canvas::new(px, fw, fh).fill_rect(clip.intersect(&phys), Color::WHITE);
        }
        let mut canvas = Canvas::new(px, fw, fh);
        canvas.set_clip(clip);
        let mut p = Painter {
            c: &mut canvas,
            s,
            fonts: &self.fonts,
        };
        self.paint_card(&mut p, &g, phys, clip, region.is_none());
        let side = self
            .fullscreen
            .is_none()
            .then(|| self.ui_anim.sidebar_geom(&final_g, lw, lh, self.compact))
            .flatten();
        if let Some((panel, (sg, floating))) = side.and_then(|(sg, f)| Some((sg.panel?, (sg, f)))) {
            // Fora do modo compacto a barra lateral não encosta no cartão.
            let panel_phys = Rect::new(panel.x * s, panel.y * s, panel.w * s, panel.h * s);
            let panel_hit = panel_phys.intersect(&clip);
            if region.is_none() || (floating && panel_hit.w > 0.0 && panel_hit.h > 0.0) {
                if floating {
                    // Barra flutuante sobre a página (modo compacto).
                    p.rrect(
                        Rect::new(panel.x - 1.0, panel.y - 1.0, panel.w + 2.0, panel.h + 2.0),
                        12.0,
                        th.outline,
                    );
                    let bg = if self.cfg.backdrop.borrow().is_image() {
                        th.popup
                    } else {
                        th.frame_at(panel.y * s, ph)
                    };
                    p.rrect(panel, 12.0, bg);
                }
                self.paint_sidebar(&mut p, &sg);
            }
        }
        if region.is_none() {
            self.paint_overlays(&mut p, &g);
        }
    }

    /// O que fica por cima da página no cartão: barra de rolagem, cantos,
    /// a pílula do link e, se o processo caiu, o aviso com o botão.
    fn paint_card(&self, p: &mut Painter, g: &Geom, phys: Rect, clip: Rect, full: bool) {
        let card = g.card;
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let content = tab.and_then(|t| t.content.as_ref());

        if let Some(reason) = content.and_then(|c| c.crashed.as_deref()) {
            self.paint_crash(p, card, reason);
        } else if let (Some(tab), Some(c), true) = (tab, content, self.page_valid) {
            // Barra de rolagem fina, só quando há o que rolar.
            let view_h = card.h / c.zoom.clamp(ZOOM_MIN, ZOOM_MAX);
            if c.page_h > view_h + 0.5 {
                p.c.set_clip(phys.intersect(&clip));
                let ratio = view_h / c.page_h;
                let th_h = (card.h * ratio).max(28.0);
                let pos = (tab.scroll_y / (c.page_h - view_h)).clamp(0.0, 1.0);
                let ty = card.y + (card.h - th_h) * pos;
                p.rrect(
                    Rect::new(card.right() - 7.0, ty + 3.0, 4.0, th_h - 6.0),
                    2.0,
                    Color::rgba(0, 0, 0, 70),
                );
                p.c.set_clip(clip);
            }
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

        let radius = g.m.card_radius;
        let cr = (radius * p.s).ceil();
        let touches_corner = full
            || [
                Rect::new(phys.x, phys.y, cr, cr),
                Rect::new(phys.right() - cr, phys.y, cr, cr),
                Rect::new(phys.x, phys.bottom() - cr, cr, cr),
                Rect::new(phys.right() - cr, phys.bottom() - cr, cr, cr),
            ]
            .iter()
            .any(|c| {
                let hit = c.intersect(&clip);
                hit.w > 0.0 && hit.h > 0.0
            });
        if touches_corner && cr > 0.0 {
            // Os cantos levam a cor do fundo atrás deles (no papel de
            // parede, ela muda com x: cada lado com a sua).
            let fw = p.c.width();
            let backdrop = self.cfg.backdrop.borrow();
            let fallback = self.cfg.theme.bottom;
            let halves = [
                (
                    Rect::new(phys.x, phys.y, phys.w / 2.0, phys.h),
                    phys.x as i32,
                ),
                (
                    Rect::new(phys.x + phys.w / 2.0, phys.y, phys.w - phys.w / 2.0, phys.h),
                    phys.right() as i32 - 1,
                ),
            ];
            for (half, x) in halves {
                p.c.set_clip(half.intersect(&clip));
                p.c.mask_round_corners(phys, radius * p.s, &|y| {
                    backdrop.at(x, y, fw as u32).unwrap_or(fallback)
                });
            }
            p.c.set_clip(clip);
        }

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

    /// Aviso de processo perdido (desenhado pelo navegador, ADR 0003).
    fn paint_crash(&self, p: &mut Painter, card: Rect, reason: &str) {
        p.rrect(
            card,
            self.cfg.metrics.card_radius,
            Color::rgb(0xf5, 0xf3, 0xfa),
        );
        let cx = card.x + card.w / 2.0;
        let cy = card.y + card.h / 2.0;
        // Ícone: círculo com um traço (página parada).
        p.c.fill_circle(
            cx * p.s,
            (cy - 70.0) * p.s,
            22.0 * p.s,
            Color::rgb(0xd9, 0xd3, 0xec),
        );
        p.line(
            (cx - 9.0, cy - 70.0),
            (cx + 9.0, cy - 70.0),
            3.0,
            Color::rgb(0x6d, 0x5b, 0xd0),
        );
        let title = if reason.contains("responder") {
            "A página parou de responder"
        } else {
            "Esta página travou"
        };
        let f = FontSpec::new(20.0).bold();
        let tw = p.measure(title, f);
        p.text(
            cx - tw / 2.0,
            cy - 22.0,
            title,
            f,
            Color::rgb(0x2a, 0x27, 0x37),
        );
        let f = FontSpec::new(13.0);
        let msg = p.ellipsize(reason, f, card.w - 60.0);
        let mw = p.measure(&msg, f);
        p.text(
            cx - mw / 2.0,
            cy + 4.0,
            &msg,
            f,
            Color::rgb(0x5d, 0x59, 0x6f),
        );
        let b = crash_button(card);
        let hover = self.hover == Hit::CrashReload;
        p.rrect(
            b,
            8.0,
            if hover {
                Color::rgb(0x5b, 0x49, 0xc0)
            } else {
                Color::rgb(0x6d, 0x5b, 0xd0)
            },
        );
        let f = FontSpec::new(13.0).bold();
        let label = "Recarregar";
        let lw = p.measure(label, f);
        p.text_in(b, b.x + (b.w - lw) / 2.0, label, f, Color::WHITE);
    }

    fn paint_sidebar(&self, p: &mut Painter, g: &Geom) {
        let th = self.cfg.theme;
        let m = g.m;
        let now = Instant::now();
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let loading = tab.is_some_and(|t| t.loading);

        let logo_px = (g.logo.w * p.s).round().max(1.0) as u32;
        {
            let mut cache = self.logo_img.borrow_mut();
            if cache.0 != logo_px {
                cache.0 = logo_px;
                cache.1 = rasterize_logo(logo_px);
            }
            if let Some(logo) = cache.1.as_ref() {
                let dst = Rect::new(
                    g.logo.x * p.s,
                    g.logo.y * p.s,
                    g.logo.w * p.s,
                    g.logo.h * p.s,
                );
                p.c.draw_image(logo, dst, dst, &Radii::default(), 1.0);
            }
        }
        self.paint_nav_buttons(p, g, now);
        // Rodapé: configurações e downloads.
        self.paint_footer_buttons(p, g, now);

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
        let f = m.font(13.0);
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
            if let Some((a, b)) = self.url_sel_range() {
                let sx0 = p.measure(&self.url_text[..a], f);
                let sx1 = p.measure(&self.url_text[..b], f);
                p.rrect(
                    Rect::new(
                        url.x + pad + sx0 - shift,
                        url.y + 9.0,
                        (sx1 - sx0).max(4.0),
                        url.h - 18.0,
                    ),
                    3.0,
                    th.accent.with_alpha(110),
                );
            }
            p.text_in(url, url.x + pad - shift, &self.url_text, f, th.text);
            if self.url_sel_range().is_none() {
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
                x += self.paint_lock(p, x, url.y + url.h / 2.0, now);
            }
            let show_star = m.show_bookmark && !t.url().starts_with("about:");
            let star_w = if show_star { 26.0 } else { 0.0 };
            let zoom = self.active_zoom();
            let zoom_badge =
                ((zoom - 1.0).abs() > 0.01).then(|| format!("{}%", (zoom * 100.0).round() as u32));
            let badge_w = zoom_badge
                .as_ref()
                .map_or(0.0, |b| p.measure(b, FontSpec::new(11.0)) + 16.0);
            let text = p.ellipsize(
                &shown,
                f,
                (url.right() - pad - x - badge_w - star_w).max(20.0),
            );
            p.text_in(url, x, &text, f, color);
            if let Some(zb) = zoom_badge {
                let zf = FontSpec::new(11.0);
                let bw = p.measure(&zb, zf) + 10.0;
                let br = Rect::new(url.right() - pad - bw - star_w + 4.0, url.y + 9.0, bw, 20.0);
                p.rrect(br, 6.0, th.active);
                p.text_in(br, br.x + 5.0, &zb, zf, th.text);
            }
            if show_star {
                self.paint_bookmark_star(p, g, now);
            }
            if loading {
                let phase = (icons::clock(now) * 0.85).fract();
                ui::draw_loading_bar(p, url, phase, th.accent);
            }
        }

        // Abas verticais (animadas pela HUD).
        self.paint_tab_list(p, g, now);

        // Rodapé com diagnóstico (medir é parte do projeto).
        if let Some(c) = tab.and_then(|t| t.content.as_ref()) {
            let st = &c.stats;
            let mem = c
                .host
                .as_ref()
                .and_then(Host::memory)
                .map_or(String::new(), |m| {
                    format!(" · página {:.0} MB", m.private as f64 / 1048576.0)
                });
            let info = format!(
                "{} nós · layout {:.0} ms · quadro {:.1} ms · entrada {:.0} ms{mem}",
                st.nodes, st.layout_ms, self.frame_ms, self.input_ms
            );
            // Cabe na barra (com ela à direita, não sai da janela; à
            // esquerda, não invade o cartão).
            let (x, max_w) = g.panel.map_or((10.0, 220.0), |r| (r.x + 14.0, r.w - 24.0));
            let f = FontSpec::new(11.0);
            let info = p.ellipsize(&info, f, max_w.max(20.0));
            p.text(
                x,
                g.footer_y,
                &info,
                f,
                Color::rgba(th.dim.r, th.dim.g, th.dim.b, 150),
            );
        }
    }
}

/// A aba precisa de processo novo (não tem, ou o dela morreu)?
fn needs_host(c: Option<&TabContent>) -> bool {
    c.map_or(true, |c| c.host.as_ref().map_or(true, |h| !h.alive()))
}

/// Título para a aba: o do documento, ou o domínio.
fn tab_title(title: &str, url: &str) -> String {
    let t: String = title.trim().chars().take(300).collect();
    if t.is_empty() || t == url {
        display_host(url).to_string()
    } else {
        t
    }
}

/// O que uma página pode pedir para abrir: nada de `javascript:`, `data:`
/// nem esquemas estranhos no topo.
fn navigable(url: &str) -> bool {
    let l = url.to_ascii_lowercase();
    l.starts_with("http://")
        || l.starts_with("https://")
        || l.starts_with("file:")
        || l == "about:home"
        || l == "about:blank"
}

/// [`navigable`] para os testes de outros módulos.
#[cfg(test)]
pub fn navigable_for_test(url: &str) -> bool {
    navigable(url)
}

fn crash_button(card: Rect) -> Rect {
    Rect::new(
        card.x + card.w / 2.0 - 60.0,
        card.y + card.h / 2.0 + 30.0,
        120.0,
        34.0,
    )
}

/// `KeyboardEvent.key` de uma tecla do winit.
pub fn key_name(k: &Key) -> Option<String> {
    let named = match k {
        Key::Character(c) => return Some(c.chars().take(8).collect()),
        Key::Named(n) => n,
        _ => return None,
    };
    Some(
        match named {
            NamedKey::Enter => "Enter",
            NamedKey::Tab => "Tab",
            NamedKey::Space => " ",
            NamedKey::Backspace => "Backspace",
            NamedKey::Delete => "Delete",
            NamedKey::Escape => "Escape",
            NamedKey::ArrowDown => "ArrowDown",
            NamedKey::ArrowUp => "ArrowUp",
            NamedKey::ArrowLeft => "ArrowLeft",
            NamedKey::ArrowRight => "ArrowRight",
            NamedKey::Home => "Home",
            NamedKey::End => "End",
            NamedKey::PageUp => "PageUp",
            NamedKey::PageDown => "PageDown",
            _ => return None,
        }
        .to_string(),
    )
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.win.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("Rush")
            .with_window_icon(window_icon())
            .with_inner_size(LogicalSize::new(1280.0, 820.0))
            .with_min_inner_size(LogicalSize::new(520.0, 360.0))
            .with_theme(self.cfg.window_theme());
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
        self.apply_runtime_prefs();
        if self.tabs.is_empty() {
            self.open_startup_tabs();
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            if self.ui_anim.needs_frame(Instant::now()) {
                self.full = true;
            }
            self.request_frame();
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.poll_settings();
        // A HUD só pede quadros enquanto algo se move (custo zero parada),
        // espaçados pelo ritmo de quadros desde o último pintado.
        let now = Instant::now();
        match self.ui_anim.frame_deadline(now) {
            Some(at) if at <= now => {
                self.full = true;
                if let Some(w) = &self.win {
                    w.window.request_redraw();
                }
                el.set_control_flow(ControlFlow::Wait);
            }
            Some(at) => el.set_control_flow(ControlFlow::WaitUntil(at)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, ev: UserEvent) {
        match ev {
            UserEvent::Fetched {
                tab,
                seq,
                url,
                result,
            } => self.on_fetched(tab, seq, url, result),
            UserEvent::DownloadFinished { filename, error } => {
                let msg = match error {
                    None => format!("Baixado: {filename}"),
                    Some(e) => format!("Falha no download ({filename}): {e}"),
                };
                self.download_notice = Some((msg, Instant::now()));
                let (done, total) = &mut self.downloads_batch;
                *done = (*done + 1).min(*total);
                if *done >= *total {
                    self.downloads_batch = (0, 0);
                }
                self.redraw();
            }
            UserEvent::Host { id, ev } => self.on_host(id, ev),
            UserEvent::FocusHost(host) => {
                if let Some(tab) = self.tab_of_host(host) {
                    let pos = self.tabs.iter().position(|t| t.id == tab);
                    if let Some(i) = pos {
                        self.tabs.activate(i);
                        self.after_switch();
                    }
                }
                if let Some(w) = &self.win {
                    w.window.set_minimized(false);
                    w.window.focus_window();
                }
            }
            UserEvent::FilePicked { tab, id, files } => {
                if let Some(h) = self
                    .tabs
                    .get_mut(tab)
                    .and_then(|t| t.content.as_ref())
                    .and_then(|c| c.host.as_ref())
                {
                    h.send(&ToRenderer::FilePicked { id, files });
                }
            }
            UserEvent::PrivilegedReply { tab, text } => self.send_privileged(tab, text),
        }
    }

    fn exiting(&mut self, _el: &ActiveEventLoop) {
        self.on_exit();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(_) => self.redraw(),
            WindowEvent::ThemeChanged(_) => self.on_system_theme(),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = scale_factor as f32;
                self.redraw();
            }
            // Janela coberta ou minimizada: nenhum quadro até voltar, e a
            // aba ativa solta a superfície.
            WindowEvent::Occluded(hidden) => {
                self.hidden = hidden;
                self.page_valid = false;
                self.sync_visibility();
                if !hidden {
                    self.redraw();
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::CursorMoved { position, .. } => {
                let s = self.scale;
                self.on_mouse_move(position.x as f32 / s, position.y as f32 / s);
                self.update_hud_hover();
            }
            WindowEvent::CursorLeft { .. } => {
                if self.mouse_in_page {
                    self.mouse_in_page = false;
                    self.send_input(InputEvent::MouseLeave, false);
                }
                if self.hover_link.take().is_some() || self.hover != Hit::None {
                    self.hover = Hit::None;
                    self.redraw();
                }
                if self.ui_anim.set_hover(Target::None, Instant::now()) {
                    self.redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => self.on_click(button),
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button,
                ..
            } => self.on_mouse_release(button),
            WindowEvent::MouseWheel { delta, .. } => {
                // Roda com "dentes": rolagem animada. Trackpad (pixels): o
                // sistema já suaviza, então vai direto.
                let (dy, smooth) = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (-y * WHEEL_STEP, true),
                    MouseScrollDelta::PixelDelta(p) => (-(p.y as f32) / self.scale, false),
                };
                if self.hit(self.mouse.0, self.mouse.1) == Hit::Page {
                    self.send_input(InputEvent::Wheel { dy, smooth }, true);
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
        self.sync_hud(t0);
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
                    // copiar a parte mudada.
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
        #[cfg(windows)]
        self.sync_protected();
        self.debug_window_shot();
        self.frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
        if let Some(at) = self.latency_from.take() {
            self.input_ms = at.elapsed().as_secs_f32() * 1000.0;
        }
    }
}

/// Ícone de um item do menu de contexto.
#[allow(unreachable_patterns)]
fn context_icon(a: &ContextAction) -> Option<Icon> {
    match a {
        ContextAction::OpenLinkNewTab(_) => Some(Icon::NewWindow),
        ContextAction::CopyLink(_) => Some(Icon::Link),
        ContextAction::Back => Some(Icon::Back),
        ContextAction::Forward => Some(Icon::Forward),
        ContextAction::Reload => Some(Icon::Reload),
        _ => None,
    }
}

#[cfg(windows)]
impl App {
    /// Põe os vídeos protegidos da aba ativa sobre a janela, no lugar do
    /// `<video>` deste quadro (sem nenhum registrado, não faz nada).
    fn sync_protected(&mut self) {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(win) = self.win.as_ref() else {
            return;
        };
        let hwnd = match win.window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => return,
        };
        let s = self.scale;
        let (fw, fh) = self.frame_size;
        // Mesma geometria de `compose`: em tela cheia o vídeo protegido
        // acompanha o cartão, que ocupa a janela inteira.
        let mut g = self.geom_for(fw as f32 / s, fh as f32 / s);
        // Mesmo deslocamento do cartão que `compose` usa no modo compacto.
        g.card = g
            .card
            .translate(self.ui_anim.card_shift(hud::card_edge(&g)), 0.0);
        let phys = card_px(g.card, s);
        let content = (!self.tabs.is_empty())
            .then(|| self.tabs.active().content.as_ref())
            .flatten();
        let active = content.and_then(|c| c.host.as_ref()).map(|h| h.id);
        let mut boxes = Vec::new();
        if let Some(c) = content {
            for v in &c.videos {
                let dest = v.dest.translate(phys.x, phys.y);
                let clip = v.clip.translate(phys.x, phys.y).intersect(&phys);
                if clip.w <= 0.0 || clip.h <= 0.0 {
                    continue;
                }
                boxes.push(crate::overlay::VideoBox {
                    media: v.id,
                    dest: [dest.x, dest.y, dest.w, dest.h],
                    clip: [clip.x, clip.y, clip.w, clip.h],
                    cover: v.overlay.as_ref().map(|o| (o.px.as_slice(), o.width, o.height)),
                    cover_gen: v.overlay_gen,
                });
            }
        }
        // Interface do navegador desenhada sobre o cartão.
        let occluders: Vec<[f32; 4]> = [
            self.find_bar_rect(),
            self.autocomplete_rect(),
            self.context_menu_rect(),
        ]
        .into_iter()
        .flatten()
        .map(|r| [r.x * s, r.y * s, r.w * s, r.h * s])
        .collect();
        let window = crate::overlay::WindowPixels {
            px: &self.frame,
            width: fw,
            height: fh,
            occluders: &occluders,
        };
        self.protected.sync(hwnd, active, !self.hidden, &boxes, &window);
        // Vídeo protegido tocando na aba da frente mantém a tela acesa,
        // como o Wake Lock (o caminho comum passa pela página).
        let playing = active.filter(|&h| !self.hidden && crate::overlay::is_playing(h));
        self.platform_ui.set_video_wake(playing);
    }
}

#[derive(Clone)]
enum ContextAction {
    OpenLinkNewTab(String),
    CopyLink(String),
    Back,
    Forward,
    Reload,
}

struct ContextItem {
    label: &'static str,
    enabled: bool,
    action: ContextAction,
}

impl App {
    fn find_bar_rect(&self) -> Option<Rect> {
        if !self.find_open {
            return None;
        }
        let card = self.geom().card;
        let w = 310.0f32.min((card.w - 24.0).max(180.0));
        Some(Rect::new(card.right() - w - 12.0, card.y + 12.0, w, 38.0))
    }

    fn autocomplete_rect(&self) -> Option<Rect> {
        if !self.url_focus || self.ac_items.is_empty() {
            return None;
        }
        let g = self.geom();
        let h = self.ac_items.len() as f32 * 38.0 + 8.0;
        let w = g.url.w.max(320.0);
        Some(Rect::new(g.url.x, g.url.bottom() + 4.0, w, h))
    }

    fn context_menu_items(&self) -> Vec<ContextItem> {
        let Some(menu) = &self.ctx_menu else {
            return Vec::new();
        };
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        let can_back = tab.is_some_and(|t| t.history.can_back());
        let can_fwd = tab.is_some_and(|t| t.history.can_forward());
        let mut items = Vec::new();
        if let Some(link) = &menu.link {
            items.push(ContextItem {
                label: "Abrir link em nova aba",
                enabled: true,
                action: ContextAction::OpenLinkNewTab(link.clone()),
            });
            items.push(ContextItem {
                label: "Copiar endereço do link",
                enabled: true,
                action: ContextAction::CopyLink(link.clone()),
            });
        }
        items.push(ContextItem {
            label: "Voltar",
            enabled: can_back,
            action: ContextAction::Back,
        });
        items.push(ContextItem {
            label: "Avançar",
            enabled: can_fwd,
            action: ContextAction::Forward,
        });
        items.push(ContextItem {
            label: "Recarregar",
            enabled: true,
            action: ContextAction::Reload,
        });
        items
    }

    fn context_menu_rect(&self) -> Option<Rect> {
        let menu = self.ctx_menu.as_ref()?;
        let items = self.context_menu_items();
        let h = items.len() as f32 * 30.0 + 12.0;
        Some(Rect::new(menu.x, menu.y, 220.0, h))
    }

    fn run_context_action(&mut self, action: ContextAction) {
        match action {
            ContextAction::OpenLinkNewTab(url) => {
                if navigable(&url) {
                    self.new_tab(&url, true);
                }
            }
            ContextAction::CopyLink(url) => rush_sys::clipboard_set(&url),
            ContextAction::Back => self.back(),
            ContextAction::Forward => self.forward(),
            ContextAction::Reload => self.reload(),
        }
    }

    fn send_find(&mut self, forward: bool, step: bool) {
        if self.tabs.is_empty() {
            return;
        }
        let query = self.find_query.clone();
        if let Some(h) = self
            .tabs
            .active_mut()
            .content
            .as_mut()
            .and_then(|c| c.host.as_mut())
        {
            h.send(&ToRenderer::Find {
                query,
                forward,
                step,
            });
        }
    }

    fn close_find(&mut self) {
        self.find_open = false;
        self.find_current = 0;
        self.find_total = 0;
        if !self.tabs.is_empty() {
            if let Some(h) = self
                .tabs
                .active_mut()
                .content
                .as_mut()
                .and_then(|c| c.host.as_mut())
            {
                h.send(&ToRenderer::Find {
                    query: String::new(),
                    forward: true,
                    step: false,
                });
            }
        }
        self.redraw();
    }

    fn find_key(&mut self, ev: &KeyEvent) -> bool {
        let ctrl = self.mods.control_key() || self.mods.super_key();
        let shift = self.mods.shift_key();
        let mut changed = false;
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => {
                self.send_find(!shift, true);
                return false;
            }
            Key::Named(NamedKey::Escape) => {
                self.close_find();
                return false;
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some((i, _)) = self.find_query[..self.find_cursor]
                    .char_indices()
                    .next_back()
                {
                    self.find_query.replace_range(i..self.find_cursor, "");
                    self.find_cursor = i;
                    changed = true;
                }
            }
            Key::Named(NamedKey::Delete) => {
                if let Some(ch) = self.find_query[self.find_cursor..].chars().next() {
                    let end = self.find_cursor + ch.len_utf8();
                    self.find_query.replace_range(self.find_cursor..end, "");
                    changed = true;
                }
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if let Some((i, _)) = self.find_query[..self.find_cursor]
                    .char_indices()
                    .next_back()
                {
                    self.find_cursor = i;
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                if let Some(ch) = self.find_query[self.find_cursor..].chars().next() {
                    self.find_cursor += ch.len_utf8();
                }
            }
            Key::Named(NamedKey::Home) => self.find_cursor = 0,
            Key::Named(NamedKey::End) => self.find_cursor = self.find_query.len(),
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("v") => {
                if let Some(clip) = rush_sys::clipboard_get() {
                    let clean: String = clip.chars().filter(|ch| !ch.is_control()).collect();
                    self.find_query.insert_str(self.find_cursor, &clean);
                    self.find_cursor += clean.len();
                    changed = true;
                }
            }
            _ => {
                let Some(text) = ev.text.as_ref().filter(|_| !ctrl) else {
                    return false;
                };
                let insert: String = text.chars().filter(|c| !c.is_control()).collect();
                if insert.is_empty() {
                    return false;
                }
                self.find_query.insert_str(self.find_cursor, &insert);
                self.find_cursor += insert.len();
                changed = true;
            }
        }
        if changed {
            self.send_find(true, false);
        }
        true
    }

    fn start_download(
        &mut self,
        url: String,
        filename: Option<String>,
        pre_fetched: Option<Vec<u8>>,
    ) {
        let loader = self.loader.clone();
        let proxy = self.proxy.clone();
        let name = filename.unwrap_or_else(|| filename_from_url(&url));
        self.downloads_batch.1 += 1;
        self.request_frame();
        let _ = std::thread::Builder::new()
            .name("rush-dl".into())
            .spawn(move || {
                let dir = downloads_dir();
                // "Perguntar onde salvar": o diálogo vem antes da busca.
                let chosen = if crate::settings::get().downloads.ask {
                    match rush_sys::save_file_dialog(&name, Some(&dir)) {
                        Some(p) => Some(p),
                        None => {
                            let _ = proxy.send_event(UserEvent::DownloadFinished {
                                filename: name,
                                error: Some("cancelado".into()),
                            });
                            return;
                        }
                    }
                } else {
                    None
                };
                let bytes = match pre_fetched {
                    Some(b) => Ok(b),
                    None => loader.request(&Request::get(&url)).map(|r| r.body),
                };
                let res = bytes.and_then(|data| {
                    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                    let path = chosen.unwrap_or_else(|| unique_download_path(&dir, &name));
                    std::fs::write(&path, &data).map_err(|e| e.to_string())?;
                    Ok(path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or(name.clone()))
                });
                let ev = match res {
                    Ok(saved) => UserEvent::DownloadFinished {
                        filename: saved,
                        error: None,
                    },
                    Err(e) => UserEvent::DownloadFinished {
                        filename: name,
                        error: Some(e),
                    },
                };
                let _ = proxy.send_event(ev);
            });
    }

    fn paint_overlays(&self, p: &mut Painter, _g: &Geom) {
        let th = self.cfg.theme;
        let now = Instant::now();
        // 1. Autocomplete dropdown da barra de endereço.
        if let Some(ac_r) = self.autocomplete_rect() {
            p.rrect(
                Rect::new(ac_r.x - 1.0, ac_r.y - 1.0, ac_r.w + 2.0, ac_r.h + 2.0),
                11.0,
                th.outline,
            );
            p.rrect(ac_r, 10.0, th.popup);
            let tf = FontSpec::new(12.5);
            let uf = FontSpec::new(11.0);
            for (i, item) in self.ac_items.iter().enumerate() {
                let row = Rect::new(
                    ac_r.x + 4.0,
                    ac_r.y + 4.0 + i as f32 * 38.0,
                    ac_r.w - 8.0,
                    36.0,
                );
                if self.ac_sel == Some(i) {
                    p.rrect(row, 7.0, th.active);
                }
                let title = if item.title.is_empty() {
                    display_host(&item.url).to_string()
                } else {
                    item.title.clone()
                };
                let t_str = p.ellipsize(&title, tf, row.w - 18.0);
                let u_str = p.ellipsize(&item.url, uf, row.w - 18.0);
                p.text(row.x + 9.0, row.y + 15.0, &t_str, tf, th.text);
                p.text(row.x + 9.0, row.y + 30.0, &u_str, uf, th.dim);
            }
        }

        // 2. Barra flutuante de busca na página (Ctrl+F).
        if let Some(fb) = self.find_bar_rect() {
            p.rrect(
                Rect::new(fb.x - 1.0, fb.y - 1.0, fb.w + 2.0, fb.h + 2.0),
                11.0,
                th.outline,
            );
            p.rrect(fb, 10.0, th.popup);
            let f = FontSpec::new(12.5);
            let count = if self.find_query.is_empty() {
                String::new()
            } else {
                format!("{} / {}", self.find_current, self.find_total)
            };
            let cf = FontSpec::new(11.5);
            let cw = if count.is_empty() {
                0.0
            } else {
                p.measure(&count, cf) + 8.0
            };
            let text_w = (fb.w - 112.0 - cw).max(40.0);
            let tx = fb.x + 30.0;
            let phys = Rect::new(tx * p.s, fb.y * p.s, text_w * p.s, fb.h * p.s);
            p.c.set_clip(phys);
            let before = p.measure(&self.find_query[..self.find_cursor], f);
            let shift = (before - text_w + 4.0).max(0.0);
            if self.find_query.is_empty() {
                p.text_in(fb, tx, "Localizar na página…", f, th.dim);
            } else {
                p.text_in(fb, tx - shift, &self.find_query, f, th.text);
            }
            let cx = tx + before - shift;
            p.rect(Rect::new(cx, fb.y + 9.0, 1.2, fb.h - 18.0), th.accent);
            p.c.reset_clip();
            if !count.is_empty() {
                p.text_in(fb, fb.right() - 82.0 - cw, &count, cf, th.dim);
            }
            self.paint_find_icons(p, fb, now);
        }

        // 3. Aviso breve de download (até 5 segundos).
        if let Some((msg, at)) = &self.download_notice {
            if at.elapsed() < Duration::from_secs(5) {
                let card = self.geom().card;
                let f = FontSpec::new(12.0);
                let text = p.ellipsize(msg, f, (card.w * 0.5).max(160.0));
                let tw = p.measure(&text, f);
                let r = Rect::new(
                    card.right() - tw - 32.0,
                    card.bottom() - 34.0,
                    tw + 20.0,
                    24.0,
                );
                p.rrect(r, 8.0, Color::rgba(28, 26, 36, 235));
                p.text_in(r, r.x + 10.0, &text, f, Color::rgb(0xee, 0xec, 0xf6));
            }
        }

        // 4. Menu de contexto (botão direito).
        if let Some(menu_r) = self.context_menu_rect() {
            let items = self.context_menu_items();
            let hover = self.ctx_menu.as_ref().and_then(|m| m.hover);
            p.rrect(
                Rect::new(
                    menu_r.x - 1.0,
                    menu_r.y - 1.0,
                    menu_r.w + 2.0,
                    menu_r.h + 2.0,
                ),
                10.0,
                th.outline,
            );
            p.rrect(menu_r, 9.0, th.popup);
            let f = FontSpec::new(12.5);
            for (i, item) in items.iter().enumerate() {
                let row = Rect::new(
                    menu_r.x + 5.0,
                    menu_r.y + 6.0 + i as f32 * 30.0,
                    menu_r.w - 10.0,
                    28.0,
                );
                if hover == Some(i) && item.enabled {
                    p.rrect(row, 6.0, th.active);
                }
                let col = if item.enabled {
                    th.text
                } else {
                    Color::rgba(th.dim.r, th.dim.g, th.dim.b, 95)
                };
                let icon = context_icon(&item.action);
                if let Some(icon) = icon {
                    let ic = if item.enabled { th.dim } else { col };
                    let ic = if hover == Some(i) { th.text } else { ic };
                    self.paint_menu_icon(p, row, i, icon, ic, now);
                }
                p.text_in(row, row.x + 34.0, item.label, f, col);
            }
        }
    }
}

/// Mapeia `Ctrl+1..9` para o índice da aba (`Ctrl+9` vai para a última aba).
fn tab_index_for_shortcut(digit: u8, tab_count: usize) -> Option<usize> {
    if tab_count == 0 {
        return None;
    }
    match digit {
        1..=8 => {
            let idx = (digit as usize) - 1;
            (idx < tab_count).then_some(idx)
        }
        9 => Some(tab_count - 1),
        _ => None,
    }
}

fn push_closed_tab(stack: &mut VecDeque<ClosedTab>, tab: ClosedTab) {
    if stack.len() >= MAX_CLOSED_TABS {
        stack.pop_front();
    }
    stack.push_back(tab);
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn encode_history_line(e: &HistoryEntry) -> String {
    format!(
        "{{\"url\":\"{}\",\"title\":\"{}\",\"ts\":{}}}",
        json_escape(&e.url),
        json_escape(&e.title),
        e.ts
    )
}

fn extract_json_str(line: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let start = line.find(&pat)? + pat.len();
    let mut out = String::new();
    let mut chars = line[start..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn decode_history_line(line: &str) -> Option<HistoryEntry> {
    let url = extract_json_str(line, "url")?;
    let title = extract_json_str(line, "title").unwrap_or_default();
    let ts = line
        .find("\"ts\":")
        .and_then(|i| {
            let rest = line[i + 5..].trim_start();
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            rest[..end].parse::<u64>().ok()
        })
        .unwrap_or(0);
    Some(HistoryEntry { url, title, ts })
}

fn load_history(path: &Path) -> Vec<HistoryEntry> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out: Vec<HistoryEntry> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(entry) = decode_history_line(trimmed) {
            if let Some(pos) = out.iter().position(|e| e.url == entry.url) {
                out.remove(pos);
            }
            out.push(entry);
        }
    }
    if out.len() > MAX_HISTORY_ENTRIES {
        let extra = out.len() - MAX_HISTORY_ENTRIES;
        out.drain(..extra);
    }
    out
}

fn autocomplete_matches(history: &[HistoryEntry], query: &str, limit: usize) -> Vec<HistoryEntry> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut prefix = Vec::new();
    let mut substr = Vec::new();
    for e in history.iter().rev() {
        let u = e.url.to_ascii_lowercase();
        let t = e.title.to_ascii_lowercase();
        let host = display_host(&e.url).to_ascii_lowercase();
        if u.starts_with(&q) || host.starts_with(&q) || t.starts_with(&q) {
            prefix.push(e.clone());
        } else if u.contains(&q) || t.contains(&q) {
            substr.push(e.clone());
        }
        if prefix.len() >= limit {
            break;
        }
    }
    prefix.extend(substr);
    prefix.truncate(limit);
    prefix
}

/// Pasta de downloads (das configurações).
fn downloads_dir() -> PathBuf {
    crate::settings::get().downloads_dir()
}

fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let clean: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let trimmed = clean.trim_matches(|c: char| c == ' ' || c == '.');
    if trimmed.is_empty() {
        "download".to_string()
    } else {
        trimmed.to_string()
    }
}

fn filename_from_url(url: &str) -> String {
    let no_frag = url.split(['?', '#']).next().unwrap_or(url);
    let seg = no_frag.rsplit('/').next().unwrap_or("download");
    sanitize_filename(seg)
}

fn guess_picked_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("txt") | Some("log") => "text/plain",
        Some("html") | Some("htm") => "text/html",
        Some("css") => "text/css",
        Some("js") | Some("mjs") => "application/javascript",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

fn unique_download_path(dir: &Path, filename: &str) -> PathBuf {
    let clean = sanitize_filename(filename);
    let first = dir.join(&clean);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, format!(".{e}")),
        _ => (clean.as_str(), String::new()),
    };
    for i in 1u32.. {
        let candidate = dir.join(format!("{stem} ({i}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

/// Tamanho lógico a partir da janela (ou de `frame_size` enquanto `render`
/// retira `self.win` temporariamente).
fn logical_size_of(win_size: Option<(u32, u32)>, frame_size: (u32, u32), scale: f32) -> (f32, f32) {
    let (w, h) = match win_size {
        Some(s) => s,
        None if frame_size.0 > 0 && frame_size.1 > 0 => frame_size,
        None => return (1280.0, 800.0),
    };
    (w as f32 / scale, h as f32 / scale)
}

/// Cartão da página em px físicos inteiros.
fn card_px(card: Rect, s: f32) -> Rect {
    let x0 = (card.x * s).round();
    let y0 = (card.y * s).round();
    let x1 = (card.right() * s).round();
    let y1 = (card.bottom() * s).round();
    Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_size_falls_back_to_frame_size_when_win_is_taken() {
        assert_eq!(
            logical_size_of(None, (1920, 1080), 1.5),
            (1920.0 / 1.5, 1080.0 / 1.5)
        );
        assert_eq!(logical_size_of(None, (1280, 820), 1.0), (1280.0, 820.0));
        assert_eq!(logical_size_of(None, (0, 0), 1.0), (1280.0, 800.0));
    }

    #[test]
    fn discard_policy_evicts_lru_over_3_background_tabs_and_preserves_history() {
        // 4 abas em segundo plano (excede o teto de 3): escolhe a de menor last_active.
        let bg = vec![
            (0, 10, 20 << 20),
            (1, 5, 20 << 20),
            (2, 30, 20 << 20),
            (4, 20, 20 << 20),
        ];
        assert_eq!(
            pick_discard_victim(&bg, 100 << 20, DEFAULT_MAX_BG_TABS, DEFAULT_MAX_MB),
            Some(1)
        );
        // Com 3 abas em segundo plano e dentro do orçamento de 512 MB: não descarta.
        let ok = vec![(0, 10, 20 << 20), (2, 30, 20 << 20), (4, 20, 20 << 20)];
        assert_eq!(
            pick_discard_victim(&ok, 100 << 20, DEFAULT_MAX_BG_TABS, DEFAULT_MAX_MB),
            None
        );
        // Com 3 abas em segundo plano mas acima de 512 MB: descarta a LRU (índice 0).
        assert_eq!(
            pick_discard_victim(&ok, 600 << 20, DEFAULT_MAX_BG_TABS, DEFAULT_MAX_MB),
            Some(0)
        );

        // Verifica que Tab<TabContent> preserva URL, histórico e scroll_y ao descartar.
        let mut tabs = Tabs::<TabContent>::new();
        let id = tabs.open();
        {
            let t = tabs.get_mut(id).unwrap();
            t.history.push("https://a.test");
            t.history.push("https://b.test");
            t.scroll_y = 240.0;
            t.title = "Página B".into();
            t.content = Some(TabContent {
                host: None,
                shown: false,
                page_h: 1200.0,
                stats: PageStats::default(),
                crashed: None,
                discarded: true,
                last_active: 1,
                zoom: 1.0,
                favicon: None,
                opener: None,
                videos: Vec::new(),
            });
        }
        let t = tabs.get_mut(id).unwrap();
        assert_eq!(t.url(), "https://b.test");
        assert!(t.history.can_back());
        assert_eq!(t.scroll_y, 240.0);
        assert!(t.content.as_ref().unwrap().discarded);
    }

    #[test]
    fn history_jsonl_roundtrip_and_autocomplete_matching() {
        let dir = std::env::temp_dir().join(format!("rush-hist-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("history.jsonl");
        let e1 = HistoryEntry {
            url: "https://doc.rust-lang.org/book/".into(),
            title: "The \"Rust\" Book".into(),
            ts: 100,
        };
        let e2 = HistoryEntry {
            url: "https://news.ycombinator.com/".into(),
            title: "Hacker News".into(),
            ts: 200,
        };
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n",
                encode_history_line(&e1),
                encode_history_line(&e2)
            ),
        )
        .unwrap();
        let loaded = load_history(&path);
        assert_eq!(loaded, vec![e1.clone(), e2.clone()]);

        let m_rust = autocomplete_matches(&loaded, "rust", 5);
        assert_eq!(m_rust.len(), 1);
        assert_eq!(m_rust[0].url, "https://doc.rust-lang.org/book/");

        let m_news = autocomplete_matches(&loaded, "hacker", 5);
        assert_eq!(m_news.len(), 1);
        assert_eq!(m_news[0].url, "https://news.ycombinator.com/");

        assert!(autocomplete_matches(&loaded, "", 5).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closed_tabs_stack_is_bounded_and_lifo() {
        let mut stack = VecDeque::new();
        for i in 0..(MAX_CLOSED_TABS + 4) {
            push_closed_tab(
                &mut stack,
                ClosedTab {
                    url: format!("https://example.com/{i}"),
                    title: format!("Tab {i}"),
                },
            );
        }
        assert_eq!(stack.len(), MAX_CLOSED_TABS);
        assert_eq!(
            stack.pop_back().unwrap().url,
            format!("https://example.com/{}", MAX_CLOSED_TABS + 3)
        );
        assert_eq!(stack.front().unwrap().url, "https://example.com/4");
    }

    #[test]
    fn ctrl_1_to_9_tab_index_mapping() {
        assert_eq!(tab_index_for_shortcut(1, 0), None);
        assert_eq!(tab_index_for_shortcut(1, 4), Some(0));
        assert_eq!(tab_index_for_shortcut(3, 4), Some(2));
        assert_eq!(tab_index_for_shortcut(5, 4), None);
        assert_eq!(tab_index_for_shortcut(9, 4), Some(3));
        assert_eq!(tab_index_for_shortcut(9, 12), Some(11));
        assert_eq!(tab_index_for_shortcut(0, 4), None);
    }

    #[test]
    fn download_filename_deduplication() {
        let dir = std::env::temp_dir().join(format!("rush-dl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let p0 = unique_download_path(&dir, "report.pdf");
        assert_eq!(p0.file_name().unwrap(), "report.pdf");
        std::fs::write(&p0, b"a").unwrap();

        let p1 = unique_download_path(&dir, "report.pdf");
        assert_eq!(p1.file_name().unwrap(), "report (1).pdf");
        std::fs::write(&p1, b"b").unwrap();

        let p2 = unique_download_path(&dir, "report.pdf");
        assert_eq!(p2.file_name().unwrap(), "report (2).pdf");

        let no_ext = unique_download_path(&dir, "README");
        assert_eq!(no_ext.file_name().unwrap(), "README");
        std::fs::write(&no_ext, b"c").unwrap();
        let no_ext_1 = unique_download_path(&dir, "README");
        assert_eq!(no_ext_1.file_name().unwrap(), "README (1)");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
