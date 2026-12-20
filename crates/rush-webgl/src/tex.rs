//! Formatos, imagens (níveis de textura e renderbuffers), conversão de
//! pixels na subida/leitura e amostragem com filtros e mipmaps.
//!
//! Toda imagem fica expandida para RGBA no armazenamento (`LUMINANCE` vira
//! `(L, L, L, 1)`, `ALPHA` vira `(0, 0, 0, A)`...), assim a amostragem e a
//! leitura não precisam saber do formato de origem. O tipo de armazenamento
//! segue a classe do formato: bytes normalizados, `f32`, inteiros, ou
//! profundidade/estêncil.

use crate::consts as gl;
use crate::glsl::vm::h2f;

/// Classe de armazenamento.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    U8,
    F32,
    I32,
    U32,
    Depth,
    DepthStencil,
    Stencil,
}

/// Informações de um formato interno.
#[derive(Clone, Copy, Debug)]
pub struct FmtInfo {
    pub store: Store,
    /// Componentes com dado (1..4) — o resto é preenchido na expansão.
    pub comps: u8,
    /// `LUMINANCE`/`LUMINANCE_ALPHA`/`ALPHA` (formatos legados).
    pub lum: bool,
    pub alpha_only: bool,
    pub srgb: bool,
    pub snorm: bool,
    /// Bits (r, g, b, a, profundidade, estêncil).
    pub bits: [u8; 6],
    pub renderable: bool,
    /// Filtro linear permitido (float32 depende de extensão).
    pub filterable: bool,
    /// Formato base (`RGBA`, `RED_INTEGER`...).
    pub base: u32,
}

// Formatos internos dos legados com float (EXT_texture_storage), usados
// como formato efetivo de `LUMINANCE`/`ALPHA` com `FLOAT`/`HALF_FLOAT_OES`.
pub const ALPHA32F: u32 = 0x8816;
pub const LUMINANCE32F: u32 = 0x8818;
pub const LUMINANCE_ALPHA32F: u32 = 0x8819;
pub const ALPHA16F: u32 = 0x881C;
pub const LUMINANCE16F: u32 = 0x881E;
pub const LUMINANCE_ALPHA16F: u32 = 0x881F;

