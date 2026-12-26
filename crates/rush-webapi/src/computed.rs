//! `getComputedStyle`: lê o estilo calculado pelo `rush-style` e serializa
//! como o Chrome (`rgb(...)`, `16px`, `400`...). As propriedades que o motor
//! não guarda nesse formato (e as personalizadas, `--x`) saem da cascata:
//! ver [`crate::resolved`].
//!
//! Os estilos são os do layout síncrono (`geom::sync_styles`): chamar
//! `getComputedStyle` depois de mudar um elemento só recalcula o que a
//! mudança alcança.

use rush_css::{property_names, PseudoElement};
use rush_dom::NodeId;
use rush_gfx::Color;
use rush_js::{Runtime, Value};
use rush_style::anim::{self, AnimValue, Prop};
use rush_style::{
    ComputedStyle, Display, Fit, Float, Len, LineHeight, Position, StyleContext, TextAlign,
    TextTransform, WhiteSpace,
};

use crate::dom::{arg, js_str, str_arg, R};
use crate::resolved::{self, Target as Style, Units};
use crate::state::{with, State};
use crate::style_decl;
use crate::wrap::{node_of, TAG_COMPUTED};

/// `getComputedStyle(el, pseudo)` (instalado como `N.computedStyle` e
/// exposto pelo prelúdio).
pub(crate) fn get_computed_style(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(id) = node_of(rt, arg(args, 0)) else {
        return Err(rt.type_error(
            "Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'.",
        ));
    };
    let pseudo = match arg(args, 1) {
        Value::Undefined | Value::Null => 0,
        v => pseudo_code(&crate::dom::to_str(rt, v)?),
    };
    let proto = with(|s| s.computed_proto.map(|r| rt.rooted(r)));
    Ok(rt.new_host_object(TAG_COMPUTED, pseudo << 32 | id.0 as u64, proto))
}

const PSEUDOS: [(&str, PseudoElement); 8] = [
    ("before", PseudoElement::Before),
    ("after", PseudoElement::After),
    ("marker", PseudoElement::Marker),
    ("placeholder", PseudoElement::Placeholder),
    ("selection", PseudoElement::Selection),
    ("first-line", PseudoElement::FirstLine),
    ("first-letter", PseudoElement::FirstLetter),
    ("backdrop", PseudoElement::Backdrop),
];

/// 0 = o próprio elemento; senão, a posição (a partir de 1) em [`PSEUDOS`];
/// o que não existe não tem estilo ([`NO_PSEUDO`]).
fn pseudo_code(p: &str) -> u64 {
    if !p.starts_with(':') {
        return 0;
    }
    let name = p.trim_start_matches(':').to_ascii_lowercase();
    PSEUDOS
        .iter()
        .position(|(n, _)| *n == name)
        .map_or(NO_PSEUDO, |i| i as u64 + 1)
}

const NO_PSEUDO: u64 = 255;

/// O alvo do objeto; `None` para um pseudo-elemento que não existe.
fn this_computed(rt: &mut Runtime, this: Value) -> Result<Option<Style>, Value> {
    match rt.host_data(this) {
        Some((TAG_COMPUTED, data)) => {
            let id = NodeId(data as u32);
            Ok(match data >> 32 {
                0 => Some(Style { id, pseudo: None }),
                NO_PSEUDO => None,
                p => Some(Style {
                    id,
                    pseudo: PSEUDOS.get(p as usize - 1).map(|x| x.1),
                }),
            })
        }
        _ => Err(rt.type_error("Illegal invocation")),
    }
}

/// Garante os estilos calculados do documento atual (só o que mudou desde o
/// último cálculo é refeito; são os mesmos do layout síncrono).
pub(crate) fn ensure_styles(s: &mut State) {
    crate::sheets::ensure(s);
    let ctx = context(s);
    crate::geom::sync_styles(s, &ctx);
}

pub(crate) fn context(s: &State) -> StyleContext {
    StyleContext {
        viewport_w: s.viewport.0,
        viewport_h: s.viewport.1,
        dark: s.dark,
    }
}

/// Estilo calculado de um elemento, dentro ou fora de um `display: none`.
fn style_at(s: &State, id: NodeId) -> Option<&ComputedStyle> {
    let c = s.sync_styles.as_deref()?;
    c.hidden.get(id).or_else(|| c.styles.get(id))
}

