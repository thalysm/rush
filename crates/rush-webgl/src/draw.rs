//! Pipeline de desenho por CPU: estágio de vértices, montagem de
//! primitivas, recorte, rasterização em blocos 4×4 (16 pistas da máquina
//! de shaders, em 4 quads para as derivadas), testes por fragmento,
//! mistura e escrita nos alvos. A rasterização se divide em faixas de
//! linhas entre threads quando o desenho é grande; cada faixa processa as
//! primitivas na ordem, então a ordem por pixel é a do GL.

use crate::consts as gl;
use crate::glsl::ty::Base;
use crate::glsl::vm::{self, Dim, Env, Lod, Machine, Mask, Program, Reg, TexOp, LANES};
use crate::glsl::Linked;
use crate::tex::{self, Image, Pixels, SamplerParams, Store};

// ------------------------------------------------------------ texturas

/// Textura pronta para amostragem num desenho.
pub struct SampTex<'a> {
    pub dim: Dim,
    pub faces: &'a [Vec<Image>],
    pub base: usize,
    pub max: usize,
    pub params: SamplerParams,
    pub complete: bool,
    /// Profundidade no WebGL 1 (`WEBGL_depth_texture`): `(d, d, d, 1)`.
    pub depth_lum: bool,
    pub store: Store,
    pub srgb: bool,
}

/// Texturas por unidade, por dimensão (2D, cubo, 3D, array 2D).
#[derive(Default)]
pub struct Units<'a> {
    pub units: Vec<[Option<SampTex<'a>>; 4]>,
}

pub fn dim_index(d: Dim) -> usize {
    match d {
        Dim::D2 => 0,
        Dim::Cube => 1,
        Dim::D3 => 2,
        Dim::D2Array => 3,
    }
}

impl SampTex<'_> {
    fn level(&self, face: usize, l: usize) -> &Image {
        &self.faces[face][l.clamp(self.base, self.max)]
    }

    fn texel(
        &self,
        img: &Image,
        s: f32,
        t: f32,
        r: f32,
        linear: bool,
        layer: Option<i32>,
    ) -> [f32; 4] {
        tex::sample_level(img, s, t, r, linear, &self.params, layer, self.srgb)
    }

    /// Amostra com filtro e mipmaps. `coord` já sem projeção.
    fn sample(&self, c: [f32; 3], lambda: f32, offset: [i32; 3]) -> [f32; 4] {
        let p = &self.params;
        let lambda = lambda.clamp(p.min_lod, p.max_lod);
        let (face, s, t, r, layer) = match self.dim {
            Dim::Cube => {
                let (f, s, t) = tex::cube_face(c[0], c[1], c[2]);
                (f, s, t, 0.0, None)
            }
            Dim::D2Array => (0, c[0], c[1], 0.0, Some((c[2] + 0.5).floor() as i32)),
            Dim::D3 => (0, c[0], c[1], c[2], None),
            Dim::D2 => (0, c[0], c[1], 0.0, None),
        };
        let off = |img: &Image, s: f32, t: f32, r: f32| -> (f32, f32, f32) {
            if offset == [0, 0, 0] {
                return (s, t, r);
            }
            (
                s + offset[0] as f32 / img.w.max(1) as f32,
                t + offset[1] as f32 / img.h.max(1) as f32,
                r + offset[2] as f32 / img.d.max(1) as f32,
            )
        };
        let one = |l: usize, linear: bool| {
            let img = self.level(face, l);
            let (s, t, r) = off(img, s, t, r);
            self.texel(img, s, t, r, linear, layer)
        };
        let magnify =
            lambda <= 0.0 || self.max == self.base && !matches!(p.min, gl::NEAREST | gl::LINEAR);
        if lambda <= 0.0 {
            return one(self.base, p.mag == gl::LINEAR);
        }
        let _ = magnify;
        match p.min {
            gl::NEAREST => one(self.base, false),
            gl::LINEAR => one(self.base, true),
            gl::NEAREST_MIPMAP_NEAREST | gl::LINEAR_MIPMAP_NEAREST => {
                let l = self.base + ((lambda + 0.5).ceil() - 1.0).max(0.0) as usize;
                one(l.min(self.max), p.min == gl::LINEAR_MIPMAP_NEAREST)
            }
            _ => {
                let lin = p.min == gl::LINEAR_MIPMAP_LINEAR;
                let l0 = self.base + lambda.floor() as usize;
                if l0 >= self.max {
                    return one(self.max, lin);
                }
                let f = lambda.fract();
                let a = one(l0, lin);
                let b = one(l0 + 1, lin);
                [
                    a[0] + (b[0] - a[0]) * f,
                    a[1] + (b[1] - a[1]) * f,
                    a[2] + (b[2] - a[2]) * f,
                    a[3] + (b[3] - a[3]) * f,
                ]
            }
        }
    }
}

/// Ambiente de texturas da máquina num desenho.
pub struct TexEnv<'a, 'b> {
    pub units: &'b Units<'a>,
    pub webgl2: bool,
}

fn f(r: &Reg, l: usize) -> f32 {
    f32::from_bits(r[l])
}

impl Env for TexEnv<'_, '_> {
    fn texture(&mut self, op: &TexOp, regs: &mut [Reg], d: u32, active: Mask) {
        let d = d as usize;
        let first = active.trailing_zeros() as usize;
        if first >= LANES {
            return;
        }
        let unit = regs[op.unit as usize][first] as usize;
        let st = self
            .units
            .units
            .get(unit)
            .and_then(|u| u[dim_index(op.dim)].as_ref());
        let int_res = op.kind != 0;
        let blank = |regs: &mut [Reg]| {
            for l in 0..LANES {
                if active & (1 << l) != 0 {
                    regs[d][l] = 0;
                    regs[d + 1][l] = 0;
                    regs[d + 2][l] = 0;
                    regs[d + 3][l] = if int_res { 1 } else { 1f32.to_bits() };
                }
            }
        };
        let Some(st) = st.filter(|s| s.complete) else {
            if op.size {
                for k in 0..4 {
                    regs[d + k] = [0; LANES];
                }
                return;
            }
            blank(regs);
            return;
        };
        // Tipo do amostrador tem de bater com o da textura.
        let store_kind = match st.store {
            Store::I32 => 1,
            Store::U32 => 2,
            _ => 0,
        };
        if op.size {
            let lod = match op.lod {
                Lod::Explicit(r) => regs[r as usize][first] as i32,
                _ => 0,
            };
            let l = st.base as i32 + lod;
            let (w, h, dd) = if l < 0 || l as usize > st.max {
                (0, 0, 0)
            } else {
                let img = &st.faces[0][l as usize];
                (img.w, img.h, img.d)
            };
            for ln in 0..LANES {
                regs[d][ln] = w;
                regs[d + 1][ln] = h;
                regs[d + 2][ln] = dd;
                regs[d + 3][ln] = 0;
            }
            return;
        }
        if store_kind != op.kind as i32
            || (op.shadow && !matches!(st.store, Store::Depth | Store::DepthStencil))
        {
            blank(regs);
            return;
        }
        if op.fetch {
            let lod = match op.lod {
                Lod::Explicit(r) => r as usize,
                _ => 0,
            };
            for l in 0..LANES {
                if active & (1 << l) == 0 {
                    continue;
                }
                let lv = st.base as i64 + regs[lod][l] as i32 as i64;
                let out = if lv < st.base as i64 || lv > st.max as i64 {
                    [0, 0, 0, 0]
                } else {
                    let img = &st.faces[0][lv as usize];
                    let x = regs[op.coord[0] as usize][l] as i32 + op.offset[0];
                    let y = regs[op.coord[1] as usize][l] as i32 + op.offset[1];
                    let z = if op.coord.len() > 2 {
                        regs[op.coord[2] as usize][l] as i32 + op.offset[2]
                    } else {
                        0
                    };
                    if x < 0
                        || y < 0
                        || z < 0
                        || x >= img.w as i32
                        || y >= img.h as i32
                        || z >= img.d as i32
                    {
                        [0, 0, 0, 0]
                    } else {
                        let i = ((z as usize * img.h as usize) + y as usize) * img.w as usize
                            + x as usize;
                        let mut b = img.texel_bits(i);
                        if st.srgb {
                            let t = img.texel_f(i);
                            b = [srgb_dec(t[0]), srgb_dec(t[1]), srgb_dec(t[2]), t[3]]
                                .map(f32::to_bits);
                        }
                        b
                    }
                };
                for k in 0..4 {
                    regs[d + k][l] = out[k];
                }
            }
            return;
        }
        // Coordenadas por pista.
        let nc = op.coord.len().min(3);
        let mut cs = [[0f32; 3]; LANES];
        for (l, c) in cs.iter_mut().enumerate() {
            for k in 0..nc {
                c[k] = f(&regs[op.coord[k] as usize], l);
            }
        }
        // Tamanho do nível base (para o lambda).
        let base_img = st.level(0, st.base);
        let size = [base_img.w as f32, base_img.h as f32, base_img.d as f32];
        let mut lambdas = [0f32; LANES];
        match op.lod {
            Lod::Explicit(r) => {
                for (l, x) in lambdas.iter_mut().enumerate() {
                    *x = f(&regs[r as usize], l);
                }
            }
            Lod::Grad(dx, dy) => {
                for (l, x) in lambdas.iter_mut().enumerate() {
                    let gx: Vec<f32> = dx.iter().map(|r| f(&regs[*r as usize], l)).collect();
                    let gy: Vec<f32> = dy.iter().map(|r| f(&regs[*r as usize], l)).collect();
                    *x = lambda_of(st.dim, &cs[l], &gx, &gy, size);
                }
            }
            Lod::Implicit | Lod::Bias(_) => {
                if op.fragment {
                    for q in 0..LANES / 4 {
                        let b = q * 4;
                        let gx: Vec<f32> = (0..nc).map(|k| cs[b + 1][k] - cs[b][k]).collect();
                        let gy: Vec<f32> = (0..nc).map(|k| cs[b + 2][k] - cs[b][k]).collect();
                        let lam = lambda_of(st.dim, &cs[b], &gx, &gy, size);
                        for k in 0..4 {
                            lambdas[b + k] = lam;
                        }
                    }
                }
                if let Lod::Bias(r) = op.lod {
                    for (l, x) in lambdas.iter_mut().enumerate() {
                        *x += f(&regs[r as usize], l);
                    }
                }
            }
        }
        for l in 0..LANES {
            if active & (1 << l) == 0 {
                continue;
            }
            let mut c = st.sample(cs[l], lambdas[l], op.offset);
            if matches!(st.store, Store::Depth | Store::DepthStencil) {
                if let Some(cr) = op.compare {
                    let r = f(&regs[cr as usize], l);
                    let v = if st.params.compare_mode == gl::COMPARE_REF_TO_TEXTURE {
                        tex::compare(st.params.compare_func, r.clamp(0.0, 1.0), c[0])
                    } else {
                        c[0]
                    };
                    c = [v, 0.0, 0.0, 1.0];
                } else if st.depth_lum {
                    c = [c[0], c[0], c[0], 1.0];
                } else {
                    c = [c[0], 0.0, 0.0, 1.0];
                }
            }
            if store_kind != 0 {
                // Inteiros: o valor amostrado já vem como float exato.
                let bits = if store_kind == 1 {
                    c.map(|x| x as i32 as u32)
                } else {
                    c.map(|x| x as u32)
                };
                for k in 0..4 {
                    regs[d + k][l] = bits[k];
                }
            } else {
                for k in 0..4 {
                    regs[d + k][l] = c[k].to_bits();
                }
            }
        }
    }
}

