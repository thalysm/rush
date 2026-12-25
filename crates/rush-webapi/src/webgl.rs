//! Ponte JS ↔ `rush-webgl` (ADR 0013): contextos WebGL por `<canvas>`,
//! fila de comandos, fontes de imagem do DOM e apresentação na página.
//!
//! O lado JS (`webgl.js`) acumula as chamadas sem retorno numa fila de
//! números e só atravessa para cá quando precisa de um valor, de dados ou
//! de um desenho. Nada aqui existe antes de uma página pedir
//! `getContext('webgl')`: sem contexto, os ganchos só olham um mapa vazio.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rush_dom::NodeId;
use rush_engine::ImageDecoder;
use rush_js::embed as E;
use rush_js::{Runtime, Value};
use rush_webgl::tex::DomImage;
use rush_webgl::{Arg, Attrs, Context, Op, Ret};

use crate::dom::{arg, js_str, num_arg, R};
use crate::state::{with, State};

/// Estado WebGL da página.
#[derive(Default)]
pub(crate) struct GlState {
    pub ctxs: rush_dom::NodeMap<Context>,
    /// Contextos perdidos (`WEBGL_lose_context`): versão e atributos para restaurar.
    pub lost: rush_dom::NodeMap<(u32, Attrs)>,
    /// Decodificador de imagens (posto pelo embutidor).
    pub decoder: Option<Arc<dyn ImageDecoder>>,
    /// Imagens decodificadas para texturas, por URL.
    pub images: HashMap<String, Option<Arc<DomImage>>>,
    /// As mesmas, prontas para desenhar num canvas 2D.
    pub bitmaps: HashMap<String, Arc<rush_gfx::Image>>,
    /// Quadros de vídeo atuais (copiados da página a cada entrada).
    pub videos: HashMap<u32, Arc<rush_gfx::Image>>,
    /// Vídeos que um script leu desde [`crate::WebRuntime::take_video_reads`].
    pub read: HashSet<u32>,
}

/// Teto de imagens decodificadas guardadas.
const MAX_CACHED_IMAGES: usize = 64;

fn node(rt: &mut Runtime, args: &[Value], i: usize) -> Result<NodeId, Value> {
    let n = num_arg(rt, args, i)?;
    // NaN também é inválido.
    if n.is_nan() || n < 0.0 {
        return Err(rt.type_error("canvas inválido"));
    }
    Ok(NodeId(n as u32))
}

fn attr_u32(s: &State, id: NodeId, name: &str, def: u32) -> u32 {
    s.doc
        .element(id)
        .and_then(|e| e.attr(name))
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|v| *v >= 0)
        .map_or(def, |v| v.min(u32::MAX as i64) as u32)
}

fn canvas_size(s: &State, id: NodeId) -> (u32, u32) {
    (
        attr_u32(s, id, "width", 300),
        attr_u32(s, id, "height", 150),
    )
}

/// Ajusta o framebuffer padrão ao tamanho atual do `<canvas>`.
fn ensure_size(s: &mut State, id: NodeId) {
    let (w, h) = canvas_size(s, id);
    if let Some(c) = s.webgl.ctxs.get_mut(&id) {
        if c.width != w.clamp(1, rush_webgl::context::MAX_RENDERBUFFER_SIZE)
            || c.height != h.clamp(1, rush_webgl::context::MAX_RENDERBUFFER_SIZE)
        {
            c.resize(w, h);
        }
    }
}

// ------------------------------------------------------------ ganchos

/// `canvas.width/height` mudou: o framebuffer padrão é recriado (zerado).
/// Devolve `true` se o canvas tem contexto WebGL.
pub(crate) fn resize(s: &mut State, id: NodeId, w: u32, h: u32) -> bool {
    match s.webgl.ctxs.get_mut(&id) {
        Some(c) => {
            c.resize(w, h);
            true
        }
        None => s.webgl.lost.contains_key(&id),
    }
}

/// Conteúdo de um canvas WebGL como imagem (para `drawImage`/padrões).
pub(crate) fn canvas_image(s: &State, id: NodeId) -> Option<rush_gfx::Image> {
    let c = s.webgl.ctxs.get(&id)?;
    let d = c.snapshot();
    Some(dom_to_image(&d))
}

