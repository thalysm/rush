//! `getComputedStyle`: lê o estilo calculado pelo `rush-style` e serializa
//! como o Chrome (`rgb(...)`, `16px`, `400`...). Propriedades que o motor
//! não modela (e as personalizadas, `--x`) saem da cascata: a última
//! declaração das regras que casam com o elemento (ou o estilo inline),
//! herdando dos ancestrais quando a propriedade é herdada.
//!
//! Os estilos ficam em cache pela época do documento, das folhas e pela
//! janela: chamar `getComputedStyle` várias vezes sem mudar nada custa um
//! único cálculo de estilos.

use rush_css::Value as Css;
use rush_dom::{NodeData, NodeId};
use rush_gfx::Color;
use rush_js::{Runtime, Value};
use rush_style::{
    Align, ComputedStyle, Display, Float, Justify, Len, LineHeight, Position, StyleContext,
    TextAlign, TextTransform, WhiteSpace,
};

use crate::dom::{arg, js_str, str_arg, R};
use crate::state::{with, State};
use crate::style_decl::{self, PROPERTIES};
use crate::wrap::{node_of, TAG_COMPUTED};

/// `getComputedStyle(el, pseudo)` (instalado como `N.computedStyle` e
/// exposto pelo prelúdio).
pub(crate) fn get_computed_style(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(id) = node_of(rt, arg(args, 0)) else {
        return Err(rt.type_error(
            "Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'.",
        ));
    };
    let proto = with(|s| s.computed_proto.map(|r| rt.rooted(r)));
    Ok(rt.new_host_object(TAG_COMPUTED, id.0 as u64, proto))
}

fn this_computed(rt: &mut Runtime, this: Value) -> Result<NodeId, Value> {
    match rt.host_data(this) {
        Some((TAG_COMPUTED, id)) => Ok(NodeId(id as u32)),
        _ => Err(rt.type_error("Illegal invocation")),
    }
}

/// Garante os estilos calculados do documento atual no cache.
pub(crate) fn ensure_styles(s: &mut State) {
    crate::sheets::ensure(s);
    let key = [
        s.doc.epoch(),
        s.sheets_gen,
        ((s.viewport.0 as u64) << 32) | s.viewport.1 as u64 | (s.dark as u64) << 63,
    ];
    if s.computed.as_ref().is_some_and(|(k, _)| *k == key) {
        return;
    }
    let ctx = StyleContext {
        viewport_w: s.viewport.0,
        viewport_h: s.viewport.1,
        dark: s.dark,
    };
    let styles = rush_style::compute_styles(&s.doc, &s.sheets, &ctx);
    s.computed = Some((key, styles));
}

fn px(v: f32) -> String {
    let r = (v * 1000.0).round() / 1000.0;
    if r == r.trunc() {
        format!("{}px", r as i64)
    } else {
        format!("{r}px")
    }
}

fn num(v: f32) -> String {
    let r = (v * 1000.0).round() / 1000.0;
    if r == r.trunc() {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}

fn color(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        let a = (c.a as f32 / 255.0 * 100.0).round() / 100.0;
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, num(a))
    }
}