/// Informações de um formato interno; `None` se desconhecido.
pub fn fmt_info(f: u32) -> Option<FmtInfo> {
    use Store::*;
    let c = |store, comps, bits: [u8; 6], renderable, filterable, base| FmtInfo {
        store,
        comps,
        lum: false,
        alpha_only: false,
        srgb: false,
        snorm: false,
        bits,
        renderable,
        filterable,
        base,
    };
    Some(match f {
        gl::RGBA | gl::RGBA8 => c(U8, 4, [8, 8, 8, 8, 0, 0], true, true, gl::RGBA),
        gl::RGB | gl::RGB8 => c(U8, 3, [8, 8, 8, 0, 0, 0], true, true, gl::RGB),
        gl::RGBA4 => c(U8, 4, [4, 4, 4, 4, 0, 0], true, true, gl::RGBA),
        gl::RGB5_A1 => c(U8, 4, [5, 5, 5, 1, 0, 0], true, true, gl::RGBA),
        gl::RGB565 => c(U8, 3, [5, 6, 5, 0, 0, 0], true, true, gl::RGB),
        gl::RGB10_A2 => c(U8, 4, [10, 10, 10, 2, 0, 0], true, true, gl::RGBA),
        gl::R8 => c(U8, 1, [8, 0, 0, 0, 0, 0], true, true, gl::RED),
        gl::RG8 => c(U8, 2, [8, 8, 0, 0, 0, 0], true, true, gl::RG),
        gl::LUMINANCE => FmtInfo {
            lum: true,
            ..c(U8, 1, [8, 0, 0, 0, 0, 0], false, true, gl::LUMINANCE)
        },
        gl::LUMINANCE_ALPHA => FmtInfo {
            lum: true,
            ..c(U8, 2, [8, 0, 0, 8, 0, 0], false, true, gl::LUMINANCE_ALPHA)
        },
        gl::ALPHA => FmtInfo {
            alpha_only: true,
            ..c(U8, 1, [0, 0, 0, 8, 0, 0], false, true, gl::ALPHA)
        },
        gl::SRGB8 | gl::SRGB => FmtInfo {
            srgb: true,
            ..c(U8, 3, [8, 8, 8, 0, 0, 0], false, true, gl::RGB)
        },
        gl::SRGB8_ALPHA8 | gl::SRGB_ALPHA_EXT => FmtInfo {
            srgb: true,
            ..c(U8, 4, [8, 8, 8, 8, 0, 0], true, true, gl::RGBA)
        },
        ALPHA32F | ALPHA16F => FmtInfo {
            alpha_only: true,
            ..c(F32, 1, [0, 0, 0, 32, 0, 0], false, f == ALPHA16F, gl::ALPHA)
        },
        LUMINANCE32F | LUMINANCE16F => FmtInfo {
            lum: true,
            ..c(
                F32,
                1,
                [32, 0, 0, 0, 0, 0],
                false,
                f == LUMINANCE16F,
                gl::LUMINANCE,
            )
        },
        LUMINANCE_ALPHA32F | LUMINANCE_ALPHA16F => FmtInfo {
            lum: true,
            ..c(
                F32,
                2,
                [32, 0, 0, 32, 0, 0],
                false,
                f == LUMINANCE_ALPHA16F,
                gl::LUMINANCE_ALPHA,
            )
        },
        gl::R8_SNORM => FmtInfo {
            snorm: true,
            ..c(F32, 1, [8, 0, 0, 0, 0, 0], false, true, gl::RED)
        },
        gl::RG8_SNORM => FmtInfo {
            snorm: true,
            ..c(F32, 2, [8, 8, 0, 0, 0, 0], false, true, gl::RG)
        },
        gl::RGB8_SNORM => FmtInfo {
            snorm: true,
            ..c(F32, 3, [8, 8, 8, 0, 0, 0], false, true, gl::RGB)
        },
        gl::RGBA8_SNORM => FmtInfo {
            snorm: true,
            ..c(F32, 4, [8, 8, 8, 8, 0, 0], false, true, gl::RGBA)
        },
        gl::R16F => c(F32, 1, [16, 0, 0, 0, 0, 0], true, true, gl::RED),
        gl::RG16F => c(F32, 2, [16, 16, 0, 0, 0, 0], true, true, gl::RG),
        gl::RGB16F => c(F32, 3, [16, 16, 16, 0, 0, 0], false, true, gl::RGB),
        gl::RGBA16F => c(F32, 4, [16, 16, 16, 16, 0, 0], true, true, gl::RGBA),
        gl::R32F => c(F32, 1, [32, 0, 0, 0, 0, 0], true, false, gl::RED),
        gl::RG32F => c(F32, 2, [32, 32, 0, 0, 0, 0], true, false, gl::RG),
        gl::RGB32F => c(F32, 3, [32, 32, 32, 0, 0, 0], false, false, gl::RGB),
        gl::RGBA32F => c(F32, 4, [32, 32, 32, 32, 0, 0], true, false, gl::RGBA),
        gl::R11F_G11F_B10F => c(F32, 3, [11, 11, 10, 0, 0, 0], true, true, gl::RGB),
        gl::RGB9_E5 => c(F32, 3, [9, 9, 9, 0, 0, 0], false, true, gl::RGB),
        gl::R8I => c(I32, 1, [8, 0, 0, 0, 0, 0], true, false, gl::RED_INTEGER),
        gl::R16I => c(I32, 1, [16, 0, 0, 0, 0, 0], true, false, gl::RED_INTEGER),
        gl::R32I => c(I32, 1, [32, 0, 0, 0, 0, 0], true, false, gl::RED_INTEGER),
        gl::RG8I => c(I32, 2, [8, 8, 0, 0, 0, 0], true, false, gl::RG_INTEGER),
        gl::RG16I => c(I32, 2, [16, 16, 0, 0, 0, 0], true, false, gl::RG_INTEGER),
        gl::RG32I => c(I32, 2, [32, 32, 0, 0, 0, 0], true, false, gl::RG_INTEGER),
        gl::RGB8I => c(I32, 3, [8, 8, 8, 0, 0, 0], false, false, gl::RGB_INTEGER),
        gl::RGB16I => c(I32, 3, [16, 16, 16, 0, 0, 0], false, false, gl::RGB_INTEGER),
        gl::RGB32I => c(I32, 3, [32, 32, 32, 0, 0, 0], false, false, gl::RGB_INTEGER),
        gl::RGBA8I => c(I32, 4, [8, 8, 8, 8, 0, 0], true, false, gl::RGBA_INTEGER),
        gl::RGBA16I => c(
            I32,
            4,
            [16, 16, 16, 16, 0, 0],
            true,
            false,
            gl::RGBA_INTEGER,
        ),
        gl::RGBA32I => c(
            I32,
            4,
            [32, 32, 32, 32, 0, 0],
            true,
            false,
            gl::RGBA_INTEGER,
        ),
        gl::R8UI => c(U32, 1, [8, 0, 0, 0, 0, 0], true, false, gl::RED_INTEGER),
        gl::R16UI => c(U32, 1, [16, 0, 0, 0, 0, 0], true, false, gl::RED_INTEGER),
        gl::R32UI => c(U32, 1, [32, 0, 0, 0, 0, 0], true, false, gl::RED_INTEGER),
        gl::RG8UI => c(U32, 2, [8, 8, 0, 0, 0, 0], true, false, gl::RG_INTEGER),
        gl::RG16UI => c(U32, 2, [16, 16, 0, 0, 0, 0], true, false, gl::RG_INTEGER),
        gl::RG32UI => c(U32, 2, [32, 32, 0, 0, 0, 0], true, false, gl::RG_INTEGER),
        gl::RGB8UI => c(U32, 3, [8, 8, 8, 0, 0, 0], false, false, gl::RGB_INTEGER),
        gl::RGB16UI => c(U32, 3, [16, 16, 16, 0, 0, 0], false, false, gl::RGB_INTEGER),
        gl::RGB32UI => c(U32, 3, [32, 32, 32, 0, 0, 0], false, false, gl::RGB_INTEGER),
        gl::RGBA8UI => c(U32, 4, [8, 8, 8, 8, 0, 0], true, false, gl::RGBA_INTEGER),
        gl::RGBA16UI => c(
            U32,
            4,
            [16, 16, 16, 16, 0, 0],
            true,
            false,
            gl::RGBA_INTEGER,
        ),
        gl::RGBA32UI => c(
            U32,
            4,
            [32, 32, 32, 32, 0, 0],
            true,
            false,
            gl::RGBA_INTEGER,
        ),
        gl::RGB10_A2UI => c(U32, 4, [10, 10, 10, 2, 0, 0], true, false, gl::RGBA_INTEGER),
        gl::DEPTH_COMPONENT16 => c(
            Depth,
            1,
            [0, 0, 0, 0, 16, 0],
            true,
            false,
            gl::DEPTH_COMPONENT,
        ),
        gl::DEPTH_COMPONENT24 => c(
            Depth,
            1,
            [0, 0, 0, 0, 24, 0],
            true,
            false,
            gl::DEPTH_COMPONENT,
        ),
        gl::DEPTH_COMPONENT32F => c(
            Depth,
            1,
            [0, 0, 0, 0, 32, 0],
            true,
            false,
            gl::DEPTH_COMPONENT,
        ),
        gl::DEPTH_COMPONENT => c(
            Depth,
            1,
            [0, 0, 0, 0, 16, 0],
            true,
            false,
            gl::DEPTH_COMPONENT,
        ),
        gl::DEPTH24_STENCIL8 | gl::DEPTH_STENCIL => c(
            DepthStencil,
            1,
            [0, 0, 0, 0, 24, 8],
            true,
            false,
            gl::DEPTH_STENCIL,
        ),
        gl::DEPTH32F_STENCIL8 => c(
            DepthStencil,
            1,
            [0, 0, 0, 0, 32, 8],
            true,
            false,
            gl::DEPTH_STENCIL,
        ),
        gl::STENCIL_INDEX8 => c(
            Stencil,
            1,
            [0, 0, 0, 0, 0, 8],
            true,
            false,
            gl::STENCIL_INDEX8,
        ),
        _ => return None,
    })
}

