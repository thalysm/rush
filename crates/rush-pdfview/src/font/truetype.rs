//! TrueType e o invólucro SFNT, tolerante ao que os geradores de PDF
//! deixam de fora (`cmap`, `post`, `OS/2`...).

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use rush_canvas::Path;
use rush_gfx::Affine;

use super::encoding;

pub struct Sfnt {
    data: Rc<Vec<u8>>,
    tables: HashMap<[u8; 4], Range<usize>>,
    units: f32,
    long_loca: bool,
    hmetrics: usize,
    glyphs: usize,
    cmaps: Vec<(u16, u16, usize)>,
    post: HashMap<String, u16>,
}

fn u16at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([
        *d.get(at)?,
        *d.get(at.checked_add(1)?)?,
    ]))
}

fn i16at(d: &[u8], at: usize) -> Option<i16> {
    u16at(d, at).map(|v| v as i16)
}

fn u32at(d: &[u8], at: usize) -> Option<usize> {
    Some((u16at(d, at)? as usize) << 16 | u16at(d, at.checked_add(2)?)? as usize)
}

impl Sfnt {
    /// `face`: índice dentro de uma coleção (`ttcf`).
    pub fn new(data: Rc<Vec<u8>>, face: u32) -> Option<Sfnt> {
        let d = &data[..];
        let base = if d.starts_with(b"ttcf") {
            let n = u32at(d, 8)?;
            u32at(d, 12 + 4 * (face as usize).min(n.checked_sub(1)?))?
        } else {
            0
        };
        let n = u16at(d, base.checked_add(4)?)? as usize;
        let mut tables = HashMap::new();
        for i in 0..n.min(256) {
            let Some(e) = d.get(base + 12 + i * 16..base + 28 + i * 16) else {
                break;
            };
            let (at, len) = (u32at(e, 8)?, u32at(e, 12)?);
            let from = at.min(d.len());
            tables.insert(
                [e[0], e[1], e[2], e[3]],
                from..from.saturating_add(len).min(d.len()),
            );
        }
        let mut f = Sfnt {
            tables,
            units: 1000.0,
            long_loca: false,
            hmetrics: 0,
            glyphs: 0,
            cmaps: Vec::new(),
            post: HashMap::new(),
            data: Rc::clone(&data),
        };
        if let Some(h) = f.table(b"head") {
            let u = u16at(h, 18).unwrap_or(0);
            let long = u16at(h, 50) == Some(1);
            f.units = if u == 0 { 1000.0 } else { u as f32 };
            f.long_loca = long;
        }
        f.hmetrics = f.table(b"hhea").and_then(|h| u16at(h, 34)).unwrap_or(0) as usize;
        f.glyphs = f.table(b"maxp").and_then(|h| u16at(h, 4)).unwrap_or(0) as usize;
        let loca = f.table(b"loca").map_or(0, <[u8]>::len) / if f.long_loca { 4 } else { 2 };
        if f.glyphs == 0 {
            f.glyphs = loca.saturating_sub(1);
        }
        let cmaps = |c: &[u8]| -> Option<Vec<(u16, u16, usize)>> {
            let n = u16at(c, 2)?;
            (0..n.min(64) as usize)
                .map(|i| {
                    Some((
                        u16at(c, 4 + i * 8)?,
                        u16at(c, 6 + i * 8)?,
                        u32at(c, 8 + i * 8)?,
                    ))
                })
                .collect()
        };
        f.cmaps = f.table(b"cmap").and_then(cmaps).unwrap_or_default();
        f.post = f.table(b"post").and_then(post).unwrap_or_default();
        (f.has_glyf() || f.table(b"CFF ").is_some()).then_some(f)
    }

    pub fn table(&self, t: &[u8; 4]) -> Option<&[u8]> {
        self.data.get(self.tables.get(t)?.clone())
    }

    pub fn has_glyf(&self) -> bool {
        self.tables.contains_key(b"glyf") && self.tables.contains_key(b"loca")
    }

    pub fn glyphs(&self) -> usize {
        self.glyphs
    }

    pub fn has_cmap(&self, p: u16, e: u16) -> bool {
        self.cmaps.iter().any(|c| (c.0, c.1) == (p, e))
    }

    /// Glifo de `c` na tabela (plataforma, codificação).
    pub fn lookup(&self, p: u16, e: u16, c: u32) -> Option<u16> {
        let at = self.cmaps.iter().find(|m| (m.0, m.1) == (p, e))?.2;
        cmap(self.table(b"cmap")?.get(at..)?, c).filter(|g| *g != 0)
    }

