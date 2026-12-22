//! Caminhos: lista de comandos exatos (retas e curvas de Bézier) e o
//! achatamento em polilinhas na hora de preencher ou contornar.
//!
//! Arcos e elipses viram cúbicas (no máximo 90° cada), que sobrevivem
//! exatas a qualquer transformação afim. O contexto constrói o caminho
//! atual já transformado (cada chamada usa a matriz do momento, como manda
//! a especificação); por isso os construtores internos recebem a matriz.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use rush_gfx::Affine;

/// Ponto 2D.
pub(crate) type Pt = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Cmd {
    Move(Pt),
    Line(Pt),
    Quad(Pt, Pt),
    Cubic(Pt, Pt, Pt),
    Close,
}

/// Caminho (Path2D e o caminho atual do contexto). Pontos já em coordenadas
/// do espaço do usuário; o contexto aplica a transformação no momento de
/// cada chamada de construção, como manda a especificação (o caminho atual
/// guarda pontos transformados). Path2D guarda pontos sem transformação.
#[derive(Clone, Debug, Default)]
pub struct Path {
    cmds: Vec<Cmd>,
    /// Primeiro ponto do subcaminho atual.
    start: Pt,
    /// Último ponto (`None` = sem subcaminhos).
    cur: Option<Pt>,
}

/// Subcaminho achatado: polilinha e se é fechado. `smooth[i]` marca pontos
/// internos de curvas (a junta ali é sempre redonda); `tin`/`tout` guardam
/// a tangente exata chegando/saindo dos pontos que são pontas de curvas
/// (pontas e juntas usam a curva de verdade, não a corda achatada).
#[derive(Clone, Debug, Default)]
pub(crate) struct Sub {
    pub pts: Vec<Pt>,
    pub smooth: Vec<bool>,
    pub tin: Vec<Option<Pt>>,
    pub tout: Vec<Option<Pt>>,
    pub closed: bool,
}

impl Sub {
    pub fn push(&mut self, p: Pt, smooth: bool, tin: Option<Pt>) {
        self.pts.push(p);
        self.smooth.push(smooth);
        self.tin.push(tin);
        self.tout.push(None);
    }

    fn set_out(&mut self, t: Option<Pt>) {
        if let Some(o) = self.tout.last_mut() {
            *o = t;
        }
    }
}

fn finite(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite())
}

fn map(m: &Affine, p: Pt) -> Pt {
    m.apply(p.0, p.1)
}

impl Path {
    pub fn new() -> Path {
        Path::default()
    }

    pub fn move_to(&mut self, x: f32, y: f32) {
        self.move_m(&Affine::IDENTITY, x, y);
    }

    pub fn line_to(&mut self, x: f32, y: f32) {
        self.line_m(&Affine::IDENTITY, x, y);
    }

