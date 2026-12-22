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
pub mod probe;
pub mod selection;

pub use selection::{
    collect_text_runs, extract_selected_text, hit_test_text, hit_test_text_strict,
    select_all_range, selection_rects, word_range_at, TextPos, TextRun,
};

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use lines::{Atomic, Frag, FragKind, Lines};
use rush_dom::{Document, ElementData, NodeData, NodeId};
use rush_gfx::{
    Affine, Blend, ClipShape, Color, DisplayItem, Filter, FontSpec, Gradient, GradientKind, Image,
    Layer, Mask, MaskComposite, MaskImage, MaskLayer, Radii, Rect, Shadow, TextMeasurer,
};
use rush_style::{
    Align, BgBox, BgImage, BgPos, BgSize, Clear, ClipPath, ComputedStyle, Display, Float, GradSpec,
    Justify, Len, ListStyle, MaskSpec, ObjectFit, Position, RadialExtent, Styles, TextAlign,
    TextTransform, Track, TrackMax, WhiteSpace, BOTTOM, LEFT, LINE_THROUGH, RIGHT, TOP, UNDERLINE,
};

/// Imagem decodificada e seu tamanho intrínseco em px CSS.
#[derive(Clone, Debug)]
pub struct Picture {
    pub image: Arc<Image>,
    pub width: f32,
    pub height: f32,
    /// SVG com `viewBox` e `preserveAspectRatio` diferente de `none`: numa
    /// caixa de outra proporção, o desenho se encaixa centralizado (como
    /// `object-fit: contain`) em vez de esticar.
    pub svg_meet: bool,
}

/// Imagens já baixadas, pela URL como aparece no `src` do documento ou, para
/// `url()` do CSS, já absoluta.
pub type Images = HashMap<Box<str>, Picture>;

/// Subdocumento de um `<iframe>`, diagramado no tamanho da caixa do quadro.
#[derive(Clone, Debug, Default)]
pub struct FrameDoc {
    pub doc: Document,
    pub sheets: Vec<rush_css::Stylesheet>,
    pub images: Images,
    /// Documento vivo em outro processo: aqui só sai o buraco
    /// ([`DisplayItem::Frame`]), sem layout nenhum.
    pub live: Option<LiveFrame>,
}

/// O que o layout precisa saber de um `<iframe>` vivo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiveFrame {
    /// O documento de dentro tem fundo opaco.
    pub opaque: bool,
}

impl FrameDoc {
    pub fn live(opaque: bool) -> FrameDoc {
        FrameDoc {
            live: Some(LiveFrame { opaque }),
            ..Default::default()
        }
    }
}

/// Mapa de `<iframe>` prontos por `NodeId`.
pub type Frames = HashMap<NodeId, FrameDoc>;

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
    pub new_tab: bool,
}

/// Elemento `position: sticky`: acompanha a rolagem dentro de `bounds`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyBox {
    pub node: NodeId,
    /// Border box natural (no fluxo, antes do deslocamento sticky).
    pub rect: Rect,
    /// Bloco contêiner que limita o movimento do elemento.
    pub bounds: Rect,
    /// `[top, right, bottom, left]` resolvidos em px.
    pub inset: [Option<f32>; 4],
    /// Contêiner com `overflow: auto/scroll` que o contém (`None` = janela).
    pub scroll_parent: Option<NodeId>,
}

/// Caixa com `overflow: auto` ou `scroll` cujo conteúdo excede a caixa.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollBox {
    pub node: NodeId,
    /// Área visível (padding box em coordenadas da página).
    pub rect: Rect,
    /// Limite máximo de rolagem `(max_x, max_y)`.
    pub max: [f32; 2],
    /// Rolagem aplicada `(sx, sy)`.
    pub scroll: [f32; 2],
    pub overscroll_contain: [bool; 2],
    /// `rect` em coordenadas da janela (dentro de um `position: fixed`);
    /// quem preenche é o dono do layout, que conhece os estilos.
    pub fixed: bool,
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
    /// O fundo que o documento pediu, antes de cair no branco: translúcido
    /// (ou transparente) num `<iframe>`, deixa ver a página de fora.
    pub canvas: Color,
    /// Itens cuja cor o motor troca sem layout (`ComputedStyle::paint_tag`).
    pub tags: Vec<PaintTag>,
    pub sticky: Vec<StickyBox>,
    pub scrolls: Vec<ScrollBox>,
}

/// Chave de reutilização de uma subárvore de bloco.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BlockKey {
    cb_w: u32,
    cb_h: Option<u32>,
    force_w: Option<u32>,
    force_h: Option<u32>,
    alpha: u32,
    fixed_mode: bool,
}

#[derive(Clone, Debug)]
struct CachedBlock {
    key: BlockKey,
    x: f32,
    y: f32,
    height: f32,
    items: Vec<It>,
    links: Vec<LinkArea>,
}

/// Cache persistente entre layouts incrementais: guarda larguras intrínsecas
/// (min/max-content) e subárvores de bloco limpas.
#[derive(Debug, Default)]
pub struct LayoutCache {
    max_content: HashMap<NodeId, f32>,
    min_content: HashMap<NodeId, f32>,
    blocks: HashMap<NodeId, CachedBlock>,
}

impl LayoutCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.max_content.clear();
        self.min_content.clear();
        self.blocks.clear();
    }

    /// Invalida `node`, todos os seus descendentes e todos os seus ancestrais.
    pub fn invalidate_node(&mut self, doc: &Document, node: NodeId) {
        self.remove_entry(node);
        for d in doc.descendants(node) {
            self.remove_entry(d);
        }
        let mut cur = doc.parent(node);
        while let Some(p) = cur {
            self.remove_entry(p);
            cur = doc.parent(p);
        }
    }

    /// Invalida um conjunto de nós (mais seus descendentes e ancestrais).
    pub fn invalidate_nodes(&mut self, doc: &Document, nodes: &[NodeId]) {
        if self.max_content.is_empty() && self.min_content.is_empty() && self.blocks.is_empty() {
            return;
        }
        for &n in nodes {
            self.remove_entry(n);
            for d in doc.descendants(n) {
                self.remove_entry(d);
            }
            let mut cur = doc.parent(n);
            while let Some(p) = cur {
                if !self.remove_entry(p) {
                    // Ancestral já estava limpo? Ainda pode ter outro campo no cache,
                    // então continuamos só se precisarmos — remove_entry checa os 3.
                }
                cur = doc.parent(p);
            }
        }
    }

    #[inline]
    fn remove_entry(&mut self, n: NodeId) -> bool {
        let a = self.max_content.remove(&n).is_some();
        let b = self.min_content.remove(&n).is_some();
        let c = self.blocks.remove(&n).is_some();
        a || b || c
    }

    pub fn cached_blocks(&self) -> usize {
        self.blocks.len()
    }

    pub fn cached_intrinsics(&self) -> usize {
        self.max_content.len() + self.min_content.len()
    }
}

/// O que um controle de formulário mostra (ver `Lay::control_info`).
struct Control {
    node: NodeId,
    label: String,
    content_w: f32,
    rows: f32,
    placeholder: bool,
    kind: CtlKind,
}

/// Desenho nativo de um controle.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CtlKind {
    /// Campo de texto (valor ou placeholder).
    Text,
    /// Botão: rótulo centralizado.
    Button,
    /// `select`: rótulo e seta.
    Select,
    Check {
        radio: bool,
        checked: bool,
    },
    /// `range`: trilho e polegar na fração do valor.
    Range {
        frac: f32,
    },
    /// `color`: amostra da cor.
    Swatch(Color),
    /// `appearance: none`: só a caixa do CSS.
    Plain,
}

/// Marca de cor de um item (dono e propriedade).
type Tag = Option<(NodeId, TagProp)>;

/// De onde vem a cor de um item marcado.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TagProp {
    /// `color`: texto, sublinhado, marcador de lista.
    Color,
    /// `background-color`.
    Background,
    /// `border-*-color` (todos os lados do item).
    Border,
    /// `background-position`: o retângulo do ladrilho (degradê ou imagem).
    BgPosition,
    /// `color` de um `<svg>` rasterizado (o `currentColor` do ícone): o motor
    /// rasteriza de novo o elemento indicado com a cor nova.
    Svg(NodeId),
    /// `box-shadow` (índice da sombra na lista do elemento).
    BoxShadow(usize),
}

/// Item da display list cuja cor segue uma propriedade de um elemento.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintTag {
    /// Na lista `fixed` (senão em `items`).
    pub fixed: bool,
    pub index: usize,
    pub node: NodeId,
    pub prop: TagProp,
    /// Alfa já aplicado ao item (opacidade de grupo dobrada no item).
    pub alpha: f32,
}

impl LayoutTree {
    pub fn link_at(&self, x: f32, y: f32) -> Option<&str> {
        self.link_area_at(x, y).map(|l| &*l.href)
    }

