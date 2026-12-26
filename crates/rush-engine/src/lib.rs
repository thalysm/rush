//! Fachada do motor.
//!
//! O motor não sabe fazer rede: ele depende da porta [`ResourceLoader`],
//! implementada fora (em `rush-net`, ou por um carregador falso nos testes).
//! Isso mantém o núcleo testável e sem dependências externas.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

pub mod blob;
pub mod crew;
pub mod css;
pub mod fetch;
mod guard;
pub mod images;
pub mod live;
pub mod pictures;
pub mod print;
pub mod repaint;
pub mod sheets;
mod sprites;

pub use fetch::{
    forbidden_request_header, origin_of, same_origin, status_text, BodySink, CacheMode,
    Credentials, Destination, FetchTiming, RedirectMode, Request, RequestMode, Response,
    ResponseType, SocketEvent, SocketHandle, SocketRequest,
};
pub use guard::{asker_of, may_request, meta_policies, Guarded};
pub use images::{undersized, FetchedImage, ImageMeta, ImageStore, RestoreTask, IMAGE_LRU_BUDGET};
pub use live::{Anchor, Live, LiveStats, Update};
pub use sprites::{fetch_sprites, SpriteRequest};

pub use rush_css::{
    forced_colors, prefers_dark, prefers_reduced_motion, set_forced_colors, set_prefers_dark,
    set_prefers_reduced_motion, FontDisplay,
};
pub use rush_dom::{Change, Document};
pub use rush_font::FaceDescriptor;
pub use rush_gfx::{Color, DisplayItem, Image, TextMeasurer};
pub use rush_html::encoding::{self, Encoding};
pub use rush_svg::set_system_text;

static SVG_DECODER: std::sync::OnceLock<&'static dyn ImageDecoder> = std::sync::OnceLock::new();

/// Decodificador das imagens embutidas (`data:`) em desenhos SVG.
pub fn set_svg_images(decoder: &'static dyn ImageDecoder) {
    let _ = SVG_DECODER.set(decoder);
    rush_svg::set_image_opener(|href| {
        let (bytes, mime) = decode_data_uri(href)?;
        if mime.contains("svg") {
            return None;
        }
        SVG_DECODER.get()?.decode(&bytes)
    });
}
pub use rush_layout::{
    collect_text_runs, document_runs, extract_selected_text, hit_test_text, hit_test_text_strict,
    img_key, select_all_range, selection_rects, word_range_at, Images, LayoutTree, LinkArea,
    Picture, TextPos, TextRun,
};

use rush_css::{parse_stylesheet, FontSrc, MediaEnv, Stylesheet, Value};
use rush_dom::{NodeData, NodeId};
use rush_style::{
    compute_styles, BgImage, ComputedStyle, ContentItem, Display, StyleContext, Styles,
};

/// Resposta de uma busca de recurso.
#[derive(Clone, Debug, Default)]
pub struct Resource {
    /// URL final, depois de redirecionamentos.
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Porta de E/S do motor.
///
/// [`ResourceLoader::request`] é o modelo completo (método, cabeçalhos,
/// corpo, credenciais, CORS, redirecionamentos; ver [`fetch`]).
/// [`ResourceLoader::fetch`] e [`ResourceLoader::fetch_subresource`] são os
/// atalhos de `GET` que o motor sempre usou; um carregador simples (os falsos
/// dos testes) implementa só `fetch` e ganha um `request` que faz `GET`.
pub trait ResourceLoader: Send + Sync {
    fn fetch(&self, url: &str) -> Result<Resource, String>;
    /// Pedidos da página terminados desde a última pergunta. O padrão não
    /// mede.
    fn take_timings(&self) -> Vec<FetchTiming> {
        Vec::new()
    }
    /// Resolve `href` relativo a `base`. `None` se inválido.
    fn resolve(&self, base: &str, href: &str) -> Option<String>;
    /// Busca de sub-recurso (CSS, imagem): o adaptador pode usar um prazo
    /// menor, para que um servidor lento não segure a página.
    fn fetch_subresource(&self, url: &str) -> Result<Resource, String> {
        self.fetch(url)
    }
    /// Pedido completo. O padrão só sabe `GET`/`HEAD` (pelos atalhos).
    fn request(&self, req: &Request) -> Result<Response, String> {
        if req.method != "GET" && req.method != "HEAD" {
            return Err(format!("{} não suportado por este carregador", req.method));
        }
        let r = if req.destination == Destination::Document {
            self.fetch(&req.url)?
        } else {
            self.fetch_subresource(&req.url)?
        };
        Ok(Response::from_resource(r))
    }
    /// `document.cookie` para um documento em `url` (cookies sem
    /// `HttpOnly`). `None`: o carregador não tem cookies.
    fn document_cookie(&self, url: &str) -> Option<String> {
        let _ = url;
        None
    }
    /// `document.cookie = valor`. `false`: o carregador não tem cookies.
    fn set_document_cookie(&self, url: &str, cookie: &str) -> bool {
        let _ = (url, cookie);
        false
    }
    /// Pedido com o corpo entregue em partes, à medida que chega (`fetch`
    /// com `ReadableStream`, `EventSource`). O padrão busca tudo e entrega
    /// de uma vez.
    fn request_streaming(&self, req: &Request, sink: &mut dyn BodySink) -> Result<(), String> {
        let mut r = self.request(req)?;
        let body = std::mem::take(&mut r.body);
        if sink.head(&r) && !body.is_empty() {
            sink.data(&body);
        }
        Ok(())
    }
    /// Abre um WebSocket; os eventos chegam por `on_event` (de outra
    /// thread). O padrão não sabe abrir.
    fn open_socket(
        &self,
        req: &SocketRequest,
        on_event: Box<dyn FnMut(SocketEvent) + Send>,
    ) -> Result<Arc<dyn SocketHandle>, String> {
        let _ = (req, on_event);
        Err("WebSocket não suportado por este carregador".into())
    }
    /// O código pronto de um script (`rush_js::CodeStore`), guardado numa
    /// visita anterior a este site. O padrão não guarda.
    fn compiled(&self, key: &str) -> Option<Vec<u8>> {
        let _ = key;
        None
    }
    /// Não havia código pronto em `key`, o do script `src`: prepara-o sem
    /// segurar a página.
    fn compile_later(&self, key: &str, src: &str) {
        let _ = (key, src);
    }
    /// Um script acaba de chegar da rede, na thread dela: apronta o código
    /// antes que a página o receba, para o [`compiled`](Self::compiled)
    /// responder na hora. O padrão não apronta.
    fn prepare_code(&self, src: &str) {
        let _ = src;
    }
    /// Política de segurança (CSP) do documento que usa esta porta.
    fn policy(&self) -> Option<Arc<rush_csp::Policy>> {
        None
    }
    /// A porta por baixo da política ([`Guarded`]): quem tem a própria (um
    /// worker) não segue a da página.
    fn unguarded(&self) -> Option<Arc<dyn ResourceLoader>> {
        None
    }
}

/// Uma imagem a buscar: a chave usada no layout e o endereço absoluto.
#[derive(Clone, Debug)]
pub struct ImageRequest {
    pub key: String,
    pub url: String,
    /// URL do documento que usa a imagem (`Referer`, contexto dos cookies).
    pub referrer: Option<String>,
    /// Tamanho alvo em px físicos para decodificar reduzido (`None` usa o teto
    /// do viewport).
    pub target_px: Option<(u32, u32)>,
    /// `loading="lazy"` no HTML: adiada até ficar perto do viewport.
    pub lazy: bool,
    /// Quem a pediu ([`Request::initiator`]); vazio: a página já soube dela.
    pub initiator: &'static str,
}

/// Buscas de imagens simultâneas. Divididas entre as origens
/// ([`crew::Share`]): um servidor preso não segura as imagens dos outros.
const IMAGE_FETCHERS: usize = 32;
/// Decodificações simultâneas (cada uma pode ocupar dezenas de MB).
const IMAGE_DECODERS: usize = 4;

/// Semáforo contável mínimo (limita as decodificações simultâneas).
struct Permits {
    free: std::sync::Mutex<usize>,
    cv: std::sync::Condvar,
}

impl Permits {
    fn new(n: usize) -> Permits {
        Permits {
            free: std::sync::Mutex::new(n),
            cv: std::sync::Condvar::new(),
        }
    }

