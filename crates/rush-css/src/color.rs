//! Cores CSS: nomes, hexadecimal, funções (`rgb()`, `oklch()`, `color()`...),
//! `color-mix()` e cores relativas (`rgb(from ...)`).

use std::cell::Cell;
use std::sync::OnceLock;

use crate::math::{self, Kind};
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

/// Nomes antigos de cor do sistema e o atual que responde por cada um (CSS
/// Color 4, apêndice A).
const OLD_SYSTEM: &[(&str, &str)] = &[
    ("activeborder", "buttonborder"),
    ("activecaption", "canvas"),
    ("appworkspace", "canvas"),
    ("background", "canvas"),
    ("buttonhighlight", "buttonface"),
    ("buttonshadow", "buttonface"),
    ("captiontext", "canvastext"),
    ("inactiveborder", "buttonborder"),
    ("inactivecaption", "canvas"),
    ("inactivecaptiontext", "graytext"),
    ("infobackground", "canvas"),
    ("infotext", "canvastext"),
    ("menu", "canvas"),
    ("menutext", "canvastext"),
    ("scrollbar", "canvas"),
    ("threeddarkshadow", "buttonborder"),
    ("threedface", "buttonface"),
    ("threedhighlight", "buttonborder"),
    ("threedlightshadow", "buttonborder"),
    ("threedshadow", "buttonborder"),
    ("window", "canvas"),
    ("windowframe", "buttonborder"),
    ("windowtext", "canvastext"),
];

thread_local! {
    static DARK: Cell<bool> = const { Cell::new(false) };
    /// `currentcolor` dentro de `color-mix()`, `light-dark()` e `from`.
    static CURRENT: Cell<Color> = const { Cell::new(Color::BLACK) };
}

/// Esquema (`color-scheme`) do elemento cujas cores serão lidas agora: vale
/// para as cores de sistema e `light-dark()` nesta thread.
pub fn set_dark(on: bool) {
    DARK.with(|d| d.set(on));
}

/// A cor do texto do elemento cujas cores serão lidas agora: o
/// `currentcolor` de dentro das funções de cor.
pub fn set_current(c: Color) {
    CURRENT.with(|x| x.set(c));
}

/// `Canvas`, `LinkText`... (e os nomes antigos) e não uma cor de nome fixo.
pub fn is_system_color(name: &str) -> bool {
    let is = |n: &str| n.eq_ignore_ascii_case(name);
    SYSTEM.iter().any(|(n, ..)| is(n)) || OLD_SYSTEM.iter().any(|(n, _)| is(n))
}

