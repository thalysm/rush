//! Interpretação de declarações CSS em campos do estilo computado.

use std::sync::Arc;

use crate::computed::*;
use crate::BgBox;
use rush_css::{parse_color, Value};
use rush_gfx::{Color, Line};

/// Contexto para resolver unidades relativas.
#[derive(Clone, Copy, Debug)]
pub struct LenCtx {
    pub font_size: f32,
    pub root_font: f32,
    pub vw: f32,
    pub vh: f32,
    /// Fonte do elemento, para `ch`/`ex`/`cap`/`ic` (sem ela, valores de
    /// reserva).
    pub font: Option<rush_gfx::FontSpec>,
    /// Altura de linha do elemento e da raiz (`lh`, `rlh`), em px.
    pub lh: f32,
    pub rlh: f32,
    /// Content box do contêiner de consulta mais próximo (`cqw`, `cqh`...);
    /// sem contêiner, a janela.
    pub cq: (f32, f32),
    /// Modo de compatibilidade: medidas sem unidade valem px.
    pub quirks: bool,
    /// A pessoa prefere o tema escuro (`color-scheme: light dark`).
    pub dark: bool,
}

impl LenCtx {
    /// Contexto com fonte `font_size`, raiz `root_font` e janela `vw`×`vh`
    /// (alturas de linha `normal` e a janela como contêiner).
    pub const fn new(font_size: f32, root_font: f32, vw: f32, vh: f32) -> LenCtx {
        LenCtx {
            font_size,
            root_font,
            vw,
            vh,
            font: None,
            lh: font_size * 1.2,
            rlh: root_font * 1.2,
            cq: (vw, vh),
            dark: false,
            quirks: false,
        }
    }

    /// `v` em px, sem depender de nenhuma caixa (porcentagem: `None`).
    pub fn px(&self, v: &Value) -> Option<f32> {
        match length(v, self)? {
            Len::Px(p) => Some(p),
            _ => None,
        }
    }

    fn font_units(&self) -> crate::units::FontUnits {
        self.font
            .as_ref()
            .map_or(crate::units::FontUnits::FALLBACK, crate::units::font_units)
    }
}

/// Combinação linear px + % usada para avaliar `calc()`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lin {
    px: f32,
    pct: f32,
}

fn unit_px(n: f32, unit: &str, c: &LenCtx) -> Option<f32> {
    Some(match unit {
        "px" => n,
        "em" => n * c.font_size,
        "rem" => n * c.root_font,
        "ch" => n * c.font_size * c.font_units().ch,
        "ex" => n * c.font_size * c.font_units().ex,
        "cap" => n * c.font_size * c.font_units().cap,
        "ic" => n * c.font_size * c.font_units().ic,
        "rex" | "rch" | "rcap" | "ric" => {
            // Da raiz: a fonte dela não está à mão; proporção de reserva.
            let u = crate::units::FontUnits::FALLBACK;
            n * c.root_font
                * match unit {
                    "rex" => u.ex,
                    "rch" => u.ch,
                    "rcap" => u.cap,
                    _ => u.ic,
                }
        }
        "lh" => n * c.lh,
        "rlh" => n * c.rlh,
        "cqw" | "cqi" => n * c.cq.0 / 100.0,
        "cqh" | "cqb" => n * c.cq.1 / 100.0,
        "cqmin" => n * c.cq.0.min(c.cq.1) / 100.0,
        "cqmax" => n * c.cq.0.max(c.cq.1) / 100.0,
        "pt" => n * 4.0 / 3.0,
        "pc" => n * 16.0,
        "in" => n * 96.0,
        "cm" => n * 96.0 / 2.54,
        "mm" => n * 96.0 / 25.4,
        "q" => n * 96.0 / 101.6,
        "vw" => n * c.vw / 100.0,
        "vh" => n * c.vh / 100.0,
        "vmin" => n * c.vw.min(c.vh) / 100.0,
        "vmax" => n * c.vw.max(c.vh) / 100.0,
        "dvh" | "svh" | "lvh" => n * c.vh / 100.0,
        "dvw" | "svw" | "lvw" => n * c.vw / 100.0,
        _ => return None,
    })
}

fn lin(v: &Value, c: &LenCtx) -> Option<Lin> {
    match v {
        Value::Number(n) => Some(Lin { px: *n, pct: 0.0 }),
        Value::Dim(n, u) => Some(Lin {
            px: unit_px(*n, u, c)?,
            pct: 0.0,
        }),
        Value::Percent(p) => Some(Lin { px: 0.0, pct: *p }),
        // Constantes de `calc()`; `infinity` aparece em `rounded-full`.
        Value::Ident(i) => {
            let px = match i.to_ascii_lowercase().as_str() {
                "infinity" => 1e7,
                "-infinity" => -1e7,
                "pi" => std::f32::consts::PI,
                "e" => std::f32::consts::E,
                _ => return None,
            };
            Some(Lin { px, pct: 0.0 })
        }
        Value::Func(name, args) => match &**name {
            "calc" | "" => calc(args, c),
            "min" | "max" | "clamp" => minmax(name, args, c),
            _ => None,
        },
        _ => None,
    }
}

/// Avalia `a + b - c * 2 / 4` respeitando precedência de `*` e `/`.
fn calc(args: &[Value], c: &LenCtx) -> Option<Lin> {
    calc_by(args, &|v| lin(v, c))
}

/// `calc()` com folhas interpretadas por `leaf` (comprimentos, ângulos).
fn calc_by(args: &[Value], leaf: &dyn Fn(&Value) -> Option<Lin>) -> Option<Lin> {
    let mut total = Lin { px: 0.0, pct: 0.0 };
    let mut sign = 1.0;
    let mut i = 0;
    while i < args.len() {
        let mut term = leaf(&args[i])?;
        i += 1;
        while i + 1 < args.len() {
            match &args[i] {
                Value::Delim('*') => {
                    let k = match unitless(&args[i + 1]) {
                        Some(n) => n,
                        None => {
                            // `2 * 10px`: o termo atual é o escalar.
                            let l = leaf(&args[i + 1])?;
                            let k = term.px;
                            term = l;
                            k
                        }
                    };
                    term.px *= k;
                    term.pct *= k;
                }
                Value::Slash => {
                    // Inclusive entre parênteses: `1rem / (0.9 * 16)`.
                    let n = unitless(&args[i + 1]).filter(|n| *n != 0.0)?;
                    term.px /= n;
                    term.pct /= n;
                }
                _ => break,
            }
            i += 2;
        }
        total.px += sign * term.px;
        total.pct += sign * term.pct;
        match args.get(i) {
            Some(Value::Delim('+')) => sign = 1.0,
            Some(Value::Delim('-')) => sign = -1.0,
            // `- 10px` pode ter sido lido como número negativo colado.
            Some(Value::Number(_) | Value::Dim(..) | Value::Percent(_)) => {
                sign = 1.0;
                continue;
            }
            None => break,
            _ => return None,
        }
        i += 1;
    }
    Some(total)
}

/// `min()`, `max()`, `clamp()`. Com unidades mistas, prefere o termo em px
/// (aproximação: `min(100%, 1200px)` vira 1200px).
fn minmax(name: &str, args: &[Value], c: &LenCtx) -> Option<Lin> {
    let parts: Vec<Lin> = args
        .split(|v| *v == Value::Comma)
        .map(|p| {
            if p.len() == 1 {
                lin(&p[0], c)
            } else {
                calc(p, c)
            }
        })
        .collect::<Option<_>>()?;
    if parts.is_empty() {
        return None;
    }
    if parts.iter().all(|l| l.pct == 0.0) {
        let px = parts.iter().map(|l| l.px);
        let v = match name {
            "min" => px.fold(f32::INFINITY, f32::min),
            "max" => px.fold(f32::NEG_INFINITY, f32::max),
            _ => {
                let v: Vec<f32> = px.collect();
                if v.len() != 3 {
                    return None;
                }
                v[1].clamp(v[0], v[2].max(v[0]))
            }
        };
        return Some(Lin { px: v, pct: 0.0 });
    }
    if name == "clamp" && parts.len() == 3 {
        return Some(parts[1]);
    }
    parts
        .iter()
        .copied()
        .find(|l| l.pct == 0.0)
        .or(parts.first().copied())
}

/// Há `min()`, `max()` ou `clamp()` em algum nível?
fn has_minmax(v: &Value) -> bool {
    match v {
        Value::Func(n, a) => matches!(&**n, "min" | "max" | "clamp") || a.iter().any(has_minmax),
        _ => false,
    }
}

/// Comprimento como árvore: ao contrário de [`lin`], `min()`/`max()` com
/// unidades mistas ficam exatos e só se resolvem no layout.
fn expr(v: &Value, c: &LenCtx) -> Option<LenExpr> {
    if !has_minmax(v) {
        return lin(v, c).map(|l| LenExpr::Lin(l.px, l.pct));
    }
    let Value::Func(name, args) = v else {
        return None;
    };
    let list = || -> Option<Vec<LenExpr>> {
        args.split(|v| *v == Value::Comma)
            .map(|p| expr_sum(p, c))
            .collect()
    };
    match &**name {
        "calc" | "" => expr_sum(args, c),
        "min" => Some(LenExpr::Min(list()?)),
        "max" => Some(LenExpr::Max(list()?)),
        "clamp" => {
            let [lo, mid, hi]: [LenExpr; 3] = list()?.try_into().ok()?;
            Some(LenExpr::Max(vec![lo, LenExpr::Min(vec![mid, hi])]))
        }
        _ => None,
    }
}

/// `a + b * 2 - c` com termos que podem ser `min()`/`max()`.
fn expr_sum(args: &[Value], c: &LenCtx) -> Option<LenExpr> {
    if !args.iter().any(has_minmax) {
        return calc(args, c).map(|l| LenExpr::Lin(l.px, l.pct));
    }
    let mut out = Vec::new();
    let mut sign = 1.0;
    let mut i = 0;
    while i < args.len() {
        let mut k = sign;
        // Fator escalar antes ou depois do termo: `2 * min(...)`.
        let mut term = match &args[i] {
            v if args.get(i + 1) == Some(&Value::Delim('*')) && unitless(v).is_some() => {
                k *= unitless(v)?;
                i += 2;
                expr(args.get(i)?, c)?
            }
            v => expr(v, c)?,
        };
        i += 1;
        while let Some(op) = args.get(i) {
            let by = match op {
                Value::Delim('*') => args.get(i + 1).and_then(unitless)?,
                Value::Slash => 1.0 / args.get(i + 1).and_then(unitless).filter(|n| *n != 0.0)?,
                _ => break,
            };
            k *= by;
            i += 2;
        }
        if let LenExpr::Lin(px, p) = &mut term {
            *px *= k;
            *p *= k;
            k = 1.0;
        }
        out.push((k, term));
        match args.get(i) {
            Some(Value::Delim('+')) => sign = 1.0,
            Some(Value::Delim('-')) => sign = -1.0,
            None => break,
            _ => return None,
        }
        i += 1;
    }
    Some(match out.as_slice() {
        [(k, e)] if *k == 1.0 => e.clone(),
        _ => LenExpr::Sum(out),
    })
}

pub fn length(v: &Value, c: &LenCtx) -> Option<Len> {
    if let Some(k) = v.ident() {
        match k.to_ascii_lowercase().as_str() {
            "auto" => return Some(Len::Auto),
            "fit-content" | "-webkit-fit-content" | "-moz-fit-content" => {
                return Some(Len::Fit(Fit::Content))
            }
            "max-content" | "-webkit-max-content" => return Some(Len::Fit(Fit::Max)),
            "min-content" | "-webkit-min-content" => return Some(Len::Fit(Fit::Min)),
            "stretch" | "-webkit-fill-available" => return Some(Len::Fit(Fit::Stretch)),
            _ => {}
        }
    }
    if has_minmax(v) {
        return Some(expr(v, c)?.into_len());
    }
    let l = lin(v, c)?;
    Some(if l.pct == 0.0 {
        Len::Px(l.px)
    } else if l.px == 0.0 {
        Len::Pct(l.pct)
    } else {
        Len::Calc(l.px, l.pct)
    })
}

fn px(v: &Value, c: &LenCtx) -> Option<f32> {
    match length(v, c)? {
        Len::Px(p) => Some(p),
        _ => None,
    }
}

/// Expande 1–4 valores para topo, direita, base, esquerda.
fn four<T: Copy>(vals: &[T]) -> Option<[T; 4]> {
    Some(match *vals {
        [a] => [a, a, a, a],
        [a, b] => [a, b, a, b],
        [a, b, c] => [a, b, c, b],
        [a, b, c, d] => [a, b, c, d],
        _ => return None,
    })
}

fn border_width_kw(v: &Value, c: &LenCtx) -> Option<f32> {
    match v.ident() {
        Some("thin") => Some(1.0),
        Some("medium") => Some(3.0),
        Some("thick") => Some(5.0),
        _ => px(v, c).filter(|w| *w >= 0.0),
    }
}

fn border_style_kw(v: &Value) -> Option<Line> {
    Line::parse(v.ident()?)
}

fn color_or_current(v: &Value, s: &ComputedStyle) -> Option<Color> {
    if v.is_ident("currentcolor") {
        return Some(s.color);
    }
    parse_color(v)
}

/// Lê `border: 1px solid red` (qualquer ordem).
fn border_shorthand(vals: &[Value], c: &LenCtx) -> Option<(f32, Line, Option<Color>)> {
    let mut width = None;
    let mut style = None;
    let mut color = None;
    for v in vals {
        if let Some(st) = border_style_kw(v) {
            style = Some(st);
        } else if let Some(w) = border_width_kw(v, c) {
            width = Some(w);
        } else if v.is_ident("currentcolor") {
            color = None;
        } else {
            color = Some(parse_color(v)?);
        }
    }
    Some((width.unwrap_or(3.0), style.unwrap_or_default(), color))
}

fn side_index(name: &str) -> Option<usize> {
    Some(match name {
        "top" => TOP,
        "right" => RIGHT,
        "bottom" => BOTTOM,
        "left" => LEFT,
        _ => return None,
    })
}

fn font_size_kw(v: &Value, parent: f32) -> Option<f32> {
    Some(match v.ident()? {
        "xx-small" => 9.0,
        "x-small" => 10.0,
        "small" => 13.0,
        "medium" => 16.0,
        "large" => 18.0,
        "x-large" => 24.0,
        "xx-large" => 32.0,
        "xxx-large" => 48.0,
        "smaller" => parent * 0.833,
        "larger" => parent * 1.2,
        _ => return None,
    })
}

fn font_size(v: &Value, c: &LenCtx) -> Option<f32> {
    if let Some(s) = font_size_kw(v, c.font_size) {
        return Some(s);
    }
    match length(v, c)? {
        Len::Px(p) if p >= 0.0 => Some(p),
        Len::Pct(p) => Some(c.font_size * p / 100.0),
        Len::Calc(px, p) => Some(px + c.font_size * p / 100.0),
        _ => None,
    }
}

fn font_weight(v: &Value, parent: u16) -> Option<u16> {
    match v {
        Value::Number(n) if (1.0..=1000.0).contains(n) => Some(*n as u16),
        Value::Ident(i) => Some(match i.to_ascii_lowercase().as_str() {
            "normal" => 400,
            "bold" => 700,
            "bolder" => (parent + 300).min(900),
            "lighter" => parent.saturating_sub(300).max(100),
            _ => return None,
        }),
        _ => None,
    }
}

