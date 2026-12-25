//! Configurações do navegador: o modelo com os valores padrão, o arquivo
//! `<perfil>/settings.json` (versão de esquema, migração, gravação atômica
//! com espera curta para juntar mudanças seguidas) e o canal de mudança.
//!
//! Quem lê: [`store()`]`.get()` devolve um `Arc<Settings>` imutável (barato
//! de clonar, seguro entre threads). Quem muda: [`Store::set`] (chave com
//! pontos, como `"appearance.theme"`, e um valor JSON) ou [`Store::update`].
//! Cada mudança vai para os inscritos em [`Store::watch`] e é gravada
//! ~300 ms depois da última.
//!
//! As páginas `about:settings` e `about:welcome` leem e gravam pela ponte
//! privilegiada (ver `bridge.rs`), com as mesmas chaves.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use crate::json::Json;
use crate::omnibox::keyword::{self, Keyword};

/// Versão do esquema do arquivo. Arquivos mais antigos são migrados ao
/// abrir; mais novos (de uma versão futura do Rush) são lidos com o que
/// for reconhecido.
pub const SCHEMA_VERSION: u32 = 4;

/// Espera entre a última mudança e a gravação.
const SAVE_DELAY: Duration = Duration::from_millis(300);

// ------------------------------------------------------------------ enums

macro_rules! str_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($var),+ }
        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $($name::$var => $s),+ }
            }
            pub fn parse(s: &str) -> Option<$name> {
                match s { $($s => Some($name::$var),)+ _ => None }
            }
        }
    };
}

str_enum!(
    /// Tema da interface.
    ThemeMode { Dark = "dark", Light = "light", System = "system" }
);
str_enum!(
    /// Aparência pedida aos sites (`prefers-color-scheme`).
    SiteTheme { Auto = "auto", Light = "light", Dark = "dark" }
);
str_enum!(
    /// Fundo da janela atrás do cartão e da barra lateral.
    BackgroundKind { Preset = "preset", Solid = "solid", Duo = "duo", Image = "image" }
);
str_enum!(
    /// Espaçamento da barra lateral (altura das abas, respiros).
    Density { Compact = "compact", Normal = "normal", Spacious = "spacious" }
);
str_enum!(
    /// Barra superior: escondida até o mouse encostar no topo, ou a barra de
    /// título do sistema.
    TopBar { Auto = "auto", System = "system" }
);
str_enum!(
    SidebarSide { Left = "left", Right = "right" }
);
str_enum!(
    /// O que abrir ao iniciar.
    StartupMode { Home = "home", Restore = "restore", Urls = "urls" }
);
str_enum!(
    /// Reprodução automática de áudio e vídeo.
    Autoplay { Allow = "allow", Block = "block" }
);

str_enum!(
    /// Bloqueador de anúncios e rastreadores.
    AdblockLevel { Off = "off", Standard = "standard", Strict = "strict" }
);

str_enum!(
    /// DNS sobre HTTPS: o do sistema, o seguro com o do sistema de reserva,
    /// ou só o seguro.
    DohMode { Off = "off", Auto = "auto", Strict = "strict" }
);
str_enum!(
    /// Servidor de DNS sobre HTTPS.
    DohServer { Cloudflare = "cloudflare", Quad9 = "quad9", Google = "google", Custom = "custom" }
);

impl DohServer {
    fn url(self) -> Option<&'static str> {
        match self {
            DohServer::Cloudflare => Some("https://cloudflare-dns.com/dns-query"),
            DohServer::Quad9 => Some("https://dns.quad9.net/dns-query"),
            DohServer::Google => Some("https://dns.google/dns-query"),
            DohServer::Custom => None,
        }
    }
}

/// Buscadores conhecidos: chave, nome e modelo (`%s` = termos).
pub const SEARCH_ENGINES: &[(&str, &str, &str)] = &[
    ("duckduckgo", "DuckDuckGo", "https://duckduckgo.com/?q=%s"),
    ("google", "Google", "https://www.google.com/search?q=%s"),
    ("bing", "Bing", "https://www.bing.com/search?q=%s"),
    (
        "brave",
        "Brave Search",
        "https://search.brave.com/search?q=%s",
    ),
    ("ecosia", "Ecosia", "https://www.ecosia.org/search?q=%s"),
    (
        "startpage",
        "Startpage",
        "https://www.startpage.com/do/search?q=%s",
    ),
];

/// Cores de destaque prontas (nome, hex).
pub const ACCENTS: &[(&str, &str)] = &[
    ("Violeta", "#a58cf6"),
    ("Azul", "#6aa7ff"),
    ("Ciano", "#47c6d4"),
    ("Verde", "#5ccf8f"),
    ("Âmbar", "#f2c14e"),
    ("Laranja", "#f59e5b"),
    ("Rosa", "#f27aa8"),
    ("Vermelho", "#ef6b6b"),
];

// ------------------------------------------------------------------ modelo

