//! Sombreados (tipos 1 a 7), avaliados por pixel do dispositivo.

use std::rc::Rc;

use rush_gfx::{Affine, Image};

use crate::color::Space;
use crate::file::File;
use crate::func::Func;
use crate::obj::{Dict, Obj};

const RAMP: usize = 512;
/// Triângulos de uma malha.
const MAX_TRIS: usize = 1 << 20;

pub struct Shading {
    space: Rc<Space>,
    pub background: Option<[u8; 3]>,
    pub bbox: Option<[f32; 4]>,
    kind: Kind,
}

enum Kind {
    Function {
        domain: [f32; 4],
        inv: Affine,
        func: Func,
    },
    Axial {
        c: [f32; 4],
        extend: [bool; 2],
        ramp: Vec<[u8; 3]>,
    },
    Radial {
        c: [f32; 6],
        extend: [bool; 2],
        ramp: Vec<[u8; 3]>,
    },
    Mesh(Vec<Tri>),
}

/// Triângulo: vértices no espaço do sombreado e cores já em sRGB.
struct Tri {
    p: [(f32, f32); 3],
    c: [[f32; 3]; 3],
}

impl Shading {
    pub fn new(f: &File, o: &Obj, spaces: Option<&Dict>) -> Option<Shading> {
        let o = f.resolve(o);
        let d = o.dict()?;
        let space = Space::new(f, d.get("ColorSpace").or(d.get("CS"))?, spaces)?;
        if matches!(*space, Space::Pattern(_)) {
            return None;
        }
        let nums = |k: &str| f.nums(&f.get(d, k));
        let func = d.get("Function").and_then(|o| Func::new(f, o));
        let kind = f.get(d, "ShadingType").int()?;
        let extend = {
            let e = f.get(d, "Extend");
            let b = |i: usize| {
                e.array()
                    .and_then(|a| a.get(i))
                    .and_then(|o| f.resolve(o).bool())
                    .unwrap_or(false)
            };
            [b(0), b(1)]
        };
        let ramp = |func: &Func| -> Vec<[u8; 3]> {
            let t = nums("Domain");
            let (a, b) = match t[..] {
                [a, b, ..] => (a, b),
                _ => (0.0, 1.0),
            };
            (0..RAMP)
                .map(|i| space.rgb(&func.eval(&[a + (b - a) * i as f32 / (RAMP - 1) as f32])))
                .collect()
        };
        let kind = match kind {
            1 => {
                let m = match nums("Matrix")[..] {
                    [a, b, c, d, e, f] => Affine::new(a, b, c, d, e, f),
                    _ => Affine::IDENTITY,
                };
                Kind::Function {
                    domain: nums("Domain").try_into().unwrap_or([0.0, 1.0, 0.0, 1.0]),
                    inv: m.invert()?,
                    func: func?,
                }
            }
            2 => Kind::Axial {
                c: nums("Coords").try_into().ok()?,
                extend,
                ramp: ramp(func.as_ref()?),
            },
            3 => Kind::Radial {
                c: nums("Coords").try_into().ok()?,
                extend,
                ramp: ramp(func.as_ref()?),
            },
            k @ 4..=7 => {
                let s = o.stream()?;
                let data = f.decode(s)?;
                let int = |k: &str| f.get(d, k).int().unwrap_or(0).clamp(0, 32) as u32;
                let n = if func.is_some() { 1 } else { space.comps() };
                let dec = nums("Decode");
                if dec.len() < 4 + 2 * n {
                    return None;
                }
                let mut r = Reader {
                    d: &data,
                    at: 0,
                    coord: int("BitsPerCoordinate"),
                    comp: int("BitsPerComponent"),
                    flag: int("BitsPerFlag"),
                    dec,
                    n,
                };
                if r.coord == 0 || r.comp == 0 || (k != 5 && r.flag == 0) {
                    return None;
                }
                let color = |c: &[f32]| -> [f32; 3] {
                    let v = match &func {
                        Some(f) => space.rgb(&f.eval(&c[..1])),
                        None => space.rgb(c),
                    };
                    v.map(|v| v as f32)
                };
                let mut t = Vec::new();
                match k {
                    4 => free(&mut r, &color, &mut t),
                    5 => {
                        let row = f.get(d, "VerticesPerRow").int()?.clamp(2, 1 << 16) as usize;
                        lattice(&mut r, row, &color, &mut t);
                    }
                    _ => patches(&mut r, k == 7, &color, &mut t),
                }
                Kind::Mesh(t)
            }
            _ => return None,
        };
        let background = nums("Background");
        Some(Shading {
            background: (background.len() == space.comps()).then(|| space.rgb(&background)),
            bbox: nums("BBox").try_into().ok(),
            space,
            kind,
        })
    }

