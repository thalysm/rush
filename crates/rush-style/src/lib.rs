//! Motor de estilo do Rush: casa seletores contra o DOM, aplica a cascata
//! (origem, `!important`, especificidade, ordem), resolve `var()` e herança e
//! produz um `ComputedStyle` por elemento.
//!
//! Desempenho: as regras são indexadas pelo seletor mais à direita (id,
//! classe ou tag), então cada elemento só testa as regras que podem casar.

mod ambient;
pub mod anim;
pub mod animatable;
mod apply;
mod computed;
mod container;
mod cursor;
mod ext;
pub mod fields;
mod forced;
pub mod hidden;
pub mod tracks;
use rush_dom::fx;
pub mod hit;
pub mod inspect;
mod invalidation;
pub mod matched;
mod par;
pub mod part;
mod pseudo;
pub mod registered;
mod sheets;
pub mod state;
mod units;
pub mod validity;

use fx::FxMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

pub use apply::LenCtx;
pub use computed::*;
pub use container::{
    container_changes, containers, measure_containers, set_containers, uses_containers,
    ContainerBox,
};
use container::{container_matches, container_size};
pub use ext::*;
pub use invalidation::{Invalidation, Present, Scope, Touch};
pub use par::split_small_documents;
pub use pseudo::{materialize_pseudos, PSEUDO_TAG};
pub use rush_css::PseudoElement;
pub use sheets::{SheetChange, SheetSet};
pub use units::{
    export_units, font_units, has_missing_fonts, import_units, measure_missing_fonts,
    set_font_units, take_missing_fonts, FontUnits,
};

use rush_css::{
    parse_declarations, parse_stylesheet, AttrOp, AttrSelector, Combinator, Compound, Declaration,
    MediaEnv, Pseudo, Selector, StyleRule, Stylesheet, Validity, Value, UNLAYERED,
};
use rush_dom::{Document, ElementData, NodeData, NodeId};

fn ua_sheet() -> &'static Stylesheet {
    static UA: OnceLock<Stylesheet> = OnceLock::new();
    UA.get_or_init(|| parse_stylesheet(include_str!("ua.css")))
}

/// Regras extras do modo de compatibilidade (spec HTML, seção "Rendering"):
/// tabelas não herdam fonte nem alinhamento do texto ao redor.
fn quirks_sheet() -> &'static Stylesheet {
    static Q: OnceLock<Stylesheet> = OnceLock::new();
    Q.get_or_init(|| {
        parse_stylesheet(
            "table { font-weight: normal; font-style: normal; font-size: medium;              line-height: normal; white-space: normal; text-align: start; }",
        )
    })
}

#[derive(Clone, Copy, Debug)]
pub struct StyleContext {
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub dark: bool,
}

/// Estilos computados de um documento. Elementos com estilos idênticos
/// consecutivos (irmãos comuns, como `<li>`s) compartilham a mesma entrada.
#[derive(Clone, Debug, Default)]
pub struct Styles {
    map: Vec<u32>,
    /// Em `Arc`: cada layout trabalha numa cópia, com poucos estilos mudados.
    table: Vec<Arc<ComputedStyle>>,
    /// O layout registra a caixa de todos os elementos, não só a dos marcados
    /// com [`ComputedStyle::anchor`].
    pub all_boxes: bool,
    /// Nós de texto que mostram um trecho de outro (a primeira letra e o
    /// resto): o nó do documento e o byte em que o trecho começa.
    pub excerpts: rush_dom::NodeMap<(NodeId, u32)>,
    /// O endereço ([`part`]) dos pseudo-elementos que viraram nós numa cópia
    /// do documento, para os que o motor marcou.
    pub parts: rush_dom::NodeMap<NodeId>,
}

impl Styles {
    pub fn get(&self, id: NodeId) -> Option<&ComputedStyle> {
        match self.map.get(id.index()) {
            Some(&i) => self.table.get(i as usize).map(|s| &**s),
            None => self.part(id),
        }
    }

    #[cold]
    fn part(&self, id: NodeId) -> Option<&ComputedStyle> {
        let (host, which) = part::split(id)?;
        self.get(host)?.pseudo.as_deref()?.part(which)
    }

    /// Como [`Styles::get`], para guardar sem copiar o estilo.
    pub fn shared(&self, id: NodeId) -> Option<Arc<ComputedStyle>> {
        match self.map.get(id.index()) {
            Some(&i) => self.table.get(i as usize).cloned(),
            None => self.part(id).cloned().map(Arc::new),
        }
    }

    /// Estilo de `id` para mudar só este elemento (a entrada deixa de ser
    /// compartilhada com os irmãos). Usado pelo motor para aplicar valores
    /// animados antes do layout.
    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut ComputedStyle> {
        if let Some((host, which)) = part::split(id) {
            self.part(id)?;
            let p = self.get_mut(host)?.pseudo.as_mut()?;
            return Arc::make_mut(p).part_mut(which);
        }
        let i = *self.map.get(id.index())? as usize;
        let s = self.table.get(i)?.clone();
        self.table.push(s);
        let j = self.table.len() - 1;
        self.map[id.index()] = j as u32;
        self.table.get_mut(j).map(Arc::make_mut)
    }

    pub fn unique_count(&self) -> usize {
        self.table.len()
    }

    /// Deixa na tabela só as entradas usadas.
    fn compact(&mut self) {
        let mut remap = vec![u32::MAX; self.table.len()];
        let mut table = Vec::new();
        for m in self.map.iter_mut() {
            if *m == u32::MAX {
                continue;
            }
            let r = &mut remap[*m as usize];
            if *r == u32::MAX {
                *r = table.len() as u32;
                table.push(self.table[*m as usize].clone());
            }
            *m = *r;
        }
        self.table = table;
    }
}

/// Filtro de Bloom das etiquetas, ids e classes de um elemento e dos
/// ancestrais dele: um seletor que pede um ancestral ausente é descartado
/// sem subir a árvore. Com 64 bits, meia dúzia de ancestrais com quatro
/// classes cada já o enchia, e quase nada era descartado. Dois bits por
/// nome: com um só, um seletor azarado passava em todos os links da página.
#[derive(Clone, Copy, Default, PartialEq)]
struct Bloom([u64; 8]);

impl Bloom {
    #[inline]
    fn add(&mut self, kind: u8, s: &str) {
        let mut h: u64 = 0xcbf29ce484222325 ^ (kind as u64);
        for b in s.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        for h in [h ^ (h >> 32), h >> 17] {
            self.0[(h >> 6) as usize & 7] |= 1 << (h & 63);
        }
    }

    #[inline]
    fn join(mut self, o: Bloom) -> Bloom {
        for (a, b) in self.0.iter_mut().zip(o.0) {
            *a |= b;
        }
        self
    }

    /// Tem todos os bits de `want`?
    #[inline]
    fn has(&self, want: &Bloom) -> bool {
        self.0.iter().zip(want.0).all(|(a, b)| a & b == b)
    }

    fn add_compound(&mut self, c: &Compound) {
        if let Some(t) = &c.tag {
            self.add(1, t);
        }
        if let Some(id) = &c.id {
            self.add(2, id);
        }
        for cl in &c.classes {
            self.add(3, cl);
        }
    }
}

#[inline]
fn element_bloom(el: &ElementData) -> Bloom {
    let mut m = Bloom::default();
    m.add(1, &el.tag);
    if let Some(id) = el.id() {
        m.add(2, id);
    }
    for c in el.classes() {
        m.add(3, c);
    }
    m
}

/// O que os ancestrais do sujeito de `sel` precisam ter.
fn selector_ancestor_mask(sel: &Selector) -> Bloom {
    let mut mask = Bloom::default();
    add_ancestors(sel, &mut mask);
    mask
}

fn add_ancestors(sel: &Selector, mask: &mut Bloom) {
    let n = sel.compounds.len();
    for (i, c) in sel.compounds.iter().enumerate() {
        // Um irmão não é ancestral, mas os ancestrais dele são os mesmos.
        let above = i + 1 < n
            && matches!(
                sel.combinators[i],
                Combinator::Descendant | Combinator::Child
            );
        if above {
            mask.add_compound(c);
        }
        for p in &c.pseudos {
            match p {
                // `:is(.a) .b`, o que o aninhamento do CSS vira.
                Pseudo::Is(l) if above && l.len() == 1 => mask.add_compound(&l[0]),
                Pseudo::Matches(l) | Pseudo::Where(l) if l.len() == 1 => {
                    add_ancestors(&l[0], mask);
                    if above {
                        mask.add_compound(l[0].subject());
                    }
                }
                _ => {}
            }
        }
    }
}

/// Onde uma regra entra no índice ([`OwnedIndex`]).
#[derive(Clone, PartialEq)]
enum Bucket {
    Id(Box<str>),
    Class(Box<str>),
    Tag(Box<str>),
    Attr(Box<str>),
    /// `:root`: só a raiz do documento.
    Root,
}

/// Alternativas de um `:is()` que ainda valem uma entrada cada.
const MAX_BUCKETS: usize = 24;

/// As entradas do índice em que o composto `c` precisa estar para nenhum
/// elemento que ele case ficar de fora. `None`: qualquer elemento serve.
fn buckets(c: &Compound, uses: &FxMap<&str, u32>) -> Option<Vec<Bucket>> {
    if let Some(id) = &c.id {
        return Some(vec![Bucket::Id(id.clone())]);
    }
    let rare = |k: &str| uses.get(k).copied().unwrap_or(0);
    if let Some(k) = c.classes.iter().min_by_key(|k| rare(k)) {
        return Some(vec![Bucket::Class(k.clone())]);
    }
    for p in &c.pseudos {
        let subjects: Vec<&Compound> = match p {
            Pseudo::Root => return Some(vec![Bucket::Root]),
            Pseudo::Is(l) => l.iter().collect(),
            Pseudo::Matches(l) | Pseudo::Where(l) => l.iter().map(Selector::subject).collect(),
            _ => continue,
        };
        // Uma alternativa sem nada raro (`:is(a, *)`) desfaz o ganho.
        let all: Option<Vec<_>> = subjects.into_iter().map(|s| buckets(s, uses)).collect();
        if let Some(all) = all.filter(|a| !a.is_empty()) {
            let mut out: Vec<Bucket> = Vec::new();
            for b in all.into_iter().flatten() {
                if !out.contains(&b) {
                    out.push(b);
                }
            }
            if out.len() <= MAX_BUCKETS {
                return Some(out);
            }
        }
    }
    // Um `data-*` ou `aria-*` é mais raro do que a etiqueta.
    let common = |n: &str| matches!(n, "class" | "href" | "type" | "style" | "id" | "src");
    if let Some(a) = c.attrs.iter().find(|a| !common(&a.name)) {
        return Some(vec![Bucket::Attr(a.name.clone())]);
    }
    if let Some(t) = &c.tag {
        return Some(vec![Bucket::Tag(t.clone())]);
    }
    let a = c.attrs.first()?;
    Some(vec![Bucket::Attr(a.name.clone())])
}

#[derive(Clone, Copy)]
struct RuleRef<'a> {
    origin: u8,
    order: u32,
    layer: u32,
    rule: &'a StyleRule,
    sel: &'a Selector,
}

/// Origens na cascata. Entre os atributos de apresentação e a página ficam as
/// folhas de dentro de um shadow root que falam do host ou do que os slots
/// receberam (`AUTHOR` menos a profundidade): a página vence as normais e
/// perde das `!important`.
const HINTS: u8 = 1;
const AUTHOR: u8 = 32;

/// Folha de uma [`IdxRef`]: o UA e o modo de compatibilidade ficam fora
/// das folhas do autor.
const UA_SHEET: u32 = u32::MAX;
const QUIRKS_SHEET: u32 = u32::MAX - 1;

/// Uma regra do índice, pela posição (folha, regra, seletor): o índice não
/// prende as folhas e pode ser guardado entre cálculos ([`StyleMemo`]).
#[derive(Clone, Copy)]
struct IdxRef {
    sheet: u32,
    rule: u32,
    sel: u32,
    origin: u8,
    order: u32,
    /// Precedência da camada entre todas as folhas.
    layer: u32,
    anc_mask: Bloom,
    /// Está em mais de uma lista (as alternativas de um `:is()`).
    many: bool,
}

/// O que o índice supõe das folhas: endereço e tamanho das listas de
/// regras de cada folha, a janela das media queries e o modo do documento.
#[derive(Clone, Default, PartialEq)]
struct IndexKey {
    sheets: Vec<(SameRules, Vec<Box<str>>)>,
    env: (u32, u32, bool),
    quirks: bool,
    /// Cascata da impressão (`rush_css::print_media`).
    print: bool,
}

/// As regras de uma folha, comparadas pelo endereço (guardar a referência
/// impede que outra folha venha a ocupar o mesmo).
#[derive(Clone)]
struct SameRules(Arc<Vec<rush_css::StyleRule>>);

impl PartialEq for SameRules {
    fn eq(&self, o: &SameRules) -> bool {
        Arc::ptr_eq(&self.0, &o.0)
    }
}

impl IndexKey {
    fn of(doc: &Document, author: &[Stylesheet], env: &MediaEnv) -> IndexKey {
        IndexKey {
            sheets: author
                .iter()
                .map(|s| (SameRules(s.rules.clone()), s.layers.clone()))
                .collect(),
            env: (env.width.to_bits(), env.height.to_bits(), env.dark),
            quirks: doc.quirks,
            print: rush_css::print_media(),
        }
    }
}

/// Regras indexadas pelo sujeito do seletor: id, a classe mais rara, as
/// alternativas de um `:is()`, `:root`, atributo, etiqueta ou nada
/// ([`buckets`]). Uma regra pode estar em mais de uma lista.
#[derive(Default)]
struct OwnedIndex {
    key: IndexKey,
    by_id: FxMap<Box<str>, Vec<IdxRef>>,
    by_class: FxMap<Box<str>, Vec<IdxRef>>,
    by_tag: FxMap<Box<str>, Vec<IdxRef>>,
    by_attr: FxMap<Box<str>, Vec<IdxRef>>,
    root: Vec<IdxRef>,
    universal: Vec<IdxRef>,
    /// Regras do host (`:host`) e do que os slots receberam (`::slotted()`):
    /// valem fora do shadow root da folha ([`Outside`]).
    host: Vec<IdxRef>,
    slotted: Vec<IdxRef>,
    /// Regras de `::part()`: valem dentro do shadow root do host.
    parts: Vec<IdxRef>,
}

thread_local! {
    /// O último índice das folhas de um documento: a tela e a leitura de
    /// geometria do JS calculam sobre as mesmas folhas, e cada uma montava o
    /// seu.
    static LAST_INDEX: std::cell::RefCell<std::sync::Weak<OwnedIndex>> =
        std::cell::RefCell::default();
}

impl OwnedIndex {
    /// O índice destas folhas: o último montado nesta thread, se é o delas.
    fn shared(doc: &Document, author: &[Stylesheet], env: &MediaEnv) -> Arc<OwnedIndex> {
        let key = IndexKey::of(doc, author, env);
        let last = LAST_INDEX.with(|l| l.borrow().upgrade());
        if let Some(ix) = last.filter(|ix| ix.key == key) {
            return ix;
        }
        let ix = Arc::new(OwnedIndex::build(doc, author, env));
        LAST_INDEX.with(|l| *l.borrow_mut() = Arc::downgrade(&ix));
        ix
    }

    fn build(doc: &Document, author: &[Stylesheet], env: &MediaEnv) -> OwnedIndex {
        let mut ix = OwnedIndex {
            key: IndexKey::of(doc, author, env),
            ..OwnedIndex::default()
        };
        // Quantas regras citam cada classe no sujeito. No airbnb todas são
        // `.dir.nome`: pela primeira classe, cada elemento testava 7 mil.
        let mut uses: FxMap<&str, u32> = FxMap::default();
        for sel in author
            .iter()
            .flat_map(|s| s.rules.iter())
            .flat_map(|r| &r.selectors)
        {
            let classes = &sel.subject().classes;
            if classes.len() > 1 {
                for k in classes {
                    *uses.entry(k).or_default() += 1;
                }
            }
        }
        let mut order = 0;
        ix.add_sheet(ua_sheet(), UA_SHEET, 0, env, &[], &uses, &mut order);
        if doc.quirks {
            ix.add_sheet(quirks_sheet(), QUIRKS_SHEET, 0, env, &[], &uses, &mut order);
        }
        let layers = rush_css::layer_ranks(author);
        // As do usuário entram na origem do navegador, depois dela.
        for (i, s) in author.iter().enumerate().filter(|(_, s)| s.user) {
            ix.add_sheet(s, i as u32, 0, env, &layers[i], &uses, &mut order);
        }
        for (i, s) in author.iter().enumerate().filter(|(_, s)| !s.user) {
            ix.add_sheet(s, i as u32, AUTHOR, env, &layers[i], &uses, &mut order);
        }
        ix
    }

    #[allow(clippy::too_many_arguments)]
    fn add_sheet(
        &mut self,
        sheet: &Stylesheet,
        sheet_id: u32,
        origin: u8,
        env: &MediaEnv,
        layers: &[u32],
        uses: &FxMap<&str, u32>,
        order: &mut u32,
    ) {
        for (ri, rule) in sheet.rules.iter().enumerate() {
            if let Some(m) = &rule.media {
                if !m.matches(env) {
                    continue;
                }
            }
            for (si, sel) in rule.selectors.iter().enumerate() {
                *order += 1;
                if never_applies(sel) {
                    continue;
                }
                let mut r = IdxRef {
                    sheet: sheet_id,
                    rule: ri as u32,
                    sel: si as u32,
                    origin,
                    order: *order,
                    layer: rush_css::global_layer(layers, rule.layer),
                    anc_mask: selector_ancestor_mask(sel),
                    many: false,
                };
                let subj = sel.subject();
                if sel.pseudo_element() == Some(PseudoElement::Slotted) {
                    self.slotted.push(r);
                    continue;
                }
                if subj.part.is_some() {
                    self.parts.push(r);
                    continue;
                }
                if subj.wants_host() {
                    self.host.push(r);
                    continue;
                }
                let Some(list) = buckets(subj, uses) else {
                    self.universal.push(r);
                    continue;
                };
                r.many = list.len() > 1;
                for b in list {
                    let list = match b {
                        Bucket::Id(k) => self.by_id.entry(k).or_default(),
                        Bucket::Class(k) => self.by_class.entry(k).or_default(),
                        Bucket::Tag(k) => self.by_tag.entry(k).or_default(),
                        Bucket::Attr(k) => self.by_attr.entry(k).or_default(),
                        Bucket::Root => &mut self.root,
                    };
                    list.push(r);
                }
            }
        }
    }
}

/// O seletor nunca contribui para a cascata: tem pseudo-classe que aqui
/// nunca casa (`Pseudo::Never`) ou estiliza um pseudo-elemento que
/// [`Cascade::one`] não gera (`::-webkit-scrollbar`,
/// `::-webkit-resizer`...). Esses seletores não têm classe nem tag no
/// sujeito e caíam na lista universal, testada em todo elemento: no Tailwind
/// eram mais da metade dela.
fn never_applies(sel: &Selector) -> bool {
    sel.compounds
        .iter()
        .chain(sel.subject().part.iter().map(|p| &p.state))
        .any(|c| c.pseudos.iter().any(|p| matches!(p, Pseudo::Never(_))))
        || !matches!(
            sel.pseudo_element(),
            None | Some(
                PseudoElement::Before
                    | PseudoElement::After
                    | PseudoElement::FirstLetter
                    | PseudoElement::Marker
                    | PseudoElement::Placeholder
                    | PseudoElement::Selection
                    | PseudoElement::Scrollbar
                    | PseudoElement::SpinButton
                    | PseudoElement::PickerIndicator
                    | PseudoElement::FileSelectorButton
                    | PseudoElement::ProgressBar
                    | PseudoElement::ProgressValue
                    | PseudoElement::MeterBar
                    | PseudoElement::MeterValue
                    | PseudoElement::Slotted
                    | PseudoElement::Part
                    | PseudoElement::Backdrop
            )
        )
}

/// O índice sobre as folhas de um cálculo.
struct RuleIndex<'a> {
    owned: Arc<OwnedIndex>,
    author: &'a [Stylesheet],
}

impl<'a> RuleIndex<'a> {
    fn resolve(&self, r: &IdxRef) -> Option<RuleRef<'a>> {
        let sheet: &'a Stylesheet = match r.sheet {
            UA_SHEET => ua_sheet(),
            QUIRKS_SHEET => quirks_sheet(),
            i => self.author.get(i as usize)?,
        };
        let rule = sheet.rules.get(r.rule as usize)?;
        let sel = rule.selectors.get(r.sel as usize)?;
        Some(RuleRef {
            origin: r.origin,
            order: r.order,
            layer: r.layer,
            rule,
            sel,
        })
    }

    /// Regras que podem casar `el`, dados os ancestrais dele (`above`).
    /// `root`: ele é a raiz do documento.
    fn candidates(&self, el: &ElementData, root: bool, above: &Bloom, out: &mut Vec<RuleRef<'a>>) {
        out.clear();
        self.each(el, root, above, &mut |r| {
            if !r.many || !out.iter().any(|o| o.order == r.order) {
                out.extend(self.resolve(r));
            }
        });
    }

    /// Como [`RuleIndex::candidates`]; uma regra de várias listas pode vir
    /// repetida.
    fn each(&self, el: &ElementData, root: bool, above: &Bloom, out: &mut impl FnMut(&IdxRef)) {
        let ix = &*self.owned;
        let mut extend = |list: &[IdxRef]| {
            list.iter()
                .filter(|r| above.has(&r.anc_mask))
                .for_each(&mut *out);
        };
        if root {
            extend(&ix.root);
        }
        if let Some(id) = el.id() {
            if let Some(v) = ix.by_id.get(id) {
                extend(v);
            }
        }
        for c in el.classes() {
            if let Some(v) = ix.by_class.get(c) {
                extend(v);
            }
        }
        if let Some(v) = ix.by_tag.get(&*el.tag) {
            extend(v);
        }
        if !ix.by_attr.is_empty() {
            for a in &el.attrs {
                if let Some(v) = ix.by_attr.get(&*a.name) {
                    extend(v);
                }
            }
        }
        extend(&ix.universal);
    }
}

// ---------------------------------------------------------------- matching

fn parent_element(doc: &Document, id: NodeId) -> Option<NodeId> {
    doc.parent(id).filter(|&p| doc.element(p).is_some())
}

/// O elemento casa o seletor? Seletores de pseudo-elemento (`p::before`)
/// nunca casam o elemento em si (ver [`matches_host`]).
pub fn matches_selector(doc: &Document, sel: &Selector, el: NodeId) -> bool {
    sel.pseudo_element().is_none() && match_from(doc, sel, sel.compounds.len() - 1, el)
}

/// Como [`matches_selector`], ignorando o pseudo-elemento do sujeito: o
/// elemento é o dono do pseudo-elemento que o seletor estiliza.
pub(crate) fn matches_host(doc: &Document, sel: &Selector, el: NodeId) -> bool {
    match_from(doc, sel, sel.compounds.len() - 1, el)
}

thread_local! {
    /// Raiz do `@scope` da regra em teste (`:scope`).
    static SCOPE_ROOT: std::cell::Cell<Option<NodeId>> = const { std::cell::Cell::new(None) };
    /// Host do shadow root da folha em teste (`:host`).
    static HOST: std::cell::Cell<Option<NodeId>> = const { std::cell::Cell::new(None) };
}

/// Roda `f` com `:host` valendo para `host`.
pub(crate) fn with_host<T>(host: Option<NodeId>, f: impl FnOnce() -> T) -> T {
    let old = HOST.with(|h| h.replace(host));
    let out = f();
    HOST.with(|h| h.set(old));
    out
}

/// Pai de `el` para o composto `next`: do topo de um shadow root só se chega
/// ao host com um composto que fale dele (`:host(.x) .y`).
fn climb(doc: &Document, el: NodeId, next: &Compound) -> Option<NodeId> {
    parent_element(doc, el).or_else(|| {
        let h = HOST.with(|h| h.get())?;
        (next.wants_host() && doc.shadow_host(doc.parent(el)?) == Some(h)).then_some(h)
    })
}

/// `sel`, um dos seletores de `rule`, casa `el`? Como [`matches_selector`],
/// respeitando os `@scope` em volta da regra.
pub fn rule_matches(
    doc: &Document,
    rule: &rush_css::StyleRule,
    sel: &Selector,
    el: NodeId,
) -> bool {
    in_scope(doc, rule, el, || matches_selector(doc, sel, el))
}

/// As de `@starting-style` nunca valem no estilo do elemento.
fn in_scope(
    doc: &Document,
    rule: &rush_css::StyleRule,
    el: NodeId,
    test: impl Fn() -> bool,
) -> bool {
    !rule.starting && scoped(doc, rule, el, test)
}

