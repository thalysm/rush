//! Espaços de cor. Tudo vira sRGB de 8 bits.

use std::rc::Rc;

use crate::file::File;
use crate::func::Func;
use crate::obj::{Dict, Obj};

#[derive(Debug)]
pub enum Space {
    Gray,
    Rgb,
    Cmyk,
    Lab {
        white: [f32; 3],
        range: [f32; 4],
    },
    Indexed {
        /// Cores prontas.
        table: Vec<[u8; 3]>,
    },
    /// Separation e DeviceN.
    Tint {
        n: usize,
        alt: Rc<Space>,
        func: Func,
        /// `/None`: não pinta nada.
        none: bool,
        /// Uma tinta só: 256 níveis prontos.
        ramp: Vec<[u8; 3]>,
    },
    /// Padrões; o espaço de baixo é o dos sem cor.
    Pattern(Option<Rc<Space>>),
}

/// CMYK → sRGB. Mistura as 16 cores das sobreposições de tinta cheia (as
/// primárias de Neugebauer de uma impressão SWOP), em vez do `1 - c`
/// ingênuo, que dá ciano e verde fluorescentes.
pub fn cmyk(c: [f32; 4]) -> [u8; 3] {
    #[rustfmt::skip]
    const INK: [[f32; 3]; 16] = [
        // K C M Y em bits 3 2 1 0.
        [255.0, 255.0, 255.0], [255.0, 242.0, 0.0], [236.0, 0.0, 140.0], [237.0, 28.0, 36.0],
        [0.0, 174.0, 239.0], [0.0, 166.0, 81.0], [46.0, 49.0, 146.0], [54.0, 54.0, 57.0],
        [35.0, 31.0, 32.0], [28.0, 26.0, 0.0], [37.0, 0.0, 9.0], [33.0, 0.0, 0.0],
        [0.0, 18.0, 25.0], [0.0, 19.0, 6.0], [4.0, 0.0, 13.0], [0.0, 0.0, 0.0],
    ];
    let c = c.map(|v| v.clamp(0.0, 1.0));
    if c == [0.0; 4] {
        return [255; 3];
    }
    let mut o = [0.0f32; 3];
    for (i, ink) in INK.iter().enumerate() {
        let mut w = 1.0;
        for (bit, v) in [(3, c[3]), (2, c[0]), (1, c[1]), (0, c[2])] {
            w *= if i >> bit & 1 == 1 { v } else { 1.0 - v };
        }
        if w > 0.0 {
            for (o, v) in o.iter_mut().zip(ink) {
                *o += w * v;
            }
        }
    }
    o.map(|v| (v + 0.5) as u8)
}

fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

impl Space {
    /// `res`: os `ColorSpace` dos recursos da página.
    pub fn new(f: &File, o: &Obj, res: Option<&Dict>) -> Option<Rc<Space>> {
        Space::at(f, o, res, 0)
    }

    fn at(f: &File, o: &Obj, res: Option<&Dict>, depth: u32) -> Option<Rc<Space>> {
        if depth > 8 {
            return None;
        }
        let o = f.resolve(o);
        if let Some(n) = o.name() {
            let s = match n {
                "DeviceGray" | "G" | "CalGray" => Space::Gray,
                "DeviceRGB" | "RGB" | "CalRGB" => Space::Rgb,
                "DeviceCMYK" | "CMYK" => Space::Cmyk,
                "Pattern" => Space::Pattern(None),
                n => {
                    let v = f.get(res?, n);
                    // Nome que aponta para si mesmo.
                    if v.is_null() || v.name() == Some(n) {
                        return None;
                    }
                    return Space::at(f, &v, res, depth + 1);
                }
            };
            return Some(Rc::new(s));
        }
        let a = o.array()?;
        let kind = f.resolve(a.first()?);
        let sub = |i: usize| Space::at(f, a.get(i)?, res, depth + 1);
        let s = match kind.name()? {
            "ICCBased" => {
                let s = f.resolve(a.get(1)?);
                let d = s.dict()?;
                match f.get(d, "N").int() {
                    Some(1) => Space::Gray,
                    Some(3) => match sub_alt(f, d, res, depth) {
                        Some(l) if matches!(*l, Space::Lab { .. }) => return Some(l),
                        _ => Space::Rgb,
                    },
                    Some(4) => Space::Cmyk,
                    _ => return sub_alt(f, d, res, depth),
                }
            }
            "Lab" => {
                let d = f.resolve(a.get(1)?);
                let d = d.dict()?;
                let w = f.nums(&f.get(d, "WhitePoint"));
                let r = f.nums(&f.get(d, "Range"));
                Space::Lab {
                    white: w.try_into().unwrap_or([0.9505, 1.0, 1.089]),
                    range: r.try_into().unwrap_or([-100.0, 100.0, -100.0, 100.0]),
                }
            }
            "Indexed" | "I" => {
                let base = sub(1)?;
                if matches!(*base, Space::Indexed { .. } | Space::Pattern(_)) {
                    return None;
                }
                let hi = f.resolve(a.get(2)?).int()?.clamp(0, 255) as usize;
                let t = f.resolve(a.get(3)?);
                let data = match &t {
                    Obj::Str(s) => s.to_vec(),
                    Obj::Stream(s) => f.decode(s)?,
                    _ => return None,
                };
                let n = base.comps();
                let dec = base.decode(8);
                let table = (0..=hi)
                    .map(|i| {
                        let c: Vec<f32> = (0..n)
                            .map(|k| {
                                let v = data.get(i * n + k).copied().unwrap_or(0) as f32 / 255.0;
                                dec[k][0] + v * (dec[k][1] - dec[k][0])
                            })
                            .collect();
                        base.rgb(&c)
                    })
                    .collect();
                Space::Indexed { table }
            }
            "Separation" | "DeviceN" => {
                let names = f.resolve(a.get(1)?);
                let (n, none) = match &names {
                    Obj::Name(s) => (1, &**s == "None"),
                    Obj::Array(v) => (
                        v.len(),
                        !v.is_empty() && v.iter().all(|o| f.resolve(o).name() == Some("None")),
                    ),
                    _ => return None,
                };
                if n == 0 || n > 32 {
                    return None;
                }
                let alt = sub(2)?;
                if matches!(*alt, Space::Pattern(_)) {
                    return None;
                }
                let func = Func::new(f, a.get(3)?)?;
                let ramp = if n == 1 {
                    (0..256)
                        .map(|i| alt.rgb(&func.eval(&[i as f32 / 255.0])))
                        .collect()
                } else {
                    Vec::new()
                };
                Space::Tint {
                    n,
                    alt,
                    func,
                    none,
                    ramp,
                }
            }
            "Pattern" => Space::Pattern(sub(1)),
            n => {
                let n = n.to_owned();
                return if a.len() == 1 || matches!(&*n, "CalGray" | "CalRGB") {
                    Space::at(f, &kind, res, depth + 1)
                } else {
                    None
                };
            }
        };
        Some(Rc::new(s))
    }

