//! Fontes do Rush: as do sistema e as da web (`@font-face`).
//!
//! Implementa as portas `TextMeasurer` e `GlyphSource` de `rush-gfx` usando
//! `fontdue` para ler e rasterizar TrueType/OpenType. A escolha da face
//! segue o algoritmo do CSS Fonts 4: percorre a lista `font-family` em
//! ordem; em cada família escolhe estilo e o peso mais próximo; e, caractere
//! a caractere, usa a primeira face cujo `unicode-range` cobre o caractere e
//! que tem o glifo. Depois da lista vêm a fonte padrão e fontes de símbolos.
//!
//! - Fontes da web chegam já decodificadas (sfnt) por
//!   [`Fonts::register_web_font`]; `local()` por [`Fonts::register_local_font`].
//! - Fontes variáveis (Inter, Geist...) ganham uma instância estática por
//!   peso usado (`rush_font::instance`), como o `font-weight` do navegador.
//! - Sem a face do peso/estilo pedido, há negrito e itálico sintéticos.
//! - Faces são lidas sob demanda, uma cópia por arquivo/instância; as da web
//!   são descartadas quando nenhuma página dona as usa mais.
//! - Caches de avanço e de glifos são por face real escolhida e limitados.
//!
//! Uso exclusivo da thread de interface (estado em `RefCell`).

mod synth;
mod system;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use fontdue::{Font, FontSettings};
use rush_font::face;
use rush_gfx::{family, FontSpec, GlyphBitmap, GlyphSource, LineMetrics, TextMeasurer};

pub use rush_font::FaceDescriptor;

/// Limite de glifos rasterizados em cache (~ alguns MB no pior caso).
const GLYPH_CACHE_MAX: usize = 4096;
const ADVANCE_CACHE_MAX: usize = 16384;
const CHAIN_CACHE_MAX: usize = 512;
/// Instâncias de uma mesma fonte variável (pesos × tamanhos ópticos).
const MAX_INSTANCES: usize = 8;

/// Tamanhos quantizados em 1/4 px para reaproveitar cache.
fn size_key(px: f32) -> u16 {
    (px * 4.0).round().clamp(1.0, 4000.0) as u16
}

/// Uma fonte lida pelo fontdue (um arquivo ou uma instância).
struct Face {
    font: Font,
    /// Kerning de pares (`GPOS`/`kern`), compartilhado entre instâncias.
    kern: Option<Rc<rush_font::Kerning>>,
    /// Unidades por em, para converter o kerning em px.
    upem: f32,
    /// Peso real (do `OS/2` ou da instância), para decidir o negrito sintético.
    weight: u16,
}

#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Unloaded,
    Loaded(u32),
    Failed,
}

enum Data {
    /// Bytes sfnt da web. Fontes estáticas os soltam depois de lidas;
    /// variáveis os guardam para gerar instâncias.
    Bytes(Vec<u8>),
    /// Arquivo do sistema (candidatos, o primeiro que ler vale).
    Files(Vec<PathBuf>),
    Gone,
}

/// Eixos de uma fonte variável que o Rush ajusta.
struct VarInfo {
    wght: Option<rush_font::Axis>,
    opsz: Option<rush_font::Axis>,
    /// (peso, tamanho óptico) → face.
    instances: Vec<((u16, u16), u32)>,
}

/// Uma origem de face: um `@font-face` (web/`local()`) ou um arquivo do
/// sistema de uma família conhecida.
struct Source {
    desc: FaceDescriptor,
    data: Data,
    base: Slot,
    var: Option<VarInfo>,
    /// Páginas que registraram esta face (vazio = do sistema, permanente).
    owners: Vec<u64>,
    web: bool,
    hash: u64,
}