pub fn named_color(name: &str) -> Option<Color> {
    // Nenhum nome passa disto: palavra maior não é cor (e a maioria das
    // palavras que chegam aqui não é).
    let mut buf = [0u8; 24];
    let low = buf.get_mut(..name.len())?;
    low.copy_from_slice(name.as_bytes());
    low.make_ascii_lowercase();
    let low = std::str::from_utf8(low).ok()?;
    static SORTED: OnceLock<Vec<(&'static str, u32)>> = OnceLock::new();
    let sorted = SORTED.get_or_init(|| {
        let mut l = NAMED.to_vec();
        l.sort_unstable();
        l
    });
    if let Ok(i) = sorted.binary_search_by_key(&low, |c| c.0) {
        return Some(Color::hex(sorted[i].1));
    }
    if low == "transparent" {
        return Some(Color::TRANSPARENT);
    }
    let old = OLD_SYSTEM.iter().find(|(n, _)| *n == low);
    let low = old.map_or(low, |o| o.1);
    let (_, light, dark) = SYSTEM.iter().find(|(n, ..)| *n == low)?;
    if let Some(c) = crate::forced::forced_colors() {
        return Some(Color::hex(crate::forced::system(&c, low)));
    }
    Some(Color::hex(if DARK.with(|d| d.get()) {
        *dark
    } else {
        *light
    }))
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

// ------------------------------------------------------ espaços de cor

/// Diz se o matiz de uma cor não quer dizer nada (cinza).
type Powerless = fn(Rgb) -> bool;

/// Espaço em que uma função de cor escreve os canais.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Space {
    Srgb,
    SrgbLinear,
    P3,
    A98,
    ProPhoto,
    Rec2020,
    XyzD50,
    XyzD65,
    Lab,
    Lch,
    Oklab,
    Oklch,
    Hsl,
    Hwb,
}

type Rgb = [f32; 3];
type Matrix = [Rgb; 3];

const SRGB_XYZ: Matrix = [
    [0.412_390_8, 0.357_584_33, 0.180_480_8],
    [0.212_639, 0.715_168_66, 0.072_192_32],
    [0.019_330_82, 0.119_194_78, 0.950_532_1],
];
const XYZ_SRGB: Matrix = [
    [3.240_97, -1.537_383_2, -0.498_610_76],
    [-0.969_243_65, 1.875_967_5, 0.041_555_06],
    [0.055_630_08, -0.203_976_96, 1.056_971_5],
];
const P3_XYZ: Matrix = [
    [0.486_570_95, 0.265_667_7, 0.198_217_29],
    [0.228_974_56, 0.691_738_5, 0.079_286_91],
    [0.0, 0.045_113_38, 1.043_944_4],
];
const XYZ_P3: Matrix = [
    [2.493_497, -0.931_383_6, -0.402_710_78],
    [-0.829_489, 1.762_664, 0.023_624_69],
    [0.035_845_83, -0.076_172_39, 0.956_884_5],
];
const REC2020_XYZ: Matrix = [
    [0.636_958_06, 0.144_616_9, 0.168_880_98],
    [0.262_700_2, 0.677_998_07, 0.059_301_72],
    [0.0, 0.028_072_69, 1.060_985],
];
const XYZ_REC2020: Matrix = [
    [1.716_651_2, -0.355_670_78, -0.253_366_3],
    [-0.666_684_3, 1.616_481_2, 0.015_768_55],
    [0.017_639_86, -0.042_770_61, 0.942_103_1],
];
const A98_XYZ: Matrix = [
    [0.576_669_04, 0.185_558_24, 0.188_228_65],
    [0.297_344_98, 0.627_363_57, 0.075_291_46],
    [0.027_031_36, 0.070_688_85, 0.991_337_5],
];
const XYZ_A98: Matrix = [
    [2.041_587_9, -0.565_007, -0.344_731_35],
    [-0.969_243_65, 1.875_967_5, 0.041_555_06],
    [0.013_444_28, -0.118_362_39, 1.015_175],
];
const PROPHOTO_XYZ50: Matrix = [
    [0.797_760_5, 0.135_185_84, 0.031_349_35],
    [0.288_071_1, 0.711_843_2, 0.000_085_65],
    [0.0, 0.0, 0.825_104_6],
];
const XYZ50_PROPHOTO: Matrix = [
    [1.345_799, -0.255_580_1, -0.051_106_29],
    [-0.544_622_5, 1.508_232_7, 0.020_536_03],
    [0.0, 0.0, 1.211_967_5],
];
const D50_D65: Matrix = [
    [0.955_473_4, -0.023_098_54, 0.063_259_31],
    [-0.028_369_7, 1.009_995_5, 0.021_041_4],
    [0.012_314_0, -0.020_507_7, 1.330_365_9],
];
const D65_D50: Matrix = [
    [1.047_929_8, 0.022_946_79, -0.050_192_23],
    [0.029_627_8, 0.990_434_5, -0.017_073_83],
    [-0.009_243_06, 0.015_055_19, 0.751_874_3],
];

fn mul(m: &Matrix, v: Rgb) -> Rgb {
    m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2])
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

fn pow(c: f32, e: f32) -> f32 {
    c.signum() * c.abs().powf(e)
}

fn oklab_to_linear([l, a, b]: Rgb) -> Rgb {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    ]
}

