//! JPEG (sequencial e progressivo, 1 a 4 componentes). O PDF precisa das
//! amostras cruas: CMYK e YCCK chegam ao espaço de cor da imagem, coisa que
//! o decodificador das páginas web (sempre RGB) não faz.

/// Pixels de uma imagem.
const MAX_PIXELS: u64 = 1 << 27;

pub struct Jpeg {
    pub w: usize,
    pub h: usize,
    pub comps: usize,
    /// Intercalado, `comps` bytes por pixel.
    pub px: Vec<u8>,
}

const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[derive(Clone)]
struct Huff {
    /// Tabela direta de 9 bits: (símbolo, tamanho); tamanho 0 = longo.
    fast: Vec<(u8, u8)>,
    /// Maior código de cada tamanho (alinhado a 16 bits), -1 se não há.
    max: [i32; 18],
    delta: [i32; 17],
    vals: Vec<u8>,
}

impl Huff {
    fn new(counts: &[u8], vals: &[u8]) -> Option<Huff> {
        let mut h = Huff {
            fast: vec![(0, 0); 512],
            max: [-1; 18],
            delta: [0; 17],
            vals: vals.to_vec(),
        };
        let (mut code, mut k) = (0i32, 0usize);
        for len in 1..=16usize {
            let n = counts[len - 1] as i32;
            h.delta[len] = k as i32 - code;
            if code + n > 1 << len {
                return None;
            }
            for _ in 0..n {
                if len <= 9 {
                    let at = (code as usize) << (9 - len);
                    let v = *vals.get(k)?;
                    h.fast[at..at + (1 << (9 - len))].fill((v, len as u8));
                }
                code += 1;
                k += 1;
            }
            h.max[len] = if n > 0 { code << (16 - len) } else { -1 };
            code <<= 1;
        }
        Some(h)
    }
}

struct Comp {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    /// Blocos por linha e coluna (múltiplos do MCU).
    bw: usize,
    bh: usize,
    /// Blocos que a imagem ocupa de verdade (varreduras de um componente).
    rw: usize,
    rh: usize,
    coef: Vec<i16>,
    pred: i32,
    dc: usize,
    ac: usize,
}

struct Bits<'a> {
    d: &'a [u8],
    at: usize,
    acc: u32,
    n: u32,
    /// Marcador encontrado: daqui em diante só zeros.
    end: bool,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.n <= 24 {
            let mut b = 0;
            if !self.end {
                match self.d.get(self.at) {
                    Some(0xff) => {
                        let mut p = self.at + 1;
                        while self.d.get(p) == Some(&0xff) {
                            p += 1;
                        }
                        if self.d.get(p) == Some(&0) {
                            b = 0xff;
                            self.at = p + 1;
                        } else {
                            self.end = true;
                        }
                    }
                    Some(v) => {
                        b = *v;
                        self.at += 1;
                    }
                    None => self.end = true,
                }
            }
            self.acc |= (b as u32) << (24 - self.n);
            self.n += 8;
        }
    }

    fn take(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        if self.n < n {
            self.fill();
        }
        let v = self.acc >> (32 - n);
        self.acc <<= n;
        self.n -= n;
        v as i32
    }

    fn bit(&mut self) -> bool {
        self.take(1) != 0
    }

    fn symbol(&mut self, h: &Huff) -> u8 {
        if self.n < 16 {
            self.fill();
        }
        let (v, len) = h.fast[(self.acc >> 23) as usize];
        if len > 0 {
            self.acc <<= len;
            self.n -= len as u32;
            return v;
        }
        let top = (self.acc >> 16) as i32;
        for len in 10..=16usize {
            if top < h.max[len] {
                let code = (self.acc >> (32 - len)) as i32;
                self.acc <<= len;
                self.n -= len as u32;
                return h
                    .vals
                    .get((code + h.delta[len]).max(0) as usize)
                    .copied()
                    .unwrap_or(0);
            }
        }
        // Código inexistente: anda um bit para não travar.
        self.take(1);
        0
    }

    /// Valor com sinal de `n` bits (EXTEND da norma).
    fn signed(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        let v = self.take(n);
        if v < 1 << (n - 1) {
            v - (1 << n) + 1
        } else {
            v
        }
    }
}

struct Scan {
    ss: usize,
    se: usize,
    ah: u32,
    al: u32,
    progressive: bool,
}

