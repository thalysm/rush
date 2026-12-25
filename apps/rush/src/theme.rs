//! Tema da interface em tempo de execução: paletas escura e clara, cor de
//! destaque, fundo da janela (degradês prontos, cor sólida, dois tons ou
//! papel de parede) e o desenho desse fundo com cache.
//!
//! O `App` guarda o [`Theme`] montado das configurações e pinta a partir
//! dele; [`current()`] dá a mesma cópia às funções de desenho que não
//! recebem o tema por parâmetro (ícones de `ui.rs`). Trocar o tema é só
//! trocar a cópia: nada é recalculado por quadro.
//!
//! Contraste: texto e texto secundário são escolhidos pelo brilho real do
//! fundo (inclusive cores e imagens do usuário) e passam de 4,5:1 (AA); a
//! cor de destaque é clareada ou escurecida até 3:1 sobre o fundo.

use std::cell::Cell;

use rush_gfx::Color;

use crate::settings::{BackgroundKind, Settings};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    /// Fundo da janela, topo e base do degradê.
    pub top: Color,
    pub bottom: Color,
    pub text: Color,
    pub dim: Color,
    pub hover: Color,
    pub active: Color,
    pub accent: Color,
    pub field: Color,
    pub field_focus: Color,
    pub outline: Color,
    /// Menus, sugestões e barras flutuantes.
    pub popup: Color,
    /// Cor base dos realces de hover dos ícones (branco no escuro, preto no claro).
    pub tint: Color,
    /// Cadeado de conexão segura.
    pub secure: Color,
    /// Texto sobre a cor de destaque.
    pub on_accent: Color,
    /// O tema é escuro (afeta a barra de título e `prefers-color-scheme`).
    pub dark: bool,
    /// Alto contraste do Windows: só as cores dele, sem papel de parede.
    pub contrast: bool,
}

/// Degradê pronto: chave, nome, (topo, base) no escuro e no claro.
pub type Preset = (&'static str, &'static str, (u32, u32), (u32, u32));

/// Degradês prontos.
pub const PRESETS: &[Preset] = &[
    (
        "crepusculo",
        "Crepúsculo",
        (0x201d2b, 0x141319),
        (0xf1eef8, 0xe2deed),
    ),
    (
        "oceano",
        "Oceano",
        (0x14263a, 0x0c131c),
        (0xe9f1f9, 0xd8e5f1),
    ),
    (
        "floresta",
        "Floresta",
        (0x172820, 0x0e1512),
        (0xebf4ee, 0xdae9df),
    ),
    (
        "aurora",
        "Aurora",
        (0x2b1d3d, 0x0f1a2b),
        (0xf3ecfa, 0xe0e9f6),
    ),
    ("brasa", "Brasa", (0x2e1c1b, 0x15100f), (0xfaf0ec, 0xf0dfd8)),
    (
        "grafite",
        "Grafite",
        (0x232327, 0x141416),
        (0xf2f2f4, 0xe3e3e7),
    ),
];

pub fn preset(key: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.0 == key)
}

/// `#rrggbb` → cor (inválido dá `fallback`).
pub fn parse_hex(s: &str, fallback: Color) -> Color {
    crate::settings::normalize_hex(s)
        .and_then(|h| u32::from_str_radix(&h[1..], 16).ok())
        .map_or(fallback, Color::hex)
}

fn chan(c: u8) -> f32 {
    let c = c as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Luminância relativa (WCAG).
pub fn luminance(c: Color) -> f32 {
    0.2126 * chan(c.r) + 0.7152 * chan(c.g) + 0.0722 * chan(c.b)
}

/// Razão de contraste WCAG entre duas cores opacas.
pub fn contrast(a: Color, b: Color) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    crate::ui::lerp_color(a, b, t)
}

/// Aproxima `c` de branco (ou preto) até ter `min` de contraste com `bg`.
fn ensure_contrast(c: Color, bg: Color, min: f32) -> Color {
    if contrast(c, bg) >= min {
        return c;
    }
    let toward = if luminance(bg) < 0.4 {
        Color::WHITE
    } else {
        Color::BLACK
    };
    let mut out = c;
    for i in 1..=20 {
        out = mix(c, toward, i as f32 / 20.0);
        if contrast(out, bg) >= min {
            break;
        }
    }
    Color::rgba(out.r, out.g, out.b, 255)
}

