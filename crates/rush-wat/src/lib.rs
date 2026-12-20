//! Parser do formato de texto do WebAssembly (WAT) e do formato de script
//! `.wast` da suíte oficial, com codificação direta para o binário `.wasm`.
//!
//! O crate não valida semântica: tipos e índices fora do intervalo são
//! codificados como vierem, para que o validador do `rush-wasm` os rejeite.
//! Só é erro aqui o que é malformado no texto (token inválido, identificador
//! `$x` não declarado, literal fora do intervalo do tipo, sintaxe errada,
//! import depois de definição etc.).
//!
//! Organização:
//! - [`lexer`]: tokens, comentários, anotações e strings;
//! - [`num`]: literais inteiros e de ponto flutuante (arredondamento correto);
//! - [`module`]: campos do módulo, tipos e montagem das seções;
//! - [`instr`]: tabela de instruções e corpo das funções (planas e dobradas);
//! - [`wast`]: comandos de script da suíte oficial.

mod encode;
mod instr;
mod lexer;
mod module;
mod num;
mod parser;
pub mod wast;

use std::fmt;

/// Erro de texto malformado, com a posição (linha e coluna a partir de 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub line: u32,
    pub col: u32,
    pub message: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.col, self.message)
    }
}

impl std::error::Error for Error {}

/// Lê um módulo em texto — `(module ...)` ou campos soltos, sem o
/// `(module)` em volta — e devolve o binário `.wasm` correspondente.
pub fn parse_module(text: &str) -> Result<Vec<u8>, Error> {
    let toks = lexer::lex(text)?;
    let mut p = parser::Parser::new(&toks);
    if p.is_lparen_kw("module") {
        p.bump();
        p.bump();
        let id = p.opt_id()?;
        let bytes = if p.eat_kw("binary") {
            let mut out = Vec::new();
            while let Some(s) = p.opt_string() {
                out.extend_from_slice(&s);
            }
            out
        } else if p.eat_kw("quote") {
            let mut src = Vec::new();
            while let Some(s) = p.opt_string() {
                src.extend_from_slice(&s);
                src.push(b' ');
            }
            parse_module(&wast::quote_text(&src))?
        } else {
            let start = p.pos();
            let end = p.matching_end(start)?;
            let bytes = module::encode(&toks[start..end], id)?;
            p.set_pos(end);
            bytes
        };
        p.expect_rparen()?;
        if !p.eof() {
            return Err(p.err("unexpected token after module"));
        }
        Ok(bytes)
    } else {
        module::encode(&toks, None)
    }
}

#[cfg(test)]
mod tests;
