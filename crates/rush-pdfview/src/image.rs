//! Imagens: dos bytes do fluxo a pixels RGBA, já reduzidas para perto do
//! tamanho em que vão aparecer (uma página digitalizada a 300 dpi não
//! precisa ocupar 35 MB para virar 800 px de largura).

use std::rc::Rc;

use rush_gfx::Image;

use crate::ccitt;
use crate::color::Space;
use crate::file::File;
use crate::jpeg;
use crate::obj::{Dict, Obj, Stream};

const MAX_SIDE: usize = 1 << 16;
const MAX_PIXELS: usize = 1 << 28;

/// Amostras cruas de uma imagem.
struct Samples {
    w: usize,
    h: usize,
    comps: usize,
    bits: u32,
    data: Vec<u8>,
    /// Espaço que a própria imagem declara (JPEG 2000).
    space: Option<Rc<Space>>,
}

impl Samples {
    /// Linha `y` em inteiros de `bits` bits.
    fn row(&self, y: usize, out: &mut [u32]) {
        let n = self.w * self.comps;
        let stride = (n * self.bits as usize).div_ceil(8);
        let row = self.data.get(y * stride..).unwrap_or(&[]);
        let at = |i: usize| row.get(i).copied().unwrap_or(0) as u32;
        match self.bits {
            8 => {
                let k = row.len().min(n);
                for (o, v) in out.iter_mut().zip(&row[..k]) {
                    *o = *v as u32;
                }
                out[k..n].fill(0);
            }
            16 => (0..n).for_each(|i| out[i] = at(i * 2) << 8 | at(i * 2 + 1)),
            b => {
                let mask = (1 << b) - 1;
                for (i, o) in out[..n].iter_mut().enumerate() {
                    let p = i * b as usize;
                    *o = at(p / 8) >> (8 - b as usize - p % 8) & mask;
                }
            }
        }
    }
}

fn samples(f: &File, s: &Stream, bits: u32, comps: usize) -> Option<Samples> {
    let d = &s.dict;
    let dim = |a, b| {
        f.get2(d, a, b)
            .int()
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0)
    };
    let (mut w, mut h) = (dim("Width", "W"), dim("Height", "H"));
    let (data, rest) = f.decode_until_image(s);
    let Some((name, p)) = rest else {
        if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || w * h > MAX_PIXELS {
            return None;
        }
        return Some(Samples {
            w,
            h,
            comps,
            bits,
            data,
            space: None,
        });
    };
    let p = p.as_deref();
    match &*name {
        "DCTDecode" | "DCT" => {
            let t = p.and_then(|p| p.int("ColorTransform")).map(|v| v != 0);
            let j = jpeg::decode(&data, t)?;
            Some(Samples {
                w: j.w,
                h: j.h,
                comps: j.comps,
                bits: 8,
                data: j.px,
                space: None,
            })
        }
        "CCITTFaxDecode" | "CCF" => {
            let int = |k: &str, or: i64| p.and_then(|p| p.int(k)).unwrap_or(or);
            let flag = |k: &str| {
                p.and_then(|p| p.get(k))
                    .and_then(Obj::bool)
                    .unwrap_or(false)
            };
            let columns = int("Columns", 1728).clamp(1, MAX_SIDE as i64) as usize;
            let rows = int("Rows", 0).clamp(0, MAX_SIDE as i64) as usize;
            let rows = if rows == 0 { h.min(MAX_SIDE) } else { rows };
            let data = ccitt::decode(
                &data,
                &ccitt::Params {
                    k: int("K", 0),
                    columns,
                    rows,
                    align: flag("EncodedByteAlign"),
                    black_is_1: flag("BlackIs1"),
                },
            );
            w = columns;
            if h == 0 {
                h = rows;
            }
            Some(Samples {
                w,
                h,
                comps: 1,
                bits: 1,
                data,
                space: None,
            })
        }
        "JBIG2Decode" => {
            let globals = match p.and_then(|p| p.get("JBIG2Globals")) {
                Some(Obj::Stream(g)) => f.decode(g),
                Some(o) => f.resolve(o).stream().and_then(|g| f.decode(g)),
                None => None,
            };
            let mut data = crate::jbig2::decode(&data, globals.as_deref().unwrap_or(&[]), w, h)?;
            // No JBIG2 o 1 é preto; no PDF, o 0.
            data.iter_mut().for_each(|b| *b = !*b);
            Some(Samples {
                w,
                h,
                comps: 1,
                bits: 1,
                data,
                space: None,
            })
        }
        "JPXDecode" => {
            let j = crate::jpx::decode(&data)?;
            Some(Samples {
                w: j.w,
                h: j.h,
                comps: j.comps,
                bits: 8,
                data: j.px,
                space: Some(Rc::new(match j.comps {
                    1 | 2 => Space::Gray,
                    4 if j.cmyk => Space::Cmyk,
                    _ => Space::Rgb,
                })),
            })
        }
        _ => None,
    }
}

