//! Tokenizador HTML (especificação HTML § 13.2.5).
//!
//! Opera sobre bytes, pois toda a sintaxe HTML é ASCII e bytes de continuação
//! UTF-8 nunca colidem com ASCII: fatiar em posições de delimitadores ASCII é
//! sempre seguro. Não copia a entrada inteira; só aloca o conteúdo dos tokens.
//!
//! O construtor de árvore comanda os estados que dependem do elemento aberto
//! ([`Tokenizer::set_raw`]) e diz se `<![CDATA[` vale ali. A entrada chega com
//! as quebras de linha já normalizadas (só `\n`).

use crate::entities::{decode, decode_attr};
use rush_dom::Attr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Doctype(Doctype),
    Start {
        name: String,
        attrs: Vec<Attr>,
        self_closing: bool,
    },
    End(String),
    Text(String),
    Comment(String),
    /// `<?alvo dados?>`: instrução de processamento, como `alvo dados`.
    Pi(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Doctype {
    pub name: String,
    pub public: Option<String>,
    pub system: Option<String>,
    pub force_quirks: bool,
}

/// Como ler o conteúdo do elemento recém-aberto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Raw {
    /// `textarea`, `title`: texto com referências decodificadas.
    Rcdata,
    /// `style`, `xmp`, `iframe`, `noembed`, `noframes`, `noscript`.
    Rawtext,
    Script,
    Plaintext,
}

pub struct Tokenizer<'a> {
    s: &'a str,
    b: &'a [u8],
    pos: usize,
    raw: Option<(Raw, String)>,
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

fn no_nul(s: String) -> String {
    if s.contains('\0') {
        s.replace('\0', "\u{fffd}")
    } else {
        s
    }
}

impl<'a> Tokenizer<'a> {
    pub fn new(s: &'a str) -> Self {
        let s = s.strip_prefix('\u{feff}').unwrap_or(s);
        Self {
            s,
            b: s.as_bytes(),
            pos: 0,
            raw: None,
        }
    }

    /// O elemento `tag` acabou de abrir e o conteúdo dele é texto cru até a
    /// tag de fechamento.
    pub fn set_raw(&mut self, raw: Raw, tag: &str) {
        self.raw = Some((raw, tag.to_string()));
    }

    fn find_from(&self, from: usize, needle: &[u8]) -> Option<usize> {
        let hay = self.b.get(from..)?;
        let first = needle[0];
        let mut i = 0;
        while let Some(j) = hay[i..].iter().position(|c| *c == first) {
            if hay[i + j..].starts_with(needle) {
                return Some(from + i + j);
            }
            i += j + 1;
        }
        None
    }

    fn starts_with_ci(&self, at: usize, pat: &[u8]) -> bool {
        self.b
            .get(at..at + pat.len())
            .is_some_and(|w| w.eq_ignore_ascii_case(pat))
    }

