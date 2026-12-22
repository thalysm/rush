//! Canvas 2D próprio (`CanvasRenderingContext2D`).
//!
//! Implementa o modelo de desenho da especificação HTML em Rust puro: a
//! máquina de estados do contexto (transformação, estilos, pilha de
//! `save`/`restore`, recorte), caminhos com curvas exatas, um rasterizador
//! antisserrilhado por área exata (nonzero e evenodd), contornos com
//! pontas, juntas e tracejado, degradês (linear, radial de dois círculos e
//! cônico), padrões, sombras, todos os operadores de composição e modos de
//! mistura, texto pela porta de fontes e um codificador PNG próprio.
//!
//! O bitmap é um [`Image`] com alfa pré-multiplicado (0xAARRGGBB). Os
//! bindings de JS (`rush-webapi`) são finos: cada chamada do JS vira um
//! método de [`Context2D`].
//!
//! Organização:
//! - `path`: [`Path`] (Path2D e caminho atual) e achatamento de curvas;
//! - `raster`: cobertura por acumulação de área com sinal;
//! - `stroke`: contornos (pontas, juntas, tracejado);
//! - `paint`: degradês, padrões e amostragem (`Shader`);
//! - `blend`: operadores de composição e modos de mistura;
//! - `context`: o [`Context2D`];
//! - `text`: `ctx.font`, alinhamento, máscaras de glifos;
//! - `png`: codificador PNG (deflate, CRC32, Adler32) e data URL.

// `Result<(), ()>` é a API pedida: o JS traduz `Err` em exceção.
#![allow(clippy::result_unit_err)]

mod blend;
mod context;
mod fx;
mod paint;
mod path;
mod png;
mod raster;
mod stroke;
mod svg_path;
mod text;

pub use context::Context2D;
pub use paint::{Gradient, GradientKind, Paint, Pattern};
pub use path::Path;
pub use png::{encode_png, png_data_url};
pub use rush_gfx::{
    Affine, Color, FontSpec, GlyphBitmap, GlyphSource, Image, LineMetrics, TextMeasurer,
};
pub use text::parse_font;

/// Porta de texto (medida + glifos), implementada pelo adaptador de fontes.
pub trait TextPort: TextMeasurer + GlyphSource {}
impl<T: TextMeasurer + GlyphSource + ?Sized> TextPort for T {}

/// Gera `from_name`/`name` (as palavras-chave do JS) para um enum.
macro_rules! keywords {
    ($ty:ident { $($v:ident = $s:literal),* $(,)? }) => {
        impl $ty {
            /// Valor pela palavra-chave do JS (`None` se desconhecida).
            pub fn from_name(s: &str) -> Option<$ty> {
                match s {
                    $($s => Some($ty::$v),)*
                    _ => None,
                }
            }

            /// Palavra-chave do JS.
            pub fn name(self) -> &'static str {
                match self {
                    $($ty::$v => $s,)*
                }
            }
        }
    };
}

/// Regra de preenchimento (`"nonzero"` / `"evenodd"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}
keywords!(FillRule {
    NonZero = "nonzero",
    EvenOdd = "evenodd"
});

/// `lineCap`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineCap {
    #[default]
    Butt,
    Round,
    Square,
}
keywords!(LineCap {
    Butt = "butt",
    Round = "round",
    Square = "square"
});

/// `lineJoin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}
keywords!(LineJoin {
    Miter = "miter",
    Round = "round",
    Bevel = "bevel"
});

/// `textAlign` (`start`/`end` seguem a direção ltr).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Start,
    End,
    Left,
    Right,
    Center,
}
keywords!(TextAlign {
    Start = "start",
    End = "end",
    Left = "left",
    Right = "right",
    Center = "center"
});

/// `textBaseline`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextBaseline {
    Top,
    Hanging,
    Middle,
    #[default]
    Alphabetic,
    Ideographic,
    Bottom,
}
keywords!(TextBaseline {
    Top = "top",
    Hanging = "hanging",
    Middle = "middle",
    Alphabetic = "alphabetic",
    Ideographic = "ideographic",
    Bottom = "bottom"
});

/// Repetição de `createPattern` (a string vazia também vale `repeat`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Repeat,
    RepeatX,
    RepeatY,
    NoRepeat,
}
impl Repeat {
    /// Valor pela palavra-chave do JS (`None` se desconhecida).
    pub fn from_name(s: &str) -> Option<Repeat> {
        Some(match s {
            "repeat" | "" => Repeat::Repeat,
            "repeat-x" => Repeat::RepeatX,
            "repeat-y" => Repeat::RepeatY,
            "no-repeat" => Repeat::NoRepeat,
            _ => return None,
        })
    }

    /// Palavra-chave do JS.
    pub fn name(self) -> &'static str {
        match self {
            Repeat::Repeat => "repeat",
            Repeat::RepeatX => "repeat-x",
            Repeat::RepeatY => "repeat-y",
            Repeat::NoRepeat => "no-repeat",
        }
    }
}

