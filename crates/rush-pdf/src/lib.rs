//! Escritor de PDF do Rush (sem bibliotecas de PDF de fora).
//!
//! Recebe páginas já paginadas pelo motor (faixas da display list de cada
//! página) e gera um PDF 1.7 **vetorial**:
//!
//! - texto como texto: cada glifo com o id real da fonte usada no desenho
//!   (porta [`rush_gfx::GlyphRuns`]), fontes TrueType incorporadas como
//!   subconjunto CID (`Type0`/`CIDFontType2`, `Identity-H`) e OpenType/CFF
//!   inteiras, com `/W` e `ToUnicode` (texto selecionável e pesquisável);
//!   negrito e itálico sintéticos viram contorno e inclinação;
//! - retângulos, cantos arredondados (elípticos), bordas (cores por lado),
//!   sombras sem desfoque, degradês lineares e radiais como `shading`
//!   (com `/SMask` quando o alfa varia), imagens (JPEG original em
//!   `/DCTDecode`, as demais em Flate com alfa em `/SMask`), opacidade e
//!   modos de mistura (`ExtGState`, grupos de transparência), recortes
//!   (`overflow`, `border-radius`, `clip-path`) e transformações;
//! - o que não tem equivalente vetorial (filtros, `backdrop-filter`,
//!   máscaras, sombras desfocadas, degradês cônicos, emoji coloridos) vira
//!   imagem rasterizada pelo `rush-paint` só daquela região;
//! - links como anotações clicáveis, sumário (esboço) a partir dos títulos
//!   e metadados (título, datas, produtor "Rush").
//!
//! Os fluxos são comprimidos com Flate. [`verify`] lê de volta a estrutura
//! (xref, objetos, fontes) e extrai o texto, para os testes.

mod font;
mod image;
mod obj;
pub mod verify;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use rush_gfx::line::{self, Line};
use rush_gfx::{
    Affine, Blend, ClipShape, Color, DisplayItem, Filter, FontSpec, GlyphRuns, GlyphSource,
    Gradient, GradientKind, Image, Layer, Radii, Rect, Shadow,
};

use font::{Embedded, FaceInfo};
use obj::{literal, num, text_string, Pdf};

pub use obj::{civil_from_days, pdf_date};

/// px CSS → pontos (1/72 pol.).
const PT: f32 = 0.75;
/// Resolução das partes rasterizadas (px de imagem por px CSS: 240 dpi).
const RASTER_SCALE: f32 = 2.5;
/// Teto de pixels de uma parte rasterizada.
const RASTER_MAX_PX: f32 = 12.0e6;
/// Constante das curvas de Bézier que aproximam um quarto de elipse.
const KAPPA: f32 = 0.552_284_8;

/// Um pedaço da página: itens desenhados em `origem + p · escala` (px CSS
/// da página), recortados em `clip`.
pub struct Band<'a> {
    pub items: &'a [DisplayItem],
    pub clip: Rect,
    pub origin: (f32, f32),
    pub scale: f32,
}

/// Área clicável (px CSS da página) com o endereço.
pub struct Link<'a> {
    pub rect: Rect,
    pub href: &'a str,
}

pub struct Page<'a> {
    /// Tamanho em px CSS.
    pub width: f32,
    pub height: f32,
    pub background: Option<Color>,
    pub bands: Vec<Band<'a>>,
    pub links: Vec<Link<'a>>,
}

/// Entrada do sumário: nível (1 = `h1`), título, página e altura (px CSS).
pub struct OutlineItem<'a> {
    pub level: u8,
    pub title: &'a str,
    pub page: usize,
    pub y: f32,
}

pub struct Document<'a> {
    pub title: &'a str,
    pub pages: Vec<Page<'a>>,
    pub outline: Vec<OutlineItem<'a>>,
    /// Data de criação (segundos Unix, UTC).
    pub created: Option<i64>,
}

/// O que o escritor pede ao embutidor.
pub struct Env<'a> {
    /// Glifos reais e programas das fontes.
    pub runs: &'a dyn GlyphRuns,
    /// Para rasterizar o que não tem equivalente vetorial.
    pub glyphs: &'a dyn GlyphSource,
    /// Bytes JPEG originais de uma imagem, se ela veio de um JPEG.
    pub jpeg: &'a JpegSource<'a>,
}

/// Bytes JPEG originais de uma imagem decodificada (`None`: não veio de um).
pub type JpegSource<'a> = dyn Fn(&Arc<Image>) -> Option<Arc<[u8]>> + 'a;

/// Recursos compartilhados por todas as páginas e formulários.
#[derive(Default)]
struct Res {
    fonts: HashMap<u32, Option<usize>>,
    font_list: Vec<Embedded>,
    images: HashMap<usize, String>,
    gs: HashMap<(u16, u8, u32), String>,
    /// (nome, id) por categoria do dicionário de recursos.
    xobjects: Vec<(String, u32)>,
    ext: Vec<(String, u32)>,
    shadings: Vec<(String, u32)>,
    next: u32,
}

impl Res {
    fn fresh(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}{}", self.next)
    }
}

/// Estado do desenho de um fluxo de conteúdo.
struct Ctx<'a, 'e> {
    pdf: &'a mut Pdf,
    res: &'a mut Res,
    env: &'a Env<'e>,
    res_id: u32,
    out: String,
    /// Área visível no espaço corrente (para limitar rasterizações).
    view: Rect,
    /// Faixas já desenhadas da página (o fundo de um `backdrop-filter`
    /// numa faixa de `position: fixed` está nelas).
    under: &'a [Band<'a>],
    /// Origem e escala da faixa corrente.
    band: ((f32, f32), f32),
    /// Transformações abertas (com elas, o mapeamento para a página não é
    /// mais só escala e translação).
    transforms: u32,
}

fn blend_name(b: Blend) -> &'static str {
    match b {
        Blend::Normal => "Normal",
        Blend::Multiply => "Multiply",
        Blend::Screen => "Screen",
        Blend::Overlay => "Overlay",
        Blend::Darken => "Darken",
        Blend::Lighten => "Lighten",
        Blend::ColorDodge => "ColorDodge",
        Blend::ColorBurn => "ColorBurn",
        Blend::HardLight => "HardLight",
        Blend::SoftLight => "SoftLight",
        Blend::Difference => "Difference",
        Blend::Exclusion => "Exclusion",
        Blend::Hue => "Hue",
        Blend::Saturation => "Saturation",
        Blend::Color => "Color",
        Blend::Luminosity => "Luminosity",
    }
}

fn blend_code(b: Blend) -> u8 {
    b as u8
}

