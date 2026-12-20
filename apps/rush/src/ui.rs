//! Interface do navegador ("chrome"), inspirada na filosofia do Zen:
//! abas verticais numa barra lateral, quase nenhum ornamento, a página num
//! cartão com cantos arredondados, ícones vetoriais animados (`crate::icons`,
//! estado em `crate::hud`) e um modo compacto que esconde a barra.
//!
//! Tudo é desenhado pelo próprio rasterizador do Rush, sem toolkit de UI.

use rush_gfx::{Color, FontSpec, GlyphSource, Rect, TextMeasurer};
use rush_paint::Canvas;
use rush_text::Fonts;

pub const SIDEBAR_W: f32 = 244.0;
pub const GAP: f32 = 8.0;
pub const CARD_RADIUS: f32 = 10.0;
const TAB_H: f32 = 34.0;
const TAB_GAP: f32 = 2.0;
const TABS_TOP: f32 = 100.0;

#[derive(Clone, Copy)]
pub struct Theme {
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
}

pub const THEME: Theme = Theme {
    top: Color::hex(0x201d2b),
    bottom: Color::hex(0x141319),
    text: Color::hex(0xebe8f4),
    dim: Color::hex(0x9d99ae),
    hover: Color::rgba(255, 255, 255, 14),
    active: Color::rgba(255, 255, 255, 28),
    accent: Color::hex(0xa58cf6),
    field: Color::rgba(255, 255, 255, 15),
    field_focus: Color::rgba(255, 255, 255, 26),
    outline: Color::rgba(255, 255, 255, 20),
};

impl Theme {
    /// Cor do fundo da janela (degradê vertical) na linha `y` de `h`.
    pub fn frame_at(&self, y: f32, h: f32) -> Color {
        let t = (y / h.max(1.0)).clamp(0.0, 1.0);
        lerp_color(self.top, self.bottom, t)
    }
}

#[inline]
pub fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color::rgba(l(a.r, b.r), l(a.g, b.g), l(a.b, b.b), l(a.a, b.a))
}

/// Posições de todos os elementos da interface, em px lógicos.
pub struct Geom {
    pub panel: Option<Rect>,
    pub logo: Rect,
    pub back: Rect,
    pub forward: Rect,
    pub reload: Rect,
    pub compact: Rect,
    pub url: Rect,
    pub bookmark: Rect,
    pub tabs: Vec<Rect>,
    pub new_tab: Rect,
    pub card: Rect,
    pub footer_y: f32,
}

impl Geom {
    pub fn new(w: f32, h: f32, tab_count: usize, compact: bool, peek: bool) -> Geom {
        let ox = if compact { 6.0 } else { 0.0 };
        let left = ox + 10.0;
        let right = ox + SIDEBAR_W - 8.0;
        let iw = right - left;
        let btn = |i: f32| Rect::new(left + 28.0 + i * 30.0, 10.0, 28.0, 28.0);
        let url = Rect::new(left, 46.0, iw, 38.0);
        let bookmark = Rect::new(url.right() - 30.0, url.y + 6.0, 26.0, 26.0);
        let tabs: Vec<Rect> = (0..tab_count)
            .map(|i| Rect::new(left, TABS_TOP + i as f32 * (TAB_H + TAB_GAP), iw, TAB_H))
            .collect();
        let new_tab_y = TABS_TOP + tab_count as f32 * (TAB_H + TAB_GAP);
        let card = if compact {
            Rect::new(GAP, GAP, w - 2.0 * GAP, h - 2.0 * GAP)
        } else {
            Rect::new(SIDEBAR_W, GAP, w - SIDEBAR_W - GAP, h - 2.0 * GAP)
        };
        let panel = match (compact, peek) {
            (false, _) => Some(Rect::new(0.0, 0.0, SIDEBAR_W, h)),
            (true, true) => Some(Rect::new(ox, GAP, SIDEBAR_W - 4.0, h - 2.0 * GAP)),
            (true, false) => None,
        };
        Geom {
            panel,
            logo: Rect::new(left + 2.0, 13.0, 22.0, 22.0),
            back: btn(0.0),
            forward: btn(1.0),
            reload: btn(2.0),
            compact: Rect::new(right - 28.0, 10.0, 28.0, 28.0),
            url,
            bookmark,
            tabs,
            new_tab: Rect::new(left, new_tab_y, iw, TAB_H),
            card: Rect::new(card.x, card.y, card.w.max(1.0), card.h.max(1.0)),
            footer_y: h - 16.0,
        }
    }
}

impl Geom {
    /// Desloca a barra lateral (painel, botões, campo e abas) em `dx` px
    /// lógicos, sem mexer no cartão: a barra entrando e saindo no modo
    /// compacto.
    pub fn shift_sidebar(&mut self, dx: f32) {
        if dx == 0.0 {
            return;
        }
        let m = |r: &mut Rect| *r = r.translate(dx, 0.0);
        if let Some(p) = self.panel.as_mut() {
            m(p);
        }
        for r in [
            &mut self.logo,
            &mut self.back,
            &mut self.forward,
            &mut self.reload,
            &mut self.compact,
            &mut self.url,
            &mut self.bookmark,
            &mut self.new_tab,
        ] {
            m(r);
        }
        for r in &mut self.tabs {
            m(r);
        }
    }
}

