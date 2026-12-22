//! JBIG2: páginas digitalizadas em preto e branco. Regiões genéricas,
//! dicionários de símbolos, texto, meio-tom e refinamento, com codificação
//! aritmética ou MMR. As variantes de Huffman (que os geradores comuns não
//! usam) não são lidas.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ccitt;
use crate::mq::{Cx, Mq};

const MAX_PIXELS: usize = 1 << 28;
const MAX_SYMBOLS: usize = 1 << 17;

/// Bitmap com um byte por pixel (0 ou 1).
#[derive(Clone, Debug)]
struct Bm {
    w: usize,
    h: usize,
    d: Vec<u8>,
}

impl Bm {
    fn new(w: usize, h: usize, v: u8) -> Option<Bm> {
        let n = w.checked_mul(h).filter(|n| *n <= MAX_PIXELS)?;
        Some(Bm {
            w,
            h,
            d: vec![v; n],
        })
    }

    fn at(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            0
        } else {
            self.d[y as usize * self.w + x as usize] as u32
        }
    }

    fn row(&self, y: i32) -> &[u8] {
        if y < 0 || y as usize >= self.h {
            &[]
        } else {
            &self.d[y as usize * self.w..(y as usize + 1) * self.w]
        }
    }

    /// Compõe `s` em (x, y) com o operador `op` (OR, AND, XOR, XNOR, REPLACE).
    fn blit(&mut self, s: &Bm, x: i32, y: i32, op: u8) {
        for sy in 0..s.h {
            let ty = y as i64 + sy as i64;
            if ty < 0 || ty >= self.h as i64 {
                continue;
            }
            let from = (-(x as i64)).max(0) as usize;
            let to = (self.w as i64 - x as i64).clamp(0, s.w as i64) as usize;
            if from >= to {
                continue;
            }
            let src = &s.d[sy * s.w + from..sy * s.w + to];
            let at = ty as usize * self.w + (x as i64 + from as i64) as usize;
            for (d, s) in self.d[at..at + src.len()].iter_mut().zip(src) {
                *d = match op {
                    0 => *d | s,
                    1 => *d & s,
                    2 => *d ^ s,
                    3 => 1 - (*d ^ s),
                    _ => *s,
                };
            }
        }
    }

    fn from_bits(d: &[u8], w: usize, h: usize) -> Option<Bm> {
        let mut b = Bm::new(w, h, 0)?;
        let stride = w.div_ceil(8);
        for y in 0..h {
            for x in 0..w {
                b.d[y * w + x] = d
                    .get(y * stride + x / 8)
                    .map_or(0, |v| v >> (7 - x % 8) & 1);
            }
        }
        Some(b)
    }
}

struct Reader<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn n(&mut self, n: usize) -> Option<u32> {
        let s = self.d.get(self.at..self.at + n)?;
        self.at += n;
        Some(s.iter().fold(0, |v, b| v << 8 | *b as u32))
    }

    fn size(&mut self) -> Option<usize> {
        Some(self.n(4)? as usize)
    }

    fn pairs(&mut self, n: usize) -> Option<Vec<(i32, i32)>> {
        (0..n)
            .map(|_| Some((self.n(1)? as u8 as i8 as i32, self.n(1)? as u8 as i8 as i32)))
            .collect()
    }

    fn rest(&self) -> &'a [u8] {
        self.d.get(self.at..).unwrap_or(&[])
    }
}

/// Contextos dos inteiros (anexo A).
struct Ints {
    cx: HashMap<&'static str, Vec<Cx>>,
    iaid: Vec<Cx>,
}

impl Ints {
    fn new(id_bits: u32) -> Ints {
        Ints {
            cx: HashMap::new(),
            iaid: vec![Cx::default(); 1 << (id_bits + 1)],
        }
    }