/// `transform`: o `ColorTransform` do PDF, se veio.
pub fn decode(d: &[u8], transform: Option<bool>) -> Option<Jpeg> {
    let mut at = d.windows(2).position(|w| w == [0xff, 0xd8])? + 2;
    let mut quant = [[1u16; 64]; 4];
    let mut dc: [Option<Huff>; 4] = Default::default();
    let mut ac: [Option<Huff>; 4] = Default::default();
    let mut comps: Vec<Comp> = Vec::new();
    let (mut w, mut h, mut hmax, mut vmax) = (0usize, 0usize, 1, 1);
    let mut restart = 0usize;
    let mut progressive = false;
    let mut adobe = None;
    let mut scanned = false;
    while at + 1 < d.len() {
        if d[at] != 0xff {
            at += 1;
            continue;
        }
        let m = d[at + 1];
        at += 1;
        if m == 0xff {
            continue;
        }
        at += 1;
        if m == 0xd9 {
            break;
        }
        if m == 0 || m == 1 || (0xd0..=0xd8).contains(&m) {
            continue;
        }
        let Some(l) = d.get(at..at + 2) else { break };
        let len = (l[0] as usize) << 8 | l[1] as usize;
        let seg = d.get(at + 2..(at + len.max(2)).min(d.len())).unwrap_or(&[]);
        let next = at + len.max(2);
        match m {
            0xdb => {
                let mut s = seg;
                while let Some((&pq, rest)) = s.split_first() {
                    let t = &mut quant[(pq & 3) as usize];
                    let wide = pq >> 4 != 0;
                    let n = if wide { 128 } else { 64 };
                    if rest.len() < n {
                        break;
                    }
                    for i in 0..64 {
                        t[ZIGZAG[i] as usize] = if wide {
                            (rest[i * 2] as u16) << 8 | rest[i * 2 + 1] as u16
                        } else {
                            rest[i] as u16
                        };
                    }
                    s = &rest[n..];
                }
            }
            0xc4 => {
                let mut s = seg;
                while s.len() >= 17 {
                    let n: usize = s[1..17].iter().map(|b| *b as usize).sum();
                    let Some(vals) = s.get(17..17 + n) else { break };
                    let t = Huff::new(&s[1..17], vals);
                    let i = (s[0] & 3) as usize;
                    if s[0] >> 4 == 0 {
                        dc[i] = t;
                    } else {
                        ac[i] = t;
                    }
                    s = &s[17 + n..];
                }
            }
            0xdd => restart = (*seg.first()? as usize) << 8 | *seg.get(1)? as usize,
            0xee if seg.starts_with(b"Adobe") => adobe = seg.get(11).copied(),
            0xc0..=0xc2 => {
                if !comps.is_empty() {
                    return None;
                }
                progressive = m == 0xc2;
                if *seg.first()? != 8 {
                    return None;
                }
                h = (*seg.get(1)? as usize) << 8 | *seg.get(2)? as usize;
                w = (*seg.get(3)? as usize) << 8 | *seg.get(4)? as usize;
                let n = *seg.get(5)? as usize;
                if w == 0 || h == 0 || !(1..=4).contains(&n) || w as u64 * h as u64 > MAX_PIXELS {
                    return None;
                }
                for i in 0..n {
                    let c = seg.get(6 + i * 3..9 + i * 3)?;
                    let (ch, cv) = ((c[1] >> 4) as usize, (c[1] & 15) as usize);
                    if !(1..=4).contains(&ch) || !(1..=4).contains(&cv) {
                        return None;
                    }
                    hmax = hmax.max(ch);
                    vmax = vmax.max(cv);
                    comps.push(Comp {
                        id: c[0],
                        h: ch,
                        v: cv,
                        tq: (c[2] & 3) as usize,
                        bw: 0,
                        bh: 0,
                        rw: 0,
                        rh: 0,
                        coef: Vec::new(),
                        pred: 0,
                        dc: 0,
                        ac: 0,
                    });
                }
                let (mx, my) = (w.div_ceil(8 * hmax), h.div_ceil(8 * vmax));
                for c in &mut comps {
                    c.bw = mx * c.h;
                    c.bh = my * c.v;
                    c.rw = (w * c.h).div_ceil(8 * hmax);
                    c.rh = (h * c.v).div_ceil(8 * vmax);
                    c.coef = vec![0; c.bw * c.bh * 64];
                }
            }
            // Aritmético, sem perda, hierárquico.
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return None,
            0xda => {
                let n = *seg.first()? as usize;
                let mut which = Vec::new();
                for i in 0..n {
                    let s = seg.get(1 + i * 2..3 + i * 2)?;
                    let k = comps
                        .iter()
                        .position(|c| c.id == s[0])
                        .or((i < comps.len()).then_some(i))?;
                    comps[k].dc = (s[1] >> 4 & 3) as usize;
                    comps[k].ac = (s[1] & 3) as usize;
                    if !which.contains(&k) {
                        which.push(k);
                    }
                }
                let t = seg.get(1 + n * 2..4 + n * 2)?;
                let sc = Scan {
                    ss: (t[0] as usize).min(63),
                    se: if progressive {
                        (t[1] as usize).min(63)
                    } else {
                        63
                    },
                    ah: (t[2] >> 4) as u32,
                    al: (t[2] & 15).min(13) as u32,
                    progressive,
                };
                if which.is_empty() {
                    return None;
                }
                at = scan(
                    d,
                    next,
                    &mut comps,
                    &which,
                    &sc,
                    &dc,
                    &ac,
                    restart,
                    (w, h, hmax, vmax),
                );
                scanned = true;
                continue;
            }
            _ => {}
        }
        at = next;
    }
    if !scanned || comps.is_empty() {
        return None;
    }
    let planes: Vec<(Vec<u8>, usize)> = comps.iter_mut().map(|c| plane(c, &quant[c.tq])).collect();
    let n = comps.len();
    let mut px = vec![0u8; w * h * n];
    for (i, (p, stride)) in planes.iter().enumerate() {
        let c = &comps[i];
        upsample(p, *stride, c, (w, h, hmax, vmax), &mut px, i, n);
    }
    let ycc = match (n, adobe) {
        (3, Some(a)) => a != 0,
        (4, Some(a)) => a == 2,
        (3, None) => transform.unwrap_or(comps[0].id != b'R' || comps[1].id != b'G'),
        (4, None) => transform.unwrap_or(false),
        _ => false,
    };
    if ycc {
        for p in px.chunks_exact_mut(n) {
            let (y, cb, cr) = (p[0] as i32, p[1] as i32 - 128, p[2] as i32 - 128);
            let r = y + ((91881 * cr + 32768) >> 16);
            let g = y - ((22554 * cb + 46802 * cr - 32768) >> 16);
            let b = y + ((116130 * cb + 32768) >> 16);
            let c = [r, g, b].map(|v| v.clamp(0, 255) as u8);
            if n == 4 {
                p[..3].copy_from_slice(&c.map(|v| 255 - v));
            } else {
                p[..3].copy_from_slice(&c);
            }
        }
    }
    Some(Jpeg { w, h, comps: n, px })
}

