//! Instâncias estáticas de fontes variáveis TrueType.
//!
//! O rasterizador (fontdue) só desenha o contorno padrão de uma fonte
//! variável. Para `font-weight: 600` numa fonte como Inter ou Geist, o
//! navegador aplica os deltas do eixo `wght`; aqui fazemos o mesmo gerando
//! uma fonte estática: coordenadas normalizadas (`fvar` + `avar`), deltas do
//! `gvar` (com interpolação IUP dos pontos não referenciados) e os pontos
//! "fantasmas" que dão o novo avanço horizontal (`hmtx`).

use crate::glyf::{self, Component, Simple};
use crate::sfnt::{self, be16, be32, Reader, Sfnt};
use crate::Error;

/// Um eixo de variação (valores no espaço do usuário).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    pub tag: [u8; 4],
    pub min: f32,
    pub default: f32,
    pub max: f32,
}

fn fixed(v: u32) -> f32 {
    v as i32 as f32 / 65536.0
}

fn f2dot14(v: u16) -> f32 {
    v as i16 as f32 / 16384.0
}

/// Eixos do `fvar` (vazio se a fonte não for variável).
pub fn variation_axes(data: &[u8]) -> Vec<Axis> {
    Sfnt::parse(data)
        .ok()
        .and_then(|s| s.table(b"fvar").map(parse_fvar))
        .and_then(Result::ok)
        .unwrap_or_default()
}

fn parse_fvar(t: &[u8]) -> Result<Vec<Axis>, Error> {
    let mut r = Reader::new(t);
    r.skip(4)?;
    let off = r.u16()? as usize;
    r.skip(2)?;
    let count = r.u16()? as usize;
    let size = r.u16()? as usize;
    let mut axes = Vec::with_capacity(count);
    for i in 0..count {
        let mut a = Reader::at(t, off + i * size);
        let tag = a.tag()?;
        let min = fixed(a.u32()?);
        let default = fixed(a.u32()?);
        let max = fixed(a.u32()?);
        axes.push(Axis {
            tag,
            min,
            default,
            max,
        });
    }
    Ok(axes)
}

/// Mapas por segmentos do `avar`, um por eixo.
fn parse_avar(t: &[u8], axes: usize) -> Result<Vec<Vec<(f32, f32)>>, Error> {
    let mut r = Reader::new(t);
    r.skip(6)?;
    let n = r.u16()? as usize;
    let mut maps = Vec::with_capacity(n);
    for _ in 0..n.min(axes) {
        let count = r.u16()? as usize;
        let mut m = Vec::with_capacity(count);
        for _ in 0..count {
            m.push((f2dot14(r.u16()?), f2dot14(r.u16()?)));
        }
        maps.push(m);
    }
    Ok(maps)
}

fn piecewise(map: &[(f32, f32)], v: f32) -> f32 {
    if map.is_empty() {
        return v;
    }
    if let Some(&(_, to)) = map.iter().find(|m| m.0 == v) {
        return to;
    }
    let first = map[0];
    let last = map[map.len() - 1];
    if v < first.0 {
        return v + first.1 - first.0;
    }
    if v > last.0 {
        return v + last.1 - last.0;
    }
    for w in map.windows(2) {
        let (a, b) = (w[0], w[1]);
        if a.0 < v && v < b.0 {
            return a.1 + (b.1 - a.1) * (v - a.0) / (b.0 - a.0);
        }
    }
    v
}

