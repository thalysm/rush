//! Valores resolvidos (CSSOM § 9) das propriedades que o `ComputedStyle`
//! não guarda no formato da página: a declaração vencedora da cascata
//! (folha do navegador, folhas da página e estilo inline), com `var()`
//! trocado, a parte certa dos atalhos separada, comprimentos em px e cores
//! em `rgb()`. Também monta os atalhos (`margin`, `font`, `border`...) a
//! partir das partes, como o Chrome.

use std::collections::HashMap;

use rush_css::math::{
    finite, is_math, known, op_kind, op_value, unit_kind, walk, Algebra, Kind, Op,
};
use rush_css::{Declaration, PropertyRule, PseudoElement, StyleRule, Stylesheet, Value as Css};
use rush_dom::{NodeData, NodeId};
use rush_gfx::Color;

use crate::computed::{color, num, px, value_of};
use crate::state::State;

/// Folha do navegador: a mesma do `rush-style`.
fn ua_sheet() -> &'static Stylesheet {
    static UA: std::sync::OnceLock<Stylesheet> = std::sync::OnceLock::new();
    UA.get_or_init(|| rush_css::parse_stylesheet(include_str!("../../rush-style/src/ua.css")))
}

const UA: u32 = rush_style::matched::UA;
/// Origem das folhas da árvore do elemento em [`winner`].
const OWN: u8 = 64;

/// Regras por propriedade declarada: ler uma propriedade só testa os
/// seletores das regras que a declaram.
pub(crate) struct DeclIndex {
    gen: u64,
    by_name: HashMap<Box<str>, Vec<(u32, u32)>>,
    /// Precedência das `@layer` do conjunto de folhas (ver
    /// [`rush_css::layer_ranks`]).
    layers: Vec<Vec<u32>>,
}

fn rule_at(sheets: &[Stylesheet], (sheet, rule): (u32, u32)) -> Option<&StyleRule> {
    let s = if sheet == UA {
        ua_sheet()
    } else {
        sheets.get(sheet as usize)?
    };
    s.rules.get(rule as usize)
}

fn ensure_index(s: &mut State) {
    if s.decl_index.as_ref().is_some_and(|i| i.gen == s.sheets_gen) {
        return;
    }
    let mut by_name: HashMap<Box<str>, Vec<(u32, u32)>> = HashMap::new();
    let all = std::iter::once((UA, ua_sheet()))
        .chain(s.sheets.iter().enumerate().map(|(i, s)| (i as u32, s)));
    for (si, sheet) in all {
        let rules = sheet.rules.iter().enumerate();
        for (ri, r) in rules.filter(|(_, r)| !r.starting) {
            let at = (si, ri as u32);
            for d in &r.declarations {
                match by_name.get_mut(&d.name) {
                    Some(l) if l.last() == Some(&at) => {}
                    Some(l) => l.push(at),
                    None => {
                        by_name.insert(d.name.clone(), vec![at]);
                    }
                }
            }
        }
    }
    s.decl_index = Some(DeclIndex {
        gen: s.sheets_gen,
        by_name,
        layers: rush_css::layer_ranks(&s.sheets),
    });
}

/// O elemento e, se for o caso, o pseudo-elemento dele.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Target {
    pub id: NodeId,
    pub pseudo: Option<PseudoElement>,
}

impl Target {
    /// De quem herda.
    fn parent(self, s: &State) -> Option<Target> {
        if self.pseudo.is_some() {
            return Some(Target {
                id: self.id,
                pseudo: None,
            });
        }
        let id = s
            .doc
            .flat_parent(self.id)
            .filter(|p| matches!(s.doc.data(*p), NodeData::Element(_)))?;
        Some(Target { id, pseudo: None })
    }
}

fn selector_matches(s: &State, sel: &rush_css::Selector, t: Target) -> bool {
    match t.pseudo {
        None => rush_style::matches_selector(&s.doc, sel, t.id),
        Some(p) => {
            if sel.pseudo_element() != Some(p) {
                return false;
            }
            let mut host = sel.clone();
            if let Some(c) = host.compounds.last_mut() {
                c.pseudo_element = None;
            }
            rush_style::matches_selector(&s.doc, &host, t.id)
        }
    }
}

/// Propriedades cuja regra da folha do navegador é um artifício do Rush
/// (o Chrome não a mostra no estilo calculado).
fn hidden_ua_rule(tag: &str, name: &str) -> bool {
    match name {
        "display" => matches!(
            tag,
            "button" | "img" | "svg" | "video" | "canvas" | "iframe"
        ),
        "align-items" | "justify-content" => tag == "button",
        _ => false,
    }
}

/// Declaração que vence a cascata entre as de `names` (a propriedade e os
/// atalhos que a contêm): nome, valor e se é da página.
///
/// As folhas do documento não alcançam o que está num shadow root; lá valem
/// as dele ([`rush_style::shadow_rules`]).
fn winner(s: &mut State, t: Target, names: &[&str]) -> Option<(String, Vec<Css>, bool)> {
    ensure_index(s);
    // Pseudo-elementos e shadow roots testam as regras uma a uma.
    let matched = if t.pseudo.is_none() && !s.doc.in_shadow_tree(t.id) {
        crate::geom::matched_rules(s, t.id)
    } else {
        None
    };
    let s = &*s;
    let index = s.decl_index.as_ref()?;
    let el = s.doc.element(t.id)?;
    let env = rush_css::MediaEnv {
        width: s.viewport.0,
        height: s.viewport.1,
        dark: s.dark,
    };
    // `!important`, origem, camada, especificidade, ordem.
    type Rank = (bool, u8, i64, u32, u64, usize);
    let mut best: Option<(Rank, String, Vec<Css>)> = None;
    let ok = |d: &Declaration| !d.quirk || s.doc.quirks;
    let last = |decls: &[Declaration]| -> Option<usize> {
        let find = |imp: bool| {
            decls
                .iter()
                .rposition(|d| d.important == imp && names.contains(&&*d.name) && ok(d))
        };
        find(true).or_else(|| find(false))
    };
    // Com a especificidade, se já se sabe que a regra casa.
    let mut seen: Vec<((u32, u32), Option<u32>)> = match &matched {
        Some(m) => m
            .iter()
            .map(|r| ((r.sheet, r.rule), Some(r.specificity)))
            .collect(),
        None => names
            .iter()
            .filter_map(|n| index.by_name.get(*n))
            .flatten()
            .map(|&at| (at, None))
            .collect(),
    };
    seen.sort_unstable();
    seen.dedup();
    if s.doc.in_shadow_tree(t.id) {
        seen.retain(|(at, _)| at.0 == UA);
    }
    if let Some(cache) = s.sync_styles.as_deref() {
        let ctx = rush_style::StyleContext {
            viewport_w: env.width,
            viewport_h: env.height,
            dark: env.dark,
        };
        rush_style::shadow_rules(&s.doc, &ctx, &cache.memo, t.id, t.pseudo, &mut |r| {
            let Some(di) = last(&r.rule.declarations) else {
                return;
            };
            let d = &r.rule.declarations[di];
            let layer = i64::from(r.layer);
            // De fora para dentro; com `!important`, ao contrário.
            let (origin, layer) = if d.important {
                (OWN.saturating_add_signed(r.depth), -layer)
            } else {
                (OWN.saturating_add_signed(-r.depth), layer)
            };
            let order = u64::from(r.order);
            let rank = (d.important, origin, layer, r.specificity, order, di);
            if best.as_ref().map_or(true, |b| b.0 < rank) {
                best = Some((rank, d.name.to_string(), d.value.clone()));
            }
        });
    }
    for (at, known) in seen {
        let Some(r) = rule_at(&s.sheets, at) else {
            continue;
        };
        let Some(di) = last(&r.declarations) else {
            continue;
        };
        let d = &r.declarations[di];
        let origin = if at.0 == UA { 0 } else { OWN };
        if origin == 0 && hidden_ua_rule(&el.tag, names[0]) {
            continue;
        }
        let ranks = index.layers.get(at.0 as usize).map_or(&[][..], |v| v);
        let layer = i64::from(rush_css::global_layer(ranks, r.layer));
        let layer = if d.important { -layer } else { layer };
        let order = if at.0 == UA {
            u64::from(at.1)
        } else {
            (u64::from(at.0) + 1) << 32 | u64::from(at.1)
        };
        let max = (d.important, origin, layer, u32::MAX, order, di);
        if best.as_ref().is_some_and(|b| b.0 > max) {
            continue;
        }
        if r.media.as_ref().is_some_and(|m| !m.matches(&env)) {
            continue;
        }
        let tested = || {
            let hits = r.selectors.iter().filter(|sel| selector_matches(s, sel, t));
            hits.map(|sel| sel.specificity).max()
        };
        let Some(spec) = known.or_else(tested) else {
            continue;
        };
        let rank = (d.important, origin, layer, spec, order, di);
        if best.as_ref().map_or(true, |b| b.0 < rank) {
            best = Some((rank, d.name.to_string(), d.value.clone()));
        }
    }
    if let Some(st) = el.attr("style").filter(|_| t.pseudo.is_none()) {
        let decls = rush_css::parse_declarations(st);
        if let Some(d) = last(&decls).map(|i| &decls[i]) {
            if best.as_ref().map_or(true, |b| d.important || !b.0 .0) {
                return Some((d.name.to_string(), d.value.clone(), true));
            }
        }
    }
    best.map(|(rank, n, v)| (n, v, rank.1 > 0))
}

