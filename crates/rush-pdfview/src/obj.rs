//! Objetos do PDF e o leitor léxico (arquivo e fluxos de conteúdo).

use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

/// Aninhamento máximo de listas e dicionários.
const MAX_NEST: u32 = 64;
/// Itens de uma lista ou dicionário.
const MAX_ITEMS: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Id {
    pub num: u32,
    pub gen: u16,
}

#[derive(Clone, PartialEq, Default)]
pub enum Obj {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Str(Rc<[u8]>),
    Name(Rc<str>),
    Array(Rc<Vec<Obj>>),
    Dict(Rc<Dict>),
    Stream(Rc<Stream>),
    Ref(Id),
}

/// Fluxo: o dicionário e onde estão os bytes crus (já sem a cifra, se
/// `data` é próprio).
#[derive(Clone, PartialEq)]
pub struct Stream {
    pub dict: Dict,
    pub data: Bytes,
}

/// Trecho de um buffer dividido (o arquivo, ou um fluxo já decifrado).
#[derive(Clone, PartialEq, Default)]
pub struct Bytes {
    buf: Arc<Vec<u8>>,
    from: usize,
    to: usize,
}

impl Bytes {
    pub fn slice(buf: &Arc<Vec<u8>>, from: usize, to: usize) -> Bytes {
        let to = to.min(buf.len());
        Bytes {
            buf: Arc::clone(buf),
            from: from.min(to),
            to,
        }
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(v: Vec<u8>) -> Bytes {
        let to = v.len();
        Bytes {
            buf: Arc::new(v),
            from: 0,
            to,
        }
    }
}

impl std::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.buf[self.from..self.to]
    }
}

#[derive(Clone, PartialEq, Default)]
pub struct Dict(pub Vec<(Rc<str>, Obj)>);

impl fmt::Debug for Obj {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Obj::Null => f.write_str("null"),
            Obj::Bool(b) => write!(f, "{b}"),
            Obj::Int(n) => write!(f, "{n}"),
            Obj::Real(n) => write!(f, "{n}"),
            Obj::Str(s) => write!(f, "({})", String::from_utf8_lossy(s)),
            Obj::Name(n) => write!(f, "/{n}"),
            Obj::Array(a) => a.fmt(f),
            Obj::Dict(d) => d.fmt(f),
            Obj::Stream(s) => write!(f, "{:?} stream[{}]", s.dict, s.data.len()),
            Obj::Ref(i) => write!(f, "{} {} R", i.num, i.gen),
        }
    }
}

impl fmt::Debug for Dict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<<")?;
        for (k, v) in &self.0 {
            write!(f, "/{k} {v:?} ")?;
        }
        f.write_str(">>")
    }
}

impl Dict {
    /// Valor cru (pode ser referência).
    pub fn get(&self, key: &str) -> Option<&Obj> {
        self.0.iter().find(|(k, _)| &**k == key).map(|p| &p.1)
    }

    pub fn set(&mut self, key: &str, v: Obj) {
        match self.0.iter_mut().find(|(k, _)| &**k == key) {
            Some(p) => p.1 = v,
            None => self.0.push((key.into(), v)),
        }
    }

    pub fn name(&self, key: &str) -> Option<&str> {
        self.get(key)?.name()
    }

    pub fn int(&self, key: &str) -> Option<i64> {
        self.get(key)?.int()
    }
}

impl Obj {
    pub fn num(&self) -> Option<f64> {
        match self {
            Obj::Int(n) => Some(*n as f64),
            Obj::Real(n) => Some(*n),
            _ => None,
        }
    }

    pub fn f32(&self) -> Option<f32> {
        self.num().map(|n| n as f32)
    }

    pub fn int(&self) -> Option<i64> {
        match self {
            Obj::Int(n) => Some(*n),
            Obj::Real(n) if n.is_finite() => Some(*n as i64),
            _ => None,
        }
    }

    pub fn bool(&self) -> Option<bool> {
        match self {
            Obj::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Obj::Name(n) => Some(n),
            _ => None,
        }
    }

