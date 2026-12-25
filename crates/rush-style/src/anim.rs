//! Animações e transições CSS (CSS Animations 1, CSS Transitions 1).
//!
//! Este módulo cuida da parte "de estilo": valores computados de
//! `animation-*` e `transition-*` (e dos atalhos), funções de tempo
//! (`cubic-bezier`, `steps`, `linear()`), `@keyframes` resolvidos por
//! elemento, interpolação (cores pré-multiplicadas em sRGB, transformações
//! função a função ou por decomposição de matriz, filtros, sombras,
//! comprimentos) e amostragem num instante. O relógio do documento, o início
//! das transições quando o estilo muda e a aplicação dos valores amostrados
//! na display list ficam com quem desenha (`rush-engine`).
//!
//! Também guarda o estado de `:hover` usado pela cascata (ver
//! [`compute_styles_hover`]).

use std::cell::RefCell;
use std::sync::Arc;

use rush_css::{Keyframes, MediaEnv, Pseudo, Selector, Stylesheet, Value};
use rush_dom::{Document, NodeId};
use rush_gfx::{Affine, Color, Filter, Mat4, Shadow};

use crate::animatable::{self, Other, Rare};
use crate::registered::{self, VarId};
use crate::tracks::{Clock, Composite};
use crate::{BgPos, ComputedStyle, Len, LenCtx, StyleContext, Styles, TransformFn};

// ------------------------------------------------------------------ hover

thread_local! {
    /// Elementos em `:hover` durante um cálculo de estilos (ordenados).
    static HOVER: RefCell<Vec<NodeId>> = const { RefCell::new(Vec::new()) };
    /// Modo "todo elemento está em hover" (para achar quem é sensível).
    static HOVER_ALL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(crate) fn is_hovered(id: NodeId) -> bool {
    HOVER_ALL.with(|a| a.get()) || HOVER.with(|h| h.borrow().binary_search(&id).is_ok())
}

/// Quem está em `:hover` nesta thread, para repassar a outra.
pub(crate) fn hover_state() -> (Vec<NodeId>, bool) {
    (
        HOVER.with(|h| h.borrow().clone()),
        HOVER_ALL.with(|a| a.get()),
    )
}

pub(crate) fn set_hover_state((list, all): &(Vec<NodeId>, bool)) {
    HOVER.with(|h| h.borrow_mut().clone_from(list));
    HOVER_ALL.with(|a| a.set(*all));
}

/// Como [`crate::compute_styles`], com os elementos de `hovered` casando
/// `:hover`. Quem chama decide quem está sob o ponteiro (em geral, os
/// elementos sensíveis cuja caixa contém o ponteiro; ver
/// [`hover_sensitive`]).
pub fn compute_styles_hover(
    doc: &Document,
    author: &[Stylesheet],
    ctx: &StyleContext,
    hovered: &[NodeId],
) -> Styles {
    hovering(hovered, || crate::compute_styles(doc, author, ctx))
}

/// Elementos cujo estado de `:hover` pode mudar algum estilo: os que casam
/// (ignorando o próprio `:hover`) um seletor composto que tem `:hover`,
/// inclusive dentro de `:is()`/`:where()`/`:not()` (o `group-hover:` do
/// Tailwind marca o `.group`, não o alvo).
pub fn hover_sensitive(doc: &Document, author: &[Stylesheet], ctx: &StyleContext) -> Vec<NodeId> {
    HoverIndex::new(author).sensitive_in(doc, ctx, doc.descendants(NodeId::ROOT))
}

/// Compostos de `sel` que levam `:hover`.
fn hover_walk<'a>(sel: &'a Selector, out: &mut Vec<&'a rush_css::Compound>) {
    for c in &sel.compounds {
        hover_compound(c, out);
    }
}

fn hover_compound<'a>(c: &'a rush_css::Compound, out: &mut Vec<&'a rush_css::Compound>) {
    let mut has = false;
    for p in &c.pseudos {
        match p {
            Pseudo::Hover => has = true,
            Pseudo::Matches(l) | Pseudo::Where(l) | Pseudo::NotMatches(l) => {
                l.iter().for_each(|s| hover_walk(s, out))
            }
            Pseudo::Is(l) | Pseudo::Not(l) => l.iter().for_each(|c| hover_compound(c, out)),
            // `:host(:hover)`: quem muda é o host.
            Pseudo::Host(Some(l)) | Pseudo::HostContext(l) => {
                let mut inner = Vec::new();
                l.iter().for_each(|c| hover_compound(c, &mut inner));
                has |= !inner.is_empty();
            }
            _ => {}
        }
    }
    if has {
        out.push(c);
    }
}

/// Os compostos com `:hover` das folhas de um shadow root e, à parte, os dos
/// argumentos de `::slotted()` e o que vem depois de `::part()`.
pub(crate) fn shadow_hover_compounds(sheets: &[Stylesheet]) -> [Vec<rush_css::Compound>; 3] {
    let (mut own, mut slotted, mut part) = (Vec::new(), Vec::new(), Vec::new());
    for sel in sheets
        .iter()
        .flat_map(|s| s.rules.iter())
        .flat_map(|r| &r.selectors)
    {
        hover_walk(sel, &mut own);
        for c in &sel.subject().slotted {
            hover_compound(c, &mut slotted);
        }
        if let Some(p) = &sel.subject().part {
            hover_compound(&p.state, &mut part);
        }
    }
    let uniq = |list: Vec<&rush_css::Compound>| {
        let mut out: Vec<rush_css::Compound> = Vec::new();
        for c in list {
            if !out.contains(c) {
                out.push(c.clone());
            }
        }
        out
    };
    [own, slotted, part].map(uniq)
}

/// Elementos cujo `:hover` muda algo pelas folhas dos shadow roots: os de
/// dentro, os hosts e o que os slots receberam. `memo` é a do último cálculo.
pub fn shadow_hover_sensitive(doc: &Document, memo: &crate::StyleMemo) -> Vec<NodeId> {
    let mut out = Vec::new();
    HOVER_ALL.with(|a| a.set(true));
    for (&host, root) in doc.shadows() {
        let Some(sh) = memo.roots.get(root) else {
            continue;
        };
        let hit = |list: &[rush_css::Compound], n: NodeId| {
            doc.element(n).is_some() && list.iter().any(|c| crate::match_compound(doc, c, n))
        };
        if !sh.hover.is_empty() {
            crate::with_host(Some(host), || {
                out.extend(doc.descendants(*root).filter(|&n| hit(&sh.hover, n)));
                let host_rule =
                    |c: &rush_css::Compound| c.wants_host() && crate::match_compound(doc, c, host);
                if sh.hover.iter().any(host_rule) {
                    out.push(host);
                }
            });
        }
        if !sh.slotted_hover.is_empty() {
            out.extend(doc.children(host).filter(|&n| hit(&sh.slotted_hover, n)));
        }
    }
    let parts: Vec<&rush_css::Compound> = memo
        .roots
        .values()
        .chain(&memo.parts)
        .flat_map(|s| &s.part_hover)
        .collect();
    if !parts.is_empty() {
        for root in doc.shadows().values() {
            out.extend(doc.descendants(*root).filter(|&n| {
                doc.element(n).is_some_and(|e| e.attr("part").is_some())
                    && parts.iter().any(|c| crate::match_compound(doc, c, n))
            }));
        }
    }
    HOVER_ALL.with(|a| a.set(false));
    out.sort_unstable();
    out.dedup();
    out
}

/// Entre os que entraram ou saíram do hover, os que os shadow roots podem
/// ver: recalcular um deles recalcula o componente.
pub fn shadow_hover_affected(doc: &Document, flipped: &[NodeId]) -> Vec<NodeId> {
    if !doc.has_shadows() {
        return Vec::new();
    }
    flipped
        .iter()
        .copied()
        .filter(|&n| {
            doc.shadow_root(n).is_some()
                || doc.in_shadow_tree(n)
                || doc.parent(n).is_some_and(|p| doc.shadow_root(p).is_some())
        })
        .collect()
}

/// Como [`compute_styles_hover`], com a memória para [`restyle_hover`].
pub fn compute_styles_hover_memo(
    doc: &Document,
    author: &[Stylesheet],
    ctx: &StyleContext,
    hovered: &[NodeId],
) -> (Styles, crate::StyleMemo) {
    hovering(hovered, || crate::compute_styles_memo(doc, author, ctx))
}

/// Recalcula só `forced` (e quem depende deles) com os elementos de
/// `hovered` casando `:hover`. Ver [`crate::restyle`] e
/// [`HoverIndex::affected`].
pub fn restyle_hover(
    doc: &Document,
    author: &[Stylesheet],
    ctx: &StyleContext,
    styles: &mut Styles,
    memo: &mut crate::StyleMemo,
    hovered: &[NodeId],
    forced: &[NodeId],
) -> Vec<(NodeId, Arc<ComputedStyle>)> {
    hovering(hovered, || {
        crate::restyle(doc, author, ctx, styles, memo, forced)
    })
}

/// Roda `f` com os elementos de `hovered` casando `:hover`.
pub fn hovering<R>(hovered: &[NodeId], f: impl FnOnce() -> R) -> R {
    set_hover(hovered);
    let out = f();
    HOVER.with(|h| h.borrow_mut().clear());
    out
}

fn set_hover(hovered: &[NodeId]) {
    let mut set = hovered.to_vec();
    set.sort_unstable();
    set.dedup();
    HOVER.with(|h| *h.borrow_mut() = set);
}

/// Alcance de um `:hover` num seletor: quem pode mudar de estilo quando o
/// elemento entra ou sai do hover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reach {
    /// O próprio elemento (`a:hover`).
    Itself,
    /// Ele e os descendentes (`.group:hover .x`).
    Subtree,
    /// Os irmãos e os descendentes deles também (`.a:hover + .b`).
    Siblings,
}

#[derive(Clone, Debug, PartialEq)]
struct HoverRule {
    /// Composto que leva o `:hover` (o elemento que muda de estado).
    hovered: rush_css::Compound,
    /// Sujeito do seletor (o elemento que muda de estilo).
    subject: rush_css::Compound,
    reach: Reach,
}

/// Seletor com `:hover` de uma regra que o motor aplica sem layout.
#[derive(Clone, Debug, PartialEq)]
struct PaintRule {
    /// Inteiro: em `.carta:hover *` só quem está numa carta conta, não a
    /// página toda.
    sel: Selector,
    /// A regra muda opacidade, transformação ou filtro (o motor prepara uma
    /// camada para o sujeito, e o hover vira só remendo).
    layer: bool,
    /// A regra muda cores (texto, fundo, borda): o motor marca os itens do
    /// sujeito para remendar a cor.
    color: bool,
}

/// Índice dos seletores com `:hover`, para recalcular só os elementos que
/// um hover pode mudar (no lugar da cascata inteira, 30–60 ms nas páginas de
/// referência). Vale para todas as media queries: um superconjunto basta.
#[derive(Clone, Debug, Default)]
pub struct HoverIndex {
    rules: Vec<HoverRule>,
    /// As regras pelo sujeito e pelo composto com `:hover`.
    by_subject: Near,
    by_hovered: Near,
    paint: Vec<PaintRule>,
    by_painted: Near,
    /// Os compostos com `:hover`, cada um com a `@media` em volta.
    compounds: Vec<(rush_css::Compound, Option<Arc<rush_css::Media>>)>,
    by_compound: Near,
}

/// Compostos pelo que um elemento precisa ter para casar com eles (um id,
/// uma classe...), como o índice da cascata: um site em Tailwind tem centenas
/// de regras com `:hover`, e comparar cada elemento com todas custava até 1 s
/// quando milhares deles entravam de uma vez.
#[derive(Clone, Debug, Default)]
struct Near {
    id: Keyed,
    class: Keyed,
    tag: Keyed,
    attr: Keyed,
    root: Vec<u32>,
    any: Vec<u32>,
}

type Keyed = crate::fx::FxMap<Box<str>, Vec<u32>>;

impl Near {
    fn add(&mut self, c: &rush_css::Compound, i: u32) {
        let Some(list) = crate::buckets(c, &Default::default()) else {
            self.any.push(i);
            return;
        };
        for b in list {
            let v = match b {
                crate::Bucket::Id(k) => self.id.entry(k).or_default(),
                crate::Bucket::Class(k) => self.class.entry(k).or_default(),
                crate::Bucket::Tag(k) => self.tag.entry(k).or_default(),
                crate::Bucket::Attr(k) => self.attr.entry(k).or_default(),
                crate::Bucket::Root => &mut self.root,
            };
            v.push(i);
        }
    }

    /// Os que entrariam na mesma lista que `c`: um igual a ele está aqui.
    fn like(&self, c: &rush_css::Compound) -> &[u32] {
        let first = crate::buckets(c, &Default::default()).map(|l| l.into_iter().next());
        match first {
            None => Some(&self.any),
            Some(None) => None,
            Some(Some(b)) => match &b {
                crate::Bucket::Id(k) => self.id.get(k),
                crate::Bucket::Class(k) => self.class.get(k),
                crate::Bucket::Tag(k) => self.tag.get(k),
                crate::Bucket::Attr(k) => self.attr.get(k),
                crate::Bucket::Root => Some(&self.root),
            },
        }
        .map_or(&[], Vec::as_slice)
    }

    /// `f` com cada composto que `n` talvez case (um deles pode vir repetido)
    /// até ela devolver `true`.
    fn any(&self, doc: &Document, n: NodeId, mut f: impl FnMut(u32) -> bool) -> bool {
        let Some(el) = doc.element(n) else {
            return false;
        };
        let mut hit = |l: Option<&Vec<u32>>| l.is_some_and(|l| l.iter().any(|&i| f(i)));
        let root = !self.root.is_empty() && doc.parent(n) == Some(NodeId::ROOT);
        hit(Some(&self.any))
            || root && hit(Some(&self.root))
            || !self.id.is_empty() && el.id().is_some_and(|k| hit(self.id.get(k)))
            || !self.class.is_empty() && el.classes().any(|k| hit(self.class.get(k)))
            || hit(self.tag.get(&*el.tag))
            || !self.attr.is_empty() && el.attrs.iter().any(|a| hit(self.attr.get(&*a.name)))
    }
}