/// O registro (`@property`) da propriedade personalizada `name`.
fn registered(s: &State, name: &str) -> Option<PropertyRule> {
    let mut all = s.sheets.iter().flat_map(|x| &x.properties);
    all.rfind(|p| &*p.name == name).cloned()
}

/// `v`, já sem `var()`, como valor da propriedade personalizada `name` em
/// `t`; `None` se não segue a sintaxe dela.
pub(crate) fn typed(s: &mut State, t: Target, name: &str, v: Vec<Css>) -> Option<Vec<Css>> {
    let Some(syntax) = registered(s, name).and_then(|r| r.syntax) else {
        return Some(v);
    };
    let u = crate::computed::units(s, t, "font-size");
    syntax.compute(v, &mut |n, k| u.px(n, k))
}

/// O valor que uma animação dá agora a `name`.
fn shown(s: &State, t: Target, name: &str) -> Option<Vec<Css>> {
    let now = s.animated_vars.get(&crate::anims::key(t)?)?;
    let own = now.iter().find(|(id, _)| *id.name() == *name);
    own.map(|(_, v)| v.to_vec())
}

/// Valor (ainda em componentes) da propriedade personalizada `name`.
fn custom(s: &mut State, t: Target, name: &str, depth: u8, room: &mut usize) -> Option<Vec<Css>> {
    let rule = registered(s, name);
    let mut cur = Some(t);
    while let Some(c) = cur {
        if let Some(v) = shown(s, c, name) {
            return Some(v);
        }
        let mut up = rule.as_ref().map_or(true, |r| r.inherits);
        if let Some((_, v, _)) = winner(s, c, &[name]) {
            match v.as_slice() {
                [k] if k.is_ident("initial") => break,
                [k] if k.is_ident("inherit") => up = true,
                [k] if k.is_ident("unset") => {}
                _ => {
                    let v = substitute_in(s, c, &v, depth + 1, room);
                    if rule.as_ref().map_or(true, |r| r.syntax.is_none()) {
                        return v;
                    }
                    let v = v.and_then(|v| typed(s, c, name, v));
                    // O que não segue a sintaxe vale `unset`.
                    if v.is_some() {
                        return v;
                    }
                }
            }
        }
        cur = c.parent(s).filter(|_| up);
    }
    rule.and_then(|r| r.initial)
}

/// Troca os `var()`; `None` se um deles não tem valor (a declaração é
/// inválida no cálculo).
pub(crate) fn substitute(s: &mut State, t: Target, v: &[Css]) -> Option<Vec<Css>> {
    substitute_in(s, t, v, 0, &mut { SUBST_MAX })
}

/// Pedaços lidos numa troca, no máximo: variáveis que citam outras várias
/// vezes se multiplicam a cada nível (o mesmo teto de `rush-style`).
const SUBST_MAX: usize = 1 << 16;

fn substitute_in(
    s: &mut State,
    t: Target,
    v: &[Css],
    depth: u8,
    room: &mut usize,
) -> Option<Vec<Css>> {
    if depth > 24 {
        return None;
    }
    let mut out = Vec::with_capacity(v.len());
    for x in v {
        *room = room.checked_sub(1)?;
        match x {
            Css::Func(f, a) if f.eq_ignore_ascii_case("var") => {
                let name = a.first()?.ident()?.to_string();
                match custom(s, t, &name, depth, room) {
                    Some(v) => out.extend(v),
                    None => {
                        let i = a.iter().position(|x| *x == Css::Comma)?;
                        out.extend(substitute_in(s, t, &a[i + 1..], depth + 1, room)?);
                    }
                }
            }
            Css::Func(f, a) => out.push(Css::Func(f.clone(), substitute_in(s, t, a, depth, room)?)),
            _ => out.push(x.clone()),
        }
    }
    Some(out)
}

/// Texto de uma propriedade personalizada: o da página, ou, na registrada,
/// o do tipo dela.
pub(crate) fn custom_text(s: &mut State, t: Target, name: &str) -> String {
    let Some(v) = custom(s, t, name, 0, &mut { SUBST_MAX }) else {
        return String::new();
    };
    match registered(s, name).and_then(|r| r.syntax) {
        Some(syntax) => {
            let u = crate::computed::units(s, t, "font-size");
            text(s, &u, &v, syntax.is_color(&v))
        }
        None => rush_css::values_to_css(&v).replace(',', ", "),
    }
}

/// A página (não a folha do navegador) declara a propriedade?
pub(crate) fn author_sets(s: &mut State, t: Target, name: &str) -> bool {
    let names = sources(name);
    winner(s, t, &names).is_some_and(|w| w.2)
}

// ------------------------------------------------------------ atalhos

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

