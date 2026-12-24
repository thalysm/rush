//! Tokenizador CSS (subconjunto prático do CSS Syntax Level 3).

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Ident(Box<str>),
    Function(Box<str>),
    AtKeyword(Box<str>),
    Hash(Box<str>),
    /// `#1a2`: cor, mas não o `#id` de um seletor (começa como número).
    HashNumber(Box<str>),
    Str(Box<str>),
    Url(Box<str>),
    Number(f32),
    Percentage(f32),
    Dimension(f32, Box<str>),
    Whitespace,
    Colon,
    Semicolon,
    Comma,
    Delim(char),
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
}

pub fn tokenize(src: &str) -> Vec<Token> {
    tokenize_with_lines(src).0
}

/// Como [`tokenize`], com a linha (contada de 0) onde cada token começa:
/// as ferramentas de desenvolvedor mostram `arquivo:linha` das regras.
pub fn tokenize_with_lines(src: &str) -> (Vec<Token>, Vec<u32>) {
    let chars: Vec<char> = src.chars().collect();
    let mut t = Lexer {
        c: &chars,
        i: 0,
        out: Vec::with_capacity(chars.len() / 3),
        font_face: FontFace::Outside,
        lines: Vec::with_capacity(chars.len() / 3),
        line: 0,
        line_i: 0,
    };
    t.run();
    (t.out, t.lines)
}

/// Posição em relação a um bloco `@font-face`: só dentro dele `U+0-FF` vira
/// um token de faixa (fora, `u+a` é um seletor válido).
#[derive(Clone, Copy, PartialEq)]
enum FontFace {
    Outside,
    /// Viu `@font-face`, espera o `{`.
    Prelude,
    /// Dentro do bloco, com a profundidade de chaves.
    Inside(u32),
}

struct Lexer<'a> {
    c: &'a [char],
    i: usize,
    out: Vec<Token>,
    font_face: FontFace,
    /// Linha de cada token de `out`.
    lines: Vec<u32>,
    /// Linha da posição `line_i` (as quebras antes dela já contadas).
    line: u32,
    line_i: usize,
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

fn is_name(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit() || c == '-'
}

