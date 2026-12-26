//! Conjuntos de invalidação: até onde uma mudança de atributo pode mudar
//! quais seletores casam.
//!
//! A troca de uma classe num elemento muda o estilo dele; só muda o de
//! outros elementos se a classe aparece num composto que não é o sujeito do
//! seletor (`.group:hover .x`, `.dark *`, `.a ~ .b`) ou dentro de `:has()`.
//! Com Tailwind quase nenhuma classe é assim (`group`, `peer`, `dark`): um
//! carrossel React trocando `opacity-0` por `opacity-100` num slide só
//! precisa recalcular o slide, não o slide, os descendentes, os irmãos
//! seguintes e os descendentes deles (milhares de nós por troca).
//!
//! Como o Chrome (`RuleFeatureSet`), o índice junta as "características"
//! (classes, ids e nomes de atributo) dos compostos que não são o sujeito,
//! separadas pelo combinador à direita do composto: descendente/filho →
//! subárvore; irmãos → irmãos seguintes (e as subárvores deles); dentro de
//! `:has()` → os ancestrais e irmãos anteriores que viraram
//! ([`Invalidation::flips`]). Pseudo-classes que leem atributos (`:checked`, `:disabled`...)
//! contam como os atributos que leem.

use std::cell::RefCell;

use std::sync::Arc;

use rush_css::{Combinator, Compound, Pseudo, Selector, StyleRule, Stylesheet};
use rush_dom::{AttrChange, Document, NodeId};

use crate::fx::{FxMap, FxSet};
use crate::Bucket;

/// Alcance de uma mudança, do menor para o maior.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Só o elemento (os filhos herdam se o estilo dele mudar).
    Node,
    /// O elemento e os descendentes.
    Subtree,
    /// Também os irmãos seguintes e as subárvores deles.
    Siblings,
}

/// Mudança do documento que pode virar um `:has()` ([`Invalidation::flips`]).
#[derive(Clone, Debug)]
pub enum Touch {
    /// Atributo (`None`: não se sabe qual).
    Attr(NodeId, Option<Box<AttrChange>>),
    /// A lista de filhos ou o texto.
    Children(NodeId),
    /// Elemento inserido ou refeito.
    Subtree(NodeId),
}

/// Composto com `:has()` fora do sujeito.
#[derive(Clone, Debug, PartialEq)]
struct DeepHas {
    compound: Compound,
    rel: HasRel,
    /// Quem o seletor alcança a partir do composto.
    pos: Pos,
    /// Ver [`reads_outside`].
    outside: bool,
}

/// O que o resultado de um composto consulta fora do documento: o foco, quem
/// está em `:hover` e quem está em `:active` ou forçado.
#[derive(Clone, Debug, Default, PartialEq)]
struct Outside {
    focus: Option<NodeId>,
    hover: Vec<NodeId>,
    pressed: crate::state::Snapshot,
}