#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    pub theme: ThemeMode,
    /// O que os sites veem: o mesmo do Rush, sempre claro ou sempre escuro.
    pub site_theme: SiteTheme,
    /// `#rrggbb`.
    pub accent: String,
    pub background: BackgroundKind,
    /// Chave de um dos degradês prontos (`theme::PRESETS`).
    pub background_preset: String,
    pub background_color: String,
    pub background_from: String,
    pub background_to: String,
    /// Caminho de uma imagem (PNG, JPEG, WebP) para o papel de parede.
    pub wallpaper: String,
    /// Escurecimento do papel de parede, 0–90 (%).
    pub wallpaper_dim: u32,
    /// Raio dos cantos do cartão da página (px).
    pub card_radius: u32,
    pub density: Density,
    pub sidebar_side: SidebarSide,
    pub top_bar: TopBar,
    pub sidebar_width: u32,
    pub start_compact: bool,
    /// Tamanho da fonte da interface (px; 13 é o normal).
    pub ui_font_size: u32,
    pub show_home_button: bool,
    pub show_bookmark_button: bool,
    pub show_downloads_button: bool,
    /// Animações reduzidas: na interface e `prefers-reduced-motion` nas páginas.
    pub reduced_motion: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Startup {
    pub mode: StartupMode,
    pub urls: Vec<String>,
    pub home_page: String,
    pub new_tab_page: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Search {
    /// Chave de [`SEARCH_ENGINES`] ou `"custom"`.
    pub engine: String,
    /// Modelo do buscador personalizado, com `%s`.
    pub custom_url: String,
    /// Onde ele sugere enquanto se digita (vazio: não sugere).
    pub custom_suggest_url: String,
    /// Mandar ao buscador o que se digita, para ele sugerir.
    pub suggest: bool,
    /// A barra já perguntou por isso.
    pub suggest_asked: bool,
    /// Atalhos de busca (`yt gatos`).
    pub keywords: Vec<Keyword>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Content {
    /// Zoom das abas novas (%).
    pub default_zoom: u32,
    pub font_serif: String,
    pub font_sans: String,
    pub font_mono: String,
    /// Tamanho mínimo de fonte nas páginas (px; 0 = sem mínimo).
    pub min_font_size: u32,
    pub javascript: bool,
    pub images: bool,
    pub autoplay: Autoplay,
    pub block_popups: bool,
}

/// Corretor ortográfico.
#[derive(Clone, Debug, PartialEq)]
pub struct Spell {
    pub on: bool,
    /// Palavras que a pessoa mandou aceitar.
    pub words: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Privacy {
    pub block_third_party_cookies: bool,
    /// Cookies de terceiros num pote por site visitado.
    pub isolate_third_party_cookies: bool,
    /// Tira `utm_*`, `fbclid`, `gclid`... dos endereços abertos.
    pub strip_tracking: bool,
    pub doh: DohMode,
    pub doh_server: DohServer,
    /// Endereço do servidor próprio (`DohServer::Custom`).
    pub doh_url: String,
    pub send_gpc: bool,
    pub send_dnt: bool,
    pub https_only: bool,
    pub clear_cookies_on_exit: bool,
    pub clear_cache_on_exit: bool,
    pub clear_history_on_exit: bool,
    /// Idiomas preferidos, na ordem (`Accept-Language`).
    pub languages: Vec<String>,
    /// Bloqueador: desligado até a pessoa escolher.
    pub adblock: AdblockLevel,
    /// Listas de filtros a mais, por endereço.
    pub adblock_lists: Vec<String>,
    /// Sites (domínio registrável) onde o bloqueador não age.
    pub adblock_off_sites: Vec<String>,
}

impl Privacy {
    /// Tirar parâmetros de rastreamento? (Sempre na janela privada e no
    /// nível rigoroso do bloqueador.)
    pub fn strips_tracking(&self) -> bool {
        self.strip_tracking || self.adblock == AdblockLevel::Strict || crate::profile::is_private()
    }

    /// Servidor de DNS sobre HTTPS escolhido (sem endereço próprio, nenhum).
    pub fn doh(&self) -> Option<rush_net::Doh> {
        let url = match self.doh_server.url() {
            Some(u) => u.to_string(),
            None => self.doh_url.clone(),
        };
        (self.doh != DohMode::Off && !url.is_empty()).then(|| rush_net::Doh {
            url,
            strict: self.doh == DohMode::Strict,
        })
    }
}

/// Senhas e preenchimento (os dados ficam no cofre, não aqui).
#[derive(Clone, Debug, PartialEq)]
pub struct Autofill {
    pub offer_save: bool,
    pub passwords: bool,
    pub addresses: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Downloads {
    /// Pasta padrão (vazio = a pasta Downloads do usuário).
    pub dir: String,
    pub ask: bool,
}

/// Ferramentas de desenvolvedor: onde o painel encaixa e o tamanho dele.
#[derive(Clone, Debug, PartialEq)]
pub struct Devtools {
    /// `"right"` ou `"bottom"`.
    pub dock: String,
    /// Largura (à direita) ou altura (embaixo), em px lógicos.
    pub size: u32,
}

/// Nova aba (`about:home`); os atalhos em si ficam em `newtab.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct NewTab {
    pub shortcuts: bool,
    /// Oferecer a sessão anterior.
    pub resume: bool,
}

/// Modo leitura (`about:reader`; as opções mudam na própria página).
#[derive(Clone, Debug, PartialEq)]
pub struct Reader {
    /// `"auto"` (o tema do navegador), `"light"`, `"sepia"` ou `"dark"`.
    pub theme: String,
    /// `"serif"`, `"sans"` ou `"mono"`.
    pub font: String,
    /// Tamanho do texto (px).
    pub size: u32,
    /// Largura da coluna (px).
    pub width: u32,
    /// Entrelinha (%).
    pub line: u32,
    /// Velocidade da voz, de -6 a 8 (0 é a normal).
    pub rate: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Performance {
    /// Quadros por segundo das páginas: 60, 120 ou 0 (sem limite).
    pub frame_rate: u32,
    /// Abas em segundo plano com processo vivo (0: conforme a memória do
    /// computador; ver `crate::sleep`).
    pub max_bg_tabs: u32,
    /// Memória total (MiB) acima da qual abas em segundo plano dormem (0:
    /// conforme o computador).
    pub max_memory_mb: u32,
    /// Sites cujas abas nunca dormem.
    pub never_sleep: Vec<String>,
    /// Medições da página no rodapé da barra (nós, layout, quadro, memória).
    pub show_stats: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub appearance: Appearance,
    pub startup: Startup,
    pub search: Search,
    pub content: Content,
    pub spell: Spell,
    pub privacy: Privacy,
    pub autofill: Autofill,
    pub downloads: Downloads,
    pub performance: Performance,
    pub devtools: Devtools,
    pub reader: Reader,
    pub newtab: NewTab,
    /// Ação → atalhos (ver `shortcuts.rs`).
    pub shortcuts: Vec<(String, Vec<String>)>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            appearance: Appearance {
                theme: ThemeMode::Dark,
                site_theme: SiteTheme::Auto,
                accent: "#a58cf6".into(),
                background: BackgroundKind::Preset,
                background_preset: "crepusculo".into(),
                background_color: "#1c1a24".into(),
                background_from: "#2a2140".into(),
                background_to: "#111018".into(),
                wallpaper: String::new(),
                wallpaper_dim: 35,
                card_radius: 10,
                density: Density::Normal,
                top_bar: TopBar::Auto,
                sidebar_side: SidebarSide::Left,
                sidebar_width: 244,
                start_compact: false,
                ui_font_size: 13,
                show_home_button: false,
                show_bookmark_button: true,
                show_downloads_button: true,
                reduced_motion: false,
            },
            startup: Startup {
                mode: StartupMode::Home,
                urls: Vec::new(),
                home_page: "about:home".into(),
                new_tab_page: "about:home".into(),
            },
            search: Search {
                engine: "duckduckgo".into(),
                custom_url: String::new(),
                custom_suggest_url: String::new(),
                suggest: false,
                suggest_asked: false,
                keywords: keyword::defaults(),
            },
            content: Content {
                default_zoom: 100,
                font_serif: "Times New Roman".into(),
                font_sans: "Arial".into(),
                font_mono: "Consolas".into(),
                min_font_size: 0,
                javascript: true,
                images: true,
                autoplay: Autoplay::Allow,
                block_popups: true,
            },
            spell: Spell {
                on: true,
                words: Vec::new(),
            },
            privacy: Privacy {
                block_third_party_cookies: false,
                isolate_third_party_cookies: false,
                strip_tracking: false,
                doh: DohMode::Off,
                doh_server: DohServer::Cloudflare,
                doh_url: String::new(),
                send_gpc: false,
                send_dnt: false,
                https_only: false,
                clear_cookies_on_exit: false,
                clear_cache_on_exit: false,
                clear_history_on_exit: false,
                languages: vec!["pt-BR".into(), "pt".into(), "en-US".into(), "en".into()],
                adblock: AdblockLevel::Off,
                adblock_lists: Vec::new(),
                adblock_off_sites: Vec::new(),
            },
            autofill: Autofill {
                offer_save: true,
                passwords: true,
                addresses: true,
            },
            downloads: Downloads {
                dir: String::new(),
                ask: false,
            },
            performance: Performance {
                frame_rate: 120,
                max_bg_tabs: 0,
                max_memory_mb: 0,
                never_sleep: Vec::new(),
                show_stats: false,
            },
            devtools: Devtools {
                dock: "right".into(),
                size: 460,
            },
            newtab: NewTab {
                shortcuts: true,
                resume: true,
            },
            reader: Reader {
                theme: "auto".into(),
                font: "serif".into(),
                size: 19,
                width: 680,
                line: 165,
                rate: 0,
            },
            shortcuts: crate::shortcuts::default_map(),
        }
    }
}

// ----------------------------------------------------------- validação

/// `#rgb` ou `#rrggbb` (o `#` é opcional) → `#rrggbb` minúsculo.
pub fn normalize_hex(s: &str) -> Option<String> {
    let t = s.trim();
    let h = t.strip_prefix('#').unwrap_or(t);
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match h.len() {
        6 => Some(format!("#{}", h.to_ascii_lowercase())),
        3 => {
            let mut out = String::from("#");
            for c in h.chars() {
                out.push(c.to_ascii_lowercase());
                out.push(c.to_ascii_lowercase());
            }
            Some(out)
        }
        _ => None,
    }
}

/// Endereço aceitável para página inicial / de nova aba / abrir ao iniciar.
fn page_url_ok(s: &str) -> bool {
    let l = s.trim().to_ascii_lowercase();
    !l.is_empty()
        && l.len() <= 2048
        && (l.starts_with("https://")
            || l.starts_with("http://")
            || l.starts_with("file:")
            || matches!(l.as_str(), "about:home" | "about:blank"))
}

/// Modelo de buscador personalizado: `http(s)` e com `%s`.
pub fn search_template_ok(s: &str) -> bool {
    let l = s.trim().to_ascii_lowercase();
    (l.starts_with("https://") || l.starts_with("http://")) && s.contains("%s") && s.len() <= 2048
}

fn template_or_empty(s: &str) -> bool {
    s.is_empty() || search_template_ok(s)
}

/// Palavras no dicionário da pessoa.
pub const MAX_WORDS: usize = 2000;

/// Endereço de uma lista de filtros: só HTTPS (quem trocar a lista no
/// caminho decide o que as páginas mostram).
fn list_url_ok(s: &str) -> bool {
    s.len() <= 2048
        && s.starts_with("https://")
        && s.len() > 8
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Domínio de um site, em minúsculas e sem esquema.
fn site_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'.' | b'-' | b'_' | b':' | b'[' | b']')
        })
}

