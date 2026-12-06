//! Contornos: polilinhas viram polígonos de contorno preenchidos com nonzero.
//!
//! Cada subcaminho aberto vira um único polígono (lado A para a frente,
//! ponta final, lado B para trás, ponta inicial); um fechado vira dois
//! anéis (lado A e lado B invertido). Todos têm a mesma orientação, então a
//! união por nonzero não abre buracos nem soma alfa duas vezes. Juntas
//! externas seguem `lineJoin` (miter com limite → bevel); juntas internas
//! passam pelo próprio vértice (como o Skia), o que cobre o recorte interno
//! sem buracos. Pontos internos de curvas achatadas usam junta redonda, e
//! nas pontas de curvas valem as tangentes exatas (um círculo de `arc` sem
//! `closePath` fecha sem fresta).
//!
//! Tudo acontece no espaço do usuário: o contexto transforma os polígonos
//! depois, então sob escala não uniforme a caneta vira uma elipse.

use crate::path::{Pt, Sub};
use crate::{LineCap, LineJoin};

/// Estilo de linha já validado.
#[derive(Clone, Debug)]
pub(crate) struct StrokeStyle<'a> {
    /// Meia largura.
    pub hw: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter: f32,
    /// Padrão de tracejado (par; vazio = contínuo).
    pub dash: &'a [f32],
    pub dash_offset: f32,
    /// Tolerância de achatamento dos arcos de juntas/pontas.
    pub tol: f32,
}

/// Teto de pedaços de tracejado por chamada (padrões minúsculos em
/// caminhos enormes).
const MAX_DASHES: usize = 200_000;

/// Polígonos de contorno de todos os subcaminhos.
pub(crate) fn stroke(subs: &[Sub], st: &StrokeStyle) -> Vec<Vec<Pt>> {
    let mut out = Vec::new();
    if st.hw.is_nan() || st.hw <= 0.0 {
        return out;
    }
    let s = Stroker { st };
    let total: f32 = st.dash.iter().sum();
    let dashed = !st.dash.is_empty() && total > 0.0 && total.is_finite();
    let mut budget = MAX_DASHES;
    for sub in subs {
        let line = dedupe(sub);
        if line.pts.len() == 1 {
            // Subcaminho de comprimento zero: só as pontas (um ponto).
            s.dot(line.pts[0], (1.0, 0.0), &mut out);
            continue;
        }
        if dashed {
            for piece in dash(&line, st, total, &mut budget) {
                if piece.line.pts.len() == 1 {
                    s.dot(piece.line.pts[0], piece.dir, &mut out);
                } else {
                    s.open(&piece.line, &mut out);
                }
            }
        } else if line.closed {
            s.closed(&line, &mut out);
        } else {
            s.open(&line, &mut out);
        }
    }
    out
}

/// Tira pontos repetidos seguidos (e o último de um fechado, se igual ao
/// primeiro), juntando as tangentes exatas.
fn dedupe(sub: &Sub) -> Sub {
    let mut out = Sub {
        closed: sub.closed,
        ..Sub::default()
    };
    for (i, &p) in sub.pts.iter().enumerate() {
        let tin = sub.tin.get(i).copied().flatten();
        let tout = sub.tout.get(i).copied().flatten();
        if out.pts.last().is_some_and(|&q| same(p, q)) {
            if let Some(t) = tout {
                *out.tout.last_mut().unwrap_or(&mut None) = Some(t);
            }
            continue;
        }
        out.push(p, sub.smooth.get(i).copied().unwrap_or(false), tin);
        *out.tout.last_mut().unwrap_or(&mut None) = tout;
    }
    let n = out.pts.len();
    if out.closed && n > 1 && same(out.pts[0], out.pts[n - 1]) {
        let tin = out.tin[n - 1];
        out.pts.pop();
        out.smooth.pop();
        out.tin.pop();
        out.tout.pop();
        if tin.is_some() {
            out.tin[0] = tin;
        }
    }
    out
}

fn same(a: Pt, b: Pt) -> bool {
    (a.0 - b.0).abs() <= 1e-6 * (1.0 + a.0.abs()) && (a.1 - b.1).abs() <= 1e-6 * (1.0 + a.1.abs())
}

fn dir(a: Pt, b: Pt) -> Pt {
    unit((b.0 - a.0, b.1 - a.1)).unwrap_or((1.0, 0.0))
}

fn unit(d: Pt) -> Option<Pt> {
    let l = d.0.hypot(d.1);
    (l > 0.0 && l.is_finite()).then(|| (d.0 / l, d.1 / l))
}