    fn run<R>(&self, f: impl FnOnce() -> R) -> R {
        {
            let mut g = self.free.lock().unwrap_or_else(|e| e.into_inner());
            while *g == 0 {
                g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
            }
            *g -= 1;
        }
        let r = f();
        *self.free.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.cv.notify_one();
        r
    }
}

/// Busca e decodifica imagens em paralelo (até [`IMAGE_FETCHERS`] buscas e
/// [`IMAGE_DECODERS`] decodificações), respeitando o teto de memória. Pode
/// rodar fora da thread que tem a [`Page`].
pub fn fetch_images(
    reqs: &[ImageRequest],
    loader: &dyn ResourceLoader,
    decoder: Option<&dyn ImageDecoder>,
) -> Images {
    let mut images = Images::new();
    let mut used = 0usize;
    for item in fetch_images_store(reqs, loader, decoder) {
        used += item.picture.image.bytes();
        if used > IMAGE_BUDGET {
            break;
        }
        images.insert(item.key.into_boxed_str(), item.picture);
    }
    images
}

/// Busca e decodifica imagens em paralelo preservando metadados e bytes
/// comprimidos para o [`ImageStore`] (LRU + eviction em segundo plano).
pub fn fetch_images_store(
    reqs: &[ImageRequest],
    loader: &dyn ResourceLoader,
    decoder: Option<&dyn ImageDecoder>,
) -> Vec<FetchedImage> {
    let mut out = Vec::new();
    fetch_images_in_parts(reqs, loader, decoder, &mut |part, _| out.extend(part));
    out
}

/// Como [`fetch_images_store`], entregando as imagens conforme chegam: uma
/// lenta não segura as outras. Cada entrega custa um layout, então o
/// intervalo entre elas dobra. A segunda lista são as chaves que falharam.
pub fn fetch_images_in_parts(
    reqs: &[ImageRequest],
    loader: &dyn ResourceLoader,
    decoder: Option<&dyn ImageDecoder>,
    emit: &mut dyn FnMut(Vec<FetchedImage>, Vec<String>),
) {
    use std::sync::mpsc::{channel, RecvTimeoutError};
    use std::time::{Duration, Instant};
    if reqs.is_empty() {
        return;
    }
    let permits = Permits::new(IMAGE_DECODERS);
    let fetch_one = |r: &ImageRequest| -> Option<FetchedImage> {
        let (bytes, ct) = if r.url.starts_with("data:") {
            allowed(loader, rush_csp::Kind::Image, &r.url)?;
            decode_data_uri(&r.url)?
        } else {
            let mut req = Request::subresource(&r.url, Destination::Image, r.referrer.as_deref());
            req.initiator = r.initiator;
            let res = loader.request(&req).ok()?;
            if !res.ok() {
                return None;
            }
            let ct = res.content_type();
            (res.body, ct)
        };
        let pic = permits.run(|| picture_from_bytes_scaled(&bytes, &ct, decoder, r.target_px))?;
        let moving = decoder.is_some_and(|d| d.is_animated(&bytes));
        let small = bytes.len() <= (2 << 20);
        let raw = (small || moving).then(|| Arc::<[u8]>::from(bytes));
        Some(FetchedImage {
            animated: raw.clone().filter(|_| moving),
            key: r.key.clone(),
            url: r.url.clone(),
            referrer: r.referrer.clone(),
            content_type: ct,
            raw,
            target_px: r.target_px,
            picture: pic,
        })
    };
    let share = crew::Share::new(IMAGE_FETCHERS, reqs.iter().map(|r| origin_part(&r.url)));
    std::thread::scope(|scope| {
        let (tx, rx) = channel::<Result<FetchedImage, String>>();
        for _ in 0..reqs.len().min(IMAGE_FETCHERS) {
            let tx = tx.clone();
            let (share, fetch_one) = (&share, &fetch_one);
            scope.spawn(move || {
                while let Some((i, origin)) = share.take() {
                    let r = &reqs[i];
                    // Uma imagem que derruba o decodificador é só uma falha.
                    let got =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fetch_one(r)));
                    share.done(origin);
                    let _ = tx.send(got.ok().flatten().ok_or_else(|| r.key.clone()));
                }
            });
        }
        drop(tx);
        let (mut ready, mut failed) = (Vec::new(), Vec::new());
        let mut gap = Duration::from_millis(100);
        let mut due = Instant::now() + gap;
        loop {
            match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(Ok(pic)) => ready.push(pic),
                Ok(Err(key)) => failed.push(key),
                Err(RecvTimeoutError::Timeout) => {
                    if !ready.is_empty() || !failed.is_empty() {
                        emit(std::mem::take(&mut ready), std::mem::take(&mut failed));
                        gap = (gap * 2).min(Duration::from_secs(2));
                    }
                    due = Instant::now() + gap;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if !ready.is_empty() || !failed.is_empty() {
            emit(ready, failed);
        }
    });
}

/// `esquema://servidor` de uma URL absoluta (vazio nas outras, como `data:`).
fn origin_part(url: &str) -> &str {
    let Some(at) = url.find("://").map(|i| i + 3) else {
        return "";
    };
    let end = url[at..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| at + i);
    &url[..end]
}

/// Porta de decodificação de imagens raster (PNG, JPEG, WebP...),
/// implementada fora do núcleo (em `rush-image`). SVG o motor faz sozinho.
pub trait ImageDecoder: Send + Sync {
    fn decode(&self, bytes: &[u8]) -> Option<Image>;
    fn decode_scaled(&self, bytes: &[u8], max_w: u32, max_h: u32) -> Option<Image> {
        self.decode(bytes).map(|img| img.downscale(max_w, max_h))
    }
    fn dimensions(&self, _bytes: &[u8]) -> Option<(u32, u32)> {
        None
    }
    /// O arquivo tem mais de um quadro (GIF, WebP animado, APNG).
    fn is_animated(&self, _bytes: &[u8]) -> bool {
        false
    }
    fn animation(&self, _bytes: Arc<[u8]>) -> Option<Box<dyn Animation>> {
        None
    }
}

/// Uma imagem animada aberta.
pub trait Animation {
    /// O próximo quadro, em `w` × `h`, e quanto ele fica na tela. `None` quando
    /// a animação termina (as sem fim nunca terminam).
    fn next(&mut self, w: u32, h: u32) -> Option<(Arc<Image>, std::time::Duration)>;
}

/// Lado máximo guardado de uma imagem; maiores são reduzidas ao carregar.
const MAX_IMAGE_SIDE: u32 = 1600;
/// Teto padrão de decodificação quando o tamanho de layout ainda não é conhecido.
const DEFAULT_VIEWPORT_CAP: (u32, u32) = (1280, 800);
/// Teto de memória para as imagens de uma página (48 MiB).
const IMAGE_BUDGET: usize = IMAGE_LRU_BUDGET;
/// Teto de imagens buscadas por página.
const MAX_IMAGES: usize = 96;

#[derive(Clone, Copy, Debug, Default)]
pub struct LoadStats {
    pub fetch_ms: u32,
    pub parse_ms: u32,
    pub css_ms: u32,
    pub bytes: usize,
    pub stylesheets: usize,
    pub nodes: usize,
    pub images: usize,
    pub image_ms: u32,
    /// Fontes da web carregadas (decodificadas) e o tempo gasto nelas.
    pub fonts: usize,
    pub font_ms: u32,
}

// ------------------------------------------------------------ fontes da web

/// Teto de faces `@font-face` buscadas por página e de bytes decodificados.
const MAX_FONTS: usize = 32;
/// Buscas de fontes simultâneas, divididas como as de imagens.
const FONT_FETCHERS: usize = 16;
const FONT_BUDGET: usize = 48 << 20;

/// De onde vem uma face `@font-face`.
#[derive(Clone, Debug, PartialEq)]
pub enum FontSource {
    /// URL absoluta (ou `data:`) do melhor formato oferecido.
    Url(String),
    /// `local(nome)`: fontes instaladas, na ordem de preferência.
    Local(Vec<String>),
}

/// Uma face a carregar, com os descritores já prontos para o adaptador de
/// texto (`rush_text::Fonts::register_web_font`).
#[derive(Clone, Debug)]
pub struct FontRequest {
    pub desc: FaceDescriptor,
    pub source: FontSource,
    pub display: FontDisplay,
    /// URL do documento (`Referer`, contexto dos cookies).
    pub referrer: Option<String>,
}

/// Largura pedida, em décimos de porcento (0 = `normal`).
fn wide(stretch: u16) -> u16 {
    match stretch {
        0 => 1000,
        s => s,
    }
}

impl FontRequest {
    /// O pedido de um `@font-face`, já com as URLs absolutas. `None`: nenhuma
    /// das origens dele serve aqui.
    pub fn new(ff: &rush_css::FontFace, document: &str) -> Option<FontRequest> {
        let source = best_source(&ff.src)?;
        let mut desc = FaceDescriptor::new(rush_gfx::family::id(&ff.family));
        desc.weight = ff.weight.unwrap_or((400, 400));
        desc.stretch = ff.stretch;
        desc.italic = ff.italic;
        desc.ranges = rush_font::UnicodeRanges::new(ff.unicode_range.clone());
        desc.size_adjust = ff.size_adjust.unwrap_or(1.0);
        desc.ascent_override = ff.ascent_override;
        desc.descent_override = ff.descent_override;
        desc.line_gap_override = ff.line_gap_override;
        Some(FontRequest {
            desc,
            source,
            display: ff.display,
            referrer: Some(document.to_string()),
        })
    }

    /// Identifica o pedido entre os já feitos pela página. O prefixo deixa
    /// guardar no mesmo conjunto das chaves de imagens.
    pub fn key(&self) -> String {
        format!("font:{:?}{:?}", self.source, self.desc)
    }
}

#[derive(Clone, Debug)]
pub enum FontData {
    /// Bytes sfnt (TrueType/OpenType), já sem WOFF/WOFF2.
    Sfnt(Vec<u8>),
    /// Nomes de fontes instaladas (`local()`), na ordem de preferência.
    Local(Vec<String>),
}

/// Uma face carregada.
#[derive(Clone, Debug)]
pub struct WebFont {
    /// O pedido que a trouxe ([`FontRequest::key`]).
    pub key: String,
    pub desc: FaceDescriptor,
    pub data: FontData,
    pub display: FontDisplay,
    /// Bytes transferidos (antes de descomprimir).
    pub transfer: usize,
    /// Tempo de decodificação (WOFF/WOFF2 → sfnt), em µs.
    pub decode_us: u32,
}

/// Quais de `faces` desenham `text` com as famílias, o peso e o estilo
/// pedidos (índices), como na escolha das fontes da página.
pub fn matching_faces(
    faces: &[&FaceDescriptor],
    want: &rush_gfx::FontSpec,
    text: &str,
) -> Vec<usize> {
    let mut chars = CharSet::new();
    text.chars().for_each(|c| chars.insert(c));
    let mut out = Vec::new();
    for fam in want.families.iter().copied().take_while(|&f| f != 0) {
        let of = faces.iter().enumerate().filter(|(_, f)| f.family == fam);
        for i in rush_font::face::select(
            of.map(|(i, f)| (i, *f)),
            want.weight,
            wide(want.features.stretch),
            want.italic,
        ) {
            if chars.any_in(faces[i].ranges.ranges()) && !out.contains(&i) {
                out.push(i);
            }
        }
    }
    out
}

/// Conjunto de pontos de código presentes na página.
struct CharSet(Vec<u64>);

impl CharSet {
    fn new() -> Self {
        Self(vec![0; 0x11_0000 / 64])
    }

    fn insert(&mut self, c: char) {
        let c = c as usize;
        self.0[c / 64] |= 1 << (c % 64);
    }

    fn contains(&self, c: u32) -> bool {
        let c = c as usize;
        c < 0x11_0000 && self.0[c / 64] & (1 << (c % 64)) != 0
    }

