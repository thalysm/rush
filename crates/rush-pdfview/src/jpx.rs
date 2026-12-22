//! JPEG 2000 (parte 1): caixas do JP2, fluxo de código, EBCOT e as
//! transformadas 5/3 e 9/7. Saída de 8 bits por componente.

use crate::mq::{Cx, Mq};

const MAX_PIXELS: u64 = 1 << 26;

pub struct Jpx {
    pub w: usize,
    pub h: usize,
    pub comps: usize,
    pub cmyk: bool,
    pub px: Vec<u8>,
}

#[derive(Clone, Default)]
struct CompInfo {
    depth: u32,
    signed: bool,
    dx: usize,
    dy: usize,
}

#[derive(Clone, Default)]
struct Cod {
    levels: usize,
    cbw: u32,
    cbh: u32,
    style: u8,
    reversible: bool,
    /// (PPx, PPy) por resolução.
    precincts: Vec<(u32, u32)>,
}

#[derive(Clone, Default)]
struct Qcd {
    style: u8,
    guard: u32,
    steps: Vec<(u32, u32)>,
}

#[derive(Clone, Default)]
struct Params {
    progression: u8,
    layers: usize,
    mct: bool,
    sop: bool,
    eph: bool,
    cod: Vec<Cod>,
    qcd: Vec<Qcd>,
}

struct Tile {
    p: Params,
    data: Vec<u8>,
}

struct Rd<'a> {
    d: &'a [u8],
    at: usize,
}

impl Rd<'_> {
    fn n(&mut self, n: usize) -> Option<usize> {
        let s = self.d.get(self.at..self.at + n)?;
        self.at += n;
        Some(s.iter().fold(0, |v, b| v << 8 | *b as usize))
    }
}

/// Paleta e mapeamento de canais do JP2.
#[derive(Default)]
struct Boxes {
    palette: Vec<Vec<u8>>,
    map: Vec<(usize, bool, usize)>,
    enumcs: usize,
}

pub fn decode(d: &[u8]) -> Option<Jpx> {
    let mut b = Boxes::default();
    let code = if d.starts_with(&[0xff, 0x4f]) {
        d
    } else {
        boxes(d, &mut b, 0).or_else(|| {
            let at = d.windows(4).position(|w| w == [0xff, 0x4f, 0xff, 0x51])?;
            Some(&d[at..])
        })?
    };
    let mut j = codestream(code)?;
    if !b.palette.is_empty() && !b.map.is_empty() {
        let n = b.map.len();
        let mut px = Vec::with_capacity(j.w * j.h * n);
        for p in j.px.chunks_exact(j.comps) {
            for (c, pal, col) in &b.map {
                let v = *p.get(*c)?;
                px.push(if *pal {
                    let e = b.palette.get(v as usize).or(b.palette.last())?;
                    *e.get(*col)?
                } else {
                    v
                });
            }
        }
        j.px = px;
        j.comps = n;
    }
    j.cmyk = b.enumcs == 12;
    if b.enumcs == 18 && j.comps >= 3 {
        for p in j.px.chunks_exact_mut(j.comps) {
            let (y, cb, cr) = (p[0] as f32, p[1] as f32 - 128.0, p[2] as f32 - 128.0);
            p[0] = (y + 1.402 * cr) as u8;
            p[1] = (y - 0.344136 * cb - 0.714136 * cr) as u8;
            p[2] = (y + 1.772 * cb) as u8;
        }
    }
    Some(j)
}

fn boxes<'a>(d: &'a [u8], b: &mut Boxes, depth: u32) -> Option<&'a [u8]> {
    let mut at = 0;
    let mut code = None;
    while at + 8 <= d.len() {
        let mut r = Rd { d, at };
        let mut len = r.n(4)?;
        let kind = &d[at + 4..at + 8];
        r.at += 4;
        if len == 1 {
            len = r.n(8)?;
        } else if len == 0 {
            len = d.len() - at;
        }
        let to = at.checked_add(len)?.min(d.len());
        let body = d.get(r.at..to)?;
        let mut r = Rd { d: body, at: 0 };
        match kind {
            b"jp2h" if depth == 0 => {
                boxes(body, b, 1);
            }
            b"colr" => {
                if body.first() == Some(&1) && b.enumcs == 0 {
                    r.at = 3;
                    b.enumcs = r.n(4).unwrap_or(0);
                }
            }
            b"pclr" => {
                let (ne, nc) = (r.n(2)?.min(1024), r.n(1)?);
                let bits: Vec<usize> = (0..nc)
                    .map(|_| r.n(1).map(|b| (b & 127) + 1))
                    .collect::<Option<_>>()?;
                for _ in 0..ne {
                    let e: Option<Vec<u8>> = bits
                        .iter()
                        .map(|b| {
                            let v = r.n(b.div_ceil(8))?;
                            Some(if *b > 8 { v >> (b - 8) } else { v << (8 - b) } as u8)
                        })
                        .collect();
                    b.palette.push(e?);
                }
            }
            b"cmap" => {
                while let (Some(c), Some(t), Some(p)) = (r.n(2), r.n(1), r.n(1)) {
                    b.map.push((c, t == 1, p));
                }
            }
            b"jp2c" => code = Some(body),
            _ => {}
        }
        at = to.max(at + 8);
    }
    code
}

