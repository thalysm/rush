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
//! Flex, grid, tabelas, colunas de texto e o contexto inline moram em módulos
//! próprios.

mod canvas;
mod control;
pub mod cues;
mod decoration;
pub mod find;
mod flex;
mod grid;
mod inline;
mod intrinsic;
pub mod media_ui;
mod multicol;
pub mod pins;
pub mod selection;
pub mod snap;
mod spell;
pub mod sticky;
mod table;

pub use control::{field_geom, FieldDate, FieldGeom, FieldRow, FieldText};
pub use grid::{GridLines, Grids};
pub use selection::{
    collect_text_runs, document_runs, extract_selected_text, hit_test_text, hit_test_text_strict,
    select_all_range, selection_rects, word_range_at, Origin, TextPiece, TextPos, TextRun,
    TextSource,
};
pub use sticky::StickyBox;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use multicol::{column_gap, columns_of};
use rush_dom::{Document, ElementData, NodeData, NodeId};
use rush_gfx::{
    Affine, Blend, ClipShape, Color, DisplayItem, Filter, FontSpec, Gradient, GradientKind, Image,
    Layer, Line, Mask, MaskComposite, MaskImage, MaskLayer, Mat4, Radii, Rect, Shadow,
    TextMeasurer, Tiles,
};
use rush_style::{
    Align, BgBox, BgImage, BgPos, BgSize, Clear, ClipPath, ComputedStyle, Display, Fit, Float,
    GradSpec, Justify, Len, ListStyle, MaskSpec, ObjectFit, Position, RadialExtent, Styles,
    TextAlign, TextTransform, VAlign, WhiteSpace, BOTTOM, LEFT, LINE_THROUGH, OVERLINE, RIGHT, TOP,
    UNDERLINE,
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
    /// SVG com proporção (`viewBox`) e sem medidas próprias: como fundo de
    /// tamanho `auto`, ajusta-se à caixa como `contain`.
    pub ratio_only: bool,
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
pub type Frames = rush_dom::NodeMap<FrameDoc>;

/// Chave da imagem de um `<img>` (a escolhida do `srcset`, ou o `src`) e de
/// um `<object>` ou `<embed>` que aponta para uma imagem.
pub fn img_key(e: &ElementData) -> Option<&str> {
    let plugin = match &*e.tag {
        "object" => e.attr("data"),
        "embed" => e.attr("src"),
        "img" => None,
        _ => return None,
    };
    if &*e.tag != "img" {
        return plugin
            .map(str::trim)
            .filter(|u| !u.is_empty() && may_be_image(u, e.attr("type")));
    }
    match &e.source {
        Some(s) => Some(&s.url),
        None => e.attr("src").map(str::trim).filter(|s| !s.is_empty()),
    }
}

/// Px da imagem de `e` por px CSS do tamanho natural dela.
pub fn img_density(e: &ElementData) -> f32 {
    e.source.as_ref().map_or(1.0, |s| s.density)
}

/// O endereço de um `<object>` pode ser de uma imagem? Vale o `type`; sem ele,
/// só a extensão de outra coisa (`.swf`, `.pdf`) descarta o pedido.
fn may_be_image(url: &str, ty: Option<&str>) -> bool {
    let starts = |s: &str, p: &str| s.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p));
    if let Some(t) = ty.map(str::trim).filter(|t| !t.is_empty()) {
        return starts(t, "image/");
    }
    if starts(url, "data:") {
        return starts(url, "data:image/");
    }
    let path = url.split(['?', '#']).next().unwrap_or("");
    let file = path.rsplit('/').next().unwrap_or("");
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    ext.filter(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map_or(true, |e| {
            matches!(
                &*e,
                "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "ico" | "apng"
            )
        })
}

#[derive(Clone, Debug, PartialEq)]
pub struct LinkArea {
    pub rect: Rect,
    /// Não é um link: é a caixa deste elemento, que o motor pediu
    /// (`ComputedStyle::anchor`).
    pub node: Option<NodeId>,
    pub href: Box<str>,
    pub new_tab: bool,
    /// Até onde vai o conteúdo de `node`, que passa da caixa dele (sai do
    /// layout em [`LayoutTree::spills`]).
    pub spill: bool,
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
    /// Até onde a página rola para a direita (pelo menos `width`).
    pub scroll_width: f32,
    pub background: Color,
    /// O fundo que o documento pediu, antes de cair no branco: translúcido
    /// (ou transparente) num `<iframe>`, deixa ver a página de fora.
    pub canvas: Color,
    /// Área que posiciona as imagens de fundo da tela.
    pub canvas_area: Rect,
    /// Itens cuja cor o motor troca sem layout (`ComputedStyle::paint_tag`).
    pub tags: Vec<PaintTag>,
    pub sticky: Vec<StickyBox>,
    pub scrolls: Vec<ScrollBox>,
    /// Origem no documento de cada texto pintado.
    pub texts: Vec<TextSource>,
    /// Da ponta da caixa de um elemento até onde vão as linhas dele, quando
    /// passam dela (mesmo cortadas por reticências ou `line-clamp`).
    pub spills: Vec<(NodeId, Rect)>,
    /// Trilhas usadas pelas grades (pode ter nós que já saíram).
    pub grids: Grids,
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
    dy: u32,
    rtl: bool,
    /// Dentro de colunas: o bloco diz onde pode ser cortado.
    breaks: bool,
    /// `line-clamp` que chega do bloco de fora ([`Lay::clamp_for`]).
    clamp: u32,
}

#[derive(Clone, Debug)]
struct CachedBlock {
    key: BlockKey,
    x: f32,
    y: f32,
    height: f32,
    /// Flutuantes de fora que chegavam ao bloco, e os que ele deixou para
    /// quem vem depois. Relativos ao canto dele (ver [`FloatBox::seen_from`]).
    beside: Vec<FloatBox>,
    added: Vec<FloatBox>,
    items: Vec<It>,
    links: Vec<LinkArea>,
    /// Absolutos à espera de um bloco contêiner mais de fora.
    pend: Vec<Pending>,
    /// Camadas e contextos de empilhamento abertos lá dentro.
    layers: Vec<LNode>,
    stack: Vec<SNode>,
    /// Onde o bloco entrou na pintura: os índices acima e nos itens valem em
    /// relação a isto.
    at: Place,
    /// Lugar do bloco na ordem do documento: a dos contextos acima vale em
    /// relação a ele (a subárvore não mudou).
    seq: u32,
    /// Pseudo-elementos em `pend`, com o lugar deles a partir do bloco. O id
    /// de um pseudo-elemento só vale num layout: vem depois dos da página, e
    /// um elemento novo empurra todos.
    made: Vec<(NodeId, u32)>,
    /// Trechos que não podem ser cortados entre colunas.
    breaks: Vec<(f32, f32)>,
    out: BoxOut,
    /// O mesmo bloco com outras medidas: a célula de uma tabela é medida
    /// numa altura e posta noutra, e uma apagava a outra a cada layout.
    other: Option<Box<CachedBlock>>,
}

/// Lugar de um bloco na pintura: a chave, o contexto e a camada em volta, e
/// quantos contextos e camadas já existiam.
#[derive(Clone, Copy, Debug)]
struct Place {
    key: Key,
    ctx: u32,
    layer: u32,
    stack: u32,
    layers: u32,
}

impl Place {
    /// Leva uma chave daqui para `to`. `None`: ela não é do bloco.
    fn key(&self, key: Key, to: &Place) -> Option<Key> {
        match (key / 2).checked_sub(self.stack) {
            Some(i) => Some((to.stack + i) * 2 + key % 2),
            None => (key == self.key).then_some(to.key),
        }
    }

    fn ctx(&self, ctx: u32, to: &Place) -> Option<u32> {
        match ctx.checked_sub(self.stack) {
            Some(i) => Some(to.stack + i),
            None => (ctx == self.ctx).then_some(to.ctx),
        }
    }

    fn layer(&self, layer: u32, to: &Place) -> Option<u32> {
        match layer.checked_sub(self.layers + 1) {
            Some(i) => Some(to.layers + 1 + i),
            None => (layer == self.layer).then_some(to.layer),
        }
    }
}

/// O que um bloco informa a quem o contém, além da altura.
#[derive(Clone, Copy, Debug, Default)]
struct BoxOut {
    /// Primeira e última linhas de base, a partir do topo da border box.
    base: Option<(f32, f32)>,
    /// Margem de baixo dos filhos que atravessa a borda da caixa.
    margin: f32,
    /// Altura (border box) que o conteúdo pede.
    content_h: f32,
    /// Border box final.
    rect: Rect,
}

/// Cache persistente entre layouts incrementais: guarda larguras intrínsecas
/// (min/max-content) e subárvores de bloco limpas.
#[derive(Debug, Default)]
pub struct LayoutCache {
    widths: rush_dom::NodeMap<(f32, f32)>,
    blocks: rush_dom::NodeMap<CachedBlock>,
    /// Quem sai de `blocks` mantém as trilhas do layout em que entrou.
    grids: Grids,
    /// Quantos itens e caixas o último layout fez: o próximo reserva o lugar
    /// de uma vez, em vez de copiar a lista a cada vez que ela cresce.
    sizes: [usize; 2],
}

impl LayoutCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.widths.clear();
        self.blocks.clear();
    }

    /// Invalida `node`, todos os seus descendentes e todos os seus ancestrais.
    pub fn invalidate_node(&mut self, doc: &Document, node: NodeId) {
        self.forget_below(doc, node);
        let mut cur = doc.flat_parent(node);
        while let Some(p) = cur {
            self.remove_entry(p);
            cur = doc.flat_parent(p);
        }
    }

    /// A lista de filhos de `node` mudou: ele, os ancestrais e os filhos
    /// (numeração de lista, margens que se juntam). O que está abaixo dos
    /// filhos não depende da posição deles; os números de `counter()` não
    /// entram no cache.
    pub fn invalidate_children(&mut self, doc: &Document, node: NodeId) {
        if doc.has_shadows() {
            self.invalidate_node(doc, node);
            return;
        }
        for c in doc.children(node) {
            self.remove_entry(c);
        }
        let mut cur = Some(node);
        while let Some(p) = cur {
            self.remove_entry(p);
            cur = doc.parent(p);
        }
    }

    /// `node` e tudo abaixo dele, com os shadow roots.
    fn forget_below(&mut self, doc: &Document, node: NodeId) {
        self.remove_entry(node);
        for d in doc.descendants(node) {
            self.remove_entry(d);
        }
        if doc.has_shadows() {
            let roots: Vec<NodeId> = std::iter::once(node)
                .chain(doc.descendants(node))
                .filter_map(|n| doc.shadow_root(n))
                .collect();
            for r in roots {
                self.forget_below(doc, r);
            }
        }
    }

    /// Invalida um conjunto de nós (mais seus descendentes e ancestrais).
    pub fn invalidate_nodes(&mut self, doc: &Document, nodes: &[NodeId]) {
        if self.widths.is_empty() && self.blocks.is_empty() {
            return;
        }
        for &n in nodes {
            self.forget_below(doc, n);
            let mut cur = doc.flat_parent(n);
            while let Some(p) = cur {
                if !self.remove_entry(p) {
                    // Ancestral já estava limpo? Ainda pode ter outro campo no cache,
                    // então continuamos só se precisarmos — remove_entry checa os 3.
                }
                cur = doc.flat_parent(p);
            }
        }
    }

    #[inline]
    fn remove_entry(&mut self, n: NodeId) -> bool {
        let a = self.widths.remove(&n).is_some();
        let b = self.blocks.remove(&n).is_some();
        a || b
    }

    pub fn cached_blocks(&self) -> usize {
        self.blocks.len()
    }

    pub fn cached_intrinsics(&self) -> usize {
        self.widths.len()
    }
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
    /// Uma camada do fundo com `background-attachment: fixed`, à espera dos
    /// ladrilhos (não sai do layout; ver [`canvas`]).
    FixedBg(u8),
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

impl LinkArea {
    /// A caixa `rect` do elemento `node`.
    fn of(node: NodeId, rect: Rect) -> LinkArea {
        LinkArea {
            rect,
            node: Some(node),
            href: Box::default(),
            new_tab: false,
            spill: false,
        }
    }
}

impl LayoutTree {
    pub fn link_at(&self, x: f32, y: f32) -> Option<&str> {
        self.link_area_at(x, y).map(|l| &*l.href)
    }

