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

use rush_css::{Combinator, Compound, Pseudo, Selector, Stylesheet};
use rush_dom::{AttrChange, Document, NodeId};

use crate::fx::{FxMap, FxSet};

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
    reads: Reads,
}

/// Estado fora do documento que o composto consulta.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reads {
    Document,
    Focus,
    /// `:hover` e `:active`: o resultado não se guarda.
    Pointer,
}

#[derive(Clone, Debug, Default)]
struct Known {
    map: FxMap<NodeId, Vec<(u32, bool)>>,
    focus: Option<NodeId>,
}

fn reads(c: &Compound) -> Reads {
    let sel = |s: &Selector| s.compounds.iter().map(reads).max();
    let of = |p: &Pseudo| match p {
        Pseudo::Hover | Pseudo::Active => Some(Reads::Pointer),
        Pseudo::Focus | Pseudo::FocusVisible | Pseudo::FocusWithin => Some(Reads::Focus),
        Pseudo::Is(l) | Pseudo::Not(l) => l.iter().map(reads).max(),
        Pseudo::Matches(l) | Pseudo::Where(l) | Pseudo::NotMatches(l) => {
            l.iter().filter_map(sel).max()
        }
        Pseudo::Nth(n) => n.of.iter().filter_map(sel).max(),
        Pseudo::Has(l) => l.iter().filter_map(|(_, s)| sel(s)).max(),
        _ => None,
    };
    c.pseudos
        .iter()
        .filter_map(of)
        .max()
        .unwrap_or(Reads::Document)
}

#[derive(Clone, Debug, Default)]
struct Features {
    classes: FxSet<Box<str>>,
    ids: FxSet<Box<str>>,
    /// Nomes de atributo (minúsculas).
    attrs: FxSet<Box<str>>,
}

impl Features {
    fn hit(&self, c: &AttrChange) -> bool {
        let name = c.name.to_ascii_lowercase();
        if self.attrs.contains(name.as_str()) {
            return true;
        }
        match name.as_str() {
            "class" => c.tokens.iter().any(|t| self.classes.contains(t)),
            "id" => c.tokens.iter().any(|t| self.ids.contains(t)),
            _ => false,
        }
    }

    fn add_compound(&mut self, c: &Compound) {
        if let Some(id) = &c.id {
            self.ids.insert(id.clone());
        }
        for k in &c.classes {
            self.classes.insert(k.clone());
        }
        for a in &c.attrs {
            self.attrs.insert(a.name.to_ascii_lowercase().into());
        }
        for p in &c.pseudos {
            for a in pseudo_attrs(p) {
                self.attrs.insert((*a).into());
            }
        }
    }
}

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
        Pseudo::PopoverOpen => &["popover"],
        Pseudo::Fullscreen => &["data-rush-fullscreen"],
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
        | Pseudo::Focus
        | Pseudo::FocusVisible
        | Pseudo::FocusWithin
        | Pseudo::Scope
        | Pseudo::Host(_)
        | Pseudo::HostContext(_)
        | Pseudo::Always
        | Pseudo::Never => &[],
    }
}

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
    /// Primeiro seletor que ligou `children_deep`/`any_has` (depuração).
    reason: Option<String>,
}

impl Invalidation {
    /// Monta o índice das folhas do autor e da folha do navegador. Vale
    /// para todas as media queries (um superconjunto basta).
    pub fn new(author: &[Stylesheet]) -> Invalidation {
        let mut out = Invalidation::default();
        let ua = [crate::ua_sheet(), crate::quirks_sheet()];
        for sheet in ua.into_iter().chain(author.iter()) {
            for rule in &sheet.rules {
                // As raízes e os limites de `@scope` decidem pelos descendentes.
                for sc in rule.scope.iter().flat_map(|l| l.iter()) {
                    for sel in sc.start.iter().chain(&sc.end) {
                        out.add_selector(sel, Pos::Desc);
                    }
                }
                for sel in &rule.selectors {
                    let before = out.children_reach_subtrees();
                    out.add_selector(sel, Pos::Subject);
                    if !before && out.children_reach_subtrees() {
                        out.reason = Some(format!("{sel:?}"));
                    }
                }
            }
        }
        out
    }