fn srgb_dec(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb_enc(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c < 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn lambda_of(dim: Dim, c: &[f32; 3], gx: &[f32], gy: &[f32], size: [f32; 3]) -> f32 {
    let g = |k: usize, v: &[f32]| v.get(k).copied().unwrap_or(0.0);
    let rho = match dim {
        Dim::Cube => {
            let ma = c[0].abs().max(c[1].abs()).max(c[2].abs()).max(1e-20);
            let lx = (g(0, gx).powi(2) + g(1, gx).powi(2) + g(2, gx).powi(2)).sqrt();
            let ly = (g(0, gy).powi(2) + g(1, gy).powi(2) + g(2, gy).powi(2)).sqrt();
            lx.max(ly) / ma * size[0] * 0.5
        }
        Dim::D3 => {
            let lx = ((g(0, gx) * size[0]).powi(2)
                + (g(1, gx) * size[1]).powi(2)
                + (g(2, gx) * size[2]).powi(2))
            .sqrt();
            let ly = ((g(0, gy) * size[0]).powi(2)
                + (g(1, gy) * size[1]).powi(2)
                + (g(2, gy) * size[2]).powi(2))
            .sqrt();
            lx.max(ly)
        }
        _ => {
            let lx = ((g(0, gx) * size[0]).powi(2) + (g(1, gx) * size[1]).powi(2)).sqrt();
            let ly = ((g(0, gy) * size[0]).powi(2) + (g(1, gy) * size[1]).powi(2)).sqrt();
            lx.max(ly)
        }
    };
    if rho <= 0.0 || !rho.is_finite() {
        return if rho.is_infinite() { 1000.0 } else { -1000.0 };
    }
    rho.log2()
}

// ------------------------------------------------------------ alvos

/// Fatia mutável de pixels de um alvo (uma camada, algumas linhas).
pub enum PxMut<'a> {
    U8(&'a mut [[u8; 4]]),
    F32(&'a mut [[f32; 4]]),
    I32(&'a mut [[i32; 4]]),
    U32(&'a mut [[u32; 4]]),
    Depth(&'a mut [f32]),
    DepthStencil(&'a mut [f32], &'a mut [u8]),
    Stencil(&'a mut [u8]),
    None,
}

/// Vista mutável de uma camada de uma imagem.
pub fn layer_mut(img: &mut Image, layer: u32) -> PxMut<'_> {
    let n = (img.w * img.h) as usize;
    let a = n * layer.min(img.d.saturating_sub(1)) as usize;
    let b = a + n;
    match &mut img.px {
        Pixels::U8(v) => PxMut::U8(&mut v[a..b]),
        Pixels::F32(v) => PxMut::F32(&mut v[a..b]),
        Pixels::I32(v) => PxMut::I32(&mut v[a..b]),
        Pixels::U32(v) => PxMut::U32(&mut v[a..b]),
        Pixels::Depth(v) => PxMut::Depth(&mut v[a..b]),
        Pixels::DepthStencil(d, s) => PxMut::DepthStencil(&mut d[a..b], &mut s[a..b]),
        Pixels::Stencil(v) => PxMut::Stencil(&mut v[a..b]),
        Pixels::None => PxMut::None,
    }
}

fn split_px(px: PxMut<'_>, at: usize) -> (PxMut<'_>, PxMut<'_>) {
    match px {
        PxMut::U8(v) => {
            let (a, b) = v.split_at_mut(at.min(v.len()));
            (PxMut::U8(a), PxMut::U8(b))
        }
        PxMut::F32(v) => {
            let (a, b) = v.split_at_mut(at.min(v.len()));
            (PxMut::F32(a), PxMut::F32(b))
        }
        PxMut::I32(v) => {
            let (a, b) = v.split_at_mut(at.min(v.len()));
            (PxMut::I32(a), PxMut::I32(b))
        }
        PxMut::U32(v) => {
            let (a, b) = v.split_at_mut(at.min(v.len()));
            (PxMut::U32(a), PxMut::U32(b))
        }
        PxMut::Depth(v) => {
            let (a, b) = v.split_at_mut(at.min(v.len()));
            (PxMut::Depth(a), PxMut::Depth(b))
        }
        PxMut::DepthStencil(d, s) => {
            let k = at.min(d.len());
            let (a, b) = d.split_at_mut(k);
            let (c, e) = s.split_at_mut(k);
            (PxMut::DepthStencil(a, c), PxMut::DepthStencil(b, e))
        }
        PxMut::Stencil(v) => {
            let (a, b) = v.split_at_mut(at.min(v.len()));
            (PxMut::Stencil(a), PxMut::Stencil(b))
        }
        PxMut::None => (PxMut::None, PxMut::None),
    }
}

/// Alvo de cor.
pub struct ColorTarget<'a> {
    pub px: PxMut<'a>,
    pub fmt: u32,
    pub comps: u8,
    pub srgb: bool,
    /// Bits por canal das normalizadas de menos de 8 bits (quantização).
    pub bits: [u8; 4],
}

/// Alvos de um desenho (as linhas `y0..y1` do framebuffer de largura `w`).
pub struct Targets<'a> {
    pub w: u32,
    pub y0: u32,
    pub y1: u32,
    /// Por buffer de desenho (índice = local de saída do fragment shader).
    pub colors: Vec<Option<ColorTarget<'a>>>,
    pub depth: PxMut<'a>,
}

impl<'a> Targets<'a> {
    /// Divide em faixas de linhas (fronteiras em `rows`, crescentes).
    pub fn split(self, rows: &[u32]) -> Vec<Targets<'a>> {
        let mut out = Vec::new();
        let mut rest = self;
        for &r in rows {
            if r <= rest.y0 || r >= rest.y1 {
                continue;
            }
            let at = ((r - rest.y0) * rest.w) as usize;
            let mut ca = Vec::new();
            let mut cb = Vec::new();
            for c in rest.colors {
                match c {
                    Some(c) => {
                        let (a, b) = split_px(c.px, at);
                        ca.push(Some(ColorTarget {
                            px: a,
                            fmt: c.fmt,
                            comps: c.comps,
                            srgb: c.srgb,
                            bits: c.bits,
                        }));
                        cb.push(Some(ColorTarget {
                            px: b,
                            fmt: c.fmt,
                            comps: c.comps,
                            srgb: c.srgb,
                            bits: c.bits,
                        }));
                    }
                    None => {
                        ca.push(None);
                        cb.push(None);
                    }
                }
            }
            let (da, db) = split_px(rest.depth, at);
            out.push(Targets {
                w: rest.w,
                y0: rest.y0,
                y1: r,
                colors: ca,
                depth: da,
            });
            rest = Targets {
                w: rest.w,
                y0: r,
                y1: rest.y1,
                colors: cb,
                depth: db,
            };
        }
        out.push(rest);
        out
    }
}

// ------------------------------------------------------------ estado fixo

#[derive(Clone, Copy, Debug)]
pub struct StencilFace {
    pub func: u32,
    pub reference: i32,
    pub mask: u32,
    pub fail: u32,
    pub zfail: u32,
    pub zpass: u32,
    pub writemask: u32,
}

impl Default for StencilFace {
    fn default() -> Self {
        StencilFace {
            func: gl::ALWAYS,
            reference: 0,
            mask: 0xFFFF_FFFF,
            fail: gl::KEEP,
            zfail: gl::KEEP,
            zpass: gl::KEEP,
            writemask: 0xFFFF_FFFF,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Blend {
    pub enabled: bool,
    pub eq_rgb: u32,
    pub eq_a: u32,
    pub src_rgb: u32,
    pub dst_rgb: u32,
    pub src_a: u32,
    pub dst_a: u32,
    pub color: [f32; 4],
}

impl Default for Blend {
    fn default() -> Self {
        Blend {
            enabled: false,
            eq_rgb: gl::FUNC_ADD,
            eq_a: gl::FUNC_ADD,
            src_rgb: gl::ONE,
            dst_rgb: gl::ZERO,
            src_a: gl::ONE,
            dst_a: gl::ZERO,
            color: [0.0; 4],
        }
    }
}

/// Estado fixo de um desenho.
#[derive(Clone, Debug)]
pub struct Fixed {
    pub viewport: [i32; 4],
    pub depth_range: [f32; 2],
    pub scissor: Option<[i32; 4]>,
    /// Face descartada (`FRONT`/`BACK`/`FRONT_AND_BACK`) quando o culling está ligado.
    pub cull: Option<u32>,
    pub front_ccw: bool,
    pub depth_test: bool,
    pub depth_func: u32,
    pub depth_write: bool,
    pub stencil_test: bool,
    pub stencil: [StencilFace; 2],
    pub blend: Blend,
    pub color_mask: [bool; 4],
    pub polygon_offset: Option<(f32, f32)>,
    /// Bits do buffer de profundidade (para o `units` do polygon offset).
    pub depth_bits: u32,
    pub has_depth: bool,
    pub has_stencil: bool,
}

/// Uma entrada de atributo (por local).
#[derive(Clone, Debug)]
pub struct AttribIn<'a> {
    pub reg: u32,
    /// Componentes que o shader lê neste local.
    pub rows: u8,
    pub base: Base,
    pub data: Option<&'a [u8]>,
    pub size: u8,
    pub ty: u32,
    pub normalized: bool,
    pub integer: bool,
    pub stride: u32,
    pub offset: u32,
    pub divisor: u32,
    pub generic: [u32; 4],
}

fn attr_size(ty: u32) -> usize {
    match ty {
        gl::BYTE | gl::UNSIGNED_BYTE => 1,
        gl::SHORT | gl::UNSIGNED_SHORT | gl::HALF_FLOAT | gl::HALF_FLOAT_OES => 2,
        _ => 4,
    }
}

/// Lê um atributo do vértice/instância (componentes em bits de registrador).
pub fn fetch_attrib(a: &AttribIn, vertex: u32, instance: u32) -> [u32; 4] {
    let Some(data) = a.data else {
        return a.generic;
    };
    let idx = instance.checked_div(a.divisor).unwrap_or(vertex) as usize;
    let es = attr_size(a.ty);
    let packed = matches!(
        a.ty,
        gl::INT_2_10_10_10_REV | gl::UNSIGNED_INT_2_10_10_10_REV
    );
    let stride = if a.stride > 0 {
        a.stride as usize
    } else if packed {
        4
    } else {
        es * a.size as usize
    };
    let o = a.offset as usize + idx * stride;
    let need = if packed { 4 } else { es * a.size as usize };
    let mut out = if a.integer {
        [0, 0, 0, 1]
    } else {
        [0, 0, 0, 1f32.to_bits()]
    };
    if o + need > data.len() {
        return out;
    }
    if packed {
        let x = u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
        let signed = a.ty == gl::INT_2_10_10_10_REV;
        let comp = |sh: u32, bits: u32| -> f32 {
            let v = (x >> sh) & ((1 << bits) - 1);
            if signed {
                let sv = ((v << (32 - bits)) as i32) >> (32 - bits);
                if a.normalized {
                    (sv as f32 / ((1 << (bits - 1)) - 1) as f32).max(-1.0)
                } else {
                    sv as f32
                }
            } else if a.normalized {
                v as f32 / ((1u32 << bits) - 1) as f32
            } else {
                v as f32
            }
        };
        let v = [comp(0, 10), comp(10, 10), comp(20, 10), comp(30, 2)];
        for k in 0..a.size.min(4) as usize {
            out[k] = v[k].to_bits();
        }
        return out;
    }
    for k in 0..a.size as usize {
        let p = o + k * es;
        let (fv, iv): (f32, u32) = match a.ty {
            gl::BYTE => {
                let x = data[p] as i8;
                (
                    (if a.normalized {
                        (x as f32 / 127.0).max(-1.0)
                    } else {
                        x as f32
                    }),
                    x as i32 as u32,
                )
            }
            gl::UNSIGNED_BYTE => {
                let x = data[p];
                (
                    (if a.normalized {
                        x as f32 / 255.0
                    } else {
                        x as f32
                    }),
                    x as u32,
                )
            }
            gl::SHORT => {
                let x = i16::from_le_bytes([data[p], data[p + 1]]);
                (
                    (if a.normalized {
                        (x as f32 / 32767.0).max(-1.0)
                    } else {
                        x as f32
                    }),
                    x as i32 as u32,
                )
            }
            gl::UNSIGNED_SHORT => {
                let x = u16::from_le_bytes([data[p], data[p + 1]]);
                (
                    (if a.normalized {
                        x as f32 / 65535.0
                    } else {
                        x as f32
                    }),
                    x as u32,
                )
            }
            gl::INT => {
                let x = i32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
                (
                    (if a.normalized {
                        (x as f64 / i32::MAX as f64).max(-1.0) as f32
                    } else {
                        x as f32
                    }),
                    x as u32,
                )
            }
            gl::UNSIGNED_INT => {
                let x = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
                (
                    (if a.normalized {
                        (x as f64 / u32::MAX as f64) as f32
                    } else {
                        x as f32
                    }),
                    x,
                )
            }
            gl::HALF_FLOAT | gl::HALF_FLOAT_OES => {
                let x = u16::from_le_bytes([data[p], data[p + 1]]);
                (vm::h2f(x as u32), 0)
            }
            _ => {
                let x = f32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]);
                (x, 0)
            }
        };
        out[k] = if a.integer { iv } else { fv.to_bits() };
    }
    out
}

/// Programa e dados de um desenho.
pub struct DrawProg<'a> {
    pub linked: &'a Linked,
    /// Armazenamento dos uniforms (palavras).
    pub storage: &'a [u32],
    /// Dados de cada bloco ativo (bytes do intervalo ligado).
    pub blocks: Vec<&'a [u8]>,
    pub attribs: Vec<AttribIn<'a>>,
    /// Registradores extras do VS a guardar (transform feedback).
    pub extra_out: Vec<(u32, u32)>,
}

fn load_uniforms(m: &mut Machine, map: &[(u32, u32)], storage: &[u32]) {
    for &(r, w) in map {
        m.regs[r as usize] = [storage.get(w as usize).copied().unwrap_or(0); LANES];
    }
}

fn load_blocks(m: &mut Machine, p: &DrawProg, vs: bool) {
    for (bi, b) in p.linked.blocks.iter().enumerate() {
        let data = p.blocks.get(bi).copied().unwrap_or(&[]);
        let map = if vs { &b.vs_map } else { &b.fs_map };
        for &(r, off, base) in map {
            let o = off as usize;
            let mut v = if o + 4 <= data.len() {
                u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]])
            } else {
                0
            };
            if base == Base::Bool {
                v = (v != 0) as u32;
            }
            m.regs[r as usize] = [v; LANES];
        }
    }
}

