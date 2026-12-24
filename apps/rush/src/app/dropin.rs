//! Links, arquivos e textos arrastados de outros programas para a janela.
//! A página embaixo do ponteiro responde antes (`pagedrag.rs`). O que ela não
//! quer abre: na barra de endereço, na aba atual; no resto, em abas novas. O
//! sistema entrega pelo [`rush_sys::DropTarget`] de cada janela.

use std::path::Path;

use rush_gfx::Rect;
use rush_sys::{DropEvent, Dropped};

use super::{navigable, App, UserEvent};
use crate::ui::Painter;

/// Abas que um arrasto abre de uma vez, no máximo.
const MAX_TABS: usize = 20;

/// Endereço `file:` de um caminho local.
pub(super) fn file_url(p: &std::path::Path) -> String {
    use std::fmt::Write;
    let s = p.to_string_lossy().replace('\\', "/");
    // Compartilhamento de rede: `//servidor/pasta` leva o servidor.
    let mut o = match s.strip_prefix("//") {
        Some(_) => String::from("file:"),
        None => String::from("file:///"),
    };
    for b in s.bytes() {
        match b {
            b'%' | b'#' | b'?' | b'"' | b'<' | b'>' | 0..=b' ' => {
                let _ = write!(o, "%{b:02X}");
            }
            b if b.is_ascii() => o.push(b as char),
            b => {
                let _ = write!(o, "%{b:02X}");
            }
        }
    }
    o
}

/// Atalho da internet (`.url`): o endereço que ele guarda.
fn internet_shortcut(p: &Path) -> Option<String> {
    let is = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("url"));
    if !is || std::fs::metadata(p).ok()?.len() > 64 * 1024 {
        return None;
    }
    let s = String::from_utf8_lossy(&std::fs::read(p).ok()?).into_owned();
    s.lines()
        .find_map(|l| l.trim().strip_prefix("URL="))
        .map(str::to_string)
}

impl App {
    /// Endereços do que foi solto. Um texto que não é endereço só vale na
    /// barra ou na lista de abas (`search`), como busca.
    fn dropped_urls(&self, d: Dropped, search: bool) -> Vec<String> {
        let mut urls: Vec<String> = match d {
            Dropped::Url(u) => vec![u],
            Dropped::Files(f) => f
                .iter()
                .map(|p| internet_shortcut(p).unwrap_or_else(|| file_url(p)))
                .collect(),
            Dropped::Text(t) => {
                let lines: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                if lines.iter().all(|l| !self.is_search(l)) {
                    lines.iter().map(|l| self.resolve_typed(l)).collect()
                } else if search {
                    let q = lines.join(" ");
                    vec![self.resolve_typed(&q.chars().take(2000).collect::<String>())]
                } else {
                    Vec::new()
                }
            }
        };
        // Vem de fora: as mesmas regras de um link de página (nada de
        // `javascript:` nem de páginas internas).
        urls.retain(|u| navigable(u));
        urls.truncate(MAX_TABS);
        urls
    }

    pub(super) fn on_drop_event(&mut self, ev: DropEvent) {
        match ev {
            DropEvent::Enter(o) => self.drop_entered(o),
            DropEvent::Over(x, y, keys) => self.drop_over(self.screen_to_logical(x, y), keys),
            DropEvent::Leave => self.drop_left(),
            DropEvent::Drop(x, y, keys, what) => {
                self.drop_landed(self.screen_to_logical(x, y), keys, what);
            }
        }
    }

    /// Abre o que foi solto em `at` e a página não quis: na barra de
    /// endereço, na aba atual; no resto, em abas novas.
    pub(super) fn open_dropped(&mut self, what: Dropped, (x, y): (f32, f32)) {
        let g = self.geom();
        let bar = g.panel.is_some() && g.url.contains(x, y);
        let list = !bar && g.panel.is_some_and(|p| p.contains(x, y));
        let mut urls = self.dropped_urls(what, bar || list).into_iter();
        if bar {
            if let Some(u) = urls.next() {
                self.blur_url();
                self.navigate(u);
            }
        }
        let mut first = !bar;
        for u in urls {
            if first {
                self.new_tab(&u, false);
            } else {
                self.new_background_tab(u);
            }
            first = false;
        }
        self.bring_to_front();
    }

    /// Onde vai cair: a barra acesa, ou o contorno do cartão com o aviso.
    pub(super) fn paint_drop_hint(&self, p: &mut Painter) {
        let Some((x, y)) = self.drop_at.filter(|_| self.drop_opens()) else {
            return;
        };
        let th = self.cfg.theme;
        let g = self.geom();
        if g.panel.is_some() && g.url.contains(x, y) {
            p.stroke_rrect(g.url, 10.0, 2.0, th.accent);
            return;
        }
        p.stroke_rrect(g.card, g.m.card_radius, 2.0, th.accent);
        let f = g.m.font(13.0).bold();
        let label = "Solte para abrir em uma nova aba";
        let w = p.measure(label, f) + 28.0;
        let r = Rect::new(g.card.x + (g.card.w - w) / 2.0, g.card.y + 18.0, w, 34.0);
        p.rrect(r, 17.0, th.accent);
        p.text_in(r, r.x + 14.0, label, f, th.on_accent);
    }

    /// Passa a aceitar arrastos nesta janela.
    pub(super) fn accept_drops(&self) -> Option<rush_sys::DropTarget> {
        let w = self.win.as_ref()?;
        let id = w.window.id();
        let proxy = self.proxy.clone();
        let hwnd = super::window_hwnd(&w.window)?;
        rush_sys::DropTarget::new(hwnd, move |ev| {
            let _ = proxy.send_event(UserEvent::Dropped(id, ev));
        })
        .inspect_err(|e| eprintln!("rush: arrastar e soltar indisponível: {e}"))
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_become_file_addresses() {
        let u = |s: &str| file_url(std::path::Path::new(s));
        assert_eq!(u(r"C:\a b\ç#1.html"), "file:///C:/a%20b/%C3%A7%231.html");
        assert_eq!(u(r"\\srv\x\100%.pdf"), "file://srv/x/100%25.pdf");
    }
}