/// Nomes de declaração que definem a propriedade: ela, sinônimos e atalhos.
fn sources(name: &str) -> Vec<&str> {
    let mut v = vec![name];
    let pre = |p: &str| name.starts_with(p);
    v.extend_from_slice(match name {
        "user-select" => &["-webkit-user-select"],
        "appearance" => &["-webkit-appearance"],
        "overflow-wrap" => &["word-wrap"],
        "backdrop-filter" => &["-webkit-backdrop-filter"],
        "clip-path" => &["-webkit-clip-path"],
        "filter" => &["-webkit-filter"],
        "transform" => &["-webkit-transform"],
        "background-clip" => &["-webkit-background-clip", "background"],
        "font-family" | "font-stretch" | "font-variant" => &["font"],
        "font-variant-numeric" | "font-variant-caps" | "font-variant-ligatures" => {
            &["font-variant", "font"]
        }
        "overflow-x" | "overflow-y" => &["overflow"],
        "overscroll-behavior-x" | "overscroll-behavior-y" => &["overscroll-behavior"],
        "grid-column-start" | "grid-column-end" => &["grid-column", "grid-area"],
        "grid-row-start" | "grid-row-end" => &["grid-row", "grid-area"],
        "grid-template-columns" | "grid-template-rows" | "grid-template-areas" => {
            &["grid-template", "grid"]
        }
        "grid-auto-flow" | "grid-auto-columns" | "grid-auto-rows" => &["grid"],
        "column-width" | "column-count" => &["columns"],
        "align-content" | "justify-content" => &["place-content"],
        "align-items" | "justify-items" => &["place-items"],
        "align-self" | "justify-self" => &["place-self"],
        "row-gap" => &["gap", "grid-row-gap", "grid-gap"],
        "column-gap" => &["gap", "grid-column-gap", "grid-gap"],
        "text-decoration-line"
        | "text-decoration-style"
        | "text-decoration-color"
        | "text-decoration-thickness" => &["text-decoration"],
        "border-top-style" => &["border", "border-top", "border-style"],
        "border-right-style" => &["border", "border-right", "border-style"],
        "border-bottom-style" => &["border", "border-bottom", "border-style"],
        "border-left-style" => &["border", "border-left", "border-style"],
        _ if pre("background-") => &["background"],
        _ if pre("list-style-") => &["list-style"],
        _ if pre("transition-") => &["transition", "-webkit-transition"],
        _ if pre("animation-") => &["animation", "-webkit-animation"],
        "outline-width" | "outline-style" | "outline-color" => &["outline"],
        _ if pre("column-rule-") => &["column-rule"],
        _ if pre("scroll-margin-") => &["scroll-margin"],
        _ if pre("scroll-padding-") => &["scroll-padding"],
        "mask-image" | "mask-size" | "mask-repeat" | "mask-position" => {
            &["mask", "-webkit-mask", "-webkit-mask-image"]
        }
        _ => &[],
    });
    v
}

fn is_len(v: &Css) -> bool {
    match v {
        Css::Percent(_) | Css::Number(_) => true,
        Css::Dim(_, u) => !is_time(u),
        Css::Func(f, _) => is_math(f),
        _ => false,
    }
}

fn is_time(unit: &str) -> bool {
    unit.eq_ignore_ascii_case("s") || unit.eq_ignore_ascii_case("ms")
}

fn one_of(v: &Css, list: &str) -> bool {
    v.ident()
        .is_some_and(|i| list.split(' ').any(|x| x.eq_ignore_ascii_case(i)))
}

const LINE_STYLES: &str = "none hidden dotted dashed solid double groove ridge inset outset auto";
const EASINGS: &str = "ease linear ease-in ease-out ease-in-out step-start step-end";

fn is_easing(v: &Css) -> bool {
    one_of(v, EASINGS)
        || matches!(v, Css::Func(f, _) if matches!(&*f.to_ascii_lowercase(), "cubic-bezier" | "steps" | "linear"))
}

fn is_time_value(v: &Css) -> bool {
    matches!(v, Css::Dim(_, u) if is_time(u))
}

/// Valor de cada item de uma lista separada por vírgulas, reunidos de novo
/// numa lista. `initial` entra onde o item não diz nada.
fn per_item(v: &[Css], initial: &str, f: impl Fn(&[Css]) -> Vec<Css>) -> Vec<Css> {
    let mut out = Vec::new();
    for item in v.split(|x| *x == Css::Comma) {
        if !out.is_empty() {
            out.push(Css::Comma);
        }
        let got = f(item);
        if got.is_empty() {
            out.extend(rush_css::parse_value(initial));
        } else {
            out.extend(got);
        }
    }
    out
}

fn pick(item: &[Css], f: impl Fn(&Css) -> bool) -> Vec<Css> {
    item.iter().filter(|v| f(v)).cloned().collect()
}

fn nth_time(item: &[Css], n: usize) -> Vec<Css> {
    item.iter()
        .filter(|v| is_time_value(v))
        .nth(n)
        .cloned()
        .into_iter()
        .collect()
}

