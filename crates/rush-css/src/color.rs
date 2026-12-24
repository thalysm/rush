//! Cores CSS: nomes, hexadecimal, `rgb()`, `hsl()`.

use crate::Value;
use rush_gfx::Color;

const NAMED: &[(&str, u32)] = &[
    ("black", 0x000000),
    ("silver", 0xc0c0c0),
    ("gray", 0x808080),
    ("grey", 0x808080),
    ("white", 0xffffff),
    ("maroon", 0x800000),
    ("red", 0xff0000),
    ("purple", 0x800080),
    ("fuchsia", 0xff00ff),
    ("magenta", 0xff00ff),
    ("green", 0x008000),
    ("lime", 0x00ff00),
    ("olive", 0x808000),
    ("yellow", 0xffff00),
    ("navy", 0x000080),
    ("blue", 0x0000ff),
    ("teal", 0x008080),
    ("aqua", 0x00ffff),
    ("cyan", 0x00ffff),
    ("orange", 0xffa500),
    ("aliceblue", 0xf0f8ff),
    ("antiquewhite", 0xfaebd7),
    ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4),
    ("blanchedalmond", 0xffebcd),
    ("blueviolet", 0x8a2be2),
    ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e),
    ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9),
    ("darkgrey", 0xa9a9a9),
    ("darkgreen", 0x006400),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222),
    ("floralwhite", 0xfffaf0),
    ("forestgreen", 0x228b22),
    ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("greenyellow", 0xadff2f),
    ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082),
    ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3),
    ("lightgrey", 0xd3d3d3),
    ("lightgreen", 0x90ee90),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0),
    ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("oldlace", 0xfdf5e6),
    ("olivedrab", 0x6b8e23),
    ("orangered", 0xff4500),
    ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("pink", 0xffc0cb),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("rebeccapurple", 0x663399),
    ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d),
    ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4),
    ("tan", 0xd2b48c),
    ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee),
    ("wheat", 0xf5deb3),
    ("whitesmoke", 0xf5f5f5),
    ("yellowgreen", 0x9acd32),
];

/// Cores de sistema nos esquemas claro e escuro (as do Chrome no Windows).
const SYSTEM: &[(&str, u32, u32)] = &[
    ("canvas", 0xffffff, 0x121212),
    ("canvastext", 0x000000, 0xffffff),
    ("linktext", 0x0000ee, 0x9e9eff),
    ("visitedtext", 0x551a8b, 0xd0adf0),
    ("activetext", 0xff0000, 0xff0000),
    ("buttonface", 0xefefef, 0x6b6b6b),
    ("buttontext", 0x000000, 0xffffff),
    ("buttonborder", 0x000000, 0xffffff),
    ("field", 0xffffff, 0x3b3b3b),
    ("fieldtext", 0x000000, 0xffffff),
    ("graytext", 0x6d6d6d, 0x808080),
    ("highlight", 0x3390ff, 0x0041c6),
    ("highlighttext", 0xffffff, 0xffffff),
    ("mark", 0xffff00, 0xffff00),
    ("marktext", 0x000000, 0x000000),
    ("accentcolor", 0x0075ff, 0x0075ff),
    ("accentcolortext", 0xffffff, 0x000000),
    ("selecteditem", 0x1967d2, 0x99c8ff),
    ("selecteditemtext", 0xffffff, 0x3b3b3b),
];

