//! Números, caminhos, arcos, elipses e transformações do SVG.

/// Matriz afim 2D: (a, b, c, d, e, f) como no SVG.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Mat(pub [f32; 6]);

impl Mat {
    pub const ID: Mat = Mat([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn mul(self, o: Mat) -> Mat {
        let [a, b, c, d, e, f] = self.0;
        let [a2, b2, c2, d2, e2, f2] = o.0;
        Mat([
            a * a2 + c * b2,
            b * a2 + d * b2,
            a * c2 + c * d2,
            b * c2 + d * d2,
            a * e2 + c * f2 + e,
            b * e2 + d * f2 + f,
        ])
    }

    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    pub fn invert(&self) -> Option<Mat> {
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if det.abs() < 1e-12 || !det.is_finite() {
            return None;
        }
        Some(Mat([
            d / det,
            -b / det,
            -c / det,
            a / det,
            (c * f - d * e) / det,
            (b * e - a * f) / det,
        ]))
    }

    /// Escala média (para larguras de contorno).
    pub fn scale(&self) -> f32 {
        let [a, b, c, d, ..] = self.0;
        ((a * d - b * c).abs()).sqrt()
    }
}

/// Número de ponto flutuante no estilo SVG: `-1.5e-3`, `.5.5` = `.5 .5`.
pub(crate) fn number(s: &[u8], i: &mut usize) -> Option<f32> {
    while *i < s.len() && (s[*i].is_ascii_whitespace() || s[*i] == b',') {
        *i += 1;
    }
    let start = *i;
    if *i < s.len() && (s[*i] == b'-' || s[*i] == b'+') {
        *i += 1;
    }
    let mut dot = false;
    let mut digits = false;
    while *i < s.len() {
        match s[*i] {
            b'0'..=b'9' => digits = true,
            b'.' if !dot => dot = true,
            _ => break,
        }
        *i += 1;
    }
    if digits && *i < s.len() && (s[*i] == b'e' || s[*i] == b'E') {
        let save = *i;
        *i += 1;
        if *i < s.len() && (s[*i] == b'-' || s[*i] == b'+') {
            *i += 1;
        }
        if *i < s.len() && s[*i].is_ascii_digit() {
            while *i < s.len() && s[*i].is_ascii_digit() {
                *i += 1;
            }
        } else {
            *i = save;
        }
    }
    if !digits {
        *i = start;
        return None;
    }
    std::str::from_utf8(&s[start..*i]).ok()?.parse().ok()
}

/// Flag de arco: um único `0` ou `1`, mesmo sem separador (`a1 1 0 011 1`).
pub(crate) fn flag(s: &[u8], i: &mut usize) -> Option<bool> {
    while *i < s.len() && (s[*i].is_ascii_whitespace() || s[*i] == b',') {
        *i += 1;
    }
    let v = match s.get(*i)? {
        b'0' => false,
        b'1' => true,
        _ => return None,
    };
    *i += 1;
    Some(v)
}

/// Polilinhas (em coordenadas do usuário) de um atributo `d`.
pub(crate) fn parse_path(d: &str, tol: f32) -> Vec<(Vec<(f32, f32)>, bool)> {
    let s = d.as_bytes();
    let mut out: Vec<(Vec<(f32, f32)>, bool)> = Vec::new();
    let mut cur: Vec<(f32, f32)> = Vec::new();
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    // Último ponto de controle (para S/T).
    let mut last_c: Option<(f32, f32)> = None;
    let mut last_q: Option<(f32, f32)> = None;
    let mut cmd = b'M';
    let mut i = 0;
    let flush = |cur: &mut Vec<(f32, f32)>, out: &mut Vec<(Vec<(f32, f32)>, bool)>, closed| {
        if cur.len() > 1 {
            out.push((std::mem::take(cur), closed));
        } else {
            cur.clear();
        }
    };
    loop {
        while i < s.len() && (s[i].is_ascii_whitespace() || s[i] == b',') {
            i += 1;
        }
        if i >= s.len() {
            break;
        }
        if s[i].is_ascii_alphabetic() {
            cmd = s[i];
            i += 1;
            if cmd == b'Z' || cmd == b'z' {
                if !cur.is_empty() {
                    cur.push((sx, sy));
                }
                flush(&mut cur, &mut out, true);
                x = sx;
                y = sy;
                last_c = None;
                last_q = None;
                continue;
            }
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        let start_len = i;
        macro_rules! n {
            () => {
                match number(s, &mut i) {
                    Some(v) => v,
                    None => break,
                }
            };
        }
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let (nx, ny) = (ox + n!(), oy + n!());
                flush(&mut cur, &mut out, false);
                x = nx;
                y = ny;
                sx = x;
                sy = y;
                cur.push((x, y));
                // Pares seguintes de um M são L.
                cmd = if rel { b'l' } else { b'L' };
                last_c = None;
                last_q = None;
            }
            b'L' => {
                x = ox + n!();
                y = oy + n!();
                if cur.is_empty() {
                    cur.push((sx, sy));
                }
                cur.push((x, y));
                last_c = None;
                last_q = None;
            }
            b'H' => {
                x = ox + n!();
                if cur.is_empty() {
                    cur.push((sx, sy));
                }
                cur.push((x, y));
                last_c = None;
                last_q = None;
            }
            b'V' => {
                y = oy + n!();
                if cur.is_empty() {
                    cur.push((sx, sy));
                }
                cur.push((x, y));
                last_c = None;
                last_q = None;
            }
            b'C' | b'S' => {
                let (x1, y1) = if cmd.eq_ignore_ascii_case(&b'C') {
                    (ox + n!(), oy + n!())
                } else {
                    match last_c {
                        Some((cx, cy)) => (2.0 * x - cx, 2.0 * y - cy),
                        None => (x, y),
                    }
                };
                let (x2, y2) = (ox + n!(), oy + n!());
                let (x3, y3) = (ox + n!(), oy + n!());
                if cur.is_empty() {
                    cur.push((x, y));
                }
                cubic(&mut cur, (x, y), (x1, y1), (x2, y2), (x3, y3), tol);
                last_c = Some((x2, y2));
                last_q = None;
                x = x3;
                y = y3;
            }
            b'Q' | b'T' => {
                let (x1, y1) = if cmd.eq_ignore_ascii_case(&b'Q') {
                    (ox + n!(), oy + n!())
                } else {
                    match last_q {
                        Some((cx, cy)) => (2.0 * x - cx, 2.0 * y - cy),
                        None => (x, y),
                    }
                };
                let (x2, y2) = (ox + n!(), oy + n!());
                if cur.is_empty() {
                    cur.push((x, y));
                }
                // Quadrática como cúbica equivalente.
                let c1 = (x + 2.0 / 3.0 * (x1 - x), y + 2.0 / 3.0 * (y1 - y));
                let c2 = (x2 + 2.0 / 3.0 * (x1 - x2), y2 + 2.0 / 3.0 * (y1 - y2));
                cubic(&mut cur, (x, y), c1, c2, (x2, y2), tol);
                last_q = Some((x1, y1));
                last_c = None;
                x = x2;
                y = y2;
            }
            b'A' => {
                let rx = n!().abs();
                let ry = n!().abs();
                let rot = n!();
                let Some(large) = flag(s, &mut i) else { break };
                let Some(sweep) = flag(s, &mut i) else { break };
                let (x2, y2) = (ox + n!(), oy + n!());
                if cur.is_empty() {
                    cur.push((x, y));
                }
                arc(&mut cur, (x, y), rx, ry, rot, large, sweep, (x2, y2), tol);
                x = x2;
                y = y2;
                last_c = None;
                last_q = None;
            }
            _ => break,
        }
        if i == start_len {
            break;
        }
    }
    flush(&mut cur, &mut out, false);
    out
}

pub(crate) fn cubic(
    out: &mut Vec<(f32, f32)>,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    tol: f32,
) {
    let len = dist(p0, p1) + dist(p1, p2) + dist(p2, p3);
    let n = ((len / tol).sqrt().ceil() as usize).clamp(2, 64);
    for k in 1..=n {
        let t = k as f32 / n as f32;
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        out.push((
            a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0,
            a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1,
        ));
    }
}

pub(crate) fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Arco elíptico (parametrização por extremos, SVG 1.1 apêndice F.6).
#[allow(clippy::too_many_arguments)]
pub(crate) fn arc(
    out: &mut Vec<(f32, f32)>,
    p0: (f32, f32),
    mut rx: f32,
    mut ry: f32,
    rot_deg: f32,
    large: bool,
    sweep: bool,
    p1: (f32, f32),
    tol: f32,
) {
    if rx < 1e-6 || ry < 1e-6 || dist(p0, p1) < 1e-6 {
        out.push(p1);
        return;
    }
    let phi = rot_deg.to_radians();
    let (sin, cos) = phi.sin_cos();
    let dx = (p0.0 - p1.0) / 2.0;
    let dy = (p0.1 - p1.1) / 2.0;
    let x1 = cos * dx + sin * dy;
    let y1 = -sin * dx + cos * dy;
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        let k = lambda.sqrt();
        rx *= k;
        ry *= k;
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut co = (num / den).max(0.0).sqrt();
    if large == sweep {
        co = -co;
    }
    let cxp = co * rx * y1 / ry;
    let cyp = -co * ry * x1 / rx;
    let cx = cos * cxp - sin * cyp + (p0.0 + p1.0) / 2.0;
    let cy = sin * cxp + cos * cyp + (p0.1 + p1.1) / 2.0;
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    let t1 = ang(1.0, 0.0, (x1 - cxp) / rx, (y1 - cyp) / ry);
    let mut dt = ang(
        (x1 - cxp) / rx,
        (y1 - cyp) / ry,
        (-x1 - cxp) / rx,
        (-y1 - cyp) / ry,
    );
    if !sweep && dt > 0.0 {
        dt -= std::f32::consts::TAU;
    } else if sweep && dt < 0.0 {
        dt += std::f32::consts::TAU;
    }
    let len = dt.abs() * rx.max(ry);
    let n = ((len / tol).sqrt().ceil() as usize * 2).clamp(2, 96);
    for k in 1..=n {
        let t = t1 + dt * k as f32 / n as f32;
        let (st, ct) = t.sin_cos();
        out.push((
            cx + cos * rx * ct - sin * ry * st,
            cy + sin * rx * ct + cos * ry * st,
        ));
    }
}

pub(crate) fn ellipse_pts(cx: f32, cy: f32, rx: f32, ry: f32, tol: f32) -> Vec<(f32, f32)> {
    let n = (((rx.max(ry) / tol).sqrt() * 6.0).ceil() as usize).clamp(12, 128);
    (0..=n)
        .map(|k| {
            let t = std::f32::consts::TAU * k as f32 / n as f32;
            (cx + rx * t.cos(), cy + ry * t.sin())
        })
        .collect()
}

pub(crate) fn nums(v: &str) -> Vec<f32> {
    let s = v.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while let Some(n) = number(s, &mut i) {
        out.push(n);
    }
    out
}

pub(crate) fn parse_transform(v: &str) -> Mat {
    let mut m = Mat::ID;
    let mut rest = v;
    while let Some(open) = rest.find('(') {
        let name = rest[..open]
            .trim()
            .trim_start_matches(',')
            .trim()
            .to_ascii_lowercase();
        let Some(close) = rest[open..].find(')') else {
            break;
        };
        let a = nums(&rest[open + 1..open + close]);
        let g = |i: usize, d: f32| a.get(i).copied().unwrap_or(d);
        let t = match name.as_str() {
            "matrix" if a.len() == 6 => Mat([a[0], a[1], a[2], a[3], a[4], a[5]]),
            "translate" => Mat([1.0, 0.0, 0.0, 1.0, g(0, 0.0), g(1, 0.0)]),
            "scale" => Mat([g(0, 1.0), 0.0, 0.0, g(1, g(0, 1.0)), 0.0, 0.0]),
            "rotate" => {
                let (s, c) = g(0, 0.0).to_radians().sin_cos();
                let r = Mat([c, s, -s, c, 0.0, 0.0]);
                if a.len() == 3 {
                    Mat([1.0, 0.0, 0.0, 1.0, a[1], a[2]])
                        .mul(r)
                        .mul(Mat([1.0, 0.0, 0.0, 1.0, -a[1], -a[2]]))
                } else {
                    r
                }
            }
            "skewx" => Mat([1.0, 0.0, g(0, 0.0).to_radians().tan(), 1.0, 0.0, 0.0]),
            "skewy" => Mat([1.0, g(0, 0.0).to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
            _ => Mat::ID,
        };
        m = m.mul(t);
        rest = &rest[open + close + 1..];
    }
    m
}
