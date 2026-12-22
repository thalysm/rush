//! Propriedades Unicode (`\p{...}` das expressões regulares) e normalização
//! (NFC/NFD/NFKC/NFKD), sobre tabelas compactas geradas por
//! `tools/gen_unicode_props.py` e `tools/gen_unicode.py`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[rustfmt::skip]
mod props;
#[rustfmt::skip]
mod tables;

use props::{GC_CAT, GC_START};
use tables::*;

/// Máscara de categorias para um nome (`L`, `Lu`, `Letter`...).
pub(crate) fn category_mask(name: &str) -> Option<u32> {
    let groups: &[(&str, &str, &[&str])] = &[
        ("L", "Letter", &["Lu", "Ll", "Lt", "Lm", "Lo"]),
        ("LC", "Cased_Letter", &["Lu", "Ll", "Lt"]),
        ("M", "Mark", &["Mn", "Mc", "Me"]),
        ("N", "Number", &["Nd", "Nl", "No"]),
        (
            "P",
            "Punctuation",
            &["Pc", "Pd", "Ps", "Pe", "Pi", "Pf", "Po"],
        ),
        ("S", "Symbol", &["Sm", "Sc", "Sk", "So"]),
        ("Z", "Separator", &["Zs", "Zl", "Zp"]),
        ("C", "Other", &["Cc", "Cf", "Cs", "Co", "Cn"]),
    ];
    let long: &[(&str, &str)] = &[
        ("Lu", "Uppercase_Letter"),
        ("Ll", "Lowercase_Letter"),
        ("Lt", "Titlecase_Letter"),
        ("Lm", "Modifier_Letter"),
        ("Lo", "Other_Letter"),
        ("Mn", "Nonspacing_Mark"),
        ("Mc", "Spacing_Mark"),
        ("Me", "Enclosing_Mark"),
        ("Nd", "Decimal_Number"),
        ("Nl", "Letter_Number"),
        ("No", "Other_Number"),
        ("Pc", "Connector_Punctuation"),
        ("Pd", "Dash_Punctuation"),
        ("Ps", "Open_Punctuation"),
        ("Pe", "Close_Punctuation"),
        ("Pi", "Initial_Punctuation"),
        ("Pf", "Final_Punctuation"),
        ("Po", "Other_Punctuation"),
        ("Sm", "Math_Symbol"),
        ("Sc", "Currency_Symbol"),
        ("Sk", "Modifier_Symbol"),
        ("So", "Other_Symbol"),
        ("Zs", "Space_Separator"),
        ("Zl", "Line_Separator"),
        ("Zp", "Paragraph_Separator"),
        ("Cc", "Control"),
        ("Cf", "Format"),
        ("Cs", "Surrogate"),
        ("Co", "Private_Use"),
        ("Cn", "Unassigned"),
    ];
    let bit = |c: &str| -> u32 { CATS.iter().position(|x| *x == c).map_or(0, |i| 1 << i) };
    for (s, l, members) in groups {
        if name == *s || name == *l {
            return Some(members.iter().map(|m| bit(m)).fold(0, |a, b| a | b));
        }
    }
    for (s, l) in long {
        if name == *s || name == *l {
            return Some(bit(s));
        }
    }
    // Apelidos de PropertyValueAliases.txt.
    match name {
        "digit" => Some(bit("Nd")),
        "punct" => category_mask("P"),
        "cntrl" => Some(bit("Cc")),
        "Combining_Mark" => category_mask("M"),
        _ => None,
    }
}

/// Conjunto de code points: faixas inclusivas, ordenadas e disjuntas.
pub(crate) type CpSet = Rc<[(u32, u32)]>;

/// `cp` está no conjunto?
#[inline]
pub(crate) fn in_set(cp: u32, r: &[(u32, u32)]) -> bool {
    let i = r.partition_point(|x| x.0 <= cp);
    i > 0 && cp <= r[i - 1].1
}

thread_local! {
    /// Propriedades já descompactadas, pelo deslocamento em `props::DATA`
    /// (as expressões que usam a mesma propriedade dividem o conjunto).
    static DECODED: RefCell<HashMap<u32, CpSet>> = RefCell::new(HashMap::new());
}

fn varint(d: &[u8], i: &mut usize) -> u32 {
    let (mut v, mut sh) = (0u32, 0);
    loop {
        let b = d[*i];
        *i += 1;
        v |= u32::from(b & 0x7F) << sh;
        if b < 0x80 {
            return v;
        }
        sh += 7;
    }
}

