//! Rasterização de polígonos com cobertura por área exata.
//!
//! Cada aresta deposita, num buffer de acumulação do tamanho da caixa
//! envolvente, a área com sinal que cobre em cada célula (o método dos
//! rasterizadores de fontes como font-rs/stb_truetype). Uma soma acumulada
//! por linha dá o enrolamento fracionário de cada pixel; a regra de
//! preenchimento o converte em cobertura: nonzero = `min(|w|, 1)`, evenodd
//! = onda triangular de período 2. É exato para regiões que não se
//! sobrepõem dentro do mesmo pixel e nunca serrilha: um retângulo alinhado
//! a pixels inteiros sai nítido, uma borda no meio do pixel dá 50%.
//!
//! Só as linhas da caixa envolvente (recortada pela área visível) são
//! tocadas; o trecho de aresta à esquerda da área vira uma vertical na
//! borda (ainda conta para o enrolamento) e o trecho à direita é descartado.

use crate::path::Pt;
use crate::FillRule;

/// Retângulo inteiro semiaberto [x0, x1) × [y0, y1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> IRect {
        IRect { x0, y0, x1, y1 }
    }

    pub fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub fn intersect(&self, o: &IRect) -> IRect {
        IRect::new(
            self.x0.max(o.x0),
            self.y0.max(o.y0),
            self.x1.min(o.x1),
            self.y1.min(o.y1),
        )
    }

    pub fn union(&self, o: &IRect) -> IRect {
        IRect::new(
            self.x0.min(o.x0),
            self.y0.min(o.y0),
            self.x1.max(o.x1),
            self.y1.max(o.y1),
        )
    }

    pub fn outset(&self, d: i32) -> IRect {
        IRect::new(self.x0 - d, self.y0 - d, self.x1 + d, self.y1 + d)
    }

    pub fn translate(&self, dx: i32, dy: i32) -> IRect {
        IRect::new(self.x0 + dx, self.y0 + dy, self.x1 + dx, self.y1 + dy)
    }
}

/// Máscara de cobertura (0..1) sobre um retângulo do dispositivo.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mask {
    pub x0: i32,
    pub y0: i32,
    pub w: usize,
    pub h: usize,
    pub a: Vec<f32>,
}

impl Mask {
    pub fn new(r: IRect) -> Mask {
        let (w, h) = ((r.x1 - r.x0).max(0) as usize, (r.y1 - r.y0).max(0) as usize);
        Mask {
            x0: r.x0,
            y0: r.y0,
            w,
            h,
            a: vec![0.0; w * h],
        }
    }

    pub fn rect(&self) -> IRect {
        IRect::new(
            self.x0,
            self.y0,
            self.x0 + self.w as i32,
            self.y0 + self.h as i32,
        )
    }

    /// Cobertura em (x, y) do dispositivo; 0 fora.
    pub fn at(&self, x: i32, y: i32) -> f32 {
        let (u, v) = (x - self.x0, y - self.y0);
        if u < 0 || v < 0 || u as usize >= self.w || v as usize >= self.h {
            return 0.0;
        }
        self.a[v as usize * self.w + u as usize]
    }

    /// Linha `y` do dispositivo (`None` fora).
    pub fn row(&self, y: i32) -> Option<&[f32]> {
        let v = y - self.y0;
        if v < 0 || v as usize >= self.h {
            return None;
        }
        let s = v as usize * self.w;
        Some(&self.a[s..s + self.w])
    }
}

/// Cobertura dos polígonos (fechados implicitamente, em px do dispositivo)
/// dentro de `clip`. `None` se nada cai na área.
pub(crate) fn fill_polys(polys: &[Vec<Pt>], rule: FillRule, clip: IRect) -> Option<Mask> {
    let (mut xmin, mut ymin, mut xmax, mut ymax) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in polys.iter().filter(|p| p.len() >= 2) {
        for &(x, y) in p {
            if !x.is_finite() || !y.is_finite() {
                return None;
            }
            xmin = xmin.min(x);
            xmax = xmax.max(x);
            ymin = ymin.min(y);
            ymax = ymax.max(y);
        }
    }
    if xmin > xmax {
        return None;
    }
    let r = IRect::new(
        xmin.floor() as i32,
        ymin.floor() as i32,
        xmax.ceil() as i32,
        ymax.ceil() as i32,
    )
    .intersect(&clip);
    if r.is_empty() {
        return None;
    }
    let (w, h) = ((r.x1 - r.x0) as usize, (r.y1 - r.y0) as usize);
    let stride = w + 2;
    let mut acc = vec![0.0f32; stride * h];
    let (ox, oy) = (r.x0 as f32, r.y0 as f32);
    let (wf, hf) = (w as f32, h as f32);
    for p in polys.iter().filter(|p| p.len() >= 2) {
        for k in 0..p.len() {
            let a = p[k];
            let b = p[(k + 1) % p.len()];
            edge(
                &mut acc,
                stride,
                wf,
                hf,
                (a.0 - ox, a.1 - oy),
                (b.0 - ox, b.1 - oy),
            );
        }
    }
    // Soma acumulada por linha, compactando no próprio buffer (a escrita em
    // y·w + x nunca passa da leitura em y·(w+2) + x).
    let mut any = false;
    for y in 0..h {
        let mut s = 0.0f32;
        for x in 0..w {
            s += acc[y * stride + x];
            let c = coverage(s, rule);
            any |= c > 0.0;
            acc[y * w + x] = c;
        }
    }
    if !any {
        return None;
    }
    acc.truncate(w * h);
    Some(Mask {
        x0: r.x0,
        y0: r.y0,
        w,
        h,
        a: acc,
    })
}

