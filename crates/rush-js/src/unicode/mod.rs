//! Propriedades Unicode (categoria geral, scripts, propriedades binárias
//! comuns) e normalização (NFC/NFD/NFKC/NFKD), sobre tabelas compactas
//! geradas por `tools/gen_unicode.py` e `tools/gen_scripts.js`. Maiúsculas/minúsculas e as
//! propriedades que a biblioteca padrão do Rust já tem (`Alphabetic`,
//! `White_Space`...) vêm dela.

mod scripts;
#[rustfmt::skip]
mod tables;

use tables::*;

/// Índice da categoria geral (posição em `CATS`).
pub(crate) fn general_category(cp: u32) -> u8 {
    let i = GC_START.partition_point(|&s| s <= cp);
    if i == 0 {
        return 29;
    }
    GC_CAT[i - 1]
}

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
    if name == "digit" {
        return Some(bit("Nd"));
    }
    None
}

/// Posição do script de nome longo ou curto (`Greek`, `Grek`).
pub(crate) fn script_index(name: &str) -> Option<u8> {
    // Nome antigo do copta e do herdado (PropertyValueAliases.txt).
    let name = match name {
        "Qaac" => "Copt",
        "Qaai" => "Zinh",
        n => n,
    };
    scripts::NAMES
        .iter()
        .position(|(long, short)| *long == name || *short == name)
        .map(|i| i as u8)
}

pub(crate) fn in_script(cp: u32, script: u8) -> bool {
    let i = scripts::RANGES.partition_point(|r| r.0 <= cp);
    i > 0 && {
        let (_, b, s) = scripts::RANGES[i - 1];
        cp <= b && s == script
    }
}

/// `Script_Extensions`: também os caracteres que vários scripts usam.
pub(crate) fn in_script_ext(cp: u32, script: u8) -> bool {
    if in_script(cp, script) {
        return !in_ranges(cp, &scripts::LOST);
    }
    let i = scripts::EXTRA.partition_point(|r| (r.0, r.1) <= (script, cp));
    i > 0 && {
        let (s, _, b) = scripts::EXTRA[i - 1];
        s == script && cp <= b
    }
}

/// Faixas de uma propriedade binária das tabelas (`Emoji`, `ID_Start`...).
pub(crate) fn binary_table(name: &str) -> Option<&'static [(u32, u32)]> {
    scripts::BINARY
        .iter()
        .find(|(long, short, _)| *long == name || *short == name)
        .map(|t| t.2)
}

/// Pode começar um nome (`ID_Start`)?
pub(crate) fn id_start(cp: u32) -> bool {
    binary_table("ID_Start").is_some_and(|t| in_ranges(cp, t))
}

/// Pode continuar um nome (`ID_Continue`)?
pub(crate) fn id_continue(cp: u32) -> bool {
    binary_table("ID_Continue").is_some_and(|t| in_ranges(cp, t))
}

/// Propriedades binárias que não precisam de tabela própria.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BinProp {
    Any,
    Ascii,
    Assigned,
    Alphabetic,
    Lowercase,
    Uppercase,
    WhiteSpace,
}

pub(crate) fn binary_prop(name: &str) -> Option<BinProp> {
    Some(match name {
        "Any" => BinProp::Any,
        "ASCII" => BinProp::Ascii,
        "Assigned" => BinProp::Assigned,
        "Alphabetic" | "Alpha" => BinProp::Alphabetic,
        "Lowercase" | "Lower" => BinProp::Lowercase,
        "Uppercase" | "Upper" => BinProp::Uppercase,
        "White_Space" | "space" => BinProp::WhiteSpace,
        _ => return None,
    })
}

pub(crate) fn in_ranges(cp: u32, r: &[(u32, u32)]) -> bool {
    let i = r.partition_point(|x| x.0 <= cp);
    i > 0 && cp <= r[i - 1].1
}

pub(crate) fn has_binary(cp: u32, p: BinProp) -> bool {
    let ch = char::from_u32(cp);
    match p {
        BinProp::Any => true,
        BinProp::Ascii => cp < 0x80,
        BinProp::Assigned => general_category(cp) != 29,
        BinProp::Alphabetic => ch.is_some_and(|c| c.is_alphabetic()),
        BinProp::Lowercase => ch.is_some_and(|c| c.is_lowercase()),
        BinProp::Uppercase => ch.is_some_and(|c| c.is_uppercase()),
        BinProp::WhiteSpace => ch.is_some_and(|c| c.is_whitespace()),
    }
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
    fn categorias() {
        let l = category_mask("L").unwrap();
        assert!(l & (1 << general_category('a' as u32)) != 0);
        assert!(l & (1 << general_category('é' as u32)) != 0);
        assert!(l & (1 << general_category('1' as u32)) == 0);
        let bin = |c: u32, p: &str| in_ranges(c, binary_table(p).unwrap());
        assert!(bin(0x1F600, "Emoji") && !bin(0x1F600, "Dash"));
        assert!(bin(0x301, "Dia") && bin('a' as u32, "ID_Start"));
        let sc = |c: char, s: &str| in_script(c as u32, script_index(s).unwrap());
        assert!(sc('ж', "Cyrillic") && sc('ж', "Cyrl") && sc('ࡀ', "Mandaic"));
        assert!(!sc('a', "Greek") && sc('1', "Common") && script_index("Klingon").is_none());
        // Vírgula árabe: `Common`, mas usada em árabe, siríaco e thaana.
        let scx = |c: char, s: &str| in_script_ext(c as u32, script_index(s).unwrap());
        assert!(sc('،', "Common") && !scx('،', "Common"));
        assert!(scx('،', "Arabic") && scx('،', "Thaana") && !scx('،', "Latin"));
        assert!(scx('a', "Latin") && scx('1', "Common"));
    }
}
