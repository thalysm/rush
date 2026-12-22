//! Negrito e itálico sintéticos, aplicados ao bitmap de cobertura do glifo
//! (como o navegador faz quando a família não tem o peso ou o estilo).

use rush_gfx::GlyphBitmap;

/// Quanto o contorno engorda (px) no negrito sintético: a mesma curva do
/// Skia (1/24 do tamanho até 9 px, 1/32 a partir de 36 px).
pub(crate) fn bold_extra(px: f32) -> f32 {
    let k = if px <= 9.0 {
        1.0 / 24.0
    } else if px >= 36.0 {
        1.0 / 32.0
    } else {
        let t = (px - 9.0) / 27.0;
        1.0 / 24.0 + t * (1.0 / 32.0 - 1.0 / 24.0)
    };
    px * k
}

/// Dilata a cobertura em `e` px nos dois eixos (máximo com peso fracionário
/// na borda), mantendo o glifo centrado sobre a posição original.
pub(crate) fn embolden(b: &GlyphBitmap, e: f32) -> GlyphBitmap {
    if b.width == 0 || b.height == 0 || e <= 0.0 {
        return b.clone();
    }
    let whole = e.floor() as usize;
    let frac = e - whole as f32;
    let grow = whole + usize::from(frac > 0.0);
    let (w, h) = (b.width as usize, b.height as usize);
    let dilate = |src: &[u8], len: usize, count: usize, out_len: usize| {
        // Dilata `count` linhas contíguas de `len` amostras para `out_len`.
        let mut out = vec![0u8; count * out_len];
        for line in 0..count {
            for x in 0..out_len {
                let mut m = 0f32;
                for k in 0..=whole {
                    if x >= k && x - k < len {
                        m = m.max(src[line * len + (x - k)] as f32);
                    }
                }
                if frac > 0.0 {
                    let k = whole + 1;
                    if x >= k && x - k < len {
                        m = m.max(src[line * len + (x - k)] as f32 * frac);
                    }
                }
                out[line * out_len + x] = m.round() as u8;
            }
        }
        out
    };
    // Horizontal (linhas contíguas).
    let nw = w + grow;
    let horiz = dilate(&b.coverage, w, h, nw);
    // Vertical: transpõe, dilata como linhas e transpõe de volta.
    let mut t = vec![0u8; nw * h];
    for y in 0..h {
        for x in 0..nw {
            t[x * h + y] = horiz[y * nw + x];
        }
    }
    let nh = h + grow;
    let vert = dilate(&t, h, nw, nh);
    let mut coverage = vec![0u8; nw * nh];
    for x in 0..nw {
        for y in 0..nh {
            coverage[y * nw + x] = vert[x * nh + y];
        }
    }
    let half = (e / 2.0).round() as i32;
    GlyphBitmap {
        width: nw as u32,
        height: nh as u32,
        left: b.left - half,
        top: b.top - half,
        coverage,
        rgba: Vec::new(),
    }
}

/// Inclinação do itálico sintético (o Skia usa 1/4).
pub(crate) const SKEW: f32 = 0.25;

/// Inclina o glifo para a direita em torno da linha de base.
pub(crate) fn oblique(b: &GlyphBitmap) -> GlyphBitmap {
    if b.width == 0 || b.height == 0 {
        return b.clone();
    }
    let (w, h) = (b.width as usize, b.height as usize);
    // Altura (acima da linha de base) do centro de cada linha.
    let shift = |row: usize| -> f32 { -(b.top as f32 + row as f32 + 0.5) * SKEW };
    let s_min = shift(h - 1).min(shift(0));
    let s_max = shift(h - 1).max(shift(0));
    let base = s_min.floor();
    let nw = w + (s_max - base).ceil() as usize + 1;
    let mut coverage = vec![0u8; nw * h];
    for row in 0..h {
        let s = shift(row) - base;
        let i = s.floor() as usize;
        let f = s - s.floor();
        let src = &b.coverage[row * w..(row + 1) * w];
        let dst = &mut coverage[row * nw..(row + 1) * nw];
        for (x, &c) in src.iter().enumerate() {
            let c = c as f32;
            let a = x + i;
            if a < nw {
                dst[a] = (dst[a] as f32 + c * (1.0 - f)).min(255.0) as u8;
            }
            if a + 1 < nw {
                dst[a + 1] = (dst[a + 1] as f32 + c * f).min(255.0) as u8;
            }
        }
    }
    GlyphBitmap {
        width: nw as u32,
        height: h as u32,
        left: b.left + base as i32,
        top: b.top,
        coverage,
        rgba: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dot() -> GlyphBitmap {
        GlyphBitmap {
            width: 2,
            height: 2,
            left: 1,
            top: -2,
            coverage: vec![255; 4],
            rgba: Vec::new(),
        }
    }

    #[test]
    fn bold_grows_bitmap() {
        let b = embolden(&dot(), 1.0);
        assert_eq!((b.width, b.height), (3, 3));
        assert!(b.coverage.iter().all(|&c| c == 255));
        let b = embolden(&dot(), 0.5);
        assert_eq!((b.width, b.height), (3, 3));
        assert_eq!(b.coverage[2], 128); // borda direita com meia cobertura
        assert!((bold_extra(16.0) - 0.62).abs() < 0.02);
    }

    #[test]
    fn oblique_leans_right() {
        let tall = GlyphBitmap {
            width: 1,
            height: 8,
            left: 0,
            top: -8,
            coverage: vec![255; 8],
            rgba: Vec::new(),
        };
        let o = oblique(&tall);
        assert!(o.width >= 3);
        // A linha do topo fica mais à direita que a da base.
        let first = |row: usize| {
            (0..o.width as usize)
                .find(|&x| o.coverage[row * o.width as usize + x] > 100)
                .unwrap()
        };
        assert!(first(0) > first(7));
    }
}