/// Nomes de `font-family` separados por vírgula: identificadores
/// consecutivos formam um nome (`Segoe UI`), strings valem inteiras.
fn family_names(vals: &[Value]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for v in vals {
        match v {
            Value::Ident(s) => {
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(s);
            }
            Value::Str(s) => cur.push_str(s),
            Value::Comma if !cur.is_empty() => out.push(std::mem::take(&mut cur)),
            _ => {}
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Aplica `font-family`: lista de ids e o indicador `mono`.
fn apply_family(s: &mut ComputedStyle, vals: &[Value]) -> bool {
    let names = family_names(vals);
    if names.is_empty() {
        return false;
    }
    let mut ids = [0u32; 4];
    for (slot, n) in ids.iter_mut().zip(names.iter()) {
        *slot = rush_gfx::family::id(n);
    }
    let mono_words = ["mono", "courier", "consolas", "menlo", "monaco", "code"];
    s.mono = names.iter().take(3).any(|f| {
        let f = f.to_ascii_lowercase();
        mono_words.iter().any(|m| f.contains(m))
    });
    s.families = ids;
    true
}

/// Número puro, inclusive `calc(1.75 / 1.25)` e `(0.9 * 16)` (sem unidades).
fn unitless(v: &Value) -> Option<f32> {
    fn pure(vals: &[Value]) -> bool {
        vals.iter().all(|v| match v {
            Value::Number(_) | Value::Slash | Value::Delim(_) => true,
            Value::Func(n, a) => matches!(&**n, "calc" | "") && pure(a),
            _ => false,
        })
    }
    match v {
        Value::Number(n) => Some(*n),
        Value::Func(n, a) if matches!(&**n, "calc" | "") && pure(a) => {
            let c = LenCtx::new(0.0, 0.0, 0.0, 0.0);
            calc(a, &c).map(|l| l.px)
        }
        _ => None,
    }
}

fn line_height(v: &Value, c: &LenCtx) -> Option<LineHeight> {
    if let Some(n) = unitless(v) {
        return Some(LineHeight::Factor(n));
    }
    Some(match v {
        Value::Ident(i) if i.eq_ignore_ascii_case("normal") => LineHeight::Normal,
        Value::Percent(p) => LineHeight::Px(c.font_size * p / 100.0),
        other => match length(other, c)? {
            Len::Px(p) => LineHeight::Px(p),
            _ => return None,
        },
    })
}

fn list_style_kw(s: &str) -> Option<ListStyle> {
    Some(match s {
        "none" => ListStyle::None,
        "disc" => ListStyle::Disc,
        "circle" => ListStyle::Circle,
        "square" => ListStyle::Square,
        "decimal" | "decimal-leading-zero" => ListStyle::Decimal,
        "lower-alpha" | "lower-latin" => ListStyle::LowerAlpha,
        "upper-alpha" | "upper-latin" => ListStyle::UpperAlpha,
        "lower-roman" => ListStyle::LowerRoman,
        "upper-roman" => ListStyle::UpperRoman,
        "disclosure-open" => ListStyle::DisclosureOpen,
        "disclosure-closed" => ListStyle::DisclosureClosed,
        _ => return None,
    })
}

fn align_kw(k: &str) -> Option<Align> {
    Some(match k {
        "stretch" | "normal" => Align::Stretch,
        "baseline" => Align::Baseline,
        "flex-start" | "start" | "self-start" | "first" | "left" => Align::Start,
        "flex-end" | "end" | "self-end" | "last" | "right" => Align::End,
        "center" => Align::Center,
        _ => return None,
    })
}

fn align_self_kw(k: &str) -> Option<Option<Align>> {
    if k == "auto" {
        Some(None)
    } else {
        align_kw(k).map(Some)
    }
}

fn place_pair<T: Copy>(vals: &[Value], parse: impl Fn(&str) -> Option<T>) -> Option<(T, T)> {
    let mut kws = vals
        .iter()
        .filter_map(|v| v.ident())
        .map(|k| k.to_ascii_lowercase())
        .filter(|k| k != "safe" && k != "unsafe");
    let first = parse(&kws.next()?)?;
    let second = match kws.next() {
        Some(k) => parse(&k)?,
        None => first,
    };
    Some((first, second))
}

fn justify_kw(k: &str) -> Option<Justify> {
    Some(match k {
        "normal" | "stretch" => Justify::Stretch,
        "flex-start" | "baseline" => Justify::FlexStart,
        "flex-end" => Justify::FlexEnd,
        "start" => Justify::Start,
        "end" => Justify::End,
        "left" => Justify::Left,
        "right" => Justify::Right,
        "center" => Justify::Center,
        "space-between" => Justify::SpaceBetween,
        "space-around" => Justify::SpaceAround,
        "space-evenly" => Justify::SpaceEvenly,
        _ => return None,
    })
}

/// A última palavra-chave da lista (`safe center` → `center`).
fn last_kw(vals: &[Value]) -> Option<String> {
    vals.iter()
        .rev()
        .find_map(|v| v.ident())
        .map(|k| k.to_ascii_lowercase())
}

fn angle_deg(v: &Value) -> Option<f32> {
    match v {
        Value::Dim(n, u) => Some(match &**u {
            "deg" => *n,
            "turn" => n * 360.0,
            "rad" => n.to_degrees(),
            "grad" => n * 0.9,
            _ => return None,
        }),
        Value::Number(n) if *n == 0.0 => Some(0.0),
        _ => None,
    }
}

/// Posição (`at top left`, `50% 0%`) em frações da caixa.
fn position_frac(vals: &[&Value]) -> (f32, f32) {
    let mut x = None;
    let mut y = None;
    for v in vals {
        match v {
            Value::Ident(k) => match k.to_ascii_lowercase().as_str() {
                "left" => x = Some(0.0),
                "right" => x = Some(1.0),
                "top" => y = Some(0.0),
                "bottom" => y = Some(1.0),
                _ => {}
            },
            Value::Percent(p) if x.is_none() => x = Some(p / 100.0),
            Value::Percent(p) => y = Some(p / 100.0),
            _ => {}
        }
    }
    (x.unwrap_or(0.5), y.unwrap_or(0.5))
}

/// `linear-gradient(...)` / `radial-gradient(...)` / `conic-gradient(...)`.
fn gradient(name: &str, args: &[Value], s: &ComputedStyle, c: &LenCtx) -> Option<GradSpec> {
    let name = name.trim_start_matches("-webkit-");
    let radial = name.contains("radial");
    let conic = name.contains("conic");
    if !radial && !conic && !name.contains("linear") {
        return None;
    }
    let mut spec = GradSpec {
        radial,
        conic,
        angle: if conic { 0.0 } else { 180.0 },
        corner: None,
        circle: false,
        extent: RadialExtent::FarthestCorner,
        at: (0.5, 0.5),
        stops: Vec::new(),
        repeating: name.starts_with("repeating"),
    };
    let color = |v: &Value| {
        if v.is_ident("currentcolor") {
            Some(s.color)
        } else {
            parse_color(v)
        }
    };
    for (i, part) in args.split(|v| *v == Value::Comma).enumerate() {
        // `in oklab`, `in oklch longer hue`: o espaço de interpolação é ignorado.
        let end = part
            .iter()
            .position(|v| v.is_ident("in"))
            .unwrap_or(part.len());
        let part: Vec<&Value> = part[..end].iter().collect();
        let Some(&first) = part.first() else { continue };
        if let Some(col) = color(first) {
            let mut positions = part[1..].iter().filter_map(|v| match v {
                Value::Percent(p) => Some(Some(Len::Pct(*p))),
                Value::Number(n) if *n == 0.0 => Some(Some(Len::Px(0.0))),
                Value::Dim(..) if conic => angle_deg(v).map(|deg| Some(Len::Pct(deg / 3.6))),
                Value::Dim(..) | Value::Func(..) => Some(length(v, c)),
                _ => None,
            });
            spec.stops.push((col, positions.next().flatten()));
            if let Some(Some(second)) = positions.next() {
                spec.stops.push((col, Some(second)));
            }
            continue;
        }
        if i > 0 {
            // Dica de cor (`, 30%,`) ou valor desconhecido: ignora.
            continue;
        }
        if conic {
            let at = part.iter().position(|v| v.is_ident("at"));
            if let Some(k) = at {
                spec.at = position_frac(&part[k + 1..]);
            }
            let head = &part[..at.unwrap_or(part.len())];
            for (j, v) in head.iter().enumerate() {
                if v.is_ident("from") {
                    if let Some(ang) = head.get(j + 1).and_then(|x| angle_deg(x)) {
                        spec.angle = ang;
                    }
                }
            }
        } else if radial {
            spec.circle = part.iter().any(|v| v.is_ident("circle"));
            let at = part.iter().position(|v| v.is_ident("at"));
            if let Some(k) = at {
                spec.at = position_frac(&part[k + 1..]);
            }
            let mut sizes = Vec::new();
            for v in &part[..at.unwrap_or(part.len())] {
                match v.ident().map(|k| k.to_ascii_lowercase()).as_deref() {
                    Some("closest-side") => spec.extent = RadialExtent::ClosestSide,
                    Some("closest-corner") => spec.extent = RadialExtent::ClosestCorner,
                    Some("farthest-side") => spec.extent = RadialExtent::FarthestSide,
                    Some("farthest-corner") => spec.extent = RadialExtent::FarthestCorner,
                    Some(_) => {}
                    None => {
                        if let Some(l) =
                            length(v, c).filter(|l| !matches!(l, Len::Auto | Len::Fit(_)))
                        {
                            sizes.push(l);
                        }
                    }
                }
            }
            match sizes[..] {
                [r] => {
                    spec.extent = RadialExtent::Explicit(r, r);
                    spec.circle = true;
                }
                [rx, ry, ..] => spec.extent = RadialExtent::Explicit(rx, ry),
                _ => {}
            }
        } else if let Some(a) = angle_deg(first) {
            spec.angle = a;
        } else if first.is_ident("to") {
            let (mut dx, mut dy) = (0.0f32, 0.0f32);
            for v in &part[1..] {
                match v.ident().map(|k| k.to_ascii_lowercase()).as_deref() {
                    Some("left") => dx = -1.0,
                    Some("right") => dx = 1.0,
                    Some("top") => dy = -1.0,
                    Some("bottom") => dy = 1.0,
                    _ => {}
                }
            }
            if dx != 0.0 && dy != 0.0 {
                spec.corner = Some((dx, dy));
            } else {
                spec.angle = dy.atan2(dx).to_degrees() + 90.0;
            }
        }
    }
    (!spec.stops.is_empty()).then_some(spec)
}

/// Partes do atalho `background` (ou `mask`), já separadas.
#[derive(Default)]
struct BgParts {
    layers: Vec<BgImage>,
    color: Option<Color>,
    size: Option<BgSize>,
    position: Option<[BgPos; 2]>,
    repeat: Option<[bool; 2]>,
}

/// Uma imagem de camada (`url()` ou degradê).
pub(crate) fn bg_image(v: &Value, s: &ComputedStyle, c: &LenCtx) -> Option<BgImage> {
    match v {
        Value::Func(f, args) if f.contains("gradient") => {
            gradient(f, args, s, c).map(|g| BgImage::Gradient(Arc::new(g)))
        }
        Value::Url(u) => Some(BgImage::Url(Arc::from(&**u))),
        Value::Func(f, args) if f.eq_ignore_ascii_case("url") => match args.first() {
            Some(Value::Str(u)) => Some(BgImage::Url(Arc::from(&**u))),
            _ => None,
        },
        _ => None,
    }
}

/// Palavras de `background-position` / `mask-position`.
fn is_pos_keyword(v: &Value) -> bool {
    ["left", "right", "top", "bottom", "center"]
        .iter()
        .any(|k| v.is_ident(k))
}

/// Camadas de `background` / `background-image`, a cor, o tamanho, a
/// posição e a repetição (os três últimos da primeira camada que os traz:
/// valem para todas).
fn bg_layers(vals: &[Value], s: &ComputedStyle, c: &LenCtx) -> BgParts {
    let mut out = BgParts::default();
    for layer in vals.split(|v| *v == Value::Comma) {
        let (mut pos, mut size, mut rep) = (Vec::new(), Vec::new(), Vec::new());
        let mut after_slash = false;
        for v in layer {
            if let Some(img) = bg_image(v, s, c) {
                out.layers.push(img);
                continue;
            }
            match v {
                Value::Slash => after_slash = true,
                Value::Ident(k) if k.eq_ignore_ascii_case("cover") => {
                    out.size = Some(BgSize::Cover)
                }
                Value::Ident(k) if k.eq_ignore_ascii_case("contain") => {
                    out.size = Some(BgSize::Contain)
                }
                Value::Ident(k)
                    if [
                        "repeat",
                        "no-repeat",
                        "repeat-x",
                        "repeat-y",
                        "space",
                        "round",
                    ]
                    .iter()
                    .any(|r| k.eq_ignore_ascii_case(r)) =>
                {
                    rep.push(v.clone())
                }
                Value::Ident(k) if after_slash && k.eq_ignore_ascii_case("auto") => {
                    size.push(v.clone())
                }
                _ if is_pos_keyword(v) && !after_slash => pos.push(v.clone()),
                Value::Number(_) | Value::Percent(_) | Value::Dim(..) => {
                    if after_slash {
                        size.push(v.clone());
                    } else {
                        pos.push(v.clone());
                    }
                }
                other => {
                    if let Some(c) = color_or_current(other, s) {
                        out.color = Some(c);
                    }
                }
            }
        }
        if out.position.is_none() && !pos.is_empty() {
            out.position = bg_position(&pos, c);
        }
        if out.size.is_none() && !size.is_empty() {
            out.size = bg_size(&size, c);
        }
        if out.repeat.is_none() && !rep.is_empty() {
            out.repeat = bg_repeat(&rep);
        }
    }
    out
}

/// `background-size` / `mask-size` de uma camada.
pub(crate) fn bg_size(vals: &[Value], c: &LenCtx) -> Option<BgSize> {
    match vals {
        [v] if v.is_ident("cover") => Some(BgSize::Cover),
        [v] if v.is_ident("contain") => Some(BgSize::Contain),
        [v] if v.is_ident("auto") => Some(BgSize::Auto),
        [v] => Some(BgSize::Explicit(length(v, c)?, Len::Auto)),
        [a, b] if a.is_ident("auto") && b.is_ident("auto") => Some(BgSize::Auto),
        [a, b] => Some(BgSize::Explicit(length(a, c)?, length(b, c)?)),
        _ => None,
    }
}

/// `background-position` / `mask-position` de uma camada (1 a 4 valores,
/// com deslocamento a partir das bordas: `right 10px bottom 20px`).
pub(crate) fn bg_position(vals: &[Value], c: &LenCtx) -> Option<[BgPos; 2]> {
    if vals.is_empty() || vals.len() > 4 {
        return None;
    }
    let lp = |v: &Value| -> Option<BgPos> {
        match length(v, c)? {
            Len::Px(px) => Some(BgPos { frac: 0.0, px }),
            Len::Pct(p) => Some(BgPos {
                frac: p / 100.0,
                px: 0.0,
            }),
            Len::Calc(px, p) => Some(BgPos {
                frac: p / 100.0,
                px,
            }),
            _ => None,
        }
    };
    // Só a sintaxe de 3 e 4 valores tem deslocamento depois da palavra.
    let offsets = vals.len() >= 3;
    let mut out: [Option<BgPos>; 2] = [None, None];
    // Próximo eixo para valores sem palavra (x, depois y).
    let mut slot = 0usize;
    let mut i = 0;
    while i < vals.len() {
        let v = &vals[i];
        i += 1;
        let k = v.ident().map(str::to_ascii_lowercase);
        match k.as_deref() {
            Some(k @ ("left" | "right" | "top" | "bottom")) => {
                let axis = usize::from(matches!(k, "top" | "bottom"));
                let mut off = BgPos::default();
                if offsets {
                    if let Some(o) = vals.get(i).and_then(&lp) {
                        off = o;
                        i += 1;
                    }
                }
                out[axis] = Some(if matches!(k, "right" | "bottom") {
                    BgPos {
                        frac: 1.0 - off.frac,
                        px: -off.px,
                    }
                } else {
                    off
                });
                slot = 1 - axis;
            }
            Some("center") => {
                if out[slot].is_some() {
                    slot = 1 - slot;
                }
                out[slot] = Some(BgPos::CENTER);
                slot = 1 - slot;
            }
            _ => {
                let p = lp(v)?;
                if out[slot].is_some() {
                    slot = 1 - slot;
                }
                out[slot] = Some(p);
                slot = 1 - slot;
            }
        }
    }
    Some([
        out[0].unwrap_or(BgPos::CENTER),
        out[1].unwrap_or(BgPos::CENTER),
    ])
}

/// `background-repeat` / `mask-repeat` de uma camada: repete em (x, y)?
/// `space` e `round` repetem como `repeat`.
pub(crate) fn bg_repeat(vals: &[Value]) -> Option<[bool; 2]> {
    let one = |v: &Value| match v.ident()?.to_ascii_lowercase().as_str() {
        "repeat" | "space" | "round" => Some(true),
        "no-repeat" => Some(false),
        _ => None,
    };
    match vals {
        [v] if v.is_ident("repeat-x") => Some([true, false]),
        [v] if v.is_ident("repeat-y") => Some([false, true]),
        [v] => one(v).map(|r| [r, r]),
        [a, b] => Some([one(a)?, one(b)?]),
        _ => None,
    }
}

/// O único valor de uma camada.
fn one(l: &[Value]) -> Option<&Value> {
    match l {
        [v] => Some(v),
        _ => None,
    }
}

/// Lista separada por vírgulas, uma entrada por camada.
fn per_layer<T>(vals: &[Value], f: impl Fn(&[Value]) -> Option<T>) -> Option<Vec<T>> {
    vals.split(|v| *v == Value::Comma).map(f).collect()
}

/// `mask-*` / `-webkit-mask-*`. Devolve `false` se não é uma delas.
fn apply_mask(s: &mut ComputedStyle, name: &str, vals: &[Value], c: &LenCtx) -> bool {
    let name = name.strip_prefix("-webkit-").unwrap_or(name);
    if !name.starts_with("mask") {
        return false;
    }
    let composite = |v: &Value| -> Option<MaskComposite> {
        Some(match v.ident()?.to_ascii_lowercase().as_str() {
            "add" | "source-over" => MaskComposite::Add,
            "subtract" | "source-out" => MaskComposite::Subtract,
            "intersect" | "source-in" => MaskComposite::Intersect,
            "exclude" | "xor" => MaskComposite::Exclude,
            _ => return None,
        })
    };
    let mode = |v: &Value| -> Option<bool> {
        Some(match v.ident()?.to_ascii_lowercase().as_str() {
            "luminance" => true,
            "alpha" | "match-source" => false,
            _ => return None,
        })
    };
    let boxed = |v: &Value| -> Option<BgBox> {
        Some(match v.ident()?.to_ascii_lowercase().as_str() {
            "border-box" | "border" | "stroke-box" | "view-box" => BgBox::Border,
            "padding-box" | "padding" => BgBox::Padding,
            "content-box" | "content" | "fill-box" => BgBox::Content,
            _ => return None,
        })
    };
    if name == "mask" && vals.len() == 1 && vals[0].is_ident("none") {
        s.mask = None;
        return true;
    }
    let base = s.mask.clone();
    let m = Arc::make_mut(s.mask.get_or_insert_with(Default::default));
    let ok = match name {
        "mask-image" => per_layer(vals, |l| {
            let v = one(l)?;
            if v.is_ident("none") {
                Some(None)
            } else {
                bg_image(v, mask_style(), c).map(Some)
            }
        })
        .map(|v| m.images = v)
        .is_some(),
        "mask-size" => per_layer(vals, |l| bg_size(l, c))
            .map(|v| m.sizes = v)
            .is_some(),
        "mask-position" => per_layer(vals, |l| bg_position(l, c))
            .map(|v| m.positions = v)
            .is_some(),
        "mask-repeat" => per_layer(vals, bg_repeat).map(|v| m.repeats = v).is_some(),
        "mask-composite" => per_layer(vals, |l| composite(one(l)?))
            .map(|v| m.composites = v)
            .is_some(),
        "mask-mode" => per_layer(vals, |l| mode(one(l)?))
            .map(|v| m.luminance = v)
            .is_some(),
        "mask-clip" => per_layer(vals, |l| {
            let v = one(l)?;
            boxed(v).or(v.is_ident("no-clip").then_some(BgBox::Border))
        })
        .map(|v| m.clips = v)
        .is_some(),
        "mask-origin" => per_layer(vals, |l| boxed(one(l)?))
            .map(|v| m.origins = v)
            .is_some(),
        "mask" => {
            // Atalho: cada camada traz imagem, posição / tamanho, repetição,
            // composição e modo; o que falta volta ao inicial.
            let mut spec = MaskSpec::default();
            for layer in vals.split(|v| *v == Value::Comma) {
                let mut image = None;
                let (mut pos, mut size, mut rep) = (Vec::new(), Vec::new(), Vec::new());
                let (mut comp, mut lum) = (MaskComposite::Add, false);
                // Uma caixa vale para a origem e o recorte; duas, um cada.
                let mut boxes = Vec::new();
                let mut after_slash = false;
                for v in layer {
                    if let Some(img) = bg_image(v, mask_style(), c) {
                        image = Some(img);
                    } else if *v == Value::Slash {
                        after_slash = true;
                    } else if let Some(k) = composite(v) {
                        comp = k;
                    } else if let Some(l) = mode(v) {
                        lum = l;
                    } else if let Some(b) = boxed(v) {
                        boxes.push(b);
                    } else if bg_repeat(std::slice::from_ref(v)).is_some() {
                        rep.push(v.clone());
                    } else if after_slash {
                        size.push(v.clone());
                    } else if is_pos_keyword(v)
                        || matches!(v, Value::Number(_) | Value::Percent(_) | Value::Dim(..))
                    {
                        pos.push(v.clone());
                    }
                }
                spec.images.push(image);
                spec.positions.push(if pos.is_empty() {
                    [BgPos::default(); 2]
                } else {
                    bg_position(&pos, c).unwrap_or_default()
                });
                spec.sizes.push(if size.is_empty() {
                    BgSize::Auto
                } else {
                    bg_size(&size, c).unwrap_or(BgSize::Auto)
                });
                spec.repeats.push(bg_repeat(&rep).unwrap_or([true, true]));
                spec.composites.push(comp);
                spec.luminance.push(lum);
                let origin = boxes.first().copied().unwrap_or_default();
                spec.origins.push(origin);
                spec.clips.push(boxes.get(1).copied().unwrap_or(origin));
            }
            *m = spec;
            true
        }
        _ => false,
    };
    if !ok {
        s.mask = base;
    }
    ok
}

/// Estilo de referência para degradês de máscara: só o alfa conta, e
/// `currentColor` (que aqui fica preto) é opaco como quase sempre.
fn mask_style() -> &'static ComputedStyle {
    static S: std::sync::OnceLock<ComputedStyle> = std::sync::OnceLock::new();
    S.get_or_init(ComputedStyle::initial)
}

fn track_size(v: &Value, c: &LenCtx) -> Option<TrackSize> {
    Some(match v {
        Value::Dim(n, u) if &**u == "fr" => TrackSize::Fr(n.max(0.0)),
        Value::Ident(k) => match k.to_ascii_lowercase().as_str() {
            "auto" => TrackSize::Auto,
            "min-content" | "-webkit-min-content" => TrackSize::MinContent,
            "max-content" | "-webkit-max-content" => TrackSize::MaxContent,
            _ => return None,
        },
        other => match length(other, c)? {
            Len::Auto | Len::Fit(_) => TrackSize::Auto,
            l => TrackSize::Len(l),
        },
    })
}

fn track(v: &Value, c: &LenCtx) -> Option<Track> {
    match v {
        Value::Func(f, args) if &**f == "minmax" => {
            let mut parts = args.split(|v| *v == Value::Comma);
            let min = track_size(parts.next()?.first()?, c)?;
            let max = track_size(parts.next()?.first()?, c)?;
            let min = match min {
                TrackSize::Fr(_) => return None,
                m => m,
            };
            Some(Track {
                min,
                max,
                fit: None,
            })
        }
        Value::Func(f, args) if &**f == "fit-content" => Some(Track {
            min: TrackSize::Auto,
            max: TrackSize::MaxContent,
            fit: Some(length(args.first()?, c)?),
        }),
        other => {
            let t = track_size(other, c)?;
            Some(Track {
                min: match t {
                    TrackSize::Fr(_) => TrackSize::Auto,
                    t => t,
                },
                max: t,
                fit: None,
            })
        }
    }
}

/// Lista de trilhas de `grid-auto-columns`/`grid-auto-rows`.
pub(crate) fn auto_tracks(vals: &[Value], c: &LenCtx) -> Option<Vec<Track>> {
    vals.iter().map(|v| track(v, c)).collect()
}

/// Trilhas e nomes de linha (`[nome]`) de um trecho, acrescentados a `g`.
fn push_tracks(g: &mut GridTracks, vals: &[Value], c: &LenCtx) -> Option<()> {
    let mut in_names = false;
    for v in vals {
        match v {
            Value::Delim('[') => in_names = true,
            Value::Delim(']') => in_names = false,
            Value::Ident(n) if in_names => {
                g.names.push((g.tracks.len() as u16, Arc::from(&**n)));
            }
            _ if in_names => {}
            Value::Func(f, args) if &**f == "repeat" => {
                let mut parts = args.splitn(2, |v| *v == Value::Comma);
                let count = parts.next()?.first()?;
                let body = parts.next()?;
                match count {
                    Value::Number(n) => {
                        for _ in 0..(*n as usize).clamp(1, 512) {
                            push_tracks(g, body, c)?;
                        }
                    }
                    _ => {
                        if g.auto_repeat.is_some() {
                            return None;
                        }
                        let at = g.tracks.len() as u16;
                        push_tracks(g, body, c)?;
                        g.auto_repeat = Some(AutoRepeat {
                            at,
                            len: g.tracks.len() as u16 - at,
                            fit: count.is_ident("auto-fit"),
                        });
                    }
                }
            }
            other => {
                if g.tracks.len() >= 1000 {
                    return None;
                }
                g.tracks.push(track(other, c)?);
            }
        }
    }
    Some(())
}

/// `grid-template-columns`/`-rows`. `Some(None)` = `none`.
fn grid_cols(vals: &[Value], c: &LenCtx) -> Option<Option<GridTracks>> {
    if vals.first()?.is_ident("none") {
        return Some(None);
    }
    if vals.first()?.is_ident("subgrid") {
        return Some(Some(GridTracks {
            subgrid: true,
            ..GridTracks::default()
        }));
    }
    let mut g = GridTracks::default();
    push_tracks(&mut g, vals, c)?;
    if g.tracks.is_empty() {
        return None;
    }
    Some(Some(g))
}

/// `grid-template-areas`: uma string por linha, nomes separados por
/// espaço (`.` é célula vazia). Cada nome precisa formar um retângulo.
fn grid_areas(vals: &[Value]) -> Option<Option<GridAreas>> {
    if vals.first().is_some_and(|v| v.is_ident("none")) {
        return Some(None);
    }
    let mut grid: Vec<Vec<Option<String>>> = Vec::new();
    for v in vals {
        let Value::Str(row) = v else { return None };
        let mut cells = Vec::new();
        let mut cur = String::new();
        let flush = |cur: &mut String, cells: &mut Vec<Option<String>>| {
            if !cur.is_empty() {
                // Uma ou mais `.` seguidas são uma célula vazia.
                if cur.chars().all(|c| c == '.') {
                    cells.push(None);
                } else {
                    cells.push(Some(std::mem::take(cur)));
                }
                cur.clear();
            }
        };
        for ch in row.chars() {
            if ch.is_whitespace() {
                flush(&mut cur, &mut cells);
            } else if (ch == '.') != cur.starts_with('.') && !cur.is_empty() {
                // `a.b` não é um nome só: troca entre nome e `.` fecha a célula.
                flush(&mut cur, &mut cells);
                cur.push(ch);
            } else {
                cur.push(ch);
            }
        }
        flush(&mut cur, &mut cells);
        if cells.is_empty() {
            return None;
        }
        grid.push(cells);
    }
    let cols = grid.first()?.len();
    if grid.iter().any(|r| r.len() != cols) || grid.len() > 1000 || cols > 1000 {
        return None;
    }
    let mut areas: Vec<GridArea> = Vec::new();
    for (r, row) in grid.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let Some(name) = cell else { continue };
            if let Some(a) = areas.iter_mut().find(|a| &*a.name == name.as_str()) {
                a.rows.1 = a.rows.1.max(r as u16 + 1);
                a.cols.0 = a.cols.0.min(c as u16);
                a.cols.1 = a.cols.1.max(c as u16 + 1);
            } else {
                areas.push(GridArea {
                    name: Arc::from(name.as_str()),
                    rows: (r as u16, r as u16 + 1),
                    cols: (c as u16, c as u16 + 1),
                });
            }
        }
    }
    // Cada área tem de ser um retângulo cheio só dela.
    for a in &areas {
        for r in a.rows.0..a.rows.1 {
            for c in a.cols.0..a.cols.1 {
                if grid[r as usize][c as usize].as_deref() != Some(&*a.name) {
                    return None;
                }
            }
        }
    }
    Some(Some(GridAreas {
        rows: grid.len() as u16,
        cols: cols as u16,
        areas,
    }))
}