    fn skip_ws(&mut self) {
        while self.b.get(self.pos).is_some_and(|c| is_ws(*c)) {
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

    /// Há uma tag `tag` em `at` (depois de `<` ou `</`), terminada por espaço,
    /// `/` ou `>`.
    fn tag_at(&self, at: usize, tag: &[u8]) -> bool {
        self.starts_with_ci(at, tag)
            && self
                .b
                .get(at + tag.len())
                .is_some_and(|c| is_ws(*c) || matches!(c, b'/' | b'>'))
    }

    fn raw_end(&self, raw: Raw, tag: &str) -> usize {
        let tag = tag.as_bytes();
        let len = self.b.len();
        if raw == Raw::Plaintext || tag.is_empty() {
            return len;
        }
        // Script: 0 = normal, 1 = dentro de `<!--`, 2 = `<script>` ali dentro
        // (o `</script>` seguinte fecha só este).
        let mut state = 0;
        let mut i = self.pos;
        while i < len {
            match self.b[i] {
                b'<' => {
                    if self.b.get(i + 1) == Some(&b'/') && self.tag_at(i + 2, tag) {
                        if state != 2 {
                            return i;
                        }
                        state = 1;
                    } else if raw == Raw::Script {
                        if state == 0 && self.b[i..].starts_with(b"<!--") {
                            state = 1;
                            // `<!-->` e `<!--->` já fecham: os traços da
                            // abertura contam.
                            i += 2;
                            continue;
                        }
                        if state == 1 && self.tag_at(i + 1, b"script") {
                            state = 2;
                        }
                    }
                }
                b'-' if state != 0 && self.b[i..].starts_with(b"-->") => {
                    state = 0;
                    i += 2;
                }
                _ => {}
            }
            i += 1;
        }
        len
    }

    fn raw_text(&mut self, raw: Raw, tag: &str) -> Option<Token> {
        let end = self.raw_end(raw, tag);
        let text = &self.s[self.pos..end];
        self.pos = end;
        if text.is_empty() {
            return None;
        }
        Some(Token::Text(no_nul(if raw == Raw::Rcdata {
            decode(text)
        } else {
            text.to_owned()
        })))
    }

    fn text(&mut self) -> Token {
        let start = self.pos;
        let mut i = start + 1;
        while i < self.b.len() {
            match self.b[i..].iter().position(|c| *c == b'<') {
                Some(j) => i += j,
                None => {
                    i = self.b.len();
                    break;
                }
            }
            if self.looks_like_markup(i) {
                break;
            }
            i += 1;
        }
        self.pos = i;
        Token::Text(decode(&self.s[start..i]))
    }

    fn looks_like_markup(&self, at: usize) -> bool {
        match self.b.get(at + 1) {
            Some(b'/') => at + 2 < self.b.len(),
            Some(c) => c.is_ascii_alphabetic() || matches!(c, b'!' | b'?'),
            None => false,
        }
    }

    fn tag_name(&mut self) -> String {
        let start = self.pos;
        while self
            .b
            .get(self.pos)
            .is_some_and(|c| !is_ws(*c) && !matches!(c, b'/' | b'>'))
        {
            self.pos += 1;
        }
        no_nul(self.s[start..self.pos].to_ascii_lowercase())
    }

    /// Atributos até o `>`; `None` se a entrada acaba antes (a tag some).
    fn attributes(&mut self) -> Option<(Vec<Attr>, bool)> {
        let mut attrs: Vec<Attr> = Vec::new();
        loop {
            self.skip_ws();
            match *self.b.get(self.pos)? {
                b'>' => {
                    self.pos += 1;
                    return Some((attrs, false));
                }
                b'/' => {
                    self.pos += 1;
                    if self.b.get(self.pos) == Some(&b'>') {
                        self.pos += 1;
                        return Some((attrs, true));
                    }
                    continue;
                }
                _ => {}
            }
            let ns = self.pos;
            // Um `=` na primeira posição faz parte do nome.
            self.pos += 1;
            while self
                .b
                .get(self.pos)
                .is_some_and(|c| !is_ws(*c) && !matches!(c, b'/' | b'>' | b'='))
            {
                self.pos += 1;
            }
            let aname = no_nul(self.s[ns..self.pos].to_ascii_lowercase());
            self.skip_ws();
            let mut value = String::new();
            if self.b.get(self.pos) == Some(&b'=') {
                self.pos += 1;
                self.skip_ws();
                match *self.b.get(self.pos)? {
                    q @ (b'"' | b'\'') => {
                        let vs = self.pos + 1;
                        let ve = self.find_from(vs, &[q])?;
                        value = decode_attr(&self.s[vs..ve]);
                        self.pos = ve + 1;
                    }
                    b'>' => {}
                    _ => {
                        let vs = self.pos;
                        while self
                            .b
                            .get(self.pos)
                            .is_some_and(|c| !is_ws(*c) && *c != b'>')
                        {
                            self.pos += 1;
                        }
                        value = decode_attr(&self.s[vs..self.pos]);
                    }
                }
            }
            if !attrs.iter().any(|a| *a.name == *aname) {
                attrs.push(Attr {
                    name: aname.into(),
                    value: no_nul(value).into(),
                });
            }
        }
    }

    fn start_tag(&mut self) -> Option<Token> {
        self.pos += 1;
        let name = self.tag_name();
        let (attrs, self_closing) = match self.attributes() {
            Some(a) => a,
            None => {
                self.pos = self.b.len();
                return None;
            }
        };
        Some(Token::Start {
            name,
            attrs,
            self_closing,
        })
    }

    fn end_tag(&mut self) -> Option<Token> {
        self.pos += 2;
        let name = self.tag_name();
        if self.attributes().is_none() {
            self.pos = self.b.len();
            return None;
        }
        Some(Token::End(name))
    }

    fn comment(&mut self) -> Token {
        let from = self.pos + 4;
        let rest = &self.b[from..];
        for short in [&b">"[..], b"->"] {
            if rest.starts_with(short) {
                self.pos = from + short.len();
                return Token::Comment(String::new());
            }
        }
        let mut i = from;
        while let Some(j) = self.find_from(i, b"--") {
            for close in [&b"-->"[..], b"--!>"] {
                if self.b[j..].starts_with(close) {
                    self.pos = j + close.len();
                    return Token::Comment(no_nul(self.s[from..j].to_owned()));
                }
            }
            i = j + 1;
        }
        self.pos = self.b.len();
        let t = &self.s[from..];
        let t = t
            .strip_suffix("--!")
            .or_else(|| t.strip_suffix("--"))
            .or_else(|| t.strip_suffix('-'))
            .unwrap_or(t);
        Token::Comment(no_nul(t.to_owned()))
    }

    /// `<?nome dados?>` (o `?` final é opcional). `None` se não é uma
    /// instrução válida (vira comentário); `Some(None)` se a entrada acaba.
    fn pi(&mut self) -> Option<Option<Token>> {
        let from = self.pos + 2;
        let mut i = from;
        while self
            .b
            .get(i)
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            i += 1;
        }
        let name = &self.s[from..i];
        let ok = name
            .bytes()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
            && !name.eq_ignore_ascii_case("xml")
            && !name.eq_ignore_ascii_case("xml-stylesheet")
            && self
                .b
                .get(i)
                .map_or(true, |c| is_ws(*c) || matches!(c, b'?' | b'>'));
        if !ok {
            return None;
        }
        let Some(end) = self.find_from(i, b">") else {
            self.pos = self.b.len();
            return Some(None);
        };
        let data = self.s[i..end].trim_start_matches(|c: char| c.is_ascii_whitespace());
        let data = data.strip_suffix('?').unwrap_or(data);
        self.pos = end + 1;
        Some(Some(Token::Pi(no_nul(format!("{name} {data}")))))
    }

    fn doctype(&mut self) -> Token {
        self.pos += 9;
        self.skip_ws();
        let mut d = Doctype::default();
        let start = self.pos;
        while self
            .b
            .get(self.pos)
            .is_some_and(|c| !is_ws(*c) && *c != b'>')
        {
            self.pos += 1;
        }
        d.name = no_nul(self.s[start..self.pos].to_ascii_lowercase());
        d.force_quirks = d.name.is_empty();
        self.skip_ws();
        let public = self.starts_with_ci(self.pos, b"public");
        let system = self.starts_with_ci(self.pos, b"system");
        if public || system {
            self.pos += 6;
            if public {
                d.public = self.quoted();
                d.force_quirks |= d.public.is_none();
            }
            let before = self.pos;
            d.system = self.quoted();
            if d.system.is_none() && (system || self.b.get(self.pos) != Some(&b'>')) {
                d.force_quirks = true;
                self.pos = before;
            }
        } else if self.b.get(self.pos).is_some_and(|c| *c != b'>') {
            d.force_quirks = true;
        }
        match self.find_from(self.pos, b">") {
            Some(e) => self.pos = e + 1,
            None => {
                d.force_quirks = true;
                self.pos = self.b.len();
            }
        }
        Token::Doctype(d)
    }

    /// Identificador entre aspas do doctype.
    fn quoted(&mut self) -> Option<String> {
        self.skip_ws();
        let q = *self.b.get(self.pos)?;
        if !matches!(q, b'"' | b'\'') {
            return None;
        }
        let vs = self.pos + 1;
        // Um `>` antes da aspa final termina o doctype ali.
        let ve = self.b[vs..]
            .iter()
            .position(|c| *c == q || *c == b'>')
            .map_or(self.b.len(), |i| i + vs);
        self.pos = if self.b.get(ve) == Some(&q) {
            ve + 1
        } else {
            ve
        };
        Some(no_nul(self.s[vs..ve].to_owned()))
    }

    /// Próximo token; `cdata` diz se `<![CDATA[` é seção de texto aqui (só em
    /// conteúdo SVG/MathML).
    pub fn next_token(&mut self, cdata: bool) -> Option<Token> {
        loop {
            if let Some((raw, tag)) = self.raw.take() {
                if let Some(t) = self.raw_text(raw, &tag) {
                    return Some(t);
                }
            }
            if self.pos >= self.b.len() {
                return None;
            }
            if self.b[self.pos] != b'<' || !self.looks_like_markup(self.pos) {
                return Some(self.text());
            }
            match self.b[self.pos + 1] {
                b'!' => {
                    if self.b[self.pos..].starts_with(b"<!--") {
                        return Some(self.comment());
                    }
                    if self.starts_with_ci(self.pos, b"<!doctype") {
                        return Some(self.doctype());
                    }
                    if cdata && self.b[self.pos..].starts_with(b"<![CDATA[") {
                        let from = self.pos + 9;
                        let end = self.find_from(from, b"]]>").unwrap_or(self.b.len());
                        let text = self.s[from.min(end)..end].to_owned();
                        self.pos = (end + 3).min(self.b.len());
                        if text.is_empty() {
                            continue;
                        }
                        return Some(Token::Text(text));
                    }
                    let text = self.until_gt(self.pos + 2).to_owned();
                    return Some(Token::Comment(no_nul(text)));
                }
                b'/' => match self.b[self.pos + 2] {
                    c if c.is_ascii_alphabetic() => match self.end_tag() {
                        Some(t) => return Some(t),
                        None => continue,
                    },
                    b'>' => self.pos += 3,
                    _ => {
                        let text = self.until_gt(self.pos + 2).to_owned();
                        return Some(Token::Comment(no_nul(text)));
                    }
                },
                b'?' => {
                    match self.pi() {
                        Some(Some(t)) => return Some(t),
                        Some(None) => return None,
                        None => {}
                    }
                    let text = self.until_gt(self.pos + 1).to_owned();
                    return Some(Token::Comment(no_nul(text)));
                }
                _ => {
                    if let Some(t) = self.start_tag() {
                        return Some(t);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(s: &str) -> Vec<Token> {
        let mut t = Tokenizer::new(s);
        let mut out = Vec::new();
        while let Some(k) = t.next_token(false) {
            if let Token::Start { name, .. } = &k {
                if name == "script" {
                    t.set_raw(Raw::Script, "script");
                }
            }
            out.push(k);
        }
        out
    }

    #[test]
    fn tags_attrs_text() {
        let t = toks(
            r#"<!DOCTYPE html><A HREF="/x?a=1&amp;b=2" data-x='y' checked>oi &amp; tchau</a>"#,
        );
        assert!(matches!(&t[0], Token::Doctype(d) if d.name == "html" && !d.force_quirks));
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
        // `<script>` dentro de `<!--` não termina no primeiro `</script>`.
        let t = toks("<script><!-- <script>a</script> --> b</script>c");
        assert_eq!(t[1], Token::Text("<!-- <script>a</script> --> b".into()));
        let t = toks("<script><!--> x = '<script>';</script>c");
        assert_eq!(t[1], Token::Text("<!--> x = '<script>';".into()));
    }

    #[test]
    fn stray_lt_and_comments() {
        let t = toks("1 < 2 <!-- c --> <br/><!-->x<!--a--!>y<!--b");
        assert_eq!(t[0], Token::Text("1 < 2 ".into()));
        assert_eq!(t[1], Token::Comment(" c ".into()));
        assert!(matches!(&t[3], Token::Start { name, self_closing: true, .. } if name == "br"));
        assert_eq!(t[4], Token::Comment(String::new()));
        assert_eq!(t[6], Token::Comment("a".into()));
        assert_eq!(t[8], Token::Comment("b".into()));
    }
}
