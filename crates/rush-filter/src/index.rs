//! Índice compacto hash → regras (*compressed sparse rows*).

/// Bits do número da regra em cada entrada; o resto confere o hash.
const RULE_BITS: u32 = 24;
const RULE_MASK: u32 = (1 << RULE_BITS) - 1;
/// Teto de regras (o que cabe em [`RULE_BITS`]).
pub const MAX_RULES: usize = RULE_MASK as usize;

#[derive(Default)]
pub struct Index {
    /// Início de cada balde em `items` (um a mais que o número de baldes).
    starts: Vec<u32>,
    items: Vec<u32>,
    shift: u32,
}

impl Index {
    /// `entries`: (hash, regra). A ordem dentro de um balde é preservada.
    pub fn build(entries: &[(u32, u32)]) -> Index {
        if entries.is_empty() {
            return Index::default();
        }
        // Perto de duas regras por balde.
        let bits = (entries.len() / 2)
            .max(2)
            .next_power_of_two()
            .trailing_zeros()
            .clamp(1, 20);
        let shift = 32 - bits;
        let n = 1usize << bits;
        let mut starts = vec![0u32; n + 1];
        for (h, _) in entries {
            starts[(h >> shift) as usize + 1] += 1;
        }
        for i in 0..n {
            starts[i + 1] += starts[i];
        }
        let mut at = starts.clone();
        let mut items = vec![0u32; entries.len()];
        for (h, r) in entries {
            let b = (h >> shift) as usize;
            items[at[b] as usize] = (h & 0xff) << RULE_BITS | (r & RULE_MASK);
            at[b] += 1;
        }
        Index {
            starts,
            items,
            shift,
        }
    }

    /// Regras sob `hash` (pode trazer uma de outro hash: o chamador confere).
    pub fn get(&self, hash: u32) -> impl Iterator<Item = u32> + '_ {
        let range = if self.starts.is_empty() {
            0..0
        } else {
            let b = (hash >> self.shift) as usize;
            self.starts[b] as usize..self.starts[b + 1] as usize
        };
        self.items[range]
            .iter()
            .filter(move |i| **i >> RULE_BITS == hash & 0xff)
            .map(|i| i & RULE_MASK)
    }

    pub fn bytes(&self) -> usize {
        (self.starts.capacity() + self.items.capacity()) * 4
    }
}