    pub fn quadratic_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.quad_m(&Affine::IDENTITY, cx, cy, x, y);
    }

    pub fn bezier_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        self.cubic_m(&Affine::IDENTITY, [c1x, c1y, c2x, c2y, x, y]);
    }

    /// Err se o raio é negativo (o JS lança IndexSizeError).
    pub fn arc(&mut self, x: f32, y: f32, r: f32, a0: f32, a1: f32, ccw: bool) -> Result<(), ()> {
        self.ellipse_m(&Affine::IDENTITY, [x, y, r, r, 0.0, a0, a1], ccw)
    }

    pub fn arc_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) -> Result<(), ()> {
        self.arc_to_m(
            &Affine::IDENTITY,
            Some(Affine::IDENTITY),
            [x1, y1, x2, y2, r],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ellipse(
        &mut self,
        x: f32,
        y: f32,
        rx: f32,
        ry: f32,
        rot: f32,
        a0: f32,
        a1: f32,
        ccw: bool,
    ) -> Result<(), ()> {
        self.ellipse_m(&Affine::IDENTITY, [x, y, rx, ry, rot, a0, a1], ccw)
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.rect_m(&Affine::IDENTITY, x, y, w, h);
    }

    /// Raios por canto (sup-esq, sup-dir, inf-dir, inf-esq), cada um
    /// (rx, ry); Err se negativo.
    pub fn round_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: [(f32, f32); 4],
    ) -> Result<(), ()> {
        self.round_rect_m(&Affine::IDENTITY, [x, y, w, h], radii)
    }

    pub fn close(&mut self) {
        if self.cur.is_none() {
            return;
        }
        self.cmds.push(Cmd::Close);
        // Novo subcaminho começando no primeiro ponto do anterior.
        self.cmds.push(Cmd::Move(self.start));
        self.cur = Some(self.start);
    }

    /// `addPath`: acrescenta os subcaminhos de `other`, transformados por `m`.
    pub fn add_path(&mut self, other: &Path, m: Option<Affine>) {
        let m = m.unwrap_or(Affine::IDENTITY);
        if !finite(&[m.a, m.b, m.c, m.d, m.e, m.f]) {
            return;
        }
        let t = other.transformed(&m);
        if t.cmds.is_empty() {
            return;
        }
        if let (Some(Cmd::Move(_)), Some(Cmd::Move(_))) = (self.cmds.last(), t.cmds.first()) {
            self.cmds.pop();
        }
        self.cmds.extend_from_slice(&t.cmds);
        self.start = t.start;
        self.cur = t.cur;
    }

    /// Sem comandos?
    pub(crate) fn first_point(&self) -> Option<Pt> {
        match self.cmds.first() {
            Some(Cmd::Move(p)) => Some(*p),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    /// Cópia com cada ponto transformado.
    pub fn transformed(&self, m: &Affine) -> Path {
        let cmds = self
            .cmds
            .iter()
            .map(|c| match *c {
                Cmd::Move(p) => Cmd::Move(map(m, p)),
                Cmd::Line(p) => Cmd::Line(map(m, p)),
                Cmd::Quad(c, p) => Cmd::Quad(map(m, c), map(m, p)),
                Cmd::Cubic(c1, c2, p) => Cmd::Cubic(map(m, c1), map(m, c2), map(m, p)),
                Cmd::Close => Cmd::Close,
            })
            .collect();
        Path {
            cmds,
            start: map(m, self.start),
            cur: self.cur.map(|p| map(m, p)),
        }
    }

    /// Esvazia o caminho (`beginPath`).
    pub(crate) fn clear(&mut self) {
        self.cmds.clear();
        self.cur = None;
    }

    // ------------------------------------------------- construção primitiva

    fn push_move(&mut self, p: Pt) {
        // Um `moveTo` seguido de outro: o primeiro não desenha nada.
        if let Some(Cmd::Move(_)) = self.cmds.last() {
            self.cmds.pop();
        }
        self.cmds.push(Cmd::Move(p));
        self.start = p;
        self.cur = Some(p);
    }

    fn push_line(&mut self, p: Pt) {
        if self.cur.is_none() {
            self.push_move(p);
            return;
        }
        self.cmds.push(Cmd::Line(p));
        self.cur = Some(p);
    }

    fn push_cubic(&mut self, c1: Pt, c2: Pt, p: Pt) {
        self.cmds.push(Cmd::Cubic(c1, c2, p));
        self.cur = Some(p);
    }

    // --------------------------------------- construção com transformação

    pub(crate) fn move_m(&mut self, m: &Affine, x: f32, y: f32) {
        if finite(&[x, y]) {
            self.push_move(m.apply(x, y));
        }
    }

    pub(crate) fn line_m(&mut self, m: &Affine, x: f32, y: f32) {
        if finite(&[x, y]) {
            self.push_line(m.apply(x, y));
        }
    }

    pub(crate) fn quad_m(&mut self, m: &Affine, cx: f32, cy: f32, x: f32, y: f32) {
        if !finite(&[cx, cy, x, y]) {
            return;
        }
        let c = m.apply(cx, cy);
        if self.cur.is_none() {
            self.push_move(c);
        }
        let p = m.apply(x, y);
        self.cmds.push(Cmd::Quad(c, p));
        self.cur = Some(p);
    }

    pub(crate) fn cubic_m(&mut self, m: &Affine, v: [f32; 6]) {
        if !finite(&v) {
            return;
        }
        let c1 = m.apply(v[0], v[1]);
        if self.cur.is_none() {
            self.push_move(c1);
        }
        self.push_cubic(c1, m.apply(v[2], v[3]), m.apply(v[4], v[5]));
    }

    /// `ellipse`/`arc`: `v` = [x, y, rx, ry, rotação, a0, a1].
    pub(crate) fn ellipse_m(&mut self, m: &Affine, v: [f32; 7], ccw: bool) -> Result<(), ()> {
        if !finite(&v) {
            return Ok(());
        }
        let [x, y, rx, ry, rot, a0, a1] = v;
        if rx < 0.0 || ry < 0.0 {
            return Err(());
        }
        let (s, e) = canonical_angles(a0 as f64, a1 as f64, ccw);
        let el = Ellipse::new(x, y, rx, ry, rot);
        let start = map(m, el.point(s));
        // Reta do ponto atual até o começo do arco (ou novo subcaminho).
        self.push_line(start);
        self.emit_arc(m, &el, s, e - s);
        Ok(())
    }

    /// Cúbicas de um arco de `sweep` radianos a partir do ângulo `s` (o ponto
    /// atual já é o começo do arco).
    fn emit_arc(&mut self, m: &Affine, el: &Ellipse, s: f64, sweep: f64) {
        if sweep == 0.0 || !sweep.is_finite() {
            return;
        }
        let n = ((sweep.abs() / FRAC_PI_2) - 1e-9).ceil().max(1.0) as usize;
        let step = sweep / n as f64;
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        for i in 0..n {
            let t0 = s + step * i as f64;
            let t1 = if i + 1 == n { s + sweep } else { t0 + step };
            let (s0, c0) = t0.sin_cos();
            let (s1, c1) = t1.sin_cos();
            let p1 = (c0 - k * s0, s0 + k * c0);
            let p2 = (c1 + k * s1, s1 - k * c1);
            self.push_cubic(
                map(m, el.unit(p1)),
                map(m, el.unit(p2)),
                map(m, el.unit((c1, s1))),
            );
        }
    }

    /// `arcTo`: `v` = [x1, y1, x2, y2, r]. `inv` leva o ponto atual de volta
    /// ao espaço dos argumentos (`None` = matriz não inversível).
    pub(crate) fn arc_to_m(
        &mut self,
        m: &Affine,
        inv: Option<Affine>,
        v: [f32; 5],
    ) -> Result<(), ()> {
        if !finite(&v) {
            return Ok(());
        }
        let [x1, y1, x2, y2, r] = v;
        if r < 0.0 {
            return Err(());
        }
        if self.cur.is_none() {
            self.push_move(m.apply(x1, y1));
        }
        let cur = self.cur.unwrap_or_default();
        let Some(inv) = inv else {
            self.push_line(m.apply(x1, y1));
            return Ok(());
        };
        let p0 = inv.apply(cur.0, cur.1);
        let (p0x, p0y) = (p0.0 as f64, p0.1 as f64);
        let (p1x, p1y, p2x, p2y, r) = (x1 as f64, y1 as f64, x2 as f64, y2 as f64, r as f64);
        let (v1x, v1y) = (p0x - p1x, p0y - p1y);
        let (v2x, v2y) = (p2x - p1x, p2y - p1y);
        let (l1, l2) = (v1x.hypot(v1y), v2x.hypot(v2y));
        let cross = v1x * v2y - v1y * v2x;
        if l1 < 1e-9 || l2 < 1e-9 || r == 0.0 || cross.abs() <= 1e-9 * l1 * l2 {
            // Pontos repetidos, raio zero ou colineares: só a reta até p1.
            self.push_line(m.apply(x1, y1));
            return Ok(());
        }
        let (u1x, u1y) = (v1x / l1, v1y / l1);
        let (u2x, u2y) = (v2x / l2, v2y / l2);
        let theta = (u1x * u2x + u1y * u2y).clamp(-1.0, 1.0).acos();
        let d = r / (theta / 2.0).tan();
        let t1 = (p1x + u1x * d, p1y + u1y * d);
        let t2 = (p1x + u2x * d, p1y + u2y * d);
        let (bx, by) = (u1x + u2x, u1y + u2y);
        let bl = bx.hypot(by);
        let h = r / (theta / 2.0).sin();
        let c = (p1x + bx / bl * h, p1y + by / bl * h);
        let (ax, ay) = (t1.0 - c.0, t1.1 - c.1);
        let (ex, ey) = (t2.0 - c.0, t2.1 - c.1);
        let a0 = ay.atan2(ax);
        let sweep = (ax * ey - ay * ex).atan2(ax * ex + ay * ey);
        self.push_line(m.apply(t1.0 as f32, t1.1 as f32));
        let el = Ellipse::new(c.0 as f32, c.1 as f32, r as f32, r as f32, 0.0);
        self.emit_arc(m, &el, a0, sweep);
        Ok(())
    }

    pub(crate) fn rect_m(&mut self, m: &Affine, x: f32, y: f32, w: f32, h: f32) {
        if !finite(&[x, y, w, h]) {
            return;
        }
        self.push_move(m.apply(x, y));
        self.push_line(m.apply(x + w, y));
        self.push_line(m.apply(x + w, y + h));
        self.push_line(m.apply(x, y + h));
        self.close();
        self.push_move(m.apply(x, y));
    }

    /// `roundRect`, pelo algoritmo da especificação: larguras/alturas
    /// negativas espelham (trocando os cantos) e raios grandes demais
    /// encolhem todos na mesma proporção.
    pub(crate) fn round_rect_m(
        &mut self,
        m: &Affine,
        r: [f32; 4],
        radii: [(f32, f32); 4],
    ) -> Result<(), ()> {
        if !finite(&r) || radii.iter().any(|&(a, b)| !finite(&[a, b])) {
            return Ok(());
        }
        if radii.iter().any(|&(a, b)| a < 0.0 || b < 0.0) {
            return Err(());
        }
        let [mut x, mut y, mut w, mut h] = r;
        let [mut ul, mut ur, mut lr, mut ll] = radii;
        if w < 0.0 {
            x += w;
            w = -w;
            std::mem::swap(&mut ul, &mut ur);
            std::mem::swap(&mut ll, &mut lr);
        }
        if h < 0.0 {
            y += h;
            h = -h;
            std::mem::swap(&mut ul, &mut ll);
            std::mem::swap(&mut ur, &mut lr);
        }
        let ratio = |len: f32, sum: f32| if sum > 0.0 { len / sum } else { f32::INFINITY };
        let scale = ratio(w, ul.0 + ur.0)
            .min(ratio(h, ur.1 + lr.1))
            .min(ratio(w, lr.0 + ll.0))
            .min(ratio(h, ul.1 + ll.1));
        if scale < 1.0 {
            for c in [&mut ul, &mut ur, &mut lr, &mut ll] {
                c.0 *= scale;
                c.1 *= scale;
            }
        }
        let corner = |p: &mut Path, cx: f32, cy: f32, rad: (f32, f32), a: f64| {
            if rad.0 > 0.0 && rad.1 > 0.0 {
                let el = Ellipse::new(cx, cy, rad.0, rad.1, 0.0);
                p.emit_arc(m, &el, a, FRAC_PI_2);
            }
        };
        self.push_move(m.apply(x + ul.0, y));
        self.push_line(m.apply(x + w - ur.0, y));
        corner(self, x + w - ur.0, y + ur.1, ur, -FRAC_PI_2);
        self.push_line(m.apply(x + w, y + h - lr.1));
        corner(self, x + w - lr.0, y + h - lr.1, lr, 0.0);
        self.push_line(m.apply(x + ll.0, y + h));
        corner(self, x + ll.0, y + h - ll.1, ll, FRAC_PI_2);
        self.push_line(m.apply(x, y + ul.1));
        corner(self, x + ul.0, y + ul.1, ul, PI);
        self.close();
        self.push_move(m.apply(x, y));
        Ok(())
    }

    // ---------------------------------------------------------- achatamento

    /// Polilinhas com erro máximo `tol` (nas unidades dos pontos).
    pub(crate) fn flatten(&self, tol: f32) -> Vec<Sub> {
        let tol = if tol.is_finite() && tol > 0.0 {
            tol
        } else {
            0.25
        };
        let mut out = Vec::new();
        let mut cur = Sub::default();
        let mut last: Pt = (0.0, 0.0);
        let mut start: Pt = (0.0, 0.0);
        let flush = |cur: &mut Sub, out: &mut Vec<Sub>| {
            let s = std::mem::take(cur);
            if s.pts.len() >= 2 {
                out.push(s);
            }
        };
        for c in &self.cmds {
            if matches!(c, Cmd::Line(_) | Cmd::Quad(..) | Cmd::Cubic(..)) && cur.pts.is_empty() {
                // Segmento logo depois de um `closePath`: começa no início.
                cur.push(last, false, None);
            }
            match *c {
                Cmd::Move(p) => {
                    flush(&mut cur, &mut out);
                    cur.push(p, false, None);
                    start = p;
                    last = p;
                }
                Cmd::Close => {
                    cur.closed = true;
                    flush(&mut cur, &mut out);
                    cur.push(start, false, None);
                    last = start;
                }
                Cmd::Line(p) => {
                    cur.push(p, false, None);
                    last = p;
                }
                Cmd::Quad(c1, p) => {
                    let p0 = last;
                    cur.set_out(tan_from(p0, &[c1, p]));
                    let dd = len(sub(add(p0, p), scale(c1, 2.0)));
                    let n = segments(0.25 * dd, tol);
                    for i in 1..n {
                        let t = i as f32 / n as f32;
                        let u = 1.0 - t;
                        let q = (
                            u * u * p0.0 + 2.0 * u * t * c1.0 + t * t * p.0,
                            u * u * p0.1 + 2.0 * u * t * c1.1 + t * t * p.1,
                        );
                        cur.push(q, true, None);
                    }
                    cur.push(p, false, tan_to(p, &[c1, p0]));
                    last = p;
                }
                Cmd::Cubic(c1, c2, p) => {
                    let p0 = last;
                    cur.set_out(tan_from(p0, &[c1, c2, p]));
                    let d1 = len(add(sub(p0, scale(c1, 2.0)), c2));
                    let d2 = len(add(sub(c1, scale(c2, 2.0)), p));
                    let n = segments(0.75 * d1.max(d2), tol);
                    for i in 1..n {
                        let t = i as f32 / n as f32;
                        let u = 1.0 - t;
                        let (a, b, cc, d) =
                            (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
                        let q = (
                            a * p0.0 + b * c1.0 + cc * c2.0 + d * p.0,
                            a * p0.1 + b * c1.1 + cc * c2.1 + d * p.1,
                        );
                        cur.push(q, true, None);
                    }
                    cur.push(p, false, tan_to(p, &[c2, c1, p0]));
                    last = p;
                }
            }
        }
        flush(&mut cur, &mut out);
        out
    }
}

/// Tangente no começo de uma curva: do ponto inicial até o primeiro
/// controle distinto.
fn tan_from(p0: Pt, cs: &[Pt]) -> Option<Pt> {
    cs.iter().map(|&c| sub(c, p0)).find(|d| len(*d) > 1e-12)
}

/// Tangente no fim de uma curva: do último controle distinto até o ponto.
fn tan_to(p: Pt, cs: &[Pt]) -> Option<Pt> {
    cs.iter().map(|&c| sub(p, c)).find(|d| len(*d) > 1e-12)
}

/// Número de segmentos pela fórmula de Wang (`m` = n(n-1)/8 · |Δ²|).
fn segments(m: f32, tol: f32) -> usize {
    let n = (m / tol).sqrt().ceil();
    if n.is_finite() {
        (n as usize).clamp(1, 2000)
    } else {
        1
    }
}

fn add(a: Pt, b: Pt) -> Pt {
    (a.0 + b.0, a.1 + b.1)
}

fn sub(a: Pt, b: Pt) -> Pt {
    (a.0 - b.0, a.1 - b.1)
}

fn scale(a: Pt, k: f32) -> Pt {
    (a.0 * k, a.1 * k)
}

fn len(a: Pt) -> f32 {
    a.0.hypot(a.1)
}

/// Elipse (centro, raios e rotação), para pontos de arcos.
struct Ellipse {
    cx: f64,
    cy: f64,
    rx: f64,
    ry: f64,
    cos: f64,
    sin: f64,
}

impl Ellipse {
    fn new(cx: f32, cy: f32, rx: f32, ry: f32, rot: f32) -> Ellipse {
        let (sin, cos) = (rot as f64).sin_cos();
        Ellipse {
            cx: cx as f64,
            cy: cy as f64,
            rx: rx as f64,
            ry: ry as f64,
            cos,
            sin,
        }
    }

    /// Ponto do círculo unitário levado para a elipse.
    fn unit(&self, (u, v): (f64, f64)) -> Pt {
        let (x, y) = (u * self.rx, v * self.ry);
        (
            (self.cx + x * self.cos - y * self.sin) as f32,
            (self.cy + x * self.sin + y * self.cos) as f32,
        )
    }

    fn point(&self, a: f64) -> Pt {
        let (s, c) = a.sin_cos();
        self.unit((c, s))
    }
}

/// Ângulos de início e fim como o Chrome os normaliza: o início vai para
/// [0, 2π) e o fim é ajustado para o arco seguir o sentido pedido; varreduras
/// de 2π ou mais viram a volta inteira.
fn canonical_angles(a0: f64, a1: f64, ccw: bool) -> (f64, f64) {
    let mut s = a0 % TAU;
    if s < 0.0 {
        s += TAU;
    }
    let e = a1 + (s - a0);
    let e = if !ccw && e - s >= TAU {
        s + TAU
    } else if ccw && s - e >= TAU {
        s - TAU
    } else if !ccw && s > e {
        s + (TAU - (s - e) % TAU)
    } else if ccw && s < e {
        s - (TAU - (e - s) % TAU)
    } else {
        e
    };
    (s, e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_and_close_semantics() {
        let mut p = Path::new();
        p.rect(0.0, 0.0, 10.0, 5.0);
        let subs = p.flatten(0.1);
        assert_eq!(subs.len(), 1);
        assert!(subs[0].closed);
        assert_eq!(subs[0].pts.len(), 4);
        // lineTo sem subcaminho vira moveTo.
        let mut q = Path::new();
        q.line_to(3.0, 4.0);
        assert_eq!(q.cmds, vec![Cmd::Move((3.0, 4.0))]);
        q.line_to(f32::NAN, 1.0);
        assert_eq!(q.cmds.len(), 1);
    }

    #[test]
    fn arc_angles_follow_chrome() {
        let (s, e) = canonical_angles(0.0, 7.0, false);
        assert!((e - s - TAU).abs() < 1e-9);
        let (s, e) = canonical_angles(1.0, 0.0, false);
        assert!((e - s - (TAU - 1.0)).abs() < 1e-9);
        let (s, e) = canonical_angles(0.0, 1.0, true);
        assert!((s - e - (TAU - 1.0)).abs() < 1e-9);
        let (s, e) = canonical_angles(-PI, 0.0, false);
        assert!((s - PI).abs() < 1e-9 && (e - TAU).abs() < 1e-9);
    }

    #[test]
    fn full_circle_is_round() {
        let mut p = Path::new();
        p.arc(0.0, 0.0, 10.0, 0.0, 7.0, false).unwrap();
        for s in p.flatten(0.01) {
            for (x, y) in s.pts {
                assert!((x.hypot(y) - 10.0).abs() < 0.02, "{x} {y}");
            }
        }
        assert!(p.arc(0.0, 0.0, -1.0, 0.0, 1.0, false).is_err());
    }
}