/// Número com 6 algarismos significativos, como o Chrome.
pub(crate) fn num(v: f32) -> String {
    if !v.is_finite() || v == 0.0 {
        return "0".into();
    }
    let whole = v.abs().log10().floor() as i32 + 1;
    let places = (6 - whole.max(0)).clamp(0, 6) as usize;
    let t = format!("{v:.places$}");
    let t = if t.contains('.') {
        t.trim_end_matches('0').trim_end_matches('.')
    } else {
        &t
    };
    if t == "-0" { "0" } else { t }.to_string()
}

pub(crate) fn px(v: f32) -> String {
    num(v) + "px"
}

pub(crate) fn color(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        // Duas casas, ou três quando duas dariam outra cor (CSSOM § 6.7.2).
        let round = |k: f32| (c.a as f32 / 255.0 * k).round() / k;
        let two = round(100.0);
        let a = if (two * 255.0).round() == c.a as f32 {
            two
        } else {
            round(1000.0)
        };
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, num(a))
    }
}

pub(crate) fn len(l: Len, base: f32) -> String {
    match l {
        Len::Auto => "auto".into(),
        Len::Fit(k) => match k {
            Fit::Content => "fit-content",
            Fit::Min => "min-content",
            Fit::Max => "max-content",
            Fit::Stretch => "stretch",
        }
        .into(),
        Len::Px(v) => px(v),
        Len::Pct(p) if base > 0.0 => px(base * p / 100.0),
        Len::Pct(p) => format!("{}%", num(p)),
        Len::Calc(a, p) if base > 0.0 => px(a + base * p / 100.0),
        Len::Calc(a, p) if a < 0.0 => format!("calc({}% - {})", num(p), px(-a)),
        Len::Calc(a, p) => format!("calc({}% + {})", num(p), px(a)),
        Len::Expr(_) => px(l.or_zero(base)),
    }
}

fn display(d: Display) -> &'static str {
    match d {
        Display::None => "none",
        Display::Inline => "inline",
        Display::Block => "block",
        Display::InlineBlock => "inline-block",
        Display::ListItem => "list-item",
        Display::Table => "table",
        Display::TableRowGroup => "table-row-group",
        Display::TableRow => "table-row",
        Display::TableCell => "table-cell",
        Display::Flex => "flex",
        Display::InlineFlex => "inline-flex",
        Display::Grid => "grid",
        Display::InlineGrid => "inline-grid",
        Display::Contents => "contents",
    }
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

/// Bordas e espaçamento que o `width`/`height` usado não conta.
fn edge_sum(st: &ComputedStyle, a: usize, b: usize, base: f32) -> f32 {
    if st.border_box {
        return 0.0;
    }
    let one = |i: usize| {
        let border = if st.border_style[i].on() {
            st.border_width[i]
        } else {
            0.0
        };
        border
            + match st.padding[i] {
                Len::Px(v) => v,
                Len::Pct(p) => base * p / 100.0,
                Len::Calc(v, p) => v + base * p / 100.0,
                _ => 0.0,
            }
    };
    one(a) + one(b)
}

/// Valor usado de `top`/`right`/`bottom`/`left` automáticos numa caixa
/// posicionada (CSSOM § 9).
fn used_inset(s: &State, id: NodeId, st: &ComputedStyle, i: usize) -> Option<String> {
    if !matches!(st.inset[i], Len::Auto) || st.display == Display::None {
        return None;
    }
    match st.position {
        Position::Static | Position::Sticky => None,
        Position::Relative => Some(match st.inset[(i + 2) % 4] {
            Len::Px(v) => px(-v),
            Len::Auto => "0px".into(),
            _ => return None,
        }),
        Position::Absolute | Position::Fixed => {
            let b = crate::geom::rect_in(s, id)?;
            let styles = s.styles()?;
            let holder = std::iter::successors(s.doc.parent(id), |&p| s.doc.parent(p))
                .filter(|_| st.position == Position::Absolute)
                .find_map(|a| {
                    let p = styles.get(a)?;
                    (p.position != Position::Static).then_some((a, p))
                });
            // Borda interna do bloco que contém: `[topo, direita, base, esquerda]`.
            let edges = match holder {
                Some((a, p)) => {
                    let r = crate::geom::rect_in(s, a)?;
                    let bw = |k: usize| {
                        if p.border_style[k].on() {
                            p.border_width[k]
                        } else {
                            0.0
                        }
                    };
                    [
                        r.y + bw(0),
                        r.x + r.w - bw(1),
                        r.y + r.h - bw(2),
                        r.x + bw(3),
                    ]
                }
                None => [0.0, s.viewport.0, s.viewport.1, 0.0],
            };
            let margin = match st.margin[i] {
                Len::Px(v) => v,
                _ => 0.0,
            };
            Some(px(match i {
                0 => b.y - edges[0],
                1 => edges[1] - (b.x + b.w),
                2 => edges[2] - (b.y + b.h),
                _ => b.x - edges[3],
            } - margin))
        }
    }
}

