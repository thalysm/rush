//! Codificador PNG próprio (`toDataURL`/`toBlob`).
//!
//! RGBA de 8 bits (tipo de cor 6). Cada linha usa o filtro com a menor
//! soma dos valores absolutos (a heurística recomendada pela própria
//! especificação do PNG). O zlib usa deflate com Huffman fixo e LZ77 por
//! tabela de hash com cadeias curtas; se não compensar, blocos armazenados.

/// Codificador PNG próprio: RGBA8 (sem pré-multiplicação) → PNG (cor 6, 8
/// bits), zlib com deflate (Huffman fixo + LZ77 com tabela de hash), filtros
/// por linha escolhidos pela heurística da soma mínima, CRC32 e Adler32.
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = width as usize * 4;
    let need = stride * height as usize;
    let mut pixels = rgba[..need.min(rgba.len())].to_vec();
    pixels.resize(need, 0);
    let mut raw = Vec::with_capacity(need + height as usize);
    let zero = vec![0u8; stride];
    let mut cand = vec![0u8; stride];
    let mut best = vec![0u8; stride];
    for y in 0..height as usize {
        let row = &pixels[y * stride..(y + 1) * stride];
        let prev = if y > 0 {
            &pixels[(y - 1) * stride..y * stride]
        } else {
            &zero[..]
        };
        let mut best_f = 0u8;
        let mut best_sum = u64::MAX;
        for f in 0..5u8 {
            filter(f, row, prev, &mut cand);
            let sum: u64 = cand.iter().map(|&b| (b as i8).unsigned_abs() as u64).sum();
            if sum < best_sum {
                best_sum = sum;
                best_f = f;
                std::mem::swap(&mut best, &mut cand);
            }
        }
        raw.push(best_f);
        raw.extend_from_slice(&best);
    }
    let mut out = Vec::with_capacity(raw.len() / 2 + 64);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Data URL: `data:image/png;base64,...`.
