//! Conversão NV12 → RGBA8 com redução, em Rust puro e aritmética inteira.
//!
//! A redução é separável (vertical, depois horizontal) com filtro triangular
//! cuja largura acompanha o fator de redução, como o `Triangle` do Pillow e
//! do `image`: vira bilinear em 1:1 e uma média de área suave ao reduzir
//! muito, sem serrilhado. Luma e croma são reduzidos nos próprios planos (o
//! croma fica com metade da resolução do destino) e a conversão de cor é feita
//! numa passada final que lê cada par de pixels de luma com uma amostra de
//! croma.

use std::borrow::Cow;

/// Matriz de cor YUV → RGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YuvMatrix {
    /// ITU-R BT.601 (definição padrão, SD).
    Bt601,
    /// ITU-R BT.709 (alta definição).
    Bt709,
}

impl YuvMatrix {
    /// A matriz usual quando o fluxo não diz: BT.709 a partir de 720 linhas.
    pub fn default_for_height(height: u32) -> Self {
        if height >= 720 {
            YuvMatrix::Bt709
        } else {
            YuvMatrix::Bt601
        }
    }
}

/// Um quadro NV12 já recortado: `y` começa no primeiro pixel visível e `uv`
/// na amostra de croma correspondente (U e V intercalados, metade da
/// resolução nos dois eixos).
#[derive(Clone, Copy, Debug)]
pub struct Nv12<'a> {
    /// Plano de luma.
    pub y: &'a [u8],
    /// Distância, em bytes, entre linhas de luma.
    pub y_stride: usize,
    /// Plano de croma intercalado (U, V).
    pub uv: &'a [u8],
    /// Distância, em bytes, entre linhas de croma.
    pub uv_stride: usize,
    /// Largura visível em pixels.
    pub width: usize,
    /// Altura visível em pixels.
    pub height: usize,
}

/// Tamanho que cabe em `max_w`×`max_h` mantendo a proporção, sem ampliar.
/// Um limite 0 conta como "sem limite".
pub fn fit_size(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let max_w = if max_w == 0 { u32::MAX } else { max_w };
    let max_h = if max_h == 0 { u32::MAX } else { max_h };
    if w == 0 || h == 0 || (w <= max_w && h <= max_h) {
        return (w, h);
    }
    let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    let nw = ((w as f64 * scale).round() as u32).clamp(1, max_w);
    let nh = ((h as f64 * scale).round() as u32).clamp(1, max_h);
    (nw, nh)
}

/// Converte um quadro NV12 para RGBA8 opaco de `dst_w`×`dst_h`, reduzindo (ou
/// ampliando, bilinear) se o tamanho for outro. `full_range` diz se a luma vai
/// de 0 a 255 (senão, 16 a 235). Devolve `None` se os planos forem pequenos
/// demais para as dimensões declaradas.
pub fn nv12_to_rgba(
    src: &Nv12<'_>,
    matrix: YuvMatrix,
    full_range: bool,
    dst_w: u32,
    dst_h: u32,
) -> Option<Vec<u8>> {
    let (sw, sh) = (src.width, src.height);
    let (dw, dh) = (dst_w as usize, dst_h as usize);
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return None;
    }
    let (scw, sch) = (sw.div_ceil(2), sh.div_ceil(2));
    if !plane_fits(src.y, src.y_stride, sw, sh) || !plane_fits(src.uv, src.uv_stride, scw * 2, sch)
    {
        return None;
    }
    let job = Job {
        src,
        c: Coeffs::new(matrix, full_range),
        dw,
        dh,
    };
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: a CPU tem AVX2 (verificado logo acima).
        return Some(unsafe { job.run_avx2() });
    }
    Some(job.run())
}

/// Uma conversão. O corpo é compilado duas vezes: genérico e com AVX2 (os
/// laços de 32 bits só vetorizam bem com AVX2; o SSE2 da base x86-64 não tem
/// multiplicação nem mínimo/máximo de `i32` em SIMD).
struct Job<'a, 'b> {
    src: &'a Nv12<'b>,
    c: Coeffs,
    dw: usize,
    dh: usize,
}

