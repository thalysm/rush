//! Motor JavaScript do Rush, escrito do zero (ver docs/adr/0004).
//!
//! Camadas:
//! - [`lexer`], [`parser`], [`ast`]: ECMAScript 2024 completo → AST;
//! - `compiler`: AST → bytecode compacto (`Op` de 8 bytes), com análise de
//!   escopo (variáveis em registradores ou em ambientes no heap), TDZ e
//!   compilação preguiçosa de funções internas;
//! - `vm`: interpretador de pilha com frames num `Vec` (JS → JS não recursa
//!   no Rust), caches inline de propriedade e exceções;
//! - `heap`: arenas com alças `Copy`, shapes (classes ocultas) com
//!   dicionário de reserva e coletor mark-sweep preciso;
//! - `builtins`: biblioteca padrão.
//!
//! A API pública é o [`Runtime`].

pub mod ast;
mod bigint;
pub mod breathe;
mod builtins;
mod bytecode;
mod code_cache;
mod compiler;
pub mod embed;
mod heap;
pub mod intl_host;
pub mod lexer;
mod numconv;
pub mod parser;
pub mod perf;
mod regexp;
mod string;
pub mod tz;
mod unicode;
pub mod value;
// As conversões seguem os nomes da especificação (ToNumber, ToString...) e
// precisam de `&mut self` (podem alocar e chamar código JS).
#[allow(clippy::wrong_self_convention)]
mod vm;

pub use lexer::SyntaxError;
pub use parser::{parse_module, parse_script};
pub use value::{ObjRef, Value};
pub use vm::debug::{
    DebugFrame, DebugScope, PauseHook, PauseOn, PauseReason, Resume, ScopeKind, ScriptSource,
};
pub use vm::module::{resolve_specifier, ModuleLoader};
pub use vm::{
    set_stack_budget, CompileStats, ConsoleHook, ConsoleLevel, HeapStats, JsError, NativeFn,
    RealmId, Root, Runtime, MAX_REALMS, VALUE_SIZE,
};