/// O que a rasterização precisa do programa (sem `Rc`: vai para threads).
pub struct FsInfo<'a> {
    pub prog: &'a Program,
    pub builtins: &'a crate::glsl::gen::Builtins,
    pub varyings: &'a [crate::glsl::Varying],
    pub outputs: &'a [(u32, u32, u32, Base)],
    pub broadcast: bool,
    pub fs_map: &'a [(u32, u32)],
    pub storage: &'a [u32],
    /// (mapa do estágio, dados) de cada bloco.
    pub blocks: Vec<(&'a [(u32, u32, Base)], &'a [u8])>,
    pub nvary: usize,
}

impl<'a> FsInfo<'a> {
    pub fn new(p: &'a DrawProg<'a>) -> FsInfo<'a> {
        let l = p.linked;
        FsInfo {
            prog: &l.fs.prog,
            builtins: &l.fs.builtins,
            varyings: &l.varyings,
            outputs: &l.outputs,
            broadcast: l.broadcast,
            fs_map: &l.fs_map,
            storage: p.storage,
            blocks: l
                .blocks
                .iter()
                .enumerate()
                .map(|(i, b)| (b.fs_map.as_slice(), p.blocks.get(i).copied().unwrap_or(&[])))
                .collect(),
            nvary: l.varying_size as usize,
        }
    }
}

