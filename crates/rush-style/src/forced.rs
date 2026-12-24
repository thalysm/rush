//! Cores forçadas (CSS Color Adjust § 3): no alto contraste do Windows, as
//! cores que a página declara dão lugar às que a pessoa escolheu. Cores de
//! sistema (`Canvas`, `LinkText`) passam: já saem da paleta dela.

use rush_css::{is_system_color, named_color, parse_color, Value};

/// O que fazer com uma declaração da página.
#[derive(Debug, PartialEq)]
pub(crate) enum Swap {
    Keep,
    /// Fica a da folha do navegador (ou a herdada).
    Skip,
    New(Vec<Value>),
}

fn is_color(v: &Value) -> bool {
    match v {
        Value::Hash(_) => true,
        Value::Ident(k) => {
            !k.eq_ignore_ascii_case("transparent")
                && !is_system_color(k)
                && named_color(k).is_some()
        }
        Value::Func(name, _) => matches!(
            &*name.to_ascii_lowercase(),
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
                | "light-dark"
        ),
        _ => false,
    }
}

fn is_gradient(v: &Value) -> bool {
    matches!(v, Value::Func(n, _) if n.to_ascii_lowercase().ends_with("gradient"))
}

/// O fundo vira o da janela, com a transparência que tinha: um véu continua
/// deixando ver o que cobre.
fn canvas(v: &Value) -> Value {
    let alpha = parse_color(v).map_or(255, |c| c.a);
    match (alpha, named_color("canvas")) {
        (0, _) => Value::Ident("transparent".into()),
        (1..=254, Some(c)) => {
            Value::Hash(format!("{:02x}{:02x}{:02x}{alpha:02x}", c.r, c.g, c.b).into())
        }
        _ => Value::Ident("canvas".into()),
    }
}

pub(crate) fn swap(name: &str, vals: &[Value]) -> Swap {
    let edge = name.starts_with("border")
        || name.starts_with("outline")
        || name.starts_with("column-rule")
        || name.starts_with("text-decoration")
        || name.starts_with("text-emphasis");
    let to: fn(&Value) -> Option<Value> = match name {
        "color"
        | "caret-color"
        | "accent-color"
        | "scrollbar-color"
        | "-webkit-text-fill-color"
        | "-webkit-text-stroke"
        | "-webkit-text-stroke-color" => {
            return if vals.iter().any(is_color) || matches!(vals, [v] if v.is_ident("transparent"))
            {
                Swap::Skip
            } else {
                Swap::Keep
            };
        }
        // Sombra não tem lugar entre poucas cores.
        "box-shadow" | "text-shadow" => return Swap::Skip,
        "background" | "background-color" | "background-image" => |v| {
            if is_gradient(v) {
                Some(Value::Ident("none".into()))
            } else {
                is_color(v).then(|| canvas(v))
            }
        },
        // A borda transparente aparece: é ela que mostra onde o botão acaba
        // quando o fundo dele some.
        _ if edge => |v| {
            (is_color(v) || v.is_ident("transparent")).then(|| Value::Ident("currentcolor".into()))
        },
        _ => return Swap::Keep,
    };
    if vals.iter().all(|v| to(v).is_none()) {
        return Swap::Keep;
    }
    Swap::New(
        vals.iter()
            .map(|v| to(v).unwrap_or_else(|| v.clone()))
            .collect(),
    )
}