/// Largura do conteúdo do pai (a base das porcentagens).
fn content_width(s: &State, id: NodeId) -> Option<f32> {
    let p = s.doc.parent(id)?;
    let b = crate::geom::rect_in(s, p)?;
    let st = s.styles()?.get(p)?;
    Some(b.w - inner_edge(st, 1) - inner_edge(st, 3))
}

/// Borda e espaçamento em px de um lado.
fn inner_edge(st: &ComputedStyle, i: usize) -> f32 {
    let border = if st.border_style[i].on() {
        st.border_width[i]
    } else {
        0.0
    };
    border + st.padding[i].or_zero(0.0)
}

/// Margem usada: `auto` num bloco é o espaço que sobra no pai.
fn used_margin(s: &State, id: NodeId, st: &ComputedStyle, i: usize) -> Option<String> {
    if !matches!(st.margin[i], Len::Auto) {
        return None;
    }
    let b = crate::geom::rect_in(s, id)?;
    let p = s.doc.parent(id)?;
    let (pb, ps) = (crate::geom::rect_in(s, p)?, s.styles()?.get(p)?);
    let flow = !matches!(st.position, Position::Absolute | Position::Fixed)
        && st.float == Float::None
        && !matches!(st.display, Display::Inline | Display::InlineBlock);
    Some(px(match i {
        1 if flow => pb.x + pb.w - inner_edge(ps, 1) - (b.x + b.w),
        3 if flow => b.x - (pb.x + inner_edge(ps, 3)),
        _ => 0.0,
    }
    .max(0.0)))
}

/// Trilhas usadas de uma grade: `[nome] 100px 20px`.
fn used_tracks(s: &State, id: NodeId, st: &ComputedStyle, rows: bool) -> Option<String> {
    let spec = if rows { &st.grid_rows } else { &st.grid_cols };
    if !st.display.is_grid() || spec.as_ref().is_some_and(|g| g.subgrid) {
        return None;
    }
    let g = s.grids.get(&id)?;
    let (tracks, names) = if rows {
        (&g.rows, &g.row_names)
    } else {
        (&g.cols, &g.col_names)
    };
    let mut out: Vec<String> = Vec::with_capacity(tracks.len());
    for i in 0..=tracks.len() {
        let here = names.iter().filter(|n| n.0 == i).map(|n| &*n.1);
        let here = here.collect::<Vec<_>>().join(" ");
        if !here.is_empty() {
            out.push(format!("[{here}]"));
        }
        out.extend(tracks.get(i).map(|t| px(t.1)));
    }
    (!tracks.is_empty()).then(|| out.join(" "))
}

/// `min-width: auto` só existe em itens flexíveis e de grade; fora deles o
/// Chrome responde `0px`.
fn used_min(l: Len, item: bool) -> String {
    match l {
        Len::Auto if item => "auto".into(),
        Len::Auto => "0px".into(),
        l => len(l, 0.0),
    }
}

/// `holder` é um contêiner flex ou de grade: os filhos são itens dele.
fn is_item(s: &State, holder: Option<NodeId>) -> bool {
    holder.and_then(|p| style_at(s, p)).is_some_and(|p| {
        matches!(
            p.display,
            Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid
        )
    })
}

/// `display` calculado: flutuantes, posicionados e itens de flex e de grade
/// viram bloco (CSS Display § 2.7).
fn used_display(s: &mut State, t: Style, st: &ComputedStyle) -> String {
    let control = t.pseudo.is_none()
        && s.doc.element(t.id).is_some_and(|e| {
            matches!(
                &*e.tag,
                "button" | "img" | "svg" | "video" | "canvas" | "iframe"
            )
        });
    let mut d = st.display;
    if control && d != Display::None && !resolved::author_sets(s, t, "display") {
        d = if s.doc.is_tag(t.id, "button") {
            Display::InlineBlock
        } else {
            Display::Inline
        };
    }
    let holder = if t.pseudo.is_some() {
        Some(t.id)
    } else {
        s.doc.parent(t.id)
    };
    let item = is_item(s, holder);
    if item
        || st.float != Float::None
        || matches!(st.position, Position::Absolute | Position::Fixed)
        || Some(t.id) == s.doc.document_element()
    {
        d = match d {
            Display::Inline | Display::InlineBlock => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            d => d,
        };
    }
    display(d).into()
}