/// Etiqueta de idioma BCP 47 simples (`pt-BR`, `en`, `zh-Hant-TW`).
fn language_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 35
        && s.split('-')
            .all(|p| !p.is_empty() && p.len() <= 8 && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

// ------------------------------------------------------------ JSON

fn rd<'a>(j: &'a Json, sec: &str, key: &str) -> Option<&'a Json> {
    j.get(sec).and_then(|s| s.get(key))
}

fn rd_bool(j: &Json, sec: &str, key: &str, d: bool) -> bool {
    rd(j, sec, key).and_then(Json::as_bool).unwrap_or(d)
}

fn rd_u32(j: &Json, sec: &str, key: &str, d: u32, min: u32, max: u32) -> u32 {
    rd(j, sec, key)
        .and_then(Json::as_f64)
        .filter(|n| n.is_finite() && *n >= min as f64 && *n <= max as f64)
        .map_or(d, |n| n.round() as u32)
}

fn rd_str(j: &Json, sec: &str, key: &str, d: &str, ok: impl Fn(&str) -> bool) -> String {
    rd(j, sec, key)
        .and_then(Json::as_str)
        .filter(|s| ok(s))
        .map_or_else(|| d.to_string(), |s| s.trim().to_string())
}

fn rd_hex(j: &Json, sec: &str, key: &str, d: &str) -> String {
    rd(j, sec, key)
        .and_then(Json::as_str)
        .and_then(normalize_hex)
        .unwrap_or_else(|| d.to_string())
}

fn rd_enum<T: Copy>(j: &Json, sec: &str, key: &str, d: T, parse: fn(&str) -> Option<T>) -> T {
    rd(j, sec, key)
        .and_then(Json::as_str)
        .and_then(parse)
        .unwrap_or(d)
}

fn rd_list(j: &Json, sec: &str, key: &str, d: &[String], ok: impl Fn(&str) -> bool) -> Vec<String> {
    rd_list_max(j, sec, key, d, ok, 32)
}

fn rd_list_max(
    j: &Json,
    sec: &str,
    key: &str,
    d: &[String],
    ok: impl Fn(&str) -> bool,
    max: usize,
) -> Vec<String> {
    match rd(j, sec, key).and_then(Json::as_array) {
        Some(v) => {
            let mut out: Vec<String> = Vec::new();
            for s in v.iter().filter_map(Json::as_str).map(str::trim) {
                if ok(s) && !out.iter().any(|o| o.eq_ignore_ascii_case(s)) && out.len() < max {
                    out.push(s.to_string());
                }
            }
            out
        }
        None => d.to_vec(),
    }
}

fn strs(v: &[String]) -> Json {
    Json::Arr(v.iter().map(|s| Json::str(s.as_str())).collect())
}

