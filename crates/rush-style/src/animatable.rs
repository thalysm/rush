//! As propriedades animáveis que não têm caminho rápido na pintura: as de
//! `anim::Prop` que o motor remenda na lista de pintura (opacidade, cores...)
//! ficam lá; estas entram no estilo e pedem um layout quando o valor muda.
//!
//! Uma tabela só diz, de cada uma, o nome no CSS, como ler e como gravar o
//! valor computado. As discretas trocam de valor sem passar pelo meio
//! (`transition-behavior: allow-discrete`).

use std::sync::{Arc, OnceLock};

use rush_css::{parse_color, Value};
use rush_gfx::Color;

use crate::anim::{lerp, lerp_color, lerp_len, AnimValue, Prop};
use crate::ext::{ClipPath, SvgProps};
use crate::{BgPos, BgSize, ComputedStyle, GridTracks, Len, LineHeight, MaskSpec, TrackSize};

/// Valores que só as propriedades daqui usam.
#[derive(Clone, Debug, PartialEq)]
pub enum Rare {
    /// Inteiro; `None` = `auto`.
    Int(Option<i32>),
    /// Número positivo ou `auto`.
    Opt(Option<f32>),
    /// Cor ou `auto`.
    OptColor(Option<Color>),
    /// `visibility`.
    Visible(bool),
    LineHeight(LineHeight),
    Size(BgSize),
    Sizes(Vec<BgSize>),
    Places(Vec<[BgPos; 2]>),
    Clip(Option<Arc<ClipPath>>),
    Tracks(Option<Arc<GridTracks>>),
    /// Propriedade do SVG, como declarada (`None`: ninguém declarou).
    Svg(Option<Box<[Value]>>),
    /// Sem valores intermediários.
    Word(Word),
}

fn fixed(l: Len) -> bool {
    !matches!(l, Len::Auto | Len::Fit(_) | Len::Expr(_))
}

fn mix_len(a: Len, b: Len, t: f32) -> Option<Len> {
    (a == b || fixed(a) && fixed(b)).then(|| lerp_len(a, b, t))
}

fn mix_pos(a: BgPos, b: BgPos, t: f32) -> BgPos {
    BgPos {
        frac: lerp(a.frac, b.frac, t),
        px: lerp(a.px, b.px, t),
    }
}

fn mix_size(a: BgSize, b: BgSize, t: f32) -> Option<BgSize> {
    match (a, b) {
        (a, b) if a == b => Some(a),
        (BgSize::Explicit(aw, ah), BgSize::Explicit(bw, bh)) => {
            Some(BgSize::Explicit(mix_len(aw, bw, t)?, mix_len(ah, bh, t)?))
        }
        _ => None,
    }
}

fn mix_clip(a: &ClipPath, b: &ClipPath, t: f32) -> Option<ClipPath> {
    let opt = |a: &Option<Len>, b: &Option<Len>| match (a, b) {
        (Some(a), Some(b)) => mix_len(*a, *b, t).map(Some),
        (None, None) => Some(None),
        _ => None,
    };
    Some(match (a, b) {
        (
            ClipPath::Inset {
                top,
                right,
                bottom,
                left,
                radii,
            },
            ClipPath::Inset {
                top: top2,
                right: right2,
                bottom: bottom2,
                left: left2,
                radii: radii2,
            },
        ) => {
            let mut r = *radii;
            for (x, y) in r.iter_mut().zip(radii2) {
                *x = (mix_len(x.0, y.0, t)?, mix_len(x.1, y.1, t)?);
            }
            ClipPath::Inset {
                top: mix_len(*top, *top2, t)?,
                right: mix_len(*right, *right2, t)?,
                bottom: mix_len(*bottom, *bottom2, t)?,
                left: mix_len(*left, *left2, t)?,
                radii: r,
            }
        }
        (
            ClipPath::Circle { r, cx, cy },
            ClipPath::Circle {
                r: r2,
                cx: cx2,
                cy: cy2,
            },
        ) => ClipPath::Circle {
            r: opt(r, r2)?,
            cx: mix_pos(*cx, *cx2, t),
            cy: mix_pos(*cy, *cy2, t),
        },
        (
            ClipPath::Ellipse { rx, ry, cx, cy },
            ClipPath::Ellipse {
                rx: rx2,
                ry: ry2,
                cx: cx2,
                cy: cy2,
            },
        ) => ClipPath::Ellipse {
            rx: opt(rx, rx2)?,
            ry: opt(ry, ry2)?,
            cx: mix_pos(*cx, *cx2, t),
            cy: mix_pos(*cy, *cy2, t),
        },
        (
            ClipPath::Polygon { pts: p, evenodd },
            ClipPath::Polygon {
                pts: q,
                evenodd: rule,
            },
        ) if p.len() == q.len() && evenodd == rule => ClipPath::Polygon {
            pts: p
                .iter()
                .zip(q)
                .map(|(a, b)| Some((mix_len(a.0, b.0, t)?, mix_len(a.1, b.1, t)?)))
                .collect::<Option<_>>()?,
            evenodd: *evenodd,
        },
        _ => return None,
    })
}

