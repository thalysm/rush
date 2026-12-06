//! Composição de pixels: operadores de Porter-Duff, `lighter` e os modos de
//! mistura (Compositing and Blending 1), em f32 pré-multiplicado.

use crate::Composite;

/// RGBA pré-multiplicado, 0..1 (índice 3 = alfa).
pub(crate) type Px = [f32; 4];

const INV255: f32 = 1.0 / 255.0;

/// 0xAARRGGBB pré-multiplicado → [r, g, b, a] em 0..1.
#[inline]
pub(crate) fn unpack(p: u32) -> Px {
    [
        ((p >> 16) & 0xff) as f32 * INV255,
        ((p >> 8) & 0xff) as f32 * INV255,
        (p & 0xff) as f32 * INV255,
        (p >> 24) as f32 * INV255,
    ]
}

/// [r, g, b, a] em 0..1 → 0xAARRGGBB, com arredondamento e cor ≤ alfa.
#[inline]
pub(crate) fn pack(c: Px) -> u32 {
    let a = (c[3].clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let ch = |v: f32| ((v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32).min(a);
    (a << 24) | (ch(c[0]) << 16) | (ch(c[1]) << 8) | ch(c[2])
}

/// Cor CSS (não pré-multiplicada) → `Px`.
pub(crate) fn premul(c: rush_gfx::Color) -> Px {
    let a = c.a as f32 * INV255;
    [
        c.r as f32 * INV255 * a,
        c.g as f32 * INV255 * a,
        c.b as f32 * INV255 * a,
        a,
    ]
}

impl Composite {
    /// Fonte transparente deixa o destino como está? Os operadores que não
    /// (`source-in`, `copy`...) afetam toda a região de recorte.
    pub(crate) fn bounded(self) -> bool {
        !matches!(
            self,
            Composite::SourceIn
                | Composite::SourceOut
                | Composite::DestinationIn
                | Composite::DestinationAtop
                | Composite::Copy
        )
    }
}

/// Compõe a fonte `s` sobre o destino `d`.
#[inline]
pub(crate) fn composite(op: Composite, s: Px, d: Px) -> Px {
    let (sa, da) = (s[3], d[3]);
    let pd = |fa: f32, fb: f32| {
        [
            s[0] * fa + d[0] * fb,
            s[1] * fa + d[1] * fb,
            s[2] * fa + d[2] * fb,
            sa * fa + da * fb,
        ]
    };
    match op {
        Composite::SourceOver => pd(1.0, 1.0 - sa),
        Composite::SourceIn => pd(da, 0.0),
        Composite::SourceOut => pd(1.0 - da, 0.0),
        Composite::SourceAtop => pd(da, 1.0 - sa),
        Composite::DestinationOver => pd(1.0 - da, 1.0),
        Composite::DestinationIn => pd(0.0, sa),
        Composite::DestinationOut => pd(0.0, 1.0 - sa),
        Composite::DestinationAtop => pd(1.0 - da, sa),
        Composite::Copy => s,
        Composite::Xor => pd(1.0 - da, 1.0 - sa),
        Composite::Lighter => [
            (s[0] + d[0]).min(1.0),
            (s[1] + d[1]).min(1.0),
            (s[2] + d[2]).min(1.0),
            (sa + da).min(1.0),
        ],
        _ => blend(op, s, d),
    }
}

/// Modo de mistura seguido de `source-over`:
/// `co = cs·(1-αb) + cb·(1-αs) + αs·αb·B(Cb, Cs)`.
fn blend(op: Composite, s: Px, d: Px) -> Px {
    let (sa, da) = (s[3], d[3]);
    if sa <= 0.0 {
        return d;
    }
    if da <= 0.0 {
        return s;
    }
    let cs = [s[0] / sa, s[1] / sa, s[2] / sa];
    let cb = [d[0] / da, d[1] / da, d[2] / da];
    let b = match op {
        Composite::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        Composite::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        Composite::Color => set_lum(cs, lum(cb)),
        Composite::Luminosity => set_lum(cb, lum(cs)),
        _ => [0, 1, 2].map(|i| separable(op, cb[i].min(1.0), cs[i].min(1.0))),
    };
    let k = sa * da;
    [
        s[0] * (1.0 - da) + d[0] * (1.0 - sa) + k * b[0],
        s[1] * (1.0 - da) + d[1] * (1.0 - sa) + k * b[1],
        s[2] * (1.0 - da) + d[2] * (1.0 - sa) + k * b[2],
        sa + da - k,
    ]
}

fn separable(op: Composite, cb: f32, cs: f32) -> f32 {
    let multiply = |a: f32, b: f32| a * b;
    let screen = |a: f32, b: f32| a + b - a * b;
    let hard_light = |cb: f32, cs: f32| {
        if cs <= 0.5 {
            multiply(cb, 2.0 * cs)
        } else {
            screen(cb, 2.0 * cs - 1.0)
        }
    };
    match op {
        Composite::Multiply => multiply(cb, cs),
        Composite::Screen => screen(cb, cs),
        Composite::Overlay => hard_light(cs, cb),
        Composite::Darken => cb.min(cs),
        Composite::Lighten => cb.max(cs),
        Composite::ColorDodge => {
            if cb <= 0.0 {
                0.0
            } else if cs >= 1.0 {
                1.0
            } else {
                (cb / (1.0 - cs)).min(1.0)
            }
        }
        Composite::ColorBurn => {
            if cb >= 1.0 {
                1.0
            } else if cs <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - cb) / cs).min(1.0)
            }
        }
        Composite::HardLight => hard_light(cb, cs),
        Composite::SoftLight => {
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                let d = if cb <= 0.25 {
                    ((16.0 * cb - 12.0) * cb + 4.0) * cb
                } else {
                    cb.sqrt()
                };
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
        }
        Composite::Difference => (cb - cs).abs(),
        Composite::Exclusion => cb + cs - 2.0 * cb * cs,
        _ => cs,
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut c = c;
    if n < 0.0 && l - n > 0.0 {
        c = c.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1.0 && x - l > 0.0 {
        c = c.map(|v| l + (v - l) * (1.0 - l) / (x - l));
    }
    c
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color(c.map(|v| v + d))
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    if mx > mn {
        c.map(|v| (v - mn) * s / (mx - mn))
    } else {
        [0.0; 3]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_round_trip() {
        for p in [0u32, 0xff00_80ff, 0x8040_2010, 0x0101_0101] {
            assert_eq!(pack(unpack(p)), p);
        }
    }

    #[test]
    fn porter_duff() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let half_blue = [0.0, 0.0, 0.5, 0.5];
        assert_eq!(
            composite(Composite::SourceOver, half_blue, red),
            [0.5, 0.0, 0.5, 1.0]
        );
        assert_eq!(composite(Composite::DestinationOut, red, red)[3], 0.0);
        assert_eq!(composite(Composite::SourceIn, red, [0.0; 4]), [0.0; 4]);
        assert_eq!(composite(Composite::Lighter, red, red), red);
        let m = composite(
            Composite::Multiply,
            [0.5, 0.5, 0.5, 1.0],
            [1.0, 0.0, 1.0, 1.0],
        );
        assert_eq!(m, [0.5, 0.0, 0.5, 1.0]);
    }
}
