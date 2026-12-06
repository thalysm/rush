//! Efeitos sobre máscaras de alfa: desfoque (três caixas ≈ gaussiano) e
//! deslocamento subpixel, usados pelas sombras.

use crate::raster::Mask;

/// Raios das três caixas que aproximam um gaussiano de desvio `sigma`
/// (Kutskir, "Fastest Gaussian blur").
fn box_radii(sigma: f32) -> [usize; 3] {
    let n = 3.0f32;
    let ideal = (12.0 * sigma * sigma / n + 1.0).sqrt();
    let mut wl = ideal.floor() as i32;
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wl = wl.max(1);
    let wu = wl + 2;
    let (wlf, s2) = (wl as f32, sigma * sigma);
    let m = ((12.0 * s2 - n * wlf * wlf - 4.0 * n * wlf - 3.0 * n) / (-4.0 * wlf - 4.0)).round();
    let mut out = [0usize; 3];
    for (i, o) in out.iter_mut().enumerate() {
        let size = if (i as f32) < m { wl } else { wu };
        *o = ((size - 1) / 2) as usize;
    }
    out
}

/// Média em caixa de raio `r` (zero fora), de `src` para `dst`.
fn box_pass(src: &[f32], dst: &mut [f32], r: usize) {
    let n = src.len();
    let k = 1.0 / (2 * r + 1) as f32;
    let mut sum: f32 = src[..r.min(n)].iter().sum();
    for i in 0..n {
        if i + r < n {
            sum += src[i + r];
        }
        dst[i] = sum * k;
        if i >= r {
            sum -= src[i - r];
        }
    }
}

/// Desfoque gaussiano aproximado de desvio `sigma` (px), no lugar. A
/// máscara precisa ter margem de ~3σ para o espalhamento.
pub(crate) fn blur(m: &mut Mask, sigma: f32) {
    if sigma.is_nan() || sigma < 0.25 || m.w == 0 || m.h == 0 {
        return;
    }
    let radii = box_radii(sigma);
    let (w, h) = (m.w, m.h);
    let mut a = vec![0.0f32; w.max(h)];
    let mut b = vec![0.0f32; w.max(h)];
    for y in 0..h {
        let row = &mut m.a[y * w..(y + 1) * w];
        a[..w].copy_from_slice(row);
        for &r in &radii {
            box_pass(&a[..w], &mut b[..w], r);
            std::mem::swap(&mut a, &mut b);
        }
        row.copy_from_slice(&a[..w]);
    }
    for x in 0..w {
        for y in 0..h {
            a[y] = m.a[y * w + x];
        }
        for &r in &radii {
            box_pass(&a[..h], &mut b[..h], r);
            std::mem::swap(&mut a, &mut b);
        }
        for y in 0..h {
            m.a[y * w + x] = a[y];
        }
    }
}

/// Desloca a máscara por (fx, fy) ∈ [0, 1) com interpolação bilinear (a
/// borda direita/inferior precisa de 1 px de margem vazia).
pub(crate) fn shift_frac(m: &mut Mask, fx: f32, fy: f32) {
    if fx <= 0.0 && fy <= 0.0 {
        return;
    }
    let (w, h) = (m.w, m.h);
    let src = m.a.clone();
    let get = |x: usize, y: usize| src[y * w + x];
    for y in 0..h {
        for x in 0..w {
            let (x1, y1) = (x.saturating_sub(1), y.saturating_sub(1));
            let a = get(x, y);
            let l = if x > 0 { get(x1, y) } else { 0.0 };
            let t = if y > 0 { get(x, y1) } else { 0.0 };
            let tl = if x > 0 && y > 0 { get(x1, y1) } else { 0.0 };
            let top = tl * fx + t * (1.0 - fx);
            let cur = l * fx + a * (1.0 - fx);
            m.a[y * w + x] = top * fy + cur * (1.0 - fy);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::IRect;

    #[test]
    fn blur_keeps_mass() {
        let mut m = Mask::new(IRect::new(0, 0, 41, 41));
        m.a[20 * 41 + 20] = 1.0;
        blur(&mut m, 3.0);
        let total: f32 = m.a.iter().sum();
        assert!((total - 1.0).abs() < 1e-3, "{total}");
        assert!(m.a[20 * 41 + 20] > m.a[20 * 41 + 25]);
        let mut s = Mask::new(IRect::new(0, 0, 3, 1));
        s.a[0] = 1.0;
        shift_frac(&mut s, 0.5, 0.0);
        assert_eq!(s.a, vec![0.5, 0.5, 0.0]);
    }
}
