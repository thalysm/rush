//! Propriedades Unicode (categoria geral, scripts, propriedades binárias
//! comuns) e normalização (NFC/NFD/NFKC/NFKD), sobre tabelas compactas
//! geradas por `tools/gen_unicode.py`. Maiúsculas/minúsculas e as
//! propriedades que a biblioteca padrão do Rust já tem (`Alphabetic`,
//! `White_Space`...) vêm dela.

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

pub(crate) fn script_index(name: &str) -> Option<u8> {
    let alias: &[(&str, &str)] = &[
        ("Latn", "Latin"),
        ("Grek", "Greek"),
        ("Cyrl", "Cyrillic"),
        ("Armn", "Armenian"),
        ("Hebr", "Hebrew"),
        ("Arab", "Arabic"),
        ("Deva", "Devanagari"),
        ("Beng", "Bengali"),
        ("Taml", "Tamil"),
        ("Thai", "Thai"),
        ("Geor", "Georgian"),
        ("Hang", "Hangul"),
        ("Hira", "Hiragana"),
        ("Kana", "Katakana"),
        ("Hani", "Han"),
        ("Ethi", "Ethiopic"),
        ("Khmr", "Khmer"),
        ("Laoo", "Lao"),
        ("Mymr", "Myanmar"),
        ("Sinh", "Sinhala"),
        ("Tibt", "Tibetan"),
        ("Gujr", "Gujarati"),
        ("Guru", "Gurmukhi"),
        ("Knda", "Kannada"),
        ("Mlym", "Malayalam"),
        ("Telu", "Telugu"),
    ];
    let name = alias
        .iter()
        .find(|(a, _)| *a == name)
        .map_or(name, |(_, n)| n);
    SCRIPT_NAMES
        .iter()
        .position(|s| *s == name)
        .map(|i| i as u8)
}

pub(crate) fn in_script(cp: u32, script: u8) -> bool {
    let i = SCRIPT_RANGES.partition_point(|r| r.0 <= cp);
    i > 0 && {
        let (a, b, s) = SCRIPT_RANGES[i - 1];
        a <= cp && cp <= b && s == script
    }
}

/// Propriedades binárias suportadas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BinProp {
    Any,
    Ascii,
    Assigned,
    Alphabetic,
    Lowercase,
    Uppercase,
    WhiteSpace,
    Emoji,
    EmojiPresentation,
    ExtendedPictographic,
    Diacritic,
    AsciiHexDigit,
    HexDigit,
    IdStart,
    IdContinue,
    Math,
    RegionalIndicator,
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
        "Emoji" => BinProp::Emoji,
        "Emoji_Presentation" | "EPres" => BinProp::EmojiPresentation,
        "Extended_Pictographic" | "ExtPict" => BinProp::ExtendedPictographic,
        "Diacritic" | "Dia" => BinProp::Diacritic,
        "ASCII_Hex_Digit" | "AHex" => BinProp::AsciiHexDigit,
        "Hex_Digit" | "Hex" => BinProp::HexDigit,
        "ID_Start" | "IDS" => BinProp::IdStart,
        "ID_Continue" | "IDC" => BinProp::IdContinue,
        "Math" => BinProp::Math,
        "Regional_Indicator" | "RI" => BinProp::RegionalIndicator,
        _ => return None,
    })
}

fn in_ranges(cp: u32, r: &[(u32, u32)]) -> bool {
    let i = r.partition_point(|x| x.0 <= cp);
    i > 0 && cp <= r[i - 1].1
}

/// Faixas de emoji (aproximação de emoji-data.txt, Unicode 13).
const EMOJI_EXTRA: &[(u32, u32)] = &[
    (0x23, 0x23),
    (0x2A, 0x2A),
    (0x30, 0x39),
    (0xA9, 0xA9),
    (0xAE, 0xAE),
];

