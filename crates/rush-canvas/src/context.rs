//! O contexto 2D: estado, pilha de `save`/`restore`, caminho atual e o
//! pipeline de desenho comum a preenchimentos, contornos, imagens e texto:
//!
//! 1. a forma vira cobertura (máscara) no dispositivo;
//! 2. com sombra ativa, a cobertura × alfa da tinta é desfocada, deslocada
//!    (sem a transformação), tingida e composta;
//! 3. a tinta × cobertura × `globalAlpha` é composta com o operador atual
//!    dentro do recorte. Operadores como `source-in` e `copy` alcançam toda
//!    a região de recorte (fonte transparente fora da forma).

use std::borrow::Cow;
use std::sync::Arc;

use rush_gfx::{Affine, Color, FontSpec, Image};

use crate::blend::{composite, pack, premul, unpack, Px};
use crate::fx::{blur, shift_frac};
use crate::paint::{Paint, Shader, Tile};
use crate::path::{Path, Pt};
use crate::raster::{contains, fill_polys, IRect, Mask};
use crate::stroke::{stroke, StrokeStyle};
use crate::text::{align_shift, glyph_mask, measure, outline, parse_font, VMetrics};
use crate::{
    Composite, FillRule, LineCap, LineJoin, TextAlign, TextBaseline, TextMetrics, TextPort,
};

/// Tolerância de achatamento de curvas, em px do dispositivo.
const TOL: f32 = 0.05;

/// Maior área de bitmap (a mesma do Chrome); acima disso o bitmap fica vazio.
const MAX_AREA: u64 = 1 << 28;

/// Profundidade máxima da pilha de `save`.
const MAX_STACK: usize = 1 << 16;

/// Recorte: a caixa onde a cobertura é > 0 e, se ela não for 1 em toda a
/// caixa, a cobertura por pixel (só da caixa: páginas com centenas de
/// recortes pequenos não alocam o bitmap inteiro a cada um).
#[derive(Clone, Debug)]
struct Clip {
    mask: Option<Vec<f32>>,
    rect: IRect,
}

impl Clip {
    /// Cobertura da linha `y` (dentro da caixa); `None` = 1 em toda ela.
    fn row(&self, y: i32) -> Option<&[f32]> {
        let w = (self.rect.x1 - self.rect.x0) as usize;
        let o = (y - self.rect.y0) as usize * w;
        self.mask.as_ref().map(|m| &m[o..o + w])
    }

    /// Recorte por `m`, dentro do recorte `old`.
    fn new(m: Option<&Mask>, old: Option<&Clip>) -> Clip {
        match m {
            Some(m) => Clip::of(m.rect(), &m.a, old),
            None => Clip::EMPTY,
        }
    }

    const EMPTY: Clip = Clip {
        mask: None,
        rect: IRect {
            x0: 0,
            y0: 0,
            x1: 0,
            y1: 0,
        },
    };

    /// Recorte pela cobertura `a` da caixa `area`, dentro de `old`.
    fn of(area: IRect, a: &[f32], old: Option<&Clip>) -> Clip {
        let mut rect = area;
        if let Some(c) = old {
            rect = rect.intersect(&c.rect);
        }
        if rect.is_empty() {
            return Clip::EMPTY;
        }
        let w = (area.x1 - area.x0) as usize;
        let mut mask = Vec::with_capacity(((rect.x1 - rect.x0) * (rect.y1 - rect.y0)) as usize);
        let mut full = true;
        for y in rect.y0..rect.y1 {
            let o = (y - area.y0) as usize * w;
            let row = &a[o + (rect.x0 - area.x0) as usize..o + (rect.x1 - area.x0) as usize];
            match old.and_then(|c| c.row(y).map(|r| (c.rect.x0, r))) {
                Some((x0, prev)) => mask.extend(
                    row.iter()
                        .zip(&prev[(rect.x0 - x0) as usize..])
                        .map(|(a, b)| a * b),
                ),
                None => mask.extend_from_slice(row),
            }
            let n = row.len();
            full &= mask[mask.len() - n..].iter().all(|&k| k >= 1.0);
        }
        Clip {
            mask: (!full).then_some(mask),
            rect,
        }
    }
}

#[derive(Clone, Debug)]
struct State {
    ctm: Affine,
    alpha: f32,
    op: Composite,
    fill: Paint,
    stroke: Paint,
    line_width: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dash: Vec<f32>,
    dash_offset: f32,
    shadow_color: Color,
    shadow_blur: f32,
    shadow_x: f32,
    shadow_y: f32,
    smoothing: bool,
    font: FontSpec,
    font_css: String,
    align: TextAlign,
    baseline: TextBaseline,
    clip: Option<Arc<Clip>>,
}