/// Coordenadas normalizadas (-1..1, em passos de F2DOT14) para os valores
/// pedidos; eixos não citados ficam no padrão.
fn normalize(axes: &[Axis], avar: &[Vec<(f32, f32)>], coords: &[([u8; 4], f32)]) -> Vec<f32> {
    axes.iter()
        .enumerate()
        .map(|(i, a)| {
            let v = coords
                .iter()
                .find(|c| c.0 == a.tag)
                .map_or(a.default, |c| c.1)
                .clamp(a.min, a.max);
            let mut n = if v < a.default && a.default > a.min {
                (v - a.default) / (a.default - a.min)
            } else if v > a.default && a.max > a.default {
                (v - a.default) / (a.max - a.default)
            } else {
                0.0
            };
            if let Some(m) = avar.get(i) {
                n = piecewise(m, n);
            }
            (n.clamp(-1.0, 1.0) * 16384.0).round() / 16384.0
        })
        .collect()
}

/// Fator de uma tupla de variação na posição `coords`.
fn scalar(coords: &[f32], peak: &[f32], inter: Option<(&[f32], &[f32])>) -> f32 {
    let mut s = 1.0;
    for (i, &p) in peak.iter().enumerate() {
        if p == 0.0 {
            continue;
        }
        let (start, end) = match inter {
            Some((a, b)) => (a[i], b[i]),
            None => (p.min(0.0), p.max(0.0)),
        };
        if start > p || p > end || (start < 0.0 && end > 0.0) {
            continue;
        }
        let v = coords.get(i).copied().unwrap_or(0.0);
        if v == p {
            continue;
        }
        if v <= start || v >= end {
            return 0.0;
        }
        s *= if v < p {
            (v - start) / (p - start)
        } else {
            (end - v) / (end - p)
        };
    }
    s
}

/// Números de ponto compactados; `None` = todos os pontos.
fn read_points(r: &mut Reader) -> Result<Option<Vec<u16>>, Error> {
    let first = r.u8()? as usize;
    if first == 0 {
        return Ok(None);
    }
    let count = if first & 0x80 != 0 {
        ((first & 0x7f) << 8) | r.u8()? as usize
    } else {
        first
    };
    let mut pts = Vec::with_capacity(count);
    let mut last = 0u16;
    while pts.len() < count {
        let ctrl = r.u8()?;
        let run = (ctrl & 0x7f) as usize + 1;
        for _ in 0..run {
            if pts.len() >= count {
                break;
            }
            let d = if ctrl & 0x80 != 0 {
                r.u16()?
            } else {
                r.u8()? as u16
            };
            last = last.wrapping_add(d);
            pts.push(last);
        }
    }
    Ok(Some(pts))
}

fn read_deltas(r: &mut Reader, count: usize) -> Result<Vec<f32>, Error> {
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let ctrl = r.u8()?;
        let run = (ctrl & 0x3f) as usize + 1;
        for _ in 0..run {
            if out.len() >= count {
                break;
            }
            let v = match ctrl & 0xc0 {
                0x80 => 0,
                0x40 => r.i16()? as i32,
                0xc0 => r.i32()?,
                _ => r.i8()? as i32,
            };
            out.push(v as f32);
        }
    }
    Ok(out)
}

/// Interpola (IUP) os deltas dos pontos não tocados de um contorno.
fn iup_contour(
    dx: &mut [f32],
    dy: &mut [f32],
    touched: &[bool],
    xs: &[i32],
    ys: &[i32],
    start: usize,
    end: usize,
) {
    let idx: Vec<usize> = (start..=end).filter(|&i| touched[i]).collect();
    if idx.is_empty() {
        return;
    }
    if idx.len() == 1 {
        let t = idx[0];
        for i in start..=end {
            if i != t {
                dx[i] = dx[t];
                dy[i] = dy[t];
            }
        }
        return;
    }
    for k in 0..idx.len() {
        let a = idx[k];
        let b = idx[(k + 1) % idx.len()];
        // Pontos entre `a` e `b`, dando a volta no contorno.
        let mut i = if a == end { start } else { a + 1 };
        while i != b {
            dx[i] = iup_axis(xs[i], xs[a], xs[b], dx[a], dx[b]);
            dy[i] = iup_axis(ys[i], ys[a], ys[b], dy[a], dy[b]);
            i = if i == end { start } else { i + 1 };
        }
    }
}

