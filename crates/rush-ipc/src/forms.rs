//! O que a pessoa preencheu na página, para "voltar" devolver. Fica só na
//! memória do navegador, com a entrada do histórico; senhas e campos com
//! `autocomplete="off"` nunca saem do processo da página.

use crate::wire::{Dec, DecodeError, Enc, Result};

pub const MAX_FORM_FIELDS: usize = 2048;
/// Tipo, nome e ordem de um campo.
pub const MAX_FORM_KEY: usize = 512;
/// Soma dos valores de uma página.
pub const MAX_FORM_BYTES: usize = 1 << 20;

/// Os campos que mudaram: (qual é, valor).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormState(pub Vec<(String, String)>);

impl FormState {
    pub(crate) fn put(&self, e: &mut Enc) {
        e.u32(self.0.len() as u32);
        for (k, v) in &self.0 {
            e.str(k);
            e.str(v);
        }
    }

    pub(crate) fn get(d: &mut Dec) -> Result<FormState> {
        let n = d.count(MAX_FORM_FIELDS, 8)?;
        let mut out = Vec::with_capacity(n);
        let mut left = MAX_FORM_BYTES;
        for _ in 0..n {
            let k = d.str(MAX_FORM_KEY)?;
            let v = d.str(left)?;
            left = left
                .checked_sub(v.len())
                .ok_or(DecodeError("formulário grande demais"))?;
            out.push((k, v));
        }
        Ok(FormState(out))
    }
}