#[allow(clippy::too_many_arguments)]
fn scan(
    d: &[u8],
    from: usize,
    comps: &mut [Comp],
    which: &[usize],
    sc: &Scan,
    dc: &[Option<Huff>; 4],
    ac: &[Option<Huff>; 4],
    restart: usize,
    (w, h, hmax, vmax): (usize, usize, usize, usize),
) -> usize {
    let mut b = Bits {
        d,
        at: from,
        acc: 0,
        n: 0,
        end: false,
    };
    for k in which {
        comps[*k].pred = 0;
    }
    let single = which.len() == 1;
    let (mx, my) = if single {
        (comps[which[0]].rw, comps[which[0]].rh)
    } else {
        (w.div_ceil(8 * hmax), h.div_ceil(8 * vmax))
    };
    let mut eobrun = 0u32;
    let total = mx * my;
    let mut mcu = 0;
    while mcu < total {
        if restart > 0 && mcu > 0 && mcu % restart == 0 {
            // Procura o RSTn seguinte (o que sobrar da faixa é ignorado).
            let mut p = b.at;
            let found = loop {
                match d.get(p..p + 2) {
                    Some([0xff, m @ 0xd0..=0xd7]) => break Some((p + 2, *m)),
                    Some([0xff, m]) if *m != 0 && *m != 0xff => break None,
                    Some(_) => p += 1,
                    None => break None,
                }
            };
            let Some((p, _)) = found else { break };
            b = Bits {
                d,
                at: p,
                acc: 0,
                n: 0,
                end: false,
            };
            eobrun = 0;
            for k in which {
                comps[*k].pred = 0;
            }
        }
        if b.end && b.n == 0 {
            break;
        }
        let (x, y) = (mcu % mx, mcu / mx);
        for &k in which {
            let c = &mut comps[k];
            let (nh, nv) = if single { (1, 1) } else { (c.h, c.v) };
            for v in 0..nv {
                for u in 0..nh {
                    let i = ((y * nv + v) * c.bw + x * nh + u) * 64;
                    let (pred, cdc, cac) = (&mut c.pred, c.dc, c.ac);
                    let Some(blk) = c.coef.get_mut(i..i + 64) else {
                        continue;
                    };
                    block(
                        &mut b,
                        blk,
                        pred,
                        sc,
                        dc[cdc].as_ref(),
                        ac[cac].as_ref(),
                        &mut eobrun,
                    );
                }
            }
        }
        mcu += 1;
        if b.end && b.acc == 0 && !sc.progressive && b.at >= d.len() {
            break;
        }
    }
    b.at
}

