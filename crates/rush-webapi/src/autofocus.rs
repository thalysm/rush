//! Atributo `autofocus`: o primeiro campo marcado recebe o foco quando a
//! página aparece ("flush autofocus candidates" do HTML).
//!
//! Vale uma vez por documento e só se a pessoa ainda não mexeu nele. O foco é
//! o da página: com o teclado no endereço, é lá que a tecla continua indo.

use rush_dom::NodeId;
use rush_engine::Page;

use crate::state::State;
use crate::{checkpoint, dom, nodes, scripts, with, WebRuntime};

#[derive(Default)]
pub(crate) struct Autofocus {
    /// Marcados que entraram no documento, na ordem.
    wanted: Vec<NodeId>,
    /// Já valeu, ou já não pode valer.
    done: bool,
}

/// `id` entrou no documento.
pub(crate) fn connected(s: &mut State, id: NodeId) {
    if s.autofocus.done || nodes::document_of(s, id) != NodeId::ROOT {
        return;
    }
    // Um quadro de outra origem não puxa o teclado para ele.
    if !s.frames.same_origin_as_outer(&s.url.origin()) {
        s.autofocus.done = true;
        return;
    }
    s.autofocus.wanted.push(id);
}

/// Os que já vieram no HTML.
pub(crate) fn discover(s: &mut State) {
    let marked = |n: &NodeId| {
        let e = s.doc.element(*n);
        e.is_some_and(|e| e.attr("autofocus").is_some())
    };
    let all: Vec<NodeId> = s.doc.deep_nodes().into_iter().filter(marked).collect();
    for n in all {
        connected(s, n);
    }
}

/// Não vale mais: a pessoa clicou ou digitou na página.
pub(crate) fn cancel(s: &mut State) {
    s.autofocus.done = true;
    s.autofocus.wanted.clear();
}

/// O campo que recebe o foco agora, se já é hora.
fn take(s: &mut State) -> Option<NodeId> {
    // Algo já em foco, ou um endereço com `#lugar`, vale mais.
    if s.focused.is_some() || crate::geom::fragment_target(s).is_some() {
        cancel(s);
        return None;
    }
    // Sem o CSS não se sabe o que está escondido.
    if s.pending_sheets > 0 {
        return None;
    }
    let wanted = std::mem::take(&mut s.autofocus.wanted);
    let found = wanted.into_iter().find_map(|n| dom::focus_target(s, n));
    s.autofocus.done = found.is_some();
    found
}

impl WebRuntime {
    /// Num quadro da página à vista, depois dos scripts dele.
    pub fn flush_autofocus(&mut self, page: &mut Page) {
        if self.st().autofocus.wanted.is_empty() {
            return;
        }
        self.inside(page, |rt| {
            if let Some(n) = with(take) {
                dom::set_focus_node(rt, Some(n), false);
                checkpoint(rt);
                scripts::pump(rt);
            }
        });
    }
}