fn iup_axis(x: i32, mut x1: i32, mut x2: i32, mut d1: f32, mut d2: f32) -> f32 {
    if x1 == x2 {
        return if d1 == d2 { d1 } else { 0.0 };
    }
    if x1 > x2 {
        std::mem::swap(&mut x1, &mut x2);
        std::mem::swap(&mut d1, &mut d2);
    }
    if x <= x1 {
        d1
    } else if x >= x2 {
        d2
    } else {
        d1 + (x - x1) as f32 * (d2 - d1) / (x2 - x1) as f32
    }
}

struct Gvar<'a> {
    t: &'a [u8],
    axis_count: usize,
    shared: Vec<Vec<f32>>,
    data_off: usize,
    long_offsets: bool,
    glyph_count: usize,
}

impl<'a> Gvar<'a> {
    fn parse(t: &'a [u8]) -> Result<Self, Error> {
        let mut r = Reader::new(t);
        r.skip(4)?;
        let axis_count = r.u16()? as usize;
        let shared_count = r.u16()? as usize;
        let shared_off = r.u32()? as usize;
        let glyph_count = r.u16()? as usize;
        let flags = r.u16()?;
        let data_off = r.u32()? as usize;
        let mut sr = Reader::at(t, shared_off);
        let mut shared = Vec::with_capacity(shared_count);
        for _ in 0..shared_count {
            let mut p = Vec::with_capacity(axis_count);
            for _ in 0..axis_count {
                p.push(f2dot14(sr.u16()?));
            }
            shared.push(p);
        }
        Ok(Self {
            t,
            axis_count,
            shared,
            data_off,
            long_offsets: flags & 1 != 0,
            glyph_count,
        })
    }

    fn glyph_data(&self, gid: usize) -> Option<&'a [u8]> {
        if gid >= self.glyph_count {
            return None;
        }
        let (a, b) = if self.long_offsets {
            (
                be32(self.t, 20 + gid * 4)? as usize,
                be32(self.t, 24 + gid * 4)? as usize,
            )
        } else {
            (
                be16(self.t, 20 + gid * 2)? as usize * 2,
                be16(self.t, 22 + gid * 2)? as usize * 2,
            )
        };
        if b <= a {
            return None;
        }
        self.t.get(self.data_off + a..self.data_off + b)
    }

    /// Soma os deltas de um glifo com `n` pontos (contorno + 4 fantasmas).
    /// `contours` (fins de contorno) e as coordenadas originais servem para
    /// o IUP; glifos compostos passam `None`.
    fn deltas(
        &self,
        gid: usize,
        n: usize,
        coords: &[f32],
        outline: Option<(&[u16], &[i32], &[i32])>,
    ) -> Result<(Vec<f32>, Vec<f32>), Error> {
        let mut dx = vec![0f32; n];
        let mut dy = vec![0f32; n];
        let Some(d) = self.glyph_data(gid) else {
            return Ok((dx, dy));
        };
        let mut r = Reader::new(d);
        let tc = r.u16()?;
        let count = (tc & 0x0fff) as usize;
        let mut ser = Reader::at(d, r.u16()? as usize);
        let shared_pts = if tc & 0x8000 != 0 {
            read_points(&mut ser)?
        } else {
            None
        };
        let ac = self.axis_count;
        for _ in 0..count {
            let size = r.u16()? as usize;
            let idx = r.u16()?;
            let peak: Vec<f32> = if idx & 0x8000 != 0 {
                (0..ac)
                    .map(|_| r.u16().map(f2dot14))
                    .collect::<Result<_, _>>()?
            } else {
                self.shared
                    .get((idx & 0x0fff) as usize)
                    .cloned()
                    .ok_or(Error::Invalid("tupla compartilhada inexistente"))?
            };
            let inter = if idx & 0x4000 != 0 {
                let a: Vec<f32> = (0..ac)
                    .map(|_| r.u16().map(f2dot14))
                    .collect::<Result<_, _>>()?;
                let b: Vec<f32> = (0..ac)
                    .map(|_| r.u16().map(f2dot14))
                    .collect::<Result<_, _>>()?;
                Some((a, b))
            } else {
                None
            };
            let body = ser.take(size)?;
            let s = scalar(
                coords,
                &peak,
                inter.as_ref().map(|(a, b)| (a.as_slice(), b.as_slice())),
            );
            if s == 0.0 {
                continue;
            }
            let mut br = Reader::new(body);
            let pts = if idx & 0x2000 != 0 {
                read_points(&mut br)?
            } else {
                shared_pts.clone()
            };
            match pts {
                None => {
                    let x = read_deltas(&mut br, n)?;
                    let y = read_deltas(&mut br, n)?;
                    for i in 0..n {
                        dx[i] += x[i] * s;
                        dy[i] += y[i] * s;
                    }
                }
                Some(pts) => {
                    let x = read_deltas(&mut br, pts.len())?;
                    let y = read_deltas(&mut br, pts.len())?;
                    let mut tx = vec![0f32; n];
                    let mut ty = vec![0f32; n];
                    let mut touched = vec![false; n];
                    for (k, &p) in pts.iter().enumerate() {
                        if let Some(t) = touched.get_mut(p as usize) {
                            *t = true;
                            tx[p as usize] += x[k];
                            ty[p as usize] += y[k];
                        }
                    }
                    if let Some((ends, xs, ys)) = outline {
                        let mut start = 0usize;
                        for &e in ends {
                            let e = e as usize;
                            if e >= xs.len() || e < start {
                                break;
                            }
                            iup_contour(&mut tx, &mut ty, &touched, xs, ys, start, e);
                            start = e + 1;
                        }
                    }
                    for i in 0..n {
                        dx[i] += tx[i] * s;
                        dy[i] += ty[i] * s;
                    }
                }
            }
        }
        Ok((dx, dy))
    }
}

