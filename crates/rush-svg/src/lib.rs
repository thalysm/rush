//! Rasterizador SVG próprio.
//!
//! Cobre o que ícones, logotipos e ilustrações usam: `path` (todos os
//! comandos, inclusive arcos), formas básicas, grupos com `transform`,
//! `<svg>` aninhado, `<use>`/`<symbol>`, degradês lineares e radiais,
//! padrões (`<pattern>`), `clipPath`, `mask`, opacidade de grupo, juntas, pontas e tracejado de
//! contornos, texto (`<text>`/`<tspan>`, ver [`text`]), e `currentColor`. As propriedades de apresentação vêm dos
//! atributos e, quando quem chama passa os estilos, do CSS da página
//! ([`NodeCss`]). Preenchimento nonzero/evenodd com antisserrilhado (4
//! sub-linhas por pixel e cobertura horizontal exata).
//!
//! Fora do escopo: texto em caminho (`textPath`), imagens embutidas, filtros e marcadores.
//! Um preenchimento com `url()` que não se resolve usa a cor de reserva ou
//! não pinta, como manda a especificação.

mod path;
mod raster;
mod text;

use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::OnceLock;

use path::{ellipse_pts, nums, parse_path, parse_transform, Mat};
use raster::{dash, stroke, Cap, Join, Kind, Pen, Poly, Pt, Shader, Spread, Surface};
use rush_css::{parse_color, parse_value, Value};
use rush_dom::{Document, ElementData, NodeData, NodeId};
use rush_gfx::{Affine, ClipShape, Color, FontSpec, Image, Rect, TextMeasurer};

pub use text::{set_system_text, SystemText};

/// Abre a imagem de um `<image href="...">`; `None` para o que não dá para
/// abrir na hora (endereços da rede).
pub type OpenImage = fn(&str) -> Option<Image>;

static OPEN_IMAGE: OnceLock<OpenImage> = OnceLock::new();

/// Diz como abrir as imagens embutidas nos desenhos. Vale a primeira chamada.
pub fn set_image_opener(open: OpenImage) {
    let _ = OPEN_IMAGE.set(open);
}

/// Estilo CSS de um elemento do desenho.
pub struct NodeCss<'a> {
    /// Propriedades do SVG declaradas (`fill`, `stroke-width`...).
    pub props: &'a [(Box<str>, Box<[Value]>)],
    pub color: Color,
    pub font: FontSpec,
    /// `display: none`.
    pub hidden: bool,
    /// `visibility: hidden`.
    pub invisible: bool,
    pub opacity: f32,
    pub transform: Option<Affine>,
    /// `clip-path: url(#id)`.
    pub clip: Option<&'a str>,
    /// `clip-path` com uma forma do CSS.
    pub clip_shape: Option<Place<'a>>,
}

/// Dada a caixa do elemento, a forma que o recorta e por quanto multiplicar
/// as medidas dela.
pub type Place<'a> = Box<dyn Fn(Rect) -> (ClipShape, f32) + 'a>;

/// Contornos de um caminho (`d`), em linhas retas a até `tol` da curva.
pub fn flatten(d: &str, tol: f32) -> Vec<Vec<(f32, f32)>> {
    parse_path(d, tol).into_iter().map(|p| p.0).collect()
}

/// Estilos CSS por elemento.
pub type CssOf<'a> = &'a dyn Fn(NodeId) -> Option<NodeCss<'a>>;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Paint {
    None,
    Current,
    Color(Color),
    /// Degradê, com a cor de reserva de `url(#x) cor`.
    Server(NodeId),
}

/// Propriedades de apresentação herdáveis.
#[derive(Clone, Debug)]
struct Pres {
    fill: Paint,
    stroke: Paint,
    stroke_width: f32,
    cap: Cap,
    join: Join,
    miter: f32,
    dash: Vec<f32>,
    dash_offset: f32,
    evenodd: bool,
    clip_evenodd: bool,
    fill_opacity: f32,
    stroke_opacity: f32,
    visible: bool,
    current: Color,
    text: text::Type,
}

/// Efeitos de um elemento (não herdados).
#[derive(Clone, Debug)]
struct Own {
    opacity: f32,
    clip: Option<NodeId>,
    /// Há uma forma em [`NodeCss::clip_shape`].
    shaped: bool,
    mask: Option<NodeId>,
    transform: Mat,
    hidden: bool,
}

/// Atributo com a grafia do SVG ou em minúsculas (como sai do HTML).
fn at<'e>(e: &'e ElementData, n: &str) -> Option<&'e str> {
    e.attr(n).or_else(|| e.attr(&n.to_ascii_lowercase()))
}

fn href(e: &ElementData) -> Option<&str> {
    e.attr("href")
        .or_else(|| e.attr("xlink:href"))
        .and_then(|h| h.trim().strip_prefix('#'))
}

/// `<use href="arquivo.svg#id">`: o arquivo, como está escrito, e o `id`.
pub fn outside(e: &ElementData) -> Option<(&str, &str)> {
    if &*e.tag != "use" {
        return None;
    }
    let h = e.attr("href").or_else(|| e.attr("xlink:href"))?;
    let (file, id) = h.trim().split_once('#')?;
    (!file.is_empty() && !id.is_empty()).then_some((file, id))
}

/// Comprimento em px do usuário; `%` contra `base`.
fn len(v: &str, base: f32) -> Option<f32> {
    let v = v.trim();
    if let Some(p) = v.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|p| p / 100.0 * base);
    }
    for (unit, k) in [
        ("px", 1.0),
        ("em", 16.0),
        ("pt", 4.0 / 3.0),
        ("mm", 96.0 / 25.4),
    ] {
        if let Some(n) = v.strip_suffix(unit) {
            return n.trim().parse::<f32>().ok().map(|n| n * k);
        }
    }
    v.parse().ok()
}

/// Um valor CSS como comprimento.
fn css_len(v: &Value, base: f32) -> Option<f32> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Percent(p) => Some(p / 100.0 * base),
        Value::Dim(n, u) => match &**u {
            "px" => Some(*n),
            "em" | "rem" => Some(n * 16.0),
            "pt" => Some(n * 4.0 / 3.0),
            _ => None,
        },
        _ => None,
    }
}

/// `opacity` e afins: número ou porcentagem.
fn ratio(v: &Value) -> Option<f32> {
    css_len(v, 1.0).map(|v| v.clamp(0.0, 1.0))
}

struct Ctx<'a> {
    doc: &'a Document,
    css: Option<CssOf<'a>>,
    /// Fontes da página; `None`: as do sistema ([`set_system_text`]).
    text: Option<&'a dyn TextMeasurer>,
    /// Elementos do documento por `id`.
    ids: OnceCell<HashMap<&'a str, NodeId>>,
    /// Tamanho da área de desenho atual (base das porcentagens).
    view: (f32, f32),
    depth: u32,
    /// Padrões dentro de padrões em desenho.
    tiles: u32,
}

impl<'a> Ctx<'a> {
    fn by_id(&self, id: &str) -> Option<NodeId> {
        self.ids
            .get_or_init(|| {
                let mut m = HashMap::new();
                for n in self.doc.descendants(NodeId::ROOT) {
                    if let Some(id) = self.doc.element(n).and_then(|e| e.id()) {
                        m.entry(id).or_insert(n);
                    }
                }
                m
            })
            .get(id)
            .copied()
    }

    fn url(&self, v: &[Value]) -> Option<NodeId> {
        let id = v.iter().find_map(|v| match v {
            Value::Url(u) => Some(&**u),
            Value::Func(n, a) if n.eq_ignore_ascii_case("url") => match a.first() {
                Some(Value::Str(s)) => Some(&**s),
                _ => None,
            },
            _ => None,
        })?;
        self.by_id(id.rsplit_once('#').map_or(id, |(_, i)| i))
    }

    fn paint(&self, v: &[Value]) -> Option<Paint> {
        let first = v.first()?;
        let is_url = matches!(first, Value::Url(_))
            || matches!(first, Value::Func(n, _) if n.eq_ignore_ascii_case("url"));
        if is_url {
            let server = self.url(v).filter(|&n| {
                self.doc
                    .tag(n)
                    .is_some_and(|t| t == "pattern" || t.to_ascii_lowercase().ends_with("gradient"))
            });
            return Some(match server {
                Some(n) => Paint::Server(n),
                None => self.paint(&v[1..]).unwrap_or(Paint::None),
            });
        }
        if first.is_ident("none") {
            return Some(Paint::None);
        }
        if first.is_ident("currentcolor") {
            return Some(Paint::Current);
        }
        parse_color(first).map(Paint::Color)
    }

