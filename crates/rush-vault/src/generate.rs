//! Gerador de senhas: aleatório do sistema, sem tendência.

use crate::model::Secret;

// Sem `l`, `I`, `O`, `0` e `1`: a senha pode ter de ser copiada à mão.
const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
const DIGIT: &[u8] = b"23456789";
// Os que quase todo site aceita.
const SYMBOL: &[u8] = b"-_.!@#*";

/// Menor e maior senha que se gera, qualquer que seja o pedido da página.
pub const MIN_LEN: usize = 8;
pub const MAX_LEN: usize = 64;

struct Rng {
    buf: [u8; 64],
    at: usize,
}

impl Rng {
    /// Número em `0..n` (n ≤ 256), por rejeição: sem o viés do resto.
    fn below(&mut self, n: usize) -> Result<usize, String> {
        let limit = 256 - 256 % n;
        loop {
            if self.at == self.buf.len() {
                rush_sys::secret::random(&mut self.buf)?;
                self.at = 0;
            }
            let b = self.buf[self.at] as usize;
            self.at += 1;
            if b < limit {
                return Ok(b % n);
            }
        }
    }
}

/// Senha de `len` caracteres (entre 8 e 64) com pelo menos uma minúscula,
/// uma maiúscula, um número e um símbolo.
pub fn generate(len: usize) -> Result<Secret, String> {
    let len = len.clamp(MIN_LEN, MAX_LEN);
    let mut rng = Rng {
        buf: [0; 64],
        at: 64,
    };
    let all: Vec<u8> = [LOWER, UPPER, DIGIT, SYMBOL].concat();
    // Sorteia inteiras até uma ter as quatro classes: assim cada senha
    // aceita é igualmente provável.
    let r = loop {
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            s.push(all[rng.below(all.len())?] as char);
        }
        let s = Secret::new(s);
        if strength_ok(s.reveal()) {
            break s;
        }
    };
    rush_sys::secret::wipe(&mut rng.buf);
    Ok(r)
}

/// Tem as quatro classes do gerador.
pub fn strength_ok(s: &str) -> bool {
    [LOWER, UPPER, DIGIT, SYMBOL]
        .iter()
        .all(|set| s.bytes().any(|b| set.contains(&b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_and_classes() {
        for (ask, got) in [(0, 8), (8, 8), (20, 20), (500, 64)] {
            let s = generate(ask).unwrap();
            assert_eq!(s.len(), got);
            assert!(strength_ok(s.reveal()));
        }
        assert_ne!(
            generate(20).unwrap().reveal(),
            generate(20).unwrap().reveal()
        );
    }

    #[test]
    fn draws_are_even() {
        // 40 mil sorteios em 64 letras: cada uma perto de 625.
        let mut seen = [0u32; 256];
        for _ in 0..800 {
            for b in generate(50).unwrap().reveal().bytes() {
                seen[b as usize] += 1;
            }
        }
        let used: Vec<u32> = seen.iter().copied().filter(|n| *n > 0).collect();
        assert_eq!(used.len(), LOWER.len() + UPPER.len() + 8 + 7);
        assert!(used.iter().all(|n| (430..820).contains(n)), "{used:?}");
    }
}