impl Default for State {
    fn default() -> Self {
        let mut font = FontSpec::new(10.0);
        font.families[0] = rush_gfx::family::SANS_SERIF;
        State {
            ctm: Affine::IDENTITY,
            alpha: 1.0,
            op: Composite::SourceOver,
            fill: Paint::Color(Color::BLACK),
            stroke: Paint::Color(Color::BLACK),
            line_width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: Vec::new(),
            dash_offset: 0.0,
            shadow_color: Color::TRANSPARENT,
            shadow_blur: 0.0,
            shadow_x: 0.0,
            shadow_y: 0.0,
            smoothing: true,
            font,
            font_css: "10px sans-serif".into(),
            align: TextAlign::Start,
            baseline: TextBaseline::Alphabetic,
            clip: None,
        }
    }
}

/// O que vai ser pintado: polígonos ainda por rasterizar (a área depende
/// de para onde a sombra vai) ou uma máscara pronta (texto).
enum Shape {
    Polys(Vec<Vec<Pt>>, FillRule),
    Mask(Mask),
}

/// Cobertura da forma dentro de `bounds`.
fn coverage(shape: &Shape, bounds: IRect) -> Option<Cow<'_, Mask>> {
    match shape {
        Shape::Polys(p, rule) => fill_polys(p, *rule, bounds).map(Cow::Owned),
        Shape::Mask(m) => {
            let r = m.rect().intersect(&bounds);
            if r.is_empty() {
                return None;
            }
            if r == m.rect() {
                return Some(Cow::Borrowed(m));
            }
            let mut out = Mask::new(r);
            for y in r.y0..r.y1 {
                let src = &m.row(y)?[(r.x0 - m.x0) as usize..(r.x1 - m.x0) as usize];
                let o = (y - r.y0) as usize * out.w;
                out.a[o..o + out.w].copy_from_slice(src);
            }
            Some(Cow::Owned(out))
        }
    }
}

fn finite(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite())
}

fn finite_m(m: &Affine) -> bool {
    finite(&[m.a, m.b, m.c, m.d, m.e, m.f])
}

fn blank(w: u32, h: u32) -> Image {
    if w as u64 * h as u64 > MAX_AREA {
        return Image::default();
    }
    Image {
        width: w,
        height: h,
        px: vec![0; w as usize * h as usize],
    }
}

/// Contexto `CanvasRenderingContext2D` com o bitmap.
#[derive(Clone)]
pub struct Context2D {
    w: u32,
    h: u32,
    img: Image,
    state: State,
    stack: Vec<State>,
    path: Path,
    gen: u64,
}

impl std::fmt::Debug for Context2D {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context2D")
            .field("width", &self.w)
            .field("height", &self.h)
            .field("generation", &self.gen)
            .finish()
    }
}

impl Context2D {
    /// Bitmap preto transparente de `width` × `height`.
    pub fn new(width: u32, height: u32) -> Context2D {
        Context2D {
            w: width,
            h: height,
            img: blank(width, height),
            state: State::default(),
            stack: Vec::new(),
            path: Path::new(),
            gen: 0,
        }
    }

    pub fn width(&self) -> u32 {
        self.w
    }

    pub fn height(&self) -> u32 {
        self.h
    }

