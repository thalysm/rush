//! Descompressor Brotli (RFC 7932), escrito do zero para o WOFF2.
//!
//! Decodifica o fluxo inteiro para um `Vec` (fontes são pequenas), então a
//! janela deslizante é a própria saída. O dicionário estático de 122 784
//! bytes vem do apêndice A da RFC (SHA-256 conferido nos testes).

use crate::bits::{Bits, Huffman};
use crate::brotli_tables::{CONTEXT_LOOKUP, TRANSFORMS};
use crate::Error;

static DICT: &[u8; 122_784] = include_bytes!("brotli_dict.bin");

/// Bits do índice de palavra por comprimento (4..=24).
const NDBITS: [u8; 25] = [
    0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5,
];

/// Início das palavras de cada comprimento no dicionário.
const fn dict_offsets() -> [u32; 25] {
    let mut o = [0u32; 25];
    let mut l = 4;
    while l < 24 {
        o[l + 1] = o[l] + (l as u32) * (1 << NDBITS[l]);
        l += 1;
    }
    o
}
const DOFFSET: [u32; 25] = dict_offsets();

/// (base, bits extras) das contagens de bloco.
const BLOCK_COUNT: [(u32, u8); 26] = [
    (1, 2),
    (5, 2),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 3),
    (41, 3),
    (49, 4),
    (65, 4),
    (81, 4),
    (97, 4),
    (113, 5),
    (145, 5),
    (177, 5),
    (209, 5),
    (241, 6),
    (305, 6),
    (369, 7),
    (497, 8),
    (753, 9),
    (1265, 10),
    (2289, 11),
    (4337, 12),
    (8433, 13),
    (16625, 24),
];

const INSERT_LEN: [(u32, u8); 24] = [
    (0, 0),
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 1),
    (8, 1),
    (10, 2),
    (14, 2),
    (18, 3),
    (26, 3),
    (34, 4),
    (50, 4),
    (66, 5),
    (98, 5),
    (130, 6),
    (194, 7),
    (322, 8),
    (578, 9),
    (1090, 10),
    (2114, 12),
    (6210, 14),
    (22594, 24),
];

const COPY_LEN: [(u32, u8); 24] = [
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 1),
    (12, 1),
    (14, 2),
    (18, 2),
    (22, 3),
    (30, 3),
    (38, 4),
    (54, 4),
    (70, 5),
    (102, 5),
    (134, 6),
    (198, 7),
    (326, 8),
    (582, 9),
    (1094, 10),
    (2118, 24),
];

/// Ordem dos comprimentos do código de comprimentos.
const CL_ORDER: [usize; 18] = [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];
/// Código fixo dos comprimentos do código de comprimentos, por 4 bits espiados.
const CL_LEN_BITS: [u8; 16] = [2, 2, 2, 3, 2, 2, 2, 4, 2, 2, 2, 3, 2, 2, 2, 4];
const CL_LEN_VAL: [u8; 16] = [0, 4, 3, 2, 0, 4, 3, 1, 0, 4, 3, 2, 0, 4, 3, 5];

/// Descomprime um fluxo Brotli. Falha se a saída passar de `max_out`.
pub fn decompress(input: &[u8], max_out: usize) -> Result<Vec<u8>, Error> {
    let mut d = Decoder {
        br: Bits::new(input),
        out: Vec::with_capacity(max_out.min(1 << 24)),
        max_out,
        max_backward: 0,
        dist_rb: [4, 11, 15, 16],
    };
    d.run()?;
    Ok(d.out)
}

struct Decoder<'a> {
    br: Bits<'a>,
    out: Vec<u8>,
    max_out: usize,
    max_backward: usize,
    /// Últimas distâncias; `[0]` é a mais recente.
    dist_rb: [u32; 4],
}

/// Estado de troca de blocos de uma categoria (literais, comandos, distâncias).
struct BlockSwitch {
    ntypes: u32,
    types: Option<Huffman>,
    counts: Option<Huffman>,
    cur: u32,
    prev: u32,
    left: u32,
}

