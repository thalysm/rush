//! Glifos TrueType (`glyf`): leitura e escrita de contornos simples e de
//! glifos compostos. Usado pela reconstrução do WOFF2 e pelas instâncias de
//! fontes variáveis.

use crate::sfnt::Reader;
use crate::Error;

pub(crate) const ON_CURVE: u8 = 0x01;
const X_SHORT: u8 = 0x02;
const Y_SHORT: u8 = 0x04;
const REPEAT: u8 = 0x08;
const X_SAME_OR_POS: u8 = 0x10;
const Y_SAME_OR_POS: u8 = 0x20;
pub(crate) const OVERLAP_SIMPLE: u8 = 0x40;

// Bandeiras de componentes compostos.
pub(crate) const ARG_WORDS: u16 = 0x0001;
pub(crate) const ARGS_XY: u16 = 0x0002;
pub(crate) const HAVE_SCALE: u16 = 0x0008;
pub(crate) const MORE: u16 = 0x0020;
pub(crate) const HAVE_XY_SCALE: u16 = 0x0040;
pub(crate) const HAVE_2X2: u16 = 0x0080;
pub(crate) const HAVE_INSTRUCTIONS: u16 = 0x0100;

/// Contorno simples com coordenadas absolutas.
#[derive(Clone, Debug, Default)]
pub(crate) struct Simple {
    pub end_pts: Vec<u16>,
    pub xs: Vec<i32>,
    pub ys: Vec<i32>,
    pub on: Vec<bool>,
    pub instructions: Vec<u8>,
    pub overlap: bool,
}

impl Simple {
    pub fn bbox(&self) -> [i32; 4] {
        if self.xs.is_empty() {
            return [0; 4];
        }
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for (&x, &y) in self.xs.iter().zip(&self.ys) {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        [x0, y0, x1, y1]
    }

    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(data);
        let n = r.i16()?;
        if n <= 0 {
            return Err(Error::Invalid("não é glifo simples"));
        }
        r.skip(8)?;
        let mut end_pts = Vec::with_capacity(n as usize);
        for _ in 0..n {
            end_pts.push(r.u16()?);
        }
        let npts = *end_pts.last().unwrap_or(&0) as usize + 1;
        let ilen = r.u16()? as usize;
        let instructions = r.take(ilen)?.to_vec();
        let mut flags = Vec::with_capacity(npts);
        while flags.len() < npts {
            let f = r.u8()?;
            flags.push(f);
            if f & REPEAT != 0 {
                let k = r.u8()?;
                for _ in 0..k {
                    flags.push(f);
                }
            }
        }
        flags.truncate(npts);
        let mut xs = Vec::with_capacity(npts);
        let mut v = 0i32;
        for &f in &flags {
            if f & X_SHORT != 0 {
                let d = r.u8()? as i32;
                v += if f & X_SAME_OR_POS != 0 { d } else { -d };
            } else if f & X_SAME_OR_POS == 0 {
                v += r.i16()? as i32;
            }
            xs.push(v);
        }
        let mut ys = Vec::with_capacity(npts);
        v = 0;
        for &f in &flags {
            if f & Y_SHORT != 0 {
                let d = r.u8()? as i32;
                v += if f & Y_SAME_OR_POS != 0 { d } else { -d };
            } else if f & Y_SAME_OR_POS == 0 {
                v += r.i16()? as i32;
            }
            ys.push(v);
        }
        Ok(Self {
            end_pts,
            xs,
            ys,
            on: flags.iter().map(|f| f & ON_CURVE != 0).collect(),
            instructions,
            overlap: flags.first().is_some_and(|f| f & OVERLAP_SIMPLE != 0),
        })
    }