/// Uma ponta de `grid-row`/`grid-column`/`grid-area`: número, `span N` ou
/// um nome (`Err`).
fn grid_part(vals: &[Value]) -> Option<Result<(i16, u16), Arc<str>>> {
    if let [Value::Ident(k)] = vals {
        if !k.eq_ignore_ascii_case("auto") && !k.eq_ignore_ascii_case("span") {
            return Some(Err(Arc::from(&**k)));
        }
    }
    grid_line(vals).map(Ok)
}

/// Aplica as pontas de um eixo de `grid-row`/`grid-column`/`grid-area`.
/// Uma ponta final omitida repete o nome da inicial (`grid-row: nav`).
fn set_grid_axis(
    s: &mut ComputedStyle,
    rows: bool,
    a: Result<(i16, u16), Arc<str>>,
    b: Option<Result<(i16, u16), Arc<str>>>,
) {
    let b = match (&a, b) {
        (Err(n), None) => Err(n.clone()),
        (_, None) => Ok((0, 0)),
        (_, Some(b)) => b,
    };
    let num = |p: &Result<(i16, u16), Arc<str>>| p.as_ref().map_or((0, 0), |x| *x);
    let (na, nb) = (num(&a), num(&b));
    let gp = GridPlace {
        start: na.0,
        end: nb.0,
        span: na.1.max(nb.1),
    };
    let names = [a.err(), b.err()];
    if rows {
        s.grid_row = gp;
    } else {
        s.grid_col = gp;
    }
    let mut g = s.grid_names.as_deref().cloned().unwrap_or_default();
    if rows {
        g.row = names;
    } else {
        g.col = names;
    }
    s.grid_names = if g == GridNames::default() {
        None
    } else {
        Some(Arc::new(g))
    };
}

/// Uma ponta de `grid-column`: linha (`3`, `-1`) ou `span N`.
fn grid_line(vals: &[Value]) -> Option<(i16, u16)> {
    let mut span = false;
    let mut n = None;
    for v in vals {
        match v {
            Value::Ident(k) if k.eq_ignore_ascii_case("span") => span = true,
            Value::Ident(k) if k.eq_ignore_ascii_case("auto") => {}
            Value::Number(x) => n = Some(*x as i32),
            _ => return None,
        }
    }
    Some(match (span, n) {
        (true, n) => (0, n.unwrap_or(1).clamp(1, 64) as u16),
        (false, Some(n)) => (n.clamp(-64, 64) as i16, 0),
        (false, None) => (0, 0),
    })
}

// ------------------------------------------------------ efeitos visuais

/// Ângulo em graus, inclusive `calc(45deg * -1)` (Tailwind v4).
fn angle(v: &Value) -> Option<f32> {
    fn leaf(v: &Value) -> Option<Lin> {
        match v {
            Value::Number(n) => Some(Lin { px: *n, pct: 0.0 }),
            Value::Func(f, a) if &**f == "calc" || f.is_empty() => calc_by(a, &leaf),
            other => angle_deg(other).map(|d| Lin { px: d, pct: 0.0 }),
        }
    }
    match v {
        Value::Func(f, a) if &**f == "calc" => calc_by(a, &leaf).map(|l| l.px),
        other => angle_deg(other),
    }
}

/// Fator (`1.5`, `150%`, `calc(105% * -1)`).
fn factor(v: &Value, c: &LenCtx) -> Option<f32> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Percent(p) => Some(p / 100.0),
        Value::Func(..) => {
            let l = lin(v, c)?;
            Some(if l.pct != 0.0 { l.pct / 100.0 } else { l.px })
        }
        _ => None,
    }
}

/// Uma sombra (`inset? <x> <y> <blur>? <spread>? <cor>?`, em qualquer ordem
/// entre comprimentos, cor e `inset`).
fn shadow(part: &[Value], s: &ComputedStyle, c: &LenCtx, box_shadow: bool) -> Option<Shadow> {
    let mut lens = Vec::with_capacity(4);
    let mut color = None;
    let mut inset = false;
    for v in part {
        if box_shadow && v.is_ident("inset") {
            inset = true;
        } else if let Some(Len::Px(p)) = length(v, c) {
            lens.push(p);
        } else {
            color = Some(color_or_current(v, s)?);
        }
    }
    let max = if box_shadow { 4 } else { 3 };
    if lens.len() < 2 || lens.len() > max {
        return None;
    }
    Some(Shadow {
        x: lens[0],
        y: lens[1],
        blur: lens.get(2).copied().unwrap_or(0.0).max(0.0),
        spread: lens.get(3).copied().unwrap_or(0.0),
        color: color.unwrap_or(s.color),
        inset,
    })
}

/// Lista de sombras separadas por vírgula. Sombras transparentes (como os
/// `0 0 #0000` que o Tailwind usa de enchimento) são descartadas: não
/// custam nada na pintura. `Some(None)` = nenhuma sombra visível.
fn shadow_list(
    vals: &[Value],
    s: &ComputedStyle,
    c: &LenCtx,
    box_shadow: bool,
) -> Option<Option<Arc<[Shadow]>>> {
    if vals.len() == 1 && vals[0].is_ident("none") {
        return Some(None);
    }
    let mut out = Vec::new();
    for part in vals.split(|v| *v == Value::Comma) {
        if part.is_empty() {
            continue;
        }
        let sh = shadow(part, s, c, box_shadow)?;
        if !sh.color.is_transparent() {
            out.push(sh);
        }
    }
    Some((!out.is_empty()).then(|| Arc::from(out)))
}