pub fn png_data_url(png: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(22 + png.len().div_ceil(3) * 4);
    s.push_str("data:image/png;base64,");
    for c in png.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        s.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    s
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Filtro `f` da linha (bytes por pixel = 4).
fn filter(f: u8, row: &[u8], prev: &[u8], out: &mut [u8]) {
    for i in 0..row.len() {
        let a = if i >= 4 { row[i - 4] } else { 0 };
        let b = prev[i];
        let c = if i >= 4 { prev[i - 4] } else { 0 };
        out[i] = row[i].wrapping_sub(match f {
            0 => 0,
            1 => a,
            2 => b,
            3 => ((a as u16 + b as u16) / 2) as u8,
            _ => paeth(a, b, c),
        });
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let (pa, pb, pc) = (
        (p - a as i16).abs(),
        (p - b as i16).abs(),
        (p - c as i16).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// CRC-32 (polinômio 0xEDB88320), como no PNG e no zlib.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (n, e) in t.iter_mut().enumerate() {
            let mut c = n as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *e = c;
        }
        t
    });
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c = t[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for block in data.chunks(5552) {
        for &x in block {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// Fluxo zlib: cabeçalho, deflate e Adler-32.
fn zlib(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x9c];
    let fixed = deflate_fixed(data);
    if fixed.len() < data.len() + data.len() / 65535 * 5 + 5 {
        out.extend_from_slice(&fixed);
    } else {
        deflate_stored(data, &mut out);
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn deflate_stored(data: &[u8], out: &mut Vec<u8>) {
    let mut chunks = data.chunks(65535).peekable();
    if chunks.peek().is_none() {
        out.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
        return;
    }
    while let Some(c) = chunks.next() {
        out.push(chunks.peek().is_none() as u8);
        let n = c.len() as u16;
        out.extend_from_slice(&n.to_le_bytes());
        out.extend_from_slice(&(!n).to_le_bytes());
        out.extend_from_slice(c);
    }
}

/// Escritor de bits (do menos significativo para o mais).
struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn put(&mut self, v: u32, len: u32) {
        self.acc |= (v as u64) << self.n;
        self.n += len;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// Código de Huffman (escrito do bit mais significativo).
    fn code(&mut self, code: u32, len: u32) {
        let rev = code.reverse_bits() >> (32 - len);
        self.put(rev, len);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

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

fn lit(b: &mut Bits, v: u32) {
    match v {
        0..=143 => b.code(0x30 + v, 8),
        144..=255 => b.code(0x190 + v - 144, 9),
        256..=279 => b.code(v - 256, 7),
        _ => b.code(0xc0 + v - 280, 8),
    }
}

fn put_match(b: &mut Bits, len: usize, dist: usize) {
    let li = LEN_BASE.partition_point(|&x| x as usize <= len) - 1;
    lit(b, 257 + li as u32);
    b.put((len - LEN_BASE[li] as usize) as u32, LEN_EXTRA[li] as u32);
    let di = DIST_BASE.partition_point(|&x| x as usize <= dist) - 1;
    b.code(di as u32, 5);
    b.put(
        (dist - DIST_BASE[di] as usize) as u32,
        DIST_EXTRA[di] as u32,
    );
}

/// Um bloco deflate com Huffman fixo; LZ77 guloso com tabela de hash de 3
/// bytes e cadeias de até 32 candidatos.
fn deflate_fixed(data: &[u8]) -> Vec<u8> {
    const WINDOW: usize = 32768;
    const HBITS: u32 = 15;
    const CHAIN: usize = 32;
    let mut b = Bits {
        out: Vec::with_capacity(data.len() / 3 + 16),
        acc: 0,
        n: 0,
    };
    b.put(1, 1); // BFINAL
    b.put(1, 2); // BTYPE = 01 (fixo)
    let n = data.len();
    // Cadeias por posição módulo a janela (como o zlib): `prev` só guarda
    // a janela; uma entrada sobrescrita aponta para frente e encerra a cadeia.
    const NONE: u32 = u32::MAX;
    let mut head = vec![NONE; 1 << HBITS];
    let mut prev = vec![NONE; WINDOW];
    let hash = |i: usize| {
        let v = (data[i] as u32) << 16 | (data[i + 1] as u32) << 8 | data[i + 2] as u32;
        (v.wrapping_mul(0x9E37_79B1) >> (32 - HBITS)) as usize
    };
    let insert = |i: usize, head: &mut [u32], prev: &mut [u32]| {
        if i + 2 < n {
            let h = hash(i);
            prev[i % WINDOW] = head[h];
            head[h] = i as u32;
        }
    };
    let mut i = 0;
    while i < n {
        let mut best = (0usize, 0usize);
        if i + 2 < n {
            let mut cand = head[hash(i)] as usize;
            let max = (n - i).min(258);
            let mut tries = 0;
            while cand < i && i - cand <= WINDOW && tries < CHAIN {
                if data[cand + best.0.min(max - 1)] == data[i + best.0.min(max - 1)] {
                    let l = data[cand..cand + max]
                        .iter()
                        .zip(&data[i..i + max])
                        .take_while(|(a, b)| a == b)
                        .count();
                    if l > best.0 {
                        best = (l, i - cand);
                        if l == max {
                            break;
                        }
                    }
                }
                let next = prev[cand % WINDOW];
                if next == NONE || next as usize >= cand {
                    break;
                }
                cand = next as usize;
                tries += 1;
            }
        }
        if best.0 >= 3 {
            put_match(&mut b, best.0, best.1);
            for k in i..i + best.0 {
                insert(k, &mut head, &mut prev);
            }
            i += best.0;
        } else {
            lit(&mut b, data[i] as u32);
            insert(i, &mut head, &mut prev);
            i += 1;
        }
    }
    lit(&mut b, 256);
    b.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn base64() {
        assert_eq!(png_data_url(b"Man"), "data:image/png;base64,TWFu");
        assert_eq!(png_data_url(b"Ma"), "data:image/png;base64,TWE=");
        assert_eq!(png_data_url(b"M"), "data:image/png;base64,TQ==");
    }
}
