//! Tokenizador HTML.
//!
//! Opera sobre bytes, pois toda a sintaxe HTML é ASCII e bytes de continuação
//! UTF-8 nunca colidem com ASCII: fatiar em posições de delimitadores ASCII é
//! sempre seguro. Não copia a entrada inteira; só aloca o conteúdo dos tokens.

use crate::entities::decode;
use rush_dom::Attr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Doctype(String),
    Start {
        name: String,
        attrs: Vec<Attr>,
        self_closing: bool,
    },
    End(String),
    Text(String),
    Comment(String),
}

/// Elementos cujo conteúdo é texto bruto até a tag de fechamento.
const RAW_TEXT: &[&str] = &[
    "script", "style", "xmp", "iframe", "noembed", "noframes", "textarea", "title",
];
/// Desses, os que ainda decodificam referências de caractere.
const RCDATA: &[&str] = &["textarea", "title"];

pub struct Tokenizer<'a> {
    s: &'a str,
    b: &'a [u8],
    pos: usize,
    raw_end: Option<(String, bool)>,
}

impl<'a> Tokenizer<'a> {
    pub fn new(s: &'a str) -> Self {
        let s = s.strip_prefix('\u{feff}').unwrap_or(s);
        Self {
            s,
            b: s.as_bytes(),
            pos: 0,
            raw_end: None,
        }
    }

    fn find_from(&self, from: usize, needle: &[u8]) -> Option<usize> {
        if needle.is_empty() || from >= self.b.len() {
            return None;
        }
        self.b[from..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|i| i + from)
    }

    fn find_ci(&self, from: usize, needle: &[u8]) -> Option<usize> {
        if from >= self.b.len() {
            return None;
        }
        self.b[from..]
            .windows(needle.len())
            .position(|w| w.eq_ignore_ascii_case(needle))
            .map(|i| i + from)
    }

    fn starts_with_ci(&self, at: usize, pat: &[u8]) -> bool {
        self.b
            .get(at..at + pat.len())
            .is_some_and(|w| w.eq_ignore_ascii_case(pat))
    }