/// Valor de uma propriedade que o `ComputedStyle` modela.
fn modeled(s: &State, id: NodeId, st: &ComputedStyle, name: &str) -> Option<String> {
    // Um item de flex ou grade tem caixa de bloco mesmo com `inline`.
    let item = is_item(s, s.doc.parent(id));
    let inline = st.display == Display::Inline && !item;
    let size = || crate::geom::untransformed(s, id).unwrap_or_default();
    let bx = crate::geom::rect_in(s, id);
    let parent_w = content_width(s, id).unwrap_or(if bx.is_some() { s.viewport.0 } else { 0.0 });
    let side = |pfx: &str, sfx: &str| -> Option<usize> {
        let rest = name.strip_prefix(pfx)?.strip_suffix(sfx)?;
        SIDES.iter().position(|x| *x == rest)
    };
    Some(match name {
        "transform-origin" if bx.is_some() => {
            let [w, h] = size();
            let at = |l: Len, base: f32| px(l.or_zero(base));
            format!(
                "{} {}",
                at(st.transform_origin[0], w),
                at(st.transform_origin[1], h)
            )
        }
        "container-type" | "container-name" => {
            let c = st.ext.as_ref().and_then(|e| e.container.as_ref());
            let names = c.map_or(&[][..], |c| &c.names);
            match c.map_or(0, |c| c.kind) {
                _ if name == "container-name" && names.is_empty() => "none".into(),
                _ if name == "container-name" => names.join(" "),
                0 => "normal".into(),
                1 => "inline-size".into(),
                _ => "size".into(),
            }
        }
        "position" => match st.position {
            Position::Static => "static",
            Position::Relative => "relative",
            Position::Absolute => "absolute",
            Position::Fixed => "fixed",
            Position::Sticky => "sticky",
        }
        .into(),
        "visibility" => if st.visible { "visible" } else { "hidden" }.into(),
        "opacity" => num(st.opacity),
        "color" => color(st.color),
        "background-color" => color(st.background),
        "z-index" => st.z_index.map_or("auto".into(), |z| z.to_string()),
        "float" => match st.float {
            Float::None => "none",
            Float::Left => "left",
            Float::Right => "right",
        }
        .into(),
        "font-size" => px(st.font_size),
        "font-weight" => st.font_weight.to_string(),
        "font-stretch" | "font-width" => match st.font_variants.stretch {
            0 => "100%".into(),
            s => format!("{}%", s as f32 / 10.0),
        },
        "font-style" => if st.italic { "italic" } else { "normal" }.into(),
        "line-height" => match st.line_height {
            LineHeight::Normal => "normal".into(),
            LineHeight::Factor(f) => px(f * st.font_size),
            LineHeight::Px(v) => px(v),
        },
        "letter-spacing" => {
            if st.letter_spacing == 0.0 {
                "normal".into()
            } else {
                px(st.letter_spacing)
            }
        }
        "text-align" => match st.text_align {
            TextAlign::Start => "start",
            TextAlign::End => "end",
            TextAlign::Left => "left",
            TextAlign::Right => "right",
            TextAlign::Center => "center",
            TextAlign::Justify => "justify",
            TextAlign::BlockCenter => "-webkit-center",
        }
        .into(),
        "text-transform" => match st.text_transform {
            TextTransform::None => "none",
            TextTransform::Upper => "uppercase",
            TextTransform::Lower => "lowercase",
            TextTransform::Capitalize => "capitalize",
        }
        .into(),
        "white-space" => match st.white_space {
            WhiteSpace::Normal => "normal",
            WhiteSpace::NoWrap => "nowrap",
            WhiteSpace::Pre => "pre",
            WhiteSpace::PreWrap => "pre-wrap",
            WhiteSpace::PreLine => "pre-line",
        }
        .into(),
        "box-sizing" => if st.border_box {
            "border-box"
        } else {
            "content-box"
        }
        .into(),
        "width" | "height" => {
            let h = name == "height";
            match bx {
                Some(_) if !inline => {
                    let size = crate::geom::untransformed(s, id)?[usize::from(h)];
                    let (a, b) = if h { (0, 2) } else { (1, 3) };
                    px((size - edge_sum(st, a, b, parent_w)).max(0.0))
                }
                _ => len(if h { st.height } else { st.width }, 0.0),
            }
        }
        "grid-template-columns" | "grid-template-rows" => {
            bx?;
            used_tracks(s, id, st, name == "grid-template-rows")?
        }
        "min-width" => used_min(st.min_width, item),
        "max-width" => match st.max_width {
            Len::Auto => "none".into(),
            l => len(l, 0.0),
        },
        "min-height" => used_min(st.min_height, item),
        "max-height" => match st.max_height {
            Len::Auto => "none".into(),
            l => len(l, 0.0),
        },
        "flex-direction" => match (st.flex_column, st.flex_reverse) {
            (false, false) => "row",
            (false, true) => "row-reverse",
            (true, false) => "column",
            (true, true) => "column-reverse",
        }
        .into(),
        "flex-wrap" => if st.flex_wrap { "wrap" } else { "nowrap" }.into(),
        "flex-grow" => num(st.flex_grow),
        "flex-shrink" => num(st.flex_shrink),
        "flex-basis" => len(st.flex_basis, 0.0),
        "order" => st.order.to_string(),
        "transform" => {
            let Some(list) = &st.transform else {
                // Declarada, mas neutra (`scaleX(1)`): o motor só a anota.
                let neutral = st.ext().hints & 0b1000 != 0;
                let v = if neutral {
                    "matrix(1, 0, 0, 1, 0, 0)"
                } else {
                    "none"
                };
                return Some(v.into());
            };
            let [w, h] = size();
            let m = list.iter().fold(rush_gfx::Affine::IDENTITY, |m, f| {
                m.then(&f.to_affine(w, h))
            });
            let v = [m.a, m.b, m.c, m.d, m.e, m.f].map(num);
            format!("matrix({})", v.join(", "))
        }
        "top" | "right" | "bottom" | "left" => {
            let i = SIDES.iter().position(|x| *x == name).unwrap_or(0);
            used_inset(s, id, st, i).unwrap_or_else(|| {
                // Porcentagem só vira px na caixa posicionada.
                let base = match (st.position, i % 2) {
                    (Position::Static, _) => 0.0,
                    (_, 1) => parent_w,
                    _ => 0.0,
                };
                len(st.inset[i], base)
            })
        }
        _ => {
            if let Some(i) = side("margin-", "") {
                used_margin(s, id, st, i).unwrap_or_else(|| len(st.margin[i], parent_w))
            } else if let Some(i) = side("padding-", "") {
                len(st.padding[i], parent_w)
            } else if let Some(i) = side("border-", "-width") {
                px(if st.border_style[i].on() {
                    st.border_width[i]
                } else {
                    0.0
                })
            } else if let Some(i) = side("border-", "-color") {
                color(st.border_color[i].unwrap_or(st.color))
            } else {
                let i = ["top-left", "top-right", "bottom-right", "bottom-left"]
                    .iter()
                    .position(|c| {
                        name.strip_prefix("border-")
                            .and_then(|n| n.strip_suffix("-radius"))
                            == Some(*c)
                    })?;
                let (a, b) = (len(st.radius[i].0, 0.0), len(st.radius[i].1, 0.0));
                if a == b {
                    a
                } else {
                    format!("{a} {b}")
                }
            }
        }
    })
}