fn scoped(doc: &Document, rule: &rush_css::StyleRule, el: NodeId, test: impl Fn() -> bool) -> bool {
    let Some(scopes) = &rule.scope else {
        return test();
    };
    let hit = scope_step(doc, scopes, None, el, &test);
    SCOPE_ROOT.with(|s| s.set(None));
    hit
}

/// Experimenta as raízes possíveis do primeiro `@scope` de `list` (dentro de
/// `outer`, a raiz do anterior) e segue para os de dentro.
fn scope_step(
    doc: &Document,
    list: &[rush_css::ScopeRule],
    outer: Option<NodeId>,
    el: NodeId,
    test: &dyn Fn() -> bool,
) -> bool {
    let set = |r| SCOPE_ROOT.with(|s| s.set(r));
    let Some((sc, rest)) = list.split_first() else {
        set(outer);
        return test();
    };
    let mut path = Vec::new();
    let mut cur = Some(el);
    while let Some(root) = cur.filter(|&n| doc.element(n).is_some()) {
        set(outer);
        let is_root = if sc.start.is_empty() {
            doc.parent(root) == Some(NodeId::ROOT)
        } else {
            sc.start.iter().any(|s| matches_selector(doc, s, root))
        };
        if is_root {
            set(Some(root));
            let cut = path
                .iter()
                .any(|&n| sc.end.iter().any(|s| matches_selector(doc, s, n)));
            if !cut && scope_step(doc, rest, Some(root), el, test) {
                return true;
            }
        }
        if Some(root) == outer {
            break;
        }
        path.push(root);
        cur = doc.parent(root);
    }
    false
}