    /// Alguma faixa (inclusiva) tem caractere da página? Vazia = todas.
    fn any_in(&self, ranges: &[(u32, u32)]) -> bool {
        if ranges.is_empty() {
            return true;
        }
        ranges
            .iter()
            .any(|&(a, b)| (a..=b.min(0x10_ffff)).any(|c| self.contains(c)))
    }
}

/// Posição de um formato de fonte na preferência (menor é melhor).
fn format_rank(url: &str, format: Option<&str>) -> Option<u8> {
    let f = match format {
        Some(f) => f.to_string(),
        None => {
            let path = url
                .split(['?', '#'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let ext = path.rsplit('.').next().unwrap_or("");
            if let Some(rest) = url.strip_prefix("data:") {
                let mime = rest.split([';', ',']).next().unwrap_or("");
                mime.rsplit('/').next().unwrap_or("").to_string()
            } else {
                ext.to_string()
            }
        }
    };
    match f.as_str() {
        "woff2" | "woff2-variations" | "font/woff2" => Some(0),
        "woff" | "woff-variations" => Some(1),
        "truetype"
        | "opentype"
        | "ttf"
        | "otf"
        | "truetype-variations"
        | "opentype-variations"
        | "font-sfnt"
        | "sfnt" => Some(2),
        "embedded-opentype" | "eot" | "svg" | "collection" | "ttc" => None,
        _ => Some(3),
    }
}

/// Melhor origem de um `@font-face`: a URL de formato preferido; sem URL
/// suportada, os `local()` (o adaptador de texto usa o primeiro instalado).
fn best_source(src: &[FontSrc]) -> Option<FontSource> {
    let url = src
        .iter()
        .filter_map(|s| match s {
            FontSrc::Url { url, format } => format_rank(url, format.as_deref()).map(|r| (r, url)),
            FontSrc::Local(_) => None,
        })
        .min_by_key(|(r, _)| *r);
    if let Some((_, u)) = url {
        return Some(FontSource::Url(u.to_string()));
    }
    let local: Vec<String> = src
        .iter()
        .filter_map(|s| match s {
            FontSrc::Local(n) => Some(n.to_string()),
            _ => None,
        })
        .collect();
    (!local.is_empty()).then_some(FontSource::Local(local))
}

/// Busca e decodifica fontes em paralelo (até 16 buscas), chamando
/// `on_font` à medida que cada uma fica pronta. Pode rodar fora da thread
/// que tem a [`Page`].
pub fn fetch_fonts_each(
    reqs: &[FontRequest],
    loader: &dyn ResourceLoader,
    on_font: &(dyn Fn(WebFont) + Sync),
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    if reqs.is_empty() {
        return;
    }
    let share = crew::Share::new(
        FONT_FETCHERS,
        reqs.iter().map(|r| match &r.source {
            FontSource::Url(u) => origin_part(u),
            FontSource::Local(_) => "",
        }),
    );
    let used = AtomicUsize::new(0);
    let fetch_one = |r: &FontRequest| -> Option<WebFont> {
        let url = match &r.source {
            FontSource::Local(n) => {
                return Some(WebFont {
                    key: r.key(),
                    desc: r.desc.clone(),
                    data: FontData::Local(n.clone()),
                    display: r.display,
                    transfer: 0,
                    decode_us: 0,
                });
            }
            FontSource::Url(u) => u,
        };
        let bytes = if url.starts_with("data:") {
            allowed(loader, rush_csp::Kind::Font, url)?;
            decode_data_uri(url)?.0
        } else if let Some(r) = blob::resource(url) {
            if !url.starts_with(blob::FONT_BYTES) {
                allowed(loader, rush_csp::Kind::Font, url)?;
            }
            r.ok()?.body
        } else {
            let req = Request::font(url, r.referrer.as_deref());
            let res = loader.request(&req).ok()?;
            if !res.ok() {
                return None;
            }
            res.body
        };
        let t0 = Instant::now();
        let sfnt = rush_font::decode(&bytes).ok()?;
        let decode_us = t0.elapsed().as_micros() as u32;
        if used.fetch_add(sfnt.len(), Ordering::Relaxed) + sfnt.len() > FONT_BUDGET {
            return None;
        }
        Some(WebFont {
            key: r.key(),
            desc: r.desc.clone(),
            data: FontData::Sfnt(sfnt),
            display: r.display,
            transfer: bytes.len(),
            decode_us,
        })
    };
    std::thread::scope(|scope| {
        for _ in 0..reqs.len().min(FONT_FETCHERS) {
            scope.spawn(|| {
                while let Some((i, origin)) = share.take() {
                    if let Some(f) = fetch_one(&reqs[i]) {
                        on_font(f);
                    }
                    share.done(origin);
                }
            });
        }
    });
}

/// Busca e decodifica todas as fontes pedidas (ver [`fetch_fonts_each`]),
/// na ordem dos pedidos.
pub fn fetch_fonts(reqs: &[FontRequest], loader: &dyn ResourceLoader) -> Vec<WebFont> {
    let got = std::sync::Mutex::new(Vec::new());
    fetch_fonts_each(reqs, loader, &|f| {
        if let Ok(mut v) = got.lock() {
            v.push(f);
        }
    });
    let mut v = got.into_inner().unwrap_or_default();
    // Ordem estável (a ordem dos pedidos), para o registro ser determinístico.
    v.sort_by_key(|f| {
        reqs.iter()
            .position(|r| r.desc == f.desc)
            .unwrap_or(usize::MAX)
    });
    v
}

/// Um recurso que não passa pela porta de rede (`data:`) também segue a
/// política da página.
fn allowed(loader: &dyn ResourceLoader, kind: rush_csp::Kind, url: &str) -> Option<()> {
    let ok = loader
        .policy()
        .map_or(true, |p| p.fetch(kind, url, false, &Default::default()));
    ok.then_some(())
}

/// Documento carregado e pronto para diagramar.
pub struct Page {
    pub url: String,
    pub title: String,
    pub status: u16,
    pub doc: Document,
    pub sheets: Vec<Stylesheet>,
    pub stats: LoadStats,
    pub images: Images,
    pub frames: rush_layout::Frames,
    /// Faces que os scripts puseram em `document.fonts`.
    pub script_faces: Vec<rush_css::FontFace>,
    /// O documento é uma imagem aberta direto: o arquivo dela.
    pub doc_image: Option<FetchedImage>,
    /// `<script>` e `<style>` do HTML que a política da página barrou.
    pub blocked: HashSet<NodeId>,
    base: String,
    /// Codificação em que o documento veio.
    pub encoding: &'static Encoding,
    pictures: pictures::Pictures,
}

impl Page {
    /// Endereço base das URLs relativas do documento (`<base href>`).
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Página sem nada: fica no lugar da de verdade enquanto ela está
    /// emprestada.
    pub fn blank() -> Page {
        Page {
            url: String::new(),
            title: String::new(),
            status: 200,
            doc: Document::new(),
            sheets: Vec::new(),
            stats: LoadStats::default(),
            images: Images::new(),
            frames: Default::default(),
            script_faces: Vec::new(),
            doc_image: None,
            blocked: HashSet::new(),
            base: String::new(),
            encoding: &encoding::UTF_8,
            pictures: Default::default(),
        }
    }

    /// Monta uma página a partir de HTML já em memória.
    pub fn from_html(url: &str, html: &str, loader: &dyn ResourceLoader) -> Page {
        Self::from_html_depth(url, html, &encoding::UTF_8, loader, 0)
    }

    /// Documento de um `srcdoc` que fica dentro da página (`url` é a base
    /// dela): segue a política da página, sem mudá-la.
    pub fn from_srcdoc(url: &str, html: &str, loader: &dyn ResourceLoader) -> Page {
        Self::from_html_depth(url, html, &encoding::UTF_8, loader, 1)
    }

    fn from_html_depth(
        url: &str,
        html: &str,
        encoding: &'static Encoding,
        loader: &dyn ResourceLoader,
        depth: u8,
    ) -> Page {
        let t0 = Instant::now();
        let mut doc = rush_html::parse(html);
        let parse_ms = t0.elapsed().as_millis() as u32;
        let blocked = guard::screen(&mut doc, url, loader, depth == 0);

        let base = doc
            .find_element("base")
            .and_then(|b| doc.element(b))
            .and_then(|e| e.attr("href"))
            .and_then(|h| loader.resolve(url, h))
            .unwrap_or_else(|| url.to_string());

        let t1 = Instant::now();
        let sheets = collect_stylesheets(&doc, &base, encoding, loader, &blocked);
        css::load_shadow_sheets(&mut doc, &base, encoding, loader);
        let css_ms = t1.elapsed().as_millis() as u32;

        let mut frames = rush_layout::Frames::default();
        if depth < 2 {
            for n in doc.descendants(NodeId::ROOT) {
                if let Some(e) = doc.element(n).filter(|e| &*e.tag == "iframe") {
                    if let Some(srcdoc) = e.attr("srcdoc") {
                        let sub = Page::from_html_depth(&base, srcdoc, encoding, loader, depth + 1);
                        frames.insert(
                            n,
                            rush_layout::FrameDoc {
                                doc: sub.doc,
                                sheets: sub.sheets,
                                images: sub.images,
                                live: None,
                            },
                        );
                    }
                }
            }
        }

        let title = doc.title().unwrap_or_else(|| url.to_string());
        let stats = LoadStats {
            parse_ms,
            css_ms,
            bytes: html.len(),
            stylesheets: sheets.len(),
            nodes: doc.len(),
            ..Default::default()
        };
        let mut page = Page {
            script_faces: Vec::new(),
            url: url.to_string(),
            title,
            status: 200,
            doc,
            sheets,
            stats,
            images: Images::new(),
            doc_image: None,
            blocked,
            frames,
            base,
            encoding,
            pictures: Default::default(),
        };
        page.settle_pictures(1280.0, 800.0);
        page
    }

    /// Escolhe as imagens de `srcset` e `<picture>` para uma janela de `w`×`h`
    /// (só refaz o que mudou). Devolve os `<img>` que trocaram de imagem.
    pub fn settle_pictures(&mut self, w: f32, h: f32) -> Vec<NodeId> {
        let env = MediaEnv {
            width: w,
            height: h,
            dark: rush_css::prefers_dark(),
        };
        self.pictures.settle(&mut self.doc, &env)
    }

    fn default_styles(&self) -> Styles {
        let ctx = StyleContext {
            viewport_w: 1280.0,
            viewport_h: 800.0,
            dark: rush_css::prefers_dark(),
        };
        compute_styles(&self.doc, &self.sheets, &ctx)
    }

    /// Ícones da página, do melhor para o pior: os `<link rel="icon">` (de
    /// tamanho livre, depois o menor que baste para 32 px), `/favicon.ico` e
    /// o `apple-touch-icon`. Quem busca tenta um por um até um servir.
    pub fn favicon_urls(&self, loader: &dyn ResourceLoader) -> Vec<String> {
        if !self.url.starts_with("http://") && !self.url.starts_with("https://") {
            return Vec::new();
        }
        let env = MediaEnv {
            width: 1280.0,
            height: 800.0,
            dark: rush_css::prefers_dark(),
        };
        let mut found: Vec<(i32, String)> = Vec::new();
        let mut touch = None;
        for n in self.doc.descendants(NodeId::ROOT) {
            let Some(e) = self.doc.element(n).filter(|e| &*e.tag == "link") else {
                continue;
            };
            let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
            let is = |t: &str| rel.split_ascii_whitespace().any(|r| r == t);
            let href = e.attr("href").map(str::trim).filter(|h| !h.is_empty());
            let Some(url) = href.and_then(|h| loader.resolve(&self.base, h)) else {
                continue;
            };
            if is("apple-touch-icon") || is("apple-touch-icon-precomposed") {
                touch = Some(url);
                continue;
            }
            let media = e.attr("media").and_then(rush_css::parse_media_attr);
            if !is("icon") || media.is_some_and(|m| !m.matches(&env)) {
                continue;
            }
            let path = url.split(['?', '#']).next().unwrap_or("");
            let sizes = e.attr("sizes").unwrap_or("").to_ascii_lowercase();
            let side = sizes
                .split_ascii_whitespace()
                .filter_map(|s| s.split_once('x')?.0.parse::<i32>().ok())
                .max();
            let svg = e.attr("type").is_some_and(|t| t.contains("svg")) || path.ends_with(".svg");
            let score = match side {
                _ if svg || sizes.contains("any") => 10_000,
                Some(s) if s >= 32 => 9_000 - s.min(4_000),
                Some(s) => s,
                None => 4_000,
            };
            found.push((score, url));
        }
        // Entre iguais, vale o último declarado (como no Chrome).
        found.reverse();
        found.sort_by_key(|f| -f.0);
        let mut out: Vec<String> = found.into_iter().map(|f| f.1).collect();
        out.extend(loader.resolve(&self.url, "/favicon.ico"));
        out.extend(touch);
        let mut seen = std::collections::HashSet::new();
        out.retain(|u| seen.insert(u.clone()));
        out.truncate(6);
        out
    }

    /// Imagens e fontes que a página usa, com um só cálculo de estilos.
    pub fn subresource_requests(
        &self,
        loader: &dyn ResourceLoader,
    ) -> (Vec<ImageRequest>, Vec<FontRequest>) {
        self.subresource_requests_with(&self.default_styles(), loader)
    }

    /// Como [`Page::subresource_requests`], com os estilos já calculados.
    pub fn subresource_requests_with(
        &self,
        styles: &Styles,
        loader: &dyn ResourceLoader,
    ) -> (Vec<ImageRequest>, Vec<FontRequest>) {
        (
            self.image_requests_filtered(styles, loader, None),
            self.font_requests_with(styles),
        )
    }

    /// Faces `@font-face` que a página realmente usa: famílias citadas por
    /// elementos visíveis com texto, no peso/estilo que o CSS escolheria, e
    /// só as fatias de `unicode-range` com caracteres da página. A fatia
    /// latina vem primeiro.
    pub fn font_requests(&self) -> Vec<FontRequest> {
        self.font_requests_with(&self.default_styles())
    }

    /// Faces que a página passou a usar depois da carga (conteúdo ou folhas
    /// criados por JS) e que não estão em `seen` (ver [`FontRequest::key`]).
    pub fn font_requests_unseen(
        &self,
        styles: Option<&Styles>,
        seen: &HashSet<String>,
    ) -> Vec<FontRequest> {
        // Tudo já pedido, ou nada a pedir: nem percorre o documento.
        let faces: usize = self.sheets.iter().map(|s| s.font_faces.len()).sum();
        let faces = faces + self.script_faces.len();
        if faces == 0 || seen.iter().filter(|k| k.starts_with("font:")).count() >= faces {
            return Vec::new();
        }
        let mut reqs = match styles {
            Some(s) => self.font_requests_with(s),
            None => self.font_requests_with(&self.default_styles()),
        };
        reqs.retain(|r| !seen.contains(&r.key()));
        reqs
    }

    fn font_requests_with(&self, styles: &Styles) -> Vec<FontRequest> {
        let env = MediaEnv {
            width: 1280.0,
            height: 800.0,
            dark: rush_css::prefers_dark(),
        };
        // Todas as faces, na ordem das folhas.
        let faces: Vec<FontRequest> = self
            .sheets
            .iter()
            .flat_map(|s| &s.font_faces)
            .filter(|f| f.media.as_ref().map_or(true, |m| m.matches(&env)))
            .chain(&self.script_faces)
            .filter_map(|f| FontRequest::new(f, &self.url))
            .collect();
        if faces.is_empty() {
            return Vec::new();
        }
        // O texto dos `::before`/`::after` (ícones de fontes como a Font
        // Awesome) e o das shadow roots só existe no documento materializado.
        let gen = rush_style::materialize_pseudos(&self.doc, styles);
        let (doc, styles) = match &gen {
            Some((d, s)) => (d, s),
            None => (&self.doc, styles),
        };
        // Caracteres da página e combinações (famílias, peso, itálico) usadas
        // por elementos visíveis que têm texto.
        let mut chars = CharSet::new();
        let mut used: HashSet<([u32; 4], u16, u16, bool)> = HashSet::new();
        for n in doc.descendants(NodeId::ROOT) {
            let NodeData::Text(t) = doc.data(n) else {
                continue;
            };
            if t.trim().is_empty() {
                continue;
            }
            let Some(p) = doc.parent(n) else {
                continue;
            };
            let Some(s) = styles.get(p) else { continue };
            if s.display == Display::None {
                continue;
            }
            for c in t.chars() {
                chars.insert(c);
                // `text-transform` pode trocar a caixa.
                for u in c.to_uppercase().chain(c.to_lowercase()) {
                    chars.insert(u);
                }
            }
            used.insert((
                s.families,
                s.font_weight,
                wide(s.font_variants.stretch),
                s.italic,
            ));
        }
        // Controles de formulário mostram texto de atributos.
        for n in doc.descendants(NodeId::ROOT) {
            let Some(e) = doc.element(n) else {
                continue;
            };
            if !matches!(&*e.tag, "input" | "button" | "textarea" | "select") {
                continue;
            }
            let Some(s) = styles.get(n) else { continue };
            if s.display == Display::None {
                continue;
            }
            for v in [e.value(), e.attr("placeholder")].into_iter().flatten() {
                v.chars().for_each(|c| chars.insert(c));
            }
            used.insert((
                s.families,
                s.font_weight,
                wide(s.font_variants.stretch),
                s.italic,
            ));
        }
        let mut wanted = vec![false; faces.len()];
        for (families, weight, stretch, italic) in used {
            for fam in families.iter().copied().take_while(|&f| f != 0) {
                let of_family = faces
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.desc.family == fam)
                    .map(|(i, f)| (i, &f.desc));
                for i in rush_font::face::select(of_family, weight, stretch, italic) {
                    if chars.any_in(faces[i].desc.ranges.ranges()) {
                        wanted[i] = true;
                    }
                }
            }
        }
        let mut out: Vec<FontRequest> = faces
            .into_iter()
            .zip(wanted)
            .filter(|(_, w)| *w)
            .map(|(r, _)| r)
            .collect();
        // Mesma URL e descritores repetidos (folha incluída duas vezes).
        let mut seen = HashSet::new();
        out.retain(|r| seen.insert(r.key()));
        // Fatia latina primeiro.
        out.sort_by_key(|r| !r.desc.ranges.contains('a' as u32));
        out.truncate(MAX_FONTS);
        out
    }

    /// Imagens que a página usa (`<img>` e `url()` de fundo de elementos
    /// visíveis), já com o endereço absoluto.
    pub fn image_requests(&self, loader: &dyn ResourceLoader) -> Vec<ImageRequest> {
        self.image_requests_filtered(&self.default_styles(), loader, None)
    }

    /// Imagens ainda não incluídas em `exclude` (para buscar imagens inseridas
    /// dinamicamente sem repetir pedidos que já falharam).
    pub fn image_requests_unseen(
        &self,
        styles: Option<&Styles>,
        loader: &dyn ResourceLoader,
        exclude: &HashSet<String>,
    ) -> Vec<ImageRequest> {
        match styles {
            Some(s) => self.image_requests_filtered(s, loader, Some(exclude)),
            None => self.image_requests_filtered(&self.default_styles(), loader, Some(exclude)),
        }
    }

    /// Os elementos que podem mostrar uma figura com estes estilos, em ordem
    /// de documento.
    pub(crate) fn image_nodes(&self, styles: &Styles) -> Vec<NodeId> {
        let shows = |n: &NodeId| {
            let Some(e) = self.doc.element(*n) else {
                return false;
            };
            let mut any = matches!(&*e.tag, "img" | "object" | "embed" | "video");
            if let Some(s) = styles.get(*n).filter(|_| !any) {
                each_style_image(s, &mut |_, _| any = true);
            }
            any
        };
        let mut all = self.doc.deep_nodes();
        all.retain(shows);
        all
    }

    /// Chaves de imagens dos `nodes` ([`Live::image_nodes`]) que estão
    /// próximos da faixa vertical `[y_min, y_max]` do documento (para LRU e
    /// re-decodificação), das mais perto de `view` para as mais longe. `place` diz onde cada caixa
    /// aparece (um carrossel anda por transformação).
    pub fn viewport_image_keys(
        &self,
        nodes: &[NodeId],
        styles: &Styles,
        anchors: &rush_dom::NodeMap<Anchor>,
        place: &dyn Fn(NodeId, rush_gfx::Rect) -> rush_gfx::Rect,
        view: rush_gfx::Rect,
        (y_min, y_max): (f32, f32),
    ) -> Vec<String> {
        // Distância até a vista e ordem no documento. Uma imagem usada em
        // vários lugares vale pelo mais perto.
        let mut near: std::collections::HashMap<String, (f32, usize)> = Default::default();
        for &n in nodes {
            let Some(a) = anchors.get(&n) else { continue };
            let Some(e) = self.doc.element(n) else {
                continue;
            };
            let Some(s) = styles.get(n) else { continue };
            if s.display == Display::None {
                continue;
            }
            let mut far = 0.0;
            if !a.fixed {
                if a.rect.y + a.rect.h < y_min || a.rect.y > y_max {
                    continue;
                }
                let r = place(n, a.rect);
                let gap = |a: f32, b: f32, lo: f32, hi: f32| (lo - b).max(a - hi).max(0.0);
                far = gap(r.x, r.x + r.w, view.x, view.x + view.w)
                    + gap(r.y, r.y + r.h, view.y, view.y + view.h);
            }
            let mut push = |k: &str| match near.get_mut(k) {
                Some(v) => v.0 = v.0.min(far),
                None => {
                    let i = near.len();
                    near.insert(k.to_string(), (far, i));
                }
            };
            if matches!(&*e.tag, "img" | "object" | "embed") {
                if let Some(k) = img_key(e) {
                    push(k);
                }
            } else if &*e.tag == "video" {
                if let Some(p) = e.attr("poster").map(str::trim).filter(|s| !s.is_empty()) {
                    push(p);
                }
            }
            each_style_image(s, &mut |u, _| push(u));
        }
        let mut out: Vec<(String, (f32, usize))> = near.into_iter().collect();
        out.sort_by(|a, b| a.1 .0.total_cmp(&b.1 .0).then(a.1 .1.cmp(&b.1 .1)));
        out.into_iter().map(|v| v.0).collect()
    }

    /// Pedidos de imagens (`loading="lazy"` ou ainda não pedidas) que
    /// entraram na faixa `[y_min, y_max]`.
    pub fn viewport_image_requests(
        &self,
        nodes: &[NodeId],
        styles: &Styles,
        anchors: &rush_dom::NodeMap<Anchor>,
        loader: &dyn ResourceLoader,
        exclude: &HashSet<String>,
        (y_min, y_max): (f32, f32),
    ) -> Vec<ImageRequest> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &n in nodes {
            let Some(a) = anchors.get(&n) else { continue };
            if !a.fixed && (a.rect.y + a.rect.h < y_min || a.rect.y > y_max) {
                continue;
            }
            let Some(e) = self.doc.element(n) else {
                continue;
            };
            let Some(s) = styles.get(n) else { continue };
            if s.display == Display::None {
                continue;
            }
            if matches!(&*e.tag, "img" | "object" | "embed") && self.may_embed(e, loader) {
                if let Some(k) = img_key(e) {
                    if !self.images.contains_key(k)
                        && !exclude.contains(k)
                        && seen.insert(k.to_string())
                    {
                        let url = if k.starts_with("data:") {
                            Some(k.to_string())
                        } else {
                            loader.resolve(&self.base, k)
                        };
                        if let Some(url) = url {
                            let tw = (a.rect.w.ceil() as u32).clamp(1, MAX_IMAGE_SIDE);
                            let th = (a.rect.h.ceil() as u32).clamp(1, MAX_IMAGE_SIDE);
                            out.push(ImageRequest {
                                key: k.to_string(),
                                url,
                                referrer: Some(self.url.clone()),
                                target_px: (a.rect.w >= 1.0 && a.rect.h >= 1.0).then_some((tw, th)),
                                lazy: false,
                                initiator: "img",
                            });
                        }
                    }
                }
            }
        }
        out
    }

    /// `<object>` e `<embed>` têm uma regra só deles (`object-src`).
    fn may_embed(&self, e: &rush_dom::ElementData, loader: &dyn ResourceLoader) -> bool {
        let policy = loader.policy().filter(|p| &*e.tag != "img" && p.any());
        let (Some(p), Some(k)) = (policy, img_key(e)) else {
            return true;
        };
        let url = loader.resolve(&self.base, k).unwrap_or_else(|| k.into());
        p.allows(rush_csp::Kind::Object, &url, &Default::default())
    }

    fn image_requests_filtered(
        &self,
        styles: &Styles,
        loader: &dyn ResourceLoader,
        exclude: Option<&HashSet<String>>,
    ) -> Vec<ImageRequest> {
        let mut seen = HashSet::new();
        let mut out: Vec<ImageRequest> = Vec::new();
        let mut want = |key: &str, target_px, lazy: bool, initiator| {
            if out.len() < MAX_IMAGES
                && !self.images.contains_key(key)
                && !exclude.is_some_and(|e| e.contains(key))
                && seen.insert(key.to_string())
            {
                let url = if key.starts_with("data:") {
                    Some(key.to_string())
                } else {
                    loader.resolve(&self.base, key)
                };
                if let Some(url) = url {
                    out.push(ImageRequest {
                        key: key.to_string(),
                        url,
                        referrer: Some(self.url.clone()),
                        target_px,
                        lazy,
                        initiator,
                    });
                }
            }
        };
        let attr_px = |e: &rush_dom::ElementData, name: &str| -> Option<u32> {
            e.attr(name)
                .map(str::trim)
                .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
                .filter(|v| *v >= 1.0 && v.is_finite())
                .map(|v| (v.ceil() as u32).clamp(1, MAX_IMAGE_SIDE))
        };
        let len_px = |l: rush_style::Len| -> Option<u32> {
            match l {
                rush_style::Len::Px(v) if v >= 1.0 && v.is_finite() => {
                    Some((v.ceil() as u32).clamp(1, MAX_IMAGE_SIDE))
                }
                _ => None,
            }
        };
        let shadow = self.doc.shadows().values().copied();
        let mut quiet: HashSet<&str> = HashSet::new();
        for n in std::iter::once(NodeId::ROOT)
            .chain(shadow)
            .flat_map(|r| self.doc.descendants(r))
        {
            let Some(e) = self.doc.element(n) else {
                continue;
            };
            let Some(s) = styles.get(n) else { continue };
            if s.display == Display::None {
                continue;
            }
            let silent = |n: &str| n.trim().eq_ignore_ascii_case("no-referrer");
            if e.attr("referrerpolicy").is_some_and(silent) {
                quiet.extend(img_key(e));
            }
            let lazy = e
                .attr("loading")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("lazy"));
            let tw = len_px(s.width).or_else(|| attr_px(e, "width"));
            let th = len_px(s.height).or_else(|| attr_px(e, "height"));
            let target = |tw: Option<u32>, th: Option<u32>| match (tw, th) {
                (Some(w), Some(h)) => Some((w, h)),
                (Some(w), None) => Some((w, MAX_IMAGE_SIDE)),
                (None, Some(h)) => Some((MAX_IMAGE_SIDE, h)),
                (None, None) => None,
            };
            let target_px = target(tw, th);
            if matches!(&*e.tag, "img" | "object" | "embed") && self.may_embed(e, loader) {
                if let Some(k) = img_key(e) {
                    want(k, target_px, lazy, "img");
                }
            } else if &*e.tag == "video" {
                if let Some(p) = e.attr("poster").map(str::trim).filter(|s| !s.is_empty()) {
                    want(p, target_px, false, "video");
                }
            }
            each_style_image(s, &mut |u, own| {
                if std::ptr::eq(own, s) {
                    want(u, target_px, false, "css");
                } else {
                    want(
                        u,
                        target(len_px(own.width), len_px(own.height)),
                        false,
                        "css",
                    );
                }
            });
        }
        for r in out.iter_mut().filter(|r| quiet.contains(r.key.as_str())) {
            r.referrer = None;
        }
        out
    }