impl Decoder<'_> {
    fn run(&mut self) -> Result<(), Error> {
        let wbits = self.window_bits()?;
        self.max_backward = (1usize << wbits) - 16;
        loop {
            let last = self.br.read(1)? == 1;
            if last && self.br.read(1)? == 1 {
                return Ok(()); // ISLASTEMPTY
            }
            let nibbles = match self.br.read(2)? {
                3 => 0,
                v => v + 4,
            };
            if nibbles == 0 {
                // Bloco de metadados: pulado.
                if self.br.read(1)? != 0 {
                    return Err(Error::Invalid("bit reservado do Brotli"));
                }
                let nbytes = self.br.read(2)?;
                let mut skip = 0usize;
                if nbytes > 0 {
                    skip = self.br.read(nbytes * 8)? as usize + 1;
                }
                self.br.align()?;
                self.br.skip_bytes(skip)?;
                if last {
                    return Ok(());
                }
                continue;
            }
            let mlen = self.br.read(nibbles * 4)? as usize + 1;
            if self.out.len() + mlen > self.max_out {
                return Err(Error::TooLarge);
            }
            if !last && self.br.read(1)? == 1 {
                // Bloco não comprimido.
                if self.br.align()? != 0 {
                    return Err(Error::Invalid("enchimento não nulo no Brotli"));
                }
                self.br.bytes(mlen, &mut self.out)?;
            } else {
                self.compressed(mlen)?;
            }
            if last {
                return Ok(());
            }
        }
    }

    fn window_bits(&mut self) -> Result<u32, Error> {
        if self.br.read(1)? == 0 {
            return Ok(16);
        }
        let n = self.br.read(3)?;
        if n != 0 {
            return Ok(17 + n);
        }
        let m = self.br.read(3)?;
        match m {
            0 => Ok(17),
            1 => Err(Error::Invalid("janela grande do Brotli não suportada")),
            m => Ok(8 + m),
        }
    }

    fn var_u8(&mut self) -> Result<u32, Error> {
        if self.br.read(1)? == 0 {
            return Ok(0);
        }
        let n = self.br.read(3)?;
        if n == 0 {
            return Ok(1);
        }
        Ok((1 << n) + self.br.read(n)?)
    }

    fn block_count(&mut self, h: &Huffman) -> Result<u32, Error> {
        let s = h.decode(&mut self.br)? as usize;
        let (base, extra) = BLOCK_COUNT[s];
        Ok(base + self.br.read(extra as u32)?)
    }

    fn block_switch_header(&mut self) -> Result<BlockSwitch, Error> {
        let ntypes = self.var_u8()? + 1;
        let mut bs = BlockSwitch {
            ntypes,
            types: None,
            counts: None,
            cur: 0,
            prev: 1,
            left: 1 << 24,
        };
        if ntypes >= 2 {
            let types = self.prefix_code(ntypes as usize + 2)?;
            let counts = self.prefix_code(26)?;
            bs.left = self.block_count(&counts)?;
            bs.types = Some(types);
            bs.counts = Some(counts);
        }
        Ok(bs)
    }

    fn switch(&mut self, bs: &mut BlockSwitch) -> Result<(), Error> {
        let (Some(types), Some(counts)) = (&bs.types, &bs.counts) else {
            return Err(Error::Invalid("troca de bloco sem tipos"));
        };
        let sym = types.decode(&mut self.br)? as u32;
        let mut t = match sym {
            0 => bs.prev,
            1 => bs.cur + 1,
            s => s - 2,
        };
        if t >= bs.ntypes {
            t -= bs.ntypes;
        }
        bs.prev = bs.cur;
        bs.cur = t;
        bs.left = self.block_count(counts)?;
        Ok(())
    }

    /// Lê um código de prefixo (simples ou complexo) de um alfabeto.
    fn prefix_code(&mut self, alphabet: usize) -> Result<Huffman, Error> {
        let hskip = self.br.read(2)?;
        if hskip == 1 {
            return self.simple_code(alphabet);
        }
        // Comprimentos do código de comprimentos.
        let mut cl = [0u8; 18];
        let mut space: i32 = 32;
        let mut num = 0;
        for &idx in &CL_ORDER[hskip as usize..] {
            let p = self.br.peek(4) as usize;
            self.br.consume(CL_LEN_BITS[p] as u32)?;
            let v = CL_LEN_VAL[p];
            cl[idx] = v;
            if v != 0 {
                space -= 32 >> v;
                num += 1;
                if space <= 0 {
                    break;
                }
            }
        }
        if !(num == 1 || space == 0) {
            return Err(Error::Invalid("código de comprimentos incompleto"));
        }
        let clh = Huffman::new(&cl, true)?;
        let mut lens = vec![0u8; alphabet];
        let mut sym = 0usize;
        let mut prev_len = 8u8;
        let mut repeat = 0usize;
        let mut repeat_len = 0u8;
        let mut space: i32 = 32768;
        while sym < alphabet && space > 0 {
            let p = clh.decode(&mut self.br)? as u8;
            if p < 16 {
                repeat = 0;
                lens[sym] = p;
                sym += 1;
                if p != 0 {
                    prev_len = p;
                    space -= 32768 >> p;
                }
            } else {
                let extra = if p == 16 { 2 } else { 3 };
                let new_len = if p == 16 { prev_len } else { 0 };
                if repeat_len != new_len {
                    repeat = 0;
                    repeat_len = new_len;
                }
                let old = repeat;
                if repeat > 0 {
                    repeat -= 2;
                    repeat <<= extra;
                }
                repeat += self.br.read(extra)? as usize + 3;
                let delta = repeat - old;
                if sym + delta > alphabet {
                    return Err(Error::Invalid("repetição passa do alfabeto"));
                }
                lens[sym..sym + delta].fill(repeat_len);
                sym += delta;
                if repeat_len != 0 {
                    space -= (delta << (15 - repeat_len)) as i32;
                }
            }
        }
        if space != 0 {
            return Err(Error::Invalid("código de prefixo incompleto"));
        }
        Huffman::new(&lens, true)
    }

    fn simple_code(&mut self, alphabet: usize) -> Result<Huffman, Error> {
        let nsym = self.br.read(2)? as usize + 1;
        let mut abits = 0;
        while (1usize << abits) < alphabet {
            abits += 1;
        }
        let mut syms = [0usize; 4];
        for s in syms.iter_mut().take(nsym) {
            *s = self.br.read(abits)? as usize;
            if *s >= alphabet {
                return Err(Error::Invalid("símbolo fora do alfabeto"));
            }
        }
        for i in 0..nsym {
            for j in i + 1..nsym {
                if syms[i] == syms[j] {
                    return Err(Error::Invalid("símbolo repetido"));
                }
            }
        }
        let mut lens = vec![0u8; alphabet];
        match nsym {
            1 => lens[syms[0]] = 1,
            2 => {
                lens[syms[0]] = 1;
                lens[syms[1]] = 1;
            }
            3 => {
                lens[syms[0]] = 1;
                lens[syms[1]] = 2;
                lens[syms[2]] = 2;
            }
            _ => {
                if self.br.read(1)? == 0 {
                    for &s in &syms {
                        lens[s] = 2;
                    }
                } else {
                    lens[syms[0]] = 1;
                    lens[syms[1]] = 2;
                    lens[syms[2]] = 3;
                    lens[syms[3]] = 3;
                }
            }
        }
        // Um só símbolo: código de 0 bits.
        Huffman::new(&lens, true)
    }

    fn context_map(&mut self, size: usize, ntrees: u32) -> Result<Vec<u8>, Error> {
        if ntrees < 2 {
            return Ok(vec![0; size]);
        }
        let rle_max = if self.br.read(1)? == 1 {
            self.br.read(4)? + 1
        } else {
            0
        };
        let h = self.prefix_code((ntrees + rle_max) as usize)?;
        let mut map = vec![0u8; size];
        let mut i = 0;
        while i < size {
            let s = h.decode(&mut self.br)? as u32;
            if s == 0 {
                i += 1;
            } else if s <= rle_max {
                let reps = (1usize << s) + self.br.read(s)? as usize;
                if i + reps > size {
                    return Err(Error::Invalid("mapa de contexto transborda"));
                }
                i += reps; // já são zeros
            } else {
                map[i] = (s - rle_max) as u8;
                i += 1;
            }
        }
        if self.br.read(1)? == 1 {
            // Move-to-front inverso.
            let mut mtf: [u8; 256] = std::array::from_fn(|i| i as u8);
            for v in map.iter_mut() {
                let idx = *v as usize;
                let val = mtf[idx];
                *v = val;
                mtf.copy_within(0..idx, 1);
                mtf[0] = val;
            }
        }
        if map.iter().any(|&t| t as u32 >= ntrees) {
            return Err(Error::Invalid("árvore inexistente no mapa de contexto"));
        }
        Ok(map)
    }

    fn compressed(&mut self, mlen: usize) -> Result<(), Error> {
        let mut lit = self.block_switch_header()?;
        let mut cmd = self.block_switch_header()?;
        let mut dst = self.block_switch_header()?;
        let npostfix = self.br.read(2)?;
        let ndirect = self.br.read(4)? << npostfix;
        let mut modes = vec![0u8; lit.ntypes as usize];
        for m in modes.iter_mut() {
            *m = self.br.read(2)? as u8;
        }
        let ntrees_l = self.var_u8()? + 1;
        let lit_map = self.context_map(64 * lit.ntypes as usize, ntrees_l)?;
        let ntrees_d = self.var_u8()? + 1;
        let dist_map = self.context_map(4 * dst.ntypes as usize, ntrees_d)?;
        let lit_codes = (0..ntrees_l)
            .map(|_| self.prefix_code(256))
            .collect::<Result<Vec<_>, _>>()?;
        let cmd_codes = (0..cmd.ntypes)
            .map(|_| self.prefix_code(704))
            .collect::<Result<Vec<_>, _>>()?;
        let dist_alphabet = 16 + ndirect as usize + (48 << npostfix);
        let dist_codes = (0..ntrees_d)
            .map(|_| self.prefix_code(dist_alphabet))
            .collect::<Result<Vec<_>, _>>()?;
        let postfix_mask = (1u32 << npostfix) - 1;

        let mut left = mlen;
        let mut lut = &CONTEXT_LOOKUP[modes[0] as usize & 3];
        while left > 0 {
            if cmd.left == 0 {
                self.switch(&mut cmd)?;
            }
            cmd.left -= 1;
            let c = cmd_codes[cmd.cur as usize].decode(&mut self.br)? as u32;
            let (ins_code, copy_code, implicit_zero) = split_command(c);
            let (ib, ie) = INSERT_LEN[ins_code as usize];
            let insert = (ib + self.br.read(ie as u32)?) as usize;
            let (cb, ce) = COPY_LEN[copy_code as usize];
            let copy = (cb + self.br.read(ce as u32)?) as usize;
            if insert > left {
                return Err(Error::Invalid("inserção passa do bloco"));
            }
            for _ in 0..insert {
                if lit.left == 0 {
                    self.switch(&mut lit)?;
                    lut = &CONTEXT_LOOKUP[modes[lit.cur as usize] as usize & 3];
                }
                lit.left -= 1;
                let n = self.out.len();
                let p1 = if n >= 1 { self.out[n - 1] } else { 0 } as usize;
                let p2 = if n >= 2 { self.out[n - 2] } else { 0 } as usize;
                let ctx = (lut[p1] | lut[256 + p2]) as usize;
                let tree = lit_map[lit.cur as usize * 64 + ctx] as usize;
                let b = lit_codes[tree].decode(&mut self.br)? as u8;
                self.out.push(b);
            }
            left -= insert;
            if left == 0 {
                break;
            }
            let dcode = if implicit_zero {
                0
            } else {
                if dst.left == 0 {
                    self.switch(&mut dst)?;
                }
                dst.left -= 1;
                let ctx = if copy > 4 { 3 } else { copy - 2 };
                let tree = dist_map[dst.cur as usize * 4 + ctx] as usize;
                dist_codes[tree].decode(&mut self.br)? as u32
            };
            let distance = self.distance(dcode, ndirect, npostfix, postfix_mask)?;
            let max_dist = self.out.len().min(self.max_backward);
            if distance as usize > max_dist {
                let n = self.dictionary_word(distance as usize - max_dist - 1, copy)?;
                if n > left {
                    return Err(Error::Invalid("palavra do dicionário passa do bloco"));
                }
                left -= n;
                continue;
            }
            if copy > left {
                return Err(Error::Invalid("cópia passa do bloco"));
            }
            if dcode != 0 {
                self.dist_rb = [distance, self.dist_rb[0], self.dist_rb[1], self.dist_rb[2]];
            }
            let start = self.out.len() - distance as usize;
            if distance as usize >= copy {
                self.out.extend_from_within(start..start + copy);
            } else {
                for k in 0..copy {
                    let b = self.out[start + k];
                    self.out.push(b);
                }
            }
            left -= copy;
        }
        Ok(())
    }

    fn distance(
        &mut self,
        dcode: u32,
        ndirect: u32,
        npostfix: u32,
        postfix_mask: u32,
    ) -> Result<u32, Error> {
        let rb = &self.dist_rb;
        let d: i64 = match dcode {
            0 => rb[0] as i64,
            1 => rb[1] as i64,
            2 => rb[2] as i64,
            3 => rb[3] as i64,
            4..=9 => {
                let k = [-1, 1, -2, 2, -3, 3][dcode as usize - 4];
                rb[0] as i64 + k
            }
            10..=15 => {
                let k = [-1, 1, -2, 2, -3, 3][dcode as usize - 10];
                rb[1] as i64 + k
            }
            _ if dcode < 16 + ndirect => (dcode - 15) as i64,
            _ => {
                let x = dcode - ndirect - 16;
                let ndistbits = 1 + (x >> (npostfix + 1));
                let hcode = x >> npostfix;
                let lcode = x & postfix_mask;
                let offset = ((2 + (hcode & 1) as u64) << ndistbits) - 4;
                let extra = self.br.read(ndistbits)? as u64;
                (((offset + extra) << npostfix) + lcode as u64 + ndirect as u64 + 1) as i64
            }
        };
        if d <= 0 || d > u32::MAX as i64 {
            return Err(Error::Invalid("distância inválida"));
        }
        Ok(d as u32)
    }

    /// Copia uma palavra transformada do dicionário; devolve o tamanho.
    fn dictionary_word(&mut self, word_id: usize, len: usize) -> Result<usize, Error> {
        if !(4..=24).contains(&len) {
            return Err(Error::Invalid("comprimento de palavra do dicionário"));
        }
        let bits = NDBITS[len] as usize;
        let index = word_id & ((1 << bits) - 1);
        let tid = word_id >> bits;
        let &(prefix, kind, suffix) = TRANSFORMS
            .get(tid)
            .ok_or(Error::Invalid("transformação inexistente"))?;
        let off = DOFFSET[len] as usize + index * len;
        let mut word: Vec<u8> = DICT[off..off + len].to_vec();
        match kind {
            1..=9 => word.truncate(len.saturating_sub(kind as usize)),
            12..=20 => {
                let skip = (kind as usize - 11).min(word.len());
                word.drain(..skip);
            }
            10 => {
                upper(&mut word);
            }
            11 => {
                let mut i = 0;
                while i < word.len() {
                    i += upper(&mut word[i..]);
                }
            }
            _ => {}
        }
        let n = prefix.len() + word.len() + suffix.len();
        if self.out.len() + n > self.max_out {
            return Err(Error::TooLarge);
        }
        self.out.extend_from_slice(prefix);
        self.out.extend_from_slice(&word);
        self.out.extend_from_slice(suffix);
        Ok(n)
    }
}

