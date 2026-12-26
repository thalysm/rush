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
//!   Cada uma tem donos (documentos); com [`Fonts::set_scope`] a escolha de
//!   faces só enxerga as fontes do documento em uso.
//! - Fontes variáveis (Inter, Geist...) ganham uma instância estática por
//!   peso, tamanho óptico e `font-variation-settings` usados
//!   (`rush_font::instance`), como o navegador.
//! - Sem a face do peso/estilo pedido, há negrito e itálico sintéticos
//!   (desligáveis por `font-synthesis`).
//! - Moldagem: o texto é dividido em palavras (os espaços ficam à parte,
//!   como no cache de palavras do Blink); cada palavra vira glifos, passa
//!   pelo `GSUB` da face (ligaduras, contextuais, `tnum`...) e recebe avanços
//!   com kerning. Palavras moldadas ficam num cache limitado; medida e
//!   desenho usam o mesmo resultado.
//! - Faces são lidas sob demanda, uma cópia por arquivo/instância; as da web
//!   são descartadas quando nenhuma página dona as usa mais.
//! - Caches de avanço, palavras e glifos são limitados.
//!
//! Uso exclusivo da thread de interface (estado em `RefCell`).

mod cache;
mod outline;
mod synth;
mod system;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use cache::{FxMap, Shaped, ShapedGlyph, WordCache, WordMeta};
use fontdue::{Font, FontSettings};
use rush_font::{face, shape, CharMap, ColorFont, Tag};
use rush_gfx::{
    family, feature, font_settings, FontFeatures, FontSpec, GlyphBitmap, GlyphSource, LineMetrics,
    TextMeasurer,
};

pub use rush_font::FaceDescriptor;

/// Limite de glifos rasterizados em cache (~ alguns MB no pior caso).
const GLYPH_CACHE_MAX: usize = 4096;
const ADVANCE_CACHE_MAX: usize = 16384;
const CHAIN_CACHE_MAX: usize = 512;
/// Instâncias de uma mesma fonte variável (pesos × tamanhos ópticos × variações).
const MAX_INSTANCES: usize = 8;
/// Caracteres moldados de uma vez. Um acento procura para trás a letra que o
/// carrega: cem mil acentos seguidos custariam o quadrado disso.
const SHAPE_RUN_MAX: usize = 1024;
/// Escopo que enxerga as fontes de todos os donos.
const ALL_OWNERS: u64 = u64::MAX;

/// Tamanhos quantizados em 1/4 px para reaproveitar cache.
fn size_key(px: f32) -> u16 {
    (px * 4.0).round().clamp(1.0, 4000.0) as u16
}

/// Uma fonte lida pelo fontdue (um arquivo ou uma instância).
struct Face {
    font: Font,
    /// Kerning legado (`kern`, usado só quando a fonte não tem `GPOS`).
    kern: Option<Rc<rush_font::Kerning>>,
    /// Tabelas de moldagem (`GSUB`/`GPOS`/`GDEF`), compartilhadas entre instâncias.
    layout: Rc<shape::Layout>,
    /// Tabelas de emoji colorido (`COLR`/`CPAL`), se houver.
    colr: Option<Rc<ColorFont>>,
    /// Unidades por em, para converter a moldagem em px.
    upem: f32,
    /// Peso real (do `OS/2` ou da instância), para decidir o negrito sintético.
    weight: u16,
    /// Fonte do sistema aberta só com parte dos contornos.
    lazy: Option<Lazy>,
    /// De onde vieram os bytes (para incorporar a fonte num PDF).
    origin: Origin,
    /// Ver [`read_extent`]; lida no primeiro campo de texto.
    extent: std::cell::OnceCell<Option<f32>>,
    /// Ver [`read_win_lines`].
    win_lines: std::cell::OnceCell<Option<[f32; 3]>>,
}

/// Origem dos bytes de uma face lida.
#[derive(Clone)]
enum Origin {
    File(PathBuf),
    Bytes(Rc<[u8]>),
    /// Instância de uma fonte variável: bytes da fonte e coordenadas.
    Instance(Rc<[u8]>, Vec<(Tag, f32)>),
}

/// Fonte do sistema aberta como subconjunto ([`rush_font::subset`]): o
/// fontdue lê os contornos de milhares de glifos ao abrir uma fonte (35 ms
/// na Segoe UI, 75 ms na Segoe UI Symbol); com só os glifos latinos e os
/// pedidos, 3–7 ms. Ids, avanços, `cmap` e `GSUB` são os da fonte inteira;
/// os glifos que faltam entram (relendo o arquivo) antes de serem desenhados.
struct Lazy {
    path: PathBuf,
    cmap: Rc<CharMap>,
    /// Glifos pedidos (layout, `GSUB`) e glifos com contorno carregado.
    want: Vec<bool>,
    loaded: Vec<bool>,
}

/// Faixas abertas logo de cara numa fonte do sistema: latim, pontuação,
/// moedas e símbolos de letras comuns.
const EAGER_RANGES: [(u32, u32); 4] = [
    (0x20, 0x24F),
    (0x2000, 0x206F),
    (0x20A0, 0x20BF),
    (0x2100, 0x215F),
];

/// Marca os glifos dos caracteres da faixa.
fn want_range(cmap: &CharMap, want: &mut [bool], lo: u32, hi: u32) {
    for c in lo..=hi {
        let g = cmap.glyph(c) as usize;
        if g != 0 && g < want.len() {
            want[g] = true;
        }
    }
}

/// Abre uma fonte do sistema como subconjunto: os glifos de `want` (e
/// componentes). `None` se não der (CFF, coleção): aí ela é lida inteira.
fn open_subset(bytes: &[u8], want: &mut Vec<bool>) -> Option<Font> {
    let small = rush_font::subset(bytes, want)?;
    parse_font(&small)
}

/// Lê só o diretório de tabelas e o `cmap` de um arquivo de fonte, para
/// saber se ele tem um caractere sem abri-lo (fallback de emoji/símbolos).
fn read_cmap(path: &std::path::Path) -> Option<CharMap> {
    let mut f = std::fs::File::open(path).ok()?;
    CharMap::from_table(&read_table(&mut f, b"cmap")?)
}

/// Distância entre o ponto mais à esquerda e o mais à direita dos desenhos
/// da fonte (`head`), em frações do em.
fn read_extent(origin: &Origin) -> Option<f32> {
    let head = match origin {
        Origin::File(p) => read_table(&mut std::fs::File::open(p).ok()?, b"head"),
        Origin::Bytes(b) | Origin::Instance(b, _) => {
            read_table(&mut std::io::Cursor::new(&b[..]), b"head")
        }
    }?;
    let i16_at = |i: usize| Some(i16::from_be_bytes([*head.get(i)?, *head.get(i + 1)?]));
    let upem = i16_at(18)? as u16 as f32;
    let w = f32::from(i16_at(40)?) - f32::from(i16_at(36)?);
    (upem > 0.0 && w > 0.0).then(|| w / upem)
}

/// Subida, descida e espaço extra (em frações do em) de uma fonte do
/// sistema como o Windows os calcula, e com ele os outros navegadores: os da
/// tabela `OS/2`, com o que sobra do `hhea`. A Consolas e a Calibri têm
/// valores bem diferentes nos dois lugares.
fn read_win_lines(origin: &Origin) -> Option<[f32; 3]> {
    let Origin::File(p) = origin else { return None };
    let mut f = std::fs::File::open(p).ok()?;
    let tables = [b"OS/2", b"hhea", b"head"].map(|t| read_table(&mut f, t));
    let [Some(os2), Some(hhea), Some(head)] = tables else {
        return None;
    };
    let at = |t: &[u8], i: usize| {
        let b = [*t.get(i)?, *t.get(i + 1)?];
        Some((
            i32::from(i16::from_be_bytes(b)),
            i32::from(u16::from_be_bytes(b)),
        ))
    };
    let upem = at(&head, 18)?.1 as f32;
    // Bit 7 de `fsSelection`: a fonte pede as medidas tipográficas.
    let [asc, desc, gap] = if at(&os2, 62)?.1 & 0x80 != 0 {
        [at(&os2, 68)?.0, -at(&os2, 70)?.0, at(&os2, 72)?.0]
    } else {
        let (asc, desc) = (at(&os2, 74)?.1, at(&os2, 76)?.1);
        let whole = at(&hhea, 4)?.0 - at(&hhea, 6)?.0 + at(&hhea, 8)?.0;
        [asc, desc, whole - asc - desc]
    };
    let ok = upem > 0.0 && asc > 0 && asc + desc > 0;
    ok.then(|| [asc, desc, gap.max(0)].map(|v| v as f32 / upem))
}

/// Uma tabela de um arquivo de fonte, sem ler o resto dele.
fn read_table(f: &mut (impl std::io::Read + std::io::Seek), tag: &[u8; 4]) -> Option<Vec<u8>> {
    use std::io::SeekFrom;
    f.seek(SeekFrom::Start(0)).ok()?;
    let mut head = [0u8; 12];
    f.read_exact(&mut head).ok()?;
    if &head[..4] == b"ttcf" {
        let mut off_buf = [0u8; 4];
        f.read_exact(&mut off_buf).ok()?;
        let face_off = u32::from_be_bytes(off_buf) as u64;
        f.seek(SeekFrom::Start(face_off)).ok()?;
        f.read_exact(&mut head).ok()?;
    }
    if !matches!(&head[..4], [0, 1, 0, 0] | b"OTTO" | b"true") {
        return None;
    }
    let n = u16::from_be_bytes([head[4], head[5]]) as usize;
    let mut dir = vec![0u8; n * 16];
    f.read_exact(&mut dir).ok()?;
    let rec = dir.chunks_exact(16).find(|r| &r[..4] == tag)?;
    let off = u32::from_be_bytes([rec[8], rec[9], rec[10], rec[11]]) as u64;
    let len = u32::from_be_bytes([rec[12], rec[13], rec[14], rec[15]]) as usize;
    if len > 4 << 20 {
        return None;
    }
    let mut table = vec![0u8; len];
    f.seek(SeekFrom::Start(off)).ok()?;
    f.read_exact(&mut table).ok()?;
    Some(table)
}

