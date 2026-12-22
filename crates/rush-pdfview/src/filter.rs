//! Filtros de fluxo que devolvem bytes. Os de imagem (`DCTDecode`,
//! `JPXDecode`, `CCITTFaxDecode`, `JBIG2Decode`) ficam para `image.rs`.
//!
//! Dados cortados ou com defeito devolvem o que já saiu: uma página com o
//! fim faltando vale mais que nenhuma.

use crate::obj::{is_space, Dict};

/// Teto da saída de um fluxo.
pub const MAX_OUT: usize = 256 << 20;

/// Parâmetros de um filtro com os números já resolvidos.
#[derive(Clone, Debug)]
pub struct Params {
    pub predictor: i64,
    pub colors: usize,
    pub bits: usize,
    pub columns: usize,
    pub early: bool,
}

impl Params {
    pub fn new(d: Option<&Dict>) -> Params {
        let int = |k: &str, or: i64| d.and_then(|d| d.int(k)).unwrap_or(or);
        Params {
            predictor: int("Predictor", 1),
            colors: int("Colors", 1).clamp(1, 64) as usize,
            bits: int("BitsPerComponent", 8).clamp(1, 16) as usize,
            columns: int("Columns", 1).clamp(1, 1 << 20) as usize,
            early: int("EarlyChange", 1) != 0,
        }
    }
}

/// Aplica um filtro de bytes. `None` se `name` não é um deles.
pub fn decode(name: &str, data: &[u8], p: &Params, max: usize) -> Option<Vec<u8>> {
    let max = max.min(MAX_OUT);
    Some(match name {
        "FlateDecode" | "Fl" => predict(flate(data, max), p),
        "LZWDecode" | "LZW" => predict(lzw(data, p.early, max), p),
        "ASCII85Decode" | "A85" => ascii85(data, max),
        "ASCIIHexDecode" | "AHx" => ascii_hex(data, max),
        "RunLengthDecode" | "RL" => run_length(data, max),
        _ => return None,
    })
}

pub fn flate(data: &[u8], max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    // Espaço a mais antes do cabeçalho aparece em arquivos de geradores ruins.
    let skip = data
        .iter()
        .take_while(|b| matches!(b, b'\r' | b'\n'))
        .count();
    let d = &data[skip..];
    let zlib =
        d.len() >= 2 && d[0] & 0x0f == 8 && (u16::from(d[0]) << 8 | u16::from(d[1])) % 31 == 0;
    let r = rush_font::inflate(if zlib { &d[2..] } else { d }, &mut out, max);
    if r.is_err() && out.is_empty() && !zlib && d.len() > 2 {
        // Cabeçalho estragado: tenta depois dele.
        let _ = rush_font::inflate(&d[2..], &mut out, max);
    }
    out
}

fn lzw(data: &[u8], early: bool, max: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    // Cada código é (posição na saída, tamanho): sem cópias da tabela.
    let mut table: Vec<(usize, usize)> = Vec::with_capacity(4096);
    let (mut acc, mut nbits, mut width) = (0u32, 0u32, 9u32);
    let mut prev: Option<(usize, usize)> = None;
    let early = usize::from(early);
    for &b in data {
        acc = acc << 8 | b as u32;
        nbits += 8;
        if nbits < width {
            continue;
        }
        nbits -= width;
        let code = (acc >> nbits & ((1 << width) - 1)) as usize;
        acc &= (1 << nbits) - 1;
        match code {
            256 => {
                table.clear();
                width = 9;
                prev = None;
                continue;
            }
            257 => break,
            _ => {}
        }
        let at = out.len();
        let len;
        if code < 256 {
            out.push(code as u8);
            len = 1;
        } else if let Some(&(s, l)) = table.get(code - 258) {
            for i in 0..l {
                out.push(out[s + i]);
            }
            len = l;
        } else {
            // Código que ainda não existe: o anterior mais a 1ª letra dele.
            let Some((s, l)) = prev.filter(|_| code - 258 == table.len()) else {
                break;
            };
            for i in 0..l {
                out.push(out[s + i]);
            }
            out.push(out[s]);
            len = l + 1;
        }
        if let Some((s, l)) = prev {
            if table.len() < 4096 - 258 {
                // A entrada nova é o anterior seguido do 1º byte deste: ele
                // já está logo depois do anterior na saída.
                table.push((s, l + 1));
            }
        }
        prev = Some((at, len));
        let next = table.len() + 258 + 1;
        width = match next + early {
            n if n > 2048 => 12,
            n if n > 1024 => 11,
            n if n > 512 => 10,
            _ => 9,
        };
        if out.len() > max {
            break;
        }
    }
    out
}

pub fn ascii85(data: &[u8], max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut acc, mut n) = (0u32, 0);
    let data = data.strip_prefix(b"<~").unwrap_or(data);
    for &b in data {
        match b {
            b'z' if n == 0 => out.extend([0; 4]),
            b'!'..=b'u' => {
                acc = acc.wrapping_mul(85).wrapping_add((b - b'!') as u32);
                n += 1;
                if n == 5 {
                    out.extend(acc.to_be_bytes());
                    (acc, n) = (0, 0);
                }
            }
            b'~' => break,
            b if is_space(b) => {}
            _ => {}
        }
        if out.len() > max {
            break;
        }
    }
    if n > 1 {
        for _ in n..5 {
            acc = acc.wrapping_mul(85).wrapping_add(84);
        }
        out.extend(&acc.to_be_bytes()[..n - 1]);
    }
    out
}

