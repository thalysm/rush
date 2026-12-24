//! Texto do canvas: `ctx.font` (análise e serialização como o Chrome),
//! deslocamentos de `textAlign`/`textBaseline` e o contorno dos glifos, que
//! se preenche ou se traça como qualquer caminho.

use rush_css::Value;
use rush_gfx::{family, Color, FontSpec, LineMetrics, OutlineSeg, TextMeasurer};

use crate::{Path, TextAlign, TextBaseline, TextMetrics};

/// Tamanho de referência para `em`, `rem`, `%` e palavras-chave relativas
/// (o `font-size` padrão do elemento `<canvas>`).
const BASE: f32 = 16.0;

/// Fonte do canvas analisada (`ctx.font`): FontSpec + a forma serializada.
/// Aceita o atalho `font` do CSS: `[estilo] [variante] [peso] [largura]
/// tamanho[/altura-de-linha] famílias`. Inválida (ou palavra-chave global
/// como `inherit`) = `None`.
pub fn parse_font(css: &str) -> Option<(FontSpec, String)> {
    let vals = rush_css::parse_value(css.trim());
    let mut italic = false;
    let mut oblique = false;
    let mut small_caps = false;
    let mut weight: u16 = 400;
    let mut i = 0;
    // Prefixo: estilo, variante, peso, largura (qualquer ordem, até achar o tamanho).
    let size = loop {
        let v = vals.get(i)?;
        i += 1;
        if let Some(s) = size_of(v) {
            break s;
        }
        match v {
            Value::Ident(id) => match id.to_ascii_lowercase().as_str() {
                "normal" => {}
                "italic" => italic = true,
                "oblique" => {
                    oblique = true;
                    if matches!(vals.get(i), Some(Value::Dim(_, u)) if is_angle(u)) {
                        i += 1;
                    }
                }
                "small-caps" => small_caps = true,
                "bold" | "bolder" => weight = 700,
                "lighter" => weight = 100,
                "ultra-condensed" | "extra-condensed" | "condensed" | "semi-condensed"
                | "semi-expanded" | "expanded" | "extra-expanded" | "ultra-expanded" => {}
                _ => return None,
            },
            Value::Number(n) if (1.0..=1000.0).contains(n) => weight = n.round() as u16,
            _ => return None,
        }
    };
    if !(size.is_finite() && size >= 0.0) {
        return None;
    }
    // Altura de linha (ignorada no canvas).
    if matches!(vals.get(i), Some(Value::Slash)) {
        match vals.get(i + 1)? {
            Value::Number(_) | Value::Percent(_) | Value::Dim(..) => {}
            Value::Ident(n) if n.eq_ignore_ascii_case("normal") => {}
            _ => return None,
        }
        i += 2;
    }
    let names = families(&vals[i..])?;
    let mut spec = FontSpec::new(size);
    spec.weight = weight.clamp(1, 1000);
    spec.bold = weight >= 600;
    spec.italic = italic || oblique;
    for (slot, n) in spec.families.iter_mut().zip(&names) {
        *slot = family::id(&n.0);
    }
    let mono_words = ["mono", "courier", "consolas", "menlo", "monaco", "code"];
    spec.mono = names.iter().take(3).any(|(f, _)| {
        let f = f.to_ascii_lowercase();
        mono_words.iter().any(|m| f.contains(m))
    });
    // Serialização como no Chrome: estilo, peso, variante, tamanho em px e
    // famílias (nomes com espaço entre aspas).
    let mut out = String::new();
    if italic {
        out.push_str("italic ");
    }
    if weight == 700 {
        out.push_str("bold ");
    } else if weight != 400 {
        out.push_str(&format!("{weight} "));
    }
    if small_caps {
        out.push_str("small-caps ");
    }
    out.push_str(&fmt_num(size));
    out.push_str("px ");
    for (k, (name, quoted)) in names.iter().enumerate() {
        if k > 0 {
            out.push_str(", ");
        }
        if name.contains(' ') || (*quoted && is_generic(name)) {
            out.push('"');
            out.push_str(name);
            out.push('"');
        } else {
            out.push_str(name);
        }
    }
    Some((spec, out))
}

fn is_angle(u: &str) -> bool {
    matches!(
        u.to_ascii_lowercase().as_str(),
        "deg" | "rad" | "grad" | "turn"
    )
}

fn is_generic(n: &str) -> bool {
    family::id(n) < 16
}

/// Tamanho em px de um valor de `font-size`.
fn size_of(v: &Value) -> Option<f32> {
    match v {
        Value::Dim(n, u) => {
            let k = match u.to_ascii_lowercase().as_str() {
                "px" => 1.0,
                "pt" => 4.0 / 3.0,
                "pc" => 16.0,
                "in" => 96.0,
                "cm" => 96.0 / 2.54,
                "mm" => 96.0 / 25.4,
                "q" => 96.0 / 101.6,
                "em" | "rem" => BASE,
                "ex" => BASE * 0.5,
                "ch" => BASE * 0.5,
                _ => return None,
            };
            Some(n * k)
        }
        Value::Percent(p) => Some(BASE * p / 100.0),
        Value::Number(n) if *n == 0.0 => Some(0.0),
        Value::Ident(id) => Some(match id.to_ascii_lowercase().as_str() {
            "xx-small" => 9.0,
            "x-small" => 10.0,
            "small" => 13.0,
            "medium" => 16.0,
            "large" => 18.0,
            "x-large" => 24.0,
            "xx-large" => 32.0,
            "xxx-large" => 48.0,
            "larger" => BASE * 1.2,
            "smaller" => BASE / 1.2,
            _ => return None,
        }),
        _ => None,
    }
}