/// Valor final de `name` para o elemento `id`.
pub(crate) fn value(s: &mut State, id: NodeId, name: &str) -> String {
    ensure_styles(s);
    crate::geom::settle_containers(s, id);
    value_of(s, Style { id, pseudo: None }, &style_decl::norm_name(name))
}

/// Estilo calculado do alvo. `None` também dentro de um `display: none`
/// que [`crate::geom::hidden_style`] não calculou: a cascata responde.
fn style_of(s: &State, t: Style) -> Option<&ComputedStyle> {
    let c = s.sync_styles.as_deref()?;
    let hidden = c.hidden.get(t.id);
    let st = match hidden {
        Some(st) => st,
        None => c.styles.get(t.id)?,
    };
    if t.pseudo.is_none() {
        let known = hidden.is_some() || !rush_style::hidden::is_hidden(&s.doc, &c.styles, t.id);
        return known.then_some(st);
    }
    let p = st.pseudo.as_deref()?;
    match t.pseudo? {
        PseudoElement::Before => p.before.as_ref(),
        PseudoElement::After => p.after.as_ref(),
        PseudoElement::FirstLetter => p.first_letter.as_ref(),
        PseudoElement::Marker => p.marker.as_ref(),
        PseudoElement::Placeholder => p.placeholder.as_ref(),
        PseudoElement::Selection => p.selection.as_ref(),
        PseudoElement::Backdrop => p.backdrop.as_ref(),
        _ => None,
    }
}

