//! Analisador léxico de JavaScript (ECMAScript 2024).
//!
//! Trabalha sobre os bytes do código-fonte, com caminho rápido para ASCII.
//! Três tokens dependem do contexto sintático e por isso são relidos a
//! pedido do parser: a expressão regular (`/` no lugar de uma expressão),
//! a continuação de um template (`}` dentro de `${...}`) e o `>` não precisa
//! de tratamento (não há genéricos em JS).

use std::collections::HashSet;
use std::sync::Arc;

/// Nome interno compartilhado (identificadores e chaves de propriedade).
pub type Atom = Arc<str>;
/// Texto de string JS: unidades UTF-16 (pode ter surrogates soltos).
pub type JsStr = Arc<[u16]>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum P {
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Dot,
    Ellipsis,
    Semi,
    Comma,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    StarStar,
    PlusPlus,
    MinusMinus,
    Shl,
    Shr,
    UShr,
    Amp,
    Pipe,
    Caret,
    Bang,
    Tilde,
    AndAnd,
    OrOr,
    Nullish,
    Question,
    QuestionDot,
    Colon,
    Assign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    PercentAssign,
    StarStarAssign,
    ShlAssign,
    ShrAssign,
    UShrAssign,
    AmpAssign,
    PipeAssign,
    CaretAssign,
    AndAssign,
    OrAssign,
    NullishAssign,
    Arrow,
    At,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Eof,
    /// Nome (inclui palavras reservadas: quem decide é o parser).
    /// `escaped` indica `\u` no nome, que proíbe usá-lo como palavra-chave.
    Ident {
        name: Atom,
        escaped: bool,
    },
    /// `#nome` de campo privado.
    Private(Atom),
    Str {
        value: JsStr,
        /// Teve escape octal legado (proibido em modo estrito).
        legacy_octal: bool,
    },
    Num(f64),
    /// Dígitos decimais de um literal BigInt, já normalizado.
    BigInt(Box<str>),
    /// Começo de template (`` `...${ `` ou `` `...` ``).
    Template(TplChunk),
    Regex {
        pattern: Box<str>,
        flags: Box<str>,
    },
    P(P),
}

/// Um trecho de template literal entre `` ` ``/`}` e `${`/`` ` ``.
#[derive(Clone, Debug, PartialEq)]
pub struct TplChunk {
    /// `None` se tem escape inválido (permitido só em template com tag).
    pub cooked: Option<JsStr>,
    pub raw: Box<str>,
    /// Termina o template (fecha com `` ` ``).
    pub tail: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SyntaxError {
    pub msg: String,
    pub pos: u32,
    pub line: u32,
    pub col: u32,
}

impl std::fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SyntaxError: {} ({}:{})", self.msg, self.line, self.col)
    }
}

impl std::error::Error for SyntaxError {}

/// Hash rápido para chaves curtas (estilo FxHash): os nomes de um programa
/// não vêm de fora de forma adversarial a ponto de exigir SipHash.
#[derive(Default, Clone, Copy)]
pub struct FastHasher(u64);

impl std::hash::Hasher for FastHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0x517c_c1b7_2722_0a95;
        let mut h = self.0;
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            let v = u64::from_le_bytes(c.try_into().unwrap());
            h = (h.rotate_left(5) ^ v).wrapping_mul(K);
        }
        for &b in chunks.remainder() {
            h = (h.rotate_left(5) ^ b as u64).wrapping_mul(K);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.write(&[i]);
    }

    #[inline]
    fn finish(&self) -> u64 {
        // A multiplicação só empurra informação para cima e a tabela escolhe
        // o lugar pelos bits de baixo: um inteiro guardado como double (todo
        // nos bits altos) cairia sempre no mesmo.
        self.0 ^ (self.0 >> 32)
    }
}

pub type FastBuild = std::hash::BuildHasherDefault<FastHasher>;

/// Tabela de nomes: cada identificador distinto é alocado uma única vez.
#[derive(Default)]
pub struct Interner {
    set: HashSet<Atom, FastBuild>,
}

impl Interner {
    #[inline]
    pub fn intern(&mut self, s: &str) -> Atom {
        if let Some(a) = self.set.get(s) {
            return a.clone();
        }
        let a: Atom = Arc::from(s);
        self.set.insert(a.clone());
        a
    }
}

/// Tabela ASCII para continuação de identificador (`[A-Za-z0-9$_]`).
const ID_PART_ASCII: [bool; 256] = {
    let mut t = [false; 256];
    let mut i = 0;
    while i < 256 {
        let c = i as u8;
        t[i] = c.is_ascii_alphanumeric() || c == b'$' || c == b'_';
        i += 1;
    }
    t
};