const PICTO: &[(u32, u32)] = &[
    (0xA9, 0xA9),
    (0xAE, 0xAE),
    (0x203C, 0x203C),
    (0x2049, 0x2049),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x2194, 0x2199),
    (0x21A9, 0x21AA),
    (0x231A, 0x231B),
    (0x2328, 0x2328),
    (0x2388, 0x2388),
    (0x23CF, 0x23CF),
    (0x23E9, 0x23F3),
    (0x23F8, 0x23FA),
    (0x24C2, 0x24C2),
    (0x25AA, 0x25AB),
    (0x25B6, 0x25B6),
    (0x25C0, 0x25C0),
    (0x25FB, 0x25FE),
    (0x2600, 0x2605),
    (0x2607, 0x2612),
    (0x2614, 0x2685),
    (0x2690, 0x2705),
    (0x2708, 0x2712),
    (0x2714, 0x2714),
    (0x2716, 0x2716),
    (0x271D, 0x271D),
    (0x2721, 0x2721),
    (0x2728, 0x2728),
    (0x2733, 0x2734),
    (0x2744, 0x2744),
    (0x2747, 0x2747),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2763, 0x2767),
    (0x2795, 0x2797),
    (0x27A1, 0x27A1),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2934, 0x2935),
    (0x2B05, 0x2B07),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0x1F000, 0x1F0FF),
    (0x1F10D, 0x1F10F),
    (0x1F12F, 0x1F12F),
    (0x1F16C, 0x1F171),
    (0x1F17E, 0x1F17F),
    (0x1F18E, 0x1F18E),
    (0x1F191, 0x1F19A),
    (0x1F1AD, 0x1F1E5),
    (0x1F201, 0x1F20F),
    (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F),
    (0x1F232, 0x1F23A),
    (0x1F23C, 0x1F23F),
    (0x1F249, 0x1F3FA),
    (0x1F400, 0x1F53D),
    (0x1F546, 0x1F64F),
    (0x1F680, 0x1F6FF),
    (0x1F774, 0x1F77F),
    (0x1F7D5, 0x1F7FF),
    (0x1F80C, 0x1F80F),
    (0x1F848, 0x1F84F),
    (0x1F85A, 0x1F85F),
    (0x1F888, 0x1F88F),
    (0x1F8AE, 0x1F8FF),
    (0x1F90C, 0x1F93A),
    (0x1F93C, 0x1F945),
    (0x1F947, 0x1FAFF),
    (0x1FC00, 0x1FFFD),
];

/// Emoji com apresentação de emoji por padrão (subconjunto comum).
const EMOJI_PRES: &[(u32, u32)] = &[
    (0x231A, 0x231B),
    (0x23E9, 0x23EC),
    (0x23F0, 0x23F0),
    (0x23F3, 0x23F3),
    (0x25FD, 0x25FE),
    (0x2614, 0x2615),
    (0x2648, 0x2653),
    (0x267F, 0x267F),
    (0x2693, 0x2693),
    (0x26A1, 0x26A1),
    (0x26AA, 0x26AB),
    (0x26BD, 0x26BE),
    (0x26C4, 0x26C5),
    (0x26CE, 0x26CE),
    (0x26D4, 0x26D4),
    (0x26EA, 0x26EA),
    (0x26F2, 0x26F3),
    (0x26F5, 0x26F5),
    (0x26FA, 0x26FA),
    (0x26FD, 0x26FD),
    (0x2705, 0x2705),
    (0x270A, 0x270B),
    (0x2728, 0x2728),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2795, 0x2797),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x1F004, 0x1F004),
    (0x1F0CF, 0x1F0CF),
    (0x1F18E, 0x1F18E),
    (0x1F191, 0x1F19A),
    (0x1F1E6, 0x1F1FF),
    (0x1F201, 0x1F201),
    (0x1F21A, 0x1F21A),
    (0x1F22F, 0x1F22F),
    (0x1F232, 0x1F236),
    (0x1F238, 0x1F23A),
    (0x1F250, 0x1F251),
    (0x1F300, 0x1F320),
    (0x1F32D, 0x1F335),
    (0x1F337, 0x1F37C),
    (0x1F37E, 0x1F393),
    (0x1F3A0, 0x1F3CA),
    (0x1F3CF, 0x1F3D3),
    (0x1F3E0, 0x1F3F0),
    (0x1F3F4, 0x1F3F4),
    (0x1F3F8, 0x1F43E),
    (0x1F440, 0x1F440),
    (0x1F442, 0x1F4FC),
    (0x1F4FF, 0x1F53D),
    (0x1F54B, 0x1F54E),
    (0x1F550, 0x1F567),
    (0x1F57A, 0x1F57A),
    (0x1F595, 0x1F596),
    (0x1F5A4, 0x1F5A4),
    (0x1F5FB, 0x1F64F),
    (0x1F680, 0x1F6C5),
    (0x1F6CC, 0x1F6CC),
    (0x1F6D0, 0x1F6D2),
    (0x1F6D5, 0x1F6D7),
    (0x1F6EB, 0x1F6EC),
    (0x1F6F4, 0x1F6FC),
    (0x1F7E0, 0x1F7EB),
    (0x1F90C, 0x1F93A),
    (0x1F93C, 0x1F945),
    (0x1F947, 0x1F978),
    (0x1F97A, 0x1F9CB),
    (0x1F9CD, 0x1F9FF),
    (0x1FA70, 0x1FA74),
    (0x1FA78, 0x1FA7A),
    (0x1FA80, 0x1FA86),
    (0x1FA90, 0x1FAA8),
    (0x1FAB0, 0x1FAB6),
    (0x1FAC0, 0x1FAC2),
    (0x1FAD0, 0x1FAD6),
];