    /// Mudar width/height do canvas: novo bitmap transparente e estado inicial.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.w = width;
        self.h = height;
        self.img = blank(width, height);
        self.state = State::default();
        self.stack.clear();
        self.path.clear();
        self.gen += 1;
    }

    /// Pixels (pré-multiplicados, 0xAARRGGBB, como rush_gfx::Image).
    pub fn image(&self) -> &Image {
        &self.img
    }

    /// Contador que muda a cada desenho (para quem guarda cópias).
    pub fn generation(&self) -> u64 {
        self.gen
    }

    // ------------------------------------------------------------- estado

    pub fn save(&mut self) {
        if self.stack.len() < MAX_STACK {
            self.stack.push(self.state.clone());
        }
    }

    pub fn restore(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.state = s;
        }
    }

    /// `reset()`: limpa o bitmap, o estado, a pilha e o caminho.
    pub fn reset(&mut self) {
        self.resize(self.w, self.h);
    }

    /// Transformação atual.
    pub fn transform_matrix(&self) -> Affine {
        self.state.ctm
    }

    pub fn set_transform(&mut self, m: Affine) {
        if finite_m(&m) {
            self.state.ctm = m;
        }
    }

    /// Multiplica a transformação atual por `m` (`m` age primeiro).
    pub fn transform(&mut self, m: Affine) {
        if finite_m(&m) {
            self.state.ctm = self.state.ctm.then(&m);
        }
    }

    pub fn translate(&mut self, x: f32, y: f32) {
        self.transform(Affine::translate(x, y));
    }

    pub fn scale(&mut self, x: f32, y: f32) {
        self.transform(Affine::scale(x, y));
    }

    /// Rotação em radianos (sentido horário na tela).
    pub fn rotate(&mut self, rad: f32) {
        if rad.is_finite() {
            let (s, c) = rad.sin_cos();
            self.transform(Affine::new(c, s, -s, c, 0.0, 0.0));
        }
    }

    pub fn global_alpha(&self) -> f32 {
        self.state.alpha
    }

    /// Ignora NaN e valores fora de [0, 1].
    pub fn set_global_alpha(&mut self, a: f32) {
        if (0.0..=1.0).contains(&a) {
            self.state.alpha = a;
        }
    }

    pub fn composite(&self) -> Composite {
        self.state.op
    }

    pub fn set_composite(&mut self, c: Composite) {
        self.state.op = c;
    }

    pub fn fill_style(&self) -> &Paint {
        &self.state.fill
    }

    pub fn set_fill_style(&mut self, p: Paint) {
        self.state.fill = p;
    }

    pub fn stroke_style(&self) -> &Paint {
        &self.state.stroke
    }

    pub fn set_stroke_style(&mut self, p: Paint) {
        self.state.stroke = p;
    }

    pub fn line_width(&self) -> f32 {
        self.state.line_width
    }

    /// Ignora ≤ 0, NaN e infinito.
    pub fn set_line_width(&mut self, w: f32) {
        if w > 0.0 && w.is_finite() {
            self.state.line_width = w;
        }
    }

    pub fn line_cap(&self) -> LineCap {
        self.state.cap
    }

    pub fn set_line_cap(&mut self, c: LineCap) {
        self.state.cap = c;
    }

    pub fn line_join(&self) -> LineJoin {
        self.state.join
    }

    pub fn set_line_join(&mut self, j: LineJoin) {
        self.state.join = j;
    }

    pub fn miter_limit(&self) -> f32 {
        self.state.miter
    }

    pub fn set_miter_limit(&mut self, m: f32) {
        if m > 0.0 && m.is_finite() {
            self.state.miter = m;
        }
    }

    pub fn line_dash(&self) -> &[f32] {
        &self.state.dash
    }

    /// Contagem ímpar é duplicada (como na especificação); valores
    /// negativos, NaN ou infinitos fazem a chamada ser ignorada.
    pub fn set_line_dash(&mut self, d: Vec<f32>) {
        if d.iter().any(|v| !v.is_finite() || *v < 0.0) {
            return;
        }
        let mut d = d;
        if d.len() % 2 == 1 {
            d.extend_from_within(..);
        }
        self.state.dash = d;
    }

    pub fn line_dash_offset(&self) -> f32 {
        self.state.dash_offset
    }

    pub fn set_line_dash_offset(&mut self, o: f32) {
        if o.is_finite() {
            self.state.dash_offset = o;
        }
    }

    /// (cor, desfoque, deslocamento x, deslocamento y).
    pub fn shadow(&self) -> (Color, f32, f32, f32) {
        let s = &self.state;
        (s.shadow_color, s.shadow_blur, s.shadow_x, s.shadow_y)
    }

    pub fn set_shadow_color(&mut self, c: Color) {
        self.state.shadow_color = c;
    }

    pub fn set_shadow_blur(&mut self, b: f32) {
        if b >= 0.0 && b.is_finite() {
            self.state.shadow_blur = b;
        }
    }

    pub fn set_shadow_offset(&mut self, x: f32, y: f32) {
        if x.is_finite() {
            self.state.shadow_x = x;
        }
        if y.is_finite() {
            self.state.shadow_y = y;
        }
    }

    pub fn image_smoothing(&self) -> bool {
        self.state.smoothing
    }

    pub fn set_image_smoothing(&mut self, on: bool) {
        self.state.smoothing = on;
    }

    /// `ctx.font` serializado.
    pub fn font(&self) -> &str {
        &self.state.font_css
    }

    /// A fonte atual já analisada.
    pub fn font_spec(&self) -> FontSpec {
        self.state.font
    }

    /// `false` = inválida, ignorada.
    pub fn set_font(&mut self, css: &str) -> bool {
        match parse_font(css) {
            Some((spec, ser)) => {
                self.state.font = spec;
                self.state.font_css = ser;
                true
            }
            None => false,
        }
    }

    pub fn text_align(&self) -> TextAlign {
        self.state.align
    }

    pub fn set_text_align(&mut self, a: TextAlign) {
        self.state.align = a;
    }

    pub fn text_baseline(&self) -> TextBaseline {
        self.state.baseline
    }

    pub fn set_text_baseline(&mut self, b: TextBaseline) {
        self.state.baseline = b;
    }

    // ------------------------------------------------------- caminho atual

    pub fn begin_path(&mut self) {
        self.path.clear();
    }

    pub fn move_to(&mut self, x: f32, y: f32) {
        let m = self.state.ctm;
        self.path.move_m(&m, x, y);
    }

    pub fn line_to(&mut self, x: f32, y: f32) {
        let m = self.state.ctm;
        self.path.line_m(&m, x, y);
    }

    pub fn quadratic_curve_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let m = self.state.ctm;
        self.path.quad_m(&m, cx, cy, x, y);
    }

    pub fn bezier_curve_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        let m = self.state.ctm;
        self.path.cubic_m(&m, [c1x, c1y, c2x, c2y, x, y]);
    }

    pub fn arc(&mut self, x: f32, y: f32, r: f32, a0: f32, a1: f32, ccw: bool) -> Result<(), ()> {
        let m = self.state.ctm;
        self.path.ellipse_m(&m, [x, y, r, r, 0.0, a0, a1], ccw)
    }

    pub fn arc_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) -> Result<(), ()> {
        let m = self.state.ctm;
        self.path.arc_to_m(&m, m.invert(), [x1, y1, x2, y2, r])
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ellipse(
        &mut self,
        x: f32,
        y: f32,
        rx: f32,
        ry: f32,
        rot: f32,
        a0: f32,
        a1: f32,
        ccw: bool,
    ) -> Result<(), ()> {
        let m = self.state.ctm;
        self.path.ellipse_m(&m, [x, y, rx, ry, rot, a0, a1], ccw)
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let m = self.state.ctm;
        self.path.rect_m(&m, x, y, w, h);
    }

    pub fn round_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: [(f32, f32); 4],
    ) -> Result<(), ()> {
        let m = self.state.ctm;
        self.path.round_rect_m(&m, [x, y, w, h], radii)
    }

    pub fn close_path(&mut self) {
        self.path.close();
    }

    // ------------------------------------------------------------- desenho

    /// Polígonos de preenchimento no dispositivo (`None` = caminho atual).
    fn fill_shape(&self, path: Option<&Path>) -> Vec<Vec<Pt>> {
        let subs = match path {
            None => self.path.flatten(TOL),
            Some(p) => p.transformed(&self.state.ctm).flatten(TOL),
        };
        subs.into_iter().map(|s| s.pts).collect()
    }

    /// Polígonos do contorno no dispositivo: o caminho é contornado no
    /// espaço do usuário e o resultado transformado.
    fn stroke_shape(&self, path: Option<&Path>) -> Vec<Vec<Pt>> {
        let st = &self.state;
        let m = st.ctm;
        let scale = m.max_scale();
        if !(scale.is_finite() && scale > 0.0) {
            return Vec::new();
        }
        let tol = TOL / scale;
        let subs = match path {
            None => {
                let Some(inv) = m.invert() else {
                    return Vec::new();
                };
                self.path.transformed(&inv).flatten(tol)
            }
            Some(p) => p.flatten(tol),
        };
        let style = StrokeStyle {
            hw: st.line_width * 0.5,
            cap: st.cap,
            join: st.join,
            miter: st.miter,
            dash: &st.dash,
            dash_offset: st.dash_offset,
            tol,
        };
        let mut polys = stroke(&subs, &style);
        for p in &mut polys {
            for q in p.iter_mut() {
                *q = m.apply(q.0, q.1);
            }
        }
        polys
    }

    /// `fill(path?, regra)`; `None` = caminho atual, `Some` = Path2D
    /// (transformado pela matriz atual).
    pub fn fill(&mut self, path: Option<&Path>, rule: FillRule) {
        let shape = Shape::Polys(self.fill_shape(path), rule);
        let paint = self.state.fill.clone();
        self.draw(shape, &paint);
    }

    pub fn stroke(&mut self, path: Option<&Path>) {
        let shape = Shape::Polys(self.stroke_shape(path), FillRule::NonZero);
        let paint = self.state.stroke.clone();
        self.draw(shape, &paint);
    }

    /// Intersecta o recorte com o caminho (antisserrilhado).
    pub fn clip(&mut self, path: Option<&Path>, rule: FillRule) {
        let canvas = self.canvas_rect();
        let polys = self.fill_shape(path);
        let mask = fill_polys(&polys, rule, canvas);
        let new = Clip::new(mask.as_ref(), self.state.clip.as_deref());
        self.state.clip = Some(Arc::new(new));
    }

    /// Intersecta o recorte com uma cobertura (0..1) do bitmap inteiro, linha
    /// a linha (máscaras suaves do PDF).
    pub fn clip_mask(&mut self, a: &[f32]) {
        if a.len() != self.img.px.len() {
            return;
        }
        let new = Clip::of(self.canvas_rect(), a, self.state.clip.as_deref());
        self.state.clip = Some(Arc::new(new));
    }

    /// Caixa do recorte atual em px do bitmap: `(x0, y0, x1, y1)`, vazia se
    /// nada mais aparece.
    pub fn clip_bounds(&self) -> (i32, i32, i32, i32) {
        let r = match &self.state.clip {
            Some(c) => c.rect,
            None => self.canvas_rect(),
        };
        (r.x0, r.y0, r.x1, r.y1)
    }

    /// Ponto (em px do canvas, sem a transformação) dentro do caminho.
    pub fn is_point_in_path(&self, path: Option<&Path>, x: f32, y: f32, rule: FillRule) -> bool {
        finite(&[x, y]) && contains(&self.fill_shape(path), x, y, rule)
    }

    /// Ponto (em px do canvas) dentro do contorno que `stroke` desenharia.
    pub fn is_point_in_stroke(&self, path: Option<&Path>, x: f32, y: f32) -> bool {
        finite(&[x, y]) && contains(&self.stroke_shape(path), x, y, FillRule::NonZero)
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if !finite(&[x, y, w, h]) || w == 0.0 || h == 0.0 {
            return;
        }
        let mut p = Path::new();
        p.rect(x, y, w, h);
        self.fill(Some(&p), FillRule::NonZero);
    }

    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if !finite(&[x, y, w, h]) || (w == 0.0 && h == 0.0) {
            return;
        }
        let mut p = Path::new();
        if w == 0.0 || h == 0.0 {
            p.move_to(x, y);
            p.line_to(x + w, y + h);
        } else {
            p.rect(x, y, w, h);
        }
        self.stroke(Some(&p));
    }

    /// Torna transparentes os pixels do retângulo (transformado) dentro do
    /// recorte; ignora sombra, alfa global e composição.
    pub fn clear_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if !finite(&[x, y, w, h]) || w == 0.0 || h == 0.0 {
            return;
        }
        let mut p = Path::new();
        p.rect(x, y, w, h);
        let polys = self.fill_shape(Some(&p));
        let Some(m) = fill_polys(&polys, FillRule::NonZero, self.canvas_rect()) else {
            return;
        };
        let iw = self.img.width as usize;
        let area = Clip::new(Some(&m), self.state.clip.as_deref());
        for y in area.rect.y0..area.rect.y1 {
            let row = area.row(y);
            for x in area.rect.x0..area.rect.x1 {
                let idx = y as usize * iw + x as usize;
                let k = row.map_or(1.0, |r| r[(x - area.rect.x0) as usize]);
                if k >= 1.0 {
                    self.img.px[idx] = 0;
                } else if k > 0.0 {
                    let d = unpack(self.img.px[idx]);
                    self.img.px[idx] = pack(d.map(|v| v * (1.0 - k)));
                }
            }
        }
        self.gen += 1;
    }

    /// drawImage com os 9 números (o JS normaliza as formas de 3 e 5 args):
    /// retângulo de origem na imagem (px da imagem) → destino (espaço do
    /// usuário, transformado). Respeita alfa global, composição, sombra,
    /// recorte e image_smoothing (bilinear vs vizinho mais próximo).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_image(
        &mut self,
        img: &Image,
        sx: f32,
        sy: f32,
        sw: f32,
        sh: f32,
        dx: f32,
        dy: f32,
        dw: f32,
        dh: f32,
    ) {
        if !finite(&[sx, sy, sw, sh, dx, dy, dw, dh]) || img.width == 0 || img.height == 0 {
            return;
        }
        if img.px.len() < img.width as usize * img.height as usize {
            return;
        }
        // Tamanhos negativos só definem o mesmo retângulo (sem espelhar).
        let norm = |p: f32, s: f32| if s < 0.0 { (p + s, -s) } else { (p, s) };
        let (mut sx, mut sw) = norm(sx, sw);
        let (mut sy, mut sh) = norm(sy, sh);
        let (mut dx, mut dw) = norm(dx, dw);
        let (mut dy, mut dh) = norm(dy, dh);
        if sw == 0.0 || sh == 0.0 || dw == 0.0 || dh == 0.0 {
            return;
        }
        // Recorta a origem à imagem e o destino na mesma proporção.
        let (kx, ky) = (dw / sw, dh / sh);
        let (iw, ih) = (img.width as f32, img.height as f32);
        let (x0, x1) = (sx.max(0.0), (sx + sw).min(iw));
        let (y0, y1) = (sy.max(0.0), (sy + sh).min(ih));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        dx += (x0 - sx) * kx;
        dy += (y0 - sy) * ky;
        dw = (x1 - x0) * kx;
        dh = (y1 - y0) * ky;
        (sx, sy, sw, sh) = (x0, y0, x1 - x0, y1 - y0);
        let to_dev = self
            .state
            .ctm
            .then(&Affine::translate(dx, dy))
            .then(&Affine::scale(kx, ky))
            .then(&Affine::translate(-sx, -sy));
        let Some(inv) = to_dev.invert() else {
            return;
        };
        let mut p = Path::new();
        p.rect(dx, dy, dw, dh);
        let shape = Shape::Polys(self.fill_shape(Some(&p)), FillRule::NonZero);
        let shader = Shader::Image {
            img,
            inv,
            tx: Tile::Clamp(sx.floor() as i32, (sx + sw).ceil() as i32),
            ty: Tile::Clamp(sy.floor() as i32, (sy + sh).ceil() as i32),
            smooth: self.state.smoothing,
        };
        self.render(shape, &shader);
    }

    /// RGBA de 8 bits sem pré-multiplicação, linha a linha; fora do bitmap = 0.
    pub fn get_image_data(&self, x: i32, y: i32, w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![0u8; w as usize * h as usize * 4];
        let (iw, ih) = (self.img.width as i64, self.img.height as i64);
        for row in 0..h as i64 {
            let sy = y as i64 + row;
            if sy < 0 || sy >= ih {
                continue;
            }
            for col in 0..w as i64 {
                let sx = x as i64 + col;
                if sx < 0 || sx >= iw {
                    continue;
                }
                let p = self.img.px[(sy * iw + sx) as usize];
                let o = ((row * w as i64 + col) * 4) as usize;
                let a = p >> 24;
                if a == 0 {
                    continue;
                }
                let un = |c: u32| ((c * 255 + a / 2) / a).min(255) as u8;
                out[o] = un((p >> 16) & 0xff);
                out[o + 1] = un((p >> 8) & 0xff);
                out[o + 2] = un(p & 0xff);
                out[o + 3] = a as u8;
            }
        }
        out
    }

    /// Ignora transformação, alfa, composição, sombra e recorte (spec).
    /// `dirty` = (x, y, w, h) dentro dos dados.
    pub fn put_image_data(
        &mut self,
        data: &[u8],
        data_w: u32,
        data_h: u32,
        dx: i32,
        dy: i32,
        dirty: Option<(i32, i32, i32, i32)>,
    ) {
        let (dw, dh) = (data_w as i64, data_h as i64);
        let (mut x0, mut y0, mut w, mut h) = match dirty {
            Some((x, y, w, h)) => (x as i64, y as i64, w as i64, h as i64),
            None => (0, 0, dw, dh),
        };
        if w < 0 {
            x0 += w;
            w = -w;
        }
        if h < 0 {
            y0 += h;
            h = -h;
        }
        if x0 < 0 {
            w += x0;
            x0 = 0;
        }
        if y0 < 0 {
            h += y0;
            y0 = 0;
        }
        w = w.min(dw - x0);
        h = h.min(dh - y0);
        if w <= 0 || h <= 0 {
            return;
        }
        let (iw, ih) = (self.img.width as i64, self.img.height as i64);
        for sy in y0..y0 + h {
            let ty = dy as i64 + sy;
            if ty < 0 || ty >= ih {
                continue;
            }
            for sx in x0..x0 + w {
                let tx = dx as i64 + sx;
                if tx < 0 || tx >= iw {
                    continue;
                }
                let i = ((sy * dw + sx) * 4) as usize;
                let Some(p) = data.get(i..i + 4) else {
                    continue;
                };
                let a = p[3] as u32;
                let pm = |c: u8| (c as u32 * a + 127) / 255;
                self.img.px[(ty * iw + tx) as usize] =
                    (a << 24) | (pm(p[0]) << 16) | (pm(p[1]) << 8) | pm(p[2]);
            }
        }
        self.gen += 1;
    }

    /// PNG do bitmap (sem pré-multiplicação).
    pub fn to_png(&self) -> Vec<u8> {
        let (w, h) = (self.img.width, self.img.height);
        crate::encode_png(w, h, &self.get_image_data(0, 0, w, h))
    }

    // --------------------------------------------------------------- texto

    pub fn fill_text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        max_width: Option<f32>,
        port: Option<&dyn TextPort>,
    ) {
        self.text(text, x, y, max_width, port, false);
    }

    /// Contorno do texto, aproximado pela borda da máscara dos glifos
    /// (dilatada menos erodida pela meia largura da linha).
    pub fn stroke_text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        max_width: Option<f32>,
        port: Option<&dyn TextPort>,
    ) {
        self.text(text, x, y, max_width, port, true);
    }

    /// Sem porta: aproxima (largura 0.55em por caractere, ascent 0.8em,
    /// descent 0.2em).
    pub fn measure_text(&self, text: &str, port: Option<&dyn TextPort>) -> TextMetrics {
        let st = &self.state;
        measure(text, &st.font, st.align, st.baseline, port)
    }

    fn text(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        max_width: Option<f32>,
        port: Option<&dyn TextPort>,
        stroke: bool,
    ) {
        let Some(port) = port else { return };
        if text.is_empty() || !finite(&[x, y]) {
            return;
        }
        if let Some(mw) = max_width {
            if mw.is_nan() || mw <= 0.0 {
                return;
            }
        }
        let st = &self.state;
        let font = st.font;
        let width = port.advance(text, &font);
        let hs = match max_width {
            Some(mw) if width > mw && width > 0.0 => mw / width,
            _ => 1.0,
        };
        let vm = VMetrics::new(Some(port.line_metrics(&font)), font.size);
        let dx = align_shift(st.align, width);
        let by = vm.baseline_shift(st.baseline);
        let m = st
            .ctm
            .then(&Affine::translate(x, y + by))
            .then(&Affine::scale(hs, 1.0))
            .then(&Affine::translate(dx, 0.0));
        // Caminho rápido: só translação + escala uniforme → glifos
        // rasterizados direto no tamanho do dispositivo, nítidos.
        let fast =
            m.b.abs() < 1e-6 && m.c.abs() < 1e-6 && m.a > 0.0 && (m.a - m.d).abs() <= 1e-4 * m.a;
        let gs = if fast { m.a } else { m.max_scale() };
        if !(gs.is_finite() && gs > 0.0) || !finite_m(&m) {
            return;
        }
        let Some(mut gm) = glyph_mask(port, text, &font.scaled(gs)) else {
            return;
        };
        if stroke {
            gm = outline(&gm, st.line_width * 0.5 * gs);
        }
        let dev = if fast {
            gm.x0 = gm.x0.saturating_add(m.e.round() as i32);
            gm.y0 = gm.y0.saturating_add(m.f.round() as i32);
            gm
        } else {
            let to_dev = m.then(&Affine::scale(1.0 / gs, 1.0 / gs));
            let Some(dm) = resample(&gm, &to_dev, self.raster_bounds()) else {
                return;
            };
            dm
        };
        let paint = if stroke {
            st.stroke.clone()
        } else {
            st.fill.clone()
        };
        self.draw(Shape::Mask(dev), &paint);
    }

    // ------------------------------------------------------------ pipeline

    fn canvas_rect(&self) -> IRect {
        IRect::new(0, 0, self.img.width as i32, self.img.height as i32)
    }

    fn shadow_on(&self) -> bool {
        let s = &self.state;
        s.shadow_color.a > 0 && (s.shadow_blur > 0.0 || s.shadow_x != 0.0 || s.shadow_y != 0.0)
    }

    /// Deslocamento inteiro da sombra (limitado) e a fração.
    fn shadow_shift(&self) -> (i32, i32, f32, f32) {
        let s = &self.state;
        let lim = 1e7;
        let (ox, oy) = (s.shadow_x.clamp(-lim, lim), s.shadow_y.clamp(-lim, lim));
        let (ix, iy) = (ox.floor(), oy.floor());
        (ix as i32, iy as i32, ox - ix, oy - iy)
    }

    fn shadow_margin(&self) -> i32 {
        (self.state.shadow_blur * 0.5 * 3.0).ceil().min(4096.0) as i32 + 2
    }

    /// Área que pode afetar o bitmap (inclui o que a sombra traz de fora).
    fn raster_bounds(&self) -> IRect {
        let c = self.canvas_rect();
        if !self.shadow_on() {
            return c;
        }
        let (ix, iy, ..) = self.shadow_shift();
        c.union(&c.translate(-ix, -iy).outset(self.shadow_margin()))
    }

    fn draw(&mut self, shape: Shape, paint: &Paint) {
        let shader = Shader::new(paint, &self.state.ctm, self.state.smoothing);
        self.render(shape, &shader);
    }

    fn render(&mut self, shape: Shape, shader: &Shader) {
        let (alpha, op) = (self.state.alpha, self.state.op);
        if op.bounded() && (alpha <= 0.0 || shader.solid().is_some_and(|c| c[3] <= 0.0)) {
            return;
        }
        if self.shadow_on() {
            self.draw_shadow(&shape, shader);
        }
        let mask = coverage(&shape, self.canvas_rect());
        self.composite_mask(mask.as_deref(), shader, alpha, op);
        self.gen += 1;
    }

    /// Sombra: alfa da forma × tinta, desfocado (σ = blur/2), deslocado em
    /// px do dispositivo e tingido com a cor da sombra.
    fn draw_shadow(&mut self, shape: &Shape, shader: &Shader) {
        let (ix, iy, fx, fy) = self.shadow_shift();
        let margin = self.shadow_margin();
        let src_bounds = self.canvas_rect().translate(-ix, -iy).outset(margin + 1);
        let Some(cov) = coverage(shape, src_bounds) else {
            return;
        };
        let mut a = Mask::new(cov.rect().outset(margin + 1));
        let solid = shader.solid();
        let mut row = vec![[0.0f32; 4]; cov.w];
        for y in cov.y0..cov.y0 + cov.h as i32 {
            let Some(c) = cov.row(y) else { continue };
            if solid.is_none() {
                shader.shade_row(cov.x0, y, &mut row);
            }
            let o = (y - a.y0) as usize * a.w + (cov.x0 - a.x0) as usize;
            for (i, &k) in c.iter().enumerate() {
                let sa = solid.map_or(row[i][3], |s| s[3]);
                a.a[o + i] = k * sa;
            }
        }
        blur(&mut a, self.state.shadow_blur * 0.5);
        shift_frac(&mut a, fx, fy);
        a.x0 = a.x0.saturating_add(ix);
        a.y0 = a.y0.saturating_add(iy);
        let color = Shader::Solid(premul(self.state.shadow_color));
        let (alpha, op) = (self.state.alpha, self.state.op);
        self.composite_mask(Some(&a), &color, alpha, op);
    }

    /// Compõe `shader` × cobertura × `alpha` no bitmap, dentro do recorte.
    fn composite_mask(&mut self, mask: Option<&Mask>, shader: &Shader, alpha: f32, op: Composite) {
        let canvas = self.canvas_rect();
        let bounded = op.bounded();
        let mut region = match (bounded, mask) {
            (true, Some(m)) => m.rect().intersect(&canvas),
            (true, None) => return,
            (false, _) => canvas,
        };
        let clip = self.state.clip.clone();
        if let Some(c) = &clip {
            region = region.intersect(&c.rect);
        }
        if region.is_empty() {
            return;
        }
        let w = self.img.width as usize;
        let solid = shader.solid();
        let mut row: Vec<Px> = Vec::new();
        for y in region.y0..region.y1 {
            let mrow = mask.and_then(|m| m.row(y).map(|r| (m.x0, r)));
            let (sx0, sx1) = match mrow {
                Some((mx, r)) => (mx.max(region.x0), (mx + r.len() as i32).min(region.x1)),
                None => (0, 0),
            };
            if bounded && sx0 >= sx1 {
                continue;
            }
            if solid.is_none() && sx0 < sx1 {
                row.resize((sx1 - sx0) as usize, [0.0; 4]);
                shader.shade_row(sx0, y, &mut row[..(sx1 - sx0) as usize]);
            }
            let line = &mut self.img.px[y as usize * w..(y as usize + 1) * w];
            let crow = clip.as_ref().and_then(|c| Some((c.rect.x0, c.row(y)?)));
            let (xa, xb) = if bounded {
                (sx0, sx1)
            } else {
                (region.x0, region.x1)
            };
            for x in xa..xb {
                let k = crow.map_or(1.0, |(x0, c)| c[(x - x0) as usize]);
                if k <= 0.0 {
                    continue;
                }
                let cov = match mrow {
                    Some((mx, r)) if x >= sx0 && x < sx1 => r[(x - mx) as usize] * alpha,
                    _ => 0.0,
                };
                if bounded && cov <= 0.0 {
                    continue;
                }
                let src = if cov > 0.0 {
                    let c = solid.unwrap_or_else(|| row[(x - sx0) as usize]);
                    [c[0] * cov, c[1] * cov, c[2] * cov, c[3] * cov]
                } else {
                    [0.0; 4]
                };
                let px = &mut line[x as usize];
                if op == Composite::SourceOver && k >= 1.0 && src[3] >= 1.0 {
                    *px = pack(src);
                    continue;
                }
                let d = unpack(*px);
                let r = composite(op, src, d);
                *px = if k >= 1.0 {
                    pack(r)
                } else {
                    pack([0, 1, 2, 3].map(|i| d[i] + (r[i] - d[i]) * k))
                };
            }
        }
    }
}