    /// Aplica uma propriedade; `inherit` e afins ficam com o herdado.
    fn set(&self, p: &mut Pres, own: &mut Own, k: &str, v: &[Value]) {
        let Some(first) = v.first() else { return };
        let diag = ((self.view.0.powi(2) + self.view.1.powi(2)) / 2.0).sqrt();
        let word = |w: &str| first.is_ident(w);
        match k {
            "color" => {
                if let Some(c) = parse_color(first) {
                    p.current = c;
                }
            }
            "fill" => p.fill = self.paint(v).unwrap_or(p.fill),
            "stroke" => p.stroke = self.paint(v).unwrap_or(p.stroke),
            "stroke-width" => p.stroke_width = css_len(first, diag).unwrap_or(p.stroke_width),
            "stroke-linecap" => {
                p.cap = if word("round") {
                    Cap::Round
                } else if word("square") {
                    Cap::Square
                } else if word("butt") {
                    Cap::Butt
                } else {
                    p.cap
                }
            }
            "stroke-linejoin" => {
                p.join = if word("round") {
                    Join::Round
                } else if word("bevel") {
                    Join::Bevel
                } else if word("miter") {
                    Join::Miter
                } else {
                    p.join
                }
            }
            "stroke-miterlimit" => p.miter = css_len(first, 1.0).unwrap_or(p.miter),
            "stroke-dasharray" => {
                if !word("inherit") {
                    p.dash = v.iter().filter_map(|v| css_len(v, diag)).collect();
                }
            }
            "stroke-dashoffset" => p.dash_offset = css_len(first, diag).unwrap_or(p.dash_offset),
            "fill-rule" => p.evenodd = word("evenodd"),
            "clip-rule" => p.clip_evenodd = word("evenodd"),
            "fill-opacity" => p.fill_opacity = ratio(first).unwrap_or(p.fill_opacity),
            "stroke-opacity" => p.stroke_opacity = ratio(first).unwrap_or(p.stroke_opacity),
            "visibility" => p.visible = word("visible") || (p.visible && word("inherit")),
            "opacity" => own.opacity = ratio(first).unwrap_or(1.0),
            "display" => own.hidden = word("none"),
            "clip-path" => own.clip = self.url(v),
            "mask" => own.mask = self.url(v),
            "text-anchor" | "dominant-baseline" => p.text.set_place(k, first),
            // Com os estilos da página, a fonte vem pronta deles.
            _ if self.css.is_none() => p.text.set_font(k, v),
            _ => {}
        }
    }

    /// Propriedades de `n` a partir das herdadas `p`.
    fn pres(&self, n: NodeId, e: &ElementData, p: &Pres) -> (Pres, Own) {
        const ATTRS: [&str; 26] = [
            "color",
            "fill",
            "stroke",
            "stroke-width",
            "stroke-linecap",
            "stroke-linejoin",
            "stroke-miterlimit",
            "stroke-dasharray",
            "stroke-dashoffset",
            "fill-rule",
            "clip-rule",
            "fill-opacity",
            "stroke-opacity",
            "visibility",
            "opacity",
            "display",
            "clip-path",
            "mask",
            "transform",
            "text-anchor",
            "dominant-baseline",
            "font-size",
            "font-family",
            "font-weight",
            "font-style",
            "letter-spacing",
        ];
        let mut p = p.clone();
        let mut own = Own {
            opacity: 1.0,
            clip: None,
            shaped: false,
            mask: None,
            transform: Mat::ID,
            hidden: false,
        };
        for a in &e.attrs {
            let name = &*a.name;
            if name == "transform" {
                own.transform = parse_transform(&a.value);
            } else if ATTRS.contains(&name) {
                self.set(&mut p, &mut own, name, &parse_value(&a.value));
            }
        }
        match self.css.and_then(|f| f(n)) {
            Some(c) => {
                p.current = c.color;
                p.text.font = c.font;
                p.visible = !c.invisible;
                for (k, v) in c.props {
                    self.set(&mut p, &mut own, k, v);
                }
                own.hidden |= c.hidden;
                if c.opacity < 1.0 {
                    own.opacity = c.opacity;
                }
                if let Some(m) = c.transform {
                    own.transform = Mat([m.a, m.b, m.c, m.d, m.e, m.f]);
                }
                if let Some(id) = c.clip {
                    own.clip = self.by_id(id);
                }
                own.shaped = c.clip_shape.is_some();
            }
            None => {
                for d in e.attr("style").unwrap_or("").split(';') {
                    if let Some((k, v)) = d.split_once(':') {
                        let k = k.trim().to_ascii_lowercase();
                        self.set(&mut p, &mut own, &k, &parse_value(v));
                    }
                }
            }
        }
        (p, own)
    }

    /// Propriedades de `n` herdadas de onde ele está no documento. O conteúdo
    /// de `<mask>`, `<clipPath>` e `<pattern>` não herda de quem os usa.
    fn inherited(&self, n: NodeId, current: Color) -> Pres {
        let mut up = vec![n];
        while let Some(p) = up.last().and_then(|&n| self.doc.parent(n)) {
            up.push(p);
        }
        up.into_iter()
            .rev()
            .filter_map(|n| Some((n, self.doc.element(n)?)))
            .fold(initial(current), |p, (n, e)| self.pres(n, e, &p).0)
    }

    /// Propriedade solta de um elemento (`stop-color`, `r`...): CSS, depois
    /// o atributo.
    fn prop(&self, n: NodeId, e: &ElementData, name: &str) -> Option<Vec<Value>> {
        if let Some(c) = self.css.and_then(|f| f(n)) {
            if let Some((_, v)) = c.props.iter().rev().find(|(k, _)| &**k == name) {
                return Some(v.to_vec());
            }
        } else if let Some(v) = e.attr("style").and_then(|s| {
            s.split(';').find_map(|d| {
                let (k, v) = d.split_once(':')?;
                (k.trim().eq_ignore_ascii_case(name)).then_some(v)
            })
        }) {
            return Some(parse_value(v));
        }
        at(e, name).map(parse_value)
    }

    fn geo(&self, n: NodeId, e: &ElementData, name: &str, base: f32) -> Option<f32> {
        css_len(self.prop(n, e, name)?.first()?, base)
    }

    /// Cor, degradê ou padrão para preencher algo com a caixa `bbox` (no espaço do
    /// usuário, que `m` leva ao dispositivo).
    fn shader(&mut self, paint: Paint, p: &Pres, m: Mat, bbox: [f32; 4]) -> Option<Shader> {
        let solid = |c: Color| Shader::Solid([c.r, c.g, c.b, c.a].map(|v| v as f32 / 255.0));
        match paint {
            Paint::None => None,
            Paint::Current => Some(solid(p.current)),
            Paint::Color(c) => Some(solid(c)),
            Paint::Server(n) if self.doc.is_tag(n, "pattern") => self.pattern(n, p, m, bbox),
            Paint::Server(n) => self.gradient(n, p, m, bbox),
        }
    }

    /// O servidor de pintura e os que ele referencia por `href`: o que falta
    /// num vem do próximo da cadeia.
    fn server_chain(&self, n: NodeId) -> Vec<NodeId> {
        let mut chain = vec![n];
        while let Some(next) = chain
            .last()
            .and_then(|&n| self.doc.element(n))
            .and_then(href)
            .and_then(|id| self.by_id(id))
            .filter(|n| !chain.contains(n) && chain.len() < 8)
        {
            chain.push(next);
        }
        chain
    }

