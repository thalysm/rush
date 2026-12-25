//! Leitor de PDF no renderer. Um documento `application/pdf` vira a página
//! do leitor (`pages/pdf.html`, código nosso, no endereço do arquivo); o
//! arquivo em si fica com uma thread à parte, que desenha as páginas e lê o
//! texto (`rush-pdfview`). O conteúdo do PDF só chega à página como pixels
//! (postos aqui nos `<canvas>`) e como texto simples.
//!
//! O canal da página do leitor é o mesmo mecanismo das páginas internas,
//! mas termina neste processo: nada dele vai ao navegador, fora salvar o
//! arquivo aberto (`SavePdf`).

use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use rush_gfx::{family, FontSpec, Image, TextMeasurer};
use rush_ipc::{FindNote, PrintJob, PrintOut, ToBrowser};
use rush_pdfview::{Crypto, Dest, Document, OpenError, Sep};
use rush_text::Fonts;
use rush_unicode::search::Options;

use super::{Event, PageState, Renderer};
use crate::json::Json;

/// Página do leitor e o script que a liga a este módulo.
const HTML: &str = include_str!("../pages/pdf.html");
const JS: &str = include_str!("../pages/pdf.js");

/// Resultados de busca guardados.
const MAX_FOUND: usize = 20_000;
/// Pilha da thread do documento: formulários e padrões aninham.
const STACK: usize = 32 << 20;

pub(super) fn is_pdf(content_type: &str) -> bool {
    let m = content_type.split(';').next().unwrap_or("").trim();
    m.eq_ignore_ascii_case("application/pdf") || m.eq_ignore_ascii_case("application/x-pdf")
}

pub(super) fn viewer_html() -> String {
    HTML.replacen("/*COMMON_CSS*/", include_str!("../pages/common.css"), 1)
}

pub(super) fn bootstrap() -> &'static str {
    JS
}

// ------------------------------------------------------------- pedidos

/// Uma página (ou miniatura) que a tela quer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Want {
    page: usize,
    /// Pixels por ponto.
    scale: f32,
    rotate: i32,
    thumb: bool,
}

#[derive(Default)]
struct State {
    password: Option<String>,
    wants: Vec<Want>,
    /// Sendo desenhada agora.
    current: Option<Want>,
    texts: VecDeque<(usize, i32)>,
    /// Número da busca, texto e rotação.
    search: Option<(u64, String, Options, i32)>,
    print: Option<(usize, f32, Sender<Option<Image>>)>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    /// Interrompe o desenho atual.
    cancel: AtomicBool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.lock());
        self.wake.notify_all();
    }
}

/// O que a thread do documento devolve.
pub(super) enum Out {
    /// Páginas, sumário e dados, prontos para a página do leitor.
    Opened(Json, Vec<(f32, f32)>),
    /// Precisa de senha; `true` se a dada estava errada.
    Password(bool),
    Failed(&'static str),
    Page {
        want: Want,
        image: Image,
        partial: bool,
    },
    Text {
        page: usize,
        rotate: i32,
        runs: Vec<rush_pdfview::Run>,
        links: Vec<rush_pdfview::Link>,
    },
    Found {
        seq: u64,
        page: usize,
        hits: Vec<Vec<[f32; 4]>>,
    },
    SearchDone {
        seq: u64,
    },
}

// ---------------------------------------------------------- adaptadores

/// Cifras do Windows (`rush-sys`).
struct System;

impl Crypto for System {
    fn md5(&self, data: &[u8]) -> Option<[u8; 16]> {
        rush_sys::legacy_crypto::md5(data)
    }
    fn sha2(&self, bits: u32, data: &[u8]) -> Option<Vec<u8>> {
        rush_sys::legacy_crypto::sha2(bits, data)
    }
    fn rc4(&self, key: &[u8], data: &[u8]) -> Option<Vec<u8>> {
        rush_sys::legacy_crypto::rc4(key, data)
    }
    fn aes_cbc(&self, key: &[u8], iv: &[u8; 16], data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
        rush_sys::legacy_crypto::aes_cbc(key, iv, data, encrypt)
    }
}

type Face = Option<(Rc<Vec<u8>>, u32)>;

/// Fontes instaladas, com as já lidas guardadas.
#[derive(Default)]
struct SystemFonts {
    read: std::cell::RefCell<std::collections::HashMap<(String, bool, bool), Face>>,
}

impl rush_pdfview::Fonts for SystemFonts {
    fn face(&self, family: &str, bold: bool, italic: bool) -> Face {
        self.read
            .borrow_mut()
            .entry((family.to_ascii_lowercase(), bold, italic))
            .or_insert_with(|| {
                rush_text::system_face_file(family, bold, italic).map(|(d, i)| (Rc::new(d), i))
            })
            .clone()
    }