    /// Imagem `w`×`h` cujo pixel (0, 0) é o (x0, y0) do dispositivo; `m`
    /// leva do espaço do sombreado ao dispositivo.
    pub fn render(
        &self,
        m: &Affine,
        x0: i32,
        y0: i32,
        w: usize,
        h: usize,
        background: bool,
    ) -> Option<Image> {
        let bg = match self.background.filter(|_| background) {
            Some(c) => pack(c),
            None => 0,
        };
        let mut px = vec![bg; w * h];
        let inv = m.invert();
        let each = |px: &mut [u32], f: &mut dyn FnMut(f32, f32) -> Option<[u8; 3]>| {
            let Some(inv) = &inv else { return };
            for y in 0..h {
                for x in 0..w {
                    let (u, v) =
                        inv.apply((x0 + x as i32) as f32 + 0.5, (y0 + y as i32) as f32 + 0.5);
                    if let Some(b) = self.bbox {
                        if u < b[0].min(b[2])
                            || u > b[0].max(b[2])
                            || v < b[1].min(b[3])
                            || v > b[1].max(b[3])
                        {
                            continue;
                        }
                    }
                    if let Some(c) = f(u, v) {
                        px[y * w + x] = pack(c);
                    }
                }
            }
        };
        let at =
            |ramp: &[[u8; 3]], t: f32| ramp[(t.clamp(0.0, 1.0) * (RAMP - 1) as f32 + 0.5) as usize];
        match &self.kind {
            Kind::Function {
                domain: d,
                inv,
                func,
            } => each(&mut px, &mut |x, y| {
                let (u, v) = inv.apply(x, y);
                ((d[0]..=d[1]).contains(&u) && (d[2]..=d[3]).contains(&v))
                    .then(|| self.space.rgb(&func.eval(&[u, v])))
            }),
            Kind::Axial { c, extend, ramp } => {
                let (dx, dy) = (c[2] - c[0], c[3] - c[1]);
                let l = dx * dx + dy * dy;
                each(&mut px, &mut |x, y| {
                    if l == 0.0 {
                        return None;
                    }
                    let t = ((x - c[0]) * dx + (y - c[1]) * dy) / l;
                    ((t >= 0.0 || extend[0]) && (t <= 1.0 || extend[1])).then(|| at(ramp, t))
                });
            }
            Kind::Radial { c, extend, ramp } => {
                let [x0, y0, r0, x1, y1, r1] = *c;
                let (dx, dy, dr) = (x1 - x0, y1 - y0, r1 - r0);
                let a = dx * dx + dy * dy - dr * dr;
                each(&mut px, &mut |x, y| {
                    let (px, py) = (x - x0, y - y0);
                    let b = px * dx + py * dy + r0 * dr;
                    let q = px * px + py * py - r0 * r0;
                    let ok = |t: f32| {
                        (r0 + t * dr >= 0.0 && (t >= 0.0 || extend[0]) && (t <= 1.0 || extend[1]))
                            .then_some(t)
                    };
                    let t = if a.abs() < 1e-6 {
                        if b == 0.0 {
                            return None;
                        }
                        ok(q / (2.0 * b))?
                    } else {
                        let disc = b * b - a * q;
                        if disc < 0.0 {
                            return None;
                        }
                        let s = disc.sqrt();
                        let (t0, t1) = ((b + s) / a, (b - s) / a);
                        ok(t0.max(t1)).or_else(|| ok(t0.min(t1)))?
                    };
                    Some(at(ramp, t))
                });
            }
            Kind::Mesh(t) => {
                for t in t {
                    let p = t.p.map(|(x, y)| {
                        let (x, y) = m.apply(x, y);
                        (x - x0 as f32, y - y0 as f32)
                    });
                    triangle(&p, &t.c, &mut px, w, h);
                }
            }
        }
        Some(Image {
            width: w as u32,
            height: h as u32,
            px,
        })
    }
}

fn pack(c: [u8; 3]) -> u32 {
    0xff << 24 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32
}

