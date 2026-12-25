//! Superfície de desenho: preenchimento com antisserrilhado, degradês e
//! contornos com juntas, pontas e tracejado.

use crate::path::{dist, ellipse_pts, Mat};

pub(crate) type Pt = (f32, f32);
/// Polilinha e se ela é fechada.
pub(crate) type Poly = (Vec<Pt>, bool);

/// De onde vem a cor de cada pixel.
pub(crate) enum Shader {
    /// RGBA não pré-multiplicado, 0..1.
    Solid([f32; 4]),
    Gradient {
        /// Dispositivo → espaço do degradê.
        inv: Mat,
        kind: Kind,
        /// (posição, RGBA) em ordem.
        stops: Vec<(f32, [f32; 4])>,
        spread: Spread,
    },
    /// Ladrilho de um `<pattern>`, repetido nos dois eixos, ou os pixels de
    /// uma `<image>` (`repeat` falso: a borda se estende).
    Tile {
        /// Dispositivo → pixels do ladrilho.
        inv: Mat,
        tile: Surface,
        repeat: bool,
    },
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    Linear { a: Pt, b: Pt },
    Radial { c: Pt, r: f32, f: Pt },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Spread {
    Pad,
    Reflect,
    Repeat,
}

impl Shader {
    fn at(&self, x: f32, y: f32) -> [f32; 4] {
        let (inv, kind, stops, spread) = match self {
            Shader::Solid(c) => return *c,
            Shader::Tile { inv, tile, repeat } => {
                let (x, y) = inv.apply(x, y);
                return tile.sample(x, y, *repeat);
            }
            Shader::Gradient {
                inv,
                kind,
                stops,
                spread,
            } => (inv, kind, stops, spread),
        };
        let (x, y) = inv.apply(x, y);
        let t = match *kind {
            Kind::Linear { a, b } => {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let l = dx * dx + dy * dy;
                if l <= 1e-12 {
                    1.0
                } else {
                    ((x - a.0) * dx + (y - a.1) * dy) / l
                }
            }
            Kind::Radial { c, r, f } => {
                // Raio que sai do foco, passa pelo ponto e bate no círculo.
                let (dx, dy) = (x - f.0, y - f.1);
                let (ex, ey) = (f.0 - c.0, f.1 - c.1);
                let a = dx * dx + dy * dy;
                if a <= 1e-12 {
                    0.0
                } else {
                    let b = dx * ex + dy * ey;
                    let k = ex * ex + ey * ey - r * r;
                    let s = (-b + (b * b - a * k).max(0.0).sqrt()) / a;
                    if s > 1e-6 {
                        1.0 / s
                    } else {
                        1.0
                    }
                }
            }
        };
        let t = match spread {
            Spread::Pad => t.clamp(0.0, 1.0),
            Spread::Repeat => t.rem_euclid(1.0),
            Spread::Reflect => {
                let v = t.rem_euclid(2.0);
                if v > 1.0 {
                    2.0 - v
                } else {
                    v
                }
            }
        };
        let i = stops.partition_point(|s| s.0 <= t);
        if i == 0 {
            return stops[0].1;
        }
        if i == stops.len() {
            return stops[i - 1].1;
        }
        let (a, b) = (stops[i - 1], stops[i]);
        let k = (t - a.0) / (b.0 - a.0).max(1e-6);
        [0, 1, 2, 3].map(|j| a.1[j] + (b.1[j] - a.1[j]) * k)
    }
}

/// Pixels RGBA pré-multiplicados em f32. Só a janela que algum desenho
/// alcançou existe na memória (16 bytes por pixel): fora dela é tudo
/// transparente. Um ponteiro que gira num quadro grande custa o ponteiro.
pub(crate) struct Surface {
    pub w: usize,
    pub h: usize,
    /// A janela guardada em `px`.
    win: Win,
    px: Vec<[f32; 4]>,
}

/// Retângulo de pixels: de (`x0`, `y0`) até antes de (`x1`, `y1`).
#[derive(Clone, Copy, Default)]
struct Win {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Win {
    fn w(&self) -> usize {
        self.x1 - self.x0
    }