    fn legacy(&self, codepage: u32, bytes: &[u8]) -> Option<char> {
        rush_sys::legacy_crypto::codepage_char(codepage, bytes)
    }
}

// ------------------------------------------------- thread do documento

fn open(data: &Arc<Vec<u8>>, password: &str) -> Result<Document, OpenError> {
    std::panic::catch_unwind(AssertUnwindSafe(|| {
        Document::open(
            Arc::clone(data),
            password,
            Rc::new(System),
            Box::new(SystemFonts::default()),
        )
    }))
    .unwrap_or(Err(OpenError::Damaged))
}

fn worker(data: Arc<Vec<u8>>, sh: &Shared, send: &dyn Fn(Out)) {
    let mut password = String::new();
    let mut tried = false;
    let doc = loop {
        match open(&data, &password) {
            Ok(d) => break d,
            Err(OpenError::Password(_)) => {
                send(Out::Password(tried));
                let mut st = sh.lock();
                password = loop {
                    if st.closed {
                        return;
                    }
                    if let Some(p) = st.password.take() {
                        break p;
                    }
                    st = sh.wake.wait(st).unwrap_or_else(|e| e.into_inner());
                };
                tried = true;
            }
            Err(e) => {
                send(Out::Failed(match e {
                    OpenError::NotPdf => "O arquivo não é um PDF.",
                    OpenError::Unsupported => {
                        "O arquivo está protegido de um jeito que o Rush não abre."
                    }
                    _ => "O arquivo está danificado e não deu para recuperar as páginas.",
                }));
                return;
            }
        }
    };
    let sizes: Vec<(f32, f32)> = (0..doc.pages()).map(|i| doc.size(i, 0)).collect();
    send(Out::Opened(describe(&doc, &sizes), sizes));
    let mut searching: Option<(u64, String, Options, i32, usize)> = None;
    loop {
        let mut st = sh.lock();
        // Impressão e texto na frente; depois as páginas; a busca, no que
        // sobra, uma página por volta.
        let job = loop {
            if st.closed {
                return;
            }
            if let Some((seq, q, o, r)) = st.search.take() {
                searching = (!q.is_empty()).then_some((seq, q, o, r, 0));
            }
            if let Some((page, scale, tx)) = st.print.take() {
                break Job::Print(page, scale, tx);
            }
            if let Some((p, r)) = st.texts.pop_front() {
                break Job::Text(p, r);
            }
            // Miniaturas depois da busca: o que a pessoa espera primeiro.
            let page = st.wants.iter().position(|w| !w.thumb);
            if let Some(i) = page.or((searching.is_none() && !st.wants.is_empty()).then_some(0)) {
                let w = st.wants.remove(i);
                st.current = Some(w);
                sh.cancel.store(false, Ordering::Release);
                break Job::Render(w);
            }
            if let Some(s) = searching.as_mut() {
                s.4 += 1;
                break Job::Search(s.0, s.1.clone(), s.2, s.3, s.4 - 1);
            }
            st = sh.wake.wait(st).unwrap_or_else(|e| e.into_inner());
        };
        drop(st);
        // Um arquivo hostil pode achar um pânico: a página fica em branco, o
        // leitor continua.
        let guard = |f: &mut dyn FnMut()| {
            let _ = std::panic::catch_unwind(AssertUnwindSafe(f));
        };
        match job {
            Job::Print(page, scale, tx) => {
                let mut img = None;
                guard(&mut || img = doc.render(page, scale, 0, None).map(|r| r.image));
                let _ = tx.send(img);
            }
            Job::Text(page, rotate) => guard(&mut || {
                send(Out::Text {
                    page,
                    rotate,
                    runs: doc.text(page, rotate).to_vec(),
                    links: doc.links(page, rotate),
                })
            }),
            Job::Render(want) => {
                let mut done = None;
                guard(&mut || {
                    done = doc.render(want.page, want.scale, want.rotate, Some(&sh.cancel))
                });
                sh.lock().current = None;
                if let Some(r) = done.filter(|_| !sh.cancel.load(Ordering::Acquire)) {
                    send(Out::Page {
                        want,
                        image: r.image,
                        partial: r.partial,
                    });
                }
            }
            Job::Search(seq, q, o, rotate, page) => {
                if page >= doc.pages() {
                    searching = None;
                    send(Out::SearchDone { seq });
                    continue;
                }
                guard(&mut || {
                    let hits = doc.search(page, &q, o, rotate);
                    if !hits.is_empty() {
                        send(Out::Found { seq, page, hits });
                    }
                });
            }
        }
    }
}

enum Job {
    Print(usize, f32, Sender<Option<Image>>),
    Text(usize, i32),
    Render(Want),
    Search(u64, String, Options, i32, usize),
}

fn dest_json(d: &Dest) -> Json {
    match d {
        Dest::Page(p, y) => Json::obj().with("p", *p).with("y", *y),
        Dest::Uri(u) => Json::obj().with("u", u.as_str()),
    }
}

fn describe(doc: &Document, sizes: &[(f32, f32)]) -> Json {
    let pair = |(w, h): &(f32, f32)| Json::from(vec![Json::from(*w), Json::from(*h)]);
    let outline: Vec<Json> = doc
        .outline()
        .iter()
        .map(|o| {
            Json::obj()
                .with("t", o.title.as_str())
                .with("l", o.level)
                .with("d", o.dest.as_ref().map(dest_json))
        })
        .collect();
    let i = doc.info();
    let info = Json::obj()
        .with("title", i.title)
        .with("author", i.author)
        .with("subject", i.subject)
        .with("producer", i.producer)
        .with("created", i.created)
        .with("version", i.version)
        .with("encrypted", i.encrypted)
        .with("recovered", i.recovered);
    Json::obj()
        .with("type", "open")
        .with("pages", sizes.iter().map(pair).collect::<Vec<_>>())
        .with("outline", outline)
        .with(
            "labels",
            doc.labels()
                .map(|l| l.into_iter().map(Json::from).collect::<Vec<_>>()),
        )
        .with("info", info)
}

// ------------------------------------------------------- lado da página

#[derive(Default)]
struct Search {
    seq: u64,
    query: String,
    options: Options,
    /// (página, posição na página), na ordem do documento.
    found: Vec<(usize, usize)>,
    current: Option<usize>,
}

pub(super) struct Viewer {
    data: Arc<Vec<u8>>,
    shared: Arc<Shared>,
    sizes: Vec<(f32, f32)>,
    search: Search,
    /// Página no alto da tela.
    at: usize,
    rotate: i32,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Ordering::Release);
        self.shared.change(|s| s.closed = true);
    }
}

