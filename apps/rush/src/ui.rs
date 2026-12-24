//! Interface do navegador ("chrome"), inspirada na filosofia do Zen:
//! abas verticais numa barra lateral, quase nenhum ornamento, a página num
//! cartão com cantos arredondados, ícones vetoriais animados (`crate::icons`,
//! estado em `crate::hud`) e um modo compacto que esconde a barra.
//!
//! Tudo é desenhado pelo próprio rasterizador do Rush, sem toolkit de UI.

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
    /// Linha de medições embaixo dos botões do rodapé.
    pub show_stats: bool,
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
            show_stats: false,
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
            show_stats: s.performance.show_stats,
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

/// Posições de todos os elementos da interface, em px lógicos.
#[derive(Clone, Debug)]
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
    /// Onde as abas comuns começam (a divisa com as fixadas).
    pub split: f32,
    /// Onde a lista de abas acaba, com a rolagem (pode sair da faixa).
    pub list_end: f32,
    /// O ponto mais baixo em que "Nova aba" pode ficar.
    pub dock: f32,
    /// Faixa rolável das abas (`None`: tudo cabe; ver `crate::strip`).
    pub strip: Option<crate::strip::Strip>,
    /// Botões do rodapé da barra: configurações e downloads.
    pub settings: Rect,
    pub downloads: Option<Rect>,
    pub card: Rect,
    /// Espaço da página: o cartão, ou o que sobra em volta da tela imitada
    /// no modo responsivo.
    pub stage: Rect,
    /// Painel das ferramentas de desenvolvedor encaixado no cartão.
    pub devtools: Option<Rect>,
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
        let (left, right) = match (compact, m.right) {
            // Flutuando, a barra tem borda dos dois lados.
            (true, _) => (bar.x + 8.0, bar.right() - 8.0),
            (false, true) => (bar.x + 8.0, bar.right() - 10.0),
            (false, false) => (bar.x + 10.0, bar.right() - 8.0),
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
        let foot = h - if compact { 46.0 } else { 38.0 } - if m.show_stats { 20.0 } else { 0.0 };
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
            split: tabs_top,
            list_end: new_tab_y,
            dock: f32::INFINITY,
            strip: None,
            settings: Rect::new(left, foot, 28.0, 28.0),
            downloads: m
                .show_downloads
                .then(|| Rect::new(left + 30.0, foot, 28.0, 28.0)),
            card: Rect::new(card.x, card.y, card.w.max(1.0), card.h.max(1.0)),
            stage: Rect::new(card.x, card.y, card.w.max(1.0), card.h.max(1.0)),
            devtools: None,
            footer_y: h - if compact { 24.0 } else { 16.0 },
            m: *m,
        }
    }
}

impl Geom {
    /// Quanto a lista de abas está rolada.
    pub fn list_scroll(&self) -> f32 {
        self.strip.map_or(0.0, |s| s.scroll)
    }

    /// Faixa em que uma aba aparece (`None`: não é recortada).
    pub fn tab_view(&self, pinned: bool) -> Option<Rect> {
        self.strip.filter(|s| s.pins || !pinned).map(|s| s.view)
    }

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
            &mut self.settings,
        ] {
            m(r);
        }
        for r in [self.home.as_mut(), self.downloads.as_mut()]
            .into_iter()
            .flatten()
        {
            m(r);
        }
        for r in &mut self.tabs {
            m(r);
        }
        if let Some(s) = self.strip.as_mut() {
            m(&mut s.view);
        }
    }
}

/// Barra fina de uma lista que rola na barra lateral.
pub fn paint_thumb(p: &mut Painter, s: &crate::strip::Strip, moving: bool) {
    let Some(r) = s.thumb() else { return };
    let th = crate::theme::current();
    p.rrect(r, 1.5, th.dim.with_alpha(if moving { 170 } else { 90 }));
    // Há mais abaixo: um fio separa a lista do que está preso.
    if s.scroll < s.max() - 1.0 {
        let y = s.view.bottom();
        p.rect(
            Rect::new(s.view.x + 8.0, y, s.view.w - 16.0, 1.0),
            th.outline,
        );
    }
}

/// Atalho de desenho em coordenadas lógicas.
pub struct Painter<'c, 'b> {
    pub c: &'c mut Canvas<'b>,
    pub s: f32,
    pub fonts: &'c Fonts,
}

impl Painter<'_, '_> {
    /// Recorta em `r` (lógico) dentro do recorte atual; devolve o anterior,
    /// para [`Painter::unclip`].
    pub fn clip_to(&mut self, r: Rect) -> Rect {
        let c = self.c.clip();
        let old = Rect::new(
            c.x0 as f32,
            c.y0 as f32,
            (c.x1 - c.x0) as f32,
            (c.y1 - c.y0) as f32,
        );
        let r = self.r(r);
        self.c.set_clip(r.intersect(&old));
        old
    }

    pub fn unclip(&mut self, old: Rect) {
        self.c.set_clip(old);
    }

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

/// Linha de carregamento no topo da página.
pub fn draw_page_progress(p: &mut Painter, card: Rect, phase: f32, accent: Color) {
    let bar = card.w * 0.3;
    let x = card.x + phase * (card.w + bar) - bar;
    p.rrect(
        Rect::new(card.x, card.y, card.w, 3.0),
        0.0,
        accent.fade(0.18),
    );
    let x0 = x.max(card.x);
    let x1 = (x + bar).min(card.right());
    if x1 > x0 {
        p.rrect(Rect::new(x0, card.y, x1 - x0, 3.0), 1.5, accent);
    }
}

/// Ícone do site; enquanto não se conhece, a inicial do domínio sobre uma cor
/// derivada do nome.
#[allow(dead_code)]
pub fn site_badge(p: &mut Painter, x: f32, cy: f32, host: &str) {
    site_badge_alpha(p, x, cy, host, 1.0);
}

/// [`site_badge`] com opacidade (abas surgindo e fechando).
pub fn site_badge_alpha(p: &mut Painter, x: f32, cy: f32, host: &str, alpha: f32) {
    if crate::favicons::paint(p, x, cy, host, alpha) {
        return;
    }
    // Páginas do próprio Rush.
    if host.starts_with("about:") {
        let (px, side) = ((x * p.s).round(), (16.0 * p.s).round());
        let dst = Rect::new(px, ((cy - 8.0) * p.s).round(), side, side);
        thread_local!(static LOGO: std::cell::RefCell<(u32, Option<rush_gfx::Image>)> = Default::default());
        LOGO.with_borrow_mut(|(size, img)| {
            if *size != side as u32 {
                *size = side as u32;
                *img = crate::app::rasterize_logo(*size);
            }
            if let Some(img) = img {
                p.c.draw_image(img, dst, dst, &rush_gfx::Radii::default(), alpha);
            }
        });
        return;
    }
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