fn linear_to_oklab([r, g, b]: Rgb) -> Rgb {
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// Branco D50, a referência de `lab()`.
const D50: Rgb = [0.964_295_7, 1.0, 0.825_104_6];

fn lab_to_xyz50([l, a, b]: Rgb) -> Rgb {
    let fy = (l + 16.0) / 116.0;
    let f = [fy + a / 500.0, fy, fy - b / 200.0];
    let g = |t: f32| {
        let c = t * t * t;
        if c > 216.0 / 24389.0 {
            c
        } else {
            (116.0 * t - 16.0) * 27.0 / 24389.0
        }
    };
    [g(f[0]) * D50[0], g(f[1]), g(f[2]) * D50[2]]
}

fn xyz50_to_lab(v: Rgb) -> Rgb {
    let g = |t: f32| {
        if t > 216.0 / 24389.0 {
            t.cbrt()
        } else {
            (t * 24389.0 / 27.0 + 16.0) / 116.0
        }
    };
    let (x, y, z) = (g(v[0] / D50[0]), g(v[1]), g(v[2] / D50[2]));
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

fn polar([l, a, b]: Rgb) -> Rgb {
    [l, a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.0)]
}

fn unpolar([l, c, h]: Rgb) -> Rgb {
    let h = h.to_radians();
    [l, c * h.cos(), c * h.sin()]
}

/// `h` em graus, `s` e `l` de 0 a 1.
fn hsl_to_rgb([h, s, l]: Rgb) -> Rgb {
    let f = |n: f32| {
        let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0;
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

fn rgb_to_hsl([r, g, b]: Rgb) -> Rgb {
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((hi + lo) / 2.0, hi - lo);
    if d.abs() < 1e-5 {
        return [0.0, 0.0, l];
    }
    let s = (hi - l) / l.min(1.0 - l);
    let h = if hi == r {
        (g - b) / d
    } else if hi == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [(h * 60.0).rem_euclid(360.0), s, l]
}

impl Space {
    /// Espaços de `color()`; `mixing` inclui os que só servem de `in …`.
    fn parse(name: &str, mixing: bool) -> Option<Space> {
        Some(match name.to_ascii_lowercase().as_str() {
            "srgb" => Space::Srgb,
            "srgb-linear" => Space::SrgbLinear,
            "display-p3" => Space::P3,
            "a98-rgb" => Space::A98,
            "prophoto-rgb" => Space::ProPhoto,
            "rec2020" => Space::Rec2020,
            "xyz-d50" => Space::XyzD50,
            "xyz" | "xyz-d65" => Space::XyzD65,
            "lab" if mixing => Space::Lab,
            "lch" if mixing => Space::Lch,
            "oklab" if mixing => Space::Oklab,
            "oklch" if mixing => Space::Oklch,
            "hsl" if mixing => Space::Hsl,
            "hwb" if mixing => Space::Hwb,
            _ => return None,
        })
    }

    fn to_srgb(self, c: Rgb) -> Rgb {
        let xyz = |v: Rgb| mul(&XYZ_SRGB, v);
        let linear = match self {
            Space::Srgb => return c,
            Space::Hsl => return hsl_to_rgb(c),
            Space::Hwb => {
                let [h, w, b] = c;
                if w + b >= 1.0 {
                    return [w / (w + b); 3];
                }
                return hsl_to_rgb([h, 1.0, 0.5]).map(|x| x * (1.0 - w - b) + w);
            }
            Space::SrgbLinear => c,
            Space::P3 => xyz(mul(&P3_XYZ, c.map(to_linear))),
            Space::A98 => xyz(mul(&A98_XYZ, c.map(|x| pow(x, 563.0 / 256.0)))),
            Space::ProPhoto => {
                let lin = c.map(|x| {
                    if x.abs() <= 16.0 / 512.0 {
                        x / 16.0
                    } else {
                        pow(x, 1.8)
                    }
                });
                xyz(mul(&D50_D65, mul(&PROPHOTO_XYZ50, lin)))
            }
            Space::Rec2020 => {
                let lin = c.map(|x| {
                    if x.abs() < 0.018_053_97 * 4.5 {
                        x / 4.5
                    } else {
                        pow((x.abs() + 0.099_296_83) / 1.099_296_8, 1.0 / 0.45) * x.signum()
                    }
                });
                xyz(mul(&REC2020_XYZ, lin))
            }
            Space::XyzD50 => xyz(mul(&D50_D65, c)),
            Space::XyzD65 => xyz(c),
            Space::Lab => xyz(mul(&D50_D65, lab_to_xyz50(c))),
            Space::Lch => xyz(mul(&D50_D65, lab_to_xyz50(unpolar(c)))),
            Space::Oklab => oklab_to_linear(c),
            Space::Oklch => oklab_to_linear(unpolar(c)),
        };
        linear.map(from_linear)
    }

    fn of_srgb(self, c: Rgb) -> Rgb {
        let linear = || c.map(to_linear);
        let xyz = || mul(&SRGB_XYZ, linear());
        let xyz50 = || mul(&D65_D50, xyz());
        match self {
            Space::Srgb => c,
            Space::Hsl => rgb_to_hsl(c),
            Space::Hwb => {
                let (hi, lo) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
                [rgb_to_hsl(c)[0], lo, 1.0 - hi]
            }
            Space::SrgbLinear => linear(),
            Space::P3 => mul(&XYZ_P3, xyz()).map(from_linear),
            Space::A98 => mul(&XYZ_A98, xyz()).map(|x| pow(x, 256.0 / 563.0)),
            Space::ProPhoto => mul(&XYZ50_PROPHOTO, xyz50()).map(|x| {
                if x.abs() < 1.0 / 512.0 {
                    x * 16.0
                } else {
                    pow(x, 1.0 / 1.8)
                }
            }),
            Space::Rec2020 => mul(&XYZ_REC2020, xyz()).map(|x| {
                if x.abs() < 0.018_053_97 {
                    x * 4.5
                } else {
                    (1.099_296_8 * x.abs().powf(0.45) - 0.099_296_83) * x.signum()
                }
            }),
            Space::XyzD50 => xyz50(),
            Space::XyzD65 => xyz(),
            Space::Lab => xyz50_to_lab(xyz50()),
            Space::Lch => polar(xyz50_to_lab(xyz50())),
            Space::Oklab => linear_to_oklab(linear()),
            Space::Oklch => polar(linear_to_oklab(linear())),
        }
    }

    /// Posição do matiz entre os canais e a croma (ou saturação) abaixo da
    /// qual ele não quer dizer nada.
    fn hue(self) -> Option<(usize, Powerless)> {
        Some(match self {
            Space::Hsl => (0, |c| c[1] <= 1e-4),
            Space::Hwb => (0, |c| c[1] + c[2] >= 0.9999),
            Space::Lch => (2, |c| c[1] <= 0.02),
            Space::Oklch => (2, |c| c[1] <= 1e-4),
            _ => return None,
        })
    }
}

// ------------------------------------------------------------- leitura

/// Cor em ponto flutuante: sRGB não linear (pode sair de 0..1) e alfa.
#[derive(Clone, Copy, Debug)]
struct Rgbaf {
    rgb: Rgb,
    alpha: f32,
}

impl Rgbaf {
    fn from_color(c: Color) -> Self {
        Rgbaf {
            rgb: [c.r, c.g, c.b].map(|x| f32::from(x) / 255.0),
            alpha: f32::from(c.a) / 255.0,
        }
    }

    fn to_color(self) -> Color {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let [r, g, b] = self.rgb.map(q);
        Color::rgba(r, g, b, q(self.alpha))
    }
}

/// Um canal: quanto vale 100%, ou o matiz.
#[derive(Clone, Copy)]
enum Channel {
    Upto(f32),
    Hue,
}

/// Os canais da cor de origem (`from`), pelo nome.
type Origin<'a> = &'a [(&'a str, f32)];

fn channel(v: &Value, c: Channel, origin: Origin) -> Option<f32> {
    if let Value::Number(n) = v {
        return Some(*n);
    }
    if v.is_ident("none") {
        return Some(0.0);
    }
    let named = |k: &str| origin.iter().find(|o| k.eq_ignore_ascii_case(o.0));
    let leaf = |v: &Value| match (v, c) {
        (Value::Ident(k), _) => named(k).map(|o| (o.1, Kind::Number)),
        (Value::Percent(p), Channel::Upto(full)) => Some((p / 100.0 * full, Kind::Number)),
        _ => None,
    };
    let (n, kind) = math::eval(v, &leaf)?;
    let ok = kind == Kind::Number || matches!(c, Channel::Hue) && kind == Kind::Angle;
    ok.then_some(n)
}

/// Três canais e o alfa: `a, b, c[, d]` (só fora de `from`) ou
/// `a b c [/ d]`.
fn split(args: &[Value], commas: bool) -> Option<([&Value; 3], Option<&Value>)> {
    if commas && args.contains(&Value::Comma) {
        let mut one = args.split(|a| *a == Value::Comma).map(|p| match p {
            [v] => Some(v),
            _ => None,
        });
        let abc = [one.next()??, one.next()??, one.next()??];
        let alpha = match one.next() {
            Some(a) => Some(a?),
            None => None,
        };
        return one.next().is_none().then_some((abc, alpha));
    }
    match args {
        [a, b, c] => Some(([a, b, c], None)),
        [a, b, c, Value::Slash, d] => Some(([a, b, c], Some(d))),
        _ => None,
    }
}

const HUE: Channel = Channel::Hue;

/// Nome e escala de cada canal de uma função (o valor escrito dividido pela
/// escala é o do espaço de cor).
type Channels = [(&'static str, Channel, f32); 3];

fn function(name: &str) -> Option<(Space, Channels)> {
    use Channel::Upto;
    let one = Upto(1.0);
    Some(match name {
        "rgb" | "rgba" => {
            let c = Upto(255.0);
            (
                Space::Srgb,
                [("r", c, 255.0), ("g", c, 255.0), ("b", c, 255.0)],
            )
        }
        "hsl" | "hsla" => {
            let c = Upto(100.0);
            (
                Space::Hsl,
                [("h", HUE, 1.0), ("s", c, 100.0), ("l", c, 100.0)],
            )
        }
        "hwb" => {
            let c = Upto(100.0);
            (
                Space::Hwb,
                [("h", HUE, 1.0), ("w", c, 100.0), ("b", c, 100.0)],
            )
        }
        "lab" => {
            let c = Upto(125.0);
            (
                Space::Lab,
                [("l", Upto(100.0), 1.0), ("a", c, 1.0), ("b", c, 1.0)],
            )
        }
        "lch" => (
            Space::Lch,
            [
                ("l", Upto(100.0), 1.0),
                ("c", Upto(150.0), 1.0),
                ("h", HUE, 1.0),
            ],
        ),
        "oklab" => {
            let c = Upto(0.4);
            (
                Space::Oklab,
                [("l", one, 1.0), ("a", c, 1.0), ("b", c, 1.0)],
            )
        }
        "oklch" => (
            Space::Oklch,
            [("l", one, 1.0), ("c", Upto(0.4), 1.0), ("h", HUE, 1.0)],
        ),
        _ => return None,
    })
}

/// Canais de `color(espaço …)`.
fn predefined(space: Space) -> Channels {
    let one = Channel::Upto(1.0);
    let names = match space {
        Space::XyzD50 | Space::XyzD65 => ["x", "y", "z"],
        _ => ["r", "g", "b"],
    };
    names.map(|n| (n, one, 1.0))
}

fn color_function(name: &str, args: &[Value]) -> Option<Rgbaf> {
    let (from, args) = match args {
        [f, base, rest @ ..] if f.is_ident("from") => (Some(resolve(base)?), rest),
        _ => (None, args),
    };
    let (space, channels, args) = if name == "color" {
        let space = Space::parse(args.first()?.ident()?, false)?;
        (space, predefined(space), &args[1..])
    } else {
        let (space, channels) = function(name)?;
        (space, channels, args)
    };
    let legacy = matches!(name, "rgb" | "rgba" | "hsl" | "hsla") && from.is_none();
    let (vals, alpha) = split(args, legacy)?;
    let mut origin = Vec::new();
    if let Some(f) = from {
        let c = space.of_srgb(f.rgb);
        origin.extend((0..3).map(|i| (channels[i].0, c[i] * channels[i].2)));
        origin.push(("alpha", f.alpha));
    }
    let mut c = [0.0; 3];
    for i in 0..3 {
        c[i] = channel(vals[i], channels[i].1, &origin)? / channels[i].2;
    }
    match space {
        // Fora de `from`, `rgb()` e `hsl()` cortam na leitura.
        Space::Srgb if name != "color" && from.is_none() => c = c.map(|x| x.clamp(0.0, 1.0)),
        Space::Hsl => {
            c[1] = c[1].max(0.0);
            if from.is_none() {
                c[1] = c[1].min(1.0);
                c[2] = c[2].clamp(0.0, 1.0);
            }
        }
        Space::Lch | Space::Oklch => c[1] = c[1].max(0.0),
        _ => {}
    }
    let alpha = match alpha {
        Some(v) => channel(v, Channel::Upto(1.0), &origin)?.clamp(0.0, 1.0),
        None => from.map_or(1.0, |f| f.alpha),
    };
    Some(Rgbaf {
        rgb: space.to_srgb(c),
        alpha,
    })
}

/// `color-mix(in <espaço> [<matiz> hue], cor1 [p1], cor2 [p2])`.
fn color_mix(args: &[Value]) -> Option<Rgbaf> {
    let parts: Vec<&[Value]> = args.split(|a| *a == Value::Comma).collect();
    let [method, a, b] = parts[..] else {
        return None;
    };
    let [first, space, way @ ..] = method else {
        return None;
    };
    if !first.is_ident("in") {
        return None;
    }
    let space = Space::parse(space.ident()?, true)?;
    let way = match way {
        [] => String::new(),
        [w, h] if h.is_ident("hue") && space.hue().is_some() => w.ident()?.to_ascii_lowercase(),
        _ => return None,
    };
    let side = |p: &[Value]| -> Option<(Rgbaf, Option<f32>)> {
        let pct = |v: &Value| {
            math::eval_as(v, Kind::Percent)
                .filter(|p| (0.0..=100.0).contains(p))
                .map(|p| p / 100.0)
        };
        match p {
            [c] => Some((resolve(c)?, None)),
            [x, y] => match pct(x) {
                Some(p) => Some((resolve(y)?, Some(p))),
                None => Some((resolve(x)?, Some(pct(y)?))),
            },
            _ => None,
        }
    };
    let (c1, p1) = side(a)?;
    let (c2, p2) = side(b)?;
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
    let (mut x1, mut x2) = (space.of_srgb(c1.rgb), space.of_srgb(c2.rgb));
    let hue = space.hue();
    if let Some((h, gray)) = hue {
        // Cor sem matiz próprio (cinza, `transparent`) toma o da outra.
        if gray(x1) || c1.alpha == 0.0 {
            x1[h] = x2[h];
        }
        if gray(x2) || c2.alpha == 0.0 {
            x2[h] = x1[h];
        }
        let d = x2[h] - x1[h];
        x2[h] += match way.as_str() {
            "" | "shorter" if d > 180.0 => -360.0,
            "" | "shorter" if d < -180.0 => 360.0,
            "longer" if d > 0.0 && d < 180.0 => -360.0,
            "longer" if d > -180.0 && d <= 0.0 => 360.0,
            "increasing" if d < 0.0 => 360.0,
            "decreasing" if d > 0.0 => -360.0,
            "" | "shorter" | "longer" | "increasing" | "decreasing" => 0.0,
            _ => return None,
        };
    }
    // Interpolação com alfa pré-multiplicado (menos o matiz), como manda a
    // especificação.
    let alpha = c1.alpha * t1 + c2.alpha * t2;
    let mut out = [0.0f32; 3];
    for i in 0..3 {
        out[i] = if hue.is_some_and(|h| h.0 == i) {
            (x1[i] * t1 + x2[i] * t2).rem_euclid(360.0)
        } else if alpha > 0.0 {
            (x1[i] * c1.alpha * t1 + x2[i] * c2.alpha * t2) / alpha
        } else {
            0.0
        };
    }
    Some(Rgbaf {
        rgb: space.to_srgb(out),
        alpha: alpha * sum.min(1.0),
    })
}

/// Uma cor de dentro de outra função, onde `currentcolor` já tem valor.
fn resolve(v: &Value) -> Option<Rgbaf> {
    if v.is_ident("currentcolor") {
        return Some(Rgbaf::from_color(CURRENT.with(|c| c.get())));
    }
    let Value::Func(name, args) = v else {
        return parse_color(v).map(Rgbaf::from_color);
    };
    match &**name {
        "color-mix" => color_mix(args),
        "light-dark" => {
            let sides: Vec<&[Value]> = args.split(|a| *a == Value::Comma).collect();
            let [[light], [dark]] = sides[..] else {
                return None;
            };
            // As duas precisam valer, qualquer que seja o tema.
            let (light, dark) = (resolve(light)?, resolve(dark)?);
            Some(if DARK.with(|d| d.get()) { dark } else { light })
        }
        _ => color_function(name, args),
    }
}

/// `None` também para `currentcolor` sozinho: quem chama sabe qual é.
pub fn parse_color(v: &Value) -> Option<Color> {
    match v {
        Value::Ident(n) => named_color(n),
        Value::Hash(h) => parse_hex(h),
        Value::Func(..) => resolve(v).map(Rgbaf::to_color),
        _ => None,
    }
}

/// `v` é uma cor que o Rush entende?
pub(crate) fn is_color(v: &Value) -> bool {
    v.is_ident("currentcolor") || parse_color(v).is_some()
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
        assert_eq!(c("RebeccaPurple"), Some(Color::hex(0x663399)));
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

    #[test]
    fn math_and_relative_colors() {
        assert_eq!(
            c("rgb(calc(5 * 2) calc(10% + 10%) min(30, 40) / calc(1 / 2))"),
            Some(Color::rgba(10, 51, 30, 128))
        );
        assert_eq!(c("hsl(calc(60deg * 2) 100% 50%)"), c("lime"));
        assert_eq!(c("rgb(from #102030 r g b / 50%)"), c("#10203080"));
        assert_eq!(c("rgb(from #102030 b g r)"), c("#302010"));
        assert_eq!(c("rgb(from #10203080 r g b)"), c("#10203080"));
        assert_eq!(
            c("rgb(from red calc(r - 55) g b / calc(alpha * .5))"),
            c("rgb(200 0 0 / .5)")
        );
        assert_eq!(c("hsl(from red calc(h + 120) s l)"), c("lime"));
        assert_eq!(c("oklch(from #2b7fff l c h)"), c("#2b7fff"));
        assert_eq!(c("color(from red srgb g r b)"), c("lime"));
        set_current(Color::rgb(0, 0, 255));
        assert_eq!(c("rgb(from currentcolor r g b / 0)"), c("rgb(0 0 255 / 0)"));
        assert_eq!(
            c("color-mix(in srgb, currentcolor, red)"),
            c("rgb(128 0 128)")
        );
        set_current(Color::BLACK);
    }

    #[test]
    fn spaces_round_trip() {
        let all = [
            Space::SrgbLinear,
            Space::P3,
            Space::A98,
            Space::ProPhoto,
            Space::Rec2020,
            Space::XyzD50,
            Space::XyzD65,
            Space::Lab,
            Space::Lch,
            Space::Oklab,
            Space::Oklch,
            Space::Hsl,
            Space::Hwb,
        ];
        for s in all {
            for rgb in [[0.1, 0.5, 0.9], [1.0, 1.0, 1.0], [0.02, 0.01, 0.0]] {
                let back = s.to_srgb(s.of_srgb(rgb));
                for i in 0..3 {
                    assert!((back[i] - rgb[i]).abs() < 0.004, "{s:?} {rgb:?} {back:?}");
                }
            }
        }
        // O matiz vai pelo caminho mais curto.
        assert_eq!(c("color-mix(in hsl, red, blue)"), c("fuchsia"));
        assert_eq!(c("color-mix(in hsl longer hue, red, blue)"), c("lime"));
        assert_eq!(c("color(display-p3 1 1 1)"), c("white"));
    }

    #[test]
    fn invalid_colors() {
        for s in [
            "rgb(1, 2)",
            "rgb(1 2 3 4)",
            "rgb(1, 2, 3 / 4)",
            "rgb(1px 2 3)",
            "hsl(1s 2% 3%)",
            "lab(1, 2, 3)",
            "rgb(from red r g h)",
            "rgb(r g b)",
            "color(nada 1 2 3)",
            "color-mix(red, blue)",
            "color-mix(in srgb, red 0%, blue 0%)",
            "color-mix(in srgb shorter hue, red, blue)",
            "#12345",
            "#ggg",
        ] {
            assert_eq!(c(s), None, "{s}");
        }
    }
}
