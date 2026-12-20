//! Interface do navegador ("chrome"), inspirada na filosofia do Zen:
//! abas verticais numa barra lateral, quase nenhum ornamento, a página num
//! cartão com cantos arredondados, ícones vetoriais suaves com micro-animações
//! e um modo compacto que esconde a barra.
//!
//! Tudo é desenhado pelo próprio rasterizador do Rush, sem toolkit de UI.

use std::time::Instant;

use rush_gfx::{Color, FontSpec, GlyphSource, Rect, TextMeasurer};
use rush_paint::Canvas;
use rush_text::Fonts;

/// Valores padrão (as configurações podem mudar todos; ver [`Metrics`]).
pub const SIDEBAR_W: f32 = 244.0;
pub const GAP: f32 = 8.0;
pub const CARD_RADIUS: f32 = 10.0;

/// Medidas da interface derivadas das configurações (largura e lado da
/// barra, densidade, raio do cartão, fonte, botões visíveis).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub sidebar_w: f32,
    pub right: bool,
    pub gap: f32,
    pub card_radius: f32,
    pub tab_h: f32,
    pub tab_gap: f32,
    pub url_h: f32,
    /// Tamanho base da fonte da interface (13 é o normal).
    pub font: f32,
    pub show_home: bool,
    pub show_bookmark: bool,
    pub show_downloads: bool,
}

impl Default for Metrics {
    fn default() -> Self {
        Metrics {
            sidebar_w: SIDEBAR_W,
            right: false,
            gap: GAP,
            card_radius: CARD_RADIUS,
            tab_h: 34.0,
            tab_gap: 2.0,
            url_h: 38.0,
            font: 13.0,
            show_home: false,
            show_bookmark: true,
            show_downloads: true,
        }
    }
}

impl Metrics {
    pub fn from_settings(s: &crate::settings::Settings) -> Metrics {
        use crate::settings::{Density, SidebarSide};
        let a = &s.appearance;
        let (tab_h, tab_gap, url_h) = match a.density {
            Density::Compact => (28.0, 1.0, 32.0),
            Density::Normal => (34.0, 2.0, 38.0),
            Density::Spacious => (40.0, 4.0, 42.0),
        };
        Metrics {
            sidebar_w: a.sidebar_width as f32,
            right: a.sidebar_side == SidebarSide::Right,
            gap: GAP,
            card_radius: a.card_radius as f32,
            tab_h,
            tab_gap,
            url_h,
            font: a.ui_font_size as f32,
            show_home: a.show_home_button,
            show_bookmark: a.show_bookmark_button,
            show_downloads: a.show_downloads_button,
        }
    }

    /// Fonte da interface em escala com o tamanho escolhido (`base` é o
    /// tamanho pensado para 13 px).
    pub fn font(&self, base: f32) -> FontSpec {
        FontSpec::new((base * self.font / 13.0 * 2.0).round() / 2.0)
    }

    /// O mouse em `x` abre (ou mantém aberta) a barra flutuante do modo
    /// compacto.
    pub fn peek_zone(&self, x: f32, w: f32, peeking: bool) -> bool {
        let reach = if peeking { self.sidebar_w + 12.0 } else { 8.0 };
        if self.right {
            x > w - reach
        } else {
            x < reach
        }
    }
}

#[inline]
pub fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color::rgba(l(a.r, b.r), l(a.g, b.g), l(a.b, b.b), l(a.a, b.a))
}

/// Estado das micro-animações da interface (custo zero quando paradas).
pub struct UiAnim {
    pub back: f32,
    pub forward: f32,
    pub reload: f32,
    pub compact: f32,
    pub new_tab: f32,
    pub bookmark: f32,
    pub reload_spin: f32,
    pub star_pop: f32,
    pub load_phase: f32,
    last: Instant,
}

