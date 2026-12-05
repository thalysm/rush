//! Motor de estilo do Rush: casa seletores contra o DOM, aplica a cascata
//! (origem, `!important`, especificidade, ordem), resolve `var()` e heranÃ§a e
//! produz um `ComputedStyle` por elemento.
//!
//! Desempenho: as regras sÃ£o indexadas pelo seletor mais Ã  direita (id,
//! classe ou tag), entÃ£o cada elemento sÃ³ testa as regras que podem casar.

mod apply;
mod computed;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

pub use apply::LenCtx;
pub use computed::*;

use rush_css::{
    parse_declarations, parse_stylesheet, AttrOp, AttrSelector, Combinator, Compound, Declaration,
    MediaEnv, Pseudo, Selector, StyleRule, Stylesheet, Value, UNLAYERED,
};
use rush_dom::{Document, ElementData, NodeData, NodeId};

fn ua_sheet() -> &'static Stylesheet {
    static UA: OnceLock<Stylesheet> = OnceLock::new();
    UA.get_or_init(|| parse_stylesheet(include_str!("ua.css")))
}

/// Regras extras do modo de compatibilidade (spec HTML, seÃ§Ã£o "Rendering"):
/// tabelas nÃ£o herdam fonte nem alinhamento do texto ao redor.
fn quirks_sheet() -> &'static Stylesheet {
    static Q: OnceLock<Stylesheet> = OnceLock::new();
    Q.get_or_init(|| {
        parse_stylesheet(
            "table { font-weight: normal; font-style: normal; font-size: medium;              line-height: normal; white-space: normal; text-align: left; }",
        )
    })
}

#[derive(Clone, Copy, Debug)]
pub struct StyleContext {
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub dark: bool,
}

/// Estilos computados de um documento. Elementos com estilos idÃªnticos
/// consecutivos (irmÃ£os comuns, como `<li>`s) compartilham a mesma entrada.
#[derive(Debug, Default)]
pub struct Styles {
    map: Vec<u32>,
    table: Vec<ComputedStyle>,
}

impl Styles {
    pub fn get(&self, id: NodeId) -> Option<&ComputedStyle> {
        let i = *self.map.get(id.index())?;
        self.table.get(i as usize)
    }

    pub fn unique_count(&self) -> usize {
        self.table.len()
    }
}

#[derive(Clone, Copy)]
struct RuleRef<'a> {
    origin: u8,
    order: u32,
    rule: &'a StyleRule,
    sel: &'a Selector,
}

#[derive(Default)]
struct RuleIndex<'a> {
    by_id: HashMap<&'a str, Vec<RuleRef<'a>>>,
    by_class: HashMap<&'a str, Vec<RuleRef<'a>>>,
    by_tag: HashMap<&'a str, Vec<RuleRef<'a>>>,
    universal: Vec<RuleRef<'a>>,
}

impl<'a> RuleIndex<'a> {
    fn add_sheet(&mut self, sheet: &'a Stylesheet, origin: u8, env: &MediaEnv, order: &mut u32) {
        for rule in &sheet.rules {
            if let Some(m) = &rule.media {
                if !m.matches(env) {
                    continue;
                }
            }
            for sel in &rule.selectors {
                *order += 1;
                let r = RuleRef {
                    origin,
                    order: *order,
                    rule,
                    sel,
                };
                let subj = sel.subject();
                if let Some(id) = &subj.id {
                    self.by_id.entry(&**id).or_default().push(r);
                } else if let Some(c) = subj.classes.first() {
                    self.by_class.entry(&**c).or_default().push(r);
                } else if let Some(t) = &subj.tag {
                    self.by_tag.entry(&**t).or_default().push(r);
                } else {
                    self.universal.push(r);
                }
            }
        }
    }

    fn candidates(&self, el: &ElementData, out: &mut Vec<RuleRef<'a>>) {
        out.clear();
        if let Some(id) = el.id() {
            if let Some(v) = self.by_id.get(id) {
                out.extend_from_slice(v);
            }
        }
        for c in el.classes() {
            if let Some(v) = self.by_class.get(c) {
                out.extend_from_slice(v);
            }
        }
        if let Some(v) = self.by_tag.get(&*el.tag) {
            out.extend_from_slice(v);
        }
        out.extend_from_slice(&self.universal);
    }
}

