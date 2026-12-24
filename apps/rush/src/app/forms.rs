//! O que estava preenchido em cada página da aba, para "voltar" e
//! "recarregar" devolverem. Só na memória, e só para o mesmo endereço.

use rush_core::TabId;
use rush_ipc::FormState;

use super::App;

/// Páginas lembradas por aba.
const MAX_PAGES: usize = 20;

struct Page {
    /// Navegação que criou o documento (`rush_core::Entry::doc`).
    doc: u64,
    url: String,
    form: FormState,
}

#[derive(Default)]
pub(super) struct Forms {
    /// Da mais antiga à mais recente.
    pages: Vec<Page>,
    /// A navegação em curso volta a uma página (ou a recarrega).
    pub refill: bool,
}

fn no_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

impl Forms {
    fn put(&mut self, doc: u64, url: &str, form: FormState) {
        self.pages.retain(|p| p.doc != doc);
        if form.0.is_empty() || doc == 0 {
            return;
        }
        self.pages.push(Page {
            doc,
            url: no_fragment(url).to_string(),
            form,
        });
        if self.pages.len() > MAX_PAGES {
            self.pages.remove(0);
        }
    }

    /// Para a página `url` que ocupa a entrada criada por `doc`.
    pub fn take(&mut self, doc: u64, url: &str) -> FormState {
        if !std::mem::take(&mut self.refill) {
            return FormState::default();
        }
        let same = |p: &&Page| p.doc == doc && p.url == no_fragment(url);
        let page = self.pages.iter().find(same);
        page.map(|p| p.form.clone()).unwrap_or_default()
    }
}

impl App {
    /// A página na tela contou o que a pessoa preencheu.
    pub(super) fn on_form_state(&mut self, id: TabId, form: FormState) {
        let Some(t) = self.tabs.get_mut(id) else {
            return;
        };
        let doc = t.history.shown_entry().doc;
        let url = t.history.shown_url().to_string();
        if let Some(c) = t.content.as_mut() {
            c.forms.put(doc, &url, form);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(v: &str) -> FormState {
        FormState(vec![("text|a|0".into(), v.into())])
    }

    #[test]
    fn a_form_only_goes_back_to_its_own_page() {
        let mut f = Forms::default();
        f.put(7, "https://a.test/f#x", form("oi"));
        let mut take = |doc, url: &str, refill| {
            f.refill = refill;
            f.take(doc, url)
        };
        assert_eq!(take(7, "https://a.test/f", true), form("oi"));
        assert_eq!(take(7, "https://a.test/f", false), FormState::default());
        assert_eq!(take(7, "https://b.test/f", true), FormState::default());
        assert_eq!(take(8, "https://a.test/f", true), FormState::default());
    }

    #[test]
    fn old_pages_are_forgotten() {
        let mut f = Forms::default();
        for i in 1..=30 {
            f.put(i, "https://a.test/", form("x"));
        }
        f.put(30, "https://a.test/", FormState::default());
        assert_eq!(f.pages.len(), MAX_PAGES - 1);
        assert_eq!(f.pages[0].doc, 11);
    }
}