/// Uma face candidata na cadeia de uma `FontSpec`.
#[derive(Clone, Copy)]
struct Entry {
    source: u32,
    /// Peso a usar (instância de fonte variável).
    weight: u16,
    want_weight: u16,
    want_italic: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ChainKey {
    families: [u32; 4],
    weight: u16,
    italic: bool,
    mono: bool,
}

/// Glifo resolvido para um caractere numa cadeia e tamanho.
#[derive(Clone, Copy)]
struct Resolved {
    face: u32,
    gid: u16,
    advance: f32,
    /// Tamanho em px já com `size-adjust`.
    px: f32,
    /// bit 0: negrito sintético; bit 1: itálico sintético.
    synth: u8,
}

#[derive(Default)]
struct Registry {
    sources: Vec<Source>,
    faces: Vec<Option<Face>>,
    /// Fontes da web por família.
    web_by_family: HashMap<u32, Vec<u32>>,
    /// Fontes do sistema por nome de família conhecida (índice em FAMILIES).
    sys_by_known: HashMap<usize, Vec<u32>>,
    chain_ids: HashMap<ChainKey, u32>,
    chains: Vec<Rc<[Entry]>>,
    resolved: HashMap<(u32, char, u16), Resolved>,
    metrics: HashMap<(u32, u16), LineMetrics>,
    glyphs: HashMap<(u32, u16, u16, u8), Rc<GlyphBitmap>>,
    dirs: Vec<PathBuf>,
    /// Fonte forçada por `RUSH_FONT` (vira a regular da fonte padrão).
    custom: Option<PathBuf>,
}

pub struct Fonts {
    reg: RefCell<Registry>,
    misses: Cell<u64>,
}

#[derive(Debug)]
pub struct NoFontError;

impl std::fmt::Display for NoFontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "nenhuma fonte do sistema encontrada (defina RUSH_FONT com o caminho de um .ttf)",
        )
    }
}

impl std::error::Error for NoFontError {}