    /// `None` = fora de faixa (OOB).
    fn int(&mut self, m: &mut Mq, k: &'static str) -> Option<i32> {
        let cx = self.cx.entry(k).or_insert_with(|| vec![Cx::default(); 512]);
        let mut prev = 1usize;
        let mut bit = |m: &mut Mq| {
            let b = m.bit(&mut cx[prev]);
            prev = if prev < 256 {
                prev << 1 | b as usize
            } else {
                ((prev << 1 | b as usize) & 511) | 256
            };
            b
        };
        let s = bit(m);
        let (n, base) = if bit(m) == 0 {
            (2, 0)
        } else if bit(m) == 0 {
            (4, 4)
        } else if bit(m) == 0 {
            (6, 20)
        } else if bit(m) == 0 {
            (8, 84)
        } else if bit(m) == 0 {
            (12, 340)
        } else {
            (32, 4436)
        };
        let mut v = 0i64;
        for _ in 0..n {
            v = v << 1 | bit(m) as i64;
        }
        let v = (v + base).min(i32::MAX as i64) as i32;
        match (s, v) {
            (0, v) => Some(v),
            (_, 0) => None,
            (_, v) => Some(-v),
        }
    }

    fn id(&mut self, m: &mut Mq, bits: u32) -> usize {
        let mut prev = 1usize;
        for _ in 0..bits {
            prev = prev << 1 | m.bit(&mut self.iaid[prev]) as usize;
        }
        prev - (1 << bits)
    }
}

/// Região genérica com codificação aritmética.
#[allow(clippy::too_many_arguments)]
fn generic(
    m: &mut Mq,
    cx: &mut [Cx],
    w: usize,
    h: usize,
    t: u8,
    tpgd: bool,
    at: &[(i32, i32)],
    skip: Option<&Bm>,
) -> Option<Bm> {
    // Janelas por linha (bits, até que x à direita) e onde ficam os pixels
    // adaptáveis, na ordem de leitura das figuras 3 a 6 da norma.
    struct T {
        r2: (u32, i32),
        r1: (u32, i32),
        r0: u32,
        at: &'static [(u32, i32, i32)],
        sltp: usize,
    }
    let t = match t {
        0 => T {
            r2: (5, 2),
            r1: (7, 3),
            r0: 4,
            at: &[(4, 3, -1), (10, -3, -1), (11, 2, -2), (15, -2, -2)],
            sltp: 0x9b25,
        },
        1 => T {
            r2: (4, 2),
            r1: (6, 3),
            r0: 3,
            at: &[(3, 3, -1)],
            sltp: 0x0795,
        },
        2 => T {
            r2: (3, 1),
            r1: (5, 2),
            r0: 2,
            at: &[(2, 2, -1)],
            sltp: 0x00e5,
        },
        _ => T {
            r2: (0, 0),
            r1: (6, 2),
            r0: 4,
            at: &[(4, 2, -1)],
            sltp: 0x0195,
        },
    };
    let mut b = Bm::new(w, h, 0)?;
    // Pixels adaptáveis fora do lugar padrão.
    let moved: Vec<(u32, i32, i32)> =
        t.at.iter()
            .zip(at)
            .filter(|(n, a)| (n.1, n.2) != **a)
            .map(|(n, a)| (n.0, a.0, a.1))
            .collect();
    let clear = !moved.iter().fold(0u32, |v, m| v | 1 << m.0);
    let mut ltp = 0;
    for y in 0..h as i32 {
        if tpgd {
            ltp ^= m.bit(&mut cx[t.sltp]);
            if ltp == 1 {
                if y > 0 {
                    let from = (y as usize - 1) * w;
                    b.d.copy_within(from..from + w, from + w);
                }
                continue;
            }
        }
        if m.exhausted() {
            break;
        }
        let get = |r: &[u8], x: i32| r.get(x as usize).copied().unwrap_or(0) as u32;
        // Janelas antes do 1º pixel: já com o que está à direita de x-1.
        let (mut v2, mut v1, mut v0) = (0u32, 0u32, 0u32);
        for x in 0..t.r2.1 {
            v2 = v2 << 1 | get(b.row(y - 2), x);
        }
        for x in 0..t.r1.1 {
            v1 = v1 << 1 | get(b.row(y - 1), x);
        }
        let (m2, m1, m0) = ((1 << t.r2.0) - 1, (1 << t.r1.0) - 1, (1 << t.r0) - 1);
        for x in 0..w as i32 {
            if t.r2.0 > 0 {
                v2 = (v2 << 1 | get(b.row(y - 2), x + t.r2.1)) & m2;
            }
            v1 = (v1 << 1 | get(b.row(y - 1), x + t.r1.1)) & m1;
            let mut c = v2 << (t.r1.0 + t.r0) | v1 << t.r0 | v0;
            if !moved.is_empty() {
                c &= clear;
                for (bit, dx, dy) in &moved {
                    c |= b.at(x + dx, y + dy) << bit;
                }
            }
            let v = if skip.is_some_and(|s| s.at(x, y) == 1) {
                0
            } else {
                m.bit(&mut cx[c as usize])
            };
            b.d[y as usize * w + x as usize] = v as u8;
            v0 = (v0 << 1 | v) & m0;
        }
    }
    Some(b)
}