fn len(l: Len, base: f32) -> String {
    match l {
        Len::Auto => "auto".into(),
        Len::Fit => "fit-content".into(),
        Len::Px(v) => px(v),
        Len::Pct(p) if base > 0.0 => px(base * p / 100.0),
        Len::Pct(p) => format!("{}%", num(p)),
        Len::Calc(a, p) => px(a + base * p / 100.0),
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

fn align(a: Align) -> &'static str {
    match a {
        Align::Stretch => "normal",
        Align::Start => "flex-start",
        Align::End => "flex-end",
        Align::Center => "center",
    }
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

/// Bordas e espaçamento que o `width`/`height` usado não conta.
fn edge_sum(st: &ComputedStyle, a: usize, b: usize, base: f32) -> f32 {
    if st.border_box {
        return 0.0;
    }
    let one = |i: usize| {
        let border = if st.border_style[i] {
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
            let styles = &s.computed.as_ref()?.1;
            let holder = std::iter::successors(s.doc.parent(id), |&p| s.doc.parent(p))
                .filter(|_| st.position == Position::Absolute)
                .find_map(|a| {
                    let p = styles.get(a)?;
                    (p.position != Position::Static).then(|| (a, p))
                });
            // Borda interna do bloco que contém: `[topo, direita, base, esquerda]`.
            let edges = match holder {
                Some((a, p)) => {
                    let r = crate::geom::rect_in(s, a)?;
                    let bw = |k: usize| {
                        if p.border_style[k] {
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

/// Valor de uma propriedade que o `ComputedStyle` modela.
fn modeled(s: &State, id: NodeId, st: &ComputedStyle, name: &str) -> Option<String> {
    let bx = crate::geom::rect_in(s, id);
    let parent_w = s
        .doc
        .parent(id)
        .and_then(|p| crate::geom::rect_in(s, p))
        .map_or(s.viewport.0, |b| b.w);
    let side = |pfx: &str, sfx: &str| -> Option<usize> {
        let rest = name.strip_prefix(pfx)?.strip_suffix(sfx)?;
        SIDES.iter().position(|x| *x == rest)
    };
    Some(match name {
        "display" => display(st.display).into(),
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
            TextAlign::Left => "start",
            TextAlign::Right => "right",
            TextAlign::Center => "center",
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
        "overflow" | "overflow-x" | "overflow-y" => {
            let i = usize::from(name == "overflow-y");
            if st.overflow[i] { "hidden" } else { "visible" }.into()
        }
        "box-sizing" => if st.border_box {
            "border-box"
        } else {
            "content-box"
        }
        .into(),
        "width" => match bx {
            Some(b) if st.display != Display::Inline => px(b.w - edge_sum(st, 1, 3, parent_w)),
            _ => len(st.width, parent_w),
        },
        "height" => match bx {
            Some(b) if st.display != Display::Inline => px(b.h - edge_sum(st, 0, 2, parent_w)),
            _ => len(st.height, 0.0),
        },
        "min-width" => len(st.min_width, parent_w),
        "max-width" => match st.max_width {
            Len::Auto => "none".into(),
            l => len(l, parent_w),
        },
        "min-height" => len(st.min_height, 0.0),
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
        "flex-basis" => len(st.flex_basis, parent_w),
        "order" => st.order.to_string(),
        "justify-content" => match st.justify {
            Justify::Start => "normal",
            Justify::End => "flex-end",
            Justify::Center => "center",
            Justify::SpaceBetween => "space-between",
            Justify::SpaceAround => "space-around",
            Justify::SpaceEvenly => "space-evenly",
        }
        .into(),
        "align-items" => align(st.align_items).into(),
        "align-self" => st.align_self.map_or("auto", align).into(),
        "row-gap" => px(st.row_gap),
        "column-gap" => px(st.col_gap),
        "transform" => {
            if st.transform.is_none() {
                "none".into()
            } else {
                return None;
            }
        }
        "animation-name" => match &st.animation {
            Some(a) if !a.lists.names.is_empty() => a.lists.names.join(", "),
            _ => "none".into(),
        },
        "animation-duration" => match &st.animation {
            Some(a) if !a.lists.durations.is_empty() => a
                .lists
                .durations
                .iter()
                .map(|d| format!("{}s", num(*d / 1000.0)))
                .collect::<Vec<_>>()
                .join(", "),
            _ => "0s".into(),
        },
        "transition-duration" => match &st.transition {
            Some(t) if !t.durations.is_empty() => t
                .durations
                .iter()
                .map(|d| format!("{}s", num(*d / 1000.0)))
                .collect::<Vec<_>>()
                .join(", "),
            _ => "0s".into(),
        },
        "transition-property" => match &st.transition {
            Some(t) if !t.props.is_empty() => t.props.join(", "),
            _ => "all".into(),
        },
        "top" | "right" | "bottom" | "left" => {
            let i = SIDES.iter().position(|x| *x == name).unwrap_or(0);
            used_inset(s, id, st, i).unwrap_or_else(|| len(st.inset[i], parent_w))
        }
        _ => {
            if let Some(i) = side("margin-", "") {
                len(st.margin[i], parent_w)
            } else if let Some(i) = side("padding-", "") {
                len(st.padding[i], parent_w)
            } else if let Some(i) = side("border-", "-width") {
                px(if st.border_style[i] {
                    st.border_width[i]
                } else {
                    0.0
                })
            } else if let Some(i) = side("border-", "-color") {
                color(st.border_color[i].unwrap_or(st.color))
            } else {
                let i = side("border-", "-style")?;
                if st.border_style[i] { "solid" } else { "none" }.into()
            }
        }
    })
}

/// Propriedades herdadas (para a busca na cascata).
fn inherited(name: &str) -> bool {
    name.starts_with("--")
        || matches!(
            name,
            "font-family"
                | "cursor"
                | "direction"
                | "word-break"
                | "overflow-wrap"
                | "word-wrap"
                | "hyphens"
                | "quotes"
                | "list-style-type"
                | "color-scheme"
                | "text-rendering"
                | "-webkit-font-smoothing"
                | "font-variant"
                | "font-feature-settings"
                | "caret-color"
                | "pointer-events"
                | "user-select"
                | "-webkit-user-select"
                | "tab-size"
        )
}

/// Serializa um valor CSS já analisado (aproximado: espaços entre os
/// componentes, vírgula com espaço).
pub(crate) fn css_text(vals: &[Css]) -> String {
    let mut out = String::new();
    let mut prev_comma = true;
    for v in vals {
        let piece = match v {
            Css::Comma => {
                out.push_str(", ");
                prev_comma = true;
                continue;
            }
            Css::Slash => "/".to_string(),
            Css::Delim(c) => c.to_string(),
            Css::Ident(s) => s.to_string(),
            Css::Str(s) => format!("\"{s}\""),
            Css::Hash(h) => format!("#{h}"),
            Css::Url(u) => format!("url(\"{u}\")"),
            Css::Number(n) => num(*n),
            Css::Percent(p) => format!("{}%", num(*p)),
            Css::Dim(n, u) => format!("{}{u}", num(*n)),
            Css::Func(f, args) => format!("{f}({})", css_text(args)),
        };
        if !prev_comma && !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push_str(&piece);
        prev_comma = false;
    }
    out.trim().to_string()
}

/// Valor declarado para `name` no próprio elemento (inline ou regras que
/// casam; a última vence, `!important` antes).
fn declared(s: &State, id: NodeId, name: &str) -> Option<String> {
    let el = s.doc.element(id)?;
    if let Some(st) = el.attr("style") {
        if let Some((_, v, _)) = style_decl::parse(st)
            .into_iter()
            .rev()
            .find(|d| d.0 == name)
        {
            return Some(v);
        }
    }
    let env = rush_css::MediaEnv {
        width: s.viewport.0,
        height: s.viewport.1,
        dark: s.dark,
    };
    let mut best: Option<(bool, String)> = None;
    for sheet in &s.sheets {
        for rule in &sheet.rules {
            let Some(d) = rule.declarations.iter().rev().find(|d| &*d.name == name) else {
                continue;
            };
            if rule.media.as_ref().is_some_and(|m| !m.matches(&env)) {
                continue;
            }
            if !rule
                .selectors
                .iter()
                .any(|sel| rush_style::matches_selector(&s.doc, sel, id))
            {
                continue;
            }
            if best.as_ref().is_some_and(|b| b.0 && !d.important) {
                continue;
            }
            best = Some((d.important, css_text(&d.value)));
        }
    }
    best.map(|b| b.1)
}

fn cascaded(s: &State, id: NodeId, name: &str) -> Option<String> {
    let inh = inherited(name);
    let mut cur = Some(id);
    while let Some(n) = cur {
        if let Some(v) = declared(s, n, name) {
            if v != "inherit" {
                return Some(v);
            }
        } else if !inh {
            return None;
        }
        cur = s
            .doc
            .parent(n)
            .filter(|p| matches!(s.doc.data(*p), NodeData::Element(_)));
    }
    None
}

/// Valor final de `name` para o elemento `id`.
pub(crate) fn value(s: &mut State, id: NodeId, name: &str) -> String {
    let name = style_decl::norm_name(name);
    if !name.starts_with("--") {
        ensure_styles(s);
        let st = s.computed.as_ref().and_then(|(_, st)| st.get(id).cloned());
        if let Some(st) = st {
            if let Some(v) = modeled(s, id, &st, &name) {
                return v;
            }
        } else if name == "display" {
            // Sem estilo: fora da árvore de renderização.
            return "none".into();
        }
    }
    if let Some(v) = cascaded(s, id, &name) {
        return v;
    }
    default_for(&name).to_string()
}

fn default_for(name: &str) -> &'static str {
    if name.starts_with("--") {
        return "";
    }
    match name {
        "font-family" => "\"Times New Roman\"",
        "cursor" | "pointer-events" | "user-select" | "-webkit-user-select" | "touch-action" => {
            "auto"
        }
        "content" | "transform" | "filter" | "backdrop-filter" | "box-shadow" | "text-shadow"
        | "mask-image" | "background-image" | "clip-path" | "will-change" | "resize" => "none",
        "transition-timing-function" | "animation-timing-function" => "ease",
        "animation-play-state" => "running",
        "animation-iteration-count" => "1",
        "animation-fill-mode" | "animation-direction" => "normal",
        "text-decoration" | "text-decoration-line" => "none",
        "direction" => "ltr",
        "writing-mode" => "horizontal-tb",
        "scroll-behavior" | "overscroll-behavior" => "auto",
        "color-scheme" => "normal",
        "outline-style" | "border-style" => "none",
        "vertical-align" => "baseline",
        "object-fit" => "fill",
        "transform-origin" => "50% 50% 0px",
        _ => "",
    }
}

fn prop_get(rt: &mut Runtime, this: Value, _: &[Value]) -> R {
    let id = this_computed(rt, this)?;
    let i = match rt.callee_data() {
        Value::Number(n) => n as usize,
        _ => return Ok(Value::Undefined),
    };
    let name = PROPERTIES.get(i).copied().unwrap_or("");
    let v = with(|s| value(s, id, name));
    Ok(js_str(rt, &v))
}

fn get_property_value(rt: &mut Runtime, this: Value, args: &[Value]) -> R {
    let id = this_computed(rt, this)?;
    let name = str_arg(rt, args, 0)?;
    let v = with(|s| value(s, id, &name));
    Ok(js_str(rt, &v))
}

fn ret_empty(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(js_str(rt, ""))
}

fn length(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Number(PROPERTIES.len() as f64))
}

fn item(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let i = crate::dom::num_arg(rt, args, 0)?;
    let name = if i >= 0.0 {
        PROPERTIES.get(i as usize).copied().unwrap_or("")
    } else {
        ""
    };
    Ok(js_str(rt, name))
}

fn read_only(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    Err(crate::dom::dom_err(
        rt,
        "NoModificationAllowedError",
        "Failed to execute 'setProperty' on 'CSSStyleDeclaration': These styles are computed, and therefore read-only.",
    ))
}

/// Protótipo dos objetos de `getComputedStyle`.
/// `contentBox(elemento)`: `[padding esquerdo, padding de cima, largura,
/// altura]` da caixa de conteúdo, ou `null` sem caixa.
pub(crate) fn content_box(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(id) = node_of(rt, arg(args, 0)) else {
        return Ok(Value::Null);
    };
    let v = with(|s| {
        let b = crate::geom::rect_in(s, id)?;
        ensure_styles(s);
        let base = s
            .doc
            .parent(id)
            .and_then(|p| crate::geom::rect_in(s, p))
            .map_or(b.w, |p| p.w);
        let st = s.computed.as_ref()?.1.get(id)?;
        let pad = |i: usize| match st.padding[i] {
            Len::Px(v) => v,
            Len::Pct(p) => base * p / 100.0,
            Len::Calc(v, p) => v + base * p / 100.0,
            _ => 0.0,
        };
        let border = |i: usize| {
            if st.border_style[i] {
                st.border_width[i]
            } else {
                0.0
            }
        };
        let w = b.w - pad(1) - pad(3) - border(1) - border(3);
        let h = b.h - pad(0) - pad(2) - border(0) - border(2);
        Some([pad(3), pad(0), w.max(0.0), h.max(0.0)])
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
    for (i, name) in PROPERTIES.iter().enumerate() {
        let data = Value::Number(i as f64);
        let camel = style_decl::css_to_camel(name);
        rush_js::embed::define_accessor_data(rt, proto, &camel, prop_get, None, data);
        if name.contains('-') {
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