/// A parte `name` do atalho `from`. `None`: o atalho a devolve ao inicial.
fn part(from: &str, name: &str, v: &[Css]) -> Option<Vec<Css>> {
    let axis = |i: usize| v.get(i).or(v.first()).map(|x| vec![x.clone()]);
    let some = |v: Vec<Css>| (!v.is_empty()).then_some(v);
    let quad = |i: usize| {
        let at = match (v.len(), i) {
            (4.., i) => i,
            (3, 3) | (2, 3) => 1,
            (3, i) => i,
            (2, i) => i % 2,
            _ => 0,
        };
        v.get(at).map(|x| vec![x.clone()])
    };
    let side = SIDES.iter().position(|s| name.contains(&format!("-{s}")));
    match from {
        "background" => background_part(name, v),
        "transition" | "-webkit-transition" => some(match name {
            "transition-duration" => per_item(v, "0s", |i| nth_time(i, 0)),
            "transition-delay" => per_item(v, "0s", |i| nth_time(i, 1)),
            "transition-timing-function" => per_item(v, "ease", |i| pick(i, is_easing)),
            "transition-property" => per_item(v, "all", |i| {
                pick(i, |x| {
                    x.ident().is_some() && !is_easing(x) && !one_of(x, "allow-discrete normal")
                })
            }),
            "transition-behavior" => per_item(v, "normal", |i| {
                pick(i, |x| one_of(x, "allow-discrete normal"))
            }),
            _ => return None,
        }),
        "animation" | "-webkit-animation" => {
            const DIR: &str = "normal reverse alternate alternate-reverse";
            const FILL: &str = "none forwards backwards both";
            const PLAY: &str = "running paused";
            let count = |x: &Css| matches!(x, Css::Number(_)) || one_of(x, "infinite");
            some(match name {
                "animation-duration" => per_item(v, "0s", |i| nth_time(i, 0)),
                "animation-delay" => per_item(v, "0s", |i| nth_time(i, 1)),
                "animation-timing-function" => per_item(v, "ease", |i| pick(i, is_easing)),
                "animation-iteration-count" => per_item(v, "1", |i| pick(i, count)),
                "animation-direction" => per_item(v, "normal", |i| pick(i, |x| one_of(x, DIR))),
                "animation-fill-mode" => per_item(v, "none", |i| pick(i, |x| one_of(x, FILL))),
                "animation-play-state" => per_item(v, "running", |i| pick(i, |x| one_of(x, PLAY))),
                // O atalho a zera, mas não a traz.
                "animation-composition" => vec![Css::Ident("replace".into())],
                "animation-name" => per_item(v, "none", |i| {
                    pick(i, |x| {
                        matches!(x, Css::Ident(_) | Css::Str(_))
                            && !is_easing(x)
                            && !count(x)
                            && ![DIR, FILL, PLAY].iter().any(|l| one_of(x, l))
                    })
                }),
                _ => return None,
            })
        }
        "font" => {
            if name != "font-family" {
                return None;
            }
            const SIZES: &str =
                "xx-small x-small small medium large x-large xx-large xxx-large larger smaller";
            let size = v.iter().position(|x| {
                one_of(x, SIZES)
                    || matches!(x, Css::Dim(..) | Css::Percent(_))
                    || matches!(x, Css::Func(f, _) if is_math(f))
            })?;
            let rest = if v.get(size + 1) == Some(&Css::Slash) {
                size + 3
            } else {
                size + 1
            };
            some(v.get(rest..)?.to_vec())
        }
        "font-variant" => some(v.to_vec()),
        "list-style" => {
            let position = |x: &Css| one_of(x, "inside outside");
            let image = |x: &Css| {
                matches!(x, Css::Url(_)) || matches!(x, Css::Func(f, _) if f.contains("gradient"))
            };
            some(match name {
                "list-style-position" => pick(v, position),
                "list-style-image" => pick(v, image),
                _ => pick(v, |x| !position(x) && !image(x))
                    .into_iter()
                    .take(1)
                    .collect(),
            })
        }
        "text-decoration" => {
            let line = |x: &Css| one_of(x, "none underline overline line-through blink");
            let style = |x: &Css| one_of(x, "solid double dotted dashed wavy");
            let thick = |x: &Css| is_len(x) || one_of(x, "auto from-font");
            some(match name {
                "text-decoration-line" => pick(v, line),
                "text-decoration-style" => pick(v, style),
                "text-decoration-thickness" => pick(v, thick),
                _ => pick(v, |x| !line(x) && !style(x) && !thick(x)),
            })
        }
        "border-style" | "scroll-margin" | "scroll-padding" => quad(side?),
        "outline" | "column-rule" | "border" | "border-top" | "border-right" | "border-bottom"
        | "border-left" => {
            let style = |x: &Css| one_of(x, LINE_STYLES);
            let width = |x: &Css| is_len(x) || one_of(x, "thin medium thick");
            some(if name.ends_with("-style") {
                pick(v, style)
            } else if name.ends_with("-width") {
                pick(v, width)
            } else {
                pick(v, |x| !style(x) && !width(x))
            })
        }
        "overflow" | "overscroll-behavior" => axis(usize::from(name.ends_with("-y"))),
        "gap" | "grid-gap" => axis(usize::from(name == "column-gap")),
        "place-content" | "place-items" | "place-self" => {
            axis(usize::from(name.starts_with("justify")))
        }
        "columns" => some(pick(v, |x| {
            matches!(x, Css::Number(_)) == (name == "column-count") && !one_of(x, "auto")
        })),
        "grid-column" | "grid-row" | "grid-area" => {
            let parts: Vec<&[Css]> = v.split(|x| *x == Css::Slash).collect();
            let i = match (from, name) {
                ("grid-area", "grid-row-start") => 0,
                ("grid-area", "grid-column-start") => 1,
                ("grid-area", "grid-row-end") => 2,
                ("grid-area", _) => 3,
                (_, n) => usize::from(n.ends_with("-end")),
            };
            // Sem a parte: repete um nome de área; um número vira `auto`.
            let named = |p: &&[Css]| matches!(p, [Css::Ident(_)]);
            let back = if from == "grid-area" && i == 3 && parts.len() == 3 {
                1
            } else {
                0
            };
            let p = parts
                .get(i)
                .copied()
                .or_else(|| parts.get(back).copied().filter(|p| named(p)))?;
            some(p.to_vec())
        }
        "grid-template" | "grid" => {
            let cut = v.iter().position(|x| *x == Css::Slash);
            let areas = |x: &Css| matches!(x, Css::Str(_));
            let (rows, cols) = match cut {
                Some(i) => (&v[..i], &v[i + 1..]),
                None => (v, &v[v.len()..]),
            };
            some(match name {
                "grid-template-areas" => pick(rows, areas),
                "grid-template-rows" => pick(rows, |x| !areas(x)),
                "grid-template-columns" => cols.to_vec(),
                _ => return None,
            })
        }
        "mask" | "-webkit-mask" => {
            if name != "mask-image" {
                return None;
            }
            some(per_item(v, "none", |i| pick(i, is_image)))
        }
        // Sinônimos.
        _ => some(v.to_vec()),
    }
}

fn is_image(x: &Css) -> bool {
    matches!(x, Css::Url(_))
        || matches!(x, Css::Func(f, _) if f.contains("gradient") || f.contains("image") || f.eq_ignore_ascii_case("url"))
}

fn background_part(name: &str, v: &[Css]) -> Option<Vec<Css>> {
    const REPEAT: &str = "repeat repeat-x repeat-y no-repeat space round";
    const BOXES: &str = "border-box padding-box content-box text";
    const PLACE: &str = "left right top bottom center";
    let before = |i: &[Css]| -> Vec<Css> {
        let cut = i.iter().position(|x| *x == Css::Slash).unwrap_or(i.len());
        i[..cut].to_vec()
    };
    let out = match name {
        "background-image" => per_item(v, "none", |i| pick(i, is_image)),
        "background-repeat" => per_item(v, "repeat", |i| pick(i, |x| one_of(x, REPEAT))),
        "background-attachment" => per_item(v, "scroll", |i| {
            pick(i, |x| one_of(x, "scroll fixed local"))
        }),
        "background-origin" => per_item(v, "padding-box", |i| {
            pick(i, |x| one_of(x, BOXES)).into_iter().take(1).collect()
        }),
        "background-clip" => per_item(v, "border-box", |i| {
            pick(i, |x| one_of(x, BOXES))
                .into_iter()
                .next_back()
                .into_iter()
                .collect()
        }),
        "background-position" => per_item(v, "0% 0%", |i| {
            pick(&before(i), |x| is_len(x) || one_of(x, PLACE))
        }),
        "background-size" => per_item(v, "auto", |i| {
            i.iter()
                .skip_while(|x| **x != Css::Slash)
                .skip(1)
                .take_while(|x| is_len(x) || one_of(x, "auto cover contain"))
                .cloned()
                .collect()
        }),
        _ => return None,
    };
    Some(out)
}

// ------------------------------------------------------- serialização

/// O que os comprimentos e as cores precisam do elemento.
pub(crate) struct Units {
    pub em: f32,
    pub rem: f32,
    pub vw: f32,
    pub vh: f32,
    pub color: Color,
}

impl Units {
    fn px(&self, n: f32, unit: &str) -> Option<f32> {
        Some(match unit.to_ascii_lowercase().as_str() {
            "px" => n,
            "em" => n * self.em,
            "rem" => n * self.rem,
            "ex" | "ch" => n * self.em * 0.5,
            "vw" | "svw" | "lvw" | "dvw" | "vi" => n * self.vw / 100.0,
            "vh" | "svh" | "lvh" | "dvh" | "vb" => n * self.vh / 100.0,
            "vmin" | "svmin" | "lvmin" | "dvmin" => n * self.vw.min(self.vh) / 100.0,
            "vmax" | "svmax" | "lvmax" | "dvmax" => n * self.vw.max(self.vh) / 100.0,
            "pt" => n * 96.0 / 72.0,
            "pc" => n * 16.0,
            "in" => n * 96.0,
            "cm" => n * 96.0 / 2.54,
            "mm" => n * 96.0 / 25.4,
            _ => return None,
        })
    }