struct Refine<'a> {
    template: u8,
    tpgr: bool,
    at: &'a [(i32, i32)],
}

/// Refina `r` (deslocado por `dx`, `dy`).
#[allow(clippy::too_many_arguments)]
fn refine(
    m: &mut Mq,
    cx: &mut [Cx],
    w: usize,
    h: usize,
    r: &Bm,
    dx: i32,
    dy: i32,
    p: &Refine,
) -> Option<Bm> {
    let mut b = Bm::new(w, h, 0)?;
    let at = |i: usize| p.at.get(i).copied().unwrap_or((-1, -1));
    let (a0, a1) = (at(0), at(1));
    let mut ltp = 0;
    for y in 0..h as i32 {
        if p.tpgr {
            // Contexto em que só o pixel central da referência é 1.
            ltp ^= m.bit(&mut cx[if p.template == 0 { 0x10 } else { 0x08 }]);
        }
        if m.exhausted() {
            break;
        }
        for x in 0..w as i32 {
            let (u, v) = (x - dx, y - dy);
            if ltp == 1 {
                let c = r.at(u, v);
                if (-1..=1).all(|j| (-1..=1).all(|i| r.at(u + i, v + j) == c)) {
                    b.d[y as usize * w + x as usize] = c as u8;
                    continue;
                }
            }
            let c = if p.template == 0 {
                b.at(x + a0.0, y + a0.1) << 12
                    | b.at(x, y - 1) << 11
                    | b.at(x + 1, y - 1) << 10
                    | b.at(x - 1, y) << 9
                    | r.at(u + a1.0, v + a1.1) << 8
                    | r.at(u, v - 1) << 7
                    | r.at(u + 1, v - 1) << 6
                    | r.at(u - 1, v) << 5
                    | r.at(u, v) << 4
                    | r.at(u + 1, v) << 3
                    | r.at(u - 1, v + 1) << 2
                    | r.at(u, v + 1) << 1
                    | r.at(u + 1, v + 1)
            } else {
                b.at(x - 1, y - 1) << 9
                    | b.at(x, y - 1) << 8
                    | b.at(x + 1, y - 1) << 7
                    | b.at(x - 1, y) << 6
                    | r.at(u, v - 1) << 5
                    | r.at(u - 1, v) << 4
                    | r.at(u, v) << 3
                    | r.at(u + 1, v) << 2
                    | r.at(u, v + 1) << 1
                    | r.at(u + 1, v + 1)
            };
            b.d[y as usize * w + x as usize] = m.bit(&mut cx[c as usize]) as u8;
        }
    }
    Some(b)
}

struct Text<'a> {
    w: usize,
    h: usize,
    count: usize,
    refines: bool,
    log_strips: u32,
    corner: u8,
    transposed: bool,
    op: u8,
    default: u8,
    offset: i32,
    id_bits: u32,
    refine: Refine<'a>,
}