/// `filter` / `backdrop-filter`. Funções neutras (`blur(0)`,
/// `brightness(1)`) são descartadas para não criar camadas à toa.
fn filter_list(vals: &[Value], s: &ComputedStyle, c: &LenCtx) -> Option<Option<Arc<[Filter]>>> {
    if vals.len() == 1 && vals[0].is_ident("none") {
        return Some(None);
    }
    let mut out = Vec::new();
    for v in vals {
        let (name, args) = match v {
            Value::Func(f, a) => (f.to_ascii_lowercase(), a),
            // `url(#filtro)` de SVG: sem suporte, ignorado.
            Value::Url(_) => continue,
            _ => return None,
        };
        let amount = |def: f32| -> Option<f32> {
            match args.first() {
                None => Some(def),
                Some(a) => factor(a, c).filter(|v| *v >= 0.0),
            }
        };
        let f = match name.as_str() {
            "blur" => {
                let r = match args.first() {
                    None => 0.0,
                    Some(a) => match length(a, c)? {
                        Len::Px(p) if p >= 0.0 => p,
                        _ => return None,
                    },
                };
                (r > 0.0).then_some(Filter::Blur(r))
            }
            "drop-shadow" => {
                let sh = shadow(args, s, c, false)?;
                (!sh.color.is_transparent()).then_some(Filter::DropShadow(sh))
            }
            "brightness" => {
                let a = amount(1.0)?;
                (a != 1.0).then_some(Filter::Brightness(a))
            }
            "contrast" => {
                let a = amount(1.0)?;
                (a != 1.0).then_some(Filter::Contrast(a))
            }
            "saturate" => {
                let a = amount(1.0)?;
                (a != 1.0).then_some(Filter::Saturate(a))
            }
            "grayscale" => {
                let a = amount(1.0)?;
                (a > 0.0).then_some(Filter::Grayscale(a.min(1.0)))
            }
            "sepia" => {
                let a = amount(1.0)?;
                (a > 0.0).then_some(Filter::Sepia(a.min(1.0)))
            }
            "invert" => {
                let a = amount(1.0)?;
                (a > 0.0).then_some(Filter::Invert(a.min(1.0)))
            }
            "opacity" => {
                let a = amount(1.0)?;
                (a < 1.0).then_some(Filter::Opacity(a))
            }
            "hue-rotate" => {
                let a = match args.first() {
                    None => 0.0,
                    Some(a) => angle(a)?,
                };
                (a % 360.0 != 0.0).then_some(Filter::HueRotate(a))
            }
            _ => return None,
        };
        out.extend(f);
    }
    Some((!out.is_empty()).then(|| Arc::from(out)))
}

/// `transform`. Funções fora do plano ficam em matrizes 4×4, achatadas só na
/// hora de pintar (o layout junta a perspectiva do pai). Funções neutras são descartadas. `Some(None)` = identidade.
fn transform_list(vals: &[Value], c: &LenCtx) -> Option<Option<Arc<[TransformFn]>>> {
    if vals.len() == 1 && vals[0].is_ident("none") {
        return Some(None);
    }
    let zero = Len::Px(0.0);
    let mut out = Vec::new();
    for v in vals {
        let Value::Func(f, args) = v else {
            return None;
        };
        let a: Vec<&Value> = args.iter().filter(|v| **v != Value::Comma).collect();
        let len = |i: usize| -> Option<Len> {
            match a.get(i) {
                None => Some(zero),
                Some(v) => length(v, c).filter(|l| !matches!(l, Len::Auto | Len::Fit(_))),
            }
        };
        let num = |i: usize| a.get(i).and_then(|v| factor(v, c));
        let ang = |i: usize| a.get(i).map_or(Some(0.0), |v| angle(v));
        let t = match f.to_ascii_lowercase().as_str() {
            "translate" => TransformFn::Translate(len(0)?, len(1)?),
            "translate3d" => {
                if let Some(Len::Px(z)) = len(2).filter(|z| *z != zero) {
                    out.push(TransformFn::Space(Mat4::translate(0.0, 0.0, z)));
                }
                TransformFn::Translate(len(0)?, len(1)?)
            }
            "translatex" => TransformFn::Translate(len(0)?, zero),
            "translatey" => TransformFn::Translate(zero, len(0)?),
            "translatez" => match len(0)? {
                Len::Px(z) => TransformFn::Space(Mat4::translate(0.0, 0.0, z)),
                _ => return None,
            },
            "perspective" => match a.first() {
                Some(v) if v.is_ident("none") => continue,
                _ => match len(0)? {
                    Len::Px(d) if d >= 0.0 => TransformFn::Space(Mat4::perspective(d)),
                    _ => return None,
                },
            },
            "rotatex" => TransformFn::Turn([1.0, 0.0, 0.0], ang(0)?),
            "rotatey" => TransformFn::Turn([0.0, 1.0, 0.0], ang(0)?),
            "scale3d" => {
                let z = num(2)?;
                if z != 1.0 {
                    out.push(TransformFn::Space(Mat4::scale(1.0, 1.0, z)));
                }
                TransformFn::Scale(num(0)?, num(1)?)
            }
            "scale" => {
                let x = num(0)?;
                TransformFn::Scale(x, if a.len() > 1 { num(1)? } else { x })
            }
            "scalex" => TransformFn::Scale(num(0)?, 1.0),
            "scaley" => TransformFn::Scale(1.0, num(0)?),
            "scalez" => TransformFn::Space(Mat4::scale(1.0, 1.0, num(0)?)),
            "rotate" | "rotatez" => TransformFn::Rotate(ang(0)?),
            "rotate3d" => {
                let (x, y, z) = (num(0)?, num(1)?, num(2)?);
                if x != 0.0 || y != 0.0 {
                    TransformFn::Turn([x, y, z], ang(3)?)
                } else {
                    TransformFn::Rotate(ang(3)? * if z == 0.0 { 0.0 } else { z.signum() })
                }
            }
            "skew" => TransformFn::Skew(ang(0)?, ang(1)?),
            "skewx" => TransformFn::Skew(ang(0)?, 0.0),
            "skewy" => TransformFn::Skew(0.0, ang(0)?),
            "matrix" if a.len() == 6 => {
                let m: Vec<f32> = (0..6).map(num).collect::<Option<_>>()?;
                TransformFn::Matrix(Affine::new(m[0], m[1], m[2], m[3], m[4], m[5]))
            }
            "matrix3d" if a.len() == 16 => {
                let m: Vec<f32> = (0..16).map(num).collect::<Option<_>>()?;
                let full = Mat4(m.as_slice().try_into().ok()?);
                let flat = Affine::new(m[0], m[1], m[4], m[5], m[12], m[13]);
                if full == Mat4::from(flat) {
                    TransformFn::Matrix(flat)
                } else {
                    TransformFn::Space(full)
                }
            }
            _ => return None,
        };
        let neutral = match t {
            TransformFn::Translate(x, y) => x == zero && y == zero,
            TransformFn::Scale(x, y) => x == 1.0 && y == 1.0,
            TransformFn::Rotate(r) => r == 0.0,
            TransformFn::Skew(x, y) => x == 0.0 && y == 0.0,
            TransformFn::Matrix(m) => m == Affine::IDENTITY,
            TransformFn::Space(m) => m == Mat4::IDENTITY,
            TransformFn::Turn(_, a) => a == 0.0,
        };
        if !neutral {
            out.push(t);
        }
    }
    Some((!out.is_empty()).then(|| Arc::from(out)))
}

/// `transform-origin: right top`, `50% 100%`, `10px 0 0`.
pub(crate) fn transform_origin(vals: &[Value], c: &LenCtx) -> Option<[Len; 2]> {
    let mut x = None;
    let mut y = None;
    let mut centers = 0;
    for v in vals.iter().take(3) {
        match v.ident().map(|k| k.to_ascii_lowercase()).as_deref() {
            Some("left") => x = Some(Len::Pct(0.0)),
            Some("right") => x = Some(Len::Pct(100.0)),
            Some("top") => y = Some(Len::Pct(0.0)),
            Some("bottom") => y = Some(Len::Pct(100.0)),
            Some("center") => centers += 1,
            Some(_) => return None,
            None => {
                let l = length(v, c)?;
                if x.is_none() && centers == 0 {
                    x = Some(l);
                } else if y.is_none() {
                    y = Some(l);
                }
                // Terceiro valor (z): ignorado.
            }
        }
    }
    Some([x.unwrap_or(Len::Pct(50.0)), y.unwrap_or(Len::Pct(50.0))])
}

/// `border-radius`: 1 a 4 raios horizontais e, depois de `/`, 1 a 4
/// verticais (sem `/`, iguais aos horizontais). Ordem dos cantos: topo-
/// esquerdo, topo-direito, base-direito, base-esquerdo.
fn border_radius(vals: &[Value], c: &LenCtx) -> Option<[(Len, Len); 4]> {
    let slash = vals
        .iter()
        .position(|v| matches!(v, Value::Slash | Value::Delim('/')));
    let (hv, vv) = match slash {
        Some(i) => (&vals[..i], &vals[i + 1..]),
        None => (vals, vals),
    };
    let side = |vs: &[Value]| -> Option<[Len; 4]> {
        let lens: Option<Vec<Len>> = vs.iter().map(|v| length(v, c)).collect();
        let lens = lens?;
        if lens.is_empty()
            || lens.len() > 4
            || lens.iter().any(|l| l.is_auto() || matches!(l, Len::Fit(_)))
        {
            return None;
        }
        four(&lens)
    };
    let (h, v) = (side(hv)?, side(vv)?);
    Some([(h[0], v[0]), (h[1], v[1]), (h[2], v[2]), (h[3], v[3])])
}

/// Nome físico de uma propriedade lógica (modo de escrita horizontal, da
/// esquerda para a direita).
/// Propriedades que só aceitam número com unidade (menos o zero) fora do
/// modo de compatibilidade.
fn needs_unit(name: &str) -> bool {
    matches!(
        name,
        "font-size"
            | "width"
            | "height"
            | "min-width"
            | "min-height"
            | "max-width"
            | "max-height"
            | "margin"
            | "padding"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "inset"
            | "letter-spacing"
            | "word-spacing"
            | "text-indent"
            | "border-width"
            | "border-top-width"
            | "border-right-width"
            | "border-bottom-width"
            | "border-left-width"
    ) || name.starts_with("margin-")
        || name.starts_with("padding-")
}

/// Propriedade física de uma lógica. Os lados do eixo inline trocam com
/// `direction: rtl` (resolvida antes das demais na cascata).
pub(crate) fn physical(name: &str, rtl: bool) -> &str {
    if rtl {
        if let Some(n) = physical_rtl(name) {
            return n;
        }
    }
    match name {
        "inline-size" => "width",
        "block-size" => "height",
        "min-inline-size" => "min-width",
        "min-block-size" => "min-height",
        "max-inline-size" => "max-width",
        "max-block-size" => "max-height",
        "inset-block-start" => "top",
        "inset-block-end" => "bottom",
        "inset-inline-start" => "left",
        "inset-inline-end" => "right",
        "margin-block-start" => "margin-top",
        "margin-block-end" => "margin-bottom",
        "margin-inline-start" => "margin-left",
        "margin-inline-end" => "margin-right",
        "padding-block-start" => "padding-top",
        "padding-block-end" => "padding-bottom",
        "padding-inline-start" => "padding-left",
        "padding-inline-end" => "padding-right",
        "border-block-start" => "border-top",
        "border-block-end" => "border-bottom",
        "border-inline-start" => "border-left",
        "border-inline-end" => "border-right",
        "border-block-start-width" => "border-top-width",
        "border-block-end-width" => "border-bottom-width",
        "border-inline-start-width" => "border-left-width",
        "border-inline-end-width" => "border-right-width",
        "border-block-start-style" => "border-top-style",
        "border-block-end-style" => "border-bottom-style",
        "border-inline-start-style" => "border-left-style",
        "border-inline-end-style" => "border-right-style",
        "border-block-start-color" => "border-top-color",
        "border-block-end-color" => "border-bottom-color",
        "border-inline-start-color" => "border-left-color",
        "border-inline-end-color" => "border-right-color",
        "border-start-start-radius" => "border-top-left-radius",
        "border-start-end-radius" => "border-top-right-radius",
        "border-end-start-radius" => "border-bottom-left-radius",
        "border-end-end-radius" => "border-bottom-right-radius",
        "overflow-inline" => "overflow-x",
        "overflow-block" => "overflow-y",
        n => n,
    }
}

fn physical_rtl(name: &str) -> Option<&'static str> {
    Some(match name {
        "inset-inline-start" => "right",
        "inset-inline-end" => "left",
        "margin-inline-start" => "margin-right",
        "margin-inline-end" => "margin-left",
        "padding-inline-start" => "padding-right",
        "padding-inline-end" => "padding-left",
        "border-inline-start" => "border-right",
        "border-inline-end" => "border-left",
        "border-inline-start-width" => "border-right-width",
        "border-inline-end-width" => "border-left-width",
        "border-inline-start-style" => "border-right-style",
        "border-inline-end-style" => "border-left-style",
        "border-inline-start-color" => "border-right-color",
        "border-inline-end-color" => "border-left-color",
        "border-start-start-radius" => "border-top-right-radius",
        "border-start-end-radius" => "border-top-left-radius",
        "border-end-start-radius" => "border-bottom-right-radius",
        "border-end-end-radius" => "border-bottom-left-radius",
        _ => return None,
    })
}