/// Tamanho mínimo de fonte (px) do navegador, como o "tamanho mínimo"
/// das configurações de fontes do Chrome: tamanhos computados menores
/// sobem para ele (0 fica 0). Bits de um `f32`; 0 = sem mínimo.
static MIN_FONT_SIZE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Define o tamanho mínimo de fonte (px; `0` desliga). Vale para os
/// próximos cálculos de estilo do processo.
pub fn set_minimum_font_size(px: f32) {
    let v = if px.is_finite() {
        px.clamp(0.0, 72.0)
    } else {
        0.0
    };
    MIN_FONT_SIZE.store(v.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

/// O mínimo em uso (ver [`set_minimum_font_size`]).
pub fn minimum_font_size() -> f32 {
    f32::from_bits(MIN_FONT_SIZE.load(std::sync::atomic::Ordering::Relaxed))
}

thread_local! {
    /// Janela do cálculo de estilos em curso (`vw`, `vh` numa consulta de contêiner).
    static VIEWPORT: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((1280.0, 800.0)) };
}

thread_local! {
    /// Elemento com o foco e se o foco é "visível" (teclado, campo de texto).
    static FOCUS: std::cell::Cell<(Option<NodeId>, bool)> = const { std::cell::Cell::new((None, false)) };
}

/// Informa o elemento com o foco (`:focus`, `:focus-within`) e se o anel de
/// foco deve aparecer (`:focus-visible`: navegação por teclado ou campo de
/// texto). Vale para os cálculos de estilo seguintes nesta thread; quem
/// muda o foco avisa o documento
/// (`Document::touch_focus`).
pub fn set_focus(node: Option<NodeId>, visible: bool) {
    FOCUS.with(|f| f.set((node, visible)));
}

/// O elemento com o foco agora (ver [`set_focus`]).
pub fn focused() -> Option<NodeId> {
    FOCUS.with(|f| f.get().0)
}

/// O que [`set_focus`] guardou, para repassar a outra thread.
pub fn focus_state() -> (Option<NodeId>, bool) {
    FOCUS.with(|f| f.get())
}

/// Quem pode mudar de estilo quando um estado muda em `nodes`: eles, os
/// ancestrais, os descendentes e os irmãos seguintes (com os descendentes).
pub fn states_affected(doc: &Document, nodes: &[NodeId]) -> Vec<NodeId> {
    let mut out = Vec::new();
    for &n in nodes {
        if doc.element(n).is_none() {
            continue;
        }
        out.push(n);
        out.extend(doc.descendants(n).filter(|&d| doc.element(d).is_some()));
        let mut cur = parent_element(doc, n);
        while let Some(p) = cur {
            out.push(p);
            cur = parent_element(doc, p);
        }
        let mut sib = doc.next_element_sibling(n);
        while let Some(s) = sib {
            out.push(s);
            out.extend(doc.descendants(s).filter(|&d| doc.element(d).is_some()));
            sib = doc.next_element_sibling(s);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

fn is_focused(id: NodeId) -> bool {
    FOCUS.with(|f| f.get().0 == Some(id)) || state::forced(id) & state::FOCUS != 0
}

/// Elemento de formulário que aceita `disabled`.
fn form_control(tag: &str) -> bool {
    matches!(
        tag,
        "button" | "input" | "select" | "textarea" | "option" | "optgroup" | "fieldset"
    )
}

/// Campo de texto editável (o foco nele é sempre "visível").
fn text_field(el: &ElementData) -> bool {
    match &*el.tag {
        "textarea" => true,
        "input" => !matches!(
            el.attr("type")
                .unwrap_or("text")
                .to_ascii_lowercase()
                .as_str(),
            "checkbox"
                | "radio"
                | "button"
                | "submit"
                | "reset"
                | "image"
                | "file"
                | "hidden"
                | "range"
                | "color"
        ),
        _ => el.attr("contenteditable").is_some_and(|v| v != "false"),
    }
}

/// Respostas de `:has()` durante uma cascata, pelo endereço do argumento e o
/// elemento: nem o documento nem as folhas mudam enquanto ela roda. Sem isto,
/// `:has()` com muitos candidatos (airbnb, Notion) varria as mesmas subárvores
/// a cada pergunta, e uma cascata levava segundos.
struct HasMemo {
    /// Cascata de dentro (um `<svg>` ou documento à parte): quem abriu fecha.
    outer: bool,
}

thread_local! {
    static HAS: std::cell::RefCell<Option<FxMap<(usize, u32), bool>>> =
        const { std::cell::RefCell::new(None) };
}

impl HasMemo {
    fn open() -> HasMemo {
        HAS.with(|h| {
            let mut h = h.borrow_mut();
            let outer = h.is_none();
            *h = Some(FxMap::default());
            HasMemo { outer }
        })
    }
}

impl Drop for HasMemo {
    fn drop(&mut self) {
        // A de fora recomeça vazia: os endereços valem para outro documento.
        HAS.with(|h| *h.borrow_mut() = (!self.outer).then(FxMap::default));
    }
}

/// `:has()`: algum elemento na relação `comb` com `id` casa `sel`.
fn has_match(doc: &Document, comb: Combinator, sel: &Selector, id: NodeId) -> bool {
    let key = sel as *const Selector as usize;
    let known = HAS.with(|h| h.borrow().as_ref().map(|m| m.get(&(key, id.0)).copied()));
    let Some(known) = known else {
        return has_scan(doc, comb, sel, id).is_some();
    };
    if let Some(k) = known {
        return k;
    }
    let found = has_scan(doc, comb, sel, id);
    HAS.with(|h| {
        let mut h = h.borrow_mut();
        let Some(m) = h.as_mut() else { return };
        m.insert((key, id.0), found.is_some());
        if comb != Combinator::Descendant {
            return;
        }
        match found {
            // Quem está entre os dois também tem o achado abaixo.
            Some(d) => {
                let mut cur = doc.parent(d);
                while let Some(p) = cur.filter(|p| *p != id) {
                    m.insert((key, p.0), true);
                    cur = doc.parent(p);
                }
            }
            // Nada aqui embaixo: nada abaixo de ninguém daqui.
            None => m.extend(
                doc.descendants(id)
                    .filter(|&d| doc.element(d).is_some())
                    .map(|d| ((key, d.0), false)),
            ),
        }
    });
    found.is_some()
}

/// O elemento que faz `:has()` valer em `id`.
fn has_scan(doc: &Document, comb: Combinator, sel: &Selector, id: NodeId) -> Option<NodeId> {
    match comb {
        Combinator::Descendant => doc
            .descendants(id)
            .find(|&d| doc.element(d).is_some() && matches_selector(doc, sel, d)),
        Combinator::Child => doc
            .children(id)
            .find(|&d| doc.element(d).is_some() && matches_selector(doc, sel, d)),
        Combinator::NextSibling => doc
            .next_element_sibling(id)
            .filter(|&s| matches_selector(doc, sel, s)),
        Combinator::SubsequentSibling => {
            let mut cur = doc.next_element_sibling(id);
            while let Some(s) = cur {
                if matches_selector(doc, sel, s) {
                    return Some(s);
                }
                cur = doc.next_element_sibling(s);
            }
            None
        }
    }
}

/// Posição de `id` entre os irmãos que contam para `:nth-*` (a partir de 1).
fn nth_index(doc: &Document, nth: &rush_css::Nth, el: &ElementData, id: NodeId) -> Option<i32> {
    let counts = |s: NodeId| {
        (!nth.of_type || doc.tag(s) == Some(&*el.tag))
            && (nth.of.is_empty() || nth.of.iter().any(|q| matches_selector(doc, q, s)))
    };
    if !counts(id) {
        return None;
    }
    let mut n = 1;
    let step = |s: NodeId| {
        if nth.last {
            doc.next_element_sibling(s)
        } else {
            doc.prev_element_sibling(s)
        }
    };
    let mut cur = step(id);
    while let Some(s) = cur {
        if counts(s) {
            n += 1;
        }
        cur = step(s);
    }
    Some(n)
}

/// Resultado de casar um seletor até um ponto. Quando não casa, diz até onde
/// não adianta continuar procurando: sem isto, `.q ~ li ~ li b` refazia a
/// busca nos mesmos irmãos a cada irmão, e o custo crescia ao cubo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tried {
    Yes,
    /// Este elemento não casa; outro pode.
    No,
    /// Nem este nem os irmãos anteriores.
    NoSibling,
    /// Nem este, nem os irmãos, nem quem está acima.
    Never,
}

fn match_from(doc: &Document, sel: &Selector, idx: usize, el: NodeId) -> bool {
    fit_from(doc, sel, idx, el) == Tried::Yes
}

fn fit_from(doc: &Document, sel: &Selector, idx: usize, el: NodeId) -> Tried {
    if !match_compound(doc, &sel.compounds[idx], el) {
        return Tried::No;
    }
    if idx == 0 {
        return Tried::Yes;
    }
    // Acima do host a folha não enxerga nada.
    if HOST.with(|h| h.get()) == Some(el) {
        return Tried::Never;
    }
    let next = &sel.compounds[idx - 1];
    match sel.combinators[idx - 1] {
        Combinator::Child => match climb(doc, el, next) {
            Some(p) => match fit_from(doc, sel, idx - 1, p) {
                // Os irmãos têm o mesmo pai.
                Tried::No => Tried::NoSibling,
                f => f,
            },
            None => Tried::NoSibling,
        },
        Combinator::Descendant => {
            let mut cur = climb(doc, el, next);
            while let Some(p) = cur {
                let f = fit_from(doc, sel, idx - 1, p);
                if f == Tried::Yes || f == Tried::Never {
                    return f;
                }
                if HOST.with(|h| h.get()) == Some(p) {
                    break;
                }
                cur = climb(doc, p, next);
            }
            Tried::Never
        }
        Combinator::NextSibling => doc
            .prev_element_sibling(el)
            .map_or(Tried::NoSibling, |s| fit_from(doc, sel, idx - 1, s)),
        Combinator::SubsequentSibling => {
            let mut cur = doc.prev_element_sibling(el);
            while let Some(s) = cur {
                let f = fit_from(doc, sel, idx - 1, s);
                if f != Tried::No {
                    return f;
                }
                cur = doc.prev_element_sibling(s);
            }
            Tried::NoSibling
        }
    }
}

fn match_attr(el: &ElementData, a: &AttrSelector) -> bool {
    let Some(v) = el.attr(&a.name) else {
        return false;
    };
    if a.op == AttrOp::Exists {
        return true;
    }
    if !a.case_insensitive {
        let want: &str = &a.value;
        return match a.op {
            AttrOp::Exists => true,
            AttrOp::Equals => v == want,
            AttrOp::Includes => v.split_ascii_whitespace().any(|w| w == want),
            AttrOp::DashMatch => {
                v == want || (v.starts_with(want) && v.as_bytes().get(want.len()) == Some(&b'-'))
            }
            AttrOp::Prefix => !want.is_empty() && v.starts_with(want),
            AttrOp::Suffix => !want.is_empty() && v.ends_with(want),
            AttrOp::Substring => !want.is_empty() && v.contains(want),
        };
    }
    let v = v.to_ascii_lowercase();
    let want = a.value.to_ascii_lowercase();
    match a.op {
        AttrOp::Exists => true,
        AttrOp::Equals => v == want,
        AttrOp::Includes => v.split_ascii_whitespace().any(|w| w == want),
        AttrOp::DashMatch => {
            v == want || (v.starts_with(&want) && v.as_bytes().get(want.len()) == Some(&b'-'))
        }
        AttrOp::Prefix => !want.is_empty() && v.starts_with(&want),
        AttrOp::Suffix => !want.is_empty() && v.ends_with(&want),
        AttrOp::Substring => !want.is_empty() && v.contains(&want),
    }
}

fn element_index(doc: &Document, el: NodeId) -> i32 {
    let mut n = 1;
    let mut cur = doc.prev_element_sibling(el);
    while let Some(s) = cur {
        n += 1;
        cur = doc.prev_element_sibling(s);
    }
    n
}

fn match_compound(doc: &Document, c: &Compound, id: NodeId) -> bool {
    let Some(el) = doc.element(id) else {
        return false;
    };
    if let Some(t) = &c.tag {
        if **t != *el.tag {
            return false;
        }
    }
    if let Some(want) = &c.id {
        if el.id() != Some(&**want) {
            return false;
        }
    }
    if !c.classes.iter().all(|cl| el.has_class(cl)) {
        return false;
    }
    if !c.attrs.iter().all(|a| match_attr(el, a)) {
        return false;
    }
    c.pseudos.iter().all(|p| match p {
        Pseudo::FirstChild => doc.prev_element_sibling(id).is_none(),
        Pseudo::LastChild => doc.next_element_sibling(id).is_none(),
        Pseudo::OnlyChild => {
            doc.prev_element_sibling(id).is_none() && doc.next_element_sibling(id).is_none()
        }
        Pseudo::FirstOfType => {
            let mut cur = doc.prev_element_sibling(id);
            while let Some(s) = cur {
                if doc.tag(s) == Some(&*el.tag) {
                    return false;
                }
                cur = doc.prev_element_sibling(s);
            }
            true
        }
        Pseudo::LastOfType => {
            let mut cur = doc.next_element_sibling(id);
            while let Some(s) = cur {
                if doc.tag(s) == Some(&*el.tag) {
                    return false;
                }
                cur = doc.next_element_sibling(s);
            }
            true
        }
        Pseudo::NthChild { a, b } => {
            let n = element_index(doc, id);
            if *a == 0 {
                n == *b
            } else {
                let d = n - b;
                d % a == 0 && d / a >= 0
            }
        }
        Pseudo::Link => matches!(&*el.tag, "a" | "area") && el.attr("href").is_some(),
        Pseudo::Root => doc.is_root_element(id),
        Pseudo::Empty => doc.children(id).all(|ch| match doc.data(ch) {
            NodeData::Text(t) => t.is_empty(),
            NodeData::Comment(_) => true,
            _ => false,
        }),
        Pseudo::Not(list) => !list.iter().any(|c| match_compound(doc, c, id)),
        Pseudo::Is(list) => list.iter().any(|c| match_compound(doc, c, id)),
        Pseudo::Hover => anim::is_hovered(id) || state::forced(id) & state::HOVER != 0,
        Pseudo::Active => state::is_active(id),
        Pseudo::Matches(l) | Pseudo::Where(l) => l.iter().any(|s| matches_selector(doc, s, id)),
        Pseudo::NotMatches(l) => !l.iter().any(|s| matches_selector(doc, s, id)),
        Pseudo::Nth(nth) => {
            if nth.a == 0 && nth.b == 0 && nth.of_type {
                // `:only-of-type`.
                let mut lone = true;
                for next in [false, true] {
                    let step = |x| {
                        if next {
                            doc.next_element_sibling(x)
                        } else {
                            doc.prev_element_sibling(x)
                        }
                    };
                    let mut cur = step(id);
                    while let Some(x) = cur {
                        if doc.tag(x) == Some(&*el.tag) {
                            lone = false;
                        }
                        cur = step(x);
                    }
                }
                lone
            } else {
                nth_index(doc, nth, el, id).is_some_and(|n| nth.hits(n))
            }
        }
        Pseudo::Has(list) => list.iter().any(|(comb, s)| has_match(doc, *comb, s, id)),
        Pseudo::Focus => is_focused(id),
        Pseudo::FocusVisible => {
            state::forced(id) & state::FOCUS != 0
                || is_focused(id) && (FOCUS.with(|f| f.get().1) || text_field(el))
        }
        Pseudo::FocusWithin => focused().is_some_and(|f| {
            let mut cur = Some(f);
            while let Some(x) = cur {
                if x == id {
                    return true;
                }
                cur = doc.parent(x);
            }
            false
        }),
        Pseudo::Checked => match &*el.tag {
            "input" => doc.is_on(id),
            "option" => doc.is_on(id),
            _ => false,
        },
        Pseudo::Disabled(want) => form_control(&el.tag) && fields::disabled(doc, id) == *want,
        Pseudo::PlaceholderShown => {
            matches!(&*el.tag, "input" | "textarea")
                && el.attr("placeholder").is_some()
                && match el.value() {
                    Some(v) => v.is_empty(),
                    None => &*el.tag != "textarea" || doc.text_content(id).is_empty(),
                }
        }
        Pseudo::Required(want) => {
            matches!(&*el.tag, "input" | "select" | "textarea")
                && (el.attr("required").is_some() == *want)
        }
        Pseudo::ReadOnly(want) => {
            let editable =
                text_field(el) && el.attr("readonly").is_none() && !fields::disabled(doc, id);
            editable != *want
        }
        Pseudo::InRange(want) => {
            &*el.tag == "input"
                && el.attr("readonly").is_none()
                && el.attr("disabled").is_none()
                && fields::in_range(el) == Some(*want)
        }
        Pseudo::PopoverOpen => el.attr("data-rush-popover-open").is_some(),
        Pseudo::Modal => {
            el.attr("data-rush-modal").is_some() || el.attr("data-rush-fullscreen").is_some()
        }
        Pseudo::Fullscreen => el.attr("data-rush-fullscreen").is_some(),
        Pseudo::Target => doc.target() == Some(id),
        Pseudo::Host(arg) => {
            HOST.with(|h| h.get()) == Some(id)
                && arg
                    .as_ref()
                    .map_or(true, |l| l.iter().any(|c| match_compound(doc, c, id)))
        }
        Pseudo::HostContext(l) => {
            HOST.with(|h| h.get()) == Some(id) && {
                let mut cur = Some(id);
                let mut hit = false;
                while let Some(x) = cur.filter(|_| !hit) {
                    hit = l.iter().any(|c| match_compound(doc, c, x));
                    cur = doc.parent(x).and_then(|p| doc.shadow_host(p).or(Some(p)));
                }
                hit
            }
        }
        Pseudo::Scope => SCOPE_ROOT.with(|s| s.get()).map_or(true, |r| r == id),
        Pseudo::Defined => doc.is_defined(id),
        Pseudo::Valid(want) => validity::valid(doc, id) == Some(*want),
        Pseudo::UserValid(want) => validity::user_valid(doc, id) == Some(*want),
        Pseudo::Indeterminate => validity::indeterminate(doc, id, el),
        Pseudo::Default => validity::default(doc, id, el),
        Pseudo::Lang(ranges) => validity::lang(doc, id, ranges),
        Pseudo::Dir(d) => match &**d {
            "ltr" => !validity::rtl(doc, id),
            "rtl" => validity::rtl(doc, id),
            _ => false,
        },
        Pseudo::Never(_) => false,
    })
}

/// Casa só a parte fixa de um composto (tag, id, classes, atributos e as
/// alternativas de `:is()`/`:where()`), ignorando o resto das
/// pseudo-classes: um superconjunto de [`match_compound`], para achar quem
/// pode mudar quando um estado (`:hover`) muda.
pub(crate) fn static_match(doc: &Document, c: &Compound, id: NodeId) -> bool {
    let Some(el) = doc.element(id) else {
        return false;
    };
    if c.tag.as_ref().is_some_and(|t| **t != *el.tag) {
        return false;
    }
    if c.id.as_ref().is_some_and(|want| el.id() != Some(&**want)) {
        return false;
    }
    if !c.classes.iter().all(|cl| el.has_class(cl)) || !c.attrs.iter().all(|a| match_attr(el, a)) {
        return false;
    }
    c.pseudos.iter().all(|p| match p {
        Pseudo::Is(list) => list.iter().any(|c| static_match(doc, c, id)),
        Pseudo::Matches(l) | Pseudo::Where(l) => {
            l.iter().any(|s| static_match(doc, s.subject(), id))
        }
        Pseudo::Valid(_) | Pseudo::UserValid(_) => {
            matches!(
                &*el.tag,
                "form" | "fieldset" | "input" | "select" | "textarea" | "button"
            ) || el.tag.contains('-')
        }
        Pseudo::Never(_) => false,
        _ => true,
    })
}

/// O seletor inteiro casa com `el`, com cada composto pela parte fixa dele
/// ([`static_match`])? É quem a regra pode alcançar em algum estado.
pub(crate) fn static_selector(doc: &Document, sel: &Selector, el: NodeId) -> bool {
    fn from(doc: &Document, sel: &Selector, idx: usize, el: NodeId) -> bool {
        if !static_match(doc, &sel.compounds[idx], el) {
            return false;
        }
        let Some(k) = idx.checked_sub(1) else {
            return true;
        };
        let up = |n| climb(doc, n, &sel.compounds[k]);
        let prev = |n| doc.prev_element_sibling(n);
        match sel.combinators[k] {
            Combinator::Child => up(el).is_some_and(|p| from(doc, sel, k, p)),
            Combinator::NextSibling => prev(el).is_some_and(|p| from(doc, sel, k, p)),
            Combinator::Descendant => {
                std::iter::successors(up(el), |&n| up(n)).any(|p| from(doc, sel, k, p))
            }
            Combinator::SubsequentSibling => {
                std::iter::successors(prev(el), |&n| prev(n)).any(|p| from(doc, sel, k, p))
            }
        }
    }
    from(doc, sel, sel.compounds.len() - 1, el)
}

// ----------------------------------------------------------------- cascade

/// Propriedades personalizadas em vigor num elemento: as que ele declara
/// sobre as herdadas, numa cadeia persistente. O mapa do pai nunca é copiado
/// inteiro (o tema do Tailwind põe centenas de variáveis em `:root`); a
/// cadeia é achatada de tempos em tempos para a busca continuar curta.
#[derive(Default)]
struct VarScope {
    own: FxMap<Box<str>, Vec<Value>>,
    parent: Option<Vars>,
    depth: u8,
    /// Alguma propriedade registrada com `inherits: false` tem aqui valor
    /// diferente do inicial (os filhos precisam voltar ao inicial).
    sticky: bool,
}

type Vars = Arc<VarScope>;

/// Níveis da cadeia antes de achatar (exceto a base, que nunca é copiada).
const VAR_CHAIN_MAX: u8 = 6;

impl VarScope {
    fn get(&self, name: &str) -> Option<&Vec<Value>> {
        let mut cur = self;
        loop {
            if let Some(v) = cur.own.get(name) {
                return Some(v);
            }
            cur = cur.parent.as_deref()?;
        }
    }

    fn is_empty(&self) -> bool {
        self.own.is_empty() && self.parent.is_none()
    }

    /// Escopo filho com as declarações `own` (a última de cada nome vence).
    fn child(parent: &Vars, own: &[&Declaration]) -> Vars {
        let mut map: FxMap<Box<str>, Vec<Value>> = own
            .iter()
            .map(|d| (d.name.clone(), d.value.clone()))
            .collect();
        if parent.depth < VAR_CHAIN_MAX || parent.parent.is_none() {
            return Arc::new(VarScope {
                own: map,
                parent: Some(parent.clone()),
                depth: parent.depth + 1,
                sticky: false,
            });
        }
        // Achata tudo acima da base: o filho já tem prioridade no mapa.
        let mut cur: &Vars = parent;
        while let Some(next) = &cur.parent {
            for (k, v) in &cur.own {
                if !map.contains_key(k) {
                    map.insert(k.clone(), v.clone());
                }
            }
            cur = next;
        }
        Arc::new(VarScope {
            own: map,
            parent: Some(cur.clone()),
            depth: 1,
            sticky: false,
        })
    }
}

/// Substitui `var(--x, fallback)` recursivamente. `None` = valor inválido.
fn substitute(vals: &[Value], vars: &Vars, depth: u8) -> Option<Vec<Value>> {
    let mut s = Subst {
        open: Vec::new(),
        room: SUBST_MAX,
    };
    substitute_in(vals, vars, depth, &mut s).ok()
}

/// Pedaços que uma declaração pode ter depois de trocar os `var()`. Cada nível
/// multiplica (`--b: var(--a) var(--a) ...`): sem teto, sete linhas de CSS
/// ocupam a memória toda. O Chrome para em 2 MB de texto.
const SUBST_MAX: usize = 1 << 16;

struct Subst {
    /// Variáveis sendo trocadas (para achar ciclos).
    open: Vec<Box<str>>,
    room: usize,
}

/// Erro de substituição: `Err(None)` é valor inválido; `Err(Some(n))` é um
/// ciclo que começa na variável `n` (sobe até o `var(n)` que o abriu).
type SubstResult = Result<Vec<Value>, Option<Box<str>>>;

fn substitute_in(vals: &[Value], vars: &Vars, depth: u8, st: &mut Subst) -> SubstResult {
    if depth > 16 {
        // Fundo demais: desiste de tudo, sem tentar cada reserva no caminho.
        return Err(Some("".into()));
    }
    let mut out = Vec::with_capacity(vals.len());
    for v in vals {
        let Some(room) = st.room.checked_sub(1) else {
            return Err(Some("".into()));
        };
        st.room = room;
        match v {
            Value::Func(name, args) if &**name == "var" => {
                let Some(Value::Ident(var)) = args.first() else {
                    return Err(None);
                };
                // Variável que depende de si mesma (`--x: var(--x, 1rem)`,
                // como na Wikipédia): o ciclo a deixa inválida.
                if st.open.iter().any(|n| **n == **var) {
                    return Err(Some(var.clone()));
                }
                // `--x: initial` é o valor "garantidamente inválido": vale o
                // fallback (o Tailwind v4 zera assim `--tw-blur` e afins).
                let val = vars.get(var).filter(
                    |v| !matches!(&v[..], [Value::Ident(k)] if k.eq_ignore_ascii_case("initial")),
                );
                let got = match val {
                    Some(val) => {
                        st.open.push(var.clone());
                        let r = substitute_in(val, vars, depth + 1, st);
                        st.open.pop();
                        match r {
                            Ok(x) => Some(x),
                            // O ciclo começa aqui: esta variável é inválida
                            // e vale o fallback deste `var()`.
                            Err(Some(n)) if *n == **var => None,
                            // Valor que cita variável indefinida: esta
                            // também é inválida (`--md: var(--nada)`).
                            Err(None) => None,
                            Err(e) => return Err(e),
                        }
                    }
                    None => None,
                };
                match got {
                    Some(x) => out.extend(x),
                    None => {
                        let comma = args.iter().position(|a| *a == Value::Comma).ok_or(None)?;
                        out.extend(substitute_in(&args[comma + 1..], vars, depth + 1, st)?);
                    }
                }
            }
            // `env()` (Environment Variables 1): numa janela de desktop as
            // áreas seguras são zero; as outras variáveis não existem e valem
            // o fallback.
            Value::Func(name, args) if &**name == "env" => {
                let Some(Value::Ident(var)) = args.first() else {
                    return Err(None);
                };
                if var.starts_with("safe-area-inset-") || var.starts_with("safe-area-max-inset-") {
                    out.push(Value::Dim(0.0, "px".into()));
                } else {
                    let comma = args.iter().position(|a| *a == Value::Comma).ok_or(None)?;
                    out.extend(substitute_in(&args[comma + 1..], vars, depth + 1, st)?);
                }
            }
            Value::Func(name, args) if has_var(args) => {
                out.push(Value::Func(
                    name.clone(),
                    substitute_in(args, vars, depth, st)?,
                ));
            }
            other => out.push(other.clone()),
        }
    }
    Ok(out)
}

fn has_var(vals: &[Value]) -> bool {
    vals.iter().any(|v| match v {
        Value::Func(n, a) => &**n == "var" || &**n == "env" || has_var(a),
        _ => false,
    })
}

/// `color: currentcolor` é a cor herdada.
fn is_current_color(v: &[Value]) -> bool {
    matches!(v, [v] if v.is_ident("currentcolor"))
}

/// Atributos de apresentação do SVG com `var()`: só a cascata sabe o valor (os
/// demais o rasterizador lê direto do elemento).
const SVG_VAR_ATTRS: &[&str] = &[
    "fill",
    "stroke",
    "color",
    "opacity",
    "stop-color",
    "stroke-width",
    "fill-opacity",
    "stroke-opacity",
    "stop-opacity",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "fill-rule",
    "clip-rule",
    "clip-path",
    "display",
    "visibility",
];

/// `dir=auto`: a primeira letra com direção própria manda.
fn first_strong_rtl(doc: &Document, id: NodeId, el: &ElementData) -> bool {
    use rush_unicode::BidiClass::{AL, L, R};
    let strong = |t: &str| {
        t.chars()
            .map(rush_unicode::bidi_class)
            .find(|c| matches!(c, L | R | AL))
            .map(|c| c != L)
    };
    if matches!(&*el.tag, "input" | "textarea") {
        return el.value().and_then(strong).unwrap_or(false);
    }
    // Partes com direção própria e código não contam.
    let mut stack: Vec<NodeId> = doc.children(id).collect();
    stack.reverse();
    while let Some(n) = stack.pop() {
        match doc.data(n) {
            NodeData::Text(t) => {
                if let Some(r) = strong(t) {
                    return r;
                }
            }
            NodeData::Element(e)
                if !matches!(&*e.tag, "bdi" | "script" | "style" | "textarea")
                    && e.attr("dir").is_none() =>
            {
                let at = stack.len();
                stack.extend(doc.children(n));
                stack[at..].reverse();
            }
            _ => {}
        }
    }
    false
}

/// Dicas de apresentação vindas de atributos HTML (`dir`, `bgcolor`, `align`...).
fn presentational_hints(doc: &Document, id: NodeId, el: &ElementData) -> Vec<Declaration> {
    let mut css = String::new();
    let tag = &*el.tag;
    match el.attr("dir").map(str::trim) {
        Some(d) if d.eq_ignore_ascii_case("rtl") => css.push_str("direction: rtl;"),
        Some(d) if d.eq_ignore_ascii_case("ltr") => css.push_str("direction: ltr;"),
        d if tag == "bdi" || d.is_some_and(|d| d.eq_ignore_ascii_case("auto")) => {
            css.push_str(if first_strong_rtl(doc, id, el) {
                "direction: rtl;"
            } else {
                "direction: ltr;"
            });
        }
        _ => {}
    }
    if let Some(v) = el.attr("contenteditable") {
        match v.trim() {
            v if v.eq_ignore_ascii_case("false") => {
                css.push_str("-webkit-user-modify: read-only;");
            }
            v if v.is_empty() || v.eq_ignore_ascii_case("true") => {
                css.push_str("-webkit-user-modify: read-write; overflow-wrap: break-word;");
            }
            v if v.eq_ignore_ascii_case("plaintext-only") => css.push_str(
                "-webkit-user-modify: read-write-plaintext-only; overflow-wrap: break-word;",
            ),
            _ => {}
        }
    }
    if let Some(v) = el.attr("bgcolor") {
        css.push_str(&format!("background-color: {v};"));
    }
    if tag == "font" {
        if let Some(v) = el.attr("color") {
            css.push_str(&format!("color: {v};"));
        }
        if let Some(v) = el.attr("face") {
            css.push_str(&format!("font-family: {v};"));
        }
        if let Some(n) = el.attr("size").and_then(|s| s.trim().parse::<i32>().ok()) {
            let px = [10, 13, 16, 18, 24, 32, 48][(n.clamp(1, 7) - 1) as usize];
            css.push_str(&format!("font-size: {px}px;"));
        }
    }
    if let Some(v) = el.attr("text") {
        if tag == "body" {
            css.push_str(&format!("color: {v};"));
        }
    }
    if tag == "svg" {
        // Atributos de apresentação: aceitam qualquer medida (`1em`, `50%`).
        for k in ["width", "height"] {
            if let Some(v) = el.attr(k).map(str::trim) {
                if v.parse::<f32>().is_ok_and(|n| n >= 0.0) {
                    css.push_str(&format!("{k}: {v}px;"));
                } else if !v.contains([';', '!']) {
                    css.push_str(&format!("{k}: {v};"));
                }
            }
        }
    }
    if matches!(tag, "svg" | "g" | "text" | "tspan") {
        for k in [
            "font-size",
            "font-family",
            "font-weight",
            "font-style",
            "letter-spacing",
        ] {
            if let Some(v) = el.attr(k).filter(|v| !v.contains([';', '!', '}'])) {
                // No SVG, medida sem unidade é px.
                let px =
                    matches!(k, "font-size" | "letter-spacing") && v.trim().parse::<f32>().is_ok();
                css.push_str(&format!("{k}: {v}{};", if px { "px" } else { "" }));
            }
        }
    }
    if matches!(
        tag,
        "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "td" | "th" | "tr" | "caption"
    ) {
        if let Some(v) = el.attr("align") {
            // Como nos navegadores: align=center também centraliza blocos filhos.
            let v = if v.eq_ignore_ascii_case("center") || v.eq_ignore_ascii_case("middle") {
                "-webkit-center"
            } else {
                v
            };
            css.push_str(&format!("text-align: {v};"));
        }
    }
    if matches!(
        tag,
        "td" | "th" | "tr" | "tbody" | "thead" | "tfoot" | "img" | "object" | "embed"
    ) {
        let v = match tag {
            "img" | "object" | "embed" => el.attr("align").filter(|a| {
                let a = a.trim();
                ["top", "middle", "bottom"]
                    .iter()
                    .any(|k| a.eq_ignore_ascii_case(k))
            }),
            _ => el.attr("valign"),
        };
        if let Some(v) = v {
            css.push_str(&format!("vertical-align: {v};"));
        }
        if matches!(tag, "img" | "object" | "embed") {
            if let Some(a) = el.attr("align").map(str::trim) {
                if a.eq_ignore_ascii_case("left") || a.eq_ignore_ascii_case("right") {
                    css.push_str(&format!("float: {a};"));
                }
            }
        }
        if el.attr("nowrap").is_some() {
            css.push_str("white-space: nowrap;");
        }
    }
    if matches!(tag, "td" | "th") {
        // `cellpadding` fica na tabela, mas vale para as células dela.
        let mut up = doc.parent(id);
        while let Some(p) = up {
            let Some(e) = doc.element(p) else { break };
            if &*e.tag == "table" {
                if let Some(n) = e
                    .attr("cellpadding")
                    .and_then(|v| v.trim().parse::<f32>().ok())
                {
                    css.push_str(&format!("padding: {n}px;"));
                }
                break;
            }
            up = doc.parent(p);
        }
    }
    if tag == "table" {
        if let Some(n) = el
            .attr("cellspacing")
            .and_then(|v| v.trim().parse::<f32>().ok())
        {
            css.push_str(&format!("border-spacing: {n}px;"));
        }
    }
    if tag == "iframe"
        && el
            .attr("frameborder")
            .is_some_and(|v| matches!(v.trim(), "0" | "no"))
    {
        css.push_str("border-width: 0;");
    }
    if matches!(tag, "table")
        && el
            .attr("align")
            .is_some_and(|a| a.eq_ignore_ascii_case("center"))
    {
        css.push_str("margin-left: auto; margin-right: auto;");
    }
    if matches!(
        tag,
        "img"
            | "table"
            | "td"
            | "th"
            | "iframe"
            | "canvas"
            | "video"
            | "hr"
            | "col"
            | "object"
            | "embed"
    ) {
        for dim in ["width", "height"] {
            if let Some(v) = el.attr(dim) {
                let v = v.trim();
                if v.ends_with('%') {
                    css.push_str(&format!("{dim}: {v};"));
                } else if let Ok(n) = v.trim_end_matches("px").parse::<f32>() {
                    css.push_str(&format!("{dim}: {n}px;"));
                }
            }
        }
    }
    if tag == "table" {
        if let Some(b) = el.attr("border").and_then(|b| b.trim().parse::<f32>().ok()) {
            if b > 0.0 {
                css.push_str(&format!("border: {b}px solid gray;"));
            }
        }
    }
    for a in &el.attrs {
        // Uma forma (`circle()`, `path()`) no atributo é CSS; `url(#id)` o
        // desenho lê direto.
        let shape = &*a.name == "clip-path"
            && el.ns == rush_dom::Ns::Svg
            && a.value.contains('(')
            && !a.value.trim_start().starts_with("url(");
        if shape || a.value.contains("var(") && SVG_VAR_ATTRS.contains(&&*a.name) {
            css.push_str(&format!("{}: {};", a.name, a.value));
        }
    }
    if css.is_empty() {
        Vec::new()
    } else {
        parse_declarations(&css)
    }
}

/// Sem JavaScript, animações de entrada (framer-motion e afins) nunca rodam e
/// o conteúdo ficaria invisível para sempre: `style="opacity:0;
/// transform:translateY(24px)"` é o estado inicial da animação, não o final.
/// Removemos esse estado inicial do estilo inline.
///
/// Com JavaScript (`Document::scripted`) o estilo vale como está: quem mostra
/// o elemento é a própria página, e menus, balões e camadas fechadas
/// continuam invisíveis.
fn hide_entry_animation(inline: &mut Vec<Declaration>) {
    let invisible = inline.iter().any(|d| {
        &*d.name == "opacity"
            && match d.value.first() {
                Some(Value::Number(n)) => *n < 0.05,
                Some(Value::Percent(p)) => *p < 5.0,
                _ => false,
            }
    });
    if invisible {
        inline.retain(|d| {
            !matches!(
                &*d.name,
                "opacity"
                    | "transform"
                    | "translate"
                    | "scale"
                    | "rotate"
                    | "filter"
                    | "visibility"
            )
        });
    }
}

/// Variáveis declaradas pelas regras casadas num elemento, como (ordem da
/// regra, endereço da declaração): só para comparar com as do pai.
type RawVars = Arc<Vec<(u32, usize)>>;

/// Memória da cascata para recalcular só partes do documento
/// ([`restyle`]): o escopo de variáveis de cada elemento.
#[derive(Clone, Default)]
pub struct StyleMemo {
    vars: FxMap<NodeId, Vars>,
    raw: FxMap<NodeId, RawVars>,
    /// Entradas da tabela no último cálculo completo (para compactar).
    base_len: usize,
    /// Índice de regras do último cálculo: [`restyle`] o reaproveita
    /// enquanto as folhas e a janela forem as mesmas (montar o índice de
    /// um Tailwind inteiro custa milissegundos a cada quadro animado).
    index: Option<Arc<OwnedIndex>>,
    /// Folhas dos shadow roots, pelo texto: cem instâncias de um componente
    /// trazem a mesma.
    shadows: std::collections::HashMap<Vec<SheetText>, Arc<ShadowSheets>>,
    /// As folhas de cada shadow root; sai quando algo muda dentro dele.
    roots: FxMap<NodeId, Arc<ShadowSheets>>,
    /// As regras de `::part()` das folhas do documento.
    parts: Option<Arc<ShadowSheets>>,
}

/// Texto de uma folha de shadow root.
#[derive(Clone)]
enum SheetText {
    /// `<style>` e folhas adotadas: pelo conteúdo.
    Own(Arc<str>),
    /// De um arquivo (`<link>`, `@import`): grande e repartido entre os
    /// componentes que o usam, compara pelo endereço.
    Shared(Arc<str>),
}

impl SheetText {
    fn css(&self) -> &str {
        match self {
            SheetText::Own(t) | SheetText::Shared(t) => t,
        }
    }
}

impl PartialEq for SheetText {
    fn eq(&self, o: &Self) -> bool {
        match (self, o) {
            (SheetText::Own(a), SheetText::Own(b)) => a == b,
            (SheetText::Shared(a), SheetText::Shared(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

impl Eq for SheetText {}

impl std::hash::Hash for SheetText {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        match self {
            SheetText::Own(t) => t.hash(h),
            SheetText::Shared(t) => (Arc::as_ptr(t).cast::<u8>() as usize).hash(h),
        }
    }
}

/// O que muda o índice de uma folha além do texto dela.
type ShadowEnv = (u32, u32, bool, bool, bool, Option<(u32, bool)>);

thread_local! {
    /// Folhas de shadow roots já analisadas: um cálculo completo (e cada um
    /// refaz a memória da cascata) não lê de novo a mesma folha.
    #[allow(clippy::type_complexity)]
    static SHADOW_PARSED: std::cell::RefCell<
        std::collections::HashMap<(Vec<SheetText>, ShadowEnv), Arc<ShadowSheets>>,
    > = std::cell::RefCell::default();
}

/// As folhas de um shadow root e o índice das regras delas.
struct ShadowSheets {
    sheets: Vec<Stylesheet>,
    owned: Arc<OwnedIndex>,
    /// Compostos com `:hover` (e os argumentos de `::slotted()` com ele).
    hover: Vec<Compound>,
    slotted_hover: Vec<Compound>,
    /// O que vem depois de `::part()`, quando tem `:hover`.
    part_hover: Vec<Compound>,
}

impl ShadowSheets {
    fn new(doc: &Document, sheets: Vec<Stylesheet>, env: &MediaEnv) -> Arc<ShadowSheets> {
        let owned = Arc::new(OwnedIndex::build(doc, &sheets, env));
        let [hover, slotted_hover, part_hover] = anim::shadow_hover_compounds(&sheets);
        Arc::new(ShadowSheets {
            sheets,
            owned,
            hover,
            slotted_hover,
            part_hover,
        })
    }

    /// As regras de `::part()` das folhas do documento, se há alguma.
    fn parts(
        doc: &Document,
        author: &[Stylesheet],
        owned: &OwnedIndex,
        env: &MediaEnv,
    ) -> Option<Arc<ShadowSheets>> {
        if owned.parts.is_empty() || !doc.has_shadows() {
            return None;
        }
        let picked = |(i, s): (usize, &Stylesheet)| {
            let mut at: Vec<u32> = owned
                .parts
                .iter()
                .filter(|r| r.sheet == i as u32)
                .map(|r| r.rule)
                .collect();
            at.dedup();
            Stylesheet {
                rules: Arc::new(at.iter().map(|&k| s.rules[k as usize].clone()).collect()),
                layers: s.layers.clone(),
                user: s.user,
                ..Stylesheet::default()
            }
        };
        let sheets = author.iter().enumerate().map(picked).collect();
        Some(ShadowSheets::new(doc, sheets, env))
    }
}

/// Uma folha de outra árvore que alcança um elemento: a de um shadow root
/// fala do host e do que os slots receberam, e a de fora fala das partes.
struct Outside {
    sheets: Arc<ShadowSheets>,
    /// De quem é o shadow root da folha (`None`: ela é do documento).
    host: Option<NodeId>,
    reach: Reach,
    /// Quantas árvores para dentro da do elemento a folha está (negativo:
    /// para fora). A de fora vence.
    depth: i8,
}

enum Reach {
    /// `:host` no próprio elemento.
    Host,
    /// `::slotted()` no elemento que este slot recebeu.
    Slot(NodeId),
    /// `::part()`: o host que o elemento vê daquela árvore e os nomes com
    /// que ele aparece nela.
    Part(NodeId, Vec<Box<str>>),
}

impl Outside {
    fn list(&self) -> &[IdxRef] {
        let owned = &self.sheets.owned;
        match self.reach {
            Reach::Host => &owned.host,
            Reach::Slot(_) => &owned.slotted,
            Reach::Part(..) => &owned.parts,
        }
    }

    fn origin(&self) -> u8 {
        AUTHOR.saturating_add_signed(-self.depth)
    }

    /// A regra vale para `id`? O pseudo-elemento dele que ela estiliza, se
    /// for o caso. Chamar com `:host` já apontado ([`with_host`]).
    fn hit(&self, doc: &Document, r: &RuleRef, id: NodeId) -> Option<Option<PseudoElement>> {
        let last = r.sel.subject();
        let (subject, pseudo) = match &self.reach {
            Reach::Host => (id, last.pseudo_element),
            Reach::Slot(slot) => {
                let ok = last.slotted.iter().any(|c| match_compound(doc, c, id));
                (ok.then_some(*slot)?, None)
            }
            Reach::Part(host, names) => {
                let p = last.part.as_ref()?;
                let ok =
                    p.names.iter().all(|n| names.contains(n)) && match_compound(doc, &p.state, id);
                (ok.then_some(*host)?, p.state.pseudo_element)
            }
        };
        in_scope(doc, r.rule, subject, || matches_host(doc, r.sel, subject)).then_some(pseudo)
    }
}

/// Os nomes de `exportparts` com que o que se chama `names` dentro de um
/// host aparece do lado de fora dele.
fn exported(host: &ElementData, names: &[Box<str>]) -> Vec<Box<str>> {
    let list = host.attr("exportparts").unwrap_or("");
    list.split(',')
        .filter_map(|p| {
            let (from, to) = p.split_once(':').unwrap_or((p, p));
            let from = from.trim();
            names.iter().any(|n| **n == *from).then(|| to.trim().into())
        })
        .collect()
}

/// Regras e contexto de um cálculo de estilos.
struct Cascade<'a> {
    doc: &'a Document,
    index: RuleIndex<'a>,
    keyframes: anim::KeyframeIndex<'a>,
    ctx: StyleContext,
    empty_vars: Vars,
    /// Propriedades registradas com `inherits: false` e o valor inicial
    /// delas (`initial` quando não há `initial-value`).
    non_inherited: Vec<(Box<str>, Vec<Value>)>,
    registry: registered::Registry<'a>,
    /// Altura de linha da raiz (`rlh`), em px.
    root_lh: AtomicU32,
    /// As folhas são do shadow root deste host.
    host: Option<NodeId>,
}

fn media_env(ctx: &StyleContext) -> MediaEnv {
    MediaEnv {
        width: ctx.viewport_w,
        height: ctx.viewport_h,
        dark: ctx.dark,
    }
}

/// O pseudo-elemento ganha caixa no elemento (`top`: ele está na camada de
/// cima)?
fn generated(pe: PseudoElement, top: bool) -> bool {
    matches!(
        pe,
        PseudoElement::Before
            | PseudoElement::After
            | PseudoElement::FirstLetter
            | PseudoElement::Marker
            | PseudoElement::Placeholder
            | PseudoElement::Selection
            | PseudoElement::Scrollbar
            | PseudoElement::SpinButton
            | PseudoElement::PickerIndicator
            | PseudoElement::FileSelectorButton
            | PseudoElement::ProgressBar
            | PseudoElement::ProgressValue
            | PseudoElement::MeterBar
            | PseudoElement::MeterValue
    ) || (pe == PseudoElement::Backdrop && top)
}

/// Resultado da cascata de um elemento.
struct One {
    style: ComputedStyle,
    vars: Vars,
    /// `None`: o `style` do elemento declara variáveis (sem atalho).
    raw: Option<RawVars>,
}

/// O que um elemento herda do pai na cascata.
#[derive(Clone, Copy)]
struct Inherit<'s> {
    /// `None`: elemento raiz.
    style: Option<&'s ComputedStyle>,
    vars: Option<&'s Vars>,
    raw: Option<&'s RawVars>,
    root_font: f32,
}

impl<'a> Cascade<'a> {
    fn new(doc: &'a Document, author: &'a [Stylesheet], ctx: &StyleContext) -> Self {
        let env = media_env(ctx);
        let owned = OwnedIndex::shared(doc, author, &env);
        Self::with_index(doc, author, ctx, owned)
    }

    /// Como [`Cascade::new`], com o índice de regras já montado.
    fn with_index(
        doc: &'a Document,
        author: &'a [Stylesheet],
        ctx: &StyleContext,
        owned: Arc<OwnedIndex>,
    ) -> Self {
        let env = media_env(ctx);
        let keyframes = anim::KeyframeIndex::new(author, &env);
        VIEWPORT.with(|v| v.set((ctx.viewport_w, ctx.viewport_h)));
        let index = RuleIndex { owned, author };
        // `@property`: os valores iniciais ficam no escopo-base (valem onde
        // a variável não foi declarada); as não herdadas voltam ao inicial
        // nos filhos (ver `Cascade::one`).
        let mut base: FxMap<Box<str>, Vec<Value>> = FxMap::default();
        let mut non_inherited = Vec::new();
        for p in author.iter().flat_map(|s| &s.properties) {
            if let Some(v) = &p.initial {
                base.insert(p.name.clone(), v.clone());
            }
            if !p.inherits {
                let init = p
                    .initial
                    .clone()
                    .unwrap_or_else(|| vec![Value::Ident("initial".into())]);
                non_inherited.retain(|(n, _): &(Box<str>, Vec<Value>)| *n != p.name);
                non_inherited.push((p.name.clone(), init));
            }
        }
        let empty_vars = Arc::new(VarScope {
            own: base,
            ..VarScope::default()
        });
        Cascade {
            doc,
            index,
            keyframes,
            ctx: *ctx,
            empty_vars,
            non_inherited,
            registry: registered::Registry::new(author.iter().flat_map(|s| &s.properties)),
            root_lh: AtomicU32::new((16.0f32 * 1.2).to_bits()),
            host: None,
        }
    }

    /// Algum valor não herdado difere do inicial: os filhos voltam a ele.
    fn mark_sticky(&self, scope: &mut Vars) {
        let mut all = self.non_inherited.iter();
        let sticky = all.any(|(n, init)| scope.get(n).is_some_and(|v| v != init));
        if let Some(s) = Arc::get_mut(scope) {
            s.sticky = sticky;
        }
    }

    fn root_lh(&self) -> f32 {
        f32::from_bits(self.root_lh.load(Ordering::Relaxed))
    }

    fn set_root_lh(&self, px: f32) {
        self.root_lh.store(px.to_bits(), Ordering::Relaxed);
    }

    /// Cascata, variáveis e herança de um elemento.
    fn one(
        &self,
        id: NodeId,
        el: &ElementData,
        from: Inherit,
        anc_bloom: Bloom,
        cands: &mut Vec<RuleRef<'a>>,
        outside: &[Outside],
    ) -> One {
        let doc = self.doc;
        HOST.with(|h| h.set(self.host));
        self.index
            .candidates(el, from.style.is_none(), &anc_bloom, cands);
        // (origem, camada, especificidade, ordem, declaração)
        let mut matched: Vec<Decl> = Vec::with_capacity(16);
        // Variáveis declaradas pelas regras casadas, como (ordem, endereço).
        let mut raw_vars: Vec<(u32, usize)> = Vec::new();
        // Declarações dos pseudo-elementos do elemento.
        let mut pseudo: Vec<(PseudoElement, Decl)> = Vec::new();
        // As de `@starting-style`, dele e dos pseudo-elementos.
        let mut starting: Vec<Starting> = Vec::new();
        let top = top_layer(el);
        for r in cands.iter() {
            if let Some(cq) = &r.rule.container {
                if !container_matches(doc, id, cq, from.vars) {
                    continue;
                }
            }
            if r.rule.starting {
                if scoped(doc, r.rule, id, || matches_host(doc, r.sel, id)) {
                    let pe = r.sel.pseudo_element();
                    let decls = r.rule.declarations.iter();
                    let ranked = |d| (r.origin, r.layer, r.sel.specificity, r.order, d);
                    starting.extend(decls.map(|d| (pe, ranked(d))));
                }
                continue;
            }
            if let Some(pe) = r.sel.pseudo_element() {
                if generated(pe, top.is_some())
                    && in_scope(doc, r.rule, id, || matches_host(doc, r.sel, id))
                {
                    for d in &r.rule.declarations {
                        pseudo.push((pe, (r.origin, r.layer, r.sel.specificity, r.order, d)));
                    }
                }
                continue;
            }
            if rule_matches(doc, r.rule, r.sel, id) {
                for d in &r.rule.declarations {
                    matched.push((r.origin, r.layer, r.sel.specificity, r.order, d));
                    if d.name.starts_with("--") {
                        raw_vars.push((r.order, d as *const Declaration as usize));
                    }
                }
            }
        }
        for o in outside {
            let ix = RuleIndex {
                owned: o.sheets.owned.clone(),
                author: &o.sheets.sheets,
            };
            HOST.with(|h| h.set(o.host));
            for r in o.list().iter().filter_map(|r| ix.resolve(r)) {
                let Some(pe) = o.hit(doc, &r, id) else {
                    continue;
                };
                let fits = r
                    .rule
                    .container
                    .as_ref()
                    .map_or(true, |cq| container_matches(doc, id, cq, from.vars));
                if !fits || pe.is_some_and(|p| !generated(p, top.is_some())) {
                    continue;
                }
                for d in &r.rule.declarations {
                    let decl = (o.origin(), r.layer, r.sel.specificity, r.order, d);
                    if let Some(pe) = pe {
                        pseudo.push((pe, decl));
                        continue;
                    }
                    matched.push(decl);
                    if d.name.starts_with("--") {
                        raw_vars.push((r.order, d as *const Declaration as usize));
                    }
                }
            }
        }
        HOST.with(|h| h.set(None));
        let hints = presentational_hints(doc, id, el);
        for d in &hints {
            matched.push((HINTS, 0, 0, 0, d));
        }
        let mut inline = el.attr("style").map(parse_declarations).unwrap_or_default();
        if !doc.scripted {
            hide_entry_animation(&mut inline);
        }
        for d in &inline {
            matched.push((AUTHOR, UNLAYERED, u32::MAX, u32::MAX, d));
        }
        // Uma forma do SVG que anima parte do que os atributos dela dizem.
        let drawn = match svg_shape(&el.tag) && matched.iter().any(|m| moves(m.4)) {
            true => svg_attributes(el),
            false => Vec::new(),
        };
        for d in &drawn {
            matched.push((HINTS, 0, 0, 0, d));
        }
        sort_cascade(&mut matched);

        // Propriedades personalizadas: herdadas, copiadas só quando o elemento declara alguma.
        let parent_vars = from.vars.unwrap_or(&self.empty_vars);
        // O Tailwind declara dezenas de `--tw-*` em todo elemento (`*`), quase
        // sempre com os mesmos valores do pai. Caminho rápido: as mesmas
        // declarações de variáveis que o pai casou dão o mesmo escopo.
        let local_vars = hints
            .iter()
            .chain(&inline)
            .any(|d| d.name.starts_with("--"));
        let same = !local_vars
            && !parent_vars.sticky
            && from.raw.is_some_and(|pr| **pr == raw_vars)
            && !matched.iter().any(|m| self.registry.varies(m.4));
        // Registradas sem herança que o pai mudou: voltam ao inicial aqui.
        let resets: Vec<Declaration> = if parent_vars.sticky && !same {
            self.non_inherited
                .iter()
                .filter(|(n, init)| parent_vars.get(n).is_some_and(|v| v != init))
                .map(|(n, init)| Declaration {
                    name: n.clone(),
                    value: init.clone(),
                    important: false,
                    quirk: false,
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut vars = if same {
            parent_vars.clone()
        } else {
            // Só as que mudam entram no escopo do elemento; sem nenhuma, o
            // escopo do pai é reaproveitado.
            let mut own: Vec<&Declaration> = Vec::new();
            let mut seen: FxMap<&str, ()> = FxMap::default();
            for (_, _, _, _, d) in matched.iter().rev() {
                if d.name.starts_with("--") && seen.insert(&d.name, ()).is_none() {
                    own.push(d);
                }
            }
            for r in &resets {
                if !own.iter().any(|d| d.name == r.name) {
                    own.push(r);
                }
            }
            own.retain(|d| parent_vars.get(&d.name) != Some(&d.value));
            if own.is_empty() {
                parent_vars.clone()
            } else {
                let mut scope = VarScope::child(parent_vars, &own);
                self.registry.compute(&mut scope, parent_vars, &|scope| {
                    let mut s = match from.style {
                        Some(p) => ComputedStyle::inherit_from(p),
                        None => ComputedStyle::initial(),
                    };
                    self.cascade_decls(&mut s, id, &matched, scope, from.root_font, from.style)
                });
                self.mark_sticky(&mut scope);
                scope
            }
        };
        // As animações põem os valores delas por cima dos declarados.
        let declared = vars.clone();
        let shown = registered::overlay(id, &vars);
        let animated = shown.is_some();
        if let Some(mut scope) = shown {
            self.registry.settle(&mut scope);
            self.mark_sticky(&mut scope);
            vars = scope;
        }
        let raw = if local_vars || animated {
            None
        } else if same {
            from.raw.cloned()
        } else {
            Some(Arc::new(raw_vars))
        };

        let parent_style = from.style;
        let mut s = match parent_style {
            Some(p) => ComputedStyle::inherit_from(p),
            None => ComputedStyle::initial(),
        };
        let c = self.cascade_decls(&mut s, id, &matched, &vars, from.root_font, parent_style);
        if parent_style.is_none() {
            self.set_root_lh(s.line_height_px() / s.zoom());
        }
        if (s.overflow_scroll[0] || s.overflow_scroll[1])
            && pseudo.iter().any(|(p, _)| *p == PseudoElement::Scrollbar)
        {
            self.webkit_scrollbar(&mut s, id, &pseudo, &vars, from.root_font);
        }
        if let Some(n) = top {
            // Na camada de cima só há `fixed` e `absolute` (CSS Position 4).
            if !s.is_out_of_flow() {
                s.position = Position::Fixed;
            }
            s.ext_mut().top = Some(2 * n + 1);
        }
        if !pseudo.is_empty() {
            s.pseudo = self.pseudos(el, id, &s, (pseudo, &starting), &vars, from.root_font);
        }
        starting.retain(|(pe, _)| pe.is_none());
        if !starting.is_empty() && s.transition.is_some() {
            matched.extend(starting.iter().map(|(_, d)| *d));
            sort_cascade(&mut matched);
            let mut from_here = match parent_style {
                Some(p) => ComputedStyle::inherit_from(p),
                None => ComputedStyle::initial(),
            };
            let root = from.root_font;
            self.cascade_decls(&mut from_here, id, &matched, &vars, root, parent_style);
            from_here.finalize();
            s.ext_mut().starting = Some(Arc::new(from_here));
        }
        if parent_style.is_none() {
            s.display = if s.display == Display::None {
                Display::None
            } else {
                Display::Block
            };
        }
        if &*el.tag == "button" && !s.ext().appearance_none {
            // Com a cara nativa, o botão não vira texto nem peça de tabela.
            s.display = match s.display {
                Display::Inline
                | Display::TableCell
                | Display::TableRow
                | Display::TableRowGroup => Display::InlineBlock,
                Display::ListItem => Display::Block,
                d => d,
            };
        }
        s.finalize();
        self.bind_motion(&mut s, &declared, &c, parent_style);
        One {
            style: s,
            vars,
            raw,
        }
    }

    /// Liga as animações de `s` aos quadros das `@keyframes`, e as transições
    /// aos valores das propriedades registradas que elas citam.
    fn bind_motion(
        &self,
        s: &mut ComputedStyle,
        vars: &Vars,
        c: &LenCtx,
        parent_style: Option<&ComputedStyle>,
    ) {
        if let Some(t) = &s.transition {
            s.transition =
                Some(t.bind(&|n| self.registry.is_typed(n).then(|| vars.get(n).cloned())?));
        }
        if s.animation.is_none() {
            return;
        }
        let resolve = |v: &[Value]| {
            if has_var(v) {
                let mut v = substitute(v, vars, 0)?;
                rush_css::math::fold(&mut v);
                Some(v)
            } else {
                Some(v.to_vec())
            }
        };
        let custom = |n: &str, v: Option<&[Value]>| match v {
            Some(v) => self.registry.keyframe(n, v, vars, c),
            None => vars.get(n).cloned(),
        };
        self.keyframes.bind(s, &resolve, &custom, c, parent_style);
    }

    /// Aplica as declarações já ordenadas pela cascata: primeiro o tamanho
    /// da fonte (as unidades `em` dependem dele), depois o resto da fonte e
    /// a altura de linha (`ch`, `ex`, `lh`...), por fim as demais. Devolve
    /// o contexto de unidades final.
    fn cascade_decls(
        &self,
        s: &mut ComputedStyle,
        id: NodeId,
        matched: &[Decl],
        vars: &Vars,
        root_font: f32,
        parent_style: Option<&ComputedStyle>,
    ) -> LenCtx {
        if let Some(z) = own_zoom(matched, vars) {
            s.zoom_by(z);
        }
        let mut c = LenCtx::new(
            s.font_size,
            root_font * s.zoom(),
            self.ctx.viewport_w,
            self.ctx.viewport_h,
        );
        c.zoom = s.zoom();
        c.quirks = self.doc.quirks;
        c.dark = self.ctx.dark;
        if parent_style.is_none() && self.meta_dark() {
            s.inh_mut().dark = true;
        }
        c.rlh = self.root_lh() * c.zoom;
        c.lh = s.line_height_px();
        c.font = Some(s.font());
        c.cq = container_size(self.doc, id, c.cq);
        // `all` cobre tudo o que veio antes dele; o que vem depois vale. Fica
        // para trás só `direction` e, com `revert`, a folha do navegador.
        let strict;
        let mut matched = matched;
        if !c.quirks && matched.iter().any(|m| m.4.quirk) {
            let ok = matched.iter().copied().filter(|m| !m.4.quirk);
            strict = ok.collect::<Vec<Decl>>();
            matched = &strict;
        }
        let kept;
        if let Some(i) = matched.iter().rposition(|m| &*m.4.name == "all") {
            let (all, before) = (matched[i], &matched[..i]);
            let how = match &all.4.value[..] {
                [Value::Ident(k)] => k.to_ascii_lowercase(),
                _ => String::new(),
            };
            let stays = |m: &&Decl| match &*how {
                "revert" => m.0 < all.0,
                "revert-layer" => m.0 < all.0 || m.1 != all.1,
                _ => false,
            };
            copy_all(s, &how, parent_style);
            if matches!(&*how, "initial" | "unset") {
                // O valor inicial de `appearance` é `none`.
                s.ext_mut().appearance_none = true;
            }
            kept = before
                .iter()
                .filter(|m| stays(m) || &*m.4.name == "direction")
                .chain(&matched[i + 1..])
                .copied()
                .filter(|m| &*m.4.name != "all")
                .collect::<Vec<Decl>>();
            matched = &kept;
        }
        // Até a cor ser lida, `currentcolor` é a que veio do pai.
        rush_css::set_current(s.color);
        let contrast = rush_css::forced_colors().is_some();
        for pass in 0..3 {
            for (at, (origin, layer, _, _, d)) in matched.iter().enumerate() {
                // `font` define o tamanho na primeira volta e o peso, a
                // família e a altura de linha na segunda, na ordem das
                // propriedades longas (`h1 { font: 500 ... }` vence o
                // `font-weight: bold` do navegador).
                let again = pass == 1 && &*d.name == "font";
                let group = match &*d.name {
                    // `direction` decide o lado das propriedades lógicas.
                    // `color-scheme`, as cores de sistema.
                    "font-size" | "font" | "direction" | "color-scheme" | "forced-color-adjust" => {
                        0
                    }
                    // A cor vem antes de quem usa `currentcolor`.
                    "font-family" | "font-weight" | "font-style" | "line-height" | "color" => 1,
                    _ => 2,
                };
                if (pass != group && !again) || d.name.starts_with("--") {
                    continue;
                }
                let resolved;
                let vals: &[Value] = if has_var(&d.value) {
                    let ok = |v: &Vec<Value>| match rush_css::validity(&d.name, v) {
                        Validity::Valid => true,
                        Validity::Quirk => c.quirks,
                        Validity::Invalid => false,
                    };
                    match substitute(&d.value, vars, 0).filter(ok) {
                        Some(mut v) => {
                            rush_css::math::fold(&mut v);
                            resolved = v;
                            &resolved
                        }
                        // Inválida no cálculo: não volta à declaração
                        // anterior, vale `unset`.
                        None => {
                            resolved = vec![Value::Ident("unset".into())];
                            &resolved
                        }
                    }
                } else if &*d.name == "color" && is_current_color(&d.value) {
                    resolved = vec![Value::Ident("inherit".into())];
                    &resolved
                } else {
                    // `revert`: o valor da folha do navegador, se ela tem um.
                    let back = |m: &&Decl| {
                        m.4.name == d.name
                            && (m.0 < *origin || is_revert(&d.value) == Some(true) && m.1 != *layer)
                    };
                    is_revert(&d.value)
                        .and_then(|_| matched[..at].iter().rev().find(back))
                        .filter(|m| !has_var(&m.4.value))
                        .map_or(&d.value, |m| &m.4.value)
                };
                let swapped;
                let vals = if contrast && *origin >= HINTS && !s.inh().own_colors {
                    match forced::swap(&d.name, vals) {
                        forced::Swap::Keep => vals,
                        forced::Swap::Skip => continue,
                        forced::Swap::New(v) => {
                            swapped = v;
                            &swapped
                        }
                    }
                } else {
                    vals
                };
                let size = s.font_size;
                if !anim::apply(s, &d.name, vals, parent_style) {
                    apply_keyword_or_value(s, &d.name, vals, &c, parent_style);
                }
                if again {
                    s.font_size = size;
                }
            }
            if pass < 2 {
                let min = minimum_font_size();
                if min > 0.0 && s.font_size > 0.0 && s.font_size < min {
                    s.font_size = min;
                }
                rush_css::set_dark(s.inh().dark);
                rush_css::set_current(s.color);
                c.font_size = s.font_size;
                c.font = Some(s.font());
                c.lh = s.line_height_px();
                if parent_style.is_none() {
                    // Na raiz, `rlh` é a própria altura de linha.
                    c.rlh = c.lh;
                }
            }
        }
        c
    }

    /// `<meta name="color-scheme" content="dark">`: o esquema da raiz.
    fn meta_dark(&self) -> bool {
        let named = |e: &ElementData| {
            let name = e.attr("name")?;
            let hit = &*e.tag == "meta" && name.trim().eq_ignore_ascii_case("color-scheme");
            hit.then(|| e.attr("content"))
                .flatten()
                .map(|c| ext::scheme_is_dark(c.split_ascii_whitespace(), self.ctx.dark))
        };
        let html = self.doc.document_element();
        let head = html.and_then(|h| self.doc.children(h).find(|&n| self.doc.is_tag(n, "head")));
        head.is_some_and(|h| {
            let mut all = self.doc.children(h).filter_map(|n| self.doc.element(n));
            all.find_map(named).unwrap_or(false)
        })
    }

    /// `::-webkit-scrollbar { display: none }` (ou de tamanho zero) esconde a
    /// barra, como `scrollbar-width: none`. As propriedades padrão, quando
    /// declaradas, vencem.
    fn webkit_scrollbar(
        &self,
        s: &mut ComputedStyle,
        id: NodeId,
        decls: &[(PseudoElement, Decl)],
        vars: &Vars,
        root_font: f32,
    ) {
        let sb = s.ext().scroll;
        if sb.scrollbar_width != 0 || sb.scrollbar_color.is_some() {
            return;
        }
        let mut list: Vec<Decl> = decls
            .iter()
            .filter(|(p, _)| *p == PseudoElement::Scrollbar)
            .map(|(_, d)| *d)
            .collect();
        sort_cascade(&mut list);
        let mut ps = ComputedStyle::inherit_from(s);
        self.cascade_decls(&mut ps, id, &list, vars, root_font, Some(s));
        let zero = |l: Len| matches!(l, Len::Px(p) if p <= 0.0);
        if ps.display == Display::None || zero(ps.width) || zero(ps.height) {
            s.ext_mut().scroll.scrollbar_width = 2;
        }
    }

    /// Estilos dos pseudo-elementos de um elemento com estilo `host`. Só
    /// entram os que existem de fato: `::before`/`::after` com `content`,
    /// `::marker` de itens de lista, `::placeholder` de campos de texto.
    #[allow(clippy::too_many_arguments)]
    fn pseudos(
        &self,
        el: &ElementData,
        id: NodeId,
        host: &ComputedStyle,
        (mut decls, starting): (Vec<(PseudoElement, Decl)>, &[Starting]),
        vars: &Vars,
        root_font: f32,
    ) -> Option<Arc<Pseudos>> {
        let mut out = Pseudos::default();
        let mut any = false;
        for pe in [
            PseudoElement::Before,
            PseudoElement::After,
            PseudoElement::FirstLetter,
            PseudoElement::Marker,
            PseudoElement::Placeholder,
            PseudoElement::Selection,
            PseudoElement::SpinButton,
            PseudoElement::PickerIndicator,
            PseudoElement::FileSelectorButton,
            PseudoElement::ProgressBar,
            PseudoElement::ProgressValue,
            PseudoElement::MeterBar,
            PseudoElement::MeterValue,
            PseudoElement::Backdrop,
        ] {
            let mut list: Vec<Decl> = decls
                .iter()
                .filter(|(p, _)| *p == pe)
                .map(|(_, d)| *d)
                .collect();
            if list.is_empty() {
                continue;
            }
            let wanted = match pe {
                PseudoElement::Before | PseudoElement::After => {
                    list.iter().any(|d| &*d.4.name == "content")
                }
                PseudoElement::FirstLetter => holds_first_letter(host),
                PseudoElement::Marker => host.display == Display::ListItem,
                PseudoElement::Placeholder => matches!(&*el.tag, "input" | "textarea"),
                PseudoElement::SpinButton
                | PseudoElement::PickerIndicator
                | PseudoElement::FileSelectorButton => &*el.tag == "input",
                PseudoElement::ProgressBar | PseudoElement::ProgressValue => &*el.tag == "progress",
                PseudoElement::MeterBar | PseudoElement::MeterValue => &*el.tag == "meter",
                PseudoElement::Backdrop => host.display != Display::None,
                _ => true,
            };
            if !wanted {
                continue;
            }
            sort_cascade(&mut list);
            // Variáveis do próprio pseudo-elemento (`::before { --tw-content: '' }`).
            let mut own: Vec<&Declaration> = Vec::new();
            for (_, _, _, _, d) in list.iter().rev() {
                if d.name.starts_with("--") && !own.iter().any(|o| o.name == d.name) {
                    own.push(d);
                }
            }
            let scope = if own.is_empty() {
                vars.clone()
            } else {
                VarScope::child(vars, &own)
            };
            // Os valores animados por cima, como no elemento.
            let declared = scope.clone();
            let which = match pe {
                PseudoElement::Before => Some(part::BEFORE),
                PseudoElement::After => Some(part::AFTER),
                PseudoElement::Backdrop => Some(part::BACKDROP),
                _ => None,
            };
            let shown = which.and_then(|w| registered::overlay(part::of(id, w), &scope));
            let scope = shown.map_or(scope, |mut shown| {
                self.registry.settle(&mut shown);
                shown
            });
            let mut ps = ComputedStyle::inherit_from(host);
            let units = self.cascade_decls(&mut ps, id, &list, &scope, root_font, Some(host));
            if ps.transition.is_some() && starting.iter().any(|(p, _)| *p == Some(pe)) {
                let first = starting.iter().filter(|(p, _)| *p == Some(pe));
                list.extend(first.map(|(_, d)| *d));
                sort_cascade(&mut list);
                let mut from_here = ComputedStyle::inherit_from(host);
                self.cascade_decls(&mut from_here, id, &list, &scope, root_font, Some(host));
                from_here.finalize();
                ps.ext_mut().starting = Some(Arc::new(from_here));
            }
            if pe == PseudoElement::FirstLetter {
                // Só `float` o tira da linha (css-pseudo-4, 2.2).
                ps.display = Display::Inline;
                ps.position = Position::Static;
            }
            if pe == PseudoElement::Backdrop {
                if !ps.is_out_of_flow() {
                    ps.position = Position::Fixed;
                }
                ps.ext_mut().top = host.ext().top.map(|t| t - 1);
            }
            ps.finalize();
            self.bind_motion(&mut ps, &declared, &units, Some(host));
            let keep = match pe {
                PseudoElement::Before | PseudoElement::After => {
                    ps.display != Display::None && ps.ext().content.is_some()
                }
                PseudoElement::Backdrop => ps.display != Display::None,
                _ => true,
            };
            if !keep {
                continue;
            }
            any = true;
            let slot = match pe {
                PseudoElement::Before => &mut out.before,
                PseudoElement::After => &mut out.after,
                PseudoElement::FirstLetter => &mut out.first_letter,
                PseudoElement::Marker => &mut out.marker,
                PseudoElement::Placeholder => &mut out.placeholder,
                PseudoElement::SpinButton => &mut out.spin_button,
                PseudoElement::PickerIndicator => &mut out.picker_indicator,
                PseudoElement::FileSelectorButton => &mut out.file_button,
                PseudoElement::ProgressBar | PseudoElement::MeterBar => &mut out.gauge_bar,
                PseudoElement::ProgressValue | PseudoElement::MeterValue => &mut out.gauge_value,
                PseudoElement::Backdrop => &mut out.backdrop,
                _ => &mut out.selection,
            };
            *slot = Some(ps);
        }
        decls.clear();
        any.then(|| Arc::new(out))
    }
}

/// `::first-letter` só existe em contêineres de bloco.
fn holds_first_letter(s: &ComputedStyle) -> bool {
    matches!(
        s.display,
        Display::Block | Display::ListItem | Display::InlineBlock | Display::TableCell
    )
}

/// Ordem de entrada na camada de cima (`popover` aberto, `showModal()`, tela
/// cheia): pintada depois de tudo, fora dos recortes, das transformações e
/// do `z-index` dos ancestrais. Os scripts guardam a ordem no atributo.
pub fn top_layer(el: &ElementData) -> Option<u32> {
    if &*el.tag == "html" {
        return None;
    }
    let of = |name: &str| Some(el.attr(name)?.parse().unwrap_or(0));
    of("data-rush-fullscreen")
        .max(of("data-rush-popover-open"))
        .max(of("data-rush-modal"))
}

/// As formas do SVG que costumam ser animadas sozinhas.
fn svg_shape(tag: &str) -> bool {
    matches!(
        tag,
        "path" | "circle" | "line" | "rect" | "ellipse" | "polyline" | "polygon" | "g" | "stop"
    )
}

/// `d` faz o elemento animar?
fn moves(d: &Declaration) -> bool {
    let name = d.name.strip_prefix("-webkit-").unwrap_or(&d.name);
    name.starts_with("transition") || name.starts_with("animation")
}

/// Os atributos de apresentação do SVG que também são propriedades: o
/// desenho os lê direto, mas uma transição precisa saber de onde parte.
fn svg_attributes(el: &ElementData) -> Vec<Declaration> {
    let mut css = String::new();
    for a in &el.attrs {
        let known = &*a.name == "opacity"
            || animatable::Other::ALL
                .iter()
                .any(|o| o.is_svg() && o.css() == [&*a.name]);
        if known && !a.value.contains([';', '!', '}']) {
            css.push_str(&format!("{}: {};", a.name, a.value));
        }
    }
    parse_declarations(&css)
}

/// Uma declaração casada: (origem, camada, especificidade, ordem, declaração).
type Decl<'a> = (u8, u32, u32, u32, &'a Declaration);

/// O `zoom` declarado para o próprio elemento, se muda alguma coisa.
fn own_zoom(matched: &[Decl], vars: &Vars) -> Option<f32> {
    let d = matched.iter().rfind(|m| &*m.4.name == "zoom")?.4;
    let mut v = substitute(&d.value, vars, 0)?;
    rush_css::math::fold(&mut v);
    let z = match v[..] {
        [Value::Number(n)] => n,
        [Value::Percent(p)] => p / 100.0,
        _ => return None,
    };
    // Zero vale 1 (CSS Viewport § zoom).
    (z > 0.0 && z != 1.0).then_some(z)
}

/// Uma de `@starting-style`: do elemento ou de um pseudo-elemento dele.
type Starting<'a> = (Option<PseudoElement>, Decl<'a>);

/// Cascata: !important inverte a precedência de origem e de camada.
fn sort_cascade(matched: &mut [Decl]) {
    matched.sort_by_key(|&(o, layer, s, ord, d)| {
        if d.important {
            (true, u8::MAX - o, u32::MAX - layer, s, ord)
        } else {
            (false, o, layer, s, ord)
        }
    });
}

/// Mesmo escopo de variáveis (sem comparar a cadeia toda: o pai tem de ser
/// o mesmo objeto).
fn same_scope(a: &Vars, b: &Vars) -> bool {
    Arc::ptr_eq(a, b)
        || (a.depth == b.depth
            && match (&a.parent, &b.parent) {
                // A base (valores iniciais das `@property`) é criada a cada
                // cascata: comparada pelo conteúdo, senão a raiz nunca tinha
                // "as mesmas variáveis" e um recálculo parcial que passasse
                // por ela refazia o documento inteiro.
                (Some(x), Some(y)) => {
                    Arc::ptr_eq(x, y)
                        || (x.parent.is_none()
                            && y.parent.is_none()
                            && x.sticky == y.sticky
                            && x.own == y.own)
                }
                (None, None) => true,
                _ => false,
            }
            && a.own == b.own)
}

/// Calcula os estilos de todos os elementos do documento.
pub fn compute_styles(doc: &Document, author: &[Stylesheet], ctx: &StyleContext) -> Styles {
    compute_styles_memo(doc, author, ctx).0
}

/// Como [`compute_styles`], guardando o que [`restyle`] precisa para
/// recalcular só partes do documento depois.
pub fn compute_styles_memo(
    doc: &Document,
    author: &[Stylesheet],
    ctx: &StyleContext,
) -> (Styles, StyleMemo) {
    let _has = HasMemo::open();
    let cascade = Cascade::new(doc, author, ctx);
    let mut styles = Styles {
        excerpts: Default::default(),
        parts: Default::default(),
        map: vec![u32::MAX; doc.len()],
        table: Vec::new(),
        all_boxes: false,
    };
    let mut memo = StyleMemo {
        index: Some(cascade.index.owned.clone()),
        parts: ShadowSheets::parts(doc, author, &cascade.index.owned, &media_env(ctx)),
        ..StyleMemo::default()
    };
    let plan = par::Plan::new(doc);
    let mut tree = Tree {
        doc,
        ctx,
        styles: &mut styles,
        memo: &mut memo,
        root_font: 16.0,
        root_lh: 16.0 * 1.2,
    };
    tree.walk(NodeId::ROOT, &cascade, plan.as_ref());
    let root_font = tree.root_font;
    if let Some(plan) = &plan {
        par::run(plan, doc, &cascade, &mut styles, &mut memo, root_font, None);
    }
    memo.base_len = styles.table.len();
    (styles, memo)
}

/// As folhas do shadow root de `host`: os `<style>` e depois as adotadas.
fn shadow_sheets(
    doc: &Document,
    ctx: &StyleContext,
    memo: &mut StyleMemo,
    host: NodeId,
) -> Option<Arc<ShadowSheets>> {
    let frag = doc.shadow_root(host)?;
    if let Some(s) = memo.roots.get(&frag) {
        return Some(s.clone());
    }
    let mut texts: Vec<SheetText> = Vec::new();
    for n in doc.descendants(frag) {
        let style = doc.is_tag(n, "style");
        if !style && !doc.is_tag(n, "link") {
            continue;
        }
        let linked = doc.linked_css(n);
        if let Some(l) = linked {
            texts.push(SheetText::Shared(l.css.clone()));
        }
        if style && !linked.is_some_and(|l| l.whole) {
            let media = doc.element(n).and_then(|e| e.attr("media"));
            let css = rush_css::with_media(&doc.text_content(n), media);
            if !css.trim().is_empty() {
                texts.push(SheetText::Own(css.into()));
            }
        }
    }
    if let Some(adopted) = doc.adopted_css(frag) {
        texts.push(SheetText::Own(adopted.clone()));
    }
    let out = match memo.shadows.get(&texts) {
        Some(s) => s.clone(),
        None => {
            let env = media_env(ctx);
            let key = (
                texts,
                (
                    env.width.to_bits(),
                    env.height.to_bits(),
                    env.dark,
                    doc.quirks,
                    rush_css::print_media(),
                    rush_css::device().map(|d| (d.dpr.to_bits(), d.touch)),
                ),
            );
            let known = SHADOW_PARSED.with(|p| p.borrow().get(&key).cloned());
            let s = known.unwrap_or_else(|| {
                let sheets: Vec<Stylesheet> = key
                    .0
                    .iter()
                    .map(|t| rush_css::parse_stylesheet(t.css()))
                    .collect();
                let s = ShadowSheets::new(doc, sheets, &env);
                SHADOW_PARSED.with(|p| {
                    let mut p = p.borrow_mut();
                    if p.len() >= 256 {
                        p.clear();
                    }
                    p.insert(key.clone(), s.clone());
                });
                s
            });
            memo.shadows.insert(key.0, s.clone());
            s
        }
    };
    memo.roots.insert(frag, out.clone());
    Some(out)
}

/// As folhas de shadow roots que alcançam `id` de fora: a do dele, se é um
/// host, e as dos slots que o receberam (um slot pode ser repassado a outro
/// componente).
fn outside_of(
    doc: &Document,
    ctx: &StyleContext,
    memo: &mut StyleMemo,
    id: NodeId,
) -> Vec<Outside> {
    let parts = memo.parts.clone();
    outside_with(doc, id, parts.as_ref(), |host| {
        shadow_sheets(doc, ctx, memo, host)
    })
}

fn outside_with(
    doc: &Document,
    id: NodeId,
    parts: Option<&Arc<ShadowSheets>>,
    mut sheets_of: impl FnMut(NodeId) -> Option<Arc<ShadowSheets>>,
) -> Vec<Outside> {
    let mut out = Vec::new();
    if !doc.has_shadows() {
        return out;
    }
    if let Some(sheets) = sheets_of(id) {
        out.push(Outside {
            sheets,
            host: Some(id),
            reach: Reach::Host,
            depth: 1,
        });
    }
    let mut cur = id;
    for depth in 1..=16 {
        let Some(slot) = doc.assigned_slot(cur) else {
            break;
        };
        let host = doc.parent(cur).unwrap_or(cur);
        if let Some(sheets) = sheets_of(host) {
            out.push(Outside {
                sheets,
                host: Some(host),
                reach: Reach::Slot(slot),
                depth,
            });
        }
        cur = slot;
    }
    // As partes: de cada árvore em volta, com os nomes que o host repassa.
    let el = doc.element(id);
    let part = el.and_then(|e| e.attr("part")).unwrap_or("");
    let mut names: Vec<Box<str>> = part.split_ascii_whitespace().map(Into::into).collect();
    let mut tree = doc.root_of(id);
    for depth in 1..=16 {
        let Some(host) = doc.shadow_host(tree).filter(|_| !names.is_empty()) else {
            break;
        };
        tree = doc.root_of(host);
        let around = doc.shadow_host(tree);
        let sheets = match around {
            Some(h) => sheets_of(h),
            None => parts.cloned(),
        };
        if let Some(sheets) = sheets.filter(|s| !s.owned.parts.is_empty()) {
            out.push(Outside {
                sheets,
                host: around,
                reach: Reach::Part(host, names.clone()),
                depth: -depth,
            });
        }
        names = doc
            .element(host)
            .map_or_else(Vec::new, |e| exported(e, &names));
    }
    out
}

/// Uma regra de shadow root que vale para um elemento (ver [`shadow_rules`]).
pub struct ShadowRule<'a> {
    pub rule: &'a StyleRule,
    pub specificity: u32,
    /// Posição global da `@layer`.
    pub layer: u32,
    pub order: u32,
    /// 0: a folha é da árvore do elemento; `n`: de um shadow root `n` níveis
    /// para dentro (`:host`, `::slotted()`), que perde para a de fora; `-n`:
    /// de uma árvore `n` níveis para fora (`::part()`).
    pub depth: i8,
}

/// Passa a `f` as regras das folhas de shadow roots que valem para `id` (ou
/// para o pseudo-elemento dele): as da árvore dele, se está num shadow root,
/// as `:host` do que ele hospeda e as `::slotted()`. `memo` é a do último
/// cálculo.
pub fn shadow_rules(
    doc: &Document,
    ctx: &StyleContext,
    memo: &StyleMemo,
    id: NodeId,
    pseudo: Option<PseudoElement>,
    f: &mut dyn FnMut(ShadowRule),
) {
    if !doc.has_shadows() {
        return;
    }
    let Some(el) = doc.element(id) else { return };
    let sheets_of = |h: NodeId| memo.roots.get(&doc.shadow_root(h)?).cloned();
    if let Some(host) = doc.shadow_host(doc.root_of(id)) {
        if let Some(sh) = sheets_of(host) {
            let cascade = Cascade::with_index(doc, &sh.sheets, ctx, sh.owned.clone());
            let mut cands = Vec::new();
            with_host(Some(host), || {
                let any = Bloom([u64::MAX; 8]);
                cascade.index.candidates(el, false, &any, &mut cands);
                for r in &cands {
                    let hit = r.origin == AUTHOR
                        && r.sel.pseudo_element() == pseudo
                        && in_scope(doc, r.rule, id, || matches_host(doc, r.sel, id));
                    if hit {
                        f(ShadowRule {
                            rule: r.rule,
                            specificity: r.sel.specificity,
                            layer: r.layer,
                            order: r.order,
                            depth: 0,
                        });
                    }
                }
            });
        }
    }
    for o in outside_with(doc, id, memo.parts.as_ref(), sheets_of) {
        let ix = RuleIndex {
            owned: o.sheets.owned.clone(),
            author: &o.sheets.sheets,
        };
        with_host(o.host, || {
            for r in o.list().iter().filter_map(|r| ix.resolve(r)) {
                if o.hit(doc, &r, id) == Some(pseudo) {
                    f(ShadowRule {
                        rule: r.rule,
                        specificity: r.sel.specificity,
                        layer: r.layer,
                        order: r.order,
                        depth: o.depth,
                    });
                }
            }
        });
    }
}

/// De quem `id` herda: o pai ou, para o que está dentro de um host, o slot
/// que o recebeu; no topo de um shadow root, o host.
fn inherits_from(doc: &Document, styles: &Styles, id: NodeId) -> Option<NodeId> {
    let Some(p) = parent_element(doc, id) else {
        return doc.parent(id).and_then(|r| doc.shadow_host(r));
    };
    // Um host oculto não tem o shadow root calculado.
    doc.assigned_slot(id)
        .filter(|s| styles.get(*s).is_some())
        .or(Some(p))
}

/// Cálculo completo de uma árvore, entrando nos shadow roots.
struct Tree<'s> {
    doc: &'s Document,
    ctx: &'s StyleContext,
    styles: &'s mut Styles,
    memo: &'s mut StyleMemo,
    root_font: f32,
    root_lh: f32,
}

impl Tree<'_> {
    /// Todos os elementos de `root` (o documento ou um shadow root, com a
    /// cascata dele). O host vem antes do shadow root e este antes dos filhos
    /// do host, que herdam dos slots. O que está em `apart` fica para depois.
    fn walk(&mut self, root: NodeId, cascade: &Cascade, apart: Option<&par::Plan>) {
        let doc = self.doc;
        let mut cands = Vec::new();
        let mut bloom: FxMap<NodeId, Bloom> = FxMap::default();
        for id in doc.descendants(root) {
            if apart.is_some_and(|p| p.holds(id)) {
                continue;
            }
            let Some(el) = doc.element(id) else { continue };
            let parent = parent_element(doc, id);
            let from_id = inherits_from(doc, self.styles, id);
            let anc_bloom = parent
                .and_then(|p| bloom.get(&p).copied())
                .unwrap_or_default();
            if doc.first_child(id).is_some() {
                bloom.insert(id, anc_bloom.join(element_bloom(el)));
            }

            // Elementos dentro de `display: none` não precisam de estilo.
            if let Some(p) = from_id.filter(|p| {
                self.styles
                    .get(*p)
                    .is_some_and(ComputedStyle::skips_children)
            }) {
                self.styles.map[id.index()] = self.styles.map[p.index()];
                continue;
            }

            let outside = outside_of(doc, self.ctx, self.memo, id);
            let from = Inherit {
                style: from_id.and_then(|p| self.styles.get(p)),
                vars: from_id.and_then(|p| self.memo.vars.get(&p)),
                raw: from_id.and_then(|p| self.memo.raw.get(&p)),
                root_font: self.root_font,
            };
            let one = cascade.one(id, el, from, anc_bloom, &mut cands, &outside);
            if from_id.is_none() {
                let zoom = one.style.zoom();
                self.root_font = one.style.font_size / zoom;
                self.root_lh = one.style.line_height_px() / zoom;
            }
            if one.vars.is_empty() {
                self.memo.vars.remove(&id);
            } else {
                self.memo.vars.insert(id, one.vars);
            }
            match one.raw {
                Some(r) => self.memo.raw.insert(id, r),
                None => self.memo.raw.remove(&id),
            };
            let s = one.style;

            // Compartilha a entrada com o irmão anterior quando o estilo é
            // idêntico.
            let shared = doc
                .prev_element_sibling(id)
                .map(|p| self.styles.map[p.index()])
                .filter(|&i| i != u32::MAX && *self.styles.table[i as usize] == s);
            self.styles.map[id.index()] = match shared {
                Some(i) => i,
                None => {
                    self.styles.table.push(Arc::new(s));
                    (self.styles.table.len() - 1) as u32
                }
            };
            self.shadow(id);
        }
    }

    /// O shadow root de `host`, se ele tem um e aparece.
    fn shadow(&mut self, host: NodeId) {
        let doc = self.doc;
        let Some(root) = doc.shadow_root(host) else {
            return;
        };
        if !self
            .styles
            .get(host)
            .is_some_and(|s| s.display != Display::None)
        {
            return;
        }
        let Some(sh) = shadow_sheets(doc, self.ctx, self.memo, host) else {
            return;
        };
        let mut cascade = Cascade::with_index(doc, &sh.sheets, self.ctx, sh.owned.clone());
        cascade.host = Some(host);
        cascade.set_root_lh(self.root_lh);
        self.walk(root, &cascade, None);
    }
}

/// A partir de quantos elementos pedidos um recálculo parcial usa threads.
const PARALLEL_FROM: usize = 200;

/// Recalcula os estilos de `forced` e de quem depende deles (descendentes de
/// quem mudou de estilo ou de variáveis), reaproveitando o resto. Devolve os
/// elementos cujo estilo mudou, em ordem de documento, com o estilo antigo.
///
/// As folhas e o contexto devem ser os do cálculo que gerou `styles` e
/// `memo` (outra janela ou outras folhas pedem [`compute_styles_memo`]).
/// Nós novos no documento entram se estiverem em `forced` (ou abaixo de um
/// elemento que mudou).
pub fn restyle(
    doc: &Document,
    author: &[Stylesheet],
    ctx: &StyleContext,
    styles: &mut Styles,
    memo: &mut StyleMemo,
    forced: &[NodeId],
) -> Vec<(NodeId, Arc<ComputedStyle>)> {
    let mut changed = Vec::new();
    if forced.is_empty() {
        return changed;
    }
    let _has = HasMemo::open();
    let t0 = std::time::Instant::now();
    let mut computed = 0usize;
    let n = doc.len();
    if styles.map.len() < n {
        styles.map.resize(n, u32::MAX);
    }
    let mut force = vec![false; n];
    for f in forced {
        if let Some(x) = force.get_mut(f.index()) {
            *x = true;
        }
    }
    // Mudou estilo, variáveis ou declarações de variáveis: os filhos são
    // recalculados.
    let mut dirty = vec![false; n];
    let env = media_env(ctx);
    let key = IndexKey::of(doc, author, &env);
    let owned = match memo.index.as_ref().filter(|ix| ix.key == key) {
        Some(ix) => ix.clone(),
        None => {
            let ix = OwnedIndex::shared(doc, author, &env);
            if debug_style() {
                eprintln!(
                    "[estilo] índice de regras refeito no recálculo parcial ({:.1} ms)",
                    t0.elapsed().as_secs_f64() * 1000.0
                );
            }
            memo.index = Some(ix.clone());
            memo.parts = None;
            ix
        }
    };
    if memo.parts.is_none() {
        // O primeiro shadow root pode ter chegado agora.
        memo.parts = ShadowSheets::parts(doc, author, &owned, &env);
    }
    let cascade = Cascade::with_index(doc, author, ctx, owned);
    let root = doc
        .children(NodeId::ROOT)
        .find(|&c| doc.element(c).is_some());
    let root_font = root
        .and_then(|r| styles.get(r))
        .map_or(16.0, |s| s.font_size / s.zoom());
    if let Some(rs) = root.and_then(|r| styles.get(r)) {
        cascade.set_root_lh(rs.line_height_px() / rs.zoom());
    }
    let root_lh = cascade.root_lh();
    // Hosts com alguma mudança dentro do shadow root (em qualquer nível).
    let mut inner: FxMap<NodeId, ()> = FxMap::default();
    if doc.has_shadows() {
        for &f in forced {
            if let Some(r) = doc.shadow_root(f) {
                memo.roots.remove(&r);
            }
            let mut r = doc.root_of(f);
            memo.roots.remove(&r);
            while let Some(h) = doc.shadow_host(r) {
                if inner.insert(h, ()).is_some() {
                    break;
                }
                r = doc.root_of(h);
            }
        }
    }
    let mut cands = Vec::new();
    // Filtro de Bloom dos ancestrais (como no cálculo completo): sem ele cada
    // seletor com ancestral (`.dark .x`, `.group:hover .y`) subia a árvore
    // inteira em todo elemento recalculado. Só é montado para os ancestrais
    // de quem é recalculado.
    let mut bloom: FxMap<NodeId, Bloom> = FxMap::default();
    let plan = (forced.len() >= PARALLEL_FROM || par::forced_on())
        .then(|| par::Plan::new(doc))
        .flatten();
    for id in doc.descendants(NodeId::ROOT) {
        if plan.as_ref().is_some_and(|p| p.holds(id)) {
            continue;
        }
        let Some(el) = doc.element(id) else { continue };
        let parent = parent_element(doc, id);
        if !force[id.index()] && !parent.is_some_and(|p| dirty[p.index()]) {
            if inner.contains_key(&id) {
                restyle_shadow(
                    doc,
                    ctx,
                    styles,
                    memo,
                    id,
                    root_font,
                    root_lh,
                    &mut force,
                    &mut changed,
                );
            }
            continue;
        }
        let from_id = inherits_from(doc, styles, id);
        let anc_bloom = parent.map_or(Bloom::default(), |p| ancestor_bloom(doc, p, &mut bloom));
        bloom.insert(id, anc_bloom.join(element_bloom(el)));
        let old_idx = styles.map[id.index()];
        let old = (old_idx != u32::MAX).then(|| styles.table[old_idx as usize].clone());
        let parent_style = from_id.and_then(|p| styles.shared(p));
        if let Some(p) =
            from_id.filter(|_| parent_style.as_ref().is_some_and(|s| s.skips_children()))
        {
            // Dentro de `display: none`: mesma entrada do pai.
            let pi = styles.map[p.index()];
            styles.map[id.index()] = pi;
            memo.vars.remove(&id);
            memo.raw.remove(&id);
            if old.as_ref() != Some(&styles.table[pi as usize]) {
                dirty[id.index()] = true;
                if let Some(o) = old {
                    changed.push((id, o));
                }
            }
            continue;
        }
        let outside = outside_of(doc, ctx, memo, id);
        let from = Inherit {
            style: parent_style.as_deref(),
            vars: from_id.and_then(|p| memo.vars.get(&p)),
            raw: from_id.and_then(|p| memo.raw.get(&p)),
            root_font,
        };
        computed += 1;
        let one = cascade.one(id, el, from, anc_bloom, &mut cands, &outside);
        if parent.is_none()
            && old
                .as_ref()
                .is_some_and(|o| o.font_size != one.style.font_size)
        {
            // `rem` mudou: tudo depende da raiz.
            if debug_style() {
                eprintln!("[estilo] fonte da raiz mudou: cascata inteira");
            }
            return restyle_all(doc, author, ctx, styles, memo);
        }
        // Variáveis iguais às de antes: o escopo antigo fica (os filhos não
        // mudam por causa dele).
        let vars_same = match memo.vars.get(&id) {
            Some(o) => same_scope(o, &one.vars),
            None => one.vars.is_empty(),
        };
        if !vars_same {
            if one.vars.is_empty() {
                memo.vars.remove(&id);
            } else {
                memo.vars.insert(id, one.vars);
            }
        }
        let raw_same = memo.raw.get(&id) == one.raw.as_ref();
        if !raw_same {
            match one.raw {
                Some(r) => memo.raw.insert(id, r),
                None => memo.raw.remove(&id),
            };
        }
        let style_same = old.as_deref() == Some(&one.style);
        if !style_same {
            styles.table.push(Arc::new(one.style));
            styles.map[id.index()] = (styles.table.len() - 1) as u32;
            if let Some(o) = old {
                changed.push((id, o));
            }
        }
        dirty[id.index()] = !style_same || !vars_same || !raw_same;
        // Um atributo do host pode mudar o que está dentro (`:host([open])`).
        if doc.shadow_root(id).is_some() {
            restyle_shadow(
                doc,
                ctx,
                styles,
                memo,
                id,
                root_font,
                root_lh,
                &mut force,
                &mut changed,
            );
        }
    }
    if let Some(plan) = &plan {
        let forced = par::Forced {
            force: &force,
            dirty: &dirty,
        };
        let (more, n) = par::run(plan, doc, &cascade, styles, memo, root_font, Some(forced));
        computed += n;
        changed.extend(more);
        plan.sort(doc, &mut changed);
    }
    // Um componente que reescreve a própria folha a cada quadro não pode
    // guardar todas.
    if memo.shadows.len() > 512 {
        let mut rest = restyle_all(doc, author, ctx, styles, memo);
        changed.append(&mut rest);
        return changed;
    }
    // Cada mudança acrescenta entradas na tabela: de tempos em tempos, só
    // as usadas ficam.
    if styles.table.len() > memo.base_len * 2 + 1024 {
        styles.compact();
        memo.base_len = styles.table.len();
    }
    if debug_style() && t0.elapsed().as_millis() >= 20 {
        eprintln!(
            "[estilo] recálculo parcial: {} pedidos, {computed} calculados, {} mudaram, {:.1} ms",
            forced.len(),
            changed.len(),
            t0.elapsed().as_secs_f64() * 1000.0
        );
    }
    changed
}

/// Recalcula o shadow root de `host` inteiro (e os de dentro dele) e marca os
/// filhos do host, que herdam dos slots e obedecem aos `::slotted()`.
#[allow(clippy::too_many_arguments)]
fn restyle_shadow(
    doc: &Document,
    ctx: &StyleContext,
    styles: &mut Styles,
    memo: &mut StyleMemo,
    host: NodeId,
    root_font: f32,
    root_lh: f32,
    force: &mut [bool],
    changed: &mut Vec<(NodeId, Arc<ComputedStyle>)>,
) {
    let mut before: Vec<(NodeId, u32)> = Vec::new();
    let mut stack: Vec<NodeId> = doc.shadow_root(host).into_iter().collect();
    while let Some(r) = stack.pop() {
        for n in doc.descendants(r).filter(|&n| doc.element(n).is_some()) {
            before.push((n, styles.map[n.index()]));
            stack.extend(doc.shadow_root(n));
        }
    }
    Tree {
        doc,
        ctx,
        styles,
        memo,
        root_font,
        root_lh,
    }
    .shadow(host);
    for (n, old) in before {
        let new = styles.map[n.index()];
        if old != u32::MAX && new != old {
            let was = &styles.table[old as usize];
            if *was != styles.table[new as usize] {
                changed.push((n, was.clone()));
            }
        }
    }
    for c in doc.children(host) {
        force[c.index()] = true;
    }
}

/// `RUSH_DEBUG_STYLE=1`: por que um recálculo parcial ficou caro.
fn debug_style() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_DEBUG_STYLE").is_some())
}

/// Máscara de Bloom de `id` e dos ancestrais dele (o que um filho de `id`
/// recebe como `anc_bloom`), guardada em `memo` à medida que é calculada.
fn ancestor_bloom(doc: &Document, id: NodeId, memo: &mut FxMap<NodeId, Bloom>) -> Bloom {
    // Sobe até um ancestral já conhecido (sem recursão: árvores fundas).
    let mut chain = Vec::new();
    let mut cur = Some(id);
    let mut m = Bloom::default();
    while let Some(c) = cur {
        if let Some(k) = memo.get(&c) {
            m = *k;
            break;
        }
        chain.push(c);
        cur = parent_element(doc, c);
    }
    for c in chain.into_iter().rev() {
        if let Some(el) = doc.element(c) {
            m = m.join(element_bloom(el));
        }
        memo.insert(c, m);
    }
    m
}

/// Recalcula tudo e devolve quem mudou (com o estilo antigo).
fn restyle_all(
    doc: &Document,
    author: &[Stylesheet],
    ctx: &StyleContext,
    styles: &mut Styles,
    memo: &mut StyleMemo,
) -> Vec<(NodeId, Arc<ComputedStyle>)> {
    let (new, new_memo) = compute_styles_memo(doc, author, ctx);
    let changed = doc
        .descendants(NodeId::ROOT)
        .filter(|&n| doc.element(n).is_some())
        .filter_map(|n| match (styles.get(n), new.get(n)) {
            (Some(a), Some(b)) if a != b => styles.shared(n).map(|a| (n, a)),
            _ => None,
        })
        .collect();
    *styles = new;
    *memo = new_memo;
    changed
}

fn apply_keyword_or_value(
    s: &mut ComputedStyle,
    name: &str,
    vals: &[Value],
    c: &LenCtx,
    parent: Option<&ComputedStyle>,
) {
    if let [Value::Ident(k)] = vals {
        let k = k.to_ascii_lowercase();
        if matches!(
            k.as_str(),
            "inherit" | "initial" | "unset" | "revert" | "revert-layer"
        ) {
            if name == "all" {
                copy_all(s, &k, parent);
                return;
            }
            let initial = ComputedStyle::initial();
            let src = match (k.as_str(), parent) {
                ("inherit", Some(p)) => p,
                ("initial", _) => &initial,
                (_, Some(p)) if is_inherited(name) => p,
                _ => &initial,
            };
            copy_property(s, src, name);
            return;
        }
    }
    apply::apply(s, name, vals, c);
}

/// `revert` (`Some(false)`) ou `revert-layer` (`Some(true)`)?
fn is_revert(v: &[Value]) -> Option<bool> {
    match v {
        [Value::Ident(k)] if k.eq_ignore_ascii_case("revert") => Some(false),
        [Value::Ident(k)] if k.eq_ignore_ascii_case("revert-layer") => Some(true),
        _ => None,
    }
}

/// Propriedades herdadas (para `unset`/`revert`).
fn is_inherited(name: &str) -> bool {
    matches!(
        name,
        "color"
            | "font"
            | "line-height"
            | "text-align"
            | "text-align-last"
            | "text-indent"
            | "text-shadow"
            | "text-transform"
            | "text-wrap"
            | "text-wrap-mode"
            | "text-wrap-style"
            | "white-space"
            | "white-space-collapse"
            | "letter-spacing"
            | "word-spacing"
            | "text-underline-offset"
            | "visibility"
            | "list-style"
            | "list-style-type"
            | "list-style-image"
            | "list-style-position"
            | "accent-color"
            | "caret-color"
            | "quotes"
            | "direction"
            | "word-break"
            | "overflow-wrap"
            | "word-wrap"
            | "line-break"
            | "-webkit-text-stroke"
            | "-webkit-text-stroke-width"
            | "-webkit-text-stroke-color"
            | "-webkit-text-fill-color"
            | "pointer-events"
            | "user-select"
            | "-webkit-user-select"
            | "border-spacing"
            | "border-collapse"
            | "caption-side"
            | "cursor"
            | "tab-size"
    ) || name.starts_with("font-")
}

/// `all: initial | inherit | unset | revert`: tudo menos `direction` e as
/// variáveis.
fn copy_all(s: &mut ComputedStyle, k: &str, parent: Option<&ComputedStyle>) {
    let rtl = s.inh().rtl;
    *s = match (k, parent) {
        ("inherit", Some(p)) => ComputedStyle {
            // Marcas do motor não são propriedades.
            anchor: false,
            will_animate: false,
            anim_contains: false,
            anim_stacks: false,
            anim_waits: false,
            paint_tag: 0,
            tag_node: 0,
            pseudo: None,
            ..p.clone()
        },
        ("initial", _) | (_, None) => ComputedStyle::initial(),
        (_, Some(p)) => ComputedStyle::inherit_from(p),
    };
    if s.inh().rtl != rtl {
        s.inh_mut().rtl = rtl;
    }
}

fn copy_property(s: &mut ComputedStyle, src: &ComputedStyle, name: &str) {
    let name = apply::physical(name, s.inh().rtl);
    if ext::copy(s, src, name) {
        return;
    }
    let side = |n: &str| {
        ["top", "right", "bottom", "left"]
            .iter()
            .position(|x| *x == n)
    };
    if let Some(i) = side(name) {
        s.inset[i] = src.inset[i];
        return;
    }
    if let Some(i) = name.strip_prefix("margin-").and_then(side) {
        s.margin[i] = src.margin[i];
        return;
    }
    if let Some(i) = name.strip_prefix("padding-").and_then(side) {
        s.padding[i] = src.padding[i];
        return;
    }
    if let Some(rest) = name.strip_prefix("border-") {
        let (sd, prop) = rest.split_once('-').unwrap_or((rest, ""));
        let range = match (side(sd), rest) {
            (Some(i), _) => Some((i..i + 1, prop)),
            (None, "width" | "style" | "color") => Some((0..4, rest)),
            _ => None,
        };
        if let Some((sides, prop)) = range {
            for i in sides {
                if matches!(prop, "" | "width") {
                    s.border_width[i] = src.border_width[i];
                }
                if matches!(prop, "" | "style") {
                    s.border_style[i] = src.border_style[i];
                }
                if matches!(prop, "" | "color") {
                    s.border_color[i] = src.border_color[i];
                }
            }
            return;
        }
    }
    match name {
        "color" => s.color = src.color,
        "background-color" => s.background = src.background,
        "background" => {
            s.background = src.background;
            s.bg_layers = src.bg_layers.clone();
            s.bg_size = src.bg_size;
            s.bg_position = src.bg_position;
            s.bg_repeat = src.bg_repeat;
        }
        "background-image" => s.bg_layers = src.bg_layers.clone(),
        "background-size" => s.bg_size = src.bg_size,
        "background-position" => s.bg_position = src.bg_position,
        "background-repeat" => s.bg_repeat = src.bg_repeat,
        n if n.trim_start_matches("-webkit-").starts_with("mask") => s.mask = src.mask.clone(),
        "opacity" => s.opacity = src.opacity,
        "transform" => {
            s.transform = src.transform.clone();
            ext::set_hints(s, 0b1000, src.ext().hints & 0b1000);
        }
        "transform-origin" => {
            s.transform_origin = src.transform_origin;
            if s.ext().origin_z != src.ext().origin_z {
                s.ext_mut().origin_z = src.ext().origin_z;
            }
        }
        "scale" => s.scale = src.scale,
        "rotate" => s.rotate = src.rotate,
        "box-shadow" => s.box_shadow = src.box_shadow.clone(),
        "text-shadow" => s.text_shadow = src.text_shadow.clone(),
        "filter" => s.filter = src.filter.clone(),
        "backdrop-filter" | "-webkit-backdrop-filter" => {
            s.backdrop_filter = src.backdrop_filter.clone()
        }
        "translate" => s.translate = src.translate,
        "position" => s.position = src.position,
        "z-index" => s.z_index = src.z_index,
        "font-size" => s.font_size = src.font_size,
        "font-weight" => s.font_weight = src.font_weight,
        "font-style" => s.italic = src.italic,
        "font-family" => {
            s.mono = src.mono;
            s.families = src.families;
        }
        "line-height" => s.line_height = src.line_height,
        "text-align" => s.text_align = src.text_align,
        "display" => s.display = src.display,
        "visibility" => s.visible = src.visible,
        "white-space" => s.white_space = src.white_space,
        "letter-spacing" => s.letter_spacing = src.letter_spacing,
        "font-feature-settings" => {
            s.font_variants.settings = src.font_variants.settings;
            s.font_variants.settings_extra = src.font_variants.settings_extra;
        }
        "font-variant" => {
            s.font_variants.ligatures = src.font_variants.ligatures;
            s.font_variants.numeric = src.font_variants.numeric;
            s.font_variants.caps = src.font_variants.caps;
        }
        "font-variant-ligatures" => s.font_variants.ligatures = src.font_variants.ligatures,
        "font-variant-numeric" => s.font_variants.numeric = src.font_variants.numeric,
        "font-variant-caps" => s.font_variants.caps = src.font_variants.caps,
        "font-kerning" => s.font_variants.kerning = src.font_variants.kerning,
        "font-variation-settings" => s.font_variants.variations = src.font_variants.variations,
        "font-stretch" | "font-width" => s.font_variants.stretch = src.font_variants.stretch,
        "font-optical-sizing"
        | "font-synthesis"
        | "font-synthesis-weight"
        | "font-synthesis-style" => {
            use rush_gfx::FontFeatures as F;
            let mask = match name {
                "font-optical-sizing" => F::NO_OPTICAL_SIZING,
                "font-synthesis-weight" => F::NO_SYNTH_WEIGHT,
                "font-synthesis-style" => F::NO_SYNTH_STYLE,
                _ => F::NO_SYNTH_WEIGHT | F::NO_SYNTH_STYLE,
            };
            let v = &mut s.font_variants.flags;
            *v = (*v & !mask) | (src.font_variants.flags & mask);
        }
        "text-wrap" | "text-wrap-mode" | "text-wrap-style" => {
            s.white_space = src.white_space;
            s.text_balance = src.text_balance;
        }
        "border-radius" => s.radius = src.radius,
        "float" => s.float = src.float,
        "clear" => s.clear = src.clear,
        "isolation" => s.isolate = src.isolate,
        "mix-blend-mode" => s.blend = src.blend,
        "margin" => s.margin = src.margin,
        "padding" => s.padding = src.padding,
        "border" => {
            s.border_width = src.border_width;
            s.border_style = src.border_style;
            s.border_color = src.border_color;
        }
        "width" => s.width = src.width,
        "height" => s.height = src.height,
        "max-width" => s.max_width = src.max_width,
        "min-width" => s.min_width = src.min_width,
        "min-height" => s.min_height = src.min_height,
        "max-height" => s.max_height = src.max_height,
        "text-decoration" | "text-decoration-line" => {
            s.decoration = (src.decoration & DECO_LINES) | (s.decoration & DECORATED);
            if name == "text-decoration" && s.ext().deco != src.ext().deco {
                s.ext_mut().deco = src.ext().deco;
            }
        }
        "vertical-align" => s.valign = src.valign,
        "font" => {
            s.font_size = src.font_size;
            s.font_weight = src.font_weight;
            s.italic = src.italic;
            s.mono = src.mono;
            s.families = src.families;
            s.line_height = src.line_height;
            s.font_variants = src.font_variants;
        }
        "inset" => s.inset = src.inset,
        "inset-inline" => {
            s.inset[LEFT] = src.inset[LEFT];
            s.inset[RIGHT] = src.inset[RIGHT];
        }
        "inset-block" => {
            s.inset[TOP] = src.inset[TOP];
            s.inset[BOTTOM] = src.inset[BOTTOM];
        }
        "margin-inline" => {
            s.margin[LEFT] = src.margin[LEFT];
            s.margin[RIGHT] = src.margin[RIGHT];
        }
        "margin-block" => {
            s.margin[TOP] = src.margin[TOP];
            s.margin[BOTTOM] = src.margin[BOTTOM];
        }
        "padding-inline" => {
            s.padding[LEFT] = src.padding[LEFT];
            s.padding[RIGHT] = src.padding[RIGHT];
        }
        "padding-block" => {
            s.padding[TOP] = src.padding[TOP];
            s.padding[BOTTOM] = src.padding[BOTTOM];
        }
        "border-top-left-radius" | "border-start-start-radius" => s.radius[0] = src.radius[0],
        "border-top-right-radius" | "border-start-end-radius" => s.radius[1] = src.radius[1],
        "border-bottom-right-radius" | "border-end-end-radius" => s.radius[2] = src.radius[2],
        "border-bottom-left-radius" | "border-end-start-radius" => s.radius[3] = src.radius[3],
        "overflow" => {
            s.overflow = src.overflow;
            s.overflow_scroll = src.overflow_scroll;
            let clip = HINT_CLIP[0] | HINT_CLIP[1];
            ext::set_hints(s, clip, src.ext().hints & clip);
        }
        "overflow-x" | "overflow-y" => {
            let i = usize::from(name.ends_with('y'));
            s.overflow[i] = src.overflow[i];
            s.overflow_scroll[i] = src.overflow_scroll[i];
            ext::set_hints(s, HINT_CLIP[i], src.ext().hints & HINT_CLIP[i]);
        }
        "object-fit" => s.object_fit = src.object_fit,
        "aspect-ratio" => s.aspect_ratio = src.aspect_ratio,
        "background-blend-mode" => s.bg_blend = src.bg_blend,
        "box-sizing" => s.border_box = src.border_box,
        "text-transform" => s.text_transform = src.text_transform,
        "list-style-type" => s.list_style = src.list_style,
        "list-style" => {
            s.list_style = src.list_style;
            ext::copy(s, src, "list-style-image");
            ext::copy(s, src, "list-style-position");
        }
        "flex-direction" => {
            s.flex_column = src.flex_column;
            s.flex_reverse = src.flex_reverse;
        }
        "flex-wrap" => {
            s.flex_wrap = src.flex_wrap;
            s.wrap_reverse = src.wrap_reverse;
        }
        "flex-flow" => {
            s.flex_column = src.flex_column;
            s.flex_reverse = src.flex_reverse;
            s.flex_wrap = src.flex_wrap;
            s.wrap_reverse = src.wrap_reverse;
        }
        "flex" => {
            s.flex_grow = src.flex_grow;
            s.flex_shrink = src.flex_shrink;
            s.flex_basis = src.flex_basis;
        }
        "flex-grow" => s.flex_grow = src.flex_grow,
        "flex-shrink" => s.flex_shrink = src.flex_shrink,
        "flex-basis" => s.flex_basis = src.flex_basis,
        "order" => s.order = src.order,
        "justify-content" => s.justify = src.justify,
        "align-content" => s.align_content = src.align_content,
        "align-items" => s.align_items = src.align_items,
        "align-self" => s.align_self = src.align_self,
        "justify-items" => s.justify_items = src.justify_items,
        "justify-self" => s.justify_self = src.justify_self,
        "place-content" => {
            s.align_content = src.align_content;
            s.justify = src.justify;
        }
        "place-items" => {
            s.align_items = src.align_items;
            s.justify_items = src.justify_items;
        }
        "place-self" => {
            s.align_self = src.align_self;
            s.justify_self = src.justify_self;
        }
        "gap" | "grid-gap" => {
            s.row_gap = src.row_gap;
            s.col_gap = src.col_gap;
            s.row_gap_normal = src.row_gap_normal;
            s.col_gap_normal = src.col_gap_normal;
        }
        "row-gap" | "grid-row-gap" => {
            s.row_gap = src.row_gap;
            s.row_gap_normal = src.row_gap_normal;
        }
        "column-gap" | "grid-column-gap" => {
            s.col_gap = src.col_gap;
            s.col_gap_normal = src.col_gap_normal;
        }
        "grid-template-columns" => s.grid_cols = src.grid_cols.clone(),
        "grid-template-rows" => s.grid_rows = src.grid_rows.clone(),
        "grid-template-areas" => s.grid_areas = src.grid_areas.clone(),
        "grid-template" | "grid" => {
            s.grid_cols = src.grid_cols.clone();
            s.grid_rows = src.grid_rows.clone();
            s.grid_areas = src.grid_areas.clone();
            if name == "grid" {
                ext::copy(s, src, "grid-auto-flow");
            }
        }
        "grid-area" | "grid-column" | "grid-row" | "grid-column-start" | "grid-column-end"
        | "grid-row-start" | "grid-row-end" => {
            let rows = !name.starts_with("grid-column");
            let cols = !name.starts_with("grid-row");
            let mut names = s.grid_names.as_deref().cloned().unwrap_or_default();
            let from = src.grid_names.as_deref().cloned().unwrap_or_default();
            let ends = |i: usize| match i {
                0 => !name.ends_with("-end"),
                _ => !name.ends_with("-start"),
            };
            for (on, to, of, n, nf) in [
                (
                    rows,
                    &mut s.grid_row,
                    src.grid_row,
                    &mut names.row,
                    from.row,
                ),
                (
                    cols,
                    &mut s.grid_col,
                    src.grid_col,
                    &mut names.col,
                    from.col,
                ),
            ] {
                if !on {
                    continue;
                }
                let [n0, n1] = nf;
                if ends(0) {
                    to.start = of.start;
                    n[0] = n0;
                }
                if ends(1) {
                    to.end = of.end;
                    n[1] = n1;
                }
                to.span = of.span;
            }
            s.grid_names = (names != GridNames::default()).then(|| Arc::new(names));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::Color;

    pub(crate) const CTX: StyleContext = StyleContext {
        viewport_w: 1000.0,
        viewport_h: 800.0,
        dark: false,
    };

    fn styles_for(html: &str, css: &str) -> (Document, Styles) {
        let doc = rush_html::parse(html);
        let sheets = vec![parse_stylesheet(css)];
        let st = compute_styles(&doc, &sheets, &CTX);
        (doc, st)
    }

    pub(crate) fn by_id(doc: &Document, id: &str) -> NodeId {
        doc.descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).and_then(|e| e.id()) == Some(id))
            .unwrap()
    }

    /// Podar a busca não muda quem casa: contra a definição, ao pé da letra,
    /// em árvores e seletores sorteados.
    #[test]
    fn pruned_matching_agrees_with_the_definition() {
        fn plain(doc: &Document, sel: &Selector, i: usize, el: NodeId) -> bool {
            if !match_compound(doc, &sel.compounds[i], el) {
                return false;
            }
            if i == 0 {
                return true;
            }
            let ups = std::iter::successors(parent_element(doc, el), |&p| parent_element(doc, p));
            let left = std::iter::successors(doc.prev_element_sibling(el), |&s| {
                doc.prev_element_sibling(s)
            });
            let from: Vec<NodeId> = match sel.combinators[i - 1] {
                Combinator::Child => ups.take(1).collect(),
                Combinator::Descendant => ups.collect(),
                Combinator::NextSibling => left.take(1).collect(),
                Combinator::SubsequentSibling => left.collect(),
            };
            from.into_iter().any(|e| plain(doc, sel, i - 1, e))
        }
        let mut seed = 7u32;
        let mut pick = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        let mut hits = 0;
        for _ in 0..60 {
            let mut html = String::new();
            for _ in 0..40 {
                match pick(5) {
                    0 | 1 => html.push_str(&format!(
                        "<div class={}>",
                        ["a", "b", "c"][pick(3) as usize]
                    )),
                    2 => html.push_str("</div>"),
                    _ => html.push_str(&format!(
                        "<i class={}></i>",
                        ["a", "b", "c"][pick(3) as usize]
                    )),
                }
            }
            let doc = rush_html::parse(&html);
            for _ in 0..60 {
                let mut css = String::from([".a", ".b", ".c"][pick(3) as usize]);
                for _ in 0..=pick(4) {
                    css.push_str([" ", " > ", " + ", " ~ "][pick(4) as usize]);
                    css.push_str([".a", ".b", ".c"][pick(3) as usize]);
                }
                let sel = rush_css::parse_selector(&rush_css::tokenize(&css)).unwrap();
                let last = sel.compounds.len() - 1;
                for el in doc.descendants(NodeId::ROOT) {
                    if doc.element(el).is_some() {
                        let want = plain(&doc, &sel, last, el);
                        assert_eq!(match_from(&doc, &sel, last, el), want, "{css} em {html}");
                        hits += u32::from(want);
                    }
                }
            }
        }
        assert!(hits > 1000, "{hits}");
        // Ao cubo, isto levaria minutos.
        let html = "<li><b></b></li>".repeat(4000);
        let (doc, _) = styles_for(&format!("<ul>{html}</ul>"), ".q ~ li ~ li b { color: red }");
        assert!(doc.len() > 8000);
    }

    /// Variáveis que se multiplicam por dez a cada nível: a declaração é
    /// inválida, sem ocupar a memória toda.
    #[test]
    fn variables_have_a_size_limit() {
        let mut css = String::from("p { color: red; --v0: 1px 1px; ");
        for i in 1..12 {
            let refs = format!("var(--v{}) ", i - 1).repeat(10);
            css.push_str(&format!("--v{i}: {refs}; "));
        }
        css.push_str("margin: var(--v11); padding-left: var(--v1); width: var(--v0) } ");
        css.push_str("p { --w0: 1px; ");
        for i in 1..16 {
            let j = i - 1;
            css.push_str(&format!("--w{i}: var(--w{j}, var(--w{j})) var(--w{j}); "));
        }
        css.push_str("height: var(--w15) }");
        let (doc, st) = styles_for("<p id=p>x</p>", &css);
        assert_eq!(
            st.get(by_id(&doc, "p")).unwrap().color,
            Color::rgb(255, 0, 0)
        );
    }

    #[test]
    fn splitting_the_tree_gives_the_same_styles() {
        let mut html = String::from("<html class=tema><body>");
        for i in 0..12 {
            html += &format!(
                "<section class=s{} style='--n: {i}px'><h2>t</h2><x-a><template shadowrootmode=open>\
                 <style>:host {{ font-size: 1.2em }} b, ::slotted(i) {{ color: red; padding: var(--n) }}\
                 </style><b>x</b><slot></slot><p><slot name=z></slot></p></template>\
                 <i>a<em>b</em></i><u slot=z>c</u></x-a><ul><li>1<li>2<li>3</ul></section>",
                i % 3
            );
        }
        let css = "html { font-size: 18px } .tema section { color: teal; line-height: 1.5 } \
                   .s1 > ul li:nth-child(2n) { margin: var(--n) 1rem; font-size: 120% } \
                   section:has(+ .s2) h2 { width: 50vw } li + li::before { content: '-' } \
                   em { font-size: larger; border-left: 1px solid } u { padding: 1lh }";
        let doc = rush_html::parse(&html);
        let sheets = vec![parse_stylesheet(css)];
        let whole = compute_styles(&doc, &sheets, &CTX);
        let mut styled = 0;
        for grain in [1, 4, 30] {
            split_small_documents(Some(grain));
            let split = compute_styles(&doc, &sheets, &CTX);
            split_small_documents(None);
            for n in 0..doc.len() {
                let n = NodeId(n as u32);
                assert_eq!(split.get(n), whole.get(n), "nó {n:?}, galhos de {grain}");
                styled += whole.get(n).is_some() as usize;
            }
        }
        assert!(styled > 500, "{styled}");
    }

    #[test]
    fn cascade_specificity_and_inheritance() {
        let (doc, st) = styles_for(
            r#"<div id=a class=x><p id=b>t</p><span id=c style="color: blue">s</span></div>"#,
            "div { color: red; font-size: 20px } .x { color: green } p { margin: 1em 0 }",
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(a.color, Color::rgb(0, 128, 0), "classe vence tag");
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.color, a.color, "cor é herdada");
        assert_eq!(b.margin[TOP], Len::Px(20.0), "em usa o tamanho herdado");
        assert_eq!(b.display, Display::Block);
        let c = st.get(by_id(&doc, "c")).unwrap();
        assert_eq!(c.color, Color::rgb(0, 0, 255), "estilo inline vence");
        assert_eq!(c.display, Display::Inline);
    }

    #[test]
    fn important_and_combinators() {
        let (doc, st) = styles_for(
            r#"<ul><li id=one>1</li><li id=two>2</li></ul>"#,
            "ul > li + li { color: red !important } #two { color: blue } li:first-child { font-weight: bold }",
        );
        assert_eq!(
            st.get(by_id(&doc, "two")).unwrap().color,
            Color::rgb(255, 0, 0)
        );
        assert_eq!(st.get(by_id(&doc, "one")).unwrap().font_weight, 700);
    }

    #[test]
    fn math_everywhere() {
        let (doc, st) = styles_for(
            "<div id=a></div><div id=b></div>",
            "div { --n: 3; --l: 4 }
             #a { z-index: calc(10 * -1); order: calc(2 + 1); opacity: calc(1 / 2); flex-grow: calc(-1);
                  font-weight: calc(500 + 9000); line-height: calc(1.5 * 1); scale: calc(1 + .5);
                  width: round(up, 101px, 25px); height: calc(10px * pow(2, 3)); margin: hypot(3px, 4px);
                  padding: calc(sin(30deg) * 10px); aspect-ratio: calc(16 / 9); top: mod(18px, 5px);
                  left: abs(-2em); right: calc(sign(-3px) * 7px); min-width: 50svw; max-height: 50dvh }
             #b { z-index: calc(var(--n) * -1); width: max(100% - 10px, round(33.4%, 5px));
                  transform: rotate(calc(var(--l) * 45deg)); order: max(1, var(--n));
                  grid-row: calc(1 + 1) / span calc(1 + 2); font-size: calc(1em + 4px) }",
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!((a.z_index, a.order, a.opacity), (Some(-10), 3, 0.5));
        assert_eq!((a.flex_grow, a.font_weight), (0.0, 1000));
        assert_eq!(a.line_height, LineHeight::Factor(1.5));
        assert_eq!((a.width, a.height), (Len::Px(125.0), Len::Px(80.0)));
        assert_eq!(a.margin[TOP], Len::Px(5.0));
        assert!((a.padding[TOP].resolve(0.0).unwrap() - 5.0).abs() < 1e-3);
        assert_eq!(a.min_width, Len::Px(CTX.viewport_w / 2.0));
        assert_eq!(a.max_height, Len::Px(CTX.viewport_h / 2.0));
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!((b.z_index, b.order), (Some(-3), 3));
        assert_eq!(b.width.resolve(200.0), Some(190.0));
        assert_eq!(b.width.resolve(10.0), Some(5.0), "33,4% de 10px, de 5 em 5");
        assert_eq!(b.font_size, 20.0);
    }

    #[test]
    fn env_safe_area_is_zero() {
        let (doc, st) = styles_for(
            r#"<p id=a>t</p><p id=b>u</p>"#,
            "#a { margin-bottom: max(12px, env(safe-area-inset-bottom)); padding-top: env(safe-area-inset-top) } #b { margin-top: env(titlebar-area-height, 7px) }",
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_ne!(a.margin[BOTTOM], Len::Px(0.0));
        assert_eq!(a.padding[TOP], Len::Px(0.0));
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.margin[TOP], Len::Px(7.0));
    }

    #[test]
    fn custom_properties() {
        let (doc, st) = styles_for(
            r#"<div id=a><p id=b>x</p></div>"#,
            ":root { --brand: #00ff00; --pad: 4px } #a { --pad: 10px } p { color: var(--brand); padding: var(--pad) var(--nada, 2px) }",
        );
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.color, Color::rgb(0, 255, 0));
        assert_eq!(
            b.padding,
            [Len::Px(10.0), Len::Px(2.0), Len::Px(10.0), Len::Px(2.0)]
        );
    }

    #[test]
    fn tailwind_v4_initial_vars_fall_back() {
        let (doc, st) = styles_for(
            r#"<div id=a></div><div id=b class=blur></div>"#,
            "@layer properties { * { --tw-blur: initial; --tw-sepia: initial } }
             .blur { --tw-blur: blur(var(--blur-sm)) } :root { --blur-sm: 8px }
             div { filter: var(--tw-blur,) var(--tw-sepia,) }",
        );
        assert!(st.get(by_id(&doc, "a")).unwrap().filter.is_none());
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.filter.as_deref(), Some(&[Filter::Blur(8.0)][..]));
    }

    #[test]
    fn cyclic_custom_property_uses_fallback() {
        // Wikipédia (Vector 2022): `.vector-icon` redefine a variável com
        // ela mesma; o ciclo a invalida e `width` usa o fallback (1rem).
        let (doc, st) = styles_for(
            r#"<i id=a class=icon></i><i id=b class=two></i>"#,
            ":root { --font-size-medium: 14px }
             .icon { --font-size-medium: var(--font-size-medium, 1rem);
                     width: calc(var(--font-size-medium, 1rem) + 4px) }
             .two { --p: var(--q); --q: var(--p); width: var(--p, 7px); height: var(--q) }",
        );
        assert_eq!(st.get(by_id(&doc, "a")).unwrap().width, Len::Px(20.0));
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.width, Len::Px(7.0));
        assert_eq!(b.height, Len::Auto);
    }

    #[test]
    fn media_queries_follow_viewport() {
        let (doc, st) = styles_for(
            r#"<p id=a>x</p>"#,
            "p { color: red } @media (max-width: 600px) { p { color: blue } }",
        );
        assert_eq!(
            st.get(by_id(&doc, "a")).unwrap().color,
            Color::rgb(255, 0, 0)
        );
    }

    #[test]
    fn inline_visibility_hidden_is_kept_when_scripts_run() {
        let mut doc =
            rush_html::parse("<body><div id=a style='opacity:0;visibility:hidden'>x</div></body>");
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let a = doc
            .descendants(NodeId::ROOT)
            .find(|n| doc.is_tag(*n, "div"))
            .unwrap();
        // Sem JS, é o começo de uma animação que nunca vem.
        assert!(compute_styles(&doc, &[], &ctx).get(a).unwrap().visible);
        doc.scripted = true;
        let st = compute_styles(&doc, &[], &ctx);
        let s = st.get(a).unwrap();
        assert!(!s.visible && s.opacity == 0.0);
    }

    #[test]
    fn hidden_and_presentational() {
        let (doc, st) = styles_for(
            r##"<table><tr><td id=t bgcolor="#ff0000" align=center>x</td></tr></table><div hidden id=h></div>"##,
            "",
        );
        let t = st.get(by_id(&doc, "t")).unwrap();
        assert_eq!(t.background, Color::rgb(255, 0, 0));
        assert_eq!(t.text_align, TextAlign::BlockCenter);
        assert_eq!(st.get(by_id(&doc, "h")).unwrap().display, Display::None);
    }

    #[test]
    fn adopted_sheets_style_the_shadow_after_its_own() {
        let mut doc = rush_html::parse("<x-a id=h></x-a><p id=p>y</p>");
        let h = by_id(&doc, "h");
        let root = doc.create(NodeData::Document);
        for (tag, text) in [("style", "b { color: red; width: 5px }"), ("b", "x")] {
            let e = doc.create(NodeData::Element(ElementData::new(tag)));
            let t = doc.create(NodeData::Text(text.into()));
            doc.append(e, t);
            doc.append(root, e);
        }
        doc.set_shadow_root(h, root);
        let css = "b { color: blue } p { color: red }";
        doc.set_adopted_css(root, Some(css.into()));
        let st = compute_styles(&doc, &[], &CTX);
        let b = doc.descendants(root).find(|n| doc.is_tag(*n, "b")).unwrap();
        assert_eq!(st.get(b).unwrap().color, Color::rgb(0, 0, 255));
        assert_eq!(st.get(b).unwrap().width, Len::Px(5.0));
        assert_ne!(
            st.get(by_id(&doc, "p")).unwrap().color,
            Color::rgb(255, 0, 0),
            "a folha não sai do shadow root"
        );
    }

    /// `html` com o shadow root `inner` (e a folha `css`) no elemento `#h`.
    fn with_shadow(html: &str, inner: &str, css: &str) -> Document {
        let mut doc = rush_html::parse(html);
        let h = by_id(&doc, "h");
        add_shadow(&mut doc, h, inner, css);
        doc
    }

    fn add_shadow(doc: &mut Document, host: NodeId, inner: &str, css: &str) {
        fn copy(src: &Document, dst: &mut Document, from: NodeId, to: NodeId) {
            for c in src.children(from) {
                let n = dst.create(src.data(c).clone());
                dst.append(to, n);
                copy(src, dst, c, n);
            }
        }
        let src = rush_html::parse(&format!("<body>{inner}</body>"));
        let body = src
            .descendants(NodeId::ROOT)
            .find(|n| src.is_tag(*n, "body"))
            .unwrap();
        let root = doc.create(NodeData::Document);
        copy(&src, doc, body, root);
        doc.set_shadow_root(host, root);
        doc.set_adopted_css(root, Some(css.into()));
    }

    /// Como `by_id`, também dentro dos shadow roots.
    fn deep_id(doc: &Document, id: &str) -> NodeId {
        std::iter::once(NodeId::ROOT)
            .chain(doc.shadows().values().copied())
            .find_map(|r| {
                doc.descendants(r)
                    .find(|n| doc.element(*n).and_then(|e| e.attr("id")) == Some(id))
            })
            .unwrap()
    }

    #[test]
    fn host_rules_style_the_host_and_lose_to_the_page() {
        let doc = with_shadow(
            "<x-a id=h class=k open><p id=p>x</p></x-a><x-a id=o></x-a>",
            "<b id=b><slot></slot></b>",
            ":host { display: flex; color: red; width: 5px; height: 7px !important }
             :host([open]) #b { color: blue }
             :host(.zzz) { display: none }
             :host-context(body) { min-width: 3px }
             x-a, .k { max-width: 9px }",
        );
        let page = parse_stylesheet("x-a { width: 8px; height: 8px }");
        let st = compute_styles(&doc, &[page], &CTX);
        let h = st.get(by_id(&doc, "h")).unwrap();
        assert_eq!(h.display, Display::Flex);
        assert_eq!(h.color, Color::rgb(255, 0, 0));
        assert_eq!(h.width, Len::Px(8.0), "a página vence");
        assert_eq!(h.height, Len::Px(7.0), "menos das !important de dentro");
        assert_eq!(h.min_width, Len::Px(3.0));
        assert_ne!(h.max_width, Len::Px(9.0), "sem :host o host não casa");
        let blue = Color::rgb(0, 0, 255);
        assert_eq!(st.get(deep_id(&doc, "b")).unwrap().color, blue);
        // Herda do slot, não do host.
        assert_eq!(st.get(by_id(&doc, "p")).unwrap().color, blue);
        assert_eq!(
            st.get(by_id(&doc, "o")).unwrap().display,
            Display::Inline,
            "as regras não saem do host delas"
        );
    }

    #[test]
    fn rules_are_indexed_by_their_rarest_class() {
        let mut css = String::new();
        for i in 0..50 {
            css.push_str(&format!(".dir.k{i} {{ width: {i}px }} "));
        }
        let css = [parse_stylesheet(&css)];
        let doc = rush_html::parse(r#"<p id=a class="dir k7">x</p><p id=b class=k7>y</p>"#);
        let env = MediaEnv {
            width: 800.0,
            height: 600.0,
            dark: false,
        };
        let ix = OwnedIndex::build(&doc, &css, &env);
        assert!(!ix.by_class.contains_key("dir"));
        let st = compute_styles(&doc, &css, &CTX);
        assert_eq!(st.get(by_id(&doc, "a")).unwrap().width, Len::Px(7.0));
        assert_eq!(st.get(by_id(&doc, "b")).unwrap().width, Len::Auto);
    }

    #[test]
    fn white_space_longhands_combine() {
        let css = "#a { white-space: pre; text-wrap-mode: wrap }
             #b { white-space-collapse: preserve; text-wrap-mode: nowrap }
             #c { white-space: nowrap; white-space-collapse: collapse }
             #d { white-space-collapse: preserve-breaks }
             #e { white-space: pre; white-space-collapse: collapse; text-wrap: wrap }";
        let (doc, st) = styles_for("<p id=a><p id=b><p id=c><p id=d><p id=e>", css);
        let ws = |id| st.get(by_id(&doc, id)).unwrap().white_space;
        assert_eq!(ws("a"), WhiteSpace::PreWrap);
        assert_eq!(ws("b"), WhiteSpace::Pre);
        assert_eq!(ws("c"), WhiteSpace::NoWrap);
        assert_eq!(ws("d"), WhiteSpace::PreLine);
        assert_eq!(ws("e"), WhiteSpace::Normal);
    }

    #[test]
    fn has_answers_are_shared_within_a_cascade_only() {
        let mut html = String::from("<div id=r>");
        for i in 0..40 {
            html.push_str(&format!("<div id=a{i}><p><i></i></p><p>"));
            if i % 3 == 0 {
                html.push_str("<b class=x></b>");
            }
            html.push_str("</p></div>");
        }
        let mut doc = rush_html::parse(&(html + "</div>"));
        let css = [parse_stylesheet(
            "div:has(.x) { min-width: 3px } p:has(i) { width: 5px } p:has(> .x) { width: 6px }",
        )];
        let has = |st: &Styles, n| st.get(n).unwrap().min_width == Len::Px(3.0);
        let (mut st, mut memo) = compute_styles_memo(&doc, &css, &CTX);
        for i in 0..40 {
            let a = by_id(&doc, &format!("a{i}"));
            assert_eq!(has(&st, a), i % 3 == 0, "a{i}");
            let ps: Vec<_> = doc.element_children(a).collect();
            assert_eq!(st.get(ps[0]).unwrap().width, Len::Px(5.0));
            assert_eq!(st.get(ps[1]).unwrap().width == Len::Px(6.0), i % 3 == 0);
        }
        // Outra cascata não usa as respostas desta.
        let a1 = by_id(&doc, "a1");
        doc.set_attr(a1, "class", "y");
        let i = doc.descendants(a1).find(|n| doc.is_tag(*n, "i")).unwrap();
        doc.set_attr(i, "class", "x");
        let all: Vec<NodeId> = doc.descendants(NodeId::ROOT).collect();
        restyle(&doc, &css, &CTX, &mut st, &mut memo, &all);
        assert!(has(&st, a1));
        assert!(HAS.with(|h| h.borrow().is_none()));
    }

    #[test]
    fn hover_inside_a_component() {
        let doc = with_shadow(
            "<x-a id=h><i id=t>t</i></x-a><i id=o>o</i>",
            "<b id=b><u id=u>u</u></b><slot></slot>",
            "b:hover u { color: red } :host(:hover) { width: 5px }
             ::slotted(i:hover) { height: 5px }",
        );
        let (_, memo) = compute_styles_memo(&doc, &[], &CTX);
        let mut want = [deep_id(&doc, "b"), by_id(&doc, "h"), by_id(&doc, "t")];
        want.sort_unstable();
        assert_eq!(anim::shadow_hover_sensitive(&doc, &memo), want);
        let (mut st, mut memo) = anim::compute_styles_hover_memo(&doc, &[], &CTX, &[]);
        let forced = anim::shadow_hover_affected(&doc, &want);
        assert_eq!(forced, want);
        anim::restyle_hover(&doc, &[], &CTX, &mut st, &mut memo, &want, &forced);
        let u = st.get(deep_id(&doc, "u")).unwrap();
        assert_eq!(u.color, Color::rgb(255, 0, 0));
        assert_eq!(st.get(by_id(&doc, "h")).unwrap().width, Len::Px(5.0));
        assert_eq!(st.get(by_id(&doc, "t")).unwrap().height, Len::Px(5.0));
        assert_ne!(st.get(by_id(&doc, "o")).unwrap().height, Len::Px(5.0));
    }

    #[test]
    fn slotted_rules_and_hidden_slots() {
        let mut doc = with_shadow(
            "<x-a id=h><i id=t slot=t>t</i><i id=m slot=m>m</i>solto</x-a>",
            "<slot name=t></slot><slot name=m hidden></slot><slot id=s></slot>",
            ":host(:not([open])) ::slotted([slot=t]) { display: none }
             ::slotted(i) { width: 4px; height: 4px }
             #s { display: flex }",
        );
        let page = [parse_stylesheet("i { width: 6px }")];
        let (mut st, mut memo) = compute_styles_memo(&doc, &page, &CTX);
        let (t, m) = (by_id(&doc, "t"), by_id(&doc, "m"));
        let none = |st: &Styles, n| st.get(n).unwrap().display == Display::None;
        assert!(none(&st, t) && none(&st, m));
        let shown = |doc: &Document, st: &Styles| {
            let (flat, _) = materialize_pseudos(doc, st).unwrap();
            let h = by_id(&flat, "h");
            let kids: Vec<_> = flat.children(h).map(|n| flat.tag(n)).collect();
            (kids.len(), flat.text_content(h))
        };
        let (kids, text) = shown(&doc, &st);
        assert_eq!(kids, 2, "o slot com display fica; o oculto sai");
        assert!(text.contains("solto") && !text.contains('m'));

        // O atributo do host muda o que o `::slotted()` casa.
        let h = by_id(&doc, "h");
        doc.set_attr(h, "open", "");
        let changed = restyle(&doc, &page, &CTX, &mut st, &mut memo, &[h]);
        assert!(changed.iter().any(|(n, _)| *n == t));
        assert!(!none(&st, t) && none(&st, m));
        assert_eq!(st.get(t).unwrap().width, Len::Px(6.0));
        assert_eq!(st.get(t).unwrap().height, Len::Px(4.0));
    }

    #[test]
    fn a_change_inside_the_shadow_restyles_only_the_component() {
        let mut doc = with_shadow(
            "<x-a id=h><p id=p>x</p></x-a><p id=q>y</p>",
            "<b id=b><slot></slot></b>",
            ".on { color: red }",
        );
        let (mut st, mut memo) = compute_styles_memo(&doc, &[], &CTX);
        let b = deep_id(&doc, "b");
        doc.set_attr(b, "class", "on");
        let changed: Vec<NodeId> = restyle(&doc, &[], &CTX, &mut st, &mut memo, &[b])
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        let p = by_id(&doc, "p");
        let slot = doc.assigned_slot(p).unwrap();
        assert_eq!(changed, [b, slot, p]);
        let full = compute_styles(&doc, &[], &CTX);
        for n in [b, p, by_id(&doc, "q"), by_id(&doc, "h")] {
            assert_eq!(st.get(n), full.get(n));
        }
        assert_eq!(st.get(p).unwrap().color, Color::rgb(255, 0, 0));
    }

    #[test]
    fn a_slot_forwarded_to_another_component() {
        let mut doc = with_shadow(
            "<x-a id=h><i id=t slot=a>t</i></x-a>",
            "<x-b id=n><slot name=a slot=z></slot></x-b>",
            "::slotted(i) { width: 1px; height: 1px }",
        );
        let n = deep_id(&doc, "n");
        add_shadow(
            &mut doc,
            n,
            "<u id=u><slot name=z></slot></u>",
            "::slotted(*) { width: 2px; min-width: 2px } u { color: red }",
        );
        let st = compute_styles(&doc, &[], &CTX);
        let t = st.get(by_id(&doc, "t")).unwrap();
        assert_eq!(t.color, Color::rgb(255, 0, 0));
        assert_eq!((t.width, t.min_width), (Len::Px(1.0), Len::Px(2.0)));
        let (flat, _) = materialize_pseudos(&doc, &st).unwrap();
        let u = by_id(&flat, "u");
        assert_eq!(flat.parent(by_id(&flat, "t")), Some(u));
    }

    #[test]
    fn has_nth_and_form_states() {
        let (doc, st) = styles_for(
            r#"<ul><li id=a class=x>1</li><li id=b>2</li><li id=c class=x>3</li><li id=d class=x>4</li></ul>
               <div id=card><img></div><div id=plain><p>x</p></div>
               <input id=i type=checkbox checked><input id=j disabled placeholder=p>"#,
            "li:nth-child(2 of .x) { color: red }
             li:nth-last-child(1) { font-size: 30px }
             li:nth-of-type(2) { font-weight: 700 }
             div:has(> img) { color: blue }
             input:checked { width: 20px }
             input:disabled:placeholder-shown { height: 20px }
             input:enabled { color: green }",
        );
        let get = |id: &str| st.get(by_id(&doc, id)).unwrap();
        assert_eq!(get("c").color, Color::rgb(255, 0, 0), "segundo .x");
        assert_ne!(get("b").color, Color::rgb(255, 0, 0));
        assert_eq!(get("d").font_size, 30.0);
        assert_eq!(get("b").font_weight, 700);
        assert_eq!(get("card").color, Color::rgb(0, 0, 255));
        assert_ne!(get("plain").color, Color::rgb(0, 0, 255));
        assert_eq!(get("i").width, Len::Px(20.0));
        assert_eq!(get("i").color, Color::rgb(0, 128, 0));
        assert_eq!(get("j").height, Len::Px(20.0));
    }

    #[test]
    fn focus_visible_follows_set_focus() {
        let doc = rush_html::parse("<button id=b>x</button><input id=t>");
        let sheets = vec![parse_stylesheet(
            "button:focus { color: red } button:focus-visible { width: 9px }
             input:focus-visible { height: 7px } body:focus-within { margin: 3px }",
        )];
        let (b, t) = (by_id(&doc, "b"), by_id(&doc, "t"));
        set_focus(Some(b), false);
        let st = compute_styles(&doc, &sheets, &CTX);
        assert_eq!(st.get(b).unwrap().color, Color::rgb(255, 0, 0));
        assert_eq!(st.get(b).unwrap().width, Len::Auto, "clique: sem anel");
        set_focus(Some(t), false);
        let st = compute_styles(&doc, &sheets, &CTX);
        assert_eq!(
            st.get(t).unwrap().height,
            Len::Px(7.0),
            "campo de texto: sempre visível"
        );
        let body = doc.body().unwrap();
        assert_eq!(st.get(body).unwrap().margin[TOP], Len::Px(3.0));
        set_focus(None, false);
    }

    #[test]
    fn pseudo_elements_cascade_and_materialize() {
        let (doc, st) = styles_for(
            r#"<ol><li id=a class=q title="T">x</li><li id=b class=q>y</li></ol><input id=i placeholder=p>"#,
            r#"ol { counter-reset: n }
             li { counter-increment: n }
             ::before, ::after { --tw-content: "" }
             .q::before { content: counter(n) ". " attr(title); color: red }
             .q::after { content: var(--tw-content); display: block }
             li::marker { color: blue }
             input::placeholder { color: green }
             p::before { color: red }"#,
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        let before = a.pseudo(PseudoElement::Before).unwrap();
        assert_eq!(before.color, Color::rgb(255, 0, 0));
        assert!(
            a.pseudo(PseudoElement::After).is_some(),
            "content vazio gera caixa"
        );
        assert_eq!(
            a.pseudo(PseudoElement::Marker).unwrap().color,
            Color::rgb(0, 0, 255)
        );
        let i = st.get(by_id(&doc, "i")).unwrap();
        assert_eq!(
            i.pseudo(PseudoElement::Placeholder).unwrap().color,
            Color::rgb(0, 128, 0)
        );
        assert_ne!(
            a.color,
            Color::rgb(255, 0, 0),
            "o ::before não vaza no dono"
        );
        let (gen, gst) = materialize_pseudos(&doc, &st).unwrap();
        let texts: Vec<String> = gen
            .descendants(NodeId::ROOT)
            .filter(|&n| gen.tag(n) == Some(PSEUDO_TAG))
            .map(|n| gen.text_content(n))
            .collect();
        assert_eq!(texts, ["1. T", "", "2. ", ""]);
        let first = gen.first_child(by_id(&doc, "a")).unwrap();
        assert_eq!(gst.get(first).unwrap().color, Color::rgb(255, 0, 0));
        // Sem pseudo-elementos gerados, nada é copiado.
        let (doc2, st2) = styles_for("<p>x</p>", "p::before { color: red }");
        assert!(materialize_pseudos(&doc2, &st2).is_none());
    }

    #[test]
    fn css_wide_keywords_reset_any_property() {
        let (doc, st) = styles_for(
            "<div id=p><p id=a>x</p><button id=b>y</button><i id=c>z</i></div>",
            "#p{color:#f00;height:40px;text-align:right}\
             p{margin:5px;padding:3px} #a{margin-top:unset;padding-inline-start:initial;height:inherit;color:unset}\
             #b{border:2px solid;min-width:9px;background-color:#00f} #b{all:unset}\
             #c{color:initial;border-bottom:1px solid;border-bottom-width:unset}",
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(a.margin[TOP], Len::Px(0.0));
        assert_eq!(a.margin[LEFT], Len::Px(5.0));
        assert_eq!(
            (a.padding[LEFT], a.padding[RIGHT]),
            (Len::Px(0.0), Len::Px(3.0))
        );
        assert_eq!(a.height, Len::Px(40.0));
        assert_eq!(
            a.color,
            Color::rgb(255, 0, 0),
            "unset herda o que é herdado"
        );
        let b = st.get(by_id(&doc, "b")).unwrap();
        assert_eq!(b.display, Display::Inline);
        assert_eq!((b.has_border(), b.min_width), (false, Len::Auto));
        assert!(b.background.is_transparent());
        assert_eq!(b.color, Color::rgb(255, 0, 0));
        assert_eq!(b.text_align, TextAlign::Right);
        assert_eq!(st.get(by_id(&doc, "c")).unwrap().color, Color::BLACK);
    }

    /// Valores conferidos no Chromium.
    #[test]
    fn all_covers_only_what_comes_before_it() {
        let (doc, st) = styles_for(
            "<h3 id=a>x</h3><p id=b>x</p><div id=c>x</div><div id=d>x</div><button id=e>x</button>",
            "#a{all:unset !important;color:#e46600 !important;font-weight:700 !important}\
             #a{color:red} #b{display:inline;margin:5px} #b{all:revert;color:#010203}\
             #c{display:inline} #c{display:revert} #d{direction:rtl;color:red} #d{all:initial;width:9px}\
             #e{display:inline}",
        );
        let get = |id| st.get(by_id(&doc, id)).unwrap();
        let a = get("a");
        assert_eq!(
            (a.color, a.font_weight, a.display),
            (Color::rgb(0xe4, 0x66, 0), 700, Display::Inline)
        );
        let b = get("b");
        assert_eq!(
            (b.display, b.margin[TOP], b.color),
            (Display::Block, Len::Px(16.0), Color::rgb(1, 2, 3))
        );
        assert_eq!(get("c").display, Display::Block);
        let d = get("d");
        assert_eq!(
            (d.display, d.inh().rtl, d.width, d.color),
            (Display::Inline, true, Len::Px(9.0), Color::BLACK)
        );
        assert_eq!(get("e").display, Display::InlineBlock);
    }

    #[test]
    fn closed_details_and_legacy_table_attributes() {
        let (doc, st) = styles_for(
            "<details><summary id=s>a</summary><p id=p>b</p></details>\
             <table cellpadding=7 cellspacing=0><tr><td id=t valign=top>x</td></tr></table>",
            "",
        );
        let get = |id| st.get(by_id(&doc, id)).unwrap();
        assert_eq!(get("p").display, Display::None);
        assert_eq!(get("s").display, Display::ListItem);
        assert_eq!(get("s").list_style, ListStyle::DisclosureClosed);
        assert!(get("s").inh().list_inside);
        assert_eq!(get("t").padding[LEFT], Len::Px(7.0));
        assert_eq!(get("t").valign, VAlign::Top);
        assert_eq!(get("t").inh().border_spacing, [0.0; 2]);
    }

    #[test]
    fn list_style_shorthand_sets_the_three_parts() {
        let (doc, st) = styles_for(
            "<ul><li id=a>x</li><li id=b>x</li><li id=c>x</li></ul>",
            "li { list-style: square inside url(\"m.png\") } #b { list-style: none } \
             #c { list-style: outside }",
        );
        let get = |id| {
            let s = st.get(by_id(&doc, id)).unwrap();
            let i = s.inh();
            (s.list_style, i.list_inside, i.list_style_image.is_some())
        };
        assert_eq!(get("a"), (ListStyle::Square, true, true));
        assert_eq!(get("b"), (ListStyle::None, false, false));
        assert_eq!(get("c"), (ListStyle::Disc, false, false));
    }

    #[test]
    fn property_initial_values_and_no_inheritance() {
        let (doc, st) = styles_for(
            r#"<div id=p class=t><span id=c class=u>x</span></div><b id=d>y</b>"#,
            r#"@property --gap { syntax: "<length>"; inherits: false; initial-value: 4px }
             @property --size { syntax: "<length>"; inherits: true; initial-value: 7px }
             .t { --gap: 10px; margin-left: var(--gap) }
             .u { margin-left: var(--gap); margin-top: var(--size) }
             b { margin-left: var(--gap) }"#,
        );
        let get = |id: &str| st.get(by_id(&doc, id)).unwrap();
        assert_eq!(get("p").margin[LEFT], Len::Px(10.0));
        assert_eq!(get("c").margin[LEFT], Len::Px(4.0), "inherits: false");
        assert_eq!(get("c").margin[TOP], Len::Px(7.0), "valor inicial");
        assert_eq!(get("d").margin[LEFT], Len::Px(4.0));
    }

    #[test]
    fn supports_rules() {
        let css = "@supports (color: color-mix(in lab, red, red)) { #a { color: red } }
             @supports ((-webkit-hyphens: none)) or (-moz-orient: inline) { #a { width: 1px } }
             @supports not (margin-trim: inline) { #a { height: 2px } }
             @supports selector(:has(a)) { #a { font-size: 30px } }";
        let (doc, st) = styles_for(r#"<p id=a>x</p>"#, css);
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(a.color, Color::rgb(255, 0, 0));
        assert_eq!(a.width, Len::Auto, "propriedades de outros motores: falso");
        assert_eq!(a.height, Len::Px(2.0));
        assert_eq!(a.font_size, 30.0);
    }

    #[test]
    fn rare_properties_and_background_lists() {
        let (doc, st) = styles_for(
            r#"<p id=a>x</p>"#,
            "#a { background: linear-gradient(red, blue) top left / 10px 20px no-repeat, url(x.png) center / cover;
                  -webkit-background-clip: text; outline: 2px dashed red; outline-offset: 3px;
                  accent-color: #00f; appearance: none; scroll-snap-type: x mandatory }",
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        let l = a.bg_lists().unwrap();
        assert_eq!(l.sizes[0], BgSize::Explicit(Len::Px(10.0), Len::Px(20.0)));
        assert_eq!(l.sizes[1], BgSize::Cover);
        assert_eq!(l.repeats[0], [false, false]);
        assert!(a.bg_clip_text());
        let o = a.ext().outline;
        assert!(o.visible && o.line == rush_gfx::Line::Dashed && o.width == 2.0 && o.offset == 3.0);
        assert_eq!(a.inh().accent_color, Some(Color::rgb(0, 0, 255)));
        assert!(a.ext().appearance_none);
        assert_eq!(a.ext().scroll.snap_axes, [true, false]);
        assert_eq!(format_counter(14, ListStyle::UpperRoman), "XIV");
        assert_eq!(format_counter(28, ListStyle::LowerAlpha), "ab");
    }

    #[test]
    fn font_relative_line_and_container_units() {
        let css = "html { font-size: 20px; line-height: 2 }
             #a { font-size: 10px; line-height: 15px; width: 4ch; height: 2ex; margin-left: 2lh;
                  margin-right: 1rlh; padding-left: 1cap; padding-right: 1ic }
             .box { container-type: inline-size }
             #b { width: 50cqw; height: 10cqh }";
        let (doc, st) = styles_for(r#"<p id=a>x</p><div class=box><p id=b>y</p></div>"#, css);
        let a = st.get(by_id(&doc, "a")).unwrap();
        let fb = FontUnits::FALLBACK;
        // Fonte sem medida: valores de reserva, e ela fica anotada.
        assert_eq!(a.width, Len::Px(4.0 * 10.0 * fb.ch));
        assert_eq!(a.height, Len::Px(2.0 * 10.0 * fb.ex));
        assert_eq!(
            a.margin[LEFT],
            Len::Px(30.0),
            "lh: altura de linha do elemento"
        );
        assert_eq!(a.margin[RIGHT], Len::Px(40.0), "rlh: da raiz");
        assert!(has_missing_fonts());
        // Com a fonte medida, a cascata seguinte usa as proporções reais.
        let font = a.font();
        set_font_units(
            &font,
            FontUnits {
                ch: 0.6,
                ex: 0.55,
                cap: 0.75,
                ic: 1.0,
            },
        );
        let (doc, st) = styles_for(r#"<p id=a>x</p><div class=box><p id=b>y</p></div>"#, css);
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(a.width, Len::Px(24.0));
        assert_eq!(a.height, Len::Px(11.0));
        assert_eq!(a.padding[LEFT], Len::Px(7.5));
        assert_eq!(a.padding[RIGHT], Len::Px(10.0));
        // `cq*` sem contêiner medido: a janela.
        let b = by_id(&doc, "b");
        assert_eq!(st.get(b).unwrap().width, Len::Px(500.0));
    }

    #[test]
    fn user_sheet_important_beats_author_important() {
        let doc = rush_html::parse("<p id=a>x</p><p id=b>y</p>");
        let author = parse_stylesheet("#a { display: block !important; color: red }");
        let mut user = parse_stylesheet("p { display: none !important; color: blue }");
        user.user = true;
        // A ordem na lista não importa: a origem decide.
        for sheets in [vec![user.clone(), author.clone()], vec![author, user]] {
            let st = compute_styles(&doc, &sheets, &CTX);
            assert_eq!(st.get(by_id(&doc, "a")).unwrap().display, Display::None);
            // Sem `!important`, a do autor vence a do usuário.
            let a = st.get(by_id(&doc, "a")).unwrap();
            assert_eq!(a.color, rush_gfx::Color::rgb(255, 0, 0));
        }
    }

    #[test]
    fn minimum_font_size_lifts_tiny_text() {
        // Mínimo baixo (3 px) para não mexer nos outros testes em paralelo.
        let css = "#a { font-size: 2px } #b { font-size: 0 } #c { font-size: 20px }";
        set_minimum_font_size(3.0);
        let (doc, st) = styles_for(r#"<p id=a>x</p><p id=b>y</p><p id=c>z</p>"#, css);
        set_minimum_font_size(0.0);
        assert_eq!(st.get(by_id(&doc, "a")).unwrap().font_size, 3.0);
        assert_eq!(st.get(by_id(&doc, "b")).unwrap().font_size, 0.0);
        assert_eq!(st.get(by_id(&doc, "c")).unwrap().font_size, 20.0);
        let (doc, st) = styles_for(r#"<p id=a>x</p>"#, css);
        assert_eq!(st.get(by_id(&doc, "a")).unwrap().font_size, 2.0);
    }

    fn color_of(html: &str, css: &str, id: &str) -> Color {
        let doc = rush_html::parse(html);
        let st = compute_styles(&doc, &[parse_stylesheet(css)], &CTX);
        st.get(by_id(&doc, id)).unwrap().color
    }

    #[test]
    fn font_shorthand_beats_earlier_longhands() {
        let doc = rush_html::parse("<h1 id=a>x</h1>");
        let css = parse_stylesheet("h1{line-height:9;font:500 20px/2em serif}");
        let st = compute_styles(&doc, &[css], &CTX);
        let s = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!((s.font_size, s.font().weight), (20.0, 500));
        assert_eq!(s.line_height_px(), 40.0);
    }

    #[test]
    fn layers_keep_their_order_between_sheets() {
        let doc = rush_html::parse("<p id=a>x</p>");
        let sheets = [
            parse_stylesheet("@layer base, comp;"),
            parse_stylesheet("@layer comp{p{color:#0f0}}"),
            parse_stylesheet("@layer base{#a{color:#f00}}"),
        ];
        let st = compute_styles(&doc, &sheets, &CTX);
        assert_eq!(
            st.get(by_id(&doc, "a")).unwrap().color,
            Color::rgb(0, 255, 0)
        );
    }

    #[test]
    fn calc_divides_and_multiplies_by_groups() {
        let doc = rush_html::parse("<p id=a>x</p>");
        let css = "p{--v:(0.9 * 16);--p:(1rem / var(--v));width:calc(36 * var(--p));\
                   height:calc((1 + 1) * min(10px, 50%));margin-top:calc(50% * (1 / 2))}";
        let st = compute_styles(&doc, &[parse_stylesheet(css)], &CTX);
        let s = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(s.width, Len::Px(40.0));
        assert_ne!(s.height, Len::Auto);
        assert_eq!(s.margin[0], Len::Pct(25.0));
    }

    #[test]
    fn invalid_variable_uses_the_fallback() {
        let css = "p{--ok:#0f0;--md:var(--nada);--lg:var(--nada);\
                   color:var(--lg,var(--md,var(--ok)))}";
        assert_eq!(color_of("<p id=a>x</p>", css, "a"), Color::rgb(0, 255, 0));
    }

    #[test]
    fn the_browser_sheet_passes_its_own_table() {
        let css = include_str!("ua.css");
        let mut bare = String::new();
        for (i, part) in css.split("/*").enumerate() {
            bare.push_str(match i {
                0 => part,
                _ => part.split_once("*/").map_or("", |p| p.1),
            });
        }
        let mut seen = 0;
        // O miolo de cada regra, também das que estão dentro de um `@media`.
        for block in bare.split('}') {
            let body = block.rsplit_once('{').map_or("", |b| b.1);
            for (name, value) in body.split(';').filter_map(|d| d.split_once(':')) {
                let value = value.replace("!important", "");
                assert!(
                    rush_css::accepts(name.trim(), &value, false),
                    "{name}: {value}"
                );
                seen += 1;
            }
        }
        assert!(seen > 200, "{seen}");
    }

    #[test]
    fn invalid_after_var_means_unset() {
        let (doc, st) = styles_for(
            "<!DOCTYPE html><div id=p><p id=a>x</p></div>",
            "#p { color: lime } p { color: red; width: 5px }
             #a { --n: 10; color: var(--n); width: var(--n); height: calc(var(--n) * 1px) }",
        );
        let a = st.get(by_id(&doc, "a")).unwrap();
        assert_eq!(a.color, Color::rgb(0, 255, 0), "herdada: a do pai");
        assert_eq!(a.width, Len::Auto);
        assert_eq!(a.height, Len::Px(10.0));
    }

    #[test]
    fn lengths_need_units_outside_quirks_mode() {
        let size = |html: &str| {
            let doc = rush_html::parse(html);
            let css = "p{font-size:20px} p{font-size:9;width:50}";
            let st = compute_styles(&doc, &[parse_stylesheet(css)], &CTX);
            let p = by_id(&doc, "a");
            (st.get(p).unwrap().font_size, st.get(p).unwrap().width)
        };
        assert_eq!(size("<!DOCTYPE html><p id=a>x</p>"), (20.0, Len::Auto));
        assert_eq!(size("<p id=a>x</p>"), (9.0, Len::Px(50.0)));
    }

    #[test]
    fn font_shorthand_takes_any_weight_and_zero_size() {
        let doc = rush_html::parse("<!DOCTYPE html><p>x</p><i>y</i>");
        let css = parse_stylesheet("p{font:420 14px/20px a} i{font:0/0 a}");
        let st = compute_styles(&doc, &[css], &CTX);
        let get = |t: &str| {
            let n = doc.descendants(NodeId::ROOT).find(|&n| doc.is_tag(n, t));
            let s = st.get(n.unwrap()).unwrap();
            (s.font_weight, s.font_size)
        };
        assert_eq!(get("p"), (420, 14.0));
        assert_eq!(get("i"), (400, 0.0));
    }

    #[test]
    fn webkit_scrollbar_can_be_hidden() {
        let bar = |css: &str| {
            let doc = rush_html::parse("<div id=a>x</div>");
            let css = format!("div{{overflow:auto}}{css}");
            let st = compute_styles(&doc, &[parse_stylesheet(&css)], &CTX);
            let d = by_id(&doc, "a");
            st.get(d).unwrap().ext().scroll.scrollbar_width
        };
        assert_eq!(bar("div::-webkit-scrollbar{display:none}"), 2);
        assert_eq!(bar("::-webkit-scrollbar{width:0;height:0}"), 2);
        assert_eq!(bar("::-webkit-scrollbar{width:8px}"), 0);
        // A propriedade padrão vence.
        assert_eq!(
            bar("::-webkit-scrollbar{width:0} div{scrollbar-width:thin}"),
            1
        );
    }

    #[test]
    fn scope_rule_limits_where_it_applies() {
        let html = "<div class=card id=c><p id=a>x</p><div class=slot id=s><p id=b>y</p></div></div><p id=o>z</p>";
        let css =
            "p,div{color:#000} @scope (.card) to (.slot){ p{color:#f00} :scope{color:#00f} } \
                   @scope (.card){ > .slot{color:#0f0} }";
        assert_eq!(color_of(html, css, "a"), Color::rgb(255, 0, 0));
        assert_eq!(
            color_of(html, css, "b"),
            Color::rgb(0, 0, 0),
            "além do limite"
        );
        assert_eq!(color_of(html, css, "o"), Color::rgb(0, 0, 0), "fora");
        assert_eq!(color_of(html, css, "c"), Color::rgb(0, 0, 255));
        assert_eq!(color_of(html, css, "s"), Color::rgb(0, 255, 0));
        // Raiz que também casa o limite, e escopos aninhados.
        let css =
            "p{color:#000} @scope ([m=dark]) to ([m]){@scope ([k=hi]) to ([k]){p{color:#f00}}}";
        let html = "<div m=dark><div k=hi><p id=a>x</p><div m=light><p id=b>y</p></div></div><p id=o>z</p></div>";
        assert_eq!(color_of(html, css, "a"), Color::rgb(255, 0, 0));
        assert_eq!(color_of(html, css, "b"), Color::rgb(0, 0, 0));
        assert_eq!(color_of(html, css, "o"), Color::rgb(0, 0, 0));
        let css =
            "@supports not at-rule(@scope){p{color:#f00}} @supports at-rule(@scope){p{color:#0f0}}";
        assert_eq!(color_of("<p id=a>", css, "a"), Color::rgb(0, 255, 0));
    }

    #[test]
    fn color_scheme_picks_the_system_colors() {
        let bg = |html: &str, css: &str, dark: bool| {
            let doc = rush_html::parse(html);
            let ctx = StyleContext {
                viewport_w: 800.0,
                viewport_h: 600.0,
                dark,
            };
            let st = compute_styles(&doc, &[parse_stylesheet(css)], &ctx);
            let n = doc.descendants(NodeId::ROOT).find(|&n| doc.is_tag(n, "i"));
            st.get(n.unwrap()).unwrap().background
        };
        let (white, black) = (Color::WHITE, Color::hex(0x121212));
        let i = "<i>x</i>";
        let of = |scheme: &str, dark: bool| {
            bg(
                i,
                &format!("html {{ {scheme} }} i {{ background: canvas }}"),
                dark,
            )
        };
        assert_eq!(of("", true), white, "a página não aceita o escuro");
        assert_eq!(of("color-scheme: dark", false), black);
        assert_eq!(of("color-scheme: light dark", false), white);
        assert_eq!(of("color-scheme: light dark", true), black);
        assert_eq!(of("color-scheme: only light", true), white);
        let meta = "<head><meta name=color-scheme content='dark light'></head><i>x</i>";
        let css = "i { background: light-dark(red, lime) }";
        assert_eq!(bg(meta, css, true), Color::hex(0x00ff00));
        assert_eq!(bg(meta, css, false), Color::hex(0xff0000));
        // Vale a partir do elemento, mesmo declarado depois da cor.
        let nested = "html { color-scheme: dark } i { background: canvas; color-scheme: light }";
        assert_eq!(bg(i, nested, true), white);
        // `initial` e `inherit` também.
        let back = "html { color-scheme: dark } i { background: canvas; color-scheme: initial }";
        assert_eq!(bg(i, back, true), white);
    }

    #[test]
    fn current_color_invalid_vars_and_svg_vars() {
        // `color: currentcolor` é a herdada, não a da folha do navegador.
        let html = "<div style='color:#fff'><a href=x id=a>x</a></div>";
        assert_eq!(color_of(html, "a{color:currentColor}", "a"), Color::WHITE);
        // Variável inexistente: `unset`, não a declaração anterior.
        let css = "div{color:#0f0} p{color:#f00} p{color:var(--nada)}";
        assert_eq!(
            color_of("<div><p id=a>x</p></div>", css, "a"),
            Color::rgb(0, 255, 0)
        );
        let doc = rush_html::parse("<svg id=s fill='var(--f)' style='--f:#0f0'></svg>");
        let st = compute_styles(&doc, &[], &CTX);
        let s = st.get(by_id(&doc, "s")).unwrap();
        assert_eq!(&*s.ext().svg[0].0, "fill");
        // `currentcolor` vê a cor declarada depois.
        let doc = rush_html::parse("<p id=s style='background-color:currentcolor;color:#0f0'></p>");
        let st = compute_styles(&doc, &[], &CTX);
        let s = st.get(by_id(&doc, "s")).unwrap();
        assert_eq!(s.background, Color::rgb(0, 255, 0));
    }

    #[test]
    fn shadow_dom_scoped_styles_and_slot() {
        let mut doc = rush_html::parse(
            r#"<div id="host"><span slot="title" id="lt">Hi</span><p id="ld">Body</p></div><p id="outer">Out</p>"#,
        );
        let host = by_id(&doc, "host");
        let frag = doc.create(rush_dom::NodeData::Document);
        let sh_doc = rush_html::parse(
            r#"<style>p { color: red } .box { color: blue }</style><div class="box" id="sbox"><slot name="title"></slot><slot></slot><slot name="missing"><b id="fb">FB</b></slot></div>"#,
        );
        // Import shadow fragment children into `doc` under `frag`.
        fn clone_into(src: &Document, dst: &mut Document, s_node: NodeId, d_parent: NodeId) {
            for c in src.children(s_node) {
                let new_c = match src.data(c) {
                    rush_dom::NodeData::Element(e) => {
                        let id = dst.create(rush_dom::NodeData::Element(e.clone()));
                        dst.append(d_parent, id);
                        id
                    }
                    rush_dom::NodeData::Text(t) => {
                        let id = dst.create(rush_dom::NodeData::Text(t.clone()));
                        dst.append(d_parent, id);
                        id
                    }
                    _ => continue,
                };
                clone_into(src, dst, c, new_c);
            }
        }
        clone_into(&sh_doc, &mut doc, NodeId::ROOT, frag);
        doc.set_shadow_root(host, frag);

        let st = compute_styles(&doc, &[parse_stylesheet("p { color: green }")], &CTX);
        assert_eq!(
            st.get(by_id(&doc, "outer")).unwrap().color,
            Color::rgb(0, 128, 0),
            "shadow <style> must not leak to outer document"
        );
        assert_eq!(
            st.get(by_id(&doc, "ld")).unwrap().color,
            Color::rgb(0, 128, 0)
        );
        let sbox = doc
            .descendants(frag)
            .find(|&n| doc.element(n).and_then(|e| e.attr("id")) == Some("sbox"))
            .unwrap();
        assert_eq!(
            st.get(sbox).unwrap().color,
            Color::rgb(0, 0, 255),
            "shadow <style> applies inside shadow root"
        );

        let (gen, _gst) = materialize_pseudos(&doc, &st).unwrap();
        let kids: Vec<&str> = gen
            .children(sbox)
            .filter_map(|n| gen.element(n).and_then(|e| e.attr("id")))
            .collect();
        assert_eq!(kids, ["lt", "ld", "fb"]);
    }
}
