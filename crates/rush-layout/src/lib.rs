//! Layout do Rush.
//!
//! Recebe DOM + estilos computados e produz diretamente uma display list
//! (coordenadas em px CSS) e as áreas clicáveis dos links.
//!
//! Implementado: fluxo em bloco com colapso de margens entre irmãos, contexto
//! inline com quebra de linha, `white-space`, alinhamento, decorações,
//! marcadores de lista, inline-block, controles de formulário estáticos,
//! tabelas com colunas compartilhadas, flexbox (base, crescer, encolher,
//! quebra, gaps, `order`, alinhamentos e margens automáticas), grid (trilhas
//! px/%/fr/auto/minmax, `repeat`, auto-fill, spans), posicionamento
//! relativo/absoluto/fixo com bloco contêiner, `z-index` e contextos de
//! empilhamento, `opacity`, `overflow` (recorte), `translate`,
//! `display: contents`, imagens (com `object-fit`), SVG inline, degradês e
//! imagens de fundo.
//!
//! Cada item da lista leva uma chave de pintura (camada de empilhamento) e um
//! recorte; a lista final é ordenada de forma estável pela chave.
//!
//! Ainda não: floats, `position: sticky` com rolagem, transformações além de
//! translação e linhas de grid explícitas.

mod lines;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use lines::{Atomic, Frag, FragKind, Lines};
use rush_dom::{Document, ElementData, NodeData, NodeId};
use rush_gfx::{
    Affine, Color, DisplayItem, Filter, FontSpec, Gradient, GradientKind, Image, Layer, Rect,
    Shadow, TextMeasurer,
};
use rush_style::{
    Align, BgImage, BgSize, ComputedStyle, Display, GradSpec, Justify, Len, ListStyle, ObjectFit,
    Position, RadialExtent, Styles, TextAlign, TextTransform, Track, TrackMax, WhiteSpace, BOTTOM,
    LEFT, LINE_THROUGH, RIGHT, TOP, UNDERLINE,
};

/// Imagem decodificada e seu tamanho intrínseco em px CSS.
#[derive(Clone, Debug)]
pub struct Picture {
    pub image: Arc<Image>,
    pub width: f32,
    pub height: f32,
}

/// Imagens já baixadas, pela URL como aparece no `src` do documento ou, para
/// `url()` do CSS, já absoluta.
pub type Images = HashMap<Box<str>, Picture>;

/// Chave da imagem de um `<img>`: `src`, ou a primeira opção do `srcset`.
pub fn img_key(e: &ElementData) -> Option<&str> {
    e.attr("src")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            e.attr("srcset")?
                .split(',')
                .next()?
                .split_ascii_whitespace()
                .next()
        })
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkArea {
    pub rect: Rect,
    pub href: Box<str>,
}

#[derive(Debug, Default)]
pub struct LayoutTree {
    /// Conteúdo que rola com a página.
    pub items: Vec<DisplayItem>,
    /// Elementos `position: fixed`, presos à janela (desenhados por cima).
    pub fixed: Vec<DisplayItem>,
    pub links: Vec<LinkArea>,
    pub width: f32,
    pub height: f32,
    pub background: Color,
}

impl LayoutTree {
    pub fn link_at(&self, x: f32, y: f32) -> Option<&str> {
        self.links
            .iter()
            .rev()
            .find(|l| l.rect.contains(x, y))
            .map(|l| &*l.href)
    }
}

pub fn layout(
    doc: &Document,
    styles: &Styles,
    viewport_w: f32,
    viewport_h: f32,
    m: &dyn TextMeasurer,
) -> LayoutTree {
    layout_with(doc, styles, viewport_w, viewport_h, m, &Images::new())
}

pub fn layout_with(
    doc: &Document,
    styles: &Styles,
    viewport_w: f32,
    viewport_h: f32,
    m: &dyn TextMeasurer,
    images: &Images,
) -> LayoutTree {
    let timed = Timed {
        inner: m,
        us: std::cell::Cell::new(0.0),
    };
    let m: &dyn TextMeasurer = &timed;
    let mut l = Lay {
        doc,
        st: styles,
        m,
        images,
        items: Vec::new(),
        links: Vec::new(),
        hrefs: Vec::new(),
        table_cols: Vec::new(),
        pend: Vec::new(),
        layers: Vec::new(),
        layer: 0,
        key: (0, 0, 0, 0, 0, 0),
        depth: 0,
        alpha: 1.0,
        fixed_mode: false,
        cb_h: Some(viewport_h),
        static_pos: (0.0, 0.0),
        viewport: Rect::new(0.0, 0.0, viewport_w, viewport_h),
        svg_cache: HashMap::new(),
        max_cache: RefCell::new(HashMap::new()),
        min_cache: RefCell::new(HashMap::new()),
        stats: Stats::default(),
    };
    let t0 = std::time::Instant::now();
    let mut background = Color::WHITE;
    let mut height = 0.0;
    if let Some(html) = doc.document_element() {
        if let Some(s) = l.style(html) {
            let body_bg = doc.body().and_then(|b| l.style(b)).map(|b| b.background);
            if !s.background.is_transparent() {
                background = s.background;
            } else if let Some(bg) = body_bg.filter(|c| !c.is_transparent()) {
                background = bg;
            }
            if background.a < 255 {
                background = Color::WHITE;
            }
            if s.display != Display::None {
                height = l.block(html, 0.0, 0.0, viewport_w);
                // Absolutos sem ancestral posicionado e fixos: bloco contêiner inicial.
                for _ in 0..8 {
                    if l.pend.is_empty() {
                        break;
                    }
                    let vp = l.viewport;
                    l.place_pending(0, vp, true);
                }
            }
        }
    }
    if std::env::var_os("RUSH_LAYOUT_STATS").is_some_and(|v| v != "0") {
        let s = &l.stats;
        eprintln!(
            "layout: {:.1} ms · blocos: {} · re-layouts: {} · grades refeitas: {} · tamanhos intrínsecos: {} · quebras de linha: {} · svg: {:.1} ms · medir: {:.1} ms",
            t0.elapsed().as_secs_f64() * 1000.0,
            s.blocks.get(),
            s.relayouts.get(),
            s.grid_redo.get(),
            s.intrinsic.get(),
            s.lines.get(),
            s.svg_us.get() as f64 / 1000.0,
            timed.us.get() * 1000.0,
        );
    }
    let links = std::mem::take(&mut l.links);
    let (items, fixed) = l.finish();
    LayoutTree {
        items,
        fixed,
        links,
        width: viewport_w,
        height: height.max(viewport_h),
        background,
    }
}

// ------------------------------------------------------------------ tipos

/// Chave de pintura: (z, posicionado) no contexto raiz e no primeiro
/// contexto aninhado. Ordenação estável preserva a ordem do documento.
/// Camada de pintura: (z, posicionado, ordem no documento) no contexto raiz e
/// o mesmo dentro do primeiro contexto aninhado. Posicionados de mesmo z
/// pintam na ordem do documento, não na ordem em que o layout os emite.
type Key = (i32, u8, u32, i32, u8, u32);

/// Posição na lista em construção (itens, links, absolutos pendentes, camadas).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Mark {
    items: usize,
    links: usize,
    pend: usize,
    layers: usize,
}

#[derive(Clone, Debug)]
struct It {
    key: Key,
    clip: Option<Rect>,
    fixed: bool,
    /// Camada (grupo de efeitos) a que o item pertence: índice + 1 em
    /// `Lay::layers`; 0 = nenhuma.
    layer: u32,
    d: DisplayItem,
}

impl It {
    fn translate(&mut self, dx: f32, dy: f32) {
        self.d.translate(dx, dy);
        if let Some(c) = &mut self.clip {
            *c = c.translate(dx, dy);
        }
    }
}

/// Grupo de efeitos de um elemento (opacidade de grupo, filtros,
/// transformação). Os itens apontam para a camada; `finish` agrupa os itens
/// já ordenados entre `PushLayer` e `PopLayer`. Camadas são criadas antes
/// das filhas, então `parent` < índice.
#[derive(Clone, Debug)]
struct LNode {
    parent: u32,
    l: Layer,
}

/// Monta uma display list final abrindo e fechando camadas conforme a
/// cadeia de cada item; o recorte corrente é controlado por nível.
struct Emitter {
    out: Vec<DisplayItem>,
    open: Vec<u32>,
    clips: Vec<Option<Rect>>,
}

impl Emitter {
    fn new() -> Self {
        Emitter {
            out: Vec::new(),
            open: Vec::new(),
            clips: vec![None],
        }
    }

    fn enter_chain(&mut self, chain: &[u32], nodes: &[LNode]) {
        let common = self
            .open
            .iter()
            .zip(chain)
            .take_while(|(a, b)| a == b)
            .count();
        while self.open.len() > common {
            self.open.pop();
            self.clips.pop();
            self.out.push(DisplayItem::PopLayer);
        }
        for &id in &chain[common..] {
            let l = nodes[id as usize - 1].l.clone();
            self.out.push(DisplayItem::PushLayer(Box::new(l)));
            self.open.push(id);
            self.clips.push(None);
        }
    }

    fn item(&mut self, clip: Option<Rect>, d: DisplayItem) {
        let cur = self.clips.last_mut().expect("nível raiz");
        if clip != *cur {
            self.out.push(DisplayItem::Clip(clip));
            *cur = clip;
        }
        self.out.push(d);
    }

    fn end(mut self) -> Vec<DisplayItem> {
        self.enter_chain(&[], &[]);
        if self.clips[0].is_some() {
            self.out.push(DisplayItem::Clip(None));
        }
        self.out
    }
}

/// Elemento `absolute`/`fixed` à espera do seu bloco contêiner.
#[derive(Clone, Copy, Debug)]
struct Pending {
    node: NodeId,
    /// Posição estática (onde estaria no fluxo).
    x: f32,
    y: f32,
    fixed: bool,
    /// Camada em vigor onde o elemento aparece no documento.
    layer: u32,
}

/// Tamanhos impostos pelo pai (flex, grid, absolutos), em border box. Com
/// `w`, o `x` recebido é a borda esquerda da caixa (margens já aplicadas).
#[derive(Clone, Copy, Debug, Default)]
struct Force {
    w: Option<f32>,
    h: Option<f32>,
}

/// Altura do conteúdo: definida, mínima e máxima.
#[derive(Clone, Copy, Debug)]
struct HDef {
    def: Option<f32>,
    min: f32,
    max: f32,
}

impl HDef {
    fn clamp(&self, h: f32) -> f32 {
        h.min(self.max).max(self.min)
    }
}

struct Saved {
    key: Key,
    depth: u8,
    alpha: f32,
    layer: u32,
    /// Camada criada pelo próprio elemento (0 = nenhuma).
    own: u32,
}

struct Horizontal {
    ml: f32,
    mr: f32,
    w: f32,
    bl: f32,
    br: f32,
    pl: f32,
    pr: f32,
    ml_auto: bool,
    mr_auto: bool,
}

impl Horizontal {
    fn bp(&self) -> f32 {
        self.bl + self.br + self.pl + self.pr
    }
}

enum Kind<'a> {
    Skip,
    Abs(bool),
    Inline,
    Block(&'a ComputedStyle),
}

#[derive(Clone, Copy)]
pub(crate) enum Piece<'a> {
    Text {
        text: &'a str,
        s: &'a ComputedStyle,
        link: Option<u32>,
        bg: bool,
    },
    Break,
    Atomic {
        a: Atomic,
        link: Option<u32>,
    },
    /// Margem + borda + padding horizontais na abertura ou no fechamento de
    /// um elemento inline (`<b style="margin-right:5px">`, `<kbd>`).
    Gap(f32),
}

/// Filho de um contêiner flex/grid: elemento ou trecho de texto anônimo.
struct FItem<'a> {
    node: NodeId,
    s: Option<&'a ComputedStyle>,
    run: Vec<NodeId>,
}

/// Medidas de um item flex no eixo principal.
#[derive(Clone, Copy, Debug)]
struct Flex {
    m: [f32; 4],
    auto: [bool; 4],
    base: f32,
    min: f32,
    max: f32,
    hypo: f32,
    main: f32,
    grow: f32,
    shrink: f32,
    frozen: bool,
    align: Align,
    h_auto: bool,
}

/// Item já diagramado de uma linha flex / grid.
#[derive(Clone, Copy, Debug)]
struct Placed {
    node: NodeId,
    from: Mark,
    to: Mark,
    x: f32,
    y: f32,
    w: f32,
    cb_w: f32,
    h: f32,
    text: bool,
    forced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Shift(f32, f32),
    Relayout { y: f32, h: f32 },
}

struct Lay<'a> {
    doc: &'a Document,
    st: &'a Styles,
    m: &'a dyn TextMeasurer,
    images: &'a Images,
    items: Vec<It>,
    links: Vec<LinkArea>,
    hrefs: Vec<Box<str>>,
    table_cols: Vec<Vec<f32>>,
    pend: Vec<Pending>,
    layers: Vec<LNode>,
    /// Camada atual (índice + 1; 0 = nenhuma).
    layer: u32,
    key: Key,
    depth: u8,
    alpha: f32,
    fixed_mode: bool,
    /// Altura definida do bloco contêiner (para alturas em %).
    cb_h: Option<f32>,
    /// Posição estática para absolutos encontrados no conteúdo inline.
    static_pos: (f32, f32),
    viewport: Rect,
    svg_cache: HashMap<(NodeId, u32, u32, u32), Arc<Image>>,
    max_cache: RefCell<HashMap<NodeId, f32>>,
    min_cache: RefCell<HashMap<NodeId, f32>>,
    stats: Stats,
}

/// Contadores de trabalho do layout (`RUSH_LAYOUT_STATS=1` imprime no stderr).
#[derive(Default)]
struct Stats {
    blocks: std::cell::Cell<u32>,
    relayouts: std::cell::Cell<u32>,
    grid_redo: std::cell::Cell<u32>,
    intrinsic: std::cell::Cell<u32>,
    lines: std::cell::Cell<u32>,
    svg_us: std::cell::Cell<u32>,
    measure_us: std::cell::Cell<u32>,
}

struct Timed<'m> {
    inner: &'m dyn TextMeasurer,
    us: std::cell::Cell<f64>,
}

