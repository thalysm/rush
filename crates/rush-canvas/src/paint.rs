//! Tintas: cor sólida, degradês (linear, radial de dois círculos, cônico) e
//! padrões, e a amostragem por pixel (`Shader`).
//!
//! Degradês e padrões vivem no espaço do usuário do momento do desenho: o
//! centro de cada pixel do dispositivo é levado de volta pela inversa da
//! matriz atual e a tinta é avaliada lá. As cores do degradê são
//! interpoladas sem pré-multiplicação (como o Chrome faz no canvas; o CSS
//! interpola pré-multiplicado) e pré-multiplicadas depois, numa tabela de
//! 1024 entradas.

use std::sync::Arc;

use rush_gfx::{Affine, Color, Image};

use crate::blend::{premul, unpack, Px};
use crate::Repeat;

/// Degradê do canvas. Paradas com deslocamento 0..1, em ordem estável.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub stops: Vec<(f32, Color)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GradientKind {
    Linear {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    /// Dois círculos (`createRadialGradient`), como na especificação.
    Radial {
        x0: f32,
        y0: f32,
        r0: f32,
        x1: f32,
        y1: f32,
        r1: f32,
    },
    /// `createConicGradient`: começa no eixo +x girado por `angle`
    /// (radianos) e avança no sentido horário.
    Conic {
        angle: f32,
        x: f32,
        y: f32,
    },
}

impl Gradient {
    pub fn new(kind: GradientKind) -> Gradient {
        Gradient {
            kind,
            stops: Vec::new(),
        }
    }

    pub fn linear(x0: f32, y0: f32, x1: f32, y1: f32) -> Gradient {
        Gradient::new(GradientKind::Linear { x0, y0, x1, y1 })
    }

    pub fn radial(x0: f32, y0: f32, r0: f32, x1: f32, y1: f32, r1: f32) -> Gradient {
        Gradient::new(GradientKind::Radial {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
        })
    }

    pub fn conic(angle: f32, x: f32, y: f32) -> Gradient {
        Gradient::new(GradientKind::Conic { angle, x, y })
    }

    /// `addColorStop`: deslocamentos iguais ficam na ordem em que chegaram.
    /// Fora de 0..1 (o JS lança IndexSizeError) é ignorado.
    pub fn add_stop(&mut self, offset: f32, color: Color) {
        if !(0.0..=1.0).contains(&offset) {
            return;
        }
        let i = self.stops.partition_point(|s| s.0 <= offset);
        self.stops.insert(i, (offset, color));
    }

    /// Cor (pré-multiplicada) no ponto `t`, com as pontas estendidas.
    fn color_at(&self, t: f32) -> Px {
        let s = &self.stops;
        let Some(&(o0, c0)) = s.first() else {
            return [0.0; 4];
        };
        if t <= o0 {
            return premul(c0);
        }
        let (on, cn) = s[s.len() - 1];
        if t >= on {
            return premul(cn);
        }
        // Última parada com deslocamento ≤ t (entre iguais, a mais nova).
        let i = s.partition_point(|p| p.0 <= t) - 1;
        let ((oa, ca), (ob, cb)) = (s[i], s[i + 1]);
        let k = if ob > oa { (t - oa) / (ob - oa) } else { 1.0 };
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * k) / 255.0;
        let a = mix(ca.a, cb.a);
        [
            mix(ca.r, cb.r) * a,
            mix(ca.g, cb.g) * a,
            mix(ca.b, cb.b) * a,
            a,
        ]
    }
}

/// Padrão (`createPattern`). `transform` leva do espaço do padrão ao do
/// usuário (`setTransform` do padrão).
#[derive(Clone, Debug)]
pub struct Pattern {
    pub image: Arc<Image>,
    pub repeat: Repeat,
    pub transform: Affine,
}

/// `fillStyle`/`strokeStyle`.
#[derive(Clone, Debug)]
pub enum Paint {
    Color(Color),
    Gradient(Arc<Gradient>),
    Pattern(Arc<Pattern>),
}

impl Default for Paint {
    fn default() -> Self {
        Paint::Color(Color::BLACK)
    }
}

const LUT: usize = 1024;

/// Como um eixo da imagem se estende além dela.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Tile {
    Repeat,
    /// Transparente fora.
    Decal,
    /// Repete a borda de [lo, hi) (retângulo de origem do `drawImage`).
    Clamp(i32, i32),
}

/// Tinta pronta para amostrar pixels do dispositivo.
pub(crate) enum Shader<'a> {
    Solid(Px),
    Linear {
        inv: Affine,
        p0: (f32, f32),
        /// Vetor do eixo dividido pelo quadrado do comprimento.
        k: (f32, f32),
        lut: Vec<Px>,
    },
    Radial {
        inv: Affine,
        g: RadialGeom,
        lut: Vec<Px>,
    },
    Conic {
        inv: Affine,
        c: (f32, f32),
        angle: f32,
        lut: Vec<Px>,
    },
    Image {
        img: &'a Image,
        /// Do dispositivo para os pixels da imagem.
        inv: Affine,
        tx: Tile,
        ty: Tile,
        smooth: bool,
    },
}

