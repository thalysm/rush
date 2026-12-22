//! Conversões entre números e texto com a semântica de JavaScript.
//!
//! `Number → String` usa a representação mais curta que volta ao mesmo
//! `f64` (a mesma do V8): os dígitos vêm do formatador do Rust (`{:e}`, que
//! já é o mais curto) e o layout segue Number::toString do ECMAScript.

use crate::string::is_js_whitespace;

/// Dígitos decimais mais curtos e expoente `n` tal que valor = 0.d1d2... × 10^n.
fn shortest_digits(x: f64) -> (String, i32) {
    let s = format!("{:e}", x);
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    (digits.to_string(), exp + 1)
}

pub fn number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if x < 0.0 {
        return format!("-{}", number_to_string(-x));
    }
    // Caminho rápido para inteiros pequenos.
    if x.fract() == 0.0 && x < 1e15 {
        return format!("{}", x as i64);
    }
    let (d, n) = shortest_digits(x);
    let k = d.len() as i32;
    let mut out = String::new();
    if k <= n && n <= 21 {
        out.push_str(&d);
        for _ in 0..(n - k) {
            out.push('0');
        }
    } else if 0 < n && n <= 21 {
        out.push_str(&d[..n as usize]);
        out.push('.');
        out.push_str(&d[n as usize..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        for _ in 0..(-n) {
            out.push('0');
        }
        out.push_str(&d);
    } else {
        let e = n - 1;
        out.push_str(&d[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&d[1..]);
        }
        out.push('e');
        out.push(if e < 0 { '-' } else { '+' });
        out.push_str(&e.abs().to_string());
    }
    out
}

/// `Number.prototype.toString(radix)` para radix ≠ 10.
pub fn number_to_radix(x: f64, radix: u32) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if x == 0.0 {
        return "0".into();
    }
    let neg = x < 0.0;
    let x = x.abs();
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut int = x.trunc();
    let mut frac = x - int;
    let mut ip = Vec::new();
    if int == 0.0 {
        ip.push(b'0');
    }
    while int >= 1.0 {
        let d = (int % radix as f64) as usize;
        ip.push(digits[d]);
        int = (int / radix as f64).trunc();
    }
    ip.reverse();
    let mut s = String::from_utf8(ip).unwrap_or_default();
    if frac > 0.0 {
        s.push('.');
        // Precisão: o bastante para distinguir o f64 (aproximação do V8).
        let mut delta = 0.5 * (f64::from_bits(x.to_bits() + 1) - x);
        delta = delta.max(f64::MIN_POSITIVE);
        if frac >= delta {
            loop {
                frac *= radix as f64;
                delta *= radix as f64;
                let d = frac.trunc() as usize;
                s.push(digits[d] as char);
                frac -= d as f64;
                if (frac > 0.5 || (frac == 0.5 && (d & 1) == 1)) && frac + delta > 1.0 {
                    // Arredonda para cima, propagando o vai-um.
                    let mut bytes = s.into_bytes();
                    while let Some(last) = bytes.pop() {
                        if last == b'.' {
                            bytes.push(b'.');
                            break;
                        }
                        let v = (last as char).to_digit(36).unwrap_or(0) + 1;
                        if v < radix {
                            bytes.push(digits[v as usize]);
                            break;
                        }
                    }
                    s = String::from_utf8(bytes).unwrap_or_default();
                    break;
                }
                if frac < delta {
                    break;
                }
                if s.len() > 1100 {
                    break;
                }
            }
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if neg {
        format!("-{s}")
    } else {
        s
    }
}

/// `Number.prototype.toFixed(digits)`.
pub fn to_fixed(x: f64, digits: usize) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.abs() >= 1e21 || x.is_infinite() {
        return number_to_string(x);
    }
    let mut s = format!("{:.*}", digits, x);
    // O Rust arredonda pelo valor binário exato, como o ECMAScript pede,
    // mas empates exatos vão para o par; o JS escolhe o maior `n`
    // ((2.5).toFixed(0) é "3").
    let full = format!("{:.*}", digits + 1100, x.abs());
    let cut = full.find('.').map_or(full.len(), |p| p + 1 + digits);
    let tail = full.get(cut..).unwrap_or("");
    if tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0') {
        let mut head: Vec<u8> = full[..cut].trim_end_matches('.').bytes().collect();
        let mut i = head.len();
        loop {
            if i == 0 {
                head.insert(0, b'1');
                break;
            }
            i -= 1;
            match head[i] {
                b'.' => continue,
                b'9' => head[i] = b'0',
                d => {
                    head[i] = d + 1;
                    break;
                }
            }
        }
        let h = String::from_utf8(head).unwrap_or_default();
        s = if x < 0.0 { format!("-{h}") } else { h };
    }
    if s.starts_with('-') && s[1..].chars().all(|c| c == '0' || c == '.') {
        // (-0.0001).toFixed(2) é "-0.00" no JS: o sinal fica.
        return s;
    }
    s
}

