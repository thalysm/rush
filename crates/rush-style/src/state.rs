//! Estados de elemento que não vêm do documento: `:active` (botão do mouse
//! apertado) e os estados forçados pelas ferramentas de desenvolvedor.
//!
//! Valem para os cálculos de estilo seguintes nesta thread; quem muda um
//! estado pede o recálculo.

use std::cell::{Cell, RefCell};

use rush_css::{Compound, Pseudo, Selector, Stylesheet};
use rush_dom::{Document, NodeId};

pub const HOVER: u8 = 1;
pub const ACTIVE: u8 = 2;
pub const FOCUS: u8 = 4;

thread_local! {
    /// O elemento apertado e os ancestrais (ordenados).
    static PRESSED: RefCell<Vec<NodeId>> = const { RefCell::new(Vec::new()) };
    static FORCED: RefCell<Vec<(NodeId, u8)>> = const { RefCell::new(Vec::new()) };
    /// Há algum estado forçado (atalho do caminho comum).
    static ANY: Cell<bool> = const { Cell::new(false) };
    /// Todo elemento casa `:active` (para achar quem é sensível).
    static ALL: Cell<bool> = const { Cell::new(false) };
}

/// Os estados desta thread, para repassar a outra: apertados, forçados e
/// "todos ativos".
pub(crate) type Snapshot = (Vec<NodeId>, Vec<(NodeId, u8)>, bool);

pub(crate) fn snapshot() -> Snapshot {
    (
        PRESSED.with(|p| p.borrow().clone()),
        FORCED.with(|f| f.borrow().clone()),
        ALL.with(Cell::get),
    )
}

pub(crate) fn restore((pressed, forced, all): &Snapshot) {
    PRESSED.with(|p| p.borrow_mut().clone_from(pressed));
    FORCED.with(|f| f.borrow_mut().clone_from(forced));
    ANY.with(|a| a.set(!forced.is_empty()));
    ALL.with(|a| a.set(*all));
}

/// Estados forçados de `n` (`HOVER | ACTIVE | FOCUS`).
pub fn forced(n: NodeId) -> u8 {
    if !ANY.with(Cell::get) {
        return 0;
    }
    FORCED.with(|f| {
        f.borrow()
            .iter()
            .find(|(k, _)| *k == n)
            .map_or(0, |(_, v)| *v)
    })
}

/// Força (ou solta, com 0) estados de um elemento.
pub fn set_forced(n: NodeId, flags: u8) {
    FORCED.with(|f| {
        let mut f = f.borrow_mut();
        f.retain(|(k, _)| *k != n);
        if flags != 0 {
            f.push((n, flags));
        }
        ANY.with(|a| a.set(!f.is_empty()));
    });
}

/// Solta todos os estados forçados. `true` se havia algum.
pub fn clear_forced() -> bool {
    FORCED.with(|f| f.borrow_mut().clear());
    ANY.with(|a| a.replace(false))
}

pub(crate) fn is_active(n: NodeId) -> bool {
    ALL.with(Cell::get)
        || PRESSED.with(|p| p.borrow().binary_search(&n).is_ok())
        || forced(n) & ACTIVE != 0
}

/// O botão do mouse apertou `node` (`None`: soltou). Devolve os elementos
/// cujo `:active` mudou e que algum seletor da página observa: só eles (e a
/// vizinhança deles) precisam de estilo novo.
pub fn set_pressed(doc: &Document, author: &[Stylesheet], node: Option<NodeId>) -> Vec<NodeId> {
    let mut chain = Vec::new();
    let mut cur = node;
    while let Some(n) = cur {
        if doc.element(n).is_some() {
            chain.push(n);
        }
        cur = doc.parent(n);
    }
    chain.sort_unstable();
    let old = PRESSED.with(|p| p.replace(chain.clone()));
    let mut changed: Vec<NodeId> = chain
        .iter()
        .filter(|n| old.binary_search(n).is_err())
        .chain(old.iter().filter(|n| chain.binary_search(n).is_err()))
        .copied()
        .filter(|&n| doc.element(n).is_some())
        .collect();
    if changed.is_empty() {
        return changed;
    }
    let mut watched = Vec::new();
    for rule in author.iter().flat_map(|s| s.rules.iter()) {
        for s in &rule.selectors {
            walk(s, &mut watched);
        }
    }
    if watched.is_empty() {
        return Vec::new();
    }
    ALL.with(|a| a.set(true));
    changed.retain(|&n| watched.iter().any(|c| crate::match_compound(doc, c, n)));
    ALL.with(|a| a.set(false));
    changed
}

