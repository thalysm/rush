//! Caminhos vetoriais (retas, quadráticas, cúbicas e arcos) com
//! preenchimento e contorno antisserrilhados, para os ícones da interface.
//!
//! - [`Path`] guarda comandos em coordenadas do usuário; o achatamento em
//!   retas acontece na hora de pintar, já com a transformação aplicada (a
//!   tolerância fica em px do dispositivo, então o ícone é nítido em
//!   qualquer escala).
//! - [`Canvas::fill_path`] preenche pela regra *nonzero* com cobertura
//!   analítica por área assinada (sem supersampling): cada aresta soma a área
//!   que cobre em cada pixel e a soma acumulada na linha dá a cobertura.
//! - [`Canvas::stroke_path`] contorna com junções e terminações redondas: a
//!   cobertura de cada pixel vem da distância até o segmento mais próximo, e
//!   os segmentos se juntam pelo máximo (sem somar alfa onde se sobrepõem, ao
//!   contrário de desenhar segmento por segmento).

use rush_gfx::{Affine, Color, Rect};

use crate::{Canvas, IRect};

/// Tolerância do achatamento de curvas, em px do dispositivo.
const FLATTEN_TOL: f32 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmd {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

/// Caminho vetorial (vários subcaminhos).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    cmds: Vec<Cmd>,
    /// Ponto corrente e início do subcaminho, para `close` e arcos.
    cur: Option<(f32, f32)>,
    start: (f32, f32),
}

/// Subcaminho achatado em px do dispositivo.
struct Poly {
    pts: Vec<(f32, f32)>,
    closed: bool,
}