impl Settings {
    /// Lê de JSON (já migrado para a versão atual). Cada campo ausente ou
    /// inválido fica com o padrão: um arquivo meio estragado não derruba o
    /// resto.
    pub fn from_json(j: &Json) -> Settings {
        let d = Settings::default();
        let a = &d.appearance;
        let font_ok = |s: &str| !s.trim().is_empty() && s.len() <= 64 && !s.contains(['"', ';']);
        let preset_ok = |s: &str| crate::theme::preset(s).is_some();
        let engine_ok = |s: &str| s == "custom" || SEARCH_ENGINES.iter().any(|(k, ..)| *k == s);
        let shortcuts = match j.get("shortcuts") {
            Some(Json::Obj(m)) => {
                let mut out = crate::shortcuts::default_map();
                for (k, v) in m {
                    let Some(slot) = out.iter_mut().find(|(a, _)| a == k) else {
                        continue;
                    };
                    if let Some(list) = v.as_array() {
                        slot.1 = list
                            .iter()
                            .filter_map(Json::as_str)
                            .filter_map(crate::shortcuts::Chord::parse)
                            .map(|c| c.format())
                            .take(4)
                            .collect();
                    }
                }
                // Ação que o arquivo não conhece (nova nesta versão): o
                // padrão dela não toma um atalho que a pessoa já usa.
                let used: Vec<String> = out
                    .iter()
                    .filter(|(k, _)| m.iter().any(|(s, _)| s == k))
                    .flat_map(|(_, v)| v.clone())
                    .collect();
                for (k, v) in &mut out {
                    if !m.iter().any(|(s, _)| s == k) {
                        v.retain(|c| !used.contains(c));
                    }
                }
                out
            }
            _ => d.shortcuts.clone(),
        };
        let wallpaper = rd_str(j, "appearance", "wallpaper", "", |s| s.len() <= 1024);
        Settings {
            appearance: Appearance {
                theme: rd_enum(j, "appearance", "theme", a.theme, ThemeMode::parse),
                site_theme: rd_enum(
                    j,
                    "appearance",
                    "site_theme",
                    a.site_theme,
                    SiteTheme::parse,
                ),
                accent: rd_hex(j, "appearance", "accent", &a.accent),
                background: rd_enum(
                    j,
                    "appearance",
                    "background",
                    a.background,
                    BackgroundKind::parse,
                ),
                background_preset: rd_str(
                    j,
                    "appearance",
                    "background_preset",
                    &a.background_preset,
                    preset_ok,
                ),
                background_color: rd_hex(j, "appearance", "background_color", &a.background_color),
                background_from: rd_hex(j, "appearance", "background_from", &a.background_from),
                background_to: rd_hex(j, "appearance", "background_to", &a.background_to),
                wallpaper,
                wallpaper_dim: rd_u32(j, "appearance", "wallpaper_dim", a.wallpaper_dim, 0, 90),
                card_radius: rd_u32(j, "appearance", "card_radius", a.card_radius, 0, 24),
                density: rd_enum(j, "appearance", "density", a.density, Density::parse),
                top_bar: rd_enum(j, "appearance", "top_bar", a.top_bar, TopBar::parse),
                sidebar_side: rd_enum(
                    j,
                    "appearance",
                    "sidebar_side",
                    a.sidebar_side,
                    SidebarSide::parse,
                ),
                sidebar_width: rd_u32(j, "appearance", "sidebar_width", a.sidebar_width, 200, 420),
                start_compact: rd_bool(j, "appearance", "start_compact", a.start_compact),
                ui_font_size: rd_u32(j, "appearance", "ui_font_size", a.ui_font_size, 11, 17),
                show_home_button: rd_bool(j, "appearance", "show_home_button", a.show_home_button),
                show_bookmark_button: rd_bool(
                    j,
                    "appearance",
                    "show_bookmark_button",
                    a.show_bookmark_button,
                ),
                show_downloads_button: rd_bool(
                    j,
                    "appearance",
                    "show_downloads_button",
                    a.show_downloads_button,
                ),
                reduced_motion: rd_bool(j, "appearance", "reduced_motion", a.reduced_motion),
            },
            startup: Startup {
                mode: rd_enum(j, "startup", "mode", d.startup.mode, StartupMode::parse),
                urls: rd_list(j, "startup", "urls", &d.startup.urls, page_url_ok),
                home_page: rd_str(j, "startup", "home_page", &d.startup.home_page, page_url_ok),
                new_tab_page: rd_str(
                    j,
                    "startup",
                    "new_tab_page",
                    &d.startup.new_tab_page,
                    page_url_ok,
                ),
            },
            search: Search {
                engine: rd_str(j, "search", "engine", &d.search.engine, engine_ok),
                custom_url: rd_str(j, "search", "custom_url", "", template_or_empty),
                custom_suggest_url: rd_str(
                    j,
                    "search",
                    "custom_suggest_url",
                    "",
                    template_or_empty,
                ),
                suggest: rd_bool(j, "search", "suggest", false),
                // Ligar pelas configurações também é uma resposta.
                suggest_asked: rd_bool(j, "search", "suggest_asked", false)
                    || rd_bool(j, "search", "suggest", false),
                keywords: match rd(j, "search", "keywords").and_then(Json::as_array) {
                    Some(list) => {
                        let mut out: Vec<Keyword> = Vec::new();
                        for k in list.iter().filter_map(Keyword::read) {
                            let new = keyword::find(&k.key, &out).is_none();
                            if new && out.len() < keyword::MAX {
                                out.push(k);
                            }
                        }
                        out
                    }
                    None => d.search.keywords.clone(),
                },
            },
            content: Content {
                default_zoom: rd_u32(j, "content", "default_zoom", 100, 50, 250),
                font_serif: rd_str(j, "content", "font_serif", &d.content.font_serif, font_ok),
                font_sans: rd_str(j, "content", "font_sans", &d.content.font_sans, font_ok),
                font_mono: rd_str(j, "content", "font_mono", &d.content.font_mono, font_ok),
                min_font_size: rd_u32(j, "content", "min_font_size", 0, 0, 24),
                javascript: rd_bool(j, "content", "javascript", d.content.javascript),
                images: rd_bool(j, "content", "images", d.content.images),
                autoplay: rd_enum(
                    j,
                    "content",
                    "autoplay",
                    d.content.autoplay,
                    Autoplay::parse,
                ),
                block_popups: rd_bool(j, "content", "block_popups", d.content.block_popups),
            },
            spell: Spell {
                on: rd_bool(j, "spell", "on", d.spell.on),
                words: rd_list_max(j, "spell", "words", &[], crate::spell::word_ok, MAX_WORDS),
            },
            privacy: Privacy {
                block_third_party_cookies: rd_bool(
                    j,
                    "privacy",
                    "block_third_party_cookies",
                    d.privacy.block_third_party_cookies,
                ),
                isolate_third_party_cookies: rd_bool(
                    j,
                    "privacy",
                    "isolate_third_party_cookies",
                    d.privacy.isolate_third_party_cookies,
                ),
                strip_tracking: rd_bool(j, "privacy", "strip_tracking", d.privacy.strip_tracking),
                doh: rd_enum(j, "privacy", "doh", d.privacy.doh, DohMode::parse),
                doh_server: rd_enum(
                    j,
                    "privacy",
                    "doh_server",
                    d.privacy.doh_server,
                    DohServer::parse,
                ),
                doh_url: rd_str(j, "privacy", "doh_url", "", |s| {
                    s.is_empty() || (s.len() <= 2048 && rush_net::parse_doh_url(s).is_some())
                }),
                send_gpc: rd_bool(j, "privacy", "send_gpc", d.privacy.send_gpc),
                send_dnt: rd_bool(j, "privacy", "send_dnt", d.privacy.send_dnt),
                https_only: rd_bool(j, "privacy", "https_only", d.privacy.https_only),
                clear_cookies_on_exit: rd_bool(j, "privacy", "clear_cookies_on_exit", false),
                clear_cache_on_exit: rd_bool(j, "privacy", "clear_cache_on_exit", false),
                clear_history_on_exit: rd_bool(j, "privacy", "clear_history_on_exit", false),
                languages: rd_list(j, "privacy", "languages", &d.privacy.languages, language_ok),
                adblock: rd_enum(
                    j,
                    "privacy",
                    "adblock",
                    d.privacy.adblock,
                    AdblockLevel::parse,
                ),
                adblock_lists: rd_list(j, "privacy", "adblock_lists", &[], list_url_ok),
                adblock_off_sites: rd_list_max(
                    j,
                    "privacy",
                    "adblock_off_sites",
                    &[],
                    site_ok,
                    1000,
                ),
            },
            autofill: Autofill {
                offer_save: rd_bool(j, "autofill", "offer_save", d.autofill.offer_save),
                passwords: rd_bool(j, "autofill", "passwords", d.autofill.passwords),
                addresses: rd_bool(j, "autofill", "addresses", d.autofill.addresses),
            },
            downloads: Downloads {
                dir: rd_str(j, "downloads", "dir", "", |s| s.len() <= 1024),
                ask: rd_bool(j, "downloads", "ask", false),
            },
            performance: Performance {
                frame_rate: rd(j, "performance", "frame_rate")
                    .and_then(Json::as_f64)
                    .map(|n| n as u32)
                    .filter(|n| matches!(n, 0 | 60 | 120))
                    .unwrap_or(d.performance.frame_rate),
                max_bg_tabs: rd_u32(j, "performance", "max_bg_tabs", 0, 0, 50),
                max_memory_mb: rd_u32(j, "performance", "max_memory_mb", 0, 0, 65536),
                never_sleep: rd_list_max(j, "performance", "never_sleep", &[], site_ok, 200),
                show_stats: rd_bool(j, "performance", "show_stats", false),
            },
            devtools: Devtools {
                dock: rd_str(j, "devtools", "dock", "right", |s| {
                    matches!(s, "right" | "bottom")
                }),
                size: rd_u32(j, "devtools", "size", 460, 160, 4000),
            },
            newtab: NewTab {
                shortcuts: rd_bool(j, "newtab", "shortcuts", true),
                resume: rd_bool(j, "newtab", "resume", true),
            },
            reader: Reader {
                theme: rd_str(j, "reader", "theme", "auto", |s| {
                    matches!(s, "auto" | "light" | "sepia" | "dark")
                }),
                font: rd_str(j, "reader", "font", "serif", |s| {
                    matches!(s, "serif" | "sans" | "mono")
                }),
                size: rd_u32(j, "reader", "size", 19, 14, 34),
                width: rd_u32(j, "reader", "width", 680, 480, 1100),
                line: rd_u32(j, "reader", "line", 165, 130, 220),
                rate: rd(j, "reader", "rate")
                    .and_then(Json::as_f64)
                    .map_or(0, |n| n.clamp(-6.0, 8.0) as i32),
            },
            shortcuts,
        }
    }

