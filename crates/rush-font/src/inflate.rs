//! Descompressor DEFLATE (RFC 1951) com o envelope zlib (RFC 1950), usado
//! pelas tabelas comprimidas do WOFF 1.0.

use crate::bits::{Bits, Huffman};
use crate::Error;

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// Ordem dos comprimentos do código de comprimentos.
const CL_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Descomprime um fluxo zlib, conferindo o Adler-32. `max_out` limita a
/// saída (proteção contra "bombas" de descompressão).
pub fn zlib_decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>, Error> {
    if data.len() < 6 {
        return Err(Error::Truncated);
    }
    let (cmf, flg) = (data[0], data[1]);
    if cmf & 0x0f != 8 || cmf >> 4 > 7 || ((cmf as u16) << 8 | flg as u16) % 31 != 0 {
        return Err(Error::Invalid("cabeçalho zlib"));
    }
    if flg & 0x20 != 0 {
        return Err(Error::Invalid("zlib com dicionário"));
    }
    let mut out = Vec::new();
    let used = inflate(&data[2..], &mut out, max_out)?;
    let tail = data.get(2 + used..2 + used + 4).ok_or(Error::Truncated)?;
    let want = u32::from_be_bytes([tail[0], tail[1], tail[2], tail[3]]);
    if adler32(&out) != want {
        return Err(Error::Invalid("Adler-32 não confere"));
    }
    Ok(out)
}

/// Descomprime DEFLATE cru em `out`; devolve quantos bytes de entrada usou.
pub fn inflate(data: &[u8], out: &mut Vec<u8>, max_out: usize) -> Result<usize, Error> {
    let mut br = Bits::new(data);
    loop {
        let last = br.read(1)?;
        match br.read(2)? {
            0 => stored(&mut br, out, max_out)?,
            1 => {
                let (lit, dist) = fixed_codes()?;
                codes(&mut br, out, &lit, &dist, max_out)?;
            }
            2 => {
                let (lit, dist) = dynamic_codes(&mut br)?;
                codes(&mut br, out, &lit, &dist, max_out)?;
            }
            _ => return Err(Error::Invalid("bloco DEFLATE reservado")),
        }
        if last == 1 {
            break;
        }
    }
    br.align()?;
    Ok(br.byte_pos())
}

fn stored(br: &mut Bits, out: &mut Vec<u8>, max_out: usize) -> Result<(), Error> {
    br.align()?;
    let len = br.read(16)?;
    let nlen = br.read(16)?;
    if len != !nlen & 0xffff {
        return Err(Error::Invalid("bloco armazenado com tamanho inconsistente"));
    }
    if out.len() + len as usize > max_out {
        return Err(Error::TooLarge);
    }
    br.bytes(len as usize, out)
}

fn fixed_codes() -> Result<(Huffman, Huffman), Error> {
    let mut l = [0u8; 288];
    l[..144].fill(8);
    l[144..256].fill(9);
    l[256..280].fill(7);
    l[280..].fill(8);
    Ok((Huffman::new(&l, false)?, Huffman::new(&[5u8; 30], false)?))
}

fn dynamic_codes(br: &mut Bits) -> Result<(Huffman, Huffman), Error> {
    let nlen = br.read(5)? as usize + 257;
    let ndist = br.read(5)? as usize + 1;
    let ncode = br.read(4)? as usize + 4;
    if nlen > 286 || ndist > 30 {
        return Err(Error::Invalid("contagens DEFLATE inválidas"));
    }
    let mut cl = [0u8; 19];
    for &i in &CL_ORDER[..ncode] {
        cl[i] = br.read(3)? as u8;
    }
    let clh = Huffman::new(&cl, false)?;
    let mut lengths = vec![0u8; nlen + ndist];
    let mut i = 0;
    while i < nlen + ndist {
        let sym = clh.decode(br)?;
        let (val, rep) = match sym {
            0..=15 => (sym as u8, 1),
            16 => {
                let prev = *lengths[..i]
                    .last()
                    .ok_or(Error::Invalid("repetição sem anterior"))?;
                (prev, 3 + br.read(2)? as usize)
            }
            17 => (0, 3 + br.read(3)? as usize),
            _ => (0, 11 + br.read(7)? as usize),
        };
        if i + rep > lengths.len() {
            return Err(Error::Invalid("repetição passa do fim"));
        }
        lengths[i..i + rep].fill(val);
        i += rep;
    }
    if lengths[256] == 0 {
        return Err(Error::Invalid("sem código de fim de bloco"));
    }
    Ok((
        Huffman::new(&lengths[..nlen], false)?,
        Huffman::new(&lengths[nlen..], false)?,
    ))
}