fn round(v: f32) -> i32 {
    (v + 0.5).floor() as i32
}

/// Glifo já instanciado (antes da escrita).
enum Inst {
    Empty,
    Simple(Simple),
    Composite(Vec<Component>, Vec<u8>),
}

/// Gera uma fonte estática nas coordenadas pedidas (`(tag, valor)` no
/// espaço do usuário, por exemplo `(*b"wght", 700.0)`). Só TrueType com
/// `gvar`; fontes CFF2 não são suportadas.
pub fn instance(data: &[u8], coords: &[([u8; 4], f32)]) -> Result<Vec<u8>, Error> {
    let s = Sfnt::parse(data)?;
    let need = |t: &[u8; 4]| s.table(t).ok_or(Error::Unsupported("tabela ausente"));
    let fvar = need(b"fvar")?;
    let gvar_t = need(b"gvar")?;
    let glyf_t = need(b"glyf")?;
    let loca_t = need(b"loca")?;
    let head = need(b"head")?;
    let hhea = need(b"hhea")?;
    let hmtx = need(b"hmtx")?;
    let maxp = need(b"maxp")?;
    let axes = parse_fvar(fvar)?;
    let avar = match s.table(b"avar") {
        Some(t) => parse_avar(t, axes.len())?,
        None => Vec::new(),
    };
    let norm = normalize(&axes, &avar, coords);
    let gvar = Gvar::parse(gvar_t)?;
    if gvar.axis_count != axes.len() {
        return Err(Error::Invalid("gvar e fvar com eixos diferentes"));
    }

    let num_glyphs = be16(maxp, 4).ok_or(Error::Truncated)? as usize;
    let long_loca = be16(head, 50).ok_or(Error::Truncated)? != 0;
    let n_hm = (be16(hhea, 34).ok_or(Error::Truncated)? as usize).clamp(1, num_glyphs.max(1));
    let loca = |i: usize| -> Option<usize> {
        if long_loca {
            be32(loca_t, i * 4).map(|v| v as usize)
        } else {
            be16(loca_t, i * 2).map(|v| v as usize * 2)
        }
    };
    let metric = |i: usize| -> (i32, i32) {
        let adv_i = i.min(n_hm - 1);
        let adv = be16(hmtx, adv_i * 4).unwrap_or(0) as i32;
        let lsb = if i < n_hm {
            be16(hmtx, i * 4 + 2)
        } else {
            be16(hmtx, n_hm * 4 + (i - n_hm) * 2)
        }
        .unwrap_or(0) as i16 as i32;
        (adv, lsb)
    };

    let mut glyphs: Vec<Inst> = Vec::with_capacity(num_glyphs);
    let mut metrics: Vec<(i32, f32)> = Vec::with_capacity(num_glyphs); // (avanço, x do pp1)
    for gid in 0..num_glyphs {
        let (a, b) = (
            loca(gid).ok_or(Error::Truncated)?,
            loca(gid + 1).ok_or(Error::Truncated)?,
        );
        let g = if b > a {
            glyf_t.get(a..b).ok_or(Error::Truncated)?
        } else {
            &[][..]
        };
        let (adv, lsb) = metric(gid);
        if g.len() < 10 {
            let (dx, _) = gvar.deltas(gid, 4, &norm, None)?;
            let pp1 = -lsb as f32 + dx[0];
            let pp2 = (adv - lsb) as f32 + dx[1];
            metrics.push((round(pp2 - pp1).max(0), pp1));
            glyphs.push(Inst::Empty);
            continue;
        }
        let nc = be16(g, 0).unwrap_or(0) as i16;
        let x_min = be16(g, 2).unwrap_or(0) as i16 as i32;
        let pp1x = x_min - lsb;
        let pp2x = pp1x + adv;
        if nc >= 0 {
            let mut sg = Simple::parse(g)?;
            let n = sg.xs.len();
            let (dx, dy) = gvar.deltas(gid, n + 4, &norm, Some((&sg.end_pts, &sg.xs, &sg.ys)))?;
            for i in 0..n {
                sg.xs[i] = round(sg.xs[i] as f32 + dx[i]);
                sg.ys[i] = round(sg.ys[i] as f32 + dy[i]);
            }
            let p1 = pp1x as f32 + dx[n];
            let p2 = pp2x as f32 + dx[n + 1];
            metrics.push((round(p2 - p1).max(0), p1));
            glyphs.push(Inst::Simple(sg));
        } else {
            let mut r = Reader::at(g, 10);
            let (mut comps, instr) = glyf::parse_components(&mut r)?;
            let n = comps.len();
            let (dx, dy) = gvar.deltas(gid, n + 4, &norm, None)?;
            for (i, c) in comps.iter_mut().enumerate() {
                if c.flags & glyf::ARGS_XY != 0 {
                    c.arg1 = round(c.arg1 as f32 + dx[i]);
                    c.arg2 = round(c.arg2 as f32 + dy[i]);
                }
            }
            let p1 = pp1x as f32 + dx[n];
            let p2 = pp2x as f32 + dx[n + 1];
            metrics.push((round(p2 - p1).max(0), p1));
            glyphs.push(Inst::Composite(comps, instr));
        }
    }

    // Caixas: simples direto; compostos pela união dos componentes.
    let mut boxes: Vec<Option<[i32; 4]>> = vec![None; num_glyphs];
    for gid in 0..num_glyphs {
        composite_box(gid, &glyphs, &mut boxes, 0);
    }

    let mut glyf_out = Vec::with_capacity(glyf_t.len());
    let mut loca_out = Vec::with_capacity((num_glyphs + 1) * 4);
    let mut hmtx_out = Vec::with_capacity(num_glyphs * 4);
    let mut max_adv = 0;
    for gid in 0..num_glyphs {
        loca_out.extend_from_slice(&(glyf_out.len() as u32).to_be_bytes());
        let bbox = boxes[gid].unwrap_or([0; 4]);
        match &glyphs[gid] {
            Inst::Empty => {}
            Inst::Simple(sg) => sg.encode(Some(bbox), &mut glyf_out),
            Inst::Composite(c, i) => glyf::encode_composite(bbox, c, i, &mut glyf_out),
        }
        while glyf_out.len() % 4 != 0 {
            glyf_out.push(0);
        }
        let (adv, pp1) = metrics[gid];
        let lsb = match glyphs[gid] {
            Inst::Empty => 0,
            _ => bbox[0] - round(pp1),
        };
        max_adv = max_adv.max(adv);
        hmtx_out.extend_from_slice(&(adv.clamp(0, 0xffff) as u16).to_be_bytes());
        hmtx_out.extend_from_slice(&glyf::clamp16(lsb).to_be_bytes());
    }
    loca_out.extend_from_slice(&(glyf_out.len() as u32).to_be_bytes());

    let mut head = head.to_vec();
    if head.len() >= 52 {
        head[50..52].copy_from_slice(&1u16.to_be_bytes());
    }
    let mut hhea = hhea.to_vec();
    if hhea.len() >= 36 {
        hhea[10..12].copy_from_slice(&(max_adv.clamp(0, 0xffff) as u16).to_be_bytes());
        hhea[34..36].copy_from_slice(&(num_glyphs as u16).to_be_bytes());
    }
    let wght = coords.iter().find(|c| &c.0 == b"wght").map(|c| c.1);
    let drop: [&[u8; 4]; 11] = [
        b"fvar", b"gvar", b"avar", b"HVAR", b"MVAR", b"STAT", b"cvar", b"VVAR", b"hdmx", b"LTSH",
        b"VDMX",
    ];
    let mut tables = Vec::with_capacity(s.tables.len());
    for &(tag, off, len) in &s.tables {
        if drop.contains(&&tag) {
            continue;
        }
        let body = match &tag {
            b"glyf" => std::mem::take(&mut glyf_out),
            b"loca" => std::mem::take(&mut loca_out),
            b"hmtx" => std::mem::take(&mut hmtx_out),
            b"head" => std::mem::take(&mut head),
            b"hhea" => std::mem::take(&mut hhea),
            b"OS/2" => {
                let mut t = data[off..off + len].to_vec();
                if let (Some(w), true) = (wght, t.len() >= 6) {
                    t[4..6].copy_from_slice(&(w.round().clamp(1.0, 1000.0) as u16).to_be_bytes());
                }
                t
            }
            _ => data[off..off + len].to_vec(),
        };
        tables.push((tag, body));
    }
    Ok(sfnt::build(s.flavor, tables))
}