    /// `<pattern>`: o conteúdo desenhado num ladrilho, na resolução em que
    /// ele aparece no dispositivo.
    fn pattern(&mut self, n: NodeId, p: &Pres, m: Mat, bbox: [f32; 4]) -> Option<Shader> {
        if self.tiles >= 3 || self.depth > 24 {
            return None;
        }
        let doc = self.doc;
        let chain = self.server_chain(n);
        let attr = |name: &str| {
            chain
                .iter()
                .find_map(|&n| doc.element(n).and_then(|e| at(e, name)))
        };
        let user = |name: &str| attr(name).map(|v| v.trim() == "userSpaceOnUse");
        let boxed = !user("patternUnits").unwrap_or(false);
        let (ux, uy) = if boxed { (1.0, 1.0) } else { self.view };
        let get = |name: &str, base: f32| attr(name).and_then(|v| len(v, base)).unwrap_or(0.0);
        let (mut x, mut y) = (get("x", ux), get("y", uy));
        let (mut w, mut h) = (get("width", ux), get("height", uy));
        if boxed {
            (x, y) = (bbox[0] + x * bbox[2], bbox[1] + y * bbox[3]);
            (w, h) = (w * bbox[2], h * bbox[3]);
        }
        if !(w > 0.0 && h > 0.0) {
            return None;
        }
        let mut to_dev = m;
        if let Some(t) = attr("patternTransform") {
            to_dev = to_dev.mul(parse_transform(t));
        }
        let k = to_dev.scale();
        let side = |v: f32| (v * k).round().clamp(1.0, 2048.0);
        let (tw, th) = (side(w), side(h));
        let source = chain
            .iter()
            .copied()
            .find(|&n| doc.element_children(n).next().is_some())?;
        // O conteúdo parte do canto do ladrilho.
        let framed = chain
            .iter()
            .filter_map(|&n| doc.element(n))
            .find(|e| at(e, "viewBox").is_some());
        let (inner, view) = match framed {
            Some(e) => self.view_box(e, w, h),
            None if user("patternContentUnits") == Some(false) => {
                (Mat([bbox[2], 0.0, 0.0, bbox[3], 0.0, 0.0]), (1.0, 1.0))
            }
            None => (Mat::ID, self.view),
        };
        let mut tile = Surface::new(tw as usize, th as usize);
        let own = self.inherited(source, p.current);
        let saved = std::mem::replace(&mut self.view, view);
        self.tiles += 1;
        self.depth += 1;
        let base = Mat([tw / w, 0.0, 0.0, th / h, 0.0, 0.0]);
        self.children(&mut tile, source, base.mul(inner), &own);
        self.depth -= 1;
        self.tiles -= 1;
        self.view = saved;
        let place = Mat([w / tw, 0.0, 0.0, h / th, x, y]);
        Some(Shader::Tile {
            inv: to_dev.mul(place).invert()?,
            tile,
            repeat: true,
        })
    }

    fn gradient(&self, n: NodeId, p: &Pres, m: Mat, bbox: [f32; 4]) -> Option<Shader> {
        let chain = self.server_chain(n);
        let attr = |name: &str| {
            chain
                .iter()
                .find_map(|&n| self.doc.element(n).and_then(|e| at(e, name)))
        };
        let user = attr("gradientUnits").is_some_and(|v| v.trim() == "userSpaceOnUse");
        let (bw, bh) = if user { self.view } else { (1.0, 1.0) };
        let mut to_dev = m;
        if !user {
            if bbox[2] <= 0.0 || bbox[3] <= 0.0 {
                return None;
            }
            to_dev = to_dev.mul(Mat([bbox[2], 0.0, 0.0, bbox[3], bbox[0], bbox[1]]));
        }
        if let Some(t) = attr("gradientTransform") {
            to_dev = to_dev.mul(parse_transform(t));
        }
        let get = |name: &str, base: f32, d: f32| {
            attr(name).and_then(|v| len(v, base)).unwrap_or(d * base)
        };
        let diag = ((bw * bw + bh * bh) / 2.0).sqrt();
        let radial = self
            .doc
            .tag(n)
            .is_some_and(|t| t.eq_ignore_ascii_case("radialgradient"));
        let kind = if radial {
            let c = (get("cx", bw, 0.5), get("cy", bh, 0.5));
            let r = get("r", diag, 0.5);
            let f = (
                attr("fx").and_then(|v| len(v, bw)).unwrap_or(c.0),
                attr("fy").and_then(|v| len(v, bh)).unwrap_or(c.1),
            );
            // Foco fora do círculo: encosta na borda.
            let d = path::dist(c, f);
            let f = if d > r * 0.999 && d > 0.0 {
                let k = r * 0.999 / d;
                (c.0 + (f.0 - c.0) * k, c.1 + (f.1 - c.1) * k)
            } else {
                f
            };
            Kind::Radial { c, r, f }
        } else {
            Kind::Linear {
                a: (get("x1", bw, 0.0), get("y1", bh, 0.0)),
                b: (get("x2", bw, 1.0), get("y2", bh, 0.0)),
            }
        };
        let mut stops: Vec<(f32, [f32; 4])> = Vec::new();
        for &g in &chain {
            for s in self.doc.element_children(g) {
                let Some(e) = self.doc.element(s).filter(|e| &*e.tag == "stop") else {
                    continue;
                };
                let o = e.attr("offset").and_then(|v| len(v, 1.0)).unwrap_or(0.0);
                let color = self.prop(s, e, "stop-color");
                let current = self.css.and_then(|f| f(s)).map_or(p.current, |c| c.color);
                let c = match color.as_deref().and_then(|v| v.first()) {
                    Some(v) if v.is_ident("currentcolor") => current,
                    Some(v) => parse_color(v).unwrap_or(Color::BLACK),
                    None => Color::BLACK,
                };
                let a = self
                    .prop(s, e, "stop-opacity")
                    .and_then(|v| ratio(v.first()?))
                    .unwrap_or(1.0);
                let mut c = [c.r, c.g, c.b, c.a].map(|v| v as f32 / 255.0);
                c[3] *= a;
                let min = stops.last().map_or(0.0, |s| s.0);
                stops.push((o.clamp(0.0, 1.0).max(min), c));
            }
            if !stops.is_empty() {
                break;
            }
        }
        let last = stops.last()?.1;
        let Some(inv) = to_dev.invert() else {
            return Some(Shader::Solid(last));
        };
        Some(Shader::Gradient {
            inv,
            kind,
            stops,
            spread: match attr("spreadMethod").map(str::trim) {
                Some("reflect") => Spread::Reflect,
                Some("repeat") => Spread::Repeat,
                _ => Spread::Pad,
            },
        })
    }

    /// Contorno geométrico de uma forma, no espaço do usuário.
    fn shape(&self, n: NodeId, e: &ElementData, tol: f32) -> Vec<Poly> {
        let (vw, vh) = self.view;
        let diag = ((vw * vw + vh * vh) / 2.0).sqrt();
        let x = |k: &str| self.geo(n, e, k, vw).unwrap_or(0.0);
        let y = |k: &str| self.geo(n, e, k, vh).unwrap_or(0.0);
        match e.tag.to_ascii_lowercase().as_str() {
            "path" => e.attr("d").map(|d| parse_path(d, tol)).unwrap_or_default(),
            "circle" => {
                let r = self.geo(n, e, "r", diag).unwrap_or(0.0);
                if r <= 0.0 {
                    return Vec::new();
                }
                vec![(ellipse_pts(x("cx"), y("cy"), r, r, tol), true)]
            }
            "ellipse" => {
                let (rx, ry) = (x("rx"), y("ry"));
                if rx <= 0.0 || ry <= 0.0 {
                    return Vec::new();
                }
                vec![(ellipse_pts(x("cx"), y("cy"), rx, ry, tol), true)]
            }
            "rect" => {
                let w = at(e, "width").and_then(|v| len(v, vw)).unwrap_or(0.0);
                let h = at(e, "height").and_then(|v| len(v, vh)).unwrap_or(0.0);
                let (x, y) = (x("x"), y("y"));
                if w <= 0.0 || h <= 0.0 {
                    return Vec::new();
                }
                let (rx, ry) = (self.geo(n, e, "rx", vw), self.geo(n, e, "ry", vh));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
                let (rx, ry) = (rx.min(w / 2.0), ry.min(h / 2.0));
                if rx <= 0.0 || ry <= 0.0 {
                    let (r, b) = (x + w, y + h);
                    return vec![(vec![(x, y), (r, y), (r, b), (x, b), (x, y)], true)];
                }
                let (iw, ih) = (w - 2.0 * rx, h - 2.0 * ry);
                let d = format!(
                    "M{},{y}h{iw}a{rx},{ry} 0 0 1 {rx},{ry}v{ih}a{rx},{ry} 0 0 1 -{rx},{ry}\
                     h-{iw}a{rx},{ry} 0 0 1 -{rx},-{ry}v-{ih}a{rx},{ry} 0 0 1 {rx},-{ry}z",
                    x + rx,
                );
                parse_path(&d, tol)
            }
            "line" => vec![(vec![(x("x1"), y("y1")), (x("x2"), y("y2"))], false)],
            tag @ ("polyline" | "polygon") => {
                let v = nums(e.attr("points").unwrap_or(""));
                let mut pts: Vec<Pt> = v.chunks_exact(2).map(|c| (c[0], c[1])).collect();
                let closed = tag == "polygon";
                if let (true, Some(&f)) = (closed, pts.first()) {
                    pts.push(f);
                }
                vec![(pts, closed)]
            }
            _ => Vec::new(),
        }
    }