impl Job<'_, '_> {
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    unsafe fn run_avx2(&self) -> Vec<u8> {
        self.run_inline()
    }

    fn run(&self) -> Vec<u8> {
        self.run_inline()
    }

    #[inline(always)]
    fn run_inline(&self) -> Vec<u8> {
        let (src, dw, dh) = (self.src, self.dw, self.dh);
        let (sw, sh) = (src.width, src.height);
        let (scw, sch) = (sw.div_ceil(2), sh.div_ceil(2));
        let (dcw, dch) = (dw.div_ceil(2), dh.div_ceil(2));
        let (luma, luma_stride) = resample(src.y, src.y_stride, sw, sh, 1, dw, dh);
        let (chroma, chroma_stride) = resample(src.uv, src.uv_stride, scw, sch, 2, dcw, dch);
        let mut out = vec![0u8; dw * dh * 4];
        // SAFETY: qualquer padrão de bits é um u32 válido; align_to_mut só
        // devolve no meio a parte alinhada a 4 bytes.
        let (prefix, words, _) = unsafe { out.align_to_mut::<u32>() };
        if prefix.is_empty() && words.len() >= dw * dh {
            self.convert_rows(
                &luma,
                luma_stride,
                &chroma,
                chroma_stride,
                &mut words[..dw * dh],
            );
        } else {
            let mut tmp = vec![0u32; dw * dh];
            self.convert_rows(&luma, luma_stride, &chroma, chroma_stride, &mut tmp);
            for (o, w) in out.chunks_exact_mut(4).zip(&tmp) {
                o.copy_from_slice(&w.to_ne_bytes());
            }
        }
        out
    }

    /// YUV → RGBA, um pixel por `u32` (bytes R, G, B, A na memória).
    #[inline(always)]
    fn convert_rows(
        &self,
        luma: &[u8],
        luma_stride: usize,
        chroma: &[u8],
        chroma_stride: usize,
        out: &mut [u32],
    ) {
        let (dw, c) = (self.dw, &self.c);
        let n = dw.div_ceil(2) * 2;
        // Termos de croma de cada pixel da linha (repetidos aos pares),
        // recalculados a cada duas linhas.
        let mut rt = vec![0i32; n];
        let mut gt = vec![0i32; n];
        let mut bt = vec![0i32; n];
        for (y, orow) in out.chunks_exact_mut(dw).enumerate() {
            if y % 2 == 0 {
                let uvrow = &chroma[(y / 2) * chroma_stride..][..n];
                for (((uv, r), g), b) in uvrow
                    .chunks_exact(2)
                    .zip(rt.chunks_exact_mut(2))
                    .zip(gt.chunks_exact_mut(2))
                    .zip(bt.chunks_exact_mut(2))
                {
                    let (tr, tg, tb) = c.chroma(uv[0], uv[1]);
                    r.fill(tr);
                    g.fill(tg);
                    b.fill(tb);
                }
            }
            let yrow = &luma[y * luma_stride..][..dw];
            let (rt, gt, bt) = (&rt[..dw], &gt[..dw], &bt[..dw]);
            for x in 0..dw {
                let l = c.ymul * (yrow[x] as i32 - c.yoff);
                let r = ((l + rt[x]) >> 16).clamp(0, 255) as u32;
                let g = ((l + gt[x]) >> 16).clamp(0, 255) as u32;
                let b = ((l + bt[x]) >> 16).clamp(0, 255) as u32;
                orow[x] = (r | (g << 8) | (b << 16) | 0xff00_0000).to_le();
            }
        }
    }
}

const HALF: i32 = 1 << 15;

fn clamp8(x: i32) -> u8 {
    x.clamp(0, 255) as u8
}

fn plane_fits(data: &[u8], stride: usize, row_bytes: usize, rows: usize) -> bool {
    stride >= row_bytes
        && (rows - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(row_bytes))
            .is_some_and(|need| data.len() >= need)
}

/// Coeficientes em ponto fixo 16.16.
struct Coeffs {
    ymul: i32,
    yoff: i32,
    rv: i32,
    gu: i32,
    gv: i32,
    bu: i32,
}