    pub fn to_json(&self) -> Json {
        let a = &self.appearance;
        let mut root = Json::obj();
        root.set("version", Json::Num(SCHEMA_VERSION as f64));
        let mut ap = Json::obj();
        ap.set("theme", Json::str(a.theme.as_str()));
        ap.set("site_theme", Json::str(a.site_theme.as_str()));
        ap.set("accent", Json::str(&a.accent));
        ap.set("background", Json::str(a.background.as_str()));
        ap.set("background_preset", Json::str(&a.background_preset));
        ap.set("background_color", Json::str(&a.background_color));
        ap.set("background_from", Json::str(&a.background_from));
        ap.set("background_to", Json::str(&a.background_to));
        ap.set("wallpaper", Json::str(&a.wallpaper));
        ap.set("wallpaper_dim", Json::Num(a.wallpaper_dim as f64));
        ap.set("card_radius", Json::Num(a.card_radius as f64));
        ap.set("density", Json::str(a.density.as_str()));
        ap.set("top_bar", Json::str(a.top_bar.as_str()));
        ap.set("sidebar_side", Json::str(a.sidebar_side.as_str()));
        ap.set("sidebar_width", Json::Num(a.sidebar_width as f64));
        ap.set("start_compact", Json::Bool(a.start_compact));
        ap.set("ui_font_size", Json::Num(a.ui_font_size as f64));
        ap.set("show_home_button", Json::Bool(a.show_home_button));
        ap.set("show_bookmark_button", Json::Bool(a.show_bookmark_button));
        ap.set("show_downloads_button", Json::Bool(a.show_downloads_button));
        ap.set("reduced_motion", Json::Bool(a.reduced_motion));
        root.set("appearance", ap);

        let s = &self.startup;
        let mut st = Json::obj();
        st.set("mode", Json::str(s.mode.as_str()));
        st.set("urls", strs(&s.urls));
        st.set("home_page", Json::str(&s.home_page));
        st.set("new_tab_page", Json::str(&s.new_tab_page));
        root.set("startup", st);

        let mut se = Json::obj();
        se.set("engine", Json::str(&self.search.engine));
        se.set("custom_url", Json::str(&self.search.custom_url));
        se.set(
            "custom_suggest_url",
            Json::str(&self.search.custom_suggest_url),
        );
        se.set("suggest", Json::Bool(self.search.suggest));
        se.set("suggest_asked", Json::Bool(self.search.suggest_asked));
        let keywords = self.search.keywords.iter().map(Keyword::json).collect();
        se.set("keywords", Json::Arr(keywords));
        root.set("search", se);

        let c = &self.content;
        let mut co = Json::obj();
        co.set("default_zoom", Json::Num(c.default_zoom as f64));
        co.set("font_serif", Json::str(&c.font_serif));
        co.set("font_sans", Json::str(&c.font_sans));
        co.set("font_mono", Json::str(&c.font_mono));
        co.set("min_font_size", Json::Num(c.min_font_size as f64));
        co.set("javascript", Json::Bool(c.javascript));
        co.set("images", Json::Bool(c.images));
        co.set("autoplay", Json::str(c.autoplay.as_str()));
        co.set("block_popups", Json::Bool(c.block_popups));
        root.set("content", co);

        let mut sp = Json::obj();
        sp.set("on", Json::Bool(self.spell.on));
        sp.set("words", strs(&self.spell.words));
        root.set("spell", sp);

        let p = &self.privacy;
        let mut pr = Json::obj();
        pr.set(
            "block_third_party_cookies",
            Json::Bool(p.block_third_party_cookies),
        );
        pr.set(
            "isolate_third_party_cookies",
            Json::Bool(p.isolate_third_party_cookies),
        );
        pr.set("strip_tracking", Json::Bool(p.strip_tracking));
        pr.set("doh", Json::str(p.doh.as_str()));
        pr.set("doh_server", Json::str(p.doh_server.as_str()));
        pr.set("doh_url", Json::str(&p.doh_url));
        pr.set("send_gpc", Json::Bool(p.send_gpc));
        pr.set("send_dnt", Json::Bool(p.send_dnt));
        pr.set("https_only", Json::Bool(p.https_only));
        pr.set("clear_cookies_on_exit", Json::Bool(p.clear_cookies_on_exit));
        pr.set("clear_cache_on_exit", Json::Bool(p.clear_cache_on_exit));
        pr.set("clear_history_on_exit", Json::Bool(p.clear_history_on_exit));
        pr.set("languages", strs(&p.languages));
        pr.set("adblock", Json::str(p.adblock.as_str()));
        pr.set("adblock_lists", strs(&p.adblock_lists));
        pr.set("adblock_off_sites", strs(&p.adblock_off_sites));
        root.set("privacy", pr);

        let a = &self.autofill;
        let mut af = Json::obj();
        af.set("offer_save", Json::Bool(a.offer_save));
        af.set("passwords", Json::Bool(a.passwords));
        af.set("addresses", Json::Bool(a.addresses));
        root.set("autofill", af);

        let mut dl = Json::obj();
        dl.set("dir", Json::str(&self.downloads.dir));
        dl.set("ask", Json::Bool(self.downloads.ask));
        root.set("downloads", dl);

        let pf = &self.performance;
        let mut pe = Json::obj();
        pe.set("frame_rate", Json::Num(pf.frame_rate as f64));
        pe.set("max_bg_tabs", Json::Num(pf.max_bg_tabs as f64));
        pe.set("max_memory_mb", Json::Num(pf.max_memory_mb as f64));
        pe.set("never_sleep", strs(&pf.never_sleep));
        pe.set("show_stats", Json::Bool(pf.show_stats));
        root.set("performance", pe);

        let mut dt = Json::obj();
        dt.set("dock", Json::str(&self.devtools.dock));
        dt.set("size", Json::Num(self.devtools.size as f64));
        root.set("devtools", dt);

        let mut nt = Json::obj();
        nt.set("shortcuts", Json::Bool(self.newtab.shortcuts));
        nt.set("resume", Json::Bool(self.newtab.resume));
        root.set("newtab", nt);

        let r = &self.reader;
        let mut rd = Json::obj();
        rd.set("theme", Json::str(&r.theme));
        rd.set("font", Json::str(&r.font));
        rd.set("size", Json::Num(r.size as f64));
        rd.set("width", Json::Num(r.width as f64));
        rd.set("line", Json::Num(r.line as f64));
        rd.set("rate", Json::Num(r.rate as f64));
        root.set("reader", rd);

        let mut sc = Json::obj();
        for (k, v) in &self.shortcuts {
            sc.set(k, strs(v));
        }
        root.set("shortcuts", sc);
        root
    }

    /// Muda uma chave (`"secao.campo"`). O valor precisa ser do tipo certo e
    /// válido (cor, faixa, opção conhecida); senão nada muda e volta o erro.
    pub fn with(&self, key: &str, value: Json) -> Result<Settings, String> {
        let mut j = self.to_json();
        let Some(cur) = j.path(key) else {
            return Err(format!("configuração desconhecida: {key}"));
        };
        if key == "version" || matches!(cur, Json::Obj(_)) && !key.starts_with("shortcuts") {
            return Err(format!("configuração desconhecida: {key}"));
        }
        if !cur.same_kind(&value) {
            return Err(format!("tipo errado para {key}"));
        }
        if key.starts_with("shortcuts") {
            if let Some(list) = value.as_array() {
                let map = vec![(
                    key.trim_start_matches("shortcuts.").to_string(),
                    list.iter()
                        .filter_map(Json::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>(),
                )];
                if let Some(p) = crate::shortcuts::validate(&map).into_iter().next() {
                    return Err(p);
                }
            }
        }
        // Cor sem `#` também vale; o resto vai como veio.
        let value = match (&value, key) {
            (Json::Str(s), k)
                if k.ends_with("accent")
                    || k.ends_with("_color")
                    || k.ends_with("_from")
                    || k.ends_with("_to") =>
            {
                Json::Str(normalize_hex(s).ok_or_else(|| format!("cor inválida: {s}"))?)
            }
            (Json::Num(n), _) => Json::Num(n.round()),
            _ => value,
        };
        j.set_path(key, value.clone());
        let next = Settings::from_json(&j);
        let got = next.to_json();
        if got.path(key) != Some(&value) {
            return Err(format!("valor inválido para {key}"));
        }
        // Atalhos: a tabela inteira não pode ter conflito.
        if key.starts_with("shortcuts") {
            if let Some(p) = crate::shortcuts::validate(&next.shortcuts)
                .into_iter()
                .next()
            {
                return Err(p);
            }
        }
        Ok(next)
    }

    /// `true` se o tema efetivo é escuro (com "seguir o sistema", pergunta
    /// ao sistema).
    pub fn dark(&self) -> bool {
        if let Some(d) = crate::theme::contrast_dark() {
            return d;
        }
        match self.appearance.theme {
            ThemeMode::Dark => true,
            ThemeMode::Light => false,
            ThemeMode::System => !rush_sys::system_prefers_light().unwrap_or(false),
        }
    }

    /// Os sites recebem `prefers-color-scheme: dark`?
    pub fn sites_dark(&self) -> bool {
        match self.appearance.site_theme {
            SiteTheme::Auto => self.dark(),
            SiteTheme::Light => false,
            SiteTheme::Dark => true,
        }
    }

    /// Menos movimento: pedido aqui, no Windows (efeitos de animação
    /// desligados) ou por `RUSH_REDUCED_MOTION`.
    pub fn still(&self) -> bool {
        let env = || std::env::var_os("RUSH_REDUCED_MOTION").is_some_and(|v| v != "0");
        self.appearance.reduced_motion
            || env()
            || (!cfg!(test) && rush_sys::system_animations_off())
    }

    /// URL de busca para os termos digitados.
    pub fn search_url(&self, query: &str) -> String {
        let tpl = if self.search.engine == "custom" && search_template_ok(&self.search.custom_url) {
            self.search.custom_url.as_str()
        } else {
            SEARCH_ENGINES
                .iter()
                .find(|(k, ..)| *k == self.search.engine)
                .map_or(SEARCH_ENGINES[0].2, |e| e.2)
        };
        rush_core::search_url_with(tpl, query)
    }

    /// Nome do buscador, para a interface.
    pub fn search_name(&self) -> String {
        if self.search.engine == "custom" && search_template_ok(&self.search.custom_url) {
            return rush_core::display_host(&self.search.custom_url).to_string();
        }
        SEARCH_ENGINES
            .iter()
            .find(|(k, ..)| *k == self.search.engine)
            .map_or(SEARCH_ENGINES[0].1, |e| e.1)
            .to_string()
    }

    /// `Accept-Language` com pesos decrescentes (`pt-BR,pt;q=0.9,...`).
    pub fn accept_language(&self) -> String {
        let mut out = String::new();
        for (i, l) in self.privacy.languages.iter().take(10).enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(l);
            if i > 0 {
                out.push_str(&format!(";q=0.{}", 10 - i));
            }
        }
        out
    }