impl TextMeasurer for Timed<'_> {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        let t = std::time::Instant::now();
        let v = self.inner.advance(text, font);
        let e = t.elapsed().as_secs_f64();
        if e > 0.001 {
            eprintln!("  lento: {:.1} ms {:?} {:?}", e * 1000.0, text, font);
        }
        self.us.set(self.us.get() + e);
        v
    }
    fn line_metrics(&self, font: &FontSpec) -> rush_gfx::LineMetrics {
        let t = std::time::Instant::now();
        let v = self.inner.line_metrics(font);
        let e = t.elapsed().as_secs_f64();
        if e > 0.001 {
            eprintln!("  lento lm: {:.1} ms {:?}", e * 1000.0, font);
        }
        self.us.set(self.us.get() + e);
        v
    }
}

impl Stats {
    fn bump(c: &std::cell::Cell<u32>) {
        c.set(c.get() + 1);
    }
}

fn collapse(a: f32, b: f32) -> f32 {
    if a >= 0.0 && b >= 0.0 {
        a.max(b)
    } else if a < 0.0 && b < 0.0 {
        a.min(b)
    } else {
        a + b
    }
}

fn is_blank(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_whitespace())
}

fn roman(mut n: u32, upper: bool) -> String {
    const T: [(u32, &str); 13] = [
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
    ];
    let mut s = String::new();
    for (v, r) in T {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    if upper {
        s.to_uppercase()
    } else {
        s
    }
}

fn alpha(n: u32, upper: bool) -> String {
    let mut n = n.max(1);
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push((b'a' + (n % 26) as u8) as char);
        n /= 26;
    }
    let s: String = out.into_iter().rev().collect();
    if upper {
        s.to_uppercase()
    } else {
        s
    }
}

/// Resolve uma altura contra a altura do bloco contêiner, se definida.
fn resolve_h(l: Len, cb_h: Option<f32>) -> Option<f32> {
    match l {
        Len::Px(v) => Some(v),
        Len::Pct(p) => cb_h.map(|b| b * p / 100.0),
        Len::Calc(px, p) => cb_h.map(|b| px + b * p / 100.0),
        Len::Auto | Len::Fit => None,
    }
}

/// Converte as posições das paradas em frações crescentes e monta o degradê
/// para uma caixa concreta.
fn resolve_gradient(g: &GradSpec, r: Rect) -> Option<Gradient> {
    let n = g.stops.len();
    if n == 0 || r.w <= 0.0 || r.h <= 0.0 {
        return None;
    }
    let mut pos: Vec<Option<f32>> = g.stops.iter().map(|s| s.1).collect();
    if pos[0].is_none() {
        pos[0] = Some(0.0);
    }
    if pos[n - 1].is_none() {
        pos[n - 1] = Some(if n == 1 { 0.0 } else { 1.0 });
    }
    let mut last = 0.0f32;
    for p in pos.iter_mut().flatten() {
        *p = p.max(last);
        last = *p;
    }
    let mut i = 0;
    while i < n {
        if pos[i].is_some() {
            i += 1;
            continue;
        }
        let a = i - 1;
        let mut b = i;
        while pos[b].is_none() {
            b += 1;
        }
        let (pa, pb) = (pos[a].unwrap_or(0.0), pos[b].unwrap_or(1.0));
        for (k, p) in pos.iter_mut().enumerate().take(b).skip(i) {
            *p = Some(pa + (pb - pa) * (k - a) as f32 / (b - a) as f32);
        }
        i = b;
    }
    let mut stops: Vec<(Color, f32)> = g
        .stops
        .iter()
        .zip(&pos)
        .map(|(s, p)| (s.0, p.unwrap_or(0.0)))
        .collect();
    if stops.len() == 1 {
        stops.push((stops[0].0, 1.0));
    }
    let kind = if g.radial {
        let (cx, cy) = (g.at.0 * r.w, g.at.1 * r.h);
        let (fx, fy) = (cx.max(r.w - cx), cy.max(r.h - cy));
        let (nx, ny) = (cx.min(r.w - cx).max(0.0), cy.min(r.h - cy).max(0.0));
        let (rx, ry) = match (g.extent, g.circle) {
            (RadialExtent::Explicit(a, b), _) => {
                let a = a.resolve(r.w).unwrap_or(fx);
                (
                    a,
                    if g.circle {
                        a
                    } else {
                        b.resolve(r.h).unwrap_or(fy)
                    },
                )
            }
            (RadialExtent::ClosestSide, true) => (nx.min(ny), nx.min(ny)),
            (RadialExtent::ClosestSide, false) => (nx, ny),
            (RadialExtent::FarthestSide, true) => (fx.max(fy), fx.max(fy)),
            (RadialExtent::FarthestSide, false) => (fx, fy),
            (RadialExtent::ClosestCorner, true) => {
                let d = (nx * nx + ny * ny).sqrt();
                (d, d)
            }
            (RadialExtent::ClosestCorner, false) => {
                (nx * std::f32::consts::SQRT_2, ny * std::f32::consts::SQRT_2)
            }
            (RadialExtent::FarthestCorner, true) => {
                let d = (fx * fx + fy * fy).sqrt();
                (d, d)
            }
            (RadialExtent::FarthestCorner, false) => {
                (fx * std::f32::consts::SQRT_2, fy * std::f32::consts::SQRT_2)
            }
        };
        GradientKind::Radial {
            cx,
            cy,
            rx: rx.max(0.01),
            ry: ry.max(0.01),
        }
    } else {
        let angle = match g.corner {
            Some((dx, dy)) => (r.h * dx).atan2(-r.w * dy).to_degrees(),
            None => g.angle,
        };
        GradientKind::Linear { angle }
    };
    Some(Gradient { kind, stops })
}

/// Sombras de `box-shadow` de uma caixa: (externas, internas), já na ordem
/// de pintura (a primeira sombra da lista fica por cima). As externas vão
/// sob o fundo; as `inset`, sobre o fundo e sob a borda.
fn shadow_items(
    s: &ComputedStyle,
    rect: Rect,
    radius: f32,
) -> (Vec<DisplayItem>, Vec<DisplayItem>) {
    let (mut outer, mut inner) = (Vec::new(), Vec::new());
    let Some(list) = &s.box_shadow else {
        return (outer, inner);
    };
    let bw = s.border_width;
    let pad = Rect::new(
        rect.x + bw[LEFT],
        rect.y + bw[TOP],
        (rect.w - bw[LEFT] - bw[RIGHT]).max(0.0),
        (rect.h - bw[TOP] - bw[BOTTOM]).max(0.0),
    );
    let pad_radius = (radius - bw.iter().copied().fold(0.0, f32::max)).max(0.0);
    for sh in list.iter().rev() {
        if sh.color.is_transparent() {
            continue;
        }
        if sh.inset {
            if pad.w > 0.0 && pad.h > 0.0 {
                inner.push(DisplayItem::BoxShadow {
                    rect: pad,
                    radius: pad_radius,
                    shadow: *sh,
                });
            }
        } else {
            outer.push(DisplayItem::BoxShadow {
                rect,
                radius,
                shadow: *sh,
            });
        }
    }
    (outer, inner)
}

/// Onde desenhar uma imagem de fundo dentro de `r`.
fn bg_tiles(pic: &Picture, r: Rect, size: BgSize) -> Vec<Rect> {
    let (pw, ph) = (pic.width.max(1e-3), pic.height.max(1e-3));
    match size {
        BgSize::Cover | BgSize::Contain => {
            let k = if size == BgSize::Cover {
                (r.w / pw).max(r.h / ph)
            } else {
                (r.w / pw).min(r.h / ph)
            };
            let (w, h) = (pw * k, ph * k);
            vec![Rect::new(
                r.x + (r.w - w) / 2.0,
                r.y + (r.h - h) / 2.0,
                w,
                h,
            )]
        }
        BgSize::Auto => {
            let mut out = Vec::new();
            let mut y = r.y;
            while y < r.bottom() && out.len() < 256 {
                let mut x = r.x;
                while x < r.right() && out.len() < 256 {
                    out.push(Rect::new(x, y, pw, ph));
                    x += pw;
                }
                y += ph;
            }
            out
        }
    }
}

/// Distribui o espaço livre de uma linha flex (algoritmo da especificação,
/// seção 9.7, com congelamento de itens que batem em min/max).
fn resolve_flex(fs: &mut [Flex], avail: f32) {
    let sum_hypo: f32 = fs.iter().map(|f| f.hypo).sum();
    let growing = sum_hypo < avail;
    for f in fs.iter_mut() {
        f.main = f.hypo;
        f.frozen = if growing {
            f.grow <= 0.0 || f.base > f.hypo
        } else {
            f.shrink <= 0.0 || f.base < f.hypo
        };
    }
    let initial_free = avail
        - fs.iter()
            .map(|f| if f.frozen { f.main } else { f.base })
            .sum::<f32>();
    for _ in 0..=fs.len() {
        if fs.iter().all(|f| f.frozen) {
            break;
        }
        let used: f32 = fs
            .iter()
            .map(|f| if f.frozen { f.main } else { f.base })
            .sum();
        let mut free = avail - used;
        let sum_grow: f32 = fs.iter().filter(|f| !f.frozen).map(|f| f.grow).sum();
        let sum_shrink: f32 = fs.iter().filter(|f| !f.frozen).map(|f| f.shrink).sum();
        let factor_sum = if growing { sum_grow } else { sum_shrink };
        if factor_sum < 1.0 {
            let lim = initial_free * factor_sum;
            if lim.abs() < free.abs() {
                free = lim;
            }
        }
        let scaled: f32 = fs
            .iter()
            .filter(|f| !f.frozen)
            .map(|f| f.shrink * f.base)
            .sum();
        let mut total_v = 0.0;
        let mut viol = vec![0.0f32; fs.len()];
        for (k, f) in fs.iter_mut().enumerate() {
            if f.frozen {
                continue;
            }
            let target = if growing {
                if sum_grow > 0.0 {
                    f.base + free * f.grow / sum_grow
                } else {
                    f.base
                }
            } else if scaled > 0.0 {
                f.base + free * f.shrink * f.base / scaled
            } else {
                f.base
            };
            let clamped = target.min(f.max).max(f.min).max(0.0);
            viol[k] = clamped - target;
            total_v += viol[k];
            f.main = clamped;
        }
        if total_v.abs() < 0.01 {
            fs.iter_mut().for_each(|f| f.frozen = true);
            break;
        }
        for (k, f) in fs.iter_mut().enumerate() {
            if f.frozen {
                continue;
            }
            if (total_v > 0.0 && viol[k] > 0.0) || (total_v < 0.0 && viol[k] < 0.0) {
                f.frozen = true;
            }
        }
    }
}

/// Deslocamento inicial e espaço entre itens para `justify-content`.
fn justify(j: Justify, free: f32, n: usize) -> (f32, f32) {
    let n = n.max(1) as f32;
    match j {
        Justify::Start => (0.0, 0.0),
        Justify::End => (free, 0.0),
        Justify::Center => (free / 2.0, 0.0),
        _ if free <= 0.0 => (0.0, 0.0),
        Justify::SpaceBetween if n > 1.0 => (0.0, free / (n - 1.0)),
        Justify::SpaceBetween => (0.0, 0.0),
        Justify::SpaceAround => (free / (2.0 * n), free / n),
        Justify::SpaceEvenly => (free / (n + 1.0), free / (n + 1.0)),
    }
}