/// Leva uma máscara (px dos glifos) ao dispositivo por `to_dev`, com
/// amostragem bilinear, dentro de `bounds`.
fn resample(m: &Mask, to_dev: &Affine, bounds: IRect) -> Option<Mask> {
    let inv = to_dev.invert()?;
    let (x0, y0) = (m.x0 as f32, m.y0 as f32);
    let (x1, y1) = (x0 + m.w as f32, y0 + m.h as f32);
    let pts = [
        to_dev.apply(x0, y0),
        to_dev.apply(x1, y0),
        to_dev.apply(x0, y1),
        to_dev.apply(x1, y1),
    ];
    let (mut a, mut b, mut c, mut d) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (x, y) in pts {
        a = a.min(x);
        b = b.min(y);
        c = c.max(x);
        d = d.max(y);
    }
    if !finite(&[a, b, c, d]) {
        return None;
    }
    let r = IRect::new(
        a.floor() as i32 - 1,
        b.floor() as i32 - 1,
        c.ceil() as i32 + 1,
        d.ceil() as i32 + 1,
    )
    .intersect(&bounds);
    if r.is_empty() {
        return None;
    }
    let mut out = Mask::new(r);
    for y in r.y0..r.y1 {
        for x in r.x0..r.x1 {
            let (u, v) = inv.apply(x as f32 + 0.5, y as f32 + 0.5);
            let (fu, fv) = (u - 0.5, v - 0.5);
            let (iu, iv) = (fu.floor(), fv.floor());
            let (au, av) = (fu - iu, fv - iv);
            let (iu, iv) = (iu as i32, iv as i32);
            let top = m.at(iu, iv) * (1.0 - au) + m.at(iu + 1, iv) * au;
            let bot = m.at(iu, iv + 1) * (1.0 - au) + m.at(iu + 1, iv + 1) * au;
            out.a[(y - r.y0) as usize * out.w + (x - r.x0) as usize] = top * (1.0 - av) + bot * av;
        }
    }
    Some(out)
}