/// Geometria do degradê radial: ω tal que o ponto está no círculo
/// (c0 + ω·cd, r0 + ω·dr), o maior ω com raio ≥ 0.
pub(crate) struct RadialGeom {
    c0: (f32, f32),
    r0: f32,
    cd: (f32, f32),
    dr: f32,
    a: f32,
}

impl RadialGeom {
    fn omega(&self, x: f32, y: f32) -> Option<f32> {
        let (px, py) = (x - self.c0.0, y - self.c0.1);
        let b = px * self.cd.0 + py * self.cd.1 + self.r0 * self.dr;
        let c = px * px + py * py - self.r0 * self.r0;
        let ok = |w: f32| self.r0 + w * self.dr >= 0.0;
        if self.a.abs() < 1e-6 * (1.0 + b.abs()) {
            if b == 0.0 {
                return None;
            }
            let w = c / (2.0 * b);
            return ok(w).then_some(w);
        }
        let disc = b * b - self.a * c;
        if disc < 0.0 {
            return None;
        }
        let sq = disc.sqrt();
        let (w1, w2) = ((b + sq) / self.a, (b - sq) / self.a);
        let (hi, lo) = if w1 > w2 { (w1, w2) } else { (w2, w1) };
        if ok(hi) {
            Some(hi)
        } else if ok(lo) {
            Some(lo)
        } else {
            None
        }
    }
}

fn lut(g: &Gradient) -> Vec<Px> {
    (0..LUT)
        .map(|i| g.color_at(i as f32 / (LUT - 1) as f32))
        .collect()
}

#[inline]
fn lut_at(lut: &[Px], t: f32) -> Px {
    let i = (t.clamp(0.0, 1.0) * (LUT - 1) as f32 + 0.5) as usize;
    lut[i.min(LUT - 1)]
}