fn text(m: &mut Mq, ints: &mut Ints, gr: &mut [Cx], syms: &[Rc<Bm>], p: &Text) -> Option<Bm> {
    let mut b = Bm::new(p.w, p.h, p.default)?;
    let strips = 1i32 << p.log_strips;
    let mut t = -(ints.int(m, "DT")?.wrapping_mul(strips));
    let mut first = 0i32;
    let mut n = 0;
    while n < p.count && !m.exhausted() {
        t = t.wrapping_add(ints.int(m, "DT")?.wrapping_mul(strips));
        first = first.wrapping_add(ints.int(m, "FS")?);
        let mut s = first;
        loop {
            let ct = if p.log_strips == 0 {
                0
            } else {
                ints.int(m, "IT")?
            };
            let y = t.wrapping_add(ct);
            let id = ints.id(m, p.id_bits);
            let ri = p.refines && ints.int(m, "RI")? != 0;
            let sym = syms.get(id)?;
            let sym = if ri {
                let (rw, rh) = (ints.int(m, "RDW")?, ints.int(m, "RDH")?);
                let (rx, ry) = (ints.int(m, "RDX")?, ints.int(m, "RDY")?);
                let w = usize::try_from(sym.w as i64 + rw as i64).ok()?;
                let h = usize::try_from(sym.h as i64 + rh as i64).ok()?;
                let (dx, dy) = ((rw >> 1).wrapping_add(rx), (rh >> 1).wrapping_add(ry));
                Rc::new(refine(m, gr, w, h, sym, dx, dy, &p.refine)?)
            } else {
                Rc::clone(sym)
            };
            let (w, h) = (sym.w as i32, sym.h as i32);
            // Cantos: 0 inferior esquerdo, 1 superior esquerdo, 2 inferior
            // direito, 3 superior direito.
            let (right, bottom) = (p.corner >= 2, p.corner == 0 || p.corner == 2);
            let (len, before) = if p.transposed {
                (h, bottom)
            } else {
                (w, right)
            };
            if before {
                s = s.wrapping_add(len - 1);
            }
            let (x0, y0) = if p.transposed { (y, s) } else { (s, y) };
            let x0 = if right { x0.wrapping_sub(w - 1) } else { x0 };
            let y0 = if bottom { y0.wrapping_sub(h - 1) } else { y0 };
            b.blit(&sym, x0, y0, p.op);
            if !before {
                s = s.wrapping_add(len - 1);
            }
            n += 1;
            if n > p.count {
                break;
            }
            match ints.int(m, "DS") {
                Some(d) => s = s.wrapping_add(d).wrapping_add(p.offset),
                None => break,
            }
        }
    }
    Some(b)
}

fn bits_for(n: usize) -> u32 {
    n.max(1).next_power_of_two().trailing_zeros()
}

fn contexts(t: u8) -> Vec<Cx> {
    vec![Cx::default(); if t == 0 { 1 << 16 } else { 1 << 13 }]
}

fn symbols(d: &[u8], input: Vec<Rc<Bm>>) -> Option<Vec<Rc<Bm>>> {
    let mut r = Reader { d, at: 0 };
    let flags = r.n(2)?;
    if flags & 1 != 0 {
        return None;
    }
    let agg = flags & 2 != 0;
    let (t, rt) = ((flags >> 10 & 3) as u8, (flags >> 12 & 1) as u8);
    let at = r.pairs(if t == 0 { 4 } else { 1 })?;
    let rat = if agg && rt == 0 {
        r.pairs(2)?
    } else {
        Vec::new()
    };
    let (nex, nnew) = (r.size()?, r.size()?);
    if nnew > MAX_SYMBOLS || nex > MAX_SYMBOLS {
        return None;
    }
    let nin = input.len();
    let id_bits = bits_for(nin + nnew);
    let mut m = Mq::new(r.rest());
    let mut ints = Ints::new(id_bits);
    let (mut gb, mut gr) = (contexts(t), vec![Cx::default(); 1 << 13]);
    let mut all = input;
    let mut h = 0i32;
    let mut area = 0usize;
    while all.len() < nin + nnew {
        h = h.checked_add(ints.int(&mut m, "DH")?)?;
        let mut w = 0i32;
        while let Some(dw) = ints.int(&mut m, "DW") {
            w = w.checked_add(dw)?;
            let (uw, uh) = (usize::try_from(w).ok()?, usize::try_from(h).ok()?);
            area = area.checked_add(uw.checked_mul(uh)?)?;
            if area > MAX_PIXELS || m.exhausted() || all.len() >= nin + nnew {
                return None;
            }
            let b = if !agg {
                generic(&mut m, &mut gb, uw, uh, t, false, &at, None)?
            } else {
                let p = Refine {
                    template: rt,
                    tpgr: false,
                    at: &rat,
                };
                let n = ints.int(&mut m, "AI")?;
                if n == 1 {
                    let id = ints.id(&mut m, id_bits);
                    let (dx, dy) = (ints.int(&mut m, "RDX")?, ints.int(&mut m, "RDY")?);
                    let s = Rc::clone(all.get(id)?);
                    refine(&mut m, &mut gr, uw, uh, &s, dx, dy, &p)?
                } else {
                    let p = Text {
                        w: uw,
                        h: uh,
                        count: usize::try_from(n).ok()?,
                        refines: true,
                        log_strips: 0,
                        corner: 1,
                        transposed: false,
                        op: 0,
                        default: 0,
                        offset: 0,
                        id_bits,
                        refine: p,
                    };
                    text(&mut m, &mut ints, &mut gr, &all, &p)?
                }
            };
            all.push(Rc::new(b));
        }
    }
    // Quais saem: carreiras alternadas de "não" e "sim".
    let mut out = Vec::new();
    let (mut i, mut on) = (0usize, false);
    while i < all.len() {
        let n = usize::try_from(ints.int(&mut m, "EX")?).ok()?;
        if n == 0 && m.exhausted() {
            return None;
        }
        let to = i.checked_add(n)?.min(all.len());
        if on {
            out.extend(all[i..to].iter().cloned());
        }
        i = to;
        on = !on;
    }
    out.truncate(nex);
    Some(out)
}