/// Aplica uma declaração já com `var()` resolvido. Retorna `false` se inválida.
pub fn apply(s: &mut ComputedStyle, name: &str, vals: &[Value], c: &LenCtx) -> bool {
    let v0 = match vals.first() {
        Some(v) => v,
        None => return false,
    };
    let kw = v0.ident().map(|k| k.to_ascii_lowercase());
    let kw = kw.as_deref().unwrap_or("");
    let rtl = s.inh().rtl;
    let name = physical(name, rtl);
    macro_rules! set {
        ($field:expr, $val:expr) => {
            match $val {
                Some(x) => {
                    $field = x;
                    true
                }
                None => false,
            }
        };
    }
    // `font-size: .8` é inválida: a declaração não vale nada.
    if !c.quirks
        && vals
            .iter()
            .any(|v| matches!(v, Value::Number(n) if *n != 0.0))
        && needs_unit(name)
    {
        return false;
    }
    if name.contains("mask") {
        return apply_mask(s, name, vals, c);
    }
    if let Some(ok) = crate::ext::apply(s, name, vals, c) {
        return ok;
    }
    if matches!(
        name,
        "background" | "background-size" | "background-position" | "background-repeat"
    ) {
        crate::ext::bg_lists(s, name, vals, c);
    }
    // Borda ou fundo da página: o controle deixa de ter o desenho nativo.
    if s.native_border && (name.starts_with("border") || name.starts_with("background")) {
        s.native_border = false;
    }
    match name {
        "-rush-native-border" => {
            s.native_border = true;
            true
        }
        "display" => {
            let ok = set!(
                s.display,
                match kw {
                    "none" => Some(Display::None),
                    "inline" => Some(Display::Inline),
                    "block" | "run-in" | "flow-root" | "-webkit-box" => Some(Display::Block),
                    "grid" => Some(Display::Grid),
                    "inline-grid" => Some(Display::InlineGrid),
                    "inline-block" | "inline-table" | "-webkit-inline-box" => {
                        Some(Display::InlineBlock)
                    }
                    "list-item" => Some(Display::ListItem),
                    "table" => Some(Display::Table),
                    "table-row-group" | "table-header-group" | "table-footer-group" =>
                        Some(Display::TableRowGroup),
                    "table-row" => Some(Display::TableRow),
                    "table-cell" => Some(Display::TableCell),
                    "table-caption" | "table-column" | "table-column-group" => Some(Display::Block),
                    "flex" => Some(Display::Flex),
                    "inline-flex" => Some(Display::InlineFlex),
                    "contents" => Some(Display::Contents),
                    _ => None,
                }
            );
            if ok {
                s.flow_root = kw == "flow-root";
                s.table_caption = kw == "table-caption";
            }
            ok
        }
        "position" => set!(
            s.position,
            match kw {
                "static" => Some(Position::Static),
                "relative" => Some(Position::Relative),
                "absolute" => Some(Position::Absolute),
                "fixed" => Some(Position::Fixed),
                "sticky" | "-webkit-sticky" => Some(Position::Sticky),
                _ => None,
            }
        ),
        "top" => set!(s.inset[TOP], length(v0, c)),
        "right" | "inset-inline-end" => set!(s.inset[RIGHT], length(v0, c)),
        "bottom" => set!(s.inset[BOTTOM], length(v0, c)),
        "left" | "inset-inline-start" => set!(s.inset[LEFT], length(v0, c)),
        "inset" => {
            let lens: Option<Vec<Len>> = vals.iter().map(|v| length(v, c)).collect();
            set!(s.inset, lens.as_deref().and_then(four))
        }
        "inset-inline" | "inset-block" => {
            let lens: Option<Vec<Len>> = vals.iter().map(|v| length(v, c)).collect();
            let Some(l) = lens else { return false };
            let (a, b) = match l.as_slice() {
                [a] => (*a, *a),
                [a, b] => (*a, *b),
                _ => return false,
            };
            if name == "inset-inline" {
                let (a, b) = if rtl { (b, a) } else { (a, b) };
                s.inset[LEFT] = a;
                s.inset[RIGHT] = b;
            } else {
                s.inset[TOP] = a;
                s.inset[BOTTOM] = b;
            }
            true
        }
        "z-index" => set!(
            s.z_index,
            match v0 {
                Value::Number(n) => Some(Some(*n as i32)),
                _ if kw == "auto" => Some(None),
                _ => None,
            }
        ),
        "isolation" => set!(
            s.isolate,
            match kw {
                "isolate" => Some(true),
                "auto" => Some(false),
                _ => None,
            }
        ),
        "overflow" | "overflow-x" | "overflow-y" => {
            // (recorta, rola, é `clip`)
            let mode = |v: &Value| match v.ident().map(|k| k.to_ascii_lowercase()).as_deref() {
                Some("visible") => Some((false, false, false)),
                Some("hidden") => Some((true, false, false)),
                Some("clip") => Some((true, false, true)),
                Some("auto" | "scroll" | "overlay") => Some((true, true, false)),
                _ => None,
            };
            let Some(m0) = mode(v0) else {
                return false;
            };
            let m1 = vals.get(1).and_then(mode).unwrap_or(m0);
            for (i, m, on) in [
                (0, m0, name != "overflow-y"),
                (
                    1,
                    if name == "overflow" { m1 } else { m0 },
                    name != "overflow-x",
                ),
            ] {
                if on {
                    s.overflow[i] = m.0;
                    s.overflow_scroll[i] = m.1;
                    let bit = crate::computed::HINT_CLIP[i];
                    crate::ext::set_hints(s, bit, if m.2 { bit } else { 0 });
                }
            }
            true
        }
        "translate" => {
            if kw == "none" {
                s.translate = [Len::Px(0.0); 2];
                return true;
            }
            let x = length(v0, c);
            let y = vals.get(1).map_or(Some(Len::Px(0.0)), |v| length(v, c));
            match (x, y) {
                (Some(x), Some(y)) => {
                    s.translate = [x, y];
                    true
                }
                _ => false,
            }
        }
        "transform" | "-webkit-transform" => {
            let Some(t) = transform_list(vals, c) else {
                return false;
            };
            // `translateZ(0)` não muda a pintura, mas cria contexto.
            let neutral = t.is_none() && kw != "none";
            crate::ext::set_hints(s, 0b1000, if neutral { 0b1000 } else { 0 });
            s.transform = t;
            true
        }
        "transform-origin" | "-webkit-transform-origin" => {
            let z = match vals.get(2).map(|v| length(v, c)) {
                None => 0.0,
                Some(Some(Len::Px(z))) => z,
                Some(_) => return false,
            };
            if z != s.ext().origin_z {
                s.ext_mut().origin_z = z;
            }
            set!(s.transform_origin, transform_origin(vals, c))
        }
        "scale" => {
            if kw == "none" {
                s.scale = [1.0; 2];
                return true;
            }
            let f: Option<Vec<f32>> = vals.iter().map(|v| factor(v, c)).collect();
            set!(
                s.scale,
                match f.as_deref() {
                    Some([x]) => Some([*x, *x]),
                    Some([x, y, ..]) => Some([*x, *y]),
                    _ => None,
                }
            )
        }
        "rotate" => set!(
            s.rotate,
            match vals {
                _ if kw == "none" => Some(0.0),
                [a] => angle(a),
                // `z 45deg` gira no plano; `x`/`y` (3D) são ignorados.
                [Value::Ident(axis), a] => angle(a).map(|d| {
                    if axis.eq_ignore_ascii_case("z") {
                        d
                    } else {
                        0.0
                    }
                }),
                [x, y, z, a] => match (factor(x, c), factor(y, c), factor(z, c), angle(a)) {
                    (Some(x), Some(y), Some(z), Some(d)) if x == 0.0 && y == 0.0 => {
                        Some(d * z.signum())
                    }
                    (Some(_), Some(_), Some(_), Some(_)) => Some(0.0),
                    _ => None,
                },
                _ => None,
            }
        ),
        "box-shadow" | "-webkit-box-shadow" => set!(s.box_shadow, shadow_list(vals, s, c, true)),
        "text-shadow" => set!(s.text_shadow, shadow_list(vals, s, c, false)),
        "filter" | "-webkit-filter" => set!(s.filter, filter_list(vals, s, c)),
        "backdrop-filter" | "-webkit-backdrop-filter" => {
            set!(s.backdrop_filter, filter_list(vals, s, c))
        }
        "object-fit" => set!(
            s.object_fit,
            match kw {
                "fill" => Some(ObjectFit::Fill),
                "cover" => Some(ObjectFit::Cover),
                "contain" => Some(ObjectFit::Contain),
                "scale-down" => Some(ObjectFit::ScaleDown),
                "none" => Some(ObjectFit::None),
                _ => None,
            }
        ),
        "aspect-ratio" => {
            let nums: Vec<f32> = vals.iter().filter_map(unitless).collect();
            set!(
                s.aspect_ratio,
                match nums.as_slice() {
                    _ if kw == "auto" => Some(None),
                    [a] if *a > 0.0 => Some(Some(*a)),
                    [a, b] if *a > 0.0 && *b > 0.0 => Some(Some(a / b)),
                    _ => None,
                }
            )
        }
        "background-image" => {
            let layers = bg_layers(vals, s, c).layers;
            s.bg_layers = (!layers.is_empty()).then(|| Arc::from(layers));
            true
        }
        // Só a primeira camada da lista vale para todas.
        "background-size" => set!(
            s.bg_size,
            vals.split(|v| *v == Value::Comma)
                .next()
                .and_then(|l| bg_size(l, c))
        ),
        "background-position" => set!(
            s.bg_position,
            vals.split(|v| *v == Value::Comma)
                .next()
                .and_then(|l| bg_position(l, c))
        ),
        "background-position-x" | "background-position-y" => {
            let axis = usize::from(name.ends_with('y'));
            let first = vals.split(|v| *v == Value::Comma).next().unwrap_or(&[]);
            let p = match first {
                [v] if v.is_ident("center") => Some(BgPos::CENTER),
                [v] if v.is_ident("left") || v.is_ident("top") => Some(BgPos::default()),
                [v] if v.is_ident("right") || v.is_ident("bottom") => {
                    Some(BgPos { frac: 1.0, px: 0.0 })
                }
                [v] => bg_position(&[v.clone(), Value::Ident("top".into())], c).map(|p| p[0]),
                _ => None,
            };
            match p {
                Some(p) => {
                    s.bg_position[axis] = p;
                    true
                }
                None => false,
            }
        }
        "background-repeat" => set!(
            s.bg_repeat,
            vals.split(|v| *v == Value::Comma)
                .next()
                .and_then(bg_repeat)
        ),
        "color" => set!(
            s.color,
            if kw == "currentcolor" {
                Some(s.color)
            } else {
                parse_color(v0)
            }
        ),
        "background-color" => set!(s.background, color_or_current(v0, s)),
        "background" => {
            let p = bg_layers(vals, s, c);
            s.background = p.color.unwrap_or(Color::TRANSPARENT);
            s.bg_layers = (!p.layers.is_empty()).then(|| Arc::from(p.layers));
            s.bg_size = p.size.unwrap_or(BgSize::Auto);
            s.bg_position = p.position.unwrap_or_default();
            s.bg_repeat = p.repeat.unwrap_or([true, true]);
            true
        }
        "font-size" => set!(s.font_size, font_size(v0, c)),
        "font-weight" => set!(s.font_weight, font_weight(v0, s.font_weight)),
        "font-style" => set!(
            s.italic,
            match kw {
                "italic" | "oblique" => Some(true),
                "normal" => Some(false),
                _ => None,
            }
        ),
        "font-family" => apply_family(s, vals),
        "font" => apply_font(s, vals, c),
        "line-height" => set!(s.line_height, line_height(v0, c)),
        "text-align" => set!(
            s.text_align,
            match kw {
                "start" => Some(TextAlign::Start),
                "end" => Some(TextAlign::End),
                "left" | "-webkit-left" => Some(TextAlign::Left),
                "justify" => Some(TextAlign::Justify),
                "right" | "-webkit-right" => Some(TextAlign::Right),
                "center" => Some(TextAlign::Center),
                "-webkit-center" | "-moz-center" => Some(TextAlign::BlockCenter),
                _ => None,
            }
        ),
        "vertical-align" => set!(
            s.valign,
            Some(match kw {
                "baseline" => VAlign::Baseline,
                "sub" => VAlign::Sub,
                "super" => VAlign::Super,
                "text-top" => VAlign::TextTop,
                "text-bottom" => VAlign::TextBottom,
                "middle" => VAlign::Middle,
                "top" => VAlign::Top,
                "bottom" => VAlign::Bottom,
                _ => match length(v0, c) {
                    Some(Len::Auto | Len::Fit(_)) | None => return false,
                    Some(l) => VAlign::Len(l),
                },
            })
        ),
        "text-decoration" | "text-decoration-line" => {
            let mut d = 0;
            let mut deco = crate::ext::Deco::default();
            for v in vals {
                match v.ident() {
                    Some("underline") => d |= UNDERLINE,
                    Some("line-through") => d |= LINE_THROUGH,
                    Some("overline") => d |= OVERLINE,
                    Some("none" | "blink") => {}
                    _ if name == "text-decoration" && deco.read(v, c) => {}
                    _ => return false,
                }
            }
            s.decoration = d | (s.decoration & DECORATED);
            if name == "text-decoration" && s.ext().deco != deco {
                s.ext_mut().deco = deco;
            }
            true
        }
        "text-decoration-style" | "text-decoration-color" | "text-decoration-thickness" => {
            let mut deco = s.ext().deco;
            if !deco.read(v0, c) {
                return false;
            }
            if s.ext().deco != deco {
                s.ext_mut().deco = deco;
            }
            true
        }
        "white-space" => set!(
            s.white_space,
            match kw {
                "normal" => Some(WhiteSpace::Normal),
                "nowrap" => Some(WhiteSpace::NoWrap),
                "pre" => Some(WhiteSpace::Pre),
                "pre-wrap" | "break-spaces" => Some(WhiteSpace::PreWrap),
                "pre-line" => Some(WhiteSpace::PreLine),
                _ => None,
            }
        ),
        "text-wrap" | "text-wrap-mode" | "text-wrap-style" => match kw {
            "nowrap" if name != "text-wrap-style" => {
                s.white_space = match s.white_space {
                    WhiteSpace::Pre | WhiteSpace::PreWrap => WhiteSpace::Pre,
                    _ => WhiteSpace::NoWrap,
                };
                true
            }
            "wrap" if name != "text-wrap-style" => {
                s.white_space = match s.white_space {
                    WhiteSpace::NoWrap => WhiteSpace::Normal,
                    WhiteSpace::Pre => WhiteSpace::PreWrap,
                    w => w,
                };
                if name == "text-wrap" {
                    s.text_balance = false;
                }
                true
            }
            "balance" if name != "text-wrap-mode" => {
                s.text_balance = true;
                true
            }
            "pretty" | "stable" | "auto" if name != "text-wrap-mode" => {
                s.text_balance = false;
                true
            }
            _ => false,
        },
        "white-space-collapse" => {
            let nowrap = matches!(s.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre);
            set!(
                s.white_space,
                match kw {
                    "collapse" if nowrap => Some(WhiteSpace::NoWrap),
                    "collapse" => Some(WhiteSpace::Normal),
                    "preserve" if nowrap => Some(WhiteSpace::Pre),
                    "preserve" | "break-spaces" => Some(WhiteSpace::PreWrap),
                    "preserve-breaks" => Some(WhiteSpace::PreLine),
                    _ => None,
                }
            )
        }
        "letter-spacing" => set!(
            s.letter_spacing,
            if kw == "normal" { Some(0.0) } else { px(v0, c) }
        ),
        "font-feature-settings"
        | "font-variant"
        | "font-variant-ligatures"
        | "font-variant-numeric"
        | "font-variant-caps"
        | "font-kerning"
        | "font-variation-settings"
        | "font-optical-sizing"
        | "font-synthesis"
        | "font-synthesis-weight"
        | "font-synthesis-style" => font_variants(&mut s.font_variants, name, vals),
        "text-transform" => set!(
            s.text_transform,
            match kw {
                "none" => Some(TextTransform::None),
                "uppercase" => Some(TextTransform::Upper),
                "lowercase" => Some(TextTransform::Lower),
                "capitalize" => Some(TextTransform::Capitalize),
                _ => None,
            }
        ),
        "margin" | "padding" => {
            let lens: Option<Vec<Len>> = vals.iter().map(|v| length(v, c)).collect();
            let Some(sides) = lens.as_deref().and_then(four) else {
                return false;
            };
            if name == "margin" {
                s.margin = sides;
            } else {
                if sides.iter().any(|l| l.is_auto()) {
                    return false;
                }
                s.padding = sides;
            }
            true
        }
        "margin-inline" | "padding-inline" | "margin-block" | "padding-block" => {
            let lens: Option<Vec<Len>> = vals.iter().map(|v| length(v, c)).collect();
            let Some(l) = lens else { return false };
            let (a, b) = match l.as_slice() {
                [a] => (*a, *a),
                [a, b] => (*a, *b),
                _ => return false,
            };
            let arr = if name.starts_with("margin") {
                &mut s.margin
            } else {
                &mut s.padding
            };
            if name.ends_with("inline") {
                let (a, b) = if rtl { (b, a) } else { (a, b) };
                arr[LEFT] = a;
                arr[RIGHT] = b;
            } else {
                arr[TOP] = a;
                arr[BOTTOM] = b;
            }
            true
        }
        "border" => match border_shorthand(vals, c) {
            Some((w, st, col)) => {
                if s.ext().border_image.is_some() {
                    s.ext_mut().border_image = None;
                }
                s.border_width = [w; 4];
                s.border_style = [st; 4];
                s.border_color = [col; 4];
                true
            }
            None => false,
        },
        "border-width" => {
            let w: Option<Vec<f32>> = vals.iter().map(|v| border_width_kw(v, c)).collect();
            set!(s.border_width, w.as_deref().and_then(four))
        }
        "border-style" => {
            let st: Option<Vec<Line>> = vals.iter().map(border_style_kw).collect();
            set!(s.border_style, st.as_deref().and_then(four))
        }
        "border-color" => {
            let cols: Option<Vec<Option<Color>>> = vals
                .iter()
                .map(|v| {
                    if v.is_ident("currentcolor") {
                        Some(None)
                    } else {
                        parse_color(v).map(Some)
                    }
                })
                .collect();
            set!(s.border_color, cols.as_deref().and_then(four))
        }
        "border-radius" => set!(s.radius, border_radius(vals, c)),
        "border-top-left-radius"
        | "border-top-right-radius"
        | "border-bottom-left-radius"
        | "border-bottom-right-radius"
        | "border-start-start-radius"
        | "border-start-end-radius"
        | "border-end-start-radius"
        | "border-end-end-radius" => {
            let corner = match name {
                "border-top-left-radius" | "border-start-start-radius" => 0,
                "border-top-right-radius" | "border-start-end-radius" => 1,
                "border-bottom-right-radius" | "border-end-end-radius" => 2,
                _ => 3,
            };
            let h = length(v0, c);
            let v = vals.get(1).map_or(h, |v| length(v, c));
            match (h, v) {
                (Some(h), Some(v)) if !h.is_auto() && !v.is_auto() => {
                    s.radius[corner] = (h, v);
                    true
                }
                _ => false,
            }
        }
        "float" => set!(
            s.float,
            match kw {
                "inline-start" if rtl => Some(Float::Right),
                "inline-end" if rtl => Some(Float::Left),
                "left" | "inline-start" => Some(Float::Left),
                "right" | "inline-end" => Some(Float::Right),
                "none" => Some(Float::None),
                _ => None,
            }
        ),
        "clear" => set!(
            s.clear,
            match kw {
                "inline-start" if rtl => Some(Clear::Right),
                "inline-end" if rtl => Some(Clear::Left),
                "left" | "inline-start" => Some(Clear::Left),
                "right" | "inline-end" => Some(Clear::Right),
                "both" => Some(Clear::Both),
                "none" => Some(Clear::None),
                _ => None,
            }
        ),
        "mix-blend-mode" => set!(s.blend, Blend::from_keyword(kw)),
        "background-blend-mode" => set!(s.bg_blend, Blend::from_keyword(kw)),
        "width" => set!(s.width, length(v0, c)),
        "height" => set!(s.height, length(v0, c)),
        "min-width" => set!(s.min_width, length(v0, c)),
        "min-height" => set!(s.min_height, length(v0, c)),
        "max-width" => set!(
            s.max_width,
            if kw == "none" {
                Some(Len::Auto)
            } else {
                length(v0, c)
            }
        ),
        "max-height" => set!(
            s.max_height,
            if kw == "none" {
                Some(Len::Auto)
            } else {
                length(v0, c)
            }
        ),
        "box-sizing" => set!(
            s.border_box,
            match kw {
                "border-box" => Some(true),
                "content-box" => Some(false),
                _ => None,
            }
        ),
        "list-style-type" => set!(s.list_style, list_style_kw(kw)),
        "list-style" => {
            let (mut kind, mut inside, mut image) = (None, false, None);
            for v in vals {
                match v {
                    Value::Url(u) => {
                        image = Some(u.clone());
                        continue;
                    }
                    Value::Func(f, a) if &**f == "url" => {
                        if let Some(Value::Str(u)) = a.first() {
                            image = Some(u.clone());
                        }
                        continue;
                    }
                    _ => {}
                }
                let Some(k) = v.ident().map(str::to_ascii_lowercase) else {
                    return false;
                };
                match k.as_str() {
                    "inside" | "outside" => inside = k == "inside",
                    _ => match list_style_kw(&k) {
                        Some(ls) => kind = Some(ls),
                        None => return false,
                    },
                }
            }
            // O que não foi dito volta ao inicial.
            s.list_style = kind.unwrap_or(ListStyle::Disc);
            if inside || image.is_some() || s.inh.is_some() {
                let i = s.inh_mut();
                i.list_inside = inside;
                i.list_style_image = image;
            }
            true
        }
        "visibility" => set!(
            s.visible,
            match kw {
                "visible" => Some(true),
                "hidden" | "collapse" => Some(false),
                _ => None,
            }
        ),
        "opacity" => set!(
            s.opacity,
            match v0 {
                Value::Percent(p) => Some((p / 100.0).clamp(0.0, 1.0)),
                other => unitless(other).map(|n| n.clamp(0.0, 1.0)),
            }
        ),
        "flex-direction" => {
            let (col, rev) = match kw {
                "row" => (false, false),
                "row-reverse" => (false, true),
                "column" => (true, false),
                "column-reverse" => (true, true),
                _ => return false,
            };
            s.flex_column = col;
            s.flex_reverse = rev;
            true
        }
        "flex-wrap" => {
            s.flex_wrap = kw == "wrap" || kw == "wrap-reverse";
            s.wrap_reverse = kw == "wrap-reverse";
            true
        }
        "flex-flow" => {
            // O que o atalho não cita volta ao inicial.
            let has = |k: &str| vals.iter().any(|v| v.is_ident(k));
            s.flex_column = has("column") || has("column-reverse");
            s.flex_reverse = has("row-reverse") || has("column-reverse");
            s.wrap_reverse = has("wrap-reverse");
            s.flex_wrap = has("wrap") || s.wrap_reverse;
            true
        }
        "justify-content" => set!(s.justify, last_kw(vals).as_deref().and_then(justify_kw)),
        "align-content" => set!(
            s.align_content,
            last_kw(vals).as_deref().and_then(justify_kw)
        ),
        "align-items" => set!(s.align_items, last_kw(vals).as_deref().and_then(align_kw)),
        "justify-items" => set!(s.justify_items, last_kw(vals).as_deref().and_then(align_kw)),
        "place-items" => match place_pair(vals, align_kw) {
            Some((a, j)) => {
                s.align_items = a;
                s.justify_items = j;
                true
            }
            None => false,
        },
        "align-self" => set!(
            s.align_self,
            last_kw(vals).as_deref().and_then(align_self_kw)
        ),
        "justify-self" => set!(
            s.justify_self,
            last_kw(vals).as_deref().and_then(align_self_kw)
        ),
        "place-self" => match place_pair(vals, align_self_kw) {
            Some((a, j)) => {
                s.align_self = a;
                s.justify_self = j;
                true
            }
            None => false,
        },
        "place-content" => match place_pair(vals, justify_kw) {
            Some((a, j)) => {
                s.align_content = a;
                s.justify = j;
                true
            }
            None => false,
        },
        "gap" | "grid-gap" => {
            let len = |v: &Value| {
                if v.is_ident("normal") {
                    Some(0.0)
                } else {
                    px(v, c)
                }
            };
            let row = len(v0);
            let col = vals.get(1).map_or(row, len);
            match (row, col) {
                (Some(r), Some(cg)) => {
                    s.row_gap = r;
                    s.col_gap = cg;
                    s.row_gap_normal = v0.is_ident("normal");
                    s.col_gap_normal = vals[vals.len() - 1].is_ident("normal");
                    true
                }
                _ => false,
            }
        }
        "row-gap" | "grid-row-gap" if kw == "normal" => {
            s.row_gap = 0.0;
            s.row_gap_normal = true;
            true
        }
        "column-gap" | "grid-column-gap" if kw == "normal" => {
            s.col_gap = 0.0;
            s.col_gap_normal = true;
            true
        }
        "row-gap" | "grid-row-gap" => {
            let ok = set!(s.row_gap, px(v0, c));
            s.row_gap_normal &= !ok;
            ok
        }
        "column-gap" | "grid-column-gap" => {
            let ok = set!(s.col_gap, px(v0, c));
            s.col_gap_normal &= !ok;
            ok
        }
        "flex-grow" => set!(s.flex_grow, unitless(v0)),
        "flex-shrink" => set!(s.flex_shrink, unitless(v0)),
        "flex-basis" => set!(
            s.flex_basis,
            if kw == "content" {
                Some(Len::Auto)
            } else {
                length(v0, c)
            }
        ),
        "order" => set!(s.order, unitless(v0).map(|n| n as i32)),
        "flex" => {
            // none | auto | <grow> [<shrink>] [<basis>]
            let (g, sh, b) = match kw {
                "none" => (0.0, 0.0, Len::Auto),
                "auto" => (1.0, 1.0, Len::Auto),
                "initial" => (0.0, 1.0, Len::Auto),
                _ => {
                    let mut nums = Vec::new();
                    let mut basis = None;
                    for v in vals {
                        match v {
                            Value::Number(n) if nums.len() < 2 => nums.push(*n),
                            other => basis = length(other, c),
                        }
                    }
                    if nums.is_empty() && basis.is_none() {
                        return false;
                    }
                    let g = nums.first().copied().unwrap_or(1.0);
                    let sh = nums.get(1).copied().unwrap_or(1.0);
                    // `flex: 1` = `1 1 0%`.
                    let b = basis.unwrap_or(if nums.is_empty() {
                        Len::Auto
                    } else {
                        Len::Pct(0.0)
                    });
                    (g, sh, b)
                }
            };
            s.flex_grow = g;
            s.flex_shrink = sh;
            s.flex_basis = b;
            true
        }
        "grid-template-columns" => match grid_cols(vals, c) {
            Some(g) => {
                s.grid_cols = g.map(Arc::new);
                true
            }
            None => false,
        },
        "grid-template-rows" => match grid_cols(vals, c) {
            Some(g) => {
                s.grid_rows = g.map(Arc::new);
                true
            }
            None => false,
        },
        "grid-template-areas" => match grid_areas(vals) {
            Some(a) => {
                s.grid_areas = a.map(Arc::new);
                true
            }
            None => false,
        },
        // `grid-template: <linhas e áreas> / <colunas>` (ou `none`).
        "grid-template" => {
            if vals.len() == 1 && vals[0].is_ident("none") {
                s.grid_cols = None;
                s.grid_rows = None;
                s.grid_areas = None;
                return true;
            }
            let mut parts = vals.split(|v| *v == Value::Slash);
            let (Some(rows), cols) = (parts.next(), parts.next()) else {
                return false;
            };
            if parts.next().is_some() {
                return false;
            }
            let strs: Vec<Value> = rows
                .iter()
                .filter(|v| matches!(v, Value::Str(_)))
                .cloned()
                .collect();
            // Com áreas, uma linha sem tamanho é `auto`.
            let mut sizes: Vec<Value> = Vec::new();
            let mut open = false;
            let mut names = false;
            for v in rows {
                match v {
                    Value::Str(_) => {
                        if open {
                            sizes.push(Value::Ident("auto".into()));
                        }
                        open = true;
                    }
                    v => {
                        names |= *v == Value::Delim('[');
                        if names && open && *v == Value::Delim('[') {
                            sizes.push(Value::Ident("auto".into()));
                            open = false;
                        }
                        if !names {
                            open = false;
                        }
                        names &= *v != Value::Delim(']');
                        sizes.push(v.clone());
                    }
                }
            }
            if open {
                sizes.push(Value::Ident("auto".into()));
            }
            let areas = if strs.is_empty() {
                None
            } else {
                match grid_areas(&strs) {
                    Some(a) => a,
                    None => return false,
                }
            };
            let row_tracks = if sizes.is_empty() {
                None
            } else {
                match grid_cols(&sizes, c) {
                    Some(g) => g,
                    None => return false,
                }
            };
            let col_tracks = match cols {
                Some(cv) => match grid_cols(cv, c) {
                    Some(g) => g,
                    None => return false,
                },
                None => None,
            };
            s.grid_areas = areas.map(Arc::new);
            s.grid_rows = row_tracks.map(Arc::new);
            s.grid_cols = col_tracks.map(Arc::new);
            true
        }
        "grid-column" | "grid-row" => {
            let mut parts = vals.split(|v| *v == Value::Slash);
            let Some(a) = parts.next().and_then(grid_part) else {
                return false;
            };
            let b = match parts.next() {
                Some(v) => match grid_part(v) {
                    Some(x) => Some(x),
                    None => return false,
                },
                None => None,
            };
            if parts.next().is_some() {
                return false;
            }
            set_grid_axis(s, name == "grid-row", a, b);
            true
        }
        "grid-column-start" | "grid-column-end" | "grid-row-start" | "grid-row-end" => {
            let part = grid_part(vals);
            if part.is_some() {
                // O nome desta ponta (ou nenhum, se é número).
                let rows = name.starts_with("grid-row");
                let i = usize::from(name.ends_with("end"));
                let mut g = s.grid_names.as_deref().cloned().unwrap_or_default();
                let slot = if rows { &mut g.row[i] } else { &mut g.col[i] };
                *slot = part.clone().and_then(|p| p.err());
                s.grid_names = if g == GridNames::default() {
                    None
                } else {
                    Some(Arc::new(g))
                };
            }
            match part.map(|p| p.unwrap_or((0, 0))) {
                Some((n, sp)) => {
                    let gp = if name.starts_with("grid-row") {
                        &mut s.grid_row
                    } else {
                        &mut s.grid_col
                    };
                    if name.ends_with("start") {
                        gp.start = n;
                    } else {
                        gp.end = n;
                    }
                    if sp > 0 {
                        gp.span = sp;
                    }
                    true
                }
                None => false,
            }
        }
        "grid-area" => {
            let parts: Vec<&[Value]> = vals.split(|v| *v == Value::Slash).collect();
            if parts.len() > 4 {
                return false;
            }
            let mut p = Vec::with_capacity(4);
            for v in &parts {
                match grid_part(v) {
                    Some(x) => p.push(x),
                    None => return false,
                }
            }
            // Pontas omitidas: um nome se repete (coluna de início = linha
            // de início; fins = inícios); número vira `auto`.
            let rs = p[0].clone();
            let cs = p.get(1).cloned().unwrap_or_else(|| match &rs {
                Err(n) => Err(n.clone()),
                Ok(_) => Ok((0, 0)),
            });
            let re = p.get(2).cloned();
            let ce = p.get(3).cloned();
            set_grid_axis(s, true, rs, re);
            set_grid_axis(s, false, cs, ce);
            true
        }
        _ => {
            if let Some(rest) = name
                .strip_prefix("margin-")
                .or_else(|| name.strip_prefix("padding-"))
            {
                let rest = match rest {
                    "inline-start" => "left",
                    "inline-end" => "right",
                    "block-start" => "top",
                    "block-end" => "bottom",
                    r => r,
                };
                let Some(i) = side_index(rest) else {
                    return false;
                };
                let Some(l) = length(v0, c) else { return false };
                if name.starts_with('m') {
                    s.margin[i] = l;
                } else {
                    s.padding[i] = l;
                }
                return true;
            }
            if let Some(rest) = name.strip_prefix("border-") {
                if let Some(i) = side_index(rest) {
                    return match border_shorthand(vals, c) {
                        Some((w, st, col)) => {
                            s.border_width[i] = w;
                            s.border_style[i] = st;
                            s.border_color[i] = col;
                            true
                        }
                        None => false,
                    };
                }
                if let Some((side, prop)) = rest.split_once('-') {
                    if let Some(i) = side_index(side) {
                        return match prop {
                            "width" => set!(s.border_width[i], border_width_kw(v0, c)),
                            "style" => set!(s.border_style[i], border_style_kw(v0)),
                            "color" => {
                                if kw == "currentcolor" {
                                    s.border_color[i] = None;
                                    true
                                } else {
                                    set!(s.border_color[i], parse_color(v0).map(Some))
                                }
                            }
                            _ => false,
                        };
                    }
                }
            }
            false
        }
    }
}