    fn skip_ws(&mut self) {
        while self.pos < self.b.len() && self.b[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    /// Consome até `>` (inclusive) e devolve o texto antes dele.
    fn until_gt(&mut self, from: usize) -> &'a str {
        let s: &'a str = self.s;
        let end = self.find_from(from, b">").unwrap_or(self.b.len());
        self.pos = (end + 1).min(self.b.len());
        &s[from.min(end)..end]
    }

    fn raw_text(&mut self, tag: &str, rcdata: bool) -> Option<Token> {
        let mut close = String::with_capacity(tag.len() + 2);
        close.push_str("</");
        close.push_str(tag);
        let end = self
            .find_ci(self.pos, close.as_bytes())
            .unwrap_or(self.b.len());
        let text = &self.s[self.pos..end];
        self.pos = end;
        if text.is_empty() {
            None
        } else if rcdata {
            Some(Token::Text(decode(text)))
        } else {
            Some(Token::Text(text.to_owned()))
        }
    }

    fn text(&mut self) -> Token {
        let start = self.pos;
        let mut i = start + 1;
        while i < self.b.len() {
            if self.b[i] == b'<' && self.looks_like_markup(i) {
                break;
            }
            i += 1;
        }
        self.pos = i;
        Token::Text(decode(&self.s[start..i]))
    }

    fn looks_like_markup(&self, at: usize) -> bool {
        matches!(self.b.get(at + 1), Some(c) if c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?'))
    }

    fn start_tag(&mut self) -> Token {
        self.pos += 1;
        let start = self.pos;
        while self.pos < self.b.len()
            && !matches!(
                self.b[self.pos],
                b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/' | b'>'
            )
        {
            self.pos += 1;
        }
        let name = self.s[start..self.pos].to_ascii_lowercase();
        let mut attrs: Vec<Attr> = Vec::new();
        let mut self_closing = false;
        loop {
            self.skip_ws();
            let Some(&c) = self.b.get(self.pos) else {
                break;
            };
            match c {
                b'>' => {
                    self.pos += 1;
                    break;
                }
                b'/' => {
                    self.pos += 1;
                    if self.b.get(self.pos) == Some(&b'>') {
                        self_closing = true;
                        self.pos += 1;
                        break;
                    }
                    continue;
                }
                _ => {}
            }
            let ns = self.pos;
            while self.pos < self.b.len()
                && !matches!(
                    self.b[self.pos],
                    b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/' | b'>' | b'='
                )
            {
                self.pos += 1;
            }
            if self.pos == ns {
                // `=` solto: descarta e segue.
                self.pos += 1;
                continue;
            }
            let aname = self.s[ns..self.pos].to_ascii_lowercase();
            self.skip_ws();
            let mut value = String::new();
            if self.b.get(self.pos) == Some(&b'=') {
                self.pos += 1;
                self.skip_ws();
                match self.b.get(self.pos) {
                    Some(&q) if q == b'"' || q == b'\'' => {
                        let vs = self.pos + 1;
                        let ve = self.find_from(vs, &[q]).unwrap_or(self.b.len());
                        value = decode(&self.s[vs..ve]);
                        self.pos = (ve + 1).min(self.b.len());
                    }
                    Some(_) => {
                        let vs = self.pos;
                        while self.pos < self.b.len()
                            && !self.b[self.pos].is_ascii_whitespace()
                            && self.b[self.pos] != b'>'
                        {
                            self.pos += 1;
                        }
                        value = decode(&self.s[vs..self.pos]);
                    }
                    None => {}
                }
            }
            if !attrs.iter().any(|a| *a.name == *aname) {
                attrs.push(Attr {
                    name: aname.into(),
                    value: value.into(),
                });
            }
        }
        if !self_closing {
            if let Some(raw) = RAW_TEXT.iter().find(|t| **t == name) {
                self.raw_end = Some((raw.to_string(), RCDATA.contains(raw)));
            }
        }
        Token::Start {
            name,
            attrs,
            self_closing,
        }
    }

    fn end_tag(&mut self) -> Option<Token> {
        let start = self.pos + 2;
        let mut i = start;
        while i < self.b.len()
            && !matches!(
                self.b[i],
                b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/' | b'>'
            )
        {
            i += 1;
        }
        let name = self.s[start..i].to_ascii_lowercase();
        self.until_gt(i);
        Some(Token::End(name))
    }
}

impl Iterator for Tokenizer<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        loop {
            if let Some((tag, rcdata)) = self.raw_end.take() {
                if let Some(t) = self.raw_text(&tag, rcdata) {
                    return Some(t);
                }
            }
            if self.pos >= self.b.len() {
                return None;
            }
            if self.b[self.pos] != b'<' {
                return Some(self.text());
            }
            match self.b.get(self.pos + 1).copied() {
                Some(b'!') => {
                    if self.b[self.pos..].starts_with(b"<!--") {
                        let from = self.pos + 4;
                        let end = self.find_from(from, b"-->").unwrap_or(self.b.len());
                        let text = self.s[from.min(end)..end].to_owned();
                        self.pos = (end + 3).min(self.b.len());
                        return Some(Token::Comment(text));
                    }
                    if self.starts_with_ci(self.pos, b"<!doctype") {
                        let body = self.until_gt(self.pos + 9);
                        let name = body
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        return Some(Token::Doctype(name));
                    }
                    if self.b[self.pos..].starts_with(b"<![CDATA[") {
                        let from = self.pos + 9;
                        let end = self.find_from(from, b"]]>").unwrap_or(self.b.len());
                        let text = self.s[from.min(end)..end].to_owned();
                        self.pos = (end + 3).min(self.b.len());
                        return Some(Token::Text(text));
                    }
                    let text = self.until_gt(self.pos + 2).to_owned();
                    return Some(Token::Comment(text));
                }
                Some(b'/') => match self.b.get(self.pos + 2) {
                    Some(c) if c.is_ascii_alphabetic() => return self.end_tag(),
                    Some(b'>') => {
                        self.pos += 3;
                        continue;
                    }
                    _ => {
                        let text = self.until_gt(self.pos + 2).to_owned();
                        return Some(Token::Comment(text));
                    }
                },
                Some(b'?') => {
                    let text = self.until_gt(self.pos + 2).to_owned();
                    return Some(Token::Comment(text));
                }
                Some(c) if c.is_ascii_alphabetic() => return Some(self.start_tag()),
                _ => return Some(self.text()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<Token> {
        Tokenizer::new(s).collect()
    }

    #[test]
    fn tags_attrs_text() {
        let t = toks(
            r#"<!DOCTYPE html><A HREF="/x?a=1&amp;b=2" data-x='y' checked>oi &amp; tchau</a>"#,
        );
        assert_eq!(t[0], Token::Doctype("html".into()));
        match &t[1] {
            Token::Start {
                name,
                attrs,
                self_closing,
            } => {
                assert_eq!(name, "a");
                assert!(!self_closing);
                assert_eq!(&*attrs[0].name, "href");
                assert_eq!(&*attrs[0].value, "/x?a=1&b=2");
                assert_eq!(&*attrs[1].value, "y");
                assert_eq!(&*attrs[2].name, "checked");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(t[2], Token::Text("oi & tchau".into()));
        assert_eq!(t[3], Token::End("a".into()));
    }

    #[test]
    fn raw_text_script() {
        let t = toks("<script>if (a < b && c) { x = '</div>' }</script><p>");
        assert_eq!(t[1], Token::Text("if (a < b && c) { x = '</div>' }".into()));
        assert_eq!(t[2], Token::End("script".into()));
    }

    #[test]
    fn stray_lt_and_comments() {
        let t = toks("1 < 2 <!-- c --> <br/>");
        assert_eq!(t[0], Token::Text("1 < 2 ".into()));
        assert_eq!(t[1], Token::Comment(" c ".into()));
        assert!(matches!(&t[3], Token::Start { name, self_closing: true, .. } if name == "br"));
    }
}
