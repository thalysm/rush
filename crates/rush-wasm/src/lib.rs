//! WebAssembly do Rush, escrito do zero e sem dependências externas.
//!
//! Camadas:
//! - [`module`]: decodificador do binário (todas as seções, LEB128 com os
//!   limites do spec, nomes) → [`Module`] com os corpos já lidos em `Op`;
//! - `compile`: validador conforme a especificação (pilha de tipos, blocos,
//!   multi-valor, código inalcançável) que, no mesmo passe, traduz cada
//!   função para a forma interna de `ir` (operandos em slots do quadro,
//!   desvios resolvidos, imediatos já lidos);
//! - `exec`: interpretador dessa forma interna;
//! - [`runtime`]: loja, instâncias, memórias, tabelas, globais, tags,
//!   ligação de imports e a chamada de funções.
//!
//! Propostas cobertas: MVP, sign-extension, non-trapping float-to-int,
//! multi-value, globais mutáveis importadas/exportadas, bulk memory,
//! reference types, SIMD de 128 bits (com relaxed SIMD), tail calls e
//! exception handling (o novo, com `exnref`, e o legado `try`/`catch`).
//!
//! A API JavaScript (`WebAssembly.*`) fica no `rush-webapi`.

mod compile;
mod exec;
pub mod ir;
pub mod module;
mod reader;
pub mod runtime;
mod simd;
pub mod types;
mod validate;

use std::fmt;

pub use module::{decode, ExternKind, Module};
pub use runtime::{
    CompiledModule, Exn, Extern, Func, FuncKind, Global, Host, Instance, Memory, Store, Table, Tag,
    Val,
};
pub use types::*;

/// Erro de compilação: binário malformado ou módulo inválido.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Malformed(String),
    Invalid(String),
}

impl Error {
    pub fn malformed(msg: impl Into<String>) -> Error {
        Error::Malformed(msg.into())
    }

    pub fn invalid(msg: impl Into<String>) -> Error {
        Error::Invalid(msg.into())
    }

    pub fn message(&self) -> &str {
        match self {
            Error::Malformed(m) | Error::Invalid(m) => m,
        }
    }

    /// Acrescenta onde o erro aconteceu.
    pub fn context(self, ctx: String) -> Error {
        match self {
            Error::Malformed(m) => Error::Malformed(format!("{m} ({ctx})")),
            Error::Invalid(m) => Error::Invalid(format!("{m} ({ctx})")),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for Error {}

/// Interrupção da execução (as mensagens são as da especificação).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trap {
    Unreachable,
    MemoryOutOfBounds,
    TableOutOfBounds,
    UndefinedElement,
    UninitializedElement,
    IndirectCallTypeMismatch,
    IntegerOverflow,
    DivideByZero,
    InvalidConversion,
    StackOverflow,
    NullReference,
    /// Exceção wasm não capturada (referência `exnref`).
    Exception(u64),
    /// Exceção do embutidor atravessando o wasm (identificador dele).
    Host(u64),
    Message(String),
}

impl fmt::Display for Trap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Trap::Unreachable => "unreachable",
            Trap::MemoryOutOfBounds => "out of bounds memory access",
            Trap::TableOutOfBounds => "out of bounds table access",
            Trap::UndefinedElement => "undefined element",
            Trap::UninitializedElement => "uninitialized element",
            Trap::IndirectCallTypeMismatch => "indirect call type mismatch",
            Trap::IntegerOverflow => "integer overflow",
            Trap::DivideByZero => "integer divide by zero",
            Trap::InvalidConversion => "invalid conversion to integer",
            Trap::StackOverflow => "call stack exhausted",
            Trap::NullReference => "null reference",
            Trap::Exception(_) => "uncaught exception",
            Trap::Host(_) => "host exception",
            Trap::Message(m) => m,
        };
        f.write_str(s)
    }
}

impl std::error::Error for Trap {}

/// Decodifica e valida um binário (o `WebAssembly.validate`).
pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    CompiledModule::new(bytes).map(|_| ())
}

#[cfg(test)]
mod tests;
