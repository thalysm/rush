//! CFF (Compact Font Format): nomes, CIDs, codificação e contornos.

use std::collections::HashMap;
use std::ops::Range;

use rush_canvas::Path;
use rush_gfx::Affine;

use super::charstring::Type2;
use super::encoding;

type Index = Vec<Range<usize>>;

struct Private {
    subrs: Index,
}

pub struct Cff {
    data: Vec<u8>,
    global: Index,
    glyphs: Index,
    /// SID (ou CID) de cada glifo.
    charset: Vec<u16>,
    strings: Index,
    pub cid: bool,
    /// Código → glifo da codificação embutida.
    codes: HashMap<u8, u16>,
    std_encoding: bool,
    names: HashMap<String, u16>,
    cids: HashMap<u16, u16>,
    privs: Vec<(Private, Affine)>,
    select: Vec<u8>,
}

fn u16be(d: &[u8], at: usize) -> Option<usize> {
    Some((*d.get(at)? as usize) << 8 | *d.get(at + 1)? as usize)
}

/// INDEX: os trechos e onde ele acaba.
fn index(d: &[u8], at: usize) -> Option<(Index, usize)> {
    let n = u16be(d, at)?;
    if n == 0 {
        return Some((Vec::new(), at + 2));
    }
    let sz = *d.get(at + 2)? as usize;
    if !(1..=4).contains(&sz) {
        return None;
    }
    let base = at + 3 + (n + 1) * sz - 1;
    let off = |i: usize| -> Option<usize> {
        let s = d.get(at + 3 + i * sz..at + 3 + (i + 1) * sz)?;
        Some(base + s.iter().fold(0, |v, b| v << 8 | *b as usize))
    };
    let mut v = Vec::with_capacity(n);
    let mut a = off(0)?;
    for i in 1..=n {
        let b = off(i)?;
        let (from, to) = (a.min(d.len()), b.min(d.len()));
        v.push(from..to.max(from));
        a = b;
    }
    Some((v, a.min(d.len())))
}

type Top = HashMap<u16, Vec<f64>>;

fn dict(d: &[u8]) -> Top {
    let mut out = Top::new();
    let mut st = Vec::new();
    let mut i = 0;
    while let Some(&b) = d.get(i) {
        i += 1;
        let g = |k: usize| d.get(k).copied().unwrap_or(0);
        match b {
            0..=21 => {
                let op = if b == 12 {
                    i += 1;
                    1200 + g(i - 1) as u16
                } else {
                    b as u16
                };
                out.insert(op, std::mem::take(&mut st));
            }
            28 => {
                st.push(i16::from_be_bytes([g(i), g(i + 1)]) as f64);
                i += 2;
            }
            29 => {
                st.push(i32::from_be_bytes([g(i), g(i + 1), g(i + 2), g(i + 3)]) as f64);
                i += 4;
            }
            30 => {
                let mut s = String::new();
                'num: while let Some(&b) = d.get(i) {
                    i += 1;
                    for n in [b >> 4, b & 15] {
                        match n {
                            0..=9 => s.push((b'0' + n) as char),
                            10 => s.push('.'),
                            11 => s.push('E'),
                            12 => s.push_str("E-"),
                            14 => s.push('-'),
                            _ => break 'num,
                        }
                    }
                }
                st.push(s.parse().unwrap_or(0.0));
            }
            32..=246 => st.push(b as f64 - 139.0),
            247..=250 => {
                st.push((b as f64 - 247.0) * 256.0 + g(i) as f64 + 108.0);
                i += 1;
            }
            251..=254 => {
                st.push(-(b as f64 - 251.0) * 256.0 - g(i) as f64 - 108.0);
                i += 1;
            }
            _ => {}
        }
        if st.len() > 513 {
            break;
        }
    }
    out
}

fn matrix(t: &Top) -> Option<Affine> {
    let m: Vec<f32> = t.get(&1207)?.iter().map(|v| *v as f32).collect();
    let [a, b, c, d, e, f] = m[..] else {
        return None;
    };
    (a * d - b * c != 0.0).then(|| Affine::new(a, b, c, d, e, f))
}

const UNITS: Affine = Affine::new(0.001, 0.0, 0.0, 0.001, 0.0, 0.0);