impl Default for UiAnim {
    fn default() -> Self {
        Self {
            back: 0.0,
            forward: 0.0,
            reload: 0.0,
            compact: 0.0,
            new_tab: 0.0,
            bookmark: 0.0,
            reload_spin: 0.0,
            star_pop: 0.0,
            load_phase: 0.0,
            last: Instant::now(),
        }
    }
}

/// Qual botão de ícone está sob o mouse no momento (para suavizar transições).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IconHover {
    None,
    Back,
    Forward,
    Reload,
    Compact,
    NewTab,
    Bookmark,
}

impl UiAnim {
    pub fn trigger_reload_spin(&mut self) {
        self.reload_spin = std::f32::consts::TAU;
        self.last = Instant::now();
    }

    pub fn trigger_star_pop(&mut self) {
        self.star_pop = 1.0;
        self.last = Instant::now();
    }

    /// Avança as animações pelo tempo decorrido. Devolve `true` se ainda há
    /// movimento em curso (a janela deve pedir o próximo quadro).
    pub fn tick(&mut self, hover: IconHover, loading: bool) -> bool {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        self.last = now;
        let k = 1.0 - (-16.0 * dt).exp();
        let mut active = false;

        let mut step = |val: &mut f32, target: f32| {
            let diff = target - *val;
            if diff.abs() < 0.004 {
                *val = target;
            } else {
                *val += diff * k;
                active = true;
            }
        };

        step(
            &mut self.back,
            if hover == IconHover::Back { 1.0 } else { 0.0 },
        );
        step(
            &mut self.forward,
            if hover == IconHover::Forward {
                1.0
            } else {
                0.0
            },
        );
        step(
            &mut self.reload,
            if hover == IconHover::Reload { 1.0 } else { 0.0 },
        );
        step(
            &mut self.compact,
            if hover == IconHover::Compact {
                1.0
            } else {
                0.0
            },
        );
        step(
            &mut self.new_tab,
            if hover == IconHover::NewTab { 1.0 } else { 0.0 },
        );
        step(
            &mut self.bookmark,
            if hover == IconHover::Bookmark {
                1.0
            } else {
                0.0
            },
        );

        if self.reload_spin > 0.01 {
            self.reload_spin *= 1.0 - (9.0 * dt).min(0.9);
            if self.reload_spin <= 0.02 {
                self.reload_spin = 0.0;
            } else {
                active = true;
            }
        }
        if self.star_pop > 0.005 {
            self.star_pop = (self.star_pop - dt * 3.4).max(0.0);
            if self.star_pop > 0.005 {
                active = true;
            }
        }
        if loading {
            self.load_phase = (self.load_phase + dt * 0.85) % 1.0;
            active = true;
        } else {
            self.load_phase = 0.0;
        }
        active
    }

    pub fn needs_frame(&self, hover: IconHover, loading: bool) -> bool {
        if loading || self.reload_spin > 0.01 || self.star_pop > 0.005 {
            return true;
        }
        let check = |v: f32, on: bool| (v - if on { 1.0 } else { 0.0 }).abs() >= 0.004;
        check(self.back, hover == IconHover::Back)
            || check(self.forward, hover == IconHover::Forward)
            || check(self.reload, hover == IconHover::Reload)
            || check(self.compact, hover == IconHover::Compact)
            || check(self.new_tab, hover == IconHover::NewTab)
            || check(self.bookmark, hover == IconHover::Bookmark)
    }
}

/// Posições de todos os elementos da interface, em px lógicos.
pub struct Geom {
    pub panel: Option<Rect>,
    pub logo: Rect,
    pub back: Rect,
    pub forward: Rect,
    pub reload: Rect,
    /// Botão "página inicial" (se ligado nas configurações).
    pub home: Option<Rect>,
    pub compact: Rect,
    pub url: Rect,
    pub bookmark: Rect,
    pub tabs: Vec<Rect>,
    pub new_tab: Rect,
    /// Botões do rodapé da barra: configurações e downloads.
    pub settings: Rect,
    pub downloads: Option<Rect>,
    pub card: Rect,
    pub footer_y: f32,
    pub m: Metrics,
}