    /// Glifo de um caractere Unicode.
    pub fn unicode(&self, c: char) -> Option<u16> {
        let c = c as u32;
        [
            (3, 10),
            (0, 6),
            (0, 4),
            (3, 1),
            (0, 3),
            (0, 2),
            (0, 1),
            (0, 0),
        ]
        .iter()
        .find_map(|(p, e)| self.lookup(*p, *e, c))
    }

    /// Glifo de um código, por qualquer tabela (fontes simbólicas).
    pub fn symbolic(&self, c: u8) -> Option<u16> {
        let c = c as u32;
        self.lookup(3, 0, c)
            .or_else(|| self.lookup(3, 0, 0xf000 + c))
            .or_else(|| self.lookup(3, 0, 0xf100 + c))
            .or_else(|| self.lookup(1, 0, c))
    }

    pub fn by_name(&self, n: &str) -> Option<u16> {
        self.post.get(n).copied()
    }

    /// Avanço em unidades do em.
    pub fn advance(&self, g: u16) -> Option<f32> {
        let i = (g as usize).min(self.hmetrics.checked_sub(1)?);
        Some(u16at(self.table(b"hmtx")?, i * 4)? as f32 / self.units)
    }

    pub fn outline(&self, g: u16) -> Path {
        let mut out = Path::new();
        let mut left = 64;
        self.glyph(
            g,
            Affine::scale(1.0 / self.units, 1.0 / self.units),
            &mut out,
            0,
            &mut left,
        );
        out
    }

    fn glyph(&self, g: u16, m: Affine, out: &mut Path, depth: u32, left: &mut u32) -> Option<()> {
        *left = left.checked_sub(1)?;
        if depth > 6 {
            return None;
        }
        let loca = self.table(b"loca")?;
        let i = g as usize;
        let (a, b) = if self.long_loca {
            (u32at(loca, i * 4)?, u32at(loca, i * 4 + 4)?)
        } else {
            (
                u16at(loca, i * 2)? as usize * 2,
                u16at(loca, i * 2 + 2)? as usize * 2,
            )
        };
        if b <= a {
            return None;
        }
        let glyf = self.table(b"glyf")?;
        let d = glyf.get(a..b.min(glyf.len()))?;
        let n = i16at(d, 0)?;
        if n >= 0 {
            return simple(d, n as usize, &m, out);
        }
        let mut p = 10;
        loop {
            let flags = u16at(d, p)?;
            let sub = u16at(d, p + 2)?;
            p += 4;
            let (dx, dy);
            if flags & 1 != 0 {
                (dx, dy) = (i16at(d, p)? as f32, i16at(d, p + 2)? as f32);
                p += 4;
            } else {
                (dx, dy) = (*d.get(p)? as i8 as f32, *d.get(p + 1)? as i8 as f32);
                p += 2;
            }
            let f = |p: &mut usize| -> Option<f32> {
                *p += 2;
                Some(i16at(d, *p - 2)? as f32 / 16384.0)
            };
            let mut k = Affine::IDENTITY;
            if flags & 8 != 0 {
                k.a = f(&mut p)?;
                k.d = k.a;
            } else if flags & 0x40 != 0 {
                k.a = f(&mut p)?;
                k.d = f(&mut p)?;
            } else if flags & 0x80 != 0 {
                k.a = f(&mut p)?;
                k.b = f(&mut p)?;
                k.c = f(&mut p)?;
                k.d = f(&mut p)?;
            }
            // Alinhamento por pontos (sem ARGS_ARE_XY) é raríssimo: fica em 0.
            if flags & 2 != 0 {
                (k.e, k.f) = (dx, dy);
            }
            self.glyph(sub, m.then(&k), out, depth + 1, left);
            if flags & 0x20 == 0 {
                return Some(());
            }
        }
    }
}

