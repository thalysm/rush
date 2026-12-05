//! Parser HTML do Rush: tokenizador próprio + construtor de árvore simplificado.
//!
//! O construtor segue a ideia dos "insertion modes" da especificação HTML de
//! forma reduzida: cria `html`/`head`/`body` implícitos, fecha `p`, `li`,
//! `dt/dd`, células de tabela e cabeçalhos automaticamente, trata elementos
//! vazios e ignora fechamentos sem par. Scripting é tratado como desativado,
//! então o conteúdo de `<noscript>` é analisado como HTML normal.

mod entities;
mod tokenizer;

pub use entities::{cp1252, decode as decode_entities};
pub use tokenizer::{Token, Tokenizer};

use rush_dom::{Document, ElementData, NodeData, NodeId};

const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr", "param", "keygen",
];

const HEAD_ELEMENTS: &[&str] = &[
    "base", "link", "meta", "script", "style", "title", "noscript", "template",
];

/// Tags que fecham um `<p>` aberto.
const CLOSES_P: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "ul",
    "li",
    "dd",
    "dt",
    "search",
];

const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];

#[derive(PartialEq, Eq, Clone, Copy)]
enum Mode {
    BeforeHtml,
    InHead,
    AfterHead,
    InBody,
}

struct Builder {
    doc: Document,
    stack: Vec<NodeId>,
    html: Option<NodeId>,
    head: Option<NodeId>,
    body: Option<NodeId>,
    mode: Mode,
    saw_doctype: bool,
}

/// Analisa um documento HTML completo.
pub fn parse(html: &str) -> Document {
    let mut b = Builder {
        doc: Document::new(),
        stack: Vec::with_capacity(32),
        html: None,
        head: None,
        body: None,
        mode: Mode::BeforeHtml,
        saw_doctype: false,
    };
    for tok in Tokenizer::new(html) {
        b.token(tok);
    }
    b.ensure_body();
    b.doc.quirks = !b.saw_doctype;
    b.doc
}

impl Builder {
    fn current(&self) -> NodeId {
        *self.stack.last().unwrap_or(&NodeId::ROOT)
    }

    fn current_tag(&self) -> Option<&str> {
        self.stack.last().and_then(|&n| self.doc.tag(n))
    }

    fn ensure_html(&mut self) -> NodeId {
        if let Some(h) = self.html {
            return h;
        }
        let h = self.doc.create_element("html");
        self.doc.append(NodeId::ROOT, h);
        self.stack.clear();
        self.stack.push(h);
        self.html = Some(h);
        if self.mode == Mode::BeforeHtml {
            self.mode = Mode::InHead;
        }
        h
    }

    fn ensure_head(&mut self) -> NodeId {
        let html = self.ensure_html();
        if let Some(h) = self.head {
            return h;
        }
        let h = self.doc.create_element("head");
        self.doc.append(html, h);
        self.head = Some(h);
        if self.body.is_none() {
            self.stack.truncate(1);
            self.stack.push(h);
            self.mode = Mode::InHead;
        }
        h
    }

    fn ensure_body(&mut self) -> NodeId {
        if let Some(b) = self.body {
            return b;
        }
        self.ensure_head();
        let html = self.ensure_html();
        let b = self.doc.create_element("body");
        self.doc.append(html, b);
        self.stack.truncate(1);
        self.stack.push(b);
        self.body = Some(b);
        self.mode = Mode::InBody;
        b
    }

    fn in_foreign(&self) -> bool {
        self.stack
            .iter()
            .any(|&n| matches!(self.doc.tag(n), Some("svg") | Some("math")))
    }

    /// Posição no topo da pilha do elemento `tag`, sem atravessar as tags de `limits`.
    fn find_open(&self, tag: &str, limits: &[&str]) -> Option<usize> {
        for (i, &n) in self.stack.iter().enumerate().rev() {
            let t = self.doc.tag(n)?;
            if t == tag {
                return Some(i);
            }
            if limits.contains(&t) || t == "body" || t == "html" {
                return None;
            }
        }
        None
    }

    fn close_if_open(&mut self, tag: &str, limits: &[&str]) {
        if let Some(i) = self.find_open(tag, limits) {
            self.stack.truncate(i);
        }
    }

    fn token(&mut self, tok: Token) {
        match tok {
            Token::Doctype(name) => {
                if self.mode == Mode::BeforeHtml && self.doc.is_empty() {
                    // Simplificação: qualquer doctype que comece com "html" é padrão.
                    self.saw_doctype = name.trim().to_ascii_lowercase().starts_with("html");
                    let d = self.doc.create(NodeData::Doctype(name.into()));
                    self.doc.append(NodeId::ROOT, d);
                }
            }
            Token::Comment(text) => {
                let parent = self.current();
                let c = self.doc.create(NodeData::Comment(text.into()));
                self.doc.append(parent, c);
            }
            Token::Text(text) => self.text(&text),
            Token::Start {
                name,
                attrs,
                self_closing,
            } => self.start(name, attrs, self_closing),
            Token::End(name) => self.end(&name),
        }
    }

    fn text(&mut self, text: &str) {
        let blank = text.bytes().all(|c| c.is_ascii_whitespace());
        if self.body.is_none() {
            let cur = self.current_tag();
            let in_head_child = matches!(cur, Some(t) if t != "html" && t != "head");
            if !in_head_child {
                if blank {
                    return;
                }
                self.ensure_body();
            }
        }
        let parent = self.current();
        self.doc.append_text(parent, text);
    }