impl Geom {
    pub fn new(w: f32, h: f32, tab_count: usize, compact: bool, peek: bool, m: &Metrics) -> Geom {
        let sw = m.sidebar_w;
        let gap = m.gap;
        let ox = if compact { 6.0 } else { 0.0 };
        // Faixa da barra (mesmo escondida no modo compacto: a geometria
        // vale para quando ela aparecer).
        let bar = if m.right {
            if compact {
                Rect::new(w - ox - (sw - 4.0), gap, sw - 4.0, h - 2.0 * gap)
            } else {
                Rect::new(w - sw, 0.0, sw, h)
            }
        } else if compact {
            Rect::new(ox, gap, sw - 4.0, h - 2.0 * gap)
        } else {
            Rect::new(0.0, 0.0, sw, h)
        };
        let (left, right) = if m.right {
            (bar.x + 8.0, bar.right() - if compact { 6.0 } else { 10.0 })
        } else {
            (bar.x + 10.0, bar.right() - if compact { 4.0 } else { 8.0 })
        };
        let iw = right - left;
        let btn = |i: f32| Rect::new(left + 28.0 + i * 30.0, 10.0, 28.0, 28.0);
        let url = Rect::new(left, 46.0, iw, m.url_h);
        let bookmark = Rect::new(
            url.right() - 30.0,
            url.y + (m.url_h - 26.0) / 2.0,
            26.0,
            26.0,
        );
        let tabs_top = url.bottom() + 16.0;
        let step = m.tab_h + m.tab_gap;
        let tabs: Vec<Rect> = (0..tab_count)
            .map(|i| Rect::new(left, tabs_top + i as f32 * step, iw, m.tab_h))
            .collect();
        let new_tab_y = tabs_top + tab_count as f32 * step;
        let card = match (compact, m.right) {
            (true, _) => Rect::new(gap, gap, w - 2.0 * gap, h - 2.0 * gap),
            (false, false) => Rect::new(sw, gap, w - sw - gap, h - 2.0 * gap),
            (false, true) => Rect::new(gap, gap, w - sw - gap, h - 2.0 * gap),
        };
        let panel = match (compact, peek) {
            (false, _) | (true, true) => Some(bar),
            (true, false) => None,
        };
        let foot = h - if compact { 66.0 } else { 58.0 };
        Geom {
            panel,
            logo: Rect::new(left + 2.0, 13.0, 22.0, 22.0),
            back: btn(0.0),
            forward: btn(1.0),
            reload: btn(2.0),
            home: m.show_home.then(|| btn(3.0)),
            compact: Rect::new(right - 28.0, 10.0, 28.0, 28.0),
            url,
            bookmark,
            tabs,
            new_tab: Rect::new(left, new_tab_y, iw, m.tab_h),
            settings: Rect::new(left, foot, 28.0, 28.0),
            downloads: m
                .show_downloads
                .then(|| Rect::new(left + 30.0, foot, 28.0, 28.0)),
            card: Rect::new(card.x, card.y, card.w.max(1.0), card.h.max(1.0)),
            footer_y: h - if compact { 24.0 } else { 16.0 },
            m: *m,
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

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Color) {
        self.c.fill_circle(cx * self.s, cy * self.s, r * self.s, c);
    }

    /// Retângulo arredondado apenas contornado (para ícones estilo Lucide/Zen).
    pub fn stroke_rrect(&mut self, r: Rect, radius: f32, w: f32, c: Color) {
        let rad = radius.min(r.w / 2.0).min(r.h / 2.0);
        let mut pts = Vec::with_capacity(21);
        let corners = [
            (r.right() - rad, r.y + rad, -90.0f32, 0.0f32),
            (r.right() - rad, r.bottom() - rad, 0.0, 90.0),
            (r.x + rad, r.bottom() - rad, 90.0, 180.0),
            (r.x + rad, r.y + rad, 180.0, 270.0),
        ];
        for (cx, cy, a0, a1) in corners {
            for step in 0..=4 {
                let a = (a0 + (a1 - a0) * (step as f32 / 4.0)).to_radians();
                pts.push((cx + rad * a.cos(), cy + rad * a.sin()));
            }
        }
        if let Some(&first) = pts.first() {
            pts.push(first);
        }
        self.polyline(&pts, w, c);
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

// ------------------------------------------------------------------ ícones Zen animados

/// Fundo de pílula suave que aparece gradualmente no hover (`t` em 0..1).
pub fn anim_hover_bg(p: &mut Painter, r: Rect, t: f32) {
    if t <= 0.01 {
        return;
    }
    let alpha = (t * 22.0).round() as u8;
    let tint = crate::theme::current().tint;
    p.rrect(r, 8.0, Color::rgba(tint.r, tint.g, tint.b, alpha));
}

pub fn icon_back(p: &mut Painter, r: Rect, c: Color, hover_t: f32) {
    let dx = -2.0 * hover_t;
    let (cx, cy) = (r.x + r.w / 2.0 + dx, r.y + r.h / 2.0);
    let col = lerp_color(c, crate::theme::current().text, hover_t * 0.35);
    // Haste horizontal + ponta suave estilo Lucide ArrowLeft.
    p.line((cx - 4.5, cy), (cx + 5.0, cy), 1.65, col);
    p.polyline(
        &[(cx - 0.5, cy - 4.5), (cx - 5.0, cy), (cx - 0.5, cy + 4.5)],
        1.65,
        col,
    );
}

pub fn icon_forward(p: &mut Painter, r: Rect, c: Color, hover_t: f32) {
    let dx = 2.0 * hover_t;
    let (cx, cy) = (r.x + r.w / 2.0 + dx, r.y + r.h / 2.0);
    let col = lerp_color(c, crate::theme::current().text, hover_t * 0.35);
    p.line((cx - 5.0, cy), (cx + 4.5, cy), 1.65, col);
    p.polyline(
        &[(cx + 0.5, cy - 4.5), (cx + 5.0, cy), (cx + 0.5, cy + 4.5)],
        1.65,
        col,
    );
}

pub fn icon_reload(p: &mut Painter, r: Rect, c: Color, spin: f32, hover_t: f32) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let col = lerp_color(c, crate::theme::current().accent, hover_t * 0.45);
    let rad = 5.4;
    let rot = -spin + hover_t * 0.65;
    let pts: Vec<(f32, f32)> = (0..=20)
        .map(|i| {
            let a = (-55.0f32 + i as f32 * (285.0 / 20.0)).to_radians() + rot;
            (cx + rad * a.cos(), cy + rad * a.sin())
        })
        .collect();
    p.polyline(&pts, 1.65, col);
    // Seta acompanhando a rotação na ponta do arco.
    let a0 = (-55.0f32).to_radians() + rot;
    let (ex, ey) = (cx + rad * a0.cos(), cy + rad * a0.sin());
    let tx = -a0.sin();
    let ty = a0.cos();
    let rx = a0.cos();
    let ry = a0.sin();
    let head = 3.6;
    p.polyline(
        &[
            (ex - tx * head - rx * 1.4, ey - ty * head - ry * 1.4),
            (ex, ey),
            (ex - tx * 0.5 + rx * head, ey - ty * 0.5 + ry * head),
        ],
        1.65,
        col,
    );
}

pub fn icon_stop(p: &mut Painter, r: Rect, c: Color, phase: f32) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    // Anel giratório discreto ao redor do X enquanto carrega.
    let rad = 8.0;
    let start = phase * std::f32::consts::TAU;
    let arc: Vec<(f32, f32)> = (0..=10)
        .map(|i| {
            let a = start + (i as f32 / 10.0) * 1.9;
            (cx + rad * a.cos(), cy + rad * a.sin())
        })
        .collect();
    p.polyline(&arc, 1.4, crate::theme::current().accent.with_alpha(190));
    icon_close(p, r, 3.8, c);
}

pub fn icon_close(p: &mut Painter, r: Rect, k: f32, c: Color) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    p.line((cx - k, cy - k), (cx + k, cy + k), 1.55, c);
    p.line((cx - k, cy + k), (cx + k, cy - k), 1.55, c);
}

