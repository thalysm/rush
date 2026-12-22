//! Codificações das fontes simples e nomes de glifos.

use std::collections::HashMap;
use std::sync::OnceLock;

const GLYPHS: &str = include_str!("../data/glyphs.txt");
const TABLES: &str = include_str!("../data/encodings.txt");

pub type Names = [&'static str];

fn tables() -> &'static HashMap<&'static str, Vec<&'static str>> {
    static T: OnceLock<HashMap<&'static str, Vec<&'static str>>> = OnceLock::new();
    T.get_or_init(|| {
        TABLES
            .lines()
            .filter_map(|l| {
                let (k, r) = l.split_once(' ')?;
                Some((
                    k,
                    r.split(' ')
                        .map(|n| if n == "-" { "" } else { n })
                        .collect(),
                ))
            })
            .collect()
    })
}

fn table(k: &str) -> &'static Names {
    tables().get(k).map_or(&[], |v| v)
}

pub fn standard() -> &'static Names {
    table("std")
}

pub fn win_ansi() -> &'static Names {
    table("win")
}

pub fn mac_roman() -> &'static Names {
    table("mac")
}

pub fn symbol() -> &'static Names {
    table("symbol")
}

pub fn zapf() -> &'static Names {
    table("zapf")
}

/// Cadeias padrão do CFF (SID 0 a 390).
pub fn cff_strings() -> &'static Names {
    table("strings")
}

/// Os 258 glifos da ordem padrão do Macintosh (tabela `post`).
pub fn mac_glyphs() -> &'static Names {
    table("macglyphs")
}

/// Conjuntos de glifos Expert (1) e ExpertSubset (2) do CFF.
pub fn cff_charset(n: usize) -> &'static Names {
    table(if n == 1 { "cs_expert" } else { "cs_subset" })
}

pub fn by_name(n: &str) -> Option<&'static Names> {
    Some(match n {
        "StandardEncoding" => standard(),
        "WinAnsiEncoding" => win_ansi(),
        "MacRomanEncoding" => mac_roman(),
        "MacExpertEncoding" => table("expert"),
        _ => return None,
    })
}

/// Larguras de Symbol e ZapfDingbats (as outras 12 fontes padrão têm
/// substitutas com as mesmas medidas).
pub fn width(font: &str, glyph: &str) -> Option<f32> {
    let k = if font == "Symbol" {
        "w_symbol"
    } else {
        "w_zapf"
    };
    table(k)
        .iter()
        .find_map(|e| e.strip_prefix(glyph)?.strip_prefix('=')?.parse().ok())
}

fn glyphs() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| {
        GLYPHS
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once(' '))
            .collect()
    })
}

/// Texto que um nome de glifo representa (as regras da Adobe Glyph List).
pub fn unicode(name: &str) -> Option<String> {
    let base = name.split('.').next()?;
    if base.is_empty() {
        return None;
    }
    if let Some(v) = glyphs().get(base) {
        return v
            .split(',')
            .map(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32))
            .collect();
    }
    if base.contains('_') {
        return base.split('_').take(16).map(unicode).collect();
    }
    let hex = |s: &str| {
        (s.len() >= 4 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| u32::from_str_radix(s, 16).ok().and_then(char::from_u32))
            .flatten()
    };
    if let Some(h) = base.strip_prefix("uni") {
        if h.len() % 4 == 0 && h.len() <= 64 && h.is_ascii() {
            let v: Option<String> = h
                .as_bytes()
                .chunks(4)
                .map(|c| std::str::from_utf8(c).ok().and_then(hex))
                .collect();
            if v.as_ref().is_some_and(|v| !v.is_empty()) {
                return v;
            }
        }
    }
    base.strip_prefix('u')
        .filter(|h| h.len() <= 6)
        .and_then(hex)
        .map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_tables() {
        for (n, u) in [
            ("A", "A"),
            ("fi", "\u{fb01}"),
            ("f_f_i", "ffi"),
            ("a100", "\u{275e}"),
            ("uni00E900E8", "éè"),
            ("u1F600", "\u{1f600}"),
            ("Asmall", "a"),
            ("one.sup", "1"),
        ] {
            assert_eq!(unicode(n).as_deref(), Some(u), "{n}");
        }
        assert_eq!(unicode("g123"), None);
        assert_eq!(unicode(".notdef"), None);
        assert_eq!(cff_strings().len(), 391);
        for t in [standard(), win_ansi(), mac_roman(), symbol(), zapf()] {
            assert_eq!(t.len(), 256);
            assert_eq!(t[32], "space");
        }
        assert_eq!(win_ansi()[0x80], "Euro");
        assert_eq!(width("Symbol", "alpha"), Some(631.0));
    }
}