    /// Busca e decodifica as imagens da página (ver [`fetch_images`]) e
    /// subdocumentos `<iframe>`.
    pub fn fetch_images(
        &mut self,
        loader: &dyn ResourceLoader,
        decoder: Option<&dyn ImageDecoder>,
    ) {
        let t0 = Instant::now();
        let reqs = self.image_requests(loader);
        let got = fetch_images(&reqs, loader, decoder);
        self.images.extend(got);
        let iframe_nodes: Vec<(NodeId, String)> = self
            .doc
            .descendants(NodeId::ROOT)
            .filter_map(|n| {
                let e = self.doc.element(n).filter(|e| &*e.tag == "iframe")?;
                if self.frames.contains_key(&n) {
                    return None;
                }
                let src = e
                    .attr("src")
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("about:blank"))?;
                let abs = loader.resolve(&self.base, src)?;
                Some((n, abs))
            })
            .take(8)
            .collect();
        for (n, abs) in iframe_nodes {
            if let Ok(r) = loader.fetch_subresource(&abs) {
                let (html, enc) = decode_in(&r.body, &r.content_type, None);
                let mut sub = Page::from_html_depth(&abs, &html, enc, loader, 1);
                let sreqs = sub.image_requests(loader);
                let sgot = fetch_images(&sreqs, loader, decoder);
                sub.images.extend(sgot);
                self.frames.insert(
                    n,
                    rush_layout::FrameDoc {
                        doc: sub.doc,
                        sheets: sub.sheets,
                        images: sub.images,
                        live: None,
                    },
                );
            }
        }
        self.stats.images = self.images.len();
        self.stats.image_ms = t0.elapsed().as_millis() as u32;
    }

    /// Calcula estilos e layout para uma largura de viewport (px CSS).
    pub fn layout(&self, width: f32, height: f32, m: &dyn TextMeasurer) -> LayoutTree {
        let ctx = StyleContext {
            viewport_w: width,
            viewport_h: height,
            dark: rush_css::prefers_dark(),
        };
        let styles = compute_styles(&self.doc, &self.sheets, &ctx);
        rush_layout::layout_with_frames(
            &self.doc,
            &styles,
            width,
            height,
            m,
            &self.images,
            Some(&self.frames),
            [0.0, 0.0],
            &rush_dom::NodeMap::default(),
        )
    }

    /// Resolve um link relativo ao documento (respeitando `<base>`).
    pub fn resolve(&self, href: &str, loader: &dyn ResourceLoader) -> Option<String> {
        loader.resolve(&self.base, &self.encoding.encode_query(href))
    }

    /// Diagrama e pagina a página para impressão (`@media print`, `@page`,
    /// quebras), com os links já absolutos.
    pub fn print(
        &self,
        m: &dyn TextMeasurer,
        o: &print::PrintOptions,
        loader: &dyn ResourceLoader,
    ) -> print::PrintDoc {
        print::paginate(
            &self.doc,
            &self.sheets,
            &self.images,
            Some(&self.frames),
            m,
            o,
            &|h| self.resolve(h, loader),
        )
    }

    /// Bytes JPEG originais das imagens da página (para o PDF levar o JPEG
    /// como está, sem recomprimir): busca de novo pela porta de E/S (em
    /// geral do cache) só as imagens opacas e não minúsculas.
    pub fn jpeg_source<'a>(
        &'a self,
        loader: &'a dyn ResourceLoader,
    ) -> impl Fn(&Arc<rush_gfx::Image>) -> Option<Arc<[u8]>> + 'a {
        let memo: std::cell::RefCell<std::collections::HashMap<usize, Option<Arc<[u8]>>>> =
            Default::default();
        move |img: &Arc<rush_gfx::Image>| {
            let key = Arc::as_ptr(img) as usize;
            if let Some(v) = memo.borrow().get(&key) {
                return v.clone();
            }
            let got = (|| {
                if img.width < 32 || img.height < 32 || img.px.iter().any(|&p| p >> 24 != 255) {
                    return None;
                }
                let (src, _) = self
                    .images
                    .iter()
                    .find(|(_, p)| Arc::ptr_eq(&p.image, img))?;
                let url = if src.starts_with("data:") {
                    src.to_string()
                } else {
                    self.resolve(src, loader)?
                };
                let r = loader.fetch_subresource(&url).ok()?;
                r.body.starts_with(&[0xFF, 0xD8]).then(|| Arc::from(r.body))
            })();
            memo.borrow_mut().insert(key, got.clone());
            got
        }
    }
}