/// Trilhas de grid: as mesmas, com medidas do mesmo tipo (`0fr` a `1fr`, o
/// jeito comum de abrir uma sanfona).
fn mix_tracks(a: &GridTracks, b: &GridTracks, t: f32) -> Option<GridTracks> {
    if a.tracks.len() != b.tracks.len()
        || a.auto_repeat != b.auto_repeat
        || a.names != b.names
        || a.subgrid != b.subgrid
    {
        return None;
    }
    let size = |a: TrackSize, b: TrackSize| match (a, b) {
        (a, b) if a == b => Some(a),
        (TrackSize::Len(a), TrackSize::Len(b)) => mix_len(a, b, t).map(TrackSize::Len),
        (TrackSize::Fr(a), TrackSize::Fr(b)) => Some(TrackSize::Fr(lerp(a, b, t).max(0.0))),
        _ => None,
    };
    let mut out = a.clone();
    for (x, y) in out.tracks.iter_mut().zip(&b.tracks) {
        x.min = size(x.min, y.min)?;
        x.max = size(x.max, y.max)?;
        x.fit = match (x.fit, y.fit) {
            (Some(a), Some(b)) => Some(mix_len(a, b, t)?),
            (None, None) => None,
            _ => return None,
        };
    }
    Some(out)
}

/// Os números de um `path()`, com os mesmos comandos na mesma ordem.
fn mix_path(a: &str, b: &str, t: f32) -> Option<String> {
    fn pieces(s: &str) -> Vec<Result<f32, char>> {
        let (s, mut i, mut out) = (s.as_bytes(), 0, Vec::new());
        while i < s.len() {
            let c = s[i];
            if c.is_ascii_whitespace() || c == b',' {
                i += 1;
                continue;
            }
            let from = i;
            if matches!(c, b'+' | b'-') {
                i += 1;
            }
            let mut dot = false;
            while i < s.len() && (s[i].is_ascii_digit() || s[i] == b'.' && !dot) {
                dot |= s[i] == b'.';
                i += 1;
            }
            if i < s.len() && i > from && matches!(s[i], b'e' | b'E') {
                i += 1;
                while i < s.len() && (s[i].is_ascii_digit() || matches!(s[i], b'+' | b'-')) {
                    i += 1;
                }
            }
            let word = std::str::from_utf8(&s[from..i]).unwrap_or("");
            match word.parse() {
                Ok(n) => out.push(Ok(n)),
                Err(_) => {
                    out.push(Err(c as char));
                    i = from + 1;
                }
            }
        }
        out
    }
    let (a, b) = (pieces(a), pieces(b));
    if a.len() != b.len() {
        return None;
    }
    let mut out = String::new();
    for (x, y) in a.into_iter().zip(b) {
        use std::fmt::Write;
        match (x, y) {
            (Ok(x), Ok(y)) => write!(out, "{} ", lerp(x, y, t)).ok()?,
            (Err(x), Err(y)) if x == y => out.push(x),
            _ => return None,
        }
    }
    Some(out)
}

