//! Documento "vivo": `:hover`, animações e transições CSS sobre um layout
//! já calculado (ADR 0010).
//!
//! O layout é caro (dezenas a centenas de ms nas páginas de referência),
//! então um quadro de animação normalmente não refaz layout. Para isso, antes
//! do layout, os elementos que vão mudar ganham **marcas** no estilo (nunca
//! vindas da cascata):
//!
//! - opacidade/transformação/filtro: `will_animate` (como `will-change`). O
//!   layout abre uma camada só para o elemento com `Layer::owner`, que achamos
//!   na display list pelo dono, e a cada quadro trocamos opacidade, matriz e
//!   filtros da camada (`PushLayer`);
//! - cores (texto, fundo, borda): `paint_tag`. O layout registra em
//!   `LayoutTree::tags` os itens do elemento (e dos descendentes que herdam a
//!   cor); a cada quadro trocamos a cor desses itens;
//! - `anchor`: o layout registra a border box do elemento (para as
//!   transformações e para saber quem está sob o ponteiro).
//!
//! Propriedades que mudam caixas (`width`, `top`...) e as que não dá para
//! remendar (`box-shadow`) refazem o layout, com um limite de quadros por
//! segundo proporcional ao custo do layout.

use std::collections::HashSet;
use std::sync::Arc;

use rush_dom::{Document, NodeId};
use rush_gfx::{Affine, Color, DisplayItem, Rect, TextMeasurer};
use rush_layout::{snap, TagProp};
use rush_style::anim::{self, AnimValue, AnimationSpec, FillMode, Prop};
use rush_style::part;
use rush_style::registered::{changed, with_animated, Animated};
use rush_style::tracks::{self, Clock, Tracks};
use rush_style::{ComputedStyle, Position, Snap, StyleContext, StyleMemo, Styles, Touch};

use crate::{LayoutTree, Page};

mod events;
pub use events::{effects_of, AnimEvent, Effect, Interest, Kind, Watch};

#[derive(Clone, Debug, Default)]
struct NodeState {
    tracks: Tracks,
    /// Último instante em que os valores do elemento foram aplicados.
    patched: f64,
    /// A página mexeu nas faixas: aplicar de novo mesmo com tudo parado.
    dirty: bool,
    /// Os que só o layout aplica, como o último layout os usou.
    laid: Vec<(Prop, AnimValue)>,
}

/// As faixas de um elemento em que a página mexeu, para [`Live::adopt`].
#[derive(Clone, Debug)]
pub struct Touched {
    pub node: NodeId,
    pub tracks: Tracks,
    /// O estilo de antes e o de depois que a página viu, se ela recalculou
    /// o do elemento.
    pub seen: Option<(Arc<ComputedStyle>, Arc<ComputedStyle>)>,
    /// Já entrou em cena ([`Live::entered`]).
    pub entered: bool,
}

/// Border box de um elemento marcado; `fixed`: em coordenadas da janela.
#[derive(Clone, Copy, Debug)]
pub struct Anchor {
    pub rect: Rect,
    pub fixed: bool,
}

/// Rolagem que ainda vai se encaixar num ponto de `scroll-snap`.
#[derive(Clone, Copy, Debug)]
struct SnapWait {
    node: NodeId,
    /// Sentido da última rolagem em cada eixo.
    dir: [f32; 2],
    /// Quando encaixar (`None`: contado do próximo quadro).
    due: Option<f64>,
}

/// Tempo sem rolagem (ms) até encaixar.
const SNAP_DELAY: f64 = 150.0;

/// Uma camada de elemento composto na display list.
#[derive(Clone, Debug)]
struct LayerSlot {
    node: NodeId,
    fixed: bool,
    index: usize,
    /// `PushLayer` que contêm esta camada (de fora para dentro).
    chain: Vec<usize>,
    /// Área pintada na última aplicação (no espaço da lista).
    last: Rect,
    /// Já recebeu os valores animados (o layout a abre com os neutros).
    applied: bool,
}

/// Um item cuja cor segue uma propriedade animada de `owner`.
#[derive(Clone, Debug)]
struct ColorSlot {
    owner: NodeId,
    prop: Prop,
    fixed: bool,
    index: usize,
    /// Alfa já aplicado ao item pelo layout (opacidade dobrada no item).
    alpha: f32,
    chain: Vec<usize>,
    /// `background-position`: ladrilho, posição e repetição do layout (o
    /// remendo desloca o ladrilho pela diferença).
    origin: Option<BgOrigin>,
    /// Ícone SVG (`<svg>` e a cor com que foi rasterizado): o remendo
    /// rasteriza de novo quando a cor muda.
    svg: Option<(NodeId, Color)>,
    /// Índice da sombra em `box-shadow` quando `prop == Prop::BoxShadow`.
    shadow_index: Option<usize>,
}

/// Ladrilho de fundo como o layout o emitiu.
#[derive(Clone, Copy, Debug)]
struct BgOrigin {
    tile: Rect,
    pos: [rush_style::BgPos; 2],
    repeat: [bool; 2],
    /// A área de posicionamento (a do ladrilho, se não for o fundo da tela).
    area: Option<[f32; 2]>,
}

/// O que mudou num quadro.
#[derive(Clone, Debug, Default)]
pub struct Update {
    /// Layout refeito: tudo mudou (inclusive a altura da página). As áreas
    /// são então as remendadas antes dele no mesmo quadro, que
    /// [`Live::take_changes`] não vê.
    pub full: bool,
    /// Áreas mudadas no conteúdo que rola (px CSS do documento).
    pub page: Vec<Rect>,
    /// Áreas mudadas nos elementos `fixed` (px CSS da janela).
    pub fixed: Vec<Rect>,
}

impl Update {
    pub fn is_empty(&self) -> bool {
        !self.full && self.page.is_empty() && self.fixed.is_empty()
    }

    fn merge(&mut self, o: Update) {
        self.full |= o.full;
        self.page.extend(o.page);
        self.fixed.extend(o.fixed);
    }
}

/// Medidas para o rodapé e para os testes de desempenho.
#[derive(Clone, Copy, Debug, Default)]
pub struct LiveStats {
    pub layouts: u32,
    pub restyles: u32,
    pub patches: u64,
    pub style_ms: f32,
    pub layout_ms: f32,
    /// Tempo somado de cascata e de layout desde a criação (ms), para os
    /// relatórios de desempenho.
    pub style_total_ms: f64,
    pub layout_total_ms: f64,
    pub layers: usize,
    pub colors: usize,
}

/// As caixas de [`Live`] com as transformações que estão na tela
/// ([`Live::seen`]).
pub struct Seen<'a> {
    live: &'a Live,
    doc: &'a Document,
    moves: rush_dom::NodeMap<Affine>,
    /// Quem de `moves` está mais perto de cada nó.
    near: rush_dom::Near,
}

impl Seen<'_> {
    fn put(&self, n: NodeId, mut a: Anchor) -> Anchor {
        let mut up = (!self.moves.is_empty()).then_some(n);
        let moved = |n: NodeId| self.moves.contains_key(&n);
        while let Some(n) = up.and_then(|n| self.near.find(self.doc, n, moved)) {
            a.rect = self.moves[&n].map_rect(&a.rect);
            up = self.doc.flat_parent(n);
        }
        a
    }

    /// A caixa de `n`.
    pub fn anchor(&self, n: NodeId) -> Option<Anchor> {
        Some(self.put(n, self.live.anchor(n)?))
    }

    /// O retângulo de `n` que tem o ponto `(x, y)` (na página ou, se a caixa
    /// é fixa, na janela), ou a caixa toda. Um texto quebrado em linhas tem
    /// um retângulo por linha, e o canto entre elas não é dele.
    pub fn part_at(&self, n: NodeId, (x, y): (f32, f32)) -> Option<Anchor> {
        let a = self.live.anchor(n)?;
        let Some(ps) = self.live.parts.get(&n) else {
            return Some(self.put(n, a));
        };
        let [dx, dy] = self.live.stuck.shift(n, a.fixed);
        ps.iter()
            .map(|r| {
                let rect = r.translate(dx, dy);
                self.put(n, Anchor { rect, ..a })
            })
            .find(|a| a.rect.contains(x, y))
    }
}

/// Documento com estado dinâmico e o layout corrente.
pub struct Live {
    pub tree: LayoutTree,
    /// A árvore que os layouts desde o último [`Live::take_changes`]
    /// substituíram.
    replaced: Option<LayoutTree>,
    /// Itens iguais podem ter outro desenho ([`Live::invalidate`]).
    repaint_all: bool,
    pub width: f32,
    pub height: f32,
    base: Styles,
    /// Escopos de variáveis da cascata, para recalcular só partes.
    memo: StyleMemo,
    /// Seletores com `:hover` (quem recalcular quando o hover muda).
    hover_index: anim::HoverIndex,
    /// Elementos mudados pelo DOM a recalcular no próximo quadro.
    pending: Vec<NodeId>,
    /// As folhas de estilo mudaram: cascata inteira no próximo quadro.
    sheets_changed: bool,
    /// As folhas podem ter mudado: compara com `sheet_set` no próximo quadro.
    sheets_due: bool,
    /// As folhas do último cálculo de estilos.
    sheet_set: rush_style::SheetSet,
    sensitive: Vec<NodeId>,
    /// Os de `sensitive` que vieram das folhas dos shadow roots.
    shadow_sensitive: Vec<NodeId>,
    hover: Vec<NodeId>,
    state: rush_dom::NodeMap<NodeState>,
    /// Muda quando as faixas de alguém mudam (fora o tempo passando).
    version: u64,
    /// Qual motor é este: um novo começa as contagens de novo.
    serial: u64,
    /// Estilo na tela de quem a página já levou adiante ([`Live::adopt`]):
    /// a transição já foi feita, falta remendar.
    ahead: rush_dom::NodeMap<Arc<ComputedStyle>>,
    /// Quem mudou de estilo tendo transições ou animações, com o estilo
    /// novo, para a página ([`Live::take_restyled`]).
    restyled: Vec<(NodeId, Arc<ComputedStyle>)>,
    /// Os `<svg>` com algo animado dentro, e quem anima: o desenho é
    /// rasterizado de novo, sem layout.
    drawings: rush_dom::NodeMap<Vec<NodeId>>,
    /// Propriedades personalizadas com valor de animação na última cascata.
    vars: Arc<Animated>,
    anchors: rush_dom::NodeMap<Anchor>,
    /// Elementos inline com mais de um fragmento: os retângulos de cada um
    /// (o `Anchor` tem a união).
    parts: rush_dom::NodeMap<Vec<Rect>>,
    /// Quem já entrou em cena com o `@starting-style` dele.
    entered: rush_dom::NodeSet,
    /// As caixas dos pseudo-elementos que animam ([`part`]).
    generated: rush_dom::NodeMap<Anchor>,
    /// Elementos que pediram caixa e não ganharam nenhuma (sem box, ex.
    /// dentro de `display: none`): animações neles não pedem quadros.
    boxless: rush_dom::NodeSet,
    layers: Vec<LayerSlot>,
    colors: Vec<ColorSlot>,
    /// Posições em `layers` e em `colors` de cada elemento: numa página com
    /// milhares de links com `:hover`, procurar nas listas inteiras a cada
    /// remendo sairia mais caro que o layout.
    slots_of: rush_dom::NodeMap<[Vec<usize>; 2]>,
    /// Quem é pintado com a cor herdada de um elemento marcado: os itens
    /// dele estão em nome desse dono.
    color_heirs: rush_dom::NodeMap<NodeId>,
    /// Elementos com camada preparada / com cores preparadas (por prop).
    layer_nodes: rush_dom::NodeSet,
    /// Elementos animados pelo JS que já pediram um layout para ganhar
    /// camada (um pedido por elemento: se o layout não der camada, ex.
    /// `display: none`, os quadros seguintes não refazem o layout).
    promoted: rush_dom::NodeSet,
    /// Pediram camada mas não pintaram nada (imagem ainda sem dados...):
    /// mudar transformação/opacidade deles não aparece, então não pede
    /// layout. O layout seguinte (quando a imagem chega) prepara de novo.
    blank_layers: rush_dom::NodeSet,
    /// Quem saiu do lugar sem layout desde o último (ver [`Live::slide_of`]).
    /// `true`: pode ter mudado até onde o contêiner dele rola.
    slid: Vec<(NodeId, bool)>,
    color_nodes: rush_dom::fx::FxSet<(NodeId, Prop)>,
    /// Elementos cujo estilo o JS muda só no que dá para remendar
    /// (framer-motion, GSAP, WAAPI por JS reescrevendo o `style` a cada
    /// quadro): ganham camada/cores preparadas no próximo layout, e os
    /// quadros seguintes só remendam, como a promoção de camadas do Chrome.
    /// Bits: [`HOT_LAYER`], [`HOT_COLOR`], [`HOT_SHADOW`].
    hot: rush_dom::NodeMap<u8>,
    /// Elementos cujo casamento de seletores pode ter mudado (classes,
    /// filhos, outros atributos) desde o último cálculo de
    /// [`Live::sensitive`] e dos alvos de pintura do hover.
    match_dirty: Vec<NodeId>,
    /// Recalcular esses conjuntos no documento inteiro.
    match_all: bool,
    /// Durante [`Live::apply_changes`], os nós cujos irmãos anteriores e
    /// ancestrais já entraram por causa de `:has()`.
    has_walked: Option<rush_dom::NodeSet>,
    /// Mudanças desde o último quadro, se há `:has()` fora do sujeito.
    touched: Vec<Touch>,
    /// Alvos de hover que mudam camada (transformação/opacidade/filtro) e
    /// cor, em ordem de id (ver [`anim::HoverIndex::paint_subjects`]).
    hover_layers: Vec<NodeId>,
    hover_colors: Vec<NodeId>,
    /// Até onde a troca de um atributo alcança (conjuntos de invalidação
    /// das folhas correntes).
    invalidation: rush_style::Invalidation,
    box_scrolls: rush_dom::NodeMap<[f32; 2]>,
    /// Caixa rolada à espera de parar para encaixar (`scroll-snap-type`).
    snap: Option<SnapWait>,
    sticky_offsets: rush_dom::NodeMap<(f32, f32)>,
    stuck: rush_layout::sticky::Stuck,
    last_view: Rect,
    stale: bool,
    /// Registra caixas de todos os elementos visíveis (para compartilhar com o JS).
    track_boxes: bool,
    /// Quando o próximo layout do caminho lento pode acontecer.
    slow_at: f64,
    /// Cache incremental de larguras intrínsecas e subárvores limpas.
    layout_cache: rush_layout::LayoutCache,
    /// Quem pode mostrar uma figura ([`Live::image_nodes`]).
    image_nodes: std::cell::OnceCell<Vec<NodeId>>,
    /// O que o motor pediu ao layout em cada elemento na última vez (marcas
    /// de cor, camada, caixa): o cache só vale para os mesmos pedidos.
    asks: rush_dom::NodeMap<(u8, u32, u8)>,
    /// Elementos com camada que têm um posicionado antes deles: ganhar ou
    /// perder o efeito troca quem fica por cima. `true`: subiu só enquanto
    /// uma animação passageira durar.
    after_placed: rush_dom::NodeMap<bool>,
    /// Elementos com valores animados postos direto no estilo do último
    /// layout.
    wrote: rush_dom::NodeSet,
    pub stats: LiveStats,
}

/// Passos de estilo e layout até os contêineres pararem de mudar: um por
/// nível de contêiner dentro de contêiner. O limite só existe para uma
/// página patológica não prender o quadro.
pub const CONTAINER_PASSES: usize = 6;

/// Content box de uma caixa de `w` por `h` com o estilo `s`.
pub fn content_size(s: &ComputedStyle, w: f32, h: f32) -> (f32, f32) {
    let bw = s.border_width;
    let p = |i: usize| s.padding[i].or_zero(w);
    (
        (w - bw[1] - bw[3] - p(1) - p(3)).max(0.0),
        (h - bw[0] - bw[2] - p(0) - p(2)).max(0.0),
    )
}

fn ctx(w: f32, h: f32) -> StyleContext {
    StyleContext {
        viewport_w: w,
        viewport_h: h,
        dark: rush_css::prefers_dark(),
    }
}

/// A cascata do primeiro quadro, calculada sem as fontes: a thread que lê a
/// página a faz (e escolhe as imagens por ela) enquanto a principal prepara
/// o JS.
pub struct Prepared {
    width: f32,
    height: f32,
    dark: bool,
    scripted: bool,
    device: Option<rush_css::Device>,
    min_font: f32,
    /// Documento e posição do diário em que os estilos valem.
    doc: (u64, u64),
    sheets: rush_style::SheetSet,
    /// Fontes usadas por `ch`/`ex` ainda sem medida.
    missing: Vec<rush_gfx::FontSpec>,
    base: Styles,
    memo: rush_style::StyleMemo,
    sensitive: Vec<NodeId>,
    hover_index: anim::HoverIndex,
    hover_layers: Vec<NodeId>,
    hover_colors: Vec<NodeId>,
    invalidation: rush_style::Invalidation,
    style_ms: f32,
}

impl Prepared {
    pub fn new(page: &Page, width: f32, height: f32) -> Prepared {
        let c = ctx(width, height);
        let t0 = std::time::Instant::now();
        // Enquanto a cascata anda, outra thread monta os índices das folhas
        // (o estado que as media queries e o foco leem é de cada thread).
        let device = rush_css::device();
        let focus = rush_style::focus_state();
        let side = || {
            rush_css::set_device(device);
            rush_style::set_focus(focus.0, focus.1);
            let index = anim::HoverIndex::new(&page.sheets);
            let all = page.doc.descendants(NodeId::ROOT);
            let sensitive = index.sensitive_in(&page.doc, &c, all);
            let (mut layers, mut colors) = index.paint_subjects(&page.doc);
            layers.sort_unstable();
            colors.sort_unstable();
            let inv = rush_style::Invalidation::new(&page.sheets);
            (sensitive, index, layers, colors, inv)
        };
        let ((base, memo), side) = std::thread::scope(|s| {
            let h = s.spawn(side);
            let styles = anim::compute_styles_hover_memo(&page.doc, &page.sheets, &c, &[]);
            (styles, h.join())
        });
        let (sensitive, hover_index, hover_layers, hover_colors, invalidation) =
            side.unwrap_or_else(|e| std::panic::resume_unwind(e));
        invalidation.learn(&page.doc);
        Prepared {
            width,
            height,
            dark: c.dark,
            scripted: page.doc.scripted,
            device: rush_css::device(),
            min_font: rush_style::minimum_font_size(),
            doc: (page.doc.serial(), page.doc.journal_pos()),
            sheets: rush_style::SheetSet::of(&page.sheets),
            missing: Vec::new(),
            base,
            memo,
            sensitive,
            hover_index,
            hover_layers,
            hover_colors,
            invalidation,
            style_ms: t0.elapsed().as_secs_f32() * 1000.0,
        }
    }

    /// Para levar a outra thread: junta as fontes que faltou medir nesta.
    pub fn detached(mut self) -> Prepared {
        self.missing = rush_style::take_missing_fonts();
        self
    }

    pub fn styles(&self) -> &Styles {
        &self.base
    }

    /// Uma cópia dos estilos para o ambiente de JS da página, que assim não
    /// refaz a cascata na primeira medida que um script pede.
    pub fn seed(&self) -> StyleSeed {
        StyleSeed {
            styles: self.base.clone(),
            memo: self.memo.clone(),
            invalidation: self.invalidation.clone(),
            sheets: self.sheets.clone(),
            doc: self.doc,
            window: (self.width, self.height, self.dark),
        }
    }

    /// Posição do diário do documento em que os estilos valem.
    pub fn journal_pos(&self) -> u64 {
        self.doc.1
    }

    /// Ainda serve para `page` numa janela deste tamanho?
    pub fn fits(&self, page: &Page, width: f32, height: f32) -> bool {
        (self.width - width).abs() <= 0.5
            && (self.height - height).abs() <= 0.5
            && self.dark == rush_css::prefers_dark()
            && self.scripted == page.doc.scripted
            && self.device == rush_css::device()
            && (self.min_font - rush_style::minimum_font_size()).abs() <= f32::EPSILON
            && self.doc.0 == page.doc.serial()
            && self.sheets.same(&page.sheets)
    }
}

/// Estilos prontos de um documento, com o que é preciso para mantê-los
/// ([`Prepared::seed`]).
pub struct StyleSeed {
    pub styles: Styles,
    pub memo: rush_style::StyleMemo,
    pub invalidation: rush_style::Invalidation,
    pub sheets: rush_style::SheetSet,
    /// Documento e posição do diário em que os estilos valem.
    pub doc: (u64, u64),
    /// Largura, altura e tema escuro.
    pub window: (f32, f32, bool),
}

/// O que recalcular na cascata.
enum Restyle {
    /// Tudo (janela ou folhas de estilo mudaram).
    Full,
    /// Estes elementos e quem depende deles.
    Only(Vec<NodeId>),
}

/// Propriedade animada que dá a cor de um item marcado pelo layout.
fn tag_prop(p: TagProp) -> Prop {
    match p {
        TagProp::Color => Prop::Color,
        TagProp::Background | TagProp::FixedBg(_) => Prop::BackgroundColor,
        TagProp::Border => Prop::BorderColor,
        TagProp::BgPosition => Prop::BackgroundPosition,
        TagProp::Svg(_) => Prop::Color,
        TagProp::BoxShadow(_) => Prop::BoxShadow,
    }
}

impl Live {
    /// Estilos, animações (começando em `now`) e layout de `page`.
    pub fn new(page: &Page, width: f32, height: f32, m: &dyn TextMeasurer, now: f64) -> Live {
        Self::new_with_boxes(page, width, height, m, now, false)
    }

    /// Como [`Live::new`], opcionalmente registrando as caixas de todos os
    /// elementos visíveis para compartilhamento com o JS.
    pub fn new_with_boxes(
        page: &Page,
        width: f32,
        height: f32,
        m: &dyn TextMeasurer,
        now: f64,
        track_boxes: bool,
    ) -> Live {
        let mut live = Self::unlaid(Prepared::new(page, width, height), track_boxes);
        live.sync_shadow_hover(page);
        live.sync_animations(page, now);
        live.layout(page, m, now);
        live
    }

    /// Como [`Live::new_with_boxes`], com os estilos que outra thread
    /// calculou. `changes` diz o que o documento mudou desde então (o JS
    /// pode ter rodado): só isso é refeito. O chamador confere antes
    /// [`Prepared::fits`].
    pub fn from_prepared(
        page: &Page,
        prepared: Prepared,
        m: &dyn TextMeasurer,
        now: f64,
        track_boxes: bool,
        changes: &[rush_dom::Change],
    ) -> Live {
        for f in &prepared.missing {
            let _ = rush_style::font_units(f);
        }
        let mut live = Self::unlaid(prepared, track_boxes);
        if !changes.is_empty() {
            live.catch_up(page, changes);
        }
        live.sync_shadow_hover(page);
        live.sync_animations(page, now);
        live.layout(page, m, now);
        live
    }

    /// Põe os estilos em dia com `changes` antes do primeiro layout: sem
    /// quadro anterior, não há transição a começar nem desenho a remendar.
    fn catch_up(&mut self, page: &Page, changes: &[rush_dom::Change]) {
        let t0 = std::time::Instant::now();
        self.apply_changes(page, changes);
        let c = ctx(self.width, self.height);
        if self.push_flips(&page.doc) {
            self.update_match_sets(page, &c);
            let mut forced = std::mem::take(&mut self.pending);
            forced.sort_unstable();
            forced.dedup();
            anim::restyle_hover(
                &page.doc,
                &page.sheets,
                &c,
                &mut self.base,
                &mut self.memo,
                &[],
                &forced,
            );
            self.stats.style_total_ms += t0.elapsed().as_secs_f64() * 1000.0;
        } else {
            *self = Self::unlaid(
                Prepared::new(page, self.width, self.height),
                self.track_boxes,
            );
        }
    }

    /// Anota mudanças do diário do documento (ver [`rush_dom::Document`]).
    pub fn apply_changes(&mut self, page: &Page, changes: &[rush_dom::Change]) {
        use rush_dom::Change;
        let here = rush_style::Present::new(changes.iter().filter_map(|c| match c {
            Change::Attr { detail, .. } => detail.as_deref(),
            _ => None,
        }));
        self.has_walked = Some(Default::default());
        for c in changes {
            match c {
                Change::Attr { node, detail, .. } => {
                    self.attr_changed(page, &here, *node, detail.as_deref());
                }
                Change::Subtree(node) => self.invalidate_subtree(page, *node),
                Change::Children(node) => self.invalidate_children(page, *node),
                Change::Full => {}
            }
        }
        self.has_walked = None;
    }

    fn unlaid(p: Prepared, track_boxes: bool) -> Live {
        let Prepared {
            width,
            height,
            base,
            memo,
            sensitive,
            hover_index,
            hover_layers,
            hover_colors,
            invalidation,
            style_ms,
            sheets: sheet_set,
            ..
        } = p;
        Live {
            replaced: None,
            repaint_all: false,
            tree: LayoutTree {
                width,
                height,
                background: Color::WHITE,
                ..LayoutTree::default()
            },
            width,
            height,
            base,
            memo,
            hover_index,
            pending: Vec::new(),
            sheets_changed: false,
            sheets_due: false,
            sheet_set,
            sensitive,
            shadow_sensitive: Vec::new(),
            hover: Vec::new(),
            state: rush_dom::NodeMap::default(),
            version: 0,
            serial: anim::next_id(),
            ahead: rush_dom::NodeMap::default(),
            restyled: Vec::new(),
            drawings: rush_dom::NodeMap::default(),
            vars: Arc::default(),
            anchors: rush_dom::NodeMap::default(),
            parts: rush_dom::NodeMap::default(),
            entered: rush_dom::NodeSet::default(),
            generated: rush_dom::NodeMap::default(),
            boxless: rush_dom::NodeSet::default(),
            layers: Vec::new(),
            colors: Vec::new(),
            slots_of: rush_dom::NodeMap::default(),
            color_heirs: rush_dom::NodeMap::default(),
            layer_nodes: rush_dom::NodeSet::default(),
            promoted: rush_dom::NodeSet::default(),
            blank_layers: rush_dom::NodeSet::default(),
            slid: Vec::new(),
            color_nodes: Default::default(),
            hot: rush_dom::NodeMap::default(),
            match_dirty: Vec::new(),
            match_all: false,
            touched: Vec::new(),
            has_walked: None,
            hover_layers,
            hover_colors,
            invalidation,
            box_scrolls: rush_dom::NodeMap::default(),
            snap: None,
            sticky_offsets: rush_dom::NodeMap::default(),
            stuck: Default::default(),
            last_view: Rect::new(0.0, 0.0, width, height),
            stale: true,
            track_boxes,
            slow_at: 0.0,
            layout_cache: rush_layout::LayoutCache::new(),
            image_nodes: Default::default(),
            asks: rush_dom::NodeMap::default(),
            after_placed: rush_dom::NodeMap::default(),
            wrote: rush_dom::NodeSet::default(),
            stats: LiveStats {
                style_ms,
                style_total_ms: style_ms as f64,
                ..Default::default()
            },
        }
    }

    /// Refaz a parte de `sensitive` que vem dos shadow roots: as folhas deles
    /// só são conhecidas depois da cascata.
    fn sync_shadow_hover(&mut self, page: &Page) {
        let doc = &page.doc;
        if !doc.has_shadows() && self.shadow_sensitive.is_empty() {
            return;
        }
        let old = std::mem::take(&mut self.shadow_sensitive);
        self.sensitive.retain(|n| old.binary_search(n).is_err());
        // Um elemento pode estar nas duas listas: só o que falta entra.
        let mut add = anim::shadow_hover_sensitive(doc, &self.memo);
        let have: rush_dom::NodeSet = self.sensitive.iter().copied().collect();
        add.retain(|n| !have.contains(n));
        self.sensitive.extend(&add);
        self.sensitive.sort_unstable();
        self.shadow_sensitive = add;
    }