impl Lexer<'_> {
    fn peek(&self, n: usize) -> Option<char> {
        self.c.get(self.i + n).copied()
    }

    fn starts_ident(&self, n: usize) -> bool {
        match self.peek(n) {
            Some('-') => {
                matches!(self.peek(n + 1), Some(c) if is_name_start(c) || c == '-')
                    || (self.peek(n + 1) == Some('\\'))
            }
            Some('\\') => self.peek(n + 1).is_some_and(|c| c != '\n'),
            Some(c) => is_name_start(c),
            None => false,
        }
    }

    fn starts_number(&self) -> bool {
        match self.peek(0) {
            Some(c) if c.is_ascii_digit() => true,
            Some('.') => self.peek(1).is_some_and(|c| c.is_ascii_digit()),
            Some('+') | Some('-') => match self.peek(1) {
                Some(c) if c.is_ascii_digit() => true,
                Some('.') => self.peek(2).is_some_and(|c| c.is_ascii_digit()),
                _ => false,
            },
            _ => false,
        }
    }

    fn escape(&mut self) -> char {
        // Já passou da barra invertida.
        let mut hex = String::new();
        while hex.len() < 6 {
            match self.peek(0) {
                Some(c) if c.is_ascii_hexdigit() => {
                    hex.push(c);
                    self.i += 1;
                }
                _ => break,
            }
        }
        if hex.is_empty() {
            let c = self.peek(0).unwrap_or('\u{fffd}');
            self.i += 1;
            return c;
        }
        if self.peek(0).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
        u32::from_str_radix(&hex, 16)
            .ok()
            .and_then(char::from_u32)
            .unwrap_or('\u{fffd}')
    }

    fn name(&mut self) -> String {
        let mut s = String::new();
        loop {
            match self.peek(0) {
                Some('\\') if self.peek(1).is_some_and(|c| c != '\n') => {
                    self.i += 1;
                    s.push(self.escape());
                }
                Some(c) if is_name(c) => {
                    s.push(c);
                    self.i += 1;
                }
                _ => break,
            }
        }
        s
    }

    fn number(&mut self) -> f32 {
        let start = self.i;
        if matches!(self.peek(0), Some('+') | Some('-')) {
            self.i += 1;
        }
        while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        if self.peek(0) == Some('.') && self.peek(1).is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
            while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if matches!(self.peek(0), Some('e') | Some('E')) {
            let (a, b) = (self.peek(1), self.peek(2));
            let ok = a.is_some_and(|c| c.is_ascii_digit())
                || (matches!(a, Some('+') | Some('-')) && b.is_some_and(|c| c.is_ascii_digit()));
            if ok {
                self.i += 2;
                while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
                    self.i += 1;
                }
            }
        }
        let s: String = self.c[start..self.i].iter().collect();
        s.parse().unwrap_or(0.0)
    }

    fn string(&mut self, q: char) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek(0) {
            self.i += 1;
            match c {
                c if c == q => break,
                '\n' => break,
                '\\' => match self.peek(0) {
                    Some('\n') => self.i += 1,
                    Some(_) => s.push(self.escape()),
                    None => {}
                },
                c => s.push(c),
            }
        }
        s
    }

    fn url(&mut self) -> Token {
        while self.peek(0).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
        if let Some(q @ ('"' | '\'')) = self.peek(0) {
            // url("...") vira função com string, como na especificação.
            self.i += 1;
            let s = self.string(q);
            while self.peek(0).is_some_and(|c| c.is_whitespace()) {
                self.i += 1;
            }
            if self.peek(0) == Some(')') {
                self.i += 1;
            }
            return Token::Url(s.into());
        }
        let mut s = String::new();
        while let Some(c) = self.peek(0) {
            self.i += 1;
            match c {
                ')' => break,
                '\\' => s.push(self.escape()),
                c if c.is_whitespace() => {}
                c => s.push(c),
            }
        }
        Token::Url(s.into())
    }

    fn numeric(&mut self) {
        let v = self.number();
        if self.peek(0) == Some('%') {
            self.i += 1;
            self.out.push(Token::Percentage(v));
        } else if self.starts_ident(0) {
            let unit = self.name().to_ascii_lowercase();
            self.out.push(Token::Dimension(v, unit.into()));
        } else {
            self.out.push(Token::Number(v));
        }
    }

    fn ident_like(&mut self) {
        let name = self.name();
        if self.peek(0) == Some('(') {
            self.i += 1;
            if name.eq_ignore_ascii_case("url") {
                let t = self.url();
                self.out.push(t);
            } else {
                self.out
                    .push(Token::Function(name.to_ascii_lowercase().into()));
            }
        } else {
            self.out.push(Token::Ident(name.into()));
        }
    }

    /// Faixa `U+XXXX`, `U+XXXX-YYYY` ou `U+4??`, devolvida como identificador
    /// cru (por exemplo `U+0-FF`) para o parser de `@font-face`.
    fn unicode_range(&mut self) -> Option<String> {
        let hex_or_q = |c: Option<char>| c.is_some_and(|c| c.is_ascii_hexdigit() || c == '?');
        if !(matches!(self.peek(0), Some('u' | 'U'))
            && self.peek(1) == Some('+')
            && hex_or_q(self.peek(2)))
        {
            return None;
        }
        self.i += 2;
        let mut s = String::from("U+");
        let mut n = 0;
        while n < 6 && self.peek(0).is_some_and(|c| c.is_ascii_hexdigit()) {
            s.push(self.peek(0).unwrap_or('0'));
            self.i += 1;
            n += 1;
        }
        let mut wild = false;
        while n < 6 && self.peek(0) == Some('?') {
            s.push('?');
            self.i += 1;
            n += 1;
            wild = true;
        }
        if !wild && self.peek(0) == Some('-') && self.peek(1).is_some_and(|c| c.is_ascii_hexdigit())
        {
            self.i += 1;
            s.push('-');
            let mut m = 0;
            while m < 6 && self.peek(0).is_some_and(|c| c.is_ascii_hexdigit()) {
                s.push(self.peek(0).unwrap_or('0'));
                self.i += 1;
                m += 1;
            }
        }
        Some(s)
    }

    fn track_font_face(&mut self, c: char) {
        self.font_face = match (self.font_face, c) {
            (FontFace::Prelude, '{') => FontFace::Inside(1),
            (FontFace::Prelude, ';') => FontFace::Outside,
            (FontFace::Inside(d), '{') => FontFace::Inside(d + 1),
            (FontFace::Inside(1), '}') => FontFace::Outside,
            (FontFace::Inside(d), '}') => FontFace::Inside(d - 1),
            (s, _) => s,
        };
    }

    fn run(&mut self) {
        while let Some(c) = self.peek(0) {
            let before = self.out.len();
            let start = self.i;
            self.step(c);
            if self.out.len() > before {
                // Linha do início deste passo para os tokens que ele gerou.
                let end = start.min(self.c.len());
                self.line += self.c[self.line_i..end]
                    .iter()
                    .filter(|&&c| c == '\n')
                    .count() as u32;
                self.line_i = end;
                let n = self.out.len() - self.lines.len();
                self.lines.extend(std::iter::repeat(self.line).take(n));
            }
        }
    }

    fn step(&mut self, c: char) {
        {
            if matches!(c, '{' | '}' | ';') {
                self.track_font_face(c);
            }
            if matches!(self.font_face, FontFace::Inside(_)) && matches!(c, 'u' | 'U') {
                if let Some(r) = self.unicode_range() {
                    self.out.push(Token::Ident(r.into()));
                    return;
                }
            }
            match c {
                '/' if self.peek(1) == Some('*') => {
                    self.i += 2;
                    while self.i < self.c.len()
                        && !(self.peek(0) == Some('*') && self.peek(1) == Some('/'))
                    {
                        self.i += 1;
                    }
                    self.i = (self.i + 2).min(self.c.len());
                }
                c if c.is_whitespace() => {
                    while self.peek(0).is_some_and(|c| c.is_whitespace()) {
                        self.i += 1;
                    }
                    if self.out.last() != Some(&Token::Whitespace) {
                        self.out.push(Token::Whitespace);
                    }
                }
                '"' | '\'' => {
                    self.i += 1;
                    let s = self.string(c);
                    self.out.push(Token::Str(s.into()));
                }
                '#' => {
                    self.i += 1;
                    if self.peek(0).is_some_and(is_name) || self.peek(0) == Some('\\') {
                        let ident = self.starts_ident(0);
                        let n = self.name().into();
                        self.out.push(if ident {
                            Token::Hash(n)
                        } else {
                            Token::HashNumber(n)
                        });
                    } else {
                        self.out.push(Token::Delim('#'));
                    }
                }
                '@' => {
                    self.i += 1;
                    if self.starts_ident(0) {
                        let n = self.name().to_ascii_lowercase();
                        if n == "font-face" {
                            self.font_face = FontFace::Prelude;
                        }
                        self.out.push(Token::AtKeyword(n.into()));
                    } else {
                        self.out.push(Token::Delim('@'));
                    }
                }
                '<' if self.c[self.i..].starts_with(&['<', '!', '-', '-']) => self.i += 4,
                '-' if self.c[self.i..].starts_with(&['-', '-', '>']) => self.i += 3,
                _ if self.starts_number() => self.numeric(),
                _ if self.starts_ident(0) => self.ident_like(),
                '\\' => {
                    self.i += 1;
                    self.out.push(Token::Delim('\\'));
                }
                ':' => self.single(Token::Colon),
                ';' => self.single(Token::Semicolon),
                ',' => self.single(Token::Comma),
                '(' => self.single(Token::LParen),
                ')' => self.single(Token::RParen),
                '[' => self.single(Token::LBracket),
                ']' => self.single(Token::RBracket),
                '{' => self.single(Token::LBrace),
                '}' => self.single(Token::RBrace),
                c => self.single(Token::Delim(c)),
            }
        }
    }

    fn single(&mut self, t: Token) {
        self.i += 1;
        self.out.push(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_tokens() {
        let t = tokenize("a.b > #c { margin: -1.5em 50% 0; color: rgb(1,2,3) } /* x */");
        assert_eq!(t[0], Token::Ident("a".into()));
        assert_eq!(t[1], Token::Delim('.'));
        assert_eq!(t[4], Token::Delim('>'));
        assert_eq!(t[6], Token::Hash("c".into()));
        assert!(t.contains(&Token::Dimension(-1.5, "em".into())));
        assert!(t.contains(&Token::Percentage(50.0)));
        assert!(t.contains(&Token::Function("rgb".into())));
    }

    #[test]
    fn urls_and_strings() {
        let t = tokenize(r#"url(a.png) url( "b c.png" ) "x\"y""#);
        assert_eq!(t[0], Token::Url("a.png".into()));
        assert_eq!(t[2], Token::Url("b c.png".into()));
        assert_eq!(t[4], Token::Str("x\"y".into()));
    }

    #[test]
    fn unicode_range_only_in_font_face() {
        let t = tokenize("@font-face{unicode-range:U+0000-00FF,u+4??, U+20AC}");
        assert!(t.contains(&Token::Ident("U+0000-00FF".into())));
        assert!(t.contains(&Token::Ident("U+4??".into())));
        assert!(t.contains(&Token::Ident("U+20AC".into())));
        // Fora do bloco, `u+a` continua sendo seletor (u, +, a).
        let t = tokenize("@font-face{src:x} u+a{color:red}");
        assert!(t.contains(&Token::Ident("u".into())));
        assert!(t.contains(&Token::Delim('+')));
    }

    #[test]
    fn token_lines() {
        let (t, l) = tokenize_with_lines("a {\n  color: red;\n}\n\nb{x:y}");
        assert_eq!(t.len(), l.len());
        let b = t
            .iter()
            .position(|t| *t == Token::Ident("b".into()))
            .unwrap();
        assert_eq!(l[b], 4);
        let color = t
            .iter()
            .position(|t| *t == Token::Ident("color".into()))
            .unwrap();
        assert_eq!(l[color], 1);
    }

    #[test]
    fn custom_property_ident() {
        let t = tokenize("--main-color: #fff");
        assert_eq!(t[0], Token::Ident("--main-color".into()));
    }
}