impl Path {
    pub fn new() -> Path {
        Path::default()
    }

    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    pub fn move_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.cmds.push(Cmd::Move(x, y));
        self.cur = Some((x, y));
        self.start = (x, y);
        self
    }

    /// Reta até `(x, y)`; sem ponto corrente, vira `move_to`.
    pub fn line_to(&mut self, x: f32, y: f32) -> &mut Self {
        if self.cur.is_none() {
            return self.move_to(x, y);
        }
        self.cmds.push(Cmd::Line(x, y));
        self.cur = Some((x, y));
        self
    }

    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) -> &mut Self {
        if self.cur.is_none() {
            self.move_to(cx, cy);
        }
        self.cmds.push(Cmd::Quad(cx, cy, x, y));
        self.cur = Some((x, y));
        self
    }

    pub fn cubic_to(
        &mut self,
        c1x: f32,
        c1y: f32,
        c2x: f32,
        c2y: f32,
        x: f32,
        y: f32,
    ) -> &mut Self {
        if self.cur.is_none() {
            self.move_to(c1x, c1y);
        }
        self.cmds.push(Cmd::Cubic(c1x, c1y, c2x, c2y, x, y));
        self.cur = Some((x, y));
        self
    }

    /// Arco de circunferência de centro `(cx, cy)` e raio `r`, do ângulo
    /// `a0` ao `a1` (graus; 0° aponta para a direita e o sentido positivo é
    /// o horário, com y para baixo). Liga-se ao ponto corrente por uma reta
    /// (ou começa um subcaminho). Vira cúbicas de no máximo 90°.
    pub fn arc(&mut self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> &mut Self {
        let (s0, c0) = a0.to_radians().sin_cos();
        let p0 = (cx + r * c0, cy + r * s0);
        match self.cur {
            None => {
                self.move_to(p0.0, p0.1);
            }
            Some(c) if (c.0 - p0.0).abs() > 1e-4 || (c.1 - p0.1).abs() > 1e-4 => {
                self.line_to(p0.0, p0.1);
            }
            Some(_) => {}
        }
        let sweep = a1 - a0;
        if sweep.abs() < 1e-4 || r <= 0.0 {
            return self;
        }
        let n = (sweep.abs() / 90.0).ceil().max(1.0) as usize;
        let step = (sweep / n as f32).to_radians();
        // Distância dos pontos de controle para um arco de `step` radianos.
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let mut a = a0.to_radians();
        for _ in 0..n {
            let b = a + step;
            let (sa, ca) = a.sin_cos();
            let (sb, cb) = b.sin_cos();
            let p1 = (cx + r * ca, cy + r * sa);
            let p2 = (cx + r * cb, cy + r * sb);
            self.cubic_to(
                p1.0 - k * r * sa,
                p1.1 + k * r * ca,
                p2.0 + k * r * sb,
                p2.1 - k * r * cb,
                p2.0,
                p2.1,
            );
            a = b;
        }
        self
    }

    /// Fecha o subcaminho (reta até o começo).
    pub fn close(&mut self) -> &mut Self {
        if self.cur.is_some() {
            self.cmds.push(Cmd::Close);
            self.cur = Some(self.start);
        }
        self
    }

    /// Circunferência inteira (subcaminho fechado, sentido horário).
    pub fn circle(&mut self, cx: f32, cy: f32, r: f32) -> &mut Self {
        self.cur = None;
        self.arc(cx, cy, r, 0.0, 360.0);
        self.close()
    }

    /// Retângulo de cantos arredondados (subcaminho fechado, sentido horário).
    pub fn round_rect(&mut self, r: Rect, radius: f32) -> &mut Self {
        let rad = radius.min(r.w / 2.0).min(r.h / 2.0).max(0.0);
        self.cur = None;
        self.move_to(r.x + rad, r.y);
        self.line_to(r.right() - rad, r.y);
        self.arc(r.right() - rad, r.y + rad, rad, -90.0, 0.0);
        self.line_to(r.right(), r.bottom() - rad);
        self.arc(r.right() - rad, r.bottom() - rad, rad, 0.0, 90.0);
        self.line_to(r.x + rad, r.bottom());
        self.arc(r.x + rad, r.bottom() - rad, rad, 90.0, 180.0);
        self.line_to(r.x, r.y + rad);
        self.arc(r.x + rad, r.y + rad, rad, 180.0, 270.0);
        self.close()
    }

    /// Polilinha (aberta ou fechada) a partir de pontos.
    pub fn polyline(&mut self, pts: &[(f32, f32)], closed: bool) -> &mut Self {
        if let Some((&first, rest)) = pts.split_first() {
            self.move_to(first.0, first.1);
            for p in rest {
                self.line_to(p.0, p.1);
            }
            if closed {
                self.close();
            }
        }
        self
    }

    /// Caixa envolvente dos pontos e pontos de controle (coordenadas do
    /// usuário); `None` se vazio.
    pub fn bounds(&self) -> Option<Rect> {
        let mut b: Option<(f32, f32, f32, f32)> = None;
        let mut add = |x: f32, y: f32| {
            b = Some(match b {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        };
        for c in &self.cmds {
            match *c {
                Cmd::Move(x, y) | Cmd::Line(x, y) => add(x, y),
                Cmd::Quad(a, b2, x, y) => {
                    add(a, b2);
                    add(x, y);
                }
                Cmd::Cubic(a, b2, c2, d, x, y) => {
                    add(a, b2);
                    add(c2, d);
                    add(x, y);
                }
                Cmd::Close => {}
            }
        }
        b.map(|(x0, y0, x1, y1)| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }

    /// Achata em polilinhas já transformadas por `m` (px do dispositivo).
    fn flatten(&self, m: &Affine) -> Vec<Poly> {
        let mut out: Vec<Poly> = Vec::new();
        let mut cur: Vec<(f32, f32)> = Vec::new();
        // O subcaminho corrente começou com `move_to` (um ponto sozinho vira
        // um disco no contorno); depois de `close` ele só guarda o começo.
        let mut explicit = false;
        let mut last = (0.0f32, 0.0f32);
        let flush =
            |out: &mut Vec<Poly>, cur: &mut Vec<(f32, f32)>, explicit: bool, closed: bool| {
                if cur.len() >= 2 || (explicit && !cur.is_empty()) {
                    out.push(Poly {
                        pts: std::mem::take(cur),
                        closed,
                    });
                } else {
                    cur.clear();
                }
            };
        for c in &self.cmds {
            match *c {
                Cmd::Move(x, y) => {
                    flush(&mut out, &mut cur, explicit, false);
                    explicit = true;
                    last = m.apply(x, y);
                    cur.push(last);
                }
                Cmd::Line(x, y) => {
                    last = m.apply(x, y);
                    cur.push(last);
                }
                Cmd::Quad(cx, cy, x, y) => {
                    let c1 = m.apply(cx, cy);
                    let p = m.apply(x, y);
                    // Quadrática como cúbica equivalente.
                    let a = (
                        last.0 + 2.0 / 3.0 * (c1.0 - last.0),
                        last.1 + 2.0 / 3.0 * (c1.1 - last.1),
                    );
                    let b = (
                        p.0 + 2.0 / 3.0 * (c1.0 - p.0),
                        p.1 + 2.0 / 3.0 * (c1.1 - p.1),
                    );
                    flatten_cubic(&mut cur, last, a, b, p);
                    last = p;
                }
                Cmd::Cubic(ax, ay, bx, by, x, y) => {
                    let a = m.apply(ax, ay);
                    let b = m.apply(bx, by);
                    let p = m.apply(x, y);
                    flatten_cubic(&mut cur, last, a, b, p);
                    last = p;
                }
                Cmd::Close => {
                    if let Some(&first) = cur.first() {
                        last = first;
                    }
                    flush(&mut out, &mut cur, explicit, true);
                    // Um `line_to` depois de `close` continua do começo.
                    cur.push(last);
                    explicit = false;
                }
            }
        }
        flush(&mut out, &mut cur, explicit, false);
        out
    }
}

/// Acrescenta a cúbica `p0 a b p1` (sem `p0`) como segmentos de reta. O
/// número de passos vem da curvatura (segunda diferença dos controles).
fn flatten_cubic(
    out: &mut Vec<(f32, f32)>,
    p0: (f32, f32),
    a: (f32, f32),
    b: (f32, f32),
    p1: (f32, f32),
) {
    let ddx = (p0.0 - 2.0 * a.0 + b.0)
        .abs()
        .max((a.0 - 2.0 * b.0 + p1.0).abs());
    let ddy = (p0.1 - 2.0 * a.1 + b.1)
        .abs()
        .max((a.1 - 2.0 * b.1 + p1.1).abs());
    let dd = (ddx * ddx + ddy * ddy).sqrt();
    // Erro máximo de uma corda ≈ (3/4)·dd/n² (Wang).
    let n = ((0.75 * dd / FLATTEN_TOL).sqrt().ceil() as usize).clamp(1, 96);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let u = 1.0 - t;
        let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        out.push((
            w0 * p0.0 + w1 * a.0 + w2 * b.0 + w3 * p1.0,
            w0 * p0.1 + w1 * a.1 + w2 * b.1 + w3 * p1.1,
        ));
    }
}

/// Caixa (px inteiros) dos pontos, com margem.
fn poly_bounds(polys: &[Poly], pad: f32) -> Option<(f32, f32, f32, f32)> {
    let mut b: Option<(f32, f32, f32, f32)> = None;
    for p in polys {
        for &(x, y) in &p.pts {
            if !x.is_finite() || !y.is_finite() {
                return None;
            }
            b = Some(match b {
                None => (x, y, x, y),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
            });
        }
    }
    b.map(|(x0, y0, x1, y1)| (x0 - pad, y0 - pad, x1 + pad, y1 + pad))
}

/// Distância de `p` ao segmento `a`–`b`.
#[inline]
fn seg_dist(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 1e-12 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (a.0 + t * dx - p.0, a.1 + t * dy - p.1);
    (qx * qx + qy * qy).sqrt()
}

/// Soma na tabela de área assinada a contribuição da aresta `p0`–`p1`
/// (coordenadas locais: `0 ≤ x ≤ w`). Cada linha tem `stride` células.
fn accumulate_line(acc: &mut [f32], stride: usize, h: usize, p0: (f32, f32), p1: (f32, f32)) {
    if (p0.1 - p1.1).abs() <= 1e-6 {
        return;
    }
    let (dir, p0, p1) = if p0.1 < p1.1 {
        (1.0f32, p0, p1)
    } else {
        (-1.0f32, p1, p0)
    };
    let dxdy = (p1.0 - p0.0) / (p1.1 - p0.1);
    let mut x = p0.0;
    let y_start = p0.1.max(0.0);
    if p0.1 < 0.0 {
        x -= p0.1 * dxdy;
    }
    let y_end = (p1.1.ceil().max(0.0) as usize).min(h);
    let last_cell = stride - 1;
    for y in (y_start as usize)..y_end {
        let row = y * stride;
        let dy = ((y + 1) as f32).min(p1.1) - (y as f32).max(p0.1);
        if dy <= 0.0 {
            continue;
        }
        let xnext = x + dxdy * dy;
        let d = dy * dir;
        let (x0, x1) = if x < xnext { (x, xnext) } else { (xnext, x) };
        let x0f = x0.floor();
        let x0i = x0f as usize;
        let x1c = x1.ceil();
        let x1i = x1c as usize;
        if x1i <= x0i + 1 {
            // A aresta fica dentro de uma coluna nesta linha.
            let xm = 0.5 * (x + xnext) - x0f;
            acc[row + x0i.min(last_cell)] += d - d * xm;
            acc[row + (x0i + 1).min(last_cell)] += d * xm;
        } else {
            let s = 1.0 / (x1 - x0);
            let fx0 = x0 - x0f;
            let a0 = 0.5 * s * (1.0 - fx0) * (1.0 - fx0);
            let fx1 = x1 - x1c + 1.0;
            let am = 0.5 * s * fx1 * fx1;
            acc[row + x0i.min(last_cell)] += d * a0;
            if x1i == x0i + 2 {
                acc[row + (x0i + 1).min(last_cell)] += d * (1.0 - a0 - am);
            } else {
                let a1 = s * (1.5 - fx0);
                acc[row + (x0i + 1).min(last_cell)] += d * (a1 - a0);
                for xi in x0i + 2..x1i - 1 {
                    acc[row + xi.min(last_cell)] += d * s;
                }
                let a2 = a1 + (x1i - x0i - 3) as f32 * s;
                acc[row + (x1i - 1).min(last_cell)] += d * (1.0 - a2 - am);
            }
            acc[row + x1i.min(last_cell)] += d * am;
        }
        x = xnext;
    }
}

impl Canvas<'_> {
    /// Área (px inteiros) de uma caixa em px do dispositivo, já recortada.
    fn path_area(&self, b: (f32, f32, f32, f32)) -> IRect {
        let r = IRect {
            x0: b.0.floor() as i32,
            y0: b.1.floor() as i32,
            x1: b.2.ceil() as i32 + 1,
            y1: b.3.ceil() as i32 + 1,
        };
        r.intersect(&self.clip)
    }

    /// Preenche `path` (transformado por `m`) com a cor `c`, regra *nonzero*.
    /// Subcaminhos abertos são fechados implicitamente.
    pub fn fill_path(&mut self, path: &Path, m: &Affine, c: Color) {
        if c.a == 0 {
            return;
        }
        let polys = path.flatten(m);
        let Some(bb) = poly_bounds(&polys, 0.0) else {
            return;
        };
        let area = self.path_area(bb);
        if area.is_empty() {
            return;
        }
        // Tudo à esquerda da área é projetado na borda esquerda (mantém a
        // contagem de voltas); à direita, na borda direita.
        let (ox, oy) = (area.x0 as f32, area.y0 as f32);
        let w = (area.x1 - area.x0) as usize;
        let h = (area.y1 - area.y0) as usize;
        let stride = w + 2;
        let mut acc = vec![0.0f32; stride * h];
        let lx = |x: f32| (x - ox).clamp(0.0, w as f32);
        for p in &polys {
            let n = p.pts.len();
            if n < 2 {
                continue;
            }
            for i in 0..n {
                let a = p.pts[i];
                let b = p.pts[(i + 1) % n];
                accumulate_line(
                    &mut acc,
                    stride,
                    h,
                    (lx(a.0), a.1 - oy),
                    (lx(b.0), b.1 - oy),
                );
            }
        }
        let cw = self.w as usize;
        for y in 0..h {
            let row = &acc[y * stride..y * stride + stride];
            let mut sum = 0.0f32;
            let base = (area.y0 as usize + y) * cw + area.x0 as usize;
            for (x, v) in row.iter().take(w).enumerate() {
                sum += v;
                let cov = sum.abs().min(1.0);
                if cov > 1.0 / 512.0 {
                    let a = (cov * c.a as f32 + 0.5) as u32;
                    self.put(base + x, c, a);
                }
            }
        }
    }

    /// Contorna `path` (transformado por `m`) com largura `width` em px do
    /// dispositivo, junções e terminações redondas. Um subcaminho de um ponto
    /// só vira um disco.
    pub fn stroke_path(&mut self, path: &Path, m: &Affine, width: f32, c: Color) {
        if c.a == 0 || width <= 0.0 {
            return;
        }
        let polys = path.flatten(m);
        // Traço mais fino que 1 px: desenha com 1 px e atenua (evita
        // falhas e mantém a "tinta" proporcional).
        let eff = width.max(1.0);
        let fade = width / eff;
        let hw = eff / 2.0;
        let Some(bb) = poly_bounds(&polys, hw + 1.0) else {
            return;
        };
        let area = self.path_area(bb);
        if area.is_empty() {
            return;
        }
        let w = (area.x1 - area.x0) as usize;
        let h = (area.y1 - area.y0) as usize;
        let mut cov = vec![0.0f32; w * h];
        let (ox, oy) = (area.x0 as f32, area.y0 as f32);
        let mut seg = |a: (f32, f32), b: (f32, f32)| {
            let x0 = ((a.0.min(b.0) - hw - 1.0 - ox).floor().max(0.0)) as usize;
            let y0 = ((a.1.min(b.1) - hw - 1.0 - oy).floor().max(0.0)) as usize;
            let x1 = ((a.0.max(b.0) + hw + 1.0 - ox).ceil().max(0.0) as usize).min(w);
            let y1 = ((a.1.max(b.1) + hw + 1.0 - oy).ceil().max(0.0) as usize).min(h);
            for y in y0..y1 {
                let py = oy + y as f32 + 0.5;
                let row = &mut cov[y * w..y * w + w];
                for (x, slot) in row.iter_mut().enumerate().take(x1).skip(x0) {
                    let d = seg_dist((ox + x as f32 + 0.5, py), a, b);
                    let k = (hw + 0.5 - d).clamp(0.0, 1.0);
                    if k > *slot {
                        *slot = k;
                    }
                }
            }
        };
        for p in &polys {
            match p.pts.len() {
                0 => {}
                1 => seg(p.pts[0], p.pts[0]),
                n => {
                    for i in 0..n - 1 {
                        seg(p.pts[i], p.pts[i + 1]);
                    }
                    if p.closed {
                        seg(p.pts[n - 1], p.pts[0]);
                    }
                }
            }
        }
        let cw = self.w as usize;
        let alpha = c.a as f32 * fade;
        for y in 0..h {
            let base = (area.y0 as usize + y) * cw + area.x0 as usize;
            for (x, &k) in cov[y * w..y * w + w].iter().enumerate() {
                if k > 0.0 {
                    let a = (k * alpha + 0.5) as u32;
                    if a > 0 {
                        self.put(base + x, c, a);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(w: u32, h: u32, f: impl FnOnce(&mut Canvas)) -> Vec<u32> {
        let mut buf = vec![0u32; (w * h) as usize];
        let mut c = Canvas::new(&mut buf, w, h);
        f(&mut c);
        buf
    }

    /// Cobertura (0..1) a partir do canal vermelho (branco sobre preto).
    fn cov(px: &[u32], w: u32, x: u32, y: u32) -> f32 {
        ((px[(y * w + x) as usize] >> 16) & 0xff) as f32 / 255.0
    }

    fn total(px: &[u32]) -> f32 {
        px.iter().map(|p| ((p >> 16) & 0xff) as f32 / 255.0).sum()
    }

    #[test]
    fn fill_square_exact_and_half_pixels() {
        let px = draw(10, 10, |c| {
            let mut p = Path::new();
            p.polyline(&[(2.0, 2.0), (6.0, 2.0), (6.0, 6.0), (2.0, 6.0)], true);
            c.fill_path(&p, &Affine::IDENTITY, Color::WHITE);
        });
        assert!((cov(&px, 10, 3, 3) - 1.0).abs() < 0.01);
        assert_eq!(cov(&px, 10, 1, 3), 0.0);
        assert_eq!(cov(&px, 10, 6, 3), 0.0);
        assert!((total(&px) - 16.0).abs() < 0.1, "área {}", total(&px));

        // Borda no meio do pixel: meia cobertura.
        let px = draw(10, 10, |c| {
            let mut p = Path::new();
            p.polyline(&[(2.5, 2.0), (6.0, 2.0), (6.0, 6.0), (2.5, 6.0)], true);
            c.fill_path(&p, &Affine::IDENTITY, Color::WHITE);
        });
        assert!((cov(&px, 10, 2, 3) - 0.5).abs() < 0.02);
    }

    #[test]
    fn fill_circle_area_and_winding_holes() {
        let px = draw(40, 40, |c| {
            let mut p = Path::new();
            p.circle(20.0, 20.0, 12.0);
            c.fill_path(&p, &Affine::IDENTITY, Color::WHITE);
        });
        let want = std::f32::consts::PI * 144.0;
        assert!((total(&px) - want).abs() / want < 0.01, "{}", total(&px));

        // Furo: subcaminho interno no sentido oposto (nonzero).
        let px = draw(40, 40, |c| {
            let mut p = Path::new();
            p.circle(20.0, 20.0, 12.0);
            p.move_to(26.0, 20.0);
            p.arc(20.0, 20.0, 6.0, 0.0, -360.0);
            p.close();
            c.fill_path(&p, &Affine::IDENTITY, Color::WHITE);
        });
        assert_eq!(cov(&px, 40, 20, 20), 0.0, "furo");
        assert!((cov(&px, 40, 20, 11) - 1.0).abs() < 0.01, "anel");
        let ring = std::f32::consts::PI * (144.0 - 36.0);
        assert!((total(&px) - ring).abs() / ring < 0.015);
    }

    #[test]
    fn fill_outside_left_keeps_winding() {
        // Quadrado que começa fora do canvas à esquerda.
        let px = draw(10, 4, |c| {
            let mut p = Path::new();
            p.polyline(&[(-5.0, 0.0), (5.0, 0.0), (5.0, 4.0), (-5.0, 4.0)], true);
            c.fill_path(&p, &Affine::IDENTITY, Color::WHITE);
        });
        for x in 0..5 {
            assert!((cov(&px, 10, x, 1) - 1.0).abs() < 0.01, "x={x}");
        }
        assert_eq!(cov(&px, 10, 5, 1), 0.0);
    }

    #[test]
    fn stroke_round_caps_and_width() {
        let px = draw(30, 12, |c| {
            let mut p = Path::new();
            p.move_to(8.0, 6.0).line_to(22.0, 6.0);
            c.stroke_path(&p, &Affine::IDENTITY, 2.0, Color::WHITE);
        });
        // Meio do traço: linhas 5 e 6 cheias (largura 2 centrada em y = 6).
        assert!(cov(&px, 30, 15, 5) > 0.95);
        assert!(cov(&px, 30, 15, 6) > 0.95);
        assert!(cov(&px, 30, 15, 4) < 0.05);
        // Terminação redonda passa 1 px além da ponta.
        assert!(cov(&px, 30, 22, 5) > 0.3);
        assert!(cov(&px, 30, 24, 5) < 0.05);
        // Área ≈ comprimento × largura + disco.
        let want = 14.0 * 2.0 + std::f32::consts::PI;
        assert!((total(&px) - want).abs() < 1.5, "{}", total(&px));
    }

    #[test]
    fn stroke_joins_do_not_double_alpha() {
        // Cor translúcida: no vértice da polilinha o alfa é o mesmo do meio
        // do traço (desenhar segmento por segmento somaria).
        let c50 = Color::rgba(255, 255, 255, 128);
        let px = draw(30, 30, |c| {
            let mut p = Path::new();
            p.polyline(&[(5.0, 15.0), (15.0, 15.0), (15.0, 25.0)], false);
            c.stroke_path(&p, &Affine::IDENTITY, 3.0, c50);
        });
        let mid = cov(&px, 30, 10, 14);
        let joint = cov(&px, 30, 14, 14);
        assert!((mid - 0.5).abs() < 0.02, "{mid}");
        assert!((joint - mid).abs() < 0.02, "{joint} vs {mid}");
    }

    #[test]
    fn stroke_closed_path_and_dot() {
        let px = draw(20, 20, |c| {
            let mut p = Path::new();
            p.polyline(&[(4.0, 4.0), (16.0, 4.0), (16.0, 16.0), (4.0, 16.0)], true);
            c.stroke_path(&p, &Affine::IDENTITY, 1.0, Color::WHITE);
        });
        // O lado do fechamento (x = 4) também é desenhado.
        assert!(cov(&px, 20, 3, 10) + cov(&px, 20, 4, 10) > 0.9);
        assert_eq!(cov(&px, 20, 10, 10), 0.0, "contorno não preenche");

        let px = draw(10, 10, |c| {
            let mut p = Path::new();
            p.move_to(5.0, 5.0);
            c.stroke_path(&p, &Affine::IDENTITY, 4.0, Color::WHITE);
        });
        assert!(cov(&px, 10, 4, 4) > 0.95, "ponto vira disco");
        let want = std::f32::consts::PI * 4.0;
        assert!((total(&px) - want).abs() < 1.0);
    }

    #[test]
    fn transform_scales_geometry_not_tolerance() {
        // Mesmo círculo pequeno escalado 4×: área cresce 16×.
        let px = draw(64, 64, |c| {
            let mut p = Path::new();
            p.circle(8.0, 8.0, 6.0);
            c.fill_path(&p, &Affine::scale(4.0, 4.0), Color::WHITE);
        });
        let want = std::f32::consts::PI * 24.0 * 24.0;
        assert!((total(&px) - want).abs() / want < 0.01);
    }

    #[test]
    fn arc_and_round_rect_geometry() {
        let mut p = Path::new();
        p.arc(0.0, 0.0, 10.0, 0.0, 90.0);
        let polys = p.flatten(&Affine::IDENTITY);
        let last = *polys[0].pts.last().unwrap();
        assert!(
            last.0.abs() < 1e-3 && (last.1 - 10.0).abs() < 1e-3,
            "{last:?}"
        );
        for &(x, y) in &polys[0].pts {
            assert!(((x * x + y * y).sqrt() - 10.0).abs() < 0.02);
        }
        let mut r = Path::new();
        r.round_rect(Rect::new(0.0, 0.0, 20.0, 10.0), 3.0);
        let b = r.bounds().unwrap();
        assert!((b.w - 20.0).abs() < 1e-3 && (b.h - 10.0).abs() < 1e-3);
    }

    #[test]
    fn clip_is_respected() {
        let px = draw(10, 10, |c| {
            c.set_clip(Rect::new(0.0, 0.0, 5.0, 10.0));
            let mut p = Path::new();
            p.polyline(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)], true);
            c.fill_path(&p, &Affine::IDENTITY, Color::WHITE);
            c.stroke_path(&p, &Affine::IDENTITY, 2.0, Color::WHITE);
        });
        assert!(cov(&px, 10, 4, 5) > 0.99);
        assert_eq!(cov(&px, 10, 5, 5), 0.0);
        assert_eq!(cov(&px, 10, 9, 0), 0.0);
    }
}