// ---------------------------------------------------------------- matching

fn parent_element(doc: &Document, id: NodeId) -> Option<NodeId> {
    doc.parent(id).filter(|&p| doc.element(p).is_some())
}

pub fn matches_selector(doc: &Document, sel: &Selector, el: NodeId) -> bool {
    match_from(doc, sel, sel.compounds.len() - 1, el)
}

fn match_from(doc: &Document, sel: &Selector, idx: usize, el: NodeId) -> bool {
    if !match_compound(doc, &sel.compounds[idx], el) {
        return false;
    }
    if idx == 0 {
        return true;
    }
    match sel.combinators[idx - 1] {
        Combinator::Child => {
            parent_element(doc, el).is_some_and(|p| match_from(doc, sel, idx - 1, p))
        }
        Combinator::Descendant => {
            let mut cur = parent_element(doc, el);
            while let Some(p) = cur {
                if match_from(doc, sel, idx - 1, p) {
                    return true;
                }
                cur = parent_element(doc, p);
            }
            false
        }
        Combinator::NextSibling => doc
            .prev_element_sibling(el)
            .is_some_and(|s| match_from(doc, sel, idx - 1, s)),
        Combinator::SubsequentSibling => {
            let mut cur = doc.prev_element_sibling(el);
            while let Some(s) = cur {
                if match_from(doc, sel, idx - 1, s) {
                    return true;
                }
                cur = doc.prev_element_sibling(s);
            }
            false
        }
    }
}

fn match_attr(el: &ElementData, a: &AttrSelector) -> bool {
    let Some(v) = el.attr(&a.name) else {
        return false;
    };
    let (v, want) = if a.case_insensitive {
        (v.to_ascii_lowercase(), a.value.to_ascii_lowercase())
    } else {
        (v.to_owned(), a.value.to_string())
    };
    match a.op {
        AttrOp::Exists => true,
        AttrOp::Equals => v == want,
        AttrOp::Includes => v.split_ascii_whitespace().any(|w| w == want),
        AttrOp::DashMatch => v == want || v.starts_with(&format!("{want}-")),
        AttrOp::Prefix => !want.is_empty() && v.starts_with(&want),
        AttrOp::Suffix => !want.is_empty() && v.ends_with(&want),
        AttrOp::Substring => !want.is_empty() && v.contains(&want),
    }
}

fn element_index(doc: &Document, el: NodeId) -> i32 {
    let mut n = 1;
    let mut cur = doc.prev_element_sibling(el);
    while let Some(s) = cur {
        n += 1;
        cur = doc.prev_element_sibling(s);
    }
    n
}

fn match_compound(doc: &Document, c: &Compound, id: NodeId) -> bool {
    let Some(el) = doc.element(id) else {
        return false;
    };
    if let Some(t) = &c.tag {
        if **t != *el.tag {
            return false;
        }
    }
    if let Some(want) = &c.id {
        if el.id() != Some(&**want) {
            return false;
        }
    }
    if !c.classes.iter().all(|cl| el.has_class(cl)) {
        return false;
    }
    if !c.attrs.iter().all(|a| match_attr(el, a)) {
        return false;
    }
    c.pseudos.iter().all(|p| match p {
        Pseudo::FirstChild => doc.prev_element_sibling(id).is_none(),
        Pseudo::LastChild => doc.next_element_sibling(id).is_none(),
        Pseudo::OnlyChild => {
            doc.prev_element_sibling(id).is_none() && doc.next_element_sibling(id).is_none()
        }
        Pseudo::FirstOfType => {
            let mut cur = doc.prev_element_sibling(id);
            while let Some(s) = cur {
                if doc.tag(s) == Some(&*el.tag) {
                    return false;
                }
                cur = doc.prev_element_sibling(s);
            }
            true
        }
        Pseudo::LastOfType => {
            let mut cur = doc.next_element_sibling(id);
            while let Some(s) = cur {
                if doc.tag(s) == Some(&*el.tag) {
                    return false;
                }
                cur = doc.next_element_sibling(s);
            }
            true
        }
        Pseudo::NthChild { a, b } => {
            let n = element_index(doc, id);
            if *a == 0 {
                n == *b
            } else {
                let d = n - b;
                d % a == 0 && d / a >= 0
            }
        }
        Pseudo::Link => matches!(&*el.tag, "a" | "area") && el.attr("href").is_some(),
        Pseudo::Root => doc.parent(id) == Some(NodeId::ROOT),
        Pseudo::Empty => doc.children(id).all(|ch| match doc.data(ch) {
            NodeData::Text(t) => t.is_empty(),
            NodeData::Comment(_) => true,
            _ => false,
        }),
        Pseudo::Not(list) => !list.iter().any(|c| match_compound(doc, c, id)),
        Pseudo::Is(list) => list.iter().any(|c| match_compound(doc, c, id)),
        Pseudo::Never => false,
    })
}

