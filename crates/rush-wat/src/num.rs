//! Literais numéricos do formato de texto.
//!
//! Inteiros em decimal ou hexadecimal com `_` entre dígitos; floats em
//! decimal (delegado ao `str::parse` da biblioteca padrão, que arredonda
//! corretamente para f32 e f64) e em hexadecimal (arredondamento próprio,
//! ao mais próximo com empate para o par, inclusive subnormais), além de
//! `inf`, `nan` e `nan:0x...`.

/// Tira os `_` de uma sequência de dígitos, conferindo a gramática
/// `d ('_'? d)*`. Devolve `None` se vazia ou malformada.
fn digits(s: &str, hex: bool) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut prev_digit = false;
    for c in s.chars() {
        if c == '_' {
            if !prev_digit {
                return None;
            }
            prev_digit = false;
        } else if (hex && c.is_ascii_hexdigit()) || (!hex && c.is_ascii_digit()) {
            out.push(c);
            prev_digit = true;
        } else {
            return None;
        }
    }
    if out.is_empty() || !prev_digit {
        return None;
    }
    Some(out)
}

/// `hexnum` (usado em `\u{...}` e `nan:0x...`), saturando em `u64::MAX`.
pub(crate) fn parse_hexnum(s: &str) -> Option<u64> {
    let d = digits(s, true)?;
    let mut v: u64 = 0;
    for c in d.chars() {
        v = v.checked_mul(16)?.checked_add(c.to_digit(16)? as u64)?;
    }
    Some(v)
}

/// Número natural sem sinal (decimal ou `0x`), até `u64`.
pub(crate) fn parse_u64(s: &str) -> Option<u64> {
    let (hex, body) = match s.strip_prefix("0x") {
        Some(b) => (true, b),
        None => (false, s),
    };
    let d = digits(body, hex)?;
    let radix = if hex { 16 } else { 10 };
    let mut v: u64 = 0;
    for c in d.chars() {
        v = v
            .checked_mul(radix)?
            .checked_add(c.to_digit(radix as u32)? as u64)?;
    }
    Some(v)
}

/// Número natural sem sinal que cabe em `u32`.
pub(crate) fn parse_u32(s: &str) -> Option<u32> {
    parse_u64(s).and_then(|v| u32::try_from(v).ok())
}

/// Resultado de um inteiro com sinal opcional.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum IntErr {
    /// Não tem forma de número.
    NotNumber,
    /// Número fora do intervalo do tipo.
    OutOfRange,
}

/// Inteiro de `bits` bits (`iN` = `uN` | `sN`), devolvido como padrão de
/// bits em complemento de dois.
pub(crate) fn parse_int(s: &str, bits: u32) -> Result<u64, IntErr> {
    let (neg, body) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    if !body.starts_with(|c: char| c.is_ascii_digit()) {
        return Err(IntErr::NotNumber);
    }
    let (hex, b) = match body.strip_prefix("0x") {
        Some(b) => (true, b),
        None => (false, body),
    };
    let d = digits(b, hex).ok_or(IntErr::NotNumber)?;
    let radix: u128 = if hex { 16 } else { 10 };
    let mut v: u128 = 0;
    for c in d.chars() {
        v = v * radix + c.to_digit(radix as u32).unwrap_or(0) as u128;
        if v > u64::MAX as u128 {
            return Err(IntErr::OutOfRange);
        }
    }
    let max_u: u128 = (1u128 << bits) - 1;
    let mask = max_u as u64;
    if neg {
        if v > 1u128 << (bits - 1) {
            return Err(IntErr::OutOfRange);
        }
        Ok((v as u64).wrapping_neg() & mask)
    } else {
        if v > max_u {
            return Err(IntErr::OutOfRange);
        }
        Ok(v as u64)
    }
}

/// Formato de um tipo de ponto flutuante IEEE 754.
#[derive(Clone, Copy)]
struct Fmt {
    mant: u32,
    exp: u32,
}

const F32: Fmt = Fmt { mant: 23, exp: 8 };
const F64: Fmt = Fmt { mant: 52, exp: 11 };

/// Literal `f32` → bits. `None` se malformado ou fora do intervalo.
pub(crate) fn parse_f32(s: &str) -> Option<u32> {
    parse_float(s, F32).map(|b| b as u32)
}

/// Literal `f64` → bits. `None` se malformado ou fora do intervalo.
pub(crate) fn parse_f64(s: &str) -> Option<u64> {
    parse_float(s, F64)
}