/// Fundo efetivo (topo, base) das configurações, para o tema escuro ou claro.
fn backdrop_colors(s: &Settings, dark: bool) -> (Color, Color) {
    let a = &s.appearance;
    let preset_pair = |key: &str| {
        let p = preset(key).unwrap_or(&PRESETS[0]);
        let (t, b) = if dark { p.2 } else { p.3 };
        (Color::hex(t), Color::hex(b))
    };
    match a.background {
        BackgroundKind::Preset => preset_pair(&a.background_preset),
        BackgroundKind::Solid => {
            let c = parse_hex(&a.background_color, Color::hex(0x1c1a24));
            (c, c)
        }
        BackgroundKind::Duo => (
            parse_hex(&a.background_from, Color::hex(0x2a2140)),
            parse_hex(&a.background_to, Color::hex(0x111018)),
        ),
        // A imagem é coberta por um véu: a média que conta para o texto é
        // a do véu (escuro no tema escuro, claro no claro).
        BackgroundKind::Image => {
            let (t, b) = preset_pair(&a.background_preset);
            (t, b)
        }
    }
}

/// Cores do alto contraste do Windows, se ligado (a ordem é a de
/// [`rush_sys::high_contrast`]). `RUSH_CONTRAST=1` finge o tema "Aquático",
/// para conferir sem mudar o Windows inteiro.
pub fn contrast_colors() -> Option<[u32; 8]> {
    if cfg!(test) {
        return None;
    }
    if std::env::var_os("RUSH_CONTRAST").is_some_and(|v| v != "0") {
        return Some([
            0x202020, 0xffffff, 0x75e9fc, 0x202020, 0xffffff, 0x8ee3f0, 0x263b50, 0xa6a6a6,
        ]);
    }
    rush_sys::high_contrast()
}

/// O alto contraste ligado é escuro?
pub fn contrast_dark() -> Option<bool> {
    contrast_colors().map(|c| luminance(Color::hex(c[0])) < 0.2)
}

impl Theme {
    fn high_contrast(c: [u32; 8]) -> Theme {
        let [window, text, link, _, _, mark, on_mark, _] = c.map(Color::hex);
        Theme {
            top: window,
            bottom: window,
            text,
            dim: text,
            hover: mix(window, text, 0.18),
            active: mix(window, text, 0.3),
            accent: mark,
            field: mix(window, text, 0.12),
            field_focus: window,
            outline: text,
            popup: window,
            tint: text,
            secure: link,
            on_accent: on_mark,
            dark: luminance(window) < 0.2,
            contrast: true,
        }
    }

    /// Tema escuro padrão (o da identidade do Rush).
    pub fn default_dark() -> Theme {
        Theme::from_settings(&Settings::default(), true)
    }

    /// Monta o tema das configurações; `dark` é o tema efetivo (com
    /// "seguir o sistema" já resolvido).
    pub fn from_settings(s: &Settings, dark: bool) -> Theme {
        if let Some(c) = contrast_colors() {
            return Theme::high_contrast(c);
        }
        let (top, bottom) = backdrop_colors(s, dark);
        let mid = mix(top, bottom, 0.5);
        // Tinta pelo brilho real do fundo: um fundo claro escolhido no tema
        // escuro ainda dá texto legível.
        let light_bg = luminance(mid) > 0.36;
        let (text, dim, tint) = if light_bg {
            (Color::hex(0x1d1a29), Color::hex(0x55516a), Color::BLACK)
        } else {
            (Color::hex(0xebe8f4), Color::hex(0x9d99ae), Color::WHITE)
        };
        // Texto secundário em AA sobre os dois extremos do degradê.
        let dim = ensure_contrast(ensure_contrast(dim, top, 4.5), bottom, 4.5);
        let text = ensure_contrast(ensure_contrast(text, top, 7.0), bottom, 7.0);
        let a = |alpha: u8| Color::rgba(tint.r, tint.g, tint.b, alpha);
        let accent_raw = parse_hex(&s.appearance.accent, Color::hex(0xa58cf6));
        let accent = ensure_contrast(ensure_contrast(accent_raw, top, 3.0), bottom, 3.0);
        let on_accent = if luminance(accent) > 0.4 {
            Color::hex(0x15131c)
        } else {
            Color::WHITE
        };
        let (popup, field_focus, outline) = if light_bg {
            (
                Color::hex(0xfbfaff),
                Color::rgba(255, 255, 255, 235),
                Color::rgba(0, 0, 0, 26),
            )
        } else {
            (
                mix(Color::hex(0x23202e), top, 0.25),
                Color::rgba(255, 255, 255, 26),
                Color::rgba(255, 255, 255, 20),
            )
        };
        Theme {
            top,
            bottom,
            text,
            dim,
            hover: a(if light_bg { 12 } else { 14 }),
            active: a(if light_bg { 22 } else { 28 }),
            accent,
            field: a(if light_bg { 11 } else { 15 }),
            field_focus,
            outline,
            popup,
            tint,
            secure: if light_bg {
                Color::hex(0x1d7f4f)
            } else {
                Color::hex(0x6dd5a0)
            },
            on_accent,
            dark,
            contrast: false,
        }
    }