/// A leitura depende do tamanho ou da posição da caixa.
fn needs_box(name: &str) -> bool {
    matches!(
        name,
        "width" | "height" | "top" | "right" | "bottom" | "left" | "transform" | "transform-origin"
    ) || name.starts_with("margin-")
        || name.starts_with("padding-")
        || name.starts_with("grid-template-")
}

/// Medidas e cor de que os comprimentos relativos dependem.
pub(crate) fn units(s: &mut State, t: Style, name: &str) -> Units {
    let root = s.doc.document_element();
    let rem = root
        .and_then(|r| s.styles()?.get(r))
        .map(|st| st.font_size / st.zoom())
        .unwrap_or(16.0);
    let known = style_of(s, t).map(|st| (st.font_size / st.zoom(), st.color));
    let (em, color) = known.unwrap_or_else(|| {
        // Subárvore escondida: a fonte e a cor também vêm da cascata.
        let base = if matches!(name, "font-size" | "color") {
            s.styles()
                .and_then(|x| x.get(t.id))
                .map(|x| (x.font_size / x.zoom(), x.color))
        } else {
            let size = value_of(s, t, "font-size");
            let c = rush_css::parse_value(&value_of(s, t, "color"));
            size.trim_end_matches("px")
                .parse()
                .ok()
                .zip(c.first().and_then(rush_css::parse_color))
        };
        base.unwrap_or((16.0, Color::BLACK))
    });
    Units {
        em,
        rem,
        vw: s.viewport.0,
        vh: s.viewport.1,
        color,
    }
}

/// Valor resolvido, com os estilos já em dia (ver [`ensure_styles`]).
pub(crate) fn value_of(s: &mut State, t: Style, name: &str) -> String {
    // Fora do documento não há estilo calculado (CSSOM: tudo vazio).
    if !s.doc.is_connected(t.id) || s.doc.element(t.id).is_none() {
        return String::new();
    }
    if name.starts_with("--") {
        return resolved::custom_text(s, t, name);
    }
    let name = match name {
        "word-wrap" => "overflow-wrap",
        "grid-row-gap" => "row-gap",
        "grid-column-gap" => "column-gap",
        "-webkit-user-select" => "user-select",
        "-webkit-appearance" => "appearance",
        "-webkit-transform" => "transform",
        "-webkit-transition" => "transition",
        "-webkit-filter" => "filter",
        "-webkit-backdrop-filter" => "backdrop-filter",
        "-webkit-background-clip" => "background-clip",
        "-webkit-mask-image" => "mask-image",
        n => n,
    };
    let ctx = context(s);
    let hidden = crate::geom::hidden_style(s, &ctx, t.id);
    let physical = resolved::physical(name, || style_of(s, t).is_some_and(|st| st.inh().rtl));
    if let Some(p) = physical {
        return value_of(s, t, &p);
    }
    if let Some(v) = resolved::shorthand(s, t, name) {
        return v;
    }
    if needs_box(name) && t.pseudo.is_none() && !hidden {
        s.geometry_used = true;
        crate::geom::box_in_sync(s, t.id);
    }
    let mut st = style_of(s, t).cloned();
    let shown = match &mut st {
        Some(st) if !s.anims.tracks.is_empty() => animated(s, t, st),
        _ => Vec::new(),
    };
    let u = units(s, t, name);
    let Some(st) = st else {
        return match name {
            // Pseudo-elemento sem caixa.
            "content" if t.pseudo.is_some() => match resolved::longhand(s, t, name, &u) {
                v if v == "normal" => "none".into(),
                v => v,
            },
            _ => resolved::longhand(s, t, name, &u),
        };
    };
    match name {
        "display" => return used_display(s, t, &st),
        "overflow-x" | "overflow-y" => return used_overflow(s, t, name, &u),
        "background-color" if st.background.a == 0 => return color(st.background),
        _ => {}
    }
    if let Some(i) = SIDES.iter().position(|x| {
        name.strip_prefix("border-")
            .and_then(|n| n.strip_suffix("-style"))
            == Some(x)
    }) {
        let v = resolved::longhand(s, t, name, &u);
        return match (st.border_style[i].on(), v.as_str()) {
            (true, "none" | "hidden" | "") => "solid".into(),
            _ => v,
        };
    }
    let id = t.id;
    let own = shown.iter().find(|(p, _)| p.css_names().contains(&name));
    let own = own.and_then(|(p, v)| crate::anim_text::text(*p, v));
    let own = own.map(|v| unzoomed(v, st.zoom()));
    if t.pseudo.is_some() && needs_box(name) && name != "transform" {
        // O layout não diz onde ficou a caixa de um pseudo-elemento.
        return own.unwrap_or_else(|| resolved::longhand(s, t, name, &u));
    }
    if let Some(v) = modeled(s, id, &st, name) {
        return unzoomed(v, st.zoom());
    }
    own.unwrap_or_else(|| resolved::longhand(s, t, name, &u))
}