impl Outside {
    fn now() -> Self {
        Outside {
            focus: crate::focused(),
            hover: crate::anim::hover_state().0,
            pressed: crate::state::snapshot(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct Known {
    map: FxMap<NodeId, Vec<(u32, bool)>>,
    /// Com que estado de fora as respostas foram dadas.
    outside: Outside,
}

/// O composto consulta o foco ou o ponteiro ([`Outside`])?
fn reads_outside(c: &Compound) -> bool {
    let sel = |s: &Selector| s.compounds.iter().any(reads_outside);
    c.pseudos.iter().any(|p| match p {
        Pseudo::Hover
        | Pseudo::Active
        | Pseudo::Focus
        | Pseudo::FocusVisible
        | Pseudo::FocusWithin => true,
        Pseudo::Is(l) | Pseudo::Not(l) => l.iter().any(reads_outside),
        Pseudo::Matches(l) | Pseudo::Where(l) | Pseudo::NotMatches(l) => l.iter().any(sel),
        Pseudo::Nth(n) => n.of.iter().any(sel),
        Pseudo::Has(l) => l.iter().any(|(_, s)| sel(s)),
        _ => false,
    })
}

#[derive(Clone, Debug, Default)]
struct Features {
    classes: FxMap<Box<str>, Reach>,
    ids: FxMap<Box<str>, Reach>,
    /// Nomes de atributo (minúsculas).
    attrs: FxMap<Box<str>, Reach>,
}

/// O que uma característica alcança, separado pelas classes e ids que os
/// seletores também exigem: `.client-js .skin-minerva a` não muda ninguém
/// numa página sem `.skin-minerva`, por mais links que ela tenha.
#[derive(Clone, Debug, Default)]
struct Reach(FxMap<Arc<Names>, Targets>);

/// Classes e ids, em ordem.
pub(crate) type Names = Vec<Box<str>>;

impl Reach {
    fn add(&mut self, needs: &Arc<Names>, to: &Targets) {
        match self.0.get_mut(needs) {
            Some(t) => t.merge(to),
            None => drop(self.0.insert(needs.clone(), to.clone())),
        }
    }
}

/// As classes e os ids que aparecem no documento, ou que as mudanças em
/// curso tiraram dele. Só se percorre o documento quando alguém pergunta.
#[derive(Debug, Default)]
pub struct Present {
    changed: FxSet<Box<str>>,
    doc: std::cell::OnceCell<FxSet<Box<str>>>,
}

impl Present {
    pub fn new<'a>(changes: impl Iterator<Item = &'a AttrChange>) -> Present {
        Present {
            changed: changes.flat_map(|c| c.tokens.iter().cloned()).collect(),
            ..Present::default()
        }
    }

    pub(crate) fn has(&self, doc: &Document, name: &str) -> bool {
        let names = self.doc.get_or_init(|| {
            let mut out = FxSet::default();
            for e in doc.deep_nodes().into_iter().filter_map(|n| doc.element(n)) {
                let class = e.attr("class").unwrap_or("").split_ascii_whitespace();
                for k in class.chain(e.id()) {
                    if !out.contains(k) {
                        out.insert(k.into());
                    }
                }
            }
            out
        });
        names.contains(name) || self.changed.contains(name)
    }
}

/// Quem uma característica alcança: os sujeitos dos seletores em que ela
/// aparece. `.client-js .x` só muda quem tem a classe `x`, mesmo com
/// `client-js` no `<html>` de um documento de 20 mil elementos.
#[derive(Clone, Debug, Default)]
pub struct Targets {
    /// Algum sujeito sem nada que o distinga (`.dark *`): qualquer um.
    all: bool,
    /// A raiz do documento (`:root`).
    root: bool,
    /// Quem tem o atributo.
    attrs: FxSet<Box<str>>,
    classes: FxSet<Box<str>>,
    ids: FxSet<Box<str>>,
    tags: FxSet<Box<str>>,
}

impl Targets {
    pub(crate) fn any() -> Targets {
        Targets {
            all: true,
            ..Targets::default()
        }
    }

    /// Os elementos que podem casar o composto `c`, pela parte mais rara (a
    /// mesma do índice de regras).
    pub(crate) fn of(c: &Compound) -> Targets {
        let mut out = Targets::default();
        let Some(list) = crate::buckets(c, &FxMap::default()) else {
            return Targets::any();
        };
        for b in list {
            match b {
                Bucket::Id(k) => out.ids.insert(k),
                Bucket::Class(k) => out.classes.insert(k),
                Bucket::Tag(k) => out.tags.insert(k),
                Bucket::Attr(k) => out.attrs.insert(k),
                Bucket::Root => std::mem::replace(&mut out.root, true),
            };
        }
        out
    }

    pub(crate) fn is_any(&self) -> bool {
        self.all
    }

    pub(crate) fn is_empty(&self) -> bool {
        !self.all
            && !self.root
            && self.attrs.is_empty()
            && self.classes.is_empty()
            && self.ids.is_empty()
            && self.tags.is_empty()
    }

    pub(crate) fn merge(&mut self, o: &Targets) {
        self.all |= o.all;
        if self.all {
            return;
        }
        self.root |= o.root;
        for (a, b) in [
            (&mut self.attrs, &o.attrs),
            (&mut self.classes, &o.classes),
            (&mut self.ids, &o.ids),
            (&mut self.tags, &o.tags),
        ] {
            for x in b {
                if !a.contains(x) {
                    a.insert(x.clone());
                }
            }
        }
    }

    pub fn hit(&self, doc: &Document, n: NodeId) -> bool {
        if self.all {
            return true;
        }
        let Some(e) = doc.element(n) else {
            return false;
        };
        self.tags.contains(&*e.tag)
            || (self.root && doc.parent(n) == Some(NodeId::ROOT))
            || (!self.attrs.is_empty() && e.attrs.iter().any(|a| self.attrs.contains(&*a.name)))
            || (!self.ids.is_empty() && e.id().is_some_and(|i| self.ids.contains(i)))
            || (!self.classes.is_empty()
                && e.attr("class")
                    .is_some_and(|v| v.split_ascii_whitespace().any(|k| self.classes.contains(k))))
    }
}

/// Compostos que dependem da posição entre os irmãos e o que cada um alcança
/// abaixo dele: em `li:first-child .x`, só um `<li>` que mude de posição mexe
/// nos `.x` de dentro.
#[derive(Clone, Debug, Default)]
struct Gates {
    /// Compostos sem id, classe nem etiqueta: valem pelo seletor até eles.
    /// Em `.zona > :not(:last-child) *` (cnn.com), um `<script>` no fim do
    /// `<body>` não mexe com ninguém de dentro das zonas.
    any: Vec<(Selector, Targets)>,
    ids: FxMap<Box<str>, Targets>,
    classes: FxMap<Box<str>, Targets>,
    tags: FxMap<Box<str>, Targets>,
}

/// Um composto dentro do seletor dele.
type At<'a> = Option<(&'a Selector, usize)>;

impl Gates {
    /// `at`: o seletor em que `c` está e a posição dele.
    fn add(&mut self, c: &Compound, at: At, to: &Targets) {
        let t = if let Some(id) = &c.id {
            self.ids.entry(id.clone()).or_default()
        } else if let Some(k) = c.classes.first() {
            self.classes.entry(k.clone()).or_default()
        } else if let Some(t) = &c.tag {
            self.tags.entry(t.clone()).or_default()
        } else {
            let (compounds, combinators) = match at {
                Some((s, k)) => (s.compounds[..=k].to_vec(), s.combinators[..k].to_vec()),
                None => (vec![c.clone()], Vec::new()),
            };
            let up_to = Selector {
                compounds,
                combinators,
                specificity: 0,
            };
            let i = self.any.iter().position(|(s, _)| *s == up_to);
            let i = i.unwrap_or_else(|| {
                self.any.push((up_to, Targets::default()));
                self.any.len() - 1
            });
            &mut self.any[i].1
        };
        t.merge(to);
    }

    /// O que `n` pode alcançar.
    fn of(&self, doc: &Document, n: NodeId) -> Vec<&Targets> {
        let Some(e) = doc.element(n) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if doc.quirks {
            // Classes e ids casam sem ligar para maiúsculas.
            out.extend(self.ids.values().chain(self.classes.values()));
        } else {
            out.extend(e.id().and_then(|i| self.ids.get(i)));
            let class = e.attr("class").unwrap_or("");
            out.extend(
                class
                    .split_ascii_whitespace()
                    .filter_map(|k| self.classes.get(k)),
            );
        }
        out.extend(self.tags.get(&*e.tag));
        // Num shadow root ou sem ligar para maiúsculas, não dá para excluir.
        let vague = doc.quirks || doc.has_shadows();
        for (s, t) in &self.any {
            if vague || crate::static_selector(doc, s, n) {
                out.push(t);
            }
        }
        out.retain(|t| !t.is_empty());
        out
    }

    /// Os elementos de `from` que `n` pode alcançar.
    fn reach(
        &self,
        doc: &Document,
        n: NodeId,
        from: impl Iterator<Item = NodeId>,
        f: &mut dyn FnMut(NodeId),
    ) {
        let to = self.of(doc, n);
        if !to.is_empty() {
            from.filter(|&d| doc.quirks || to.iter().any(|t| t.hit(doc, d)))
                .for_each(f);
        }
    }
}

impl Features {
    /// Junta em `out` quem a mudança `c` alcança por aqui.
    fn targets(&self, doc: &Document, here: &Present, c: &AttrChange, out: &mut Targets) {
        let name = c.name.to_ascii_lowercase();
        let map = match name.as_str() {
            "class" => Some(&self.classes),
            "id" => Some(&self.ids),
            _ => None,
        };
        let by_token = map
            .into_iter()
            .flat_map(|m| c.tokens.iter().filter_map(move |t| m.get(t)));
        for r in self.attrs.get(name.as_str()).into_iter().chain(by_token) {
            for (needs, t) in &r.0 {
                if needs.iter().all(|n| here.has(doc, n)) {
                    out.merge(t);
                }
            }
        }
    }

    fn hit(&self, c: &AttrChange) -> bool {
        let name = c.name.to_ascii_lowercase();
        if self.attrs.contains_key(name.as_str()) {
            return true;
        }
        match name.as_str() {
            "class" => c.tokens.iter().any(|t| self.classes.contains_key(t)),
            "id" => c.tokens.iter().any(|t| self.ids.contains_key(t)),
            _ => false,
        }
    }

    fn add_compound(&mut self, c: &Compound, needs: &Arc<Names>, to: &Targets) {
        if let Some(id) = &c.id {
            self.ids.entry(id.clone()).or_default().add(needs, to);
        }
        for k in &c.classes {
            self.classes.entry(k.clone()).or_default().add(needs, to);
        }
        for a in &c.attrs {
            self.add_attr(&a.name, needs, to);
        }
        for p in &c.pseudos {
            for a in pseudo_attrs(p) {
                self.add_attr(a, needs, to);
            }
        }
    }

    fn add_attr(&mut self, name: &str, needs: &Arc<Names>, to: &Targets) {
        let name = name.to_ascii_lowercase().into();
        self.attrs.entry(name).or_default().add(needs, to);
    }
}

/// O que decide se um campo é válido.
const FIELD_ATTRS: &[&str] = &[
    "value",
    "required",
    "pattern",
    "min",
    "max",
    "step",
    "type",
    "minlength",
    "maxlength",
    "multiple",
    "readonly",
    "disabled",
    "name",
    "form",
    "checked",
    "selected",
    ":control",
];

/// Onde um composto está, visto do elemento que muda.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pos {
    /// O sujeito (ou dentro de um seletor aninhado no sujeito).
    Subject,
    Desc,
    Sib,
    Has,
}

/// Atributos que uma pseudo-classe lê (a mudança deles muda o casamento).
fn pseudo_attrs(p: &Pseudo) -> &'static [&'static str] {
    match p {
        Pseudo::Checked => &["checked", "selected"],
        Pseudo::Disabled(_) => &["disabled"],
        Pseudo::PlaceholderShown => &["placeholder", "value"],
        Pseudo::Required(_) => &["required"],
        Pseudo::ReadOnly(_) => &["readonly", "disabled", "contenteditable"],
        Pseudo::InRange(_) => &["value", "min", "max", "type", "readonly", "disabled"],
        Pseudo::Link => &["href"],
        Pseudo::PopoverOpen => &["data-rush-popover-open"],
        Pseudo::Modal => &["data-rush-modal", "data-rush-fullscreen"],
        Pseudo::Fullscreen => &["data-rush-fullscreen"],
        Pseudo::Target => &[":target"],
        Pseudo::Defined => &[":defined"],
        Pseudo::Focus | Pseudo::FocusVisible => &[":focus"],
        Pseudo::FocusWithin => &[":focus-within"],
        Pseudo::Valid(_) | Pseudo::UserValid(_) => FIELD_ATTRS,
        Pseudo::Indeterminate => &["value", "checked", "type", "name", ":control"],
        Pseudo::Default => &["checked", "selected", "type", "form"],
        Pseudo::Lang(_) => &["lang", "xml:lang"],
        Pseudo::Dir(_) => &["dir", "type", "value"],
        Pseudo::FirstChild
        | Pseudo::LastChild
        | Pseudo::OnlyChild
        | Pseudo::FirstOfType
        | Pseudo::LastOfType
        | Pseudo::NthChild { .. }
        | Pseudo::Root
        | Pseudo::Empty
        | Pseudo::Not(_)
        | Pseudo::Is(_)
        | Pseudo::Hover
        | Pseudo::Active
        | Pseudo::Matches(_)
        | Pseudo::Where(_)
        | Pseudo::NotMatches(_)
        | Pseudo::Nth(_)
        | Pseudo::Has(_)
        | Pseudo::Scope
        | Pseudo::Host(_)
        | Pseudo::HostContext(_)
        | Pseudo::Never(_) => &[],
    }
}