fn cod(r: &mut Rd, precincts: bool) -> Option<Cod> {
    let levels = r.n(1)?;
    if levels > 32 {
        return None;
    }
    let (cbw, cbh) = (r.n(1)? as u32 + 2, r.n(1)? as u32 + 2);
    if cbw > 10 || cbh > 10 || cbw + cbh > 12 {
        return None;
    }
    let style = r.n(1)? as u8;
    let reversible = r.n(1)? == 1;
    let precincts = (0..=levels)
        .map(|_| {
            if precincts {
                let v = r.n(1)? as u32;
                Some((v & 15, v >> 4))
            } else {
                Some((15, 15))
            }
        })
        .collect::<Option<_>>()?;
    Some(Cod {
        levels,
        cbw,
        cbh,
        style,
        reversible,
        precincts,
    })
}

fn qcd(r: &mut Rd) -> Option<Qcd> {
    let s = r.n(1)? as u8;
    let mut steps = Vec::new();
    while r.at < r.d.len() {
        steps.push(if s & 31 == 0 {
            (r.n(1)? as u32 >> 3, 0)
        } else {
            let v = r.n(2)? as u32;
            (v >> 11, v & 0x7ff)
        });
    }
    Some(Qcd {
        style: s & 31,
        guard: (s >> 5) as u32,
        steps,
    })
}

struct Size {
    x1: usize,
    y1: usize,
    x0: usize,
    y0: usize,
    tw: usize,
    th: usize,
    tx: usize,
    ty: usize,
}

fn codestream(d: &[u8]) -> Option<Jpx> {
    let mut r = Rd { d, at: 2 };
    let mut size = None;
    let mut comps: Vec<CompInfo> = Vec::new();
    let mut main = Params::default();
    let mut tiles: Vec<Option<Tile>> = Vec::new();
    let mut cur: Option<(usize, usize)> = None;
    while r.at + 2 <= d.len() {
        let m = r.n(2)?;
        if m == 0xffd9 {
            break;
        }
        if m == 0xff93 {
            let (i, end) = cur?;
            let t = tiles.get_mut(i)?.as_mut()?;
            let end = end.clamp(r.at, d.len());
            t.data.extend_from_slice(&d[r.at..end]);
            r.at = end;
            continue;
        }
        let len = r.n(2)?;
        let body = d.get(r.at..(r.at + len.checked_sub(2)?).min(d.len()))?;
        let next = r.at + len - 2;
        let mut b = Rd { d: body, at: 0 };
        let n = comps.len();
        // Parâmetros gerais ou os do ladrilho atual.
        let p = match cur {
            Some((i, _)) => tiles
                .get_mut(i)
                .and_then(|t| t.as_mut())
                .map(|t| &mut t.p)?,
            None => &mut main,
        };
        match m {
            0xff51 => {
                b.at = 2;
                let s = Size {
                    x1: b.n(4)?,
                    y1: b.n(4)?,
                    x0: b.n(4)?,
                    y0: b.n(4)?,
                    tw: b.n(4)?,
                    th: b.n(4)?,
                    tx: b.n(4)?,
                    ty: b.n(4)?,
                };
                let k = b.n(2)?;
                if s.x1 <= s.x0
                    || s.y1 <= s.y0
                    || s.tw == 0
                    || s.th == 0
                    || s.tx > s.x0
                    || s.ty > s.y0
                    || !(1..=16).contains(&k)
                    || (s.x1 - s.x0) as u64 * (s.y1 - s.y0) as u64 > MAX_PIXELS
                {
                    return None;
                }
                for _ in 0..k {
                    let v = b.n(1)?;
                    let c = CompInfo {
                        depth: (v & 127) as u32 + 1,
                        signed: v & 128 != 0,
                        dx: b.n(1)?,
                        dy: b.n(1)?,
                    };
                    if c.dx == 0 || c.dy == 0 || c.depth > 24 {
                        return None;
                    }
                    comps.push(c);
                }
                let nt = (s.x1 - s.tx)
                    .div_ceil(s.tw)
                    .checked_mul((s.y1 - s.ty).div_ceil(s.th))?;
                if nt > 65535 {
                    return None;
                }
                tiles.resize_with(nt, || None);
                size = Some(s);
            }
            0xff52 => {
                let s = b.n(1)?;
                p.sop = s & 2 != 0;
                p.eph = s & 4 != 0;
                p.progression = b.n(1)? as u8;
                p.layers = b.n(2)?;
                p.mct = b.n(1)? != 0;
                p.cod = vec![cod(&mut b, s & 1 != 0)?; n];
            }
            0xff53 => {
                let c = b.n(if n < 257 { 1 } else { 2 })?;
                let s = b.n(1)?;
                *p.cod.get_mut(c)? = cod(&mut b, s & 1 != 0)?;
            }
            0xff5c => p.qcd = vec![qcd(&mut b)?; n],
            0xff5d => {
                let c = b.n(if n < 257 { 1 } else { 2 })?;
                *p.qcd.get_mut(c)? = qcd(&mut b)?;
            }
            0xff90 => {
                let i = b.n(2)?;
                let len = b.n(4)?;
                let start = r.at - 4;
                let end = if len == 0 { d.len() } else { start + len };
                let t = tiles.get_mut(i)?;
                if t.is_none() {
                    *t = Some(Tile {
                        p: main.clone(),
                        data: Vec::new(),
                    });
                }
                cur = Some((i, end));
            }
            _ => {}
        }
        r.at = next;
    }
    let s = size?;
    let (w, h, n) = (s.x1 - s.x0, s.y1 - s.y0, comps.len());
    let mut px = vec![0u8; w * h * n];
    let across = (s.x1 - s.tx).div_ceil(s.tw);
    for (i, t) in tiles.iter().enumerate() {
        let Some(t) = t else { continue };
        let (p, q) = (i % across, i / across);
        let area = [
            (s.tx + p * s.tw).max(s.x0),
            (s.ty + q * s.th).max(s.y0),
            (s.tx + (p + 1) * s.tw).min(s.x1),
            (s.ty + (q + 1) * s.th).min(s.y1),
        ];
        if let Some(planes) = tile(t, &comps, area) {
            store(&planes, &comps, area, &s, (w, n), &mut px);
        }
    }
    Some(Jpx {
        w,
        h,
        comps: n,
        cmyk: false,
        px,
    })
}