impl Cff {
    pub fn new(data: Vec<u8>) -> Option<Cff> {
        let d = &data[..];
        let hdr = *d.get(2)? as usize;
        let (_, at) = index(d, hdr)?;
        let (tops, at) = index(d, at)?;
        let (strings, at) = index(d, at)?;
        let (global, _) = index(d, at)?;
        let top = dict(&d[tops.first()?.clone()]);
        let int = |t: &Top, k: u16, i: usize| {
            t.get(&k)
                .and_then(|v| v.get(i))
                .map(|v| v.max(0.0) as usize)
        };
        let (glyphs, _) = index(d, int(&top, 17, 0)?)?;
        let n = glyphs.len();
        if n == 0 {
            return None;
        }
        let cid = top.contains_key(&1230);
        let private = |t: &Top| -> Private {
            let find = || {
                let (len, at) = (int(t, 18, 0)?, int(t, 18, 1)?);
                let p = dict(d.get(at..at.checked_add(len)?.min(d.len()))?);
                let subrs = int(&p, 19, 0)?;
                Some(index(d, at + subrs)?.0)
            };
            Private {
                subrs: find().unwrap_or_default(),
            }
        };
        let outer = matrix(&top);
        let mut privs = Vec::new();
        let mut select = Vec::new();
        if cid {
            let (fds, _) = index(d, int(&top, 1236, 0)?)?;
            for r in fds.iter().take(256) {
                let t = dict(&d[r.clone()]);
                // A matriz pode estar em cima, embaixo ou dividida.
                let m = match (outer, matrix(&t)) {
                    (Some(o), Some(i)) => o.then(&i),
                    (Some(m), None) | (None, Some(m)) => m,
                    _ => UNITS,
                };
                privs.push((private(&t), m));
            }
            select = fd_select(d, int(&top, 1237, 0)?, n)?;
        } else {
            privs.push((private(&top), outer.unwrap_or(UNITS)));
        }
        let charset = charset(d, int(&top, 15, 0).unwrap_or(0), n, cid);
        let mut f = Cff {
            global,
            glyphs,
            strings,
            cid,
            codes: HashMap::new(),
            std_encoding: false,
            names: HashMap::new(),
            cids: HashMap::new(),
            privs,
            select,
            charset,
            data: Vec::new(),
        };
        if cid {
            f.cids = f
                .charset
                .iter()
                .enumerate()
                .rev()
                .map(|(g, c)| (*c, g as u16))
                .collect();
        } else {
            let at = int(&top, 16, 0).unwrap_or(0);
            if at > 1 {
                f.codes = codes(d, at, &f.charset).unwrap_or_default();
            } else {
                f.std_encoding = true;
            }
            f.data = data;
            f.names = (0..n)
                .rev()
                .filter_map(|g| Some((f.name(g as u16)?, g as u16)))
                .collect();
            return Some(f);
        }
        f.data = data;
        Some(f)
    }

    /// Nome do glifo (fontes sem CID).
    pub fn name(&self, g: u16) -> Option<String> {
        let sid = *self.charset.get(g as usize)? as usize;
        if self.cid {
            return None;
        }
        let std = encoding::cff_strings();
        if sid < std.len() {
            return Some(std[sid].to_owned());
        }
        let r = self.strings.get(sid - std.len())?;
        Some(String::from_utf8_lossy(&self.data[r.clone()]).into_owned())
    }

    pub fn by_name(&self, n: &str) -> Option<u16> {
        self.names.get(n).copied()
    }

    pub fn by_cid(&self, c: u16) -> Option<u16> {
        if self.cid {
            self.cids.get(&c).copied()
        } else {
            ((c as usize) < self.glyphs.len()).then_some(c)
        }
    }

    /// Glifo de um código pela codificação embutida.
    pub fn by_code(&self, c: u8) -> Option<u16> {
        if self.std_encoding {
            self.by_name(encoding::standard().get(c as usize)?)
        } else {
            self.codes.get(&c).copied()
        }
    }

    pub fn glyphs(&self) -> usize {
        self.glyphs.len()
    }

    /// Contorno em unidades do em (1 = corpo da fonte).
    pub fn outline(&self, g: u16) -> Path {
        self.outline_at(g, 0)
    }