/// Lista de famílias: nomes (identificadores juntados por espaço ou
/// strings) separados por vírgula; `(nome, veio entre aspas)`.
fn families(vals: &[Value]) -> Option<Vec<(String, bool)>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for v in vals {
        match v {
            Value::Ident(s) => {
                if quoted {
                    return None;
                }
                let lower = s.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "inherit" | "initial" | "unset" | "revert" | "default"
                ) {
                    return None;
                }
                if !cur.is_empty() {
                    cur.push(' ');
                }
                cur.push_str(s);
            }
            Value::Str(s) => {
                if !cur.is_empty() {
                    return None;
                }
                cur.push_str(s);
                quoted = true;
            }
            Value::Comma => {
                if cur.is_empty() {
                    return None;
                }
                out.push((std::mem::take(&mut cur), quoted));
                quoted = false;
            }
            _ => return None,
        }
    }
    if cur.is_empty() {
        return None;
    }
    out.push((cur, quoted));
    Some(out)
}

/// Número com até 6 algarismos significativos, sem zeros à direita (como o
/// `AppendNumber` do Chrome).
pub(crate) fn fmt_num(v: f32) -> String {
    if v.fract() == 0.0 && v.abs() < 1e9 {
        return format!("{}", v as i64);
    }
    let int_digits = (v.abs().log10().floor() as i32 + 1).max(1);
    let dec = (6 - int_digits).max(0) as usize;
    let s = format!("{v:.dec$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// Métricas verticais de uma fonte, já em px.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VMetrics {
    /// Ascent/descent da fonte (hhea).
    pub ascent: f32,
    pub descent: f32,
    /// Caixa do em normalizada (ascent + descent = tamanho).
    pub em_ascent: f32,
    pub em_descent: f32,
}

impl VMetrics {
    pub fn new(lm: Option<LineMetrics>, size: f32) -> VMetrics {
        let (ascent, descent) = match lm {
            Some(l) if l.ascent + l.descent > 0.0 => (l.ascent, l.descent),
            _ => (size * 0.8, size * 0.2),
        };
        let k = if ascent + descent > 0.0 {
            size / (ascent + descent)
        } else {
            0.0
        };
        VMetrics {
            ascent,
            descent,
            em_ascent: ascent * k,
            em_descent: descent * k,
        }
    }

    /// Quanto a linha de base alfabética fica abaixo da linha indicada por
    /// `textBaseline` (o `GetFontBaseline` do Chrome).
    pub fn baseline_shift(&self, b: TextBaseline) -> f32 {
        match b {
            TextBaseline::Top => self.em_ascent,
            TextBaseline::Hanging => self.ascent * 0.8,
            TextBaseline::Middle => (self.em_ascent - self.em_descent) / 2.0,
            TextBaseline::Alphabetic => 0.0,
            TextBaseline::Ideographic => -self.descent,
            TextBaseline::Bottom => -self.em_descent,
        }
    }
}

/// Deslocamento horizontal do começo do texto em relação ao ponto de
/// ancoragem (direção ltr).
pub(crate) fn align_shift(a: TextAlign, width: f32) -> f32 {
    match a {
        TextAlign::Start | TextAlign::Left => 0.0,
        TextAlign::End | TextAlign::Right => -width,
        TextAlign::Center => -width / 2.0,
    }
}

/// Um trecho do texto com uma cor só (`None`: a tinta do contexto; as
/// camadas de um emoji trazem a delas).
pub(crate) type Ink = (Option<Color>, Path);

/// Contornos de `text`, com origem na caneta inicial sobre a linha de base.
pub(crate) fn outlines(port: &dyn TextMeasurer, text: &str, font: &FontSpec) -> Vec<Ink> {
    let mut out: Vec<Ink> = Vec::new();
    for g in port.outlines(text, font) {
        if out.last().map_or(true, |(c, _)| *c != g.color) {
            out.push((g.color, Path::new()));
        }
        let Some((_, p)) = out.last_mut() else {
            continue;
        };
        let at = |q: [f32; 2]| (g.x + q[0], g.y + q[1]);
        for s in &g.segs {
            match *s {
                OutlineSeg::Move(a) => {
                    let (x, y) = at(a);
                    p.move_to(x, y);
                }
                OutlineSeg::Line(a) => {
                    let (x, y) = at(a);
                    p.line_to(x, y);
                }
                OutlineSeg::Quad(a, b) => {
                    let ((ax, ay), (x, y)) = (at(a), at(b));
                    p.quadratic_to(ax, ay, x, y);
                }
                OutlineSeg::Cubic(a, b, c) => {
                    let ((ax, ay), (bx, by), (x, y)) = (at(a), at(b), at(c));
                    p.bezier_to(ax, ay, bx, by, x, y);
                }
                OutlineSeg::Close => p.close(),
            }
        }
    }
    out
}

/// Caixa da tinta: `(esquerda, direita, acima, abaixo)` da linha de base.
fn ink_box(port: &dyn TextMeasurer, text: &str, font: &FontSpec) -> Option<(f32, f32, f32, f32)> {
    let mut r: Option<(f32, f32, f32, f32)> = None;
    let mut add = |x: f32, y: f32| {
        r = Some(match r {
            None => (x, x, -y, y),
            Some((a, b, c, d)) => (a.min(x), b.max(x), c.max(-y), d.max(y)),
        });
    };
    for g in port.outlines(text, font) {
        let mut from = [0.0; 2];
        for s in &g.segs {
            // Uma curva passa longe dos pontos de controle: vale o meio dela.
            let (to, curve) = match *s {
                OutlineSeg::Move(p) | OutlineSeg::Line(p) => (p, None),
                OutlineSeg::Quad(a, p) => (p, Some((a, a))),
                OutlineSeg::Cubic(a, b, p) => (p, Some((a, b))),
                OutlineSeg::Close => continue,
            };
            if let Some((a, b)) = curve {
                for t in [0.25f32, 0.5, 0.75] {
                    let u = 1.0 - t;
                    let at = |i: usize| match s {
                        OutlineSeg::Quad(..) => {
                            u * u * from[i] + 2.0 * u * t * a[i] + t * t * to[i]
                        }
                        _ => {
                            u * u * u * from[i]
                                + 3.0 * u * u * t * a[i]
                                + 3.0 * u * t * t * b[i]
                                + t * t * t * to[i]
                        }
                    };
                    add(g.x + at(0), g.y + at(1));
                }
            }
            add(g.x + to[0], g.y + to[1]);
            from = to;
        }
    }
    r
}

/// `measureText`. Sem porta, aproxima: 0.55em por caractere, ascent 0.8em
/// e descent 0.2em.
pub(crate) fn measure(
    text: &str,
    font: &FontSpec,
    align: TextAlign,
    baseline: TextBaseline,
    port: Option<&dyn TextMeasurer>,
) -> TextMetrics {
    let size = font.size;
    let (width, vm, ink) = match port {
        Some(p) => {
            let width = p.advance(text, font);
            let vm = VMetrics::new(Some(p.line_metrics(font)), size);
            (width, vm, ink_box(p, text, font))
        }
        None => {
            let n = text.chars().count() as f32;
            let width = 0.55 * size * n;
            let vm = VMetrics::new(None, size);
            let ink = (n > 0.0).then_some((0.0, width, vm.ascent, vm.descent));
            (width, vm, ink)
        }
    };
    let dx = align_shift(align, width);
    let bo = vm.baseline_shift(baseline);
    let (l, r, a, d) = ink.unwrap_or((0.0, 0.0, 0.0, 0.0));
    TextMetrics {
        width,
        actual_left: -(dx + l),
        actual_right: dx + r,
        actual_ascent: a - bo,
        actual_descent: d + bo,
        font_ascent: vm.ascent - bo,
        font_descent: vm.descent + bo,
        em_ascent: vm.em_ascent - bo,
        em_descent: vm.em_descent + bo,
        alphabetic_baseline: -bo,
        hanging_baseline: vm.ascent * 0.8 - bo,
        ideographic_baseline: -vm.descent - bo,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn font_shorthand_like_chrome() {
        let (f, s) = parse_font("italic bold 16px/2 Arial, sans-serif").unwrap();
        assert_eq!(s, "italic bold 16px Arial, sans-serif");
        assert!(f.italic && f.bold && f.weight == 700 && f.size == 16.0);
        assert_eq!(f.families[0], family::id("Arial"));
        assert_eq!(f.families[1], family::SANS_SERIF);
        let (_, s) = parse_font("10px sans-serif").unwrap();
        assert_eq!(s, "10px sans-serif");
        let (f, s) = parse_font("300 12pt 'Open Sans'").unwrap();
        assert_eq!((f.weight, f.size), (300, 16.0));
        assert_eq!(s, "300 16px \"Open Sans\"");
        let (f, _) = parse_font("2em monospace").unwrap();
        assert!(f.size == 32.0 && f.families[0] == family::MONOSPACE);
        let (f, s) = parse_font("small-caps large Menlo").unwrap();
        assert!(f.mono && f.size == 18.0);
        assert_eq!(s, "small-caps 18px Menlo");
        assert!(parse_font("16px").is_none());
        assert!(parse_font("bold Arial").is_none());
        assert!(parse_font("inherit").is_none());
        assert!(parse_font("12px inherit").is_none());
        assert_eq!(parse_font("13.333333px a").unwrap().1, "13.3333px a");
    }

    #[test]
    fn numbers() {
        assert_eq!(fmt_num(16.0), "16");
        assert_eq!(fmt_num(0.5), "0.5");
        assert_eq!(fmt_num(21.333334), "21.3333");
    }
}