/// Preenche um triângulo com cor interpolada. Sem suavizar as bordas: os
/// vizinhos da malha se encostam sem frestas.
fn triangle(p: &[(f32, f32); 3], c: &[[f32; 3]; 3], px: &mut [u32], w: usize, h: usize) {
    let det = (p[1].1 - p[2].1) * (p[0].0 - p[2].0) + (p[2].0 - p[1].0) * (p[0].1 - p[2].1);
    if det == 0.0 || !det.is_finite() {
        return;
    }
    let ys = p.map(|p| p.1);
    let (lo, hi) = (
        ys.iter().fold(f32::MAX, |a, b| a.min(*b)),
        ys.iter().fold(f32::MIN, |a, b| a.max(*b)),
    );
    let from = (lo - 0.5).ceil().max(0.0) as usize;
    let to = ((hi + 0.5).ceil().max(0.0) as usize).min(h);
    for y in from..to {
        let cy = y as f32 + 0.5;
        // Trecho da linha dentro do triângulo.
        let (mut a, mut b) = (f32::MAX, f32::MIN);
        for i in 0..3 {
            let (q, r) = (p[i], p[(i + 1) % 3]);
            if (q.1 <= cy) != (r.1 <= cy) {
                let x = q.0 + (cy - q.1) / (r.1 - q.1) * (r.0 - q.0);
                a = a.min(x);
                b = b.max(x);
            }
        }
        if a > b {
            continue;
        }
        let xa = (a - 0.5).floor().max(0.0) as usize;
        let xb = ((b + 0.5).ceil().max(0.0) as usize).min(w);
        for x in xa..xb {
            let cx = x as f32 + 0.5;
            let l0 = ((p[1].1 - p[2].1) * (cx - p[2].0) + (p[2].0 - p[1].0) * (cy - p[2].1)) / det;
            let l1 = ((p[2].1 - p[0].1) * (cx - p[2].0) + (p[0].0 - p[2].0) * (cy - p[2].1)) / det;
            let (l0, l1) = (l0.clamp(0.0, 1.0), l1.clamp(0.0, 1.0));
            let l2 = (1.0 - l0 - l1).max(0.0);
            px[y * w + x] = pack(std::array::from_fn(|k| {
                (l0 * c[0][k] + l1 * c[1][k] + l2 * c[2][k] + 0.5).min(255.0) as u8
            }));
        }
    }
}

struct Reader<'a> {
    d: &'a [u8],
    at: usize,
    coord: u32,
    comp: u32,
    flag: u32,
    dec: Vec<f32>,
    n: usize,
}

type Color<'a> = &'a dyn Fn(&[f32]) -> [f32; 3];
type Vertex = ((f32, f32), [f32; 3]);

impl Reader<'_> {
    fn bits(&mut self, n: u32) -> Option<u32> {
        if self.at + n as usize > self.d.len() * 8 {
            return None;
        }
        let mut v = 0u64;
        for _ in 0..n {
            v = v << 1 | (self.d[self.at / 8] >> (7 - self.at % 8) & 1) as u64;
            self.at += 1;
        }
        Some(v as u32)
    }

    fn scaled(&mut self, bits: u32, i: usize) -> Option<f32> {
        let v = self.bits(bits)? as f64 / ((1u64 << bits) - 1) as f64;
        let (a, b) = (self.dec[i * 2], self.dec[i * 2 + 1]);
        Some(a + v as f32 * (b - a))
    }

    fn point(&mut self) -> Option<(f32, f32)> {
        Some((self.scaled(self.coord, 0)?, self.scaled(self.coord, 1)?))
    }

    fn color(&mut self, f: Color) -> Option<[f32; 3]> {
        let c: Vec<f32> = (0..self.n)
            .map(|i| self.scaled(self.comp, 2 + i))
            .collect::<Option<_>>()?;
        Some(f(&c))
    }

    fn align(&mut self) {
        self.at = self.at.next_multiple_of(8);
    }
}

fn tri(a: Vertex, b: Vertex, c: Vertex, out: &mut Vec<Tri>) {
    out.push(Tri {
        p: [a.0, b.0, c.0],
        c: [a.1, b.1, c.1],
    });
}

fn free(r: &mut Reader, f: Color, out: &mut Vec<Tri>) {
    let mut v: Vec<Vertex> = Vec::new();
    let mut need = 0;
    while out.len() < MAX_TRIS {
        let Some(flag) = r.bits(r.flag) else { break };
        let (Some(p), Some(c)) = (r.point(), r.color(f)) else {
            break;
        };
        r.align();
        if need == 0 {
            match flag & 3 {
                1 if v.len() == 3 => {
                    v.remove(0);
                }
                2 if v.len() == 3 => {
                    v.remove(1);
                }
                _ => {
                    v.clear();
                    need = 3;
                }
            }
        }
        v.push((p, c));
        need = need.max(1) - 1;
        if v.len() == 3 {
            tri(v[0], v[1], v[2], out);
        }
    }
}

fn lattice(r: &mut Reader, row: usize, f: Color, out: &mut Vec<Tri>) {
    let mut prev: Vec<Vertex> = Vec::new();
    while out.len() < MAX_TRIS {
        let mut cur = Vec::with_capacity(row);
        for _ in 0..row {
            let (Some(p), Some(c)) = (r.point(), r.color(f)) else {
                return;
            };
            r.align();
            cur.push((p, c));
        }
        if !prev.is_empty() {
            for i in 0..row - 1 {
                tri(prev[i], prev[i + 1], cur[i], out);
                tri(prev[i + 1], cur[i], cur[i + 1], out);
            }
        }
        prev = cur;
    }
}