fn hash_bytes(b: &[u8]) -> u64 {
    // FNV-1a de 64 bits sobre o tamanho e uma amostra espaçada.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ b.len() as u64;
    let step = (b.len() / 4096).max(1);
    for &x in b.iter().step_by(step) {
        h ^= x as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Peso do `OS/2` (usWeightClass) de um sfnt.
fn os2_weight(sfnt: &[u8]) -> Option<u16> {
    let s = rush_font::Sfnt::parse(sfnt).ok()?;
    let t = s.table(b"OS/2")?;
    let w = u16::from_be_bytes([*t.get(4)?, *t.get(5)?]);
    (1..=1000).contains(&w).then_some(w)
}

fn kerning(bytes: &[u8]) -> Option<Rc<rush_font::Kerning>> {
    rush_font::Kerning::parse(bytes).map(Rc::new)
}

fn parse_font(bytes: &[u8]) -> Option<Font> {
    let settings = FontSettings {
        load_substitutions: false,
        ..FontSettings::default()
    };
    Font::from_bytes(bytes, settings).ok()
}

/// Tamanho óptico quantizado (poucas instâncias para muitos tamanhos).
fn opsz_step(px: f32) -> u16 {
    const STEPS: [u16; 12] = [9, 11, 12, 14, 16, 18, 20, 24, 32, 48, 72, 96];
    let p = px.round().max(1.0) as u16;
    *STEPS
        .iter()
        .min_by_key(|&&s| (s as i32 - p as i32).unsigned_abs())
        .unwrap_or(&16)
}

impl Registry {
    fn invalidate(&mut self) {
        self.chain_ids.clear();
        self.chains.clear();
        self.resolved.clear();
        self.metrics.clear();
        self.glyphs.clear();
    }

    fn add_face(&mut self, f: Face) -> u32 {
        if let Some(i) = self.faces.iter().position(Option::is_none) {
            self.faces[i] = Some(f);
            i as u32
        } else {
            self.faces.push(Some(f));
            (self.faces.len() - 1) as u32
        }
    }

    fn push_source(&mut self, s: Source) -> u32 {
        self.sources.push(s);
        (self.sources.len() - 1) as u32
    }

    /// Fontes do sistema de uma família conhecida (testa os arquivos uma vez).
    fn known_sources(&mut self, idx: usize) -> Vec<u32> {
        if let Some(v) = self.sys_by_known.get(&idx) {
            return v.clone();
        }
        let fam = &system::FAMILIES[idx];
        let mut out = Vec::new();
        let default_family = system::DEFAULT_SANS[0] == fam.names[0];
        for kf in fam.faces {
            let mut paths = Vec::new();
            if default_family && kf.weight == 400 && !kf.italic {
                if let Some(c) = &self.custom {
                    paths.push(c.clone());
                }
            }
            for name in kf.files {
                for d in &self.dirs {
                    let p = d.join(name);
                    if p.is_file() {
                        paths.push(p);
                    }
                }
            }
            if paths.is_empty() {
                continue;
            }
            let mut desc = FaceDescriptor::new(family::id(fam.names[0]));
            desc.weight = (kf.weight, kf.weight);
            desc.italic = kf.italic;
            let id = self.push_source(Source {
                desc,
                data: Data::Files(paths),
                base: Slot::Unloaded,
                var: None,
                owners: Vec::new(),
                web: false,
                hash: 0,
            });
            out.push(id);
        }
        self.sys_by_known.insert(idx, out.clone());
        out
    }

    fn known_index(names: &[&str]) -> Vec<usize> {
        names
            .iter()
            .filter_map(|n| {
                system::FAMILIES
                    .iter()
                    .position(|f| f.names.iter().any(|a| a.eq_ignore_ascii_case(n)))
            })
            .collect()
    }

    /// Fontes do sistema para um id de família (genérica ou com nome).
    fn system_sources(&mut self, id: u32) -> Vec<u32> {
        if id < 16 {
            for k in Self::known_index(system::generic_candidates(id)) {
                let v = self.known_sources(k);
                if !v.is_empty() {
                    return v;
                }
            }
            return Vec::new();
        }
        match system::known_by_id(id) {
            Some(k) => self.known_sources(k),
            None => Vec::new(),
        }
    }

    /// Escolhe, dentre `cands`, as faces para o peso/estilo pedidos.
    fn pick(&self, cands: &[u32], weight: u16, italic: bool, out: &mut Vec<Entry>) {
        let sel = face::select(
            cands
                .iter()
                .map(|&i| (i as usize, &self.sources[i as usize].desc)),
            weight,
            italic,
        );
        // As registradas por último ganham nas faixas que se sobrepõem.
        for &i in sel.iter().rev() {
            let d = &self.sources[i].desc;
            out.push(Entry {
                source: i as u32,
                weight: face::used_weight(weight, d.weight.0, d.weight.1),
                want_weight: weight,
                want_italic: italic,
            });
        }
    }

    fn chain(&mut self, spec: &FontSpec) -> u32 {
        let key = ChainKey {
            families: spec.families,
            weight: spec.weight.clamp(1, 1000),
            italic: spec.italic,
            mono: spec.mono,
        };
        if let Some(&c) = self.chain_ids.get(&key) {
            return c;
        }
        if self.chains.len() >= CHAIN_CACHE_MAX {
            self.invalidate();
        }
        let mut list: Vec<u32> = key
            .families
            .iter()
            .copied()
            .take_while(|&f| f != 0)
            .collect();
        if list.is_empty() && key.mono {
            list.push(family::MONOSPACE);
        }
        let mut entries = Vec::new();
        for &fam in &list {
            if let Some(web) = self.web_by_family.get(&fam).cloned() {
                if !web.is_empty() {
                    self.pick(&web, key.weight, key.italic, &mut entries);
                    continue;
                }
            }
            let sys = self.system_sources(fam);
            self.pick(&sys, key.weight, key.italic, &mut entries);
        }
        // Fonte padrão e fontes de símbolos.
        let default = self.system_sources(family::SANS_SERIF);
        self.pick(&default, key.weight, key.italic, &mut entries);
        for k in Self::known_index(system::FALLBACKS) {
            let v = self.known_sources(k);
            self.pick(&v, key.weight, key.italic, &mut entries);
        }
        let id = self.chains.len() as u32;
        self.chains.push(entries.into());
        self.chain_ids.insert(key, id);
        id
    }

    /// Lê a face-base de uma origem (sob demanda).
    fn load_base(&mut self, si: usize) -> Option<u32> {
        match self.sources[si].base {
            Slot::Loaded(f) => return Some(f),
            Slot::Failed => return None,
            Slot::Unloaded => {}
        }
        let (font, weight, keep, kern) = match &self.sources[si].data {
            Data::Bytes(b) => {
                let font = parse_font(b);
                let axes = rush_font::variation_axes(b);
                let w = os2_weight(b).unwrap_or(self.sources[si].desc.weight.0);
                (font, w, !axes.is_empty(), kerning(b))
            }
            Data::Files(paths) => {
                let mut found = None;
                for p in paths {
                    if let Ok(bytes) = std::fs::read(p) {
                        if let Some(f) = parse_font(&bytes) {
                            let w = os2_weight(&bytes).unwrap_or(400);
                            found = Some((f, w, kerning(&bytes)));
                            break;
                        }
                    }
                }
                match found {
                    Some((f, w, k)) => (Some(f), w, false, k),
                    None => (None, 0, false, None),
                }
            }
            Data::Gone => (None, 0, false, None),
        };
        let Some(font) = font else {
            self.sources[si].base = Slot::Failed;
            return None;
        };
        if keep {
            if let Data::Bytes(b) = &self.sources[si].data {
                let axes = rush_font::variation_axes(b);
                let find = |t: &[u8; 4]| axes.iter().copied().find(|a| &a.tag == t);
                self.sources[si].var = Some(VarInfo {
                    wght: find(b"wght"),
                    opsz: find(b"opsz"),
                    instances: Vec::new(),
                });
            }
        } else if self.sources[si].web {
            self.sources[si].data = Data::Gone; // já lida: solta os bytes
        }
        let base_weight = match &self.sources[si].var {
            Some(VarInfo { wght: Some(a), .. }) => a.default.round() as u16,
            _ => weight,
        };
        let upem = font.units_per_em();
        let id = self.add_face(Face {
            font,
            weight: base_weight,
            kern,
            upem,
        });
        self.sources[si].base = Slot::Loaded(id);
        Some(id)
    }

    /// Face concreta de uma entrada no tamanho `px` (instância, se variável).
    fn face_for(&mut self, e: &Entry, px: f32) -> Option<u32> {
        let si = e.source as usize;
        let base = self.load_base(si)?;
        let Some(var) = &self.sources[si].var else {
            return Some(base);
        };
        let w = var
            .wght
            .map(|a| (e.weight as f32).clamp(a.min, a.max).round() as u16);
        let o = var
            .opsz
            .map(|a| (opsz_step(px) as f32).clamp(a.min, a.max).round() as u16);
        let is_default = var
            .wght
            .map_or(true, |a| w == Some(a.default.round() as u16))
            && var
                .opsz
                .map_or(true, |a| o == Some(a.default.round() as u16));
        if is_default {
            return Some(base);
        }
        let key = (w.unwrap_or(0), o.unwrap_or(0));
        if let Some(&(_, f)) = var.instances.iter().find(|(k, _)| *k == key) {
            return Some(f);
        }
        if var.instances.len() >= MAX_INSTANCES {
            // Teto de instâncias: usa a mais próxima.
            let near = var.instances.iter().min_by_key(|(k, _)| {
                (k.0 as i32 - key.0 as i32).abs() * 4 + (k.1 as i32 - key.1 as i32).abs()
            });
            return near.map(|n| n.1).or(Some(base));
        }
        let Data::Bytes(bytes) = &self.sources[si].data else {
            return Some(base);
        };
        let mut coords = Vec::new();
        if let Some(w) = w {
            coords.push((*b"wght", w as f32));
        }
        if let Some(o) = o {
            coords.push((*b"opsz", o as f32));
        }
        let inst = rush_font::instance(bytes, &coords)
            .ok()
            .and_then(|b| parse_font(&b));
        let kern = self.faces[base as usize]
            .as_ref()
            .and_then(|f| f.kern.clone());
        let id = match inst {
            Some(font) => {
                let upem = font.units_per_em();
                self.add_face(Face {
                    font,
                    weight: w.unwrap_or(400),
                    kern,
                    upem,
                })
            }
            None => base,
        };
        if let Some(v) = self.sources[si].var.as_mut() {
            v.instances.push((key, id));
        }
        Some(id)
    }

    fn resolve(&mut self, chain: u32, ch: char, size: f32) -> Option<Resolved> {
        let key = (chain, ch, size_key(size));
        if let Some(r) = self.resolved.get(&key) {
            return Some(*r);
        }
        let entries = self.chains.get(chain as usize)?.clone();
        let c = ch as u32;
        let blank = ch.is_whitespace() || ch.is_control();
        let mut first: Option<(Entry, u32)> = None;
        let mut found: Option<(Entry, u32)> = None;
        for e in entries.iter() {
            let src = &self.sources[e.source as usize];
            if !src.desc.ranges.contains(c) {
                continue;
            }
            let px = size * src.desc.size_adjust;
            let Some(f) = self.face_for(e, px) else {
                continue;
            };
            if first.is_none() {
                first = Some((*e, f));
            }
            let has = self.faces[f as usize]
                .as_ref()
                .is_some_and(|fc| fc.font.lookup_glyph_index(ch) != 0);
            if has || blank {
                found = Some((*e, f));
                break;
            }
        }
        let (e, f) = found.or(first)?;
        let src = &self.sources[e.source as usize];
        let px = size * src.desc.size_adjust;
        let face = self.faces[f as usize].as_ref()?;
        let gid = face.font.lookup_glyph_index(ch);
        let advance = face.font.metrics_indexed(gid, px).advance_width;
        let mut synth = 0u8;
        if e.want_weight >= 600 && face.weight < 600 {
            synth |= 1;
        }
        if e.want_italic && !src.desc.italic {
            synth |= 2;
        }
        let r = Resolved {
            face: f,
            gid,
            advance,
            px,
            synth,
        };
        if self.resolved.len() >= ADVANCE_CACHE_MAX {
            self.resolved.clear();
        }
        self.resolved.insert(key, r);
        Some(r)
    }

    /// Kerning (px) entre dois glifos vizinhos da mesma face e tamanho.
    fn kern(&self, a: &Resolved, b: &Resolved) -> f32 {
        if a.face != b.face || a.px != b.px {
            return 0.0;
        }
        let Some(f) = self.faces[a.face as usize].as_ref() else {
            return 0.0;
        };
        match &f.kern {
            Some(k) => k.get(a.gid, b.gid) as f32 * a.px / f.upem,
            None => 0.0,
        }
    }

    fn line_metrics(&mut self, chain: u32, size: f32) -> LineMetrics {
        let key = (chain, size_key(size));
        if let Some(m) = self.metrics.get(&key) {
            return *m;
        }
        // Fonte primária: a primeira da cadeia que cobre o espaço e carrega.
        let entries = self.chains.get(chain as usize).cloned().unwrap_or_default();
        let mut out = LineMetrics {
            ascent: size * 0.8,
            descent: size * 0.2,
            line_gap: 0.0,
        };
        for e in entries.iter() {
            let d = self.sources[e.source as usize].desc.clone();
            if !d.ranges.contains(0x20) {
                continue;
            }
            let px = size * d.size_adjust;
            let Some(f) = self.face_for(e, px) else {
                continue;
            };
            if let Some(m) = self.faces[f as usize]
                .as_ref()
                .and_then(|fc| fc.font.horizontal_line_metrics(px))
            {
                out = LineMetrics {
                    ascent: d.ascent_override.map_or(m.ascent, |a| a * size),
                    descent: d.descent_override.map_or(-m.descent, |a| a * size),
                    line_gap: d.line_gap_override.map_or(m.line_gap, |a| a * size).max(0.0),
                };
            }
            break;
        }
        self.metrics.insert(key, out);
        out
    }

    fn rebuild_web_index(&mut self) {
        self.web_by_family.clear();
        for (i, s) in self.sources.iter().enumerate() {
            if s.web && !s.owners.is_empty() {
                self.web_by_family
                    .entry(s.desc.family)
                    .or_default()
                    .push(i as u32);
            }
        }
    }

    /// Solta as faces de uma origem sem donos.
    fn unload(&mut self, si: usize) {
        let s = &mut self.sources[si];
        let mut ids = Vec::new();
        if let Slot::Loaded(f) = s.base {
            ids.push(f);
        }
        if let Some(v) = s.var.take() {
            ids.extend(v.instances.iter().map(|i| i.1));
        }
        s.base = Slot::Failed;
        s.data = Data::Gone;
        for f in ids {
            if let Some(slot) = self.faces.get_mut(f as usize) {
                *slot = None;
            }
        }
    }
}

impl Fonts {
    /// Prepara o registro e lê a fonte padrão (as demais sob demanda).
    pub fn system() -> Result<Self, NoFontError> {
        let reg = Registry {
            dirs: system::font_dirs(),
            custom: std::env::var_os("RUSH_FONT").map(PathBuf::from),
            ..Default::default()
        };
        let fonts = Self {
            reg: RefCell::new(reg),
            misses: Cell::new(0),
        };
        {
            let mut r = fonts.reg.borrow_mut();
            // `RUSH_FONT`, se definida, entra como a regular da Segoe UI.
            let sources = r.system_sources(family::SANS_SERIF);
            let regular = sources.iter().copied().find(|&i| {
                let d = &r.sources[i as usize].desc;
                d.weight.0 == 400 && !d.italic
            });
            let ok = regular
                .or(sources.first().copied())
                .is_some_and(|i| r.load_base(i as usize).is_some());
            if !ok {
                return Err(NoFontError);
            }
        }
        Ok(fonts)
    }

    /// Registra uma face da web (bytes sfnt já decodificados). `owner`
    /// identifica a página dona (ver [`Fonts::retain_owners`]). Devolve
    /// `false` se os bytes não forem uma fonte legível.
    pub fn register_web_font(&self, owner: u64, desc: &FaceDescriptor, sfnt: Vec<u8>) -> bool {
        if rush_font::Sfnt::parse(&sfnt).is_err() {
            return false;
        }
        let hash = hash_bytes(&sfnt);
        let mut r = self.reg.borrow_mut();
        if let Some(s) = r
            .sources
            .iter_mut()
            .find(|s| s.web && s.hash == hash && s.desc == *desc && !s.owners.is_empty())
        {
            if !s.owners.contains(&owner) {
                s.owners.push(owner);
            }
            return true;
        }
        let si = r.push_source(Source {
            desc: desc.clone(),
            data: Data::Bytes(sfnt),
            base: Slot::Unloaded,
            var: None,
            owners: vec![owner],
            web: true,
            hash,
        });
        // Lê já, para não pagar o custo no meio do layout (e soltar os bytes
        // das fontes estáticas).
        if r.load_base(si as usize).is_none() {
            r.sources[si as usize].owners.clear();
            return false;
        }
        r.rebuild_web_index();
        r.invalidate();
        true
    }

    /// Registra um `src: local(nome)` de `@font-face`: uma fonte instalada
    /// usada com os descritores da regra (peso, `size-adjust`...).
    pub fn register_local_font(&self, owner: u64, desc: &FaceDescriptor, name: &str) -> bool {
        let Some((fam, weight, italic)) = system::parse_local(name) else {
            return false;
        };
        let mut r = self.reg.borrow_mut();
        let Some(k) = system::FAMILIES.iter().position(|f| std::ptr::eq(f, fam)) else {
            return false;
        };
        let sys = r.known_sources(k);
        let best = sys.iter().copied().min_by_key(|&i| {
            let d = &r.sources[i as usize].desc;
            d.rank(weight, italic)
        });
        let Some(best) = best else {
            return false;
        };
        let Data::Files(paths) = &r.sources[best as usize].data else {
            return false;
        };
        let paths = paths.clone();
        let hash = hash_bytes(paths[0].to_string_lossy().as_bytes());
        if let Some(s) = r
            .sources
            .iter_mut()
            .find(|s| s.web && s.hash == hash && s.desc == *desc && !s.owners.is_empty())
        {
            if !s.owners.contains(&owner) {
                s.owners.push(owner);
            }
            return true;
        }
        r.push_source(Source {
            desc: desc.clone(),
            data: Data::Files(paths),
            base: Slot::Unloaded,
            var: None,
            owners: vec![owner],
            web: true,
            hash,
        });
        r.rebuild_web_index();
        r.invalidate();
        true
    }

    /// Mantém só as fontes da web cujos donos passam em `keep`; as faces
    /// sem nenhum dono são descartadas (memória).
    pub fn retain_owners(&self, keep: impl Fn(u64) -> bool) {
        let mut r = self.reg.borrow_mut();
        let mut changed = false;
        for si in 0..r.sources.len() {
            let s = &mut r.sources[si];
            if !s.web || s.owners.is_empty() {
                continue;
            }
            let before = s.owners.len();
            s.owners.retain(|&o| keep(o));
            if s.owners.is_empty() {
                r.unload(si);
                changed = true;
            } else if s.owners.len() != before {
                changed = true;
            }
        }
        if changed {
            // Origens mortas no fim da lista podem sair de vez.
            while r
                .sources
                .last()
                .is_some_and(|s| s.web && s.owners.is_empty())
            {
                r.sources.pop();
            }
            r.rebuild_web_index();
            r.invalidate();
        }
    }

    /// Fontes da web registradas e vivas.
    pub fn web_font_count(&self) -> usize {
        self.reg
            .borrow()
            .sources
            .iter()
            .filter(|s| s.web && !s.owners.is_empty())
            .count()
    }

    /// Faces lidas no momento (arquivos e instâncias).
    pub fn loaded_faces(&self) -> usize {
        self.reg.borrow().faces.iter().flatten().count()
    }

    /// Quantos glifos estão em cache (diagnóstico).
    pub fn cached_glyphs(&self) -> usize {
        self.reg.borrow().glyphs.len()
    }

    pub fn cache_misses(&self) -> u64 {
        self.misses.get()
    }
}

impl TextMeasurer for Fonts {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        let mut r = self.reg.borrow_mut();
        let chain = r.chain(font);
        let mut prev: Option<Resolved> = None;
        let mut w = 0.0;
        for c in text.chars() {
            let Some(g) = r.resolve(chain, c, font.size) else {
                continue;
            };
            if let Some(p) = &prev {
                w += r.kern(p, &g);
            }
            w += g.advance + font.letter_spacing;
            prev = Some(g);
        }
        w
    }

    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        let mut r = self.reg.borrow_mut();
        let chain = r.chain(font);
        r.line_metrics(chain, font.size)
    }
}

