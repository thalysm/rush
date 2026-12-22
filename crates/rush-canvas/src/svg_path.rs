//! O atributo `d` do SVG (SVG 2 § 9.3), usado por `Path2D(texto)` e pelas
//! medidas dos elementos de forma (comprimento, ponto e caixa).

use rush_gfx::Affine;

use crate::path::{Path, Pt};
use crate::raster::contains;
use crate::FillRule;

struct Scan<'a> {
    s: &'a [u8],
    i: usize,
}

impl Scan<'_> {
    fn skip(&mut self) {
        while self
            .s
            .get(self.i)
            .is_some_and(|c| c.is_ascii_whitespace() || *c == b',')
        {
            self.i += 1;
        }
    }

    fn digits(&mut self) -> bool {
        let from = self.i;
        while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
            self.i += 1;
        }
        self.i > from
    }

    /// Número no estilo SVG: `-1.5e-3`, `.5.5` = `.5 .5`.
    fn number(&mut self) -> Option<f32> {
        self.skip();
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        let mut any = self.digits();
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            any |= self.digits();
        }
        if !any {
            self.i = start;
            return None;
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            let save = self.i;
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
                self.i += 1;
            }
            if !self.digits() {
                self.i = save;
            }
        }
        std::str::from_utf8(&self.s[start..self.i])
            .ok()?
            .parse()
            .ok()
    }

    /// Flag de arco: um único `0` ou `1`, mesmo sem separador.
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let v = match self.s.get(self.i)? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.i += 1;
        Some(v)
    }

    fn pair(&mut self, o: Pt) -> Option<Pt> {
        Some((o.0 + self.number()?, o.1 + self.number()?))
    }
}

impl Path {
    /// Lê um `d` até o primeiro erro, como manda a especificação.
    pub fn from_svg(d: &str) -> Path {
        let mut p = Path::new();
        p.read_svg(d);
        p
    }

    fn read_svg(&mut self, d: &str) -> Option<()> {
        let mut sc = Scan {
            s: d.as_bytes(),
            i: 0,
        };
        let (mut at, mut start): (Pt, Pt) = ((0.0, 0.0), (0.0, 0.0));
        // Últimos pontos de controle, para `S` e `T`.
        let (mut cubic, mut quad): (Option<Pt>, Option<Pt>) = (None, None);
        let mut cmd = 0u8;
        loop {
            sc.skip();
            let c = *sc.s.get(sc.i)?;
            if c.is_ascii_alphabetic() {
                if cmd == 0 && !c.eq_ignore_ascii_case(&b'M') {
                    return None;
                }
                cmd = c;
                sc.i += 1;
            } else if cmd == 0 || cmd.eq_ignore_ascii_case(&b'Z') {
                return None;
            }
            let o = if cmd.is_ascii_lowercase() {
                at
            } else {
                (0.0, 0.0)
            };
            let mirror = |c: Option<Pt>| c.map_or(at, |c| (2.0 * at.0 - c.0, 2.0 * at.1 - c.1));
            let (mut nc, mut nq) = (None, None);
            match cmd.to_ascii_uppercase() {
                b'M' => {
                    at = sc.pair(o)?;
                    start = at;
                    self.move_to(at.0, at.1);
                    // Os pares seguintes de um `M` são `L`.
                    cmd = if cmd == b'm' { b'l' } else { b'L' };
                }
                b'L' => {
                    at = sc.pair(o)?;
                    self.line_to(at.0, at.1);
                }
                b'H' => {
                    at.0 = o.0 + sc.number()?;
                    self.line_to(at.0, at.1);
                }
                b'V' => {
                    at.1 = o.1 + sc.number()?;
                    self.line_to(at.0, at.1);
                }
                k @ (b'C' | b'S') => {
                    let c1 = if k == b'C' {
                        sc.pair(o)?
                    } else {
                        mirror(cubic)
                    };
                    let c2 = sc.pair(o)?;
                    at = sc.pair(o)?;
                    self.bezier_to(c1.0, c1.1, c2.0, c2.1, at.0, at.1);
                    nc = Some(c2);
                }
                k @ (b'Q' | b'T') => {
                    let c = if k == b'Q' { sc.pair(o)? } else { mirror(quad) };
                    at = sc.pair(o)?;
                    self.quadratic_to(c.0, c.1, at.0, at.1);
                    nq = Some(c);
                }
                b'A' => {
                    let r = (sc.number()?.abs(), sc.number()?.abs());
                    let rot = sc.number()?;
                    let (large, sweep) = (sc.flag()?, sc.flag()?);
                    let to = sc.pair(o)?;
                    self.svg_arc(at, r, rot, large, sweep, to);
                    at = to;
                }
                b'Z' => {
                    self.close();
                    at = start;
                }
                _ => return None,
            }
            (cubic, quad) = (nc, nq);
        }
    }