/// Saídas do estágio de vértices: por vértice `[x, y, z, w, tamanho do
/// ponto, varyings..., extras...]`.
pub struct VsOut {
    pub stride: usize,
    pub data: Vec<f32>,
}

impl VsOut {
    pub fn vert(&self, i: usize) -> &[f32] {
        &self.data[i * self.stride..(i + 1) * self.stride]
    }
}

/// Roda o vertex shader para cada vértice de `verts`.
pub fn vertex_stage(
    p: &DrawProg,
    units: &Units,
    webgl2: bool,
    verts: &[u32],
    instance: u32,
    depth_range: [f32; 2],
) -> VsOut {
    let l = p.linked;
    let vs = &l.vs;
    let prog: &Program = &vs.prog;
    let mut m = Machine::new(prog);
    load_uniforms(&mut m, &l.vs_map, p.storage);
    load_blocks(&mut m, p, true);
    if let Some(r) = vs.builtins.depth_range {
        let n = depth_range[0];
        let fr = depth_range[1];
        m.regs[r as usize] = [n.to_bits(); LANES];
        m.regs[r as usize + 1] = [fr.to_bits(); LANES];
        m.regs[r as usize + 2] = [(fr - n).to_bits(); LANES];
    }
    let extra: u32 = p.extra_out.iter().map(|x| x.1).sum();
    let stride = 5 + l.varying_size as usize + extra as usize;
    let mut data = vec![0f32; verts.len() * stride];
    let mut env = TexEnv { units, webgl2 };
    for (ci, chunk) in verts.chunks(LANES).enumerate() {
        let n = chunk.len();
        let active: Mask = if n == LANES { vm::FULL } else { (1 << n) - 1 };
        for a in &p.attribs {
            for (lane, &v) in chunk.iter().enumerate() {
                let val = fetch_attrib(a, v, instance);
                for k in 0..a.rows as usize {
                    m.regs[a.reg as usize + k][lane] = val[k];
                }
            }
        }
        if let Some(r) = vs.builtins.vertex_id {
            for (lane, &v) in chunk.iter().enumerate() {
                m.regs[r as usize][lane] = v;
            }
        }
        if let Some(r) = vs.builtins.instance_id {
            m.regs[r as usize] = [instance; LANES];
        }
        m.run(prog, active, &mut env);
        for lane in 0..n {
            let o = (ci * LANES + lane) * stride;
            let out = &mut data[o..o + stride];
            if let Some(r) = vs.builtins.position {
                for k in 0..4 {
                    out[k] = f32::from_bits(m.regs[r as usize + k][lane]);
                }
            }
            out[4] = match vs.builtins.point_size {
                Some(r) => f32::from_bits(m.regs[r as usize][lane]),
                None => 1.0,
            };
            let mut k = 5;
            for v in &l.varyings {
                for c in 0..v.n {
                    out[k] = f32::from_bits(m.regs[(v.vs_reg + c) as usize][lane]);
                    k += 1;
                }
            }
            for &(r, nn) in &p.extra_out {
                for c in 0..nn {
                    out[k] = f32::from_bits(m.regs[(r + c) as usize][lane]);
                    k += 1;
                }
            }
        }
    }
    VsOut { stride, data }
}

// ------------------------------------------------------------ primitivas

/// Primitiva em espaço de janela, pronta para rasterizar.
pub enum Prim {
    Tri {
        /// Vértices em ponto fixo (8 bits de subpixel).
        x: [i64; 3],
        y: [i64; 3],
        z: [f32; 3],
        iw: [f32; 3],
        /// Varyings de cada vértice (índices em `Setup::vary`).
        v: [usize; 3],
        /// Vértice provocante (varyings `flat`).
        flat: usize,
        area: i64,
        front: bool,
        bbox: [i32; 4],
        zoff: f32,
    },
    Line {
        p: [[f32; 4]; 2],
        v: [usize; 2],
        flat: usize,
    },
    Point {
        x: f32,
        y: f32,
        z: f32,
        size: f32,
        v: usize,
    },
}

/// Resultado da montagem: primitivas e varyings dos vértices (inclusive os
/// criados pelo recorte).
pub struct Setup {
    pub prims: Vec<Prim>,
    pub vary: Vec<f32>,
    pub nvary: usize,
}

#[derive(Clone)]
struct CV {
    c: [f32; 4],
    v: Vec<f32>,
}

fn lerp_cv(a: &CV, b: &CV, t: f32) -> CV {
    let mut c = [0.0; 4];
    for k in 0..4 {
        c[k] = a.c[k] + (b.c[k] - a.c[k]) * t;
    }
    CV {
        c,
        v: a.v.iter().zip(&b.v).map(|(x, y)| x + (y - x) * t).collect(),
    }
}

/// Recorta um polígono contra `z >= -w` e `z <= w` (e `w > 0`).
fn clip_poly(poly: Vec<CV>) -> Vec<CV> {
    let mut cur = poly;
    let planes: [fn(&[f32; 4]) -> f32; 3] = [|c| c[2] + c[3], |c| c[3] - c[2], |c| c[3] - 1e-6];
    for pl in planes {
        if cur.is_empty() {
            break;
        }
        let mut out = Vec::with_capacity(cur.len() + 2);
        for i in 0..cur.len() {
            let a = &cur[i];
            let b = &cur[(i + 1) % cur.len()];
            let da = pl(&a.c);
            let db = pl(&b.c);
            if da >= 0.0 {
                out.push(a.clone());
            }
            if (da >= 0.0) != (db >= 0.0) {
                let t = da / (da - db);
                out.push(lerp_cv(a, b, t));
            }
        }
        cur = out;
    }
    cur
}

/// Converte vértices de recorte em espaço de janela e monta primitivas.
pub struct Assembler<'a> {
    pub fx: &'a Fixed,
    pub vs: &'a VsOut,
    pub nvary: usize,
    pub setup: Setup,
    /// Índice do vértice em `vs` → posição em `setup.vary` (cache).
    pub vmap: Vec<usize>,
}

const NOV: usize = usize::MAX;

impl<'a> Assembler<'a> {
    pub fn new(fx: &'a Fixed, vs: &'a VsOut, nvary: usize, nverts: usize) -> Self {
        Assembler {
            fx,
            vs,
            nvary,
            setup: Setup {
                prims: Vec::new(),
                vary: Vec::new(),
                nvary,
            },
            vmap: vec![NOV; nverts],
        }
    }

    fn vary_of(&mut self, i: usize) -> usize {
        if self.vmap[i] != NOV {
            return self.vmap[i];
        }
        let at = self.setup.vary.len();
        let v = &self.vs.vert(i)[5..5 + self.nvary];
        self.setup.vary.extend_from_slice(v);
        self.vmap[i] = at;
        at
    }

    fn push_vary(&mut self, v: &[f32]) -> usize {
        let at = self.setup.vary.len();
        self.setup.vary.extend_from_slice(v);
        at
    }

    fn window(&self, c: &[f32; 4]) -> (f32, f32, f32, f32) {
        let vp = self.fx.viewport;
        let iw = 1.0 / c[3];
        let (nx, ny, nz) = (c[0] * iw, c[1] * iw, c[2] * iw);
        let x = vp[0] as f32 + (nx + 1.0) * 0.5 * vp[2] as f32;
        let y = vp[1] as f32 + (ny + 1.0) * 0.5 * vp[3] as f32;
        let (n, f) = (self.fx.depth_range[0], self.fx.depth_range[1]);
        let z = n + (f - n) * (nz * 0.5 + 0.5);
        (x, y, z, iw)
    }