/// `toDataURL` de um canvas WebGL.
pub(crate) fn data_url(s: &State, id: NodeId) -> Option<String> {
    let c = s.webgl.ctxs.get(&id)?;
    let d = c.snapshot();
    let mut rgba = d.rgba;
    if d.premultiplied {
        for p in rgba.chunks_exact_mut(4) {
            let a = p[3] as u32;
            if a > 0 && a < 255 {
                for c in &mut p[..3] {
                    *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
    }
    Some(rush_canvas::png_data_url(&rush_canvas::encode_png(
        d.w, d.h, &rgba,
    )))
}

/// Fonte de `drawImage`/`createPattern` com o tamanho natural dela (o da
/// imagem guardada pode ser menor: a página decodifica no tamanho da tela).
pub(crate) fn drawable(
    rt: &mut Runtime,
    v: Value,
) -> Result<Option<(Arc<rush_gfx::Image>, f32, f32)>, Value> {
    let parts = E::array_values(rt, v);
    let kind = match parts.first() {
        Some(k) => rt.to_rust_string(*k).map_err(|e| e.value)?,
        None => return Ok(None),
    };
    if kind == "img" || kind == "video" {
        let id = parts.get(1).copied().unwrap_or_default();
        let id = NodeId(rt.to_f64(id).map_err(|e| e.value)? as u32);
        return Ok(with(|s| {
            if kind == "video" {
                s.webgl.read.insert(id.0);
                let v = s.images.get(format!("__video:{}", id.0).as_str())?;
                return Some((v.image.clone(), v.width, v.height));
            }
            let key = s.doc.element(id).and_then(rush_layout::img_key);
            if let Some(p) = key.and_then(|k| s.images.get(k)) {
                return Some((p.image.clone(), p.width, p.height));
            }
            // Ainda carregando, ou com erro: não há o que desenhar.
            if crate::imgs::state_of(s, id) != 2 {
                return None;
            }
            let url = img_url(s, id)?;
            if let Some(i) = s.webgl.bitmaps.get(&url) {
                return Some((i.clone(), i.width as f32, i.height as f32));
            }
            let i = Arc::new(dom_to_image(&*load_url(s, &url)?));
            if s.webgl.bitmaps.len() >= MAX_CACHED_IMAGES {
                s.webgl.bitmaps.clear();
            }
            s.webgl.bitmaps.insert(url, i.clone());
            Some((i.clone(), i.width as f32, i.height as f32))
        }));
    }
    let d = dom_source(rt, v)?;
    Ok(d.map(|d| {
        let i = dom_to_image(&d);
        let (w, h) = (i.width as f32, i.height as f32);
        (Arc::new(i), w, h)
    }))
}

/// Na entrada: quadros de vídeo atuais (só com contexto WebGL vivo).
pub(crate) fn enter(s: &mut State) {
    if s.webgl.ctxs.is_empty() {
        return;
    }
    s.webgl.videos.clear();
    for (k, pic) in &s.images {
        if let Some(id) = k
            .strip_prefix("__video:")
            .and_then(|x| x.parse::<u32>().ok())
        {
            s.webgl.videos.insert(id, pic.image.clone());
        }
    }
}

/// Na saída: apresenta os canvas WebGL que desenharam.
pub(crate) fn sync_to_page(s: &mut State, images: &mut rush_layout::Images) {
    if s.webgl.ctxs.is_empty() {
        return;
    }
    let mut any = false;
    for (&node, c) in &mut s.webgl.ctxs {
        let Some((w, h, px)) = c.present() else {
            continue;
        };
        images.insert(
            format!("__canvas:{}", node.0).into(),
            rush_layout::Picture {
                svg_meet: false,
                ratio_only: false,
                width: w as f32,
                height: h as f32,
                image: Arc::new(rush_gfx::Image {
                    width: w,
                    height: h,
                    px,
                }),
            },
        );
        any = true;
    }
    s.webgl.videos.clear();
    if any {
        s.canvas_dirty = true;
    }
}

/// Nó removido pelo coletor.
pub(crate) fn forget(s: &mut State, id: NodeId) -> bool {
    s.webgl.lost.remove(&id);
    s.webgl.ctxs.remove(&id).is_some()
}

/// Bytes, por alto, dos canvas WebGL que `which` escolhe: o quadro, a
/// profundidade e a cópia da página.
pub(crate) fn bytes(s: &State, which: impl Fn(NodeId) -> bool) -> usize {
    let own = s.webgl.ctxs.iter().filter(|(&n, _)| which(n));
    own.map(|(_, c)| c.width as usize * c.height as usize * 12)
        .sum()
}

// ------------------------------------------------------------ imagens

fn dom_to_image(d: &DomImage) -> rush_gfx::Image {
    let px = d
        .rgba
        .chunks_exact(4)
        .map(|p| {
            let a = p[3] as u32;
            let (mut r, mut g, mut b) = (p[0] as u32, p[1] as u32, p[2] as u32);
            if !d.premultiplied {
                r = (r * a + 127) / 255;
                g = (g * a + 127) / 255;
                b = (b * a + 127) / 255;
            }
            (a << 24) | (r << 16) | (g << 8) | b
        })
        .collect();
    rush_gfx::Image {
        width: d.w,
        height: d.h,
        px,
    }
}

fn image_to_dom(img: &rush_gfx::Image) -> DomImage {
    let mut rgba = Vec::with_capacity(img.px.len() * 4);
    for p in &img.px {
        rgba.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]);
    }
    DomImage {
        w: img.width,
        h: img.height,
        rgba,
        premultiplied: true,
    }
}

fn img_url(s: &State, id: NodeId) -> Option<String> {
    let e = s.doc.element(id)?;
    let src = rush_layout::img_key(e)?.to_string();
    Some(s.loader.resolve(&s.url.href(), &src).unwrap_or(src))
}

fn decode(s: &State, bytes: &[u8]) -> Option<DomImage> {
    let dec = s.webgl.decoder.as_ref()?;
    dec.decode(bytes).map(|i| image_to_dom(&i))
}

fn data_bytes(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if meta.ends_with(";base64") {
        crate::window::base64_decode(&crate::url::percent_decode(data))
    } else {
        Some(crate::url::percent_decode_bytes(data.as_bytes()))
    }
}

fn load_url(s: &mut State, url: &str) -> Option<Arc<DomImage>> {
    if let Some(v) = s.webgl.images.get(url) {
        return v.clone();
    }
    let bytes = if url.starts_with("data:") {
        data_bytes(url)
    } else if let Some(b) = s.imgs.bytes(url) {
        Some(b.to_vec())
    } else {
        rush_engine::blob::resource(url)
            .unwrap_or_else(|| s.loader.fetch_subresource(url))
            .ok()
            .filter(|r| (200..300).contains(&r.status) || r.status == 0)
            .map(|r| r.body)
    };
    let img = bytes.and_then(|b| decode(s, &b)).map(Arc::new);
    if s.webgl.images.len() >= MAX_CACHED_IMAGES {
        s.webgl.images.clear();
    }
    s.webgl.images.insert(url.to_string(), img.clone());
    img
}

/// Converte uma fonte de textura descrita pelo JS (`[tipo, ...]`).
fn dom_source(rt: &mut Runtime, v: Value) -> Result<Option<DomImage>, Value> {
    let parts = E::array_values(rt, v);
    let kind = match parts.first() {
        Some(k) => rt.to_rust_string(*k).map_err(|e| e.value)?,
        None => return Ok(None),
    };
    let num = |rt: &mut Runtime, i: usize| -> Result<f64, Value> {
        rt.to_f64(parts.get(i).copied().unwrap_or_default())
            .map_err(|e| e.value)
    };
    match kind.as_str() {
        // ImageData: [tipo, largura, altura, dados]
        "data" => {
            let w = num(rt, 1)? as u32;
            let h = num(rt, 2)? as u32;
            let rgba = parts
                .get(3)
                .and_then(|d| E::buffer_bytes(rt, *d))
                .unwrap_or_default();
            if rgba.len() < (w * h * 4) as usize {
                return Ok(None);
            }
            Ok(Some(DomImage {
                w,
                h,
                rgba,
                premultiplied: false,
            }))
        }
        // Bytes codificados (Blob de URL `blob:`).
        "bytes" => {
            let b = parts.get(1).and_then(|d| E::buffer_bytes(rt, *d));
            let b = match b {
                Some(b) => b,
                None => crate::window::bytes_of(rt, parts.get(1).copied().unwrap_or_default())?,
            };
            Ok(with(|s| decode(s, &b)))
        }
        "img" => {
            let id = NodeId(num(rt, 1)? as u32);
            Ok(with(|s| {
                if crate::imgs::state_of(s, id) != 2 {
                    return None;
                }
                let url = img_url(s, id)?;
                load_url(s, &url).map(|a| (*a).clone())
            }))
        }
        "video" => {
            let id = num(rt, 1)? as u32;
            Ok(with(|s| {
                s.webgl.read.insert(id);
                s.webgl.videos.get(&id).map(|i| image_to_dom(i))
            }))
        }
        "canvas" => {
            let id = NodeId(num(rt, 1)? as u32);
            Ok(with(|s| {
                if let Some(c) = s.webgl.ctxs.get(&id) {
                    return Some(c.snapshot());
                }
                s.canvases.get(&id).map(|r| image_to_dom(r.ctx.image()))
            }))
        }
        _ => Ok(None),
    }
}

// ------------------------------------------------------------ nativas

/// `glCreate(nó, versão, alpha, depth, stencil, antialias, premultipliedAlpha, preserveDrawingBuffer)`.
fn create(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node(rt, args, 0)?;
    let version = num_arg(rt, args, 1)? as u32;
    let b = |rt: &Runtime, i: usize| crate::dom::rt_bool(rt, arg(args, i));
    let attrs = Attrs {
        alpha: b(rt, 2),
        depth: b(rt, 3),
        stencil: b(rt, 4),
        antialias: b(rt, 5),
        premultiplied_alpha: b(rt, 6),
        preserve_drawing_buffer: b(rt, 7),
    };
    let t0 = std::time::Instant::now();
    with(|s| {
        let (w, h) = canvas_size(s, id);
        s.webgl.ctxs.insert(id, Context::new(version, attrs, w, h));
        s.log(&format!(
            "[webgl] contexto {} criado ({w}x{h}) em {:.2} ms",
            version,
            t0.elapsed().as_secs_f64() * 1000.0
        ));
    });
    Ok(Value::Bool(true))
}

/// Nomes das operações (índice = código).
fn ops(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let v: Vec<Value> = rush_webgl::OP_NAMES
        .iter()
        .map(|n| rt.new_string(n))
        .collect();
    Ok(rt.new_array(&v))
}

/// Constantes `[nome, valor, ...]` da versão pedida.
fn constants(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let v = num_arg(rt, args, 0)? as u32;
    let table = if v >= 2 {
        rush_webgl::consts::WEBGL2
    } else {
        rush_webgl::consts::WEBGL1
    };
    let mut out = Vec::with_capacity(table.len() * 2);
    for (n, x) in table {
        out.push(rt.new_string(n));
        out.push(Value::Number(*x as f64));
    }
    Ok(rt.new_array(&out))
}

/// Extensões suportadas por um contexto.
fn extensions(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node(rt, args, 0)?;
    let names = with(|s| {
        s.webgl
            .ctxs
            .get(&id)
            .map(|c| c.supported_extensions())
            .unwrap_or_default()
    });
    let v: Vec<Value> = names.iter().map(|n| rt.new_string(n)).collect();
    Ok(rt.new_array(&v))
}

/// Tamanho do framebuffer padrão (`drawingBufferWidth/Height`).
fn size(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node(rt, args, 0)?;
    let (w, h) = with(|s| {
        ensure_size(s, id);
        s.webgl
            .ctxs
            .get(&id)
            .map_or((0, 0), |c| (c.width, c.height))
    });
    Ok(rt.new_array(&[Value::Number(w as f64), Value::Number(h as f64)]))
}

/// `WEBGL_lose_context`: perde (0) ou restaura (1) o contexto.
fn lose(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node(rt, args, 0)?;
    let restore = num_arg(rt, args, 1)? != 0.0;
    let ok = with(|s| {
        if restore {
            let Some((v, a)) = s.webgl.lost.remove(&id) else {
                return false;
            };
            let (w, h) = canvas_size(s, id);
            s.webgl.ctxs.insert(id, Context::new(v, a, w, h));
            true
        } else {
            let Some(c) = s.webgl.ctxs.remove(&id) else {
                return false;
            };
            s.webgl.lost.insert(id, (c.version, c.attrs));
            true
        }
    });
    Ok(Value::Bool(ok))
}

/// `gl(nó, fila, op, args...)`: executa a fila e depois `op` (ou só a fila
/// com `op < 0`). Devolve o resultado convertido.
fn call(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = node(rt, args, 0)?;
    let q = arg(args, 1);
    let queue: Vec<f64> = if q.is_object() {
        E::array_values(rt, q)
            .into_iter()
            .map(|v| if let Value::Number(n) = v { n } else { 0.0 })
            .collect()
    } else {
        Vec::new()
    };
    let op = num_arg(rt, args, 2)?;
    let op = if op >= 0.0 {
        Op::from_u32(op as u32)
    } else {
        None
    };
    let mut list = Vec::with_capacity(args.len().saturating_sub(3));
    if op.is_some() {
        for v in args.iter().skip(3) {
            list.push(match *v {
                Value::Number(n) => Arg::Num(n),
                Value::Bool(b) => Arg::Num(b as u8 as f64),
                Value::Null | Value::Undefined => Arg::Null,
                Value::String(_) => Arg::Str(rt.to_rust_string(*v).map_err(|e| e.value)?),
                Value::Object(_) => match E::buffer_bytes(rt, *v) {
                    Some(b) => Arg::Bytes(b),
                    None => match dom_source(rt, *v)? {
                        Some(d) => Arg::Image(d),
                        None => Arg::Image(DomImage {
                            w: 0,
                            h: 0,
                            rgba: Vec::new(),
                            premultiplied: false,
                        }),
                    },
                },
                _ => Arg::Null,
            });
        }
    }
    let ret = with(|s| {
        ensure_size(s, id);
        let c = s.webgl.ctxs.get_mut(&id)?;
        if !queue.is_empty() {
            c.exec_queue(&queue);
        }
        op.map(|op| c.call(op, &list))
    });
    to_js(rt, ret.unwrap_or(Ret::Void))
}

fn tagged(rt: &mut Runtime, tag: &str, mut v: Vec<Value>) -> Value {
    let t = js_str(rt, tag);
    v.insert(0, t);
    rt.new_array(&v)
}

fn to_js(rt: &mut Runtime, r: Ret) -> R {
    let num = |x: f64| Value::Number(x);
    Ok(match r {
        Ret::Void => Value::Undefined,
        Ret::Null => Value::Null,
        Ret::Bool(b) => Value::Bool(b),
        Ret::Num(x) => Value::Number(x),
        Ret::Str(s) => js_str(rt, &s),
        Ret::F32(v) => tagged(rt, "f32", v.into_iter().map(|x| num(x as f64)).collect()),
        Ret::I32(v) => tagged(rt, "i32", v.into_iter().map(|x| num(x as f64)).collect()),
        Ret::U32(v) => tagged(rt, "u32", v.into_iter().map(|x| num(x as f64)).collect()),
        Ret::Bools(v) => tagged(rt, "bool", v.into_iter().map(Value::Bool).collect()),
        Ret::Nums(v) => tagged(rt, "num", v.into_iter().map(num).collect()),
        Ret::Obj(id) => tagged(rt, "obj", vec![num(id as f64)]),
        Ret::Objs(v) => tagged(rt, "objs", v.into_iter().map(|x| num(x as f64)).collect()),
        Ret::Bytes(b) => E::new_uint8_array(rt, &b)?,
        Ret::Info(name, size, ty) => {
            let n = js_str(rt, &name);
            tagged(rt, "info", vec![n, num(size as f64), num(ty as f64)])
        }
        Ret::Precision(a, b, c) => tagged(
            rt,
            "prec",
            vec![num(a as f64), num(b as f64), num(c as f64)],
        ),
        Ret::Partial(d, m) => {
            let d = E::new_uint8_array(rt, &d)?;
            let m = E::new_uint8_array(rt, &m)?;
            tagged(rt, "partial", vec![d, m])
        }
    })
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    for (name, f, len) in [
        ("glCreate", create as rush_js::NativeFn, 8),
        ("glOps", ops, 0),
        ("glConstants", constants, 1),
        ("glExtensions", extensions, 1),
        ("glSize", size, 1),
        ("glLose", lose, 2),
        ("gl", call, 3),
    ] {
        rt.define_function(n, name, f, len);
    }
}
