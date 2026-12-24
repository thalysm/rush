//! `alert()`, `confirm()` e `prompt()`, e o aviso de `beforeunload`.
//!
//! O script da página fica parado no renderer até a resposta. Quem desenha
//! o cartão, com a origem no título, é o navegador: daqui só sai o texto.

use crate::wire::{Dec, DecodeError, Enc, Result};

/// Texto de um diálogo, em bytes. O renderer corta antes de mandar.
pub const MAX_DIALOG_TEXT: usize = 8 << 10;
/// O que a pessoa digitou num `prompt()`, em bytes.
pub const MAX_DIALOG_INPUT: usize = 32 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DialogAsk {
    /// Volta na resposta.
    pub id: u32,
    /// Navegação (o `Commit`) do documento que pediu.
    pub nav: u64,
    pub kind: DialogKind,
    pub text: String,
    /// Valor inicial do campo de um `prompt()`.
    pub default: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DialogAnswer {
    pub id: u32,
    pub accept: bool,
    /// Só de um `prompt()` aceito.
    pub text: Option<String>,
}

pub(crate) fn put_ask(e: &mut Enc, a: &DialogAsk) {
    e.u32(a.id);
    e.u64(a.nav);
    e.u8(a.kind as u8);
    e.str(&a.text);
    e.str(&a.default);
}

pub(crate) fn get_ask(d: &mut Dec) -> Result<DialogAsk> {
    Ok(DialogAsk {
        id: d.u32()?,
        nav: d.u64()?,
        kind: match d.u8()? {
            0 => DialogKind::Alert,
            1 => DialogKind::Confirm,
            2 => DialogKind::Prompt,
            _ => return Err(DecodeError("diálogo desconhecido")),
        },
        text: d.str(MAX_DIALOG_TEXT)?,
        default: d.str(MAX_DIALOG_TEXT)?,
    })
}

pub(crate) fn put_answer(e: &mut Enc, a: &DialogAnswer) {
    e.u32(a.id);
    e.bool(a.accept);
    e.opt_str(a.text.as_deref());
}

pub(crate) fn get_answer(d: &mut Dec) -> Result<DialogAnswer> {
    Ok(DialogAnswer {
        id: d.u32()?,
        accept: d.bool()?,
        text: d.opt_str(MAX_DIALOG_INPUT)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToBrowser, ToRenderer};

    fn ask(text: String) -> DialogAsk {
        DialogAsk {
            id: 3,
            nav: 9,
            kind: DialogKind::Prompt,
            text,
            default: "Ana".into(),
        }
    }

    #[test]
    fn dialogs_go_and_come() {
        for m in [
            ToBrowser::Dialog(ask("Qual é o seu nome?\nCompleto".into())),
            ToBrowser::UnloadGuard { nav: 4, on: true },
            ToBrowser::BeforeUnloadDone { id: 7, block: true },
        ] {
            assert_eq!(ToBrowser::decode(&m.encode()[4..]).unwrap(), m);
        }
        for text in [None, Some(String::new()), Some("Bia".to_string())] {
            let m = ToRenderer::DialogDone(DialogAnswer {
                id: 3,
                accept: text.is_some(),
                text,
            });
            assert_eq!(ToRenderer::decode(&m.encode()[4..]).unwrap(), m);
        }
        let m = ToRenderer::BeforeUnload(7);
        assert_eq!(ToRenderer::decode(&m.encode()[4..]).unwrap(), m);
    }

    #[test]
    fn bad_dialogs_are_refused() {
        let long = ToBrowser::Dialog(ask("x".repeat(MAX_DIALOG_TEXT + 1)));
        assert!(ToBrowser::decode(&long.encode()[4..]).is_err());
        let mut kind = ToBrowser::Dialog(ask("oi".into())).encode();
        // Etiqueta (1), id (4) e navegação (8): o tipo vem em seguida.
        kind[4 + 13] = 3;
        assert!(ToBrowser::decode(&kind[4..]).is_err());
    }
}
