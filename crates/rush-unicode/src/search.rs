//! Busca de texto como a do `Ctrl+F` dos navegadores: "coracao" acha
//! "Coração", aspas e hífens tipográficos valem os do teclado e qualquer
//! espaço vale um espaço.

use crate::{combining_class, decompose, general_category};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Diferencia maiúsculas de minúsculas.
    pub case: bool,
    /// Só palavras inteiras.
    pub word: bool,
}

/// Separa o que não se pode atravessar (blocos, `<br>`): nenhuma busca acha.
pub const BREAK: char = '\n';

/// As letras de `c` para comparar: nenhuma se ele é só um acento.
pub fn fold(c: char, case: bool) -> impl Iterator<Item = char> {
    let c = match c {
        '\u{2018}' | '\u{2019}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        '\u{2010}'..='\u{2015}' => '-',
        // Hífen opcional: invisível no meio da palavra.
        '\u{ad}' => '\u{301}',
        c if c.is_whitespace() => ' ',
        c => base(c),
    };
    let keep = combining_class(c) == 0;
    let lower = (!case).then(|| c.to_lowercase()).into_iter().flatten();
    let same = case.then_some(c);
    lower.chain(same).map(base).filter(move |_| keep)
}

/// A letra sem os acentos. O kana e o hangul são outras letras, não acentos.
fn base(mut c: char) -> char {
    if c.is_ascii() || matches!(c, '\u{3040}'..='\u{30ff}' | '\u{ac00}'..='\u{d7a3}') {
        return c;
    }
    while let Some((a, b)) = decompose(c) {
        if b.is_some_and(|b| combining_class(b) == 0) {
            break;
        }
        c = a;
    }
    c
}

/// O que procurar por `query`: espaços seguidos viram um.
pub fn pattern(query: &str, case: bool) -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    for c in query.chars().flat_map(|c| fold(c, case)) {
        if c != ' ' || out.last().is_some_and(|l| *l != ' ') {
            out.push(c);
        }
    }
    out
}

fn wordy(c: char) -> bool {
    c == '_' || c.is_alphanumeric() || general_category(c).is_mark()
}

/// Onde `pat` começa em `text` (já dobrado), sem sobrepor, até `max`.
pub fn find(text: &[char], pat: &[char], word: bool, max: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let Some((&first, &last)) = pat.first().zip(pat.last()) else {
        return out;
    };
    let mut i = 0;
    while i + pat.len() <= text.len() && out.len() < max {
        let end = i + pat.len();
        let whole = || {
            let before = i.checked_sub(1).map(|k| text[k]);
            let after = text.get(end).copied();
            !(wordy(first) && before.is_some_and(wordy) || wordy(last) && after.is_some_and(wordy))
        };
        if text[i] == first && text[i..end] == *pat && (!word || whole()) {
            out.push(i);
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits(text: &str, query: &str, o: Options) -> Vec<usize> {
        let t: Vec<char> = text.chars().flat_map(|c| fold(c, o.case)).collect();
        find(&t, &pattern(query, o.case), o.word, 100)
    }

    #[test]
    fn accents_and_case() {
        let any = Options::default();
        assert_eq!(hits("Meu CORAÇÃO", "coracao", any), [4]);
        assert_eq!(hits("coracao", "Coração", any), [0]);
        // O acento escrito à parte também não conta.
        assert_eq!(hits("cafe\u{301} bom", "café b", any), [0]);
        assert_eq!(hits("“d’água” — ok", "\"d'agua\" - ok", any), [0]);
        assert_eq!(hits("um\u{a0}dois", "um  dois", any), [0]);
        // が não é か com acento.
        assert_eq!(hits("がか", "か", any), [1]);
        let case = Options { case: true, ..any };
        assert_eq!(hits("casa Casa ÉCasa", "Casa", case), [5, 11]);
    }

    #[test]
    fn whole_words() {
        let word = Options {
            word: true,
            ..Options::default()
        };
        assert_eq!(hits("sol solar girassol sol.", "sol", word), [0, 19]);
        assert_eq!(hits("maçã maçãs", "maca", word), [0]);
        assert_eq!(hits("a+b c", "+", word), [1]);
        assert!(hits("abc", "", word).is_empty());
    }
}