pub fn ascii_hex(data: &[u8], max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut half = None;
    for &b in data {
        if b == b'>' || out.len() > max {
            break;
        }
        let Some(v) = (b as char).to_digit(16) else {
            continue;
        };
        half = match half {
            None => Some(v),
            Some(h) => {
                out.push((h << 4 | v) as u8);
                None
            }
        };
    }
    if let Some(h) = half {
        out.push((h << 4) as u8);
    }
    out
}

fn run_length(data: &[u8], max: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&n) = data.get(i) {
        i += 1;
        match n {
            128 => break,
            0..=127 => {
                let end = (i + n as usize + 1).min(data.len());
                out.extend_from_slice(&data[i..end]);
                i = end;
            }
            _ => {
                let Some(&b) = data.get(i) else { break };
                out.extend(std::iter::repeat(b).take(257 - n as usize));
                i += 1;
            }
        }
        if out.len() > max {
            break;
        }
    }
    out
}

/// Desfaz o preditor (TIFF 2 ou os do PNG).
fn predict(mut d: Vec<u8>, p: &Params) -> Vec<u8> {
    if p.predictor <= 1 {
        return d;
    }
    let bpp = (p.colors * p.bits).div_ceil(8);
    let row = (p.colors * p.bits * p.columns).div_ceil(8);
    if p.predictor == 2 {
        for line in d.chunks_mut(row) {
            tiff(line, p);
        }
        return d;
    }
    let mut out = Vec::with_capacity(d.len());
    let mut prev = vec![0u8; row];
    for line in d.chunks(row + 1) {
        let (kind, src) = (line[0], &line[1..]);
        let mut cur = vec![0u8; row];
        cur[..src.len()].copy_from_slice(src);
        for i in 0..src.len() {
            let a = if i >= bpp { cur[i - bpp] } else { 0 };
            let b = prev[i];
            let c = if i >= bpp { prev[i - bpp] } else { 0 };
            let add = match kind {
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                4 => {
                    let (ia, ib, ic) = (a as i32, b as i32, c as i32);
                    let (pa, pb, pc) = ((ib - ic).abs(), (ia - ic).abs(), (ia + ib - 2 * ic).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                _ => 0,
            };
            cur[i] = cur[i].wrapping_add(add);
        }
        out.extend_from_slice(&cur[..src.len()]);
        prev = cur;
    }
    out
}

fn tiff(line: &mut [u8], p: &Params) {
    match p.bits {
        8 => {
            for i in p.colors..line.len() {
                line[i] = line[i].wrapping_add(line[i - p.colors]);
            }
        }
        16 => {
            let n = p.colors * 2;
            for i in (n..line.len().saturating_sub(1)).step_by(2) {
                let a = u16::from_be_bytes([line[i - n], line[i - n + 1]]);
                let b = u16::from_be_bytes([line[i], line[i + 1]]);
                line[i..i + 2].copy_from_slice(&a.wrapping_add(b).to_be_bytes());
            }
        }
        bits => {
            let mask = (1u32 << bits) - 1;
            let mut left = vec![0u32; p.colors];
            let total = line.len() * 8 / bits;
            for i in 0..total {
                let (bit, sh) = (i * bits, 8 - bits - (i * bits) % 8);
                let byte = &mut line[bit / 8];
                let v = ((*byte as u32 >> sh) + left[i % p.colors]) & mask;
                left[i % p.colors] = v;
                *byte = (*byte & !((mask << sh) as u8)) | (v << sh) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Params {
        Params::new(None)
    }

    #[test]
    fn text_filters() {
        let d = |n: &str, s: &[u8]| decode(n, s, &plain(), 1 << 20).unwrap();
        assert_eq!(d("ASCIIHexDecode", b"48 65 6C6c 6F7>"), b"Hellop");
        assert_eq!(d("ASCII85Decode", b"<~87cURD]i,\"Ebo7~>"), b"Hello World");
        assert_eq!(d("A85", b"z~>"), [0, 0, 0, 0]);
        assert_eq!(
            d("RunLengthDecode", &[2, b'a', b'b', b'c', 254, b'x', 128, 9]),
            b"abcxxx"
        );
        assert!(decode("DCTDecode", b"", &plain(), 9).is_none());
    }

    #[test]
    fn lzw_from_the_spec() {
        // Exemplo da especificação: 45 45 45 45 45 65 45 45 45 66.
        let enc = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(
            lzw(&enc, true, 99),
            [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]
        );
    }

    #[test]
    fn png_and_tiff_predictors() {
        let p = |pred, colors, bits, columns| Params {
            predictor: pred,
            colors,
            bits,
            columns,
            early: true,
        };
        let png = vec![1, 1, 1, 1, 2, 1, 1, 1, 4, 0, 0, 0];
        assert_eq!(predict(png, &p(15, 1, 8, 3)), [1, 2, 3, 2, 3, 4, 2, 3, 4]);
        assert_eq!(
            predict(vec![1, 1, 1, 5, 1, 1], &p(2, 1, 8, 3)),
            [1, 2, 3, 5, 6, 7]
        );
        assert_eq!(
            predict(vec![0b01_01_01_01], &p(2, 1, 2, 4)),
            [0b01_10_11_00]
        );
    }

    #[test]
    fn broken_flate_keeps_what_came_out() {
        assert!(flate(b"\x78\x9c\xff\xff\xff", 100).is_empty());
        assert!(flate(b"", 100).is_empty());
    }
}
