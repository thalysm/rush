//! Estado de um contexto WebGL 1/2: objetos, ligações, validação dos
//! argumentos com os códigos de erro da especificação, consultas e a
//! execução dos comandos (o desenho fica em [`crate::draw`]).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::consts as gl;
use crate::draw::{
    self, AttribIn, Blend, ColorTarget, DrawProg, Fixed, FsInfo, PxMut, SampTex, StencilFace,
    Targets, Units,
};
use crate::glsl::gen::{limits, Compiled, Options, Stage};
use crate::glsl::ty::{Base, Ty};
use crate::glsl::vm::Dim;
use crate::glsl::{self, Linked};
use crate::ops::Op;
use crate::tex::{self, fmt_info, DomImage, Image, Pixels, SamplerParams, Store, Unpack};

pub const MAX_TEXTURE_SIZE: u32 = 4096;
pub const MAX_CUBE_SIZE: u32 = 4096;
pub const MAX_3D_SIZE: u32 = 256;
pub const MAX_LAYERS: u32 = 256;
pub const MAX_RENDERBUFFER_SIZE: u32 = 4096;
pub const MAX_SAMPLES: u32 = 4;
pub const MAX_COLOR_ATTACHMENTS: u32 = 8;
pub const MAX_UBO_BINDINGS: u32 = 24;
pub const MAX_TF_BUFFERS: u32 = 4;
pub const MAX_UNIFORM_BLOCK_SIZE: u32 = 16384;
pub const UBO_ALIGN: u32 = 16;

/// Argumento de um comando.
#[derive(Clone, Debug)]
pub enum Arg {
    Null,
    Num(f64),
    Str(String),
    /// Bytes de um `ArrayBufferView`/`ArrayBuffer`.
    Bytes(Vec<u8>),
    Image(DomImage),
}

/// Resultado de um comando.
#[derive(Clone, Debug)]
pub enum Ret {
    Void,
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    F32(Vec<f32>),
    I32(Vec<i32>),
    U32(Vec<u32>),
    Bools(Vec<bool>),
    /// Objeto pelo id (o lado JS mapeia para o objeto WebGL).
    Obj(u32),
    Objs(Vec<u32>),
    Bytes(Vec<u8>),
    /// `WebGLActiveInfo`: nome, tamanho, tipo.
    Info(String, i32, u32),
    /// `WebGLShaderPrecisionFormat`.
    Precision(i32, i32, i32),
    Nums(Vec<f64>),
    /// `readPixels` com parte fora do framebuffer: dados e máscara por byte
    /// (1 = escrever; os outros bytes do destino ficam como estavam).
    Partial(Vec<u8>, Vec<u8>),
}

/// Conversões de WebIDL a partir de um número JS.
fn to_u32(x: f64) -> u32 {
    if !x.is_finite() {
        return 0;
    }
    (x.trunc() as i64).rem_euclid(1 << 32) as u32
}
fn to_i32(x: f64) -> i32 {
    to_u32(x) as i32
}
fn to_i64(x: f64) -> i64 {
    if !x.is_finite() {
        return 0;
    }
    x.trunc() as i64
}

struct A<'a>(&'a [Arg]);

impl A<'_> {
    fn n(&self, i: usize) -> f64 {
        match self.0.get(i) {
            Some(Arg::Num(x)) => *x,
            _ => 0.0,
        }
    }
    fn u(&self, i: usize) -> u32 {
        to_u32(self.n(i))
    }
    fn i(&self, i: usize) -> i32 {
        to_i32(self.n(i))
    }
    fn l(&self, i: usize) -> i64 {
        to_i64(self.n(i))
    }
    fn f(&self, i: usize) -> f32 {
        self.n(i) as f32
    }
    fn b(&self, i: usize) -> bool {
        self.n(i) != 0.0
    }
    fn s(&self, i: usize) -> &str {
        match self.0.get(i) {
            Some(Arg::Str(s)) => s,
            _ => "",
        }
    }
    fn bytes(&self, i: usize) -> Option<&[u8]> {
        match self.0.get(i) {
            Some(Arg::Bytes(b)) => Some(b),
            _ => None,
        }
    }
    fn image(&self, i: usize) -> Option<&DomImage> {
        match self.0.get(i) {
            Some(Arg::Image(b)) => Some(b),
            _ => None,
        }
    }
    fn len(&self) -> usize {
        self.0.len()
    }
}

/// Atributos de criação do contexto.
#[derive(Clone, Copy, Debug)]
pub struct Attrs {
    pub alpha: bool,
    pub depth: bool,
    pub stencil: bool,
    pub antialias: bool,
    pub premultiplied_alpha: bool,
    pub preserve_drawing_buffer: bool,
}

