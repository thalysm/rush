//! Fax do CCITT: grupo 3 (uma e duas dimensões) e grupo 4. Também é a
//! codificação MMR do JBIG2.

pub struct Params {
    pub k: i64,
    pub columns: usize,
    pub rows: usize,
    pub align: bool,
    pub black_is_1: bool,
}

const MAX_ROWS: usize = 1 << 17;

/// Tamanhos e códigos das carreiras: (comprimento, bits, código).
#[rustfmt::skip]
const WHITE: [(u16, u8, u16); 91] = [
    (0,8,0x35),(1,6,0x7),(2,4,0x7),(3,4,0x8),(4,4,0xb),(5,4,0xc),(6,4,0xe),(7,4,0xf),(8,5,0x13),(9,5,0x14),
    (10,5,0x7),(11,5,0x8),(12,6,0x8),(13,6,0x3),(14,6,0x34),(15,6,0x35),(16,6,0x2a),(17,6,0x2b),(18,7,0x27),(19,7,0xc),
    (20,7,0x8),(21,7,0x17),(22,7,0x3),(23,7,0x4),(24,7,0x28),(25,7,0x2b),(26,7,0x13),(27,7,0x24),(28,7,0x18),(29,8,0x2),
    (30,8,0x3),(31,8,0x1a),(32,8,0x1b),(33,8,0x12),(34,8,0x13),(35,8,0x14),(36,8,0x15),(37,8,0x16),(38,8,0x17),(39,8,0x28),
    (40,8,0x29),(41,8,0x2a),(42,8,0x2b),(43,8,0x2c),(44,8,0x2d),(45,8,0x4),(46,8,0x5),(47,8,0xa),(48,8,0xb),(49,8,0x52),
    (50,8,0x53),(51,8,0x54),(52,8,0x55),(53,8,0x24),(54,8,0x25),(55,8,0x58),(56,8,0x59),(57,8,0x5a),(58,8,0x5b),(59,8,0x4a),
    (60,8,0x4b),(61,8,0x32),(62,8,0x33),(63,8,0x34),(64,5,0x1b),(128,5,0x12),(192,6,0x17),(256,7,0x37),(320,8,0x36),(384,8,0x37),
    (448,8,0x64),(512,8,0x65),(576,8,0x68),(640,8,0x67),(704,9,0xcc),(768,9,0xcd),(832,9,0xd2),(896,9,0xd3),(960,9,0xd4),(1024,9,0xd5),
    (1088,9,0xd6),(1152,9,0xd7),(1216,9,0xd8),(1280,9,0xd9),(1344,9,0xda),(1408,9,0xdb),(1472,9,0x98),(1536,9,0x99),(1600,9,0x9a),(1664,6,0x18),
    (1728,9,0x9b),
];
#[rustfmt::skip]
const BLACK: [(u16, u8, u16); 91] = [
    (0,10,0x37),(1,3,0x2),(2,2,0x3),(3,2,0x2),(4,3,0x3),(5,4,0x3),(6,4,0x2),(7,5,0x3),(8,6,0x5),(9,6,0x4),
    (10,7,0x4),(11,7,0x5),(12,7,0x7),(13,8,0x4),(14,8,0x7),(15,9,0x18),(16,10,0x17),(17,10,0x18),(18,10,0x8),(19,11,0x67),
    (20,11,0x68),(21,11,0x6c),(22,11,0x37),(23,11,0x28),(24,11,0x17),(25,11,0x18),(26,12,0xca),(27,12,0xcb),(28,12,0xcc),(29,12,0xcd),
    (30,12,0x68),(31,12,0x69),(32,12,0x6a),(33,12,0x6b),(34,12,0xd2),(35,12,0xd3),(36,12,0xd4),(37,12,0xd5),(38,12,0xd6),(39,12,0xd7),
    (40,12,0x6c),(41,12,0x6d),(42,12,0xda),(43,12,0xdb),(44,12,0x54),(45,12,0x55),(46,12,0x56),(47,12,0x57),(48,12,0x64),(49,12,0x65),
    (50,12,0x52),(51,12,0x53),(52,12,0x24),(53,12,0x37),(54,12,0x38),(55,12,0x27),(56,12,0x28),(57,12,0x58),(58,12,0x59),(59,12,0x2b),
    (60,12,0x2c),(61,12,0x5a),(62,12,0x66),(63,12,0x67),(64,10,0xf),(128,12,0xc8),(192,12,0xc9),(256,12,0x5b),(320,12,0x33),(384,12,0x34),
    (448,12,0x35),(512,13,0x6c),(576,13,0x6d),(640,13,0x4a),(704,13,0x4b),(768,13,0x4c),(832,13,0x4d),(896,13,0x72),(960,13,0x73),(1024,13,0x74),
    (1088,13,0x75),(1152,13,0x76),(1216,13,0x77),(1280,13,0x52),(1344,13,0x53),(1408,13,0x54),(1472,13,0x55),(1536,13,0x5a),(1600,13,0x5b),(1664,13,0x64),
    (1728,13,0x65),
];
/// Carreiras longas, iguais para as duas cores.
#[rustfmt::skip]
const LONG: [(u16, u8, u16); 13] = [
    (1792,11,0x8),(1856,11,0xc),(1920,11,0xd),(1984,12,0x12),(2048,12,0x13),(2112,12,0x14),(2176,12,0x15),
    (2240,12,0x16),(2304,12,0x17),(2368,12,0x1c),(2432,12,0x1d),(2496,12,0x1e),(2560,12,0x1f),
];