    /// Pasta de downloads efetiva.
    pub fn downloads_dir(&self) -> PathBuf {
        if !self.downloads.dir.trim().is_empty() {
            return PathBuf::from(self.downloads.dir.trim());
        }
        default_downloads_dir()
    }

    /// Página de nova aba.
    pub fn new_tab_url(&self) -> &str {
        &self.startup.new_tab_page
    }
}

/// Pasta Downloads do usuário (ou a temporária, sem nenhuma).
pub fn default_downloads_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(p).join("Downloads");
    }
    if let Some(p) = std::env::var_os("XDG_DOWNLOAD_DIR") {
        return PathBuf::from(p);
    }
    if let Some(p) = std::env::var_os("HOME") {
        return PathBuf::from(p).join("Downloads");
    }
    std::env::temp_dir()
}

// -------------------------------------------------------------- migração

/// Leva um arquivo de versões antigas à atual.
///
/// - **v1** (protótipo): chaves soltas na raiz (`theme`, `accent`,
///   `search_engine`, `homepage`, `sidebar_right`, `javascript`,
///   `restore_session`).
pub fn migrate(mut j: Json) -> Json {
    let version = j.get("version").and_then(Json::as_f64).unwrap_or(1.0) as u32;
    if version < 2 {
        let old = j.clone();
        let mut new = Json::obj();
        let mv = |new: &mut Json, from: &str, to: &str| {
            if let Some(v) = old.get(from) {
                new.set_path(to, v.clone());
            }
        };
        mv(&mut new, "theme", "appearance.theme");
        mv(&mut new, "accent", "appearance.accent");
        mv(&mut new, "search_engine", "search.engine");
        mv(&mut new, "homepage", "startup.home_page");
        mv(&mut new, "javascript", "content.javascript");
        if let Some(true) = old.get("sidebar_right").and_then(Json::as_bool) {
            new.set_path("appearance.sidebar_side", Json::str("right"));
        }
        if let Some(true) = old.get("restore_session").and_then(Json::as_bool) {
            new.set_path("startup.mode", Json::str("restore"));
        }
        j = new;
    }
    if version < 3 {
        // Os tetos de antes eram fixos e iam para o arquivo sem ninguém
        // escolher: viram o automático. Um valor mudado fica.
        for (key, old) in [("max_bg_tabs", 3.0), ("max_memory_mb", 512.0)] {
            let path = format!("performance.{key}");
            if j.path(&path).and_then(Json::as_f64) == Some(old) {
                j.set_path(&path, Json::Num(0.0));
            }
        }
    }
    if version < 4 {
        // A tabela inteira vai para o arquivo: o `F6` de fábrica da barra
        // de endereço passa a andar entre as áreas da janela.
        let path = "shortcuts.focus_address";
        let old = ["Ctrl+L", "F6"];
        let list = j.path(path).and_then(Json::as_array);
        if list.is_some_and(|l| l.iter().map(Json::as_str).eq(old.map(Some))) {
            j.set_path(path, Json::Arr(vec![Json::str("Ctrl+L")]));
        }
    }
    j.set("version", Json::Num(SCHEMA_VERSION as f64));
    j
}

/// Resultado de abrir o arquivo.
#[derive(Debug, PartialEq, Eq)]
pub enum Loaded {
    /// Não havia arquivo: primeira execução.
    Missing,
    Ok,
    /// Arquivo ilegível: padrões (o estragado fica em `settings.json.bad`).
    Corrupt,
}

/// Lê o arquivo (migrando se preciso). Arquivo estragado cai nos padrões.
pub fn load_file(path: &Path) -> (Settings, Loaded) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return (Settings::default(), Loaded::Missing)
        }
        Err(_) => return (Settings::default(), Loaded::Corrupt),
    };
    match Json::parse(text.trim_start_matches('\u{feff}')) {
        Ok(j @ Json::Obj(_)) => (Settings::from_json(&migrate(j)), Loaded::Ok),
        _ => {
            let _ = std::fs::copy(path, path.with_extension("json.bad"));
            (Settings::default(), Loaded::Corrupt)
        }
    }
}

/// Grava de forma atômica (temporário + `rename`).
pub fn save_file(path: &Path, s: &Settings) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, s.to_json().to_pretty())?;
    std::fs::rename(&tmp, path)
}

// ----------------------------------------------------------------- store

struct Pending {
    due: Option<Instant>,
    quit: bool,
}

/// As configurações do processo do navegador.
pub struct Store {
    path: Option<PathBuf>,
    cur: RwLock<Arc<Settings>>,
    first_run: bool,
    watchers: Mutex<Vec<Sender<Arc<Settings>>>>,
    pending: Arc<(Mutex<Pending>, Condvar)>,
}

impl Store {
    /// Abre (ou cria em memória) as configurações de `path`. Sem caminho,
    /// nada vai para o disco.
    pub fn open(path: Option<PathBuf>) -> Store {
        let (s, loaded) = match &path {
            Some(p) => load_file(p),
            None => (Settings::default(), Loaded::Missing),
        };
        let store = Store {
            first_run: loaded == Loaded::Missing && path.is_some(),
            path,
            cur: RwLock::new(Arc::new(s)),
            watchers: Mutex::new(Vec::new()),
            pending: Arc::new((
                Mutex::new(Pending {
                    due: None,
                    quit: false,
                }),
                Condvar::new(),
            )),
        };
        store.spawn_writer();
        store
    }

