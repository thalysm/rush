//! Leitor de PDF: estrutura do arquivo, filtros, cifra, fontes, cores,
//! imagens e o desenho das páginas (sobre o `Context2D` do `rush-canvas`),
//! mais o texto posicionado, os links e o sumário.
//!
//! O arquivo é tratado como hostil: tudo que ele declara (tamanhos,
//! contagens, referências) tem teto, a recursão tem limite e cada página
//! tem prazo. Roda no renderer isolado, sem acesso a disco nem rede; as
//! fontes do sistema e a cifra chegam por portas ([`Fonts`], [`Crypto`]).

mod ccitt;
mod color;
mod crypt;
mod doc;
mod file;
mod filter;
mod font;
mod func;
mod image;
mod interp;
mod jbig2;
mod jpeg;
mod jpx;
mod mq;
mod obj;
mod shading;
mod text;

pub use crypt::Crypto;
pub use doc::{Dest, Document, Info, Link, Outline, Rendered};
pub use file::OpenError;
pub use font::{Fonts, NoFonts};
pub use text::{At, Run, Sep};