    /// O texto de uma conta já feita, se ela tem resultado antes do layout.
    fn math_text(&self, v: &Css) -> Option<String> {
        Some(match walk(v, self)? {
            (n, _, Kind::Number) => num(n),
            (n, _, Kind::Angle) => format!("{}deg", num(n)),
            (n, _, Kind::Time) => format!("{}s", num(n / 1000.0)),
            (v, 0.0, _) => px(v),
            (0.0, p, _) => format!("{}%", num(p)),
            (v, p, _) if v < 0.0 => format!("calc({}% - {})", num(p), px(-v)),
            (v, p, _) => format!("calc({}% + {})", num(p), px(v)),
        })
    }
}

/// Contas com porcentagem à parte: `(valor, %, tipo)`.
impl Algebra for Units {
    type T = (f32, f32, Kind);

    fn leaf(&self, v: &Css) -> Option<Self::T> {
        Some(match v {
            Css::Percent(p) => (0.0, *p, Kind::Length),
            Css::Dim(n, u) if unit_kind(u) == Some(Kind::Length) => {
                (self.px(*n, u)?, 0.0, Kind::Length)
            }
            _ => {
                let (n, k) = known(v)?;
                (n, 0.0, k)
            }
        })
    }

    fn op(&self, op: Op, args: Vec<Self::T>) -> Option<Self::T> {
        let kinds: Vec<Kind> = args.iter().map(|a| a.2).collect();
        let kind = op_kind(op, &kinds)?;
        if args.iter().all(|a| a.1 == 0.0) {
            let vals: Vec<f32> = args.iter().map(|a| a.0).collect();
            let v = op_value(op, &vals, kinds[0] == Kind::Number);
            return Some((finite(v), 0.0, kind));
        }
        let (v, p) = match (op, &args[..]) {
            (Op::Add, [a, b]) => (a.0 + b.0, a.1 + b.1),
            (Op::Sub, [a, b]) => (a.0 - b.0, a.1 - b.1),
            (Op::Mul, [a, k @ (_, _, Kind::Number)] | [k, a]) => (a.0 * k.0, a.1 * k.0),
            (Op::Div, [a, k]) if k.1 == 0.0 => (a.0 / k.0, a.1 / k.0),
            _ => return None,
        };
        Some((v, p, kind))
    }
}

fn color_func(f: &str) -> bool {
    matches!(
        f.to_ascii_lowercase().as_str(),
        "rgb"
            | "rgba"
            | "hsl"
            | "hsla"
            | "hwb"
            | "lab"
            | "lch"
            | "oklab"
            | "oklch"
            | "color"
            | "color-mix"
    )
}

/// Serializa os componentes: `colors` lê identificadores como cores.
fn text(s: &State, u: &Units, v: &[Css], colors: bool) -> String {
    let mut out = String::new();
    let mut tight = true;
    for x in v {
        let piece = match x {
            Css::Comma => {
                out.push_str(", ");
                tight = true;
                continue;
            }
            Css::Slash => "/".into(),
            Css::Delim(c) => c.to_string(),
            Css::Str(t) => format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\"")),
            Css::Url(t) => format!("url(\"{}\")", absolute(s, t)),
            Css::Number(n) => num(*n),
            Css::Percent(p) => format!("{}%", num(*p)),
            Css::Dim(n, k) if k.eq_ignore_ascii_case("ms") => format!("{}s", num(n / 1000.0)),
            Css::Dim(n, k) => u
                .px(*n, k)
                .map_or_else(|| format!("{}{}", num(*n), k.to_ascii_lowercase()), px),
            Css::Ident(t) if colors && t.eq_ignore_ascii_case("currentcolor") => color(u.color),
            Css::Ident(t) => match rush_css::named_color(t).filter(|_| colors) {
                Some(c) => color(c),
                None if colors && t.eq_ignore_ascii_case("transparent") => {
                    "rgba(0, 0, 0, 0)".into()
                }
                None => t.to_string(),
            },
            Css::Hash(h) => match rush_css::parse_hex(h) {
                Some(c) => color(c),
                None => format!("#{h}"),
            },
            Css::Func(f, a) if color_func(f) => match rush_css::parse_color(x) {
                Some(c) => color(c),
                None => format!("{f}({})", text(s, u, a, colors)),
            },
            Css::Func(f, a) if is_math(f) => u.math_text(x).unwrap_or_else(|| {
                format!("{}({})", f.to_ascii_lowercase(), text(s, u, a, colors))
            }),
            Css::Func(f, a) => {
                let colors = colors || f.contains("gradient") || f.contains("shadow");
                format!("{f}({})", text(s, u, a, colors))
            }
        };
        if !tight {
            out.push(' ');
        }
        out.push_str(&piece);
        tight = false;
    }
    out.trim_end().to_string()
}

fn absolute(s: &State, u: &str) -> String {
    if u.is_empty() || u.starts_with('#') || u.starts_with("data:") {
        return u.to_string();
    }
    s.url.join(u).map_or_else(|| u.to_string(), |x| x.href())
}

/// Sombras: cor na frente e todas as medidas (`box-shadow` tem 4).
fn shadows(s: &State, u: &Units, v: &[Css], count: usize) -> String {
    let one = |i: &[Css]| {
        if i.len() == 1 && i[0].is_ident("none") {
            return "none".to_string();
        }
        let mut lens: Vec<String> = i
            .iter()
            .filter(|x| is_len(x))
            .map(|x| length(s, u, x))
            .collect();
        lens.resize(count, "0px".into());
        let c = i
            .iter()
            .filter(|x| !is_len(x) && !x.is_ident("inset"))
            .cloned()
            .collect::<Vec<_>>();
        let c = if c.is_empty() {
            color(u.color)
        } else {
            text(s, u, &c, true)
        };
        let inset = if i.iter().any(|x| x.is_ident("inset")) {
            " inset"
        } else {
            ""
        };
        format!("{c} {}{inset}", lens.join(" "))
    };
    v.split(|x| *x == Css::Comma)
        .map(one)
        .collect::<Vec<_>>()
        .join(", ")
}

fn length(s: &State, u: &Units, v: &Css) -> String {
    match v {
        Css::Number(0.0) => "0px".into(),
        _ => text(s, u, std::slice::from_ref(v), false),
    }
}