    /// Cópia só de leitura de `path` para uma sessão privada: mudanças
    /// valem até o fim dela e nada é gravado.
    pub fn open_private(path: Option<PathBuf>) -> Store {
        let mut s = path
            .filter(|p| p.is_file())
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| Json::parse(t.trim_start_matches('\u{feff}')).ok())
            .filter(|j| matches!(j, Json::Obj(_)))
            .map(|j| Settings::from_json(&migrate(j)))
            .unwrap_or_default();
        // Visual próprio: sempre escuro e violeta, para não haver dúvida de
        // em qual janela se está.
        let a = &mut s.appearance;
        a.theme = ThemeMode::Dark;
        a.background = BackgroundKind::Duo;
        a.background_from = "#3a1a63".into();
        a.background_to = "#160b29".into();
        a.accent = "#c9a2ff".into();
        s.startup.new_tab_page = "about:home".into();
        let store = Store::open(None);
        store.replace(s);
        store
    }

    /// Não havia `settings.json`: o assistente de boas-vindas é mostrado.
    pub fn first_run(&self) -> bool {
        self.first_run
    }

    pub fn get(&self) -> Arc<Settings> {
        self.cur
            .read()
            .map_or_else(|e| e.into_inner().clone(), |g| g.clone())
    }

    /// Recebe cada versão nova das configurações.
    pub fn watch(&self) -> Receiver<Arc<Settings>> {
        let (tx, rx) = std::sync::mpsc::channel();
        if let Ok(mut w) = self.watchers.lock() {
            w.push(tx);
        }
        rx
    }

    /// Muda uma chave (ver [`Settings::with`]).
    pub fn set(&self, key: &str, value: Json) -> Result<Arc<Settings>, String> {
        let next = self.get().with(key, value)?;
        Ok(self.replace(next))
    }

    /// Muda com uma função.
    pub fn update(&self, f: impl FnOnce(&mut Settings)) -> Arc<Settings> {
        let mut next = (*self.get()).clone();
        f(&mut next);
        self.replace(next)
    }

    /// Volta uma seção (`"appearance"`), uma chave ou tudo (`None`) aos padrões.
    pub fn reset(&self, key: Option<&str>) -> Result<Arc<Settings>, String> {
        let def = Settings::default();
        let Some(key) = key else {
            return Ok(self.replace(def));
        };
        let dj = def.to_json();
        let v = dj
            .path(key)
            .cloned()
            .ok_or_else(|| format!("configuração desconhecida: {key}"))?;
        let mut j = self.get().to_json();
        j.set_path(key, v);
        Ok(self.replace(Settings::from_json(&j)))
    }

    fn replace(&self, next: Settings) -> Arc<Settings> {
        let next = Arc::new(next);
        {
            let mut g = self.cur.write().unwrap_or_else(|e| e.into_inner());
            if **g == *next {
                return g.clone();
            }
            *g = next.clone();
        }
        if let Ok(mut w) = self.watchers.lock() {
            w.retain(|tx| tx.send(next.clone()).is_ok());
        }
        if self.path.is_some() {
            let (m, cv) = &*self.pending;
            if let Ok(mut p) = m.lock() {
                p.due = Some(Instant::now() + SAVE_DELAY);
                cv.notify_one();
            }
        }
        next
    }

    /// Grava já o que estiver pendente (na saída do navegador).
    pub fn flush(&self) {
        let Some(path) = &self.path else { return };
        let due = {
            let (m, _) = &*self.pending;
            m.lock().is_ok_and(|mut p| p.due.take().is_some())
        };
        if due || !path.exists() {
            if let Err(e) = save_file(path, &self.get()) {
                eprintln!("rush: não foi possível gravar as configurações: {e}");
            }
        }
    }

    /// Thread que grava `SAVE_DELAY` depois da última mudança.
    fn spawn_writer(&self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let pending = self.pending.clone();
        // A thread lê o valor atual pelo `store()` global; uma `Store` de
        // teste (fora do global) passa o próprio valor por este canal.
        let snapshot: Arc<RwLock<Arc<Settings>>> = Arc::new(RwLock::new(self.get()));
        let rx = self.watch();
        let snap = snapshot.clone();
        let _ = std::thread::Builder::new()
            .name("rush-settings".into())
            .spawn(move || loop {
                let (m, cv) = &*pending;
                let mut p = match m.lock() {
                    Ok(p) => p,
                    Err(_) => return,
                };
                loop {
                    if p.quit {
                        return;
                    }
                    match p.due {
                        None => {
                            p = match cv.wait(p) {
                                Ok(p) => p,
                                Err(_) => return,
                            }
                        }
                        Some(t) => {
                            let now = Instant::now();
                            if now >= t {
                                break;
                            }
                            p = match cv.wait_timeout(p, t - now) {
                                Ok((p, _)) => p,
                                Err(_) => return,
                            };
                        }
                    }
                }
                p.due = None;
                drop(p);
                while let Ok(s) = rx.try_recv() {
                    if let Ok(mut w) = snap.write() {
                        *w = s;
                    }
                }
                let s = snap
                    .read()
                    .map_or_else(|e| e.into_inner().clone(), |g| g.clone());
                if let Err(e) = save_file(&path, &s) {
                    eprintln!("rush: não foi possível gravar as configurações: {e}");
                }
            });
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.flush();
        let (m, cv) = &*self.pending;
        if let Ok(mut p) = m.lock() {
            p.quit = true;
            cv.notify_one();
        }
    }
}

/// As configurações do processo (`<perfil>/settings.json`; sem perfil, só
/// em memória).
pub fn store() -> &'static Store {
    static STORE: OnceLock<Store> = OnceLock::new();
    STORE.get_or_init(|| {
        if crate::profile::is_private() {
            return Store::open_private(
                crate::profile::real_dir().map(|d| d.join("settings.json")),
            );
        }
        Store::open(crate::internal::profile_dir().map(|d| d.join("settings.json")))
    })
}