    pub fn link_area_at(&self, x: f32, y: f32) -> Option<&LinkArea> {
        self.links.iter().rev().find(|l| l.rect.contains(x, y))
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
    layout_with_scrolls(
        doc,
        styles,
        viewport_w,
        viewport_h,
        m,
        images,
        [0.0, 0.0],
        &HashMap::new(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn layout_with_scrolls(
    doc: &Document,
    styles: &Styles,
    viewport_w: f32,
    viewport_h: f32,
    m: &dyn TextMeasurer,
    images: &Images,
    view_scroll: [f32; 2],
    box_scrolls: &HashMap<NodeId, [f32; 2]>,
) -> LayoutTree {
    layout_with_frames(
        doc,
        styles,
        viewport_w,
        viewport_h,
        m,
        images,
        None,
        view_scroll,
        box_scrolls,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn layout_with_frames(
    doc: &Document,
    styles: &Styles,
    viewport_w: f32,
    viewport_h: f32,
    m: &dyn TextMeasurer,
    images: &Images,
    frames: Option<&Frames>,
    view_scroll: [f32; 2],
    box_scrolls: &HashMap<NodeId, [f32; 2]>,
) -> LayoutTree {
    layout_with_cache(
        doc,
        styles,
        viewport_w,
        viewport_h,
        m,
        images,
        frames,
        view_scroll,
        box_scrolls,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn layout_with_cache(
    doc: &Document,
    styles: &Styles,
    viewport_w: f32,
    viewport_h: f32,
    m: &dyn TextMeasurer,
    images: &Images,
    frames: Option<&Frames>,
    view_scroll: [f32; 2],
    box_scrolls: &HashMap<NodeId, [f32; 2]>,
    mut cache: Option<&mut LayoutCache>,
) -> LayoutTree {
    // Fontes pedidas por `ch`/`ex`/`cap`/`ic` nesta cascata: medidas agora
    // valem na próxima (o `Live` refaz a cascata na hora).
    rush_style::measure_missing_fonts(m);
    let orig_nodes = doc.len();
    // `::before`/`::after` viram elementos numa cópia do documento.
    let generated = rush_style::materialize_pseudos(doc, styles);
    let (doc, styles) = match &generated {
        Some((d, s)) => (d, s),
        None => (doc, styles),
    };
    let (init_max, init_min, init_blocks) = match cache.as_deref_mut() {
        Some(c) => (
            std::mem::take(&mut c.max_content),
            std::mem::take(&mut c.min_content),
            std::mem::take(&mut c.blocks),
        ),
        None => (HashMap::new(), HashMap::new(), HashMap::new()),
    };
    let mut l = Lay {
        doc,
        st: styles,
        m,
        images,
        items: Vec::new(),
        links: Vec::new(),
        hrefs: Vec::new(),
        href_up: Vec::new(),
        table_cols: Vec::new(),
            cell_shift: 0.0,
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
        max_cache: RefCell::new(init_max),
        min_cache: RefCell::new(init_min),
        block_cache: init_blocks,
        use_block_cache: cache.is_some(),
        orig_nodes,
        stats: Stats::default(),
        floats: Vec::new(),
        order: tree_order(doc),
        frames,
        box_scrolls,
        sticky_pend: Vec::new(),
        scroll_stack: Vec::new(),
        sticky_out: Vec::new(),
        scrolls_out: Vec::new(),
    };
    let t0 = std::time::Instant::now();
    let mut background = Color::WHITE;
    let mut canvas = Color::TRANSPARENT;
    let mut height = 0.0;
    if let Some(html) = doc.document_element() {
        if let Some(s) = l.style(html) {
            let body_bg = doc.body().and_then(|b| l.style(b)).map(|b| b.background);
            if !s.background.is_transparent() {
                background = s.background;
            } else if let Some(bg) = body_bg.filter(|c| !c.is_transparent()) {
                background = bg;
            }
            if !s.background.is_transparent() || body_bg.is_some_and(|c| !c.is_transparent()) {
                canvas = background;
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
    let page_h = height.max(viewport_h);
    let page_bounds = Rect::new(0.0, 0.0, viewport_w, page_h);
    for p in l.sticky_pend.drain(..) {
        l.sticky_out.push(StickyBox {
            node: p.node,
            rect: p.rect,
            bounds: page_bounds,
            inset: p.inset,
            scroll_parent: p.scroll_parent,
        });
    }
    if std::env::var_os("RUSH_LAYOUT_STATS").is_some_and(|v| v != "0") {
        let s = &l.stats;
        eprintln!(
            "layout: {:.1} ms · blocos: {} (cache: {}) · re-layouts: {} · grades refeitas: {} · tamanhos intrínsecos: {} · quebras de linha: {} · svg: {:.1} ms",
            t0.elapsed().as_secs_f64() * 1000.0,
            s.blocks.get(),
            s.cache_hits.get(),
            s.relayouts.get(),
            s.grid_redo.get(),
            s.intrinsic.get(),
            s.lines.get(),
            s.svg_us.get() as f64 / 1000.0,
        );
    }
    if let Some(c) = cache {
        let mut max_c = std::mem::take(&mut *l.max_cache.borrow_mut());
        let mut min_c = std::mem::take(&mut *l.min_cache.borrow_mut());
        let mut blocks_c = std::mem::take(&mut l.block_cache);
        if generated.is_some() {
            max_c.retain(|n, _| (n.0 as usize) < orig_nodes);
            min_c.retain(|n, _| (n.0 as usize) < orig_nodes);
            blocks_c.retain(|n, _| (n.0 as usize) < orig_nodes);
        }
        c.max_content = max_c;
        c.min_content = min_c;
        c.blocks = blocks_c;
    }
    let links = std::mem::take(&mut l.links);
    let sticky = std::mem::take(&mut l.sticky_out);
    let scrolls = std::mem::take(&mut l.scrolls_out);
    let (items, fixed, tags) = l.finish();
    let mut tree = LayoutTree {
        items,
        fixed,
        links,
        width: viewport_w,
        height: page_h,
        background,
        canvas,
        tags,
        sticky,
        scrolls,
    };
    if view_scroll[0] != 0.0 || view_scroll[1] != 0.0 {
        apply_sticky(
            &mut tree,
            Rect::new(view_scroll[0], view_scroll[1], viewport_w, viewport_h),
        );
    }
    tree
}

/// Deslocamento `(dx, dy)` de um elemento `sticky` dada a área visível `view`
/// e as caixas roláveis `scrolls`.
pub fn sticky_offset(sb: &StickyBox, view: Rect, scrolls: &[ScrollBox]) -> (f32, f32) {
    let port = sb
        .scroll_parent
        .and_then(|id| scrolls.iter().find(|s| s.node == id))
        .map_or(view, |sc| {
            Rect::new(
                sc.rect.x + sc.scroll[0],
                sc.rect.y + sc.scroll[1],
                sc.rect.w,
                sc.rect.h,
            )
        });
    let dx = match (sb.inset[LEFT], sb.inset[RIGHT]) {
        (Some(l), _) if sb.rect.x < port.x + l => {
            let max_move = (sb.bounds.right() - sb.rect.w - sb.rect.x).max(0.0);
            (port.x + l - sb.rect.x).min(max_move)
        }
        (_, Some(r)) if sb.rect.right() > port.right() - r => {
            let min_move = (sb.bounds.x - sb.rect.x).min(0.0);
            (port.right() - r - sb.rect.w - sb.rect.x).max(min_move)
        }
        _ => 0.0,
    };
    let dy = match (sb.inset[TOP], sb.inset[BOTTOM]) {
        (Some(t), _) if sb.rect.y < port.y + t => {
            let max_move = (sb.bounds.bottom() - sb.rect.h - sb.rect.y).max(0.0);
            (port.y + t - sb.rect.y).min(max_move)
        }
        (_, Some(b)) if sb.rect.bottom() > port.bottom() - b => {
            let min_move = (sb.bounds.y - sb.rect.y).min(0.0);
            (port.bottom() - b - sb.rect.h - sb.rect.y).max(min_move)
        }
        _ => 0.0,
    };
    (dx, dy)
}

fn apply_sticky(tree: &mut LayoutTree, view: Rect) {
    if tree.sticky.is_empty() {
        return;
    }
    let scrolls = tree.scrolls.clone();
    for sb in &tree.sticky {
        let (dx, dy) = sticky_offset(sb, view, &scrolls);
        if dx == 0.0 && dy == 0.0 {
            continue;
        }
        let owner = sb.node.0 + 1;
        for it in &mut tree.items {
            if let DisplayItem::PushLayer(l) = it {
                if l.owner == owner {
                    let t = Affine::translate(dx, dy);
                    l.transform = Some(match l.transform {
                        Some(m) => t.then(&m),
                        None => t,
                    });
                }
            }
        }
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
    sticky: usize,
    scrolls: usize,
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
    /// Cor que o motor troca sem layout: (elemento, propriedade, alfa já
    /// aplicado ao item).
    tag: Option<(NodeId, TagProp, f32)>,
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

/// Desfaz camadas que não mudam a pintura: recorte arredondado que nenhum
/// conteúdo alcança (o miolo dos cantos) e grupos de `isolation` sem modo de
/// mistura dentro. Itens e camadas filhas sobem para o pai, levando o
/// recorte retangular da camada desfeita; ela fica marcada em `dead`.
fn dissolve_plain(items: &mut [It], nodes: &mut [LNode], dead: &mut [bool]) {
    let n = nodes.len();
    if n == 0 {
        return;
    }
    // Quais recortes arredondados algum conteúdo toca nos cantos.
    let mut touched = vec![false; n + 1];
    let any_round = nodes.iter().any(|x| x.l.round_clip.is_some());
    if any_round {
        let mark = |layer: u32, mut b: Rect, touched: &mut [bool]| {
            let mut id = layer;
            while id != 0 && !b.is_empty() {
                // Conteúdo → espaço do pai, onde valem os recortes.
                let l = &nodes[id as usize - 1].l;
                if let Some(m) = l.transform {
                    b = m.map_rect(&b);
                }
                b = b.outset(l.filter_margin());
                if let Some(c) = l.clip {
                    b = b.intersect(&c);
                }
                if let Some((r, radii)) = &l.round_clip {
                    if corners_hit(&b, r, radii) {
                        touched[id as usize] = true;
                    }
                }
                id = nodes[id as usize - 1].parent;
            }
        };
        for it in items.iter() {
            let mut b = it.d.bounds();
            if let Some(c) = it.clip {
                b = b.intersect(&c);
            }
            mark(it.layer, b, &mut touched);
        }
    }
    let mut blend_kid = vec![false; n + 1];
    for (i, x) in nodes.iter().enumerate() {
        if x.l.blend != Blend::Normal && !dead[i + 1] {
            blend_kid[x.parent as usize] = true;
        }
    }
    let mut gone = vec![false; n + 1];
    for id in 1..=n {
        let l = &mut nodes[id - 1].l;
        if l.round_clip.is_some() && !touched[id] {
            // Nada chega aos cantos: o recorte retangular basta.
            l.round_clip = None;
        }
        gone[id] = !dead[id] && l.is_plain() && !blend_kid[id];
    }
    if !gone.iter().any(|&g| g) {
        return;
    }
    let up = |nodes: &[LNode], mut id: u32, mut clip: Option<Rect>| {
        while id != 0 && gone[id as usize] {
            let l = &nodes[id as usize - 1];
            if let Some(c) = l.l.clip {
                clip = Some(clip.map_or(c, |k| k.intersect(&c)));
            }
            id = l.parent;
        }
        (id, clip)
    };
    for it in items.iter_mut() {
        (it.layer, it.clip) = up(nodes, it.layer, it.clip);
    }
    for i in 0..n {
        let (p, clip) = up(nodes, nodes[i].parent, nodes[i].l.clip);
        nodes[i].parent = p;
        nodes[i].l.clip = clip;
    }
    for (d, g) in dead.iter_mut().zip(&gone) {
        *d |= *g;
    }
}

/// `b` alcança a área de algum canto arredondado de `r`?
fn corners_hit(b: &Rect, r: &Rect, radii: &Radii) -> bool {
    let (x, y) = (&radii.x, &radii.y);
    let boxes = [
        Rect::new(r.x, r.y, x[0], y[0]),
        Rect::new(r.right() - x[1], r.y, x[1], y[1]),
        Rect::new(r.right() - x[2], r.bottom() - y[2], x[2], y[2]),
        Rect::new(r.x, r.bottom() - y[3], x[3], y[3]),
    ];
    boxes
        .iter()
        .any(|c| c.w > 0.0 && c.h > 0.0 && !c.intersect(b).is_empty())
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

    /// Emite o item e devolve a posição dele na lista.
    fn item(&mut self, clip: Option<Rect>, d: DisplayItem) -> usize {
        let cur = self.clips.last_mut().expect("nível raiz");
        if clip != *cur {
            self.out.push(DisplayItem::Clip(clip));
            *cur = clip;
        }
        self.out.push(d);
        self.out.len() - 1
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
    Float,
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
    /// Posição de cada nó na ordem da árvore (pré-ordem), indexada pelo id.
    /// Os ids não servem: nós criados por script podem ter ids menores que
    /// os dos pais (React cria os filhos antes de anexá-los).
    order: Vec<u32>,
    st: &'a Styles,
    m: &'a dyn TextMeasurer,
    images: &'a Images,
    items: Vec<It>,
    links: Vec<LinkArea>,
    hrefs: Vec<(Box<str>, bool)>,
    /// Entrada de `hrefs` do elemento inline que contém esta (links e caixas
    /// pedidas pelo motor aninhados).
    href_up: Vec<Option<u32>>,
    table_cols: Vec<Vec<f32>>,
    /// Quanto descer o conteúdo da próxima célula (`vertical-align`).
    cell_shift: f32,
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
    max_cache: RefCell<HashMap<NodeId, f32>>,
    min_cache: RefCell<HashMap<NodeId, f32>>,
    block_cache: HashMap<NodeId, CachedBlock>,
    use_block_cache: bool,
    orig_nodes: usize,
    stats: Stats,
    /// Flutuantes do contexto de formatação de bloco atual (coordenadas da
    /// página); cada raiz de BFC começa uma lista nova.
    floats: Vec<FloatBox>,
    frames: Option<&'a Frames>,
    box_scrolls: &'a HashMap<NodeId, [f32; 2]>,
    sticky_pend: Vec<PendingSticky>,
    scroll_stack: Vec<NodeId>,
    sticky_out: Vec<StickyBox>,
    scrolls_out: Vec<ScrollBox>,
}

struct PendingSticky {
    node: NodeId,
    rect: Rect,
    inset: [Option<f32>; 4],
    scroll_parent: Option<NodeId>,
}

/// Caixa de margem de um `float` já posicionado.
#[derive(Clone, Copy, Debug)]
struct FloatBox {
    left: bool,
    x0: f32,
    x1: f32,
    top: f32,
    bottom: f32,
}

/// Contadores de trabalho do layout (`RUSH_LAYOUT_STATS=1` imprime no stderr).
#[derive(Default)]
struct Stats {
    blocks: std::cell::Cell<u32>,
    cache_hits: std::cell::Cell<u32>,
    relayouts: std::cell::Cell<u32>,
    grid_redo: std::cell::Cell<u32>,
    intrinsic: std::cell::Cell<u32>,
    lines: std::cell::Cell<u32>,
    svg_us: std::cell::Cell<u32>,
}

impl Stats {
    fn bump(c: &std::cell::Cell<u32>) {
        c.set(c.get() + 1);
    }
}

fn resolve_clip_path(cp: &ClipPath, rect: Rect) -> ClipShape {
    match cp {
        ClipPath::Inset {
            top,
            right,
            bottom,
            left,
            radii,
        } => {
            let t = top.or_zero(rect.h);
            let r = right.or_zero(rect.w);
            let b = bottom.or_zero(rect.h);
            let l = left.or_zero(rect.w);
            let ir = Rect::new(
                rect.x + l,
                rect.y + t,
                (rect.w - l - r).max(0.0),
                (rect.h - t - b).max(0.0),
            );
            let rad = Radii {
                x: [
                    radii[0].0.or_zero(ir.w).max(0.0),
                    radii[1].0.or_zero(ir.w).max(0.0),
                    radii[2].0.or_zero(ir.w).max(0.0),
                    radii[3].0.or_zero(ir.w).max(0.0),
                ],
                y: [
                    radii[0].1.or_zero(ir.h).max(0.0),
                    radii[1].1.or_zero(ir.h).max(0.0),
                    radii[2].1.or_zero(ir.h).max(0.0),
                    radii[3].1.or_zero(ir.h).max(0.0),
                ],
            };
            ClipShape::Inset(ir, rad)
        }
        ClipPath::Circle { r, cx, cy } => {
            let ox = rect.x + cx.offset(rect.w, 0.0);
            let oy = rect.y + cy.offset(rect.h, 0.0);
            let ref_diag = (rect.w * rect.w + rect.h * rect.h).sqrt() / std::f32::consts::SQRT_2;
            let rad = match r {
                Some(len) => len.or_zero(ref_diag).max(0.0),
                None => {
                    let dx = (ox - rect.x).abs().min((rect.x + rect.w - ox).abs());
                    let dy = (oy - rect.y).abs().min((rect.y + rect.h - oy).abs());
                    dx.min(dy).max(0.0)
                }
            };
            ClipShape::Circle {
                cx: ox,
                cy: oy,
                r: rad,
            }
        }
        ClipPath::Ellipse { rx, ry, cx, cy } => {
            let ox = rect.x + cx.offset(rect.w, 0.0);
            let oy = rect.y + cy.offset(rect.h, 0.0);
            let dx = (ox - rect.x).abs().min((rect.x + rect.w - ox).abs());
            let dy = (oy - rect.y).abs().min((rect.y + rect.h - oy).abs());
            let erx = rx.map_or(dx, |l| l.or_zero(rect.w)).max(0.0);
            let ery = ry.map_or(dy, |l| l.or_zero(rect.h)).max(0.0);
            ClipShape::Ellipse {
                cx: ox,
                cy: oy,
                rx: erx,
                ry: ery,
            }
        }
        ClipPath::Polygon(pts) => ClipShape::Polygon(
            pts.iter()
                .map(|(lx, ly)| (rect.x + lx.or_zero(rect.w), rect.y + ly.or_zero(rect.h)))
                .collect(),
        ),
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
    let kind = if g.conic {
        GradientKind::Conic {
            cx: g.at.0 * r.w,
            cy: g.at.1 * r.h,
            from_deg: g.angle,
        }
    } else if g.radial {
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
    // Comprimento da linha do degradê (posições em px viram frações).
    let line = match kind {
        GradientKind::Linear { angle } => {
            let a = angle.to_radians();
            (r.w * a.sin()).abs() + (r.h * a.cos()).abs()
        }
        GradientKind::Radial { rx, .. } => rx,
        GradientKind::Conic { .. } => 100.0,
    }
    .max(1e-3);
    let mut pos: Vec<Option<f32>> = g
        .stops
        .iter()
        .map(|s| s.1.and_then(|l| l.resolve(line)).map(|v| v / line))
        .collect();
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
    Some(Gradient { kind, stops })
}

/// Sombras de `box-shadow` de uma caixa: (externas, internas), já na ordem
/// de pintura (a primeira sombra da lista fica por cima). As externas vão
/// sob o fundo; as `inset`, sobre o fundo e sob a borda.
type TaggedShadow = (DisplayItem, Option<(NodeId, TagProp)>);

fn shadow_items(
    s: &ComputedStyle,
    rect: Rect,
    radii: Radii,
) -> (Vec<TaggedShadow>, Vec<TaggedShadow>) {
    let (mut outer, mut inner) = (Vec::new(), Vec::new());
    let Some(list) = &s.box_shadow else {
        return (outer, inner);
    };
    let keep_transparent = (s.paint_tag & rush_style::TAG_BOX) != 0;
    let bw = s.border_width;
    let pad = Rect::new(
        rect.x + bw[LEFT],
        rect.y + bw[TOP],
        (rect.w - bw[LEFT] - bw[RIGHT]).max(0.0),
        (rect.h - bw[TOP] - bw[BOTTOM]).max(0.0),
    );
    let pad_radii = radii.shrink([bw[TOP], bw[RIGHT], bw[BOTTOM], bw[LEFT]]);
    for (idx, sh) in list.iter().enumerate().rev() {
        if sh.color.is_transparent() && !keep_transparent {
            continue;
        }
        let tag = tag_of(s, TagProp::BoxShadow(idx));
        if sh.inset {
            if pad.w > 0.0 && pad.h > 0.0 {
                inner.push((
                    DisplayItem::BoxShadow {
                        rect: pad,
                        radii: pad_radii,
                        shadow: *sh,
                    },
                    tag,
                ));
            }
        } else {
            outer.push((
                DisplayItem::BoxShadow {
                    rect,
                    radii,
                    shadow: *sh,
                },
                tag,
            ));
        }
    }
    (outer, inner)
}

/// Marca de cor para o motor, se o estilo pede (`ComputedStyle::paint_tag`).
fn tag_of(s: &ComputedStyle, prop: TagProp) -> Option<(NodeId, TagProp)> {
    let bit = match prop {
        TagProp::Color | TagProp::Svg(_) => rush_style::TAG_TEXT,
        TagProp::BgPosition => rush_style::TAG_BG,
        _ => rush_style::TAG_BOX,
    };
    (s.paint_tag & bit != 0 && s.tag_node != 0).then(|| (NodeId(s.tag_node - 1), prop))
}

/// `outline` em volta da border box `rect` (segue os cantos arredondados).
/// `outline-style: auto` é o anel de foco do Chrome (2px escuro).
fn outline_item(s: &ComputedStyle, rect: Rect, radii: Radii) -> Option<DisplayItem> {
    let o = s.ext.as_ref()?.outline;
    if !o.visible || o.width <= 0.0 {
        return None;
    }
    let (w, color) = if o.auto {
        (o.width.max(2.0), o.color.unwrap_or(rush_style::FOCUS_RING))
    } else {
        (o.width, o.color.unwrap_or(s.color))
    };
    if color.a == 0 {
        return None;
    }
    let grow = o.offset + w;
    let outer = rect.outset(grow);
    let r = if radii.is_zero() {
        // Anel de foco: cantos levemente arredondados como no Chrome.
        if o.auto {
            Radii::uniform(w)
        } else {
            radii
        }
    } else {
        radii.shrink([-grow; 4])
    };
    Some(border_item(outer, r, [w; 4], [color; 4]))
}

/// Borda de uma caixa: arredondada uniforme (caso comum, caminho rápido) ou
/// com lados de larguras/cores próprias (com ou sem cantos).
fn border_item(rect: Rect, radii: Radii, widths: [f32; 4], colors: [Color; 4]) -> DisplayItem {
    let same = widths.iter().all(|&v| v == widths[0]) && colors.iter().all(|&c| c == colors[0]);
    if same && !radii.is_zero() {
        DisplayItem::RoundBorder {
            rect,
            radii,
            width: widths[0],
            color: colors[0],
        }
    } else {
        DisplayItem::Border {
            rect,
            widths,
            colors,
            radii,
        }
    }
}

/// Ordem da árvore (pré-ordem) de cada nó, indexada pelo id; nós fora da
/// árvore ficam com `u32::MAX`.
fn tree_order(doc: &Document) -> Vec<u32> {
    let mut order = vec![u32::MAX; doc.len()];
    if let Some(o) = order.get_mut(NodeId::ROOT.0 as usize) {
        *o = 0;
    }
    for (i, n) in doc.descendants(NodeId::ROOT).enumerate() {
        if let Some(o) = order.get_mut(n.0 as usize) {
            *o = i as u32 + 1;
        }
    }
    order
}

/// Máximo de ladrilhos por camada de fundo ou máscara.
const BG_TILE_CAP: usize = 4096;

/// Tamanho de um ladrilho de fundo ou máscara em `r`. `natural` é o tamanho
/// próprio da imagem (degradês não têm: valem a caixa toda).
fn tile_size(natural: Option<(f32, f32)>, r: Rect, size: BgSize) -> (f32, f32) {
    let (nw, nh) = natural.unwrap_or((r.w, r.h));
    let (nw, nh) = (nw.max(1e-3), nh.max(1e-3));
    match size {
        BgSize::Cover | BgSize::Contain => {
            if natural.is_none() {
                return (r.w, r.h);
            }
            let k = if size == BgSize::Cover {
                (r.w / nw).max(r.h / nh)
            } else {
                (r.w / nw).min(r.h / nh)
            };
            (nw * k, nh * k)
        }
        BgSize::Auto => (nw, nh),
        BgSize::Explicit(w, h) => match (w.resolve(r.w), h.resolve(r.h)) {
            (Some(w), Some(h)) => (w, h),
            // Um lado só: o outro segue a proporção da imagem (degradê:
            // a caixa).
            (Some(w), None) if natural.is_some() => (w, w * nh / nw),
            (Some(w), None) => (w, r.h),
            (None, Some(h)) if natural.is_some() => (h * nw / nh, h),
            (None, Some(h)) => (r.w, h),
            (None, None) => (nw, nh),
        },
    }
}

/// Ladrilhos de uma camada de fundo / máscara que tocam `r` (com
/// `background-size`, `-position` e `-repeat`), no máximo `cap`.
fn bg_tiles(
    natural: Option<(f32, f32)>,
    r: Rect,
    size: BgSize,
    pos: [BgPos; 2],
    repeat: [bool; 2],
    cap: usize,
    slack: bool,
) -> Vec<Rect> {
    bg_tiles_in(natural, r, r, size, pos, repeat, cap, slack)
}

/// Como [`bg_tiles`], posicionando em `r` (`background-origin`) e cobrindo
/// `cover` (`background-clip`).
#[allow(clippy::too_many_arguments)]
fn bg_tiles_in(
    natural: Option<(f32, f32)>,
    r: Rect,
    cover: Rect,
    size: BgSize,
    pos: [BgPos; 2],
    repeat: [bool; 2],
    cap: usize,
    slack: bool,
) -> Vec<Rect> {
    let (tw, th) = tile_size(natural, r, size);
    if tw < 0.01 || th < 0.01 {
        return Vec::new();
    }
    let x0 = r.x + pos[0].offset(r.w, tw);
    let y0 = r.y + pos[1].offset(r.h, th);
    // Primeira posição (recuada em passos inteiros até cobrir a borda) e
    // quantas cabem.
    // Com `slack` (posição animada): o ladrilho sem repetição sai mesmo fora
    // da caixa, e a repetição começa um ladrilho antes, para que qualquer
    // deslocamento em [0, t) continue cobrindo a caixa.
    let span = |o: f32, t: f32, lo: f32, len: f32, rep: bool| -> (f32, usize) {
        if !rep {
            return (o, usize::from(slack || (o < lo + len && o + t > lo)));
        }
        let mut first = o - ((o - lo) / t).ceil() * t;
        if slack {
            first -= t;
        }
        (first, ((lo + len - first) / t).ceil().max(0.0) as usize)
    };
    let (fx, nx) = span(x0, tw, cover.x, cover.w, repeat[0]);
    let (fy, ny) = span(y0, th, cover.y, cover.h, repeat[1]);
    let mut out = Vec::with_capacity((nx * ny).min(cap));
    for j in 0..ny {
        for i in 0..nx {
            if out.len() >= cap {
                return out;
            }
            out.push(Rect::new(fx + i as f32 * tw, fy + j as f32 * th, tw, th));
        }
    }
    out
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
            sticky: self.sticky_out.len(),
            scrolls: self.scrolls_out.len(),
        }
    }

    fn push(&mut self, d: DisplayItem) {
        self.push_tagged(d, None);
    }

    /// Como [`Lay::push`], registrando a cor do item para o motor se o
    /// estilo `s` pede (`ComputedStyle::paint_tag`).
    fn push_tagged(&mut self, mut d: DisplayItem, tag: Option<(NodeId, TagProp)>) {
        d.fade(self.alpha);
        let alpha = self.alpha.min(1.0);
        self.items.push(It {
            key: self.key,
            clip: None,
            fixed: self.fixed_mode,
            layer: self.layer,
            d,
            tag: tag.map(|(n, p)| (n, p, alpha)),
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
        let s_end = to.sticky.min(self.sticky_out.len());
        for s in &mut self.sticky_out[from.sticky.min(s_end)..s_end] {
            s.rect = s.rect.translate(dx, dy);
            s.bounds = s.bounds.translate(dx, dy);
        }
        let sc_end = to.scrolls.min(self.scrolls_out.len());
        for sc in &mut self.scrolls_out[from.scrolls.min(sc_end)..sc_end] {
            sc.rect = sc.rect.translate(dx, dy);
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
        // Transformações, filtros, modos de mistura e máscaras criam contexto
        // de empilhamento, assim como elementos que o motor vai animar (como
        // `will-change`).
        let blend = s.blend != Blend::Normal;
        let masked = s.mask.as_ref().is_some_and(|m| m.is_active());
        let clipped = s.ext.as_ref().is_some_and(|e| e.clip_path.is_some());
        let effects =
            s.has_transform() || s.has_filter() || blend || s.will_animate || masked || clipped;
        let lift = positioned || s.opacity < 1.0 || s.isolate || effects;
        let ctx = z.is_some()
            || s.opacity < 1.0
            || s.isolate
            || effects
            || matches!(s.position, Position::Fixed | Position::Sticky);
        if lift {
            let zz = z.unwrap_or(0);
            let seq = self.order.get(node.0 as usize).copied().unwrap_or(node.0);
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
        // `isolation: isolate` vira um grupo próprio: os modos de mistura de
        // dentro só enxergam o que está nele (`finish` desfaz o grupo se
        // ninguém mistura).
        let sticky = s.position == Position::Sticky;
        if s.opacity < 1.0
            || s.has_filter()
            || tf_layer
            || blend
            || s.isolate
            || s.will_animate
            || masked
            || clipped
            || sticky
        {
            let mut l = Layer::new(Rect::default());
            l.opacity = s.opacity;
            l.blend = s.blend;
            if s.will_animate || sticky {
                // Camada do motor: achada pelo dono, nunca desfeita.
                l.owner = node.0 + 1;
            }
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
    fn finish(self) -> (Vec<DisplayItem>, Vec<DisplayItem>, Vec<PaintTag>) {
        let mut items = self.items;
        let mut nodes = self.layers;
        items.sort_by_key(|it| it.key);
        let n = nodes.len();
        let parent = |nodes: &[LNode], id: u32| nodes[id as usize - 1].parent;

        // Grupos totalmente transparentes não pintam nada (os do motor podem
        // ficar visíveis no próximo quadro: ficam).
        let mut dead = vec![false; n + 1];
        for i in 0..n {
            let l = &nodes[i].l;
            dead[i + 1] = (l.opacity <= 0.002 && l.owner == 0) || dead[nodes[i].parent as usize];
        }
        items.retain(|it| !dead[it.layer as usize]);
        dissolve_plain(&mut items, &mut nodes, &mut dead);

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
            let simple = l.transform.is_none()
                && l.filters.is_empty()
                && l.backdrop.is_empty()
                && l.round_clip.is_none()
                && l.blend == Blend::Normal
                && l.mask.is_none()
                && l.clip_path.is_none()
                && l.owner == 0;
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
                if let Some(t) = &mut it.tag {
                    t.2 *= l.opacity.min(1.0);
                }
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
        let mut tags = Vec::new();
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
            let index = out.item(it.clip, it.d);
            if let Some((node, prop, alpha)) = it.tag {
                tags.push(PaintTag {
                    fixed: it.fixed,
                    index,
                    node,
                    prop,
                    alpha,
                });
            }
        }
        (page.end(), fixed.end(), tags)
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
        let cell_shift = std::mem::take(&mut self.cell_shift);
        let cacheable = self.use_block_cache
            && (node.0 as usize) < self.orig_nodes
            && s.position == Position::Static
            && self.floats.is_empty()
            && self.table_cols.is_empty()
            && self.hrefs.is_empty()
            && !s.has_transform()
            && !s.will_animate
            && s.paint_tag == 0
            && !matches!(
                s.display,
                Display::Table | Display::TableRow | Display::TableCell
            );
        let bkey = BlockKey {
            cb_w: cb_w.to_bits(),
            cb_h: self.cb_h.map(f32::to_bits),
            force_w: force.w.map(f32::to_bits),
            force_h: force.h.map(f32::to_bits),
            alpha: self.alpha.to_bits(),
            fixed_mode: self.fixed_mode,
        };
        if cacheable {
            if let Some(cb) = self.block_cache.get(&node) {
                if cb.key == bkey {
                    Stats::bump(&self.stats.cache_hits);
                    let dx = x - cb.x;
                    let dy = y - cb.y;
                    let moved = dx != 0.0 || dy != 0.0;
                    let cur_key = self.key;
                    let cur_layer = self.layer;
                    self.items.reserve(cb.items.len());
                    for it in &cb.items {
                        let mut c = it.clone();
                        if moved {
                            c.translate(dx, dy);
                        }
                        c.key = cur_key;
                        c.layer = cur_layer;
                        self.items.push(c);
                    }
                    self.links.reserve(cb.links.len());
                    for l in &cb.links {
                        let mut c = l.clone();
                        if moved {
                            c.rect = c.rect.translate(dx, dy);
                        }
                        self.links.push(c);
                    }
                    return cb.height;
                }
            }
        }
        Stats::bump(&self.stats.blocks);
        // Marca antes de `enter`: a camada do próprio elemento acompanha os
        // deslocamentos da caixa.
        let start = self.mark();
        let entry_key = self.key;
        let entry_layer = self.layer;
        let (saved, box_key) = self.enter(node, s);
        let parent_cb_h = self.cb_h;
        let replaced = self.is_replaced(node);
        let mut hz = self.horizontal(s, cb_w);
        let mut rsize = None;
        // Controles de formulário em bloco (ou itens flex/grid): largura e
        // altura intrínsecas como no inline, e o desenho nativo dentro.
        let control = match self.doc.element(node) {
            Some(e) if matches!(&*e.tag, "input" | "textarea" | "select") => {
                self.control_info(node, e, s)
            }
            _ => None,
        };
        if let Some(c) = &control {
            if force.w.is_none() && matches!(s.width, Len::Auto | Len::Fit) {
                hz.w = c.content_w;
            }
        }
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
        let sticky_pend_mark = self.sticky_pend.len();
        let is_canvas = matches!(self.doc.tag(node), Some("html") | Some("body"));
        let is_scroller = !is_canvas
            && !replaced
            && control.is_none()
            && (s.overflow_scroll[0] || s.overflow_scroll[1]);
        if is_scroller {
            self.scroll_stack.push(node);
        }
        // `overflow` com cantos arredondados: o conteúdo vai numa camada com
        // recorte arredondado (desfeita em `finish` se nada chegar aos cantos).
        let round_clip = s.clips()
            && s.overflow[0]
            && s.overflow[1]
            && s.has_radius()
            && !is_canvas
            && !replaced;
        let outer_layer = self.layer;
        let clip_layer = if round_clip {
            self.open_layer(Layer::new(Rect::default()))
        } else {
            0
        };
        let mut ch = if let Some(c) = &control {
            let lh = self.line_h(s);
            let h = hd.def.unwrap_or(match c.kind {
                CtlKind::Check { .. } => 13.0,
                CtlKind::Range { .. } => 16.0,
                CtlKind::Plain => 0.0,
                _ => lh * c.rows,
            });
            if s.visible {
                self.control_paint(c, s, Rect::new(cx, cy, hz.w, h), true);
            }
            h
        } else if replaced {
            let rh = rsize.unwrap_or(0.0);
            let h = hd.def.unwrap_or(rh);
            if s.visible {
                let content = Rect::new(cx, cy, hz.w, h);
                let border = Rect::new(bx, y, hz.w + hz.bp(), h + vbp);
                self.paint_replaced(node, s, content, border);
            }
            h
        } else {
            // Raiz de BFC: flutuantes de fora não entram, os de dentro não
            // saem e a altura automática os contém.
            let bfc = s.is_bfc_root() || force.w.is_some() || self.doc.is_tag(node, "html");
            let outer = bfc.then(|| std::mem::take(&mut self.floats));
            let mut h = match s.display {
                d if d.is_flex() => self.flex(node, s, cx, cy, hz.w, hd),
                d if d.is_grid() => self.grid(node, s, cx, cy, hz.w, hd),
                _ => self.flow(node, s, cx, cy, hz.w),
            };
            if let Some(outer) = outer {
                let inner = std::mem::replace(&mut self.floats, outer);
                if let Some(b) = inner.iter().map(|f| f.bottom).reduce(f32::max) {
                    h = h.max(b - cy);
                }
            }
            h
        };
        if is_scroller {
            self.scroll_stack.pop();
        }
        if table {
            self.table_cols.pop();
        }
        let raw_ch = ch;
        let content_w = if is_scroller && s.overflow_scroll[0] {
            let mut max_r = cx + hz.w + hz.pr;
            for it in &self.items[content_mark.items..] {
                // Sombras não rolam; a largura do texto é a medida (a de
                // `bounds` é uma estimativa folgada, de 1em por letra, e
                // punha uma barra horizontal em qualquer caixa com texto).
                let right = match &it.d {
                    DisplayItem::BoxShadow { .. } => continue,
                    DisplayItem::Text { x, text, font, .. } => x + self.m.advance(text, font),
                    d => {
                        let b = d.bounds();
                        if b.w <= 0.0 {
                            continue;
                        }
                        b.right()
                    }
                };
                // O que uma caixa de dentro recorta também não conta.
                let right = it.clip.map_or(right, |c| right.min(c.right()));
                if right.is_finite() {
                    max_r = max_r.max(right);
                }
            }
            (max_r - (bx + hz.bl)).max(hz.w + hz.pl + hz.pr)
        } else {
            hz.w + hz.pl + hz.pr
        };
        let content_h = raw_ch + pt + pb;
        ch = hd.clamp(hd.def.unwrap_or(ch));
        self.cb_h = parent_cb_h;

        let bw = hz.bp() + hz.w;
        let bh = vbp + ch;
        let rect = Rect::new(bx, y, bw, bh);
        let pad = Rect::new(bx + hz.bl, y + bt, hz.w + hz.pl + hz.pr, ch + pt + pb);

        if sticky_pend_mark < self.sticky_pend.len() {
            let bounds = if is_scroller {
                Rect::new(pad.x, pad.y, content_w.max(pad.w), content_h.max(pad.h))
            } else {
                pad
            };
            for p in self.sticky_pend.drain(sticky_pend_mark..) {
                self.sticky_out.push(StickyBox {
                    node: p.node,
                    rect: p.rect,
                    bounds,
                    inset: p.inset,
                    scroll_parent: p.scroll_parent,
                });
            }
        }

        // Absolutos que têm este elemento como bloco contêiner.
        // Transformações e filtros também contêm os `fixed` descendentes.
        if s.is_positioned() || s.contains_fixed() {
            self.place_pending_ex(start.pend, pad, false, s.contains_fixed());
        }
        if is_scroller {
            let max_x = if s.overflow_scroll[0] {
                (content_w - pad.w).max(0.0)
            } else {
                0.0
            };
            let max_y = if s.overflow_scroll[1] {
                (content_h - pad.h).max(0.0)
            } else {
                0.0
            };
            let [rx, ry] = self.box_scrolls.get(&node).copied().unwrap_or([0.0, 0.0]);
            let sx = if max_x > 0.0 {
                rx.clamp(0.0, max_x)
            } else {
                0.0
            };
            let sy = if max_y > 0.0 {
                ry.clamp(0.0, max_y)
            } else {
                0.0
            };
            if sx != 0.0 || sy != 0.0 {
                self.shift(content_mark, None, -sx, -sy);
            }
            if max_x > 0.5 || max_y > 0.5 {
                self.scrolls_out.push(ScrollBox {
                    node,
                    rect: pad,
                    max: [max_x, max_y],
                    scroll: [sx, sy],
                    overscroll_contain: s.ext().scroll.overscroll_contain,
                    fixed: false,
                });
                self.paint_scrollbar(s, pad, content_w, content_h, sx, sy, max_x, max_y);
            }
        }
        if cell_shift > 0.0 {
            self.shift(content_mark, None, 0.0, cell_shift);
        }
        if s.clips() && !is_canvas {
            let clip = Rect::new(
                if s.overflow[0] { pad.x } else { -1e7 },
                if s.overflow[1] { pad.y } else { -1e7 },
                if s.overflow[0] { pad.w } else { 2e7 },
                if s.overflow[1] { pad.h } else { 2e7 },
            );
            self.clip_since(content_mark, clip);
        }
        if clip_layer != 0 {
            let radii = s.radii(rect.w, rect.h).shrink([bt, hz.br, bb, hz.bl]);
            self.layers[clip_layer as usize - 1].l.round_clip = Some((pad, radii));
            self.layer = outer_layer;
            // Absolutos ainda pendentes não são recortados por esta caixa.
            let from = content_mark.pend.min(self.pend.len());
            for p in &mut self.pend[from..] {
                if p.layer == clip_layer {
                    p.layer = outer_layer;
                }
            }
        }
        if !is_canvas {
            let mut bg = self.box_items(s, rect, box_key);
            if s.bg_clip_text() && s.visible {
                // Glifos do conteúdo (na camada do elemento) como máscara.
                let own = self.layer;
                let texts: Vec<DisplayItem> = self.items[start.items..]
                    .iter()
                    .filter(|it| it.layer == own)
                    .filter_map(|it| match &it.d {
                        DisplayItem::Text {
                            x,
                            baseline,
                            text,
                            font,
                            ..
                        } => Some(DisplayItem::Text {
                            x: *x,
                            baseline: *baseline,
                            text: text.clone(),
                            font: *font,
                            color: Color::BLACK,
                        }),
                        _ => None,
                    })
                    .collect();
                // Sombras e borda antes; o fundo recortado logo depois.
                let clipped = self.clip_text_bg(s, rect, texts, box_key);
                bg.extend(clipped);
            }
            if !bg.is_empty() {
                let at = start.items;
                self.items.splice(at..at, bg);
            }
        }
        // `<a>` como bloco (cartões, menus): a caixa inteira é clicável.
        if !s.inh().pointer_events_none {
            if let Some(e) = self.doc.element(node).filter(|e| &*e.tag == "a") {
                if let Some(href) = e.attr("href").map(str::trim).filter(|h| !h.is_empty()) {
                    let new_tab = e
                        .attr("target")
                        .is_some_and(|t| t.trim().eq_ignore_ascii_case("_blank"));
                    self.links.push(LinkArea {
                        rect,
                        href: href.into(),
                        new_tab,
                    });
                }
            }
        }
        // Caixa pedida pelo motor (hover, animações; ver `ComputedStyle::anchor`).
        if s.anchor {
            self.links.push(LinkArea {
                rect,
                href: rush_style::anchor_href(node),
                new_tab: false,
            });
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
                // Áreas clicáveis acompanham a transformação (caixa envolvente).
                for l in &mut self.links[start.links..] {
                    l.rect = abs.map_rect(&l.rect);
                }
            }
        }
        if saved.own != 0 && s.backdrop_filter.is_some() {
            let l = &mut self.layers[saved.own as usize - 1].l;
            l.backdrop_rect = rect;
            l.backdrop_radii = s.radii(rect.w, rect.h);
        }
        if saved.own != 0 {
            if let Some(m) = s.mask.as_deref().filter(|m| m.is_active()) {
                let mask = self.resolve_mask(m, rect).map(Box::new);
                self.layers[saved.own as usize - 1].l.mask = mask;
            }
            if let Some(cp) = s.ext.as_deref().and_then(|e| e.clip_path.as_deref()) {
                let shape = resolve_clip_path(cp, rect);
                self.layers[saved.own as usize - 1].l.clip_path = Some(Box::new(shape));
            }
        }
        self.shift(start, None, dx, dy);
        if s.position == Position::Sticky {
            let inset = [
                resolve_h(s.inset[TOP], parent_cb_h),
                s.inset[RIGHT].resolve(cb_w),
                resolve_h(s.inset[BOTTOM], parent_cb_h),
                s.inset[LEFT].resolve(cb_w),
            ];
            self.sticky_pend.push(PendingSticky {
                node,
                rect: rect.translate(dx, dy),
                inset,
                scroll_parent: self.scroll_stack.last().copied(),
            });
        }
        self.leave(saved);
        let item_count = self.items.len() - start.items;
        if cacheable
            && item_count <= 96
            && self.floats.is_empty()
            && self.pend.len() == start.pend
            && self.layers.len() == start.layers
            && self.sticky_pend.len() == start.sticky
            && self.scrolls_out.len() == start.scrolls
            && self.items[start.items..]
                .iter()
                .all(|it| it.key == entry_key && it.layer == entry_layer && it.tag.is_none())
        {
            self.block_cache.insert(
                node,
                CachedBlock {
                    key: bkey,
                    x,
                    y,
                    height: bh,
                    items: self.items[start.items..].to_vec(),
                    links: self.links[start.links..].to_vec(),
                },
            );
        }
        bh
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_scrollbar(
        &mut self,
        s: &ComputedStyle,
        pad: Rect,
        content_w: f32,
        content_h: f32,
        sx: f32,
        sy: f32,
        max_x: f32,
        max_y: f32,
    ) {
        let sb = s.ext().scroll;
        if !s.visible || sb.scrollbar_width == 2 || pad.w <= 4.0 || pad.h <= 4.0 {
            return;
        }
        let bar = if sb.scrollbar_width == 1 { 6.0 } else { 8.0 };
        let (thumb_col, track_col) = sb
            .scrollbar_color
            .unwrap_or((Color::rgba(0, 0, 0, 95), Color::rgba(0, 0, 0, 16)));
        if max_y > 0.5 && content_h > pad.h {
            let track_h = (pad.h - if max_x > 0.5 { bar } else { 0.0 }).max(0.0);
            if track_h > 0.0 {
                self.push(DisplayItem::Rect {
                    rect: Rect::new(pad.right() - bar, pad.y, bar, track_h),
                    color: track_col,
                });
                let th = (track_h * (pad.h / content_h)).clamp(16.0f32.min(track_h), track_h);
                let ty = pad.y + (sy / max_y) * (track_h - th);
                self.push(DisplayItem::RoundRect {
                    rect: Rect::new(
                        pad.right() - bar + 1.0,
                        ty + 1.0,
                        (bar - 2.0).max(1.0),
                        (th - 2.0).max(1.0),
                    ),
                    radii: Radii::uniform(bar / 2.0),
                    color: thumb_col,
                });
            }
        }
        if max_x > 0.5 && content_w > pad.w {
            let track_w = (pad.w - if max_y > 0.5 { bar } else { 0.0 }).max(0.0);
            if track_w > 0.0 {
                self.push(DisplayItem::Rect {
                    rect: Rect::new(pad.x, pad.bottom() - bar, track_w, bar),
                    color: track_col,
                });
                let tw = (track_w * (pad.w / content_w)).clamp(16.0f32.min(track_w), track_w);
                let tx = pad.x + (sx / max_x) * (track_w - tw);
                self.push(DisplayItem::RoundRect {
                    rect: Rect::new(
                        tx + 1.0,
                        pad.bottom() - bar + 1.0,
                        (tw - 2.0).max(1.0),
                        (bar - 2.0).max(1.0),
                    ),
                    radii: Radii::uniform(bar / 2.0),
                    color: thumb_col,
                });
            }
        }
    }

    /// `mask-*` resolvido contra a border box `rect` (origem e recorte da
    /// máscara). Imagens ainda não carregadas e camadas `none` ficam de
    /// fora; sem nenhuma camada, sem máscara.
    fn resolve_mask(&self, m: &MaskSpec, rect: Rect) -> Option<Mask> {
        fn nth<T: Copy>(v: &[T], i: usize, def: T) -> T {
            if v.is_empty() {
                def
            } else {
                v[i % v.len()]
            }
        }
        let mut layers = Vec::new();
        // A primeira camada do CSS fica por cima: pinta por último.
        for (i, img) in m.images.iter().enumerate().rev() {
            let Some(img) = img else { continue };
            let size = nth(&m.sizes, i, BgSize::Auto);
            let pos = nth(&m.positions, i, [BgPos::default(); 2]);
            let rep = nth(&m.repeats, i, [true, true]);
            let (image, natural) = match img {
                BgImage::Gradient(g) => {
                    let (tw, th) = tile_size(None, rect, size);
                    let Some(gr) = resolve_gradient(g, Rect::new(0.0, 0.0, tw, th)) else {
                        continue;
                    };
                    (MaskImage::Gradient(Arc::new(gr)), None)
                }
                BgImage::Url(u) => {
                    let Some(pic) = self.images.get(&**u) else {
                        // Imagem de máscara que não chegou (ainda, ou
                        // falhou): é uma camada transparente, que esconde
                        // tudo; não some, senão a caixa aparece inteira.
                        layers.push(MaskLayer {
                            image: MaskImage::Items(Vec::new()),
                            tiles: Vec::new(),
                            clip: rect,
                            composite: nth(&m.composites, i, Default::default()),
                            luminance: false,
                        });
                        continue;
                    };
                    (
                        MaskImage::Image(pic.image.clone()),
                        Some((pic.width, pic.height)),
                    )
                }
            };
            layers.push(MaskLayer {
                image,
                tiles: bg_tiles(natural, rect, size, pos, rep, BG_TILE_CAP, false),
                clip: rect,
                composite: nth(&m.composites, i, Default::default()),
                luminance: nth(&m.luminance, i, false),
            });
        }
        (!layers.is_empty()).then_some(Mask { layers })
    }

    /// Fundo (cor, degradês, imagens) e borda de uma caixa.
    /// Cor e imagens de fundo de uma caixa de borda `rect` (com cantos
    /// `radii`), com tamanho/posição/repetição por camada e as caixas de
    /// `background-origin`/`background-clip`.
    fn bg_items(&self, s: &ComputedStyle, rect: Rect, radii: Radii) -> Vec<(DisplayItem, Tag)> {
        let mut out = Vec::new();
        let lists = s.bg_lists();
        let n = s.bg_layers.as_ref().map_or(1, |l| l.len().max(1));
        // Caixas: borda, padding e conteúdo.
        let bw = s.border_width;
        let pad = Rect::new(
            rect.x + bw[LEFT],
            rect.y + bw[TOP],
            (rect.w - bw[LEFT] - bw[RIGHT]).max(0.0),
            (rect.h - bw[TOP] - bw[BOTTOM]).max(0.0),
        );
        let p = |i: usize| s.padding[i].or_zero(rect.w);
        let content = Rect::new(
            pad.x + p(LEFT),
            pad.y + p(TOP),
            (pad.w - p(LEFT) - p(RIGHT)).max(0.0),
            (pad.h - p(TOP) - p(BOTTOM)).max(0.0),
        );
        let boxed = |b: BgBox| -> (Rect, Radii) {
            let inner = match b {
                BgBox::Border | BgBox::Text => return (rect, radii),
                BgBox::Padding => pad,
                BgBox::Content => content,
            };
            (
                inner,
                radii.shrink([
                    inner.y - rect.y,
                    rect.right() - inner.right(),
                    rect.bottom() - inner.bottom(),
                    inner.x - rect.x,
                ]),
            )
        };
        let bg_tag = tag_of(s, TagProp::Background);
        if !s.background.is_transparent() || bg_tag.is_some() {
            let (cr, cradii) = boxed(lists.map_or(BgBox::Border, |l| l.clip(n - 1)));
            out.push((
                if cradii.is_zero() {
                    DisplayItem::Rect {
                        rect: cr,
                        color: s.background,
                    }
                } else {
                    DisplayItem::RoundRect {
                        rect: cr,
                        radii: cradii,
                        color: s.background,
                    }
                },
                bg_tag,
            ));
        }
        let Some(layers) = &s.bg_layers else {
            return out;
        };
        let pos_tag = tag_of(s, TagProp::BgPosition);
        let slack = pos_tag.is_some();
        for (i, layer) in layers.iter().enumerate().rev() {
            let (size, pos, rep) = match lists {
                Some(l) => (
                    l.size(i, s.bg_size),
                    l.position(i, s.bg_position),
                    l.repeat(i, s.bg_repeat),
                ),
                None => (s.bg_size, s.bg_position, s.bg_repeat),
            };
            let (clip, cradii) = boxed(lists.map_or(BgBox::Border, |l| l.clip(i)));
            let mut area = boxed(lists.map_or(BgBox::Padding, |l| l.origin(i))).0;
            if lists.is_some_and(|l| l.is_fixed(i)) {
                // `background-attachment: fixed`: a área é a janela.
                area = Rect::new(rect.x, rect.y, self.viewport.w, self.viewport.h);
            }
            match layer {
                BgImage::Gradient(g) => {
                    let tiles = bg_tiles_in(None, area, clip, size, pos, rep, BG_TILE_CAP, slack);
                    // O degradê é relativo ao ladrilho: resolve uma vez
                    // (todos têm o mesmo tamanho).
                    let Some(first) = tiles.first() else {
                        continue;
                    };
                    let Some(gr) = resolve_gradient(g, Rect::new(0.0, 0.0, first.w, first.h))
                    else {
                        continue;
                    };
                    let gr = Arc::new(gr);
                    for t in tiles {
                        out.push((
                            DisplayItem::Gradient {
                                rect: t,
                                clip,
                                radii: cradii,
                                gradient: gr.clone(),
                                alpha: 1.0,
                            },
                            pos_tag,
                        ));
                    }
                }
                BgImage::Url(u) => {
                    if let Some(pic) = self.images.get(&**u) {
                        let nat = Some((pic.width, pic.height));
                        for dest in bg_tiles_in(nat, area, clip, size, pos, rep, BG_TILE_CAP, slack)
                        {
                            out.push((
                                DisplayItem::Image {
                                    rect: dest,
                                    clip,
                                    radii: cradii,
                                    image: pic.image.clone(),
                                    alpha: 1.0,
                                },
                                pos_tag,
                            ));
                        }
                    }
                }
            }
        }
        out
    }

    /// `background-clip: text`: o fundo de `s` sobre `rect` numa camada
    /// mascarada pelos glifos `texts`. Devolve os itens (na camada nova,
    /// filha da atual).
    fn clip_text_bg(
        &mut self,
        s: &ComputedStyle,
        rect: Rect,
        texts: Vec<DisplayItem>,
        key: Key,
    ) -> Vec<It> {
        if texts.is_empty() {
            return Vec::new();
        }
        let radii = s.radii(rect.w, rect.h);
        let bg = self.bg_items(s, rect, radii);
        if bg.is_empty() {
            return Vec::new();
        }
        let mut l = Layer::new(rect);
        l.mask = Some(Box::new(Mask {
            layers: vec![MaskLayer {
                image: MaskImage::Items(texts),
                tiles: Vec::new(),
                clip: rect,
                composite: MaskComposite::default(),
                luminance: false,
            }],
        }));
        let outer = self.layer;
        let id = self.open_layer(l);
        self.layer = outer;
        let (alpha, fixed) = (self.alpha, self.fixed_mode);
        bg.into_iter()
            .map(|(mut d, tag)| {
                d.fade(alpha);
                It {
                    key,
                    clip: None,
                    fixed,
                    layer: id,
                    d,
                    tag: tag.map(|(n, p)| (n, p, alpha.min(1.0))),
                }
            })
            .collect()
    }

    fn box_items(&self, s: &ComputedStyle, rect: Rect, key: Key) -> Vec<It> {
        let mut out = Vec::new();
        if !s.visible || rect.w <= 0.0 || rect.h <= 0.0 {
            return out;
        }
        let radii = s.radii(rect.w, rect.h);
        let (alpha, fixed, layer) = (self.alpha, self.fixed_mode, self.layer);
        let mut add_tagged = |mut d: DisplayItem, tag: Option<(NodeId, TagProp)>| {
            d.fade(alpha);
            out.push(It {
                key,
                clip: None,
                fixed,
                layer,
                d,
                tag: tag.map(|(n, p)| (n, p, alpha.min(1.0))),
            });
        };
        let (outer_sh, inset_sh) = shadow_items(s, rect, radii);
        outer_sh.into_iter().for_each(|(d, tag)| add_tagged(d, tag));
        // `background-clip: text`: o fundo vai numa camada mascarada pelo
        // texto (ver `clip_text_bg`), não aqui.
        if !s.bg_clip_text() {
            for (d, tag) in self.bg_items(s, rect, radii) {
                add_tagged(d, tag);
            }
        }
        for (d, tag) in inset_sh {
            add_tagged(d, tag);
        }
        if s.has_border() {
            add_tagged(
                border_item(rect, radii, s.border_width, s.border_colors()),
                tag_of(s, TagProp::Border),
            );
        }
        if let Some(d) = outline_item(s, rect, radii) {
            add_tagged(d, None);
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
        let (base, _) = self.line_box(s);
        // `list-style-image`: a imagem no lugar do marcador.
        if let Some(pic) = s
            .inh()
            .list_style_image
            .as_deref()
            .and_then(|u| self.images.get(u))
        {
            let (w, h) = (pic.width, pic.height);
            let r = Rect::new(cx - w - s.font_size * 0.5, cy + base - h, w, h);
            self.push(DisplayItem::Image {
                rect: r,
                clip: r,
                radii: Radii::default(),
                image: pic.image.clone(),
                alpha: 1.0,
            });
            return;
        }
        // `::marker` muda cor e fonte do marcador.
        let ms = s.pseudo(rush_style::PseudoElement::Marker).unwrap_or(s);
        let font = ms.font();
        let w = self.m.advance(&text, &font);
        let x = if s.inh().list_inside {
            cx
        } else {
            cx - w - font.size * 0.5
        };
        self.push_tagged(
            DisplayItem::Text {
                x,
                baseline: cy + base,
                text: text.into(),
                font,
                color: ms.color,
            },
            tag_of(s, TagProp::Color).filter(|_| ms.color == s.color),
        );
    }

    fn classify(&self, child: NodeId) -> Kind<'a> {
        match self.doc.data(child) {
            NodeData::Text(_) => Kind::Inline,
            NodeData::Element(_) => match self.style(child) {
                Some(cs) if cs.display == Display::None => Kind::Skip,
                Some(cs) if cs.is_out_of_flow() => Kind::Abs(cs.position == Position::Fixed),
                Some(cs) if cs.float != Float::None => Kind::Float,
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
        let mut loose: Vec<(NodeId, usize)> = Vec::new();
        for child in self.kids(node) {
            let kind = self.classify(child);
            // Células sem linha: juntas, formam uma linha anônima.
            let cell = matches!(&kind, Kind::Block(cs) if cs.display == Display::TableCell);
            if !loose.is_empty() && !cell && !self.blank(child) {
                cursor += pending + self.loose_row(&mut loose, s, x, cursor + pending, w);
                pending = 0.0;
            }
            if cell && (run.is_empty() || run.iter().all(|&n| self.blank(n))) {
                run.clear();
                loose.push((child, self.col_span(child)));
                continue;
            }
            match kind {
                Kind::Skip => {}
                Kind::Abs(fixed) => self.pend.push(Pending {
                    node: child,
                    x,
                    y: cursor + pending.max(0.0),
                    fixed,
                    layer: self.layer,
                }),
                // Flutuantes entram no trecho inline: ficam no topo dele e
                // encurtam as linhas ao lado (ver `collect`).
                Kind::Inline | Kind::Float => run.push(child),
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
                    let mut top = cursor + collapse(pending, mt);
                    if let Some(c) = self.clearance(cs.clear) {
                        top = top.max(c);
                    }
                    let h = if cs.display == Display::TableRow {
                        self.table_row(child, x, top, w)
                    } else if cs.is_bfc_root() && !self.floats.is_empty() {
                        // Raiz de BFC não se sobrepõe a flutuantes: fica ao lado.
                        let (t, bx, bw) = self.beside_floats(cs, top, x, w);
                        top = t;
                        self.block(child, bx, top, bw)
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
        if !loose.is_empty() {
            cursor += pending + self.loose_row(&mut loose, s, x, cursor + pending, w);
            pending = 0.0;
        }
        cursor += pending.max(0.0);
        cursor - y
    }

    /// Texto só de espaços (não separa as células de uma linha anônima).
    fn blank(&self, n: NodeId) -> bool {
        matches!(self.doc.data(n), NodeData::Text(t) if t.trim_ascii().is_empty())
            || matches!(self.doc.data(n), NodeData::Comment(_))
    }

    /// Linha anônima. Fora de uma tabela, a tabela também é anônima: as
    /// colunas têm a largura do conteúdo.
    fn loose_row(
        &mut self,
        cells: &mut Vec<(NodeId, usize)>,
        s: &ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let cells = std::mem::take(cells);
        let inside = matches!(
            s.display,
            Display::Table | Display::TableRowGroup | Display::TableRow
        );
        if inside {
            let min = self.cb_h.unwrap_or(0.0);
            return self.row_cells(cells, x, y, w, min, 0);
        }
        let mut cols = Vec::new();
        for (c, span) in &cells {
            let each = self.max_content(*c) / *span as f32;
            cols.resize(cols.len() + span, each);
        }
        let sum: f32 = cols.iter().sum();
        if sum > w && sum > 0.0 {
            cols.iter_mut().for_each(|c| *c *= w / sum);
        }
        self.table_cols.push(cols);
        let h = self.row_cells(cells, x, y, w, 0.0, 0);
        self.table_cols.pop();
        h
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
                if s.float != Float::None {
                    // O conteúdo do flutuante mexe em `static_pos`: guarda.
                    let (x, y) = self.static_pos;
                    self.place_float(node, s, x, y, avail);
                    self.static_pos = (x, y);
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
                let mut link = if &*e.tag == "a" {
                    match e.attr("href") {
                        Some(h) if !h.trim().is_empty() => {
                            let new_tab = e
                                .attr("target")
                                .is_some_and(|t| t.trim().eq_ignore_ascii_case("_blank"));
                            self.hrefs.push((h.trim().into(), new_tab));
                            self.href_up.push(link);
                            Some((self.hrefs.len() - 1) as u32)
                        }
                        _ => link,
                    }
                } else {
                    link
                };
                // Caixa pedida pelo motor num elemento inline (`:hover` em
                // links de texto): uma área por fragmento.
                if s.anchor {
                    self.hrefs.push((rush_style::anchor_href(node), false));
                    self.href_up.push(link);
                    link = Some((self.hrefs.len() - 1) as u32);
                }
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
        // Linhas ao lado de flutuantes ficam mais curtas (estimadas com a
        // altura de linha do bloco).
        let lh = self.line_h(cs);
        let mut widths = self.line_widths(x, y, w, lh);
        let indent = cs.inh().text_indent.map_or(0.0, |l| l.or_zero(w));
        if indent != 0.0 {
            if widths.is_empty() {
                widths.push((w - indent).max(0.0));
            } else {
                widths[0] = (widths[0] - indent).max(0.0);
            }
        }
        Stats::bump(&self.stats.lines);
        let mut done = break_lines(self.m, &pieces, w, &widths, cs, &mut atomics);
        // `text-wrap: balance`: a menor largura que mantém o número de
        // linhas (o Chrome só equilibra blocos de até 6 linhas).
        if cs.text_balance && widths.is_empty() && (2..=6).contains(&done.len()) && w > 0.0 {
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
                if break_lines(self.m, &pieces, mid, &[], cs, &mut scratch).len() <= n {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            if hi < widest {
                atomics.clear();
                done = break_lines(self.m, &pieces, hi, &[], cs, &mut atomics);
            }
        }
        // `-webkit-line-clamp`: corta no número máximo de linhas e marca a última para reticências.
        let mut clamped = false;
        if let Some(max_lines) = cs.ext().line_clamp {
            let max_lines = max_lines as usize;
            if max_lines > 0 && done.len() > max_lines {
                done.truncate(max_lines);
                clamped = true;
            }
        }
        let ellipsis_overflow = cs.overflow[0] && cs.ext().text_overflow_ellipsis;
        let last_idx = done.len().saturating_sub(1);
        let mut cy = y;
        for (i, line) in done.iter().enumerate() {
            let (mut lx, mut lw) = if i == 0 && indent != 0.0 && widths.len() == 1 {
                (x + indent, (w - indent).max(0.0))
            } else {
                match widths.get(i) {
                    Some(&lw) => {
                        let (l, r) = self.float_band(cy, lh, x, x + w);
                        if i == 0 && indent != 0.0 {
                            (l + indent, lw.min((r - l - indent).max(0.0)).max(0.0))
                        } else {
                            (l, lw.min(r - l).max(0.0))
                        }
                    }
                    None => (x, w),
                }
            };
            let force_ell = clamped && i == last_idx;
            let line_w = line.last().map_or(0.0, |f| f.x + f.w);
            if force_ell || (ellipsis_overflow && line_w > lw + 0.5) {
                cy += self.emit_line_ellipsis(line, &atomics, cs, lx, cy, lw, force_ell);
            } else {
                cy += self.emit_line(line, &atomics, cs, lx, cy, lw);
            }
            let _ = (&mut lx, &mut lw);
        }
        cy - y
    }

    // ------------------------------------------------------------- flutuantes

    /// Faixa livre [l, r) de [x0, x1) entre os flutuantes na altura y..y+h.
    fn float_band(&self, y: f32, h: f32, x0: f32, x1: f32) -> (f32, f32) {
        let (mut l, mut r) = (x0, x1);
        let h = h.max(0.01);
        for f in &self.floats {
            if f.top < y + h && f.bottom > y {
                if f.left {
                    l = l.max(f.x1);
                } else {
                    r = r.min(f.x0);
                }
            }
        }
        (l, r.max(l))
    }

    /// Onde `clear` empurra uma caixa: o fundo dos flutuantes do lado pedido.
    fn clearance(&self, c: Clear) -> Option<f32> {
        if c == Clear::None {
            return None;
        }
        self.floats
            .iter()
            .filter(|f| match c {
                Clear::Left => f.left,
                Clear::Right => !f.left,
                _ => true,
            })
            .map(|f| f.bottom)
            .reduce(f32::max)
    }

    /// Larguras das linhas que começam em `y` (altura `lh` cada) enquanto
    /// algum flutuante as encurta; vazio se nenhum alcança o bloco.
    fn line_widths(&self, x: f32, y: f32, w: f32, lh: f32) -> Vec<f32> {
        let reach = self
            .floats
            .iter()
            .filter(|f| f.bottom > y && f.x0 < x + w && f.x1 > x)
            .map(|f| f.bottom)
            .fold(y, f32::max);
        if reach <= y || lh <= 0.0 {
            return Vec::new();
        }
        let n = (((reach - y) / lh).ceil() as usize).min(1000);
        (0..n)
            .map(|i| {
                let (l, r) = self.float_band(y + i as f32 * lh, lh, x, x + w);
                r - l
            })
            .collect()
    }

    /// Posição de uma raiz de BFC (bloco com `overflow`, `flow-root`...) que
    /// não pode passar por baixo dos flutuantes: (topo, x, largura).
    fn beside_floats(&self, cs: &ComputedStyle, top: f32, x: f32, w: f32) -> (f32, f32, f32) {
        let need = if cs.width.is_auto() {
            0.0
        } else {
            let hz = self.horizontal(cs, w);
            hz.ml + hz.bp() + hz.w + hz.mr
        };
        let mut top = top;
        for _ in 0..64 {
            let (l, r) = self.float_band(top, 1.0, x, x + w);
            if r - l >= need - 0.01 || (l <= x && r >= x + w) {
                return (top, l, r - l);
            }
            match self
                .floats
                .iter()
                .filter(|f| f.top <= top + 1.0 && f.bottom > top)
                .map(|f| f.bottom)
                .reduce(f32::min)
            {
                Some(b) => top = b,
                None => break,
            }
        }
        (top, x, w)
    }

    /// Diagrama um `float` e o encaixa a partir de `y` na faixa [x, x+w),
    /// o mais alto possível e encostado no seu lado.
    fn place_float(&mut self, node: NodeId, cs: &ComputedStyle, x: f32, y: f32, w: f32) {
        let a = if self.is_replaced(node) {
            self.atomic_block(node, cs, w)
        } else {
            // Largura "shrink-to-fit"; `Force` faz as % dos filhos valerem
            // contra a própria caixa (e não contra a faixa toda).
            let from = self.mark();
            let hz = self.horizontal(cs, w);
            let bw = if matches!(cs.width, Len::Auto | Len::Fit) {
                (self.max_content(node) - hz.ml - hz.mr).min(w - hz.ml - hz.mr)
            } else {
                hz.w + hz.bp()
            }
            .max(0.0);
            let mt = cs.margin[TOP].or_zero(w);
            let mb = cs.margin[BOTTOM].or_zero(w);
            let force = Force {
                w: Some(bw),
                h: None,
            };
            let h = self.block_ex(node, hz.ml, mt, w, force);
            Atomic {
                w: hz.ml + bw + hz.mr,
                h: mt + h + mb,
                from,
                to: self.mark(),
            }
        };
        let left = cs.float != Float::Right;
        let mut y = y;
        if let Some(c) = self.clearance(cs.clear) {
            y = y.max(c);
        }
        // Um flutuante não sobe acima de um anterior.
        if let Some(f) = self.floats.last() {
            y = y.max(f.top);
        }
        let mut fx = if left { x } else { x + w - a.w };
        for _ in 0..64 {
            let (l, r) = self.float_band(y, a.h, x, x + w);
            fx = if left { l } else { r - a.w };
            if r - l >= a.w - 0.01 || (l <= x && r >= x + w) {
                break;
            }
            // Não cabe: desce até o próximo fim de flutuante na faixa.
            match self
                .floats
                .iter()
                .filter(|f| f.top < y + a.h.max(0.01) && f.bottom > y)
                .map(|f| f.bottom)
                .reduce(f32::min)
            {
                Some(b) => y = b,
                None => break,
            }
        }
        self.shift(a.from, Some(a.to), fx, y);
        self.floats.push(FloatBox {
            left,
            x0: fx,
            x1: fx + a.w,
            top: y,
            bottom: y + a.h,
        });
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
        let has_bidi = cs.inh().rtl
            || frags.iter().any(|f| match &f.kind {
                FragKind::Text { text, s, .. } => {
                    s.inh().rtl || rush_unicode::bidi::needs_bidi(text)
                }
                FragKind::Atomic { .. } => false,
            });
        if has_bidi && !frags.is_empty() {
            self.emit_line_bidi(frags, atomics, cs, x + off, y, baseline, line_h);
            return line_h;
        }
        for f in frags {
            let fx = x + off + f.x;
            match &f.kind {
                FragKind::Text { text, s, link, bg } => {
                    self.emit_text_frag(fx, y, f.w, baseline, line_h, text, s, *link, *bg);
                }
                FragKind::Atomic { idx, link } => {
                    self.emit_atomic_frag(fx, baseline, atomics[*idx], *link);
                }
            }
        }
        line_h
    }

    /// Emite uma linha truncada com reticências (`text-overflow: ellipsis` ou
    /// `-webkit-line-clamp`) quando o conteúdo excede `w` (ou `force` = true).
    #[allow(clippy::too_many_arguments)]
    fn emit_line_ellipsis(
        &mut self,
        frags: &[Frag<'a>],
        atomics: &[Atomic],
        cs: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        force: bool,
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
        let ell = "\u{2026}";
        let ell_font = cs.font();
        let ell_w = self.m.advance(ell, &ell_font);
        let budget = (w - ell_w).max(0.0);
        let mut ell_x = x;
        let mut ell_style = cs;
        let mut ell_link = None;
        let mut emitted_ell = false;

        for f in frags {
            if f.x >= budget {
                break;
            }
            let fx = x + f.x;
            match &f.kind {
                FragKind::Text { text, s, link, bg } => {
                    ell_style = s;
                    ell_link = *link;
                    if f.x + f.w <= budget {
                        self.emit_text_frag(fx, y, f.w, baseline, line_h, text, s, *link, *bg);
                        ell_x = fx + f.w;
                    } else {
                        let rem = (budget - f.x).max(0.0);
                        let font = s.font();
                        let mut end = 0usize;
                        let mut cur_w = 0.0f32;
                        for (idx, ch) in text.char_indices() {
                            let next_end = idx + ch.len_utf8();
                            let nw = self.m.advance(&text[..next_end], &font);
                            if nw > rem {
                                break;
                            }
                            end = next_end;
                            cur_w = nw;
                        }
                        let prefix = text[..end].trim_end();
                        let pw = if prefix.len() == end {
                            cur_w
                        } else {
                            self.m.advance(prefix, &font)
                        };
                        if !prefix.is_empty() {
                            self.emit_text_frag(fx, y, pw, baseline, line_h, prefix, s, *link, *bg);
                        }
                        ell_x = fx + pw;
                        self.emit_text_frag(
                            ell_x, y, ell_w, baseline, line_h, ell, s, *link, false,
                        );
                        emitted_ell = true;
                        break;
                    }
                }
                FragKind::Atomic { idx, link } => {
                    if f.x + f.w <= budget {
                        self.emit_atomic_frag(fx, baseline, atomics[*idx], *link);
                        ell_x = fx + f.w;
                    } else {
                        break;
                    }
                }
            }
        }
        if !emitted_ell && (force || frags.last().is_some_and(|f| f.x + f.w > w + 0.5)) {
            self.emit_text_frag(
                ell_x, y, ell_w, baseline, line_h, ell, ell_style, ell_link, false,
            );
        }
        line_h
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_text_frag(
        &mut self,
        fx: f32,
        y: f32,
        w: f32,
        baseline: f32,
        line_h: f32,
        text: &str,
        s: &'a ComputedStyle,
        link: Option<u32>,
        bg: bool,
    ) {
        if s.visible {
            let bg_tag = tag_of(s, TagProp::Background);
            if bg && (!s.background.is_transparent() || bg_tag.is_some()) {
                self.push_tagged(
                    DisplayItem::Rect {
                        rect: Rect::new(fx, y, w, line_h),
                        color: s.background,
                    },
                    bg_tag,
                );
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
            // `-webkit-text-fill-color` troca a cor dos glifos e, como no
            // Chrome, a dos traços de `text-decoration`.
            let fill = s.inh().text_fill_color;
            let fg_tag = tag_of(s, TagProp::Color).filter(|_| fill.is_none());
            if s.bg_clip_text() && s.display == Display::Inline {
                // Fundo recortado pelos glifos deste pedaço.
                let glyphs = DisplayItem::Text {
                    x: fx,
                    baseline,
                    text: text.into(),
                    font,
                    color: Color::BLACK,
                };
                let key = self.key;
                let area = Rect::new(fx, y, w, line_h);
                let items = self.clip_text_bg(s, area, vec![glyphs], key);
                self.items.extend(items);
            }
            self.push_tagged(
                DisplayItem::Text {
                    x: fx,
                    baseline,
                    text: text.into(),
                    font,
                    color: fill.unwrap_or(s.color).fade(fade),
                },
                fg_tag,
            );
            if let Some(t) = self.items.last_mut().and_then(|it| it.tag.as_mut()) {
                t.2 *= fade.clamp(0.0, 1.0);
            }
            self.text_stroke(fx, baseline, text, font, s, fade);
            let thick = (s.font_size / 14.0).max(1.0);
            if s.decoration & UNDERLINE != 0 {
                let uy = baseline + (s.font_size * 0.12).max(1.0);
                self.push_tagged(
                    DisplayItem::Rect {
                        rect: Rect::new(fx, uy, w, thick),
                        color: fill.unwrap_or(s.color),
                    },
                    fg_tag,
                );
            }
            if s.decoration & LINE_THROUGH != 0 {
                let ly = baseline - s.font_size * 0.3;
                self.push_tagged(
                    DisplayItem::Rect {
                        rect: Rect::new(fx, ly, w, thick),
                        color: fill.unwrap_or(s.color),
                    },
                    fg_tag,
                );
            }
        }
        if let Some(l) = link {
            self.push_links(l, Rect::new(fx, y, w, line_h));
        }
    }

    fn emit_atomic_frag(&mut self, fx: f32, baseline: f32, a: Atomic, link: Option<u32>) {
        let (dx, dy) = (fx, baseline - a.h);
        self.shift(a.from, Some(a.to), dx, dy);
        if let Some(l) = link {
            self.push_links(l, Rect::new(dx, dy, a.w, a.h));
        }
    }

    /// Reordenação bidirecional (UAX #9) de uma linha e emissão visual da
    /// esquerda para a direita.
    #[allow(clippy::too_many_arguments)]
    fn emit_line_bidi(
        &mut self,
        frags: &[Frag<'a>],
        atomics: &[Atomic],
        cs: &ComputedStyle,
        x0: f32,
        y: f32,
        baseline: f32,
        line_h: f32,
    ) {
        #[derive(Clone, Copy)]
        enum BItem<'a> {
            Char {
                ch: char,
                s: &'a ComputedStyle,
                link: Option<u32>,
                bg: bool,
            },
            Gap {
                w: f32,
            },
            Atomic {
                idx: usize,
                w: f32,
                link: Option<u32>,
            },
        }

        let mut items: Vec<BItem<'a>> = Vec::new();
        let mut chars: Vec<char> = Vec::new();
        let mut cur_x = 0.0f32;
        for f in frags {
            if f.x > cur_x + 0.01 {
                items.push(BItem::Gap { w: f.x - cur_x });
                chars.push(' ');
            }
            match &f.kind {
                FragKind::Text { text, s, link, bg } => {
                    for ch in text.chars() {
                        items.push(BItem::Char {
                            ch,
                            s,
                            link: *link,
                            bg: *bg,
                        });
                        chars.push(ch);
                    }
                }
                FragKind::Atomic { idx, link } => {
                    items.push(BItem::Atomic {
                        idx: *idx,
                        w: atomics[*idx].w,
                        link: *link,
                    });
                    chars.push('\u{FFFC}');
                }
            }
            cur_x = f.x + f.w;
        }
        if chars.is_empty() {
            return;
        }
        let line_str: String = chars.iter().collect();
        let cls = rush_unicode::bidi::classes(&line_str);
        let base = if cs.inh().rtl { Some(1) } else { Some(0) };
        let para = rush_unicode::bidi::resolve(&chars, &cls, base);
        let levels = rush_unicode::bidi::line_levels(&cls, &para, 0..chars.len());
        let vruns = rush_unicode::bidi::visual_runs(&levels);

        let is_bidi_ctrl = |c: char| {
            matches!(
                c,
                '\u{200E}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
        };

        let mut vx = x0;
        for (rs, re, level) in vruns {
            if level % 2 == 0 {
                // Trecho LTR: agrupa caracteres contíguos do mesmo estilo.
                let mut i = rs;
                while i < re {
                    match items[i] {
                        BItem::Gap { w } => {
                            vx += w;
                            i += 1;
                        }
                        BItem::Atomic { idx, w, link } => {
                            self.emit_atomic_frag(vx, baseline, atomics[idx], link);
                            vx += w;
                            i += 1;
                        }
                        BItem::Char { ch, s, link, bg } => {
                            let mut txt = String::new();
                            if !is_bidi_ctrl(ch) {
                                txt.push(ch);
                            }
                            let mut j = i + 1;
                            while j < re {
                                match items[j] {
                                    BItem::Char {
                                        ch: c2,
                                        s: s2,
                                        link: l2,
                                        bg: b2,
                                    } if std::ptr::eq(s2, s) && l2 == link && b2 == bg => {
                                        if !is_bidi_ctrl(c2) {
                                            txt.push(c2);
                                        }
                                        j += 1;
                                    }
                                    _ => break,
                                }
                            }
                            if !txt.is_empty() {
                                let w = self.m.advance(&txt, &s.font());
                                self.emit_text_frag(vx, y, w, baseline, line_h, &txt, s, link, bg);
                                vx += w;
                            }
                            i = j;
                        }
                    }
                }
            } else {
                // Trecho RTL: agrupa palavras do mesmo script RTL em ordem lógica
                // (para o `rush-text` moldar e espelhar a palavra), e emite as
                // unidades da direita para a esquerda visualmente.
                enum Unit<'a> {
                    Gap(f32),
                    Atomic(usize, f32, Option<u32>),
                    Text {
                        txt: String,
                        s: &'a ComputedStyle,
                        link: Option<u32>,
                        bg: bool,
                    },
                }
                let mut units: Vec<Unit<'a>> = Vec::new();
                let mut i = rs;
                while i < re {
                    match items[i] {
                        BItem::Gap { w } => {
                            units.push(Unit::Gap(w));
                            i += 1;
                        }
                        BItem::Atomic { idx, w, link } => {
                            units.push(Unit::Atomic(idx, w, link));
                            i += 1;
                        }
                        BItem::Char { ch, s, link, bg } => {
                            if is_bidi_ctrl(ch) {
                                i += 1;
                                continue;
                            }
                            if ch.is_whitespace() {
                                units.push(Unit::Text {
                                    txt: ch.to_string(),
                                    s,
                                    link,
                                    bg,
                                });
                                i += 1;
                                continue;
                            }
                            let sc = rush_unicode::script(ch);
                            if !sc.is_rtl() {
                                let mch = rush_unicode::mirror(ch).unwrap_or(ch);
                                units.push(Unit::Text {
                                    txt: mch.to_string(),
                                    s,
                                    link,
                                    bg,
                                });
                                i += 1;
                                continue;
                            }
                            let mut txt = String::new();
                            txt.push(ch);
                            let mut j = i + 1;
                            while j < re {
                                match items[j] {
                                    BItem::Char {
                                        ch: c2,
                                        s: s2,
                                        link: l2,
                                        bg: b2,
                                    } if std::ptr::eq(s2, s)
                                        && l2 == link
                                        && b2 == bg
                                        && !c2.is_whitespace() =>
                                    {
                                        if is_bidi_ctrl(c2) {
                                            j += 1;
                                            continue;
                                        }
                                        let sc2 = rush_unicode::script(c2);
                                        let same_or_mark = sc2 == sc
                                            || (sc2.is_neutral()
                                                && matches!(
                                                    rush_unicode::general_category(c2),
                                                    rush_unicode::GeneralCategory::Mn
                                                        | rush_unicode::GeneralCategory::Mc
                                                ));
                                        if !same_or_mark {
                                            break;
                                        }
                                        txt.push(c2);
                                        j += 1;
                                    }
                                    _ => break,
                                }
                            }
                            units.push(Unit::Text { txt, s, link, bg });
                            i = j;
                        }
                    }
                }
                for u in units.into_iter().rev() {
                    match u {
                        Unit::Gap(w) => vx += w,
                        Unit::Atomic(idx, w, link) => {
                            self.emit_atomic_frag(vx, baseline, atomics[idx], link);
                            vx += w;
                        }
                        Unit::Text { txt, s, link, bg } => {
                            let w = self.m.advance(&txt, &s.font());
                            self.emit_text_frag(vx, y, w, baseline, line_h, &txt, s, link, bg);
                            vx += w;
                        }
                    }
                }
            }
        }
    }

    /// Áreas de um fragmento inline: o link mais interno e as caixas pedidas
    /// pelo motor de todos os elementos inline que o contêm (de fora para
    /// dentro: `link_at` acha o mais interno).
    fn push_links(&mut self, l: u32, rect: Rect) {
        let mut chain: Vec<(Box<str>, bool)> = Vec::new();
        let mut real = false;
        let mut cur = Some(l);
        while let Some(i) = cur {
            let (h, new_tab) = &self.hrefs[i as usize];
            let anchor = rush_style::anchor_node(h).is_some();
            if anchor || !real {
                chain.push((h.clone(), *new_tab));
                real |= !anchor;
            }
            cur = self.href_up[i as usize];
        }
        for (href, new_tab) in chain.into_iter().rev() {
            self.links.push(LinkArea {
                rect,
                href,
                new_tab,
            });
        }
    }

    /// `-webkit-text-stroke`: o contorno dos glifos, por cima do
    /// preenchimento, numa camada cujo filtro troca o alfa pelo anel.
    fn text_stroke(
        &mut self,
        x: f32,
        baseline: f32,
        text: &str,
        font: FontSpec,
        s: &ComputedStyle,
        fade: f32,
    ) {
        let width = s.inh().text_stroke_width;
        let color = s.inh().text_stroke_color.unwrap_or(s.color).fade(fade);
        if width <= 0.0 || color.is_transparent() || text.trim().is_empty() {
            return;
        }
        let saved = self.layer;
        let mut l = Layer::new(Rect::default());
        l.filters.push(Filter::Stroke { width, color });
        self.open_layer(l);
        self.push(DisplayItem::Text {
            x,
            baseline,
            text: text.into(),
            font,
            color: Color::BLACK,
        });
        self.layer = saved;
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
            Some("img" | "svg" | "video" | "audio" | "iframe" | "canvas" | "embed" | "object")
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
            "audio" => (Some(w.unwrap_or(300.0)), Some(h.unwrap_or(40.0)), None),
            "video" => {
                let key = format!("__video:{}", node.0);
                if let Some(p) = self.images.get(key.as_str()) {
                    let ratio = p.width / p.height.max(1e-3);
                    return match (w, h) {
                        (Some(w), Some(h)) => (Some(w), Some(h), Some(w / h)),
                        (Some(w), None) => (Some(w), Some(w / ratio), Some(ratio)),
                        (None, Some(h)) => (Some(h * ratio), Some(h), Some(ratio)),
                        (None, None) => (Some(p.width), Some(p.height), Some(ratio)),
                    };
                }
                (
                    Some(w.unwrap_or(300.0)),
                    Some(h.unwrap_or(150.0)),
                    Some(w.unwrap_or(300.0) / h.unwrap_or(150.0)),
                )
            }
            // Sem proporção própria: `width: 100%` sozinho deixa 150 px de
            // altura, como nos outros navegadores.
            "iframe" => (Some(w.unwrap_or(300.0)), Some(h.unwrap_or(150.0)), None),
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
        // Curva da content box: os raios da borda recuados por borda e padding.
        let radii = s.radii(border.w, border.h).shrink([
            content.y - border.y,
            border.right() - content.right(),
            border.bottom() - content.bottom(),
            content.x - border.x,
        ]);
        let Some(e) = self.doc.element(node) else {
            return;
        };
        match &*e.tag {
            "img" => {
                if let Some(pic) = img_key(e).and_then(|k| self.images.get(k)) {
                    self.paint_fit_image(pic, s, content, radii);
                }
            }
            "video" => {
                self.push(DisplayItem::RoundRect {
                    rect: content,
                    radii,
                    color: Color::rgb(18, 18, 22),
                });
                let poster = e
                    .attr("poster")
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .and_then(|k| self.images.get(k));
                if let Some(pic) = poster {
                    self.paint_fit_image(pic, s, content, radii);
                }
                let key = format!("__video:{}", node.0);
                let frame = self.images.get(key.as_str());
                if let Some(pic) = frame {
                    self.paint_fit_image(pic, s, content, radii);
                }
                if e.attr("controls").is_some() {
                    self.paint_media_controls(node, content, true);
                } else if poster.is_none() && frame.is_none() {
                    let d = content.w.min(content.h).clamp(16.0, 44.0);
                    let cx = content.x + content.w / 2.0;
                    let cy = content.y + content.h / 2.0;
                    self.push(DisplayItem::RoundRect {
                        rect: Rect::new(cx - d / 2.0, cy - d / 2.0, d, d),
                        radii: Radii::uniform(d / 2.0),
                        color: Color::rgba(0, 0, 0, 150),
                    });
                    let tw = (d * 0.36).max(6.0);
                    for col in 0..=tw as i32 {
                        let frac = col as f32 / tw;
                        let half = (tw * 0.58 * (1.0 - frac)).max(1.0);
                        self.push(DisplayItem::Rect {
                            rect: Rect::new(
                                cx - tw * 0.35 + col as f32,
                                cy - half,
                                1.5,
                                half * 2.0,
                            ),
                            color: Color::WHITE,
                        });
                    }
                }
            }
            "audio" => {
                if e.attr("controls").is_some() {
                    self.paint_media_controls(node, content, false);
                }
            }
            "iframe" => {
                if let Some(live) = self.frames.and_then(|f| f.get(&node)?.live) {
                    if content.w >= 1.0 && content.h >= 1.0 {
                        self.push(DisplayItem::Frame {
                            rect: content,
                            radii,
                            id: node.0,
                            opaque: live.opaque,
                            alpha: 1.0,
                        });
                    }
                } else if let Some(sub) = self.frames.and_then(|f| f.get(&node)) {
                    let mark = self.mark();
                    let ctx = rush_style::StyleContext {
                        viewport_w: content.w,
                        viewport_h: content.h,
                        dark: false,
                    };
                    let sub_styles = rush_style::compute_styles(&sub.doc, &sub.sheets, &ctx);
                    let sub_tree = layout_with(
                        &sub.doc,
                        &sub_styles,
                        content.w,
                        content.h,
                        self.m,
                        &sub.images,
                    );
                    self.push(DisplayItem::Rect {
                        rect: content,
                        color: sub_tree.background,
                    });
                    for mut it in sub_tree.items.into_iter().chain(sub_tree.fixed) {
                        it.translate(content.x, content.y);
                        self.push(it);
                    }
                    self.clip_since(mark, content);
                }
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
                let key = (
                    svg_hash(self.doc, node),
                    pw,
                    ph,
                    u32::from_be_bytes([c.r, c.g, c.b, c.a]),
                );
                let t = std::time::Instant::now();
                let image = svg_raster(key, || rush_svg::rasterize(self.doc, node, pw, ph, c));
                self.stats
                    .svg_us
                    .set(self.stats.svg_us.get() + t.elapsed().as_micros() as u32);
                self.push_tagged(
                    DisplayItem::Image {
                        rect: content,
                        clip: content,
                        radii,
                        image,
                        alpha: 1.0,
                    },
                    tag_of(s, TagProp::Svg(node)),
                );
            }
            "canvas" => {
                let key = format!("__canvas:{}", node.0);
                let Some(pic) = self.images.get(key.as_str()) else {
                    return;
                };
                self.push(DisplayItem::Image {
                    rect: content,
                    clip: content,
                    radii,
                    image: pic.image.clone(),
                    alpha: 1.0,
                });
            }
            _ => {}
        }
    }

    fn paint_fit_image(&mut self, pic: &Picture, s: &ComputedStyle, content: Rect, radii: Radii) {
        let (iw, ih) = (pic.width.max(1e-3), pic.height.max(1e-3));
        let pos = s
            .ext()
            .object_position
            .unwrap_or([BgPos::CENTER, BgPos::CENTER]);
        // O SVG se ajusta ao próprio `viewBox` dentro da caixa (`fill`).
        let fit = match s.object_fit {
            ObjectFit::Fill if pic.svg_meet => ObjectFit::Contain,
            f => f,
        };
        let dest = match fit {
            ObjectFit::Fill => content,
            fit => {
                let k = match fit {
                    ObjectFit::Cover => (content.w / iw).max(content.h / ih),
                    ObjectFit::Contain => (content.w / iw).min(content.h / ih),
                    _ => 1.0,
                };
                let (w, h) = (iw * k, ih * k);
                Rect::new(
                    content.x + pos[0].offset(content.w, w),
                    content.y + pos[1].offset(content.h, h),
                    w,
                    h,
                )
            }
        };
        self.push(DisplayItem::Image {
            rect: dest,
            clip: content,
            radii,
            image: pic.image.clone(),
            alpha: 1.0,
        });
    }

    /// O que um controle de formulário mostra (texto, largura intrínseca do
    /// conteúdo, linhas e o desenho nativo). `None`: não aparece.
    fn control_info(&self, node: NodeId, e: &ElementData, s: &ComputedStyle) -> Option<Control> {
        let ty = e.attr("type").unwrap_or("text").to_ascii_lowercase();
        let font = s.font();
        let char_w = self.m.advance("0", &font);
        let native = !s.ext().appearance_none;
        let mut c = Control {
            node,
            label: String::new(),
            content_w: 0.0,
            rows: 1.0,
            placeholder: false,
            kind: CtlKind::Text,
        };
        match &*e.tag {
            "input" => match ty.as_str() {
                "hidden" | "image" | "file" => return None,
                "checkbox" | "radio" => {
                    let checked = e.attr("checked").is_some();
                    c.kind = if native {
                        CtlKind::Check {
                            radio: ty == "radio",
                            checked,
                        }
                    } else {
                        CtlKind::Plain
                    };
                    c.content_w = if native { 13.0 } else { 0.0 };
                }
                "range" => {
                    let num = |n: &str, d: f32| {
                        e.attr(n)
                            .and_then(|v| v.trim().parse::<f32>().ok())
                            .unwrap_or(d)
                    };
                    let (lo, hi) = (num("min", 0.0), num("max", 100.0));
                    let v = num("value", (lo + hi) / 2.0);
                    let frac = if hi > lo {
                        ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    c.kind = if native {
                        CtlKind::Range { frac }
                    } else {
                        CtlKind::Plain
                    };
                    c.content_w = 129.0;
                }
                "color" => {
                    c.kind = CtlKind::Swatch(
                        e.attr("value")
                            .and_then(|v| {
                                let h = v.trim().strip_prefix('#')?;
                                let n = u32::from_str_radix(h, 16).ok().filter(|_| h.len() == 6)?;
                                Some(Color::rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
                            })
                            .unwrap_or(Color::BLACK),
                    );
                    c.content_w = 44.0;
                }
                "submit" | "button" | "reset" => {
                    let default = match ty.as_str() {
                        "submit" => "Enviar",
                        "reset" => "Redefinir",
                        _ => "",
                    };
                    c.label = e.attr("value").unwrap_or(default).to_string();
                    c.content_w = self.m.advance(&c.label, &font);
                    c.kind = CtlKind::Button;
                }
                _ => {
                    c.label = match e.attr("value").filter(|v| !v.is_empty()) {
                        Some(v) if ty == "password" => "•".repeat(v.chars().count()),
                        Some(v) => v.to_string(),
                        None => {
                            c.placeholder = true;
                            e.attr("placeholder").unwrap_or("").to_string()
                        }
                    };
                    let size = e
                        .attr("size")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(20.0);
                    c.content_w = size * char_w;
                }
            },
            "textarea" => {
                let cols = e
                    .attr("cols")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(20.0);
                c.rows = e
                    .attr("rows")
                    .and_then(|v| v.parse::<f32>().ok())
                    .unwrap_or(2.0);
                let text = e
                    .attr("value")
                    .map(str::to_string)
                    .unwrap_or_else(|| self.doc.text_content(node));
                c.label = text.lines().next().unwrap_or("").to_string();
                if c.label.is_empty() {
                    c.placeholder = true;
                    c.label = e.attr("placeholder").unwrap_or("").to_string();
                }
                c.content_w = cols * char_w;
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
                c.label = chosen
                    .map(|o| doc.text_content(o).trim().to_string())
                    .unwrap_or_default();
                let widest = opts
                    .iter()
                    .map(|&o| self.m.advance(doc.text_content(o).trim(), &font))
                    .fold(0.0f32, f32::max);
                // Espaço da seta (como no Chrome: ~20px à direita).
                c.content_w = widest + if native { 20.0 } else { 0.0 };
                c.kind = if native {
                    CtlKind::Select
                } else {
                    CtlKind::Text
                };
            }
        }
        Some(c)
    }

    /// Desenha o conteúdo de um controle (texto, marca, trilho...) na
    /// content box `content`.
    fn control_paint(&mut self, c: &Control, s: &ComputedStyle, content: Rect, centered: bool) {
        let accent = s.inh().accent_color.unwrap_or(Color::rgb(0x00, 0x75, 0xff));
        let font = s.font();
        match c.kind {
            CtlKind::Check { radio, checked } => {
                let size = content.w.min(content.h).max(0.0);
                let r = Rect::new(
                    content.x + (content.w - size) / 2.0,
                    content.y + (content.h - size) / 2.0,
                    size,
                    size,
                );
                let radius = if radio { size / 2.0 } else { 2.0 };
                let edge = if checked {
                    accent
                } else {
                    Color::rgb(0x76, 0x76, 0x76)
                };
                self.push(DisplayItem::RoundRect {
                    rect: r,
                    radii: Radii::uniform(radius),
                    color: edge,
                });
                let fill = if checked && !radio {
                    accent
                } else {
                    Color::WHITE
                };
                self.push(DisplayItem::RoundRect {
                    rect: r.inset(1.0),
                    radii: Radii::uniform((radius - 1.0).max(0.0)),
                    color: fill,
                });
                if checked && radio {
                    let k = size * 0.27;
                    self.push(DisplayItem::RoundRect {
                        rect: r.inset(size / 2.0 - k),
                        radii: Radii::uniform(k),
                        color: accent,
                    });
                } else if checked {
                    // Marca de seleção: dois traços brancos.
                    let u = size / 13.0;
                    let pts = [(3.0, 6.5), (5.5, 9.0), (10.0, 4.0)];
                    for w in pts.windows(2) {
                        let (a, b) = (w[0], w[1]);
                        let steps = 8;
                        for i in 0..=steps {
                            let t = i as f32 / steps as f32;
                            let (px, py) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                            self.push(DisplayItem::RoundRect {
                                rect: Rect::new(
                                    r.x + (px - 0.9) * u,
                                    r.y + (py - 0.9) * u,
                                    1.8 * u,
                                    1.8 * u,
                                ),
                                radii: Radii::uniform(0.9 * u),
                                color: Color::WHITE,
                            });
                        }
                    }
                }
            }
            CtlKind::Range { frac } => {
                let th = 16.0f32.min(content.h);
                let cy = content.y + content.h / 2.0;
                let track = Rect::new(content.x, cy - 2.0, content.w, 4.0);
                self.push(DisplayItem::RoundRect {
                    rect: track,
                    radii: Radii::uniform(2.0),
                    color: Color::rgb(0xb2, 0xb2, 0xb2),
                });
                self.push(DisplayItem::RoundRect {
                    rect: track.inset(1.0),
                    radii: Radii::uniform(1.0),
                    color: Color::rgb(0xef, 0xef, 0xef),
                });
                let tx = content.x + (content.w - th) * frac;
                self.push(DisplayItem::RoundRect {
                    rect: Rect::new(content.x, cy - 2.0, tx - content.x + th / 2.0, 4.0),
                    radii: Radii::uniform(2.0),
                    color: accent,
                });
                self.push(DisplayItem::RoundRect {
                    rect: Rect::new(tx, cy - th / 2.0, th, th),
                    radii: Radii::uniform(th / 2.0),
                    color: accent,
                });
            }
            CtlKind::Swatch(col) => {
                let r = content.inset(2.0);
                self.push(DisplayItem::Rect {
                    rect: r,
                    color: Color::rgb(0x76, 0x76, 0x76),
                });
                self.push(DisplayItem::Rect {
                    rect: r.inset(1.0),
                    color: col,
                });
            }
            CtlKind::Plain => {}
            CtlKind::Text | CtlKind::Button | CtlKind::Select => {
                if c.kind == CtlKind::Select {
                    // Seta do Chrome: um "v" fino à direita.
                    let col = s.color;
                    let (ax, ay) = (content.right() - 11.0, content.y + content.h / 2.0 - 2.0);
                    for i in 0..=8 {
                        let f = i as f32;
                        self.push(DisplayItem::Rect {
                            rect: Rect::new(ax + f, ay + f.min(8.0 - f) * 0.6, 1.3, 1.3),
                            color: col,
                        });
                    }
                }
                let (base, lh) = self.line_box(s);
                let has_caret = if c.kind == CtlKind::Text {
                    rush_style::caret().filter(|(n, _)| *n == c.node)
                } else {
                    None
                };
                let ty = if centered && c.rows <= 1.0 {
                    content.y + (content.h - lh) / 2.0
                } else {
                    content.y
                };
                let tw = if c.label.is_empty() {
                    0.0
                } else {
                    self.m.advance(&c.label, &font)
                };
                let tx = match (c.kind, s.text_align) {
                    (CtlKind::Button, _) | (_, TextAlign::Center) => {
                        content.x + (content.w - tw) / 2.0
                    }
                    (_, TextAlign::Right) => content.right() - tw,
                    _ => content.x,
                };
                if !c.label.is_empty() {
                    let color = if c.placeholder {
                        s.pseudo(rush_style::PseudoElement::Placeholder)
                            .map_or(Color::rgb(0x75, 0x75, 0x75), |p| p.color)
                    } else {
                        s.color
                    };
                    self.push_tagged(
                        DisplayItem::Text {
                            x: tx,
                            baseline: ty + base,
                            text: c.label.clone().into(),
                            font,
                            color,
                        },
                        tag_of(s, TagProp::Color).filter(|_| !c.placeholder),
                    );
                }
                if let Some((_, pos)) = has_caret {
                    let prefix_w = if c.placeholder || pos == 0 {
                        0.0
                    } else {
                        let prefix: String = c.label.chars().take(pos).collect();
                        self.m.advance(&prefix, &font)
                    };
                    let caret_x = (tx + prefix_w).clamp(content.x, content.right().max(content.x));
                    let caret_color = s.inh().caret_color.unwrap_or(s.color);
                    self.push(DisplayItem::Rect {
                        rect: Rect::new(caret_x, ty + 1.0, 1.5, (lh - 2.0).max(10.0)),
                        color: caret_color,
                    });
                }
            }
        }
    }

    /// Controles de formulário inline (ainda sem interação): caixa no
    /// tamanho intrínseco e o desenho nativo dentro.
    fn control(&mut self, node: NodeId, e: &ElementData, s: &ComputedStyle) -> Option<Atomic> {
        let from = self.mark();
        let c = self.control_info(node, e, s)?;
        if let CtlKind::Check { .. } = c.kind {
            let size = match (s.width, s.height) {
                (Len::Px(w), _) => w,
                (_, Len::Px(h)) => h,
                _ => 13.0,
            };
            let content = Rect::new(0.0, 0.0, size, size);
            self.control_paint(&c, s, content, true);
            self.control_anchor(node, s, content);
            return Some(Atomic {
                w: size,
                h: size,
                from,
                to: self.mark(),
            });
        }
        let hz = self.horizontal(s, c.content_w);
        let inner_w = match s.width {
            Len::Px(_) => hz.w,
            _ => c.content_w,
        };
        let lh = self.line_h(s);
        let pt = s.padding[TOP].or_zero(0.0);
        let pb = s.padding[BOTTOM].or_zero(0.0);
        let bt = s.border_width[TOP];
        let bb = s.border_width[BOTTOM];
        let inner_h = match s.height {
            Len::Px(h) if s.border_box => (h - bt - bb - pt - pb).max(0.0),
            Len::Px(h) => h,
            _ if matches!(c.kind, CtlKind::Range { .. }) => 16.0,
            _ if c.kind == CtlKind::Plain => 0.0,
            _ => lh * c.rows,
        };
        let w = hz.bl + hz.pl + inner_w + hz.pr + hz.br;
        let h = bt + pt + inner_h + pb + bb;
        let rect = Rect::new(0.0, 0.0, w, h);
        let radii = s.radii(w, h);
        let round = !radii.is_zero();
        let (outer_sh, inset_sh) = shadow_items(s, rect, radii);
        for (d, tag) in outer_sh {
            self.push_tagged(d, tag);
        }
        let bg_tag = tag_of(s, TagProp::Background);
        if !s.background.is_transparent() || bg_tag.is_some() {
            self.push_tagged(
                if round {
                    DisplayItem::RoundRect {
                        rect,
                        radii,
                        color: s.background,
                    }
                } else {
                    DisplayItem::Rect {
                        rect,
                        color: s.background,
                    }
                },
                bg_tag,
            );
        }
        for (d, tag) in inset_sh {
            self.push_tagged(d, tag);
        }
        if s.has_border() {
            self.push_tagged(
                border_item(rect, radii, s.border_width, s.border_colors()),
                tag_of(s, TagProp::Border),
            );
        }
        if let Some(d) = outline_item(s, rect, radii) {
            self.push(d);
        }
        let content = Rect::new(hz.bl + hz.pl, bt + pt, inner_w, inner_h);
        self.control_paint(&c, s, content, true);
        self.control_anchor(node, s, rect);
        Some(Atomic {
            w,
            h,
            from,
            to: self.mark(),
        })
    }

    /// Caixa pedida pelo motor (`getBoundingClientRect`, clique para focar)
    /// num controle inline: ele não passa por `block_ex`, que registra as
    /// dos outros elementos.
    fn control_anchor(&mut self, node: NodeId, s: &ComputedStyle, rect: Rect) {
        if s.anchor {
            self.links.push(LinkArea {
                rect,
                href: rush_style::anchor_href(node),
                new_tab: false,
            });
        }
    }

    /// Largura max-content (sem quebras opcionais), com cache.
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
                    let mut out = String::new();
                    let mut in_ws = false;
                    let mut lead = false;
                    for ch in text.chars() {
                        if ch.is_ascii_whitespace() {
                            if out.is_empty() {
                                lead = true;
                            } else {
                                in_ws = true;
                            }
                        } else {
                            if in_ws {
                                out.push(' ');
                                in_ws = false;
                            }
                            out.push(ch);
                        }
                    }

                    if out.is_empty() {
                        0.0
                    } else {
                        self.m.advance(&out, &font)
                            + if lead {
                                self.m.advance(" ", &font)
                            } else {
                                0.0
                            }
                    }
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
                if matches!(&*e.tag, "input" | "textarea" | "select") {
                    if min && matches!(s.width, Len::Pct(_) | Len::Calc(..)) {
                        return margins + bp;
                    }
                    return margins
                        + bp
                        + self.control_info(node, e, s).map_or(0.0, |c| c.content_w);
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
                // Espaço colapsável pendente entre trechos inline (largura de
                // um espaço): só conta se vier conteúdo depois, na mesma linha.
                let mut space = 0.0f32;
                let inline_flow = !min && !row && grid_cols == 0;
                for c in self.kids(node) {
                    if self.style(c).is_some_and(|cs| cs.is_out_of_flow()) {
                        continue;
                    }
                    if inline_flow {
                        if let Some((w, lead, trail, sp)) = self.text_extent(c) {
                            if w > 0.0 {
                                if inline_sum > 0.0 && (lead || space > 0.0) {
                                    inline_sum += sp.max(space);
                                }
                                inline_sum += w;
                                space = if trail { sp } else { 0.0 };
                            } else if lead {
                                space = space.max(sp);
                            }
                            continue;
                        }
                    }
                    let cw = self.content_width_cached(c, min);
                    // Flutuantes ficam lado a lado com o conteúdo inline.
                    let block = match doc.data(c) {
                        NodeData::Element(_) => self.style(c).is_some_and(|cs| {
                            cs.display.is_block_level() && cs.float == Float::None
                        }),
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
                    } else if self
                        .style(c)
                        .is_some_and(|cs| cs.display == Display::TableCell)
                    {
                        // Células ficam lado a lado.
                        inline_sum += cw;
                        continue;
                    } else if block {
                        best = best.max(inline_sum).max(cw);
                        inline_sum = 0.0;
                    } else if min {
                        // Conteúdo inline quebra entre palavras: conta a maior.
                        best = best.max(cw);
                    } else {
                        if cw > 0.0 {
                            if inline_sum > 0.0 {
                                inline_sum += space;
                            }
                            space = 0.0;
                        }
                        inline_sum += cw;
                    }
                    if block || doc.is_tag(c, "br") {
                        space = 0.0;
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

    /// Texto de espaços colapsáveis: (largura das palavras com um espaço
    /// entre elas, começa com espaço, termina com espaço, largura do espaço).
    /// `None` para nós que não são texto ou que preservam quebras.
    fn text_extent(&self, node: NodeId) -> Option<(f32, bool, bool, f32)> {
        let NodeData::Text(t) = self.doc.data(node) else {
            return None;
        };
        let s = self.doc.parent(node).and_then(|p| self.style(p))?;
        if s.white_space.keeps_newlines() {
            return None;
        }
        let font = s.font();
        let text = transform(t, s.text_transform);
        let collapsed: String = text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
        let w = if collapsed.is_empty() {
            0.0
        } else {
            self.m.advance(&collapsed, &font)
        };
        let ws = |c: char| c.is_ascii_whitespace();
        Some((
            w,
            text.starts_with(ws),
            text.ends_with(ws),
            self.m.advance(" ", &font),
        ))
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
            || s.mask.is_some()
            || s.has_border()
            || s.box_shadow.is_some()
            || s.has_filter()
            || s.has_transform()
            || s.display.is_flex()
            || s.display.is_grid()
            || s.clips()
            // Caixas pedidas pelo motor (hover, animações) e fundos marcados
            // precisam do tamanho final.
            || s.anchor
            || s.will_animate
            || s.paint_tag & rush_style::TAG_BOX != 0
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
        let mut t = self.grid_tracks_explicit(s, w);
        if let Some(a) = &s.grid_areas {
            let auto = Track {
                min: None,
                max: TrackMax::Auto,
            };
            if s.grid_cols.is_none() {
                t.clear();
            }
            while t.len() < a.cols as usize {
                t.push(auto);
            }
        }
        t
    }

    fn grid_tracks_explicit(&self, s: &ComputedStyle, w: f32) -> Vec<Track> {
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
        // `align-content: normal` estica as linhas `auto` (ou as `fr`, se
        // houver) até a altura do contêiner (definida, ou o mínimo): refaz
        // com a sobra dividida.
        let target = hd.def.unwrap_or(hd.min);
        if rows > 0 && target > h + 0.5 {
            Stats::bump(&self.stats.grid_redo);
            self.rollback(start);
            return self.grid_pass(node, s, x, y, w, target - h).0;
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

    /// Uma passada da grade; `extra` é dividido entre as linhas elásticas.
    /// Devolve (altura, número de linhas elásticas).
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

        // Posicionamento explícito (`grid-area`/`grid-row`/`grid-column`) e automático.
        let line_col = |v: i16| -> Option<usize> {
            match v {
                0 => None,
                v if v > 0 => Some((v as usize - 1).min(n)),
                v => Some((n as i32 + 1 + v as i32).clamp(0, n as i32) as usize),
            }
        };
        let line_row = |v: i16| -> Option<usize> {
            if v > 0 {
                Some((v as usize - 1).min(1024))
            } else {
                None
            }
        };
        struct PendingCell {
            r_start: Option<usize>,
            r_span: usize,
            c_start: Option<usize>,
            c_span: usize,
        }
        let areas = s.grid_areas.as_deref();
        // Linha de um nome (`grid-area: main`): `None` se não há área assim.
        let name_line = |name: &Option<Arc<str>>, rows: bool, end: bool| -> Option<usize> {
            let a = areas?;
            a.line(name.as_deref()?, rows, end).map(usize::from)
        };
        let specs: Vec<PendingCell> = items
            .iter()
            .map(|it| {
                let gcol = it.s.map(|cs| cs.grid_col).unwrap_or_default();
                let grow = it.s.map(|cs| cs.grid_row).unwrap_or_default();
                let names = it.s.and_then(|cs| cs.grid_names.as_deref());
                let pick =
                    |name: Option<&Option<Arc<str>>>, num: Option<usize>, rows, end| match name {
                        Some(n @ Some(_)) => name_line(n, rows, end),
                        _ => num,
                    };
                let c_start = pick(names.map(|g| &g.col[0]), line_col(gcol.start), false, false)
                    .map(|v| v.min(n - 1));
                let c_end = pick(names.map(|g| &g.col[1]), line_col(gcol.end), false, true);
                let c_span = match (c_start, c_end) {
                    (Some(a), Some(b)) if b > a => b - a,
                    _ => gcol.span.max(1) as usize,
                }
                .clamp(1, n);
                let r_start = pick(names.map(|g| &g.row[0]), line_row(grow.start), true, false);
                let r_end = pick(names.map(|g| &g.row[1]), line_row(grow.end), true, true);
                let r_span = match (r_start, r_end) {
                    (Some(a), Some(b)) if b > a => b - a,
                    _ => grow.span.max(1) as usize,
                }
                .clamp(1, 1024);
                PendingCell {
                    r_start,
                    r_span,
                    c_start,
                    c_span,
                }
            })
            .collect();

        let mut cells: Vec<(usize, usize, usize)> = vec![(0, 0, 1); items.len()];
        let mut occupied: Vec<Vec<bool>> = Vec::new();
        let is_free = |occ: &[Vec<bool>], r: usize, rs: usize, c: usize, cs: usize| -> bool {
            for rr in r..r + rs {
                if let Some(row_occ) = occ.get(rr) {
                    for cc in c..c + cs {
                        if row_occ.get(cc).copied().unwrap_or(false) {
                            return false;
                        }
                    }
                }
            }
            true
        };
        let mark_occ = |occ: &mut Vec<Vec<bool>>, r: usize, rs: usize, c: usize, cs: usize| {
            if occ.len() < r + rs {
                occ.resize_with(r + rs, || vec![false; n]);
            }
            for row_occ in &mut occ[r..r + rs] {
                for cell in &mut row_occ[c..(c + cs).min(n)] {
                    *cell = true;
                }
            }
        };

        // Passada 1: itens com linha explícita (ex.: `grid-area: 1/1` ou `grid-row: 2`).
        for (idx, sp) in specs.iter().enumerate() {
            let Some(row) = sp.r_start else { continue };
            let col = if let Some(st) = sp.c_start {
                st.min(n - sp.c_span)
            } else {
                (0..=n - sp.c_span)
                    .find(|&c| is_free(&occupied, row, sp.r_span, c, sp.c_span))
                    .unwrap_or(0)
            };
            cells[idx] = (row, col, sp.c_span);
            mark_occ(&mut occupied, row, sp.r_span, col, sp.c_span);
        }
        let r_spans: Vec<usize> = specs.iter().map(|sp| sp.r_span).collect();

        // Passada 2: itens com linha automática.
        let (mut r, mut c) = (0usize, 0usize);
        for (idx, sp) in specs.iter().enumerate() {
            if sp.r_start.is_some() {
                continue;
            }
            let col = if let Some(st) = sp.c_start {
                let st = st.min(n - sp.c_span);
                if st < c {
                    r += 1;
                }
                while !is_free(&occupied, r, sp.r_span, st, sp.c_span) {
                    r += 1;
                }
                st
            } else {
                loop {
                    if c + sp.c_span > n {
                        r += 1;
                        c = 0;
                        continue;
                    }
                    if is_free(&occupied, r, sp.r_span, c, sp.c_span) {
                        break c;
                    }
                    c += 1;
                }
            };
            cells[idx] = (r, col, sp.c_span);
            mark_occ(&mut occupied, r, sp.r_span, col, sp.c_span);
            c = col + sp.c_span;
            if c >= n {
                r += 1;
                c = 0;
            }
        }

        // Larguras das colunas.
        let mut size = vec![0.0f32; n];
        let mut fr_total = 0.0;
        let mut autos = Vec::new();
        // `minmax(a, b)` com `a` < `b`: começa em `a` e cresce até `b` com
        // o espaço que sobrar (antes das `fr` e do estiramento de `auto`).
        let mut growable: Vec<(usize, f32)> = Vec::new();
        for (k, t) in tracks.iter().enumerate() {
            let limit = match t.max {
                TrackMax::Px(p) => Some(p),
                TrackMax::Pct(p) => Some(w * p / 100.0),
                _ => None,
            };
            if let Some(lim) = limit {
                let lo = t.min.unwrap_or(0.0);
                if lo + 0.01 < lim && t.min != Some(lim) {
                    size[k] = lo;
                    growable.push((k, lim));
                    continue;
                }
            }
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
        let mut free = w - gaps - size.iter().sum::<f32>();
        // Cresce as trilhas `minmax` por igual até o limite de cada uma.
        while free > 0.01 && !growable.is_empty() {
            let each = free / growable.len() as f32;
            let mut used = 0.0;
            growable.retain(|&(k, lim)| {
                let add = each.min(lim - size[k]);
                size[k] += add;
                used += add;
                lim - size[k] > 0.01
            });
            free -= used;
            if used <= 0.01 {
                break;
            }
        }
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

        // Linhas da grade: as que têm itens e as explícitas (áreas,
        // `grid-template-rows`).
        let mut rows = cells
            .iter()
            .zip(&r_spans)
            .map(|(c, rs)| c.0 + rs)
            .max()
            .unwrap_or(0);
        rows = rows.max(areas.map_or(0, |a| a.rows as usize));
        let row_tracks: &[Track] = s.grid_rows.as_deref().map_or(&[], |g| &g.tracks);
        rows = rows.max(row_tracks.len()).min(1024);
        let row_track = |r: usize| row_tracks.get(r).copied();
        // Quem recebe a sobra: as linhas `fr` (pelo peso); sem elas, as
        // `auto` (incluídas as implícitas).
        let fr_sum: f32 = (0..rows)
            .filter_map(|r| match row_track(r)?.max {
                TrackMax::Fr(f) => Some(f),
                _ => None,
            })
            .sum();
        let stretchy = |r: usize| -> f32 {
            match row_track(r).map(|t| t.max) {
                Some(TrackMax::Fr(f)) if fr_sum > 0.0 => f / fr_sum,
                _ if fr_sum > 0.0 => 0.0,
                Some(TrackMax::Px(_)) | Some(TrackMax::Pct(_)) => 0.0,
                _ => 1.0,
            }
        };
        let n_stretch: f32 = if fr_sum > 0.0 {
            1.0
        } else {
            (0..rows).map(stretchy).sum()
        };
        let share = |r: usize| -> f32 {
            if n_stretch > 0.0 {
                extra * stretchy(r) / if fr_sum > 0.0 { 1.0 } else { n_stretch }
            } else {
                0.0
            }
        };
        // Itens que cruzam linhas: (linha final, topo da linha inicial,
        // altura com margens).
        let mut spanning: Vec<(usize, f32, f32)> = Vec::new();
        let mut row_top = Vec::with_capacity(rows);
        let mut row_size = Vec::with_capacity(rows);
        let mut cy = y;
        for row in 0..rows {
            row_top.push(cy);
            let mut placed = Vec::new();
            let mut aligns = Vec::new();
            let mut spans = Vec::new();
            for (idx, it) in items.iter().enumerate() {
                if cells[idx].0 != row {
                    continue;
                }
                let (_, col, span) = cells[idx];
                let cw = size[col..col + span].iter().sum::<f32>() + cg * (span - 1) as f32;
                let ix0 = x + col_x[col];
                let (m, bw, ox, align, h_auto) = match it.s {
                    Some(cs) => {
                        let m = [
                            cs.margin[TOP].or_zero(cw),
                            cs.margin[RIGHT].or_zero(cw),
                            cs.margin[BOTTOM].or_zero(cw),
                            cs.margin[LEFT].or_zero(cw),
                        ];
                        let (al, ar) = (cs.margin[LEFT].is_auto(), cs.margin[RIGHT].is_auto());
                        let justify = cs.justify_self.unwrap_or(s.justify_items);
                        let bp = cs.border_width[LEFT]
                            + cs.border_width[RIGHT]
                            + cs.padding[LEFT].or_zero(cw)
                            + cs.padding[RIGHT].or_zero(cw);
                        let to_b = |v: f32| if cs.border_box { v.max(bp) } else { v + bp };
                        let room = (cw - m[LEFT] - m[RIGHT]).max(0.0);
                        let mut bw = match cs.width {
                            Len::Auto if justify == Align::Stretch && !al && !ar => room,
                            Len::Auto | Len::Fit => {
                                let c = if self.is_replaced(it.node) {
                                    self.replaced_size(it.node, cs, cw, None, Force::default())
                                        .0
                                        + bp
                                } else {
                                    self.max_content(it.node) - m[LEFT] - m[RIGHT]
                                };
                                c.min(room)
                            }
                            l => l.resolve(cw).map_or(room, to_b),
                        };
                        if let Some(mx) = cs.max_width.resolve(cw) {
                            bw = bw.min(to_b(mx));
                        }
                        if let Some(mn) = cs.min_width.resolve(cw) {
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
                            match justify {
                                Align::Center => free / 2.0,
                                Align::End => free,
                                _ => 0.0,
                            }
                        };
                        (
                            m,
                            bw,
                            ox,
                            cs.align_self.unwrap_or(s.align_items),
                            cs.height.is_auto() && cs.aspect_ratio.is_none(),
                        )
                    }
                    None => {
                        let bw = if s.justify_items == Align::Stretch {
                            cw
                        } else {
                            it.run
                                .iter()
                                .map(|&n| self.max_content(n))
                                .sum::<f32>()
                                .min(cw)
                        };
                        let free = cw - bw;
                        let ox = match s.justify_items {
                            Align::Center => free / 2.0,
                            Align::End => free,
                            _ => 0.0,
                        };
                        ([0.0; 4], bw, ox, s.align_items, true)
                    }
                };
                let ix = ix0 + m[LEFT] + ox;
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
                spans.push(r_spans[idx]);
            }
            let mut row_h = placed
                .iter()
                .zip(&aligns)
                .zip(&spans)
                .filter(|(_, &rs)| rs == 1)
                .map(|((p, a), _)| p.h + a.0[TOP] + a.0[BOTTOM])
                .fold(0.0, f32::max);
            for ((p, a), &rs) in placed.iter().zip(&aligns).zip(&spans) {
                if rs > 1 {
                    spanning.push((row + rs - 1, cy, p.h + a.0[TOP] + a.0[BOTTOM]));
                }
            }
            // O que um item de várias linhas ainda precisa, na última delas.
            for &(last, top, h) in &spanning {
                if last == row {
                    row_h = row_h.max(h - (cy - top));
                }
            }
            match row_track(row) {
                Some(Track {
                    max: TrackMax::Px(px),
                    ..
                }) => row_h = px,
                Some(t) => row_h = row_h.max(t.min.unwrap_or(0.0)),
                None => {}
            }
            row_h += share(row);
            let acts: Vec<Act> = placed
                .iter()
                .zip(&aligns)
                .zip(&spans)
                .map(|((p, (m, align, h_auto)), &rs)| {
                    let free = row_h - p.h - m[TOP] - m[BOTTOM];
                    if rs > 1 {
                        // Ainda não se sabe a altura das linhas de baixo.
                        return Act::Shift(0.0, 0.0);
                    }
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
            row_size.push(row_h);
            cy += row_h;
            if row + 1 < rows {
                cy += s.row_gap;
            }
        }
        probe::record(node, || probe::GridLines {
            cols: col_x.iter().copied().zip(size.iter().copied()).collect(),
            rows: row_top
                .iter()
                .map(|t| t - y)
                .zip(row_size.iter().copied())
                .collect(),
        });
        let elastic = (0..rows).filter(|&r| stretchy(r) > 0.0).count();
        (cy - y, elastic)
    }

    // ------------------------------------------------------------- tables

    /// As linhas de uma tabela, cada uma com as células e quantas colunas
    /// ocupam. Células fora de uma linha formam uma, anônima.
    fn rows_of(&self, table: NodeId) -> Vec<Vec<(NodeId, usize)>> {
        let mut rows = Vec::new();
        self.rows_in(table, &mut rows);
        rows
    }

    fn rows_in(&self, parent: NodeId, rows: &mut Vec<Vec<(NodeId, usize)>>) {
        let mut loose = Vec::new();
        for c in self.doc.element_children(parent) {
            match self.style(c).map(|s| s.display) {
                Some(Display::TableCell) => loose.push((c, self.col_span(c))),
                Some(Display::TableRow) => {
                    rows.extend((!loose.is_empty()).then(|| std::mem::take(&mut loose)));
                    rows.push(self.cells_of(c));
                }
                Some(Display::TableRowGroup) => {
                    rows.extend((!loose.is_empty()).then(|| std::mem::take(&mut loose)));
                    self.rows_in(c, rows);
                }
                _ => {}
            }
        }
        rows.extend((!loose.is_empty()).then_some(loose));
    }

    fn col_span(&self, cell: NodeId) -> usize {
        self.doc
            .element(cell)
            .and_then(|e| e.attr("colspan"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 64)
    }

    fn cells_of(&self, row: NodeId) -> Vec<(NodeId, usize)> {
        self.doc
            .element_children(row)
            .filter(|&c| self.style(c).is_some_and(|s| s.display != Display::None))
            .map(|c| (c, self.col_span(c)))
            .collect()
    }

    fn table_columns(&self, table: NodeId, w: f32, fill: bool) -> Vec<f32> {
        let fixed = self
            .style(table)
            .is_some_and(|s| s.ext().table_layout_fixed);
        if fixed && fill && w > 0.0 {
            if let Some(first_row) = self.rows_of(table).into_iter().next() {
                let mut spec: Vec<Option<f32>> = Vec::new();
                for (cell, span) in first_row {
                    let cw = self.style(cell).and_then(|s| s.width.resolve(w));
                    let each = cw.map(|v| v / span.max(1) as f32);
                    for _ in 0..span.max(1) {
                        spec.push(each);
                    }
                }
                if !spec.is_empty() {
                    let known: f32 = spec.iter().flatten().sum();
                    let autos = spec.iter().filter(|x| x.is_none()).count();
                    let rem = (w - known).max(0.0);
                    let auto_w = if autos > 0 { rem / autos as f32 } else { 0.0 };
                    let mut cols: Vec<f32> =
                        spec.into_iter().map(|x| x.unwrap_or(auto_w)).collect();
                    let sum: f32 = cols.iter().sum();
                    if sum > 0.0 && (sum > w || (autos == 0 && sum < w)) {
                        let k = w / sum;
                        cols.iter_mut().for_each(|c| *c *= k);
                    }
                    return cols;
                }
            }
        }
        let mut cols: Vec<f32> = Vec::new();
        for row in self.rows_of(table) {
            let mut j = 0;
            for (cell, span) in row {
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
        let s = self.style(row);
        // Tabela de altura definida e uma linha só: a altura é dela.
        let table = self.doc.parent(row);
        let only = table.is_some_and(|t| self.doc.element_children(t).nth(1).is_none());
        let min = self.cb_h.filter(|_| only);
        let own = s.and_then(|s| resolve_h(s.height, None));
        let align = s.map_or(0, |s| s.cell_align);
        let cells = self.cells_of(row);
        self.row_cells(cells, x, y, w, min.into_iter().chain(own).fold(0.0, f32::max), align)
    }

    /// Células lado a lado, todas com a altura da mais alta (e pelo menos
    /// `min_h`), com o conteúdo no lugar do `vertical-align`.
    fn row_cells(
        &mut self,
        cells: Vec<(NodeId, usize)>,
        x: f32,
        y: f32,
        w: f32,
        min_h: f32,
        align: u8,
    ) -> f32 {
        if cells.is_empty() {
            return 0.0;
        }
        let outer_h = self.cb_h.take();
        let cols = self.table_cols.last().cloned().unwrap_or_default();
        let total_span: usize = cells.iter().map(|c| c.1).sum();
        let mut cx = x;
        let mut j = 0;
        let mut row_h = min_h;
        let mut placed = Vec::with_capacity(cells.len());
        for (cell, span) in cells {
            let cw: f32 = if cols.len() >= j + span {
                cols[j..j + span].iter().sum()
            } else {
                w * span as f32 / total_span as f32
            };
            let from = self.mark();
            let h = self.block(cell, cx, y, cw);
            row_h = row_h.max(h);
            placed.push((cell, from, cx, cw, h));
            cx += cw;
            j += span;
        }
        // As mais baixas crescem até a altura da linha. De trás para a
        // frente: refazer uma não mexe nas anteriores.
        let low = |h: f32| h + 0.5 < row_h;
        // (Muito aninhadas, como em páginas antigas, ficam como estão: cada
        // nível dobraria o trabalho.)
        if self.table_cols.len() < 5 && placed.iter().any(|p| low(p.4)) {
            let first = placed.iter().position(|p| low(p.4)).unwrap_or(0);
            self.rollback(placed[first].1);
            for &(cell, _, cx, cw, h) in &placed[first..] {
                let how = self.style(cell).map_or(0, |s| s.cell_align);
                let how = match (how, align) {
                    (0, 0) if matches!(self.doc.tag(cell), Some("td" | "th")) => 2,
                    (0, a) => a,
                    (a, _) => a,
                };
                let k = match how {
                    2 => 0.5,
                    3 => 1.0,
                    _ => 0.0,
                };
                self.cell_shift = k * (row_h - h).max(0.0);
                let force = Force {
                    w: None,
                    h: Some(row_h),
                };
                self.block_ex(cell, cx, y, cw, force);
            }
        }
        self.cb_h = outer_h;
        row_h
    }
}

/// Hash (FNV-1a) do conteúdo de um `<svg>` inline: tags, atributos e texto
/// da subárvore. Identifica o desenho entre um layout e outro.
fn svg_hash(doc: &Document, root: NodeId) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for &x in b {
            h ^= x as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for n in std::iter::once(root).chain(doc.descendants(root)) {
        match doc.data(n) {
            NodeData::Element(e) => {
                eat(e.tag.as_bytes());
                for a in &e.attrs {
                    eat(a.name.as_bytes());
                    eat(a.value.as_bytes());
                }
            }
            NodeData::Text(t) => eat(t.as_bytes()),
            _ => eat(b"?"),
        }
    }
    h
}

/// Teto de memória do cache de SVGs rasterizados (por thread).
const SVG_CACHE_BYTES: usize = 8 << 20;

/// Chave do cache de SVGs: (conteúdo, largura, altura, cor).
type SvgKey = (u64, u32, u32, u32);

thread_local! {
    /// SVGs inline já rasterizados, por (conteúdo, largura, altura, cor). Vive
    /// entre layouts: refazer o layout (janela redimensionada, imagem que
    /// chegou) não rasteriza os ícones de novo.
    static SVG_CACHE: RefCell<(HashMap<SvgKey, Arc<Image>>, usize)> =
        RefCell::new((HashMap::new(), 0));
}

fn svg_raster(key: SvgKey, make: impl FnOnce() -> Image) -> Arc<Image> {
    if let Some(img) = SVG_CACHE.with(|c| c.borrow().0.get(&key).cloned()) {
        return img;
    }
    let img = Arc::new(make());
    SVG_CACHE.with(|c| {
        let (map, bytes) = &mut *c.borrow_mut();
        if *bytes + img.bytes() > SVG_CACHE_BYTES {
            map.clear();
            *bytes = 0;
        }
        *bytes += img.bytes();
        map.insert(key, img.clone());
    });
    img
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
/// `widths`: larguras próprias das primeiras linhas (ao lado de flutuantes).
fn break_lines<'a>(
    m: &'a dyn TextMeasurer,
    pieces: &[Piece<'a>],
    w: f32,
    widths: &[f32],
    cs: &ComputedStyle,
    atomics: &mut Vec<Atomic>,
) -> Vec<Vec<Frag<'a>>> {
    let mut lines = Lines::new(m, w);
    lines.set_widths(widths);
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
                    add_word_unicode(lines, word, s, &font, link, bg, wraps);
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
                            add_word_unicode(lines, &word, s, &font, link, bg, true);
                            word.clear();
                        }
                        lines.add_space_force(s, &font);
                    } else {
                        word.push(ch);
                    }
                }
                if !word.is_empty() {
                    add_word_unicode(lines, &word, s, &font, link, bg, true);
                }
            }
        }
    }
}

/// Passa uma palavra para [`Lines`] dividindo nas oportunidades Unicode
/// (UAX #14) conforme `word-break` e `line-break`.
fn add_word_unicode<'a>(
    lines: &mut Lines<'a>,
    chunk: &str,
    s: &'a ComputedStyle,
    font: &FontSpec,
    link: Option<u32>,
    bg: bool,
    wraps: bool,
) {
    let inh = s.inh();
    let opts = rush_unicode::linebreak::Options {
        strictness: match inh.line_break {
            1 => rush_unicode::linebreak::Strictness::Strict,
            2 => rush_unicode::linebreak::Strictness::Loose,
            3 => rush_unicode::linebreak::Strictness::Anywhere,
            _ => rush_unicode::linebreak::Strictness::Normal,
        },
        word_break: match inh.word_break {
            1 => rush_unicode::linebreak::WordBreak::BreakAll,
            2 => rush_unicode::linebreak::WordBreak::KeepAll,
            _ => rush_unicode::linebreak::WordBreak::Normal,
        },
        css: true,
    };
    if wraps && inh.line_break == 3 {
        let mut start = 0usize;
        let mut prev_ok = false;
        for (idx, ch) in chunk.char_indices() {
            let is_mark = matches!(
                rush_unicode::general_category(ch),
                rush_unicode::GeneralCategory::Mn | rush_unicode::GeneralCategory::Mc
            );
            if prev_ok && !is_mark && idx > start {
                lines.word(&chunk[start..idx], s, font, link, bg, true);
                start = idx;
            }
            prev_ok = true;
        }
        if start < chunk.len() {
            lines.word(&chunk[start..], s, font, link, bg, true);
        }
        return;
    }
    if !wraps
        || (opts.word_break == rush_unicode::linebreak::WordBreak::Normal
            && chunk.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        lines.word(chunk, s, font, link, bg, wraps);
        return;
    }
    let chars: Vec<char> = chunk.chars().collect();
    if chars.len() <= 1 {
        lines.word(chunk, s, font, link, bg, wraps);
        return;
    }
    let b = rush_unicode::linebreak::breaks(&chars, &opts);
    let mut byte_offs: Vec<usize> = chunk.char_indices().map(|(i, _)| i).collect();
    byte_offs.push(chunk.len());
    let mut start = 0usize;
    for i in 1..chars.len() {
        match b[i] {
            rush_unicode::linebreak::Break::None => {}
            rush_unicode::linebreak::Break::Allowed => {
                let piece = &chunk[byte_offs[start]..byte_offs[i]];
                lines.word(piece, s, font, link, bg, true);
                start = i;
            }
            rush_unicode::linebreak::Break::Mandatory => {
                let piece = &chunk[byte_offs[start]..byte_offs[i]];
                if !piece.is_empty() {
                    lines.word(piece, s, font, link, bg, true);
                }
                lines.newline();
                start = i;
            }
        }
    }
    if start < chars.len() {
        lines.word(&chunk[byte_offs[start]..], s, font, link, bg, true);
    }
}

/// Estado visual de um elemento `<audio>`/`<video>` sincronizado pelo `rush-webapi`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaUiState {
    pub current_time: f64,
    pub duration: f64,
    pub paused: bool,
    pub muted: bool,
}

impl Default for MediaUiState {
    fn default() -> Self {
        Self {
            current_time: 0.0,
            duration: f64::NAN,
            paused: true,
            muted: false,
        }
    }
}

thread_local! {
    static MEDIA_UI_STATE: RefCell<HashMap<NodeId, MediaUiState>> =
        RefCell::new(HashMap::new());
}

/// Atualiza (ou remove, se `None`) o estado visual de um elemento de mídia.
pub fn set_media_ui_state(node: NodeId, state: Option<MediaUiState>) {
    MEDIA_UI_STATE.with(|m| {
        let mut map = m.borrow_mut();
        match state {
            Some(st) => {
                map.insert(node, st);
            }
            None => {
                map.remove(&node);
            }
        }
    });
}

fn media_ui_state(node: NodeId) -> MediaUiState {
    MEDIA_UI_STATE.with(|m| m.borrow().get(&node).copied().unwrap_or_default())
}

/// Geometria da barra de controles nativa de `<audio controls>` e `<video controls>`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaControlsLayout {
    pub bar: Rect,
    pub play_btn: Rect,
    pub track: Rect,
    pub mute_btn: Rect,
    pub time_x: f32,
    pub time_y: f32,
    pub show_time: bool,
}

/// Calcula os retângulos dos botões e da barra de progresso para hit-testing e pintura.
pub fn media_controls_layout(content: Rect, is_video: bool) -> MediaControlsLayout {
    let bar_h = if is_video {
        content.h.min(40.0)
    } else {
        content.h
    };
    let bar = if is_video {
        Rect::new(content.x, content.bottom() - bar_h, content.w, bar_h)
    } else {
        content
    };
    let btn_h = 28.0f32.min(bar.h);
    let btn_y = bar.y + (bar.h - btn_h) * 0.5;
    let play_btn = Rect::new(bar.x + 4.0, btn_y, 28.0f32.min(bar.w), btn_h);
    let mute_w = 28.0f32.min(bar.w);
    let mute_x = (bar.right() - mute_w - 4.0).max(play_btn.right() + 2.0);
    let mute_btn = Rect::new(mute_x, btn_y, mute_w, btn_h);
    let show_time = bar.w >= 180.0;
    let time_w = if show_time { 76.0 } else { 0.0 };
    let time_x = play_btn.right() + 6.0;
    let time_y = bar.y + (bar.h - 12.0) * 0.5;
    let track_x0 = if show_time {
        time_x + time_w + 6.0
    } else {
        play_btn.right() + 6.0
    };
    let track_x1 = (mute_btn.x - 8.0).max(track_x0);
    let track = Rect::new(
        track_x0,
        bar.y + (bar.h - 6.0) * 0.5,
        (track_x1 - track_x0).max(0.0),
        6.0,
    );
    MediaControlsLayout {
        bar,
        play_btn,
        track,
        mute_btn,
        time_x,
        time_y,
        show_time,
    }
}

fn format_mm_ss(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "--:--".into();
    }
    let total = secs.floor() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m:02}:{s:02}")
}

impl<'a> Lay<'a> {
    fn paint_media_controls(&mut self, node: NodeId, content: Rect, is_video: bool) {
        let st = media_ui_state(node);
        let lay = media_controls_layout(content, is_video);
        if lay.bar.w < 4.0 || lay.bar.h < 4.0 {
            return;
        }
        let bar_radii = if is_video {
            Radii::ZERO
        } else {
            Radii::uniform(6.0)
        };
        self.push(DisplayItem::RoundRect {
            rect: lay.bar,
            radii: bar_radii,
            color: Color::rgba(24, 26, 32, if is_video { 215 } else { 245 }),
        });

        // Botão Play / Pause.
        let pcx = lay.play_btn.x + lay.play_btn.w * 0.5;
        let pcy = lay.play_btn.y + lay.play_btn.h * 0.5;
        if st.paused {
            let tw = 9.0f32.min(lay.play_btn.w * 0.45);
            for col in 0..=tw as i32 {
                let frac = col as f32 / tw.max(1.0);
                let half = (tw * 0.6 * (1.0 - frac)).max(1.0);
                self.push(DisplayItem::Rect {
                    rect: Rect::new(pcx - tw * 0.35 + col as f32, pcy - half, 1.5, half * 2.0),
                    color: Color::WHITE,
                });
            }
        } else {
            let bar_h = 12.0f32.min(lay.play_btn.h * 0.6);
            self.push(DisplayItem::Rect {
                rect: Rect::new(pcx - 4.5, pcy - bar_h * 0.5, 3.0, bar_h),
                color: Color::WHITE,
            });
            self.push(DisplayItem::Rect {
                rect: Rect::new(pcx + 1.5, pcy - bar_h * 0.5, 3.0, bar_h),
                color: Color::WHITE,
            });
        }

        // Texto mm:ss / mm:ss.
        if lay.show_time {
            let label = format!(
                "{} / {}",
                format_mm_ss(st.current_time),
                format_mm_ss(st.duration)
            );
            let mut font = FontSpec::new(11.0);
            font.mono = true;
            self.push(DisplayItem::Text {
                x: lay.time_x,
                baseline: lay.time_y + 10.0,
                text: label.into(),
                font,
                color: Color::rgb(230, 234, 240),
            });
        }

        // Barra de progresso / scrub.
        if lay.track.w >= 8.0 {
            self.push(DisplayItem::RoundRect {
                rect: lay.track,
                radii: Radii::uniform(3.0),
                color: Color::rgba(255, 255, 255, 65),
            });
            let frac = if st.duration.is_finite() && st.duration > 0.0 {
                (st.current_time / st.duration).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let fill_w = lay.track.w * frac;
            if fill_w > 0.5 {
                self.push(DisplayItem::RoundRect {
                    rect: Rect::new(lay.track.x, lay.track.y, fill_w, lay.track.h),
                    radii: Radii::uniform(3.0),
                    color: Color::rgb(74, 158, 255),
                });
            }
            let thumb_r = 5.0;
            let tx = lay.track.x + fill_w - thumb_r;
            let ty = lay.track.y + lay.track.h * 0.5 - thumb_r;
            self.push(DisplayItem::RoundRect {
                rect: Rect::new(tx, ty, thumb_r * 2.0, thumb_r * 2.0),
                radii: Radii::uniform(thumb_r),
                color: Color::WHITE,
            });
        }

        // Botão Mute / Unmute.
        let mcx = lay.mute_btn.x + lay.mute_btn.w * 0.5;
        let mcy = lay.mute_btn.y + lay.mute_btn.h * 0.5;
        let sp_col = if st.muted {
            Color::rgb(155, 160, 170)
        } else {
            Color::WHITE
        };
        self.push(DisplayItem::Rect {
            rect: Rect::new(mcx - 6.0, mcy - 3.0, 4.0, 6.0),
            color: sp_col,
        });
        self.push(DisplayItem::Rect {
            rect: Rect::new(mcx - 2.0, mcy - 5.5, 3.0, 11.0),
            color: sp_col,
        });
        if st.muted {
            self.push(DisplayItem::Rect {
                rect: Rect::new(mcx + 3.0, mcy - 3.0, 5.0, 2.0),
                color: Color::rgb(235, 95, 95),
            });
            self.push(DisplayItem::Rect {
                rect: Rect::new(mcx + 3.0, mcy + 1.0, 5.0, 2.0),
                color: Color::rgb(235, 95, 95),
            });
        } else {
            self.push(DisplayItem::Rect {
                rect: Rect::new(mcx + 3.0, mcy - 4.0, 2.0, 8.0),
                color: sp_col,
            });
            self.push(DisplayItem::Rect {
                rect: Rect::new(mcx + 6.0, mcy - 6.0, 2.0, 12.0),
                color: sp_col,
            });
        }
    }
}

#[cfg(test)]
mod tests;