#[derive(Debug, Clone)]
pub enum LoadError {
    Network(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Network(e) => f.write_str(e),
        }
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Busca `url` e monta a página (só imagens SVG, que o motor decodifica).
pub fn load(url: &str, loader: &dyn ResourceLoader) -> Result<Page, LoadError> {
    load_with(url, loader, None)
}

/// Busca `url`, monta a página e busca as imagens dela.
pub fn load_with(
    url: &str,
    loader: &dyn ResourceLoader,
    decoder: Option<&dyn ImageDecoder>,
) -> Result<Page, LoadError> {
    let mut page = load_document(url, loader, decoder)?;
    page.fetch_images(loader, decoder);
    let reqs = page.sprite_requests(loader, &HashSet::new());
    fetch_sprites(&reqs, loader, &mut |file, doc| page.add_sprite(&file, doc));
    Ok(page)
}

/// Um arquivo deste tipo abre como documento (e não num leitor nosso)?
pub fn is_markup(content_type: &str, body: &[u8]) -> bool {
    let mime = content_type.split(';').next().unwrap_or("").trim();
    let mime = mime.to_ascii_lowercase();
    mime.is_empty()
        || mime.contains("html")
        || mime.contains("xml")
        || (mime == "application/octet-stream" && body.iter().take(512).any(|&b| b == b'<'))
}

/// Busca `url` e monta a página sem buscar as imagens que ela referencia,
/// para mostrar o texto antes (ver [`Page::image_requests`]). Uma URL que é
/// ela própria uma imagem já vem decodificada.
pub fn load_document(
    url: &str,
    loader: &dyn ResourceLoader,
    decoder: Option<&dyn ImageDecoder>,
) -> Result<Page, LoadError> {
    let t0 = Instant::now();
    let res = loader.fetch(url).map_err(LoadError::Network)?;
    let fetch_ms = t0.elapsed().as_millis() as u32;
    let ct = res.content_type.to_ascii_lowercase();
    let mime = ct.split(';').next().unwrap_or("").trim();
    let mut encoding = &encoding::UTF_8;
    let mut read = || {
        let (text, e) = decode_in(&res.body, &ct, None);
        encoding = e;
        text
    };
    let html = if is_markup(&ct, &res.body) {
        read()
    } else if mime.starts_with("text/") || mime.contains("json") || mime.contains("javascript") {
        format!("<pre>{}</pre>", escape_html(&read()))
    } else if mime.starts_with("image/") {
        if let Some(pic) = picture_from_bytes(&res.body, &ct, decoder) {
            let name = res.url.rsplit('/').next().unwrap_or("imagem");
            let html = format!(
                "<title>{}</title><body style='margin:0;background:#1b1b1f;min-height:100vh;\
                 display:flex;align-items:center;justify-content:center'>\
                 <img src='rush-image' style='max-width:100%;height:auto'>",
                escape_html(name)
            );
            let mut page = Page::from_html(&res.url, &html, loader);
            let bytes: Arc<[u8]> = res.body.clone().into();
            page.doc_image = Some(FetchedImage {
                key: "rush-image".into(),
                url: res.url.clone(),
                referrer: None,
                content_type: ct.clone(),
                animated: decoder
                    .is_some_and(|d| d.is_animated(&bytes))
                    .then(|| bytes.clone()),
                raw: Some(bytes),
                target_px: None,
                picture: pic.clone(),
            });
            page.images.insert("rush-image".into(), pic);
            page.status = res.status;
            page.stats.fetch_ms = fetch_ms;
            page.stats.bytes = res.body.len();
            page.stats.images = 1;
            return Ok(page);
        }
        format!(
            "<title>Imagem</title><body style='text-align:center;padding-top:80px;color:#555;font-family:sans-serif'>\
             <h2>Imagem ({})</h2><p>O Rush ainda não decodifica imagens.</p>",
            escape_html(mime)
        )
    } else {
        format!(
            "<title>Arquivo</title><body style='padding:40px;font-family:sans-serif'><h2>Conteúdo não exibível</h2>\
             <p>Tipo: <code>{}</code> · {} bytes. Downloads ainda não são suportados.</p>",
            escape_html(mime),
            res.body.len()
        )
    };
    let mut page = Page::from_html_depth(&res.url, &html, encoding, loader, 0);
    page.status = res.status;
    page.stats.fetch_ms = fetch_ms;
    page.stats.bytes = res.body.len();
    Ok(page)
}

/// Decodifica bytes de imagem: SVG com o rasterizador próprio, o resto pela
/// porta [`ImageDecoder`] usando `decode_scaled` quando há tamanho alvo (ou o
/// teto do viewport por padrão).
fn picture_from_bytes(
    bytes: &[u8],
    content_type: &str,
    decoder: Option<&dyn ImageDecoder>,
) -> Option<Picture> {
    picture_from_bytes_scaled(bytes, content_type, decoder, None)
}

pub(crate) fn picture_from_bytes_scaled(
    bytes: &[u8],
    content_type: &str,
    decoder: Option<&dyn ImageDecoder>,
    target_px: Option<(u32, u32)>,
) -> Option<Picture> {
    if is_svg(bytes, content_type) {
        return svg_picture(&String::from_utf8_lossy(bytes), target_px);
    }
    let dec = decoder?;
    let dims = dec.dimensions(bytes);
    let (mw, mh) = match (target_px, dims) {
        (Some(t), Some(d)) if d.0 > 0 && d.1 > 0 => covering(d, t),
        (t, _) => t.unwrap_or(DEFAULT_VIEWPORT_CAP),
    };
    let mw = mw.clamp(1, MAX_IMAGE_SIDE);
    let mh = mh.clamp(1, MAX_IMAGE_SIDE);
    let img = dec.decode_scaled(bytes, mw, mh)?;
    let (w, h) = match dims {
        Some((ow, oh)) if ow > 0 && oh > 0 => (ow as f32, oh as f32),
        _ => (img.width as f32, img.height as f32),
    };
    if w < 1.0 || h < 1.0 {
        return None;
    }
    Some(Picture {
        svg_meet: false,
        ratio_only: false,
        image: Arc::new(img.downscale(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE)),
        width: w,
        height: h,
    })
}

/// Em que tamanho decodificar uma imagem de `w` × `h` para ela cobrir uma
/// caixa sem ser esticada: nunca maior do que é. Um lado no teto é um lado
/// que não se sabe. Só caber na caixa não basta: `object-fit: cover` mostra
/// uma parte da imagem, e a caixa de quem ainda não chegou é menor.
fn covering((w, h): (u32, u32), (bw, bh): (u32, u32)) -> (u32, u32) {
    let by = |known: u32, side: u32| (known < MAX_IMAGE_SIDE).then(|| known as f32 / side as f32);
    let k = match (by(bw, w), by(bh, h)) {
        (Some(a), Some(b)) => a.max(b),
        (a, b) => a.or(b).unwrap_or(1.0),
    };
    let fit = |side: u32| ((side as f32 * k.min(1.0)).ceil() as u32).clamp(1, side);
    (fit(w), fit(h))
}

/// Tamanho natural (px) de uma imagem, sem desenhá-la.
pub fn image_size(
    bytes: &[u8],
    content_type: &str,
    decoder: Option<&dyn ImageDecoder>,
) -> Option<(f32, f32)> {
    if is_svg(bytes, content_type) {
        let doc = rush_html::parse(&String::from_utf8_lossy(bytes));
        let e = doc.element(doc.find_element("svg")?)?;
        return Some(svg_size(e).0);
    }
    let (w, h) = decoder?.dimensions(bytes)?;
    (w > 0 && h > 0).then_some((w as f32, h as f32))
}

fn is_svg(bytes: &[u8], content_type: &str) -> bool {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_ascii_lowercase();
    content_type.contains("svg") || head.contains("<svg")
}

/// Um ícone de site: quadrado, com até `side` px de lado e a imagem (raster ou
/// SVG) centralizada.
pub fn icon_from_bytes(
    bytes: &[u8],
    content_type: &str,
    decoder: &dyn ImageDecoder,
    side: u32,
) -> Option<Image> {
    let pic = picture_from_bytes_scaled(bytes, content_type, Some(decoder), Some((side, side)))?;
    let img = Arc::unwrap_or_clone(pic.image).downscale(side, side);
    let (w, h) = (img.width, img.height);
    if w == h || w == 0 || h == 0 {
        return (w > 0 && h > 0).then_some(img);
    }
    let n = w.max(h);
    let mut px = vec![0u32; (n * n) as usize];
    let (dx, dy) = ((n - w) / 2, (n - h) / 2);
    for y in 0..h {
        let to = ((y + dy) * n + dx) as usize;
        let from = (y * w) as usize;
        px[to..to + w as usize].copy_from_slice(&img.px[from..from + w as usize]);
    }
    Some(Image {
        width: n,
        height: n,
        px,
    })
}

/// Elementos de `doc` que desenham alguma das imagens `keys` (as chaves de
/// [`Page::images`]): os que precisam de layout quando elas chegam.
pub fn image_users(doc: &Document, styles: &Styles, keys: &HashSet<String>) -> Vec<NodeId> {
    let shadow = doc.shadows().values().copied();
    // Vizinhos costumam dividir o estilo: olhado uma vez só.
    let mut last: Option<(*const ComputedStyle, bool)> = None;
    std::iter::once(NodeId::ROOT)
        .chain(shadow)
        .flat_map(|r| doc.descendants(r))
        .filter(|&n| {
            let Some(e) = doc.element(n) else {
                return false;
            };
            let own = match &*e.tag {
                "img" | "object" | "embed" => img_key(e),
                "video" => e.attr("poster").map(str::trim),
                _ => None,
            };
            if own.is_some_and(|k| keys.contains(k)) {
                return true;
            }
            let Some(s) = styles.get(n) else {
                return false;
            };
            if let Some((p, hit)) = last {
                if std::ptr::eq(p, s) {
                    return hit;
                }
            }
            let mut hit = false;
            each_style_image(s, &mut |u, _| hit |= keys.contains(u));
            last = Some((s, hit));
            hit
        })
        .collect()
}

/// Imagens que os estilos de um elemento usam (fundo, máscara, marcador de
/// lista, `content`), inclusive as do `::before` e do `::after`, com o estilo
/// de onde cada uma saiu.
fn each_style_image(s: &ComputedStyle, f: &mut dyn FnMut(&str, &ComputedStyle)) {
    let layers = s.bg_layers.iter().flat_map(|l| l.iter());
    let masks = s.mask.iter().flat_map(|m| m.images.iter().flatten());
    let border = s.ext().border_image.iter().flat_map(|b| b.source.iter());
    for l in layers.chain(masks).chain(border) {
        if let BgImage::Url(u) = l {
            f(u, s);
        }
    }
    if let Some(u) = s.inh.as_ref().and_then(|i| i.list_style_image.as_deref()) {
        f(u, s);
    }
    let Some(p) = s.pseudo.as_deref() else {
        return;
    };
    for p in [&p.before, &p.after].into_iter().flatten() {
        for c in p.ext().content.as_deref().unwrap_or(&[]) {
            if let ContentItem::Url(u) = c {
                f(u, p);
            }
        }
        each_style_image(p, f);
    }
}

/// Um arquivo SVG em pixels, no dobro do tamanho dele. `None` se não é um.
pub fn svg_image(bytes: &[u8]) -> Option<Arc<Image>> {
    svg_picture(&String::from_utf8_lossy(bytes), None).map(|p| p.image)
}

/// Tamanho natural de um `<svg>`, o `viewBox` e se é só dele que o tamanho
/// sai.
fn svg_size(e: &rush_dom::ElementData) -> ((f32, f32), Vec<f32>, bool) {
    let num = |n: &str| {
        e.attr(n)
            .map(str::trim)
            .filter(|v| !v.ends_with('%'))
            .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
            .filter(|v| *v > 0.0)
    };
    let vb: Vec<f32> = e
        .attr("viewBox")
        .or_else(|| e.attr("viewbox"))
        .map(|v| {
            v.split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter_map(|n| n.parse().ok())
                .collect()
        })
        .unwrap_or_default();
    let ratio = (vb.len() == 4 && vb[3] > 0.0).then(|| vb[2] / vb[3]);
    let (w, h) = match (num("width"), num("height"), ratio) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some(r)) => (w, w / r),
        (None, Some(h), Some(r)) => (h * r, h),
        // Só proporção: o que cabe em 300 × 150.
        (None, None, Some(r)) if r > 2.0 => (300.0, 300.0 / r),
        (None, None, Some(r)) => (150.0 * r, 150.0),
        (w, h, None) => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
    };
    let ratio_only = ratio.is_some() && num("width").is_none() && num("height").is_none();
    ((w, h), vb, ratio_only)
}