impl<'a> Lay<'a> {
    fn style(&self, id: NodeId) -> Option<&'a ComputedStyle> {
        let st: &'a Styles = self.st;
        st.get(id)
    }

    // -------------------------------------------------------- lista de itens

    fn mark(&self) -> Mark {
        Mark {
            items: self.items.len(),
            links: self.links.len(),
            pend: self.pend.len(),
            layers: self.layers.len(),
        }
    }

    fn push(&mut self, mut d: DisplayItem) {
        d.fade(self.alpha);
        self.items.push(It {
            key: self.key,
            clip: None,
            fixed: self.fixed_mode,
            layer: self.layer,
            d,
        });
    }

    /// Cria uma camada filha da atual e passa a emitir dentro dela.
    fn open_layer(&mut self, l: Layer) -> u32 {
        self.layers.push(LNode {
            parent: self.layer,
            l,
        });
        self.layer = self.layers.len() as u32;
        self.layer
    }

    /// Desloca tudo que foi gerado desde `from`.
    fn shift(&mut self, from: Mark, to: Option<Mark>, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let to = to.unwrap_or_else(|| self.mark());
        for it in &mut self.items[from.items..to.items] {
            it.translate(dx, dy);
        }
        for l in &mut self.links[from.links..to.links] {
            l.rect = l.rect.translate(dx, dy);
        }
        let end = to.pend.min(self.pend.len());
        for p in &mut self.pend[from.pend.min(end)..end] {
            p.x += dx;
            p.y += dy;
        }
        self.shift_layers(from, to, dx, dy);
    }

    fn shift_layers(&mut self, from: Mark, to: Mark, dx: f32, dy: f32) {
        let end = to.layers.min(self.layers.len());
        for n in &mut self.layers[from.layers.min(end)..end] {
            n.l.translate(dx, dy);
        }
    }

    /// Entra no contexto de pintura de um elemento (camada, opacidade).
    /// Devolve o estado anterior e a chave da própria caixa do elemento.
    fn enter(&mut self, node: NodeId, s: &ComputedStyle) -> (Saved, Key) {
        let mut saved = Saved {
            key: self.key,
            depth: self.depth,
            alpha: self.alpha,
            layer: self.layer,
            own: 0,
        };
        let positioned = s.is_positioned();
        let z = if positioned { s.z_index } else { None };
        // Transformações e filtros criam contexto de empilhamento.
        let effects = s.has_transform() || s.has_filter();
        let lift = positioned || s.opacity < 1.0 || s.isolate || effects;
        let ctx = z.is_some()
            || s.opacity < 1.0
            || s.isolate
            || effects
            || matches!(s.position, Position::Fixed | Position::Sticky);
        if lift {
            let zz = z.unwrap_or(0);
            let seq = node.0;
            match self.depth {
                0 => self.key = (zz, 1, seq, 0, 0, 0),
                1 => {
                    self.key.3 = zz;
                    self.key.4 = 1;
                    self.key.5 = seq;
                }
                _ => {}
            }
        }
        // O fundo de quem cria contexto fica sob os filhos de z negativo.
        let mut box_key = self.key;
        if ctx && self.depth == 0 {
            box_key.3 = i32::MIN;
        }
        if ctx && self.depth < 2 {
            self.depth += 1;
        }
        // A parte linear da matriz não depende do tamanho da caixa: dá para
        // saber já se a transformação é só translação (caminho rápido, sem
        // camada) ou se precisa de camada.
        let tf_layer = s.has_transform() && !s.transform_matrix(0.0, 0.0).is_translation();
        if s.opacity < 1.0 || s.has_filter() || tf_layer {
            let mut l = Layer::new(Rect::default());
            l.opacity = s.opacity;
            if let Some(f) = &s.filter {
                l.filters = f.to_vec();
            }
            if let Some(f) = &s.backdrop_filter {
                l.backdrop = f.to_vec();
            }
            saved.own = self.open_layer(l);
        }
        (saved, box_key)
    }

    fn leave(&mut self, s: Saved) {
        self.key = s.key;
        self.depth = s.depth;
        self.alpha = s.alpha;
        self.layer = s.layer;
    }

    /// Camada mais externa da cadeia de `layer` criada a partir de `min`
    /// (índice), ou 0. Recortes de ancestrais aplicados depois que a camada
    /// existe valem no espaço do pai dela, não no do conteúdo.
    fn outer_layer_since(&self, mut layer: u32, min: usize) -> u32 {
        let mut found = 0;
        while layer as usize > min {
            found = layer;
            layer = self.layers[layer as usize - 1].parent;
        }
        found
    }

    /// Recorta (`overflow`) tudo que foi gerado desde `from`.
    fn clip_since(&mut self, from: Mark, clip: Rect) {
        for i in from.items..self.items.len() {
            let target = self.outer_layer_since(self.items[i].layer, from.layers);
            let slot = if target == 0 {
                &mut self.items[i].clip
            } else {
                &mut self.layers[target as usize - 1].l.clip
            };
            *slot = Some(match *slot {
                Some(c) => c.intersect(&clip),
                None => clip,
            });
        }
    }

    /// Ordena por camada de empilhamento, agrupa os itens de cada camada de
    /// efeitos entre `PushLayer`/`PopLayer` e insere as trocas de recorte.
    fn finish(self) -> (Vec<DisplayItem>, Vec<DisplayItem>) {
        let mut items = self.items;
        let mut nodes = self.layers;
        items.sort_by_key(|it| it.key);
        let n = nodes.len();
        let parent = |nodes: &[LNode], id: u32| nodes[id as usize - 1].parent;

        // Grupos totalmente transparentes não pintam nada.
        let mut dead = vec![false; n + 1];
        for i in 0..n {
            dead[i + 1] = nodes[i].l.opacity <= 0.002 || dead[nodes[i].parent as usize];
        }
        items.retain(|it| !dead[it.layer as usize]);

        // Grupo só de opacidade com um item: basta esmaecer o item.
        let mut direct = vec![0usize; n + 1];
        let mut kids = vec![0usize; n + 1];
        for it in &items {
            direct[it.layer as usize] += 1;
        }
        for i in 0..n {
            if !dead[i + 1] {
                kids[nodes[i].parent as usize] += 1;
            }
        }
        let mut folded = vec![false; n + 1];
        for id in (1..=n).rev() {
            let l = &nodes[id - 1].l;
            let simple = l.transform.is_none() && l.filters.is_empty() && l.backdrop.is_empty();
            if dead[id] || kids[id] > 0 || direct[id] > 1 || !simple {
                continue;
            }
            folded[id] = true;
            let p = nodes[id - 1].parent as usize;
            direct[p] += direct[id];
            kids[p] -= 1;
        }
        for it in &mut items {
            while it.layer != 0 && folded[it.layer as usize] {
                let l = &nodes[it.layer as usize - 1].l;
                it.d.fade(l.opacity);
                if let Some(c) = l.clip {
                    it.clip = Some(it.clip.map_or(c, |ic| ic.intersect(&c)));
                }
                it.layer = parent(&nodes, it.layer);
            }
        }

        // Área de cada camada: itens diretos + camadas filhas (já
        // transformadas e com margem de filtro), das folhas para a raiz.
        let mut acc = vec![Rect::default(); n + 1];
        for it in &items {
            let mut b = it.d.bounds();
            if let Some(c) = it.clip {
                b = b.intersect(&c);
            }
            acc[it.layer as usize] = acc[it.layer as usize].union(&b);
        }
        for id in (1..=n).rev() {
            if dead[id] || folded[id] {
                continue;
            }
            nodes[id - 1].l.bounds = acc[id];
            let outer = nodes[id - 1].l.outer_bounds();
            let p = nodes[id - 1].parent as usize;
            acc[p] = acc[p].union(&outer);
        }

        let mut page = Emitter::new();
        let mut fixed = Emitter::new();
        let mut chain = Vec::new();
        for it in items {
            let out = if it.fixed { &mut fixed } else { &mut page };
            chain.clear();
            let mut l = it.layer;
            while l != 0 {
                chain.push(l);
                l = parent(&nodes, l);
            }
            chain.reverse();
            out.enter_chain(&chain, &nodes);
            out.item(it.clip, it.d);
        }
        (page.end(), fixed.end())
    }

    /// Filhos para layout, com `display: contents` achatado.
    fn kids(&self, node: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.push_kids(node, &mut out);
        out
    }

    fn push_kids(&self, node: NodeId, out: &mut Vec<NodeId>) {
        for c in self.doc.children(node) {
            if self.doc.element(c).is_some()
                && self
                    .style(c)
                    .is_some_and(|s| s.display == Display::Contents)
            {
                self.push_kids(c, out);
            } else {
                out.push(c);
            }
        }
    }

    fn line_box(&self, s: &ComputedStyle) -> (f32, f32) {
        let lm = self.m.line_metrics(&s.font());
        let lh = match s.line_height {
            rush_style::LineHeight::Normal => lm.ascent + lm.descent + lm.line_gap,
            _ => s.line_height_px(),
        };
        let half = (lh - (lm.ascent + lm.descent)) / 2.0;
        (half + lm.ascent, lh)
    }

    /// Altura de linha em px, com `normal` vindo das métricas da fonte.
    fn line_h(&self, s: &ComputedStyle) -> f32 {
        self.line_box(s).1
    }

    fn horizontal(&self, s: &ComputedStyle, cb_w: f32) -> Horizontal {
        let bl = s.border_width[LEFT];
        let br = s.border_width[RIGHT];
        let pl = s.padding[LEFT].or_zero(cb_w);
        let pr = s.padding[RIGHT].or_zero(cb_w);
        let bp = bl + br + pl + pr;
        let ml_auto = s.margin[LEFT].is_auto();
        let mr_auto = s.margin[RIGHT].is_auto();
        let mut ml = s.margin[LEFT].or_zero(cb_w);
        let mut mr = s.margin[RIGHT].or_zero(cb_w);
        let to_content = |w: f32| {
            if s.border_box {
                (w - bp).max(0.0)
            } else {
                w.max(0.0)
            }
        };
        let fill = (cb_w - ml - mr - bp).max(0.0);
        let mut w = s.width.resolve(cb_w).map_or(fill, to_content);
        if let Some(mx) = s.max_width.resolve(cb_w) {
            w = w.min(to_content(mx));
        }
        if let Some(mn) = s.min_width.resolve(cb_w) {
            w = w.max(to_content(mn));
        }
        if w < fill - 0.5 {
            let free = cb_w - w - bp - ml - mr;
            if ml_auto && mr_auto {
                ml += (free / 2.0).max(0.0);
                mr += (free / 2.0).max(0.0);
            } else if ml_auto {
                ml += free.max(0.0);
            }
        }
        Horizontal {
            ml,
            mr,
            w,
            bl,
            br,
            pl,
            pr,
            ml_auto,
            mr_auto,
        }
    }

    // ------------------------------------------------------------- blocos

    fn block(&mut self, node: NodeId, x: f32, y: f32, cb_w: f32) -> f32 {
        self.block_ex(node, x, y, cb_w, Force::default())
    }

    /// Diagrama um elemento como caixa de bloco. `y` é o topo da border box;
    /// devolve a altura da border box.
    fn block_ex(&mut self, node: NodeId, x: f32, y: f32, cb_w: f32, force: Force) -> f32 {
        let Some(s) = self.style(node) else {
            return 0.0;
        };
        Stats::bump(&self.stats.blocks);
        // Marca antes de `enter`: a camada do próprio elemento acompanha os
        // deslocamentos da caixa.
        let start = self.mark();
        let (saved, box_key) = self.enter(node, s);
        let parent_cb_h = self.cb_h;
        let replaced = self.is_replaced(node);
        let mut hz = self.horizontal(s, cb_w);
        let mut rsize = None;
        if replaced {
            let (w, h) = self.replaced_size(node, s, cb_w, parent_cb_h, force);
            rsize = Some(h);
            if force.w.is_none() {
                hz.w = w;
                let free = cb_w - w - hz.bp() - hz.ml - hz.mr;
                if hz.ml_auto && hz.mr_auto && free > 0.0 {
                    hz.ml += free / 2.0;
                    hz.mr += free / 2.0;
                }
            }
        }
        if let Some(fw) = force.w {
            hz.ml = 0.0;
            hz.mr = 0.0;
            hz.w = (fw - hz.bp()).max(0.0);
        } else if !replaced {
            if s.width == Len::Fit {
                let mc = self.max_content(node) - hz.ml - hz.mr - hz.bp();
                let w = mc.min(hz.w).max(0.0);
                if hz.ml_auto && hz.mr_auto {
                    let free = (hz.w - w).max(0.0);
                    hz.ml += free / 2.0;
                    hz.mr += free / 2.0;
                }
                hz.w = w;
            }
            // `<center>` / align=center no pai: blocos mais estreitos ficam no meio.
            let center = self
                .doc
                .parent(node)
                .and_then(|p| self.style(p))
                .is_some_and(|ps| ps.text_align == TextAlign::BlockCenter);
            if center && !hz.ml_auto && !hz.mr_auto {
                let free = cb_w - (hz.ml + hz.mr + hz.bp() + hz.w);
                if free > 0.5 {
                    hz.ml += free / 2.0;
                    hz.mr += free / 2.0;
                }
            }
        }

        let table = s.display == Display::Table;
        if table {
            let cols = self.table_columns(node, hz.w, !s.width.is_auto());
            let total: f32 = cols.iter().sum();
            if s.width.is_auto() && force.w.is_none() && total < hz.w {
                let center = self
                    .doc
                    .parent(node)
                    .and_then(|p| self.style(p))
                    .is_some_and(|ps| ps.text_align == TextAlign::BlockCenter);
                if (hz.ml_auto && hz.mr_auto) || center {
                    hz.ml += (hz.w - total) / 2.0;
                }
                hz.w = total;
            }
            self.table_cols.push(cols);
        }

        let bt = s.border_width[TOP];
        let bb = s.border_width[BOTTOM];
        let pt = s.padding[TOP].or_zero(cb_w);
        let pb = s.padding[BOTTOM].or_zero(cb_w);
        let vbp = bt + pt + pb + bb;
        let bx = x + hz.ml;
        let to_content_h = |h: f32| {
            if s.border_box {
                (h - vbp).max(0.0)
            } else {
                h.max(0.0)
            }
        };
        let min_h = resolve_h(s.min_height, parent_cb_h)
            .map(to_content_h)
            .unwrap_or(0.0);
        let max_h = resolve_h(s.max_height, parent_cb_h)
            .map(to_content_h)
            .unwrap_or(f32::INFINITY);
        let mut h_def = force
            .h
            .map(|h| (h - vbp).max(0.0))
            .or_else(|| resolve_h(s.height, parent_cb_h).map(to_content_h))
            .or(rsize);
        if h_def.is_none() {
            if let Some(ar) = s.aspect_ratio {
                let w = if s.border_box { hz.w + hz.bp() } else { hz.w };
                h_def = Some(to_content_h(w / ar));
            }
        }
        let hd = HDef {
            def: h_def.map(|h| h.min(max_h).max(min_h)),
            min: min_h,
            max: max_h,
        };
        self.cb_h = hd.def;

        let cx = bx + hz.bl + hz.pl;
        let cy = y + bt + pt;
        if s.display == Display::ListItem {
            self.marker(node, s, cx, cy);
        }
        let content_mark = self.mark();
        let mut ch = if replaced {
            let rh = rsize.unwrap_or(0.0);
            let h = hd.def.unwrap_or(rh);
            if s.visible {
                let content = Rect::new(cx, cy, hz.w, h);
                let border = Rect::new(bx, y, hz.w + hz.bp(), h + vbp);
                self.paint_replaced(node, s, content, border);
            }
            h
        } else {
            match s.display {
                d if d.is_flex() => self.flex(node, s, cx, cy, hz.w, hd),
                d if d.is_grid() => self.grid(node, s, cx, cy, hz.w, hd),
                _ => self.flow(node, s, cx, cy, hz.w),
            }
        };
        if table {
            self.table_cols.pop();
        }
        ch = hd.clamp(hd.def.unwrap_or(ch));
        self.cb_h = parent_cb_h;

        let bw = hz.bp() + hz.w;
        let bh = vbp + ch;
        let rect = Rect::new(bx, y, bw, bh);
        let pad = Rect::new(bx + hz.bl, y + bt, hz.w + hz.pl + hz.pr, ch + pt + pb);

        // Absolutos que têm este elemento como bloco contêiner.
        // Transformações e filtros também contêm os `fixed` descendentes.
        if s.is_positioned() || s.contains_fixed() {
            self.place_pending_ex(start.pend, pad, false, s.contains_fixed());
        }
        let is_canvas = matches!(self.doc.tag(node), Some("html") | Some("body"));
        if s.clips() && !is_canvas {
            let clip = Rect::new(
                if s.overflow[0] { pad.x } else { -1e7 },
                if s.overflow[1] { pad.y } else { -1e7 },
                if s.overflow[0] { pad.w } else { 2e7 },
                if s.overflow[1] { pad.h } else { 2e7 },
            );
            self.clip_since(content_mark, clip);
        }
        if !is_canvas {
            let bg = self.box_items(s, rect, box_key);
            if !bg.is_empty() {
                let at = start.items;
                self.items.splice(at..at, bg);
            }
        }
        // `<a>` como bloco (cartões, menus): a caixa inteira é clicável.
        if let Some(e) = self.doc.element(node).filter(|e| &*e.tag == "a") {
            if let Some(href) = e.attr("href").map(str::trim).filter(|h| !h.is_empty()) {
                self.links.push(LinkArea {
                    rect,
                    href: href.into(),
                });
            }
        }
        // Deslocamentos visuais: `position: relative` e `translate`.
        let (mut dx, mut dy) = (0.0, 0.0);
        if s.position == Position::Relative {
            dx = match (s.inset[LEFT].resolve(cb_w), s.inset[RIGHT].resolve(cb_w)) {
                (Some(l), _) => l,
                (None, Some(r)) => -r,
                _ => 0.0,
            };
            dy = match (
                resolve_h(s.inset[TOP], parent_cb_h),
                resolve_h(s.inset[BOTTOM], parent_cb_h),
            ) {
                (Some(t), _) => t,
                (None, Some(b)) => -b,
                _ => 0.0,
            };
        }
        if s.has_transform() {
            let m = s.transform_matrix(bw, bh);
            if m.is_translation() {
                // Caminho rápido: só desloca os itens, sem camada.
                dx += m.e;
                dy += m.f;
            } else if saved.own != 0 {
                let abs = Affine::translate(rect.x, rect.y)
                    .then(&m)
                    .then(&Affine::translate(-rect.x, -rect.y));
                self.layers[saved.own as usize - 1].l.transform = Some(abs);
            }
        }
        if saved.own != 0 && s.backdrop_filter.is_some() {
            let l = &mut self.layers[saved.own as usize - 1].l;
            l.backdrop_rect = rect;
            l.backdrop_radius = s.radius_px(rect.w, rect.h);
        }
        self.shift(start, None, dx, dy);
        self.leave(saved);
        bh
    }

    /// Fundo (cor, degradês, imagens) e borda de uma caixa.
    fn box_items(&self, s: &ComputedStyle, rect: Rect, key: Key) -> Vec<It> {
        let mut out = Vec::new();
        if !s.visible || rect.w <= 0.0 || rect.h <= 0.0 {
            return out;
        }
        let radius = s.radius_px(rect.w, rect.h);
        let (alpha, fixed, layer) = (self.alpha, self.fixed_mode, self.layer);
        let mut add = |mut d: DisplayItem| {
            d.fade(alpha);
            out.push(It {
                key,
                clip: None,
                fixed,
                layer,
                d,
            });
        };
        let (outer_sh, inset_sh) = shadow_items(s, rect, radius);
        outer_sh.into_iter().for_each(&mut add);
        if !s.background.is_transparent() {
            add(if radius > 0.0 {
                DisplayItem::RoundRect {
                    rect,
                    radius,
                    color: s.background,
                }
            } else {
                DisplayItem::Rect {
                    rect,
                    color: s.background,
                }
            });
        }
        if let Some(layers) = &s.bg_layers {
            for layer in layers.iter().rev() {
                match layer {
                    BgImage::Gradient(g) => {
                        if let Some(gr) = resolve_gradient(g, rect) {
                            add(DisplayItem::Gradient {
                                rect,
                                radius,
                                gradient: Arc::new(gr),
                                alpha: 1.0,
                            });
                        }
                    }
                    BgImage::Url(u) => {
                        if let Some(pic) = self.images.get(&**u) {
                            for dest in bg_tiles(pic, rect, s.bg_size) {
                                add(DisplayItem::Image {
                                    rect: dest,
                                    clip: rect,
                                    radius,
                                    image: pic.image.clone(),
                                    alpha: 1.0,
                                });
                            }
                        }
                    }
                }
            }
        }
        inset_sh.into_iter().for_each(&mut add);
        if s.has_border() {
            let w = s.border_width;
            let c = s.border_colors();
            if radius > 0.0 && w.iter().all(|&v| v == w[0]) && c.iter().all(|&v| v == c[0]) {
                add(DisplayItem::RoundBorder {
                    rect,
                    radius,
                    width: w[0],
                    color: c[0],
                });
            } else {
                add(DisplayItem::Border {
                    rect,
                    widths: w,
                    colors: c,
                });
            }
        }
        out
    }

    // -------------------------------------------------------- absolutos

    /// Diagrama os absolutos pendentes desde `from` contra o bloco `cb`
    /// (padding box). Fixos ficam para a raiz, a não ser em `root`; com
    /// `own_fixed` (ancestral transformado ou filtrado) os fixos também
    /// usam `cb` e rolam com a página.
    fn place_pending(&mut self, from: usize, cb: Rect, root: bool) {
        self.place_pending_ex(from, cb, root, false);
    }

    fn place_pending_ex(&mut self, from: usize, cb: Rect, root: bool, own_fixed: bool) {
        if self.pend.len() <= from {
            return;
        }
        let mut mine = Vec::new();
        let mut keep = Vec::new();
        for mut p in self.pend.drain(from..) {
            if own_fixed {
                p.fixed = false;
            }
            if p.fixed && !root {
                keep.push(p);
            } else {
                mine.push(p);
            }
        }
        self.pend.extend(keep);
        for p in mine {
            let cb = if p.fixed { self.viewport } else { cb };
            self.place_abs(p, cb);
        }
    }

    fn place_abs(&mut self, p: Pending, cb: Rect) {
        let Some(s) = self.style(p.node) else { return };
        let saved_layer = std::mem::replace(&mut self.layer, p.layer);
        let saved_cb_h = self.cb_h;
        let saved_fixed = self.fixed_mode;
        self.cb_h = Some(cb.h);
        if p.fixed {
            self.fixed_mode = true;
        }
        let l = s.inset[LEFT].resolve(cb.w);
        let r = s.inset[RIGHT].resolve(cb.w);
        let t = resolve_h(s.inset[TOP], Some(cb.h));
        let b = resolve_h(s.inset[BOTTOM], Some(cb.h));
        let ml = s.margin[LEFT].or_zero(cb.w);
        let mr = s.margin[RIGHT].or_zero(cb.w);
        let mt = s.margin[TOP].or_zero(cb.w);
        let mb = s.margin[BOTTOM].or_zero(cb.w);
        let hz = self.horizontal(s, cb.w);
        let bp = hz.bp();
        let to_b = |v: f32| if s.border_box { v.max(bp) } else { v + bp };
        let vbp = s.border_width[TOP]
            + s.border_width[BOTTOM]
            + s.padding[TOP].or_zero(cb.w)
            + s.padding[BOTTOM].or_zero(cb.w);
        let to_bh = |v: f32| if s.border_box { v.max(vbp) } else { v + vbp };
        let replaced = self.is_replaced(p.node);

        let w_css = match s.width {
            Len::Auto | Len::Fit => None,
            w => w.resolve(cb.w).map(to_b),
        };
        let avail = (cb.w - l.unwrap_or(0.0) - r.unwrap_or(0.0) - ml - mr).max(0.0);
        let mut bw = match (w_css, l, r) {
            (Some(w), ..) => w,
            (None, Some(_), Some(_)) if s.width != Len::Fit && !replaced => avail,
            _ if replaced => {
                let (w, _) = self.replaced_size(p.node, s, cb.w, Some(cb.h), Force::default());
                w + bp
            }
            _ => {
                let pref = self.max_content(p.node) - ml - mr;
                let min = self.min_content(p.node) - ml - mr;
                pref.min(avail.max(min)).max(bp)
            }
        };
        if let Some(mx) = s.max_width.resolve(cb.w) {
            bw = bw.min(to_b(mx));
        }
        if let Some(mn) = s.min_width.resolve(cb.w) {
            bw = bw.max(to_b(mn));
        }
        let bx = match (l, r) {
            (Some(l), Some(r))
                if s.margin[LEFT].is_auto() && s.margin[RIGHT].is_auto() && w_css.is_some() =>
            {
                cb.x + l + ((cb.w - l - r - bw) / 2.0).max(0.0)
            }
            (Some(l), _) => cb.x + l + ml,
            (None, Some(r)) => cb.x + cb.w - r - mr - bw,
            (None, None) => p.x + ml,
        };
        let h_css = resolve_h(s.height, Some(cb.h)).map(to_bh);
        let force_h = match (h_css, t, b) {
            (Some(h), ..) => Some(h),
            (None, Some(t), Some(b)) if !replaced => Some((cb.h - t - b - mt - mb).max(0.0)),
            _ => None,
        };
        let y0 = match t {
            Some(t) => cb.y + t + mt,
            None => p.y + mt,
        };
        let start = self.mark();
        let bh = self.block_ex(
            p.node,
            bx,
            y0,
            cb.w,
            Force {
                w: Some(bw),
                h: force_h,
            },
        );
        let y = match (t, b) {
            (Some(t), Some(b))
                if s.margin[TOP].is_auto() && s.margin[BOTTOM].is_auto() && h_css.is_some() =>
            {
                cb.y + t + ((cb.h - t - b - bh) / 2.0).max(0.0)
            }
            (None, Some(b)) => cb.y + cb.h - b - mb - bh,
            _ => y0,
        };
        self.shift(start, None, 0.0, y - y0);
        self.cb_h = saved_cb_h;
        self.fixed_mode = saved_fixed;
        self.layer = saved_layer;
    }

    // ---------------------------------------------------------- marcadores

    fn marker(&mut self, node: NodeId, s: &ComputedStyle, cx: f32, cy: f32) {
        let n = || -> u32 {
            let mut n = 1;
            let mut cur = self.doc.prev_element_sibling(node);
            while let Some(p) = cur {
                if self
                    .style(p)
                    .is_some_and(|ps| ps.display == Display::ListItem)
                {
                    n += 1;
                }
                cur = self.doc.prev_element_sibling(p);
            }
            let start = self
                .doc
                .parent(node)
                .and_then(|p| self.doc.element(p))
                .and_then(|e| e.attr("start"))
                .and_then(|v| v.trim().parse::<i64>().ok())
                .unwrap_or(1);
            (n as i64 + start - 1).max(1) as u32
        };
        let text = match s.list_style {
            ListStyle::None => return,
            ListStyle::Disc => "•".to_string(),
            ListStyle::Circle => "◦".to_string(),
            ListStyle::Square => "▪".to_string(),
            ListStyle::Decimal => format!("{}.", n()),
            ListStyle::LowerAlpha => format!("{}.", alpha(n(), false)),
            ListStyle::UpperAlpha => format!("{}.", alpha(n(), true)),
            ListStyle::LowerRoman => format!("{}.", roman(n(), false)),
            ListStyle::UpperRoman => format!("{}.", roman(n(), true)),
        };
        if !s.visible {
            return;
        }
        let font = s.font();
        let w = self.m.advance(&text, &font);
        let (base, _) = self.line_box(s);
        self.push(DisplayItem::Text {
            x: cx - w - font.size * 0.5,
            baseline: cy + base,
            text: text.into(),
            font,
            color: s.color,
        });
    }

    fn classify(&self, child: NodeId) -> Kind<'a> {
        match self.doc.data(child) {
            NodeData::Text(_) => Kind::Inline,
            NodeData::Element(_) => match self.style(child) {
                Some(cs) if cs.display == Display::None => Kind::Skip,
                Some(cs) if cs.is_out_of_flow() => Kind::Abs(cs.position == Position::Fixed),
                Some(cs) if cs.display.is_block_level() => Kind::Block(cs),
                Some(_) => Kind::Inline,
                None => Kind::Skip,
            },
            _ => Kind::Skip,
        }
    }

    /// Fluxo normal: blocos empilhados e trechos inline quebrados em linhas.
    fn flow(&mut self, node: NodeId, s: &'a ComputedStyle, x: f32, y: f32, w: f32) -> f32 {
        let mut cursor = y;
        let mut pending = 0.0f32;
        let mut run: Vec<NodeId> = Vec::new();
        for child in self.kids(node) {
            match self.classify(child) {
                Kind::Skip => {}
                Kind::Abs(fixed) => self.pend.push(Pending {
                    node: child,
                    x,
                    y: cursor + pending.max(0.0),
                    fixed,
                    layer: self.layer,
                }),
                Kind::Inline => run.push(child),
                Kind::Block(cs) => {
                    if !run.is_empty() {
                        let h = self.inline_run(&run, node, s, x, cursor + pending, w);
                        if h > 0.0 {
                            cursor += pending + h;
                            pending = 0.0;
                        }
                        run.clear();
                    }
                    let mt = cs.margin[TOP].or_zero(w);
                    let mb = cs.margin[BOTTOM].or_zero(w);
                    let top = cursor + collapse(pending, mt);
                    let h = if cs.display == Display::TableRow {
                        self.table_row(child, x, top, w)
                    } else {
                        self.block(child, x, top, w)
                    };
                    cursor = top + h;
                    pending = mb;
                }
            }
        }
        if !run.is_empty() {
            let h = self.inline_run(&run, node, s, x, cursor + pending, w);
            if h > 0.0 {
                cursor += pending + h;
                pending = 0.0;
            }
        }
        cursor += pending.max(0.0);
        cursor - y
    }

    // ------------------------------------------------------------ inline

    fn collect(
        &mut self,
        node: NodeId,
        container: NodeId,
        link: Option<u32>,
        avail: f32,
        out: &mut Vec<Piece<'a>>,
    ) {
        let doc: &'a Document = self.doc;
        match doc.data(node) {
            NodeData::Text(t) => {
                let Some(parent) = doc.parent(node) else {
                    return;
                };
                let Some(s) = self.style(parent) else { return };
                if s.display != Display::None {
                    out.push(Piece::Text {
                        text: t,
                        s,
                        link,
                        bg: parent != container,
                    });
                }
            }
            NodeData::Element(e) => {
                let Some(s) = self.style(node) else { return };
                if s.display == Display::None {
                    return;
                }
                if s.is_out_of_flow() {
                    self.pend.push(Pending {
                        node,
                        x: self.static_pos.0,
                        y: self.static_pos.1,
                        fixed: s.position == Position::Fixed,
                        layer: self.layer,
                    });
                    return;
                }
                if s.display == Display::Contents {
                    for c in doc.children(node) {
                        self.collect(c, container, link, avail, out);
                    }
                    return;
                }
                match &*e.tag {
                    "br" => {
                        out.push(Piece::Break);
                        return;
                    }
                    "input" | "textarea" | "select" => {
                        if let Some(a) = self.control(node, e, s) {
                            out.push(Piece::Atomic { a, link });
                        }
                        return;
                    }
                    _ => {}
                }
                if self.is_replaced(node) {
                    let (w, h) = self.replaced_size(node, s, avail, self.cb_h, Force::default());
                    if w < 0.5 && h < 0.5 && &*e.tag == "img" {
                        if let Some(alt) = e.attr("alt").filter(|a| !is_blank(a)) {
                            out.push(Piece::Text {
                                text: alt,
                                s,
                                link,
                                bg: false,
                            });
                        }
                        return;
                    }
                    let a = self.atomic_block(node, s, avail);
                    out.push(Piece::Atomic { a, link });
                    return;
                }
                if s.display != Display::Inline {
                    let a = self.atomic_block(node, s, avail);
                    out.push(Piece::Atomic { a, link });
                    return;
                }
                let link = if &*e.tag == "a" {
                    match e.attr("href") {
                        Some(h) if !h.trim().is_empty() => {
                            self.hrefs.push(h.trim().into());
                            Some((self.hrefs.len() - 1) as u32)
                        }
                        _ => link,
                    }
                } else {
                    link
                };
                let edge = |side: usize| {
                    s.margin[side].or_zero(avail)
                        + s.border_width[side]
                        + s.padding[side].or_zero(avail)
                };
                let (start, end) = (edge(LEFT), edge(RIGHT));
                if start > 0.0 {
                    out.push(Piece::Gap(start));
                }
                for c in doc.children(node) {
                    self.collect(c, container, link, avail, out);
                }
                if end > 0.0 {
                    out.push(Piece::Gap(end));
                }
            }
            _ => {}
        }
    }

    fn inline_run(
        &mut self,
        run: &[NodeId],
        container: NodeId,
        cs: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        self.static_pos = (x, y);
        let mut pieces = Vec::new();
        for &n in run {
            self.collect(n, container, None, w, &mut pieces);
        }
        let only_blank = pieces.iter().all(|p| match p {
            Piece::Text { text, s, .. } => s.white_space.collapses_spaces() && is_blank(text),
            _ => false,
        });
        if only_blank {
            return 0.0;
        }

        let mut atomics: Vec<Atomic> = Vec::new();
        Stats::bump(&self.stats.lines);
        let mut done = break_lines(self.m, &pieces, w, cs, &mut atomics);
        // `text-wrap: balance`: a menor largura que mantém o número de
        // linhas (o Chrome só equilibra blocos de até 6 linhas).
        if cs.text_balance && (2..=6).contains(&done.len()) && w > 0.0 {
            let n = done.len();
            let widest = done
                .iter()
                .map(|l| l.last().map_or(0.0, |f| f.x + f.w))
                .fold(0.0f32, f32::max);
            let (mut lo, mut hi) = (widest / n as f32, widest);
            for _ in 0..12 {
                if hi - lo < 0.5 {
                    break;
                }
                let mid = (lo + hi) / 2.0;
                let mut scratch = Vec::new();
                Stats::bump(&self.stats.lines);
                if break_lines(self.m, &pieces, mid, cs, &mut scratch).len() <= n {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            if hi < widest {
                atomics.clear();
                done = break_lines(self.m, &pieces, hi, cs, &mut atomics);
            }
        }
        let mut cy = y;
        for line in &done {
            cy += self.emit_line(line, &atomics, cs, x, cy, w);
        }
        cy - y
    }

    fn emit_line(
        &mut self,
        frags: &[Frag<'a>],
        atomics: &[Atomic],
        cs: &ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let (strut_above, strut_h) = self.line_box(cs);
        let mut above = strut_above;
        let mut below = strut_h - strut_above;
        for f in frags {
            match &f.kind {
                FragKind::Text { s, .. } => {
                    let (a, h) = self.line_box(s);
                    above = above.max(a);
                    below = below.max(h - a);
                }
                FragKind::Atomic { idx, .. } => above = above.max(atomics[*idx].h),
            }
        }
        let baseline = y + above;
        let line_h = above + below;
        let line_w = frags.last().map_or(0.0, |f| f.x + f.w);
        let off = match cs.text_align {
            TextAlign::Left => 0.0,
            TextAlign::Center | TextAlign::BlockCenter => ((w - line_w) / 2.0).max(0.0),
            TextAlign::Right => (w - line_w).max(0.0),
        };
        for f in frags {
            let fx = x + off + f.x;
            match &f.kind {
                FragKind::Text { text, s, link, bg } => {
                    if s.visible {
                        if *bg && !s.background.is_transparent() {
                            self.push(DisplayItem::Rect {
                                rect: Rect::new(fx, y, f.w, line_h),
                                color: s.background,
                            });
                        }
                        let font = s.font();
                        // `opacity` de elementos inline (sem caixa própria).
                        let fade = if s.display == Display::Inline {
                            s.opacity
                        } else {
                            1.0
                        };
                        if let Some(shadows) = &s.text_shadow {
                            for sh in shadows.iter().rev() {
                                self.text_shadow(fx, baseline, text, font, sh, fade);
                            }
                        }
                        self.push(DisplayItem::Text {
                            x: fx,
                            baseline,
                            text: text.as_str().into(),
                            font,
                            color: s.color.fade(fade),
                        });
                        let thick = (s.font_size / 14.0).max(1.0);
                        if s.decoration & UNDERLINE != 0 {
                            let uy = baseline + (s.font_size * 0.12).max(1.0);
                            self.push(DisplayItem::Rect {
                                rect: Rect::new(fx, uy, f.w, thick),
                                color: s.color,
                            });
                        }
                        if s.decoration & LINE_THROUGH != 0 {
                            let ly = baseline - s.font_size * 0.3;
                            self.push(DisplayItem::Rect {
                                rect: Rect::new(fx, ly, f.w, thick),
                                color: s.color,
                            });
                        }
                    }
                    if let Some(l) = link {
                        let href = self.hrefs[*l as usize].clone();
                        self.links.push(LinkArea {
                            rect: Rect::new(fx, y, f.w, line_h),
                            href,
                        });
                    }
                }
                FragKind::Atomic { idx, link } => {
                    let a = atomics[*idx];
                    let (dx, dy) = (fx, baseline - a.h);
                    self.shift(a.from, Some(a.to), dx, dy);
                    if let Some(l) = link {
                        let href = self.hrefs[*l as usize].clone();
                        self.links.push(LinkArea {
                            rect: Rect::new(dx, dy, a.w, a.h),
                            href,
                        });
                    }
                }
            }
        }
        line_h
    }

    /// Uma sombra de `text-shadow`: cópia deslocada do texto, desfocada numa
    /// camada própria quando há `blur`.
    fn text_shadow(
        &mut self,
        x: f32,
        baseline: f32,
        text: &str,
        font: FontSpec,
        sh: &Shadow,
        fade: f32,
    ) {
        let color = sh.color.fade(fade);
        if color.is_transparent() {
            return;
        }
        let saved = self.layer;
        if sh.blur >= 0.5 {
            let mut l = Layer::new(Rect::default());
            l.filters.push(Filter::Blur(sh.blur / 2.0));
            self.open_layer(l);
        }
        self.push(DisplayItem::Text {
            x: x + sh.x,
            baseline: baseline + sh.y,
            text: text.into(),
            font,
            color,
        });
        self.layer = saved;
    }

    /// Diagrama `node` como bloco inline, na origem.
    fn atomic_block(&mut self, node: NodeId, s: &ComputedStyle, avail: f32) -> Atomic {
        let from = self.mark();
        let mt = s.margin[TOP].or_zero(avail);
        let mb = s.margin[BOTTOM].or_zero(avail);
        let hz = self.horizontal(s, avail);
        let w = if self.is_replaced(node) {
            let (cw, _) = self.replaced_size(node, s, avail, self.cb_h, Force::default());
            hz.ml + hz.mr + hz.bp() + cw
        } else if matches!(s.width, Len::Auto | Len::Fit) {
            self.max_content(node).min(avail)
        } else {
            hz.ml + hz.mr + hz.bp() + hz.w
        };
        let h = self.block(node, 0.0, mt, w);
        Atomic {
            w,
            h: mt + h + mb,
            from,
            to: self.mark(),
        }
    }

    // ------------------------------------------------- elementos substituídos

    fn is_replaced(&self, node: NodeId) -> bool {
        matches!(
            self.doc.tag(node),
            Some("img" | "svg" | "video" | "iframe" | "canvas" | "embed" | "object")
        )
    }

    /// Tamanho intrínseco (largura, altura, proporção) de um substituído.
    fn intrinsic(&self, node: NodeId) -> (Option<f32>, Option<f32>, Option<f32>) {
        let Some(e) = self.doc.element(node) else {
            return (None, None, None);
        };
        let attr = |n: &str| {
            e.attr(n)
                .map(str::trim)
                .filter(|v| !v.ends_with('%'))
                .and_then(|v| v.trim_end_matches("px").parse::<f32>().ok())
                .filter(|v| *v > 0.0)
        };
        let (w, h) = (attr("width"), attr("height"));
        match &*e.tag {
            "img" => {
                if let Some(p) = img_key(e).and_then(|k| self.images.get(k)) {
                    let ratio = p.width / p.height.max(1e-3);
                    return match (w, h) {
                        (Some(w), Some(h)) => (Some(w), Some(h), Some(w / h)),
                        (Some(w), None) => (Some(w), Some(w / ratio), Some(ratio)),
                        (None, Some(h)) => (Some(h * ratio), Some(h), Some(ratio)),
                        (None, None) => (Some(p.width), Some(p.height), Some(ratio)),
                    };
                }
                let ratio = w.zip(h).map(|(w, h)| w / h);
                (w, h, ratio)
            }
            "svg" => {
                let vb: Vec<f32> = e
                    .attr("viewBox")
                    .or_else(|| e.attr("viewbox"))
                    .map(|v| {
                        v.split(|c: char| c.is_ascii_whitespace() || c == ',')
                            .filter_map(|n| n.parse().ok())
                            .collect()
                    })
                    .unwrap_or_default();
                let ratio = if vb.len() == 4 && vb[3] > 0.0 {
                    Some(vb[2] / vb[3])
                } else {
                    w.zip(h).map(|(w, h)| w / h)
                };
                match (w, h, ratio) {
                    (Some(w), None, Some(r)) => (Some(w), Some(w / r), ratio),
                    (None, Some(h), Some(r)) => (Some(h * r), Some(h), ratio),
                    (None, None, None) => (Some(300.0), Some(150.0), Some(2.0)),
                    _ => (w, h, ratio),
                }
            }
            _ => (
                Some(w.unwrap_or(300.0)),
                Some(h.unwrap_or(150.0)),
                Some(w.unwrap_or(300.0) / h.unwrap_or(150.0)),
            ),
        }
    }

    /// Tamanho da content box de um substituído.
    fn replaced_size(
        &self,
        node: NodeId,
        s: &ComputedStyle,
        cb_w: f32,
        cb_h: Option<f32>,
        force: Force,
    ) -> (f32, f32) {
        let bp = s.border_width[LEFT]
            + s.border_width[RIGHT]
            + s.padding[LEFT].or_zero(cb_w)
            + s.padding[RIGHT].or_zero(cb_w);
        let vbp = s.border_width[TOP]
            + s.border_width[BOTTOM]
            + s.padding[TOP].or_zero(cb_w)
            + s.padding[BOTTOM].or_zero(cb_w);
        let cw = |v: f32| if s.border_box { (v - bp).max(0.0) } else { v };
        let chh = |v: f32| if s.border_box { (v - vbp).max(0.0) } else { v };
        let (iw, ih, ir) = self.intrinsic(node);
        let ratio = s.aspect_ratio.or(ir);
        let w_css = force
            .w
            .map(|w| (w - bp).max(0.0))
            .or_else(|| s.width.resolve(cb_w).map(cw));
        let h_css = force
            .h
            .map(|h| (h - vbp).max(0.0))
            .or_else(|| resolve_h(s.height, cb_h).map(chh));
        let (mut w, mut h) = match (w_css, h_css) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, ratio.map(|r| w / r).or(ih).unwrap_or(0.0)),
            (None, Some(h)) => (ratio.map(|r| h * r).or(iw).unwrap_or(0.0), h),
            (None, None) => match (iw, ih) {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) => (w, ratio.map(|r| w / r).unwrap_or(0.0)),
                (None, Some(h)) => (ratio.map(|r| h * r).unwrap_or(0.0), h),
                (None, None) => (0.0, 0.0),
            },
        };
        if force.w.is_none() {
            if let Some(mx) = s.max_width.resolve(cb_w).map(cw) {
                if w > mx {
                    if h_css.is_none() {
                        if let Some(r) = ratio {
                            h = mx / r;
                        }
                    }
                    w = mx;
                }
            }
            if let Some(mn) = s.min_width.resolve(cb_w).map(cw) {
                w = w.max(mn);
            }
        }
        if force.h.is_none() {
            if let Some(mx) = resolve_h(s.max_height, cb_h).map(chh) {
                if h > mx {
                    if w_css.is_none() {
                        if let Some(r) = ratio {
                            w = mx * r;
                        }
                    }
                    h = mx;
                }
            }
        }
        (w.max(0.0), h.max(0.0))
    }

    fn paint_replaced(&mut self, node: NodeId, s: &ComputedStyle, content: Rect, border: Rect) {
        if content.w < 0.5 || content.h < 0.5 {
            return;
        }
        let radius = s.radius_px(border.w, border.h);
        let Some(e) = self.doc.element(node) else {
            return;
        };
        match &*e.tag {
            "img" => {
                let Some(pic) = img_key(e).and_then(|k| self.images.get(k)) else {
                    return;
                };
                let (iw, ih) = (pic.width.max(1e-3), pic.height.max(1e-3));
                let dest = match s.object_fit {
                    ObjectFit::Fill => content,
                    fit => {
                        let k = match fit {
                            ObjectFit::Cover => (content.w / iw).max(content.h / ih),
                            ObjectFit::Contain => (content.w / iw).min(content.h / ih),
                            _ => 1.0,
                        };
                        let (w, h) = (iw * k, ih * k);
                        Rect::new(
                            content.x + (content.w - w) / 2.0,
                            content.y + (content.h - h) / 2.0,
                            w,
                            h,
                        )
                    }
                };
                let image = pic.image.clone();
                self.push(DisplayItem::Image {
                    rect: dest,
                    clip: content,
                    radius,
                    image,
                    alpha: 1.0,
                });
            }
            "svg" => {
                // Rasterizado a 2x para ficar nítido em telas de alta densidade.
                let (pw, ph) = (
                    (content.w * 2.0).ceil() as u32,
                    (content.h * 2.0).ceil() as u32,
                );
                if pw > 4096 || ph > 4096 {
                    return;
                }
                let c = s.color;
                let key = (node, pw, ph, u32::from_be_bytes([c.r, c.g, c.b, c.a]));
                let doc = self.doc;
                let t = std::time::Instant::now();
                let image = self
                    .svg_cache
                    .entry(key)
                    .or_insert_with(|| Arc::new(rush_svg::rasterize(doc, node, pw, ph, c)))
                    .clone();
                self.stats
                    .svg_us
                    .set(self.stats.svg_us.get() + t.elapsed().as_micros() as u32);
                self.push(DisplayItem::Image {
                    rect: content,
                    clip: content,
                    radius,
                    image,
                    alpha: 1.0,
                });
            }
            _ => {}
        }
    }

    /// Controles de formulário desenhados de forma estática (ainda sem interação).
    fn control(&mut self, node: NodeId, e: &ElementData, s: &ComputedStyle) -> Option<Atomic> {
        let from = self.mark();
        let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
        let font = s.font();
        let char_w = self.m.advance("0", &font);
        let mut placeholder = false;
        let (label, content_w, rows): (String, f32, f32) = match &*e.tag {
            "input" => match ty.as_str() {
                "hidden" | "image" | "file" => return None,
                "checkbox" | "radio" => {
                    let size = 13.0;
                    let rect = Rect::new(1.0, 1.0, size, size);
                    let radius = if ty == "radio" { size / 2.0 } else { 3.0 };
                    self.push(DisplayItem::RoundRect {
                        rect,
                        radius,
                        color: Color::rgb(0x76, 0x76, 0x80),
                    });
                    self.push(DisplayItem::RoundRect {
                        rect: rect.inset(1.0),
                        radius: radius - 1.0,
                        color: Color::WHITE,
                    });
                    if e.attr("checked").is_some() {
                        self.push(DisplayItem::RoundRect {
                            rect: rect.inset(3.0),
                            radius: (radius - 3.0).max(1.0),
                            color: Color::rgb(0x25, 0x63, 0xeb),
                        });
                    }
                    return Some(Atomic {
                        w: size + 4.0,
                        h: size + 2.0,
                        from,
                        to: self.mark(),
                    });
                }
                "submit" | "button" | "reset" => {
                    let default = match ty.as_str() {
                        "submit" => "Enviar",
                        "reset" => "Redefinir",
                        _ => "",
                    };
                    let v = e.attr("value").unwrap_or(default).to_string();
                    let w = self.m.advance(&v, &font);
                    (v, w, 1.0)
                }
                _ => {
                    let v = match e.attr("value").filter(|v| !v.is_empty()) {
                        Some(v) if ty == "password" => "•".repeat(v.chars().count()),
                        Some(v) => v.to_string(),
                        None => {
                            placeholder = true;
                            e.attr("placeholder").unwrap_or("").to_string()
                        }
                    };
                    let size = e
                        .attr("size")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(20.0);
                    (v, size * char_w, 1.0)
                }
            },
            "textarea" => {
                let cols = e
                    .attr("cols")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(20.0);
                let rows = e
                    .attr("rows")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(2.0);
                let text = self.doc.text_content(node);
                let first = text.lines().next().unwrap_or("").to_string();
                (first, cols * char_w, rows)
            }
            _ => {
                // select: opção marcada ou a primeira.
                let doc = self.doc;
                let opts: Vec<NodeId> = doc
                    .descendants(node)
                    .filter(|&n| doc.is_tag(n, "option"))
                    .collect();
                let chosen = opts
                    .iter()
                    .copied()
                    .find(|&o| {
                        doc.element(o)
                            .is_some_and(|el| el.attr("selected").is_some())
                    })
                    .or(opts.first().copied());
                let label = chosen
                    .map(|o| doc.text_content(o).trim().to_string())
                    .unwrap_or_default();
                let widest = opts
                    .iter()
                    .map(|&o| self.m.advance(doc.text_content(o).trim(), &font))
                    .fold(0.0f32, f32::max);
                (format!("{label}  ▾"), widest + char_w * 3.0, 1.0)
            }
        };
        let hz = self.horizontal(s, content_w);
        let inner_w = match s.width {
            Len::Px(_) => hz.w,
            _ => content_w,
        };
        let lh = self.line_h(s);
        let pt = s.padding[TOP].or_zero(0.0);
        let pb = s.padding[BOTTOM].or_zero(0.0);
        let bt = s.border_width[TOP];
        let bb = s.border_width[BOTTOM];
        let w = hz.bl + hz.pl + inner_w + hz.pr + hz.br;
        let h = bt + pt + lh * rows + pb + bb;
        let rect = Rect::new(0.0, 0.0, w, h);
        let radius = s.radius_px(w, h);
        let (outer_sh, inset_sh) = shadow_items(s, rect, radius);
        for d in outer_sh {
            self.push(d);
        }
        if !s.background.is_transparent() {
            self.push(if radius > 0.0 {
                DisplayItem::RoundRect {
                    rect,
                    radius,
                    color: s.background,
                }
            } else {
                DisplayItem::Rect {
                    rect,
                    color: s.background,
                }
            });
        }
        for d in inset_sh {
            self.push(d);
        }
        if s.has_border() {
            self.push(DisplayItem::Border {
                rect,
                widths: s.border_width,
                colors: s.border_colors(),
            });
        }
        if !label.is_empty() {
            let (base, _) = self.line_box(s);
            let color = if placeholder {
                Color::rgb(0x75, 0x75, 0x80)
            } else {
                s.color
            };
            let tx = if &*e.tag == "input" && matches!(ty.as_str(), "submit" | "button" | "reset") {
                (w - self.m.advance(&label, &font)) / 2.0
            } else {
                hz.bl + hz.pl
            };
            self.push(DisplayItem::Text {
                x: tx,
                baseline: bt + pt + base,
                text: label.into(),
                font,
                color,
            });
        }
        Some(Atomic {
            w,
            h,
            from,
            to: self.mark(),
        })
    }

    // ------------------------------------------------------- intrinsic size

    /// Largura max-content aproximada (margin box) de um nó.
    fn max_content(&self, node: NodeId) -> f32 {
        if let Some(v) = self.max_cache.borrow().get(&node) {
            return *v;
        }
        let v = self.content_width(node, false);
        self.max_cache.borrow_mut().insert(node, v);
        v
    }

    /// Largura min-content aproximada (a maior palavra / item indivisível).
    fn min_content(&self, node: NodeId) -> f32 {
        if let Some(v) = self.min_cache.borrow().get(&node) {
            return *v;
        }
        let v = self.content_width(node, true);
        self.min_cache.borrow_mut().insert(node, v);
        v
    }

    fn content_width(&self, node: NodeId, min: bool) -> f32 {
        Stats::bump(&self.stats.intrinsic);
        let doc = self.doc;
        match doc.data(node) {
            NodeData::Text(t) => {
                let Some(s) = doc.parent(node).and_then(|p| self.style(p)) else {
                    return 0.0;
                };
                let font = s.font();
                let text = transform(t, s.text_transform);
                if min && s.white_space.wraps() {
                    return text
                        .split_ascii_whitespace()
                        .map(|w| self.m.advance(w, &font))
                        .fold(0.0, f32::max);
                }
                if s.white_space.keeps_newlines() {
                    text.lines()
                        .map(|l| self.m.advance(l, &font))
                        .fold(0.0, f32::max)
                } else {
                    let collapsed: String =
                        text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
                    let lead = if text.starts_with(|c: char| c.is_ascii_whitespace())
                        && !collapsed.is_empty()
                    {
                        1.0
                    } else {
                        0.0
                    };
                    self.m.advance(&collapsed, &font) + lead * self.m.advance(" ", &font)
                }
            }
            NodeData::Element(e) => {
                let Some(s) = self.style(node) else {
                    return 0.0;
                };
                if s.display == Display::None {
                    return 0.0;
                }
                let margins = s.margin[LEFT].or_zero(0.0) + s.margin[RIGHT].or_zero(0.0);
                let bp = s.border_width[LEFT]
                    + s.border_width[RIGHT]
                    + s.padding[LEFT].or_zero(0.0)
                    + s.padding[RIGHT].or_zero(0.0);
                if let Len::Px(w) = s.width {
                    let mut w = if s.border_box { w.max(bp) } else { w + bp };
                    if let Len::Px(mx) = s.max_width {
                        w = w.min(if s.border_box { mx } else { mx + bp });
                    }
                    return margins + w;
                }
                if self.is_replaced(node) {
                    if min && matches!(s.width, Len::Pct(_) | Len::Calc(..)) {
                        return margins + bp;
                    }
                    let (iw, _, r) = self.intrinsic(node);
                    let w = match (iw, resolve_h(s.height, None), r) {
                        (_, Some(h), Some(r)) => h * r,
                        (Some(w), ..) => w,
                        _ => 0.0,
                    };
                    let w = match s.max_width {
                        Len::Px(mx) => w.min(mx),
                        _ => w,
                    };
                    return margins + bp + w;
                }
                if &*e.tag == "br" {
                    return 0.0;
                }
                let row = s.display.is_flex() && !s.flex_column;
                let grid_cols = if s.display.is_grid() {
                    s.grid_cols
                        .as_ref()
                        .map_or(1, |g| if g.auto_repeat { 1 } else { g.tracks.len() })
                } else {
                    0
                };
                let mut inline_sum = 0.0f32;
                let mut best = 0.0f32;
                let mut count = 0usize;
                for c in self.kids(node) {
                    if self.style(c).is_some_and(|cs| cs.is_out_of_flow()) {
                        continue;
                    }
                    let cw = self.content_width_cached(c, min);
                    let block = match doc.data(c) {
                        NodeData::Element(_) => {
                            self.style(c).is_some_and(|cs| cs.display.is_block_level())
                        }
                        _ => false,
                    };
                    if doc.is_tag(c, "br") {
                        best = best.max(inline_sum);
                        inline_sum = 0.0;
                    } else if grid_cols > 0 {
                        best = best.max(cw);
                        count += 1;
                    } else if row {
                        if min && s.flex_wrap {
                            best = best.max(cw);
                        } else {
                            if cw > 0.0 && count > 0 {
                                inline_sum += s.col_gap;
                            }
                            inline_sum += cw;
                            count += 1;
                        }
                    } else if block {
                        best = best.max(inline_sum).max(cw);
                        inline_sum = 0.0;
                    } else if min {
                        // Conteúdo inline quebra entre palavras: conta a maior.
                        best = best.max(cw);
                    } else {
                        inline_sum += cw;
                    }
                }
                if grid_cols > 0 {
                    let n = grid_cols.min(count.max(1));
                    inline_sum = best * n as f32 + s.col_gap * (n.saturating_sub(1)) as f32;
                }
                let mut w = best.max(inline_sum);
                if let Len::Px(mx) = s.max_width {
                    w = w.min(if s.border_box { (mx - bp).max(0.0) } else { mx });
                }
                margins + bp + w
            }
            _ => 0.0,
        }
    }

    fn content_width_cached(&self, node: NodeId, min: bool) -> f32 {
        if min {
            self.min_content(node)
        } else {
            self.max_content(node)
        }
    }

    // --------------------------------------------------------------- flex

    /// Itens de um contêiner flex/grid, na ordem de `order`. Absolutos ficam
    /// pendentes com a posição estática no início do conteúdo.
    fn flex_children(&mut self, node: NodeId, x: f32, y: f32) -> Vec<FItem<'a>> {
        let doc = self.doc;
        let mut out: Vec<FItem<'a>> = Vec::new();
        let mut run: Vec<NodeId> = Vec::new();
        let flush = |run: &mut Vec<NodeId>, out: &mut Vec<FItem<'a>>| {
            let text = run.iter().any(|&n| match doc.data(n) {
                NodeData::Text(t) => !is_blank(t),
                _ => true,
            });
            if text {
                out.push(FItem {
                    node: run[0],
                    s: None,
                    run: std::mem::take(run),
                });
            } else {
                run.clear();
            }
        };
        for c in self.kids(node) {
            match doc.data(c) {
                NodeData::Text(_) => run.push(c),
                NodeData::Element(_) => {
                    let Some(cs) = self.style(c) else { continue };
                    if cs.display == Display::None {
                        continue;
                    }
                    if cs.is_out_of_flow() {
                        self.pend.push(Pending {
                            node: c,
                            x,
                            y,
                            fixed: cs.position == Position::Fixed,
                            layer: self.layer,
                        });
                        continue;
                    }
                    flush(&mut run, &mut out);
                    out.push(FItem {
                        node: c,
                        s: Some(cs),
                        run: Vec::new(),
                    });
                }
                _ => {}
            }
        }
        flush(&mut run, &mut out);
        out.sort_by_key(|i| i.s.map_or(0, |s| s.order));
        out
    }

    fn flex(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let items = self.flex_children(node, x, y);
        if items.is_empty() {
            return hd.clamp(hd.def.unwrap_or(0.0));
        }
        if s.flex_column {
            self.flex_col(node, s, &items, x, y, w, hd)
        } else {
            self.flex_row(node, s, &items, x, y, w, hd)
        }
    }

    /// Medidas no eixo principal de um item de uma linha flex de largura `w`.
    fn flex_sizes(&self, it: &FItem<'a>, cs: &ComputedStyle, w: f32) -> Flex {
        let Some(s) = it.s else {
            let base: f32 = it.run.iter().map(|&n| self.max_content(n)).sum();
            let min = it
                .run
                .iter()
                .map(|&n| self.min_content(n))
                .fold(0.0, f32::max);
            return Flex {
                m: [0.0; 4],
                auto: [false; 4],
                base,
                min,
                max: f32::INFINITY,
                hypo: base.max(min),
                main: base,
                grow: 0.0,
                shrink: 1.0,
                frozen: false,
                align: cs.align_items,
                h_auto: true,
            };
        };
        let m = [
            s.margin[TOP].or_zero(w),
            s.margin[RIGHT].or_zero(w),
            s.margin[BOTTOM].or_zero(w),
            s.margin[LEFT].or_zero(w),
        ];
        let auto = [
            s.margin[TOP].is_auto(),
            s.margin[RIGHT].is_auto(),
            s.margin[BOTTOM].is_auto(),
            s.margin[LEFT].is_auto(),
        ];
        let bp = s.border_width[LEFT]
            + s.border_width[RIGHT]
            + s.padding[LEFT].or_zero(w)
            + s.padding[RIGHT].or_zero(w);
        let to_b = |v: f32| if s.border_box { v.max(bp) } else { v + bp };
        let content = || (self.max_content(it.node) - m[LEFT] - m[RIGHT]).max(bp);
        let spec_w = match s.width {
            Len::Auto | Len::Fit => None,
            l => l.resolve(w).map(to_b),
        };
        let base = match s.flex_basis {
            Len::Auto | Len::Fit => spec_w.unwrap_or_else(content),
            l => l.resolve(w).map(to_b).unwrap_or_else(content),
        };
        let max = match s.max_width {
            Len::Auto | Len::Fit => f32::INFINITY,
            l => l.resolve(w).map(to_b).unwrap_or(f32::INFINITY),
        };
        let min = match s.min_width {
            Len::Auto => {
                if s.clips() {
                    bp
                } else {
                    let mc = (self.min_content(it.node) - m[LEFT] - m[RIGHT]).max(bp);
                    spec_w.map_or(mc, |sw| mc.min(sw)).min(max)
                }
            }
            Len::Fit => content(),
            l => l.resolve(w).map(to_b).unwrap_or(0.0),
        };
        Flex {
            m,
            auto,
            base,
            min,
            max,
            hypo: base.min(max).max(min),
            main: base,
            grow: s.flex_grow,
            shrink: s.flex_shrink,
            frozen: false,
            align: s.align_self.unwrap_or(cs.align_items),
            h_auto: s.height.is_auto() && s.aspect_ratio.is_none(),
        }
    }

    /// Diagrama um item flex/grid com largura (border box) `w` em (x, y).
    #[allow(clippy::too_many_arguments)]
    fn place_item(
        &mut self,
        it: &FItem<'a>,
        container: NodeId,
        cs: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        cb_w: f32,
        force_h: Option<f32>,
    ) -> f32 {
        match it.s {
            None => self.inline_run(&it.run, container, cs, x, y, w),
            Some(_) => self.block_ex(
                it.node,
                x,
                y,
                cb_w,
                Force {
                    w: Some(w),
                    h: force_h,
                },
            ),
        }
    }

    /// Vale a pena diagramar de novo um item esticado? Só se a altura nova
    /// mudar algo visível: fundo, borda, alinhamento interno ou filhos que
    /// dependem da altura.
    fn needs_relayout(&self, node: NodeId) -> bool {
        let Some(s) = self.style(node) else {
            return false;
        };
        if !s.background.is_transparent()
            || s.bg_layers.is_some()
            || s.has_border()
            || s.box_shadow.is_some()
            || s.has_filter()
            || s.has_transform()
            || s.display.is_flex()
            || s.display.is_grid()
            || s.clips()
        {
            return true;
        }
        self.kids(node).iter().any(|&c| {
            self.style(c).is_some_and(|cs| {
                matches!(cs.height, Len::Pct(_) | Len::Calc(..))
                    || (cs.is_out_of_flow() && !cs.inset[BOTTOM].is_auto())
            })
        })
    }

    /// Reposiciona (ou diagrama de novo) os itens de uma linha já emitidos.
    fn reflow(&mut self, placed: &[Placed], acts: &[Act]) {
        if acts.iter().all(|a| *a == Act::Shift(0.0, 0.0)) {
            return;
        }
        let Some(first) = placed.first() else { return };
        let start = first.from;
        if acts.iter().all(|a| matches!(a, Act::Shift(..))) {
            for (p, a) in placed.iter().zip(acts) {
                if let Act::Shift(dx, dy) = *a {
                    self.shift(p.from, Some(p.to), dx, dy);
                }
            }
            return;
        }
        let mut items = self.items.split_off(start.items).into_iter();
        let mut links = self.links.split_off(start.links).into_iter();
        let mut pend = self
            .pend
            .split_off(start.pend.min(self.pend.len()))
            .into_iter();
        for (p, a) in placed.iter().zip(acts) {
            let ni = p.to.items - p.from.items;
            let nl = p.to.links - p.from.links;
            let np = p.to.pend.saturating_sub(p.from.pend);
            match *a {
                Act::Shift(dx, dy) => {
                    self.shift_layers(p.from, p.to, dx, dy);
                    for mut it in items.by_ref().take(ni) {
                        it.translate(dx, dy);
                        self.items.push(it);
                    }
                    for mut l in links.by_ref().take(nl) {
                        l.rect = l.rect.translate(dx, dy);
                        self.links.push(l);
                    }
                    for mut q in pend.by_ref().take(np) {
                        q.x += dx;
                        q.y += dy;
                        self.pend.push(q);
                    }
                }
                Act::Relayout { y, h } => {
                    Stats::bump(&self.stats.relayouts);
                    items.by_ref().take(ni).for_each(drop);
                    links.by_ref().take(nl).for_each(drop);
                    pend.by_ref().take(np).for_each(drop);
                    self.block_ex(
                        p.node,
                        p.x,
                        y,
                        p.cb_w,
                        Force {
                            w: Some(p.w),
                            h: Some(h),
                        },
                    );
                }
            }
        }
        self.items.extend(items);
        self.links.extend(links);
        self.pend.extend(pend);
    }

    #[allow(clippy::too_many_arguments)]
    fn flex_row(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        items: &[FItem<'a>],
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let gap = s.col_gap;
        let mut fs: Vec<Flex> = items.iter().map(|it| self.flex_sizes(it, s, w)).collect();

        // Linhas (uma só, sem wrap).
        let mut lines: Vec<std::ops::Range<usize>> = Vec::new();
        let mut start = 0;
        let mut used = 0.0;
        for (i, f) in fs.iter().enumerate() {
            let outer = f.hypo + f.m[LEFT] + f.m[RIGHT];
            let add = if i > start { gap + outer } else { outer };
            if s.flex_wrap && i > start && used + add > w + 0.01 {
                lines.push(start..i);
                start = i;
                used = outer;
            } else {
                used += add;
            }
        }
        lines.push(start..items.len());

        let justify_kw = if s.flex_reverse {
            match s.justify {
                Justify::Start => Justify::End,
                Justify::End => Justify::Start,
                j => j,
            }
        } else {
            s.justify
        };
        let mut cy = y;
        for (li, range) in lines.iter().enumerate() {
            let n = range.len();
            let margins: f32 = fs[range.clone()]
                .iter()
                .map(|f| f.m[LEFT] + f.m[RIGHT])
                .sum();
            let avail = w - margins - gap * n.saturating_sub(1) as f32;
            resolve_flex(&mut fs[range.clone()], avail);
            let free = avail - fs[range.clone()].iter().map(|f| f.main).sum::<f32>();
            let autos = fs[range.clone()]
                .iter()
                .map(|f| f.auto[LEFT] as usize + f.auto[RIGHT] as usize)
                .sum::<usize>();
            let (off, between, auto_each) = if autos > 0 && free > 0.0 {
                (0.0, 0.0, free / autos as f32)
            } else {
                let (o, b) = justify(justify_kw, free, n);
                (o, b, 0.0)
            };
            let order: Vec<usize> = if s.flex_reverse {
                range.clone().rev().collect()
            } else {
                range.clone().collect()
            };
            let cross_def = if s.flex_wrap { None } else { hd.def };
            let mut placed: Vec<Placed> = Vec::with_capacity(n);
            let mut cx = x + off;
            for (j, &k) in order.iter().enumerate() {
                let f = fs[k];
                if j > 0 {
                    cx += gap + between;
                }
                cx += f.m[LEFT] + if f.auto[LEFT] { auto_each } else { 0.0 };
                let iy = cy + f.m[TOP];
                let stretch_h = cross_def
                    .filter(|_| {
                        items[k].s.is_some()
                            && f.align == Align::Stretch
                            && f.h_auto
                            && !f.auto[TOP]
                            && !f.auto[BOTTOM]
                    })
                    .map(|c| (c - f.m[TOP] - f.m[BOTTOM]).max(0.0));
                let from = self.mark();
                let h = self.place_item(&items[k], node, s, cx, iy, f.main, w, stretch_h);
                placed.push(Placed {
                    node: items[k].node,
                    from,
                    to: self.mark(),
                    x: cx,
                    y: iy,
                    w: f.main,
                    cb_w: w,
                    h,
                    text: items[k].s.is_none(),
                    forced: stretch_h.is_some(),
                });
                cx += f.main + f.m[RIGHT] + if f.auto[RIGHT] { auto_each } else { 0.0 };
            }
            let content: f32 = placed
                .iter()
                .zip(&order)
                .map(|(p, &k)| p.h + fs[k].m[TOP] + fs[k].m[BOTTOM])
                .fold(0.0, f32::max);
            let line_cross = if s.flex_wrap {
                content
            } else {
                hd.def.unwrap_or_else(|| hd.clamp(content))
            };
            let acts: Vec<Act> = placed
                .iter()
                .zip(&order)
                .map(|(p, &k)| {
                    let f = &fs[k];
                    let outer = p.h + f.m[TOP] + f.m[BOTTOM];
                    let free = line_cross - outer;
                    if f.auto[TOP] && f.auto[BOTTOM] {
                        return Act::Shift(0.0, free / 2.0);
                    } else if f.auto[TOP] {
                        return Act::Shift(0.0, free);
                    } else if f.auto[BOTTOM] {
                        return Act::Shift(0.0, 0.0);
                    }
                    match f.align {
                        Align::Stretch
                            if f.h_auto
                                && !p.forced
                                && !p.text
                                && free > 0.5
                                && self.needs_relayout(p.node) =>
                        {
                            Act::Relayout {
                                y: p.y,
                                h: line_cross - f.m[TOP] - f.m[BOTTOM],
                            }
                        }
                        Align::Center => Act::Shift(0.0, free / 2.0),
                        Align::End => Act::Shift(0.0, free),
                        _ => Act::Shift(0.0, 0.0),
                    }
                })
                .collect();
            self.reflow(&placed, &acts);
            cy += line_cross;
            if li + 1 < lines.len() {
                cy += s.row_gap;
            }
        }
        cy - y
    }

    #[allow(clippy::too_many_arguments)]
    fn flex_col(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        items: &[FItem<'a>],
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let gap = s.row_gap;
        let mut placed: Vec<Placed> = Vec::with_capacity(items.len());
        // (crescer, encolher, recorta)
        let mut info: Vec<(f32, f32, bool)> = Vec::with_capacity(items.len());
        let mut cy = y;
        for (k, it) in items.iter().enumerate() {
            if k > 0 {
                cy += gap;
            }
            let Some(cs) = it.s else {
                let from = self.mark();
                let h = self.inline_run(&it.run, node, s, x, cy, w);
                placed.push(Placed {
                    node: it.node,
                    from,
                    to: self.mark(),
                    x,
                    y: cy,
                    w,
                    cb_w: w,
                    h,
                    text: true,
                    forced: false,
                });
                info.push((0.0, 0.0, false));
                cy += h;
                continue;
            };
            let m = [
                cs.margin[TOP].or_zero(w),
                cs.margin[RIGHT].or_zero(w),
                cs.margin[BOTTOM].or_zero(w),
                cs.margin[LEFT].or_zero(w),
            ];
            let (al, ar) = (cs.margin[LEFT].is_auto(), cs.margin[RIGHT].is_auto());
            let align = cs.align_self.unwrap_or(s.align_items);
            let bp = cs.border_width[LEFT]
                + cs.border_width[RIGHT]
                + cs.padding[LEFT].or_zero(w)
                + cs.padding[RIGHT].or_zero(w);
            let to_b = |v: f32| if cs.border_box { v.max(bp) } else { v + bp };
            let room = (w - m[LEFT] - m[RIGHT]).max(0.0);
            let mut bw = match cs.width {
                Len::Auto if align == Align::Stretch && !al && !ar => room,
                Len::Auto | Len::Fit => {
                    let c = if self.is_replaced(it.node) {
                        self.replaced_size(it.node, cs, w, None, Force::default()).0 + bp
                    } else {
                        self.max_content(it.node) - m[LEFT] - m[RIGHT]
                    };
                    c.min(room)
                }
                l => l.resolve(w).map_or(room, to_b),
            };
            if let Some(mx) = cs.max_width.resolve(w) {
                bw = bw.min(to_b(mx));
            }
            if let Some(mn) = cs.min_width.resolve(w) {
                bw = bw.max(to_b(mn));
            }
            let bw = bw.max(0.0);
            let free = room - bw;
            let ox = if al && ar {
                free / 2.0
            } else if al {
                free
            } else if ar {
                0.0
            } else {
                match align {
                    Align::Center => free / 2.0,
                    Align::End => free,
                    _ => 0.0,
                }
            };
            let ix = x + m[LEFT] + ox;
            cy += m[TOP];
            let from = self.mark();
            let h = self.block_ex(
                it.node,
                ix,
                cy,
                w,
                Force {
                    w: Some(bw),
                    h: None,
                },
            );
            placed.push(Placed {
                node: it.node,
                from,
                to: self.mark(),
                x: ix,
                y: cy,
                w: bw,
                cb_w: w,
                h,
                text: false,
                forced: false,
            });
            info.push((cs.flex_grow, cs.flex_shrink, cs.clips()));
            cy += h + m[BOTTOM];
        }
        let total = cy - y;
        let target = hd.def.unwrap_or_else(|| hd.clamp(total));
        let free = target - total;
        let n = placed.len();
        let mut acts = vec![Act::Shift(0.0, 0.0); n];
        let sum_grow: f32 = info.iter().map(|i| i.0).sum();
        if free > 0.5 && sum_grow > 0.0 {
            let mut acc = 0.0;
            for (k, p) in placed.iter().enumerate() {
                let extra = free * info[k].0 / sum_grow;
                acts[k] = if extra > 0.0 && !p.text && self.needs_relayout(p.node) {
                    Act::Relayout {
                        y: p.y + acc,
                        h: p.h + extra,
                    }
                } else {
                    Act::Shift(0.0, acc)
                };
                acc += extra;
            }
        } else if free < -0.5 && hd.def.is_some() {
            let scaled: f32 = placed
                .iter()
                .zip(&info)
                .filter(|(p, i)| i.2 && !p.text)
                .map(|(p, i)| i.1 * p.h)
                .sum();
            if scaled > 0.0 {
                let mut acc = 0.0;
                for (k, p) in placed.iter().enumerate() {
                    let (_, shrink, clips) = info[k];
                    if clips && !p.text && shrink > 0.0 {
                        let cut = (-free * shrink * p.h / scaled).min(p.h);
                        acts[k] = Act::Relayout {
                            y: p.y + acc,
                            h: p.h - cut,
                        };
                        acc -= cut;
                    } else {
                        acts[k] = Act::Shift(0.0, acc);
                    }
                }
            }
        } else if free > 0.5 {
            let (off, between) = justify(s.justify, free, n);
            for (k, a) in acts.iter_mut().enumerate() {
                *a = Act::Shift(0.0, off + between * k as f32);
            }
        }
        self.reflow(&placed, &acts);
        target
    }

    // --------------------------------------------------------------- grid

    fn grid_tracks(&self, s: &ComputedStyle, w: f32) -> Vec<Track> {
        let fr = Track {
            min: None,
            max: TrackMax::Fr(1.0),
        };
        let Some(g) = &s.grid_cols else {
            return vec![fr];
        };
        if !g.auto_repeat {
            return g.tracks.clone();
        }
        let unit: f32 = g
            .tracks
            .iter()
            .map(|t| {
                t.min.unwrap_or(match t.max {
                    TrackMax::Px(p) => p,
                    TrackMax::Pct(p) => w * p / 100.0,
                    _ => 0.0,
                })
            })
            .sum();
        let per = unit + s.col_gap * g.tracks.len() as f32;
        let reps = if per > 0.0 {
            (((w + s.col_gap) / per).floor() as usize).clamp(1, 64)
        } else {
            1
        };
        let mut out = Vec::with_capacity(reps * g.tracks.len());
        for _ in 0..reps {
            out.extend_from_slice(&g.tracks);
        }
        out
    }

    fn grid(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let start = self.mark();
        let (h, rows) = self.grid_pass(node, s, x, y, w, 0.0);
        // `align-content: normal` estica as linhas `auto` até a altura do
        // contêiner (definida, ou o mínimo): refaz com a sobra dividida.
        let target = hd.def.unwrap_or(hd.min);
        if rows > 0 && target > h + 0.5 {
            Stats::bump(&self.stats.grid_redo);
            self.rollback(start);
            let extra = (target - h) / rows as f32;
            return self.grid_pass(node, s, x, y, w, extra).0;
        }
        h
    }

    /// Desfaz tudo o que foi emitido depois de `m`.
    fn rollback(&mut self, m: Mark) {
        self.items.truncate(m.items);
        self.links.truncate(m.links);
        self.pend.truncate(m.pend);
        self.layers.truncate(m.layers);
    }

    /// Uma passada da grade; `extra` é somado à altura de cada linha.
    /// Devolve (altura, número de linhas).
    fn grid_pass(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        extra: f32,
    ) -> (f32, usize) {
        let items = self.flex_children(node, x, y);
        if items.is_empty() {
            return (0.0, 0);
        }
        let tracks = self.grid_tracks(s, w);
        let n = tracks.len().max(1);
        let cg = s.col_gap;

        // Posicionamento automático por linhas.
        let mut cells: Vec<(usize, usize, usize)> = Vec::with_capacity(items.len());
        let (mut r, mut c) = (0usize, 0usize);
        for it in &items {
            let gp = it.s.map(|cs| cs.grid_col).unwrap_or_default();
            let line = |v: i16| -> Option<usize> {
                match v {
                    0 => None,
                    v if v > 0 => Some((v as usize - 1).min(n)),
                    v => Some((n as i32 + 1 + v as i32).clamp(0, n as i32) as usize),
                }
            };
            let start = line(gp.start);
            let end = line(gp.end);
            let span = match (start, end) {
                (Some(a), Some(b)) if b > a => b - a,
                _ => gp.span.max(1) as usize,
            }
            .clamp(1, n);
            if let Some(st) = start {
                let st = st.min(n - span);
                if st < c {
                    r += 1;
                }
                c = st;
            } else if c + span > n {
                r += 1;
                c = 0;
            }
            cells.push((r, c, span));
            c += span;
            if c >= n {
                r += 1;
                c = 0;
            }
        }

        // Larguras das colunas.
        let mut size = vec![0.0f32; n];
        let mut fr_total = 0.0;
        let mut autos = Vec::new();
        for (k, t) in tracks.iter().enumerate() {
            match t.max {
                TrackMax::Px(p) => size[k] = p,
                TrackMax::Pct(p) => size[k] = w * p / 100.0,
                TrackMax::Fr(f) => fr_total += f,
                TrackMax::Auto => {
                    autos.push(k);
                    size[k] = items
                        .iter()
                        .zip(&cells)
                        .filter(|(_, cell)| cell.1 == k && cell.2 == 1)
                        .map(|(it, _)| {
                            if it.s.is_some() {
                                self.max_content(it.node)
                            } else {
                                it.run.iter().map(|&n| self.max_content(n)).sum()
                            }
                        })
                        .fold(0.0, f32::max)
                        .min(w);
                }
            }
            if !matches!(t.max, TrackMax::Fr(_)) {
                size[k] = size[k].max(t.min.unwrap_or(0.0));
            }
        }
        let gaps = cg * (n - 1) as f32;
        let free = w - gaps - size.iter().sum::<f32>();
        if fr_total > 0.0 {
            for (k, t) in tracks.iter().enumerate() {
                if let TrackMax::Fr(f) = t.max {
                    size[k] = (free.max(0.0) * f / fr_total).max(t.min.unwrap_or(0.0));
                }
            }
        } else if free > 0.0 && !autos.is_empty() {
            let each = free / autos.len() as f32;
            for k in autos {
                size[k] += each;
            }
        }
        let col_x: Vec<f32> = (0..n)
            .map(|k| size[..k].iter().sum::<f32>() + cg * k as f32)
            .collect();

        // Linhas da grade.
        let mut cy = y;
        let mut i = 0;
        let rows = cells.last().map_or(0, |c| c.0 + 1);
        for row in 0..rows {
            let mut placed = Vec::new();
            let mut aligns = Vec::new();
            while i < items.len() && cells[i].0 == row {
                let (_, col, span) = cells[i];
                let it = &items[i];
                let cw = size[col..col + span].iter().sum::<f32>() + cg * (span - 1) as f32;
                let ix0 = x + col_x[col];
                let (m, bw, align, h_auto) = match it.s {
                    Some(cs) => {
                        let m = [
                            cs.margin[TOP].or_zero(cw),
                            cs.margin[RIGHT].or_zero(cw),
                            cs.margin[BOTTOM].or_zero(cw),
                            cs.margin[LEFT].or_zero(cw),
                        ];
                        let bw = if matches!(cs.width, Len::Auto) {
                            cw - m[LEFT] - m[RIGHT]
                        } else {
                            let hz = self.horizontal(cs, cw);
                            hz.w + hz.bp()
                        };
                        (
                            m,
                            bw.max(0.0),
                            cs.align_self.unwrap_or(s.align_items),
                            cs.height.is_auto() && cs.aspect_ratio.is_none(),
                        )
                    }
                    None => ([0.0; 4], cw, s.align_items, true),
                };
                let ix = ix0 + m[LEFT];
                let iy = cy + m[TOP];
                let from = self.mark();
                let h = self.place_item(it, node, s, ix, iy, bw, cw, None);
                placed.push(Placed {
                    node: it.node,
                    from,
                    to: self.mark(),
                    x: ix,
                    y: iy,
                    w: bw,
                    cb_w: cw,
                    h,
                    text: it.s.is_none(),
                    forced: false,
                });
                aligns.push((m, align, h_auto));
                i += 1;
            }
            let row_h = placed
                .iter()
                .zip(&aligns)
                .map(|(p, a)| p.h + a.0[TOP] + a.0[BOTTOM])
                .fold(0.0, f32::max)
                + extra;
            let acts: Vec<Act> = placed
                .iter()
                .zip(&aligns)
                .map(|(p, (m, align, h_auto))| {
                    let free = row_h - p.h - m[TOP] - m[BOTTOM];
                    match align {
                        Align::Stretch
                            if *h_auto && !p.text && free > 0.5 && self.needs_relayout(p.node) =>
                        {
                            Act::Relayout {
                                y: p.y,
                                h: row_h - m[TOP] - m[BOTTOM],
                            }
                        }
                        Align::Center => Act::Shift(0.0, free / 2.0),
                        Align::End => Act::Shift(0.0, free),
                        _ => Act::Shift(0.0, 0.0),
                    }
                })
                .collect();
            self.reflow(&placed, &acts);
            cy += row_h;
            if row + 1 < rows {
                cy += s.row_gap;
            }
        }
        (cy - y, rows)
    }

    // ------------------------------------------------------------- tables

    fn rows_of(&self, table: NodeId) -> Vec<NodeId> {
        let doc = self.doc;
        let mut rows = Vec::new();
        for c in doc.element_children(table) {
            match self.style(c).map(|s| s.display) {
                Some(Display::TableRow) => rows.push(c),
                Some(Display::TableRowGroup) => {
                    rows.extend(doc.element_children(c).filter(|&r| {
                        self.style(r)
                            .is_some_and(|s| s.display == Display::TableRow)
                    }));
                }
                _ => {}
            }
        }
        rows
    }

    fn cells_of(&self, row: NodeId) -> Vec<(NodeId, usize)> {
        self.doc
            .element_children(row)
            .filter(|&c| self.style(c).is_some_and(|s| s.display != Display::None))
            .map(|c| {
                let span = self
                    .doc
                    .element(c)
                    .and_then(|e| e.attr("colspan"))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(1)
                    .clamp(1, 64);
                (c, span)
            })
            .collect()
    }

    fn table_columns(&self, table: NodeId, w: f32, fill: bool) -> Vec<f32> {
        let mut cols: Vec<f32> = Vec::new();
        for row in self.rows_of(table) {
            let mut j = 0;
            for (cell, span) in self.cells_of(row) {
                let mc = self.max_content(cell).min(w);
                if cols.len() < j + span {
                    cols.resize(j + span, 0.0);
                }
                if span == 1 {
                    cols[j] = cols[j].max(mc);
                }
                j += span;
            }
        }
        let sum: f32 = cols.iter().sum();
        if cols.is_empty() {
            return cols;
        }
        if sum > w || (fill && sum < w) {
            if sum <= 0.0 {
                let each = w / cols.len() as f32;
                return vec![each; cols.len()];
            }
            let k = w / sum;
            cols.iter_mut().for_each(|c| *c *= k);
        }
        cols
    }

    fn table_row(&mut self, row: NodeId, x: f32, y: f32, w: f32) -> f32 {
        let cells = self.cells_of(row);
        if cells.is_empty() {
            return 0.0;
        }
        let cols = self.table_cols.last().cloned().unwrap_or_default();
        let total_span: usize = cells.iter().map(|c| c.1).sum();
        let mut cx = x;
        let mut j = 0;
        let mut row_h = 0.0f32;
        for (cell, span) in cells {
            let cw: f32 = if cols.len() >= j + span {
                cols[j..j + span].iter().sum()
            } else {
                w * span as f32 / total_span as f32
            };
            let h = self.block(cell, cx, y, cw);
            row_h = row_h.max(h);
            cx += cw;
            j += span;
        }
        row_h
    }
}

fn transform<'t>(text: &'t str, t: TextTransform) -> std::borrow::Cow<'t, str> {
    match t {
        TextTransform::None => text.into(),
        TextTransform::Upper => text.to_uppercase().into(),
        TextTransform::Lower => text.to_lowercase().into(),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut start = true;
            for ch in text.chars() {
                if start && ch.is_alphabetic() {
                    out.extend(ch.to_uppercase());
                    start = false;
                } else {
                    if ch.is_ascii_whitespace() {
                        start = true;
                    }
                    out.push(ch);
                }
            }
            out.into()
        }
    }
}