struct Bits<'a> {
    d: &'a [u8],
    /// Posição em bits.
    at: usize,
}

impl Bits<'_> {
    /// Os próximos `n` ≤ 24 bits (zeros depois do fim).
    fn peek(&self, n: usize) -> u32 {
        let i = self.at / 8;
        let b = |k: usize| self.d.get(i + k).copied().unwrap_or(0) as u32;
        let v = b(0) << 24 | b(1) << 16 | b(2) << 8 | b(3);
        v << (self.at % 8) >> (32 - n)
    }

    fn done(&self) -> bool {
        self.at >= self.d.len() * 8
    }
}

/// Índice de 13 bits → (carreira, bits). 0 bits = inválido.
fn table(codes: &[(u16, u8, u16)]) -> Vec<(u16, u8)> {
    let mut t = vec![(0, 0); 1 << 13];
    for &(run, len, code) in codes.iter().chain(&LONG) {
        let s = 13 - len as usize;
        let at = (code as usize) << s;
        t[at..at + (1 << s)].fill((run, len));
    }
    t
}

enum Mode {
    Pass,
    Horizontal,
    Vertical(i32),
    /// Fim, extensão ou lixo.
    End,
}

pub struct Decoder<'a> {
    b: Bits<'a>,
    white: Vec<(u16, u8)>,
    black: Vec<(u16, u8)>,
    w: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(d: &'a [u8], w: usize) -> Decoder<'a> {
        Decoder {
            b: Bits { d, at: 0 },
            white: table(&WHITE),
            black: table(&BLACK),
            w,
        }
    }

    fn run(&mut self, black: bool) -> Option<usize> {
        let t = if black { &self.black } else { &self.white };
        let mut total = 0usize;
        loop {
            let (run, len) = t[self.b.peek(13) as usize];
            if len == 0 {
                return None;
            }
            self.b.at += len as usize;
            total += run as usize;
            if run < 64 {
                return Some(total);
            }
            if total > self.w + 2560 {
                return None;
            }
        }
    }

    fn mode(&mut self) -> Mode {
        let v = self.b.peek(7);
        let (m, n) = match v {
            _ if v >> 6 == 1 => (Mode::Vertical(0), 1),
            _ if v >> 4 == 0b011 => (Mode::Vertical(1), 3),
            _ if v >> 4 == 0b010 => (Mode::Vertical(-1), 3),
            _ if v >> 4 == 0b001 => (Mode::Horizontal, 3),
            _ if v >> 3 == 0b0001 => (Mode::Pass, 4),
            _ if v >> 1 == 0b000011 => (Mode::Vertical(2), 6),
            _ if v >> 1 == 0b000010 => (Mode::Vertical(-2), 6),
            0b0000011 => (Mode::Vertical(3), 7),
            0b0000010 => (Mode::Vertical(-3), 7),
            _ => (Mode::End, 0),
        };
        self.b.at += n;
        m
    }

    /// Linha em duas dimensões. As linhas são listas de mudanças de cor
    /// (posições crescentes, a 1ª é onde começa o preto).
    fn row_2d(&mut self, prev: &[usize], cur: &mut Vec<usize>) -> bool {
        cur.clear();
        let w = self.w;
        let mut a0 = 0usize;
        let mut first = true;
        let mut black = false;
        let mut i = 0usize;
        while a0 < w {
            // b1: 1ª mudança da linha de cima à direita de a0, da cor oposta.
            while i > 0 && prev.get(i - 1).is_some_and(|p| *p > a0) {
                i -= 1;
            }
            while prev
                .get(i)
                .is_some_and(|p| (*p <= a0 && !(first && *p == 0)) || (i & 1 == 1) != black)
            {
                i += 1;
            }
            let b1 = prev.get(i).copied().unwrap_or(w);
            match self.mode() {
                Mode::Pass => {
                    a0 = prev.get(i + 1).copied().unwrap_or(w);
                    first = false;
                }
                Mode::Horizontal => {
                    let (Some(r1), Some(r2)) = (self.run(black), self.run(!black)) else {
                        return false;
                    };
                    let a1 = (a0 + r1).min(w);
                    let a2 = (a1 + r2).min(w);
                    cur.push(a1);
                    cur.push(a2);
                    a0 = a2;
                    first = false;
                }
                Mode::Vertical(d) => {
                    let a1 = (b1 as i64 + d as i64).clamp(a0 as i64, w as i64) as usize;
                    cur.push(a1);
                    a0 = a1;
                    black = !black;
                    first = false;
                }
                Mode::End => return false,
            }
        }
        true
    }

    fn row_1d(&mut self, cur: &mut Vec<usize>) -> bool {
        cur.clear();
        let (mut at, mut black) = (0, false);
        while at < self.w {
            let Some(r) = self.run(black) else {
                return false;
            };
            at = (at + r).min(self.w);
            cur.push(at);
            black = !black;
        }
        true
    }

    /// Pula o EOL, se vem um (com os zeros de enchimento antes).
    fn eol(&mut self) -> bool {
        let start = self.b.at;
        let mut zeros = 0;
        while !self.b.done() {
            let bit = self.b.peek(1);
            self.b.at += 1;
            if bit == 1 {
                if zeros >= 11 {
                    return true;
                }
                break;
            }
            zeros += 1;
        }
        self.b.at = start;
        false
    }

    /// Bytes consumidos, para o que vem depois (JBIG2).
    pub fn used(&self) -> usize {
        self.b.at.div_ceil(8)
    }

    /// Fim de bloco do grupo 4 (`EOFB`), se está aqui.
    pub fn skip_eofb(&mut self) {
        if self.b.peek(24) == 0x001001 {
            self.b.at += 24;
        }
    }
}