fn simple(d: &[u8], n: usize, m: &Affine, out: &mut Path) -> Option<()> {
    if n == 0 {
        return Some(());
    }
    let ends: Vec<usize> = (0..n)
        .map(|i| u16at(d, 10 + i * 2).map(usize::from))
        .collect::<Option<_>>()?;
    let count = ends.last()? + 1;
    let mut p = 10 + n * 2;
    p += 2 + u16at(d, p)? as usize;
    let mut flags = Vec::with_capacity(count);
    while flags.len() < count {
        let f = *d.get(p)?;
        p += 1;
        flags.push(f);
        if f & 8 != 0 {
            let r = *d.get(p)?;
            p += 1;
            for _ in 0..r {
                flags.push(f);
            }
        }
    }
    let mut axis = |short: u8, same: u8| -> Option<Vec<f32>> {
        let mut v = 0i32;
        flags[..count]
            .iter()
            .map(|f| {
                if f & short != 0 {
                    let b = *d.get(p)? as i32;
                    p += 1;
                    v += if f & same != 0 { b } else { -b };
                } else if f & same == 0 {
                    v += i16at(d, p)? as i32;
                    p += 2;
                }
                Some(v as f32)
            })
            .collect()
    };
    let xs = axis(2, 16)?;
    let ys = axis(4, 32)?;
    let mut from = 0;
    for end in ends {
        if end < from || end >= count {
            break;
        }
        let k = end - from + 1;
        let pt = |i: usize| {
            let j = from + i % k;
            (m.apply(xs[j], ys[j]), flags[j] & 1 != 0)
        };
        let mid = |a: (f32, f32), b: (f32, f32)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        if k >= 2 {
            // Começa num ponto da curva (ou no meio de dois de controle).
            let s = (0..k).find(|i| pt(*i).1);
            let (start, first) = match s {
                Some(i) => (pt(i).0, i + 1),
                None => (mid(pt(0).0, pt(k - 1).0), 0),
            };
            out.move_to(start.0, start.1);
            let mut ctl: Option<(f32, f32)> = None;
            let total = if s.is_some() { k - 1 } else { k };
            for i in first..first + total {
                let (q, on) = pt(i);
                match (ctl, on) {
                    (None, true) => out.line_to(q.0, q.1),
                    (Some(c), true) => {
                        out.quadratic_to(c.0, c.1, q.0, q.1);
                        ctl = None;
                    }
                    (None, false) => ctl = Some(q),
                    (Some(c), false) => {
                        let h = mid(c, q);
                        out.quadratic_to(c.0, c.1, h.0, h.1);
                        ctl = Some(q);
                    }
                }
            }
            if let Some(c) = ctl {
                out.quadratic_to(c.0, c.1, start.0, start.1);
            }
            out.close();
        }
        from = end + 1;
    }
    Some(())
}

fn cmap(d: &[u8], c: u32) -> Option<u16> {
    match u16at(d, 0)? {
        0 => d
            .get(6 + usize::try_from(c).ok().filter(|c| *c < 256)?)
            .map(|g| *g as u16),
        4 => {
            let c = u16::try_from(c).ok()?;
            let n = u16at(d, 6)? as usize / 2;
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if u16at(d, 14 + mid * 2)? < c {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo >= n {
                return None;
            }
            let start = u16at(d, 16 + n * 2 + lo * 2)?;
            if c < start {
                return None;
            }
            let delta = u16at(d, 16 + n * 4 + lo * 2)?;
            let ro = 16 + n * 6 + lo * 2;
            let off = u16at(d, ro)? as usize;
            if off == 0 {
                return Some(c.wrapping_add(delta));
            }
            let g = u16at(d, ro + off + (c - start) as usize * 2)?;
            (g != 0).then(|| g.wrapping_add(delta))
        }
        6 => {
            let first = u16at(d, 6)? as u32;
            let i = c
                .checked_sub(first)
                .filter(|i| *i < u16at(d, 8).unwrap_or(0) as u32)?;
            u16at(d, 10 + i as usize * 2)
        }
        12 => {
            let n = u32at(d, 12)?.min(1 << 20);
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if (u32at(d, 20 + mid * 12)? as u32) < c {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            let s = u32at(d, 16 + lo * 12)? as u32;
            (lo < n && c >= s)
                .then(|| u32at(d, 24 + lo * 12).map(|g| (g as u32 + (c - s)) as u16))?
        }
        _ => None,
    }
}

/// Nomes da tabela `post` (formato 2; o 1 são os do Macintosh).
fn post(d: &[u8]) -> Option<HashMap<String, u16>> {
    let mac = encoding::mac_glyphs();
    let v = u32at(d, 0)?;
    if v == 0x10000 {
        return Some(
            mac.iter()
                .enumerate()
                .map(|(i, n)| (n.to_string(), i as u16))
                .collect(),
        );
    }
    if v != 0x20000 {
        return None;
    }
    let n = u16at(d, 32)? as usize;
    let mut names = Vec::new();
    let mut p = 34 + n * 2;
    while let Some(l) = d.get(p) {
        let Some(s) = d.get(p + 1..p + 1 + *l as usize) else {
            break;
        };
        names.push(String::from_utf8_lossy(s).into_owned());
        p += 1 + *l as usize;
    }
    let mut m = HashMap::new();
    for g in 0..n {
        let i = u16at(d, 34 + g * 2)? as usize;
        let name = match mac.get(i) {
            Some(n) => n.to_string(),
            None => match names.get(i.wrapping_sub(258)) {
                Some(n) => n.clone(),
                None => continue,
            },
        };
        m.entry(name).or_insert(g as u16);
    }
    Some(m)
}
