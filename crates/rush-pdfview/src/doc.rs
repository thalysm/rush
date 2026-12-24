//! O documento: páginas, desenho, texto, links, sumário e dados.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rush_canvas::{Context2D, Paint};
use rush_gfx::{Affine, Color, Image};
use rush_unicode::search::Options;

use crate::crypt::Crypto;
use crate::file::{File, OpenError};
use crate::font::{Font, Fonts};
use crate::interp::{norm, Run as Interp, Shared};
use crate::obj::{text, Dict, Obj};
use crate::text::{self as lines, Run};

const MAX_PAGES: usize = 100_000;
/// Prazo para desenhar uma página.
const PAGE_TIME: Duration = Duration::from_secs(20);
const MAX_SIDE: f32 = 16384.0;
/// Pixels de uma página desenhada.
const MAX_AREA: f32 = 64e6;

struct Page {
    dict: Rc<Dict>,
    /// Número do objeto (alvo dos destinos).
    num: Option<u32>,
    /// `CropBox` dentro da `MediaBox`, em pontos.
    area: [f32; 4],
    rotate: i32,
    unit: f32,
    resources: Option<Rc<Dict>>,
}

/// Texto já extraído, por página e rotação.
type Texts = HashMap<(usize, i32), Rc<Vec<Run>>>;

pub struct Document {
    file: File,
    pages: Vec<Page>,
    fonts: Box<dyn Fonts>,
    cache: RefCell<HashMap<u32, Rc<Font>>>,
    hidden: HashSet<u32>,
    texts: RefCell<Texts>,
}