fn parse_float(s: &str, f: Fmt) -> Option<u64> {
    let (neg, body) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let sign = if neg { 1u64 << (f.mant + f.exp) } else { 0 };
    let exp_all = ((1u64 << f.exp) - 1) << f.mant;
    let bits = if body == "inf" {
        exp_all
    } else if body == "nan" {
        exp_all | (1u64 << (f.mant - 1))
    } else if let Some(p) = body.strip_prefix("nan:0x") {
        let payload = parse_hexnum(p)?;
        if payload == 0 || payload >= 1u64 << f.mant {
            return None;
        }
        exp_all | payload
    } else if let Some(h) = body.strip_prefix("0x") {
        hex_float(h, f)?
    } else {
        dec_float(body, f)?
    };
    Some(sign | bits)
}

/// Float decimal sem sinal: `num ('.' num?)? ([eE] [+-]? num)?`.
fn dec_float(s: &str, f: Fmt) -> Option<u64> {
    let (mant, exp) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let (int, frac) = match mant.find('.') {
        Some(i) => (&mant[..i], Some(&mant[i + 1..])),
        None => (mant, None),
    };
    let int = digits(int, false)?;
    let frac = match frac {
        Some("") | None => String::from("0"),
        Some(fr) => digits(fr, false)?,
    };
    let exp = match exp {
        None => String::from("0"),
        Some(e) => {
            let (sg, body) = match e.as_bytes().first() {
                Some(b'-') => ("-", &e[1..]),
                Some(b'+') => ("", &e[1..]),
                _ => ("", e),
            };
            // Expoentes gigantes: satura (o resultado já é 0 ou infinito).
            let d = digits(body, false)?;
            let d = d.trim_start_matches('0');
            let d = if d.len() > 12 {
                "999999999999"
            } else if d.is_empty() {
                "0"
            } else {
                d
            };
            format!("{sg}{d}")
        }
    };
    let text = format!("{int}.{frac}e{exp}");
    if f.mant == 23 {
        let v: f32 = text.parse().ok()?;
        if v.is_infinite() {
            return None;
        }
        Some(v.to_bits() as u64)
    } else {
        let v: f64 = text.parse().ok()?;
        if v.is_infinite() {
            return None;
        }
        Some(v.to_bits())
    }
}

