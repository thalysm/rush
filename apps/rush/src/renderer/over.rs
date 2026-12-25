//! O que está sob o ponteiro, para a janela mostrar: o destino do link, a
//! dica (`title`) e o próprio ponteiro (`cursor`).

use super::*;
use rush_dom::{Document, NodeData, NodeId, Ns};

/// Uma dica maior que isto não é uma dica (em caracteres).
const MAX_HINT: usize = 1024;
/// Intervalo entre duas escolhas do ponteiro com ele parado.
const RENEW: Duration = Duration::from_millis(100);

/// A dica de `n`: o `title` mais próximo em volta dele (um vazio desliga os
/// de fora) ou, num SVG, o `<title>`.
fn hint_of(doc: &Document, n: NodeId) -> Option<String> {
    let mut at = Some(n);
    while let Some(n) = at {
        if let Some(e) = doc.element(n) {
            let own = match e.ns {
                Ns::Svg => doc
                    .children(n)
                    .find(|&c| doc.element(c).is_some_and(|c| &*c.tag == "title"))
                    .map(|c| doc.text_content(c).trim().to_string()),
                _ => e.attr("title").map(str::to_string),
            };
            if let Some(t) = own {
                let t: String = t.chars().take(MAX_HINT).collect();
                return (!t.trim().is_empty()).then_some(t);
            }
        }
        at = doc.flat_parent(n);
    }
    None
}

impl Renderer {
    /// O ponteiro está em `at` (`None`: saiu da página).
    pub(super) fn over(&mut self, at: Option<(f32, f32)>) {
        let target = at.and_then(|(x, y)| self.node_at(x, y));
        self.over_node(at, target);
    }

    /// [`Renderer::over`], já sabendo que o elemento em `at` é `target`.
    pub(super) fn over_node(&mut self, at: Option<(f32, f32)>, target: Option<NodeId>) {
        let link = target.and_then(|n| {
            let href = self.href_of(self.link_above(n)?)?;
            self.page.as_ref()?.page.resolve(href, &*self.loader)
        });
        let hint = target.and_then(|n| {
            let doc = &self.page.as_ref()?.page.doc;
            // Um quadro responde pelo que tem dentro.
            let frame = doc.element(n).is_some_and(|e| &*e.tag == "iframe");
            (!frame).then(|| hint_of(doc, n)).flatten()
        });
        let cursor = at.map_or("default", |at| self.cursor_at(target, link.is_some(), at));
        if cursor != self.cursor {
            self.cursor = cursor;
            self.out.send(&ToBrowser::Cursor(cursor.into()));
        }
        self.set_link(link);
        if hint != self.hint {
            self.hint = hint.clone();
            self.out.send(&ToBrowser::Hint(hint));
        }
    }
}

/// `n` tem texto direto dentro?
fn has_text(doc: &Document, n: NodeId) -> bool {
    doc.children(n)
        .any(|c| matches!(doc.data(c), NodeData::Text(t) if !t.trim().is_empty()))
}

impl Renderer {
    /// O `cursor` do CSS em `at`, já sem `auto`.
    fn cursor_at(&mut self, n: Option<NodeId>, link: bool, at: (f32, f32)) -> &'static str {
        let Some(p) = self.page.as_mut() else {
            return "default";
        };
        let dragging = p.sel_dragging;
        let Some(n) = n else {
            return if dragging { "text" } else { "default" };
        };
        let style = p.live.as_ref().and_then(|l| l.styles().get(n));
        if let Some(word) = style.and_then(|s| s.inh().cursor) {
            return word;
        }
        if link {
            return "pointer";
        }
        let doc = &p.page.doc;
        if dragging || rush_webapi::is_contenteditable(doc, n) {
            return "text";
        }
        // Em cima de um texto que dá para selecionar, o de texto.
        if !has_text(doc, n) {
            return "default";
        }
        ensure_text_runs(p, &self.fonts);
        let (x, y) = (at.0, at.1 + p.scroll_y);
        let inside =
            |r: &TextRun| x >= r.x && x < r.x + r.width && y >= r.top && y < r.top + r.height;
        if p.text_runs.iter().any(inside) {
            "text"
        } else {
            "default"
        }
    }

    /// A página mudou debaixo do ponteiro parado: o ponteiro dela também.
    pub(super) fn renew_cursor(&mut self) {
        let gen = self.page.as_ref().map_or(0, |p| p.generation);
        // Numa animação, não a cada quadro: achar o texto custa.
        let due = self.cursor_seen.1.elapsed() >= RENEW;
        if self.mouse.is_some() && self.cursor_seen.0 != gen && due {
            self.cursor_seen = (gen, Instant::now());
            self.over(self.mouse);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_title_is_the_hint() {
        let html = "<div title='fora'><p id=a>x</p><p id=b title=''>x</p>\
            <p id=c title='um&#10;dois'><b id=d>x</b></p>\
            <svg id=e><title>vetor</title><g id=f><title> grupo </title><path id=g /></g></svg></div>\
            <p id=h>x</p>";
        let doc = rush_html::parse(html);
        let at = |id: &str| {
            doc.descendants(NodeId::ROOT)
                .find(|n| doc.element(*n).is_some_and(|e| e.id() == Some(id)))
        };
        let hint = |id: &str| hint_of(&doc, at(id).unwrap());
        assert_eq!(hint("a").as_deref(), Some("fora"));
        assert_eq!(hint("b"), None);
        assert_eq!(hint("d").as_deref(), Some("um\ndois"));
        assert_eq!(hint("e").as_deref(), Some("vetor"));
        assert_eq!(hint("g").as_deref(), Some("grupo"));
        assert_eq!(hint("h"), None);
    }
}