pub struct Rendered {
    pub image: Image,
    /// Parou no meio: prazo, limite ou cancelamento.
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dest {
    /// Página e altura (pontos a partir do topo dela, sem rotação extra).
    Page(usize, Option<f32>),
    Uri(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// x, y, largura e altura em pontos.
    pub rect: [f32; 4],
    pub dest: Dest,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    pub title: String,
    pub level: u32,
    pub dest: Option<Dest>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub producer: String,
    pub created: String,
    pub version: String,
    pub encrypted: bool,
    /// O arquivo estava estragado e foi remontado.
    pub recovered: bool,
}

impl Document {
    pub fn open(
        data: Arc<Vec<u8>>,
        password: &str,
        crypto: Rc<dyn Crypto>,
        fonts: Box<dyn Fonts>,
    ) -> Result<Document, OpenError> {
        let file = match File::open(Arc::clone(&data), password.as_bytes(), Rc::clone(&crypto)) {
            // Senhas antigas são em PDFDocEncoding (Latin-1, na prática).
            Err(OpenError::Password(true))
                if password.chars().any(|c| !c.is_ascii() && (c as u32) < 256) =>
            {
                let latin: Vec<u8> = password.chars().map(|c| c as u32 as u8).collect();
                File::open(data, &latin, crypto)?
            }
            r => r?,
        };
        let mut d = Document {
            file,
            pages: Vec::new(),
            fonts,
            cache: RefCell::default(),
            hidden: HashSet::new(),
            texts: RefCell::default(),
        };
        d.load_pages();
        if d.pages.is_empty() {
            return Err(OpenError::Damaged);
        }
        d.load_layers();
        Ok(d)
    }

    fn catalog(&self) -> Rc<Dict> {
        match self.file.get(&self.file.trailer, "Root") {
            Obj::Dict(d) => d,
            _ => Rc::default(),
        }
    }

    fn load_pages(&mut self) {
        let root = self.catalog();
        let mut seen = HashSet::new();
        // (nó, herdado: recursos, MediaBox, CropBox, Rotate).
        let mut todo = Vec::new();
        if let Some(p) = root.get("Pages") {
            todo.push((p.clone(), Dict::default()));
        }
        while let Some((o, inherited)) = todo.pop() {
            if self.pages.len() >= MAX_PAGES || seen.len() > MAX_PAGES * 2 {
                break;
            }
            let num = match &o {
                Obj::Ref(i) => {
                    if !seen.insert(i.num) {
                        continue;
                    }
                    Some(i.num)
                }
                _ => None,
            };
            let Obj::Dict(d) = self.file.resolve(&o) else {
                continue;
            };
            let mut mine = inherited;
            for k in ["Resources", "MediaBox", "CropBox", "Rotate"] {
                if let Some(v) = d.get(k) {
                    mine.set(k, v.clone());
                }
            }
            let kids = self.file.get(&d, "Kids");
            match kids.array() {
                Some(k) if d.name("Type") != Some("Page") => {
                    todo.extend(k.iter().rev().map(|k| (k.clone(), mine.clone())));
                }
                _ => self.add_page(d, num, &mine),
            }
        }
        if self.pages.is_empty() {
            for n in self.file.loose_pages() {
                let o = self
                    .file
                    .resolve(&Obj::Ref(crate::obj::Id { num: n, gen: 0 }));
                if let Obj::Dict(d) = o {
                    self.add_page(Rc::clone(&d), Some(n), &d);
                }
            }
        }
    }

    fn add_page(&mut self, dict: Rc<Dict>, num: Option<u32>, props: &Dict) {
        let f = &self.file;
        let area = |k: &str| -> Option<[f32; 4]> {
            let b = norm(f.nums(&f.get(props, k)).try_into().ok()?);
            (b[2] - b[0] >= 1.0 && b[3] - b[1] >= 1.0 && b.iter().all(|v| v.abs() < 1e6))
                .then_some(b)
        };
        let media = area("MediaBox").unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let mut b = area("CropBox").map_or(media, |c| {
            [
                c[0].max(media[0]),
                c[1].max(media[1]),
                c[2].min(media[2]),
                c[3].min(media[3]),
            ]
        });
        if b[2] - b[0] < 1.0 || b[3] - b[1] < 1.0 {
            b = media;
        }
        let rotate = (f.get(props, "Rotate").int().unwrap_or(0).rem_euclid(360) / 90 * 90) as i32;
        let unit = f.get(&dict, "UserUnit").f32().unwrap_or(1.0);
        let resources = match f.get(props, "Resources") {
            Obj::Dict(r) => Some(r),
            _ => None,
        };
        self.pages.push(Page {
            dict,
            num,
            area: b,
            rotate,
            unit: if (0.1..=1000.0).contains(&unit) {
                unit
            } else {
                1.0
            },
            resources,
        });
    }

    /// Camadas (conteúdo opcional) que começam escondidas.
    fn load_layers(&mut self) {
        let f = &self.file;
        let root = self.catalog();
        let oc = f.get(&root, "OCProperties");
        let Some(oc) = oc.dict() else { return };
        let d = f.get(oc, "D");
        let Some(d) = d.dict() else { return };
        let ids = |o: Obj| -> Vec<u32> {
            o.array()
                .unwrap_or(&[])
                .iter()
                .filter_map(|o| match o {
                    Obj::Ref(i) => Some(i.num),
                    _ => None,
                })
                .collect()
        };
        let mut off = HashSet::new();
        if f.get(d, "BaseState").name() == Some("OFF") {
            off.extend(ids(f.get(oc, "OCGs")));
        }
        for i in ids(f.get(d, "ON")) {
            off.remove(&i);
        }
        off.extend(ids(f.get(d, "OFF")));
        self.hidden = off;
    }

    pub fn pages(&self) -> usize {
        self.pages.len()
    }

    /// Largura e altura em pontos, com `extra` graus de rotação a mais.
    pub fn size(&self, i: usize, extra: i32) -> (f32, f32) {
        let Some(p) = self.pages.get(i) else {
            return (0.0, 0.0);
        };
        let (w, h) = (
            (p.area[2] - p.area[0]) * p.unit,
            (p.area[3] - p.area[1]) * p.unit,
        );
        if (p.rotate + extra).rem_euclid(180) == 90 {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// Do espaço da página para a visão, com o eixo y para baixo.
    fn matrix(&self, i: usize, scale: f32, extra: i32) -> Affine {
        let p = &self.pages[i];
        let s = scale * p.unit;
        let [x0, y0, x1, y1] = p.area;
        match (p.rotate + extra).rem_euclid(360) {
            90 => Affine::new(0.0, s, s, 0.0, -y0 * s, -x0 * s),
            180 => Affine::new(-s, 0.0, 0.0, s, x1 * s, -y0 * s),
            270 => Affine::new(0.0, -s, -s, 0.0, y1 * s, x1 * s),
            _ => Affine::new(s, 0.0, 0.0, -s, -x0 * s, y1 * s),
        }
    }

    fn contents(&self, i: usize) -> Vec<u8> {
        let f = &self.file;
        let o = f.get(&self.pages[i].dict, "Contents");
        match &o {
            Obj::Stream(s) => f.decode(s).unwrap_or_default(),
            Obj::Array(a) => {
                let mut out = Vec::new();
                for o in a.iter() {
                    if let Some(d) = f.resolve(o).stream().and_then(|s| f.decode(s)) {
                        if out.len() + d.len() > crate::filter::MAX_OUT {
                            break;
                        }
                        out.extend(d);
                        out.push(b'\n');
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    }

    /// Desenha a página a `scale` px por ponto.
    pub fn render(
        &self,
        i: usize,
        scale: f32,
        extra: i32,
        cancel: Option<&AtomicBool>,
    ) -> Option<Rendered> {
        let page = self.pages.get(i)?;
        let (w, h) = self.size(i, extra);
        // Páginas enormes: reduz a escala em vez de recusar.
        let scale = scale
            .min(MAX_SIDE / w.max(h))
            .min((MAX_AREA / (w * h)).sqrt())
            .max(0.001);
        let (pw, ph) = (
            (w * scale).round().max(1.0) as u32,
            (h * scale).round().max(1.0) as u32,
        );
        let mut cv = Context2D::new(pw, ph);
        cv.set_fill_style(Paint::Color(Color::WHITE));
        cv.fill_rect(0.0, 0.0, pw as f32, ph as f32);
        // O arredondamento do tamanho entra na matriz: a página enche o bitmap.
        let fit = Affine::scale(pw as f32 / (w * scale), ph as f32 / (h * scale));
        let m = fit.then(&self.matrix(i, scale, extra));
        let shared = Shared {
            file: &self.file,
            fonts: &*self.fonts,
            cache: &self.cache,
            hidden: &self.hidden,
            cancel,
            deadline: Some(Instant::now() + PAGE_TIME),
        };
        let mut run = Interp::new(&shared, cv, m, true);
        run.content(&self.contents(i), page.resources.clone());
        self.annotations(i, |f, a| {
            let flags = f.get(a, "F").int().unwrap_or(0);
            let kind = f.get(a, "Subtype");
            if flags & (2 | 32) != 0 || kind.name() == Some("Popup") {
                return;
            }
            let ap = f.get(a, "AP");
            let n = ap.dict().map(|d| f.get(d, "N")).unwrap_or_default();
            let n = match &n {
                Obj::Dict(states) => f
                    .get(a, "AS")
                    .name()
                    .map(|s| f.get(states, s))
                    .unwrap_or_default(),
                o => o.clone(),
            };
            if let (Some(s), Ok(r)) = (n.stream(), f.nums(&f.get(a, "Rect")).try_into()) {
                run.appearance(s, r);
            }
        });
        let partial = run.stopped();
        Some(Rendered {
            image: run.finish().0,
            partial,
        })
    }

    fn annotations(&self, i: usize, mut each: impl FnMut(&File, &Dict)) {
        let f = &self.file;
        let a = f.get(&self.pages[i].dict, "Annots");
        for o in a.array().unwrap_or(&[]).iter().take(20_000) {
            if let Some(d) = f.resolve(o).dict() {
                each(f, d);
            }
        }
    }

    /// Texto da página com as posições em pontos.
    pub fn text(&self, i: usize, extra: i32) -> Rc<Vec<Run>> {
        let key = (i, extra.rem_euclid(360));
        if let Some(t) = self.texts.borrow().get(&key) {
            return Rc::clone(t);
        }
        let Some(page) = self.pages.get(i) else {
            return Rc::default();
        };
        let shared = Shared {
            file: &self.file,
            fonts: &*self.fonts,
            cache: &self.cache,
            hidden: &self.hidden,
            cancel: None,
            deadline: Some(Instant::now() + PAGE_TIME),
        };
        let mut run = Interp::new(
            &shared,
            Context2D::new(1, 1),
            self.matrix(i, 1.0, extra),
            false,
        );
        run.content(&self.contents(i), page.resources.clone());
        let t = Rc::new(lines::runs(&run.finish().1.unwrap_or_default()));
        let mut cache = self.texts.borrow_mut();
        if cache.len() > 512 {
            cache.clear();
        }
        cache.insert(key, Rc::clone(&t));
        t
    }

    /// Ocorrências de `query` na página: os retângulos (x, y, largura e
    /// altura em pontos) de cada uma, um por trecho de linha.
    pub fn search(&self, i: usize, query: &str, o: Options, extra: i32) -> Vec<Vec<[f32; 4]>> {
        let runs = self.text(i, extra);
        lines::search(&runs, query, o)
            .into_iter()
            .map(|((r0, u0), (r1, u1))| {
                (r0..=r1)
                    .filter_map(|k| {
                        let r = runs.get(k)?;
                        let from = if k == r0 { u0 } else { 0 };
                        let to = if k == r1 { u1 } else { r.at.len() - 1 };
                        r.rect(from, to)
                    })
                    .collect()
            })
            .collect()
    }

    pub fn links(&self, i: usize, extra: i32) -> Vec<Link> {
        let mut out = Vec::new();
        if i >= self.pages.len() {
            return out;
        }
        let m = self.matrix(i, 1.0, extra);
        self.annotations(i, |f, a| {
            if f.get(a, "Subtype").name() != Some("Link") {
                return;
            }
            let Ok(r) = <[f32; 4]>::try_from(f.nums(&f.get(a, "Rect"))) else {
                return;
            };
            let r = norm(r);
            let r = m.map_rect(&rush_gfx::Rect::new(r[0], r[1], r[2] - r[0], r[3] - r[1]));
            if let Some(dest) = self.action(a) {
                out.push(Link {
                    rect: [r.x, r.y, r.w, r.h],
                    dest,
                });
            }
        });
        out
    }

    /// Destino de um link ou item do sumário (`Dest` ou `A`).
    fn action(&self, d: &Dict) -> Option<Dest> {
        let f = &self.file;
        if let Some(o) = d.get("Dest") {
            return self.dest(o, 0);
        }
        let a = f.get(d, "A");
        let a = a.dict()?;
        match f.get(a, "S").name()? {
            "GoTo" => self.dest(a.get("D")?, 0),
            "URI" => {
                let u = f.get(a, "URI");
                let u = String::from_utf8_lossy(u.str()?).trim().to_string();
                (!u.is_empty() && u.len() < 8192).then_some(Dest::Uri(u))
            }
            _ => None,
        }
    }

    fn dest(&self, o: &Obj, depth: u32) -> Option<Dest> {
        if depth > 4 {
            return None;
        }
        let f = &self.file;
        let o = f.resolve(o);
        let key: Rc<[u8]> = match &o {
            Obj::Array(a) => {
                let page = match a.first()? {
                    Obj::Ref(i) => self.pages.iter().position(|p| p.num == Some(i.num))?,
                    o => usize::try_from(o.int()?)
                        .ok()
                        .filter(|i| *i < self.pages.len())?,
                };
                let num = |i: usize| a.get(i).and_then(|o| f.resolve(o).f32());
                let at = match a.get(1).map(|o| f.resolve(o)).as_ref().and_then(Obj::name) {
                    Some("XYZ") => num(2).zip(num(3)).or(num(3).map(|y| (0.0, y))),
                    Some("FitH" | "FitBH") => num(2).map(|y| (0.0, y)),
                    Some("FitR") => num(2).zip(num(5)),
                    _ => None,
                };
                let y = at.map(|(x, y)| self.matrix(page, 1.0, 0).apply(x, y).1.max(0.0));
                return Some(Dest::Page(page, y));
            }
            Obj::Dict(d) => return self.dest(d.get("D")?, depth + 1),
            Obj::Name(n) => n.as_bytes().into(),
            Obj::Str(s) => Rc::clone(s),
            _ => return None,
        };
        let root = self.catalog();
        if let Some(d) = f.get(&root, "Dests").dict() {
            if let Some(v) = d.get(&String::from_utf8_lossy(&key)) {
                return self.dest(v, depth + 1);
            }
        }
        let names = f.get(&root, "Names");
        let v = self.name_tree(names.dict()?.get("Dests")?, &key)?;
        self.dest(&v, depth + 1)
    }

    /// Busca `key` numa árvore de nomes.
    fn name_tree(&self, root: &Obj, key: &[u8]) -> Option<Obj> {
        let f = &self.file;
        let mut todo = vec![root.clone()];
        let mut left = 10_000;
        while let Some(o) = todo.pop() {
            left -= 1;
            if left == 0 {
                return None;
            }
            let o = f.resolve(&o);
            let Some(d) = o.dict() else { continue };
            let limits = f.get(d, "Limits");
            if let Some([a, b]) = limits.array() {
                let (a, b) = (f.resolve(a), f.resolve(b));
                if let (Some(a), Some(b)) = (a.str(), b.str()) {
                    if key < a || key > b {
                        continue;
                    }
                }
            }
            for p in f.get(d, "Names").array().unwrap_or(&[]).chunks_exact(2) {
                if f.resolve(&p[0]).str() == Some(key) {
                    return Some(p[1].clone());
                }
            }
            todo.extend(
                f.get(d, "Kids")
                    .array()
                    .unwrap_or(&[])
                    .iter()
                    .rev()
                    .cloned(),
            );
        }
        None
    }

    /// Sumário em ordem, com o nível de cada item.
    pub fn outline(&self) -> Vec<Outline> {
        let f = &self.file;
        let mut out = Vec::new();
        let root = f.get(&self.catalog(), "Outlines");
        let Some(first) = root.dict().and_then(|d| d.get("First")) else {
            return out;
        };
        let mut seen = HashSet::new();
        let mut todo = vec![(first.clone(), 0u32)];
        while let Some((o, level)) = todo.pop() {
            if let Obj::Ref(i) = &o {
                if !seen.insert(i.num) {
                    continue;
                }
            }
            if out.len() >= 20_000 {
                break;
            }
            let o = f.resolve(&o);
            let Some(d) = o.dict() else { continue };
            out.push(Outline {
                title: f.get(d, "Title").str().map(text).unwrap_or_default(),
                level,
                dest: self.action(d),
            });
            if let Some(n) = d.get("Next") {
                todo.push((n.clone(), level));
            }
            if let Some(c) = d.get("First").filter(|_| level < 12) {
                todo.push((c.clone(), level + 1));
            }
        }
        out
    }

    /// Rótulo de cada página (`i`, `ii`, `1`...), se o arquivo define.
    pub fn labels(&self) -> Option<Vec<String>> {
        let f = &self.file;
        let root = self.catalog();
        let mut todo = vec![root.get("PageLabels")?.clone()];
        let mut ranges: Vec<(usize, Rc<Dict>)> = Vec::new();
        let mut left = 10_000;
        while let Some(o) = todo.pop() {
            left -= 1;
            if left == 0 {
                break;
            }
            let o = f.resolve(&o);
            let Some(d) = o.dict() else { continue };
            for p in f.get(d, "Nums").array().unwrap_or(&[]).chunks_exact(2) {
                if let (Some(n), Obj::Dict(l)) = (f.resolve(&p[0]).int(), f.resolve(&p[1])) {
                    ranges.push((n.max(0) as usize, l));
                }
            }
            todo.extend(
                f.get(d, "Kids")
                    .array()
                    .unwrap_or(&[])
                    .iter()
                    .rev()
                    .cloned(),
            );
        }
        ranges.sort_by_key(|r| r.0);
        if ranges.is_empty() {
            return None;
        }
        let v = (0..self.pages.len())
            .map(|i| {
                let Some((from, d)) = ranges.iter().rev().find(|r| r.0 <= i) else {
                    return (i + 1).to_string();
                };
                let n = f.get(d, "St").int().unwrap_or(1).max(1) as usize + (i - from);
                let prefix = f.get(d, "P").str().map(text).unwrap_or_default();
                let num = match f.get(d, "S").name() {
                    Some("D") => n.to_string(),
                    Some("R") => roman(n).to_uppercase(),
                    Some("r") => roman(n),
                    Some("A") => letters(n).to_uppercase(),
                    Some("a") => letters(n),
                    _ => String::new(),
                };
                prefix + &num
            })
            .collect();
        Some(v)
    }

    pub fn info(&self) -> Info {
        let f = &self.file;
        let d = f.get(&f.trailer, "Info");
        let s = |k: &str| {
            d.dict()
                .and_then(|d| f.get(d, k).str().map(text))
                .map(|t| t.trim().chars().take(500).collect())
                .unwrap_or_default()
        };
        Info {
            title: s("Title"),
            author: s("Author"),
            subject: s("Subject"),
            producer: s("Producer"),
            created: s("CreationDate"),
            version: f.version(),
            encrypted: f.encrypted(),
            recovered: f.was_recovered(),
        }
    }
}

fn roman(mut n: usize) -> String {
    let mut s = String::new();
    if n > 9999 {
        return n.to_string();
    }
    for (v, t) in [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ] {
        while n >= v {
            s.push_str(t);
            n -= v;
        }
    }
    s
}

fn letters(n: usize) -> String {
    let c = (b'a' + ((n - 1) % 26) as u8) as char;
    std::iter::repeat(c)
        .take(((n - 1) / 26 + 1).min(64))
        .collect()
}