thread_local! {
    static DARK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Esquema (`color-scheme`) do elemento cujas cores serão lidas agora: vale
/// para as cores de sistema e `light-dark()` nesta thread.
pub fn set_dark(on: bool) {
    DARK.with(|d| d.set(on));
}

/// `Canvas`, `LinkText`... e não uma cor de nome fixo.
pub fn is_system_color(name: &str) -> bool {
    SYSTEM.iter().any(|(n, ..)| n.eq_ignore_ascii_case(name))
}

pub fn named_color(name: &str) -> Option<Color> {
    let lower = name.to_ascii_lowercase();
    if lower == "transparent" {
        return Some(Color::TRANSPARENT);
    }
    let named = NAMED.iter().find(|(n, _)| *n == lower).map(|n| n.1);
    named
        .or_else(|| {
            let (_, light, dark) = SYSTEM.iter().find(|(n, ..)| *n == lower)?;
            if let Some(c) = crate::forced::forced_colors() {
                return Some(crate::forced::system(&c, &lower));
            }
            Some(if DARK.with(|d| d.get()) {
                *dark
            } else {
                *light
            })
        })
        .map(Color::hex)
}

fn hex_digit(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

pub fn parse_hex(h: &str) -> Option<Color> {
    let b = h.as_bytes();
    let d = |i: usize| hex_digit(b[i]);
    match b.len() {
        3 | 4 => {
            let r = d(0)? * 17;
            let g = d(1)? * 17;
            let bl = d(2)? * 17;
            let a = if b.len() == 4 { d(3)? * 17 } else { 255 };
            Some(Color::rgba(r, g, bl, a))
        }
        6 | 8 => {
            let byte = |i: usize| -> Option<u8> { Some(d(i)? * 16 + d(i + 1)?) };
            let a = if b.len() == 8 { byte(6)? } else { 255 };
            Some(Color::rgba(byte(0)?, byte(2)?, byte(4)?, a))
        }
        _ => None,
    }
}

fn channel(v: &Value) -> Option<f32> {
    match v {
        Value::Number(n) => Some(n.clamp(0.0, 255.0)),
        Value::Percent(p) => Some((p * 2.55).clamp(0.0, 255.0)),
        Value::Ident(i) if i.eq_ignore_ascii_case("none") => Some(0.0),
        _ => None,
    }
}

fn alpha(v: &Value) -> Option<f32> {
    match v {
        Value::Number(n) => Some(n.clamp(0.0, 1.0)),
        Value::Percent(p) => Some((p / 100.0).clamp(0.0, 1.0)),
        _ => None,
    }
}

fn hue(v: &Value) -> Option<f32> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Dim(n, u) => Some(match &**u {
            "deg" => *n,
            "rad" => n.to_degrees(),
            "turn" => n * 360.0,
            "grad" => n * 0.9,
            _ => return None,
        }),
        _ => None,
    }
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let h = h.rem_euclid(360.0) / 360.0;
    let f = |n: f32| {
        let k = (n + h * 12.0) % 12.0;
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (f(0.0) * 255.0, f(8.0) * 255.0, f(4.0) * 255.0)
}

/// Cor em ponto flutuante: sRGB não linear 0..1 e alfa 0..1.
#[derive(Clone, Copy, Debug)]
struct Rgbaf([f32; 4]);

impl Rgbaf {
    fn from_color(c: Color) -> Self {
        Rgbaf([
            c.r as f32 / 255.0,
            c.g as f32 / 255.0,
            c.b as f32 / 255.0,
            c.a as f32 / 255.0,
        ])
    }

    fn to_color(self) -> Color {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Color::rgba(q(self.0[0]), q(self.0[1]), q(self.0[2]), q(self.0[3]))
    }
}

fn to_linear(c: f32) -> f32 {
    if c.abs() <= 0.04045 {
        c / 12.92
    } else {
        c.signum() * ((c.abs() + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(c: f32) -> f32 {
    if c.abs() <= 0.003_130_8 {
        c * 12.92
    } else {
        c.signum() * (1.055 * c.abs().powf(1.0 / 2.4) - 0.055)
    }
}

fn oklab_to_srgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    let r = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let g = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let bl = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;
    [from_linear(r), from_linear(g), from_linear(bl)]
}

fn srgb_to_oklab(c: [f32; 3]) -> [f32; 3] {
    let (r, g, b) = (to_linear(c[0]), to_linear(c[1]), to_linear(c[2]));
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// CIE Lab (D50) → sRGB.
fn lab_to_srgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let inv = |t: f32| {
        if t > 6.0 / 29.0 {
            t * t * t
        } else {
            3.0 * (6.0f32 / 29.0).powi(2) * (t - 4.0 / 29.0)
        }
    };
    let (x, y, z) = (0.964_22 * inv(fx), inv(fy), 0.825_21 * inv(fz));
    // D50 → D65 (Bradford) e XYZ → sRGB linear, numa matriz só.
    let r = 3.134_136_2 * x - 1.617_386_3 * y - 0.490_662 * z;
    let g = -0.978_795_6 * x + 1.916_254_6 * y + 0.033_442_8 * z;
    let bl = 0.071_955_4 * x - 0.228_976_9 * y + 1.405_386_7 * z;
    [from_linear(r), from_linear(g), from_linear(bl)]
}

fn num(v: &Value, pct_scale: f32) -> Option<f32> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Percent(p) => Some(p / 100.0 * pct_scale),
        Value::Ident(i) if i.eq_ignore_ascii_case("none") => Some(0.0),
        _ => None,
    }
}

/// `color-mix(in <espaço>, cor1 [p1], cor2 [p2])`.
fn color_mix(args: &[Value]) -> Option<Color> {
    let parts: Vec<&[Value]> = args.split(|a| *a == Value::Comma).collect();
    if parts.len() != 3 {
        return None;
    }
    let space = parts[0].get(1)?.ident()?.to_ascii_lowercase();
    let side = |p: &[Value]| -> Option<(Rgbaf, Option<f32>)> {
        let mut color = None;
        let mut pct = None;
        for v in p {
            match v {
                Value::Percent(x) => pct = Some(x / 100.0),
                other => color = Some(parse_color(other)?),
            }
        }
        Some((Rgbaf::from_color(color?), pct))
    };
    let (c1, p1) = side(parts[1])?;
    let (c2, p2) = side(parts[2])?;
    let (w1, w2) = match (p1, p2) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, 1.0 - a),
        (None, Some(b)) => (1.0 - b, b),
        (None, None) => (0.5, 0.5),
    };
    let sum = w1 + w2;
    if sum <= 0.0 {
        return None;
    }
    let (t1, t2) = (w1 / sum, w2 / sum);
    // Interpolação com alfa pré-multiplicado, como manda a especificação.
    let (a1, a2) = (c1.0[3], c2.0[3]);
    let alpha = a1 * t1 + a2 * t2;
    let conv = |c: Rgbaf| -> [f32; 3] {
        let rgb = [c.0[0], c.0[1], c.0[2]];
        match space.as_str() {
            "oklab" | "oklch" => srgb_to_oklab(rgb),
            "srgb-linear" => rgb.map(to_linear),
            _ => rgb,
        }
    };
    let (x1, x2) = (conv(c1), conv(c2));
    let mut out = [0.0f32; 3];
    for i in 0..3 {
        let v = x1[i] * a1 * t1 + x2[i] * a2 * t2;
        out[i] = if alpha > 0.0 { v / alpha } else { 0.0 };
    }
    let rgb = match space.as_str() {
        "oklab" | "oklch" => oklab_to_srgb(out[0], out[1], out[2]),
        "srgb-linear" => out.map(from_linear),
        _ => out,
    };
    let alpha = alpha * sum.min(1.0);
    Some(Rgbaf([rgb[0], rgb[1], rgb[2], alpha]).to_color())
}

