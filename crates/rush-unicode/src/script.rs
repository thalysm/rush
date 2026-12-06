//! Divisão do texto em trechos de um mesmo script (itemização). Caracteres
//! `Common` e `Inherited` herdam o script vizinho; um colchete de fechamento
//! fica com o script do colchete que ele fecha (como no ICU e no HarfBuzz).

use crate::{bracket, script, Script};

/// Script resolvido de cada caractere de `chars`.
pub fn resolve(chars: &[char]) -> Vec<Script> {
    let mut out = Vec::with_capacity(chars.len());
    let mut cur = Script::ZYYY;
    // Pilha de colchetes abertos: (colchete de fechamento, script na abertura).
    let mut stack: Vec<(char, Script)> = Vec::new();
    // Início dos neutros pendentes (recebem o primeiro script forte, se o
    // trecho ainda não tinha um).
    let mut pending = 0usize;
    for (i, &c) in chars.iter().enumerate() {
        let mut s = script(c);
        if s.is_neutral() {
            if let Some((close, open)) = bracket(c) {
                if open {
                    if stack.len() < 64 {
                        stack.push((close, cur));
                    }
                } else if let Some(k) = stack.iter().rposition(|e| e.0 == c) {
                    s = stack[k].1;
                    stack.truncate(k);
                }
            }
            if s.is_neutral() {
                s = cur;
            }
        } else if cur.is_neutral() {
            // Primeiro forte: os neutros anteriores passam a ele.
            for v in &mut out[pending..i] {
                *v = s;
            }
            for e in &mut stack {
                if e.1.is_neutral() {
                    e.1 = s;
                }
            }
        }
        if !s.is_neutral() {
            if s != cur {
                pending = i;
            }
            cur = s;
        }
        out.push(s);
    }
    out
}

/// Trechos `(início, fim, script)` em índices de caractere.
pub fn runs(chars: &[char]) -> Vec<(usize, usize, Script)> {
    let res = resolve(chars);
    let mut out: Vec<(usize, usize, Script)> = Vec::new();
    for (i, s) in res.into_iter().enumerate() {
        match out.last_mut() {
            Some(r) if r.2 == s => r.1 = i + 1,
            _ => out.push((i, i + 1, s)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itemize() {
        let c: Vec<char> = "abc (שלום) 123 中文".chars().collect();
        let r = runs(&c);
        assert_eq!(r[0].2, Script::LATN);
        assert_eq!(r[1].2, Script::HEBR);
        // O parêntese de fechamento volta ao latino.
        let close = c.iter().position(|&x| x == ')').unwrap();
        assert_eq!(resolve(&c)[close], Script::LATN);
        assert_eq!(r.last().unwrap().2, Script::HANI);
        let c: Vec<char> = "  مرحبا".chars().collect();
        assert_eq!(runs(&c), [(0, 7, Script::ARAB)]);
    }
}