/// `sel` tem um `:active` dentro de `:has()`?
pub(crate) fn active_in_has(sel: &Selector) -> bool {
    fn inside(c: &Compound) -> bool {
        c.pseudos.iter().any(|p| match p {
            Pseudo::Has(l) => {
                let mut found = Vec::new();
                l.iter().for_each(|(_, s)| walk(s, &mut found));
                !found.is_empty()
            }
            Pseudo::Is(l) | Pseudo::Not(l) => l.iter().any(inside),
            Pseudo::Matches(l) | Pseudo::Where(l) | Pseudo::NotMatches(l) => {
                l.iter().any(active_in_has)
            }
            _ => false,
        })
    }
    sel.compounds.iter().any(inside)
}

fn walk<'a>(s: &'a Selector, out: &mut Vec<&'a Compound>) {
    s.compounds.iter().for_each(|c| walk_compound(c, out));
}

/// Junta os compostos que têm `:active`, inclusive os de dentro de
/// `:is()`, `:where()` e `:not()`.
fn walk_compound<'a>(c: &'a Compound, out: &mut Vec<&'a Compound>) {
    for p in &c.pseudos {
        match p {
            Pseudo::Active => out.push(c),
            Pseudo::Is(l) | Pseudo::Not(l) => l.iter().for_each(|c| walk_compound(c, out)),
            Pseudo::Matches(l) | Pseudo::Where(l) | Pseudo::NotMatches(l) => {
                l.iter().for_each(|s| walk(s, out))
            }
            Pseudo::Has(l) => l.iter().for_each(|(_, s)| walk(s, out)),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compute_styles, StyleContext};
    use rush_gfx::Color;

    fn setup(css: &str) -> (Document, Vec<Stylesheet>, StyleContext) {
        let doc = rush_html::parse("<body><div id=a><b id=b>x</b></div><p id=c>y</p></body>");
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        (doc, vec![rush_css::parse_stylesheet(css)], ctx)
    }

    fn by_id(doc: &Document, id: &str) -> NodeId {
        doc.descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).and_then(|e| e.id()) == Some(id))
            .unwrap()
    }

    #[test]
    fn active_matches_the_pressed_chain_only() {
        let (doc, sheets, ctx) =
            setup("#a:active b { color: #010203 } p:active { color: #040506 }");
        let (a, b, c) = (by_id(&doc, "a"), by_id(&doc, "b"), by_id(&doc, "c"));
        let color = |n| compute_styles(&doc, &sheets, &ctx).get(n).unwrap().color;
        // Só `#a` é observado: `b` e `body` mudam de estado sem efeito.
        assert_eq!(set_pressed(&doc, &sheets, Some(b)), [a]);
        assert_eq!(color(b), Color::rgb(1, 2, 3));
        assert_ne!(color(c), Color::rgb(4, 5, 6));
        assert_eq!(set_pressed(&doc, &sheets, None), [a]);
        assert_ne!(color(b), Color::rgb(1, 2, 3));
    }

    #[test]
    fn forced_states() {
        let (doc, sheets, ctx) = setup(
            "p:hover { color: #010203 } p:focus { background: #040506 } p:active { margin: 7px }",
        );
        let c = by_id(&doc, "c");
        set_forced(c, HOVER | FOCUS);
        let st = compute_styles(&doc, &sheets, &ctx);
        let s = st.get(c).unwrap();
        assert_eq!(s.color, Color::rgb(1, 2, 3));
        assert_ne!(s.margin[0], crate::Len::Px(7.0));
        set_forced(c, ACTIVE);
        let st = compute_styles(&doc, &sheets, &ctx);
        assert_ne!(st.get(c).unwrap().color, Color::rgb(1, 2, 3));
        assert_eq!(st.get(c).unwrap().margin[0], crate::Len::Px(7.0));
        assert!(clear_forced());
        assert!(!clear_forced());
        assert_eq!(forced(c), 0);
    }
}