fn coverage(s: f32, rule: FillRule) -> f32 {
    let a = s.abs();
    let c = match rule {
        FillRule::NonZero => a.min(1.0),
        FillRule::EvenOdd => {
            let t = a % 2.0;
            if t > 1.0 {
                2.0 - t
            } else {
                t
            }
        }
    };
    // Resíduos de arredondamento da soma longa.
    if c < 2e-4 {
        0.0
    } else if c > 1.0 - 2e-4 {
        1.0
    } else {
        c
    }
}

/// Aresta em coordenadas locais da caixa, recortada em x para [0, w].
fn edge(acc: &mut [f32], stride: usize, w: f32, h: f32, a: Pt, b: Pt) {
    if a.1 == b.1 || (a.1 <= 0.0 && b.1 <= 0.0) || (a.1 >= h && b.1 >= h) {
        return;
    }
    if a.0 <= 0.0 && b.0 <= 0.0 {
        line(acc, stride, w, h, (0.0, a.1), (0.0, b.1));
        return;
    }
    if a.0 >= w && b.0 >= w {
        return;
    }
    if (0.0..=w).contains(&a.0) && (0.0..=w).contains(&b.0) {
        line(acc, stride, w, h, a, b);
        return;
    }
    // Corta nos cruzamentos com x = 0 e x = w.
    let mut ts = [0.0f32, 1.0, 1.0, 1.0];
    let mut n = 1;
    let dx = b.0 - a.0;
    for bound in [0.0, w] {
        let t = (bound - a.0) / dx;
        if t > 0.0 && t < 1.0 {
            ts[n] = t;
            n += 1;
        }
    }
    ts[n] = 1.0;
    ts[1..n].sort_by(f32::total_cmp);
    let at = |t: f32| (a.0 + dx * t, a.1 + (b.1 - a.1) * t);
    for i in 0..n {
        let (p, q) = (at(ts[i]), at(ts[i + 1]));
        let mid = (p.0 + q.0) * 0.5;
        if mid < 0.0 {
            line(acc, stride, w, h, (0.0, p.1), (0.0, q.1));
        } else if mid <= w {
            line(
                acc,
                stride,
                w,
                h,
                (p.0.clamp(0.0, w), p.1),
                (q.0.clamp(0.0, w), q.1),
            );
        }
    }
}

/// Deposita a área com sinal de um segmento (x já dentro de [0, w]).
fn line(acc: &mut [f32], stride: usize, w: f32, h: f32, p0: Pt, p1: Pt) {
    if p0.1 == p1.1 {
        return;
    }
    let (dir, p0, p1) = if p0.1 < p1.1 {
        (1.0f32, p0, p1)
    } else {
        (-1.0, p1, p0)
    };
    let dxdy = (p1.0 - p0.0) / (p1.1 - p0.1);
    let mut x = p0.0;
    let ystart = if p0.1 < 0.0 {
        x -= p0.1 * dxdy;
        0
    } else {
        p0.1 as usize
    };
    x = x.clamp(0.0, w);
    let yend = (p1.1.ceil().min(h).max(0.0)) as usize;
    for y in ystart..yend {
        let row = &mut acc[y * stride..(y + 1) * stride];
        let dy = ((y + 1) as f32).min(p1.1) - (y as f32).max(p0.1);
        let xnext = (x + dxdy * dy).clamp(0.0, w);
        let d = dy * dir;
        let (x0, x1) = if x < xnext { (x, xnext) } else { (xnext, x) };
        let x0f = x0.floor();
        let x0i = x0f as usize;
        let x1c = x1.ceil();
        let x1i = x1c as usize;
        if x1i <= x0i + 1 {
            // Dentro de uma só coluna: área à direita do ponto médio.
            let xm = 0.5 * (x + xnext) - x0f;
            row[x0i] += d - d * xm;
            row[x0i + 1] += d * xm;
        } else {
            let s = 1.0 / (x1 - x0);
            let fx0 = x0 - x0f;
            let a0 = 0.5 * s * (1.0 - fx0) * (1.0 - fx0);
            let fx1 = x1 - x1c + 1.0;
            let am = 0.5 * s * fx1 * fx1;
            row[x0i] += d * a0;
            if x1i == x0i + 2 {
                row[x0i + 1] += d * (1.0 - a0 - am);
            } else {
                let a1 = s * (1.5 - fx0);
                row[x0i + 1] += d * (a1 - a0);
                for v in &mut row[x0i + 2..x1i - 1] {
                    *v += d * s;
                }
                let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                row[x1i - 1] += d * (1.0 - a2 - am);
            }
            row[x1i] += d * am;
        }
        x = xnext;
    }
}