/// Float hexadecimal sem o `0x`: `hexnum ('.' hexnum?)? ([pP] [+-]? num)?`.
fn hex_float(s: &str, f: Fmt) -> Option<u64> {
    let (mant, exp) = match s.find(['p', 'P']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let (int, frac) = match mant.find('.') {
        Some(i) => (&mant[..i], Some(&mant[i + 1..])),
        None => (mant, None),
    };
    let int = digits(int, true)?;
    let frac = match frac {
        Some("") | None => String::new(),
        Some(fr) => digits(fr, true)?,
    };
    let mut e2: i64 = match exp {
        None => 0,
        Some(e) => {
            let (neg, body) = match e.as_bytes().first() {
                Some(b'-') => (true, &e[1..]),
                Some(b'+') => (false, &e[1..]),
                _ => (false, e),
            };
            let d = digits(body, false)?;
            let mut v: i64 = 0;
            for c in d.chars() {
                v = (v * 10 + c.to_digit(10).unwrap_or(0) as i64).min(1 << 40);
            }
            if neg {
                -v
            } else {
                v
            }
        }
    };
    // Acumula até 60 bits significativos; o resto vira o bit "sticky".
    let mut m: u64 = 0;
    let mut sticky = false;
    for c in int.chars() {
        let d = c.to_digit(16).unwrap_or(0) as u64;
        if m >> 60 == 0 {
            m = m * 16 + d;
        } else {
            e2 += 4;
            sticky |= d != 0;
        }
    }
    for c in frac.chars() {
        let d = c.to_digit(16).unwrap_or(0) as u64;
        if m >> 60 == 0 {
            m = m * 16 + d;
            e2 -= 4;
        } else {
            sticky |= d != 0;
        }
    }
    round_bits(m, e2, sticky, f)
}

/// Arredonda `m * 2^e2` (mais um resto não nulo se `sticky`) para o
/// formato `f`, ao mais próximo com empate para o par. `None` se estoura.
fn round_bits(m: u64, e2: i64, sticky: bool, f: Fmt) -> Option<u64> {
    if m == 0 {
        return Some(0);
    }
    let lz = m.leading_zeros() as i64;
    // Mantissa normalizada com o bit mais alto na posição 127.
    let big: u128 = ((m as u128) << lz) << 64;
    let e_lead = e2 - lz + 63; // expoente do bit mais alto
    let bias = (1i64 << (f.exp - 1)) - 1;
    let emin = 1 - bias;
    let emax = bias;
    let mant = f.mant as i64;
    let p = if e_lead >= emin {
        mant + 1
    } else {
        mant + 1 - (emin - e_lead)
    };
    let shift = 128 - p; // bits descartados
    let (mut keep, up) = if shift > 128 {
        (0u128, false)
    } else if shift == 128 {
        let half = 1u128 << 127;
        (0, big > half || (big == half && sticky))
    } else {
        let keep = big >> shift;
        let rem = big & ((1u128 << shift) - 1);
        let half = 1u128 << (shift - 1);
        (
            keep,
            rem > half || (rem == half && (sticky || keep & 1 == 1)),
        )
    };
    if up {
        keep += 1;
    }
    if e_lead >= emin {
        let mut e = e_lead;
        if keep == 1u128 << (mant + 1) {
            keep >>= 1;
            e += 1;
        }
        if e > emax {
            return None;
        }
        let frac = (keep as u64) & ((1u64 << mant) - 1);
        Some((((e + bias) as u64) << mant) | frac)
    } else {
        // Subnormal (ou arredondou para o menor normal: o padrão de bits
        // `1 << mant` já é o expoente 1 com mantissa zero).
        Some(keep as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inteiros() {
        assert_eq!(parse_int("0", 32), Ok(0));
        assert_eq!(parse_int("-1", 32), Ok(0xffff_ffff));
        assert_eq!(parse_int("0xffff_ffff", 32), Ok(0xffff_ffff));
        assert_eq!(parse_int("-0x8000_0000", 32), Ok(0x8000_0000));
        assert_eq!(parse_int("-0x8000_0001", 32), Err(IntErr::OutOfRange));
        assert_eq!(parse_int("0x1_0000_0000", 32), Err(IntErr::OutOfRange));
        assert_eq!(parse_int("1__0", 32), Err(IntErr::NotNumber));
        assert_eq!(parse_int("_1", 32), Err(IntErr::NotNumber));
        assert_eq!(parse_int("1_", 32), Err(IntErr::NotNumber));
        assert_eq!(parse_int("0x", 32), Err(IntErr::NotNumber));
        assert_eq!(parse_int("-9223372036854775808", 64), Ok(1 << 63));
        assert_eq!(parse_int("18446744073709551615", 64), Ok(u64::MAX));
        assert_eq!(
            parse_int("18446744073709551616", 64),
            Err(IntErr::OutOfRange)
        );
    }

    #[test]
    fn floats_hex() {
        assert_eq!(parse_f32("0x1p0"), Some(0x3f80_0000));
        assert_eq!(parse_f32("-0x1.fffffep127"), Some(0xff7f_ffff));
        assert_eq!(parse_f32("0x1p-149"), Some(1));
        assert_eq!(parse_f32("0x1p-150"), Some(0)); // empate → par (zero)
        assert_eq!(parse_f32("0x1.000001p-150"), Some(1));
        assert_eq!(parse_f32("0x1p128"), None);
        assert_eq!(parse_f32("0x1.fffffefffffffffp127"), Some(0x7f7f_ffff));
        assert_eq!(parse_f32("0x1.ffffffp127"), None);
        // 1 + 2^-24 → empate, fica em 1; 1 + 3*2^-24 → sobe.
        assert_eq!(parse_f32("0x1.000001p0"), Some(0x3f80_0000));
        assert_eq!(parse_f32("0x1.000003p0"), Some(0x3f80_0002));
        assert_eq!(
            parse_f32("0x1.00000100000000000000000000000000000000000001p0"),
            Some(0x3f80_0001)
        );
        assert_eq!(parse_f64("0x1p-1074"), Some(1));
        assert_eq!(
            parse_f64("0x1.fffffffffffffp1023"),
            Some(0x7fef_ffff_ffff_ffff)
        );
        assert_eq!(parse_f64("0x0.0000000000001p-1022"), Some(1));
        assert_eq!(
            parse_f64("0x1.ffff_ffff_ffff_f8p-1023"),
            Some(0x0010_0000_0000_0000)
        );
        assert_eq!(parse_f32("0x.1"), None);
        assert_eq!(parse_f32("0x1."), Some(0x3f80_0000));
    }

    #[test]
    fn floats_decimais_e_especiais() {
        assert_eq!(parse_f32("1.5"), Some(1.5f32.to_bits()));
        assert_eq!(parse_f32("1e39"), None);
        assert_eq!(parse_f32("1."), Some(1f32.to_bits()));
        assert_eq!(parse_f32(".5"), None);
        assert_eq!(parse_f32("1_000.000_1"), Some(1000.0001f32.to_bits()));
        assert_eq!(parse_f32("-inf"), Some(0xff80_0000));
        assert_eq!(parse_f32("nan"), Some(0x7fc0_0000));
        assert_eq!(parse_f32("-nan:0x1"), Some(0xff80_0001));
        assert_eq!(parse_f32("nan:0x800000"), None);
        assert_eq!(parse_f32("nan:0x0"), None);
        assert_eq!(
            parse_f64("nan:0xf_ffff_ffff_ffff"),
            Some(0x7fff_ffff_ffff_ffff)
        );
        assert_eq!(parse_f64("1e-400"), Some(0));
        assert_eq!(parse_f32("1e+999999999999999999999"), None);
        assert_eq!(parse_f32("1e-999999999999999999999"), Some(0));
    }
}
