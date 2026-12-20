//! Analisador léxico do formato de texto do WebAssembly.
//!
//! Produz uma lista plana de tokens. Comentários (`;;` e `(; ;)` aninhados)
//! e anotações (`(@nome ...)`, em qualquer lugar) somem aqui, então o parser
//! nunca as vê. Um token "corrido" vai até espaço, parêntese ou `;;`; se o
//! pedaço não for uma palavra, um `$id`, um `$"id"` ou uma string sozinha,
//! vira [`Tok::Reserved`] e o parser o rejeita (`"a"x`, `0$l`, `data"a"`).

use crate::Error;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    LParen,
    RParen,
    /// Palavra-chave ou número: sequência de `idchar` que não começa com `$`.
    Atom(String),
    /// Identificador `$x` ou `$"x"` (sem o `$`).
    Id(String),
    /// String já com os escapes resolvidos (bytes arbitrários).
    Str(Vec<u8>),
    /// Token reservado: inválido em qualquer posição.
    Reserved(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Token {
    pub tok: Tok,
    pub line: u32,
    pub col: u32,
}

/// Caracteres permitidos em palavras e identificadores.
pub(crate) fn is_idchar(c: u8) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'/'
                | b':'
                | b'<'
                | b'='
                | b'>'
                | b'?'
                | b'@'
                | b'\\'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Pedaço bruto antes da classificação.
enum Raw {
    LParen,
    RParen,
    /// `(@` — começo de anotação (o nome já foi consumido e conferido).
    Annot,
    Run(Tok),
}

struct Lexer<'a> {
    src: &'a [u8],
    i: usize,
    line: u32,
    line_start: usize,
}

pub(crate) fn lex(text: &str) -> Result<Vec<Token>, Error> {
    // U+FFFF marca bytes que não eram UTF-8 num `(module quote ...)` (ver
    // `wast::quote_text`): o texto-fonte tem de ser UTF-8 válido, até nos
    // comentários.
    if let Some(i) = text.find('\u{ffff}') {
        let line = text[..i].matches('\n').count() as u32 + 1;
        let col = (i - text[..i].rfind('\n').map_or(0, |n| n + 1)) as u32 + 1;
        return Err(Error {
            line,
            col,
            message: "malformed UTF-8 encoding".into(),
        });
    }
    let mut lx = Lexer {
        src: text.as_bytes(),
        i: 0,
        line: 1,
        line_start: 0,
    };
    let mut out = Vec::new();
    loop {
        let (line, col) = lx.skip_space()?;
        let Some(raw) = lx.next_raw(true)? else {
            break;
        };
        match raw {
            Raw::LParen => out.push(Token {
                tok: Tok::LParen,
                line,
                col,
            }),
            Raw::RParen => out.push(Token {
                tok: Tok::RParen,
                line,
                col,
            }),
            Raw::Run(tok) => out.push(Token { tok, line, col }),
            Raw::Annot => lx.skip_annotation(line, col)?,
        }
    }
    Ok(out)
}

