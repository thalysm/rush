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
use std::num::NonZeroU32;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_core::{display_host, TabId, Tabs};
use rush_engine::ResourceLoader;
use rush_gfx::{Color, FontSpec, Image, Radii, Rect, TextMeasurer};
use rush_ipc::{
    Button, Cursor, Disposition, InputEvent, Mods, PageStats, ToBrowser, ToRenderer, Viewport,
};
use rush_paint::Canvas;
use rush_text::Fonts;
use winit::event::{
    ElementState, KeyEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent,
};
use winit::event_loop::EventLoopProxy;
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Window};

mod autoscroll;
mod badges;
mod device;
mod devtools;
mod dialogs;
mod dropin;
mod fill;
mod finder;
mod frames;
mod ime;
mod login;
mod panels;
mod picker;
mod reading;
mod rescue;
mod saves;
mod script;
mod sheet;
mod shot;
mod sidebar;
mod urlbar;
mod windows;

pub use windows::Browser;
use windows::{Ctx, Shared};
mod topbar;

use crate::host::{self, Host, HostEvent, Isolation};
use crate::hud::{self, Target};
use crate::icons::{self, Icon};
use crate::internal::{AppLoader, HOME};
use crate::raster;
use crate::ui::{self, Geom, Painter};

#[path = "app_settings.rs"]
mod app_settings;

#[path = "app_print.rs"]
mod app_print;

mod hud_glue;