    /// Transformação de um `viewBox` para a área (0, 0, w, h).
    fn view_box(&self, e: &ElementData, w: f32, h: f32) -> (Mat, (f32, f32)) {
        let vb = at(e, "viewBox")
            .map(nums)
            .filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
        let Some(v) = vb else {
            return (Mat::ID, (w, h));
        };
        let m = fit_box(e, [v[0], v[1], v[2], v[3]], w, h);
        (m, (v[2], v[3]))
    }

    fn children(&mut self, surf: &mut Surface, parent: NodeId, m: Mat, p: &Pres) {
        let doc = self.doc;
        for n in doc.children(parent) {
            self.draw(surf, n, m, p, false);
        }
    }

    /// Desenha um elemento. `reused`: conteúdo de um `<use>` (um `<symbol>`
    /// só aparece assim).
    fn draw(&mut self, surf: &mut Surface, n: NodeId, m: Mat, p: &Pres, reused: bool) {
        let doc = self.doc;
        let NodeData::Element(e) = doc.data(n) else {
            return;
        };
        let tag = e.tag.to_ascii_lowercase();
        let shape = matches!(
            tag.as_str(),
            "path" | "circle" | "ellipse" | "rect" | "line" | "polyline" | "polygon"
        );
        let group = matches!(tag.as_str(), "g" | "a" | "svg" | "switch" | "use")
            || (tag == "symbol" && reused);
        let text = tag == "text";
        let image = tag == "image";
        if !(shape || group || text || image) || self.depth > 24 {
            return;
        }
        let (p, own) = self.pres(n, e, p);
        if own.hidden || own.opacity <= 0.0 {
            return;
        }
        let m = m.mul(own.transform);
        let both = p.fill != Paint::None && p.stroke != Paint::None;
        let isolate = own.clip.is_some()
            || own.shaped
            || own.mask.is_some()
            || (own.opacity < 1.0 && (group || text || both));
        self.depth += 1;
        if isolate {
            let mut top = Surface::new(surf.w, surf.h);
            self.content(&mut top, n, e, &tag, shape, m, &p, 1.0);
            if let Some(c) = own.clip {
                let mut k = Surface::new(surf.w, surf.h);
                self.clip_shapes(&mut k, c, m, n, e);
                top.mask(&k, false);
            }
            let css = self.css.filter(|_| own.shaped).and_then(|f| f(n));
            if let Some(place) = css.and_then(|c| c.clip_shape) {
                let b = self.area(n, 0).unwrap_or_default();
                let (shape, scale) = place(Rect::new(b[0], b[1], b[2], b[3]));
                let mut k = Surface::new(surf.w, surf.h);
                clip_with(
                    &mut k,
                    &shape,
                    m.mul(Mat([scale, 0.0, 0.0, scale, 0.0, 0.0])),
                );
                top.mask(&k, false);
            }
            if let Some(c) = own.mask {
                let mut k = Surface::new(surf.w, surf.h);
                let inside = self.inherited(c, p.current);
                self.children(&mut k, c, m, &inside);
                top.mask(&k, true);
            }
            surf.compose(&top, own.opacity);
        } else {
            self.content(surf, n, e, &tag, shape, m, &p, own.opacity);
        }
        self.depth -= 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn content(
        &mut self,
        surf: &mut Surface,
        n: NodeId,
        e: &ElementData,
        tag: &str,
        shape: bool,
        m: Mat,
        p: &Pres,
        alpha: f32,
    ) {
        if shape {
            if p.visible {
                self.draw_shape(surf, n, e, m, p, alpha);
            }
            return;
        }
        if tag == "text" {
            let tol = 0.25 / m.scale().max(1e-3);
            for (p, polys) in self.text_shapes(n, e, p, tol) {
                self.draw_polys(surf, polys, m, &p, alpha, true);
            }
            return;
        }
        let (vw, vh) = self.view;
        let size = |k: &str, base: f32| at(e, k).and_then(|v| len(v, base));
        let (x, y) = (size("x", vw).unwrap_or(0.0), size("y", vh).unwrap_or(0.0));
        match tag {
            "image" => {
                if p.visible {
                    self.image(surf, e, m, (x, y), alpha);
                }
            }
            "use" => {
                let m = m.mul(Mat([1.0, 0.0, 0.0, 1.0, x, y]));
                if let Some(t) = href(e).and_then(|id| self.by_id(id)) {
                    self.reuse(surf, e, t, m, p);
                } else if let Some((file, id)) = outside(e) {
                    self.reuse_outside(surf, e, (file, id), m, p);
                }
            }
            "svg" => {
                let w = size("width", vw).unwrap_or(vw);
                let h = size("height", vh).unwrap_or(vh);
                let (vb, view) = self.view_box(e, w, h);
                let saved = std::mem::replace(&mut self.view, view);
                let m = m.mul(Mat([1.0, 0.0, 0.0, 1.0, x, y])).mul(vb);
                self.children(surf, n, m, p);
                self.view = saved;
            }
            _ => self.children(surf, n, m, p),
        }
    }

    /// O conteúdo de um `<use>` (`e`): o elemento `t`.
    fn reuse(&mut self, surf: &mut Surface, e: &ElementData, t: NodeId, m: Mat, p: &Pres) {
        let framed = self.doc.tag(t).is_some_and(|t| t == "symbol" || t == "svg");
        if !framed {
            self.draw(surf, t, m, p, true);
            return;
        }
        let Some(te) = self.doc.element(t) else {
            return;
        };
        let (vw, vh) = self.view;
        let size = |k: &str, base: f32| {
            let of = |e| at(e, k).and_then(|v| len(v, base));
            of(e).or(of(te)).unwrap_or(base)
        };
        let (vb, view) = self.view_box(te, size("width", vw), size("height", vh));
        let (p, own) = self.pres(t, te, p);
        let saved = std::mem::replace(&mut self.view, view);
        self.children(surf, t, m.mul(vb).mul(own.transform), &p);
        self.view = saved;
    }

    /// Como [`Ctx::reuse`], de outro arquivo: os `id` são os dele, e o CSS da
    /// página não chega lá (só o que se herda do `<use>`).
    fn reuse_outside(
        &mut self,
        surf: &mut Surface,
        e: &ElementData,
        (file, id): (&str, &str),
        m: Mat,
        p: &Pres,
    ) {
        let Some(doc) = self.doc.resource(file) else {
            return;
        };
        let mut inner = Ctx {
            doc,
            css: None,
            text: self.text,
            ids: OnceCell::new(),
            view: self.view,
            depth: self.depth,
            tiles: self.tiles,
        };
        let Some(t) = inner.by_id(id) else {
            return;
        };
        // Um degradê herdado é um nó desta página, não do arquivo.
        let local = |c: Paint| match c {
            Paint::Server(_) => Paint::None,
            c => c,
        };
        let mut p = p.clone();
        (p.fill, p.stroke) = (local(p.fill), local(p.stroke));
        inner.reuse(surf, e, t, m, &p);
    }

    /// `<image>`: a figura encaixada na área pedida (`preserveAspectRatio`).
    fn image(&self, surf: &mut Surface, e: &ElementData, m: Mat, at_: (f32, f32), alpha: f32) {
        let (vw, vh) = self.view;
        let Some(img) = e
            .attr("href")
            .or_else(|| e.attr("xlink:href"))
            .and_then(|h| OPEN_IMAGE.get().and_then(|f| f(h.trim())))
            .filter(|i| i.width > 0 && i.height > 0)
        else {
            return;
        };
        let (iw, ih) = (img.width as f32, img.height as f32);
        let size = |k: &str, base: f32| at(e, k).and_then(|v| len(v, base));
        let (w, h) = match (size("width", vw), size("height", vh)) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * ih / iw),
            (None, Some(h)) => (h * iw / ih, h),
            (None, None) => (iw, ih),
        };
        if !(w > 0.0 && h > 0.0) {
            return;
        }
        // Figura (px) → área, e a parte dela que aparece.
        let fit = fit_box(e, [0.0, 0.0, iw, ih], w, h);
        let (fw, fh) = (iw * fit.0[0], ih * fit.0[3]);
        let (x0, y0) = (fit.0[4].max(0.0), fit.0[5].max(0.0));
        let (x1, y1) = ((fit.0[4] + fw).min(w), (fit.0[5] + fh).min(h));
        let m = m.mul(Mat([1.0, 0.0, 0.0, 1.0, at_.0, at_.1]));
        // Reduzida antes de amostrar, para não serrilhar.
        let k = m.scale();
        let side = |v: f32| (v * k).ceil().clamp(1.0, 4096.0) as u32;
        let img = img.downscale(side(fw), side(fh));
        let (pw, ph) = (img.width as f32, img.height as f32);
        let place = Mat([fw / pw, 0.0, 0.0, fh / ph, fit.0[4], fit.0[5]]);
        let Some(inv) = m.mul(place).invert() else {
            return;
        };
        let px = img.px.iter().map(|s| {
            let q = |shift: u32| ((s >> shift) & 0xff) as f32 / 255.0;
            [q(16), q(8), q(0), q(24)]
        });
        let tile = Surface::full(img.width as usize, img.height as usize, px.collect());
        let area: Vec<Pt> = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
            .iter()
            .map(|p| m.apply(p.0, p.1))
            .collect();
        let shader = Shader::Tile {
            inv,
            tile,
            repeat: false,
        };
        surf.fill(std::iter::once(&area[..]), false, &shader, alpha);
    }

    fn draw_shape(
        &mut self,
        surf: &mut Surface,
        n: NodeId,
        e: &ElementData,
        m: Mat,
        p: &Pres,
        alpha: f32,
    ) {
        let tol = 0.25 / m.scale().max(1e-3);
        let shape = self.shape(n, e, tol);
        self.draw_polys(surf, shape, m, p, alpha, &*e.tag != "line");
    }

    /// Preenche e contorna polilinhas do espaço do usuário.
    fn draw_polys(
        &mut self,
        surf: &mut Surface,
        shape: Vec<Poly>,
        m: Mat,
        p: &Pres,
        alpha: f32,
        fill: bool,
    ) {
        if shape.is_empty() {
            return;
        }
        let bbox = bounds(&shape);
        let dev: Vec<Poly> = shape
            .into_iter()
            .map(|(pts, c)| (pts.into_iter().map(|(x, y)| m.apply(x, y)).collect(), c))
            .collect();
        if fill {
            if let Some(s) = self.shader(p.fill, p, m, bbox) {
                let polys = dev.iter().map(|d| &d.0[..]);
                surf.fill(polys, p.evenodd, &s, alpha * p.fill_opacity);
            }
        }
        let k = m.scale();
        let hw = p.stroke_width * k / 2.0;
        if hw <= 0.0 {
            return;
        }
        if let Some(s) = self.shader(p.stroke, p, m, bbox) {
            let pen = Pen {
                hw: hw.max(0.35),
                cap: p.cap,
                join: p.join,
                miter: p.miter.max(1.0),
            };
            let dev = if p.dash.is_empty() {
                dev
            } else {
                let pat: Vec<f32> = p.dash.iter().map(|v| v * k).collect();
                dash(dev, &pat, p.dash_offset * k)
            };
            let polys = stroke(&dev, &pen);
            // Traço mais fino que um pixel: a largura mínima, mais claro.
            let thin = (hw / pen.hw).min(1.0);
            surf.fill(
                polys.iter().map(|v| &v[..]),
                false,
                &s,
                alpha * p.stroke_opacity * thin,
            );
        }
    }

    /// A caixa do que `n` desenha, nas coordenadas dele: [x, y, largura,
    /// altura].
    fn area(&self, n: NodeId, depth: u32) -> Option<[f32; 4]> {
        let e = self.doc.element(n).filter(|_| depth < 24)?;
        let (vw, vh) = self.view;
        let size = |k: &str, base: f32| at(e, k).and_then(|v| len(v, base)).unwrap_or(0.0);
        let (x, y) = (size("x", vw), size("y", vh));
        let mut all: Vec<Poly> = Vec::new();
        let mut join = |c: NodeId, dx: f32, dy: f32| {
            let Some((b, ce)) = self.area(c, depth + 1).zip(self.doc.element(c)) else {
                return;
            };
            let t = self.pres(c, ce, &initial(Color::BLACK)).1.transform;
            let (r, d) = (b[0] + b[2], b[1] + b[3]);
            let corner = |(x, y)| {
                let p = t.apply(x, y);
                (p.0 + dx, p.1 + dy)
            };
            let pts = [(b[0], b[1]), (r, b[1]), (r, d), (b[0], d)].map(corner);
            all.push((pts.to_vec(), true));
        };
        match &*e.tag {
            "g" | "a" | "switch" => {
                for c in self.doc.element_children(n) {
                    join(c, 0.0, 0.0);
                }
            }
            "use" => join(href(e).and_then(|id| self.by_id(id))?, x, y),
            "image" | "svg" => return Some([x, y, size("width", vw), size("height", vh)]),
            "text" => {
                let p = self.pres(n, e, &initial(Color::BLACK)).0;
                let runs = self.text_shapes(n, e, &p, 1.0).into_iter();
                all = runs.flat_map(|r| r.1).collect();
            }
            _ => all = self.shape(n, e, 0.5),
        }
        (!all.is_empty()).then(|| bounds(&all))
    }

    /// Pinta em `surf` a área de um `<clipPath>` aplicado a `target`.
    fn clip_shapes(
        &mut self,
        surf: &mut Surface,
        clip: NodeId,
        m: Mat,
        target: NodeId,
        te: &ElementData,
    ) {
        let Some(ce) = self.doc.element(clip) else {
            return;
        };
        let mut m = m;
        if let Some(t) = ce.attr("transform") {
            m = m.mul(parse_transform(t));
        }
        if at(ce, "clipPathUnits").is_some_and(|v| v.trim() == "objectBoundingBox") {
            let b = bounds(&self.shape(target, te, 1.0));
            m = m.mul(Mat([b[2], 0.0, 0.0, b[3], b[0], b[1]]));
        }
        let base = self.inherited(clip, Color::BLACK);
        let kids: Vec<NodeId> = self.doc.element_children(clip).collect();
        for mut n in kids {
            let mut m = m;
            for _ in 0..4 {
                let Some(e) = self.doc.element(n) else { break };
                let (p, own) = self.pres(n, e, &base);
                if own.hidden {
                    break;
                }
                m = m.mul(own.transform);
                if &*e.tag == "use" {
                    let (vw, vh) = self.view;
                    let x = at(e, "x").and_then(|v| len(v, vw)).unwrap_or(0.0);
                    let y = at(e, "y").and_then(|v| len(v, vh)).unwrap_or(0.0);
                    m = m.mul(Mat([1.0, 0.0, 0.0, 1.0, x, y]));
                    match href(e).and_then(|id| self.by_id(id)) {
                        Some(t) => n = t,
                        None => break,
                    }
                    continue;
                }
                let tol = 0.25 / m.scale().max(1e-3);
                let shape = if &*e.tag == "text" {
                    let runs = self.text_shapes(n, e, &p, tol).into_iter();
                    runs.flat_map(|r| r.1).collect()
                } else {
                    self.shape(n, e, tol)
                };
                let dev: Vec<Vec<Pt>> = shape
                    .into_iter()
                    .map(|(v, _)| v.into_iter().map(|(x, y)| m.apply(x, y)).collect())
                    .collect();
                surf.fill(
                    dev.iter().map(|v| &v[..]),
                    p.clip_evenodd,
                    &Shader::Solid([1.0; 4]),
                    1.0,
                );
                break;
            }
        }
    }
}