/// Atalho: as configurações atuais.
pub fn get() -> Arc<Settings> {
    store().get()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rush-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn old_fixed_tab_limits_become_automatic() {
        let load = |t: &str| Settings::from_json(&migrate(Json::parse(t).unwrap())).performance;
        let p = load(r#"{"version":2,"performance":{"max_bg_tabs":3,"max_memory_mb":512}}"#);
        assert_eq!((p.max_bg_tabs, p.max_memory_mb), (0, 0));
        let p = load(r#"{"version":2,"performance":{"max_bg_tabs":8,"max_memory_mb":512}}"#);
        assert_eq!((p.max_bg_tabs, p.max_memory_mb), (8, 0));
        // Já no formato novo, 3 foi escolha da pessoa.
        let p = load(r#"{"version":3,"performance":{"max_bg_tabs":3}}"#);
        assert_eq!(p.max_bg_tabs, 3);
    }

    #[test]
    fn never_sleep_takes_only_site_names() {
        let s = Settings::default();
        let set = |v: &str| s.with("performance.never_sleep", Json::Arr(vec![Json::str(v)]));
        assert_eq!(
            set("musica.test").unwrap().performance.never_sleep,
            ["musica.test"]
        );
        assert!(set("https://musica.test/x").is_err());
    }

    #[test]
    fn search_suggestions_are_off_until_the_person_asks() {
        let s = Settings::default();
        assert!(!s.search.suggest && !s.search.suggest_asked);
        let on = s.with("search.suggest", Json::Bool(true)).unwrap();
        // Quem ligou pelas configurações não é perguntado de novo depois.
        assert!(on.search.suggest && on.search.suggest_asked);
        let off = on.with("search.suggest", Json::Bool(false)).unwrap();
        assert!(!off.search.suggest && off.search.suggest_asked);
    }

    #[test]
    fn search_shortcuts_are_checked_before_they_are_kept() {
        let s = Settings::default();
        let set = |items: &[(&str, &str)]| {
            let items = items.iter().map(|(k, u)| Keyword::new(k, "X", u).json());
            s.with("search.keywords", Json::Arr(items.collect()))
        };
        let good = "https://x.test/?q=%s";
        assert_eq!(
            set(&[("a", good), ("b", good)])
                .unwrap()
                .search
                .keywords
                .len(),
            2
        );
        assert!(set(&[]).unwrap().search.keywords.is_empty());
        for bad in [
            &[("a", good), ("A", good)][..],
            &[("@abas", good)],
            &[("a b", good)],
            &[("a", "https://x.test/")],
        ] {
            assert!(set(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn defaults_roundtrip_through_json() {
        let d = Settings::default();
        let text = d.to_json().to_pretty();
        let back = Settings::from_json(&Json::parse(&text).unwrap());
        assert_eq!(back, d);
        assert_eq!(d.appearance.sidebar_width, 244);
        assert_eq!(d.appearance.card_radius, 10);
        assert_eq!(d.search.engine, "duckduckgo");
        assert!(d.content.javascript && d.content.images);
        // Um valor de cada tipo, mudado, sobrevive à ida e volta.
        let mut s = d.clone();
        s.appearance.theme = ThemeMode::Light;
        s.appearance.accent = "#5ccf8f".into();
        s.startup.urls = vec!["https://example.com/".into()];
        s.privacy.languages = vec!["en".into()];
        s.performance.frame_rate = 0;
        let back = Settings::from_json(&Json::parse(&s.to_json().to_compact()).unwrap());
        assert_eq!(back, s);
    }

    #[test]
    fn set_validates_type_range_and_options() {
        let s = Settings::default();
        let t = s.with("appearance.theme", Json::str("light")).unwrap();
        assert_eq!(t.appearance.theme, ThemeMode::Light);
        assert!(s.with("appearance.theme", Json::str("roxo")).is_err());
        // Os sites seguem o tema do Rush, até a pessoa escolher outro.
        assert!(!t.sites_dark() && s.sites_dark());
        let own = t.with("appearance.site_theme", Json::str("dark")).unwrap();
        assert!(own.sites_dark() && !own.dark());
        assert!(s.with("appearance.theme", Json::Bool(true)).is_err());
        assert!(s.with("appearance.nada", Json::Bool(true)).is_err());
        assert!(s.with("appearance", Json::obj()).is_err());
        assert!(s.with("version", Json::Num(9.0)).is_err());
        // Faixas e cores.
        assert!(s.with("appearance.card_radius", Json::Num(99.0)).is_err());
        let c = s.with("appearance.accent", Json::str("F80")).unwrap();
        assert_eq!(c.appearance.accent, "#ff8800");
        assert!(s.with("appearance.accent", Json::str("azul")).is_err());
        // Buscador personalizado precisa de %s; idiomas inválidos somem.
        assert!(s
            .with("search.custom_url", Json::str("https://x.test/?q="))
            .is_err());
        let b = s
            .with("search.custom_url", Json::str("https://x.test/?q=%s"))
            .unwrap()
            .with("search.engine", Json::str("custom"))
            .unwrap();
        assert_eq!(b.search_url("a b"), "https://x.test/?q=a+b");
        assert!(s
            .with("privacy.languages", Json::Arr(vec![Json::str("pt BR")]))
            .is_err());
        assert!(s.with("performance.frame_rate", Json::Num(75.0)).is_err());
        assert!(s
            .with("startup.home_page", Json::str("javascript:alert(1)"))
            .is_err());
        // Atalhos: conflito recusado.
        assert!(s
            .with(
                "shortcuts.find",
                Json::Arr(vec![Json::str("Ctrl+F"), Json::str("Q")])
            )
            .is_err());
        let k = s
            .with("shortcuts.find", Json::Arr(vec![Json::str("Ctrl+K")]))
            .unwrap();
        assert_eq!(
            k.shortcuts.iter().find(|(a, _)| a == "find").unwrap().1,
            vec!["Ctrl+K".to_string()]
        );
        assert_eq!(s.accept_language(), "pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7");
    }

    #[test]
    fn secure_dns_and_link_cleaning() {
        let mut p = Settings::default().privacy;
        assert!(p.doh().is_none() && !p.strips_tracking());
        p.doh = DohMode::Auto;
        p.doh_server = DohServer::Quad9;
        let d = p.doh().unwrap();
        assert!(d.url.contains("quad9") && !d.strict);
        // Servidor próprio ainda sem endereço.
        p.doh = DohMode::Strict;
        p.doh_server = DohServer::Custom;
        assert!(p.doh().is_none());
        p.doh_url = "https://dns.exemplo/q".into();
        assert!(p.doh().unwrap().strict);
        p.adblock = AdblockLevel::Strict;
        assert!(p.strips_tracking());
        for (url, ok) in [
            ("https://dns.exemplo/q", true),
            ("http://dns.exemplo/q", false),
        ] {
            let j = Json::parse(&format!(r#"{{"privacy":{{"doh_url":"{url}"}}}}"#)).unwrap();
            assert_eq!(
                !Settings::from_json(&j).privacy.doh_url.is_empty(),
                ok,
                "{url}"
            );
        }
    }

    #[test]
    fn migrates_v1_flat_file() {
        let v1 = Json::parse(
            r##"{"theme":"light","accent":"#6aa7ff","search_engine":"brave",
                "homepage":"https://example.com/","sidebar_right":true,
                "restore_session":true,"javascript":false}"##,
        )
        .unwrap();
        let s = Settings::from_json(&migrate(v1));
        assert_eq!(s.appearance.theme, ThemeMode::Light);
        assert_eq!(s.appearance.accent, "#6aa7ff");
        assert_eq!(s.search.engine, "brave");
        assert_eq!(s.startup.home_page, "https://example.com/");
        assert_eq!(s.appearance.sidebar_side, SidebarSide::Right);
        assert_eq!(s.startup.mode, StartupMode::Restore);
        assert!(!s.content.javascript);
        assert_eq!(
            s.to_json().get("version").and_then(Json::as_f64),
            Some(SCHEMA_VERSION as f64)
        );
    }

    #[test]
    fn f6_moves_to_the_areas_unless_the_person_uses_it() {
        let load = |s: &str| Settings::from_json(&migrate(Json::parse(s).unwrap()));
        let of = |s: &Settings, k: &str| {
            let found = s.shortcuts.iter().find(|(a, _)| a == k);
            found.unwrap().1.clone()
        };
        let s = load(r#"{"version":3,"shortcuts":{"focus_address":["Ctrl+L","F6"]}}"#);
        assert_eq!(of(&s, "focus_address"), ["Ctrl+L"]);
        assert_eq!(of(&s, "next_area"), ["F6"]);
        // Escolhido pela pessoa: fica com ela, sem conflito na tabela.
        let s = load(r#"{"version":3,"shortcuts":{"focus_address":["F6"],"find":["Shift+F6"]}}"#);
        assert_eq!(of(&s, "focus_address"), ["F6"]);
        assert!(of(&s, "next_area").is_empty() && of(&s, "prev_area").is_empty());
        assert_eq!(
            crate::shortcuts::validate(&s.shortcuts),
            Vec::<String>::new()
        );
    }

    #[test]
    fn corrupt_or_missing_file_falls_back_to_defaults() {
        let d = tmp("corrupt");
        let p = d.join("settings.json");
        assert_eq!(load_file(&p), (Settings::default(), Loaded::Missing));
        std::fs::write(&p, "{\"appearance\": {\"theme\": \"li").unwrap();
        let (s, how) = load_file(&p);
        assert_eq!((s, how), (Settings::default(), Loaded::Corrupt));
        assert!(d.join("settings.json.bad").exists());
        // Campo inválido sozinho não leva o resto junto.
        std::fs::write(
            &p,
            r#"{"version":2,"appearance":{"theme":"light","card_radius":"grande"}}"#,
        )
        .unwrap();
        let (s, how) = load_file(&p);
        assert_eq!(how, Loaded::Ok);
        assert_eq!(s.appearance.theme, ThemeMode::Light);
        assert_eq!(s.appearance.card_radius, 10);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn store_saves_debounced_and_notifies_watchers() {
        let d = tmp("store");
        let p = d.join("settings.json");
        {
            let st = Store::open(Some(p.clone()));
            assert!(st.first_run());
            let rx = st.watch();
            st.set("appearance.theme", Json::str("light")).unwrap();
            st.set("appearance.card_radius", Json::Num(16.0)).unwrap();
            assert_eq!(rx.recv().unwrap().appearance.theme, ThemeMode::Light);
            assert_eq!(rx.recv().unwrap().appearance.card_radius, 16);
            // Ainda não gravou (espera ~300 ms juntando mudanças)...
            assert!(!p.exists());
            std::thread::sleep(SAVE_DELAY * 3);
            // ...e gravou as duas de uma vez.
            let (s, _) = load_file(&p);
            assert_eq!(s.appearance.card_radius, 16);
            assert_eq!(s.appearance.theme, ThemeMode::Light);
            st.reset(Some("appearance.card_radius")).unwrap();
            // Na saída grava o que estava pendente.
        }
        let (s, how) = load_file(&p);
        assert_eq!(how, Loaded::Ok);
        assert_eq!(s.appearance.card_radius, 10);
        assert_eq!(s.appearance.theme, ThemeMode::Light);
        let st = Store::open(Some(p.clone()));
        assert!(!st.first_run());
        assert!(!d.join("settings.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