pub enum UserEvent {
    /// Documento de uma navegação buscado pelo navegador.
    Fetched {
        tab: TabId,
        seq: u64,
        url: String,
        result: Result<host::NavFetch, String>,
    },
    /// Uma navegação parou num pedido de login HTTP.
    Login {
        tab: TabId,
        seq: u64,
        wanted: crate::login::Wanted,
    },
    /// Aviso do histórico, favoritos, downloads ou permissões.
    Notice(crate::notify::Notice),
    /// Mensagem (ou fim) de um renderer.
    Host { id: u64, ev: HostEvent },
    /// Resultado do seletor nativo de arquivos para `<input type="file">`.
    FilePicked {
        tab: TabId,
        /// Processo do quadro que pediu (`None`: o da página).
        host: Option<u64>,
        id: u32,
        files: Vec<rush_ipc::PickedFile>,
    },
    /// Resposta atrasada (diálogo do sistema) para uma página interna.
    PrivilegedReply { tab: TabId, text: String },
    /// Clique numa notificação: traz a aba do host (renderer) para a frente.
    FocusHost(u64),
    /// Resultado de uma thread da captura de tela.
    Shot(winit::window::WindowId, shot::ShotDone),
    /// Outro processo do Rush (ou a barra de tarefas) pediu algo a este.
    Remote(crate::launch::Launch, crate::launch::Ack),
    /// Arrastaram algo de outro programa sobre a janela.
    Dropped(winit::window::WindowId, rush_sys::DropEvent),
    /// Uma linha de `RUSH_UI_SCRIPT` (depuração, `script.rs`).
    Script(String),
    /// Impressão: impressoras, "Salvar como" e o trabalho na impressora.
    Print(app_print::PrintEvent),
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

/// Corpo de um formulário, e o endereço e a origem de quem o enviou.
type Form = (rush_ipc::PostBody, (String, Option<String>));

/// HWND da janela (controles de mídia do sistema).
fn window_hwnd(w: &Window) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

const MAX_CLOSED_TABS: usize = 16;
const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 2.5;
const ZOOM_STEP: f32 = 0.1;

fn rasterize_logo(size: u32) -> Option<Image> {
    let doc = rush_html::parse(crate::internal::logo_source(size));
    let root = doc.find_element("svg")?;
    let img = rush_svg::rasterize(&doc, root, size, size, Color::BLACK);
    (!img.px.is_empty()).then_some(img)
}

/// O logo em RGBA (alfa não multiplicado), num quadrado de `size`.
fn logo_rgba(size: u32) -> Option<Vec<u8>> {
    let img = rasterize_logo(size)?;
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
    Some(rgba)
}

fn window_icon() -> Option<winit::window::Icon> {
    winit::window::Icon::from_rgba(logo_rgba(64)?, 64, 64).ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClosedTab {
    url: String,
    title: String,
}

#[derive(Clone, Debug)]
struct ContextMenuState {
    x: f32,
    y: f32,
    /// Ponto do clique na página (px CSS), para "Inspecionar".
    page: (f32, f32),
    link: Option<String>,
    hover: Option<usize>,
}

/// Aba do lado do navegador: o processo da página e o que a janela mostra
/// dela.
pub struct TabContent {
    host: Option<Host>,
    /// Processo já criado para a navegação em curso (o número dela), que
    /// deve ir para outro site.
    next: Option<(u64, Host)>,
    /// O renderer está com a superfície (aba visível).
    shown: bool,
    /// Altura do documento (px CSS), do último quadro.
    page_h: f32,
    stats: PageStats,
    /// O processo da página caiu ou travou: motivo.
    crashed: Option<String>,
    /// O processo não responde (o cartão pergunta o que fazer).
    hung: bool,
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
    /// Como a página que abriu chama esta aba (`window.open`; 0: não chama).
    child_no: u32,
    /// Vídeos compostos pela janela (ver [`ShownVideo`]).
    videos: Vec<ShownVideo>,
    /// Os `<iframe>` da página, cada um no processo dele.
    frames: crate::frames::Frames,
    /// Ferramentas de desenvolvedor abertas nesta aba.
    devtools: Option<Box<devtools::Pane>>,
    /// A página é um artigo: o ícone do modo leitura aparece.
    article: bool,
    /// Perguntas abertas sobre a página (`alert`, "sair sem salvar?").
    dialogs: dialogs::Dialogs,
}

impl TabContent {
    /// Aba ainda sem processo.
    fn fresh(last_active: u64, zoom: f32) -> TabContent {
        TabContent {
            host: None,
            next: None,
            shown: false,
            page_h: 0.0,
            stats: PageStats::default(),
            crashed: None,
            hung: false,
            discarded: false,
            last_active,
            zoom,
            favicon: None,
            opener: None,
            child_no: 0,
            videos: Vec::new(),
            frames: Default::default(),
            devtools: None,
            article: false,
            dialogs: Default::default(),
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
    /// Ícone da página no campo de endereço (ver `badges`).
    Badge(badges::Badge),
    Url,
    Tab(usize),
    TabClose(usize),
    NewTab,
    Page,
    CrashReload,
    Home,
    Settings,
    Downloads,
    /// Barra lateral e painéis do dia a dia (ver `sidebar`).
    Extra(sidebar::XHit),
    /// Faixa flutuante do topo (ver `topbar`).
    Top(topbar::TopHit),
}

struct Win {
    /// Antes da janela: o registro sai enquanto ela existe.
    drops: Option<rush_sys::DropTarget>,
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    _context: softbuffer::Context<Rc<Window>>,
}

pub struct App {
    proxy: EventLoopProxy<UserEvent>,
    sink: host::Sink,
    /// O que as janelas dividem (fontes, plataforma, abas fechadas, pedidos).
    shared: Rc<Shared>,
    /// Janela em tela cheia (página ou `F11`).
    fullscreen: Option<FullscreenMode>,
    loader: Arc<AppLoader>,
    iso: Isolation,
    js: bool,
    fonts: Rc<Fonts>,
    win: Option<Win>,
    tabs: Tabs<TabContent>,
    /// Janela de `window.open` com tamanho: nasce compacta, fecha com a
    /// última aba e fica fora da sessão.
    popup: bool,
    /// Ordem de abertura (1, 2…): só para depuração.
    number: u32,
    shot_at: std::cell::Cell<Option<Instant>>,
    /// Tamanho e posição fora de "maximizada" (para a sessão).
    bounds: Option<crate::session::Bounds>,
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
    /// HUD animada: ícones, abas e modo compacto (custo zero quando parada).
    ui_anim: hud::Hud,
    omni: urlbar::Omni,
    ime: ime::ImeState,
    /// Último nome de site em `xn--` conferido (`urlbar.rs`).
    /// A janela do sistema (vale também durante o desenho, com `win` fora).
    id: Option<winit::window::WindowId>,
    host_name_cache: std::cell::RefCell<Option<(String, crate::omnibox::HostName)>>,
    autoscroll: Option<autoscroll::AutoScroll>,
    /// Ponteiro de um arrasto de fora sobre a janela.
    drop_at: Option<(f32, f32)>,
    /// Barra de busca na página (`Ctrl+F`).
    find_open: bool,
    find_query: String,
    find_cursor: usize,
    find_current: u32,
    find_total: u32,
    /// Menu de contexto flutuante (botão direito na página).
    ctx_menu: Option<ContextMenuState>,
    ctx_seq: u32,
    /// Favoritos, downloads, permissões, espaços e painéis.
    x: panels::Extras,
    /// Captura de tela aberta sobre a página.
    shot: Option<Box<shot::Shot>>,
    compact: bool,
    peek: bool,
    /// Faixa flutuante do topo (botões da janela e endereço).
    top: topbar::TopState,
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
    /// `RUSH_VIDEO_STATS`: chegada do último quadro de vídeo.
    vstat_video_at: Option<Instant>,
    /// Vídeos protegidos (DRM) por cima da janela, via DirectComposition.
    #[cfg(windows)]
    protected: crate::overlay::ProtectedOverlays,
    /// Pré-visualização de impressão (`about:print`) aberta sobre uma aba.
    print: Option<app_print::Preview>,
}

static VS_WIN_GAP_MS: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_WIN_DRAW_US: crate::vstats::Stat = crate::vstats::Stat::new();
static VS_WIN_LAST: Mutex<Option<Instant>> = Mutex::new(None);

impl App {
    /// Janela nova, ainda sem a janela do sistema ([`App::open_window`]).
    fn new(ctx: &Ctx) -> Self {
        let cfg = app_settings::Prefs::load(&ctx.shared.fonts);
        Self {
            cfg,
            proxy: ctx.proxy.clone(),
            sink: ctx.sink.clone(),
            shared: ctx.shared.clone(),
            fullscreen: None,
            loader: ctx.loader.clone(),
            js: crate::js::enabled(ctx.iso.isolated()),
            iso: ctx.iso,
            fonts: ctx.shared.fonts.clone(),
            win: None,
            tabs: Tabs::new(),
            popup: false,
            number: ctx.shared.next_number(),
            shot_at: std::cell::Cell::new(None),
            bounds: None,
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
            ui_anim: hud::Hud::new(),
            omni: urlbar::Omni::default(),
            ime: ime::ImeState::default(),
            id: None,
            host_name_cache: std::cell::RefCell::new(None),
            autoscroll: None,
            drop_at: None,
            find_open: false,
            find_query: String::new(),
            find_cursor: 0,
            find_current: 0,
            find_total: 0,
            ctx_menu: None,
            ctx_seq: 0,
            x: panels::Extras::new(),
            shot: None,
            compact: false,
            peek: false,
            top: topbar::TopState::default(),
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
            vstat_video_at: None,
            #[cfg(windows)]
            protected: crate::overlay::ProtectedOverlays::new(),
            print: None,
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
            self.peeking() && self.fullscreen.is_none(),
            &self.cfg.metrics,
        );
        self.layout_tabs(&mut g);
        if self.fullscreen.is_some() {
            g.panel = None;
            g.card = Rect::new(0.0, 0.0, w.max(1.0), h.max(1.0));
            g.m.card_radius = 0.0;
        }
        self.devtools_split(&mut g);
        g.stage = g.card;
        if g.devtools.is_some() {
            self.device_place(&mut g);
        }
        g
    }

    /// A barra lateral flutuante está à mostra: pelo mouse na borda ou
    /// porque o campo de endereço (que mora nela) está em uso.
    fn peeking(&self) -> bool {
        self.compact && (self.peek || self.url_focus)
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
                let t = self.tabs.active();
                let app = crate::profile::app_name();
                // Um pop-up não tem barra de endereço: o site vai no título.
                let host = display_host(t.url());
                w.window.set_title(&if self.popup && !host.is_empty() {
                    format!("{host} — {} — {app}", t.title)
                } else {
                    format!("{} — {app}", t.title)
                });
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
        if let Some((_, _, fit)) = self.device_view() {
            return fit;
        }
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
        // A tela imitada tem o próprio ajuste.
        if self.tabs.is_empty() || self.device_view().is_some() {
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
        let (w, h) = match self.device_view() {
            Some((w, h, _)) => (w, h),
            None => (card.w / zoom, card.h / zoom),
        };
        (
            Viewport {
                width: w.max(1.0),
                height: h.max(1.0),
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
                c.last_active = self.shared.tick();
            }
            let Some(h) = c.host.as_mut() else { continue };
            let want = i == active && !hidden;
            c.frames.set_scale(view.scale);
            c.frames.set_visible(want);
            if want && !c.shown {
                h.show(view, size);
                c.shown = true;
            } else if want {
                h.resize(view, size);
            } else if c.shown {
                h.hide();
                self.shared.platform_ui.borrow_mut().host_hidden(h.id);
                c.shown = false;
            }
        }
        self.sync_print();
        self.devtools_sync();
    }

    /// Pede para conferir o teto de abas vivas e de memória (feito uma vez
    /// por volta do laço, somando todas as janelas: `windows.rs`).
    fn enforce_tab_budget(&self) {
        self.shared.budget_dirty.set(true);
    }

    fn spawn_host(&self) -> Result<Host, String> {
        let h = Host::spawn(self.iso, self.loader.clone(), self.sink.clone(), self.js)
            .map_err(|e| format!("não foi possível criar o processo da página: {e}"))?;
        h.ask_when_hung();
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
        // Uma pergunta sobre a página espera resposta: só passa o que solta
        // um botão ou uma tecla.
        if self.sheet_shown()
            && !matches!(
                event,
                InputEvent::MouseUp { .. } | InputEvent::KeyUp { .. } | InputEvent::MouseLeave
            )
        {
            return;
        }
        // Pré-visualização de impressão aberta: a entrada é dela.
        let Some(event) = self.route_print_input(event) else {
            return;
        };
        if matches!(
            event,
            InputEvent::MouseDown { .. } | InputEvent::Key { .. } | InputEvent::KeyDown { .. }
        ) {
            self.note_page_gesture();
        }
        self.input_seq += 1;
        let seq = self.input_seq;
        // Com quadros, o teclado pode ser de um deles.
        let sent = self.tabs.active_mut().content.as_mut().is_some_and(|c| {
            let event = c.frames.route(seq, event);
            let input = event.map(|event| ToRenderer::Input { seq, event });
            c.host.as_ref().zip(input).is_some_and(|(h, m)| h.send(&m))
        });
        if sent && measure {
            self.inputs.push_back((seq, Instant::now()));
            if self.inputs.len() > 64 {
                self.inputs.pop_front();
            }
        }
    }

    // --------------------------------------------------------- navigation

    fn navigate_tab(&mut self, id: TabId, url: String, push: bool) {
        self.navigate_with(id, url, push, None);
    }

    /// Formulário enviado por `POST` pela página (o tipo do corpo e a
    /// origem já foram conferidos no `Host`).
    fn on_form(
        &mut self,
        id: TabId,
        url: String,
        post: rush_ipc::PostBody,
        from: (String, Option<String>),
    ) {
        let l = url.to_ascii_lowercase();
        if l.starts_with("http://") || l.starts_with("https://") {
            self.navigate_with(id, url, true, Some((post, from)));
        }
    }

    /// `post`: corpo de um formulário, com o endereço e a origem de quem o
    /// enviou.
    fn navigate_with(&mut self, id: TabId, url: String, push: bool, post: Option<Form>) {
        let leave = dialogs::Leave::Go {
            url: url.clone(),
            push,
            replace: false,
            post: post.clone(),
        };
        if self.hold_leave(id, leave) {
            return;
        }
        crate::navlog::mark(|| format!("navegador: pedida {url}"));
        if self.is_active(id) {
            self.close_shot();
        }
        let url = if push { self.clean_url(id, url) } else { url };
        let missing = self
            .tabs
            .get_mut(id)
            .is_some_and(|t| needs_host(t.content.as_ref()));
        // Processo novo já em paralelo com a busca do documento.
        let fresh = missing.then(|| self.spawn_host());
        let clock = self.shared.tick();
        let zoom = self.cfg.default_zoom();
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        // Menos no `location.replace`, em que a entrada já é da outra.
        if push || tab.history.leaving() || tab.history.shown_url() == url {
            tab.history.save_scroll(tab.scroll_y);
        }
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
        c.next = None;
        c.last_active = clock;
        c.favicon = None;
        c.article = false;
        match fresh {
            Some(Ok(h)) => {
                devtools::greet(&h, c.devtools.as_deref());
                c.host = Some(h);
                c.shown = false;
                c.crashed = None;
                c.hung = false;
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
        self.expect(id, seq, &url);
        let _ = std::thread::Builder::new()
            .name("rush-nav".into())
            .spawn(move || {
                let result = crate::login::fetch_page(&loader, &url, post, |wanted| {
                    let _ = proxy.send_event(UserEvent::Login {
                        tab: id,
                        seq,
                        wanted,
                    });
                });
                let _ = proxy.send_event(UserEvent::Fetched {
                    tab: id,
                    seq,
                    url,
                    result,
                });
            });
        self.sync_tab_audio(id);
        self.sync_visibility();
        self.enforce_tab_budget();
        self.sync_url_text();
        self.redraw();
    }

    /// Avisa o processo que vai mostrar `url` que o documento está a
    /// caminho. Para outro site é um processo novo, que já nasce agora.
    fn expect(&mut self, id: TabId, seq: u64, url: &str) {
        if !url.starts_with("http") {
            return;
        }
        let site = host::site_of(url);
        let msg = ToRenderer::Expect {
            nav: seq,
            url: url.to_string(),
        };
        let content = self.tabs.get(id).and_then(|t| t.content.as_ref());
        let Some(h) = content.and_then(|c| c.host.as_ref()) else {
            return;
        };
        if h.alive() && (h.site.is_empty() || h.site == site) {
            h.send(&msg);
            return;
        }
        let Ok(h) = self.spawn_host() else { return };
        h.send(&msg);
        if let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) {
            c.next = Some((seq, h));
        }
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
        crate::navlog::mark(|| format!("navegador: documento chegou {url}"));
        let mut headers = Vec::new();
        let result = match result {
            Ok(nav) => {
                headers = nav.headers;
                if let Some(att_name) = nav.attachment {
                    if let Some(tab) = self.tabs.get_mut(id) {
                        if tab.nav_seq == seq {
                            tab.loading = false;
                            if let Some(c) = tab.content.as_mut() {
                                c.next = None;
                            }
                            tab.history.cancel();
                        }
                    }
                    // O download já segue no gerenciador, pela mesma conexão.
                    let _ = att_name;
                    self.request_frame();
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
        if self.tabs.get(id).is_some_and(|t| t.nav_seq == seq) {
            self.note_fetch_result(id, &url, &result);
        }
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
        if tab.history.leaving() {
            // Pode ter rolado enquanto a outra não chegava.
            tab.history.save_scroll(tab.scroll_y);
        }
        let (before, after) = tab.history.around();
        let entry = ToRenderer::Entry {
            before: before as u32,
            after: after as u32,
            scroll: tab.history.entry().scroll,
        };
        let swap = tab
            .content
            .as_ref()
            .and_then(|c| c.host.as_ref())
            .map_or(true, |h| {
                !h.alive() || (!h.site.is_empty() && h.site != site)
            });
        if swap {
            self.devtools_before_swap(id);
        }
        let next = self
            .tabs
            .get_mut(id)
            .and_then(|t| t.content.as_mut()?.next.take())
            .filter(|(nav, h)| *nav == seq && h.alive());
        let fresh = swap.then(|| next.map_or_else(|| self.spawn_host(), |(_, h)| Ok(h)));
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        let Some(c) = tab.content.as_mut() else {
            return;
        };
        match fresh {
            // Outro site: processo novo (o antigo morre com o `Host`).
            Some(Ok(h)) => {
                devtools::greet(&h, c.devtools.as_deref());
                c.host = Some(h);
                c.shown = false;
                c.hung = false;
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
        // Para a aba "Rede" das ferramentas de desenvolvedor.
        let doc = result
            .as_ref()
            .map(|r| (r.status, r.content_type.clone(), r.body.len()))
            .ok();
        self.reset_frames(id, result.as_ref().map_or(&url, |r| &r.url), &headers);
        let doc_err = result.as_ref().err().cloned();
        let doc_url = result
            .as_ref()
            .map_or_else(|_| url.clone(), |r| r.url.clone());
        if let Some(h) = self
            .tabs
            .get_mut(id)
            .and_then(|t| t.content.as_mut())
            .and_then(|c| c.host.as_mut())
        {
            h.send(&entry);
            h.protect(rush_net::csp::Policy::from_headers(&headers), String::new());
            h.commit(seq, &url, result);
        }
        self.devtools_document(id, &doc_url, doc, doc_err.as_deref(), 0.0);
        if !swap {
            self.sync_visibility();
        }
        self.sync_tab_audio(id);
        self.enforce_tab_budget();
        if self.is_active(id) {
            self.sync_url_text();
        }
        self.dialogs_new_page(id);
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
        let src = self.tabs.iter().nth(index).map(|t| t.id);
        if src.is_some_and(|id| self.hold_leave(id, dialogs::Leave::Close)) {
            return;
        }
        if src.is_some() && self.print.as_ref().map(|p| p.src) == src {
            self.close_print();
        }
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
            self.shared.remember_closed(windows::Closed::Tab(closed));
        }
        self.cfg.mark_session();
        self.x.popups.remove(&id);
        self.forget_saves(id);
        self.x.cert_errors.remove(&id);
        self.fill_forget_tab(id);
        if let Some(hid) = self.host_of_tab(id).map(|h| h.id) {
            crate::permissions::lock().dismiss_host(hid, None);
        }
        if self.tabs.len() == 1 && (self.popup || self.shared.list.borrow().len() > 1) {
            // Um pop-up vai embora com a aba dele; uma janela, se há outras.
            self.request_close_window();
            return;
        }
        self.shared
            .tab_gone(self.tabs.get(id).and_then(|t| t.content.as_ref()));
        if self.tabs.visible_indices() == [index] {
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
        let last = self.shared.closed.borrow_mut().pop_back();
        match last {
            Some(windows::Closed::Tab(closed)) => {
                self.new_tab(&closed.url, false);
                self.blur_url();
            }
            Some(windows::Closed::Window(w)) => {
                self.shared.ask(windows::Request::Reopen(w));
            }
            None => {}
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
        self.close_shot();
        self.close_fill_menu();
        self.close_picker();
        // Os pixels guardados eram da aba anterior.
        self.page_valid = false;
        self.hover_link = None;
        self.url_focus = false;
        self.omni.clear();
        self.ime = ime::ImeState::default();
        self.autoscroll = None;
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
        if !self.tabs.is_empty() {
            self.traverse(self.tabs.active().id, -1);
        }
    }

    fn forward(&mut self) {
        if !self.tabs.is_empty() {
            self.traverse(self.tabs.active().id, 1);
        }
    }

    /// Anda no histórico da aba: dentro do documento aberto, se a entrada é
    /// dele, ou carregando a página dela.
    fn traverse(&mut self, id: TabId, delta: i32) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        let y = tab.scroll_y;
        let alive = tab
            .content
            .as_ref()
            .is_some_and(|c| c.crashed.is_none() && c.host.as_ref().is_some_and(|h| h.alive()));
        if alive {
            tab.history.save_scroll(y);
            if let Some(steps) = tab.history.go_within(delta) {
                let msg = ToRenderer::HistoryGo {
                    delta: steps,
                    url: tab.url().to_string(),
                    scroll: tab.history.entry().scroll,
                };
                let loading = tab.loading;
                if let Some(h) = self.host_of_tab(id).filter(|_| steps != 0) {
                    h.send(&msg);
                }
                if loading {
                    self.stop_tab(id);
                }
                self.cfg.mark_session();
                if self.is_active(id) {
                    self.sync_url_text();
                }
                self.redraw();
                return;
            }
        }
        if self.hold_leave(id, dialogs::Leave::Traverse(delta)) {
            return;
        }
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if tab.history.go(delta) {
            let url = tab.url().to_string();
            self.navigate_tab(id, url, false);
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
        // A página que ficou volta a ser a do endereço.
        tab.history.cancel();
        let id = tab.id;
        self.stop_tab(id);
        self.sync_url_text();
    }

    fn stop_tab(&mut self, id: TabId) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        tab.nav_seq += 1;
        tab.loading = false;
        if let Some(c) = tab.content.as_mut() {
            c.next = None;
        }
        if let Some(h) = tab.content.as_ref().and_then(|c| c.host.as_ref()) {
            h.send(&ToRenderer::Stop);
        }
        self.redraw();
    }

    // ------------------------------------------------- mensagens das páginas

    /// A página trocou o próprio endereço sem navegar; `push`: numa entrada
    /// nova do histórico.
    fn on_page_url(&mut self, id: TabId, u: String, push: bool) {
        self.frames_root_url(id, &u);
        if let Some(h) = self.host_of_tab(id) {
            crate::platform::set_url(h.id, &u);
        }
        if let Some(tab) = self.tabs.get_mut(id) {
            if rush_engine::same_origin(&u, tab.history.shown_url()) {
                if push {
                    tab.history.save_scroll(tab.scroll_y);
                    tab.history.push_state(&u);
                } else {
                    tab.history.replace_shown(&u);
                }
            }
        }
        self.cfg.mark_session();
        if self.is_active(id) {
            self.sync_url_text();
            self.redraw();
        }
    }

    fn on_host(&mut self, hid: u64, ev: HostEvent) {
        // Processo de um painel das ferramentas de desenvolvedor.
        let Some(ev) = self.devtools_on_host(hid, ev) else {
            return;
        };
        let mut ev = Some(ev);
        if self.on_print_host(hid, &mut ev) {
            return;
        }
        let Some(ev) = ev else { return };
        let Some(id) = self.tab_of_host(hid) else {
            return; // processo de uma navegação já trocada
        };
        let active = self.is_active(id);
        match ev {
            HostEvent::Gone(reason) => {
                eprintln!("rush: {reason}");
                if active {
                    self.close_shot();
                }
                self.record_page_crash(id, &reason);
                self.reset_frames(id, "", &[]);
                #[cfg(windows)]
                crate::overlay::unregister_host(hid);
                self.shared.platform_ui.borrow_mut().host_gone(hid);
                if self.fullscreen == Some(FullscreenMode::Page(hid)) {
                    self.set_fullscreen(None);
                }
                if let Some(tab) = self.tabs.get_mut(id) {
                    tab.loading = false;
                    if let Some(c) = tab.content.as_mut() {
                        c.host = None;
                        c.shown = false;
                        c.hung = false;
                        c.crashed = Some(reason);
                    }
                }
                self.dialogs_gone(id);
                if active {
                    self.page_valid = false;
                    self.hover_link = None;
                    self.redraw();
                }
            }
            HostEvent::Msg(m) => self.on_message(id, active, m),
            HostEvent::Form { url, post, from } => self.on_form(id, url, post, from),
            HostEvent::Fill { origin, event } => self.on_fill(id, hid, origin, event),
            HostEvent::Audio => self.on_frame_audio(id),
            HostEvent::Frame(from, ev) => self.on_frame_event(id, active, from, *ev),
            HostEvent::FrameDoc(d) => self.on_frame_doc(id, active, *d),
            HostEvent::Hung(on) => self.on_hung(id, on),
            HostEvent::Login(w) => self.on_login(id, None, *w),
            HostEvent::VideoFrame { media, image } => {
                if self.shot_hold_frame(hid, media, &image) {
                    return;
                }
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
                            overlay_gen =
                                OVERLAY_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
                    crate::navlog::mark(|| "navegador: primeiro quadro do processo novo".into());
                    self.full = true;
                }
                self.request_frame();
                self.shot_after_frame();
            }
            ToBrowser::Shot(ev) => self.on_shot_event(id, ev),
            ToBrowser::Committed { nav, url, title } => {
                crate::navlog::mark(|| format!("navegador: trocada {url}"));
                // Outro documento na aba: a pré-visualização perde o sentido.
                if self.print.as_ref().is_some_and(|p| p.src == id) {
                    self.close_print();
                }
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
                    tab.history.commit(nav);
                    tab.scroll_y = 0.0;
                    tab.title = tab_title(&title, tab.url());
                    tab.title.clone()
                };
                if let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) {
                    c.frames.root_committed();
                }
                self.record_history(&url, &resolved_title);
                self.on_committed_extra(id, &url);
                self.cfg.mark_session();
                if active {
                    // Era de um link da página que saiu.
                    self.hover_link = None;
                    self.update_title();
                    self.sync_url_text();
                    if self.find_open && !self.find_query.is_empty() {
                        self.send_find(true, false);
                    }
                }
                self.redraw();
            }
            ToBrowser::Loaded { .. } => {
                // Depuração: `RUSH_PRINT_PREVIEW=1` abre a pré-visualização
                // de impressão quando a primeira página termina de carregar.
                static ONCE: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(false);
                if active
                    && std::env::var_os("RUSH_PRINT_PREVIEW").is_some()
                    && !ONCE.swap(true, std::sync::atomic::Ordering::Relaxed)
                {
                    self.open_print();
                }
            }
            ToBrowser::Title(t) => {
                let info = if let Some(tab) = self.tabs.get_mut(id) {
                    tab.title = tab_title(&t, tab.history.shown_url());
                    Some((tab.history.shown_url().to_string(), tab.title.clone()))
                } else {
                    None
                };
                if let Some((u, title)) = info {
                    self.record_history(&u, &title);
                }
                self.update_title();
                self.redraw();
            }
            ToBrowser::Frames(m) => self.on_frames(id, active, m),
            ToBrowser::Url(u) => self.on_page_url(id, u, false),
            ToBrowser::HistoryPush(u) => self.on_page_url(id, u, true),
            ToBrowser::HistoryGo(delta) => self.traverse(id, delta),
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
            ToBrowser::Open { url, disposition } => self.on_open(id, url, disposition),
            ToBrowser::ComposeArea { x, y, w, h } => {
                if active {
                    self.on_compose_area(x, y, w, h);
                }
            }
            ToBrowser::Picker(ask) => {
                if let Some(hid) = self.host_of_tab(id).map(|h| h.id) {
                    self.open_picker(id, hid, ask);
                }
            }
            ToBrowser::OpenWindow {
                id: child,
                url,
                features,
                gesture,
            } => self.on_open_window(id, child, url, features, gesture),
            ToBrowser::WindowOp { id: child, op } => self.shared.ask(windows::Request::WindowOp {
                from: id,
                child,
                op,
            }),
            ToBrowser::Reload => self.reload_tab(id),
            // Conferidos no `Host`, que os entrega com a origem da trava.
            ToBrowser::Fill(_) | ToBrowser::NavigatePost { .. } => {}
            ToBrowser::Stats(s) => {
                if let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) {
                    c.stats = s;
                }
            }
            ToBrowser::Copy(text) => {
                rush_sys::clipboard_set(&text);
            }
            ToBrowser::Devtools(text) => self.devtools_from_agent(id, &text),
            ToBrowser::Reader(text) => self.on_reader(id, &text),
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
                    self.ctx_menu = Some(ContextMenuState {
                        x: sx,
                        y: g.card.y + y * zoom,
                        page: (x, y),
                        link,
                        hover: None,
                    });
                    // Perto do fim da janela, sobe até caber.
                    let h = self.context_menu_rect().map_or(0.0, |r| r.h);
                    if let Some(m) = self.ctx_menu.as_mut() {
                        m.y = m.y.clamp(8.0, (lh - h - 8.0).max(8.0));
                    }
                    self.redraw();
                }
            }
            ToBrowser::Favicon {
                width,
                height,
                rgba,
            } => {
                let side = (16.0 * self.scale).round().max(16.0) as u32;
                if let Some(t) = self.tabs.get_mut(id) {
                    let img = Image::from_rgba8(width, height, &rgba);
                    let web = t.url().starts_with("http");
                    let host = display_host(t.url()).to_string();
                    if let Some(c) = t.content.as_mut() {
                        if web {
                            crate::favicons::put(&host, &img);
                        }
                        c.favicon = Some(img.downscale(side, side));
                        self.redraw();
                    }
                }
            }
            ToBrowser::SavePdf { filename, data } => self.save_open_pdf(id, &filename, data),
            ToBrowser::Download { url, filename } => {
                self.start_download_from_page(id, url, filename);
            }
            ToBrowser::Save(c) => {
                if let Some(hid) = self.host_of_tab(id).map(|h| h.id) {
                    self.on_page_save(id, hid, c);
                }
            }
            ToBrowser::PickFile {
                id: pick_id,
                accept,
                multiple,
            } => self.pick_files(id, None, pick_id, accept, multiple),
            ToBrowser::PostMessage {
                target_origin,
                data,
                source_url,
                to_opener,
            } => {
                // Quem abriu e quem foi aberto podem estar em janelas
                // diferentes: a entrega é em `windows.rs`.
                self.shared.ask(windows::Request::PostMessage {
                    from: id,
                    opener: self
                        .tabs
                        .get(id)
                        .and_then(|t| t.content.as_ref())
                        .and_then(|c| c.opener),
                    target_origin,
                    data,
                    source_url,
                    to_opener,
                });
            }
            ToBrowser::Dialog(a) => {
                if let Some(hid) = self.host_of_tab(id).map(|h| h.id) {
                    self.on_dialog(id, hid, a);
                }
            }
            ToBrowser::BeforeUnloadDone { id: ask, block } => {
                if let Some(hid) = self.host_of_tab(id).map(|h| h.id) {
                    self.on_unload_done(id, hid, ask, block);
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
            | ToBrowser::UnloadGuard { .. }
            | ToBrowser::Panic(_)
            | ToBrowser::Captured { .. }
            | ToBrowser::MediaCommand { .. }
            | ToBrowser::Cdm(_) => {}
            ToBrowser::Privileged(text) => self.on_privileged(id, text),
            ToBrowser::Printed { id: rid, result } => self.on_printed(id, rid, result),
            ToBrowser::Fullscreen(on) => {
                let hid = self.host_of_tab(id).map(|h| h.id);
                // Tela cheia bloqueada para o site (painel do cadeado).
                let allowed = !on || self.fullscreen_allowed(id);
                if let (true, true, Some(hid)) = (active, allowed, hid) {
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
                // `window.print()` (com gesto, conferido no renderer): a
                // mesma pré-visualização do Ctrl+P.
                if method == "page.print" {
                    if let Some(h) = self.host_of_tab(id) {
                        h.send(&ToRenderer::PlatformReply {
                            id: rid,
                            result: Ok(rush_ipc::PVal::Null),
                        });
                    }
                    if active {
                        self.open_print();
                    }
                    return;
                }
                let hwnd = self.win.as_ref().and_then(|w| window_hwnd(&w.window));
                let visible = active && !self.hidden;
                if let Some(h) = self.host_of_tab(id) {
                    let caller = crate::platform_ui::Caller {
                        host: h.id,
                        visible,
                        send: h.sender(),
                    };
                    self.shared
                        .platform_ui
                        .borrow_mut()
                        .call(&caller, hwnd, rid, &method, args);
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
                    self.shared
                        .platform_ui
                        .borrow_mut()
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
        self.end_compose();
        self.update_autocomplete(false);
        self.redraw();
    }

    fn blur_url(&mut self) {
        self.url_focus = false;
        self.url_drag = false;
        self.omni.clear();
        self.end_compose();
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

    fn record_history(&mut self, url: &str, title: &str) {
        if url.is_empty()
            || url.starts_with("about:")
            || url.starts_with(crate::view_source::SCHEME)
        {
            return;
        }
        crate::history::lock().record(url, title);
    }

    fn url_key(&mut self, ev: &KeyEvent) -> bool {
        let ctrl = self.mods.control_key() || self.mods.super_key();
        let shift = self.mods.shift_key();
        // `Some(true)`: entrou texto; `Some(false)`: só saiu.
        let mut changed: Option<bool> = None;
        match &ev.logical_key {
            Key::Named(NamedKey::Enter) => {
                // Alt+Enter abre numa aba nova, como nos outros navegadores.
                self.url_go(self.omni.sel, self.mods.alt_key());
            }
            Key::Named(NamedKey::Escape) => {
                self.blur_url();
                return false;
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.omni_move(true);
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.omni_move(false);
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
                changed = Some(false);
            }
            Key::Named(NamedKey::Delete) => {
                if !self.url_delete_selection() {
                    if let Some(ch) = self.url_text[self.url_cursor..].chars().next() {
                        let end = self.url_cursor + ch.len_utf8();
                        self.url_text.replace_range(self.url_cursor..end, "");
                    }
                }
                changed = Some(false);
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
                    changed = Some(false);
                }
            }
            Key::Character(c) if ctrl && c.eq_ignore_ascii_case("v") => {
                if let Some(clip) = rush_sys::clipboard_get() {
                    let clean: String = clip.chars().filter(|ch| !ch.is_control()).collect();
                    self.url_delete_selection();
                    self.url_text.insert_str(self.url_cursor, &clean);
                    self.url_cursor += clean.len();
                    self.url_anchor = self.url_cursor;
                    changed = Some(true);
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
                changed = Some(true);
            }
        }
        if let Some(typing) = changed {
            self.update_autocomplete(typing);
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
                if let Some(b) = self.badge_at(&g, x, y) {
                    return Hit::Badge(b);
                }
                if let Some(h) = self.side_hit(&g, x, y) {
                    return Hit::Extra(h);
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
                return self.tab_hit(&g, x, y).unwrap_or(Hit::None);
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
            if let Some(icon) = self.shot_cursor() {
                w.window.set_cursor(icon);
                return;
            }
            let icon = match self.hover {
                Hit::Url => CursorIcon::Text,
                Hit::Page => match self.page_cursor {
                    Cursor::Pointer => CursorIcon::Pointer,
                    Cursor::Text => CursorIcon::Text,
                    Cursor::Default => CursorIcon::Default,
                },
                Hit::None | Hit::Top(topbar::TopHit::Drag) => CursorIcon::Default,
                _ => CursorIcon::Pointer,
            };
            w.window.set_cursor(icon);
        }
    }

    fn on_mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        if self.top_mouse_move(x, y) {
            return;
        }
        if self.x_mouse_move(x, y) {
            return;
        }
        if self.shot_mouse_move(x, y) {
            return;
        }
        if self.ctx_menu.is_none() && self.devtools_mouse_move(x, y) {
            return;
        }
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
                let sel = self.omni_row_at(y, ac_r);
                if sel != self.omni.sel {
                    self.omni.sel = sel;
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
        if self.stop_autoscroll() {
            return;
        }
        if button == MouseButton::Left {
            let t = self.hud_target();
            self.ui_anim.press(t, Instant::now());
        }
        if self.top_click(button) {
            return;
        }
        if self.ctx_menu.is_none() && (self.x_click(button) || self.shot_click(button)) {
            return;
        }
        if self.ctx_menu.is_none() && self.devtools_click(button) {
            return;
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
                    if let Some(i) = self.omni_row_at(y, ac_r) {
                        self.url_go(Some(i), self.mods.control_key());
                    }
                    return;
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
            // Entre apertar e soltar o botão num link passam uns 100 ms: a
            // conexão com o outro site já pode ir sendo aberta.
            if let Some(link) = s.hover_link.clone().filter(|l| l.starts_with("https://")) {
                let loader = s.loader.clone();
                let _ = std::thread::Builder::new()
                    .name("rush-preconnect".into())
                    .spawn(move || loader.net.preconnect(&link));
            }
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
                // Num link, o renderer responde com `Open` em segundo plano.
                Hit::Page => {
                    page_click(self, Button::Middle);
                    if self.hover_link.is_none() && !self.print_shown() {
                        self.start_autoscroll();
                    }
                }
                _ => {}
            }
            return;
        }
        if button == MouseButton::Right {
            if hit == Hit::Page && self.print_shown() {
                // Sob o modal de impressão: sem o menu da página.
                page_click(self, Button::Right);
                return;
            }
            if hit == Hit::Page && !self.tabs.is_empty() {
                page_click(self, Button::Right);
                self.ctx_seq = self.ctx_seq.wrapping_add(1);
                let id = self.ctx_seq;
                let px = (x - card.x) / zoom;
                let py = (y - card.y) / zoom;
                if let Some(c) = self.tabs.active_mut().content.as_mut() {
                    // Sobre um quadro, quem sabe do link e da seleção é ele.
                    if let Some((h, x, y)) = c.frames.context_target(px, py) {
                        h.send(&ToRenderer::ContextQuery { id, x, y });
                    } else if let Some(h) = &c.host {
                        h.send(&ToRenderer::ContextQuery { id, x: px, y: py });
                    }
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
            Hit::Badge(b) => self.on_badge(b),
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
            Hit::Downloads => self.toggle_downloads_panel(),
            Hit::Page => {
                page_click(self, Button::Left);
                self.fill_clicked((x - card.x) / zoom, (y - card.y) / zoom);
            }
            // Vazio da barra lateral e respiro em volta do cartão: movem a
            // janela, que não tem barra de título.
            Hit::None if !card.contains(x, y) => self.drag_window(),
            Hit::Extra(_) | Hit::Top(_) | Hit::None => {}
        }
    }

    fn on_mouse_release(&mut self, button: MouseButton) {
        if button == MouseButton::Left {
            self.ui_anim.release_all(Instant::now());
            self.request_frame();
        }
        if button == MouseButton::Left && self.picker_release() {
            return;
        }
        if self.shot_release(button) || self.top_release(button) {
            return;
        }
        if button == MouseButton::Middle {
            self.release_autoscroll();
        }
        if self.devtools_release(button) {
            return;
        }
        let b = match button {
            MouseButton::Left => {
                self.url_drag = false;
                if self.drag_release() {
                    return;
                }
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
        // Só solta na página o que foi apertado nela: escolher um item do
        // menu de contexto não clica no botão que estava embaixo.
        if self.page_mouse_down {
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
        if ev.state == ElementState::Released && self.devtools_key(&ev) {
            return;
        }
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
        if self.stop_autoscroll() || self.x_key(&ev) || self.shot_key(&ev.logical_key) {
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
        // Painel das ferramentas de desenvolvedor em foco: o teclado é dele.
        if self.devtools_key(&ev) {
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
            Key::Named(NamedKey::Escape) if self.print_shown() && !self.url_focus => {
                return self.close_print();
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
                        let vis = self.tabs.visible_indices();
                        if let Some(idx) = tab_index_for_shortcut(digit, vis.len()) {
                            self.tabs.activate(vis[idx]);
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
        self.restore_behind();
        if self.ui_anim.is_sliding() {
            // O cartão está deslizando: a posição muda a cada quadro.
            self.full = true;
        }
        let damage = self.page_damage.take();
        // Painéis por cima do cartão: o quadro da página não pode apagá-los.
        if damage.is_some() && self.overlay_over_card() {
            self.full = true;
        }
        self.prepare_frames();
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
        let Some(path) = PATH.get_or_init(|| std::env::var("RUSH_WINDOW_SHOT").ok()) else {
            return;
        };
        let last = self.shot_at.get();
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        self.shot_at.set(Some(Instant::now()));
        // Da segunda janela em diante: `arquivo-2.png`, `arquivo-3.png`…
        let numbered = match (self.number, path.strip_suffix(".png")) {
            (n, Some(base)) if n > 1 => format!("{base}-{n}.png"),
            _ => path.clone(),
        };
        let (w, h) = self.frame_size;
        let png = crate::headless::encode_png(&self.frame, w, h);
        let _ = std::fs::write(numbered, png);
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
        let shift = self.ui_anim.card_shift(hud::card_edge(&g));
        g.card = g.card.translate(shift, 0.0);
        g.devtools = g.devtools.map(|d| d.translate(shift, 0.0));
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
        if self.page_valid && self.crashed().is_none() && !self.page_covered() {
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
            self.compose_frames(px, clip, phys);
            self.compose_videos(px, clip, phys);
        } else if region.is_some() {
            Canvas::new(px, fw, fh).fill_rect(clip.intersect(&phys), Color::WHITE);
        }
        self.paint_print(px, g.card, clip);
        self.devtools_compose(px, &g, clip, region.is_none());
        let mut canvas = Canvas::new(px, fw, fh);
        canvas.set_clip(clip);
        let mut p = Painter {
            c: &mut canvas,
            s,
            fonts: &self.fonts,
        };
        // Antes dos cantos: o escuro da captura também é aparado.
        self.shot_paint_dim(&mut p, g.card);
        self.paint_card(&mut p, &g, phys, clip, region.is_none());
        let side = self
            .fullscreen
            .is_none()
            .then(|| self.ui_anim.sidebar_geom(&final_g, lw, lh, self.compact))
            .flatten()
            .map(|(mut sg, floating)| {
                self.layout_tabs(&mut sg);
                (sg, floating)
            });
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
            self.shot_paint(&mut p, g.card);
            self.paint_overlays(&mut p, &g);
            self.paint_autoscroll(&mut p);
            self.paint_drop_hint(&mut p);
            self.paint_top_bar(&mut p, Instant::now());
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
        } else if let (Some(tab), Some(c), true) =
            (tab, content, self.page_valid && !self.page_covered())
        {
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
            self.devtools_paint_paused(p, card);
        } else if tab.is_some_and(|t| t.loading) && !self.page_covered() {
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

        // O andamento, no topo da página: é para lá que a pessoa olha depois
        // de clicar num link, com a barra lateral aberta ou recolhida.
        if tab.is_some_and(|t| t.loading) {
            p.c.set_clip(phys.intersect(&clip));
            let phase = (icons::clock(Instant::now()) * 0.85).fract();
            ui::draw_page_progress(p, card, phase, self.cfg.theme.accent);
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
        if crate::profile::is_private() {
            // Etiqueta entre os botões e o do modo compacto.
            let left = g.home.map_or(g.reload.right(), |h| h.right()) + 6.0;
            let f = m.font(10.5).bold();
            let label = "PRIVADO";
            let w = p.measure(label, f) + 16.0;
            if left + w < g.compact.x - 2.0 {
                let r = Rect::new(left, g.reload.y + g.reload.h / 2.0 - 9.0, w, 18.0);
                p.rrect(r, 9.0, th.accent);
                p.text_in(r, r.x + 8.0, label, f, th.on_accent);
            }
        }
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
            self.paint_url_text(p, url, url.x + pad - shift, f);
            if self.url_sel_range().is_none() {
                let before = before + p.measure(&self.ime.preedit, f);
                let cx = url.x + pad + before - shift;
                p.rect(Rect::new(cx, url.y + 10.0, 1.2, url.h - 20.0), th.accent);
            }
            p.c.reset_clip();
            if self.url_text.is_empty() && self.ime.preedit.is_empty() {
                p.text_in(
                    url,
                    url.x + pad,
                    "Pesquise ou digite um endereço",
                    f,
                    th.dim,
                );
            }
        } else if let Some(t) = tab {
            let page = crate::reader::original(t.url());
            let site = self.host_name(page.as_deref().unwrap_or(t.url()));
            let shown = if t.url() == HOME {
                "Pesquise ou digite um endereço".to_string()
            } else {
                match crate::view_source::target(t.url()) {
                    Some(_) => format!("código de {}", site.shown),
                    None => site.shown,
                }
            };
            let color = if t.url() == HOME { th.dim } else { th.text };
            let mut x = url.x + pad;
            if t.url().starts_with("https://") && site.suspect.is_none() {
                x += self.paint_lock(p, x, url.y + url.h / 2.0, now);
            } else if t.url().starts_with("http") {
                // Conexão não segura, ou nome que imita outro site: aviso
                // âmbar (abre o painel do site).
                icons::draw(
                    p,
                    Icon::Warning,
                    Rect::new(x - 1.0, url.y + url.h / 2.0 - 7.5, 15.0, 15.0),
                    th.warning(),
                    &icons::IconState::IDLE,
                    now,
                );
                x += 18.0;
            }
            let show_star = m.show_bookmark && !t.url().starts_with("about:");
            let star_w = if show_star { 26.0 } else { 0.0 }
                + self.badges(g).iter().map(|(_, r)| r.w).sum::<f32>();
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
            self.paint_badges(p, g, now);
            if loading {
                let phase = (icons::clock(now) * 0.85).fract();
                ui::draw_loading_bar(p, url, phase, th.accent);
            }
        }

        // Abas verticais (animadas pela HUD), o arrasto, favoritos e espaços.
        self.paint_tab_list(p, g, now);
        self.paint_tab_drag(p, g);
        self.paint_side(p, g, now);

        // Rodapé com diagnóstico (medir é parte do projeto).
        if let Some(c) = tab.and_then(|t| t.content.as_ref()) {
            let st = &c.stats;
            let mem = c
                .host
                .as_ref()
                .and_then(Host::memory)
                .map_or(String::new(), |m| {
                    let frames = c.frames.memory().1;
                    format!(
                        " · página {:.0} MB",
                        (m.private + frames) as f64 / 1048576.0
                    )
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

/// A aba precisa de processo novo (não tem, ou o dela morreu ou travou)?
fn needs_host(c: Option<&TabContent>) -> bool {
    c.map_or(true, |c| {
        c.hung || c.host.as_ref().map_or(true, |h| !h.alive())
    })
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
            NamedKey::Insert => "Insert",
            NamedKey::ContextMenu => "ContextMenu",
            NamedKey::F1 => "F1",
            NamedKey::F2 => "F2",
            NamedKey::F3 => "F3",
            NamedKey::F4 => "F4",
            NamedKey::F5 => "F5",
            NamedKey::F6 => "F6",
            NamedKey::F7 => "F7",
            NamedKey::F8 => "F8",
            NamedKey::F9 => "F9",
            NamedKey::F10 => "F10",
            NamedKey::F11 => "F11",
            NamedKey::F12 => "F12",
            _ => return None,
        }
        .to_string(),
    )
}

impl App {
    /// O laço acordou (`cause`).
    fn on_wake(&mut self, cause: StartCause) {
        if matches!(cause, StartCause::ResumeTimeReached { .. }) {
            if self.ui_anim.needs_frame(Instant::now()) {
                self.full = true;
            }
            self.request_frame();
            if self.overlay_over_card() {
                self.full = true;
            }
        }
    }

    /// Fim de uma volta do laço: aplica configurações e diz quando esta
    /// janela precisa acordar sozinha (`None`: só com um evento).
    fn before_wait(&mut self) -> Option<Instant> {
        // O botão fechar da faixa de cima.
        if std::mem::take(&mut self.top.close) {
            self.request_close_window();
        }
        self.poll_settings();
        // Notificações, pulso dos downloads e painéis: o próprio prazo.
        let extra = [
            self.extras_deadline(),
            self.shot_deadline(),
            self.fill_deadline(),
            self.picker_deadline(),
            self.dialogs_deadline(),
        ]
        .into_iter()
        .flatten()
        .min();
        let scroll = self.tick_autoscroll(Instant::now());
        // A HUD só pede quadros enquanto algo se move (custo zero parada),
        // espaçados pelo ritmo de quadros desde o último pintado.
        let now = Instant::now();
        match self.ui_anim.frame_deadline(now) {
            Some(at) if at <= now => {
                self.full = true;
                if let Some(w) = &self.win {
                    w.window.request_redraw();
                }
                None
            }
            hud => hud.into_iter().chain(extra).chain(scroll).min(),
        }
    }

    /// Evento já encaminhado à janela dona dele (`windows.rs`).
    fn on_user_event(&mut self, ev: UserEvent) {
        match ev {
            UserEvent::Fetched {
                tab,
                seq,
                url,
                result,
            } => self.on_fetched(tab, seq, url, result),
            UserEvent::Login { tab, seq, wanted } => self.on_login(tab, Some(seq), wanted),
            UserEvent::Notice(n) => self.on_notice(n),
            UserEvent::Host { id, ev } => self.on_host(id, ev),
            UserEvent::Print(ev) => self.on_print_event(ev),
            UserEvent::Dropped(_, ev) => self.on_drop_event(ev),
            UserEvent::FocusHost(host) => {
                if let Some(tab) = self.tab_of_host(host) {
                    let pos = self.tabs.iter().position(|t| t.id == tab);
                    if let Some(i) = pos {
                        self.tabs.activate(i);
                        self.after_switch();
                    }
                }
                self.bring_to_front();
            }
            UserEvent::FilePicked {
                tab,
                host,
                id,
                files,
            } => {
                let content = self.tabs.get(tab).and_then(|t| t.content.as_ref());
                if let Some(h) = content.and_then(|c| match host {
                    Some(hid) => c.frames.host(hid),
                    None => c.host.as_ref(),
                }) {
                    h.send(&ToRenderer::FilePicked { id, files });
                }
            }
            UserEvent::PrivilegedReply { tab, text } => self.send_privileged(tab, text),
            UserEvent::Shot(_, d) => self.on_shot_done(d),
            // Do conjunto das janelas, não de uma.
            UserEvent::Remote(..) | UserEvent::Script(_) => {}
        }
    }

    fn on_window_event(&mut self, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.request_close_window(),
            WindowEvent::Resized(_) => {
                self.note_bounds();
                self.close_fill_menu();
                self.close_picker();
                self.redraw();
            }
            WindowEvent::Moved(_) => self.note_bounds(),
            WindowEvent::ThemeChanged(_) => self.on_system_theme(),
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale = scale_factor as f32;
                self.redraw();
            }
            // Janela coberta ou minimizada: nenhum quadro até voltar, e a
            // aba ativa solta a superfície.
            WindowEvent::Occluded(_) if script::on() => {}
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
                self.top_mouse_left();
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
            WindowEvent::Ime(ev) => self.on_ime(ev),
            WindowEvent::Focused(true) => {
                if let Some(h) = self.win.as_ref().and_then(|w| window_hwnd(&w.window)) {
                    crate::passwords::note_window(h);
                }
            }
            WindowEvent::Focused(false) => {
                self.stop_autoscroll();
                self.close_fill_menu();
                self.close_picker();
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.stop_autoscroll();
                // Roda com "dentes": rolagem animada. Trackpad (pixels): o
                // sistema já suaviza, então vai direto.
                let (dy, smooth) = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (-y * WHEEL_STEP, true),
                    MouseScrollDelta::PixelDelta(p) => (-(p.y as f32) / self.scale, false),
                };
                self.on_wheel(dy, smooth);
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
    /// Roda do mouse: captura de tela, painel ou página, nessa ordem.
    fn on_wheel(&mut self, dy: f32, smooth: bool) {
        if self.picker_wheel(dy) || self.fill_wheel(dy) || self.sheet_wheel(dy) {
            return;
        }
        if self.shot_wheel(dy) || self.finder_wheel(dy) || self.devtools_wheel(dy, smooth) {
            return;
        }
        if self.hit(self.mouse.0, self.mouse.1) == Hit::Page {
            self.send_input(InputEvent::Wheel { dy, smooth }, true);
        }
    }

    fn render(&mut self) {
        let t0 = Instant::now();
        self.sync_hud(t0);
        self.sync_frame();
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
        ContextAction::Screenshot => Some(Icon::Screenshot),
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
                    cover: v
                        .overlay
                        .as_ref()
                        .map(|o| (o.px.as_slice(), o.width, o.height)),
                    cover_gen: v.overlay_gen,
                });
            }
        }
        // Interface do navegador desenhada sobre o cartão.
        let occluders: Vec<[f32; 4]> = [
            self.find_bar_rect(),
            self.autocomplete_rect(),
            self.context_menu_rect(),
            // Na captura o vídeo protegido aparece como vai sair: preto.
            self.shot.as_ref().map(|_| g.card),
            self.autoscroll_rect(),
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
        self.protected
            .sync(hwnd, active, !self.hidden, &boxes, &window);
        // Vídeo protegido tocando na aba da frente mantém a tela acesa,
        // como o Wake Lock (o caminho comum passa pela página).
        let playing = active.filter(|&h| !self.hidden && crate::overlay::is_playing(h));
        self.shared
            .platform_ui
            .borrow_mut()
            .set_video_wake(hwnd, playing);
    }
}

#[derive(Clone)]
enum ContextAction {
    OpenLinkNewTab(String),
    OpenLinkNewWindow(String),
    OpenLinkPrivate(String),
    CopyLink(String),
    Back,
    Forward,
    Reload,
    Screenshot,
    ViewSource,
    Inspect(f32, f32),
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
                label: "Abrir link em nova janela",
                enabled: true,
                action: ContextAction::OpenLinkNewWindow(link.clone()),
            });
            items.push(ContextItem {
                label: "Abrir link em janela privada",
                enabled: true,
                action: ContextAction::OpenLinkPrivate(link.clone()),
            });
            items.push(ContextItem {
                label: "Copiar endereço do link",
                enabled: true,
                action: ContextAction::CopyLink(link.clone()),
            });
            if let Some(clean) = rush_net::tracking::strip(link) {
                items.push(ContextItem {
                    label: "Copiar link sem rastreamento",
                    enabled: true,
                    action: ContextAction::CopyLink(clean),
                });
            }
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
        items.push(ContextItem {
            label: "Capturar tela",
            enabled: self.page_valid && self.crashed().is_none(),
            action: ContextAction::Screenshot,
        });
        items.push(ContextItem {
            label: "Ver código-fonte",
            enabled: tab.is_some_and(|t| crate::view_source::available(t.url())),
            action: ContextAction::ViewSource,
        });
        items.push(ContextItem {
            label: "Inspecionar",
            enabled: true,
            action: ContextAction::Inspect(menu.page.0, menu.page.1),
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
            ContextAction::OpenLinkNewWindow(url) => {
                if navigable(&url) {
                    self.shared.ask(windows::Request::NewWindow(vec![url]));
                }
            }
            ContextAction::OpenLinkPrivate(url) => {
                if navigable(&url) {
                    self.shared.ask(windows::Request::Private(vec![url]));
                }
            }
            ContextAction::CopyLink(url) => rush_sys::clipboard_set(&url),
            ContextAction::Back => self.back(),
            ContextAction::Forward => self.forward(),
            ContextAction::Reload => self.reload(),
            ContextAction::Screenshot => self.toggle_shot(),
            ContextAction::ViewSource => self.open_view_source(),
            ContextAction::Inspect(x, y) => self.devtools_inspect_at(x, y),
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

    fn paint_overlays(&self, p: &mut Painter, _g: &Geom) {
        let th = self.cfg.theme;
        let now = Instant::now();
        // 1. Autocomplete dropdown da barra de endereço.
        self.paint_omnibox(p);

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

        // 5. Cartão de permissão, pop-ups, editor de favorito, painéis.
        self.paint_extras(p);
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
                article: false,
                host: None,
                next: None,
                shown: false,
                page_h: 1200.0,
                stats: PageStats::default(),
                crashed: None,
                hung: false,
                discarded: true,
                last_active: 1,
                zoom: 1.0,
                favicon: None,
                opener: None,
                child_no: 0,
                dialogs: Default::default(),
                videos: Vec::new(),
                devtools: None,
                frames: Default::default(),
            });
        }
        let t = tabs.get_mut(id).unwrap();
        assert_eq!(t.url(), "https://b.test");
        assert!(t.history.can_back());
        assert_eq!(t.scroll_y, 240.0);
        assert!(t.content.as_ref().unwrap().discarded);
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
}