impl Viewer {
    fn new(data: Vec<u8>, nav: u64, tx: Sender<Event>) -> Viewer {
        let data = Arc::new(data);
        let shared = Arc::<Shared>::default();
        let (d, sh) = (Arc::clone(&data), Arc::clone(&shared));
        let _ = std::thread::Builder::new()
            .name("rush-pdf".into())
            .stack_size(STACK)
            .spawn(move || {
                worker(d, &sh, &|out| {
                    let _ = tx.send(Event::Pdf { nav, out });
                })
            });
        Viewer {
            data,
            shared,
            sizes: Vec::new(),
            search: Search::default(),
            at: 0,
            rotate: 0,
        }
    }
}

/// `<canvas id=...>` da página do leitor.
fn canvas_key(p: &PageState, page: usize, thumb: bool) -> Option<Box<str>> {
    let id = format!("{}{page}", if thumb { 't' } else { 'c' });
    let doc = &p.page.doc;
    doc.descendants(rush_dom::NodeId::ROOT)
        .find(|n| doc.element(*n).is_some_and(|e| e.attr("id") == Some(&id)))
        .map(|n| format!("__canvas:{}", n.0).into())
}

fn text_json(
    page: usize,
    rotate: i32,
    runs: &[rush_pdfview::Run],
    links: &[rush_pdfview::Link],
    fonts: &Fonts,
) -> Json {
    // A camada de texto é invisível: a letra é a Arial, esticada pelo
    // espaço entre letras até a largura do original.
    let mut spec = FontSpec::new(64.0);
    spec.families[0] = family::id("Arial");
    let m = fonts.line_metrics(&spec);
    // Da linha de base ao alto de uma caixa com `line-height: 1`.
    let rise = (64.0 + m.ascent - m.descent) / 2.0;
    let r = |v: f32| Json::from((v as f64 * 100.0).round() / 100.0);
    let runs: Vec<Json> = runs
        .iter()
        // Texto em pé não se seleciona (o motor só seleciona na horizontal).
        .filter(|t| t.ux > 0.99)
        .map(|t| {
            let size = ((t.ascent - t.descent) * 0.9).max(1.0);
            let width = t.at.last().copied().unwrap_or(0.0);
            let k = size / 64.0;
            let n = t.text.chars().count().max(1) as f32;
            let space = (width - fonts.advance(&t.text, &spec) * k) / n;
            let text = match t.sep {
                Sep::Space => format!("{} ", t.text),
                _ => t.text.clone(),
            };
            Json::from(vec![
                r(t.x),
                r(t.y - rise * k),
                r(size),
                Json::from((space as f64 * 1000.0).round() / 1000.0),
                Json::from(text),
            ])
        })
        .collect();
    let links: Vec<Json> = links
        .iter()
        .map(|l| {
            let [x, y, w, h] = l.rect;
            Json::from(vec![r(x), r(y), r(w), r(h), dest_json(&l.dest)])
        })
        .collect();
    Json::obj()
        .with("type", "text")
        .with("p", page)
        .with("r", rotate as i64)
        .with("runs", runs)
        .with("links", links)
}