/// Pixels de uma imagem (sempre RGBA expandido nas cores).
#[derive(Clone, Debug, Default)]
pub enum Pixels {
    #[default]
    None,
    U8(Vec<[u8; 4]>),
    F32(Vec<[f32; 4]>),
    I32(Vec<[i32; 4]>),
    U32(Vec<[u32; 4]>),
    Depth(Vec<f32>),
    DepthStencil(Vec<f32>, Vec<u8>),
    Stencil(Vec<u8>),
}

/// Um nível de textura (ou face) ou o conteúdo de um renderbuffer.
#[derive(Clone, Debug, Default)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    /// Profundidade (3D) ou camadas (array); 1 nas 2D.
    pub d: u32,
    /// Formato interno (0 = indefinido).
    pub fmt: u32,
    pub px: Pixels,
}

impl Image {
    /// Imagem zerada (cores transparentes, profundidade 1? não: zero; o GL
    /// não define o conteúdo, o WebGL exige zeros).
    pub fn new(w: u32, h: u32, d: u32, fmt: u32) -> Image {
        let n = (w as usize) * (h as usize) * (d.max(1) as usize);
        let info = fmt_info(fmt);
        let px = match info.map(|i| i.store) {
            Some(Store::U8) => {
                let a = if info.unwrap().comps < 4 && !info.unwrap().alpha_only {
                    255
                } else {
                    0
                };
                Pixels::U8(vec![[0, 0, 0, a]; n])
            }
            Some(Store::F32) => {
                let a = if info.unwrap().comps < 4 { 1.0 } else { 0.0 };
                Pixels::F32(vec![[0.0, 0.0, 0.0, a]; n])
            }
            Some(Store::I32) => {
                Pixels::I32(vec![
                    [0, 0, 0, if info.unwrap().comps < 4 { 1 } else { 0 }];
                    n
                ])
            }
            Some(Store::U32) => {
                Pixels::U32(vec![
                    [0, 0, 0, if info.unwrap().comps < 4 { 1 } else { 0 }];
                    n
                ])
            }
            Some(Store::Depth) => Pixels::Depth(vec![0.0; n]),
            Some(Store::DepthStencil) => Pixels::DepthStencil(vec![0.0; n], vec![0; n]),
            Some(Store::Stencil) => Pixels::Stencil(vec![0; n]),
            None => Pixels::None,
        };
        Image {
            w,
            h,
            d: d.max(1),
            fmt,
            px,
        }
    }

    pub fn defined(&self) -> bool {
        self.fmt != 0
    }

    pub fn bytes(&self) -> usize {
        let n = (self.w * self.h * self.d) as usize;
        match &self.px {
            Pixels::None => 0,
            Pixels::U8(_) => n * 4,
            Pixels::F32(_) | Pixels::I32(_) | Pixels::U32(_) => n * 16,
            Pixels::Depth(_) => n * 4,
            Pixels::DepthStencil(..) => n * 5,
            Pixels::Stencil(_) => n,
        }
    }