/// Retalhos de Coons (6) e de produto tensorial (7).
fn patches(r: &mut Reader, tensor: bool, f: Color, out: &mut Vec<Tri>) {
    // Pontos da borda no sentido da norma (12) mais os 4 de dentro.
    let mut b = [(0.0f32, 0.0f32); 16];
    let mut c = [[0.0f32; 3]; 4];
    let mut any = false;
    while out.len() < MAX_TRIS {
        let Some(flag) = r.bits(r.flag) else { break };
        let flag = if any { flag & 3 } else { 0 };
        let (mut np, mut nc) = (0, 0);
        if flag > 0 {
            // Herda uma borda do anterior.
            let k = flag as usize * 3;
            let e = [b[k], b[k + 1], b[k + 2], b[(k + 3) % 12]];
            b[..4].copy_from_slice(&e);
            (c[0], c[1]) = (c[flag as usize], c[(flag as usize + 1) % 4]);
            (np, nc) = (4, 2);
        }
        let total = if tensor { 16 } else { 12 };
        for p in b.iter_mut().take(total).skip(np) {
            let Some(q) = r.point() else { return };
            *p = q;
        }
        for q in c.iter_mut().skip(nc) {
            let Some(v) = r.color(f) else { return };
            *q = v;
        }
        r.align();
        any = true;
        // Matriz 4×4 [coluna][linha]: a borda sobe pela esquerda.
        let mut g = [[(0.0f32, 0.0f32); 4]; 4];
        for (i, (u, v)) in [
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (1, 3),
            (2, 3),
            (3, 3),
            (3, 2),
            (3, 1),
            (3, 0),
            (2, 0),
            (1, 0),
        ]
        .into_iter()
        .enumerate()
        {
            g[u][v] = b[i];
        }
        if tensor {
            (g[1][1], g[1][2], g[2][2], g[2][1]) = (b[12], b[13], b[14], b[15]);
        } else {
            // Coons vira tensorial com estes pontos internos.
            let mix = |w: [((usize, usize), f32); 8]| {
                w.iter().fold((0.0, 0.0), |a, ((u, v), k)| {
                    (a.0 + g[*u][*v].0 * k / 9.0, a.1 + g[*u][*v].1 * k / 9.0)
                })
            };
            let inner = |u: usize, v: usize| {
                let (cu, cv) = (if u == 1 { 0 } else { 3 }, if v == 1 { 0 } else { 3 });
                let (ou, ov) = (3 - cu, 3 - cv);
                mix([
                    ((cu, cv), -4.0),
                    ((cu, v), 6.0),
                    ((u, cv), 6.0),
                    ((cu, ov), -2.0),
                    ((ou, cv), -2.0),
                    ((ou, v), 3.0),
                    ((u, ov), 3.0),
                    ((ou, ov), -1.0),
                ])
            };
            let v = [inner(1, 1), inner(1, 2), inner(2, 2), inner(2, 1)];
            (g[1][1], g[1][2], g[2][2], g[2][1]) = (v[0], v[1], v[2], v[3]);
        }
        const N: usize = 12;
        let bern = |t: f32| {
            let s = 1.0 - t;
            [s * s * s, 3.0 * t * s * s, 3.0 * t * t * s, t * t * t]
        };
        let grid: Vec<Vertex> = (0..=N)
            .flat_map(|i| (0..=N).map(move |j| (i as f32 / N as f32, j as f32 / N as f32)))
            .map(|(u, v)| {
                let (bu, bv) = (bern(u), bern(v));
                let mut p = (0.0, 0.0);
                for (i, col) in g.iter().enumerate() {
                    for (j, q) in col.iter().enumerate() {
                        let w = bu[i] * bv[j];
                        p.0 += q.0 * w;
                        p.1 += q.1 * w;
                    }
                }
                // Cores nos cantos: 0 (0,0), 1 (0,1), 2 (1,1), 3 (1,0).
                let k = std::array::from_fn(|k| {
                    (1.0 - u) * ((1.0 - v) * c[0][k] + v * c[1][k])
                        + u * ((1.0 - v) * c[3][k] + v * c[2][k])
                });
                (p, k)
            })
            .collect();
        for i in 0..N {
            for j in 0..N {
                let q = |i: usize, j: usize| grid[i * (N + 1) + j];
                tri(q(i, j), q(i + 1, j), q(i, j + 1), out);
                tri(q(i + 1, j), q(i, j + 1), q(i + 1, j + 1), out);
            }
        }
    }
}