    /// Nova área de janela: as media queries podem mudar, então refaz a
    /// cascata (mantendo animações e hover).
    pub fn resize(&mut self, page: &Page, width: f32, height: f32, m: &dyn TextMeasurer, now: f64) {
        self.width = width;
        self.height = height;
        self.layout_cache.clear();
        let c = ctx(width, height);
        let all = page.doc.descendants(NodeId::ROOT);
        self.sensitive = self.hover_index.sensitive_in(&page.doc, &c, all);
        self.match_dirty.clear();
        self.restyle(page, m, now, Restyle::Full, true);
    }

    /// Fontes chegaram (ou algo que o documento não diz mudou): o próximo
    /// quadro refaz o layout e pinta tudo. O mesmo texto, no mesmo lugar,
    /// tem outro desenho com a fonte nova.
    pub fn invalidate(&mut self) {
        self.repaint_all = true;
        if damage_debug() {
            eprintln!("[live] invalidate (imagens/fontes)");
        }
        self.layout_cache.clear();
        self.stale = true;
    }

    /// As imagens `keys` chegaram: o próximo quadro refaz o layout de quem as
    /// usa. O resto da página sai do cache.
    pub fn images_arrived(&mut self, page: &Page, keys: &HashSet<String>) {
        let users = crate::image_users(&page.doc, &self.base, keys);
        if damage_debug() {
            eprintln!("[live] {} imagens em {} elementos", keys.len(), users.len());
        }
        if !users.is_empty() {
            self.layout_cache.invalidate_nodes(&page.doc, &users);
            self.stale = true;
        }
    }

    /// O que os layouts desde a última chamada mudaram no desenho: áreas da
    /// página e dos `fixed`. `None`: tudo.
    pub fn take_changes(&mut self) -> Option<(Vec<Rect>, Vec<Rect>)> {
        let old = self.replaced.take()?;
        if std::mem::take(&mut self.repaint_all) {
            return None;
        }
        crate::repaint::changes(&old, &self.tree)
    }

    /// Houve layout depois do último [`Live::take_changes`].
    pub fn replaced(&self) -> bool {
        self.replaced.is_some()
    }

    pub fn needs_layout(&self) -> bool {
        self.stale
    }

    /// O atributo `name` de `node` mudou (DOM): o próximo quadro recalcula
    /// o estilo de quem pode depender dele. `style` só afeta o próprio
    /// elemento (e quem herda dele); os outros podem casar seletores de
    /// descendentes e de irmãos seguintes. Sem saber o valor antigo, vale o
    /// alcance mais largo (veja [`Live::invalidate_change`]).
    pub fn invalidate_attr(&mut self, page: &Page, node: NodeId, name: &str) {
        if name.eq_ignore_ascii_case("style") {
            let c = rush_dom::AttrChange::new("style", None, None);
            self.invalidate_change(page, node, Some(&c));
        } else {
            self.invalidate_change(page, node, None);
        }
    }

    /// Um atributo de `node` mudou (`detail` do diário do documento): o
    /// próximo quadro recalcula só quem os conjuntos de invalidação das
    /// folhas dizem que pode mudar (a troca de `opacity-0` por
    /// `opacity-100` num slide recalcula o slide; a de `group` ou `dark`,
    /// a subárvore; a de `peer`, também os irmãos seguintes).
    pub fn invalidate_change(
        &mut self,
        page: &Page,
        node: NodeId,
        detail: Option<&rush_dom::AttrChange>,
    ) {
        let here = rush_style::Present::new(detail.into_iter());
        self.attr_changed(page, &here, node, detail);
    }

    fn attr_changed(
        &mut self,
        page: &Page,
        here: &rush_style::Present,
        node: NodeId,
        detail: Option<&rush_dom::AttrChange>,
    ) {
        let doc = &page.doc;
        self.layout_cache.invalidate_node(doc, node);
        let named = |l: &[&str]| detail.map_or(true, |d| l.contains(&&*d.name));
        // A numeração da lista passa de um item para os seguintes.
        let list = match doc.tag(node) {
            Some("li") if named(&["value"]) => doc.parent(node),
            Some("ol" | "ul") if named(&["start", "reversed"]) => Some(node),
            _ => None,
        };
        if let Some(l) = list {
            self.layout_cache.invalidate_children(doc, l);
            self.stale = true;
        }
        let style_only = detail.is_some_and(|d| d.name.eq_ignore_ascii_case("style"));
        // O estilo pode ficar igual e o desenho não: o texto de um campo é
        // o atributo `value`, a figura é o `src`.
        if detail.is_some_and(|d| laid_out(&page.doc, node, &d.name)) {
            self.stale = true;
        }
        self.touch(|| Touch::Attr(node, detail.cloned().map(Box::new)));
        let scope = if self.sheets_changed {
            // A cascata inteira já vem aí.
            rush_style::Scope::Node
        } else {
            self.invalidation.scope(detail)
        };
        if style_only && scope == rush_style::Scope::Node {
            self.pending.push(node);
            return;
        }
        let start = self.pending.len();
        self.pending.push(node);
        let to = self.invalidation.targets(doc, here, detail);
        let hit = |n: &NodeId| to.hit(doc, *n);
        if scope >= rush_style::Scope::Subtree {
            self.pending.extend(doc.descendants(node).filter(hit));
        }
        if scope >= rush_style::Scope::Siblings {
            let mut sib = doc.next_element_sibling(node);
            while let Some(s) = sib {
                self.layout_cache.invalidate_node(doc, s);
                self.pending
                    .extend(std::iter::once(s).chain(doc.descendants(s)).filter(hit));
                sib = doc.next_element_sibling(s);
            }
        }
        let has = self.invalidation.attr_reaches_ancestors(detail);
        if has {
            self.push_has_context(doc, node);
        }
        if damage_debug() && scope > rush_style::Scope::Node {
            eprintln!(
                "[live] atributo {:?} {:?} em <{} class=\"{}\">: {:?}, {} nós",
                detail.map(|d| &*d.name),
                detail.map(|d| &d.tokens),
                doc.tag(node).unwrap_or("?"),
                doc.element(node)
                    .and_then(|e| e.attr("class"))
                    .map_or("", |c| &c[..c.len().min(60)]),
                scope,
                self.pending.len() - start
            );
        }
        if !style_only || has {
            self.match_dirty.extend_from_slice(&self.pending[start..]);
        }
    }

    /// `:has()` no sujeito de alguma regra: os ancestrais de `node` e os
    /// irmãos anteriores (dele e deles) podem passar a casar. Quem já teve os
    /// seus percorridos encerra a subida: numa lista que chega inteira, cada
    /// item refaria o caminho do anterior.
    fn push_has_context(&mut self, doc: &rush_dom::Document, node: NodeId) {
        let mut one = rush_dom::NodeSet::default();
        let seen = self.has_walked.as_mut().unwrap_or(&mut one);
        let mut cur = Some(node);
        while let Some(c) = cur.filter(|c| seen.insert(*c)) {
            let mut sib = doc.prev_element_sibling(c);
            while let Some(x) = sib {
                self.pending.push(x);
                if !seen.insert(x) {
                    break;
                }
                sib = doc.prev_element_sibling(x);
            }
            cur = doc.parent(c);
            if let Some(p) = cur.filter(|p| doc.element(*p).is_some()) {
                self.pending.push(p);
            }
        }
    }

    /// Guarda a mudança para [`rush_style::Invalidation::flips`].
    fn touch(&mut self, t: impl FnOnce() -> Touch) {
        if !self.sheets_changed && self.invalidation.has_deep() {
            self.touched.push(t());
        }
    }

    /// Refaz a memória dos `:has()` com quem está em hover agora.
    fn learn(&self, doc: &rush_dom::Document) {
        anim::hovering(&self.hover, || self.invalidation.learn(doc));
    }

    /// Os elementos com `:has()` fora do sujeito que viraram entram em
    /// `pending` com a subárvore. `false`: melhor a cascata inteira.
    fn push_flips(&mut self, doc: &rush_dom::Document) -> bool {
        let touched = std::mem::take(&mut self.touched);
        let inv = &self.invalidation;
        let Some(flips) = anim::hovering(&self.hover, || inv.flips(doc, &touched)) else {
            return false;
        };
        if damage_debug() && !flips.is_empty() {
            eprintln!("[live] :has() fora do sujeito virou em {flips:?}");
        }
        let start = self.pending.len();
        for n in flips {
            for x in self.invalidation.flip_reach(doc, n) {
                self.pending.push(x);
                self.pending.extend(doc.descendants(x));
            }
            if self.pending.len() - start > doc.len() {
                return false;
            }
        }
        self.match_dirty.extend_from_slice(&self.pending[start..]);
        true
    }

    /// A subárvore de `node` mudou (filhos inseridos ou removidos, texto):
    /// o próximo quadro recalcula o estilo dela e o layout.
    pub fn invalidate_subtree(&mut self, page: &Page, node: NodeId) {
        self.touch(|| Touch::Subtree(node));
        self.push_subtree(page, node);
    }

    fn push_subtree(&mut self, page: &Page, node: NodeId) {
        if damage_debug() {
            let class = page
                .doc
                .element(node)
                .and_then(|e| e.attr("class"))
                .unwrap_or("");
            eprintln!(
                "[live] subárvore <{} class=\"{}\">: {} nós",
                page.doc.tag(node).unwrap_or("#text"),
                &class[..class.len().min(80)],
                page.doc.descendants(node).count() + 1
            );
        }
        self.layout_cache.invalidate_node(&page.doc, node);
        let start = self.pending.len();
        self.pending.push(node);
        self.pending.extend(page.doc.descendants(node));
        if self.invalidation.children_reach_ancestors() {
            self.push_has_context(&page.doc, node);
        }
        self.match_dirty.extend_from_slice(&self.pending[start..]);
        self.stale |= !self.unseen(&page.doc, node);
    }

    /// A lista de filhos (ou o texto) de `node` mudou: recalcula o nó e a
    /// posição dos filhos entre os irmãos; as subárvores dos filhos só se
    /// alguma regra depende dessa posição lá embaixo (`li:first-child .x`,
    /// `:has()`). Filhos inseridos vêm do diário como subárvores novas
    /// ([`Live::invalidate_subtree`]). Antes, inserir o rodapé de um app
    /// React recalculava a página inteira (o pai era a raiz do app).
    pub fn invalidate_children(&mut self, page: &Page, node: NodeId) {
        self.touch(|| Touch::Children(node));
        let doc = &page.doc;
        self.layout_cache.invalidate_children(doc, node);
        let start = self.pending.len();
        self.pending.push(node);
        self.pending.extend(doc.element_children(node));
        let pending = &mut self.pending;
        self.invalidation
            .children_reach(doc, node, &mut |n| pending.push(n));
        if damage_debug() {
            eprintln!(
                "[live] filhos de <{}>: {} nós",
                doc.tag(node).unwrap_or("?"),
                self.pending.len() - start
            );
        }
        if self.invalidation.children_reach_ancestors() {
            self.push_has_context(doc, node);
        }
        self.match_dirty.extend_from_slice(&self.pending[start..]);
        self.stale |= !self.unseen(doc, node);
    }

    /// `node` está no `<head>`, que não aparece: um `<script>` ou `<link>`
    /// que entra ali não muda o desenho (se o estilo de alguém mudar, a
    /// cascata vê).
    fn unseen(&self, doc: &rush_dom::Document, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(n) = cur {
            if doc.is_tag(n, "head") {
                return self
                    .base
                    .get(n)
                    .is_some_and(|s| s.display == rush_style::Display::None);
            }
            cur = doc.parent(n);
        }
        false
    }

    /// As folhas de estilo mudaram: o próximo quadro compara com as de antes
    /// e recalcula quem as regras que entraram ou saíram alcançam.
    pub fn invalidate_style_sheets(&mut self) {
        self.sheets_due = true;
    }

    /// O documento mudou pelo JS: refaz cascata e layout preservando
    /// animações, transições e `:hover`.
    pub fn invalidate_dom(&mut self) {
        if damage_debug() {
            eprintln!("[live] invalidate_dom");
        }
        self.layout_cache.clear();
        self.sheets_changed = true;
        self.match_all = true;
        self.stale = true;
    }

    /// Os elementos que podem mostrar uma figura, pela marcação ou pelo
    /// estilo. A rolagem procura as que se aproximam o tempo todo, e uma
    /// página longa tem dezenas de milhares de nós e poucas figuras.
    pub fn image_nodes(&self, page: &Page) -> &[NodeId] {
        self.image_nodes
            .get_or_init(|| page.image_nodes(&self.base))
    }

    /// Estilos base mais recentes da árvore.
    pub fn styles(&self) -> &Styles {
        &self.base
    }

    /// Recalcula o que [`Live::invalidate_attr`] e afins pediram.
    fn flush_dom(&mut self, page: &Page, m: &dyn TextMeasurer, now: f64) -> Update {
        let c = ctx(self.width, self.height);
        let mut full = std::mem::take(&mut self.sheets_changed);
        let mut change = None;
        if std::mem::take(&mut self.sheets_due) && !full {
            change = self.sheet_set.diff(&page.doc, &page.sheets, &c);
            full = change.is_none();
        }
        full = full || !self.push_flips(&page.doc);
        if full {
            self.layout_cache.clear();
            self.sheet_set = rush_style::SheetSet::of(&page.sheets);
            self.touched.clear();
            self.invalidation = rush_style::Invalidation::new(&page.sheets);
            if damage_debug() {
                if let Some(r) = self.invalidation.reason() {
                    eprintln!(
                        "[live] filhos alcançam subárvores por: {}",
                        &r[..r.len().min(600)]
                    );
                }
            }
            self.hover_index = anim::HoverIndex::new(&page.sheets);
            self.match_all = true;
        }
        match change.filter(|_| !full) {
            Some(change) => self.sheets_diffed(page, &c, change),
            None => self.update_match_sets(page, &c),
        }
        if full {
            if damage_debug() {
                eprintln!("[live] cascata inteira (folhas ou documento inteiro mudaram)");
            }
            self.pending.clear();
            self.learn(&page.doc);
            return self.restyle(page, m, now, Restyle::Full, false);
        }
        let mut forced = std::mem::take(&mut self.pending);
        forced.sort_unstable();
        forced.dedup();
        let t = std::time::Instant::now();
        let count = forced.len();
        let up = self.restyle(page, m, now, Restyle::Only(forced), false);
        if damage_debug() {
            eprintln!(
                "[live] flush: {count} nós, estilo {:.1} ms, total {:.1} ms, layout {}",
                self.stats.style_ms,
                t.elapsed().as_secs_f64() * 1000.0,
                up.full
            );
        }
        up
    }

    /// Só parte das folhas mudou: acerta os índices e pede estilo novo para
    /// quem as regras trocadas alcançam.
    fn sheets_diffed(&mut self, page: &Page, c: &StyleContext, change: rush_style::SheetChange) {
        let doc = &page.doc;
        self.sheet_set = rush_style::SheetSet::of(&page.sheets);
        self.pending.extend(change.forced);
        let learn = match change.removed {
            true => self.invalidation.replace(&page.sheets, &change.added),
            false => self.invalidation.extend(&change.added),
        };
        if learn {
            self.learn(doc);
        }
        // As regras com `:hover` que saíram ficam no índice até ele começar
        // de novo com o outro: quem só elas alcançavam é conferido à toa.
        if change.removed && self.invalidation.fresh() {
            self.hover_index = anim::HoverIndex::new(&page.sheets);
            self.match_all = true;
        } else {
            self.hover_index.extend(&change.added);
        }
        let all = self.match_all;
        self.update_match_sets(page, c);
        if !all {
            let added = anim::HoverIndex::new(&change.added);
            let sens = added.sensitive_in(doc, c, doc.descendants(NodeId::ROOT));
            let (l, k) = added.paint_subjects(doc);
            self.add_match_sets(sens, l, k);
        }
    }

    fn add_match_sets(&mut self, sens: Vec<NodeId>, layers: Vec<NodeId>, colors: Vec<NodeId>) {
        for (set, add) in [
            (&mut self.sensitive, sens),
            (&mut self.hover_layers, layers),
            (&mut self.hover_colors, colors),
        ] {
            set.extend(add);
            set.sort_unstable();
            set.dedup();
        }
    }

    /// Atualiza quem tem `:hover` e os alvos de pintura do hover: no
    /// documento inteiro quando as folhas mudaram, senão só entre os
    /// elementos cujo casamento pode ter mudado (antes era o documento
    /// inteiro a cada mudança de classe ou de filhos: ~10% da CPU de uma
    /// página React parada).
    fn update_match_sets(&mut self, page: &Page, c: &StyleContext) {
        let doc = &page.doc;
        if std::mem::take(&mut self.match_all) {
            self.match_dirty.clear();
            let all = doc.descendants(NodeId::ROOT);
            self.sensitive = self.hover_index.sensitive_in(doc, c, all);
            let (mut l, mut k) = self.hover_index.paint_subjects(doc);
            l.sort_unstable();
            k.sort_unstable();
            self.hover_layers = l;
            self.hover_colors = k;
            return;
        }
        if self.match_dirty.is_empty() {
            return;
        }
        let mut dirty = std::mem::take(&mut self.match_dirty);
        dirty.sort_unstable();
        dirty.dedup();
        // Fora: os recalculados e os que saíram do documento.
        let keep = |n: &NodeId| dirty.binary_search(n).is_err() && doc.is_connected(*n);
        self.sensitive.retain(keep);
        self.hover_layers.retain(keep);
        self.hover_colors.retain(keep);
        let live: Vec<NodeId> = dirty
            .iter()
            .copied()
            .filter(|&n| doc.element(n).is_some() && doc.is_connected(n))
            .collect();
        let sens = self.hover_index.sensitive_in(doc, c, live.iter().copied());
        let (l, k) = self
            .hover_index
            .paint_subjects_in(doc, live.iter().copied());
        self.add_match_sets(sens, l, k);
        // `sensitive` sai em ordem de documento (quem consulta só testa
        // pertinência e caixas).
    }

    /// Elementos cujo `:hover` pode mudar algum estilo (ferramentas e testes).
    pub fn sensitive(&self) -> &[NodeId] {
        &self.sensitive
    }

    /// Caixa de um elemento marcado (hover, animação), onde ela aparece com a
    /// página rolada: os `sticky` saem do lugar deles no fluxo.
    pub fn anchor(&self, n: NodeId) -> Option<Anchor> {
        let a = self.anchors.get(&n)?;
        let [dx, dy] = self.stuck.shift(n, a.fixed);
        Some(Anchor {
            rect: a.rect.translate(dx, dy),
            ..*a
        })
    }

    /// As caixas onde a pessoa as vê em `now`, para achar o que está sob o
    /// ponteiro: um menu que deslizou por `transform` recebe o clique onde
    /// ele parou, e não onde o layout o pôs.
    pub fn seen<'a>(&'a self, doc: &'a Document, now: f64) -> Seen<'a> {
        Seen {
            live: self,
            doc,
            moves: {
                let mut moves = self.moves(now);
                moves.retain(|_, t| *t != Affine::IDENTITY);
                moves
            },
            near: Default::default(),
        }
    }

    /// As transformações em vigor, para saber onde uma caixa aparece.
    pub fn placer<'a>(&'a self, doc: &'a Document) -> impl Fn(NodeId, Rect) -> Rect + 'a {
        let moved: rush_dom::NodeMap<Affine> = self
            .layers
            .iter()
            .filter_map(|s| match list_of(&self.tree, s.fixed).get(s.index) {
                Some(DisplayItem::PushLayer(l)) => Some((s.node, l.transform?)),
                _ => None,
            })
            .collect();
        move |n, mut r| {
            let mut up = (!moved.is_empty()).then_some(n);
            while let Some(n) = up {
                if let Some(t) = moved.get(&n) {
                    r = t.map_rect(&r);
                }
                up = doc.flat_parent(n);
            }
            r
        }
    }

    /// Quem tem camada própria e a transformação dela em `now`, que as
    /// caixas de [`Live::anchors`] não contam. O que está fora da tela vale
    /// igual, mesmo sem ter sido pintado.
    pub fn moves(&self, now: f64) -> rush_dom::NodeMap<Affine> {
        let mut out: rush_dom::NodeMap<Affine> = Default::default();
        for s in &self.layers {
            let Some(DisplayItem::PushLayer(l)) = list_of(&self.tree, s.fixed).get(s.index) else {
                continue;
            };
            if part::split(s.node).is_some() {
                continue;
            }
            let base = self.base.get(s.node).is_some_and(|b| b.has_transform());
            if !base && !self.state.contains_key(&s.node) {
                continue;
            }
            // Só a opacidade anima: não sai do lugar.
            let turns = base || self.track_props(s.node).any(turns);
            let t = turns
                .then(|| self.own_transform(s.node, &l.bounds, now))
                .flatten();
            out.insert(s.node, t.unwrap_or(Affine::IDENTITY));
        }
        // Sem nada pintado, mas com caixa: o script mede e acha pelo ponto.
        for &n in self.blank_layers.iter() {
            let Some(a) = self.anchors.get(&n) else {
                continue;
            };
            if let Some(t) = self.own_transform(n, &a.rect, now) {
                out.insert(n, t);
            }
        }
        out
    }

    /// A transformação de `n` com o que as animações mostram em `now`, sem
    /// o deslocamento do `position: sticky` (ver [`Live::stuck`]).
    fn own_transform(&self, n: NodeId, bounds: &Rect, now: f64) -> Option<Affine> {
        let shown = self.shown(n, now)?;
        shown.has_transform().then(|| {
            let a = self.laid(n).map_or(*bounds, |a| a.rect);
            let m = shown.transform_matrix(a.w, a.h);
            Affine::translate(a.x, a.y)
                .then(&m)
                .then(&Affine::translate(-a.x, -a.y))
        })
    }

    /// Todas as caixas registradas no último layout, no lugar delas no fluxo.
    pub fn anchors(&self) -> &rush_dom::NodeMap<Anchor> {
        &self.anchors
    }

    /// Elementos sob o ponteiro mudaram? `doc` e `view` são o ponto em px
    /// CSS do documento e da janela (`None` = ponteiro fora da página).
    pub fn hover_at(
        &mut self,
        page: &Page,
        point: Option<((f32, f32), (f32, f32))>,
        m: &dyn TextMeasurer,
        now: f64,
    ) -> Option<Update> {
        let mut set: Vec<NodeId> = match point {
            Some((doc, view)) if !self.sensitive.is_empty() => {
                let seen = self.seen(&page.doc, now);
                let under = |n: &NodeId| {
                    self.anchors.get(n).is_some_and(|a| {
                        let at = if a.fixed { view } else { doc };
                        seen.part_at(*n, at)
                            .is_some_and(|a| a.rect.contains(at.0, at.1))
                    })
                };
                self.sensitive.iter().copied().filter(under).collect()
            }
            _ => Vec::new(),
        };
        set.sort_unstable();
        if set == self.hover {
            return None;
        }
        // Quem entrou ou saiu do hover; só o que eles alcançam é recalculado.
        let flipped: Vec<NodeId> = set
            .iter()
            .filter(|n| self.hover.binary_search(n).is_err())
            .chain(self.hover.iter().filter(|n| set.binary_search(n).is_err()))
            .copied()
            .collect();
        self.hover = set;
        let mut forced = self.hover_index.affected(&page.doc, &flipped);
        forced.extend(anim::shadow_hover_affected(&page.doc, &flipped));
        Some(self.restyle(page, m, now, Restyle::Only(forced), false))
    }

    /// Um estado que não vem do documento (`:active`, os forçados pelas
    /// ferramentas) mudou em `nodes`: recalcula quem pode depender deles.
    pub fn states_changed(
        &mut self,
        page: &Page,
        nodes: &[NodeId],
        m: &dyn TextMeasurer,
        now: f64,
    ) -> Option<Update> {
        let forced = rush_style::states_affected(&page.doc, nodes);
        (!forced.is_empty()).then(|| self.restyle(page, m, now, Restyle::Only(forced), false))
    }

    /// O botão do mouse apertou ou soltou: `changed` é o que
    /// [`rush_style::state::set_pressed`] devolveu.
    pub fn pressed(
        &mut self,
        page: &Page,
        changed: &[NodeId],
        m: &dyn TextMeasurer,
        now: f64,
    ) -> Option<Update> {
        let forced = anim::pressed_affected(&page.doc, &page.sheets, changed);
        (!forced.is_empty()).then(|| self.restyle(page, m, now, Restyle::Only(forced), false))
    }

    /// Recalcula a cascata (hover, DOM ou janela mudaram), inicia transições
    /// e decide entre remendar a display list e refazer o layout.
    fn restyle(
        &mut self,
        page: &Page,
        m: &dyn TextMeasurer,
        now: f64,
        what: Restyle,
        force_layout: bool,
    ) -> Update {
        let t0 = std::time::Instant::now();
        let c = ctx(self.width, self.height);
        let (doc, sheets) = (&page.doc, &page.sheets);
        self.image_nodes.take();
        // Elementos que mudaram, com o estilo antigo (em ordem de documento).
        let mut changed: Vec<(NodeId, Arc<ComputedStyle>)> = match what {
            Restyle::Full => {
                let (new, memo) = with_animated(&self.vars, || {
                    anim::compute_styles_hover_memo(doc, sheets, &c, &self.hover)
                });
                let changed = doc
                    .deep_nodes()
                    .into_iter()
                    .filter(|&n| doc.element(n).is_some())
                    .filter_map(|n| match (self.base.get(n), new.get(n)) {
                        (Some(a), Some(b)) if a != b => self.base.shared(n).map(|a| (n, a)),
                        _ => None,
                    })
                    .collect();
                // A lista acima não entra nos shadow roots.
                if doc.has_shadows() {
                    self.layout_cache.clear();
                    self.stale = true;
                }
                self.base = new;
                self.memo = memo;
                self.hover.retain(|n| self.base.get(*n).is_some());
                self.state.retain(|n, _| self.base.get(*n).is_some());
                changed
            }
            Restyle::Only(forced) => with_animated(&self.vars, || {
                anim::restyle_hover(
                    doc,
                    sheets,
                    &c,
                    &mut self.base,
                    &mut self.memo,
                    &self.hover,
                    &forced,
                )
            }),
        };
        self.sync_shadow_hover(page);
        self.stats.style_ms = t0.elapsed().as_secs_f32() * 1000.0;
        self.stats.style_total_ms += self.stats.style_ms as f64;
        self.stats.restyles += 1;
        self.start_transitions(&changed, now);
        // Quem a página adiantou: o que está na tela é o estilo de antes.
        let mut ahead = std::mem::take(&mut self.ahead);
        let known = ahead.len();
        ahead.retain(|n, _| part::split(*n).is_none());
        let generated = ahead.len() != known;
        for (n, old) in &mut changed {
            if let Some(first) = ahead.remove(n) {
                *old = first;
            }
        }
        changed.extend(ahead);
        // Os itens de um pseudo-elemento só o layout separa.
        let mut relayout = force_layout || self.stale || generated;
        let mut dirty: Vec<NodeId> = Vec::new();
        for (n, old) in &changed {
            let n = *n;
            let Some(cur) = self.base.get(n) else {
                continue;
            };
            dirty.push(n);
            self.layout_cache.invalidate_node(doc, n);
            // Entrou ou saiu da contagem da lista: os irmãos mudam de número.
            let item = |s: &ComputedStyle| s.display == rush_style::Display::ListItem;
            if item(old) != item(cur) {
                if let Some(p) = doc.parent(n) {
                    self.layout_cache.invalidate_children(doc, p);
                }
            }
            if !relayout && doc.in_shadow_tree(n) {
                relayout = true;
            }
            let was_hot = self.hot.get(&n).is_some_and(|h| h & HOT_LAYER != 0);
            mark_hot(&mut self.hot, page, n, old, cur);
            // Um marcador que anda: o layout deste passo dá a camada, e os
            // passos seguintes só a levam.
            if !self.layer_nodes.contains(&n)
                && !self.blank_layers.contains(&n)
                && self.hot.len() < MAX_HOT
                && self.slide_room(page, n, old, cur).is_some()
            {
                *self.hot.entry(n).or_insert(0) |= HOT_LAYER;
            }
            // Segunda mudança de opacidade/transformação feita pelo JS num
            // elemento ainda sem camada (o `framer-motion` animando o
            // brilho do atlastreino.com a cada quadro): um layout agora
            // prepara a camada, e os quadros seguintes só a compõem em vez
            // de repintar tudo o que ela cobre. A primeira mudança só
            // marca: um elemento que muda uma vez não custa um layout.
            if !relayout
                && was_hot
                && paint_only_change(old, cur) & HOT_LAYER != 0
                && !self.layer_nodes.contains(&n)
                && !self.blank_layers.contains(&n)
                && !inside_svg(page, n)
                && self.promoted.len() < MAX_HOT
                && self.promoted.insert(n)
            {
                relayout = true;
                if debug_enabled() {
                    eprintln!(
                        "[live] layout para dar camada a <{}> animado pelo JS",
                        doc.tag(n).unwrap_or("?")
                    );
                }
            }
            if !relayout && !self.can_patch(page, n, old, cur) {
                relayout = true;
                if debug_enabled() {
                    eprintln!(
                        "[live] layout por <{} class=\"{}\"> (cor marcada: {}): {}",
                        doc.tag(n).unwrap_or("?"),
                        doc.element(n).and_then(|e| e.attr("class")).unwrap_or(""),
                        self.color_nodes.contains(&(n, Prop::Color)),
                        style_diff(old, cur)
                    );
                }
            }
        }
        let started = self.sync_animations(page, now);
        // Animação nova numa propriedade sem preparo pede layout.
        if !relayout {
            relayout = started.iter().any(|n| !self.prepared_for_tracks(*n));
        }
        // O mesmo nos pseudo-elementos de quem mudou.
        if !relayout && self.state.keys().any(|n| part::split(*n).is_some()) {
            let mut parts = changed
                .iter()
                .flat_map(|(n, _)| part::ALL.map(|w| part::of(*n, w)));
            relayout = parts.any(|n| self.state.contains_key(&n) && !self.prepared_for_tracks(n));
        }
        // Transição nova numa propriedade de camada sem camada preparada.
        if !relayout {
            relayout = dirty.iter().any(|n| !self.prepared_for_tracks(*n));
            if relayout && debug_enabled() {
                for n in dirty.iter().filter(|n| !self.prepared_for_tracks(**n)) {
                    let props: Vec<Prop> = self
                        .state
                        .get(n)
                        .map(|s| s.tracks.trans.iter().map(|t| t.prop).collect())
                        .unwrap_or_default();
                    eprintln!(
                        "[live] layout por transição sem preparo em <{}>: {props:?}",
                        doc.tag(*n).unwrap_or("?")
                    );
                }
            }
        }
        if relayout {
            self.layout(page, m, now);
            return Update {
                full: true,
                ..Default::default()
            };
        }
        let mut up = Update::default();
        for (n, old) in &changed {
            let cur = self.base.shared(*n);
            if let Some(by) = cur.and_then(|c| self.slide_of(page, *n, old, &c)) {
                self.slide(*n, by, &mut up);
            }
        }
        for n in dirty {
            up.merge(self.patch_node(&page.doc, n, m, now));
        }
        up
    }