fn prop_set(table: &[props::Prop], name: &str) -> Option<CpSet> {
    let i = table.binary_search_by(|p| p.0.cmp(name)).ok()?;
    let (_, off, n) = table[i];
    Some(DECODED.with(|m| {
        m.borrow_mut()
            .entry(off)
            .or_insert_with(|| {
                let (mut i, mut prev) = (off as usize, 0);
                (0..n)
                    .map(|_| {
                        let a = prev + varint(props::DATA, &mut i);
                        prev = a + varint(props::DATA, &mut i);
                        (a, prev)
                    })
                    .collect()
            })
            .clone()
    }))
}

/// `Script=` (nome longo ou código de quatro letras).
pub(crate) fn script(name: &str) -> Option<CpSet> {
    prop_set(&props::SCRIPT, name)
}

/// `Script_Extensions=`.
pub(crate) fn script_extensions(name: &str) -> Option<CpSet> {
    prop_set(&props::SCRIPT_EXT, name)
}

/// Propriedade binária do ECMA-262 (nome longo ou abreviado).
pub(crate) fn binary(name: &str) -> Option<CpSet> {
    prop_set(&props::BINARY, name)
}

/// Code points de uma máscara de categorias gerais.
pub(crate) fn category_set(mask: u32) -> CpSet {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for (i, &a) in GC_START.iter().enumerate() {
        if mask & (1 << GC_CAT[i]) == 0 {
            continue;
        }
        let b = GC_START.get(i + 1).map_or(0x10FFFF, |&n| n - 1);
        match out.last_mut() {
            Some(l) if l.1 + 1 == a => l.1 = b,
            _ => out.push((a, b)),
        }
    }
    out.into()
}

/// Propriedades de strings (`\p{RGI_Emoji}` do modo `v`).
pub(crate) fn string_prop(name: &str) -> Option<Vec<&'static str>> {
    let mut out = Vec::new();
    for (n, off, len) in &props::STRINGS {
        if *n == name || name == "RGI_Emoji" {
            let (a, b) = (*off as usize, (*off + *len) as usize);
            let t = std::str::from_utf8(&props::DATA[a..b]).unwrap_or("");
            out.extend(t.split('\n'));
        }
    }
    (!out.is_empty()).then_some(out)
}

pub(crate) fn is_id_start(cp: u32) -> bool {
    binary("ID_Start").is_some_and(|s| in_set(cp, &s))
}

pub(crate) fn is_id_continue(cp: u32) -> bool {
    binary("ID_Continue").is_some_and(|s| in_set(cp, &s))
}

// --------------------------------------------------------- normalização

pub(crate) fn ccc(cp: u32) -> u8 {
    if cp < 0x300 {
        return 0;
    }
    let i = CCC.partition_point(|r| r.0 <= cp);
    if i == 0 {
        return 0;
    }
    let (a, b, c) = CCC[i - 1];
    if a <= cp && cp <= b {
        c
    } else {
        0
    }
}

const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

fn decompose_into(cp: u32, compat: bool, out: &mut Vec<u32>) {
    if (S_BASE..S_BASE + S_COUNT).contains(&cp) {
        let s = cp - S_BASE;
        out.push(L_BASE + s / N_COUNT);
        out.push(V_BASE + (s % N_COUNT) / T_COUNT);
        let t = s % T_COUNT;
        if t != 0 {
            out.push(T_BASE + t);
        }
        return;
    }
    if let Ok(i) = DECOMP_CP.binary_search(&cp) {
        let info = DECOMP_INFO[i];
        let is_compat = info & 1 != 0;
        if !is_compat || compat {
            let off = (info >> 8) as usize;
            let len = ((info >> 1) & 0x7F) as usize;
            for &c in &DECOMP_POOL[off..off + len] {
                decompose_into(c, compat, out);
            }
            return;
        }
    }
    out.push(cp);
}

fn compose_pair(a: u32, b: u32) -> Option<u32> {
    if (L_BASE..L_BASE + L_COUNT).contains(&a) && (V_BASE..V_BASE + V_COUNT).contains(&b) {
        return Some(S_BASE + ((a - L_BASE) * V_COUNT + (b - V_BASE)) * T_COUNT);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&a)
        && (a - S_BASE) % T_COUNT == 0
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)
    {
        return Some(a + (b - T_BASE));
    }
    COMPOSE
        .binary_search_by(|t| (t.0, t.1).cmp(&(a, b)))
        .ok()
        .map(|i| COMPOSE[i].2)
}