    fn outline_at(&self, g: u16, depth: u32) -> Path {
        let mut out = Path::new();
        let Some(r) = self.glyphs.get(g as usize) else {
            return out;
        };
        let fd = self.select.get(g as usize).copied().unwrap_or(0) as usize;
        let Some((p, m)) = self.privs.get(fd).or(self.privs.first()) else {
            return out;
        };
        let d = &self.data[..];
        let (global, local) = (slices(d, &self.global), slices(d, &p.subrs));
        let mut t = Type2::new(&global, &local);
        t.run(&d[r.clone()]);
        out.add_path(&t.pen.path, Some(*m));
        if let (Some((dx, dy, b, a)), 0) = (t.seac, depth) {
            let std = encoding::standard();
            for (c, x, y) in [(b, 0.0, 0.0), (a, dx, dy)] {
                if let Some(g) = self.by_name(std[c as usize]) {
                    let (ox, oy) = (m.a * x + m.c * y, m.b * x + m.d * y);
                    out.add_path(&self.outline_at(g, 1), Some(Affine::translate(ox, oy)));
                }
            }
        }
        out
    }
}

fn slices<'a>(d: &'a [u8], i: &Index) -> Vec<&'a [u8]> {
    i.iter().map(|r| &d[r.clone()]).collect()
}

fn charset(d: &[u8], at: usize, n: usize, cid: bool) -> Vec<u16> {
    let mut v = vec![0u16];
    if at <= 2 && !cid {
        if at == 0 {
            v.extend(1..229);
        } else {
            let std = encoding::cff_strings();
            v = encoding::cff_charset(at)
                .iter()
                .map(|n| std.iter().position(|s| s == n).unwrap_or(0) as u16)
                .collect();
        }
        v.truncate(n);
        return v;
    }
    if at <= 2 {
        return (0..n.min(65536)).map(|i| i as u16).collect();
    }
    let fmt = d.get(at).copied().unwrap_or(9);
    let mut p = at + 1;
    while v.len() < n {
        let Some(first) = u16be(d, p) else { break };
        p += 2;
        let left = match fmt {
            0 => 0,
            1 => {
                p += 1;
                d.get(p - 1).copied().unwrap_or(0) as usize
            }
            2 => {
                p += 2;
                u16be(d, p - 2).unwrap_or(0)
            }
            _ => break,
        };
        for i in 0..=left {
            if v.len() < n {
                v.push((first + i) as u16);
            }
        }
    }
    v
}

fn codes(d: &[u8], at: usize, charset: &[u16]) -> Option<HashMap<u8, u16>> {
    let fmt = *d.get(at)?;
    let n = *d.get(at + 1)? as usize;
    let mut p = at + 2;
    let mut m = HashMap::new();
    let mut g = 1u16;
    if fmt & 127 == 0 {
        for c in d.get(p..p + n)? {
            m.insert(*c, g);
            g += 1;
        }
        p += n;
    } else {
        for r in d.get(p..p + 2 * n)?.chunks_exact(2) {
            for i in 0..=r[1] as u16 {
                m.insert((r[0] as u16 + i) as u8, g);
                g += 1;
            }
        }
        p += 2 * n;
    }
    if fmt & 128 != 0 {
        let k = *d.get(p)? as usize;
        for r in d.get(p + 1..p + 1 + 3 * k)?.chunks_exact(3) {
            let sid = u16::from_be_bytes([r[1], r[2]]);
            if let Some(g) = charset.iter().position(|s| *s == sid) {
                m.insert(r[0], g as u16);
            }
        }
    }
    Some(m)
}

fn fd_select(d: &[u8], at: usize, n: usize) -> Option<Vec<u8>> {
    match *d.get(at)? {
        0 => Some(d.get(at + 1..at + 1 + n)?.to_vec()),
        3 => {
            let k = u16be(d, at + 1)?;
            let mut v = vec![0; n];
            for i in 0..k {
                let p = at + 3 + i * 3;
                let (a, fd, b) = (u16be(d, p)?, *d.get(p + 2)?, u16be(d, p + 3)?);
                v[a.min(n)..b.clamp(a.min(n), n)].fill(fd);
            }
            Some(v)
        }
        _ => None,
    }
}