    /// Quanto `n` anda quando só `left`/`top` mudam, se nada mais muda com
    /// ele: uma caixa vazia fora do fluxo, com camada própria, que não muda
    /// até onde alguém rola. É o marcador que o script leva atrás do ponteiro
    /// (a barra de tempo do YouTube): cada passo refazia o layout da página.
    /// O `bool`: passou da borda de um `overflow: hidden`.
    fn slide_of(
        &self,
        page: &Page,
        n: NodeId,
        old: &ComputedStyle,
        cur: &ComputedStyle,
    ) -> Option<((f32, f32), bool)> {
        let by = self.slide_room(page, n, old, cur)?;
        if self.blank_layers.contains(&n) {
            return Some(by).filter(|by| !by.1);
        }
        let [layers, colors] = self.slots_of.get(&n)?;
        let own = |i: &usize| {
            let slot = &self.layers[*i];
            match list_of(&self.tree, slot.fixed).get(slot.index) {
                Some(DisplayItem::PushLayer(l)) => {
                    l.backdrop.is_empty()
                        && l.round_clip.is_none()
                        && l.mask.is_none()
                        && l.clip_path.is_none()
                        // Só fundo, borda e sombra: um recorte ali é o de
                        // quem está em volta, que fica.
                        && list_of(&self.tree, slot.fixed)[slot.index + 1..]
                            .iter()
                            .take_while(|i| !matches!(i, DisplayItem::PopLayer))
                            .all(|i| {
                                !matches!(i, DisplayItem::Clip(_) | DisplayItem::PushLayer(_))
                            })
                }
                _ => false,
            }
        };
        let tiled = |i: &usize| self.colors[*i].origin.is_some();
        (!layers.is_empty() && layers.iter().all(own) && !colors.iter().any(tiled)).then_some(by)
    }

    /// O mesmo, sem olhar se a camada já existe.
    fn slide_room(
        &self,
        page: &Page,
        n: NodeId,
        old: &ComputedStyle,
        cur: &ComputedStyle,
    ) -> Option<((f32, f32), bool)> {
        use rush_style::Len;
        let doc = &page.doc;
        if old.inset == cur.inset
            || cur.position != Position::Absolute
            || old.position != Position::Absolute
            || cur.pseudo.is_some()
            || cur.clips()
            || cur.zoom() != 1.0
            || !matches!(doc.tag(n), Some("div" | "span" | "i" | "b" | "a"))
            || doc.children(n).next().is_some()
            || doc.shadow_root(n).is_some()
            || self.parts.contains_key(&n)
        {
            return None;
        }
        // Topo, direita, base, esquerda. Com o lado oposto dado, o tamanho
        // (ou quem vence) também depende dele.
        let along = |from: usize, to: usize| match (old.inset[from], cur.inset[from]) {
            _ if old.inset[to] != cur.inset[to] => None,
            (a, b) if a == b => Some(0.0),
            (Len::Px(a), Len::Px(b)) if cur.inset[to] == Len::Auto => Some(b - a),
            _ => None,
        };
        let by = (along(3, 1)?, along(0, 2)?);
        let a = self.anchors.get(&n)?;
        let up = |p: &NodeId| doc.flat_parent(*p);
        let to = a.rect.translate(by.0, by.1);
        let within =
            |o: &Anchor| o.fixed == a.fixed && holds(&o.rect, &a.rect) && holds(&o.rect, &to);
        // Os blocos de contenção, um dentro do outro, até quem recorta.
        let mut skips = true;
        let mut first = true;
        for p in std::iter::successors(up(&n), up) {
            let Some(s) = self.base.get(p) else { continue };
            if skips && !(s.is_positioned() || s.contains_fixed()) {
                continue;
            }
            let inside = self.anchors.get(&p).is_some_and(within);
            if s.clips() {
                let hides = s.overflow == [true; 2] && s.overflow_scroll == [false; 2];
                return (inside || hides).then_some((by, !inside));
            }
            if std::mem::take(&mut first) && inside {
                return Some((by, false));
            }
            skips = s.is_out_of_flow() && s.is_positioned();
        }
        None
    }

    /// Leva a caixa e a camada de `n` (ver [`Live::slide_of`]).
    fn slide(&mut self, n: NodeId, ((dx, dy), out): ((f32, f32), bool), up: &mut Update) {
        if let Some(a) = self.anchors.get_mut(&n) {
            a.rect = a.rect.translate(dx, dy);
        }
        match self.slid.iter_mut().find(|s| s.0 == n) {
            Some(s) => s.1 |= out,
            None => self.slid.push((n, out)),
        }
        let layers = self.slots_of.get(&n).map(|s| s[0].clone());
        for si in layers.unwrap_or_default() {
            let LayerSlot {
                fixed,
                index,
                ref chain,
                ..
            } = self.layers[si];
            let (list, out) = match fixed {
                true => (&mut self.tree.fixed, &mut up.fixed),
                false => (&mut self.tree.items, &mut up.page),
            };
            let before = outer_in_list(list, index, chain);
            let mut seen = false;
            if let Some(DisplayItem::PushLayer(l)) = list.get_mut(index) {
                seen = l.opacity > 0.0;
                l.bounds = l.bounds.translate(dx, dy);
                l.transform = l.transform.map(|t| t.shifted(dx, dy));
            }
            let mut open = 1;
            for it in &mut list[index + 1..] {
                match it {
                    DisplayItem::PushLayer(_) => open += 1,
                    DisplayItem::PopLayer => open -= 1,
                    _ => {}
                }
                if open == 0 {
                    break;
                }
                it.translate(dx, dy);
            }
            grow_chain(list, index, chain);
            let after = outer_in_list(list, index, chain);
            self.layers[si].last = after;
            if seen {
                out.extend([before, after].into_iter().filter(|r| !r.is_empty()));
            }
        }
    }

