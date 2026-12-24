//! O que a pessoa digitou e a página ainda não levou: o navegador pergunta
//! antes de pôr a aba para dormir.

use rush_dom::NodeId;

use crate::state::State;
use crate::{dom, fields, WebRuntime};

#[derive(Default)]
pub(crate) struct Typed {
    /// Campos e trechos editáveis em que a pessoa mexeu.
    nodes: Vec<NodeId>,
    pending: bool,
    /// Versão do documento da última conferência.
    mark: (u64, u64),
}

/// A pessoa mudou o texto de `id`. Só a edição dela conta: valor posto pelo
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

/// Ainda há ali um texto da pessoa? Campo esvaziado (mensagem enviada), de
/// volta ao valor de fábrica ou fora do documento não conta.
fn holds(s: &State, id: NodeId) -> bool {
    if !s.doc.is_connected(id) {
        return false;
    }
    let now = dom::editable_text(s, id);
    if now.trim().is_empty() {
        return false;
    }
    match s.doc.tag(id) {
        Some("input") => now != fields::default_of(s, id),
        Some("textarea") => now != s.doc.text_content(id),
        _ => true,
    }
}

impl WebRuntime {
    /// Há texto digitado que se perderia com a página.
    pub fn has_typed(&self) -> bool {
        self.st().typed.pending
    }
}