    fn set(&mut self, pos: Pos) -> Option<&mut Features> {
        match pos {
            Pos::Subject => None,
            Pos::Desc => Some(&mut self.desc),
            Pos::Sib => Some(&mut self.sib),
            Pos::Has => Some(&mut self.has),
        }
    }

    /// `outer`: onde o seletor inteiro está (aninhado em `:is()` de um
    /// composto que não é o sujeito, ele herda essa posição).
    fn add_selector(&mut self, sel: &Selector, outer: Pos) {
        let n = sel.compounds.len();
        let mut sib_seen = false;
        for c in &sel.combinators {
            match c {
                rush_css::Combinator::NextSibling | rush_css::Combinator::SubsequentSibling => {
                    sib_seen = true
                }
                _ if sib_seen => self.children_deep = true,
                _ => {}
            }
        }
        if outer != Pos::Subject
            && sel.combinators.iter().any(|c| {
                matches!(
                    c,
                    rush_css::Combinator::NextSibling | rush_css::Combinator::SubsequentSibling
                )
            })
        {
            // Seletor de irmãos aninhado fora do sujeito (`:is(.a + .b) .c`).
            self.children_deep = true;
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
            self.add_compound(c, pos);
        }
    }

    fn add_compound(&mut self, c: &Compound, pos: Pos) {
        if pos != Pos::Subject && c.pseudos.iter().any(structural) {
            self.children_deep = true;
        }
        if let Some(f) = self.set(pos) {
            f.add_compound(c);
        }
        for p in &c.pseudos {
            match p {
                // `disabled` num `<fieldset>` ou `<optgroup>` vale para quem
                // está dentro.
                Pseudo::Disabled(_) => {
                    self.desc.attrs.insert("disabled".into());
                }
                Pseudo::Not(list) | Pseudo::Is(list) => {
                    for x in list {
                        self.add_compound(x, pos);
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
                        let deep = DeepHas {
                            reads: reads(c),
                            compound: c.clone(),
                            rel,
                            pos,
                        };
                        if !self.deep_has.contains(&deep) {
                            self.deep_has.push(deep);
                        }
                    }
                    for (_, s) in list {
                        self.add_selector(s, Pos::Has);
                        // Todo composto do argumento é lido de longe.
                        for x in &s.compounds {
                            self.add_compound(x, Pos::Has);
                        }
                    }
                }
                _ => {}
            }
        }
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
        known.focus = crate::focused();
        for n in doc.deep_nodes() {
            self.learn_node(doc, n, &mut known);
        }
    }

    fn learn_node(&self, doc: &Document, n: NodeId, known: &mut Known) {
        let mut out = Vec::new();
        for (i, d) in self.deep_has.iter().enumerate() {
            if d.reads != Reads::Pointer && crate::static_match(doc, &d.compound, n) {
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
        let focus = crate::focused();
        if known.focus != focus {
            known.focus = focus;
            for v in known.map.values_mut() {
                v.retain(|(i, _)| self.deep_has[*i as usize].reads != Reads::Focus);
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
                if d.reads != Reads::Pointer {
                    let now = crate::match_compound(doc, &d.compound, n);
                    let list = known.map.entry(n).or_default();
                    match list.iter_mut().find(|(k, _)| *k == i as u32) {
                        Some((_, was)) if *was == now => continue,
                        Some((_, was)) => *was = now,
                        None => list.push((i as u32, now)),
                    }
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

/// Pseudo-classe que depende da posição entre os irmãos ou dos filhos.
fn structural(p: &Pseudo) -> bool {
    matches!(
        p,
        Pseudo::FirstChild
            | Pseudo::LastChild
            | Pseudo::OnlyChild
            | Pseudo::FirstOfType
            | Pseudo::LastOfType
            | Pseudo::NthChild { .. }
            | Pseudo::Nth(_)
            | Pseudo::Empty
    )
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
}