fn composite_box(
    gid: usize,
    glyphs: &[Inst],
    boxes: &mut [Option<[i32; 4]>],
    depth: u32,
) -> [i32; 4] {
    if let Some(b) = boxes[gid] {
        return b;
    }
    let b = match &glyphs[gid] {
        Inst::Empty => [0; 4],
        Inst::Simple(s) => s.bbox(),
        Inst::Composite(comps, _) => {
            let mut acc: Option<[f32; 4]> = None;
            for c in comps {
                let cg = c.glyph as usize;
                if cg >= glyphs.len() || depth > 8 || cg == gid {
                    continue;
                }
                let cb = composite_box(cg, glyphs, boxes, depth + 1);
                if cb == [0; 4] && matches!(glyphs[cg], Inst::Empty) {
                    continue;
                }
                let m = c.matrix();
                let (ox, oy) = if c.flags & glyf::ARGS_XY != 0 {
                    (c.arg1 as f32, c.arg2 as f32)
                } else {
                    (0.0, 0.0)
                };
                for (x, y) in [
                    (cb[0], cb[1]),
                    (cb[2], cb[1]),
                    (cb[0], cb[3]),
                    (cb[2], cb[3]),
                ] {
                    let (x, y) = (x as f32, y as f32);
                    let tx = m[0] * x + m[2] * y + ox;
                    let ty = m[1] * x + m[3] * y + oy;
                    let a = acc.get_or_insert([tx, ty, tx, ty]);
                    a[0] = a[0].min(tx);
                    a[1] = a[1].min(ty);
                    a[2] = a[2].max(tx);
                    a[3] = a[3].max(ty);
                }
            }
            acc.map_or([0; 4], |a| {
                [
                    a[0].floor() as i32,
                    a[1].floor() as i32,
                    a[2].ceil() as i32,
                    a[3].ceil() as i32,
                ]
            })
        }
    };
    boxes[gid] = Some(b);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuple_scalars() {
        assert_eq!(scalar(&[0.5], &[1.0], None), 0.5);
        assert_eq!(scalar(&[1.0], &[1.0], None), 1.0);
        assert_eq!(scalar(&[-0.5], &[1.0], None), 0.0);
        assert_eq!(scalar(&[0.0], &[1.0], None), 0.0);
        // Região intermediária 0..0.5..1 em 0.75 → 0.5.
        let (a, b) = ([0.0f32], [1.0f32]);
        assert_eq!(scalar(&[0.75], &[0.5], Some((&a, &b))), 0.5);
        // Eixo sem pico não restringe.
        assert_eq!(scalar(&[0.3, 1.0], &[0.0, 1.0], None), 1.0);
    }

    #[test]
    fn normalization_with_avar() {
        let axes = [Axis {
            tag: *b"wght",
            min: 100.0,
            default: 400.0,
            max: 900.0,
        }];
        let n = normalize(&axes, &[], &[(*b"wght", 650.0)]);
        assert_eq!(n, vec![0.5]);
        let n = normalize(&axes, &[], &[(*b"wght", 250.0)]);
        assert_eq!(n, vec![-0.5]);
        let avar = vec![vec![(-1.0, -1.0), (0.0, 0.0), (0.5, 0.8), (1.0, 1.0)]];
        let n = normalize(&axes, &avar, &[(*b"wght", 650.0)]);
        assert!((n[0] - 0.8).abs() < 1e-4);
        let n = normalize(&axes, &avar, &[(*b"wght", 775.0)]);
        assert!((n[0] - 0.9).abs() < 1e-3);
    }

    #[test]
    fn packed_points_and_deltas() {
        // 3 pontos: 2, 5, 6 (deltas 2, 3, 1 em bytes).
        let mut r = Reader::new(&[3, 0x02, 2, 3, 1]);
        assert_eq!(read_points(&mut r).unwrap(), Some(vec![2, 5, 6]));
        assert_eq!(read_points(&mut Reader::new(&[0])).unwrap(), None);
        // 2 zeros, depois 2 bytes (-1, 5), depois uma palavra 300.
        let mut r = Reader::new(&[0x81, 0x01, 0xff, 0x05, 0x40, 0x01, 0x2c]);
        assert_eq!(
            read_deltas(&mut r, 5).unwrap(),
            vec![0.0, 0.0, -1.0, 5.0, 300.0]
        );
    }

    #[test]
    fn iup_interpolates_between_touched() {
        // Quadrado 0..100 com dois pontos tocados: (0,0)→+10 e (100,0)→+30.
        let xs = [0, 50, 100, 100, 0];
        let ys = [0, 0, 0, 100, 100];
        let mut dx = [10.0, 0.0, 30.0, 0.0, 0.0];
        let mut dy = [0.0; 5];
        let touched = [true, false, true, false, false];
        iup_contour(&mut dx, &mut dy, &touched, &xs, &ys, 0, 4);
        assert_eq!(dx[1], 20.0);
        assert_eq!(dx[3], 30.0);
        assert_eq!(dx[4], 10.0);
    }
}