// ----------------------------------------------------------------- cascade

type Vars = Arc<HashMap<Box<str>, Vec<Value>>>;

/// Substitui `var(--x, fallback)` recursivamente. `None` = valor invÃ¡lido.
fn substitute(vals: &[Value], vars: &Vars, depth: u8) -> Option<Vec<Value>> {
    if depth > 8 {
        return None;
    }
    let mut out = Vec::with_capacity(vals.len());
    for v in vals {
        match v {
            Value::Func(name, args) if &**name == "var" => {
                let Some(Value::Ident(var)) = args.first() else {
                    return None;
                };
                // `--x: initial` Ã© o valor "garantidamente invÃ¡lido": vale o
                // fallback (o Tailwind v4 zera assim `--tw-blur` e afins).
                let val = vars.get(&**var).filter(
                    |v| !matches!(&v[..], [Value::Ident(k)] if k.eq_ignore_ascii_case("initial")),
                );
                if let Some(val) = val {
                    out.extend(substitute(val, vars, depth + 1)?);
                } else {
                    let comma = args.iter().position(|a| *a == Value::Comma)?;
                    out.extend(substitute(&args[comma + 1..], vars, depth + 1)?);
                }
            }
            Value::Func(name, args) if has_var(args) => {
                out.push(Value::Func(name.clone(), substitute(args, vars, depth)?));
            }
            other => out.push(other.clone()),
        }
    }
    Some(out)
}

fn has_var(vals: &[Value]) -> bool {
    vals.iter().any(|v| match v {
        Value::Func(n, a) => &**n == "var" || has_var(a),
        _ => false,
    })
}

/// Dicas de apresentaÃ§Ã£o vindas de atributos HTML legados (`bgcolor`, `align`...).
fn presentational_hints(el: &ElementData) -> Vec<Declaration> {
    let mut css = String::new();
    let tag = &*el.tag;
    if let Some(v) = el.attr("bgcolor") {
        css.push_str(&format!("background-color: {v};"));
    }
    if tag == "font" {
        if let Some(v) = el.attr("color") {
            css.push_str(&format!("color: {v};"));
        }
        if let Some(v) = el.attr("face") {
            css.push_str(&format!("font-family: {v};"));
        }
        if let Some(n) = el.attr("size").and_then(|s| s.trim().parse::<i32>().ok()) {
            let px = [10, 13, 16, 18, 24, 32, 48][(n.clamp(1, 7) - 1) as usize];
            css.push_str(&format!("font-size: {px}px;"));
        }
    }
    if let Some(v) = el.attr("text") {
        if tag == "body" {
            css.push_str(&format!("color: {v};"));
        }
    }
    if matches!(
        tag,
        "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "td" | "th" | "tr" | "caption"
    ) {
        if let Some(v) = el.attr("align") {
            // Como nos navegadores: align=center tambÃ©m centraliza blocos filhos.
            let v = if v.eq_ignore_ascii_case("center") || v.eq_ignore_ascii_case("middle") {
                "-webkit-center"
            } else {
                v
            };
            css.push_str(&format!("text-align: {v};"));
        }
    }
    if matches!(tag, "table")
        && el
            .attr("align")
            .is_some_and(|a| a.eq_ignore_ascii_case("center"))
    {
        css.push_str("margin-left: auto; margin-right: auto;");
    }
    if matches!(
        tag,
        "img" | "table" | "td" | "th" | "iframe" | "canvas" | "video" | "hr" | "col"
    ) {
        for dim in ["width", "height"] {
            if let Some(v) = el.attr(dim) {
                let v = v.trim();
                if v.ends_with('%') {
                    css.push_str(&format!("{dim}: {v};"));
                } else if let Ok(n) = v.trim_end_matches("px").parse::<f32>() {
                    css.push_str(&format!("{dim}: {n}px;"));
                }
            }
        }
    }
    if tag == "table" {
        if let Some(b) = el.attr("border").and_then(|b| b.trim().parse::<f32>().ok()) {
            if b > 0.0 {
                css.push_str(&format!("border: {b}px solid gray;"));
            }
        }
    }
    if css.is_empty() {
        Vec::new()
    } else {
        parse_declarations(&css)
    }
}