/// Normaliza uma sequência de pontos de código (`form`: NFC, NFD, NFKC,
/// NFKD).
pub(crate) fn normalize(cps: &[u32], compose: bool, compat: bool) -> Vec<u32> {
    let mut d = Vec::with_capacity(cps.len());
    for &c in cps {
        if c < 0xC0 {
            d.push(c);
        } else {
            decompose_into(c, compat, &mut d);
        }
    }
    // Ordenação canônica (bolha estável dentro de cada sequência de marcas).
    let n = d.len();
    let mut i = 0;
    while i < n {
        if ccc(d[i]) == 0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && ccc(d[i]) != 0 {
            i += 1;
        }
        d[start..i].sort_by_key(|&c| ccc(c));
    }
    if !compose {
        return d;
    }
    let mut out: Vec<u32> = Vec::with_capacity(d.len());
    let mut starter: Option<usize> = None;
    let mut last_ccc: i32 = -1;
    for &c in &d {
        let cc = ccc(c) as i32;
        if let Some(si) = starter {
            let blocked = last_ccc != -1 && (last_ccc >= cc || last_ccc == 0);
            if !blocked || (last_ccc == -1) {
                if let Some(comp) = compose_pair(out[si], c) {
                    out[si] = comp;
                    continue;
                }
            }
        }
        if cc == 0 {
            starter = Some(out.len());
            last_ccc = -1;
        } else {
            last_ccc = cc;
        }
        out.push(c);
    }
    out
}

/// Normaliza texto UTF-16.
pub(crate) fn normalize_utf16(units: &[u16], compose: bool, compat: bool) -> Vec<u16> {
    // Caminho rápido: ASCII não muda.
    if units.iter().all(|&u| u < 0x80) {
        return units.to_vec();
    }
    let cps: Vec<u32> = char::decode_utf16(units.iter().copied())
        .map(|r| match r {
            Ok(c) => c as u32,
            Err(e) => e.unpaired_surrogate() as u32,
        })
        .collect();
    let n = normalize(&cps, compose, compat);
    let mut out = Vec::with_capacity(n.len());
    for c in n {
        if c >= 0x10000 {
            let v = c - 0x10000;
            out.push(0xD800 + (v >> 10) as u16);
            out.push(0xDC00 + (v & 0x3FF) as u16);
        } else {
            out.push(c as u16);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str, compose: bool, compat: bool) -> String {
        let u: Vec<u16> = s.encode_utf16().collect();
        String::from_utf16_lossy(&normalize_utf16(&u, compose, compat))
    }

    #[test]
    fn normalizacao() {
        assert_eq!(n("é", false, false), "e\u{301}");
        assert_eq!(n("e\u{301}", true, false), "é");
        assert_eq!(n("ação", false, false).chars().count(), 6);
        assert_eq!(n("한", false, false).chars().count(), 3);
        assert_eq!(n("\u{1100}\u{1161}\u{11A8}", true, false), "각");
        assert_eq!(n("ﬁ", true, true), "fi");
        assert_eq!(n("a\u{323}\u{302}", true, false), "\u{1EAD}");
        assert_eq!(n("\u{1EAD}", false, false), "a\u{323}\u{302}");
    }

    #[test]
    fn propriedades() {
        let l = category_set(category_mask("L").unwrap());
        assert!(in_set('a' as u32, &l) && in_set('é' as u32, &l) && !in_set('1' as u32, &l));
        let has = |n: &str, c: u32| in_set(c, &binary(n).unwrap());
        assert!(has("Emoji", 0x1F600));
        assert!(has("Diacritic", 0x301));
        assert!(has("XID_Start", 'x' as u32) && !has("XIDS", '1' as u32));
        assert!(in_set('ж' as u32, &script("Cyrillic").unwrap()));
        assert!(in_set(0x710, &script("Syrc").unwrap()));
        assert!(in_set(0x60C, &script_extensions("Syriac").unwrap()));
        assert!(script("Klingon").is_none() && binary("emoji").is_none());
        assert!(string_prop("RGI_Emoji").unwrap().contains(&"👩‍🚀"));
    }
}