/// Quebra as peças inline em linhas de largura `w`.
fn break_lines<'a>(
    m: &'a dyn TextMeasurer,
    pieces: &[Piece<'a>],
    w: f32,
    cs: &ComputedStyle,
    atomics: &mut Vec<Atomic>,
) -> Vec<Vec<Frag<'a>>> {
    let mut lines = Lines::new(m, w);
    for p in pieces {
        match *p {
            Piece::Break => lines.newline(),
            Piece::Gap(w) => lines.gap(w),
            Piece::Atomic { a, link } => {
                let idx = atomics.len();
                atomics.push(a);
                lines.add_atomic(idx, a.w, link, cs.white_space.wraps());
            }
            Piece::Text { text, s, link, bg } => add_text(&mut lines, text, s, link, bg),
        }
    }
    lines.finish()
}

fn add_text<'a>(
    lines: &mut Lines<'a>,
    raw: &'a str,
    s: &'a ComputedStyle,
    link: Option<u32>,
    bg: bool,
) {
    let text = transform(raw, s.text_transform);
    let ws = s.white_space;
    let font: FontSpec = s.font();
    match ws {
        WhiteSpace::Normal | WhiteSpace::NoWrap | WhiteSpace::PreLine => {
            let wraps = ws.wraps();
            let segments: Vec<&str> = if ws == WhiteSpace::PreLine {
                text.split('\n').collect()
            } else {
                vec![text.as_ref()]
            };
            for (i, seg) in segments.iter().enumerate() {
                if i > 0 {
                    lines.newline();
                }
                if seg.starts_with(|c: char| c.is_ascii_whitespace()) {
                    lines.space(s, &font);
                }
                let mut first = true;
                for word in seg.split_ascii_whitespace() {
                    if !first {
                        lines.space(s, &font);
                    }
                    lines.word(word, s, &font, link, bg, wraps);
                    first = false;
                }
                if seg.ends_with(|c: char| c.is_ascii_whitespace()) && !seg.is_empty() {
                    lines.space(s, &font);
                }
            }
        }
        WhiteSpace::Pre | WhiteSpace::PreWrap => {
            let wraps = ws.wraps();
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    lines.newline();
                }
                let line = line.trim_end_matches('\r').replace('\t', "    ");
                if line.is_empty() {
                    continue;
                }
                if !wraps {
                    lines.word(&line, s, &font, link, bg, false);
                    continue;
                }
                // pre-wrap: palavras separadas, espaços preservados.
                let mut word = String::new();
                for ch in line.chars() {
                    if ch == ' ' {
                        if !word.is_empty() {
                            lines.word(&word, s, &font, link, bg, true);
                            word.clear();
                        }
                        lines.add_space_force(s, &font);
                    } else {
                        word.push(ch);
                    }
                }
                if !word.is_empty() {
                    lines.word(&word, s, &font, link, bg, true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