    fn start(&mut self, name: String, attrs: Vec<rush_dom::Attr>, self_closing: bool) {
        match name.as_str() {
            "html" => {
                let h = self.ensure_html();
                if let Some(e) = self.doc.element_mut(h) {
                    for a in attrs {
                        if e.attr(&a.name).is_none() {
                            e.attrs.push(a);
                        }
                    }
                }
                return;
            }
            "head" => {
                self.ensure_head();
                return;
            }
            "body" => {
                let existed = self.body.is_some();
                let b = self.ensure_body();
                if !existed {
                    if let Some(e) = self.doc.element_mut(b) {
                        e.attrs = attrs;
                    }
                }
                return;
            }
            _ => {}
        }

        let to_head = self.body.is_none() && HEAD_ELEMENTS.contains(&name.as_str());
        if to_head {
            let head = self.ensure_head();
            if self.mode == Mode::AfterHead {
                self.stack.truncate(1);
                self.stack.push(head);
            }
        } else {
            self.ensure_body();
            self.implicit_closes(&name);
        }

        let el = self.doc.create(NodeData::Element(ElementData {
            tag: name.as_str().into(),
            attrs,
        }));
        let parent = self.current();
        self.doc.append(parent, el);

        let is_void = VOID.contains(&name.as_str());
        let closes_now = is_void || (self_closing && self.in_foreign());
        if !closes_now {
            self.stack.push(el);
        }
    }

    fn implicit_closes(&mut self, name: &str) {
        if CLOSES_P.contains(&name) {
            self.close_if_open("p", &["button", "table", "td", "th"]);
        }
        match name {
            "li" => self.close_if_open("li", &["ul", "ol", "menu"]),
            "dt" | "dd" => {
                self.close_if_open("dt", &["dl"]);
                self.close_if_open("dd", &["dl"]);
            }
            "option" | "optgroup" => {
                if self.current_tag() == Some("option") {
                    self.stack.pop();
                }
            }
            "tr" => {
                self.close_if_open("td", &["table"]);
                self.close_if_open("th", &["table"]);
                self.close_if_open("tr", &["table"]);
            }
            "td" | "th" => {
                self.close_if_open("td", &["tr", "table"]);
                self.close_if_open("th", &["tr", "table"]);
            }
            "thead" | "tbody" | "tfoot" => {
                for t in ["td", "th", "tr", "thead", "tbody", "tfoot"] {
                    self.close_if_open(t, &["table"]);
                }
            }
            "a" => self.close_if_open("a", &[]),
            "button" => self.close_if_open("button", &[]),
            _ if HEADINGS.contains(&name) => {
                if matches!(self.current_tag(), Some(t) if HEADINGS.contains(&t)) {
                    self.stack.pop();
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, name: &str) {
        match name {
            "html" | "body" => {}
            "head" => {
                if self.current_tag() == Some("head") {
                    self.stack.pop();
                    self.mode = Mode::AfterHead;
                }
            }
            "br" => {
                self.start("br".into(), Vec::new(), false);
            }
            "p" if self.find_open("p", &["button", "table"]).is_none() => {
                // `</p>` sem `<p>` aberto cria um parágrafo vazio (como na especificação).
                self.start("p".into(), Vec::new(), false);
                self.stack.pop();
            }
            _ => {
                if HEADINGS.contains(&name) {
                    // Qualquer `</hN>` fecha o cabeçalho aberto mais próximo.
                    let pos = self.stack.iter().rposition(
                        |&n| matches!(self.doc.tag(n), Some(t) if HEADINGS.contains(&t)),
                    );
                    if let Some(i) = pos {
                        if i > 0 {
                            self.stack.truncate(i);
                        }
                    }
                    return;
                }
                if let Some(i) = self.find_open(name, &[]) {
                    self.stack.truncate(i);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags_under(doc: &Document, id: NodeId) -> Vec<String> {
        doc.element_children(id)
            .map(|c| doc.tag(c).unwrap().to_string())
            .collect()
    }

    #[test]
    fn implicit_structure() {
        let d = parse("<title>Oi</title><p>um<p>dois");
        let html = d.document_element().unwrap();
        assert_eq!(tags_under(&d, html), ["head", "body"]);
        let body = d.body().unwrap();
        assert_eq!(tags_under(&d, body), ["p", "p"]);
        assert_eq!(d.title().as_deref(), Some("Oi"));
    }

    #[test]
    fn lists_and_voids() {
        let d = parse("<ul><li>a<li>b<br>c</ul><img src=x><hr>");
        let body = d.body().unwrap();
        assert_eq!(tags_under(&d, body), ["ul", "img", "hr"]);
        let ul = d.element_children(body).next().unwrap();
        assert_eq!(tags_under(&d, ul), ["li", "li"]);
    }

    #[test]
    fn unmatched_end_tags_are_ignored() {
        let d = parse("<div>a</span>b</div>c");
        let body = d.body().unwrap();
        assert_eq!(d.text_content(body), "abc");
        let div = d.element_children(body).next().unwrap();
        assert_eq!(d.text_content(div), "ab");
    }

    #[test]
    fn table_cells_close() {
        let d = parse("<table><tr><td>1<td>2<tr><td>3</table>");
        let table = d.find_element("table").unwrap();
        let rows: Vec<_> = d
            .descendants(table)
            .filter(|&n| d.is_tag(n, "tr"))
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(tags_under(&d, rows[0]), ["td", "td"]);
    }

    #[test]
    fn style_stays_in_head() {
        let d = parse("<html><head><style>p{color:red}</style></head><body>x</body></html>");
        let head = d.find_element("head").unwrap();
        assert_eq!(tags_under(&d, head), ["style"]);
        assert_eq!(
            d.text_content(d.find_element("style").unwrap()),
            "p{color:red}"
        );
    }

    #[test]
    fn detects_quirks_mode() {
        assert!(parse("<p>x").quirks);
        assert!(!parse("<!DOCTYPE html><p>x").quirks);
        assert!(!parse("<!doctype HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\"><p>x").quirks);
    }
}