    pub fn link_area_at(&self, x: f32, y: f32) -> Option<&LinkArea> {
        self.links
            .iter()
            .rev()
            .find(|l| l.node.is_none() && l.rect.contains(x, y))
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
        &rush_dom::NodeMap::default(),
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
    box_scrolls: &rush_dom::NodeMap<[f32; 2]>,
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
    box_scrolls: &rush_dom::NodeMap<[f32; 2]>,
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
    box_scrolls: &rush_dom::NodeMap<[f32; 2]>,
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
    let (init_widths, init_blocks) = match cache.as_deref_mut() {
        Some(c) => (std::mem::take(&mut c.widths), std::mem::take(&mut c.blocks)),
        None => (rush_dom::NodeMap::default(), rush_dom::NodeMap::default()),
    };
    let grids = cache
        .as_deref_mut()
        .map(|c| std::mem::take(&mut c.grids))
        .unwrap_or_default();
    let (order, in_order) = tree_order(doc);
    let [n_items, n_links] = cache.as_deref().map_or([0; 2], |c| c.sizes);
    let mut l = Lay {
        doc,
        st: styles,
        m,
        images,
        items: Vec::with_capacity(n_items + n_items / 8),
        links: Vec::with_capacity(n_links + n_links / 8),
        pend: Vec::new(),
        layers: Vec::new(),
        layer: 0,
        key: CONTENT,
        ctx: 0,
        stack: vec![SNode {
            parent: 0,
            z: 0,
            seq: 0,
        }],
        alpha: 1.0,
        fixed_mode: false,
        cb_h: Some(viewport_h),
        viewport: Rect::new(0.0, 0.0, viewport_w, viewport_h),
        width_cache: RefCell::new(init_widths),
        word_widths: inline::WordWidths::default(),
        block_cache: init_blocks,
        use_block_cache: cache.is_some(),
        counted: if cache.is_some() {
            with_counters(doc, styles, orig_nodes)
        } else {
            Default::default()
        },
        orig_nodes,
        last_text: 0,
        line_of: (NodeId::ROOT, 0, false),
        inside: None,
        clamp: (0, NodeId::ROOT),
        stats: Stats::default(),
        floats: Vec::new(),
        asked: std::cell::Cell::new(f32::INFINITY),
        numbers: RefCell::new(Default::default()),
        order,
        in_order,
        frames,
        box_scrolls,
        canvas_from: None,
        scroll_stack: Vec::new(),
        sticky_out: Vec::new(),
        scrolls_out: Vec::new(),
        base_acc: None,
        line_ext: [f32::MIN; 2],
        out: BoxOut::default(),
        volatile: 0,
        kept: 0,
        root_content: (0.0, 0.0),
        subgrids: Default::default(),
        row_subgrids: Default::default(),
        grids,
        break_log: None,
    };
    let t0 = std::time::Instant::now();
    let mut background = Color::WHITE;
    let mut canvas = Color::TRANSPARENT;
    let mut height = 0.0;
    let mut root = Rect::default();
    if let Some(html) = doc.document_element() {
        if let Some(s) = l.style(html) {
            // O papel por baixo da página, no `color-scheme` da raiz.
            let base = if let Some(c) = rush_css::forced_canvas() {
                c
            } else if s.inh().dark {
                Color::rgb(0x12, 0x12, 0x12)
            } else {
                Color::WHITE
            };
            background = base;
            l.canvas_from = l.canvas_source(html);
            if let Some(from) = l.canvas_from.and_then(|n| l.style(n)) {
                if !from.background.is_transparent() {
                    canvas = from.background;
                    background = canvas.over(base);
                }
            }
            if s.display != Display::None {
                height = l.block(html, 0.0, 0.0, viewport_w);
                root = l.out.rect;
                l.root_content.1 = l.root_content.1.max(l.out.content_h);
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
    // Rola tudo o que passa da raiz (`html { height: 100% }` com conteúdo
    // maior), a não ser que a página tranque a rolagem (`overflow: hidden`).
    let hides = |s: &ComputedStyle, i: usize| s.overflow[i] && !s.overflow_scroll[i];
    let mut roots = doc
        .document_element()
        .into_iter()
        .chain(doc.body())
        .filter_map(|n| l.style(n));
    let locked = roots
        .clone()
        .find(|s| s.overflow[0] || s.overflow[1])
        .is_some_and(|s| hides(s, 1));
    // O `<body>` não recorta aqui: `overflow-x: hidden` nele basta para nada
    // passar da largura, mesmo quando a janela segue o `<html>`.
    let locked_x = roots.any(|s| hides(s, 0));
    let mut scroll_width = viewport_w;
    if !locked || !locked_x {
        let (right, bottom) = l.items_extent();
        let (right, bottom) = (right.max(l.root_content.0), bottom.max(l.root_content.1));
        if !locked && bottom > height.max(viewport_h) + 1.0 {
            height = bottom.ceil();
        }
        if !locked_x && right > viewport_w + 1.0 {
            scroll_width = right.ceil();
        }
    }
    let page_h = height.max(viewport_h);
    let page_bounds = Rect::new(0.0, 0.0, scroll_width, page_h);
    let canvas_area = l.paint_canvas(root, page_bounds);
    l.close_sticky(0, page_bounds);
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
        let mut widths = std::mem::take(&mut *l.width_cache.borrow_mut());
        let mut blocks_c = std::mem::take(&mut l.block_cache);
        if generated.is_some() {
            widths.retain(|n, _| (n.0 as usize) < orig_nodes);
            blocks_c.retain(|n, _| (n.0 as usize) < orig_nodes);
        }
        c.widths = widths;
        c.blocks = blocks_c;
        c.grids = l.grids.clone();
        c.sizes = [l.items.len(), l.links.len()];
    }
    let mut links = std::mem::take(&mut l.links);
    let mut spills = Vec::new();
    links.retain(|l| {
        if let Some(n) = l.node.filter(|_| l.spill) {
            spills.push((n, l.rect));
        }
        !l.spill
    });
    let grids = std::mem::take(&mut l.grids);
    let mut sticky = l.take_sticky();
    l.pin_backgrounds(&mut sticky);
    let scrolls = std::mem::take(&mut l.scrolls_out);
    let (items, fixed, tags, texts) = l.finish(&mut sticky, page_h);
    let mut tree = LayoutTree {
        items,
        fixed,
        links,
        width: viewport_w,
        height: page_h,
        scroll_width,
        background,
        canvas,
        canvas_area,
        tags,
        sticky,
        scrolls,
        texts,
        spills,
        grids,
    };
    if view_scroll[0] != 0.0 || view_scroll[1] != 0.0 {
        sticky::apply(
            &mut tree,
            Rect::new(view_scroll[0], view_scroll[1], viewport_w, viewport_h),
        );
    }
    tree
}

/// Os ancestrais dos pseudo-elementos (criados a partir de `first`) que
/// mostram um contador.
fn with_counters(doc: &Document, styles: &Styles, first: usize) -> rush_dom::NodeSet {
    use rush_style::ContentItem;
    let mut out = rush_dom::NodeSet::default();
    for i in first..doc.len() {
        let n = NodeId(i as u32);
        let counts = styles.get(n).is_some_and(|s| {
            s.ext()
                .content
                .iter()
                .flat_map(|c| c.iter())
                .any(|c| matches!(c, ContentItem::Counter(..) | ContentItem::Counters(..)))
        });
        if !counts {
            continue;
        }
        let mut cur = doc.parent(n);
        while let Some(p) = cur.filter(|p| out.insert(*p)) {
            cur = doc.parent(p);
        }
    }
    out
}

// ------------------------------------------------------------------ tipos

/// Chave de pintura: nó da árvore de empilhamento × 2, mais a fase dentro
/// dele ([`OWN_BOX`] ou [`CONTENT`]). `finish` converte em posição final.
type Key = u32;

/// A caixa de quem cria o contexto: fica sob os filhos de `z-index` negativo.
const OWN_BOX: Key = 0;
const CONTENT: Key = 1;

/// Lugar do elemento na camada de cima, se está nela.
#[inline]
fn top_of(s: &ComputedStyle) -> Option<u32> {
    s.ext.as_deref()?.top
}

/// Elemento com lugar próprio na ordem de pintura (posicionado, com
/// `z-index`, opacidade, transformação...).
#[derive(Clone, Copy, Debug)]
struct SNode {
    /// Contexto de empilhamento que o contém.
    parent: u32,
    z: i32,
    /// Posição na ordem do documento.
    seq: u32,
}

/// Posição de pintura de cada chave: em cada contexto, a caixa dele, os
/// filhos de z negativo, o conteúdo e os demais filhos, por (z, documento).
fn paint_ranks(stack: &[SNode]) -> Vec<u32> {
    let mut kids: Vec<Vec<u32>> = vec![Vec::new(); stack.len()];
    for (i, n) in stack.iter().enumerate().skip(1) {
        kids[n.parent as usize].push(i as u32);
    }
    for k in &mut kids {
        k.sort_by_key(|&i| (stack[i as usize].z, stack[i as usize].seq));
    }
    let mut rank = vec![0u32; stack.len() * 2];
    let mut next = 0;
    // Pilha explícita: (nó, já passou pelos negativos).
    let mut todo: Vec<(u32, bool)> = vec![(0, false)];
    while let Some((id, second)) = todo.pop() {
        let list = &kids[id as usize];
        let neg = list.partition_point(|&k| stack[k as usize].z < 0);
        let phase = if second { CONTENT } else { OWN_BOX };
        rank[(id * 2 + phase) as usize] = next;
        next += 1;
        let part = if second { &list[neg..] } else { &list[..neg] };
        if !second {
            todo.push((id, true));
        }
        todo.extend(part.iter().rev().map(|&k| (k, false)));
    }
    rank
}

/// Põe os itens na ordem de pintura, mantendo a de chegada entre os do mesmo
/// lugar. Um item é grande: a ordenação mexe só nos números, e cada item anda
/// uma vez.
fn sort_ranked(items: &mut [It], rank: &[u32]) {
    let of = |it: &It| rank[it.key as usize];
    if items.windows(2).all(|w| of(&w[0]) <= of(&w[1])) {
        return;
    }
    let mut from: Vec<(u32, u32)> = items.iter().map(of).zip(0..).collect();
    from.sort_unstable();
    for i in 0..from.len() {
        // Segue o ciclo: quem vai para `at` está em `from[at]`.
        let mut at = i;
        loop {
            let src = from[at].1 as usize;
            from[at].1 = at as u32;
            if src == i || src == at {
                break;
            }
            items.swap(at, src);
            at = src;
        }
    }
}

/// Posição na lista em construção (itens, links, absolutos pendentes, camadas).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Mark {
    items: usize,
    links: usize,
    pend: usize,
    layers: usize,
    sticky: usize,
    scrolls: usize,
    breaks: usize,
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
    /// De que nós de texto veio um `DisplayItem::Text`.
    src: Option<Origin>,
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
    /// Elemento que participa de um espaço 3D (como pai ou como filho).
    space: Option<Box<SpaceNode>>,
    /// Aberta para um `position: fixed` ([`pins`]).
    pin: Option<NodeId>,
}

/// Transformação 3D de um elemento, resolvida em [`resolve_space`] quando as
/// caixas de todos os envolvidos já têm lugar.
#[derive(Clone, Debug)]
struct SpaceNode {
    node: NodeId,
    parent: Option<NodeId>,
    /// Posição na ordem do documento: acha o contexto em `Lay::stack`.
    seq: u32,
    rect: Rect,
    /// Matriz do elemento relativa ao canto de `rect`.
    m: Mat4,
    own: rush_style::Space,
    backface_hidden: bool,
}

/// Junta perspectiva e `preserve-3d` dos ancestrais às matrizes dos filhos,
/// some com quem está de costas ou atrás de quem olha e ordena os filhos de
/// um espaço preservado pela profundidade.
fn resolve_space(nodes: &mut [LNode], stack: &mut [SNode]) {
    /// O que um espaço passa aos filhos: a matriz acumulada (com a
    /// perspectiva) e a parte dela que a camada do próprio pai já aplica.
    struct Outer {
        m: Mat4,
        applied: Affine,
        preserve: bool,
    }
    let around = |x: f32, y: f32, m: &Mat4| {
        Mat4::translate(x, y, 0.0)
            .then(m)
            .then(&Mat4::translate(-x, -y, 0.0))
    };
    let mut spaces: rush_dom::NodeMap<Outer> = Default::default();
    for n in nodes.iter_mut() {
        let Some(sp) = n.space.as_deref() else {
            continue;
        };
        let r = sp.rect;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let mut m = around(r.x, r.y, &sp.m);
        let mut applied = Affine::IDENTITY;
        if let Some(o) = sp.parent.and_then(|p| spaces.get(&p)) {
            m = o.m.then(&m);
            applied = o.applied;
            if o.preserve {
                let z = (m.depth(cx, cy) * 16.0).round() as i32;
                if let Some(s) = stack.iter_mut().skip(1).find(|s| s.seq == sp.seq) {
                    if z != 0 {
                        s.z = z;
                    }
                }
            }
        }
        let flat = m.flatten(cx, cy);
        if n.l.owner == 0 {
            match (flat, applied.invert()) {
                (Some(f), Some(inv)) if !(sp.backface_hidden && m.backfacing()) => {
                    let local = inv.then(&f);
                    n.l.transform = (local != Affine::IDENTITY).then_some(local);
                }
                _ => n.l.opacity = 0.0,
            }
        }
        if sp.own.preserve || sp.own.perspective.is_some() {
            let (base, applied) = if sp.own.preserve {
                (m, flat.unwrap_or_default())
            } else {
                (Mat4::IDENTITY, Affine::IDENTITY)
            };
            let m = match sp.own.perspective {
                Some(d) => {
                    let x = r.x + sp.own.origin[0].or_zero(r.w);
                    let y = r.y + sp.own.origin[1].or_zero(r.h);
                    base.then(&around(x, y, &Mat4::perspective(d)))
                }
                None => base,
            };
            spaces.insert(
                sp.node,
                Outer {
                    m,
                    applied,
                    preserve: sp.own.preserve,
                },
            );
        }
    }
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
        if l.round_clip.is_some() && !touched[id] && !pins::holds(l.owner) {
            // Nada chega aos cantos: o recorte retangular basta. (O que
            // acompanha a janela chega a eles quando a página rola.)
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
    /// Fração da caixa que fica antes de (`x`, `y`): 0 no começo, 0,5
    /// centralizada, 1 no fim (alinhamento do contêiner flex/grid).
    align: [f32; 2],
    fixed: bool,
    /// Está na camada de cima: só a raiz o coloca.
    top: bool,
    /// Camada, chave e contexto de empilhamento em vigor onde o elemento
    /// aparece no documento.
    layer: u32,
    key: Key,
    ctx: u32,
}

/// Tamanhos impostos pelo pai (flex, grid, absolutos), em border box. Com
/// `w`, o `x` recebido é a borda esquerda da caixa (margens já aplicadas).
#[derive(Clone, Copy, Debug, Default)]
struct Force {
    w: Option<f32>,
    h: Option<f32>,
    /// Desce o conteúdo dentro da caixa (`vertical-align` de células).
    dy: f32,
    /// Bloco no fluxo de um contêiner `direction: rtl`: encosta à direita.
    rtl: bool,
}

/// Marcador de um item de lista.
struct Marker {
    art: MarkerArt,
    w: f32,
    /// Distância até o texto.
    gap: f32,
}

enum MarkerArt {
    Text(String),
    /// Com a altura.
    Image(Arc<Image>, f32),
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
    ctx: u32,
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
    Abs,
    Inline,
    Block(&'a ComputedStyle),
    Float,
}

/// Filho de um contêiner flex/grid: elemento ou trecho de texto anônimo.
struct FItem<'a> {
    node: NodeId,
    s: Option<&'a ComputedStyle>,
    run: Vec<NodeId>,
}

struct Lay<'a> {
    doc: &'a Document,
    /// Posição de cada nó na ordem da árvore (pré-ordem), indexada pelo id.
    /// Os ids não servem: nós criados por script podem ter ids menores que
    /// os dos pais (React cria os filhos antes de anexá-los).
    order: Vec<u32>,
    /// O inverso: o nó de cada posição.
    in_order: Vec<NodeId>,
    st: &'a Styles,
    m: &'a dyn TextMeasurer,
    images: &'a Images,
    items: Vec<It>,
    links: Vec<LinkArea>,
    pend: Vec<Pending>,
    layers: Vec<LNode>,
    /// Camada atual (índice + 1; 0 = nenhuma).
    layer: u32,
    key: Key,
    /// Contexto de empilhamento atual (índice em `stack`).
    ctx: u32,
    stack: Vec<SNode>,
    alpha: f32,
    fixed_mode: bool,
    /// Altura definida do bloco contêiner (para alturas em %).
    cb_h: Option<f32>,
    viewport: Rect,
    /// (min-content, max-content) por elemento.
    width_cache: RefCell<rush_dom::NodeMap<(f32, f32)>>,
    word_widths: inline::WordWidths,
    block_cache: rush_dom::NodeMap<CachedBlock>,
    use_block_cache: bool,
    orig_nodes: usize,
    /// Índice do último texto pintado por `emit_text`.
    last_text: usize,
    /// Bloco do trecho inline em construção e quebras (`<br>`, `\n`) desde
    /// o último texto dele, e se é um parágrafo com margem embaixo.
    line_of: (NodeId, u8, bool),
    /// Item de lista cujo marcador vai na primeira linha que ele tiver.
    inside: Option<NodeId>,
    /// Linhas que o bloco em construção pode mostrar (0: todas).
    clamp: (u32, NodeId),
    stats: Stats,
    /// Flutuantes do contexto de formatação de bloco atual (coordenadas da
    /// página); cada raiz de BFC começa uma lista nova.
    floats: Vec<FloatBox>,
    /// O ponto mais alto em que o bloco em construção perguntou pelos
    /// flutuantes (ele mesmo ou quem está dentro). Sem perguntas acima do
    /// próprio topo, só importam os que passam dele.
    asked: std::cell::Cell<f32>,
    /// Números dos itens das listas já vistas ([`Lay::item_number`]).
    numbers: RefCell<rush_dom::NodeMap<i64>>,
    frames: Option<&'a Frames>,
    box_scrolls: &'a rush_dom::NodeMap<[f32; 2]>,
    /// Quem deu o fundo à tela (`<html>` ou `<body>`): não o pinta de novo.
    canvas_from: Option<NodeId>,
    /// Contêineres de rolagem abertos em volta do que se diagrama.
    scroll_stack: Vec<sticky::Scroller>,
    sticky_out: Vec<sticky::Draft>,
    scrolls_out: Vec<ScrollBox>,
    /// Primeira e última linhas de base do bloco em construção (na página).
    base_acc: Option<(f32, f32)>,
    /// Até onde vão (direita e embaixo) as linhas do bloco atual, inteiras.
    line_ext: [f32; 2],
    /// Resultado do último bloco diagramado.
    out: BoxOut,
    /// Elementos com `counter()` dentro: o número muda com o que vem antes
    /// no documento, então não vão para o cache.
    counted: rush_dom::NodeSet,
    /// Quantos elementos com desenho que muda sem layout (canvas, vídeo,
    /// quadros) já foram pintados: blocos com eles não vão para o cache.
    volatile: u32,
    /// Itens que os blocos guardados no cache já repetem.
    kept: usize,
    /// Borda direita do `<body>` e fundo do conteúdo dele, mesmo com altura
    /// fixa menor.
    root_content: (f32, f32),
    /// Trilhas do grid pai para os itens com `subgrid`: (larguras, espaço).
    subgrids: rush_dom::NodeMap<(Vec<f32>, f32)>,
    row_subgrids: rush_dom::NodeMap<grid::Sub>,
    grids: Grids,
    /// Trechos indivisíveis do fluxo em colunas em construção.
    break_log: Option<Vec<(f32, f32)>>,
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

impl FloatBox {
    fn translate(&self, dx: f32, dy: f32) -> FloatBox {
        FloatBox {
            left: self.left,
            x0: self.x0 + dx,
            x1: self.x1 + dx,
            top: self.top + dy,
            bottom: self.bottom + dy,
        }
    }

    /// Como um bloco em (`x`, `y`), que não olha acima do próprio topo, vê o
    /// flutuante: `None` se ele já acabou ali; onde começou só importa se
    /// for mais embaixo.
    fn seen_from(&self, x: f32, y: f32) -> Option<FloatBox> {
        let f = self.translate(-x, -y);
        (self.bottom > y).then_some(FloatBox {
            top: f.top.max(0.0),
            ..f
        })
    }

    /// Os mesmos, a menos do arredondamento de quem desceu a página.
    fn alike(a: &[FloatBox], b: &[FloatBox]) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        a.len() == b.len()
            && a.iter().zip(b).all(|(a, b)| {
                a.left == b.left
                    && near(a.x0, b.x0)
                    && near(a.x1, b.x1)
                    && near(a.top, b.top)
                    && near(a.bottom, b.bottom)
            })
    }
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

#[cfg(test)]
thread_local! {
    /// Blocos diagramados nesta thread, para os testes contarem.
    static BLOCKS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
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
        ClipPath::Polygon { pts, evenodd } => {
            let at = |p: &(Len, Len)| (rect.x + p.0.or_zero(rect.w), rect.y + p.1.or_zero(rect.h));
            ClipShape::Path {
                polys: vec![pts.iter().map(at).collect()],
                evenodd: *evenodd,
            }
        }
        ClipPath::Path { d, evenodd, zoom } => {
            let mut polys = rush_svg::flatten(d, 0.05);
            for p in polys.iter_mut().flatten() {
                *p = (rect.x + p.0 * zoom, rect.y + p.1 * zoom);
            }
            ClipShape::Path {
                polys,
                evenodd: *evenodd,
            }
        }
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
        Len::Expr(_) => cb_h.and_then(|b| l.resolve(b)),
        Len::Auto | Len::Fit(_) => None,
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
    let mut last = f32::NEG_INFINITY;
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
    let mut g = Gradient {
        kind,
        stops,
        repeating: g.repeating,
    };
    let (from, period) = g.period();
    let radial = matches!(g.kind, GradientKind::Radial { .. });
    if g.repeating && period * line < 0.01 {
        // Sem comprimento para repetir: a cor da última parada.
        let c = g.stops[g.stops.len() - 1].0;
        g.stops = vec![(c, 0.0), (c, 1.0)];
        g.repeating = false;
    } else if g.repeating && from <= 0.0 && from + period >= 1.0 && !radial {
        // Uma volta só cobre a linha toda (o raio pode acabar antes do canto).
        g.repeating = false;
    }
    if !g.repeating && from < 0.0 {
        // Paradas antes do começo: a linha começa na cor que há em 0.
        let c = g.at(0.0);
        g.stops.retain(|s| s.1 > 0.0);
        g.stops.insert(0, (c, 0.0));
    }
    Some(g)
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
    Some(border_item(outer, r, [w; 4], [color; 4], [o.line; 4]))
}

/// Borda de uma caixa: arredondada uniforme (caso comum, caminho rápido) ou
/// com lados de larguras/cores próprias (com ou sem cantos).
fn border_item(
    rect: Rect,
    radii: Radii,
    widths: [f32; 4],
    colors: [Color; 4],
    lines: [Line; 4],
) -> DisplayItem {
    let same = lines == [Line::Solid; 4]
        && widths.iter().all(|&v| v == widths[0])
        && colors.iter().all(|&c| c == colors[0]);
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
            // Lado sem borda não muda o caminho da linha cheia.
            lines: std::array::from_fn(|i| {
                if widths[i] > 0.0 {
                    lines[i]
                } else {
                    Line::Solid
                }
            }),
        }
    }
}

/// Larguras da borda no desenho: a nativa dos controles conta 2px e é uma
/// linha de 1px, como no Chrome.
fn native_edge(s: &ComputedStyle) -> [f32; 4] {
    if s.native_border && s.border_width == [2.0; 4] && !s.ext().appearance_none {
        [1.0; 4]
    } else {
        s.border_width
    }
}

/// Ordem da árvore (pré-ordem) de cada nó, indexada pelo id; nós fora da
/// árvore ficam com `u32::MAX`. E o inverso, o nó de cada posição.
fn tree_order(doc: &Document) -> (Vec<u32>, Vec<NodeId>) {
    let mut order = vec![u32::MAX; doc.len()];
    let mut nodes = vec![NodeId::ROOT];
    if let Some(o) = order.get_mut(NodeId::ROOT.0 as usize) {
        *o = 0;
    }
    for (i, n) in doc.descendants(NodeId::ROOT).enumerate() {
        if let Some(o) = order.get_mut(n.0 as usize) {
            *o = i as u32 + 1;
        }
        nodes.push(n);
    }
    (order, nodes)
}

/// Máximo de ladrilhos por camada de máscara.
const MASK_TILE_CAP: usize = 1 << 16;
/// A partir de quantos os ladrilhos de um fundo viram um item só.
const MANY_TILES: usize = 32;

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

/// Posição estática de um absoluto filho de flex/grid: alinhado como se fosse
/// o único item, em fração do espaço livre (x, y).
fn static_align(s: &ComputedStyle, cs: &ComputedStyle) -> [f32; 2] {
    let align = |a: Align| match a {
        Align::Center => 0.5,
        Align::End => 1.0,
        _ => 0.0,
    };
    let cross = align(cs.align_self.unwrap_or(s.align_items));
    let rtl = s.inh().rtl;
    let side = |v: f32| if rtl { 1.0 - v } else { v };
    if s.display.is_grid() {
        let x = align(cs.justify_self.unwrap_or(s.justify_items));
        return [side(x), cross];
    }
    let column = s.flex_column;
    let flipped = s.flex_reverse != (rtl && !column);
    let main = match flex::pack(s.justify, flipped, rtl, column) {
        Justify::Center | Justify::SpaceAround | Justify::SpaceEvenly => 0.5,
        Justify::End => 1.0,
        // `space-between` com um item só: no começo do eixo.
        Justify::SpaceBetween if flipped => 1.0,
        _ => 0.0,
    };
    if column {
        [side(cross), main]
    } else {
        [main, cross]
    }
}

/// As caixas de padding e de conteúdo de uma caixa de borda `rect`.
fn inner_boxes(s: &ComputedStyle, rect: Rect) -> (Rect, Rect) {
    let inset = |r: Rect, v: [f32; 4]| {
        Rect::new(
            r.x + v[LEFT],
            r.y + v[TOP],
            (r.w - v[LEFT] - v[RIGHT]).max(0.0),
            (r.h - v[TOP] - v[BOTTOM]).max(0.0),
        )
    };
    let pad = inset(rect, s.border_width);
    (pad, inset(pad, s.padding.map(|p| p.or_zero(rect.w))))
}

/// `background-size` efetivo de uma imagem: sem medidas próprias, `auto` vale
/// `contain`.
fn image_size(pic: &Picture, size: BgSize) -> BgSize {
    match size {
        BgSize::Auto | BgSize::Explicit(Len::Auto, Len::Auto) if pic.ratio_only => BgSize::Contain,
        s => s,
    }
}

/// Os ladrilhos de um fundo como itens: um por um, ou todos num só.
fn tiled(first: DisplayItem, (nx, ny): (usize, usize)) -> Vec<DisplayItem> {
    let t = Tiles {
        first,
        count: (nx as u32, ny as u32),
    };
    if nx.saturating_mul(ny) > MANY_TILES {
        return vec![DisplayItem::Tiles(Box::new(t))];
    }
    let cells = (0..ny as i32).flat_map(|j| (0..nx as i32).map(move |i| (i, j)));
    cells.map(|(i, j)| t.tile(i, j)).collect()
}

/// Ladrilhos de uma camada de máscara (ver [`bg_grid`]).
fn bg_tiles(
    natural: Option<(f32, f32)>,
    r: Rect,
    cover: Rect,
    size: BgSize,
    pos: [BgPos; 2],
    repeat: [bool; 2],
    slack: bool,
) -> Vec<Rect> {
    let Some((t, (nx, ny))) = bg_grid(natural, r, cover, size, pos, repeat, slack) else {
        return Vec::new();
    };
    (0..ny)
        .flat_map(|j| (0..nx).map(move |i| t.translate(i as f32 * t.w, j as f32 * t.h)))
        .take(MASK_TILE_CAP)
        .collect()
}

/// O primeiro ladrilho de uma camada de fundo ou máscara posicionada em `r`
/// (`background-origin`), e quantas colunas e linhas tocam `cover`
/// (`background-clip`).
fn bg_grid(
    natural: Option<(f32, f32)>,
    r: Rect,
    cover: Rect,
    size: BgSize,
    pos: [BgPos; 2],
    repeat: [bool; 2],
    slack: bool,
) -> Option<(Rect, (usize, usize))> {
    let (tw, th) = tile_size(natural, r, size);
    if tw < 0.01 || th < 0.01 {
        return None;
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
    (nx > 0 && ny > 0).then_some((Rect::new(fx, fy, tw, th), (nx, ny)))
}

/// Distribui o espaço livre de uma linha flex (algoritmo da especificação,
/// seção 9.7, com congelamento de itens que batem em min/max).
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
            breaks: self.break_log.as_ref().map_or(0, Vec::len),
        }
    }

    fn place(&self) -> Place {
        Place {
            key: self.key,
            ctx: self.ctx,
            layer: self.layer,
            stack: self.stack.len() as u32,
            layers: self.layers.len() as u32,
        }
    }

    /// O que foi gerado desde `from` só fala de si e do lugar em que entrou?
    /// Aí pode ser repetido noutro layout. Ficam de fora os `fixed` já
    /// postos, os espaços 3D e a camada de cima, que dependem da página.
    fn self_contained(&self, from: &Mark, at: &Place) -> bool {
        self.items[from.items..]
            .iter()
            .all(|it| at.key(it.key, at).is_some() && at.layer(it.layer, at).is_some())
            && self.pend[from.pend..].iter().all(|p| {
                !p.top
                    && at.key(p.key, at).is_some()
                    && at.ctx(p.ctx, at).is_some()
                    && at.layer(p.layer, at).is_some()
            })
            && self.layers[from.layers..]
                .iter()
                .all(|n| n.space.is_none() && n.pin.is_none() && at.layer(n.parent, at).is_some())
            && self.stack[at.stack as usize..]
                .iter()
                .all(|n| n.seq < 1 << 31 && at.ctx(n.parent, at).is_some())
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
            src: None,
        });
    }

    /// Cria uma camada filha da atual e passa a emitir dentro dela.
    fn open_layer(&mut self, l: Layer) -> u32 {
        self.layers.push(LNode {
            parent: self.layer,
            l,
            space: None,
            pin: None,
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
            let b = &mut s.b;
            b.rect = b.rect.translate(dx, dy);
            b.bounds = b.bounds.translate(dx, dy);
            b.port = b.port.map(|p| p.translate(dx, dy));
        }
        let sc_end = to.scrolls.min(self.scrolls_out.len());
        for sc in &mut self.scrolls_out[from.scrolls.min(sc_end)..sc_end] {
            sc.rect = sc.rect.translate(dx, dy);
        }
        self.shift_breaks(from, to, dy);
        self.shift_layers(from, to, dx, dy);
    }

    fn shift_breaks(&mut self, from: Mark, to: Mark, dy: f32) {
        if let Some(log) = &mut self.break_log {
            let end = to.breaks.min(log.len());
            for b in &mut log[from.breaks.min(end)..end] {
                b.0 += dy;
                b.1 += dy;
            }
        }
    }

    fn shift_layers(&mut self, from: Mark, to: Mark, dx: f32, dy: f32) {
        let end = to.layers.min(self.layers.len());
        for n in &mut self.layers[from.layers.min(end)..end] {
            n.l.translate(dx, dy);
            if let Some(s) = &mut n.space {
                s.rect = s.rect.translate(dx, dy);
            }
        }
    }

    /// Entra no contexto de pintura de um elemento (camada, opacidade).
    /// Devolve o estado anterior e a chave da própria caixa do elemento.
    fn enter(&mut self, node: NodeId, s: &ComputedStyle) -> (Saved, Key) {
        let mut saved = Saved {
            key: self.key,
            ctx: self.ctx,
            alpha: self.alpha,
            layer: self.layer,
            own: 0,
        };
        let positioned = s.is_positioned();
        // `z-index` também vale para itens flex e grid não posicionados.
        let z = s.z_index.filter(|_| positioned || self.is_flex_item(node));
        // Transformações, filtros, modos de mistura e máscaras criam contexto
        // de empilhamento, assim como elementos que o motor está animando. A
        // camada só de prontidão sobe o elemento, mas quem tem `z-index`
        // dentro dele continua no contexto de fora.
        let blend = s.blend != Blend::Normal;
        let masked = s.mask.as_ref().is_some_and(|m| m.is_active());
        let clipped = s.ext.as_ref().is_some_and(|e| e.clip_path.is_some());
        let effects =
            s.has_transform() || s.has_filter() || blend || s.anim_stacks || masked || clipped;
        let stacks = s.stacks();
        let ready = s.will_animate && !s.anim_waits;
        let lift = positioned || z.is_some() || s.opacity < 1.0 || stacks || effects || ready;
        let ctx = z.is_some()
            || s.opacity < 1.0
            || stacks
            || effects
            || matches!(s.position, Position::Fixed | Position::Sticky)
            || top_of(s).is_some();
        if lift {
            let (z, seq) = match top_of(s) {
                // Acima até do maior `z-index`, na ordem em que entraram.
                Some(n) => (i32::MAX, (1 << 31) | n),
                None => (z.unwrap_or(0), self.seq(node)),
            };
            self.stack.push(SNode {
                parent: self.ctx,
                z,
                seq,
            });
            self.key = (self.stack.len() as u32 - 1) * 2 + CONTENT;
        }
        // O fundo de quem cria contexto fica sob os filhos de z negativo.
        let mut box_key = self.key;
        if ctx {
            self.ctx = self.key / 2;
            box_key = self.ctx * 2 + OWN_BOX;
        }
        // A parte linear da matriz não depende do tamanho da caixa: dá para
        // saber já se a transformação é só translação (caminho rápido, sem
        // camada) ou se precisa de camada.
        let tf_layer = (s.has_transform()
            && (s.is_3d() || !s.transform_matrix(0.0, 0.0).is_translation()))
            || s.ext.as_deref().is_some_and(|e| e.is_space());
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
                l.owner = self.public(node).0 + 1;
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

    /// O pai de `node`, se ele estabelece um espaço 3D.
    fn space_parent(&self, node: NodeId) -> Option<NodeId> {
        let p = self.doc.parent(node)?;
        self.style(p)?.ext().is_space().then_some(p)
    }

    /// Filho direto (sem contar `display: contents`) de um flex ou grid?
    fn is_flex_item(&self, node: NodeId) -> bool {
        let mut cur = self.doc.parent(node);
        while let Some(p) = cur {
            match self.style(p).map(|s| s.display) {
                Some(Display::Contents) => cur = self.doc.parent(p),
                Some(d) => return d.is_flex() || d.is_grid(),
                None => return false,
            }
        }
        false
    }

    /// Registra uma linha de base (coordenada da página) do bloco atual.
    fn note_base(&mut self, y: f32) {
        self.base_acc = Some(match self.base_acc {
            Some((first, _)) => (first, y),
            None => (y, y),
        });
    }

    fn leave(&mut self, s: Saved) {
        self.key = s.key;
        self.ctx = s.ctx;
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

    /// Borda direita (pelo menos a da janela) e fundo do que foi pintado no
    /// fluxo da página (sombras, filtros e o que os recortes escondem não
    /// contam).
    fn items_extent(&self) -> (f32, f32) {
        let (mut right, mut max) = (self.viewport.w, 0.0f32);
        for it in self.items.iter().filter(|it| !it.fixed) {
            let mut b = match &it.d {
                DisplayItem::Text {
                    x,
                    baseline,
                    text,
                    font,
                    ..
                } => {
                    // A caixa do item é folgada; a largura de verdade só
                    // interessa se ele puder passar da borda.
                    let w = if it.d.bounds().right() > right {
                        self.m.advance(text, font)
                    } else {
                        1.0
                    };
                    Rect::new(*x, *baseline - 1.0, w, 1.0)
                }
                DisplayItem::BoxShadow { .. } => continue,
                // Fundo de reserva de quem anima a cor: não é pintura.
                DisplayItem::Rect { color, .. } if color.a == 0 => continue,
                d => d.bounds(),
            };
            if b.bottom() <= max && b.right() <= right && it.layer == 0 {
                continue;
            }
            if let Some(c) = it.clip {
                b = b.intersect(&c);
            }
            let mut l = it.layer;
            while l != 0 && b.h > 0.0 {
                let n = &self.layers[l as usize - 1];
                if let Some(m) = &n.l.transform {
                    b = m.map_rect(&b);
                }
                if let Some(c) = &n.l.clip {
                    b = b.intersect(c);
                }
                if let Some((c, _)) = &n.l.round_clip {
                    b = b.intersect(c);
                }
                l = n.parent;
            }
            if b.h > 0.0 && b.w > 0.0 && b.bottom().is_finite() && b.right().is_finite() {
                max = max.max(b.bottom());
                right = right.max(b.right());
            }
        }
        (right, max)
    }

    /// Ordena por camada de empilhamento, agrupa os itens de cada camada de
    /// efeitos entre `PushLayer`/`PopLayer` e insere as trocas de recorte.
    #[allow(clippy::type_complexity)]
    fn finish(
        self,
        sticky: &mut Vec<StickyBox>,
        page_h: f32,
    ) -> (
        Vec<DisplayItem>,
        Vec<DisplayItem>,
        Vec<PaintTag>,
        Vec<TextSource>,
    ) {
        let (m, st) = (self.m, self.st);
        let doc = self.doc;
        let mut items = self.items;
        let mut nodes = self.layers;
        let mut stack = self.stack;
        if nodes.iter().any(|n| n.space.is_some()) {
            resolve_space(&mut nodes, &mut stack);
        }
        let rank = paint_ranks(&stack);
        sort_ranked(&mut items, &rank);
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
        let held = |n| st.get(n).is_some_and(|s| s.position == Position::Sticky);
        let room = (page_h - self.viewport.h).max(0.0);
        sticky.extend(pins::settle(
            &mut items,
            &mut nodes,
            &mut dead,
            held,
            self.viewport,
            room,
        ));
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
        // Camadas e recortes entram entre os itens.
        page.out.reserve(items.len() * 3 / 2);
        let mut chain = Vec::new();
        let mut tags = Vec::new();
        let mut texts = Vec::new();
        let shown = selection::shown();
        let bad = rush_style::fields::misspelled();
        let caret_at = shown.as_ref().and_then(|v| {
            let found = items
                .iter()
                .enumerate()
                .filter_map(|(i, it)| Some((i, &*it.src.as_ref()?.pieces)));
            v.caret_item(found)
        });
        for (i, it) in items.into_iter().enumerate() {
            let out = if it.fixed { &mut fixed } else { &mut page };
            chain.clear();
            let mut l = it.layer;
            while l != 0 {
                chain.push(l);
                l = parent(&nodes, l);
            }
            chain.reverse();
            out.enter_chain(&chain, &nodes);
            // Seleção por baixo do texto, cursor por cima.
            let mut caret = None;
            if let (Some(v), Some(Origin { pieces: src, .. })) = (&shown, &it.src) {
                let owner = src.first().map(|p| p.node);
                let s = owner.and_then(|n| {
                    let e = st.get(n).filter(|_| doc.element(n).is_some());
                    e.or_else(|| st.get(doc.parent(n)?))
                });
                for d in v.marks(&it.d, src, s, m) {
                    out.item(it.clip, d);
                }
                caret = caret_at
                    .filter(|c| c.0 == i)
                    .and_then(|c| v.caret(&it.d, src, c.1, s, m));
            }
            let waves = match (&bad, &it.src) {
                (Some(b), Some(o)) => spell::waves(&it.d, &o.pieces, b, m),
                _ => Vec::new(),
            };
            let index = out.item(it.clip, it.d);
            for d in waves {
                out.item(it.clip, d);
            }
            if let Some(d) = caret {
                out.item(it.clip, d);
            }
            if let Some(src) = it.src {
                texts.push(TextSource {
                    fixed: it.fixed,
                    index,
                    clip: it.clip,
                    origin: src,
                });
            }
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
        (page.end(), fixed.end(), tags, texts)
    }

    /// Filhos para layout, com `display: contents` achatado.
    fn kids(&self, node: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.push_kids(node, &mut out);
        if let Some(l) = self.legend_of(node) {
            out.retain(|&c| c != l);
        }
        out
    }

    /// O elemento que torna o próprio conteúdo editável.
    fn is_edit_root(&self, node: NodeId) -> bool {
        let parent = self.doc.parent(node).and_then(|p| self.style(p));
        !parent.is_some_and(|p| p.inh().editable)
    }

    /// A `<legend>` que vai em cima da borda do `<fieldset>` `node`: a
    /// primeira que não flutua nem sai do fluxo.
    fn legend_of(&self, node: NodeId) -> Option<NodeId> {
        if !self.doc.is_tag(node, "fieldset") {
            return None;
        }
        self.doc.children(node).find(|&c| {
            self.doc.is_tag(c, "legend")
                && self.style(c).is_some_and(|s| {
                    !matches!(s.display, Display::None | Display::Contents)
                        && s.float == Float::None
                        && !s.is_out_of_flow()
                })
        })
    }

    /// Diagrama a legenda com a border box em `y`, na largura do conteúdo.
    /// Devolve a caixa dela e a altura com as margens.
    fn legend(&mut self, l: NodeId, x: f32, y: f32, cb_w: f32) -> (Rect, f32) {
        let Some(s) = self.style(l) else {
            return (Rect::default(), 0.0);
        };
        let [mt, mr, mb, ml] = s.margin.map(|m| m.or_zero(cb_w));
        let room = cb_w - ml - mr;
        let width = |v: Len| self.width_of(l, s, v, cb_w, room);
        let fit = Len::Fit(Fit::Content);
        let mut w = width(if s.width.is_auto() { fit } else { s.width }).unwrap_or(0.0);
        w = w.min(width(s.max_width).unwrap_or(f32::INFINITY));
        w = w.max(width(s.min_width).unwrap_or(0.0));
        // Margens automáticas, `align` e `justify-self` escolhem o lado.
        let align = self.doc.element(l).and_then(|e| e.attr("align"));
        let rtl = self.in_rtl(l);
        let side = match (s.margin[LEFT].is_auto(), s.margin[RIGHT].is_auto()) {
            (true, true) => 0.5,
            (true, false) => 1.0,
            (false, true) => 0.0,
            _ => match (
                align.map(str::to_ascii_lowercase).as_deref(),
                s.justify_self,
            ) {
                (_, Some(Align::Center)) => 0.5,
                (_, Some(Align::End)) => 1.0 - rtl as u8 as f32,
                (Some("center"), None) => 0.5,
                (Some("right"), None) => 1.0,
                (Some("left"), None) => 0.0,
                _ => rtl as u8 as f32,
            },
        };
        let lx = x + ml + side * (room - w).max(0.0);
        let force = Force {
            w: Some(w),
            rtl,
            ..Force::default()
        };
        let h = self.block_ex(l, lx, y + mt, w, force);
        (Rect::new(lx, y + mt, w, h), mt + h + mb)
    }

    fn push_kids(&self, node: NodeId, out: &mut Vec<NodeId>) {
        // `<details>` fechado: só o resumo, nem o texto solto aparece.
        let closed = self.doc.is_tag(node, "details")
            && self
                .doc
                .element(node)
                .is_some_and(|e| e.attr("open").is_none());
        for c in self.doc.children(node) {
            if closed && !self.doc.is_tag(c, "summary") {
                continue;
            }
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
        control::line_box(self.m, s)
    }

    /// Altura de linha em px, com `normal` vindo das métricas da fonte.
    fn line_h(&self, s: &ComputedStyle) -> f32 {
        self.line_box(s).1
    }

    fn horizontal(&self, node: NodeId, s: &'a ComputedStyle, cb_w: f32) -> Horizontal {
        let bl = s.border_width[LEFT];
        let br = s.border_width[RIGHT];
        let pl = s.padding[LEFT].or_zero(cb_w);
        let pr = s.padding[RIGHT].or_zero(cb_w);
        let bp = bl + br + pl + pr;
        let ml_auto = s.margin[LEFT].is_auto();
        let mr_auto = s.margin[RIGHT].is_auto();
        let mut ml = s.margin[LEFT].or_zero(cb_w);
        let mut mr = s.margin[RIGHT].or_zero(cb_w);
        let fill = (cb_w - ml - mr - bp).max(0.0);
        let width = |l: Len| {
            self.width_of(node, s, l, cb_w, cb_w - ml - mr)
                .map(|w| (w - bp).max(0.0))
        };
        let mut w = width(s.width).unwrap_or(fill);
        if let Some(mx) = width(s.max_width) {
            w = w.min(mx);
        }
        if let Some(mn) = width(s.min_width) {
            w = w.max(mn);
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
        let force = Force {
            rtl: self.in_rtl(node),
            ..Force::default()
        };
        self.block_ex(node, x, y, cb_w, force)
    }

    /// Lugar de `node` na ordem do documento.
    fn seq(&self, node: NodeId) -> u32 {
        self.order.get(node.0 as usize).copied().unwrap_or(node.0)
    }

    /// Como quem pediu o layout conhece `node`: um pseudo-elemento só tem nó
    /// na cópia do documento usada aqui.
    fn public(&self, node: NodeId) -> NodeId {
        if (node.0 as usize) < self.orig_nodes {
            return node;
        }
        self.st.parts.get(&node).copied().unwrap_or(node)
    }

    /// O motor quer saber onde ficou a caixa de `node`?
    fn wants_box(&self, node: NodeId, s: &ComputedStyle) -> bool {
        s.anchor || (self.st.all_boxes && (node.0 as usize) < self.orig_nodes)
    }

    /// O contêiner de `node` escreve da direita para a esquerda?
    fn in_rtl(&self, node: NodeId) -> bool {
        self.doc
            .parent(node)
            .and_then(|p| self.style(p))
            .is_some_and(|s| s.inh().rtl)
    }

    /// O `line-clamp` do bloco de fora vale para as linhas de `node`? Só
    /// quando ele é tudo o que há lá dentro (`<h3><a>título</a></h3>`, com o
    /// `<a>` em bloco): com mais de um filho, cada um teria a sua conta.
    fn clamp_for(&self, node: NodeId, s: &ComputedStyle) -> u32 {
        let (n, of) = self.clamp;
        if n == 0 || s.display != Display::Block || self.doc.parent(node) != Some(of) {
            return 0;
        }
        let blank = |c: NodeId| match self.doc.data(c) {
            NodeData::Text(t) => t.trim().is_empty(),
            NodeData::Element(_) => false,
            _ => true,
        };
        let alone = self.doc.children(of).all(|c| c == node || blank(c));
        if alone {
            n
        } else {
            0
        }
    }

    /// Diagrama um elemento como caixa de bloco. `y` é o topo da border box;
    /// devolve a altura da border box.
    fn block_ex(&mut self, node: NodeId, x: f32, y: f32, cb_w: f32, force: Force) -> f32 {
        let Some(s) = self.style(node) else {
            return 0.0;
        };
        // Raiz de BFC: flutuantes de fora não entram, os de dentro não saem e
        // a altura automática os contém.
        let table = matches!(
            s.display,
            Display::Table | Display::TableRow | Display::TableRowGroup
        );
        let bfc = self.is_bfc(node, s)
            || table
            || force.w.is_some()
            || columns_of(s).is_some()
            || self.doc.is_tag(node, "html");
        let cacheable = self.use_block_cache
            && (node.0 as usize) < self.orig_nodes
            && !self.counted.contains(&node)
            && !s.grid_cols.as_ref().is_some_and(|g| g.subgrid)
            && !s.grid_rows.as_ref().is_some_and(|g| g.subgrid);
        let bkey = BlockKey {
            cb_w: cb_w.to_bits(),
            cb_h: self.cb_h.map(f32::to_bits),
            force_w: force.w.map(f32::to_bits),
            force_h: force.h.map(f32::to_bits),
            dy: force.dy.to_bits(),
            rtl: force.rtl,
            alpha: self.alpha.to_bits(),
            fixed_mode: self.fixed_mode,
            breaks: self.break_log.is_some(),
            clamp: self.clamp_for(node, s),
        };
        if !bfc {
            self.ask_floats(y);
        }
        // Um parágrafo ao lado de uma figura só muda se a figura andar em
        // relação a ele: numa página longa da Wikipédia, quase todo o texto
        // está ao lado de alguma.
        let beside: Vec<FloatBox> = match cacheable && !bfc {
            true => self
                .floats
                .iter()
                .filter_map(|f| f.seen_from(x, y))
                .collect(),
            false => Vec::new(),
        };
        if cacheable {
            let mut found = self.block_cache.get(&node);
            while let Some(cb) = found {
                found = cb.other.as_deref();
                if cb.key == bkey && FloatBox::alike(&cb.beside, &beside) {
                    Stats::bump(&self.stats.cache_hits);
                    let dx = x - cb.x;
                    let dy = y - cb.y;
                    let moved = dx != 0.0 || dy != 0.0;
                    let (from, to) = (&cb.at, &self.place());
                    // Garantido na hora de guardar (`self_contained`).
                    let moved_to = "chave de fora do bloco guardado";
                    self.items.reserve(cb.items.len());
                    for it in &cb.items {
                        let mut c = it.clone();
                        if moved {
                            c.translate(dx, dy);
                        }
                        c.key = from.key(c.key, to).expect(moved_to);
                        c.layer = from.layer(c.layer, to).expect(moved_to);
                        self.items.push(c);
                    }
                    let seq = self.seq(node);
                    for p in &cb.pend {
                        let made = cb.made.iter().find(|m| m.0 == p.node);
                        let now = made.and_then(|m| self.in_order.get((seq + m.1) as usize));
                        self.pend.push(Pending {
                            node: now.copied().unwrap_or(p.node),
                            x: p.x + dx,
                            y: p.y + dy,
                            key: from.key(p.key, to).expect(moved_to),
                            ctx: from.ctx(p.ctx, to).expect(moved_to),
                            layer: from.layer(p.layer, to).expect(moved_to),
                            ..*p
                        });
                    }
                    for n in &cb.layers {
                        let mut n = n.clone();
                        n.parent = from.layer(n.parent, to).expect(moved_to);
                        n.l.translate(dx, dy);
                        self.layers.push(n);
                    }
                    for n in &cb.stack {
                        // A ordem no documento muda com o que entra antes.
                        self.stack.push(SNode {
                            parent: from.ctx(n.parent, to).expect(moved_to),
                            seq: seq + (n.seq - cb.seq),
                            ..*n
                        });
                    }
                    self.links.reserve(cb.links.len());
                    for l in &cb.links {
                        let mut c = l.clone();
                        if moved {
                            c.rect = c.rect.translate(dx, dy);
                        }
                        self.links.push(c);
                    }
                    if let Some(log) = &mut self.break_log {
                        log.extend(cb.breaks.iter().map(|b| (b.0 + dy, b.1 + dy)));
                    }
                    self.floats
                        .extend(cb.added.iter().map(|f| f.translate(x, y)));
                    self.kept += cb.items.len();
                    self.out = BoxOut {
                        rect: cb.out.rect.translate(dx, dy),
                        ..cb.out
                    };
                    return cb.height;
                }
            }
        }
        Stats::bump(&self.stats.blocks);
        #[cfg(test)]
        BLOCKS.with(Stats::bump);
        // Marca antes de `enter`: a camada do próprio elemento acompanha os
        // deslocamentos da caixa.
        let start = self.mark();
        let at = self.place();
        let entry_volatile = self.volatile;
        let entry_floats = self.floats.len();
        let entry_kept = self.kept;
        let outer_asked = self.asked.replace(f32::INFINITY);
        let outer_base = self.base_acc.take();
        let clamp = s.ext().line_clamp.map_or(bkey.clamp, |n| n.max(1));
        let outer_clamp = std::mem::replace(&mut self.clamp, (clamp, node));
        let outer_ext = std::mem::replace(&mut self.line_ext, [f32::MIN; 2]);
        let (saved, box_key) = self.enter(node, s);
        let parent_cb_h = self.cb_h;
        let replaced = self.is_replaced(node);
        let mut hz = self.horizontal(node, s, cb_w);
        let mut rsize = None;
        // Controles de formulário em bloco (ou itens flex/grid): largura e
        // altura intrínsecas como no inline, e o desenho nativo dentro.
        let control = match self.doc.element(node) {
            Some(e) if control::is_control(e) => {
                control::control_info(self.doc, self.m, node, e, s)
            }
            _ => None,
        };
        if let Some(c) = &control {
            if force.w.is_none() && s.width.is_auto() {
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

        let mut table_cols = Vec::new();
        if table {
            let fill = s.display != Display::Table
                || force.w.is_some()
                || !matches!(s.width, Len::Auto | Len::Fit(_))
                || s.width == Len::Fit(Fit::Stretch);
            let (cols, total) = self.table_columns(node, s, hz.w, fill);
            if force.w.is_none() && (total < hz.w || hz.ml_auto) {
                let center = self
                    .doc
                    .parent(node)
                    .and_then(|p| self.style(p))
                    .is_some_and(|ps| ps.text_align == TextAlign::BlockCenter);
                let free = (hz.w - total).max(0.0);
                if (hz.ml_auto && hz.mr_auto) || center {
                    hz.ml += free / 2.0;
                    hz.mr += free / 2.0;
                } else if hz.ml_auto {
                    hz.ml += free;
                }
            }
            hz.w = total;
            table_cols = cols;
        }

        // Medidas que sobram ou faltam: em `rtl` quem cede é a margem esquerda.
        let bx = if force.rtl && (hz.ml_auto || !hz.mr_auto) {
            x + cb_w - hz.mr - hz.bp() - hz.w
        } else {
            x + hz.ml
        };
        let cx = bx + hz.bl + hz.pl;
        let legend = self.legend_of(node).map(|l| self.legend(l, cx, y, hz.w));
        // A legenda ocupa o lugar da borda de cima; `extra` é o que passa.
        let line = s.border_width[TOP];
        let bt = legend.map_or(line, |(_, h)| line.max(h));
        let extra = bt - line;
        let bb = s.border_width[BOTTOM];
        let pt = s.padding[TOP].or_zero(cb_w);
        let pb = s.padding[BOTTOM].or_zero(cb_w);
        let vbp = bt + pt + pb + bb;
        let to_content_h = |h: f32| {
            if s.border_box {
                (h - vbp).max(0.0)
            } else {
                (h - extra).max(0.0)
            }
        };
        let height = |l: Len| match l {
            Len::Fit(Fit::Stretch) => parent_cb_h.map(|b| {
                let m = s.margin[TOP].or_zero(cb_w) + s.margin[BOTTOM].or_zero(cb_w);
                (b - m - vbp).max(0.0)
            }),
            l => resolve_h(l, parent_cb_h).map(to_content_h),
        };
        let min_h = height(s.min_height).unwrap_or(0.0);
        let max_h = height(s.max_height).unwrap_or(f32::INFINITY);
        let mut h_def = force
            .h
            .map(|h| (h - vbp).max(0.0))
            .or_else(|| height(s.height))
            .or(rsize);
        // Com a altura tirada da proporção, `min-height: auto` é o conteúdo:
        // o que não cabe faz a caixa crescer, em vez de vazar sobre o resto.
        let mut grows = false;
        if h_def.is_none() {
            if let Some(ar) = s.aspect_ratio {
                grows = s.height.is_auto()
                    && s.min_height.is_auto()
                    && !s.clips()
                    && !replaced
                    && control.is_none();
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

        let cy = y + bt + pt;
        if s.display == Display::ListItem {
            if self.marks_inside(s) {
                self.inside = Some(node);
            } else {
                self.outside_marker(node, s, cx, cy, hz.w);
            }
        }
        let content_mark = self.mark();
        let is_canvas = matches!(self.doc.tag(node), Some("html") | Some("body"));
        let is_scroller = !is_canvas
            && !replaced
            && control.is_none()
            // `overflow` não rola tabelas.
            && !table
            && (s.overflow_scroll[0] || s.overflow_scroll[1]);
        // `hidden` também é contêiner de rolagem (`clip` não): o sticky de
        // dentro se prende a ele, não à janela.
        let is_port = is_scroller
            || (!is_canvas && !replaced && control.is_none() && !table && s.scroll_container());
        if is_port {
            let h = hd.def.or(Some(hd.max).filter(|h| h.is_finite()));
            let size = [Some(hz.w + hz.pl + hz.pr), h.map(|h| h + pt + pb)];
            self.scroll_stack.push((node, size));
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
        let mut out_margin = 0.0f32;
        let mut ch = if let Some(c) = &control {
            let h = hd.def.unwrap_or(c.content_h.min(hd.max).max(hd.min));
            if s.visible {
                self.control_paint(c, s, Rect::new(cx, cy, hz.w, h));
            }
            if let Some(base) = self.control_base(c, s, h) {
                self.note_base(cy + base);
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
            let asked = self.asked.get();
            let outer = bfc.then(|| std::mem::take(&mut self.floats));
            // Altura vinda da proporção: é o mínimo, o conteúdo a faz crescer.
            let room = match hd.def {
                Some(h) if grows => HDef {
                    def: None,
                    min: h,
                    ..hd
                },
                _ => hd,
            };
            let mut h = match s.display {
                d if d.is_flex() => self.flex(node, s, cx, cy, hz.w, room),
                d if d.is_grid() => self.grid(node, s, cx, cy, hz.w, room),
                _ if table => self.table(node, s, &table_cols, cx, cy, hz.w, hd),
                _ => match columns_of(s) {
                    Some(c) => self.columns(node, s, c, cx, cy, hz.w, hd),
                    None => {
                        let top = !bfc && self.collapses_top(node, s);
                        let (mut h, pending) = self.flow(node, s, cx, cy, hz.w, top);
                        if h == 0.0 && s.inh().editable && self.is_edit_root(node) {
                            h = self.empty_host(node, s, cx, cy, hz.w);
                        }
                        // A margem do último filho atravessa a borda de baixo.
                        if !bfc && pb == 0.0 && bb == 0.0 && hd.def.is_none() && hd.min == 0.0 {
                            out_margin = pending;
                            h
                        } else if grows {
                            h
                        } else {
                            (h + pending).max(0.0)
                        }
                    }
                },
            };
            if let Some(outer) = outer {
                let inner = std::mem::replace(&mut self.floats, outer);
                if let Some(b) = inner.iter().map(|f| f.bottom).reduce(f32::max) {
                    h = h.max(b - cy);
                }
                self.asked.set(asked);
            }
            h
        };
        // Item vazio: não houve linha para levar o marcador.
        if self.inside == Some(node) {
            self.inside = None;
            if let Some(m) = self.marker_of(node, s) {
                let base = self.line_box(s).0;
                let x = if s.inh().rtl { cx + hz.w - m.w } else { cx };
                self.paint_marker(s, m, x, cy + base);
            }
        }
        let raw_ch = ch;
        let content_w = if is_scroller && s.overflow_scroll[0] {
            let mut max_r = cx + hz.w + hz.pr;
            for it in &self.items[content_mark.items..] {
                // Fundo de reserva (o de verdade é transparente) não conta.
                if matches!(it.d, DisplayItem::Rect { color, .. } if color.a == 0) {
                    continue;
                }
                let b = it
                    .clip
                    .map_or(it.d.bounds(), |c| it.d.bounds().intersect(&c));
                if b.w <= 0.0 || !b.right().is_finite() || b.right() <= max_r {
                    continue;
                }
                // `bounds()` é folgado de propósito (descarte na pintura);
                // a rolagem precisa da largura de verdade, sem sombras.
                let right = match &it.d {
                    DisplayItem::Text { x, text, font, .. } => x + self.m.advance(text, font),
                    DisplayItem::BoxShadow { rect, .. } => rect.right(),
                    _ => b.right(),
                };
                max_r = max_r.max(right.min(b.right()));
            }
            (max_r - (bx + hz.bl)).max(hz.w + hz.pl + hz.pr)
        } else {
            hz.w + hz.pl + hz.pr
        };
        let content_h = raw_ch + pt + pb;
        if s.ext.is_some() && intrinsic::size_contained(s, 2) {
            ch = 0.0;
        }
        if hd.def.is_none() {
            let list = self
                .doc
                .element(node)
                .filter(|e| rush_style::fields::is_list_box(e));
            if let Some(e) = list {
                ch = control::list_height(self.doc, self.st, self.m, node, e, s);
            }
        }
        ch = hd.clamp(match hd.def {
            // Numa célula, `height` é o mínimo: o conteúdo a faz crescer.
            Some(h) if s.display == Display::TableCell || grows => h.max(ch),
            Some(h) => h,
            None => ch,
        });
        if s.display.is_flex() || s.display.is_grid() {
            let from = content_mark.pend.min(self.pend.len());
            for i in from..self.pend.len() {
                let n = self.pend[i].node;
                if let Some(cs) = self.style(n).filter(|_| self.doc.parent(n) == Some(node)) {
                    let a = static_align(s, cs);
                    let p = &mut self.pend[i];
                    p.align = a;
                    p.x = cx + a[0] * hz.w;
                    p.y = cy + a[1] * ch;
                }
            }
        }
        self.cb_h = parent_cb_h;
        // Células de tabela descem o conteúdo; botões o centralizam.
        let mut dy = force.dy;
        if ch > raw_ch
            && self.doc.is_tag(node, "button")
            && !s.display.is_flex()
            && !s.display.is_grid()
        {
            dy += (ch - raw_ch) / 2.0;
        }
        if dy != 0.0 {
            self.shift(content_mark, None, 0.0, dy);
        }
        self.clamp = outer_clamp;
        let base = std::mem::replace(&mut self.base_acc, outer_base)
            .map(|(first, last)| (first - y + dy, last - y + dy));

        let bw = hz.bp() + hz.w;
        let bh = vbp + ch;
        let rect = Rect::new(bx, y, bw, bh);
        let pad = Rect::new(bx + hz.bl, y + bt, hz.w + hz.pl + hz.pr, ch + pt + pb);

        let ext = std::mem::replace(&mut self.line_ext, outer_ext);
        if self.wants_box(node, s) && !is_canvas {
            let mut end = [ext[0], ext[1] + dy];
            if s.scroll_container() {
                // Numa caixa que rola (mesmo só por script), a margem de
                // dentro do fim também conta.
                end = [end[0] + hz.pr, (end[1] + pb).max(pad.y + content_h)];
            }
            if end[0] > pad.right() + 0.01 || end[1] > pad.bottom() + 0.01 {
                let (r, b) = (end[0].max(pad.right()), end[1].max(pad.bottom()));
                self.links.push(LinkArea {
                    spill: true,
                    ..LinkArea::of(self.public(node), Rect::new(bx, y, r - bx, b - y))
                });
            }
        }
        if self.sticky_out.len() > content_mark.sticky {
            let (w, h) = if is_scroller {
                (content_w.max(pad.w), content_h.max(pad.h))
            } else {
                (pad.w, pad.h)
            };
            let content = Rect::new(pad.x + hz.pl, pad.y + pt, w - hz.pl - hz.pr, h - pt - pb);
            self.close_sticky(content_mark.sticky, content);
        }

        // Absolutos que têm este elemento como bloco contêiner.
        // Transformações e filtros também contêm os `fixed` descendentes.
        if s.is_positioned() || s.contains_fixed() {
            self.place_pending_ex(start.pend, pad, false, s.contains_fixed());
        }
        if is_port {
            self.scroll_stack.pop();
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
        if is_port {
            self.port_sticky(content_mark.sticky, node, pad);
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
        if !is_canvas || self.paints_own_box(node, s) {
            let mut bg = match legend {
                Some((l, _)) => self.fieldset_items(s, rect, l, box_key),
                None if self.canvas_from == Some(node) => {
                    self.box_items(&canvas::without_background(s), rect, box_key)
                }
                None => self.box_items(s, rect, box_key),
            };
            canvas::own(&mut bg, node);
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
                        node: None,
                        href: href.into(),
                        new_tab,
                        spill: false,
                    });
                }
            }
        }
        // Caixa pedida pelo motor (hover, animações; ver `ComputedStyle::anchor`).
        if self.wants_box(node, s) {
            self.links.push(LinkArea::of(self.public(node), rect));
        }
        // Deslocamentos visuais: `position: relative` e `translate`.
        let (mut dx, mut dy) = (0.0, 0.0);
        if s.position == Position::Relative {
            (dx, dy) = self.relative_offset(s, cb_w, parent_cb_h);
        }
        if saved.own != 0 {
            let parent = self.space_parent(node);
            let own = s.ext().space.as_deref().copied().unwrap_or_default();
            if parent.is_some() || s.ext().is_space() || s.is_3d() || s.ext().backface_hidden {
                // Quem recorta ou agrupa achata os filhos.
                let flat = s.clips() || s.opacity < 1.0 || s.has_filter();
                self.layers[saved.own as usize - 1].space = Some(Box::new(SpaceNode {
                    node,
                    parent,
                    seq: self.seq(node),
                    rect,
                    m: s.transform_mat4(bw, bh),
                    own: rush_style::Space {
                        preserve: own.preserve && !flat,
                        ..own
                    },
                    backface_hidden: s.ext().backface_hidden,
                }));
            }
        }
        if s.has_transform() {
            let m = s.transform_matrix(bw, bh);
            if m.is_translation() && !s.is_3d() {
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
                let mask = self.resolve_mask(m, s, rect).map(Box::new);
                self.layers[saved.own as usize - 1].l.mask = mask;
            }
            if let Some(cp) = s.ext.as_deref().and_then(|e| e.clip_path.as_deref()) {
                let shape = resolve_clip_path(cp, rect);
                self.layers[saved.own as usize - 1].l.clip_path = Some(Box::new(shape));
            }
        }
        if let Some(c) = s.clip_rect(rect) {
            self.clip_since(start, c);
        }
        self.shift(start, None, dx, dy);
        // O deslocamento é só visual: não muda onde as colunas são cortadas.
        self.shift_breaks(start, self.mark(), -dy);
        if s.position == Position::Sticky {
            self.note_sticky(node, s, rect.translate(dx, dy));
        }
        self.leave(saved);
        self.out = BoxOut {
            base,
            margin: out_margin,
            content_h: raw_ch + vbp,
            rect: rect.translate(dx, dy),
        };
        if is_canvas && self.doc.is_tag(node, "body") {
            let bottom = y + self.out.content_h + s.margin[BOTTOM].or_zero(cb_w);
            self.root_content = (self.out.rect.right(), bottom);
        }
        if self.break_log.is_some() {
            let whole = s.ext().break_inside_avoid
                || is_scroller
                || replaced
                || control.is_some()
                || table
                || s.display.is_flex()
                || s.display.is_grid();
            if whole {
                if let Some(log) = &mut self.break_log {
                    log.truncate(start.breaks);
                }
                self.keep_together(y, bh);
            }
        }
        let item_count = self.items.len() - start.items;
        let asked = self.asked.get();
        self.asked.set(asked.min(outer_asked));
        if cacheable
            // Guardar um bloco repete os itens dos que ele contém: os grandes
            // só valem a pena quando quase nada deles já está guardado.
            && (item_count <= 96 || (self.kept - entry_kept) * 2 < item_count)
            && asked >= y
            && self.volatile == entry_volatile
            && self.sticky_out.len() == start.sticky
            && self.scrolls_out.len() == start.scrolls
            && self.self_contained(&start, &at)
        {
            let old = self.block_cache.remove(&node).map(|mut c| {
                c.other = None;
                Box::new(c)
            });
            self.block_cache.insert(
                node,
                CachedBlock {
                    key: bkey,
                    x,
                    y,
                    height: bh,
                    beside,
                    added: self.floats[entry_floats..]
                        .iter()
                        .map(|f| f.translate(-x, -y))
                        .collect(),
                    items: self.items[start.items..].to_vec(),
                    links: self.links[start.links..].to_vec(),
                    pend: self.pend[start.pend..].to_vec(),
                    layers: self.layers[start.layers..].to_vec(),
                    stack: self.stack[at.stack as usize..].to_vec(),
                    at,
                    seq: self.seq(node),
                    made: self.pend[start.pend..]
                        .iter()
                        .filter(|p| p.node.0 as usize >= self.orig_nodes)
                        .map(|p| (p.node, self.seq(p.node) - self.seq(node)))
                        .collect(),
                    breaks: match &self.break_log {
                        Some(log) => log[start.breaks..].to_vec(),
                        None => Vec::new(),
                    },
                    out: self.out,
                    other: old.filter(|c| c.key != bkey),
                },
            );
            self.kept = entry_kept + item_count;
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
        let forced = rush_css::forced_colors().map(|c| (Color::hex(c[1]), Color::hex(c[0])));
        let (thumb_col, track_col) = sb.scrollbar_color.or(forced).unwrap_or(if s.inh().dark {
            (
                Color::rgba(255, 255, 255, 120),
                Color::rgba(255, 255, 255, 28),
            )
        } else {
            (Color::rgba(0, 0, 0, 95), Color::rgba(0, 0, 0, 16))
        });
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
    fn resolve_mask(&self, m: &MaskSpec, s: &ComputedStyle, rect: Rect) -> Option<Mask> {
        let (pad, content) = inner_boxes(s, rect);
        let boxed = |b: BgBox| match b {
            BgBox::Padding => pad,
            BgBox::Content => content,
            BgBox::Border | BgBox::Text => rect,
        };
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
            let mut size = size;
            let area = boxed(nth(&m.origins, i, BgBox::Border));
            let clip = boxed(nth(&m.clips, i, BgBox::Border));
            let (image, natural) = match img {
                BgImage::Gradient(g) => {
                    let (tw, th) = tile_size(None, area, size);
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
                    size = image_size(pic, size);
                    (
                        MaskImage::Image(pic.image.clone()),
                        Some((pic.width * s.zoom(), pic.height * s.zoom())),
                    )
                }
            };
            layers.push(MaskLayer {
                image,
                tiles: bg_tiles(natural, area, clip, size, pos, rep, false),
                clip,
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
        let (pad, content) = inner_boxes(s, rect);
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
            let (clip, cradii) = boxed(lists.map_or(BgBox::Border, |l| l.clip(i)));
            if lists.is_some_and(|l| l.is_fixed(i)) {
                // Os ladrilhos são da janela: entram no fim, em `finish`.
                out.push((
                    DisplayItem::Image {
                        rect: clip,
                        clip,
                        radii: cradii,
                        image: canvas::blank(),
                        alpha: 1.0,
                    },
                    Some((canvas::UNOWNED, TagProp::FixedBg(i as u8))),
                ));
                continue;
            }
            let area = boxed(lists.map_or(BgBox::Padding, |l| l.origin(i))).0;
            for d in self.bg_layer((s, i, layer), area, (clip, cradii), slack) {
                out.push((d, pos_tag));
            }
        }
        out
    }

    /// Ladrilhos da camada `i` do fundo de `s`, posicionada em `area` e
    /// pintada em `clip`.
    fn bg_layer(
        &self,
        (s, i, layer): (&ComputedStyle, usize, &BgImage),
        area: Rect,
        (clip, radii): (Rect, Radii),
        slack: bool,
    ) -> Vec<DisplayItem> {
        let (size, pos, rep) = match s.bg_lists() {
            Some(l) => (
                l.size(i, s.bg_size),
                l.position(i, s.bg_position),
                l.repeat(i, s.bg_repeat),
            ),
            None => (s.bg_size, s.bg_position, s.bg_repeat),
        };
        match layer {
            BgImage::Gradient(g) => {
                let Some((first, n)) = bg_grid(None, area, clip, size, pos, rep, slack) else {
                    return Vec::new();
                };
                // O degradê é relativo ao ladrilho: resolve uma vez (todos
                // têm o mesmo tamanho).
                let unit = Rect::new(0.0, 0.0, first.w, first.h);
                let Some(gradient) = resolve_gradient(g, unit) else {
                    return Vec::new();
                };
                let first = DisplayItem::Gradient {
                    rect: first,
                    clip,
                    radii,
                    gradient: Arc::new(gradient),
                    alpha: 1.0,
                };
                tiled(first, n)
            }
            BgImage::Url(u) => {
                let Some(pic) = self.images.get(&**u) else {
                    return Vec::new();
                };
                let nat = Some((pic.width * s.zoom(), pic.height * s.zoom()));
                let size = image_size(pic, size);
                let Some((first, n)) = bg_grid(nat, area, clip, size, pos, rep, slack) else {
                    return Vec::new();
                };
                let first = DisplayItem::Image {
                    rect: first,
                    clip,
                    radii,
                    image: pic.image.clone(),
                    alpha: 1.0,
                };
                tiled(first, n)
            }
        }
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
                    src: None,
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
                src: None,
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
        let border_img = if s.has_border() && s.ext.is_some() {
            self.border_image_items(s, rect)
        } else {
            None
        };
        if let Some(list) = border_img {
            for d in list {
                add_tagged(d, None);
            }
        } else if s.has_border() {
            add_tagged(
                border_item(
                    rect,
                    radii,
                    native_edge(s),
                    s.border_colors(),
                    s.border_style,
                ),
                tag_of(s, TagProp::Border),
            );
        }
        if let Some(d) = outline_item(s, rect, radii) {
            add_tagged(d, None);
        }
        out
    }

    /// Fundo e borda de um `<fieldset>` com a legenda em `l`: começam no meio
    /// dela, e a borda abre espaço para ela.
    fn fieldset_items(&self, s: &ComputedStyle, rect: Rect, l: Rect, key: Key) -> Vec<It> {
        let line = s.border_width[TOP];
        let drop = (l.y - rect.y + (l.h - line) / 2.0).max(0.0).min(rect.h);
        let rect = Rect::new(rect.x, rect.y + drop, rect.w, rect.h - drop);
        let mut out = Vec::new();
        for it in self.box_items(s, rect, key) {
            if !matches!(
                it.d,
                DisplayItem::Border { .. } | DisplayItem::RoundBorder { .. }
            ) {
                out.push(it);
                continue;
            }
            // Tudo menos o retângulo da legenda.
            let far = 1e7;
            let bands = [
                Rect::new(-far, -far, l.x + far, 2.0 * far),
                Rect::new(l.right(), -far, far, 2.0 * far),
                Rect::new(l.x, -far, l.w, l.y + far),
                Rect::new(l.x, l.bottom(), l.w, far),
            ];
            for b in bands {
                if !b.intersect(&it.d.bounds()).is_empty() {
                    out.push(It {
                        clip: Some(b),
                        ..it.clone()
                    });
                }
            }
        }
        out
    }

    /// `border-image`: as nove partes da imagem sobre a borda de `rect`.
    /// `None` sem imagem (ainda): a borda comum aparece.
    fn border_image_items(&self, s: &ComputedStyle, rect: Rect) -> Option<Vec<DisplayItem>> {
        use rush_style::BorderSide;
        let b = s.ext().border_image.as_deref()?;
        let src = b.source.as_ref()?;
        let bw = s.border_width;
        let out: [f32; 4] = std::array::from_fn(|i| match b.outset[i] {
            BorderSide::Times(n) => n * bw[i],
            BorderSide::Len(l) => l.resolve(0.0).unwrap_or(0.0),
        });
        let area = Rect::new(
            rect.x - out[LEFT],
            rect.y - out[TOP],
            rect.w + out[LEFT] + out[RIGHT],
            rect.h + out[TOP] + out[BOTTOM],
        );
        let (iw, ih, pic) = match src {
            BgImage::Gradient(_) => (area.w, area.h, None),
            BgImage::Url(u) => {
                let p = self.images.get(&**u)?;
                (p.width, p.height, Some(p))
            }
        };
        if iw <= 0.0 || ih <= 0.0 {
            return None;
        }
        // Cortes na imagem e larguras na caixa.
        let vertical = |i: usize| i == TOP || i == BOTTOM;
        let cut: [f32; 4] = std::array::from_fn(|i| {
            let side = if vertical(i) { ih } else { iw };
            b.slice[i].resolve(side).unwrap_or(0.0).clamp(0.0, side)
        });
        let mut w: [f32; 4] = std::array::from_fn(|i| {
            let side = if vertical(i) { area.h } else { area.w };
            match b.width[i] {
                BorderSide::Times(n) => n * bw[i],
                BorderSide::Len(l) => l.resolve(side).unwrap_or(cut[i]),
            }
        });
        let k = (area.w / (w[LEFT] + w[RIGHT]))
            .min(area.h / (w[TOP] + w[BOTTOM]))
            .min(1.0);
        w.iter_mut().for_each(|v| *v *= k);
        // Faixas (origem, tamanho) em cada eixo: na imagem e na caixa.
        let bands = |a: f32, z: f32, len: f32, at: f32| {
            [(at, a), (at + a, (len - a - z).max(0.0)), (at + len - z, z)]
        };
        let (sx, sy) = (
            bands(cut[LEFT], cut[RIGHT], iw, 0.0),
            bands(cut[TOP], cut[BOTTOM], ih, 0.0),
        );
        let (dx, dy) = (
            bands(w[LEFT], w[RIGHT], area.w, area.x),
            bands(w[TOP], w[BOTTOM], area.h, area.y),
        );
        let mut items = Vec::new();
        for (r, (&(sy, sh), &(dy, dh))) in sy.iter().zip(&dy).enumerate() {
            for (c, (&(sx, sw), &(dx, dw))) in sx.iter().zip(&dx).enumerate() {
                if (r == 1 && c == 1 && !b.fill) || sw <= 0.0 || sh <= 0.0 || dw <= 0.0 || dh <= 0.0
                {
                    continue;
                }
                // Quantas repetições cabem num lado, na escala da borda.
                let count = |on: bool, len: f32, tile: f32| {
                    if on && tile > 0.0 {
                        (len / tile).round().clamp(1.0, 256.0)
                    } else {
                        1.0
                    }
                };
                let nx = count(b.repeat[0] && c == 1 && r != 1, dw, sw * dh / sh);
                let ny = count(b.repeat[1] && r == 1 && c != 1, dh, sh * dw / sw);
                let (tw, th) = (dw / nx, dh / ny);
                let (kx, ky) = (tw / sw, th / sh);
                for i in 0..(nx * ny) as usize {
                    let clip = Rect::new(
                        dx + (i % nx as usize) as f32 * tw,
                        dy + (i / nx as usize) as f32 * th,
                        tw,
                        th,
                    );
                    let full = Rect::new(clip.x - sx * kx, clip.y - sy * ky, iw * kx, ih * ky);
                    items.push(match (src, pic) {
                        (_, Some(p)) => DisplayItem::Image {
                            rect: full,
                            clip,
                            radii: Radii::ZERO,
                            image: p.image.clone(),
                            alpha: 1.0,
                        },
                        (BgImage::Gradient(g), _) => DisplayItem::Gradient {
                            gradient: Arc::new(resolve_gradient(
                                g,
                                Rect::new(0.0, 0.0, full.w, full.h),
                            )?),
                            rect: full,
                            clip,
                            radii: Radii::ZERO,
                            alpha: 1.0,
                        },
                        _ => return None,
                    });
                }
            }
        }
        Some(items)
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
            if own_fixed && !p.top {
                p.fixed = false;
            }
            if (p.fixed || p.top) && !root {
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
        let saved_key = std::mem::replace(&mut self.key, p.key);
        let saved_ctx = std::mem::replace(&mut self.ctx, p.ctx);
        let saved_cb_h = self.cb_h;
        let saved_fixed = self.fixed_mode;
        self.cb_h = Some(cb.h);
        if p.fixed {
            self.fixed_mode = true;
            let layer = self.open_layer(Layer::new(Rect::default()));
            self.layers[layer as usize - 1].pin = Some(p.node);
        }
        let l = s.inset[LEFT].resolve(cb.w);
        let r = s.inset[RIGHT].resolve(cb.w);
        let t = resolve_h(s.inset[TOP], Some(cb.h));
        let b = resolve_h(s.inset[BOTTOM], Some(cb.h));
        let ml = s.margin[LEFT].or_zero(cb.w);
        let mr = s.margin[RIGHT].or_zero(cb.w);
        let mt = s.margin[TOP].or_zero(cb.w);
        let mb = s.margin[BOTTOM].or_zero(cb.w);
        let hz = self.horizontal(p.node, s, cb.w);
        let bp = hz.bp();
        let vbp = s.border_width[TOP]
            + s.border_width[BOTTOM]
            + s.padding[TOP].or_zero(cb.w)
            + s.padding[BOTTOM].or_zero(cb.w);
        let to_bh = |v: f32| if s.border_box { v.max(vbp) } else { v + vbp };
        let replaced = self.is_replaced(p.node);

        let avail = (cb.w - l.unwrap_or(0.0) - r.unwrap_or(0.0) - ml - mr).max(0.0);
        let width = |lay: &Self, l: Len| lay.width_of(p.node, s, l, cb.w, avail);
        let w_css = width(self, s.width);
        let mut bw = match (w_css, l, r) {
            (Some(w), ..) => w,
            (None, Some(_), Some(_)) if !replaced => avail,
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
        if let Some(mx) = width(self, s.max_width) {
            bw = bw.min(mx);
        }
        if let Some(mn) = width(self, s.min_width) {
            bw = bw.max(mn);
        }
        let bx = match (l, r) {
            // Largura definida (também `max-content` e as imagens): a sobra
            // vai para as margens automáticas.
            (Some(l), Some(r)) if s.margin[LEFT].is_auto() && (w_css.is_some() || replaced) => {
                let free = cb.w - l - r - bw - mr;
                let part = if s.margin[RIGHT].is_auto() { 0.5 } else { 1.0 };
                cb.x + l + (free * part).max(0.0)
            }
            // Os dois lados e a largura: em `rtl` vale o `right`.
            (Some(_), Some(r)) if (w_css.is_some() || replaced) && self.in_rtl(p.node) => {
                cb.x + cb.w - r - mr - bw
            }
            (Some(l), _) => cb.x + l + ml,
            (None, Some(r)) => cb.x + cb.w - r - mr - bw,
            (None, None) => p.x + ml - p.align[0] * (ml + bw + mr),
        };
        let h_css = resolve_h(s.height, Some(cb.h)).map(to_bh);
        let force_h = match (h_css, t, b) {
            (Some(h), ..) => Some(h),
            (None, Some(t), Some(b)) if !replaced && !s.height.is_content() => {
                Some((cb.h - t - b - mt - mb).max(0.0))
            }
            _ => None,
        };
        let y0 = match t {
            Some(t) => cb.y + t + mt,
            None => p.y + mt,
        };
        let start = self.mark();
        let log = self.break_log.take();
        let bh = self.block_ex(
            p.node,
            bx,
            y0,
            cb.w,
            Force {
                w: Some(bw),
                h: force_h,
                ..Force::default()
            },
        );
        self.break_log = log;
        let y = match (t, b) {
            (Some(t), Some(b))
                if s.margin[TOP].is_auto()
                    && (h_css.is_some() || s.height.is_content() || replaced) =>
            {
                let free = cb.h - t - b - bh - mb;
                let part = if s.margin[BOTTOM].is_auto() { 0.5 } else { 1.0 };
                cb.y + t + (free * part).max(0.0)
            }
            (None, Some(b)) => cb.y + cb.h - b - mb - bh,
            (None, None) => y0 - p.align[1] * (mt + bh + mb),
            _ => y0,
        };
        self.shift(start, None, 0.0, y - y0);
        self.cb_h = saved_cb_h;
        self.fixed_mode = saved_fixed;
        self.layer = saved_layer;
        self.key = saved_key;
        self.ctx = saved_ctx;
    }

    // ---------------------------------------------------------- marcadores

    /// Número de um item de lista entre os irmãos, com `start` e `reversed`
    /// do `<ol>` e `value` do `<li>`.
    fn item_number(&self, node: NodeId) -> i64 {
        if let Some(n) = self.numbers.borrow().get(&node) {
            return *n;
        }
        let Some(list) = self.doc.parent(node) else {
            return 1;
        };
        let items: Vec<NodeId> = self
            .doc
            .children(list)
            .filter(|&c| {
                let s = self.doc.element(c).and_then(|_| self.style(c));
                s.is_some_and(|s| s.display == Display::ListItem)
            })
            .collect();
        let int = |n: NodeId, name: &str| -> Option<i64> {
            let v = self.doc.element(n)?.attr(name)?;
            v.trim().parse::<i32>().ok().map(i64::from)
        };
        let back = self
            .doc
            .element(list)
            .is_some_and(|e| &*e.tag == "ol" && e.attr("reversed").is_some());
        let step = if back { -1 } else { 1 };
        let first = int(list, "start").unwrap_or(if back { items.len() as i64 } else { 1 });
        let mut numbers = self.numbers.borrow_mut();
        let mut cur = first - step;
        for c in items {
            let own = self.doc.is_tag(c, "li").then(|| int(c, "value")).flatten();
            cur = own.unwrap_or(cur + step);
            numbers.insert(c, cur);
        }
        numbers.get(&node).copied().unwrap_or(1)
    }

    /// O marcador do item (`::marker` muda a cor e a fonte dele).
    fn marker_of(&self, node: NodeId, s: &ComputedStyle) -> Option<Marker> {
        let rtl = s.inh().rtl;
        let em = s.font_size;
        // `list-style-image`: a imagem no lugar do marcador.
        let pic = s.inh().list_style_image.as_deref();
        if let Some(pic) = pic.and_then(|u| self.images.get(u)) {
            let (w, h) = if pic.ratio_only {
                let h = (self.line_box(s).0 * 0.5).max(1.0);
                (h * pic.width / pic.height.max(1e-3), h)
            } else {
                (pic.width * s.zoom(), pic.height * s.zoom())
            };
            return Some(Marker {
                art: MarkerArt::Image(pic.image.clone(), h),
                w,
                gap: em * 0.5,
            });
        }
        let mut gap = 0.5;
        let mut text = match s.list_style {
            ListStyle::None => return None,
            ListStyle::Disc => "•".to_string(),
            ListStyle::Circle => "◦".to_string(),
            ListStyle::Square => "▪".to_string(),
            ListStyle::DisclosureOpen | ListStyle::DisclosureClosed => {
                gap = 0.4;
                let open = s.list_style == ListStyle::DisclosureOpen;
                let c = match (open, rtl) {
                    (true, _) => "▾",
                    (_, true) => "◂",
                    _ => "▸",
                };
                c.to_string()
            }
            style => {
                let n = self.item_number(node);
                let pos = u32::try_from(n).ok().filter(|n| *n > 0);
                match (style, pos) {
                    (ListStyle::LowerAlpha, Some(n)) => format!("{}.", alpha(n, false)),
                    (ListStyle::UpperAlpha, Some(n)) => format!("{}.", alpha(n, true)),
                    (ListStyle::LowerRoman, Some(n)) => format!("{}.", roman(n, false)),
                    (ListStyle::UpperRoman, Some(n)) => format!("{}.", roman(n, true)),
                    _ => format!("{n}."),
                }
            }
        };
        // O ponto vem depois do número: à esquerda dele.
        if rtl && text.ends_with('.') {
            text.pop();
            text.insert(0, '.');
        }
        let ms = s.pseudo(rush_style::PseudoElement::Marker).unwrap_or(s);
        let font = ms.font();
        // Números levam um espaço depois; os outros marcadores ficam mais longe.
        let gap = if text.contains('.') {
            self.m.advance(" ", &font)
        } else {
            font.size * gap
        };
        Some(Marker {
            w: self.m.advance(&text, &font),
            gap,
            art: MarkerArt::Text(text),
        })
    }

    fn paint_marker(&mut self, s: &ComputedStyle, m: Marker, x: f32, baseline: f32) {
        if !s.visible {
            return;
        }
        match m.art {
            MarkerArt::Image(image, h) => {
                let r = Rect::new(x, baseline - h, m.w, h);
                self.push(DisplayItem::Image {
                    rect: r,
                    clip: r,
                    radii: Radii::default(),
                    image,
                    alpha: 1.0,
                });
            }
            MarkerArt::Text(text) => {
                let ms = s.pseudo(rush_style::PseudoElement::Marker).unwrap_or(s);
                self.push_tagged(
                    DisplayItem::Text {
                        x,
                        baseline,
                        text: text.into(),
                        font: ms.font(),
                        color: ms.color,
                    },
                    tag_of(s, TagProp::Color).filter(|_| ms.color == s.color),
                );
            }
        }
    }

    /// Marcador fora da caixa, ao lado da primeira linha.
    fn outside_marker(&mut self, node: NodeId, s: &ComputedStyle, cx: f32, cy: f32, cw: f32) {
        if let Some(m) = self.marker_of(node, s) {
            let x = if s.inh().rtl {
                cx + cw + m.gap
            } else {
                cx - m.w - m.gap
            };
            let base = self.line_box(s).0;
            self.paint_marker(s, m, x, cy + base);
        }
    }

    /// O item tem o marcador dentro da caixa, no começo do texto.
    fn marks_inside(&self, s: &ComputedStyle) -> bool {
        s.display == Display::ListItem
            && s.inh().list_inside
            && (s.list_style != ListStyle::None || s.inh().list_style_image.is_some())
    }

    fn classify(&self, child: NodeId) -> Kind<'a> {
        match self.doc.data(child) {
            NodeData::Text(_) => Kind::Inline,
            NodeData::Element(_) => match self.style(child) {
                Some(cs) if cs.display == Display::None => Kind::Skip,
                Some(cs) if cs.is_out_of_flow() => Kind::Abs,
                Some(cs) if cs.float != Float::None => Kind::Float,
                Some(cs) if cs.display.is_block_level() => Kind::Block(cs),
                Some(_) => Kind::Inline,
                None => Kind::Skip,
            },
            _ => Kind::Skip,
        }
    }

    /// Raiz de contexto de formatação: pelo estilo ou por ser `<fieldset>`.
    fn is_bfc(&self, node: NodeId, s: &ComputedStyle) -> bool {
        s.is_bfc_root() || self.doc.is_tag(node, "fieldset")
    }

    /// A margem de cima do primeiro filho atravessa a borda de `node`?
    fn collapses_top(&self, node: NodeId, s: &ComputedStyle) -> bool {
        matches!(s.display, Display::Block | Display::ListItem)
            && s.border_width[TOP] == 0.0
            && s.padding[TOP].or_zero(1.0) == 0.0
            && !self.is_bfc(node, s)
            && columns_of(s).is_none()
            && !self.marks_inside(s)
            && !self.is_replaced(node)
            && !matches!(
                self.doc.tag(node),
                Some("html" | "input" | "textarea" | "select" | "progress" | "meter")
            )
    }

    /// Margem de cima de um bloco, já colapsada com a do primeiro filho.
    fn top_margin(&self, node: NodeId, s: &ComputedStyle, w: f32) -> f32 {
        let mt = s.margin[TOP].or_zero(w);
        if !self.collapses_top(node, s) {
            return mt;
        }
        for c in self.kids(node) {
            match self.classify(c) {
                Kind::Skip | Kind::Abs | Kind::Float => {}
                Kind::Inline => match self.doc.data(c) {
                    NodeData::Text(t) if is_blank(t) && s.white_space.collapses_spaces() => {}
                    _ => break,
                },
                Kind::Block(cs) => {
                    if cs.clear != Clear::None {
                        break;
                    }
                    return collapse(mt, self.top_margin(c, cs, w));
                }
            }
        }
        mt
    }

    /// Fluxo normal: blocos empilhados e trechos inline quebrados em linhas.
    /// Com `skip_top`, a margem de cima do primeiro bloco já foi aplicada
    /// fora da caixa. Devolve a altura e a margem de baixo pendente.
    fn flow(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        skip_top: bool,
    ) -> (f32, f32) {
        let kids = self.kids(node);
        self.flow_kids(node, &kids, s, x, y, w, skip_top)
    }

    /// Como [`Self::flow`], só com os filhos `kids`.
    #[allow(clippy::too_many_arguments)]
    fn flow_kids(
        &mut self,
        node: NodeId,
        kids: &[NodeId],
        s: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        skip_top: bool,
    ) -> (f32, f32) {
        let mut cursor = y;
        let mut pending = 0.0f32;
        let mut first = skip_top;
        let mut run: Vec<NodeId> = Vec::new();
        for &child in kids {
            match self.classify(child) {
                Kind::Skip => {}
                Kind::Abs if run.is_empty() => {
                    if let Some(cs) = self.style(child) {
                        let rtl = s.inh().rtl;
                        self.defer(child, cs, if rtl { x + w } else { x }, cursor + pending);
                        if let Some(p) = self.pend.last_mut().filter(|_| rtl) {
                            p.align[0] = 1.0;
                        }
                    }
                }
                // Flutuantes entram no trecho inline: encurtam as linhas a
                // partir de onde aparecem (ver `inline`).
                Kind::Inline | Kind::Float | Kind::Abs => run.push(child),
                Kind::Block(cs) => {
                    if !run.is_empty() {
                        let end = self.inline_run(&run, node, s, x, cursor, w, pending);
                        first &= end.y == cursor;
                        (cursor, pending) = (end.y, end.pending);
                        run.clear();
                    }
                    // Começa por um bloco: o marcador fica sozinho na linha
                    // de cima.
                    if self.inside == Some(node) {
                        self.inside = None;
                        if let Some(m) = self.marker_of(node, s) {
                            let (base, h) = self.line_box(s);
                            let x = if s.inh().rtl { x + w - m.w } else { x };
                            self.note_base(cursor + pending + base);
                            self.paint_marker(s, m, x, cursor + pending + base);
                            cursor += pending + h;
                            pending = 0.0;
                        }
                    }
                    self.flow_block(child, cs, x, w, &mut cursor, &mut pending, first);
                    first = false;
                }
            }
        }
        if !run.is_empty() {
            let end = self.inline_run(&run, node, s, x, cursor, w, pending);
            (cursor, pending) = (end.y, end.pending);
        }
        (cursor - y, pending)
    }

    /// Um bloco no fluxo, com colapso de margens e `clear`.
    #[allow(clippy::too_many_arguments)]
    fn flow_block(
        &mut self,
        child: NodeId,
        cs: &'a ComputedStyle,
        x: f32,
        w: f32,
        cursor: &mut f32,
        pending: &mut f32,
        first: bool,
    ) {
        let mt = if first {
            0.0
        } else {
            self.top_margin(child, cs, w)
        };
        let mb = cs.margin[BOTTOM].or_zero(w);
        let mut top = *cursor + collapse(*pending, mt);
        let mut cleared = false;
        if let Some(c) = self.clearance(cs.clear, top) {
            cleared = c > top;
            top = top.max(c);
        }
        let own = self.is_bfc(child, cs);
        self.ask_floats(top);
        let h = if (own || self.is_replaced(child)) && self.floats_below(top) {
            // Raiz de BFC não se sobrepõe a flutuantes: fica ao lado.
            let (t, bx, bw) = self.beside_floats(child, cs, top, x, w);
            top = t;
            self.block(child, bx, top, bw)
        } else {
            self.block(child, x, top, w)
        };
        let out = self.out;
        if h == 0.0 && out.base.is_none() && !own {
            if cleared {
                // Desceu para baixo dos flutuantes: quem vem depois também.
                // A margem de cima não passou para o pai.
                let mt = self.top_margin(child, cs, w);
                *cursor = top - mt;
                *pending = collapse(mt, collapse(out.margin, mb));
                return;
            }
            // Bloco vazio: as margens dele se fundem com as vizinhas.
            *pending = collapse(collapse(*pending, mt), collapse(out.margin, mb));
            return;
        }
        if let Some((f, l)) = out.base {
            self.note_base(top + f);
            self.note_base(top + l);
        }
        *cursor = top + h;
        *pending = collapse(out.margin, mb);
    }

    // ------------------------------------------------------------- flutuantes

    /// Algum flutuante do contexto atual passa de `y`?
    fn floats_below(&self, y: f32) -> bool {
        self.floats.iter().any(|f| f.bottom > y)
    }

    /// O bloco em construção depende dos flutuantes que chegam a `y`.
    fn ask_floats(&self, y: f32) {
        self.asked.set(self.asked.get().min(y));
    }

    /// Faixa livre [l, r) de [x0, x1) entre os flutuantes na altura y..y+h.
    fn float_band(&self, y: f32, h: f32, x0: f32, x1: f32) -> (f32, f32) {
        let (mut l, mut r) = (x0, x1);
        let h = h.max(0.01);
        self.ask_floats(y);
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
    /// `y` é onde ela ficaria sem isso.
    fn clearance(&self, c: Clear, y: f32) -> Option<f32> {
        if c == Clear::None {
            return None;
        }
        self.ask_floats(y);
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

    /// Posição de uma raiz de BFC (bloco com `overflow`, `flow-root`...) que
    /// não pode passar por baixo dos flutuantes: (topo, x, largura).
    fn beside_floats(
        &self,
        node: NodeId,
        cs: &'a ComputedStyle,
        top: f32,
        x: f32,
        w: f32,
    ) -> (f32, f32, f32) {
        let need = if cs.width.is_auto() {
            0.0
        } else {
            let hz = self.horizontal(node, cs, w);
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

    // ------------------------------------------------- elementos substituídos

    fn is_replaced(&self, node: NodeId) -> bool {
        match self.doc.tag(node) {
            Some("img" | "svg" | "video" | "audio" | "iframe" | "canvas") => true,
            // Só com a imagem; sem ela, vale o conteúdo de dentro.
            Some("embed" | "object") => {
                let e = self.doc.element(node);
                e.and_then(img_key)
                    .is_some_and(|k| self.images.contains_key(k))
            }
            _ => false,
        }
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
            "img" | "object" | "embed" => {
                if let Some(p) = img_key(e).and_then(|k| self.images.get(k)) {
                    // Os atributos `width`/`height` já entraram na cascata; o
                    // que o CSS devolve para `auto` segue a imagem.
                    let ratio = p.width / p.height.max(1e-3);
                    if p.ratio_only {
                        return (None, None, Some(ratio));
                    }
                    let d = img_density(e);
                    return (Some(p.width / d), Some(p.height / d), Some(ratio));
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
                    return (Some(p.width), Some(p.height), Some(ratio));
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
        // No max-content não há de que tirar a porcentagem: vale `auto`.
        let of_cb = |l: Len| l.resolve(cb_w).filter(|v| v.is_finite()).map(cw);
        let chh = |v: f32| if s.border_box { (v - vbp).max(0.0) } else { v };
        let (iw, ih, ir) = self.intrinsic(node);
        let (iw, ih) = (iw.map(|w| w * s.zoom()), ih.map(|h| h * s.zoom()));
        let ratio = s.aspect_ratio.or(ir);
        let w_css = force
            .w
            .map(|w| (w - bp).max(0.0))
            .or_else(|| match s.width {
                Len::Fit(Fit::Stretch) if cb_w.is_finite() => {
                    let m = s.margin[LEFT].or_zero(cb_w) + s.margin[RIGHT].or_zero(cb_w);
                    Some((cb_w - m - bp).max(0.0))
                }
                l => of_cb(l),
            });
        let h_css = force
            .h
            .map(|h| (h - vbp).max(0.0))
            .or_else(|| resolve_h(s.height, cb_h).map(chh));
        // Só com proporção (`<svg viewBox>` sem tamanho): ocupa a largura
        // disponível, como um bloco.
        let fill = || {
            if cb_w.is_finite() {
                let m = s.margin[LEFT].or_zero(cb_w) + s.margin[RIGHT].or_zero(cb_w);
                (cb_w - bp - m).max(0.0)
            } else if self.doc.is_tag(node, "img") {
                // Numa caixa que encolhe até o conteúdo não sobra largura.
                0.0
            } else {
                300.0
            }
        };
        // Sem nada declarado: 300 × 150, menos a imagem que não chegou.
        let (dw, dh) = if self.doc.is_tag(node, "img") {
            (0.0, 0.0)
        } else {
            (300.0, 150.0)
        };
        let (mut w, mut h) = match (w_css, h_css) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, ratio.map(|r| w / r).or(ih).unwrap_or(dh)),
            (None, Some(h)) => (ratio.map(|r| h * r).or(iw).unwrap_or(dw), h),
            (None, None) => match (iw, ih, ratio) {
                (Some(w), Some(h), _) => (w, h),
                (Some(w), None, r) => (w, r.map_or(dh, |r| w / r)),
                (None, Some(h), r) => (r.map_or(dw, |r| h * r), h),
                (None, None, Some(r)) => {
                    let w = fill();
                    (w, w / r)
                }
                (None, None, None) => (dw, dh),
            },
        };
        let wide = |w: f32| {
            if force.w.is_some() {
                return w;
            }
            let mx = of_cb(s.max_width).unwrap_or(f32::MAX);
            let mn = of_cb(s.min_width).unwrap_or(0.0);
            w.min(mx).max(mn)
        };
        let tall = |h: f32| {
            if force.h.is_some() {
                return h;
            }
            let mx = resolve_h(s.max_height, cb_h).map(chh).unwrap_or(f32::MAX);
            let mn = resolve_h(s.min_height, cb_h).map(chh).unwrap_or(0.0);
            h.min(mx).max(mn)
        };
        // Os limites de um eixo arrastam o outro pela proporção quando ele é
        // `auto` (CSS 2.1, 10.4).
        let (w1, h1) = (wide(w), tall(h));
        match (ratio, w_css, h_css) {
            (Some(r), None, None) => {
                let (fw, fh) = (w1 / w.max(1e-3), h1 / h.max(1e-3));
                if (fw - 1.0) * (fh - 1.0) < 0.0 {
                    // Um cresce e o outro encolhe: cada um no seu limite.
                    (w, h) = (w1, h1);
                } else if fw != 1.0 && (fw < 1.0 || fh < 1.0) == (fw < fh) {
                    // O limite mais apertado manda.
                    (w, h) = (w1, tall(w1 / r));
                } else if fh != 1.0 {
                    (w, h) = (wide(h1 * r), h1);
                }
            }
            (Some(r), Some(_), None) => {
                h = if w1 == w { h1 } else { tall(w1 / r) };
                w = w1;
            }
            (Some(r), None, Some(_)) => {
                w = if h1 == h { w1 } else { wide(h1 * r) };
                h = h1;
            }
            _ => (w, h) = (w1, h1),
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
        if !matches!(&*e.tag, "img" | "svg" | "object" | "embed") {
            self.volatile += 1;
        }
        match &*e.tag {
            "img" | "object" | "embed" => {
                if let Some(pic) = img_key(e).and_then(|k| self.images.get(k)) {
                    self.paint_fit_image(pic, s, content, radii);
                }
            }
            "video" => {
                // Sem quadro nem capa, o vídeo é transparente (o fundo é o da
                // página); com controles, um fundo escuro os deixa visíveis.
                let controls = e.attr("controls").is_some();
                if controls {
                    self.push(DisplayItem::RoundRect {
                        rect: content,
                        radii,
                        color: Color::rgb(18, 18, 22),
                    });
                }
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
                if media_ui::is_away(node) {
                    self.paint_away(content, radii);
                } else {
                    self.paint_cues(node, content, media_ui::covered(node, content));
                }
                if controls {
                    self.paint_media_controls(node, content, radii, true, true);
                }
            }
            "audio" => {
                if e.attr("controls").is_some() {
                    let dark = s.inh().dark;
                    self.paint_media_controls(node, content, radii, false, dark);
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
                    svg_hash(self.doc, self.st, node, self.m),
                    pw,
                    ph,
                    u32::from_be_bytes([c.r, c.g, c.b, c.a]),
                );
                let t = std::time::Instant::now();
                let image = svg_raster(key, || {
                    let size = Some((content.w / s.zoom(), content.h / s.zoom()));
                    raster_svg(self.doc, self.st, node, pw, ph, size, c, Some(self.m))
                });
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
                    ObjectFit::ScaleDown => (content.w / iw).min(content.h / ih).min(1.0),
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

    // --------------------------------------------------------------- flex

    /// Itens de um contêiner flex/grid, na ordem de `order`. Absolutos ficam
    /// pendentes com a posição estática no início do conteúdo.
    fn flex_children(&mut self, node: NodeId, x: f32, y: f32) -> Vec<FItem<'a>> {
        for c in self.kids(node) {
            if let Some(cs) = self.style(c).filter(|_| self.doc.element(c).is_some()) {
                if cs.display != Display::None && cs.is_out_of_flow() {
                    self.defer(c, cs, x, y);
                }
            }
        }
        self.anon_items(node)
    }
}

/// Rasteriza um `<svg>` com os estilos da página. `size` é a caixa dele em
/// px CSS, sem o `zoom` (`None`: o tamanho declarado), `color` é o
/// `currentColor` a usar (o motor o troca sem refazer a cascata); `m`, as
/// fontes da página (`None`: as do sistema).
#[allow(clippy::too_many_arguments)]
pub fn raster_svg(
    doc: &Document,
    styles: &Styles,
    root: NodeId,
    w: u32,
    h: u32,
    size: Option<(f32, f32)>,
    color: Color,
    m: Option<&dyn TextMeasurer>,
) -> Image {
    let own = styles.get(root).map(|s| s.color);
    let css = |n: NodeId| {
        let s = styles.get(n)?;
        let e = s.ext();
        Some(rush_svg::NodeCss {
            props: &e.svg,
            color: if Some(s.color) == own { color } else { s.color },
            font: s.font(),
            hidden: s.display == Display::None,
            invisible: !s.visible,
            opacity: s.opacity,
            transform: s.has_transform().then(|| {
                if s.transform_origin == [Len::Pct(50.0); 2] {
                    // O padrão no SVG é a origem do desenho.
                    let mut s = s.clone();
                    s.transform_origin = [Len::Px(0.0); 2];
                    s.transform_matrix(0.0, 0.0)
                } else {
                    s.transform_matrix(0.0, 0.0)
                }
            }),
            clip: e.clip_path_url.as_deref(),
            clip_shape: e.clip_path.as_deref().map(|cp| {
                // O desenho mede em px sem o `zoom`; as medidas do CSS vêm
                // com ele.
                let z = s.zoom();
                let place = move |r: Rect| {
                    let r = Rect::new(r.x * z, r.y * z, r.w * z, r.h * z);
                    (resolve_clip_path(cp, r), 1.0 / z)
                };
                Box::new(place) as rush_svg::Place
            }),
        })
    };
    rush_svg::rasterize_with(doc, root, w, h, size, color, Some(&css), m)
}

/// Hash (FNV-1a) do conteúdo de um `<svg>` inline: tags, atributos, texto e
/// estilos da subárvore (e o que ele herda ou reaproveita de fora).
/// Identifica o desenho entre um layout e outro.
fn svg_hash(doc: &Document, styles: &Styles, root: NodeId, m: &dyn TextMeasurer) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |b: &[u8]| {
        for &x in b {
            h ^= x as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    use std::fmt::Write;
    let mut css = String::new();
    let mut style = |n: NodeId, eat: &mut dyn FnMut(&[u8])| {
        let Some(s) = styles.get(n) else { return };
        let e = s.ext();
        css.clear();
        if !e.svg.is_empty() {
            let _ = write!(css, "{:?}", e.svg);
        }
        if s.has_transform() {
            let _ = write!(css, "{:?}", s.transform_matrix(0.0, 0.0));
        }
        if let Some(c) = &e.clip_path_url {
            css.push_str(c);
        }
        if let Some(c) = &e.clip_path {
            let _ = write!(css, "{c:?}");
        }
        if s.opacity < 1.0 || s.display == Display::None || !s.visible {
            let _ = write!(css, "{} {:?} {}", s.opacity, s.display, s.visible);
        }
        eat(css.as_bytes());
        eat(&[s.color.r, s.color.g, s.color.b, s.color.a]);
    };
    let mut cur = doc.parent(root);
    while let Some(p) = cur {
        if styles.get(p).is_some_and(|s| !s.ext().svg.is_empty()) {
            style(p, &mut eat);
        }
        cur = doc.parent(p);
    }
    // Quantos px uma unidade do desenho ocupa.
    let zoom = styles.get(root).map_or(1.0, |s| s.zoom());
    eat(&zoom.to_bits().to_ne_bytes());
    // Conteúdo de fora (`<use href="#icone">`): entra no hash também.
    let mut roots = vec![root];
    if rush_svg::external_refs(doc, root) {
        for e in doc.descendants(root).filter_map(|n| doc.element(n)) {
            let file = rush_svg::outside(e).and_then(|(file, _)| doc.resource(file));
            eat(&file.map_or(0, Document::serial).to_ne_bytes());
        }
        let wanted: Vec<&str> = doc
            .descendants(root)
            .filter_map(|n| doc.element(n).filter(|e| &*e.tag == "use"))
            .filter_map(|e| e.attr("href").or_else(|| e.attr("xlink:href")))
            .filter_map(|h| h.trim().strip_prefix('#'))
            .collect();
        roots.extend(doc.descendants(NodeId::ROOT).filter(|&n| {
            doc.element(n)
                .and_then(|e| e.id())
                .is_some_and(|id| wanted.contains(&id))
        }));
    }
    for r in roots {
        for n in std::iter::once(r).chain(doc.descendants(r)) {
            match doc.data(n) {
                NodeData::Element(e) => {
                    eat(e.tag.as_bytes());
                    for a in &e.attrs {
                        eat(a.name.as_bytes());
                        eat(a.value.as_bytes());
                    }
                    style(n, &mut eat);
                }
                NodeData::Text(t) => {
                    eat(t.as_bytes());
                    let of = doc.parent(n).filter(|&p| {
                        doc.tag(p)
                            .is_some_and(|t| matches!(t, "text" | "tspan" | "a"))
                    });
                    if let Some(s) = of.and_then(|p| styles.get(p)) {
                        // A medida muda quando a fonte da web chega.
                        let f = s.font();
                        eat(format!("{f:?}{}", m.advance(t, &f)).as_bytes());
                    }
                }
                _ => eat(b"?"),
            }
        }
    }
    h
}

/// Teto de memória do cache de SVGs rasterizados (por thread), sem contar os
/// que uma página está mostrando.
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
            // Os que a lista de pintura segura já ocupam a memória: soltar
            // daqui só obrigaria o próximo layout a desenhar todos de novo
            // (as máscaras grandes da linear.app custavam segundos por
            // layout).
            map.retain(|_, i| Arc::strong_count(i) > 1);
            *bytes = map.values().map(|i| i.bytes()).sum();
        }
        *bytes += img.bytes();
        map.insert(key, img.clone());
    });
    img
}

/// `text-transform` aplicado ao texto.
pub fn transform_text<'t>(text: &'t str, t: TextTransform) -> std::borrow::Cow<'t, str> {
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

#[cfg(test)]
mod tests;
