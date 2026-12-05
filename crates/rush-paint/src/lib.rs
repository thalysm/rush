//! Rasterizador por software.
//!
//! Desenha direto no buffer da janela (`&mut [u32]`, formato 0x00RRGGBB),
//! sem framebuffer intermediário. Tudo é recortado por um retângulo de clip
//! e itens fora da área visível são descartados antes de rasterizar.
//!
//! Efeitos (`opacity` de grupo, `filter`, `backdrop-filter`, transformações
//! que não são só translação) usam camadas: os itens entre `PushLayer` e
//! `PopLayer` são desenhados num buffer temporário pré-multiplicado
//! (0xAARRGGBB), do tamanho da área visível da camada mais a margem do
//! desfoque, que depois é filtrado e composto no destino. Veja o ADR 0009.

mod fx;

use std::cell::Cell;

use rush_gfx::{
    Affine, Color, DisplayItem, Filter, FontSpec, GlyphBitmap, GlyphSource, Gradient, GradientKind,
    Image, Layer, Rect, Shadow,
};

/// Teto de pixels de um buffer de camada (≈ 48 MiB). Camadas maiores são
/// rasterizadas em escala menor.
const MAX_LAYER_PX: usize = 12 << 20;

thread_local! {
    /// Estatísticas da última pintura: (camadas, maior buffer em bytes).
    static STATS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

fn note_layer(bytes: usize) {
    STATS.with(|s| {
        let (n, max) = s.get();
        s.set((n + 1, max.max(bytes)));
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    fn intersect(&self, o: &IRect) -> IRect {
        IRect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        }
    }

    fn to_rect(self) -> Rect {
        Rect::new(
            self.x0 as f32,
            self.y0 as f32,
            (self.x1 - self.x0) as f32,
            (self.y1 - self.y0) as f32,
        )
    }
}

#[inline]
fn pack(c: Color) -> u32 {
    ((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32
}

#[inline]
fn blend(dst: u32, c: Color, alpha: u32) -> u32 {
    if alpha >= 255 {
        return pack(c);
    }
    let inv = 255 - alpha;
    let dr = (dst >> 16) & 0xff;
    let dg = (dst >> 8) & 0xff;
    let db = dst & 0xff;
    let r = (c.r as u32 * alpha + dr * inv + 127) / 255;
    let g = (c.g as u32 * alpha + dg * inv + 127) / 255;
    let b = (c.b as u32 * alpha + db * inv + 127) / 255;
    (r << 16) | (g << 8) | b
}

/// Compõe um pixel pré-multiplicado (0xAARRGGBB) sobre o destino, com
/// cobertura extra `k` (0..=256).
#[inline]
fn blend_pm(dst: u32, src: u32, k: u32) -> u32 {
    let a = ((src >> 24) * k) >> 8;
    if a == 0 {
        return dst;
    }
    let inv = 255 - a.min(255);
    let ch = |sh: u32| {
        let s = (((src >> sh) & 0xff) * k) >> 8;
        let d = (dst >> sh) & 0xff;
        (s + (d * inv + 127) / 255).min(255)
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Como [`blend`], mas num destino pré-multiplicado com alfa (camada).
#[inline]
fn blend_layer(dst: u32, c: Color, alpha: u32) -> u32 {
    let a = alpha.min(255);
    if a == 0 {
        return dst;
    }
    if a == 255 {
        return 0xff00_0000 | pack(c);
    }
    let inv = 255 - a;
    let ch = |s: u8, sh: u32| (s as u32 * a + ((dst >> sh) & 0xff) * inv + 127) / 255;
    let da = dst >> 24;
    let oa = a + (da * inv + 127) / 255;
    (oa.min(255) << 24) | (ch(c.r, 16) << 16) | (ch(c.g, 8) << 8) | ch(c.b, 0)
}

/// Como [`blend_pm`], mas num destino pré-multiplicado com alfa (camada).
#[inline]
fn blend_pm_layer(dst: u32, src: u32, k: u32) -> u32 {
    let a = ((src >> 24) * k) >> 8;
    if a == 0 {
        return dst;
    }
    let inv = 255 - a.min(255);
    let ch = |sh: u32| {
        let s = (((src >> sh) & 0xff) * k) >> 8;
        let d = (dst >> sh) & 0xff;
        (s + (d * inv + 127) / 255).min(255)
    };
    (ch(24) << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Entradas da tabela de cores dos degradês.
const GRAD_LUT: usize = 1024;

/// Tabela pré-multiplicada (0xAARRGGBB) das cores de `g` em `t` = 0..1.
fn gradient_lut(g: &Gradient) -> Vec<u32> {
    (0..GRAD_LUT)
        .map(|i| {
            let c = g.at(i as f32 / (GRAD_LUT - 1) as f32);
            let a = c.a as u32;
            let pm = |v: u8| (v as u32 * a + 127) / 255;
            (a << 24) | (pm(c.r) << 16) | (pm(c.g) << 8) | pm(c.b)
        })
        .collect()
}

/// Interpola dois pixels de 4 canais com peso `t` (0..=256) para `b`,
/// dois canais por multiplicação.
#[inline]
fn lerp_px(a: u32, b: u32, t: u32) -> u32 {
    if t == 0 || a == b {
        return a;
    }
    let s = 256 - t;
    let rb = (((a & 0x00ff_00ff) * s + (b & 0x00ff_00ff) * t) >> 8) & 0x00ff_00ff;
    let ag = (((a >> 8) & 0x00ff_00ff) * s + ((b >> 8) & 0x00ff_00ff) * t) & 0xff00_ff00;
    rb | ag
}
/// Cobertura (0..1) de um pixel num retângulo de cantos arredondados.
#[inline]
fn round_coverage(px: f32, py: f32, r: &Rect, radius: f32) -> f32 {
    if radius < 0.5 {
        return 1.0;
    }
    let cx = if px < r.x + radius {
        r.x + radius
    } else if px > r.right() - radius {
        r.right() - radius
    } else {
        return 1.0;
    };
    let cy = if py < r.y + radius {
        r.y + radius
    } else if py > r.bottom() - radius {
        r.bottom() - radius
    } else {
        return 1.0;
    };
    let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - radius;
    (0.5 - d).clamp(0.0, 1.0)
}

#[inline]
fn mix(dst: u32, c: Color, alpha: u32, premul: bool) -> u32 {
    if premul {
        blend_layer(dst, c, alpha)
    } else {
        blend(dst, c, alpha)
    }
}

pub struct Canvas<'a> {
    px: &'a mut [u32],
    w: i32,
    h: i32,
    clip: IRect,
    /// Buffer de camada: pixels pré-multiplicados com alfa (0xAARRGGBB).
    /// Fora disso o destino é opaco (0x00RRGGBB) e o alfa não é gravado.
    premul: bool,
}

impl<'a> Canvas<'a> {
    pub fn new(px: &'a mut [u32], w: u32, h: u32) -> Self {
        assert!(
            px.len() >= (w as usize) * (h as usize),
            "buffer menor que a área"
        );
        let (w, h) = (w as i32, h as i32);
        Self {
            px,
            w,
            h,
            clip: IRect {
                x0: 0,
                y0: 0,
                x1: w,
                y1: h,
            },
            premul: false,
        }
    }

    /// Canvas sobre um buffer de camada (transparente, pré-multiplicado).
    fn layer(px: &'a mut [u32], w: usize, h: usize) -> Self {
        let mut c = Canvas::new(px, w as u32, h as u32);
        c.premul = true;
        c
    }

    /// Valor de um pixel de cor sólida opaca.
    #[inline]
    fn solid(&self, c: Color) -> u32 {
        if self.premul {
            0xff00_0000 | pack(c)
        } else {
            pack(c)
        }
    }

    /// Mistura a cor `c` com cobertura `alpha` (0..=255) no pixel `i`.
    #[inline]
    fn put(&mut self, i: usize, c: Color, alpha: u32) {
        self.px[i] = mix(self.px[i], c, alpha, self.premul);
    }

    /// Compõe um pixel pré-multiplicado com cobertura `k` (0..=256).
    #[inline]
    fn put_pm(&mut self, i: usize, src: u32, k: u32) {
        if k >= 256 && src >> 24 == 255 {
            self.px[i] = if self.premul { src } else { src & 0x00ff_ffff };
            return;
        }
        self.px[i] = if self.premul {
            blend_pm_layer(self.px[i], src, k)
        } else {
            blend_pm(self.px[i], src, k)
        };
    }

    pub fn width(&self) -> i32 {
        self.w
    }

    pub fn height(&self) -> i32 {
        self.h
    }

    pub fn clip(&self) -> IRect {
        self.clip
    }

    pub fn set_clip(&mut self, r: Rect) {
        self.clip = IRect {
            x0: (r.x.round() as i32).clamp(0, self.w),
            y0: (r.y.round() as i32).clamp(0, self.h),
            x1: (r.right().round() as i32).clamp(0, self.w),
            y1: (r.bottom().round() as i32).clamp(0, self.h),
        };
    }

    pub fn reset_clip(&mut self) {
        self.clip = IRect {
            x0: 0,
            y0: 0,
            x1: self.w,
            y1: self.h,
        };
    }

    pub fn clear(&mut self, c: Color) {
        let v = self.solid(c);
        let n = (self.w * self.h) as usize;
        self.px[..n].fill(v);
    }

    fn bounds(&self, r: Rect) -> IRect {
        IRect {
            x0: (r.x.round() as i32).max(self.clip.x0),
            y0: (r.y.round() as i32).max(self.clip.y0),
            x1: (r.right().round() as i32).min(self.clip.x1),
            y1: (r.bottom().round() as i32).min(self.clip.y1),
        }
    }

    pub fn fill_rect(&mut self, r: Rect, c: Color) {
        if c.a == 0 {
            return;
        }
        let b = self.bounds(r);
        if b.is_empty() {
            return;
        }
        let w = self.w as usize;
        let pm = self.premul;
        if c.a == 255 {
            let v = self.solid(c);
            for y in b.y0..b.y1 {
                let row = y as usize * w;
                self.px[row + b.x0 as usize..row + b.x1 as usize].fill(v);
            }
        } else {
            let a = c.a as u32;
            for y in b.y0..b.y1 {
                let row = y as usize * w;
                for p in &mut self.px[row + b.x0 as usize..row + b.x1 as usize] {
                    *p = mix(*p, c, a, pm);
                }
            }
        }
    }

    /// Retângulo com cantos arredondados e antisserrilhado nos cantos.
    pub fn fill_round_rect(&mut self, r: Rect, radius: f32, c: Color) {
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
        if radius < 0.5 {
            return self.fill_rect(r, c);
        }
        if c.a == 0 {
            return;
        }
        let b = self.bounds(r);
        if b.is_empty() {
            return;
        }
        let w = self.w as usize;
        let (left, top, right, bottom) = (r.x, r.y, r.right(), r.bottom());
        let ca = c.a as u32;
        let pm = self.premul;
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let row = y as usize * w;
            let corner_row = py < top + radius || py > bottom - radius;
            if !corner_row {
                for p in &mut self.px[row + b.x0 as usize..row + b.x1 as usize] {
                    *p = mix(*p, c, ca, pm);
                }
                continue;
            }
            let cy = if py < top + radius {
                top + radius
            } else {
                bottom - radius
            };
            for x in b.x0..b.x1 {
                let px = x as f32 + 0.5;
                let cx = if px < left + radius {
                    left + radius
                } else if px > right - radius {
                    right - radius
                } else {
                    let i = row + x as usize;
                    self.put(i, c, ca);
                    continue;
                };
                let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - radius;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let i = row + x as usize;
                    self.put(i, c, (cov * ca as f32) as u32);
                }
            }
        }
    }

    /// Anel de largura `bw` com cantos arredondados (bordas de botões e cartões).
    pub fn stroke_round_rect(&mut self, r: Rect, radius: f32, bw: f32, c: Color) {
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
        let b = self.bounds(r);
        if b.is_empty() || c.a == 0 || bw <= 0.0 {
            return;
        }
        let inner = r.inset(bw);
        let ir = (radius - bw).max(0.0);
        let w = self.w as usize;
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let row = y as usize * w;
            for x in b.x0..b.x1 {
                let px = x as f32 + 0.5;
                let outer = round_coverage(px, py, &r, radius);
                let inside = if inner.w > 0.0 && inner.h > 0.0 {
                    let fx = (px - inner.x + 0.5).clamp(0.0, 1.0)
                        * (inner.right() - px + 0.5).clamp(0.0, 1.0);
                    let fy = (py - inner.y + 0.5).clamp(0.0, 1.0)
                        * (inner.bottom() - py + 0.5).clamp(0.0, 1.0);
                    fx * fy * round_coverage(px, py, &inner, ir)
                } else {
                    0.0
                };
                let cov = (outer - inside).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let i = row + x as usize;
                    self.put(i, c, (cov * c.a as f32) as u32);
                }
            }
        }
    }

    /// Bordas: larguras e cores na ordem topo, direita, base, esquerda.
    pub fn draw_border(&mut self, r: Rect, w: [f32; 4], c: [Color; 4]) {
        let [t, rt, b, l] = w;
        if t > 0.0 {
            self.fill_rect(Rect::new(r.x, r.y, r.w, t), c[0]);
        }
        if b > 0.0 {
            self.fill_rect(Rect::new(r.x, r.bottom() - b, r.w, b), c[2]);
        }
        let inner_h = (r.h - t - b).max(0.0);
        if l > 0.0 {
            self.fill_rect(Rect::new(r.x, r.y + t, l, inner_h), c[3]);
        }
        if rt > 0.0 {
            self.fill_rect(Rect::new(r.right() - rt, r.y + t, rt, inner_h), c[1]);
        }
    }

    pub fn draw_glyph(&mut self, g: &GlyphBitmap, x: i32, y: i32, c: Color) {
        let gw = g.width as i32;
        let gh = g.height as i32;
        let x0 = x.max(self.clip.x0);
        let y0 = y.max(self.clip.y0);
        let x1 = (x + gw).min(self.clip.x1);
        let y1 = (y + gh).min(self.clip.y1);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let w = self.w as usize;
        let ca = c.a as u32;
        for py in y0..y1 {
            let src = ((py - y) * gw) as usize;
            let dst = py as usize * w;
            for px in x0..x1 {
                let cov = g.coverage[src + (px - x) as usize] as u32;
                if cov == 0 {
                    continue;
                }
                let i = dst + px as usize;
                self.put(i, c, cov * ca / 255);
            }
        }
    }

    /// Texto em px de dispositivo; `font` já deve estar na escala final.
    pub fn draw_text(
        &mut self,
        glyphs: &dyn GlyphSource,
        x: f32,
        baseline: f32,
        text: &str,
        font: &FontSpec,
        c: Color,
    ) {
        let by = baseline.round() as i32;
        glyphs.for_each_glyph(text, font, &mut |pen, g| {
            let gx = (x + pen).round() as i32 + g.left;
            self.draw_glyph(g, gx, by + g.top, c);
        });
    }

    /// Segmento de reta antisserrilhado (usado nos ícones da interface).
    pub fn stroke_line(
        &mut self,
        (x0, y0): (f32, f32),
        (x1, y1): (f32, f32),
        width: f32,
        c: Color,
    ) {
        let hw = width / 2.0;
        let b = self.bounds(Rect::new(
            x0.min(x1) - hw - 1.0,
            y0.min(y1) - hw - 1.0,
            (x1 - x0).abs() + width + 2.0,
            (y1 - y0).abs() + width + 2.0,
        ));
        if b.is_empty() {
            return;
        }
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = (dx * dx + dy * dy).max(1e-6);
        let w = self.w as usize;
        for y in b.y0..b.y1 {
            for x in b.x0..b.x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let t = (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0);
                let (qx, qy) = (x0 + t * dx, y0 + t * dy);
                let d = ((px - qx).powi(2) + (py - qy).powi(2)).sqrt();
                let cov = (hw + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let i = y as usize * w + x as usize;
                    self.put(i, c, (cov * c.a as f32) as u32);
                }
            }
        }
    }

    pub fn stroke_polyline(&mut self, pts: &[(f32, f32)], width: f32, c: Color) {
        for seg in pts.windows(2) {
            self.stroke_line(seg[0], seg[1], width, c);
        }
    }

    /// Pinta, por cima, a região fora dos cantos arredondados de `r` com a cor
    /// de fundo dada por `bg(y)` (permite fundos em degradê). Usado para
    /// recortar o conteúdo da página num cartão de cantos arredondados.
    pub fn mask_round_corners(&mut self, r: Rect, radius: f32, bg: &dyn Fn(i32) -> Color) {
        if radius < 0.5 {
            return;
        }
        let corners = [
            (r.x, r.y, r.x + radius, r.y + radius),
            (r.right() - radius, r.y, r.right() - radius, r.y + radius),
            (r.x, r.bottom() - radius, r.x + radius, r.bottom() - radius),
            (
                r.right() - radius,
                r.bottom() - radius,
                r.right() - radius,
                r.bottom() - radius,
            ),
        ];
        let w = self.w as usize;
        for (qx, qy, cx, cy) in corners {
            let b = self.bounds(Rect::new(qx, qy, radius, radius));
            for y in b.y0..b.y1 {
                let color = bg(y);
                let py = y as f32 + 0.5;
                for x in b.x0..b.x1 {
                    let px = x as f32 + 0.5;
                    let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - radius;
                    let outside = (d + 0.5).clamp(0.0, 1.0);
                    if outside > 0.0 {
                        let i = y as usize * w + x as usize;
                        self.put(i, color, (outside * 255.0) as u32);
                    }
                }
            }
        }
    }

    /// Degradê linear ou radial em px de dispositivo. As coordenadas do
    /// radial já vêm escaladas e relativas a `r`.
    ///
    /// As cores saem de uma tabela pré-multiplicada (`GRAD_LUT` entradas),
    /// e o linear avança `t` por soma ao longo da linha: o custo por pixel
    /// fica em uma consulta e uma mistura.
    pub fn fill_gradient(&mut self, r: Rect, radius: f32, g: &Gradient, alpha: f32) {
        let b = self.bounds(r);
        if b.is_empty() || g.stops.is_empty() || alpha <= 0.0 {
            return;
        }
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
        let w = self.w as usize;
        let lut = gradient_lut(g);
        let top = (GRAD_LUT - 1) as f32;
        let ka = (alpha.min(1.0) * 256.0) as u32;
        let fade_out = lut[GRAD_LUT - 1] == 0;
        // Linear: projeção na direção do ângulo, normalizada pelo comprimento
        // da linha do degradê (como na especificação).
        let (dir, len) = match g.kind {
            GradientKind::Linear { angle } => {
                let a = angle.to_radians();
                let (dx, dy) = (a.sin(), -a.cos());
                let len = (r.w * dx).abs() + (r.h * dy).abs();
                ((dx, dy), len.max(1e-3))
            }
            GradientKind::Radial { .. } => ((0.0, 0.0), 1.0),
        };
        let (mx, my) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let x0 = b.x0 as f32 + 0.5;
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let row = y as usize * w;
            let corner_row = radius >= 0.5 && (py < r.y + radius || py > r.bottom() - radius);
            match g.kind {
                GradientKind::Linear { .. } => {
                    // t(x) = t0 + x·dt, já na escala da tabela.
                    let mut t = (((x0 - mx) * dir.0 + (py - my) * dir.1) / len + 0.5) * top;
                    let dt = dir.0 / len * top;
                    for x in b.x0..b.x1 {
                        let src = lut[(t.clamp(0.0, top) + 0.5) as usize];
                        t += dt;
                        if src == 0 {
                            continue;
                        }
                        let k = if corner_row {
                            (round_coverage(x as f32 + 0.5, py, &r, radius) * ka as f32) as u32
                        } else {
                            ka
                        };
                        self.put_pm(row + x as usize, src, k);
                    }
                }
                GradientKind::Radial { cx, cy, rx, ry } => {
                    let v = (py - r.y - cy) / ry.max(1e-3);
                    let v2 = v * v;
                    let rx = rx.max(1e-3);
                    let du = 1.0 / rx;
                    // Terminando em transparente, fora da elipse nada aparece:
                    // só a corda da linha dentro dela é percorrida.
                    let (mut xa, mut xb) = (b.x0, b.x1);
                    if fade_out {
                        if v2 >= 1.0 {
                            continue;
                        }
                        let h = (1.0 - v2).sqrt() * rx;
                        let c = r.x + cx - 0.5;
                        xa = xa.max((c - h).floor() as i32);
                        xb = xb.min((c + h).ceil() as i32 + 1);
                    }
                    let mut u = (xa as f32 + 0.5 - r.x - cx) * du;
                    for x in xa..xb {
                        let t = (u * u + v2).sqrt() * top;
                        u += du;
                        let src = lut[(t.min(top) + 0.5) as usize];
                        if src == 0 {
                            continue;
                        }
                        let k = if corner_row {
                            (round_coverage(x as f32 + 0.5, py, &r, radius) * ka as f32) as u32
                        } else {
                            ka
                        };
                        self.put_pm(row + x as usize, src, k);
                    }
                }
            }
        }
    }

    /// Imagem escalada para `dst` (bilinear; vizinho mais próximo em
    /// reduções grandes), visível só dentro de `clip`.
    ///
    /// A amostragem é em ponto fixo, com as colunas de origem e os pesos
    /// calculados uma vez por chamada.
    pub fn draw_image(&mut self, img: &Image, dst: Rect, clip: Rect, radius: f32, alpha: f32) {
        if img.width == 0 || img.height == 0 || dst.w <= 0.0 || dst.h <= 0.0 || alpha <= 0.0 {
            return;
        }
        let b = self.bounds(dst.intersect(&clip));
        if b.is_empty() {
            return;
        }
        let w = self.w as usize;
        let (iw, ih) = (img.width as i32, img.height as i32);
        let sx = img.width as f32 / dst.w;
        let sy = img.height as f32 / dst.h;
        let nearest = sx > 2.0 || sy > 2.0;
        let ka = (alpha.min(1.0) * 256.0) as u32;
        let radius = radius.min(clip.w / 2.0).min(clip.h / 2.0);
        // Por coluna de destino: coluna de origem (e a vizinha) e peso 0..=256.
        let cols: Vec<(usize, usize, u32)> = (b.x0..b.x1)
            .map(|x| {
                let fx = (x as f32 + 0.5 - dst.x) * sx - 0.5;
                if nearest {
                    let c = (fx.round() as i32).clamp(0, iw - 1) as usize;
                    (c, c, 0)
                } else {
                    let f = fx.floor();
                    let tx = ((fx - f) * 256.0) as u32;
                    let x0 = f as i32;
                    (
                        x0.clamp(0, iw - 1) as usize,
                        (x0 + 1).clamp(0, iw - 1) as usize,
                        tx,
                    )
                }
            })
            .collect();
        let iw = iw as usize;
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let fy = (py - dst.y) * sy - 0.5;
            let (r0, r1, ty) = if nearest {
                let r = (fy.round() as i32).clamp(0, ih - 1) as usize;
                (r, r, 0)
            } else {
                let f = fy.floor();
                let y0 = f as i32;
                (
                    y0.clamp(0, ih - 1) as usize * iw,
                    (y0 + 1).clamp(0, ih - 1) as usize * iw,
                    ((fy - f) * 256.0) as u32,
                )
            };
            let (r0, r1) = if nearest {
                (r0 * iw, r1 * iw)
            } else {
                (r0, r1)
            };
            let corner_row = radius >= 0.5 && (py < clip.y + radius || py > clip.bottom() - radius);
            let row = y as usize * w;
            for (x, &(c0, c1, tx)) in (b.x0..b.x1).zip(&cols) {
                let k = if corner_row {
                    (round_coverage(x as f32 + 0.5, py, &clip, radius) * ka as f32) as u32
                } else {
                    ka
                };
                if k == 0 {
                    continue;
                }
                let src = if nearest {
                    img.px[r0 + c0]
                } else {
                    let top = lerp_px(img.px[r0 + c0], img.px[r0 + c1], tx);
                    let bot = lerp_px(img.px[r1 + c0], img.px[r1 + c1], tx);
                    lerp_px(top, bot, ty)
                };
                if src != 0 {
                    self.put_pm(row + x as usize, src, k);
                }
            }
        }
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, c: Color) {
        self.fill_round_rect(Rect::new(cx - r, cy - r, 2.0 * r, 2.0 * r), r, c);
    }

    /// Desenha uma display list. As coordenadas do item (px CSS) viram
    /// `origem + item * escala` em px de dispositivo.
    ///
    /// Com a variável de ambiente `RUSH_PAINT_STATS` definida, imprime no
    /// stderr o tempo, o número de camadas e o maior buffer de camada.
    pub fn draw_list(
        &mut self,
        items: &[DisplayItem],
        ox: f32,
        oy: f32,
        scale: f32,
        glyphs: &dyn GlyphSource,
    ) {
        let t0 = std::time::Instant::now();
        STATS.with(|s| s.set((0, 0)));
        self.draw_list_inner(items, ox, oy, scale, glyphs);
        if std::env::var_os("RUSH_PAINT_STATS").is_some() {
            let (n, max) = STATS.with(|s| s.get());
            eprintln!(
                "pintura: {} itens, {n} camadas (maior {:.1} MiB) em {:.2} ms",
                items.len(),
                max as f64 / (1024.0 * 1024.0),
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
    }

    fn draw_list_inner(
        &mut self,
        items: &[DisplayItem],
        ox: f32,
        oy: f32,
        scale: f32,
        glyphs: &dyn GlyphSource,
    ) {
        let base = self.clip;
        let vis_top = (base.y0 as f32 - oy) / scale;
        let vis_bottom = (base.y1 as f32 - oy) / scale;
        let map =
            |r: &Rect| Rect::new(ox + r.x * scale, oy + r.y * scale, r.w * scale, r.h * scale);
        let mut i = 0;
        while i < items.len() {
            let item = &items[i];
            i += 1;
            if let DisplayItem::PushLayer(l) = item {
                let end = matching_pop(items, i);
                let inner = &items[i..end];
                i = end + 1;
                // A camada compõe sob o recorte de quem a contém, não sob o
                // `Clip` corrente da lista (que é de outros itens).
                let saved = self.clip;
                self.clip = base;
                self.draw_layer(l, inner, ox, oy, scale, glyphs);
                self.clip = saved;
                continue;
            }
            let (top, bottom) = item.y_range();
            if bottom < vis_top || top > vis_bottom {
                continue;
            }
            match item {
                DisplayItem::Clip(r) => {
                    self.clip = base;
                    if let Some(r) = r {
                        let m = map(r);
                        self.clip = IRect {
                            x0: (m.x.round() as i32).max(base.x0),
                            y0: (m.y.round() as i32).max(base.y0),
                            x1: (m.right().round() as i32).min(base.x1),
                            y1: (m.bottom().round() as i32).min(base.y1),
                        };
                    }
                }
                DisplayItem::Gradient {
                    rect,
                    radius,
                    gradient,
                    alpha,
                } => {
                    if let GradientKind::Radial { cx, cy, rx, ry } = gradient.kind {
                        let g = Gradient {
                            kind: GradientKind::Radial {
                                cx: cx * scale,
                                cy: cy * scale,
                                rx: rx * scale,
                                ry: ry * scale,
                            },
                            stops: gradient.stops.clone(),
                        };
                        self.fill_gradient(map(rect), radius * scale, &g, *alpha);
                    } else {
                        self.fill_gradient(map(rect), radius * scale, gradient, *alpha);
                    }
                }
                DisplayItem::Image {
                    rect,
                    clip,
                    radius,
                    image,
                    alpha,
                } => self.draw_image(image, map(rect), map(clip), radius * scale, *alpha),
                DisplayItem::RoundBorder {
                    rect,
                    radius,
                    width,
                    color,
                } => self.stroke_round_rect(
                    map(rect),
                    radius * scale,
                    (width * scale).max(1.0),
                    *color,
                ),
                DisplayItem::Rect { rect, color } => self.fill_rect(map(rect), *color),
                DisplayItem::RoundRect {
                    rect,
                    radius,
                    color,
                } => self.fill_round_rect(map(rect), radius * scale, *color),
                DisplayItem::Border {
                    rect,
                    widths,
                    colors,
                } => {
                    // Bordas finas nunca somem com escala < 1.
                    let w = widths.map(|v| {
                        if v > 0.0 {
                            (v * scale).max(1.0).round()
                        } else {
                            0.0
                        }
                    });
                    self.draw_border(map(rect), w, *colors);
                }
                DisplayItem::Text {
                    x,
                    baseline,
                    text,
                    font,
                    color,
                } => {
                    let f = font.scaled(scale);
                    self.draw_text(
                        glyphs,
                        ox + x * scale,
                        oy + baseline * scale,
                        text,
                        &f,
                        *color,
                    );
                }
                DisplayItem::BoxShadow {
                    rect,
                    radius,
                    shadow,
                } => self.draw_box_shadow(map(rect), radius * scale, &scale_shadow(shadow, scale)),
                DisplayItem::PushLayer(_) | DisplayItem::PopLayer => {}
            }
        }
        self.clip = base;
    }

    /// Retângulo inteiro (arredondado para fora) de `r`, recortado pelo clip.
    fn bounds_out(&self, r: Rect) -> IRect {
        IRect {
            x0: (r.x.floor() as i32).max(self.clip.x0),
            y0: (r.y.floor() as i32).max(self.clip.y0),
            x1: (r.right().ceil() as i32).min(self.clip.x1),
            y1: (r.bottom().ceil() as i32).min(self.clip.y1),
        }
    }

    /// `box-shadow` em px de dispositivo. Externa: a forma (caixa deslocada
    /// e expandida) desfocada, só fora da border box `rect`. Interna: o
    /// inverso da forma desfocada, só dentro da padding box `rect`.
    pub fn draw_box_shadow(&mut self, rect: Rect, radius: f32, sh: &Shadow) {
        let c = sh.color;
        if c.a == 0 || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let radius = radius.min(rect.w / 2.0).min(rect.h / 2.0).max(0.0);
        let sigma = sh.blur / 2.0;
        let k = if sigma >= 0.4 {
            fx::blur_extent(sigma) as f32
        } else {
            0.0
        };
        let w = self.w as usize;
        let ca = c.a as f32;
        if !sh.inset {
            let shape = Rect::new(
                rect.x + sh.x - sh.spread,
                rect.y + sh.y - sh.spread,
                rect.w + 2.0 * sh.spread,
                rect.h + 2.0 * sh.spread,
            );
            if shape.w <= 0.0 || shape.h <= 0.0 {
                return;
            }
            let sr = if radius > 0.0 {
                (radius + sh.spread).max(0.0)
            } else {
                0.0
            }
            .min(shape.w / 2.0)
            .min(shape.h / 2.0);
            let area = shape.outset(k + 1.0);
            let b = self.bounds_out(area);
            if b.is_empty() {
                return;
            }
            let mask = (k > 0.0).then(|| {
                let (gx, gy) = (area.x.floor(), area.y.floor());
                let gw = area.right().ceil() as i32 - gx as i32;
                let gh = area.bottom().ceil() as i32 - gy as i32;
                let m = fx::rrect_mask(gw, gh, shape.translate(-gx, -gy), sr, sigma);
                (gx as i32, gy as i32, m)
            });
            // Faixa (em x) onde a border box pode cobrir parte do pixel.
            let (rx0, rx1) = (rect.x - 0.5, rect.right() + 0.5);
            let ica = c.a as u32;
            for y in b.y0..b.y1 {
                let py = y as f32 + 0.5;
                // Dentro da caixa a sombra externa não aparece: pula.
                let hole = fx::interior_span(&rect, radius, 1.0, py);
                let near_rect = py > rect.y - 0.5 && py < rect.bottom() + 0.5;
                let mrow = mask.as_ref().map(|(gx, gy, m)| (*gx, m, m.row(y - gy)));
                if matches!(mrow, Some((_, _, r)) if r.is_empty()) {
                    continue;
                }
                let row = y as usize * w;
                let mut x = b.x0;
                while x < b.x1 {
                    if let Some((h0, h1)) = hole {
                        if x >= h0 && x < h1 {
                            x = h1;
                            continue;
                        }
                    }
                    let px = x as f32 + 0.5;
                    let covered = near_rect && px > rx0 && px < rx1;
                    let a = match mrow {
                        Some((gx, m, r)) if !covered => (m.in_row(r, x - gx) * ica + 127) / 255,
                        _ => {
                            let m = match mrow {
                                Some((gx, m, r)) => m.in_row(r, x - gx) as f32 / 255.0,
                                None => fx::rrect_cov(px, py, &shape, sr),
                            };
                            let out = if covered {
                                1.0 - fx::rrect_cov(px, py, &rect, radius)
                            } else {
                                1.0
                            };
                            (m * out * ca + 0.5) as u32
                        }
                    };
                    if a > 0 {
                        self.put(row + x as usize, c, a);
                    }
                    x += 1;
                }
            }
        } else {
            let shape = Rect::new(
                rect.x + sh.x + sh.spread,
                rect.y + sh.y + sh.spread,
                (rect.w - 2.0 * sh.spread).max(0.0),
                (rect.h - 2.0 * sh.spread).max(0.0),
            );
            let sr = (radius - sh.spread)
                .max(0.0)
                .min(shape.w / 2.0)
                .min(shape.h / 2.0);
            let b = self.bounds_out(rect);
            if b.is_empty() {
                return;
            }
            let has_shape = shape.w > 0.0 && shape.h > 0.0;
            let mask = (k > 0.0 && has_shape).then(|| {
                let area = rect.outset(k + 1.0);
                let (gx, gy) = (area.x.floor(), area.y.floor());
                let gw = area.right().ceil() as i32 - gx as i32;
                let gh = area.bottom().ceil() as i32 - gy as i32;
                let m = fx::rrect_mask(gw, gh, shape.translate(-gx, -gy), sr, sigma);
                (gx as i32, gy as i32, m)
            });
            for y in b.y0..b.y1 {
                let py = y as f32 + 0.5;
                // No miolo da forma a sombra interna é nula: pula.
                let inside = if has_shape {
                    fx::interior_span(&shape, sr, k + 1.0, py)
                } else {
                    None
                };
                let row = y as usize * w;
                let mut x = b.x0;
                while x < b.x1 {
                    if let Some((h0, h1)) = inside {
                        if x >= h0 && x < h1 {
                            x = h1;
                            continue;
                        }
                    }
                    let px = x as f32 + 0.5;
                    let m = match &mask {
                        Some((gx, gy, m)) => m.at(x - gx, y - gy) as f32 / 255.0,
                        None if has_shape => fx::rrect_cov(px, py, &shape, sr),
                        None => 0.0,
                    };
                    let v = (1.0 - m) * fx::rrect_cov(px, py, &rect, radius);
                    let a = (v * ca + 0.5) as u32;
                    if a > 0 {
                        self.put(row + x as usize, c, a);
                    }
                    x += 1;
                }
            }
        }
    }

    /// Desenha os itens de uma camada num buffer próprio, aplica filtros e
    /// compõe no destino (com opacidade e transformação).
    #[allow(clippy::too_many_arguments)]
    fn draw_layer(
        &mut self,
        l: &Layer,
        inner: &[DisplayItem],
        ox: f32,
        oy: f32,
        scale: f32,
        glyphs: &dyn GlyphSource,
    ) {
        if l.opacity <= 0.002 {
            return;
        }
        let to_dev = Affine::translate(ox, oy).then(&Affine::scale(scale, scale));
        let mut cc = self.clip;
        if let Some(c) = &l.clip {
            cc = cc.intersect(&irect_round(&to_dev.map_rect(c)));
        }
        if cc.is_empty() {
            return;
        }
        let m = l.transform.unwrap_or(Affine::IDENTITY);
        let dev = to_dev.then(&m);
        if !l.backdrop.is_empty() {
            let r = dev.map_rect(&l.backdrop_rect);
            self.backdrop(r, l.backdrop_radius * scale, &l.backdrop, scale, cc);
        }
        if inner.is_empty() {
            return;
        }
        let margin = l.filter_margin();
        let content = l.bounds.outset(margin);
        let out = cc.intersect(&irect_out(&dev.map_rect(&content)));
        if out.is_empty() {
            return;
        }
        let Some(inv) = dev.invert() else { return };
        let translation = m.is_translation();
        // Parte do conteúdo que pode aparecer: a área visível trazida para o
        // espaço local, com a margem que o desfoque lê de fora.
        let vis = inv.map_rect(&cc.to_rect()).outset(margin);
        let region = content.intersect(&vis);
        if region.is_empty() {
            return;
        }
        // Espaço da camada: L = S·p + u (p em px CSS locais).
        let mut k = if translation {
            1.0
        } else {
            m.max_scale().clamp(1.0, 4.0)
        };
        let (s, u, x0, y0, lw, lh) = loop {
            let s = scale * k;
            let (x0, y0, x1, y1, u) = if translation {
                // Alinhado à grade do destino: cópia 1:1, sem reamostrar.
                let d = dev.map_rect(&region);
                let (x0, y0) = (d.x.floor() as i32, d.y.floor() as i32);
                let u = (dev.e - x0 as f32, dev.f - y0 as f32);
                (x0, y0, d.right().ceil() as i32, d.bottom().ceil() as i32, u)
            } else {
                let (x0, y0) = ((region.x * s).floor() as i32, (region.y * s).floor() as i32);
                let x1 = (region.right() * s).ceil() as i32;
                let y1 = (region.bottom() * s).ceil() as i32;
                (x0, y0, x1, y1, (-x0 as f32, -y0 as f32))
            };
            let (lw, lh) = ((x1 - x0).max(0) as usize, (y1 - y0).max(0) as usize);
            if lw * lh > MAX_LAYER_PX && !translation && k > 0.25 {
                k *= 0.5;
                continue;
            }
            break (s, u, x0, y0, lw, lh);
        };
        if lw == 0 || lh == 0 || lw * lh > MAX_LAYER_PX * 2 {
            return;
        }
        let mut buf = vec![0u32; lw * lh];
        note_layer(buf.len() * 4);
        {
            let mut c = Canvas::layer(&mut buf, lw, lh);
            c.draw_list_inner(inner, u.0, u.1, s, glyphs);
        }
        apply_filters(&mut buf, lw, lh, &l.filters, s);
        let k256 = (l.opacity.clamp(0.0, 1.0) * 256.0) as u32;
        let w = self.w as usize;
        if translation {
            let ys = out.y0.max(y0)..out.y1.min(y0 + lh as i32);
            let xs = out.x0.max(x0)..out.x1.min(x0 + lw as i32);
            for y in ys {
                let src = (y - y0) as usize * lw;
                let row = y as usize * w;
                for x in xs.clone() {
                    let p = buf[src + (x - x0) as usize];
                    if p != 0 {
                        self.put_pm(row + x as usize, p, k256);
                    }
                }
            }
            return;
        }
        // Destino → camada, amostrando no centro dos pixels.
        let a = Affine::translate(u.0 - 0.5, u.1 - 0.5)
            .then(&Affine::scale(s, s))
            .then(&inv);
        for y in out.y0..out.y1 {
            let (mut fx, mut fy) = a.apply(out.x0 as f32 + 0.5, y as f32 + 0.5);
            let row = y as usize * w;
            for x in out.x0..out.x1 {
                let p = sample_bilinear(&buf, lw, lh, fx, fy);
                if p != 0 {
                    self.put_pm(row + x as usize, p, k256);
                }
                fx += a.a;
                fy += a.b;
            }
        }
    }

    /// `backdrop-filter`: filtra o que já está desenhado sob `r` (cantos
    /// `radius`), dentro do recorte `cc`.
    fn backdrop(&mut self, r: Rect, radius: f32, filters: &[Filter], scale: f32, cc: IRect) {
        let region = cc.intersect(&irect_round(&r));
        if region.is_empty() {
            return;
        }
        let margin: i32 = filters
            .iter()
            .map(|f| match f {
                Filter::Blur(s) => fx::blur_extent(s * scale),
                _ => 0,
            })
            .sum();
        let (bx, by) = (region.x0 - margin, region.y0 - margin);
        let bw = (region.x1 - region.x0 + 2 * margin) as usize;
        let bh = (region.y1 - region.y0 + 2 * margin) as usize;
        let mut buf = vec![0u32; bw * bh];
        note_layer(buf.len() * 4);
        let w = self.w as usize;
        // Bordas replicadas: o desfoque não escurece nas beiradas da tela.
        for (j, row) in buf.chunks_exact_mut(bw).enumerate() {
            let sy = (by + j as i32).clamp(0, self.h - 1) as usize;
            for (i, p) in row.iter_mut().enumerate() {
                let sx = (bx + i as i32).clamp(0, self.w - 1) as usize;
                let v = self.px[sy * w + sx];
                *p = if self.premul { v } else { v | 0xff00_0000 };
            }
        }
        apply_filters(
            &mut buf,
            bw,
            bh,
            &filters
                .iter()
                .filter(|f| !matches!(f, Filter::DropShadow(_)))
                .copied()
                .collect::<Vec<_>>(),
            scale,
        );
        for y in region.y0..region.y1 {
            let src = (y - by) as usize * bw;
            let py = y as f32 + 0.5;
            for x in region.x0..region.x1 {
                let cov = fx::rrect_cov(x as f32 + 0.5, py, &r, radius);
                if cov <= 0.0 {
                    continue;
                }
                let v = buf[src + (x - bx) as usize];
                self.put_pm(y as usize * w + x as usize, v, (cov * 256.0) as u32);
            }
        }
    }
}

/// Índice do `PopLayer` que fecha o grupo aberto antes de `start`.
fn matching_pop(items: &[DisplayItem], start: usize) -> usize {
    let mut depth = 1;
    for (j, it) in items.iter().enumerate().skip(start) {
        match it {
            DisplayItem::PushLayer(_) => depth += 1,
            DisplayItem::PopLayer => {
                depth -= 1;
                if depth == 0 {
                    return j;
                }
            }
            _ => {}
        }
    }
    items.len()
}

fn scale_shadow(s: &Shadow, k: f32) -> Shadow {
    Shadow {
        x: s.x * k,
        y: s.y * k,
        blur: s.blur * k,
        spread: s.spread * k,
        ..*s
    }
}

fn irect_round(r: &Rect) -> IRect {
    IRect {
        x0: r.x.round() as i32,
        y0: r.y.round() as i32,
        x1: r.right().round() as i32,
        y1: r.bottom().round() as i32,
    }
}

fn irect_out(r: &Rect) -> IRect {
    IRect {
        x0: r.x.floor() as i32,
        y0: r.y.floor() as i32,
        x1: r.right().ceil() as i32,
        y1: r.bottom().ceil() as i32,
    }
}

/// Amostra bilinear de pixels pré-multiplicados (fora = transparente).
#[inline]
fn sample_bilinear(buf: &[u32], w: usize, h: usize, fx: f32, fy: f32) -> u32 {
    if fx <= -1.0 || fy <= -1.0 || fx >= w as f32 || fy >= h as f32 {
        return 0;
    }
    let (x0, y0) = (fx.floor() as i32, fy.floor() as i32);
    let tx = ((fx - x0 as f32) * 256.0) as u32;
    let ty = ((fy - y0 as f32) * 256.0) as u32;
    let get = |x: i32, y: i32| {
        if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
            0
        } else {
            buf[y as usize * w + x as usize]
        }
    };
    let (p00, p10, p01, p11) = (
        get(x0, y0),
        get(x0 + 1, y0),
        get(x0, y0 + 1),
        get(x0 + 1, y0 + 1),
    );
    if p00 == p10 && p00 == p01 && p00 == p11 {
        return p00;
    }
    let mut out = 0u32;
    for sh in [24u32, 16, 8, 0] {
        let c = |p: u32| (p >> sh) & 0xff;
        let top = c(p00) * (256 - tx) + c(p10) * tx;
        let bot = c(p01) * (256 - tx) + c(p11) * tx;
        let v = (top * (256 - ty) + bot * ty + 32768) >> 16;
        out |= v.min(255) << sh;
    }
    out
}

/// Aplica a lista de filtros a um buffer de camada (`s` = px de camada por
/// px CSS). Filtros de cor consecutivos viram uma matriz só.
fn apply_filters(buf: &mut [u32], w: usize, h: usize, filters: &[Filter], s: f32) {
    let mut pending: Option<fx::ColorMatrix> = None;
    let flush = |buf: &mut [u32], m: &mut Option<fx::ColorMatrix>| {
        if let Some(m) = m.take() {
            fx::apply_matrix(buf, &m, false);
        }
    };
    for f in filters {
        if let Some(m) = fx::filter_matrix(f) {
            pending = Some(match pending {
                Some(p) => fx::matrix_then(&m, &p),
                None => m,
            });
            continue;
        }
        flush(buf, &mut pending);
        match f {
            Filter::Blur(sigma) => fx::blur_rgba(buf, w, h, sigma * s),
            Filter::DropShadow(sh) => drop_shadow(buf, w, h, &scale_shadow(sh, s)),
            _ => {}
        }
    }
    flush(buf, &mut pending);
}

/// `drop-shadow()`: o alfa da camada, desfocado, deslocado e colorido,
/// por baixo do conteúdo.
fn drop_shadow(buf: &mut [u32], w: usize, h: usize, sh: &Shadow) {
    let mut plane: Vec<u8> = buf.iter().map(|p| (p >> 24) as u8).collect();
    fx::blur_alpha(&mut plane, w, h, sh.blur / 2.0);
    let (dx, dy) = (sh.x.round() as i32, sh.y.round() as i32);
    let c = sh.color;
    for y in 0..h as i32 {
        let sy = y - dy;
        for x in 0..w as i32 {
            let sx = x - dx;
            if sx < 0 || sy < 0 || sx >= w as i32 || sy >= h as i32 {
                continue;
            }
            let m = plane[sy as usize * w + sx as usize] as u32;
            if m == 0 {
                continue;
            }
            let a = (m * c.a as u32 + 127) / 255;
            let shadow = (a << 24)
                | (((c.r as u32 * a + 127) / 255) << 16)
                | (((c.g as u32 * a + 127) / 255) << 8)
                | ((c.b as u32 * a + 127) / 255);
            let i = y as usize * w + x as usize;
            let src = buf[i];
            // Conteúdo por cima da sombra: src + sombra · (1 − αsrc).
            buf[i] = blend_pm_layer(shadow, src, 256);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas_px(w: u32, h: u32, f: impl FnOnce(&mut Canvas)) -> Vec<u32> {
        let mut buf = vec![0u32; (w * h) as usize];
        let mut c = Canvas::new(&mut buf, w, h);
        f(&mut c);
        buf
    }

    #[test]
    fn fill_and_clip() {
        let px = canvas_px(4, 4, |c| {
            c.clear(Color::WHITE);
            c.set_clip(Rect::new(0.0, 0.0, 2.0, 4.0));
            c.fill_rect(Rect::new(0.0, 0.0, 4.0, 1.0), Color::rgb(255, 0, 0));
        });
        assert_eq!(px[0], 0xff0000);
        assert_eq!(px[1], 0xff0000);
        assert_eq!(px[2], 0xffffff, "fora do clip");
        assert_eq!(px[4], 0xffffff);
    }

    #[test]
    fn alpha_blend() {
        let px = canvas_px(1, 1, |c| {
            c.clear(Color::WHITE);
            c.fill_rect(Rect::new(0.0, 0.0, 1.0, 1.0), Color::rgba(0, 0, 0, 128));
        });
        assert_eq!(px[0] & 0xff, 127);
    }

    struct NoGlyphs;
    impl GlyphSource for NoGlyphs {
        fn for_each_glyph(&self, _: &str, _: &FontSpec, _: &mut dyn FnMut(f32, &GlyphBitmap)) {}
    }

    fn draw(w: u32, h: u32, items: &[DisplayItem]) -> Vec<u32> {
        canvas_px(w, h, |c| {
            c.clear(Color::WHITE);
            c.draw_list(items, 0.0, 0.0, 1.0, &NoGlyphs);
        })
    }

    fn shadow(blur: f32, spread: f32, inset: bool) -> Shadow {
        Shadow {
            x: 0.0,
            y: 0.0,
            blur,
            spread,
            color: Color::BLACK,
            inset,
        }
    }

    #[test]
    fn box_shadow_outside_only() {
        let rect = Rect::new(20.0, 20.0, 20.0, 20.0);
        let px = draw(
            60,
            60,
            &[DisplayItem::BoxShadow {
                rect,
                radius: 4.0,
                shadow: shadow(8.0, 0.0, false),
            }],
        );
        let at = |x: usize, y: usize| px[y * 60 + x] & 0xff;
        assert_eq!(
            at(30, 30),
            255,
            "dentro da caixa a sombra externa não pinta"
        );
        assert!(at(18, 30) < 200, "perto da borda escurece");
        assert!(at(12, 30) > at(18, 30), "e clareia com a distância");
        assert_eq!(at(1, 1), 255, "longe não chega");
        assert_eq!(at(18, 30), at(41, 30), "simétrica");
        // Anel nítido (Tailwind `ring`): spread sem desfoque.
        let px = draw(
            60,
            60,
            &[DisplayItem::BoxShadow {
                rect,
                radius: 0.0,
                shadow: shadow(0.0, 2.0, false),
            }],
        );
        assert_eq!(px[30 * 60 + 18] & 0xff, 0);
        assert_eq!(px[30 * 60 + 17] & 0xff, 255);
        assert_eq!(px[30 * 60 + 25] & 0xff, 255);
    }

    #[test]
    fn inset_shadow_inside_only() {
        let rect = Rect::new(10.0, 10.0, 40.0, 40.0);
        let px = draw(
            60,
            60,
            &[DisplayItem::BoxShadow {
                rect,
                radius: 0.0,
                shadow: shadow(6.0, 0.0, true),
            }],
        );
        let at = |x: usize, y: usize| px[y * 60 + x] & 0xff;
        assert_eq!(at(5, 30), 255, "fora não pinta");
        assert!(at(10, 30) < 200, "escurece junto da borda interna");
        assert_eq!(at(30, 30), 255, "o miolo fica limpo");
    }

    fn rect_item(x: f32, w: f32, color: Color) -> DisplayItem {
        DisplayItem::Rect {
            rect: Rect::new(x, 0.0, w, 10.0),
            color,
        }
    }

    #[test]
    fn group_opacity_composites_once() {
        // Dois retângulos pretos sobrepostos num grupo de opacidade 0.5: a
        // sobreposição não fica mais escura (diferente de esmaecer cada um).
        let mut l = Layer::new(Rect::new(0.0, 0.0, 30.0, 10.0));
        l.opacity = 0.5;
        let items = [
            DisplayItem::PushLayer(Box::new(l)),
            rect_item(0.0, 20.0, Color::BLACK),
            rect_item(10.0, 20.0, Color::BLACK),
            DisplayItem::PopLayer,
            rect_item(40.0, 5.0, Color::rgb(255, 0, 0)),
        ];
        let px = draw(50, 10, &items);
        let (a, b) = (px[5 * 50 + 5] & 0xff, px[5 * 50 + 15] & 0xff);
        assert!(a.abs_diff(127) <= 1, "{a}");
        assert_eq!(a, b, "sobreposição igual");
        assert_eq!(px[5 * 50 + 35], 0xffffff, "fora do grupo");
        assert_eq!(px[5 * 50 + 42], 0xff0000, "itens depois do grupo continuam");
    }

    #[test]
    fn layer_transform_rotates_content() {
        // Barra horizontal girada 90° em torno do centro (20, 20) vira vertical.
        let mut l = Layer::new(Rect::new(0.0, 15.0, 40.0, 10.0));
        l.transform = Some(
            Affine::translate(20.0, 20.0)
                .then(&Affine::rotate(90.0))
                .then(&Affine::translate(-20.0, -20.0)),
        );
        let items = [
            DisplayItem::PushLayer(Box::new(l)),
            DisplayItem::Rect {
                rect: Rect::new(0.0, 15.0, 40.0, 10.0),
                color: Color::BLACK,
            },
            DisplayItem::PopLayer,
        ];
        let px = draw(40, 40, &items);
        let at = |x: usize, y: usize| px[y * 40 + x] & 0xff;
        assert_eq!(at(20, 2), 0, "topo da barra vertical");
        assert_eq!(at(20, 37), 0);
        assert_eq!(at(3, 20), 255, "a barra horizontal sumiu");
    }

    #[test]
    fn layer_filters_blur_and_grayscale() {
        let mut l = Layer::new(Rect::new(10.0, 10.0, 10.0, 10.0));
        l.filters = vec![Filter::Grayscale(1.0), Filter::Blur(2.0)];
        let items = [
            DisplayItem::PushLayer(Box::new(l)),
            DisplayItem::Rect {
                rect: Rect::new(10.0, 10.0, 10.0, 10.0),
                color: Color::rgb(255, 0, 0),
            },
            DisplayItem::PopLayer,
        ];
        let px = draw(30, 30, &items);
        let p = px[15 * 30 + 15];
        let (r, g) = ((p >> 16) & 0xff, (p >> 8) & 0xff);
        assert_eq!(r, g, "cinza: {p:06x}");
        assert!(px[15 * 30 + 8] & 0xff < 255, "o desfoque espalha para fora");
    }

    #[test]
    fn backdrop_blurs_what_is_behind() {
        // Listras pretas e brancas; o vidro por cima as mistura em cinza.
        let mut items: Vec<DisplayItem> = (0..10)
            .map(|i| rect_item(i as f32 * 4.0, 2.0, Color::BLACK))
            .collect();
        let mut l = Layer::new(Rect::default());
        l.backdrop = vec![Filter::Blur(3.0)];
        l.backdrop_rect = Rect::new(10.0, 0.0, 20.0, 10.0);
        items.push(DisplayItem::PushLayer(Box::new(l)));
        items.push(DisplayItem::PopLayer);
        let px = draw(40, 10, &items);
        let v = px[5 * 40 + 20] & 0xff;
        assert!(v > 60 && v < 200, "cinza sob o vidro: {v}");
        assert_eq!(px[5 * 40 + 1] & 0xff, 0, "fora do vidro fica nítido");
    }

    #[test]
    fn rounded_corners_are_soft() {
        let px = canvas_px(20, 20, |c| {
            c.clear(Color::WHITE);
            c.fill_round_rect(Rect::new(0.0, 0.0, 20.0, 20.0), 8.0, Color::BLACK);
        });
        assert_eq!(px[0], 0xffffff, "canto externo continua branco");
        assert_eq!(px[10 * 20 + 10], 0x000000, "centro preenchido");
    }
}
