//! Página e disco: salvar a página (`Ctrl+S`), abrir um arquivo (`Ctrl+O`) e
//! recarregar passando por cima do que está guardado (`Ctrl+F5`).

use std::sync::mpsc::{self, Receiver, Sender};

use rush_ipc::{SavePage, SavedPage};

use super::panels::bare_host;
use super::*;
use crate::downloads;
use crate::notify::{self, Notice};
use crate::savepage::{Writer, MAX_FILES};
use crate::shortcuts::Action;

/// Quanto se espera pelo próximo arquivo da página.
const PATIENCE: Duration = Duration::from_secs(120);
/// O título da página no nome do arquivo, em caracteres.
const MAX_TITLE: usize = 100;

/// Uma cópia que a página está montando.
struct Saving {
    id: u32,
    host: u64,
    /// Quantos arquivos ainda aceita.
    left: usize,
    files: Sender<SavedPage>,
}

#[derive(Default)]
pub(super) struct PageFiles {
    seq: u32,
    saving: Vec<Saving>,
    /// Atalho que a página pode cancelar, à espera dela, e o número da tecla.
    offered: Option<(Action, TabId, u64)>,
}

/// Nome do HTML: o título da página ou, sem ele, o site.
fn page_name(title: &str, url: &str) -> String {
    let title: String = title.trim().chars().take(MAX_TITLE).collect();
    let name = match title.trim_end_matches(['.', ' ']) {
        "" => bare_host(url),
        t => t.to_string(),
    };
    format!("{}.html", downloads::sanitize_filename(&name))
}

/// Grava o que chega da página; roda fora da thread da janela.
fn write_all(files: Receiver<SavedPage>, mut w: Writer, url: &str) {
    let path = w.path().to_path_buf();
    let failed = |why: &str| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        notify::send(Notice::DownloadDone(name.into(), Some(why.into())));
    };
    loop {
        let Ok(f) = files.recv_timeout(PATIENCE) else {
            return failed("a página não respondeu");
        };
        if !f.name.is_empty() {
            // Um arquivo recusado só falta na cópia; o disco cheio, não.
            if let Err(e) = w.file(&f.name, &f.data) {
                return failed(&e.to_string());
            }
        } else if f.data.is_empty() {
            return failed("não deu para montar a cópia");
        } else {
            // Uma falha ao gravar aparece na lista de downloads.
            let _ = downloads::save_to(url, path, "text/html", &f.data);
            return;
        }
    }
}

impl App {
    /// `Ctrl+S`.
    pub(super) fn save_page(&mut self) {
        if self.tabs.is_empty() || !crate::view_source::available(self.tabs.active().url()) {
            return;
        }
        let t = self.tabs.active();
        let (tab, nav, url) = (t.id, t.nav_seq, t.url().to_string());
        let live = |c: &TabContent| !c.raw && c.host.as_ref().is_some_and(|h| h.alive());
        let name = t
            .content
            .as_ref()
            .is_some_and(live)
            .then(|| page_name(&t.title, &url));
        let (loader, proxy) = (self.loader.clone(), self.proxy.clone());
        self.save_job(move || {
            let Some(name) = name else {
                // Imagem, PDF, texto: o arquivo é o próprio endereço.
                return keep(&loader, &url, None);
            };
            let dir = downloads::lock().dir();
            let kinds = [
                ("Página completa (*.html)", "*.html"),
                ("Só o HTML (*.html)", "*.html"),
            ];
            match rush_sys::save_file_dialog_typed(&name, Some(&dir), &kinds) {
                Some((path, 1)) => keep(&loader, &url, Some(path)),
                Some((path, _)) => {
                    let _ = proxy.send_event(UserEvent::SavePage { tab, nav, path });
                }
                None => {}
            }
        });
    }

    /// A pessoa escolheu onde: a página de `tab` começa a mandar a cópia.
    pub(super) fn save_page_to(&mut self, tab: TabId, nav: u64, path: std::path::PathBuf) {
        let still = self.tabs.get(tab).filter(|t| t.nav_seq == nav);
        let Some(url) = still.map(|t| t.url().to_string()) else {
            let title = "A página não foi salva".into();
            let body = "Ela mudou antes de a cópia começar.".into();
            return self.push_toast(title, body, None, true);
        };
        self.x.files.seq = self.x.files.seq.wrapping_add(1);
        let id = self.x.files.seq;
        let writer = Writer::new(&path);
        let order = ToRenderer::SavePage(SavePage {
            id,
            dir: writer.folder(),
        });
        let Some(h) = self.host_of_tab(tab).filter(|h| h.send(&order)) else {
            return;
        };
        let (host, (tx, rx)) = (h.id, mpsc::channel());
        self.x.files.saving.push(Saving {
            id,
            host,
            // O último é o HTML.
            left: MAX_FILES + 1,
            files: tx,
        });
        self.save_job(move || write_all(rx, writer, &url));
    }