impl HoverIndex {
    pub fn new(author: &[Stylesheet]) -> HoverIndex {
        let mut out = HoverIndex::default();
        out.extend(author);
        out
    }

    /// Acrescenta as regras de folhas novas.
    pub fn extend(&mut self, author: &[Stylesheet]) {
        let mut sites = Vec::new();
        let mut inner = Vec::new();
        for sheet in author {
            for rule in sheet.rules.iter() {
                let layer = rule.declarations.iter().any(|d| {
                    core_props(&d.name).iter().any(|p| p.is_layer())
                        || (d.name.starts_with("--")
                            && ["translate", "scale", "rotate", "opacity", "blur", "skew"]
                                .iter()
                                .any(|w| d.name.contains(w)))
                });
                let color = rule.declarations.iter().any(|d| {
                    core_props(&d.name)
                        .iter()
                        .any(|p| p.is_color() || *p == Prop::BoxShadow)
                        || (d.name.starts_with("--") && d.name.contains("color"))
                });
                for sel in &rule.selectors {
                    hover_walk(sel, &mut inner);
                    for c in inner.drain(..) {
                        let entry = (c, &rule.media);
                        let old = self.by_compound.like(c).iter();
                        let known = old.map(|&i| &self.compounds[i as usize]);
                        if known.into_iter().any(|(o, m)| (o, m) == entry) {
                            continue;
                        }
                        self.by_compound.add(c, self.compounds.len() as u32);
                        self.compounds.push((c.clone(), rule.media.clone()));
                    }
                    sites.clear();
                    hover_sites(sel, &mut sites);
                    if !sites.is_empty() && (layer || color) {
                        let mut same = self.by_painted.like(sel.subject()).iter();
                        match same.find(|&&i| self.paint[i as usize].sel == *sel) {
                            Some(&i) => {
                                let o = &mut self.paint[i as usize];
                                o.layer |= layer;
                                o.color |= color;
                            }
                            None => {
                                self.by_painted.add(sel.subject(), self.paint.len() as u32);
                                self.paint.push(PaintRule {
                                    sel: sel.clone(),
                                    layer,
                                    color,
                                });
                            }
                        }
                    }
                    for &(c, reach) in &sites {
                        let r = HoverRule {
                            hovered: c.clone(),
                            subject: sel.subject().clone(),
                            reach,
                        };
                        let same = self.by_subject.like(&r.subject).iter().find(|&&i| {
                            let o = &self.rules[i as usize];
                            o.reach == r.reach && o.hovered == r.hovered && o.subject == r.subject
                        });
                        if same.is_none() {
                            let i = self.rules.len() as u32;
                            self.by_subject.add(&r.subject, i);
                            self.by_hovered.add(&r.hovered, i);
                            self.rules.push(r);
                        }
                    }
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Elementos que algum hover pode transformar, esmaecer ou filtrar, e os
    /// que ele pode mudar de cor (em ordem de documento): com camada e cores
    /// marcadas desde o layout, o hover só remenda a display list.
    pub fn paint_subjects(&self, doc: &Document) -> (Vec<NodeId>, Vec<NodeId>) {
        self.paint_subjects_in(doc, doc.descendants(NodeId::ROOT))
    }

    /// Como [`HoverIndex::paint_subjects`], só entre `nodes`.
    pub fn paint_subjects_in(
        &self,
        doc: &Document,
        nodes: impl Iterator<Item = NodeId>,
    ) -> (Vec<NodeId>, Vec<NodeId>) {
        let (mut layer, mut color) = (Vec::new(), Vec::new());
        if self.paint.is_empty() {
            return (layer, color);
        }
        for n in nodes {
            let (mut l, mut c) = (false, false);
            self.by_painted.any(doc, n, |i| {
                let r = &self.paint[i as usize];
                if (r.layer && !l || r.color && !c) && crate::static_selector(doc, &r.sel, n) {
                    l |= r.layer;
                    c |= r.color;
                }
                l && c
            });
            if l {
                layer.push(n);
            }
            if c {
                color.push(n);
            }
        }
        (layer, color)
    }

    /// Os de `nodes` cujo `:hover` pode mudar algum estilo.
    pub fn sensitive_in(
        &self,
        doc: &Document,
        ctx: &StyleContext,
        nodes: impl Iterator<Item = NodeId>,
    ) -> Vec<NodeId> {
        let env = MediaEnv {
            width: ctx.viewport_w,
            height: ctx.viewport_h,
            dark: ctx.dark,
        };
        let media = |(_, m): &(_, Option<Arc<rush_css::Media>>)| {
            m.as_ref().map_or(true, |m| m.matches(&env))
        };
        let on: Vec<bool> = self.compounds.iter().map(media).collect();
        if !on.contains(&true) {
            return Vec::new();
        }
        HOVER_ALL.with(|a| a.set(true));
        let hit = |i: u32, n| {
            on[i as usize] && crate::match_compound(doc, &self.compounds[i as usize].0, n)
        };
        let out = nodes
            .filter(|&n| self.by_compound.any(doc, n, |i| hit(i, n)))
            .collect();
        HOVER_ALL.with(|a| a.set(false));
        out
    }

    /// Elementos a recalcular quando os de `flipped` entram ou saem do
    /// hover (em ordem de documento).
    pub fn affected(&self, doc: &Document, flipped: &[NodeId]) -> Vec<NodeId> {
        let mut out = Vec::new();
        for &e in flipped {
            let mut itself = false;
            let mut deep: Vec<&HoverRule> = Vec::new();
            let mut wide = false;
            self.by_hovered.any(doc, e, |i| {
                let r = &self.rules[i as usize];
                if !crate::static_match(doc, &r.hovered, e) {
                    return false;
                }
                match r.reach {
                    Reach::Itself => itself = true,
                    Reach::Subtree => deep.push(r),
                    Reach::Siblings => {
                        wide = true;
                        deep.push(r);
                    }
                }
                false
            });
            if itself || !deep.is_empty() {
                out.push(e);
            }
            if deep.is_empty() {
                continue;
            }
            let root = if wide { doc.parent(e).unwrap_or(e) } else { e };
            for d in doc.descendants(root) {
                if doc.element(d).is_some()
                    && deep.iter().any(|r| crate::static_match(doc, &r.subject, d))
                {
                    out.push(d);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// Elementos a recalcular quando o `:active` dos de `changed` muda (ver
/// [`crate::state::set_pressed`]): os que alguma regra com `:active` alcança,
/// e não a vizinhança inteira. No YouTube apertar no vídeo recalculava o
/// player todo, e o `pause` esperava por isso.
pub fn pressed_affected(doc: &Document, author: &[Stylesheet], changed: &[NodeId]) -> Vec<NodeId> {
    if changed.is_empty() {
        return Vec::new();
    }
    let mut index = HoverIndex::default();
    let mut sites = Vec::new();
    for sel in author
        .iter()
        .flat_map(|s| s.rules.iter())
        .flat_map(|r| &r.selectors)
    {
        // `:has(:active)` muda quem está em volta: aí vale a vizinhança.
        if crate::state::active_in_has(sel) {
            return crate::states_affected(doc, changed);
        }
        sites.clear();
        state_sites(sel, &Pseudo::Active, &mut sites);
        for &(c, reach) in &sites {
            index.by_hovered.add(c, index.rules.len() as u32);
            index.rules.push(HoverRule {
                hovered: c.clone(),
                subject: sel.subject().clone(),
                reach,
            });
        }
    }
    let mut out = index.affected(doc, changed);
    out.extend(shadow_hover_affected(doc, changed));
    out.sort_unstable();
    out.dedup();
    out
}

/// Onde há `:hover` em `sel`: o composto que o leva e o alcance.
fn hover_sites<'a>(sel: &'a Selector, out: &mut Vec<(&'a rush_css::Compound, Reach)>) {
    state_sites(sel, &Pseudo::Hover, out)
}

/// Como [`hover_sites`], com a pseudo-classe de estado `want`.
fn state_sites<'a>(
    sel: &'a Selector,
    want: &Pseudo,
    out: &mut Vec<(&'a rush_css::Compound, Reach)>,
) {
    let n = sel.compounds.len();
    for (k, c) in sel.compounds.iter().enumerate() {
        let after = &sel.combinators[k.min(sel.combinators.len())..];
        let pos = if k + 1 == n {
            Reach::Itself
        } else if after.iter().any(|c| {
            matches!(
                c,
                rush_css::Combinator::NextSibling | rush_css::Combinator::SubsequentSibling
            )
        }) {
            Reach::Siblings
        } else {
            Reach::Subtree
        };
        compound_sites(c, pos, want, out);
    }
}

fn compound_sites<'a>(
    c: &'a rush_css::Compound,
    pos: Reach,
    want: &Pseudo,
    out: &mut Vec<(&'a rush_css::Compound, Reach)>,
) {
    for p in &c.pseudos {
        match p {
            p if p == want => out.push((c, pos)),
            Pseudo::Is(l) | Pseudo::Not(l) => {
                l.iter().for_each(|c| compound_sites(c, pos, want, out))
            }
            Pseudo::Matches(l) | Pseudo::Where(l) | Pseudo::NotMatches(l) => {
                // Seletor aninhado: o sujeito dele é o elemento na posição
                // de `c`; o alcance soma os dois.
                for s in l {
                    let mut inner = Vec::new();
                    state_sites(s, want, &mut inner);
                    out.extend(inner.into_iter().map(|(h, r)| (h, r.max(pos))));
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------- funções de tempo

/// Onde ficam os saltos de `steps()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPos {
    JumpStart,
    JumpEnd,
    JumpNone,
    JumpBoth,
}

/// Função de tempo (`<easing-function>`).
#[derive(Clone, Debug, PartialEq)]
pub enum Timing {
    Linear,
    CubicBezier(f32, f32, f32, f32),
    Steps(u32, StepPos),
    /// `linear(...)`: pontos (entrada, saída) com entradas não decrescentes.
    Points(Arc<[(f32, f32)]>),
}

impl Default for Timing {
    fn default() -> Self {
        Timing::EASE
    }
}

impl std::fmt::Display for Timing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Timing::Linear => f.write_str("linear"),
            Timing::CubicBezier(a, b, c, d) => match (*a, *b, *c, *d) {
                (0.25, 0.1, 0.25, 1.0) => f.write_str("ease"),
                (0.42, 0.0, 1.0, 1.0) => f.write_str("ease-in"),
                (0.0, 0.0, 0.58, 1.0) => f.write_str("ease-out"),
                (0.42, 0.0, 0.58, 1.0) => f.write_str("ease-in-out"),
                _ => write!(f, "cubic-bezier({a}, {b}, {c}, {d})"),
            },
            Timing::Steps(n, at) => match at {
                StepPos::JumpStart => write!(f, "steps({n}, start)"),
                StepPos::JumpEnd => write!(f, "steps({n})"),
                StepPos::JumpNone => write!(f, "steps({n}, jump-none)"),
                StepPos::JumpBoth => write!(f, "steps({n}, jump-both)"),
            },
            Timing::Points(l) => {
                f.write_str("linear(")?;
                for (i, (x, y)) in l.iter().enumerate() {
                    let sep = if i > 0 { ", " } else { "" };
                    write!(f, "{sep}{y} {}%", x * 100.0)?;
                }
                f.write_str(")")
            }
        }
    }
}

impl Timing {
    pub const EASE: Timing = Timing::CubicBezier(0.25, 0.1, 0.25, 1.0);

    /// Saída da função para o progresso `x` (0..=1; a saída pode passar de
    /// 0..=1 em curvas com "estilingue").
    pub fn eval(&self, x: f32) -> f32 {
        match self {
            Timing::Linear => x,
            Timing::CubicBezier(x1, y1, x2, y2) => bezier(*x1, *y1, *x2, *y2, x),
            Timing::Steps(n, pos) => steps(*n, *pos, x),
            Timing::Points(p) => linear_points(p, x),
        }
    }

    /// Interpreta um valor (`ease-in`, `cubic-bezier(...)`, `steps(4, end)`,
    /// `linear(0, .5 25%, 1)`).
    pub fn parse(v: &Value) -> Option<Timing> {
        match v {
            Value::Ident(k) => Some(match k.to_ascii_lowercase().as_str() {
                "linear" => Timing::Linear,
                "ease" => Timing::EASE,
                "ease-in" => Timing::CubicBezier(0.42, 0.0, 1.0, 1.0),
                "ease-out" => Timing::CubicBezier(0.0, 0.0, 0.58, 1.0),
                "ease-in-out" => Timing::CubicBezier(0.42, 0.0, 0.58, 1.0),
                "step-start" => Timing::Steps(1, StepPos::JumpStart),
                "step-end" => Timing::Steps(1, StepPos::JumpEnd),
                _ => return None,
            }),
            Value::Func(name, args) => {
                let parts: Vec<&[Value]> = args.split(|a| *a == Value::Comma).collect();
                match name.to_ascii_lowercase().as_str() {
                    "cubic-bezier" => {
                        let n: Vec<f32> = parts
                            .iter()
                            .filter_map(|p| match p {
                                [Value::Number(n)] => Some(*n),
                                _ => None,
                            })
                            .collect();
                        if n.len() != 4 || parts.len() != 4 || !(0.0..=1.0).contains(&n[0]) {
                            return None;
                        }
                        if !(0.0..=1.0).contains(&n[2]) {
                            return None;
                        }
                        Some(Timing::CubicBezier(n[0], n[1], n[2], n[3]))
                    }
                    "steps" => {
                        let n = match parts.first()? {
                            [Value::Number(n)] if *n >= 1.0 => *n as u32,
                            _ => return None,
                        };
                        let pos = match parts.get(1) {
                            None => StepPos::JumpEnd,
                            Some([Value::Ident(k)]) => match k.to_ascii_lowercase().as_str() {
                                "jump-start" | "start" => StepPos::JumpStart,
                                "jump-end" | "end" => StepPos::JumpEnd,
                                "jump-none" => StepPos::JumpNone,
                                "jump-both" => StepPos::JumpBoth,
                                _ => return None,
                            },
                            _ => return None,
                        };
                        if pos == StepPos::JumpNone && n < 2 {
                            return None;
                        }
                        Some(Timing::Steps(n, pos))
                    }
                    "linear" => linear_fn(&parts),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// `cubic-bezier(x1, y1, x2, y2)` em `x`: acha `t` com Newton (e bisseção
/// quando a derivada some) e devolve `y(t)`.
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    if x <= 0.0 {
        // Extrapolação pela tangente inicial (curvas que saem de 0..=1).
        return if x1 > 0.0 {
            y1 / x1 * x
        } else if y1 == 0.0 && x2 > 0.0 {
            y2 / x2 * x
        } else {
            0.0
        };
    }
    if x >= 1.0 {
        return if x2 < 1.0 {
            1.0 + (y2 - 1.0) / (x2 - 1.0) * (x - 1.0)
        } else if y2 == 1.0 && x1 < 1.0 {
            1.0 + (y1 - 1.0) / (x1 - 1.0) * (x - 1.0)
        } else {
            1.0
        };
    }
    let (x1, y1, x2, y2) = (x1 as f64, y1 as f64, x2 as f64, y2 as f64);
    let x = x as f64;
    // Coeficientes do polinômio: B(t) = ((a t + b) t + c) t.
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;
    let sx = |t: f64| ((ax * t + bx) * t + cx) * t;
    let dx = |t: f64| (3.0 * ax * t + 2.0 * bx) * t + cx;
    let mut t = x;
    let mut solved = false;
    for _ in 0..8 {
        let err = sx(t) - x;
        if err.abs() < 1e-7 {
            solved = true;
            break;
        }
        let d = dx(t);
        if d.abs() < 1e-6 {
            break;
        }
        t -= err / d;
    }
    if !solved || !(0.0..=1.0).contains(&t) {
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        t = x;
        for _ in 0..40 {
            let v = sx(t);
            if (v - x).abs() < 1e-7 {
                break;
            }
            if v < x {
                lo = t;
            } else {
                hi = t;
            }
            t = (lo + hi) / 2.0;
        }
    }
    (((ay * t + by) * t + cy) * t) as f32
}

fn steps(n: u32, pos: StepPos, x: f32) -> f32 {
    let n = n.max(1) as f32;
    let mut cur = (x * n).floor();
    if matches!(pos, StepPos::JumpStart | StepPos::JumpBoth) {
        cur += 1.0;
    }
    let jumps = match pos {
        StepPos::JumpStart | StepPos::JumpEnd => n,
        StepPos::JumpNone => n - 1.0,
        StepPos::JumpBoth => n + 1.0,
    };
    if x >= 0.0 && cur < 0.0 {
        cur = 0.0;
    }
    if x <= 1.0 && cur > jumps {
        cur = jumps;
    }
    cur / jumps
}

/// `linear(saída [entrada [entrada]], ...)`.
fn linear_fn(parts: &[&[Value]]) -> Option<Timing> {
    // (saída, entrada opcional)
    let mut pts: Vec<(f32, Option<f32>)> = Vec::new();
    for p in parts {
        let mut out = None;
        let mut ins = Vec::new();
        for v in p.iter() {
            match v {
                Value::Number(n) if out.is_none() => out = Some(*n),
                Value::Percent(q) => ins.push(q / 100.0),
                _ => return None,
            }
        }
        let out = out?;
        match ins.as_slice() {
            [] => pts.push((out, None)),
            [a] => pts.push((out, Some(*a))),
            [a, b] => {
                pts.push((out, Some(*a)));
                pts.push((out, Some(*b)));
            }
            _ => return None,
        }
    }
    if pts.len() < 2 {
        return None;
    }
    // Primeira entrada padrão 0, última 1; nunca decrescem.
    if pts[0].1.is_none() {
        pts[0].1 = Some(0.0);
    }
    let last = pts.len() - 1;
    if pts[last].1.is_none() {
        pts[last].1 = Some(1.0f32.max(pts.iter().filter_map(|p| p.1).fold(0.0, f32::max)));
    }
    let mut max = f32::MIN;
    for p in pts.iter_mut() {
        if let Some(i) = &mut p.1 {
            if *i < max {
                *i = max;
            }
            max = *i;
        }
    }
    // Entradas que faltam: espaçadas por igual entre as vizinhas conhecidas.
    let mut i = 0;
    while i < pts.len() {
        if pts[i].1.is_some() {
            i += 1;
            continue;
        }
        let a = i - 1;
        let mut b = i;
        while pts[b].1.is_none() {
            b += 1;
        }
        let (ia, ib) = (pts[a].1.unwrap_or(0.0), pts[b].1.unwrap_or(1.0));
        for (k, p) in pts.iter_mut().enumerate().take(b).skip(a + 1) {
            p.1 = Some(ia + (ib - ia) * (k - a) as f32 / (b - a) as f32);
        }
        i = b;
    }
    let list: Vec<(f32, f32)> = pts
        .into_iter()
        .map(|(o, i)| (i.unwrap_or(0.0), o))
        .collect();
    Some(Timing::Points(list.into()))
}

fn linear_points(p: &[(f32, f32)], x: f32) -> f32 {
    if p.is_empty() {
        return x;
    }
    // Último ponto com entrada <= x (empates: o último), e o seguinte.
    let idx = p.iter().rposition(|&(i, _)| i <= x);
    let (a, b) = match idx {
        None => (0, 1.min(p.len() - 1)),
        Some(k) if k + 1 >= p.len() => (p.len().saturating_sub(2), p.len() - 1),
        Some(k) => (k, k + 1),
    };
    let ((ia, oa), (ib, ob)) = (p[a], p[b]);
    if (ib - ia).abs() < 1e-9 {
        return if x < ia { oa } else { ob };
    }
    oa + (ob - oa) * (x - ia) / (ib - ia)
}

// ------------------------------------------------- valores de animation-*

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Direction {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FillMode {
    #[default]
    None,
    Forwards,
    Backwards,
    Both,
}

/// Uma animação já combinada das listas de `animation-*`.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationSpec {
    pub name: Arc<str>,
    /// ms.
    pub duration: f32,
    pub timing: Timing,
    /// ms (pode ser negativo: começa no meio).
    pub delay: f32,
    /// `infinite` = `f32::INFINITY`.
    pub iterations: f32,
    pub direction: Direction,
    pub fill: FillMode,
    pub paused: bool,
    pub composite: Composite,
    /// Só o script muda: em que ponto da repetição começa, e a espera (ms)
    /// depois do fim.
    pub iteration_start: f32,
    pub end_delay: f32,
}

/// Fase de uma animação num instante.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// Antes de começar (durante o `delay`).
    Before,
    /// Rodando: progresso da iteração (0..=1, já com a direção).
    Active(f32),
    /// Terminou.
    After,
}

impl AnimationSpec {
    /// Duração ativa (todas as iterações), em ms.
    pub fn active_duration(&self) -> f32 {
        if self.duration <= 0.0 || self.iterations <= 0.0 {
            0.0
        } else {
            self.duration * self.iterations
        }
    }

    /// Fim de tudo, em ms desde o início (infinito: não acaba).
    pub fn end(&self) -> f64 {
        f64::from(self.delay + self.active_duration() + self.end_delay).max(0.0)
    }

    /// Fase em `elapsed` ms desde o início da animação. Andando para trás
    /// (`back`), cada instante de virada é da fase de antes.
    pub fn phase(&self, elapsed: f32, back: bool) -> Phase {
        let local = elapsed - self.delay;
        let active = self.active_duration();
        if local < 0.0 || back && local == 0.0 {
            Phase::Before
        } else if local > active || !back && local == active {
            Phase::After
        } else {
            let at = local / self.duration + self.iteration_start;
            Phase::Active(self.directed(at, local == active))
        }
    }

    /// Progresso da iteração (0..=1) com efeito em `elapsed` ms, levando em
    /// conta `fill-mode`; `None` = a animação não afeta o estilo agora.
    pub fn progress(&self, elapsed: f32, back: bool) -> Option<f32> {
        let start = self.iteration_start;
        match self.phase(elapsed, back) {
            Phase::Active(p) => Some(p),
            Phase::Before => matches!(self.fill, FillMode::Backwards | FillMode::Both)
                .then(|| self.directed(start, false)),
            Phase::After => matches!(self.fill, FillMode::Forwards | FillMode::Both)
                .then(|| self.directed(self.iterations + start, self.iterations > 0.0)),
        }
    }

    /// Progresso global (em iterações, ex.: 2.25) → progresso da iteração
    /// com a direção aplicada. `at_end`: terminou exatamente no fim de uma
    /// iteração, que conta como 1 dela (e não 0 da seguinte).
    fn directed(&self, overall: f32, at_end: bool) -> f32 {
        let (mut it, mut p) = (overall.floor(), overall.fract());
        if at_end && p == 0.0 && overall > 0.0 {
            p = 1.0;
            it -= 1.0;
        }
        let odd = (it as i64).rem_euclid(2) == 1;
        let rev = match self.direction {
            Direction::Normal => false,
            Direction::Reverse => true,
            Direction::Alternate => odd,
            Direction::AlternateReverse => !odd,
        };
        if rev {
            1.0 - p
        } else {
            p
        }
    }
}

/// Listas de `animation-*` como declaradas (o comprimento de `names`
/// manda; as outras se repetem).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AnimationLists {
    pub names: Vec<Arc<str>>,
    pub durations: Vec<f32>,
    pub timings: Vec<Timing>,
    pub delays: Vec<f32>,
    pub iterations: Vec<f32>,
    pub directions: Vec<Direction>,
    pub fills: Vec<FillMode>,
    pub paused: Vec<bool>,
    pub composites: Vec<Composite>,
}

/// Valor computado de `animation`: as listas e os `@keyframes` resolvidos
/// para o elemento (um por nome; `None` se não existe).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Animations {
    pub lists: AnimationLists,
    pub sets: Vec<Option<Arc<KeyframeSet>>>,
}

fn cyc<T: Clone>(v: &[T], i: usize, d: T) -> T {
    if v.is_empty() {
        d
    } else {
        v[i % v.len()].clone()
    }
}

impl Animations {
    /// As animações com `@keyframes` existentes, com o índice na lista.
    pub fn specs(&self) -> Vec<(usize, AnimationSpec, Arc<KeyframeSet>)> {
        let l = &self.lists;
        let mut out = Vec::new();
        for (i, name) in l.names.iter().enumerate() {
            let Some(Some(set)) = self.sets.get(i) else {
                continue;
            };
            out.push((
                i,
                AnimationSpec {
                    name: name.clone(),
                    duration: cyc(&l.durations, i, 0.0),
                    timing: cyc(&l.timings, i, Timing::EASE),
                    delay: cyc(&l.delays, i, 0.0),
                    iterations: cyc(&l.iterations, i, 1.0),
                    direction: cyc(&l.directions, i, Direction::Normal),
                    fill: cyc(&l.fills, i, FillMode::None),
                    paused: cyc(&l.paused, i, false),
                    composite: cyc(&l.composites, i, Composite::Replace),
                    iteration_start: 0.0,
                    end_delay: 0.0,
                },
                set.clone(),
            ));
        }
        out
    }
}

/// Listas de `transition-*`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TransitionLists {
    /// Nomes de propriedade (`all`, `opacity`...); `none` vira lista vazia.
    pub props: Vec<Arc<str>>,
    pub durations: Vec<f32>,
    pub timings: Vec<Timing>,
    pub delays: Vec<f32>,
    /// `transition-behavior: allow-discrete`.
    pub discrete: Vec<bool>,
    /// As propriedades registradas da lista, com o valor no elemento.
    pub vars: Vec<(VarId, Arc<[Value]>)>,
}

/// Parâmetros de transição de uma propriedade.
#[derive(Clone, Debug, PartialEq)]
pub struct TransitionSpec {
    pub duration: f32,
    pub delay: f32,
    pub timing: Timing,
    /// Vale também para valores sem meio do caminho.
    pub discrete: bool,
}

impl TransitionLists {
    /// A lista com os valores das propriedades registradas que ela cita.
    pub(crate) fn bind(
        self: &Arc<Self>,
        value: &dyn Fn(&str) -> Option<Vec<Value>>,
    ) -> Arc<TransitionLists> {
        let names = self.props.iter().filter(|n| n.starts_with("--"));
        let vars: Vec<_> = names
            .filter_map(|n| Some((VarId::of(n)?, value(n)?.into())))
            .collect();
        if vars == self.vars {
            return self.clone();
        }
        let mut l = (**self).clone();
        l.vars = vars;
        Arc::new(l)
    }

    /// Parâmetros para `p` (a última entrada que cobre a propriedade vale).
    pub fn spec_for(&self, p: Prop) -> Option<TransitionSpec> {
        let i = self.props.iter().rposition(|n| covers(n, p))?;
        Some(TransitionSpec {
            duration: cyc(&self.durations, i, 0.0),
            delay: cyc(&self.delays, i, 0.0),
            timing: cyc(&self.timings, i, Timing::EASE),
            discrete: cyc(&self.discrete, i, false),
        })
    }

    /// Alguma propriedade que satisfaz `pred` transiciona (duração > 0)?
    pub fn any_for(&self, pred: impl Fn(Prop) -> bool) -> bool {
        Prop::ALL
            .iter()
            .any(|&p| pred(p) && self.spec_for(p).is_some_and(|s| s.duration > 0.0))
    }
}

fn time_ms(v: &Value) -> Option<f32> {
    match v {
        Value::Dim(n, u) if u.eq_ignore_ascii_case("s") => Some(n * 1000.0),
        Value::Dim(n, u) if u.eq_ignore_ascii_case("ms") => Some(*n),
        Value::Number(n) if *n == 0.0 => Some(0.0),
        _ => None,
    }
}

fn kw_direction(k: &str) -> Option<Direction> {
    Some(match k {
        "normal" => Direction::Normal,
        "reverse" => Direction::Reverse,
        "alternate" => Direction::Alternate,
        "alternate-reverse" => Direction::AlternateReverse,
        _ => return None,
    })
}

pub fn kw_composite(k: &str) -> Option<Composite> {
    Some(match k.to_ascii_lowercase().as_str() {
        "replace" => Composite::Replace,
        "add" => Composite::Add,
        "accumulate" => Composite::Accumulate,
        _ => return None,
    })
}

fn kw_fill(k: &str) -> Option<FillMode> {
    Some(match k {
        "none" => FillMode::None,
        "forwards" => FillMode::Forwards,
        "backwards" => FillMode::Backwards,
        "both" => FillMode::Both,
        _ => return None,
    })
}

/// `transition-behavior`: `allow-discrete`?
fn kw_behavior(k: &str) -> Option<bool> {
    match k {
        "normal" => Some(false),
        "allow-discrete" => Some(true),
        _ => None,
    }
}

fn iteration(v: &Value) -> Option<f32> {
    match v {
        Value::Number(n) if *n >= 0.0 => Some(*n),
        Value::Ident(k) if k.eq_ignore_ascii_case("infinite") => Some(f32::INFINITY),
        _ => None,
    }
}

/// Divide uma lista separada por vírgulas.
fn layers(vals: &[Value]) -> Vec<&[Value]> {
    vals.split(|v| *v == Value::Comma).collect()
}

/// Uma lista de um só tipo por camada (`animation-duration: 1s, 2s`).
fn list_of<T>(vals: &[Value], f: impl Fn(&Value) -> Option<T>) -> Option<Vec<T>> {
    layers(vals)
        .into_iter()
        .map(|l| match l {
            [v] => f(v),
            _ => None,
        })
        .collect()
}

fn animation_shorthand(vals: &[Value]) -> Option<AnimationLists> {
    let mut l = AnimationLists::default();
    for layer in layers(vals) {
        let (mut dur, mut delay, mut timing, mut iters) = (None, None, None, None);
        let (mut dir, mut fill, mut play, mut name) = (None, None, None, None);
        for v in layer {
            if let Some(t) = time_ms(v) {
                if dur.is_none() {
                    dur = Some(t.max(0.0));
                } else if delay.is_none() {
                    delay = Some(t);
                } else {
                    return None;
                }
                continue;
            }
            if timing.is_none() {
                if let Some(t) = Timing::parse(v) {
                    timing = Some(t);
                    continue;
                }
            }
            if iters.is_none() {
                if let Some(n) = iteration(v) {
                    iters = Some(n);
                    continue;
                }
            }
            if let Value::Ident(k) = v {
                let k = k.to_ascii_lowercase();
                if dir.is_none() {
                    if let Some(d) = kw_direction(&k) {
                        dir = Some(d);
                        continue;
                    }
                }
                if fill.is_none() {
                    if let Some(f) = kw_fill(&k) {
                        fill = Some(f);
                        continue;
                    }
                }
                if play.is_none() && (k == "running" || k == "paused") {
                    play = Some(k == "paused");
                    continue;
                }
            }
            match v {
                Value::Ident(n) | Value::Str(n) if name.is_none() => name = Some(n.clone()),
                _ => return None,
            }
        }
        let name: Arc<str> = name.map_or_else(|| "none".into(), |n| Arc::from(&*n));
        l.names.push(name);
        l.durations.push(dur.unwrap_or(0.0));
        l.timings.push(timing.unwrap_or(Timing::EASE));
        l.delays.push(delay.unwrap_or(0.0));
        l.iterations.push(iters.unwrap_or(1.0));
        l.directions.push(dir.unwrap_or_default());
        l.fills.push(fill.unwrap_or_default());
        l.paused.push(play.unwrap_or(false));
    }
    Some(l)
}

fn transition_shorthand(vals: &[Value]) -> Option<TransitionLists> {
    let mut l = TransitionLists::default();
    let mut none = false;
    for layer in layers(vals) {
        let (mut prop, mut dur, mut delay, mut timing) = (None, None, None, None);
        let mut discrete = None;
        for v in layer {
            if let Some(t) = time_ms(v) {
                if dur.is_none() {
                    dur = Some(t.max(0.0));
                } else if delay.is_none() {
                    delay = Some(t);
                } else {
                    return None;
                }
                continue;
            }
            if timing.is_none() {
                if let Some(t) = Timing::parse(v) {
                    timing = Some(t);
                    continue;
                }
            }
            let Value::Ident(k) = v else { return None };
            let k = k.to_ascii_lowercase();
            match kw_behavior(&k) {
                Some(b) if discrete.is_none() => discrete = Some(b),
                None if prop.is_none() => prop = Some(k),
                _ => return None,
            }
        }
        let prop = prop.unwrap_or_else(|| "all".into());
        if prop == "none" {
            none = true;
            continue;
        }
        l.props.push(prop.into());
        l.durations.push(dur.unwrap_or(0.0));
        l.timings.push(timing.unwrap_or(Timing::EASE));
        l.delays.push(delay.unwrap_or(0.0));
        l.discrete.push(discrete.unwrap_or(false));
    }
    if none && !l.props.is_empty() {
        return None; // `none` só vale sozinho
    }
    Some(l)
}

/// Gancho da cascata: aplica `animation*` / `transition*`. Devolve `true`
/// se a propriedade é deste módulo (válida ou não).
pub(crate) fn apply(
    s: &mut ComputedStyle,
    name: &str,
    vals: &[Value],
    parent: Option<&ComputedStyle>,
) -> bool {
    let is_anim = name.starts_with("animation");
    let is_trans = name.starts_with("transition");
    if !is_anim && !is_trans {
        return false;
    }
    if let [Value::Ident(k)] = vals {
        let k = k.to_ascii_lowercase();
        if matches!(
            k.as_str(),
            "inherit" | "initial" | "unset" | "revert" | "revert-layer"
        ) {
            let src = if k == "inherit" { parent } else { None };
            if is_anim {
                s.animation = src.and_then(|p| p.animation.clone());
            } else {
                s.transition = src.and_then(|p| p.transition.clone());
            }
            return true;
        }
    }
    if is_anim {
        let mut a = s.animation.as_deref().cloned().unwrap_or_default();
        let l = &mut a.lists;
        let ok = match name {
            "animation" => animation_shorthand(vals).map(|n| *l = n).is_some(),
            "animation-name" => list_of(vals, |v| match v {
                Value::Ident(n) | Value::Str(n) => Some(Arc::<str>::from(&**n)),
                _ => None,
            })
            .map(|n| l.names = n)
            .is_some(),
            "animation-duration" => list_of(vals, |v| time_ms(v).map(|t| t.max(0.0)))
                .map(|n| l.durations = n)
                .is_some(),
            "animation-timing-function" => list_of(vals, Timing::parse)
                .map(|n| l.timings = n)
                .is_some(),
            "animation-delay" => list_of(vals, time_ms).map(|n| l.delays = n).is_some(),
            "animation-iteration-count" => {
                list_of(vals, iteration).map(|n| l.iterations = n).is_some()
            }
            "animation-direction" => {
                list_of(vals, |v| kw_direction(&v.ident()?.to_ascii_lowercase()))
                    .map(|n| l.directions = n)
                    .is_some()
            }
            "animation-fill-mode" => list_of(vals, |v| kw_fill(&v.ident()?.to_ascii_lowercase()))
                .map(|n| l.fills = n)
                .is_some(),
            "animation-composition" => list_of(vals, |v| kw_composite(v.ident()?))
                .map(|n| l.composites = n)
                .is_some(),
            "animation-play-state" => {
                list_of(vals, |v| match v.ident()?.to_ascii_lowercase().as_str() {
                    "paused" => Some(true),
                    "running" => Some(false),
                    _ => None,
                })
                .map(|n| l.paused = n)
                .is_some()
            }
            _ => false,
        };
        if ok {
            let names = &a.lists.names;
            let none = !names.is_empty() && names.iter().all(|n| n.eq_ignore_ascii_case("none"));
            s.animation = (!none).then(|| Arc::new(a));
        }
    } else {
        let mut t = s.transition.as_deref().cloned().unwrap_or_default();
        let ok = match name {
            "transition" => transition_shorthand(vals).map(|n| t = n).is_some(),
            "transition-property" => list_of(vals, |v| v.ident().map(|k| k.to_ascii_lowercase()))
                .map(|n| {
                    t.props = if n.len() == 1 && n[0] == "none" {
                        Vec::new()
                    } else {
                        n.into_iter().map(Into::into).collect()
                    }
                })
                .is_some(),
            "transition-duration" => list_of(vals, |v| time_ms(v).map(|t| t.max(0.0)))
                .map(|n| t.durations = n)
                .is_some(),
            "transition-timing-function" => list_of(vals, Timing::parse)
                .map(|n| t.timings = n)
                .is_some(),
            "transition-delay" => list_of(vals, time_ms).map(|n| t.delays = n).is_some(),
            "transition-behavior" => {
                list_of(vals, |v| kw_behavior(&v.ident()?.to_ascii_lowercase()))
                    .map(|n| t.discrete = n)
                    .is_some()
            }
            _ => false,
        };
        if ok {
            s.transition = Some(Arc::new(t));
        }
    }
    true
}

// ------------------------------------------------ propriedades animáveis

/// Propriedades que o Rush anima.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Prop {
    Opacity,
    Transform,
    Translate,
    Scale,
    Rotate,
    Filter,
    Color,
    BackgroundColor,
    BorderColor,
    BoxShadow,
    Width,
    Height,
    Top,
    Right,
    Bottom,
    Left,
    /// `background-position` (todas as camadas de fundo).
    BackgroundPosition,
    /// As que só o layout aplica (ver [`Other`]).
    Other(Other),
    /// Uma propriedade personalizada. O valor não vai para o estilo: entra
    /// na cascata (`registered::with_animated`).
    Var(VarId),
}

impl Prop {
    /// As que têm caminho próprio na pintura (sem as de [`Prop::Other`]).
    pub const ALL: [Prop; 17] = [
        Prop::Opacity,
        Prop::Transform,
        Prop::Translate,
        Prop::Scale,
        Prop::Rotate,
        Prop::Filter,
        Prop::Color,
        Prop::BackgroundColor,
        Prop::BorderColor,
        Prop::BoxShadow,
        Prop::Width,
        Prop::Height,
        Prop::Top,
        Prop::Right,
        Prop::Bottom,
        Prop::Left,
        Prop::BackgroundPosition,
    ];

    /// Muda tamanho ou posição de caixas: precisa refazer o layout.
    pub fn needs_layout(self) -> bool {
        matches!(
            self,
            Prop::Width
                | Prop::Height
                | Prop::Top
                | Prop::Right
                | Prop::Bottom
                | Prop::Left
                | Prop::Other(_)
        )
    }

    /// Composta numa camada (opacidade, transformação, filtro): dá para
    /// mudar na display list sem layout.
    pub fn is_layer(self) -> bool {
        matches!(
            self,
            Prop::Opacity
                | Prop::Transform
                | Prop::Translate
                | Prop::Scale
                | Prop::Rotate
                | Prop::Filter
        )
    }

    /// Remendável na display list sem layout: camadas, cores, posição
    /// dos ladrilhos de fundo e sombras (`box-shadow`).
    pub fn is_patchable(self) -> bool {
        self.is_layer()
            || self.is_color()
            || self == Prop::BackgroundPosition
            || self == Prop::BoxShadow
            || matches!(self, Prop::Var(_))
    }

    /// Só cor de itens já existentes (fundo, texto, borda).
    pub fn is_color(self) -> bool {
        matches!(
            self,
            Prop::Color | Prop::BackgroundColor | Prop::BorderColor
        )
    }
}

/// Propriedades afetadas por uma declaração (atalhos incluídos).
pub fn props_of(name: &str) -> &'static [Prop] {
    animatable::props_of(name, core_props)
}

/// As de [`Prop::ALL`] que a declaração afeta.
fn core_props(name: &str) -> &'static [Prop] {
    match name {
        "opacity" => &[Prop::Opacity],
        "transform" => &[Prop::Transform],
        "translate" => &[Prop::Translate],
        "scale" => &[Prop::Scale],
        "rotate" => &[Prop::Rotate],
        "filter" | "-webkit-filter" => &[Prop::Filter],
        "color" => &[Prop::Color],
        "background-color" | "background" => &[Prop::BackgroundColor],
        "border-color"
        | "border"
        | "border-top-color"
        | "border-right-color"
        | "border-bottom-color"
        | "border-left-color"
        | "border-top"
        | "border-right"
        | "border-bottom"
        | "border-left" => &[Prop::BorderColor],
        "box-shadow" => &[Prop::BoxShadow],
        "width" => &[Prop::Width],
        "height" => &[Prop::Height],
        "top" => &[Prop::Top],
        "right" => &[Prop::Right],
        "bottom" => &[Prop::Bottom],
        "left" => &[Prop::Left],
        "inset" => &[Prop::Top, Prop::Right, Prop::Bottom, Prop::Left],
        "background-position" | "background-position-x" | "background-position-y" => {
            &[Prop::BackgroundPosition]
        }
        _ => &[],
    }
}

/// `transition-property: n` cobre `p`?
fn covers(n: &str, p: Prop) -> bool {
    match p {
        Prop::Var(v) => n.starts_with("--") && *v.name() == *n,
        _ => n == "all" || props_of(n).contains(&p),
    }
}

/// Valor de uma propriedade animável.
#[derive(Clone, Debug, PartialEq)]
pub enum AnimValue {
    Num(f32),
    Transform(Option<Arc<[TransformFn]>>),
    Translate([Len; 2]),
    Scale([f32; 2]),
    Color(Color),
    Colors([Color; 4]),
    Filters(Option<Arc<[Filter]>>),
    Shadows(Option<Arc<[Shadow]>>),
    Len(Len),
    BgPos([BgPos; 2]),
    Rare(Rare),
    /// De uma propriedade personalizada; `None` se ninguém a declarou.
    Tokens(Option<Arc<[Value]>>),
}

/// Lê o valor computado de `p`.
pub fn read(p: Prop, s: &ComputedStyle) -> AnimValue {
    match p {
        Prop::Opacity => AnimValue::Num(s.opacity),
        Prop::Transform => AnimValue::Transform(s.transform.clone()),
        Prop::Translate => AnimValue::Translate(s.translate),
        Prop::Scale => AnimValue::Scale(s.scale),
        Prop::Rotate => AnimValue::Num(s.rotate),
        Prop::Filter => AnimValue::Filters(s.filter.clone()),
        Prop::Color => AnimValue::Color(s.color),
        Prop::BackgroundColor => AnimValue::Color(s.background),
        Prop::BorderColor => AnimValue::Colors(s.border_colors()),
        Prop::BoxShadow => AnimValue::Shadows(s.box_shadow.clone()),
        Prop::Width => AnimValue::Len(s.width),
        Prop::Height => AnimValue::Len(s.height),
        Prop::Top => AnimValue::Len(s.inset[crate::TOP]),
        Prop::Right => AnimValue::Len(s.inset[crate::RIGHT]),
        Prop::Bottom => AnimValue::Len(s.inset[crate::BOTTOM]),
        Prop::Left => AnimValue::Len(s.inset[crate::LEFT]),
        Prop::BackgroundPosition => AnimValue::BgPos(s.bg_position),
        Prop::Var(v) => {
            let list = s.transition.as_deref().map_or(&[][..], |t| &t.vars);
            let hit = list.iter().find(|x| x.0 == v);
            AnimValue::Tokens(hit.map(|x| x.1.clone()))
        }
        Prop::Other(o) => o.read(s),
    }
}

/// Os filhos herdam `p`?
pub fn inherits(p: Prop) -> bool {
    p == Prop::Color || matches!(p, Prop::Other(o) if o.inherited())
}

/// Grava em `s` o valor `v` de `p`.
pub fn write(p: Prop, s: &mut ComputedStyle, v: &AnimValue) {
    match (p, v) {
        (Prop::Opacity, AnimValue::Num(n)) => s.opacity = n.clamp(0.0, 1.0),
        (Prop::Transform, AnimValue::Transform(t)) => s.transform = t.clone(),
        (Prop::Translate, AnimValue::Translate(t)) => s.translate = *t,
        (Prop::Scale, AnimValue::Scale(k)) => s.scale = *k,
        (Prop::Rotate, AnimValue::Num(a)) => s.rotate = *a,
        (Prop::Filter, AnimValue::Filters(f)) => s.filter = f.clone(),
        (Prop::Color, AnimValue::Color(c)) => s.color = *c,
        (Prop::BackgroundColor, AnimValue::Color(c)) => s.background = *c,
        (Prop::BorderColor, AnimValue::Colors(c)) => s.border_color = c.map(Some),
        (Prop::BoxShadow, AnimValue::Shadows(sh)) => s.box_shadow = sh.clone(),
        (Prop::Width, AnimValue::Len(l)) => s.width = *l,
        (Prop::Height, AnimValue::Len(l)) => s.height = *l,
        (Prop::Top, AnimValue::Len(l)) => s.inset[crate::TOP] = *l,
        (Prop::Right, AnimValue::Len(l)) => s.inset[crate::RIGHT] = *l,
        (Prop::Bottom, AnimValue::Len(l)) => s.inset[crate::BOTTOM] = *l,
        (Prop::Left, AnimValue::Len(l)) => s.inset[crate::LEFT] = *l,
        (Prop::BackgroundPosition, AnimValue::BgPos(p)) => s.bg_position = *p,
        (Prop::Other(o), v) => o.write(s, v),
        _ => {}
    }
}

// -------------------------------------------------------------- interpolação

pub(crate) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Interpola cores em sRGB com alfa pré-multiplicado.
pub fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let (aa, ba) = (a.a as f32 / 255.0, b.a as f32 / 255.0);
    let alpha = lerp(aa, ba, t).clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return Color::TRANSPARENT;
    }
    let ch = |x: u8, y: u8| {
        let v = lerp(x as f32 * aa, y as f32 * ba, t) / alpha;
        v.round().clamp(0.0, 255.0) as u8
    };
    Color {
        r: ch(a.r, b.r),
        g: ch(a.g, b.g),
        b: ch(a.b, b.b),
        a: (alpha * 255.0).round() as u8,
    }
}

/// Interpola comprimentos; `auto` não interpola (troca na metade).
pub fn lerp_len(a: Len, b: Len, t: f32) -> Len {
    let parts = |l: Len| match l {
        Len::Px(v) => Some((v, 0.0)),
        Len::Pct(p) => Some((0.0, p)),
        Len::Calc(px, p) => Some((px, p)),
        Len::Auto | Len::Fit(_) | Len::Expr(_) => None,
    };
    match (a, b, parts(a), parts(b)) {
        (Len::Px(x), Len::Px(y), _, _) => Len::Px(lerp(x, y, t)),
        (Len::Pct(x), Len::Pct(y), _, _) => Len::Pct(lerp(x, y, t)),
        (_, _, Some((ax, ap)), Some((bx, bp))) => {
            let (px, p) = (lerp(ax, bx, t), lerp(ap, bp, t));
            if p == 0.0 {
                Len::Px(px)
            } else {
                Len::Calc(px, p)
            }
        }
        _ => {
            if t < 0.5 {
                a
            } else {
                b
            }
        }
    }
}

fn identity_of(f: &TransformFn) -> TransformFn {
    match f {
        TransformFn::Translate(..) => TransformFn::Translate(Len::Px(0.0), Len::Px(0.0)),
        TransformFn::Scale(..) => TransformFn::Scale(1.0, 1.0),
        TransformFn::Rotate(_) => TransformFn::Rotate(0.0),
        TransformFn::Skew(..) => TransformFn::Skew(0.0, 0.0),
        TransformFn::Matrix(_) => TransformFn::Matrix(Affine::IDENTITY),
        TransformFn::Space(_) => TransformFn::Space(Mat4::IDENTITY),
        TransformFn::Turn(axis, _) => TransformFn::Turn(*axis, 0.0),
    }
}

/// Matriz 2D decomposta (CSS Transforms 1, "unmatrix").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decomposed {
    pub translate: [f32; 2],
    pub scale: [f32; 2],
    /// Graus.
    pub angle: f32,
    /// Matriz 2×2 restante (inclinação): m11, m12, m21, m22.
    pub m: [f32; 4],
}

pub fn decompose(m: &Affine) -> Decomposed {
    let mut row0 = [m.a, m.b];
    let mut row1 = [m.c, m.d];
    let mut scale = [row0[0].hypot(row0[1]), row1[0].hypot(row1[1])];
    let det = m.a * m.d - m.b * m.c;
    if det < 0.0 {
        if m.a < m.d {
            scale[0] = -scale[0];
        } else {
            scale[1] = -scale[1];
        }
    }
    if scale[0] != 0.0 {
        row0 = [row0[0] / scale[0], row0[1] / scale[0]];
    }
    if scale[1] != 0.0 {
        row1 = [row1[0] / scale[1], row1[1] / scale[1]];
    }
    let angle = row0[1].atan2(row0[0]);
    if angle != 0.0 {
        let (sn, cs) = (-row0[1], row0[0]);
        let (m11, m12, m21, m22) = (row0[0], row0[1], row1[0], row1[1]);
        row0 = [cs * m11 + sn * m21, cs * m12 + sn * m22];
        row1 = [-sn * m11 + cs * m21, -sn * m12 + cs * m22];
    }
    Decomposed {
        translate: [m.e, m.f],
        scale,
        angle: angle.to_degrees(),
        m: [row0[0], row0[1], row1[0], row1[1]],
    }
}

pub fn recompose(d: &Decomposed) -> Affine {
    let (s, c) = d.angle.to_radians().sin_cos();
    // Linhas da matriz: M = S · R · K (inverso exato de `decompose`), com a
    // translação à parte.
    let k = d.m;
    // R · K, R = [[cos, sen], [−sen, cos]]
    let kr = [
        c * k[0] + s * k[2],
        c * k[1] + s * k[3],
        -s * k[0] + c * k[2],
        -s * k[1] + c * k[3],
    ];
    Affine::new(
        kr[0] * d.scale[0],
        kr[1] * d.scale[0],
        kr[2] * d.scale[1],
        kr[3] * d.scale[1],
        d.translate[0],
        d.translate[1],
    )
}

/// Interpola matrizes pela decomposição (o caminho de rotação mais curto).
pub fn lerp_matrix(a: &Affine, b: &Affine, t: f32) -> Affine {
    let (mut da, mut db) = (decompose(a), decompose(b));
    if (da.scale[0] < 0.0 && db.scale[1] < 0.0) || (da.scale[1] < 0.0 && db.scale[0] < 0.0) {
        da.scale = [-da.scale[0], -da.scale[1]];
        da.angle += if da.angle < 0.0 { 180.0 } else { -180.0 };
    }
    if da.angle == 0.0 {
        da.angle = 360.0;
    }
    if db.angle == 0.0 {
        db.angle = 360.0;
    }
    if (da.angle - db.angle).abs() > 180.0 {
        if da.angle > db.angle {
            da.angle -= 360.0;
        } else {
            db.angle -= 360.0;
        }
    }
    let mix = |x: [f32; 2], y: [f32; 2]| [lerp(x[0], y[0], t), lerp(x[1], y[1], t)];
    recompose(&Decomposed {
        translate: mix(da.translate, db.translate),
        scale: mix(da.scale, db.scale),
        angle: lerp(da.angle, db.angle, t),
        m: [
            lerp(da.m[0], db.m[0], t),
            lerp(da.m[1], db.m[1], t),
            lerp(da.m[2], db.m[2], t),
            lerp(da.m[3], db.m[3], t),
        ],
    })
}

fn fns_affine(l: &[TransformFn], w: f32, h: f32) -> Affine {
    l.iter()
        .fold(Affine::IDENTITY, |m, f| m.then(&f.to_affine(w, h)))
}

/// Interpola matrizes 4×4 termo a termo (basta para translações e escalas em
/// z e para `perspective`; rotações de eixo igual têm caminho próprio).
fn lerp_mat4(a: &Mat4, b: &Mat4, t: f32) -> Mat4 {
    Mat4(std::array::from_fn(|i| lerp(a.0[i], b.0[i], t)))
}

/// Interpola listas de `transform`: função a função quando os tipos
/// casam; senão pela matriz (as porcentagens usam a caixa `w` × `h`).
pub fn lerp_transform(
    a: &Option<Arc<[TransformFn]>>,
    b: &Option<Arc<[TransformFn]>>,
    t: f32,
    (w, h): (f32, f32),
) -> Option<Arc<[TransformFn]>> {
    let (la, lb): (Vec<TransformFn>, Vec<TransformFn>) = match (a, b) {
        (None, None) => return None,
        (Some(x), None) => (x.to_vec(), x.iter().map(identity_of).collect()),
        (None, Some(y)) => (y.iter().map(identity_of).collect(), y.to_vec()),
        (Some(x), Some(y)) => (x.to_vec(), y.to_vec()),
    };
    let same = la.len() == lb.len()
        && la
            .iter()
            .zip(&lb)
            .all(|(x, y)| std::mem::discriminant(x) == std::mem::discriminant(y));
    let out: Vec<TransformFn> = if same {
        la.iter()
            .zip(&lb)
            .map(|(x, y)| match (x, y) {
                (TransformFn::Translate(ax, ay), TransformFn::Translate(bx, by)) => {
                    TransformFn::Translate(lerp_len(*ax, *bx, t), lerp_len(*ay, *by, t))
                }
                (TransformFn::Scale(ax, ay), TransformFn::Scale(bx, by)) => {
                    TransformFn::Scale(lerp(*ax, *bx, t), lerp(*ay, *by, t))
                }
                (TransformFn::Rotate(x), TransformFn::Rotate(y)) => {
                    TransformFn::Rotate(lerp(*x, *y, t))
                }
                (TransformFn::Skew(ax, ay), TransformFn::Skew(bx, by)) => {
                    TransformFn::Skew(lerp(*ax, *bx, t), lerp(*ay, *by, t))
                }
                (TransformFn::Matrix(x), TransformFn::Matrix(y)) => {
                    TransformFn::Matrix(lerp_matrix(x, y, t))
                }
                (TransformFn::Space(x), TransformFn::Space(y)) => {
                    TransformFn::Space(lerp_mat4(x, y, t))
                }
                (TransformFn::Turn(p, x), TransformFn::Turn(q, y)) if p == q => {
                    TransformFn::Turn(*p, lerp(*x, *y, t))
                }
                (TransformFn::Turn(..), TransformFn::Turn(..)) => {
                    TransformFn::Space(lerp_mat4(&x.to_mat4(w, h), &y.to_mat4(w, h), t))
                }
                _ => *x,
            })
            .collect()
    } else if la.iter().chain(&lb).any(TransformFn::is_3d) {
        let all = |l: &[TransformFn]| {
            l.iter()
                .fold(Mat4::IDENTITY, |m, f| m.then(&f.to_mat4(w, h)))
        };
        vec![TransformFn::Space(lerp_mat4(&all(&la), &all(&lb), t))]
    } else {
        let (ma, mb) = (fns_affine(&la, w, h), fns_affine(&lb, w, h));
        vec![TransformFn::Matrix(lerp_matrix(&ma, &mb, t))]
    };
    Some(out.into())
}

fn filter_identity(f: &Filter) -> Filter {
    match f {
        Filter::Blur(_) => Filter::Blur(0.0),
        Filter::DropShadow(s) => Filter::DropShadow(Shadow {
            color: Color::TRANSPARENT,
            x: 0.0,
            y: 0.0,
            blur: 0.0,
            ..*s
        }),
        Filter::Brightness(_) => Filter::Brightness(1.0),
        Filter::Contrast(_) => Filter::Contrast(1.0),
        Filter::Grayscale(_) => Filter::Grayscale(0.0),
        Filter::Saturate(_) => Filter::Saturate(1.0),
        Filter::Opacity(_) => Filter::Opacity(1.0),
        Filter::Invert(_) => Filter::Invert(0.0),
        Filter::Sepia(_) => Filter::Sepia(0.0),
        Filter::HueRotate(_) => Filter::HueRotate(0.0),
        Filter::Stroke { .. } => *f,
    }
}

fn lerp_shadow(a: &Shadow, b: &Shadow, t: f32) -> Shadow {
    Shadow {
        x: lerp(a.x, b.x, t),
        y: lerp(a.y, b.y, t),
        blur: lerp(a.blur, b.blur, t).max(0.0),
        spread: lerp(a.spread, b.spread, t),
        color: lerp_color(a.color, b.color, t),
        inset: a.inset,
    }
}

fn lerp_filters(a: &Option<Arc<[Filter]>>, b: &Option<Arc<[Filter]>>, t: f32) -> Option<AnimValue> {
    let (la, lb): (Vec<Filter>, Vec<Filter>) = match (a, b) {
        (None, None) => return Some(AnimValue::Filters(None)),
        (Some(x), None) => (x.to_vec(), x.iter().map(filter_identity).collect()),
        (None, Some(y)) => (y.iter().map(filter_identity).collect(), y.to_vec()),
        (Some(x), Some(y)) => (x.to_vec(), y.to_vec()),
    };
    if la.len() != lb.len() {
        return None;
    }
    let mut out = Vec::with_capacity(la.len());
    for (x, y) in la.iter().zip(&lb) {
        out.push(match (x, y) {
            (Filter::Blur(p), Filter::Blur(q)) => Filter::Blur(lerp(*p, *q, t).max(0.0)),
            (Filter::Brightness(p), Filter::Brightness(q)) => Filter::Brightness(lerp(*p, *q, t)),
            (Filter::Contrast(p), Filter::Contrast(q)) => Filter::Contrast(lerp(*p, *q, t)),
            (Filter::Grayscale(p), Filter::Grayscale(q)) => Filter::Grayscale(lerp(*p, *q, t)),
            (Filter::Saturate(p), Filter::Saturate(q)) => Filter::Saturate(lerp(*p, *q, t)),
            (Filter::Opacity(p), Filter::Opacity(q)) => Filter::Opacity(lerp(*p, *q, t)),
            (Filter::Invert(p), Filter::Invert(q)) => Filter::Invert(lerp(*p, *q, t)),
            (Filter::Sepia(p), Filter::Sepia(q)) => Filter::Sepia(lerp(*p, *q, t)),
            (Filter::HueRotate(p), Filter::HueRotate(q)) => Filter::HueRotate(lerp(*p, *q, t)),
            (Filter::DropShadow(p), Filter::DropShadow(q)) => {
                Filter::DropShadow(lerp_shadow(p, q, t))
            }
            _ => return None,
        });
    }
    // Filtros neutros não custam camada.
    let neutral = out.iter().all(|f| *f == filter_identity(f));
    Some(AnimValue::Filters((!neutral).then(|| out.into())))
}

fn lerp_shadows(a: &Option<Arc<[Shadow]>>, b: &Option<Arc<[Shadow]>>, t: f32) -> Option<AnimValue> {
    let none: Arc<[Shadow]> = Arc::new([]);
    let (la, lb) = (a.as_ref().unwrap_or(&none), b.as_ref().unwrap_or(&none));
    let n = la.len().max(lb.len());
    let pad = |l: &[Shadow], o: &[Shadow], i: usize| {
        l.get(i).copied().unwrap_or_else(|| Shadow {
            color: Color::TRANSPARENT,
            x: 0.0,
            y: 0.0,
            blur: 0.0,
            spread: 0.0,
            inset: o[i].inset,
        })
    };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (x, y) = (pad(la, lb, i), pad(lb, la, i));
        if x.inset != y.inset {
            return None;
        }
        out.push(lerp_shadow(&x, &y, t));
    }
    out.retain(|s| s.color.a > 0);
    Some(AnimValue::Shadows((!out.is_empty()).then(|| out.into())))
}

/// Interpola dois valores da mesma propriedade. Sem interpolação possível
/// (listas de filtros diferentes, `auto`...), troca na metade (`None` em
/// [`interpolable`]).
pub fn interpolate(a: &AnimValue, b: &AnimValue, t: f32, bx: (f32, f32)) -> AnimValue {
    try_interpolate(a, b, t, bx).unwrap_or_else(|| match (a, b) {
        (AnimValue::Rare(a), AnimValue::Rare(b)) => AnimValue::Rare(a.flip(b, t)),
        _ if t < 0.5 => a.clone(),
        _ => b.clone(),
    })
}

/// Os dois valores interpolam suavemente (senão a transição não roda)?
pub fn interpolable(a: &AnimValue, b: &AnimValue) -> bool {
    match (a, b) {
        (AnimValue::Len(x), AnimValue::Len(y)) => {
            !matches!(x, Len::Auto | Len::Fit(_) | Len::Expr(_))
                && !matches!(y, Len::Auto | Len::Fit(_) | Len::Expr(_))
        }
        _ => try_interpolate(a, b, 0.5, (0.0, 0.0)).is_some(),
    }
}

fn try_interpolate(a: &AnimValue, b: &AnimValue, t: f32, bx: (f32, f32)) -> Option<AnimValue> {
    Some(match (a, b) {
        (AnimValue::Num(x), AnimValue::Num(y)) => AnimValue::Num(lerp(*x, *y, t)),
        (AnimValue::Transform(x), AnimValue::Transform(y)) => {
            AnimValue::Transform(lerp_transform(x, y, t, bx))
        }
        (AnimValue::Translate(x), AnimValue::Translate(y)) => {
            AnimValue::Translate([lerp_len(x[0], y[0], t), lerp_len(x[1], y[1], t)])
        }
        (AnimValue::Scale(x), AnimValue::Scale(y)) => {
            AnimValue::Scale([lerp(x[0], y[0], t), lerp(x[1], y[1], t)])
        }
        (AnimValue::Color(x), AnimValue::Color(y)) => AnimValue::Color(lerp_color(*x, *y, t)),
        (AnimValue::Colors(x), AnimValue::Colors(y)) => {
            AnimValue::Colors([0, 1, 2, 3].map(|i| lerp_color(x[i], y[i], t)))
        }
        (AnimValue::Filters(x), AnimValue::Filters(y)) => lerp_filters(x, y, t)?,
        (AnimValue::Shadows(x), AnimValue::Shadows(y)) => lerp_shadows(x, y, t)?,
        (AnimValue::Len(x), AnimValue::Len(y)) => {
            if matches!(x, Len::Auto | Len::Fit(_) | Len::Expr(_))
                || matches!(y, Len::Auto | Len::Fit(_) | Len::Expr(_))
            {
                return None;
            }
            AnimValue::Len(lerp_len(*x, *y, t))
        }
        (AnimValue::BgPos(x), AnimValue::BgPos(y)) => AnimValue::BgPos([0, 1].map(|i| BgPos {
            frac: lerp(x[i].frac, y[i].frac, t),
            px: lerp(x[i].px, y[i].px, t),
        })),
        (AnimValue::Rare(x), AnimValue::Rare(y)) => AnimValue::Rare(x.mix(y, t)?),
        (AnimValue::Tokens(Some(x)), AnimValue::Tokens(Some(y))) => {
            AnimValue::Tokens(Some(registered::lerp(x, y, t)?.into()))
        }
        _ => return None,
    })
}

// ------------------------------------------------------------- @keyframes

/// Quadros de uma propriedade: (posição, valor, função de tempo do trecho
/// que começa ali; `None` = a da animação).
#[derive(Clone, Debug, PartialEq)]
pub struct PropFrames {
    pub prop: Prop,
    pub frames: Vec<(f32, AnimValue, Option<Timing>)>,
}

/// `@keyframes` resolvido para um elemento (valores computados, `var()` e
/// `em` já resolvidos).
#[derive(Clone, Debug, PartialEq)]
pub struct KeyframeSet {
    pub name: Arc<str>,
    pub props: Vec<PropFrames>,
}

impl KeyframeSet {
    /// Valores no progresso `p` (0..=1) da iteração.
    pub fn sample(
        &self,
        p: f32,
        default: &Timing,
        bx: (f32, f32),
        out: &mut Vec<(Prop, AnimValue)>,
    ) {
        for pf in &self.props {
            let f = &pf.frames;
            if f.is_empty() {
                continue;
            }
            // Trecho [i, i + 1] que contém p.
            let i = f
                .iter()
                .rposition(|(o, _, _)| *o <= p)
                .unwrap_or(0)
                .min(f.len().saturating_sub(2));
            let v = if f.len() == 1 {
                f[0].1.clone()
            } else {
                let (o0, v0, tf) = &f[i];
                let (o1, v1, _) = &f[i + 1];
                let local = if o1 > o0 {
                    ((p - o0) / (o1 - o0)).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let eased = tf.as_ref().unwrap_or(default).eval(local);
                interpolate(v0, v1, eased, bx)
            };
            out.push((pf.prop, v));
        }
    }

    pub fn has_layout_props(&self) -> bool {
        self.props.iter().any(|p| p.prop.needs_layout())
    }
}

/// `@keyframes` disponíveis num cálculo de estilos, por nome.
pub(crate) struct KeyframeIndex<'a> {
    map: crate::fx::FxMap<&'a str, &'a Keyframes>,
}

impl<'a> KeyframeIndex<'a> {
    pub(crate) fn new(author: &'a [Stylesheet], env: &MediaEnv) -> Self {
        let mut map: crate::fx::FxMap<&str, &Keyframes> = Default::default();
        let ranks = rush_css::layer_ranks(author);
        let mut won: crate::fx::FxMap<&str, u32> = Default::default();
        for (i, sheet) in author.iter().enumerate() {
            for k in &sheet.keyframes {
                if k.media.as_ref().is_some_and(|m| !m.matches(env)) {
                    continue;
                }
                let layer = rush_css::global_layer(&ranks[i], k.layer);
                if won.get(&*k.name).map_or(true, |old| *old <= layer) {
                    won.insert(&k.name, layer);
                    map.insert(&k.name, k);
                }
            }
        }
        KeyframeIndex { map }
    }

    /// Resolve os `@keyframes` das animações de `s` (gancho da cascata).
    /// `resolve` substitui `var()` no escopo do elemento.
    /// `custom` dá o valor computado de uma declaração `--x` e, sem ela, o
    /// que a propriedade vale no elemento.
    pub(crate) fn bind(
        &self,
        s: &mut ComputedStyle,
        resolve: &dyn Fn(&[Value]) -> Option<Vec<Value>>,
        custom: Custom,
        c: &LenCtx,
        parent: Option<&ComputedStyle>,
    ) {
        let Some(anim) = s.animation.clone() else {
            return;
        };
        let base = s.clone();
        let sets: Vec<Option<Arc<KeyframeSet>>> = anim
            .lists
            .names
            .iter()
            .map(|n| {
                let k = self.map.get(&**n)?;
                Some(Arc::new(resolve_set(k, &base, resolve, custom, c, parent)))
            })
            .collect();
        s.animation = Some(Arc::new(Animations {
            lists: anim.lists.clone(),
            sets,
        }));
    }
}

/// Ver [`KeyframeIndex::bind`].
type Custom<'a> = &'a dyn Fn(&str, Option<&[Value]>) -> Option<Vec<Value>>;

fn resolve_set(
    k: &Keyframes,
    base: &ComputedStyle,
    resolve: &dyn Fn(&[Value]) -> Option<Vec<Value>>,
    custom: Custom,
    c: &LenCtx,
    parent: Option<&ComputedStyle>,
) -> KeyframeSet {
    let mut by_prop: Vec<PropFrames> = Vec::new();
    for frame in &k.frames {
        let timing = frame
            .declarations
            .iter()
            .rev()
            .find(|d| &*d.name == "animation-timing-function")
            .and_then(|d| resolve(&d.value))
            .and_then(|v| v.first().and_then(Timing::parse));
        let mut add = |p: Prop, v: AnimValue| {
            let pf = match by_prop.iter_mut().find(|f| f.prop == p) {
                Some(f) => f,
                None => {
                    by_prop.push(PropFrames {
                        prop: p,
                        frames: Vec::new(),
                    });
                    by_prop.last_mut().expect("acabou de entrar")
                }
            };
            for &off in &frame.offsets {
                // Mesma posição repetida: a última declaração vence.
                pf.frames.retain(|f| f.0 != off);
                pf.frames.push((off, v.clone(), timing.clone()));
            }
        };
        for d in &frame.declarations {
            if d.name.starts_with("--") {
                if let Some((id, v)) = VarId::of(&d.name).zip(custom(&d.name, Some(&d.value))) {
                    add(Prop::Var(id), AnimValue::Tokens(Some(v.into())));
                }
                continue;
            }
            let props = props_of(&d.name);
            if props.is_empty() {
                continue;
            }
            let Some(vals) = resolve(&d.value) else {
                continue;
            };
            let mut st = base.clone();
            crate::apply_keyword_or_value(&mut st, &d.name, &vals, c, parent);
            for &p in props {
                add(p, read(p, &st));
            }
        }
    }
    let own = |p: Prop| match p {
        Prop::Var(v) => AnimValue::Tokens(custom(&v.name(), None).map(Into::into)),
        _ => read(p, base),
    };
    for pf in &mut by_prop {
        pf.frames
            .sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        // Sem 0% ou 100%: vale o valor do próprio elemento.
        if pf.frames.first().map_or(true, |f| f.0 > 0.0) {
            pf.frames.insert(0, (0.0, own(pf.prop), None));
        }
        if pf.frames.last().map_or(true, |f| f.0 < 1.0) {
            pf.frames.push((1.0, own(pf.prop), None));
        }
    }
    KeyframeSet {
        name: Arc::from(&*k.name),
        props: by_prop,
    }
}

/// O que a declaração `name: vals` (sem `var()`) de um quadro-chave do
/// script vale em `node`, de estilo `base`. Vazio: não se anima, ou o valor
/// é inválido.
pub fn frame_values(
    doc: &Document,
    node: NodeId,
    (base, parent): (&ComputedStyle, Option<&ComputedStyle>),
    root_font: f32,
    ctx: &StyleContext,
    (name, vals): (&str, &[Value]),
) -> Vec<(Prop, AnimValue)> {
    let zoom = base.zoom();
    let (vw, vh) = (ctx.viewport_w, ctx.viewport_h);
    let mut c = LenCtx::new(base.font_size, root_font * zoom, vw, vh);
    c.zoom = zoom;
    c.quirks = doc.quirks;
    c.dark = ctx.dark;
    c.lh = base.line_height_px();
    c.font = Some(base.font());
    c.cq = crate::container_size(doc, node, c.cq);
    let on = |mut s: ComputedStyle| {
        crate::apply_keyword_or_value(&mut s, name, vals, &c, parent);
        s
    };
    let own = on(base.clone());
    // Um valor inválido não muda nada: partindo de outro estilo, aparece.
    let mut other = ComputedStyle::initial();
    other.color = base.color;
    other.font_size = base.font_size;
    let other = on(other);
    let wide = matches!(vals, [Value::Ident(k)] if matches!(&*k.to_ascii_lowercase(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"));
    let relative = wide || name == "font-weight";
    let props = props_of(name).iter().map(|&p| (p, read(p, &own)));
    props
        .filter(|(p, v)| relative || *v == read(*p, &other))
        .collect()
}

// ---------------------------------------------------------------- transições

/// Uma transição em curso de uma propriedade.
#[derive(Clone, Debug, PartialEq)]
pub struct Transition {
    /// Diferente em cada transição que começa.
    pub id: u64,
    pub prop: Prop,
    pub from: AnimValue,
    pub to: AnimValue,
    /// Conta desde a mudança de estilo.
    pub clock: Clock,
    pub delay: f32,
    pub duration: f32,
    pub timing: Timing,
    /// Para reverter no meio (CSS Transitions, "reversing shortening").
    pub reversing_from: AnimValue,
    pub shortening: f32,
}

impl Transition {
    /// Progresso já com a função de tempo; `None` antes do atraso.
    fn eased(&self, now: f64) -> Option<f32> {
        let local = self.clock.time(now) as f32 - self.delay;
        if local < 0.0 {
            return None;
        }
        let x = if self.duration > 0.0 {
            (local / self.duration).min(1.0)
        } else {
            1.0
        };
        Some(self.timing.eval(x))
    }

    /// Valor em `now` (o inicial durante o atraso).
    pub fn sample(&self, now: f64, bx: (f32, f32)) -> AnimValue {
        if self.finished(now) {
            return self.to.clone();
        }
        match self.eased(now) {
            None => self.from.clone(),
            Some(p) => interpolate(&self.from, &self.to, p, bx),
        }
    }

    pub fn finished(&self, now: f64) -> bool {
        self.clock.rate >= 0.0 && self.clock.time(now) as f32 >= self.delay + self.duration
    }

    /// Fim, contando o atraso, no tempo dela.
    pub fn end(&self) -> f64 {
        f64::from(self.delay + self.duration).max(0.0)
    }
}

impl Prop {
    /// As propriedades do CSS que `self` cobre, em ordem alfabética.
    pub fn css_names(self) -> &'static [&'static str] {
        match self {
            Prop::Opacity => &["opacity"],
            Prop::Transform => &["transform"],
            Prop::Translate => &["translate"],
            Prop::Scale => &["scale"],
            Prop::Rotate => &["rotate"],
            Prop::Filter => &["filter"],
            Prop::Color => &["color"],
            Prop::BackgroundColor => &["background-color"],
            Prop::BoxShadow => &["box-shadow"],
            Prop::Width => &["width"],
            Prop::Height => &["height"],
            Prop::Top => &["top"],
            Prop::Right => &["right"],
            Prop::Bottom => &["bottom"],
            Prop::Left => &["left"],
            Prop::Other(o) => o.css(),
            // O nome dela não é fixo: ver [`Transition::css_names`].
            Prop::Var(_) => &[],
            Prop::BorderColor => &[
                "border-bottom-color",
                "border-left-color",
                "border-right-color",
                "border-top-color",
            ],
            Prop::BackgroundPosition => &["background-position-x", "background-position-y"],
        }
    }
}

impl Transition {
    /// As propriedades do CSS que mudam: uma faixa pode levar várias (as
    /// quatro bordas), e cada uma tem os seus eventos.
    pub fn css_names(&self) -> Vec<Arc<str>> {
        let moved: Vec<bool> = match (&self.from, &self.to) {
            (AnimValue::Colors(a), AnimValue::Colors(b)) => {
                let sides = [crate::BOTTOM, crate::LEFT, crate::RIGHT, crate::TOP];
                sides.iter().map(|&i| a[i] != b[i]).collect()
            }
            (AnimValue::BgPos(a), AnimValue::BgPos(b)) if self.prop == Prop::BackgroundPosition => {
                a.iter().zip(b).map(|(x, y)| x != y).collect()
            }
            _ => match self.prop {
                Prop::Var(v) => return vec![v.name()],
                p => vec![true; p.css_names().len()],
            },
        };
        let names = self.prop.css_names().iter().zip(moved);
        names
            .filter(|(_, m)| *m)
            .map(|(n, _)| Arc::from(*n))
            .collect()
    }
}

/// Um número novo para cada animação ou transição que começa.
pub fn next_id() -> u64 {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
}

/// Atualiza as transições de um elemento quando o estilo muda de `old`
/// para `new` em `now` (CSS Transitions 1, seção 3). `current` dá o valor
/// exibido agora (animações e transições incluídas) de cada propriedade, e
/// `fresh`, o relógio das que começam.
pub fn update_transitions(
    running: &mut Vec<Transition>,
    old: &ComputedStyle,
    new: &ComputedStyle,
    now: f64,
    fresh: Clock,
    current: &dyn Fn(Prop) -> AnimValue,
    bx: (f32, f32),
) {
    let lists = new.transition.as_deref();
    let others = Other::ALL.iter().map(|o| Prop::Other(*o));
    let vars = lists.map_or(&[][..], |l| &l.vars).iter();
    let vars = vars.map(|v| Prop::Var(v.0));
    for p in Prop::ALL.into_iter().chain(others).chain(vars) {
        let (a, b) = (read(p, old), read(p, new));
        let idx = running.iter().position(|t| t.prop == p);
        if idx.is_none() && a == b {
            continue;
        }
        let spec = lists.and_then(|l| l.spec_for(p));
        let Some(spec) = spec.filter(|s| s.duration + s.delay.max(0.0) > 0.0 && s.duration > 0.0)
        else {
            // A propriedade não transiciona mais: cancela a que houver.
            if let Some(i) = idx {
                if running[i].to != b {
                    running.remove(i);
                }
            }
            continue;
        };
        if let Some(i) = idx {
            let t = &running[i];
            if t.to == b {
                continue; // já indo para o valor novo
            }
            let cur = t.sample(now, bx);
            let reversing = t.reversing_from == b;
            let prev = running.remove(i);
            if cur == b || !(spec.discrete || interpolable(&cur, &b)) {
                continue;
            }
            let (mut duration, mut delay, mut shortening) = (spec.duration, spec.delay, 1.0);
            let mut reversing_from = cur.clone();
            if reversing {
                // Volta pelo mesmo caminho, mais rápido quanto menos andou.
                let p = prev.eased(now).unwrap_or(0.0);
                shortening = (p * prev.shortening + (1.0 - prev.shortening)).clamp(0.0, 1.0);
                duration *= shortening;
                if delay < 0.0 {
                    delay *= shortening;
                }
                reversing_from = prev.to.clone();
            }
            running.push(Transition {
                id: next_id(),
                clock: fresh,
                prop: p,
                from: cur,
                to: b,
                delay,
                duration,
                timing: spec.timing,
                reversing_from,
                shortening,
            });
            continue;
        }
        let cur = current(p);
        let from = if cur != b { cur } else { a };
        if from == b || !(spec.discrete || interpolable(&from, &b)) {
            continue;
        }
        running.push(Transition {
            id: next_id(),
            clock: fresh,
            prop: p,
            reversing_from: from.clone(),
            from,
            to: b,
            delay: spec.delay,
            duration: spec.duration,
            timing: spec.timing,
            shortening: 1.0,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_css::{parse_stylesheet, parse_value};

    fn timing(s: &str) -> Timing {
        Timing::parse(&parse_value(s)[0]).unwrap()
    }

    #[test]
    fn cubic_bezier_known_values() {
        // Valores de referência (os navegadores dão os mesmos até ~1e-4).
        let ease = timing("ease");
        assert!((ease.eval(0.5) - 0.8024).abs() < 1e-3, "{}", ease.eval(0.5));
        assert!(
            (ease.eval(0.25) - 0.4094).abs() < 1e-3,
            "{}",
            ease.eval(0.25)
        );
        assert!((timing("ease-in").eval(0.5) - 0.3153).abs() < 1e-3);
        assert!((timing("ease-out").eval(0.5) - 0.6847).abs() < 1e-3);
        assert!((timing("ease-in-out").eval(0.5) - 0.5).abs() < 1e-4);
        assert_eq!(timing("ease").eval(0.0), 0.0);
        assert!((timing("ease").eval(1.0) - 1.0).abs() < 1e-6);
        // "Estilingue": a saída passa de 1.
        let back = timing("cubic-bezier(.34, 1.56, .64, 1)");
        assert!(back.eval(0.6) > 1.0);
        assert!(Timing::parse(&parse_value("cubic-bezier(2, 0, 1, 1)")[0]).is_none());
    }

    #[test]
    fn steps_and_linear() {
        let s = timing("steps(4)");
        assert_eq!(s.eval(0.0), 0.0);
        assert_eq!(s.eval(0.24), 0.0);
        assert_eq!(s.eval(0.25), 0.25);
        assert_eq!(s.eval(0.99), 0.75);
        assert_eq!(s.eval(1.0), 1.0);
        let s = timing("steps(4, jump-start)");
        assert_eq!(s.eval(0.0), 0.25);
        assert_eq!(s.eval(0.8), 1.0);
        let s = timing("steps(3, jump-none)");
        assert_eq!(s.eval(0.5), 0.5);
        assert_eq!(s.eval(0.99), 1.0);
        let s = timing("steps(1, jump-both)");
        assert_eq!(s.eval(0.0), 0.5);
        assert_eq!(timing("step-end").eval(0.5), 0.0);
        assert_eq!(timing("step-start").eval(0.5), 1.0);
        let l = timing("linear(0, 0.25 75%, 1)");
        assert!((l.eval(0.75) - 0.25).abs() < 1e-6);
        assert!((l.eval(0.375) - 0.125).abs() < 1e-6);
        assert!((l.eval(0.875) - 0.625).abs() < 1e-6);
        let l = timing("linear(0, 1, 0)");
        assert!((l.eval(0.5) - 1.0).abs() < 1e-6);
        assert!((l.eval(0.75) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn color_interpolation_premultiplied() {
        let red = Color::rgba(255, 0, 0, 255);
        let clear = Color::rgba(0, 0, 255, 0);
        // Pré-multiplicado: o azul transparente não "suja" o vermelho.
        let c = lerp_color(red, clear, 0.5);
        assert_eq!((c.r, c.g, c.b), (255, 0, 0));
        assert!((c.a as i32 - 128).abs() <= 1);
        let c = lerp_color(Color::rgb(0, 0, 0), Color::rgb(255, 255, 255), 0.25);
        assert_eq!((c.r, c.a), (64, 255));
    }

    #[test]
    fn transform_interpolation() {
        use TransformFn::*;
        let a: Option<Arc<[TransformFn]>> =
            Some(vec![Translate(Len::Px(0.0), Len::Pct(0.0))].into());
        let b: Option<Arc<[TransformFn]>> =
            Some(vec![Translate(Len::Px(100.0), Len::Pct(-50.0))].into());
        let m = lerp_transform(&a, &b, 0.5, (0.0, 0.0)).unwrap();
        assert_eq!(&*m, &[Translate(Len::Px(50.0), Len::Pct(-25.0))]);
        // Lista vazia (`none`) vira identidade do mesmo tipo.
        let r: Option<Arc<[TransformFn]>> = Some(vec![Rotate(360.0)].into());
        let m = lerp_transform(&None, &r, 0.25, (0.0, 0.0)).unwrap();
        assert_eq!(&*m, &[Rotate(90.0)]);
        // Tipos diferentes: pela matriz decomposta.
        let a: Option<Arc<[TransformFn]>> = Some(vec![Scale(2.0, 2.0)].into());
        let b: Option<Arc<[TransformFn]>> = Some(vec![Rotate(90.0)].into());
        let m = lerp_transform(&a, &b, 0.5, (0.0, 0.0)).unwrap();
        let TransformFn::Matrix(mx) = m[0] else {
            panic!("{m:?}")
        };
        let d = decompose(&mx);
        assert!(
            (d.scale[0] - 1.5).abs() < 1e-4 && (d.scale[1] - 1.5).abs() < 1e-4,
            "{d:?}"
        );
        assert!((d.angle - 45.0).abs() < 1e-3, "{d:?}");
        // Decompor e recompor devolve a matriz.
        let m = Affine::new(1.2, 0.3, -0.5, 0.9, 10.0, -4.0);
        let r = recompose(&decompose(&m));
        for (x, y) in [
            (m.a, r.a),
            (m.b, r.b),
            (m.c, r.c),
            (m.d, r.d),
            (m.e, r.e),
            (m.f, r.f),
        ] {
            assert!((x - y).abs() < 1e-4, "{m:?} {r:?}");
        }
    }

    #[test]
    fn animation_values_and_keyframes() {
        let css = ":root { --o: .25 } \
                   @keyframes pulse { 50% { opacity: var(--o) } } \
                   @keyframes nudge { 0% { transform: rotate(0) } 25% { transform: rotate(-14deg); animation-timing-function: linear } to { transform: rotate(0) } } \
                   .a { animation: pulse 2s cubic-bezier(.4,0,.6,1) infinite } \
                   .b { animation: 1s ease-out 200ms 2 alternate both nudge, missing 1s; color: red } \
                   .c { animation: none }";
        let doc =
            rush_html::parse("<div class=a id=a></div><div class=b></div><div class=c></div>");
        let sheets = vec![parse_stylesheet(css)];
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let st = crate::compute_styles(&doc, &sheets, &ctx);
        let els: Vec<NodeId> = doc
            .descendants(NodeId::ROOT)
            .filter(|&n| doc.tag(n) == Some("div"))
            .collect();
        let a = st.get(els[0]).unwrap().animation.clone().unwrap();
        let specs = a.specs();
        assert_eq!(specs.len(), 1);
        let (_, spec, set) = &specs[0];
        assert_eq!(spec.duration, 2000.0);
        assert!(spec.iterations.is_infinite());
        let mut out = Vec::new();
        set.sample(0.5, &spec.timing, (0.0, 0.0), &mut out);
        assert_eq!(out, vec![(Prop::Opacity, AnimValue::Num(0.25))]);
        out.clear();
        set.sample(0.0, &spec.timing, (0.0, 0.0), &mut out);
        assert_eq!(
            out,
            vec![(Prop::Opacity, AnimValue::Num(1.0))],
            "0% implícito"
        );

        let b = st.get(els[1]).unwrap().animation.clone().unwrap();
        let specs = b.specs();
        assert_eq!(specs.len(), 1, "`missing` não tem @keyframes");
        let (_, spec, set) = &specs[0];
        assert_eq!(spec.delay, 200.0);
        assert_eq!(spec.iterations, 2.0);
        assert_eq!(spec.direction, Direction::Alternate);
        assert_eq!(spec.fill, FillMode::Both);
        assert_eq!(spec.progress(0.0, false), Some(0.0), "fill backwards");
        assert_eq!(spec.progress(700.0, false), Some(0.5));
        // Segunda iteração vai ao contrário.
        assert!((spec.progress(1450.0, false).unwrap() - 0.75).abs() < 1e-4);
        assert_eq!(
            spec.progress(5000.0, false),
            Some(0.0),
            "terminou no início (alternate)"
        );
        out.clear();
        // 12,5%: metade do trecho 0..25% com ease-out da animação.
        set.sample(0.125, &spec.timing, (0.0, 0.0), &mut out);
        let AnimValue::Transform(Some(t)) = &out[0].1 else {
            panic!("{out:?}")
        };
        let TransformFn::Rotate(deg) = t[0] else {
            panic!()
        };
        let want = -14.0 * timing("ease-out").eval(0.5);
        assert!((deg - want).abs() < 1e-3, "{deg} {want}");
        out.clear();
        // 37,5%: trecho 25%..100% com `linear` do quadro.
        set.sample(0.25 + 0.75 / 2.0, &spec.timing, (0.0, 0.0), &mut out);
        let AnimValue::Transform(Some(t)) = &out[0].1 else {
            panic!()
        };
        assert_eq!(t[0], TransformFn::Rotate(-7.0));
        assert!(st.get(els[2]).unwrap().animation.is_none());
    }

    #[test]
    fn transition_lists() {
        let doc = rush_html::parse("<p id=a></p>");
        let sheets = vec![parse_stylesheet(
            "p { transition: color .2s, opacity 150ms ease-in 50ms; transition-duration: .3s, 1s }",
        )];
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let st = crate::compute_styles(&doc, &sheets, &ctx);
        let p = doc
            .descendants(NodeId::ROOT)
            .find(|&n| doc.tag(n) == Some("p"))
            .unwrap();
        let t = st.get(p).unwrap().transition.clone().unwrap();
        let c = t.spec_for(Prop::Color).unwrap();
        assert_eq!(c.duration, 300.0);
        let o = t.spec_for(Prop::Opacity).unwrap();
        assert_eq!((o.duration, o.delay), (1000.0, 50.0));
        assert_eq!(o.timing, timing("ease-in"));
        assert!(t.spec_for(Prop::Transform).is_none());
    }

    #[test]
    fn transition_start_and_reverse() {
        let mut old = ComputedStyle::initial();
        old.transition = Some(Arc::new(TransitionLists {
            props: vec!["opacity".into()],
            durations: vec![100.0],
            timings: vec![Timing::Linear],
            delays: vec![0.0],
            discrete: Vec::new(),
            vars: Vec::new(),
        }));
        let mut new = old.clone();
        new.opacity = 0.0;
        let mut run = Vec::new();
        let cur = |p| read(p, &old);
        update_transitions(
            &mut run,
            &old,
            &new,
            1000.0,
            Clock::at(1000.0),
            &cur,
            (0.0, 0.0),
        );
        assert_eq!(run.len(), 1);
        assert_eq!(run[0].sample(1050.0, (0.0, 0.0)), AnimValue::Num(0.5));
        // Volta no meio: parte de 0,5 e leva metade do tempo.
        update_transitions(
            &mut run,
            &new,
            &old,
            1050.0,
            Clock::at(1050.0),
            &|_| AnimValue::Num(0.0),
            (0.0, 0.0),
        );
        assert_eq!(run.len(), 1);
        let t = &run[0];
        assert_eq!(t.from, AnimValue::Num(0.5));
        assert_eq!(t.to, AnimValue::Num(1.0));
        assert!((t.duration - 50.0).abs() < 1e-3, "{}", t.duration);
        assert_eq!(t.sample(1075.0, (0.0, 0.0)), AnimValue::Num(0.75));
        assert!(t.finished(1100.0));
        // Sem `transition`, nada começa.
        let mut run = Vec::new();
        let a = ComputedStyle::initial();
        let mut b = a.clone();
        b.opacity = 0.3;
        update_transitions(
            &mut run,
            &a,
            &b,
            0.0,
            Clock::at(0.0),
            &|p| read(p, &a),
            (0.0, 0.0),
        );
        assert!(run.is_empty());
    }

    #[test]
    fn hover_matching_and_sensitivity() {
        let css = "a:hover { color: red } .group:hover .x { opacity: .5 } \
                   .y:is(:where(.group):hover *) { color: blue }";
        let doc =
            rush_html::parse("<a id=a>l</a><div class=group><span class='x y'>t</span></div>");
        let sheets = vec![parse_stylesheet(css)];
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let find = |t: &str| {
            doc.descendants(NodeId::ROOT)
                .find(|&n| doc.tag(n) == Some(t))
                .unwrap()
        };
        let (a, div, span) = (find("a"), find("div"), find("span"));
        let mut sens = hover_sensitive(&doc, &sheets, &ctx);
        sens.sort();
        assert_eq!(sens, vec![a, div]);
        let st = compute_styles_hover(&doc, &sheets, &ctx, &[]);
        assert_eq!(st.get(span).unwrap().opacity, 1.0);
        let st = compute_styles_hover(&doc, &sheets, &ctx, &[div]);
        assert_eq!(st.get(span).unwrap().opacity, 0.5);
        assert_eq!(st.get(span).unwrap().color, Color::rgb(0, 0, 255));
        assert_ne!(st.get(a).unwrap().color, Color::rgb(255, 0, 0));
        let st = compute_styles_hover(&doc, &sheets, &ctx, &[a]);
        assert_eq!(st.get(a).unwrap().color, Color::rgb(255, 0, 0));
    }

    /// O recálculo incremental (só o que o hover alcança) dá o mesmo que a
    /// cascata inteira: no próprio elemento, em descendentes (`group`), em
    /// irmãos e com variáveis mudando no meio da árvore.
    #[test]
    fn incremental_hover_restyle_matches_full_cascade() {
        let css = ":root { --c: rgb(1, 2, 3) } \
                   a:hover { color: red } \
                   .group:hover { --c: rgb(9, 9, 9); font-size: 20px } \
                   .group:hover .x { opacity: .5 } \
                   .y:is(:where(.group):hover *) { color: blue } \
                   .s:hover + .t { background: green } \
                   .t, .z { border-color: var(--c) } \
                   .n:not(:hover) { color: gray }";
        let doc = rush_html::parse(
            "<a id=a class=n>l</a><div class=group><span class='x y'>t<b class=z>z</b></span>\
             <i>i</i></div><p class=s>s</p><p class=t>t</p><p class=t>u</p>",
        );
        let sheets = vec![parse_stylesheet(css)];
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let idx = HoverIndex::new(&sheets);
        let sens = hover_sensitive(&doc, &sheets, &ctx);
        let els: Vec<NodeId> = doc
            .descendants(NodeId::ROOT)
            .filter(|&n| doc.element(n).is_some())
            .collect();
        let (mut st, mut memo) = compute_styles_hover_memo(&doc, &sheets, &ctx, &[]);
        let mut cur: Vec<NodeId> = Vec::new();
        // Entra e sai de cada sensível, sozinho e em par.
        let mut steps: Vec<Vec<NodeId>> = Vec::new();
        for (i, &e) in sens.iter().enumerate() {
            steps.push(vec![e]);
            if let Some(&f) = sens.get(i + 1) {
                steps.push(vec![e, f]);
            }
            steps.push(Vec::new());
        }
        for next in steps {
            let flipped: Vec<NodeId> = next
                .iter()
                .filter(|x| !cur.contains(x))
                .chain(cur.iter().filter(|x| !next.contains(x)))
                .copied()
                .collect();
            let forced = idx.affected(&doc, &flipped);
            let changed = restyle_hover(&doc, &sheets, &ctx, &mut st, &mut memo, &next, &forced);
            let full = compute_styles_hover(&doc, &sheets, &ctx, &next);
            for &x in &els {
                assert_eq!(
                    st.get(x),
                    full.get(x),
                    "{:?} com hover em {next:?}",
                    doc.tag(x)
                );
            }
            if flipped.len() == 1 && doc.tag(flipped[0]) == Some("a") {
                assert!(!changed.is_empty(), "hover no link muda a cor");
            }
            cur = next;
        }
    }

    /// O índice acha os mesmos elementos que comparar cada um com todas as
    /// regras.
    #[test]
    fn hover_index_agrees_with_checking_every_rule() {
        let doc = rush_html::parse(
            "<div id=top class='group card'><a class='x y' href=1>a</a><a>b</a>\
             <p data-k=v class=y>c</p><button type=submit>d</button><i class=off>e</i></div>\
             <section class='card big'><a class=x>f</a><b id=only>g</b></section>",
        );
        let sheets = [
            parse_stylesheet(
                "#only:hover{color:red} .x.y:hover{opacity:0} a:hover{color:red}\
                 .group:hover .y{transform:none} [data-k]:hover{color:blue}\
                 [type=submit]:hover{color:blue} .card:hover > a{color:red}\
                 :is(#top,.big):hover{filter:blur(1px)} :where(p,b):hover{opacity:.5}\
                 a:hover + p{color:red} :root:hover{color:red}\
                 @media (min-width:5000px){.off:hover{color:red}}",
            ),
            parse_stylesheet("a:hover{color:green} button:not(:hover){color:red}"),
        ];
        let c = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let idx = HoverIndex::new(&sheets);
        let all: Vec<NodeId> = doc.descendants(NodeId::ROOT).collect();
        let env = MediaEnv {
            width: 800.0,
            height: 600.0,
            dark: false,
        };
        let mut compounds = Vec::new();
        for r in sheets.iter().flat_map(|s| s.rules.iter()) {
            if r.media.as_ref().map_or(true, |m| m.matches(&env)) {
                r.selectors
                    .iter()
                    .for_each(|s| hover_walk(s, &mut compounds));
            }
        }
        HOVER_ALL.with(|a| a.set(true));
        let want: Vec<NodeId> = all
            .iter()
            .copied()
            .filter(|&n| compounds.iter().any(|c| crate::match_compound(&doc, c, n)))
            .collect();
        HOVER_ALL.with(|a| a.set(false));
        assert_eq!(idx.sensitive_in(&doc, &c, all.iter().copied()), want);
        assert!(want.len() > 6, "{want:?}");

        let subjects = |on: fn(&PaintRule) -> bool| -> Vec<NodeId> {
            let hit = |n: &NodeId| {
                let mut rules = idx.paint.iter().filter(|r| on(r));
                doc.element(*n).is_some() && rules.any(|r| crate::static_selector(&doc, &r.sel, *n))
            };
            all.iter().copied().filter(hit).collect()
        };
        let (layers, _) = idx.paint_subjects(&doc);
        assert_eq!(layers, subjects(|r| r.layer));
        // `.group:hover .y`: o `.y` de dentro do grupo, não os outros.
        let one = [parse_stylesheet(".big:hover > *{opacity:.5}")];
        let (inside, _) = HoverIndex::new(&one).paint_subjects(&doc);
        let names: Vec<_> = inside.iter().map(|n| doc.tag(*n).unwrap()).collect();
        assert_eq!(names, ["a", "b"]);
        // Regras repetidas entre folhas viram uma só.
        let a = idx
            .rules
            .iter()
            .filter(|r| r.subject.tag.as_deref() == Some("a"));
        assert_eq!(a.filter(|r| r.reach == Reach::Itself).count(), 1);
    }
}