impl Coeffs {
    /// Termos de croma (R, G, B) já com o arredondamento.
    #[inline(always)]
    fn chroma(&self, u: u8, v: u8) -> (i32, i32, i32) {
        let u = u as i32 - 128;
        let v = v as i32 - 128;
        (
            self.rv * v + HALF,
            HALF - self.gu * u - self.gv * v,
            self.bu * u + HALF,
        )
    }

    fn new(matrix: YuvMatrix, full_range: bool) -> Self {
        let (kr, kb) = match matrix {
            YuvMatrix::Bt601 => (0.299, 0.114),
            YuvMatrix::Bt709 => (0.2126, 0.0722),
        };
        let kg = 1.0 - kr - kb;
        let (ys, cs, yoff) = if full_range {
            (1.0, 1.0, 0)
        } else {
            (255.0 / 219.0, 255.0 / 224.0, 16)
        };
        let fx = |v: f64| (v * 65536.0).round() as i32;
        Coeffs {
            ymul: fx(ys),
            yoff,
            rv: fx(2.0 * (1.0 - kr) * cs),
            gu: fx(2.0 * (1.0 - kb) * kb / kg * cs),
            gv: fx(2.0 * (1.0 - kr) * kr / kg * cs),
            bu: fx(2.0 * (1.0 - kb) * cs),
        }
    }
}

/// Precisão dos pesos da passada horizontal (acumula em `i32`).
const SHIFT: u32 = 14;
const ONE: i32 = 1 << SHIFT;

/// Precisão dos pesos da passada vertical: 8 bits, para acumular em `u16`
/// (255 × 256 + 128 cabe) e o laço virar SIMD.
const V_SHIFT: u32 = 8;

/// Pesos do filtro triangular para levar `src` amostras a `dst`. Toda saída
/// tem exatamente `n` pesos (com zeros nas pontas quando precisa), para os
/// laços internos terem tamanho fixo.
struct Taps {
    start: Vec<usize>,
    weights: Vec<i32>,
    n: usize,
}

impl Taps {
    fn new(src: usize, dst: usize, one: i32) -> Self {
        let scale = src as f64 / dst as f64;
        let support = scale.max(1.0);
        let mut per_out: Vec<(usize, Vec<i32>)> = Vec::with_capacity(dst);
        for i in 0..dst {
            let center = (i as f64 + 0.5) * scale;
            let mut lo = ((center - support).floor().max(0.0) as usize).min(src - 1);
            let hi = ((center + support).ceil() as usize).clamp(lo + 1, src);
            let mut ws: Vec<f64> = (lo..hi)
                .map(|x| (1.0 - ((x as f64 + 0.5 - center) / support).abs()).max(0.0))
                .collect();
            // Tira os pesos nulos das pontas.
            while ws.len() > 1 && ws[0] == 0.0 {
                ws.remove(0);
                lo += 1;
            }
            while ws.len() > 1 && ws[ws.len() - 1] == 0.0 {
                ws.pop();
            }
            let sum: f64 = ws.iter().sum();
            let mut q: Vec<i32> = if sum > 0.0 {
                ws.iter()
                    .map(|w| (w / sum * one as f64).round() as i32)
                    .collect()
            } else {
                vec![0; ws.len()]
            };
            // Ajusta o arredondamento para a soma dar exatamente `one`.
            let err = one - q.iter().sum::<i32>();
            let biggest = (0..q.len()).max_by_key(|&k| q[k]).unwrap_or(0);
            q[biggest] += err;
            per_out.push((lo, q));
        }
        let n = per_out
            .iter()
            .map(|(_, q)| q.len())
            .max()
            .unwrap_or(1)
            .min(src);
        let mut taps = Taps {
            start: Vec::with_capacity(dst),
            weights: vec![0; n * dst],
            n,
        };
        for (i, (lo, q)) in per_out.into_iter().enumerate() {
            // lo + len <= src, então a janela [start, start + n) cabe e
            // contém os pesos.
            let start = lo.min(src - n);
            let offset = lo - start;
            taps.start.push(start);
            taps.weights[i * n + offset..i * n + offset + q.len()].copy_from_slice(&q);
        }
        taps
    }
}

