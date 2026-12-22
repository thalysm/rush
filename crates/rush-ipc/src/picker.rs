//! Mensagens do seletor de um campo (calendário, horas, cor).
//!
//! A página pede; o navegador desenha o seletor por cima dela e devolve o
//! que a pessoa escolheu, no formato do atributo `value`. Os limites vão
//! como estão no HTML: quem os entende é `rush_forms`, dos dois lados.

use crate::wire::{Dec, DecodeError, Enc, Result};

/// Um valor de data, hora ou cor (e os limites dele) nunca passa disto.
pub const MAX_PICKER_TEXT: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct PickerAsk {
    /// Navegação (o `Commit`) do documento que pediu.
    pub nav: u64,
    pub node: u32,
    /// O `type` do campo: `date`, `time`, `datetime-local`, `month`, `week`
    /// ou `color`.
    pub kind: String,
    /// `x, y, largura, altura` do campo em px CSS da janela da página.
    pub rect: [f32; 4],
    pub value: String,
    pub min: String,
    pub max: String,
    pub step: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PickerAnswer {
    pub nav: u64,
    pub node: u32,
    pub value: String,
    /// Escolha final; arrastando na cor vão várias no caminho.
    pub done: bool,
}

pub(crate) fn put_ask(e: &mut Enc, a: &PickerAsk) {
    e.u64(a.nav);
    e.u32(a.node);
    for v in a.rect {
        e.f32(v);
    }
    for s in [&a.kind, &a.value, &a.min, &a.max, &a.step] {
        e.str(s);
    }
}

pub(crate) fn get_ask(d: &mut Dec) -> Result<PickerAsk> {
    let (nav, node) = (d.u64()?, d.u32()?);
    let rect = [
        d.f32_in(-1.0e6, 1.0e6)?,
        d.f32_in(-1.0e6, 1.0e6)?,
        d.f32_in(0.0, 1.0e6)?,
        d.f32_in(0.0, 1.0e6)?,
    ];
    let kind = d.str(16)?;
    let known = ["date", "time", "datetime-local", "month", "week", "color"];
    if !known.contains(&&*kind) {
        return Err(DecodeError("seletor desconhecido"));
    }
    Ok(PickerAsk {
        nav,
        node,
        kind,
        rect,
        value: d.str(MAX_PICKER_TEXT)?,
        min: d.str(MAX_PICKER_TEXT)?,
        max: d.str(MAX_PICKER_TEXT)?,
        step: d.str(MAX_PICKER_TEXT)?,
    })
}

pub(crate) fn put_answer(e: &mut Enc, a: &PickerAnswer) {
    e.u64(a.nav);
    e.u32(a.node);
    e.str(&a.value);
    e.bool(a.done);
}

pub(crate) fn get_answer(d: &mut Dec) -> Result<PickerAnswer> {
    Ok(PickerAnswer {
        nav: d.u64()?,
        node: d.u32()?,
        value: d.str(MAX_PICKER_TEXT)?,
        done: d.bool()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToBrowser, ToRenderer};

    fn ask() -> PickerAsk {
        PickerAsk {
            nav: 7,
            node: 12,
            kind: "date".into(),
            rect: [1.0, -2.0, 116.0, 21.0],
            value: "2026-12-22".into(),
            min: String::new(),
            max: "2027-01-01".into(),
            step: "any".into(),
        }
    }

    #[test]
    fn round_trip() {
        let m = ToBrowser::Picker(ask());
        let b = m.encode();
        assert_eq!(ToBrowser::decode(&b[4..]).unwrap(), m);
        for n in 1..b.len() - 4 {
            assert!(ToBrowser::decode(&b[4..4 + n]).is_err(), "{n}");
        }
        let m = ToRenderer::Picked(PickerAnswer {
            nav: 7,
            node: 12,
            value: "#336699".into(),
            done: false,
        });
        assert_eq!(ToRenderer::decode(&m.encode()[4..]).unwrap(), m);
    }

    #[test]
    fn hostile_asks_are_refused() {
        let bad = |f: &dyn Fn(&mut PickerAsk)| {
            let mut a = ask();
            f(&mut a);
            ToBrowser::decode(&ToBrowser::Picker(a).encode()[4..]).is_err()
        };
        assert!(bad(&|a| a.kind = "text".into()));
        assert!(bad(&|a| a.rect[0] = 2.0e6));
        assert!(bad(&|a| a.rect[3] = -1.0));
        assert!(bad(&|a| a.min = "9".repeat(MAX_PICKER_TEXT + 1)));
        assert!(!bad(&|_| ()));
    }
}