    fn bounds(&self) -> [i32; 4] {
        let vp = self.fx.viewport;
        let mut b = [vp[0], vp[1], vp[0] + vp[2], vp[1] + vp[3]];
        if let Some(s) = self.fx.scissor {
            b[0] = b[0].max(s[0]);
            b[1] = b[1].max(s[1]);
            b[2] = b[2].min(s[0] + s[2]);
            b[3] = b[3].min(s[1] + s[3]);
        }
        b
    }

    /// Triângulo dos vértices `i0, i1, i2`; `flat` = vértice provocante (0..3).
    pub fn triangle(&mut self, idx: [usize; 3]) {
        let cs: Vec<[f32; 4]> = idx
            .iter()
            .map(|&i| {
                let v = self.vs.vert(i);
                [v[0], v[1], v[2], v[3]]
            })
            .collect();
        if cs.iter().any(|c| c.iter().any(|x| !x.is_finite())) {
            return;
        }
        let inside = |c: &[f32; 4]| c[2] >= -c[3] && c[2] <= c[3] && c[3] > 1e-6;
        // Descartes triviais (todos fora de um mesmo plano).
        for k in 0..3 {
            if cs.iter().all(|c| c[k] > c[3]) || cs.iter().all(|c| c[k] < -c[3]) {
                return;
            }
        }
        let provoking = idx[2];
        let flat_v = self.vary_of(provoking);
        if cs.iter().all(inside) {
            let v = [
                self.vary_of(idx[0]),
                self.vary_of(idx[1]),
                self.vary_of(idx[2]),
            ];
            let w: Vec<_> = cs.iter().map(|c| self.window(c)).collect();
            self.emit_tri([w[0], w[1], w[2]], v, flat_v);
            return;
        }
        let poly: Vec<CV> = idx
            .iter()
            .zip(&cs)
            .map(|(&i, c)| CV {
                c: *c,
                v: self.vs.vert(i)[5..5 + self.nvary].to_vec(),
            })
            .collect();
        // A orientação do polígono recortado é a do original.
        let clipped = clip_poly(poly);
        if clipped.len() < 3 {
            return;
        }
        let ids: Vec<usize> = clipped.iter().map(|p| self.push_vary(&p.v)).collect();
        let ws: Vec<_> = clipped.iter().map(|p| self.window(&p.c)).collect();
        for k in 1..clipped.len() - 1 {
            self.emit_tri(
                [ws[0], ws[k], ws[k + 1]],
                [ids[0], ids[k], ids[k + 1]],
                flat_v,
            );
        }
    }

    fn emit_tri(&mut self, w: [(f32, f32, f32, f32); 3], v: [usize; 3], flat: usize) {
        let fx = |x: f32| (x * 256.0).round() as i64;
        let mut x = [fx(w[0].0), fx(w[1].0), fx(w[2].0)];
        let mut y = [fx(w[0].1), fx(w[1].1), fx(w[2].1)];
        let mut z = [w[0].2, w[1].2, w[2].2];
        let mut iw = [w[0].3, w[1].3, w[2].3];
        let mut v = v;
        let area = (x[1] - x[0]) * (y[2] - y[0]) - (x[2] - x[0]) * (y[1] - y[0]);
        if area == 0 {
            return;
        }
        let ccw = area > 0;
        let front = ccw == self.fx.front_ccw;
        if let Some(c) = self.fx.cull {
            if c == gl::FRONT_AND_BACK || (c == gl::FRONT && front) || (c == gl::BACK && !front) {
                return;
            }
        }
        let mut area = area;
        if area < 0 {
            x.swap(1, 2);
            y.swap(1, 2);
            z.swap(1, 2);
            iw.swap(1, 2);
            v.swap(1, 2);
            area = -area;
        }
        let b = self.bounds();
        let minx = ((x.iter().min().unwrap() >> 8) as i32).max(b[0]);
        let miny = ((y.iter().min().unwrap() >> 8) as i32).max(b[1]);
        let maxx = (((x.iter().max().unwrap() + 255) >> 8) as i32).min(b[2]);
        let maxy = (((y.iter().max().unwrap() + 255) >> 8) as i32).min(b[3]);
        if minx >= maxx || miny >= maxy {
            return;
        }
        // Polygon offset: inclinação máxima da profundidade.
        let zoff = match self.fx.polygon_offset {
            Some((factor, units)) => {
                let a = area as f32 / 65536.0;
                let (x0, y0) = (x[0] as f32 / 256.0, y[0] as f32 / 256.0);
                let (x1, y1) = (x[1] as f32 / 256.0, y[1] as f32 / 256.0);
                let (x2, y2) = (x[2] as f32 / 256.0, y[2] as f32 / 256.0);
                let dzdx = ((z[1] - z[0]) * (y2 - y0) - (z[2] - z[0]) * (y1 - y0)) / a;
                let dzdy = ((z[2] - z[0]) * (x1 - x0) - (z[1] - z[0]) * (x2 - x0)) / a;
                let m = dzdx.abs().max(dzdy.abs());
                let r = 1.0 / (1u64 << self.fx.depth_bits.clamp(1, 24)) as f32;
                factor * m + units * r
            }
            None => 0.0,
        };
        self.setup.prims.push(Prim::Tri {
            x,
            y,
            z,
            iw,
            v,
            flat,
            area,
            front,
            bbox: [minx, miny, maxx, maxy],
            zoff,
        });
    }

    pub fn line(&mut self, a: usize, b: usize) {
        let ca = self.vs.vert(a);
        let cb = self.vs.vert(b);
        let mut pa = CV {
            c: [ca[0], ca[1], ca[2], ca[3]],
            v: ca[5..5 + self.nvary].to_vec(),
        };
        let mut pb = CV {
            c: [cb[0], cb[1], cb[2], cb[3]],
            v: cb[5..5 + self.nvary].to_vec(),
        };
        if pa.c.iter().chain(pb.c.iter()).any(|x| !x.is_finite()) {
            return;
        }
        let flat = self.vary_of(b);
        let planes: [fn(&[f32; 4]) -> f32; 3] = [|c| c[2] + c[3], |c| c[3] - c[2], |c| c[3] - 1e-6];
        for pl in planes {
            let da = pl(&pa.c);
            let db = pl(&pb.c);
            if da < 0.0 && db < 0.0 {
                return;
            }
            if da < 0.0 {
                pa = lerp_cv(&pa, &pb, da / (da - db));
            } else if db < 0.0 {
                pb = lerp_cv(&pb, &pa, db / (db - da));
            }
        }
        let va = self.push_vary(&pa.v);
        let vb = self.push_vary(&pb.v);
        let wa = self.window(&pa.c);
        let wb = self.window(&pb.c);
        self.setup.prims.push(Prim::Line {
            p: [[wa.0, wa.1, wa.2, wa.3], [wb.0, wb.1, wb.2, wb.3]],
            v: [va, vb],
            flat,
        });
    }

    pub fn point(&mut self, i: usize) {
        let c = self.vs.vert(i);
        let cc = [c[0], c[1], c[2], c[3]];
        if cc.iter().any(|x| !x.is_finite()) || !(cc[2] >= -cc[3] && cc[2] <= cc[3] && cc[3] > 0.0)
        {
            return;
        }
        let size = c[4].clamp(1.0, 1024.0);
        let w = self.window(&cc);
        let v = self.vary_of(i);
        self.setup.prims.push(Prim::Point {
            x: w.0,
            y: w.1,
            z: w.2,
            size,
            v,
        });
    }
}

// ------------------------------------------------------------ fragmentos

/// Entradas de um bloco de 16 fragmentos.
struct Block {
    x: [i32; LANES],
    y: [i32; LANES],
    /// Pistas cobertas (as outras podem ser auxiliares das derivadas).
    cover: Mask,
    /// Pistas que rodam o shader (cobertas + auxiliares dos quads).
    run: Mask,
    z: [f32; LANES],
    iw: [f32; LANES],
    front: bool,
    point: Option<[[f32; 2]; LANES]>,
}

/// Estado de rasterização de uma faixa.
pub struct Raster<'a, 'b> {
    pub fx: &'a Fixed,
    pub fsi: &'a FsInfo<'a>,
    pub units: &'b Units<'a>,
    pub webgl2: bool,
    pub setup: &'a Setup,
    pub m: Machine,
    pub samples_passed: u64,
    /// O fragment shader pode descartar ou escreve a profundidade.
    pub late_z: bool,
}

