//! Cursor sobre a lista de tokens, com as consultas comuns ao parser de
//! módulo e ao de script.

use crate::lexer::{Tok, Token};
use crate::Error;

pub(crate) struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    pub(crate) fn new(toks: &'a [Token]) -> Self {
        Parser { toks, pos: 0 }
    }

    pub(crate) fn pos(&self) -> usize {
        self.pos
    }

    pub(crate) fn set_pos(&mut self, pos: usize) {
        self.pos = pos;
    }

    pub(crate) fn eof(&self) -> bool {
        self.pos >= self.toks.len()
    }

    pub(crate) fn peek(&self) -> Option<&'a Tok> {
        self.toks.get(self.pos).map(|t| &t.tok)
    }

    pub(crate) fn peek_at(&self, k: usize) -> Option<&'a Tok> {
        self.toks.get(self.pos + k).map(|t| &t.tok)
    }

    pub(crate) fn bump(&mut self) {
        self.pos += 1;
    }

    /// Linha do token atual (ou do último, no fim).
    pub(crate) fn line(&self) -> u32 {
        self.toks
            .get(self.pos)
            .or(self.toks.last())
            .map_or(1, |t| t.line)
    }

    pub(crate) fn err(&self, msg: impl Into<String>) -> Error {
        let (line, col) = match self.toks.get(self.pos).or(self.toks.last()) {
            Some(t) => (t.line, t.col),
            None => (1, 1),
        };
        Error {
            line,
            col,
            message: msg.into(),
        }
    }

    /// Erro de token inesperado, descrevendo o que veio.
    pub(crate) fn unexpected(&self) -> Error {
        match self.peek() {
            None => self.err("unexpected end of input"),
            Some(Tok::Atom(a)) => self.err(format!("unexpected token `{a}`")),
            Some(Tok::Reserved(a)) => self.err(format!("unknown operator `{a}`")),
            Some(Tok::Id(a)) => self.err(format!("unexpected token `${a}`")),
            Some(Tok::Str(_)) => self.err("unexpected token (string)"),
            Some(Tok::LParen) => self.err("unexpected token `(`"),
            Some(Tok::RParen) => self.err("unexpected token `)`"),
        }
    }

    pub(crate) fn is_lparen(&self) -> bool {
        matches!(self.peek(), Some(Tok::LParen))
    }

    pub(crate) fn is_rparen(&self) -> bool {
        matches!(self.peek(), Some(Tok::RParen))
    }

    /// `(` seguido da palavra `kw`?
    pub(crate) fn is_lparen_kw(&self, kw: &str) -> bool {
        self.is_lparen() && matches!(self.peek_at(1), Some(Tok::Atom(a)) if a == kw)
    }

    /// Palavra depois do `(` atual, se houver.
    pub(crate) fn lparen_kw(&self) -> Option<&'a str> {
        if !self.is_lparen() {
            return None;
        }
        match self.peek_at(1) {
            Some(Tok::Atom(a)) => Some(a),
            _ => None,
        }
    }

    pub(crate) fn expect_lparen(&mut self) -> Result<(), Error> {
        if self.is_lparen() {
            self.bump();
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    pub(crate) fn expect_rparen(&mut self) -> Result<(), Error> {
        if self.is_rparen() {
            self.bump();
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    /// Palavra atual, sem consumir.
    pub(crate) fn atom(&self) -> Option<&'a str> {
        match self.peek() {
            Some(Tok::Atom(a)) => Some(a),
            _ => None,
        }
    }

    pub(crate) fn is_kw(&self, kw: &str) -> bool {
        self.atom() == Some(kw)
    }

    pub(crate) fn eat_kw(&mut self, kw: &str) -> bool {
        if self.is_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }

    pub(crate) fn expect_kw(&mut self, kw: &str) -> Result<(), Error> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    /// Consome uma palavra qualquer.
    pub(crate) fn expect_atom(&mut self) -> Result<&'a str, Error> {
        match self.atom() {
            Some(a) => {
                self.bump();
                Ok(a)
            }
            None => Err(self.unexpected()),
        }
    }

    pub(crate) fn opt_id(&mut self) -> Result<Option<String>, Error> {
        match self.peek() {
            Some(Tok::Id(s)) => {
                self.bump();
                Ok(Some(s.clone()))
            }
            Some(Tok::Reserved(_)) => Err(self.unexpected()),
            _ => Ok(None),
        }
    }

    pub(crate) fn opt_string(&mut self) -> Option<Vec<u8>> {
        match self.peek() {
            Some(Tok::Str(s)) => {
                self.bump();
                Some(s.clone())
            }
            _ => None,
        }
    }

    pub(crate) fn expect_string(&mut self) -> Result<Vec<u8>, Error> {
        self.opt_string().ok_or_else(|| self.unexpected())
    }

    /// String que precisa ser UTF-8 válido (nomes de import/export).
    pub(crate) fn expect_name(&mut self) -> Result<String, Error> {
        let s = self.expect_string()?;
        String::from_utf8(s).map_err(|_| {
            let mut e = self.err("malformed UTF-8 encoding");
            if self.pos > 0 {
                let t = &self.toks[self.pos - 1];
                e.line = t.line;
                e.col = t.col;
            }
            e
        })
    }

    /// Índice do `)` que fecha o `(` em `open` — devolve a posição do `)`.
    /// Se `open` não for `(`, devolve o fim da lista de campos até o `)`
    /// que fecha o nível atual (usado para delimitar corpos de módulo).
    pub(crate) fn matching_end(&self, open: usize) -> Result<usize, Error> {
        let mut depth = 0usize;
        let mut i = open;
        while i < self.toks.len() {
            match self.toks[i].tok {
                Tok::LParen => depth += 1,
                Tok::RParen => {
                    if depth == 0 {
                        return Ok(i);
                    }
                    depth -= 1;
                }
                _ => {}
            }
            i += 1;
        }
        Err(Error {
            line: self.toks.last().map_or(1, |t| t.line),
            col: self.toks.last().map_or(1, |t| t.col),
            message: "unclosed parenthesis".into(),
        })
    }

    /// Pula um S-expression inteiro começando no `(` atual.
    pub(crate) fn skip_sexpr(&mut self) -> Result<(), Error> {
        self.expect_lparen()?;
        let end = self.matching_end(self.pos)?;
        self.pos = end + 1;
        Ok(())
    }
}