fn patterns(d: &[u8]) -> Option<Vec<Rc<Bm>>> {
    let mut r = Reader { d, at: 0 };
    let flags = r.n(1)?;
    let (pw, ph) = (r.n(1)? as usize, r.n(1)? as usize);
    let n = r.size()?.checked_add(1).filter(|n| *n <= MAX_SYMBOLS)?;
    let t = (flags >> 1 & 3) as u8;
    let w = n * pw;
    let all = if flags & 1 != 0 {
        Bm::from_bits(&ccitt::mmr(r.rest(), w, ph).0, w, ph)?
    } else {
        let at = [(-(pw as i32), 0), (-3, -1), (2, -2), (-2, -2)];
        generic(
            &mut Mq::new(r.rest()),
            &mut contexts(t),
            w,
            ph,
            t,
            false,
            &at,
            None,
        )?
    };
    (0..n)
        .map(|i| {
            let mut b = Bm::new(pw, ph, 0)?;
            b.blit(&all, -((i * pw) as i32), 0, 4);
            Some(Rc::new(b))
        })
        .collect()
}

fn halftone(r: &mut Reader, w: usize, h: usize, pats: &[Rc<Bm>]) -> Option<Bm> {
    let flags = r.n(1)?;
    let (gw, gh) = (r.size()?, r.size()?);
    let (gx, gy) = (r.n(4)? as i32, r.n(4)? as i32);
    let (rx, ry) = (r.n(2)? as i32, r.n(2)? as i32);
    let first = pats.first()?;
    let t = (flags >> 1 & 3) as u8;
    let mut b = Bm::new(w, h, (flags >> 7 & 1) as u8)?;
    let place = |m: i32, n: i32| {
        let x = gx
            .wrapping_add(m.wrapping_mul(ry))
            .wrapping_add(n.wrapping_mul(rx))
            >> 8;
        let y = gy
            .wrapping_add(m.wrapping_mul(rx))
            .wrapping_sub(n.wrapping_mul(ry))
            >> 8;
        (x, y)
    };
    let mut gray = vec![0usize; Bm::new(gw, gh, 0)?.d.len()];
    let skip = (flags & 8 != 0).then(|| {
        let mut s = Bm::new(gw, gh, 0)?;
        for m in 0..gh {
            for n in 0..gw {
                let (x, y) = place(m as i32, n as i32);
                let out = x.saturating_add(first.w as i32) <= 0
                    || y.saturating_add(first.h as i32) <= 0
                    || x >= w as i32
                    || y >= h as i32;
                s.d[m * gw + n] = out as u8;
            }
        }
        Some(s)
    });
    let skip = skip.flatten();
    let at = [
        (if t <= 1 { 3 } else { 2 }, -1),
        (-3, -1),
        (2, -2),
        (-2, -2),
    ];
    let mut data = r.rest();
    let mut mq = Mq::new(data);
    let mut cx = contexts(t);
    let mut prev: Option<Bm> = None;
    for _ in 0..bits_for(pats.len()) {
        let mut plane = if flags & 1 != 0 {
            let (d, used) = ccitt::mmr(data, gw, gh);
            data = data.get(used..).unwrap_or(&[]);
            Bm::from_bits(&d, gw, gh)?
        } else {
            generic(&mut mq, &mut cx, gw, gh, t, false, &at, skip.as_ref())?
        };
        // Código de Gray: cada plano é XOR com o de cima.
        if let Some(p) = &prev {
            plane.d.iter_mut().zip(&p.d).for_each(|(a, b)| *a ^= b);
        }
        for (g, b) in gray.iter_mut().zip(&plane.d) {
            *g = *g << 1 | *b as usize;
        }
        prev = Some(plane);
    }
    for m in 0..gh {
        for n in 0..gw {
            let p = &pats[gray[m * gw + n].min(pats.len() - 1)];
            let (x, y) = place(m as i32, n as i32);
            b.blit(p, x, y, (flags >> 4 & 7) as u8);
        }
    }
    Some(b)
}

