//! Texto do valor que uma animação mostra, para o `getComputedStyle`: sem
//! animação, o texto dessas propriedades sai da própria declaração
//! (`resolved.rs`), e aqui não há declaração.

use rush_gfx::{Filter, Shadow};
use rush_style::anim::{AnimValue, Prop};
use rush_style::animatable::{Other, Rare};
use rush_style::{BgPos, BgSize, Len, TrackSize};

use crate::computed::{color, len, num, px};

/// O texto de `v`, valor da propriedade `p`; `None`: vale o da declaração.
pub(crate) fn text(p: Prop, v: &AnimValue) -> Option<String> {
    let plain = matches!(
        p,
        Prop::Opacity | Prop::Other(Other::FlexGrow | Other::FlexShrink | Other::FontWeight)
    );
    Some(match v {
        AnimValue::Num(n) if p == Prop::Rotate => match *n {
            0.0 => "none".into(),
            n => num(n) + "deg",
        },
        AnimValue::Num(n) if plain => num(*n),
        AnimValue::Num(n) => px(*n),
        AnimValue::Len(l) => len(*l, 0.0),
        AnimValue::Translate(t) => match t {
            [Len::Px(x), Len::Px(y)] if *x == 0.0 && *y == 0.0 && p == Prop::Translate => {
                "none".into()
            }
            [x, y] => pair(len(*x, 0.0), len(*y, 0.0), p == Prop::Translate),
        },
        AnimValue::Scale(k) if p == Prop::Scale => match k {
            [1.0, 1.0] => "none".into(),
            [x, y] => pair(num(*x), num(*y), false),
        },
        AnimValue::Scale([x, y]) => pair(px(*x), px(*y), false),
        AnimValue::Color(c) => color(*c),
        AnimValue::Filters(f) => match f {
            None => "none".into(),
            Some(f) => f.iter().map(filter).collect::<Option<Vec<_>>>()?.join(" "),
        },
        AnimValue::Shadows(l) => match l {
            None => "none".into(),
            Some(l) => {
                let spread = p == Prop::BoxShadow;
                let all: Vec<String> = l.iter().map(|s| shadow(s, spread)).collect();
                all.join(", ")
            }
        },
        AnimValue::BgPos(p) => pair(place(p[0]), place(p[1]), true).to_string(),
        AnimValue::Rare(r) => rare(r)?,
        AnimValue::Transform(_) | AnimValue::Colors(_) | AnimValue::Tokens(_) => return None,
    })
}

/// Dois valores; o segundo some se é igual (ou zero, com `zero`).
fn pair(a: String, b: String, zero: bool) -> String {
    let drop = if zero { b == "0px" } else { a == b };
    if drop {
        a
    } else {
        format!("{a} {b}")
    }
}

fn place(p: BgPos) -> String {
    let pct = num(p.frac * 100.0) + "%";
    match p.px {
        0.0 => pct,
        v if p.frac == 0.0 => px(v),
        v if v < 0.0 => format!("calc({pct} - {})", px(-v)),
        v => format!("calc({pct} + {})", px(v)),
    }
}

fn shadow(s: &Shadow, spread: bool) -> String {
    let mut t = format!("{} {} {} {}", color(s.color), px(s.x), px(s.y), px(s.blur));
    if spread {
        t = t + " " + &px(s.spread);
    }
    if s.inset {
        t += " inset";
    }
    t
}

fn filter(f: &Filter) -> Option<String> {
    let of = |name: &str, v: f32| format!("{name}({})", num(v));
    Some(match f {
        Filter::Blur(v) => format!("blur({})", px(*v)),
        Filter::DropShadow(s) => format!("drop-shadow({})", shadow(s, false)),
        Filter::Brightness(v) => of("brightness", *v),
        Filter::Contrast(v) => of("contrast", *v),
        Filter::Grayscale(v) => of("grayscale", *v),
        Filter::Saturate(v) => of("saturate", *v),
        Filter::Opacity(v) => of("opacity", *v),
        Filter::Invert(v) => of("invert", *v),
        Filter::Sepia(v) => of("sepia", *v),
        Filter::HueRotate(v) => format!("hue-rotate({}deg)", num(*v)),
        Filter::Stroke { .. } => return None,
    })
}

fn size(s: BgSize) -> String {
    match s {
        BgSize::Auto => "auto".into(),
        BgSize::Cover => "cover".into(),
        BgSize::Contain => "contain".into(),
        BgSize::Explicit(w, h) => pair(len(w, 0.0), len(h, 0.0), false),
    }
}

fn rare(r: &Rare) -> Option<String> {
    Some(match r {
        Rare::Int(v) => v.map_or("auto".into(), |v| v.to_string()),
        Rare::Opt(v) => v.map_or("auto".into(), num),
        Rare::OptColor(c) => c.map_or("auto".into(), color),
        Rare::Visible(v) => if *v { "visible" } else { "hidden" }.into(),
        Rare::Size(s) => size(*s),
        Rare::Sizes(l) => l.iter().map(|s| size(*s)).collect::<Vec<_>>().join(", "),
        Rare::Places(l) => {
            let one = |p: &[BgPos; 2]| format!("{} {}", place(p[0]), place(p[1]));
            l.iter().map(one).collect::<Vec<_>>().join(", ")
        }
        Rare::Svg(v) => rush_css::values_to_css(v.as_deref()?),
        Rare::Tracks(Some(t)) if t.auto_repeat.is_none() && !t.subgrid => {
            let one = |t: &rush_style::Track| match (t.min, t.max) {
                (TrackSize::Len(a), TrackSize::Len(b)) if a == b => Some(len(a, 0.0)),
                (_, TrackSize::Fr(f)) => Some(num(f) + "fr"),
                _ => None,
            };
            let all: Option<Vec<String>> = t.tracks.iter().map(one).collect();
            all?.join(" ")
        }
        Rare::Tracks(_) | Rare::Clip(_) | Rare::LineHeight(_) | Rare::Word(_) => return None,
    })
}