    /// Codifica o glifo; `bbox` explícita (do WOFF2) ou calculada.
    pub fn encode(&self, bbox: Option<[i32; 4]>, out: &mut Vec<u8>) {
        let b = bbox.unwrap_or_else(|| self.bbox());
        out.extend_from_slice(&(self.end_pts.len() as i16).to_be_bytes());
        for v in b {
            out.extend_from_slice(&(clamp16(v)).to_be_bytes());
        }
        for e in &self.end_pts {
            out.extend_from_slice(&e.to_be_bytes());
        }
        out.extend_from_slice(&(self.instructions.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.instructions);
        let mut flags = Vec::with_capacity(self.xs.len());
        let mut xb = Vec::with_capacity(self.xs.len() * 2);
        let mut yb = Vec::with_capacity(self.ys.len() * 2);
        let (mut px, mut py) = (0i32, 0i32);
        for i in 0..self.xs.len() {
            let mut f = if self.on[i] { ON_CURVE } else { 0 };
            if i == 0 && self.overlap {
                f |= OVERLAP_SIMPLE;
            }
            let dx = self.xs[i] - px;
            let dy = self.ys[i] - py;
            px = self.xs[i];
            py = self.ys[i];
            if dx == 0 {
                f |= X_SAME_OR_POS;
            } else if dx.abs() < 256 {
                f |= X_SHORT;
                if dx > 0 {
                    f |= X_SAME_OR_POS;
                }
                xb.push(dx.unsigned_abs() as u8);
            } else {
                xb.extend_from_slice(&clamp16(dx).to_be_bytes());
            }
            if dy == 0 {
                f |= Y_SAME_OR_POS;
            } else if dy.abs() < 256 {
                f |= Y_SHORT;
                if dy > 0 {
                    f |= Y_SAME_OR_POS;
                }
                yb.push(dy.unsigned_abs() as u8);
            } else {
                yb.extend_from_slice(&clamp16(dy).to_be_bytes());
            }
            flags.push(f);
        }
        // Bandeiras com repetição.
        let mut i = 0;
        while i < flags.len() {
            let f = flags[i];
            let mut run = 1;
            while i + run < flags.len() && flags[i + run] == f && run < 256 {
                run += 1;
            }
            if run > 2 {
                out.push(f | REPEAT);
                out.push((run - 1) as u8);
            } else {
                for _ in 0..run {
                    out.push(f);
                }
            }
            i += run;
        }
        out.extend_from_slice(&xb);
        out.extend_from_slice(&yb);
    }
}

pub(crate) fn clamp16(v: i32) -> i16 {
    v.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

/// Um componente de glifo composto.
#[derive(Clone, Debug)]
pub(crate) struct Component {
    pub flags: u16,
    pub glyph: u16,
    pub arg1: i32,
    pub arg2: i32,
    /// Bytes da transformação (escala, escalas x/y ou matriz 2×2), crus.
    pub transform: Vec<u8>,
}

impl Component {
    /// Matriz 2×2 (xx, xy, yx, yy) da transformação.
    pub fn matrix(&self) -> [f32; 4] {
        let f2 = |i: usize| -> f32 {
            let v = i16::from_be_bytes([self.transform[i], self.transform[i + 1]]);
            v as f32 / 16384.0
        };
        if self.flags & HAVE_SCALE != 0 && self.transform.len() >= 2 {
            let s = f2(0);
            [s, 0.0, 0.0, s]
        } else if self.flags & HAVE_XY_SCALE != 0 && self.transform.len() >= 4 {
            [f2(0), 0.0, 0.0, f2(2)]
        } else if self.flags & HAVE_2X2 != 0 && self.transform.len() >= 8 {
            [f2(0), f2(2), f2(4), f2(6)]
        } else {
            [1.0, 0.0, 0.0, 1.0]
        }
    }
}

/// Lê os componentes de um glifo composto (depois do cabeçalho de 10 bytes);
/// devolve também as instruções.
pub(crate) fn parse_components(r: &mut Reader) -> Result<(Vec<Component>, Vec<u8>), Error> {
    let mut comps = Vec::new();
    let mut have_instr = false;
    loop {
        let flags = r.u16()?;
        let glyph = r.u16()?;
        let (arg1, arg2) = if flags & ARG_WORDS != 0 {
            if flags & ARGS_XY != 0 {
                (r.i16()? as i32, r.i16()? as i32)
            } else {
                (r.u16()? as i32, r.u16()? as i32)
            }
        } else if flags & ARGS_XY != 0 {
            (r.i8()? as i32, r.i8()? as i32)
        } else {
            (r.u8()? as i32, r.u8()? as i32)
        };
        let tlen = if flags & HAVE_SCALE != 0 {
            2
        } else if flags & HAVE_XY_SCALE != 0 {
            4
        } else if flags & HAVE_2X2 != 0 {
            8
        } else {
            0
        };
        let transform = r.take(tlen)?.to_vec();
        have_instr |= flags & HAVE_INSTRUCTIONS != 0;
        comps.push(Component {
            flags,
            glyph,
            arg1,
            arg2,
            transform,
        });
        if flags & MORE == 0 {
            break;
        }
    }
    let instructions = if have_instr {
        let n = r.u16()? as usize;
        r.take(n)?.to_vec()
    } else {
        Vec::new()
    };
    Ok((comps, instructions))
}

/// Escreve um glifo composto (argumentos sempre em palavras).
pub(crate) fn encode_composite(
    bbox: [i32; 4],
    comps: &[Component],
    instructions: &[u8],
    out: &mut Vec<u8>,
) {
    out.extend_from_slice(&(-1i16).to_be_bytes());
    for v in bbox {
        out.extend_from_slice(&clamp16(v).to_be_bytes());
    }
    for (i, c) in comps.iter().enumerate() {
        let mut flags = (c.flags | ARG_WORDS) & !MORE & !HAVE_INSTRUCTIONS;
        if i + 1 < comps.len() {
            flags |= MORE;
        }
        if i + 1 == comps.len() && !instructions.is_empty() {
            flags |= HAVE_INSTRUCTIONS;
        }
        out.extend_from_slice(&flags.to_be_bytes());
        out.extend_from_slice(&c.glyph.to_be_bytes());
        if c.flags & ARGS_XY != 0 {
            out.extend_from_slice(&clamp16(c.arg1).to_be_bytes());
            out.extend_from_slice(&clamp16(c.arg2).to_be_bytes());
        } else {
            out.extend_from_slice(&(c.arg1 as u16).to_be_bytes());
            out.extend_from_slice(&(c.arg2 as u16).to_be_bytes());
        }
        out.extend_from_slice(&c.transform);
    }
    if !instructions.is_empty() {
        out.extend_from_slice(&(instructions.len() as u16).to_be_bytes());
        out.extend_from_slice(instructions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_roundtrip() {
        let g = Simple {
            end_pts: vec![3, 6],
            xs: vec![0, 100, 100, 0, 500, 900, 700],
            ys: vec![0, 0, 700, 700, -300, -300, 1000],
            on: vec![true, true, false, true, true, true, true],
            instructions: vec![1, 2, 3],
            overlap: true,
        };
        let mut b = Vec::new();
        g.encode(None, &mut b);
        let p = Simple::parse(&b).unwrap();
        assert_eq!(p.end_pts, g.end_pts);
        assert_eq!(p.xs, g.xs);
        assert_eq!(p.ys, g.ys);
        assert_eq!(p.on, g.on);
        assert_eq!(p.instructions, g.instructions);
        assert!(p.overlap);
        assert_eq!(i16::from_be_bytes([b[2], b[3]]), 0);
        assert_eq!(i16::from_be_bytes([b[4], b[5]]), -300);
    }
}
