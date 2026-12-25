//! Downloads pedidos pela página: quantos ela pode começar, e os arquivos que
//! ela mesma fez (`blob:`, `data:`), que chegam em pedaços do processo dela.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Sender};
use std::time::Instant;

use rush_core::TabId;
use rush_ipc::{SaveChunk, MAX_SAVE};

use super::App;
use crate::{downloads, permissions};

/// Downloads que um clique (ou tecla) na página rende.
const PER_GESTURE: u32 = 10;

struct Coming {
    id: u32,
    to: Sender<Vec<u8>>,
    got: usize,
}

/// Conta desde o último gesto, por site.
#[derive(Default)]
struct Count {
    gesture: Option<Instant>,
    origin: String,
    n: u32,
}

impl Count {
    /// Mais um pode? Sem nenhum gesto, só o primeiro ("seu download já vai
    /// começar").
    fn passes(&mut self, gesture: Option<Instant>, origin: &str) -> bool {
        if self.gesture != gesture || self.origin != origin {
            *self = Count {
                gesture,
                origin: origin.to_string(),
                n: 0,
            };
        }
        self.n = self.n.saturating_add(1);
        self.n <= if gesture.is_some() { PER_GESTURE } else { 1 }
    }
}

#[derive(Default)]
pub(super) struct Saves {
    /// O arquivo que cada processo de página está mandando.
    coming: HashMap<u64, Coming>,
    counts: HashMap<TabId, Count>,
}

impl App {
    /// A aba pode começar mais um download? Se não, a pessoa fica sabendo.
    pub(super) fn download_passes(&mut self, id: TabId, page: &str) -> bool {
        let gesture = self
            .host_of_tab(id)
            .and_then(|h| crate::policy::last_activation(h.id));
        let origin = permissions::origin_of(page);
        let c = self.x.saves.counts.entry(id).or_default();
        if c.passes(gesture, &origin) {
            return true;
        }
        let limit = if gesture.is_some() { PER_GESTURE } else { 1 };
        if c.n == limit + 1 {
            self.push_toast(
                "Downloads bloqueados".into(),
                format!("{origin} tentou baixar vários arquivos sem você pedir."),
                Some(id),
                true,
            );
            self.redraw();
        }
        false
    }

    /// Um pedaço de um arquivo feito pela página no processo `hid`.
    pub(super) fn on_page_save(&mut self, id: TabId, hid: u64, c: SaveChunk) {
        if c.first {
            // O anterior, se não acabou, termina aqui com erro.
            self.x.saves.coming.remove(&hid);
            let Some(page) = self.tabs.get(id).map(|t| t.url().to_string()) else {
                return;
            };
            if !self.download_passes(id, &page) {
                return;
            }
            let (to, from) = channel();
            let (name, mime) = (c.filename, c.mime);
            // Numa thread: o "salvar como" (se ligado) é modal.
            let _ = std::thread::Builder::new()
                .name("rush-download-page".into())
                .spawn(move || downloads::save_stream(name.as_deref(), &mime, &page, &from));
            let new = Coming {
                id: c.id,
                to,
                got: 0,
            };
            self.x.saves.coming.insert(hid, new);
            self.redraw();
        }
        let Some(s) = self.x.saves.coming.get_mut(&hid).filter(|s| s.id == c.id) else {
            return;
        };
        s.got += c.data.len();
        let ok = s.got <= MAX_SAVE && (c.data.is_empty() || s.to.send(c.data).is_ok());
        if ok && c.last {
            // Vazio: chegou tudo.
            let _ = s.to.send(Vec::new());
        }
        if !ok || c.last {
            self.x.saves.coming.remove(&hid);
        }
    }

    pub(super) fn forget_saves(&mut self, id: TabId) {
        self.x.saves.counts.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_alone_starts_one_download() {
        let mut c = Count::default();
        assert!(c.passes(None, "https://a.test"));
        assert!(!c.passes(None, "https://a.test"));
        assert!(!c.passes(None, "https://a.test"));
        let click = Some(Instant::now());
        for _ in 0..PER_GESTURE {
            assert!(c.passes(click, "https://a.test"));
        }
        assert!(!c.passes(click, "https://a.test"));
        assert!(c.passes(click, "https://b.test"));
    }
}