/// `globalCompositeOperation`: operadores de Porter-Duff, `lighter` e os
/// modos de mistura do Compositing and Blending 1 (misturar e depois
/// `source-over`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Composite {
    #[default]
    SourceOver,
    SourceIn,
    SourceOut,
    SourceAtop,
    DestinationOver,
    DestinationIn,
    DestinationOut,
    DestinationAtop,
    Lighter,
    Copy,
    Xor,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    // Modos não separáveis (também aceitos pelo Chrome).
    Hue,
    Saturation,
    Color,
    Luminosity,
}
keywords!(Composite {
    SourceOver = "source-over",
    SourceIn = "source-in",
    SourceOut = "source-out",
    SourceAtop = "source-atop",
    DestinationOver = "destination-over",
    DestinationIn = "destination-in",
    DestinationOut = "destination-out",
    DestinationAtop = "destination-atop",
    Lighter = "lighter",
    Copy = "copy",
    Xor = "xor",
    Multiply = "multiply",
    Screen = "screen",
    Overlay = "overlay",
    Darken = "darken",
    Lighten = "lighten",
    ColorDodge = "color-dodge",
    ColorBurn = "color-burn",
    HardLight = "hard-light",
    SoftLight = "soft-light",
    Difference = "difference",
    Exclusion = "exclusion",
    Hue = "hue",
    Saturation = "saturation",
    Color = "color",
    Luminosity = "luminosity"
});

/// Resultado de `measureText` (px CSS; distâncias como no Chrome).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub actual_left: f32,
    pub actual_right: f32,
    pub actual_ascent: f32,
    pub actual_descent: f32,
    pub font_ascent: f32,
    pub font_descent: f32,
    pub em_ascent: f32,
    pub em_descent: f32,
    pub alphabetic_baseline: f32,
    pub hanging_baseline: f32,
    pub ideographic_baseline: f32,
}

/// Cor CSS (`fillStyle = "..."`), via rush-css. `currentcolor` vira preto
/// (o canvas não tem elemento de referência aqui); inválida = `None` (o
/// setter é ignorado).
pub fn parse_color(css: &str) -> Option<Color> {
    let vals = rush_css::parse_value(css.trim());
    let [v] = vals.as_slice() else {
        return None;
    };
    if v.is_ident("currentcolor") {
        return Some(Color::BLACK);
    }
    rush_css::parse_color(v)
}

/// Serialização do Chrome: `#rrggbb` se opaca, senão `rgba(r, g, b, a)` com
/// o alfa na menor forma decimal que volta ao mesmo byte (`0.5`, `0.25`).
pub fn color_to_css(c: Color) -> String {
    if c.a == 255 {
        return format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
    }
    format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, alpha_str(c.a))
}

/// Alfa de 8 bits como o decimal mais curto (até 8 casas) que, vezes 255 e
/// arredondado, devolve o mesmo byte.
fn alpha_str(a: u8) -> String {
    if a == 0 {
        return "0".into();
    }
    let v = a as f64 / 255.0;
    for p in 1..=8 {
        let s = format!("{v:.p$}");
        let back: f64 = s.parse().unwrap_or(v);
        if (back * 255.0).round() as i64 == a as i64 {
            let s = s.trim_end_matches('0').trim_end_matches('.');
            return s.to_string();
        }
    }
    format!("{v}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_round_trip() {
        assert_eq!(
            Composite::from_name("destination-atop"),
            Some(Composite::DestinationAtop)
        );
        assert_eq!(Composite::Lighter.name(), "lighter");
        assert_eq!(Composite::from_name("plus"), None);
        assert_eq!(Repeat::from_name(""), Some(Repeat::Repeat));
        assert_eq!(Repeat::RepeatX.name(), "repeat-x");
        assert_eq!(FillRule::from_name("evenodd"), Some(FillRule::EvenOdd));
        assert_eq!(TextBaseline::Ideographic.name(), "ideographic");
        assert_eq!(LineJoin::from_name("bevel"), Some(LineJoin::Bevel));
    }

    #[test]
    fn colors_like_chrome() {
        assert_eq!(parse_color("red"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(parse_color(" #0f08 "), Some(Color::rgba(0, 255, 0, 0x88)));
        assert_eq!(parse_color("currentColor"), Some(Color::BLACK));
        assert_eq!(
            parse_color("rgb(1 2 3 / 50%)"),
            Some(Color::rgba(1, 2, 3, 128))
        );
        assert_eq!(parse_color("nope"), None);
        assert_eq!(parse_color("red blue"), None);
        assert_eq!(color_to_css(Color::rgb(255, 0, 16)), "#ff0010");
        assert_eq!(
            color_to_css(Color::rgba(255, 0, 0, 128)),
            "rgba(255, 0, 0, 0.5)"
        );
        assert_eq!(
            color_to_css(Color::rgba(1, 2, 3, 64)),
            "rgba(1, 2, 3, 0.25)"
        );
        assert_eq!(color_to_css(Color::TRANSPARENT), "rgba(0, 0, 0, 0)");
        assert_eq!(color_to_css(Color::rgba(0, 0, 0, 26)), "rgba(0, 0, 0, 0.1)");
    }
}
