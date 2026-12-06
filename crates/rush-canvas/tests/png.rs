//! PNG: assinatura, IHDR, CRC dos chunks e ida e volta dos pixels por um
//! inflate mínimo (blocos armazenados e Huffman fixo) escrito aqui.

use rush_canvas::*;

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> u32 {
        let b = (self.d[self.pos / 8] >> (self.pos % 8)) & 1;
        self.pos += 1;
        b as u32
    }

    fn bits(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |acc, i| acc | (self.bit() << i))
    }

    /// Código de Huffman lido do bit mais significativo.
    fn code(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |acc, _| (acc << 1) | self.bit())
    }

    fn fixed_symbol(&mut self) -> u32 {
        let mut c = self.code(7);
        if c <= 23 {
            return 256 + c;
        }
        c = (c << 1) | self.bit();
        if (0x30..=0xbf).contains(&c) {
            return c - 0x30;
        }
        if (0xc0..=0xc7).contains(&c) {
            return 280 + c - 0xc0;
        }
        c = (c << 1) | self.bit();
        assert!((0x190..=0x1ff).contains(&c), "código inválido");
        144 + c - 0x190
    }
}

const LEN_BASE: [u32; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u32; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u32; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u32; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn inflate(d: &[u8]) -> (Vec<u8>, usize) {
    let mut r = Bits { d, pos: 0 };
    let mut out = Vec::new();
    loop {
        let last = r.bits(1);
        match r.bits(2) {
            0 => {
                r.pos = r.pos.div_ceil(8) * 8;
                let len = r.bits(16) as usize;
                let nlen = r.bits(16) as usize;
                assert_eq!(len, !nlen & 0xffff);
                let start = r.pos / 8;
                out.extend_from_slice(&d[start..start + len]);
                r.pos += len * 8;
            }
            1 => loop {
                let s = r.fixed_symbol();
                if s < 256 {
                    out.push(s as u8);
                } else if s == 256 {
                    break;
                } else {
                    let i = (s - 257) as usize;
                    let len = (LEN_BASE[i] + r.bits(LEN_EXTRA[i])) as usize;
                    let di = r.code(5) as usize;
                    let dist = (DIST_BASE[di] + r.bits(DIST_EXTRA[di])) as usize;
                    assert!(dist <= out.len());
                    for _ in 0..len {
                        out.push(out[out.len() - dist]);
                    }
                }
            },
            t => panic!("bloco tipo {t} inesperado"),
        }
        if last == 1 {
            break;
        }
    }
    (out, r.pos.div_ceil(8))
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

/// Decodifica o PNG gerado e confere a estrutura; devolve (w, h, rgba).
fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
    assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let mut i = 8;
    let mut chunks = Vec::new();
    while i < png.len() {
        let len = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
        let kind = &png[i + 4..i + 8];
        let data = &png[i + 8..i + 8 + len];
        let crc = u32::from_be_bytes(png[i + 8 + len..i + 12 + len].try_into().unwrap());
        assert_eq!(crc, crc32(&png[i + 4..i + 8 + len]), "CRC de {kind:?}");
        chunks.push((kind.to_vec(), data.to_vec()));
        i += 12 + len;
    }
    assert_eq!(i, png.len());
    assert_eq!(chunks[0].0, b"IHDR");
    assert_eq!(chunks.last().unwrap().0, b"IEND");
    let ihdr = &chunks[0].1;
    let w = u32::from_be_bytes(ihdr[0..4].try_into().unwrap());
    let h = u32::from_be_bytes(ihdr[4..8].try_into().unwrap());
    assert_eq!(&ihdr[8..], &[8, 6, 0, 0, 0]);
    let z: Vec<u8> = chunks
        .iter()
        .filter(|c| c.0 == b"IDAT")
        .flat_map(|c| c.1.clone())
        .collect();
    assert_eq!(z[0] & 0x0f, 8, "deflate");
    assert_eq!(((z[0] as u16) << 8 | z[1] as u16) % 31, 0, "FCHECK");
    let (raw, used) = inflate(&z[2..]);
    let adler = u32::from_be_bytes(z[2 + used..2 + used + 4].try_into().unwrap());
    assert_eq!(adler, adler32(&raw));
    let stride = w as usize * 4;
    assert_eq!(raw.len(), (stride + 1) * h as usize);
    let mut out = vec![0u8; stride * h as usize];
    for y in 0..h as usize {
        let f = raw[y * (stride + 1)];
        let line = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        for x in 0..stride {
            let a = if x >= 4 { out[y * stride + x - 4] } else { 0 };
            let b = if y > 0 { out[(y - 1) * stride + x] } else { 0 };
            let c = if x >= 4 && y > 0 {
                out[(y - 1) * stride + x - 4]
            } else {
                0
            };
            let pred = match f {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                4 => paeth(a, b, c),
                _ => panic!("filtro {f}"),
            };
            out[y * stride + x] = line[x].wrapping_add(pred);
        }
    }
    (w, h, out)
}

#[test]
fn png_round_trip_small() {
    let (w, h) = (5u32, 3u32);
    let rgba: Vec<u8> = (0..w * h * 4).map(|i| (i * 37 % 251) as u8).collect();
    let png = encode_png(w, h, &rgba);
    assert_eq!(decode(&png), (w, h, rgba));
    assert!(png_data_url(&png).starts_with("data:image/png;base64,iVBORw0KGgo"));
}

#[test]
fn png_compresses_and_falls_back() {
    // Conteúdo repetitivo comprime bem (LZ77 + filtros).
    let (w, h) = (64u32, 64u32);
    let mut rgba = Vec::new();
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&[(x * 4) as u8, (y * 4) as u8, 128, 255]);
        }
    }
    let png = encode_png(w, h, &rgba);
    assert!(png.len() < rgba.len() / 4, "{} bytes", png.len());
    assert_eq!(decode(&png).2, rgba);
    // Ruído: blocos armazenados, ainda válido.
    let mut s = 12345u32;
    let noise: Vec<u8> = (0..32 * 32 * 4)
        .map(|_| {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (s >> 16) as u8
        })
        .collect();
    assert_eq!(decode(&encode_png(32, 32, &noise)).2, noise);
    // Vazio.
    assert_eq!(decode(&encode_png(0, 0, &[])).0, 0);
}

#[test]
fn canvas_to_png() {
    let mut ctx = Context2D::new(6, 4);
    ctx.set_fill_style(Paint::Color(Color::rgba(255, 0, 0, 128)));
    ctx.fill_rect(1.0, 1.0, 3.0, 2.0);
    let (w, h, px) = decode(&ctx.to_png());
    assert_eq!((w, h), (6, 4));
    assert_eq!(px, ctx.get_image_data(0, 0, 6, 4));
    assert_eq!(&px[(6 + 1) * 4..(6 + 1) * 4 + 4], &[255, 0, 0, 128]);
}