/// Preenche de 1 os trechos pretos.
fn paint(cur: &[usize], w: usize, row: &mut [u8]) {
    for p in cur.chunks(2) {
        let (a, b) = (p[0].min(w), p.get(1).copied().unwrap_or(w).min(w));
        let mut x = a;
        while x < b {
            if x % 8 == 0 && b - x >= 8 {
                row[x / 8] = 0xff;
                x += 8;
            } else {
                row[x / 8] |= 0x80 >> (x % 8);
                x += 1;
            }
        }
    }
}

/// Grupo 4 com `h` linhas: 1 = preto. Devolve os bits e os bytes lidos.
pub fn mmr(d: &[u8], w: usize, h: usize) -> (Vec<u8>, usize) {
    let stride = w.div_ceil(8);
    let mut out = vec![0u8; stride * h];
    let mut dec = Decoder::new(d, w);
    let (mut prev, mut cur) = (Vec::new(), Vec::new());
    for y in 0..h {
        if !dec.row_2d(&prev, &mut cur) {
            break;
        }
        paint(&cur, w, &mut out[y * stride..(y + 1) * stride]);
        std::mem::swap(&mut prev, &mut cur);
    }
    dec.skip_eofb();
    (out, dec.used())
}

/// Devolve as linhas com 1 bit por pixel, na polaridade do PDF.
pub fn decode(d: &[u8], p: &Params) -> Vec<u8> {
    let w = p.columns.clamp(1, 1 << 16);
    let stride = w.div_ceil(8);
    let max = if p.rows > 0 {
        p.rows.min(MAX_ROWS)
    } else {
        MAX_ROWS
    };
    let mut out: Vec<u8> = Vec::new();
    let mut dec = Decoder::new(d, w);
    let (mut prev, mut cur) = (Vec::new(), Vec::new());
    let mut bad = 0;
    while out.len() / stride < max && !dec.b.done() {
        if p.align {
            dec.b.at = dec.b.at.next_multiple_of(8);
        }
        let ok = if p.k < 0 {
            if dec.b.peek(24) == 0x001001 {
                break;
            }
            dec.row_2d(&prev, &mut cur)
        } else {
            let mut eols = 0;
            while dec.eol() {
                eols += 1;
                // Seis EOL: fim da página (o bit de modo vem entre eles).
                if eols >= 2 && p.k == 0 && eols >= 6 {
                    break;
                }
                if p.k > 0 && dec.b.peek(13) == 0x1001 {
                    dec.b.at += 1;
                }
            }
            if eols >= 6 || dec.b.done() {
                break;
            }
            let two = p.k > 0 && {
                let v = dec.b.peek(1) == 0;
                dec.b.at += 1;
                v
            };
            if two {
                dec.row_2d(&prev, &mut cur)
            } else {
                dec.row_1d(&mut cur)
            }
        };
        let at = out.len();
        out.resize(at + stride, 0);
        if ok {
            bad = 0;
            paint(&cur, w, &mut out[at..]);
            std::mem::swap(&mut prev, &mut cur);
            continue;
        }
        // Linha estragada: repete a anterior; no grupo 4 não há como
        // retomar, no grupo 3 procura o EOL seguinte.
        if p.k < 0 {
            out.truncate(at);
            break;
        }
        paint(&prev, w, &mut out[at..]);
        bad += 1;
        if bad > 100 {
            break;
        }
        while !dec.b.done() && dec.b.peek(12) != 1 {
            dec.b.at += 1;
        }
    }
    if p.rows > 0 {
        out.resize(stride * p.rows.min(MAX_ROWS), 0);
    }
    if !p.black_is_1 {
        for b in &mut out {
            *b = !*b;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| *c == '0' || *c == '1').collect();
        s.as_bytes()
            .chunks(8)
            .map(|c| {
                c.iter()
                    .enumerate()
                    .fold(0, |v, (i, b)| v | (b - b'0') << (7 - i))
            })
            .collect()
    }

    #[test]
    fn group4_and_group3() {
        let mut p = Params {
            k: -1,
            columns: 16,
            rows: 0,
            align: false,
            black_is_1: true,
        };
        // Horizontal branco 4, preto 3, depois V0 até o fim; linha igual;
        // linha com as bordas em +1 e -1.
        let d = bits("001 1011 10 1 | 1 1 1 | 011 010 1 | 000000000001 000000000001");
        let o = decode(&d, &p);
        assert_eq!(o, [0x0e, 0, 0x0e, 0, 0x04, 0]);
        // Grupo 3 de uma dimensão: branco 0, preto 16; branco 16.
        p.k = 0;
        let d = bits("00110101 0000010111 | 101010");
        assert_eq!(decode(&d, &p), [0xff, 0xff, 0, 0]);
        // Lixo não trava nem estoura.
        for k in [-1, 0, 1] {
            p.k = k;
            let junk: Vec<u8> = (0..4000u32)
                .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
                .collect();
            decode(&junk, &p);
        }
    }
}
