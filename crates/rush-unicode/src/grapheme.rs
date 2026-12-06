//! Aglomerados de grafemas estendidos (UAX #29, regras GB3–GB13 com o
//! GB9c dos conjuntos índicos). Servem ao cursor, à seleção, ao
//! `letter-spacing` e à escolha de fonte (uma sequência de emoji com ZWJ é
//! um aglomerado só).

use crate::{grapheme_props, Gcb, InCB};

/// Estado da varredura entre dois caracteres.
#[derive(Clone, Copy, Default)]
struct State {
    prev: Option<Gcb>,
    /// Indicadores regionais seguidos até aqui.
    ri: u32,
    /// Dentro de `ExtPict Extend*` (GB11).
    pict: bool,
    /// `ExtPict Extend* ZWJ` acabou de fechar.
    pict_zwj: bool,
    /// GB9c: 0 = fora, 1 = consoante vista, 2 = consoante + ligador vistos.
    incb: u8,
}

impl State {
    /// Decide se há fronteira antes de `c` e avança o estado.
    fn feed(&mut self, c: char) -> bool {
        let (g, incb, pict) = grapheme_props(c);
        let brk = match self.prev {
            None => true,
            Some(p) => boundary(p, g, self, incb, pict),
        };
        // Atualiza o estado.
        self.ri = if g == Gcb::RegionalIndicator {
            if brk {
                1
            } else {
                self.ri + 1
            }
        } else {
            0
        };
        self.pict_zwj = g == Gcb::ZWJ && self.pict;
        self.pict = if pict {
            true
        } else {
            self.pict && g == Gcb::Extend
        };
        self.incb = match incb {
            InCB::Consonant => 1,
            InCB::Linker if self.incb >= 1 => 2,
            InCB::Extend if self.incb >= 1 => self.incb,
            _ => 0,
        };
        self.prev = Some(g);
        brk
    }
}

fn boundary(p: Gcb, g: Gcb, s: &State, incb: InCB, pict: bool) -> bool {
    use Gcb::*;
    match (p, g) {
        (CR, LF) => false,
        (Control | CR | LF, _) | (_, Control | CR | LF) => true,
        (L, L | V | LV | LVT) => false,
        (LV | V, V | T) => false,
        (LVT | T, T) => false,
        (_, Extend | ZWJ | SpacingMark) => false,
        (Prepend, _) => false,
        _ if incb == InCB::Consonant && s.incb == 2 => false,
        _ if pict && s.pict_zwj && p == ZWJ => false,
        (RegionalIndicator, RegionalIndicator) => s.ri % 2 == 0,
        _ => true,
    }
}

/// Fronteiras de grafema de `text` em bytes (inclui `0` e `text.len()`).
pub fn boundaries(text: &str) -> Vec<usize> {
    let mut out = Vec::with_capacity(text.len() + 1);
    let mut st = State::default();
    for (i, c) in text.char_indices() {
        if st.feed(c) {
            out.push(i);
        }
    }
    out.push(text.len());
    if text.is_empty() {
        out.truncate(1);
    }
    out
}

/// Fronteiras sobre um vetor de caracteres: `out[i]` diz se um aglomerado
/// começa no caractere `i`.
pub fn starts(chars: &[char]) -> Vec<bool> {
    let mut st = State::default();
    chars.iter().map(|&c| st.feed(c)).collect()
}

/// Fim (em bytes) do aglomerado que começa em `at`.
pub fn next(text: &str, at: usize) -> usize {
    let mut st = State::default();
    for (i, c) in text[at..].char_indices() {
        if st.feed(c) && i > 0 {
            return at + i;
        }
    }
    text.len()
}

/// Início (em bytes) do aglomerado que termina em `at` (`at > 0`).
pub fn prev(text: &str, at: usize) -> usize {
    // Recua até um ponto seguro (início de texto ou caractere de controle) e
    // varre para a frente: aglomerados são curtos na prática.
    let mut start = at;
    let mut steps = 0;
    for (i, c) in text[..at].char_indices().rev() {
        start = i;
        steps += 1;
        if steps > 64 && matches!(grapheme_props(c).0, Gcb::Control | Gcb::CR | Gcb::LF) {
            break;
        }
        if steps > 512 {
            break;
        }
    }
    let mut last = start;
    let mut st = State::default();
    for (i, c) in text[start..at].char_indices() {
        if st.feed(c) {
            last = start + i;
        }
    }
    last
}

/// Iterador pelos aglomerados de grafema de um texto.
pub struct Graphemes<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Iterator for Graphemes<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        if self.pos >= self.text.len() {
            return None;
        }
        let end = next(self.text, self.pos);
        let s = &self.text[self.pos..end];
        self.pos = end;
        Some(s)
    }
}

/// Aglomerados de grafema de `text`.
pub fn graphemes(text: &str) -> Graphemes<'_> {
    Graphemes { text, pos: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters() {
        let g: Vec<&str> = graphemes("e\u{301}a👨‍👩‍👧🇧🇷🇺🇸👍🏽\r\nक्षि").collect();
        assert_eq!(g, ["e\u{301}", "a", "👨‍👩‍👧", "🇧🇷", "🇺🇸", "👍🏽", "\r\n", "क्षि"]);
        let s = "a👨‍👩‍👧b";
        assert_eq!(prev(s, s.len() - 1), 1);
        assert_eq!(next(s, 1), s.len() - 1);
        assert_eq!(boundaries("한국"), [0, 3, 6]);
    }
}
