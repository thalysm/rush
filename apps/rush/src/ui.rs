//! Interface do navegador ("chrome"), inspirada na filosofia do Zen:
//! abas verticais numa barra lateral, quase nenhum ornamento, a página num
//! cartão com cantos arredondados e um modo compacto que esconde a barra.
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
        let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Color::rgb(
            l(self.top.r, self.bottom.r),
            l(self.top.g, self.bottom.g),
            l(self.top.b, self.bottom.b),
        )
    }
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
            url: Rect::new(left, 46.0, iw, 38.0),
            tabs,
            new_tab: Rect::new(left, new_tab_y, iw, TAB_H),
            card: Rect::new(card.x, card.y, card.w.max(1.0), card.h.max(1.0)),
            footer_y: h - 16.0,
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

    pub fn polyline(&mut self, pts: &[(f32, f32)], w: f32, c: Color) {
        for seg in pts.windows(2) {
            self.line(seg[0], seg[1], w, c);
        }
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

// ------------------------------------------------------------------ ícones

pub fn icon_back(p: &mut Painter, r: Rect, c: Color) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    p.polyline(
        &[(cx + 2.5, cy - 5.5), (cx - 3.0, cy), (cx + 2.5, cy + 5.5)],
        1.7,
        c,
    );
}

pub fn icon_forward(p: &mut Painter, r: Rect, c: Color) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    p.polyline(
        &[(cx - 2.5, cy - 5.5), (cx + 3.0, cy), (cx - 2.5, cy + 5.5)],
        1.7,
        c,
    );
}

pub fn icon_reload(p: &mut Painter, r: Rect, c: Color) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let rad = 5.5;
    let pts: Vec<(f32, f32)> = (0..=16)
        .map(|i| {
            let a = (-60.0f32 + i as f32 * (280.0 / 16.0)).to_radians();
            (cx + rad * a.cos(), cy + rad * a.sin())
        })
        .collect();
    p.polyline(&pts, 1.6, c);
    let (ex, ey) = pts[0];
    p.polyline(
        &[(ex - 4.0, ey - 0.5), (ex, ey), (ex + 0.5, ey + 4.0)],
        1.6,
        c,
    );
}

pub fn icon_stop(p: &mut Painter, r: Rect, c: Color) {
    icon_close(p, r, 4.5, c);
}

pub fn icon_close(p: &mut Painter, r: Rect, k: f32, c: Color) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    p.line((cx - k, cy - k), (cx + k, cy + k), 1.5, c);
    p.line((cx - k, cy + k), (cx + k, cy - k), 1.5, c);
}

pub fn icon_plus(p: &mut Painter, cx: f32, cy: f32, c: Color) {
    p.line((cx - 5.5, cy), (cx + 5.5, cy), 1.5, c);
    p.line((cx, cy - 5.5), (cx, cy + 5.5), 1.5, c);
}

pub fn icon_sidebar(p: &mut Painter, r: Rect, c: Color) {
    let (x0, y0) = (r.x + 7.0, r.y + 8.0);
    let (x1, y1) = (r.right() - 7.0, r.bottom() - 8.0);
    p.polyline(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)], 1.4, c);
    p.line((x0 + 5.0, y0), (x0 + 5.0, y1), 1.4, c);
}

/// "Favicon" provisório: inicial do domínio sobre uma cor derivada do nome.
pub fn site_badge(p: &mut Painter, x: f32, cy: f32, host: &str) {
    const PALETTE: [u32; 6] = [0x8b7cf6, 0x5fa8f5, 0x48c3a4, 0xf0a35e, 0xe9739a, 0x9aa4b8];
    let h = host
        .bytes()
        .fold(5381u32, |a, b| a.wrapping_mul(33) ^ b as u32);
    let color = Color::hex(PALETTE[(h % 6) as usize]);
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
    p.text_in(r, x + (16.0 - w) / 2.0, &letter, f, Color::WHITE);
}
