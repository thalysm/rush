//! Codificações de texto do `TextDecoder` e do `XMLHttpRequest`: rótulos do
//! padrão Encoding e decodificação, com sobra para o modo `stream`.
//!
//! As tabelas de byte único além da windows-1252 e as asiáticas ficam de
//! fora: o rótulo delas é recusado, em vez de sair texto trocado.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    Utf8,
    Windows1252,
    Utf16Le,
    Utf16Be,
    UserDefined,
}

use Encoding::*;

impl Encoding {
    pub fn from_label(label: &str) -> Option<Encoding> {
        let l = label
            .trim_matches([' ', '\t', '\n', '\r', '\x0c'])
            .to_ascii_lowercase();
        Some(match l.as_str() {
            "utf-8" | "utf8" | "unicode-1-1-utf-8" | "unicode11utf8" | "unicode20utf8"
            | "x-unicode20utf8" => Utf8,
            "windows-1252" | "cp1252" | "x-cp1252" | "iso-8859-1" | "iso8859-1" | "iso88591"
            | "iso_8859-1" | "iso_8859-1:1987" | "iso-ir-100" | "csisolatin1" | "latin1" | "l1"
            | "cp819" | "ibm819" | "ascii" | "us-ascii" | "ansi_x3.4-1968" => Windows1252,
            "utf-16le" | "utf-16" | "ucs-2" | "iso-10646-ucs-2" | "csunicode" | "unicode"
            | "unicodefeff" => Utf16Le,
            "utf-16be" | "unicodefffe" => Utf16Be,
            "x-user-defined" => UserDefined,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Utf8 => "utf-8",
            Windows1252 => "windows-1252",
            Utf16Le => "utf-16le",
            Utf16Be => "utf-16be",
            UserDefined => "x-user-defined",
        }
    }

    /// Bytes da marca de ordem no começo de `b`.
    pub fn bom(self, b: &[u8]) -> usize {
        let mark: &[u8] = match self {
            Utf8 => &[0xef, 0xbb, 0xbf],
            Utf16Le => &[0xff, 0xfe],
            Utf16Be => &[0xfe, 0xff],
            _ => return 0,
        };
        if b.starts_with(mark) {
            mark.len()
        } else {
            0
        }
    }

    /// Quantos bytes do fim são um caractere que ainda não terminou.
    pub fn tail(self, b: &[u8]) -> usize {
        match self {
            Windows1252 | UserDefined => 0,
            Utf8 => match std::str::from_utf8(b) {
                Ok(_) => 0,
                Err(_) => (1..=3.min(b.len()))
                    .find(|&k| b[b.len() - k] & 0xc0 != 0x80)
                    .filter(|&k| {
                        // `error_len` vazio: faltam bytes, não é erro.
                        std::str::from_utf8(&b[b.len() - k..])
                            .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
                    })
                    .unwrap_or(0),
            },
            Utf16Le | Utf16Be => {
                let odd = b.len() % 2;
                let whole = &b[..b.len() - odd];
                let high = whole.last_chunk::<2>().is_some_and(|c| {
                    let u = self.unit(*c);
                    (0xd800..0xdc00).contains(&u)
                });
                odd + if high { 2 } else { 0 }
            }
        }
    }

    fn unit(self, c: [u8; 2]) -> u16 {
        if self == Utf16Be {
            u16::from_be_bytes(c)
        } else {
            u16::from_le_bytes(c)
        }
    }

    /// Texto de `b`; `None` se há erro e `fatal`.
    pub fn decode(self, b: &[u8], fatal: bool) -> Option<String> {
        match self {
            Utf8 => match std::str::from_utf8(b) {
                Ok(s) => Some(s.to_string()),
                Err(_) if fatal => None,
                Err(_) => Some(String::from_utf8_lossy(b).into_owned()),
            },
            Windows1252 => Some(b.iter().map(|&c| rush_html::cp1252(c)).collect()),
            UserDefined => Some(
                b.iter()
                    .map(|&c| match c {
                        0..=0x7f => c as char,
                        _ => char::from_u32(0xf700 + c as u32).unwrap_or('\u{fffd}'),
                    })
                    .collect(),
            ),
            Utf16Le | Utf16Be => {
                let units: Vec<u16> = b.chunks_exact(2).map(|c| self.unit([c[0], c[1]])).collect();
                let odd = b.len() % 2 == 1;
                if fatal {
                    return if odd {
                        None
                    } else {
                        String::from_utf16(&units).ok()
                    };
                }
                let mut s = String::from_utf16_lossy(&units);
                if odd {
                    s.push('\u{fffd}');
                }
                Some(s)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sobra_de_um_pedaco() {
        assert_eq!(Utf8.tail("aé".as_bytes()), 0);
        assert_eq!(Utf8.tail(&"é".as_bytes()[..1]), 1);
        assert_eq!(Utf8.tail(&"a🎉".as_bytes()[..4]), 3);
        // Bytes que não começam caractere nenhum são erro, não sobra.
        assert_eq!(Utf8.tail(&[0xff]), 0);
        assert_eq!(Utf8.tail(&[0x80, 0x80]), 0);
        assert_eq!(Utf16Le.tail(&[0x3c, 0xd8]), 2);
        assert_eq!(Utf16Le.tail(&[0x3c, 0xd8, 0x89]), 3);
        assert_eq!(Utf16Be.tail(&[0x00, 0x41, 0x00]), 1);
    }

    #[test]
    fn decodifica() {
        assert_eq!(
            UserDefined.decode(&[0x41, 0x80, 0xff], true).unwrap(),
            "A\u{f780}\u{f7ff}"
        );
        assert_eq!(
            Windows1252.decode(&[0x93, 0xe9], false).unwrap(),
            "\u{201c}é"
        );
        assert_eq!(Utf8.decode(&[0x61, 0xff], true), None);
        assert_eq!(
            Utf16Be.decode(&[0x00, 0x41, 0x00], false).unwrap(),
            "A\u{fffd}"
        );
        assert_eq!(Encoding::from_label(" Latin1\n"), Some(Windows1252));
        assert_eq!(Encoding::from_label("nada"), None);
    }
}