enum Kept {
    Symbols(Vec<Rc<Bm>>),
    Patterns(Vec<Rc<Bm>>),
    Region(Bm),
}

struct Page {
    b: Bm,
    kept: HashMap<u32, Kept>,
}

/// Página `w`×`h` com 1 bit por pixel (1 = preto).
pub fn decode(d: &[u8], globals: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    if w == 0 || h == 0 {
        return None;
    }
    let mut p = Page {
        b: Bm::new(w, h, 0)?,
        kept: HashMap::new(),
    };
    for part in [globals, d] {
        let mut r = Reader { d: part, at: 0 };
        while r.at + 11 <= part.len() {
            if p.segment(&mut r).is_none() {
                break;
            }
        }
    }
    let stride = w.div_ceil(8);
    let mut out = vec![0u8; stride * h];
    for y in 0..h {
        for x in 0..w {
            out[y * stride + x / 8] |= p.b.d[y * w + x] << (7 - x % 8);
        }
    }
    Some(out)
}

impl Page {
    /// Lê um segmento. `None` se o cabeçalho não faz sentido; um segmento
    /// que não dá para decodificar só é pulado.
    fn segment(&mut self, r: &mut Reader) -> Option<()> {
        let num = r.n(4)?;
        let flags = r.n(1)?;
        let c = r.n(1)?;
        let refs = if c >> 5 == 7 {
            r.at -= 1;
            let n = r.n(4)? as usize & 0x1fff_ffff;
            r.at += (n + 1).div_ceil(8);
            n
        } else {
            (c >> 5) as usize
        };
        if refs > r.d.len() {
            return None;
        }
        let sz = if num <= 256 {
            1
        } else if num <= 65536 {
            2
        } else {
            4
        };
        let refs: Vec<u32> = (0..refs).map(|_| r.n(sz)).collect::<Option<_>>()?;
        r.n(if flags & 0x40 != 0 { 4 } else { 1 })?;
        let len = r.size()?;
        let from = r.at;
        // Tamanho desconhecido (só a região genérica imediata): até o fim.
        let to = if len == 0xffff_ffff {
            r.d.len()
        } else {
            from.checked_add(len)?.min(r.d.len())
        };
        r.at = to;
        self.body(num, (flags & 63) as u8, &refs, &r.d[from..to]);
        Some(())
    }