/// Um valor de SVG para o outro, peça a peça.
fn mix_svg(a: &[Value], b: &[Value], t: f32) -> Option<Box<[Value]>> {
    let parts = |v: &[Value]| -> Vec<Value> {
        let sep = |v: &&Value| **v != Value::Comma;
        v.iter().filter(sep).cloned().collect()
    };
    let (mut a, mut b) = (parts(a), parts(b));
    // `stroke-dasharray` de tamanhos diferentes: cada lista se repete.
    let n = a.len().max(b.len());
    if n > 64 || a.is_empty() || b.is_empty() {
        return None;
    }
    for l in [&mut a, &mut b] {
        if n % l.len() != 0 {
            return None;
        }
        *l = l.iter().cycle().take(n).cloned().collect();
    }
    let one = |a: &Value, b: &Value| -> Option<Value> {
        let px = |v: &Value| match v {
            Value::Number(n) => Some(*n),
            Value::Dim(n, u) if u.eq_ignore_ascii_case("px") => Some(*n),
            _ => None,
        };
        Some(match (a, b) {
            (a, b) if a == b => a.clone(),
            (Value::Percent(x), Value::Percent(y)) => Value::Percent(lerp(*x, *y, t)),
            (Value::Dim(x, u), Value::Dim(y, w)) if u == w => {
                Value::Dim(lerp(*x, *y, t), u.clone())
            }
            (Value::Func(f, x), Value::Func(g, y)) if f == g && &**f == "path" => {
                match (&**x, &**y) {
                    ([Value::Str(x)], [Value::Str(y)]) => {
                        Value::Func(f.clone(), vec![Value::Str(mix_path(x, y, t)?.into())])
                    }
                    _ => return None,
                }
            }
            // Zero vale em qualquer unidade.
            (Value::Percent(x), z) if px(z) == Some(0.0) => Value::Percent(lerp(*x, 0.0, t)),
            (z, Value::Percent(y)) if px(z) == Some(0.0) => Value::Percent(lerp(0.0, *y, t)),
            (x, y) => match (px(x), px(y)) {
                (Some(x), Some(y)) => Value::Number(lerp(x, y, t)),
                _ => {
                    let c = lerp_color(parse_color(x)?, parse_color(y)?, t);
                    Value::Hash(format!("{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a).into())
                }
            },
        })
    };
    let out: Option<Vec<Value>> = a.iter().zip(&b).map(|(a, b)| one(a, b)).collect();
    Some(out?.into())
}

/// `v` peça a peça, pela lista mais longa (as curtas se repetem).
fn mix_lists<T: Copy>(a: &[T], b: &[T], f: impl Fn(T, T) -> Option<T>) -> Option<Vec<T>> {
    let n = a.len().max(b.len());
    if a.is_empty() || b.is_empty() {
        return None;
    }
    (0..n).map(|i| f(a[i % a.len()], b[i % b.len()])).collect()
}

impl Rare {
    /// O valor a caminho de `b`; `None` se não há meio do caminho.
    pub fn mix(&self, b: &Rare, t: f32) -> Option<Rare> {
        Some(match (self, b) {
            (Rare::Int(Some(x)), Rare::Int(Some(y))) => {
                Rare::Int(Some((lerp(*x as f32, *y as f32, t) + 0.5).floor() as i32))
            }
            (Rare::Opt(Some(x)), Rare::Opt(Some(y))) => Rare::Opt(Some(lerp(*x, *y, t).max(0.0))),
            (Rare::OptColor(Some(x)), Rare::OptColor(Some(y))) => {
                Rare::OptColor(Some(lerp_color(*x, *y, t)))
            }
            // Visível durante o caminho todo, nos dois sentidos.
            (Rare::Visible(x), Rare::Visible(y)) => Rare::Visible(if t <= 0.0 {
                *x
            } else if t >= 1.0 {
                *y
            } else {
                *x || *y
            }),
            (Rare::LineHeight(x), Rare::LineHeight(y)) => Rare::LineHeight(match (x, y) {
                (LineHeight::Factor(x), LineHeight::Factor(y)) => {
                    LineHeight::Factor(lerp(*x, *y, t).max(0.0))
                }
                (LineHeight::Px(x), LineHeight::Px(y)) => LineHeight::Px(lerp(*x, *y, t).max(0.0)),
                (x, y) if x == y => *x,
                _ => return None,
            }),
            (Rare::Size(x), Rare::Size(y)) => Rare::Size(mix_size(*x, *y, t)?),
            (Rare::Sizes(x), Rare::Sizes(y)) => {
                Rare::Sizes(mix_lists(x, y, |a, b| mix_size(a, b, t))?)
            }
            (Rare::Places(x), Rare::Places(y)) => Rare::Places(mix_lists(x, y, |a, b| {
                Some([mix_pos(a[0], b[0], t), mix_pos(a[1], b[1], t)])
            })?),
            (Rare::Clip(Some(x)), Rare::Clip(Some(y))) => {
                Rare::Clip(Some(Arc::new(mix_clip(x, y, t)?)))
            }
            (Rare::Tracks(Some(x)), Rare::Tracks(Some(y))) => {
                Rare::Tracks(Some(Arc::new(mix_tracks(x, y, t)?)))
            }
            (Rare::Svg(Some(x)), Rare::Svg(Some(y))) => Rare::Svg(Some(mix_svg(x, y, t)?)),
            _ => return None,
        })
    }

    /// O valor mostrado sem meio do caminho: troca na metade, a não ser que
    /// um deles esconda a caixa. Aí o outro fica até o fim.
    pub fn flip(&self, b: &Rare, t: f32) -> Rare {
        let hides = |r: &Rare| {
            matches!(
                r,
                Rare::Word(Word::Display((crate::Display::None, ..)))
                    | Rare::Word(Word::ContentVisibility(2))
            )
        };
        let to = match (hides(self), hides(b)) {
            (true, false) => true,
            (false, true) => t >= 1.0,
            _ => t >= 0.5,
        };
        if to { b } else { self }.clone()
    }
}

/// O valor de `name` em `s`, com o `currentcolor` já resolvido.
fn svg_get(s: &ComputedStyle, name: &str) -> Option<Box<[Value]>> {
    let find = |l: &SvgProps| l.iter().find(|(k, _)| **k == *name).map(|(_, v)| v.clone());
    let mut v = s.ext.as_deref().and_then(|e| find(&e.svg));
    if let Some([Value::Ident(k)]) = v.as_deref() {
        if k.eq_ignore_ascii_case("currentcolor") {
            let c = s.color;
            let hex = format!("{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a);
            v = Some(Box::new([Value::Hash(hex.into())]));
        }
    }
    if v.is_none() {
        // O padrão das que são números.
        let n = match name {
            "stroke-dashoffset" => 0.0,
            "stroke-width" | "stroke-opacity" | "fill-opacity" | "stop-opacity" => 1.0,
            _ => return None,
        };
        v = Some(Box::new([Value::Number(n)]));
    }
    v
}

fn svg_set(s: &mut ComputedStyle, name: &str, v: &Option<Box<[Value]>>) {
    if svg_get(s, name) == *v {
        return;
    }
    let list = &mut s.ext_mut().svg;
    list.retain(|(k, _)| **k != *name);
    if let Some(v) = v {
        list.push((name.into(), v.clone()));
    }
}

fn set_mask(s: &mut ComputedStyle, f: impl FnOnce(&mut MaskSpec)) {
    if let Some(m) = s.mask.as_mut() {
        f(Arc::make_mut(m));
    }
}

/// O lugar de cada tipo de valor em [`AnimValue`] (serve de expressão e de
/// padrão).
macro_rules! kind {
    (num $x:tt) => {
        AnimValue::Num($x)
    };
    (len $x:tt) => {
        AnimValue::Len($x)
    };
    (pair $x:tt) => {
        AnimValue::Translate($x)
    };
    (nums $x:tt) => {
        AnimValue::Scale($x)
    };
    (color $x:tt) => {
        AnimValue::Color($x)
    };
    (shadows $x:tt) => {
        AnimValue::Shadows($x)
    };
    (filters $x:tt) => {
        AnimValue::Filters($x)
    };
    (place $x:tt) => {
        AnimValue::BgPos($x)
    };
    (int $x:tt) => {
        AnimValue::Rare(Rare::Int($x))
    };
    (opt $x:tt) => {
        AnimValue::Rare(Rare::Opt($x))
    };
    (tint $x:tt) => {
        AnimValue::Rare(Rare::OptColor($x))
    };
    (visible $x:tt) => {
        AnimValue::Rare(Rare::Visible($x))
    };
    (leading $x:tt) => {
        AnimValue::Rare(Rare::LineHeight($x))
    };
    (size $x:tt) => {
        AnimValue::Rare(Rare::Size($x))
    };
    (sizes $x:tt) => {
        AnimValue::Rare(Rare::Sizes($x))
    };
    (places $x:tt) => {
        AnimValue::Rare(Rare::Places($x))
    };
    (clip $x:tt) => {
        AnimValue::Rare(Rare::Clip($x))
    };
    (tracks $x:tt) => {
        AnimValue::Rare(Rare::Tracks($x))
    };
}

/// A tabela: nome no Rust, nome no CSS, tipo do valor, leitura e gravação.
macro_rules! table {
    (
        smooth { $($id:ident $css:literal $kind:ident |$s:ident| $get:expr, |$m:ident, $v:ident| $set:expr;)* }
        discrete { $($wid:ident $wcss:literal $ty:ty, |$ws:ident| $wget:expr, |$wm:ident, $wv:ident| $wset:expr;)* }
        svg { $($sid:ident $scss:literal;)* }
    ) => {
        /// Ver o começo do arquivo.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Other { $($id,)* $($wid,)* $($sid,)* }

        /// Valores sem meio do caminho.
        #[derive(Clone, Debug, PartialEq)]
        pub enum Word { $($wid($ty),)* }

        impl Other {
            pub const ALL: &'static [Other] =
                &[$(Other::$id,)* $(Other::$wid,)* $(Other::$sid,)*];

            /// O nome no CSS (uma lista de um só).
            pub fn css(self) -> &'static [&'static str] {
                match self {
                    $(Other::$id => &[$css],)*
                    $(Other::$wid => &[$wcss],)*
                    $(Other::$sid => &[$scss],)*
                }
            }

            pub fn read(self, s: &ComputedStyle) -> AnimValue {
                match self {
                    $(Other::$id => { let $s = s; kind!($kind ($get)) })*
                    $(Other::$wid => {
                        let $ws = s;
                        AnimValue::Rare(Rare::Word(Word::$wid($wget)))
                    })*
                    $(Other::$sid => AnimValue::Rare(Rare::Svg(svg_get(s, $scss))),)*
                }
            }

            pub fn write(self, s: &mut ComputedStyle, v: &AnimValue) {
                match (self, v) {
                    $((Other::$id, kind!($kind $v)) => { let $m = s; $set })*
                    $((Other::$wid, AnimValue::Rare(Rare::Word(Word::$wid($wv)))) => {
                        let $wm = s;
                        $wset
                    })*
                    $((Other::$sid, AnimValue::Rare(Rare::Svg(v))) => svg_set(s, $scss, v),)*
                    _ => {}
                }
            }
        }
    };
}

table! {
    smooth {
        MarginTop "margin-top" len |s| s.margin[0], |s, v| s.margin[0] = *v;
        MarginRight "margin-right" len |s| s.margin[1], |s, v| s.margin[1] = *v;
        MarginBottom "margin-bottom" len |s| s.margin[2], |s, v| s.margin[2] = *v;
        MarginLeft "margin-left" len |s| s.margin[3], |s, v| s.margin[3] = *v;
        PaddingTop "padding-top" len |s| s.padding[0], |s, v| s.padding[0] = plus(*v);
        PaddingRight "padding-right" len |s| s.padding[1], |s, v| s.padding[1] = plus(*v);
        PaddingBottom "padding-bottom" len |s| s.padding[2], |s, v| s.padding[2] = plus(*v);
        PaddingLeft "padding-left" len |s| s.padding[3], |s, v| s.padding[3] = plus(*v);
        MinWidth "min-width" len |s| s.min_width, |s, v| s.min_width = plus(*v);
        MaxWidth "max-width" len |s| s.max_width, |s, v| s.max_width = plus(*v);
        MinHeight "min-height" len |s| s.min_height, |s, v| s.min_height = plus(*v);
        MaxHeight "max-height" len |s| s.max_height, |s, v| s.max_height = plus(*v);
        BorderTopWidth "border-top-width" num |s| s.border_width[0],
            |s, v| s.border_width[0] = v.max(0.0);
        BorderRightWidth "border-right-width" num |s| s.border_width[1],
            |s, v| s.border_width[1] = v.max(0.0);
        BorderBottomWidth "border-bottom-width" num |s| s.border_width[2],
            |s, v| s.border_width[2] = v.max(0.0);
        BorderLeftWidth "border-left-width" num |s| s.border_width[3],
            |s, v| s.border_width[3] = v.max(0.0);
        RadiusTopLeft "border-top-left-radius" pair |s| duo(s.radius[0]),
            |s, v| s.radius[0] = corner(v);
        RadiusTopRight "border-top-right-radius" pair |s| duo(s.radius[1]),
            |s, v| s.radius[1] = corner(v);
        RadiusBottomRight "border-bottom-right-radius" pair |s| duo(s.radius[2]),
            |s, v| s.radius[2] = corner(v);
        RadiusBottomLeft "border-bottom-left-radius" pair |s| duo(s.radius[3]),
            |s, v| s.radius[3] = corner(v);
        Visibility "visibility" visible |s| s.visible, |s, v| s.visible = *v;
        FontSize "font-size" num |s| s.font_size, |s, v| s.font_size = v.max(0.0);
        FontWeight "font-weight" num |s| s.font_weight as f32,
            |s, v| s.font_weight = v.round().clamp(1.0, 1000.0) as u16;
        LetterSpacing "letter-spacing" num |s| s.letter_spacing, |s, v| s.letter_spacing = *v;
        LineHeight "line-height" leading |s| s.line_height, |s, v| s.line_height = *v;
        TextIndent "text-indent" len |s| s.inh().text_indent.unwrap_or(Len::Px(0.0)),
            |s, v| s.inh_mut().text_indent = Some(*v);
        TextShadow "text-shadow" shadows |s| s.text_shadow.clone(),
            |s, v| s.text_shadow = v.clone();
        BackdropFilter "backdrop-filter" filters |s| s.backdrop_filter.clone(),
            |s, v| s.backdrop_filter = v.clone();
        RowGap "row-gap" num |s| s.row_gap, |s, v| s.row_gap = v.max(0.0);
        ColumnGap "column-gap" num |s| s.col_gap, |s, v| s.col_gap = v.max(0.0);
        FlexGrow "flex-grow" num |s| s.flex_grow, |s, v| s.flex_grow = v.max(0.0);
        FlexShrink "flex-shrink" num |s| s.flex_shrink, |s, v| s.flex_shrink = v.max(0.0);
        FlexBasis "flex-basis" len |s| s.flex_basis, |s, v| s.flex_basis = plus(*v);
        Order "order" int |s| Some(s.order), |s, v| s.order = v.unwrap_or(0);
        ZIndex "z-index" int |s| s.z_index, |s, v| s.z_index = *v;
        AspectRatio "aspect-ratio" opt |s| s.aspect_ratio, |s, v| s.aspect_ratio = *v;
        GridColumns "grid-template-columns" tracks |s| s.grid_cols.clone(),
            |s, v| s.grid_cols = v.clone();
        GridRows "grid-template-rows" tracks |s| s.grid_rows.clone(),
            |s, v| s.grid_rows = v.clone();
        TransformOrigin "transform-origin" pair |s| s.transform_origin,
            |s, v| s.transform_origin = *v;
        Perspective "perspective" opt
            |s| s.ext().space.as_deref().and_then(|p| p.perspective),
            |s, v| if let Some(p) = s.ext_mut().space.as_mut() { p.perspective = *v; };
        PerspectiveOrigin "perspective-origin" pair
            |s| s.ext().space.as_deref().map_or([Len::Pct(50.0); 2], |p| p.origin),
            |s, v| if let Some(p) = s.ext_mut().space.as_mut() { p.origin = *v; };
        ClipPath "clip-path" clip |s| s.ext().clip_path.clone(),
            |s, v| s.ext_mut().clip_path = v.clone();
        BackgroundSize "background-size" size |s| s.bg_size, |s, v| s.bg_size = *v;
        MaskPosition "mask-position" places
            |s| s.mask.as_deref().map_or_else(Vec::new, |m| m.positions.clone()),
            |s, v| set_mask(s, |m| m.positions = v.clone());
        MaskSize "mask-size" sizes
            |s| s.mask.as_deref().map_or_else(Vec::new, |m| m.sizes.clone()),
            |s, v| set_mask(s, |m| m.sizes = v.clone());
        ObjectPosition "object-position" place
            |s| s.ext().object_position.unwrap_or([BgPos::CENTER; 2]),
            |s, v| s.ext_mut().object_position = Some(*v);
        OutlineColor "outline-color" color |s| s.ext().outline.color.unwrap_or(s.color),
            |s, v| s.ext_mut().outline.color = Some(*v);
        OutlineWidth "outline-width" num |s| s.ext().outline.width,
            |s, v| s.ext_mut().outline.width = v.max(0.0);
        OutlineOffset "outline-offset" num |s| s.ext().outline.offset,
            |s, v| s.ext_mut().outline.offset = *v;
        BorderSpacing "border-spacing" nums |s| s.inh().border_spacing,
            |s, v| s.inh_mut().border_spacing = *v;
        CaretColor "caret-color" tint |s| s.inh().caret_color,
            |s, v| s.inh_mut().caret_color = *v;
        AccentColor "accent-color" tint |s| s.inh().accent_color,
            |s, v| s.inh_mut().accent_color = *v;
        TextFillColor "-webkit-text-fill-color" color
            |s| s.inh().text_fill_color.unwrap_or(s.color),
            |s, v| s.inh_mut().text_fill_color = Some(*v);
        TextStrokeWidth "-webkit-text-stroke-width" num |s| s.inh().text_stroke_width,
            |s, v| s.inh_mut().text_stroke_width = v.max(0.0);
        TextStrokeColor "-webkit-text-stroke-color" color
            |s| s.inh().text_stroke_color.unwrap_or(s.color),
            |s, v| s.inh_mut().text_stroke_color = Some(*v);
        ColumnWidth "column-width" opt |s| s.ext().columns.width,
            |s, v| s.ext_mut().columns.width = *v;
        ColumnRuleWidth "column-rule-width" num |s| s.ext().columns.rule_width,
            |s, v| s.ext_mut().columns.rule_width = v.max(0.0);
        ColumnRuleColor "column-rule-color" color
            |s| s.ext().columns.rule_color.unwrap_or(s.color),
            |s, v| s.ext_mut().columns.rule_color = Some(*v);
    }
    discrete {
        Display "display" (crate::Display, bool, bool),
            |s| (s.display, s.flow_root, s.table_caption),
            |s, v| (s.display, s.flow_root, s.table_caption) = *v;
        ContentVisibility "content-visibility" u8, |s| s.ext().content_visibility,
            |s, v| s.ext_mut().content_visibility = *v;
        Position "position" crate::Position, |s| s.position, |s, v| s.position = *v;
        OverflowX "overflow-x" (bool, bool), |s| (s.overflow[0], s.overflow_scroll[0]),
            |s, v| (s.overflow[0], s.overflow_scroll[0]) = *v;
        OverflowY "overflow-y" (bool, bool), |s| (s.overflow[1], s.overflow_scroll[1]),
            |s, v| (s.overflow[1], s.overflow_scroll[1]) = *v;
        BackgroundImage "background-image" Option<Arc<[crate::BgImage]>>, |s| s.bg_layers.clone(),
            |s, v| s.bg_layers = v.clone();
        BackgroundRepeat "background-repeat" [bool; 2], |s| s.bg_repeat, |s, v| s.bg_repeat = *v;
        BorderTopStyle "border-top-style" rush_gfx::Line, |s| s.border_style[0],
            |s, v| s.border_style[0] = *v;
        BorderRightStyle "border-right-style" rush_gfx::Line, |s| s.border_style[1],
            |s, v| s.border_style[1] = *v;
        BorderBottomStyle "border-bottom-style" rush_gfx::Line, |s| s.border_style[2],
            |s, v| s.border_style[2] = *v;
        BorderLeftStyle "border-left-style" rush_gfx::Line, |s| s.border_style[3],
            |s, v| s.border_style[3] = *v;
        OutlineStyle "outline-style" (bool, bool, rush_gfx::Line),
            |s| (s.ext().outline.visible, s.ext().outline.auto, s.ext().outline.line),
            |s, v| {
                let o = &mut s.ext_mut().outline;
                (o.visible, o.auto, o.line) = *v;
            };
        BoxSizing "box-sizing" bool, |s| s.border_box, |s, v| s.border_box = *v;
        Float "float" crate::Float, |s| s.float, |s, v| s.float = *v;
        Clear "clear" crate::Clear, |s| s.clear, |s, v| s.clear = *v;
        FlexDirection "flex-direction" (bool, bool), |s| (s.flex_column, s.flex_reverse),
            |s, v| (s.flex_column, s.flex_reverse) = *v;
        FlexWrap "flex-wrap" (bool, bool), |s| (s.flex_wrap, s.wrap_reverse),
            |s, v| (s.flex_wrap, s.wrap_reverse) = *v;
        JustifyContent "justify-content" crate::Justify, |s| s.justify, |s, v| s.justify = *v;
        AlignContent "align-content" crate::Justify, |s| s.align_content,
            |s, v| s.align_content = *v;
        AlignItems "align-items" crate::Align, |s| s.align_items, |s, v| s.align_items = *v;
        AlignSelf "align-self" Option<crate::Align>, |s| s.align_self, |s, v| s.align_self = *v;
        JustifyItems "justify-items" crate::Align, |s| s.justify_items,
            |s, v| s.justify_items = *v;
        JustifySelf "justify-self" Option<crate::Align>, |s| s.justify_self,
            |s, v| s.justify_self = *v;
        FontStyle "font-style" bool, |s| s.italic, |s, v| s.italic = *v;
        FontFamily "font-family" (bool, [u32; 4]), |s| (s.mono, s.families),
            |s, v| (s.mono, s.families) = *v;
        TextAlign "text-align" crate::TextAlign, |s| s.text_align, |s, v| s.text_align = *v;
        TextTransform "text-transform" crate::TextTransform, |s| s.text_transform,
            |s, v| s.text_transform = *v;
        TextDecoration "text-decoration-line" u8, |s| s.decoration, |s, v| s.decoration = *v;
        WhiteSpace "white-space-collapse" crate::WhiteSpace, |s| s.white_space,
            |s, v| s.white_space = *v;
        VerticalAlign "vertical-align" crate::VAlign, |s| s.valign, |s, v| s.valign = *v;
        ListStyle "list-style-type" crate::ListStyle, |s| s.list_style,
            |s, v| s.list_style = *v;
        ObjectFit "object-fit" crate::ObjectFit, |s| s.object_fit, |s, v| s.object_fit = *v;
        MixBlendMode "mix-blend-mode" rush_gfx::Blend, |s| s.blend, |s, v| s.blend = *v;
        Isolation "isolation" bool, |s| s.isolate, |s, v| s.isolate = *v;
        PointerEvents "pointer-events" bool, |s| s.inh().pointer_events_none,
            |s, v| s.inh_mut().pointer_events_none = *v;
        UserSelect "user-select" bool, |s| s.inh().user_select_none,
            |s, v| s.inh_mut().user_select_none = *v;
        Cursor "cursor" Option<&'static str>, |s| s.inh().cursor, |s, v| s.inh_mut().cursor = *v;
    }
    svg {
        Fill "fill";
        FillOpacity "fill-opacity";
        Stroke "stroke";
        StrokeWidth "stroke-width";
        StrokeOpacity "stroke-opacity";
        StrokeDasharray "stroke-dasharray";
        StrokeDashoffset "stroke-dashoffset";
        StrokeMiterlimit "stroke-miterlimit";
        StopColor "stop-color";
        StopOpacity "stop-opacity";
        Cx "cx";
        Cy "cy";
        R "r";
        Rx "rx";
        Ry "ry";
        X "x";
        Y "y";
        D "d";
    }
}

/// Medidas que não ficam negativas (uma curva com `y` fora de 0..1 passa do
/// ponto).
fn plus(l: Len) -> Len {
    match l {
        Len::Px(v) => Len::Px(v.max(0.0)),
        Len::Pct(v) => Len::Pct(v.max(0.0)),
        l => l,
    }
}

fn duo(r: (Len, Len)) -> [Len; 2] {
    [r.0, r.1]
}

fn corner(r: &[Len; 2]) -> (Len, Len) {
    (plus(r[0]), plus(r[1]))
}

impl Other {
    /// Os filhos que não declaram a propriedade seguem o valor animado.
    pub fn inherited(self) -> bool {
        use Other::*;
        matches!(
            self,
            Visibility
                | FontSize
                | FontWeight
                | FontStyle
                | FontFamily
                | LetterSpacing
                | LineHeight
                | TextIndent
                | TextShadow
                | TextAlign
                | TextTransform
                | WhiteSpace
                | ListStyle
                | BorderSpacing
                | CaretColor
                | AccentColor
                | TextFillColor
                | TextStrokeWidth
                | TextStrokeColor
                | PointerEvents
                | Cursor
        )
    }

    /// Só o rasterizador de SVG usa.
    pub fn is_svg(self) -> bool {
        self >= Other::Fill
    }
}

/// As propriedades de um atalho, ou de um nome que segue a direção do texto
/// (os dois lados: o que não muda não anima).
fn shorthand(name: &str) -> &'static [&'static str] {
    match name {
        "margin" => &["margin-top", "margin-right", "margin-bottom", "margin-left"],
        "margin-block" => &["margin-top", "margin-bottom"],
        "margin-inline" | "margin-inline-start" | "margin-inline-end" => {
            &["margin-left", "margin-right"]
        }
        "padding" => &[
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        ],
        "padding-block" => &["padding-top", "padding-bottom"],
        "padding-inline" | "padding-inline-start" | "padding-inline-end" => {
            &["padding-left", "padding-right"]
        }
        "inset-block" => &["top", "bottom"],
        "inset-inline" | "inset-inline-start" | "inset-inline-end" => &["left", "right"],
        "border" => &["border-width", "border-style", "border-color"],
        "border-width" => &[
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
        ],
        "border-style" => &[
            "border-top-style",
            "border-right-style",
            "border-bottom-style",
            "border-left-style",
        ],
        "border-block" => &["border-top", "border-bottom"],
        "border-inline" | "border-inline-start" | "border-inline-end" => {
            &["border-left", "border-right"]
        }
        "border-block-width" => &["border-top-width", "border-bottom-width"],
        "border-inline-width" | "border-inline-start-width" | "border-inline-end-width" => {
            &["border-left-width", "border-right-width"]
        }
        "border-block-color"
        | "border-inline-color"
        | "border-inline-start-color"
        | "border-inline-end-color" => &["border-color"],
        "border-top" => &["border-top-width", "border-top-style", "border-top-color"],
        "border-right" => &[
            "border-right-width",
            "border-right-style",
            "border-right-color",
        ],
        "border-bottom" => &[
            "border-bottom-width",
            "border-bottom-style",
            "border-bottom-color",
        ],
        "border-left" => &[
            "border-left-width",
            "border-left-style",
            "border-left-color",
        ],
        "border-radius" => &[
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-right-radius",
            "border-bottom-left-radius",
        ],
        "background" => &[
            "background-color",
            "background-image",
            "background-position",
            "background-size",
            "background-repeat",
        ],
        "font" => &[
            "font-size",
            "font-weight",
            "font-style",
            "font-family",
            "line-height",
        ],
        "flex" => &["flex-grow", "flex-shrink", "flex-basis"],
        "flex-flow" => &["flex-direction", "flex-wrap"],
        "gap" | "grid-gap" => &["row-gap", "column-gap"],
        "grid-row-gap" => &["row-gap"],
        "grid-column-gap" => &["column-gap"],
        "grid-template" | "grid" => &["grid-template-rows", "grid-template-columns"],
        "outline" => &["outline-color", "outline-style", "outline-width"],
        "overflow" => &["overflow-x", "overflow-y"],
        "columns" => &["column-width"],
        "column-rule" => &["column-rule-width", "column-rule-color"],
        "mask" | "-webkit-mask" => &["mask-position", "mask-size"],
        "text-decoration" => &["text-decoration-line"],
        "white-space" => &["white-space-collapse"],
        "list-style" => &["list-style-type"],
        "-webkit-text-stroke" => &["-webkit-text-stroke-width", "-webkit-text-stroke-color"],
        "place-content" => &["align-content", "justify-content"],
        "place-items" => &["align-items", "justify-items"],
        "place-self" => &["align-self", "justify-self"],
        _ => &[],
    }
}

/// Todas as propriedades animáveis de uma declaração, atalhos incluídos.
/// `core` são as que `anim` conhece.
pub(crate) fn props_of(name: &str, core: fn(&str) -> &'static [Prop]) -> &'static [Prop] {
    // Folhas repetem poucos nomes: cada um é resolvido uma vez por processo.
    static KNOWN: OnceLock<std::collections::HashMap<&'static str, Box<[Prop]>>> = OnceLock::new();
    let direct = core(name);
    // Só estes atalhos têm partes dos dois lados.
    let mixed = matches!(name, "background") || name.starts_with("border");
    if !direct.is_empty() && !mixed {
        return direct;
    }
    let map = KNOWN.get_or_init(|| {
        Other::ALL
            .iter()
            .map(|o| (o.css()[0], Box::from([Prop::Other(*o)])))
            .collect()
    });
    if shorthand(name).is_empty() {
        let n = crate::apply::physical(name, false);
        let known = map.get(n).or_else(|| map.get(n.strip_prefix("-webkit-")?));
        return known.map_or_else(|| core(n), |l| l);
    }
    static SHORT: OnceLock<
        std::sync::RwLock<std::collections::HashMap<Box<str>, &'static [Prop]>>,
    > = OnceLock::new();
    let short = SHORT.get_or_init(Default::default);
    if let Some(l) = short.read().ok().and_then(|m| m.get(name).copied()) {
        return l;
    }
    let mut out: Vec<Prop> = Vec::new();
    for part in shorthand(name) {
        for p in props_of(part, core) {
            if !out.contains(p) {
                out.push(*p);
            }
        }
    }
    // Um por atalho da lista acima: não cresce com a página.
    let out: &'static [Prop] = Box::leak(out.into_boxed_slice());
    if let Ok(mut m) = short.write() {
        m.insert(name.into(), out);
    }
    out
}
