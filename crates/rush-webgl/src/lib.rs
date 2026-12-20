//! WebGL 1 e 2 do motor Rush (ADR 0013).
//!
//! Tudo próprio e sem dependências externas: o compilador de GLSL ES
//! (`glsl`), o estado do contexto com a validação da especificação
//! (`context`), as texturas (`tex`) e o rasterizador por CPU (`draw`). O lado
//! JS (`rush-webapi`) só traduz chamadas em comandos para [`Context`].
//!
//! O código do pipeline anda em pistas (`for l in 0..LANES`) e componentes
//! (`for k in 0..4`) de propósito: índices explícitos deixam o compilador
//! vetorizar e espelham a especificação, por isso os lints abaixo.
#![allow(
    clippy::needless_range_loop,
    clippy::manual_memcpy,
    clippy::too_many_arguments,
    clippy::type_complexity
)]

pub mod consts;
pub mod context;
pub mod draw;
pub mod glsl;
pub mod ops;
pub mod tex;

pub use context::{Arg, Attrs, Context, Ret};
pub use ops::{Op, OP_NAMES};