impl<'a> Shader<'a> {
    /// Shader da tinta sob a matriz `ctm`. Degradês degenerados (sem
    /// paradas, pontos iguais) e matrizes não inversíveis pintam
    /// transparente.
    pub fn new(paint: &'a Paint, ctm: &Affine, smooth: bool) -> Shader<'a> {
        const NOTHING: Shader<'static> = Shader::Solid([0.0; 4]);
        match paint {
            Paint::Color(c) => Shader::Solid(premul(*c)),
            Paint::Gradient(g) => {
                let Some(inv) = ctm.invert() else {
                    return NOTHING;
                };
                if g.stops.is_empty() {
                    return NOTHING;
                }
                match g.kind {
                    GradientKind::Linear { x0, y0, x1, y1 } => {
                        let (dx, dy) = (x1 - x0, y1 - y0);
                        let l2 = dx * dx + dy * dy;
                        if l2 <= 0.0 || !l2.is_finite() {
                            return NOTHING;
                        }
                        Shader::Linear {
                            inv,
                            p0: (x0, y0),
                            k: (dx / l2, dy / l2),
                            lut: lut(g),
                        }
                    }
                    GradientKind::Radial {
                        x0,
                        y0,
                        r0,
                        x1,
                        y1,
                        r1,
                    } => {
                        if x0 == x1 && y0 == y1 && r0 == r1 {
                            return NOTHING;
                        }
                        let cd = (x1 - x0, y1 - y0);
                        let dr = r1 - r0;
                        Shader::Radial {
                            inv,
                            g: RadialGeom {
                                c0: (x0, y0),
                                r0,
                                cd,
                                dr,
                                a: cd.0 * cd.0 + cd.1 * cd.1 - dr * dr,
                            },
                            lut: lut(g),
                        }
                    }
                    GradientKind::Conic { angle, x, y } => Shader::Conic {
                        inv,
                        c: (x, y),
                        angle,
                        lut: lut(g),
                    },
                }
            }
            Paint::Pattern(p) => {
                let m = ctm.then(&p.transform);
                let Some(inv) = m.invert() else {
                    return NOTHING;
                };
                if p.image.width == 0 || p.image.height == 0 {
                    return NOTHING;
                }
                let (tx, ty) = match p.repeat {
                    Repeat::Repeat => (Tile::Repeat, Tile::Repeat),
                    Repeat::RepeatX => (Tile::Repeat, Tile::Decal),
                    Repeat::RepeatY => (Tile::Decal, Tile::Repeat),
                    Repeat::NoRepeat => (Tile::Decal, Tile::Decal),
                };
                Shader::Image {
                    img: &p.image,
                    inv,
                    tx,
                    ty,
                    smooth,
                }
            }
        }
    }

    /// Cor única, se a tinta for sólida.
    pub fn solid(&self) -> Option<Px> {
        match self {
            Shader::Solid(c) => Some(*c),
            _ => None,
        }
    }

    /// Pinta `out.len()` pixels da linha `y` a partir da coluna `x0`.
    pub fn shade_row(&self, x0: i32, y: i32, out: &mut [Px]) {
        let (cx, cy) = (x0 as f32 + 0.5, y as f32 + 0.5);
        match self {
            Shader::Solid(c) => out.fill(*c),
            Shader::Linear { inv, p0, k, lut } => {
                let (ux, uy) = inv.apply(cx, cy);
                let t0 = (ux - p0.0) * k.0 + (uy - p0.1) * k.1;
                let dt = inv.a * k.0 + inv.b * k.1;
                for (i, o) in out.iter_mut().enumerate() {
                    *o = lut_at(lut, t0 + dt * i as f32);
                }
            }
            Shader::Radial { inv, g, lut } => {
                let (ux, uy) = inv.apply(cx, cy);
                for (i, o) in out.iter_mut().enumerate() {
                    let (x, y) = (ux + inv.a * i as f32, uy + inv.b * i as f32);
                    *o = match g.omega(x, y) {
                        Some(w) => lut_at(lut, w),
                        None => [0.0; 4],
                    };
                }
            }
            Shader::Conic { inv, c, angle, lut } => {
                let (ux, uy) = inv.apply(cx, cy);
                let tau = std::f32::consts::TAU;
                for (i, o) in out.iter_mut().enumerate() {
                    let (x, y) = (ux + inv.a * i as f32 - c.0, uy + inv.b * i as f32 - c.1);
                    let t = ((y.atan2(x) - angle) / tau).rem_euclid(1.0);
                    *o = lut_at(lut, t);
                }
            }
            Shader::Image {
                img,
                inv,
                tx,
                ty,
                smooth,
            } => {
                let (ux, uy) = inv.apply(cx, cy);
                for (i, o) in out.iter_mut().enumerate() {
                    let (u, v) = (ux + inv.a * i as f32, uy + inv.b * i as f32);
                    *o = if *smooth {
                        bilinear(img, u, v, *tx, *ty)
                    } else {
                        texel(img, u.floor() as i32, v.floor() as i32, *tx, *ty)
                    };
                }
            }
        }
    }
}

/// Índice do texel `i` num eixo de tamanho `n` (`None` = transparente).
#[inline]
fn wrap(i: i32, n: i32, t: Tile) -> Option<i32> {
    match t {
        Tile::Repeat => Some(i.rem_euclid(n)),
        Tile::Decal => (0..n).contains(&i).then_some(i),
        Tile::Clamp(lo, hi) => Some(i.clamp(lo, hi - 1).clamp(0, n - 1)),
    }
}

#[inline]
fn texel(img: &Image, x: i32, y: i32, tx: Tile, ty: Tile) -> Px {
    let (w, h) = (img.width as i32, img.height as i32);
    match (wrap(x, w, tx), wrap(y, h, ty)) {
        (Some(x), Some(y)) => unpack(img.px[(y * w + x) as usize]),
        _ => [0.0; 4],
    }
}

fn bilinear(img: &Image, u: f32, v: f32, tx: Tile, ty: Tile) -> Px {
    if !u.is_finite() || !v.is_finite() {
        return [0.0; 4];
    }
    let (fx, fy) = (u - 0.5, v - 0.5);
    let (x0, y0) = (fx.floor(), fy.floor());
    let (ax, ay) = (fx - x0, fy - y0);
    let (x0, y0) = (x0 as i32, y0 as i32);
    let p00 = texel(img, x0, y0, tx, ty);
    let p10 = texel(img, x0 + 1, y0, tx, ty);
    let p01 = texel(img, x0, y0 + 1, tx, ty);
    let p11 = texel(img, x0 + 1, y0 + 1, tx, ty);
    let mut o = [0.0f32; 4];
    for c in 0..4 {
        let top = p00[c] + (p10[c] - p00[c]) * ax;
        let bot = p01[c] + (p11[c] - p01[c]) * ax;
        o[c] = top + (bot - top) * ay;
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_stay_sorted_and_stable() {
        let mut g = Gradient::linear(0.0, 0.0, 10.0, 0.0);
        g.add_stop(1.0, Color::BLACK);
        g.add_stop(0.5, Color::rgb(255, 0, 0));
        g.add_stop(0.5, Color::rgb(0, 0, 255));
        g.add_stop(0.0, Color::WHITE);
        g.add_stop(1.5, Color::WHITE);
        let offs: Vec<f32> = g.stops.iter().map(|s| s.0).collect();
        assert_eq!(offs, vec![0.0, 0.5, 0.5, 1.0]);
        assert_eq!(g.stops[1].1, Color::rgb(255, 0, 0));
        // Parada dura: antes de 0.5 vermelho, logo depois azul.
        assert!(g.color_at(0.4999)[0] > 0.99);
        assert!(g.color_at(0.5001)[2] > 0.99);
    }

    #[test]
    fn radial_focal_inside() {
        // Círculos concêntricos: ω = (dist - r0) / (r1 - r0).
        let g = RadialGeom {
            c0: (0.0, 0.0),
            r0: 0.0,
            cd: (0.0, 0.0),
            dr: 10.0,
            a: -100.0,
        };
        assert!((g.omega(5.0, 0.0).unwrap() - 0.5).abs() < 1e-5);
        assert!((g.omega(0.0, 10.0).unwrap() - 1.0).abs() < 1e-5);
    }
}