    pub fn comps(&self) -> usize {
        match self {
            Space::Gray | Space::Indexed { .. } => 1,
            Space::Rgb | Space::Lab { .. } => 3,
            Space::Cmyk => 4,
            Space::Tint { n, .. } => *n,
            Space::Pattern(b) => b.as_ref().map_or(0, |b| b.comps()),
        }
    }

    /// Cor inicial do espaço.
    pub fn initial(&self) -> Vec<f32> {
        match self {
            Space::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            Space::Tint { n, .. } => vec![1.0; *n],
            s => vec![0.0; s.comps()],
        }
    }

    /// `Decode` padrão de uma imagem neste espaço.
    pub fn decode(&self, bits: u32) -> Vec<[f32; 2]> {
        match self {
            Space::Indexed { .. } => vec![[0.0, ((1u32 << bits.min(16)) - 1) as f32]],
            Space::Lab { range: r, .. } => vec![[0.0, 100.0], [r[0], r[1]], [r[2], r[3]]],
            s => vec![[0.0, 1.0]; s.comps()],
        }
    }

    pub fn paints(&self) -> bool {
        !matches!(self, Space::Tint { none: true, .. })
    }

    pub fn rgb(&self, c: &[f32]) -> [u8; 3] {
        let g = |i: usize| c.get(i).copied().unwrap_or(0.0);
        match self {
            Space::Gray => [byte(g(0)); 3],
            Space::Rgb => [byte(g(0)), byte(g(1)), byte(g(2))],
            Space::Cmyk => cmyk([g(0), g(1), g(2), g(3)]),
            Space::Lab { white, range } => {
                let l = (g(0).clamp(0.0, 100.0) + 16.0) / 116.0;
                let a = g(1).clamp(range[0], range[1].max(range[0])) / 500.0;
                let b = g(2).clamp(range[2], range[3].max(range[2])) / 200.0;
                let f = |t: f32| {
                    if t >= 6.0 / 29.0 {
                        t * t * t
                    } else {
                        108.0 / 841.0 * (t - 4.0 / 29.0)
                    }
                };
                let (x, y, z) = (f(l + a), f(l), f(l - b));
                // Adaptação simples: o branco do espaço vira o do sRGB (D65).
                let _ = white;
                let (x, y, z) = (x * 0.9505, y, z * 1.089);
                let lin = [
                    3.2406 * x - 1.5372 * y - 0.4986 * z,
                    -0.9689 * x + 1.8758 * y + 0.0415 * z,
                    0.0557 * x - 0.2040 * y + 1.0570 * z,
                ];
                lin.map(|v| {
                    byte(if v <= 0.0031308 {
                        12.92 * v
                    } else {
                        1.055 * v.powf(1.0 / 2.4) - 0.055
                    })
                })
            }
            Space::Indexed { table } => {
                let i = (g(0).max(0.0) as usize).min(table.len() - 1);
                table[i]
            }
            Space::Tint {
                alt, func, ramp, n, ..
            } => {
                if !ramp.is_empty() {
                    return ramp[byte(g(0)) as usize];
                }
                let v: Vec<f32> = (0..*n).map(|i| g(i).clamp(0.0, 1.0)).collect();
                alt.rgb(&func.eval(&v))
            }
            Space::Pattern(_) => [0; 3],
        }
    }
}

fn sub_alt(f: &File, d: &Dict, res: Option<&Dict>, depth: u32) -> Option<Rc<Space>> {
    Space::at(f, d.get("Alternate")?, res, depth + 1)
}
