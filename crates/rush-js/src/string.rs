//! Strings de JavaScript: Latin-1 (1 byte por unidade) quando todo o texto
//! cabe, UTF-16 caso contrário. Metade da memória para o texto ASCII comum.

use std::hash::Hasher;

use crate::lexer::FastHasher;

/// Unidades de 16 bits num texto, no máximo (perto do limite do V8).
pub(crate) const MAX_LEN: usize = (1 << 29) - 24;

#[derive(Clone, Debug)]
pub enum JsString {
    Latin1(Box<[u8]>),
    Utf16(Box<[u16]>),
}

impl JsString {
    pub fn from_str(s: &str) -> JsString {
        if s.is_ascii() {
            return JsString::Latin1(s.as_bytes().into());
        }
        if s.chars().all(|c| (c as u32) < 0x100) {
            return JsString::Latin1(s.chars().map(|c| c as u8).collect());
        }
        JsString::Utf16(s.encode_utf16().collect())
    }

    /// Estreita para Latin-1 quando possível.
    pub fn from_units(v: Vec<u16>) -> JsString {
        if v.iter().all(|&u| u < 0x100) {
            JsString::Latin1(v.into_iter().map(|u| u as u8).collect())
        } else {
            JsString::Utf16(v.into_boxed_slice())
        }
    }

    pub fn from_latin1(v: Vec<u8>) -> JsString {
        JsString::Latin1(v.into_boxed_slice())
    }

    #[inline]
    pub fn len(&self) -> usize {
        match self {
            JsString::Latin1(b) => b.len(),
            JsString::Utf16(u) => u.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn at(&self, i: usize) -> u16 {
        match self {
            JsString::Latin1(b) => b[i] as u16,
            JsString::Utf16(u) => u[i],
        }
    }

    pub fn units(&self) -> Units<'_> {
        Units { s: self, i: 0 }
    }

    pub fn to_units(&self) -> Vec<u16> {
        match self {
            JsString::Latin1(b) => b.iter().map(|&c| c as u16).collect(),
            JsString::Utf16(u) => u.to_vec(),
        }
    }

    /// Conversão para `String` (surrogates soltos viram U+FFFD).
    pub fn to_rust(&self) -> String {
        match self {
            JsString::Latin1(b) => {
                if b.is_ascii() {
                    // ASCII é UTF-8 válido.
                    String::from_utf8(b.to_vec()).unwrap_or_default()
                } else {
                    b.iter().map(|&c| c as char).collect()
                }
            }
            JsString::Utf16(u) => String::from_utf16_lossy(u),
        }
    }

    /// Texto ASCII sem cópia, para caminhos rápidos.
    pub fn as_ascii(&self) -> Option<&str> {
        match self {
            JsString::Latin1(b) if b.is_ascii() => std::str::from_utf8(b).ok(),
            _ => None,
        }
    }

    pub fn content_eq(&self, other: &JsString) -> bool {
        match (self, other) {
            (JsString::Latin1(a), JsString::Latin1(b)) => a == b,
            (JsString::Utf16(a), JsString::Utf16(b)) => a == b,
            _ => self.len() == other.len() && self.units().eq(other.units()),
        }
    }

    pub fn eq_str(&self, s: &str) -> bool {
        match self {
            JsString::Latin1(b) if s.is_ascii() => &**b == s.as_bytes(),
            _ => self.units().eq(s.encode_utf16()),
        }
    }

    /// Hash do conteúdo (igual para Latin-1 e UTF-16 com o mesmo texto).
    pub fn content_hash(&self) -> u64 {
        hash_units(self.units())
    }

    pub fn compare(&self, other: &JsString) -> std::cmp::Ordering {
        match (self, other) {
            (JsString::Latin1(a), JsString::Latin1(b)) => a.cmp(b),
            _ => self.units().cmp(other.units()),
        }
    }

    pub fn concat(&self, other: &JsString) -> JsString {
        match (self, other) {
            (JsString::Latin1(a), JsString::Latin1(b)) => {
                let mut v = Vec::with_capacity(a.len() + b.len());
                v.extend_from_slice(a);
                v.extend_from_slice(b);
                JsString::Latin1(v.into_boxed_slice())
            }
            _ => {
                let mut v = Vec::with_capacity(self.len() + other.len());
                v.extend(self.units());
                v.extend(other.units());
                JsString::Utf16(v.into_boxed_slice())
            }
        }
    }

    pub fn slice(&self, start: usize, end: usize) -> JsString {
        let end = end.max(start);
        match self {
            JsString::Latin1(b) => JsString::Latin1(b[start..end].into()),
            JsString::Utf16(u) => JsString::from_units(u[start..end].to_vec()),
        }
    }

    pub fn index_of(&self, needle: &JsString, from: usize) -> Option<usize> {
        let n = needle.len();
        let h = self.len();
        if n == 0 {
            return if from <= h { Some(from) } else { None };
        }
        if n > h {
            return None;
        }
        // Procura a primeira unidade e só então compara o resto.
        fn seek<T: Copy + PartialEq>(
            hay: &[T],
            from: usize,
            last: usize,
            first: T,
            rest: impl Fn(usize) -> bool,
        ) -> Option<usize> {
            let mut i = from;
            while i <= last {
                i += hay[i..=last].iter().position(|&x| x == first)?;
                if rest(i + 1) {
                    return Some(i);
                }
                i += 1;
            }
            None
        }
        let last = h - n;
        match (self, needle) {
            (JsString::Latin1(a), JsString::Latin1(b)) => {
                seek(a, from, last, b[0], |i| a[i..i + n - 1] == b[1..])
            }
            (JsString::Utf16(a), JsString::Utf16(b)) => {
                seek(a, from, last, b[0], |i| a[i..i + n - 1] == b[1..])
            }
            (JsString::Utf16(a), JsString::Latin1(b)) => seek(a, from, last, b[0] as u16, |i| {
                (1..n).all(|j| a[i + j - 1] == b[j] as u16)
            }),
            // Uma string Latin-1 não contém o que só cabe em UTF-16.
            (JsString::Latin1(_), JsString::Utf16(_)) => None,
        }
    }

    pub fn last_index_of(&self, needle: &JsString, from: usize) -> Option<usize> {
        let n = needle.len();
        let h = self.len();
        if n > h {
            return None;
        }
        let start = from.min(h - n);
        (0..=start)
            .rev()
            .find(|&i| (0..n).all(|j| self.at(i + j) == needle.at(j)))
    }

    /// Bytes ocupados pelo texto (para a contabilidade do heap).
    pub fn byte_size(&self) -> usize {
        match self {
            JsString::Latin1(b) => b.len(),
            JsString::Utf16(u) => u.len() * 2,
        }
    }
}

pub struct Units<'a> {
    s: &'a JsString,
    i: usize,
}