/// Põe em `st`, o estilo de `t`, o que as animações mostram agora: as dele
/// e as de quem está acima, no que ele herda.
fn animated(s: &State, t: Style, st: &mut ComputedStyle) -> Vec<(Prop, AnimValue)> {
    let mut out = Vec::new();
    if let Some(n) = crate::anims::key(t) {
        out = s.anims.shown(n, st, crate::geom::raw_size(s, n));
    }
    let mut up = match t.pseudo {
        Some(_) => Some(t.id),
        None => s.doc.flat_parent(t.id),
    };
    while let Some(n) = up {
        if s.anims.tracks.contains_key(&n) {
            if let Some(base) = s.styles().and_then(|x| x.get(n)) {
                for (p, v) in s.anims.shown(n, base, (0.0, 0.0)) {
                    // Com outro valor, o elemento tem o seu.
                    let same = || anim::read(p, st) == anim::read(p, base);
                    if anim::inherits(p) && !out.iter().any(|(q, _)| *q == p) && same() {
                        out.push((p, v));
                    }
                }
            }
        }
        up = s.doc.flat_parent(n);
    }
    for (p, v) in &out {
        anim::write(*p, st, v);
    }
    out
}

/// O texto de `v`, valor de `p` num quadro-chave de `id`, para a
/// propriedade `name`.
pub(crate) fn frame_text(
    s: &mut State,
    id: NodeId,
    (p, v): (Prop, &AnimValue),
    name: &str,
) -> String {
    if let Some(t) = crate::anim_text::text(p, v) {
        return t;
    }
    let t = crate::anims::target(id);
    let Some(mut st) = style_of(s, t).cloned() else {
        return String::new();
    };
    anim::write(p, &mut st, v);
    if let Some(t) = modeled(s, t.id, &st, name) {
        return t;
    }
    let u = units(s, t, name);
    resolved::longhand(s, t, name, &u)
}

/// As medidas do layout já têm o `zoom`; as que a página lê, não.
fn unzoomed(v: String, zoom: f32) -> String {
    if zoom == 1.0 {
        return v;
    }
    let mut parts = v.split("px").peekable();
    let mut out = String::with_capacity(v.len());
    while let Some(p) = parts.next() {
        if parts.peek().is_none() {
            out += p;
            break;
        }
        let digits = p.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-'));
        out += digits;
        match p[digits.len()..].parse::<f32>() {
            Ok(n) => out += &px(n / zoom),
            Err(_) => out += &p[digits.len()..],
        }
    }
    out
}

/// `visible` num eixo só vira `auto` (e `clip`, `hidden`) quando o outro
/// rola (CSS Overflow § 3).
fn used_overflow(s: &mut State, t: Style, name: &str, u: &Units) -> String {
    let v = resolved::longhand(s, t, name, u);
    let other = if name == "overflow-x" {
        "overflow-y"
    } else {
        "overflow-x"
    };
    let o = resolved::longhand(s, t, other, u);
    let scrolls = |v: &str| matches!(v, "hidden" | "auto" | "scroll" | "overlay");
    match v.as_str() {
        "visible" if scrolls(&o) => "auto".into(),
        "clip" if scrolls(&o) => "hidden".into(),
        "overlay" => "auto".into(),
        _ => v,
    }
}

fn prop_get(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_computed(rt, this)?;
    let i = match rt.callee_data() {
        Value::Number(n) => n as usize,
        _ => return Ok(Value::Undefined),
    };
    let name = property_names().get(i).copied().unwrap_or("");
    Ok(js_str(rt, &read(id, name)))
}

