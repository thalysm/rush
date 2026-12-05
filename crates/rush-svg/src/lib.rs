//! Rasterizador SVG próprio.
//!
//! Cobre o que ícones e logotipos usam: `path` (todos os comandos, inclusive
//! arcos), `circle`, `ellipse`, `rect`, `line`, `polyline`, `polygon`, grupos
//! com `transform`, atributos de apresentação herdados, `style` inline e
//! `currentColor`. Preenchimento nonzero/evenodd com antisserrilhado (4
//! sub-linhas por pixel e cobertura horizontal exata); contornos viram
//! polígonos (um quadrilátero por segmento mais juntas redondas) preenchidos
//! como união.
//!
//! Fora do escopo: texto, `<use>`, máscaras, filtros e padrões. Degradês usam
//! a primeira cor.

use rush_css::{parse_color, parse_value};
use rush_dom::{Document, ElementData, NodeData, NodeId};
use rush_gfx::{Color, Image};

/// Matriz afim 2D: (a, b, c, d, e, f) como no SVG.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mat([f32; 6]);

impl Mat {
    const ID: Mat = Mat([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn mul(self, o: Mat) -> Mat {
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

    fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    /// Escala média (para larguras de contorno).
    fn scale(&self) -> f32 {
        let [a, b, c, d, ..] = self.0;
        ((a * d - b * c).abs()).sqrt()
    }
}

#[derive(Clone, Copy, Debug)]
enum Paint {
    None,
    Color(Color),
}

/// Atributos de apresentação herdáveis.
#[derive(Clone, Copy, Debug)]
struct Pres {
    fill: Paint,
    stroke: Paint,
    stroke_width: f32,
    round_cap: bool,
    evenodd: bool,
    opacity: f32,
    fill_opacity: f32,
    stroke_opacity: f32,
    current: Color,
}

/// Número de ponto flutuante no estilo SVG: `-1.5e-3`, `.5.5` = `.5 .5`.
fn number(s: &[u8], i: &mut usize) -> Option<f32> {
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
fn flag(s: &[u8], i: &mut usize) -> Option<bool> {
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
fn parse_path(d: &str, tol: f32) -> Vec<(Vec<(f32, f32)>, bool)> {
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

fn cubic(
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

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Arco elíptico (parametrização por extremos, SVG 1.1 apêndice F.6).
#[allow(clippy::too_many_arguments)]
fn arc(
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

fn ellipse_pts(cx: f32, cy: f32, rx: f32, ry: f32, tol: f32) -> Vec<(f32, f32)> {
    let n = (((rx.max(ry) / tol).sqrt() * 6.0).ceil() as usize).clamp(12, 128);
    (0..=n)
        .map(|k| {
            let t = std::f32::consts::TAU * k as f32 / n as f32;
            (cx + rx * t.cos(), cy + ry * t.sin())
        })
        .collect()
}

fn attr_f(e: &ElementData, n: &str) -> Option<f32> {
    let v = e.attr(n)?.trim();
    let v = v.trim_end_matches("px");
    if let Some(p) = v.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|p| p / 100.0 * 24.0);
    }
    v.parse().ok()
}

fn nums(v: &str) -> Vec<f32> {
    let s = v.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while let Some(n) = number(s, &mut i) {
        out.push(n);
    }
    out
}

fn parse_transform(v: &str) -> Mat {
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

struct Ctx<'a> {
    doc: &'a Document,
    /// Cores de degradês por id (`fill="url(#g)"` usa a primeira parada).
    grads: Vec<(String, Color)>,
}

impl Ctx<'_> {
    fn paint(&self, v: &str, p: &Pres) -> Option<Paint> {
        let v = v.trim();
        if v.eq_ignore_ascii_case("none") || v.eq_ignore_ascii_case("transparent") {
            return Some(Paint::None);
        }
        if v.eq_ignore_ascii_case("currentcolor") {
            return Some(Paint::Color(p.current));
        }
        if let Some(rest) = v.strip_prefix("url(") {
            let id = rest
                .trim_end_matches(')')
                .trim_matches(|c| c == '\'' || c == '"' || c == '#');
            let id = id.split(')').next().unwrap_or(id);
            return Some(
                self.grads
                    .iter()
                    .find(|(g, _)| g == id)
                    .map_or(Paint::Color(p.current), |(_, c)| Paint::Color(*c)),
            );
        }
        let vals = parse_value(v);
        parse_color(vals.first()?).map(Paint::Color)
    }

    /// Aplica atributos e `style` de `e` sobre `p`.
    fn pres(&self, e: &ElementData, mut p: Pres) -> Pres {
        let mut props: Vec<(String, String)> = Vec::new();
        for n in [
            "color",
            "fill",
            "stroke",
            "stroke-width",
            "stroke-linecap",
            "fill-rule",
            "opacity",
            "fill-opacity",
            "stroke-opacity",
        ] {
            if let Some(v) = e.attr(n) {
                props.push((n.to_string(), v.to_string()));
            }
        }
        if let Some(st) = e.attr("style") {
            for decl in st.split(';') {
                if let Some((k, v)) = decl.split_once(':') {
                    props.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
                }
            }
        }
        let f = |v: &str| v.trim().trim_end_matches("px").parse::<f32>().ok();
        for (k, v) in &props {
            match k.as_str() {
                "color" => {
                    if let Some(c) = parse_value(v).first().and_then(parse_color) {
                        p.current = c;
                    }
                }
                "fill" => p.fill = self.paint(v, &p).unwrap_or(p.fill),
                "stroke" => p.stroke = self.paint(v, &p).unwrap_or(p.stroke),
                "stroke-width" => p.stroke_width = f(v).unwrap_or(p.stroke_width),
                "stroke-linecap" => p.round_cap = v.trim() == "round",
                "fill-rule" => p.evenodd = v.trim() == "evenodd",
                "opacity" => p.opacity *= f(v).unwrap_or(1.0),
                "fill-opacity" => p.fill_opacity = f(v).unwrap_or(1.0),
                "stroke-opacity" => p.stroke_opacity = f(v).unwrap_or(1.0),
                _ => {}
            }
        }
        p
    }
}

/// Superfície de desenho com alfa pré-multiplicado em f32.
struct Surface {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

type Edge = (f32, f32, f32, f32, f32); // x0, y0, x1, y1, direção

impl Surface {
    /// Preenche polígonos (já em px do dispositivo) com a regra dada.
    fn fill(&mut self, polys: &[Vec<(f32, f32)>], evenodd: bool, c: Color, alpha: f32) {
        let mut edges: Vec<Edge> = Vec::new();
        let (mut ymin, mut ymax) = (f32::MAX, f32::MIN);
        for poly in polys {
            for k in 0..poly.len() {
                let a = poly[k];
                let b = poly[(k + 1) % poly.len()];
                if (a.1 - b.1).abs() < 1e-6 {
                    continue;
                }
                let (dir, a, b) = if a.1 < b.1 { (1.0, a, b) } else { (-1.0, b, a) };
                ymin = ymin.min(a.1);
                ymax = ymax.max(b.1);
                edges.push((a.0, a.1, b.0, b.1, dir));
            }
        }
        if edges.is_empty() {
            return;
        }
        const SUB: usize = 4;
        let y0 = (ymin.floor().max(0.0)) as usize;
        let y1 = (ymax.ceil().min(self.h as f32)) as usize;
        let mut cov = vec![0.0f32; self.w + 2];
        let mut xs: Vec<(f32, f32)> = Vec::new();
        for py in y0..y1 {
            cov.iter_mut().for_each(|v| *v = 0.0);
            let mut touched = (usize::MAX, 0usize);
            for sub in 0..SUB {
                let sy = py as f32 + (sub as f32 + 0.5) / SUB as f32;
                xs.clear();
                for &(x0, ey0, x1, ey1, dir) in &edges {
                    if sy < ey0 || sy >= ey1 {
                        continue;
                    }
                    let t = (sy - ey0) / (ey1 - ey0);
                    xs.push((x0 + (x1 - x0) * t, dir));
                }
                if xs.len() < 2 {
                    continue;
                }
                xs.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut wind = 0.0f32;
                for k in 0..xs.len() - 1 {
                    wind += xs[k].1;
                    let inside = if evenodd {
                        (k + 1) % 2 == 1
                    } else {
                        wind != 0.0
                    };
                    if !inside {
                        continue;
                    }
                    let (a, b) = (xs[k].0.max(0.0), xs[k + 1].0.min(self.w as f32));
                    if b <= a {
                        continue;
                    }
                    // Cobertura horizontal exata do intervalo [a, b).
                    let (ia, ib) = (a.floor() as usize, b.floor() as usize);
                    touched.0 = touched.0.min(ia);
                    touched.1 = touched.1.max(ib + 1);
                    let wgt = 1.0 / SUB as f32;
                    if ia == ib {
                        cov[ia] += (b - a) * wgt;
                    } else {
                        cov[ia] += (ia as f32 + 1.0 - a) * wgt;
                        for v in &mut cov[ia + 1..ib] {
                            *v += wgt;
                        }
                        cov[ib] += (b - ib as f32) * wgt;
                    }
                }
            }
            if touched.0 == usize::MAX {
                continue;
            }
            let (r, g, b, a) = (
                c.r as f32 / 255.0,
                c.g as f32 / 255.0,
                c.b as f32 / 255.0,
                c.a as f32 / 255.0 * alpha,
            );
            let row = py * self.w;
            for x in touched.0..touched.1.min(self.w) {
                let k = cov[x].min(1.0) * a;
                if k <= 0.0 {
                    continue;
                }
                let d = &mut self.px[row + x];
                let inv = 1.0 - k;
                d[0] = r * k + d[0] * inv;
                d[1] = g * k + d[1] * inv;
                d[2] = b * k + d[2] * inv;
                d[3] = k + d[3] * inv;
            }
        }
    }
}

/// Contorno como união de polígonos (todos no mesmo sentido, para o nonzero).
fn stroke_polys(
    lines: &[(Vec<(f32, f32)>, bool)],
    hw: f32,
    round_cap: bool,
) -> Vec<Vec<(f32, f32)>> {
    let mut out = Vec::new();
    let orient = |mut p: Vec<(f32, f32)>| {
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
    };
    let disc = |c: (f32, f32)| orient(ellipse_pts(c.0, c.1, hw, hw, 0.25)[..].to_vec());
    for (pts, closed) in lines {
        let n = pts.len();
        for k in 0..n.saturating_sub(1) {
            let (a, b) = (pts[k], pts[k + 1]);
            let l = dist(a, b);
            if l < 1e-4 {
                continue;
            }
            let (nx, ny) = (-(b.1 - a.1) / l * hw, (b.0 - a.0) / l * hw);
            out.push(orient(vec![
                (a.0 + nx, a.1 + ny),
                (b.0 + nx, b.1 + ny),
                (b.0 - nx, b.1 - ny),
                (a.0 - nx, a.1 - ny),
            ]));
        }
        // Juntas internas sempre redondas; pontas conforme `stroke-linecap`.
        for (k, &p) in pts.iter().enumerate() {
            let end = k == 0 || k == n - 1;
            if !end || *closed || round_cap {
                out.push(disc(p));
            }
        }
    }
    out
}

/// Desenha o elemento `<svg>` `root` em `w` × `h` px. `color` é o
/// `currentColor` herdado do documento.
pub fn rasterize(doc: &Document, root: NodeId, w: u32, h: u32, color: Color) -> Image {
    let (w, h) = (w.clamp(1, 4096), h.clamp(1, 4096));
    let Some(re) = doc.element(root) else {
        return Image::default();
    };
    let vb = re
        .attr("viewBox")
        .or_else(|| re.attr("viewbox"))
        .map(nums)
        .filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
    let (vx, vy, vw, vh) = match vb {
        Some(v) => (v[0], v[1], v[2], v[3]),
        None => (
            0.0,
            0.0,
            attr_f(re, "width").unwrap_or(w as f32),
            attr_f(re, "height").unwrap_or(h as f32),
        ),
    };
    // preserveAspectRatio padrão: xMidYMid meet.
    let none = re
        .attr("preserveAspectRatio")
        .or_else(|| re.attr("preserveaspectratio"))
        .is_some_and(|v| v.trim() == "none");
    let (sx, sy) = (w as f32 / vw, h as f32 / vh);
    let (sx, sy, tx, ty) = if none {
        (sx, sy, 0.0, 0.0)
    } else {
        let s = sx.min(sy);
        (s, s, (w as f32 - vw * s) / 2.0, (h as f32 - vh * s) / 2.0)
    };
    let base = Mat([sx, 0.0, 0.0, sy, tx - vx * sx, ty - vy * sy]);

    let mut ctx = Ctx {
        doc,
        grads: Vec::new(),
    };
    for n in doc.descendants(root) {
        let Some(e) = doc.element(n) else { continue };
        if e.tag.ends_with("gradient") {
            if let Some(id) = e.attr("id") {
                let stop = doc
                    .descendants(n)
                    .filter_map(|s| doc.element(s))
                    .find(|s| &*s.tag == "stop");
                let col = stop.and_then(|s| {
                    let v = s.attr("stop-color").map(str::to_string).or_else(|| {
                        s.attr("style")?.split(';').find_map(|d| {
                            let (k, v) = d.split_once(':')?;
                            (k.trim() == "stop-color").then(|| v.trim().to_string())
                        })
                    })?;
                    parse_value(&v).first().and_then(parse_color)
                });
                if let Some(c) = col {
                    ctx.grads.push((id.to_string(), c));
                }
            }
        }
    }

    let pres = Pres {
        fill: Paint::Color(Color::BLACK),
        stroke: Paint::None,
        stroke_width: 1.0,
        round_cap: false,
        evenodd: false,
        opacity: 1.0,
        fill_opacity: 1.0,
        stroke_opacity: 1.0,
        current: color,
    };
    let mut surf = Surface {
        w: w as usize,
        h: h as usize,
        px: vec![[0.0; 4]; (w * h) as usize],
    };
    let root_pres = ctx.pres(re, pres);
    draw_children(&ctx, &mut surf, root, base, root_pres);

    let px = surf
        .px
        .iter()
        .map(|p| {
            let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
            (q(p[3]) << 24) | (q(p[0]) << 16) | (q(p[1]) << 8) | q(p[2])
        })
        .collect();
    Image {
        width: w,
        height: h,
        px,
    }
}

fn draw_children(ctx: &Ctx, surf: &mut Surface, parent: NodeId, m: Mat, p: Pres) {
    let doc = ctx.doc;
    for n in doc.children(parent) {
        let NodeData::Element(e) = doc.data(n) else {
            continue;
        };
        let tag = e.tag.to_ascii_lowercase();
        if matches!(
            tag.as_str(),
            "defs"
                | "clippath"
                | "mask"
                | "symbol"
                | "title"
                | "desc"
                | "style"
                | "script"
                | "pattern"
                | "marker"
                | "filter"
                | "text"
                | "lineargradient"
                | "radialgradient"
                | "metadata"
        ) {
            continue;
        }
        if e.attr("display").is_some_and(|d| d.trim() == "none") {
            continue;
        }
        let mut m = m;
        if let Some(t) = e.attr("transform") {
            m = m.mul(parse_transform(t));
        }
        let p = ctx.pres(e, p);
        let tol = 0.25 / m.scale().max(1e-3);
        let f = |n: &str| attr_f(e, n).unwrap_or(0.0);
        let shape: Vec<(Vec<(f32, f32)>, bool)> = match tag.as_str() {
            "g" | "a" | "svg" | "switch" => {
                draw_children(ctx, surf, n, m, p);
                Vec::new()
            }
            "path" => e.attr("d").map(|d| parse_path(d, tol)).unwrap_or_default(),
            "circle" => {
                let r = f("r");
                if r <= 0.0 {
                    continue;
                }
                vec![(ellipse_pts(f("cx"), f("cy"), r, r, tol), true)]
            }
            "ellipse" => {
                let (rx, ry) = (f("rx"), f("ry"));
                if rx <= 0.0 || ry <= 0.0 {
                    continue;
                }
                vec![(ellipse_pts(f("cx"), f("cy"), rx, ry, tol), true)]
            }
            "rect" => {
                let (x, y, w, h) = (f("x"), f("y"), f("width"), f("height"));
                if w <= 0.0 || h <= 0.0 {
                    continue;
                }
                let rx = attr_f(e, "rx").or(attr_f(e, "ry")).unwrap_or(0.0);
                let ry = attr_f(e, "ry").unwrap_or(rx);
                let (rx, ry) = (rx.min(w / 2.0), ry.min(h / 2.0));
                if rx > 0.0 && ry > 0.0 {
                    let d = format!(
                        "M{},{}h{}a{rx},{ry} 0 0 1 {rx},{ry}v{}a{rx},{ry} 0 0 1 -{rx},{ry}h-{}a{rx},{ry} 0 0 1 -{rx},-{ry}v-{}a{rx},{ry} 0 0 1 {rx},-{ry}z",
                        x + rx,
                        y,
                        w - 2.0 * rx,
                        h - 2.0 * ry,
                        w - 2.0 * rx,
                        h - 2.0 * ry
                    );
                    parse_path(&d, tol)
                } else {
                    vec![(
                        vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)],
                        true,
                    )]
                }
            }
            "line" => vec![(vec![(f("x1"), f("y1")), (f("x2"), f("y2"))], false)],
            "polyline" | "polygon" => {
                let v = nums(e.attr("points").unwrap_or(""));
                let mut pts: Vec<(f32, f32)> = v.chunks_exact(2).map(|c| (c[0], c[1])).collect();
                let closed = tag == "polygon";
                if closed {
                    if let Some(&f) = pts.first() {
                        pts.push(f);
                    }
                }
                vec![(pts, closed)]
            }
            _ => Vec::new(),
        };
        if shape.is_empty() {
            continue;
        }
        let dev: Vec<(Vec<(f32, f32)>, bool)> = shape
            .into_iter()
            .map(|(pts, c)| (pts.into_iter().map(|(x, y)| m.apply(x, y)).collect(), c))
            .collect();
        if let Paint::Color(c) = p.fill {
            if tag != "line" {
                let polys: Vec<Vec<(f32, f32)>> = dev.iter().map(|(v, _)| v.clone()).collect();
                surf.fill(&polys, p.evenodd, c, p.opacity * p.fill_opacity);
            }
        }
        if let Paint::Color(c) = p.stroke {
            let hw = p.stroke_width * m.scale() / 2.0;
            if hw > 0.0 {
                let polys = stroke_polys(&dev, hw.max(0.35), p.round_cap);
                surf.fill(&polys, false, c, p.opacity * p.stroke_opacity);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(markup: &str, w: u32, h: u32) -> Image {
        let doc = rush_html::parse(markup);
        let root = doc.find_element("svg").unwrap();
        rasterize(&doc, root, w, h, Color::rgb(255, 0, 0))
    }

    fn alpha(img: &Image, x: u32, y: u32) -> u32 {
        img.px[(y * img.width + x) as usize] >> 24
    }

    #[test]
    fn parses_compact_numbers_and_arc_flags() {
        let p = parse_path("M0 0L10-5.5.5.5zM1,1a1 1 0 011 1", 0.25);
        assert_eq!(p[0].0[1], (10.0, -5.5));
        assert_eq!(p[0].0[2], (0.5, 0.5));
        assert!(p[0].1, "fechado");
        assert!((p[1].0.last().unwrap().0 - 2.0).abs() < 1e-3);
    }

    #[test]
    fn fills_rect_and_circle() {
        let img = svg(
            r##"<svg viewBox="0 0 10 10"><rect x="0" y="0" width="5" height="10" fill="#00f"/><circle cx="7.5" cy="5" r="2"/></svg>"##,
            10,
            10,
        );
        assert_eq!(alpha(&img, 2, 5), 255);
        assert_eq!(img.px[5 * 10 + 2] & 0xff, 255, "azul");
        assert_eq!(alpha(&img, 7, 5), 255, "círculo preto");
        assert_eq!(alpha(&img, 9, 0), 0, "fora");
    }

    #[test]
    fn lucide_icon_strokes_with_current_color() {
        let img = svg(
            r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5 12h14"/></svg>"#,
            24,
            24,
        );
        let p = img.px[12 * 24 + 12];
        assert_eq!(p >> 24, 255);
        assert_eq!((p >> 16) & 0xff, 255, "vermelho (currentColor)");
        assert_eq!(alpha(&img, 12, 6), 0, "sem preenchimento");
    }
}