impl Iterator for Units<'_> {
    type Item = u16;
    #[inline]
    fn next(&mut self) -> Option<u16> {
        if self.i < self.s.len() {
            let c = self.s.at(self.i);
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.s.len() - self.i;
        (n, Some(n))
    }
}

pub fn hash_units(it: impl Iterator<Item = u16>) -> u64 {
    let mut h = FastHasher::default();
    for u in it {
        h.write_u16(u);
    }
    h.finish()
}

/// Espaço em branco segundo `String.prototype.trim` (WhiteSpace + LineTerminator).
pub fn is_js_whitespace(c: u16) -> bool {
    matches!(
        c,
        0x09 | 0x0a | 0x0b | 0x0c | 0x0d | 0x20 | 0xa0 | 0x1680 | 0x2000
            ..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff
    )
}

/// Maiúsculas/minúsculas por ponto de código (sem regras especiais de locale).
pub fn map_case(units: &[u16], upper: bool) -> Vec<u16> {
    let s = String::from_utf16_lossy(units);
    let mapped = if upper {
        s.to_uppercase()
    } else {
        s.to_lowercase()
    };
    if units.iter().any(|&u| (0xd800..0xe000).contains(&u)) {
        // Preserva surrogates soltos que a conversão teria trocado.
        let mut out = Vec::with_capacity(units.len());
        for &u in units {
            if (0xd800..0xe000).contains(&u) {
                out.push(u);
            } else if let Some(c) = char::from_u32(u as u32) {
                let m: String = if upper {
                    c.to_uppercase().collect()
                } else {
                    c.to_lowercase().collect()
                };
                out.extend(m.encode_utf16());
            }
        }
        return out;
    }
    mapped.encode_utf16().collect()
}
