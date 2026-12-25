//! Efeitos: desfoque (três caixas ≈ gaussiano), máscaras de sombra com
//! cache, matriz de cor dos filtros e modos de mistura.
//!
//! O desfoque usa três passadas de média em caixa por eixo (custo
//! independente do raio) e, para desvios grandes, trabalha numa cópia
//! reduzida da imagem: o resultado é indistinguível e o custo cai com o
//! quadrado do fator.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rush_gfx::{Blend, Filter, Radii, Rect};

// ------------------------------------------------------------- desfoque

/// Raios das três caixas que aproximam um gaussiano de desvio `sigma`
/// (Kutskir, "Fastest Gaussian blur").
pub(crate) fn box_radii(sigma: f32) -> [usize; 3] {
    let n = 3.0f32;
    let ideal = (12.0 * sigma * sigma / n + 1.0).sqrt();
    let mut wl = ideal.floor() as i32;
    if wl % 2 == 0 {
        wl -= 1;
    }
    let wl = wl.max(1);
    let wu = wl + 2;
    let wlf = wl as f32;
    let m = ((12.0 * sigma * sigma - n * wlf * wlf - 4.0 * n * wlf - 3.0 * n) / (-4.0 * wlf - 4.0))
        .round() as i32;
    let mut out = [0usize; 3];
    for (i, o) in out.iter_mut().enumerate() {
        let size = if (i as i32) < m { wl } else { wu };
        *o = ((size - 1) / 2) as usize;
    }
    out
}

/// Alcance total do desfoque em pixels (soma dos raios das caixas).
pub(crate) fn blur_extent(sigma: f32) -> i32 {
    if sigma < 0.3 {
        return 0;
    }
    box_radii(sigma).iter().sum::<usize>() as i32 + 1
}

/// Uma passada de média em caixa de raio `r` numa linha (fora = 0).
fn box_line(src: &[u8], dst: &mut [u8], r: usize, prefix: &mut Vec<u32>) {
    let n = src.len();
    prefix.clear();
    prefix.push(0);
    let mut acc = 0u32;
    for &v in src {
        acc += v as u32;
        prefix.push(acc);
    }
    let w = (2 * r + 1) as u32;
    for (i, d) in dst.iter_mut().enumerate() {
        let lo = i.saturating_sub(r);
        let hi = (i + r + 1).min(n);
        *d = ((prefix[hi] - prefix[lo] + w / 2) / w) as u8;
    }
}

/// Desfoca um plano de 8 bits (`w` × `h`) com desvio `sigma` em px.
pub(crate) fn blur_plane(p: &mut [u8], w: usize, h: usize, sigma: f32) {
    if sigma < 0.3 || w == 0 || h == 0 {
        return;
    }
    let radii = box_radii(sigma);
    let mut prefix = Vec::with_capacity(w.max(h) + 1);
    let mut tmp = vec![0u8; w.max(h)];
    for row in p.chunks_exact_mut(w) {
        for &r in &radii {
            box_line(row, &mut tmp[..w], r, &mut prefix);
            row.copy_from_slice(&tmp[..w]);
        }
    }
    let mut col = vec![0u8; h];
    for x in 0..w {
        for (y, c) in col.iter_mut().enumerate() {
            *c = p[y * w + x];
        }
        for &r in &radii {
            box_line(&col, &mut tmp[..h], r, &mut prefix);
            col.copy_from_slice(&tmp[..h]);
        }
        for (y, c) in col.iter().enumerate() {
            p[y * w + x] = *c;
        }
    }
}

/// Fator de redução usado para desfocar com desvio `sigma`.
fn downsample_factor(sigma: f32) -> usize {
    let mut f = 1;
    while f < 8 && sigma / (f * 2) as f32 >= 2.0 {
        f *= 2;
    }
    f
}