struct PlaneF {
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    d: Vec<f32>,
}

fn store(
    planes: &[PlaneF],
    comps: &[CompInfo],
    a: [usize; 4],
    s: &Size,
    (w, n): (usize, usize),
    px: &mut [u8],
) {
    for (c, (p, info)) in planes.iter().zip(comps).enumerate() {
        if p.w == 0 || p.h == 0 {
            continue;
        }
        let off = if info.signed {
            0.0
        } else {
            (1u32 << (info.depth - 1)) as f32
        };
        let k = 255.0 / ((1u64 << info.depth) - 1) as f32;
        let bias = if info.signed { 128.0 } else { 0.0 };
        for y in a[1]..a[3] {
            let sy = (y / info.dy).saturating_sub(p.y0).min(p.h - 1);
            let row = &p.d[sy * p.w..(sy + 1) * p.w];
            let o = ((y - s.y0) * w + a[0] - s.x0) * n;
            for x in a[0]..a[2] {
                let sx = (x / info.dx).saturating_sub(p.x0).min(p.w - 1);
                let v = (row[sx] + off) * k + bias;
                px[o + (x - a[0]) * n + c] = (v + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Árvore de marcas (tag tree).
struct Tree {
    levels: Vec<Level>,
}

/// Largura, altura e (valor, conhecido) de cada nó.
type Level = (usize, usize, Vec<(u32, bool)>);

/// Bloco e os trechos (bytes, passadas) dele num pacote.
type Pending = (usize, usize, Vec<(usize, u32)>);

impl Tree {
    fn new(w: usize, h: usize) -> Tree {
        let (mut w, mut h) = (w.max(1), h.max(1));
        let mut levels = Vec::new();
        loop {
            levels.push((w, h, vec![(0, false); w * h]));
            if w == 1 && h == 1 {
                break;
            }
            w = w.div_ceil(2);
            h = h.div_ceil(2);
        }
        Tree { levels }
    }

    /// Lê até saber se o valor em (x, y) é menor que `max`. Devolve o valor
    /// quando fechado.
    fn read(&mut self, b: &mut PBits, x: usize, y: usize, max: u32) -> Option<u32> {
        let mut low = 0;
        for l in (0..self.levels.len()).rev() {
            let (w, _, d) = &mut self.levels[l];
            let e = &mut d[(y >> l) * *w + (x >> l)];
            e.0 = e.0.max(low);
            while !e.1 && e.0 < max {
                if b.bit() == 1 {
                    e.1 = true;
                } else {
                    e.0 += 1;
                }
            }
            if !e.1 {
                return None;
            }
            low = e.0;
        }
        Some(low)
    }
}

/// Bits do cabeçalho de pacote (com o bit de enchimento depois de 0xff).
struct PBits<'a> {
    d: &'a [u8],
    at: usize,
    acc: u32,
    n: u32,
    ff: bool,
}

impl PBits<'_> {
    fn bit(&mut self) -> u32 {
        if self.n == 0 {
            let b = self.d.get(self.at).copied().unwrap_or(0xff);
            self.at += 1;
            self.n = if self.ff { 7 } else { 8 };
            self.ff = b == 0xff;
            self.acc = b as u32;
        }
        self.n -= 1;
        self.acc >> self.n & 1
    }

    fn bits(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| v << 1 | self.bit())
    }

    fn align(&mut self) {
        self.n = 0;
        if self.ff {
            self.at += 1;
            self.ff = false;
        }
    }
}

#[derive(Default)]
struct Block {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    seen: bool,
    zero: u32,
    lblock: u32,
    passes: u32,
    /// (de, até, passadas) no fluxo do ladrilho.
    parts: Vec<(usize, usize, u32)>,
}

struct Precinct {
    cw: usize,
    ch: usize,
    blocks: Vec<Block>,
    incl: Tree,
    zeros: Tree,
}

struct Band {
    /// 0 LL, 1 HL, 2 LH, 3 HH.
    kind: u8,
    x0: usize,
    y0: usize,
    step: f32,
    mb: u32,
    precincts: Vec<Precinct>,
}

struct Res {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    pw: usize,
    ph: usize,
    ppx: u32,
    ppy: u32,
    bands: Vec<Band>,
}

fn tile(t: &Tile, comps: &[CompInfo], a: [usize; 4]) -> Option<Vec<PlaneF>> {
    let p = &t.p;
    if p.cod.len() != comps.len() || p.qcd.len() != comps.len() {
        return None;
    }
    let mut res: Vec<Vec<Res>> = Vec::new();
    let mut budget = 1 << 22;
    for (i, c) in comps.iter().enumerate() {
        res.push(resolutions(&p.cod[i], &p.qcd[i], c, a, &mut budget)?);
    }
    packets(t, comps, &mut res, a);
    let mut planes = Vec::new();
    for (i, r) in res.iter().enumerate() {
        planes.push(synth(r, &p.cod[i], &t.data)?);
    }
    if p.mct && planes.len() >= 3 && planes[..3].iter().all(|q| q.d.len() == planes[0].d.len()) {
        let (a, b) = planes.split_at_mut(1);
        let (b, c) = b.split_at_mut(1);
        for ((x, y), z) in a[0].d.iter_mut().zip(&mut b[0].d).zip(&mut c[0].d) {
            let (y0, cb, cr) = (*x, *y, *z);
            if p.cod[0].reversible {
                let g = y0 - ((cb + cr) / 4.0).floor();
                (*x, *y, *z) = (cr + g, g, cb + g);
            } else {
                *x = y0 + 1.402 * cr;
                *y = y0 - 0.34413 * cb - 0.71414 * cr;
                *z = y0 + 1.772 * cb;
            }
        }
    }
    Some(planes)
}

fn resolutions(
    cod: &Cod,
    q: &Qcd,
    c: &CompInfo,
    a: [usize; 4],
    budget: &mut usize,
) -> Option<Vec<Res>> {
    let tc = [
        a[0].div_ceil(c.dx),
        a[1].div_ceil(c.dy),
        a[2].div_ceil(c.dx),
        a[3].div_ceil(c.dy),
    ];
    let nl = cod.levels;
    let mut out = Vec::new();
    for r in 0..=nl {
        let sh = nl - r;
        let up = |v: usize, s: usize| {
            if s >= 63 {
                usize::from(v > 0)
            } else {
                v.div_ceil(1 << s)
            }
        };
        let (x0, y0, x1, y1) = (up(tc[0], sh), up(tc[1], sh), up(tc[2], sh), up(tc[3], sh));
        let (ppx, ppy) = cod.precincts[r];
        if r > 0 && (ppx == 0 || ppy == 0) {
            return None;
        }
        let count = |a: usize, b: usize, p: u32| {
            if b > a {
                b.div_ceil(1 << p) - (a >> p)
            } else {
                0
            }
        };
        let (pw, ph) = (count(x0, x1, ppx), count(y0, y1, ppy));
        let kinds: &[u8] = if r == 0 { &[0] } else { &[1, 2, 3] };
        // Na resolução r > 0 as sub-bandas têm metade do tamanho.
        let (nb, half) = if r == 0 { (nl, 0) } else { (nl - r + 1, 1) };
        let mut bands = Vec::new();
        for &k in kinds {
            let (xo, yo) = ((k & 1) as usize, (k >> 1) as usize);
            let sub = |v: usize, o: usize| {
                if nb == 0 {
                    return v;
                }
                if nb >= 63 {
                    return 0;
                }
                (v.saturating_sub(o << (nb - 1))).div_ceil(1 << nb)
            };
            let (bx0, by0, bx1, by1) = (
                sub(tc[0], xo),
                sub(tc[1], yo),
                sub(tc[2], xo),
                sub(tc[3], yo),
            );
            let idx = if r == 0 { 0 } else { 3 * (r - 1) + k as usize };
            let (e, mant) = match q.style {
                1 => {
                    let (e, m) = *q.steps.first()?;
                    (e.saturating_sub(r.saturating_sub(1) as u32), m)
                }
                _ => *q.steps.get(idx)?,
            };
            let gain = [0, 1, 1, 2][k as usize];
            let step = if cod.reversible {
                1.0
            } else {
                2f32.powi((c.depth + gain) as i32 - e as i32) * (1.0 + mant as f32 / 2048.0)
            };
            let (cbw, cbh) = (cod.cbw.min(ppx - half), cod.cbh.min(ppy - half));
            let mut precincts = Vec::with_capacity(pw * ph);
            for j in 0..ph {
                for i in 0..pw {
                    let px = ((x0 >> ppx) + i) << (ppx - half);
                    let py = ((y0 >> ppy) + j) << (ppy - half);
                    let (ax0, ay0) = (px.max(bx0), py.max(by0));
                    let (ax1, ay1) = (
                        (px + (1 << (ppx - half))).min(bx1),
                        (py + (1 << (ppy - half))).min(by1),
                    );
                    let mut blocks = Vec::new();
                    let (mut cw, mut ch) = (0, 0);
                    if ax1 > ax0 && ay1 > ay0 {
                        cw = ax1.div_ceil(1 << cbw) - (ax0 >> cbw);
                        ch = ay1.div_ceil(1 << cbh) - (ay0 >> cbh);
                        *budget = budget.checked_sub(cw * ch)?;
                        for v in 0..ch {
                            for u in 0..cw {
                                let (cx, cy) =
                                    (((ax0 >> cbw) + u) << cbw, ((ay0 >> cbh) + v) << cbh);
                                blocks.push(Block {
                                    x0: cx.max(ax0),
                                    y0: cy.max(ay0),
                                    x1: (cx + (1 << cbw)).min(ax1),
                                    y1: (cy + (1 << cbh)).min(ay1),
                                    lblock: 3,
                                    ..Block::default()
                                });
                            }
                        }
                    }
                    *budget = budget.checked_sub(1)?;
                    precincts.push(Precinct {
                        cw,
                        ch,
                        blocks,
                        incl: Tree::new(cw, ch),
                        zeros: Tree::new(cw, ch),
                    });
                }
            }
            bands.push(Band {
                kind: k,
                x0: bx0,
                y0: by0,
                step,
                mb: (q.guard + e).saturating_sub(1),
                precincts,
            });
        }
        out.push(Res {
            x0,
            y0,
            x1,
            y1,
            pw,
            ph,
            ppx,
            ppy,
            bands,
        });
    }
    Some(out)
}

/// Percorre os pacotes na ordem de progressão e guarda onde estão os dados
/// de cada bloco.
fn packets(t: &Tile, comps: &[CompInfo], res: &mut [Vec<Res>], a: [usize; 4]) {
    let p = &t.p;
    let maxr = res.iter().map(Vec::len).max().unwrap_or(0);
    let nc = res.len();
    let mut at = 0usize;
    let mut go = |res: &mut [Vec<Res>], l: usize, r: usize, c: usize, k: usize| -> bool {
        packet(t, &mut res[c][r], k, l, &p.cod[c], &mut at).is_some()
    };
    let count = |res: &[Vec<Res>], c: usize, r: usize| res[c].get(r).map_or(0, |r| r.pw * r.ph);
    match p.progression {
        0 | 1 => {
            let (x, y) = if p.progression == 0 {
                (p.layers, maxr)
            } else {
                (maxr, p.layers)
            };
            for i in 0..x {
                for j in 0..y {
                    let (l, r) = if p.progression == 0 { (i, j) } else { (j, i) };
                    for c in 0..nc {
                        for k in 0..count(res, c, r) {
                            if !go(res, l, r, c, k) {
                                return;
                            }
                        }
                    }
                }
            }
        }
        _ => {
            // Por posição: todos os precintos, ordenados pelo canto deles
            // na grade de referência.
            let mut order = Vec::new();
            for (c, comp) in comps.iter().enumerate() {
                for (r, q) in res[c].iter().enumerate() {
                    let sh = p.cod[c].levels - r;
                    for k in 0..q.pw * q.ph {
                        let px = ((q.x0 >> q.ppx) + k % q.pw) << q.ppx;
                        let py = ((q.y0 >> q.ppy) + k / q.pw) << q.ppy;
                        let up = |v: usize, d: usize| {
                            v.checked_shl(sh as u32)
                                .map_or(usize::MAX, |v| v.saturating_mul(d))
                        };
                        let x = if k % q.pw == 0 { a[0] } else { up(px, comp.dx) };
                        let y = if k / q.pw == 0 { a[1] } else { up(py, comp.dy) };
                        order.push(match p.progression {
                            2 => (r, y, x, c, k, r, c),
                            3 => (y, x, c, r, k, r, c),
                            _ => (c, y, x, r, k, r, c),
                        });
                    }
                }
            }
            order.sort_unstable();
            for (_, _, _, _, k, r, c) in order {
                for l in 0..p.layers {
                    if !go(res, l, r, c, k) {
                        return;
                    }
                }
            }
        }
    }
}

fn packet(
    t: &Tile,
    res: &mut Res,
    k: usize,
    layer: usize,
    cod: &Cod,
    at: &mut usize,
) -> Option<()> {
    let d = &t.data[..];
    if *at >= d.len() {
        return None;
    }
    if t.p.sop && d[*at..].starts_with(&[0xff, 0x91]) {
        *at += 6;
    }
    let mut b = PBits {
        d,
        at: *at,
        acc: 0,
        n: 0,
        ff: false,
    };
    let mut todo: Vec<Pending> = Vec::new();
    if b.bit() == 1 {
        for (bi, band) in res.bands.iter_mut().enumerate() {
            let p = &mut band.precincts[k];
            for i in 0..p.cw * p.ch {
                let (x, y) = (i % p.cw, i / p.cw);
                let blk = &mut p.blocks[i];
                let inc = if blk.seen {
                    b.bit() == 1
                } else {
                    p.incl.read(&mut b, x, y, layer as u32 + 1).is_some()
                };
                if !inc {
                    continue;
                }
                if !blk.seen {
                    blk.seen = true;
                    blk.zero = p.zeros.read(&mut b, x, y, 80)?;
                }
                let n = passes(&mut b);
                while b.bit() == 1 {
                    blk.lblock += 1;
                    if blk.lblock > 32 {
                        return None;
                    }
                }
                // Segmentos: um só, ou um por passada (TERMALL), ou os do
                // modo de desvio aritmético.
                let mut segs = Vec::new();
                let (mut left, mut done) = (n, blk.passes);
                while left > 0 {
                    let take = if cod.style & 4 != 0 {
                        1
                    } else if cod.style & 1 != 0 {
                        let to = if done < 10 {
                            10
                        } else if (done - 10) % 3 == 0 {
                            done + 2
                        } else {
                            done + 3 - (done - 10) % 3
                        };
                        (to - done).min(left)
                    } else {
                        left
                    };
                    let bits = blk.lblock + take.ilog2();
                    if bits > 31 {
                        return None;
                    }
                    segs.push((b.bits(bits) as usize, take));
                    left -= take;
                    done += take;
                }
                blk.passes += n;
                todo.push((bi, i, segs));
            }
        }
    }
    b.align();
    *at = b.at;
    if t.p.eph && d.get(*at..).is_some_and(|r| r.starts_with(&[0xff, 0x92])) {
        *at += 2;
    }
    for (bi, i, segs) in todo {
        let blk = &mut res.bands[bi].precincts[k].blocks[i];
        for (len, n) in segs {
            let to = at.checked_add(len)?.min(d.len());
            blk.parts.push((*at, to, n));
            *at = to;
        }
    }
    Some(())
}

fn passes(b: &mut PBits) -> u32 {
    if b.bit() == 0 {
        return 1;
    }
    if b.bit() == 0 {
        return 2;
    }
    let v = b.bits(2);
    if v < 3 {
        return 3 + v;
    }
    let v = b.bits(5);
    if v < 31 {
        return 6 + v;
    }
    37 + b.bits(7)
}

/// Decodifica os blocos e junta as resoluções.
fn synth(res: &[Res], cod: &Cod, data: &[u8]) -> Option<PlaneF> {
    let mut cur = PlaneF {
        x0: 0,
        y0: 0,
        w: 0,
        h: 0,
        d: Vec::new(),
    };
    for (i, r) in res.iter().enumerate() {
        let (w, h) = (r.x1 - r.x0, r.y1 - r.y0);
        let mut out = vec![0.0f32; w * h];
        if i == 0 {
            block_band(&r.bands[0], cod, data, &mut out, w, |x, y| (x, y));
        } else {
            // Entrelaça: a posição na resolução é 2·n (+1 nas altas).
            for y in 0..cur.h {
                for x in 0..cur.w {
                    let (u, v) = (2 * (cur.x0 + x) - r.x0, 2 * (cur.y0 + y) - r.y0);
                    if u < w && v < h {
                        out[v * w + u] = cur.d[y * cur.w + x];
                    }
                }
            }
            for b in &r.bands {
                let (ox, oy) = ((b.kind & 1) as usize, (b.kind >> 1) as usize);
                block_band(b, cod, data, &mut out, w, |x, y| {
                    (
                        (2 * (b.x0 + x) + ox).wrapping_sub(r.x0),
                        (2 * (b.y0 + y) + oy).wrapping_sub(r.y0),
                    )
                });
            }
            inverse(&mut out, w, h, r.x0 & 1, r.y0 & 1, cod.reversible);
        }
        cur = PlaneF {
            x0: r.x0,
            y0: r.y0,
            w,
            h,
            d: out,
        };
    }
    Some(cur)
}

fn block_band(
    b: &Band,
    cod: &Cod,
    data: &[u8],
    out: &mut [f32],
    w: usize,
    place: impl Fn(usize, usize) -> (usize, usize),
) {
    for p in &b.precincts {
        for k in &p.blocks {
            if k.parts.is_empty() || k.zero >= b.mb.max(1) {
                continue;
            }
            let (bw, bh) = (k.x1 - k.x0, k.y1 - k.y0);
            let v = tier1(k, bw, bh, b.kind, b.mb - k.zero, cod, data);
            for y in 0..bh {
                for x in 0..bw {
                    let (m, half) = v[y * bw + x];
                    if m == 0 {
                        continue;
                    }
                    let (u, t) = place(k.x0 - b.x0 + x, k.y0 - b.y0 + y);
                    if u < w {
                        if let Some(o) = out.get_mut(t * w + u) {
                            *o = if cod.reversible && half == 0.0 {
                                m as f32
                            } else {
                                (m as f32 + m.signum() as f32 * half) * b.step
                            };
                        }
                    }
                }
            }
        }
    }
}

/// Decodifica um bloco: valor com sinal e metade do passo que faltou.
fn tier1(
    k: &Block,
    w: usize,
    h: usize,
    kind: u8,
    planes: u32,
    cod: &Cod,
    data: &[u8],
) -> Vec<(i32, f32)> {
    let mut d: Vec<u8> = Vec::new();
    // Com um só segmento os pedaços das camadas formam um fluxo contínuo;
    // com vários, cada um reinicia o decodificador.
    let split = cod.style & 5 != 0;
    let mut segs: Vec<(Vec<u8>, u32)> = Vec::new();
    for &(a, b, n) in &k.parts {
        if split {
            segs.push((data[a..b].to_vec(), n));
        } else {
            d.extend_from_slice(&data[a..b]);
        }
    }
    if split {
        // Segmentos do desvio podem continuar na camada seguinte.
        if cod.style & 4 == 0 {
            let mut joined: Vec<(Vec<u8>, u32)> = Vec::new();
            let mut done = 0;
            for (s, n) in segs {
                let starts = done == 0 || (done >= 10 && (done - 10) % 3 != 1);
                if !starts || done > 0 && done < 10 {
                    if let Some(l) = joined.last_mut() {
                        l.0.extend(s);
                        l.1 += n;
                        done += n;
                        continue;
                    }
                }
                joined.push((s, n));
                done += n;
            }
            segs = joined;
        }
    } else {
        segs.push((d, k.passes));
    }
    let mut s = Coder {
        w,
        h,
        stride: w + 2,
        mag: vec![0; w * h],
        flags: vec![0; (w + 2) * (h + 2)],
        cx: [Cx::default(); 19],
        kind,
        causal: cod.style & 8 != 0,
    };
    s.reset();
    if planes == 0 || planes > 31 {
        return vec![(0, 0.0); w * h];
    }
    let mut bp = planes as i32 - 1;
    let mut kind_pass = 2;
    let mut pass = 0u32;
    'all: for (bytes, n) in &segs {
        let raw = cod.style & 1 != 0 && pass >= 10 && kind_pass != 2;
        let mut src = if raw {
            Src::Raw(PBits {
                d: bytes,
                at: 0,
                acc: 0,
                n: 0,
                ff: false,
            })
        } else {
            Src::Mq(Mq::new(bytes))
        };
        for _ in 0..*n {
            if bp < 0 {
                break 'all;
            }
            match kind_pass {
                0 => s.significance(&mut src, bp as u32),
                1 => s.refinement(&mut src, bp as u32),
                _ => {
                    s.cleanup(&mut src, bp as u32);
                    if cod.style & 32 != 0 {
                        // Símbolo de segmentação.
                        for _ in 0..4 {
                            src.bit(&mut s.cx[18]);
                        }
                    }
                }
            }
            if cod.style & 2 != 0 {
                s.reset();
            }
            pass += 1;
            kind_pass += 1;
            if kind_pass == 3 {
                kind_pass = 0;
                bp -= 1;
            }
        }
    }
    // Planos que não chegaram: reconstrói no meio do intervalo.
    let last = if kind_pass == 0 { bp + 1 } else { bp };
    let half = if last > 0 {
        (1u32 << (last - 1)) as f32
    } else {
        0.0
    };
    let half = if cod.reversible && last <= 0 {
        0.0
    } else {
        half.max(if cod.reversible { 0.0 } else { 0.5 })
    };
    (0..w * h)
        .map(|i| {
            let f = s.flags[(i / w + 1) * s.stride + i % w + 1];
            let m = s.mag[i] as i32;
            (if f & SIGN != 0 { -m } else { m }, half)
        })
        .collect()
}

const SIG: u8 = 1;
const SIGN: u8 = 2;
const VISIT: u8 = 4;
const REFINED: u8 = 8;

enum Src<'a> {
    Mq(Mq<'a>),
    Raw(PBits<'a>),
}

impl Src<'_> {
    fn bit(&mut self, cx: &mut Cx) -> u32 {
        match self {
            Src::Mq(m) => m.bit(cx),
            Src::Raw(r) => r.bit(),
        }
    }
}

struct Coder {
    w: usize,
    h: usize,
    stride: usize,
    mag: Vec<u32>,
    flags: Vec<u8>,
    /// 0..8 significância, 9..13 sinal, 14..16 refino, 17 carreira, 18 uniforme.
    cx: [Cx; 19],
    kind: u8,
    causal: bool,
}

impl Coder {
    fn reset(&mut self) {
        self.cx = [Cx::default(); 19];
        self.cx[0] = Cx::new(4);
        self.cx[17] = Cx::new(3);
        self.cx[18] = Cx::new(46);
    }

    /// Vizinhos significativos: (horizontais, verticais, diagonais).
    fn around(&self, i: usize, y: usize) -> (u8, u8, u8) {
        let f = |j: usize| self.flags[j] & SIG;
        let s = self.stride;
        // Causal: a linha de baixo da faixa não conta.
        let below = !(self.causal && y % 4 == 3);
        let b = |j: usize| if below { f(j) } else { 0 };
        (
            f(i - 1) + f(i + 1),
            f(i - s) + b(i + s),
            f(i - s - 1) + f(i - s + 1) + b(i + s - 1) + b(i + s + 1),
        )
    }

    fn label(&self, i: usize, y: usize) -> usize {
        let (h, v, d) = self.around(i, y);
        let (h, v) = if self.kind == 1 { (v, h) } else { (h, v) };
        if self.kind == 3 {
            let hv = h + v;
            return match (d, hv) {
                (3.., _) => 8,
                (2, 1..) => 7,
                (2, 0) => 6,
                (1, 2..) => 5,
                (1, 1) => 4,
                (1, 0) => 3,
                (0, 2..) => 2,
                (0, 1) => 1,
                _ => 0,
            };
        }
        match (h, v, d) {
            (2, ..) => 8,
            (1, 1.., _) => 7,
            (1, 0, 1..) => 6,
            (1, 0, 0) => 5,
            (0, 2, _) => 4,
            (0, 1, _) => 3,
            (0, 0, 2..) => 2,
            (0, 0, 1) => 1,
            _ => 0,
        }
    }

    fn sign(&mut self, src: &mut Src, i: usize, y: usize) {
        let c = |j: usize| -> i32 {
            let f = self.flags[j];
            if f & SIG == 0 {
                0
            } else if f & SIGN != 0 {
                -1
            } else {
                1
            }
        };
        let s = self.stride;
        let below = if self.causal && y % 4 == 3 {
            0
        } else {
            c(i + s)
        };
        let h = (c(i - 1) + c(i + 1)).clamp(-1, 1);
        let v = (c(i - s) + below).clamp(-1, 1);
        let (cx, x) = match (h, v) {
            (1, 1) => (13, 0),
            (1, 0) => (12, 0),
            (1, -1) => (11, 0),
            (0, 1) => (10, 0),
            (0, 0) => (9, 0),
            (0, -1) => (10, 1),
            (-1, 1) => (11, 1),
            (-1, 0) => (12, 1),
            _ => (13, 1),
        };
        let b = match src {
            Src::Raw(r) => r.bit(),
            Src::Mq(m) => m.bit(&mut self.cx[cx]) ^ x,
        };
        self.flags[i] |= SIG | if b == 1 { SIGN } else { 0 };
    }

    fn stripes(&self) -> impl Iterator<Item = (usize, usize)> {
        let (w, h) = (self.w, self.h);
        (0..h)
            .step_by(4)
            .flat_map(move |y0| (0..w).map(move |x| (x, y0)))
    }

    fn significance(&mut self, src: &mut Src, bp: u32) {
        for (x, y0) in self.stripes() {
            for y in y0..(y0 + 4).min(self.h) {
                let i = (y + 1) * self.stride + x + 1;
                if self.flags[i] & SIG != 0 {
                    continue;
                }
                let l = self.label(i, y);
                if l == 0 {
                    continue;
                }
                if src.bit(&mut self.cx[l]) == 1 {
                    self.sign(src, i, y);
                    self.mag[y * self.w + x] |= 1 << bp;
                }
                self.flags[i] |= VISIT;
            }
        }
    }

    fn refinement(&mut self, src: &mut Src, bp: u32) {
        for (x, y0) in self.stripes() {
            for y in y0..(y0 + 4).min(self.h) {
                let i = (y + 1) * self.stride + x + 1;
                if self.flags[i] & (SIG | VISIT) != SIG {
                    continue;
                }
                let cx = if self.flags[i] & REFINED != 0 {
                    16
                } else {
                    let (h, v, d) = self.around(i, y);
                    if h + v + d > 0 {
                        15
                    } else {
                        14
                    }
                };
                self.mag[y * self.w + x] |= src.bit(&mut self.cx[cx]) << bp;
                self.flags[i] |= REFINED;
            }
        }
    }

    fn cleanup(&mut self, src: &mut Src, bp: u32) {
        for (x, y0) in self.stripes() {
            let mut y = y0;
            let idx = |y: usize| (y + 1) * self.stride + x + 1;
            let whole = y0 + 4 <= self.h
                && (y0..y0 + 4)
                    .all(|y| self.flags[idx(y)] & (SIG | VISIT) == 0 && self.label(idx(y), y) == 0);
            let mut hit = false;
            if whole {
                if src.bit(&mut self.cx[17]) == 0 {
                    continue;
                }
                let r = src.bit(&mut self.cx[18]) << 1 | src.bit(&mut self.cx[18]);
                y += r as usize;
                hit = true;
            }
            while y < (y0 + 4).min(self.h) {
                let i = (y + 1) * self.stride + x + 1;
                if self.flags[i] & (SIG | VISIT) == 0 {
                    let on = hit || {
                        let l = self.label(i, y);
                        src.bit(&mut self.cx[l]) == 1
                    };
                    if on {
                        self.sign(src, i, y);
                        self.mag[y * self.w + x] |= 1 << bp;
                    }
                }
                hit = false;
                y += 1;
            }
        }
        for f in &mut self.flags {
            *f &= !VISIT;
        }
    }
}

/// Transformada inversa em duas dimensões, no lugar.
fn inverse(d: &mut [f32], w: usize, h: usize, px: usize, py: usize, reversible: bool) {
    if w == 0 || h == 0 {
        return;
    }
    // 4 amostras de folga de cada lado, para a extensão simétrica.
    let mut line = vec![0.0f32; w + 10];
    for row in d.chunks_exact_mut(w) {
        line[5..5 + w].copy_from_slice(row);
        lift(&mut line[..], w, px, reversible);
        row.copy_from_slice(&line[5..5 + w]);
    }
    // Colunas em grupos de 16: bem melhor para o cache.
    const G: usize = 16;
    let mut cols = vec![vec![0.0f32; h + 10]; G];
    for x0 in (0..w).step_by(G) {
        let n = G.min(w - x0);
        for y in 0..h {
            for (k, c) in cols[..n].iter_mut().enumerate() {
                c[5 + y] = d[y * w + x0 + k];
            }
        }
        for c in &mut cols[..n] {
            lift(c, h, py, reversible);
        }
        for y in 0..h {
            for (k, c) in cols[..n].iter().enumerate() {
                d[y * w + x0 + k] = c[5 + y];
            }
        }
    }
}

/// `p`: 1 se a primeira amostra é da banda alta.
fn lift(l: &mut [f32], n: usize, p: usize, reversible: bool) {
    if n == 1 {
        if p == 1 {
            l[5] /= 2.0;
        }
        return;
    }
    let period = 2 * (n as i64 - 1);
    let mirror = |i: i64| -> usize {
        let m = i.rem_euclid(period);
        (if m >= n as i64 { period - m } else { m }) as usize
    };
    for i in 1..=5i64 {
        l[(5 - i) as usize] = l[5 + mirror(-i)];
        if let Some(j) = l.get(5 + mirror(n as i64 - 1 + i)).copied() {
            let at = 5 + n - 1 + i as usize;
            if at < l.len() {
                l[at] = j;
            }
        }
    }
    // Índice k do vetor é par quando (k - 5 + p) é par.
    let even = 5 + p;
    let end = 5 + n + 4;
    let mut step = |from: usize, to: usize, f: &dyn Fn(f32, f32, f32) -> f32| {
        let mut k = from;
        while k < to {
            l[k] = f(l[k], l[k - 1], l[k + 1]);
            k += 2;
        }
    };
    if reversible {
        // Pares de 5-1 a 5+n; ímpares de 5 a 5+n-1.
        step(
            even - 2 + 2 * usize::from(p == 1 && even - 2 < 1),
            5 + n + 1,
            &|v, a, b| v - ((a + b + 2.0) / 4.0).floor(),
        );
        step(even - 1, 5 + n, &|v, a, b| v + ((a + b) / 2.0).floor());
        return;
    }
    const A: f32 = -1.586_134_3;
    const B: f32 = -0.052_980_12;
    const G: f32 = 0.882_911_1;
    const D: f32 = 0.443_506_85;
    const K: f32 = 1.230_174_1;
    for (k, v) in l.iter_mut().enumerate().take(end).skip(1) {
        // Escala: baixas × K, altas ÷ K (com o ganho 2 da norma).
        if (k + even) % 2 == 0 {
            *v *= K;
        } else {
            *v /= K;
        }
    }
    let mut step = |from: usize, to: usize, c: f32| {
        let mut k = from;
        while k < to {
            l[k] -= c * (l[k - 1] + l[k + 1]);
            k += 2;
        }
    };
    let e = if even % 2 == 0 { 2 } else { 3 };
    // Cada passo encolhe a parte válida em uma amostra.
    step(e, end - 1, D);
    step(e + 1, end - 2, G);
    step(e + 2, end - 3, B);
    step(e + 1 + if e + 1 < 4 { 2 } else { 0 }, end - 3, A);
}