/// Rasteriza um documento SVG no dobro do tamanho intrínseco.
fn svg_picture(text: &str, target: Option<(u32, u32)>) -> Option<Picture> {
    let doc = rush_html::parse(text);
    let root = doc.find_element("svg")?;
    let e = doc.element(root)?;
    let ((w, h), vb, ratio_only) = svg_size(e);
    // Desenha no dobro do tamanho em que vai aparecer, se já se sabe.
    let (mut dw, mut dh) = if ratio_only { (vb[2], vb[3]) } else { (w, h) };
    if let Some((tw, th)) = target {
        let grow = (tw as f32 / dw).min(th as f32 / dh).max(1.0);
        (dw, dh) = (dw * grow, dh * grow);
    }
    let k = 2.0f32.min(2048.0 / dw.max(dh).max(1.0));
    let (pw, ph) = (
        (dw * k).ceil().max(1.0) as u32,
        (dh * k).ceil().max(1.0) as u32,
    );
    // Só faz a cascata se o desenho traz a própria folha de estilos.
    let sheets: Vec<_> = doc
        .descendants(root)
        .filter(|&n| doc.is_tag(n, "style"))
        .map(|n| rush_css::parse_stylesheet(&doc.text_content(n)))
        .collect();
    let img = if sheets.is_empty() {
        rush_svg::rasterize(&doc, root, pw, ph, Color::BLACK)
    } else {
        let ctx = StyleContext {
            viewport_w: w,
            viewport_h: h,
            dark: rush_css::prefers_dark(),
        };
        let styles = compute_styles(&doc, &sheets, &ctx);
        rush_layout::raster_svg(&doc, &styles, root, pw, ph, None, Color::BLACK, None)
    };
    let meet = vb.len() == 4
        && !e
            .attr("preserveAspectRatio")
            .or_else(|| e.attr("preserveaspectratio"))
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"));
    Some(Picture {
        svg_meet: meet,
        ratio_only,
        image: Arc::new(img),
        width: w,
        height: h,
    })
}

/// Conteúdo de uma URL `data:` (RFC 2397 e Fetch § 6): o tipo, com os
/// parâmetros, e os bytes.
pub fn data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split('#').next()?.split_once(',')?;
    let meta = meta.trim();
    let (kind, b64) = match meta.rsplit_once(';') {
        Some((k, last)) if last.trim().eq_ignore_ascii_case("base64") => (k.trim(), true),
        _ => (meta, false),
    };
    let kind = match kind {
        "" => "text/plain;charset=US-ASCII".to_string(),
        k if k.starts_with(';') => format!("text/plain{k}"),
        k => k.to_string(),
    };
    let bytes = percent_decode(data);
    if b64 {
        return Some((kind, base64(std::str::from_utf8(&bytes).ok()?)?));
    }
    Some((kind, bytes))
}

/// `data:[<mime>][;base64],<dados>`.
pub fn decode_data_uri(uri: &str) -> Option<(Vec<u8>, String)> {
    let rest = uri.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.split(';').next().unwrap_or("").to_string();
    let bytes = if meta.ends_with(";base64") {
        base64(data)?
    } else {
        percent_decode(data)
    };
    Some((bytes, mime))
}

fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Torna absolutas as `url()` de uma folha (relativas à própria folha), para
/// que a chave da imagem seja a mesma no layout e na busca.
fn absolutize_urls(sheet: &mut Stylesheet, base: &str, loader: &dyn ResourceLoader) {
    fn walk(vals: &mut [Value], base: &str, loader: &dyn ResourceLoader) {
        for v in vals.iter_mut() {
            let url = match v {
                Value::Url(u) => Some(u.to_string()),
                Value::Func(f, args) if f.eq_ignore_ascii_case("url") => match args.first() {
                    Some(Value::Str(u)) => Some(u.to_string()),
                    _ => None,
                },
                Value::Func(_, args) => {
                    walk(args, base, loader);
                    None
                }
                _ => None,
            };
            if let Some(u) = url {
                if !u.starts_with("data:") {
                    if let Some(abs) = loader.resolve(base, &u) {
                        *v = Value::Url(abs.into());
                    }
                }
            }
        }
    }
    for rule in std::sync::Arc::make_mut(&mut sheet.rules) {
        for d in &mut rule.declarations {
            if d.name.contains("background")
                || d.name.contains("image")
                || &*d.name == "content"
                || d.name.starts_with("--")
            {
                walk(&mut d.value, base, loader);
            }
        }
    }
    // `src` de `@font-face` também é relativo à folha.
    for ff in &mut sheet.font_faces {
        for s in &mut ff.src {
            if let FontSrc::Url { url, .. } = s {
                if !url.starts_with("data:") {
                    if let Some(abs) = loader.resolve(base, url) {
                        *url = abs.into();
                    }
                }
            }
        }
    }
}

