//! Corretor ortográfico: a página manda os textos do campo em foco e o
//! navegador, que é quem fala com o corretor do Windows, devolve os trechos
//! errados. Nada sai do computador.

use crate::wire::{Dec, DecodeError, Enc, Result};

/// Textos de um pedido.
pub const MAX_SPELL_ITEMS: usize = 64;
/// Bytes de um texto (o campo maior é conferido em volta do cursor).
pub const MAX_SPELL_TEXT: usize = 64 << 10;
/// Trechos errados num texto.
const MAX_BAD: usize = 8 << 10;
/// Bytes de uma palavra do menu.
pub const MAX_SPELL_WORD: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct SpellAsk {
    /// Volta na resposta.
    pub id: u32,
    pub items: Vec<SpellText>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpellText {
    /// `lang` da página para o texto; vazio se ela não diz.
    pub lang: String,
    /// O `lang` é do próprio trecho, e não do documento inteiro: vale só ele.
    pub own: bool,
    pub text: String,
}

/// Os trechos errados de cada texto, em caracteres. `id` 0: as regras
/// mudaram (dicionário, idiomas) e tudo deve ser conferido de novo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpellReply {
    pub id: u32,
    pub bad: Vec<Vec<(u32, u32)>>,
}

/// Etiqueta de idioma como `pt-BR`.
pub fn lang_ok(l: &str) -> bool {
    l.len() <= 35 && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub(crate) fn put_ask(e: &mut Enc, a: &SpellAsk) {
    e.u32(a.id);
    e.len(a.items.len());
    for i in &a.items {
        e.str(&i.lang);
        e.bool(i.own);
        e.str(&i.text);
    }
}

pub(crate) fn get_ask(d: &mut Dec) -> Result<SpellAsk> {
    let id = d.u32()?;
    let n = d.count(MAX_SPELL_ITEMS, 9)?;
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        let lang = d.str(35)?;
        if !lang_ok(&lang) {
            return Err(DecodeError("idioma do texto"));
        }
        items.push(SpellText {
            lang,
            own: d.bool()?,
            text: d.str(MAX_SPELL_TEXT)?,
        });
    }
    Ok(SpellAsk { id, items })
}

pub(crate) fn put_reply(e: &mut Enc, r: &SpellReply) {
    e.u32(r.id);
    e.len(r.bad.len());
    for b in &r.bad {
        let b = &b[..b.len().min(MAX_BAD)];
        e.len(b.len());
        for &(lo, hi) in b {
            e.u32(lo);
            e.u32(hi);
        }
    }
}

pub(crate) fn get_reply(d: &mut Dec) -> Result<SpellReply> {
    let id = d.u32()?;
    let n = d.count(MAX_SPELL_ITEMS, 4)?;
    let mut bad = Vec::with_capacity(n);
    for _ in 0..n {
        let k = d.count(MAX_BAD, 8)?;
        let mut v = Vec::with_capacity(k);
        for _ in 0..k {
            let (lo, hi) = (d.u32()?, d.u32()?);
            if lo >= hi {
                return Err(DecodeError("trecho errado vazio"));
            }
            v.push((lo, hi));
        }
        bad.push(v);
    }
    Ok(SpellReply { id, bad })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToBrowser, ToRenderer};

    fn ask(lang: &str, text: String) -> ToBrowser {
        ToBrowser::Spell(SpellAsk {
            id: 3,
            items: vec![SpellText {
                lang: lang.into(),
                own: true,
                text,
            }],
        })
    }

    #[test]
    fn texts_go_and_marks_come_back() {
        let a = ask("pt-BR", "coraçao aflito".into());
        assert_eq!(ToBrowser::decode(&a.encode()[4..]).unwrap(), a);
        let r = ToRenderer::Spelled(SpellReply {
            id: 3,
            bad: vec![vec![(0, 7)], vec![]],
        });
        assert_eq!(ToRenderer::decode(&r.encode()[4..]).unwrap(), r);
    }

    #[test]
    fn a_page_cannot_flood_the_checker_or_name_a_strange_language() {
        let bad = |m: ToBrowser| ToBrowser::decode(&m.encode()[4..]).is_err();
        assert!(bad(ask("pt/../BR", "x".into())));
        assert!(bad(ask("", "x".repeat(MAX_SPELL_TEXT + 1))));
        let one = SpellText {
            lang: String::new(),
            own: false,
            text: String::new(),
        };
        assert!(bad(ToBrowser::Spell(SpellAsk {
            id: 1,
            items: vec![one; MAX_SPELL_ITEMS + 1],
        })));
        let empty = ToRenderer::Spelled(SpellReply {
            id: 1,
            bad: vec![vec![(4, 4)]],
        });
        assert!(ToRenderer::decode(&empty.encode()[4..]).is_err());
    }
}
