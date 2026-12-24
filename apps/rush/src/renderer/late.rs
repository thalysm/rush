//! Nova aba: a página chega pronta do navegador, então aparece antes de o
//! ambiente JS nascer (dezenas de ms). O script entra logo depois do
//! primeiro quadro; sem script (janela privada), nem nasce.

use rush_ipc::ToBrowser;

use super::Renderer;
use crate::js::PageJs;

/// O JS de `url` pode esperar a primeira pintura?
pub(super) fn can_wait(url: &str, error: bool) -> bool {
    !error && crate::newtab::is_home(url)
}

impl Renderer {
    /// Chamado a cada volta do laço.
    pub(super) fn attach_late_js(&mut self) {
        let shown = self.perf.first_frame.is_some() || !self.visible;
        if !self.late_js || !shown {
            return;
        }
        self.late_js = false;
        let Some(url) = self.page.as_ref().map(|p| p.page.url.clone()) else {
            return;
        };
        let mut warm = self.warm_js(&url, self.nav, true);
        self.platform.bind(warm.platform_inbox(), warm.waker());
        warm.set_viewport((self.view.width, self.view.height));
        let Some(p) = self.page.as_mut() else { return };
        let mut js = PageJs::attach(warm, &mut p.page);
        self.attach_dialogs(&mut js);
        let Some(p) = self.page.as_mut() else { return };
        match js.install_embedder(&mut p.page, crate::privileged::bootstrap()) {
            Ok(()) => {
                for m in js.take_embedder() {
                    self.out.send(&ToBrowser::Privileged(m));
                }
            }
            Err(e) => eprintln!("rush --renderer: canal interno: {e}"),
        }
        p.js = Some(js);
        p.images_dirty = true;
        crate::navlog::mark(|| "renderer: ambiente JS depois do quadro".into());
        let _ = self.tx.send(super::Event::Js);
    }
}
