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
//!
//! Camadas vivas (`Layer::live`, animadas pelo motor) e o que é pintado por
//! cima delas ficam num cache de bitmaps entre quadros (módulo `cache`).

mod cache;
mod fx;
mod line;
mod path;

pub use cache::{cache_bytes, next_frame, release_cache, without_cache};
pub use path::Path;

use std::cell::Cell;
use std::hash::Hasher;

use cache::{Area, Entry, Fx};

use rush_gfx::{
    Affine, Blend, ClipShape, Color, DisplayItem, Filter, FontSpec, GlyphBitmap, GlyphSource,
    Gradient, GradientKind, Image, Layer, Mask, MaskComposite, MaskImage, Radii, Rect, Shadow,
    Tiles,
};

/// Teto de pixels de um buffer de camada (≈ 16 MiB). Camadas maiores são
/// rasterizadas em escala menor.
const MAX_LAYER_PX: usize = 4 << 20;

/// Teto de pixels do bitmap guardado de uma camada viva (o conteúdo inteiro,
/// não só a parte visível).
const LIVE_MAX_PX: usize = 4 << 20;

/// Teto de pixels de um grupo guardado (itens por cima de uma camada viva).
const GROUP_MAX_PX: usize = 6 << 20;
/// Pixels que justificam mais uma thread numa pintura.
const THREAD_PX: usize = 384 * 384;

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

