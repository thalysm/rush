//! O que a pessoa digitou ou marcou e a página ainda não levou: o navegador
//! pergunta antes de pôr a aba para dormir.

use rush_dom::NodeId;
use rush_js::{Runtime, Value};

use crate::dom::R;
use crate::state::{with, State};
use crate::{dom, restore, WebRuntime};

#[derive(Default)]
pub(crate) struct Typed {
    /// Campos, caixas, listas e trechos editáveis em que a pessoa mexeu.
    nodes: Vec<NodeId>,
    pending: bool,
    /// Versão do documento da última conferência.
    mark: (u64, u64),
}

/// A pessoa mudou `id`. Só a edição dela conta: valor posto pelo
/// JS a página põe de novo.
pub(crate) fn note(s: &mut State, id: NodeId) {
    if !s.typed.nodes.contains(&id) {
        s.typed.nodes.push(id);
        s.typed.mark = (0, 0);
    }
}

/// Confere na saída do JS (com o documento ainda emprestado), só se ele
/// mudou e alguém digitou.
pub(crate) fn refresh(s: &mut State) {
    if s.typed.nodes.is_empty() {
        return;
    }
    let mark = (s.doc.serial(), s.doc.epoch());
    if s.typed.mark != mark {
        s.typed.mark = mark;
        s.typed.pending = s.typed.nodes.iter().any(|&id| holds(s, id));
    }
}

/// Ainda há ali algo da pessoa? Campo esvaziado (mensagem enviada), de
/// volta ao valor de fábrica ou fora do documento não conta.
fn holds(s: &State, id: NodeId) -> bool {
    if !s.doc.is_connected(id) {
        return false;
    }
    let text = match s.doc.tag(id) {
        Some("input" | "textarea" | "select") => match restore::changed(s, id) {
            Some(_) if restore::is_check(s, id) => return true,
            v => v.unwrap_or_default(),
        },
        _ => dom::editable_text(s, id),
    };
    !text.trim().is_empty()
}

/// `N.typed(caixa)`: a pessoa marcou ou desmarcou.
pub(crate) fn marked(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = dom::node_arg(rt, args, 0)?;
    with(|s| note(s, id));
    Ok(Value::Undefined)
}

impl WebRuntime {
    /// Há algo digitado ou marcado que se perderia com a página.
    pub fn has_typed(&self) -> bool {
        self.st().typed.pending
    }
}