fn read(t: Option<Style>, name: &str) -> String {
    let Some(t) = t else {
        return String::new();
    };
    with(|s| {
        ensure_styles(s);
        crate::geom::settle_containers(s, t.id);
        value_of(s, t, &style_decl::norm_name(name))
    })
}

fn get_property_value(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_computed(rt, this)?;
    let name = str_arg(rt, args, 0)?;
    Ok(js_str(rt, &read(id, &name)))
}

fn ret_empty(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(js_str(rt, ""))
}

fn length(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Number(property_names().len() as f64))
}

fn item(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let i = crate::dom::num_arg(rt, args, 0)?;
    let name = if i >= 0.0 {
        property_names().get(i as usize).copied().unwrap_or("")
    } else {
        ""
    };
    Ok(js_str(rt, name))
}

/// `estilo[0]`: o nome da propriedade naquela posição.
pub(crate) const POSITIONS: rush_js::embed::ExoticOps = rush_js::embed::ExoticOps {
    len: |_, _| property_names().len() as u32,
    index: |rt, _, i| {
        let name = property_names().get(i as usize)?;
        Some(rt.new_string(name))
    },
    named: None,
    names: None,
};

fn read_only(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    Err(crate::dom::dom_err(
        rt,
        "NoModificationAllowedError",
        "Failed to execute 'setProperty' on 'CSSStyleDeclaration': These styles are computed, and therefore read-only.",
    ))
}

/// Protótipo dos objetos de `getComputedStyle`.
/// Borda e `padding` da caixa de `id` em px (topo, direita, base, esquerda).
pub(crate) fn insets(s: &mut State, id: NodeId) -> Option<([f32; 4], [f32; 4])> {
    let b = crate::geom::rect_in(s, id)?;
    ensure_styles(s);
    let base = s
        .doc
        .parent(id)
        .and_then(|p| crate::geom::rect_in(s, p))
        .map_or(b.w, |p| p.w);
    let st = s.styles()?.get(id)?;
    let pad = [0, 1, 2, 3].map(|i| match st.padding[i] {
        Len::Px(v) => v,
        Len::Pct(p) => base * p / 100.0,
        Len::Calc(v, p) => v + base * p / 100.0,
        _ => 0.0,
    });
    let border = [0, 1, 2, 3].map(|i| {
        if st.border_style[i].on() {
            st.border_width[i]
        } else {
            0.0
        }
    });
    Some((border, pad))
}

/// `contentBox(elemento)`: `[padding esquerdo, padding de cima, largura,
/// altura]` da caixa de conteúdo, ou `null` sem caixa.
pub(crate) fn content_box(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(id) = node_of(rt, arg(args, 0)) else {
        return Ok(Value::Null);
    };
    let v = with(|s| {
        let b = crate::geom::rect_in(s, id)?;
        let (border, pad) = insets(s, id)?;
        let w = b.w - pad[1] - pad[3] - border[1] - border[3];
        let h = b.h - pad[0] - pad[2] - border[0] - border[2];
        Some([pad[3], pad[0], w.max(0.0), h.max(0.0)])
    });
    Ok(match v {
        Some(v) => {
            let v = v.map(|x| Value::Number(x as f64));
            rt.new_array(&v)
        }
        None => Value::Null,
    })
}

pub(crate) fn install(rt: &mut Runtime, proto: Value) {
    for (i, name) in property_names().iter().enumerate() {
        let data = Value::Number(i as f64);
        let camel = style_decl::css_to_camel(name);
        rush_js::embed::define_accessor_data(rt, proto, &camel, prop_get, None, data);
        // `webkitLineClamp`: o mesmo que `WebkitLineClamp`.
        if let Some(rest) = camel.strip_prefix("Webkit") {
            let lower = format!("webkit{rest}");
            rush_js::embed::define_accessor_data(rt, proto, &lower, prop_get, None, data);
        }
        if name.contains('-') || *name == "float" {
            rush_js::embed::define_accessor_data(rt, proto, name, prop_get, None, data);
        }
    }
    rt.define_function(proto, "getPropertyValue", get_property_value, 1);
    rt.define_function(proto, "getPropertyPriority", ret_empty, 1);
    rt.define_function(proto, "item", item, 1);
    rt.define_function(proto, "setProperty", read_only, 2);
    rt.define_function(proto, "removeProperty", read_only, 1);
    rush_js::embed::define_accessor(rt, proto, "length", Some(length), None);
    rush_js::embed::define_accessor(rt, proto, "cssText", Some(ret_empty), None);
}
