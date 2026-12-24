//! `alert()`, `confirm()`, `prompt()` e `beforeunload`.
//!
//! A página para na nativa até o embutidor responder ([`DialogPort`]); quem
//! desenha o cartão é ele. Sem porta (uma captura, um teste) o diálogo não
//! aparece e a resposta é a de quem o fecha sem escolher.

use std::rc::Rc;

use rush_dom::NodeId;
use rush_engine::Page;
use rush_ipc::DialogKind;
use rush_js::{Runtime, Value};

use crate::dom::{call_hook, str_arg, R};
use crate::state::{with, State};
use crate::{checkpoint, WebRuntime};

/// Mostra um diálogo e espera. `None`: fechado sem aceitar; o texto só
/// importa num `prompt()`.
pub type DialogPort = Rc<dyn Fn(DialogKind, &str, &str) -> Option<String>>;

/// O que passar disto não vai para a tela.
const MAX_CHARS: usize = 2000;

#[derive(Default)]
pub(crate) struct Dialogs {
    port: Option<DialogPort>,
    /// `beforeunload` está rodando: nada de diálogos.
    leaving: bool,
    /// Há quem escute `beforeunload` na janela.
    guard: bool,
}

/// `N.dialog(tipo, texto, padrão)`: `true`/`false` do `confirm()`, texto ou
/// `null` do `prompt()`.
pub(crate) fn dialog(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = match str_arg(rt, args, 0)?.as_str() {
        "alert" => DialogKind::Alert,
        "confirm" => DialogKind::Confirm,
        _ => DialogKind::Prompt,
    };
    let text: String = str_arg(rt, args, 1)?.chars().take(MAX_CHARS).collect();
    let default: String = str_arg(rt, args, 2)?.chars().take(MAX_CHARS).collect();
    let port = with(|s| s.dialogs.port.clone().filter(|_| !s.dialogs.leaving));
    // Fora do estado: a espera pode ser longa.
    let answer = match port {
        Some(p) => p(kind, &text, &default),
        None => {
            with(|s| s.log(&format!("[js] {kind:?} sem mostrar: {text}")));
            None
        }
    };
    Ok(match (kind, answer) {
        (DialogKind::Alert, _) => Value::Undefined,
        (DialogKind::Confirm, a) => Value::Bool(a.is_some()),
        (DialogKind::Prompt, Some(t)) => rt.new_string(&t),
        (DialogKind::Prompt, None) => Value::Null,
    })
}

/// `N.unloadGuard(ligado)`: a janela tem (ou não tem mais) quem escute.
pub(crate) fn unload_guard(_: &mut Runtime, _: Value, args: &[Value]) -> R {
    let on = matches!(args.first(), Some(Value::Bool(true)));
    with(|s| s.dialogs.guard = on);
    Ok(Value::Undefined)
}

fn body_has_handler(page: &Page) -> bool {
    let doc = &page.doc;
    doc.element_children(NodeId::ROOT)
        .flat_map(|h| doc.element_children(h))
        .filter(|&b| matches!(doc.tag(b), Some("body" | "frameset")))
        .filter_map(|b| doc.element(b))
        .any(|b| b.attr("onbeforeunload").is_some())
}

impl WebRuntime {
    /// Quem mostra os diálogos desta página.
    pub fn set_dialogs(&mut self, port: DialogPort) {
        self.st_mut().dialogs.port = Some(port);
    }

    /// A página escuta `beforeunload` (vale perguntar antes de sair).
    pub fn unload_guard(&self, page: &Page) -> bool {
        self.st().dialogs.guard || body_has_handler(page)
    }

    /// Dispara `beforeunload`. `true`: a página pediu para avisar a pessoa.
    pub fn before_unload(&mut self, page: &mut Page) -> bool {
        self.inside(page, |rt| {
            let navs = with(|s: &mut State| {
                s.dialogs.leaving = true;
                s.nav_requests.len()
            });
            let block = matches!(call_hook(rt, "beforeUnload", &[]), Value::Bool(true));
            checkpoint(rt);
            with(|s| {
                s.dialogs.leaving = false;
                // Quem está saindo não escolhe outro destino.
                s.nav_requests.truncate(navs);
            });
            block
        })
    }
}