/// `sig` dígitos significativos de `x` (finito, > 0) e o expoente decimal,
/// arredondando pelo valor binário exato com empates para cima (o ECMAScript
/// escolhe o maior `n`; o `{:e}` do Rust iria para o par).
pub fn sig_digits(x: f64, sig: usize) -> (String, i32) {
    // 1100 casas bastam para a expansão decimal exata de qualquer f64.
    let full = format!("{:.1100e}", x);
    let (mant, exp) = full.split_once('e').unwrap_or((&full, "0"));
    let mut e: i32 = exp.parse().unwrap_or(0);
    let all: Vec<u8> = mant.bytes().filter(u8::is_ascii_digit).collect();
    let mut d: Vec<u8> = all[..sig.min(all.len())].to_vec();
    while d.len() < sig {
        d.push(b'0');
    }
    if all.get(sig).is_some_and(|&c| c >= b'5') {
        let mut i = d.len();
        loop {
            if i == 0 {
                d.insert(0, b'1');
                d.pop();
                e += 1;
                break;
            }
            i -= 1;
            if d[i] == b'9' {
                d[i] = b'0';
            } else {
                d[i] += 1;
                break;
            }
        }
    }
    (String::from_utf8(d).unwrap_or_default(), e)
}

/// `Number.prototype.toExponential(f)`; `f = None` usa o mínimo de dígitos.
pub fn to_exponential(x: f64, f: Option<usize>) -> String {
    if !x.is_finite() {
        return number_to_string(x);
    }
    let neg = x < 0.0;
    let x = x.abs();
    let (digits, e) = if x == 0.0 {
        ("0".repeat(f.unwrap_or(0) + 1), 0)
    } else {
        match f {
            Some(f) => sig_digits(x, f + 1),
            None => {
                let (d, k) = shortest_digits(x);
                (d, k - 1)
            }
        }
    };
    let mut m = digits[..1].to_string();
    if digits.len() > 1 {
        m.push('.');
        m.push_str(&digits[1..]);
    }
    let sign = if neg { "-" } else { "" };
    format!("{sign}{m}e{}{}", if e < 0 { '-' } else { '+' }, e.abs())
}