/// Ponto dentro dos polígonos pela regra dada (pontos sobre a borda contam
/// como dentro, como pede `isPointInPath`).
pub(crate) fn contains(polys: &[Vec<Pt>], x: f32, y: f32, rule: FillRule) -> bool {
    let mut wind = 0i32;
    for p in polys.iter().filter(|p| p.len() >= 2) {
        for k in 0..p.len() {
            let a = p[k];
            let b = p[(k + 1) % p.len()];
            if on_segment(a, b, (x, y)) {
                return true;
            }
            let side = (b.0 - a.0) * (y - a.1) - (x - a.0) * (b.1 - a.1);
            if a.1 <= y {
                if b.1 > y && side > 0.0 {
                    wind += 1;
                }
            } else if b.1 <= y && side < 0.0 {
                wind -= 1;
            }
        }
    }
    match rule {
        FillRule::NonZero => wind != 0,
        FillRule::EvenOdd => wind % 2 != 0,
    }
}

fn on_segment(a: Pt, b: Pt, p: Pt) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (a.0 + dx * t - p.0, a.1 + dy * t - p.1);
    qx * qx + qy * qy < 1e-6
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f32, y0: f32, x1: f32, y1: f32) -> Vec<Pt> {
        vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
    }

    #[test]
    fn crisp_integer_rect() {
        let m = fill_polys(
            &[square(1.0, 1.0, 4.0, 3.0)],
            FillRule::NonZero,
            IRect::new(0, 0, 8, 8),
        )
        .unwrap();
        assert_eq!(m.rect(), IRect::new(1, 1, 4, 3));
        assert!(m.a.iter().all(|&c| c == 1.0));
    }

    #[test]
    fn half_pixel_and_diagonal() {
        let m = fill_polys(
            &[square(0.5, 0.0, 2.0, 1.0)],
            FillRule::NonZero,
            IRect::new(0, 0, 8, 8),
        )
        .unwrap();
        assert!((m.at(0, 0) - 0.5).abs() < 1e-5 && m.at(1, 0) == 1.0);
        // Triângulo cobrindo metade do pixel na diagonal.
        let m = fill_polys(
            &[vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)]],
            FillRule::NonZero,
            IRect::new(0, 0, 4, 4),
        )
        .unwrap();
        assert!((m.at(0, 0) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn clipped_to_area_and_rules() {
        // Metade fora pela esquerda e por cima: o resto continua coberto.
        let m = fill_polys(
            &[square(-5.0, -5.0, 3.0, 3.0)],
            FillRule::NonZero,
            IRect::new(0, 0, 8, 8),
        )
        .unwrap();
        assert_eq!(m.rect(), IRect::new(0, 0, 3, 3));
        assert!(m.a.iter().all(|&c| c == 1.0));
        let nested = [square(0.0, 0.0, 6.0, 6.0), square(2.0, 2.0, 4.0, 4.0)];
        let nz = fill_polys(&nested, FillRule::NonZero, IRect::new(0, 0, 8, 8)).unwrap();
        let eo = fill_polys(&nested, FillRule::EvenOdd, IRect::new(0, 0, 8, 8)).unwrap();
        assert_eq!((nz.at(3, 3), eo.at(3, 3), eo.at(1, 1)), (1.0, 0.0, 1.0));
        assert!(contains(&nested, 3.0, 3.0, FillRule::NonZero));
        assert!(!contains(&nested, 3.0, 3.0, FillRule::EvenOdd));
        assert!(
            contains(&nested, 0.0, 3.0, FillRule::EvenOdd),
            "borda conta"
        );
    }
}
