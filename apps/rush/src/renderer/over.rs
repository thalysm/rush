//! O que está sob o ponteiro, para a janela mostrar: o destino do link e a
//! dica (`title`).

use super::*;
use rush_dom::{Document, NodeId, Ns};

/// Uma dica maior que isto não é uma dica (em caracteres).
const MAX_HINT: usize = 1024;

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
        let target = at.and_then(|(x, y)| devtools::element_at(self.page.as_ref()?, x, y));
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
        self.set_link(link);
        if hint != self.hint {
            self.hint = hint.clone();
            self.out.send(&ToBrowser::Hint(hint));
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