    /// Quem andou sem layout desde o último, com o lugar de agora, e se até
    /// onde o contêiner dele rola pode ter mudado.
    pub fn slid(&self) -> impl Iterator<Item = (NodeId, Anchor, bool)> + '_ {
        let at = |(n, out): &(NodeId, bool)| self.anchors.get(n).map(|a| (*n, *a, *out));
        self.slid.iter().filter_map(at)
    }

    /// Algum absoluto ou `fixed` dentro de `n` tem o bloco de contenção fora?
    fn has_escaping(&self, page: &Page, n: NodeId, s: &ComputedStyle) -> bool {
        let mut stack = vec![(n, s.is_positioned())];
        while let Some((p, held)) = stack.pop() {
            let shadow = page.doc.shadow_root(p);
            let kids = shadow.into_iter().flat_map(|r| page.doc.children(r));
            for c in kids.chain(page.doc.children(p)) {
                let Some(cs) = self.base.get(c) else { continue };
                match cs.position {
                    Position::Fixed => return true,
                    Position::Absolute if !held => return true,
                    _ => {}
                }
                if !cs.contains_fixed() {
                    stack.push((c, held || cs.is_positioned()));
                }
            }
        }
        false
    }

    /// Alguém dentro de `n` tem `z-index` que valeria fora dele, se `n` não
    /// fosse contexto de empilhamento?
    fn has_ranked(&self, page: &Page, n: NodeId) -> bool {
        let mut todo = vec![n];
        while let Some(p) = todo.pop() {
            let shadow = page.doc.shadow_root(p);
            let kids = shadow.into_iter().flat_map(|r| page.doc.children(r));
            for c in kids.chain(page.doc.children(p)) {
                let Some(cs) = self.base.get(c) else { continue };
                match cs.z_index {
                    Some(0) => {}
                    Some(_) => return true,
                    None if faded_or_moved(cs) || cs.stacks() => {}
                    None => todo.push(c),
                }
            }
        }
        false
    }

    /// A mudança de estilo de `n` cabe num remendo da display list?
    fn can_patch(&self, page: &Page, n: NodeId, old: &ComputedStyle, cur: &ComputedStyle) -> bool {
        let (mut a, mut b) = (old.clone(), cur.clone());
        if old.inset != cur.inset {
            if self.slide_of(page, n, old, cur).is_none() {
                return false;
            }
            a.inset = b.inset;
        }
        for s in [&mut a, &mut b] {
            let color = s.color;
            normalize_patchable(s);
            // A cor que um pseudo-elemento herda do dono é remendada com a
            // dele. O resto não tem marca nem camada: `a:hover::after` com
            // outra opacidade, transformação ou fundo pede layout.
            if let Some(p) = s.pseudo.as_mut() {
                let p = Arc::make_mut(p);
                for ps in [
                    &mut p.before,
                    &mut p.after,
                    &mut p.marker,
                    &mut p.placeholder,
                    &mut p.selection,
                ]
                .into_iter()
                .flatten()
                {
                    if ps.color == color {
                        ps.color = Color::TRANSPARENT;
                    }
                }
            }
        }
        if a != b {
            if debug_enabled() {
                eprintln!("[live]   não remendável: {}", style_diff(&a, &b));
            }
            return false;
        }
        // Ganhou ou perdeu transformação ou filtro: os absolutos de dentro
        // mudam de bloco de contenção.
        if old.contains_fixed() != cur.contains_fixed() && self.has_escaping(page, n, cur) {
            return false;
        }
        // Virou (ou deixou de ser) contexto de empilhamento com `z-index`
        // dentro: muda a ordem, não só a camada.
        let own = cur.stacks() || (cur.is_positioned() && cur.z_index.is_some());
        if !own
            && faded_or_moved(old) != faded_or_moved(cur)
            && (self.after_placed.contains_key(&n) || self.has_ranked(page, n))
        {
            return false;
        }
        for p in Prop::ALL {
            if anim::read(p, old) == anim::read(p, cur) {
                continue;
            }
            // Andou sem mudar mais nada (`slide_of`, acima).
            if matches!(p, Prop::Left | Prop::Top) {
                continue;
            }
            let ok = if p.is_layer() {
                self.layer_nodes.contains(&n) || self.blank_layers.contains(&n)
            } else if p == Prop::Color {
                // Dentro de um SVG a cor só existe na rasterização do `<svg>`
                // (que tem marca própria).
                match svg_root(&page.doc, n) {
                    // Mesma cor do `<svg>`: vem junto na rasterização
                    // nova dele.
                    Some(root) => {
                        self.color_nodes.contains(&(root, p))
                            && self.base.get(root).is_some_and(|b| b.color == cur.color)
                    }
                    None if self.color_nodes.contains(&(n, p)) => true,
                    // Herdava a cor do dono dos itens e continua herdando:
                    // muda junto com ele. Com cor própria, só o layout separa.
                    None => self.color_heirs.get(&n).is_some_and(|o| {
                        let owner = self.base.get(*o);
                        owner.is_some_and(|b| b.color == cur.color)
                    }),
                }
            } else if p == Prop::BorderColor && !has_border(old) && !has_border(cur) {
                // `currentColor` numa borda que não existe: nada a pintar.
                true
            } else if p == Prop::BoxShadow {
                let slots = self
                    .colors
                    .iter()
                    .filter(|c| c.owner == n && c.prop == Prop::BoxShadow)
                    .count();
                let need = cur.box_shadow.as_ref().map_or(0, |v| v.len());
                self.color_nodes.contains(&(n, p)) && slots >= need
            } else if p.is_patchable() {
                self.color_nodes.contains(&(n, p))
            } else {
                false
            };
            if !ok {
                if debug_enabled() {
                    eprintln!("[live]   sem preparo para {p:?}");
                }
                return false;
            }
        }
        true
    }

    /// As faixas ativas de `n` têm onde ser aplicadas sem layout?
    fn prepared_for_tracks(&self, n: NodeId) -> bool {
        self.track_props(n)
            .all(|p| p.is_patchable() && self.prepared(n, p))
    }

    /// `p` de `n` tem onde ser remendada na lista de pintura?
    fn prepared(&self, n: NodeId, p: Prop) -> bool {
        if matches!(p, Prop::Var(_)) {
            // Entra pela cascata (`tick_vars`).
            true
        } else if p.is_layer() {
            self.layer_nodes.contains(&n) || self.blank_layers.contains(&n)
        } else {
            self.color_nodes.contains(&(n, p))
        }
    }

    /// O `<svg>` de `n`, se ele é redesenhado sem layout.
    fn drawing_of(&self, n: NodeId) -> Option<NodeId> {
        let mut all = self.drawings.iter();
        all.find(|(_, l)| l.contains(&n)).map(|(r, _)| *r)
    }

    /// As propriedades com alguma animação ou transição em `n`.
    fn track_props(&self, n: NodeId) -> impl Iterator<Item = Prop> + '_ {
        self.state
            .get(&n)
            .into_iter()
            .flat_map(|s| s.tracks.props())
    }

    /// Os valores de `n` em `now` que só o layout aplica.
    fn layout_values(&self, n: NodeId, now: f64) -> Vec<(Prop, AnimValue)> {
        let mut vals = self.sampled(n, now);
        vals.retain(|(p, _)| !p.is_patchable());
        vals
    }

    /// Começa, mantém ou encerra as animações conforme `animation-name`.
    /// Devolve os elementos com animações novas.
    fn sync_animations(&mut self, page: &Page, now: f64) -> Vec<NodeId> {
        let mut started = Vec::new();
        // Nós ainda no documento: o estado de quem saiu (esqueleto de
        // carregamento trocado pelo conteúdo...) é descartado, senão a
        // animação dele seguiria pedindo quadros (e layouts) para sempre.
        let mut connected = vec![false; page.doc.len()];
        for n in page.doc.deep_nodes() {
            if let Some(c) = connected.get_mut(n.index()) {
                *c = true;
            }
            let Some(style) = self.base.get(n) else {
                continue;
            };
            // Quase todos: nada que anime, nem antes nem agora. Esta volta
            // passa pelo documento inteiro a cada mudança de estilo.
            let entering = |s: &ComputedStyle| s.ext.as_ref().is_some_and(|e| e.starting.is_some());
            if style.animation.is_none()
                && style.pseudo.is_none()
                && !entering(style)
                && (self.state.is_empty() || !self.state.contains_key(&n))
            {
                continue;
            }
            for (n, style) in std::iter::once((n, style)).chain(part::list(n, style)) {
                if style.animation.is_none() && style.ext().starting.is_none() {
                    if let Some(st) = self.state.get_mut(&n) {
                        st.tracks.anims.clear();
                    }
                    continue;
                }
                if self.concealed(page, n, now) {
                    self.entered.remove(&n);
                    if let Some(st) = self.state.get_mut(&n) {
                        st.tracks.anims.clear();
                    }
                    continue;
                }
                if style.ext().starting.is_some() && self.entered.insert(n) {
                    let bx = self.box_size(n);
                    let st = self.state.entry(n).or_default();
                    if st.tracks.enter(style, now, Clock::at(now), bx) {
                        started.push(n);
                    }
                }
                if style.animation.is_none() {
                    if let Some(st) = self.state.get_mut(&n) {
                        st.tracks.anims.clear();
                    }
                    continue;
                }
                let st = self.state.entry(n).or_default();
                if st.tracks.sync_css(style, now, Clock::at(now)) {
                    started.push(n);
                }
            }
        }
        let base = &self.base;
        let alive = |n: &NodeId| match part::split(*n) {
            Some((host, _)) => connected.get(host.index()) == Some(&true) && base.get(*n).is_some(),
            None => connected.get(n.index()).copied().unwrap_or(false),
        };
        self.state
            .retain(|n, s| alive(n) && (s.dirty || !s.tracks.is_empty()));
        self.version += 1;
        self.entered.retain(alive);
        self.hot.retain(|n, _| alive(n));
        self.promoted.retain(|n| alive(n));
        started
    }

    /// A caixa de `n`, elemento ou pseudo-elemento, no lugar dela no fluxo.
    fn laid(&self, n: NodeId) -> Option<&Anchor> {
        self.anchors.get(&n).or_else(|| self.generated.get(&n))
    }

    /// `n`, ou alguém em volta, está com `display: none` e sem a transição
    /// que ainda o mostraria? (Quem tem essa transição guarda o estilo dos
    /// filhos: [`ComputedStyle::skips_children`].)
    fn concealed(&self, page: &Page, n: NodeId, now: f64) -> bool {
        let mut cur = Some(part::owner(n));
        while let Some(p) = cur {
            let none = |s: &ComputedStyle| s.display == rush_style::Display::None;
            if self.base.get(p).is_some_and(none)
                && !self.state.get(&p).is_some_and(|s| s.tracks.leaving(now))
            {
                return true;
            }
            cur = page.doc.flat_parent(p);
        }
        false
    }

    /// Quem já entrou em cena, para a cópia da página.
    pub fn entered(&self) -> &rush_dom::NodeSet {
        &self.entered
    }

    /// Largura e altura da border box (para porcentagens em transformações).
    fn box_size(&self, n: NodeId) -> (f32, f32) {
        self.laid(n).map_or((0.0, 0.0), |a| (a.rect.w, a.rect.h))
    }

    /// Todas as faixas em curso, para a cópia da página.
    pub fn tracks(&self) -> rush_dom::NodeMap<Tracks> {
        let all = self.state.iter().filter(|(_, s)| !s.tracks.is_empty());
        all.map(|(&n, s)| (n, s.tracks.clone())).collect()
    }

    /// Mudou desde a última vez? As faixas também terão mudado.
    pub fn tracks_version(&self) -> (u64, u64) {
        (self.serial, self.version)
    }

    /// Este motor substitui outro, que tinha as faixas `old`: elas seguem de
    /// onde estavam (as do script só existem nele).
    /// `entered`: quem já tinha entrado em cena.
    pub fn resume_tracks(&mut self, old: &rush_dom::NodeMap<Tracks>, entered: &rush_dom::NodeSet) {
        for &n in entered {
            if let Some(st) = self.state.get_mut(&n) {
                st.tracks.trans.clear();
            }
            self.entered.insert(n);
        }
        for (&n, t) in old {
            if self.base.get(n).is_none() {
                continue;
            }
            let st = self.state.entry(n).or_default();
            st.tracks.resume(t);
            st.dirty = true;
            self.version += 1;
        }
    }

    /// Alguma camada anda sem layout em `now`? (O `IntersectionObserver` tem
    /// o que olhar.)
    pub fn drifting(&self, now: f64) -> bool {
        self.state.values().any(|s| {
            let on = |(a, b): (f64, f64)| a <= now && now <= b + 100.0;
            s.tracks.props().any(turns) && s.tracks.window().is_some_and(on)
        })
    }

    /// Quem mudou de estilo desde a última chamada, entre os que têm
    /// transições ou animações, com o estilo que ficou.
    pub fn take_restyled(&mut self) -> Vec<(NodeId, Arc<ComputedStyle>)> {
        std::mem::take(&mut self.restyled)
    }

    /// Fica com as faixas em que a página mexeu. O que ela começou conta a
    /// partir de `now`.
    pub fn adopt(&mut self, touched: Vec<Touched>, now: f64) {
        for t in touched {
            if let (Some((old, new)), Some(cur)) = (&t.seen, self.base.shared(t.node)) {
                let mut next = (*cur).clone();
                tracks::carry(&mut next, new, old, new);
                next.transition = new.transition.clone();
                if next != *cur {
                    self.ahead.entry(t.node).or_insert(cur);
                    if let Some(s) = self.base.get_mut(t.node) {
                        *s = next;
                    }
                }
            }
            if t.entered {
                self.entered.insert(t.node);
            }
            let st = self.state.entry(t.node).or_default();
            st.tracks = t.tracks;
            st.tracks.begin(now);
            st.dirty = true;
            self.version += 1;
        }
    }

    /// As transições de quem mudou de estilo, e dos pseudo-elementos dele.
    fn start_transitions(&mut self, changed: &[(NodeId, Arc<ComputedStyle>)], now: f64) {
        for (n, old) in changed {
            let Some(cur) = self.base.shared(*n) else {
                continue;
            };
            self.start_transition(*n, old, &cur, now);
            for (n, new) in part::list(*n, &cur) {
                let which = part::split(n).map_or(0, |p| p.1);
                let old = old.pseudo.as_deref().and_then(|p| p.part(which));
                if let Some(old) = old.filter(|o| *o != new) {
                    self.start_transition(n, old, new, now);
                }
            }
        }
    }

    fn start_transition(&mut self, n: NodeId, old: &ComputedStyle, cur: &ComputedStyle, now: f64) {
        let old_or_new = |f: fn(&ComputedStyle) -> bool| f(old) || f(cur);
        let leaving = |s: &NodeState| s.tracks.leaving(now);
        if old.display == rush_style::Display::None && !self.state.get(&n).is_some_and(leaving) {
            self.entered.remove(&n);
        }
        if old_or_new(|s| s.transition.is_some()) {
            let bx = self.box_size(n);
            let st = self.state.entry(n).or_default();
            st.tracks.transitions(old, cur, now, Clock::at(now), bx);
        } else if !old_or_new(|s| s.animation.is_some()) {
            return;
        }
        self.restyled.push((n, Arc::new(cur.clone())));
    }

    /// Valores animados de `n` em `now`.
    fn sampled(&self, n: NodeId, now: f64) -> Vec<(Prop, AnimValue)> {
        match (self.state.get(&n), self.base.get(n)) {
            (Some(st), Some(base)) if !st.tracks.is_empty() => {
                st.tracks.sampled(base, now, self.box_size(n))
            }
            _ => Vec::new(),
        }
    }

    /// Estilo exibido em `now`: base + valores animados.
    pub fn shown(&self, n: NodeId, now: f64) -> Option<Arc<ComputedStyle>> {
        let mut s = self.base.shared(n)?;
        for (p, v) in self.sampled(n, now) {
            anim::write(p, Arc::make_mut(&mut s), &v);
        }
        Some(s)
    }

    /// Intervalo em que as faixas de `n` mudam de valor: (início, fim).
    fn change_window(&self, n: NodeId) -> Option<(f64, f64)> {
        self.state.get(&n)?.tracks.window()
    }

    /// Mostrar os valores de `n` em `now` pede um layout (caminho lento)?
    /// Uma propriedade de layout que não mudou desde o último não pede: a
    /// `visibility` de um menu troca uma vez só, e o resto do tempo a
    /// opacidade dele é remendada.
    fn slow(&self, n: NodeId, now: f64) -> bool {
        let Some(st) = self.state.get(&n) else {
            return false;
        };
        if self.drawing_of(n).is_some() {
            return false;
        }
        self.unready(n) && self.changing(n, now)
            || self.track_props(n).any(|p| !p.is_patchable())
                && self.layout_values(n, now) != st.laid
    }

    /// Alguma faixa de `n` que daria para remendar ficou sem preparo?
    fn unready(&self, n: NodeId) -> bool {
        self.track_props(n)
            .any(|p| p.is_patchable() && !self.prepared(n, p))
    }

    /// Os valores de `n` mudaram desde a última vez que foram aplicados?
    fn changing(&self, n: NodeId, now: f64) -> bool {
        let Some(st) = self.state.get(&n) else {
            return false;
        };
        st.dirty
            || self
                .change_window(n)
                .is_some_and(|(a, b)| a <= now && b > st.patched)
    }

    /// Fora da tela uma animação não custa layouts, mas o valor final dela
    /// vale para o resto da página.
    fn settled(&self, n: NodeId, now: f64) -> bool {
        self.change_window(n).map_or(true, |(_, b)| b <= now)
    }

    /// Área do elemento na tela da última vez (para não animar fora dela).
    fn extent(&self, n: NodeId) -> Option<(Rect, bool)> {
        let mut r: Option<(Rect, bool)> = self.laid(n).map(|a| {
            let [dx, dy] = self.stuck.shift(part::owner(n), a.fixed);
            (a.rect.translate(dx, dy), a.fixed)
        });
        for s in self.layers.iter().filter(|s| s.node == n) {
            r = Some(match r {
                Some((x, f)) => (x.union(&s.last), f),
                None => (s.last, s.fixed),
            });
        }
        r
    }

    fn visible(&self, n: NodeId, view: Rect) -> bool {
        match self.extent(n) {
            // Sem estilo: a página já viu o `::before` nascer, e o motor
            // ainda não. Layout nenhum o mostraria.
            None => !self.boxless.contains(&n) && self.base.get(n).is_some(),
            Some((r, fixed)) => {
                let v = if fixed {
                    Rect::new(0.0, 0.0, self.width, self.height)
                } else {
                    view
                };
                // Margem: animações de translação entram na tela pela borda. A
                // caixa de altura zero (só tem flutuantes ou absolutos) conta:
                // quem está dentro dela herda a cor e aparece.
                let hit = r.outset(0.5).intersect(&v.outset(64.0));
                hit.w > 0.0 && hit.h > 0.0
            }
        }
    }

    /// Fim de um quadro com layout, depois de remendar `before`.
    fn relaid(&mut self, view: Rect, before: Update) -> Update {
        // O layout novo nasce sem os deslocamentos dos `sticky`. As áreas
        // deles saem da comparação das duas árvores.
        self.last_view = view;
        let _ = self.sync_sticky(view, &mut Update::default());
        Update {
            full: true,
            ..before
        }
    }

    /// Calcula um quadro em `now`. `view` é a parte visível do documento
    /// (px CSS); elementos fora dela não são atualizados.
    pub fn frame(&mut self, page: &Page, now: f64, view: Rect, m: &dyn TextMeasurer) -> Update {
        let dom = if !self.pending.is_empty() || self.sheets_changed || self.sheets_due {
            let up = self.flush_dom(page, m, now);
            if up.full {
                return self.relaid(view, up);
            }
            up
        } else {
            Update::default()
        };
        let dom = match self.tick_vars(page, now, view, m) {
            Some(up) if up.full => return self.relaid(view, dom),
            Some(up) => {
                let mut all = dom;
                all.merge(up);
                all
            }
            None => dom,
        };
        let t0 = std::time::Instant::now();
        self.settle_snap(&page.doc, now);
        if self.stale {
            if damage_debug() {
                eprintln!("[live] layout: documento marcado (stale)");
            }
            self.layout(page, m, now);
            return self.relaid(view, dom);
        }
        let nodes: Vec<NodeId> = self.state.keys().copied().collect();
        // Caminho lento: alguma faixa visível que só o layout aplica.
        let needs =
            |n: NodeId| self.slow(n, now) && (self.visible(n, view) || self.settled(n, now));
        let slow = nodes.iter().any(|&n| needs(n));
        if slow && now >= self.slow_at {
            if damage_debug() {
                for &n in nodes.iter().filter(|&&n| needs(n)) {
                    let class = page
                        .doc
                        .element(part::owner(n))
                        .and_then(|e| e.attr("class"))
                        .unwrap_or("");
                    let props: Vec<Prop> = self.sampled(n, now).iter().map(|v| v.0).collect();
                    eprintln!(
                        "[live] layout: animação lenta em <{} class=\"{}\"> {props:?}",
                        page.doc.tag(part::owner(n)).unwrap_or("?"),
                        &class[..class.len().min(80)]
                    );
                }
            }
            self.layout(page, m, now);
            self.drop_finished(now);
            return self.relaid(view, dom);
        }
        let mut up = dom;
        let t_anim = std::time::Instant::now();
        let mut patched = 0;
        for n in nodes {
            if !self.changing(n, now) || self.unready(n) || self.drawing_of(n).is_some() {
                continue;
            }
            if !self.visible(n, view) {
                continue;
            }
            patched += 1;
            up.merge(self.patch_node(&page.doc, n, m, now));
        }
        let drawings: Vec<NodeId> = self.drawings.keys().copied().collect();
        for svg in drawings {
            if self.drawings[&svg].iter().any(|&n| self.changing(n, now)) && self.visible(svg, view)
            {
                patched += 1;
                self.redraw(&page.doc, svg, m, now, &mut up);
            }
        }
        let t_sticky = std::time::Instant::now();
        if view != self.last_view || !self.tree.sticky.is_empty() {
            self.last_view = view;
            self.sync_sticky(view, &mut up);
        }
        if damage_debug() {
            eprintln!(
                "[live] quadro: antes {:.1} ms · animações {:.1} ms ({patched} de {}) · sticky {:.1} ms ({})",
                (t_anim - t0).as_secs_f64() * 1000.0,
                (t_sticky - t_anim).as_secs_f64() * 1000.0,
                self.state.len(),
                t_sticky.elapsed().as_secs_f64() * 1000.0,
                self.tree.sticky.len()
            );
        }
        let _ = t0;
        self.drop_finished(now);
        up
    }

    /// Propriedades personalizadas animadas: só a cascata sabe quem usa cada
    /// uma, então o elemento e quem herda dele são recalculados quando o
    /// valor muda.
    fn tick_vars(
        &mut self,
        page: &Page,
        now: f64,
        view: Rect,
        m: &dyn TextMeasurer,
    ) -> Option<Update> {
        let own = |p: Prop| matches!(p, Prop::Var(_));
        let mut found = self.state.iter();
        if self.vars.is_empty() && !found.any(|(_, s)| s.tracks.props().any(own)) {
            return None;
        }
        let mut next = Animated::default();
        for (&n, st) in &self.state {
            if !st.tracks.props().any(own) {
                continue;
            }
            let old = self.vars.get(&n);
            // Fora da tela, fica no valor em que parou.
            if let Some(old) = old.filter(|_| !self.visible(n, view)) {
                next.insert(n, old.clone());
                continue;
            }
            let vals: Vec<_> = self
                .sampled(n, now)
                .into_iter()
                .filter_map(|(p, v)| match (p, v) {
                    (Prop::Var(id), AnimValue::Tokens(Some(v))) => Some((id, v)),
                    _ => None,
                })
                .collect();
            if !vals.is_empty() {
                next.insert(n, vals);
            }
        }
        let mut forced = changed(&self.vars, &next);
        forced.iter_mut().for_each(|n| *n = part::owner(*n));
        forced.retain(|n| page.doc.is_connected(*n));
        self.vars = Arc::new(next);
        (!forced.is_empty()).then(|| self.restyle(page, m, now, Restyle::Only(forced), false))
    }

    /// Rola a caixa interna com `overflow: auto/scroll` sob `(x, y)` (px da
    /// janela, com a página rolada em `scroll`), se houver: a mais de dentro
    /// que ainda tenha para onde ir. `true`: o evento foi consumido e não
    /// vai para a página (rolou, ou `overscroll-behavior: contain`).
    pub fn scroll_box_at(
        &mut self,
        doc: &rush_dom::Document,
        (x, y): (f32, f32),
        scroll: (f32, f32),
        (dx, dy): (f32, f32),
    ) -> bool {
        let under: Vec<&rush_layout::ScrollBox> = self
            .tree
            .scrolls
            .iter()
            .filter(|b| match b.fixed {
                true => b.rect.contains(x, y),
                false => b.rect.contains(x + scroll.0, y + scroll.1),
            })
            .collect();
        let inside = |n: NodeId, outer: NodeId| {
            let mut cur = Some(n);
            while let Some(c) = cur {
                if c == outer {
                    return true;
                }
                cur = doc.parent(c);
            }
            false
        };
        // A caixa de cima (as presas à janela primeiro) e as de dentro dela;
        // o layout emite as internas antes das externas.
        let Some(top) = under
            .iter()
            .rev()
            .find(|b| b.fixed)
            .or_else(|| under.last())
            .map(|b| b.node)
        else {
            return false;
        };
        for sc in under.iter().filter(|b| inside(b.node, top)) {
            let to = [
                (sc.scroll[0] + dx).clamp(0.0, sc.max[0]),
                (sc.scroll[1] + dy).clamp(0.0, sc.max[1]),
            ];
            if (to[0] - sc.scroll[0]).abs() > 0.01 || (to[1] - sc.scroll[1]).abs() > 0.01 {
                let node = sc.node;
                self.set_box_scroll(node, to);
                let snaps = self
                    .base
                    .get(node)
                    .is_some_and(|s| s.ext().scroll.snap_axes != [false; 2]);
                self.snap = snaps.then_some(SnapWait {
                    node,
                    dir: [dx, dy],
                    due: None,
                });
                return true;
            }
            let contain = sc.overscroll_contain;
            if (dx != 0.0 && contain[0]) || (dy != 0.0 && contain[1]) {
                return true;
            }
        }
        false
    }

    /// Encaixa a caixa rolada quando a rolagem para.
    fn settle_snap(&mut self, doc: &Document, now: f64) {
        let Some(w) = self.snap.as_mut() else { return };
        let due = *w.due.get_or_insert(now + SNAP_DELAY);
        if self.stale || now < due {
            return;
        }
        let w = *w;
        self.snap = None;
        if let Some(to) = self.snap_target(doc, w) {
            self.box_scrolls.insert(w.node, to);
            self.stale = true;
        }
    }

    /// Rola a caixa de `node` até `to` (o layout limita ao conteúdo).
    pub fn set_box_scroll(&mut self, node: NodeId, to: [f32; 2]) {
        let now = self.box_scrolls.get(&node).copied().unwrap_or([0.0; 2]);
        if now != to {
            self.box_scrolls.insert(node, to);
            // Outro evento antes do próximo layout parte daqui.
            for b in self.tree.scrolls.iter_mut().filter(|b| b.node == node) {
                b.scroll = [to[0].min(b.max[0]), to[1].min(b.max[1])];
            }
            self.stale = true;
        }
    }

    /// Onde a caixa que a roda deixou em `w` encaixa.
    fn snap_target(&self, doc: &Document, w: SnapWait) -> Option<[f32; 2]> {
        let sc = self.tree.scrolls.iter().find(|s| s.node == w.node)?;
        let port = snap::Port {
            node: w.node,
            style: self.base.get(w.node)?,
            rect: sc.rect,
            scroll: sc.scroll,
            max: sc.max,
        };
        let ahead = snap::Ahead {
            from: sc.scroll,
            dir: w.dir,
        };
        snap::rest(
            doc,
            &port,
            sc.scroll,
            Some(&ahead),
            &|n| self.base.get(n),
            &|n| self.anchors.get(&n).map(|a| a.rect),
        )
    }

    /// Os elementos presos na rolagem, para saber onde aparecem.
    pub fn stuck(&self) -> &rush_layout::sticky::Stuck {
        &self.stuck
    }

    /// Atualiza os deslocamentos de elementos `position: sticky` conforme `view`.
    fn sync_sticky(&mut self, view: Rect, up: &mut Update) -> bool {
        if self.tree.sticky.is_empty() {
            self.sticky_offsets.clear();
            return false;
        }
        let mut changed = false;
        // A caixa rolada só muda de lugar com um layout novo.
        let offsets = self.stuck.scrolled(view, &|_| [0.0; 2]);
        let sticky = std::mem::take(&mut self.tree.sticky);
        // De fora para dentro: a camada de dentro cresce a de fora.
        for (sb, (sx, sy)) in sticky.iter().zip(offsets).rev() {
            let owner = sb.owner();
            // Um fixo pode ter também a camada das próprias animações.
            let key = NodeId(owner - 1);
            let old = self.sticky_offsets.get(&key).copied().unwrap_or((0.0, 0.0));
            if (sx - old.0).abs() <= 0.25 && (sy - old.1).abs() <= 0.25 {
                continue;
            }
            let base_tf = self
                .state
                .get(&sb.node)
                .filter(|_| !sb.pin)
                .and_then(|_| {
                    self.shown(sb.node, self.state.get(&sb.node).map_or(0.0, |s| s.patched))
                })
                .filter(|s| s.has_transform())
                .map(|s| {
                    let a = self.anchors.get(&sb.node).map_or(sb.rect, |a| a.rect);
                    let m = s.transform_matrix(a.w, a.h);
                    Affine::translate(a.x, a.y)
                        .then(&m)
                        .then(&Affine::translate(-a.x, -a.y))
                });
            let found = if sb.pin {
                find_layer(&self.tree.items, owner)
            } else {
                let slots = self.slots_of.get(&sb.node).map(|s| &s[0]);
                slots
                    .into_iter()
                    .flatten()
                    .map(|&i| &self.layers[i])
                    .find(|l| l.fixed == sb.fixed)
                    .map(|l| (l.index, l.chain.clone()))
            };
            let Some((idx, chain)) = found else {
                continue;
            };
            let (list, damage) = if sb.fixed {
                (&mut self.tree.fixed, &mut up.fixed)
            } else {
                (&mut self.tree.items, &mut up.page)
            };
            let before = outer_in_list(list, idx, &chain);
            if let Some(DisplayItem::PushLayer(l)) = list.get_mut(idx) {
                l.transform = if sx == 0.0 && sy == 0.0 {
                    base_tf
                } else {
                    let t = Affine::translate(sx, sy);
                    Some(match base_tf {
                        Some(m) => t.then(&m),
                        None => t,
                    })
                };
            }
            grow_chain(list, idx, &chain);
            let after = outer_in_list(list, idx, &chain);
            damage.push(before.union(&after));
            self.sticky_offsets.insert(key, (sx, sy));
            changed = true;
        }
        self.tree.sticky = sticky;
        changed
    }

    /// Remove transições terminadas (o valor final já é o da base).
    fn drop_finished(&mut self, now: f64) {
        let inside: rush_dom::NodeSet = self.drawings.values().flatten().copied().collect();
        for (n, st) in self.state.iter_mut() {
            // Um layout pode já ter mostrado o fim num quadro anterior.
            let shown = st.patched.min(now);
            let laid = &st.laid;
            let before = st.tracks.trans.len();
            st.tracks.trans.retain(|t| {
                // O fim de uma propriedade de layout só saiu se um layout a
                // usou: os quadros entre um e outro só remendam.
                let out = t.prop.is_patchable()
                    || inside.contains(n)
                    || laid.iter().any(|(p, v)| *p == t.prop && *v == t.to);
                !(t.finished(shown) && out)
            });
            self.version += u64::from(st.tracks.trans.len() != before);
        }
        self.state.retain(|_, s| s.dirty || !s.tracks.is_empty());
        // Acabou a animação que punha o elemento por cima de um posicionado
        // anterior: ele volta para baixo.
        let over = |n: &NodeId| self.change_window(*n).map_or(true, |(_, end)| end <= now);
        if self.after_placed.iter().any(|(n, up)| *up && over(n)) {
            self.stale = true;
        }
    }

    /// Quando o próximo quadro é necessário (ms da linha do tempo), ou
    /// `None` se nada visível vai mudar.
    pub fn next_frame(&self, now: f64, view: Rect) -> Option<f64> {
        if self.stale || self.sheets_changed || self.sheets_due || !self.pending.is_empty() {
            return Some(now);
        }
        let mut best: Option<f64> = self.snap.map(|w| w.due.unwrap_or(now));
        let mut want = |t: f64| best = Some(best.map_or(t, |b: f64| b.min(t)));
        for (&n, st) in &self.state {
            let (a, b) = match self.change_window(n) {
                _ if st.dirty => (now, now),
                Some(w) => w,
                None => continue,
            };
            let drawing = self.drawing_of(n);
            if !self.visible(drawing.unwrap_or(n), view) {
                // Só o valor final, que muda o resto da página.
                let boxes = drawing.is_none() && self.track_props(n).any(|p| !p.is_patchable());
                if boxes && b.is_finite() && (b > now || self.slow(n, now)) {
                    want(b.max(self.slow_at).max(now));
                }
                continue;
            }
            if a > now {
                want(a);
            } else if self.slow(n, now) || b > st.patched || b > now {
                // Só valores de layout: nada muda antes do próximo.
                let paints = drawing.is_some()
                    || !self.unready(n) && self.track_props(n).any(Prop::is_patchable);
                want(if paints { now } else { self.slow_at.max(now) });
            }
        }
        best
    }

    // ------------------------------------------------------------ layout

    /// Refaz o layout com as marcas e aplica os valores de `now`.
    fn layout(&mut self, page: &Page, m: &dyn TextMeasurer, now: f64) {
        let c = ctx(self.width, self.height);
        self.update_match_sets(page, &c);
        // `ch`/`ex`/`cap`/`ic` com fonte ainda sem medida usaram valores de
        // reserva: mede e refaz a cascata (só na primeira vez de cada fonte).
        if rush_style::measure_missing_fonts(m) {
            let t0 = std::time::Instant::now();
            self.layout_cache.clear();
            let c = ctx(self.width, self.height);
            let (base, memo) = with_animated(&self.vars, || {
                anim::compute_styles_hover_memo(&page.doc, &page.sheets, &c, &self.hover)
            });
            self.base = base;
            self.memo = memo;
            self.stats.style_total_ms += t0.elapsed().as_secs_f64() * 1000.0;
        }
        self.layout_once(page, m, now);
        // `@container` e `cq*`: com os contêineres medidos, o estilo de quem
        // está dentro pode mudar, e com ele o tamanho dos contêineres mais
        // internos. Cada passo acerta um nível.
        for _ in 0..CONTAINER_PASSES {
            if !self.restyle_containers(page) {
                break;
            }
            self.sync_animations(page, now);
            self.layout_once(page, m, now);
        }
    }

    /// Mede os contêineres do último layout e recalcula quem está dentro dos
    /// que mudaram. Devolve se algum estilo mudou.
    fn restyle_containers(&mut self, page: &Page) -> bool {
        if !rush_style::uses_containers() {
            return false;
        }
        let t0 = std::time::Instant::now();
        let found = rush_style::measure_containers(&page.doc, &self.base, |n| {
            let r = self.anchors.get(&n)?.rect;
            Some(content_size(self.base.get(n)?, r.w, r.h))
        });
        let forced = rush_style::container_changes(&page.doc, &rush_style::containers(), &found);
        rush_style::set_containers(found);
        let c = ctx(self.width, self.height);
        let changed = with_animated(&self.vars, || {
            anim::restyle_hover(
                &page.doc,
                &page.sheets,
                &c,
                &mut self.base,
                &mut self.memo,
                &self.hover,
                &forced,
            )
        });
        let nodes: Vec<NodeId> = changed.into_iter().map(|c| c.0).collect();
        self.layout_cache.invalidate_nodes(&page.doc, &nodes);
        self.stats.style_total_ms += t0.elapsed().as_secs_f64() * 1000.0;
        !nodes.is_empty()
    }

    fn layout_once(&mut self, page: &Page, m: &dyn TextMeasurer, now: f64) {
        let t0 = std::time::Instant::now();
        let doc = &page.doc;
        self.image_nodes.take();
        let mut ls = self.base.clone();
        ls.all_boxes = self.track_boxes;
        self.hot.retain(|n, _| self.base.get(*n).is_some());
        self.layer_nodes.clear();
        self.blank_layers.clear();
        self.slid.clear();
        self.color_nodes.clear();
        self.color_heirs.clear();

        let nodes: Vec<NodeId> = doc
            .deep_nodes()
            .into_iter()
            .filter(|&n| doc.element(n).is_some())
            .collect();
        let sensitive: rush_dom::NodeSet = self.sensitive.iter().copied().collect();
        // Alvos de hover que mudam transformação/opacidade/filtro: camada
        // pronta desde já, para o hover (e a transição dele) só remendar.
        // Guardados entre layouts (ver `update_match_sets`).
        if debug_enabled() {
            eprintln!(
                "[live] hover prepara {} camadas e {} cores",
                self.hover_layers.len(),
                self.hover_colors.len()
            );
        }
        let hover_layers: rush_dom::NodeSet = self.hover_layers.iter().copied().collect();
        let hover_colors: rush_dom::NodeSet = self.hover_colors.iter().copied().collect();
        // Contêineres de `@container`: o motor mede as caixas deles.
        let containers: rush_dom::NodeSet = if rush_style::uses_containers() {
            rush_style::measure_containers(doc, &self.base, |_| None)
                .into_iter()
                .map(|c| c.node)
                .collect()
        } else {
            rush_dom::NodeSet::default()
        };
        let holds = |b: &ComputedStyle| b.is_positioned() || b.stacks();
        // Quem já teve um posicionado dentro, na ordem do documento.
        let mut placed = rush_dom::NodeSet::default();
        self.after_placed.clear();
        let mut drawings: rush_dom::NodeMap<Vec<NodeId>> = Default::default();
        let mut parts = Vec::new();
        for &n in self.state.keys() {
            if part::split(n).is_some() {
                parts.push(n);
            } else if let Some(svg) = svg_root(doc, n).filter(|_| !self.settled(n, now)) {
                drawings.entry(svg).or_default().push(n);
            }
        }
        self.drawings = drawings;
        // Valores animados que os filhos herdam: (propriedade, valor sem
        // animação, valor mostrado). Um filho com o mesmo valor segue o pai.
        let mut handed: rush_dom::NodeMap<Vec<(Prop, AnimValue, AnimValue)>> = Default::default();
        let mut requested: Vec<NodeId> = Vec::new();
        let mut wrote: rush_dom::NodeSet = rush_dom::NodeSet::default();
        // Dono da cor do texto de cada elemento (índice + 1, 0 = nenhum): quem
        // herda a cor de um elemento marcado segue o dele.
        let mut color_owner = vec![0u32; doc.len()];
        let mut in_svg = vec![false; doc.len()];
        for &n in &nodes {
            let parent = doc.parent(n);
            let tag = doc.tag(n).unwrap_or("");
            let inside_svg = parent.is_some_and(|p| in_svg[p.index()] || doc.tag(p) == Some("svg"));
            in_svg[n.index()] = inside_svg;
            let Some(base) = self.base.get(n) else {
                continue;
            };
            // Quem sai com uma transição de `display` ainda aparece. Um
            // `<dialog>` ou `popover` fechado já deixou a camada de cima, e
            // apareceria em outro lugar.
            if base.display == rush_style::Display::None {
                let left = |s: &NodeState| s.tracks.leaving(now);
                let popup =
                    tag == "dialog" || doc.element(n).is_some_and(|e| e.attr("popover").is_some());
                if popup || !self.state.get(&n).is_some_and(left) {
                    continue;
                }
            }
            if base.is_positioned() {
                let mut up = parent;
                while let Some(p) = up.filter(|p| placed.insert(*p)) {
                    up = doc
                        .parent(p)
                        .filter(|_| !self.base.get(p).is_some_and(holds));
                }
            }
            let heir_of = parent.map_or(0, |p| {
                let o = color_owner[p.index()];
                let same = o != 0 && self.base.get(p).is_some_and(|b| b.color == base.color);
                if same {
                    o
                } else {
                    0
                }
            });
            if heir_of != 0 {
                self.color_heirs.insert(n, NodeId(heir_of - 1));
                // O `<svg>` é rasterizado inteiro: os filhos dele não têm
                // itens próprios.
                if tag != "svg" {
                    color_owner[n.index()] = heir_of;
                }
            }
            let canvas = matches!(tag, "html" | "body");
            let live = self.change_window(n).is_some_and(|(_, b)| b > now);
            let mut vals = self.sampled(n, now);
            let mut from_parent = Vec::new();
            if !handed.is_empty() || vals.iter().any(|v| inherits(v.0)) {
                let list = parent.and_then(|p| handed.get(&p)).into_iter().flatten();
                from_parent.extend(
                    list.filter(|(p, b, _)| {
                        anim::read(*p, base) == *b && !vals.iter().any(|v| v.0 == *p)
                    })
                    .cloned(),
                );
                let own = vals.iter().filter(|v| inherits(v.0));
                let own = own.map(|(p, v)| (*p, anim::read(*p, base), v.clone()));
                let down: Vec<_> = from_parent.iter().cloned().chain(own).collect();
                if !down.is_empty() {
                    handed.insert(n, down);
                }
            }
            // Dentro de um SVG não há camadas nem itens: os valores entram
            // no desenho, e o `<svg>` é marcado para ser redesenhado.
            if inside_svg && !(vals.is_empty() && from_parent.is_empty()) {
                if let Some(s) = ls.get_mut(n) {
                    for (p, _, v) in &from_parent {
                        anim::write(*p, s, v);
                    }
                    vals.drain(..).for_each(|(p, v)| anim::write(p, s, &v));
                }
                wrote.insert(n);
                continue;
            }
            let mut props: Vec<Prop> = vals.iter().map(|v| v.0).collect();
            if let Some(a) = base.animation.as_ref() {
                for (_, _, set) in a.specs() {
                    props.extend(set.props.iter().map(|p| p.prop));
                }
            }
            let hot = self.hot.get(&n).copied().unwrap_or(0);
            let wants_layer = !canvas
                && !inside_svg
                && ((live && props.iter().any(|p| p.is_layer()))
                    || hot & HOT_LAYER != 0
                    || hover_layers.contains(&n));
            // Cores: quem anima cor, quem tem `:hover` e quem transiciona cor.
            let color_trans = base
                .transition
                .as_ref()
                .is_some_and(|t| t.any_for(Prop::is_color));
            let wants_colors = !canvas
                && ((live && props.iter().any(|p| p.is_color()))
                    || hot & HOT_COLOR != 0
                    || self.drawings.contains_key(&n)
                    || sensitive.contains(&n)
                    || hover_colors.contains(&n)
                    || color_trans);
            let wants_shadow = !canvas
                && ((live && props.contains(&Prop::BoxShadow))
                    || hot & HOT_SHADOW != 0
                    || hover_colors.contains(&n)
                    || base
                        .transition
                        .as_ref()
                        .is_some_and(|t| t.any_for(|p| p == Prop::BoxShadow)));
            // Imagens e vídeos: a caixa diz quais estão perto da tela (para
            // decodificar de novo as soltas em segundo plano, mesmo sem JS).
            let needs_anchor = sensitive.contains(&n)
                || matches!(tag, "img" | "video" | "object" | "embed")
                || wants_layer
                || wants_shadow
                || !vals.is_empty()
                || color_trans
                || containers.contains(&n)
                || base.ext().scroll.snap_align != [Snap::None; 2];
            let plain = !needs_anchor
                && !wants_colors
                && !wants_shadow
                && vals.is_empty()
                && from_parent.is_empty();
            if plain && heir_of == 0 {
                continue;
            }
            let Some(s) = ls.get_mut(n) else { continue };
            if heir_of != 0 {
                s.paint_tag = rush_style::TAG_TEXT;
                s.tag_node = heir_of;
            }
            if plain {
                continue;
            }
            let moves_bg =
                live && base.bg_layers.is_some() && props.contains(&Prop::BackgroundPosition);
            // Valores que só o layout aplica (ou animações já paradas):
            // entram direto no estilo. A página não tem itens próprios para
            // remendar, só os ladrilhos do fundo.
            let mut wrote_layout_prop = !from_parent.is_empty();
            for (p, b, v) in &from_parent {
                hand_down(s, *p, b, v);
            }
            for (p, v) in &vals {
                let patched =
                    p.is_patchable() && (!canvas || moves_bg && *p == Prop::BackgroundPosition);
                if !live || !patched {
                    if inherits(*p) {
                        hand_down(s, *p, &anim::read(*p, base), v);
                    } else {
                        anim::write(*p, s, v);
                    }
                    wrote_layout_prop = true;
                }
            }
            if wrote_layout_prop {
                wrote.insert(n);
            }
            if needs_anchor {
                s.anchor = true;
                requested.push(n);
            }
            if wants_layer {
                let turns = live && props.iter().any(|p| p.is_layer() && *p != Prop::Opacity);
                let held = self.state.get(&n).is_some_and(|st| stays(&st.tracks));
                ready_layer(s, turns, held);
                // Um posicionado antes dele, até quem segura os dois.
                let moving = live && props.iter().any(|p| p.is_layer());
                let mut up = parent.filter(|_| !holds(base) && !placed.is_empty());
                while let Some(p) = up {
                    if placed.contains(&p) {
                        self.after_placed.insert(n, moving && !s.anim_stacks);
                        s.anim_waits = !moving && !s.anim_stacks;
                        break;
                    }
                    up = doc
                        .parent(p)
                        .filter(|_| !self.base.get(p).is_some_and(holds));
                }
                self.layer_nodes.insert(n);
            }
            // Fundo que anda (`background-position`, ex. "shimmer"): os
            // ladrilhos são marcados e deslocados no remendo.
            if moves_bg {
                s.tag_node = n.0 + 1;
                s.paint_tag |= rush_style::TAG_BG;
                self.color_nodes.insert((n, Prop::BackgroundPosition));
            }
            if wants_shadow {
                s.tag_node = n.0 + 1;
                s.paint_tag |= rush_style::TAG_BOX;
                self.color_nodes.insert((n, Prop::BoxShadow));
                ready_shadow(s);
            }
            if wants_colors {
                let owner = n.0 + 1;
                s.tag_node = owner;
                s.paint_tag |= rush_style::TAG_BOX;
                if tag == "svg" {
                    // Ícone: a rasterização segue a cor (marca `Svg`).
                    s.paint_tag |= rush_style::TAG_TEXT;
                    self.color_nodes.insert((n, Prop::Color));
                } else if !inside_svg {
                    s.paint_tag |= rush_style::TAG_TEXT;
                    self.color_nodes.insert((n, Prop::Color));
                    // Descendentes que herdam a cor seguem a do elemento.
                    color_owner[n.index()] = owner;
                }
                for p in [Prop::BackgroundColor, Prop::BorderColor] {
                    self.color_nodes.insert((n, p));
                }
            }
        }
        for &n in &parts {
            if self.ready_part(n, now, &mut ls) {
                requested.push(n);
                wrote.insert(part::owner(n));
            }
        }
        let mut asks =
            rush_dom::NodeMap::with_capacity_and_hasher(self.asks.len(), Default::default());
        for &n in nodes.iter().chain(&parts) {
            let Some(s) = ls.get(n) else { continue };
            let flags = s.will_animate as u8
                | (s.anim_contains as u8) << 1
                | (s.anchor as u8) << 2
                | (s.anim_stacks as u8) << 3
                | (s.anim_waits as u8) << 4;
            if s.paint_tag != 0 || flags != 0 {
                asks.insert(n, (s.paint_tag, s.tag_node, flags));
            }
        }
        let mut other: Vec<NodeId> = asks
            .iter()
            .filter(|(n, a)| self.asks.get(n) != Some(a))
            .map(|(n, _)| *n)
            .collect();
        other.extend(self.asks.keys().filter(|n| !asks.contains_key(n)));
        other.extend(wrote.iter().chain(&self.wrote));
        other.iter_mut().for_each(|n| *n = part::owner(*n));
        self.layout_cache.invalidate_nodes(doc, &other);
        self.asks = asks;
        self.wrote = wrote;
        let t_style = t0.elapsed().as_secs_f32() * 1000.0;

        let mut tree = rush_layout::layout_with_cache(
            doc,
            &ls,
            self.width,
            self.height,
            m,
            &page.images,
            Some(&page.frames),
            [0.0, 0.0],
            &self.box_scrolls,
            Some(&mut self.layout_cache),
        );
        let t_after = std::time::Instant::now();
        // Fica o que coube: um pedido além do fim não segue o conteúdo que
        // crescer depois. A caixa escondida (`display: none`) guarda o lugar.
        let base = &self.base;
        self.box_scrolls.retain(|n, _| {
            base.get(*n)
                .map_or(true, |s| s.display == rush_style::Display::None)
        });
        for b in &mut tree.scrolls {
            b.fixed = is_fixed(page, &self.base, b.node);
            if b.scroll != [0.0, 0.0] {
                self.box_scrolls.insert(b.node, b.scroll);
            }
        }
        self.sticky_offsets.clear();
        self.stuck = rush_layout::sticky::Stuck::new(doc, &tree.sticky);
        // Caixas pedidas (anchors) saem da lista de links.
        self.anchors.clear();
        self.parts.clear();
        self.generated.clear();
        let mut links = Vec::with_capacity(tree.links.len());
        for l in std::mem::take(&mut tree.links) {
            match l.node {
                Some(n) if part::split(n).is_some() => {
                    let fixed = is_fixed(page, &self.base, n);
                    let a = self.generated.entry(n).or_insert(Anchor {
                        rect: l.rect,
                        fixed,
                    });
                    a.rect = a.rect.union(&l.rect);
                }
                Some(n) => match self.anchors.get_mut(&n) {
                    // Elemento inline: um retângulo por fragmento de linha.
                    Some(a) => {
                        let first = a.rect;
                        a.rect = a.rect.union(&l.rect);
                        self.parts
                            .entry(n)
                            .or_insert_with(|| vec![first])
                            .push(l.rect);
                    }
                    None => {
                        let fixed = is_fixed(page, &self.base, n);
                        self.anchors.insert(
                            n,
                            Anchor {
                                rect: l.rect,
                                fixed,
                            },
                        );
                    }
                },
                None => links.push(l),
            }
        }
        tree.links = links;
        self.boxless = requested
            .into_iter()
            .filter(|n| self.laid(*n).is_none())
            .collect();

        // Acha as camadas (pelo dono) e os itens marcados na display list.
        self.layers.clear();
        self.colors.clear();
        for (fixed, list) in [(false, &tree.items), (true, &tree.fixed)] {
            // Marcas desta lista, em ordem de índice (o layout já as emite
            // assim).
            let mut tags = tree.tags.iter().filter(|t| t.fixed == fixed).peekable();
            let mut chain: Vec<usize> = Vec::new();
            for (i, it) in list.iter().enumerate() {
                while let Some(t) = tags.next_if(|t| t.index <= i) {
                    if t.index == i {
                        let prop = tag_prop(t.prop);
                        let origin = match it.picture() {
                            DisplayItem::Gradient { rect, .. }
                            | DisplayItem::Image { rect, .. }
                                if prop == Prop::BackgroundPosition =>
                            {
                                self.base.get(t.node).map(|b| BgOrigin {
                                    tile: *rect,
                                    pos: b.bg_position,
                                    repeat: b.bg_repeat,
                                    area: matches!(doc.tag(t.node), Some("html" | "body"))
                                        .then_some([tree.canvas_area.w, tree.canvas_area.h]),
                                })
                            }
                            _ => None,
                        };
                        let svg = match t.prop {
                            TagProp::Svg(e) => self.base.get(e).map(|b| (e, b.color)),
                            _ => None,
                        };
                        let shadow_index = match t.prop {
                            TagProp::BoxShadow(idx) => Some(idx),
                            _ => None,
                        };
                        self.colors.push(ColorSlot {
                            owner: t.node,
                            prop,
                            fixed,
                            index: i,
                            alpha: t.alpha,
                            chain: chain.clone(),
                            origin,
                            svg,
                            shadow_index,
                        });
                    }
                }
                match it {
                    DisplayItem::PushLayer(l) => {
                        if l.owner != 0 && !rush_layout::pins::holds(l.owner) {
                            self.layers.push(LayerSlot {
                                node: NodeId(l.owner - 1),
                                fixed,
                                index: i,
                                chain: chain.clone(),
                                last: Rect::default(),
                                applied: false,
                            });
                        }
                        chain.push(i);
                    }
                    DisplayItem::PopLayer => {
                        chain.pop();
                    }
                    _ => {}
                }
            }
        }
        self.slots_of.clear();
        for (i, s) in self.layers.iter().enumerate() {
            self.slots_of.entry(s.node).or_default()[0].push(i);
        }
        for (i, c) in self.colors.iter().enumerate() {
            self.slots_of.entry(c.owner).or_default()[1].push(i);
        }
        // Camada não encontrada (elemento inline...): fica no caminho lento.
        let found: rush_dom::NodeSet = self.layers.iter().map(|s| s.node).collect();
        // Sem camada: se o elemento é de bloco/atômico, nada dele (nem dos
        // descendentes) foi pintado, pois a camada do dono sempre aparece
        // na cadeia de quem pinta dentro dela.
        for &n in self.layer_nodes.iter().filter(|n| !found.contains(n)) {
            let inline = ls
                .get(n)
                .map_or(true, |s| s.display == rush_style::Display::Inline);
            if !inline {
                self.blank_layers.insert(n);
            }
        }
        self.layer_nodes.retain(|n| found.contains(n));
        let old = std::mem::replace(&mut self.tree, tree);
        self.replaced.get_or_insert(old);
        self.stale = false;

        // Valores de agora em todos os elementos preparados.
        let mut prepared: Vec<NodeId> = self.layer_nodes.iter().copied().collect();
        // As cores de quem não anima nada já saíram certas do layout.
        prepared.extend(
            self.colors
                .iter()
                .map(|c| c.owner)
                .filter(|n| self.state.contains_key(n)),
        );
        prepared.sort_unstable();
        prepared.dedup();
        for n in prepared {
            self.patch_node(doc, n, m, now);
        }
        // Quem não tem camada nem marca teve os valores postos pelo layout.
        let nodes: Vec<NodeId> = self.state.keys().copied().collect();
        for n in nodes {
            let laid = self.layout_values(n, now);
            if let Some(st) = self.state.get_mut(&n) {
                st.patched = now;
                st.dirty = false;
                st.laid = laid;
            }
        }
        let cost = t0.elapsed().as_secs_f32() * 1000.0;
        if damage_debug() {
            let ms = |a: std::time::Instant| a.elapsed().as_secs_f32() * 1000.0;
            eprintln!(
                "[live] layout: preparo {t_style:.1} ms · caixas {:.1} ms · depois {:.1} ms · {} itens",
                cost - t_style - ms(t_after),
                ms(t_after),
                self.tree.items.len()
            );
        }
        self.stats.layouts += 1;
        self.stats.layout_ms = cost - t_style;
        self.stats.style_total_ms += t_style as f64;
        self.stats.layout_total_ms += (cost - t_style) as f64;
        self.stats.layers = self.layers.len();
        self.stats.colors = self.colors.len();
        // Caminho lento: no máximo um layout a cada 2× o custo dele.
        self.slow_at = now + (2.0 * cost as f64).max(16.0);
    }

    /// Prepara em `ls` o pseudo-elemento `n`, que anima: camada e marcas para
    /// remendar o que der, e o resto direto no estilo.
    fn ready_part(&mut self, n: NodeId, now: f64, ls: &mut Styles) -> bool {
        let Some(base) = self.base.get(n) else {
            return false;
        };
        let live = self.change_window(n).is_some_and(|(_, b)| b > now);
        let vals = self.sampled(n, now);
        let mut props: Vec<Prop> = vals.iter().map(|v| v.0).collect();
        for (_, _, set) in base.animation.iter().flat_map(|a| a.specs()) {
            props.extend(set.props.iter().map(|p| p.prop));
        }
        let held = self.state.get(&n).is_some_and(|st| stays(&st.tracks));
        let Some(s) = ls.get_mut(n) else {
            return false;
        };
        for (p, v) in &vals {
            if !live || !p.is_patchable() {
                anim::write(*p, s, v);
            }
        }
        s.anchor = true;
        if !live {
            return true;
        }
        if props.iter().any(|p| p.is_layer()) {
            let turns = props.iter().any(|p| p.is_layer() && *p != Prop::Opacity);
            ready_layer(s, turns, held);
            self.layer_nodes.insert(n);
        }
        if props.contains(&Prop::BoxShadow) {
            s.paint_tag |= rush_style::TAG_BOX;
            ready_shadow(s);
            self.color_nodes.insert((n, Prop::BoxShadow));
        }
        if props.contains(&Prop::BackgroundPosition) {
            s.paint_tag |= rush_style::TAG_BG;
            self.color_nodes.insert((n, Prop::BackgroundPosition));
        }
        if props.iter().any(|p| p.is_color()) {
            s.paint_tag |= rush_style::TAG_BOX | rush_style::TAG_TEXT;
            for p in [Prop::Color, Prop::BackgroundColor, Prop::BorderColor] {
                self.color_nodes.insert((n, p));
            }
        }
        if s.paint_tag != 0 {
            s.tag_node = n.0 + 1;
        }
        true
    }

    // ----------------------------------------------------------- remendos

    /// Os estilos com os valores de `now` em quem anima dentro de `svg`.
    fn drawing_styles(&self, svg: NodeId, now: f64) -> Styles {
        let mut out = self.base.clone();
        for &n in self.drawings.get(&svg).into_iter().flatten() {
            if let (Some(s), Some(v)) = (out.get_mut(n), self.shown(n, now)) {
                *s = (*v).clone();
            }
        }
        out
    }

    /// Desenha de novo o `<svg>` com algo animado dentro.
    fn redraw(
        &mut self,
        doc: &Document,
        svg: NodeId,
        m: &dyn TextMeasurer,
        now: f64,
        up: &mut Update,
    ) {
        for n in self.drawings.get(&svg).cloned().unwrap_or_default() {
            if let Some(st) = self.state.get_mut(&n) {
                st.patched = now;
                st.dirty = false;
            }
        }
        let styles = self.drawing_styles(svg, now);
        self.stats.patches += 1;
        let slots: Vec<ColorSlot> = self
            .colors
            .iter()
            .filter(|s| s.svg.is_some_and(|(e, _)| e == svg))
            .cloned()
            .collect();
        for slot in slots {
            let list = if slot.fixed {
                &mut self.tree.fixed
            } else {
                &mut self.tree.items
            };
            let color = slot.svg.map_or(Color::BLACK, |s| s.1);
            let Some(DisplayItem::Image { image, rect, .. }) = list.get_mut(slot.index) else {
                continue;
            };
            let (w, h) = (image.width, image.height);
            *image = Arc::new(rush_layout::raster_svg(
                doc,
                &styles,
                svg,
                w,
                h,
                Some((rect.w, rect.h)),
                color,
                Some(m),
            ));
            let b = map_chain(list, &slot.chain, list[slot.index].bounds());
            let out = if slot.fixed {
                &mut up.fixed
            } else {
                &mut up.page
            };
            out.push(b);
        }
    }

    /// Aplica os valores de `now` de `n` na display list e devolve as áreas
    /// mudadas.
    fn patch_node(&mut self, doc: &Document, n: NodeId, m: &dyn TextMeasurer, now: f64) -> Update {
        let mut up = Update::default();
        if let Some(st) = self.state.get_mut(&n) {
            st.patched = now;
            st.dirty = false;
        }
        let shown = self.shown(n, now);
        let Some(shown) = shown else {
            return up;
        };
        self.stats.patches += 1;
        // Ainda vai mudar: a pintura pode guardar o conteúdo da camada.
        // Camadas que o JS anima (framer-motion...) também: o próximo
        // quadro do script não tem hora marcada, mas costuma vir.
        let moving = self.change_window(n).is_some_and(|(_, b)| b > now)
            || self.hot.get(&n).is_some_and(|h| h & HOT_LAYER != 0);
        let [layers, colors] = self.slots_of.get(&n).cloned().unwrap_or_default();
        // Camadas.
        for si in layers {
            let slot = self.layers[si].clone();
            let bounds = match list_of(&self.tree, slot.fixed).get(slot.index) {
                Some(DisplayItem::PushLayer(l)) => l.bounds,
                _ => Rect::default(),
            };
            let own = self.own_transform(n, &bounds, now);
            let held = |b: &rush_layout::StickyBox| b.node == n && b.fixed == slot.fixed;
            let offset = self.sticky_offsets.get(&n).copied();
            let transform = match offset.filter(|_| self.tree.sticky.iter().any(held)) {
                Some((x, y)) if x != 0.0 || y != 0.0 => {
                    let t = Affine::translate(x, y);
                    Some(own.map_or(t, |m| t.then(&m)))
                }
                _ => own,
            };
            let list = if slot.fixed {
                &mut self.tree.fixed
            } else {
                &mut self.tree.items
            };
            let before = outer_in_list(list, slot.index, &slot.chain);
            let content_alpha = content_max_alpha(list, slot.index);
            if let Some(DisplayItem::PushLayer(l)) = list.get_mut(slot.index) {
                // Parou de mudar: a pintura volta ao caminho exato (sem o
                // bitmap guardado), então repinta mesmo sem movimento.
                let settled = l.live && !moving;
                l.live = moving;
                let opacity = shown.opacity.clamp(0.0, 1.0);
                let filters = shown
                    .filter
                    .as_deref()
                    .map(<[_]>::to_vec)
                    .unwrap_or_default();
                // Mudança invisível (menos de meio nível de alfa e de um
                // terço de px nos cantos): não repinta. Animações lentas
                // (ex. Ken Burns de 14 s) pintam só quando algo se move.
                let still =
                    l.filters == filters && moved(&l.transform, &transform, &l.bounds) < 0.33;
                let d_alpha = (l.opacity - opacity).abs() * 255.0;
                // Só a opacidade mudou: o que importa é o quanto os pixels
                // mudam, e um brilho de alfa 0,16 "respirando" muda 6×
                // menos que a própria opacidade.
                let unseen = slot.applied
                    && !settled
                    && still
                    && (d_alpha < 0.5 || d_alpha * content_alpha < 0.5);
                if unseen {
                    continue;
                }
                l.opacity = opacity;
                l.filters = filters;
                l.transform = transform;
            }
            grow_chain(list, slot.index, &slot.chain);
            let after = outer_in_list(list, slot.index, &slot.chain);
            self.layers[si].last = after;
            self.layers[si].applied = true;
            let out = if slot.fixed {
                &mut up.fixed
            } else {
                &mut up.page
            };
            if damage_debug() {
                let el = part::owner(n);
                let class = doc.element(el).and_then(|e| e.attr("class")).unwrap_or("");
                eprintln!(
                    "[live] remendo <{} class=\"{}\"> filtros {} {:?}",
                    doc.tag(el).unwrap_or("?"),
                    &class[..class.len().min(80)],
                    slot_filters_len(list_of(&self.tree, slot.fixed), slot.index),
                    before.union(&after)
                );
            }
            out.push(before.union(&after));
        }
        // Cores: itens do próprio elemento e dos que herdam dele.
        for ci in colors {
            let slot = self.colors[ci].clone();
            let fade = |v: Color| v.with_alpha((v.a as f32 * slot.alpha).round() as u8);
            let sides = shown.border_colors().map(fade);
            let v = match slot.prop {
                Prop::Color => fade(shown.color),
                Prop::BackgroundColor => fade(shown.background),
                _ => sides[0],
            };
            let styled = slot
                .svg
                .filter(|(e, _)| self.drawings.contains_key(e))
                .map(|(e, _)| self.drawing_styles(e, now));
            let list = if slot.fixed {
                &mut self.tree.fixed
            } else {
                &mut self.tree.items
            };
            let Some(it) = list.get_mut(slot.index) else {
                continue;
            };
            let before = it.bounds();
            let mut changed = false;
            if let Some(o) = slot.origin {
                // Ladrilho de fundo: desloca pela diferença de posição (em
                // eixos repetidos, módulo o ladrilho).
                if let DisplayItem::Gradient { rect, clip, .. }
                | DisplayItem::Image { rect, clip, .. } = it.picture_mut()
                {
                    let shift = |axis: usize, size: f32, tile: f32| {
                        let p = shown.bg_position[axis];
                        let d = p.offset(size, tile) - o.pos[axis].offset(size, tile);
                        if o.repeat[axis] && tile > 0.0 {
                            d.rem_euclid(tile)
                        } else {
                            d
                        }
                    };
                    let [w, h] = o.area.unwrap_or([clip.w, clip.h]);
                    let (dx, dy) = (shift(0, w, o.tile.w), shift(1, h, o.tile.h));
                    let next = o.tile.translate(dx, dy);
                    changed = *rect != next;
                    *rect = next;
                }
                if changed {
                    let b = it.bounds().union(&before);
                    let b = map_chain(list, &slot.chain, b);
                    let out = if slot.fixed {
                        &mut up.fixed
                    } else {
                        &mut up.page
                    };
                    out.push(b);
                }
                continue;
            }
            if let (Some((svg, drawn)), DisplayItem::Image { image, rect, .. }) =
                (slot.svg, &mut *it)
            {
                // Ícone: rasteriza de novo no mesmo tamanho com a cor nova.
                let c = shown.color;
                if c != drawn {
                    let zoom = self.base.get(svg).map_or(1.0, |s| s.zoom());
                    *image = Arc::new(rush_layout::raster_svg(
                        doc,
                        styled.as_ref().unwrap_or(&self.base),
                        svg,
                        image.width,
                        image.height,
                        Some((rect.w / zoom, rect.h / zoom)),
                        c,
                        Some(m),
                    ));
                    self.colors[ci].svg = Some((svg, c));
                    let list = if slot.fixed {
                        &self.tree.fixed
                    } else {
                        &self.tree.items
                    };
                    let b = map_chain(list, &slot.chain, list[slot.index].bounds());
                    let out = if slot.fixed {
                        &mut up.fixed
                    } else {
                        &mut up.page
                    };
                    out.push(b);
                }
                continue;
            }
            if let (Some(idx), DisplayItem::BoxShadow { shadow, .. }) =
                (slot.shadow_index, &mut *it)
            {
                let next_sh = match shown.box_shadow.as_deref().and_then(|l| l.get(idx)) {
                    Some(&sh) => rush_gfx::Shadow {
                        color: fade(sh.color),
                        ..sh
                    },
                    None => rush_gfx::Shadow {
                        color: Color::TRANSPARENT,
                        ..*shadow
                    },
                };
                if *shadow != next_sh {
                    *shadow = next_sh;
                    let b = it.bounds().union(&before);
                    let b = map_chain(list, &slot.chain, b);
                    let out = if slot.fixed {
                        &mut up.fixed
                    } else {
                        &mut up.page
                    };
                    out.push(b);
                }
                continue;
            }
            match it {
                DisplayItem::Rect { color, .. }
                | DisplayItem::RoundRect { color, .. }
                | DisplayItem::RoundBorder { color, .. }
                | DisplayItem::Text { color, .. } => {
                    changed = *color != v;
                    *color = v;
                }
                DisplayItem::Border { colors, .. } => {
                    // Um traço pontilhado de `text-decoration` segue `color`.
                    let next = match slot.prop {
                        Prop::Color => [v; 4],
                        _ => sides,
                    };
                    changed = *colors != next;
                    *colors = next;
                }
                _ => {}
            }
            if changed {
                let b = map_chain(list, &slot.chain, list[slot.index].bounds());
                let out = if slot.fixed {
                    &mut up.fixed
                } else {
                    &mut up.page
                };
                out.push(b);
            }
        }
        // Descendentes que herdavam a cor mas agora têm cor própria (o
        // elemento mudou de cor e eles não): voltam à cor deles.
        self.fix_inherited(n, &shown, &mut up);
        up
    }

    /// Itens de descendentes marcados com a cor de `n` cuja cor-base não é
    /// mais a de `n`.
    fn fix_inherited(&mut self, _n: NodeId, _shown: &ComputedStyle, _up: &mut Update) {
        // As cores dos descendentes são lidas de `shown` do dono; quando a
        // cascata muda a cor de um descendente de forma diferente da do
        // dono, `can_patch` já pediu layout (o descendente não tem faixa).
    }
}