impl Lexer<'_> {
    fn pos(&self) -> (u32, u32) {
        (self.line, (self.i - self.line_start) as u32 + 1)
    }

    fn err_at(&self, (line, col): (u32, u32), msg: &str) -> Error {
        Error {
            line,
            col,
            message: msg.to_string(),
        }
    }

    fn err(&self, msg: &str) -> Error {
        self.err_at(self.pos(), msg)
    }

    fn peek(&self, k: usize) -> Option<u8> {
        self.src.get(self.i + k).copied()
    }

    fn newline(&mut self) {
        self.line += 1;
        self.line_start = self.i + 1;
    }

    /// Pula espaços e comentários; devolve a posição do próximo token.
    fn skip_space(&mut self) -> Result<(u32, u32), Error> {
        loop {
            match self.peek(0) {
                Some(b' ' | b'\t' | b'\r') => self.i += 1,
                Some(b'\n') => {
                    self.newline();
                    self.i += 1;
                }
                Some(b';') if self.peek(1) == Some(b';') => {
                    while let Some(c) = self.peek(0) {
                        if c == b'\n' || c == b'\r' {
                            break;
                        }
                        self.i += 1;
                    }
                }
                Some(b'(') if self.peek(1) == Some(b';') => self.block_comment()?,
                _ => return Ok(self.pos()),
            }
        }
    }

    fn block_comment(&mut self) -> Result<(), Error> {
        let start = self.pos();
        self.i += 2;
        let mut depth = 1;
        while depth > 0 {
            match self.peek(0) {
                None => return Err(self.err_at(start, "unclosed comment")),
                Some(b'(') if self.peek(1) == Some(b';') => {
                    depth += 1;
                    self.i += 2;
                }
                Some(b';') if self.peek(1) == Some(b')') => {
                    depth -= 1;
                    self.i += 2;
                }
                Some(b'\n') => {
                    self.newline();
                    self.i += 1;
                }
                Some(_) => self.i += 1,
            }
        }
        Ok(())
    }

    /// Próximo token bruto, já depois de [`Self::skip_space`].
    /// Dentro de uma anotação (`annot = false`), `(@` é só um parêntese
    /// seguido de palavra.
    fn next_raw(&mut self, annot: bool) -> Result<Option<Raw>, Error> {
        let Some(c) = self.peek(0) else {
            return Ok(None);
        };
        match c {
            b'(' => {
                self.i += 1;
                if annot && self.peek(0) == Some(b'@') {
                    self.i += 1;
                    self.annotation_id()?;
                    return Ok(Some(Raw::Annot));
                }
                Ok(Some(Raw::LParen))
            }
            b')' => {
                self.i += 1;
                Ok(Some(Raw::RParen))
            }
            _ => Ok(Some(Raw::Run(self.run()?))),
        }
    }

    /// Nome da anotação logo depois de `(@`: palavra ou string não vazia.
    fn annotation_id(&mut self) -> Result<(), Error> {
        let start = self.pos();
        if self.peek(0) == Some(b'"') {
            let s = self.string()?;
            if s.is_empty() {
                return Err(self.err_at(start, "empty annotation id"));
            }
            if std::str::from_utf8(&s).is_err() {
                return Err(self.err_at(start, "malformed UTF-8 encoding"));
            }
            return Ok(());
        }
        let from = self.i;
        while self.peek(0).is_some_and(is_idchar) {
            self.i += 1;
        }
        if self.i == from {
            return Err(self.err_at(start, "empty annotation id"));
        }
        Ok(())
    }

    /// Descarta o conteúdo da anotação até o `)` que a fecha. O conteúdo
    /// ainda precisa ser léxicamente válido (strings fechadas, sem
    /// caracteres ilegais), mas tokens reservados são aceitos.
    fn skip_annotation(&mut self, line: u32, col: u32) -> Result<(), Error> {
        let mut depth = 1usize;
        while depth > 0 {
            self.skip_space()?;
            match self.next_raw(false)? {
                None => return Err(self.err_at((line, col), "unclosed annotation")),
                Some(Raw::LParen | Raw::Annot) => depth += 1,
                Some(Raw::RParen) => depth -= 1,
                Some(Raw::Run(_)) => {}
            }
        }
        Ok(())
    }

    /// Lê um token corrido e o classifica.
    fn run(&mut self) -> Result<Tok, Error> {
        let start = self.i;
        let mut strings: Vec<Vec<u8>> = Vec::new();
        let mut pieces = 0usize; // quantos pedaços (string ou trecho de caracteres)
        let mut in_chars = false;
        let mut all_id = true;
        while let Some(c) = self.peek(0) {
            match c {
                b' ' | b'\t' | b'\n' | b'\r' | b'(' | b')' => break,
                b';' if self.peek(1) == Some(b';') => break,
                b'"' => {
                    strings.push(self.string()?);
                    pieces += 1;
                    in_chars = false;
                }
                0x21..=0x7e => {
                    if !is_idchar(c) {
                        all_id = false;
                    }
                    if !in_chars {
                        pieces += 1;
                        in_chars = true;
                    }
                    self.i += 1;
                }
                // controle ou não-ASCII fora de string
                _ => return Err(self.err("illegal character")),
            }
        }
        let text = &self.src[start..self.i];
        // Só uma string.
        if pieces == 1 && strings.len() == 1 {
            return Ok(Tok::Str(strings.pop().unwrap_or_default()));
        }
        if text.first() == Some(&b'$') {
            // `$"..."`
            if pieces == 2 && strings.len() == 1 && text.get(1) == Some(&b'"') {
                let s = strings.pop().unwrap_or_default();
                if s.is_empty() {
                    return Err(self.err("empty identifier"));
                }
                return match String::from_utf8(s) {
                    Ok(s) => Ok(Tok::Id(s)),
                    Err(_) => Err(self.err("malformed UTF-8 encoding")),
                };
            }
            if pieces == 1 && strings.is_empty() && all_id {
                if text.len() == 1 {
                    return Err(self.err("empty identifier"));
                }
                return Ok(Tok::Id(String::from_utf8_lossy(&text[1..]).into_owned()));
            }
            if text.len() == 1 {
                return Err(self.err("empty identifier"));
            }
        }
        let s = String::from_utf8_lossy(text).into_owned();
        if pieces == 1 && strings.is_empty() && all_id {
            Ok(Tok::Atom(s))
        } else {
            Ok(Tok::Reserved(s))
        }
    }

    /// Lê uma string entre aspas, resolvendo os escapes.
    fn string(&mut self) -> Result<Vec<u8>, Error> {
        let start = self.pos();
        self.i += 1;
        let mut out = Vec::new();
        loop {
            let Some(c) = self.peek(0) else {
                return Err(self.err_at(start, "unclosed string"));
            };
            match c {
                b'"' => {
                    self.i += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.i += 1;
                    let Some(e) = self.peek(0) else {
                        return Err(self.err_at(start, "unclosed string"));
                    };
                    self.i += 1;
                    match e {
                        b't' => out.push(b'\t'),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b'"' => out.push(b'"'),
                        b'\'' => out.push(b'\''),
                        b'\\' => out.push(b'\\'),
                        b'u' => {
                            if self.peek(0) != Some(b'{') {
                                return Err(self.err("illegal escape"));
                            }
                            self.i += 1;
                            let from = self.i;
                            while self.peek(0).is_some_and(|c| c != b'}' && c != b'"') {
                                self.i += 1;
                            }
                            if self.peek(0) != Some(b'}') {
                                return Err(self.err("illegal escape"));
                            }
                            let digits = std::str::from_utf8(&self.src[from..self.i]).unwrap_or("");
                            self.i += 1;
                            let cp = crate::num::parse_hexnum(digits)
                                .filter(|&v| v <= 0x10ffff)
                                .and_then(|v| char::from_u32(v as u32))
                                .ok_or_else(|| self.err("illegal escape"))?;
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(cp.encode_utf8(&mut buf).as_bytes());
                        }
                        h1 if h1.is_ascii_hexdigit() => {
                            let Some(h2) = self.peek(0).filter(u8::is_ascii_hexdigit) else {
                                return Err(self.err("illegal escape"));
                            };
                            self.i += 1;
                            out.push(hex_val(h1) * 16 + hex_val(h2));
                        }
                        _ => return Err(self.err("illegal escape")),
                    }
                }
                b'\n' => return Err(self.err("illegal control character in string")),
                0..=0x1f | 0x7f => return Err(self.err("illegal control character in string")),
                _ => {
                    out.push(c);
                    self.i += 1;
                }
            }
        }
    }
}

fn hex_val(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}
