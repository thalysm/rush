//! Trilhas das grades do último layout, para o realce das ferramentas de
//! desenvolvedor. Desligada (o normal), a sonda custa um teste por grade.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use rush_dom::NodeId;

/// Colunas e linhas de uma grade: `(início, tamanho)` em px, a partir do
/// canto da caixa de conteúdo do contêiner.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridLines {
    pub cols: Vec<(f32, f32)>,
    pub rows: Vec<(f32, f32)>,
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static GRIDS: RefCell<HashMap<NodeId, GridLines>> = RefCell::new(HashMap::new());
}

/// Liga ou desliga a sonda. Só os layouts feitos depois são anotados.
pub fn watch_grids(on: bool) {
    ON.with(|o| o.set(on));
    if !on {
        GRIDS.with(|g| g.borrow_mut().clear());
    }
}

/// As trilhas de `node` no último layout dele com a sonda ligada.
pub fn grid_lines(node: NodeId) -> Option<GridLines> {
    GRIDS.with(|g| g.borrow().get(&node).cloned())
}

pub(crate) fn record(node: NodeId, lines: impl FnOnce() -> GridLines) {
    if ON.with(Cell::get) {
        GRIDS.with(|g| g.borrow_mut().insert(node, lines()));
    }
}