/// Decodifica bytes de texto que não pertencem a nenhuma página (ver
/// [`decode_in`]).
pub fn decode_text(bytes: &[u8], content_type: &str) -> String {
    decode_in(bytes, content_type, None).0
}

/// Decodifica bytes de texto: vale a marca de ordem, o `charset` do
/// cabeçalho, o que o próprio texto declara (`<meta>`, `@charset`) e, sem
/// nada disso, a codificação da página que o usa (ou um palpite). Devolve
/// também a codificação.
pub fn decode_in(
    bytes: &[u8],
    content_type: &str,
    page: Option<&'static Encoding>,
) -> (String, &'static Encoding) {
    if let Some((e, n)) = Encoding::bom(bytes) {
        return (e.decode(&bytes[n..]), e);
    }
    let kind = content_type.to_ascii_lowercase();
    let is = |k: &str| kind.contains(k);
    let e = encoding::label_after_charset(content_type)
        .and_then(Encoding::from_label)
        .or_else(|| {
            if is("css") {
                let rest = bytes.strip_prefix(b"@charset \"")?;
                let end = rest.iter().take(64).position(|&c| c == b'"')?;
                Encoding::from_label(std::str::from_utf8(&rest[..end]).ok()?)
            } else if ["script", "json", "text/plain"].iter().any(|k| is(k)) {
                // Num script, `charset=` é uma string qualquer.
                None
            } else {
                encoding::declared(bytes)
            }
        })
        .or(page)
        .unwrap_or_else(|| encoding::guess(bytes));
    (e.decode(bytes), e)
}

enum SheetSource {
    Inline(String),
    Link(String, rush_csp::Asker),
}