fn rgb(c: Color) -> String {
    format!(
        "{} {} {}",
        num(c.r as f32 / 255.0),
        num(c.g as f32 / 255.0),
        num(c.b as f32 / 255.0)
    )
}

/// Índice do `PopLayer` que fecha o grupo aberto antes de `start`.
fn matching_pop(items: &[DisplayItem], start: usize) -> usize {
    let mut depth = 1;
    for (k, it) in items.iter().enumerate().skip(start) {
        match it {
            DisplayItem::PushLayer(_) => depth += 1,
            DisplayItem::PopLayer => {
                depth -= 1;
                if depth == 0 {
                    return k;
                }
            }
            _ => {}
        }
    }
    items.len()
}

impl<'a, 'e> Ctx<'a, 'e> {
    fn op(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn rect_path(&mut self, r: Rect) {
        let _ = writeln!(
            self.out,
            "{} {} {} {} re",
            num(r.x),
            num(r.y),
            num(r.w),
            num(r.h)
        );
    }

    /// Caminho de um retângulo de cantos arredondados (elípticos).
    fn rrect_path(&mut self, r: Rect, radii: &Radii) {
        if radii.is_zero() {
            self.rect_path(r);
            return;
        }
        let rd = radii.fit(r.w, r.h);
        let (x, y, w, h) = (r.x, r.y, r.w, r.h);
        let [rx0, rx1, rx2, rx3] = rd.x;
        let [ry0, ry1, ry2, ry3] = rd.y;
        let k = KAPPA;
        let p = |v: f32| num(v);
        let o = &mut self.out;
        let _ = writeln!(o, "{} {} m", p(x + rx0), p(y));
        let _ = writeln!(o, "{} {} l", p(x + w - rx1), p(y));
        let _ = writeln!(
            o,
            "{} {} {} {} {} {} c",
            p(x + w - rx1 + k * rx1),
            p(y),
            p(x + w),
            p(y + ry1 - k * ry1),
            p(x + w),
            p(y + ry1)
        );
        let _ = writeln!(o, "{} {} l", p(x + w), p(y + h - ry2));
        let _ = writeln!(
            o,
            "{} {} {} {} {} {} c",
            p(x + w),
            p(y + h - ry2 + k * ry2),
            p(x + w - rx2 + k * rx2),
            p(y + h),
            p(x + w - rx2),
            p(y + h)
        );
        let _ = writeln!(o, "{} {} l", p(x + rx3), p(y + h));
        let _ = writeln!(
            o,
            "{} {} {} {} {} {} c",
            p(x + rx3 - k * rx3),
            p(y + h),
            p(x),
            p(y + h - ry3 + k * ry3),
            p(x),
            p(y + h - ry3)
        );
        let _ = writeln!(o, "{} {} l", p(x), p(y + ry0));
        let _ = writeln!(
            o,
            "{} {} {} {} {} {} c",
            p(x),
            p(y + ry0 - k * ry0),
            p(x + rx0 - k * rx0),
            p(y),
            p(x + rx0),
            p(y)
        );
        self.op("h");
    }

    fn ellipse_path(&mut self, cx: f32, cy: f32, rx: f32, ry: f32) {
        self.rrect_path(
            Rect::new(cx - rx, cy - ry, 2.0 * rx, 2.0 * ry),
            &Radii {
                x: [rx; 4],
                y: [ry; 4],
            },
        );
    }

    fn polygon_path(&mut self, pts: &[(f32, f32)]) {
        for (i, (x, y)) in pts.iter().enumerate() {
            let _ = writeln!(
                self.out,
                "{} {} {}",
                num(*x),
                num(*y),
                if i == 0 { "m" } else { "l" }
            );
        }
        if !pts.is_empty() {
            self.op("h");
        }
    }

    fn clip_shape(&mut self, c: &ClipShape) {
        match c {
            ClipShape::Inset(r, radii) => self.rrect_path(*r, radii),
            ClipShape::Circle { cx, cy, r } => self.ellipse_path(*cx, *cy, *r, *r),
            ClipShape::Ellipse { cx, cy, rx, ry } => self.ellipse_path(*cx, *cy, *rx, *ry),
            ClipShape::Path { polys, .. } => polys.iter().for_each(|p| self.polygon_path(p)),
        }
        // A regra que diz o que é dentro.
        let evenodd = matches!(c, ClipShape::Path { evenodd: true, .. });
        self.op(if evenodd { "W* n" } else { "W n" });
    }

    /// `ExtGState` com alfa `a`, mistura `bm` e máscara suave `smask`.
    fn gstate(&mut self, a: f32, bm: Blend, smask: u32) -> String {
        let ka = (a.clamp(0.0, 1.0) * 1000.0).round() as u16;
        let key = (ka, blend_code(bm), smask);
        if let Some(n) = self.res.gs.get(&key) {
            return n.clone();
        }
        let id = self.pdf.alloc();
        let mut d = format!(
            "<< /Type /ExtGState /ca {} /CA {}",
            num(ka as f32 / 1000.0),
            num(ka as f32 / 1000.0)
        );
        if bm != Blend::Normal {
            let _ = write!(d, " /BM /{}", blend_name(bm));
        }
        if smask != 0 {
            let _ = write!(d, " /SMask << /Type /Mask /S /Luminosity /G {smask} 0 R >>");
        }
        d.push_str(" >>");
        self.pdf.obj(id, &d);
        let n = self.res.fresh("G");
        self.res.ext.push((n.clone(), id));
        self.res.gs.insert(key, n.clone());
        n
    }

    fn set_alpha(&mut self, a: f32) {
        if a < 0.999 {
            let g = self.gstate(a, Blend::Normal, 0);
            let _ = writeln!(self.out, "/{g} gs");
        }
    }

    fn fill(&mut self, c: Color) {
        let _ = writeln!(self.out, "{} rg", rgb(c));
    }

    /// Preenche o caminho atual com a cor (alfa num `ExtGState`), entre `q`/`Q`.
    fn paint_path(&mut self, c: Color, even_odd: bool, path: impl FnOnce(&mut Self)) {
        if c.a == 0 {
            return;
        }
        self.op("q");
        self.set_alpha(c.a as f32 / 255.0);
        self.fill(c);
        path(self);
        self.op(if even_odd { "f*" } else { "f" });
        self.op("Q");
    }

    // ------------------------------------------------------------ desenho

    fn items(&mut self, items: &[DisplayItem], prefix_root: Option<&[DisplayItem]>) {
        let mut clip_open: Option<Rect> = None;
        let mut i = 0;
        while i < items.len() {
            let item = &items[i];
            match item {
                DisplayItem::PushLayer(l) => {
                    let end = matching_pop(items, i + 1);
                    let inner = &items[(i + 1).min(end)..end];
                    // A camada compõe sob o recorte de quem a contém, não
                    // sob o `Clip` corrente da lista (como o `rush-paint`).
                    if clip_open.is_some() {
                        self.op("Q");
                    }
                    let whole = &items[i..(end + 1).min(items.len())];
                    let prefix = prefix_root.map(|root| {
                        let base = root.len() - items.len();
                        &root[..(base + end + 1).min(root.len())]
                    });
                    self.layer(l, inner, whole, prefix);
                    if let Some(r) = clip_open {
                        self.op("q");
                        self.rect_path(r);
                        self.op("W n");
                    }
                    i = end + 1;
                    continue;
                }
                DisplayItem::PopLayer => {}
                DisplayItem::Clip(r) => {
                    if clip_open.take().is_some() {
                        self.op("Q");
                    }
                    if let Some(r) = r {
                        self.op("q");
                        self.rect_path(*r);
                        self.op("W n");
                        clip_open = Some(*r);
                    }
                }
                other => self.item(other),
            }
            i += 1;
        }
        if clip_open.is_some() {
            self.op("Q");
        }
    }

    fn item(&mut self, item: &DisplayItem) {
        let b = item.bounds();
        let outside = b.right() < self.view.x - 2.0
            || b.x > self.view.right() + 2.0
            || b.bottom() < self.view.y - 2.0
            || b.y > self.view.bottom() + 2.0;
        if outside && !matches!(item, DisplayItem::Text { .. }) {
            return;
        }
        match item {
            DisplayItem::Rect { rect, color } => {
                let r = *rect;
                self.paint_path(*color, false, |c| c.rect_path(r));
            }
            DisplayItem::RoundRect { rect, radii, color } => {
                let (r, rd) = (*rect, *radii);
                self.paint_path(*color, false, |c| c.rrect_path(r, &rd));
            }
            DisplayItem::Border {
                rect,
                widths,
                colors,
                radii,
                lines,
            } => {
                let (a, b) = line::rings(*rect, radii, *widths, *colors, *lines);
                for k in std::iter::once(a).chain(b) {
                    self.border(k.rect, k.widths, k.colors, &k.radii);
                }
                for i in 0..4 {
                    if lines[i].broken() && widths[i] > 0.0 && colors[i].a > 0 {
                        self.dashes(*rect, radii, *widths, i, colors[i], lines[i]);
                    }
                }
            }
            DisplayItem::RoundBorder {
                rect,
                radii,
                width,
                color,
            } => self.border(*rect, [*width; 4], [*color; 4], radii),
            DisplayItem::Text {
                x,
                baseline,
                text,
                font,
                color,
            } => self.text(*x, *baseline, text, font, *color, item),
            DisplayItem::Gradient {
                rect,
                clip,
                radii,
                gradient,
                alpha,
            } => self.gradient(*rect, *clip, radii, gradient, *alpha, item),
            DisplayItem::Image {
                rect,
                clip,
                radii,
                image,
                alpha,
            } => self.image(*rect, *clip, radii, image, *alpha),
            DisplayItem::BoxShadow {
                rect,
                radii,
                shadow,
            } => self.box_shadow(*rect, radii, shadow, item),
            // Quadro de outro processo: a página não tem os pixels dele.
            DisplayItem::Frame { .. } => {}
            DisplayItem::Clip(_) | DisplayItem::PushLayer(_) | DisplayItem::PopLayer => {}
            DisplayItem::Tiles(t) => self.tiles(t),
        }
    }

    /// Fundo em ladrilhos: um por um, até um teto (o arquivo cresce com cada).
    fn tiles(&mut self, t: &rush_gfx::Tiles) {
        let (nx, ny) = (t.count.0 as i32, t.count.1 as i32);
        let cells = (0..ny).flat_map(|j| (0..nx).map(move |i| (i, j)));
        for (i, j) in cells.take(16384) {
            self.item(&t.tile(i, j));
        }
    }

    /// Lado tracejado ou pontilhado: o meio da borda riscado com o padrão de
    /// traços do PDF, recortado à cunha do lado se há cantos.
    fn dashes(&mut self, r: Rect, radii: &Radii, w: [f32; 4], side: usize, c: Color, kind: Line) {
        let half = w.map(|v| v / 2.0);
        let mid = Rect::new(
            r.x + half[3],
            r.y + half[0],
            (r.w - half[1] - half[3]).max(0.0),
            (r.h - half[0] - half[2]).max(0.0),
        );
        let round = !radii.is_zero();
        let k = radii.fit(r.w, r.h).shrink(half);
        let len = if round {
            let bend: f32 = (0..4)
                .map(|i| {
                    let (x, y) = (k.x[i], k.y[i]);
                    std::f32::consts::FRAC_PI_2 * ((x * x + y * y) / 2.0).sqrt() - x - y
                })
                .sum();
            2.0 * (mid.w + mid.h) + bend
        } else if side % 2 == 0 {
            r.w
        } else {
            r.h
        };
        let t = w[side];
        let (on, step) = line::dash(len, t, kind, round);
        self.op("q");
        self.set_alpha(c.a as f32 / 255.0);
        let _ = writeln!(self.out, "{} RG {} w", rgb(c), num(t));
        if kind == Line::Dotted && t > 3.0 {
            // Ponta redonda num traço sem comprimento: um ponto.
            let shift = if round { 0.0 } else { -t / 2.0 };
            let _ = writeln!(self.out, "1 J [0 {}] {} d", num(step), num(step + shift));
        } else {
            let _ = writeln!(self.out, "[{} {}] 0 d", num(on), num(step - on));
        }
        if round {
            let (x1, y1) = (r.right(), r.bottom());
            let deep = r.w.min(r.h) / 2.0;
            let (ix, iy) = (r.x + deep, r.y + deep);
            let (jx, jy) = (x1 - deep, y1 - deep);
            let wedge = match side {
                0 => [(r.x, r.y), (x1, r.y), (jx, iy), (ix, iy)],
                1 => [(x1, r.y), (x1, y1), (jx, jy), (jx, iy)],
                2 => [(x1, y1), (r.x, y1), (ix, jy), (jx, jy)],
                _ => [(r.x, y1), (r.x, r.y), (ix, iy), (ix, jy)],
            };
            self.polygon_path(&wedge);
            self.op("W n");
            self.rrect_path(mid, &k);
        } else {
            let (a, b) = match side {
                0 => ((r.x, mid.y), (r.right(), mid.y)),
                1 => ((mid.right(), r.y), (mid.right(), r.bottom())),
                2 => ((r.x, mid.bottom()), (r.right(), mid.bottom())),
                _ => ((mid.x, r.y), (mid.x, r.bottom())),
            };
            let _ = writeln!(self.out, "{} {} m", num(a.0), num(a.1));
            let _ = writeln!(self.out, "{} {} l", num(b.0), num(b.1));
        }
        self.op("S");
        self.op("Q");
    }

    fn border(&mut self, r: Rect, w: [f32; 4], colors: [Color; 4], radii: &Radii) {
        let [t, rt, bt, l] = w;
        if w.iter().all(|&v| v <= 0.0) || colors.iter().all(|c| c.a == 0) {
            return;
        }
        let inner = Rect::new(
            r.x + l,
            r.y + t,
            (r.w - l - rt).max(0.0),
            (r.h - t - bt).max(0.0),
        );
        let outer_r = radii.fit(r.w, r.h);
        let inner_r = outer_r.shrink(w);
        let uniform = colors.iter().all(|&c| c == colors[0]);
        let ring = |c: &mut Self| {
            c.rrect_path(r, &outer_r);
            if inner.w > 0.0 && inner.h > 0.0 {
                c.rrect_path(inner, &inner_r);
            }
        };
        if uniform {
            self.paint_path(colors[0], true, ring);
            return;
        }
        // Cores diferentes: cada lado recortado pela sua cunha (diagonais
        // dos cantos até o meio da caixa).
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let wedge = |side: usize| -> Vec<(f32, f32)> {
            let (x0, y0, x1, y1) = (r.x, r.y, r.right(), r.bottom());
            let k = |dw: f32, dh: f32| -> f32 {
                // Até onde a diagonal do canto pode ir sem cruzar o meio.
                let a = if dw > 0.0 { r.w / 2.0 / dw } else { f32::MAX };
                let b = if dh > 0.0 { r.h / 2.0 / dh } else { f32::MAX };
                a.min(b).min(1e4)
            };
            let tl = k(l, t);
            let tr = k(rt, t);
            let br = k(rt, bt);
            let bl = k(l, bt);
            let p_tl = (x0 + l * tl, y0 + t * tl);
            let p_tr = (x1 - rt * tr, y0 + t * tr);
            let p_br = (x1 - rt * br, y1 - bt * br);
            let p_bl = (x0 + l * bl, y1 - bt * bl);
            let _ = (cx, cy);
            match side {
                0 => vec![(x0, y0), (x1, y0), p_tr, p_tl],
                1 => vec![(x1, y0), (x1, y1), p_br, p_tr],
                2 => vec![(x1, y1), (x0, y1), p_bl, p_br],
                _ => vec![(x0, y1), (x0, y0), p_tl, p_bl],
            }
        };
        let plain = radii.is_zero();
        for side in 0..4 {
            let c = colors[side];
            if c.a == 0 || w[side] <= 0.0 {
                continue;
            }
            let pts = wedge(side);
            if plain {
                // Sem cantos: o trapézio já é o lado.
                let inner_pts = match side {
                    0 => [
                        (r.x, r.y),
                        (r.right(), r.y),
                        (inner.right(), inner.y),
                        (inner.x, inner.y),
                    ],
                    1 => [
                        (r.right(), r.y),
                        (r.right(), r.bottom()),
                        (inner.right(), inner.bottom()),
                        (inner.right(), inner.y),
                    ],
                    2 => [
                        (r.right(), r.bottom()),
                        (r.x, r.bottom()),
                        (inner.x, inner.bottom()),
                        (inner.right(), inner.bottom()),
                    ],
                    _ => [
                        (r.x, r.bottom()),
                        (r.x, r.y),
                        (inner.x, inner.y),
                        (inner.x, inner.bottom()),
                    ],
                };
                self.paint_path(c, false, |p| p.polygon_path(&inner_pts));
            } else {
                self.op("q");
                self.polygon_path(&pts);
                self.op("W n");
                self.paint_path(c, true, ring);
                self.op("Q");
            }
        }
    }

    fn box_shadow(&mut self, rect: Rect, radii: &Radii, sh: &Shadow, item: &DisplayItem) {
        if sh.color.a == 0 {
            return;
        }
        if sh.blur > 0.5 {
            let b = item.bounds();
            self.raster(std::slice::from_ref(item), b);
            return;
        }
        let rd = radii.fit(rect.w, rect.h);
        if !sh.inset {
            let shape = rect.outset(sh.spread).translate(sh.x, sh.y);
            let srad = rd.grow(sh.spread);
            let big = shape.union(&rect).outset(4.0);
            self.op("q");
            self.rect_path(big);
            self.rrect_path(rect, &rd);
            self.op("W* n");
            self.paint_path(sh.color, false, |c| c.rrect_path(shape, &srad));
            self.op("Q");
        } else {
            let hole = rect.inset(sh.spread).translate(sh.x, sh.y);
            let hrad = rd.grow(-sh.spread);
            let big = rect.outset(sh.x.abs() + sh.y.abs() + sh.spread.abs() + 4.0);
            self.op("q");
            self.rrect_path(rect, &rd);
            self.op("W n");
            self.paint_path(sh.color, true, |c| {
                c.rect_path(big);
                if hole.w > 0.0 && hole.h > 0.0 {
                    c.rrect_path(hole, &hrad);
                }
            });
            self.op("Q");
        }
    }

    // ----------------------------------------------------------- imagens

    fn image(&mut self, rect: Rect, clip: Rect, radii: &Radii, img: &Arc<Image>, alpha: f32) {
        if alpha <= 0.0 || img.width == 0 || img.height == 0 || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let key = Arc::as_ptr(img) as usize;
        let name = match self.res.images.get(&key) {
            Some(n) => n.clone(),
            None => {
                let jpeg = (self.env.jpeg)(img);
                let up = rect.w > img.width as f32 * 1.2;
                let id = image::write_image(self.pdf, img, jpeg.as_deref(), up);
                let n = self.res.fresh("Im");
                self.res.xobjects.push((n.clone(), id));
                self.res.images.insert(key, n.clone());
                n
            }
        };
        self.op("q");
        self.rrect_path(clip, &radii.fit(clip.w, clip.h));
        self.op("W n");
        self.set_alpha(alpha);
        let _ = writeln!(
            self.out,
            "{} 0 0 {} {} {} cm /{name} Do",
            num(rect.w),
            num(-rect.h),
            num(rect.x),
            num(rect.y + rect.h)
        );
        self.op("Q");
    }

    /// Rasteriza `items` na área `region` (espaço corrente) e desenha a
    /// imagem no lugar.
    fn raster(&mut self, items: &[DisplayItem], region: Rect) {
        self.raster_over(items, region, None);
    }

    /// [`Ctx::raster`]; com `backdrop` (a área que o filtro lê), as faixas
    /// anteriores da página são pintadas antes, só nela.
    fn raster_over(&mut self, items: &[DisplayItem], region: Rect, backdrop: Option<Rect>) {
        let region = region.intersect(&self.view.outset(2.0));
        if region.w < 0.5 || region.h < 0.5 {
            return;
        }
        let mut s = RASTER_SCALE;
        if region.w * region.h * s * s > RASTER_MAX_PX {
            s = (RASTER_MAX_PX / (region.w * region.h)).sqrt().max(0.25);
        }
        let w = (region.w * s).ceil().max(1.0) as u32;
        let h = (region.h * s).ceil().max(1.0) as u32;
        let mut px = vec![0u32; w as usize * h as usize];
        {
            let mut c = rush_paint::Canvas::new_transparent(&mut px, w, h);
            if let (Some(area), 0) = (backdrop, self.transforms) {
                let ((bx, by), bs) = self.band;
                let area = Rect::new(
                    (area.x - region.x) * s,
                    (area.y - region.y) * s,
                    area.w * s,
                    area.h * s,
                );
                for u in self.under {
                    let k = s / bs;
                    let ox = (u.origin.0 - bx) * k - region.x * s;
                    let oy = (u.origin.1 - by) * k - region.y * s;
                    let clip = Rect::new(
                        (u.clip.x - bx) * k - region.x * s,
                        (u.clip.y - by) * k - region.y * s,
                        u.clip.w * k,
                        u.clip.h * k,
                    );
                    c.set_clip(clip.intersect(&area));
                    c.draw_list(u.items, ox, oy, u.scale * k, self.env.glyphs);
                }
                c.reset_clip();
            }
            c.draw_list(items, -region.x * s, -region.y * s, s, self.env.glyphs);
        }
        if px.iter().all(|&p| p == 0) {
            return;
        }
        let img = Image {
            width: w,
            height: h,
            px,
        };
        let id = image::write_image(self.pdf, &img, None, false);
        let n = self.res.fresh("Im");
        self.res.xobjects.push((n.clone(), id));
        let (dw, dh) = (w as f32 / s, h as f32 / s);
        let _ = writeln!(
            self.out,
            "q {} 0 0 {} {} {} cm /{n} Do Q",
            num(dw),
            num(-dh),
            num(region.x),
            num(region.y + dh)
        );
    }

    // ----------------------------------------------------------- degradês

    /// Função de cor (ou de alfa, em cinza) das paradas do degradê.
    fn gradient_fn(&mut self, stops: &[(Color, f32)], alpha: bool) -> u32 {
        // Paradas transparentes pegam a cor da vizinha (o PDF interpola cor
        // e alfa separados; o CSS, pré-multiplicado).
        let mut st: Vec<(Color, f32)> = stops.to_vec();
        for i in 0..st.len() {
            if st[i].0.a == 0 {
                let near = (1..st.len())
                    .flat_map(|d| [i.checked_sub(d), Some(i + d)])
                    .flatten()
                    .filter_map(|j| st.get(j))
                    .find(|s| s.0.a > 0)
                    .map(|s| s.0);
                if let Some(n) = near {
                    st[i].0 = Color { a: 0, ..n };
                }
            }
        }
        let val = |c: Color| -> String {
            if alpha {
                num(c.a as f32 / 255.0)
            } else {
                rgb(c)
            }
        };
        let mut pos: Vec<(Color, f32)> = Vec::with_capacity(st.len() + 2);
        let mut last = 0.0f32;
        for (c, p) in st {
            let p = p.clamp(last, 1.0);
            pos.push((c, p));
            last = p;
        }
        if pos.is_empty() {
            pos.push((Color::TRANSPARENT, 0.0));
        }
        if pos[0].1 > 0.0 {
            pos.insert(0, (pos[0].0, 0.0));
        }
        if pos[pos.len() - 1].1 < 1.0 {
            pos.push((pos[pos.len() - 1].0, 1.0));
        }
        // Segmentos de largura positiva (paradas repetidas = troca seca).
        let mut segs: Vec<(Color, Color, f32, f32)> = Vec::new();
        for w in pos.windows(2) {
            if w[1].1 > w[0].1 + 1e-6 {
                segs.push((w[0].0, w[1].0, w[0].1, w[1].1));
            }
        }
        if segs.is_empty() {
            let c = pos[pos.len() - 1].0;
            segs.push((c, c, 0.0, 1.0));
        }
        let mut ids = Vec::with_capacity(segs.len());
        for (c0, c1, _, _) in &segs {
            let id = self.pdf.alloc();
            self.pdf.obj(
                id,
                &format!(
                    "<< /FunctionType 2 /Domain [0 1] /C0 [{}] /C1 [{}] /N 1 >>",
                    val(*c0),
                    val(*c1)
                ),
            );
            ids.push(id);
        }
        if ids.len() == 1 {
            return ids[0];
        }
        let id = self.pdf.alloc();
        let funcs: Vec<String> = ids.iter().map(|i| format!("{i} 0 R")).collect();
        let bounds: Vec<String> = segs[1..].iter().map(|s| num(s.2)).collect();
        let encode: Vec<&str> = segs.iter().map(|_| "0 1").collect();
        self.pdf.obj(
            id,
            &format!(
                "<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{}] /Encode [{}] >>",
                funcs.join(" "),
                bounds.join(" "),
                encode.join(" ")
            ),
        );
        id
    }

    fn shading(&mut self, kind: u8, coords: &str, f: u32, gray: bool) -> String {
        let id = self.pdf.alloc();
        let cs = if gray { "/DeviceGray" } else { "/DeviceRGB" };
        self.pdf.obj(
            id,
            &format!(
                "<< /ShadingType {kind} /ColorSpace {cs} /Coords [{coords}] /Function {f} 0 R /Extend [true true] >>"
            ),
        );
        let n = self.res.fresh("Sh");
        self.res.shadings.push((n.clone(), id));
        n
    }

    fn gradient(
        &mut self,
        rect: Rect,
        clip: Rect,
        radii: &Radii,
        g: &Arc<Gradient>,
        alpha: f32,
        item: &DisplayItem,
    ) {
        if g.stops.is_empty() || alpha <= 0.0 {
            return;
        }
        let (kind, coords, cm) = match g.kind {
            // O PDF não tem degradê que se repete.
            _ if g.repeating => {
                let b = rect.intersect(&clip);
                self.raster(std::slice::from_ref(item), b);
                return;
            }
            GradientKind::Linear { angle } => {
                let a = angle.to_radians();
                let (dx, dy) = (a.sin(), -a.cos());
                let len = ((rect.w * dx).abs() + (rect.h * dy).abs()).max(1e-3);
                let (mx, my) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
                let c = format!(
                    "{} {} {} {}",
                    num(mx - dx * len / 2.0),
                    num(my - dy * len / 2.0),
                    num(mx + dx * len / 2.0),
                    num(my + dy * len / 2.0)
                );
                (2u8, c, None)
            }
            GradientKind::Radial { cx, cy, rx, ry } => {
                if rx <= 1e-3 || ry <= 1e-3 {
                    return;
                }
                let cm = format!(
                    "{} 0 0 {} {} {} cm",
                    num(rx),
                    num(ry),
                    num(rect.x + cx),
                    num(rect.y + cy)
                );
                (3u8, "0 0 0 0 0 1".to_string(), Some(cm))
            }
            GradientKind::Conic { .. } => {
                let b = rect.intersect(&clip);
                self.raster(std::slice::from_ref(item), b);
                return;
            }
        };
        let a0 = g.stops[0].0.a;
        let varying = g.stops.iter().any(|s| s.0.a != a0);
        let f = self.gradient_fn(&g.stops, false);
        let sh = self.shading(kind, &coords, f, false);
        let clip_r = radii.fit(clip.w, clip.h);
        self.op("q");
        self.rrect_path(clip, &clip_r);
        self.op("W n");
        if varying {
            // Alfa variável: máscara suave com o mesmo degradê em cinza.
            let fa = self.gradient_fn(&g.stops, true);
            let sha = self.shading(kind, &coords, fa, true);
            let form = self.pdf.alloc();
            let mut body = String::new();
            if let Some(cm) = &cm {
                body.push_str(cm);
                body.push('\n');
            }
            let _ = writeln!(body, "/{sha} sh");
            let b = clip.intersect(&self.view.outset(2.0));
            self.pdf.stream(
                form,
                &format!(
                    "/Type /XObject /Subtype /Form /BBox [{} {} {} {}] /Group << /S /Transparency /CS /DeviceGray >> /Resources {} 0 R",
                    num(b.x),
                    num(b.y),
                    num(b.right()),
                    num(b.bottom()),
                    self.res_id
                ),
                body.as_bytes(),
                true,
            );
            let gs = self.gstate(alpha, Blend::Normal, form);
            let _ = writeln!(self.out, "/{gs} gs");
        } else {
            self.set_alpha(alpha * a0 as f32 / 255.0);
        }
        if let Some(cm) = cm {
            self.op(&cm);
        }
        let _ = writeln!(self.out, "/{sh} sh");
        self.op("Q");
    }

    // ------------------------------------------------------------- texto

    /// Fonte incorporável da face (lida na primeira vez).
    fn font(&mut self, face: u32) -> Option<usize> {
        if let Some(f) = self.res.fonts.get(&face) {
            return *f;
        }
        let got = self
            .env
            .runs
            .face_program(face)
            .and_then(|p| FaceInfo::parse(p.sfnt))
            .filter(FaceInfo::embeddable)
            .map(|info| {
                let id = self.pdf.alloc();
                let res = self.res.fresh("F");
                self.res.font_list.push(Embedded {
                    res,
                    id,
                    info,
                    used: Default::default(),
                });
                self.res.font_list.len() - 1
            });
        self.res.fonts.insert(face, got);
        got
    }

    fn text(
        &mut self,
        x: f32,
        baseline: f32,
        text: &str,
        font: &FontSpec,
        color: Color,
        item: &DisplayItem,
    ) {
        if color.a == 0 || text.trim().is_empty() && !text.contains('\u{a0}') {
            return;
        }
        let glyphs = self.env.runs.glyph_run(text, font);
        if glyphs.is_empty() {
            return;
        }
        let mut faces = Vec::with_capacity(glyphs.len());
        for g in &glyphs {
            match self.font(g.face) {
                Some(f) => faces.push(f),
                None => {
                    // Fonte que não dá para incorporar: o trecho vira imagem.
                    let b = item.bounds();
                    self.raster(std::slice::from_ref(item), b);
                    return;
                }
            }
        }
        let chars: Vec<char> = text.chars().collect();
        let mut colored: Vec<DisplayItem> = Vec::new();
        self.op("q");
        self.set_alpha(color.a as f32 / 255.0);
        let _ = writeln!(self.out, "{} rg {} RG", rgb(color), rgb(color));
        self.op("BT");
        // (fonte, tamanho, sintéticos, modo, dy) do trecho aberto.
        let mut cur: Option<(usize, u32, u8, u8, u32)> = None;
        let mut tj = String::new();
        let mut pen = (0.0f32, 0.0f32);
        for (g, &fi) in glyphs.iter().zip(&faces) {
            let s: String = chars
                .get(g.chars.0 as usize..(g.chars.1 as usize).min(chars.len()))
                .map(|c| c.iter().collect())
                .unwrap_or_default();
            let mode = if g.color {
                3u8
            } else if g.synth & 1 != 0 {
                2
            } else {
                0
            };
            if g.color && !s.trim().is_empty() {
                colored.push(DisplayItem::Text {
                    x: x + g.x,
                    baseline,
                    text: s.clone().into(),
                    font: *font,
                    color,
                });
            }
            let key = (fi, g.size.to_bits(), g.synth, mode, g.y.to_bits());
            let emb = &mut self.res.font_list[fi];
            emb.note(g.gid, &s);
            let adv = emb.info.width1000(g.gid) / 1000.0 * g.size;
            if cur != Some(key) {
                if !tj.is_empty() {
                    let _ = writeln!(self.out, "[{tj}] TJ");
                    tj.clear();
                }
                let res = self.res.font_list[fi].res.clone();
                let _ = writeln!(self.out, "/{res} {} Tf", num(g.size));
                let _ = writeln!(self.out, "{mode} Tr");
                if mode == 2 {
                    let _ = writeln!(self.out, "{} w", num(g.size / 28.0));
                }
                let skew = if g.synth & 2 != 0 { 0.25 } else { 0.0 };
                let _ = writeln!(
                    self.out,
                    "1 0 {} -1 {} {} Tm",
                    num(skew),
                    num(x + g.x),
                    num(baseline + g.y)
                );
                cur = Some(key);
            } else {
                let want = g.x - pen.0;
                let adj = (pen.1 - want) / g.size * 1000.0;
                if adj.abs() > 0.05 {
                    tj.push_str(&num(adj));
                }
            }
            let _ = write!(tj, "<{:04X}>", g.gid);
            pen = (g.x, adv);
        }
        if !tj.is_empty() {
            let _ = writeln!(self.out, "[{tj}] TJ");
        }
        self.op("ET");
        self.op("Q");
        if !colored.is_empty() {
            for it in colored {
                let b = it.bounds();
                self.raster(std::slice::from_ref(&it), b);
            }
        }
    }

    // ------------------------------------------------------------ camadas

    fn layer(
        &mut self,
        l: &Layer,
        inner: &[DisplayItem],
        whole: &[DisplayItem],
        prefix: Option<&[DisplayItem]>,
    ) {
        if l.opacity <= 0.002 {
            return;
        }
        let vector = l.backdrop.is_empty()
            && l.mask.is_none()
            && l.filters.iter().all(|f| matches!(f, Filter::Opacity(_)));
        if !vector {
            let region = l.outer_bounds();
            match prefix {
                // `backdrop-filter`: o que está embaixo entra na imagem.
                Some(p) if !l.backdrop.is_empty() => {
                    let under = l
                        .transform
                        .map_or(l.backdrop_rect, |t| t.map_rect(&l.backdrop_rect));
                    self.raster_over(p, region, Some(under))
                }
                _ => self.raster(whole, region),
            }
            return;
        }
        let mut opacity = l.opacity;
        for f in &l.filters {
            if let Filter::Opacity(v) = f {
                opacity *= v.clamp(0.0, 1.0);
            }
        }
        let saved_view = self.view;
        self.op("q");
        if let Some(c) = l.clip {
            self.rect_path(c);
            self.op("W n");
            self.view = self.view.intersect(&c);
        }
        if let Some((r, radii)) = &l.round_clip {
            self.rrect_path(*r, radii);
            self.op("W n");
            self.view = self.view.intersect(r);
        }
        if let Some(t) = &l.transform {
            if (*t != Affine::IDENTITY) && t.det().abs() > 1e-9 {
                let _ = writeln!(
                    self.out,
                    "{} {} {} {} {} {} cm",
                    num(t.a),
                    num(t.b),
                    num(t.c),
                    num(t.d),
                    num(t.e),
                    num(t.f)
                );
                self.view = t.invert().map_or(self.view, |inv| inv.map_rect(&self.view));
                self.transforms += 1;
            } else if t.det().abs() <= 1e-9 {
                self.op("Q");
                self.view = saved_view;
                return;
            }
        }
        if let Some(cp) = &l.clip_path {
            self.clip_shape(cp);
        }
        // Como no `rush-paint`, o conteúdo fica dentro de `bounds` (o
        // buffer da camada).
        let b = l.bounds.outset(1.0);
        self.rect_path(b);
        self.op("W n");
        self.view = self.view.intersect(&b);
        if opacity < 0.999 || l.blend != Blend::Normal {
            // Grupo de transparência: o conteúdo é composto junto.
            let b = l.bounds.outset(2.0).intersect(&self.view.outset(2.0));
            let saved = std::mem::take(&mut self.out);
            self.items(inner, None);
            let body = std::mem::replace(&mut self.out, saved);
            if b.w > 0.0 && b.h > 0.0 && !body.is_empty() {
                let form = self.pdf.alloc();
                self.pdf.stream(
                    form,
                    &format!(
                        "/Type /XObject /Subtype /Form /BBox [{} {} {} {}] /Group << /S /Transparency /CS /DeviceRGB >> /Resources {} 0 R",
                        num(b.x),
                        num(b.y),
                        num(b.right()),
                        num(b.bottom()),
                        self.res_id
                    ),
                    body.as_bytes(),
                    true,
                );
                let n = self.res.fresh("Fm");
                self.res.xobjects.push((n.clone(), form));
                let gs = self.gstate(opacity, l.blend, 0);
                let _ = writeln!(self.out, "/{gs} gs /{n} Do");
            }
        } else {
            self.items(inner, None);
        }
        self.op("Q");
        self.view = saved_view;
        if l.transform.is_some_and(|t| t != Affine::IDENTITY) {
            self.transforms -= 1;
        }
    }
}

/// Monta o sumário: cada entrada vira filha da anterior de nível menor.
fn write_outline(pdf: &mut Pdf, doc: &Document, page_ids: &[u32], heights: &[f32]) -> Option<u32> {
    if doc.outline.is_empty() {
        return None;
    }
    let n = doc.outline.len();
    let ids: Vec<u32> = (0..n).map(|_| pdf.alloc()).collect();
    let root = pdf.alloc();
    // Pai de cada entrada (índice) ou a raiz.
    let mut parent: Vec<Option<usize>> = vec![None; n];
    let mut stack: Vec<usize> = Vec::new();
    for (i, e) in doc.outline.iter().enumerate() {
        while stack
            .last()
            .is_some_and(|&j| doc.outline[j].level >= e.level)
        {
            stack.pop();
        }
        parent[i] = stack.last().copied();
        stack.push(i);
    }
    let children =
        |p: Option<usize>| -> Vec<usize> { (0..n).filter(|&i| parent[i] == p).collect() };
    let count = |p: Option<usize>| -> usize {
        // Descendentes (todos abertos).
        let mut c = 0;
        let mut st = vec![p];
        while let Some(x) = st.pop() {
            for k in (0..n).filter(|&i| parent[i] == x) {
                c += 1;
                st.push(Some(k));
            }
        }
        c
    };
    for (i, e) in doc.outline.iter().enumerate() {
        let sibs = children(parent[i]);
        let pos = sibs.iter().position(|&s| s == i).unwrap_or(0);
        let mut d = format!(
            "<< /Title {} /Parent {} 0 R",
            text_string(e.title),
            parent[i].map_or(root, |p| ids[p])
        );
        if pos > 0 {
            let _ = write!(d, " /Prev {} 0 R", ids[sibs[pos - 1]]);
        }
        if pos + 1 < sibs.len() {
            let _ = write!(d, " /Next {} 0 R", ids[sibs[pos + 1]]);
        }
        let kids = children(Some(i));
        if let (Some(f), Some(l)) = (kids.first(), kids.last()) {
            let _ = write!(
                d,
                " /First {} 0 R /Last {} 0 R /Count {}",
                ids[*f],
                ids[*l],
                count(Some(i))
            );
        }
        if let Some(&pid) = page_ids.get(e.page) {
            let h = heights.get(e.page).copied().unwrap_or(0.0);
            let _ = write!(
                d,
                " /Dest [{pid} 0 R /XYZ 0 {} null]",
                num((h - e.y + 8.0).min(h) * PT)
            );
        }
        d.push_str(" >>");
        pdf.obj(ids[i], &d);
    }
    let top = children(None);
    pdf.obj(
        root,
        &format!(
            "<< /Type /Outlines /First {} 0 R /Last {} 0 R /Count {} >>",
            ids[top[0]],
            ids[top[top.len() - 1]],
            count(None)
        ),
    );
    Some(root)
}

/// Gera o PDF.
pub fn write(doc: &Document, env: &Env) -> Vec<u8> {
    let mut pdf = Pdf::new();
    let catalog = pdf.alloc();
    let pages_id = pdf.alloc();
    let res_id = pdf.alloc();
    let info = pdf.alloc();
    let mut res = Res::default();
    let page_ids: Vec<u32> = doc.pages.iter().map(|_| pdf.alloc()).collect();
    let heights: Vec<f32> = doc.pages.iter().map(|p| p.height).collect();

    for (pi, page) in doc.pages.iter().enumerate() {
        let (wpt, hpt) = (page.width * PT, page.height * PT);
        let mut ctx = Ctx {
            pdf: &mut pdf,
            res: &mut res,
            env,
            res_id,
            out: String::with_capacity(1 << 14),
            view: Rect::new(0.0, 0.0, page.width, page.height),
            under: &[],
            band: ((0.0, 0.0), 1.0),
            transforms: 0,
        };
        // px CSS com y para baixo → pontos com y para cima.
        let _ = writeln!(ctx.out, "{} 0 0 {} 0 {} cm", num(PT), num(-PT), num(hpt));
        if let Some(bg) = page.background {
            let r = Rect::new(0.0, 0.0, page.width, page.height);
            ctx.paint_path(bg, false, |c| c.rect_path(r));
        }
        for (bi, band) in page.bands.iter().enumerate() {
            if band.items.is_empty() || band.scale <= 0.0 {
                continue;
            }
            ctx.under = &page.bands[..bi];
            ctx.band = (band.origin, band.scale);
            ctx.op("q");
            ctx.rect_path(band.clip);
            ctx.op("W n");
            let s = band.scale;
            if s != 1.0 || band.origin != (0.0, 0.0) {
                let _ = writeln!(
                    ctx.out,
                    "{} 0 0 {} {} {} cm",
                    num(s),
                    num(s),
                    num(band.origin.0),
                    num(band.origin.1)
                );
            }
            ctx.view = Rect::new(
                (band.clip.x - band.origin.0) / s,
                (band.clip.y - band.origin.1) / s,
                band.clip.w / s,
                band.clip.h / s,
            );
            ctx.items(band.items, Some(band.items));
            ctx.op("Q");
        }
        let content = std::mem::take(&mut ctx.out);
        let cid = pdf.alloc();
        pdf.stream(cid, "", content.as_bytes(), true);
        let mut annots = Vec::new();
        for l in &page.links {
            let href = l.href.trim();
            let ok = ["http://", "https://", "mailto:", "tel:", "ftp://", "file:"]
                .iter()
                .any(|p| href.len() > p.len() && href[..p.len()].eq_ignore_ascii_case(p));
            if !ok || l.rect.w <= 0.0 || l.rect.h <= 0.0 {
                continue;
            }
            let id = pdf.alloc();
            let r = l.rect;
            pdf.obj(
                id,
                &format!(
                    "<< /Type /Annot /Subtype /Link /Rect [{} {} {} {}] /Border [0 0 0] /F 4 /A << /S /URI /URI {} >> >>",
                    num(r.x * PT),
                    num(hpt - r.bottom() * PT),
                    num(r.right() * PT),
                    num(hpt - r.y * PT),
                    literal(href)
                ),
            );
            annots.push(format!("{id} 0 R"));
        }
        let annots = if annots.is_empty() {
            String::new()
        } else {
            format!(" /Annots [{}]", annots.join(" "))
        };
        pdf.obj(
            page_ids[pi],
            &format!(
                "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 {} {}] /Resources {res_id} 0 R /Contents {cid} 0 R /Group << /S /Transparency /CS /DeviceRGB >>{annots} >>",
                num(wpt),
                num(hpt)
            ),
        );
    }

    // Fontes (agora que se sabe quais glifos cada uma usa).
    let fonts = std::mem::take(&mut res.font_list);
    for (i, f) in fonts.iter().enumerate() {
        f.write(&mut pdf, i);
    }
    let mut d = String::from("<< /ProcSet [/PDF /Text /ImageB /ImageC /ImageI]");
    let dict = |items: &mut dyn Iterator<Item = (String, u32)>| -> String {
        items
            .map(|(n, id)| format!("/{n} {id} 0 R"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    if !fonts.is_empty() {
        let _ = write!(
            d,
            " /Font << {} >>",
            dict(&mut fonts.iter().map(|f| (f.res.clone(), f.id)))
        );
    }
    if !res.xobjects.is_empty() {
        let _ = write!(
            d,
            " /XObject << {} >>",
            dict(&mut res.xobjects.iter().cloned())
        );
    }
    if !res.ext.is_empty() {
        let _ = write!(
            d,
            " /ExtGState << {} >>",
            dict(&mut res.ext.iter().cloned())
        );
    }
    if !res.shadings.is_empty() {
        let _ = write!(
            d,
            " /Shading << {} >>",
            dict(&mut res.shadings.iter().cloned())
        );
    }
    d.push_str(" >>");
    pdf.obj(res_id, &d);

    let kids: Vec<String> = page_ids.iter().map(|i| format!("{i} 0 R")).collect();
    pdf.obj(
        pages_id,
        &format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            page_ids.len()
        ),
    );
    let outline = write_outline(&mut pdf, doc, &page_ids, &heights);
    let mut cat = format!(
        "<< /Type /Catalog /Pages {pages_id} 0 R /ViewerPreferences << /DisplayDocTitle true >>"
    );
    if let Some(o) = outline {
        let _ = write!(cat, " /Outlines {o} 0 R /PageMode /UseOutlines");
    }
    cat.push_str(" >>");
    pdf.obj(catalog, &cat);
    let mut inf = format!(
        "<< /Producer {} /Creator {}",
        literal("Rush"),
        literal("Rush")
    );
    if !doc.title.trim().is_empty() {
        let _ = write!(inf, " /Title {}", text_string(doc.title.trim()));
    }
    if let Some(t) = doc.created {
        let d = pdf_date(t);
        let _ = write!(
            inf,
            " /CreationDate {} /ModDate {}",
            literal(&d),
            literal(&d)
        );
    }
    inf.push_str(" >>");
    pdf.obj(info, &inf);
    pdf.finish(catalog, info)
}
