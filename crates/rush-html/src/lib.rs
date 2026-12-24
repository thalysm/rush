//! Parser HTML do Rush: tokenizador e construtor de árvore da especificação
//! HTML (§ 13.2), com serialização (§ 13.3).

pub mod encoding;
mod entities;
mod tokenizer;
mod tree;
pub mod xml;

pub use entities::decode as decode_entities;
pub use tree::{can_host_shadow, Options};

use std::borrow::Cow;

use rush_dom::{Document, ElementData, NodeData, NodeId, Ns, Special};
use tokenizer::Raw;
use tree::Builder;

const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];

/// Quebras de linha normalizadas (`\r\n` e `\r` viram `\n`).
fn normalize(src: &str) -> Cow<'_, str> {
    if src.contains('\r') {
        Cow::Owned(src.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(src)
    }
}

/// O nome (estático) de um elemento de texto cru.
fn raw_name(name: &str) -> &'static str {
    const NAMES: &[&str] = &[
        "script", "style", "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript",
    ];
    NAMES.iter().find(|n| **n == name).copied().unwrap_or("")
}

/// Analisa um documento HTML completo, como um navegador com scripts ligados
/// (o conteúdo de `<noscript>` é texto).
pub fn parse(html: &str) -> Document {
    parse_with(
        html,
        Options {
            scripting: true,
            declarative_shadow: true,
        },
    )
}

pub fn parse_with(html: &str, opts: Options) -> Document {
    let mut b = Builder::document(opts);
    b.run(&normalize(html), None);
    b.doc
}

/// Analisa um fragmento HTML no contexto de um `<div>`. Os nós ficam como
/// filhos da raiz do documento devolvido; o chamador os copia para o
/// documento de destino ([`Document::import_children`]).
pub fn parse_fragment(html: &str) -> Document {
    parse_fragment_in(
        html,
        &ElementData::new("div"),
        false,
        Options {
            scripting: true,
            declarative_shadow: false,
        },
    )
}

/// O mesmo com o elemento de contexto (`innerHTML` de uma `<table>` aceita
/// `<tr>`, o de um `<svg>` cria elementos SVG).
pub fn parse_fragment_in(html: &str, ctx: &ElementData, quirks: bool, opts: Options) -> Document {
    // Do contexto só importam o nome, o espaço de nomes e o `encoding` do
    // `annotation-xml`.
    let ctx = ElementData {
        tag: ctx.tag.clone(),
        ns: ctx.ns.clone(),
        source: None,
        typed: None,
        attrs: ctx
            .attrs
            .iter()
            .filter(|a| &*a.name == "encoding")
            .cloned()
            .collect(),
    };
    let (mut b, raw): (Builder, Option<Raw>) = Builder::fragment(ctx, opts);
    b.doc.quirks = quirks;
    b.run(&normalize(html), raw);
    b.finish_fragment()
}

/// Elementos cujo conteúdo é texto cru (não escapado na serialização).
const RAW_SERIALIZE: &[&str] = &[
    "script",
    "style",
    "xmp",
    "iframe",
    "noembed",
    "noframes",
    "plaintext",
    "noscript",
];

fn is_raw(doc: &Document, id: NodeId) -> bool {
    doc.element(id)
        .is_some_and(|e| e.ns == Ns::Html && RAW_SERIALIZE.contains(&&*e.tag))
}

/// Serializa os filhos de `id` (`innerHTML`; o conteúdo, num `<template>`).
pub fn serialize_children(doc: &Document, id: NodeId) -> String {
    let mut out = String::new();
    let raw = is_raw(doc, id);
    let id = doc.template_content(id).unwrap_or(id);
    for c in doc.children(id) {
        serialize_into(doc, c, raw, &mut out);
    }
    out
}

/// Serializa o nó e os descendentes (`outerHTML`).
pub fn serialize_node(doc: &Document, id: NodeId) -> String {
    let mut out = String::new();
    let raw = doc.parent(id).is_some_and(|p| is_raw(doc, p));
    serialize_into(doc, id, raw, &mut out);
    out
}

fn escape_into(s: &str, attr: bool, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attr => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

fn serialize_into(doc: &Document, id: NodeId, raw_parent: bool, out: &mut String) {
    match doc.data(id) {
        NodeData::Text(t) => {
            if raw_parent {
                out.push_str(t);
            } else {
                escape_into(t, false, out);
            }
        }
        NodeData::Comment(c) => {
            let pi = doc.special(id) == Some(Special::Pi);
            out.push_str(if pi { "<?" } else { "<!--" });
            out.push_str(c);
            out.push_str(if pi { ">" } else { "-->" });
        }
        NodeData::Doctype(n) => {
            out.push_str("<!DOCTYPE ");
            out.push_str(rush_dom::doctype_parts(n).0);
            out.push('>');
        }
        NodeData::Document => {
            for c in doc.children(id) {
                serialize_into(doc, c, false, out);
            }
        }
        NodeData::Element(e) => {
            out.push('<');
            let name = e.qualified_name();
            out.push_str(name);
            for a in &e.attrs {
                out.push(' ');
                out.push_str(if e.ns == Ns::Svg {
                    rush_dom::svg_attr_case(&a.name)
                } else {
                    &a.name
                });
                out.push_str("=\"");
                escape_into(&a.value, true, out);
                out.push('"');
            }
            out.push('>');
            if e.ns == Ns::Html && VOID.contains(&&*e.tag) {
                return;
            }
            let raw = is_raw(doc, id);
            let from = doc.template_content(id).unwrap_or(id);
            for c in doc.children(from) {
                serialize_into(doc, c, raw, out);
            }
            out.push_str("</");
            out.push_str(name);
            out.push('>');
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
    fn noscript_in_head_keeps_its_content() {
        let d = parse("<head><noscript><img src=p><div>a</div></noscript><title>t</title></head><body class=c><p>x");
        // Com scripts ligados é só texto: não abre o `<body>` antes da hora.
        assert!(d.find_element("img").is_none());
        let ns = d.find_element("noscript").unwrap();
        assert_eq!(d.tag(d.parent(ns).unwrap()), Some("head"));
        let body = d.find_element("body").unwrap();
        assert_eq!(tags_under(&d, body), ["p"]);
        assert_eq!(d.element(body).unwrap().attr("class"), Some("c"));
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
    fn fragment_and_serialize_round_trip() {
        let src = "<p class=\"a\">um &amp; <b>dois</b></p><img src=\"x.png\" alt=\"&quot;\">texto<!--c-->";
        let f = parse_fragment(src);
        assert_eq!(f.children(NodeId::ROOT).count(), 4);
        assert_eq!(serialize_children(&f, NodeId::ROOT), src);
        // Estrutura implícita não é criada num fragmento.
        let f = parse_fragment("<li>a<li>b");
        assert_eq!(tags_under(&f, NodeId::ROOT), ["li", "li"]);
        let f = parse_fragment("<script>if (a < b) {}</script>");
        assert_eq!(
            serialize_children(&f, NodeId::ROOT),
            "<script>if (a < b) {}</script>"
        );
    }

    #[test]
    fn detects_quirks_mode() {
        assert!(parse("<p>x").quirks);
        assert!(!parse("<!DOCTYPE html><p>x").quirks);
        assert!(!parse("<!doctype HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\"><p>x").quirks);
    }
}