/// Sem JavaScript, animaÃ§Ãµes de entrada (framer-motion e afins) nunca rodam e
/// o conteÃºdo ficaria invisÃ­vel para sempre: `style="opacity:0;
/// transform:translateY(24px)"` Ã© o estado inicial da animaÃ§Ã£o, nÃ£o o final.
/// Removemos esse estado inicial do estilo inline.
fn hide_entry_animation(inline: &mut Vec<Declaration>) {
    let invisible = inline.iter().any(|d| {
        &*d.name == "opacity"
            && match d.value.first() {
                Some(Value::Number(n)) => *n < 0.05,
                Some(Value::Percent(p)) => *p < 5.0,
                _ => false,
            }
    });
    if invisible {
        inline.retain(|d| {
            !matches!(
                &*d.name,
                "opacity"
                    | "transform"
                    | "translate"
                    | "scale"
                    | "rotate"
                    | "filter"
                    | "visibility"
            )
        });
    }
}

/// Calcula os estilos de todos os elementos do documento.
pub fn compute_styles(doc: &Document, author: &[Stylesheet], ctx: &StyleContext) -> Styles {
    let env = MediaEnv {
        width: ctx.viewport_w,
        height: ctx.viewport_h,
        dark: ctx.dark,
    };
    let mut index = RuleIndex::default();
    let mut order = 0;
    index.add_sheet(ua_sheet(), 0, &env, &mut order);
    if doc.quirks {
        index.add_sheet(quirks_sheet(), 0, &env, &mut order);
    }
    for s in author {
        index.add_sheet(s, 1, &env, &mut order);
    }

    let mut styles = Styles {
        map: vec![u32::MAX; doc.len()],
        table: Vec::new(),
    };
    let mut vars_of: HashMap<NodeId, Vars> = HashMap::new();
    let empty_vars: Vars = Arc::new(HashMap::new());
    let mut root_font = 16.0f32;
    let mut cands = Vec::new();
    let (mut t_match, mut t_vars, mut t_apply) = (0.0, 0.0, 0.0);
    let t_all = std::time::Instant::now();

    for id in doc.descendants(NodeId::ROOT) {
        let Some(el) = doc.element(id) else { continue };
        let parent = parent_element(doc, id);
        let parent_style = parent.and_then(|p| styles.get(p)).cloned();

        // Elementos dentro de `display: none` nÃ£o precisam de estilo.
        if parent_style
            .as_ref()
            .is_some_and(|p| p.display == Display::None)
        {
            styles.map[id.index()] = styles.map[parent.unwrap().index()];
            continue;
        }

        let tq = std::time::Instant::now();
        index.candidates(el, &mut cands);
        // (origem, camada, especificidade, ordem, declaraÃ§Ã£o)
        let mut matched: Vec<(u8, u32, u32, u32, &Declaration)> = Vec::with_capacity(16);
        for r in &cands {
            if matches_selector(doc, r.sel, id) {
                for d in &r.rule.declarations {
                    matched.push((r.origin, r.rule.layer, r.sel.specificity, r.order, d));
                }
            }
        }
        t_match += tq.elapsed().as_secs_f64();
        let tq = std::time::Instant::now();
        let hints = presentational_hints(el);
        for d in &hints {
            matched.push((1, 0, 0, 0, d));
        }
        let mut inline = el.attr("style").map(parse_declarations).unwrap_or_default();
        hide_entry_animation(&mut inline);
        for d in &inline {
            matched.push((1, UNLAYERED, u32::MAX, u32::MAX, d));
        }
        // Cascata: !important inverte a precedÃªncia de origem e de camada.
        matched.sort_by_key(|&(o, layer, s, ord, d)| {
            if d.important {
                (true, u8::MAX - o, u32::MAX - layer, s, ord)
            } else {
                (false, o, layer, s, ord)
            }
        });

        // Propriedades personalizadas: herdadas, copiadas sÃ³ quando o elemento declara alguma.
        let parent_vars = parent
            .and_then(|p| vars_of.get(&p).cloned())
            .unwrap_or_else(|| empty_vars.clone());
        // O Tailwind declara dezenas de `--tw-*` em todo elemento (`*`), quase
        // sempre com os mesmos valores do pai: aÃ­ o mapa do pai Ã© reaproveitado.
        let mut own: Vec<&Declaration> = Vec::new();
        for (_, _, _, _, d) in &matched {
            if d.name.starts_with("--") {
                match own.iter_mut().find(|o| o.name == d.name) {
                    Some(o) => *o = d,
                    None => own.push(d),
                }
            }
        }
        let vars = if own
            .iter()
            .all(|d| parent_vars.get(&d.name) == Some(&d.value))
        {
            parent_vars
        } else {
            let mut map = (*parent_vars).clone();
            for d in own {
                map.insert(d.name.clone(), d.value.clone());
            }
            Arc::new(map)
        };

        t_vars += tq.elapsed().as_secs_f64();
        let tq = std::time::Instant::now();
        let mut s = match &parent_style {
            Some(p) => ComputedStyle::inherit_from(p),
            None => ComputedStyle::initial(),
        };
        let mut c = LenCtx {
            font_size: s.font_size,
            root_font,
            vw: ctx.viewport_w,
            vh: ctx.viewport_h,
        };
        // Passo 1: tamanho da fonte (outras unidades `em` dependem dele).
        for pass in 0..2 {
            for (_, _, _, _, d) in &matched {
                let is_font = matches!(&*d.name, "font-size" | "font");
                if (pass == 0) != is_font || d.name.starts_with("--") {
                    continue;
                }
                let resolved;
                let vals: &[Value] = if has_var(&d.value) {
                    match substitute(&d.value, &vars, 0) {
                        Some(v) => {
                            resolved = v;
                            &resolved
                        }
                        None => continue,
                    }
                } else {
                    &d.value
                };
                apply_keyword_or_value(&mut s, &d.name, vals, &c, parent_style.as_ref());
            }
            c.font_size = s.font_size;
        }
        if parent.is_none() {
            s.display = if s.display == Display::None {
                Display::None
            } else {
                Display::Block
            };
            root_font = s.font_size;
        }
        s.finalize();
        t_apply += tq.elapsed().as_secs_f64();

        if !vars.is_empty() {
            vars_of.insert(id, vars);
        }

        // Compartilha a entrada com o irmÃ£o anterior quando o estilo Ã© idÃªntico.
        let shared = doc
            .prev_element_sibling(id)
            .map(|p| styles.map[p.index()])
            .filter(|&i| i != u32::MAX && styles.table[i as usize] == s);
        styles.map[id.index()] = match shared {
            Some(i) => i,
            None => {
                styles.table.push(s);
                (styles.table.len() - 1) as u32
            }
        };
    }
    eprintln!("TMP estilo: total {:.1} casar {:.1} vars {:.1} aplicar {:.1}", t_all.elapsed().as_secs_f64()*1e3, t_match*1e3, t_vars*1e3, t_apply*1e3);
    styles
}

