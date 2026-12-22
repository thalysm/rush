//! Cofre do perfil: senhas dos sites, sites onde não perguntar e endereços.
//!
//! O arquivo é um só e vai cifrado inteiro (nem os sites aparecem): uma
//! chave aleatória de 256 bits embrulhada pela DPAPI do usuário do Windows e
//! o conteúdo em AES-256-GCM, tudo pelo sistema (`rush_sys::secret`). O que
//! isso protege, e o que não protege, está no ADR 0017.
//!
//! - [`Vault`]: abre, consulta e muda; cada mudança grava antes de valer.
//! - [`origin_of`]: a origem (esquema, host e porta) que amarra uma senha a
//!   um site. A comparação é de texto igual, sem sufixo nem domínio-mãe.
//! - [`csv`]: importar e exportar senhas em CSV.
//! - [`generate`]: gerador de senhas.
//!
//! Este crate só roda no processo do navegador; o processo da página nunca
//! vê o cofre.

pub mod csv;
mod generate;
mod model;
mod origin;
mod store;
mod wire;

pub use generate::{generate, strength_ok};
pub use model::{Address, Login, Secret};
pub use origin::{display_origin, is_https, origin_of};
pub use store::{Health, ImportReport, Offer, Vault, MAX_LOGINS};

/// Tetos do que entra no cofre (o que vem da página é conferido antes).
pub const MAX_USER: usize = 512;
pub const MAX_PASSWORD: usize = 4096;
pub const MAX_NOTE: usize = 4096;
pub const MAX_ADDRESS_FIELD: usize = 256;
