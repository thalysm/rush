//! `load` e `error` dos `<img>`: o renderer conta ao JS o que buscou.

use rush_engine::FetchedImage;

use super::{PageState, Renderer};

impl Renderer {
    /// Chegaram estas imagens; `failed` são as chaves que não deram certo.
    pub(super) fn tell_images(&mut self, nav: u64, got: &[FetchedImage], failed: Vec<String>) {
        let Some(p) = self.page.as_mut().filter(|_| nav == self.nav) else {
            return;
        };
        if got.is_empty() && failed.is_empty() {
            return;
        }
        if let Some(js) = p.js.as_mut() {
            let mut list: Vec<_> = failed.into_iter().map(|k| (k, None)).collect();
            list.extend(got.iter().map(|i| {
                let size = (i.picture.width, i.picture.height);
                (i.key.clone(), Some(size))
            }));
            js.web().images_settled(&mut p.page, &list);
        }
    }
}

impl PageState {
    /// As imagens do layout já foram pedidas: as que ele não usa ficam por
    /// conta do JS.
    pub(super) fn leave_images(&mut self) {
        if let Some(js) = self.js.as_mut() {
            js.web()
                .images_wanted(&mut self.page, &self.requested_images);
        }
    }

    /// Imagens que falharam e que a página pôs de novo.
    pub(super) fn retry_images(&mut self) {
        if let Some(js) = self.js.as_mut() {
            for k in js.web().images_again() {
                self.requested_images.remove(&k);
            }
        }
    }
}