/// Fator inteiro de redução para `n` amostras caberem em ~`target` px.
fn factor(n: usize, target: f32) -> usize {
    if !target.is_finite() || target < 1.0 {
        return n.max(1);
    }
    ((n as f32 / target).floor() as usize).clamp(1, n.max(1))
}

fn decode_array(f: &File, d: &Dict) -> Vec<[f32; 2]> {
    f.nums(&f.get2(d, "Decode", "D"))
        .chunks_exact(2)
        .map(|c| [c[0], c[1]])
        .collect()
}

/// Plano de 8 bits.
pub struct Plane {
    pub w: usize,
    pub h: usize,
    pub a: Vec<u8>,
}

impl Plane {
    fn at(&self, x: usize, y: usize, w: usize, h: usize) -> u8 {
        self.a[(y * self.h / h) * self.w + x * self.w / w]
    }
}

/// Cobertura de um eixo: para cada pixel de destino, as amostras que ele
/// cobre e o peso de cada uma. `at(p)` leva o destino à posição na origem.
fn weights(from: i32, to: i32, n: usize, at: impl Fn(f32) -> f32) -> Vec<(usize, Vec<f32>)> {
    (from..to)
        .map(|p| {
            let (a, b) = (at(p as f32), at(p as f32 + 1.0));
            let (a, b) = (a.min(b), a.max(b));
            let len = (b - a).max(1e-6);
            let i0 = a.floor().max(0.0) as usize;
            let i1 = (b.ceil().max(0.0) as usize).min(n);
            let w = (i0..i1.max(i0))
                .map(|i| ((b.min(i as f32 + 1.0) - a.max(i as f32)) / len).max(0.0))
                .collect();
            (i0, w)
        })
        .collect()
}

impl Plane {
    /// Leva o plano ao retângulo `r` (x0, y0, x1, y1; invertido espelha) do
    /// dispositivo, pela área de cada pixel. Devolve só o que cai em `clip`,
    /// com a origem.
    pub fn fit(&self, r: [f32; 4], clip: (i32, i32, i32, i32)) -> Option<(Plane, i32, i32)> {
        let lim = |a: f32, b: f32, lo: i32, hi: i32| {
            let (a, b) = (
                a.min(b).floor().max(lo as f32),
                a.max(b).ceil().min(hi as f32),
            );
            (a as i32, b as i32)
        };
        let (x0, x1) = lim(r[0], r[2], clip.0, clip.2);
        let (y0, y1) = lim(r[1], r[3], clip.1, clip.3);
        if x1 <= x0 || y1 <= y0 || self.a.len() < self.w * self.h {
            return None;
        }
        let xs = weights(x0, x1, self.w, |p| {
            (p - r[0]) / (r[2] - r[0]) * self.w as f32
        });
        let ys = weights(y0, y1, self.h, |p| {
            (p - r[1]) / (r[3] - r[1]) * self.h as f32
        });
        let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
        let mut a = Vec::with_capacity(w * h);
        let mut line = vec![0.0f32; w];
        for (j0, wy) in &ys {
            line.fill(0.0);
            for (j, ky) in wy.iter().enumerate() {
                let row = &self.a[(j0 + j) * self.w..][..self.w];
                for (o, (i0, wx)) in line.iter_mut().zip(&xs) {
                    let s: f32 = row[(*i0).min(self.w)..]
                        .iter()
                        .zip(wx)
                        .map(|(v, k)| *v as f32 * k)
                        .sum();
                    *o += s * ky;
                }
            }
            a.extend(line.iter().map(|v| (v + 0.5).min(255.0) as u8));
        }
        Some((Plane { w, h, a }, x0, y0))
    }
}