fn block(
    b: &mut Bits,
    blk: &mut [i16],
    pred: &mut i32,
    sc: &Scan,
    dc: Option<&Huff>,
    ac: Option<&Huff>,
    eobrun: &mut u32,
) {
    let mut k = sc.ss;
    if k == 0 {
        if sc.ah == 0 {
            let Some(dc) = dc else { return };
            let n = b.symbol(dc).min(16) as u32;
            *pred = pred.wrapping_add(b.signed(n));
            blk[0] = (*pred << sc.al) as i16;
        } else if b.bit() {
            blk[0] |= 1 << sc.al;
        }
        k = 1;
    }
    if sc.progressive && sc.ss == 0 {
        return;
    }
    let Some(ac) = ac else { return };
    if sc.ah == 0 {
        if *eobrun > 0 {
            *eobrun -= 1;
            return;
        }
        while k <= sc.se {
            let rs = b.symbol(ac);
            let (r, s) = ((rs >> 4) as usize, (rs & 15) as u32);
            if s == 0 {
                if r == 15 {
                    k += 16;
                    continue;
                }
                if sc.progressive {
                    *eobrun = (1 << r) - 1;
                    if r > 0 {
                        *eobrun += b.take(r as u32) as u32;
                    }
                }
                break;
            }
            k += r;
            let v = b.signed(s);
            if k > 63 {
                break;
            }
            blk[ZIGZAG[k] as usize] = (v << sc.al) as i16;
            k += 1;
        }
        return;
    }
    // Refinamento dos coeficientes AC.
    let (p1, m1) = (1i16 << sc.al, -1i16 << sc.al);
    let refine = |b: &mut Bits, c: &mut i16| {
        if b.bit() && *c & p1 == 0 {
            *c += if *c >= 0 { p1 } else { m1 };
        }
    };
    if *eobrun == 0 {
        while k <= sc.se {
            let rs = b.symbol(ac);
            let (mut r, s) = ((rs >> 4) as i32, rs & 15);
            let mut v = 0;
            if s == 0 {
                if r < 15 {
                    *eobrun = 1 << r;
                    if r > 0 {
                        *eobrun += b.take(r as u32) as u32;
                    }
                    break;
                }
            } else {
                v = if b.bit() { p1 } else { m1 };
            }
            while k <= sc.se {
                let c = &mut blk[ZIGZAG[k] as usize];
                k += 1;
                if *c != 0 {
                    refine(b, c);
                } else {
                    if r == 0 {
                        if v != 0 {
                            *c = v;
                        }
                        break;
                    }
                    r -= 1;
                }
            }
        }
    }
    if *eobrun > 0 {
        while k <= sc.se {
            let c = &mut blk[ZIGZAG[k] as usize];
            if *c != 0 {
                refine(b, c);
            }
            k += 1;
        }
        *eobrun -= 1;
    }
}

/// Desquantiza e transforma os blocos de um componente.
fn plane(c: &mut Comp, q: &[u16; 64]) -> (Vec<u8>, usize) {
    let stride = c.bw * 8;
    let mut out = vec![0u8; stride * c.bh * 8];
    let coef = std::mem::take(&mut c.coef);
    for (i, blk) in coef.chunks_exact(64).enumerate() {
        let (x, y) = (i % c.bw * 8, i / c.bw * 8);
        idct(blk, q, &mut out[y * stride + x..], stride);
    }
    (out, stride)
}