/// Nome para salvar: o do endereço, sempre `.pdf`.
fn file_name(url: &str) -> String {
    let n = crate::downloads::filename_from_url(url);
    if n.to_ascii_lowercase().ends_with(".pdf") {
        n
    } else {
        format!("{n}.pdf")
    }
}

impl Renderer {
    /// A página do leitor carregou: abre o arquivo.
    pub(super) fn pdf_start(&mut self, data: Vec<u8>) {
        self.pdf = Some(Viewer::new(data, self.nav, self.tx.clone()));
        let name = self
            .page
            .as_ref()
            .map(|p| file_name(&p.page.url))
            .unwrap_or_default();
        self.pdf_send(&Json::obj().with("type", "name").with("name", name));
    }

    fn pdf_send(&mut self, m: &Json) {
        if let Some(p) = self.page.as_mut() {
            if let Some(js) = p.js.as_mut() {
                js.dispatch_embedder(&mut p.page, &m.to_compact());
                let _ = self.tx.send(Event::Js);
            }
        }
    }

    /// Mensagem da página do leitor.
    pub(super) fn pdf_message(&mut self, msg: &str) {
        let Ok(m) = Json::parse(msg) else { return };
        let Some(v) = self.pdf.as_mut() else { return };
        let page = |m: &Json| m.u64("p").and_then(|p| usize::try_from(p).ok());
        let rotate = |m: &Json| (m.num("r").unwrap_or(0.0) as i32).rem_euclid(360) / 90 * 90;
        match m.get_str("op").unwrap_or("") {
            "want" => {
                let wants: Vec<Want> = m
                    .arr("list")
                    .iter()
                    .take(256)
                    .filter_map(|w| {
                        Some(Want {
                            page: page(w)?,
                            scale: (w.num("s")? as f32).clamp(0.02, 40.0),
                            rotate: rotate(w),
                            thumb: w.bool("t").unwrap_or(false),
                        })
                    })
                    .collect();
                let cancel = &v.shared.cancel;
                v.shared.change(|s| {
                    s.wants = wants;
                    if let Some(c) = s.current {
                        match s.wants.iter().position(|w| *w == c) {
                            Some(i) => {
                                s.wants.remove(i);
                            }
                            None => cancel.store(true, Ordering::Release),
                        }
                    }
                });
            }
            "text" => {
                if let Some(p) = page(&m) {
                    let r = rotate(&m);
                    v.shared.change(|s| s.texts.push_back((p, r)));
                }
            }
            "drop" => {
                let list: Vec<(usize, bool)> = m
                    .arr("list")
                    .iter()
                    .filter_map(|d| Some((page(d)?, d.bool("t").unwrap_or(false))))
                    .collect();
                if let Some(p) = self.page.as_mut() {
                    for (n, thumb) in list {
                        if let Some(k) = canvas_key(p, n, thumb) {
                            p.page.images.remove(&k);
                        }
                    }
                }
            }
            "at" => {
                v.at = page(&m).unwrap_or(0);
                v.rotate = rotate(&m);
            }
            "password" => {
                let p = m
                    .get_str("value")
                    .unwrap_or("")
                    .chars()
                    .take(1024)
                    .collect();
                v.shared.change(|s| s.password = Some(p));
            }
            "download" => {
                let filename = self
                    .page
                    .as_ref()
                    .map(|p| file_name(&p.page.url))
                    .unwrap_or_default();
                self.out.send(&ToBrowser::SavePdf {
                    filename,
                    data: v.data.to_vec(),
                });
            }
            _ => {}
        }
    }