/// Valor exibido de `p` segundo as faixas de um elemento (`None` = base).
/// `RUSH_LIVE_DEBUG=1`: explica no stderr por que um restilo refez o layout.
/// Maior alfa que o conteúdo da camada aberta em `list[start]` pode ter
/// (0..1), para saber se uma mudança de opacidade aparece. Na dúvida
/// (imagens, filtros, máscaras, listas grandes), 1.
fn content_max_alpha(list: &[DisplayItem], start: usize) -> f32 {
    let mut depth = 0usize;
    let mut best = 0.0f32;
    for it in list.iter().skip(start + 1).take(4096) {
        let a = match it.picture() {
            DisplayItem::Rect { color, .. }
            | DisplayItem::RoundRect { color, .. }
            | DisplayItem::RoundBorder { color, .. }
            | DisplayItem::Text { color, .. } => color.a as f32 / 255.0,
            DisplayItem::Border { colors, .. } => {
                colors.iter().map(|c| c.a).max().unwrap_or(0) as f32 / 255.0
            }
            DisplayItem::Gradient {
                gradient, alpha, ..
            } => {
                let m = gradient.stops.iter().map(|s| s.0.a).max().unwrap_or(0);
                m as f32 / 255.0 * alpha
            }
            DisplayItem::Image { .. } | DisplayItem::Frame { .. } | DisplayItem::Tiles(_) => {
                return 1.0
            }
            DisplayItem::BoxShadow { shadow, .. } => shadow.color.a as f32 / 255.0,
            DisplayItem::Clip(_) => 0.0,
            DisplayItem::PushLayer(l) => {
                if !l.filters.is_empty() || l.mask.is_some() || !l.backdrop.is_empty() {
                    return 1.0;
                }
                depth += 1;
                0.0
            }
            DisplayItem::PopLayer => {
                if depth == 0 {
                    return best;
                }
                depth -= 1;
                0.0
            }
        };
        best = best.max(a);
        if best >= 1.0 {
            return 1.0;
        }
    }
    1.0
}

/// `RUSH_PROFILE_DAMAGE`: cada remendo de camada (elemento e área) no stderr.
fn damage_debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_PROFILE_DAMAGE").is_some())
}

fn list_of(tree: &LayoutTree, fixed: bool) -> &[DisplayItem] {
    if fixed {
        &tree.fixed
    } else {
        &tree.items
    }
}

fn slot_filters_len(list: &[DisplayItem], i: usize) -> usize {
    match list.get(i) {
        Some(DisplayItem::PushLayer(l)) => l.filters.len() + l.backdrop.len(),
        _ => 0,
    }
}

fn debug_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_LIVE_DEBUG").is_some_and(|v| v != "0"))
}

