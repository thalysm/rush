//! Cores de `<input type="color">`: `#rrggbb` e as contas do seletor.

pub type Rgb = [u8; 3];

/// Cor simples do HTML: `#` e seis dígitos.
pub fn parse(s: &str) -> Option<Rgb> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6)?;
    if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let n = u32::from_str_radix(h, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

pub fn format([r, g, b]: Rgb) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// O campo sempre tem uma cor: o inválido vira preto.
pub fn sanitize(s: &str) -> String {
    format(parse(s.trim()).unwrap_or_default())
}

/// Matiz (0 a 360), saturação e brilho (0 a 1).
pub fn to_hsv(c: Rgb) -> [f32; 3] {
    let [r, g, b] = c.map(|v| f32::from(v) / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    let h = if d <= 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    [h, if max > 0.0 { d / max } else { 0.0 }, max]
}

pub fn from_hsv([h, s, v]: [f32; 3]) -> Rgb {
    let c = v * s;
    let k = (h / 60.0).rem_euclid(6.0);
    let x = c * (1.0 - (k % 2.0 - 1.0).abs());
    let (r, g, b) = match k as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r, g, b].map(|n| ((n + v - c) * 255.0).round() as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_colors() {
        assert_eq!(parse("#3366CC"), Some([0x33, 0x66, 0xcc]));
        assert_eq!(sanitize("#3366CC"), "#3366cc");
        for s in ["", "red", "#abc", "#12345g", "#+12345"] {
            assert_eq!(sanitize(s), "#000000", "{s}");
        }
    }

    #[test]
    fn hsv_round_trips() {
        for r in (0..=255u8).step_by(17) {
            for g in (0..=255u8).step_by(51) {
                for b in (0..=255u8).step_by(15) {
                    assert_eq!(from_hsv(to_hsv([r, g, b])), [r, g, b]);
                }
            }
        }
        assert_eq!(to_hsv([255, 0, 0]), [0.0, 1.0, 1.0]);
    }
}