/// Posição na grade de pixels. O meio vai sempre para cima (`f32::round`
/// afasta do zero): um texto que começa acima da faixa, ou da parte repintada,
/// não pode cair uma linha fora do lugar que tem no resto da tela.
#[inline]
fn grid(v: f32) -> f32 {
    (v + 0.5).floor()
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

/// Compõe `src` (pré-multiplicado, linhas de `sw`) sobre `dst` (linhas de
/// `dw`), `n` pixels por linha. Uma área do tamanho da tela vai em faixas,
/// uma por thread.
fn over(dst: &mut [u32], dw: usize, src: &[u32], sw: usize, n: usize, k: u32, premul: bool) {
    let rows = dst.len().div_ceil(dw);
    let line = |dst: &mut [u32], src: &[u32]| {
        for (d, &p) in dst.iter_mut().zip(src) {
            if p != 0 {
                *d = if premul {
                    blend_pm_layer(*d, p, k)
                } else {
                    blend_pm(*d, p, k)
                };
            }
        }
    };
    let part = |dst: &mut [u32], src: &[u32]| {
        for (d, s) in dst.chunks_mut(dw).zip(src.chunks(sw)) {
            let n = n.min(d.len());
            line(&mut d[..n], &s[..n]);
        }
    };
    if rows * n < 512 * 512 {
        return part(dst, src);
    }
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let each = rows.div_ceil(cpus.clamp(1, 6));
    std::thread::scope(|scope| {
        for (d, s) in dst.chunks_mut(each * dw).zip(src.chunks(each * sw)) {
            scope.spawn(move || part(d, s));
        }
    });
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

/// Tabelas recentes por thread (as paradas são a chave).
const GRAD_LUT_CACHE: usize = 32;

/// Paradas de um degradê e a tabela de cores delas.
type LutEntry = (Vec<(Color, f32)>, bool, std::rc::Rc<[u32]>);

thread_local! {
    /// Tabelas de degradê já calculadas, a mais recente no fim. Um padrão
    /// ladrilhado (`background-size: 64px`) pinta o mesmo degradê centenas
    /// de vezes por quadro: refazer as 1024 cores em cada ladrilho custava
    /// mais que pintar os pixels.
    static GRAD_LUTS: std::cell::RefCell<Vec<LutEntry>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// [`build_gradient_lut`] com cache por thread.
fn gradient_lut(g: &Gradient) -> std::rc::Rc<[u32]> {
    GRAD_LUTS.with(|c| {
        let mut c = c.borrow_mut();
        let same = |e: &LutEntry| e.0 == g.stops && e.1 == g.repeating;
        if let Some(i) = c.iter().rposition(same) {
            let e = c.remove(i);
            let lut = e.2.clone();
            c.push(e);
            return lut;
        }
        let lut: std::rc::Rc<[u32]> = build_gradient_lut(g).into();
        if c.len() >= GRAD_LUT_CACHE {
            c.remove(0);
        }
        c.push((g.stops.clone(), g.repeating, lut.clone()));
        lut
    })
}

/// Tabela pré-multiplicada (0xAARRGGBB) das cores de `g` em `t` = 0..1 (num
/// degradê que se repete, uma volta).
fn build_gradient_lut(g: &Gradient) -> Vec<u32> {
    let (from, len) = if g.repeating { g.period() } else { (0.0, 1.0) };
    (0..GRAD_LUT)
        .map(|i| {
            let c = g.at(from + len * i as f32 / (GRAD_LUT - 1) as f32);
            let a = c.a as u32;
            let pm = |v: u8| (v as u32 * a + 127) / 255;
            (a << 24) | (pm(c.r) << 16) | (pm(c.g) << 8) | pm(c.b)
        })
        .collect()
}

/// `blend_pm(dst, src, 256)` com dois canais por multiplicação (mesmo
/// arredondamento): composição de bitmaps inteiros sobre o destino opaco.
#[inline]
fn over_opaque(dst: u32, src: u32) -> u32 {
    let a = src >> 24;
    if a == 255 {
        return src & 0x00ff_ffff;
    }
    if a == 0 {
        return dst;
    }
    let inv = 255 - a;
    // ⌊(d·inv + 127) / 255⌋ = (y + 1 + (y >> 8)) >> 8, com y = d·inv + 127.
    let y = (dst & 0x00ff_00ff) * inv + 0x007f_007f;
    let rb = ((y + 0x0001_0001 + ((y >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    let y = ((dst >> 8) & 0xff) * inv + 0x7f;
    let g = (y + 1 + (y >> 8)) >> 8;
    let mut rb = (src & 0x00ff_00ff) + rb;
    // Satura cada canal em 255 (só com pixel pré-multiplicado inválido).
    let over = (rb >> 8) & 0x0001_0001;
    rb = (rb | (over * 0xff)) & 0x00ff_00ff;
    let g = (((src >> 8) & 0xff) + g).min(255);
    rb | (g << 8)
}

/// [`lerp_px`] sem desvios (mesmo resultado): para laços quentes, onde
/// `a == b` é imprevisível.
#[inline(always)]
fn mix_px(a: u32, b: u32, t: u32) -> u32 {
    let s = 256 - t;
    let rb = (((a & 0x00ff_00ff) * s + (b & 0x00ff_00ff) * t) >> 8) & 0x00ff_00ff;
    let ag = (((a >> 8) & 0x00ff_00ff) * s + ((b >> 8) & 0x00ff_00ff) * t) & 0xff00_ff00;
    rb | ag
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

/// Cantos arredondados de uma área pintada (fundo, degradê, imagem): diz se
/// uma linha cruza algum canto e dá a cobertura dos pixels nela. Raio único
/// usa o cálculo de sempre (caminho rápido).
struct Corners {
    r: Rect,
    radii: Radii,
    uniform: Option<f32>,
    top: f32,
    bottom: f32,
    active: bool,
}

impl Corners {
    fn new(r: &Rect, radii: &Radii) -> Self {
        let uniform = radii.as_uniform().map(|u| u.min(r.w / 2.0).min(r.h / 2.0));
        let (radii, top, bottom) = match uniform {
            Some(u) => (Radii::uniform(u), r.y + u, r.bottom() - u),
            None => {
                let f = radii.fit(r.w, r.h);
                let (t, b) = (f.y[0].max(f.y[1]), f.y[2].max(f.y[3]));
                (f, r.y + t, r.bottom() - b)
            }
        };
        Corners {
            r: *r,
            radii,
            uniform,
            top,
            bottom,
            active: radii.max() >= 0.5,
        }
    }

    #[inline]
    fn row(&self, py: f32) -> bool {
        self.active && (py < self.top || py > self.bottom)
    }

    #[inline]
    fn cov(&self, px: f32, py: f32) -> f32 {
        match self.uniform {
            Some(u) => round_coverage(px, py, &self.r, u),
            None => fx::corners_cov(px, py, &self.r, &self.radii),
        }
    }
}

/// Para cada linha de centro `py`, a faixa [x0, x1) de pixels inteiros dentro
/// de `r` (cantos `radii`), a pelo menos 1 px das bordas e fora das curvas.
fn interior_skip(r: &Rect, radii: &Radii) -> impl Fn(f32) -> Option<(i32, i32)> {
    let (r, radii) = (*r, *radii);
    move |py| {
        if r.w <= 2.0 || r.h <= 2.0 || py < r.y + 1.0 || py > r.bottom() - 1.0 {
            return None;
        }
        let (mut x0, mut x1) = (r.x + 1.0, r.right() - 1.0);
        let top = r.y + radii.y[0].max(radii.y[1]) + 1.0;
        let bottom = r.bottom() - radii.y[2].max(radii.y[3]) - 1.0;
        if py < top || py > bottom {
            x0 += radii.x[0].max(radii.x[3]);
            x1 -= radii.x[1].max(radii.x[2]);
        }
        let (a, b) = (x0.ceil() as i32, x1.floor() as i32);
        (b > a).then_some((a, b))
    }
}

/// Lado da borda (topo, direita, base, esquerda) a que pertence o ponto:
/// o de menor distância relativa à largura, o que divide os cantos na
/// diagonal entre o canto externo e o interno.
fn border_side(px: f32, py: f32, r: &Rect, w: [f32; 4]) -> usize {
    let d = [py - r.y, r.right() - px, r.bottom() - py, px - r.x];
    let mut best = (f32::INFINITY, 0);
    for i in 0..4 {
        if w[i] > 0.0 {
            let k = d[i] / w[i];
            if k < best.0 {
                best = (k, i);
            }
        }
    }
    best.1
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
    /// Como pintar os quadros vivos ([`Hole`]).
    hole: Hole,
}

/// Como um [`DisplayItem::Frame`] é pintado. O destino não tem canal para a
/// transparência do buraco; quem compõe a janela a tira da diferença entre
/// uma pintura com os buracos pretos e outra com eles brancos (`T = branco −
/// preto`), que vale através de qualquer camada, opacidade, máscara ou
/// recorte. Ver [`Canvas::hole_plane`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hole {
    /// A pintura da página: preto onde o quadro é opaco, nada onde não é.
    #[default]
    Page,
    /// Todos os quadros pretos.
    Black,
    /// Todos os quadros brancos.
    White,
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
            hole: Hole::Page,
        }
    }

    /// Canvas de camada (ver [`Canvas::layer`]) que pinta os buracos dos
    /// quadros como este.
    fn sublayer<'b>(hole: Hole, px: &'b mut [u32], w: usize, h: usize) -> Canvas<'b> {
        let mut c = Canvas::layer(px, w, h);
        c.hole = hole;
        c
    }

    /// Semente de hash de um bitmap guardado: pinturas com buracos de outra
    /// cor, ou com outras fontes, não dividem o cache com a da página.
    fn seed(&self, base: u64, glyphs: &dyn GlyphSource) -> u64 {
        (base | (self.hole as u64) << 32) ^ glyphs.version().rotate_left(40)
    }

    /// Escolhe como os quadros vivos são pintados.
    pub fn set_hole(&mut self, hole: Hole) {
        self.hole = hole;
    }

    /// Transparência (0..=255) dos quadros vivos em `r` (px do destino,
    /// inteiros): quanto do quadro de dentro aparece em cada pixel, com tudo
    /// que a página pinta por cima dele. `paint` pinta a página inteira na
    /// tela recebida (já recortada; coordenadas do destino deslocadas por
    /// `-r.x`, `-r.y`), uma vez com os buracos pretos e outra brancos.
    pub fn hole_plane(w: u32, h: u32, premul: bool, paint: &dyn Fn(&mut Canvas)) -> Vec<u8> {
        let n = w as usize * h as usize;
        let run = |hole: Hole| {
            let mut px = vec![0u32; n];
            let mut c = if premul {
                Canvas::new_transparent(&mut px, w, h)
            } else {
                Canvas::new(&mut px, w, h)
            };
            c.hole = hole;
            paint(&mut c);
            px
        };
        let black = run(Hole::Black);
        let white = run(Hole::White);
        black
            .iter()
            .zip(&white)
            .map(|(b, w)| {
                let t = ((w >> 8) & 0xff).saturating_sub((b >> 8) & 0xff);
                // Arredondamentos das camadas: as pontas são exatas.
                match t {
                    0..=2 => 0,
                    253.. => 255,
                    t => t as u8,
                }
            })
            .collect()
    }

    /// Canvas transparente e pré-multiplicado, para camadas compostas fora
    /// daqui (o que a página pinta por cima de um vídeo).
    pub fn new_transparent(px: &'a mut [u32], w: u32, h: u32) -> Self {
        Self::layer(px, w as usize, h as usize)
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
            x0: (grid(r.x) as i32).clamp(0, self.w),
            y0: (grid(r.y) as i32).clamp(0, self.h),
            x1: (grid(r.right()) as i32).clamp(0, self.w),
            y1: (grid(r.bottom()) as i32).clamp(0, self.h),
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
            x0: (grid(r.x) as i32).max(self.clip.x0),
            y0: (grid(r.y) as i32).max(self.clip.y0),
            x1: (grid(r.right()) as i32).min(self.clip.x1),
            y1: (grid(r.bottom()) as i32).min(self.clip.y1),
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

    /// Retângulo com um raio por canto (cantos elípticos inclusive). Raios
    /// iguais usam [`Canvas::fill_round_rect`].
    pub fn fill_rrect(&mut self, r: Rect, radii: &Radii, c: Color) {
        if let Some(u) = radii.as_uniform() {
            return self.fill_round_rect(r, u, c);
        }
        let radii = radii.fit(r.w, r.h);
        if radii.max() < 0.5 {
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
        let ca = c.a as u32;
        let pm = self.premul;
        let top = r.y + radii.y[0].max(radii.y[1]);
        let bottom = r.bottom() - radii.y[2].max(radii.y[3]);
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let row = y as usize * w;
            if py >= top && py <= bottom {
                for p in &mut self.px[row + b.x0 as usize..row + b.x1 as usize] {
                    *p = mix(*p, c, ca, pm);
                }
                continue;
            }
            for x in b.x0..b.x1 {
                let cov = fx::corners_cov(x as f32 + 0.5, py, &r, &radii);
                if cov > 0.0 {
                    self.put(row + x as usize, c, (cov * ca as f32) as u32);
                }
            }
        }
    }

    /// Borda arredondada com larguras e cores por lado (topo, direita, base,
    /// esquerda); nos cantos a cor troca na diagonal. Borda uniforme usa
    /// [`Canvas::stroke_round_rect`].
    pub fn stroke_rrect(&mut self, r: Rect, radii: &Radii, widths: [f32; 4], colors: [Color; 4]) {
        let same_w = widths.iter().all(|&v| v == widths[0]);
        let same_c = colors.iter().all(|&v| v == colors[0]);
        if same_w && same_c {
            if let Some(u) = radii.as_uniform() {
                return self.stroke_round_rect(r, u, widths[0], colors[0]);
            }
        }
        let radii = radii.fit(r.w, r.h);
        let b = self.bounds(r);
        if b.is_empty() || colors.iter().all(|c| c.a == 0) || widths.iter().all(|&v| v <= 0.0) {
            return;
        }
        let [wt, wr, wb, wl] = widths;
        let inner = Rect::new(
            r.x + wl,
            r.y + wt,
            (r.w - wl - wr).max(0.0),
            (r.h - wt - wb).max(0.0),
        );
        let ir = radii.shrink(widths);
        let skip = interior_skip(&inner, &ir);
        let w = self.w as usize;
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let row = y as usize * w;
            let hole = skip(py);
            let mut x = b.x0;
            while x < b.x1 {
                if let Some((h0, h1)) = hole {
                    if x >= h0 && x < h1 {
                        x = h1;
                        continue;
                    }
                }
                let px = x as f32 + 0.5;
                let outer = fx::corners_cov(px, py, &r, &radii);
                let inside = if inner.w > 0.0 && inner.h > 0.0 {
                    fx::rrect_cov_radii(px, py, &inner, &ir)
                } else {
                    0.0
                };
                let cov = (outer - inside).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let c = if same_c {
                        colors[0]
                    } else {
                        colors[border_side(px, py, &r, widths)]
                    };
                    self.put(row + x as usize, c, (cov * c.a as f32) as u32);
                }
                x += 1;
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
        // O miolo (dentro da curva interna) não recebe tinta: é pulado.
        let skip = interior_skip(&inner, &Radii::uniform(ir));
        let w = self.w as usize;
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let row = y as usize * w;
            let hole = skip(py);
            for x in b.x0..b.x1 {
                if hole.is_some_and(|(h0, h1)| x >= h0 && x < h1) {
                    continue;
                }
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
        // Lados vizinhos de cores diferentes se encontram na diagonal.
        let split = |i: usize| w[i] > 0.0 && w[(i + 1) % 4] > 0.0 && c[i] != c[(i + 1) % 4];
        if (0..4).any(split) {
            return self.draw_mitered_border(r, w, c);
        }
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

    /// Borda quadrada com cantos em diagonal (triângulos de CSS, relevo).
    fn draw_mitered_border(&mut self, r: Rect, w: [f32; 4], c: [Color; 4]) {
        let (x0, y0) = (grid(r.x), grid(r.y));
        let r = Rect::new(x0, y0, grid(r.right()) - x0, grid(r.bottom()) - y0);
        let [t, rt, b, l] = w;
        let (iw, ih) = ((r.w - l - rt).max(0.0), (r.h - t - b).max(0.0));
        self.fill_rect(Rect::new(x0 + l, y0, iw, t), c[0]);
        self.fill_rect(Rect::new(r.right() - rt, y0 + t, rt, ih), c[1]);
        self.fill_rect(Rect::new(x0 + l, r.bottom() - b, iw, b), c[2]);
        self.fill_rect(Rect::new(x0, y0 + t, l, ih), c[3]);
        let corners = [
            Rect::new(x0, y0, l, t),
            Rect::new(r.right() - rt, y0, rt, t),
            Rect::new(r.right() - rt, r.bottom() - b, rt, b),
            Rect::new(x0, r.bottom() - b, l, b),
        ];
        const SUB: usize = 4;
        for k in corners.iter().filter(|k| !k.is_empty()) {
            let a = self.bounds(*k);
            for y in a.y0..a.y1 {
                for x in a.x0..a.x1 {
                    let mut hits = [0u32; 4];
                    for i in 0..SUB * SUB {
                        let at = |v: usize| (v as f32 + 0.5) / SUB as f32;
                        let (px, py) = (x as f32 + at(i % SUB), y as f32 + at(i / SUB));
                        hits[border_side(px, py, &r, w)] += 1;
                    }
                    for (n, c) in hits.iter().zip(c) {
                        if *n > 0 && c.a > 0 {
                            let i = y as usize * self.w as usize + x as usize;
                            self.put(i, c, c.a as u32 * n / (SUB * SUB) as u32);
                        }
                    }
                }
            }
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
        if !g.rgba.is_empty() {
            let k = (ca * 256) / 255;
            let has_fg = !g.coverage.is_empty();
            for py in y0..y1 {
                let src_row = ((py - y) * gw) as usize;
                let dst = py as usize * w;
                for px in x0..x1 {
                    let idx = src_row + (px - x) as usize;
                    let i = dst + px as usize;
                    let p = g.rgba[idx];
                    if p >> 24 != 0 {
                        self.put_pm(i, p, k);
                    }
                    if has_fg {
                        let cov = g.coverage[idx] as u32;
                        if cov != 0 {
                            self.put(i, c, cov * ca / 255);
                        }
                    }
                }
            }
            return;
        }
        let lut = Self::text_gamma(c);
        for py in y0..y1 {
            let src = ((py - y) * gw) as usize;
            let dst = py as usize * w;
            for px in x0..x1 {
                let cov = g.coverage[src + (px - x) as usize];
                if cov == 0 {
                    continue;
                }
                let i = dst + px as usize;
                self.put(i, c, lut[cov as usize] as u32 * ca / 255);
            }
        }
    }

    /// Correção de cobertura dos glifos pela luminância da cor do texto,
    /// como o Skia do Chrome no Windows (`SkMaskGamma` com os parâmetros
    /// padrão do DirectWrite: gama 1,8 e contraste 1,0). Texto claro ganha
    /// cobertura (sem isso, letra clara pequena sobre fundo escuro sai fina);
    /// texto escuro ganha contraste. A mistura continua no espaço sRGB, e a
    /// tabela já desfaz o que ela faz. 8 níveis de luminância × 256 (2 KB),
    /// calculados uma vez. O alfa da cor não entra (como no Skia).
    fn text_gamma(c: Color) -> &'static [u8; 256] {
        const GAMMA: f32 = 1.8;
        const CONTRAST: f32 = 1.0;
        const LEVELS: usize = 8;
        static LUTS: std::sync::OnceLock<Box<[[u8; 256]; LEVELS]>> = std::sync::OnceLock::new();
        let luts = LUTS.get_or_init(|| {
            let mut t = Box::new([[0u8; 256]; LEVELS]);
            for (lvl, table) in t.iter_mut().enumerate() {
                let src = lvl as f32 / (LEVELS - 1) as f32;
                let dst = 1.0 - src; // fundo presumido: o inverso do texto
                let (lin_src, lin_dst) = (src.powf(GAMMA), dst.powf(GAMMA));
                // O contraste some à medida que o texto fica branco.
                let k = CONTRAST * lin_dst;
                for (i, v) in table.iter_mut().enumerate() {
                    let a = i as f32 / 255.0;
                    let a = a + (1.0 - a) * k * a;
                    let r = if (src - dst).abs() < 1.0 / 256.0 {
                        a
                    } else {
                        let out = (lin_src * a + (1.0 - a) * lin_dst).powf(1.0 / GAMMA);
                        (out - dst) / (src - dst)
                    };
                    *v = (r * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
            t
        });
        // Luminância perceptual da cor (coeficientes Rec. 709 no espaço linear
        // da gama acima), quantizada nos níveis da tabela.
        let lin = |v: u8| (v as f32 / 255.0).powf(GAMMA);
        let l = 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
        let lvl = (l.powf(1.0 / GAMMA) * (LEVELS - 1) as f32).round() as usize;
        &luts[lvl.min(LEVELS - 1)]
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
        glyphs.for_each_glyph_xy(text, font, &mut |pen, dy, g| {
            let gx = grid(x + pen) as i32 + g.left;
            let gy = grid(baseline + dy) as i32 + g.top;
            self.draw_glyph(g, gx, gy, c);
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
    pub fn fill_gradient(&mut self, r: Rect, radii: &Radii, g: &Gradient, alpha: f32) {
        self.fill_gradient_in(r, r, radii, g, alpha);
    }

    /// [`Canvas::fill_gradient`] com a geometria do degradê em `r` (um
    /// ladrilho) e a parte visível em `clip` (cantos `radii`).
    pub fn fill_gradient_in(
        &mut self,
        r: Rect,
        clip: Rect,
        radii: &Radii,
        g: &Gradient,
        alpha: f32,
    ) {
        let b = self.bounds(r.intersect(&clip));
        if b.is_empty() || g.stops.is_empty() || alpha <= 0.0 {
            return;
        }
        let corners = Corners::new(&clip, radii);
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
            GradientKind::Radial { .. } | GradientKind::Conic { .. } => ((0.0, 0.0), 1.0),
        };
        let (mx, my) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        if g.repeating {
            let (from, period) = g.period();
            let k = 1.0 / period.max(1e-6);
            for y in b.y0..b.y1 {
                let py = y as f32 + 0.5;
                let row = y as usize * w;
                let corner_row = corners.row(py);
                for x in b.x0..b.x1 {
                    let px = x as f32 + 0.5;
                    let t = match g.kind {
                        GradientKind::Linear { .. } => {
                            ((px - mx) * dir.0 + (py - my) * dir.1) / len + 0.5
                        }
                        GradientKind::Radial { cx, cy, rx, ry } => {
                            let u = (px - r.x - cx) / rx.max(1e-3);
                            let v = (py - r.y - cy) / ry.max(1e-3);
                            (u * u + v * v).sqrt()
                        }
                        GradientKind::Conic { cx, cy, from_deg } => {
                            let a = (px - r.x - cx).atan2(r.y + cy - py) - from_deg.to_radians();
                            (a / std::f32::consts::TAU).rem_euclid(1.0)
                        }
                    };
                    let src = lut[(((t - from) * k).rem_euclid(1.0) * top + 0.5) as usize];
                    if src == 0 {
                        continue;
                    }
                    let a = if corner_row {
                        (corners.cov(px, py) * ka as f32) as u32
                    } else {
                        ka
                    };
                    self.put_pm(row + x as usize, src, a);
                }
            }
            return;
        }
        let x0 = b.x0 as f32 + 0.5;
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let row = y as usize * w;
            let corner_row = corners.row(py);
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
                            (corners.cov(x as f32 + 0.5, py) * ka as f32) as u32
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
                            (corners.cov(x as f32 + 0.5, py) * ka as f32) as u32
                        } else {
                            ka
                        };
                        self.put_pm(row + x as usize, src, k);
                    }
                }
                GradientKind::Conic { cx, cy, from_deg } => {
                    let dy = py - r.y - cy;
                    let from_rad = from_deg.to_radians();
                    let inv_tau = 1.0 / std::f32::consts::TAU;
                    for x in b.x0..b.x1 {
                        let dx = x as f32 + 0.5 - r.x - cx;
                        // CSS conic-gradient: 0deg no topo (0, -1), sentido horário.
                        let mut ang = dx.atan2(-dy) - from_rad;
                        if ang < 0.0 {
                            ang = ang.rem_euclid(std::f32::consts::TAU);
                        } else if ang >= std::f32::consts::TAU {
                            ang %= std::f32::consts::TAU;
                        }
                        let t = (ang * inv_tau).clamp(0.0, 1.0) * top;
                        let src = lut[(t.min(top) + 0.5) as usize];
                        if src == 0 {
                            continue;
                        }
                        let k = if corner_row {
                            (corners.cov(x as f32 + 0.5, py) * ka as f32) as u32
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
    pub fn draw_image(&mut self, img: &Image, dst: Rect, clip: Rect, radii: &Radii, alpha: f32) {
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
        if sx > 2.0 || sy > 2.0 {
            return self.shrink_image(img, dst, &clip, radii, alpha, b);
        }
        let ka = (alpha.min(1.0) * 256.0) as u32;
        let corners = Corners::new(&clip, radii);
        // Por coluna de destino: coluna de origem (e a vizinha) e peso 0..=256.
        let cols: Vec<(usize, usize, u32)> = (b.x0..b.x1)
            .map(|x| {
                let fx = (x as f32 + 0.5 - dst.x) * sx - 0.5;
                let f = fx.floor();
                let tx = ((fx - f) * 256.0) as u32;
                let x0 = f as i32;
                (
                    x0.clamp(0, iw - 1) as usize,
                    (x0 + 1).clamp(0, iw - 1) as usize,
                    tx,
                )
            })
            .collect();
        let iw = iw as usize;
        // O caso comum (sem cantos, inteira, sobre a página), uma linha por
        // vez: no tamanho da figura é só copiar; senão, a passada vertical
        // numa linha só e depois a horizontal.
        let plain = ka >= 256 && !self.premul;
        let exact = sx == 1.0 && cols.iter().all(|c| c.2 == 0);
        let (ca, cb) = (cols[0].0, cols[cols.len() - 1].1);
        let mut vrow: Vec<u32> = Vec::new();
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let fy = (py - dst.y) * sy - 0.5;
            let f = fy.floor();
            let y0 = f as i32;
            let (r0, r1, ty) = (
                y0.clamp(0, ih - 1) as usize * iw,
                (y0 + 1).clamp(0, ih - 1) as usize * iw,
                ((fy - f) * 256.0) as u32,
            );
            let corner_row = corners.row(py);
            let row = y as usize * w;
            if plain && !corner_row {
                let dst = &mut self.px[row + b.x0 as usize..][..cols.len()];
                let (ra, rb) = (&img.px[r0 + ca..=r0 + cb], &img.px[r1 + ca..=r1 + cb]);
                if exact && ty == 0 {
                    for (d, &p) in dst.iter_mut().zip(ra) {
                        *d = over_opaque(*d, p);
                    }
                    continue;
                }
                vrow.clear();
                vrow.extend(ra.iter().zip(rb).map(|(&p, &q)| mix_px(p, q, ty)));
                for (d, &(c0, c1, tx)) in dst.iter_mut().zip(&cols) {
                    *d = over_opaque(*d, mix_px(vrow[c0 - ca], vrow[c1 - ca], tx));
                }
                continue;
            }
            for (x, &(c0, c1, tx)) in (b.x0..b.x1).zip(&cols) {
                let k = if corner_row {
                    (corners.cov(x as f32 + 0.5, py) * ka as f32) as u32
                } else {
                    ka
                };
                if k == 0 {
                    continue;
                }
                let top = lerp_px(img.px[r0 + c0], img.px[r0 + c1], tx);
                let bot = lerp_px(img.px[r1 + c0], img.px[r1 + c1], tx);
                let src = lerp_px(top, bot, ty);
                if src != 0 {
                    self.put_pm(row + x as usize, src, k);
                }
            }
        }
    }

    /// Imagem bem menor do que os pixels que tem: cada pixel da tela é a
    /// média dos que caem nele (pegar só um deixaria a imagem serrilhada).
    fn shrink_image(
        &mut self,
        img: &Image,
        dst: Rect,
        clip: &Rect,
        radii: &Radii,
        alpha: f32,
        b: IRect,
    ) {
        /// Quantos pixels da imagem contam em cada direção, no máximo.
        const TAPS: usize = 64;
        let spots = |at: f32, step: f32, side: u32| {
            let lo = grid(at * step).max(0.0) as usize;
            let hi = grid((at + 1.0) * step).max(0.0) as usize;
            let lo = lo.min(side as usize - 1);
            let n = hi.min(side as usize).max(lo + 1) - lo;
            let taps = n.min(TAPS);
            (0..taps).map(move |i| lo + (2 * i + 1) * n / (2 * taps))
        };
        let sx = img.width as f32 / dst.w;
        let sy = img.height as f32 / dst.h;
        let ka = (alpha.min(1.0) * 256.0) as u32;
        let corners = Corners::new(clip, radii);
        let cols: Vec<Vec<usize>> = (b.x0..b.x1)
            .map(|x| spots(x as f32 - dst.x, sx, img.width).collect())
            .collect();
        for y in b.y0..b.y1 {
            let rows: Vec<&[u32]> = spots(y as f32 - dst.y, sy, img.height)
                .map(|r| &img.px[r * img.width as usize..][..img.width as usize])
                .collect();
            let py = y as f32 + 0.5;
            let corner_row = corners.row(py);
            let line = y as usize * self.w as usize;
            for (x, cols) in (b.x0..b.x1).zip(&cols) {
                let k = if corner_row {
                    (corners.cov(x as f32 + 0.5, py) * ka as f32) as u32
                } else {
                    ka
                };
                if k == 0 {
                    continue;
                }
                // Dois canais por soma, com 32 bits para cada um.
                let two = |p: u32| u64::from(p & 0x00ff_0000) << 16 | u64::from(p & 0xff);
                let (mut ag, mut rb) = (0u64, 0u64);
                for row in &rows {
                    for &c in cols {
                        ag += two(row[c] >> 8);
                        rb += two(row[c]);
                    }
                }
                let n = (rows.len() * cols.len()) as u32;
                let avg = |v: u32| (v + n / 2) / n;
                let both = |v: u64| avg((v >> 32) as u32) << 16 | avg(v as u32);
                let src = both(ag) << 8 | both(rb);
                if src != 0 {
                    self.put_pm(line + x as usize, src, k);
                }
            }
        }
    }

    /// Um fundo em ladrilhos. O que se repete em pixels inteiros é pintado uma
    /// vez e copiado; o resto, ladrilho por ladrilho, só os que aparecem.
    fn draw_tiles(&mut self, t: &Tiles, ox: f32, oy: f32, scale: f32, glyphs: &dyn GlyphSource) {
        let map =
            |r: &Rect| Rect::new(ox + r.x * scale, oy + r.y * scale, r.w * scale, r.h * scale);
        let (all, clip) = t.area();
        let (all, clip) = (map(&all), map(&clip));
        let seen = self.bounds(all.intersect(&clip));
        let (nx, ny) = (t.count.0 as f32, t.count.1 as f32);
        if seen.is_empty() || nx < 1.0 || ny < 1.0 {
            return;
        }
        let (w, h) = (all.w / nx, all.h / ny);
        let span = |lo: i32, hi: i32, o: f32, t: f32, n: f32| {
            let first = ((lo as f32 - o) / t).floor().clamp(0.0, n - 1.0);
            (
                first as i32,
                ((hi as f32 - o) / t).ceil().clamp(1.0, n) as i32,
            )
        };
        let (i0, i1) = span(seen.x0, seen.x1, all.x, w, nx);
        let (j0, j1) = span(seen.y0, seen.y1, all.y, h, ny);
        let many = (i1 - i0) as i64 * (j1 - j0) as i64;
        // Menores que um pixel, não há como ver um por um.
        let crowd = many > 1 << 16;
        let whole = |t: f32, n: f32| crowd || (t - t.round()).abs() * n < 0.02;
        let (tw, th) = (w.round().max(1.0) as i32, h.round().max(1.0) as i32);
        if many > 4 && whole(w, nx) && whole(h, ny) && tw as i64 * th as i64 <= 1 << 20 {
            if let Some((x0, y0, img)) = self.pattern(t, (all.x, all.y), (tw, th), scale, glyphs) {
                let (DisplayItem::Gradient { radii, .. } | DisplayItem::Image { radii, .. }) =
                    &t.first
                else {
                    return;
                };
                let radii = radii.scale(scale);
                let (bw, bh) = (img.width as i32, img.height as i32);
                let saved = self.clip;
                self.clip = seen;
                let start = |lo: i32, o: i32, b: i32| o + (lo - o).div_euclid(b) * b;
                for y in (start(seen.y0, y0, bh)..seen.y1).step_by(bh as usize) {
                    for x in (start(seen.x0, x0, bw)..seen.x1).step_by(bw as usize) {
                        let dst = Rect::new(x as f32, y as f32, bw as f32, bh as f32);
                        self.draw_image(&img, dst, clip, &radii, 1.0);
                    }
                }
                self.clip = saved;
                return;
            }
        }
        for j in j0..j1 {
            let row: Vec<DisplayItem> = (i0..i1).map(|i| t.tile(i, j)).collect();
            self.draw_list_inner(&row, ox, oy, scale, glyphs);
        }
    }

    /// Um bloco do padrão de `t`, em ladrilhos de `tw` × `th` pixels, e o
    /// pixel onde ele começa; `at` é o canto do primeiro ladrilho.
    fn pattern(
        &self,
        t: &Tiles,
        at: (f32, f32),
        (tw, th): (i32, i32),
        scale: f32,
        glyphs: &dyn GlyphSource,
    ) -> Option<(i32, i32, Image)> {
        let (x0, y0) = (at.0.floor(), at.1.floor());
        // Um período, com o vizinho de cima e o da esquerda, que entram por
        // um pedaço quando o canto não cai num pixel inteiro.
        let mut items = Vec::with_capacity(4);
        for (i, j) in [(-1, -1), (0, -1), (-1, 0), (0, 0)] {
            let mut d = t.tile(0, 0);
            let (DisplayItem::Gradient {
                rect, clip, radii, ..
            }
            | DisplayItem::Image {
                rect, clip, radii, ..
            }) = &mut d
            else {
                return None;
            };
            *rect = Rect::new(
                (at.0 - x0 + (i * tw) as f32) / scale,
                (at.1 - y0 + (j * th) as f32) / scale,
                tw as f32 / scale,
                th as f32 / scale,
            );
            (*clip, *radii) = (*rect, Radii::default());
            items.push(d);
        }
        let (pw, ph) = (tw as usize, th as usize);
        let mut one = vec![0u32; pw * ph];
        Canvas::layer(&mut one, pw, ph).draw_list_inner(&items, 0.0, 0.0, scale, glyphs);
        // Vários por bloco: copiar de poucos em poucos pixels sai caro.
        let (kx, ky) = ((256 / pw).max(1), (64 / ph).max(1));
        let mut px = Vec::with_capacity(pw * kx * ph * ky);
        for _ in 0..ky {
            for row in one.chunks_exact(pw) {
                (0..kx).for_each(|_| px.extend_from_slice(row));
            }
        }
        let img = Image {
            width: (pw * kx) as u32,
            height: (ph * ky) as u32,
            px,
        };
        Some((x0 as i32, y0 as i32, img))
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
        cache::expire();
        let base = self.clip;
        let area = (base.x1 - base.x0).max(0) as usize * (base.y1 - base.y0).max(0) as usize;
        if area > 512 * 512
            && !self.premul
            && self.w > 0
            && items.len() >= 16
            && !has_cross_stripe_effects(items)
        {
            self.draw_list_parallel_clipped(items, ox, oy, scale, glyphs, base);
        } else {
            self.draw_list_inner(items, ox, oy, scale, glyphs);
        }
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

    /// Desenha uma display list em paralelo por faixas horizontais quando o
    /// alvo e a lista comportam paralelismo; caso contrário usa `draw_list_inner`.
    pub fn draw_list_parallel(
        &mut self,
        items: &[DisplayItem],
        ox: f32,
        oy: f32,
        scale: f32,
        glyphs: &dyn GlyphSource,
    ) {
        STATS.with(|s| s.set((0, 0)));
        cache::expire();
        let base = self.clip;
        if !self.premul && self.w > 0 && items.len() >= 16 && !has_cross_stripe_effects(items) {
            self.draw_list_parallel_clipped(items, ox, oy, scale, glyphs, base);
        } else {
            self.draw_list_inner(items, ox, oy, scale, glyphs);
        }
    }

    fn draw_list_parallel_clipped(
        &mut self,
        items: &[DisplayItem],
        ox: f32,
        oy: f32,
        scale: f32,
        glyphs: &dyn GlyphSource,
        base: IRect,
    ) {
        let n_threads = std::thread::available_parallelism()
            .map_or(2, |n| n.get())
            .clamp(1, 8);
        // Criar e esperar as threads custa mais que pintar uma faixa de
        // rolagem: cada uma leva um pedaço que valha a pena.
        let n_threads = n_threads.min(px_of(&base) / THREAD_PX);
        if n_threads <= 1 {
            self.draw_list_inner(items, ox, oy, scale, glyphs);
            return;
        }
        let y_start = base.y0.max(0) as usize;
        let y_end = (base.y1 as usize).min(self.h as usize);
        if y_start >= y_end {
            return;
        }
        // O desfoque do fundo lê as linhas de cima e de baixo, que são de
        // outra faixa: essas camadas são pintadas entre um lote e outro.
        let mut rest = items;
        while !rest.is_empty() {
            let cut = blurred_glass(rest);
            let (run, tail) = rest.split_at(cut.start);
            if run.len() < 16 {
                self.draw_items(run, ox, oy, scale, glyphs, base);
            } else {
                self.draw_stripes(
                    run,
                    ox,
                    oy,
                    scale,
                    glyphs,
                    base,
                    (y_start, y_end, n_threads),
                );
            }
            // O recorte que vale para o que vem depois.
            let last = run.iter().rev().find_map(|it| match it {
                DisplayItem::Clip(r) => Some(r),
                _ => None,
            });
            let clip = last.map(|r| {
                let r = r.map(|r| {
                    Rect::new(ox + r.x * scale, oy + r.y * scale, r.w * scale, r.h * scale)
                });
                clip_in(base, r)
            });
            let clip = clip.unwrap_or(self.clip);
            let (glass, tail) = tail.split_at(cut.end - cut.start);
            self.clip = base;
            self.draw_items(glass, ox, oy, scale, glyphs, base);
            self.clip = clip;
            rest = tail;
        }
        self.clip = base;
    }

    /// Pinta `items` (sem camadas que leiam as linhas vizinhas) em faixas,
    /// cada uma numa thread. `rows`: da primeira à última linha, e quantas
    /// faixas.
    #[allow(clippy::too_many_arguments)]
    fn draw_stripes(
        &mut self,
        items: &[DisplayItem],
        ox: f32,
        oy: f32,
        scale: f32,
        glyphs: &dyn GlyphSource,
        base: IRect,
        (y_start, y_end, n_threads): (usize, usize, usize),
    ) {
        let vis_top = (base.y0 as f32 - oy) / scale;
        let vis_bottom = (base.y1 as f32 - oy) / scale;
        let snap = TextSnapshot::build(items, scale, vis_top, vis_bottom, glyphs);
        let (w, clip) = (self.w as usize, self.clip);
        let rows = y_end - y_start;
        let stripe_rows = rows.div_ceil(n_threads).max(64);
        let slice = &mut self.px[y_start * w..y_end * w];
        std::thread::scope(|scope| {
            for (idx, chunk) in slice.chunks_mut(stripe_rows * w).enumerate() {
                let sy0 = y_start + idx * stripe_rows;
                let sh = (chunk.len() / w) as u32;
                let mut c = Canvas::new(chunk, self.w as u32, sh);
                c.hole = self.hole;
                let base = IRect {
                    x0: base.x0,
                    y0: 0,
                    x1: base.x1,
                    y1: sh as i32,
                };
                c.clip = base.intersect(&IRect {
                    y0: clip.y0 - sy0 as i32,
                    y1: clip.y1 - sy0 as i32,
                    ..clip
                });
                let snap_ref = &snap;
                scope.spawn(move || {
                    c.draw_items(items, ox, oy - sy0 as f32, scale, snap_ref, base);
                });
            }
        });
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
        self.draw_items(items, ox, oy, scale, glyphs, base);
    }

    /// Desenha `items` a partir do recorte corrente; `Clip` recorta dentro
    /// de `base` (o recorte de quem contém a lista).
    fn draw_items(
        &mut self,
        items: &[DisplayItem],
        ox: f32,
        oy: f32,
        scale: f32,
        glyphs: &dyn GlyphSource,
        base: IRect,
    ) {
        let vis_top = (base.y0 as f32 - oy) / scale;
        let vis_bottom = (base.y1 as f32 - oy) / scale;
        let map =
            |r: &Rect| Rect::new(ox + r.x * scale, oy + r.y * scale, r.w * scale, r.h * scale);
        // Já passou uma camada viva neste nível: o que vem por cima dela não
        // muda entre quadros e vai para o cache em grupos.
        let mut over_live = false;
        let mut i = 0;
        while i < items.len() {
            if over_live {
                let end = group_end(items, i);
                if end > i {
                    self.draw_group(&items[i..end], ox, oy, scale, glyphs, base);
                    i = end;
                    continue;
                }
            }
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
                over_live |= l.live || has_live(inner);
                continue;
            }
            let (top, bottom) = item.y_range();
            if bottom < vis_top || top > vis_bottom {
                continue;
            }
            match item {
                DisplayItem::Clip(r) => self.clip = clip_in(base, r.as_ref().map(&map)),
                DisplayItem::Tiles(t) => self.draw_tiles(t, ox, oy, scale, glyphs),
                DisplayItem::Gradient {
                    rect,
                    clip,
                    radii,
                    gradient,
                    alpha,
                } => {
                    let radii = radii.scale(scale);
                    let clip = map(clip);
                    if let GradientKind::Radial { cx, cy, rx, ry } = gradient.kind {
                        let g = Gradient {
                            kind: GradientKind::Radial {
                                cx: cx * scale,
                                cy: cy * scale,
                                rx: rx * scale,
                                ry: ry * scale,
                            },
                            stops: gradient.stops.clone(),
                            repeating: gradient.repeating,
                        };
                        self.fill_gradient_in(map(rect), clip, &radii, &g, *alpha);
                    } else if let GradientKind::Conic { cx, cy, from_deg } = gradient.kind {
                        let g = Gradient {
                            kind: GradientKind::Conic {
                                cx: cx * scale,
                                cy: cy * scale,
                                from_deg,
                            },
                            stops: gradient.stops.clone(),
                            repeating: gradient.repeating,
                        };
                        self.fill_gradient_in(map(rect), clip, &radii, &g, *alpha);
                    } else {
                        self.fill_gradient_in(map(rect), clip, &radii, gradient, *alpha);
                    }
                }
                DisplayItem::Image {
                    rect,
                    clip,
                    radii,
                    image,
                    alpha,
                } => self.draw_image(image, map(rect), map(clip), &radii.scale(scale), *alpha),
                DisplayItem::RoundBorder {
                    rect,
                    radii,
                    width,
                    color,
                } => {
                    let w = (width * scale).max(1.0);
                    self.stroke_rrect(map(rect), &radii.scale(scale), [w; 4], [*color; 4]);
                }
                DisplayItem::Rect { rect, color } => self.fill_rect(map(rect), *color),
                DisplayItem::RoundRect { rect, radii, color } => {
                    self.fill_rrect(map(rect), &radii.scale(scale), *color)
                }
                DisplayItem::Border {
                    rect,
                    widths,
                    colors,
                    radii,
                    lines,
                } if lines.iter().any(|l| *l != rush_gfx::Line::Solid) => {
                    let w = widths.map(|v| {
                        if v > 0.0 {
                            (v * scale).max(1.0).round()
                        } else {
                            0.0
                        }
                    });
                    self.draw_lines(map(rect), &radii.scale(scale), w, *colors, *lines);
                }
                DisplayItem::Border {
                    rect,
                    widths,
                    colors,
                    radii,
                    ..
                } if !radii.is_zero() => {
                    let w = widths.map(|v| if v > 0.0 { (v * scale).max(1.0) } else { 0.0 });
                    self.stroke_rrect(map(rect), &radii.scale(scale), w, *colors);
                }
                DisplayItem::Border {
                    rect,
                    widths,
                    colors,
                    ..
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
                    radii,
                    shadow,
                } => self.draw_box_shadow(
                    map(rect),
                    &radii.scale(scale),
                    &scale_shadow(shadow, scale),
                ),
                DisplayItem::Frame {
                    rect,
                    radii,
                    opaque,
                    alpha,
                    ..
                } => {
                    let c = match self.hole {
                        Hole::Page if !opaque => continue,
                        Hole::Page | Hole::Black => Color::rgb(0, 0, 0),
                        Hole::White => Color::WHITE,
                    };
                    // Na grade de pixels: o quadro de dentro é composto em
                    // px inteiros.
                    let r = irect_round(&map(rect)).to_rect();
                    self.fill_rrect(r, &radii.scale(scale), c.fade(*alpha));
                }
                DisplayItem::PushLayer(_) | DisplayItem::PopLayer => {}
            }
        }
        self.clip = base;
    }

    /// Desenha um grupo de itens por cima de uma camada viva: rasterizado
    /// num bitmap pré-multiplicado guardado entre quadros e composto aqui.
    /// Deixa o recorte corrente como os `Clip` do grupo deixariam.
    fn draw_group(
        &mut self,
        run: &[DisplayItem],
        ox: f32,
        oy: f32,
        scale: f32,
        glyphs: &dyn GlyphSource,
        base: IRect,
    ) {
        let map =
            |r: &Rect| Rect::new(ox + r.x * scale, oy + r.y * scale, r.w * scale, r.h * scale);
        let start_clip = self.clip;
        // O que pode aparecer na tela toda, e não só neste dano: o grupo
        // guardado serve aos outros. Um `Clip` aberto antes do grupo já veio
        // cortado pelo dano, e aí só o pedaço pedido vale.
        let screen = IRect {
            x0: 0,
            y0: 0,
            x1: self.w,
            y1: self.h,
        };
        let whole = if start_clip == base { screen } else { base };
        let vis_top = (whole.y0 as f32 - oy) / scale;
        let vis_bottom = (whole.y1 as f32 - oy) / scale;
        // Hash do que pode aparecer, área pintada e recorte no fim.
        let mut h = Fx::new(self.seed(0x6772, glyphs));
        let mut area: Option<Rect> = None;
        let mut end_clip = start_clip;
        let mut j = 0;
        while j < run.len() {
            let it = &run[j];
            if let DisplayItem::PushLayer(l) = it {
                let end = matching_pop(run, j + 1);
                let r = map(&l.outer_bounds());
                if !irect_out(&r).intersect(&whole).is_empty() {
                    h.items(&run[j..(end + 1).min(run.len())]);
                    area = Some(area.map_or(r, |a| a.union(&r)));
                }
                j = end + 1;
                continue;
            }
            j += 1;
            let (top, bottom) = it.y_range();
            if bottom < vis_top || top > vis_bottom {
                continue;
            }
            h.item(it);
            if let DisplayItem::Clip(r) = it {
                end_clip = clip_in(base, r.as_ref().map(&map));
            } else {
                let r = map(&it.bounds());
                area = Some(area.map_or(r, |a| a.union(&r)));
            }
        }
        let Some(area) = area.map(|a| irect_out(&a.outset(2.0)).intersect(&whole)) else {
            self.clip = end_clip;
            return;
        };
        let r = area.intersect(&base);
        if r.is_empty() {
            self.clip = end_clip;
            return;
        }
        let (rw, rh) = ((r.x1 - r.x0) as usize, (r.y1 - r.y0) as usize);
        if rw * rh > GROUP_MAX_PX {
            self.draw_items(run, ox, oy, scale, glyphs, base);
            self.clip = end_clip;
            return;
        }
        for v in [ox, oy, scale] {
            h.f(v);
        }
        let shared = start_clip == base && px_of(&area) <= LIVE_MAX_PX;
        let corners = |h: &mut Fx, q: &IRect| {
            h.u64(((q.x0 as u32 as u64) << 32) | q.y0 as u32 as u64);
            h.u64(((q.x1 as u32 as u64) << 32) | q.y1 as u32 as u64);
        };
        if !shared {
            for q in [start_clip, base, r] {
                corners(&mut h, &q);
            }
        }
        let key = h.finish();
        let slot = {
            let mut f = Fx::new(self.seed(0x736c, glyphs));
            f.u64(run.as_ptr() as usize as u64);
            f.u64(run.len() as u64);
            if !shared {
                corners(&mut f, &r);
            }
            f.finish()
        };
        let mut e = cache::take(slot).unwrap_or_else(|| Entry::new(slot));
        let was_new = e.key == 0;
        if !e.cover(key, area_of(&r), || shared.then(|| area_of(&area))) {
            let (ew, eh, ex, ey) = (e.w, e.h, e.x, e.y);
            if paint_tree_debug() {
                eprintln!(
                    "[pintura] grupo refeito: {} itens, {ew}x{eh} em ({ex},{ey}), novo {was_new}",
                    run.len(),
                );
            }
            note_layer(ew * eh * 4);
            let all = IRect {
                x0: 0,
                y0: 0,
                x1: ew as i32,
                y1: eh as i32,
            };
            let shift = |q: IRect| match shared {
                true => all,
                false => IRect {
                    x0: q.x0 - ex,
                    y0: q.y0 - ey,
                    x1: q.x1 - ex,
                    y1: q.y1 - ey,
                }
                .intersect(&all),
            };
            let mut c = Canvas::sublayer(self.hole, &mut e.px, ew, eh);
            c.clip = shift(start_clip);
            c.draw_items(
                run,
                ox - ex as f32,
                oy - ey as f32,
                scale,
                glyphs,
                shift(base),
            );
        }
        let w = self.w as usize;
        let first = (r.y0 - e.y) as usize * e.w + (r.x0 - e.x) as usize;
        for (y, src) in (r.y0..r.y1).zip(e.px[first..].chunks(e.w)) {
            let src = &src[..rw];
            let row = y as usize * w + r.x0 as usize;
            if self.premul {
                for (x, &p) in src.iter().enumerate() {
                    if p != 0 {
                        self.put_pm(row + x, p, 256);
                    }
                }
            } else {
                for (d, &p) in self.px[row..row + rw].iter_mut().zip(src) {
                    *d = over_opaque(*d, p);
                }
            }
        }
        cache::put(e);
        self.clip = end_clip;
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
    pub fn draw_box_shadow(&mut self, rect: Rect, radii: &Radii, sh: &Shadow) {
        let c = sh.color;
        if c.a == 0 || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        // Raio único: as contas de sempre. Raios por canto: forma geral,
        // com o maior raio nas estimativas de faixas.
        let uniform = radii.as_uniform();
        let box_radii = match uniform {
            Some(u) => Radii::uniform(u.min(rect.w / 2.0).min(rect.h / 2.0).max(0.0)),
            None => radii.fit(rect.w, rect.h),
        };
        let radius = box_radii.max();
        // Raios da forma da sombra (caixa expandida pelo `spread`).
        let shape_radii = |shape: &Rect| match uniform {
            Some(_) => {
                let sr = if sh.inset {
                    (radius - sh.spread).max(0.0)
                } else if radius > 0.0 {
                    (radius + sh.spread).max(0.0)
                } else {
                    0.0
                };
                Radii::uniform(sr.min(shape.w / 2.0).min(shape.h / 2.0))
            }
            None => {
                let d = if sh.inset { -sh.spread } else { sh.spread };
                box_radii.grow(d).fit(shape.w, shape.h)
            }
        };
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
            let sr = shape_radii(&shape);
            let area = shape.outset(k + 1.0);
            let b = self.bounds_out(area);
            if b.is_empty() {
                return;
            }
            let mask = (k > 0.0).then(|| {
                let (gx, gy) = (area.x.floor(), area.y.floor());
                let gw = area.right().ceil() as i32 - gx as i32;
                let gh = area.bottom().ceil() as i32 - gy as i32;
                let m = fx::rrect_mask(gw, gh, shape.translate(-gx, -gy), &sr, sigma);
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
                                None => fx::rrect_cov_radii(px, py, &shape, &sr),
                            };
                            let out = if covered {
                                1.0 - fx::rrect_cov_radii(px, py, &rect, &box_radii)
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
            let sr = shape_radii(&shape);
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
                let m = fx::rrect_mask(gw, gh, shape.translate(-gx, -gy), &sr, sigma);
                (gx as i32, gy as i32, m)
            });
            for y in b.y0..b.y1 {
                let py = y as f32 + 0.5;
                // No miolo da forma a sombra interna é nula: pula.
                let inside = if has_shape {
                    fx::interior_span(&shape, sr.max(), k + 1.0, py)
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
                        None if has_shape => fx::rrect_cov_radii(px, py, &shape, &sr),
                        None => 0.0,
                    };
                    let v = (1.0 - m) * fx::rrect_cov_radii(px, py, &rect, &box_radii);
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
            let radii = l.backdrop_radii.scale(scale);
            self.backdrop(r, &radii, &l.backdrop, scale, cc);
        }
        if inner.is_empty() {
            return;
        }
        if sees_through(l, inner) {
            // Só desloca o que tem dentro: pintar direto dá o mesmo, e o
            // vidro fosco de dentro lê a página, não um bitmap vazio.
            let saved = std::mem::replace(&mut self.clip, cc);
            self.draw_list_inner(inner, dev.e, dev.f, scale, glyphs);
            self.clip = saved;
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
        // Recorte arredondado (overflow com border-radius), no espaço do pai.
        let round = l
            .round_clip
            .map(|(r, radii)| (to_dev.map_rect(&r), radii.scale(scale)));
        let k256 = (l.opacity.clamp(0.0, 1.0) * 256.0) as u32;
        // Uma camada que não muda nada em volta de outra viva (o slide já
        // aceso em volta da foto que se aproxima, em tikritica.com): num
        // bitmap próprio ela seria refeita a cada quadro da de dentro.
        if k256 >= 256
            && translation
            && round.is_none()
            && l.filters.is_empty()
            && l.mask.is_none()
            && l.clip_path.is_none()
            && l.blend == Blend::Normal
            && has_live(inner)
            && !inner
                .iter()
                .any(|it| matches!(it, DisplayItem::PushLayer(l) if l.reads_backdrop()))
        {
            // Uma camada viva só anda de pixel em pixel (texto nítido).
            let (x, y) = match l.live {
                true => (dev.e.round(), dev.f.round()),
                false => (dev.e, dev.f),
            };
            let saved = std::mem::replace(&mut self.clip, out);
            self.draw_items(inner, x, y, scale, glyphs, out);
            self.clip = saved;
            return;
        }
        if l.live
            && self.draw_live_layer(
                l,
                inner,
                scale,
                glyphs,
                (&dev, &inv),
                content,
                cc,
                round.as_ref(),
                k256,
            )
        {
            return;
        }
        // O véu de uma janela modal: um item só, com opacidade. Pintar com a
        // cor atenuada dá o mesmo, sem um bitmap do tamanho da tela.
        if let [it @ (DisplayItem::Rect { .. } | DisplayItem::RoundRect { .. })] = inner {
            let direct = translation
                && round.is_none()
                && l.filters.is_empty()
                && l.mask.is_none()
                && l.clip_path.is_none()
                && l.blend == Blend::Normal;
            if direct {
                let mut it = it.clone();
                it.fade(l.opacity.clamp(0.0, 1.0));
                let saved = std::mem::replace(&mut self.clip, cc);
                self.draw_list_inner(&[it], dev.e, dev.f, scale, glyphs);
                self.clip = saved;
                return;
            }
        }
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
        // Camada parada com conteúdo caro (máscara, filtro, muitos itens),
        // repintada porque algo por cima ou por baixo dela anima (a grade
        // com `mask-image` sob o brilho do atlastreino.com): o bitmap fica
        // no cache enquanto o conteúdo e a posição não mudarem.
        let cacheable = l.clip_path.is_none()
            && lw * lh <= LIVE_MAX_PX
            && (!l.filters.is_empty() || l.mask.is_some() || inner.len() >= 24);
        let mut cached = None;
        if cacheable {
            let mut h = Fx::new(self.seed(0x6e6c, glyphs));
            h.items(inner);
            h.filters(&l.filters);
            h.mask(l.mask.as_deref());
            h.f(s);
            if translation {
                h.f(dev.e);
                h.f(dev.f);
            }
            let key = h.finish();
            let slot = {
                let mut f = Fx::new(self.seed(0x6e73, glyphs));
                f.u64(l.owner as u64);
                // A caixa, e não o endereço da lista: um layout novo refaz
                // a lista, e a camada segue a mesma.
                for v in [l.bounds.x, l.bounds.y, l.bounds.w, l.bounds.h] {
                    f.f(v);
                }
                f.u64(inner.len() as u64);
                f.finish()
            };
            let mut e = cache::take(slot).unwrap_or_else(|| Entry::new(slot));
            let need = Area {
                x: x0,
                y: y0,
                w: lw,
                h: lh,
            };
            // O que a tela inteira mostraria da camada.
            let wide = || {
                let screen = Rect::new(0.0, 0.0, self.w as f32, self.h as f32);
                let r = content.intersect(&inv.map_rect(&screen).outset(margin));
                let r = match translation {
                    true => dev.map_rect(&r),
                    false => Rect::new(r.x * s, r.y * s, r.w * s, r.h * s),
                };
                let a = irect_out(&r);
                (px_of(&a) <= LIVE_MAX_PX).then(|| area_of(&a))
            };
            if !e.cover(key, need, wide) {
                let (lw, lh) = (e.w, e.h);
                let u = match translation {
                    true => (dev.e - e.x as f32, dev.f - e.y as f32),
                    false => (-e.x as f32, -e.y as f32),
                };
                note_layer(lw * lh * 4);
                {
                    let mut c = Canvas::sublayer(self.hole, &mut e.px, lw, lh);
                    c.draw_list_inner(inner, u.0, u.1, s, glyphs);
                }
                apply_filters(&mut e.px, lw, lh, &l.filters, s);
                if let Some(mask) = &l.mask {
                    apply_mask(&mut e.px, lw, lh, mask, u, s, glyphs);
                }
            }
            cached = Some(e);
        }
        // O bitmap guardado pode ser maior que o pedaço deste dano.
        let (x0, y0, lw, lh, u) = match &cached {
            Some(e) if translation => (e.x, e.y, e.w, e.h, u),
            Some(e) => (e.x, e.y, e.w, e.h, (-e.x as f32, -e.y as f32)),
            None => (x0, y0, lw, lh, u),
        };
        let mut owned = Vec::new();
        let buf: &[u32] = match &cached {
            Some(e) => &e.px,
            None => {
                owned = vec![0u32; lw * lh];
                note_layer(owned.len() * 4);
                {
                    let mut c = Canvas::sublayer(self.hole, &mut owned, lw, lh);
                    c.draw_list_inner(inner, u.0, u.1, s, glyphs);
                }
                apply_filters(&mut owned, lw, lh, &l.filters, s);
                if let Some(mask) = &l.mask {
                    apply_mask(&mut owned, lw, lh, mask, u, s, glyphs);
                }
                if let Some(cp) = &l.clip_path {
                    apply_clip_path(&mut owned, lw, lh, cp, u, s);
                }
                &owned
            }
        };
        let w = self.w as usize;
        let out = match &round {
            Some((r, _)) => out.intersect(&irect_out(r)),
            None => out,
        };
        let mode = l.blend;
        if translation {
            let ys = out.y0.max(y0)..out.y1.min(y0 + lh as i32);
            let xs = out.x0.max(x0)..out.x1.min(x0 + lw as i32);
            let ys = if round.is_none() && mode == Blend::Normal && !ys.is_empty() && !xs.is_empty()
            {
                // O caso comum, uma linha inteira por vez.
                let n = (xs.end - xs.start) as usize;
                let from = (ys.start - y0) as usize * lw + (xs.start - x0) as usize;
                let to = ys.start as usize * w + xs.start as usize;
                let rows = (ys.end - ys.start) as usize;
                let dst = &mut self.px[to..to + (rows - 1) * w + n];
                over(dst, w, &buf[from..], lw, n, k256, self.premul);
                0..0
            } else {
                ys
            };
            for y in ys.filter(|_| !xs.is_empty()) {
                let at = (y - y0) as usize * lw + (xs.start - x0) as usize;
                let n = (xs.end - xs.start) as usize;
                self.composite_row(&buf[at..at + n], xs.start, y, k256, round.as_ref(), mode);
            }
        } else {
            // Destino → camada, amostrando no centro dos pixels.
            let a = Affine::translate(u.0 - 0.5, u.1 - 0.5)
                .then(&Affine::scale(s, s))
                .then(&inv);
            self.composite_mapped(buf, lw, lh, &a, out, k256, round.as_ref(), mode);
        }
        drop(owned);
        if let Some(e) = cached {
            cache::put(e);
        }
    }

    /// Camada viva: o bitmap do conteúdo inteiro (já filtrado) fica no
    /// cache e cada quadro só o compõe com a matriz nova. Translações são
    /// copiadas com deslocamento inteiro (sem reamostrar: texto nítido);
    /// o resto é reamostrado (bilinear) de um bitmap rasterizado num degrau
    /// de escala fixo. Devolve `false` se a camada é grande demais.
    #[allow(clippy::too_many_arguments)]
    fn draw_live_layer(
        &mut self,
        l: &Layer,
        inner: &[DisplayItem],
        scale: f32,
        glyphs: &dyn GlyphSource,
        (dev, inv): (&Affine, &Affine),
        content: Rect,
        cc: IRect,
        round: Option<&(Rect, Radii)>,
        k256: u32,
    ) -> bool {
        let m = l.transform.unwrap_or(Affine::IDENTITY);
        let translation = m.is_translation();
        let s = scale
            * if translation {
                1.0
            } else {
                live_scale(m.max_scale())
            };
        let (x0, y0) = (
            (content.x * s).floor() as i32,
            (content.y * s).floor() as i32,
        );
        let x1 = (content.right() * s).ceil() as i32;
        let y1 = (content.bottom() * s).ceil() as i32;
        let (lw, lh) = ((x1 - x0).max(0) as usize, (y1 - y0).max(0) as usize);
        if lw == 0 || lh == 0 || lw * lh > LIVE_MAX_PX {
            return false;
        }
        let mut h = Fx::new(self.seed(0x6c69, glyphs));
        h.items(inner);
        h.filters(&l.filters);
        h.mask(l.mask.as_deref());
        h.f(s);
        h.u64(((x0 as u32 as u64) << 32) | y0 as u32 as u64);
        h.u64(((lw as u64) << 32) | lh as u64);
        let key = h.finish();
        let slot = {
            let mut f = Fx::new(self.seed(0x6c73, glyphs));
            f.u64(l.owner as u64);
            f.f(scale);
            f.finish()
        };
        let mut e = cache::take(slot).unwrap_or_else(|| Entry::new(slot));
        if e.key != key || e.w != lw || e.h != lh {
            if paint_tree_debug() {
                eprintln!(
                    "[pintura] camada viva {} refeita: {lw}x{lh}, nova {}, cache {} KiB",
                    l.owner,
                    e.key == 0,
                    cache::cache_bytes() / 1024
                );
            }
            e.reset(key, lw, lh);
            note_layer(lw * lh * 4);
            if l.filters.is_empty() {
                let mut c = Canvas::sublayer(self.hole, &mut e.px, lw, lh);
                let b = c.clip;
                c.draw_items(inner, -x0 as f32, -y0 as f32, s, glyphs, b);
            } else {
                // Filtro animado (`blur()` que diminui numa troca de slide):
                // o conteúdo sem filtro fica num bitmap próprio, com uma
                // folga arredondada para cima, e só o filtro é refeito.
                let src = self.live_content(l, inner, s, glyphs);
                let (cx0, cy0, cw, cpx) = (src.x0, src.y0, src.w, &src.e.px);
                for (y, row) in e.px.chunks_exact_mut(lw).enumerate() {
                    let sy = y as i32 + y0 - cy0;
                    let sx = x0 - cx0;
                    if sy < 0 || sx < 0 || (sy as usize + 1) * cw > cpx.len() {
                        continue;
                    }
                    let from = sy as usize * cw + sx as usize;
                    let n = lw.min(cw.saturating_sub(sx as usize));
                    row[..n].copy_from_slice(&cpx[from..from + n]);
                }
                cache::put(src.e);
            }
            apply_filters(&mut e.px, lw, lh, &l.filters, s);
            if let Some(mask) = &l.mask {
                apply_mask(&mut e.px, lw, lh, mask, (-x0 as f32, -y0 as f32), s, glyphs);
            }
            if let Some(cp) = &l.clip_path {
                apply_clip_path(&mut e.px, lw, lh, cp, (-x0 as f32, -y0 as f32), s);
            }
        }
        let mut out = cc;
        if let Some((r, _)) = round {
            out = out.intersect(&irect_out(r));
        }
        let mode = l.blend;
        if translation {
            // Pixel (bx, by) do bitmap cai em (bx + dx, by + dy) no destino.
            let (dx, dy) = (x0 + grid(dev.e) as i32, y0 + grid(dev.f) as i32);
            let out = out.intersect(&IRect {
                x0: dx,
                y0: dy,
                x1: dx + lw as i32,
                y1: dy + lh as i32,
            });
            let w = self.w as usize;
            let simple = round.is_none() && mode == Blend::Normal && !out.is_empty();
            let plain = simple && k256 >= 256 && !self.premul;
            if simple && !plain {
                let n = (out.x1 - out.x0) as usize;
                let rows = (out.y1 - out.y0) as usize;
                let from = (out.y0 - dy) as usize * lw + (out.x0 - dx) as usize;
                let to = out.y0 as usize * w + out.x0 as usize;
                let dst = &mut self.px[to..to + (rows - 1) * w + n];
                over(dst, w, &e.px[from..], lw, n, k256, self.premul);
                cache::put(e);
                return true;
            }
            for y in out.y0..out.y1 {
                let src = (y - dy) as usize * lw;
                let row = y as usize * w;
                if plain {
                    let n = (out.x1 - out.x0) as usize;
                    let s = &e.px[src + (out.x0 - dx) as usize..][..n];
                    for (d, &p) in self.px[row + out.x0 as usize..][..n].iter_mut().zip(s) {
                        *d = over_opaque(*d, p);
                    }
                    continue;
                }
                if !out.is_empty() {
                    let s = &e.px[src + (out.x0 - dx) as usize..][..(out.x1 - out.x0) as usize];
                    self.composite_row(s, out.x0, y, k256, round, mode);
                }
            }
        } else {
            let out = out.intersect(&irect_out(&dev.map_rect(&content)));
            let a = Affine::translate(-x0 as f32 - 0.5, -y0 as f32 - 0.5)
                .then(&Affine::scale(s, s))
                .then(inv);
            self.composite_mapped(&e.px, lw, lh, &a, out, k256, round, mode);
        }
        cache::put(e);
        true
    }

    /// Conteúdo (sem filtros) de uma camada viva filtrada, rasterizado na
    /// escala `s` sobre `bounds` com uma folga de 16 px CSS por degrau
    /// acima da margem do filtro: o bitmap só muda quando os itens mudam
    /// ou a margem passa de degrau.
    fn live_content(
        &mut self,
        l: &Layer,
        inner: &[DisplayItem],
        s: f32,
        glyphs: &dyn GlyphSource,
    ) -> LiveContent {
        let pad = (l.filter_margin() / 16.0).ceil() * 16.0;
        let r = l.bounds.outset(pad);
        let (x0, y0) = ((r.x * s).floor() as i32, (r.y * s).floor() as i32);
        let w = ((r.right() * s).ceil() as i32 - x0).max(0) as usize;
        let h = ((r.bottom() * s).ceil() as i32 - y0).max(0) as usize;
        let mut k = Fx::new(self.seed(0x636e, glyphs));
        k.items(inner);
        k.f(s);
        k.u64(((x0 as u32 as u64) << 32) | y0 as u32 as u64);
        k.u64(((w as u64) << 32) | h as u64);
        let key = k.finish();
        let slot = {
            let mut f = Fx::new(self.seed(0x6373, glyphs));
            f.u64(l.owner as u64);
            f.f(s);
            f.finish()
        };
        let mut e = cache::take(slot).unwrap_or_else(|| Entry::new(slot));
        if e.key != key || e.w != w || e.h != h {
            e.reset(key, w, h);
            note_layer(w * h * 4);
            let mut c = Canvas::sublayer(self.hole, &mut e.px, w, h);
            let b = c.clip;
            c.draw_items(inner, -x0 as f32, -y0 as f32, s, glyphs, b);
        }
        LiveContent { e, x0, y0, w }
    }

    /// Compõe o bitmap `buf` (`lw`×`lh`, pré-multiplicado) em `out`; `a`
    /// leva o centro de cada pixel do destino ao bitmap (bilinear).
    /// Sem rotação, colunas e linhas de origem são calculadas uma vez.
    #[allow(clippy::too_many_arguments)]
    fn composite_mapped(
        &mut self,
        buf: &[u32],
        lw: usize,
        lh: usize,
        a: &Affine,
        out: IRect,
        k256: u32,
        round: Option<&(Rect, Radii)>,
        mode: Blend,
    ) {
        if out.is_empty() {
            return;
        }
        let w = self.w as usize;
        let (ow, oh) = ((out.x1 - out.x0) as f32, (out.y1 - out.y0) as f32);
        // Desvio do eixo menor que 1/256 de px na área toda: sem rotação.
        let axis = (a.b * ow).abs() < 1.0 / 256.0
            && (a.c * oh).abs() < 1.0 / 256.0
            && a.a > 0.0
            && a.d > 0.0;
        if !axis {
            for y in out.y0..out.y1 {
                let (mut fx, mut fy) = a.apply(out.x0 as f32 + 0.5, y as f32 + 0.5);
                let row = y as usize * w;
                for x in out.x0..out.x1 {
                    let p = sample_bilinear(buf, lw, lh, fx, fy);
                    if p != 0 {
                        self.composite(row + x as usize, x, y, p, k256, round, mode);
                    }
                    fx += a.a;
                    fy += a.b;
                }
            }
            return;
        }
        let (mx, my) = (
            (out.x0 + out.x1) as f32 / 2.0,
            (out.y0 + out.y1) as f32 / 2.0,
        );
        let split = |v: f32| {
            let f = v.floor();
            (f as i32, ((v - f) * 256.0) as u32)
        };
        let cols: Vec<(i32, u32)> = (out.x0..out.x1)
            .map(|x| split(a.a * (x as f32 + 0.5) + a.c * my + a.e))
            .collect();
        let (lwi, lhi) = (lw as i32, lh as i32);
        let at = |row: Option<&[u32]>, c: i32| match row {
            Some(r) if c >= 0 && c < lwi => r[c as usize],
            _ => 0,
        };
        // Colunas cujos dois vizinhos caem dentro do bitmap (contíguas: a
        // coluna de origem cresce com x).
        let ia = cols.iter().position(|c| c.0 >= 0).unwrap_or(cols.len());
        let ib = cols
            .iter()
            .rposition(|c| c.0 <= lwi - 2)
            .map_or(0, |i| i + 1)
            .max(ia);
        // Caso comum (opaco por cima de tudo, sem cantos nem mistura).
        let plain = k256 >= 256 && round.is_none() && mode == Blend::Normal;
        let mut vrow: Vec<u32> = Vec::new();
        for y in out.y0..out.y1 {
            let (r0, ty) = split(a.b * mx + a.d * (y as f32 + 0.5) + a.f);
            if r0 < -1 || r0 >= lhi {
                continue;
            }
            let row_of = |r: i32| (r >= 0 && r < lhi).then(|| &buf[r as usize * lw..][..lw]);
            let (ra, rb) = (row_of(r0), row_of(r0 + 1));
            let row = y as usize * w;
            let edge = |c: &mut Self, x: i32, c0: i32, tx: u32| {
                if c0 < -1 || c0 >= lwi {
                    return;
                }
                let top = lerp_px(at(ra, c0), at(ra, c0 + 1), tx);
                let bot = lerp_px(at(rb, c0), at(rb, c0 + 1), tx);
                let p = lerp_px(top, bot, ty);
                if p != 0 {
                    c.composite(row + x as usize, x, y, p, k256, round, mode);
                }
            };
            let (Some(sa), Some(sb)) = (ra, rb) else {
                for (x, &(c0, tx)) in (out.x0..out.x1).zip(&cols) {
                    edge(self, x, c0, tx);
                }
                continue;
            };
            for (x, &(c0, tx)) in (out.x0..).zip(&cols[..ia]) {
                edge(self, x, c0, tx);
            }
            let x_ia = out.x0 + ia as i32;
            if plain && !self.premul && ib > ia {
                // Passada vertical numa linha só (vetorizável), depois a
                // horizontal; sem desvios por pixel.
                let (ca, cb) = (cols[ia].0 as usize, cols[ib - 1].0 as usize + 1);
                vrow.clear();
                vrow.extend(
                    sa[ca..=cb]
                        .iter()
                        .zip(&sb[ca..=cb])
                        .map(|(&p, &q)| mix_px(p, q, ty)),
                );
                let dst = &mut self.px[row + x_ia as usize..][..ib - ia];
                for (d, &(c0, tx)) in dst.iter_mut().zip(&cols[ia..ib]) {
                    let c = c0 as usize - ca;
                    *d = over_opaque(*d, mix_px(vrow[c], vrow[c + 1], tx));
                }
            } else {
                for (x, &(c0, tx)) in (x_ia..).zip(&cols[ia..ib]) {
                    let c = c0 as usize;
                    let top = lerp_px(sa[c], sa[c + 1], tx);
                    let bot = lerp_px(sb[c], sb[c + 1], tx);
                    let p = lerp_px(top, bot, ty);
                    if p != 0 {
                        self.composite(row + x as usize, x, y, p, k256, round, mode);
                    }
                }
            }
            for (x, &(c0, tx)) in (out.x0 + ib as i32..).zip(&cols[ib..]) {
                edge(self, x, c0, tx);
            }
        }
    }

    /// Compõe a linha `src` de uma camada a partir de (`x0`, `y`). O miolo,
    /// que o recorte arredondado cobre inteiro, vai de uma vez.
    fn composite_row(
        &mut self,
        src: &[u32],
        x0: i32,
        y: i32,
        k: u32,
        round: Option<&(Rect, Radii)>,
        mode: Blend,
    ) {
        let row = y as usize * self.w as usize;
        let x1 = x0 + src.len() as i32;
        let (a, b) = match round {
            _ if mode != Blend::Normal => (x0, x0),
            Some((r, radii)) => fx::full_span(r, radii, y, x0, x1),
            None => (x0, x1),
        };
        for x in (x0..a).chain(b..x1) {
            let p = src[(x - x0) as usize];
            if p != 0 {
                self.composite(row + x as usize, x, y, p, k, round, mode);
            }
        }
        for x in a..b {
            let p = src[(x - x0) as usize];
            if p != 0 {
                self.put_pm(row + x as usize, p, k);
            }
        }
    }

    /// Compõe o pixel `p` (pré-multiplicado) de uma camada em (`x`, `y`):
    /// cobertura `k`, recorte arredondado opcional e modo de mistura.
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn composite(
        &mut self,
        i: usize,
        x: i32,
        y: i32,
        p: u32,
        k: u32,
        round: Option<&(Rect, Radii)>,
        mode: Blend,
    ) {
        let mut k = k;
        if let Some((r, radii)) = round {
            let c = fx::rrect_cov_radii(x as f32 + 0.5, y as f32 + 0.5, r, radii);
            if c <= 0.0 {
                return;
            }
            if c < 1.0 {
                k = (k as f32 * c) as u32;
            }
        }
        if mode == Blend::Normal {
            self.put_pm(i, p, k);
        } else {
            self.px[i] = fx::blend_px(self.px[i], p, k, mode, self.premul);
        }
    }

    /// `backdrop-filter`: filtra o que já está desenhado sob `r` (cantos
    /// `radii`), dentro do recorte `cc`.
    fn backdrop(&mut self, r: Rect, radii: &Radii, filters: &[Filter], scale: f32, cc: IRect) {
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
        // Só entra no filtro o fundo que está sob a caixa, espelhado nas
        // bordas (como o Chrome): a vizinhança não vaza para dentro do vidro
        // e o desfoque não escurece nas beiradas.
        let under = irect_round(&r).intersect(&IRect {
            x0: 0,
            y0: 0,
            x1: self.w,
            y1: self.h,
        });
        let cols: Vec<usize> = (0..bw as i32)
            .map(|i| mirror(bx + i, under.x0, under.x1))
            .collect();
        for (j, row) in buf.chunks_exact_mut(bw).enumerate() {
            let sy = mirror(by + j as i32, under.y0, under.y1);
            for (p, &sx) in row.iter_mut().zip(&cols) {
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
                let cov = fx::rrect_cov_radii(x as f32 + 0.5, py, &r, radii);
                if cov <= 0.0 {
                    continue;
                }
                let v = buf[src + (x - bx) as usize];
                self.put_pm(y as usize * w + x as usize, v, (cov * 256.0) as u32);
            }
        }
    }
}

/// Índice `i` refletido para dentro de `lo..hi` (não vazio).
fn mirror(i: i32, lo: i32, hi: i32) -> usize {
    let n = hi - lo;
    let k = (i - lo).rem_euclid(2 * n);
    (lo + k.min(2 * n - 1 - k)) as usize
}

/// Recorte de um `Clip` (já em px de dispositivo) dentro de `base`.
fn clip_in(base: IRect, r: Option<Rect>) -> IRect {
    match r {
        None => base,
        Some(m) => IRect {
            x0: (grid(m.x) as i32).max(base.x0),
            y0: (grid(m.y) as i32).max(base.y0),
            x1: (grid(m.right()) as i32).min(base.x1),
            y1: (grid(m.bottom()) as i32).min(base.y1),
        },
    }
}

/// Há camada viva em `items` (em qualquer profundidade)?
fn has_live(items: &[DisplayItem]) -> bool {
    items
        .iter()
        .any(|it| matches!(it, DisplayItem::PushLayer(l) if l.live))
}

fn px_of(r: &IRect) -> usize {
    (r.x1 - r.x0).max(0) as usize * (r.y1 - r.y0).max(0) as usize
}

fn area_of(r: &IRect) -> Area {
    Area {
        x: r.x0,
        y: r.y0,
        w: (r.x1 - r.x0).max(0) as usize,
        h: (r.y1 - r.y0).max(0) as usize,
    }
}

/// As camadas soltas de `items` (sem as de dentro delas), com o conteúdo.
fn layers_in(items: &[DisplayItem]) -> impl Iterator<Item = (&Layer, &[DisplayItem])> {
    let mut i = 0;
    std::iter::from_fn(move || {
        while i < items.len() {
            let at = i;
            i += 1;
            if let DisplayItem::PushLayer(l) = &items[at] {
                let end = matching_pop(items, i);
                let inner = &items[i.min(end)..end];
                i = end + 1;
                return Some((&**l, inner));
            }
        }
        None
    })
}

/// A camada só desloca o conteúdo (a que segura um `fixed` ou um `sticky`)
/// e há um `backdrop-filter` nele: isolá-la esconderia dele a página. Só
/// opacidade, filtros, máscaras, recortes e misturas isolam o fundo
/// (filter-effects-2, "backdrop root"). Os modos de mistura de dentro
/// continuam presos ao grupo, que é um contexto de empilhamento.
fn sees_through(l: &Layer, inner: &[DisplayItem]) -> bool {
    let moves = l.opacity >= 1.0
        && l.transform.map_or(true, |m| m.is_translation())
        && l.filters.is_empty()
        && l.round_clip.is_none()
        && l.mask.is_none()
        && l.clip_path.is_none()
        && !l.reads_backdrop();
    if !moves {
        return false;
    }
    let mut glass = false;
    for (k, inside) in layers_in(inner) {
        if k.blend != Blend::Normal {
            return false;
        }
        glass = glass || !k.backdrop.is_empty() || sees_through(k, inside);
    }
    glass
}

/// A primeira camada solta de `items` que desfoca o que está embaixo, ela
/// mesma ou algo dentro dela; o fim da lista se não há nenhuma.
fn blurred_glass(items: &[DisplayItem]) -> std::ops::Range<usize> {
    let blurs = |it: &DisplayItem| match it {
        DisplayItem::PushLayer(l) => l.backdrop.iter().any(|f| matches!(f, Filter::Blur(_))),
        _ => false,
    };
    let mut i = 0;
    while i < items.len() {
        let mut end = i + 1;
        if matches!(items[i], DisplayItem::PushLayer(_)) {
            end = (matching_pop(items, i + 1) + 1).min(items.len());
            if items[i..end].iter().any(blurs) {
                return i..end;
            }
        }
        i = end;
    }
    items.len()..items.len()
}

/// Fim do grupo que começa em `start`: vai até uma camada que lê o que está
/// embaixo (`backdrop-filter`, mistura) ou que muda entre quadros (viva).
/// Camadas aninhadas que leem o fundo leem o buffer da camada mãe, não o
/// destino: não cortam o grupo, a menos que a mãe não tenha buffer.
fn group_end(items: &[DisplayItem], start: usize) -> usize {
    let mut j = start;
    while j < items.len() {
        if let DisplayItem::PushLayer(l) = &items[j] {
            let end = matching_pop(items, j + 1);
            let inner = &items[(j + 1).min(end)..end];
            if l.reads_backdrop() || l.live || has_live(inner) || sees_through(l, inner) {
                return j;
            }
            j = end + 1;
        } else {
            j += 1;
        }
    }
    items.len()
}

/// Degrau da escala de rasterização de uma camada viva: potências de
/// 2^(1/4) para cima (a escala animada muda todo quadro; o bitmap, não).
fn live_scale(v: f32) -> f32 {
    let v = v.clamp(1.0, 4.0);
    let q = (v.log2() * 4.0 - 1e-3).ceil().max(0.0);
    2f32.powf(q / 4.0).clamp(1.0, 4.0)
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
        x0: grid(r.x) as i32,
        y0: grid(r.y) as i32,
        x1: grid(r.right()) as i32,
        y1: grid(r.bottom()) as i32,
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
/// `clip-path`: recorta o buffer pré-multiplicado da camada segundo a forma geométrica.
fn apply_clip_path(buf: &mut [u32], w: usize, h: usize, shape: &ClipShape, u: (f32, f32), s: f32) {
    let inv_s = 1.0 / s.max(1e-4);
    let mul_px = |p: u32, cov: f32| -> u32 {
        if cov <= 0.0 {
            return 0;
        }
        if cov >= 1.0 {
            return p;
        }
        let k = (cov * 255.0).round() as u32;
        let a = ((p >> 24) & 0xff) * k / 255;
        let r = ((p >> 16) & 0xff) * k / 255;
        let g = ((p >> 8) & 0xff) * k / 255;
        let b = (p & 0xff) * k / 255;
        (a << 24) | (r << 16) | (g << 8) | b
    };
    if let ClipShape::Path { polys, evenodd } = shape {
        let mut cover = vec![0.0f32; w];
        for (py, row) in buf.chunks_exact_mut(w.max(1)).take(h).enumerate() {
            row_cover(&mut cover, py, polys, *evenodd, u, s);
            for (p, c) in row.iter_mut().zip(&cover) {
                *p = mul_px(*p, *c);
            }
        }
        return;
    }
    for py in 0..h {
        let row = py * w;
        let cy = (py as f32 + 0.5 - u.1) * inv_s;
        for px in 0..w {
            let p = buf[row + px];
            if p == 0 {
                continue;
            }
            let cx = (px as f32 + 0.5 - u.0) * inv_s;
            let cov = match shape {
                ClipShape::Inset(rect, radii) => {
                    if cx < rect.x || cx > rect.x + rect.w || cy < rect.y || cy > rect.y + rect.h {
                        0.0
                    } else if radii.is_zero() {
                        1.0
                    } else {
                        clip_rrect_cov(cx, cy, rect, radii, inv_s)
                    }
                }
                ClipShape::Circle { cx: ox, cy: oy, r } => {
                    if *r <= 0.0 {
                        0.0
                    } else {
                        let d = ((cx - ox).hypot(cy - oy) - r) * s;
                        (0.5 - d).clamp(0.0, 1.0)
                    }
                }
                ClipShape::Ellipse {
                    cx: ox,
                    cy: oy,
                    rx,
                    ry,
                } => {
                    if *rx <= 0.0 || *ry <= 0.0 {
                        0.0
                    } else {
                        let dx = (cx - ox) / rx;
                        let dy = (cy - oy) / ry;
                        let norm = dx.hypot(dy);
                        if norm <= 1e-6 {
                            1.0
                        } else {
                            let gx = dx / rx;
                            let gy = dy / ry;
                            let dist = (norm - 1.0) / gx.hypot(gy).max(1e-6);
                            (0.5 - dist * s).clamp(0.0, 1.0)
                        }
                    }
                }
                ClipShape::Path { .. } => return,
            };
            buf[row + px] = mul_px(p, cov);
        }
    }
}

fn clip_rrect_cov(x: f32, y: f32, r: &Rect, rad: &Radii, inv_s: f32) -> f32 {
    let corners = [
        (
            r.x + rad.x[0],
            r.y + rad.y[0],
            rad.x[0],
            rad.y[0],
            x < r.x + rad.x[0] && y < r.y + rad.y[0],
        ),
        (
            r.x + r.w - rad.x[1],
            r.y + rad.y[1],
            rad.x[1],
            rad.y[1],
            x > r.x + r.w - rad.x[1] && y < r.y + rad.y[1],
        ),
        (
            r.x + r.w - rad.x[2],
            r.y + r.h - rad.y[2],
            rad.x[2],
            rad.y[2],
            x > r.x + r.w - rad.x[2] && y > r.y + r.h - rad.y[2],
        ),
        (
            r.x + rad.x[3],
            r.y + r.h - rad.y[3],
            rad.x[3],
            rad.y[3],
            x < r.x + rad.x[3] && y > r.y + r.h - rad.y[3],
        ),
    ];
    for &(cx, cy, rx, ry, in_corner) in &corners {
        if in_corner && rx > 0.0 && ry > 0.0 {
            let dx = (x - cx) / rx;
            let dy = (y - cy) / ry;
            let norm = dx.hypot(dy);
            let gx = dx / rx;
            let gy = dy / ry;
            let dist = (norm - 1.0) / gx.hypot(gy).max(1e-6);
            return (0.5 - dist / inv_s).clamp(0.0, 1.0);
        }
    }
    1.0
}

/// Quanto de cada px da linha `py` fica dentro dos contornos: exato na
/// horizontal, em quatro alturas na vertical.
fn row_cover(
    cover: &mut [f32],
    py: usize,
    polys: &[Vec<(f32, f32)>],
    evenodd: bool,
    u: (f32, f32),
    s: f32,
) {
    const ROWS: usize = 4;
    cover.fill(0.0);
    let end = cover.len() as f32;
    let mut cross: Vec<(f32, i32)> = Vec::new();
    for k in 0..ROWS {
        let y = py as f32 + (k as f32 + 0.5) / ROWS as f32;
        cross.clear();
        for p in polys {
            let Some(last) = p.last() else { continue };
            let mut a = (last.0 * s + u.0, last.1 * s + u.1);
            for b in p {
                let b = (b.0 * s + u.0, b.1 * s + u.1);
                if (a.1 > y) != (b.1 > y) {
                    let x = a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1);
                    cross.push((x, if b.1 > a.1 { 1 } else { -1 }));
                }
                a = b;
            }
        }
        cross.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut wind = 0;
        for i in 0..cross.len().saturating_sub(1) {
            wind += cross[i].1;
            let inside = if evenodd { i % 2 == 0 } else { wind != 0 };
            let (x0, x1) = (cross[i].0.clamp(0.0, end), cross[i + 1].0.clamp(0.0, end));
            if !inside || x1 <= x0 {
                continue;
            }
            for (px, c) in cover
                .iter_mut()
                .enumerate()
                .take(x1.ceil() as usize)
                .skip(x0 as usize)
            {
                let part = x1.min(px as f32 + 1.0) - x0.max(px as f32);
                *c += part.max(0.0) / ROWS as f32;
            }
        }
    }
}

/// `mask-image`: multiplica o buffer da camada (pré-multiplicado, espaço
/// L = s·p + u) pela cobertura das camadas da máscara. Cada camada é pintada
/// com o próprio rasterizador (degradês e imagens nos ladrilhos, recortados
/// pela `clip`) e combinada com as de baixo por `mask-composite`.
fn apply_mask(
    buf: &mut [u32],
    w: usize,
    h: usize,
    mask: &Mask,
    u: (f32, f32),
    s: f32,
    glyphs: &dyn GlyphSource,
) {
    let mut acc: Vec<u8> = Vec::new();
    let mut px = vec![0u32; w * h];
    let mut items = Vec::new();
    for (i, ml) in mask.layers.iter().enumerate() {
        items.clear();
        items.push(DisplayItem::Clip(Some(ml.clip)));
        if let MaskImage::Items(list) = &ml.image {
            items.extend(list.iter().cloned());
        }
        for &rect in &ml.tiles {
            if rect.intersect(&ml.clip).is_empty() {
                continue;
            }
            items.push(match &ml.image {
                MaskImage::Gradient(g) => DisplayItem::Gradient {
                    rect,
                    clip: ml.clip,
                    radii: Radii::default(),
                    gradient: g.clone(),
                    alpha: 1.0,
                },
                MaskImage::Image(img) => DisplayItem::Image {
                    rect,
                    clip: ml.clip,
                    radii: Radii::default(),
                    image: img.clone(),
                    alpha: 1.0,
                },
                MaskImage::Items(_) => continue,
            });
        }
        px.fill(0);
        Canvas::layer(&mut px, w, h).draw_list_inner(&items, u.0, u.1, s, glyphs);
        // Cobertura desta camada (alfa, ou luminância × alfa).
        let cov = |p: u32| -> u32 {
            let a = p >> 24;
            if !ml.luminance || a == 0 {
                return a;
            }
            // Pré-multiplicado: a luminância já vem vezes o alfa.
            let (r, g, b) = ((p >> 16) & 255, (p >> 8) & 255, p & 255);
            (r * 54 + g * 183 + b * 19) >> 8
        };
        if i == 0 {
            acc = px.iter().map(|&p| cov(p) as u8).collect();
            continue;
        }
        let op = ml.composite;
        for (d, &p) in acc.iter_mut().zip(&px) {
            let (a, b) = (cov(p), *d as u32);
            let r = match op {
                MaskComposite::Add => a + b * (255 - a) / 255,
                MaskComposite::Subtract => a * (255 - b) / 255,
                MaskComposite::Intersect => a * b / 255,
                MaskComposite::Exclude => (a * (255 - b) + b * (255 - a)) / 255,
            };
            *d = r.min(255) as u8;
        }
    }
    if acc.len() != buf.len() {
        // Sem camadas: a máscara não deixa nada passar.
        buf.fill(0);
        return;
    }
    for (p, &m) in buf.iter_mut().zip(&acc) {
        match m {
            255 => {}
            0 => *p = 0,
            m => *p = mix_px(0, *p, m as u32 + 1),
        }
    }
}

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
            Filter::Stroke { width, color } => stroke_alpha(buf, w, h, width * s, *color),
            _ => {}
        }
    }
    flush(buf, &mut pending);
}

/// Contorno do alfa da camada: anel de `width` px (do dispositivo)
/// centrado na borda, `dilata(α, r) − erode(α, r)` com `r = width / 2`,
/// pintado em `color`. A cobertura parcial nas bordas vira antisserrilhado.
fn stroke_alpha(buf: &mut [u32], w: usize, h: usize, width: f32, color: Color) {
    if w == 0 || h == 0 || width <= 0.0 || color.a == 0 {
        buf.fill(0);
        return;
    }
    let a: Vec<u8> = buf.iter().map(|p| (p >> 24) as u8).collect();
    let r = (width / 2.0).max(0.5);
    let (dil, ero) = morph_disk(&a, w, h, r);
    for (i, p) in buf.iter_mut().enumerate() {
        let m = dil[i].saturating_sub(ero[i]) as u32;
        if m == 0 {
            *p = 0;
            continue;
        }
        let k = (m * color.a as u32 + 127) / 255;
        *p = (k << 24)
            | (((color.r as u32 * k + 127) / 255) << 16)
            | (((color.g as u32 * k + 127) / 255) << 8)
            | ((color.b as u32 * k + 127) / 255);
    }
}

/// Máximo e mínimo de `a` num disco de raio `r` px. Os vizinhos pesam
/// `clamp(r − d + 1, 0, 1)` pela distância `d`: a borda do disco é suave,
/// e raios de meio pixel (contorno de 1px) ainda alcançam os vizinhos.
fn morph_disk(a: &[u8], w: usize, h: usize, r: f32) -> (Vec<u8>, Vec<u8>) {
    let ri = (r + 1.0).ceil() as i32;
    let mut offs: Vec<(i32, i32, f32)> = Vec::new();
    for dy in -ri..=ri {
        for dx in -ri..=ri {
            let d = ((dx * dx + dy * dy) as f32).sqrt();
            let wt = (r - d + 1.0).clamp(0.0, 1.0);
            if wt > 0.0 {
                offs.push((dx, dy, wt));
            }
        }
    }
    let mut dil = vec![0u8; w * h];
    let mut ero = vec![0u8; w * h];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let (mut hi, mut lo) = (0.0f32, 255.0f32);
            for &(dx, dy, wt) in &offs {
                let (sx, sy) = (x + dx, y + dy);
                let v = if sx < 0 || sy < 0 || sx >= w as i32 || sy >= h as i32 {
                    0.0
                } else {
                    a[sy as usize * w + sx as usize] as f32
                };
                hi = hi.max(v * wt);
                // Na erosão, o peso fracionário puxa o mínimo para perto do
                // valor do centro.
                let c = a[y as usize * w + x as usize] as f32;
                lo = lo.min(c + (v - c) * wt);
            }
            let i = y as usize * w + x as usize;
            dil[i] = hi.round() as u8;
            ero[i] = lo.round() as u8;
        }
    }
    (dil, ero)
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

fn has_cross_stripe_effects(items: &[DisplayItem]) -> bool {
    items.iter().any(|it| match it {
        DisplayItem::PushLayer(l) => l.live || !l.filters.is_empty(),
        _ => false,
    })
}

fn font_key(f: &FontSpec) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&f.size.to_bits(), &mut h);
    std::hash::Hash::hash(&f.bold, &mut h);
    std::hash::Hash::hash(&f.italic, &mut h);
    std::hash::Hash::hash(&f.mono, &mut h);
    std::hash::Hash::hash(&f.weight, &mut h);
    std::hash::Hash::hash(&f.families, &mut h);
    std::hash::Hash::hash(&f.letter_spacing.to_bits(), &mut h);
    std::hash::Hash::hash(&f.word_spacing.to_bits(), &mut h);
    std::hash::Hash::hash(&f.features.mask, &mut h);
    std::hash::Hash::hash(&f.features.extra, &mut h);
    std::hash::Hash::hash(&f.features.variations, &mut h);
    std::hash::Hash::hash(&f.features.stretch, &mut h);
    std::hash::Hash::hash(&f.features.flags, &mut h);
    h.finish()
}

type GlyphRun = Vec<(f32, f32, GlyphBitmap)>;

/// Pré-resolve os glifos dos itens de texto visíveis na thread principal para
/// que as faixas paralelas rasterizem sem depender de `GlyphSource: Sync`.
struct TextSnapshot {
    version: u64,
    entries: std::collections::HashMap<(String, u64), GlyphRun>,
}

impl TextSnapshot {
    fn build(
        items: &[DisplayItem],
        scale: f32,
        vis_top: f32,
        vis_bottom: f32,
        glyphs: &dyn GlyphSource,
    ) -> Self {
        let mut entries = std::collections::HashMap::new();
        // Camadas abertas, e quantas delas movem o conteúdo: dentro dessas a
        // posição do item não diz se ele aparece (um cabeçalho `sticky` preso
        // no topo tem o texto lá atrás, no começo do documento).
        let mut layers: Vec<bool> = Vec::new();
        let mut moved = 0usize;
        for it in items {
            let (text, font) = match it {
                DisplayItem::PushLayer(l) => {
                    layers.push(l.transform.is_some());
                    moved += l.transform.is_some() as usize;
                    continue;
                }
                DisplayItem::PopLayer => {
                    moved -= layers.pop().unwrap_or(false) as usize;
                    continue;
                }
                DisplayItem::Text { text, font, .. } => (text, font),
                _ => continue,
            };
            let (top, bottom) = it.y_range();
            if moved == 0 && (bottom < vis_top || top > vis_bottom) {
                continue;
            }
            let sf = font.scaled(scale);
            let fk = font_key(&sf);
            let k = (text.to_string(), fk);
            if entries.contains_key(&k) {
                continue;
            }
            let mut list = Vec::new();
            glyphs.for_each_glyph_xy(text, &sf, &mut |x, dy, g| {
                list.push((x, dy, g.clone()));
            });
            entries.insert(k, list);
        }
        Self {
            version: glyphs.version(),
            entries,
        }
    }
}

impl GlyphSource for TextSnapshot {
    fn version(&self) -> u64 {
        self.version
    }

    fn for_each_glyph(&self, text: &str, font: &FontSpec, f: &mut dyn FnMut(f32, &GlyphBitmap)) {
        self.for_each_glyph_xy(text, font, &mut |x, _, g| f(x, g));
    }

    fn for_each_glyph_xy(
        &self,
        text: &str,
        font: &FontSpec,
        f: &mut dyn FnMut(f32, f32, &GlyphBitmap),
    ) {
        let fk = font_key(font);
        if let Some(list) = self.entries.get(&(text.to_string(), fk)) {
            for (x, dy, g) in list {
                f(*x, *dy, g);
            }
        }
    }
}

/// Conteúdo sem filtro de uma camada viva (ver `Canvas::live_content`).
struct LiveContent {
    e: Entry,
    x0: i32,
    y0: i32,
    w: usize,
}

/// `RUSH_PAINT_TREE=1`: conta no stderr os bitmaps do cache refeitos.
fn paint_tree_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_PAINT_TREE").is_some())
}

/// Depuração (`RUSH_PAINT_TREE=1`): as camadas e itens da lista que tocam
/// `area` (px CSS do documento), um por linha, com recuo por nível.
pub fn describe_tree(items: &[DisplayItem], area: Rect) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut skip_at: Option<usize> = None;
    for it in items {
        match it {
            DisplayItem::PushLayer(l) => {
                if skip_at.is_none() && l.outer_bounds().intersect(&area).is_empty() {
                    skip_at = Some(depth);
                }
                if skip_at.is_none() {
                    out.push_str(&format!(
                        "{}camada dono={} viva={} opac={:.2} transf={} filtros={} máscara={} recorte={} b=({:.0},{:.0},{:.0},{:.0})\n",
                        "  ".repeat(depth),
                        l.owner,
                        l.live,
                        l.opacity,
                        l.transform.is_some(),
                        l.filters.len(),
                        l.mask.is_some(),
                        l.clip.is_some() || l.round_clip.is_some(),
                        l.bounds.x,
                        l.bounds.y,
                        l.bounds.w,
                        l.bounds.h
                    ));
                }
                depth += 1;
            }
            DisplayItem::PopLayer => {
                depth = depth.saturating_sub(1);
                if skip_at == Some(depth) {
                    skip_at = None;
                }
            }
            _ if skip_at.is_some() => {}
            DisplayItem::Clip(_) => {}
            other => {
                let b = other.bounds();
                if !b.intersect(&area).is_empty() {
                    let kind = match other {
                        DisplayItem::Gradient { .. } => "gradiente",
                        DisplayItem::Image { .. } => "imagem",
                        DisplayItem::Tiles(_) => "ladrilhos",
                        DisplayItem::Text { .. } => "texto",
                        DisplayItem::BoxShadow { .. } => "sombra",
                        DisplayItem::Rect { .. } | DisplayItem::RoundRect { .. } => "retângulo",
                        DisplayItem::Frame { .. } => "quadro",
                        _ => "borda",
                    };
                    out.push_str(&format!(
                        "{}{kind} ({:.0},{:.0},{:.0},{:.0})\n",
                        "  ".repeat(depth),
                        b.x,
                        b.y,
                        b.w,
                        b.h
                    ));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A linha de uma vez dá o mesmo que pixel a pixel.
    #[test]
    fn a_layer_row_equals_its_pixels() {
        let src: Vec<u32> = (0..60u32)
            .map(|i| match i % 5 {
                0 => 0,
                _ => (i * 4) << 24 | (i * 2) << 16 | i << 8 | (i * 4),
            })
            .collect();
        let mut odd = Radii::uniform(6.0);
        odd.x[1] = 11.0;
        let shape = |radii| (Rect::new(5.25, 2.0, 40.5, 20.0), radii);
        let rounds = [None, Some(shape(Radii::uniform(8.0))), Some(shape(odd))];
        for round in &rounds {
            for mode in [Blend::Normal, Blend::Multiply] {
                let start: Vec<u32> = (0..64 * 24).map(|i| 0xff00_0000 | (i * 77)).collect();
                let (mut a, mut b) = (start.clone(), start);
                let mut c = Canvas::new(&mut a, 64, 24);
                for y in 0..24 {
                    c.composite_row(&src, 2, y, 200, round.as_ref(), mode);
                }
                let mut c = Canvas::new(&mut b, 64, 24);
                for y in 0..24 {
                    for (x, &p) in (2..).zip(&src).filter(|(_, p)| **p != 0) {
                        let i = y as usize * 64 + x as usize;
                        c.composite(i, x, y, p, 200, round.as_ref(), mode);
                    }
                }
                assert!(a == b, "{round:?} {mode:?}");
            }
        }
    }

    #[test]
    fn bands_and_the_veil_give_the_same_pixels() {
        let (w, h) = (640usize, 600usize);
        let src: Vec<u32> = (0..w * h)
            .map(|i| {
                let a = (i * 7 % 256) as u32;
                a << 24 | (a / 2) << 16 | (a / 3) << 8 | a
            })
            .collect();
        for premul in [false, true] {
            let start: Vec<u32> = (0..w * h).map(|i| 0xff00_0000 | i as u32).collect();
            let (mut a, mut b) = (start.clone(), start);
            over(&mut a, w, &src, w, w - 3, 90, premul);
            for y in 0..h {
                let r = y * w..y * w + w - 3;
                over(&mut b[r.clone()], w, &src[r], w, w - 3, 90, premul);
            }
            assert!(a == b);
        }
        // Um item só com opacidade: o mesmo que pela camada (com dois itens).
        let paint = |extra: bool| {
            let mut px = vec![0x0033_6699u32; 64 * 64];
            let mut c = Canvas::new(&mut px, 64, 64);
            let mut l = Layer::new(Rect::new(4.0, 4.0, 40.0, 40.0));
            l.opacity = 0.5;
            let item = |r| DisplayItem::Rect {
                rect: r,
                color: Color::rgba(200, 100, 0, 255),
            };
            let mut v = vec![
                DisplayItem::PushLayer(Box::new(l)),
                item(Rect::new(4.0, 4.0, 40.0, 40.0)),
            ];
            if extra {
                v.push(item(Rect::new(0.0, 0.0, 0.0, 0.0)));
            }
            v.push(DisplayItem::PopLayer);
            c.draw_list(&v, 0.0, 0.0, 1.0, &NoGlyphs);
            px
        };
        for (a, b) in paint(false).iter().zip(paint(true)) {
            assert!((0..3).all(|i| (a >> (8 * i) & 255).abs_diff(b >> (8 * i) & 255) <= 2));
        }
    }

    fn canvas_px(w: u32, h: u32, f: impl FnOnce(&mut Canvas)) -> Vec<u32> {
        let mut buf = vec![0u32; (w * h) as usize];
        let mut c = Canvas::new(&mut buf, w, h);
        f(&mut c);
        buf
    }

    #[test]
    fn repeating_gradient_repeats_both_ways() {
        let (red, blue) = (Color::rgb(255, 0, 0), Color::rgb(0, 0, 255));
        // Listras de 4px a partir de 8px, numa linha de 32px.
        let g = Gradient {
            kind: GradientKind::Linear { angle: 90.0 },
            stops: vec![(red, 0.25), (red, 0.375), (blue, 0.375), (blue, 0.5)],
            repeating: true,
        };
        let r = Rect::new(0.0, 0.0, 32.0, 2.0);
        let px = canvas_px(32, 2, |c| {
            c.clear(Color::WHITE);
            c.fill_gradient(r, &Radii::ZERO, &g, 1.0);
        });
        for (x, p) in px.iter().take(32).enumerate() {
            // Longe da emenda, a cor é exata.
            if x % 4 == 1 || x % 4 == 2 {
                let want = if x / 4 % 2 == 0 { 0xff0000 } else { 0x0000ff };
                assert_eq!(*p, want, "x = {x}");
            }
        }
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

    /// O triângulo clássico de CSS: borda de cima cheia, laterais
    /// transparentes, caixa sem conteúdo.
    #[test]
    fn borders_of_different_colors_meet_diagonally() {
        let (red, none) = (Color::rgb(255, 0, 0), Color::TRANSPARENT);
        let px = canvas_px(8, 4, |c| {
            c.clear(Color::WHITE);
            c.draw_border(
                Rect::new(0.0, 0.0, 8.0, 4.0),
                [4.0, 4.0, 0.0, 4.0],
                [red, none, red, none],
            );
        });
        assert_eq!(px[4], 0xff0000);
        assert_eq!(px[3 * 8], 0xffffff, "canto de baixo vazio");
        assert_eq!(px[3 * 8 + 7], 0xffffff);
        assert_ne!(px[3 * 8 + 3], 0xffffff, "ponta");
        assert_ne!(px[0], 0xff0000, "diagonal suavizada");
        assert_ne!(px[0], 0xffffff);
    }

    /// Uma figura pintada em pedaços (faixas da rolagem) é a mesma pintada
    /// inteira, e no tamanho natural é uma cópia.
    #[test]
    fn image_in_pieces_equals_the_whole() {
        let img = Image {
            width: 40,
            height: 30,
            px: (0..1200u32)
                .map(|i| match i % 7 {
                    0 => 0,
                    1 => 0x8040_2010,
                    _ => 0xff00_0000 | i.wrapping_mul(0x9e_3779) & 0xff_ffff,
                })
                .collect(),
        };
        let paint = |dst: Rect, clips: &[IRect]| {
            let mut px = vec![0x00ff_ffffu32; 100 * 80];
            for c in clips {
                let mut canvas = Canvas::new(&mut px, 100, 80);
                canvas.clip = *c;
                canvas.draw_image(&img, dst, dst, &Radii::default(), 1.0);
            }
            px
        };
        let r = |x0, y0, x1, y1| IRect { x0, y0, x1, y1 };
        let pieces = [r(0, 0, 33, 41), r(33, 0, 100, 41), r(0, 41, 100, 80)];
        for (x, y, w, h) in [(5., 7., 40., 30.), (3.4, 2.7, 90., 70.), (9., 9., 17., 11.)] {
            let dst = Rect::new(x, y, w, h);
            assert_eq!(
                paint(dst, &[r(0, 0, 100, 80)]),
                paint(dst, &pieces),
                "{dst:?}"
            );
        }
        let px = paint(Rect::new(5.0, 7.0, 40.0, 30.0), &[r(0, 0, 100, 80)]);
        for (i, &p) in img.px.iter().enumerate() {
            let at = (i / 40 + 7) * 100 + i % 40 + 5;
            assert_eq!(px[at], over_opaque(0x00ff_ffff, p));
        }
    }

    #[test]
    fn over_opaque_matches_blend_pm() {
        // Todos os alfas e canais (pré-multiplicados válidos) contra vários
        // destinos: mesmo arredondamento do caminho geral.
        for a in 0..=255u32 {
            for c in (0..=a).step_by(3) {
                let src = (a << 24) | (c << 16) | ((a - c / 2) << 8) | (c / 3);
                for d in [0u32, 0x00ff_ffff, 0x0012_3456, 0x00ab_cdef, 0x0080_8080] {
                    let want = if a == 255 {
                        src & 0x00ff_ffff
                    } else {
                        blend_pm(d, src, 256)
                    };
                    assert_eq!(over_opaque(d, src), want, "a={a} c={c} d={d:06x}");
                }
            }
        }
    }

    /// Camada viva (fundo animado) com texto por cima: o resultado com o
    /// cache (quadros seguidos, só a matriz mudando) é o mesmo de pintar do
    /// zero, e o cache é mesmo reusado.
    #[test]
    fn live_layer_and_group_reuse_matches_fresh_paint() {
        release_cache();
        let img = std::sync::Arc::new(Image {
            width: 4,
            height: 4,
            px: (0..16).map(|i| 0xff00_0000 | (i * 15) << 8).collect(),
        });
        let list = |sx: f32| {
            let mut l = Layer::new(Rect::new(0.0, 0.0, 40.0, 30.0));
            l.transform = Some(
                Affine::translate(20.0, 15.0)
                    .then(&Affine::scale(sx, sx))
                    .then(&Affine::translate(-20.0, -15.0)),
            );
            l.live = true;
            l.owner = 9;
            vec![
                DisplayItem::PushLayer(Box::new(l)),
                DisplayItem::Image {
                    rect: Rect::new(0.0, 0.0, 40.0, 30.0),
                    clip: Rect::new(0.0, 0.0, 40.0, 30.0),
                    radii: Radii::ZERO,
                    image: img.clone(),
                    alpha: 1.0,
                },
                DisplayItem::PopLayer,
                DisplayItem::Gradient {
                    rect: Rect::new(0.0, 0.0, 40.0, 30.0),
                    clip: Rect::new(0.0, 0.0, 40.0, 30.0),
                    radii: Radii::ZERO,
                    gradient: std::sync::Arc::new(Gradient {
                        kind: GradientKind::Linear { angle: 180.0 },
                        stops: vec![(Color::TRANSPARENT, 0.0), (Color::rgba(0, 0, 0, 200), 1.0)],
                        repeating: false,
                    }),
                    alpha: 1.0,
                },
                rect_item(5.0, 10.0, Color::rgba(255, 0, 0, 128)),
            ]
        };
        let mut last = Vec::new();
        for (n, sx) in [1.0, 1.02, 1.05, 1.08].into_iter().enumerate() {
            let items = list(sx);
            let warm = draw(40, 30, &items);
            let before = cache_bytes();
            let again = draw(40, 30, &items);
            assert_eq!(warm, again, "quadro {n}: do cache = pintado agora");
            assert_eq!(cache_bytes(), before, "sem bitmaps novos");
            last = again;
        }
        // Escala mudou: a imagem (verde em degradê) ficou maior.
        assert_ne!(last, draw(40, 30, &list(1.0)));
        release_cache();
        assert_eq!(cache_bytes(), 0);
    }

    /// Camada viva com `blur()` animado (troca de slide): o conteúdo sem
    /// filtro fica no cache e só o filtro é refeito; cada quadro sai igual
    /// a pintar a mesma camada com o cache vazio.
    #[test]
    fn live_layer_with_animated_blur_matches_cold_paint() {
        let list = |blur: f32| {
            let mut l = Layer::new(Rect::new(10.0, 8.0, 30.0, 20.0));
            l.filters = vec![Filter::Blur(blur)];
            l.transform = Some(Affine::translate(3.0, 2.0));
            l.live = true;
            l.owner = 7;
            vec![
                DisplayItem::PushLayer(Box::new(l)),
                DisplayItem::Rect {
                    rect: Rect::new(10.0, 8.0, 30.0, 20.0),
                    color: Color::rgba(200, 40, 40, 255),
                },
                DisplayItem::Rect {
                    rect: Rect::new(18.0, 12.0, 8.0, 6.0),
                    color: Color::rgba(20, 40, 220, 200),
                },
                DisplayItem::PopLayer,
            ]
        };
        release_cache();
        let _ = draw(64, 48, &list(6.0));
        for blur in [5.0, 3.5, 2.0, 0.5] {
            let warm = draw(64, 48, &list(blur));
            release_cache();
            let cold = draw(64, 48, &list(blur));
            assert_eq!(warm, cold, "blur {blur}: cache = do zero");
        }
        release_cache();
    }

    /// Camada parada com filtro (ou máscara) repintada porque algo em volta
    /// anima: o bitmap vem do cache e o resultado é o mesmo.
    #[test]
    fn still_filtered_layer_reuses_bitmap() {
        let mut l = Layer::new(Rect::new(4.0, 4.0, 40.0, 30.0));
        l.filters = vec![Filter::Blur(2.0)];
        l.opacity = 0.5;
        let items = vec![
            DisplayItem::PushLayer(Box::new(l)),
            rect_item(6.0, 20.0, Color::rgba(0, 120, 0, 255)),
            rect_item(20.0, 10.0, Color::rgba(0, 0, 160, 255)),
            DisplayItem::PopLayer,
        ];
        release_cache();
        let cold = draw(48, 40, &items);
        let bytes = cache_bytes();
        assert!(bytes > 0, "a camada filtrada foi guardada");
        let warm = draw(48, 40, &items);
        assert_eq!(cold, warm);
        assert_eq!(cache_bytes(), bytes, "sem bitmaps novos");
        release_cache();
    }

    /// Bitmaps de camada e de grupo pintados na última `draw_list`.
    fn bitmaps() -> usize {
        STATS.with(|s| s.get().0)
    }

    /// Uma camada parada e o que vem por cima de uma viva, com o dano de
    /// outra coisa andando pela tela: a partir do segundo quadro o que está
    /// parado vem do cache, seja qual for a área, e sai igual a pintar tudo.
    #[test]
    fn still_content_is_painted_once_for_every_damage() {
        let mut still = Layer::new(Rect::new(0.0, 0.0, 60.0, 40.0));
        still.filters = vec![Filter::Blur(1.0)];
        let mut live = Layer::new(Rect::new(2.0, 2.0, 6.0, 6.0));
        live.live = true;
        live.owner = 3;
        let items = vec![
            DisplayItem::PushLayer(Box::new(still)),
            rect_item(0.0, 40.0, Color::rgba(0, 120, 0, 255)),
            rect_item(10.0, 10.0, Color::rgba(200, 0, 160, 255)),
            DisplayItem::PopLayer,
            DisplayItem::PushLayer(Box::new(live)),
            rect_item(2.0, 6.0, Color::rgba(0, 0, 200, 255)),
            DisplayItem::PopLayer,
            rect_item(0.0, 60.0, Color::rgba(255, 0, 0, 60)),
        ];
        release_cache();
        let full = draw(60, 40, &items);
        release_cache();
        let mut px = vec![0u32; 60 * 40];
        let mut painted = Vec::new();
        for n in 0..10 {
            next_frame();
            // Cada quadro danifica um quadradinho diferente.
            let (x, y) = ((n * 7 % 50) as f32, (n * 11 % 30) as f32);
            let mut c = Canvas::new(&mut px, 60, 40);
            c.set_clip(Rect::new(x, y, 10.0, 10.0));
            c.fill_rect(Rect::new(0.0, 0.0, 60.0, 40.0), Color::WHITE);
            c.draw_list(&items, 0.0, 0.0, 1.0, &NoGlyphs);
            painted.push(bitmaps());
            for (yy, xx) in (0..10).flat_map(|a| (0..10).map(move |b| (a, b))) {
                let i = (y as usize + yy) * 60 + x as usize + xx;
                assert_eq!(px[i], full[i], "quadro {n}, pixel {xx},{yy}");
            }
        }
        assert!(painted[2..].iter().all(|&n| n == 0), "{painted:?}");
        // A conferência pinta sem os guardados, que continuam lá depois.
        let kept = cache_bytes();
        assert_eq!((without_cache(cache_bytes), cache_bytes()), (0, kept));
        // Rolando, a posição muda a cada quadro: só o pedaço pedido.
        release_cache();
        for n in 0..4 {
            next_frame();
            let mut c = Canvas::new(&mut px, 60, 40);
            c.set_clip(Rect::new(0.0, 38.0, 60.0, 2.0));
            c.draw_list(&items, 0.0, -(n as f32), 1.0, &NoGlyphs);
        }
        assert!(cache_bytes() < 60 * 40 * 4, "{}", cache_bytes());
        release_cache();
    }

    /// Um slide já aceso (camada viva, opacidade 1) em volta da foto que se
    /// aproxima: a de fora não pode virar um bitmap refeito a cada quadro.
    #[test]
    fn opaque_live_wrapper_is_not_repainted_around_a_moving_child() {
        let list = |k: f32| {
            let mut outer = Layer::new(Rect::new(0.0, 0.0, 40.0 * k, 30.0 * k));
            outer.live = true;
            outer.owner = 5;
            outer.clip = Some(Rect::new(0.0, 0.0, 36.0, 30.0));
            let mut inner = Layer::new(Rect::new(0.0, 0.0, 40.0, 30.0));
            inner.live = true;
            inner.owner = 4;
            inner.transform = Some(Affine::scale(k, k));
            vec![
                DisplayItem::PushLayer(Box::new(outer)),
                DisplayItem::PushLayer(Box::new(inner)),
                rect_item(4.0, 20.0, Color::rgba(0, 120, 200, 255)),
                DisplayItem::PopLayer,
                DisplayItem::PopLayer,
            ]
        };
        release_cache();
        let _ = draw(48, 40, &list(1.01));
        for k in [1.03, 1.05, 1.07, 1.09] {
            let warm = draw(48, 40, &list(k));
            assert_eq!(bitmaps(), 0, "escala {k}");
            release_cache();
            assert_eq!(warm, draw(48, 40, &list(k)), "escala {k}");
        }
        release_cache();
    }

    /// A fonte da página chega: o texto guardado com a substituta não vale,
    /// embora o pedido seja o mesmo.
    #[test]
    fn a_new_font_repaints_cached_text() {
        struct Font(u32);
        impl GlyphSource for Font {
            fn for_each_glyph(&self, _: &str, _: &FontSpec, f: &mut dyn FnMut(f32, &GlyphBitmap)) {
                let g = GlyphBitmap {
                    width: self.0,
                    height: 4,
                    coverage: vec![255; self.0 as usize * 4],
                    ..GlyphBitmap::default()
                };
                f(0.0, &g);
            }
            fn version(&self) -> u64 {
                self.0 as u64
            }
        }
        let mut still = Layer::new(Rect::new(0.0, 0.0, 40.0, 20.0));
        still.filters = vec![Filter::Opacity(0.9)];
        let mut live = Layer::new(Rect::new(0.0, 0.0, 4.0, 4.0));
        live.live = true;
        live.owner = 9;
        let text = |x: f32| DisplayItem::Text {
            x,
            baseline: 8.0,
            text: "a".into(),
            font: FontSpec::new(12.0),
            color: Color::BLACK,
        };
        let items = [
            DisplayItem::PushLayer(Box::new(still)),
            text(2.0),
            DisplayItem::PopLayer,
            DisplayItem::PushLayer(Box::new(live)),
            DisplayItem::PopLayer,
            text(20.0),
        ];
        let ink = |w: u32| {
            next_frame();
            let px = canvas_px(40, 20, |c| {
                c.clear(Color::WHITE);
                c.draw_list(&items, 0.0, 0.0, 1.0, &Font(w));
            });
            px.iter().filter(|p| **p & 0xff < 128).count()
        };
        release_cache();
        assert_eq!([ink(3), ink(3), ink(7), ink(7)], [24, 24, 56, 56]);
        release_cache();
    }

    /// Quadros de uma animação, um de cada vez na memória: iguais nas bordas
    /// e no fundo, diferentes no meio.
    #[test]
    fn frames_that_reuse_the_same_memory_are_different_images() {
        release_cache();
        for n in 0..12usize {
            next_frame();
            let mut frame = Image {
                width: 40,
                height: 20,
                px: vec![0xffff_ffff; 800],
            };
            frame.px[401 + n] = 0xff00_0000;
            let r = Rect::new(0.0, 0.0, 40.0, 20.0);
            let mut still = Layer::new(r);
            still.live = true;
            still.owner = 11;
            still.opacity = 0.9;
            let items = [
                DisplayItem::PushLayer(Box::new(still)),
                DisplayItem::Image {
                    rect: r,
                    clip: r,
                    radii: Radii::default(),
                    image: std::sync::Arc::new(frame),
                    alpha: 1.0,
                },
                DisplayItem::PopLayer,
            ];
            let px = draw(40, 20, &items);
            let ink = px.iter().position(|p| *p & 0xff < 128);
            assert_eq!(ink, Some(401 + n), "quadro {n}");
        }
        release_cache();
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
                radii: Radii::uniform(4.0),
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
                radii: Radii::ZERO,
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
                radii: Radii::ZERO,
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
    fn mask_gradient_and_composite_cut_layer_alpha() {
        // Máscara linear de transparente (esquerda) a opaco (direita), em
        // ladrilhos de 20px; uma segunda camada (por cima) com `intersect`
        // deixa só a faixa do topo.
        let fade = std::sync::Arc::new(Gradient {
            kind: GradientKind::Linear { angle: 90.0 },
            stops: vec![(Color::TRANSPARENT, 0.0), (Color::BLACK, 1.0)],
            repeating: false,
        });
        let solid = std::sync::Arc::new(Gradient {
            kind: GradientKind::Linear { angle: 180.0 },
            stops: vec![(Color::BLACK, 0.0), (Color::BLACK, 1.0)],
            repeating: false,
        });
        let bx = Rect::new(0.0, 0.0, 40.0, 20.0);
        let mut l = Layer::new(bx);
        l.mask = Some(Box::new(Mask {
            layers: vec![
                rush_gfx::MaskLayer {
                    image: MaskImage::Gradient(fade),
                    tiles: vec![
                        Rect::new(0.0, 0.0, 20.0, 20.0),
                        Rect::new(20.0, 0.0, 20.0, 20.0),
                    ],
                    clip: bx,
                    composite: MaskComposite::Add,
                    luminance: false,
                },
                rush_gfx::MaskLayer {
                    image: MaskImage::Gradient(solid),
                    tiles: vec![Rect::new(0.0, 0.0, 40.0, 5.0)],
                    clip: bx,
                    composite: MaskComposite::Intersect,
                    luminance: false,
                },
            ],
        }));
        let items = [
            DisplayItem::PushLayer(Box::new(l)),
            DisplayItem::Rect {
                rect: bx,
                color: Color::rgb(255, 0, 0),
            },
            DisplayItem::PopLayer,
        ];
        let px = draw(40, 20, &items);
        // `draw` pinta sobre branco: quanto mais máscara, menos verde.
        let green = |x: usize, y: usize| (px[y * 40 + x] >> 8) & 0xff;
        assert!(green(1, 2) > 230, "início do ladrilho quase transparente");
        assert!(green(18, 2) < 40, "fim do ladrilho quase opaco");
        assert!(green(21, 2) > 230, "o segundo ladrilho recomeça");
        assert_eq!(px[2 * 40 + 18] >> 16 & 0xff, 255);
        assert_eq!(green(18, 10), 255, "fora da faixa: a interseção apaga");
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
        // Dentro da camada que segura um `fixed`, ele lê a mesma página.
        let held = |change: &dyn Fn(&mut Layer)| {
            let mut out = Layer::new(Rect::new(0.0, 0.0, 40.0, 10.0));
            out.owner = 1 << 31 | 7;
            change(&mut out);
            let mut all = items.clone();
            all.insert(10, DisplayItem::PushLayer(Box::new(out)));
            all.push(DisplayItem::PopLayer);
            draw(40, 10, &all)
        };
        assert_eq!(held(&|_| ()), px);
        // Um grupo com opacidade isola o fundo: nada para desfocar.
        let faded = held(&|l| l.opacity = 0.5);
        assert_eq!(faded[5 * 40 + 20], 0, "a listra segue nítida");
    }

    #[test]
    fn backdrop_ignores_what_is_outside_the_box() {
        // Botão de vidro sobre branco, encostado numa faixa preta: o preto
        // não pode vazar para dentro dele.
        let mut l = Layer::new(Rect::default());
        l.backdrop = vec![Filter::Blur(50.0)];
        l.backdrop_rect = Rect::new(10.0, 0.0, 20.0, 10.0);
        let items = [
            rect_item(30.0, 10.0, Color::BLACK),
            rect_item(0.0, 10.0, Color::BLACK),
            DisplayItem::PushLayer(Box::new(l)),
            DisplayItem::PopLayer,
        ];
        let px = draw(40, 10, &items);
        for x in 10..30 {
            assert!(px[5 * 40 + x] & 0xff >= 0xfd, "x = {x}");
        }
        assert_eq!((mirror(-1, 0, 4), mirror(4, 0, 4)), (0, 3));
        assert_eq!((mirror(9, 2, 5), mirror(3, 2, 5)), (3, 3));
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

    #[test]
    fn per_corner_radii_round_only_their_corners() {
        // Só os cantos de cima arredondados (Tailwind `rounded-t-lg`).
        let radii = Radii {
            x: [8.0, 8.0, 0.0, 0.0],
            y: [8.0, 8.0, 0.0, 0.0],
        };
        let px = draw(
            20,
            20,
            &[DisplayItem::RoundRect {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                radii,
                color: Color::BLACK,
            }],
        );
        assert_eq!(px[0], 0xffffff, "canto de cima arredondado");
        assert_eq!(px[19], 0xffffff);
        assert_eq!(px[19 * 20], 0x000000, "canto de baixo reto");
        assert_eq!(px[19 * 20 + 19], 0x000000);
        // Borda com lados de cores diferentes e cantos elípticos.
        let px = draw(
            30,
            20,
            &[DisplayItem::Border {
                lines: [rush_gfx::Line::Solid; 4],
                rect: Rect::new(0.0, 0.0, 30.0, 20.0),
                radii: Radii {
                    x: [10.0; 4],
                    y: [5.0; 4],
                },
                widths: [2.0, 0.0, 2.0, 0.0],
                colors: [
                    Color::rgb(255, 0, 0),
                    Color::BLACK,
                    Color::rgb(0, 0, 255),
                    Color::BLACK,
                ],
            }],
        );
        assert_eq!(px[15], 0xff0000, "borda de cima vermelha");
        assert_eq!(px[19 * 30 + 15], 0x0000ff, "borda de baixo azul");
        assert_eq!(px[10 * 30 + 15], 0xffffff, "miolo vazio");
        assert_eq!(px[0], 0xffffff, "canto de fora vazio");
    }

    #[test]
    fn layer_round_clip_cuts_corners() {
        let mut l = Layer::new(Rect::new(0.0, 0.0, 20.0, 20.0));
        l.round_clip = Some((Rect::new(0.0, 0.0, 20.0, 20.0), Radii::uniform(6.0)));
        let items = [
            DisplayItem::PushLayer(Box::new(l)),
            DisplayItem::Rect {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                color: Color::BLACK,
            },
            DisplayItem::PopLayer,
        ];
        let px = draw(20, 20, &items);
        assert_eq!(px[0], 0xffffff, "canto recortado");
        assert_eq!(px[19 * 20 + 19], 0xffffff);
        assert_eq!(px[10 * 20 + 10], 0x000000, "miolo intacto");
        assert_eq!(px[10 * 20], 0x000000, "meio da lateral intacto");
    }

    #[test]
    fn blend_modes_mix_with_backdrop() {
        let gray = Color::rgb(128, 128, 128);
        let run = |mode: Blend, top: Color| {
            let mut l = Layer::new(Rect::new(0.0, 0.0, 4.0, 4.0));
            l.blend = mode;
            let items = [
                DisplayItem::Rect {
                    rect: Rect::new(0.0, 0.0, 4.0, 4.0),
                    color: gray,
                },
                DisplayItem::PushLayer(Box::new(l)),
                DisplayItem::Rect {
                    rect: Rect::new(0.0, 0.0, 4.0, 4.0),
                    color: top,
                },
                DisplayItem::PopLayer,
            ];
            draw(4, 4, &items)[5]
        };
        let red = Color::rgb(255, 0, 0);
        assert_eq!(run(Blend::Multiply, red), 0x800000);
        assert_eq!(run(Blend::Screen, red), 0xff8080);
        assert_eq!(run(Blend::Difference, Color::WHITE), 0x7f7f7f);
        assert_eq!(run(Blend::Darken, Color::WHITE), 0x808080);
        assert_eq!(run(Blend::Lighten, Color::BLACK), 0x808080);
        // Luminosidade do topo (branco) com a cor do fundo (cinza): branco.
        assert_eq!(run(Blend::Luminosity, Color::WHITE), 0xffffff);
        // Cor do topo com a luminância do fundo: vermelho escurecido.
        let p = run(Blend::Color, red);
        assert!((p >> 16) & 0xff > (p >> 8) & 0xff, "{p:06x}");
        // Em camada transparente o modo vira composição normal.
        assert_eq!(
            fx::blend_px(0, 0xff00_ff00, 256, Blend::Multiply, true),
            0xff00_ff00
        );
    }

    #[test]
    fn text_gamma_lut_is_monotonic_and_boosts_light_text() {
        for v in [0u8, 40, 90, 128, 170, 220, 255] {
            let t = Canvas::text_gamma(Color::rgb(v, v, v));
            assert_eq!((t[0], t[255]), (0, 255), "extremos fixos ({v})");
            assert!(t.windows(2).all(|w| w[0] <= w[1]), "monotônica ({v})");
        }
        // Texto branco: meia cobertura vira bem mais (gama 1,8, como o Chrome).
        let white = Canvas::text_gamma(Color::WHITE);
        assert!(white[128] > 170, "{}", white[128]);
        // Texto preto: contraste realçado, sem engordar demais.
        let black = Canvas::text_gamma(Color::BLACK);
        assert!(black[128] >= 128 && black[128] < white[128]);
        // O alfa não muda a tabela (o Skia usa só a cor).
        assert!(std::ptr::eq(
            Canvas::text_gamma(Color::rgba(255, 255, 255, 90)),
            white
        ));
    }

    #[test]
    fn text_in_a_moved_layer_keeps_its_glyphs() {
        let text = |t: &str| DisplayItem::Text {
            x: 0.0,
            baseline: 20.0,
            text: t.into(),
            font: FontSpec::new(12.0),
            color: Color::BLACK,
        };
        let mut l = rush_gfx::Layer::new(Rect::new(0.0, 0.0, 100.0, 30.0));
        l.transform = Some(rush_gfx::Affine::translate(0.0, 500.0));
        let items = [
            text("fora"),
            DisplayItem::PushLayer(Box::new(l)),
            text("preso"),
            DisplayItem::PopLayer,
        ];
        let snap = TextSnapshot::build(&items, 1.0, 500.0, 900.0, &NoGlyphs);
        assert_eq!(snap.entries.len(), 1);
        assert!(snap.entries.keys().all(|k| k.0 == "preso"));
    }

    #[test]
    fn tiles_look_the_same_as_one_by_one() {
        let clip = Rect::new(20.0, 10.0, 260.0, 170.0);
        let line = GradientKind::Linear { angle: 135.0 };
        let dot = GradientKind::Radial {
            cx: 4.0,
            cy: 4.0,
            rx: 2.0,
            ry: 2.0,
        };
        for (kind, at, size) in [(line, (16.5, 7.25), 5.0), (dot, (12.0, 9.5), 8.0)] {
            let red = Color::rgba(200, 0, 0, 180);
            let stops = vec![(red, 0.0), (red, 0.5), (Color::TRANSPARENT, 0.9)];
            let first = DisplayItem::Gradient {
                rect: Rect::new(at.0, at.1, size, size),
                clip,
                radii: Radii::uniform(30.0),
                gradient: std::sync::Arc::new(Gradient {
                    kind,
                    stops,
                    repeating: false,
                }),
                alpha: 0.8,
            };
            let t = Tiles {
                first,
                count: (54, 35),
            };
            let one: Vec<_> = (0..35)
                .flat_map(|j| (0..54).map(move |i| (i, j)))
                .map(|(i, j)| t.tile(i, j))
                .collect();
            let all = [DisplayItem::Tiles(Box::new(t))];
            let draw = |items: &[DisplayItem], oy: f32, scale: f32| {
                let mut px = vec![0u32; 400 * 300];
                let mut c = Canvas::new(&mut px, 400, 300);
                c.clear(Color::WHITE);
                c.draw_list(items, 0.0, oy, scale, &NoGlyphs);
                px
            };
            let near = |a: &[u32], b: &[u32]| {
                a.iter().zip(b).all(|(a, b)| {
                    let d = |s: u32| ((a >> s) & 255).abs_diff((b >> s) & 255);
                    d(0) <= 3 && d(8) <= 3 && d(16) <= 3
                })
            };
            for scale in [1.0, 1.25, 2.0] {
                let whole = draw(&all, 0.0, scale);
                assert!(near(&whole, &draw(&one, 0.0, scale)), "{size} {scale}");
                // Rolar não muda a fase do padrão.
                let down = draw(&all, -37.0, scale);
                assert!(
                    near(&whole[37 * 400..], &down[..263 * 400]),
                    "{size} {scale}"
                );
            }
        }
    }

    #[test]
    fn a_much_smaller_image_is_averaged() {
        let px = (0..160 * 160).map(|i| match (i / 160 + i % 160) % 2 {
            0 => 0xffff_ffff,
            _ => 0xff00_0000,
        });
        let img = Image {
            width: 160,
            height: 160,
            px: px.collect(),
        };
        let mut out = vec![0u32; 20 * 20];
        let r = Rect::new(4.0, 4.0, 10.0, 10.0);
        Canvas::new(&mut out, 20, 20).draw_image(&img, r, r, &Radii::default(), 1.0);
        assert_eq!(out[0], 0);
        assert_eq!(out[9 * 20 + 9] & 0xff_ffff, 0x80_8080);
    }

    #[test]
    fn parallel_stripe_rasterization_matches_sequential() {
        let mut items = Vec::new();
        for i in 0..32 {
            let y = (i as f32) * 18.0 + 10.0;
            items.push(DisplayItem::RoundRect {
                rect: Rect::new(20.0 + (i % 4) as f32 * 140.0, y, 120.0, 14.0),
                radii: Radii::uniform(4.0),
                color: Color::rgba((i * 7) as u8, 100, (255 - i * 5) as u8, 220),
            });
        }
        items.push(DisplayItem::BoxShadow {
            rect: Rect::new(200.0, 200.0, 200.0, 200.0),
            radii: Radii::uniform(8.0),
            shadow: shadow(10.0, 2.0, false),
        });
        let (w, h) = (640u32, 640u32);
        let mut par = vec![0u32; (w * h) as usize];
        {
            let mut c = Canvas::new(&mut par, w, h);
            c.clear(Color::WHITE);
            c.draw_list(&items, 0.0, 0.0, 1.0, &NoGlyphs);
        }
        let mut seq = vec![0u32; (w * h) as usize];
        {
            let mut c = Canvas::new(&mut seq, w, h);
            c.clear(Color::WHITE);
            c.draw_list_inner(&items, 0.0, 0.0, 1.0, &NoGlyphs);
        }
        assert_eq!(
            par, seq,
            "rasterização paralela por faixas deve ser idêntica à sequencial"
        );
        // O desfoque do fundo atravessa as faixas; o `Clip` segue valendo
        // para o que vem depois dele.
        let mut l = Layer::new(Rect::default());
        l.backdrop = vec![Filter::Blur(12.0)];
        l.backdrop_rect = Rect::new(50.0, 0.0, 300.0, 640.0);
        let glass = [
            DisplayItem::Clip(Some(Rect::new(0.0, 0.0, 640.0, 330.0))),
            DisplayItem::PushLayer(Box::new(l)),
            DisplayItem::PopLayer,
            rect_item(400.0, 50.0, Color::BLACK),
        ];
        let at = items.len();
        let tail = items.clone();
        items.extend(glass);
        items.extend(tail);
        assert_eq!(blurred_glass(&items), at + 1..at + 3);
        for buf in [&mut par, &mut seq] {
            buf.fill(0xffffff);
        }
        Canvas::new(&mut par, w, h).draw_list(&items, 0.0, 0.0, 1.0, &NoGlyphs);
        Canvas::new(&mut seq, w, h).draw_list_inner(&items, 0.0, 0.0, 1.0, &NoGlyphs);
        assert!(par == seq, "vidro sobre as faixas");
        // Linhas de base em meio pixel, com a perna da letra na faixa de
        // baixo.
        struct Leg;
        impl GlyphSource for Leg {
            fn for_each_glyph(&self, _: &str, _: &FontSpec, f: &mut dyn FnMut(f32, &GlyphBitmap)) {
                let leg = GlyphBitmap {
                    width: 1,
                    height: 4,
                    coverage: vec![255; 4],
                    ..GlyphBitmap::default()
                };
                f(0.0, &leg);
            }
        }
        let items: Vec<DisplayItem> = (0..320)
            .map(|i| DisplayItem::Text {
                x: 2.0 * i as f32,
                baseline: 2.0 * i as f32 + 1.5,
                text: "p".into(),
                font: FontSpec::new(12.0),
                color: Color::BLACK,
            })
            .collect();
        for buf in [&mut par, &mut seq] {
            buf.fill(0xffffff);
        }
        Canvas::new(&mut par, w, h).draw_list(&items, 0.0, 0.0, 1.0, &Leg);
        Canvas::new(&mut seq, w, h).draw_list_inner(&items, 0.0, 0.0, 1.0, &Leg);
        assert!(par == seq, "pernas de letras entre as faixas");
    }
}
