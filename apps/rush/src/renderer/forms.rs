//! O que a pessoa preencheu vai para o navegador, que devolve ao voltar
//! para esta página (`rush_ipc::forms`).

use super::*;

/// Digitando, um envio por pausa.
const PAUSE: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(super) struct Forms {
    /// Guardado antes para um campo que a página ainda não criou.
    rest: FormState,
    sent: FormState,
    due: Option<Instant>,
}

impl Forms {
    /// Documento novo, já com `form` de volta nos campos (menos `rest`).
    pub(super) fn start(form: FormState, rest: FormState) -> Forms {
        Forms {
            // O número do documento mudou: o navegador ouve de novo.
            due: (!form.0.is_empty()).then(Instant::now),
            rest,
            sent: FormState::default(),
        }
    }

    pub(super) fn wake(&self) -> Option<Instant> {
        self.due
    }

    /// A pessoa mexeu na página.
    pub(super) fn touched(&mut self) {
        self.due = Some(Instant::now() + PAUSE);
    }
}

impl Renderer {
    /// A página terminou de carregar: última chance do que sobrou.
    pub(super) fn forms_loaded(&mut self) {
        let rest = std::mem::take(&mut self.forms.rest);
        if rest.0.is_empty() {
            return;
        }
        if let Some(p) = self.page.as_mut() {
            if let Some(js) = p.js.as_mut() {
                js.web().restore_form(&mut p.page, rest);
                self.forms.touched();
            }
        }
    }

    pub(super) fn forms_tick(&mut self) {
        if self.forms.due.is_some_and(|t| t <= Instant::now()) {
            self.forms_flush();
        }
    }

    /// Manda o que mudou (também antes de sair da página).
    pub(super) fn forms_flush(&mut self) {
        if self.forms.due.take().is_none() || self.frames.inner() {
            return;
        }
        let Some(p) = self.page.as_mut() else { return };
        if !p.page.url.starts_with("http") {
            return;
        }
        let Some(js) = p.js.as_mut() else { return };
        let now = js.web().form_state(&mut p.page);
        if now != self.forms.sent {
            self.out.send(&ToBrowser::Form(now.clone()));
            self.forms.sent = now;
        }
    }
}