    /// Um arquivo da cópia. Só vale o que se pediu, a quem se pediu.
    pub(super) fn on_saved_page(&mut self, host: u64, f: SavedPage) {
        let all = &mut self.x.files.saving;
        let Some(i) = all.iter().position(|s| s.id == f.id && s.host == host) else {
            return;
        };
        let last = f.name.is_empty();
        all[i].left -= 1;
        let gone = all[i].files.send(f).is_err();
        if last || gone || all[i].left == 0 {
            all.remove(i);
        }
    }

    /// `Ctrl+O`.
    pub(super) fn open_file(&mut self) {
        self.save_job(|| {
            if let Some(p) = rush_sys::open_file_dialog("", false).first() {
                notify::send(Notice::Open(dropin::file_url(p), false));
            }
        });
    }

    /// `Ctrl+F5`: nada do que está guardado serve, nem um Service Worker.
    pub(super) fn reload_fresh(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let t = self.tabs.active_mut();
        let url = t.url().to_string();
        if let Some(c) = t.content.as_mut() {
            c.fresh = Some(url);
        }
        self.reload();
    }

    /// Editores na web têm o próprio `Ctrl+S`: com o teclado na página, a
    /// tecla vai antes para ela, e o atalho só age se ela não o cancelar
    /// ([`App::on_key_free`]).
    pub(super) fn offer_shortcut(&mut self, a: Action) -> bool {
        let page = matches!(a, Action::SavePage | Action::OpenFile)
            && !self.url_focus
            && !self.find.typing()
            && !self.x_has_field()
            && !self.sheet_shown()
            && !self.print_shown()
            && !self.devtools_focused()
            && !self.tabs.is_empty()
            && self
                .host_of_tab(self.tabs.active().id)
                .is_some_and(|h| h.alive());
        if page {
            self.x.files.offered = Some((a, self.tabs.active().id, self.input_seq + 1));
        }
        page
    }

    /// A página de `tab` não quis a tecla `seq`.
    pub(super) fn on_key_free(&mut self, tab: TabId, seq: u64) {
        let hers = |o: &mut (Action, TabId, u64)| (o.1, o.2) == (tab, seq);
        if let Some((a, ..)) = self.x.files.offered.take_if(hers) {
            if self.is_active(tab) {
                self.run_action(a);
            }
        }
    }
}

/// O arquivo como o servidor manda. `path`: já escolhido, ou pergunta.
fn keep(loader: &AppLoader, url: &str, path: Option<std::path::PathBuf>) {
    if url.starts_with("http") {
        match path {
            Some(p) => downloads::start_to(url, p),
            None => downloads::start_as(url, None),
        };
        return;
    }
    // Um arquivo do disco: não é um download, mas aparece como um.
    let Some(path) = path.or_else(|| {
        let dir = downloads::lock().dir();
        rush_sys::save_file_dialog(&downloads::filename_from_url(url), Some(&dir))
    }) else {
        return;
    };
    if let Ok(r) = loader.fetch(url) {
        let _ = downloads::save_to(url, path, &r.content_type, &r.body);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_named_after_the_page() {
        let u = "https://www.loja.test/x?y";
        assert_eq!(page_name("Loja: preços / 2026", u), {
            let n = downloads::sanitize_filename("Loja: preços / 2026");
            format!("{n}.html")
        });
        assert_eq!(page_name("  ", u), "www.loja.test.html");
        assert_eq!(page_name("Fim...", u), "Fim.html");
        assert!(page_name(&"é".repeat(500), u).chars().count() < 120);
    }

    #[test]
    fn a_copy_is_written_file_by_file_with_the_page_at_the_end() {
        let dir = std::env::temp_dir().join(format!("rush-copia-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let send = |name: &str, data: &[u8]| {
            let f = SavedPage {
                id: 1,
                name: name.into(),
                data: data.into(),
            };
            tx.send(f).unwrap();
        };
        send("1-a.png", b"\x89PNGx");
        send("../fora.png", b"\x89PNGx");
        send("", b"<!DOCTYPE html>oi");
        let url = "https://a.test/";
        write_all(rx, Writer::new(&dir.join("p.html")), url);
        assert_eq!(
            std::fs::read(dir.join("p.html")).unwrap(),
            b"<!DOCTYPE html>oi"
        );
        assert!(dir.join("p_arquivos/1-a.png").exists());
        assert!(!dir.join("fora.png").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