    /// Resultado da thread do documento.
    pub(super) fn pdf_result(&mut self, out: Out) {
        let Some(v) = self.pdf.as_mut() else { return };
        match out {
            Out::Opened(m, sizes) => {
                v.sizes = sizes;
                self.pdf_send(&m);
            }
            Out::Password(wrong) => {
                self.pdf_send(&Json::obj().with("type", "password").with("wrong", wrong))
            }
            Out::Failed(e) => self.pdf_send(&Json::obj().with("type", "failed").with("error", e)),
            Out::Page {
                want,
                image,
                partial,
            } => {
                let Some(p) = self.page.as_mut() else { return };
                // A página pode ter saído da tela no meio tempo.
                let Some(key) = canvas_key(p, want.page, want.thumb) else {
                    return;
                };
                let pic = rush_engine::Picture {
                    width: image.width as f32,
                    height: image.height as f32,
                    image: Arc::new(image),
                    svg_meet: false,
                    ratio_only: false,
                };
                p.page.images.insert(key, pic);
                if let Some(l) = p.live.as_mut() {
                    l.invalidate();
                }
                self.full = true;
                let m = Json::obj()
                    .with("type", "painted")
                    .with("p", want.page)
                    .with("t", want.thumb)
                    .with("s", want.scale)
                    .with("r", want.rotate as i64)
                    .with("partial", partial);
                self.pdf_send(&m);
            }
            Out::Text {
                page,
                rotate,
                runs,
                links,
            } => {
                let m = text_json(page, rotate, &runs, &links, &self.fonts);
                self.pdf_send(&m);
            }
            Out::Found { seq, page, hits } => {
                if seq != v.search.seq || v.search.found.len() >= MAX_FOUND {
                    return;
                }
                let s = &mut v.search;
                let from = s.found.len();
                s.found.extend((0..hits.len()).map(|i| (page, i)));
                let first = s.current.is_none() && page >= v.at;
                if first {
                    s.current = Some(from);
                }
                let rect =
                    |r: &[f32; 4]| Json::from(r.iter().map(|v| Json::from(*v)).collect::<Vec<_>>());
                let hits: Vec<Json> = hits
                    .iter()
                    .map(|h| Json::from(h.iter().map(rect).collect::<Vec<_>>()))
                    .collect();
                let m = Json::obj()
                    .with("type", "found")
                    .with("p", page)
                    .with("r", v.rotate as i64)
                    .with("hits", hits);
                self.pdf_send(&m);
                self.pdf_found(first);
            }
            Out::SearchDone { seq } => {
                let s = &mut v.search;
                if seq == s.seq && s.current.is_none() && !s.found.is_empty() {
                    // Só há ocorrências antes da página atual.
                    s.current = Some(0);
                    self.pdf_found(true);
                }
            }
        }
    }