/// Desfoca pixels pré-multiplicados 0xAARRGGBB (fora da imagem = transparente).
pub(crate) fn blur_rgba(px: &mut [u32], w: usize, h: usize, sigma: f32) {
    if sigma < 0.3 || w == 0 || h == 0 {
        return;
    }
    let f = downsample_factor(sigma);
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    // Planos (reduzidos se f > 1), um por canal.
    let mut planes = vec![vec![0u8; sw * sh]; 4];
    if f == 1 {
        for (i, &p) in px.iter().enumerate() {
            for (c, plane) in planes.iter_mut().enumerate() {
                plane[i] = (p >> (24 - 8 * c)) as u8;
            }
        }
    } else {
        let mut acc = vec![[0u32; 4]; sw];
        let n = (f * f) as u32;
        for by in 0..sh {
            acc.iter_mut().for_each(|a| *a = [0; 4]);
            for y in by * f..((by + 1) * f).min(h) {
                for (a, ps) in acc.iter_mut().zip(px[y * w..(y + 1) * w].chunks(f)) {
                    for p in ps {
                        for (c, v) in a.iter_mut().enumerate() {
                            *v += (p >> (24 - 8 * c)) & 0xff;
                        }
                    }
                }
            }
            for (bx, a) in acc.iter().enumerate() {
                for (c, plane) in planes.iter_mut().enumerate() {
                    plane[by * sw + bx] = ((a[c] + n / 2) / n) as u8;
                }
            }
        }
    }
    for plane in &mut planes {
        blur_plane(plane, sw, sh, sigma / f as f32);
    }
    if f == 1 {
        for (i, p) in px.iter_mut().enumerate() {
            *p = (planes[0][i] as u32) << 24
                | (planes[1][i] as u32) << 16
                | (planes[2][i] as u32) << 8
                | planes[3][i] as u32;
        }
        return;
    }
    // Amplia de volta (bilinear).
    let inv = 1.0 / f as f32;
    let xs: Vec<(usize, usize, u32)> = (0..w)
        .map(|x| {
            let fx = ((x as f32 + 0.5) * inv - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            (x0, (x0 + 1).min(sw - 1), ((fx - x0 as f32) * 256.0) as u32)
        })
        .collect();
    // Cada linha reduzida é esticada na largura uma vez só, e serve às `f`
    // linhas que caem entre ela e a seguinte.
    let stretch = |row: usize, out: &mut [u16]| {
        let at = row * sw;
        let [a, r, g, b] = [0, 1, 2, 3].map(|c: usize| &planes[c][at..at + sw]);
        for (o, &(x0, x1, tx)) in out.chunks_exact_mut(4).zip(&xs) {
            let mix = |p: &[u8]| (p[x0] as u32 * (256 - tx) + p[x1] as u32 * tx) as u16;
            o.copy_from_slice(&[mix(b), mix(g), mix(r), mix(a)]);
        }
    };
    let (mut top, mut bot) = (vec![0u16; w * 4], vec![0u16; w * 4]);
    let mut held = (usize::MAX, usize::MAX);
    for (y, line) in px.chunks_exact_mut(w).take(h).enumerate() {
        let fy = ((y as f32 + 0.5) * inv - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = ((fy - y0 as f32) * 256.0) as u32;
        if held != (y0, y1) {
            if held.1 == y0 {
                std::mem::swap(&mut top, &mut bot);
            } else {
                stretch(y0, &mut top);
            }
            stretch(y1, &mut bot);
            held = (y0, y1);
        }
        let rows = top.chunks_exact(4).zip(bot.chunks_exact(4));
        for (o, (t, b)) in line.iter_mut().zip(rows) {
            let v = [0, 1, 2, 3]
                .map(|c| ((t[c] as u32 * (256 - ty) + b[c] as u32 * ty + 32768) >> 16) as u8);
            *o = u32::from_le_bytes(v);
        }
    }
}

/// Desfoca um plano de alfa, reduzindo a resolução para desvios grandes.
pub(crate) fn blur_alpha(p: &mut [u8], w: usize, h: usize, sigma: f32) {
    if sigma < 0.3 || w == 0 || h == 0 {
        return;
    }
    let f = downsample_factor(sigma);
    if f == 1 {
        blur_plane(p, w, h, sigma);
        return;
    }
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut small = vec![0u32; sw * sh];
    for y in 0..h {
        for x in 0..w {
            small[(y / f) * sw + x / f] += p[y * w + x] as u32;
        }
    }
    let n = (f * f) as u32;
    let mut s: Vec<u8> = small.iter().map(|v| ((v + n / 2) / n) as u8).collect();
    blur_plane(&mut s, sw, sh, sigma / f as f32);
    let inv = 1.0 / f as f32;
    for y in 0..h {
        let fy = ((y as f32 + 0.5) * inv - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let ty = fy - y0 as f32;
        for x in 0..w {
            let fx = ((x as f32 + 0.5) * inv - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let tx = fx - x0 as f32;
            let g = |yy: usize, xx: usize| s[yy * sw + xx] as f32;
            let top = g(y0, x0) + (g(y0, x1) - g(y0, x0)) * tx;
            let bot = g(y1, x0) + (g(y1, x1) - g(y1, x0)) * tx;
            p[y * w + x] = (top + (bot - top) * ty + 0.5) as u8;
        }
    }
}

// ------------------------------------------------------ geometria e máscaras

/// Cobertura (0..1) do pixel de centro (`px`, `py`) num retângulo de cantos
/// arredondados, com antisserrilhado nas bordas retas e nos cantos.
#[inline]
pub(crate) fn rrect_cov(px: f32, py: f32, r: &Rect, radius: f32) -> f32 {
    let fx = (px - r.x + 0.5).clamp(0.0, 1.0) * (r.right() - px + 0.5).clamp(0.0, 1.0);
    let fy = (py - r.y + 0.5).clamp(0.0, 1.0) * (r.bottom() - py + 0.5).clamp(0.0, 1.0);
    let edge = fx * fy;
    if edge <= 0.0 || radius < 0.5 {
        return edge;
    }
    let cx = if px < r.x + radius {
        r.x + radius
    } else if px > r.right() - radius {
        r.right() - radius
    } else {
        return edge;
    };
    let cy = if py < r.y + radius {
        r.y + radius
    } else if py > r.bottom() - radius {
        r.bottom() - radius
    } else {
        return edge;
    };
    let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - radius;
    edge.min((0.5 - d).clamp(0.0, 1.0))
}

/// Cobertura (0..1) do ponto (`dx`, `dy`), relativo ao centro de um canto de
/// raios `rx` × `ry`, na curva do canto (sem as bordas retas). Circular:
/// distância exata; elíptico: distância aproximada pelo gradiente.
#[inline]
pub(crate) fn corner_cov(dx: f32, dy: f32, rx: f32, ry: f32) -> f32 {
    if rx < 0.5 || ry < 0.5 {
        return 1.0;
    }
    if (rx - ry).abs() < 1e-3 {
        let d = (dx * dx + dy * dy).sqrt() - rx;
        return (0.5 - d).clamp(0.0, 1.0);
    }
    let (nx, ny) = (dx / rx, dy / ry);
    let g = nx * nx + ny * ny - 1.0;
    let grad = 2.0 * ((nx / rx).powi(2) + (ny / ry).powi(2)).sqrt();
    if grad < 1e-6 {
        return 1.0;
    }
    (0.5 - g / grad).clamp(0.0, 1.0)
}

/// Cobertura só dos cantos de um retângulo com raios `radii` (1 fora deles).
#[inline]
pub(crate) fn corners_cov(px: f32, py: f32, r: &Rect, radii: &Radii) -> f32 {
    let (x, y) = (&radii.x, &radii.y);
    let (rx, ry, cx, cy) = if px < r.x + x[0] && py < r.y + y[0] {
        (x[0], y[0], r.x + x[0], r.y + y[0])
    } else if px > r.right() - x[1] && py < r.y + y[1] {
        (x[1], y[1], r.right() - x[1], r.y + y[1])
    } else if px > r.right() - x[2] && py > r.bottom() - y[2] {
        (x[2], y[2], r.right() - x[2], r.bottom() - y[2])
    } else if px < r.x + x[3] && py > r.bottom() - y[3] {
        (x[3], y[3], r.x + x[3], r.bottom() - y[3])
    } else {
        return 1.0;
    };
    corner_cov(px - cx, py - cy, rx, ry)
}

/// Como [`rrect_cov`], com um raio por canto (e cantos elípticos). Raios
/// iguais caem no caminho de raio único (resultado idêntico).
#[inline]
pub(crate) fn rrect_cov_radii(px: f32, py: f32, r: &Rect, radii: &Radii) -> f32 {
    if let Some(u) = radii.as_uniform() {
        return rrect_cov(px, py, r, u);
    }
    let fx = (px - r.x + 0.5).clamp(0.0, 1.0) * (r.right() - px + 0.5).clamp(0.0, 1.0);
    let fy = (py - r.y + 0.5).clamp(0.0, 1.0) * (r.bottom() - py + 0.5).clamp(0.0, 1.0);
    let edge = fx * fy;
    if edge <= 0.0 {
        return edge;
    }
    edge.min(corners_cov(px, py, r, radii))
}

/// Os pixels de `x0..x1` da linha `y` que a forma cobre por inteiro
/// ([`rrect_cov_radii`] igual a 1). Vazia, começa e termina em `x0`.
pub(crate) fn full_span(r: &Rect, radii: &Radii, y: i32, x0: i32, x1: i32) -> (i32, i32) {
    let py = y as f32 + 0.5;
    if x1 <= x0 || py < r.y + 0.5 || py > r.bottom() - 0.5 {
        return (x0, x0);
    }
    let (rx, ry) = (&radii.x, &radii.y);
    let round = py < r.y + ry[0].max(ry[1]) || py > r.bottom() - ry[2].max(ry[3]);
    let (left, right) = match round {
        true => (rx[0].max(rx[3]).max(0.5), rx[1].max(rx[2]).max(0.5)),
        false => (0.5, 0.5),
    };
    // Um pixel a menos de cada lado: as contas acima arredondam.
    let a = ((r.x + left - 0.5).ceil() as i32 + 1).clamp(x0, x1);
    let b = ((r.right() - right + 0.5).floor() as i32 - 1).clamp(x0, x1);
    match a < b {
        true => (a, b),
        false => (x0, x0),
    }
}

/// Faixa horizontal [x0, x1) de pixels da linha de centro `py` que estão
/// dentro da forma com folga de `margin` px (cobertura certamente 1).
pub(crate) fn interior_span(r: &Rect, radius: f32, margin: f32, py: f32) -> Option<(i32, i32)> {
    let (x0, x1) = if py > r.y + margin + radius && py < r.bottom() - margin - radius {
        (r.x + margin, r.right() - margin)
    } else if py > r.y + margin && py < r.bottom() - margin {
        (r.x + margin + radius, r.right() - margin - radius)
    } else {
        return None;
    };
    let (a, b) = (x0.ceil() as i32, x1.floor() as i32);
    (b > a).then_some((a, b))
}

/// Máscara desfocada de um retângulo arredondado numa grade. Linhas e
/// colunas do miolo (onde o perfil não muda) são guardadas uma vez só
/// ("nine-patch"): o tamanho não depende do tamanho do elemento.
pub(crate) struct Mask {
    w: usize,
    h: usize,
    data: Vec<u8>,
    ax: i32,
    skip_x: i32,
    ay: i32,
    skip_y: i32,
}

#[inline]
fn remap(i: i32, a: i32, skip: i32) -> i32 {
    if i <= a {
        i
    } else if i <= a + skip {
        a
    } else {
        i - skip
    }
}

impl Mask {
    /// Valor (0..=255) no pixel (`i`, `j`) da grade completa.
    #[inline]
    pub(crate) fn at(&self, i: i32, j: i32) -> u32 {
        let x = remap(i, self.ax, self.skip_x);
        let y = remap(j, self.ay, self.skip_y);
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return 0;
        }
        self.data[y as usize * self.w + x as usize] as u32
    }

    /// Linha `j` da grade completa (vazia fora da máscara).
    #[inline]
    pub(crate) fn row(&self, j: i32) -> &[u8] {
        let y = remap(j, self.ay, self.skip_y);
        if y < 0 || y >= self.h as i32 {
            return &[];
        }
        &self.data[y as usize * self.w..(y as usize + 1) * self.w]
    }

    /// Valor na coluna `i` da grade completa de uma linha dada por [`Mask::row`].
    #[inline]
    pub(crate) fn in_row(&self, row: &[u8], i: i32) -> u32 {
        let x = remap(i, self.ax, self.skip_x);
        if x < 0 || x as usize >= row.len() {
            return 0;
        }
        row[x as usize] as u32
    }

    fn bytes(&self) -> usize {
        self.data.len() + 64
    }
}

/// Faixa colapsável [a, a + skip] num eixo: colunas cuja janela de
/// desfoque só vê a parte reta da forma.
fn collapse(start: f32, len: f32, radius: f32, k: i32, grid: i32) -> (i32, i32) {
    let a = ((start + radius).ceil() as i32 + k).max(k);
    let b = ((start + len - radius).floor() as i32 - k - 1).min(grid - 1 - k);
    if b - a > 1 {
        (a, b - a)
    } else {
        (grid, 0)
    }
}

const MASK_CACHE_BYTES: usize = 4 << 20;

#[derive(Default)]
struct MaskCache {
    map: HashMap<[i32; 15], Rc<Mask>>,
    bytes: usize,
}

thread_local! {
    static MASKS: RefCell<MaskCache> = RefCell::new(MaskCache::default());
}

/// Máscara de `shape` (coordenadas da grade `gw` × `gh`, cantos `radii`)
/// desfocada com desvio `sigma`. Reaproveita máscaras iguais (cartões
/// repetidos) num cache de no máximo 4 MiB.
pub(crate) fn rrect_mask(gw: i32, gh: i32, shape: Rect, radii: &Radii, sigma: f32) -> Rc<Mask> {
    let k = blur_extent(sigma);
    let radius = radii.max();
    let (ax, skip_x) = collapse(shape.x, shape.w, radius, k, gw);
    let (ay, skip_y) = collapse(shape.y, shape.h, radius, k, gh);
    let q = |v: f32| (v * 64.0).round() as i32;
    let key = [
        gw - skip_x,
        gh - skip_y,
        q(shape.x),
        q(shape.y),
        q(shape.w) - skip_x * 64,
        q(shape.h) - skip_y * 64,
        q(sigma),
        q(radii.x[0]),
        q(radii.x[1]),
        q(radii.x[2]),
        q(radii.x[3]),
        q(radii.y[0]),
        q(radii.y[1]),
        q(radii.y[2]),
        q(radii.y[3]),
    ];
    if let Some(m) = MASKS.with(|c| c.borrow().map.get(&key).cloned()) {
        return m;
    }
    let (w, h) = ((gw - skip_x).max(0) as usize, (gh - skip_y).max(0) as usize);
    let mut data = vec![0u8; w * h];
    let unmap = |j: i32, a: i32, skip: i32| if j <= a { j } else { j + skip };
    for y in 0..h {
        let py = unmap(y as i32, ay, skip_y) as f32 + 0.5;
        for x in 0..w {
            let px = unmap(x as i32, ax, skip_x) as f32 + 0.5;
            data[y * w + x] = (rrect_cov_radii(px, py, &shape, radii) * 255.0 + 0.5) as u8;
        }
    }
    blur_plane(&mut data, w, h, sigma);
    let m = Rc::new(Mask {
        w,
        h,
        data,
        ax,
        skip_x,
        ay,
        skip_y,
    });
    MASKS.with(|c| {
        let mut c = c.borrow_mut();
        if c.bytes + m.bytes() > MASK_CACHE_BYTES {
            c.map.clear();
            c.bytes = 0;
        }
        if m.bytes() <= MASK_CACHE_BYTES / 4 {
            c.bytes += m.bytes();
            c.map.insert(key, m.clone());
        }
    });
    m
}

// ----------------------------------------------------------- matriz de cor

/// Matriz de cor 4×5 (linhas r, g, b, a; colunas r, g, b, a, deslocamento),
/// sobre cores não pré-multiplicadas em 0..1.
pub(crate) type ColorMatrix = [[f32; 5]; 4];

const IDENTITY: ColorMatrix = [
    [1.0, 0.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 0.0, 1.0, 0.0],
];

fn rgb_matrix(m: [[f32; 3]; 3]) -> ColorMatrix {
    let mut out = IDENTITY;
    for (i, row) in m.iter().enumerate() {
        out[i][..3].copy_from_slice(row);
    }
    out
}

/// Matriz de um filtro de cor (spec Filter Effects, seção 13); `None` para
/// desfoque e sombra.
pub(crate) fn filter_matrix(f: &Filter) -> Option<ColorMatrix> {
    Some(match *f {
        Filter::Brightness(k) => {
            let mut m = IDENTITY;
            for (i, row) in m.iter_mut().enumerate().take(3) {
                row[i] = k;
            }
            m
        }
        Filter::Contrast(k) => {
            let mut m = IDENTITY;
            for (i, row) in m.iter_mut().enumerate().take(3) {
                row[i] = k;
                row[4] = 0.5 - 0.5 * k;
            }
            m
        }
        Filter::Opacity(k) => {
            let mut m = IDENTITY;
            m[3][3] = k;
            m
        }
        Filter::Invert(k) => {
            let mut m = IDENTITY;
            for (i, row) in m.iter_mut().enumerate().take(3) {
                row[i] = 1.0 - 2.0 * k;
                row[4] = k;
            }
            m
        }
        Filter::Grayscale(k) => {
            let a = 1.0 - k;
            rgb_matrix([
                [
                    0.2126 + 0.7874 * a,
                    0.7152 - 0.7152 * a,
                    0.0722 - 0.0722 * a,
                ],
                [
                    0.2126 - 0.2126 * a,
                    0.7152 + 0.2848 * a,
                    0.0722 - 0.0722 * a,
                ],
                [
                    0.2126 - 0.2126 * a,
                    0.7152 - 0.7152 * a,
                    0.0722 + 0.9278 * a,
                ],
            ])
        }
        Filter::Sepia(k) => {
            let a = 1.0 - k;
            rgb_matrix([
                [0.393 + 0.607 * a, 0.769 - 0.769 * a, 0.189 - 0.189 * a],
                [0.349 - 0.349 * a, 0.686 + 0.314 * a, 0.168 - 0.168 * a],
                [0.272 - 0.272 * a, 0.534 - 0.534 * a, 0.131 + 0.869 * a],
            ])
        }
        Filter::Saturate(s) => rgb_matrix([
            [0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s],
            [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s],
            [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s],
        ]),
        Filter::HueRotate(deg) => {
            let (s, c) = deg.to_radians().sin_cos();
            rgb_matrix([
                [
                    0.213 + c * 0.787 - s * 0.213,
                    0.715 - c * 0.715 - s * 0.715,
                    0.072 - c * 0.072 + s * 0.928,
                ],
                [
                    0.213 - c * 0.213 + s * 0.143,
                    0.715 + c * 0.285 + s * 0.140,
                    0.072 - c * 0.072 - s * 0.283,
                ],
                [
                    0.213 - c * 0.213 - s * 0.787,
                    0.715 - c * 0.715 + s * 0.715,
                    0.072 + c * 0.928 + s * 0.072,
                ],
            ])
        }
        Filter::Blur(_) | Filter::DropShadow(_) | Filter::Stroke { .. } => return None,
    })
}

/// `b · a`: aplica `a` e depois `b`.
pub(crate) fn matrix_then(b: &ColorMatrix, a: &ColorMatrix) -> ColorMatrix {
    let mut out = [[0.0; 5]; 4];
    for i in 0..4 {
        for j in 0..5 {
            let mut v: f32 = (0..4).map(|k| b[i][k] * a[k][j]).sum();
            if j == 4 {
                v += b[i][4];
            }
            out[i][j] = v;
        }
    }
    out
}

/// Aplica a matriz a pixels pré-multiplicados. `opaque` trata o alfa
/// ausente (buffer da janela, 0x00RRGGBB) como 255 e não o grava.
pub(crate) fn apply_matrix(px: &mut [u32], m: &ColorMatrix, opaque: bool) {
    for p in px.iter_mut() {
        let a = if opaque { 255 } else { *p >> 24 };
        if a == 0 && m[3][4] <= 0.0 {
            continue;
        }
        let af = a as f32 / 255.0;
        let un = |sh: u32| {
            if a == 0 {
                0.0
            } else {
                ((*p >> sh) & 0xff) as f32 / 255.0 / af
            }
        };
        let c = [un(16), un(8), un(0), af];
        let mut o = [0.0f32; 4];
        for (i, row) in m.iter().enumerate() {
            o[i] = (row[0] * c[0] + row[1] * c[1] + row[2] * c[2] + row[3] * c[3] + row[4])
                .clamp(0.0, 1.0);
        }
        let oa = if opaque { 1.0 } else { o[3] };
        let ch = |v: f32| ((v * oa * 255.0) + 0.5) as u32;
        let alpha = if opaque { 0 } else { ch(1.0) };
        *p = (alpha << 24) | (ch(o[0]) << 16) | (ch(o[1]) << 8) | ch(o[2]);
    }
}

// ------------------------------------------------------- modos de mistura

/// Luminância (Rec. 601, como na especificação de compositing).
#[inline]
fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    c.map(|v| {
        let mut v = v;
        if n < 0.0 && l - n > 1e-6 {
            v = l + (v - l) * l / (l - n);
        }
        if x > 1.0 && x - l > 1e-6 {
            v = l + (v - l) * (1.0 - l) / (x - l);
        }
        v
    })
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color(c.map(|v| v + d))
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let (n, x) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    if x - n <= 1e-6 {
        return [0.0; 3];
    }
    c.map(|v| (v - n) * s / (x - n))
}

/// Função de mistura B(Cb, Cs) de um canal (modos separáveis).
#[inline]
fn blend_channel(mode: Blend, b: f32, s: f32) -> f32 {
    let multiply = |b: f32, s: f32| b * s;
    let screen = |b: f32, s: f32| b + s - b * s;
    let hard = |b: f32, s: f32| {
        if s <= 0.5 {
            multiply(b, 2.0 * s)
        } else {
            screen(b, 2.0 * s - 1.0)
        }
    };
    match mode {
        Blend::Multiply => multiply(b, s),
        Blend::Screen => screen(b, s),
        Blend::Overlay => hard(s, b),
        Blend::Darken => b.min(s),
        Blend::Lighten => b.max(s),
        Blend::ColorDodge => {
            if b <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }
        Blend::ColorBurn => {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }
        Blend::HardLight => hard(b, s),
        Blend::SoftLight => {
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                let d = if b <= 0.25 {
                    ((16.0 * b - 12.0) * b + 4.0) * b
                } else {
                    b.sqrt()
                };
                b + (2.0 * s - 1.0) * (d - b)
            }
        }
        Blend::Difference => (b - s).abs(),
        Blend::Exclusion => b + s - 2.0 * b * s,
        _ => s,
    }
}

/// B(Cb, Cs) com cores não pré-multiplicadas (0..1).
pub(crate) fn blend_rgb(mode: Blend, b: [f32; 3], s: [f32; 3]) -> [f32; 3] {
    match mode {
        Blend::Hue => set_lum(set_sat(s, sat(b)), lum(b)),
        Blend::Saturation => set_lum(set_sat(b, sat(s)), lum(b)),
        Blend::Color => set_lum(s, lum(b)),
        Blend::Luminosity => set_lum(b, lum(s)),
        _ => [0, 1, 2].map(|i| blend_channel(mode, b[i], s[i])),
    }
}

/// Compõe `src` (pré-multiplicado, cobertura `k` 0..=256) sobre `dst` com o
/// modo `mode` (W3C Compositing: co = cs·(1−αb) + cb·(1−αs) + αs·αb·B).
/// `layer`: destino pré-multiplicado com alfa; senão, opaco (0x00RRGGBB).
pub(crate) fn blend_px(dst: u32, src: u32, k: u32, mode: Blend, layer: bool) -> u32 {
    let kf = k.min(256) as f32 / 256.0;
    let ch = |v: u32, sh: u32| ((v >> sh) & 0xff) as f32 / 255.0;
    let sa = ch(src, 24) * kf;
    if sa <= 0.0 {
        return dst;
    }
    let cs = [ch(src, 16) * kf, ch(src, 8) * kf, ch(src, 0) * kf];
    let ba = if layer { ch(dst, 24) } else { 1.0 };
    let cb = [ch(dst, 16), ch(dst, 8), ch(dst, 0)];
    let us = cs.map(|c| (c / sa).min(1.0));
    let ub = if ba > 0.0 {
        cb.map(|c| (c / ba).min(1.0))
    } else {
        [0.0; 3]
    };
    let mixed = blend_rgb(mode, ub, us);
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let o = [0, 1, 2].map(|i| q((1.0 - ba) * cs[i] + (1.0 - sa) * cb[i] + sa * ba * mixed[i]));
    let rgb = (o[0] << 16) | (o[1] << 8) | o[2];
    if layer {
        (q(sa + ba - sa * ba) << 24) | rgb
    } else {
        rgb
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O miolo de cada linha tem cobertura 1, e quase nada de fora dele tem.
    #[test]
    fn the_full_span_is_fully_covered() {
        let mut seed = 5u32;
        let mut rnd = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        let (mut inside, mut missed) = (0, 0);
        for _ in 0..400 {
            let mut f = |n: u32| rnd(n * 4) as f32 / 4.0;
            let r = Rect::new(f(9), f(9), 1.0 + f(60), 1.0 + f(40));
            let half = r.w.min(r.h) / 2.0;
            let mut radii = Radii::uniform(f(20).min(half));
            if f(2) < 1.0 {
                radii.x = [0; 4].map(|_| f(20).min(half));
                radii.y = [0; 4].map(|_| f(20).min(half));
            }
            for y in -2..55 {
                let (x0, x1) = (3, 70);
                let (a, b) = full_span(&r, &radii, y, x0, x1);
                assert!(x0 <= a && a <= b && b <= x1);
                for x in x0..x1 {
                    let c = rrect_cov_radii(x as f32 + 0.5, y as f32 + 0.5, &r, &radii);
                    if (a..b).contains(&x) {
                        assert!(c > 0.999, "{r:?} {radii:?} ({x}, {y}): {c}");
                        inside += 1;
                    } else if c >= 1.0 {
                        missed += 1;
                    }
                }
            }
        }
        assert!(inside > missed, "{inside} por dentro, {missed} perdidos");
    }

    #[test]
    fn box_radii_match_sigma() {
        // A variância de três caixas de raio r é 3·r(r+1)/3 = r(r+1).
        for sigma in [1.0f32, 2.5, 6.0, 12.0] {
            let v: f32 = box_radii(sigma)
                .iter()
                .map(|&r| ((2 * r + 1).pow(2) - 1) as f32 / 12.0)
                .sum();
            assert!(
                (v.sqrt() - sigma).abs() < 0.6,
                "sigma {sigma}: {}",
                v.sqrt()
            );
        }
    }

    fn white_square(w: usize, x0: usize, x1: usize) -> Vec<u32> {
        let mut px = vec![0u32; w * w];
        for y in x0..x1 {
            for x in x0..x1 {
                px[y * w + x] = 0xffff_ffff;
            }
        }
        px
    }

    fn energy(px: &[u32]) -> f64 {
        px.iter().map(|p| (p >> 24) as f64).sum()
    }

    #[test]
    fn blur_keeps_energy_and_symmetry() {
        for sigma in [2.0f32, 5.0, 9.0] {
            let w = 64;
            let mut px = white_square(w, 24, 40);
            let before = energy(&px);
            blur_rgba(&mut px, w, w, sigma);
            let after = energy(&px);
            assert!(
                (after - before).abs() / before < 0.03,
                "sigma {sigma}: {before} → {after}"
            );
            // Simétrico em torno do centro (32, 32) nos dois eixos.
            for y in 0..w {
                for x in 0..w {
                    let a = px[y * w + x] >> 24;
                    let b = px[(w - 1 - y) * w + (w - 1 - x)] >> 24;
                    let c = px[x * w + y] >> 24;
                    assert!(a.abs_diff(b) <= 2, "simetria central em ({x},{y})");
                    assert!(a.abs_diff(c) <= 2, "simetria diagonal em ({x},{y})");
                }
            }
            // Espalhou: o centro perdeu um pouco, a borda ganhou.
            let at = |x: usize| px[32 * w + x] >> 24;
            assert!(at(32) > at(22) && at(22) > at(16));
            assert!(at(20) > 0);
            // Pré-multiplicado e branco: cor = alfa.
            let p = px[32 * w + 22];
            assert_eq!(p >> 24, p & 0xff);
        }
    }

    #[test]
    fn mask_nine_patch_matches_full() {
        // Forma grande o bastante para colapsar o miolo.
        let shape = Rect::new(20.0, 20.0, 200.0, 120.0);
        let m = rrect_mask(240, 160, shape, &Radii::uniform(12.0), 4.0);
        assert!(m.skip_x > 0 && m.skip_y > 0);
        assert!(m.w < 240);
        // Comparar com a máscara sem colapso (forma pequena demais para
        // colapsar não serve; computa direto).
        let mut full = vec![0u8; 240 * 160];
        for y in 0..160 {
            for x in 0..240 {
                full[y * 240 + x] =
                    (rrect_cov(x as f32 + 0.5, y as f32 + 0.5, &shape, 12.0) * 255.0 + 0.5) as u8;
            }
        }
        blur_plane(&mut full, 240, 160, 4.0);
        for y in 0..160 {
            for x in 0..240 {
                let a = m.at(x, y);
                let b = full[y as usize * 240 + x as usize] as u32;
                assert!(a.abs_diff(b) <= 1, "({x},{y}): {a} vs {b}");
            }
        }
        // Mesmos parâmetros: mesma máscara do cache.
        let again = rrect_mask(240, 160, shape, &Radii::uniform(12.0), 4.0);
        assert!(Rc::ptr_eq(&m, &again));
    }

    #[test]
    fn color_matrices() {
        let g = filter_matrix(&Filter::Grayscale(1.0)).unwrap();
        let mut px = [0xffff_0000u32];
        apply_matrix(&mut px, &g, false);
        let r = (px[0] >> 16) & 0xff;
        let gg = (px[0] >> 8) & 0xff;
        assert_eq!(r, gg, "cinza");
        assert_eq!(r, 54, "luminância do vermelho");
        let inv = filter_matrix(&Filter::Invert(1.0)).unwrap();
        let mut px = [0x00ff_ffffu32];
        apply_matrix(&mut px, &inv, true);
        assert_eq!(px[0], 0, "branco invertido, buffer opaco");
        let both = matrix_then(
            &filter_matrix(&Filter::Brightness(0.5)).unwrap(),
            &filter_matrix(&Filter::Opacity(0.5)).unwrap(),
        );
        let mut px = [0xffff_ffffu32];
        apply_matrix(&mut px, &both, false);
        assert_eq!(px[0] >> 24, 128);
        assert_eq!(px[0] & 0xff, 64, "pré-multiplicado: 0.5 × 0.5");
    }
}