pub fn parse_color(v: &Value) -> Option<Color> {
    match v {
        Value::Ident(n) => named_color(n),
        Value::Hash(h) => parse_hex(h),
        Value::Func(name, args) if &**name == "light-dark" => {
            let mut sides = args.iter().filter(|a| !matches!(a, Value::Comma));
            let (light, dark) = (sides.next()?, sides.next()?);
            parse_color(if DARK.with(|d| d.get()) { dark } else { light })
        }
        Value::Func(name, args) if &**name == "color-mix" => color_mix(args),
        Value::Func(name, args) => {
            let name = name.to_ascii_lowercase();
            let mut args: Vec<&Value> = args
                .iter()
                .filter(|a| !matches!(a, Value::Comma | Value::Slash))
                .collect();
            // color(srgb r g b / a): display-p3 e afins tratados como sRGB.
            if name == "color" {
                let space = args.first()?.ident()?.to_ascii_lowercase();
                args.remove(0);
                let ch = |i: usize| num(args.get(i).copied()?, 1.0);
                let a = args.get(3).and_then(|v| alpha(v)).unwrap_or(1.0);
                let mut rgb = [ch(0)?, ch(1)?, ch(2)?];
                if space == "srgb-linear" {
                    rgb = rgb.map(from_linear);
                }
                return Some(Rgbaf([rgb[0], rgb[1], rgb[2], a]).to_color());
            }
            let a = args.get(3).and_then(|v| alpha(v)).unwrap_or(1.0);
            let rgb: [f32; 3] = match name.as_str() {
                "rgb" | "rgba" => [
                    channel(args.first()?)? / 255.0,
                    channel(args.get(1)?)? / 255.0,
                    channel(args.get(2)?)? / 255.0,
                ],
                "hsl" | "hsla" => {
                    let pct = |v: &Value| match v {
                        Value::Percent(p) => Some(p / 100.0),
                        Value::Number(n) => Some(n / 100.0),
                        _ => None,
                    };
                    let (r, g, b) =
                        hsl_to_rgb(hue(args.first()?)?, pct(args.get(1)?)?, pct(args.get(2)?)?);
                    [r / 255.0, g / 255.0, b / 255.0]
                }
                "hwb" => {
                    let w = num(args.get(1)?, 1.0)?;
                    let b = num(args.get(2)?, 1.0)?;
                    let (w, b) = if w + b > 1.0 {
                        (w / (w + b), b / (w + b))
                    } else {
                        (w, b)
                    };
                    let (r, g, bl) = hsl_to_rgb(hue(args.first()?)?, 1.0, 0.5);
                    [r, g, bl].map(|c| c / 255.0 * (1.0 - w - b) + w)
                }
                "oklab" => oklab_to_srgb(
                    num(args.first()?, 1.0)?,
                    num(args.get(1)?, 0.4)?,
                    num(args.get(2)?, 0.4)?,
                ),
                "oklch" => {
                    let l = num(args.first()?, 1.0)?;
                    let c = num(args.get(1)?, 0.4)?;
                    let h = hue(args.get(2)?).unwrap_or(0.0).to_radians();
                    oklab_to_srgb(l, c * h.cos(), c * h.sin())
                }
                "lab" => lab_to_srgb(
                    num(args.first()?, 100.0)?,
                    num(args.get(1)?, 125.0)?,
                    num(args.get(2)?, 125.0)?,
                ),
                "lch" => {
                    let l = num(args.first()?, 100.0)?;
                    let c = num(args.get(1)?, 150.0)?;
                    let h = hue(args.get(2)?).unwrap_or(0.0).to_radians();
                    lab_to_srgb(l, c * h.cos(), c * h.sin())
                }
                _ => return None,
            };
            Some(Rgbaf([rgb[0], rgb[1], rgb[2], a]).to_color())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_value;

    fn c(s: &str) -> Option<Color> {
        parse_color(parse_value(s).first()?)
    }

    #[test]
    fn colors() {
        assert_eq!(c("red"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(c("#0f0"), Some(Color::rgb(0, 255, 0)));
        assert_eq!(c("#11223380"), Some(Color::rgba(0x11, 0x22, 0x33, 0x80)));
        assert_eq!(c("rgb(10, 20, 30)"), Some(Color::rgb(10, 20, 30)));
        assert_eq!(c("rgb(10 20 30 / 50%)"), Some(Color::rgba(10, 20, 30, 128)));
        assert_eq!(c("hsl(120, 100%, 50%)"), Some(Color::rgb(0, 255, 0)));
        assert_eq!(c("transparent"), Some(Color::TRANSPARENT));
        assert_eq!(c("nada"), None);
        // Valores conferidos com o Chrome.
        assert_eq!(
            c("oklch(62.3% 0.214 259.815)"),
            Some(Color::rgb(0x2b, 0x7f, 0xff))
        );
        assert_eq!(c("oklab(1 0 0)"), Some(Color::rgb(255, 255, 255)));
        assert_eq!(c("lab(50 0 0)"), Some(Color::rgb(119, 119, 119)));
        assert_eq!(
            c("color-mix(in oklab, #ffffff 70%, transparent)"),
            Some(Color::rgba(255, 255, 255, 179))
        );
        assert_eq!(
            c("color-mix(in srgb, red, blue)"),
            Some(Color::rgb(128, 0, 128))
        );
        assert_eq!(c("hwb(0 0% 0%)"), Some(Color::rgb(255, 0, 0)));
    }
}