    fn rows(&self) -> usize {
        match self.w() {
            0 => 0,
            _ => self.y1 - self.y0,
        }
    }
}

impl Surface {
    pub fn new(w: usize, h: usize) -> Surface {
        Surface {
            w,
            h,
            win: Win::default(),
            px: Vec::new(),
        }
    }

    /// Uma superfície cheia com `px` (`w`×`h`).
    pub fn full(w: usize, h: usize, px: Vec<[f32; 4]>) -> Surface {
        let win = Win {
            x0: 0,
            y0: 0,
            x1: w,
            y1: h,
        };
        Surface { w, h, win, px }
    }

    /// Faz a janela conter `need`.
    fn reserve(&mut self, need: Win) {
        let old = self.win;
        if need.rows() == 0 {
            return;
        }
        let empty = old.rows() == 0;
        if !empty
            && need.x0 >= old.x0
            && need.y0 >= old.y0
            && need.x1 <= old.x1
            && need.y1 <= old.y1
        {
            return;
        }
        let win = match empty {
            true => need,
            // Cresce com folga: muitas formas, cada uma um pouco além da
            // anterior, não copiam tudo a cada vez.
            false => {
                let (dx, dy) = (old.w() / 2, old.rows() / 2);
                let low = |a: usize, b: usize, d: usize| match b < a {
                    true => b.min(a.saturating_sub(d)),
                    false => a,
                };
                let high = |a: usize, b: usize, d: usize, max: usize| match b > a {
                    true => b.max(a + d).min(max),
                    false => a,
                };
                Win {
                    x0: low(old.x0, need.x0, dx),
                    y0: low(old.y0, need.y0, dy),
                    x1: high(old.x1, need.x1, dx, self.w),
                    y1: high(old.y1, need.y1, dy, self.h),
                }
            }
        };
        let mut px = vec![[0.0; 4]; win.w() * win.rows()];
        if !empty {
            for (i, row) in self.px.chunks_exact(old.w()).enumerate() {
                let to = (old.y0 + i - win.y0) * win.w() + old.x0 - win.x0;
                px[to..to + row.len()].copy_from_slice(row);
            }
        }
        (self.win, self.px) = (win, px);
    }

    fn get(&self, x: usize, y: usize) -> [f32; 4] {
        let w = &self.win;
        if x < w.x0 || x >= w.x1 || y < w.y0 || y >= w.y1 {
            return [0.0; 4];
        }
        self.px[(y - w.y0) * w.w() + x - w.x0]
    }

    /// Os pixels em 0xAARRGGBB pré-multiplicado.
    pub fn pack(&self) -> Vec<u32> {
        let mut out = vec![0u32; self.w * self.h];
        if self.win.rows() == 0 {
            return out;
        }
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        for (i, row) in self.px.chunks_exact(self.win.w()).enumerate() {
            let to = (self.win.y0 + i) * self.w + self.win.x0;
            for (d, p) in out[to..to + row.len()].iter_mut().zip(row) {
                if p[3] > 0.0 {
                    *d = (q(p[3]) << 24) | (q(p[0]) << 16) | (q(p[1]) << 8) | q(p[2]);
                }
            }
        }
        out
    }

    /// Pixels guardados.
    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.px.len()
    }

    /// Cor (não pré-multiplicada) em (x, y), com a superfície repetida (ou a
    /// borda estendida) e interpolação entre os quatro pixels vizinhos.
    fn sample(&self, x: f32, y: f32, repeat: bool) -> [f32; 4] {
        let (x, y) = (x - 0.5, y - 0.5);
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let at = |dx: f32, dy: f32| {
            let (mut i, mut j) = (x.floor() + dx, y.floor() + dy);
            if repeat {
                i = i.rem_euclid(self.w as f32);
                j = j.rem_euclid(self.h as f32);
            }
            // A conversão satura: negativo vira 0.
            let (i, j) = (i as usize, j as usize);
            self.get(i.min(self.w - 1), j.min(self.h - 1))
        };
        let mut out = [0.0f32; 4];
        for (dx, dy, k) in [
            (0.0, 0.0, (1.0 - fx) * (1.0 - fy)),
            (1.0, 0.0, fx * (1.0 - fy)),
            (0.0, 1.0, (1.0 - fx) * fy),
            (1.0, 1.0, fx * fy),
        ] {
            if k > 1e-4 {
                let c = at(dx, dy);
                for i in 0..4 {
                    out[i] += c[i] * k;
                }
            }
        }
        if out[3] > 1e-6 {
            for i in 0..3 {
                out[i] /= out[3];
            }
        }
        out
    }

