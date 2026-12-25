//! Fontes da web pedidas depois da carga: as que o texto novo usa e as que
//! os scripts pedem por `document.fonts`. Conta à página como terminaram.

use std::panic::AssertUnwindSafe;

use rush_engine::{FontRequest, WebFont};

use super::{Event, Renderer};
use crate::webfonts;

impl Renderer {
    /// Busca `fonts` fora desta thread; a resposta é um [`Event::Fonts`].
    pub(super) fn fetch_fonts(&mut self, fonts: Vec<FontRequest>) {
        let Some(p) = self.page.as_mut().filter(|_| !fonts.is_empty()) else {
            return;
        };
        let keys: Vec<String> = fonts.iter().map(FontRequest::key).collect();
        p.requested_images.extend(keys.iter().cloned());
        if let Some(js) = p.js.as_mut() {
            js.web().fonts_loading(keys.iter().cloned());
        }
        self.fonts.expect_web_fonts(
            p.font_owner,
            fonts.iter().map(|f| (f.key(), f.desc.clone())),
        );
        let (nav, loader, tx) = (self.nav, self.guard.clone(), self.tx.clone());
        let spawned = std::thread::Builder::new()
            .name("rush-dyn-fonts".into())
            .spawn(move || {
                let fonts = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    rush_engine::fetch_fonts(&fonts, &*loader)
                }))
                .unwrap_or_default();
                let _ = tx.send(Event::Fonts {
                    nav,
                    fonts,
                    asked: Some(keys),
                });
            });
        if spawned.is_ok() {
            p.pending_images += 1;
        }
    }

    /// Atende o que os scripts pediram a `document.fonts`.
    pub(super) fn queue_fonts(&mut self) {
        let Some(p) = self.page.as_mut() else { return };
        let Some(js) = p.js.as_mut() else { return };
        let work = js.web().take_font_work(&mut p.page);
        p.images_dirty |= work.changed;
        for desc in &work.dropped {
            self.fonts.unregister_web_font(p.font_owner, desc);
        }
        if !work.dropped.is_empty() {
            self.fonts_changed();
        }
        if webfonts::disabled() {
            let failed = work.loads.iter().map(|r| (r.key(), false));
            if let Some(js) = self.page.as_mut().and_then(|p| p.js.as_mut()) {
                js.web().fonts_settled(failed);
            }
            return;
        }
        self.fetch_fonts(work.loads);
    }

    pub(super) fn fonts_arrived(
        &mut self,
        nav: u64,
        fonts: Vec<WebFont>,
        asked: Option<Vec<String>>,
    ) {
        let Some(p) = self.page.as_mut().filter(|_| nav == self.nav) else {
            return;
        };
        let mut done = webfonts::register(&self.fonts, p.font_owner, fonts);
        let n = done.iter().filter(|f| f.1).count();
        p.page.stats.fonts += n;
        match asked {
            Some(keys) => {
                p.pending_images = p.pending_images.saturating_sub(1);
                for k in keys {
                    if !done.iter().any(|d| d.0 == k) {
                        done.push((k, false));
                    }
                }
            }
            None => p.first_fonts.retain(|k| !done.iter().any(|d| d.0 == *k)),
        }
        let failed = done.iter().filter(|f| !f.1).map(|f| f.0.as_str());
        let lost = self.fonts.web_fonts_failed(p.font_owner, failed);
        if let Some(js) = p.js.as_mut() {
            js.web().fonts_settled(done);
        }
        if n > 0 || lost {
            self.fonts_changed();
        }
    }

    /// Outra fonte pode desenhar o texto que já está na tela.
    fn fonts_changed(&mut self) {
        let Some(p) = self.page.as_mut() else { return };
        if let Some(js) = p.js.as_mut() {
            js.web().layout_inputs_changed();
        }
        if let Some(l) = p.live.as_mut() {
            l.invalidate();
        }
    }

    /// A página acabou de entrar: as fontes pedidas com ela, das quais `early`
    /// já terminaram.
    pub(super) fn first_fonts_asked(&mut self, early: Vec<(String, bool)>) {
        let Some(p) = self.page.as_mut() else { return };
        let fonts = p.requested_images.iter().filter(|k| k.starts_with("font:"));
        p.first_fonts = fonts
            .filter(|k| !early.iter().any(|e| e.0 == **k))
            .cloned()
            .collect();
        if let Some(js) = p.js.as_mut() {
            js.web().fonts_loading(p.first_fonts.iter().cloned());
            js.web().fonts_settled(early);
        }
    }

    /// Acabaram as buscas da carga: a fonte que não chegou não vem mais.
    pub(super) fn first_fonts_done(&mut self) {
        let Some(p) = self.page.as_mut() else { return };
        let failed: Vec<_> = p.first_fonts.drain().map(|k| (k, false)).collect();
        let keys = failed.iter().map(|f| f.0.as_str());
        let lost = self.fonts.web_fonts_failed(p.font_owner, keys);
        if let Some(js) = p.js.as_mut() {
            js.web().fonts_settled(failed);
        }
        if lost {
            self.fonts_changed();
        }
    }
}