    /// Texel como floats (cores normalizadas; profundidade em `r`).
    #[inline]
    pub fn texel_f(&self, i: usize) -> [f32; 4] {
        match &self.px {
            Pixels::U8(v) => {
                let p = v[i];
                [
                    p[0] as f32 / 255.0,
                    p[1] as f32 / 255.0,
                    p[2] as f32 / 255.0,
                    p[3] as f32 / 255.0,
                ]
            }
            Pixels::F32(v) => v[i],
            Pixels::I32(v) => v[i].map(|x| x as f32),
            Pixels::U32(v) => v[i].map(|x| x as f32),
            Pixels::Depth(v) => [v[i], 0.0, 0.0, 1.0],
            Pixels::DepthStencil(d, _) => [d[i], 0.0, 0.0, 1.0],
            Pixels::Stencil(s) => [s[i] as f32, 0.0, 0.0, 1.0],
            Pixels::None => [0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Texel como bits de registrador (inteiros crus nos formatos inteiros).
    #[inline]
    pub fn texel_bits(&self, i: usize) -> [u32; 4] {
        match &self.px {
            Pixels::I32(v) => v[i].map(|x| x as u32),
            Pixels::U32(v) => v[i],
            _ => self.texel_f(i).map(f32::to_bits),
        }
    }
}

// ------------------------------------------------------------ subida

/// Parâmetros de desempacotamento (`pixelStorei`).
#[derive(Clone, Copy, Debug)]
pub struct Unpack {
    pub alignment: u32,
    pub flip_y: bool,
    pub premultiply: bool,
    pub row_length: u32,
    pub image_height: u32,
    pub skip_pixels: u32,
    pub skip_rows: u32,
    pub skip_images: u32,
}

impl Default for Unpack {
    fn default() -> Self {
        Unpack {
            alignment: 4,
            flip_y: false,
            premultiply: false,
            row_length: 0,
            image_height: 0,
            skip_pixels: 0,
            skip_rows: 0,
            skip_images: 0,
        }
    }
}

/// Componentes por pixel de um formato de transferência.
pub fn format_comps(format: u32) -> Option<u32> {
    Some(match format {
        gl::RGBA | gl::RGBA_INTEGER | gl::SRGB_ALPHA_EXT => 4,
        gl::RGB | gl::RGB_INTEGER | gl::SRGB => 3,
        gl::RG | gl::RG_INTEGER | gl::LUMINANCE_ALPHA => 2,
        gl::RED
        | gl::RED_INTEGER
        | gl::LUMINANCE
        | gl::ALPHA
        | gl::DEPTH_COMPONENT
        | gl::DEPTH_STENCIL => 1,
        _ => return None,
    })
}

/// Bytes por pixel de (formato, tipo).
pub fn pixel_bytes(format: u32, ty: u32) -> Option<u32> {
    let n = format_comps(format)?;
    Some(match ty {
        gl::UNSIGNED_BYTE | gl::BYTE => n,
        gl::UNSIGNED_SHORT | gl::SHORT | gl::HALF_FLOAT | gl::HALF_FLOAT_OES => 2 * n,
        gl::UNSIGNED_INT | gl::INT | gl::FLOAT => 4 * n,
        gl::UNSIGNED_SHORT_5_6_5 | gl::UNSIGNED_SHORT_4_4_4_4 | gl::UNSIGNED_SHORT_5_5_5_1 => 2,
        gl::UNSIGNED_INT_2_10_10_10_REV
        | gl::UNSIGNED_INT_10F_11F_11F_REV
        | gl::UNSIGNED_INT_5_9_9_9_REV
        | gl::UNSIGNED_INT_24_8 => 4,
        gl::FLOAT_32_UNSIGNED_INT_24_8_REV => 8,
        _ => return None,
    })
}

/// Bytes que uma subida de `w×h×d` lê do buffer (o fim da última linha não
/// precisa de alinhamento), contando os pulos. `None` se o formato é inválido.
pub fn upload_size(w: u32, h: u32, d: u32, format: u32, ty: u32, u: &Unpack) -> Option<u64> {
    if w == 0 || h == 0 || d == 0 {
        return Some(0);
    }
    let bpp = pixel_bytes(format, ty)? as u64;
    let row_px = if u.row_length > 0 { u.row_length } else { w } as u64;
    let al = u.alignment.max(1) as u64;
    let stride = (row_px * bpp).div_ceil(al) * al;
    let img_h = if u.image_height > 0 {
        u.image_height
    } else {
        h
    } as u64;
    let skip = u.skip_images as u64 * stride * img_h
        + u.skip_rows as u64 * stride
        + u.skip_pixels as u64 * bpp;
    let last = (d as u64 - 1) * stride * img_h + (h as u64 - 1) * stride + w as u64 * bpp;
    Some(skip + last)
}

fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn f11(v: u32) -> f32 {
    let e = (v >> 6) & 0x1f;
    let m = v & 0x3f;
    if e == 0 {
        (m as f32 / 64.0) * 2f32.powi(-14)
    } else if e == 31 {
        if m == 0 {
            f32::INFINITY
        } else {
            f32::NAN
        }
    } else {
        (1.0 + m as f32 / 64.0) * 2f32.powi(e as i32 - 15)
    }
}
fn f10(v: u32) -> f32 {
    let e = (v >> 5) & 0x1f;
    let m = v & 0x1f;
    if e == 0 {
        (m as f32 / 32.0) * 2f32.powi(-14)
    } else if e == 31 {
        if m == 0 {
            f32::INFINITY
        } else {
            f32::NAN
        }
    } else {
        (1.0 + m as f32 / 32.0) * 2f32.powi(e as i32 - 15)
    }
}

/// Um pixel de origem decodificado.
#[derive(Clone, Copy)]
enum Src {
    F([f32; 4]),
    I([i32; 4]),
    U([u32; 4]),
    D(f32, u8),
}

/// Lê o pixel `k` (componentes na ordem do formato) e devolve RGBA.
fn read_px(b: &[u8], o: usize, format: u32, ty: u32) -> Src {
    let n = format_comps(format).unwrap_or(4) as usize;
    let mut v = [0f32; 4];
    let mut iv = [0i32; 4];
    let mut uv = [0u32; 4];
    let int_fmt = matches!(
        format,
        gl::RGBA_INTEGER | gl::RGB_INTEGER | gl::RG_INTEGER | gl::RED_INTEGER
    );
    match ty {
        gl::UNSIGNED_BYTE => {
            for k in 0..n {
                v[k] = b[o + k] as f32 / 255.0;
                uv[k] = b[o + k] as u32;
            }
        }
        gl::BYTE => {
            for k in 0..n {
                let x = b[o + k] as i8;
                v[k] = (x as f32 / 127.0).max(-1.0);
                iv[k] = x as i32;
            }
        }
        gl::UNSIGNED_SHORT => {
            for k in 0..n {
                let x = rd16(b, o + 2 * k);
                v[k] = x as f32 / 65535.0;
                uv[k] = x as u32;
            }
        }
        gl::SHORT => {
            for k in 0..n {
                let x = rd16(b, o + 2 * k) as i16;
                v[k] = (x as f32 / 32767.0).max(-1.0);
                iv[k] = x as i32;
            }
        }
        gl::UNSIGNED_INT => {
            for k in 0..n {
                let x = rd32(b, o + 4 * k);
                v[k] = (x as f64 / u32::MAX as f64) as f32;
                uv[k] = x;
            }
        }
        gl::INT => {
            for k in 0..n {
                iv[k] = rd32(b, o + 4 * k) as i32;
            }
        }
        gl::FLOAT => {
            for k in 0..n {
                v[k] = f32::from_bits(rd32(b, o + 4 * k));
            }
        }
        gl::HALF_FLOAT | gl::HALF_FLOAT_OES => {
            for k in 0..n {
                v[k] = h2f(rd16(b, o + 2 * k) as u32);
            }
        }
        gl::UNSIGNED_SHORT_5_6_5 => {
            let x = rd16(b, o) as u32;
            v[0] = ((x >> 11) & 31) as f32 / 31.0;
            v[1] = ((x >> 5) & 63) as f32 / 63.0;
            v[2] = (x & 31) as f32 / 31.0;
        }
        gl::UNSIGNED_SHORT_4_4_4_4 => {
            let x = rd16(b, o) as u32;
            for k in 0..4 {
                v[k] = ((x >> (12 - 4 * k)) & 15) as f32 / 15.0;
            }
        }
        gl::UNSIGNED_SHORT_5_5_5_1 => {
            let x = rd16(b, o) as u32;
            v[0] = ((x >> 11) & 31) as f32 / 31.0;
            v[1] = ((x >> 6) & 31) as f32 / 31.0;
            v[2] = ((x >> 1) & 31) as f32 / 31.0;
            v[3] = (x & 1) as f32;
        }
        gl::UNSIGNED_INT_2_10_10_10_REV => {
            let x = rd32(b, o);
            for k in 0..3 {
                uv[k] = (x >> (10 * k)) & 0x3ff;
                v[k] = uv[k] as f32 / 1023.0;
            }
            uv[3] = x >> 30;
            v[3] = uv[3] as f32 / 3.0;
        }
        gl::UNSIGNED_INT_10F_11F_11F_REV => {
            let x = rd32(b, o);
            v[0] = f11(x & 0x7ff);
            v[1] = f11((x >> 11) & 0x7ff);
            v[2] = f10(x >> 22);
        }
        gl::UNSIGNED_INT_5_9_9_9_REV => {
            let x = rd32(b, o);
            let e = (x >> 27) as i32;
            let s = 2f32.powi(e - 15 - 9);
            v[0] = (x & 0x1ff) as f32 * s;
            v[1] = ((x >> 9) & 0x1ff) as f32 * s;
            v[2] = ((x >> 18) & 0x1ff) as f32 * s;
        }
        gl::UNSIGNED_INT_24_8 => {
            let x = rd32(b, o);
            return Src::D((x >> 8) as f32 / 16_777_215.0, (x & 0xff) as u8);
        }
        gl::FLOAT_32_UNSIGNED_INT_24_8_REV => {
            return Src::D(f32::from_bits(rd32(b, o)), (rd32(b, o + 4) & 0xff) as u8);
        }
        _ => {}
    }
    if format == gl::DEPTH_COMPONENT {
        return Src::D(v[0], 0);
    }
    if int_fmt {
        let expand = |a: [i64; 4]| -> [i64; 4] {
            match n {
                1 => [a[0], 0, 0, 1],
                2 => [a[0], a[1], 0, 1],
                3 => [a[0], a[1], a[2], 1],
                _ => a,
            }
        };
        return match ty {
            gl::BYTE | gl::SHORT | gl::INT => {
                let e = expand(iv.map(|x| x as i64));
                Src::I(e.map(|x| x as i32))
            }
            _ => {
                let e = expand(uv.map(|x| x as i64));
                Src::U(e.map(|x| x as u32))
            }
        };
    }
    // Expansão para RGBA conforme o formato.
    let rgba = match format {
        gl::LUMINANCE => [v[0], v[0], v[0], 1.0],
        gl::LUMINANCE_ALPHA => [v[0], v[0], v[0], v[1]],
        gl::ALPHA => [0.0, 0.0, 0.0, v[0]],
        gl::RED => [v[0], 0.0, 0.0, 1.0],
        gl::RG => [v[0], v[1], 0.0, 1.0],
        gl::RGB | gl::SRGB => [v[0], v[1], v[2], 1.0],
        _ => v,
    };
    Src::F(rgba)
}

/// Converte RGBA float para o armazenamento do formato `fmt`.
fn store_px(img: &mut Image, i: usize, s: Src) {
    let info = fmt_info(img.fmt);
    let comps = info.map_or(4, |x| x.comps);
    match (&mut img.px, s) {
        (Pixels::U8(v), Src::F(c)) => {
            let q = |x: f32| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            let mut p = [q(c[0]), q(c[1]), q(c[2]), q(c[3])];
            if let Some(info) = info {
                // Formatos de menos bits quantizam (RGB565, RGBA4...).
                for k in 0..4 {
                    let bits = info.bits[k];
                    if bits > 0 && bits < 8 {
                        let m = ((1u32 << bits) - 1) as f32;
                        p[k] = (((c[k].clamp(0.0, 1.0) * m).round() / m) * 255.0 + 0.5) as u8;
                    }
                }
                if info.alpha_only {
                    p = [0, 0, 0, p[3]];
                } else if info.lum {
                    p = [p[0], p[0], p[0], if comps == 2 { p[3] } else { 255 }];
                } else {
                    if comps < 4 {
                        p[3] = 255;
                    }
                    if comps < 3 {
                        p[2] = 0;
                    }
                    if comps < 2 {
                        p[1] = 0;
                    }
                }
            }
            v[i] = p;
        }
        (Pixels::F32(v), Src::F(mut c)) => {
            if comps < 4 {
                c[3] = 1.0;
            }
            if comps < 3 {
                c[2] = 0.0;
            }
            if comps < 2 {
                c[1] = 0.0;
            }
            if info.is_some_and(|x| x.lum) {
                c = [c[0], c[0], c[0], if comps == 2 { c[3] } else { 1.0 }];
            }
            if info.is_some_and(|x| x.alpha_only) {
                c = [0.0, 0.0, 0.0, c[3]];
            }
            v[i] = c;
        }
        (Pixels::I32(v), Src::I(c)) => v[i] = c,
        (Pixels::U32(v), Src::U(c)) => v[i] = c,
        (Pixels::I32(v), Src::U(c)) => v[i] = c.map(|x| x as i32),
        (Pixels::U32(v), Src::I(c)) => v[i] = c.map(|x| x as u32),
        (Pixels::Depth(v), Src::D(d, _)) => v[i] = d,
        (Pixels::Depth(v), Src::F(c)) => v[i] = c[0],
        (Pixels::DepthStencil(d, s), Src::D(dd, ss)) => {
            d[i] = dd;
            s[i] = ss;
        }
        _ => {}
    }
}

/// Escreve um retângulo (sub)imagem a partir de bytes no formato/tipo do
/// GL, com o desempacotamento do WebGL (`FLIP_Y`, pré-multiplicação,
/// alinhamento e pulos).
#[allow(clippy::too_many_arguments)]
pub fn write_region(
    img: &mut Image,
    x: u32,
    y: u32,
    z: u32,
    w: u32,
    h: u32,
    d: u32,
    format: u32,
    ty: u32,
    data: &[u8],
    u: &Unpack,
) {
    let Some(bpp) = pixel_bytes(format, ty) else {
        return;
    };
    let bpp = bpp as usize;
    let row_px = if u.row_length > 0 { u.row_length } else { w } as usize;
    let al = u.alignment.max(1) as usize;
    let stride = (row_px * bpp).div_ceil(al) * al;
    let img_h = if u.image_height > 0 {
        u.image_height
    } else {
        h
    } as usize;
    let skip = u.skip_images as usize * stride * img_h
        + u.skip_rows as usize * stride
        + u.skip_pixels as usize * bpp;
    for zz in 0..d as usize {
        for yy in 0..h as usize {
            let src_row = if u.flip_y { h as usize - 1 - yy } else { yy };
            let ro = skip + zz * stride * img_h + src_row * stride;
            for xx in 0..w as usize {
                let o = ro + xx * bpp;
                if o + bpp > data.len() {
                    return;
                }
                let mut s = read_px(data, o, format, ty);
                if u.premultiply {
                    if let Src::F(c) = &mut s {
                        let a = c[3];
                        c[0] *= a;
                        c[1] *= a;
                        c[2] *= a;
                    }
                }
                let (tx, ty_, tz) = (x as usize + xx, y as usize + yy, z as usize + zz);
                if tx >= img.w as usize || ty_ >= img.h as usize || tz >= img.d as usize {
                    continue;
                }
                let i = (tz * img.h as usize + ty_) * img.w as usize + tx;
                store_px(img, i, s);
            }
        }
    }
}

/// Fonte do DOM (`<img>`, `<canvas>`, `<video>`, `ImageData`) em RGBA8,
/// linha 0 no topo.
#[derive(Clone, Debug)]
pub struct DomImage {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    /// Os bytes já vêm pré-multiplicados (`<canvas>`).
    pub premultiplied: bool,
}

/// Sobe uma fonte do DOM: converte para o formato/tipo pedido como o
/// navegador faz (a fonte é RGBA8), com `FLIP_Y` e pré-multiplicação.
#[allow(clippy::too_many_arguments)]
pub fn write_dom(
    img: &mut Image,
    x: u32,
    y: u32,
    z: u32,
    src: &DomImage,
    format: u32,
    ty: u32,
    u: &Unpack,
) {
    // Para o GL, a linha 0 é a de baixo: sem FLIP_Y, a primeira linha da
    // imagem (topo) vai para t = 0.
    for yy in 0..src.h as usize {
        let sy = if u.flip_y {
            src.h as usize - 1 - yy
        } else {
            yy
        };
        for xx in 0..src.w as usize {
            let o = (sy * src.w as usize + xx) * 4;
            let p = &src.rgba[o..o + 4];
            let mut c = [
                p[0] as f32 / 255.0,
                p[1] as f32 / 255.0,
                p[2] as f32 / 255.0,
                p[3] as f32 / 255.0,
            ];
            if src.premultiplied && !u.premultiply && c[3] > 0.0 {
                c[0] /= c[3];
                c[1] /= c[3];
                c[2] /= c[3];
            } else if !src.premultiplied && u.premultiply {
                c[0] *= c[3];
                c[1] *= c[3];
                c[2] *= c[3];
            }
            // Quantização do tipo pedido (565, 4444...) e expansão do formato.
            let mut s = Src::F(c);
            if let Src::F(cc) = &mut s {
                let q = |v: f32, bits: u32| {
                    let m = ((1u32 << bits) - 1) as f32;
                    (v.clamp(0.0, 1.0) * m).round() / m
                };
                match ty {
                    gl::UNSIGNED_SHORT_5_6_5 => *cc = [q(cc[0], 5), q(cc[1], 6), q(cc[2], 5), 1.0],
                    gl::UNSIGNED_SHORT_4_4_4_4 => *cc = cc.map(|v| q(v, 4)),
                    gl::UNSIGNED_SHORT_5_5_5_1 => {
                        *cc = [q(cc[0], 5), q(cc[1], 5), q(cc[2], 5), q(cc[3], 1)]
                    }
                    gl::UNSIGNED_BYTE => *cc = cc.map(|v| q(v, 8)),
                    _ => {}
                }
                *cc = match format {
                    gl::LUMINANCE => [cc[0], cc[0], cc[0], 1.0],
                    gl::LUMINANCE_ALPHA => [cc[0], cc[0], cc[0], cc[3]],
                    gl::ALPHA => [0.0, 0.0, 0.0, cc[3]],
                    gl::RED => [cc[0], 0.0, 0.0, 1.0],
                    gl::RG => [cc[0], cc[1], 0.0, 1.0],
                    gl::RGB | gl::SRGB => [cc[0], cc[1], cc[2], 1.0],
                    _ => *cc,
                };
            }
            if matches!(
                format,
                gl::RGBA_INTEGER | gl::RGB_INTEGER | gl::RG_INTEGER | gl::RED_INTEGER
            ) {
                let u8s = [p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32];
                s = Src::U(u8s);
            }
            let (tx, ty_) = (x as usize + xx, y as usize + yy);
            if tx >= img.w as usize || ty_ >= img.h as usize || z >= img.d {
                continue;
            }
            let i = (z as usize * img.h as usize + ty_) * img.w as usize + tx;
            store_px(img, i, s);
        }
    }
}

// ------------------------------------------------------------ leitura

/// Empacota um pixel RGBA (float/int) em `format`/`ty` para `readPixels`.
pub fn pack_px(out: &mut Vec<u8>, c: [u32; 4], kind: Store, format: u32, ty: u32) {
    let n = format_comps(format).unwrap_or(4) as usize;
    let f = |k: usize| -> f32 {
        match kind {
            Store::I32 => c[k] as i32 as f32,
            Store::U32 => c[k] as f32,
            _ => f32::from_bits(c[k]),
        }
    };
    let comp = |k: usize| -> usize {
        match format {
            gl::ALPHA => 3,
            _ => k,
        }
    };
    match ty {
        gl::UNSIGNED_BYTE => {
            for k in 0..n {
                out.push((f(comp(k)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
            }
        }
        gl::FLOAT => {
            for k in 0..n {
                out.extend_from_slice(&f(comp(k)).to_le_bytes());
            }
        }
        gl::HALF_FLOAT | gl::HALF_FLOAT_OES => {
            for k in 0..n {
                let h = crate::glsl::vm::fold(
                    crate::glsl::vm::Code::PackHalf,
                    f(comp(k)).to_bits(),
                    0,
                    0,
                )
                .unwrap_or(0)
                    & 0xffff;
                out.extend_from_slice(&(h as u16).to_le_bytes());
            }
        }
        gl::INT => {
            for k in 0..n {
                out.extend_from_slice(&(c[comp(k)] as i32).to_le_bytes());
            }
        }
        gl::UNSIGNED_INT => {
            for k in 0..n {
                out.extend_from_slice(&c[comp(k)].to_le_bytes());
            }
        }
        gl::UNSIGNED_SHORT_5_6_5 => {
            let q = |v: f32, m: u32| (v.clamp(0.0, 1.0) * m as f32).round() as u32;
            let x = (q(f(0), 31) << 11) | (q(f(1), 63) << 5) | q(f(2), 31);
            out.extend_from_slice(&(x as u16).to_le_bytes());
        }
        gl::UNSIGNED_SHORT_4_4_4_4 => {
            let q = |v: f32| (v.clamp(0.0, 1.0) * 15.0).round() as u32;
            let x = (q(f(0)) << 12) | (q(f(1)) << 8) | (q(f(2)) << 4) | q(f(3));
            out.extend_from_slice(&(x as u16).to_le_bytes());
        }
        gl::UNSIGNED_SHORT_5_5_5_1 => {
            let q = |v: f32, m: f32| (v.clamp(0.0, 1.0) * m).round() as u32;
            let x =
                (q(f(0), 31.0) << 11) | (q(f(1), 31.0) << 6) | (q(f(2), 31.0) << 1) | q(f(3), 1.0);
            out.extend_from_slice(&(x as u16).to_le_bytes());
        }
        _ => {
            for _ in 0..n {
                out.push(0);
            }
        }
    }
}

// ------------------------------------------------------------ amostragem

/// Parâmetros de amostragem (da textura ou de um sampler object).
#[derive(Clone, Copy, Debug)]
pub struct SamplerParams {
    pub min: u32,
    pub mag: u32,
    pub wrap_s: u32,
    pub wrap_t: u32,
    pub wrap_r: u32,
    pub min_lod: f32,
    pub max_lod: f32,
    pub compare_mode: u32,
    pub compare_func: u32,
    pub max_aniso: f32,
}

impl Default for SamplerParams {
    fn default() -> Self {
        SamplerParams {
            min: gl::NEAREST_MIPMAP_LINEAR,
            mag: gl::LINEAR,
            wrap_s: gl::REPEAT,
            wrap_t: gl::REPEAT,
            wrap_r: gl::REPEAT,
            min_lod: -1000.0,
            max_lod: 1000.0,
            compare_mode: gl::NONE,
            compare_func: gl::LEQUAL,
            max_aniso: 1.0,
        }
    }
}

#[inline]
fn wrap(i: i32, n: i32, mode: u32) -> i32 {
    match mode {
        gl::REPEAT => i.rem_euclid(n),
        gl::MIRRORED_REPEAT => {
            let p = i.rem_euclid(2 * n);
            if p < n {
                p
            } else {
                2 * n - 1 - p
            }
        }
        _ => i.clamp(0, n - 1),
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Lê um texel com coordenadas inteiras já embrulhadas.
#[inline]
fn fetch(img: &Image, x: i32, y: i32, z: i32, srgb: bool) -> [f32; 4] {
    let i = ((z as usize * img.h as usize) + y as usize) * img.w as usize + x as usize;
    let mut t = img.texel_f(i);
    if srgb {
        t[0] = srgb_to_linear(t[0]);
        t[1] = srgb_to_linear(t[1]);
        t[2] = srgb_to_linear(t[2]);
    }
    t
}

/// Amostra um nível 2D (ou fatia `z` de 3D/array) em coordenadas normalizadas.
pub fn sample_level(
    img: &Image,
    s: f32,
    t: f32,
    r: f32,
    linear: bool,
    p: &SamplerParams,
    layer: Option<i32>,
    srgb: bool,
) -> [f32; 4] {
    let (w, h, d) = (img.w as i32, img.h as i32, img.d as i32);
    if w == 0 || h == 0 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let u = s * w as f32;
    let v = t * h as f32;
    let zl = layer.unwrap_or(0).clamp(0, d - 1);
    if !linear {
        let x = wrap(u.floor() as i32, w, p.wrap_s);
        let y = wrap(v.floor() as i32, h, p.wrap_t);
        let z = if layer.is_none() && d > 1 {
            wrap((r * d as f32).floor() as i32, d, p.wrap_r)
        } else {
            zl
        };
        return fetch(img, x, y, z, srgb);
    }
    let (u0, v0) = (u - 0.5, v - 0.5);
    let (i0, j0) = (u0.floor() as i32, v0.floor() as i32);
    let (a, b) = (u0 - i0 as f32, v0 - j0 as f32);
    let (x0, x1) = (wrap(i0, w, p.wrap_s), wrap(i0 + 1, w, p.wrap_s));
    let (y0, y1) = (wrap(j0, h, p.wrap_t), wrap(j0 + 1, h, p.wrap_t));
    let mix2 = |z: i32| -> [f32; 4] {
        let t00 = fetch(img, x0, y0, z, srgb);
        let t10 = fetch(img, x1, y0, z, srgb);
        let t01 = fetch(img, x0, y1, z, srgb);
        let t11 = fetch(img, x1, y1, z, srgb);
        let mut o = [0.0; 4];
        for k in 0..4 {
            o[k] = (1.0 - a) * (1.0 - b) * t00[k]
                + a * (1.0 - b) * t10[k]
                + (1.0 - a) * b * t01[k]
                + a * b * t11[k];
        }
        o
    };
    if layer.is_none() && d > 1 {
        let w0 = r * d as f32 - 0.5;
        let k0 = w0.floor() as i32;
        let c = w0 - k0 as f32;
        let (z0, z1) = (wrap(k0, d, p.wrap_r), wrap(k0 + 1, d, p.wrap_r));
        let a0 = mix2(z0);
        let a1 = mix2(z1);
        let mut o = [0.0; 4];
        for k in 0..4 {
            o[k] = a0[k] * (1.0 - c) + a1[k] * c;
        }
        return o;
    }
    mix2(zl)
}

/// Face e coordenadas (s, t) de uma direção de cubo (tabela 3.21 do ES 3.0).
pub fn cube_face(x: f32, y: f32, z: f32) -> (usize, f32, f32) {
    let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
    let (face, sc, tc, ma) = if ax >= ay && ax >= az {
        if x >= 0.0 {
            (0, -z, -y, ax)
        } else {
            (1, z, -y, ax)
        }
    } else if ay >= az {
        if y >= 0.0 {
            (2, x, z, ay)
        } else {
            (3, x, -z, ay)
        }
    } else if z >= 0.0 {
        (4, x, -y, az)
    } else {
        (5, -x, -y, az)
    };
    let ma = if ma == 0.0 { 1.0 } else { ma };
    (face, (sc / ma + 1.0) * 0.5, (tc / ma + 1.0) * 0.5)
}

/// Compara (amostradores de sombra).
pub fn compare(func: u32, r: f32, d: f32) -> f32 {
    let ok = match func {
        gl::LEQUAL => r <= d,
        gl::GEQUAL => r >= d,
        gl::LESS => r < d,
        gl::GREATER => r > d,
        gl::EQUAL => r == d,
        gl::NOTEQUAL => r != d,
        gl::ALWAYS => true,
        _ => false,
    };
    ok as u32 as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_and_sample() {
        let mut img = Image::new(2, 2, 1, gl::RGBA8);
        let data = [
            255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        write_region(
            &mut img,
            0,
            0,
            0,
            2,
            2,
            1,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            &data,
            &Unpack::default(),
        );
        let p = SamplerParams::default();
        let c = sample_level(&img, 0.25, 0.25, 0.0, false, &p, None, false);
        assert_eq!(c, [1.0, 0.0, 0.0, 1.0]);
        let c = sample_level(&img, 0.5, 0.5, 0.0, true, &p, None, false);
        assert!((c[0] - 0.5).abs() < 1e-5 && (c[1] - 0.5).abs() < 1e-5);
        // Alinhamento 4 com linhas de 3 bytes (RGB 1×2).
        let mut img = Image::new(1, 2, 1, gl::RGB8);
        let data = [10u8, 20, 30, 0, 40, 50, 60];
        write_region(
            &mut img,
            0,
            0,
            0,
            1,
            2,
            1,
            gl::RGB,
            gl::UNSIGNED_BYTE,
            &data,
            &Unpack::default(),
        );
        let Pixels::U8(v) = &img.px else { panic!() };
        assert_eq!(v[1], [40, 50, 60, 255]);
        assert_eq!(
            upload_size(1, 2, 1, gl::RGB, gl::UNSIGNED_BYTE, &Unpack::default()),
            Some(7)
        );
    }

    #[test]
    fn cube_faces() {
        assert_eq!(cube_face(1.0, 0.0, 0.0).0, 0);
        assert_eq!(cube_face(0.0, -1.0, 0.0).0, 3);
        assert_eq!(cube_face(0.0, 0.0, -1.0).0, 5);
    }
}
