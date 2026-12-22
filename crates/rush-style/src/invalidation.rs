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
//! `:has()` → o documento inteiro (ancestrais e irmãos anteriores também
//! dependem). Pseudo-classes que leem atributos (`:checked`, `:disabled`...)
//! contam como os atributos que leem.

use rush_css::{Combinator, Compound, Pseudo, Selector, Stylesheet};
use rush_dom::{AttrChange, Document, NodeId};

use crate::fx::FxSet;

/// Alcance de uma mudança, do menor para o maior.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    /// Só o elemento (os filhos herdam se o estilo dele mudar).
    Node,
    /// O elemento e os descendentes.
    Subtree,
    /// Também os irmãos seguintes e as subárvores deles.
    Siblings,
    /// Qualquer elemento (`:has()`): recalcular tudo.
    Document,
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
#[derive(Clone, Copy, PartialEq, Eq)]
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
    deep_has: Vec<(Compound, HasRel)>,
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
                        if !self.deep_has.iter().any(|(k, r)| k == c && *r == rel) {
                            self.deep_has.push((c.clone(), rel));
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

    /// A lista de filhos de `parent` mudou: algum `:has()` fora do sujeito
    /// pode ter virado (`body:has(> .boot-hero) #root`)? Aí os descendentes
    /// do elemento que vira mudam: quem chama recalcula tudo.
    pub fn children_flip_deep_has(&self, doc: &Document, parent: NodeId) -> bool {
        self.deep_has.iter().any(|(c, rel)| {
            (rel.child && crate::static_match(doc, c, parent))
                || (rel.desc && {
                    let mut cur = Some(parent);
                    let mut hit = false;
                    while let Some(x) = cur {
                        if crate::static_match(doc, c, x) {
                            hit = true;
                            break;
                        }
                        cur = doc.parent(x);
                    }
                    hit
                })
                || (rel.sib
                    && doc
                        .element_children(parent)
                        .any(|k| crate::static_match(doc, c, k)))
        })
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
    /// atributo mudou → o alcance mais largo sem `:has()`).
    pub fn scope(&self, c: Option<&AttrChange>) -> Scope {
        let Some(c) = c else {
            return if self.has_deep {
                Scope::Document
            } else {
                Scope::Siblings
            };
        };
        if self.has_deep && self.has.hit(c) {
            Scope::Document
        } else if self.sib.hit(c) {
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
        let deep = inv(".a:has(.b) .c{color:red}");
        assert_eq!(deep.scope(Some(&class("", "b"))), Scope::Document);
        assert!(!deep.children_reach_subtrees());
    }

    #[test]
    fn deep_has_flips_only_near_its_compound() {
        let doc = rush_html::parse(
            "<body><div class=boot-hero></div><main><div id=list><p>x</p></div></main></body>",
        );
        let find = |tag: &str| {
            doc.descendants(NodeId::ROOT)
                .find(|&n| doc.tag(n) == Some(tag))
                .unwrap()
        };
        let (body, main) = (find("body"), find("main"));
        let list = doc.element_children(main).next().unwrap();
        // Só os filhos do `body` viram `body:has(> .boot-hero)`.
        let i = inv("body:has(> .boot-hero) #root{display:none}");
        assert!(i.children_flip_deep_has(&doc, body));
        assert!(!i.children_flip_deep_has(&doc, list));
        // Descendente: qualquer mudança abaixo de `main`.
        let i = inv("main:has(p) .x{color:red}");
        assert!(i.children_flip_deep_has(&doc, list));
        assert!(!i.children_flip_deep_has(&doc, body));
    }
}
