//! O que os campos de formulário mostram e não está nos atributos: a posição
//! do cursor, a seleção e as partes já digitadas de uma data sem valor. Quem
//! edita publica aqui (nesta thread) e o layout lê, como no foco.

use rush_dom::{ElementData, NodeId};
use rush_forms::{number, Draft, Kind, Limits};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// Cursor de um campo de texto, em índices de `char`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    pub node: NodeId,
    /// Onde a seleção começou (igual a `pos` sem seleção).
    pub anchor: usize,
    pub pos: usize,
}

/// Datas em edição, por campo.
pub type Drafts = HashMap<NodeId, Draft>;

thread_local! {
    static CARET: Cell<Option<Caret>> = const { Cell::new(None) };
    static PART: Cell<Option<(NodeId, usize)>> = const { Cell::new(None) };
    static SPIN: Cell<Option<NodeId>> = const { Cell::new(None) };
    static DRAFTS: RefCell<Rc<Drafts>> = RefCell::default();
}

pub fn set_caret(caret: Option<Caret>) {
    CARET.with(|c| c.set(caret));
}

pub fn caret() -> Option<Caret> {
    CARET.with(Cell::get)
}

/// A parte em foco de um campo de data (índice em `Draft::parts`).
pub fn set_part(part: Option<(NodeId, usize)>) {
    PART.with(|p| p.set(part));
}

pub fn part_of(node: NodeId) -> Option<usize> {
    PART.with(Cell::get)
        .filter(|(n, _)| *n == node)
        .map(|(_, p)| p)
}

/// O número sob o ponteiro (mostra as setas).
pub fn set_spin_hover(node: Option<NodeId>) {
    SPIN.with(|s| s.set(node));
}

pub fn spin_hover() -> Option<NodeId> {
    SPIN.with(Cell::get)
}

/// Documento novo na mesma thread: os nós de antes não valem nele.
pub fn reset() {
    set_caret(None);
    set_part(None);
    set_spin_hover(None);
    set_drafts(Rc::default());
}

pub fn set_drafts(d: Rc<Drafts>) {
    DRAFTS.with(|x| *x.borrow_mut() = d);
}

/// As partes de um campo de data: as que estão sendo digitadas ou as do
/// atributo `value`.
pub fn draft_of(node: NodeId, e: &ElementData, kind: Kind) -> Draft {
    let value = e.attr("value").unwrap_or("");
    // Se o JS trocou o valor depois, o rascunho ficou velho.
    let fits = |d: &&Draft| d.kind == kind && d.value() == value;
    DRAFTS
        .with(|d| d.borrow().get(&node).filter(fits).cloned())
        .unwrap_or_else(|| Draft::new(kind, value, &limits(e, kind)))
}

/// O tipo de data ou hora de um `<input>`.
pub fn date_kind(e: &ElementData) -> Option<Kind> {
    (&*e.tag == "input")
        .then(|| e.attr("type").and_then(Kind::of))
        .flatten()
}

pub fn limits(e: &ElementData, kind: Kind) -> Limits {
    Limits::new(kind, e.attr("min"), e.attr("max"), e.attr("step"))
}

/// `:in-range` e `:out-of-range`: `None` se o campo não tem limites.
pub(crate) fn in_range(e: &ElementData) -> Option<bool> {
    let value = e.attr("value").unwrap_or("");
    if let Some(kind) = date_kind(e) {
        let l = limits(e, kind);
        if l.min.is_none() && l.max.is_none() {
            return None;
        }
        let v = kind.parse(value);
        return Some(v.map_or(true, |v| !l.underflow(kind, v) && !l.overflow(kind, v)));
    }
    let ty = e.attr("type")?.to_ascii_lowercase();
    let num = |n: &str| e.attr(n).and_then(number::parse);
    let (min, max) = match &*ty {
        "number" => (num("min"), num("max")),
        // `range` sempre tem limites, e o valor nunca sai deles.
        "range" => return Some(true),
        _ => return None,
    };
    if min.is_none() && max.is_none() {
        return None;
    }
    let v = number::parse(value);
    Some(v.map_or(true, |v| {
        min.map_or(true, |m| v >= m) && max.map_or(true, |m| v <= m)
    }))
}