fn apply_keyword_or_value(
    s: &mut ComputedStyle,
    name: &str,
    vals: &[Value],
    c: &LenCtx,
    parent: Option<&ComputedStyle>,
) {
    if let [Value::Ident(k)] = vals {
        let k = k.to_ascii_lowercase();
        if matches!(
            k.as_str(),
            "inherit" | "initial" | "unset" | "revert" | "revert-layer"
        ) {
            let initial = ComputedStyle::initial();
            let src = match (k.as_str(), parent) {
                ("inherit", Some(p)) => p,
                _ => &initial,
            };
            copy_property(s, src, name);
            return;
        }
    }
    apply::apply(s, name, vals, c);
}

fn copy_property(s: &mut ComputedStyle, src: &ComputedStyle, name: &str) {
    match name {
        "color" => s.color = src.color,
        "background-color" => s.background = src.background,
        "background" => {
            s.background = src.background;
            s.bg_layers = src.bg_layers.clone();
        }
        "background-image" => s.bg_layers = src.bg_layers.clone(),
        "opacity" => s.opacity = src.opacity,
        "transform" => s.transform = src.transform.clone(),
        "transform-origin" => s.transform_origin = src.transform_origin,
        "scale" => s.scale = src.scale,
        "rotate" => s.rotate = src.rotate,
        "box-shadow" => s.box_shadow = src.box_shadow.clone(),
        "text-shadow" => s.text_shadow = src.text_shadow.clone(),
        "filter" => s.filter = src.filter.clone(),
        "backdrop-filter" | "-webkit-backdrop-filter" => {
            s.backdrop_filter = src.backdrop_filter.clone()
        }
        "translate" => s.translate = src.translate,
        "position" => s.position = src.position,
        "z-index" => s.z_index = src.z_index,
        "font-size" => s.font_size = src.font_size,
        "font-weight" => s.font_weight = src.font_weight,
        "font-style" => s.italic = src.italic,
        "font-family" => {
            s.mono = src.mono;
            s.families = src.families;
        }
        "line-height" => s.line_height = src.line_height,
        "text-align" => s.text_align = src.text_align,
        "display" => s.display = src.display,
        "visibility" => s.visible = src.visible,
        "white-space" => s.white_space = src.white_space,
        "letter-spacing" => s.letter_spacing = src.letter_spacing,
        "font-feature-settings" => {
            s.font_variants.settings = src.font_variants.settings;
            s.font_variants.settings_extra = src.font_variants.settings_extra;
        }
        "font-variant" => {
            s.font_variants.ligatures = src.font_variants.ligatures;
            s.font_variants.numeric = src.font_variants.numeric;
            s.font_variants.caps = src.font_variants.caps;
        }
        "font-variant-ligatures" => s.font_variants.ligatures = src.font_variants.ligatures,
        "font-variant-numeric" => s.font_variants.numeric = src.font_variants.numeric,
        "font-variant-caps" => s.font_variants.caps = src.font_variants.caps,
        "font-kerning" => s.font_variants.kerning = src.font_variants.kerning,
        "font-variation-settings" => s.font_variants.variations = src.font_variants.variations,
        "font-optical-sizing" | "font-synthesis" | "font-synthesis-weight"
        | "font-synthesis-style" => {
            use rush_gfx::FontFeatures as F;
            let mask = match name {
                "font-optical-sizing" => F::NO_OPTICAL_SIZING,
                "font-synthesis-weight" => F::NO_SYNTH_WEIGHT,
                "font-synthesis-style" => F::NO_SYNTH_STYLE,
                _ => F::NO_SYNTH_WEIGHT | F::NO_SYNTH_STYLE,
            };
            let v = &mut s.font_variants.flags;
            *v = (*v & !mask) | (src.font_variants.flags & mask);
        }
        "text-wrap" | "text-wrap-mode" | "text-wrap-style" => {
            s.white_space = src.white_space;
            s.text_balance = src.text_balance;
        }
        "margin" => s.margin = src.margin,
        "padding" => s.padding = src.padding,
        "border" => {
            s.border_width = src.border_width;
            s.border_style = src.border_style;
            s.border_color = src.border_color;
        }
        "width" => s.width = src.width,
        "height" => s.height = src.height,
        "max-width" => s.max_width = src.max_width,
        "text-decoration" => s.decoration = src.decoration,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::Color;

    const CTX: StyleContext = StyleContext {
        viewport_w: 1000.0,
        viewport_h: 800.0,
        dark: false,
    };

    fn styles_for(html: &str, css: &str) -> (Document, Styles) {
        let doc = rush_html::parse(html);
        let sheets = vec![parse_stylesheet(css)];
        let st = compute_styles(&doc, &sheets, &CTX);
        (doc, st)
    }

    fn by_id(doc: &Document, id: &str) -> NodeId {
        doc.descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).and_then(|e| e.id()) == Some(id))
            .unwrap()
    }

    #[test]
    fn cascade_specificity_and_inheritance() {
        let (doc, st) = styles_for(
            r#"<div id=a class=x><p id=b>t</p><span id=c style="color: blue">s</span></div>"#,
            "div { color: red; font-size: 20px } .x { color: green } p { margin: 1em 0 }",
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(a.color, Color::rgb(0, 128, 0), "classe vence tag");
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.color, a.color, "cor Ã© herdada");
        assert_eq!(b.margin[TOP], Len::Px(20.0), "em usa o tamanho herdado");
        assert_eq!(b.display, Display::Block);
        let c = st.get(by_id(&doc, "c")).unwrap();
        assert_eq!(c.color, Color::rgb(0, 0, 255), "estilo inline vence");
        assert_eq!(c.display, Display::Inline);
    }

    #[test]
    fn important_and_combinators() {
        let (doc, st) = styles_for(
            r#"<ul><li id=one>1</li><li id=two>2</li></ul>"#,
            "ul > li + li { color: red !important } #two { color: blue } li:first-child { font-weight: bold }",
        );
        assert_eq!(
            st.get(by_id(&doc, "two")).unwrap().color,
            Color::rgb(255, 0, 0)
        );
        assert_eq!(st.get(by_id(&doc, "one")).unwrap().font_weight, 700);
    }

    #[test]
    fn custom_properties() {
        let (doc, st) = styles_for(
            r#"<div id=a><p id=b>x</p></div>"#,
            ":root { --brand: #00ff00; --pad: 4px } #a { --pad: 10px } p { color: var(--brand); padding: var(--pad) var(--nada, 2px) }",
        );
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.color, Color::rgb(0, 255, 0));
        assert_eq!(
            b.padding,
            [Len::Px(10.0), Len::Px(2.0), Len::Px(10.0), Len::Px(2.0)]
        );
    }

    #[test]
    fn tailwind_v4_initial_vars_fall_back() {
        let (doc, st) = styles_for(
            r#"<div id=a></div><div id=b class=blur></div>"#,
            "@layer properties { * { --tw-blur: initial; --tw-sepia: initial } }
             .blur { --tw-blur: blur(var(--blur-sm)) } :root { --blur-sm: 8px }
             div { filter: var(--tw-blur,) var(--tw-sepia,) }",
        );
        assert!(st.get(by_id(&doc, "a")).unwrap().filter.is_none());
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.filter.as_deref(), Some(&[Filter::Blur(8.0)][..]));
    }

    #[test]
    fn media_queries_follow_viewport() {
        let (doc, st) = styles_for(
            r#"<p id=a>x</p>"#,
            "p { color: red } @media (max-width: 600px) { p { color: blue } }",
        );
        assert_eq!(
            st.get(by_id(&doc, "a")).unwrap().color,
            Color::rgb(255, 0, 0)
        );
    }

    #[test]
    fn hidden_and_presentational() {
        let (doc, st) = styles_for(
            r##"<td id=t bgcolor="#ff0000" align=center>x</td><div hidden id=h></div>"##,
            "",
        );
        let t = st.get(by_id(&doc, "t")).unwrap();
        assert_eq!(t.background, Color::rgb(255, 0, 0));
        assert_eq!(t.text_align, TextAlign::BlockCenter);
        assert_eq!(st.get(by_id(&doc, "h")).unwrap().display, Display::None);
    }
}