/// Atalho de desenho em coordenadas lógicas.
pub struct Painter<'c, 'b> {
    pub c: &'c mut Canvas<'b>,
    pub s: f32,
    pub fonts: &'c Fonts,
}

impl Painter<'_, '_> {
    fn r(&self, r: Rect) -> Rect {
        Rect::new(r.x * self.s, r.y * self.s, r.w * self.s, r.h * self.s)
    }

    pub fn rect(&mut self, r: Rect, c: Color) {
        let r = self.r(r);
        self.c.fill_rect(r, c);
    }

    pub fn rrect(&mut self, r: Rect, radius: f32, c: Color) {
        let r = self.r(r);
        self.c.fill_round_rect(r, radius * self.s, c);
    }

    pub fn text(&mut self, x: f32, baseline: f32, t: &str, f: FontSpec, c: Color) {
        let fonts: &dyn GlyphSource = self.fonts;
        self.c.draw_text(
            fonts,
            x * self.s,
            baseline * self.s,
            t,
            &f.scaled(self.s),
            c,
        );
    }

    pub fn measure(&self, t: &str, f: FontSpec) -> f32 {
        self.fonts.advance(t, &f)
    }

    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), w: f32, c: Color) {
        let s = self.s;
        self.c
            .stroke_line((a.0 * s, a.1 * s), (b.0 * s, b.1 * s), w * s, c);
    }

    /// Polilinha com junções redondas (sem somar alfa nos vértices).
    #[allow(dead_code)]
    pub fn polyline(&mut self, pts: &[(f32, f32)], w: f32, c: Color) {
        let mut path = rush_paint::Path::new();
        path.polyline(pts, false);
        let m = rush_gfx::Affine::scale(self.s, self.s);
        self.c.stroke_path(&path, &m, w * self.s, c);
    }

    #[allow(dead_code)]
    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Color) {
        self.c.fill_circle(cx * self.s, cy * self.s, r * self.s, c);
    }

    /// Retângulo arredondado apenas contornado.
    #[allow(dead_code)]
    pub fn stroke_rrect(&mut self, r: Rect, radius: f32, w: f32, c: Color) {
        let mut path = rush_paint::Path::new();
        path.round_rect(r, radius);
        let m = rush_gfx::Affine::scale(self.s, self.s);
        self.c.stroke_path(&path, &m, w * self.s, c);
    }

    /// Texto cortado com reticências para caber em `max_w`.
    pub fn ellipsize(&self, t: &str, f: FontSpec, max_w: f32) -> String {
        if self.measure(t, f) <= max_w {
            return t.to_string();
        }
        let ell = self.measure("…", f);
        let mut out = String::new();
        let mut w = 0.0;
        for ch in t.chars() {
            let cw = self.measure(ch.encode_utf8(&mut [0u8; 4]), f);
            if w + cw + ell > max_w {
                break;
            }
            out.push(ch);
            w += cw;
        }
        out.push('…');
        out
    }

    /// Texto centralizado verticalmente numa caixa.
    pub fn text_in(&mut self, r: Rect, x: f32, t: &str, f: FontSpec, c: Color) {
        let lm = self.fonts.line_metrics(&f);
        let baseline = r.y + (r.h + lm.ascent - lm.descent) / 2.0;
        self.text(x, baseline, t, f, c);
    }
}

// ------------------------------------------------------------------ detalhes

/// Barra de carregamento deslizante discreta no rodapé da barra de endereço.
pub fn draw_loading_bar(p: &mut Painter, url: Rect, phase: f32, accent: Color) {
    let bar_w = url.w * 0.34;
    let track_w = (url.w - 16.0).max(1.0);
    let pos = phase * (track_w + bar_w) - bar_w;
    let x0 = (url.x + 8.0 + pos).max(url.x + 8.0);
    let x1 = (url.x + 8.0 + pos + bar_w).min(url.right() - 8.0);
    if x1 > x0 {
        p.rrect(Rect::new(x0, url.bottom() - 2.5, x1 - x0, 2.0), 1.0, accent);
    }
}

/// "Favicon" provisório: inicial do domínio sobre uma cor derivada do nome.
#[allow(dead_code)]
pub fn site_badge(p: &mut Painter, x: f32, cy: f32, host: &str) {
    site_badge_alpha(p, x, cy, host, 1.0);
}

/// [`site_badge`] com opacidade (abas surgindo e fechando).
pub fn site_badge_alpha(p: &mut Painter, x: f32, cy: f32, host: &str, alpha: f32) {
    const PALETTE: [u32; 6] = [0x8b7cf6, 0x5fa8f5, 0x48c3a4, 0xf0a35e, 0xe9739a, 0x9aa4b8];
    let h = host
        .bytes()
        .fold(5381u32, |a, b| a.wrapping_mul(33) ^ b as u32);
    let color = Color::hex(PALETTE[(h % 6) as usize]).fade(alpha);
    let r = Rect::new(x, cy - 8.0, 16.0, 16.0);
    p.rrect(r, 5.0, color);
    let letter: String = host
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('•')
        .to_uppercase()
        .collect();
    let f = FontSpec::new(10.0).bold();
    let w = p.measure(&letter, f);
    p.text_in(
        r,
        x + (16.0 - w) / 2.0,
        &letter,
        f,
        Color::WHITE.fade(alpha),
    );
}