pub fn icon_plus(p: &mut Painter, cx: f32, cy: f32, c: Color, hover_t: f32) {
    let col = lerp_color(c, crate::theme::current().accent, hover_t * 0.75);
    let ang = hover_t * std::f32::consts::FRAC_PI_2;
    let k = 5.2;
    let (ca, sa) = (ang.cos() * k, ang.sin() * k);
    p.line((cx - ca, cy - sa), (cx + ca, cy + sa), 1.65, col);
    p.line((cx + sa, cy - ca), (cx - sa, cy + ca), 1.65, col);
}

pub fn icon_sidebar(p: &mut Painter, r: Rect, c: Color, compact: bool, hover_t: f32) {
    let col = lerp_color(c, crate::theme::current().text, hover_t * 0.7);
    let box_r = Rect::new(r.x + 6.0, r.y + 7.5, r.w - 12.0, r.h - 15.0);
    p.stroke_rrect(box_r, 3.0, 1.45, col);
    // Painel lateral interno desliza suavemente no hover/alternância.
    let base = if compact { 3.2 } else { 5.4 };
    let shift = if compact { 1.6 } else { -1.4 } * hover_t;
    let div_x = box_r.x + base + shift;
    p.rrect(
        Rect::new(
            box_r.x + 1.5,
            box_r.y + 1.5,
            (div_x - box_r.x - 2.0).max(1.5),
            box_r.h - 3.0,
        ),
        1.5,
        crate::theme::current()
            .accent
            .with_alpha((85.0 + hover_t * 95.0) as u8),
    );
    p.line(
        (div_x, box_r.y + 0.5),
        (div_x, box_r.bottom() - 0.5),
        1.35,
        col,
    );
}