    fn body(&mut self, num: u32, kind: u8, refs: &[u32], d: &[u8]) -> Option<()> {
        let mut r = Reader { d, at: 0 };
        let syms = || {
            let mut v = Vec::new();
            for i in refs {
                if let Some(Kept::Symbols(s)) = self.kept.get(i) {
                    v.extend(s.iter().cloned());
                }
            }
            v
        };
        match kind {
            0 => {
                let s = symbols(d, syms())?;
                self.kept.insert(num, Kept::Symbols(s));
                return Some(());
            }
            16 => {
                self.kept.insert(num, Kept::Patterns(patterns(d)?));
                return Some(());
            }
            48 => {
                r.at = 16;
                let f = r.n(1)?;
                if f & 4 != 0 {
                    self.b.d.fill(1);
                }
                return Some(());
            }
            4 | 6 | 7 | 20 | 22 | 23 | 36 | 38 | 39 | 40 | 42 | 43 => {}
            _ => return Some(()),
        }
        let (w, h) = (r.size()?, r.size()?);
        let (x, y) = (r.n(4)? as i32, r.n(4)? as i32);
        let op = (r.n(1)? & 7) as u8;
        Bm::new(w, h.min(self.b.h.max(h).min(1 << 20)), 0)?;
        let b = match kind {
            4 | 6 | 7 => {
                let f = r.n(2)?;
                if f & 1 != 0 {
                    return None;
                }
                let refines = f & 2 != 0;
                let rt = (f >> 15 & 1) as u8;
                let rat = if refines && rt == 0 {
                    r.pairs(2)?
                } else {
                    Vec::new()
                };
                let count = r.size()?.min(1 << 24);
                let syms = syms();
                let id_bits = bits_for(syms.len());
                let off = (f >> 10 & 31) as i32;
                let p = Text {
                    w,
                    h,
                    count,
                    refines,
                    log_strips: f >> 2 & 3,
                    corner: (f >> 4 & 3) as u8,
                    transposed: f & 0x40 != 0,
                    op: (f >> 7 & 3) as u8,
                    default: (f >> 9 & 1) as u8,
                    offset: if off > 15 { off - 32 } else { off },
                    id_bits,
                    refine: Refine {
                        template: rt,
                        tpgr: false,
                        at: &rat,
                    },
                };
                let mut gr = vec![Cx::default(); 1 << 13];
                text(
                    &mut Mq::new(r.rest()),
                    &mut Ints::new(id_bits),
                    &mut gr,
                    &syms,
                    &p,
                )?
            }
            20 | 22 | 23 => {
                let Some(Kept::Patterns(p)) = refs.first().and_then(|i| self.kept.get(i)) else {
                    return None;
                };
                halftone(&mut r, w, h, p)?
            }
            36 | 38 | 39 => {
                let f = r.n(1)?;
                if f & 1 != 0 {
                    Bm::from_bits(&ccitt::mmr(r.rest(), w, h).0, w, h)?
                } else {
                    let t = (f >> 1 & 3) as u8;
                    let at = r.pairs(if t == 0 { 4 } else { 1 })?;
                    generic(
                        &mut Mq::new(r.rest()),
                        &mut contexts(t),
                        w,
                        h,
                        t,
                        f & 8 != 0,
                        &at,
                        None,
                    )?
                }
            }
            _ => {
                let f = r.n(1)?;
                let t = (f & 1) as u8;
                let at = if t == 0 { r.pairs(2)? } else { Vec::new() };
                let p = Refine {
                    template: t,
                    tpgr: f & 2 != 0,
                    at: &at,
                };
                let mut gr = vec![Cx::default(); 1 << 13];
                let from = refs.iter().find_map(|i| match self.kept.get(i) {
                    Some(Kept::Region(b)) => Some(b),
                    _ => None,
                });
                let mut m = Mq::new(r.rest());
                match from {
                    Some(b) => refine(&mut m, &mut gr, w, h, b, 0, 0, &p)?,
                    None => refine(&mut m, &mut gr, w, h, &self.b, -x, -y, &p)?,
                }
            }
        };
        if matches!(kind, 4 | 20 | 36 | 40) {
            self.kept.insert(num, Kept::Region(b));
        } else {
            self.b.blit(&b, x, y, op);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O exemplo do anexo H.2 da norma: a sequência codificada pelo MQ.
    #[test]
    fn mq_test_sequence() {
        let enc = [
            0x84, 0xc7, 0x3b, 0xfc, 0xe1, 0xa1, 0x43, 0x04, 0x02, 0x20, 0x00, 0x00, 0x41, 0x0d,
            0xbb, 0x86, 0xf4, 0x31, 0x7f, 0xff, 0x88, 0xff, 0x37, 0x47, 0x1a, 0xdb, 0x6a, 0xdf,
            0xff, 0xac,
        ];
        let want = [
            0x00u8, 0x02, 0x00, 0x51, 0x00, 0x00, 0x00, 0xc0, 0x03, 0x52, 0x87, 0x2a, 0xaa, 0xaa,
            0xaa, 0xaa, 0x82, 0xc0, 0x20, 0x00, 0xfc, 0xd7, 0x9e, 0xf6, 0xbf, 0x7f, 0xed, 0x90,
            0x4f, 0x46, 0xa3, 0xbf,
        ];
        let mut m = Mq::new(&enc);
        let mut cx = Cx::default();
        let got: Vec<u8> = (0..32)
            .map(|_| (0..8).fold(0, |v, _| v << 1 | m.bit(&mut cx) as u8))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn junk_is_refused_quickly() {
        for seed in 0..200u32 {
            let d: Vec<u8> = (0..300u32)
                .map(|i| ((i + seed * 977).wrapping_mul(2654435761) >> 15) as u8)
                .collect();
            for kind in [0u8, 6, 16, 22, 38, 42] {
                let mut s = vec![0, 0, 0, 1, kind, 0, 1, 0, 0, 1, 0];
                if kind != 0 && kind != 16 {
                    s.extend([0, 0, 0, 64, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                }
                s.extend(&d);
                decode(&s, &[], 64, 64);
            }
        }
    }
}
