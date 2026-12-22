//! `innerText`: o texto como aparece na tela (HTML, "rendered text
//! collection steps"), com as quebras que cada caixa exige.

use rush_dom::{NodeData, NodeId};
use rush_style::{ComputedStyle, Display, WhiteSpace};

use crate::state::State;

#[derive(Default)]
struct Out {
    text: String,
    /// Espaço que só entra se vier mais texto na linha.
    space: bool,
    /// Quebras exigidas até o próximo texto.
    breaks: u8,
}

impl Out {
    /// Está no começo de uma linha: espaços somem.
    fn at_start(&self) -> bool {
        self.breaks > 0 || self.text.is_empty() || self.text.ends_with(['\n', '\t'])
    }

    fn need(&mut self, n: u8) {
        self.space = false;
        self.breaks = self.breaks.max(n);
    }

    fn settle(&mut self) {
        if self.breaks > 0 {
            if !self.text.is_empty() {
                for _ in 0..self.breaks {
                    self.text.push('\n');
                }
            }
            self.breaks = 0;
        }
        if std::mem::take(&mut self.space) {
            self.text.push(' ');
        }
    }

    fn put(&mut self, c: char) {
        self.settle();
        self.text.push(c);
    }

    fn add(&mut self, t: &str, ws: WhiteSpace) {
        for c in t.chars() {
            match c {
                '\n' if ws.keeps_newlines() => {
                    self.space = false;
                    self.put('\n');
                }
                ' ' | '\t' | '\n' | '\r' | '\u{c}' if ws.collapses_spaces() => {
                    self.space |= !self.at_start();
                }
                c => self.put(c),
            }
        }
    }
}

/// Elementos cujos filhos não são texto da página.
fn opaque(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "style"
            | "template"
            | "noscript"
            | "textarea"
            | "video"
            | "audio"
            | "canvas"
            | "iframe"
            | "object"
            | "title"
            | "head"
    )
}

fn style(s: &State, n: NodeId) -> Option<&ComputedStyle> {
    s.styles()?.get(n)
}

fn last_of(s: &State, n: NodeId, d: Display) -> bool {
    let mut next = s.doc.next_sibling(n);
    while let Some(x) = next {
        if style(s, x).is_some_and(|c| c.display == d) {
            return false;
        }
        next = s.doc.next_sibling(x);
    }
    true
}

fn walk(s: &State, id: NodeId, own: Option<&ComputedStyle>, out: &mut Out) {
    // Os itens de flex e grid viram blocos.
    let items = own.is_some_and(|c| {
        c.display.is_flex() || matches!(c.display, Display::Grid | Display::InlineGrid)
    });
    let closed =
        s.doc.is_tag(id, "details") && s.doc.element(id).is_some_and(|e| e.attr("open").is_none());
    for n in s.doc.children(id) {
        if closed && !s.doc.is_tag(n, "summary") {
            continue;
        }
        let e = match s.doc.data(n) {
            NodeData::Text(t) => {
                if let Some(c) = own.filter(|c| c.visible) {
                    let t = rush_layout::transform_text(t, c.text_transform);
                    out.add(&t, c.white_space);
                }
                continue;
            }
            NodeData::Element(e) => e,
            _ => continue,
        };
        let tag = &*e.tag;
        let Some(c) = style(s, n).filter(|c| c.display != Display::None && !opaque(tag)) else {
            continue;
        };
        if tag == "br" {
            out.space = false;
            out.put('\n');
            continue;
        }
        let need = if tag == "p" {
            2
        } else if items || matches!(tag, "option" | "optgroup" | "text") {
            1
        } else {
            match c.display {
                // Partes da tabela: o que as separa vem depois de cada uma.
                Display::TableRow | Display::TableCell | Display::TableRowGroup => 0,
                d => u8::from(d.is_block_level()),
            }
        };
        if need > 0 {
            out.need(need);
        }
        walk(s, n, Some(c), out);
        if need > 0 {
            out.need(need);
        }
        match c.display {
            Display::TableCell if !last_of(s, n, Display::TableCell) => {
                out.space = false;
                out.put('\t');
            }
            Display::TableRow | Display::TableRowGroup if !last_of(s, n, c.display) => {
                out.space = false;
                out.put('\n');
            }
            _ => {}
        }
    }
}

pub(crate) fn inner_text(s: &mut State, id: NodeId) -> String {
    if s.doc.is_connected(id) {
        crate::computed::ensure_styles(s);
    }
    let shown = s.doc.is_connected(id)
        && std::iter::successors(Some(id), |&n| s.doc.parent(n))
            .filter(|&n| s.doc.element(n).is_some())
            .all(|n| style(s, n).is_some_and(|c| c.display != Display::None));
    if !shown || s.doc.tag(id).is_some_and(opaque) {
        return s.doc.text_content(id);
    }
    let mut out = Out::default();
    walk(s, id, style(s, id), &mut out);
    out.text
}