/// `Number.prototype.toPrecision(p)`.
pub fn to_precision(x: f64, p: usize) -> String {
    if !x.is_finite() {
        return number_to_string(x);
    }
    if x == 0.0 {
        let mut s = String::from("0");
        if p > 1 {
            s.push('.');
            s.push_str(&"0".repeat(p - 1));
        }
        return s;
    }
    let neg = x < 0.0;
    let x = x.abs();
    let (digits, e) = sig_digits(x, p);
    let out = if e < -6 || e >= p as i32 {
        let mut m = digits[..1].to_string();
        if p > 1 {
            m.push('.');
            m.push_str(&digits[1..]);
        }
        format!("{m}e{}{}", if e < 0 { '-' } else { '+' }, e.abs())
    } else if e >= 0 {
        let ip = &digits[..(e as usize + 1)];
        let fp = &digits[(e as usize + 1)..];
        if fp.is_empty() {
            ip.to_string()
        } else {
            format!("{ip}.{fp}")
        }
    } else {
        format!("0.{}{}", "0".repeat((-e - 1) as usize), digits)
    };
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

fn trim_ws(s: &[u16]) -> &[u16] {
    let start = s
        .iter()
        .position(|&c| !is_js_whitespace(c))
        .unwrap_or(s.len());
    let end = s
        .iter()
        .rposition(|&c| !is_js_whitespace(c))
        .map_or(start, |e| e + 1);
    &s[start..end]
}

fn ascii(s: &[u16]) -> Option<String> {
    if s.iter().all(|&c| c < 0x80) {
        Some(s.iter().map(|&c| c as u8 as char).collect())
    } else {
        None
    }
}

/// StringToNumber (ToNumber de uma string).
pub fn string_to_number(s: &[u16]) -> f64 {
    let t = trim_ws(s);
    if t.is_empty() {
        return 0.0;
    }
    let Some(a) = ascii(t) else {
        return f64::NAN;
    };
    let b = a.as_bytes();
    if b.len() > 2 && b[0] == b'0' {
        let radix = match b[1] {
            b'x' | b'X' => 16,
            b'o' | b'O' => 8,
            b'b' | b'B' => 2,
            _ => 0,
        };
        if radix != 0 {
            let mut v = 0.0f64;
            for &c in &b[2..] {
                match (c as char).to_digit(radix) {
                    Some(d) => v = v * radix as f64 + d as f64,
                    None => return f64::NAN,
                }
            }
            return v;
        }
    }
    match a.as_str() {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Só a gramática decimal do JS (o parse do Rust aceita "inf", "nan"...).
    let ok = {
        let mut i = 0;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let ds = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let mut nd = i - ds;
        if i < b.len() && b[i] == b'.' {
            i += 1;
            let fs = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            nd += i - fs;
        }
        if nd > 0 && i < b.len() && (b[i] == b'e' || b[i] == b'E') {
            i += 1;
            if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
                i += 1;
            }
            let es = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i == es {
                return f64::NAN;
            }
        }
        nd > 0 && i == b.len()
    };
    if !ok {
        return f64::NAN;
    }
    a.parse::<f64>().unwrap_or(f64::NAN)
}

/// `parseFloat`.
pub fn parse_float(s: &[u16]) -> f64 {
    let t = trim_ws(s);
    let a: String = t
        .iter()
        .take_while(|&&c| c < 0x80)
        .map(|&c| c as u8 as char)
        .collect();
    let b = a.as_bytes();
    let mut i = 0;
    if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    if a[i..].starts_with("Infinity") {
        return if b.first() == Some(&b'-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let ds = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut nd = i - ds;
    if i < b.len() && b[i] == b'.' {
        let save = i;
        i += 1;
        let fs = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        nd += i - fs;
        if i == fs && nd == 0 {
            i = save;
        }
    }
    if nd == 0 {
        return f64::NAN;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let save = i;
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let es = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == es {
            i = save;
        }
    }
    a[..i].parse::<f64>().unwrap_or(f64::NAN)
}

/// `parseInt(string, radix)`.
pub fn parse_int(s: &[u16], radix: i32) -> f64 {
    let t = trim_ws(s);
    let mut i = 0;
    let mut neg = false;
    if i < t.len() && (t[i] == b'+' as u16 || t[i] == b'-' as u16) {
        neg = t[i] == b'-' as u16;
        i += 1;
    }
    let mut r = radix;
    let mut strip = true;
    if r != 0 {
        if !(2..=36).contains(&r) {
            return f64::NAN;
        }
        if r != 16 {
            strip = false;
        }
    } else {
        r = 10;
    }
    if strip
        && i + 1 < t.len()
        && t[i] == b'0' as u16
        && (t[i + 1] == b'x' as u16 || t[i + 1] == b'X' as u16)
    {
        i += 2;
        r = 16;
    }
    let start = i;
    let mut v = 0.0f64;
    while i < t.len() {
        let c = t[i];
        let d = if c < 0x80 {
            (c as u8 as char).to_digit(r as u32)
        } else {
            None
        };
        match d {
            Some(d) => v = v * r as f64 + d as f64,
            None => break,
        }
        i += 1;
    }
    if i == start {
        return f64::NAN;
    }
    if r == 10 && i - start > 15 {
        // Precisão: reparseia em decimal para arredondar como o JS.
        let a: String = t[start..i].iter().map(|&c| c as u8 as char).collect();
        v = a.parse().unwrap_or(v);
    }
    if neg {
        -v
    } else {
        v
    }
}

/// ToInt32.
#[inline]
pub fn to_int32(x: f64) -> i32 {
    if x.is_finite() && x.abs() < 2147483648.0 {
        return x as i32;
    }
    to_uint32(x) as i32
}

/// ToUint32.
#[inline]
pub fn to_uint32(x: f64) -> u32 {
    // Abaixo de 2^63 a conversão para i64 é exata; o resto da divisão
    // (`fmod`) custa dezenas de vezes mais.
    if x.abs() < 9.2e18 {
        return x as i64 as u32;
    }
    if !x.is_finite() {
        return 0;
    }
    let t = x.trunc();
    let m = t.rem_euclid(4294967296.0);
    m as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        assert_eq!(number_to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(number_to_string(1e21), "1e+21");
        assert_eq!(number_to_string(1e20), "100000000000000000000");
        assert_eq!(number_to_string(123.456), "123.456");
        assert_eq!(number_to_string(1e-7), "1e-7");
        assert_eq!(number_to_string(0.000001), "0.000001");
        assert_eq!(number_to_string(-1.5e-10), "-1.5e-10");
        assert_eq!(number_to_string(5e-324), "5e-324");
        assert_eq!(
            number_to_string(1.7976931348623157e308),
            "1.7976931348623157e+308"
        );
        assert_eq!(number_to_string(-0.0), "0");
        assert_eq!(number_to_radix(255.0, 16), "ff");
        assert_eq!(number_to_radix(-10.0, 2), "-1010");
        assert_eq!(number_to_radix(0.5, 2), "0.1");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(1.5, 0), "2");
        assert_eq!(to_precision(123.456, 4), "123.5");
        assert_eq!(to_precision(0.00001, 1), "0.00001");
        assert_eq!(to_precision(1e21, 3), "1.00e+21");
    }

    #[test]
    fn parsing() {
        let u = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert_eq!(string_to_number(&u("  12  ")), 12.0);
        assert_eq!(string_to_number(&u("0x1F")), 31.0);
        assert!(string_to_number(&u("1e")).is_nan());
        assert!(string_to_number(&u("inf")).is_nan());
        assert_eq!(string_to_number(&u("")), 0.0);
        assert_eq!(string_to_number(&u(".5")), 0.5);
        assert_eq!(string_to_number(&u("5.")), 5.0);
        assert_eq!(parse_float(&u("1.25abc")), 1.25);
        assert_eq!(parse_float(&u("-.5e1x")), -5.0);
        assert_eq!(parse_int(&u("0x10"), 0), 16.0);
        assert_eq!(parse_int(&u("08"), 0), 8.0);
        assert_eq!(parse_int(&u("-12px"), 10), -12.0);
        assert!(parse_int(&u("z"), 10).is_nan());
    }
}