/// Pinta em `surf` a área de uma forma de `clip-path` do CSS.
fn clip_with(surf: &mut Surface, shape: &ClipShape, m: Mat) {
    let tol = 0.25 / m.scale().max(1e-3);
    let mut rule = false;
    let polys = match shape {
        ClipShape::Inset(r, k) => {
            let (x, y, w, h) = (r.x, r.y, r.w, r.h);
            // Cantos que não cabem encolhem juntos.
            let fit = [
                w / (k.x[0] + k.x[1]),
                w / (k.x[2] + k.x[3]),
                h / (k.y[0] + k.y[3]),
                h / (k.y[1] + k.y[2]),
            ];
            let f = fit
                .into_iter()
                .filter(|v| v.is_finite())
                .fold(1.0, f32::min);
            let (a, b) = (k.x.map(|v| v * f), k.y.map(|v| v * f));
            let d = format!(
                "M{},{y}L{},{y}A{},{} 0 0 1 {},{}L{},{}A{},{} 0 0 1 {},{}\
                 L{},{}A{},{} 0 0 1 {x},{}L{x},{}A{},{} 0 0 1 {},{y}z",
                x + a[0],
                x + w - a[1],
                a[1],
                b[1],
                x + w,
                y + b[1],
                x + w,
                y + h - b[2],
                a[2],
                b[2],
                x + w - a[2],
                y + h,
                x + a[3],
                y + h,
                a[3],
                b[3],
                y + h - b[3],
                y + b[0],
                a[0],
                b[0],
                x + a[0],
            );
            flatten(&d, tol)
        }
        ClipShape::Circle { cx, cy, r } => vec![ellipse_pts(*cx, *cy, *r, *r, tol)],
        ClipShape::Ellipse { cx, cy, rx, ry } => vec![ellipse_pts(*cx, *cy, *rx, *ry, tol)],
        ClipShape::Path { polys, evenodd } => {
            rule = *evenodd;
            polys.clone()
        }
    };
    let dev: Vec<Vec<Pt>> = polys
        .into_iter()
        .map(|v| v.into_iter().map(|(x, y)| m.apply(x, y)).collect())
        .collect();
    let white = Shader::Solid([1.0; 4]);
    surf.fill(dev.iter().map(|v| &v[..]), rule, &white, 1.0);
}