impl<'a, 'b> Raster<'a, 'b> {
    pub fn new(
        fx: &'a Fixed,
        fsi: &'a FsInfo<'a>,
        units: &'b Units<'a>,
        webgl2: bool,
        setup: &'a Setup,
    ) -> Self {
        let mut m = Machine::new(fsi.prog);
        load_uniforms(&mut m, fsi.fs_map, fsi.storage);
        for (map, data) in &fsi.blocks {
            for &(r, off, base) in map.iter() {
                let o = off as usize;
                let mut v = if o + 4 <= data.len() {
                    u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]])
                } else {
                    0
                };
                if base == Base::Bool {
                    v = (v != 0) as u32;
                }
                m.regs[r as usize] = [v; LANES];
            }
        }
        if let Some(r) = fsi.builtins.depth_range {
            let (n, f) = (fx.depth_range[0], fx.depth_range[1]);
            m.regs[r as usize] = [n.to_bits(); LANES];
            m.regs[r as usize + 1] = [f.to_bits(); LANES];
            m.regs[r as usize + 2] = [(f - n).to_bits(); LANES];
        }
        let late_z = fsi.builtins.frag_depth.is_some() || has_discard(&fsi.prog.nodes);
        Raster {
            fx,
            fsi,
            units,
            webgl2,
            setup,
            m,
            samples_passed: 0,
            late_z,
        }
    }

    /// Rasteriza todas as primitivas nas linhas do alvo.
    pub fn run(&mut self, t: &mut Targets) {
        for i in 0..self.setup.prims.len() {
            match &self.setup.prims[i] {
                Prim::Tri { .. } => self.tri(i, t),
                Prim::Line { .. } => self.line(i, t),
                Prim::Point { .. } => self.point(i, t),
            }
        }
    }

    fn tri(&mut self, pi: usize, t: &mut Targets) {
        let Prim::Tri {
            x,
            y,
            z,
            iw,
            v,
            flat,
            area,
            front,
            bbox,
            zoff,
        } = &self.setup.prims[pi]
        else {
            return;
        };
        let y0 = bbox[1].max(t.y0 as i32);
        let y1 = bbox[3].min(t.y1 as i32);
        if y0 >= y1 {
            return;
        }
        // Arestas: E_k = aresta oposta ao vértice k.
        let edge = |a: usize, b: usize| {
            let (ax, ay, bx, by) = (x[a], y[a], x[b], y[b]);
            let dx = bx - ax;
            let dy = by - ay;
            // Regra topo-esquerda (área positiva = anti-horário, y para cima).
            let top_left = (dy == 0 && dx < 0) || dy < 0;
            (ax, ay, dx, dy, if top_left { 0 } else { -1 })
        };
        let e = [edge(1, 2), edge(2, 0), edge(0, 1)];
        let nv = self.setup.nvary;
        let inv_area = 1.0 / *area as f64;
        let bx0 = bbox[0] & !3;
        let by0 = y0 & !3;
        let mut vbuf = vec![0f32; nv * LANES];
        let mut by = by0;
        while by < y1 {
            let mut bx = bx0;
            while bx < bbox[2] {
                let mut blk = Block {
                    x: [0; LANES],
                    y: [0; LANES],
                    cover: 0,
                    run: 0,
                    z: [0.0; LANES],
                    iw: [0.0; LANES],
                    front: *front,
                    point: None,
                };
                let mut lam = [[0f64; 3]; LANES];
                for l in 0..LANES {
                    let q = l / 4;
                    let px = bx + (q % 2) as i32 * 2 + (l % 2) as i32;
                    let py = by + (q / 2) as i32 * 2 + ((l / 2) % 2) as i32;
                    blk.x[l] = px;
                    blk.y[l] = py;
                    let cx = px as i64 * 256 + 128;
                    let cy = py as i64 * 256 + 128;
                    let mut inside = px >= bbox[0] && px < bbox[2] && py >= y0 && py < y1;
                    for k in 0..3 {
                        let (ax, ay, dx, dy, bias) = e[k];
                        // ev > 0 dentro (anti-horário); `bias` exclui arestas não topo-esquerda.
                        let ev = dx * (cy - ay) - dy * (cx - ax);
                        if ev + bias < 0 {
                            inside = false;
                        }
                        lam[l][k] = ev as f64 * inv_area;
                    }
                    if inside {
                        blk.cover |= 1 << l;
                    }
                }
                if blk.cover != 0 {
                    blk.run = quads_of(blk.cover);
                    for l in 0..LANES {
                        let (a, b, c) = (lam[l][0] as f32, lam[l][1] as f32, lam[l][2] as f32);
                        blk.z[l] = a * z[0] + b * z[1] + c * z[2] + zoff;
                        let w0 = a * iw[0];
                        let w1 = b * iw[1];
                        let w2 = c * iw[2];
                        let s = w0 + w1 + w2;
                        blk.iw[l] = s;
                        let inv = if s != 0.0 { 1.0 / s } else { 0.0 };
                        let (p0, p1, p2) = (w0 * inv, w1 * inv, w2 * inv);
                        let (o0, o1, o2) = (v[0], v[1], v[2]);
                        let va = &self.setup.vary;
                        for k in 0..nv {
                            vbuf[k * LANES + l] =
                                p0 * va[o0 + k] + p1 * va[o1 + k] + p2 * va[o2 + k];
                        }
                    }
                    self.shade(&blk, &vbuf, *flat, t);
                }
                bx += 4;
            }
            by += 4;
        }
    }

    fn point(&mut self, pi: usize, t: &mut Targets) {
        let Prim::Point { x, y, z, size, v } = &self.setup.prims[pi] else {
            return;
        };
        let h = size * 0.5;
        let mut b = [
            (x - h).floor() as i32,
            (y - h).floor() as i32,
            (x + h).ceil() as i32,
            (y + h).ceil() as i32,
        ];
        b[0] = b[0].max(0);
        b[1] = b[1].max(t.y0 as i32);
        b[2] = b[2].min(t.w as i32);
        b[3] = b[3].min(t.y1 as i32);
        if let Some(s) = self.fx.scissor {
            b[0] = b[0].max(s[0]);
            b[1] = b[1].max(s[1]);
            b[2] = b[2].min(s[0] + s[2]);
            b[3] = b[3].min(s[1] + s[3]);
        }
        if b[0] >= b[2] || b[1] >= b[3] {
            return;
        }
        let nv = self.setup.nvary;
        let mut vbuf = vec![0f32; nv * LANES];
        for k in 0..nv {
            let val = self.setup.vary[v + k];
            for l in 0..LANES {
                vbuf[k * LANES + l] = val;
            }
        }
        let mut by = b[1] & !3;
        while by < b[3] {
            let mut bx = b[0] & !3;
            while bx < b[2] {
                let mut blk = Block {
                    x: [0; LANES],
                    y: [0; LANES],
                    cover: 0,
                    run: 0,
                    z: [*z; LANES],
                    iw: [1.0; LANES],
                    front: true,
                    point: Some([[0.0; 2]; LANES]),
                };
                let mut pc = [[0f32; 2]; LANES];
                for l in 0..LANES {
                    let q = l / 4;
                    let px = bx + (q % 2) as i32 * 2 + (l % 2) as i32;
                    let py = by + (q / 2) as i32 * 2 + ((l / 2) % 2) as i32;
                    blk.x[l] = px;
                    blk.y[l] = py;
                    let cx = px as f32 + 0.5;
                    let cy = py as f32 + 0.5;
                    pc[l] = [(cx - x) / size + 0.5, 0.5 - (cy - y) / size];
                    if px >= b[0]
                        && px < b[2]
                        && py >= b[1]
                        && py < b[3]
                        && (cx - x).abs() <= h
                        && (cy - y).abs() <= h
                    {
                        blk.cover |= 1 << l;
                    }
                }
                blk.point = Some(pc);
                if blk.cover != 0 {
                    blk.run = quads_of(blk.cover);
                    self.shade(&blk, &vbuf, *v, t);
                }
                bx += 4;
            }
            by += 4;
        }
    }

    fn line(&mut self, pi: usize, t: &mut Targets) {
        let Prim::Line { p, v, flat } = &self.setup.prims[pi] else {
            return;
        };
        let (a, b) = (p[0], p[1]);
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let xmajor = dx.abs() >= dy.abs();
        let len = if xmajor { dx.abs() } else { dy.abs() };
        if len < 1e-6 {
            return;
        }
        // Fragmentos: um por coluna (ou linha) do eixo maior, saída em diamante.
        let (s0, s1) = if xmajor { (a[0], b[0]) } else { (a[1], b[1]) };
        let (lo, hi) = (s0.min(s1), s0.max(s1));
        let start = (lo - 0.5).round() as i32;
        let end = (hi - 0.5).round() as i32;
        let mut frags: Vec<(i32, i32, f32)> = Vec::new();
        for i in start..end {
            let c = i as f32 + 0.5;
            let tt = ((c - s0) / (s1 - s0)).clamp(0.0, 1.0);
            let (px, py) = if xmajor {
                (i, (a[1] + dy * tt).floor() as i32)
            } else {
                ((a[0] + dx * tt).floor() as i32, i)
            };
            frags.push((px, py, tt));
        }
        let b4 = {
            let vp = self.fx.viewport;
            let mut bb = [
                vp[0],
                vp[1].max(t.y0 as i32),
                (vp[0] + vp[2]).min(t.w as i32),
                (vp[1] + vp[3]).min(t.y1 as i32),
            ];
            if let Some(s) = self.fx.scissor {
                bb[0] = bb[0].max(s[0]);
                bb[1] = bb[1].max(s[1]);
                bb[2] = bb[2].min(s[0] + s[2]);
                bb[3] = bb[3].min(s[1] + s[3]);
            }
            bb
        };
        frags.retain(|&(x, y, _)| x >= b4[0].max(0) && x < b4[2] && y >= b4[1] && y < b4[3]);
        let nv = self.setup.nvary;
        let mut vbuf = vec![0f32; nv * LANES];
        for chunk in frags.chunks(LANES) {
            let mut blk = Block {
                x: [0; LANES],
                y: [0; LANES],
                cover: 0,
                run: 0,
                z: [0.0; LANES],
                iw: [0.0; LANES],
                front: true,
                point: None,
            };
            for (l, &(x, y, tt)) in chunk.iter().enumerate() {
                blk.x[l] = x;
                blk.y[l] = y;
                blk.cover |= 1 << l;
                blk.z[l] = a[2] + (b[2] - a[2]) * tt;
                let wa = (1.0 - tt) * a[3];
                let wb = tt * b[3];
                let s = wa + wb;
                blk.iw[l] = s;
                let (pa, pb) = if s != 0.0 {
                    (wa / s, wb / s)
                } else {
                    (1.0 - tt, tt)
                };
                for k in 0..nv {
                    vbuf[k * LANES + l] =
                        pa * self.setup.vary[v[0] + k] + pb * self.setup.vary[v[1] + k];
                }
            }
            blk.run = blk.cover;
            self.shade(&blk, &vbuf, *flat, t);
        }
    }

    /// Roda o fragment shader num bloco e aplica os testes e escritas.
    fn shade(&mut self, blk: &Block, vbuf: &[f32], flat: usize, t: &mut Targets) {
        let fx = self.fx;
        let linked = self.fsi;
        let w = t.w as usize;
        // Testes cedo (sem discard nem gl_FragDepth).
        let mut cover = blk.cover;
        let face = if blk.front { 0 } else { 1 };
        if !self.late_z {
            cover = self.tests(blk, cover, &blk.z, face, t);
            if cover == 0 {
                return;
            }
        }
        let run = if self.late_z {
            blk.run
        } else {
            quads_of(cover) & blk.run
        };
        let m = &mut self.m;
        // Entradas do fragment shader.
        let mut k = 0;
        for v in linked.varyings {
            for c in 0..v.n as usize {
                let r = (v.fs_reg as usize) + c;
                if v.flat {
                    let val = self.setup.vary[flat + k + c];
                    m.regs[r] = [val.to_bits(); LANES];
                } else {
                    let src = &vbuf[(k + c) * LANES..(k + c + 1) * LANES];
                    for l in 0..LANES {
                        m.regs[r][l] = src[l].to_bits();
                    }
                }
            }
            k += v.n as usize;
        }
        if let Some(r) = linked.builtins.frag_coord {
            let r = r as usize;
            for l in 0..LANES {
                m.regs[r][l] = (blk.x[l] as f32 + 0.5).to_bits();
                m.regs[r + 1][l] = (blk.y[l] as f32 + 0.5).to_bits();
                m.regs[r + 2][l] = blk.z[l].to_bits();
                m.regs[r + 3][l] = blk.iw[l].to_bits();
            }
        }
        if let Some(r) = linked.builtins.front_facing {
            m.regs[r as usize] = [blk.front as u32; LANES];
        }
        if let Some(r) = linked.builtins.point_coord {
            let r = r as usize;
            let pc = blk.point.unwrap_or([[0.5, 0.5]; LANES]);
            for l in 0..LANES {
                m.regs[r][l] = pc[l][0].to_bits();
                m.regs[r + 1][l] = pc[l][1].to_bits();
            }
        }
        // Saídas começam zeradas (o shader pode não escrever todas).
        for &(_, r, n, _) in linked.outputs {
            for c in 0..n {
                m.regs[(r + c) as usize] = [0; LANES];
            }
        }
        let mut env = TexEnv {
            units: self.units,
            webgl2: self.webgl2,
        };
        let alive = m.run(linked.prog, run, &mut env);
        let mut live = cover & alive;
        if live == 0 {
            return;
        }
        let mut z = blk.z;
        if let Some(r) = linked.builtins.frag_depth {
            for l in 0..LANES {
                z[l] = f32::from_bits(self.m.regs[r as usize][l]);
            }
        }
        if self.late_z {
            live = self.tests(blk, live, &z, face, t);
            if live == 0 {
                return;
            }
        }
        self.samples_passed += live.count_ones() as u64;
        // Escrita das cores.
        let regs = &self.m.regs;
        for (slot, tgt) in t.colors.iter_mut().enumerate() {
            let Some(tgt) = tgt else { continue };
            // Fonte: saída do local `slot`, ou gl_FragColor replicado.
            let src = linked
                .outputs
                .iter()
                .find(|o| o.0 == slot as u32)
                .or_else(|| {
                    if linked.broadcast {
                        linked.outputs.first()
                    } else {
                        None
                    }
                });
            let Some(&(_, r, n, base)) = src else {
                continue;
            };
            for l in 0..LANES {
                if live & (1 << l) == 0 {
                    continue;
                }
                let i = (blk.y[l] as usize - t.y0 as usize) * w + blk.x[l] as usize;
                let mut c = [0u32; 4];
                for k in 0..(n as usize).min(4) {
                    c[k] = regs[r as usize + k][l];
                }
                write_color(tgt, i, c, base, n, fx);
            }
        }
    }

    /// Testes de estêncil e profundidade (com atualização); devolve as pistas que passaram.
    fn tests(
        &mut self,
        blk: &Block,
        mask: Mask,
        z: &[f32; LANES],
        face: usize,
        t: &mut Targets,
    ) -> Mask {
        let fx = self.fx;
        if !(fx.depth_test && fx.has_depth) && !(fx.stencil_test && fx.has_stencil) {
            return mask;
        }
        let w = t.w as usize;
        let mut out = 0;
        for l in 0..LANES {
            if mask & (1 << l) == 0 {
                continue;
            }
            let i = (blk.y[l] as usize - t.y0 as usize) * w + blk.x[l] as usize;
            let zv = z[l].clamp(0.0, 1.0);
            let (dref, sref): (Option<&mut f32>, Option<&mut u8>) = match &mut t.depth {
                PxMut::Depth(d) => (d.get_mut(i), None),
                PxMut::DepthStencil(d, s) => (d.get_mut(i), s.get_mut(i)),
                PxMut::Stencil(s) => (None, s.get_mut(i)),
                _ => (None, None),
            };
            // Estêncil.
            let st = &fx.stencil[face];
            let mut stencil_ok = true;
            let mut sval = 0u8;
            let stencil_on = fx.stencil_test && sref.is_some();
            if stencil_on {
                sval = **sref.as_ref().unwrap();
                let r = (st.reference.clamp(0, 255) as u32) & st.mask;
                let sv = sval as u32 & st.mask;
                stencil_ok = cmp(st.func, r as f32, sv as f32);
            }
            let depth_ok = if fx.depth_test {
                match &dref {
                    Some(d) => cmp(fx.depth_func, zv, **d),
                    None => true,
                }
            } else {
                true
            };
            if stencil_on {
                let op = if !stencil_ok {
                    st.fail
                } else if !depth_ok {
                    st.zfail
                } else {
                    st.zpass
                };
                let nv = stencil_op(op, sval, st.reference.clamp(0, 255) as u8);
                let wm = (st.writemask & 0xff) as u8;
                if let Some(s) = sref {
                    *s = (sval & !wm) | (nv & wm);
                }
            }
            if stencil_ok && depth_ok {
                if fx.depth_test && fx.depth_write {
                    if let Some(d) = dref {
                        *d = zv;
                    }
                }
                out |= 1 << l;
            }
        }
        out
    }
}

