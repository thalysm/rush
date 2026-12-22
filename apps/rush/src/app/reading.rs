//! Modo leitura na janela: o ícone na barra, o `F9` e a troca entre a
//! página e `about:reader`.

use rush_core::TabId;
use rush_ipc::ToRenderer;

use super::App;
use crate::json::Json;
use crate::reader;

impl App {
    /// O ícone aparece em artigos e dentro do próprio modo leitura.
    pub(super) fn reader_shown(&self) -> bool {
        if self.tabs.is_empty() {
            return false;
        }
        let t = self.tabs.active();
        reader::is_reader(t.url()) || t.content.as_ref().is_some_and(|c| c.article)
    }

    /// Entra no modo leitura (o renderer extrai) ou volta para a página.
    pub(super) fn toggle_reader(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let id = self.tabs.active().id;
        let url = self.tabs.active().url().to_string();
        if reader::is_reader(&url) {
            let Some(page) = reader::original(&url) else {
                return;
            };
            let (list, at) = self.tabs.active().history.entries();
            let previous = at.checked_sub(1).and_then(|i| list.get(i));
            if previous.is_some_and(|p| p.split('#').next() == page.split('#').next()) {
                self.back();
            } else {
                self.navigate_tab(id, page, true);
            }
            return;
        }
        if !url.starts_with("http") {
            return;
        }
        if let Some(h) = self.host_of_tab(id) {
            h.send(&ToRenderer::Reader("extract".into()));
        }
    }

    /// Mensagem do modo leitura vinda do renderer da aba.
    pub(super) fn on_reader(&mut self, id: TabId, text: &str) {
        let Ok(m) = Json::parse(text) else { return };
        if let Some(ready) = m.bool("ready") {
            if let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) {
                c.article = ready;
            }
            self.redraw();
            return;
        }
        // O endereço é o que o navegador conhece, não o que o renderer diz.
        let url = self
            .tabs
            .get(id)
            .map(|t| t.url().to_string())
            .filter(|u| u.starts_with("http"));
        let (Some(url), Some(a)) = (url, m.get("article")) else {
            return;
        };
        match reader::store(&url, a) {
            Some(target) => {
                let icon = self
                    .tabs
                    .get_mut(id)
                    .and_then(|t| t.content.as_mut())
                    .and_then(|c| c.favicon.take());
                self.navigate_tab(id, target, true);
                if let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) {
                    c.favicon = icon;
                }
            }
            None => self.push_toast(
                "Modo leitura".into(),
                "Esta página não tem texto corrido suficiente.".into(),
                None,
                false,
            ),
        }
    }
}
