//! Referências de caractere (`&amp;`, `&#233;`).
//!
//! `entities.txt` é a tabela completa da especificação HTML (2231 nomes, com
//! e sem `;`), uma por linha: nome e códigos em hexadecimal. Só é montada em
//! memória quando aparece um nome fora dos cinco mais comuns.

use std::collections::HashMap;
use std::sync::OnceLock;

const TABLE: &str = include_str!("entities.txt");
/// O nome mais longo da tabela (`CounterClockwiseContourIntegral;`).
const LONGEST: usize = 32;

fn table() -> &'static HashMap<&'static str, String> {
    static MAP: OnceLock<HashMap<&'static str, String>> = OnceLock::new();
    MAP.get_or_init(|| {
        TABLE
            .lines()
            .filter_map(|l| {
                let (name, codes) = l.split_once(' ')?;
                let text = codes
                    .split(',')
                    .filter_map(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32))
                    .collect();
                Some((name, text))
            })
            .collect()
    })
}

/// Decodifica referências de caractere em texto (RCDATA e conteúdo).
pub fn decode(s: &str) -> String {
    decode_in(s, false)
}

/// O mesmo para o valor de um atributo: ali um nome sem `;` seguido de `=`
/// ou de letra/dígito fica como está (`?a=1&copy=2`).
pub fn decode_attr(s: &str) -> String {
    decode_in(s, true)
}

fn decode_in(s: &str, attr: bool) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match decode_one(rest, attr, &mut out) {
            Some(used) => rest = &rest[used..],
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Tenta decodificar a referência no início de `s` (que começa com `&`);
/// devolve quantos bytes ela ocupa.
fn decode_one(s: &str, attr: bool, out: &mut String) -> Option<usize> {
    let b = s.as_bytes();
    if b.get(1) == Some(&b'#') {
        return numeric(s, out);
    }
    for (name, ch) in [
        ("&amp;", '&'),
        ("&lt;", '<'),
        ("&gt;", '>'),
        ("&quot;", '"'),
        ("&nbsp;", '\u{a0}'),
    ] {
        if s.starts_with(name) {
            out.push(ch);
            return Some(name.len());
        }
    }
    let mut end = 1;
    while end < b.len() && end <= LONGEST && b[end].is_ascii_alphanumeric() {
        end += 1;
    }
    if end == 1 {
        return None;
    }
    let map = table();
    if b.get(end) == Some(&b';') {
        if let Some(v) = map.get(&s[1..=end]) {
            out.push_str(v);
            return Some(end + 1);
        }
    }
    // Nomes aceitos sem `;` (HTML legado): vale o prefixo mais longo.
    for e in (2..=end).rev() {
        let Some(v) = map.get(&s[1..e]) else { continue };
        if attr
            && b.get(e)
                .is_some_and(|c| *c == b'=' || c.is_ascii_alphanumeric())
        {
            return None;
        }
        out.push_str(v);
        return Some(e);
    }
    None
}

fn numeric(s: &str, out: &mut String) -> Option<usize> {
    let b = s.as_bytes();
    let (hex, start) = match b.get(2) {
        Some(b'x') | Some(b'X') => (true, 3),
        _ => (false, 2),
    };
    let mut end = start;
    let mut code: u32 = 0;
    while let Some(d) = b
        .get(end)
        .and_then(|c| (*c as char).to_digit(if hex { 16 } else { 10 }))
    {
        code = code
            .saturating_mul(if hex { 16 } else { 10 })
            .saturating_add(d);
        end += 1;
    }
    if end == start {
        return None;
    }
    out.push(match code {
        0 => '\u{fffd}',
        // Faixa 0x80–0x9F lida como windows-1252, como manda a especificação.
        0x80..=0x9f => cp1252(code as u8),
        _ => char::from_u32(code).unwrap_or('\u{fffd}'),
    });
    Some(if b.get(end) == Some(&b';') {
        end + 1
    } else {
        end
    })
}

/// Mapeia um byte windows-1252 para caractere Unicode.
pub fn cp1252(b: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match b {
        0x80..=0x9f => HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
}

#[cfg(test)]
mod tests {
    use super::{decode, decode_attr};

    #[test]
    fn named_and_numeric() {
        assert_eq!(decode("a &amp; b"), "a & b");
        assert_eq!(decode("&lt;p&gt;"), "<p>");
        assert_eq!(decode("caf&eacute; &#233; &#xE9;"), "café é é");
        assert_eq!(decode("AT&T"), "AT&T");
        assert_eq!(decode("&copy 2026"), "© 2026");
        assert_eq!(decode("&naoexiste;"), "&naoexiste;");
        assert_eq!(decode("&#150;"), "–");
        assert_eq!(
            decode("&notit; &notin; &ThickSpace;|"),
            "¬it; ∉ \u{205f}\u{200a}|"
        );
        assert_eq!(decode_attr("?a=1&copy=2&lt;&amp"), "?a=1&copy=2<&");
        assert_eq!(decode("?a=1&copy=2"), "?a=1©=2");
    }
}