    pub fn str(&self) -> Option<&[u8]> {
        match self {
            Obj::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn array(&self) -> Option<&[Obj]> {
        match self {
            Obj::Array(a) => Some(a),
            _ => None,
        }
    }

    /// Dicionário (o do fluxo também vale).
    pub fn dict(&self) -> Option<&Dict> {
        match self {
            Obj::Dict(d) => Some(d),
            Obj::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }

    pub fn stream(&self) -> Option<&Rc<Stream>> {
        match self {
            Obj::Stream(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Obj::Null)
    }
}

pub fn is_space(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

pub fn is_delim(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

fn regular(b: u8) -> bool {
    !is_space(b) && !is_delim(b)
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Obj(Obj),
    /// Palavra solta: operador, `obj`, `R`, `stream`...
    Word(Rc<str>),
    ArrayOpen,
    ArrayClose,
    DictOpen,
    DictClose,
    /// `{` e `}` das funções PostScript.
    BraceOpen,
    BraceClose,
}

pub struct Lexer<'a> {
    pub d: &'a [u8],
    pub at: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(d: &'a [u8], at: usize) -> Lexer<'a> {
        Lexer { d, at }
    }

    pub fn peek(&self) -> Option<u8> {
        self.d.get(self.at).copied()
    }

    pub fn skip_space(&mut self) {
        while let Some(b) = self.peek() {
            if b == b'%' {
                while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
                    self.at += 1;
                }
            } else if is_space(b) {
                self.at += 1;
            } else {
                break;
            }
        }
    }

    pub fn token(&mut self) -> Option<Token> {
        self.skip_space();
        let b = self.peek()?;
        self.at += 1;
        Some(match b {
            b'[' => Token::ArrayOpen,
            b']' => Token::ArrayClose,
            b'{' => Token::BraceOpen,
            b'}' => Token::BraceClose,
            b'(' => Token::Obj(Obj::Str(self.string().into())),
            b'/' => Token::Obj(Obj::Name(self.name().into())),
            b'<' if self.peek() == Some(b'<') => {
                self.at += 1;
                Token::DictOpen
            }
            b'<' => Token::Obj(Obj::Str(self.hex_string().into())),
            b'>' => {
                if self.peek() == Some(b'>') {
                    self.at += 1;
                }
                Token::DictClose
            }
            b')' => return self.token(),
            _ => {
                let from = self.at - 1;
                while self.peek().is_some_and(regular) {
                    self.at += 1;
                }
                let w = &self.d[from..self.at];
                if matches!(b, b'0'..=b'9' | b'+' | b'-' | b'.') {
                    if let Some(n) = number(w) {
                        return Some(Token::Obj(n));
                    }
                }
                match w {
                    b"true" => Token::Obj(Obj::Bool(true)),
                    b"false" => Token::Obj(Obj::Bool(false)),
                    b"null" => Token::Obj(Obj::Null),
                    _ => Token::Word(String::from_utf8_lossy(&w[..w.len().min(128)]).into()),
                }
            }
        })
    }

    fn name(&mut self) -> String {
        let mut out = Vec::new();
        while let Some(b) = self.peek().filter(|b| regular(*b)) {
            self.at += 1;
            if b == b'#' {
                let h = self.d.get(self.at).copied().and_then(hex);
                let l = self.d.get(self.at + 1).copied().and_then(hex);
                if let (Some(h), Some(l)) = (h, l) {
                    out.push(h << 4 | l);
                    self.at += 2;
                    continue;
                }
            }
            out.push(b);
        }
        match String::from_utf8(out) {
            Ok(s) => s,
            Err(e) => e.into_bytes().iter().map(|b| *b as char).collect(),
        }
    }

    fn string(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut depth = 1;
        while let Some(b) = self.peek() {
            self.at += 1;
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                b'\\' => {
                    let Some(c) = self.peek() else { break };
                    self.at += 1;
                    match c {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'0'..=b'7' => {
                            let mut v = (c - b'0') as u32;
                            for _ in 0..2 {
                                match self.peek() {
                                    Some(d @ b'0'..=b'7') => {
                                        v = v * 8 + (d - b'0') as u32;
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.at += 1;
                            }
                        }
                        b'\n' => {}
                        c => out.push(c),
                    }
                    continue;
                }
                b'\r' => {
                    if self.peek() == Some(b'\n') {
                        self.at += 1;
                    }
                    out.push(b'\n');
                    continue;
                }
                _ => {}
            }
            out.push(b);
        }
        out
    }

    fn hex_string(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut half = None;
        while let Some(b) = self.peek() {
            self.at += 1;
            if b == b'>' {
                break;
            }
            let Some(v) = hex(b) else { continue };
            half = match half {
                None => Some(v),
                Some(h) => {
                    out.push(h << 4 | v);
                    None
                }
            };
        }
        if let Some(h) = half {
            out.push(h << 4);
        }
        out
    }

    /// Próximo objeto. `None` no fim ou se o que vem não é um objeto (a
    /// posição volta para antes dele).
    pub fn object(&mut self) -> Option<Obj> {
        self.object_at(0)
    }

    fn object_at(&mut self, depth: u32) -> Option<Obj> {
        let start = self.at;
        let t = self.token()?;
        self.finish(t, depth).or_else(|| {
            self.at = start;
            None
        })
    }

    /// Como [`finish`](Self::finish), para fluxos de conteúdo: ali não há
    /// referências, e procurar por `R` depois de cada número custa caro.
    pub fn finish_plain(&mut self, t: Token) -> Option<Obj> {
        match t {
            Token::Obj(o) => Some(o),
            t => self.finish(t, 0),
        }
    }

    /// Objeto que começa no símbolo já lido.
    pub fn finish(&mut self, t: Token, depth: u32) -> Option<Obj> {
        if depth > MAX_NEST {
            return None;
        }
        match t {
            Token::Obj(Obj::Int(n)) => {
                // `12 0 R`?
                let after = self.at;
                if (0..=u32::MAX as i64).contains(&n) {
                    if let Some(Token::Obj(Obj::Int(g @ 0..=65535))) = self.token() {
                        self.skip_space();
                        if self.peek() == Some(b'R')
                            && !self.d.get(self.at + 1).copied().is_some_and(regular)
                        {
                            self.at += 1;
                            return Some(Obj::Ref(Id {
                                num: n as u32,
                                gen: g as u16,
                            }));
                        }
                    }
                    self.at = after;
                }
                Some(Obj::Int(n))
            }
            Token::Obj(o) => Some(o),
            Token::ArrayOpen => {
                let mut v = Vec::new();
                loop {
                    let back = self.at;
                    match self.token() {
                        None | Some(Token::ArrayClose) => break,
                        // Lista que nunca fecha: devolve o que há.
                        Some(Token::DictClose) => {
                            self.at = back;
                            break;
                        }
                        Some(Token::Word(w)) if matches!(&*w, "endobj" | "obj" | "stream") => {
                            self.at = back;
                            break;
                        }
                        Some(t) => {
                            if let Some(o) = self.finish(t, depth + 1) {
                                v.push(o);
                            }
                        }
                    }
                    if v.len() > MAX_ITEMS {
                        return None;
                    }
                }
                Some(Obj::Array(Rc::new(v)))
            }
            Token::DictOpen => {
                let mut d = Dict::default();
                loop {
                    let back = self.at;
                    match self.token() {
                        None | Some(Token::DictClose) => break,
                        Some(Token::Word(w)) if matches!(&*w, "endobj" | "stream" | "obj") => {
                            self.at = back;
                            break;
                        }
                        Some(Token::Obj(Obj::Name(k))) => {
                            let back = self.at;
                            match self.token() {
                                None => break,
                                Some(Token::DictClose) => break,
                                Some(t) => match self.finish(t, depth + 1) {
                                    Some(v) => d.0.push((k, v)),
                                    None => self.at = back.max(self.at),
                                },
                            }
                        }
                        Some(_) => {}
                    }
                    if d.0.len() > MAX_ITEMS / 16 {
                        return None;
                    }
                }
                Some(Obj::Dict(Rc::new(d)))
            }
            _ => None,
        }
    }
}

/// Número do PDF (sem expoente). Aceita os defeitos comuns (`--5`, `1.2.3`, `5-3`).
fn number(w: &[u8]) -> Option<Obj> {
    let mut i = 0;
    let mut neg = false;
    while i < w.len() && matches!(w[i], b'+' | b'-') {
        neg |= w[i] == b'-';
        i += 1;
    }
    let (mut int, mut frac, mut scale) = (0f64, 0f64, 1f64);
    let (mut dot, mut digits) = (false, 0);
    for &b in &w[i..] {
        match b {
            b'0'..=b'9' => {
                digits += 1;
                let v = (b - b'0') as f64;
                if dot {
                    if scale < 1e15 {
                        frac = frac * 10.0 + v;
                        scale *= 10.0;
                    }
                } else {
                    int = int * 10.0 + v;
                }
            }
            b'.' if !dot => dot = true,
            b'.' | b'-' => break,
            _ => return None,
        }
    }
    if digits == 0 && !dot {
        return None;
    }
    let v = int + frac / scale;
    let v = if neg { -v } else { v };
    if dot || v.abs() > 9e15 {
        Some(Obj::Real(v.clamp(-1e30, 1e30)))
    } else {
        Some(Obj::Int(v as i64))
    }
}

/// Texto de uma string do PDF (UTF-16BE/LE ou UTF-8 com marca; senão
/// PDFDocEncoding).
pub fn text(s: &[u8]) -> String {
    let utf16 = |s: &[u8], be: bool| -> String {
        let u: Vec<u16> = s
            .chunks_exact(2)
            .map(|c| {
                if be {
                    u16::from_be_bytes([c[0], c[1]])
                } else {
                    u16::from_le_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&u)
    };
    let t = match s {
        [0xfe, 0xff, r @ ..] => utf16(r, true),
        [0xff, 0xfe, r @ ..] => utf16(r, false),
        [0xef, 0xbb, 0xbf, r @ ..] => String::from_utf8_lossy(r).into_owned(),
        _ => s.iter().map(|b| pdf_doc(*b)).collect(),
    };
    t.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect()
}

fn pdf_doc(b: u8) -> char {
    const HI: [char; 33] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚',
        '™', 'ﬁ', 'ﬂ', 'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', '\u{fffd}', '€',
    ];
    const LO: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    match b {
        0x18..=0x1f => LO[(b - 0x18) as usize],
        0x80..=0xa0 => HI[(b - 0x80) as usize],
        b'\r' => '\n',
        b => b as char,
    }
}