/// Trocas de folha até [`Invalidation::replace`] começar de novo.
const STALE_MAX: u32 = 32;

/// Índice das características que alcançam outros elementos.
#[derive(Clone, Debug, Default)]
pub struct Invalidation {
    desc: Features,
    sib: Features,
    has: Features,
    /// Algum seletor usa `:has()`.
    any_has: bool,
    /// Algum `:has()` fica fora do sujeito (`.a:has(.b) .c`): uma mudança
    /// lá dentro alcança os descendentes de um ancestral (documento todo).
    has_deep: bool,
    /// Os compostos com `:has()` fora do sujeito e as relações do
    /// argumento (filho, descendente, irmão): só uma mudança nos filhos de
    /// um elemento que case o composto (ou de um ancestral dele) pode
    /// virá-lo.
    deep_has: Vec<DeepHas>,
    /// O que cada composto de `deep_has` deu, por elemento, na última
    /// cascata ([`Invalidation::flips`]).
    known: RefCell<Known>,
    /// A posição de um elemento entre os irmãos alcança os descendentes
    /// dele: pseudo-classe estrutural (`:first-child`, `:nth-*`, `:empty`)
    /// fora do sujeito, ou combinador de irmão seguido de descendente
    /// (`.a + .b .c`).
    children_deep: bool,
    /// Os compostos que ficam nesse elemento e os sujeitos dos seletores.
    children: Gates,
    /// Compostos com `:empty` que alcançam os irmãos seguintes
    /// (`.lista:empty + .aviso`).
    empty: Gates,
    /// Primeiro seletor que ligou `children_deep`/`any_has` (depuração).
    reason: Option<String>,
    /// Quantas vezes regras saíram desde que o índice foi montado.
    stale: u32,
    /// Sujeito do seletor que está entrando no índice.
    subject: Targets,
    /// Classes e ids que ele exige.
    needs: Arc<Names>,
}