/// Normal do lado A: (-dy, dx).
fn perp(d: Pt) -> Pt {
    (-d.1, d.0)
}

fn neg(d: Pt) -> Pt {
    (-d.0, -d.1)
}

fn off(p: Pt, n: Pt, k: f32) -> Pt {
    (p.0 + n.0 * k, p.1 + n.1 * k)
}

/// Direção (corda) de cada segmento da polilinha.
fn chords(l: &Sub) -> Vec<Pt> {
    let n = l.pts.len();
    let nseg = if l.closed { n } else { n - 1 };
    (0..nseg)
        .map(|k| dir(l.pts[k], l.pts[(k + 1) % n]))
        .collect()
}

/// Tangente exata (normalizada) se ela não destoar demais da corda.
fn exact(t: Option<Pt>, chord: Pt) -> Pt {
    match t.and_then(unit) {
        Some(u) if u.0 * chord.0 + u.1 * chord.1 > 0.0 => u,
        _ => chord,
    }
}

struct Stroker<'a, 'b> {
    st: &'a StrokeStyle<'b>,
}

impl Stroker<'_, '_> {
    /// Ponto isolado: pontas redondas viram disco, quadradas um quadrado na
    /// direção `d`; butt não desenha nada.
    fn dot(&self, p: Pt, d: Pt, out: &mut Vec<Vec<Pt>>) {
        if self.st.cap == LineCap::Butt {
            return;
        }
        let hw = self.st.hw;
        let mut poly = vec![off(p, perp(d), hw)];
        self.cap(&mut poly, p, d);
        poly.push(off(p, perp(d), -hw));
        self.cap(&mut poly, p, neg(d));
        out.push(poly);
    }

    /// Vértice do lado A: da corda que chega (`c0`) à que sai (`c1`),
    /// passando pelas tangentes exatas `t0`/`t1` da ponta de curva. Só a
    /// junta do meio segue `lineJoin`; as trocas corda ↔ tangente são
    /// redondas, de modo que todo o giro vira junta (com pivô no lado
    /// interno) e o contorno não abre frestas.
    #[allow(clippy::too_many_arguments)]
    fn vertex(&self, poly: &mut Vec<Pt>, p: Pt, c0: Pt, t0: Pt, t1: Pt, c1: Pt, smooth: bool) {
        self.join(poly, p, c0, t0, true);
        self.join(poly, p, t0, t1, smooth);
        self.join(poly, p, t1, c1, true);
    }

    /// Subcaminho aberto (ou pedaço de tracejado), com pelo menos dois
    /// pontos distintos.
    fn open(&self, l: &Sub, out: &mut Vec<Vec<Pt>>) {
        let (pts, smooth) = (&l.pts, &l.smooth);
        let n = pts.len();
        let c = chords(l);
        let (first, last) = (c[0], c[n - 2]);
        let e0 = exact(l.tout[0], first);
        let e1 = exact(l.tin[n - 1], last);
        let tin = |k: usize| exact(l.tin[k], c[k - 1]);
        let tout = |k: usize| exact(l.tout[k], c[k]);
        let mut poly = Vec::with_capacity(n * 4 + 16);
        // Lado A, para a frente.
        self.join(&mut poly, pts[0], e0, first, true);
        for k in 1..n - 1 {
            self.vertex(
                &mut poly,
                pts[k],
                c[k - 1],
                tin(k),
                tout(k),
                c[k],
                smooth[k],
            );
        }
        self.join(&mut poly, pts[n - 1], last, e1, true);
        self.cap(&mut poly, pts[n - 1], e1);
        // Lado B, para trás (é o lado A do caminho invertido).
        self.join(&mut poly, pts[n - 1], neg(e1), neg(last), true);
        for k in (1..n - 1).rev() {
            let (c0, c1) = (neg(c[k]), neg(c[k - 1]));
            self.vertex(
                &mut poly,
                pts[k],
                c0,
                neg(tout(k)),
                neg(tin(k)),
                c1,
                smooth[k],
            );
        }
        self.join(&mut poly, pts[0], neg(first), neg(e0), true);
        self.cap(&mut poly, pts[0], neg(e0));
        out.push(poly);
    }