/// IDCT inteira de 8×8 (a fatoração de Loeffler com 12 bits de fração).
fn idct(blk: &[i16], q: &[u16; 64], out: &mut [u8], stride: usize) {
    const fn f(x: f64) -> i32 {
        (x * 4096.0 + 0.5) as i32
    }
    if blk[1..].iter().all(|c| *c == 0) {
        let v = (((blk[0] as i32).wrapping_mul(q[0] as i32) + 4) >> 3) + 128;
        let v = v.clamp(0, 255) as u8;
        for r in 0..8 {
            out[r * stride..r * stride + 8].fill(v);
        }
        return;
    }
    let one = |s: [i32; 8]| -> ([i32; 4], [i32; 4]) {
        let m = |a: i32, k: i32| a.wrapping_mul(k);
        let p1 = m(s[2].wrapping_add(s[6]), f(0.5411961));
        let t2 = p1.wrapping_sub(m(s[6], f(1.847759065)));
        let t3 = p1.wrapping_add(m(s[2], f(0.765366865)));
        let t0 = s[0].wrapping_add(s[4]).wrapping_mul(4096);
        let t1 = s[0].wrapping_sub(s[4]).wrapping_mul(4096);
        let x = [
            t0.wrapping_add(t3),
            t1.wrapping_add(t2),
            t1.wrapping_sub(t2),
            t0.wrapping_sub(t3),
        ];
        let (t0, t1, t2, t3) = (s[7], s[5], s[3], s[1]);
        let (p3, p4) = (t0.wrapping_add(t2), t1.wrapping_add(t3));
        let (p1, p2) = (t0.wrapping_add(t3), t1.wrapping_add(t2));
        let p5 = m(p3.wrapping_add(p4), f(1.175875602));
        let t0 = m(t0, f(0.298631336));
        let t1 = m(t1, f(2.053119869));
        let t2 = m(t2, f(3.072711026));
        let t3 = m(t3, f(1.501321110));
        let p1 = p5.wrapping_sub(m(p1, f(0.899976223)));
        let p2 = p5.wrapping_sub(m(p2, f(2.562915447)));
        let p3 = m(p3, f(1.961570560)).wrapping_neg();
        let p4 = m(p4, f(0.390180644)).wrapping_neg();
        let y = [
            t3.wrapping_add(p1).wrapping_add(p4),
            t2.wrapping_add(p2).wrapping_add(p3),
            t1.wrapping_add(p2).wrapping_add(p4),
            t0.wrapping_add(p1).wrapping_add(p3),
        ];
        (x, y)
    };
    let mut t = [0i32; 64];
    for i in 0..8 {
        let s: [i32; 8] =
            std::array::from_fn(|r| (blk[r * 8 + i] as i32).wrapping_mul(q[r * 8 + i] as i32));
        let (x, y) = one(s);
        for k in 0..4 {
            t[k * 8 + i] = x[k].wrapping_add(512).wrapping_add(y[k]) >> 10;
            t[(7 - k) * 8 + i] = x[k].wrapping_add(512).wrapping_sub(y[k]) >> 10;
        }
    }
    for r in 0..8 {
        let s: [i32; 8] = std::array::from_fn(|i| t[r * 8 + i]);
        let (x, y) = one(s);
        let o = &mut out[r * stride..r * stride + 8];
        let bias = 65536 + (128 << 17);
        for k in 0..4 {
            o[k] = (x[k].wrapping_add(bias).wrapping_add(y[k]) >> 17).clamp(0, 255) as u8;
            o[7 - k] = (x[k].wrapping_add(bias).wrapping_sub(y[k]) >> 17).clamp(0, 255) as u8;
        }
    }
}

/// Leva o plano ao tamanho da imagem. A crominância pela metade é
/// interpolada (3:1), como fazem os decodificadores comuns.
fn upsample(
    p: &[u8],
    stride: usize,
    c: &Comp,
    (w, h, hmax, vmax): (usize, usize, usize, usize),
    px: &mut [u8],
    i: usize,
    n: usize,
) {
    if c.h == hmax && c.v == vmax {
        for y in 0..h {
            let src = &p[y * stride..y * stride + w];
            for (o, s) in px[y * w * n..].chunks_exact_mut(n).zip(src) {
                o[i] = *s;
            }
        }
        return;
    }
    let (cw, ch) = ((w * c.h).div_ceil(hmax), (h * c.v).div_ceil(vmax));
    let (halfx, halfy) = (c.h * 2 == hmax, c.v * 2 == vmax);
    // Vizinho de amostra `k` do lado da metade em que o pixel cai.
    let near = |v: usize, odd: bool, n: usize| {
        if odd {
            (v + 1).min(n - 1)
        } else {
            v.saturating_sub(1)
        }
    };
    for y in 0..h {
        let sy = (y * c.v / vmax).min(ch - 1);
        let ny = if halfy { near(sy, y & 1 == 1, ch) } else { sy };
        let (a, b) = (&p[sy * stride..], &p[ny * stride..]);
        let row = &mut px[y * w * n..(y + 1) * w * n];
        for (x, o) in row.chunks_exact_mut(n).enumerate() {
            let sx = (x * c.h / hmax).min(cw - 1);
            let nx = if halfx { near(sx, x & 1 == 1, cw) } else { sx };
            let m = |r: &[u8]| 3 * r[sx] as u32 + r[nx] as u32;
            o[i] = ((3 * m(a) + m(b) + 8) >> 4) as u8;
        }
    }
}