/// Posições (`background-position`, `object-position`): palavras viram
/// porcentagens, e a que falta é o centro.
fn positions(s: &State, u: &Units, v: &[Css]) -> String {
    let one = |i: &[Css]| {
        if i.len() > 2 {
            return text(s, u, i, false);
        }
        let mut xy = [None, None];
        for (k, p) in i.iter().enumerate() {
            let (axis, t) = match p.ident().map(str::to_ascii_lowercase).as_deref() {
                Some("left") => (0, "0%".to_string()),
                Some("right") => (0, "100%".into()),
                Some("top") => (1, "0%".into()),
                Some("bottom") => (1, "100%".into()),
                Some("center") => (usize::from(xy[0].is_some()).max(k), "50%".into()),
                _ => (k, length(s, u, p)),
            };
            let axis = if xy[axis].is_some() { 1 - axis } else { axis };
            xy[axis] = Some(t);
        }
        let [x, y] = xy.map(|p| p.unwrap_or_else(|| "50%".into()));
        format!("{x} {y}")
    };
    v.split(|x| *x == Css::Comma)
        .map(one)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Inicial e se a propriedade é herdada. `=color`: a cor do texto.
fn info(name: &str) -> (&'static str, bool) {
    let inherited = matches!(
        name,
        "accent-color"
            | "border-collapse"
            | "border-spacing"
            | "caption-side"
            | "caret-color"
            | "color"
            | "color-scheme"
            | "cursor"
            | "direction"
            | "empty-cells"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "hyphens"
            | "image-rendering"
            | "letter-spacing"
            | "line-height"
            | "list-style-image"
            | "list-style-position"
            | "list-style-type"
            | "orphans"
            | "overflow-wrap"
            | "pointer-events"
            | "quotes"
            | "scrollbar-color"
            | "stroke"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-opacity"
            | "stroke-width"
            | "tab-size"
            | "text-align"
            | "text-align-last"
            | "text-indent"
            | "text-rendering"
            | "text-shadow"
            | "text-transform"
            | "text-underline-offset"
            | "text-wrap"
            | "user-select"
            | "visibility"
            | "white-space"
            | "widows"
            | "word-break"
            | "word-spacing"
            | "writing-mode"
            | "-webkit-font-smoothing"
            | "-webkit-tap-highlight-color"
            | "-webkit-text-fill-color"
            | "-webkit-text-stroke-color"
    ) || name.starts_with("font-");
    let initial = match name {
        "font-family" => "\"Times New Roman\"",
        "font-size" => "16px",
        "font-weight" => "400",
        "font-stretch" => "100%",
        "display" => "inline",
        "position" => "static",
        "visibility"
        | "backface-visibility"
        | "content-visibility"
        | "overflow-x"
        | "overflow-y" => "visible",
        "opacity"
        | "fill-opacity"
        | "stroke-opacity"
        | "stop-opacity"
        | "zoom"
        | "flex-shrink"
        | "animation-iteration-count" => "1",
        "flex-grow" | "order" => "0",
        "z-index"
        | "cursor"
        | "pointer-events"
        | "user-select"
        | "touch-action"
        | "width"
        | "height"
        | "top"
        | "right"
        | "bottom"
        | "left"
        | "flex-basis"
        | "align-self"
        | "justify-self"
        | "aspect-ratio"
        | "will-change"
        | "scroll-behavior"
        | "isolation"
        | "overflow-anchor"
        | "table-layout"
        | "column-count"
        | "column-width"
        | "accent-color"
        | "quotes"
        | "text-decoration-thickness"
        | "text-align-last"
        | "text-rendering"
        | "overscroll-behavior-x"
        | "overscroll-behavior-y"
        | "grid-column-start"
        | "grid-column-end"
        | "grid-row-start"
        | "grid-row-end"
        | "grid-auto-columns"
        | "grid-auto-rows"
        | "background-size"
        | "mask-size"
        | "break-inside"
        | "break-before"
        | "break-after"
        | "scrollbar-width"
        | "scrollbar-color"
        | "scrollbar-gutter"
        | "image-rendering"
        | "text-underline-offset"
        | "clip"
        | "-webkit-font-smoothing" => "auto",
        "min-width" | "min-height" | "column-rule-width" | "outline-offset"
        | "letter-spacing-px" | "word-spacing" | "text-indent" | "border-spacing"
        | "stroke-dashoffset" => "0px",
        "outline-width" => "3px",
        "outline-color"
        | "text-decoration-color"
        | "caret-color"
        | "column-rule-color"
        | "-webkit-text-fill-color"
        | "-webkit-text-stroke-color" => "=color",
        "background-color" => "rgba(0, 0, 0, 0)",
        "background-repeat" | "mask-repeat" => "repeat",
        "background-attachment" => "scroll",
        "background-clip" | "mask-clip" => "border-box",
        "background-origin" => "padding-box",
        "background-position" | "mask-position" => "0% 0%",
        "object-position" => "50% 50%",
        "object-fit" | "-webkit-box-pack" => "fill",
        "transform-origin" | "perspective-origin" => "50% 50%",
        "transform-style" => "flat",
        "transform-box" => "view-box",
        "box-sizing" => "content-box",
        "flex-direction" | "grid-auto-flow" => "row",
        "flex-wrap" => "nowrap",
        "text-overflow" => "clip",
        "text-decoration-style" => "solid",
        "text-align" => "start",
        "text-wrap" => "wrap",
        "tab-size" => "8",
        "orphans" | "widows" => "2",
        "vertical-align" | "stroke-width-kw" => "baseline",
        "direction" => "ltr",
        "writing-mode" => "horizontal-tb",
        "list-style-position" => "outside",
        "list-style-type" => "disc",
        "caption-side" => "top",
        "empty-cells" => "show",
        "border-collapse" => "separate",
        "hyphens" => "manual",
        "fill" | "stop-color" | "flood-color" | "color" => "rgb(0, 0, 0)",
        "fill-rule" | "clip-rule" => "nonzero",
        "stroke-width" => "1px",
        "stroke-linecap" => "butt",
        "stroke-linejoin" => "miter",
        "stroke-miterlimit" => "4",
        "transition-property" => "all",
        "transition-duration" | "transition-delay" | "animation-duration" | "animation-delay" => {
            "0s"
        }
        "transition-timing-function" | "animation-timing-function" => "ease",
        "animation-play-state" => "running",
        "animation-composition" => "replace",
        "text-size-adjust" | "-webkit-text-size-adjust" => "auto",
        "-webkit-tap-highlight-color" => "rgba(0, 0, 0, 0.18)",
        "-webkit-box-orient" => "horizontal",
        "-webkit-box-align" => "stretch",
        "row-gap"
        | "column-gap"
        | "align-content"
        | "align-items"
        | "justify-content"
        | "justify-items"
        | "line-height"
        | "letter-spacing"
        | "white-space"
        | "word-break"
        | "overflow-wrap"
        | "content"
        | "mix-blend-mode"
        | "background-blend-mode"
        | "unicode-bidi"
        | "color-scheme"
        | "font-style"
        | "font-variant"
        | "font-variant-caps"
        | "font-variant-numeric"
        | "font-variant-ligatures"
        | "font-feature-settings"
        | "font-variation-settings"
        | "animation-direction"
        | "transition-behavior" => "normal",
        "font-kerning" | "font-optical-sizing" => "auto",
        "float"
        | "clear"
        | "text-transform"
        | "text-decoration-line"
        | "text-shadow"
        | "box-shadow"
        | "transform"
        | "translate"
        | "rotate"
        | "scale"
        | "perspective"
        | "filter"
        | "backdrop-filter"
        | "clip-path"
        | "mask-image"
        | "background-image"
        | "contain"
        | "resize"
        | "appearance"
        | "scroll-snap-type"
        | "scroll-snap-align"
        | "stroke"
        | "stroke-dasharray"
        | "max-width"
        | "max-height"
        | "list-style-image"
        | "animation-name"
        | "animation-fill-mode"
        | "grid-template-columns"
        | "grid-template-rows"
        | "grid-template-areas"
        | "outline-style"
        | "column-rule-style"
        | "counter-reset"
        | "counter-increment"
        | "counter-set"
        | "shape-outside"
        | "border-image-source"
        | "line-clamp"
        | "-webkit-line-clamp"
        | "container-name" => "none",
        "container-type" => "normal",
        _ if name.starts_with("margin-")
            || name.starts_with("padding-")
            || name.starts_with("scroll-margin-")
            || name.ends_with("-radius") =>
        {
            "0px"
        }
        _ if name.starts_with("scroll-padding-") => "auto",
        _ if name.starts_with("border-") && name.ends_with("-width") => "0px",
        _ if name.starts_with("border-") && name.ends_with("-style") => "none",
        _ if name.starts_with("border-") && name.ends_with("-color") => "=color",
        _ => "",
    };
    (initial, inherited)
}

/// Valor inicial como texto.
pub(crate) fn initial(name: &str, u: &Units) -> String {
    match info(name).0 {
        "=color" => color(u.color),
        t => t.to_string(),
    }
}

/// Dicas da folha do navegador que o Rush faz fora do CSS.
fn control_hint(s: &State, t: Target, name: &str) -> Option<&'static str> {
    if t.pseudo.is_some() {
        return None;
    }
    let el = s.doc.element(t.id)?;
    let button_input = || {
        matches!(
            el.attr("type").unwrap_or("").to_ascii_lowercase().as_str(),
            "button"
                | "submit"
                | "reset"
                | "checkbox"
                | "radio"
                | "file"
                | "color"
                | "range"
                | "image"
        )
    };
    let tag = &*el.tag;
    match name {
        "cursor" => match tag {
            "a" | "area" if el.attr("href").is_some() => Some("pointer"),
            "button" | "select" => Some("default"),
            "input" if button_input() => Some("default"),
            "input" | "textarea" => Some("text"),
            _ => None,
        },
        "appearance" => matches!(
            tag,
            "button" | "input" | "select" | "textarea" | "progress" | "meter"
        )
        .then_some("auto"),
        "vertical-align" => {
            matches!(tag, "td" | "th" | "tr" | "tbody" | "thead" | "tfoot").then_some("middle")
        }
        "resize" => (tag == "textarea").then_some("both"),
        "overflow-wrap" => (tag == "textarea").then_some("break-word"),
        "overflow-x" | "overflow-y" => match tag {
            "img" | "video" | "canvas" | "iframe" | "svg" => Some("clip"),
            "textarea" => Some("auto"),
            _ => None,
        },
        "unicode-bidi" => matches!(
            tag,
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "center"
                | "dd"
                | "details"
                | "dialog"
                | "dir"
                | "div"
                | "dl"
                | "dt"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "hgroup"
                | "hr"
                | "legend"
                | "li"
                | "main"
                | "menu"
                | "nav"
                | "ol"
                | "p"
                | "pre"
                | "search"
                | "section"
                | "summary"
                | "table"
                | "tbody"
                | "td"
                | "tfoot"
                | "th"
                | "thead"
                | "tr"
                | "ul"
                | "caption"
                | "output"
        )
        .then_some("isolate"),
        _ => None,
    }
}