/// Redimensiona um plano de `sw`×`sh` amostras com `ch` canais intercalados.
/// Devolve o plano (emprestado se o tamanho já for o pedido) e o passo.
#[inline(always)]
fn resample(
    src: &[u8],
    stride: usize,
    sw: usize,
    sh: usize,
    ch: usize,
    dw: usize,
    dh: usize,
) -> (Cow<'_, [u8]>, usize) {
    let (mid, mid_stride) = if sh != dh {
        let row_bytes = sw * ch;
        let mut out = vec![0u8; row_bytes * dh];
        scale_vertical(src, stride, row_bytes, sh, dh, &mut out);
        (Cow::Owned(out), row_bytes)
    } else {
        (Cow::Borrowed(src), stride)
    };
    if sw == dw {
        return (mid, mid_stride);
    }
    let mut out = vec![0u8; dw * ch * dh];
    if ch == 1 {
        scale_horizontal::<1>(&mid, mid_stride, sw, dh, dw, &mut out);
    } else {
        scale_horizontal::<2>(&mid, mid_stride, sw, dh, dw, &mut out);
    }
    (Cow::Owned(out), dw * ch)
}

#[inline(always)]
fn scale_vertical(
    src: &[u8],
    stride: usize,
    row_bytes: usize,
    sh: usize,
    dh: usize,
    out: &mut [u8],
) {
    let taps = Taps::new(sh, dh, 1 << V_SHIFT);
    let n = taps.n;
    let mut acc = vec![0u16; row_bytes];
    for (j, orow) in out.chunks_exact_mut(row_bytes).enumerate() {
        acc.fill(1 << (V_SHIFT - 1));
        let start = taps.start[j];
        for (k, &w) in taps.weights[j * n..(j + 1) * n].iter().enumerate() {
            if w == 0 {
                continue;
            }
            let w = w as u16;
            let row = &src[(start + k) * stride..][..row_bytes];
            // Pesos não negativos que somam 256: a soma nunca passa de
            // 65408, então a aritmética de 16 bits não transborda.
            for (a, &p) in acc.iter_mut().zip(row) {
                *a = a.wrapping_add(w.wrapping_mul(p as u16));
            }
        }
        for (o, &a) in orow.iter_mut().zip(&acc) {
            *o = (a >> V_SHIFT) as u8;
        }
    }
}

#[inline(always)]
fn scale_horizontal<const CH: usize>(
    src: &[u8],
    stride: usize,
    sw: usize,
    rows: usize,
    dw: usize,
    out: &mut [u8],
) {
    let taps = Taps::new(sw, dw, ONE);
    let rows = Rows {
        src,
        stride,
        sw,
        rows,
        dw,
        taps: &taps,
    };
    // Tamanhos comuns com o número de pesos constante, para o compilador
    // desenrolar o laço interno.
    match taps.n {
        1 => rows.run::<CH>(1, out),
        2 => rows.run::<CH>(2, out),
        3 => rows.run::<CH>(3, out),
        4 => rows.run::<CH>(4, out),
        5 => rows.run::<CH>(5, out),
        6 => rows.run::<CH>(6, out),
        n => rows.run::<CH>(n, out),
    }
}

/// Entrada da passada horizontal.
struct Rows<'a> {
    src: &'a [u8],
    stride: usize,
    sw: usize,
    rows: usize,
    dw: usize,
    taps: &'a Taps,
}