    /// Subcaminho fechado: dois anéis, com junta também no primeiro ponto.
    fn closed(&self, l: &Sub, out: &mut Vec<Vec<Pt>>) {
        let (pts, smooth) = (&l.pts, &l.smooth);
        let n = pts.len();
        let c = chords(l);
        let prev = |k: usize| c[(k + n - 1) % n];
        let tin = |k: usize| exact(l.tin[k], prev(k));
        let tout = |k: usize| exact(l.tout[k], c[k]);
        let mut a = Vec::with_capacity(n * 4);
        for k in 0..n {
            self.vertex(&mut a, pts[k], prev(k), tin(k), tout(k), c[k], smooth[k]);
        }
        let mut b = Vec::with_capacity(n * 4);
        for k in (0..n).rev() {
            let (c0, c1) = (neg(c[k]), neg(prev(k)));
            self.vertex(&mut b, pts[k], c0, neg(tout(k)), neg(tin(k)), c1, smooth[k]);
        }
        out.push(a);
        out.push(b);
    }

    /// Junta no lado A entre as direções `d0` (chegando) e `d1` (saindo).
    fn join(&self, poly: &mut Vec<Pt>, p: Pt, d0: Pt, d1: Pt, smooth: bool) {
        let hw = self.st.hw;
        let (n0, n1) = (perp(d0), perp(d1));
        let a = off(p, n0, hw);
        let b = off(p, n1, hw);
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        let dot = d0.0 * d1.0 + d0.1 * d1.1;
        if cross.abs() < 1e-6 && dot > 0.0 {
            poly.push(a);
            return;
        }
        // Meia-volta exata (cross = ±0): um lado é interno, o outro externo.
        if cross > 0.0 || (cross == 0.0 && cross.is_sign_positive()) {
            // Lado interno: passa pelo vértice.
            poly.push(a);
            poly.push(p);
            poly.push(b);
            return;
        }
        poly.push(a);
        let join = if smooth {
            LineJoin::Round
        } else {
            self.st.join
        };
        match join {
            LineJoin::Bevel => {}
            LineJoin::Miter => {
                // Razão do miter = 1 / cos(φ/2), φ = ângulo entre as normais.
                let c = ((1.0 + dot) * 0.5).max(0.0).sqrt();
                if c > 1e-6 && 1.0 / c <= self.st.miter {
                    let (mx, my) = (n0.0 + n1.0, n0.1 + n1.1);
                    let ml = mx.hypot(my);
                    if ml > 0.0 {
                        poly.push(off(p, (mx / ml, my / ml), hw / c));
                    }
                }
            }
            LineJoin::Round => {
                let sweep = if cross.abs() < 1e-6 {
                    -std::f32::consts::PI
                } else {
                    cross.atan2(dot)
                };
                self.arc(poly, p, n0.1.atan2(n0.0), sweep);
            }
        }
        poly.push(b);
    }

    /// Ponta em `p` saindo na direção `d`, do lado A para o lado B (sem os
    /// dois extremos).
    fn cap(&self, poly: &mut Vec<Pt>, p: Pt, d: Pt) {
        let hw = self.st.hw;
        match self.st.cap {
            LineCap::Butt => {}
            LineCap::Square => {
                let n = perp(d);
                poly.push(off(off(p, n, hw), d, hw));
                poly.push(off(off(p, n, -hw), d, hw));
            }
            LineCap::Round => {
                let n = perp(d);
                self.arc(poly, p, n.1.atan2(n.0), -std::f32::consts::PI);
            }
        }
    }

    /// Pontos internos de um arco de raio `hw` em volta de `c`.
    fn arc(&self, poly: &mut Vec<Pt>, c: Pt, a0: f32, sweep: f32) {
        let hw = self.st.hw;
        let tol = self.st.tol.clamp(1e-4 * hw, hw);
        let step = (2.0 * (1.0 - tol / hw).clamp(-1.0, 1.0).acos()).max(0.02);
        let n = ((sweep.abs() / step).ceil() as usize).clamp(1, 512);
        for i in 1..n {
            let a = a0 + sweep * i as f32 / n as f32;
            poly.push((c.0 + hw * a.cos(), c.1 + hw * a.sin()));
        }
    }
}

/// Pedaço "ligado" do tracejado.
struct Piece {
    line: Sub,
    /// Direção onde o pedaço termina (para pedaços de comprimento zero).
    dir: Pt,
}

impl Piece {
    fn new(p: Pt, d: Pt, tout: Option<Pt>) -> Piece {
        let mut line = Sub::default();
        line.push(p, false, None);
        line.tout[0] = tout;
        Piece { line, dir: d }
    }

    fn push(&mut self, p: Pt, smooth: bool, tin: Option<Pt>, tout: Option<Pt>) {
        if self.line.pts.last().is_some_and(|&q| same(p, q)) {
            return;
        }
        self.line.push(p, smooth, tin);
        *self.line.tout.last_mut().unwrap_or(&mut None) = tout;
    }
}