/// Diacríticos (aproximação de PropList.txt: sinais combinantes e
/// modificadores usados como acento).
const DIACRITIC: &[(u32, u32)] = &[
    (0x5E, 0x5E),
    (0x60, 0x60),
    (0xA8, 0xA8),
    (0xAF, 0xAF),
    (0xB4, 0xB4),
    (0xB7, 0xB8),
    (0x2B0, 0x34E),
    (0x350, 0x357),
    (0x35D, 0x362),
    (0x374, 0x375),
    (0x37A, 0x37A),
    (0x384, 0x385),
    (0x483, 0x487),
    (0x559, 0x559),
    (0x591, 0x5A1),
    (0x5A3, 0x5BD),
    (0x5BF, 0x5BF),
    (0x5C1, 0x5C2),
    (0x5C4, 0x5C4),
    (0x64B, 0x652),
    (0x657, 0x658),
    (0x6DF, 0x6E0),
    (0x6E5, 0x6E6),
    (0x6EA, 0x6EC),
    (0x93C, 0x93C),
    (0x94D, 0x94D),
    (0x951, 0x954),
    (0x971, 0x971),
    (0xE47, 0xE4C),
    (0xE4E, 0xE4E),
    (0x1AB0, 0x1ABD),
    (0x1DC4, 0x1DCF),
    (0x1DF5, 0x1DF9),
    (0x1DFD, 0x1DFF),
    (0x1FBD, 0x1FBD),
    (0x1FBF, 0x1FC1),
    (0x1FCD, 0x1FCF),
    (0x1FDD, 0x1FDF),
    (0x1FED, 0x1FEF),
    (0x1FFD, 0x1FFE),
    (0x2CEF, 0x2CF1),
    (0x302A, 0x302F),
    (0x3099, 0x309C),
    (0x30FC, 0x30FC),
    (0xA66F, 0xA66F),
    (0xA67C, 0xA67D),
    (0xA67F, 0xA67F),
    (0xA69C, 0xA69D),
    (0xA6F0, 0xA6F1),
    (0xA717, 0xA721),
    (0xA788, 0xA78A),
    (0xA7F8, 0xA7F9),
    (0xFE20, 0xFE2F),
    (0xFF3E, 0xFF3E),
    (0xFF40, 0xFF40),
    (0xFF70, 0xFF70),
    (0xFF9E, 0xFF9F),
    (0xFFE3, 0xFFE3),
];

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
        BinProp::Emoji => {
            in_ranges(cp, EMOJI_EXTRA)
                || (in_ranges(cp, PICTO) && general_category(cp) != 29)
                || (0x1F1E6..=0x1F1FF).contains(&cp)
                || (0x1F3FB..=0x1F3FF).contains(&cp)
        }
        BinProp::EmojiPresentation => in_ranges(cp, EMOJI_PRES),
        BinProp::ExtendedPictographic => in_ranges(cp, PICTO),
        BinProp::Diacritic => in_ranges(cp, DIACRITIC),
        BinProp::AsciiHexDigit => ch.is_some_and(|c| c.is_ascii_hexdigit()),
        BinProp::HexDigit => {
            ch.is_some_and(|c| c.is_ascii_hexdigit())
                || (0xFF10..=0xFF19).contains(&cp)
                || (0xFF21..=0xFF26).contains(&cp)
                || (0xFF41..=0xFF46).contains(&cp)
        }
        BinProp::IdStart => {
            let gc = general_category(cp);
            gc <= 4 || gc == 9 || cp == 0x2118 || cp == 0x212E || cp == 0x309B || cp == 0x309C
        }
        BinProp::IdContinue => {
            let gc = general_category(cp);
            gc <= 6 || gc == 8 || gc == 9 || gc == 11 || cp == 0xB7 || cp == 0x387
        }
        BinProp::Math => {
            general_category(cp) == 18 || matches!(cp, 0x5E | 0x3D0..=0x3D2 | 0x2032..=0x2034)
        }
        BinProp::RegionalIndicator => (0x1F1E6..=0x1F1FF).contains(&cp),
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
        assert!(has_binary(0x1F600, BinProp::Emoji));
        assert!(has_binary(0x301, BinProp::Diacritic));
        assert!(in_script('ж' as u32, script_index("Cyrillic").unwrap()));
    }
}