impl GlyphSource for Fonts {
    fn for_each_glyph(&self, text: &str, font: &FontSpec, f: &mut dyn FnMut(f32, &GlyphBitmap)) {
        // Junta os glifos primeiro e só depois chama `f`, sem o registro
        // emprestado.
        let mut out: Vec<(f32, Rc<GlyphBitmap>)> = Vec::with_capacity(text.len());
        {
            let mut r = self.reg.borrow_mut();
            let chain = r.chain(font);
            let mut pen = 0.0;
            let mut prev: Option<Resolved> = None;
            for ch in text.chars() {
                let Some(g) = r.resolve(chain, ch, font.size) else {
                    continue;
                };
                if let Some(p) = &prev {
                    pen += r.kern(p, &g);
                }
                prev = Some(g);
                if !ch.is_whitespace() {
                    let key = (g.face, g.gid, size_key(g.px), g.synth);
                    let bmp = match r.glyphs.get(&key) {
                        Some(b) => b.clone(),
                        None => {
                            self.misses.set(self.misses.get() + 1);
                            let Some(face) = r.faces[g.face as usize].as_ref() else {
                                pen += g.advance + font.letter_spacing;
                                continue;
                            };
                            let (m, coverage) = face.font.rasterize_indexed(g.gid, g.px);
                            let mut b = GlyphBitmap {
                                width: m.width as u32,
                                height: m.height as u32,
                                left: m.xmin,
                                top: -(m.height as i32 + m.ymin),
                                coverage,
                            };
                            if g.synth & 1 != 0 {
                                b = synth::embolden(&b, synth::bold_extra(g.px));
                            }
                            if g.synth & 2 != 0 {
                                b = synth::oblique(&b);
                            }
                            let b = Rc::new(b);
                            if r.glyphs.len() >= GLYPH_CACHE_MAX {
                                r.glyphs.clear();
                            }
                            r.glyphs.insert(key, b.clone());
                            b
                        }
                    };
                    out.push((pen, bmp));
                }
                pen += g.advance + font.letter_spacing;
            }
        }
        for (pen, b) in &out {
            f(*pen, b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GEIST: &[u8] = include_bytes!("../../rush-font/tests/data/geist-latin.woff2");

    fn geist_desc() -> FaceDescriptor {
        let mut d = FaceDescriptor::new(family::id("Geist"));
        d.weight = (100, 900);
        d.ranges = rush_font::UnicodeRanges::new(vec![(0, 0xff), (0x2000, 0x206f)]);
        d
    }

    fn spec(families: &[&str], weight: u16) -> FontSpec {
        let mut s = FontSpec::new(16.0);
        for (slot, n) in s.families.iter_mut().zip(families) {
            *slot = family::id(n);
        }
        s.weight = weight;
        s.bold = weight >= 600;
        s
    }

    #[test]
    fn decoded_woff2_parses_with_fontdue() {
        let sfnt = rush_font::decode(GEIST).unwrap();
        let f = parse_font(&sfnt).expect("fontdue lê o sfnt decodificado");
        assert!(f.lookup_glyph_index('A') != 0);
        let (m, cov) = f.rasterize('A', 32.0);
        assert!(m.width > 10 && cov.iter().any(|&c| c > 200));
        let inst = rush_font::instance(&sfnt, &[(*b"wght", 700.0)]).unwrap();
        let b = parse_font(&inst).unwrap();
        assert!(b.metrics('A', 100.0).advance_width > f.metrics('A', 100.0).advance_width);
    }

    #[test]
    fn web_font_matching_and_fallback() {
        let fonts = Fonts::system().expect("fonte do sistema");
        let sys = fonts.advance("Hello", &spec(&["Geist", "sans-serif"], 400));
        let sfnt = rush_font::decode(GEIST).unwrap();
        assert!(fonts.register_web_font(1, &geist_desc(), sfnt.clone()));
        assert_eq!(fonts.web_font_count(), 1);
        // Mesma fonte, mesmo dono: não duplica.
        assert!(fonts.register_web_font(1, &geist_desc(), sfnt));
        assert_eq!(fonts.web_font_count(), 1);
        let regular = fonts.advance("Hello", &spec(&["Geist", "sans-serif"], 400));
        assert!(
            (regular - sys).abs() > 0.1,
            "trocou a fonte: {sys} → {regular}"
        );
        // Peso 700 numa fonte variável: instância mais larga, sem sintético.
        let bold = fonts.advance("Hello", &spec(&["Geist", "sans-serif"], 700));
        assert!(bold > regular + 0.5, "{regular} → {bold}");
        // Caractere fora do unicode-range (cirílico) cai para a próxima família.
        let cyr = fonts.advance("Ж", &spec(&["Geist", "sans-serif"], 400));
        let cyr_sys = fonts.advance("Ж", &spec(&["sans-serif"], 400));
        assert_eq!(cyr, cyr_sys);
        // Família desconhecida vai para a padrão.
        let unknown = fonts.advance("Hello", &spec(&["Nada Disso"], 400));
        assert_eq!(unknown, sys);
        // Kerning do GPOS: "AV" (-106/1000 em) fica mais estreito que A + V,
        // e o desenho anda o mesmo que a medida.
        let s = spec(&["Geist"], 400);
        let (a, v, av) = (
            fonts.advance("A", &s),
            fonts.advance("V", &s),
            fonts.advance("AV", &s),
        );
        assert!((a + v - av - 16.0 * 0.106).abs() < 0.01, "{a} + {v} → {av}");
        let mut pens = Vec::new();
        fonts.for_each_glyph("AV", &s, &mut |x, _| pens.push(x));
        assert!((pens[1] - (a - 16.0 * 0.106)).abs() < 0.01, "{pens:?}");
        // Sem donos, a fonte sai.
        fonts.retain_owners(|o| o != 1);
        assert_eq!(fonts.web_font_count(), 0);
        assert_eq!(fonts.advance("Hello", &spec(&["Geist"], 400)), sys);
    }

    #[test]
    fn system_weights_and_synthetic_bold() {
        let fonts = Fonts::system().unwrap();
        let mut r = fonts.reg.borrow_mut();
        let sys = r.system_sources(family::SANS_SERIF);
        let weights: Vec<u16> = sys
            .iter()
            .map(|&i| r.sources[i as usize].desc.weight.0)
            .collect();
        drop(r);
        if weights.contains(&600) {
            // Segoe UI: 600 usa o Semibold de verdade, sem sintético.
            let s = spec(&["system-ui"], 600);
            let mut r = fonts.reg.borrow_mut();
            let c = r.chain(&s);
            let g = r.resolve(c, 'a', 16.0).unwrap();
            assert_eq!(g.synth, 0);
            assert_eq!(r.faces[g.face as usize].as_ref().unwrap().weight, 600);
        }
        // Fonte da web estática 400 pedida em 700: negrito sintético.
        let sfnt = rush_font::decode(GEIST).unwrap();
        let regular = rush_font::instance(&sfnt, &[(*b"wght", 400.0)]).unwrap();
        let mut d = geist_desc();
        d.family = family::id("Geist Static");
        d.weight = (400, 400);
        assert!(fonts.register_web_font(2, &d, regular));
        let mut r = fonts.reg.borrow_mut();
        let c = r.chain(&spec(&["Geist Static"], 700));
        let g = r.resolve(c, 'a', 16.0).unwrap();
        assert_eq!(g.synth & 1, 1);
        drop(r);
        let mut widths = Vec::new();
        for w in [400, 700] {
            let mut ink = 0u32;
            fonts.for_each_glyph("H", &spec(&["Geist Static"], w), &mut |_, b| {
                ink += b.coverage.iter().map(|&c| c as u32).sum::<u32>();
            });
            widths.push(ink);
        }
        assert!(
            widths[1] > widths[0],
            "negrito sintético engorda: {widths:?}"
        );
    }
}