/// Marca que se apoia na letra anterior (acentos, vogais árabes e hebraicas).
fn combining(c: char) -> bool {
    c >= '\u{300}'
        && matches!(
            rush_unicode::general_category(c),
            rush_unicode::GeneralCategory::Mn | rush_unicode::GeneralCategory::Mc
        )
}

/// Caracteres que o Chrome desenha com a fonte de emoji (apresentação emoji
/// por padrão), e não com a de símbolos.
fn emoji_presentation(c: u32) -> bool {
    matches!(
        c,
        0x1F1E6..=0x1F1FF
            | 0x1F300..=0x1F64F
            | 0x1F680..=0x1F6FF
            | 0x1F900..=0x1F9FF
            | 0x1FA70..=0x1FAFF
            | 0x231A..=0x231B
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Unloaded,
    Loaded(u32),
    Failed,
}

enum Data {
    /// Bytes sfnt da web. Fontes estáticas os passam para a face depois de
    /// lidas; variáveis os guardam para gerar instâncias.
    Bytes(Rc<[u8]>),
    /// Arquivo do sistema (candidatos, o primeiro que ler vale).
    Files(Vec<PathBuf>),
    Gone,
}

/// Plano de moldagem (`GSUB`/`GPOS`), compartilhado por chave.
type Plan = Rc<shape::Plan>;

/// Chave de instância: (wght, opsz, id de `font-variation-settings`, wdth em
/// décimos).
type InstanceKey = (u16, u16, u16, u16);

/// Eixos de uma fonte variável.
struct VarInfo {
    axes: Vec<rush_font::Axis>,
    instances: Vec<(InstanceKey, u32)>,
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
    /// `cmap` de um arquivo do sistema ainda não aberto (lido só ele, para
    /// pular candidatas de fallback que não têm o caractere). `None` = não
    /// lido; `Some(None)` = ilegível (abre para ver).
    cmap: Option<Option<Rc<CharMap>>>,
}

/// Uma face candidata na cadeia de uma `FontSpec`.
#[derive(Clone, Copy)]
struct Entry {
    /// Pedida pela página (as demais são reservas do navegador).
    asked: bool,
    source: u32,
    /// Peso a usar (instância de fonte variável).
    weight: u16,
    want_weight: u16,
    want_italic: bool,
    /// `font-variation-settings` (id de `font_settings`).
    variations: u16,
    /// Largura a usar (`font-stretch`, em décimos de porcento).
    stretch: u16,
    /// `FontFeatures::NO_*`.
    flags: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ChainKey {
    families: [u32; 4],
    weight: u16,
    italic: bool,
    mono: bool,
    variations: u16,
    stretch: u16,
    flags: u8,
    /// Dono cujas fontes da web valem ([`ALL_OWNERS`] = todos).
    scope: u64,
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
    /// Quantas vezes a escolha das fontes mudou.
    version: u64,
    sources: Vec<Source>,
    faces: Vec<Option<Face>>,
    /// Fontes da web por família.
    web_by_family: FxMap<u32, Vec<u32>>,
    /// Faces que as páginas pediram, por dono: chegaram ou não, concorrem na
    /// escolha ([`Fonts::expect_web_fonts`]).
    expected: Vec<(u64, String, FaceDescriptor)>,
    /// Fontes do sistema por nome de família conhecida (índice em FAMILIES).
    sys_by_known: FxMap<usize, Vec<u32>>,
    chain_ids: FxMap<ChainKey, u32>,
    /// Última cadeia pedida (o layout mede muitas vezes seguidas com a mesma).
    last_chain: Option<(ChainKey, u32)>,
    chains: Vec<Rc<[Entry]>>,
    resolved: FxMap<(u32, char, u16), Resolved>,
    metrics: FxMap<(u32, u16), LineMetrics>,
    glyphs: FxMap<(u32, u16, u16, u8), Rc<GlyphBitmap>>,
    /// Contornos em unidades de em, por (face, glifo).
    outlines: FxMap<(u32, u16), Rc<[rush_gfx::OutlineSeg]>>,
    /// Planos de moldagem por (face, recursos, script, rtl).
    plans: FxMap<(u32, u64, rush_unicode::Script, bool), Plan>,
    words: WordCache,
    dirs: Vec<PathBuf>,
    /// Fonte forçada por `RUSH_FONT` (vira a regular da fonte padrão).
    custom: Option<PathBuf>,
    /// Caractere que fez abrir uma fonte do sistema (entra no subconjunto).
    hint: Option<char>,
    /// Família escolhida pelo usuário para uma genérica (`serif`,
    /// `sans-serif`, `monospace`): índice em `FAMILIES`.
    generic_override: FxMap<u32, usize>,
}

pub struct Fonts {
    reg: RefCell<Registry>,
    misses: Cell<u64>,
    scope: Cell<u64>,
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

fn ot_layout(bytes: &[u8]) -> Rc<shape::Layout> {
    Rc::new(shape::Layout::parse(bytes))
}

fn color_font(bytes: &[u8]) -> Option<Rc<ColorFont>> {
    ColorFont::parse(bytes).map(Rc::new)
}

/// Lê uma fonte com o fontdue. Ele só carrega os glifos alcançáveis pelo
/// `cmap`; com `load_substitutions` carrega também os destinos do `GSUB`
/// (ligaduras, `tnum`...), que a moldagem pode produzir.
fn parse_font(bytes: &[u8]) -> Option<Font> {
    if !rush_font::cmap_is_sane(bytes, 0) {
        return None;
    }
    let settings = FontSettings {
        load_substitutions: true,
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

/// Máscara de recursos efetiva: sem ligaduras opcionais quando há
/// `letter-spacing` (como o Chrome, CSS Text 3 §8.2).
fn effective_mask(font: &FontSpec) -> u32 {
    let mut m = font.features.mask;
    if font.letter_spacing != 0.0 {
        m &= !feature::OPTIONAL_LIGATURES;
    }
    m
}

/// Lista `(tag, valor)` de recursos do `GSUB`: os obrigatórios do Chrome
/// para texto latino (`ccmp`, `locl`, `rlig`, `rclt`), os da máscara e os
/// raros de `font-feature-settings` (a última menção vale).
fn feature_list(mask: u32, extra: u16) -> Vec<(Tag, u32)> {
    let mut v: Vec<(Tag, u32)> = vec![(*b"ccmp", 1), (*b"locl", 1), (*b"rlig", 1), (*b"rclt", 1)];
    for (i, t) in feature::TAGS.iter().enumerate() {
        v.push((*t, u32::from(mask & (1 << i) != 0)));
    }
    if let Some(list) = font_settings::get(extra) {
        v.extend(list.iter().map(|&(t, val)| (t, val.max(0.0) as u32)));
    }
    v
}

/// Pedaços do texto para a moldagem: palavras (sem espaços) e cada
/// caractere de espaço sozinho.
fn segments(text: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let c = rest.chars().next()?;
        let (seg, tail) = if c.is_whitespace() {
            rest.split_at(c.len_utf8())
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            rest.split_at(end)
        };
        rest = tail;
        Some((seg, c.is_whitespace()))
    })
}

impl Registry {
    fn invalidate(&mut self) {
        self.version += 1;
        self.chain_ids.clear();
        self.last_chain = None;
        self.chains.clear();
        self.resolved.clear();
        self.metrics.clear();
        self.glyphs.clear();
        self.plans.clear();
        self.words.clear();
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
                cmap: None,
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
            if let Some(&k) = self.generic_override.get(&id) {
                let v = self.known_sources(k);
                if !v.is_empty() {
                    return v;
                }
            }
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

    /// Escolhe, dentre `cands`, as faces para o peso/estilo pedidos. Se a
    /// certa é uma das `missing`, que ainda não chegaram, o texto fica com a
    /// família seguinte: não com a itálica só porque ela chegou antes.
    fn pick(
        &self,
        cands: &[u32],
        missing: &[&FaceDescriptor],
        key: &ChainKey,
        out: &mut Vec<Entry>,
    ) {
        let here = cands
            .iter()
            .map(|&i| (i as usize, &self.sources[i as usize].desc));
        let away = missing.iter().map(|d| (usize::MAX, *d));
        let sel = face::select(here.chain(away), key.weight, key.stretch, key.italic);
        // As registradas por último ganham nas faixas que se sobrepõem.
        for &i in sel.iter().rev().filter(|i| **i != usize::MAX) {
            let d = &self.sources[i].desc;
            out.push(Entry {
                asked: false,
                source: i as u32,
                weight: face::used_weight(key.weight, d.weight.0, d.weight.1),
                want_weight: key.weight,
                want_italic: key.italic,
                variations: key.variations,
                stretch: face::used_weight(key.stretch, d.stretch.0, d.stretch.1),
                flags: key.flags,
            });
        }
    }

    fn chain(&mut self, spec: &FontSpec, scope: u64) -> u32 {
        let key = ChainKey {
            families: spec.families,
            weight: spec.weight.clamp(1, 1000),
            italic: spec.italic,
            mono: spec.mono,
            variations: spec.features.variations,
            stretch: match spec.features.stretch {
                0 => 1000,
                s => s,
            },
            flags: spec.features.flags,
            scope,
        };
        if let Some((k, c)) = self.last_chain {
            if k == key {
                return c;
            }
        }
        if let Some(&c) = self.chain_ids.get(&key) {
            self.last_chain = Some((key, c));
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
            if let Some(web) = self.web_by_family.get(&fam) {
                let web: Vec<u32> = web
                    .iter()
                    .copied()
                    .filter(|&i| {
                        scope == ALL_OWNERS || self.sources[i as usize].owners.contains(&scope)
                    })
                    .collect();
                if !web.is_empty() {
                    let missing: Vec<&FaceDescriptor> = self
                        .expected
                        .iter()
                        .map(|(o, _, d)| (*o, d))
                        .filter(|(o, d)| d.family == fam && (scope == ALL_OWNERS || *o == scope))
                        .filter(|(_, d)| web.iter().all(|&i| self.sources[i as usize].desc != **d))
                        .map(|(_, d)| d)
                        .collect();
                    self.pick(&web, &missing, &key, &mut entries);
                    continue;
                }
            }
            let sys = self.system_sources(fam);
            self.pick(&sys, &[], &key, &mut entries);
        }
        entries.iter_mut().for_each(|e: &mut Entry| e.asked = true);
        // Fonte padrão e fontes de símbolos.
        let default = self.system_sources(family::SYSTEM_UI);
        self.pick(&default, &[], &key, &mut entries);
        for k in Self::known_index(system::FALLBACKS) {
            let v = self.known_sources(k);
            self.pick(&v, &[], &key, &mut entries);
        }
        let id = self.chains.len() as u32;
        self.chains.push(entries.into());
        self.chain_ids.insert(key, id);
        self.last_chain = Some((key, id));
        id
    }

    /// Lê a face-base de uma origem (sob demanda).
    fn load_base(&mut self, si: usize) -> Option<u32> {
        match self.sources[si].base {
            Slot::Loaded(f) => return Some(f),
            Slot::Failed => return None,
            Slot::Unloaded => {}
        }
        let mut lazy = None;
        let hint = self.hint.take();
        self.sources[si].cmap = None;
        let mut origin = None;
        let (font, weight, axes, kern, layout, colr) = match &self.sources[si].data {
            Data::Bytes(b) => {
                let font = parse_font(b);
                let axes = rush_font::variation_axes(b);
                let w = os2_weight(b).unwrap_or(self.sources[si].desc.weight.0);
                origin = Some(Origin::Bytes(b.clone()));
                (font, w, axes, kerning(b), ot_layout(b), color_font(b))
            }
            Data::Files(paths) => {
                let mut found = None;
                for p in paths {
                    let Ok(bytes) = std::fs::read(p) else {
                        continue;
                    };
                    let cmap = CharMap::parse(&bytes).map(Rc::new);
                    let mut opened = None;
                    if let Some(cmap) = cmap {
                        let mut want = vec![false; rush_font::glyph_count(&bytes) as usize];
                        for (lo, hi) in EAGER_RANGES {
                            want_range(&cmap, &mut want, lo, hi);
                        }
                        if let Some(c) = hint {
                            let c = c as u32;
                            want_range(&cmap, &mut want, c & !0x7F, c | 0x7F);
                        }
                        if let Some(f) = open_subset(&bytes, &mut want) {
                            lazy = Some(Lazy {
                                path: p.clone(),
                                cmap,
                                loaded: want.clone(),
                                want,
                            });
                            opened = Some(f);
                        }
                    }
                    if let Some(f) = opened.or_else(|| parse_font(&bytes)) {
                        origin = Some(Origin::File(p.clone()));
                        let w = os2_weight(&bytes).unwrap_or(400);
                        found =
                            Some((f, w, kerning(&bytes), ot_layout(&bytes), color_font(&bytes)));
                        break;
                    }
                }
                match found {
                    Some((f, w, k, l, c)) => (Some(f), w, Vec::new(), k, l, c),
                    None => (None, 0, Vec::new(), None, Rc::default(), None),
                }
            }
            Data::Gone => (None, 0, Vec::new(), None, Rc::default(), None),
        };
        let (Some(font), Some(origin)) = (font, origin) else {
            self.sources[si].base = Slot::Failed;
            return None;
        };
        let base_weight = axes
            .iter()
            .find(|a| &a.tag == b"wght")
            .map_or(weight, |a| a.default.round() as u16);
        if !axes.is_empty() {
            self.sources[si].var = Some(VarInfo {
                axes,
                instances: Vec::new(),
            });
        } else if self.sources[si].web {
            self.sources[si].data = Data::Gone; // já lida: solta os bytes
        }
        let upem = font.units_per_em();
        let id = self.add_face(Face {
            font,
            weight: base_weight,
            kern,
            layout,
            colr,
            upem,
            lazy,
            origin,
            extent: Default::default(),
            win_lines: Default::default(),
        });
        self.sources[si].base = Slot::Loaded(id);
        Some(id)
    }

    /// A origem pode ter o caractere? Para arquivos do sistema ainda não
    /// abertos, lê só o `cmap` (uma vez); as abertas respondem pela face.
    fn covers(&mut self, si: usize, c: u32) -> bool {
        let src = &mut self.sources[si];
        if src.base != Slot::Unloaded {
            return true;
        }
        let Data::Files(paths) = &src.data else {
            return true;
        };
        let cmap = src
            .cmap
            .get_or_insert_with(|| paths.iter().find_map(|p| read_cmap(p)).map(Rc::new));
        cmap.as_ref().map_or(true, |m| m.glyph(c) != 0)
    }

    /// Face concreta de uma entrada no tamanho `px` (instância, se variável):
    /// `wght` do peso, `wdth` da largura (uma fonte pode nascer larga: a do
    /// YouTube), `opsz` do tamanho (salvo `font-optical-sizing: none`)
    /// e os eixos de `font-variation-settings`, que têm a palavra final.
    fn face_for(&mut self, e: &Entry, px: f32) -> Option<u32> {
        let si = e.source as usize;
        let base = self.load_base(si)?;
        let Some(var) = &self.sources[si].var else {
            return Some(base);
        };
        let explicit = font_settings::get(e.variations);
        let mut coords: Vec<(Tag, f32)> = Vec::with_capacity(var.axes.len());
        let mut is_default = true;
        let (mut kw, mut ko, mut kd) = (0u16, 0u16, 0u16);
        for a in &var.axes {
            let mut v = match &a.tag {
                b"wght" => Some(e.weight as f32),
                b"wdth" => Some(e.stretch as f32 / 10.0),
                b"opsz" if e.flags & FontFeatures::NO_OPTICAL_SIZING == 0 => {
                    Some(opsz_step(px) as f32)
                }
                _ => None,
            };
            if let Some(&(_, x)) = explicit
                .as_ref()
                .and_then(|l| l.iter().rev().find(|t| t.0 == a.tag))
            {
                v = Some(x);
            }
            let Some(v) = v else { continue };
            let v = v.clamp(a.min, a.max);
            let v = if matches!(&a.tag, b"wght" | b"opsz") {
                v.round()
            } else {
                v
            };
            match &a.tag {
                b"wght" => kw = v as u16,
                b"opsz" => ko = v as u16,
                b"wdth" => kd = (v * 10.0).round() as u16,
                _ => {}
            }
            if (v - a.default).abs() > 1e-3 {
                is_default = false;
            }
            coords.push((a.tag, v));
        }
        if is_default {
            return Some(base);
        }
        let key: InstanceKey = (kw, ko, e.variations, kd);
        if let Some(&(_, f)) = var.instances.iter().find(|(k, _)| *k == key) {
            return Some(f);
        }
        if var.instances.len() >= MAX_INSTANCES {
            // Teto de instâncias: usa a mais próxima.
            let near = var.instances.iter().min_by_key(|(k, _)| {
                (k.0 as i32 - key.0 as i32).abs() * 4
                    + (k.1 as i32 - key.1 as i32).abs()
                    + (k.3 as i32 - key.3 as i32).abs()
                    + if k.2 == key.2 { 0 } else { 1000 }
            });
            return near.map(|n| n.1).or(Some(base));
        }
        let Data::Bytes(bytes) = &self.sources[si].data else {
            return Some(base);
        };
        let inst = rush_font::instance(bytes, &coords)
            .ok()
            .and_then(|b| parse_font(&b));
        let origin = Origin::Instance(bytes.clone(), coords.clone());
        let (kern, layout, colr, base_weight) = match self.faces[base as usize].as_ref() {
            Some(f) => (f.kern.clone(), f.layout.clone(), f.colr.clone(), f.weight),
            None => (None, Rc::default(), None, 400),
        };
        let id = match inst {
            Some(font) => {
                let upem = font.units_per_em();
                self.add_face(Face {
                    font,
                    weight: if kw > 0 { kw } else { base_weight },
                    kern,
                    layout,
                    colr,
                    upem,
                    lazy: None,
                    origin,
                    extent: Default::default(),
                    win_lines: Default::default(),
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
        // Emoji: a fonte de emoji antes da de símbolos (como o Chrome), mesmo
        // que a lista de fallbacks traga a de símbolos primeiro.
        let mut order: Vec<Entry> = entries.to_vec();
        if emoji_presentation(c) {
            let symbol = family::id("Segoe UI Symbol");
            let e0 = family::id("Segoe UI Emoji");
            let e1 = family::id("Apple Color Emoji");
            let e2 = family::id("Noto Color Emoji");
            order.sort_by_key(|e| {
                let fam = self.sources[e.source as usize].desc.family;
                if fam == e0 || fam == e1 || fam == e2 {
                    0u8
                } else if fam == symbol {
                    2
                } else {
                    1
                }
            });
        } else {
            let pref = system::script_fallbacks(rush_unicode::script(ch));
            if !pref.is_empty() {
                let pref_ids: Vec<u32> = pref.iter().map(|n| family::id(n)).collect();
                let fb_ids: Vec<u32> = system::FALLBACKS.iter().map(|n| family::id(n)).collect();
                order.sort_by_key(|e| {
                    let fam = self.sources[e.source as usize].desc.family;
                    // A escolha da página vem antes das preferidas da escrita.
                    if e.asked {
                        return (0u8, 0);
                    }
                    if let Some(pos) = pref_ids.iter().position(|&id| id == fam) {
                        (1u8, pos)
                    } else if fb_ids.contains(&fam) {
                        (2u8, 0)
                    } else {
                        (0u8, 0)
                    }
                });
            }
        }
        let mut first: Option<Entry> = None;
        let mut found: Option<(Entry, u32)> = None;
        for e in &order {
            let si = e.source as usize;
            if !self.sources[si].desc.ranges.contains(c) {
                continue;
            }
            first.get_or_insert(*e);
            // Arquivo do sistema ainda fechado: consulta só o `cmap` dele.
            if !blank && !self.covers(si, c) {
                continue;
            }
            let px = size * self.sources[si].desc.size_adjust;
            self.hint = Some(ch);
            let f = self.face_for(e, px);
            self.hint = None;
            let Some(f) = f else {
                continue;
            };
            let has = self.faces[f as usize]
                .as_ref()
                .is_some_and(|fc| fc.font.lookup_glyph_index(ch) != 0);
            if has || blank {
                found = Some((*e, f));
                break;
            }
        }
        // Ninguém tem o caractere: o glifo 0 (.notdef) da primeira.
        let (e, f) = match found {
            Some(x) => x,
            None => {
                let e = first?;
                let px = size * self.sources[e.source as usize].desc.size_adjust;
                (e, self.face_for(&e, px)?)
            }
        };
        let src = &self.sources[e.source as usize];
        let px = size * src.desc.size_adjust;
        let face = self.faces[f as usize].as_mut()?;
        let gid = face.font.lookup_glyph_index(ch);
        // Subconjunto: o glifo (e os do mesmo bloco de caracteres) entram
        // no próximo desenho.
        if let Some(lazy) = face.lazy.as_mut() {
            if lazy.want.get(gid as usize) == Some(&false) {
                let c = ch as u32;
                want_range(&lazy.cmap, &mut lazy.want, c & !0x7F, c | 0x7F);
                lazy.want[gid as usize] = true;
            }
        }
        let face = self.faces[f as usize].as_ref()?;
        let advance = face.font.metrics_indexed(gid, px).advance_width;
        let mut synth = 0u8;
        // Negrito sintético só quando nenhuma face da família cobre o peso
        // (uma variável com faixa até 900 nunca precisa).
        if e.want_weight >= 600
            && face.weight < 600
            && src.desc.weight.1 < 600
            && e.flags & FontFeatures::NO_SYNTH_WEIGHT == 0
        {
            synth |= 1;
        }
        if e.want_italic && !src.desc.italic && e.flags & FontFeatures::NO_SYNTH_STYLE == 0 {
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

    /// Molda uma palavra (sem espaços): caracteres → glifos da cadeia,
    /// `GSUB`/`GPOS` (árabe, índico, hebraico, ligaduras, marcas) por trecho
    /// de mesmo script e mesma face. Cacheada.
    fn word(&mut self, chain: u32, font: &FontSpec, text: &str) -> Rc<Shaped> {
        let feat = effective_mask(font) as u64 | (font.features.extra as u64) << 32;
        let meta = WordMeta {
            chain,
            size: size_key(font.size),
            feat,
        };
        let key = WordCache::key(meta, text);
        if let Some(s) = self.words.get(key, meta, text) {
            return s;
        }
        let shaped = self.shape_word(chain, font, feat, text);
        self.words.put(key, meta, text, shaped)
    }

    fn shape_word(&mut self, chain: u32, font: &FontSpec, feat: u64, text: &str) -> Shaped {
        let chars: Vec<char> = text.chars().collect();
        let mut res: Vec<Option<Resolved>> = Vec::with_capacity(chars.len());
        for &c in &chars {
            let own = self.resolve(chain, c, font.size);
            // Marca de vogal ou acento: a face da letra que a carrega, se ela
            // tiver o glifo. Em outra face a palavra se partiria ali.
            let base = res.last().copied().flatten().filter(|b: &Resolved| {
                combining(c) && own.is_some_and(|o| (o.face, o.px) != (b.face, b.px))
            });
            let joined = base.and_then(|b| {
                let f = self.faces[b.face as usize].as_ref()?;
                let gid = f.font.lookup_glyph_index(c);
                (gid != 0).then(|| Resolved {
                    gid,
                    advance: f.font.metrics_indexed(gid, b.px).advance_width,
                    ..b
                })
            });
            if let (Some(j), Some(b)) = (joined, base) {
                if let Some(l) = self.faces[b.face as usize]
                    .as_mut()
                    .and_then(|f| f.lazy.as_mut())
                {
                    if let Some(w) = l.want.get_mut(j.gid as usize) {
                        *w = true;
                    }
                }
            }
            res.push(joined.or(own));
        }
        let kern_on = feat as u32 & feature::KERN != 0;
        let script_runs = rush_unicode::script::runs(&chars);
        let mut out = Vec::with_capacity(chars.len());
        let mut pen = 0.0f32;
        let mut sbuf: Vec<shape::Shaped> = Vec::new();
        for (rs, re, script) in script_runs {
            let rtl = script.is_rtl()
                || chars[rs..re].iter().any(|&c| {
                    matches!(
                        rush_unicode::bidi_class(c),
                        rush_unicode::BidiClass::R | rush_unicode::BidiClass::AL
                    )
                });
            // Trechos do mesmo script em faces diferentes: (glifos, começo, fim).
            let mut parts: Vec<(std::ops::Range<usize>, f32, f32)> = Vec::new();
            let mut i = rs;
            while i < re {
                let Some(r0) = res[i] else {
                    i += 1;
                    continue;
                };
                let mut j = i + 1;
                while j < re
                    && j - i < SHAPE_RUN_MAX
                    && res[j]
                        .is_some_and(|r| r.face == r0.face && r.px == r0.px && r.synth == r0.synth)
                {
                    j += 1;
                }
                let (layout, upem) = match self.faces[r0.face as usize].as_ref() {
                    Some(f) => (f.layout.clone(), f.upem),
                    None => {
                        i = j;
                        continue;
                    }
                };
                let plan = {
                    let f = self.faces[r0.face as usize].as_ref().unwrap();
                    let glyph = |c: char| f.font.lookup_glyph_index(c);
                    // O plano só depende de face/feat/script/rtl; evita recomputar.
                    let key = (r0.face, feat, script, rtl);
                    if let Some(p) = self.plans.get(&key) {
                        p.clone()
                    } else {
                        let list = feature_list(feat as u32, (feat >> 32) as u16);
                        let p =
                            Rc::new(shape::Plan::new(&layout, script, rtl, None, &list, &glyph));
                        if self.plans.len() >= 256 {
                            self.plans.clear();
                        }
                        self.plans.insert(key, p.clone());
                        p
                    }
                };
                let Some(face) = self.faces[r0.face as usize].as_ref() else {
                    i = j;
                    continue;
                };
                let scale = r0.px / upem;
                let glyph = |c: char| face.font.lookup_glyph_index(c);
                let advance = |gid: u16| -> i32 {
                    face.font.metrics_indexed(gid, upem).advance_width.round() as i32
                };
                let fref = shape::FontRef {
                    layout: &layout,
                    glyph: &glyph,
                    advance: &advance,
                    coords: &[],
                };
                sbuf.clear();
                shape::shape(&fref, &plan, &chars[i..j], i as u32, &mut sbuf);
                let use_legacy_kern = kern_on && !layout.has_gpos() && face.kern.is_some();
                let kern_tbl = face.kern.clone();
                let mut prev: Option<u16> = None;
                let (first, start) = (out.len(), pen);
                for sg in &sbuf {
                    if let (Some(p), true, Some(k)) = (prev, use_legacy_kern, kern_tbl.as_ref()) {
                        pen += k.get(p, sg.glyph) as f32 * scale;
                    }
                    let orig = res.get(sg.cluster as usize).copied().flatten();
                    let adv = if sg.x_offset == 0 && sg.y_offset == 0 {
                        match orig {
                            Some(o)
                                if o.gid == sg.glyph
                                    && (sg.x_advance as f32 * scale - o.advance).abs() < 0.01 =>
                            {
                                o.advance
                            }
                            _ => sg.x_advance as f32 * scale,
                        }
                    } else {
                        sg.x_advance as f32 * scale
                    };
                    out.push(ShapedGlyph {
                        face: r0.face,
                        gid: sg.glyph,
                        synth: r0.synth,
                        px: r0.px,
                        x: pen + sg.x_offset as f32 * scale,
                        y: -sg.y_offset as f32 * scale,
                        chars_before: sg.cluster.min(u16::MAX as u32) as u16,
                    });
                    pen += adv;
                    prev = Some(sg.glyph);
                }
                parts.push((first..out.len(), start, pen));
                if let Some(lazy) = self.faces[r0.face as usize]
                    .as_mut()
                    .and_then(|f| f.lazy.as_mut())
                {
                    for sg in &sbuf {
                        if let Some(w) = lazy.want.get_mut(sg.glyph as usize) {
                            *w = true;
                        }
                    }
                }
                i = j;
            }
            // Da direita para a esquerda, o primeiro trecho fica no fim.
            if rtl && parts.len() > 1 {
                let (from, to) = (parts[0].1, pen);
                for (glyphs, a, b) in parts {
                    let dx = (from + to - b) - a;
                    out[glyphs].iter_mut().for_each(|g| g.x += dx);
                }
            }
        }
        Shaped::new(out, pen, chars.len() as u32)
    }

    /// Garante o contorno de um glifo numa fonte aberta como subconjunto:
    /// se falta, relê o arquivo e reabre com tudo o que já foi pedido (o
    /// layout pede os glifos de cada caractere que resolve, então em geral
    /// isso acontece uma vez por fonte, no primeiro desenho). O id da face
    /// não muda; bitmaps já feitos continuam valendo.
    fn ensure(&mut self, face: u32, gid: u16) {
        let Some(f) = self.faces.get_mut(face as usize).and_then(Option::as_mut) else {
            return;
        };
        let Some(lazy) = f.lazy.as_mut() else {
            return;
        };
        if lazy.loaded.get(gid as usize).copied().unwrap_or(true) {
            return;
        }
        // Vizinhos do glifo também (a ordem dos glifos costuma seguir os
        // blocos), para não reabrir a cada caractere novo.
        let lo = (gid & !0x3F) as usize;
        let hi = ((gid | 0x3F) as usize).min(lazy.want.len() - 1);
        lazy.want[lo..=hi].fill(true);
        let reopened = std::fs::read(&lazy.path).ok().and_then(|b| {
            let mut want = lazy.want.clone();
            open_subset(&b, &mut want)
                .map(|font| (font, want))
                .or_else(|| parse_font(&b).map(|font| (font, Vec::new())))
        });
        match reopened {
            Some((font, want)) if !want.is_empty() => {
                f.font = font;
                lazy.loaded = want.clone();
                lazy.want = want;
            }
            Some((font, _)) => {
                f.font = font;
                f.lazy = None;
            }
            // Arquivo sumiu: fica como está (o glifo sai vazio).
            None => lazy.loaded[gid as usize] = true,
        }
    }

    /// Bitmap (cacheado) de um glifo, com emoji colorido (`COLR`/`CPAL`) e
    /// negrito/itálico sintéticos.
    fn bitmap(&mut self, g: &ShapedGlyph, misses: &Cell<u64>) -> Option<Rc<GlyphBitmap>> {
        let key = (g.face, g.gid, size_key(g.px), g.synth);
        if let Some(b) = self.glyphs.get(&key) {
            return Some(b.clone());
        }
        misses.set(misses.get() + 1);
        if let Some(colr) = self.faces[g.face as usize]
            .as_ref()
            .and_then(|f| f.colr.clone())
        {
            if let Some(layers) = colr.layers(g.gid) {
                let path = self.faces[g.face as usize]
                    .as_ref()
                    .and_then(|f| f.lazy.as_ref().map(|l| l.path.clone()));
                let gids: Vec<u16> = layers.iter().map(|&(lg, _)| lg).collect();
                let layer_font = path
                    .as_deref()
                    .and_then(|p| std::fs::read(p).ok())
                    .and_then(|b| rush_font::color::layer_subset(&b, &gids))
                    .and_then(|sub| parse_font(&sub));
                let face = self.faces[g.face as usize].as_ref()?;
                let rfont = layer_font.as_ref().unwrap_or(&face.font);
                let mut rasters = Vec::with_capacity(layers.len());
                let (mut min_x, mut min_y) = (i32::MAX, i32::MAX);
                let (mut max_x, mut max_y) = (i32::MIN, i32::MIN);
                for &(lg, color) in &layers {
                    let (m, cov) = rfont.rasterize_indexed(lg, g.px);
                    if m.width == 0 || m.height == 0 {
                        continue;
                    }
                    let x0 = m.xmin;
                    let y0 = -(m.height as i32 + m.ymin);
                    min_x = min_x.min(x0);
                    min_y = min_y.min(y0);
                    max_x = max_x.max(x0 + m.width as i32);
                    max_y = max_y.max(y0 + m.height as i32);
                    rasters.push((x0, y0, m.width, m.height, cov, color));
                }
                if !rasters.is_empty() && max_x > min_x && max_y > min_y {
                    let w = (max_x - min_x) as usize;
                    let h = (max_y - min_y) as usize;
                    let mut rgba = vec![0u32; w * h];
                    let mut fg: Vec<u8> = Vec::new();
                    for (lx, ly, lw, lh, cov, color) in rasters {
                        for row in 0..lh {
                            let dy = (ly - min_y) as usize + row;
                            for col in 0..lw {
                                let a = cov[row * lw + col] as u32;
                                if a == 0 {
                                    continue;
                                }
                                let dx = (lx - min_x) as usize + col;
                                let idx = dy * w + dx;
                                match color {
                                    Some([r, gr, bl, ca]) => {
                                        let sa = (a * ca as u32 + 127) / 255;
                                        let sr = (r as u32 * sa + 127) / 255;
                                        let sg = (gr as u32 * sa + 127) / 255;
                                        let sb = (bl as u32 * sa + 127) / 255;
                                        let src = (sa << 24) | (sr << 16) | (sg << 8) | sb;
                                        rgba[idx] = premul_over(rgba[idx], src);
                                    }
                                    None => {
                                        if fg.is_empty() {
                                            fg.resize(w * h, 0);
                                        }
                                        fg[idx] = fg[idx].saturating_add(a as u8);
                                    }
                                }
                            }
                        }
                    }
                    let b = Rc::new(GlyphBitmap {
                        width: w as u32,
                        height: h as u32,
                        left: min_x,
                        top: min_y,
                        coverage: fg,
                        rgba,
                    });
                    if self.glyphs.len() >= GLYPH_CACHE_MAX {
                        self.glyphs.clear();
                    }
                    self.glyphs.insert(key, b.clone());
                    return Some(b);
                }
            }
        }
        self.ensure(g.face, g.gid);
        let face = self.faces[g.face as usize].as_ref()?;
        let (m, coverage) = face.font.rasterize_indexed(g.gid, g.px);
        let mut b = GlyphBitmap {
            width: m.width as u32,
            height: m.height as u32,
            left: m.xmin,
            top: -(m.height as i32 + m.ymin),
            coverage,
            rgba: Vec::new(),
        };
        if g.synth & 1 != 0 {
            b = synth::embolden(&b, synth::bold_extra(g.px));
        }
        if g.synth & 2 != 0 {
            b = synth::oblique(&b);
        }
        let b = Rc::new(b);
        if self.glyphs.len() >= GLYPH_CACHE_MAX {
            self.glyphs.clear();
        }
        self.glyphs.insert(key, b.clone());
        Some(b)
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
            let metrics = self.faces[f as usize].as_ref().and_then(|fc| {
                let win = fc.win_lines.get_or_init(|| read_win_lines(&fc.origin));
                let mut m = fc.font.horizontal_line_metrics(px)?;
                if let Some([asc, desc, gap]) = *win {
                    (m.ascent, m.descent, m.line_gap) = (asc * px, -desc * px, gap * px);
                }
                Some(m)
            });
            if let Some(m) = metrics {
                out = LineMetrics {
                    ascent: d.ascent_override.map_or(m.ascent, |a| a * size),
                    descent: d.descent_override.map_or(-m.descent, |a| a * size),
                    line_gap: d
                        .line_gap_override
                        .map_or(m.line_gap, |a| a * size)
                        .max(0.0),
                };
            }
            break;
        }
        self.metrics.insert(key, out);
        out
    }

    /// Maior largura de um desenho da fonte primária, em px.
    fn extent(&mut self, chain: u32, size: f32) -> Option<f32> {
        let entries = self.chains.get(chain as usize)?.clone();
        for e in entries.iter() {
            let d = self.sources[e.source as usize].desc.clone();
            if !d.ranges.contains(0x20) {
                continue;
            }
            let px = size * d.size_adjust;
            let Some(f) = self.face_for(e, px) else {
                continue;
            };
            let face = self.faces[f as usize].as_ref()?;
            let em = *face.extent.get_or_init(|| read_extent(&face.origin));
            return em.map(|v| v * px);
        }
        None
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

/// Arquivo da face instalada mais próxima de uma família conhecida (e a
/// posição dela, numa coleção). Não depende de um [`Fonts`]: serve a outras
/// threads, como a do leitor de PDF.
pub fn system_face_file(family: &str, bold: bool, italic: bool) -> Option<(Vec<u8>, u32)> {
    let math = family.eq_ignore_ascii_case("Cambria Math");
    let name = if math { "Cambria" } else { family };
    let fam = system::FAMILIES
        .iter()
        .find(|f| f.names.iter().any(|n| n.eq_ignore_ascii_case(name)))?;
    let dirs = system::font_dirs();
    let mut faces: Vec<_> = fam.faces.iter().collect();
    let weight = if bold { 700 } else { 400 };
    faces.sort_by_key(|k| {
        let mut d = FaceDescriptor::new(family::SYSTEM_UI);
        d.weight = (k.weight, k.weight);
        d.italic = k.italic;
        d.rank(weight, 1000, italic && !math)
    });
    faces
        .iter()
        .flat_map(|k| k.files)
        .flat_map(|f| dirs.iter().map(move |d| d.join(f)))
        .find(|p| p.is_file())
        .and_then(|p| std::fs::read(p).ok())
        .map(|d| {
            // A Cambria Math é a 2ª face do arquivo da Cambria regular.
            let math = math && matches!(rush_font::sniff(&d), rush_font::Format::Collection);
            (d, math as u32)
        })
}

impl Fonts {
    /// Troca a família real de uma genérica (`family::SERIF`,
    /// `SANS_SERIF`, `MONOSPACE`), como nas configurações de fontes do
    /// navegador. `None` (ou um nome que não é de uma família conhecida e
    /// instalada) volta ao padrão. Devolve se a troca valeu.
    pub fn set_generic_family(&self, generic: u32, name: Option<&str>) -> bool {
        if generic == 0 || generic >= 16 {
            return false;
        }
        let mut reg = self.reg.borrow_mut();
        let idx = name.and_then(|n| Registry::known_index(&[n]).first().copied());
        let installed = idx.filter(|&k| !reg.known_sources(k).is_empty());
        let changed = match installed {
            Some(k) => reg.generic_override.insert(generic, k) != Some(k),
            None => reg.generic_override.remove(&generic).is_some(),
        };
        if changed {
            reg.invalidate();
        }
        installed.is_some()
    }

    /// Nomes das famílias conhecidas que estão instaladas (para a escolha
    /// de fontes nas configurações), em ordem alfabética.
    pub fn installed_families(&self) -> Vec<String> {
        let mut reg = self.reg.borrow_mut();
        let mut out: Vec<String> = (0..system::FAMILIES.len())
            .filter(|&k| !reg.known_sources(k).is_empty())
            .map(|k| system::FAMILIES[k].names[0].to_string())
            .collect();
        out.sort();
        out.dedup();
        out
    }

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
            scope: Cell::new(ALL_OWNERS),
        };
        {
            let mut r = fonts.reg.borrow_mut();
            // `RUSH_FONT`, se definida, entra como a regular da Segoe UI.
            let sources = r.system_sources(family::SYSTEM_UI);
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

    /// Documento cujas fontes da web a escolha de faces enxerga (o `owner`
    /// do registro). `None` enxerga as de todos (modo de uma página só).
    /// Chamar antes de medir ou desenhar o conteúdo de uma aba: assim duas
    /// páginas com famílias de mesmo nome não misturam faces.
    pub fn set_scope(&self, owner: Option<u64>) {
        self.scope.set(owner.unwrap_or(ALL_OWNERS));
    }

    /// `owner` pediu estas faces (chave do pedido e descritores). A escolha
    /// pelo peso e pelo estilo conta com elas: enquanto a certa não chega, o
    /// texto usa a família seguinte da lista.
    pub fn expect_web_fonts(
        &self,
        owner: u64,
        faces: impl IntoIterator<Item = (String, FaceDescriptor)>,
    ) {
        let mut r = self.reg.borrow_mut();
        let before = r.expected.len();
        for (k, d) in faces {
            if !r.expected.iter().any(|e| e.0 == owner && e.1 == k) {
                r.expected.push((owner, k, d));
            }
        }
        if r.expected.len() != before {
            r.invalidate();
        }
    }

    /// Estas não vêm mais: a escolha segue como se a regra não existisse
    /// (css-fonts-4, 5.2). Devolve se isso pode mudar a fonte de algum texto.
    pub fn web_fonts_failed<'a>(
        &self,
        owner: u64,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        let mut r = self.reg.borrow_mut();
        let before = r.expected.len();
        for k in keys {
            r.expected.retain(|e| e.0 != owner || e.1 != k);
        }
        let changed = r.expected.len() != before;
        if changed {
            r.invalidate();
        }
        changed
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
                r.invalidate();
            }
            return true;
        }
        let si = r.push_source(Source {
            desc: desc.clone(),
            data: Data::Bytes(sfnt.into()),
            base: Slot::Unloaded,
            var: None,
            owners: vec![owner],
            web: true,
            hash,
            cmap: None,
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
            d.rank(weight, 1000, italic)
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
                r.invalidate();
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
            cmap: None,
        });
        r.rebuild_web_index();
        r.invalidate();
        true
    }

    /// Mantém só as fontes da web cujos donos passam em `keep`; as faces
    /// sem nenhum dono são descartadas (memória).
    pub fn retain_owners(&self, keep: impl Fn(u64) -> bool) {
        self.retain(|_, o| keep(o));
    }

    /// `owner` não usa mais a face `desc`.
    pub fn unregister_web_font(&self, owner: u64, desc: &FaceDescriptor) {
        self.retain(|d, o| o != owner || d != desc);
    }

    fn retain(&self, keep: impl Fn(&FaceDescriptor, u64) -> bool) {
        let mut r = self.reg.borrow_mut();
        let before = r.expected.len();
        r.expected.retain(|(o, _, d)| keep(d, *o));
        let mut changed = r.expected.len() != before;
        for si in 0..r.sources.len() {
            let s = &mut r.sources[si];
            if !s.web || s.owners.is_empty() {
                continue;
            }
            let before = s.owners.len();
            let desc = &s.desc;
            s.owners.retain(|&o| keep(desc, o));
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

    /// Palavras moldadas em cache e a memória aproximada delas (bytes).
    pub fn cached_words(&self) -> (usize, usize) {
        let r = self.reg.borrow();
        (r.words.len(), r.words.heap_bytes())
    }

    pub fn cache_misses(&self) -> u64 {
        self.misses.get()
    }
}

impl TextMeasurer for Fonts {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        let mut r = self.reg.borrow_mut();
        let chain = r.chain(font, self.scope.get());
        let ls = font.letter_spacing;
        let mut w = 0.0;
        for (seg, space) in segments(text) {
            if space {
                let c = seg.chars().next().unwrap_or(' ');
                if let Some(g) = r.resolve(chain, c, font.size) {
                    w += g.advance + ls + font.word_spacing;
                }
            } else {
                let s = r.word(chain, font, seg);
                w += s.width + ls * s.chars as f32;
            }
        }
        w
    }

    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        let mut r = self.reg.borrow_mut();
        let chain = r.chain(font, self.scope.get());
        r.line_metrics(chain, font.size)
    }

    fn char_widths(&self, font: &FontSpec) -> (f32, f32) {
        let plain = FontSpec {
            letter_spacing: 0.0,
            ..*font
        };
        let x = self.advance("x", &plain);
        let mut r = self.reg.borrow_mut();
        let chain = r.chain(font, self.scope.get());
        (x, r.extent(chain, font.size).unwrap_or(x))
    }

    fn outlines(&self, text: &str, font: &FontSpec) -> Vec<rush_gfx::GlyphOutline> {
        self.glyph_outlines(text, font)
    }
}

/// As fontes vistas por um documento: as dele e as do sistema, qualquer que
/// seja o escopo que quem desenha deixou em [`Fonts::set_scope`].
pub struct DocFonts {
    fonts: Rc<Fonts>,
    owner: u64,
}

impl DocFonts {
    pub fn new(fonts: Rc<Fonts>, owner: u64) -> DocFonts {
        DocFonts { fonts, owner }
    }

    fn within<R>(&self, f: impl FnOnce(&Fonts) -> R) -> R {
        let old = self.fonts.scope.replace(self.owner);
        let r = f(&self.fonts);
        self.fonts.scope.set(old);
        r
    }
}

impl TextMeasurer for DocFonts {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        self.within(|f| f.advance(text, font))
    }

    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        self.within(|f| f.line_metrics(font))
    }

    fn x_height(&self, font: &FontSpec) -> f32 {
        self.within(|f| f.x_height(font))
    }

    fn cap_height(&self, font: &FontSpec) -> f32 {
        self.within(|f| f.cap_height(font))
    }

    fn char_widths(&self, font: &FontSpec) -> (f32, f32) {
        self.within(|f| f.char_widths(font))
    }

    fn outlines(&self, text: &str, font: &FontSpec) -> Vec<rush_gfx::GlyphOutline> {
        self.within(|f| f.outlines(text, font))
    }
}

fn premul_over(dst: u32, src: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 || dst == 0 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let inv = 255 - sa;
    let da = (((dst >> 24) * inv + 127) / 255) + sa;
    let ch = |sh: u32| ((((dst >> sh) & 0xff) * inv + 127) / 255 + ((src >> sh) & 0xff)).min(255);
    (da.min(255) << 24) | (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

impl GlyphSource for Fonts {
    fn version(&self) -> u64 {
        let owner = self.scope.get().wrapping_mul(0x9e37_79b9_7f4a_7c15);
        owner.wrapping_add(self.reg.borrow().version)
    }

    fn for_each_glyph(&self, text: &str, font: &FontSpec, f: &mut dyn FnMut(f32, &GlyphBitmap)) {
        self.for_each_glyph_xy(text, font, &mut |x, _, g| f(x, g));
    }

    fn for_each_glyph_xy(
        &self,
        text: &str,
        font: &FontSpec,
        f: &mut dyn FnMut(f32, f32, &GlyphBitmap),
    ) {
        // Junta os glifos primeiro e só depois chama `f`, sem o registro
        // emprestado.
        let mut out: Vec<(f32, f32, Rc<GlyphBitmap>)> = Vec::with_capacity(text.len());
        {
            let mut r = self.reg.borrow_mut();
            let chain = r.chain(font, self.scope.get());
            let ls = font.letter_spacing;
            let mut pen = 0.0;
            for (seg, space) in segments(text) {
                if space {
                    let c = seg.chars().next().unwrap_or(' ');
                    if let Some(g) = r.resolve(chain, c, font.size) {
                        pen += g.advance + ls + font.word_spacing;
                    }
                    continue;
                }
                let s = r.word(chain, font, seg);
                for g in s.glyphs.iter() {
                    if let Some(b) = r.bitmap(g, &self.misses) {
                        out.push((pen + g.x + ls * g.chars_before as f32, g.y, b));
                    }
                }
                pen += s.width + ls * s.chars as f32;
            }
        }
        for (pen, dy, b) in &out {
            f(*pen, *dy, b);
        }
    }
}

impl rush_gfx::GlyphRuns for Fonts {
    fn glyph_run(&self, text: &str, font: &FontSpec) -> Vec<rush_gfx::RunGlyph> {
        let mut out = Vec::with_capacity(text.len());
        let mut r = self.reg.borrow_mut();
        let chain = r.chain(font, self.scope.get());
        let ls = font.letter_spacing;
        let mut pen = 0.0;
        let mut ci = 0u32;
        let is_color = |r: &Registry, face: u32, gid: u16| {
            r.faces
                .get(face as usize)
                .and_then(Option::as_ref)
                .and_then(|f| f.colr.as_ref())
                .is_some_and(|c| c.layers(gid).is_some())
        };
        for (seg, space) in segments(text) {
            let n = seg.chars().count() as u32;
            if space {
                let c = seg.chars().next().unwrap_or(' ');
                if let Some(g) = r.resolve(chain, c, font.size) {
                    out.push(rush_gfx::RunGlyph {
                        face: g.face,
                        gid: g.gid,
                        x: pen,
                        y: 0.0,
                        size: g.px,
                        synth: g.synth,
                        color: false,
                        chars: (ci, ci + 1),
                    });
                    pen += g.advance + ls + font.word_spacing;
                }
                ci += n;
                continue;
            }
            let s = r.word(chain, font, seg);
            // Fim de cada cluster: o próximo cluster maior da palavra.
            let mut starts: Vec<u32> = s.glyphs.iter().map(|g| g.chars_before as u32).collect();
            starts.sort_unstable();
            starts.dedup();
            for g in s.glyphs.iter() {
                let a = g.chars_before as u32;
                let b = starts.iter().copied().find(|&c| c > a).unwrap_or(n);
                out.push(rush_gfx::RunGlyph {
                    face: g.face,
                    gid: g.gid,
                    x: pen + g.x + ls * g.chars_before as f32,
                    y: g.y,
                    size: g.px,
                    synth: g.synth,
                    color: is_color(&r, g.face, g.gid),
                    chars: (ci + a, ci + b.min(n)),
                });
            }
            pen += s.width + ls * s.chars as f32;
            ci += n;
        }
        out
    }

    fn face_program(&self, face: u32) -> Option<rush_gfx::FaceProgram> {
        let origin = {
            let r = self.reg.borrow();
            r.faces.get(face as usize)?.as_ref()?.origin.clone()
        };
        let sfnt = match origin {
            Origin::File(p) => {
                let bytes = std::fs::read(&p).ok()?;
                match rush_font::sniff(&bytes) {
                    rush_font::Format::Collection => rush_font::decode(&bytes).ok()?,
                    _ => bytes,
                }
            }
            Origin::Bytes(b) => b.to_vec(),
            Origin::Instance(b, coords) => rush_font::instance(&b, &coords).ok()?,
        };
        Some(rush_gfx::FaceProgram { sfnt })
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

    fn with_geist() -> Fonts {
        let fonts = Fonts::system().expect("fonte do sistema");
        let sfnt = rush_font::decode(GEIST).unwrap();
        assert!(fonts.register_web_font(1, &geist_desc(), sfnt));
        fonts
    }

    /// Glifos (face, gid) e posições do desenho.
    fn glyphs(fonts: &Fonts, text: &str, s: &FontSpec) -> Vec<(u16, f32)> {
        let mut r = fonts.reg.borrow_mut();
        let chain = r.chain(s, ALL_OWNERS);
        let w = r.word(chain, s, text);
        w.glyphs.iter().map(|g| (g.gid, g.x)).collect()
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

    /// Uma palavra só de acentos (ou de juntadores) não trava a página.
    #[test]
    fn a_word_of_marks_is_shaped_in_time() {
        let fonts = with_geist();
        let s = spec(&["Geist"], 400);
        let t0 = std::time::Instant::now();
        for c in ["\u{301}", "\u{200D}", "a\u{301}\u{323}"] {
            glyphs(&fonts, &c.repeat(100_000), &s);
        }
        let t = t0.elapsed();
        assert!(t.as_secs() < 20, "{t:?}");
        assert_eq!(glyphs(&fonts, &"a".repeat(5000), &s).len(), 5000);
    }

    #[test]
    fn segments_split_words_and_spaces() {
        let v: Vec<_> = segments("ab  c\u{a0}d").collect();
        assert_eq!(
            v,
            [
                ("ab", false),
                (" ", true),
                (" ", true),
                ("c", false),
                ("\u{a0}", true),
                ("d", false)
            ]
        );
        assert_eq!(segments("").count(), 0);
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
        // Família desconhecida vai para a padrão (a fonte da interface).
        let unknown = fonts.advance("Hello", &spec(&["Nada Disso"], 400));
        assert_eq!(unknown, fonts.advance("Hello", &spec(&["system-ui"], 400)));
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
        // `font-kerning: none` desliga.
        let mut nk = s;
        nk.features.mask &= !feature::KERN;
        assert!((fonts.advance("AV", &nk) - (a + v)).abs() < 0.01);
        // Sem donos, a fonte sai.
        fonts.retain_owners(|o| o != 1);
        assert_eq!(fonts.web_font_count(), 0);
        assert_eq!(fonts.advance("Hello", &spec(&["Geist"], 400)), unknown);
    }

    /// tailwindcss.com: a itálica chegou antes da normal e a página inteira
    /// ficou inclinada até a outra chegar.
    #[test]
    fn a_face_on_its_way_is_not_replaced_by_another() {
        let fonts = Fonts::system().unwrap();
        let sfnt = rush_font::decode(GEIST).unwrap();
        let slanted = FaceDescriptor {
            italic: true,
            ..geist_desc()
        };
        let s = spec(&["Geist", "monospace"], 400);
        let mono = fonts.advance("Hello", &spec(&["monospace"], 400));
        fonts.expect_web_fonts(
            1,
            [
                ("normal".to_string(), geist_desc()),
                ("italica".to_string(), slanted.clone()),
            ],
        );
        assert!(fonts.register_web_font(1, &slanted, sfnt.clone()));
        assert_eq!(fonts.advance("Hello", &s), mono);
        let italic = FontSpec { italic: true, ..s };
        let geist = fonts.advance("Hello", &italic);
        assert_ne!(geist, mono);
        assert!(fonts.register_web_font(1, &geist_desc(), sfnt));
        assert_eq!(fonts.advance("Hello", &s), geist);
        // A certa falhou: a que há serve.
        fonts.unregister_web_font(1, &geist_desc());
        fonts.expect_web_fonts(1, [("normal".to_string(), geist_desc())]);
        assert_eq!(fonts.advance("Hello", &s), mono);
        assert!(fonts.web_fonts_failed(1, ["normal"]));
        assert_eq!(fonts.advance("Hello", &s), geist);
    }

    #[test]
    fn ligatures_and_feature_toggles() {
        let fonts = with_geist();
        // Sem kerning, para conferir os avanços exatos da fonte.
        let mut s = spec(&["Geist"], 400);
        s.features.mask &= !feature::KERN;
        // Geist: fi = 599, f_f = 683, f = 395, i = 244 (milésimos do em).
        let fi = fonts.advance("fi", &s);
        assert!((fi - 16.0 * 0.599).abs() < 0.01, "{fi}");
        assert_eq!(glyphs(&fonts, "fi", &s).len(), 1);
        let ffi = fonts.advance("ffi", &s);
        assert!((ffi - 16.0 * (0.683 + 0.244)).abs() < 0.01, "{ffi}");
        assert_eq!(glyphs(&fonts, "ffi", &s).len(), 2);
        assert_eq!(glyphs(&fonts, "office", &s).len(), 5);
        // `font-variant-ligatures: none` / `"liga" 0`.
        let mut off = s;
        off.features.mask &= !(feature::LIGA | feature::CLIG);
        let plain = fonts.advance("ffi", &off);
        assert!(
            (plain - 16.0 * (0.395 * 2.0 + 0.244)).abs() < 0.01,
            "{plain}"
        );
        // letter-spacing ≠ 0 desliga as ligaduras opcionais, e cada caractere
        // ganha o espaçamento.
        let mut ls = s;
        ls.letter_spacing = 1.0;
        let spaced = fonts.advance("ffi", &ls);
        assert!((spaced - plain - 3.0).abs() < 0.01, "{spaced} vs {plain}");
        let mut pens = Vec::new();
        fonts.for_each_glyph("ffi", &ls, &mut |x, _| pens.push(x));
        assert_eq!(pens.len(), 3);
        assert!(
            (pens[2] - (16.0 * 0.395 * 2.0 + 2.0)).abs() < 0.01,
            "{pens:?}"
        );
        // Com kerning: medida e desenho concordam com ligadura e palavras.
        let k = spec(&["Geist"], 400);
        assert_eq!(glyphs(&fonts, "ffi", &k).len(), 2);
        let mut last = 0.0;
        fonts.for_each_glyph("fluffy office", &k, &mut |x, _| last = x);
        let w = fonts.advance("fluffy office", &k);
        let e = fonts.advance("e", &k);
        assert!((w - e - last).abs() < 0.01, "{w} {e} {last}");
    }

    #[test]
    fn tabular_numbers_have_equal_widths() {
        let fonts = with_geist();
        let mut s = spec(&["Geist"], 400);
        let prop: Vec<f32> = ["0", "1", "7"]
            .iter()
            .map(|d| fonts.advance(d, &s))
            .collect();
        assert!((prop[0] - prop[1]).abs() > 1.0, "proporcionais: {prop:?}");
        s.features.mask |= feature::TNUM;
        let tab: Vec<f32> = ["0", "1", "7"]
            .iter()
            .map(|d| fonts.advance(d, &s))
            .collect();
        assert!(tab.iter().all(|w| (w - tab[0]).abs() < 0.01), "{tab:?}");
        assert!((tab[0] - 16.0 * 0.6).abs() < 0.01);
        // Valor raro pela tabela de `font_settings` (`"tnum" 1` como extra).
        let mut x = spec(&["Geist"], 400);
        x.features.extra = font_settings::intern(&[(*b"tnum", 1.0)]);
        assert!((fonts.advance("1", &x) - tab[1]).abs() < 0.01);
    }

    #[test]
    fn variation_settings_and_optical_sizing() {
        let fonts = with_geist();
        let s = spec(&["Geist"], 400);
        let regular = fonts.advance("Hello", &s);
        // `font-variation-settings: "wght" 700` ganha do font-weight 400.
        let mut v = s;
        v.features.variations = font_settings::intern(&[(*b"wght", 700.0)]);
        let heavy = fonts.advance("Hello", &v);
        let bold = fonts.advance("Hello", &spec(&["Geist"], 700));
        assert!((heavy - bold).abs() < 0.01, "{heavy} vs {bold}");
        assert!(heavy > regular + 0.5);
        // Eixo inexistente é ignorado.
        let mut n = s;
        n.features.variations = font_settings::intern(&[(*b"wdth", 50.0)]);
        assert!((fonts.advance("Hello", &n) - regular).abs() < 0.01);
    }

    #[test]
    fn scoped_registries_do_not_mix() {
        let fonts = Fonts::system().unwrap();
        let sfnt = rush_font::decode(GEIST).unwrap();
        // Dono 1: Geist variável. Dono 2: outra "Geist", estática e só 400.
        assert!(fonts.register_web_font(1, &geist_desc(), sfnt.clone()));
        let regular = rush_font::instance(&sfnt, &[(*b"wght", 300.0)]).unwrap();
        let mut d = geist_desc();
        d.weight = (300, 300);
        assert!(fonts.register_web_font(2, &d, regular));
        let s = spec(&["Geist"], 700);
        fonts.set_scope(Some(1));
        let one = fonts.advance("Hello", &s);
        fonts.set_scope(Some(2));
        let two = fonts.advance("Hello", &s);
        fonts.set_scope(Some(3));
        let none = fonts.advance("Hello", &s);
        fonts.set_scope(None);
        assert!(
            one > two + 1.0,
            "variável 700 ({one}) × estática 300 ({two})"
        );
        assert_eq!(none, fonts.advance("Hello", &spec(&["system-ui"], 700)));
    }

    #[test]
    fn generic_families() {
        let fonts = Fonts::system().unwrap();
        let mut r = fonts.reg.borrow_mut();
        let name = |r: &mut Registry, id| {
            let v = r.system_sources(id);
            v.first().map(|&i| r.sources[i as usize].desc.family)
        };
        if let Some(arial) = name(&mut r, family::id("Arial")) {
            assert_eq!(name(&mut r, family::SANS_SERIF), Some(arial));
        }
        let ui = name(&mut r, family::UI_SANS_SERIF);
        assert_eq!(ui, name(&mut r, family::SYSTEM_UI));
        if cfg!(windows) {
            assert_eq!(ui, Some(family::id("Segoe UI")));
        }
    }

    #[test]
    fn generic_family_override_from_settings() {
        let fonts = Fonts::system().unwrap();
        let families = fonts.installed_families();
        if !families.iter().any(|f| f == "Arial") {
            return;
        }
        let first = |fonts: &Fonts, id| {
            let mut r = fonts.reg.borrow_mut();
            let v = r.system_sources(id);
            v.first().map(|&i| r.sources[i as usize].desc.family)
        };
        assert!(fonts.set_generic_family(family::SERIF, Some("arial")));
        assert_eq!(first(&fonts, family::SERIF), Some(family::id("Arial")));
        // Família desconhecida: volta ao padrão.
        assert!(!fonts.set_generic_family(family::SERIF, Some("Fonte Que Não Existe")));
        assert_ne!(first(&fonts, family::SERIF), Some(family::id("Arial")));
        assert!(!fonts.set_generic_family(family::id("Arial"), Some("Arial")));
    }

    #[test]
    fn system_fonts_open_as_subsets() {
        let Ok(fonts) = Fonts::system() else {
            return;
        };
        let s = spec(&["system-ui"], 400);
        let face = {
            let mut r = fonts.reg.borrow_mut();
            let c = r.chain(&s, ALL_OWNERS);
            let Some(g) = r.resolve(c, '1', 16.0) else {
                return;
            };
            g.face
        };
        let lazy = |fonts: &Fonts| {
            let r = fonts.reg.borrow();
            r.faces[face as usize].as_ref().unwrap().lazy.is_some()
        };
        if !lazy(&fonts) {
            return; // fonte sem `glyf` (CFF): lida inteira
        }
        // Latim já vem com contorno; o resto entra no primeiro desenho.
        let ink = |text: &str, f: &FontSpec| {
            let mut ink = Vec::new();
            fonts.for_each_glyph(text, f, &mut |_, b| {
                ink.push(b.coverage.iter().map(|&c| c as u32).sum::<u32>());
            });
            ink
        };
        assert!(ink("Hé", &s).iter().all(|&i| i > 0));
        // Frações (Segoe UI tem `frac`): glifos só do `GSUB`, com avanço e
        // tinta depois de reabrir o subconjunto.
        let mut f = s;
        f.features.mask |= feature::FRAC;
        assert!(fonts.advance("1/2", &f) > 10.0);
        let i = ink("1/2", &f);
        assert!(i.iter().all(|&i| i > 0), "{i:?}");
        // Caractere fora das faixas iniciais (grego): avanço certo antes do
        // desenho e contorno depois.
        assert!(fonts.advance("Ω", &s) > 5.0);
        assert!(ink("Ω", &s).iter().all(|&i| i > 0));
    }

    #[test]
    fn fallback_reads_only_cmaps() {
        let Ok(fonts) = Fonts::system() else {
            return;
        };
        let opened = |fonts: &Fonts| fonts.reg.borrow().faces.iter().flatten().count();
        let s = spec(&["serif"], 400);
        assert!(fonts.advance("a", &s) > 1.0);
        let before = opened(&fonts);
        // Emoji numa cadeia sem fonte de emoji: as fontes que não o têm não
        // são abertas (só o `cmap` delas é lido), e a de emoji vem antes da
        // de símbolos.
        assert!(fonts.advance("🌲", &s) > 5.0);
        let mut r = fonts.reg.borrow_mut();
        let c = r.chain(&s, ALL_OWNERS);
        let g = r.resolve(c, '🌲', 16.0).unwrap();
        let src = r
            .sources
            .iter()
            .find(|s| s.base == Slot::Loaded(g.face))
            .unwrap();
        if cfg!(windows) {
            assert_eq!(src.desc.family, family::id("Segoe UI Emoji"));
        }
        drop(r);
        assert_eq!(opened(&fonts) - before, 1);
    }

    #[test]
    fn system_weights_and_synthetic_bold() {
        let fonts = Fonts::system().unwrap();
        let mut r = fonts.reg.borrow_mut();
        let sys = r.system_sources(family::SYSTEM_UI);
        let weights: Vec<u16> = sys
            .iter()
            .map(|&i| r.sources[i as usize].desc.weight.0)
            .collect();
        drop(r);
        if weights.contains(&600) {
            // Segoe UI: 600 usa o Semibold de verdade, sem sintético.
            let s = spec(&["system-ui"], 600);
            let mut r = fonts.reg.borrow_mut();
            let c = r.chain(&s, ALL_OWNERS);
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
        let c = r.chain(&spec(&["Geist Static"], 700), ALL_OWNERS);
        let g = r.resolve(c, 'a', 16.0).unwrap();
        assert_eq!(g.synth & 1, 1);
        // `font-synthesis: none` desliga.
        let mut ns = spec(&["Geist Static"], 700);
        ns.features.flags |= FontFeatures::NO_SYNTH_WEIGHT;
        let c = r.chain(&ns, ALL_OWNERS);
        assert_eq!(r.resolve(c, 'a', 16.0).unwrap().synth & 1, 0);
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

    #[test]
    fn arabic_marks_keep_the_word_together() {
        let Ok(fonts) = Fonts::system() else {
            return;
        };
        let mut r = fonts.reg.borrow_mut();
        for name in ["Arial", "Times New Roman", "Segoe UI", "Consolas"] {
            let font = spec(&[name], 400);
            let chain = r.chain(&font, ALL_OWNERS);
            // Tanwin entre duas letras: o alef final fica à esquerda.
            let word = r.word(chain, &font, "تاريخي\u{64B}ا");
            let x = |c: u16| {
                let g = word.glyphs.iter().find(|g| g.chars_before == c);
                g.map(|g| g.x)
            };
            if let (Some(first), Some(last)) = (x(0), x(7)) {
                assert!(last < first, "{name}: {last} {first}");
            }
        }
    }

    #[test]
    fn line_height_of_system_fonts_is_the_one_of_windows() {
        let Ok(fonts) = Fonts::system() else {
            return;
        };
        // A altura de uma linha no Edge, em px.
        for (name, size, want) in [("Arial", 13.3333, 15.0), ("Consolas", 14.0, 17.0)] {
            let mut font = spec(&[name], 400);
            font.size = size;
            let known = fonts.installed_families().iter().any(|f| f == name);
            let m = fonts.line_metrics(&font);
            let h = m.ascent.round() + m.descent.round() + m.line_gap.round();
            assert!(!known || h == want, "{name}: {h}");
        }
    }

    #[test]
    fn international_shaping_cjk_and_color_emoji() {
        let Ok(fonts) = Fonts::system() else {
            return;
        };
        let s = spec(&["sans-serif"], 400);
        // Árabe: moldagem RTL com formas contextuais (os dois glifos diferem
        // da forma isolada ou têm ordenação visual invertida).
        let ar = glyphs(&fonts, "مرحبا", &s);
        assert!(!ar.is_empty());
        assert!(fonts.advance("مرحبا", &s) > 1.0);
        // Devanágari: sílabas e reordenação de matras.
        let hi = glyphs(&fonts, "हिन्दी", &s);
        assert!(!hi.is_empty());
        assert!(fonts.advance("हिन्दी", &s) > 1.0);
        // Japonês, chinês e coreano: fontes por escrita.
        assert!(fonts.advance("こんにちは", &s) > 10.0);
        assert!(fonts.advance("你好世界", &s) > 10.0);
        assert!(fonts.advance("안녕하세요", &s) > 10.0);
        // Emoji colorido (COLR/CPAL no Windows).
        if cfg!(windows) {
            let mut got_color = false;
            fonts.for_each_glyph("🌲", &s, &mut |_, b| {
                if !b.rgba.is_empty() && b.rgba.iter().any(|&p| p >> 24 > 0) {
                    got_color = true;
                }
            });
            assert!(
                got_color,
                "emoji colorido deve preencher rgba via COLR/CPAL"
            );
        }
    }
}
