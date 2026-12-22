//! Regras dos controles de formulário, sem DOM nem desenho: o que vale como
//! valor de `<input type="date">` e parentes, os limites (`min`, `max`,
//! `step`), a edição por partes (dia, mês, ano...) e as contas dos
//! seletores. O layout, o DOM e a janela usam as mesmas.

pub mod color;
pub mod draft;
pub mod number;
pub mod temporal;

pub use draft::{Clock, Draft, Part, Seg};
pub use temporal::{Kind, Limits};