pub struct Lexer<'s> {
    src: &'s str,
    b: &'s [u8],
    pos: usize,
    pub tok: Tok,
    /// Início e fim (bytes) do token atual.
    pub start: usize,
    pub end: usize,
    /// Houve quebra de linha antes do token atual (para a ASI).
    pub nl_before: bool,
    pub atoms: Interner,
    /// Fim do token anterior (para spans de nós).
    pub prev_end: usize,
    /// `<!--` e `-->` como comentários (só em scripts, não em módulos).
    pub html_comments: bool,
}

type LResult<T> = Result<T, SyntaxError>;

fn is_line_term(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn is_ws(c: char) -> bool {
    matches!(c, '\t' | '\u{b}' | '\u{c}' | ' ' | '\u{a0}' | '\u{feff}')
        || (c as u32 > 0x7f && c.is_whitespace() && !is_line_term(c))
}

pub fn is_id_start(c: char) -> bool {
    match c {
        '$' | '_' => true,
        _ if c.is_ascii() => c.is_ascii_alphabetic(),
        // As letras comuns saem sem consultar as tabelas; o resto (`℘`,
        // letras de números romanos...) segue ID_Start à risca.
        _ => {
            matches!(c, '\u{c0}'..='\u{d6}' | '\u{d8}'..='\u{f6}' | '\u{f8}'..='\u{24f}')
                || crate::unicode::is_id_start(c as u32)
        }
    }
}

pub fn is_id_part(c: char) -> bool {
    c.is_ascii_digit()
        || matches!(c, '\u{200c}' | '\u{200d}')
        || is_id_start(c)
        || (!c.is_ascii() && crate::unicode::is_id_continue(c as u32))
}

fn push_utf16(out: &mut Vec<u16>, c: char) {
    let mut buf = [0u16; 2];
    out.extend_from_slice(c.encode_utf16(&mut buf));
}

fn push_code_point(out: &mut Vec<u16>, cp: u32) {
    match char::from_u32(cp) {
        Some(c) => push_utf16(out, c),
        // Surrogate solto (`\uD800`): guardado como está.
        None => out.push(cp as u16),
    }
}

impl<'s> Lexer<'s> {
    pub fn new(src: &'s str) -> Self {
        let mut lx = Lexer {
            src,
            b: src.as_bytes(),
            pos: 0,
            tok: Tok::Eof,
            start: 0,
            end: 0,
            nl_before: false,
            atoms: Interner::default(),
            prev_end: 0,
            html_comments: true,
        };
        // Hashbang: `#!...` na primeira linha.
        if src.starts_with("#!") {
            while lx.pos < lx.b.len() && !lx.at_line_term() {
                lx.pos += 1;
            }
        }
        lx
    }

    pub fn src(&self) -> &'s str {
        self.src
    }

    pub fn error_at(&self, pos: usize, msg: impl Into<String>) -> SyntaxError {
        let pos = pos.min(self.b.len());
        let before = &self.src[..floor_char(self.src, pos)];
        let line = before.bytes().filter(|&c| c == b'\n').count() as u32 + 1;
        let col = before
            .rfind('\n')
            .map_or(before.len(), |i| before.len() - i - 1) as u32
            + 1;
        SyntaxError {
            msg: msg.into(),
            pos: pos as u32,
            line,
            col,
        }
    }

    fn err<T>(&self, msg: impl Into<String>) -> LResult<T> {
        Err(self.error_at(self.pos, msg))
    }

    #[inline]
    fn peek_byte(&self) -> u8 {
        *self.b.get(self.pos).unwrap_or(&0)
    }

    #[inline]
    fn byte_at(&self, i: usize) -> u8 {
        *self.b.get(i).unwrap_or(&0)
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn at_line_term(&self) -> bool {
        match self.peek_byte() {
            b'\n' | b'\r' => true,
            0xe2 => self.peek_char().is_some_and(is_line_term),
            _ => false,
        }
    }

    /// Lê o próximo token (o parser decide quando reler regex e templates).
    /// Não é um `Iterator`: o token fica em `self.tok` e pode ser relido.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> LResult<()> {
        self.prev_end = self.end;
        self.nl_before = false;
        self.skip_trivia()?;
        self.start = self.pos;
        self.tok = self.scan()?;
        self.end = self.pos;
        Ok(())
    }

    fn skip_trivia(&mut self) -> LResult<()> {
        let line_start = self.pos == 0;
        let mut at_line_start = line_start;
        loop {
            let c = self.peek_byte();
            match c {
                b' ' | b'\t' | 0x0b | 0x0c => self.pos += 1,
                b'\n' | b'\r' => {
                    self.pos += 1;
                    self.nl_before = true;
                    at_line_start = true;
                }
                b'/' => match self.byte_at(self.pos + 1) {
                    b'/' => self.skip_line(),
                    b'*' => {
                        let start = self.pos;
                        self.pos += 2;
                        loop {
                            if self.pos >= self.b.len() {
                                return Err(self.error_at(start, "Invalid or unexpected token"));
                            }
                            let c = self.b[self.pos];
                            if c == b'*' && self.byte_at(self.pos + 1) == b'/' {
                                self.pos += 2;
                                break;
                            }
                            if c == b'\n' || c == b'\r' || (c == 0xe2 && self.at_line_term()) {
                                self.nl_before = true;
                                at_line_start = true;
                            }
                            self.pos += 1;
                        }
                    }
                    _ => return Ok(()),
                },
                b'<' if self.html_comments && self.b[self.pos..].starts_with(b"<!--") => {
                    self.skip_line()
                }
                b'-' if self.html_comments
                    && (at_line_start || self.nl_before)
                    && self.b[self.pos..].starts_with(b"-->") =>
                {
                    self.skip_line()
                }
                0..=0x7f => return Ok(()),
                _ => {
                    let Some(ch) = self.peek_char() else {
                        return Ok(());
                    };
                    if is_line_term(ch) {
                        self.nl_before = true;
                        at_line_start = true;
                    } else if !is_ws(ch) {
                        return Ok(());
                    }
                    self.pos += ch.len_utf8();
                }
            }
        }
    }

    fn skip_line(&mut self) {
        while self.pos < self.b.len() && !self.at_line_term() {
            self.pos += 1;
        }
    }

    fn scan(&mut self) -> LResult<Tok> {
        let Some(&c) = self.b.get(self.pos) else {
            return Ok(Tok::Eof);
        };
        use P::*;
        let p = |lx: &mut Self, n: usize, t: P| {
            lx.pos += n;
            Ok(Tok::P(t))
        };
        let at = |lx: &Self, k: usize| lx.byte_at(lx.pos + k);
        match c {
            b'a'..=b'z' | b'A'..=b'Z' | b'$' | b'_' | b'\\' => self.ident(),
            b'0'..=b'9' => self.number(),
            b'"' | b'\'' => self.string(c),
            b'`' => {
                self.pos += 1;
                Ok(Tok::Template(self.template_chunk()?))
            }
            b'#' => {
                self.pos += 1;
                match self.ident()? {
                    Tok::Ident { name, .. } => Ok(Tok::Private(name)),
                    _ => self.err("Invalid or unexpected token"),
                }
            }
            b'{' => p(self, 1, LBrace),
            b'}' => p(self, 1, RBrace),
            b'(' => p(self, 1, LParen),
            b')' => p(self, 1, RParen),
            b'[' => p(self, 1, LBracket),
            b']' => p(self, 1, RBracket),
            b';' => p(self, 1, Semi),
            b',' => p(self, 1, Comma),
            b':' => p(self, 1, Colon),
            b'~' => p(self, 1, Tilde),
            b'@' => p(self, 1, At),
            b'.' => {
                if at(self, 1).is_ascii_digit() {
                    self.number()
                } else if at(self, 1) == b'.' && at(self, 2) == b'.' {
                    p(self, 3, Ellipsis)
                } else {
                    p(self, 1, Dot)
                }
            }
            b'?' => match at(self, 1) {
                b'?' if at(self, 2) == b'=' => p(self, 3, NullishAssign),
                b'?' => p(self, 2, Nullish),
                b'.' if !at(self, 2).is_ascii_digit() => p(self, 2, QuestionDot),
                _ => p(self, 1, Question),
            },
            b'<' => match (at(self, 1), at(self, 2)) {
                (b'<', b'=') => p(self, 3, ShlAssign),
                (b'<', _) => p(self, 2, Shl),
                (b'=', _) => p(self, 2, Le),
                _ => p(self, 1, Lt),
            },
            b'>' => match (at(self, 1), at(self, 2), at(self, 3)) {
                (b'>', b'>', b'=') => p(self, 4, UShrAssign),
                (b'>', b'>', _) => p(self, 3, UShr),
                (b'>', b'=', _) => p(self, 3, ShrAssign),
                (b'>', _, _) => p(self, 2, Shr),
                (b'=', _, _) => p(self, 2, Ge),
                _ => p(self, 1, Gt),
            },
            b'=' => match (at(self, 1), at(self, 2)) {
                (b'=', b'=') => p(self, 3, StrictEq),
                (b'=', _) => p(self, 2, Eq),
                (b'>', _) => p(self, 2, Arrow),
                _ => p(self, 1, Assign),
            },
            b'!' => match (at(self, 1), at(self, 2)) {
                (b'=', b'=') => p(self, 3, StrictNe),
                (b'=', _) => p(self, 2, Ne),
                _ => p(self, 1, Bang),
            },
            b'+' => match at(self, 1) {
                b'+' => p(self, 2, PlusPlus),
                b'=' => p(self, 2, PlusAssign),
                _ => p(self, 1, Plus),
            },
            b'-' => match at(self, 1) {
                b'-' => p(self, 2, MinusMinus),
                b'=' => p(self, 2, MinusAssign),
                _ => p(self, 1, Minus),
            },
            b'*' => match (at(self, 1), at(self, 2)) {
                (b'*', b'=') => p(self, 3, StarStarAssign),
                (b'*', _) => p(self, 2, StarStar),
                (b'=', _) => p(self, 2, StarAssign),
                _ => p(self, 1, Star),
            },
            b'/' => match at(self, 1) {
                b'=' => p(self, 2, SlashAssign),
                _ => p(self, 1, Slash),
            },
            b'%' => match at(self, 1) {
                b'=' => p(self, 2, PercentAssign),
                _ => p(self, 1, Percent),
            },
            b'&' => match (at(self, 1), at(self, 2)) {
                (b'&', b'=') => p(self, 3, AndAssign),
                (b'&', _) => p(self, 2, AndAnd),
                (b'=', _) => p(self, 2, AmpAssign),
                _ => p(self, 1, Amp),
            },
            b'|' => match (at(self, 1), at(self, 2)) {
                (b'|', b'=') => p(self, 3, OrAssign),
                (b'|', _) => p(self, 2, OrOr),
                (b'=', _) => p(self, 2, PipeAssign),
                _ => p(self, 1, Pipe),
            },
            b'^' => match at(self, 1) {
                b'=' => p(self, 2, CaretAssign),
                _ => p(self, 1, Caret),
            },
            0x80.. => {
                let ch = self.peek_char().unwrap_or('\0');
                if is_id_start(ch) {
                    self.ident()
                } else {
                    self.err("Invalid or unexpected token")
                }
            }
            _ => self.err("Invalid or unexpected token"),
        }
    }

    // -------------------------------------------------------- identificadores

    fn ident(&mut self) -> LResult<Tok> {
        let start = self.pos;
        let b = self.b;
        let mut pos = start;
        // Caminho rápido: tabela 256 bytes para ASCII sem escapes.
        while pos < b.len() && ID_PART_ASCII[b[pos] as usize] {
            pos += 1;
        }
        self.pos = pos;
        let c = self.peek_byte();
        if c != b'\\' && c < 0x80 {
            if self.pos == start {
                return self.err("Invalid or unexpected token");
            }
            let name = self.atoms.intern(&self.src[start..self.pos]);
            return Ok(Tok::Ident {
                name,
                escaped: false,
            });
        }
        // Caminho geral: Unicode e `\uXXXX`.
        let mut s = String::from(&self.src[start..self.pos]);
        let mut escaped = false;
        loop {
            match self.peek_byte() {
                b'\\' => {
                    if self.byte_at(self.pos + 1) != b'u' {
                        return self.err("Invalid Unicode escape sequence");
                    }
                    self.pos += 2;
                    let cp = self.unicode_escape_body()?;
                    let ch = char::from_u32(cp)
                        .filter(|&ch| {
                            if s.is_empty() {
                                is_id_start(ch)
                            } else {
                                is_id_part(ch)
                            }
                        })
                        .ok_or_else(|| {
                            self.error_at(self.pos, "Invalid Unicode escape sequence")
                        })?;
                    s.push(ch);
                    escaped = true;
                }
                _ => {
                    let Some(ch) = self.peek_char() else { break };
                    let ok = if s.is_empty() {
                        is_id_start(ch)
                    } else {
                        is_id_part(ch)
                    };
                    if !ok {
                        break;
                    }
                    s.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        if s.is_empty() {
            return self.err("Invalid or unexpected token");
        }
        Ok(Tok::Ident {
            name: self.atoms.intern(&s),
            escaped,
        })
    }

    /// Depois de `\u`: `XXXX` ou `{X...}`.
    fn unicode_escape_body(&mut self) -> LResult<u32> {
        if self.peek_byte() == b'{' {
            self.pos += 1;
            let mut v: u32 = 0;
            let mut n = 0;
            while let Some(d) = (self.peek_byte() as char).to_digit(16) {
                v = v.saturating_mul(16).saturating_add(d);
                self.pos += 1;
                n += 1;
            }
            if n == 0 || self.peek_byte() != b'}' || v > 0x10ffff {
                return self.err("Invalid Unicode escape sequence");
            }
            self.pos += 1;
            Ok(v)
        } else {
            let mut v = 0;
            for _ in 0..4 {
                let d = (self.peek_byte() as char)
                    .to_digit(16)
                    .ok_or_else(|| self.error_at(self.pos, "Invalid Unicode escape sequence"))?;
                v = v * 16 + d;
                self.pos += 1;
            }
            Ok(v)
        }
    }

    // ------------------------------------------------------------- números

    fn number(&mut self) -> LResult<Tok> {
        let start = self.pos;
        let c0 = self.peek_byte();
        let c1 = self.byte_at(self.pos + 1) | 0x20;
        if c0 == b'0' && matches!(c1, b'x' | b'o' | b'b') {
            let radix = match c1 {
                b'x' => 16,
                b'o' => 8,
                _ => 2,
            };
            self.pos += 2;
            let digits = self.digits(radix)?;
            if digits.is_empty() {
                return self.err("Invalid or unexpected token");
            }
            if self.peek_byte() == b'n' {
                self.pos += 1;
                self.check_after_number()?;
                return Ok(Tok::BigInt(radix_to_decimal(&digits, radix).into()));
            }
            self.check_after_number()?;
            return Ok(Tok::Num(parse_radix(&digits, radix)));
        }
        // Octal legado (`017`) e decimal com zero à esquerda (`09`).
        if c0 == b'0' && self.byte_at(self.pos + 1).is_ascii_digit() {
            let mut end = self.pos + 1;
            while self.byte_at(end).is_ascii_digit() {
                end += 1;
            }
            let digits = &self.src[self.pos + 1..end];
            if digits.bytes().all(|d| d < b'8') {
                self.pos = end;
                self.check_after_number()?;
                return Ok(Tok::Num(parse_radix(digits, 8)));
            }
        }
        let mut text = self.digits(10)?;
        let mut is_int = true;
        if self.peek_byte() == b'.' {
            self.pos += 1;
            text.push('.');
            text.push_str(&self.digits(10)?);
            is_int = false;
        }
        if self.peek_byte() | 0x20 == b'e' {
            let save = self.pos;
            self.pos += 1;
            let mut exp = String::from("e");
            if matches!(self.peek_byte(), b'+' | b'-') {
                exp.push(self.peek_byte() as char);
                self.pos += 1;
            }
            let d = self.digits(10)?;
            if d.is_empty() {
                self.pos = save;
                return self.err("Invalid or unexpected token");
            }
            exp.push_str(&d);
            text.push_str(&exp);
            is_int = false;
        }
        if is_int && self.peek_byte() == b'n' {
            self.pos += 1;
            self.check_after_number()?;
            let t = text.trim_start_matches('0');
            return Ok(Tok::BigInt(if t.is_empty() { "0" } else { t }.into()));
        }
        self.check_after_number()?;
        if text.starts_with('.') {
            text.insert(0, '0');
        }
        if text.ends_with('.') {
            text.push('0');
        }
        let _ = start;
        text.parse::<f64>()
            .map(Tok::Num)
            .or_else(|_| self.err("Invalid or unexpected token"))
    }

    /// Dígitos na base, aceitando `_` entre eles.
    fn digits(&mut self, radix: u32) -> LResult<String> {
        let mut s = String::new();
        let mut last_sep = false;
        loop {
            let c = self.peek_byte();
            if c == b'_' {
                if s.is_empty() || last_sep {
                    return self.err("Numeric separators are not allowed here");
                }
                last_sep = true;
                self.pos += 1;
                continue;
            }
            if (c as char).is_digit(radix) {
                s.push(c as char);
                last_sep = false;
                self.pos += 1;
            } else {
                break;
            }
        }
        if last_sep {
            return self.err("Numeric separators are not allowed here");
        }
        Ok(s)
    }

    fn check_after_number(&self) -> LResult<()> {
        let c = self.peek_char();
        if c.is_some_and(|c| is_id_start(c) || c.is_ascii_digit() || c == '\\') {
            return self.err("Invalid or unexpected token");
        }
        Ok(())
    }

    // ------------------------------------------------------------- strings

    fn string(&mut self, quote: u8) -> LResult<Tok> {
        let start = self.pos;
        self.pos += 1;
        let seg_start = self.pos;
        // Caminho rápido: string pura ASCII sem escapes (caso mais comum em JS).
        let b = self.b;
        let mut p = seg_start;
        while p < b.len() {
            let c = b[p];
            if c == quote {
                self.pos = p + 1;
                let value: JsStr = b[seg_start..p].iter().map(|&x| x as u16).collect();
                return Ok(Tok::Str {
                    value,
                    legacy_octal: false,
                });
            }
            if c == b'\\' || c == b'\n' || c == b'\r' || c >= 0x80 {
                break;
            }
            p += 1;
        }
        let mut out: Vec<u16> = Vec::with_capacity((p - seg_start).saturating_add(16));
        out.extend(b[seg_start..p].iter().map(|&x| x as u16));
        self.pos = p;
        let mut legacy_octal = false;
        let mut seg = self.pos;
        loop {
            let Some(&c) = self.b.get(self.pos) else {
                return Err(self.error_at(start, "Invalid or unexpected token"));
            };
            if c == quote {
                out.extend(self.src[seg..self.pos].encode_utf16());
                self.pos += 1;
                break;
            }
            match c {
                b'\\' => {
                    out.extend(self.src[seg..self.pos].encode_utf16());
                    self.pos += 1;
                    match self.escape(&mut out, false)? {
                        Esc::Ok => {}
                        Esc::LegacyOctal => legacy_octal = true,
                        Esc::Invalid => return self.err("Invalid or unexpected token"),
                    }
                    seg = self.pos;
                }
                b'\n' | b'\r' => return Err(self.error_at(start, "Invalid or unexpected token")),
                _ => self.pos += 1,
            }
        }
        Ok(Tok::Str {
            value: out.into(),
            legacy_octal,
        })
    }

    /// Escape depois da barra. Em template, octais e `\x`/`\u` inválidos
    /// viram `Invalid` (o cooked fica indefinido).
    fn escape(&mut self, out: &mut Vec<u16>, template: bool) -> LResult<Esc> {
        let Some(ch) = self.peek_char() else {
            return self.err("Invalid or unexpected token");
        };
        self.pos += ch.len_utf8();
        let unit = |out: &mut Vec<u16>, u: u16| {
            out.push(u);
            Ok(Esc::Ok)
        };
        match ch {
            'n' => unit(out, 0x0a),
            't' => unit(out, 0x09),
            'r' => unit(out, 0x0d),
            'b' => unit(out, 0x08),
            'f' => unit(out, 0x0c),
            'v' => unit(out, 0x0b),
            '\r' => {
                if self.peek_byte() == b'\n' {
                    self.pos += 1;
                }
                Ok(Esc::Ok)
            }
            '\n' | '\u{2028}' | '\u{2029}' => Ok(Esc::Ok),
            'x' => {
                let h = (self.peek_byte() as char).to_digit(16);
                let l = (self.byte_at(self.pos + 1) as char).to_digit(16);
                match (h, l) {
                    (Some(h), Some(l)) => {
                        self.pos += 2;
                        unit(out, (h * 16 + l) as u16)
                    }
                    _ if template => Ok(Esc::Invalid),
                    _ => self.err("Invalid hexadecimal escape sequence"),
                }
            }
            'u' => {
                let save = self.pos;
                match self.unicode_escape_body() {
                    Ok(cp) => {
                        push_code_point(out, cp);
                        Ok(Esc::Ok)
                    }
                    Err(_) if template => {
                        self.pos = save;
                        Ok(Esc::Invalid)
                    }
                    Err(e) => Err(e),
                }
            }
            '0' if !self.peek_byte().is_ascii_digit() => unit(out, 0),
            '0'..='7' => {
                if template {
                    return Ok(Esc::Invalid);
                }
                // Octal legado: até 3 dígitos, valor até 255.
                let mut v = ch as u32 - '0' as u32;
                let max_digits = if ch <= '3' { 2 } else { 1 };
                for _ in 0..max_digits {
                    let d = self.peek_byte();
                    if (b'0'..=b'7').contains(&d) {
                        v = v * 8 + (d - b'0') as u32;
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                out.push(v as u16);
                Ok(Esc::LegacyOctal)
            }
            '8' | '9' => {
                if template {
                    return Ok(Esc::Invalid);
                }
                push_utf16(out, ch);
                Ok(Esc::LegacyOctal)
            }
            c => {
                push_utf16(out, c);
                Ok(Esc::Ok)
            }
        }
    }

    // ----------------------------------------------------------- templates

    /// Lê um trecho de template a partir de `self.pos` (logo depois de
    /// `` ` `` ou de `}`), até `${` ou `` ` ``.
    fn template_chunk(&mut self) -> LResult<TplChunk> {
        let start = self.pos;
        let mut cooked: Vec<u16> = Vec::new();
        let mut valid = true;
        let mut raw = String::new();
        let mut seg = self.pos;
        loop {
            let Some(&c) = self.b.get(self.pos) else {
                return Err(self.error_at(start, "Unterminated template literal"));
            };
            match c {
                b'`' => {
                    let s = &self.src[seg..self.pos];
                    cooked.extend(s.encode_utf16());
                    raw.push_str(s);
                    self.pos += 1;
                    return Ok(TplChunk {
                        cooked: valid.then(|| cooked.into()),
                        raw: normalize_raw(&raw).into(),
                        tail: true,
                    });
                }
                b'$' if self.byte_at(self.pos + 1) == b'{' => {
                    let s = &self.src[seg..self.pos];
                    cooked.extend(s.encode_utf16());
                    raw.push_str(s);
                    self.pos += 2;
                    return Ok(TplChunk {
                        cooked: valid.then(|| cooked.into()),
                        raw: normalize_raw(&raw).into(),
                        tail: false,
                    });
                }
                b'\\' => {
                    let s = &self.src[seg..self.pos];
                    cooked.extend(s.encode_utf16());
                    raw.push_str(s);
                    let esc_start = self.pos;
                    self.pos += 1;
                    if self.escape(&mut cooked, true)? == Esc::Invalid {
                        valid = false;
                        // Pula o caractere seguinte para o raw ficar inteiro.
                        if let Some(ch) = self.peek_char() {
                            if self.pos == esc_start + 1 {
                                self.pos += ch.len_utf8();
                            }
                        }
                    }
                    raw.push_str(&self.src[esc_start..self.pos]);
                    seg = self.pos;
                }
                _ => self.pos += 1,
            }
        }
    }

    /// O parser viu `}` fechando `${...}`: relê como continuação do template.
    pub fn rescan_template_continuation(&mut self) -> LResult<TplChunk> {
        debug_assert_eq!(self.tok, Tok::P(P::RBrace));
        self.pos = self.start + 1;
        let chunk = self.template_chunk()?;
        self.end = self.pos;
        self.tok = Tok::Template(chunk.clone());
        Ok(chunk)
    }

    /// O parser viu `/` ou `/=` onde cabe uma expressão: relê como regex.
    pub fn rescan_regex(&mut self) -> LResult<()> {
        self.pos = self.start + 1;
        let mut in_class = false;
        loop {
            let Some(&c) = self.b.get(self.pos) else {
                return Err(self.error_at(self.start, "Invalid regular expression: missing /"));
            };
            if self.at_line_term() {
                return Err(self.error_at(self.start, "Invalid regular expression: missing /"));
            }
            match c {
                b'\\' => {
                    self.pos += 1;
                    if self.at_line_term() || self.pos >= self.b.len() {
                        return Err(
                            self.error_at(self.start, "Invalid regular expression: missing /")
                        );
                    }
                    let ch = self.peek_char().unwrap_or('\0');
                    self.pos += ch.len_utf8();
                }
                b'[' => {
                    in_class = true;
                    self.pos += 1;
                }
                b']' => {
                    in_class = false;
                    self.pos += 1;
                }
                b'/' if !in_class => break,
                _ => {
                    let ch = self.peek_char().unwrap_or('\0');
                    self.pos += ch.len_utf8().max(1);
                }
            }
        }
        let pattern = &self.src[self.start + 1..self.pos];
        self.pos += 1;
        let fstart = self.pos;
        while let Some(ch) = self.peek_char() {
            if is_id_part(ch) {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
        let flags = &self.src[fstart..self.pos];
        for (i, f) in flags.char_indices() {
            if !"dgimsuyv".contains(f) || flags[..i].contains(f) {
                return Err(self.error_at(fstart + i, "Invalid regular expression flags"));
            }
        }
        self.tok = Tok::Regex {
            pattern: pattern.into(),
            flags: flags.into(),
        };
        self.end = self.pos;
        Ok(())
    }

    /// Estado salvo para olhar à frente e voltar.
    pub fn save(&self) -> LexState {
        LexState {
            pos: self.pos,
            tok: self.tok.clone(),
            start: self.start,
            end: self.end,
            nl_before: self.nl_before,
            prev_end: self.prev_end,
        }
    }

    pub fn restore(&mut self, s: LexState) {
        self.pos = s.pos;
        self.tok = s.tok;
        self.start = s.start;
        self.end = s.end;
        self.nl_before = s.nl_before;
        self.prev_end = s.prev_end;
    }
}

pub struct LexState {
    pos: usize,
    tok: Tok,
    start: usize,
    end: usize,
    nl_before: bool,
    prev_end: usize,
}

#[derive(PartialEq, Eq)]
enum Esc {
    Ok,
    LegacyOctal,
    Invalid,
}

/// No raw de templates, CRLF e CR viram LF.
fn normalize_raw(s: &str) -> String {
    if s.contains('\r') {
        s.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        s.to_string()
    }
}

fn floor_char(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn parse_radix(digits: &str, radix: u32) -> f64 {
    // Até 2^53 é exato; acima, o arredondamento por soma é aceitável.
    if let Ok(v) = u64::from_str_radix(digits, radix) {
        return v as f64;
    }
    digits
        .chars()
        .filter_map(|c| c.to_digit(radix))
        .fold(0.0, |acc, d| acc * radix as f64 + d as f64)
}

/// Converte dígitos de uma base para decimal (BigInt de qualquer tamanho).
fn radix_to_decimal(digits: &str, radix: u32) -> String {
    // Número em base 10^9, menos significativo primeiro.
    let mut limbs: Vec<u64> = vec![0];
    for c in digits.chars() {
        let mut carry = c.to_digit(radix).unwrap_or(0) as u64;
        for l in limbs.iter_mut() {
            let v = *l * radix as u64 + carry;
            *l = v % 1_000_000_000;
            carry = v / 1_000_000_000;
        }
        while carry > 0 {
            limbs.push(carry % 1_000_000_000);
            carry /= 1_000_000_000;
        }
    }
    let mut s = limbs.last().copied().unwrap_or(0).to_string();
    for l in limbs.iter().rev().skip(1) {
        s.push_str(&format!("{l:09}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(src: &str) -> Vec<Tok> {
        let mut lx = Lexer::new(src);
        let mut out = Vec::new();
        loop {
            lx.next().unwrap();
            if lx.tok == Tok::Eof {
                break;
            }
            out.push(lx.tok.clone());
        }
        out
    }

    fn s16(s: &str) -> JsStr {
        s.encode_utf16().collect::<Vec<_>>().into()
    }

    #[test]
    fn numbers() {
        let t = toks("0 1.5 .5 1e3 1_000 0x1F 0o17 0b101 017 09 10n 0xffn 1E-2");
        let nums: Vec<_> = t
            .iter()
            .map(|t| match t {
                Tok::Num(n) => n.to_string(),
                Tok::BigInt(b) => format!("{b}n"),
                _ => "?".into(),
            })
            .collect();
        assert_eq!(
            nums,
            [
                "0", "1.5", "0.5", "1000", "1000", "31", "15", "5", "15", "9", "10n", "255n",
                "0.01"
            ]
        );
        assert!(Lexer::new("3in").next().is_err());
    }

    #[test]
    fn strings_and_escapes() {
        let t = toks(
            r#"'a\n\x41B\u{1F600}' "\uD800" "a\
b" '\101'"#,
        );
        let Tok::Str { value, .. } = &t[0] else {
            panic!()
        };
        assert_eq!(String::from_utf16(value).unwrap(), "a\nAB😀");
        assert_eq!(
            t[1],
            Tok::Str {
                value: vec![0xd800].into(),
                legacy_octal: false
            }
        );
        assert_eq!(
            t[2],
            Tok::Str {
                value: s16("ab"),
                legacy_octal: false
            }
        );
        assert_eq!(
            t[3],
            Tok::Str {
                value: s16("A"),
                legacy_octal: true
            }
        );
    }

    #[test]
    fn punctuators_and_comments() {
        let t = toks("a ?. b ?? c ??= d >>>= e ** f // x\n /* y */ g?.5:1 => ...");
        let p: Vec<_> = t
            .iter()
            .filter_map(|t| match t {
                Tok::P(p) => Some(*p),
                _ => None,
            })
            .collect();
        use P::*;
        assert_eq!(
            p,
            [
                QuestionDot,
                Nullish,
                NullishAssign,
                UShrAssign,
                StarStar,
                Question,
                Colon,
                Arrow,
                Ellipsis
            ]
        );
    }

    #[test]
    fn newline_flag_and_unicode_idents() {
        let mut lx = Lexer::new("a\n b /*\n*/ c \\u0061ção");
        lx.next().unwrap();
        assert!(!lx.nl_before);
        lx.next().unwrap();
        assert!(lx.nl_before);
        lx.next().unwrap();
        assert!(lx.nl_before);
        lx.next().unwrap();
        assert_eq!(
            lx.tok,
            Tok::Ident {
                name: "ação".into(),
                escaped: true
            }
        );
    }

    #[test]
    fn templates_and_regex() {
        let mut lx = Lexer::new("`a${x}b\\u{41}${y}`  /[/]+\\//gi");
        lx.next().unwrap();
        let Tok::Template(c) = &lx.tok else { panic!() };
        assert_eq!((&*c.raw, c.tail), ("a", false));
        lx.next().unwrap(); // x
        lx.next().unwrap(); // }
        let c = lx.rescan_template_continuation().unwrap();
        assert_eq!(c.cooked.as_deref(), Some(&s16("bA")[..]));
        assert_eq!(&*c.raw, "b\\u{41}");
        lx.next().unwrap(); // y
        lx.next().unwrap(); // }
        let c = lx.rescan_template_continuation().unwrap();
        assert!(c.tail);
        lx.next().unwrap();
        assert_eq!(lx.tok, Tok::P(P::Slash));
        lx.rescan_regex().unwrap();
        assert_eq!(
            lx.tok,
            Tok::Regex {
                pattern: "[/]+\\/".into(),
                flags: "gi".into()
            }
        );
    }

    #[test]
    fn bigint_hex_to_decimal() {
        assert_eq!(
            radix_to_decimal("ffffffffffffffffffff", 16),
            "1208925819614629174706175"
        );
    }
}