/// Maiúscula "à moda do Brotli" do primeiro caractere UTF-8; devolve quantos
/// bytes ele ocupa.
fn upper(p: &mut [u8]) -> usize {
    if p.is_empty() {
        return 1;
    }
    if p[0] < 0xc0 {
        if p[0].is_ascii_lowercase() {
            p[0] ^= 32;
        }
        return 1;
    }
    if p[0] < 0xe0 {
        if p.len() >= 2 {
            p[1] ^= 32;
        }
        return 2;
    }
    if p.len() >= 3 {
        p[2] ^= 5;
    }
    3
}

/// Separa um código de comando (0..704) em (código de inserção, código de
/// cópia, distância implícita zero).
fn split_command(c: u32) -> (u32, u32, bool) {
    let cell = c >> 6;
    let (ins_base, copy_base, zero) = match cell {
        0 => (0, 0, true),
        1 => (0, 8, true),
        2 => (0, 0, false),
        3 => (0, 8, false),
        4 => (8, 0, false),
        5 => (8, 8, false),
        6 => (0, 16, false),
        7 => (16, 0, false),
        8 => (8, 16, false),
        9 => (16, 8, false),
        _ => (16, 16, false),
    };
    (ins_base + ((c >> 3) & 7), copy_base + (c & 7), zero)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictionary_offsets_cover_everything() {
        assert_eq!(DOFFSET[24] as usize + 24 * (1 << NDBITS[24]), DICT.len());
        // Primeira palavra de 4 letras e uma conhecida de 5.
        assert_eq!(&DICT[..4], b"time");
    }

    /// SHA-256 mínimo, só para conferir o dicionário com o valor da RFC.
    fn sha256(data: &[u8]) -> [u8; 32] {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
            0x5be0cd19,
        ];
        let mut msg = data.to_vec();
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
        for block in msg.chunks(64) {
            let mut w = [0u32; 64];
            for i in 0..16 {
                w[i] = u32::from_be_bytes([
                    block[4 * i],
                    block[4 * i + 1],
                    block[4 * i + 2],
                    block[4 * i + 3],
                ]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[i - 7])
                    .wrapping_add(s1);
            }
            let mut v = h;
            for i in 0..64 {
                let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
                let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
                let t1 = v[7]
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[i])
                    .wrapping_add(w[i]);
                let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
                let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
                let t2 = s0.wrapping_add(maj);
                v = [
                    t1.wrapping_add(t2),
                    v[0],
                    v[1],
                    v[2],
                    v[3].wrapping_add(t1),
                    v[4],
                    v[5],
                    v[6],
                ];
            }
            for (a, b) in h.iter_mut().zip(v) {
                *a = a.wrapping_add(b);
            }
        }
        let mut out = [0u8; 32];
        for (i, x) in h.iter().enumerate() {
            out[4 * i..4 * i + 4].copy_from_slice(&x.to_be_bytes());
        }
        out
    }

    #[test]
    fn dictionary_is_exact() {
        // Valor publicado no apêndice A da RFC 7932.
        let want = "20e42eb1b511c21806d4d227d07e5dd06877d8ce7b3a817f378f313653f35c70";
        let got: String = sha256(DICT).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want);
        let abc: String = sha256(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert!(abc.starts_with("ba7816bf"));
    }

    #[test]
    fn uncompressed_and_dictionary_streams() {
        // Bloco não comprimido: WBITS=16, ISLAST=0, MNIBBLES=4, MLEN-1=2,
        // ISUNCOMPRESSED=1, "abc", depois ISLAST+ISLASTEMPTY.
        // Bits (LSB primeiro): 0 | 0 | 00 | 0000000000000010 (16 bits) | 1
        let mut bits: Vec<u8> = vec![0, 0, 0, 0];
        for i in 0..16 {
            bits.push(((2u32 >> i) & 1) as u8);
        }
        bits.push(1);
        while bits.len() % 8 != 0 {
            bits.push(0);
        }
        let mut data: Vec<u8> = bits
            .chunks(8)
            .map(|c| c.iter().enumerate().fold(0u8, |a, (i, b)| a | (b << i)))
            .collect();
        data.extend_from_slice(b"abc");
        data.push(0b11); // ISLAST, ISLASTEMPTY
        assert_eq!(decompress(&data, 100).unwrap(), b"abc");
        assert!(matches!(decompress(&data, 2), Err(Error::TooLarge)));
    }

    #[test]
    fn transforms_on_dictionary_words() {
        let mut d = Decoder {
            br: Bits::new(&[]),
            out: Vec::new(),
            max_out: 1000,
            max_backward: 0,
            dist_rb: [4, 11, 15, 16],
        };
        // Palavra 0 de 4 letras ("time"), transformação 0 (identidade).
        assert_eq!(d.dictionary_word(0, 4).unwrap(), 4);
        // Transformação 9: maiúscula na primeira ("Time").
        d.dictionary_word(9 << 10, 4).unwrap();
        // Transformação 3: omite o primeiro caractere ("ime").
        d.dictionary_word(3 << 10, 4).unwrap();
        // Transformação 5: palavra + " the ".
        d.dictionary_word(5 << 10, 4).unwrap();
        assert_eq!(d.out, b"timeTimeimetime the ");
        assert!(d.dictionary_word(121 << 10, 4).is_err());
    }

    #[test]
    fn empty_stream() {
        // WBITS=16 (bit 0), ISLAST=1, ISLASTEMPTY=1.
        assert_eq!(decompress(&[0x06], 10).unwrap(), b"");
    }

    #[test]
    fn command_cells() {
        assert_eq!(split_command(0), (0, 0, true));
        assert_eq!(split_command(127), (7, 15, true));
        assert_eq!(split_command(128), (0, 0, false));
        assert_eq!(split_command(703), (23, 23, false));
        assert_eq!(split_command(400), (2, 16, false));
    }
}