/// Valor resolvido de uma propriedade simples pela cascata.
pub(crate) fn longhand(s: &mut State, t: Target, name: &str, u: &Units) -> String {
    let (_, inherited) = info(name);
    let names = sources(name);
    let found = winner(s, t, &names).and_then(|(from, v, _)| {
        let v = substitute(s, t, &v)?;
        Some((from, v))
    });
    let from_parent = |s: &mut State| match t.parent(s) {
        Some(p) => value_of(s, p, name),
        None => initial(name, u),
    };
    let Some((from, v)) = found else {
        if let Some(h) = control_hint(s, t, name) {
            return h.into();
        }
        // Herdar `auto`/`currentcolor` é herdar a palavra: vale a cor deste
        // elemento, a menos que alguém acima declare outra.
        if inherited && info(name).0 == "=color" {
            let mut up = t.parent(s);
            while let Some(p) = up {
                if winner(s, p, &names).is_some() {
                    return value_of(s, p, name);
                }
                up = p.parent(s);
            }
            return initial(name, u);
        }
        return if inherited {
            from_parent(s)
        } else {
            initial(name, u)
        };
    };
    if let [k] = v.as_slice() {
        if k.is_ident("inherit") {
            return from_parent(s);
        }
        if k.is_ident("initial") {
            return initial(name, u);
        }
        if ["unset", "revert", "revert-layer"]
            .iter()
            .any(|x| k.is_ident(x))
        {
            return if inherited {
                from_parent(s)
            } else {
                initial(name, u)
            };
        }
    }
    let v = if from == name {
        v
    } else {
        match part(&from, name, &v) {
            Some(v) => v,
            None => return initial(name, u),
        }
    };
    format_value(s, name, &v, u)
}

fn format_value(s: &State, name: &str, v: &[Css], u: &Units) -> String {
    match name {
        "box-shadow" => return shadows(s, u, v, 4),
        "text-shadow" => return shadows(s, u, v, 3),
        "background-position" | "object-position" | "mask-position" => return positions(s, u, v),
        "cursor"
        | "will-change"
        | "transition-property"
        | "animation-name"
        | "font-family"
        | "grid-template-areas" => return text(s, u, v, false),
        "outline-width" | "column-rule-width" => {
            if let [k] = v {
                match k.ident().map(str::to_ascii_lowercase).as_deref() {
                    Some("thin") => return "1px".into(),
                    Some("medium") => return "3px".into(),
                    Some("thick") => return "5px".into(),
                    _ => {}
                }
            }
        }
        "font-weight" => {
            if let [k] = v {
                if k.is_ident("bold") {
                    return "700".into();
                }
                if k.is_ident("normal") {
                    return "400".into();
                }
            }
        }
        "stroke-width" => {
            if let [Css::Number(n)] = v {
                return px(*n);
            }
        }
        // Um número só é `<razão> / 1`.
        "aspect-ratio" => {
            if let [Css::Number(n)] = v {
                return format!("{} / 1", num(*n));
            }
        }
        _ => {}
    }
    let lengths = matches!(
        name,
        "translate"
            | "background-size"
            | "mask-size"
            | "text-indent"
            | "word-spacing"
            | "letter-spacing"
            | "border-spacing"
            | "outline-width"
            | "outline-offset"
            | "column-width"
            | "perspective"
            | "flex-basis"
            | "row-gap"
            | "column-gap"
            | "transform-origin"
            | "perspective-origin"
            | "stroke-dashoffset"
    ) || name.starts_with("scroll-")
        || name.starts_with("margin-")
        || name.starts_with("padding-")
        || name.ends_with("-width")
        || name.ends_with("height")
        || matches!(name, "width" | "top" | "right" | "bottom" | "left");
    let zeroed: Vec<Css>;
    let v = if lengths {
        zeroed = v
            .iter()
            .map(|x| match x {
                Css::Number(0.0) => Css::Dim(0.0, "px".into()),
                _ => x.clone(),
            })
            .collect();
        &zeroed
    } else {
        v
    };
    let colors = name.ends_with("color")
        || name.ends_with("-image")
        || matches!(
            name,
            "fill" | "stroke" | "filter" | "backdrop-filter" | "scrollbar-color" | "background"
        );
    // Palavras-chave não diferenciam maiúsculas.
    match v {
        [Css::Ident(k)] if !colors && !name.starts_with("grid-") && !name.contains("name") => {
            k.to_ascii_lowercase()
        }
        _ => text(s, u, v, colors),
    }
}

// ------------------------------------------------------ montar atalhos

