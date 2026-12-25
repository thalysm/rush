//! Arquivo feito pela própria página (`blob:`, `data:`) indo para Downloads.
//!
//! Os bytes só existem no processo da página, então vão por aqui, em pedaços.
//! O navegador escolhe a pasta, limpa o nome e decide se deixa.

use crate::wire::{Dec, Enc, Result};
use crate::{MAX_MIME, MAX_TEXT};

/// Bytes por mensagem.
pub const MAX_SAVE_CHUNK: usize = 8 << 20;
/// Bytes de um arquivo inteiro.
pub const MAX_SAVE: usize = 1 << 30;

#[derive(Clone, Debug, PartialEq)]
pub struct SaveChunk {
    /// O mesmo em todos os pedaços de um arquivo.
    pub id: u32,
    pub first: bool,
    pub last: bool,
    /// Atributo `download` (só conta no primeiro pedaço, como `mime`).
    pub filename: Option<String>,
    pub mime: String,
    pub data: Vec<u8>,
}

pub(crate) fn put(e: &mut Enc, c: &SaveChunk) {
    e.u32(c.id);
    e.bool(c.first);
    e.bool(c.last);
    e.opt_str(c.filename.as_deref());
    e.str(&c.mime);
    e.bytes(&c.data);
}

pub(crate) fn get(d: &mut Dec) -> Result<SaveChunk> {
    Ok(SaveChunk {
        id: d.u32()?,
        first: d.bool()?,
        last: d.bool()?,
        filename: d.opt_str(MAX_TEXT)?,
        mime: d.str(MAX_MIME)?,
        data: d.bytes(MAX_SAVE_CHUNK)?.to_vec(),
    })
}
