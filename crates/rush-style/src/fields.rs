//! O que os campos de formulário mostram e não está nos atributos: a posição
//! do cursor, a seleção e as partes já digitadas de uma data sem valor. Quem
//! edita publica aqui (nesta thread) e o layout lê, como no foco.

use rush_dom::{Document, ElementData, NodeId};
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

/// Trechos sublinhados pelo corretor: em caracteres num campo, em bytes num
/// nó de texto.
pub type Misspelled = rush_dom::NodeMap<Vec<(u32, u32)>>;

/// Datas em edição, por campo.
pub type Drafts = rush_dom::NodeMap<Draft>;

thread_local! {
    static CARET: Cell<Option<Caret>> = const { Cell::new(None) };
    static PART: Cell<Option<(NodeId, usize)>> = const { Cell::new(None) };
    static SPIN: Cell<Option<NodeId>> = const { Cell::new(None) };
    static DRAFTS: RefCell<Rc<Drafts>> = RefCell::default();
    static MISSPELLED: RefCell<Rc<Misspelled>> = RefCell::default();
    static FILES: RefCell<rush_dom::NodeMap<usize>> = RefCell::default();
}

pub fn set_caret(caret: Option<Caret>) {
    CARET.with(|c| c.set(caret));
}

pub fn caret() -> Option<Caret> {
    CARET.with(Cell::get)
}

/// Troca o que os próximos layouts sublinham. `true` se mudou.
pub fn set_misspelled(m: Misspelled) -> bool {
    MISSPELLED.with_borrow_mut(|x| {
        let new = **x != m;
        if new {
            *x = Rc::new(m);
        }
        new
    })
}

/// `None` sem nada a sublinhar.
pub fn misspelled() -> Option<Rc<Misspelled>> {
    MISSPELLED.with_borrow(|m| (!m.is_empty()).then(|| m.clone()))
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

/// Quantos arquivos um campo tem (o atributo `value` só diz o primeiro).
pub fn set_files(node: NodeId, n: usize) {
    FILES.with_borrow_mut(|f| {
        if n > 1 {
            f.insert(node, n);
        } else {
            f.remove(&node);
        }
    });
}

pub fn files_of(node: NodeId) -> Option<usize> {
    FILES.with_borrow(|f| f.get(&node).copied())
}

/// `<select>` em lista, com as opções à vista: `multiple` ou `size` > 1.
pub fn is_list_box(e: &ElementData) -> bool {
    &*e.tag == "select" && (e.attr("multiple").is_some() || rows_of(e) > 1)
}

/// O controle `id` está desabilitado: por ele mesmo, pelo `<optgroup>` ou por
/// um `<fieldset>` de fora (menos na primeira `<legend>` dele).
pub fn disabled(doc: &Document, id: NodeId) -> bool {
    let has = |n: NodeId| doc.element(n).is_some_and(|e| e.attr("disabled").is_some());
    let Some(tag) = doc.tag(id).filter(|t| crate::form_control(t)) else {
        return false;
    };
    if has(id) {
        return true;
    }
    if tag == "option" {
        return doc
            .parent(id)
            .is_some_and(|p| doc.is_tag(p, "optgroup") && has(p));
    }
    let mut from = id;
    while let Some(p) = doc.parent(from) {
        if doc.is_tag(p, "fieldset") && has(p) {
            let legend = doc.children(p).find(|&c| doc.is_tag(c, "legend"));
            if legend != Some(from) {
                return true;
            }
        }
        from = p;
    }
    false
}

/// O `size` de um `<select>`; 0 sem ele.
fn rows_of(e: &ElementData) -> u32 {
    e.attr("size")
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

/// Linhas à vista de uma lista.
pub fn list_rows(e: &ElementData) -> u32 {
    match rows_of(e) {
        0 => 4,
        n => n,
    }
}

/// O texto de uma `<option>`: `label`, ou o conteúdo sem espaços a mais.
pub fn option_label(doc: &Document, o: NodeId) -> String {
    let label = doc.element(o).and_then(|e| e.attr("label"));
    match label.filter(|l| !l.is_empty()) {
        Some(l) => l.to_string(),
        None => {
            let text = doc.text_content(o);
            text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
        }
    }
}

/// Documento novo na mesma thread: os nós de antes não valem nele.
pub fn reset() {
    FILES.with_borrow_mut(HashMap::clear);
    set_misspelled(Misspelled::default());
    set_caret(None);
    set_part(None);
    set_spin_hover(None);
    set_drafts(Rc::default());
}

pub fn set_drafts(d: Rc<Drafts>) {
    DRAFTS.with(|x| *x.borrow_mut() = d);
}

/// Os rascunhos, para outra thread.
pub(crate) type DraftList = Vec<(NodeId, Draft)>;

pub(crate) fn export_drafts() -> DraftList {
    DRAFTS.with_borrow(|d| d.iter().map(|(n, d)| (*n, d.clone())).collect())
}

pub(crate) fn import_drafts(list: &DraftList) {
    set_drafts(Rc::new(list.iter().cloned().collect()));
}

/// As partes de um campo de data: as que estão sendo digitadas ou as do
/// atributo `value`.
pub fn draft_of(node: NodeId, e: &ElementData, kind: Kind) -> Draft {
    let value = e.value().unwrap_or("");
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
    let value = e.value().unwrap_or("");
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