fn has_discard(nodes: &[vm::Node]) -> bool {
    nodes.iter().any(|n| match n {
        vm::Node::Discard => true,
        vm::Node::If { then, els, .. } => has_discard(then) || has_discard(els),
        vm::Node::Loop {
            pre, body, step, ..
        } => has_discard(pre) || has_discard(body) || has_discard(step),
        vm::Node::Func(b) => has_discard(b),
        _ => false,
    })
}

/// Expande a máscara para quads inteiros (pistas auxiliares das derivadas).
#[inline]
fn quads_of(m: Mask) -> Mask {
    let mut r = 0;
    for q in 0..LANES / 4 {
        if (m >> (q * 4)) & 0xF != 0 {
            r |= 0xF << (q * 4);
        }
    }
    r
}

#[inline]
fn cmp(func: u32, a: f32, b: f32) -> bool {
    match func {
        gl::NEVER => false,
        gl::LESS => a < b,
        gl::EQUAL => a == b,
        gl::LEQUAL => a <= b,
        gl::GREATER => a > b,
        gl::NOTEQUAL => a != b,
        gl::GEQUAL => a >= b,
        _ => true,
    }
}

fn stencil_op(op: u32, v: u8, r: u8) -> u8 {
    match op {
        gl::ZERO => 0,
        gl::REPLACE => r,
        gl::INCR => v.saturating_add(1),
        gl::DECR => v.saturating_sub(1),
        gl::INVERT => !v,
        gl::INCR_WRAP => v.wrapping_add(1),
        gl::DECR_WRAP => v.wrapping_sub(1),
        _ => v,
    }
}

