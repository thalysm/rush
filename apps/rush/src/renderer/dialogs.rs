//! Diálogos da página (`alert`, `confirm`, `prompt`) e `beforeunload`.
//!
//! O script para aqui, na thread principal, até o navegador responder. Ele
//! sabe que esta espera é por uma pessoa e não conta como página travada.

use std::rc::Rc;

use rush_ipc::{DialogAsk, ToBrowser};

use super::{Renderer, Reply};
use crate::js::PageJs;

impl Renderer {
    /// Os diálogos de `js` passam a sair no navegador.
    pub(super) fn attach_dialogs(&self, js: &mut PageJs) {
        let loader = self.loader.clone();
        js.web().set_dialogs(Rc::new(move |kind, text, default| {
            let nav = loader.nav();
            let reply = loader.call(|id| {
                ToBrowser::Dialog(DialogAsk {
                    id,
                    nav,
                    kind,
                    text: text.into(),
                    default: default.into(),
                })
            });
            match reply {
                Some(Reply::Dialog(a)) if a.accept => Some(a.text.unwrap_or_default()),
                _ => None,
            }
        }));
    }

    /// Conta ao navegador quando a página passa a escutar `beforeunload`, ou
    /// deixa de escutar: sem isso ele não a consulta antes de sair.
    pub(super) fn tell_unload_guard(&mut self) {
        let nav = self.nav;
        let Some(p) = self.page.as_mut() else { return };
        let Some(js) = p.js.as_mut() else { return };
        let on = js.web().unload_guard(&p.page);
        let told = self.guard_told == Some(nav);
        if on != told {
            self.guard_told = on.then_some(nav);
            self.out.send(&ToBrowser::UnloadGuard { nav, on });
        }
    }

    /// A pessoa quer sair: a página diz se vale avisar antes.
    pub(super) fn before_unload(&mut self, id: u64) {
        let block = self
            .run_js(|js, page| js.web().before_unload(page))
            .unwrap_or(false);
        self.out.send(&ToBrowser::BeforeUnloadDone { id, block });
    }
}
