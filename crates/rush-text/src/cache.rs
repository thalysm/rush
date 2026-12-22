//! Estruturas de cache do adaptador: um hasher rápido para chaves pequenas
//! e o cache de palavras moldadas (duas gerações, limitado).

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

/// FxHash (o do rustc): uma multiplicação por palavra. Bom para chaves
/// pequenas que não vêm de quem quer forçar colisões.
#[derive(Default, Clone, Copy)]
pub(crate) struct Fx(u64);

impl Fx {
    #[inline]
    fn add(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for Fx {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.add(u64::from_le_bytes([
                c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7],
            ]));
        }
        let rest = chunks.remainder();
        if !rest.is_empty() {
            let mut b = [0u8; 8];
            b[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(b) ^ ((rest.len() as u64) << 59));
        }
    }

    #[inline]
    fn write_u8(&mut self, v: u8) {
        self.add(v as u64);
    }

    #[inline]
    fn write_u16(&mut self, v: u16) {
        self.add(v as u64);
    }

    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.add(v as u64);
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.add(v);
    }

    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.add(v as u64);
    }
}

pub(crate) type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;

/// Um glifo de uma palavra moldada.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShapedGlyph {
    pub face: u32,
    pub gid: u16,
    /// bit 0: negrito sintético; bit 1: itálico sintético.
    pub synth: u8,
    /// Tamanho em px já com `size-adjust`.
    pub px: f32,
    /// Posição da caneta desde o início da palavra, sem `letter-spacing`.
    pub x: f32,
    /// Deslocamento vertical (`GPOS`, positivo para baixo em px).
    pub y: f32,
    /// Caracteres antes do glifo (cada um soma um `letter-spacing`).
    pub chars_before: u16,
}

/// Uma palavra moldada (sem espaços): glifos e largura sem `letter-spacing`.
pub(crate) struct Shaped {
    pub glyphs: Box<[ShapedGlyph]>,
    pub width: f32,
    pub chars: u32,
    /// Para conferir a chave (o mapa é indexado por um hash de 64 bits).
    meta: WordMeta,
    text: Box<str>,
}

impl Shaped {
    pub fn new(glyphs: Vec<ShapedGlyph>, width: f32, chars: u32) -> Self {
        Self {
            glyphs: glyphs.into(),
            width,
            chars,
            meta: WordMeta::default(),
            text: Box::from(""),
        }
    }

    fn heap_bytes(&self) -> usize {
        self.glyphs.len() * std::mem::size_of::<ShapedGlyph>() + self.text.len() + 64
    }
}

/// O que, além do texto, define uma palavra moldada.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WordMeta {
    pub chain: u32,
    pub size: u16,
    /// Máscara de recursos efetiva e id dos recursos raros (bits 32..48).
    pub feat: u64,
}

/// Cache de palavras moldadas em duas gerações: quando a atual enche, ela
/// vira a antiga e a antiga é descartada; um acerto na antiga volta para a
/// atual. Palavras repetem muito numa página, e isso mantém as quentes sem
/// LRU nem listas ligadas.
#[derive(Default)]
pub(crate) struct WordCache {
    cur: FxMap<u64, Rc<Shaped>>,
    old: FxMap<u64, Rc<Shaped>>,
}

/// Palavras por geração (~150 B cada no caso típico). Um artigo longo da
/// Wikipédia passa de 8 mil pares de palavra e fonte: se não couberem nas duas
/// gerações, cada layout molda todas outra vez.
const WORDS_PER_GENERATION: usize = 8192;

impl WordCache {
    /// Chave: (cadeia, tamanho, recursos) e o texto.
    pub fn key(meta: WordMeta, text: &str) -> u64 {
        let mut h = Fx::default();
        h.write_u32(meta.chain);
        h.write_u16(meta.size);
        h.write_u64(meta.feat);
        h.write(text.as_bytes());
        h.finish()
    }

    pub fn get(&mut self, key: u64, meta: WordMeta, text: &str) -> Option<Rc<Shaped>> {
        let ok = |s: &Rc<Shaped>| s.meta == meta && &*s.text == text;
        if let Some(s) = self.cur.get(&key) {
            return ok(s).then(|| s.clone());
        }
        let s = self.old.remove(&key).filter(ok)?;
        self.insert(key, s.clone());
        Some(s)
    }

    pub fn put(&mut self, key: u64, meta: WordMeta, text: &str, mut s: Shaped) -> Rc<Shaped> {
        s.meta = meta;
        s.text = Box::from(text);
        let s = Rc::new(s);
        self.insert(key, s.clone());
        s
    }

    fn insert(&mut self, key: u64, s: Rc<Shaped>) {
        if self.cur.len() >= WORDS_PER_GENERATION {
            self.old = std::mem::take(&mut self.cur);
        }
        self.cur.insert(key, s);
    }

    pub fn clear(&mut self) {
        self.cur.clear();
        self.old.clear();
    }

    pub fn len(&self) -> usize {
        self.cur.len() + self.old.len()
    }

    pub fn heap_bytes(&self) -> usize {
        self.cur
            .values()
            .chain(self.old.values())
            .map(|s| s.heap_bytes())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(chain: u32) -> WordMeta {
        WordMeta {
            chain,
            size: 64,
            feat: 0,
        }
    }

    #[test]
    fn two_generations_bounded() {
        let mut c = WordCache::default();
        for i in 0..WORDS_PER_GENERATION * 3 {
            let t = format!("w{i}");
            let k = WordCache::key(m(7), &t);
            c.put(k, m(7), &t, Shaped::new(Vec::new(), i as f32, 1));
        }
        assert!(c.len() <= WORDS_PER_GENERATION * 2);
        // A mais recente está lá; uma da primeira geração, não.
        let t = format!("w{}", WORDS_PER_GENERATION * 3 - 1);
        assert!(c.get(WordCache::key(m(7), &t), m(7), &t).is_some());
        assert!(c.get(WordCache::key(m(7), "w0"), m(7), "w0").is_none());
        // Mesma chave com outro texto ou outro meta não confunde.
        assert!(c.get(WordCache::key(m(7), &t), m(8), &t).is_none());
    }

    #[test]
    fn fx_differs_by_length_and_content() {
        let h = |s: &str| WordCache::key(m(1), s);
        assert_ne!(h("a"), h("a\0"));
        assert_ne!(h("ab"), h("ba"));
        assert_ne!(WordCache::key(m(1), "x"), WordCache::key(m(2), "x"));
    }
}
