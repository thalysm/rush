//! Chaves do IndexedDB codificadas para comparação byte a byte.
//!
//! A página codifica cada chave (número, data, texto, binário, array) numa
//! sequência de bytes cuja ordem lexicográfica é a ordem da especificação
//! (IndexedDB 3.0 § 2.8 "compare two keys"): Array > Binary > String > Date
//! > Number. Assim o motor só compara bytes. Formato:
//!
//! - número: `0x10` + 8 bytes do `f64` transformado (positivos com o bit de
//!   sinal invertido, negativos com todos os bits invertidos; `-0` vira `+0`);
//! - data: `0x20` + o mesmo para o valor de tempo;
//! - texto: `0x30` + unidades UTF-16 em big-endian, com cada `0x00`
//!   escapado como `0x00 0xFF` e terminador `0x00`;
//! - binário: `0x40` + bytes escapados do mesmo jeito + `0x00`;
//! - array: `0x50` + itens + `0x00`.
//!
//! O terminador `0x00` é menor que qualquer etiqueta e que o escape `0xFF`,
//! então um prefixo vem antes do texto mais longo.

pub const TAG_NUMBER: u8 = 0x10;
pub const TAG_DATE: u8 = 0x20;
pub const TAG_STRING: u8 = 0x30;
pub const TAG_BINARY: u8 = 0x40;
pub const TAG_ARRAY: u8 = 0x50;

/// Chave numérica (o gerador de chaves só produz números).
pub fn encode_number(n: f64) -> Vec<u8> {
    let n = if n == 0.0 { 0.0 } else { n };
    let bits = n.to_bits();
    let t = if bits >> 63 == 1 {
        !bits
    } else {
        bits | (1 << 63)
    };
    let mut out = Vec::with_capacity(9);
    out.push(TAG_NUMBER);
    out.extend_from_slice(&t.to_be_bytes());
    out
}

/// O número de uma chave numérica (`None` para outros tipos).
pub fn decode_number(k: &[u8]) -> Option<f64> {
    if k.len() != 9 || k[0] != TAG_NUMBER {
        return None;
    }
    let mut b = [0u8; 8];
    b.copy_from_slice(&k[1..]);
    let t = u64::from_be_bytes(b);
    let bits = if t >> 63 == 1 { t & !(1 << 63) } else { !t };
    Some(f64::from_bits(bits))
}