/// Encaixa a caixa `v` (x, y, largura, altura) em `w` × `h`, como manda o
/// `preserveAspectRatio` do elemento.
fn fit_box(e: &ElementData, v: [f32; 4], w: f32, h: f32) -> Mat {
    let par = at(e, "preserveAspectRatio").unwrap_or("").trim();
    let (sx, sy) = (w / v[2], h / v[3]);
    if par.starts_with("none") {
        Mat([sx, 0.0, 0.0, sy, -v[0] * sx, -v[1] * sy])
    } else {
        let s = if par.ends_with("slice") {
            sx.max(sy)
        } else {
            sx.min(sy)
        };
        let part = |min: &str, max: &str, free: f32| {
            if par.contains(min) {
                0.0
            } else if par.contains(max) {
                free
            } else {
                free / 2.0
            }
        };
        let tx = part("xMin", "xMax", w - v[2] * s);
        let ty = part("YMin", "YMax", h - v[3] * s);
        Mat([s, 0.0, 0.0, s, tx - v[0] * s, ty - v[1] * s])
    }
}

fn initial(current: Color) -> Pres {
    Pres {
        fill: Paint::Color(Color::BLACK),
        stroke: Paint::None,
        stroke_width: 1.0,
        cap: Cap::Butt,
        join: Join::Miter,
        miter: 4.0,
        dash: Vec::new(),
        dash_offset: 0.0,
        evenodd: false,
        clip_evenodd: false,
        fill_opacity: 1.0,
        stroke_opacity: 1.0,
        visible: true,
        current,
        text: text::Type::default(),
    }
}

/// [x, y, largura, altura] de um conjunto de polilinhas.
fn bounds(shape: &[Poly]) -> [f32; 4] {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (x, y) in shape.iter().flat_map(|s| &s.0) {
        (x0, y0) = (x0.min(*x), y0.min(*y));
        (x1, y1) = (x1.max(*x), y1.max(*y));
    }
    if x1 < x0 {
        return [0.0; 4];
    }
    [x0, y0, x1 - x0, y1 - y0]
}

/// Ids que o desenho de `root` usa de fora dele (`<use href="#icone">`,
/// `fill="url(#g)"`), para quem guarda desenhos prontos saber do que
/// dependem.
pub fn external_refs(doc: &Document, root: NodeId) -> bool {
    doc.descendants(root).any(|n| {
        doc.element(n)
            .is_some_and(|e| &*e.tag == "use" && (href(e).is_some() || outside(e).is_some()))
    })
}

/// Desenha o elemento `<svg>` `root` em `w` × `h` px. `color` é o
/// `currentColor` herdado do documento.
pub fn rasterize(doc: &Document, root: NodeId, w: u32, h: u32, color: Color) -> Image {
    rasterize_with(doc, root, w, h, None, color, None, None)
}