/// `font: italic bold 12px/1.5 Georgia, serif`
fn apply_font(s: &mut ComputedStyle, vals: &[Value], c: &LenCtx) -> bool {
    let mut i = 0;
    let mut italic = false;
    let mut weight = 400u16;
    while i < vals.len() {
        let v = &vals[i];
        match v.ident().map(|k| k.to_ascii_lowercase()).as_deref() {
            Some("italic") | Some("oblique") => italic = true,
            Some("normal") | Some("small-caps") => {}
            Some("bold") | Some("bolder") | Some("lighter") => {
                weight = font_weight(v, s.font_weight).unwrap_or(700)
            }
            Some(k) if font_size_kw(v, c.font_size).is_some() || k.starts_with("ultra") => break,
            Some(_) => return false,
            None => match v {
                // Qualquer peso de 1 a 1000 (fontes variáveis); 0 é o
                // tamanho de `font: 0/0 a`.
                Value::Number(n) if (1.0..=1000.0).contains(n) => weight = *n as u16,
                _ => break,
            },
        }
        i += 1;
    }
    let Some(size) = vals.get(i).and_then(|v| font_size(v, c)) else {
        return false;
    };
    i += 1;
    s.font_size = size;
    s.font_weight = weight;
    s.italic = italic;
    s.line_height = LineHeight::Normal;
    if vals.get(i) == Some(&Value::Slash) {
        let lc = LenCtx {
            font_size: size,
            lh: size * 1.2,
            ..*c
        };
        if let Some(lh) = vals.get(i + 1).and_then(|v| line_height(v, &lc)) {
            s.line_height = lh;
        }
        i += 2;
    }
    apply_family(s, &vals[i.min(vals.len())..]);
    true
}

/// Tag OpenType de quatro caracteres ASCII imprimíveis (`"liga"`).
fn ot_tag(v: &Value) -> Option<[u8; 4]> {
    let Value::Str(s) = v else { return None };
    let b = s.as_bytes();
    (b.len() == 4 && b.iter().all(|c| (0x20..=0x7e).contains(c))).then(|| [b[0], b[1], b[2], b[3]])
}

/// Bits de `rush_gfx::feature` de uma palavra-chave de `font-variant-*`:
/// (grupo, ligados, desligados). Grupos: 0 ligaduras, 1 números, 2 caixa.
fn variant_keyword(k: &str) -> Option<(u8, u32, u32)> {
    use rush_gfx::feature::*;
    Some(match k {
        "common-ligatures" => (0, LIGA | CLIG, 0),
        "no-common-ligatures" => (0, 0, LIGA | CLIG),
        "discretionary-ligatures" => (0, DLIG, 0),
        "no-discretionary-ligatures" => (0, 0, DLIG),
        "historical-ligatures" => (0, HLIG, 0),
        "no-historical-ligatures" => (0, 0, HLIG),
        "contextual" => (0, CALT, 0),
        "no-contextual" => (0, 0, CALT),
        "lining-nums" => (1, LNUM, 0),
        "oldstyle-nums" => (1, ONUM, 0),
        "proportional-nums" => (1, PNUM, 0),
        "tabular-nums" => (1, TNUM, 0),
        "diagonal-fractions" => (1, FRAC, 0),
        "stacked-fractions" => (1, AFRC, 0),
        "ordinal" => (1, ORDN, 0),
        "slashed-zero" => (1, ZERO, 0),
        "small-caps" => (2, SMCP, 0),
        "all-small-caps" => (2, SMCP | C2SC, 0),
        // Sem equivalente conhecido aqui: aceitas, sem efeito.
        "petite-caps" | "all-petite-caps" | "unicase" | "titling-caps" => (2, 0, 0),
        _ => return None,
    })
}