impl Rows<'_> {
    #[inline(always)]
    fn run<const CH: usize>(&self, n: usize, out: &mut [u8]) {
        for y in 0..self.rows {
            let row = &self.src[y * self.stride..][..self.sw * CH];
            let orow = &mut out[y * self.dw * CH..][..self.dw * CH];
            for ((o, &start), ws) in orow
                .chunks_exact_mut(CH)
                .zip(&self.taps.start)
                .zip(self.taps.weights.chunks_exact(n))
            {
                let px = &row[start * CH..][..n * CH];
                let mut acc = [ONE / 2; CH];
                for k in 0..n {
                    for c in 0..CH {
                        acc[c] += ws[k] * px[k * CH + c] as i32;
                    }
                }
                for c in 0..CH {
                    o[c] = clamp8(acc[c] >> SHIFT);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, y: u8, u: u8, v: u8) -> (Vec<u8>, Vec<u8>) {
        let luma = vec![y; w * h];
        let chroma = [u, v].repeat(w.div_ceil(2) * h.div_ceil(2));
        (luma, chroma)
    }

    fn convert(w: usize, h: usize, yuv: (u8, u8, u8), dw: u32, dh: u32, m: YuvMatrix) -> Vec<u8> {
        let (luma, chroma) = solid(w, h, yuv.0, yuv.1, yuv.2);
        let src = Nv12 {
            y: &luma,
            y_stride: w,
            uv: &chroma,
            uv_stride: w.div_ceil(2) * 2,
            width: w,
            height: h,
        };
        nv12_to_rgba(&src, m, false, dw, dh).unwrap()
    }

    fn close(a: &[u8], b: [u8; 4]) {
        for px in a.chunks_exact(4) {
            for c in 0..4 {
                assert!((px[c] as i32 - b[c] as i32).abs() <= 2, "{px:?} != {b:?}");
            }
        }
    }

    #[test]
    fn known_colors() {
        let m = YuvMatrix::Bt601;
        close(
            &convert(4, 4, (235, 128, 128), 4, 4, m),
            [255, 255, 255, 255],
        );
        close(&convert(4, 4, (16, 128, 128), 4, 4, m), [0, 0, 0, 255]);
        close(&convert(4, 4, (81, 90, 240), 4, 4, m), [255, 0, 0, 255]);
        close(&convert(5, 3, (145, 54, 34), 5, 3, m), [0, 255, 0, 255]);
        close(&convert(4, 4, (41, 240, 110), 4, 4, m), [0, 0, 255, 255]);
        let m = YuvMatrix::Bt709;
        close(&convert(4, 4, (63, 102, 240), 4, 4, m), [255, 0, 0, 255]);
    }

    #[test]
    fn scaling_keeps_flat_color_and_size() {
        let out = convert(33, 17, (81, 90, 240), 10, 5, YuvMatrix::Bt601);
        assert_eq!(out.len(), 10 * 5 * 4);
        close(&out, [255, 0, 0, 255]);
        let out = convert(7, 7, (235, 128, 128), 3, 7, YuvMatrix::Bt601);
        close(&out, [255, 255, 255, 255]);
    }

    #[test]
    fn scaling_averages() {
        // Listras verticais pretas e brancas de 1 pixel viram cinza médio
        // (nas bordas o filtro é truncado; olha só o meio).
        let (w, h) = (16, 4);
        let luma: Vec<u8> = (0..w * h)
            .map(|i| if i % 2 == 0 { 16 } else { 235 })
            .collect();
        let chroma = vec![128u8; w * h / 2];
        let src = Nv12 {
            y: &luma,
            y_stride: w,
            uv: &chroma,
            uv_stride: w,
            width: w,
            height: h,
        };
        let out = nv12_to_rgba(&src, YuvMatrix::Bt601, false, 4, 1).unwrap();
        for px in out.chunks_exact(4).skip(1).take(2) {
            assert!((px[0] as i32 - 128).abs() <= 3, "{px:?}");
        }
    }

    #[test]
    fn rejects_short_planes() {
        let luma = vec![0u8; 10];
        let chroma = vec![0u8; 10];
        let src = Nv12 {
            y: &luma,
            y_stride: 4,
            uv: &chroma,
            uv_stride: 4,
            width: 4,
            height: 4,
        };
        assert!(nv12_to_rgba(&src, YuvMatrix::Bt601, false, 4, 4).is_none());
    }

    #[test]
    fn fit() {
        assert_eq!(fit_size(1920, 1080, 1280, 1280), (1280, 720));
        assert_eq!(fit_size(160, 90, 80, 80), (80, 45));
        assert_eq!(fit_size(160, 90, 0, 0), (160, 90));
        assert_eq!(fit_size(160, 90, 1000, 1000), (160, 90));
        assert_eq!(fit_size(1000, 10, 100, 100), (100, 1));
    }
}