    /// Conta as ocorrências ao navegador e leva a página à atual.
    fn pdf_found(&mut self, go: bool) {
        let Some(v) = self.pdf.as_ref() else { return };
        let s = &v.search;
        let (current, total) = (s.current.map_or(0, |i| i as u32 + 1), s.found.len() as u32);
        let to = s.current.and_then(|i| s.found.get(i)).copied();
        self.out.send(&ToBrowser::Find(FindNote::Count {
            current,
            total,
            marks: Vec::new(),
        }));
        if let (true, Some((p, i))) = (go, to) {
            self.pdf_send(&Json::obj().with("type", "hit").with("p", p).with("i", i));
        }
    }

    /// Busca do navegador (Ctrl+F) no documento inteiro.
    pub(super) fn pdf_find(&mut self, query: &str, options: Options, forward: bool, step: bool) {
        let Some(v) = self.pdf.as_mut() else { return };
        let s = &mut v.search;
        if step && s.query == query && s.options == options && !query.is_empty() {
            let n = s.found.len();
            if n > 0 {
                let c = s.current.unwrap_or(0);
                s.current = Some(if forward {
                    (c + 1) % n
                } else {
                    (c + n - 1) % n
                });
            }
            self.pdf_found(true);
            return;
        }
        *s = Search {
            seq: s.seq + 1,
            query: query.into(),
            options,
            ..Search::default()
        };
        let job = (s.seq, query.to_string(), options, v.rotate);
        v.shared.change(|st| st.search = Some(job));
        self.pdf_send(&Json::obj().with("type", "clear"));
        self.pdf_found(false);
    }

