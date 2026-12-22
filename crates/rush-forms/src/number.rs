//! Números de `<input type="number">` e `range`.

/// Número de ponto flutuante válido do HTML (`-1.5e3`; nada de `1.` nem
/// `+1`).
pub fn parse(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = usize::from(b.first() == Some(&b'-'));
    let run = |i: &mut usize| {
        let from = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - from
    };
    let whole = run(&mut i);
    let mut frac = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        frac = run(&mut i);
        if frac == 0 {
            return None;
        }
    }
    if whole + frac == 0 {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if run(&mut i) == 0 {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    s.parse().ok().filter(|n: &f64| n.is_finite())
}

/// Pode aparecer num campo de número enquanto se digita?
pub fn can_type(c: char) -> bool {
    c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | ',' | 'e' | 'E')
}

/// Caracteres que o maior valor possível ocupa, para o campo se ajustar a
/// `min`, `max` e `step`. `None` se algum falta: vale o tamanho comum.
pub fn columns(min: Option<&str>, max: Option<&str>, step: Option<&str>) -> Option<usize> {
    let size = |s: &str| {
        let n = parse(s)?;
        // A forma decimal mais curta, sem expoente.
        let t = format!("{}", n);
        let (a, b) = t.split_once('.').unwrap_or((&t, ""));
        Some((a.len(), b.len()))
    };
    let step = match step.map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("any") => return None,
        s => s.and_then(size).unwrap_or((1, 0)),
    };
    let (a, b) = (size(min?)?, size(max?)?);
    let whole = a.0.max(b.0).max(step.0);
    let frac = a.1.max(b.1).max(step.1);
    Some(whole + frac + usize::from(frac > 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_html_syntax() {
        for (s, n) in [
            ("5", 5.0),
            ("-1.5e3", -1500.0),
            (".5", 0.5),
            ("1E+2", 100.0),
        ] {
            assert_eq!(parse(s), Some(n), "{s}");
        }
        for s in [
            "", "-", "1.", "+1", " 1", "1,5", "e3", "1e", "0x10", "inf", "1e999",
        ] {
            assert_eq!(parse(s), None, "{s}");
        }
    }

    #[test]
    fn columns_from_the_limits() {
        assert_eq!(columns(Some("0"), Some("10"), None), Some(2));
        assert_eq!(columns(Some("0"), Some("1"), Some("0.01")), Some(4));
        assert_eq!(columns(Some("-5"), Some("5"), None), Some(2));
        assert_eq!(columns(Some("0"), None, None), None);
        assert_eq!(columns(Some("0"), Some("9"), Some("any")), None);
    }
}