/// Como [`rasterize`], com o CSS da página: além dos elementos do desenho, os
/// ancestrais do `<svg>` contam para o que é herdado (`fill`, `stroke`...), e
/// com as fontes dela. `size` é o tamanho da caixa em px CSS (`None`: o
/// declarado no `<svg>`).
#[allow(clippy::too_many_arguments)]
pub fn rasterize_with<'a>(
    doc: &'a Document,
    root: NodeId,
    w: u32,
    h: u32,
    size: Option<(f32, f32)>,
    color: Color,
    css: Option<CssOf<'a>>,
    text: Option<&'a dyn TextMeasurer>,
) -> Image {
    let (w, h) = (w.clamp(1, 4096), h.clamp(1, 4096));
    let Some(re) = doc.element(root) else {
        return Image::default();
    };
    // Sem `viewBox`, as unidades são px CSS da caixa.
    let num = |k: &str| {
        at(re, k)
            .filter(|v| !v.contains('%'))
            .and_then(|v| len(v, 0.0))
    };
    let mut ctx = Ctx {
        doc,
        css,
        text,
        ids: OnceCell::new(),
        view: (w as f32, h as f32),
        depth: 0,
        tiles: 0,
    };
    let (mut base, view) = ctx.view_box(re, w as f32, h as f32);
    ctx.view = view;
    if at(re, "viewBox").is_none() {
        let (vw, vh) = size.unwrap_or_else(|| {
            (
                num("width").unwrap_or(w as f32),
                num("height").unwrap_or(h as f32),
            )
        });
        let s = (w as f32 / vw.max(1e-3)).min(h as f32 / vh.max(1e-3));
        base = Mat([s, 0.0, 0.0, s, 0.0, 0.0]);
        ctx.view = (vw, vh);
    }

    let mut pres = initial(color);
    if css.is_some() {
        let mut up = Vec::new();
        let mut cur = doc.parent(root);
        while let Some(p) = cur {
            up.push(p);
            cur = doc.parent(p);
        }
        for n in up.into_iter().rev() {
            if let Some(c) = css.and_then(|f| f(n)) {
                let mut own = Own {
                    opacity: 1.0,
                    clip: None,
                    shaped: false,
                    mask: None,
                    transform: Mat::ID,
                    hidden: false,
                };
                for (k, v) in c.props {
                    ctx.set(&mut pres, &mut own, k, v);
                }
            }
        }
    }
    let (mut p, _) = ctx.pres(root, re, &pres);
    if css.is_some() {
        p.current = color;
    }
    let mut surf = Surface::new(w as usize, h as usize);
    ctx.children(&mut surf, root, base, &p);

    Image {
        width: w,
        height: h,
        px: surf.pack(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::{GlyphOutline, LineMetrics, OutlineSeg};

    /// Cada letra é um quadrado cheio de meio em, no passo de um em.
    struct Blocks;

    impl TextMeasurer for Blocks {
        fn advance(&self, text: &str, font: &FontSpec) -> f32 {
            text.chars().count() as f32 * (font.size + font.letter_spacing)
        }
        fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
            LineMetrics {
                ascent: font.size,
                descent: 0.0,
                line_gap: 0.0,
            }
        }
        fn outlines(&self, text: &str, font: &FontSpec) -> Vec<GlyphOutline> {
            let s = font.size / 2.0;
            let glyph = |(i, c): (usize, char)| {
                (c != ' ').then(|| GlyphOutline {
                    x: i as f32 * (font.size + font.letter_spacing),
                    y: 0.0,
                    char: i as u32,
                    color: None,
                    segs: vec![
                        OutlineSeg::Move([0.0, 0.0]),
                        OutlineSeg::Line([s, 0.0]),
                        OutlineSeg::Line([s, -s]),
                        OutlineSeg::Line([0.0, -s]),
                        OutlineSeg::Close,
                    ],
                })
            };
            text.chars().enumerate().filter_map(glyph).collect()
        }
    }

    /// Colunas pintadas na linha `y` de um desenho de 40 × 20.
    fn row(body: &str, y: u32) -> String {
        let doc = rush_html::parse(&format!("<svg viewBox='0 0 40 20'>{body}</svg>"));
        let root = doc.find_element("svg").unwrap();
        let img = rasterize_with(&doc, root, 40, 20, None, Color::BLACK, None, Some(&Blocks));
        let dot = |x| if alpha(&img, x, y) > 128 { '#' } else { '.' };
        (0..40).map(dot).collect::<String>()
    }

    #[test]
    fn text_is_placed_aligned_and_spaced() {
        let at = |body: &str, y| {
            let r = row(body, y);
            r.trim_end_matches('.').to_string()
        };
        let t = "font-size=4";
        assert_eq!(at(&format!("<text x=2 y=10 {t}>ab</text>"), 9), "..##..##");
        assert_eq!(at(&format!("<text x=2 y=10 {t}>ab</text>"), 10), "");
        // Espaços das pontas somem; os do meio viram um.
        assert_eq!(
            at(&format!("<text y=10 {t}>\n a \n b </text>"), 9),
            "##......##"
        );
        let mid = format!("<text x=20 y=10 {t} text-anchor=middle>ab</text>");
        assert_eq!(at(&mid, 9), format!("{}##..##", ".".repeat(16)));
        let end = format!("<text x=20 y=10 {t} style='text-anchor:end'>ab</text>");
        assert_eq!(at(&end, 9), format!("{}##..##", ".".repeat(12)));
        // `tspan` continua a linha, ou recomeça onde mandar.
        let spans = format!("<text y=10 {t}>a<tspan dx=2>b</tspan><tspan x=20>c</tspan></text>");
        assert_eq!(at(&spans, 9), "##....##............##");
        let each = format!("<text x='0 10 20' y=10 {t}>abc</text>");
        assert_eq!(at(&each, 9), "##........##........##");
        let long = format!("<text y=10 {t} textLength=18>abc</text>");
        assert_eq!(at(&long, 9), "##.....##.....##");
        let top = format!("<text y=10 {t} dominant-baseline=hanging>a</text>");
        assert_eq!(at(&top, 12), "##");
        // Tamanhos fora da faixa das fontes: mesma figura, só escala.
        let big = "<g transform='scale(.01)'><text x=200 y=1000 font-size=400>ab</text></g>";
        assert_eq!(at(big, 9), "..##..##");
    }

    fn svg(markup: &str, w: u32, h: u32) -> Image {
        let doc = rush_html::parse(markup);
        let root = doc.find_element("svg").unwrap();
        rasterize(&doc, root, w, h, Color::rgb(255, 0, 0))
    }

    fn alpha(img: &Image, x: u32, y: u32) -> u32 {
        img.px[(y * img.width + x) as usize] >> 24
    }

    /// Um desenho pequeno num quadro grande guarda (e percorre) só a janela
    /// dele; quando ela cresce para os lados, nada se perde.
    #[test]
    fn a_small_drawing_on_a_big_canvas_holds_only_its_window() {
        let square = |x: f32, y: f32| vec![(x, y), (x + 4.0, y), (x + 4.0, y + 4.0), (x, y + 4.0)];
        let spots = [
            (500, 500),
            (700, 480),
            (100, 900),
            (996, 0),
            (0, 996),
            (3, 3),
        ];
        let mut s = Surface::new(1000, 1000);
        for (n, (x, y)) in spots.into_iter().enumerate() {
            let p = square(x as f32, y as f32);
            let red = Shader::Solid([1.0, 0.0, 0.0, 1.0]);
            s.fill(std::iter::once(&p[..]), false, &red, 1.0);
            if n == 0 {
                assert_eq!(s.held(), 16);
            }
            let img = s.pack();
            assert_eq!(img.iter().filter(|p| **p != 0).count(), 16 * (n + 1));
            for (x, y) in &spots[..=n] {
                assert_eq!(img[(y + 3) * 1000 + x + 3], 0xffff_0000);
            }
        }
        // Uma camada pequena, com máscara, composta fora da janela.
        let mut top = Surface::new(1000, 1000);
        let p = square(200.0, 20.0);
        top.fill(
            std::iter::once(&p[..]),
            false,
            &Shader::Solid([1.0; 4]),
            1.0,
        );
        let mut half = Surface::new(1000, 1000);
        let p = square(202.0, 20.0);
        half.fill(
            std::iter::once(&p[..]),
            false,
            &Shader::Solid([1.0; 4]),
            1.0,
        );
        top.mask(&half, false);
        let mut s = Surface::new(1000, 1000);
        s.compose(&top, 0.5);
        assert_eq!(s.held(), 16);
        assert_eq!(
            s.pack()[20 * 1000 + 200..][..5],
            [0, 0, 0x8080_8080, 0x8080_8080, 0]
        );
    }

    #[test]
    fn parses_compact_numbers_and_arc_flags() {
        let p = parse_path("M0 0L10-5.5.5.5zM1,1a1 1 0 011 1", 0.25);
        assert_eq!(p[0].0[1], (10.0, -5.5));
        assert_eq!(p[0].0[2], (0.5, 0.5));
        assert!(p[0].1, "fechado");
        assert!((p[1].0.last().unwrap().0 - 2.0).abs() < 1e-3);
    }

    #[test]
    fn fills_rect_and_circle() {
        let img = svg(
            r##"<svg viewBox="0 0 10 10"><rect x="0" y="0" width="5" height="10" fill="#00f"/><circle cx="7.5" cy="5" r="2"/></svg>"##,
            10,
            10,
        );
        assert_eq!(alpha(&img, 2, 5), 255);
        assert_eq!(img.px[5 * 10 + 2] & 0xff, 255, "azul");
        assert_eq!(alpha(&img, 7, 5), 255, "círculo preto");
        assert_eq!(alpha(&img, 9, 0), 0, "fora");
    }

    #[test]
    fn lucide_icon_strokes_with_current_color() {
        let img = svg(
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5 12h14"/></svg>"#,
            24,
            24,
        );
        let p = img.px[12 * 24 + 12];
        assert_eq!(p >> 24, 255);
        assert_eq!((p >> 16) & 0xff, 255, "vermelho (currentColor)");
        assert_eq!(alpha(&img, 12, 6), 0, "sem preenchimento");
    }

    fn rgb(img: &Image, x: u32, y: u32) -> (u32, u32, u32) {
        let p = img.px[(y * img.width + x) as usize];
        ((p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff)
    }

    #[test]
    fn use_draws_symbols_from_elsewhere_in_the_document() {
        let doc = rush_html::parse(
            r##"<svg style="display:none"><symbol id="i" viewBox="0 0 10 10"><rect width="5" height="10"/></symbol></svg>
            <svg id="alvo" fill="#0f0"><use href="#i"/></svg>"##,
        );
        let root = doc
            .descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).is_some_and(|e| e.id() == Some("alvo")))
            .unwrap();
        let img = rasterize(&doc, root, 20, 20, Color::BLACK);
        assert_eq!(rgb(&img, 4, 10), (0, 255, 0), "herda o `fill` do uso");
        assert_eq!(alpha(&img, 15, 10), 0);
    }

    #[test]
    fn linear_gradient_and_missing_reference() {
        let img = svg(
            r##"<svg viewBox="0 0 20 10"><defs><linearGradient id="g"><stop offset="0" stop-color="#f00"/><stop offset="1" stop-color="#00f"/></linearGradient></defs>
            <rect width="20" height="5" fill="url(#g)"/><rect y="5" width="20" height="5" fill="url(#nada)"/></svg>"##,
            20,
            10,
        );
        let (a, b) = (rgb(&img, 1, 2), rgb(&img, 18, 2));
        assert!(a.0 > 220 && a.2 < 40, "{a:?}");
        assert!(b.2 > 220 && b.0 < 40, "{b:?}");
        assert_eq!(alpha(&img, 10, 7), 0, "referência perdida não pinta");
    }

    #[test]
    fn pattern_repeats_its_content() {
        // Metade esquerda de cada ladrilho de 4 px.
        let img = svg(
            "<svg viewBox='0 0 16 8'><defs><pattern id=p patternUnits=userSpaceOnUse width=4 height=4>\
             <rect width=2 height=4 fill='#f00'/></pattern></defs>\
             <rect width='100%' height='100%' fill='url(#p)'/></svg>",
            16,
            8,
        );
        assert_eq!(rgb(&img, 0, 0), (255, 0, 0));
        assert_eq!(alpha(&img, 3, 5), 0);
        assert_eq!(rgb(&img, 9, 7), (255, 0, 0));
        // `objectBoundingBox`: 2 colunas, conteúdo pelo `viewBox`.
        let img = svg(
            "<svg viewBox='0 0 16 8'><pattern id=a viewBox='0 0 2 1'><path d='M0 0h1v1H0z' fill='lime'/>\
             </pattern><pattern id=p href='#a' width='.5' height='1'/>\
             <rect width=16 height=8 fill='url(#p)'/></svg>",
            16,
            8,
        );
        assert_eq!(rgb(&img, 2, 4), (0, 255, 0));
        assert_eq!(alpha(&img, 6, 4), 0);
        assert_eq!(rgb(&img, 10, 4), (0, 255, 0));
        // Padrão que usa a si mesmo não trava.
        svg(
            "<svg viewBox='0 0 8 8'><pattern id=p width=1 height=1><rect width=8 height=8 fill='url(#p)'/>\
             </pattern><rect width=8 height=8 fill='url(#p)'/></svg>",
            8,
            8,
        );
    }

    #[test]
    fn clip_path_mask_and_group_opacity() {
        let img = svg(
            r##"<svg viewBox="0 0 20 20"><clipPath id="c"><rect width="10" height="20"/></clipPath>
            <mask id="m"><rect width="20" height="20" fill="#fff"/><circle cx="5" cy="5" r="3" fill="#000"/></mask>
            <g clip-path="url(#c)"><g mask="url(#m)"><rect width="20" height="20"/></g></g>
            <g opacity=".5"><rect x="12" width="4" height="4"/><rect x="12" width="4" height="4"/></g></svg>"##,
            20,
            20,
        );
        assert_eq!(alpha(&img, 5, 15), 255);
        assert_eq!(alpha(&img, 5, 5), 0, "furo da máscara");
        assert_eq!(alpha(&img, 15, 15), 0, "fora do recorte");
        assert!(
            (127..=128).contains(&alpha(&img, 13, 2)),
            "grupo uma vez só"
        );
    }

    #[test]
    fn image_is_fitted_and_works_inside_nested_masks() {
        // Metade esquerda vermelha, direita azul.
        set_image_opener(|h| {
            (h == "duas").then(|| Image {
                width: 2,
                height: 1,
                px: vec![0xffff_0000, 0xff00_00ff],
            })
        });
        let img = svg(
            r##"<svg viewBox="0 0 40 40"><image href="duas" x="0" y="0" width="40" height="40"/></svg>"##,
            40,
            40,
        );
        // Encaixada no meio: 40×20, com sobra em cima e embaixo.
        assert_eq!(alpha(&img, 20, 5), 0);
        assert_eq!(rgb(&img, 2, 20), (255, 0, 0));
        assert_eq!(rgb(&img, 37, 20), (0, 0, 255));
        let img = svg(
            r##"<svg viewBox="0 0 40 40"><image href="duas" width="40" height="40" preserveAspectRatio="none"/></svg>"##,
            40,
            40,
        );
        assert_eq!(rgb(&img, 2, 2), (255, 0, 0));
        // O anel de carregamento da Netflix: a máscara é um traço, ele mesmo
        // mascarado por uma figura.
        let img = svg(
            r##"<svg viewBox="0 0 40 40"><mask id="a"><mask id="b"><image href="duas" width="40" height="40" preserveAspectRatio="none"/></mask><rect width="40" height="40" fill="black"/><circle cx="20" cy="20" r="15" fill="black" stroke="white" stroke-width="6" mask="url(#b)"/></mask><circle cx="20" cy="20" r="20" fill="#0f0" mask="url(#a)"/></svg>"##,
            40,
            40,
        );
        assert_eq!(alpha(&img, 20, 20), 0);
        assert!(alpha(&img, 5, 20) > alpha(&img, 35, 20) && alpha(&img, 35, 20) > 5);
    }

    #[test]
    fn mask_content_inherits_from_its_place_in_the_document() {
        // O traço da máscara tem a largura do `<svg>`, não a de quem a usa.
        let img = svg(
            r##"<svg viewBox="0 0 40 40" stroke-width="12"><mask id="m"><path d="M0 20h40" stroke="#fff"/></mask><rect width="40" height="40" fill="#0f0" stroke-width="1" mask="url(#m)"/></svg>"##,
            40,
            40,
        );
        assert_eq!(alpha(&img, 20, 15), 255);
        assert_eq!(alpha(&img, 20, 25), 255);
        assert_eq!(alpha(&img, 20, 10), 0);
    }

    #[test]
    fn css_props_override_attributes_and_inherit_from_outside() {
        let doc = rush_html::parse(
            "<div><svg viewBox='0 0 10 10'><rect width=5 height=10 fill=red></rect><path d='M5 0h5v10h-5z'></path></svg></div>",
        );
        let root = doc.find_element("svg").unwrap();
        let blue = vec![("fill".into(), parse_value("#00f").into_boxed_slice())];
        let green = vec![("fill".into(), parse_value("#0f0").into_boxed_slice())];
        let css = |n: NodeId| {
            Some(NodeCss {
                props: match doc.tag(n) {
                    Some("div") => &blue,
                    Some("rect") => &green,
                    _ => &[],
                },
                color: Color::BLACK,
                font: FontSpec::new(16.0),
                hidden: false,
                invisible: false,
                opacity: 1.0,
                transform: None,
                clip: None,
                clip_shape: None,
            })
        };
        let img = rasterize_with(&doc, root, 10, 10, None, Color::BLACK, Some(&css), None);
        assert_eq!(rgb(&img, 2, 5), (0, 255, 0));
        assert_eq!(rgb(&img, 7, 5), (0, 0, 255));
    }

    #[test]
    fn use_draws_from_another_file() {
        let sprite = rush_html::parse(
            r##"<svg><linearGradient id="g"><stop stop-color="#00f"/></linearGradient>
            <symbol id="a" viewBox="0 0 2 2"><path d="M0 0h1v2h-1z"/><path fill="url(#g)" d="M1 0h1v2h-1z"/></symbol></svg>"##,
        );
        let mut doc = rush_html::parse(
            r##"<style></style><svg fill="#f00"><use href="s.svg#a"/></svg><b id="a"></b>"##,
        );
        let root = doc.find_element("svg").unwrap();
        let draw = |doc: &Document| rasterize(doc, root, 10, 10, Color::BLACK);
        assert_eq!(alpha(&draw(&doc), 2, 5), 0, "ainda não chegou");
        doc.set_resource("s.svg", sprite.into(), &[root]);
        let img = draw(&doc);
        assert_eq!(rgb(&img, 2, 5), (255, 0, 0), "herda do <use>");
        assert_eq!(rgb(&img, 7, 5), (0, 0, 255), "os id são os do arquivo");
    }

    #[test]
    fn miter_corners_and_dashes() {
        let img = svg(
            r##"<svg viewBox="0 0 20 20"><rect x="4" y="4" width="12" height="12" fill="none" stroke="#000" stroke-width="4"/></svg>"##,
            20,
            20,
        );
        assert_eq!(alpha(&img, 2, 2), 255, "canto vivo");
        let img = svg(
            r##"<svg viewBox="0 0 20 20"><path d="M0 10h20" stroke="#000" stroke-width="2" stroke-dasharray="5"/></svg>"##,
            20,
            20,
        );
        assert_eq!(
            (alpha(&img, 2, 10), alpha(&img, 7, 10), alpha(&img, 12, 10)),
            (255, 0, 255)
        );
    }
}