fn factor(f: u32, s: [f32; 4], d: [f32; 4], c: [f32; 4], k: usize) -> f32 {
    match f {
        gl::ZERO => 0.0,
        gl::ONE => 1.0,
        gl::SRC_COLOR => s[k],
        gl::ONE_MINUS_SRC_COLOR => 1.0 - s[k],
        gl::DST_COLOR => d[k],
        gl::ONE_MINUS_DST_COLOR => 1.0 - d[k],
        gl::SRC_ALPHA => s[3],
        gl::ONE_MINUS_SRC_ALPHA => 1.0 - s[3],
        gl::DST_ALPHA => d[3],
        gl::ONE_MINUS_DST_ALPHA => 1.0 - d[3],
        gl::CONSTANT_COLOR => c[k],
        gl::ONE_MINUS_CONSTANT_COLOR => 1.0 - c[k],
        gl::CONSTANT_ALPHA => c[3],
        gl::ONE_MINUS_CONSTANT_ALPHA => 1.0 - c[3],
        gl::SRC_ALPHA_SATURATE => {
            if k == 3 {
                1.0
            } else {
                s[3].min(1.0 - d[3])
            }
        }
        _ => 0.0,
    }
}

fn equation(eq: u32, s: f32, fs: f32, d: f32, fd: f32) -> f32 {
    match eq {
        gl::FUNC_SUBTRACT => s * fs - d * fd,
        gl::FUNC_REVERSE_SUBTRACT => d * fd - s * fs,
        gl::MIN => s.min(d),
        gl::MAX => s.max(d),
        _ => s * fs + d * fd,
    }
}

/// Mistura e escreve uma cor no alvo.
fn write_color(t: &mut ColorTarget, i: usize, c: [u32; 4], base: Base, _n: u32, fx: &Fixed) {
    let mask = fx.color_mask;
    let b = &fx.blend;
    match &mut t.px {
        PxMut::U8(px) => {
            let Some(p) = px.get_mut(i) else { return };
            // Caminho comum: RGBA8/RGB8 sem mistura, sRGB nem máscara.
            if !b.enabled
                && !t.srgb
                && base == Base::Float
                && mask == [true; 4]
                && t.bits.iter().all(|&x| x == 8 || x == 0)
            {
                let q = |x: u32| {
                    let f = f32::from_bits(x);
                    if f.is_nan() {
                        0
                    } else {
                        (f.clamp(0.0, 1.0) * 255.0).round() as u8
                    }
                };
                *p = [
                    q(c[0]),
                    if t.comps >= 2 { q(c[1]) } else { 0 },
                    if t.comps >= 3 { q(c[2]) } else { 0 },
                    if t.comps >= 4 { q(c[3]) } else { 255 },
                ];
                return;
            }
            let mut s = c.map(f32::from_bits);
            if base != Base::Float {
                s = [0.0; 4];
            }
            let s = s.map(|x| if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) });
            let dst = p.map(|x| x as f32 / 255.0);
            let dlin = if t.srgb {
                [srgb_dec(dst[0]), srgb_dec(dst[1]), srgb_dec(dst[2]), dst[3]]
            } else {
                dst
            };
            let mut out = s;
            if b.enabled {
                let cc = b.color.map(|x| x.clamp(0.0, 1.0));
                for k in 0..4 {
                    let (sf, df, eq) = if k < 3 {
                        (b.src_rgb, b.dst_rgb, b.eq_rgb)
                    } else {
                        (b.src_a, b.dst_a, b.eq_a)
                    };
                    out[k] = equation(
                        eq,
                        s[k],
                        factor(sf, s, dlin, cc, k),
                        dlin[k],
                        factor(df, s, dlin, cc, k),
                    )
                    .clamp(0.0, 1.0);
                }
            }
            if t.srgb {
                out = [srgb_enc(out[0]), srgb_enc(out[1]), srgb_enc(out[2]), out[3]];
            }
            for k in 0..4 {
                if !mask[k] {
                    continue;
                }
                let bits = t.bits[k];
                let v = if bits > 0 && bits < 8 {
                    let m = ((1u32 << bits) - 1) as f32;
                    ((out[k] * m).round() / m * 255.0).round()
                } else {
                    (out[k] * 255.0).round()
                };
                p[k] = v as u8;
            }
            if t.comps < 4 {
                p[3] = 255;
            }
            if t.comps < 3 {
                p[2] = 0;
            }
            if t.comps < 2 {
                p[1] = 0;
            }
        }
        PxMut::F32(px) => {
            let Some(p) = px.get_mut(i) else { return };
            let s = c.map(f32::from_bits);
            let mut out = s;
            if b.enabled {
                let d = *p;
                for k in 0..4 {
                    let (sf, df, eq) = if k < 3 {
                        (b.src_rgb, b.dst_rgb, b.eq_rgb)
                    } else {
                        (b.src_a, b.dst_a, b.eq_a)
                    };
                    out[k] = equation(
                        eq,
                        s[k],
                        factor(sf, s, d, b.color, k),
                        d[k],
                        factor(df, s, d, b.color, k),
                    );
                }
            }
            for k in 0..4 {
                if mask[k] {
                    p[k] = out[k];
                }
            }
            if t.comps < 4 {
                p[3] = 1.0;
            }
            if t.comps < 3 {
                p[2] = 0.0;
            }
            if t.comps < 2 {
                p[1] = 0.0;
            }
        }
        PxMut::I32(px) => {
            let Some(p) = px.get_mut(i) else { return };
            for k in 0..4 {
                if mask[k] {
                    p[k] = c[k] as i32;
                }
            }
        }
        PxMut::U32(px) => {
            let Some(p) = px.get_mut(i) else { return };
            for k in 0..4 {
                if mask[k] {
                    p[k] = c[k];
                }
            }
        }
        _ => {}
    }
}

/// Rasteriza `setup` nos alvos, dividindo em faixas entre threads se valer a pena.
pub fn raster(
    fx: &Fixed,
    fsi: &FsInfo,
    units: &Units,
    webgl2: bool,
    setup: &Setup,
    targets: Targets,
    h: u32,
) -> u64 {
    // Área estimada (para decidir se vale paralelizar).
    let mut area: u64 = 0;
    for p in &setup.prims {
        area += match p {
            Prim::Tri { bbox, .. } => {
                ((bbox[2] - bbox[0]).max(0) as u64) * ((bbox[3] - bbox[1]).max(0) as u64)
            }
            Prim::Point { size, .. } => (*size as u64 + 1).pow(2),
            Prim::Line { .. } => 64,
        };
        if area > 1 << 20 {
            break;
        }
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(8);
    if threads <= 1 || area < 40_000 || h < 32 {
        let mut r = Raster::new(fx, fsi, units, webgl2, setup);
        let mut t = targets;
        r.run(&mut t);
        return r.samples_passed;
    }
    // Faixas de altura múltipla de 4 (blocos inteiros por faixa).
    let n = threads as u32;
    let band = (h.div_ceil(n) + 3) & !3;
    let rows: Vec<u32> = (1..n).map(|k| k * band).filter(|&r| r < h).collect();
    let parts = targets.split(&rows);
    std::thread::scope(|sc| {
        let hs: Vec<_> = parts
            .into_iter()
            .map(|mut t| {
                sc.spawn(move || {
                    let mut r = Raster::new(fx, fsi, units, webgl2, setup);
                    r.run(&mut t);
                    r.samples_passed
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or(0)).sum()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quads() {
        assert_eq!(quads_of(0b10), 0xF);
        assert_eq!(quads_of(1 << 13), 0xF000);
    }
}
