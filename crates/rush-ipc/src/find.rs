//! Localizar na página (`Ctrl+F`): a barra é do navegador, a busca é do
//! processo da página.

use crate::wire::{Dec, DecodeError, Enc, Result};

/// O que se procura.
pub const MAX_FIND_QUERY: usize = 4096;
/// Marcas na barra de rolagem.
pub const MAX_FIND_MARKS: usize = 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum FindCmd {
    /// A barra abriu: a página manda o que está selecionado, se servir.
    Open,
    /// Fechou: a ocorrência atual fica selecionada.
    Close,
    Query {
        query: String,
        forward: bool,
        /// Vai para a próxima (ou a anterior) em vez de buscar de novo.
        step: bool,
        /// Diferencia maiúsculas.
        case: bool,
        /// Só palavras inteiras.
        word: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum FindNote {
    /// Texto selecionado na página, para começar a busca por ele.
    Seed(String),
    Count {
        /// A ocorrência mostrada, a partir de 1 (0: nenhuma).
        current: u32,
        total: u32,
        /// Alturas das ocorrências no documento, de 0 a 65535, em ordem.
        marks: Vec<u16>,
    },
}

pub(crate) fn put_cmd(e: &mut Enc, c: &FindCmd) {
    match c {
        FindCmd::Open => e.u8(0),
        FindCmd::Close => e.u8(1),
        FindCmd::Query {
            query,
            forward,
            step,
            case,
            word,
        } => {
            e.u8(2);
            e.str(query);
            e.bool(*forward);
            e.bool(*step);
            e.bool(*case);
            e.bool(*word);
        }
    }
}

pub(crate) fn get_cmd(d: &mut Dec) -> Result<FindCmd> {
    Ok(match d.u8()? {
        0 => FindCmd::Open,
        1 => FindCmd::Close,
        2 => FindCmd::Query {
            query: d.str(MAX_FIND_QUERY)?,
            forward: d.bool()?,
            step: d.bool()?,
            case: d.bool()?,
            word: d.bool()?,
        },
        _ => return Err(DecodeError("comando de busca desconhecido")),
    })
}

pub(crate) fn put_note(e: &mut Enc, n: &FindNote) {
    match n {
        FindNote::Seed(s) => {
            e.u8(0);
            e.str(s);
        }
        FindNote::Count {
            current,
            total,
            marks,
        } => {
            e.u8(1);
            e.u32(*current);
            e.u32(*total);
            e.u32(marks.len() as u32);
            marks.iter().for_each(|m| e.u16(*m));
        }
    }
}

pub(crate) fn get_note(d: &mut Dec) -> Result<FindNote> {
    Ok(match d.u8()? {
        0 => FindNote::Seed(d.str(MAX_FIND_QUERY)?),
        1 => {
            let (current, total) = (d.u32()?, d.u32()?);
            if current > total {
                return Err(DecodeError("ocorrência fora da contagem"));
            }
            let n = d.count(MAX_FIND_MARKS, 2)?;
            FindNote::Count {
                current,
                total,
                marks: (0..n).map(|_| d.u16()).collect::<Result<_>>()?,
            }
        }
        _ => return Err(DecodeError("resposta de busca desconhecida")),
    })
}
