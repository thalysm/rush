//! Busca dos desenhos de outros arquivos (`<use href="icones.svg#nome">`).

use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use rush_engine::{Document, SpriteRequest};

use super::{Event, Renderer};

impl Renderer {
    /// Pede os arquivos que a página usa e ainda não foram pedidos.
    pub(super) fn queue_sprites(&mut self) {
        let Some(p) = self.page.as_mut() else { return };
        let reqs = p.page.sprite_requests(&*self.loader, &p.requested_images);
        if reqs.is_empty() {
            return;
        }
        p.requested_images
            .extend(reqs.iter().map(SpriteRequest::key));
        let (nav, loader, tx) = (self.nav, self.loader.clone(), self.tx.clone());
        let fetch = move || {
            let send = |got| {
                let _ = tx.send(Event::Sprite { nav, got });
            };
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
                rush_engine::fetch_sprites(&reqs, &*loader, &mut |f, d| send(Some((f, d))))
            }));
            send(None);
        };
        let spawned = std::thread::Builder::new()
            .name("rush-sprites".into())
            .spawn(fetch);
        if spawned.is_ok() {
            p.pending_images += 1;
        }
    }

    pub(super) fn sprite_arrived(&mut self, nav: u64, got: Option<(String, Arc<Document>)>) {
        let Some(p) = self.page.as_mut().filter(|_| nav == self.nav) else {
            return;
        };
        match got {
            Some((file, doc)) => {
                p.page.add_sprite(&file, doc);
                p.dom_dirty = true;
            }
            None => p.pending_images = p.pending_images.saturating_sub(1),
        }
    }
}