    /// Arco por extremos → por centro (SVG 2, apêndice B.2.4).
    fn svg_arc(&mut self, p1: Pt, r: Pt, rot: f32, large: bool, sweep: bool, p2: Pt) {
        if p1 == p2 {
            return;
        }
        let (mut rx, mut ry) = (r.0 as f64, r.1 as f64);
        if rx == 0.0 || ry == 0.0 {
            self.line_to(p2.0, p2.1);
            return;
        }
        let phi = (rot as f64).to_radians();
        let (sin, cos) = phi.sin_cos();
        let (x1, y1, x2, y2) = (p1.0 as f64, p1.1 as f64, p2.0 as f64, p2.1 as f64);
        let (dx, dy) = ((x1 - x2) / 2.0, (y1 - y2) / 2.0);
        let (xp, yp) = (cos * dx + sin * dy, -sin * dx + cos * dy);
        let l = (xp / rx).powi(2) + (yp / ry).powi(2);
        if l > 1.0 {
            rx *= l.sqrt();
            ry *= l.sqrt();
        }
        let den = (rx * yp).powi(2) + (ry * xp).powi(2);
        let k = (((rx * ry).powi(2) - den) / den).max(0.0).sqrt();
        let k = if large == sweep { -k } else { k };
        let (cxp, cyp) = (k * rx * yp / ry, -k * ry * xp / rx);
        let cx = cos * cxp - sin * cyp + (x1 + x2) / 2.0;
        let cy = sin * cxp + cos * cyp + (y1 + y2) / 2.0;
        let a0 = ((yp - cyp) / ry).atan2((xp - cxp) / rx);
        let a1 = ((-yp - cyp) / ry).atan2((-xp - cxp) / rx);
        // `ellipse` já normaliza o sentido e a volta completa.
        let _ = self.ellipse_m(
            &Affine::IDENTITY,
            [
                cx as f32, cy as f32, rx as f32, ry as f32, phi as f32, a0 as f32, a1 as f32,
            ],
            !sweep,
        );
    }

    /// Erro do achatamento proporcional ao tamanho do desenho.
    fn fine(&self) -> f32 {
        self.bounds()
            .map_or(0.01, |b| (b[2].max(b[3]) * 2e-5).max(1e-4))
    }

    /// Caixa exata do suficiente: `[x, y, largura, altura]`.
    pub fn bounds(&self) -> Option<[f32; 4]> {
        let mut b = self.bounds_at(0.05)?;
        // Desenhos pequenos pedem um passo menor.
        let tol = b[2].max(b[3]) * 1e-4;
        if tol < 0.05 && tol > 0.0 {
            b = self.bounds_at(tol)?;
        }
        Some(b)
    }

    fn bounds_at(&self, tol: f32) -> Option<[f32; 4]> {
        let mut b: Option<[f32; 4]> = None;
        for (x, y) in self.flatten(tol).iter().flat_map(|s| s.pts.iter().copied()) {
            let r = b.get_or_insert([x, y, x, y]);
            *r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
        }
        b.map(|r| [r[0], r[1], r[2] - r[0], r[3] - r[1]])
    }

    fn pieces(&self) -> Vec<Vec<Pt>> {
        let mut out = Vec::new();
        for s in self.flatten(self.fine()) {
            let mut pts = s.pts;
            if s.closed {
                pts.push(pts[0]);
            }
            out.push(pts);
        }
        out
    }

    /// Comprimento total (`getTotalLength`).
    pub fn length(&self) -> f32 {
        let d = |w: &[Pt]| ((w[1].0 - w[0].0) as f64).hypot((w[1].1 - w[0].1) as f64);
        self.pieces()
            .iter()
            .flat_map(|p| p.windows(2))
            .map(d)
            .sum::<f64>() as f32
    }

    /// Ponto à distância `at` do começo (`getPointAtLength`).
    pub fn point_at(&self, at: f32) -> Pt {
        let mut left = (at as f64).max(0.0);
        let mut last = self.first_point().unwrap_or_default();
        for p in self.pieces() {
            for w in p.windows(2) {
                let d = ((w[1].0 - w[0].0) as f64).hypot((w[1].1 - w[0].1) as f64);
                if d > 0.0 && left <= d {
                    let t = (left / d) as f32;
                    return (
                        w[0].0 + (w[1].0 - w[0].0) * t,
                        w[0].1 + (w[1].1 - w[0].1) * t,
                    );
                }
                left -= d;
                last = w[1];
            }
        }
        last
    }

    /// O ponto cai dentro da área preenchida.
    pub fn hits(&self, x: f32, y: f32, rule: FillRule) -> bool {
        let polys: Vec<Vec<Pt>> = self.pieces();
        x.is_finite() && y.is_finite() && contains(&polys, x, y, rule)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comandos_relativos_curvas_e_erros() {
        let p = Path::from_svg("m1 1h9v9H1z");
        assert_eq!(p.bounds(), Some([1.0, 1.0, 9.0, 9.0]));
        assert!((p.length() - 36.0).abs() < 1e-3);
        assert_eq!(p.point_at(13.5), (10.0, 5.5));
        // Lê até o erro; sem `M` no começo não desenha nada.
        assert_eq!(Path::from_svg("M0 0L5 0Lx").length(), 5.0);
        assert!(Path::from_svg("L5 5").is_empty());
    }

    #[test]
    fn arco_colado_e_circulo() {
        let p = Path::from_svg("M5 0a5 5 0 110 10 5 5 0 010-10z");
        assert!((p.length() - std::f32::consts::TAU * 5.0).abs() < 0.01);
        let b = p.bounds().unwrap();
        for (v, e) in b.iter().zip([0.0, 0.0, 10.0, 10.0]) {
            assert!((v - e).abs() < 0.01, "{b:?}");
        }
        assert!(p.hits(5.0, 5.0, FillRule::NonZero));
        assert!(!p.hits(0.5, 0.5, FillRule::NonZero));
    }
}