impl Default for Attrs {
    fn default() -> Self {
        Attrs {
            alpha: true,
            depth: true,
            stencil: false,
            antialias: true,
            premultiplied_alpha: true,
            preserve_drawing_buffer: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BufKind {
    Undefined,
    Element,
    Other,
}

struct Buffer {
    data: Vec<u8>,
    usage: u32,
    kind: BufKind,
    deleted: bool,
}

#[derive(Clone, Copy, Debug)]
struct VAttrib {
    enabled: bool,
    size: u8,
    ty: u32,
    normalized: bool,
    integer: bool,
    stride: u32,
    offset: u32,
    buffer: u32,
    divisor: u32,
}

impl Default for VAttrib {
    fn default() -> Self {
        VAttrib {
            enabled: false,
            size: 4,
            ty: gl::FLOAT,
            normalized: false,
            integer: false,
            stride: 0,
            offset: 0,
            buffer: 0,
            divisor: 0,
        }
    }
}

#[derive(Clone)]
struct Vao {
    attribs: Vec<VAttrib>,
    element: u32,
    deleted: bool,
    bound_once: bool,
}

impl Vao {
    fn new() -> Vao {
        Vao {
            attribs: vec![VAttrib::default(); limits::MAX_VERTEX_ATTRIBS as usize],
            element: 0,
            deleted: false,
            bound_once: false,
        }
    }
}

struct Texture {
    target: u32,
    /// Faces (1 ou 6) × níveis.
    faces: Vec<Vec<Image>>,
    params: SamplerParams,
    base_level: u32,
    max_level: u32,
    immutable: bool,
    immutable_levels: u32,
    deleted: bool,
}

struct Renderbuffer {
    img: Image,
    samples: u32,
    deleted: bool,
    bound_once: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Att {
    Tex {
        id: u32,
        face: u32,
        level: u32,
        layer: u32,
    },
    Rb(u32),
}

struct Framebuffer {
    att: HashMap<u32, Att>,
    draw_buffers: Vec<u32>,
    read_buffer: u32,
    deleted: bool,
    bound_once: bool,
}

struct Shader {
    ty: u32,
    source: String,
    compiled: Option<Rc<Compiled>>,
    log: String,
    deleted: bool,
}

struct Program {
    shaders: Vec<u32>,
    linked: Option<Rc<Linked>>,
    link_status: bool,
    log: String,
    storage: Vec<u32>,
    bindings: HashMap<String, u32>,
    block_bindings: Vec<u32>,
    tf_varyings: Vec<String>,
    tf_mode: u32,
    /// Varyings capturados na última ligação: (nome, tipo GL, tamanho, registrador, componentes).
    tf_linked: Vec<(String, u32, u32, u32, u32)>,
    tf_linked_mode: u32,
    validate: bool,
    deleted: bool,
}

struct Query {
    target: u32,
    result: u64,
    deleted: bool,
}

struct Sampler {
    params: SamplerParams,
    deleted: bool,
}

struct Tf {
    buffers: Vec<(u32, u64, u64)>,
    active: bool,
    paused: bool,
    mode: u32,
    program: u32,
    /// Vértices já escritos (por buffer, em componentes).
    written: Vec<u64>,
    deleted: bool,
    bound_once: bool,
}

impl Tf {
    fn new() -> Tf {
        Tf {
            buffers: vec![(0, 0, 0); MAX_TF_BUFFERS as usize],
            active: false,
            paused: false,
            mode: 0,
            program: 0,
            written: vec![0; MAX_TF_BUFFERS as usize],
            deleted: false,
            bound_once: false,
        }
    }
}

#[derive(Clone, Copy)]
struct Generic {
    v: [u32; 4],
    /// 0 float, 1 int, 2 uint
    kind: u8,
}

/// Estatísticas para medições (ADR 0013).
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub draws: u64,
    pub triangles: u64,
    pub fragments: u64,
}

/// Contexto WebGL.
pub struct Context {
    pub version: u32,
    pub attrs: Attrs,
    errors: Vec<u32>,
    exts: HashSet<String>,
    next_id: u32,
    buffers: HashMap<u32, Buffer>,
    textures: HashMap<u32, Texture>,
    renderbuffers: HashMap<u32, Renderbuffer>,
    framebuffers: HashMap<u32, Framebuffer>,
    shaders: HashMap<u32, Shader>,
    programs: HashMap<u32, Program>,
    vaos: HashMap<u32, Vao>,
    queries: HashMap<u32, Query>,
    samplers: HashMap<u32, Sampler>,
    syncs: HashSet<u32>,
    tfs: HashMap<u32, Tf>,
    default_vao: Vao,
    default_tf: Tf,
    // Ligações
    array_buffer: u32,
    copy_read: u32,
    copy_write: u32,
    pack_buffer: u32,
    unpack_buffer: u32,
    uniform_buffer: u32,
    tf_buffer: u32,
    ubo: Vec<(u32, u64, u64)>,
    tf: u32,
    vao: u32,
    program: u32,
    draw_fb: u32,
    read_fb: u32,
    renderbuffer: u32,
    active_unit: u32,
    units: Vec<[u32; 4]>,
    unit_samplers: Vec<u32>,
    active_queries: HashMap<u32, u32>,
    generic: Vec<Generic>,
    // Estado fixo
    caps: HashSet<u32>,
    blend: Blend,
    clear_color: [f32; 4],
    clear_depth: f32,
    clear_stencil: i32,
    color_mask: [bool; 4],
    depth_mask: bool,
    depth_func: u32,
    depth_range: [f32; 2],
    stencil: [StencilFace; 2],
    cull_face: u32,
    front_face: u32,
    line_width: f32,
    polygon_offset: (f32, f32),
    sample_coverage: (f32, bool),
    scissor: [i32; 4],
    viewport: [i32; 4],
    hints: HashMap<u32, u32>,
    pack_alignment: u32,
    pack_row_length: u32,
    pack_skip_pixels: u32,
    pack_skip_rows: u32,
    unpack: Unpack,
    unpack_colorspace: u32,
    // Framebuffer padrão
    pub width: u32,
    pub height: u32,
    color: Image,
    depth_stencil: Image,
    default_draw_buffer: u32,
    default_read_buffer: u32,
    /// Conteúdo apresentado: o próximo uso limpa (preserveDrawingBuffer=false).
    pending_clear: bool,
    /// Desenhou desde a última apresentação.
    pub dirty: bool,
    pub stats: Stats,
}

fn is_pow2(x: u32) -> bool {
    x != 0 && x & (x - 1) == 0
}

fn log2_floor(x: u32) -> u32 {
    31 - x.max(1).leading_zeros()
}

fn target_dim(t: u32) -> Option<usize> {
    Some(match t {
        gl::TEXTURE_2D => 0,
        gl::TEXTURE_CUBE_MAP => 1,
        gl::TEXTURE_3D => 2,
        gl::TEXTURE_2D_ARRAY => 3,
        _ => return None,
    })
}

fn is_cube_face(t: u32) -> bool {
    (gl::TEXTURE_CUBE_MAP_POSITIVE_X..=gl::TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(&t)
}

fn type_size(ty: u32) -> u32 {
    match ty {
        gl::BYTE | gl::UNSIGNED_BYTE => 1,
        gl::SHORT | gl::UNSIGNED_SHORT | gl::HALF_FLOAT | gl::HALF_FLOAT_OES => 2,
        _ => 4,
    }
}

impl Context {
    pub fn new(version: u32, attrs: Attrs, width: u32, height: u32) -> Context {
        let mut c = Context {
            version,
            attrs,
            errors: Vec::new(),
            exts: HashSet::new(),
            next_id: 1,
            buffers: HashMap::new(),
            textures: HashMap::new(),
            renderbuffers: HashMap::new(),
            framebuffers: HashMap::new(),
            shaders: HashMap::new(),
            programs: HashMap::new(),
            vaos: HashMap::new(),
            queries: HashMap::new(),
            samplers: HashMap::new(),
            syncs: HashSet::new(),
            tfs: HashMap::new(),
            default_vao: Vao::new(),
            default_tf: Tf::new(),
            array_buffer: 0,
            copy_read: 0,
            copy_write: 0,
            pack_buffer: 0,
            unpack_buffer: 0,
            uniform_buffer: 0,
            tf_buffer: 0,
            ubo: vec![(0, 0, 0); MAX_UBO_BINDINGS as usize],
            tf: 0,
            vao: 0,
            program: 0,
            draw_fb: 0,
            read_fb: 0,
            renderbuffer: 0,
            active_unit: 0,
            units: vec![[0; 4]; limits::MAX_COMBINED_TEXTURE_IMAGE_UNITS as usize],
            unit_samplers: vec![0; limits::MAX_COMBINED_TEXTURE_IMAGE_UNITS as usize],
            active_queries: HashMap::new(),
            generic: vec![
                Generic {
                    v: [0, 0, 0, 1f32.to_bits()],
                    kind: 0
                };
                limits::MAX_VERTEX_ATTRIBS as usize
            ],
            caps: [gl::DITHER].into_iter().collect(),
            blend: Blend::default(),
            clear_color: [0.0; 4],
            clear_depth: 1.0,
            clear_stencil: 0,
            color_mask: [true; 4],
            depth_mask: true,
            depth_func: gl::LESS,
            depth_range: [0.0, 1.0],
            stencil: [StencilFace::default(); 2],
            cull_face: gl::BACK,
            front_face: gl::CCW,
            line_width: 1.0,
            polygon_offset: (0.0, 0.0),
            sample_coverage: (1.0, false),
            scissor: [0, 0, width as i32, height as i32],
            viewport: [0, 0, width as i32, height as i32],
            hints: HashMap::new(),
            pack_alignment: 4,
            pack_row_length: 0,
            pack_skip_pixels: 0,
            pack_skip_rows: 0,
            unpack: Unpack::default(),
            unpack_colorspace: gl::BROWSER_DEFAULT_WEBGL,
            width: 0,
            height: 0,
            color: Image::default(),
            depth_stencil: Image::default(),
            default_draw_buffer: gl::BACK,
            default_read_buffer: gl::BACK,
            pending_clear: false,
            dirty: false,
            stats: Stats::default(),
        };
        c.resize(width, height);
        c
    }

    /// Redimensiona o framebuffer padrão (conteúdo zerado, como no navegador).
    pub fn resize(&mut self, w: u32, h: u32) {
        let w = w.clamp(1, MAX_RENDERBUFFER_SIZE);
        let h = h.clamp(1, MAX_RENDERBUFFER_SIZE);
        if w == self.width && h == self.height && self.color.defined() {
            return;
        }
        self.width = w;
        self.height = h;
        self.color = Image::new(
            w,
            h,
            1,
            if self.attrs.alpha {
                gl::RGBA8
            } else {
                gl::RGB8
            },
        );
        self.depth_stencil = match (self.attrs.depth, self.attrs.stencil) {
            (true, true) | (false, true) => Image::new(w, h, 1, gl::DEPTH24_STENCIL8),
            (true, false) => Image::new(w, h, 1, gl::DEPTH_COMPONENT24),
            _ => Image::default(),
        };
        if let Pixels::Depth(d) | Pixels::DepthStencil(d, _) = &mut self.depth_stencil.px {
            d.fill(1.0);
        }
        self.pending_clear = false;
        self.dirty = true;
    }

    pub fn webgl2(&self) -> bool {
        self.version >= 2
    }

    fn err(&mut self, e: u32) {
        if !self.errors.contains(&e) {
            self.errors.push(e);
        }
    }

    fn id(&mut self) -> u32 {
        let i = self.next_id;
        self.next_id += 1;
        i
    }

    pub fn ext(&self, n: &str) -> bool {
        self.exts.contains(n)
    }

    /// Extensões suportadas (só as que funcionam de verdade).
    pub fn supported_extensions(&self) -> Vec<&'static str> {
        let mut v = vec![
            "ANGLE_instanced_arrays",
            "EXT_blend_minmax",
            "EXT_color_buffer_half_float",
            "EXT_float_blend",
            "EXT_frag_depth",
            "EXT_shader_texture_lod",
            "EXT_sRGB",
            "EXT_texture_filter_anisotropic",
            "OES_element_index_uint",
            "OES_fbo_render_mipmap",
            "OES_standard_derivatives",
            "OES_texture_float",
            "OES_texture_float_linear",
            "OES_texture_half_float",
            "OES_texture_half_float_linear",
            "OES_vertex_array_object",
            "WEBGL_color_buffer_float",
            "WEBGL_debug_renderer_info",
            "WEBGL_depth_texture",
            "WEBGL_draw_buffers",
            "WEBGL_lose_context",
        ];
        if self.webgl2() {
            v = vec![
                "EXT_color_buffer_float",
                "EXT_color_buffer_half_float",
                "EXT_float_blend",
                "EXT_texture_filter_anisotropic",
                "OES_texture_float_linear",
                "WEBGL_debug_renderer_info",
                "WEBGL_lose_context",
            ];
        }
        v
    }

    // ------------------------------------------------------------ apresentação

    /// Antes de uma operação no framebuffer padrão: limpa o conteúdo já
    /// apresentado quando `preserveDrawingBuffer` é falso.
    fn touch_default(&mut self) {
        if self.pending_clear {
            self.pending_clear = false;
            // Reaproveita a memória: zera no lugar.
            let opaque = fmt_info(self.color.fmt).is_some_and(|i| i.comps < 4);
            if let Pixels::U8(px) = &mut self.color.px {
                px.fill([0, 0, 0, if opaque { 255 } else { 0 }]);
            }
            match &mut self.depth_stencil.px {
                Pixels::Depth(d) => d.fill(1.0),
                Pixels::DepthStencil(d, s) => {
                    d.fill(1.0);
                    s.fill(0);
                }
                _ => {}
            }
        }
    }

    /// Imagem para composição (ARGB pré-multiplicado, linha 0 no topo).
    /// Devolve `None` se nada mudou desde a última apresentação.
    pub fn present(&mut self) -> Option<(u32, u32, Vec<u32>)> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        let (w, h) = (self.width as usize, self.height as usize);
        let mut out = vec![0u32; w * h];
        if let Pixels::U8(px) = &self.color.px {
            let opaque = !self.attrs.alpha;
            let premul = self.attrs.premultiplied_alpha;
            for y in 0..h {
                let src = &px[(h - 1 - y) * w..(h - y) * w];
                let dst = &mut out[y * w..(y + 1) * w];
                for (d, p) in dst.iter_mut().zip(src) {
                    let a = if opaque { 255 } else { p[3] as u32 };
                    let (mut r, mut g, mut b) = (p[0] as u32, p[1] as u32, p[2] as u32);
                    if !premul && !opaque {
                        r = (r * a + 127) / 255;
                        g = (g * a + 127) / 255;
                        b = (b * a + 127) / 255;
                    } else if !opaque {
                        // Pré-multiplicado inválido (cor > alfa): satura no alfa.
                        r = r.min(a);
                        g = g.min(a);
                        b = b.min(a);
                    }
                    *d = (a << 24) | (r << 16) | (g << 8) | b;
                }
            }
        }
        if !self.attrs.preserve_drawing_buffer {
            self.pending_clear = true;
        }
        Some((self.width, self.height, out))
    }

    /// Conteúdo atual do framebuffer padrão em RGBA8 (linha 0 no topo), sem
    /// alterar o estado (para `drawImage`/`texImage2D` a partir do canvas).
    pub fn snapshot(&self) -> DomImage {
        let (w, h) = (self.width as usize, self.height as usize);
        let mut rgba = vec![0u8; w * h * 4];
        if let Pixels::U8(px) = &self.color.px {
            if !self.pending_clear {
                for y in 0..h {
                    for x in 0..w {
                        let p = px[(h - 1 - y) * w + x];
                        let o = (y * w + x) * 4;
                        let a = if self.attrs.alpha { p[3] } else { 255 };
                        rgba[o..o + 4].copy_from_slice(&[p[0], p[1], p[2], a]);
                    }
                }
            }
        }
        DomImage {
            w: w as u32,
            h: h as u32,
            rgba,
            premultiplied: self.attrs.premultiplied_alpha,
        }
    }

    /// Memória aproximada dos recursos (bytes).
    pub fn memory(&self) -> usize {
        let mut n = self.color.bytes() + self.depth_stencil.bytes();
        n += self.buffers.values().map(|b| b.data.len()).sum::<usize>();
        n += self
            .textures
            .values()
            .map(|t| t.faces.iter().flatten().map(|i| i.bytes()).sum::<usize>())
            .sum::<usize>();
        n += self
            .renderbuffers
            .values()
            .map(|r| r.img.bytes())
            .sum::<usize>();
        n
    }

    // ------------------------------------------------------------ objetos

    fn vao_ref(&self) -> &Vao {
        if self.vao == 0 {
            &self.default_vao
        } else {
            self.vaos.get(&self.vao).unwrap_or(&self.default_vao)
        }
    }

    fn vao_mut(&mut self) -> &mut Vao {
        if self.vao == 0 {
            &mut self.default_vao
        } else {
            self.vaos.get_mut(&self.vao).unwrap()
        }
    }

    fn tf_ref(&self) -> &Tf {
        if self.tf == 0 {
            &self.default_tf
        } else {
            self.tfs.get(&self.tf).unwrap_or(&self.default_tf)
        }
    }

    fn tf_mut(&mut self) -> &mut Tf {
        if self.tf == 0 {
            &mut self.default_tf
        } else {
            self.tfs.get_mut(&self.tf).unwrap()
        }
    }

    fn tf_active(&self) -> bool {
        let t = self.tf_ref();
        t.active && !t.paused
    }

    fn buffer_binding(&mut self, target: u32) -> Option<&mut u32> {
        let w2 = self.webgl2();
        Some(match target {
            gl::ARRAY_BUFFER => &mut self.array_buffer,
            gl::ELEMENT_ARRAY_BUFFER => {
                return Some(&mut self.vao_mut().element);
            }
            gl::COPY_READ_BUFFER if w2 => &mut self.copy_read,
            gl::COPY_WRITE_BUFFER if w2 => &mut self.copy_write,
            gl::PIXEL_PACK_BUFFER if w2 => &mut self.pack_buffer,
            gl::PIXEL_UNPACK_BUFFER if w2 => &mut self.unpack_buffer,
            gl::UNIFORM_BUFFER if w2 => &mut self.uniform_buffer,
            gl::TRANSFORM_FEEDBACK_BUFFER if w2 => &mut self.tf_buffer,
            _ => return None,
        })
    }

    fn bound_buffer(&mut self, target: u32) -> Option<u32> {
        self.buffer_binding(target).map(|b| *b)
    }

    fn fb_ref(&self, id: u32) -> Option<&Framebuffer> {
        if id == 0 {
            None
        } else {
            self.framebuffers.get(&id)
        }
    }

    fn fb_target(&self, target: u32) -> Option<u32> {
        match target {
            gl::FRAMEBUFFER | gl::DRAW_FRAMEBUFFER
                if target == gl::FRAMEBUFFER || self.webgl2() =>
            {
                Some(self.draw_fb)
            }
            gl::READ_FRAMEBUFFER if self.webgl2() => Some(self.read_fb),
            _ => None,
        }
    }

    /// Remove referências a objetos apagados das ligações atuais.
    fn unbind_buffer_everywhere(&mut self, id: u32) {
        for b in [
            &mut self.array_buffer,
            &mut self.copy_read,
            &mut self.copy_write,
            &mut self.pack_buffer,
            &mut self.unpack_buffer,
            &mut self.uniform_buffer,
            &mut self.tf_buffer,
        ] {
            if *b == id {
                *b = 0;
            }
        }
        for u in &mut self.ubo {
            if u.0 == id {
                *u = (0, 0, 0);
            }
        }
        let vao = self.vao_mut();
        if vao.element == id {
            vao.element = 0;
        }
        for a in &mut vao.attribs {
            if a.buffer == id {
                a.buffer = 0;
            }
        }
        if !self.tf_ref().active {
            for b in &mut self.tf_mut().buffers {
                if b.0 == id {
                    *b = (0, 0, 0);
                }
            }
        }
    }

    fn buffer_referenced(&self, id: u32) -> bool {
        let in_vao = |v: &Vao| v.element == id || v.attribs.iter().any(|a| a.buffer == id);
        in_vao(&self.default_vao)
            || self.vaos.values().any(in_vao)
            || self.default_tf.buffers.iter().any(|b| b.0 == id)
            || self
                .tfs
                .values()
                .any(|t| t.buffers.iter().any(|b| b.0 == id))
    }

    fn tex_referenced(&self, id: u32) -> bool {
        self.framebuffers.values().any(|f| {
            f.att
                .values()
                .any(|a| matches!(a, Att::Tex { id: t, .. } if *t == id))
        })
    }

    fn rb_referenced(&self, id: u32) -> bool {
        self.framebuffers
            .values()
            .any(|f| f.att.values().any(|a| *a == Att::Rb(id)))
    }

    fn collect_garbage(&mut self) {
        let dead: Vec<u32> = self
            .buffers
            .iter()
            .filter(|(_, b)| b.deleted)
            .map(|(k, _)| *k)
            .collect();
        for id in dead {
            if !self.buffer_referenced(id) {
                self.buffers.remove(&id);
            }
        }
        let dead: Vec<u32> = self
            .textures
            .iter()
            .filter(|(_, b)| b.deleted)
            .map(|(k, _)| *k)
            .collect();
        for id in dead {
            if !self.tex_referenced(id) {
                self.textures.remove(&id);
            }
        }
        let dead: Vec<u32> = self
            .renderbuffers
            .iter()
            .filter(|(_, b)| b.deleted)
            .map(|(k, _)| *k)
            .collect();
        for id in dead {
            if !self.rb_referenced(id) {
                self.renderbuffers.remove(&id);
            }
        }
        let dead: Vec<u32> = self
            .shaders
            .iter()
            .filter(|(_, b)| b.deleted)
            .map(|(k, _)| *k)
            .collect();
        for id in dead {
            if !self.programs.values().any(|p| p.shaders.contains(&id)) {
                self.shaders.remove(&id);
            }
        }
        let dead: Vec<u32> = self
            .programs
            .iter()
            .filter(|(_, b)| b.deleted)
            .map(|(k, _)| *k)
            .collect();
        for id in dead {
            if self.program != id
                && !self.tfs.values().any(|t| t.active && t.program == id)
                && !(self.default_tf.active && self.default_tf.program == id)
            {
                if let Some(p) = self.programs.remove(&id) {
                    for s in p.shaders {
                        if self.shaders.get(&s).is_some_and(|x| x.deleted)
                            && !self.programs.values().any(|p| p.shaders.contains(&s))
                        {
                            self.shaders.remove(&s);
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ texturas

    fn tex_for_target(&self, target: u32) -> Option<u32> {
        let unit = &self.units[self.active_unit as usize];
        let d = if is_cube_face(target) {
            1
        } else {
            match target {
                gl::TEXTURE_3D | gl::TEXTURE_2D_ARRAY if !self.webgl2() => return None,
                _ => target_dim(target)?,
            }
        };
        let id = unit[d];
        (id != 0).then_some(id)
    }

    fn level_image(&self, att: &Att) -> Option<&Image> {
        match att {
            Att::Tex {
                id, face, level, ..
            } => self
                .textures
                .get(id)?
                .faces
                .get(*face as usize)?
                .get(*level as usize),
            Att::Rb(id) => Some(&self.renderbuffers.get(id)?.img),
        }
    }

    /// Formato do tipo `type` que o WebGL 1 aceita com `format` (formato efetivo).
    fn effective_format(&self, ifmt: u32, format: u32, ty: u32) -> Result<u32, u32> {
        let w2 = self.webgl2();
        let known_format = matches!(
            format,
            gl::RGBA
                | gl::RGB
                | gl::LUMINANCE
                | gl::LUMINANCE_ALPHA
                | gl::ALPHA
                | gl::DEPTH_COMPONENT
                | gl::DEPTH_STENCIL
        ) || (w2
            && matches!(
                format,
                gl::RED
                    | gl::RG
                    | gl::RED_INTEGER
                    | gl::RG_INTEGER
                    | gl::RGB_INTEGER
                    | gl::RGBA_INTEGER
            ))
            || (self.ext("EXT_sRGB") && matches!(format, gl::SRGB | gl::SRGB_ALPHA_EXT));
        if !known_format {
            return Err(gl::INVALID_ENUM);
        }
        let known_type = matches!(
            ty,
            gl::UNSIGNED_BYTE
                | gl::UNSIGNED_SHORT_5_6_5
                | gl::UNSIGNED_SHORT_4_4_4_4
                | gl::UNSIGNED_SHORT_5_5_5_1
        ) || (ty == gl::FLOAT && (w2 || self.ext("OES_texture_float")))
            || (ty == gl::HALF_FLOAT_OES && !w2 && self.ext("OES_texture_half_float"))
            || ((ty == gl::UNSIGNED_SHORT || ty == gl::UNSIGNED_INT)
                && (w2 || self.ext("WEBGL_depth_texture")))
            || (ty == gl::UNSIGNED_INT_24_8 && (w2 || self.ext("WEBGL_depth_texture")))
            || (w2
                && matches!(
                    ty,
                    gl::BYTE
                        | gl::SHORT
                        | gl::INT
                        | gl::HALF_FLOAT
                        | gl::UNSIGNED_INT_2_10_10_10_REV
                        | gl::UNSIGNED_INT_10F_11F_11F_REV
                        | gl::UNSIGNED_INT_5_9_9_9_REV
                        | gl::FLOAT_32_UNSIGNED_INT_24_8_REV
                ));
        if !known_type {
            return Err(gl::INVALID_ENUM);
        }
        use crate::tex::{
            ALPHA16F, ALPHA32F, LUMINANCE16F, LUMINANCE32F, LUMINANCE_ALPHA16F, LUMINANCE_ALPHA32F,
        };
        // Formatos sem tamanho (WebGL 1 e 2): internalformat == format.
        if ifmt == format {
            let half = ty == gl::HALF_FLOAT_OES || ty == gl::HALF_FLOAT;
            let r = match (format, ty) {
                (gl::RGBA, gl::UNSIGNED_BYTE) => gl::RGBA8,
                (gl::RGB, gl::UNSIGNED_BYTE) => gl::RGB8,
                (gl::RGBA, gl::UNSIGNED_SHORT_4_4_4_4) => gl::RGBA4,
                (gl::RGBA, gl::UNSIGNED_SHORT_5_5_5_1) => gl::RGB5_A1,
                (gl::RGB, gl::UNSIGNED_SHORT_5_6_5) => gl::RGB565,
                (gl::LUMINANCE | gl::LUMINANCE_ALPHA | gl::ALPHA, gl::UNSIGNED_BYTE) => format,
                (gl::RGBA, gl::FLOAT) => gl::RGBA32F,
                (gl::RGB, gl::FLOAT) => gl::RGB32F,
                (gl::RGBA, _) if half => gl::RGBA16F,
                (gl::RGB, _) if half => gl::RGB16F,
                (gl::LUMINANCE, gl::FLOAT) => LUMINANCE32F,
                (gl::LUMINANCE_ALPHA, gl::FLOAT) => LUMINANCE_ALPHA32F,
                (gl::ALPHA, gl::FLOAT) => ALPHA32F,
                (gl::LUMINANCE, _) if half => LUMINANCE16F,
                (gl::LUMINANCE_ALPHA, _) if half => LUMINANCE_ALPHA16F,
                (gl::ALPHA, _) if half => ALPHA16F,
                (gl::DEPTH_COMPONENT, gl::UNSIGNED_SHORT) if !w2 => gl::DEPTH_COMPONENT16,
                (gl::DEPTH_COMPONENT, gl::UNSIGNED_INT) if !w2 => gl::DEPTH_COMPONENT24,
                (gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8) if !w2 => gl::DEPTH24_STENCIL8,
                (gl::SRGB, gl::UNSIGNED_BYTE) if !w2 => gl::SRGB8,
                (gl::SRGB_ALPHA_EXT, gl::UNSIGNED_BYTE) if !w2 => gl::SRGB8_ALPHA8,
                _ => return Err(gl::INVALID_OPERATION),
            };
            if half && w2 && ty == gl::HALF_FLOAT_OES {
                return Err(gl::INVALID_ENUM);
            }
            return Ok(r);
        }
        if !w2 {
            return Err(if fmt_info(ifmt).is_some() {
                gl::INVALID_OPERATION
            } else {
                gl::INVALID_VALUE
            });
        }
        // Tabela 3.2 do ES 3.0 (formatos com tamanho).
        let ok: &[u32] = match ifmt {
            gl::RGBA8 | gl::SRGB8_ALPHA8 => &[gl::RGBA, gl::UNSIGNED_BYTE],
            gl::RGB5_A1 => &[
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                gl::UNSIGNED_SHORT_5_5_5_1,
                gl::UNSIGNED_INT_2_10_10_10_REV,
            ],
            gl::RGBA4 => &[gl::RGBA, gl::UNSIGNED_BYTE, gl::UNSIGNED_SHORT_4_4_4_4],
            gl::RGBA8_SNORM => &[gl::RGBA, gl::BYTE],
            gl::RGB10_A2 => &[gl::RGBA, gl::UNSIGNED_INT_2_10_10_10_REV],
            gl::RGBA16F => &[gl::RGBA, gl::HALF_FLOAT, gl::FLOAT],
            gl::RGBA32F => &[gl::RGBA, gl::FLOAT],
            gl::RGBA8UI => &[gl::RGBA_INTEGER, gl::UNSIGNED_BYTE],
            gl::RGBA8I => &[gl::RGBA_INTEGER, gl::BYTE],
            gl::RGBA16UI => &[gl::RGBA_INTEGER, gl::UNSIGNED_SHORT],
            gl::RGBA16I => &[gl::RGBA_INTEGER, gl::SHORT],
            gl::RGBA32UI => &[gl::RGBA_INTEGER, gl::UNSIGNED_INT],
            gl::RGBA32I => &[gl::RGBA_INTEGER, gl::INT],
            gl::RGB10_A2UI => &[gl::RGBA_INTEGER, gl::UNSIGNED_INT_2_10_10_10_REV],
            gl::RGB8 | gl::SRGB8 => &[gl::RGB, gl::UNSIGNED_BYTE],
            gl::RGB565 => &[gl::RGB, gl::UNSIGNED_BYTE, gl::UNSIGNED_SHORT_5_6_5],
            gl::RGB8_SNORM => &[gl::RGB, gl::BYTE],
            gl::R11F_G11F_B10F => &[
                gl::RGB,
                gl::UNSIGNED_INT_10F_11F_11F_REV,
                gl::HALF_FLOAT,
                gl::FLOAT,
            ],
            gl::RGB9_E5 => &[
                gl::RGB,
                gl::UNSIGNED_INT_5_9_9_9_REV,
                gl::HALF_FLOAT,
                gl::FLOAT,
            ],
            gl::RGB16F => &[gl::RGB, gl::HALF_FLOAT, gl::FLOAT],
            gl::RGB32F => &[gl::RGB, gl::FLOAT],
            gl::RGB8UI => &[gl::RGB_INTEGER, gl::UNSIGNED_BYTE],
            gl::RGB8I => &[gl::RGB_INTEGER, gl::BYTE],
            gl::RGB16UI => &[gl::RGB_INTEGER, gl::UNSIGNED_SHORT],
            gl::RGB16I => &[gl::RGB_INTEGER, gl::SHORT],
            gl::RGB32UI => &[gl::RGB_INTEGER, gl::UNSIGNED_INT],
            gl::RGB32I => &[gl::RGB_INTEGER, gl::INT],
            gl::RG8 => &[gl::RG, gl::UNSIGNED_BYTE],
            gl::RG8_SNORM => &[gl::RG, gl::BYTE],
            gl::RG16F => &[gl::RG, gl::HALF_FLOAT, gl::FLOAT],
            gl::RG32F => &[gl::RG, gl::FLOAT],
            gl::RG8UI => &[gl::RG_INTEGER, gl::UNSIGNED_BYTE],
            gl::RG8I => &[gl::RG_INTEGER, gl::BYTE],
            gl::RG16UI => &[gl::RG_INTEGER, gl::UNSIGNED_SHORT],
            gl::RG16I => &[gl::RG_INTEGER, gl::SHORT],
            gl::RG32UI => &[gl::RG_INTEGER, gl::UNSIGNED_INT],
            gl::RG32I => &[gl::RG_INTEGER, gl::INT],
            gl::R8 => &[gl::RED, gl::UNSIGNED_BYTE],
            gl::R8_SNORM => &[gl::RED, gl::BYTE],
            gl::R16F => &[gl::RED, gl::HALF_FLOAT, gl::FLOAT],
            gl::R32F => &[gl::RED, gl::FLOAT],
            gl::R8UI => &[gl::RED_INTEGER, gl::UNSIGNED_BYTE],
            gl::R8I => &[gl::RED_INTEGER, gl::BYTE],
            gl::R16UI => &[gl::RED_INTEGER, gl::UNSIGNED_SHORT],
            gl::R16I => &[gl::RED_INTEGER, gl::SHORT],
            gl::R32UI => &[gl::RED_INTEGER, gl::UNSIGNED_INT],
            gl::R32I => &[gl::RED_INTEGER, gl::INT],
            gl::DEPTH_COMPONENT16 => &[gl::DEPTH_COMPONENT, gl::UNSIGNED_SHORT, gl::UNSIGNED_INT],
            gl::DEPTH_COMPONENT24 => &[gl::DEPTH_COMPONENT, gl::UNSIGNED_INT],
            gl::DEPTH_COMPONENT32F => &[gl::DEPTH_COMPONENT, gl::FLOAT],
            gl::DEPTH24_STENCIL8 => &[gl::DEPTH_STENCIL, gl::UNSIGNED_INT_24_8],
            gl::DEPTH32F_STENCIL8 => &[gl::DEPTH_STENCIL, gl::FLOAT_32_UNSIGNED_INT_24_8_REV],
            _ => return Err(gl::INVALID_VALUE),
        };
        if ok[0] != format || !ok[1..].contains(&ty) {
            return Err(gl::INVALID_OPERATION);
        }
        Ok(ifmt)
    }

    fn color_renderable(&self, fmt: u32) -> bool {
        let Some(i) = fmt_info(fmt) else { return false };
        if matches!(i.store, Store::Depth | Store::DepthStencil | Store::Stencil) {
            return false;
        }
        if i.lum || i.alpha_only {
            return false;
        }
        match fmt {
            gl::RGBA32F | gl::RGB32F => {
                if self.webgl2() {
                    fmt == gl::RGBA32F && self.ext("EXT_color_buffer_float")
                } else {
                    self.ext("WEBGL_color_buffer_float") || self.ext("OES_texture_float")
                }
            }
            gl::R32F | gl::RG32F | gl::R11F_G11F_B10F => self.ext("EXT_color_buffer_float"),
            gl::RGBA16F | gl::RGB16F | gl::R16F | gl::RG16F => {
                if self.webgl2() {
                    fmt != gl::RGB16F
                        && (self.ext("EXT_color_buffer_float")
                            || self.ext("EXT_color_buffer_half_float"))
                } else {
                    self.ext("EXT_color_buffer_half_float") || self.ext("OES_texture_half_float")
                }
            }
            gl::SRGB8 => false,
            gl::SRGB8_ALPHA8 => self.webgl2() || self.ext("EXT_sRGB"),
            _ => i.renderable,
        }
    }

    /// Imagem de textura completa para amostragem (ou incompleta).
    fn samp_view<'a>(&'a self, tex: &'a Texture, sampler: u32, dim: Dim) -> SampTex<'a> {
        let params = self
            .samplers
            .get(&sampler)
            .filter(|s| !s.deleted)
            .map(|s| s.params)
            .unwrap_or(tex.params);
        let mut st = SampTex {
            dim,
            faces: &tex.faces,
            base: tex.base_level as usize,
            max: tex.base_level as usize,
            params,
            complete: false,
            depth_lum: !self.webgl2(),
            store: Store::U8,
            srgb: false,
        };
        let want = match dim {
            Dim::D2 => gl::TEXTURE_2D,
            Dim::Cube => gl::TEXTURE_CUBE_MAP,
            Dim::D3 => gl::TEXTURE_3D,
            Dim::D2Array => gl::TEXTURE_2D_ARRAY,
        };
        if tex.target != want {
            return st;
        }
        let base = tex.base_level as usize;
        let Some(b) = tex.faces[0]
            .get(base)
            .filter(|i| i.defined() && i.w > 0 && i.h > 0)
        else {
            return st;
        };
        let info = fmt_info(b.fmt).unwrap();
        st.store = info.store;
        st.srgb = info.srgb;
        let mip = !matches!(params.min, gl::NEAREST | gl::LINEAR);
        let linear = params.mag == gl::LINEAR
            || matches!(
                params.min,
                gl::LINEAR
                    | gl::LINEAR_MIPMAP_NEAREST
                    | gl::LINEAR_MIPMAP_LINEAR
                    | gl::NEAREST_MIPMAP_LINEAR
            );
        // Filtragem de formatos não filtráveis.
        let filterable = match b.fmt {
            gl::RGBA32F
            | gl::RGB32F
            | gl::RG32F
            | gl::R32F
            | tex::LUMINANCE32F
            | tex::ALPHA32F
            | tex::LUMINANCE_ALPHA32F => self.ext("OES_texture_float_linear"),
            gl::RGBA16F
            | gl::RGB16F
            | tex::LUMINANCE16F
            | tex::ALPHA16F
            | tex::LUMINANCE_ALPHA16F
                if !self.webgl2() =>
            {
                self.ext("OES_texture_half_float_linear")
            }
            _ => info.filterable,
        };
        if matches!(info.store, Store::I32 | Store::U32)
            && (linear
                || params.mag != gl::NEAREST
                || !matches!(params.min, gl::NEAREST | gl::NEAREST_MIPMAP_NEAREST))
        {
            return st;
        }
        if matches!(info.store, Store::Depth | Store::DepthStencil) {
            if self.webgl2()
                && params.compare_mode == gl::NONE
                && (params.mag != gl::NEAREST
                    || !matches!(params.min, gl::NEAREST | gl::NEAREST_MIPMAP_NEAREST))
            {
                return st;
            }
        } else if !filterable
            && (params.mag != gl::NEAREST
                || !matches!(params.min, gl::NEAREST | gl::NEAREST_MIPMAP_NEAREST))
        {
            return st;
        }
        if !self.webgl2()
            && (!is_pow2(b.w) || !is_pow2(b.h))
            && (mip || params.wrap_s != gl::CLAMP_TO_EDGE || params.wrap_t != gl::CLAMP_TO_EDGE)
        {
            return st;
        }
        // Cubo: faces quadradas e iguais.
        if dim == Dim::Cube {
            for f in &tex.faces {
                let Some(i) = f.get(base) else { return st };
                if i.w != b.w || i.h != b.h || i.fmt != b.fmt || i.w != i.h {
                    return st;
                }
            }
        }
        if mip {
            let maxdim = match dim {
                Dim::D3 => b.w.max(b.h).max(b.d),
                _ => b.w.max(b.h),
            };
            let mut q = base + log2_floor(maxdim) as usize;
            q = q.min(tex.max_level as usize);
            if tex.immutable {
                q = q.min(tex.immutable_levels as usize - 1);
            }
            for l in base + 1..=q {
                let (ew, eh) = ((b.w >> (l - base)).max(1), (b.h >> (l - base)).max(1));
                let ed = if dim == Dim::D3 {
                    (b.d >> (l - base)).max(1)
                } else {
                    b.d
                };
                for f in &tex.faces {
                    let Some(i) = f.get(l) else { return st };
                    if !i.defined() || i.w != ew || i.h != eh || i.d != ed || i.fmt != b.fmt {
                        return st;
                    }
                }
            }
            st.max = q;
        }
        st.complete = true;
        st
    }

    // ------------------------------------------------------------ framebuffer

    /// Estado de completude do framebuffer `id`.
    fn fb_status(&self, id: u32) -> u32 {
        let Some(fb) = self.fb_ref(id) else {
            return gl::FRAMEBUFFER_COMPLETE;
        };
        if fb.att.is_empty() {
            return gl::FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
        }
        let mut size: Option<(u32, u32)> = None;
        let mut mismatch = false;
        let mut samples: Option<u32> = None;
        for (&point, att) in &fb.att {
            let Some(img) = self.level_image(att) else {
                return gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            };
            if !img.defined() || img.w == 0 || img.h == 0 {
                return gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            }
            if let Att::Tex { layer, .. } = att {
                if *layer >= img.d {
                    return gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
                }
            }
            let info = fmt_info(img.fmt).unwrap();
            let ok = match point {
                gl::DEPTH_ATTACHMENT => {
                    matches!(info.store, Store::Depth | Store::DepthStencil)
                        && (self.webgl2() || info.store == Store::Depth)
                }
                gl::STENCIL_ATTACHMENT => {
                    matches!(info.store, Store::Stencil | Store::DepthStencil)
                        && (self.webgl2() || info.store == Store::Stencil)
                }
                gl::DEPTH_STENCIL_ATTACHMENT => info.store == Store::DepthStencil,
                _ => self.color_renderable(img.fmt),
            };
            if !ok {
                return gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            }
            let s = match att {
                Att::Rb(r) => self.renderbuffers.get(r).map_or(0, |r| r.samples),
                _ => 0,
            };
            if samples.is_some_and(|x| x != s) {
                return gl::FRAMEBUFFER_INCOMPLETE_MULTISAMPLE;
            }
            samples = Some(s);
            match size {
                None => size = Some((img.w, img.h)),
                Some(sz) if sz != (img.w, img.h) => mismatch = true,
                _ => {}
            }
        }
        if mismatch && !self.webgl2() {
            return gl::FRAMEBUFFER_INCOMPLETE_DIMENSIONS;
        }
        let d = fb.att.contains_key(&gl::DEPTH_ATTACHMENT);
        let s = fb.att.contains_key(&gl::STENCIL_ATTACHMENT);
        let ds = fb.att.contains_key(&gl::DEPTH_STENCIL_ATTACHMENT);
        if !self.webgl2() && ((d as u8 + s as u8 + ds as u8) > 1) {
            return gl::FRAMEBUFFER_UNSUPPORTED;
        }
        if self.webgl2()
            && d
            && s
            && fb.att[&gl::DEPTH_ATTACHMENT] != fb.att[&gl::STENCIL_ATTACHMENT]
        {
            return gl::FRAMEBUFFER_UNSUPPORTED;
        }
        gl::FRAMEBUFFER_COMPLETE
    }

    /// Tamanho do framebuffer (o menor entre os anexos).
    fn fb_size(&self, id: u32) -> (u32, u32) {
        let Some(fb) = self.fb_ref(id) else {
            return (self.width, self.height);
        };
        let mut w = u32::MAX;
        let mut h = u32::MAX;
        for att in fb.att.values() {
            if let Some(i) = self.level_image(att) {
                w = w.min(i.w);
                h = h.min(i.h);
            }
        }
        if w == u32::MAX {
            (0, 0)
        } else {
            (w, h)
        }
    }

    /// Anexo de profundidade/estêncil de um framebuffer.
    fn ds_att(&self, fb: &Framebuffer) -> Option<Att> {
        fb.att
            .get(&gl::DEPTH_STENCIL_ATTACHMENT)
            .or_else(|| fb.att.get(&gl::DEPTH_ATTACHMENT))
            .or_else(|| fb.att.get(&gl::STENCIL_ATTACHMENT))
            .copied()
    }

    fn take_image(&mut self, att: &Att) -> Image {
        match att {
            Att::Tex {
                id, face, level, ..
            } => self
                .textures
                .get_mut(id)
                .and_then(|t| t.faces.get_mut(*face as usize))
                .and_then(|f| f.get_mut(*level as usize))
                .map(std::mem::take)
                .unwrap_or_default(),
            Att::Rb(id) => self
                .renderbuffers
                .get_mut(id)
                .map(|r| std::mem::take(&mut r.img))
                .unwrap_or_default(),
        }
    }

    fn put_image(&mut self, att: &Att, img: Image) {
        match att {
            Att::Tex {
                id, face, level, ..
            } => {
                if let Some(slot) = self
                    .textures
                    .get_mut(id)
                    .and_then(|t| t.faces.get_mut(*face as usize))
                    .and_then(|f| f.get_mut(*level as usize))
                {
                    *slot = img;
                }
            }
            Att::Rb(id) => {
                if let Some(r) = self.renderbuffers.get_mut(id) {
                    r.img = img;
                }
            }
        }
    }

    /// Retira as imagens de desenho (para escrever enquanto as texturas são lidas).
    fn take_draw_images(&mut self) -> DrawImages {
        if self.draw_fb == 0 {
            self.touch_default();
            let color = std::mem::take(&mut self.color);
            let ds = std::mem::take(&mut self.depth_stencil);
            let on = self.default_draw_buffer != gl::NONE;
            let (colors, hidden_default) = if on {
                (vec![Some((None, color, 0))], None)
            } else {
                (vec![None], Some(color))
            };
            return DrawImages {
                colors,
                hidden_default,
                ds: Some((None, ds, 0)),
            };
        }
        let fb = &self.framebuffers[&self.draw_fb];
        let dbs = fb.draw_buffers.clone();
        let atts: Vec<Option<Att>> = dbs
            .iter()
            .map(|&b| {
                if b == gl::NONE {
                    None
                } else {
                    fb.att.get(&b).copied()
                }
            })
            .collect();
        let ds = self.ds_att(fb);
        let mut colors = Vec::new();
        for a in atts {
            match a {
                Some(a) => {
                    let layer = if let Att::Tex { layer, .. } = a {
                        layer
                    } else {
                        0
                    };
                    let img = self.take_image(&a);
                    colors.push(Some((Some(a), img, layer)));
                }
                None => colors.push(None),
            }
        }
        let ds = ds.map(|a| {
            let layer = if let Att::Tex { layer, .. } = a {
                layer
            } else {
                0
            };
            (Some(a), self.take_image(&a), layer)
        });
        DrawImages {
            colors,
            hidden_default: None,
            ds,
        }
    }

    fn restore_draw_images(&mut self, d: DrawImages) {
        for (att, img, _) in d.colors.into_iter().flatten() {
            match att {
                None => self.color = img,
                Some(a) => self.put_image(&a, img),
            }
        }
        if let Some(c) = d.hidden_default {
            self.color = c;
        }
        if let Some((att, img, _)) = d.ds {
            match att {
                None => self.depth_stencil = img,
                Some(a) => self.put_image(&a, img),
            }
        }
    }

    /// Imagem de leitura (`readPixels`, cópias) do framebuffer de leitura.
    fn read_image(&self) -> Result<(&Image, u32), u32> {
        if self.read_fb == 0 {
            if self.default_read_buffer == gl::NONE {
                return Err(gl::INVALID_OPERATION);
            }
            return Ok((&self.color, 0));
        }
        if self.fb_status(self.read_fb) != gl::FRAMEBUFFER_COMPLETE {
            return Err(gl::INVALID_FRAMEBUFFER_OPERATION);
        }
        let fb = &self.framebuffers[&self.read_fb];
        if fb.read_buffer == gl::NONE {
            return Err(gl::INVALID_OPERATION);
        }
        let Some(att) = fb.att.get(&fb.read_buffer) else {
            return Err(gl::INVALID_OPERATION);
        };
        let layer = if let Att::Tex { layer, .. } = att {
            *layer
        } else {
            0
        };
        self.level_image(att)
            .map(|i| (i, layer))
            .ok_or(gl::INVALID_OPERATION)
    }

    // ------------------------------------------------------------ comandos

    /// Executa uma fila de comandos sem retorno: `[op, n, args...]*`.
    pub fn exec_queue(&mut self, q: &[f64]) {
        let mut i = 0;
        let mut args: Vec<Arg> = Vec::new();
        while i + 1 < q.len() {
            let op = to_u32(q[i]);
            let n = q[i + 1] as usize;
            let end = (i + 2 + n).min(q.len());
            args.clear();
            args.extend(q[i + 2..end].iter().map(|x| Arg::Num(*x)));
            if let Some(op) = Op::from_u32(op) {
                self.call(op, &args);
            }
            i = end;
        }
    }

    /// Executa um comando.
    pub fn call(&mut self, op: Op, args: &[Arg]) -> Ret {
        let a = A(args);
        let w2 = self.webgl2();
        match op {
            Op::activeTexture => {
                let u = a.u(0).wrapping_sub(gl::TEXTURE0);
                if u >= limits::MAX_COMBINED_TEXTURE_IMAGE_UNITS {
                    self.err(gl::INVALID_ENUM);
                } else {
                    self.active_unit = u;
                }
            }
            Op::blendColor => self.blend.color = [a.f(0), a.f(1), a.f(2), a.f(3)],
            Op::blendEquation | Op::blendEquationSeparate => {
                let (rgb, al) = if op == Op::blendEquation {
                    (a.u(0), a.u(0))
                } else {
                    (a.u(0), a.u(1))
                };
                let ok = |e: u32| {
                    matches!(
                        e,
                        gl::FUNC_ADD | gl::FUNC_SUBTRACT | gl::FUNC_REVERSE_SUBTRACT
                    ) || ((e == gl::MIN || e == gl::MAX) && (w2 || self.ext("EXT_blend_minmax")))
                };
                if !ok(rgb) || !ok(al) {
                    self.err(gl::INVALID_ENUM);
                } else {
                    self.blend.eq_rgb = rgb;
                    self.blend.eq_a = al;
                }
            }
            Op::blendFunc | Op::blendFuncSeparate => {
                let (sr, dr, sa, da) = if op == Op::blendFunc {
                    (a.u(0), a.u(1), a.u(0), a.u(1))
                } else {
                    (a.u(0), a.u(1), a.u(2), a.u(3))
                };
                let ok = |f: u32, dst: bool| {
                    matches!(
                        f,
                        gl::ZERO
                            | gl::ONE
                            | gl::SRC_COLOR
                            | gl::ONE_MINUS_SRC_COLOR
                            | gl::DST_COLOR
                            | gl::ONE_MINUS_DST_COLOR
                            | gl::SRC_ALPHA
                            | gl::ONE_MINUS_SRC_ALPHA
                            | gl::DST_ALPHA
                            | gl::ONE_MINUS_DST_ALPHA
                            | gl::CONSTANT_COLOR
                            | gl::ONE_MINUS_CONSTANT_COLOR
                            | gl::CONSTANT_ALPHA
                            | gl::ONE_MINUS_CONSTANT_ALPHA
                    ) || (f == gl::SRC_ALPHA_SATURATE && (!dst || w2))
                };
                if !ok(sr, false) || !ok(dr, true) || !ok(sa, false) || !ok(da, true) {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                // WebGL: cor constante e alfa constante não podem se misturar.
                let cc = |f: u32| matches!(f, gl::CONSTANT_COLOR | gl::ONE_MINUS_CONSTANT_COLOR);
                let ca = |f: u32| matches!(f, gl::CONSTANT_ALPHA | gl::ONE_MINUS_CONSTANT_ALPHA);
                if (cc(sr) && ca(dr)) || (ca(sr) && cc(dr)) {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                self.blend.src_rgb = sr;
                self.blend.dst_rgb = dr;
                self.blend.src_a = sa;
                self.blend.dst_a = da;
            }
            Op::clearColor => self.clear_color = [a.f(0), a.f(1), a.f(2), a.f(3)],
            Op::clearDepth => self.clear_depth = a.f(0).clamp(0.0, 1.0),
            Op::clearStencil => self.clear_stencil = a.i(0),
            Op::colorMask => self.color_mask = [a.b(0), a.b(1), a.b(2), a.b(3)],
            Op::cullFace => match a.u(0) {
                gl::FRONT | gl::BACK | gl::FRONT_AND_BACK => self.cull_face = a.u(0),
                _ => self.err(gl::INVALID_ENUM),
            },
            Op::depthFunc => match a.u(0) {
                gl::NEVER..=gl::ALWAYS => self.depth_func = a.u(0),
                _ => self.err(gl::INVALID_ENUM),
            },
            Op::depthMask => self.depth_mask = a.b(0),
            Op::depthRange => {
                let (n, f) = (a.f(0).clamp(0.0, 1.0), a.f(1).clamp(0.0, 1.0));
                if n > f {
                    self.err(gl::INVALID_OPERATION);
                } else {
                    self.depth_range = [n, f];
                }
            }
            Op::enable | Op::disable | Op::isEnabled => {
                let c = a.u(0);
                let ok = matches!(
                    c,
                    gl::BLEND
                        | gl::CULL_FACE
                        | gl::DEPTH_TEST
                        | gl::DITHER
                        | gl::POLYGON_OFFSET_FILL
                        | gl::SAMPLE_ALPHA_TO_COVERAGE
                        | gl::SAMPLE_COVERAGE
                        | gl::SCISSOR_TEST
                        | gl::STENCIL_TEST
                ) || (w2 && c == gl::RASTERIZER_DISCARD);
                if !ok {
                    self.err(gl::INVALID_ENUM);
                    return if op == Op::isEnabled {
                        Ret::Bool(false)
                    } else {
                        Ret::Void
                    };
                }
                match op {
                    Op::enable => {
                        self.caps.insert(c);
                    }
                    Op::disable => {
                        self.caps.remove(&c);
                    }
                    _ => return Ret::Bool(self.caps.contains(&c)),
                }
            }
            Op::frontFace => match a.u(0) {
                gl::CW | gl::CCW => self.front_face = a.u(0),
                _ => self.err(gl::INVALID_ENUM),
            },
            Op::hint => {
                let t = a.u(0);
                let m = a.u(1);
                let target_ok = t == gl::GENERATE_MIPMAP_HINT
                    || (t == gl::FRAGMENT_SHADER_DERIVATIVE_HINT
                        && (w2 || self.ext("OES_standard_derivatives")));
                if !target_ok || !matches!(m, gl::FASTEST | gl::NICEST | gl::DONT_CARE) {
                    self.err(gl::INVALID_ENUM);
                } else {
                    self.hints.insert(t, m);
                }
            }
            Op::lineWidth => {
                let w = a.f(0);
                if w.is_nan() || w <= 0.0 {
                    self.err(gl::INVALID_VALUE);
                } else {
                    self.line_width = w;
                }
            }
            Op::pixelStorei => self.pixel_store(a.u(0), a.i(1)),
            Op::polygonOffset => self.polygon_offset = (a.f(0), a.f(1)),
            Op::sampleCoverage => self.sample_coverage = (a.f(0).clamp(0.0, 1.0), a.b(1)),
            Op::scissor | Op::viewport => {
                let (x, y, w, h) = (a.i(0), a.i(1), a.i(2), a.i(3));
                if w < 0 || h < 0 {
                    self.err(gl::INVALID_VALUE);
                } else if op == Op::scissor {
                    self.scissor = [x, y, w, h];
                } else {
                    let m = MAX_RENDERBUFFER_SIZE as i32;
                    self.viewport = [x, y, w.min(m), h.min(m)];
                }
            }
            Op::stencilFunc | Op::stencilFuncSeparate => {
                let (face, base) = if op == Op::stencilFunc {
                    (gl::FRONT_AND_BACK, 0)
                } else {
                    (a.u(0), 1)
                };
                let func = a.u(base);
                if !(gl::NEVER..=gl::ALWAYS).contains(&func)
                    || !matches!(face, gl::FRONT | gl::BACK | gl::FRONT_AND_BACK)
                {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                for (k, f) in [gl::FRONT, gl::BACK].iter().enumerate() {
                    if face == *f || face == gl::FRONT_AND_BACK {
                        self.stencil[k].func = func;
                        self.stencil[k].reference = a.i(base + 1);
                        self.stencil[k].mask = a.u(base + 2);
                    }
                }
            }
            Op::stencilMask | Op::stencilMaskSeparate => {
                let (face, m) = if op == Op::stencilMask {
                    (gl::FRONT_AND_BACK, a.u(0))
                } else {
                    (a.u(0), a.u(1))
                };
                if !matches!(face, gl::FRONT | gl::BACK | gl::FRONT_AND_BACK) {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                for (k, f) in [gl::FRONT, gl::BACK].iter().enumerate() {
                    if face == *f || face == gl::FRONT_AND_BACK {
                        self.stencil[k].writemask = m;
                    }
                }
            }
            Op::stencilOp | Op::stencilOpSeparate => {
                let (face, base) = if op == Op::stencilOp {
                    (gl::FRONT_AND_BACK, 0)
                } else {
                    (a.u(0), 1)
                };
                let ok = |x: u32| {
                    matches!(
                        x,
                        gl::KEEP
                            | gl::ZERO
                            | gl::REPLACE
                            | gl::INCR
                            | gl::DECR
                            | gl::INVERT
                            | gl::INCR_WRAP
                            | gl::DECR_WRAP
                    )
                };
                let (f, zf, zp) = (a.u(base), a.u(base + 1), a.u(base + 2));
                if !ok(f)
                    || !ok(zf)
                    || !ok(zp)
                    || !matches!(face, gl::FRONT | gl::BACK | gl::FRONT_AND_BACK)
                {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                for (k, fc) in [gl::FRONT, gl::BACK].iter().enumerate() {
                    if face == *fc || face == gl::FRONT_AND_BACK {
                        self.stencil[k].fail = f;
                        self.stencil[k].zfail = zf;
                        self.stencil[k].zpass = zp;
                    }
                }
            }
            Op::getError => {
                return Ret::Num(if self.errors.is_empty() {
                    0
                } else {
                    self.errors.remove(0)
                } as f64);
            }
            Op::getParameter => return self.get_parameter(a.u(0)),
            Op::getIndexedParameter => return self.get_indexed(a.u(0), a.u(1)),
            Op::flush | Op::finish => {}
            // ---------------------------------------------------- buffers
            Op::createBuffer => {
                let id = self.id();
                self.buffers.insert(
                    id,
                    Buffer {
                        data: Vec::new(),
                        usage: gl::STATIC_DRAW,
                        kind: BufKind::Undefined,
                        deleted: false,
                    },
                );
                return Ret::Obj(id);
            }
            Op::deleteBuffer => {
                let id = a.u(0);
                if let Some(b) = self.buffers.get_mut(&id) {
                    if !b.deleted {
                        b.deleted = true;
                        self.unbind_buffer_everywhere(id);
                        self.collect_garbage();
                    }
                }
            }
            Op::isBuffer => {
                let id = a.u(0);
                return Ret::Bool(
                    self.buffers
                        .get(&id)
                        .is_some_and(|b| !b.deleted && b.kind != BufKind::Undefined),
                );
            }
            Op::bindBuffer => {
                let (t, id) = (a.u(0), a.u(1));
                if self.buffer_binding(t).is_none() {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if id != 0 {
                    let Some(b) = self.buffers.get_mut(&id) else {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    };
                    if b.deleted {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    }
                    let want = if t == gl::ELEMENT_ARRAY_BUFFER {
                        BufKind::Element
                    } else {
                        BufKind::Other
                    };
                    let copy = matches!(t, gl::COPY_READ_BUFFER | gl::COPY_WRITE_BUFFER);
                    if b.kind == BufKind::Undefined {
                        if !copy {
                            b.kind = want;
                        }
                    } else if b.kind != want && !copy {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    }
                    if t == gl::TRANSFORM_FEEDBACK_BUFFER && self.ubo.iter().any(|u| u.0 == id) {
                        // Permitido até o desenho (checado lá).
                    }
                }
                *self.buffer_binding(t).unwrap() = id;
            }
            Op::bufferData => {
                let (t, usage) = (a.u(0), a.u(2));
                let Some(id) = self.bound_buffer(t) else {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                };
                let usage_ok =
                    matches!(usage, gl::STREAM_DRAW | gl::STATIC_DRAW | gl::DYNAMIC_DRAW)
                        || (w2
                            && matches!(
                                usage,
                                gl::STREAM_READ
                                    | gl::STREAM_COPY
                                    | gl::STATIC_READ
                                    | gl::STATIC_COPY
                                    | gl::DYNAMIC_READ
                                    | gl::DYNAMIC_COPY
                            ));
                if !usage_ok {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if id == 0 {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let data = match a.0.get(1) {
                    Some(Arg::Num(n)) => {
                        let n = to_i64(*n);
                        if n < 0 {
                            self.err(gl::INVALID_VALUE);
                            return Ret::Void;
                        }
                        if n > (1 << 31) {
                            self.err(gl::OUT_OF_MEMORY);
                            return Ret::Void;
                        }
                        vec![0u8; n as usize]
                    }
                    Some(Arg::Bytes(b)) => b.clone(),
                    _ => {
                        self.err(gl::INVALID_VALUE);
                        return Ret::Void;
                    }
                };
                if self.tf_active() && self.tf_ref().buffers.iter().any(|b| b.0 == id) {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let b = self.buffers.get_mut(&id).unwrap();
                b.data = data;
                b.usage = usage;
            }
            Op::bufferSubData => {
                let (t, off) = (a.u(0), a.l(1));
                let Some(id) = self.bound_buffer(t) else {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                };
                if id == 0 {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let Some(src) = a.bytes(2) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                };
                if off < 0 {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                let b = self.buffers.get_mut(&id).unwrap();
                let off = off as usize;
                if off + src.len() > b.data.len() {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                b.data[off..off + src.len()].copy_from_slice(src);
            }
            Op::getBufferParameter => {
                let (t, p) = (a.u(0), a.u(1));
                let Some(id) = self.bound_buffer(t) else {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Null;
                };
                let Some(b) = self.buffers.get(&id).filter(|_| id != 0) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                };
                return match p {
                    gl::BUFFER_SIZE => Ret::Num(b.data.len() as f64),
                    gl::BUFFER_USAGE => Ret::Num(b.usage as f64),
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::copyBufferSubData => {
                let (rt, wt, ro, wo, n) = (a.u(0), a.u(1), a.l(2), a.l(3), a.l(4));
                let (Some(r), Some(w)) = (self.bound_buffer(rt), self.bound_buffer(wt)) else {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                };
                if r == 0 || w == 0 {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                if ro < 0 || wo < 0 || n < 0 {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                let (rk, wk) = (self.buffers[&r].kind, self.buffers[&w].kind);
                if (rk == BufKind::Element) != (wk == BufKind::Element)
                    && rk != BufKind::Undefined
                    && wk != BufKind::Undefined
                {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let (ro, wo, n) = (ro as usize, wo as usize, n as usize);
                if ro + n > self.buffers[&r].data.len() || wo + n > self.buffers[&w].data.len() {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                if r == w && ro.max(wo) < ro.min(wo) + n {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                let tmp = self.buffers[&r].data[ro..ro + n].to_vec();
                self.buffers.get_mut(&w).unwrap().data[wo..wo + n].copy_from_slice(&tmp);
            }
            Op::getBufferSubData => {
                // (target, srcByteOffset, length)
                let (t, off, n) = (a.u(0), a.l(1), a.l(2));
                let Some(id) = self.bound_buffer(t) else {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Null;
                };
                if id == 0 || (self.tf_active() && t == gl::TRANSFORM_FEEDBACK_BUFFER) {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                }
                if off < 0 || n < 0 {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                }
                let d = &self.buffers[&id].data;
                let (off, n) = (off as usize, n as usize);
                if off + n > d.len() {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                }
                return Ret::Bytes(d[off..off + n].to_vec());
            }
            Op::bindBufferBase | Op::bindBufferRange => {
                let (t, idx, id) = (a.u(0), a.u(1), a.u(2));
                let (off, size) = if op == Op::bindBufferRange {
                    (a.l(3), a.l(4))
                } else {
                    (0, -1)
                };
                let max = match t {
                    gl::UNIFORM_BUFFER => MAX_UBO_BINDINGS,
                    gl::TRANSFORM_FEEDBACK_BUFFER => MAX_TF_BUFFERS,
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        return Ret::Void;
                    }
                };
                if idx >= max {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                if id != 0 {
                    let Some(b) = self.buffers.get_mut(&id).filter(|b| !b.deleted) else {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    };
                    if b.kind == BufKind::Element {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    }
                    b.kind = BufKind::Other;
                }
                if op == Op::bindBufferRange && id != 0 {
                    if off < 0 || size <= 0 {
                        self.err(gl::INVALID_VALUE);
                        return Ret::Void;
                    }
                    if t == gl::UNIFORM_BUFFER && off as u32 % UBO_ALIGN != 0 {
                        self.err(gl::INVALID_VALUE);
                        return Ret::Void;
                    }
                    if t == gl::TRANSFORM_FEEDBACK_BUFFER && (off % 4 != 0 || size % 4 != 0) {
                        self.err(gl::INVALID_VALUE);
                        return Ret::Void;
                    }
                }
                let rec = (
                    id,
                    off.max(0) as u64,
                    if size < 0 { u64::MAX } else { size as u64 },
                );
                if t == gl::UNIFORM_BUFFER {
                    self.ubo[idx as usize] = rec;
                    self.uniform_buffer = id;
                } else {
                    if self.tf_ref().active {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    }
                    self.tf_mut().buffers[idx as usize] = rec;
                    self.tf_buffer = id;
                }
            }
            // ---------------------------------------------------- shaders
            Op::createShader => {
                let t = a.u(0);
                if t != gl::VERTEX_SHADER && t != gl::FRAGMENT_SHADER {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Null;
                }
                let id = self.id();
                self.shaders.insert(
                    id,
                    Shader {
                        ty: t,
                        source: String::new(),
                        compiled: None,
                        log: String::new(),
                        deleted: false,
                    },
                );
                return Ret::Obj(id);
            }
            Op::deleteShader => {
                if let Some(s) = self.shaders.get_mut(&a.u(0)) {
                    s.deleted = true;
                    self.collect_garbage();
                }
            }
            Op::isShader => {
                return Ret::Bool(self.shaders.get(&a.u(0)).is_some_and(|s| !s.deleted))
            }
            Op::shaderSource => {
                let src = a.s(1).to_string();
                match self.shaders.get_mut(&a.u(0)).filter(|s| !s.deleted) {
                    Some(s) => s.source = src,
                    None => self.err(gl::INVALID_VALUE),
                }
            }
            Op::compileShader => {
                let id = a.u(0);
                let exts: Vec<String> = self.exts.iter().cloned().collect();
                let Some(s) = self.shaders.get_mut(&id).filter(|s| !s.deleted) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                };
                let opts = Options {
                    stage: if s.ty == gl::VERTEX_SHADER {
                        Stage::Vertex
                    } else {
                        Stage::Fragment
                    },
                    extensions: exts,
                    webgl2: w2,
                };
                match glsl::compile(&s.source, &opts) {
                    Ok(c) => {
                        s.log = c.warnings.clone();
                        s.compiled = Some(Rc::new(c));
                    }
                    Err(log) => {
                        s.log = log;
                        s.compiled = None;
                    }
                }
            }
            Op::getShaderParameter => {
                let Some(s) = self.shaders.get(&a.u(0)) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                return match a.u(1) {
                    gl::SHADER_TYPE => Ret::Num(s.ty as f64),
                    gl::DELETE_STATUS => Ret::Bool(s.deleted),
                    gl::COMPILE_STATUS => Ret::Bool(s.compiled.is_some()),
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::getShaderInfoLog => {
                return match self.shaders.get(&a.u(0)) {
                    Some(s) => Ret::Str(s.log.clone()),
                    None => {
                        self.err(gl::INVALID_VALUE);
                        Ret::Null
                    }
                };
            }
            Op::getShaderSource => {
                return match self.shaders.get(&a.u(0)) {
                    Some(s) => Ret::Str(s.source.clone()),
                    None => {
                        self.err(gl::INVALID_VALUE);
                        Ret::Null
                    }
                };
            }
            Op::getShaderPrecisionFormat => {
                let (st, pt) = (a.u(0), a.u(1));
                if st != gl::VERTEX_SHADER && st != gl::FRAGMENT_SHADER {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Null;
                }
                // Tudo roda em f32/i32 no rasterizador.
                return match pt {
                    gl::LOW_FLOAT | gl::MEDIUM_FLOAT | gl::HIGH_FLOAT => {
                        Ret::Precision(127, 127, 23)
                    }
                    gl::LOW_INT | gl::MEDIUM_INT | gl::HIGH_INT => Ret::Precision(31, 30, 0),
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::createProgram => {
                let id = self.id();
                self.programs.insert(
                    id,
                    Program {
                        shaders: Vec::new(),
                        linked: None,
                        link_status: false,
                        log: String::new(),
                        storage: Vec::new(),
                        bindings: HashMap::new(),
                        block_bindings: Vec::new(),
                        tf_varyings: Vec::new(),
                        tf_mode: gl::INTERLEAVED_ATTRIBS,
                        tf_linked: Vec::new(),
                        tf_linked_mode: gl::INTERLEAVED_ATTRIBS,
                        validate: false,
                        deleted: false,
                    },
                );
                return Ret::Obj(id);
            }
            Op::deleteProgram => {
                if let Some(p) = self.programs.get_mut(&a.u(0)) {
                    p.deleted = true;
                    self.collect_garbage();
                }
            }
            Op::isProgram => {
                return Ret::Bool(self.programs.get(&a.u(0)).is_some_and(|p| !p.deleted))
            }
            Op::attachShader | Op::detachShader => {
                let (p, s) = (a.u(0), a.u(1));
                let Some(sty) = self.shaders.get(&s).map(|x| x.ty) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                };
                let tys: Vec<u32> = match self.programs.get(&p) {
                    Some(pr) => pr
                        .shaders
                        .iter()
                        .filter_map(|x| self.shaders.get(x).map(|s| s.ty))
                        .collect(),
                    None => {
                        self.err(gl::INVALID_VALUE);
                        return Ret::Void;
                    }
                };
                let pr = self.programs.get_mut(&p).unwrap();
                if op == Op::attachShader {
                    if pr.shaders.contains(&s) || tys.contains(&sty) {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    }
                    pr.shaders.push(s);
                } else {
                    let Some(pos) = pr.shaders.iter().position(|x| *x == s) else {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    };
                    pr.shaders.remove(pos);
                    self.collect_garbage();
                }
            }
            Op::getAttachedShaders => {
                return match self.programs.get(&a.u(0)) {
                    Some(p) => Ret::Objs(p.shaders.clone()),
                    None => {
                        self.err(gl::INVALID_VALUE);
                        Ret::Null
                    }
                };
            }
            Op::bindAttribLocation => {
                let (p, idx, name) = (a.u(0), a.u(1), a.s(2).to_string());
                if idx >= limits::MAX_VERTEX_ATTRIBS {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                if name.starts_with("gl_")
                    || name.starts_with("webgl_")
                    || name.starts_with("_webgl_")
                {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                match self.programs.get_mut(&p) {
                    Some(pr) => {
                        pr.bindings.insert(name, idx);
                    }
                    None => self.err(gl::INVALID_VALUE),
                }
            }
            Op::linkProgram => self.link(a.u(0)),
            Op::useProgram => {
                let id = a.u(0);
                if id != 0 {
                    match self.programs.get(&id) {
                        Some(p) if !p.deleted => {
                            if !p.link_status {
                                self.err(gl::INVALID_OPERATION);
                                return Ret::Void;
                            }
                        }
                        _ => {
                            self.err(gl::INVALID_OPERATION);
                            return Ret::Void;
                        }
                    }
                }
                if self.tf_active() {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                self.program = id;
                self.collect_garbage();
            }
            Op::validateProgram => {
                let id = a.u(0);
                let ok = self.programs.get(&id).is_some_and(|p| p.link_status);
                match self.programs.get_mut(&id) {
                    Some(p) => p.validate = ok,
                    None => self.err(gl::INVALID_VALUE),
                }
            }
            Op::getProgramParameter => {
                let Some(p) = self.programs.get(&a.u(0)) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                let l = p.linked.as_deref();
                return match a.u(1) {
                    gl::DELETE_STATUS => Ret::Bool(p.deleted),
                    gl::LINK_STATUS => Ret::Bool(p.link_status),
                    gl::VALIDATE_STATUS => Ret::Bool(p.validate),
                    gl::ATTACHED_SHADERS => Ret::Num(p.shaders.len() as f64),
                    gl::ACTIVE_ATTRIBUTES => Ret::Num(l.map_or(0, |l| l.attribs.len()) as f64),
                    gl::ACTIVE_UNIFORMS => Ret::Num(l.map_or(0, |l| l.uniforms.len()) as f64),
                    gl::TRANSFORM_FEEDBACK_BUFFER_MODE if w2 => Ret::Num(p.tf_linked_mode as f64),
                    gl::TRANSFORM_FEEDBACK_VARYINGS if w2 => Ret::Num(p.tf_linked.len() as f64),
                    gl::ACTIVE_UNIFORM_BLOCKS if w2 => {
                        Ret::Num(l.map_or(0, |l| l.blocks.len()) as f64)
                    }
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::getProgramInfoLog => {
                return match self.programs.get(&a.u(0)) {
                    Some(p) => Ret::Str(p.log.clone()),
                    None => {
                        self.err(gl::INVALID_VALUE);
                        Ret::Null
                    }
                };
            }
            Op::getActiveAttrib | Op::getActiveUniform => {
                let (p, i) = (a.u(0), a.u(1));
                let Some(pr) = self.programs.get(&p) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                let Some(l) = pr.linked.as_deref() else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                if op == Op::getActiveAttrib {
                    return match l.attribs.get(i as usize) {
                        Some(at) => Ret::Info(at.name.to_string(), 1, at.ty.gl_enum()),
                        None => {
                            self.err(gl::INVALID_VALUE);
                            Ret::Null
                        }
                    };
                }
                return match l.uniforms.get(i as usize) {
                    Some(u) => Ret::Info(u.name.clone(), u.size as i32, u.gl_type),
                    None => {
                        self.err(gl::INVALID_VALUE);
                        Ret::Null
                    }
                };
            }
            Op::getAttribLocation | Op::getFragDataLocation => {
                let (p, name) = (a.u(0), a.s(1));
                let Some(pr) = self.programs.get(&p) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Num(-1.0);
                };
                let Some(l) = pr.linked.as_deref() else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Num(-1.0);
                };
                if name.starts_with("gl_") || name.starts_with("webgl_") {
                    return Ret::Num(-1.0);
                }
                if op == Op::getFragDataLocation {
                    let found =
                        l.fs.outputs
                            .iter()
                            .find(|o| &*o.name == name)
                            .map(|o| o.location.unwrap_or(0) as f64);
                    return Ret::Num(found.unwrap_or(-1.0));
                }
                return Ret::Num(
                    l.attribs
                        .iter()
                        .find(|x| &*x.name == name)
                        .map_or(-1.0, |x| x.location as f64),
                );
            }
            Op::getUniformLocation => {
                let (p, name) = (a.u(0), a.s(1));
                let Some(pr) = self.programs.get(&p) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                let Some(l) = pr.linked.as_deref() else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                };
                if name.starts_with("gl_")
                    || name.starts_with("webgl_")
                    || name.starts_with("_webgl_")
                {
                    return Ret::Null;
                }
                return match l.locations.iter().position(|x| x.name == name) {
                    Some(i) => Ret::Num(i as f64),
                    None => Ret::Null,
                };
            }
            Op::getUniform => return self.get_uniform(a.u(0), a.u(1)),
            Op::uniform => self.uniform(&a),
            Op::getUniformIndices => {
                let p = a.u(0);
                let Some(l) = self.programs.get(&p).and_then(|p| p.linked.clone()) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                };
                let v = (1..a.len())
                    .map(|i| {
                        let n = a.s(i);
                        l.uniforms
                            .iter()
                            .position(|u| u.name == n || u.name.strip_suffix("[0]") == Some(n))
                            .map_or(gl::INVALID_INDEX, |x| x as u32)
                    })
                    .collect();
                return Ret::U32(v);
            }
            Op::getActiveUniforms => {
                let (p, pname) = (a.u(0), a.u(1));
                let Some(l) = self.programs.get(&p).and_then(|p| p.linked.clone()) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                };
                let mut out = Vec::new();
                for i in 2..a.len() {
                    let Some(u) = l.uniforms.get(a.u(i) as usize) else {
                        self.err(gl::INVALID_VALUE);
                        return Ret::Null;
                    };
                    let v = match pname {
                        gl::UNIFORM_TYPE => u.gl_type as f64,
                        gl::UNIFORM_SIZE => u.size as f64,
                        gl::UNIFORM_BLOCK_INDEX => u.block.map_or(-1.0, |b| b as f64),
                        gl::UNIFORM_OFFSET => u.block.map_or(-1.0, |_| u.offset as f64),
                        gl::UNIFORM_ARRAY_STRIDE => u.block.map_or(-1.0, |_| u.stride as f64),
                        gl::UNIFORM_MATRIX_STRIDE => {
                            if u.block.is_some() && u.elem.is_matrix() {
                                16.0
                            } else if u.block.is_some() {
                                0.0
                            } else {
                                -1.0
                            }
                        }
                        gl::UNIFORM_IS_ROW_MAJOR => 0.0,
                        _ => {
                            self.err(gl::INVALID_ENUM);
                            return Ret::Null;
                        }
                    };
                    out.push(v);
                }
                if pname == gl::UNIFORM_IS_ROW_MAJOR {
                    return Ret::Bools(out.iter().map(|_| false).collect());
                }
                return Ret::Nums(out);
            }
            Op::getUniformBlockIndex => {
                let (p, name) = (a.u(0), a.s(1));
                let Some(l) = self.programs.get(&p).and_then(|p| p.linked.clone()) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Num(gl::INVALID_INDEX as f64);
                };
                return Ret::Num(
                    l.blocks
                        .iter()
                        .position(|b| &*b.name == name)
                        .map_or(gl::INVALID_INDEX as f64, |x| x as f64),
                );
            }
            Op::getActiveUniformBlockParameter => {
                let (p, bi, pname) = (a.u(0), a.u(1) as usize, a.u(2));
                let Some(pr) = self.programs.get(&p) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                let Some(l) = pr.linked.clone() else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                };
                let Some(b) = l.blocks.get(bi) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                return match pname {
                    gl::UNIFORM_BLOCK_BINDING => {
                        Ret::Num(pr.block_bindings.get(bi).copied().unwrap_or(0) as f64)
                    }
                    gl::UNIFORM_BLOCK_DATA_SIZE => Ret::Num(b.size as f64),
                    gl::UNIFORM_BLOCK_ACTIVE_UNIFORMS => Ret::Num(b.members.len() as f64),
                    gl::UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES => {
                        Ret::U32(b.members.iter().map(|x| *x as u32).collect())
                    }
                    gl::UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER => Ret::Bool(b.vs),
                    gl::UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER => Ret::Bool(b.fs),
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::getActiveUniformBlockName => {
                let (p, bi) = (a.u(0), a.u(1) as usize);
                let Some(l) = self.programs.get(&p).and_then(|p| p.linked.clone()) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                };
                return match l.blocks.get(bi) {
                    Some(b) => Ret::Str(b.name.to_string()),
                    None => {
                        self.err(gl::INVALID_VALUE);
                        Ret::Null
                    }
                };
            }
            Op::uniformBlockBinding => {
                let (p, bi, bind) = (a.u(0), a.u(1) as usize, a.u(2));
                let Some(pr) = self.programs.get_mut(&p) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                };
                if bi >= pr.block_bindings.len() || bind >= MAX_UBO_BINDINGS {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                pr.block_bindings[bi] = bind;
            }
            Op::transformFeedbackVaryings => {
                let p = a.u(0);
                let mode = a.u(1);
                if mode != gl::INTERLEAVED_ATTRIBS && mode != gl::SEPARATE_ATTRIBS {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                let names: Vec<String> = (2..a.len()).map(|i| a.s(i).to_string()).collect();
                if mode == gl::SEPARATE_ATTRIBS && names.len() > MAX_TF_BUFFERS as usize {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                match self.programs.get_mut(&p) {
                    Some(pr) => {
                        pr.tf_varyings = names;
                        pr.tf_mode = mode;
                    }
                    None => self.err(gl::INVALID_VALUE),
                }
            }
            Op::getTransformFeedbackVarying => {
                let (p, i) = (a.u(0), a.u(1) as usize);
                let Some(pr) = self.programs.get(&p) else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                return match pr.tf_linked.get(i) {
                    Some(v) => Ret::Info(v.0.clone(), v.2 as i32, v.1),
                    None => {
                        self.err(gl::INVALID_VALUE);
                        Ret::Null
                    }
                };
            }
            // ---------------------------------------------------- atributos
            Op::vertexAttrib => {
                // (índice, tipo 0/1/2, valores...)
                let idx = a.u(0);
                if idx >= limits::MAX_VERTEX_ATTRIBS {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                let kind = a.u(1) as u8;
                let n = a.len() - 2;
                let mut v = if kind == 0 {
                    [0, 0, 0, 1f32.to_bits()]
                } else {
                    [0, 0, 0, 1]
                };
                for k in 0..n.min(4) {
                    v[k] = match kind {
                        0 => a.f(2 + k).to_bits(),
                        1 => a.i(2 + k) as u32,
                        _ => a.u(2 + k),
                    };
                }
                self.generic[idx as usize] = Generic { v, kind };
            }
            Op::vertexAttribPointer | Op::vertexAttribIPointer => {
                let integer = op == Op::vertexAttribIPointer;
                let (idx, size, ty) = (a.u(0), a.i(1), a.u(2));
                let (normalized, stride, offset) = if integer {
                    (false, a.i(3), a.l(4))
                } else {
                    (a.b(3), a.i(4), a.l(5))
                };
                if idx >= limits::MAX_VERTEX_ATTRIBS {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                let ty_ok = matches!(
                    ty,
                    gl::BYTE | gl::UNSIGNED_BYTE | gl::SHORT | gl::UNSIGNED_SHORT
                ) || (!integer && ty == gl::FLOAT)
                    || (w2 && matches!(ty, gl::INT | gl::UNSIGNED_INT))
                    || (w2
                        && !integer
                        && matches!(
                            ty,
                            gl::HALF_FLOAT
                                | gl::INT_2_10_10_10_REV
                                | gl::UNSIGNED_INT_2_10_10_10_REV
                        ));
                if !ty_ok {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if !(1..=4).contains(&size) || !(0..=255).contains(&stride) || offset < 0 {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                let packed = matches!(ty, gl::INT_2_10_10_10_REV | gl::UNSIGNED_INT_2_10_10_10_REV);
                if packed && size != 4 {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let ts = type_size(ty) as i64;
                if offset % ts != 0 || stride as i64 % ts != 0 {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let buf = self.array_buffer;
                if buf == 0 && offset != 0 {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let at = &mut self.vao_mut().attribs[idx as usize];
                at.size = size as u8;
                at.ty = ty;
                at.normalized = normalized;
                at.integer = integer;
                at.stride = stride as u32;
                at.offset = offset as u32;
                at.buffer = buf;
            }
            Op::enableVertexAttribArray | Op::disableVertexAttribArray => {
                let idx = a.u(0);
                if idx >= limits::MAX_VERTEX_ATTRIBS {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                self.vao_mut().attribs[idx as usize].enabled = op == Op::enableVertexAttribArray;
            }
            Op::vertexAttribDivisor => {
                let idx = a.u(0);
                if idx >= limits::MAX_VERTEX_ATTRIBS {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                self.vao_mut().attribs[idx as usize].divisor = a.u(1);
            }
            Op::getVertexAttrib => {
                let (idx, p) = (a.u(0), a.u(1));
                if idx >= limits::MAX_VERTEX_ATTRIBS {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                }
                let at = self.vao_ref().attribs[idx as usize];
                return match p {
                    gl::VERTEX_ATTRIB_ARRAY_BUFFER_BINDING => {
                        if at.buffer == 0 {
                            Ret::Null
                        } else {
                            Ret::Obj(at.buffer)
                        }
                    }
                    gl::VERTEX_ATTRIB_ARRAY_ENABLED => Ret::Bool(at.enabled),
                    gl::VERTEX_ATTRIB_ARRAY_SIZE => Ret::Num(at.size as f64),
                    gl::VERTEX_ATTRIB_ARRAY_STRIDE => Ret::Num(at.stride as f64),
                    gl::VERTEX_ATTRIB_ARRAY_TYPE => Ret::Num(at.ty as f64),
                    gl::VERTEX_ATTRIB_ARRAY_NORMALIZED => Ret::Bool(at.normalized),
                    gl::VERTEX_ATTRIB_ARRAY_INTEGER if w2 => Ret::Bool(at.integer),
                    gl::VERTEX_ATTRIB_ARRAY_DIVISOR if w2 || self.ext("ANGLE_instanced_arrays") => {
                        Ret::Num(at.divisor as f64)
                    }
                    gl::CURRENT_VERTEX_ATTRIB => {
                        let g = self.generic[idx as usize];
                        match g.kind {
                            1 => Ret::I32(g.v.iter().map(|x| *x as i32).collect()),
                            2 => Ret::U32(g.v.to_vec()),
                            _ => Ret::F32(g.v.iter().map(|x| f32::from_bits(*x)).collect()),
                        }
                    }
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::getVertexAttribOffset => {
                let (idx, p) = (a.u(0), a.u(1));
                if idx >= limits::MAX_VERTEX_ATTRIBS {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Num(0.0);
                }
                if p != gl::VERTEX_ATTRIB_ARRAY_POINTER {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Num(0.0);
                }
                return Ret::Num(self.vao_ref().attribs[idx as usize].offset as f64);
            }
            Op::drawArrays | Op::drawArraysInstanced => {
                let inst = if op == Op::drawArraysInstanced {
                    a.i(3)
                } else {
                    1
                };
                self.draw(
                    a.u(0),
                    Some((a.i(1), a.i(2))),
                    None,
                    inst,
                    op == Op::drawArraysInstanced,
                );
            }
            Op::drawElements | Op::drawElementsInstanced => {
                let inst = if op == Op::drawElementsInstanced {
                    a.i(4)
                } else {
                    1
                };
                self.draw(
                    a.u(0),
                    None,
                    Some((a.i(1), a.u(2), a.l(3))),
                    inst,
                    op == Op::drawElementsInstanced,
                );
            }
            Op::drawRangeElements => {
                // (mode, start, end, count, type, offset)
                if a.u(2) < a.u(1) {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                self.draw(a.u(0), None, Some((a.i(3), a.u(4), a.l(5))), 1, false);
            }
            Op::clear => self.clear(a.u(0)),
            Op::clearBufferfv | Op::clearBufferiv | Op::clearBufferuiv | Op::clearBufferfi => {
                self.clear_buffer(op, &a)
            }
            Op::readPixels => return self.read_pixels(&a),
            Op::drawBuffers => {
                let bufs: Vec<u32> = (0..a.len()).map(|i| a.u(i)).collect();
                if !(w2 || self.ext("WEBGL_draw_buffers")) {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                if self.draw_fb == 0 {
                    if bufs.len() != 1 || !matches!(bufs[0], gl::BACK | gl::NONE) {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    }
                    self.default_draw_buffer = bufs[0];
                } else {
                    if bufs.len() > MAX_COLOR_ATTACHMENTS as usize {
                        self.err(gl::INVALID_VALUE);
                        return Ret::Void;
                    }
                    for (i, b) in bufs.iter().enumerate() {
                        if *b != gl::NONE && *b != gl::COLOR_ATTACHMENT0 + i as u32 {
                            self.err(
                                if (gl::COLOR_ATTACHMENT0..gl::COLOR_ATTACHMENT0 + 16).contains(b)
                                    || *b == gl::BACK
                                {
                                    gl::INVALID_OPERATION
                                } else {
                                    gl::INVALID_ENUM
                                },
                            );
                            return Ret::Void;
                        }
                    }
                    let fb = self.framebuffers.get_mut(&self.draw_fb).unwrap();
                    fb.draw_buffers = bufs;
                }
            }
            Op::readBuffer => {
                let b = a.u(0);
                if self.read_fb == 0 {
                    if !matches!(b, gl::BACK | gl::NONE) {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    }
                    self.default_read_buffer = b;
                } else {
                    let ok = b == gl::NONE
                        || (gl::COLOR_ATTACHMENT0..gl::COLOR_ATTACHMENT0 + MAX_COLOR_ATTACHMENTS)
                            .contains(&b);
                    if !ok {
                        self.err(if b == gl::BACK {
                            gl::INVALID_OPERATION
                        } else {
                            gl::INVALID_ENUM
                        });
                        return Ret::Void;
                    }
                    self.framebuffers
                        .get_mut(&self.read_fb)
                        .unwrap()
                        .read_buffer = b;
                }
            }
            Op::createVertexArray => {
                let id = self.id();
                self.vaos.insert(id, Vao::new());
                return Ret::Obj(id);
            }
            Op::deleteVertexArray => {
                let id = a.u(0);
                if let Some(v) = self.vaos.get_mut(&id) {
                    v.deleted = true;
                    if self.vao == id {
                        self.vao = 0;
                    }
                    self.vaos.remove(&id);
                    self.collect_garbage();
                }
            }
            Op::isVertexArray => {
                return Ret::Bool(
                    self.vaos
                        .get(&a.u(0))
                        .is_some_and(|v| !v.deleted && v.bound_once),
                )
            }
            Op::bindVertexArray => {
                let id = a.u(0);
                if id != 0 {
                    match self.vaos.get_mut(&id) {
                        Some(v) if !v.deleted => v.bound_once = true,
                        _ => {
                            self.err(gl::INVALID_OPERATION);
                            return Ret::Void;
                        }
                    }
                }
                self.vao = id;
            }
            // ---------------------------------------------------- texturas
            Op::createTexture => {
                let id = self.id();
                self.textures.insert(
                    id,
                    Texture {
                        target: 0,
                        faces: Vec::new(),
                        params: SamplerParams::default(),
                        base_level: 0,
                        max_level: 1000,
                        immutable: false,
                        immutable_levels: 0,
                        deleted: false,
                    },
                );
                return Ret::Obj(id);
            }
            Op::deleteTexture => {
                let id = a.u(0);
                if let Some(t) = self.textures.get_mut(&id) {
                    if t.deleted {
                        return Ret::Void;
                    }
                    t.deleted = true;
                    for u in &mut self.units {
                        for x in u.iter_mut() {
                            if *x == id {
                                *x = 0;
                            }
                        }
                    }
                    // Desanexa dos framebuffers ligados.
                    for fid in [self.draw_fb, self.read_fb] {
                        if let Some(fb) = self.framebuffers.get_mut(&fid) {
                            fb.att
                                .retain(|_, a| !matches!(a, Att::Tex { id: t, .. } if *t == id));
                        }
                    }
                    self.collect_garbage();
                }
            }
            Op::isTexture => {
                return Ret::Bool(
                    self.textures
                        .get(&a.u(0))
                        .is_some_and(|t| !t.deleted && t.target != 0),
                )
            }
            Op::bindTexture => {
                let (t, id) = (a.u(0), a.u(1));
                let Some(d) = target_dim(t).filter(|&d| d < 2 || w2) else {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                };
                if id != 0 {
                    let Some(tex) = self.textures.get_mut(&id).filter(|t| !t.deleted) else {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    };
                    if tex.target != 0 && tex.target != t {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    }
                    if tex.target == 0 {
                        tex.target = t;
                        tex.faces = vec![Vec::new(); if t == gl::TEXTURE_CUBE_MAP { 6 } else { 1 }];
                    }
                }
                self.units[self.active_unit as usize][d] = id;
            }
            Op::texParameter => {
                let (t, p) = (a.u(0), a.u(1));
                let v = a.n(2);
                let Some(id) = target_dim(t)
                    .filter(|&d| d < 2 || w2)
                    .and(self.tex_for_target(t))
                else {
                    if target_dim(t).filter(|&d| d < 2 || w2).is_none() {
                        self.err(gl::INVALID_ENUM);
                    } else {
                        self.err(gl::INVALID_OPERATION);
                    }
                    return Ret::Void;
                };
                let aniso = self.ext("EXT_texture_filter_anisotropic");
                let tex = self.textures.get_mut(&id).unwrap();
                match p {
                    gl::TEXTURE_BASE_LEVEL if w2 => {
                        if v < 0.0 {
                            self.err(gl::INVALID_VALUE);
                        } else {
                            tex.base_level = to_u32(v);
                        }
                    }
                    gl::TEXTURE_MAX_LEVEL if w2 => {
                        if v < 0.0 {
                            self.err(gl::INVALID_VALUE);
                        } else {
                            tex.max_level = to_u32(v);
                        }
                    }
                    gl::TEXTURE_IMMUTABLE_FORMAT | gl::TEXTURE_IMMUTABLE_LEVELS => {
                        self.err(gl::INVALID_ENUM)
                    }
                    _ => {
                        let mut params = tex.params;
                        if let Err(e) = set_sampler_param(&mut params, p, v, w2, aniso) {
                            self.err(e);
                        } else {
                            self.textures.get_mut(&id).unwrap().params = params;
                        }
                    }
                }
            }
            Op::getTexParameter => {
                let (t, p) = (a.u(0), a.u(1));
                let Some(id) = target_dim(t)
                    .filter(|&d| d < 2 || w2)
                    .and(self.tex_for_target(t))
                else {
                    if target_dim(t).filter(|&d| d < 2 || w2).is_none() {
                        self.err(gl::INVALID_ENUM);
                    } else {
                        self.err(gl::INVALID_OPERATION);
                    }
                    return Ret::Null;
                };
                let tex = &self.textures[&id];
                return match p {
                    gl::TEXTURE_BASE_LEVEL if w2 => Ret::Num(tex.base_level as f64),
                    gl::TEXTURE_MAX_LEVEL if w2 => Ret::Num(tex.max_level as f64),
                    gl::TEXTURE_IMMUTABLE_FORMAT if w2 => Ret::Bool(tex.immutable),
                    gl::TEXTURE_IMMUTABLE_LEVELS if w2 => Ret::Num(tex.immutable_levels as f64),
                    _ => match get_sampler_param(
                        &tex.params,
                        p,
                        w2,
                        self.ext("EXT_texture_filter_anisotropic"),
                    ) {
                        Some(r) => r,
                        None => {
                            self.err(gl::INVALID_ENUM);
                            Ret::Null
                        }
                    },
                };
            }
            Op::texImage2D | Op::texImage3D | Op::texSubImage2D | Op::texSubImage3D => {
                self.tex_image(op, &a)
            }
            Op::texStorage2D | Op::texStorage3D => self.tex_storage(op, &a),
            Op::copyTexImage2D | Op::copyTexSubImage2D | Op::copyTexSubImage3D => {
                self.copy_tex(op, &a)
            }
            Op::compressedTexImage => {
                // Nenhum formato comprimido é anunciado.
                self.err(gl::INVALID_ENUM);
            }
            Op::generateMipmap => self.generate_mipmap(a.u(0)),
            // ---------------------------------------------------- framebuffers
            Op::createFramebuffer => {
                let id = self.id();
                self.framebuffers.insert(
                    id,
                    Framebuffer {
                        att: HashMap::new(),
                        draw_buffers: vec![gl::COLOR_ATTACHMENT0],
                        read_buffer: gl::COLOR_ATTACHMENT0,
                        deleted: false,
                        bound_once: false,
                    },
                );
                return Ret::Obj(id);
            }
            Op::deleteFramebuffer => {
                let id = a.u(0);
                if self.framebuffers.contains_key(&id) {
                    if self.draw_fb == id {
                        self.draw_fb = 0;
                    }
                    if self.read_fb == id {
                        self.read_fb = 0;
                    }
                    self.framebuffers.remove(&id);
                    self.collect_garbage();
                }
            }
            Op::isFramebuffer => {
                return Ret::Bool(
                    self.framebuffers
                        .get(&a.u(0))
                        .is_some_and(|f| !f.deleted && f.bound_once),
                )
            }
            Op::bindFramebuffer => {
                let (t, id) = (a.u(0), a.u(1));
                if !(t == gl::FRAMEBUFFER
                    || (w2 && (t == gl::DRAW_FRAMEBUFFER || t == gl::READ_FRAMEBUFFER)))
                {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if id != 0 {
                    match self.framebuffers.get_mut(&id) {
                        Some(f) => f.bound_once = true,
                        None => {
                            self.err(gl::INVALID_OPERATION);
                            return Ret::Void;
                        }
                    }
                }
                if t != gl::READ_FRAMEBUFFER {
                    self.draw_fb = id;
                }
                if t != gl::DRAW_FRAMEBUFFER {
                    self.read_fb = id;
                }
            }
            Op::framebufferTexture2D | Op::framebufferTextureLayer => self.fb_texture(op, &a),
            Op::framebufferRenderbuffer => {
                let (t, att, rt, id) = (a.u(0), a.u(1), a.u(2), a.u(3));
                let Some(fid) = self.fb_target(t) else {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                };
                if rt != gl::RENDERBUFFER {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if !self.valid_attachment(att) {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if fid == 0 {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                if id != 0 && !self.renderbuffers.get(&id).is_some_and(|r| !r.deleted) {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                self.attach(fid, att, if id == 0 { None } else { Some(Att::Rb(id)) });
            }
            Op::checkFramebufferStatus => {
                let Some(fid) = self.fb_target(a.u(0)) else {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Num(0.0);
                };
                return Ret::Num(self.fb_status(fid) as f64);
            }
            Op::getFramebufferAttachmentParameter => {
                return self.fb_att_param(a.u(0), a.u(1), a.u(2))
            }
            Op::blitFramebuffer => self.blit(&a),
            Op::invalidateFramebuffer => {
                if self.fb_target(a.u(0)).is_none() {
                    self.err(gl::INVALID_ENUM);
                }
            }
            Op::createRenderbuffer => {
                let id = self.id();
                self.renderbuffers.insert(
                    id,
                    Renderbuffer {
                        img: Image::default(),
                        samples: 0,
                        deleted: false,
                        bound_once: false,
                    },
                );
                return Ret::Obj(id);
            }
            Op::deleteRenderbuffer => {
                let id = a.u(0);
                if let Some(r) = self.renderbuffers.get_mut(&id) {
                    r.deleted = true;
                    if self.renderbuffer == id {
                        self.renderbuffer = 0;
                    }
                    for fid in [self.draw_fb, self.read_fb] {
                        if let Some(fb) = self.framebuffers.get_mut(&fid) {
                            fb.att.retain(|_, a| *a != Att::Rb(id));
                        }
                    }
                    self.collect_garbage();
                }
            }
            Op::isRenderbuffer => {
                return Ret::Bool(
                    self.renderbuffers
                        .get(&a.u(0))
                        .is_some_and(|r| !r.deleted && r.bound_once),
                )
            }
            Op::bindRenderbuffer => {
                let (t, id) = (a.u(0), a.u(1));
                if t != gl::RENDERBUFFER {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if id != 0 {
                    match self.renderbuffers.get_mut(&id) {
                        Some(r) if !r.deleted => r.bound_once = true,
                        _ => {
                            self.err(gl::INVALID_OPERATION);
                            return Ret::Void;
                        }
                    }
                }
                self.renderbuffer = id;
            }
            Op::renderbufferStorage | Op::renderbufferStorageMultisample => {
                let ms = op == Op::renderbufferStorageMultisample;
                let o = ms as usize;
                let (t, samples, fmt, w, h) = (
                    a.u(0),
                    if ms { a.i(1) } else { 0 },
                    a.u(1 + o),
                    a.i(2 + o),
                    a.i(3 + o),
                );
                if t != gl::RENDERBUFFER {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                let fmt = if fmt == gl::DEPTH_STENCIL {
                    gl::DEPTH24_STENCIL8
                } else {
                    fmt
                };
                let ok = match fmt {
                    gl::RGBA4
                    | gl::RGB565
                    | gl::RGB5_A1
                    | gl::DEPTH_COMPONENT16
                    | gl::STENCIL_INDEX8
                    | gl::DEPTH24_STENCIL8 => true,
                    gl::SRGB8_ALPHA8 => w2 || self.ext("EXT_sRGB"),
                    gl::RGBA32F | gl::RGB32F if !w2 => {
                        self.ext("WEBGL_color_buffer_float") || self.ext("OES_texture_float")
                    }
                    gl::RGBA16F | gl::RGB16F if !w2 => {
                        self.ext("EXT_color_buffer_half_float")
                            || self.ext("OES_texture_half_float")
                    }
                    f if w2 => fmt_info(f).is_some_and(|i| {
                        i.renderable
                            && !i.lum
                            && !i.alpha_only
                            && !i.snorm
                            && (self.color_renderable(f)
                                || matches!(
                                    i.store,
                                    Store::Depth | Store::DepthStencil | Store::Stencil
                                ))
                    }),
                    _ => false,
                };
                if !ok {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if w < 0
                    || h < 0
                    || samples < 0
                    || w as u32 > MAX_RENDERBUFFER_SIZE
                    || h as u32 > MAX_RENDERBUFFER_SIZE
                {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                if samples as u32 > MAX_SAMPLES {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                if fmt_info(fmt).is_some_and(|i| matches!(i.store, Store::I32 | Store::U32))
                    && samples > 0
                {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let id = self.renderbuffer;
                let Some(r) = self.renderbuffers.get_mut(&id) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                };
                r.img = Image::new(w as u32, h as u32, 1, fmt);
                r.samples = samples as u32;
            }
            Op::getRenderbufferParameter => {
                let (t, p) = (a.u(0), a.u(1));
                if t != gl::RENDERBUFFER {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Null;
                }
                let Some(r) = self.renderbuffers.get(&self.renderbuffer) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                };
                let info = fmt_info(r.img.fmt);
                let bits = info.map_or([0; 6], |i| i.bits);
                return match p {
                    gl::RENDERBUFFER_WIDTH => Ret::Num(r.img.w as f64),
                    gl::RENDERBUFFER_HEIGHT => Ret::Num(r.img.h as f64),
                    gl::RENDERBUFFER_INTERNAL_FORMAT => Ret::Num(if r.img.defined() {
                        r.img.fmt
                    } else {
                        gl::RGBA4
                    } as f64),
                    gl::RENDERBUFFER_RED_SIZE => Ret::Num(bits[0] as f64),
                    gl::RENDERBUFFER_GREEN_SIZE => Ret::Num(bits[1] as f64),
                    gl::RENDERBUFFER_BLUE_SIZE => Ret::Num(bits[2] as f64),
                    gl::RENDERBUFFER_ALPHA_SIZE => Ret::Num(bits[3] as f64),
                    gl::RENDERBUFFER_DEPTH_SIZE => Ret::Num(bits[4] as f64),
                    gl::RENDERBUFFER_STENCIL_SIZE => Ret::Num(bits[5] as f64),
                    gl::RENDERBUFFER_SAMPLES if w2 => Ret::Num(r.samples as f64),
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::getInternalformatParameter => {
                let (t, f, p) = (a.u(0), a.u(1), a.u(2));
                if t != gl::RENDERBUFFER || p != gl::SAMPLES {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Null;
                }
                let int = fmt_info(f).is_some_and(|i| matches!(i.store, Store::I32 | Store::U32));
                return Ret::I32(if int { vec![] } else { vec![4] });
            }
            // ---------------------------------------------------- samplers etc.
            Op::createSampler => {
                let id = self.id();
                self.samplers.insert(
                    id,
                    Sampler {
                        params: SamplerParams::default(),
                        deleted: false,
                    },
                );
                return Ret::Obj(id);
            }
            Op::deleteSampler => {
                let id = a.u(0);
                if self.samplers.remove(&id).is_some() {
                    for s in &mut self.unit_samplers {
                        if *s == id {
                            *s = 0;
                        }
                    }
                }
            }
            Op::isSampler => {
                return Ret::Bool(self.samplers.get(&a.u(0)).is_some_and(|s| !s.deleted))
            }
            Op::bindSampler => {
                let (u, id) = (a.u(0), a.u(1));
                if u >= limits::MAX_COMBINED_TEXTURE_IMAGE_UNITS {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Void;
                }
                if id != 0 && !self.samplers.contains_key(&id) {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                self.unit_samplers[u as usize] = id;
            }
            Op::samplerParameter => {
                let (id, p, v) = (a.u(0), a.u(1), a.n(2));
                let aniso = self.ext("EXT_texture_filter_anisotropic");
                let Some(s) = self.samplers.get_mut(&id) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                };
                let mut params = s.params;
                match set_sampler_param(&mut params, p, v, true, aniso) {
                    Ok(()) => s.params = params,
                    Err(e) => self.err(e),
                }
            }
            Op::getSamplerParameter => {
                let (id, p) = (a.u(0), a.u(1));
                let Some(s) = self.samplers.get(&id) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                };
                return match get_sampler_param(
                    &s.params,
                    p,
                    true,
                    self.ext("EXT_texture_filter_anisotropic"),
                ) {
                    Some(r) => r,
                    None => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::createQuery => {
                let id = self.id();
                self.queries.insert(
                    id,
                    Query {
                        target: 0,
                        result: 0,
                        deleted: false,
                    },
                );
                return Ret::Obj(id);
            }
            Op::deleteQuery => {
                let id = a.u(0);
                self.active_queries.retain(|_, q| *q != id);
                self.queries.remove(&id);
            }
            Op::isQuery => {
                return Ret::Bool(
                    self.queries
                        .get(&a.u(0))
                        .is_some_and(|q| !q.deleted && q.target != 0),
                )
            }
            Op::beginQuery => {
                let (t, id) = (a.u(0), a.u(1));
                if !matches!(
                    t,
                    gl::ANY_SAMPLES_PASSED
                        | gl::ANY_SAMPLES_PASSED_CONSERVATIVE
                        | gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN
                ) {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                let occl = |x: u32| {
                    x == gl::ANY_SAMPLES_PASSED || x == gl::ANY_SAMPLES_PASSED_CONSERVATIVE
                };
                if self
                    .active_queries
                    .keys()
                    .any(|k| *k == t || (occl(*k) && occl(t)))
                    || self.active_queries.values().any(|q| *q == id)
                {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let Some(q) = self.queries.get_mut(&id) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                };
                if q.target != 0 && q.target != t {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                q.target = t;
                q.result = 0;
                self.active_queries.insert(t, id);
            }
            Op::endQuery => {
                let t = a.u(0);
                if self.active_queries.remove(&t).is_none() {
                    self.err(
                        if matches!(
                            t,
                            gl::ANY_SAMPLES_PASSED
                                | gl::ANY_SAMPLES_PASSED_CONSERVATIVE
                                | gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN
                        ) {
                            gl::INVALID_OPERATION
                        } else {
                            gl::INVALID_ENUM
                        },
                    );
                }
            }
            Op::getQuery => {
                let (t, p) = (a.u(0), a.u(1));
                if p != gl::CURRENT_QUERY
                    || !matches!(
                        t,
                        gl::ANY_SAMPLES_PASSED
                            | gl::ANY_SAMPLES_PASSED_CONSERVATIVE
                            | gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN
                    )
                {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Null;
                }
                return self
                    .active_queries
                    .get(&t)
                    .map_or(Ret::Null, |q| Ret::Obj(*q));
            }
            Op::getQueryParameter => {
                let (id, p) = (a.u(0), a.u(1));
                let Some(q) = self.queries.get(&id) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                };
                if self.active_queries.values().any(|x| *x == id) {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                }
                return match p {
                    gl::QUERY_RESULT => {
                        if q.target == gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN {
                            Ret::Num(q.result as f64)
                        } else {
                            Ret::Bool(q.result > 0)
                        }
                    }
                    gl::QUERY_RESULT_AVAILABLE => Ret::Bool(true),
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::fenceSync => {
                if a.u(0) != gl::SYNC_GPU_COMMANDS_COMPLETE {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Null;
                }
                if a.u(1) != 0 {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                }
                let id = self.id();
                self.syncs.insert(id);
                return Ret::Obj(id);
            }
            Op::deleteSync => {
                self.syncs.remove(&a.u(0));
            }
            Op::isSync => return Ret::Bool(self.syncs.contains(&a.u(0))),
            Op::clientWaitSync => {
                if !self.syncs.contains(&a.u(0)) {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Num(gl::WAIT_FAILED as f64);
                }
                // Tudo é síncrono: os comandos anteriores já terminaram.
                return Ret::Num(gl::CONDITION_SATISFIED as f64);
            }
            Op::getSyncParameter => {
                if !self.syncs.contains(&a.u(0)) {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                }
                return match a.u(1) {
                    gl::OBJECT_TYPE => Ret::Num(gl::SYNC_FENCE as f64),
                    gl::SYNC_STATUS => Ret::Num(gl::SIGNALED as f64),
                    gl::SYNC_CONDITION => Ret::Num(gl::SYNC_GPU_COMMANDS_COMPLETE as f64),
                    gl::SYNC_FLAGS => Ret::Num(0.0),
                    _ => {
                        self.err(gl::INVALID_ENUM);
                        Ret::Null
                    }
                };
            }
            Op::createTransformFeedback => {
                let id = self.id();
                self.tfs.insert(id, Tf::new());
                return Ret::Obj(id);
            }
            Op::deleteTransformFeedback => {
                let id = a.u(0);
                if let Some(t) = self.tfs.get(&id) {
                    if t.active {
                        self.err(gl::INVALID_OPERATION);
                        return Ret::Void;
                    }
                    if self.tf == id {
                        self.tf = 0;
                    }
                    self.tfs.remove(&id);
                    self.collect_garbage();
                }
            }
            Op::isTransformFeedback => {
                return Ret::Bool(
                    self.tfs
                        .get(&a.u(0))
                        .is_some_and(|t| !t.deleted && t.bound_once),
                )
            }
            Op::bindTransformFeedback => {
                let (t, id) = (a.u(0), a.u(1));
                if t != gl::TRANSFORM_FEEDBACK {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if self.tf_active() {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                if id != 0 {
                    match self.tfs.get_mut(&id) {
                        Some(t) => t.bound_once = true,
                        None => {
                            self.err(gl::INVALID_OPERATION);
                            return Ret::Void;
                        }
                    }
                }
                self.tf = id;
            }
            Op::beginTransformFeedback => {
                let mode = a.u(0);
                if !matches!(mode, gl::POINTS | gl::LINES | gl::TRIANGLES) {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Void;
                }
                if self.tf_ref().active {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let prog = self.program;
                let Some(p) = self.programs.get(&prog).filter(|p| p.link_status) else {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                };
                if p.tf_linked.is_empty() {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let need = if p.tf_linked_mode == gl::INTERLEAVED_ATTRIBS {
                    1
                } else {
                    p.tf_linked.len()
                };
                if (0..need).any(|i| self.tf_ref().buffers[i].0 == 0) {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let t = self.tf_mut();
                t.active = true;
                t.paused = false;
                t.mode = mode;
                t.program = prog;
                t.written = vec![0; MAX_TF_BUFFERS as usize];
            }
            Op::endTransformFeedback => {
                if !self.tf_ref().active {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                let t = self.tf_mut();
                t.active = false;
                t.paused = false;
                self.collect_garbage();
            }
            Op::pauseTransformFeedback | Op::resumeTransformFeedback => {
                let pause = op == Op::pauseTransformFeedback;
                let t = self.tf_ref();
                if !t.active || t.paused == pause {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                if !pause && self.program != t.program {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Void;
                }
                self.tf_mut().paused = pause;
            }
            Op::enableExtension => {
                let n = a.s(0).to_string();
                if self.supported_extensions().contains(&n.as_str()) {
                    self.exts.insert(n);
                    return Ret::Bool(true);
                }
                return Ret::Bool(false);
            }
            Op::resize => self.resize(a.u(0), a.u(1)),
        }
        Ret::Void
    }

    fn pixel_store(&mut self, p: u32, v: i32) {
        let w2 = self.webgl2();
        match p {
            gl::PACK_ALIGNMENT | gl::UNPACK_ALIGNMENT => {
                if ![1, 2, 4, 8].contains(&v) {
                    self.err(gl::INVALID_VALUE);
                } else if p == gl::PACK_ALIGNMENT {
                    self.pack_alignment = v as u32;
                } else {
                    self.unpack.alignment = v as u32;
                }
            }
            gl::UNPACK_FLIP_Y_WEBGL => self.unpack.flip_y = v != 0,
            gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL => self.unpack.premultiply = v != 0,
            gl::UNPACK_COLORSPACE_CONVERSION_WEBGL => {
                if v as u32 != gl::NONE && v as u32 != gl::BROWSER_DEFAULT_WEBGL {
                    self.err(gl::INVALID_VALUE);
                } else {
                    self.unpack_colorspace = v as u32;
                }
            }
            _ if w2 => {
                if v < 0 {
                    self.err(gl::INVALID_VALUE);
                    return;
                }
                let v = v as u32;
                match p {
                    gl::PACK_ROW_LENGTH => self.pack_row_length = v,
                    gl::PACK_SKIP_PIXELS => self.pack_skip_pixels = v,
                    gl::PACK_SKIP_ROWS => self.pack_skip_rows = v,
                    gl::UNPACK_ROW_LENGTH => self.unpack.row_length = v,
                    gl::UNPACK_IMAGE_HEIGHT => self.unpack.image_height = v,
                    gl::UNPACK_SKIP_PIXELS => self.unpack.skip_pixels = v,
                    gl::UNPACK_SKIP_ROWS => self.unpack.skip_rows = v,
                    gl::UNPACK_SKIP_IMAGES => self.unpack.skip_images = v,
                    _ => self.err(gl::INVALID_ENUM),
                }
            }
            _ => self.err(gl::INVALID_ENUM),
        }
    }

    // ------------------------------------------------------------ programas

    fn link(&mut self, id: u32) {
        let Some(p) = self.programs.get(&id) else {
            self.err(gl::INVALID_VALUE);
            return;
        };
        if self.tf_active() && self.tf_ref().program == id {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        let mut vs = None;
        let mut fs = None;
        for s in &p.shaders {
            if let Some(sh) = self.shaders.get(s) {
                if sh.ty == gl::VERTEX_SHADER {
                    vs = sh.compiled.clone();
                } else {
                    fs = sh.compiled.clone();
                }
            }
        }
        let bindings = p.bindings.clone();
        let tf_names = p.tf_varyings.clone();
        let tf_mode = p.tf_mode;
        let result = match (vs, fs) {
            (Some(v), Some(f)) => glsl::link(v, f, &bindings),
            _ => Err("Link failed: missing or uncompiled vertex or fragment shader".into()),
        };
        // Transform feedback: os varyings pedidos precisam existir no VS.
        let mut tf_linked = Vec::new();
        let result = result.and_then(|l| {
            let mut total = 0;
            for n in &tf_names {
                let found = match n.as_str() {
                    "gl_Position" => l.vs.builtins.position.map(|r| (Ty::vec(Base::Float, 4), r)),
                    "gl_PointSize" => l.vs.builtins.point_size.map(|r| (Ty::FLOAT, r)),
                    _ => l.vs.outputs.iter().find(|o| &*o.name == n.as_str()).map(|o| (o.ty.clone(), o.reg)),
                };
                let Some((ty, reg)) = found else {
                    return Err(format!("Link failed: transform feedback varying '{n}' is not written by the vertex shader"));
                };
                if tf_linked.iter().any(|(x, ..): &(String, u32, u32, u32, u32)| x == n) {
                    return Err(format!("Link failed: transform feedback varying '{n}' specified twice"));
                }
                let comps = ty.size();
                total += comps;
                if tf_mode == gl::SEPARATE_ATTRIBS && comps > 4 && !ty.is_matrix() {
                    return Err("Link failed: too many transform feedback components".into());
                }
                let (gl_ty, size) = match &ty {
                    Ty::Array(e, n) => (e.gl_enum(), *n),
                    t => (t.gl_enum(), 1),
                };
                tf_linked.push((n.clone(), gl_ty, size, reg, comps));
            }
            if tf_mode == gl::INTERLEAVED_ATTRIBS && total > 64 {
                return Err("Link failed: too many transform feedback components".into());
            }
            Ok(l)
        });
        let p = self.programs.get_mut(&id).unwrap();
        match result {
            Ok(l) => {
                p.storage = vec![0; l.storage as usize];
                // Valores iniciais: zeros (bool falso, amostradores na unidade 0).
                p.block_bindings = l.blocks.iter().map(|b| b.binding).collect();
                p.log = String::new();
                p.link_status = true;
                p.linked = Some(Rc::new(l));
                p.tf_linked = tf_linked;
                p.tf_linked_mode = tf_mode;
            }
            Err(log) => {
                p.log = log;
                p.link_status = false;
                p.linked = None;
                p.tf_linked = Vec::new();
            }
        }
    }

    fn uniform(&mut self, a: &A) {
        // (programa, local, tipo 0=f 1=i 2=u 3=matriz, colunas, linhas, vetor?, transposta, valores...)
        let (pid, li, kind, cols, rows, is_v, transpose) = (
            a.u(0),
            a.u(1) as usize,
            a.u(2),
            a.u(3),
            a.u(4),
            a.b(5),
            a.b(6),
        );
        if pid != self.program || pid == 0 {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        let w2 = self.webgl2();
        let Some(p) = self.programs.get_mut(&pid) else {
            self.err(gl::INVALID_OPERATION);
            return;
        };
        let Some(l) = p.linked.clone() else {
            self.err(gl::INVALID_OPERATION);
            return;
        };
        let Some(loc) = l.locations.get(li) else {
            self.err(gl::INVALID_OPERATION);
            return;
        };
        let u = &l.uniforms[loc.uniform];
        let vals = &a.0[7..];
        let n = (cols * rows) as usize;
        if kind == 3 && transpose && !w2 {
            self.errors.push(gl::INVALID_VALUE);
            return;
        }
        if vals.is_empty() || vals.len() % n != 0 {
            self.err(gl::INVALID_VALUE);
            return;
        }
        let count = vals.len() / n;
        if !is_v && count != 1 {
            self.err(gl::INVALID_VALUE);
            return;
        }
        let elem = &u.elem;
        let is_sampler = matches!(elem, Ty::Sampler(_));
        let (ebase, erows, ecols) = match elem {
            Ty::Basic { base, rows, cols } => (Some(*base), *rows as u32, *cols as u32),
            _ => (None, 1, 1),
        };
        let ok_type = match kind {
            0 => matches!(ebase, Some(Base::Float | Base::Bool)) && ecols == 1,
            1 => (matches!(ebase, Some(Base::Int | Base::Bool)) && ecols == 1) || is_sampler,
            2 => matches!(ebase, Some(Base::Uint | Base::Bool)) && ecols == 1,
            _ => ebase == Some(Base::Float) && ecols == cols && erows == rows && ecols > 1,
        };
        let ok_count = if kind == 3 {
            true
        } else if is_sampler {
            rows == 1
        } else {
            erows == rows
        };
        if !ok_type || !ok_count {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        if count > 1 && u.size == 1 {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        if is_sampler {
            for v in vals {
                let x = if let Arg::Num(x) = v { *x } else { 0.0 };
                if x < 0.0 || x >= limits::MAX_COMBINED_TEXTURE_IMAGE_UNITS as f64 {
                    self.errors.push(gl::INVALID_VALUE);
                    return;
                }
            }
        }
        let es = elem.size() as usize;
        let start = loc.index as usize;
        let count = count.min(u.size as usize - start);
        let p = self.programs.get_mut(&pid).unwrap();
        for e in 0..count {
            let base_word = u.offset as usize + (start + e) * es;
            for k in 0..n {
                // Matrizes transpostas: lê na ordem de linhas.
                let src = if kind == 3 && transpose {
                    let (c, r) = (k / rows as usize, k % rows as usize);
                    r * cols as usize + c
                } else {
                    k
                };
                let x = match &vals[e * n + src] {
                    Arg::Num(x) => *x,
                    _ => 0.0,
                };
                let bits = match ebase {
                    Some(Base::Bool) => (x != 0.0) as u32,
                    Some(Base::Float) => (x as f32).to_bits(),
                    Some(Base::Uint) => to_u32(x),
                    _ => to_i32(x) as u32,
                };
                if let Some(w) = p.storage.get_mut(base_word + k) {
                    *w = bits;
                }
            }
        }
    }

    fn get_uniform(&mut self, pid: u32, li: u32) -> Ret {
        let Some(p) = self.programs.get(&pid) else {
            self.err(gl::INVALID_VALUE);
            return Ret::Null;
        };
        let Some(l) = p.linked.as_deref() else {
            self.err(gl::INVALID_OPERATION);
            return Ret::Null;
        };
        let Some(loc) = l.locations.get(li as usize) else {
            self.err(gl::INVALID_OPERATION);
            return Ret::Null;
        };
        let u = &l.uniforms[loc.uniform];
        let es = u.elem.size() as usize;
        let off = u.offset as usize + loc.index as usize * es;
        let words = &p.storage[off..off + es];
        match &u.elem {
            Ty::Sampler(_) => Ret::Num(words[0] as i32 as f64),
            Ty::Basic { base, .. } => {
                let single = es == 1;
                match base {
                    Base::Float => {
                        if single {
                            Ret::Num(f32::from_bits(words[0]) as f64)
                        } else {
                            Ret::F32(words.iter().map(|w| f32::from_bits(*w)).collect())
                        }
                    }
                    Base::Int => {
                        if single {
                            Ret::Num(words[0] as i32 as f64)
                        } else {
                            Ret::I32(words.iter().map(|w| *w as i32).collect())
                        }
                    }
                    Base::Uint => {
                        if single {
                            Ret::Num(words[0] as f64)
                        } else {
                            Ret::U32(words.to_vec())
                        }
                    }
                    Base::Bool => {
                        if single {
                            Ret::Bool(words[0] != 0)
                        } else {
                            Ret::Bools(words.iter().map(|w| *w != 0).collect())
                        }
                    }
                }
            }
            _ => Ret::Null,
        }
    }

    // ------------------------------------------------------------ desenho

    fn draw(
        &mut self,
        mode: u32,
        arrays: Option<(i32, i32)>,
        elements: Option<(i32, u32, i64)>,
        instances: i32,
        instanced: bool,
    ) {
        let w2 = self.webgl2();
        if mode > gl::TRIANGLE_FAN {
            self.err(gl::INVALID_ENUM);
            return;
        }
        if instanced && !(w2 || self.ext("ANGLE_instanced_arrays")) {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        let count;
        let mut index_info = None;
        match (arrays, elements) {
            (Some((first, c)), _) => {
                if first < 0 || c < 0 || instances < 0 {
                    self.err(gl::INVALID_VALUE);
                    return;
                }
                count = c;
                index_info = Some((first as u32, None));
            }
            (None, Some((c, ty, off))) => {
                let ok = ty == gl::UNSIGNED_BYTE
                    || ty == gl::UNSIGNED_SHORT
                    || (ty == gl::UNSIGNED_INT && (w2 || self.ext("OES_element_index_uint")));
                if !ok {
                    self.err(gl::INVALID_ENUM);
                    return;
                }
                if c < 0 || off < 0 || instances < 0 {
                    self.err(gl::INVALID_VALUE);
                    return;
                }
                if off % type_size(ty) as i64 != 0 {
                    self.err(gl::INVALID_OPERATION);
                    return;
                }
                count = c;
                let _ = index_info;
                index_info = Some((0, Some((ty, off as usize))));
            }
            _ => return,
        }
        let Some(p) = self.programs.get(&self.program).filter(|p| p.link_status) else {
            self.err(gl::INVALID_OPERATION);
            return;
        };
        let linked = p.linked.clone().unwrap();
        // Transform feedback.
        let tf_on = self.tf_active();
        if tf_on {
            let t = self.tf_ref();
            if elements.is_some() || t.program != self.program {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            let ok = match t.mode {
                gl::POINTS => mode == gl::POINTS,
                gl::LINES => mode == gl::LINES || mode == gl::LINE_STRIP || mode == gl::LINE_LOOP,
                _ => {
                    mode == gl::TRIANGLES || mode == gl::TRIANGLE_STRIP || mode == gl::TRIANGLE_FAN
                }
            };
            if !ok {
                self.err(gl::INVALID_OPERATION);
                return;
            }
        }
        if self.fb_status(self.draw_fb) != gl::FRAMEBUFFER_COMPLETE {
            self.err(gl::INVALID_FRAMEBUFFER_OPERATION);
            return;
        }
        // Atributos ativos.
        let vao = self.vao_ref().clone();
        let mut ins: Vec<(usize, u32, u8, Base)> = Vec::new();
        for at in &linked.attribs {
            let cols = at.ty.cols().max(1) as u32;
            let rows = if at.ty.is_matrix() {
                at.ty.rows()
            } else {
                at.ty.rows().max(1)
            };
            let base = at.ty.base().unwrap_or(Base::Float);
            for c in 0..cols {
                ins.push((
                    (at.location + c) as usize,
                    at.reg + c * rows as u32,
                    rows,
                    base,
                ));
            }
        }
        // Índices.
        let mut idx_data: Option<Vec<u32>> = None;
        if let Some((_, Some((ty, off)))) = index_info {
            let eb = vao.element;
            let Some(b) = self.buffers.get(&eb).filter(|_| eb != 0) else {
                self.err(gl::INVALID_OPERATION);
                return;
            };
            let ts = type_size(ty) as usize;
            if off + count as usize * ts > b.data.len() {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            let d = &b.data[off..off + count as usize * ts];
            idx_data = Some(match ty {
                gl::UNSIGNED_BYTE => d.iter().map(|x| *x as u32).collect(),
                gl::UNSIGNED_SHORT => d
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]) as u32)
                    .collect(),
                _ => d
                    .chunks_exact(4)
                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect(),
            });
        }
        let restart = match index_info {
            Some((_, Some((ty, _)))) if w2 => Some(match ty {
                gl::UNSIGNED_BYTE => 0xFF,
                gl::UNSIGNED_SHORT => 0xFFFF,
                _ => 0xFFFF_FFFF,
            }),
            _ => None,
        };
        // Faixa de vértices usada (para validar os buffers).
        let (vmin, vmax) = match (&idx_data, index_info) {
            (Some(ix), _) => {
                let mut mn = u32::MAX;
                let mut mx = 0;
                for &i in ix {
                    if Some(i) == restart {
                        continue;
                    }
                    mn = mn.min(i);
                    mx = mx.max(i);
                }
                (mn, mx)
            }
            (None, Some((first, _))) => (first, (first as u64 + count.max(1) as u64 - 1) as u32),
            _ => (0, 0),
        };
        let mut any_zero_divisor = false;
        for &(loc, _, _, _) in &ins {
            let at = vao.attribs[loc];
            if !at.enabled {
                any_zero_divisor = true;
                continue;
            }
            if at.divisor == 0 {
                any_zero_divisor = true;
            }
            let Some(b) = self.buffers.get(&at.buffer).filter(|_| at.buffer != 0) else {
                self.err(gl::INVALID_OPERATION);
                return;
            };
            if tf_on && self.tf_ref().buffers.iter().any(|x| x.0 == at.buffer) {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            if count == 0 || instances == 0 {
                continue;
            }
            let es = if matches!(
                at.ty,
                gl::INT_2_10_10_10_REV | gl::UNSIGNED_INT_2_10_10_10_REV
            ) {
                4
            } else {
                type_size(at.ty) * at.size as u32
            };
            let stride = if at.stride > 0 { at.stride } else { es } as u64;
            let last = if at.divisor > 0 {
                (instances as u64 - 1) / at.divisor as u64
            } else {
                vmax as u64
            };
            if idx_data
                .as_ref()
                .is_some_and(|i| i.iter().all(|x| Some(*x) == restart))
                && at.divisor == 0
            {
                continue;
            }
            let need = at.offset as u64 + last * stride + es as u64;
            if need > b.data.len() as u64 {
                self.err(gl::INVALID_OPERATION);
                return;
            }
        }
        if instanced && !w2 && !any_zero_divisor && !ins.is_empty() {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        // Tipos inteiros dos atributos desativados (valor genérico) têm de bater.
        for &(loc, _, _, base) in &ins {
            let at = vao.attribs[loc];
            let kind = if at.enabled {
                if at.integer {
                    if matches!(
                        at.ty,
                        gl::UNSIGNED_BYTE | gl::UNSIGNED_SHORT | gl::UNSIGNED_INT
                    ) {
                        2
                    } else {
                        1
                    }
                } else {
                    0
                }
            } else {
                self.generic[loc].kind
            };
            let want = match base {
                Base::Int => 1,
                Base::Uint => 2,
                _ => 0,
            };
            if w2 && kind != want {
                self.err(gl::INVALID_OPERATION);
                return;
            }
        }
        // Buffers de uniforms dos blocos ativos.
        let pb = &self.programs[&self.program];
        let mut block_ranges = Vec::new();
        for (bi, blk) in linked.blocks.iter().enumerate() {
            let bind = pb.block_bindings.get(bi).copied().unwrap_or(0) as usize;
            let (bid, off, size) = self.ubo[bind];
            let Some(b) = self.buffers.get(&bid).filter(|_| bid != 0) else {
                self.err(gl::INVALID_OPERATION);
                return;
            };
            let end = if size == u64::MAX {
                b.data.len() as u64
            } else {
                (off + size).min(b.data.len() as u64)
            };
            if end.saturating_sub(off) < blk.size as u64 {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            if tf_on && self.tf_ref().buffers.iter().any(|x| x.0 == bid) {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            block_ranges.push((bid, off as usize, end as usize));
        }
        // Texturas por unidade; laço de realimentação com o framebuffer de desenho.
        let samplers: Vec<(u32, Dim)> = linked
            .uniforms
            .iter()
            .filter_map(|u| match &u.elem {
                Ty::Sampler(s) if u.block.is_none() => Some((u, s.dim)),
                _ => None,
            })
            .flat_map(|(u, d)| (0..u.size).map(move |k| (u.offset + k, d)))
            .map(|(w, d)| (pb.storage.get(w as usize).copied().unwrap_or(0), d))
            .collect();
        let mut seen: HashMap<u32, Dim> = HashMap::new();
        for &(unit, d) in &samplers {
            if let Some(prev) = seen.insert(unit, d) {
                if prev != d {
                    self.err(gl::INVALID_OPERATION);
                    return;
                }
            }
        }
        if let Some(fb) = self.fb_ref(self.draw_fb) {
            for &(unit, d) in &samplers {
                let tid = self
                    .units
                    .get(unit as usize)
                    .map_or(0, |u| u[draw::dim_index(d)]);
                if tid == 0 {
                    continue;
                }
                let lvl_of = self.textures.get(&tid).map(|t| t.base_level).unwrap_or(0);
                if fb.att.values().any(
                    |a| matches!(a, Att::Tex { id, level, .. } if *id == tid && *level >= lvl_of),
                ) {
                    self.err(gl::INVALID_OPERATION);
                    return;
                }
            }
        }
        if count == 0 || instances == 0 {
            return;
        }
        // Transform feedback: espaço suficiente nos buffers.
        let per_prim = match mode {
            gl::POINTS => 1,
            gl::LINES | gl::LINE_STRIP | gl::LINE_LOOP => 2,
            _ => 3,
        };
        let prims = prim_count(mode, count as u32);
        let tf_info: Option<(u32, Vec<(String, u32, u32, u32, u32)>)> = if tf_on {
            let p = &self.programs[&self.program];
            let t = self.tf_ref();
            let verts = prims as u64 * per_prim * instances as u64;
            let comps: Vec<u64> = if p.tf_linked_mode == gl::INTERLEAVED_ATTRIBS {
                vec![p.tf_linked.iter().map(|v| v.4 as u64).sum()]
            } else {
                p.tf_linked.iter().map(|v| v.4 as u64).collect()
            };
            for (i, c) in comps.iter().enumerate() {
                let (bid, off, size) = t.buffers[i];
                let blen = self.buffers.get(&bid).map_or(0, |b| b.data.len() as u64);
                let cap = if size == u64::MAX {
                    blen.saturating_sub(off)
                } else {
                    size.min(blen.saturating_sub(off))
                };
                if (t.written[i] + verts * c) * 4 > cap {
                    self.err(gl::INVALID_OPERATION);
                    return;
                }
            }
            Some((p.tf_linked_mode, p.tf_linked.clone()))
        } else {
            None
        };
        // ---------------- execução
        if self.draw_fb == 0 {
            self.touch_default();
        }
        self.stats.draws += 1;
        let (fbw, fbh) = self.fb_size(self.draw_fb);
        let images = self.take_draw_images();
        let fixed = self.fixed_state(fbw, fbh, &images);
        let mut images_slot = Some(images);
        let mut tri_count = 0u64;
        let mut samples_passed = 0u64;
        let mut tf_out: Vec<f32> = Vec::new();
        {
            let pb = &self.programs[&self.program];
            // Texturas.
            let mut units = Units {
                units: (0..limits::MAX_COMBINED_TEXTURE_IMAGE_UNITS)
                    .map(|_| [None, None, None, None])
                    .collect(),
            };
            for &(unit, d) in &samplers {
                let Some(slot) = units.units.get_mut(unit as usize) else {
                    continue;
                };
                let di = draw::dim_index(d);
                if slot[di].is_some() {
                    continue;
                }
                let tid = self.units[unit as usize][di];
                if let Some(t) = self.textures.get(&tid) {
                    slot[di] = Some(self.samp_view(t, self.unit_samplers[unit as usize], d));
                }
            }
            let attribs: Vec<AttribIn> = ins
                .iter()
                .map(|&(loc, reg, rows, base)| {
                    let at = vao.attribs[loc];
                    let g = self.generic[loc];
                    AttribIn {
                        reg,
                        rows,
                        base,
                        data: if at.enabled {
                            self.buffers.get(&at.buffer).map(|b| b.data.as_slice())
                        } else {
                            None
                        },
                        size: at.size,
                        ty: at.ty,
                        normalized: at.normalized,
                        integer: at.integer || base != Base::Float,
                        stride: at.stride,
                        offset: at.offset,
                        divisor: at.divisor,
                        generic: g.v,
                    }
                })
                .collect();
            let blocks: Vec<&[u8]> = block_ranges
                .iter()
                .map(|&(bid, a, b)| &self.buffers[&bid].data[a..b])
                .collect();
            let extra: Vec<(u32, u32)> = tf_info
                .as_ref()
                .map(|(_, v)| v.iter().map(|x| (x.3, x.4)).collect())
                .unwrap_or_default();
            let dp = DrawProg {
                linked: &linked,
                storage: &pb.storage,
                blocks,
                attribs,
                extra_out: extra,
            };
            let fsi = FsInfo::new(&dp);
            // Lista de vértices a sombrear e a tradução índice → posição.
            let (verts, slots): (Vec<u32>, Vec<u32>) = match &idx_data {
                None => {
                    let first = index_info.unwrap().0;
                    (
                        (first..first + count as u32).collect(),
                        (0..count as u32).collect(),
                    )
                }
                Some(ix) => {
                    let range = (vmax as u64).saturating_sub(vmin as u64) + 1;
                    if vmin != u32::MAX && range <= ix.len() as u64 * 2 + 64 {
                        let v: Vec<u32> = (vmin..=vmax).collect();
                        let s = ix
                            .iter()
                            .map(|&i| {
                                if Some(i) == restart {
                                    u32::MAX
                                } else {
                                    i - vmin
                                }
                            })
                            .collect();
                        (v, s)
                    } else {
                        let v: Vec<u32> = ix
                            .iter()
                            .map(|&i| if Some(i) == restart { 0 } else { i })
                            .collect();
                        let s = ix
                            .iter()
                            .enumerate()
                            .map(|(k, &i)| {
                                if Some(i) == restart {
                                    u32::MAX
                                } else {
                                    k as u32
                                }
                            })
                            .collect();
                        (v, s)
                    }
                }
            };
            let discard = self.caps.contains(&gl::RASTERIZER_DISCARD);
            let mut images = images_slot.take().unwrap();
            for inst in 0..instances as u32 {
                let vs = draw::vertex_stage(&dp, &units, w2, &verts, inst, self.depth_range);
                let prim_list = assemble(mode, &slots);
                if let Some((tf_mode, vars)) = &tf_info {
                    capture_tf(
                        &vs,
                        &prim_list,
                        mode,
                        linked.varying_size as usize,
                        *tf_mode,
                        vars,
                        &mut tf_out,
                    );
                }
                if discard {
                    continue;
                }
                let mut asm =
                    draw::Assembler::new(&fixed, &vs, linked.varying_size as usize, verts.len());
                for p in &prim_list {
                    match *p {
                        PrimIdx::Point(a) => asm.point(a as usize),
                        PrimIdx::Line(a, b) => asm.line(a as usize, b as usize),
                        PrimIdx::Tri(a, b, c) => asm.triangle([a as usize, b as usize, c as usize]),
                    }
                }
                tri_count += asm.setup.prims.len() as u64;
                if asm.setup.prims.is_empty() {
                    continue;
                }
                // A largura das vistas é a da imagem (pode ser maior que o framebuffer).
                let w = images
                    .colors
                    .iter()
                    .flatten()
                    .map(|c| c.1.w)
                    .next()
                    .or(images.ds.as_ref().map(|d| d.1.w))
                    .unwrap_or(fbw);
                let h = images
                    .colors
                    .iter()
                    .flatten()
                    .map(|c| c.1.h)
                    .next()
                    .or(images.ds.as_ref().map(|d| d.1.h))
                    .unwrap_or(fbh);
                let t = build_targets(&mut images, w, h);
                samples_passed += draw::raster(&fixed, &fsi, &units, w2, &asm.setup, t, h);
            }
            images_slot = Some(images);
        }
        self.stats.triangles += tri_count;
        self.restore_draw_images(images_slot.take().unwrap());
        self.stats.fragments += samples_passed;
        for (t, q) in self.active_queries.clone() {
            if t == gl::ANY_SAMPLES_PASSED || t == gl::ANY_SAMPLES_PASSED_CONSERVATIVE {
                if let Some(q) = self.queries.get_mut(&q) {
                    q.result += samples_passed;
                }
            }
        }
        if let Some((tf_mode, vars)) = tf_info {
            self.write_tf(tf_mode, &vars, &tf_out, prims as u64 * instances as u64);
        }
        if self.draw_fb == 0 {
            self.dirty = true;
        }
    }

    fn write_tf(
        &mut self,
        mode: u32,
        vars: &[(String, u32, u32, u32, u32)],
        data: &[f32],
        prims: u64,
    ) {
        let total: usize = vars.iter().map(|v| v.4 as usize).sum();
        if total == 0 {
            return;
        }
        let nverts = data.len() / total;
        let bufs = self.tf_ref().buffers.clone();
        let mut written = self.tf_ref().written.clone();
        if mode == gl::INTERLEAVED_ATTRIBS {
            let (bid, off, _) = bufs[0];
            if let Some(b) = self.buffers.get_mut(&bid) {
                let start = off as usize + written[0] as usize * 4;
                for (k, v) in data.iter().enumerate() {
                    let o = start + k * 4;
                    if o + 4 <= b.data.len() {
                        b.data[o..o + 4].copy_from_slice(&v.to_le_bytes());
                    }
                }
            }
            written[0] += data.len() as u64;
        } else {
            let mut col = 0;
            for (i, v) in vars.iter().enumerate() {
                let (bid, off, _) = bufs[i];
                let c = v.4 as usize;
                if let Some(b) = self.buffers.get_mut(&bid) {
                    let start = off as usize + written[i] as usize * 4;
                    for vert in 0..nverts {
                        for k in 0..c {
                            let o = start + (vert * c + k) * 4;
                            if o + 4 <= b.data.len() {
                                b.data[o..o + 4]
                                    .copy_from_slice(&data[vert * total + col + k].to_le_bytes());
                            }
                        }
                    }
                }
                written[i] += (nverts * c) as u64;
                col += c;
            }
        }
        self.tf_mut().written = written;
        if let Some(q) = self
            .active_queries
            .get(&gl::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN)
            .copied()
        {
            if let Some(q) = self.queries.get_mut(&q) {
                q.result += prims;
            }
        }
    }

    fn fixed_state(&self, fbw: u32, fbh: u32, images: &DrawImages) -> Fixed {
        let ds_fmt = images.ds.as_ref().map(|d| d.1.fmt).unwrap_or(0);
        let info = fmt_info(ds_fmt);
        let has_depth = info.is_some_and(|i| matches!(i.store, Store::Depth | Store::DepthStencil));
        let has_stencil =
            info.is_some_and(|i| matches!(i.store, Store::Stencil | Store::DepthStencil));
        let cap = |c| self.caps.contains(&c);
        let mut blend = self.blend;
        blend.enabled = cap(gl::BLEND);
        let sc = self.scissor;
        let vp = self.viewport;
        let mut scissor = if cap(gl::SCISSOR_TEST) {
            Some(sc)
        } else {
            None
        };
        // Limita ao framebuffer.
        let clip = [0, 0, fbw as i32, fbh as i32];
        scissor = Some(match scissor {
            Some(s) => {
                let x0 = s[0].max(0);
                let y0 = s[1].max(0);
                let x1 = (s[0].saturating_add(s[2])).min(clip[2]);
                let y1 = (s[1].saturating_add(s[3])).min(clip[3]);
                [x0, y0, (x1 - x0).max(0), (y1 - y0).max(0)]
            }
            None => clip,
        });
        Fixed {
            viewport: vp,
            depth_range: self.depth_range,
            scissor,
            cull: if cap(gl::CULL_FACE) {
                Some(self.cull_face)
            } else {
                None
            },
            front_ccw: self.front_face == gl::CCW,
            depth_test: cap(gl::DEPTH_TEST) && has_depth,
            depth_func: self.depth_func,
            depth_write: self.depth_mask,
            stencil_test: cap(gl::STENCIL_TEST) && has_stencil,
            stencil: self.stencil,
            blend,
            color_mask: self.color_mask,
            polygon_offset: if cap(gl::POLYGON_OFFSET_FILL) {
                Some(self.polygon_offset)
            } else {
                None
            },
            depth_bits: info.map_or(24, |i| i.bits[4] as u32),
            has_depth,
            has_stencil,
        }
    }

    // ------------------------------------------------------------ limpeza

    fn clear(&mut self, mask: u32) {
        if mask & !(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT) != 0 {
            self.err(gl::INVALID_VALUE);
            return;
        }
        if self.fb_status(self.draw_fb) != gl::FRAMEBUFFER_COMPLETE {
            self.err(gl::INVALID_FRAMEBUFFER_OPERATION);
            return;
        }
        // WebGL 2: limpar anexo inteiro com clear() é erro (use clearBuffer).
        if mask & gl::COLOR_BUFFER_BIT != 0 && self.draw_fb != 0 {
            let fb = &self.framebuffers[&self.draw_fb];
            for b in &fb.draw_buffers {
                if let Some(img) = fb.att.get(b).and_then(|a| self.level_image(a)) {
                    if fmt_info(img.fmt).is_some_and(|i| matches!(i.store, Store::I32 | Store::U32))
                    {
                        self.err(gl::INVALID_OPERATION);
                        return;
                    }
                }
            }
        }
        let (fbw, fbh) = self.fb_size(self.draw_fb);
        let rect = self.clear_rect(fbw, fbh);
        let mut images = self.take_draw_images();
        if mask & gl::COLOR_BUFFER_BIT != 0 {
            let c = self.clear_color;
            let m = self.color_mask;
            for (_, img, layer) in images.colors.iter_mut().flatten() {
                fill_color(img, *layer, rect, |_| c.map(f32::to_bits), Base::Float, m);
            }
        }
        if let Some((_, img, layer)) = images.ds.as_mut() {
            let dm = mask & gl::DEPTH_BUFFER_BIT != 0 && self.depth_mask;
            let sm = mask & gl::STENCIL_BUFFER_BIT != 0;
            let wm = (self.stencil[0].writemask & 0xff) as u8;
            fill_ds(
                img,
                *layer,
                rect,
                if dm { Some(self.clear_depth) } else { None },
                if sm {
                    Some((self.clear_stencil as u8, wm))
                } else {
                    None
                },
            );
        }
        self.restore_draw_images(images);
        if self.draw_fb == 0 {
            self.dirty = true;
        }
    }

    fn clear_rect(&self, fbw: u32, fbh: u32) -> [u32; 4] {
        let mut r = [0i64, 0, fbw as i64, fbh as i64];
        if self.caps.contains(&gl::SCISSOR_TEST) {
            let s = self.scissor;
            r[0] = r[0].max(s[0] as i64);
            r[1] = r[1].max(s[1] as i64);
            r[2] = r[2].min(s[0] as i64 + s[2] as i64);
            r[3] = r[3].min(s[1] as i64 + s[3] as i64);
        }
        [
            r[0].max(0) as u32,
            r[1].max(0) as u32,
            r[2].max(0) as u32,
            r[3].max(0) as u32,
        ]
    }

    fn clear_buffer(&mut self, op: Op, a: &A) {
        let (buf, di) = (a.u(0), a.i(1));
        if self.fb_status(self.draw_fb) != gl::FRAMEBUFFER_COMPLETE {
            self.err(gl::INVALID_FRAMEBUFFER_OPERATION);
            return;
        }
        let (fbw, fbh) = self.fb_size(self.draw_fb);
        let rect = self.clear_rect(fbw, fbh);
        let vals: Vec<f64> = (2..a.len()).map(|i| a.n(i)).collect();
        match buf {
            gl::COLOR => {
                if op == Op::clearBufferfi {
                    self.err(gl::INVALID_ENUM);
                    return;
                }
                if di < 0 || di as u32 >= MAX_COLOR_ATTACHMENTS {
                    self.err(gl::INVALID_VALUE);
                    return;
                }
                if vals.len() < 4 {
                    self.err(gl::INVALID_VALUE);
                    return;
                }
                let mut images = self.take_draw_images();
                let mut bad = false;
                if let Some(Some((_, img, layer))) = images.colors.get_mut(di as usize) {
                    let store = fmt_info(img.fmt).map(|i| i.store);
                    let (base, ok) = match op {
                        Op::clearBufferfv => {
                            (Base::Float, !matches!(store, Some(Store::I32 | Store::U32)))
                        }
                        Op::clearBufferiv => (Base::Int, store == Some(Store::I32)),
                        _ => (Base::Uint, store == Some(Store::U32)),
                    };
                    if !ok {
                        bad = true;
                    } else {
                        let bits: [u32; 4] = match base {
                            Base::Float => [0, 1, 2, 3].map(|k| (vals[k] as f32).to_bits()),
                            Base::Int => [0, 1, 2, 3].map(|k| to_i32(vals[k]) as u32),
                            _ => [0, 1, 2, 3].map(|k| to_u32(vals[k])),
                        };
                        fill_color(img, *layer, rect, |_| bits, base, self.color_mask);
                    }
                }
                self.restore_draw_images(images);
                if bad {
                    self.err(gl::INVALID_OPERATION);
                }
            }
            gl::DEPTH | gl::STENCIL | gl::DEPTH_STENCIL => {
                let ok = match buf {
                    gl::DEPTH => op == Op::clearBufferfv,
                    gl::STENCIL => op == Op::clearBufferiv,
                    _ => op == Op::clearBufferfi,
                };
                if !ok {
                    self.err(gl::INVALID_ENUM);
                    return;
                }
                if di != 0 || vals.is_empty() {
                    self.err(gl::INVALID_VALUE);
                    return;
                }
                let mut images = self.take_draw_images();
                if let Some((_, img, layer)) = images.ds.as_mut() {
                    let wm = (self.stencil[0].writemask & 0xff) as u8;
                    let (d, s) = match buf {
                        gl::DEPTH => (
                            if self.depth_mask {
                                Some(vals[0] as f32)
                            } else {
                                None
                            },
                            None,
                        ),
                        gl::STENCIL => (None, Some((to_i32(vals[0]) as u8, wm))),
                        _ => (
                            if self.depth_mask {
                                Some(vals[0] as f32)
                            } else {
                                None
                            },
                            Some((to_i32(vals.get(1).copied().unwrap_or(0.0)) as u8, wm)),
                        ),
                    };
                    fill_ds(img, *layer, rect, d, s);
                }
                self.restore_draw_images(images);
            }
            _ => {
                self.err(gl::INVALID_ENUM);
                return;
            }
        }
        if self.draw_fb == 0 {
            self.dirty = true;
        }
    }

    // ------------------------------------------------------------ leitura

    fn read_pixels(&mut self, a: &A) -> Ret {
        // (x, y, w, h, format, type, tipoDaVista, bytesDisponíveis | -offset no PBO)
        let (x, y, w, h, format, ty) = (a.i(0), a.i(1), a.i(2), a.i(3), a.u(4), a.u(5));
        let view_kind = a.u(6);
        let avail = a.l(7);
        let w2 = self.webgl2();
        if w < 0 || h < 0 {
            self.err(gl::INVALID_VALUE);
            return Ret::Null;
        }
        if self.read_fb == 0 {
            self.touch_default();
        }
        let (img, layer) = match self.read_image() {
            Ok(v) => v,
            Err(e) => {
                self.err(e);
                return Ret::Null;
            }
        };
        let info = fmt_info(img.fmt).unwrap();
        let (std_fmt, std_ty) = match info.store {
            Store::I32 => (gl::RGBA_INTEGER, gl::INT),
            Store::U32 => (gl::RGBA_INTEGER, gl::UNSIGNED_INT),
            Store::F32 => (gl::RGBA, gl::FLOAT),
            _ => (gl::RGBA, gl::UNSIGNED_BYTE),
        };
        let fmt_ok = matches!(format, gl::RGBA | gl::RGB | gl::ALPHA)
            || (w2
                && matches!(
                    format,
                    gl::RED
                        | gl::RG
                        | gl::RED_INTEGER
                        | gl::RG_INTEGER
                        | gl::RGB_INTEGER
                        | gl::RGBA_INTEGER
                        | gl::LUMINANCE
                        | gl::LUMINANCE_ALPHA
                ));
        let ty_ok = matches!(
            ty,
            gl::UNSIGNED_BYTE
                | gl::UNSIGNED_SHORT_5_6_5
                | gl::UNSIGNED_SHORT_4_4_4_4
                | gl::UNSIGNED_SHORT_5_5_5_1
                | gl::FLOAT
        ) || (w2
            && matches!(
                ty,
                gl::BYTE
                    | gl::SHORT
                    | gl::UNSIGNED_SHORT
                    | gl::INT
                    | gl::UNSIGNED_INT
                    | gl::HALF_FLOAT
                    | gl::UNSIGNED_INT_2_10_10_10_REV
                    | gl::UNSIGNED_INT_10F_11F_11F_REV
                    | gl::UNSIGNED_INT_5_9_9_9_REV
            ))
            || (!w2 && ty == gl::HALF_FLOAT_OES && self.ext("OES_texture_half_float"));
        if !fmt_ok || !ty_ok {
            self.err(gl::INVALID_ENUM);
            return Ret::Null;
        }
        // Só a combinação padrão e a de implementação (RGBA/UNSIGNED_BYTE) são aceitas.
        let impl_ok = (format, ty) == (std_fmt, std_ty)
            || ((format, ty) == (gl::RGBA, gl::UNSIGNED_BYTE) && matches!(info.store, Store::U8));
        if !impl_ok {
            self.err(gl::INVALID_OPERATION);
            return Ret::Null;
        }
        // Tipo da vista: Uint8Array p/ UNSIGNED_BYTE, Float32Array p/ FLOAT ...
        let want_view = match ty {
            gl::UNSIGNED_BYTE => 2,
            gl::FLOAT => 8,
            gl::INT => 6,
            gl::UNSIGNED_INT => 7,
            gl::UNSIGNED_SHORT_5_6_5
            | gl::UNSIGNED_SHORT_4_4_4_4
            | gl::UNSIGNED_SHORT_5_5_5_1
            | gl::UNSIGNED_SHORT
            | gl::HALF_FLOAT
            | gl::HALF_FLOAT_OES => 5,
            _ => 0,
        };
        let pbo = self.pack_buffer != 0;
        if !pbo && view_kind != want_view && !(view_kind == 3 && want_view == 2) {
            self.err(gl::INVALID_OPERATION);
            return Ret::Null;
        }
        let bpp = tex::pixel_bytes(format, ty).unwrap_or(4) as usize;
        let row_px = if self.pack_row_length > 0 {
            self.pack_row_length as usize
        } else {
            w as usize
        };
        let al = self.pack_alignment as usize;
        let stride = (row_px * bpp).div_ceil(al) * al;
        let skip = self.pack_skip_rows as usize * stride + self.pack_skip_pixels as usize * bpp;
        let need = if w == 0 || h == 0 {
            0
        } else {
            skip + (h as usize - 1) * stride + w as usize * bpp
        };
        if pbo {
            let off = (-avail).max(0) as usize;
            let blen = self
                .buffers
                .get(&self.pack_buffer)
                .map_or(0, |b| b.data.len());
            if off + need > blen {
                self.err(gl::INVALID_OPERATION);
                return Ret::Null;
            }
        } else if (avail as usize) < need {
            self.err(gl::INVALID_OPERATION);
            return Ret::Null;
        }
        // Monta a saída; pixels fora do framebuffer ficam como estavam (zero aqui;
        // o lado JS só copia as linhas/colunas válidas).
        let mut out = vec![0u8; need];
        let mut valid = vec![false; (w.max(0) * h.max(0)) as usize];
        let (iw, ih) = (img.w as i32, img.h as i32);
        let mut px_bytes = Vec::with_capacity(16);
        for yy in 0..h {
            let sy = y + yy;
            for xx in 0..w {
                let sx = x + xx;
                if sx < 0 || sy < 0 || sx >= iw || sy >= ih {
                    continue;
                }
                valid[(yy * w + xx) as usize] = true;
                let i = ((layer as usize * img.h as usize) + sy as usize) * img.w as usize
                    + sx as usize;
                let bits = img.texel_bits(i);
                px_bytes.clear();
                tex::pack_px(&mut px_bytes, bits, info.store, format, ty);
                let o = skip + yy as usize * stride + xx as usize * bpp;
                out[o..o + bpp].copy_from_slice(&px_bytes[..bpp]);
            }
        }
        if pbo {
            let off = (-avail).max(0) as usize;
            let b = self.buffers.get_mut(&self.pack_buffer).unwrap();
            for yy in 0..h as usize {
                for xx in 0..w as usize {
                    if valid[yy * w as usize + xx] {
                        let o = skip + yy * stride + xx * bpp;
                        b.data[off + o..off + o + bpp].copy_from_slice(&out[o..o + bpp]);
                    }
                }
            }
            return Ret::Void;
        }
        // Máscara de validade por byte (o JS preserva o resto).
        let mut mask = vec![0u8; need];
        for yy in 0..h as usize {
            for xx in 0..w as usize {
                if valid[yy * w as usize + xx] {
                    let o = skip + yy * stride + xx * bpp;
                    mask[o..o + bpp].iter_mut().for_each(|m| *m = 1);
                }
            }
        }
        if mask.iter().all(|m| *m == 1) {
            return Ret::Bytes(out);
        }
        Ret::Partial(out, mask)
    }

    // ------------------------------------------------------------ texturas

    fn tex_image(&mut self, op: Op, a: &A) {
        let w2 = self.webgl2();
        let is3d = matches!(op, Op::texImage3D | Op::texSubImage3D);
        let sub = matches!(op, Op::texSubImage2D | Op::texSubImage3D);
        // texImage2D: (target, level, ifmt, w, h, border, format, type, fonte, tipoDaVista)
        // texImage3D: (target, level, ifmt, w, h, d, border, format, type, fonte, tipoDaVista)
        // texSubImage2D: (target, level, x, y, w, h, format, type, fonte, tipoDaVista)
        // texSubImage3D: (target, level, x, y, z, w, h, d, format, type, fonte, tipoDaVista)
        let target = a.u(0);
        let level = a.i(1);
        let (x, y, z, w, h, d, border, ifmt, format, ty, src) = if !sub && !is3d {
            (
                0,
                0,
                0,
                a.i(3),
                a.i(4),
                1,
                a.i(5),
                a.u(2),
                a.u(6),
                a.u(7),
                8,
            )
        } else if !sub {
            (
                0,
                0,
                0,
                a.i(3),
                a.i(4),
                a.i(5),
                a.i(6),
                a.u(2),
                a.u(7),
                a.u(8),
                9,
            )
        } else if !is3d {
            (
                a.i(2),
                a.i(3),
                0,
                a.i(4),
                a.i(5),
                1,
                0,
                0,
                a.u(6),
                a.u(7),
                8,
            )
        } else {
            (
                a.i(2),
                a.i(3),
                a.i(4),
                a.i(5),
                a.i(6),
                a.i(7),
                0,
                0,
                a.u(8),
                a.u(9),
                10,
            )
        };
        let view_kind = a.u(src + 1);
        let target_ok = if is3d {
            w2 && (target == gl::TEXTURE_3D || target == gl::TEXTURE_2D_ARRAY)
        } else {
            target == gl::TEXTURE_2D || is_cube_face(target)
        };
        if !target_ok {
            self.err(gl::INVALID_ENUM);
            return;
        }
        let Some(tid) = self.tex_for_target(target) else {
            self.err(gl::INVALID_OPERATION);
            return;
        };
        let face = if is_cube_face(target) {
            (target - gl::TEXTURE_CUBE_MAP_POSITIVE_X) as usize
        } else {
            0
        };
        let dom = a.image(src).cloned();
        // Dimensões de uma fonte do DOM.
        let (w, h) = match (&dom, sub) {
            (Some(im), false) if !is3d => (im.w as i32, im.h as i32),
            (Some(im), true) if !is3d => (im.w as i32, im.h as i32),
            _ => (w, h),
        };
        let max = match target {
            gl::TEXTURE_3D => MAX_3D_SIZE,
            gl::TEXTURE_2D_ARRAY | gl::TEXTURE_2D => MAX_TEXTURE_SIZE,
            _ => MAX_CUBE_SIZE,
        };
        if level < 0 || level as u32 > log2_floor(max) {
            self.err(gl::INVALID_VALUE);
            return;
        }
        if w < 0 || h < 0 || d < 0 || x < 0 || y < 0 || z < 0 {
            self.err(gl::INVALID_VALUE);
            return;
        }
        let tex = &self.textures[&tid];
        if !sub {
            let lim = (max >> level) as i32;
            if w > lim
                || h > lim
                || (target == gl::TEXTURE_3D && d > lim)
                || (target == gl::TEXTURE_2D_ARRAY && d as u32 > MAX_LAYERS)
            {
                self.err(gl::INVALID_VALUE);
                return;
            }
            if is_cube_face(target) && w != h {
                self.err(gl::INVALID_VALUE);
                return;
            }
            if border != 0 {
                self.err(gl::INVALID_VALUE);
                return;
            }
            if tex.immutable {
                self.err(gl::INVALID_OPERATION);
                return;
            }
        }
        // Formato efetivo.
        let eff = if sub {
            let Some(img) = tex
                .faces
                .get(face)
                .and_then(|f| f.get(level as usize))
                .filter(|i| i.defined())
            else {
                self.err(gl::INVALID_OPERATION);
                return;
            };
            if x + w > img.w as i32 || y + h > img.h as i32 || z + d > img.d as i32 {
                self.err(gl::INVALID_VALUE);
                return;
            }
            let base_fmt = fmt_info(img.fmt).unwrap().base;
            match self.effective_format(if w2 { img.fmt } else { format }, format, ty) {
                Ok(f) => {
                    if !w2
                        && base_fmt != format
                        && !(format == gl::SRGB_ALPHA_EXT && base_fmt == gl::RGBA)
                        && !(format == gl::SRGB && base_fmt == gl::RGB)
                    {
                        self.err(gl::INVALID_OPERATION);
                        return;
                    }
                    let _ = f;
                    img.fmt
                }
                Err(e) => {
                    // WebGL 2: o formato pode ser sem tamanho mas compatível.
                    if w2 {
                        match self.effective_format(format, format, ty) {
                            Ok(_)
                                if fmt_info(img.fmt).map(|i| i.base) == Some(format)
                                    || format == gl::RGBA
                                    || format == gl::RGB =>
                            {
                                img.fmt
                            }
                            _ => {
                                self.err(e);
                                return;
                            }
                        }
                    } else {
                        self.err(e);
                        return;
                    }
                }
            }
        } else {
            match self.effective_format(ifmt, format, ty) {
                Ok(f) => f,
                Err(e) => {
                    self.err(e);
                    return;
                }
            }
        };
        let info = fmt_info(eff).unwrap();
        if matches!(info.store, Store::Depth | Store::DepthStencil) {
            // Texturas de profundidade: só 2D, nível 0 (WebGL 1) e sem dados de fonte do DOM.
            let ok = (target == gl::TEXTURE_2D || (w2 && target != gl::TEXTURE_3D))
                && (w2 || level == 0);
            if !ok || dom.is_some() || (!w2 && a.bytes(src).is_some()) {
                self.err(gl::INVALID_OPERATION);
                return;
            }
        }
        // Fonte dos dados.
        let unpack = self.unpack;
        let mut bytes: Option<Vec<u8>> = None;
        if self.unpack_buffer != 0 {
            if dom.is_some() || a.bytes(src).is_some() {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            let off = a.l(src).max(0) as usize;
            let need = tex::upload_size(w as u32, h as u32, d as u32, format, ty, &unpack)
                .unwrap_or(0) as usize;
            let b = &self.buffers[&self.unpack_buffer].data;
            if off + need > b.len() {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            bytes = Some(b[off..off + need].to_vec());
        } else if let Some(b) = a.bytes(src) {
            let want = match ty {
                gl::UNSIGNED_BYTE => &[2u32, 3][..],
                gl::BYTE => &[1],
                gl::UNSIGNED_SHORT
                | gl::UNSIGNED_SHORT_5_6_5
                | gl::UNSIGNED_SHORT_4_4_4_4
                | gl::UNSIGNED_SHORT_5_5_5_1
                | gl::HALF_FLOAT
                | gl::HALF_FLOAT_OES => &[5],
                gl::SHORT => &[4],
                gl::INT => &[6],
                gl::FLOAT => &[8],
                _ => &[7],
            };
            if !want.contains(&view_kind) {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            let need = tex::upload_size(w as u32, h as u32, d as u32, format, ty, &unpack)
                .unwrap_or(u64::MAX);
            if (b.len() as u64) < need {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            bytes = Some(b.to_vec());
        } else if dom.is_none() && sub {
            self.err(gl::INVALID_VALUE);
            return;
        }
        let tex = self.textures.get_mut(&tid).unwrap();
        let lvl = level as usize;
        if !sub {
            let faces = &mut tex.faces[face];
            if faces.len() <= lvl {
                faces.resize_with(lvl + 1, Image::default);
            }
            faces[lvl] = Image::new(w as u32, h as u32, d as u32, eff);
            // Profundidade inicial em zero (como o GL).
        }
        let img = &mut tex.faces[face][lvl];
        if let Some(im) = dom {
            tex::write_dom(img, x as u32, y as u32, z as u32, &im, format, ty, &unpack);
        } else if let Some(b) = bytes {
            tex::write_region(
                img, x as u32, y as u32, z as u32, w as u32, h as u32, d as u32, format, ty, &b,
                &unpack,
            );
        }
    }

    fn tex_storage(&mut self, op: Op, a: &A) {
        // (target, levels, ifmt, w, h[, d])
        let is3d = op == Op::texStorage3D;
        let (target, levels, ifmt, w, h) = (a.u(0), a.i(1), a.u(2), a.i(3), a.i(4));
        let d = if is3d { a.i(5) } else { 1 };
        let ok = if is3d {
            target == gl::TEXTURE_3D || target == gl::TEXTURE_2D_ARRAY
        } else {
            target == gl::TEXTURE_2D || target == gl::TEXTURE_CUBE_MAP
        };
        if !ok {
            self.err(gl::INVALID_ENUM);
            return;
        }
        let Some(tid) = self.tex_for_target(target) else {
            self.err(gl::INVALID_OPERATION);
            return;
        };
        let Some(info) = fmt_info(ifmt).filter(|i| {
            !(i.lum || i.alpha_only)
                && !matches!(
                    ifmt,
                    gl::RGBA | gl::RGB | gl::DEPTH_COMPONENT | gl::DEPTH_STENCIL
                )
        }) else {
            self.err(gl::INVALID_ENUM);
            return;
        };
        if levels < 1 || w < 1 || h < 1 || d < 1 {
            self.err(gl::INVALID_VALUE);
            return;
        }
        let maxdim = if target == gl::TEXTURE_3D {
            w.max(h).max(d)
        } else {
            w.max(h)
        } as u32;
        if levels as u32 > log2_floor(maxdim) + 1 {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        if target == gl::TEXTURE_CUBE_MAP && w != h {
            self.err(gl::INVALID_VALUE);
            return;
        }
        if target == gl::TEXTURE_3D && matches!(info.store, Store::Depth | Store::DepthStencil) {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        let tex = self.textures.get_mut(&tid).unwrap();
        if tex.immutable {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        for f in &mut tex.faces {
            f.clear();
            for l in 0..levels as u32 {
                let lw = (w as u32 >> l).max(1);
                let lh = (h as u32 >> l).max(1);
                let ld = if target == gl::TEXTURE_3D {
                    (d as u32 >> l).max(1)
                } else {
                    d as u32
                };
                f.push(Image::new(lw, lh, ld, ifmt));
            }
        }
        tex.immutable = true;
        tex.immutable_levels = levels as u32;
    }

    fn copy_tex(&mut self, op: Op, a: &A) {
        // copyTexImage2D: (target, level, ifmt, x, y, w, h, border)
        // copyTexSubImage2D: (target, level, xoff, yoff, x, y, w, h)
        // copyTexSubImage3D: (target, level, xoff, yoff, zoff, x, y, w, h)
        let target = a.u(0);
        let level = a.i(1);
        let (ifmt, xo, yo, zo, x, y, w, h, border) = match op {
            Op::copyTexImage2D => (a.u(2), 0, 0, 0, a.i(3), a.i(4), a.i(5), a.i(6), a.i(7)),
            Op::copyTexSubImage2D => (0, a.i(2), a.i(3), 0, a.i(4), a.i(5), a.i(6), a.i(7), 0),
            _ => (0, a.i(2), a.i(3), a.i(4), a.i(5), a.i(6), a.i(7), a.i(8), 0),
        };
        let ok = if op == Op::copyTexSubImage3D {
            target == gl::TEXTURE_3D || target == gl::TEXTURE_2D_ARRAY
        } else {
            target == gl::TEXTURE_2D || is_cube_face(target)
        };
        if !ok {
            self.err(gl::INVALID_ENUM);
            return;
        }
        let Some(tid) = self.tex_for_target(target) else {
            self.err(gl::INVALID_OPERATION);
            return;
        };
        if level < 0 || w < 0 || h < 0 || border != 0 || xo < 0 || yo < 0 || zo < 0 {
            self.err(gl::INVALID_VALUE);
            return;
        }
        if self.read_fb == 0 {
            self.touch_default();
        }
        let face = if is_cube_face(target) {
            (target - gl::TEXTURE_CUBE_MAP_POSITIVE_X) as usize
        } else {
            0
        };
        let (src, layer) = match self.read_image() {
            Ok(v) => v,
            Err(e) => {
                self.err(e);
                return;
            }
        };
        let src_info = fmt_info(src.fmt).unwrap();
        // Copia os texels (como float/bits) do retângulo.
        let mut texels = vec![[0u32; 4]; (w.max(0) * h.max(0)) as usize];
        let mut inside = vec![false; texels.len()];
        for yy in 0..h {
            for xx in 0..w {
                let (sx, sy) = (x + xx, y + yy);
                if sx >= 0 && sy >= 0 && sx < src.w as i32 && sy < src.h as i32 {
                    let i = ((layer as usize * src.h as usize) + sy as usize) * src.w as usize
                        + sx as usize;
                    texels[(yy * w + xx) as usize] = src.texel_bits(i);
                    inside[(yy * w + xx) as usize] = true;
                }
            }
        }
        let src_store = src_info.store;
        let tex = self.textures.get_mut(&tid).unwrap();
        if op == Op::copyTexImage2D {
            if tex.immutable {
                self.err(gl::INVALID_OPERATION);
                return;
            }
            let eff = match ifmt {
                gl::RGBA | gl::RGB | gl::LUMINANCE | gl::LUMINANCE_ALPHA | gl::ALPHA => {
                    match ifmt {
                        gl::RGBA => gl::RGBA8,
                        gl::RGB => gl::RGB8,
                        f => f,
                    }
                }
                f if fmt_info(f).is_some() && self.version >= 2 => f,
                _ => {
                    self.errors.push(gl::INVALID_ENUM);
                    return;
                }
            };
            if (ifmt == gl::RGBA || ifmt == gl::ALPHA || ifmt == gl::LUMINANCE_ALPHA)
                && src_info.comps < 4
            {
                self.errors.push(gl::INVALID_OPERATION);
                return;
            }
            if is_cube_face(target) && w != h {
                self.errors.push(gl::INVALID_VALUE);
                return;
            }
            let faces = &mut tex.faces[face];
            if faces.len() <= level as usize {
                faces.resize_with(level as usize + 1, Image::default);
            }
            faces[level as usize] = Image::new(w as u32, h as u32, 1, eff);
        }
        let Some(img) = tex
            .faces
            .get_mut(face)
            .and_then(|f| f.get_mut(level as usize))
            .filter(|i| i.defined())
        else {
            self.errors.push(gl::INVALID_OPERATION);
            return;
        };
        if xo + w > img.w as i32 || yo + h > img.h as i32 || zo >= img.d as i32 {
            self.errors.push(gl::INVALID_VALUE);
            return;
        }
        let dst_store = fmt_info(img.fmt).unwrap().store;
        if (dst_store == Store::I32) != (src_store == Store::I32)
            || (dst_store == Store::U32) != (src_store == Store::U32)
        {
            self.errors.push(gl::INVALID_OPERATION);
            return;
        }
        let mut buf = Vec::with_capacity(texels.len() * 16);
        for t in &texels {
            for c in t {
                buf.extend_from_slice(&c.to_le_bytes());
            }
        }
        let (fmt, ty) = match dst_store {
            Store::I32 => (gl::RGBA_INTEGER, gl::INT),
            Store::U32 => (gl::RGBA_INTEGER, gl::UNSIGNED_INT),
            _ => (gl::RGBA, gl::FLOAT),
        };
        // Texels de fonte U8 viraram bits de float em `texel_bits`.
        let unpack = Unpack {
            alignment: 1,
            ..Unpack::default()
        };
        // Escreve só as posições de dentro (fora: indefinido; WebGL pede zero).
        for (k, ok) in inside.iter().enumerate() {
            if !ok {
                buf[k * 16..k * 16 + 16].iter_mut().for_each(|b| *b = 0);
            }
        }
        tex::write_region(
            img, xo as u32, yo as u32, zo as u32, w as u32, h as u32, 1, fmt, ty, &buf, &unpack,
        );
    }

    fn generate_mipmap(&mut self, target: u32) {
        let w2 = self.webgl2();
        let ok = target == gl::TEXTURE_2D
            || target == gl::TEXTURE_CUBE_MAP
            || (w2 && (target == gl::TEXTURE_3D || target == gl::TEXTURE_2D_ARRAY));
        if !ok {
            self.err(gl::INVALID_ENUM);
            return;
        }
        let Some(tid) = self.tex_for_target(target) else {
            self.err(gl::INVALID_OPERATION);
            return;
        };
        let renderable_ok = {
            let tex = &self.textures[&tid];
            let base = tex.base_level as usize;
            match tex
                .faces
                .first()
                .and_then(|f| f.get(base))
                .filter(|i| i.defined())
            {
                None => false,
                Some(b) => {
                    let info = fmt_info(b.fmt).unwrap();
                    let pow2 = is_pow2(b.w) && is_pow2(b.h);
                    let cube_ok = tex.faces.iter().all(|f| {
                        f.get(base)
                            .is_some_and(|i| i.w == b.w && i.h == b.h && i.fmt == b.fmt)
                    });
                    let fmt_ok = if w2 {
                        (self.color_renderable(b.fmt)
                            || matches!(
                                b.fmt,
                                gl::RGB8
                                    | gl::RGBA8
                                    | gl::RGB565
                                    | gl::RGBA4
                                    | gl::RGB5_A1
                                    | gl::LUMINANCE
                                    | gl::ALPHA
                                    | gl::LUMINANCE_ALPHA
                                    | gl::SRGB8_ALPHA8
                                    | gl::RGB16F
                                    | gl::RGBA16F
                                    | gl::R11F_G11F_B10F
                            ))
                            && info.filterable
                            && !matches!(
                                info.store,
                                Store::I32 | Store::U32 | Store::Depth | Store::DepthStencil
                            )
                    } else {
                        pow2 && !matches!(info.store, Store::Depth | Store::DepthStencil)
                            && !info.srgb
                    };
                    fmt_ok && cube_ok
                }
            }
        };
        if !renderable_ok {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        let tex = self.textures.get_mut(&tid).unwrap();
        let base = tex.base_level as usize;
        let is3d = target == gl::TEXTURE_3D;
        let immutable_levels = if tex.immutable {
            tex.immutable_levels as usize
        } else {
            usize::MAX
        };
        for f in &mut tex.faces {
            let b = &f[base];
            let levels = (log2_floor(if is3d {
                b.w.max(b.h).max(b.d)
            } else {
                b.w.max(b.h)
            }) as usize
                + base
                + 1)
            .min(immutable_levels)
            .min(tex.max_level as usize + 1);
            if f.len() < levels {
                f.resize_with(levels, Image::default);
            }
            for l in base + 1..levels {
                let prev = &f[l - 1];
                let next = downsample(prev, is3d);
                f[l] = next;
            }
        }
    }

    // ------------------------------------------------------------ framebuffers

    fn valid_attachment(&self, att: u32) -> bool {
        match att {
            gl::DEPTH_ATTACHMENT | gl::STENCIL_ATTACHMENT | gl::DEPTH_STENCIL_ATTACHMENT => true,
            gl::COLOR_ATTACHMENT0 => true,
            a if (gl::COLOR_ATTACHMENT0..gl::COLOR_ATTACHMENT0 + MAX_COLOR_ATTACHMENTS)
                .contains(&a) =>
            {
                self.webgl2() || self.ext("WEBGL_draw_buffers")
            }
            _ => false,
        }
    }

    fn attach(&mut self, fid: u32, att: u32, v: Option<Att>) {
        let fb = self.framebuffers.get_mut(&fid).unwrap();
        let points: Vec<u32> = if att == gl::DEPTH_STENCIL_ATTACHMENT && self.version >= 2 {
            vec![gl::DEPTH_ATTACHMENT, gl::STENCIL_ATTACHMENT]
        } else {
            vec![att]
        };
        // WebGL 1: DEPTH, STENCIL e DEPTH_STENCIL são exclusivos entre si.
        if self.version < 2
            && matches!(
                att,
                gl::DEPTH_ATTACHMENT | gl::STENCIL_ATTACHMENT | gl::DEPTH_STENCIL_ATTACHMENT
            )
            && v.is_some()
        {
            // Mantém os outros (o estado incompleto é reportado em checkFramebufferStatus).
        }
        for p in points {
            match v {
                Some(a) => {
                    fb.att.insert(p, a);
                }
                None => {
                    fb.att.remove(&p);
                }
            }
        }
        self.collect_garbage();
    }

    fn fb_texture(&mut self, op: Op, a: &A) {
        let w2 = self.webgl2();
        let (t, att) = (a.u(0), a.u(1));
        let Some(fid) = self.fb_target(t) else {
            self.err(gl::INVALID_ENUM);
            return;
        };
        if !self.valid_attachment(att) {
            self.err(gl::INVALID_ENUM);
            return;
        }
        let (textarget, id, level, layer) = if op == Op::framebufferTexture2D {
            (a.u(2), a.u(3), a.i(4), 0)
        } else {
            (0, a.u(2), a.i(3), a.i(4))
        };
        if op == Op::framebufferTexture2D
            && !(textarget == gl::TEXTURE_2D || is_cube_face(textarget))
        {
            self.err(gl::INVALID_ENUM);
            return;
        }
        if fid == 0 {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        if id == 0 {
            self.attach(fid, att, None);
            return;
        }
        let Some(tex) = self.textures.get(&id).filter(|t| !t.deleted) else {
            self.err(gl::INVALID_OPERATION);
            return;
        };
        if level < 0 || layer < 0 {
            self.err(gl::INVALID_VALUE);
            return;
        }
        if !w2 && level != 0 && !self.ext("OES_fbo_render_mipmap") {
            self.err(gl::INVALID_VALUE);
            return;
        }
        let (face, ok) = if op == Op::framebufferTexture2D {
            let want = if is_cube_face(textarget) {
                gl::TEXTURE_CUBE_MAP
            } else {
                gl::TEXTURE_2D
            };
            (
                if is_cube_face(textarget) {
                    textarget - gl::TEXTURE_CUBE_MAP_POSITIVE_X
                } else {
                    0
                },
                tex.target == want,
            )
        } else {
            (
                0,
                tex.target == gl::TEXTURE_3D || tex.target == gl::TEXTURE_2D_ARRAY,
            )
        };
        if !ok {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        let max = if tex.target == gl::TEXTURE_3D {
            MAX_3D_SIZE
        } else {
            MAX_TEXTURE_SIZE
        };
        if level as u32 > log2_floor(max)
            || (op == Op::framebufferTextureLayer
                && layer as u32
                    >= if tex.target == gl::TEXTURE_3D {
                        MAX_3D_SIZE
                    } else {
                        MAX_LAYERS
                    })
        {
            self.err(gl::INVALID_VALUE);
            return;
        }
        self.attach(
            fid,
            att,
            Some(Att::Tex {
                id,
                face,
                level: level as u32,
                layer: layer as u32,
            }),
        );
    }

    fn fb_att_param(&mut self, t: u32, att: u32, p: u32) -> Ret {
        let w2 = self.webgl2();
        let Some(fid) = self.fb_target(t) else {
            self.err(gl::INVALID_ENUM);
            return Ret::Null;
        };
        if fid == 0 {
            if !w2 {
                self.err(gl::INVALID_OPERATION);
                return Ret::Null;
            }
            // Framebuffer padrão (WebGL 2).
            let (img, ok) = match att {
                gl::BACK => (&self.color, true),
                gl::DEPTH | gl::STENCIL => (&self.depth_stencil, self.depth_stencil.defined()),
                _ => {
                    self.err(gl::INVALID_ENUM);
                    return Ret::Null;
                }
            };
            let info = fmt_info(img.fmt);
            let bits = info.map_or([0; 6], |i| i.bits);
            return match p {
                gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => Ret::Num(if ok {
                    gl::FRAMEBUFFER_DEFAULT
                } else {
                    gl::NONE
                } as f64),
                gl::FRAMEBUFFER_ATTACHMENT_RED_SIZE => Ret::Num(bits[0] as f64),
                gl::FRAMEBUFFER_ATTACHMENT_GREEN_SIZE => Ret::Num(bits[1] as f64),
                gl::FRAMEBUFFER_ATTACHMENT_BLUE_SIZE => Ret::Num(bits[2] as f64),
                gl::FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE => Ret::Num(bits[3] as f64),
                gl::FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE => {
                    Ret::Num(if att == gl::DEPTH { bits[4] } else { 0 } as f64)
                }
                gl::FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE => {
                    Ret::Num(if att == gl::STENCIL { bits[5] } else { 0 } as f64)
                }
                gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE => {
                    Ret::Num(gl::UNSIGNED_NORMALIZED as f64)
                }
                gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING => Ret::Num(gl::LINEAR as f64),
                _ => {
                    self.err(gl::INVALID_ENUM);
                    Ret::Null
                }
            };
        }
        if !self.valid_attachment(att) {
            self.err(gl::INVALID_ENUM);
            return Ret::Null;
        }
        let fb = &self.framebuffers[&fid];
        let at = if att == gl::DEPTH_STENCIL_ATTACHMENT && w2 {
            let d = fb.att.get(&gl::DEPTH_ATTACHMENT);
            let s = fb.att.get(&gl::STENCIL_ATTACHMENT);
            if d != s {
                self.err(gl::INVALID_OPERATION);
                return Ret::Null;
            }
            d.copied()
        } else {
            fb.att.get(&att).copied()
        };
        let Some(at) = at else {
            return match p {
                gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => Ret::Num(gl::NONE as f64),
                gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME if w2 => Ret::Null,
                _ => {
                    self.err(if w2 {
                        gl::INVALID_OPERATION
                    } else {
                        gl::INVALID_ENUM
                    });
                    Ret::Null
                }
            };
        };
        let img = self.level_image(&at).cloned().unwrap_or_default();
        let info = fmt_info(img.fmt);
        let bits = info.map_or([0; 6], |i| i.bits);
        match p {
            gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => Ret::Num(match at {
                Att::Tex { .. } => gl::TEXTURE,
                Att::Rb(_) => gl::RENDERBUFFER,
            } as f64),
            gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME => Ret::Obj(match at {
                Att::Tex { id, .. } => id,
                Att::Rb(id) => id,
            }),
            gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL => match at {
                Att::Tex { level, .. } => Ret::Num(level as f64),
                _ => {
                    self.err(gl::INVALID_ENUM);
                    Ret::Null
                }
            },
            gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE => match at {
                Att::Tex { id, face, .. } => {
                    let cube = self
                        .textures
                        .get(&id)
                        .is_some_and(|t| t.target == gl::TEXTURE_CUBE_MAP);
                    Ret::Num(if cube {
                        gl::TEXTURE_CUBE_MAP_POSITIVE_X + face
                    } else {
                        0
                    } as f64)
                }
                _ => {
                    self.err(gl::INVALID_ENUM);
                    Ret::Null
                }
            },
            gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER if w2 => match at {
                Att::Tex { layer, .. } => Ret::Num(layer as f64),
                _ => {
                    self.err(gl::INVALID_ENUM);
                    Ret::Null
                }
            },
            gl::FRAMEBUFFER_ATTACHMENT_RED_SIZE if w2 => Ret::Num(bits[0] as f64),
            gl::FRAMEBUFFER_ATTACHMENT_GREEN_SIZE if w2 => Ret::Num(bits[1] as f64),
            gl::FRAMEBUFFER_ATTACHMENT_BLUE_SIZE if w2 => Ret::Num(bits[2] as f64),
            gl::FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE if w2 => Ret::Num(bits[3] as f64),
            gl::FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE if w2 => Ret::Num(bits[4] as f64),
            gl::FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE if w2 => Ret::Num(bits[5] as f64),
            gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE
                if w2
                    || self.ext("WEBGL_color_buffer_float")
                    || self.ext("EXT_color_buffer_half_float") =>
            {
                if att == gl::DEPTH_STENCIL_ATTACHMENT {
                    self.err(gl::INVALID_OPERATION);
                    return Ret::Null;
                }
                Ret::Num(match info.map(|i| (i.store, i.snorm)) {
                    Some((Store::F32, false)) => gl::FLOAT,
                    Some((Store::F32, true)) => gl::SIGNED_NORMALIZED,
                    Some((Store::I32, _)) => gl::INT,
                    Some((Store::U32, _)) => gl::UNSIGNED_INT,
                    Some((Store::Depth, _)) if img.fmt == gl::DEPTH_COMPONENT32F => gl::FLOAT,
                    _ => gl::UNSIGNED_NORMALIZED,
                } as f64)
            }
            gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING if w2 || self.ext("EXT_sRGB") => {
                Ret::Num(if info.is_some_and(|i| i.srgb) {
                    gl::SRGB
                } else {
                    gl::LINEAR
                } as f64)
            }
            _ => {
                self.err(gl::INVALID_ENUM);
                Ret::Null
            }
        }
    }

    fn blit(&mut self, a: &A) {
        let (sx0, sy0, sx1, sy1, dx0, dy0, dx1, dy1) = (
            a.i(0),
            a.i(1),
            a.i(2),
            a.i(3),
            a.i(4),
            a.i(5),
            a.i(6),
            a.i(7),
        );
        let (mask, filter) = (a.u(8), a.u(9));
        if mask & !(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT) != 0 {
            self.err(gl::INVALID_VALUE);
            return;
        }
        if filter != gl::NEAREST && filter != gl::LINEAR {
            self.err(gl::INVALID_ENUM);
            return;
        }
        if filter == gl::LINEAR && mask & (gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT) != 0 {
            self.err(gl::INVALID_OPERATION);
            return;
        }
        if self.fb_status(self.read_fb) != gl::FRAMEBUFFER_COMPLETE
            || self.fb_status(self.draw_fb) != gl::FRAMEBUFFER_COMPLETE
        {
            self.err(gl::INVALID_FRAMEBUFFER_OPERATION);
            return;
        }
        if self.read_fb == 0 {
            self.touch_default();
        }
        if self.draw_fb == 0 {
            self.touch_default();
        }
        // Fontes: cópias (a origem pode ser a mesma imagem do destino).
        let src_color = if mask & gl::COLOR_BUFFER_BIT != 0 {
            match self.read_image() {
                Ok((i, l)) => Some((i.clone(), l)),
                Err(_) => None,
            }
        } else {
            None
        };
        let src_ds = if mask & (gl::DEPTH_BUFFER_BIT | gl::STENCIL_BUFFER_BIT) != 0 {
            if self.read_fb == 0 {
                Some((self.depth_stencil.clone(), 0))
            } else {
                let fb = &self.framebuffers[&self.read_fb];
                self.ds_att(fb)
                    .and_then(|a| self.level_image(&a).cloned())
                    .map(|i| (i, 0))
            }
        } else {
            None
        };
        let mut images = self.take_draw_images();
        // Validação de formatos compatíveis.
        if let Some((s, _)) = &src_color {
            let ss = fmt_info(s.fmt).unwrap().store;
            for (_, d, _) in images.colors.iter().flatten() {
                let ds = fmt_info(d.fmt).unwrap().store;
                let int = |x: Store| matches!(x, Store::I32 | Store::U32);
                if int(ss) != int(ds) || (int(ss) && ss != ds) || (int(ss) && filter == gl::LINEAR)
                {
                    self.restore_draw_images(images);
                    self.err(gl::INVALID_OPERATION);
                    return;
                }
            }
        }
        if let (Some((s, _)), Some((_, d, _))) = (&src_ds, &images.ds) {
            if s.fmt != d.fmt {
                self.restore_draw_images(images);
                self.err(gl::INVALID_OPERATION);
                return;
            }
        }
        let rect = self.clear_rect(u32::MAX >> 1, u32::MAX >> 1);
        let scissor = if self.caps.contains(&gl::SCISSOR_TEST) {
            Some(rect)
        } else {
            None
        };
        let map = |dx: i32, dy: i32| -> (f32, f32) {
            let fx = (dx as f32 + 0.5 - dx0 as f32) / (dx1 - dx0) as f32;
            let fy = (dy as f32 + 0.5 - dy0 as f32) / (dy1 - dy0) as f32;
            (
                sx0 as f32 + fx * (sx1 - sx0) as f32,
                sy0 as f32 + fy * (sy1 - sy0) as f32,
            )
        };
        let (xa, xb) = (dx0.min(dx1), dx0.max(dx1));
        let (ya, yb) = (dy0.min(dy1), dy0.max(dy1));
        let cm = self.color_mask;
        if let Some((src, sl)) = &src_color {
            for (_, dst, dl) in images.colors.iter_mut().flatten() {
                blit_image(
                    src,
                    *sl,
                    dst,
                    *dl,
                    (xa, ya, xb, yb),
                    scissor,
                    &map,
                    filter == gl::LINEAR,
                    |p, s, d| {
                        for k in 0..4 {
                            if cm[k] {
                                p[k] = s[k];
                            }
                        }
                        let _ = d;
                    },
                );
            }
        }
        if let (Some((src, sl)), Some((_, dst, dl))) = (&src_ds, images.ds.as_mut()) {
            let do_d = mask & gl::DEPTH_BUFFER_BIT != 0;
            let do_s = mask & gl::STENCIL_BUFFER_BIT != 0;
            blit_ds(
                src,
                *sl,
                dst,
                *dl,
                (xa, ya, xb, yb),
                scissor,
                &map,
                do_d,
                do_s,
            );
        }
        self.restore_draw_images(images);
        if self.draw_fb == 0 {
            self.dirty = true;
        }
    }

    // ------------------------------------------------------------ consultas

    fn get_indexed(&mut self, p: u32, i: u32) -> Ret {
        match p {
            gl::UNIFORM_BUFFER_BINDING | gl::UNIFORM_BUFFER_START | gl::UNIFORM_BUFFER_SIZE => {
                let Some(b) = self.ubo.get(i as usize).copied() else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                match p {
                    gl::UNIFORM_BUFFER_BINDING => {
                        if b.0 == 0 {
                            Ret::Null
                        } else {
                            Ret::Obj(b.0)
                        }
                    }
                    gl::UNIFORM_BUFFER_START => Ret::Num(b.1 as f64),
                    _ => Ret::Num(if b.2 == u64::MAX { 0.0 } else { b.2 as f64 }),
                }
            }
            gl::TRANSFORM_FEEDBACK_BUFFER_BINDING
            | gl::TRANSFORM_FEEDBACK_BUFFER_START
            | gl::TRANSFORM_FEEDBACK_BUFFER_SIZE => {
                let Some(b) = self.tf_ref().buffers.get(i as usize).copied() else {
                    self.err(gl::INVALID_VALUE);
                    return Ret::Null;
                };
                match p {
                    gl::TRANSFORM_FEEDBACK_BUFFER_BINDING => {
                        if b.0 == 0 {
                            Ret::Null
                        } else {
                            Ret::Obj(b.0)
                        }
                    }
                    gl::TRANSFORM_FEEDBACK_BUFFER_START => Ret::Num(b.1 as f64),
                    _ => Ret::Num(if b.2 == u64::MAX { 0.0 } else { b.2 as f64 }),
                }
            }
            _ => {
                self.err(gl::INVALID_ENUM);
                Ret::Null
            }
        }
    }

    fn get_parameter(&mut self, p: u32) -> Ret {
        let w2 = self.webgl2();
        let obj = |x: u32| if x == 0 { Ret::Null } else { Ret::Obj(x) };
        let unit = self.units[self.active_unit as usize];
        let (fbw, fbh) = self.fb_size(self.draw_fb);
        let _ = fbw;
        let draw_info = |s: &Self| -> [u8; 6] {
            if s.draw_fb == 0 {
                let mut b = fmt_info(s.color.fmt).map_or([0; 6], |i| i.bits);
                if let Some(i) = fmt_info(s.depth_stencil.fmt) {
                    b[4] = i.bits[4];
                    b[5] = i.bits[5];
                }
                return b;
            }
            let fb = &s.framebuffers[&s.draw_fb];
            let mut b = [0u8; 6];
            if let Some(i) = fb
                .att
                .get(&gl::COLOR_ATTACHMENT0)
                .and_then(|a| s.level_image(a))
                .and_then(|i| fmt_info(i.fmt))
            {
                b[..4].copy_from_slice(&i.bits[..4]);
            }
            if let Some(i) = s
                .ds_att(fb)
                .and_then(|a| s.level_image(&a))
                .and_then(|i| fmt_info(i.fmt))
            {
                b[4] = i.bits[4];
                b[5] = i.bits[5];
            }
            b
        };
        let _ = fbh;
        Ret::Num(match p {
            gl::ACTIVE_TEXTURE => (gl::TEXTURE0 + self.active_unit) as f64,
            gl::ALIASED_LINE_WIDTH_RANGE => return Ret::F32(vec![1.0, 1.0]),
            gl::ALIASED_POINT_SIZE_RANGE => return Ret::F32(vec![1.0, 1024.0]),
            gl::ALPHA_BITS => draw_info(self)[3] as f64,
            gl::RED_BITS => draw_info(self)[0] as f64,
            gl::GREEN_BITS => draw_info(self)[1] as f64,
            gl::BLUE_BITS => draw_info(self)[2] as f64,
            gl::DEPTH_BITS => draw_info(self)[4] as f64,
            gl::STENCIL_BITS => draw_info(self)[5] as f64,
            gl::ARRAY_BUFFER_BINDING => return obj(self.array_buffer),
            gl::ELEMENT_ARRAY_BUFFER_BINDING => return obj(self.vao_ref().element),
            gl::BLEND => return Ret::Bool(self.caps.contains(&gl::BLEND)),
            gl::BLEND_COLOR => return Ret::F32(self.blend.color.to_vec()),
            gl::BLEND_DST_ALPHA => self.blend.dst_a as f64,
            gl::BLEND_DST_RGB => self.blend.dst_rgb as f64,
            gl::BLEND_SRC_ALPHA => self.blend.src_a as f64,
            gl::BLEND_SRC_RGB => self.blend.src_rgb as f64,
            gl::BLEND_EQUATION_RGB => self.blend.eq_rgb as f64,
            gl::BLEND_EQUATION_ALPHA => self.blend.eq_a as f64,
            gl::COLOR_CLEAR_VALUE => return Ret::F32(self.clear_color.to_vec()),
            gl::COLOR_WRITEMASK => return Ret::Bools(self.color_mask.to_vec()),
            gl::COMPRESSED_TEXTURE_FORMATS => return Ret::U32(vec![]),
            gl::CULL_FACE => return Ret::Bool(self.caps.contains(&gl::CULL_FACE)),
            gl::CULL_FACE_MODE => self.cull_face as f64,
            gl::CURRENT_PROGRAM => return obj(self.program),
            gl::DEPTH_CLEAR_VALUE => self.clear_depth as f64,
            gl::DEPTH_FUNC => self.depth_func as f64,
            gl::DEPTH_RANGE => return Ret::F32(self.depth_range.to_vec()),
            gl::DEPTH_TEST => return Ret::Bool(self.caps.contains(&gl::DEPTH_TEST)),
            gl::DEPTH_WRITEMASK => return Ret::Bool(self.depth_mask),
            gl::DITHER => return Ret::Bool(self.caps.contains(&gl::DITHER)),
            gl::FRAMEBUFFER_BINDING => return obj(self.draw_fb),
            gl::FRONT_FACE => self.front_face as f64,
            gl::GENERATE_MIPMAP_HINT => self
                .hints
                .get(&gl::GENERATE_MIPMAP_HINT)
                .copied()
                .unwrap_or(gl::DONT_CARE) as f64,
            gl::FRAGMENT_SHADER_DERIVATIVE_HINT if w2 || self.ext("OES_standard_derivatives") => {
                self.hints.get(&p).copied().unwrap_or(gl::DONT_CARE) as f64
            }
            gl::IMPLEMENTATION_COLOR_READ_FORMAT => gl::RGBA as f64,
            gl::IMPLEMENTATION_COLOR_READ_TYPE => gl::UNSIGNED_BYTE as f64,
            gl::LINE_WIDTH => self.line_width as f64,
            gl::MAX_COMBINED_TEXTURE_IMAGE_UNITS => limits::MAX_COMBINED_TEXTURE_IMAGE_UNITS as f64,
            gl::MAX_CUBE_MAP_TEXTURE_SIZE => MAX_CUBE_SIZE as f64,
            gl::MAX_FRAGMENT_UNIFORM_VECTORS => limits::MAX_FRAGMENT_UNIFORM_VECTORS as f64,
            gl::MAX_RENDERBUFFER_SIZE => MAX_RENDERBUFFER_SIZE as f64,
            gl::MAX_TEXTURE_IMAGE_UNITS => limits::MAX_TEXTURE_IMAGE_UNITS as f64,
            gl::MAX_TEXTURE_SIZE => MAX_TEXTURE_SIZE as f64,
            gl::MAX_VARYING_VECTORS => limits::MAX_VARYING_VECTORS as f64,
            gl::MAX_VERTEX_ATTRIBS => limits::MAX_VERTEX_ATTRIBS as f64,
            gl::MAX_VERTEX_TEXTURE_IMAGE_UNITS => limits::MAX_VERTEX_TEXTURE_IMAGE_UNITS as f64,
            gl::MAX_VERTEX_UNIFORM_VECTORS => limits::MAX_VERTEX_UNIFORM_VECTORS as f64,
            gl::MAX_VIEWPORT_DIMS => return Ret::I32(vec![MAX_RENDERBUFFER_SIZE as i32; 2]),
            gl::PACK_ALIGNMENT => self.pack_alignment as f64,
            gl::POLYGON_OFFSET_FACTOR => self.polygon_offset.0 as f64,
            gl::POLYGON_OFFSET_FILL => {
                return Ret::Bool(self.caps.contains(&gl::POLYGON_OFFSET_FILL))
            }
            gl::POLYGON_OFFSET_UNITS => self.polygon_offset.1 as f64,
            gl::RENDERBUFFER_BINDING => return obj(self.renderbuffer),
            gl::RENDERER => return Ret::Str("Rush WebGL (CPU)".into()),
            gl::SAMPLE_ALPHA_TO_COVERAGE => {
                return Ret::Bool(self.caps.contains(&gl::SAMPLE_ALPHA_TO_COVERAGE))
            }
            gl::SAMPLE_BUFFERS => 0.0,
            gl::SAMPLE_COVERAGE => return Ret::Bool(self.caps.contains(&gl::SAMPLE_COVERAGE)),
            gl::SAMPLE_COVERAGE_INVERT => return Ret::Bool(self.sample_coverage.1),
            gl::SAMPLE_COVERAGE_VALUE => self.sample_coverage.0 as f64,
            gl::SAMPLES => 0.0,
            gl::SCISSOR_BOX => return Ret::I32(self.scissor.to_vec()),
            gl::SCISSOR_TEST => return Ret::Bool(self.caps.contains(&gl::SCISSOR_TEST)),
            gl::SHADING_LANGUAGE_VERSION => {
                return Ret::Str(
                    if w2 {
                        "WebGL GLSL ES 3.00 (Rush)"
                    } else {
                        "WebGL GLSL ES 1.0 (Rush)"
                    }
                    .into(),
                )
            }
            gl::STENCIL_BACK_FAIL => self.stencil[1].fail as f64,
            gl::STENCIL_BACK_FUNC => self.stencil[1].func as f64,
            gl::STENCIL_BACK_PASS_DEPTH_FAIL => self.stencil[1].zfail as f64,
            gl::STENCIL_BACK_PASS_DEPTH_PASS => self.stencil[1].zpass as f64,
            gl::STENCIL_BACK_REF => self.stencil[1].reference as f64,
            gl::STENCIL_BACK_VALUE_MASK => self.stencil[1].mask as f64,
            gl::STENCIL_BACK_WRITEMASK => self.stencil[1].writemask as f64,
            gl::STENCIL_CLEAR_VALUE => self.clear_stencil as f64,
            gl::STENCIL_FAIL => self.stencil[0].fail as f64,
            gl::STENCIL_FUNC => self.stencil[0].func as f64,
            gl::STENCIL_PASS_DEPTH_FAIL => self.stencil[0].zfail as f64,
            gl::STENCIL_PASS_DEPTH_PASS => self.stencil[0].zpass as f64,
            gl::STENCIL_REF => self.stencil[0].reference as f64,
            gl::STENCIL_TEST => return Ret::Bool(self.caps.contains(&gl::STENCIL_TEST)),
            gl::STENCIL_VALUE_MASK => self.stencil[0].mask as f64,
            gl::STENCIL_WRITEMASK => self.stencil[0].writemask as f64,
            gl::SUBPIXEL_BITS => 8.0,
            gl::TEXTURE_BINDING_2D => return obj(unit[0]),
            gl::TEXTURE_BINDING_CUBE_MAP => return obj(unit[1]),
            gl::UNPACK_ALIGNMENT => self.unpack.alignment as f64,
            gl::UNPACK_COLORSPACE_CONVERSION_WEBGL => self.unpack_colorspace as f64,
            gl::UNPACK_FLIP_Y_WEBGL => return Ret::Bool(self.unpack.flip_y),
            gl::UNPACK_PREMULTIPLY_ALPHA_WEBGL => return Ret::Bool(self.unpack.premultiply),
            gl::VENDOR => return Ret::Str("Rush".into()),
            gl::VERSION => {
                return Ret::Str(
                    if w2 {
                        "WebGL 2.0 (OpenGL ES 3.0 Rush)"
                    } else {
                        "WebGL 1.0 (OpenGL ES 2.0 Rush)"
                    }
                    .into(),
                )
            }
            gl::VIEWPORT => return Ret::I32(self.viewport.to_vec()),
            gl::UNMASKED_VENDOR_WEBGL if self.ext("WEBGL_debug_renderer_info") => {
                return Ret::Str("Rush".into())
            }
            gl::UNMASKED_RENDERER_WEBGL if self.ext("WEBGL_debug_renderer_info") => {
                return Ret::Str("Rush software rasterizer".into())
            }
            gl::MAX_TEXTURE_MAX_ANISOTROPY_EXT if self.ext("EXT_texture_filter_anisotropic") => {
                16.0
            }
            gl::VERTEX_ARRAY_BINDING if w2 || self.ext("OES_vertex_array_object") => {
                return obj(self.vao)
            }
            gl::MAX_COLOR_ATTACHMENTS if w2 || self.ext("WEBGL_draw_buffers") => {
                MAX_COLOR_ATTACHMENTS as f64
            }
            gl::MAX_DRAW_BUFFERS if w2 || self.ext("WEBGL_draw_buffers") => {
                limits::MAX_DRAW_BUFFERS as f64
            }
            x if (gl::DRAW_BUFFER0..gl::DRAW_BUFFER0 + 8).contains(&x)
                && (w2 || self.ext("WEBGL_draw_buffers")) =>
            {
                let i = (x - gl::DRAW_BUFFER0) as usize;
                if self.draw_fb == 0 {
                    if i == 0 {
                        self.default_draw_buffer as f64
                    } else {
                        gl::NONE as f64
                    }
                } else {
                    self.framebuffers[&self.draw_fb]
                        .draw_buffers
                        .get(i)
                        .copied()
                        .unwrap_or(gl::NONE) as f64
                }
            }
            _ if w2 => return self.get_parameter2(p),
            _ => {
                self.err(gl::INVALID_ENUM);
                return Ret::Null;
            }
        })
    }

    fn get_parameter2(&mut self, p: u32) -> Ret {
        let obj = |x: u32| if x == 0 { Ret::Null } else { Ret::Obj(x) };
        let unit = self.units[self.active_unit as usize];
        Ret::Num(match p {
            gl::COPY_READ_BUFFER_BINDING => return obj(self.copy_read),
            gl::COPY_WRITE_BUFFER_BINDING => return obj(self.copy_write),
            gl::DRAW_FRAMEBUFFER_BINDING => return obj(self.draw_fb),
            gl::READ_FRAMEBUFFER_BINDING => return obj(self.read_fb),
            gl::FRAGMENT_SHADER_DERIVATIVE_HINT => {
                self.hints.get(&p).copied().unwrap_or(gl::DONT_CARE) as f64
            }
            gl::MAX_3D_TEXTURE_SIZE => MAX_3D_SIZE as f64,
            gl::MAX_ARRAY_TEXTURE_LAYERS => MAX_LAYERS as f64,
            gl::MAX_CLIENT_WAIT_TIMEOUT_WEBGL => 0.0,
            gl::MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS => {
                (limits::MAX_FRAGMENT_UNIFORM_VECTORS * 4 + MAX_UNIFORM_BLOCK_SIZE / 4 * 12) as f64
            }
            gl::MAX_COMBINED_UNIFORM_BLOCKS => 24.0,
            gl::MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS => {
                (limits::MAX_VERTEX_UNIFORM_VECTORS * 4 + MAX_UNIFORM_BLOCK_SIZE / 4 * 12) as f64
            }
            gl::MAX_ELEMENT_INDEX => ((1u64 << 32) - 1) as f64,
            gl::MAX_ELEMENTS_INDICES => 1_048_576.0,
            gl::MAX_ELEMENTS_VERTICES => 1_048_576.0,
            gl::MAX_FRAGMENT_INPUT_COMPONENTS => (limits::MAX_FRAGMENT_INPUT_VECTORS * 4) as f64,
            gl::MAX_FRAGMENT_UNIFORM_BLOCKS => 12.0,
            gl::MAX_FRAGMENT_UNIFORM_COMPONENTS => {
                (limits::MAX_FRAGMENT_UNIFORM_VECTORS * 4) as f64
            }
            gl::MAX_PROGRAM_TEXEL_OFFSET => limits::MAX_PROGRAM_TEXEL_OFFSET as f64,
            gl::MIN_PROGRAM_TEXEL_OFFSET => limits::MIN_PROGRAM_TEXEL_OFFSET as f64,
            gl::MAX_SAMPLES => MAX_SAMPLES as f64,
            gl::MAX_SERVER_WAIT_TIMEOUT => 0.0,
            gl::MAX_TEXTURE_LOD_BIAS => 16.0,
            gl::MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS => 64.0,
            gl::MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS => MAX_TF_BUFFERS as f64,
            gl::MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS => 4.0,
            gl::MAX_UNIFORM_BLOCK_SIZE => MAX_UNIFORM_BLOCK_SIZE as f64,
            gl::MAX_UNIFORM_BUFFER_BINDINGS => MAX_UBO_BINDINGS as f64,
            gl::MAX_VARYING_COMPONENTS => (limits::MAX_VARYING_VECTORS * 4) as f64,
            gl::MAX_VERTEX_OUTPUT_COMPONENTS => (limits::MAX_VERTEX_OUTPUT_VECTORS * 4) as f64,
            gl::MAX_VERTEX_UNIFORM_BLOCKS => 12.0,
            gl::MAX_VERTEX_UNIFORM_COMPONENTS => (limits::MAX_VERTEX_UNIFORM_VECTORS * 4) as f64,
            gl::PACK_ROW_LENGTH => self.pack_row_length as f64,
            gl::PACK_SKIP_PIXELS => self.pack_skip_pixels as f64,
            gl::PACK_SKIP_ROWS => self.pack_skip_rows as f64,
            gl::PIXEL_PACK_BUFFER_BINDING => return obj(self.pack_buffer),
            gl::PIXEL_UNPACK_BUFFER_BINDING => return obj(self.unpack_buffer),
            gl::RASTERIZER_DISCARD => {
                return Ret::Bool(self.caps.contains(&gl::RASTERIZER_DISCARD))
            }
            gl::READ_BUFFER => {
                if self.read_fb == 0 {
                    self.default_read_buffer as f64
                } else {
                    self.framebuffers[&self.read_fb].read_buffer as f64
                }
            }
            gl::SAMPLER_BINDING => return obj(self.unit_samplers[self.active_unit as usize]),
            gl::TEXTURE_BINDING_2D_ARRAY => return obj(unit[3]),
            gl::TEXTURE_BINDING_3D => return obj(unit[2]),
            gl::TRANSFORM_FEEDBACK_ACTIVE => return Ret::Bool(self.tf_ref().active),
            gl::TRANSFORM_FEEDBACK_BINDING => return obj(self.tf),
            gl::TRANSFORM_FEEDBACK_BUFFER_BINDING => return obj(self.tf_buffer),
            gl::TRANSFORM_FEEDBACK_PAUSED => return Ret::Bool(self.tf_ref().paused),
            gl::UNIFORM_BUFFER_BINDING => return obj(self.uniform_buffer),
            gl::UNIFORM_BUFFER_OFFSET_ALIGNMENT => UBO_ALIGN as f64,
            gl::UNPACK_IMAGE_HEIGHT => self.unpack.image_height as f64,
            gl::UNPACK_ROW_LENGTH => self.unpack.row_length as f64,
            gl::UNPACK_SKIP_IMAGES => self.unpack.skip_images as f64,
            gl::UNPACK_SKIP_PIXELS => self.unpack.skip_pixels as f64,
            gl::UNPACK_SKIP_ROWS => self.unpack.skip_rows as f64,
            gl::VERTEX_ARRAY_BINDING => return obj(self.vao),
            _ => {
                self.err(gl::INVALID_ENUM);
                return Ret::Null;
            }
        })
    }
}

/// Imagens de desenho retiradas do contexto: (onde devolver, imagem, camada).
struct DrawImages {
    colors: Vec<Option<(Option<Att>, Image, u32)>>,
    hidden_default: Option<Image>,
    ds: Option<(Option<Att>, Image, u32)>,
}

/// Vistas mutáveis das imagens de desenho.
fn build_targets(images: &mut DrawImages, w: u32, h: u32) -> Targets<'_> {
    let colors = images
        .colors
        .iter_mut()
        .map(|c| {
            c.as_mut().map(|(_, img, layer)| {
                let info = fmt_info(img.fmt);
                let fmt = img.fmt;
                ColorTarget {
                    comps: info.map_or(4, |i| i.comps),
                    srgb: info.is_some_and(|i| i.srgb),
                    bits: info.map_or([8; 4], |i| [i.bits[0], i.bits[1], i.bits[2], i.bits[3]]),
                    fmt,
                    px: draw::layer_mut(img, *layer),
                }
            })
        })
        .collect();
    let depth = match images.ds.as_mut() {
        Some((_, img, layer)) if img.defined() => draw::layer_mut(img, *layer),
        _ => PxMut::None,
    };
    Targets {
        w,
        y0: 0,
        y1: h,
        colors,
        depth,
    }
}

fn set_sampler_param(
    p: &mut SamplerParams,
    name: u32,
    v: f64,
    w2: bool,
    aniso: bool,
) -> Result<(), u32> {
    let e = to_u32(v);
    match name {
        gl::TEXTURE_MAG_FILTER => {
            if e != gl::NEAREST && e != gl::LINEAR {
                return Err(gl::INVALID_ENUM);
            }
            p.mag = e;
        }
        gl::TEXTURE_MIN_FILTER => {
            if !matches!(
                e,
                gl::NEAREST
                    | gl::LINEAR
                    | gl::NEAREST_MIPMAP_NEAREST
                    | gl::LINEAR_MIPMAP_NEAREST
                    | gl::NEAREST_MIPMAP_LINEAR
                    | gl::LINEAR_MIPMAP_LINEAR
            ) {
                return Err(gl::INVALID_ENUM);
            }
            p.min = e;
        }
        gl::TEXTURE_WRAP_S | gl::TEXTURE_WRAP_T | gl::TEXTURE_WRAP_R => {
            if name == gl::TEXTURE_WRAP_R && !w2 {
                return Err(gl::INVALID_ENUM);
            }
            if !matches!(e, gl::REPEAT | gl::CLAMP_TO_EDGE | gl::MIRRORED_REPEAT) {
                return Err(gl::INVALID_ENUM);
            }
            match name {
                gl::TEXTURE_WRAP_S => p.wrap_s = e,
                gl::TEXTURE_WRAP_T => p.wrap_t = e,
                _ => p.wrap_r = e,
            }
        }
        gl::TEXTURE_MIN_LOD if w2 => p.min_lod = v as f32,
        gl::TEXTURE_MAX_LOD if w2 => p.max_lod = v as f32,
        gl::TEXTURE_COMPARE_MODE if w2 => {
            if e != gl::NONE && e != gl::COMPARE_REF_TO_TEXTURE {
                return Err(gl::INVALID_ENUM);
            }
            p.compare_mode = e;
        }
        gl::TEXTURE_COMPARE_FUNC if w2 => {
            if !(gl::NEVER..=gl::ALWAYS).contains(&e) {
                return Err(gl::INVALID_ENUM);
            }
            p.compare_func = e;
        }
        gl::TEXTURE_MAX_ANISOTROPY_EXT if aniso => {
            if v < 1.0 {
                return Err(gl::INVALID_VALUE);
            }
            p.max_aniso = (v as f32).min(16.0);
        }
        _ => return Err(gl::INVALID_ENUM),
    }
    Ok(())
}

fn get_sampler_param(p: &SamplerParams, name: u32, w2: bool, aniso: bool) -> Option<Ret> {
    Some(match name {
        gl::TEXTURE_MAG_FILTER => Ret::Num(p.mag as f64),
        gl::TEXTURE_MIN_FILTER => Ret::Num(p.min as f64),
        gl::TEXTURE_WRAP_S => Ret::Num(p.wrap_s as f64),
        gl::TEXTURE_WRAP_T => Ret::Num(p.wrap_t as f64),
        gl::TEXTURE_WRAP_R if w2 => Ret::Num(p.wrap_r as f64),
        gl::TEXTURE_MIN_LOD if w2 => Ret::Num(p.min_lod as f64),
        gl::TEXTURE_MAX_LOD if w2 => Ret::Num(p.max_lod as f64),
        gl::TEXTURE_COMPARE_MODE if w2 => Ret::Num(p.compare_mode as f64),
        gl::TEXTURE_COMPARE_FUNC if w2 => Ret::Num(p.compare_func as f64),
        gl::TEXTURE_MAX_ANISOTROPY_EXT if aniso => Ret::Num(p.max_aniso as f64),
        _ => return None,
    })
}

/// Primitiva em posições do `VsOut`.
#[derive(Clone, Copy, Debug)]
pub enum PrimIdx {
    Point(u32),
    Line(u32, u32),
    Tri(u32, u32, u32),
}

fn prim_count(mode: u32, n: u32) -> u32 {
    match mode {
        gl::POINTS => n,
        gl::LINES => n / 2,
        gl::LINE_STRIP => n.saturating_sub(1),
        gl::LINE_LOOP => {
            if n >= 2 {
                n
            } else {
                0
            }
        }
        gl::TRIANGLES => n / 3,
        _ => n.saturating_sub(2),
    }
}

/// Monta as primitivas (com reinício de primitiva em `u32::MAX`).
pub fn assemble(mode: u32, slots: &[u32]) -> Vec<PrimIdx> {
    let mut out = Vec::new();
    for seg in slots.split(|s| *s == u32::MAX) {
        let n = seg.len();
        match mode {
            gl::POINTS => out.extend(seg.iter().map(|&a| PrimIdx::Point(a))),
            gl::LINES => {
                for c in seg.chunks_exact(2) {
                    out.push(PrimIdx::Line(c[0], c[1]));
                }
            }
            gl::LINE_STRIP | gl::LINE_LOOP => {
                for i in 1..n {
                    out.push(PrimIdx::Line(seg[i - 1], seg[i]));
                }
                if mode == gl::LINE_LOOP && n >= 2 {
                    out.push(PrimIdx::Line(seg[n - 1], seg[0]));
                }
            }
            gl::TRIANGLES => {
                for c in seg.chunks_exact(3) {
                    out.push(PrimIdx::Tri(c[0], c[1], c[2]));
                }
            }
            gl::TRIANGLE_STRIP => {
                for i in 2..n {
                    if i % 2 == 0 {
                        out.push(PrimIdx::Tri(seg[i - 2], seg[i - 1], seg[i]));
                    } else {
                        out.push(PrimIdx::Tri(seg[i - 1], seg[i - 2], seg[i]));
                    }
                }
            }
            _ => {
                for i in 2..n {
                    out.push(PrimIdx::Tri(seg[0], seg[i - 1], seg[i]));
                }
            }
        }
    }
    out
}

fn capture_tf(
    vs: &draw::VsOut,
    prims: &[PrimIdx],
    _mode: u32,
    nvary: usize,
    _tf_mode: u32,
    vars: &[(String, u32, u32, u32, u32)],
    out: &mut Vec<f32>,
) {
    let total: usize = vars.iter().map(|v| v.4 as usize).sum();
    let base = 5 + nvary;
    let mut emit = |i: u32| {
        let v = vs.vert(i as usize);
        out.extend_from_slice(&v[base..base + total]);
    };
    for p in prims {
        match *p {
            PrimIdx::Point(a) => emit(a),
            PrimIdx::Line(a, b) => {
                emit(a);
                emit(b);
            }
            PrimIdx::Tri(a, b, c) => {
                emit(a);
                emit(b);
                emit(c);
            }
        }
    }
}

/// Preenche um retângulo de uma camada com uma cor (bits por componente,
/// interpretados conforme `base`). O valor final é calculado uma vez e as
/// linhas são preenchidas por fatia.
fn fill_color(
    img: &mut Image,
    layer: u32,
    r: [u32; 4],
    c: impl Fn(usize) -> [u32; 4],
    base: Base,
    mask: [bool; 4],
) {
    let Some(info) = fmt_info(img.fmt) else {
        return;
    };
    let (w, h) = (img.w, img.h);
    let x0 = r[0].min(w) as usize;
    let x1 = r[2].min(w) as usize;
    let y1 = r[3].min(h);
    if x0 >= x1 {
        return;
    }
    let a = (w * h * layer.min(img.d.saturating_sub(1))) as usize;
    let v = c(0);
    let mut fv = v.map(|b| match base {
        Base::Float => f32::from_bits(b),
        Base::Int => b as i32 as f32,
        _ => b as f32,
    });
    let comps = info.comps;
    if comps < 4 {
        fv[3] = 1.0;
    }
    if comps < 3 {
        fv[2] = 0.0;
    }
    if comps < 2 {
        fv[1] = 0.0;
    }
    let full = mask == [true; 4] || (comps < 4 && mask[..comps as usize].iter().all(|m| *m));
    // Fixa os componentes que a máscara não escreve (por pixel, raro).
    fn merge<T: Copy>(cur: &mut [T; 4], new: [T; 4], mask: [bool; 4], comps: u8) {
        for k in 0..comps.min(4) as usize {
            if mask[k] {
                cur[k] = new[k];
            }
        }
    }
    for y in r[1]..y1 {
        let row = a + (y * w) as usize;
        match &mut img.px {
            Pixels::U8(px) => {
                let mut f = fv.map(|x| if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) });
                if info.srgb {
                    for c in f.iter_mut().take(3) {
                        *c = if *c < 0.0031308 {
                            *c * 12.92
                        } else {
                            1.055 * c.powf(1.0 / 2.4) - 0.055
                        };
                    }
                }
                let q: [u8; 4] = std::array::from_fn(|k| {
                    let bits = info.bits[k];
                    if bits > 0 && bits < 8 {
                        let m = ((1u32 << bits) - 1) as f32;
                        ((f[k] * m).round() / m * 255.0).round() as u8
                    } else {
                        (f[k] * 255.0).round() as u8
                    }
                });
                let line = &mut px[row + x0..row + x1];
                if full {
                    line.fill(q);
                } else {
                    line.iter_mut().for_each(|p| merge(p, q, mask, comps));
                }
            }
            Pixels::F32(px) => {
                let line = &mut px[row + x0..row + x1];
                if full {
                    line.fill(fv);
                } else {
                    line.iter_mut().for_each(|p| merge(p, fv, mask, comps));
                }
            }
            Pixels::I32(px) => {
                let q = v.map(|x| x as i32);
                px[row + x0..row + x1]
                    .iter_mut()
                    .for_each(|p| merge(p, q, mask, comps));
            }
            Pixels::U32(px) => {
                px[row + x0..row + x1]
                    .iter_mut()
                    .for_each(|p| merge(p, v, mask, comps));
            }
            _ => return,
        }
    }
}

fn fill_ds(
    img: &mut Image,
    layer: u32,
    r: [u32; 4],
    depth: Option<f32>,
    stencil: Option<(u8, u8)>,
) {
    let (w, h) = (img.w, img.h);
    let x0 = r[0].min(w) as usize;
    let x1 = r[2].min(w) as usize;
    let y1 = r[3].min(h);
    if x0 >= x1 {
        return;
    }
    let a = (w * h) as usize * layer as usize;
    let depth = depth.map(|z| z.clamp(0.0, 1.0));
    let fill_s = |s: &mut [u8], v: u8, m: u8| {
        if m == 0xff {
            s.fill(v);
        } else {
            s.iter_mut().for_each(|x| *x = (*x & !m) | (v & m));
        }
    };
    for y in r[1]..y1 {
        let row = a + (y * w) as usize;
        let (lo, hi) = (row + x0, row + x1);
        match &mut img.px {
            Pixels::Depth(d) => {
                if let Some(z) = depth {
                    d[lo..hi].fill(z);
                }
            }
            Pixels::DepthStencil(d, s) => {
                if let Some(z) = depth {
                    d[lo..hi].fill(z);
                }
                if let Some((v, m)) = stencil {
                    fill_s(&mut s[lo..hi], v, m);
                }
            }
            Pixels::Stencil(s) => {
                if let Some((v, m)) = stencil {
                    fill_s(&mut s[lo..hi], v, m);
                }
            }
            _ => return,
        }
    }
}

/// Reduz um nível à metade (filtro de caixa).
fn downsample(prev: &Image, is3d: bool) -> Image {
    let nw = (prev.w / 2).max(1);
    let nh = (prev.h / 2).max(1);
    let nd = if is3d { (prev.d / 2).max(1) } else { prev.d };
    let mut out = Image::new(nw, nh, nd, prev.fmt);
    let mut buf: Vec<u8> = Vec::with_capacity((nw * nh * nd * 16) as usize);
    for z in 0..nd {
        for y in 0..nh {
            for x in 0..nw {
                let mut acc = [0f32; 4];
                let mut n = 0.0;
                let zs: &[u32] = if is3d { &[z * 2, z * 2 + 1] } else { &[z] };
                for &sz in zs {
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let sx = (x * 2 + dx).min(prev.w - 1);
                            let sy = (y * 2 + dy).min(prev.h - 1);
                            let sz = sz.min(prev.d - 1);
                            let i = ((sz * prev.h + sy) * prev.w + sx) as usize;
                            let t = prev.texel_f(i);
                            for k in 0..4 {
                                acc[k] += t[k];
                            }
                            n += 1.0;
                        }
                    }
                }
                for k in 0..4 {
                    buf.extend_from_slice(&(acc[k] / n).to_le_bytes());
                }
            }
        }
    }
    let u = Unpack {
        alignment: 1,
        ..Unpack::default()
    };
    tex::write_region(&mut out, 0, 0, 0, nw, nh, nd, gl::RGBA, gl::FLOAT, &buf, &u);
    out
}

#[allow(clippy::too_many_arguments)]
fn blit_image(
    src: &Image,
    sl: u32,
    dst: &mut Image,
    dl: u32,
    r: (i32, i32, i32, i32),
    scissor: Option<[u32; 4]>,
    map: &dyn Fn(i32, i32) -> (f32, f32),
    linear: bool,
    _f: impl Fn(&mut [u32; 4], [u32; 4], [u32; 4]),
) {
    let (x0, y0, x1, y1) = r;
    let mut buf = Vec::new();
    let w = (x1 - x0).max(0) as u32;
    let h = (y1 - y0).max(0) as u32;
    if w == 0 || h == 0 {
        return;
    }
    let sstore = fmt_info(src.fmt).unwrap().store;
    let mut inside = vec![false; (w * h) as usize];
    for y in y0..y1 {
        for x in x0..x1 {
            let k = ((y - y0) as u32 * w + (x - x0) as u32) as usize;
            let (sx, sy) = map(x, y);
            let within_dst = x >= 0 && y >= 0 && (x as u32) < dst.w && (y as u32) < dst.h;
            let sc_ok = scissor.map_or(true, |s| {
                (x as u32) >= s[0] && (x as u32) < s[2] && (y as u32) >= s[1] && (y as u32) < s[3]
            });
            let c: [u32; 4] =
                if sx >= 0.0 && sy >= 0.0 && (sx as u32) < src.w && (sy as u32) < src.h {
                    if within_dst && sc_ok {
                        inside[k] = true;
                    }
                    if linear {
                        let p = SamplerParams {
                            wrap_s: gl::CLAMP_TO_EDGE,
                            wrap_t: gl::CLAMP_TO_EDGE,
                            ..SamplerParams::default()
                        };
                        tex::sample_level(
                            src,
                            sx / src.w as f32,
                            sy / src.h as f32,
                            0.0,
                            true,
                            &p,
                            Some(sl as i32),
                            false,
                        )
                        .map(f32::to_bits)
                    } else {
                        let i = ((sl * src.h + sy as u32) * src.w + sx as u32) as usize;
                        src.texel_bits(i)
                    }
                } else {
                    [0; 4]
                };
            for v in c {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
    let (fmt, ty) = match sstore {
        Store::I32 => (gl::RGBA_INTEGER, gl::INT),
        Store::U32 => (gl::RGBA_INTEGER, gl::UNSIGNED_INT),
        _ => (gl::RGBA, gl::FLOAT),
    };
    // Escreve pixel a pixel (só os de dentro).
    let u = Unpack {
        alignment: 1,
        ..Unpack::default()
    };
    for y in 0..h {
        for x in 0..w {
            let k = (y * w + x) as usize;
            if !inside[k] {
                continue;
            }
            let (dx, dy) = ((x0 + x as i32) as u32, (y0 + y as i32) as u32);
            tex::write_region(
                dst,
                dx,
                dy,
                dl,
                1,
                1,
                1,
                fmt,
                ty,
                &buf[k * 16..k * 16 + 16],
                &u,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_ds(
    src: &Image,
    sl: u32,
    dst: &mut Image,
    dl: u32,
    r: (i32, i32, i32, i32),
    scissor: Option<[u32; 4]>,
    map: &dyn Fn(i32, i32) -> (f32, f32),
    do_d: bool,
    do_s: bool,
) {
    let (x0, y0, x1, y1) = r;
    let (dw, dh) = (dst.w, dst.h);
    for y in y0.max(0)..y1.min(dh as i32) {
        for x in x0.max(0)..x1.min(dw as i32) {
            if scissor.is_some_and(|s| {
                (x as u32) < s[0] || (x as u32) >= s[2] || (y as u32) < s[1] || (y as u32) >= s[3]
            }) {
                continue;
            }
            let (sx, sy) = map(x, y);
            if sx < 0.0 || sy < 0.0 || sx as u32 >= src.w || sy as u32 >= src.h {
                continue;
            }
            let si = ((sl * src.h + sy as u32) * src.w + sx as u32) as usize;
            let di = ((dl * dh + y as u32) * dw + x as u32) as usize;
            let (sd, ss) = match &src.px {
                Pixels::Depth(d) => (Some(d[si]), None),
                Pixels::DepthStencil(d, s) => (Some(d[si]), Some(s[si])),
                Pixels::Stencil(s) => (None, Some(s[si])),
                _ => (None, None),
            };
            match &mut dst.px {
                Pixels::Depth(d) => {
                    if let (true, Some(v)) = (do_d, sd) {
                        d[di] = v;
                    }
                }
                Pixels::DepthStencil(d, s) => {
                    if let (true, Some(v)) = (do_d, sd) {
                        d[di] = v;
                    }
                    if let (true, Some(v)) = (do_s, ss) {
                        s[di] = v;
                    }
                }
                Pixels::Stencil(s) => {
                    if let (true, Some(v)) = (do_s, ss) {
                        s[di] = v;
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(x: impl Into<f64>) -> Arg {
        Arg::Num(x.into())
    }

    fn obj(r: Ret) -> u32 {
        match r {
            Ret::Obj(i) => i,
            r => panic!("esperava objeto: {r:?}"),
        }
    }

    fn f32_bytes(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    fn program(c: &mut Context, vs: &str, fs: &str) -> u32 {
        let p = obj(c.call(Op::createProgram, &[]));
        for (ty, src) in [(gl::VERTEX_SHADER, vs), (gl::FRAGMENT_SHADER, fs)] {
            let s = obj(c.call(Op::createShader, &[n(ty)]));
            c.call(Op::shaderSource, &[n(s), Arg::Str(src.into())]);
            c.call(Op::compileShader, &[n(s)]);
            if let Ret::Str(log) = c.call(Op::getShaderInfoLog, &[n(s)]) {
                assert!(
                    matches!(
                        c.call(Op::getShaderParameter, &[n(s), n(gl::COMPILE_STATUS)]),
                        Ret::Bool(true)
                    ),
                    "{log}"
                );
            }
            c.call(Op::attachShader, &[n(p), n(s)]);
        }
        c.call(Op::linkProgram, &[n(p)]);
        if let Ret::Str(log) = c.call(Op::getProgramInfoLog, &[n(p)]) {
            assert!(log.is_empty(), "{log}");
        }
        c.call(Op::useProgram, &[n(p)]);
        p
    }

    fn read(c: &mut Context, x: i32, y: i32) -> [u8; 4] {
        match c.call(
            Op::readPixels,
            &[
                n(x),
                n(y),
                n(1),
                n(1),
                n(gl::RGBA),
                n(gl::UNSIGNED_BYTE),
                n(2),
                n(4),
            ],
        ) {
            Ret::Bytes(b) => [b[0], b[1], b[2], b[3]],
            r => panic!("readPixels: {r:?}"),
        }
    }

    #[test]
    fn clear_and_read() {
        let mut c = Context::new(1, Attrs::default(), 16, 16);
        c.call(Op::clearColor, &[n(1), n(0), n(0), n(1)]);
        c.call(Op::clear, &[n(gl::COLOR_BUFFER_BIT)]);
        assert_eq!(read(&mut c, 3, 3), [255, 0, 0, 255]);
        assert!(matches!(c.call(Op::getError, &[]), Ret::Num(x) if x == 0.0));
    }

    #[test]
    fn colored_triangle() {
        let mut c = Context::new(1, Attrs::default(), 64, 64);
        program(
            &mut c,
            "attribute vec2 p; attribute vec3 col; varying vec3 v; void main(){ v = col; gl_Position = vec4(p, 0.0, 1.0); }",
            "precision mediump float; varying vec3 v; void main(){ gl_FragColor = vec4(v, 1.0); }",
        );
        let b = obj(c.call(Op::createBuffer, &[]));
        c.call(Op::bindBuffer, &[n(gl::ARRAY_BUFFER), n(b)]);
        let data = [
            -1.0, -1.0, 1.0, 0.0, 0.0, 1.0, -1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0,
        ];
        c.call(
            Op::bufferData,
            &[
                n(gl::ARRAY_BUFFER),
                Arg::Bytes(f32_bytes(&data)),
                n(gl::STATIC_DRAW),
            ],
        );
        let p = 1; // programa criado primeiro
        let lp = match c.call(Op::getAttribLocation, &[n(p), Arg::Str("p".into())]) {
            Ret::Num(x) => x,
            _ => panic!(),
        };
        let lc = match c.call(Op::getAttribLocation, &[n(p), Arg::Str("col".into())]) {
            Ret::Num(x) => x,
            _ => panic!(),
        };
        c.call(
            Op::vertexAttribPointer,
            &[n(lp), n(2), n(gl::FLOAT), n(0), n(20), n(0)],
        );
        c.call(
            Op::vertexAttribPointer,
            &[n(lc), n(3), n(gl::FLOAT), n(0), n(20), n(8)],
        );
        c.call(Op::enableVertexAttribArray, &[n(lp)]);
        c.call(Op::enableVertexAttribArray, &[n(lc)]);
        c.call(Op::drawArrays, &[n(gl::TRIANGLES), n(0), n(3)]);
        assert!(matches!(c.call(Op::getError, &[]), Ret::Num(x) if x == 0.0));
        // Perto do canto inferior esquerdo: vermelho dominante.
        let bl = read(&mut c, 1, 1);
        assert!(bl[0] > 200 && bl[3] == 255, "{bl:?}");
        // Perto do topo: azul.
        let top = read(&mut c, 32, 61);
        assert!(top[2] > 200, "{top:?}");
        // Fora do triângulo: transparente.
        assert_eq!(read(&mut c, 2, 60), [0, 0, 0, 0]);
        // Apresentação: imagem ARGB com a linha 0 no topo.
        let (w, h, px) = c.present().unwrap();
        assert_eq!((w, h), (64, 64));
        assert_eq!(px[63 * 64 + 1] >> 24, 255);
    }

    #[test]
    fn textured_quad_with_depth() {
        let mut c = Context::new(2, Attrs::default(), 32, 32);
        program(
            &mut c,
            "#version 300 es\nin vec2 p; out vec2 uv; void main(){ uv = p * 0.5 + 0.5; gl_Position = vec4(p, 0.5, 1.0); }",
            "#version 300 es\nprecision highp float; uniform sampler2D t; in vec2 uv; out vec4 o; void main(){ o = texture(t, uv); }",
        );
        let tex = obj(c.call(Op::createTexture, &[]));
        c.call(Op::bindTexture, &[n(gl::TEXTURE_2D), n(tex)]);
        // 2x2: vermelho, verde / azul, branco
        let px: Vec<u8> = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        c.call(
            Op::texImage2D,
            &[
                n(gl::TEXTURE_2D),
                n(0),
                n(gl::RGBA8),
                n(2),
                n(2),
                n(0),
                n(gl::RGBA),
                n(gl::UNSIGNED_BYTE),
                Arg::Bytes(px),
                n(2),
            ],
        );
        c.call(
            Op::texParameter,
            &[n(gl::TEXTURE_2D), n(gl::TEXTURE_MIN_FILTER), n(gl::NEAREST)],
        );
        c.call(
            Op::texParameter,
            &[n(gl::TEXTURE_2D), n(gl::TEXTURE_MAG_FILTER), n(gl::NEAREST)],
        );
        let b = obj(c.call(Op::createBuffer, &[]));
        c.call(Op::bindBuffer, &[n(gl::ARRAY_BUFFER), n(b)]);
        let quad = [-1.0f32, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
        c.call(
            Op::bufferData,
            &[
                n(gl::ARRAY_BUFFER),
                Arg::Bytes(f32_bytes(&quad)),
                n(gl::STATIC_DRAW),
            ],
        );
        c.call(
            Op::vertexAttribPointer,
            &[n(0), n(2), n(gl::FLOAT), n(0), n(0), n(0)],
        );
        c.call(Op::enableVertexAttribArray, &[n(0)]);
        c.call(Op::enable, &[n(gl::DEPTH_TEST)]);
        c.call(Op::clear, &[n(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT)]);
        c.call(Op::drawArrays, &[n(gl::TRIANGLE_STRIP), n(0), n(4)]);
        assert!(matches!(c.call(Op::getError, &[]), Ret::Num(x) if x == 0.0));
        assert_eq!(read(&mut c, 2, 2), [255, 0, 0, 255]);
        assert_eq!(read(&mut c, 30, 2), [0, 255, 0, 255]);
        assert_eq!(read(&mut c, 2, 30), [0, 0, 255, 255]);
        assert_eq!(read(&mut c, 30, 30), [255, 255, 255, 255]);
        // Mesmo quad de novo com LESS: falha no teste de profundidade.
        c.call(Op::clearColor, &[n(0), n(0), n(0), n(0)]);
        c.call(Op::drawArrays, &[n(gl::TRIANGLE_STRIP), n(0), n(4)]);
        assert_eq!(read(&mut c, 2, 2), [255, 0, 0, 255]);
    }

    #[test]
    fn errors_and_params() {
        let mut c = Context::new(1, Attrs::default(), 8, 8);
        c.call(Op::bindBuffer, &[n(0x1234), n(0)]);
        assert!(matches!(c.call(Op::getError, &[]), Ret::Num(x) if x as u32 == gl::INVALID_ENUM));
        c.call(Op::drawArrays, &[n(gl::TRIANGLES), n(0), n(3)]);
        assert!(
            matches!(c.call(Op::getError, &[]), Ret::Num(x) if x as u32 == gl::INVALID_OPERATION)
        );
        assert!(matches!(c.call(Op::getParameter, &[n(gl::VENDOR)]), Ret::Str(s) if s == "Rush"));
        assert!(
            matches!(c.call(Op::getParameter, &[n(gl::MAX_TEXTURE_SIZE)]), Ret::Num(x) if x == 4096.0)
        );
        assert!(
            matches!(c.call(Op::getParameter, &[n(gl::VIEWPORT)]), Ret::I32(v) if v == [0, 0, 8, 8])
        );
    }

    #[test]
    fn framebuffer_and_elements() {
        let mut c = Context::new(1, Attrs::default(), 8, 8);
        c.call(
            Op::enableExtension,
            &[Arg::Str("OES_element_index_uint".into())],
        );
        program(
            &mut c,
            "attribute vec2 p; void main(){ gl_Position = vec4(p, 0.0, 1.0); gl_PointSize = 1.0; }",
            "precision mediump float; uniform vec4 col; void main(){ gl_FragColor = col; }",
        );
        let loc = match c.call(Op::getUniformLocation, &[n(1), Arg::Str("col".into())]) {
            Ret::Num(x) => x,
            r => panic!("{r:?}"),
        };
        c.call(
            Op::uniform,
            &[
                n(1),
                n(loc),
                n(0),
                n(1),
                n(4),
                n(0),
                n(0),
                n(0.0),
                n(1.0),
                n(0.0),
                n(1.0),
            ],
        );
        let tex = obj(c.call(Op::createTexture, &[]));
        c.call(Op::bindTexture, &[n(gl::TEXTURE_2D), n(tex)]);
        c.call(
            Op::texImage2D,
            &[
                n(gl::TEXTURE_2D),
                n(0),
                n(gl::RGBA),
                n(4),
                n(4),
                n(0),
                n(gl::RGBA),
                n(gl::UNSIGNED_BYTE),
                Arg::Null,
                n(0),
            ],
        );
        let fb = obj(c.call(Op::createFramebuffer, &[]));
        c.call(Op::bindFramebuffer, &[n(gl::FRAMEBUFFER), n(fb)]);
        c.call(
            Op::framebufferTexture2D,
            &[
                n(gl::FRAMEBUFFER),
                n(gl::COLOR_ATTACHMENT0),
                n(gl::TEXTURE_2D),
                n(tex),
                n(0),
            ],
        );
        assert!(
            matches!(c.call(Op::checkFramebufferStatus, &[n(gl::FRAMEBUFFER)]), Ret::Num(x) if x as u32 == gl::FRAMEBUFFER_COMPLETE)
        );
        c.call(Op::viewport, &[n(0), n(0), n(4), n(4)]);
        let b = obj(c.call(Op::createBuffer, &[]));
        c.call(Op::bindBuffer, &[n(gl::ARRAY_BUFFER), n(b)]);
        let quad = [-1.0f32, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0];
        c.call(
            Op::bufferData,
            &[
                n(gl::ARRAY_BUFFER),
                Arg::Bytes(f32_bytes(&quad)),
                n(gl::STATIC_DRAW),
            ],
        );
        let e = obj(c.call(Op::createBuffer, &[]));
        c.call(Op::bindBuffer, &[n(gl::ELEMENT_ARRAY_BUFFER), n(e)]);
        let idx: Vec<u8> = [0u32, 1, 2, 0, 2, 3]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        c.call(
            Op::bufferData,
            &[
                n(gl::ELEMENT_ARRAY_BUFFER),
                Arg::Bytes(idx),
                n(gl::STATIC_DRAW),
            ],
        );
        c.call(
            Op::vertexAttribPointer,
            &[n(0), n(2), n(gl::FLOAT), n(0), n(0), n(0)],
        );
        c.call(Op::enableVertexAttribArray, &[n(0)]);
        c.call(
            Op::drawElements,
            &[n(gl::TRIANGLES), n(6), n(gl::UNSIGNED_INT), n(0)],
        );
        assert!(matches!(c.call(Op::getError, &[]), Ret::Num(x) if x == 0.0));
        assert_eq!(read(&mut c, 0, 0), [0, 255, 0, 255]);
        assert_eq!(read(&mut c, 3, 3), [0, 255, 0, 255]);
        // Fora do framebuffer: só a máscara parcial.
        assert!(matches!(
            c.call(
                Op::readPixels,
                &[
                    n(3),
                    n(3),
                    n(2),
                    n(1),
                    n(gl::RGBA),
                    n(gl::UNSIGNED_BYTE),
                    n(2),
                    n(8)
                ]
            ),
            Ret::Partial(..)
        ));
        // A textura agora pode ser amostrada no framebuffer padrão.
        c.call(Op::bindFramebuffer, &[n(gl::FRAMEBUFFER), n(0)]);
        assert_eq!(read(&mut c, 0, 0), [0, 0, 0, 0]);
    }

    /// Medições do ADR 0013: `cargo test -p rush-webgl --release medir -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn medir() {
        use std::time::Instant;
        let t = Instant::now();
        let mut c = Context::new(2, Attrs::default(), 1280, 800);
        let init = t.elapsed();
        println!(
            "init 1280x800: {:.3} ms, memória {:.1} MiB",
            init.as_secs_f64() * 1e3,
            c.memory() as f64 / 1048576.0
        );
        program(
            &mut c,
            "#version 300 es\nin vec3 p; in vec2 t; uniform mat4 m; out vec2 uv; void main(){ uv = t; gl_Position = m * vec4(p, 1.0); }",
            "#version 300 es\nprecision highp float; uniform sampler2D s; in vec2 uv; out vec4 o; void main(){ o = texture(s, uv) * vec4(uv, 1.0, 1.0); }",
        );
        let tex = obj(c.call(Op::createTexture, &[]));
        c.call(Op::bindTexture, &[n(gl::TEXTURE_2D), n(tex)]);
        let px: Vec<u8> = (0..256 * 256 * 4).map(|i| (i * 7 % 255) as u8).collect();
        c.call(
            Op::texImage2D,
            &[
                n(gl::TEXTURE_2D),
                n(0),
                n(gl::RGBA8),
                n(256),
                n(256),
                n(0),
                n(gl::RGBA),
                n(gl::UNSIGNED_BYTE),
                Arg::Bytes(px),
                n(2),
            ],
        );
        c.call(Op::generateMipmap, &[n(gl::TEXTURE_2D)]);
        c.call(
            Op::texParameter,
            &[
                n(gl::TEXTURE_2D),
                n(gl::TEXTURE_MIN_FILTER),
                n(gl::LINEAR_MIPMAP_LINEAR),
            ],
        );
        // Grade de 64x64 quads (8192 triângulos) cobrindo a tela.
        let g = 64;
        let mut v = Vec::new();
        for j in 0..g {
            for i in 0..g {
                let (x0, y0) = (
                    i as f32 / g as f32 * 2.0 - 1.0,
                    j as f32 / g as f32 * 2.0 - 1.0,
                );
                let d = 2.0 / g as f32;
                for (x, y) in [
                    (x0, y0),
                    (x0 + d, y0),
                    (x0 + d, y0 + d),
                    (x0, y0),
                    (x0 + d, y0 + d),
                    (x0, y0 + d),
                ] {
                    v.extend_from_slice(&[x, y, 0.5, (x + 1.0) * 2.0, (y + 1.0) * 2.0]);
                }
            }
        }
        let b = obj(c.call(Op::createBuffer, &[]));
        c.call(Op::bindBuffer, &[n(gl::ARRAY_BUFFER), n(b)]);
        c.call(
            Op::bufferData,
            &[
                n(gl::ARRAY_BUFFER),
                Arg::Bytes(f32_bytes(&v)),
                n(gl::STATIC_DRAW),
            ],
        );
        c.call(
            Op::vertexAttribPointer,
            &[n(0), n(3), n(gl::FLOAT), n(0), n(20), n(0)],
        );
        c.call(
            Op::vertexAttribPointer,
            &[n(1), n(2), n(gl::FLOAT), n(0), n(20), n(12)],
        );
        c.call(Op::enableVertexAttribArray, &[n(0)]);
        c.call(Op::enableVertexAttribArray, &[n(1)]);
        let loc = match c.call(Op::getUniformLocation, &[n(1), Arg::Str("m".into())]) {
            Ret::Num(x) => x,
            r => panic!("{r:?}"),
        };
        let ident = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let mut args = vec![n(1), n(loc), n(3), n(4), n(4), n(1), n(0)];
        args.extend(ident.iter().map(|x| n(*x)));
        c.call(Op::uniform, &args);
        c.call(Op::enable, &[n(gl::DEPTH_TEST)]);
        let frames = 20;
        let t = Instant::now();
        for _ in 0..frames {
            c.call(Op::clear, &[n(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT)]);
            c.call(
                Op::drawArrays,
                &[n(gl::TRIANGLES), n(0), n((g * g * 6) as f64)],
            );
            c.present();
        }
        let per = t.elapsed().as_secs_f64() * 1e3 / frames as f64;
        println!(
            "quadro 1280x800, 8192 triângulos texturizados com mipmap, tela cheia: {per:.2} ms (memória {:.1} MiB)",
            c.memory() as f64 / 1048576.0
        );
        // Cubo pequeno (36 triângulos, ~15% da tela).
        let t = Instant::now();
        for _ in 0..frames {
            c.call(Op::clear, &[n(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT)]);
            c.call(Op::drawArrays, &[n(gl::TRIANGLES), n(0), n(36)]);
            c.present();
        }
        println!(
            "quadro 1280x800 com 12 quads: {:.2} ms",
            t.elapsed().as_secs_f64() * 1e3 / frames as f64
        );
        let t = Instant::now();
        for _ in 0..frames {
            c.call(Op::clear, &[n(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT)]);
        }
        println!(
            "clear cor+profundidade 1280x800: {:.2} ms",
            t.elapsed().as_secs_f64() * 1e3 / frames as f64
        );
        let t = Instant::now();
        for _ in 0..frames {
            c.dirty = true;
            c.present();
        }
        println!(
            "apresentação 1280x800: {:.2} ms",
            t.elapsed().as_secs_f64() * 1e3 / frames as f64
        );
        program(
            &mut c,
            "#version 300 es\nin vec3 p; in vec2 t; out vec2 uv; void main(){ uv = t; gl_Position = vec4(p, 1.0); }",
            "#version 300 es\nprecision highp float; in vec2 uv; out vec4 o; void main(){ o = vec4(uv, 0.5, 1.0); }",
        );
        let t = Instant::now();
        for _ in 0..frames {
            c.call(Op::clear, &[n(gl::COLOR_BUFFER_BIT | gl::DEPTH_BUFFER_BIT)]);
            c.call(
                Op::drawArrays,
                &[n(gl::TRIANGLES), n(0), n((g * g * 6) as f64)],
            );
        }
        println!(
            "8192 triângulos sem textura, tela cheia: {:.2} ms",
            t.elapsed().as_secs_f64() * 1e3 / frames as f64
        );
    }
}