    /// Preenche polígonos (em px do dispositivo) com a regra dada.
    pub fn fill<'p>(
        &mut self,
        polys: impl Iterator<Item = &'p [Pt]>,
        evenodd: bool,
        shader: &Shader,
        alpha: f32,
    ) {
        // x0, y0, x1, y1, direção.
        let mut edges: Vec<(f32, f32, f32, f32, f32)> = Vec::new();
        let mut ymax = f32::MIN;
        let (mut xmin, mut xmax) = (f32::MAX, f32::MIN);
        for poly in polys {
            for k in 0..poly.len() {
                let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
                if (a.1 - b.1).abs() < 1e-6 || !(a.0 + a.1 + b.0 + b.1).is_finite() {
                    continue;
                }
                let (dir, a, b) = if a.1 < b.1 { (1.0, a, b) } else { (-1.0, b, a) };
                if b.1 <= 0.0 {
                    continue;
                }
                ymax = ymax.max(b.1);
                xmin = xmin.min(a.0).min(b.0);
                xmax = xmax.max(a.0).max(b.0);
                edges.push((a.0, a.1, b.0, b.1, dir));
            }
        }
        if edges.is_empty() {
            return;
        }
        edges.sort_by(|a, b| a.1.total_cmp(&b.1));
        const SUB: usize = 4;
        let y0 = edges[0].1.floor().max(0.0) as usize;
        let y1 = ymax.ceil().min(self.h as f32) as usize;
        let x0 = xmin.floor().max(0.0) as usize;
        let x1 = xmax.ceil().min(self.w as f32).max(0.0) as usize;
        if y0 >= y1 || x0 >= x1 {
            return;
        }
        self.reserve(Win { x0, y0, x1, y1 });
        let mut cov = vec![0.0f32; self.w + 2];
        let mut xs: Vec<(f32, f32)> = Vec::new();
        // Arestas que alcançam a linha atual.
        let mut active: Vec<usize> = Vec::new();
        let mut next = 0;
        let wgt = 1.0 / SUB as f32;
        for py in y0..y1 {
            while next < edges.len() && edges[next].1 < py as f32 + 1.0 {
                active.push(next);
                next += 1;
            }
            active.retain(|&i| edges[i].3 > py as f32);
            let mut touched = (usize::MAX, 0usize);
            for sub in 0..SUB {
                let sy = py as f32 + (sub as f32 + 0.5) * wgt;
                xs.clear();
                for &i in &active {
                    let (x0, ey0, x1, ey1, dir) = edges[i];
                    if sy >= ey0 && sy < ey1 {
                        xs.push((x0 + (x1 - x0) * (sy - ey0) / (ey1 - ey0), dir));
                    }
                }
                xs.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut wind = 0.0f32;
                for k in 0..xs.len().saturating_sub(1) {
                    wind += xs[k].1;
                    let inside = if evenodd { k % 2 == 0 } else { wind != 0.0 };
                    let (a, b) = (xs[k].0.max(0.0), xs[k + 1].0.min(self.w as f32));
                    if !inside || b <= a {
                        continue;
                    }
                    // Cobertura horizontal exata do intervalo [a, b).
                    let (ia, ib) = (a.floor() as usize, b.floor() as usize);
                    touched = (touched.0.min(ia), touched.1.max(ib + 1));
                    if ia == ib {
                        cov[ia] += (b - a) * wgt;
                    } else {
                        cov[ia] += (ia as f32 + 1.0 - a) * wgt;
                        cov[ia + 1..ib].iter_mut().for_each(|v| *v += wgt);
                        cov[ib] += (b - ib as f32) * wgt;
                    }
                }
            }
            if touched.0 == usize::MAX {
                continue;
            }
            let row = (py - self.win.y0) * self.win.w();
            let left = self.win.x0;
            // O arredondamento de uma aresta pode encostar num pixel vizinho
            // da janela, com cobertura zero.
            let end = touched.1.min(self.win.x1);
            for x in touched.0.max(left)..end {
                let k = cov[x].min(1.0) * alpha;
                if k > 0.0 {
                    let [r, g, b, a] = shader.at(x as f32 + 0.5, py as f32 + 0.5);
                    over(&mut self.px[row + x - left], [r, g, b], k * a);
                }
            }
            cov[touched.0..(touched.1 + 1).min(self.w + 2)].fill(0.0);
        }
    }