    /// Impressão: as páginas do próprio arquivo, sem diagramar de novo.
    pub(super) fn pdf_print(&mut self, job: PrintJob) -> Result<PrintOut, String> {
        let v = self.pdf.as_ref().ok_or("sem documento")?;
        if v.sizes.is_empty() {
            return Err("o PDF ainda não abriu".into());
        }
        let mm = |v: f32| (v * 25.4 / 72.0).clamp(1.0, 5000.0);
        let first = v.sizes[0];
        let mut out = PrintOut {
            pages: v.sizes.len() as u32,
            page_mm: (mm(first.0), mm(first.1)),
            width: 0,
            height: 0,
            data: Vec::new(),
        };
        let raster = |page: u32, scale: &dyn Fn(f32, f32) -> f32, out: &mut PrintOut| {
            let (w, h) = *v.sizes.get(page as usize).ok_or("página inexistente")?;
            let limit = (rush_ipc::MAX_PRINT_PX as f32 * 0.98 / (w * h)).sqrt();
            let (tx, rx) = mpsc::channel();
            let job = (page as usize, scale(w, h).min(limit), tx);
            v.shared.change(|s| s.print = Some(job));
            let img = rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .ok()
                .flatten()
                .ok_or("a página não pôde ser desenhada")?;
            out.width = img.width;
            out.height = img.height;
            out.data = img.px.iter().flat_map(|v| v.to_le_bytes()).collect();
            Ok::<(), String>(())
        };
        match job {
            PrintJob::Layout => {}
            PrintJob::Thumb { page, width } => raster(page, &|w, _| width as f32 / w, &mut out)?,
            PrintJob::Raster { page, dpi } => raster(page, &|_, _| dpi as f32 / 72.0, &mut out)?,
            PrintJob::Pdf { pages } => {
                let which = rush_engine::print::parse_ranges(&pages, v.sizes.len());
                if which.len() != v.sizes.len() {
                    return Err("salvar só algumas páginas de um PDF ainda não é possível".into());
                }
                out.data = v.data.to_vec();
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::mpsc::Receiver;
    use std::time::{Duration, Instant};

    use rush_engine::Page;
    use rush_ipc::Mods;

    use super::super::tests::{decode_sent, test_renderer};
    use super::*;

    const URL: &str = "https://exemplo.test/pasta/doc.pdf";
    const ID: &[u8] = b"0123456789abcdef";
    /// Preenchimento de senha da cifra padrão do PDF.
    const PAD: [u8; 32] = [
        0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01,
        0x08, 0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53,
        0x69, 0x7A,
    ];

    /// Três páginas com uma linha de texto cada; com `password`, cifradas
    /// (RC4 de 40 bits, a cifra padrão mais antiga).
    fn sample(password: Option<&str>) -> Vec<u8> {
        use rush_sys::legacy_crypto::{md5, rc4};
        let key = password.map(|p| {
            let mut k: Vec<u8> = p.bytes().chain(PAD).take(32).collect();
            k.extend([7u8; 32]);
            k.extend((-4i32).to_le_bytes());
            k.extend(ID);
            md5(&k).unwrap()[..5].to_vec()
        });
        let mut out = b"%PDF-1.4\n".to_vec();
        let add = |n: usize, o: &[u8], out: &mut Vec<u8>| {
            out.extend(format!("{n} 0 obj\n").bytes());
            out.extend(o);
            out.extend(b"\nendobj\n");
        };
        add(1, b"<</Type/Catalog/Pages 2 0 R>>", &mut out);
        add(
            2,
            b"<</Type/Pages/Kids[3 0 R 4 0 R 5 0 R]/Count 3/MediaBox[0 0 300 400]\
              /Resources<</Font<</F<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>>>>>",
            &mut out,
        );
        for i in 0..3 {
            let c = format!("<</Type/Page/Parent 2 0 R/Contents {} 0 R>>", 6 + i);
            add(3 + i, c.as_bytes(), &mut out);
        }
        for i in 0..3usize {
            let n = 6 + i;
            let mut text =
                format!("BT /F 20 Tf 30 300 Td (Folha numero {}) Tj ET", i + 1).into_bytes();
            if let Some(k) = &key {
                let mut k = k.clone();
                k.extend([n as u8, 0, 0, 0, 0]);
                text = rc4(&md5(&k).unwrap()[..10], &text).unwrap();
            }
            let mut o = format!("<</Length {}>>stream\n", text.len()).into_bytes();
            o.extend(text);
            o.extend(b"\nendstream");
            add(n, &o, &mut out);
        }
        let hex = |b: &[u8]| b.iter().map(|v| format!("{v:02X}")).collect::<String>();
        let encrypt = key.map_or(String::new(), |k| {
            format!(
                "/Encrypt<</Filter/Standard/V 1/R 2/P -4/O<{}>/U<{}>>>",
                hex(&[7u8; 32]),
                hex(&rc4(&k, &PAD).unwrap())
            )
        });
        out.extend(format!("trailer\n<</Root 1 0 R/ID[<{0}><{0}>]{encrypt}>>", hex(ID)).bytes());
        out
    }

    struct Open {
        r: Renderer,
        rx: Receiver<Event>,
        sent: Arc<Mutex<Vec<u8>>>,
    }

    fn show(data: Vec<u8>) -> Open {
        let (mut r, sent) = test_renderer("", false);
        let (tx, rx) = mpsc::channel();
        r.tx = tx;
        r.cfg.js = true;
        let page = Page::from_html(URL, &viewer_html(), r.loader.as_ref());
        r.on_loaded(
            1,
            URL.into(),
            false,
            Ok(Box::new(page)),
            Default::default(),
            HashSet::new(),
            Some(data),
            None,
        );
        Open { r, rx, sent }
    }

    impl Open {
        /// Gira o renderer até `ok` (10 s no máximo).
        fn until(&mut self, what: &str, ok: impl Fn(&Renderer) -> bool) {
            let t = Instant::now();
            while !ok(&self.r) {
                assert!(t.elapsed() < Duration::from_secs(10), "esperando {what}");
                self.r.last_js_pump = Instant::now() - Duration::from_secs(5);
                self.r.pump_js();
                self.r.apply_dom_changes();
                self.r.render(t.elapsed().as_secs_f64());
                while let Ok(e) = self.rx.recv_timeout(Duration::from_millis(5)) {
                    if let Event::Pdf { out, .. } = e {
                        self.r.pdf_result(out);
                    }
                }
            }
        }

        fn text(&self, id: &str) -> String {
            text_of(&self.r, id)
        }
    }

    fn text_of(r: &Renderer, id: &str) -> String {
        let d = &r.page.as_ref().unwrap().page.doc;
        d.descendants(rush_dom::NodeId::ROOT)
            .find(|n| d.element(*n).is_some_and(|e| e.attr("id") == Some(id)))
            .map(|n| d.text_content(n))
            .unwrap_or_default()
    }

    fn painted(r: &Renderer) -> bool {
        r.page
            .as_ref()
            .unwrap()
            .page
            .images
            .iter()
            .any(|(k, p)| k.starts_with("__canvas:") && p.width > 200.0)
    }

    #[test]
    fn opens_paints_selects_and_searches() {
        let mut o = show(sample(None));
        o.until("a página", painted);
        assert_eq!(o.text("total"), "de 3");
        assert_eq!(o.text("name"), "doc.pdf");
        o.until("o texto", |r| text_of(r, "doc").contains("Folha numero 1"));

        // Seleciona a linha como numa página comum.
        o.until("a linha", |r| {
            r.page.as_ref().unwrap().live.as_ref().is_some_and(|l| {
                l.tree.items.iter().any(
                    |i| matches!(i, rush_gfx::DisplayItem::Text { text, .. } if text.contains("Folha")),
                )
            })
        });
        let p = o.r.page.as_mut().unwrap();
        super::super::ensure_text_runs(p, &o.r.fonts);
        let run = p
            .text_runs
            .iter()
            .find(|t| t.text.contains("Folha"))
            .unwrap()
            .clone();
        // Largura do original: "Folha numero 1" em Helvetica 20 tem 131,2 pt.
        let k = run.width / 131.2;
        assert!((0.9..1.8).contains(&k), "largura {}", run.width);
        let y = run.top + run.height / 2.0;
        o.r.mouse_down(run.x + 1.0, y, rush_ipc::Button::Left, Mods::default());
        o.r.mouse_move(run.x + run.width + 2.0, y);
        o.r.mouse_up(
            run.x + run.width + 2.0,
            y,
            rush_ipc::Button::Left,
            Mods::default(),
        );
        assert_eq!(o.r.page.as_ref().unwrap().sel_text.trim(), "Folha numero 1");

        o.sent.lock().unwrap().clear();
        o.r.pdf_find("numero", Options::default(), true, false);
        o.until("a busca", |r| {
            r.pdf.as_ref().unwrap().search.found.len() == 3
        });
        o.r.pdf_find("numero", Options::default(), true, true);
        let count = decode_sent(&o.sent.lock().unwrap())
            .into_iter()
            .filter_map(|m| match m {
                ToBrowser::Find(FindNote::Count { current, total, .. }) => Some((current, total)),
                _ => None,
            })
            .next_back();
        assert_eq!(count, Some((2, 3)));
    }

    #[test]
    fn password_download_and_print() {
        let data = sample(Some("segredo"));
        let mut o = show(data.clone());
        o.until("o pedido de senha", |r| {
            text_of(r, "box").contains("protegido")
        });
        o.r.pdf_message(r#"{"op":"password","value":"errada"}"#);
        o.until("a recusa", |r| text_of(r, "box").contains("incorreta"));
        o.r.pdf_message(r#"{"op":"password","value":"segredo"}"#);
        o.until("a página", painted);
        o.until("o texto", |r| text_of(r, "doc").contains("Folha numero 1"));

        o.sent.lock().unwrap().clear();
        o.r.pdf_message(r#"{"op":"download"}"#);
        assert!(decode_sent(&o.sent.lock().unwrap()).iter().any(
            |m| matches!(m, ToBrowser::SavePdf { filename, data: d } if filename == "doc.pdf" && *d == data)
        ));

        let layout = o.r.pdf_print(PrintJob::Layout).unwrap();
        assert_eq!(layout.pages, 3);
        assert!((layout.page_mm.0 - 105.8).abs() < 0.1);
        let page =
            o.r.pdf_print(PrintJob::Raster { page: 1, dpi: 72 })
                .unwrap();
        assert_eq!((page.width, page.height), (300, 400));
        assert!(o
            .r
            .pdf_print(PrintJob::Raster { page: 9, dpi: 72 })
            .is_err());
    }

    #[test]
    fn broken_files_explain_themselves() {
        let mut o = show(b"%PDF-1.4\nnada aqui".to_vec());
        o.until("o aviso", |r| text_of(r, "box").contains("danificado"));
        // Mensagens fora do combinado não derrubam nada.
        for m in [
            "",
            "[]",
            r#"{"op":"want","list":[{"p":-1,"s":1e99}]}"#,
            r#"{"op":"text"}"#,
        ] {
            o.r.pdf_message(m);
        }
    }
}