/// Corta a polilinha pelo padrão de tracejado (que recomeça em cada
/// subcaminho, deslocado por `lineDashOffset`).
fn dash(l: &Sub, st: &StrokeStyle, total: f32, budget: &mut usize) -> Vec<Piece> {
    let (pts, closed) = (&l.pts, l.closed);
    let pat = st.dash;
    let mut idx = 0usize;
    let mut phase = st.dash_offset.rem_euclid(total);
    if !phase.is_finite() {
        phase = 0.0;
    }
    while phase >= pat[idx] && phase > 0.0 {
        phase -= pat[idx];
        idx = (idx + 1) % pat.len();
    }
    let mut rem = pat[idx] - phase;
    let n = pts.len();
    let nseg = if closed { n } else { n - 1 };
    let mut pieces = Vec::new();
    let mut cur = (idx % 2 == 0).then(|| Piece::new(pts[0], dir(pts[0], pts[1 % n]), l.tout[0]));
    for i in 0..nseg {
        let j = (i + 1) % n;
        let (a, b) = (pts[i], pts[j]);
        let len = (b.0 - a.0).hypot(b.1 - a.1);
        let d = dir(a, b);
        let mut pos = 0.0f32;
        loop {
            let left = len - pos;
            if rem > left {
                rem -= left;
                if let Some(c) = cur.as_mut() {
                    // O vértice continua dentro do traço: guarda as tangentes
                    // (a de saída só vale se o caminho segue depois dele).
                    let inner = closed || j < n - 1;
                    let tout = if inner { l.tout[j] } else { None };
                    c.push(b, l.smooth[j] && inner, l.tin[j], tout);
                    c.dir = d;
                }
                break;
            }
            pos += rem;
            let t = if len > 0.0 { pos / len } else { 1.0 };
            let q = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
            if let Some(mut c) = cur.take() {
                let tin = if t >= 1.0 { l.tin[j] } else { None };
                c.push(q, false, tin, None);
                c.dir = d;
                pieces.push(c);
                if *budget == 0 {
                    return pieces;
                }
                *budget -= 1;
            }
            idx = (idx + 1) % pat.len();
            rem = pat[idx];
            // Um traço que começaria exatamente no fim não existe.
            let at_end = i + 1 == nseg && pos >= len;
            if idx % 2 == 0 && !at_end {
                let tout = if t >= 1.0 { l.tout[j] } else { None };
                cur = Some(Piece::new(q, d, tout));
            }
        }
    }
    if let Some(c) = cur {
        pieces.push(c);
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::{fill_polys, IRect};
    use crate::FillRule;

    fn style(hw: f32, cap: LineCap, join: LineJoin) -> StrokeStyle<'static> {
        StrokeStyle {
            hw,
            cap,
            join,
            miter: 10.0,
            dash: &[],
            dash_offset: 0.0,
            tol: 0.1,
        }
    }

    fn line(pts: &[Pt], closed: bool) -> Sub {
        let mut s = Sub {
            closed,
            ..Sub::default()
        };
        for &p in pts {
            s.push(p, false, None);
        }
        s
    }

    #[test]
    fn closed_square_ring_has_hole() {
        let sub = line(&[(2.0, 2.0), (10.0, 2.0), (10.0, 10.0), (2.0, 10.0)], true);
        let polys = stroke(&[sub], &style(1.0, LineCap::Butt, LineJoin::Miter));
        let m = fill_polys(&polys, FillRule::NonZero, IRect::new(0, 0, 12, 12)).unwrap();
        assert_eq!(m.at(5, 5), 0.0);
        assert_eq!(m.at(1, 1), 1.0, "canto em miter");
        assert_eq!(m.at(5, 2), 1.0);
        assert_eq!(m.at(5, 1), 1.0);
        assert_eq!(m.at(5, 3), 0.0);
    }

    #[test]
    fn dash_pieces() {
        let sub = line(&[(0.0, 0.0), (10.0, 0.0)], false);
        let st = StrokeStyle {
            dash: &[2.0, 3.0],
            ..style(1.0, LineCap::Butt, LineJoin::Miter)
        };
        let mut budget = 100;
        let p = dash(&dedupe(&sub), &st, 5.0, &mut budget);
        let spans: Vec<(f32, f32)> = p
            .iter()
            .map(|p| (p.line.pts[0].0, p.line.pts[p.line.pts.len() - 1].0))
            .collect();
        assert_eq!(spans, vec![(0.0, 2.0), (5.0, 7.0)]);
    }
}