    /// Compõe `top` por cima, com opacidade.
    pub fn compose(&mut self, top: &Surface, alpha: f32) {
        let t = top.win;
        if t.rows() == 0 {
            return;
        }
        self.reserve(t);
        for (y, row) in (t.y0..t.y1).zip(top.px.chunks_exact(t.w())) {
            let from = (y - self.win.y0) * self.win.w() + t.x0 - self.win.x0;
            for (d, s) in self.px[from..from + row.len()].iter_mut().zip(row) {
                if s[3] > 0.0 {
                    let inv = 1.0 - s[3] * alpha;
                    for i in 0..4 {
                        d[i] = s[i] * alpha + d[i] * inv;
                    }
                }
            }
        }
    }

    /// Multiplica pela máscara: alfa (recorte) ou luminância.
    pub fn mask(&mut self, m: &Surface, luminance: bool) {
        let w = self.win;
        for (i, d) in self.px.iter_mut().enumerate() {
            let s = m.get(w.x0 + i % w.w(), w.y0 + i / w.w());
            let k = if luminance {
                0.2126 * s[0] + 0.7152 * s[1] + 0.0722 * s[2]
            } else {
                s[3]
            };
            for v in d {
                *v *= k;
            }
        }
    }
}

fn over(d: &mut [f32; 4], c: [f32; 3], k: f32) {
    let inv = 1.0 - k;
    for i in 0..3 {
        d[i] = c[i] * k + d[i] * inv;
    }
    d[3] = k + d[3] * inv;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Join {
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Pen {
    /// Metade da largura, em px do dispositivo.
    pub hw: f32,
    pub cap: Cap,
    pub join: Join,
    pub miter: f32,
}

/// Polígono orientado (todos no mesmo sentido, para a união por `nonzero`).
fn orient(mut p: Vec<Pt>) -> Vec<Pt> {
    let area: f32 = (0..p.len())
        .map(|k| {
            let (a, b) = (p[k], p[(k + 1) % p.len()]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum();
    if area < 0.0 {
        p.reverse();
    }
    p
}

/// Contorno como união de polígonos: um quadrilátero por segmento, mais as
/// juntas e as pontas.
pub(crate) fn stroke(lines: &[Poly], pen: &Pen) -> Vec<Vec<Pt>> {
    let hw = pen.hw;
    let mut out = Vec::new();
    let disc = |c: Pt| orient(ellipse_pts(c.0, c.1, hw, hw, 0.25));
    for (pts, closed) in lines {
        // Segmentos com comprimento, e a direção de cada um.
        let mut p: Vec<Pt> = Vec::with_capacity(pts.len());
        for &q in pts {
            if p.last().map_or(true, |l| dist(*l, q) > 1e-3) {
                p.push(q);
            }
        }
        if p.len() < 2 {
            // Ponto: só aparece com pontas redondas ou quadradas.
            if let (Some(&c), true) = (p.first(), pen.cap != Cap::Butt) {
                out.push(if pen.cap == Cap::Round {
                    disc(c)
                } else {
                    orient(vec![
                        (c.0 - hw, c.1 - hw),
                        (c.0 + hw, c.1 - hw),
                        (c.0 + hw, c.1 + hw),
                        (c.0 - hw, c.1 + hw),
                    ])
                });
            }
            continue;
        }
        let closed = *closed && p.len() > 2;
        let dirs: Vec<Pt> = p
            .windows(2)
            .map(|w| {
                let l = dist(w[0], w[1]);
                ((w[1].0 - w[0].0) / l, (w[1].1 - w[0].1) / l)
            })
            .collect();
        let last = dirs.len() - 1;
        for (k, d) in dirs.iter().enumerate() {
            let (mut a, mut b) = (p[k], p[k + 1]);
            if pen.cap == Cap::Square && !closed {
                if k == 0 {
                    a = (a.0 - d.0 * hw, a.1 - d.1 * hw);
                }
                if k == last {
                    b = (b.0 + d.0 * hw, b.1 + d.1 * hw);
                }
            }
            let (nx, ny) = (-d.1 * hw, d.0 * hw);
            out.push(orient(vec![
                (a.0 + nx, a.1 + ny),
                (b.0 + nx, b.1 + ny),
                (b.0 - nx, b.1 - ny),
                (a.0 - nx, a.1 - ny),
            ]));
        }
        if !closed && pen.cap == Cap::Round {
            out.push(disc(p[0]));
            out.push(disc(p[p.len() - 1]));
        }
        let mut join = |c: Pt, d0: Pt, d1: Pt| {
            let cross = d0.0 * d1.1 - d0.1 * d1.0;
            let dot = d0.0 * d1.0 + d0.1 * d1.1;
            if cross.abs() < 1e-3 && dot > 0.0 {
                return;
            }
            // Curvas subdivididas: os cantos são quase retos.
            if pen.join == Join::Round {
                if hw > 0.4 {
                    out.push(disc(c));
                }
                return;
            }
            // Lado de fora do canto.
            let s = if cross > 0.0 { -1.0 } else { 1.0 };
            let a = (c.0 - d0.1 * hw * s, c.1 + d0.0 * hw * s);
            let b = (c.0 - d1.1 * hw * s, c.1 + d1.0 * hw * s);
            let mut poly = vec![c, a];
            // Razão da mitra: 1/sen(θ/2), com cos θ = -dot.
            let half = ((1.0 + dot) / 2.0).max(0.0).sqrt();
            if pen.join == Join::Miter && half > 1e-3 && 1.0 / half <= pen.miter {
                let (mx, my) = (a.0 + b.0 - 2.0 * c.0, a.1 + b.1 - 2.0 * c.1);
                let l = (mx * mx + my * my).sqrt().max(1e-6);
                let k = hw / half / l;
                poly.push((c.0 + mx * k, c.1 + my * k));
            }
            poly.push(b);
            out.push(orient(poly));
        };
        for k in 1..dirs.len() {
            join(p[k], dirs[k - 1], dirs[k]);
        }
        if closed {
            join(p[0], dirs[last], dirs[0]);
        }
    }
    out
}

/// Aplica `stroke-dasharray` (em px do dispositivo).
pub(crate) fn dash(lines: Vec<Poly>, pattern: &[f32], offset: f32) -> Vec<Poly> {
    let total: f32 = pattern.iter().sum();
    if total <= 0.01 || pattern.iter().any(|v| *v < 0.0) {
        return lines;
    }
    // Quantidade ímpar: a lista se repete.
    let twice = pattern.len() % 2 == 1;
    let pat: Vec<f32> = if twice {
        [pattern, pattern].concat()
    } else {
        pattern.to_vec()
    };
    let total = if twice { total * 2.0 } else { total };
    let mut out = Vec::new();
    for (pts, _) in lines {
        let mut at = offset.rem_euclid(total);
        let mut i = 0;
        while at >= pat[i] {
            at -= pat[i];
            i = (i + 1) % pat.len();
        }
        let mut left = pat[i] - at;
        let mut cur: Vec<Pt> = if i % 2 == 0 {
            pts.first().copied().into_iter().collect()
        } else {
            Vec::new()
        };
        for w in pts.windows(2) {
            let (mut a, b) = (w[0], w[1]);
            let mut l = dist(a, b);
            while l > left {
                let k = left / l;
                a = (a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k);
                l -= left;
                if i % 2 == 0 {
                    cur.push(a);
                    out.push((std::mem::take(&mut cur), false));
                }
                i = (i + 1) % pat.len();
                left = pat[i];
                if i % 2 == 0 {
                    cur = vec![a];
                }
                if out.len() > 20_000 {
                    return out;
                }
            }
            left -= l;
            if i % 2 == 0 {
                cur.push(b);
            }
        }
        if cur.len() > 1 {
            out.push((cur, false));
        }
    }
    out
}