/// Coleta `<style>` e `<link rel=stylesheet>` em ordem de documento.
/// Folhas externas (e seus `@import`) são baixadas em paralelo.
fn collect_stylesheets(
    doc: &Document,
    base: &str,
    encoding: &'static Encoding,
    loader: &dyn ResourceLoader,
    blocked: &HashSet<NodeId>,
) -> Vec<Stylesheet> {
    let mut sources = Vec::new();
    // Condição de mídia de cada origem só de impressão (alinhado a `sources`).
    let mut print_media: Vec<Option<rush_css::Media>> = Vec::new();
    for n in doc.descendants(NodeId::ROOT) {
        let Some(e) = doc.element(n) else { continue };
        // Folhas dentro de `<noscript>` só valem sem JS (evita `body{opacity:0}` em accounts.google.com).
        let mut in_noscript = false;
        let mut cur = doc.parent(n);
        while let Some(p) = cur {
            if doc.is_tag(p, "noscript") {
                in_noscript = true;
                break;
            }
            cur = doc.parent(p);
        }
        if in_noscript {
            continue;
        }
        let media_ok = e.attr("media").map_or(true, |m| {
            let m = m.to_ascii_lowercase();
            !(m.contains("print") || m.contains("speech"))
                || m.contains("screen")
                || m.contains("all")
        });
        // Folhas só de impressão (`media="print"`) entram com a condição
        // de mídia nas regras: valem na cascata da impressão e nunca na tela.
        let print_only = if media_ok {
            None
        } else {
            match e.attr("media").and_then(rush_css::parse_media_attr) {
                Some(m) if e.attr("media").is_some_and(|v| v.contains("print")) => Some(m),
                _ => continue,
            }
        };
        let before = sources.len();
        match &*e.tag {
            "style" if blocked.contains(&n) => sources.push(SheetSource::Inline(String::new())),
            "style" => sources.push(SheetSource::Inline(doc.text_content(n))),
            "link" => {
                let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
                let is_sheet = rel.split_ascii_whitespace().any(|r| r == "stylesheet")
                    && !rel.split_ascii_whitespace().any(|r| r == "alternate");
                if is_sheet {
                    if let Some(url) = e.attr("href").and_then(|h| loader.resolve(base, h)) {
                        sources.push(SheetSource::Link(url, asker_of(e, true)));
                    }
                }
            }
            _ => {}
        }
        if sources.len() > before {
            print_media.push(print_only);
        }
    }

    let fetch_css = |url: &str, by: &rush_csp::Asker| -> Option<String> {
        let mut req = Request::subresource(url, Destination::Style, Some(base));
        req.asker = by.clone();
        let res = loader.request(&req).ok()?;
        if !res.ok() {
            return None;
        }
        Some(decode_in(&res.body, &res.content_type(), Some(encoding)).0)
    };

    // Busca as externas (e o que cada folha importa) em paralelo,
    // preservando a ordem. As threads passam quase o tempo todo esperando a
    // rede: com poucas, um site de vinte folhas as buscaria em três levas.
    let jobs: Vec<usize> = sources
        .iter()
        .enumerate()
        .filter(|(_, s)| match s {
            SheetSource::Link(..) => true,
            SheetSource::Inline(css) => !rush_css::imports(css).is_empty(),
        })
        .map(|(i, _)| i)
        .collect();
    // As folhas de cada origem, as importadas antes.
    type Fetched = Vec<Stylesheet>;
    let mut fetched: Vec<Fetched> = vec![Default::default(); sources.len()];
    // Buscar e analisar na mesma thread: a folha de um site grande leva
    // dezenas de ms, e são várias.
    let build =
        |css: &str, sheet_base: &str, href: Option<&str>, imports: Vec<(String, String)>| {
            let mut out = Vec::with_capacity(imports.len() + 1);
            for (url, css) in imports {
                out.push(sheets::parsed(&css, &format!("import {url}"), || {
                    let mut s = parse_stylesheet(&css);
                    s.href = Some(url.into());
                    s
                }));
            }
            let key = sheets::base_key(css, sheet_base);
            let key = format!("{} {key}", href.unwrap_or_default());
            out.push(sheets::parsed(css, &key, || {
                let mut sheet = parse_stylesheet(css);
                sheet.href = href.map(Into::into);
                absolutize_urls(&mut sheet, sheet_base, loader);
                sheet
            }));
            out
        };
    if !jobs.is_empty() {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let get = |i: usize| -> Fetched {
            match &sources[i] {
                SheetSource::Inline(t) => {
                    build(t, base, None, css::imported(t, base, base, loader))
                }
                SheetSource::Link(url, by) => match fetch_css(url, by) {
                    Some(t) => {
                        let v = css::imported(&t, url, base, loader);
                        build(&t, url, Some(url), v)
                    }
                    None => Fetched::default(),
                },
            }
        };
        let batches = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..jobs.len().min(24))
                .map(|_| {
                    scope.spawn(|| {
                        let mut out = Vec::new();
                        loop {
                            let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(&i) = jobs.get(k) else {
                                return out;
                            };
                            out.push((i, get(i)));
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|h| h.join().ok())
                .collect::<Vec<_>>()
        });
        for (i, item) in batches.into_iter().flatten() {
            fetched[i] = item;
        }
    }

    let mut sheets = Vec::new();
    for (i, ((src, got), only)) in sources.iter().zip(fetched).zip(print_media).enumerate() {
        let first = sheets.len();
        match src {
            // Sem `@import`: não passou pelas threads.
            SheetSource::Inline(css) if !jobs.contains(&i) => {
                sheets.extend(build(css, base, None, Vec::new()));
            }
            _ if got.is_empty() => continue,
            _ => sheets.extend(got),
        }
        if let Some(m) = only {
            for s in &mut sheets[first..] {
                restrict_media(s, &m);
            }
        }
    }
    sheets
}

/// Junta a condição `m` (do atributo `media` da origem) à de cada regra da
/// folha: todas as listas de [`rush_css::Media`] precisam casar.
pub fn restrict_media(sheet: &mut Stylesheet, m: &rush_css::Media) {
    let wrap = |cur: &Option<std::sync::Arc<rush_css::Media>>| {
        let mut out = cur.as_deref().cloned().unwrap_or_default();
        out.lists.extend(m.lists.iter().cloned());
        Some(std::sync::Arc::new(out))
    };
    for r in std::sync::Arc::make_mut(&mut sheet.rules) {
        r.media = wrap(&r.media);
    }
    for k in &mut sheet.keyframes {
        k.media = wrap(&k.media);
    }
    for p in &mut sheet.pages {
        p.media = wrap(&p.media);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn data_urls_give_type_and_bytes() {
        let ok = |u: &str| data_url(u).map(|(k, b)| (k, String::from_utf8(b).unwrap()));
        let want = |k: &str, b: &str| Some((k.to_string(), b.to_string()));
        assert_eq!(
            ok("data:,oi%20l%C3%A1#x"),
            want("text/plain;charset=US-ASCII", "oi lá")
        );
        assert_eq!(
            ok("data:text/html;charset=utf-8;base64,PGI+"),
            want("text/html;charset=utf-8", "<b>")
        );
        assert_eq!(
            ok("data:;charset=utf-8,a"),
            want("text/plain;charset=utf-8", "a")
        );
        assert_eq!(ok("data:text/html"), None);
        assert_eq!(ok("https://a.test/"), None);
    }

    struct FakeLoader(HashMap<&'static str, (&'static str, &'static str)>);

    impl ResourceLoader for FakeLoader {
        fn fetch(&self, url: &str) -> Result<Resource, String> {
            let (ct, body) = self.0.get(url).ok_or_else(|| format!("404 {url}"))?;
            Ok(Resource {
                url: url.into(),
                status: 200,
                content_type: ct.to_string(),
                body: body.as_bytes().to_vec(),
            })
        }

        fn resolve(&self, base: &str, href: &str) -> Option<String> {
            if href.contains("://") {
                return Some(href.into());
            }
            let dir = &base[..base.rfind('/')? + 1];
            Some(format!("{dir}{href}"))
        }
    }

    #[test]
    fn loads_page_with_external_css_and_import() {
        let mut m = HashMap::new();
        m.insert(
            "http://t/a/index.html",
            (
                "text/html; charset=utf-8",
                "<title>Olá</title><link rel=stylesheet href=s.css><style>p{color:red}</style><p>x",
            ),
        );
        m.insert(
            "http://t/a/s.css",
            ("text/css", "@import 'b.css'; body{margin:0}"),
        );
        m.insert("http://t/a/b.css", ("text/css", "h1{color:blue}"));
        let loader = FakeLoader(m);
        let page = load("http://t/a/index.html", &loader).unwrap();
        assert_eq!(page.title, "Olá");
        assert_eq!(page.sheets.len(), 3, "import + link + style");
        assert_eq!(
            page.resolve("c.html", &loader).as_deref(),
            Some("http://t/a/c.html")
        );
    }

    #[test]
    fn decodes_latin1() {
        let s = decode_text(&[0x63, 0x61, 0x66, 0xe9], "text/html; charset=ISO-8859-1");
        assert_eq!(s, "café");
        let s = decode_text("let a = 'charset=latin1é'".as_bytes(), "text/javascript");
        assert_eq!(s, "let a = 'charset=latin1é'");
        let s = decode_text(b"<meta charset=\"windows-1252\">\x93ok\x94", "text/html");
        assert!(s.ends_with("\u{201c}ok\u{201d}"));
    }

    #[test]
    fn data_uri_and_svg_images() {
        let (b, mime) = decode_data_uri("data:text/plain;base64,T2zDoQ==").unwrap();
        assert_eq!(mime, "text/plain");
        assert_eq!(String::from_utf8(b).unwrap(), "Olá");
        let (b, _) = decode_data_uri("data:image/svg+xml,%3Csvg%3E").unwrap();
        assert_eq!(b, b"<svg>");
        let pic = svg_picture(
            "<svg viewBox='0 0 20 10'><rect width='20' height='10'/></svg>",
            None,
        )
        .unwrap();
        assert_eq!((pic.width, pic.height), (300.0, 150.0));
        assert_eq!((pic.image.width, pic.image.height), (40, 20));
    }

    #[test]
    fn css_urls_become_absolute() {
        let mut m = HashMap::new();
        m.insert(
            "http://t/a/index.html",
            (
                "text/html",
                "<link rel=stylesheet href=css/s.css><div class=h>x</div>",
            ),
        );
        m.insert(
            "http://t/a/css/s.css",
            ("text/css", ".h{background:url(bg.png) red}"),
        );
        let page = load("http://t/a/index.html", &FakeLoader(m)).unwrap();
        let d = &page.sheets[0].rules[0].declarations[0];
        assert!(d
            .value
            .iter()
            .any(|v| *v == Value::Url("http://t/a/css/bg.png".into())));
    }

    #[test]
    fn font_requests_only_for_used_faces() {
        let css = "@font-face{font-family:P;font-weight:400;src:url(f/p400-ext.woff2) format('woff2');unicode-range:U+100-24F}\
             @font-face{font-family:P;font-weight:400;src:url(f/p400.ttf),url(f/p400.woff2) format('woff2'),url(f/p400.woff);unicode-range:U+0-FF}\
             @font-face{font-family:P;font-weight:700;src:url(f/p700.woff2);unicode-range:U+0-FF}\
             @font-face{font-family:P;font-weight:900;src:url(f/p900.woff2);unicode-range:U+0-FF}\
             @font-face{font-family:Cyr;src:url(f/cyr.woff2);unicode-range:U+400-4FF}\
             @font-face{font-family:Unused;src:url(f/u.woff2)}\
             @font-face{font-family:'P Fallback';src:local(Arial);size-adjust:110%}\
             body{font-family:P,'P Fallback',Cyr,sans-serif} b{font-weight:bold}";
        let mut m = HashMap::new();
        m.insert(
            "http://t/a/index.html",
            (
                "text/html",
                "<link rel=stylesheet href=css/s.css><p>Olá <b>mundo</b></p><div style=display:none>Привет</div>",
            ),
        );
        m.insert("http://t/a/css/s.css", ("text/css", css));
        let loader = FakeLoader(m);
        let page = load("http://t/a/index.html", &loader).unwrap();
        let reqs = page.font_requests();
        let urls: Vec<String> = reqs
            .iter()
            .map(|r| match &r.source {
                FontSource::Url(u) => u.clone(),
                FontSource::Local(n) => format!("local:{}", n.join("|")),
            })
            .collect();
        // 400 e 700 latinos (woff2 preferido), o local(); nada de latin-ext
        // (sem caracteres), 900 (peso não usado), cirílico (oculto) e Unused.
        assert_eq!(
            urls,
            vec![
                "http://t/a/css/f/p400.woff2",
                "http://t/a/css/f/p700.woff2",
                "local:Arial"
            ],
            "{reqs:#?}"
        );
        // Conteúdo novo (um script) pede só a face que faltava.
        let seen: HashSet<String> = reqs.iter().map(FontRequest::key).collect();
        assert!(page.font_requests_unseen(None, &seen).is_empty());
        let mut page = page;
        let body = page
            .doc
            .descendants(NodeId::ROOT)
            .find(|&n| page.doc.is_tag(n, "b"))
            .unwrap();
        page.doc.set_attr(body, "style", "font-weight:900");
        let new = page.font_requests_unseen(None, &seen);
        assert_eq!(new.len(), 1, "{new:#?}");
        assert_eq!(new[0].desc.weight, (900, 900));
        assert_eq!(reqs[1].desc.weight, (700, 700));
        assert!((reqs[2].desc.size_adjust - 1.1).abs() < 1e-6);
        assert_eq!(reqs[0].desc.family, rush_gfx::family::id("P"));
    }

    #[test]
    fn svg_natural_size_comes_from_attributes_or_ratio() {
        let size = |attrs: &str| {
            let svg = format!("<svg viewBox='0 0 40 10' {attrs}></svg>");
            let p = svg_picture(&svg, None).unwrap();
            (p.width, p.height, p.ratio_only)
        };
        assert_eq!(size(""), (300.0, 75.0, true));
        assert_eq!(size("width='100%'"), (300.0, 75.0, true));
        assert_eq!(size("width='20' height='30'"), (20.0, 30.0, false));
        assert_eq!(size("width='20'"), (20.0, 5.0, false));
        assert_eq!(size("height='5'"), (20.0, 5.0, false));
    }

    #[test]
    fn image_requests_include_generated_content() {
        let mut m = HashMap::new();
        m.insert(
            "http://t/index.html",
            (
                "text/html",
                "<style>.a::before{content:url(a.svg)} .b::after{content:'';mask-image:url(b.svg)}\
                 .c::before{content:'';background:url(c.png)} li{list-style-image:url(d.png)}\
                 .e::before{background:url(e.png)}</style>\
                 <i class=a></i><i class=b></i><i class=c></i><li>x</li><i class=e></i>",
            ),
        );
        let loader = FakeLoader(m);
        let page = load("http://t/index.html", &loader).unwrap();
        let reqs = page.image_requests(&loader);
        let mut keys: Vec<&str> = reqs.iter().map(|r| r.key.as_str()).collect();
        keys.sort();
        let want = ["a.svg", "b.svg", "c.png", "d.png"].map(|k| format!("http://t/{k}"));
        assert_eq!(keys, want);
    }

    #[test]
    fn font_requests_include_generated_content() {
        // Ícone clássico: elemento vazio, glifo de uso privado no `::before`.
        let css = "@font-face{font-family:Icones;src:url(i.woff2);unicode-range:U+E000-F8FF}\
             @font-face{font-family:Outra;src:url(o.woff2)}\
             .i::before{font-family:Icones;content:'\\f007'} .x::after{font-family:Outra;content:none}";
        let mut m = HashMap::new();
        m.insert(
            "http://t/index.html",
            (
                "text/html",
                "<link rel=stylesheet href=s.css><p>texto</p><i class=i></i><i class=x></i>",
            ),
        );
        m.insert("http://t/s.css", ("text/css", css));
        let page = load("http://t/index.html", &FakeLoader(m)).unwrap();
        let reqs = page.font_requests();
        assert_eq!(reqs.len(), 1, "{reqs:#?}");
        assert_eq!(reqs[0].desc.family, rush_gfx::family::id("Icones"));
    }

    #[test]
    fn fetches_and_decodes_fonts() {
        // Um sfnt mínimo (só o diretório) passa pelo decodificador como está.
        let sfnt = vec![0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        struct L(Vec<u8>);
        impl ResourceLoader for L {
            fn fetch(&self, url: &str) -> Result<Resource, String> {
                if url.ends_with(".ttf") {
                    Ok(Resource {
                        url: url.into(),
                        status: 200,
                        content_type: "font/ttf".into(),
                        body: self.0.clone(),
                    })
                } else {
                    Err("404".into())
                }
            }
            fn resolve(&self, _: &str, h: &str) -> Option<String> {
                Some(h.into())
            }
        }
        let reqs = vec![
            FontRequest {
                desc: FaceDescriptor::new(20),
                source: FontSource::Url("http://x/a.ttf".into()),
                display: FontDisplay::Swap,
                referrer: None,
            },
            FontRequest {
                desc: FaceDescriptor::new(21),
                source: FontSource::Url("http://x/missing.woff2".into()),
                display: FontDisplay::Auto,
                referrer: None,
            },
            FontRequest {
                desc: FaceDescriptor::new(22),
                source: FontSource::Local(vec!["Arial".into()]),
                display: FontDisplay::Auto,
                referrer: None,
            },
        ];
        let got = fetch_fonts(&reqs, &L(sfnt.clone()));
        assert_eq!(got.len(), 2);
        assert!(matches!(&got[0].data, FontData::Sfnt(b) if *b == sfnt));
        assert!(matches!(&got[1].data, FontData::Local(n) if n == &["Arial"]));
    }

    /// Uma imagem lenta não segura as que já chegaram.
    #[test]
    fn slow_image_does_not_hold_the_others() {
        struct L;
        impl ResourceLoader for L {
            fn fetch(&self, url: &str) -> Result<Resource, String> {
                if url.contains("lenta") {
                    std::thread::sleep(std::time::Duration::from_millis(700));
                }
                Ok(Resource {
                    url: url.into(),
                    status: 200,
                    content_type: "image/svg+xml".into(),
                    body: b"<svg width=4 height=4></svg>".to_vec(),
                })
            }
            fn resolve(&self, _: &str, h: &str) -> Option<String> {
                Some(h.into())
            }
        }
        let reqs = ["http://x/lenta", "http://x/a", "http://x/b"].map(|u| ImageRequest {
            key: u.into(),
            url: u.into(),
            referrer: None,
            target_px: None,
            lazy: false,
            initiator: "img",
        });
        let mut parts: Vec<Vec<String>> = Vec::new();
        fetch_images_in_parts(&reqs, &L, None, &mut |p, _| {
            parts.push(p.into_iter().map(|i| i.key).collect())
        });
        parts.iter_mut().for_each(|p| p.sort());
        assert_eq!(
            parts,
            [vec!["http://x/a", "http://x/b"], vec!["http://x/lenta"]]
        );
    }

    #[test]
    fn images_of_a_stuck_server_do_not_hold_the_others() {
        use std::sync::{Condvar, Mutex};
        // O servidor preso só responde depois que a do outro chegou.
        struct L(Mutex<bool>, Condvar);
        impl ResourceLoader for L {
            fn fetch(&self, url: &str) -> Result<Resource, String> {
                let mut free = self.0.lock().unwrap();
                if url.starts_with("http://preso/") {
                    while !*free {
                        let long = std::time::Duration::from_secs(20);
                        let (g, r) = self.1.wait_timeout(free, long).unwrap();
                        if r.timed_out() {
                            return Err("ninguém soltou".into());
                        }
                        free = g;
                    }
                } else {
                    *free = true;
                    self.1.notify_all();
                }
                Ok(Resource {
                    url: url.into(),
                    status: 200,
                    content_type: "image/svg+xml".into(),
                    body: b"<svg width=4 height=4></svg>".to_vec(),
                })
            }
            fn resolve(&self, _: &str, h: &str) -> Option<String> {
                Some(h.into())
            }
        }
        let mut urls: Vec<String> = (0..60).map(|i| format!("http://preso/{i}")).collect();
        urls.push("http://outro/a".into());
        let reqs: Vec<_> = urls
            .iter()
            .map(|u| ImageRequest {
                key: u.clone(),
                url: u.clone(),
                referrer: None,
                target_px: None,
                lazy: false,
                initiator: "img",
            })
            .collect();
        let l = L(Mutex::new(false), Condvar::new());
        assert_eq!(fetch_images_store(&reqs, &l, None).len(), 61);
        assert_eq!(origin_part("https://a.b:8?x"), "https://a.b:8");
        assert_eq!(origin_part("data:image/png,"), "");
    }

    #[test]
    fn plain_text_is_preformatted() {
        let mut m = HashMap::new();
        m.insert("http://t/x.txt", ("text/plain", "a < b"));
        let page = load("http://t/x.txt", &FakeLoader(m)).unwrap();
        let pre = page.doc.find_element("pre").unwrap();
        assert_eq!(page.doc.text_content(pre), "a < b");
    }
}