/// Texto de um atalho a partir das partes; `None`: não é atalho.
pub(crate) fn shorthand(s: &mut State, t: Target, name: &str) -> Option<String> {
    let mut get = |n: &str| value_of(s, t, n);
    let pair = |a: String, b: String| if a == b { a } else { format!("{a} {b}") };
    let quad = |v: [String; 4]| {
        let [a, b, c, d] = v;
        if b != d {
            format!("{a} {b} {c} {d}")
        } else if a != c {
            format!("{a} {b} {c}")
        } else if a != b {
            format!("{a} {b}")
        } else {
            a
        }
    };
    Some(match name {
        "margin" | "padding" | "scroll-margin" | "scroll-padding" => {
            quad(SIDES.map(|x| get(&format!("{name}-{x}"))))
        }
        "inset" => quad(SIDES.map(get)),
        "margin-inline" | "margin-block" | "padding-inline" | "padding-block" | "inset-inline"
        | "inset-block" => pair(get(&format!("{name}-start")), get(&format!("{name}-end"))),
        "border-width" | "border-style" | "border-color" => {
            let k = &name[7..];
            quad(SIDES.map(|x| get(&format!("border-{x}-{k}"))))
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" | "outline"
        | "column-rule" => {
            let p = ["width", "style", "color"].map(|k| get(&format!("{name}-{k}")));
            p.join(" ")
        }
        "border" => {
            let sides = SIDES.map(|x| get(&format!("border-{x}")));
            if sides.iter().any(|x| *x != sides[0]) {
                return Some(String::new());
            }
            sides[0].clone()
        }
        "border-radius" => {
            let c = ["top-left", "top-right", "bottom-right", "bottom-left"]
                .map(|x| get(&format!("border-{x}-radius")));
            let h = c
                .clone()
                .map(|x| x.split(' ').next().unwrap_or("").to_string());
            let v = c.map(|x| x.split(' ').next_back().unwrap_or("").to_string());
            let (h, v) = (quad(h), quad(v));
            if h == v {
                h
            } else {
                format!("{h} / {v}")
            }
        }
        "overflow" | "overscroll-behavior" => {
            pair(get(&format!("{name}-x")), get(&format!("{name}-y")))
        }
        "gap" | "grid-gap" => pair(get("row-gap"), get("column-gap")),
        "place-content" | "place-items" | "place-self" => {
            let k = &name[6..];
            pair(get(&format!("align-{k}")), get(&format!("justify-{k}")))
        }
        "flex" => ["flex-grow", "flex-shrink", "flex-basis"]
            .map(get)
            .join(" "),
        "flex-flow" => ["flex-direction", "flex-wrap"].map(get).join(" "),
        "columns" => ["column-width", "column-count"].map(get).join(" "),
        "grid-column" | "grid-row" => {
            let (a, b) = (get(&format!("{name}-start")), get(&format!("{name}-end")));
            if b == "auto" || a == b {
                a
            } else {
                format!("{a} / {b}")
            }
        }
        "list-style" => ["list-style-position", "list-style-image", "list-style-type"]
            .map(get)
            .join(" "),
        "text-decoration" => {
            let mut out = get("text-decoration-line");
            let style = get("text-decoration-style");
            if style != "solid" {
                out = format!("{out} {style}");
            }
            let c = get("text-decoration-color");
            if c != get("color") {
                out = format!("{out} {c}");
            }
            out
        }
        "font" => {
            let mut out = String::new();
            for (k, normal) in [("font-style", "normal"), ("font-weight", "400")] {
                let v = get(k);
                if v != normal {
                    out.push_str(&v);
                    out.push(' ');
                }
            }
            out.push_str(&get("font-size"));
            let lh = get("line-height");
            if lh != "normal" {
                out.push_str(" / ");
                out.push_str(&lh);
            }
            out.push(' ');
            out.push_str(&get("font-family"));
            out
        }
        "background" => {
            let lists = [
                "image",
                "repeat",
                "attachment",
                "position",
                "size",
                "origin",
                "clip",
            ]
            .map(|k| layers(&get(&format!("background-{k}"))));
            let n = lists[0].len();
            let at = |k: usize, i: usize| lists[k][i % lists[k].len()].clone();
            let bg = get("background-color");
            let mut out = Vec::new();
            for i in 0..n {
                let c = if i + 1 == n {
                    format!("{bg} ")
                } else {
                    String::new()
                };
                let [im, r, a, p, z, o, cl] = std::array::from_fn(|k| at(k, i));
                out.push(format!("{c}{im} {r} {a} {p} / {z} {o} {cl}"));
            }
            out.join(", ")
        }
        "transition" => {
            let lists = [
                "property",
                "duration",
                "timing-function",
                "delay",
                "behavior",
            ]
            .map(|k| layers(&get(&format!("transition-{k}"))));
            timeline(&lists, &["", "0s", "ease", "0s", "normal"], &[1])
        }
        "animation" => {
            let lists = [
                "duration",
                "timing-function",
                "delay",
                "iteration-count",
                "direction",
                "fill-mode",
                "play-state",
                "name",
            ]
            .map(|k| layers(&get(&format!("animation-{k}"))));
            timeline(
                &lists,
                &["0s", "ease", "0s", "1", "normal", "none", "running", "none"],
                &[0],
            )
        }
        _ => return None,
    })
}

/// Itens de `transition`/`animation` sem as partes no valor inicial. O
/// atraso só faz sentido depois da duração: com ele, as duas aparecem.
fn timeline(lists: &[Vec<String>], defaults: &[&str], duration: &[usize]) -> String {
    let n = lists.iter().map(Vec::len).max().unwrap_or(1);
    let delay = duration[0] + 2;
    let mut out = Vec::new();
    for i in 0..n {
        let at = |k: usize| &lists[k][i % lists[k].len()];
        let parts: Vec<&str> = (0..lists.len())
            .filter(|&k| at(k) != defaults[k] || (k == duration[0] && at(delay) != defaults[delay]))
            .map(|k| at(k).as_str())
            .collect();
        out.push(if parts.is_empty() {
            defaults.last().map_or(String::new(), |d| d.to_string())
        } else {
            parts.join(" ")
        });
    }
    out.join(", ")
}

/// Separa uma lista pelas vírgulas de fora dos parênteses.
fn layers(v: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0;
    for c in v.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(l) = out.last_mut() {
            l.push(c);
        }
    }
    out.iter().map(|x| x.trim().to_string()).collect()
}

/// Propriedade física de uma lógica (`margin-inline-start` → `margin-left`).
pub(crate) fn physical(name: &str, rtl: impl FnOnce() -> bool) -> Option<String> {
    let size = |p: &str| {
        let axis = name.strip_prefix(p)?;
        match axis {
            "inline-size" => Some(format!("{p}width")),
            "block-size" => Some(format!("{p}height")),
            _ => None,
        }
    };
    if let Some(n) = size("").or_else(|| size("min-")).or_else(|| size("max-")) {
        return Some(n);
    }
    let (before, after) = name
        .split_once("-inline-")
        .map(|(a, b)| (a, (true, b)))
        .or_else(|| name.split_once("-block-").map(|(a, b)| (a, (false, b))))?;
    if !matches!(
        before,
        "margin" | "padding" | "inset" | "border" | "scroll-margin" | "scroll-padding"
    ) {
        return None;
    }
    let (inline, rest) = after;
    let (end, tail) = if let Some(t) = rest.strip_prefix("start") {
        (false, t)
    } else {
        (true, rest.strip_prefix("end")?)
    };
    let side = match (inline, end) {
        (false, false) => "top",
        (false, true) => "bottom",
        (true, end) => {
            if end != rtl() {
                "right"
            } else {
                "left"
            }
        }
    };
    Some(if before == "inset" {
        side.to_string()
    } else {
        format!("{before}-{side}{tail}")
    })
}