/// `font-feature-settings`, `font-variant(-*)`, `font-kerning`,
/// `font-variation-settings`, `font-optical-sizing` e `font-synthesis`.
fn font_variants(fv: &mut FontVariants, name: &str, vals: &[Value]) -> bool {
    use rush_gfx::{feature, font_settings, FontFeatures};
    let kw = vals
        .first()
        .and_then(Value::ident)
        .map(|k| k.to_ascii_lowercase());
    let kw = kw.as_deref().unwrap_or("");
    // Grupos separados por vírgula: (tag, valor opcional).
    let tagged = |vals: &[Value]| -> Option<Vec<([u8; 4], Option<f32>)>> {
        let mut out = Vec::new();
        for g in vals.split(|v| matches!(v, Value::Comma)) {
            let tag = ot_tag(g.first()?)?;
            let val = match g.get(1) {
                None => None,
                Some(Value::Number(n)) => Some(*n),
                Some(v) if v.is_ident("on") => Some(1.0),
                Some(v) if v.is_ident("off") => Some(0.0),
                Some(_) => return None,
            };
            if g.len() > 2 {
                return None;
            }
            out.push((tag, val));
        }
        Some(out)
    };
    match name {
        "font-feature-settings" => {
            if kw == "normal" {
                fv.settings = [0, 0];
                fv.settings_extra = 0;
                return true;
            }
            let Some(list) = tagged(vals) else {
                return false;
            };
            let (mut on, mut off, mut extra) = (0u32, 0u32, Vec::new());
            for (tag, val) in list {
                let v = val.unwrap_or(1.0);
                if v < 0.0 || v.fract() != 0.0 {
                    return false;
                }
                match feature::bit(&tag) {
                    Some(b) if v == 0.0 => {
                        off |= b;
                        on &= !b;
                    }
                    Some(b) => {
                        on |= b;
                        off &= !b;
                        if v > 1.0 {
                            extra.push((tag, v));
                        }
                    }
                    None => extra.push((tag, v)),
                }
            }
            fv.settings = [on, off];
            fv.settings_extra = font_settings::intern(&extra);
            true
        }
        "font-variation-settings" => {
            if kw == "normal" {
                fv.variations = 0;
                return true;
            }
            let Some(list) = tagged(vals) else {
                return false;
            };
            let mut axes = Vec::with_capacity(list.len());
            for (tag, val) in list {
                let Some(v) = val else { return false };
                axes.push((tag, v));
            }
            fv.variations = font_settings::intern(&axes);
            true
        }
        "font-kerning" => {
            fv.kerning = match kw {
                "auto" => 0,
                "normal" => 1,
                "none" => 2,
                _ => return false,
            };
            true
        }
        "font-optical-sizing" => {
            match kw {
                "auto" => fv.flags &= !FontFeatures::NO_OPTICAL_SIZING,
                "none" => fv.flags |= FontFeatures::NO_OPTICAL_SIZING,
                _ => return false,
            }
            true
        }
        "font-synthesis" | "font-synthesis-weight" | "font-synthesis-style" => {
            let both = FontFeatures::NO_SYNTH_WEIGHT | FontFeatures::NO_SYNTH_STYLE;
            let mask = match name {
                "font-synthesis-weight" => FontFeatures::NO_SYNTH_WEIGHT,
                "font-synthesis-style" => FontFeatures::NO_SYNTH_STYLE,
                _ => both,
            };
            let mut no = mask;
            if name == "font-synthesis" {
                if kw != "none" {
                    for v in vals {
                        match v.ident().map(|k| k.to_ascii_lowercase()).as_deref() {
                            Some("weight") => no &= !FontFeatures::NO_SYNTH_WEIGHT,
                            Some("style") => no &= !FontFeatures::NO_SYNTH_STYLE,
                            Some("small-caps" | "position") => {}
                            _ => return false,
                        }
                    }
                }
            } else {
                match kw {
                    "auto" => no = 0,
                    "none" => {}
                    _ => return false,
                }
            }
            fv.flags = (fv.flags & !mask) | no;
            true
        }
        _ => {
            // font-variant e longhands de palavras-chave.
            let group = match name {
                "font-variant-ligatures" => Some(0),
                "font-variant-numeric" => Some(1),
                "font-variant-caps" => Some(2),
                _ => None,
            };
            let mut lig = [0u32; 2];
            let (mut num, mut caps) = (0u32, 0u32);
            if kw == "none" && group.map_or(true, |g| g == 0) {
                lig[1] =
                    feature::LIGA | feature::CLIG | feature::DLIG | feature::HLIG | feature::CALT;
            } else if kw != "normal" {
                for v in vals {
                    let Some(k) = v.ident().map(|k| k.to_ascii_lowercase()) else {
                        return false;
                    };
                    let Some((g, on, off)) = variant_keyword(&k) else {
                        return false;
                    };
                    if group.is_some_and(|want| want != g) {
                        return false;
                    }
                    match g {
                        0 => lig = [(lig[0] | on) & !off, (lig[1] | off) & !on],
                        1 => num |= on,
                        _ => caps |= on,
                    }
                }
            }
            if group.map_or(true, |g| g == 0) {
                fv.ligatures = lig;
            }
            if group.map_or(true, |g| g == 1) {
                fv.numeric = num;
            }
            if group.map_or(true, |g| g == 2) {
                fv.caps = caps;
            }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_css::parse_value;

    const C: LenCtx = LenCtx::new(16.0, 16.0, 1000.0, 800.0);

    fn apply_str(s: &mut ComputedStyle, name: &str, v: &str) -> bool {
        apply(s, name, &parse_value(v), &C)
    }

    #[test]
    fn border_radius_corners() {
        let mut s = ComputedStyle::initial();
        assert!(!s.has_radius());
        // Quatro valores: topo-esquerdo, topo-direito, base-direito, base-esquerdo.
        assert!(apply_str(&mut s, "border-radius", "1px 2px 3px 4px"));
        let r = s.radii(100.0, 100.0);
        assert_eq!(r.x, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(r.y, r.x);
        // Elíptico com `/`; porcentagem horizontal da largura, vertical da altura.
        assert!(apply_str(&mut s, "border-radius", "10% / 20px 5px"));
        let r = s.radii(200.0, 100.0);
        assert_eq!(r.x, [20.0; 4]);
        assert_eq!(r.y, [20.0, 5.0, 20.0, 5.0]);
        // Tailwind `rounded-t-lg`: só os de cima.
        assert!(apply_str(&mut s, "border-radius", "0"));
        assert!(apply_str(&mut s, "border-top-left-radius", "8px"));
        assert!(apply_str(&mut s, "border-top-right-radius", "8px"));
        let r = s.radii(50.0, 50.0);
        assert_eq!(r.x, [8.0, 8.0, 0.0, 0.0]);
        assert!(apply_str(&mut s, "border-bottom-left-radius", "4px 6px"));
        assert_eq!(s.radii(50.0, 50.0).y[3], 6.0);
        // 50% num retângulo: elipse.
        assert!(apply_str(&mut s, "border-radius", "50%"));
        let r = s.radii(80.0, 40.0);
        assert_eq!((r.x[0], r.y[0]), (40.0, 20.0));
        assert!(!apply_str(&mut s, "border-radius", "auto"));
    }

    #[test]
    fn float_clear_blend_flow_root() {
        let mut s = ComputedStyle::initial();
        assert!(apply_str(&mut s, "float", "right"));
        assert!(apply_str(&mut s, "clear", "both"));
        assert!(apply_str(&mut s, "mix-blend-mode", "multiply"));
        assert!(apply_str(&mut s, "background-blend-mode", "screen"));
        assert_eq!((s.float, s.clear), (Float::Right, Clear::Both));
        assert_eq!((s.blend, s.bg_blend), (Blend::Multiply, Blend::Screen));
        assert!(s.is_bfc_root(), "float cria contexto de formatação");
        let mut b = ComputedStyle::initial();
        assert!(apply_str(&mut b, "display", "flow-root"));
        assert!(b.flow_root && b.display == Display::Block && b.is_bfc_root());
        assert!(apply_str(&mut b, "display", "block"));
        assert!(!b.flow_root && !b.is_bfc_root());
        // Float vira bloco.
        let mut f = ComputedStyle::initial();
        assert!(apply_str(&mut f, "float", "left"));
        f.finalize();
        assert_eq!(f.display, Display::Block);
    }

    #[test]
    fn lengths_and_calc() {
        let l = |s: &str| length(&parse_value(s)[0], &C);
        assert_eq!(l("2em"), Some(Len::Px(32.0)));
        assert_eq!(l("50%"), Some(Len::Pct(50.0)));
        assert_eq!(l("10vw"), Some(Len::Px(100.0)));
        assert_eq!(l("calc(100% - 20px)"), Some(Len::Calc(-20.0, 100.0)));
        assert_eq!(l("calc(2 * 8px + 1rem)"), Some(Len::Px(32.0)));
        // Unidades mistas só se resolvem com o bloco contêiner.
        let m = |s: &str, base: f32| l(s).unwrap().resolve(base);
        assert_eq!(m("min(100%, 1200px)", 800.0), Some(800.0));
        assert_eq!(m("min(100%, 1200px)", 1600.0), Some(1200.0));
        assert_eq!(m("min(100% - 2rem, 70rem)", 632.0), Some(600.0));
        assert_eq!(m("calc(100% - max(10%, 20px) * 2)", 100.0), Some(60.0));
        assert_eq!(m("clamp(10px, 50%, 30px)", 100.0), Some(30.0));
        assert_eq!(m("clamp(10px, 50%, 30px)", 4.0), Some(10.0));
        assert_eq!(l("min(100%, 1200px)"), l("min(100%, 1200px)"));
        assert_eq!(l("clamp(10px, 20px, 30px)"), Some(Len::Px(20.0)));
    }

    #[test]
    fn shorthands() {
        let mut s = ComputedStyle::initial();
        assert!(apply_str(&mut s, "margin", "1px 2px 3px"));
        assert_eq!(
            s.margin,
            [Len::Px(1.0), Len::Px(2.0), Len::Px(3.0), Len::Px(2.0)]
        );
        assert!(apply_str(&mut s, "border", "2px solid red"));
        assert_eq!(s.border_width, [2.0; 4]);
        assert_eq!(s.border_style[0], Line::Solid);
        assert!(apply_str(&mut s, "border-left", "none"));
        assert_eq!(s.border_style[LEFT], Line::None);
        assert!(apply_str(
            &mut s,
            "font",
            "italic bold 20px/1.5 Menlo, monospace"
        ));
        assert!(s.italic && s.mono && s.font_weight == 700);
        assert_eq!(s.font_size, 20.0);
        assert_eq!(s.line_height, LineHeight::Factor(1.5));
    }

    #[test]
    fn background_position_size_and_repeat() {
        let mut s = ComputedStyle::initial();
        apply_str(&mut s, "background-position", "right 10px bottom");
        assert_eq!(
            s.bg_position,
            [
                BgPos {
                    frac: 1.0,
                    px: -10.0
                },
                BgPos { frac: 1.0, px: 0.0 }
            ]
        );
        apply_str(&mut s, "background-position", "-400px 0");
        assert_eq!(
            s.bg_position,
            [
                BgPos {
                    frac: 0.0,
                    px: -400.0
                },
                BgPos::default()
            ]
        );
        apply_str(&mut s, "background-position", "top");
        assert_eq!(s.bg_position, [BgPos::CENTER, BgPos::default()]);
        apply_str(&mut s, "background-size", "54px 54px");
        assert_eq!(s.bg_size, BgSize::Explicit(Len::Px(54.0), Len::Px(54.0)));
        apply_str(&mut s, "background-size", "200% auto");
        assert_eq!(s.bg_size, BgSize::Explicit(Len::Pct(200.0), Len::Auto));
        apply_str(&mut s, "background-repeat", "repeat-x");
        assert_eq!(s.bg_repeat, [true, false]);
        apply_str(
            &mut s,
            "background",
            "linear-gradient(red, blue) 100% 0 / 200% 100% no-repeat",
        );
        assert_eq!(
            s.bg_position,
            [BgPos { frac: 1.0, px: 0.0 }, BgPos::default()]
        );
        assert_eq!(
            s.bg_size,
            BgSize::Explicit(Len::Pct(200.0), Len::Pct(100.0))
        );
        assert_eq!(s.bg_repeat, [false, false]);
    }

    #[test]
    fn mask_longhands_and_shorthand() {
        let mut s = ComputedStyle::initial();
        apply_str(
            &mut s,
            "-webkit-mask-image",
            "radial-gradient(#000 30%, #0000 75%), none",
        );
        let m = s.mask.clone().expect("máscara");
        assert!(m.is_active() && m.images.len() == 2 && m.images[1].is_none());
        let BgImage::Gradient(g) = m.images[0].as_ref().unwrap() else {
            panic!("{m:?}")
        };
        assert!(g.radial && g.stops[0].1 == Some(Len::Pct(30.0)));
        apply_str(&mut s, "mask-composite", "intersect, exclude");
        apply_str(&mut s, "-webkit-mask-composite", "source-out");
        apply_str(&mut s, "mask-size", "10px 20px");
        let m = s.mask.clone().unwrap();
        assert_eq!(m.composites, vec![MaskComposite::Subtract]);
        assert_eq!(
            m.sizes,
            vec![BgSize::Explicit(Len::Px(10.0), Len::Px(20.0))]
        );
        apply_str(
            &mut s,
            "mask",
            "linear-gradient(90deg, #0000, #000 10% 90%, #0000) center / 50% no-repeat luminance",
        );
        let m = s.mask.clone().unwrap();
        assert_eq!(m.images.len(), 1);
        assert_eq!(m.positions, vec![[BgPos::CENTER, BgPos::CENTER]]);
        assert_eq!(m.sizes, vec![BgSize::Explicit(Len::Pct(50.0), Len::Auto)]);
        assert_eq!((m.repeats[0], m.luminance[0]), ([false, false], true));
        apply_str(&mut s, "mask", "none");
        assert!(s.mask.is_none());
    }

    #[test]
    fn background_gradient_layers() {
        let mut s = ComputedStyle::initial();
        apply_str(
            &mut s,
            "background",
            "linear-gradient(to right in oklab, #ff0000 10%, blue), url(a.png) center / cover, white",
        );
        assert_eq!(s.background, Color::WHITE);
        assert_eq!(s.bg_size, BgSize::Cover);
        let layers = s.bg_layers.clone().unwrap();
        let BgImage::Gradient(g) = &layers[0] else {
            panic!("{layers:?}")
        };
        assert_eq!(g.angle, 90.0);
        assert_eq!(g.stops[0], (Color::rgb(255, 0, 0), Some(Len::Pct(10.0))));
        assert!(matches!(&layers[1], BgImage::Url(u) if &**u == "a.png"));
    }

    #[test]
    fn font_feature_properties() {
        use rush_gfx::{feature, font_settings, FontFeatures};
        let mut s = ComputedStyle::initial();
        assert_eq!(s.font().features, FontFeatures::DEFAULT);
        assert!(apply_str(
            &mut s,
            "font-feature-settings",
            "\"liga\" 0, \"tnum\", \"ss01\" on"
        ));
        let f = s.font().features;
        assert!(!f.has(feature::LIGA) && f.has(feature::TNUM) && f.has(feature::SS01));
        assert!(f.has(feature::CLIG) && f.has(feature::KERN));
        // Tag desconhecida e valor > 1 vão para a tabela de listas raras.
        assert!(apply_str(
            &mut s,
            "font-feature-settings",
            "\"salt\" 2, \"zzzz\""
        ));
        let f = s.font().features;
        assert!(f.has(feature::SALT));
        let extra = font_settings::get(f.extra).unwrap();
        assert_eq!(&extra[..], &[(*b"salt", 2.0), (*b"zzzz", 1.0)]);
        assert!(!apply_str(&mut s, "font-feature-settings", "\"toolong\" 1"));
        // font-variant-* e a precedência de font-feature-settings.
        let mut s = ComputedStyle::initial();
        assert!(apply_str(&mut s, "font-variant-ligatures", "none"));
        assert!(!s.font().features.has(feature::LIGA));
        assert!(!s.font().features.has(feature::CALT));
        assert!(apply_str(&mut s, "font-feature-settings", "\"liga\""));
        assert!(
            s.font().features.has(feature::LIGA),
            "feature-settings vence"
        );
        assert!(apply_str(
            &mut s,
            "font-variant-numeric",
            "tabular-nums slashed-zero"
        ));
        assert!(s.font().features.has(feature::TNUM | feature::ZERO));
        assert!(!apply_str(&mut s, "font-variant-numeric", "small-caps"));
        assert!(apply_str(
            &mut s,
            "font-variant-ligatures",
            "no-common-ligatures contextual"
        ));
        let f = s.font().features;
        assert!(!f.has(feature::CLIG) && f.has(feature::CALT));
        assert!(apply_str(&mut s, "font-kerning", "none"));
        assert!(!s.font().features.has(feature::KERN));
        // Variações, tamanho óptico e síntese.
        assert!(apply_str(
            &mut s,
            "font-variation-settings",
            "\"wght\" 650, \"slnt\" -10"
        ));
        let v = font_settings::get(s.font().features.variations).unwrap();
        assert_eq!(&v[..], &[(*b"wght", 650.0), (*b"slnt", -10.0)]);
        assert!(apply_str(&mut s, "font-optical-sizing", "none"));
        assert!(apply_str(&mut s, "font-synthesis", "style"));
        let fl = s.font().features.flags;
        assert_eq!(
            fl,
            FontFeatures::NO_OPTICAL_SIZING | FontFeatures::NO_SYNTH_WEIGHT
        );
        assert!(apply_str(&mut s, "font-synthesis-weight", "auto"));
        assert_eq!(s.font().features.flags, FontFeatures::NO_OPTICAL_SIZING);
        // Herdadas.
        let child = ComputedStyle::inherit_from(&s);
        assert_eq!(child.font().features, s.font().features);
    }

    #[test]
    fn font_family_list() {
        use rush_gfx::family;
        let mut s = ComputedStyle::initial();
        assert!(apply_str(
            &mut s,
            "font-family",
            "\"Inter Variable\", Segoe UI, system-ui, sans-serif, serif"
        ));
        assert_eq!(s.families[0], family::id("inter variable"));
        assert_eq!(s.families[1], family::id("Segoe UI"));
        assert_eq!(s.families[2], family::SYSTEM_UI);
        assert_eq!(s.families[3], family::SANS_SERIF);
        assert!(!s.mono);
        assert!(s.families[0] >= 16);
        let f = s.font();
        assert_eq!((f.weight, f.families), (400, s.families));
    }

    #[test]
    fn tailwind_v4_values() {
        let mut s = ComputedStyle::initial();
        assert!(apply_str(&mut s, "line-height", "calc(1.75 / 1.25)"));
        assert_eq!(s.line_height, LineHeight::Factor(1.4));
        assert!(apply_str(&mut s, "border-radius", "calc(infinity * 1px)"));
        assert_eq!(s.radii(40.0, 20.0).as_uniform(), Some(10.0));
        assert!(apply_str(
            &mut s,
            "translate",
            "calc(calc(1/2 * 100%) * -1) 0"
        ));
        assert_eq!(s.translate[0], Len::Pct(-50.0));
        assert!(apply_str(&mut s, "flex", "1"));
        assert_eq!(
            (s.flex_grow, s.flex_shrink, s.flex_basis),
            (1.0, 1.0, Len::Pct(0.0))
        );
        assert!(apply_str(
            &mut s,
            "grid-template-columns",
            "repeat(3, minmax(0, 1fr))"
        ));
        assert_eq!(s.grid_cols.as_ref().unwrap().tracks.len(), 3);
        assert!(apply_str(&mut s, "grid-column", "1 / -1"));
        assert_eq!((s.grid_col.start, s.grid_col.end), (1, -1));
        assert!(apply_str(&mut s, "grid-column", "span 2 / span 2"));
        assert_eq!(s.grid_col.span, 2);
        assert!(apply_str(&mut s, "inset", "0"));
        assert_eq!(s.inset, [Len::Px(0.0); 4]);
    }

    #[test]
    fn grid_track_lists_with_line_names() {
        let mut s = ComputedStyle::initial();
        assert!(apply_str(
            &mut s,
            "grid-template-columns",
            "[tela] minmax(20px, 1fr) [texto-start] repeat(2, [c] 60px) [texto-end] min-content"
        ));
        let g = s.grid_cols.clone().unwrap();
        assert_eq!(g.tracks.len(), 4);
        assert_eq!(g.tracks[0].min, TrackSize::Len(Len::Px(20.0)));
        assert_eq!(g.tracks[3].max, TrackSize::MinContent);
        let names: Vec<(u16, &str)> = g.names.iter().map(|(i, n)| (*i, &**n)).collect();
        assert_eq!(
            names,
            [
                (0, "tela"),
                (1, "texto-start"),
                (1, "c"),
                (2, "c"),
                (3, "texto-end")
            ]
        );
        assert!(apply_str(
            &mut s,
            "grid-template-columns",
            "100px repeat(auto-fit, minmax(50px, 1fr))"
        ));
        let r = s.grid_cols.as_ref().unwrap().auto_repeat.unwrap();
        assert_eq!((r.at, r.len, r.fit), (1, 1, true));
    }

    #[test]
    fn grid_template_areas() {
        let mut s = ComputedStyle::initial();
        assert!(apply_str(
            &mut s,
            "grid-template-areas",
            "'head head' 'nav main' '. foot'"
        ));
        let a = s.grid_areas.clone().unwrap();
        assert_eq!((a.rows, a.cols), (3, 2));
        assert_eq!(a.line("head", true, false), Some(0));
        assert_eq!(a.line("head", false, true), Some(2));
        assert_eq!(a.line("main-start", false, false), Some(1));
        assert_eq!(a.line("foot", true, true), Some(3));
        // Área que não é retângulo invalida a declaração.
        assert!(!apply_str(&mut s, "grid-template-areas", "'a b' 'b a'"));
        assert!(apply_str(&mut s, "grid-area", "main"));
        let n = s.grid_names.clone().unwrap();
        assert_eq!(n.row[0].as_deref(), Some("main"));
        assert_eq!(n.col[1].as_deref(), Some("main"));
        assert!(apply_str(&mut s, "grid-area", "2 / 1"));
        assert!(s.grid_names.is_none());
        assert!(apply_str(&mut s, "grid-row", "nav"));
        assert_eq!(
            s.grid_names.as_ref().unwrap().row[1].as_deref(),
            Some("nav")
        );
        assert!(apply_str(
            &mut s,
            "grid-template",
            "'t t' auto 'a b' 1fr / 12rem minmax(0, 1fr)"
        ));
        assert_eq!(s.grid_areas.as_ref().unwrap().rows, 2);
        assert_eq!(s.grid_rows.as_ref().unwrap().tracks.len(), 2);
        assert_eq!(s.grid_cols.as_ref().unwrap().tracks.len(), 2);
        assert!(apply_str(
            &mut s,
            "transform",
            "translateY(24px) scale(0.9)"
        ));
        assert_eq!(
            s.transform.as_deref(),
            Some(
                &[
                    TransformFn::Translate(Len::Px(0.0), Len::Px(24.0)),
                    TransformFn::Scale(0.9, 0.9)
                ][..]
            )
        );
    }

    #[test]
    fn box_shadow_lists() {
        let mut s = ComputedStyle::initial();
        s.color = Color::rgb(1, 2, 3);
        // Composição do Tailwind v3/v4 com enchimentos transparentes.
        assert!(apply_str(
            &mut s,
            "box-shadow",
            "0 0 #0000, 0 0 #0000, 0 10px 15px -3px rgb(0 0 0 / 0.1), 0 4px 6px -4px rgb(0 0 0 / 0.1)"
        ));
        let sh = s.box_shadow.clone().unwrap();
        assert_eq!(sh.len(), 2);
        assert_eq!(
            (sh[0].x, sh[0].y, sh[0].blur, sh[0].spread),
            (0.0, 10.0, 15.0, -3.0)
        );
        assert_eq!(sh[0].color.a, 26);
        assert!(!sh[0].inset);
        // Só enchimentos: nenhuma sombra (não custa nada pintar).
        assert!(apply_str(&mut s, "box-shadow", "0 0 #0000, 0 0 #0000"));
        assert!(s.box_shadow.is_none());
        assert!(apply_str(
            &mut s,
            "box-shadow",
            "inset 0 2px 4px 0 red, 1em 1em"
        ));
        let sh = s.box_shadow.clone().unwrap();
        assert!(sh[0].inset);
        assert_eq!(sh[0].color, Color::rgb(255, 0, 0));
        assert_eq!(
            (sh[1].x, sh[1].color),
            (16.0, Color::rgb(1, 2, 3)),
            "currentcolor"
        );
        assert!(!apply_str(&mut s, "box-shadow", "1px"), "um comprimento só");
        assert!(apply_str(&mut s, "box-shadow", "none"));
        assert!(s.box_shadow.is_none());
        assert!(apply_str(&mut s, "text-shadow", "0 1px 2px rgba(0,0,0,.5)"));
        assert_eq!(s.text_shadow.as_ref().unwrap()[0].blur, 2.0);
        assert!(!apply_str(&mut s, "text-shadow", "inset 0 1px red"));
    }

    #[test]
    fn webkit_text_stroke_and_fill_color() {
        let mut s = ComputedStyle::initial();
        assert!(apply_str(
            &mut s,
            "-webkit-text-stroke",
            "2px rgba(255,255,255,.5)"
        ));
        assert_eq!(s.inh().text_stroke_width, 2.0);
        assert_eq!(s.inh().text_stroke_color.unwrap().a, 128);
        assert!(apply_str(&mut s, "-webkit-text-stroke", "thin"));
        assert_eq!(
            (s.inh().text_stroke_width, s.inh().text_stroke_color),
            (1.0, None)
        );
        assert!(!apply_str(&mut s, "-webkit-text-stroke", "2px 3px"));
        assert!(apply_str(&mut s, "-webkit-text-fill-color", "transparent"));
        assert!(s.inh().text_fill_color.unwrap().is_transparent());
        assert!(apply_str(&mut s, "-webkit-text-fill-color", "currentcolor"));
        assert_eq!(s.inh().text_fill_color, None);
        // Herdadas.
        let c = ComputedStyle::inherit_from(&s);
        assert_eq!(c.inh().text_stroke_width, 1.0);
    }

    #[test]
    fn filters() {
        let mut s = ComputedStyle::initial();
        assert!(apply_str(
            &mut s,
            "filter",
            "blur(8px) brightness(1.1) grayscale(100%) hue-rotate(90deg) drop-shadow(0 4px 3px rgb(0 0 0 / 0.07)) saturate(1)"
        ));
        let f = s.filter.clone().unwrap();
        assert_eq!(f[0], Filter::Blur(8.0));
        assert_eq!(f[1], Filter::Brightness(1.1));
        assert_eq!(f[2], Filter::Grayscale(1.0));
        assert_eq!(f[3], Filter::HueRotate(90.0));
        assert!(matches!(f[4], Filter::DropShadow(sh) if sh.y == 4.0 && sh.blur == 3.0));
        assert_eq!(f.len(), 5, "saturate(1) é neutro");
        assert!(apply_str(
            &mut s,
            "backdrop-filter",
            "blur(12px) saturate(180%)"
        ));
        assert_eq!(
            s.backdrop_filter.as_deref(),
            Some(&[Filter::Blur(12.0), Filter::Saturate(1.8)][..])
        );
        assert!(apply_str(&mut s, "filter", "blur(0)"));
        assert!(s.filter.is_none());
        assert!(!apply_str(&mut s, "filter", "wobble(3)"));
        assert!(apply_str(&mut s, "filter", "none"));
        assert!(s.filter.is_none());
    }

    #[test]
    fn transforms() {
        let mut s = ComputedStyle::initial();
        assert!(apply_str(
            &mut s,
            "transform",
            "translate3d(10px, 50%, 0) rotate(calc(45deg * -1)) rotateX(0) skewX(0) scale(1)"
        ));
        assert_eq!(
            s.transform.as_deref(),
            Some(
                &[
                    TransformFn::Translate(Len::Px(10.0), Len::Pct(50.0)),
                    TransformFn::Rotate(-45.0)
                ][..]
            )
        );
        assert!(!s.is_3d());
        // Fora do plano: `rotateX(60deg)` achatado encolhe à metade.
        assert!(apply_str(&mut s, "transform", "rotateX(60deg)"));
        assert!(s.is_3d());
        assert!((s.transform_matrix(100.0, 100.0).d - 0.5).abs() < 1e-3);
        // Tailwind v3: tudo neutro vira identidade.
        assert!(apply_str(
            &mut s,
            "transform",
            "translate(0, 0) rotate(0) skewX(0) skewY(0) scaleX(1) scaleY(1)"
        ));
        assert!(s.transform.is_none());
        assert!(!s.has_transform());
        assert!(apply_str(&mut s, "scale", "105% 105%"));
        assert_eq!(s.scale, [1.05, 1.05]);
        assert!(apply_str(&mut s, "rotate", "calc(12deg * -1)"));
        assert_eq!(s.rotate, -12.0);
        assert!(apply_str(&mut s, "rotate", "x 30deg"));
        assert_eq!(s.rotate, 0.0);
        assert!(apply_str(&mut s, "transform-origin", "top left"));
        assert_eq!(s.transform_origin, [Len::Pct(0.0), Len::Pct(0.0)]);
        assert!(apply_str(&mut s, "transform-origin", "center bottom"));
        assert_eq!(s.transform_origin, [Len::Pct(50.0), Len::Pct(100.0)]);
        assert!(apply_str(&mut s, "transform-origin", "10px 20px 0"));
        assert_eq!(s.transform_origin, [Len::Px(10.0), Len::Px(20.0)]);
        assert!(apply_str(&mut s, "transform", "matrix(1, 0, 0, 1, 5, 6)"));
        assert!(s.transform.is_some());
        assert!(!apply_str(&mut s, "transform", "translate(1px) wobble(2)"));
    }

    #[test]
    fn transform_matrix_order_and_origin() {
        let mut s = ComputedStyle::initial();
        // rotate(90deg) em torno do centro de uma caixa 100 × 50.
        apply_str(&mut s, "transform", "rotate(90deg)");
        let m = s.transform_matrix(100.0, 50.0);
        let (x, y) = m.apply(50.0, 25.0);
        assert!(
            (x - 50.0).abs() < 1e-3 && (y - 25.0).abs() < 1e-3,
            "centro fixo"
        );
        let (x, y) = m.apply(0.0, 0.0);
        assert!((x - 75.0).abs() < 1e-3 && (y + 25.0).abs() < 1e-3);
        // `translate` (propriedade) vem antes de `transform`; % da caixa.
        apply_str(&mut s, "transform", "scale(2)");
        apply_str(&mut s, "transform-origin", "0 0");
        apply_str(&mut s, "translate", "10% 0");
        let m = s.transform_matrix(100.0, 50.0);
        assert_eq!(m.apply(1.0, 1.0), (12.0, 2.0));
    }

    #[test]
    fn grid_justify_and_area() {
        let mut s = ComputedStyle::initial();
        assert!(apply_str(&mut s, "justify-items", "center"));
        assert_eq!(s.justify_items, Align::Center);
        assert!(apply_str(&mut s, "justify-self", "end"));
        assert_eq!(s.justify_self, Some(Align::End));
        assert!(apply_str(&mut s, "place-items", "start end"));
        assert_eq!(s.align_items, Align::Start);
        assert_eq!(s.justify_items, Align::End);
        assert!(apply_str(&mut s, "place-items", "center"));
        assert_eq!(s.align_items, Align::Center);
        assert_eq!(s.justify_items, Align::Center);
        assert!(apply_str(&mut s, "place-self", "end center"));
        assert_eq!(s.align_self, Some(Align::End));
        assert_eq!(s.justify_self, Some(Align::Center));
        assert!(apply_str(&mut s, "place-self", "auto"));
        assert_eq!(s.align_self, None);
        assert_eq!(s.justify_self, None);

        assert!(apply_str(&mut s, "grid-area", "1/1"));
        assert_eq!(
            (s.grid_row.start, s.grid_row.end, s.grid_row.span),
            (1, 0, 0)
        );
        assert_eq!(
            (s.grid_col.start, s.grid_col.end, s.grid_col.span),
            (1, 0, 0)
        );

        assert!(apply_str(&mut s, "grid-area", "2 / 1 / 4 / span 2"));
        assert_eq!(
            (s.grid_row.start, s.grid_row.end, s.grid_row.span),
            (2, 4, 0)
        );
        assert_eq!(
            (s.grid_col.start, s.grid_col.end, s.grid_col.span),
            (1, 0, 2)
        );

        assert!(apply_str(&mut s, "grid-row", "3 / -1"));
        assert_eq!((s.grid_row.start, s.grid_row.end), (3, -1));
        assert!(apply_str(&mut s, "grid-row-start", "2"));
        assert!(apply_str(&mut s, "grid-row-end", "span 3"));
        assert_eq!((s.grid_row.start, s.grid_row.span), (2, 3));
    }
}