    /// A tinta do texto é escura (a interface está sobre fundo claro)?
    pub fn light_ui(&self) -> bool {
        luminance(self.text) < 0.3
    }

    /// Aviso (conexão não segura, pop-up bloqueado): âmbar legível no fundo.
    pub fn warning(&self) -> Color {
        if self.light_ui() {
            Color::hex(0x9a5200)
        } else {
            Color::hex(0xffc46b)
        }
    }

    /// Erro e ações destrutivas (download que falhou, bloquear).
    pub fn danger(&self) -> Color {
        if self.light_ui() {
            Color::hex(0xb3261e)
        } else {
            Color::hex(0xff8f8f)
        }
    }

    /// Cor do fundo da janela (degradê vertical) na linha `y` de `h`.
    pub fn frame_at(&self, y: f32, h: f32) -> Color {
        let t = (y / h.max(1.0)).clamp(0.0, 1.0);
        mix(self.top, self.bottom, t)
    }
}

thread_local! {
    static CURRENT: Cell<Option<Theme>> = const { Cell::new(None) };
}

/// Tema em uso na thread da janela.
pub fn current() -> Theme {
    CURRENT.with(|c| c.get()).unwrap_or_else(|| {
        let t = Theme::default_dark();
        CURRENT.with(|c| c.set(Some(t)));
        t
    })
}

/// Troca o tema em uso (o `App` chama ao aplicar as configurações).
pub fn set_current(t: Theme) {
    CURRENT.with(|c| c.set(Some(t)));
    if let Ok(mut s) = SHARED.lock() {
        *s = Some(t);
    }
}

/// Cópia do tema da janela para outras threads (páginas internas montadas
/// fora da thread da interface).
static SHARED: std::sync::Mutex<Option<Theme>> = std::sync::Mutex::new(None);

/// O tema em uso visto de qualquer thread (escuro antes da janela aplicar).
pub fn shared() -> Theme {
    SHARED
        .lock()
        .ok()
        .and_then(|s| *s)
        .unwrap_or_else(Theme::default_dark)
}

// ------------------------------------------------------------ fundo