/// Campos que diferem entre dois estilos (pela forma de depuração), para
/// diagnóstico.
fn style_diff(a: &ComputedStyle, b: &ComputedStyle) -> String {
    let (da, db) = (format!("{a:?}"), format!("{b:?}"));
    // Campos de nível 0: separa nas vírgulas fora de parênteses/chaves.
    fn fields(s: &str) -> Vec<&str> {
        let body = s
            .find('{')
            .map_or(s, |i| &s[i + 1..s.len().saturating_sub(1)]);
        let mut out = Vec::new();
        let (mut depth, mut start) = (0i32, 0usize);
        for (i, c) in body.char_indices() {
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(body[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        out.push(body[start..].trim());
        out
    }
    let (fa, fb) = (fields(&da), fields(&db));
    let mut out = Vec::new();
    for (x, y) in fa.iter().zip(&fb) {
        if x != y {
            let short = |s: &str| s.chars().take(160).collect::<String>();
            out.push(format!("{} → {}", short(x), short(y)));
        }
    }
    out.join(" · ")
}

/// Quanto os cantos de `r` andam (px CSS) trocando a transformação `a` por `b`.
fn moved(a: &Option<Affine>, b: &Option<Affine>, r: &Rect) -> f32 {
    let id = Affine::new(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    let (a, b) = (a.as_ref().unwrap_or(&id), b.as_ref().unwrap_or(&id));
    [
        (r.x, r.y),
        (r.right(), r.y),
        (r.x, r.bottom()),
        (r.right(), r.bottom()),
    ]
    .iter()
    .map(|&(x, y)| {
        let (ax, ay) = a.apply(x, y);
        let (bx, by) = b.apply(x, y);
        (ax - bx).abs().max((ay - by).abs())
    })
    .fold(0.0, f32::max)
}

/// Camada própria para `s`; opacidade e matriz entram no remendo. `turns`:
/// algo a move agora; `held`: por tempo indeterminado.
fn ready_layer(s: &mut ComputedStyle, turns: bool, held: bool) {
    s.will_animate = true;
    s.anim_contains = s.contains_fixed() || turns;
    s.anim_stacks = faded_or_moved(s) || held;
    s.opacity = 1.0;
    s.transform = None;
    s.translate = [rush_style::Len::Px(0.0); 2];
    s.scale = [1.0; 2];
    s.rotate = 0.0;
}

/// Uma sombra para remendar, se `s` não tem.
fn ready_shadow(s: &mut ComputedStyle) {
    if s.box_shadow.is_none() {
        s.box_shadow = Some(Arc::from([rush_gfx::Shadow {
            x: 0.0,
            y: 0.0,
            blur: 0.0,
            spread: 0.0,
            color: Color::TRANSPARENT,
            inset: false,
        }]));
    }
}

/// A animação tem opacidade, transformação ou filtro em vigor sem hora para
/// acabar (as passageiras não valem outro layout só para a volta)?
fn stays(t: &Tracks) -> bool {
    let held = |s: &AnimationSpec| {
        s.end().is_infinite() || matches!(s.fill, FillMode::Forwards | FillMode::Both)
    };
    let css = t.anims.iter().filter(|r| !r.cancelled && held(&r.spec));
    let scripts = t.scripts.iter().filter(|s| held(&s.spec));
    css.flat_map(|r| r.set.props.iter().map(|p| p.prop))
        .chain(scripts.flat_map(|s| s.props.iter().map(|p| p.0)))
        .any(Prop::is_layer)
}

/// Opacidade, transformação ou filtro em vigor: contexto de empilhamento.
fn faded_or_moved(s: &ComputedStyle) -> bool {
    s.opacity < 1.0 || s.has_transform() || s.has_filter()
}

/// O elemento está dentro de um `<svg>` (pintado como imagem)?
/// Zera o que o remendo aplica sem layout (camada, cores, posição do
/// fundo, animações), para comparar o resto de dois estilos.
/// Bits de [`Live::hot`].
const HOT_LAYER: u8 = 1;
const HOT_COLOR: u8 = 2;
const HOT_SHADOW: u8 = 4;
/// Teto de elementos promovidos pelo JS (cada um custa uma camada).
const MAX_HOT: usize = 512;

/// O JS mudou em `n` só propriedades remendáveis (opacidade,
/// transformação, filtro, cores, sombra): marca em `hot` para o próximo
/// layout preparar camada/cores, e os quadros seguintes não pedirem layout.
fn mark_hot(
    hot: &mut rush_dom::NodeMap<u8>,
    page: &Page,
    n: NodeId,
    old: &ComputedStyle,
    cur: &ComputedStyle,
) {
    let mut bits = paint_only_change(old, cur);
    if bits == 0 || matches!(page.doc.tag(n), Some("html" | "body")) {
        return;
    }
    if inside_svg(page, n) {
        bits &= !HOT_LAYER;
    }
    if bits == 0 || (!hot.contains_key(&n) && hot.len() >= MAX_HOT) {
        return;
    }
    *hot.entry(n).or_insert(0) |= bits;
}

/// O que mudou entre `old` e `cur`, se só mudou o que dá para remendar
/// (bits `HOT_*`); `0` se mudou outra coisa (ou nada).
fn paint_only_change(old: &ComputedStyle, cur: &ComputedStyle) -> u8 {
    let (mut a, mut b) = (old.clone(), cur.clone());
    normalize_patchable(&mut a);
    normalize_patchable(&mut b);
    if a != b {
        return 0;
    }
    let mut bits = 0;
    if old.opacity != cur.opacity
        || old.transform != cur.transform
        || old.translate != cur.translate
        || old.scale != cur.scale
        || old.rotate != cur.rotate
        || old.filter != cur.filter
    {
        bits |= HOT_LAYER;
    }
    if old.color != cur.color
        || old.background != cur.background
        || old.border_color != cur.border_color
    {
        bits |= HOT_COLOR;
    }
    if old.box_shadow != cur.box_shadow {
        bits |= HOT_SHADOW;
    }
    bits
}

/// `p` leva a caixa para outro lugar sem layout?
fn turns(p: Prop) -> bool {
    matches!(
        p,
        Prop::Transform | Prop::Translate | Prop::Scale | Prop::Rotate
    )
}

/// A troca de `old` por `cur` pode mudar a caixa de alguém? Cores, sombras
/// e opacidade não mudam; transformação muda (o retângulo medido a inclui).
pub fn moves_boxes(old: &ComputedStyle, cur: &ComputedStyle) -> bool {
    if old.transform != cur.transform
        || old.translate != cur.translate
        || old.scale != cur.scale
        || old.rotate != cur.rotate
        || old.contains_fixed() != cur.contains_fixed()
    {
        return true;
    }
    let (mut a, mut b) = (old.clone(), cur.clone());
    normalize_patchable(&mut a);
    normalize_patchable(&mut b);
    a != b
}

fn normalize_patchable(s: &mut ComputedStyle) {
    s.opacity = 1.0;
    s.transform = None;
    s.translate = [rush_style::Len::Px(0.0); 2];
    s.scale = [1.0; 2];
    s.rotate = 0.0;
    s.filter = None;
    s.color = Color::BLACK;
    s.background = Color::TRANSPARENT;
    s.bg_position = Default::default();
    s.border_color = [None; 4];
    s.box_shadow = None;
    s.animation = None;
    s.transition = None;
}

/// `n` está dentro de um `<svg>` (sem contar o próprio `<svg>`)?
/// Alguma borda visível (largura e estilo)?
fn has_border(s: &ComputedStyle) -> bool {
    (0..4).any(|i| s.border_width[i] > 0.0 && s.border_style[i].on())
}

/// O layout lê este atributo direto do elemento (não pelo estilo)?
pub fn laid_out(doc: &Document, node: NodeId, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let svg = doc.tag(node) == Some("svg") || svg_root(doc, node).is_some();
    if svg && !matches!(&*name, "class" | "style" | "id") {
        return !name.starts_with("data-") && !name.starts_with("aria-");
    }
    matches!(
        &*name,
        "value"
            | "placeholder"
            | "checked"
            | "selected"
            | "type"
            | "label"
            | "min"
            | "max"
            | "size"
            | "rows"
            | "cols"
            | "multiple"
            | "src"
            | "srcset"
            | "sizes"
            | "srcdoc"
            | "alt"
            | "poster"
            | "controls"
            | "width"
            | "height"
            | "colspan"
            | "rowspan"
            | "span"
            | "start"
            | "reversed"
            | "href"
            | "target"
            | "download"
    )
}

fn inside_svg(page: &Page, n: NodeId) -> bool {
    svg_root(&page.doc, n).is_some()
}

/// Põe em `s` e nos pseudo-elementos que herdam dele o valor animado de `p`,
/// que sem a animação vale `base`.
fn hand_down(s: &mut ComputedStyle, p: Prop, base: &AnimValue, v: &AnimValue) {
    anim::write(p, s, v);
    let follows = |q: &Option<ComputedStyle>| q.as_ref().is_some_and(|q| anim::read(p, q) == *base);
    let Some(ps) = s.pseudo.as_mut() else { return };
    if !(follows(&ps.before) || follows(&ps.after) || follows(&ps.marker)) {
        return;
    }
    let ps = Arc::make_mut(ps);
    for q in [&mut ps.before, &mut ps.after, &mut ps.marker] {
        if let Some(q) = q.as_mut().filter(|q| anim::read(p, q) == *base) {
            anim::write(p, q, v);
        }
    }
}

/// Os filhos seguem o valor animado de `p` só com um layout? (A cor tem
/// remendo próprio: `color_heirs`.)
fn inherits(p: Prop) -> bool {
    p != Prop::Color && anim::inherits(p)
}

/// O `<svg>` mais externo que contém `n` (sem contar o próprio `n`).
fn svg_root(doc: &Document, n: NodeId) -> Option<NodeId> {
    let mut found = None;
    let mut cur = doc.parent(n);
    while let Some(p) = cur {
        if doc.tag(p) == Some("svg") {
            found = Some(p);
        }
        cur = doc.parent(p);
    }
    found
}

/// O elemento fica preso à janela (`fixed` sem ancestral transformado)?
fn is_fixed(page: &Page, st: &Styles, n: NodeId) -> bool {
    let mut cur = Some(part::owner(n));
    let mut fixed = cur != Some(n) && st.get(n).is_some_and(|s| s.position == Position::Fixed);
    while let Some(c) = cur {
        if let Some(s) = st.get(c) {
            if fixed && s.contains_fixed() {
                return false;
            }
            if s.position == Position::Fixed {
                fixed = true;
            }
        }
        cur = page.doc.parent(c);
    }
    fixed
}

/// Leva `r` (no espaço local da camada mais interna de `chain`) até o
/// espaço da lista, pelas transformações das camadas.
fn map_chain(list: &[DisplayItem], chain: &[usize], mut r: Rect) -> Rect {
    for &i in chain.iter().rev() {
        if let Some(DisplayItem::PushLayer(l)) = list.get(i) {
            if let Some(t) = &l.transform {
                r = t.map_rect(&r.outset(l.filter_margin()));
            } else {
                r = r.outset(l.filter_margin());
            }
        }
    }
    r
}

/// Área que a camada em `index` pinta, no espaço da lista.
fn outer_in_list(list: &[DisplayItem], index: usize, chain: &[usize]) -> Rect {
    match list.get(index) {
        Some(DisplayItem::PushLayer(l)) => map_chain(list, chain, l.outer_bounds()),
        _ => Rect::default(),
    }
}

/// Onde está a camada de `owner` e as que a contêm.
fn find_layer(list: &[DisplayItem], owner: u32) -> Option<(usize, Vec<usize>)> {
    let mut chain = Vec::new();
    for (i, it) in list.iter().enumerate() {
        match it {
            DisplayItem::PushLayer(l) if l.owner == owner => return Some((i, chain)),
            DisplayItem::PushLayer(_) => chain.push(i),
            DisplayItem::PopLayer => {
                chain.pop();
            }
            _ => {}
        }
    }
    None
}

/// Garante que as camadas ancestrais cubram a camada em `index` depois de
/// ela mudar de transformação (o buffer delas é do tamanho dos limites).
/// `r` inteiro dentro de `outer`?
fn holds(outer: &Rect, r: &Rect) -> bool {
    r.x >= outer.x && r.y >= outer.y && r.right() <= outer.right() && r.bottom() <= outer.bottom()
}

fn grow_chain(list: &mut [DisplayItem], index: usize, chain: &[usize]) {
    let mut child = match list.get(index) {
        Some(DisplayItem::PushLayer(l)) => l.outer_bounds(),
        _ => return,
    };
    for &i in chain.iter().rev() {
        if let Some(DisplayItem::PushLayer(l)) = list.get_mut(i) {
            l.bounds = l.bounds.union(&child);
            child = l.outer_bounds();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Resource, ResourceLoader};
    use rush_gfx::FontSpec;

    struct NoLoader;
    impl ResourceLoader for NoLoader {
        fn fetch(&self, url: &str) -> Result<Resource, String> {
            Err(format!("sem rede: {url}"))
        }
        fn resolve(&self, _: &str, h: &str) -> Option<String> {
            Some(h.into())
        }
    }

    /// Medidor de texto fixo: meio corpo por caractere.
    struct Mono;
    impl TextMeasurer for Mono {
        fn advance(&self, text: &str, font: &FontSpec) -> f32 {
            text.chars().count() as f32 * font.size * 0.5
        }
        fn line_metrics(&self, font: &FontSpec) -> rush_gfx::LineMetrics {
            rush_gfx::LineMetrics {
                ascent: font.size * 0.8,
                descent: font.size * 0.2,
                line_gap: 0.0,
            }
        }
    }

    fn page(html: &str) -> Page {
        Page::from_html("about:test", html, &NoLoader)
    }

    /// Rolagem da caixa depois de um toque de `dy` e da espera.
    fn snapped(kind: &str, dy: f32) -> f32 {
        let p = page(&format!(
            "<style>body{{margin:0}} #s{{height:100px;overflow:auto;{kind}}} \
             p{{margin:0;height:80px;scroll-snap-align:start}}</style>\
             <div id=s><p>a</p><p>b</p><p>c</p><p>d</p></div>"
        ));
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        assert!(l.scroll_box_at(&p.doc, (10.0, 10.0), (0.0, 0.0), (0.0, dy)));
        l.frame(&p, 0.0, view, &Mono);
        assert_eq!(l.tree.scrolls[0].scroll[1], dy, "segue o dedo primeiro");
        l.frame(&p, 100.0, view, &Mono);
        l.frame(&p, 400.0, view, &Mono);
        assert_eq!(l.next_frame(500.0, view), None, "ocioso");
        l.tree.scrolls[0].scroll[1]
    }

    #[test]
    fn scroll_snap_settles_on_the_next_point() {
        assert_eq!(snapped("", 30.0), 30.0);
        assert_eq!(snapped("scroll-snap-type:y mandatory", 30.0), 80.0);
        assert_eq!(snapped("scroll-snap-type:y mandatory", 90.0), 160.0);
        assert_eq!(snapped("scroll-snap-type:y proximity", 40.0), 40.0);
        assert_eq!(snapped("scroll-snap-type:y proximity", 60.0), 80.0);
        let pad = "scroll-snap-type:y mandatory;scroll-padding:10px";
        assert_eq!(snapped(pad, 30.0), 70.0);
    }

    fn find_layer(l: &Live, n: NodeId) -> Option<rush_gfx::Layer> {
        let s = l.layers.iter().find(|s| s.node == n)?;
        match &l.tree.items[s.index] {
            DisplayItem::PushLayer(x) => Some((**x).clone()),
            _ => None,
        }
    }

    fn el(p: &Page, id: &str) -> NodeId {
        p.doc
            .descendants(NodeId::ROOT)
            .find(|&n| p.doc.element(n).and_then(|e| e.id()) == Some(id))
            .unwrap()
    }

    #[test]
    fn opacity_animation_patches_layer_without_layout() {
        let p = page(
            "<style>@keyframes f { from { opacity: 0 } to { opacity: 1 } }\
             #a { width: 100px; height: 50px; background: red; animation: f 1s linear }</style>\
             <div id=a></div><p>texto</p>",
        );
        let a = el(&p, "a");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        assert_eq!(l.stats.layouts, 1);
        let layer = find_layer(&l, a).expect("camada do elemento animado");
        assert_eq!(layer.opacity, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        assert_eq!(l.next_frame(0.0, view), Some(0.0));
        let up = l.frame(&p, 250.0, view, &Mono);
        assert!(!up.full && !up.page.is_empty(), "{up:?}");
        assert_eq!(l.stats.layouts, 1, "sem layout por quadro");
        assert!((find_layer(&l, a).unwrap().opacity - 0.25).abs() < 1e-4);
        // Terminou (fill none): volta ao valor base e para de pedir quadros.
        l.frame(&p, 1200.0, view, &Mono);
        assert_eq!(find_layer(&l, a).unwrap().opacity, 1.0);
        assert_eq!(l.next_frame(1300.0, view), None);
    }

    #[test]
    fn background_position_animation_moves_tiles_without_layout() {
        // "Shimmer": degradê de 800px sem repetição andando de -400px a 400px.
        let p = page(
            "<style>@keyframes s { from { background-position: -400px 0 } to { background-position: 400px 0 } }             #s { width: 300px; height: 20px; border-radius: 6px; background: linear-gradient(90deg, red, blue);             background-size: 800px 100%; background-repeat: no-repeat; animation: s 1s linear infinite }             #g { width: 100px; height: 40px; background: linear-gradient(red, blue);             background-size: 30px 30px; animation: s 1s linear infinite }</style>             <div id=s></div><div id=g></div>",
        );
        let (sh, g) = (el(&p, "s"), el(&p, "g"));
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let tiles = |l: &Live, n: NodeId| -> Vec<Rect> {
            l.colors
                .iter()
                .filter(|c| c.owner == n && c.prop == Prop::BackgroundPosition)
                .filter_map(|c| match &l.tree.items[c.index] {
                    DisplayItem::Gradient { rect, .. } => Some(*rect),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(tiles(&l, sh).len(), 1, "ladrilho do shimmer marcado");
        let up = l.frame(&p, 250.0, view, &Mono);
        assert!(!up.full && !up.page.is_empty(), "{up:?}");
        assert_eq!(l.stats.layouts, 1, "sem layout por quadro");
        // -400 + 0.25 × 800 = -200px.
        let (t, bx) = (tiles(&l, sh)[0], l.anchors[&sh].rect);
        assert!(
            (t.x - bx.x + 200.0).abs() < 1e-3 && t.w == 800.0,
            "{t:?} {bx:?}"
        );
        // Repetido: os ladrilhos cobrem a caixa em qualquer deslocamento.
        for now in [250.0, 520.0, 777.0] {
            l.frame(&p, now, view, &Mono);
            let ts = tiles(&l, g);
            let bx = l.anchors[&g].rect;
            let covered = |x: f32, y: f32| ts.iter().any(|r| r.contains(x, y));
            for (x, y) in [
                (bx.x + 0.5, bx.y + 0.5),
                (bx.right() - 0.5, bx.bottom() - 0.5),
            ] {
                assert!(covered(x, y), "buraco em ({x}, {y}) em {now} ms: {ts:?}");
            }
        }
        assert_eq!(l.stats.layouts, 1);
    }

    #[test]
    fn containers_settle_before_the_first_frame() {
        // Sem `@container`, com `cqi` direto, em `var()` e no `style`; e um
        // contêiner cujo tamanho depende de outro.
        let html = "<style>body { margin: 0 } .c { container-type: inline-size; width: 100px }
             .c i { display: block; width: 50cqi; height: 20px; background: red }
             #d { container-type: inline-size; width: 50cqw }</style>
             <div class=c><i id=a></i></div>
             <div class=c style='--w: 50cqi'><i id=b style='width: var(--w)'></i></div>
             <div class=c><div id=d><b id=e style='display: block; width: 50cqw; height: 1px; background: blue'></b></div></div>";
        let p = page(html);
        let mut l = Live::new_with_boxes(&p, 800.0, 600.0, &Mono, 0.0, true);
        let w = |l: &Live, id: &str| l.anchors[&el(&p, id)].rect.w;
        assert_eq!((w(&l, "a"), w(&l, "b")), (50.0, 50.0));
        assert_eq!((w(&l, "d"), w(&l, "e")), (50.0, 25.0));
        l.resize(&p, 400.0, 600.0, &Mono, 0.0);
        assert_eq!((w(&l, "d"), w(&l, "e")), (50.0, 25.0));
    }

    #[test]
    fn scrolling_looks_only_at_who_can_show_a_picture() {
        let mut html =
            String::from("<style>.on{background:url(b)}</style><img src=a id=i width=9 height=9>");
        html.push_str(&"<p>texto</p>".repeat(500));
        let mut p = page(&(html + "<p id=f>fundo</p>"));
        let mut l = Live::new_with_boxes(&p, 400.0, 300.0, &Mono, 0.0, true);
        let (i, f) = (el(&p, "i"), el(&p, "f"));
        assert_eq!(l.image_nodes(&p), [i]);
        // Uma classe que traz uma figura, sem layout nenhum no meio.
        let from = p.doc.journal_pos();
        p.doc.set_attr(f, "class", "on");
        let ch = p.doc.changes_since(from).unwrap().to_vec();
        l.apply_changes(&p, &ch);
        l.frame(&p, 1.0, Rect::new(0.0, 0.0, 400.0, 300.0), &Mono);
        let nodes = l.image_nodes(&p);
        assert_eq!(nodes, [i, f]);
        let all = Rect::new(0.0, 0.0, 400.0, 1e6);
        let place = |_: NodeId, r: Rect| r;
        let keys = p.viewport_image_keys(nodes, l.styles(), l.anchors(), &place, all, (0.0, 1e6));
        assert_eq!(keys, ["a", "b"]);
    }

    #[test]
    fn page_background_animates() {
        // O degradê que passeia pela tela: só os ladrilhos se movem.
        let p = page(
            "<style>@keyframes g { from { background-position: 0 0 } to { background-position: 100% 0 } }\
             body { margin: 0; height: 300px; background: linear-gradient(90deg, red, blue) no-repeat;\
             background-size: 400% 100%; animation: g 1s linear }</style>",
        );
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let up = l.frame(&p, 500.0, view, &Mono);
        assert!(!up.full && !up.page.is_empty(), "{up:?}");
        let tile = l.tree.items.iter().find_map(|i| match i {
            DisplayItem::Gradient { rect, .. } => Some(*rect),
            _ => None,
        });
        assert_eq!(tile, Some(Rect::new(-600.0, 0.0, 1600.0, 300.0)));
        // A cor da tela também anda.
        let p = page(
            "<style>@keyframes c { from { background-color: #000 } to { background-color: #fff } }\
             body { background: #000; animation: c 1s linear }</style>",
        );
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        l.frame(&p, 500.0, view, &Mono);
        assert!(
            l.tree.background.r.abs_diff(128) < 3,
            "{:?}",
            l.tree.background
        );
    }

    #[test]
    fn transform_uses_border_box() {
        let p = page(
            "<style>@keyframes m { to { transform: translateX(-50%) } }\
             #t { width: 200px; height: 20px; animation: m 1s linear infinite }</style>\
             <div id=t>marquee</div>",
        );
        let t = el(&p, "t");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        l.frame(&p, 500.0, view, &Mono);
        let layer = find_layer(&l, t).unwrap();
        let m = layer.transform.expect("translação animada");
        assert!(
            (m.e + 50.0).abs() < 1e-3,
            "-50% de 200px pela metade: {m:?}"
        );
        assert!(m.is_translation());
        // Infinita e visível: quer quadros; fora da tela, não.
        assert_eq!(l.next_frame(600.0, view), Some(600.0));
        assert_eq!(
            l.next_frame(600.0, Rect::new(0.0, 5000.0, 400.0, 300.0)),
            None
        );
    }

    /// Cores dos retângulos pintados, em ordem.
    fn painted(l: &Live) -> Vec<u8> {
        let red = |it: &DisplayItem| match it {
            DisplayItem::Rect { color, .. } if color.a > 0 => Some(color.r),
            _ => None,
        };
        l.tree.items.iter().filter_map(red).collect()
    }

    /// atlastreino.com: o script move uma etiqueta e, no mesmo quadro, outra
    /// animação pede layout. A etiqueta também tem de ser repintada.
    #[test]
    fn a_patch_before_the_layout_of_the_same_frame_is_repainted() {
        let mut p = page(
            "<style>body{margin:0} div{height:20px}
             #m{width:50px;background:red} #m:hover{opacity:.9}
             #o{width:10px;transition:width 1s linear} #o.on{width:200px}</style>
             <div id=m style='transform:translateX(1px)'></div><div id=o></div>",
        );
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let (m, o) = (el(&p, "m"), el(&p, "o"));
        p.doc.set_attr(o, "class", "on");
        l.invalidate_subtree(&p, o);
        l.frame(&p, 10.0, view, &Mono);
        l.frame(&p, 100.0, view, &Mono);
        l.take_changes();
        p.doc.set_attr(m, "style", "transform:translateX(100px)");
        l.invalidate_attr(&p, m, "style");
        let up = l.frame(&p, 500.0, view, &Mono);
        assert!(up.full, "a largura pede layout");
        let (mut seen, _) = l.take_changes().expect("comparável");
        seen.extend(up.page);
        let hit = |x: f32| seen.iter().any(|r| r.contains(x, 10.0));
        assert!(hit(10.0) && hit(140.0), "{seen:?}");
    }

    /// O marcador da barra de tempo do YouTube segue o ponteiro: anda sem
    /// layout, e fica igual a um layout do zero.
    #[test]
    fn an_empty_marker_follows_the_pointer_without_a_layout() {
        let mut p = page(
            "<style>body{margin:0} #bar{position:relative;width:300px;height:20px;margin:30px}
             div>div{position:absolute;top:0;width:10px;height:8px;background:red;
             border:1px solid blue}
             #m:hover,#w:hover{opacity:.9}
             p{position:relative;width:300px;height:20px;margin:0}
             i{position:absolute;top:0;width:100%;height:8px;background:red}
             #h{overflow:hidden} #s{overflow:auto}</style>
             <div id=bar><div id=m style='left:5px;transform:scaleX(.5)'></div>
             <div id=w style='left:5px'>x</div></div>
             <p id=h><i id=k style='left:5px'></i></p>
             <p id=s><i id=o style='left:5px'></i></p>",
        );
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut l = Live::new_with_boxes(&p, 400.0, 300.0, &Mono, 0.0, true);
        let (m, w, k) = (el(&p, "m"), el(&p, "w"), el(&p, "k"));
        let o = el(&p, "o");
        let mut go = |l: &mut Live, n, style: &str| {
            p.doc.set_attr(n, "style", style);
            l.invalidate_attr(&p, n, "style");
            let up = l.frame(&p, 10.0, view, &Mono);
            let new = Live::new_with_boxes(&p, 400.0, 300.0, &Mono, 0.0, true);
            assert_eq!(l.anchors[&n].rect, new.anchors[&n].rect, "{style}");
            // O do zero ainda não sabe quem o script move.
            let flat = |l: &Live| -> Vec<DisplayItem> {
                let layer = |i: &DisplayItem| {
                    matches!(
                        i,
                        DisplayItem::PushLayer(_) | DisplayItem::PopLayer | DisplayItem::Clip(_)
                    )
                };
                l.tree.items.iter().filter(|i| !layer(i)).cloned().collect()
            };
            assert_eq!(flat(l), flat(&new), "{style}");
            let of = |l: &Live| {
                let layer = find_layer(l, n)?;
                Some(rush_gfx::Layer {
                    live: false,
                    ..layer
                })
            };
            if let (Some(a), Some(b)) = (of(l), of(&new)) {
                assert_eq!(a, b, "{style}");
            }
            up
        };
        let up = go(&mut l, m, "left:105px;transform:scaleX(.5)");
        assert!(!up.full);
        for x in [30.0 + 5.0 + 6.0, 30.0 + 105.0 + 6.0] {
            assert!(up.page.iter().any(|r| r.contains(x, 34.0)), "{up:?}");
        }
        assert_eq!(l.slid().map(|s| s.0).collect::<Vec<_>>(), [m]);
        // De novo, com outra transformação e para baixo.
        assert!(!go(&mut l, m, "left:55px;top:4px;transform:scaleX(.8)").full);
        // Fora da barra a página pode crescer; com texto dentro, as linhas
        // mudam; preso dos dois lados, o tamanho.
        assert!(go(&mut l, m, "left:500px").full);
        assert!(l.slid().next().is_none());
        assert!(go(&mut l, w, "left:50px").full);
        // Sem camada, o primeiro passo a pede.
        assert!(go(&mut l, k, "left:50px").full);
        assert!(!go(&mut l, k, "left:60px").full);
        // Passa da borda de quem recorta; num contêiner que rola, a barra
        // de rolagem depende disso.
        assert!(l.slid().any(|s| s.0 == k && s.2));
        assert!(go(&mut l, o, "left:50px").full);
        assert!(go(&mut l, o, "left:60px").full);
        assert!(go(&mut l, m, "left:50px;right:9px").full);
        assert!(go(&mut l, m, "left:60px;right:9px").full);
    }

    /// react.dev: a lupa posicionada antes do campo sumia atrás dele, só
    /// porque o campo pode esmaecer no hover. No hover ele passa por cima.
    #[test]
    fn a_layer_waiting_for_hover_stays_under_what_is_placed_before_it() {
        let p = page(
            "<style>body{margin:0} #w{position:relative;height:100px}
             #i{position:absolute;width:20px;height:20px;background:rgb(2,0,0)}
             #f{height:50px;background:rgb(1,0,0)} #f:hover{opacity:.8}</style>
             <div id=w><div id=i></div><div><div id=f></div></div></div>",
        );
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        assert!(find_layer(&l, el(&p, "f")).is_some(), "camada pronta");
        assert_eq!(painted(&l), [1, 2]);
        let inside = Some(((30.0, 30.0), (30.0, 30.0)));
        l.hover_at(&p, inside, &Mono, 10.0).expect("hover mudou");
        assert_eq!(painted(&l), [2, 1]);
        l.hover_at(&p, None, &Mono, 20.0).expect("saiu");
        assert_eq!(painted(&l), [1, 2]);
    }

    /// Com transição, o campo fica por cima até ela acabar.
    #[test]
    fn a_fading_layer_goes_back_under_when_it_ends() {
        let p = page(
            "<style>body{margin:0} #w{position:relative;height:100px}
             #i{position:absolute;width:20px;height:20px;background:rgb(2,0,0)}
             #f{height:50px;background:rgb(1,0,0);transition:opacity .1s}
             #f:hover{opacity:.8}</style>
             <div id=w><span><div id=i></div></span><div id=f></div></div>",
        );
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        assert_eq!(painted(&l), [1, 2]);
        let inside = Some(((30.0, 30.0), (30.0, 30.0)));
        l.hover_at(&p, inside, &Mono, 10.0).expect("hover mudou");
        l.frame(&p, 200.0, view, &Mono);
        l.hover_at(&p, None, &Mono, 300.0).expect("saiu");
        l.frame(&p, 350.0, view, &Mono);
        assert_eq!(painted(&l), [2, 1], "ainda some aos poucos");
        let mut now = 500.0;
        while l.next_frame(now, view).is_some() {
            l.frame(&p, now, view, &Mono);
            now += 16.0;
            assert!(now < 700.0, "não para de pedir quadros");
        }
        assert_eq!(painted(&l), [1, 2]);
    }

    /// A camada pronta para um `:hover` não vira contexto de empilhamento: o
    /// `z-index: 2` de dentro dela passa por cima do `z-index: 1` de fora
    /// (o título da stripe.com sumia sob a arte). No hover ela vira.
    #[test]
    fn a_layer_waiting_for_hover_does_not_stack() {
        let p = page(
            "<style>body{margin:0} #w{position:relative;height:100px}
             #g{height:50px;background:rgb(1,0,0)} #g:hover{transform:scale(1.1)}
             #t{position:relative;z-index:2;height:20px;background:rgb(3,0,0)}
             #v{position:absolute;inset:0;z-index:1;background:rgb(2,0,0)}</style>
             <div id=w><div id=g><div id=t></div></div><div id=v></div></div>",
        );
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        assert!(find_layer(&l, el(&p, "g")).is_some(), "camada pronta");
        assert_eq!(painted(&l), [1, 2, 3]);
        let inside = Some(((10.0, 10.0), (10.0, 10.0)));
        l.hover_at(&p, inside, &Mono, 10.0).expect("hover mudou");
        assert_eq!(painted(&l), [1, 3, 2]);
        l.hover_at(&p, None, &Mono, 20.0).expect("saiu");
        assert_eq!(painted(&l), [1, 2, 3]);
    }

    #[test]
    fn hover_transition_starts_and_reverses() {
        let p = page(
            "<style>#b { display: block; width: 80px; height: 30px; background: rgb(0, 0, 0);\
             transition: background-color 100ms linear } #b:hover { background: rgb(200, 0, 0) }</style>\
             <a id=b href=x>ok</a>",
        );
        let b = el(&p, "b");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let bg = |l: &Live| {
            l.colors
                .iter()
                .find(|c| c.owner == b && c.prop == Prop::BackgroundColor)
                .and_then(|c| match &l.tree.items[c.index] {
                    DisplayItem::Rect { color, .. } | DisplayItem::RoundRect { color, .. } => {
                        Some(*color)
                    }
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(bg(&l), Color::rgb(0, 0, 0));
        let inside = Some(((10.0, 10.0), (10.0, 10.0)));
        let up = l.hover_at(&p, inside, &Mono, 1000.0).expect("hover mudou");
        assert!(!up.full, "cor preparada: sem layout");
        assert_eq!(l.stats.layouts, 1);
        l.frame(&p, 1050.0, view, &Mono);
        assert_eq!(bg(&l).r, 100);
        // Sai no meio: volta de 100 até 0 em metade do tempo.
        l.hover_at(&p, None, &Mono, 1050.0).expect("saiu");
        l.frame(&p, 1075.0, view, &Mono);
        assert_eq!(bg(&l).r, 50);
        l.frame(&p, 1100.0, view, &Mono);
        assert_eq!(bg(&l).r, 0);
        assert_eq!(l.next_frame(1200.0, view), None, "ocioso");
        assert_eq!(l.stats.layouts, 1);
    }

    #[test]
    fn the_pointer_finds_what_slid() {
        let p = page(
            "<style>body { margin: 0 } #m { width: 100px; height: 20px; overflow: hidden;\
             animation: s 1s linear both } #a { display: block; height: 20px }\
             #a:hover { color: red } @keyframes s { to { transform: translateX(200px) } }</style>\
             <div id=m><a id=a>menu</a></div>",
        );
        let a = el(&p, "a");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        l.frame(&p, 0.0, Rect::new(0.0, 0.0, 400.0, 300.0), &Mono);
        let x = |l: &Live, now| l.seen(&p.doc, now).anchor(a).unwrap().rect.x;
        assert_eq!(x(&l, 0.0), 0.0);
        assert!((x(&l, 500.0) - 100.0).abs() < 1e-3, "no meio do caminho");
        assert_eq!(x(&l, 1500.0), 200.0);
        // Onde ele estava não há mais nada; o `:hover` é de onde ele parou.
        let (was, is) = ((50.0, 10.0), (250.0, 10.0));
        assert!(l.hover_at(&p, Some((was, was)), &Mono, 1500.0).is_none());
        assert!(l.hover_at(&p, Some((is, is)), &Mono, 1500.0).is_some());
    }

    #[test]
    fn hover_shows_a_faded_pseudo_element() {
        let p = page(
            "<style>#a{height:50px} #a::after{content:'';display:block;height:9px;
             background:rgb(7,0,0);opacity:0} #a:hover::after{opacity:1}</style><div id=a></div>",
        );
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        assert!(painted(&l).is_empty());
        let inside = Some(((20.0, 20.0), (20.0, 20.0)));
        l.hover_at(&p, inside, &Mono, 10.0).expect("hover mudou");
        assert_eq!(painted(&l), [7]);
    }

    #[test]
    fn effects_list_and_obey() {
        let mut p = page(
            "<style>@keyframes k { from { opacity: 0 } }\
             @keyframes sinal { from { clip: auto } to { clip: auto } }\
             div { width: 80px; height: 30px; background: red }\
             #a { animation: k 100ms 2 }\
             #s { animation: sinal 1ms }\
             #t { transition: opacity 200ms linear 50ms, border-color 1s; border: 1px solid red }\
             #t.on { opacity: 0; border-left-color: blue; border-top-color: blue }</style>\
             <div id=a></div><div id=s></div><div id=t></div>",
        );
        let t = el(&p, "t");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let names = |l: &Live| {
            let line = |e: &Effect| {
                format!(
                    "{}{}",
                    if e.transition { "t " } else { "" },
                    e.names.join("+")
                )
            };
            l.effects().iter().map(line).collect::<Vec<_>>().join(", ")
        };
        // Uma animação sem nada que se saiba animar também conta (é o truque
        // de avisar por `animationstart` que um elemento entrou).
        assert_eq!(names(&l), "k, sinal");
        p.doc.set_attr(t, "class", "on");
        l.invalidate_subtree(&p, t);
        l.frame(&p, 10.0, view, &Mono);
        assert_eq!(
            names(&l),
            "t opacity, t border-left-color+border-top-color, k, sinal"
        );
        let all = l.effects();
        let (o, k) = (&all[0], &all[2]);
        assert_eq!((o.clock.start, o.end()), (Some(10.0), 250.0));
        let touch = |l: &Live, n: NodeId, f: &dyn Fn(&mut Tracks)| {
            let mut tracks = l.tracks().remove(&n).unwrap();
            f(&mut tracks);
            let seen = None;
            vec![Touched {
                entered: false,
                node: n,
                tracks,
                seen,
            }]
        };
        // Parada, não anda nem pede quadros; solta, segue de onde estava.
        let stop = touch(&l, t, &|x| {
            x.clock_mut(o.id).unwrap().pause(110.0);
            x.cancel(all[1].id);
        });
        l.adopt(stop, 110.0);
        let end = touch(&l, k.node, &|x| {
            x.clock_mut(k.id).unwrap().hold = Some(k.end())
        });
        l.adopt(end, 110.0);
        l.frame(&p, 5000.0, view, &Mono);
        let now = l.effects();
        assert_eq!(now[0].time(5000.0), 100.0);
        assert!(!now.iter().any(|e| e.id == all[1].id), "cancelada");
        assert!(now
            .iter()
            .find(|e| e.id == k.id)
            .map_or(true, |e| e.time(5000.0) >= e.end()));
        assert_eq!(l.next_frame(5100.0, view), None, "ocioso");
        let go = touch(&l, t, &|x| x.clock_mut(o.id).unwrap().resume(6000.0));
        l.adopt(go, 6000.0);
        assert_eq!(l.effects()[0].time(6050.0), 150.0);
        l.frame(&p, 6300.0, view, &Mono);
        l.frame(&p, 6400.0, view, &Mono);
        assert!(!names(&l).contains("opacity"), "terminou");
    }

    /// Wikipédia: a página entrega a animação do `::before` antes de o motor
    /// saber dele. Pedir layout a cada quadro até lá adiava a própria mudança
    /// que o traria.
    #[test]
    fn a_pseudo_the_engine_has_not_seen_asks_for_no_layout() {
        let css = "<style>@keyframes k{from{opacity:0;transform:scale(0)}}\
            .d::before{content:'';display:block;width:9px;height:9px;background:red;animation:k 3s infinite}";
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let known = page(&format!("{css}</style><p id=t class=d>a</p>"));
        let tracks = Live::new(&known, 400.0, 300.0, &Mono, 0.0).tracks();
        assert_eq!(tracks.len(), 1);
        let mut p = page(&format!("{css}</style><p id=t>a</p>"));
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let t = el(&p, "t");
        let (_, tracks) = tracks.into_iter().next().unwrap();
        let touched = Touched {
            node: part::of(t, 0),
            tracks,
            seen: None,
            entered: false,
        };
        l.adopt(vec![touched], 0.0);
        let before = l.stats.layouts;
        for i in 1..20 {
            l.frame(&p, i as f64 * 100.0, view, &Mono);
        }
        assert_eq!(l.stats.layouts, before);
        // Quando a classe chega, ele anima.
        p.doc.set_attr(t, "class", "d");
        l.invalidate_attr(&p, t, "class");
        assert!(l.frame(&p, 2000.0, view, &Mono).full);
        assert!(!l.frame(&p, 2100.0, view, &Mono).page.is_empty());
    }

    /// Link de texto (inline): ganha caixa por fragmento e `:hover` troca a
    /// cor só com remendo.
    #[test]
    fn inline_link_hover_patches_text_color() {
        let p = page(
            "<style>a { color: rgb(0, 0, 0) } a:hover { color: rgb(200, 0, 0) }</style>\
             <p>texto <a id=l href=x>link</a> fim</p>",
        );
        let a = el(&p, "l");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let r = l.anchor(a).expect("caixa do link inline").rect;
        assert!(r.w > 20.0 && r.w < 60.0, "só o texto do link: {r:?}");
        let text = |l: &Live| {
            l.colors
                .iter()
                .filter(|c| c.owner == a && c.prop == Prop::Color)
                .find_map(|c| match &l.tree.items[c.index] {
                    DisplayItem::Text { color, text, .. } if &**text == "link" => Some(*color),
                    _ => None,
                })
                .expect("texto do link marcado")
        };
        assert_eq!(text(&l), Color::rgb(0, 0, 0));
        // Fora do link (no "texto"): nada muda.
        let out = (r.x - 20.0, r.y + r.h / 2.0);
        assert!(l.hover_at(&p, Some((out, out)), &Mono, 10.0).is_none());
        let at = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let up = l.hover_at(&p, Some((at, at)), &Mono, 20.0).expect("hover");
        assert!(!up.full && !up.page.is_empty(), "{up:?}");
        assert_eq!(text(&l), Color::rgb(200, 0, 0));
        assert_eq!(l.stats.layouts, 1);
    }

    /// Classe trocada pelo DOM: só o que depende dela é recalculado, e uma
    /// mudança de cor não pede layout.
    #[test]
    fn sticky_stays_put_after_a_dom_change() {
        let mut p = page(
            "<style>body{margin:0}</style><div style='height:50px'></div>\
             <div id=s style='position:sticky;top:0;height:20px'>a</div>\
             <div style='height:3000px'></div>",
        );
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 200.0, 400.0, 300.0);
        let y = |l: &Live, n: NodeId| {
            l.tree.items.iter().find_map(|it| match it {
                DisplayItem::PushLayer(k) if k.owner == n.0 + 1 => {
                    Some(k.transform.map_or(0.0, |t| t.f))
                }
                _ => None,
            })
        };
        let s = el(&p, "s");
        l.frame(&p, 10.0, view, &Mono);
        assert_eq!(y(&l, s), Some(150.0));
        p.doc.append_text(s, " outra linha");
        l.invalidate_children(&p, s);
        assert!(l.frame(&p, 20.0, view, &Mono).full);
        assert_eq!(y(&l, s), Some(150.0));
    }

    /// O ponteiro acha o elemento preso onde ele aparece, e o rodapé de uma
    /// caixa presa à janela se desloca na lista das fixas.
    #[test]
    fn stuck_boxes_are_found_where_they_show() {
        let p = page(
            "<style>body{margin:0}#s:hover{color:red}</style><div style='height:50px'></div>\
             <div id=s style='position:sticky;top:0;height:20px'>a</div>\
             <div style='position:fixed;top:100px;left:0;height:60px;overflow:auto'>\
             <div style='height:200px'></div><p id=f style='position:sticky;bottom:0;margin:0;height:20px'>b</p></div>\
             <div style='height:3000px'></div>",
        );
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let s = el(&p, "s");
        l.frame(&p, 10.0, Rect::new(0.0, 200.0, 400.0, 300.0), &Mono);
        assert_eq!(l.anchor(s).unwrap().rect.y, 200.0);
        assert!(l
            .hover_at(&p, Some(((5.0, 60.0), (5.0, 60.0))), &Mono, 20.0)
            .is_none());
        l.hover_at(&p, Some(((5.0, 210.0), (5.0, 10.0))), &Mono, 20.0)
            .expect("hover do elemento preso");
        let f = el(&p, "f").0 + 1;
        let y = l.tree.fixed.iter().find_map(|it| match it {
            DisplayItem::PushLayer(k) if k.owner == f => k.transform.map(|t| t.f),
            _ => None,
        });
        assert_eq!(y, Some(-160.0));
    }

    /// Um fixo com conteúdo por cima entra na ordem da página e acompanha a
    /// rolagem; sem nada por cima, segue na lista de fora.
    #[test]
    fn a_fixed_box_under_the_page_follows_the_scroll() {
        let mut p = page(
            "<style>body{margin:0}.f{position:fixed;background:red}</style>\
             <div class=f style='inset:0;z-index:-1'></div>\
             <div class=f id=topo style='top:0;left:0;width:400px;height:20px;z-index:5'></div>\
             <p id=t>texto</p><div style='height:3000px'></div>",
        );
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let y = |l: &Live| {
            l.tree.items.iter().find_map(|it| match it {
                DisplayItem::PushLayer(k) => Some(k.transform.map_or(0.0, |t| t.f)),
                _ => None,
            })
        };
        l.frame(&p, 10.0, Rect::new(0.0, 0.0, 400.0, 300.0), &Mono);
        assert_eq!(l.tree.fixed.len(), 1, "{:?}", l.tree.fixed);
        assert!(matches!(l.tree.items[0], DisplayItem::PushLayer(_)));
        assert_eq!(y(&l), Some(0.0));
        let view = Rect::new(0.0, 200.0, 400.0, 300.0);
        let up = l.frame(&p, 20.0, view, &Mono);
        assert_eq!(y(&l), Some(200.0));
        assert!(up.full || !up.page.is_empty());
        let t = el(&p, "t");
        p.doc.append_text(t, " mais");
        l.invalidate_children(&p, t);
        l.frame(&p, 30.0, view, &Mono);
        assert_eq!(y(&l), Some(200.0));
    }

    /// Wikipédia: um elemento inline que não pinta nada fica sem camada; a
    /// transição nunca terminava e a página parada refazia o layout sem fim.
    /// Seletores, árvores e trocas sorteados: o recálculo parcial tem de dar
    /// o mesmo que a cascata inteira.
    #[test]
    fn partial_restyle_equals_the_full_cascade() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % n
        };
        let (w, h) = (400.0, 300.0);
        const PARTS: [&str; 26] = [
            ".a",
            ".b",
            ".c",
            ".d",
            "p",
            "i",
            "*",
            "#k",
            "[data-x]",
            "p.a",
            ":not(.b)",
            ":is(.a,.c)",
            ":is(.d *)",
            "i:nth-child(2 of .c)",
            ":has(.b)",
            ".c:has(> .a)",
            ":first-child",
            "p:last-child",
            ":empty",
            ".a:empty",
            "i:nth-of-type(2)",
            ":only-child",
            ":not(:first-child)",
            ":is(p:first-child,.a + .b)",
            ".b:first-of-type",
            ".a:hover",
        ];
        const COMB: [&str; 4] = [" ", ">", "+", "~"];
        const PROPS: [&str; 6] = [
            "color:",
            "width:",
            "--v:",
            "margin-left:",
            "font-size:",
            "animation:",
        ];
        for round in 0..60 {
            // Numa parte das rodadas, a cascata repartida entre threads.
            let grain = [None, Some(1), Some(3), Some(9)][rnd(4)];
            rush_style::split_small_documents(grain);
            let rule = |i: usize, rnd: &mut dyn FnMut(usize) -> usize| {
                let mut css = String::new();
                for k in 0..1 + rnd(3) {
                    if k > 0 {
                        css.push_str(COMB[rnd(4)]);
                    }
                    css.push_str(PARTS[rnd(PARTS.len())]);
                }
                let prop = PROPS[rnd(6)];
                let v = match prop {
                    "color:" | "--v:" => format!("rgb({i},{},9)", rnd(200)),
                    "animation:" => ["k0 1s", "k1 1s", "var(--v)"][rnd(3)].into(),
                    _ => format!("{}px", 1 + rnd(40)),
                };
                css + &format!("{{{prop}{v}}}")
            };
            let mut html = String::from("<!doctype html><style>q{color:var(--v)}");
            for i in 0..12 {
                html.push_str(&rule(i, &mut rnd));
            }
            html.push_str("</style><body>");
            let mut p = page(&html);
            let mut all = vec![p.doc.find_element("body").unwrap()];
            for _ in 0..40 {
                let n = p.doc.create_element(["p", "i", "q"][rnd(3)]);
                p.doc
                    .set_attr(n, "class", ["", "a", "b", "c d", "a d"][rnd(5)]);
                let to = all[rnd(all.len())];
                p.doc.append(to, n);
                all.push(n);
            }
            let mut l = Live::new(&p, w, h, &Mono, 0.0);
            let mut log = String::new();
            for step in 0..6 {
                let from = p.doc.journal_pos();
                for _ in 0..1 + rnd(3) {
                    let n = all[rnd(all.len())];
                    match rnd(9) {
                        5 | 6 => {
                            let new = p.doc.create_element(["p", "i", "q"][rnd(3)]);
                            p.doc.set_attr(new, "class", ["", "a", "b"][rnd(3)]);
                            let kids: Vec<NodeId> = p.doc.element_children(n).collect();
                            let before = kids.get(rnd(kids.len() + 1)).copied();
                            p.doc.insert_before(n, new, before);
                            all.push(new);
                        }
                        7 if n != all[0] => {
                            p.doc.detach(n);
                            let doc = &p.doc;
                            all.retain(|&n| doc.is_connected(n));
                        }
                        8 => p.doc.append_text(n, "x"),
                        0 => p.doc.set_attr(n, "id", ["k", "z"][rnd(2)]),
                        1 => p.doc.set_attr(n, "data-x", "1"),
                        2 => {
                            p.doc.remove_attr(n, "data-x");
                        }
                        _ => p
                            .doc
                            .set_attr(n, "class", ["", "a", "b c", "c", "d"][rnd(5)]),
                    }
                }
                // Folhas que entram e saem, regras postas e tiradas no meio.
                for _ in 0..rnd(3) {
                    let at = rnd(p.sheets.len() + 1);
                    let css = match rnd(4) {
                        0 => format!("@keyframes k{}{{to{{width:{}px}}}}", rnd(2), rnd(9)),
                        _ => rule(20 + step, &mut rnd),
                    };
                    log.push_str(&format!("[{step} {at}] {css} "));
                    let new = rush_css::parse_stylesheet(&css);
                    match p.sheets.get_mut(at) {
                        Some(s) if rnd(2) == 0 => {
                            let rules = Arc::make_mut(&mut s.rules);
                            let i = rnd(rules.len() + 1);
                            if rnd(3) == 0 && i < rules.len() {
                                rules.remove(i);
                            } else {
                                rules.splice(i..i, new.rules.iter().cloned());
                            }
                        }
                        Some(_) if rnd(3) == 0 => drop(p.sheets.remove(at)),
                        _ => p.sheets.insert(at, new),
                    }
                    l.invalidate_style_sheets();
                }
                let ch = p.doc.changes_since(from).unwrap().to_vec();
                l.apply_changes(&p, &ch);
                l.frame(&p, 0.0, Rect::new(0.0, 0.0, w, h), &Mono);
                rush_style::split_small_documents(None);
                let full = Live::new(&p, w, h, &Mono, 0.0);
                rush_style::split_small_documents(grain);
                // As regras que saíram podem deixar sobra; faltar, não.
                for (now, want) in [
                    (&l.sensitive, &full.sensitive),
                    (&l.hover_layers, &full.hover_layers),
                    (&l.hover_colors, &full.hover_colors),
                ] {
                    assert!(want.iter().all(|n| now.contains(n)), "{html} {log}");
                    let exact = l.invalidation.fresh();
                    assert!(!exact || now.len() == want.len(), "{html} {log}");
                }
                for &n in &all {
                    assert_eq!(
                        l.base.get(n),
                        full.base.get(n),
                        "rodada {round}, passo {step}, nó {n:?}: {html} {log}"
                    );
                }
            }
        }
    }

    /// Filhos que entram, saem e trocam de texto: o desenho com o cache de
    /// layout tem de ser o de um layout do zero.
    #[test]
    fn partial_layout_equals_a_fresh_one() {
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut rnd = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % n
        };
        let (w, h) = (400.0, 300.0);
        const CSS: &str = "<!doctype html><head></head><style>\
            .a{background:red;padding:3px;margin:7px} .b{display:flex;gap:4px;border:1px solid}\
            .c{counter-increment:n} .d::before{content:counter(n) ' '} .e{margin-top:20px}\
            div:first-child>.a{background:blue} div+div p{color:green} p:last-child{color:teal}\
            .f{float:left;width:30px} .g{position:relative;top:2px} .h{display:inline-block}\
            :nth-child(2n) i{color:lime} .m{background:url(f1)} .n::before{content:url(f2)}\
            .o{list-style-image:url(f3);display:list-item}\
            .q{float:right;width:90px;height:50px} .r{margin-top:-25px} .s{clear:both}\
            .t{overflow:hidden} .u{text-wrap:balance} i:hover{color:red} .v:hover{background:tan}\
            .w{transition:color 1s;color:navy}\
            .a>:not(:last-child) i{color:olive} .b :first-child>p{width:50px}\
            .x{column-count:2;column-gap:8px} .y{position:sticky;top:0} .z{display:grid;grid-template-columns:1fr 1fr}\
            .k{display:table} .j{overflow:auto;height:40px} .l{break-inside:avoid}\
            .A{position:absolute;top:5px;right:3px} .B{position:absolute;opacity:.9}\
            .C{opacity:.5} .D{position:relative;z-index:-1} .E{transform:rotate(9deg)}\
            .F{position:fixed;bottom:0} .G{transform:translate(5px,3px)}\
            .H{filter:blur(2px)} .I{position:relative;z-index:2;overflow:hidden}\
            .J{mix-blend-mode:multiply;border-radius:4px;overflow:hidden}\
            .K{transform-style:preserve-3d;transform:rotateY(9deg)}</style><body>";
        const WORDS: &str =
            "um texto comprido que quebra em mais de uma linha ao lado do flutuante";
        for round in 0..450 {
            // Metade das rodadas tem posicionados, camadas e efeitos; nelas, a
            // comparação é com a mesma página sem o cache (a camada que o motor
            // já preparou para animar não existe numa página nova).
            let effects = round >= 300;
            let mut p = page(CSS);
            let mut all = vec![p.doc.find_element("body").unwrap()];
            let add = |p: &mut Page, all: &mut Vec<NodeId>, rnd: &mut dyn FnMut(usize) -> usize| {
                let tag = ["div", "p", "i", "ol", "li", "div", "ul", "img"][rnd(8)];
                let n = p.doc.create_element(tag);
                let class = [
                    "", "a", "b", "c", "d", "c d", "e", "f", "g", "h", "m", "n", "o", "q", "r",
                    "s", "t", "u", "v", "w", "f r", "q s", "x", "y", "z", "k", "j", "l", "x t",
                    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "A g", "I a",
                ][rnd(if effects { 42 } else { 29 })];
                p.doc.set_attr(n, "class", class);
                if tag == "img" {
                    p.doc.set_attr(n, "src", ["f1", "f2", "f3"][rnd(3)]);
                }
                p.doc
                    .append_text(n, ["um", "dois tres", "", "quatro", WORDS][rnd(5)]);
                let to = all[rnd(all.len())];
                p.doc.append(to, n);
                all.push(n);
            };
            for _ in 0..30 {
                add(&mut p, &mut all, &mut rnd);
            }
            let mut l = Live::new(&p, w, h, &Mono, 0.0);
            for step in 0..8 {
                let from = p.doc.journal_pos();
                match rnd(7) {
                    _ if all.len() < 3 => add(&mut p, &mut all, &mut rnd),
                    0 | 1 => add(&mut p, &mut all, &mut rnd),
                    2 => {
                        let n = all[1 + rnd(all.len() - 1)];
                        p.doc.detach(n);
                        let doc = &p.doc;
                        all.retain(|&n| doc.is_connected(n));
                    }
                    3 => {
                        let n = all[rnd(all.len())];
                        p.doc.append_text(n, " mais");
                    }
                    4 => {
                        let n = all[1 + rnd(all.len() - 1)];
                        let class = [
                            "", "q", "f", "r", "s", "v", "w", "a", "t", "x", "y", "j", "A", "B",
                            "C", "D", "E", "I",
                        ][rnd(if effects { 18 } else { 12 })];
                        p.doc.set_attr(n, "class", class);
                    }
                    5 => {
                        let key = ["f1", "f2", "f3"][rnd(3)];
                        let side = 5 + rnd(40) as u32;
                        let pic = crate::Picture {
                            svg_meet: false,
                            ratio_only: false,
                            image: std::sync::Arc::new(rush_gfx::Image {
                                width: side,
                                height: side,
                                px: vec![0xff00_0000; (side * side) as usize],
                            }),
                            width: side as f32,
                            height: side as f32,
                        };
                        p.images.insert(key.into(), pic);
                        l.images_arrived(&p, &HashSet::from([key.to_string()]));
                    }
                    _ => {
                        let head = p.doc.find_element("head").unwrap();
                        let n = p.doc.create_element("script");
                        p.doc.append(head, n);
                    }
                }
                let ch = p.doc.changes_since(from).unwrap().to_vec();
                l.apply_changes(&p, &ch);
                // O segundo quadro é depois do fim das transições. A vista
                // é enorme: o que está fora dela só é remendado ao aparecer.
                let now = step as f64 * 10_000.0;
                let view = Rect::new(-1e5, -1e5, 2e5, 2e5);
                l.frame(&p, now, view, &Mono);
                l.frame(&p, now + 5_000.0, view, &Mono);
                // Quem já mudou de cor ganha um fundo transparente de reserva.
                let seen = |l: &Live| -> Vec<rush_gfx::DisplayItem> {
                    use rush_gfx::DisplayItem as Item;
                    let clear = |i: &Item| match i {
                        Item::Rect { color, .. } => color.a == 0,
                        Item::BoxShadow { shadow, .. } => shadow.color.a == 0,
                        _ => false,
                    };
                    // As trocas de recorte só contam se algo é pintado depois.
                    // Cada camada começa sem recorte.
                    let (mut out, mut cur, mut want) = (Vec::new(), None, None);
                    let mut outer = Vec::new();
                    for i in l.tree.items.iter().filter(|i| !clear(i)) {
                        if let Item::Clip(c) = i {
                            want = *c;
                            continue;
                        }
                        if matches!(i, Item::PopLayer) {
                            (cur, want) = outer.pop().unwrap();
                            out.push(i.clone());
                            continue;
                        }
                        if want != cur {
                            out.push(Item::Clip(want));
                            cur = want;
                        }
                        if matches!(i, Item::PushLayer(_)) {
                            outer.push((cur, want));
                            (cur, want) = (None, None);
                        }
                        let mut i = i.clone();
                        // A camada cresce com o fundo de reserva.
                        if let Item::PushLayer(l) = &mut i {
                            l.bounds = Rect::default();
                            // Nada para desfocar atrás: o lugar não conta.
                            if l.backdrop.is_empty() {
                                l.backdrop_rect = Rect::default();
                            }
                            // Mudar de lugar arredonda diferente de já
                            // nascer lá.
                            if let Some(t) = &mut l.transform {
                                (t.e, t.f) = (t.e.round(), t.f.round());
                            }
                        }
                        out.push(i);
                    }
                    out
                };
                let (got, height) = (seen(&l), l.tree.height);
                let mut fresh = Live::new(&p, w, h, &Mono, 0.0);
                let full = if effects { &mut l } else { &mut fresh };
                full.layout_cache.clear();
                full.stale = true;
                let at = if effects { now + 5_000.0 } else { 0.0 };
                full.frame(&p, at, view, &Mono);
                let want = seen(full);
                let bad = (0..got.len().max(want.len())).find(|&i| got.get(i) != want.get(i));
                let tall = (height != full.tree.height).then_some(got.len());
                if let Some(i) = bad.or(tall) {
                    let mut html = String::new();
                    for &n in &all[1..] {
                        let (e, up) = (p.doc.element(n).unwrap(), p.doc.parent(n));
                        html.push_str(&format!(
                            "\n{n:?} em {up:?}: <{} class={:?}> {:?}",
                            e.tag,
                            e.attr("class").unwrap(),
                            p.doc.text_content(n)
                        ));
                    }
                    panic!(
                        "rodada {round}, passo {step}: {ch:?}\n{:?}\n{:?}{html}",
                        got.get(i),
                        want.get(i)
                    );
                }
            }
        }
    }

    #[test]
    fn prepared_styles_catch_up_with_the_document() {
        const HTML: &str = "<style>.a{color:red;transition:color 1s}.b{color:blue}\
            .b + p{color:lime}#x:has(i){width:50px}div:first-child{height:9px}</style>\
            <div id=x class=a>um</div><p>dois</p><section><div>tres</div></section>";
        fn by_id(p: &Page, id: &str) -> NodeId {
            let mut all = p.doc.descendants(NodeId::ROOT);
            all.find(|&n| p.doc.element(n).is_some_and(|e| e.id() == Some(id)))
                .unwrap()
        }
        let (w, h) = (400.0, 300.0);
        let steps: [fn(&mut Page); 5] = [
            |_| {},
            |p| {
                let n = by_id(p, "x");
                p.doc.set_attr(n, "class", "b");
            },
            |p| {
                let n = by_id(p, "x");
                let i = p.doc.create_element("i");
                p.doc.append(n, i);
            },
            |p| {
                let n = by_id(p, "x");
                p.doc.detach(n);
            },
            |p| {
                let n = by_id(p, "x");
                let d = p.doc.create_element("div");
                p.doc.set_attr(d, "style", "color:teal");
                p.doc.append(n, d);
            },
        ];
        for (i, step) in steps.iter().enumerate() {
            let mut p = page(HTML);
            let prep = Prepared::new(&p, w, h).detached();
            step(&mut p);
            assert!(prep.fits(&p, w, h));
            assert!(!prep.fits(&p, w + 20.0, h));
            let ch = p.doc.changes_since(prep.journal_pos()).unwrap().to_vec();
            assert_eq!(ch.is_empty(), i == 0);
            let l = Live::from_prepared(&p, prep, &Mono, 0.0, false, &ch);
            let fresh = Live::new(&p, w, h, &Mono, 0.0);
            for n in p.doc.deep_nodes() {
                assert_eq!(l.base.get(n), fresh.base.get(n), "passo {i}, nó {n:?}");
            }
            assert_eq!(l.sensitive, fresh.sensitive);
            assert_eq!(
                format!("{:?}", l.tree),
                format!("{:?}", fresh.tree),
                "passo {i}"
            );
            assert_eq!(l.state.len(), fresh.state.len(), "transição no passo {i}");
        }
        // Uma folha a mais: os estilos prontos não servem.
        let mut p = page(HTML);
        let prep = Prepared::new(&p, w, h);
        p.sheets.push(rush_css::parse_stylesheet("p{color:red}"));
        assert!(!prep.fits(&p, w, h));
    }

    /// Uma lista que chega inteira: o que fica marcado cresce com ela, e não
    /// com o quadrado, mesmo quando um `:has()` olha os irmãos anteriores.
    #[test]
    fn a_long_list_marks_each_item_a_few_times() {
        for css in [
            "li{color:red}",
            "li:has(+ .fim){color:red} ul:has(li){top:1px}",
        ] {
            let mut p = page(&format!("<style>{css}</style><ul id=u></ul><p>a</p>"));
            let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
            let u = el(&p, "u");
            let pos = p.doc.journal_pos();
            const N: usize = 500;
            for i in 0..N {
                let li = p.doc.create_element("li");
                if i == N - 1 {
                    p.doc.set_attr(li, "class", "fim");
                }
                p.doc.append(u, li);
            }
            let ch = p.doc.changes_since(pos).unwrap().to_vec();
            l.apply_changes(&p, &ch);
            assert!(l.pending.len() < N * 5, "{css}: {}", l.pending.len());
            l.frame(&p, 5.0, Rect::new(0.0, 0.0, 400.0, 300.0), &Mono);
            let full = rush_style::compute_styles(&p.doc, &p.sheets, &ctx(400.0, 300.0));
            for n in p.doc.descendants(NodeId::ROOT) {
                assert_eq!(l.base.get(n), full.get(n), "{css}");
            }
        }
    }

    #[test]
    fn transition_without_a_layer_ends() {
        let mut p = page(
            "<style>#a{transition:transform 100ms} #a.on{transform:scale(2)} p{visibility:hidden}</style>\
             <body><p>um <a id=a>dois</a></p></body>",
        );
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let a = el(&p, "a");
        p.doc.set_attr(a, "class", "on");
        l.invalidate_attr(&p, a, "class");
        for t in [10.0, 200.0, 2000.0, 4000.0] {
            l.frame(&p, t, view, &Mono);
        }
        assert_eq!(l.next_frame(4001.0, view), None, "ocioso");
        assert!(!l.frame(&p, 9000.0, view, &Mono).full);
    }

    #[test]
    fn value_of_a_field_is_drawn_without_any_style_change() {
        let mut p = page("<body><input id=i placeholder=digite></body>");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let i = el(&p, "i");
        let c = rush_dom::AttrChange::new("value", None, Some("ab"));
        p.doc.set_attr(i, "value", "ab");
        l.invalidate_change(&p, i, Some(&c));
        assert!(l.needs_layout());
        let c = rush_dom::AttrChange::new("data-x", None, Some("1"));
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        l.invalidate_change(&p, i, Some(&c));
        assert!(!l.needs_layout());
    }

    #[test]
    fn attribute_change_restyles_incrementally() {
        let mut p = page(
            "<style>.on { color: rgb(0, 120, 0) } .on b { color: rgb(0, 0, 200) } \
             #c { transition: color 1ms }</style>\
             <p id=c>um <b id=b>dois</b></p><p>três</p>",
        );
        let (c, b) = (el(&p, "c"), el(&p, "b"));
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        p.doc.set_attr(c, "class", "on");
        l.invalidate_attr(&p, c, "class");
        assert_eq!(l.next_frame(5.0, view), Some(5.0));
        l.frame(&p, 5.0, view, &Mono);
        assert_eq!(l.base.get(c).unwrap().color, Color::rgb(0, 120, 0));
        assert_eq!(l.base.get(b).unwrap().color, Color::rgb(0, 0, 200));
        let full = rush_style::compute_styles(&p.doc, &p.sheets, &ctx(400.0, 300.0));
        for n in p.doc.descendants(NodeId::ROOT) {
            assert_eq!(l.base.get(n), full.get(n));
        }
    }

    #[test]
    fn typed_text_shows_even_when_no_style_changes() {
        let mut p = page("<input id=i placeholder=Nome><p>texto</p>");
        let i = el(&p, "i");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut change = |p: &mut Page, name: &str, v: &str| {
            let pos = p.doc.journal_pos();
            p.doc.set_attr(i, name, v);
            for c in p.doc.changes_since(pos).unwrap().to_vec() {
                if let rush_dom::Change::Attr { node, detail, .. } = c {
                    l.invalidate_change(p, node, detail.as_deref());
                }
            }
            l.frame(p, 5.0, view, &Mono).full
        };
        assert!(change(&mut p, "value", "Ana"));
        // Atributo que ninguém desenha: sem layout.
        assert!(!change(&mut p, "data-x", "1"));
    }

    /// A camada preparada para um `:hover` só de opacidade não vira o bloco
    /// de contenção dos absolutos de dentro.
    #[test]
    fn opacity_hover_does_not_contain_absolutes() {
        let p = page(
            "<style>body{margin:0} #o{position:relative;width:200px;height:100px}
             #m{transition:opacity .2s} #m:hover{opacity:.5}
             #a{position:absolute;inset:0} #a:hover{color:red}</style>
             <div id=o><div id=m><a id=a href=x>x</a></div></div>",
        );
        let l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let r = l.anchor(el(&p, "a")).unwrap().rect;
        assert_eq!((r.w, r.h), (200.0, 100.0));
    }

    /// Mudanças ao acaso: o estilo incremental é o da cascata do zero.
    #[test]
    fn incremental_has_matches_a_full_cascade() {
        for seed in 1..=6 {
            random_changes(seed, HAS, seed % 2 == 0);
        }
    }

    /// Apertar e soltar ao acaso, sem `:has(:active)` (que refaz a
    /// vizinhança toda): só quem as regras com `:active` alcançam muda.
    #[test]
    fn a_press_restyles_like_the_full_cascade() {
        let css = ".a:active{color:rgb(1,0,0)} .b:active .c{width:2px} .c:active > .d{height:3px}\
            .a:active + .b{margin-left:4px} .d:active ~ .a .c{padding-left:5px}\
            .b:not(:active) .d{margin-top:6px} :is(.a:active, .c) .b{top:1px}\
            .c:where(.a:active .c, .d) .a{left:2px} [title]:active{padding-top:7px}\
            #r:active .d.c{right:3px} .d:active:hover{bottom:1px}\
            .c:not(.b:active .c){margin-right:2px}";
        for seed in 11..=18 {
            random_changes(seed, css, false);
        }
    }

    const HAS: &str = ".a:has(.b) .c{color:rgb(1,0,0)} .a:has(> .b) > .d{width:2px}\
            .b:has(+ .c) ~ .a{height:3px} body:has(.d.c) .b{margin-left:4px}\
            .c:has(~ .a .b) .d{padding-left:5px} .d:has(.a .b){margin-top:6px}\
            .a:not(:has(.c)) .b{padding-top:7px} .b:has([title]) + .c .a{margin-right:8px}\
            .d:has(> :first-child.a) .c{top:1px} .b:has(.c:only-child) + .b{left:2px}\
            :has(:active) .d{bottom:3px} .c:has(.a:hover) .b{bottom:4px}";

    fn random_changes(seed: u32, css: &str, nested: bool) {
        let more = if nested {
            ".c:has(.a:has(.b) .d) .b{padding-right:9px}"
        } else {
            ""
        };
        let mut p = page(&format!("<style>{css}{more}</style><body><div id=r></div>"));
        let root = el(&p, "r");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut seed = seed;
        let mut rnd = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as usize % n
        };
        let mut mark = p.doc.journal_pos();
        for step in 0..600 {
            for _ in 0..1 + rnd(3) {
                let all: Vec<NodeId> = p.doc.descendants(root).collect();
                let at = if all.is_empty() {
                    root
                } else {
                    all[rnd(all.len())]
                };
                match rnd(8) {
                    // O ponteiro anda e aperta, com e sem mudança no meio.
                    6 => {
                        let on = (at != root).then_some(at);
                        let hit = rush_style::state::set_pressed(&p.doc, &p.sheets, on);
                        l.pressed(&p, &hit, &Mono, step as f64);
                    }
                    7 => {
                        let to = (rnd(20) as f32, rnd(60) as f32);
                        l.hover_at(&p, Some((to, to)), &Mono, step as f64);
                    }
                    0..=2 if all.len() < 60 => {
                        let n = p.doc.create_element("div");
                        let k = ["a", "b", "c", "d"][rnd(4)];
                        p.doc.set_attr(n, "class", k);
                        p.doc.append(at, n);
                    }
                    3 if at != root => p.doc.detach(at),
                    4 if at != root => {
                        let on = p.doc.element(at).unwrap().attr("title").is_some();
                        if on {
                            p.doc.remove_attr(at, "title");
                        } else {
                            p.doc.set_attr(at, "title", "x");
                        }
                    }
                    _ if at != root => {
                        let k = ["a", "b", "c", "d", "a b", "c d", ""][rnd(7)];
                        p.doc.set_attr(at, "class", k);
                    }
                    _ => {}
                }
            }
            let log: Vec<_> = p.doc.changes_since(mark).unwrap().to_vec();
            mark = p.doc.journal_pos();
            for c in log {
                match c {
                    rush_dom::Change::Attr { node, detail, .. } => {
                        l.invalidate_change(&p, node, detail.as_deref())
                    }
                    rush_dom::Change::Subtree(n) => l.invalidate_subtree(&p, n),
                    rush_dom::Change::Children(n) => l.invalidate_children(&p, n),
                    rush_dom::Change::Full => l.invalidate_dom(),
                }
            }
            l.frame(&p, step as f64, view, &Mono);
            let c = ctx(400.0, 300.0);
            let want = anim::compute_styles_hover(&p.doc, &p.sheets, &c, &l.hover);
            for n in p.doc.descendants(root) {
                assert_eq!(l.styles().get(n), want.get(n), "passo {step}, {n:?}");
            }
        }
        assert!(l.stats.restyles > 100);
        rush_style::state::set_pressed(&p.doc, &p.sheets, None);
    }

    /// Estados de campos, idioma, direção e `::part()`: refazer só o que
    /// mudou dá o mesmo que a cascata inteira.
    #[test]
    fn states_restyle_like_the_full_cascade() {
        let css = "input:valid{width:10px} input:invalid{width:11px} input:user-invalid{top:1px}\
            form:invalid{height:1px} form:valid > p{height:2px} fieldset:invalid b{left:1px}\
            form:has(:invalid) i{left:2px} input:invalid + b{right:1px} :indeterminate{right:2px}\
            input:default{bottom:1px} b:lang(pt){margin-top:1px} :lang(en) > i{margin-top:2px}\
            i:dir(rtl){margin-left:3px} x-a:not(:defined){padding-top:1px} x-a:defined b{padding-top:2px}\
            x-a::part(k){padding-left:3px} form:invalid x-a::part(k){padding-left:4px}\
            .z::part(k m):lang(pt){padding-right:5px} section::part(ext){padding-right:6px}\
            b:focus{border-top:1px solid} input:focus + b{border-top:2px solid}\
            fieldset:focus-within ~ b{border-top:3px solid} p:focus-within i{border-top:4px solid}\
            form:has(:focus) x-a{border-top:5px solid} :focus-visible{border-top:6px solid}\
            form:has(b:focus) > input{border-left:1px solid} x-a:focus-within b{border-left:2px solid}";
        let html = format!(
            "<style>{css}</style><body><div id=r><form id=f><p><b>x</b></p>\
             <fieldset><input id=t required><b>x</b><i>y</i></fieldset>\
             <input id=n type=number min=3 value=1><b>x</b><input id=c type=checkbox required>\
             <input id=p name=g type=radio><input id=q name=g type=radio required checked>\
             <x-a id=a class=z><template shadowrootmode=open><b part=k>x</b><i part='k m'>y</i>\
             <section exportparts='k: ext'><template shadowrootmode=open><b part=k>x</b></template>\
             </section></template><b>z</b></x-a></form><p lang=en><i>a</i><b>b</b></p></div>"
        );
        let mut p = page(&html);
        let root = el(&p, "r");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let mut seed = 7u32;
        let mut rnd = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as usize % n
        };
        let mut mark = p.doc.journal_pos();
        let [t, n, c, a] = ["t", "n", "c", "a"].map(|k| el(&p, k));
        let radios = ["p", "q"].map(|k| el(&p, k));
        for step in 0..500 {
            let all: Vec<NodeId> = p
                .doc
                .deep_nodes()
                .into_iter()
                .filter(|&x| x != root && p.doc.element(x).is_some())
                .collect();
            let any = all[4 + rnd(all.len() - 4)];
            let mut set = |n: NodeId, k: &str, vals: &[&str]| match vals[rnd(vals.len())] {
                "-" => {
                    p.doc.remove_attr(n, k);
                }
                v => p.doc.set_attr(n, k, v),
            };
            match step % 16 {
                15 => {
                    let old = rush_style::focused();
                    let new = (rnd(4) > 0).then_some(any);
                    rush_style::set_focus(new, rnd(2) == 0);
                    p.doc.touch_focus(old, new);
                }
                0 => set(t, "value", &["", "a", "-"]),
                1 => set(n, "value", &["1", "3", "x", ""]),
                2 => set(t, "required", &["", "-"]),
                3 => set(any, "lang", &["pt", "en-US", "-"]),
                4 => set(any, "dir", &["rtl", "ltr", "-"]),
                5 => set(any, "part", &["k", "k m", "-"]),
                6 => set(a, "class", &["z", "-"]),
                7 => set(n, "disabled", &["", "-"]),
                8 => {
                    let on = rnd(2) == 0;
                    p.doc.set_on(c, Some(on));
                }
                9 => {
                    let (at, on) = (radios[rnd(2)], rnd(3) == 0);
                    p.doc.set_on(at, Some(on));
                    radios.iter().for_each(|&r| p.doc.touch_control(r));
                }
                10 => p
                    .doc
                    .set_control([t, n, c][rnd(3)], 1 << rnd(4), rnd(2) == 0),
                11 if step > 200 => p.doc.define("x-a"),
                12 => p.doc.set_value(t, [None, Some(""), Some("a")][rnd(3)]),
                13 => p.doc.set_value(n, [None, Some("1"), Some("4")][rnd(3)]),
                _ => set(c, "type", &["checkbox", "text"]),
            }
            let log: Vec<_> = p.doc.changes_since(mark).unwrap().to_vec();
            mark = p.doc.journal_pos();
            for ch in log {
                match ch {
                    rush_dom::Change::Attr { node, detail, .. } => {
                        l.invalidate_change(&p, node, detail.as_deref())
                    }
                    rush_dom::Change::Subtree(n) => l.invalidate_subtree(&p, n),
                    rush_dom::Change::Children(n) => l.invalidate_children(&p, n),
                    rush_dom::Change::Full => l.invalidate_dom(),
                }
            }
            l.frame(&p, step as f64, view, &Mono);
            let want = rush_style::compute_styles(&p.doc, &p.sheets, &ctx(400.0, 300.0));
            for x in p.doc.deep_nodes() {
                let e = p.doc.element(x);
                assert_eq!(l.styles().get(x), want.get(x), "passo {step}: {e:?}");
            }
        }
        rush_style::set_focus(None, false);
    }

    /// O foco que muda de lugar refaz quem depende dele, por qualquer
    /// caminho, e só quem depende.
    #[test]
    fn focus_restyles_like_the_full_cascade() {
        for css in [
            "b:focus{top:1px}",
            "i:focus-visible{top:1px}",
            "p:focus-within i{top:1px}",
            "p:focus-within + p b{top:1px}",
            "p:focus-within ~ u{top:1px}",
            "b:focus + i{top:1px}",
            "div:has(b:focus) u{top:1px}",
            "p:has(:focus){top:1px}",
            "p:not(:focus-within){top:1px}",
            "p:is(:focus-within) :is(b){top:1px}",
        ] {
            let mut p = page(&format!(
                "<style>{css}</style><body><div><p><b id=a>x</b><i id=b>x</i></p>\
                 <p><b id=c>x</b><i>x</i></p><u>x</u></div>"
            ));
            rush_style::set_focus(None, false);
            let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
            let view = Rect::new(0.0, 0.0, 400.0, 300.0);
            let ids = ["a", "b", "c"].map(|k| Some(el(&p, k)));
            let mut seen = std::collections::BTreeSet::new();
            for (step, new) in [ids[0], ids[1], None, ids[2], ids[0], ids[2], None]
                .into_iter()
                .enumerate()
            {
                let mark = p.doc.journal_pos();
                let old = rush_style::focused();
                rush_style::set_focus(new, true);
                p.doc.touch_focus(old, new);
                for ch in p.doc.changes_since(mark).unwrap().to_vec() {
                    match ch {
                        rush_dom::Change::Attr { node, detail, .. } => {
                            l.invalidate_change(&p, node, detail.as_deref())
                        }
                        other => panic!("o foco não refaz a página: {other:?}"),
                    }
                }
                l.frame(&p, step as f64, view, &Mono);
                let want = rush_style::compute_styles(&p.doc, &p.sheets, &ctx(400.0, 300.0));
                let mut on = Vec::new();
                for x in p.doc.deep_nodes() {
                    assert_eq!(l.styles().get(x), want.get(x), "{css} passo {step}");
                    let top = want.get(x).map(|s| format!("{:?}", s.inset));
                    on.extend(top);
                }
                seen.insert(on);
            }
            rush_style::set_focus(None, false);
            assert!(seen.len() > 1, "a regra nunca valeu: {css}");
        }
    }

    /// Uma `@property` animada muda quem a usa, em qualquer propriedade.
    #[test]
    fn registered_properties_animate() {
        let mut p = page(
            "<style>@property --a { syntax: '<angle>'; inherits: true; initial-value: 0deg }\
             @property --n { syntax: '<integer>'; inherits: false; initial-value: 0 }\
             @property --c { syntax: '<color>'; inherits: true; initial-value: black }\
             @keyframes k { to { --a: 90deg; --n: 5 } } body { margin: 0 }\
             #a { animation: k 1s linear; z-index: var(--n); --c: red; transition: --c 1s linear }\
             #a.x { --c: blue } #b { height: 10px; rotate: var(--a); background: var(--c);\
             z-index: var(--n) }</style><div id=a><div id=b></div></div>",
        );
        let (a, b) = (el(&p, "a"), el(&p, "b"));
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        l.frame(&p, 500.0, view, &Mono);
        let now = |l: &Live| {
            let (a, b) = (l.styles().get(a).unwrap(), l.styles().get(b).unwrap());
            (a.z_index, b.z_index, b.rotate.round(), b.background)
        };
        let red = rush_gfx::Color::rgb(255, 0, 0);
        assert_eq!(now(&l), (Some(3), Some(0), 45.0, red));
        assert!(l.next_frame(500.0, view).is_some());
        p.doc.set_attr(a, "class", "x");
        l.invalidate_attr(&p, a, "class");
        l.frame(&p, 600.0, view, &Mono);
        let names: Vec<_> = l
            .effects()
            .into_iter()
            .map(|e| (e.transition, e.names))
            .collect();
        assert_eq!(
            names,
            [(true, vec!["--c".into()]), (false, vec!["k".into()])],
            "a transição de `--c` tem os seus eventos"
        );
        l.frame(&p, 1100.0, view, &Mono);
        let half = rush_gfx::Color::rgb(128, 0, 128);
        assert_eq!(now(&l), (Some(0), Some(0), 0.0, half), "acabou a animação");
        l.frame(&p, 1700.0, view, &Mono);
        l.frame(&p, 1701.0, view, &Mono);
        assert_eq!(now(&l).3, rush_gfx::Color::rgb(0, 0, 255));
        assert!(l.next_frame(1701.0, view).is_none());
    }

    #[test]
    fn width_animation_takes_slow_path() {
        let p = page(
            "<style>@keyframes w { from { width: 10px } to { width: 110px } }\
             #w { height: 10px; background: blue; animation: w 1s linear }</style><div id=w></div>",
        );
        let w = el(&p, "w");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let up = l.frame(&p, 500.0, view, &Mono);
        assert!(up.full);
        assert!((l.anchor(w).unwrap().rect.w - 60.0).abs() < 0.5);
        // Quadros seguintes respeitam o intervalo do caminho lento.
        let next = l.next_frame(500.0, view).unwrap();
        assert!(next >= 500.0 + 16.0 - 1e-6);
    }

    #[test]
    fn hover_and_animations_inside_a_component() {
        let mut p =
            page("<style>body{margin:0}</style><x-a style='display:block;height:20px'></x-a>");
        let host = p.doc.find_element("x-a").unwrap();
        let root = p.doc.create(rush_dom::NodeData::Document);
        let b = p.doc.create_element("b");
        p.doc.append(root, b);
        p.doc.set_shadow_root(host, root);
        let css = "b { display: block; height: 20px; animation: g 1s } b:hover { color: #0a0 }
                   @keyframes g { from { opacity: 0 } to { opacity: 1 } }";
        p.doc.set_adopted_css(root, Some(css.into()));
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        assert!(l.anchor(b).is_some(), "a caixa de dentro é conhecida");
        assert!(l.state.get(&b).is_some_and(|s| !s.tracks.is_empty()));
        let at = Some(((5.0, 5.0), (5.0, 5.0)));
        l.hover_at(&p, at, &Mono, 10.0).expect("hover");
        assert_eq!(l.styles().get(b).unwrap().color, Color::rgb(0, 0xaa, 0));
        l.hover_at(&p, None, &Mono, 20.0).expect("saiu");
        assert_eq!(l.styles().get(b).unwrap().color, Color::rgb(0, 0, 0));
    }

    #[test]
    fn box_shadow_hover_patches_without_layout() {
        let p = page(
            "<style>.card { width: 100px; height: 60px; background: white; }
             .card:hover { box-shadow: 0 8px 24px rgba(0,0,0,0.25); }</style>
             <div id=c class=card></div>",
        );
        let c = el(&p, "c");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let r = l.anchor(c).unwrap().rect;
        let pt = (r.x + 10.0, r.y + 10.0);
        let up = l
            .hover_at(&p, Some((pt, pt)), &Mono, 10.0)
            .expect("hover atualiza");
        assert!(
            !up.full,
            "box-shadow no hover deve remendar sem refazer layout"
        );
        assert!(!up.page.is_empty(), "área da sombra entra no dano");
        assert_eq!(l.stats.layouts, 1, "apenas o layout inicial");
    }

    #[test]
    fn js_style_animation_gets_a_layer_after_first_change() {
        // framer-motion e afins reescrevem `style` a cada quadro.
        let mut p =
            page("<div id=a style='width:100px;height:50px;background:red'></div><p>texto</p>");
        let a = el(&p, "a");
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        let set = |p: &mut Page, l: &mut Live, o: f32| {
            p.doc.set_attr(
                a,
                "style",
                &format!("width:100px;height:50px;background:red;opacity:{o}"),
            );
            l.invalidate_attr(p, a, "style");
        };
        // Primeira mudança: sem camada ainda, um layout que já a prepara.
        set(&mut p, &mut l, 0.9);
        assert!(l.frame(&p, 16.0, view, &Mono).full);
        let layouts = l.stats.layouts;
        assert!((find_layer(&l, a).expect("camada promovida").opacity - 0.9).abs() < 1e-4);
        // Seguintes: só remendo.
        for (i, o) in [0.7f32, 0.5, 0.3].into_iter().enumerate() {
            set(&mut p, &mut l, o);
            let up = l.frame(&p, 32.0 + 16.0 * i as f64, view, &Mono);
            assert!(!up.full, "quadro {i} sem layout");
            assert!((find_layer(&l, a).unwrap().opacity - o).abs() < 1e-4);
        }
        assert_eq!(l.stats.layouts, layouts);
    }

    #[test]
    fn removed_animated_node_stops_requesting_frames() {
        // Esqueleto de carregamento com animação, trocado pelo conteúdo.
        let mut p = page(
            "<style>@keyframes w { from { width: 10px } to { width: 110px } }\
             #s { height: 10px; background: blue; animation: w 1s linear infinite }</style>\
             <div id=box><div id=s></div></div>",
        );
        let (bx, sk) = (el(&p, "box"), el(&p, "s"));
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        assert!(l.next_frame(100.0, view).is_some());
        p.doc.detach(sk);
        l.invalidate_subtree(&p, bx);
        l.frame(&p, 200.0, view, &Mono);
        assert_eq!(l.next_frame(300.0, view), None, "nada mais anima");
    }

    #[test]
    fn faint_layer_skips_invisible_opacity_steps() {
        // Brilho de alfa 0,16 "respirando": passos de opacidade que mudam
        // menos de meio nível nos pixels não repintam.
        let p = page(
            "<style>@keyframes b { from { opacity: 1 } to { opacity: 0.7 } }\
             #g { width: 300px; height: 200px; background: rgba(249, 115, 22, 0.16);\
             animation: b 10s linear infinite }</style><div id=g></div>",
        );
        let mut l = Live::new(&p, 400.0, 300.0, &Mono, 0.0);
        let view = Rect::new(0.0, 0.0, 400.0, 300.0);
        l.frame(&p, 0.0, view, &Mono);
        // 16 ms = 0,00048 de opacidade: 0,02 nível de alfa nos pixels.
        let up = l.frame(&p, 16.0, view, &Mono);
        assert!(up.page.is_empty(), "{up:?}");
        // 1 s depois: 0,03 de opacidade, 1,2 nível — repinta.
        let up = l.frame(&p, 1016.0, view, &Mono);
        assert!(!up.page.is_empty());
    }
}