impl Invalidation {
    /// Monta o índice das folhas do autor e da folha do navegador. Vale
    /// para todas as media queries (um superconjunto basta).
    pub fn new(author: &[Stylesheet]) -> Invalidation {
        let mut out = Invalidation::default();
        out.add_rules(&crate::ua_sheet().rules);
        out.add_rules(&crate::quirks_sheet().rules);
        out.extend(author);
        out
    }

    /// Regras saíram (e talvez outras entraram). O que as antigas liam fica:
    /// sobra só faz conferir alguém à toa, e refazer tudo a cada folha que um
    /// componente troca custava dezenas de milissegundos. De tempos em tempos
    /// começa de novo. `true`: chame [`Invalidation::learn`].
    pub fn replace(&mut self, author: &[Stylesheet], added: &[Stylesheet]) -> bool {
        self.stale += 1;
        if self.stale < STALE_MAX {
            return self.extend(added);
        }
        *self = Invalidation::new(author);
        true
    }

    /// Acabou de ser montado, sem sobra de regras que saíram.
    pub fn fresh(&self) -> bool {
        self.stale == 0
    }

    /// Acrescenta o que folhas novas leem. `true` se elas trazem um `:has()`
    /// fora do sujeito que ainda não se conhecia ([`Invalidation::learn`]).
    pub fn extend(&mut self, author: &[Stylesheet]) -> bool {
        let had = self.deep_has.len();
        for sheet in author {
            self.add_rules(&sheet.rules);
        }
        self.deep_has.len() > had
    }

    fn add_rules(&mut self, rules: &[StyleRule]) {
        for rule in rules {
            // As raízes e os limites de `@scope` decidem pelos descendentes.
            self.subject = Targets::any();
            self.needs = Arc::default();
            for sc in rule.scope.iter().flat_map(|l| l.iter()) {
                for sel in sc.start.iter().chain(&sc.end) {
                    self.add_selector(sel, Pos::Desc);
                }
            }
            for sel in &rule.selectors {
                let before = self.children_reach_subtrees();
                self.subject = Targets::of(sel.subject());
                self.needs = Arc::new(needs_of(sel));
                self.add_selector(sel, Pos::Subject);
                if !before && self.children_reach_subtrees() {
                    self.reason = Some(format!("{sel:?}"));
                }
            }
        }
    }

    fn set(&mut self, pos: Pos) -> Option<(&mut Features, &Arc<Names>, &Targets)> {
        let f = match pos {
            Pos::Subject => return None,
            Pos::Desc => &mut self.desc,
            Pos::Sib => &mut self.sib,
            Pos::Has => &mut self.has,
        };
        Some((f, &self.needs, &self.subject))
    }

    /// `outer`: onde o seletor inteiro está (aninhado em `:is()` de um
    /// composto que não é o sujeito, ele herda essa posição).
    fn add_selector(&mut self, sel: &Selector, outer: Pos) {
        let n = sel.compounds.len();
        let sibling =
            |c: &Combinator| matches!(c, Combinator::NextSibling | Combinator::SubsequentSibling);
        for (k, c) in sel.combinators.iter().enumerate() {
            // `.a + .b .c`: quem alcança os de baixo é o `.b`. Aninhado fora
            // do sujeito (`:is(.a + .b) .c`) também.
            let down = outer != Pos::Subject || !sel.combinators[k + 1..].iter().all(sibling);
            if sibling(c) && down {
                self.reach_children(&sel.compounds[k + 1], Some((sel, k + 1)));
            }
        }
        for (k, c) in sel.compounds.iter().enumerate() {
            let pos = if k + 1 == n {
                outer
            } else {
                let own = match sel.combinators.get(k) {
                    Some(rush_css::Combinator::NextSibling)
                    | Some(rush_css::Combinator::SubsequentSibling) => Pos::Sib,
                    _ => Pos::Desc,
                };
                widest(own, outer)
            };
            self.add_compound(c, Some((sel, k)), pos);
        }
    }