/// Papel de parede decodificado (RGBA de 8 bits, sem pré-multiplicar).
struct Wallpaper {
    path: String,
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

/// Fundo da janela com cache: linhas do degradê (por altura) ou a imagem
/// já escalada para o tamanho da janela (por tamanho).
#[derive(Default)]
pub struct Backdrop {
    /// Chave do que está no cache: cores, imagem, véu, tamanho.
    key: Option<(u32, u32, [u8; 8], String, u32, bool)>,
    rows: Vec<u32>,
    image: Vec<u32>,
    wallpaper: Option<Wallpaper>,
    /// Caminho que falhou ao abrir (não tenta de novo a cada quadro).
    failed: Option<String>,
}

fn pack(c: Color) -> u32 {
    ((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32
}

fn unpack(p: u32) -> Color {
    Color::rgb((p >> 16) as u8, (p >> 8) as u8, p as u8)
}

impl Backdrop {
    fn load_wallpaper(&mut self, path: &str) -> bool {
        if self.wallpaper.as_ref().is_some_and(|w| w.path == path) {
            return true;
        }
        if self.failed.as_deref() == Some(path) || path.is_empty() {
            return false;
        }
        let decoded = std::fs::read(path)
            .ok()
            .and_then(|b| rush_image::Decoder.decode_rgba_scaled(&b, 3840, 2400));
        match decoded {
            Some((w, h, rgba)) => {
                self.wallpaper = Some(Wallpaper {
                    path: path.to_string(),
                    w,
                    h,
                    rgba,
                });
                self.failed = None;
                true
            }
            None => {
                eprintln!("rush: não foi possível abrir o papel de parede {path}");
                self.wallpaper = None;
                self.failed = Some(path.to_string());
                false
            }
        }
    }

    /// Pinta o fundo em `px` (`fw`×`fh`, 0RGB).
    pub fn fill(&mut self, px: &mut [u32], fw: u32, fh: u32, th: &Theme, s: &Settings) {
        let a = &s.appearance;
        let want_image = a.background == BackgroundKind::Image
            && !th.contrast
            && self.load_wallpaper(&a.wallpaper);
        let colors = [
            th.top.r,
            th.top.g,
            th.top.b,
            th.bottom.r,
            th.bottom.g,
            th.bottom.b,
            0,
            0,
        ];
        let key = (
            if want_image { fw } else { 0 },
            fh,
            colors,
            if want_image {
                a.wallpaper.clone()
            } else {
                String::new()
            },
            a.wallpaper_dim,
            th.dark,
        );
        if self.key.as_ref() != Some(&key) {
            self.key = Some(key);
            if want_image {
                self.scale_wallpaper(fw, fh, th, a.wallpaper_dim);
                self.rows.clear();
            } else {
                self.image = Vec::new();
                self.rows = (0..fh)
                    .map(|y| pack(th.frame_at(y as f32, fh as f32)))
                    .collect();
            }
        }
        let row_w = fw as usize;
        if !self.image.is_empty() {
            let n = (row_w * fh as usize).min(px.len()).min(self.image.len());
            px[..n].copy_from_slice(&self.image[..n]);
            return;
        }
        for (y, &col) in self.rows.iter().enumerate() {
            let start = y * row_w;
            let end = start + row_w;
            if end <= px.len() {
                px[start..end].fill(col);
            }
        }
    }

    /// Cor do fundo em (`x`, `y`) px físicos (cantos do cartão, barra
    /// flutuante). Vale depois de um [`Backdrop::fill`] do mesmo tamanho.
    pub fn at(&self, x: i32, y: i32, fw: u32) -> Option<Color> {
        if !self.image.is_empty() {
            let x = x.clamp(0, fw as i32 - 1) as usize;
            let h = self.image.len() / fw.max(1) as usize;
            let y = y.clamp(0, h as i32 - 1) as usize;
            return self.image.get(y * fw as usize + x).map(|&p| unpack(p));
        }
        let y = y.clamp(0, self.rows.len() as i32 - 1);
        self.rows.get(y as usize).map(|&p| unpack(p))
    }

    /// Há papel de parede (a cor do fundo muda também com `x`).
    pub fn is_image(&self) -> bool {
        !self.image.is_empty()
    }

    /// Escala a imagem para cobrir `fw`×`fh` (cortando o que sobra, como
    /// `background-size: cover`) e aplica o véu.
    fn scale_wallpaper(&mut self, fw: u32, fh: u32, th: &Theme, dim: u32) {
        let Some(wp) = &self.wallpaper else { return };
        let (sw, sh) = (wp.w as f32, wp.h as f32);
        let scale = (fw as f32 / sw).max(fh as f32 / sh);
        let ox = (sw * scale - fw as f32) / 2.0;
        let oy = (sh * scale - fh as f32) / 2.0;
        let veil = if th.dark {
            Color::hex(0x0b0a10)
        } else {
            Color::hex(0xf6f4fb)
        };
        let k = dim.min(90) as f32 / 100.0;
        let mut out = vec![0u32; fw as usize * fh as usize];
        let stride = wp.w as usize * 4;
        let sample = |x: usize, y: usize| {
            let i = y * stride + x * 4;
            let p = &wp.rgba[i..i + 4];
            let a = p[3] as f32 / 255.0;
            // Transparência da imagem sobre o véu.
            [
                p[0] as f32 * a + veil.r as f32 * (1.0 - a),
                p[1] as f32 * a + veil.g as f32 * (1.0 - a),
                p[2] as f32 * a + veil.b as f32 * (1.0 - a),
            ]
        };
        let (mw, mh) = (wp.w as usize - 1, wp.h as usize - 1);
        for y in 0..fh as usize {
            let fy = ((y as f32 + 0.5 + oy) / scale - 0.5).clamp(0.0, mh as f32);
            let y0 = fy as usize;
            let y1 = (y0 + 1).min(mh);
            let ty = fy - y0 as f32;
            let row = &mut out[y * fw as usize..(y + 1) * fw as usize];
            for (x, slot) in row.iter_mut().enumerate() {
                let fx = ((x as f32 + 0.5 + ox) / scale - 0.5).clamp(0.0, mw as f32);
                let x0 = fx as usize;
                let x1 = (x0 + 1).min(mw);
                let tx = fx - x0 as f32;
                let (a, b, c, d) = (
                    sample(x0, y0),
                    sample(x1, y0),
                    sample(x0, y1),
                    sample(x1, y1),
                );
                let mut rgb = [0u32; 3];
                for i in 0..3 {
                    let top = a[i] + (b[i] - a[i]) * tx;
                    let bot = c[i] + (d[i] - c[i]) * tx;
                    let v = top + (bot - top) * ty;
                    let v = v + (veil_chan(veil, i) - v) * k;
                    rgb[i] = v.round().clamp(0.0, 255.0) as u32;
                }
                *slot = (rgb[0] << 16) | (rgb[1] << 8) | rgb[2];
            }
        }
        self.image = out;
    }
}

fn veil_chan(c: Color, i: usize) -> f32 {
    [c.r, c.g, c.b][i] as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::Json;

    #[test]
    fn palettes_meet_contrast() {
        for dark in [true, false] {
            for (key, ..) in PRESETS {
                let s = Settings::default()
                    .with("appearance.background_preset", Json::str(*key))
                    .unwrap();
                let t = Theme::from_settings(&s, dark);
                for bg in [t.top, t.bottom] {
                    assert!(contrast(t.text, bg) >= 7.0, "{key} {dark}: texto");
                    assert!(contrast(t.dim, bg) >= 4.5, "{key} {dark}: secundário");
                    assert!(contrast(t.accent, bg) >= 3.0, "{key} {dark}: destaque");
                }
            }
        }
        // Destaque escuro no tema escuro é clareado; fundo claro escolhido
        // à mão no tema escuro ganha texto escuro.
        let s = Settings::default()
            .with("appearance.accent", Json::str("#202060"))
            .unwrap()
            .with("appearance.background", Json::str("solid"))
            .unwrap()
            .with("appearance.background_color", Json::str("#f4f0e6"))
            .unwrap();
        let t = Theme::from_settings(&s, true);
        assert!(contrast(t.text, t.top) >= 7.0);
        assert!(luminance(t.text) < 0.1);
        assert!(contrast(t.accent, t.top) >= 3.0);
    }

    #[test]
    fn backdrop_gradient_rows_follow_theme() {
        let s = Settings::default();
        let t = Theme::from_settings(&s, true);
        let mut b = Backdrop::default();
        let mut px = vec![0u32; 4 * 10];
        b.fill(&mut px, 4, 10, &t, &s);
        assert_eq!(unpack(px[0]), Color::rgb(t.top.r, t.top.g, t.top.b));
        assert_eq!(b.at(3, 9, 4), Some(unpack(px[39])));
        assert!(!b.is_image());
        // Papel de parede inexistente cai no degradê.
        let s = s
            .with("appearance.background", Json::str("image"))
            .unwrap()
            .with("appearance.wallpaper", Json::str("C:/nao/existe.png"))
            .unwrap();
        b.fill(&mut px, 4, 10, &t, &s);
        assert!(!b.is_image());
    }
}