/// Confere a forma de uma chave vinda da página (etiquetas, escapes e
/// terminadores corretos, nada sobrando). Chaves malformadas são recusadas
/// antes de entrar no banco.
pub fn valid(k: &[u8]) -> bool {
    fn one(k: &[u8], mut i: usize, depth: usize) -> Option<usize> {
        if depth > 64 {
            return None;
        }
        match *k.get(i)? {
            TAG_NUMBER | TAG_DATE => {
                if i + 9 > k.len() {
                    return None;
                }
                let mut b = [0u8; 8];
                b.copy_from_slice(&k[i + 1..i + 9]);
                let t = u64::from_be_bytes(b);
                let bits = if t >> 63 == 1 { t & !(1 << 63) } else { !t };
                if f64::from_bits(bits).is_nan() {
                    return None;
                }
                Some(i + 9)
            }
            tag @ (TAG_STRING | TAG_BINARY) => {
                i += 1;
                let mut n = 0usize;
                loop {
                    let b = *k.get(i)?;
                    if b == 0 {
                        if k.get(i + 1) == Some(&0xFF) {
                            i += 2;
                            n += 1;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                    n += 1;
                }
                // Texto: unidades UTF-16 inteiras (2 bytes cada).
                if tag == TAG_STRING && n % 2 != 0 {
                    return None;
                }
                Some(i + 1)
            }
            TAG_ARRAY => {
                i += 1;
                loop {
                    if *k.get(i)? == 0 {
                        return Some(i + 1);
                    }
                    i = one(k, i, depth + 1)?;
                }
            }
            _ => None,
        }
    }
    one(k, 0, 0) == Some(k.len())
}

/// Intervalo de chaves (`IDBKeyRange`); `None` nos limites é aberto ao infinito.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyRange {
    pub lower: Option<Vec<u8>>,
    pub upper: Option<Vec<u8>>,
    pub lower_open: bool,
    pub upper_open: bool,
}

impl KeyRange {
    pub fn all() -> KeyRange {
        KeyRange::default()
    }

    pub fn only(k: Vec<u8>) -> KeyRange {
        KeyRange {
            lower: Some(k.clone()),
            upper: Some(k),
            lower_open: false,
            upper_open: false,
        }
    }

    pub fn contains(&self, k: &[u8]) -> bool {
        if let Some(l) = &self.lower {
            if k < l.as_slice() || (self.lower_open && k == l.as_slice()) {
                return false;
            }
        }
        if let Some(u) = &self.upper {
            if k > u.as_slice() || (self.upper_open && k == u.as_slice()) {
                return false;
            }
        }
        true
    }

    /// Limites para `BTreeMap::range`.
    pub fn bounds(&self) -> (std::ops::Bound<Vec<u8>>, std::ops::Bound<Vec<u8>>) {
        use std::ops::Bound::*;
        let lo = match &self.lower {
            None => Unbounded,
            Some(l) if self.lower_open => Excluded(l.clone()),
            Some(l) => Included(l.clone()),
        };
        let hi = match &self.upper {
            None => Unbounded,
            Some(u) if self.upper_open => Excluded(u.clone()),
            Some(u) => Included(u.clone()),
        };
        (lo, hi)
    }

    /// Faixa vazia (inferior acima do superior): nada casa.
    pub fn is_empty(&self) -> bool {
        match (&self.lower, &self.upper) {
            (Some(l), Some(u)) => l > u || (l == u && (self.lower_open || self.upper_open)),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Vec<u8> {
        let mut v = vec![TAG_STRING];
        for u in text.encode_utf16() {
            for b in u.to_be_bytes() {
                v.push(b);
                if b == 0 {
                    v.push(0xFF);
                }
            }
        }
        v.push(0);
        v
    }

    fn arr(items: &[Vec<u8>]) -> Vec<u8> {
        let mut v = vec![TAG_ARRAY];
        for i in items {
            v.extend_from_slice(i);
        }
        v.push(0);
        v
    }

    #[test]
    fn numbers_sort_and_roundtrip() {
        let ns = [
            f64::NEG_INFINITY,
            -1e300,
            -2.5,
            -1.0,
            -0.0,
            0.0,
            1e-300,
            1.0,
            2.0,
            1e300,
            f64::INFINITY,
        ];
        let enc: Vec<Vec<u8>> = ns.iter().map(|&n| encode_number(n)).collect();
        for w in enc.windows(2) {
            assert!(w[0] <= w[1]);
        }
        assert_eq!(encode_number(-0.0), encode_number(0.0));
        for &n in &ns {
            assert_eq!(
                decode_number(&encode_number(n)),
                Some(if n == 0.0 { 0.0 } else { n })
            );
            assert!(valid(&encode_number(n)));
        }
    }

    #[test]
    fn type_and_prefix_order() {
        let n = encode_number(1e9);
        let mut d = encode_number(0.0);
        d[0] = TAG_DATE;
        let a = s("a");
        let ab = s("ab");
        let b = s("b");
        let nul = s("\u{0}");
        let empty = s("");
        assert!(n < d && d < empty && empty < a && a < ab && ab < b);
        assert!(empty < nul && nul < a);
        let a1 = arr(std::slice::from_ref(&a));
        let a12 = arr(&[a.clone(), b.clone()]);
        let a0 = arr(&[]);
        assert!(b < a0 && a0 < a1 && a1 < a12);
        for k in [&n, &d, &a, &ab, &nul, &empty, &a1, &a12, &a0] {
            assert!(valid(k), "{k:?}");
        }
        assert!(!valid(&[TAG_STRING, 0x41]));
        assert!(!valid(&[0x99]));
        assert!(!valid(&[TAG_ARRAY]));
    }

    #[test]
    fn ranges() {
        let r = KeyRange {
            lower: Some(encode_number(1.0)),
            upper: Some(encode_number(3.0)),
            lower_open: true,
            upper_open: false,
        };
        assert!(!r.contains(&encode_number(1.0)));
        assert!(r.contains(&encode_number(2.0)));
        assert!(r.contains(&encode_number(3.0)));
        assert!(!r.contains(&encode_number(3.5)));
        assert!(KeyRange::only(encode_number(1.0)).contains(&encode_number(1.0)));
    }
}

/// Texto legível de uma chave codificada (ferramentas de desenvolvedor):
/// `42`, `"texto"`, `Date(…)`, `[1, "a"]`, `<binário: n bytes>`.
pub fn describe(k: &[u8]) -> String {
    fn num_at(k: &[u8], i: usize) -> Option<f64> {
        let mut b = [0u8; 8];
        b.copy_from_slice(k.get(i..i + 8)?);
        let t = u64::from_be_bytes(b);
        let bits = if t >> 63 == 1 { t & !(1 << 63) } else { !t };
        Some(f64::from_bits(bits))
    }
    /// Bytes escapados até o terminador; devolve-os e a posição seguinte.
    fn escaped(k: &[u8], mut i: usize) -> (Vec<u8>, usize) {
        let mut out = Vec::new();
        while i < k.len() {
            if k[i] == 0 {
                if k.get(i + 1) == Some(&0xFF) {
                    out.push(0);
                    i += 2;
                    continue;
                }
                return (out, i + 1);
            }
            out.push(k[i]);
            i += 1;
        }
        (out, i)
    }
    fn one(k: &[u8], i: usize, depth: usize, out: &mut String) -> usize {
        if depth > 16 {
            out.push('…');
            return k.len();
        }
        match k.get(i) {
            Some(&TAG_NUMBER) => {
                let n = num_at(k, i + 1).unwrap_or(f64::NAN);
                out.push_str(&format!("{n}"));
                i + 9
            }
            Some(&TAG_DATE) => {
                let n = num_at(k, i + 1).unwrap_or(f64::NAN);
                out.push_str(&format!("Date({n})"));
                i + 9
            }
            Some(&TAG_STRING) => {
                let (b, next) = escaped(k, i + 1);
                let units: Vec<u16> = b
                    .chunks(2)
                    .map(|c| (c[0] as u16) << 8 | *c.get(1).unwrap_or(&0) as u16)
                    .collect();
                out.push('"');
                out.push_str(&String::from_utf16_lossy(&units));
                out.push('"');
                next
            }
            Some(&TAG_BINARY) => {
                let (b, next) = escaped(k, i + 1);
                out.push_str(&format!("<binário: {} bytes>", b.len()));
                next
            }
            Some(&TAG_ARRAY) => {
                out.push('[');
                let mut j = i + 1;
                let mut first = true;
                while j < k.len() && k[j] != 0 {
                    if !first {
                        out.push_str(", ");
                    }
                    first = false;
                    j = one(k, j, depth + 1, out);
                }
                out.push(']');
                j + 1
            }
            _ => {
                out.push('?');
                k.len()
            }
        }
    }
    let mut out = String::new();
    one(k, 0, 0, &mut out);
    out
}

#[cfg(test)]
mod describe_tests {
    use super::*;

    #[test]
    fn keys_are_readable() {
        assert_eq!(describe(&encode_number(42.0)), "42");
        let mut s = vec![TAG_STRING, 0, 0xFF, b'o', 0, 0xFF, b'i', 0];
        assert_eq!(describe(&s), "\"oi\"");
        s.insert(0, TAG_ARRAY);
        s.extend(encode_number(1.5));
        s.push(0);
        assert_eq!(describe(&s), "[\"oi\", 1.5]");
    }
}