    fn add_compound(&mut self, c: &Compound, at: At, pos: Pos) {
        if pos != Pos::Subject && c.pseudos.iter().any(Pseudo::structural) {
            self.reach_children(c, at);
            if pos != Pos::Desc && c.pseudos.iter().any(|p| matches!(p, Pseudo::Empty)) {
                self.empty.add(c, at, &self.subject);
            }
        }
        if let Some((f, needs, to)) = self.set(pos) {
            f.add_compound(c, needs, to);
        }
        for p in &c.pseudos {
            match p {
                // `disabled` num `<fieldset>` ou `<optgroup>` vale para quem
                // está dentro.
                Pseudo::Disabled(_) => {
                    self.desc
                        .add_attr("disabled", &Arc::default(), &Targets::any());
                }
                Pseudo::Lang(_) => {
                    for a in ["lang", "xml:lang"] {
                        self.desc.add_attr(a, &Arc::default(), &Targets::any());
                    }
                }
                Pseudo::Dir(_) => {
                    self.desc.add_attr("dir", &Arc::default(), &Targets::any());
                }
                Pseudo::Valid(_) => {
                    self.desc
                        .add_attr("disabled", &Arc::default(), &Targets::any());
                    // O formulário e o `<fieldset>` seguem os campos de
                    // dentro, e o `<select>`, as opções: como um `:has()`.
                    let holds = |t: &str| matches!(t, "form" | "fieldset" | "select");
                    if c.tag.as_ref().map_or(true, |t| holds(t)) {
                        self.any_has = true;
                        let to = self.subject.clone();
                        for a in FIELD_ATTRS {
                            self.has.add_attr(a, &Arc::default(), &to);
                        }
                        if pos != Pos::Subject {
                            self.has_deep = true;
                            self.watch(
                                c,
                                pos,
                                HasRel {
                                    desc: true,
                                    ..HasRel::default()
                                },
                            );
                        }
                    }
                }
                Pseudo::Not(list) | Pseudo::Is(list) => {
                    for x in list {
                        self.add_compound(x, at, pos);
                    }
                }
                Pseudo::Matches(list) | Pseudo::Where(list) | Pseudo::NotMatches(list) => {
                    for s in list {
                        self.add_selector(s, pos);
                    }
                }
                Pseudo::Nth(nth) => {
                    // `:nth-child(An+B of S)`: o S dos irmãos decide a posição.
                    for s in &nth.of {
                        self.add_selector(s, widest(Pos::Sib, pos));
                    }
                }
                Pseudo::Has(list) => {
                    self.any_has = true;
                    if pos != Pos::Subject {
                        self.has_deep = true;
                        let mut rel = HasRel::default();
                        for (comb, s) in list {
                            // O primeiro combinador diz onde começa a busca;
                            // depois dele, qualquer descendente pode contar.
                            match comb {
                                Combinator::Child if s.compounds.len() == 1 => rel.child = true,
                                Combinator::Child | Combinator::Descendant => rel.desc = true,
                                Combinator::NextSibling | Combinator::SubsequentSibling => {
                                    rel.sib = true;
                                    if s.compounds.len() > 1 {
                                        rel.desc = true;
                                    }
                                }
                            }
                        }
                        self.watch(c, pos, rel);
                    }
                    for (_, s) in list {
                        self.add_selector(s, Pos::Has);
                        // Todo composto do argumento é lido de longe.
                        for x in &s.compounds {
                            self.add_compound(x, None, Pos::Has);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// `c`, fora do sujeito, depende do que `rel` alcança.
    fn watch(&mut self, c: &Compound, pos: Pos, rel: HasRel) {
        let deep = DeepHas {
            outside: reads_outside(c),
            compound: c.clone(),
            rel,
            pos,
        };
        if !self.deep_has.contains(&deep) {
            self.deep_has.push(deep);
        }
    }

    fn reach_children(&mut self, c: &Compound, at: At) {
        self.children_deep = true;
        self.children.add(c, at, &self.subject);
    }

    /// A lista de filhos de `parent` mudou: quem, além dele e dos filhos
    /// (posição entre irmãos), pode passar a casar outros seletores.
    pub fn children_reach(&self, doc: &Document, parent: NodeId, f: &mut dyn FnMut(NodeId)) {
        if self.children_deep {
            for c in doc.element_children(parent) {
                self.children.reach(doc, c, doc.descendants(c), f);
            }
        }
        let mut sib = doc.next_element_sibling(parent);
        let after = std::iter::from_fn(|| {
            let x = sib?;
            sib = doc.next_element_sibling(x);
            Some(x)
        });
        let after = after.flat_map(|x| std::iter::once(x).chain(doc.descendants(x)));
        self.empty.reach(doc, parent, after, f);
    }

    /// A lista de filhos de um elemento mudou: além do elemento e dos
    /// filhos (posição entre irmãos), as subárvores dos filhos também
    /// precisam ser recalculadas?
    pub fn children_reach_subtrees(&self) -> bool {
        self.children_deep
    }

    /// Algum `:has()` fica fora do sujeito: as mudanças do documento têm de
    /// passar por [`Invalidation::flips`].
    pub fn has_deep(&self) -> bool {
        self.has_deep
    }

    /// Guarda o resultado de cada `:has()` fora do sujeito, logo depois de
    /// uma cascata inteira.
    pub fn learn(&self, doc: &Document) {
        if self.deep_has.is_empty() {
            return;
        }
        let _memo = crate::HasMemo::open();
        let mut known = self.known.borrow_mut();
        known.map.clear();
        known.outside = Outside::now();
        for n in doc.deep_nodes() {
            self.learn_node(doc, n, &mut known);
        }
    }

    fn learn_node(&self, doc: &Document, n: NodeId, known: &mut Known) {
        let mut out = Vec::new();
        for (i, d) in self.deep_has.iter().enumerate() {
            if crate::static_match(doc, &d.compound, n) {
                out.push((i as u32, crate::match_compound(doc, &d.compound, n)));
            }
        }
        if out.is_empty() {
            known.map.remove(&n);
        } else {
            known.map.insert(n, out);
        }
    }

    /// Depois das mudanças `touched`, quais elementos com `:has()` fora do
    /// sujeito (`.a:has(.b) .c`) viraram: a subárvore deles (e a dos irmãos
    /// seguintes) precisa de estilo novo. Quem não se conhece conta como
    /// virado. `None`: o efeito não tem limite, recalcular tudo.
    pub fn flips(&self, doc: &Document, touched: &[Touch]) -> Option<Vec<NodeId>> {
        if self.deep_has.is_empty() || touched.is_empty() {
            return Some(Vec::new());
        }
        let _memo = crate::HasMemo::open();
        let mut known = self.known.borrow_mut();
        let known = &mut *known;
        // Outro foco ou outro elemento sob o ponteiro: o que dependia disso
        // volta a ser desconhecido.
        let outside = Outside::now();
        if known.outside != outside {
            known.outside = outside;
            for v in known.map.values_mut() {
                v.retain(|(i, _)| !self.deep_has[*i as usize].outside);
            }
        }
        // Elementos novos: a subárvore deles já é recalculada.
        let mut fresh = FxSet::default();
        for t in touched {
            if let Touch::Subtree(n) = t {
                if !doc.is_connected(*n) {
                    continue;
                }
                for x in std::iter::once(*n).chain(doc.descendants(*n)) {
                    if fresh.insert(x) {
                        self.learn_node(doc, x, known);
                    }
                }
            }
        }
        // Pais, ancestrais e irmãos por onde cada mudança pode ser vista.
        let (mut parents, mut above, mut beside) =
            (FxSet::default(), FxSet::default(), FxSet::default());
        let any = |f: fn(&HasRel) -> bool| self.deep_has.iter().any(|d| f(&d.rel));
        let (any_sib, far_sib) = (any(|r| r.sib), any(|r| r.sib && r.desc));
        for t in touched {
            let (parent, from) = match t {
                Touch::Children(p) => (Some(*p), None),
                Touch::Subtree(n) => (doc.parent(*n), Some(*n)),
                Touch::Attr(n, c) => {
                    if !c.as_ref().map_or(true, |c| self.has.hit(c)) {
                        continue;
                    }
                    (doc.parent(*n), Some(*n))
                }
            };
            let Some(parent) = parent else { continue };
            if any_sib {
                match from {
                    Some(n) => {
                        let mut cur = doc.prev_element_sibling(n);
                        while let Some(x) = cur.filter(|x| beside.insert(*x)) {
                            cur = doc.prev_element_sibling(x);
                        }
                    }
                    None => beside.extend(doc.element_children(parent)),
                }
            }
            parents.insert(parent);
            let mut cur = Some(parent);
            while let Some(x) = cur.filter(|x| above.insert(*x)) {
                if far_sib {
                    let mut sib = doc.prev_element_sibling(x);
                    while let Some(y) = sib.filter(|y| beside.insert(*y)) {
                        sib = doc.prev_element_sibling(y);
                    }
                }
                cur = doc.parent(x);
            }
        }
        let mut out = FxSet::default();
        for n in above.union(&beside).copied().collect::<Vec<_>>() {
            if fresh.contains(&n) || doc.element(n).is_none() {
                continue;
            }
            for (i, d) in self.deep_has.iter().enumerate() {
                let seen = (d.rel.child && parents.contains(&n))
                    || (d.rel.desc && above.contains(&n))
                    || (d.rel.sib && beside.contains(&n));
                if !seen || !crate::static_match(doc, &d.compound, n) {
                    continue;
                }
                let now = crate::match_compound(doc, &d.compound, n);
                let list = known.map.entry(n).or_default();
                match list.iter_mut().find(|(k, _)| *k == i as u32) {
                    Some((_, was)) if *was == now => continue,
                    Some((_, was)) => *was = now,
                    None => list.push((i as u32, now)),
                }
                if d.pos == Pos::Has {
                    return None;
                }
                out.insert(n);
            }
        }
        // A mudança do próprio atributo já tem o alcance de `scope`.
        for t in touched {
            if let Touch::Attr(n, _) = t {
                if !fresh.contains(n) && !above.contains(n) && !beside.contains(n) {
                    self.learn_node(doc, *n, known);
                }
            }
        }
        let mut out: Vec<NodeId> = out.into_iter().collect();
        out.sort_unstable();
        Some(out)
    }

    /// Os nós a recalcular por um elemento que [`Invalidation::flips`] deu.
    pub fn flip_reach(&self, doc: &Document, n: NodeId) -> Vec<NodeId> {
        let mut out = vec![n];
        if self.deep_has.iter().any(|d| d.pos == Pos::Sib) {
            let mut cur = doc.next_element_sibling(n);
            while let Some(x) = cur {
                out.push(x);
                cur = doc.next_element_sibling(x);
            }
        }
        out
    }

    /// Mudanças de filhos ou subárvores podem mudar o `:has()` dos
    /// ancestrais (e dos irmãos anteriores) do nó: quem chama os recalcula.
    pub fn children_reach_ancestors(&self) -> bool {
        self.any_has
    }

    /// A mudança de atributo `c` pode mudar o `:has()` dos ancestrais (e
    /// dos irmãos anteriores) do elemento.
    pub fn attr_reaches_ancestors(&self, c: Option<&AttrChange>) -> bool {
        self.any_has && c.map_or(true, |c| self.has.hit(c))
    }

    /// O seletor que fez [`Invalidation::children_reach_subtrees`] valer
    /// (para depuração).
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Quem, dentro do alcance de [`Invalidation::scope`], a mudança `c` no
    /// elemento pode atingir (os filhos de quem mudar herdam à parte).
    pub fn targets(&self, doc: &Document, here: &Present, c: Option<&AttrChange>) -> Targets {
        let mut out = Targets::default();
        match c {
            // No modo de compatibilidade, classes e ids casam sem ligar
            // para maiúsculas.
            Some(c) if !doc.quirks => {
                self.sib.targets(doc, here, c, &mut out);
                self.desc.targets(doc, here, c, &mut out);
            }
            _ => out.all = true,
        }
        out
    }

    /// Alcance da mudança de atributo `c` (`None`: não se sabe qual
    /// atributo mudou → o alcance mais largo), sem contar `:has()` fora do
    /// sujeito ([`Invalidation::flips`]).
    pub fn scope(&self, c: Option<&AttrChange>) -> Scope {
        let Some(c) = c else {
            return Scope::Siblings;
        };
        if self.sib.hit(c) {
            Scope::Siblings
        } else if self.desc.hit(c) {
            Scope::Subtree
        } else {
            Scope::Node
        }
    }
}

/// Classes e ids sem os quais `sel` não casa com ninguém, em ordem.
pub(crate) fn needs_of(sel: &Selector) -> Names {
    let named = |c: &Compound| c.classes.iter().chain(&c.id).cloned().collect::<Names>();
    let mut out: Names = sel.compounds.iter().flat_map(named).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Onde o argumento de um `:has()` procura, a partir do elemento.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct HasRel {
    /// Só os filhos (`:has(> .x)`).
    child: bool,
    /// Descendentes em qualquer nível.
    desc: bool,
    /// Irmãos seguintes.
    sib: bool,
}

fn widest(a: Pos, b: Pos) -> Pos {
    let rank = |p: Pos| match p {
        Pos::Subject => 0,
        Pos::Desc => 1,
        Pos::Sib => 2,
        Pos::Has => 3,
    };
    if rank(a) >= rank(b) {
        a
    } else {
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inv(css: &str) -> Invalidation {
        Invalidation::new(&[rush_css::parse_stylesheet(css)])
    }

    fn class(old: &str, new: &str) -> AttrChange {
        AttrChange::new("class", Some(old), Some(new))
    }

    #[test]
    fn subject_only_classes_touch_the_node() {
        let i = inv(".opacity-0{opacity:0} .opacity-100{opacity:1} .group:hover .x{color:red}");
        assert_eq!(
            i.scope(Some(&class("opacity-0", "opacity-100"))),
            Scope::Node
        );
        assert_eq!(i.scope(Some(&class("a", "a group"))), Scope::Subtree);
    }

    #[test]
    fn a_class_on_the_root_reaches_only_the_subjects() {
        let i = inv(
            ".js .a{color:red} .js b{color:red} .js #c::before{color:red} \
                     .dark *{color:red} .js:not(.x) i.d{color:red}",
        );
        let doc = rush_html::parse(
            "<!doctype html><html class=js><p class='z a'></p><b></b><u id=c></u><i class=d></i><p></p>",
        );
        let hits = |c: &AttrChange| -> Vec<NodeId> {
            let t = i.targets(&doc, &Present::new([c].into_iter()), Some(c));
            let body = doc.find_element("body").unwrap();
            doc.descendants(body).filter(|&n| t.hit(&doc, n)).collect()
        };
        assert_eq!(hits(&class("no-js", "js")).len(), 4);
        assert_eq!(hits(&class("", "x")).len(), 1);
        assert_eq!(hits(&class("", "dark")).len(), 5);
        assert_eq!(hits(&class("", "outra")).len(), 0);
        // Sem `<!doctype>`, `JS` casa `.js`: vale qualquer um.
        let quirks = rush_html::parse("<p></p>");
        assert!(
            i.targets(&quirks, &Present::default(), Some(&class("", "js")))
                .all
        );
    }

    #[test]
    fn selectors_that_need_something_absent_reach_nobody() {
        let i = inv(".js .skin a{color:red} .js .skin #x > .z ~ b{color:red}");
        let mut doc =
            rush_html::parse("<!doctype html><div id=d class=skin><a></a></div><b></b><a></a>");
        let js = class("", "js");
        let hits = |doc: &Document, all: &[&AttrChange]| {
            let t = i.targets(doc, &Present::new(all.iter().copied()), Some(&js));
            let nodes = doc.descendants(NodeId::ROOT);
            nodes.filter(|&n| t.hit(doc, n)).count()
        };
        assert_eq!(hits(&doc, &[&js]), 2);
        let d = doc.find_element("div").unwrap();
        doc.set_attr(d, "class", "");
        assert_eq!(hits(&doc, &[&js]), 0);
        // Tirada na mesma leva: o seletor casava antes.
        assert_eq!(hits(&doc, &[&js, &class("skin", "")]), 2);
    }

    #[test]
    fn disabled_reaches_what_is_inside_the_fieldset() {
        let i = inv("input:disabled{color:red} b{color:blue}");
        let c = AttrChange::new("disabled", None, Some(""));
        assert_eq!(i.scope(Some(&c)), Scope::Subtree);
    }

    #[test]
    fn sibling_and_nested_features() {
        let i = inv(
            ".peer:checked ~ .y{color:red} :is(.dark *) .z{color:blue} :where(.card) > p{margin:0}",
        );
        assert_eq!(i.scope(Some(&class("", "peer"))), Scope::Siblings);
        assert_eq!(
            i.scope(Some(&AttrChange::new("checked", None, Some("")))),
            Scope::Siblings
        );
        assert_eq!(i.scope(Some(&class("", "dark"))), Scope::Subtree);
        assert_eq!(i.scope(Some(&class("", "card"))), Scope::Subtree);
        assert_eq!(i.scope(Some(&class("", "z"))), Scope::Node);
        assert_eq!(
            i.scope(Some(&AttrChange::new("data-x", None, Some("1")))),
            Scope::Node
        );
    }

    #[test]
    fn children_reach() {
        assert!(
            !inv(".a > :not(:last-child){margin:0} .peer:checked ~ .x{color:red}")
                .children_reach_subtrees()
        );
        assert!(inv("li:first-child .x{color:red}").children_reach_subtrees());
        assert!(inv(".a + .b .c{color:red}").children_reach_subtrees());
        assert!(!inv(".a:has(img){color:red}").children_reach_subtrees());
        assert!(!inv(".a:has(img) b{color:red}").children_reach_subtrees());
        // A folha do navegador sozinha não alcança.
        assert!(!inv("").children_reach_subtrees());
    }

    /// A posição de quem não tem classe só conta onde o resto do seletor
    /// pode casar.
    #[test]
    fn a_nameless_position_counts_only_in_its_place() {
        let doc = rush_html::parse(
            "<!doctype html><body><div class=zona><p><i></i></p><p><i></i></p></div><div><i></i></div></body>",
        );
        let i = inv(".zona > :not(:last-child) *{color:red} :is(.zona > :first-child) i{top:0}");
        let count = |tag: &str| {
            let mut n = 0;
            i.children_reach(&doc, doc.find_element(tag).unwrap(), &mut |_| n += 1);
            n
        };
        assert_eq!((count("body"), count("div")), (0, 2));
    }

    #[test]
    fn has_and_attributes() {
        let i = inv(".a:has(.b){color:red} [data-state=open] .c{color:blue}");
        // `:has()` só no sujeito: o elemento e os ancestrais.
        assert_eq!(i.scope(Some(&class("", "b"))), Scope::Node);
        assert!(i.attr_reaches_ancestors(Some(&class("", "b"))));
        assert!(!i.attr_reaches_ancestors(Some(&class("", "a"))));
        assert!(!i.children_reach_subtrees());
        assert!(i.children_reach_ancestors());
        assert_eq!(i.scope(Some(&class("", "a"))), Scope::Node);
        assert_eq!(
            i.scope(Some(&AttrChange::new("data-state", None, Some("open")))),
            Scope::Subtree
        );
        assert_eq!(i.scope(None), Scope::Siblings);
        assert!(!i.has_deep());
        let deep = inv(".a:has(.b) .c{color:red}");
        assert!(deep.has_deep());
        assert!(!deep.children_reach_subtrees());
    }

    #[test]
    fn deep_has_reports_only_real_flips() {
        let mut doc = rush_html::parse(
            "<body><main id=m><div id=list><p>x</p></div><i id=i></i></main><b id=b></b></body>",
        );
        let find = |doc: &Document, id: &str| {
            doc.descendants(NodeId::ROOT)
                .find(|&n| doc.element(n).is_some_and(|e| e.id() == Some(id)))
                .unwrap()
        };
        let (m, list, b) = (find(&doc, "m"), find(&doc, "list"), find(&doc, "b"));
        let i = inv("main:has(.on) .x{color:red} #list:has(+ .on) + *{color:red} body:has(> .z) p{color:red}");
        i.learn(&doc);
        let touch = |n: NodeId, c: &str| Touch::Attr(n, Some(Box::new(class("", c))));
        // Filho novo que não vira nenhum.
        let p = doc.create_element("p");
        doc.append(list, p);
        let t = [Touch::Subtree(p), Touch::Children(list)];
        assert_eq!(i.flips(&doc, &t), Some(vec![]));
        // `.on` lá dentro vira o `main`; de novo, nada muda.
        doc.set_attr(p, "class", "on");
        assert_eq!(i.flips(&doc, &[touch(p, "on")]), Some(vec![m]));
        assert_eq!(i.flips(&doc, &[touch(p, "on")]), Some(vec![]));
        // Fora do `main`: ninguém.
        doc.set_attr(b, "class", "on");
        assert_eq!(i.flips(&doc, &[touch(b, "on")]), Some(vec![]));
        // Irmão seguinte vira o anterior.
        let it = find(&doc, "i");
        doc.set_attr(it, "class", "on");
        assert_eq!(i.flips(&doc, &[touch(it, "on")]), Some(vec![list]));
        assert_eq!(i.flip_reach(&doc, list), vec![list, it]);
        // Tirar o elemento desfaz.
        doc.detach(p);
        doc.set_attr(it, "class", "");
        let t = [Touch::Children(list), touch(it, "on")];
        assert_eq!(i.flips(&doc, &t), Some(vec![m, list]));
    }

    /// `:has(:active)` alcança a página inteira (cnn.com): só o ponteiro o
    /// vira, e as outras mudanças não recalculam tudo.
    #[test]
    fn deep_has_of_the_pointer_flips_only_with_it() {
        let mut doc = rush_html::parse("<body><main id=m><p id=p>x</p></main></body>");
        let find = |doc: &Document, id: &str| {
            doc.descendants(NodeId::ROOT)
                .find(|&n| doc.element(n).is_some_and(|e| e.id() == Some(id)))
                .unwrap()
        };
        let (m, p) = (find(&doc, "m"), find(&doc, "p"));
        let i = inv("main:has(:active) .x{color:red} main:has(p:hover) i{color:red}");
        i.learn(&doc);
        let new = |doc: &mut Document| {
            let n = doc.create_element("p");
            doc.append(m, n);
            [Touch::Subtree(n), Touch::Children(m)]
        };
        let t = new(&mut doc);
        assert_eq!(i.flips(&doc, &t), Some(vec![]));
        // Apertado: não se sabe mais, conta como virado uma vez.
        crate::state::set_pressed(&doc, &[], Some(p));
        assert_eq!(i.flips(&doc, &t), Some(vec![m]));
        let t = new(&mut doc);
        assert_eq!(i.flips(&doc, &t), Some(vec![]));
        crate::state::set_pressed(&doc, &[], None);
        assert_eq!(i.flips(&doc, &t), Some(vec![m]));
        let over = || crate::anim::hovering(&[p], || i.flips(&doc, &t));
        assert_eq!((over(), over()), (Some(vec![m]), Some(vec![])));
    }
}