fn codes(
    br: &mut Bits,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
    max_out: usize,
) -> Result<(), Error> {
    loop {
        let sym = lit.decode(br)? as usize;
        if sym < 256 {
            if out.len() >= max_out {
                return Err(Error::TooLarge);
            }
            out.push(sym as u8);
            continue;
        }
        if sym == 256 {
            return Ok(());
        }
        let s = sym - 257;
        if s >= 29 {
            return Err(Error::Invalid("comprimento DEFLATE inválido"));
        }
        let len = LEN_BASE[s] as usize + br.read(LEN_EXTRA[s] as u32)? as usize;
        let ds = dist.decode(br)? as usize;
        if ds >= 30 {
            return Err(Error::Invalid("distância DEFLATE inválida"));
        }
        let d = DIST_BASE[ds] as usize + br.read(DIST_EXTRA[ds] as u32)? as usize;
        if d > out.len() {
            return Err(Error::Invalid("distância antes do início"));
        }
        if out.len() + len > max_out {
            return Err(Error::TooLarge);
        }
        let start = out.len() - d;
        for k in 0..len {
            let b = out[start + k];
            out.push(b);
        }
    }
}

pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_block() {
        // zlib: cabeçalho 78 01, bloco armazenado final "abc", Adler-32.
        let mut z = vec![0x78, 0x01, 0x01, 0x03, 0x00, 0xfc, 0xff, b'a', b'b', b'c'];
        z.extend_from_slice(&adler32(b"abc").to_be_bytes());
        assert_eq!(zlib_decompress(&z, 100).unwrap(), b"abc");
    }

    #[test]
    fn fixed_huffman_with_backreference() {
        // `zlib.compress(b"abcabcabcabc")` do Python (códigos fixos e uma
        // referência para trás de distância 3).
        let z = [
            0x78, 0x9c, 0x4b, 0x4c, 0x4a, 0x4e, 0x84, 0x21, 0x00, 0x1d, 0xe0, 0x04, 0x99,
        ];
        assert_eq!(zlib_decompress(&z, 100).unwrap(), b"abcabcabcabc");
    }

    #[test]
    fn dynamic_huffman() {
        // `zlib.compress(texto, 9)` de um texto com códigos dinâmicos.
        let text: Vec<u8> = (0..2000u32)
            .map(|i| b"the quick brown fox jumps over the lazy dog "[(i * 7 % 44) as usize])
            .collect();
        let z = include_bytes!("../tests/data/dynamic.zlib");
        assert_eq!(zlib_decompress(z, 1 << 20).unwrap(), text);
    }

    #[test]
    fn rejects_bad_checksum_and_limits() {
        let mut z = vec![0x78, 0x01, 0x01, 0x03, 0x00, 0xfc, 0xff, b'a', b'b', b'c'];
        z.extend_from_slice(&0u32.to_be_bytes());
        assert!(zlib_decompress(&z, 100).is_err());
        let z = [
            0x78, 0x9c, 0x4b, 0x4c, 0x4a, 0x4e, 0x84, 0x21, 0x00, 0x1d, 0xe0, 0x04, 0x99,
        ];
        assert!(matches!(zlib_decompress(&z, 5), Err(Error::TooLarge)));
    }
}