/// Estrela de favorito com salto elástico ao favoritar (`pop_t` em 0..1).
pub fn icon_star(p: &mut Painter, r: Rect, active: bool, hover_t: f32, pop_t: f32) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let bounce = 1.0 + 0.28 * (pop_t * std::f32::consts::PI).sin();
    let outer = 5.8 * bounce;
    let inner = 2.6 * bounce;
    let mut pts = Vec::with_capacity(11);
    for i in 0..=10 {
        let rad = if i % 2 == 0 { outer } else { inner };
        let a = (-90.0f32 + i as f32 * 36.0).to_radians();
        pts.push((cx + rad * a.cos(), cy + rad * a.sin()));
    }
    let gold = Color::hex(0xf5c451);
    if active {
        // Núcleo preenchido + contorno dourado brilhante.
        p.circle(cx, cy, inner * 1.15, gold.with_alpha(230));
        for i in (0..10).step_by(2) {
            p.line((cx, cy), pts[i], 2.1 * bounce, gold);
        }
        p.polyline(&pts, 1.45, gold);
    } else {
        let col = lerp_color(crate::theme::current().dim, gold, hover_t * 0.8);
        p.polyline(&pts, 1.45, col);
    }
}

/// Cadeado suave para conexões HTTPS.
pub fn icon_lock(p: &mut Painter, x: f32, cy: f32, c: Color) {
    let body = Rect::new(x, cy - 1.0, 8.6, 6.6);
    p.rrect(body, 2.0, c);
    let shackle: Vec<(f32, f32)> = (0..=8)
        .map(|i| {
            let a = (180.0f32 + i as f32 * (180.0 / 8.0)).to_radians();
            (x + 4.3 + 2.5 * a.cos(), cy - 1.2 + 3.2 * a.sin())
        })
        .collect();
    p.polyline(&shackle, 1.3, c);
}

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