/// Máscara de recorte (`ImageMask`): 255 onde pinta.
pub fn stencil(f: &File, s: &Stream, tw: f32, th: f32) -> Option<Plane> {
    let invert = decode_array(f, &s.dict)
        .first()
        .is_some_and(|d| d[0] > d[1]);
    gray(f, s, tw, th, true, invert)
}

/// Imagem de um canal como cobertura.
fn gray(f: &File, s: &Stream, tw: f32, th: f32, mask: bool, invert: bool) -> Option<Plane> {
    let bits = if mask { 1 } else { bits(f, &s.dict) };
    let sm = samples(f, s, bits, 1)?;
    let (kx, ky) = (factor(sm.w, tw), factor(sm.h, th));
    let (w, h) = (sm.w.div_ceil(kx), sm.h.div_ceil(ky));
    let max = (1u32 << sm.bits) - 1;
    let dec = decode_array(f, &s.dict);
    let lut: Vec<u32> = if sm.bits <= 8 {
        (0..=max)
            .map(|v| {
                let v = v as f32 / max as f32;
                let v = if mask {
                    // 0 pinta, salvo com `Decode [1 0]`.
                    if invert {
                        v
                    } else {
                        1.0 - v
                    }
                } else {
                    dec.first().map_or(v, |d| d[0] + v * (d[1] - d[0]))
                };
                (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut row = vec![0u32; sm.w * sm.comps];
    let mut sum = vec![0u32; w];
    let mut a = Vec::with_capacity(w * h);
    for y in 0..sm.h {
        if y % ky == 0 {
            sum.fill(0);
        }
        sm.row(y, &mut row);
        for x in 0..sm.w {
            let v = row[x * sm.comps];
            sum[x / kx] += if lut.is_empty() {
                v >> 8
            } else {
                lut[v as usize]
            };
        }
        if y % ky == ky - 1 || y + 1 == sm.h {
            let rows = (y % ky + 1) as u32;
            for (x, s) in sum.iter().enumerate() {
                let n = rows * (kx.min(sm.w - x * kx)) as u32;
                a.push(((s + n / 2) / n) as u8);
            }
        }
    }
    Some(Plane { w, h, a })
}

fn bits(f: &File, d: &Dict) -> u32 {
    match f.get2(d, "BitsPerComponent", "BPC").int() {
        Some(b @ (1 | 2 | 4 | 8 | 16)) => b as u32,
        _ => 8,
    }
}

/// Decodifica uma imagem colorida, com a máscara que ela tiver.
/// `tw`×`th`: tamanho no dispositivo.
pub fn color(f: &File, s: &Stream, spaces: Option<&Dict>, tw: f32, th: f32) -> Option<Image> {
    let d = &s.dict;
    let cs = f.get2(d, "ColorSpace", "CS");
    let mut space = if cs.is_null() {
        None
    } else {
        Space::new(f, &cs, spaces)
    };
    let mut bits = bits(f, d);
    let comps = space.as_ref().map_or(1, |s| s.comps());
    let sm = samples(f, s, bits, comps)?;
    bits = sm.bits;
    if !space.as_ref().is_some_and(|s| s.comps() == sm.comps) {
        // Sem espaço (JPX) ou que não bate com os dados: o dos componentes.
        space = sm.space.clone().or_else(|| {
            Some(Rc::new(match sm.comps {
                1 | 2 => Space::Gray,
                4 => Space::Cmyk,
                _ => Space::Rgb,
            }))
        });
    }
    let space = space?;
    let n = space.comps();
    if n == 0 || n > sm.comps {
        return None;
    }
    let max = ((1u64 << bits) - 1) as f32;
    let def = space.decode(bits);
    let mut dec = decode_array(f, d);
    if dec.len() < n {
        dec = def.clone();
    }
    let plain = dec[..n] == def[..n];
    // Transparência por faixa de cor.
    let mask = f.get(d, "Mask");
    let key: Vec<[u32; 2]> = mask
        .array()
        .map(|a| {
            let v: Vec<u32> = a
                .iter()
                .map(|o| f.resolve(o).int().unwrap_or(0).max(0) as u32)
                .collect();
            v.chunks_exact(2).map(|c| [c[0], c[1]]).collect()
        })
        .unwrap_or_default();
    let key = (key.len() == n).then_some(key);
    let value = |i: usize, v: u32| dec[i][0] + v as f32 / max * (dec[i][1] - dec[i][0]);
    // Um canal de até 8 bits: tabela pronta.
    let lut: Vec<[u8; 3]> = if n == 1 && bits <= 8 {
        (0..1u32 << bits)
            .map(|v| space.rgb(&[value(0, v)]))
            .collect()
    } else {
        Vec::new()
    };
    let direct = matches!(*space, Space::Rgb) && bits == 8 && plain;
    let (kx, ky) = (factor(sm.w, tw), factor(sm.h, th));
    let (w, h) = (sm.w.div_ceil(kx), sm.h.div_ceil(ky));
    let mut row = vec![0u32; sm.w * sm.comps];
    let mut sum = vec![[0u32; 4]; w];
    let mut px = Vec::with_capacity(w * h);
    // Cores repetidas são a regra: guarda as últimas convertidas.
    let mut memo: Vec<(u64, [u8; 3])> = vec![(u64::MAX, [0; 3]); 1 << 12];
    let mut c = vec![0.0f32; n];
    for y in 0..sm.h {
        if y % ky == 0 {
            sum.fill([0; 4]);
        }
        sm.row(y, &mut row);
        for (x, p) in row.chunks_exact(sm.comps).enumerate() {
            let rgb = if direct {
                [p[0] as u8, p[1] as u8, p[2] as u8]
            } else if !lut.is_empty() {
                lut[p[0] as usize]
            } else {
                let k = p[..n]
                    .iter()
                    .fold(0u64, |h, v| h.wrapping_mul(0x1_0001) ^ *v as u64);
                // Até 4 canais de 16 bits a chave é única; além disso não usa.
                let exact = n <= 4 && bits <= 16;
                let k = if exact {
                    p[..n].iter().fold(0u64, |h, v| h << 16 | *v as u64)
                } else {
                    k
                };
                let slot = (k.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 52) as usize;
                if exact && memo[slot].0 == k && k != u64::MAX {
                    memo[slot].1
                } else {
                    for i in 0..n {
                        c[i] = value(i, p[i]);
                    }
                    let v = space.rgb(&c);
                    memo[slot] = (k, v);
                    v
                }
            };
            let hidden = key
                .as_ref()
                .is_some_and(|k| k.iter().zip(p).all(|(r, v)| (r[0]..=r[1]).contains(v)));
            if !hidden {
                let s = &mut sum[x / kx];
                s[0] += rgb[0] as u32;
                s[1] += rgb[1] as u32;
                s[2] += rgb[2] as u32;
                s[3] += 1;
            }
        }
        if y % ky == ky - 1 || y + 1 == sm.h {
            let rows = (y % ky + 1) as u32;
            for (x, s) in sum.iter().enumerate() {
                let n = rows * (kx.min(sm.w - x * kx)) as u32;
                let a = s[3] * 255 / n;
                let q = |v: u32| (v + n / 2) / n;
                px.push(a << 24 | q(s[0]) << 16 | q(s[1]) << 8 | q(s[2]));
            }
        }
    }
    let mut img = Image {
        width: w as u32,
        height: h as u32,
        px,
    };
    let soft = f.get(d, "SMask");
    let alpha = if let Some(m) = soft.stream() {
        gray(f, m, tw, th, false, false)
    } else if let Some(m) = mask.stream() {
        // Máscara explícita: 1 esconde.
        let inv = decode_array(f, &m.dict)
            .first()
            .is_some_and(|d| d[0] > d[1]);
        gray(f, m, tw, th, true, inv)
    } else {
        None
    };
    if let Some(a) = alpha {
        img = apply(img, &a);
    }
    Some(img)
}

/// Multiplica pela máscara, no maior dos dois tamanhos.
fn apply(img: Image, a: &Plane) -> Image {
    let (iw, ih) = (img.width as usize, img.height as usize);
    let (w, h) = (iw.max(a.w), ih.max(a.h));
    if w * h > MAX_PIXELS / 4 {
        return img;
    }
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        let row = &img.px[(y * ih / h) * iw..];
        for x in 0..w {
            let p = row[x * iw / w];
            let k = a.at(x, y, w, h) as u32;
            let m = |s: u32| ((((p >> s) & 255) * k + 127) / 255) << s;
            px.push(m(24) | m(16) | m(8) | m(0));
        }
    }
    Image {
        width: w as u32,
        height: h as u32,
        px,
    }
}
