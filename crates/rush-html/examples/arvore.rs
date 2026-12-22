//! Imprime a árvore de cada caso de um arquivo (separados por `\x01`), no
//! formato dos testes html5lib, para comparar com outro navegador.
use rush_dom::{Document, NodeData, NodeId};

fn dump(d: &Document, id: NodeId, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    let mut kids = id;
    match d.data(id) {
        NodeData::Document => {}
        NodeData::Text(t) => out.push_str(&format!("{pad}\"{t}\"\n")),
        NodeData::Comment(t) if d.special(id) == Some(rush_dom::Special::Pi) => {
            let (a, b) = t.split_once(' ').unwrap_or((t, ""));
            out.push_str(&format!("{pad}<?{a}|{b}>\n"));
        }
        NodeData::Comment(t) => out.push_str(&format!("{pad}<!--{t}-->\n")),
        NodeData::Doctype(t) => out.push_str(&format!(
            "{pad}<!DOCTYPE {}>\n",
            rush_dom::doctype_parts(t).0
        )),
        NodeData::Element(e) => {
            out.push_str(&format!(
                "{pad}<{} {}>",
                e.qualified_name(),
                match e.ns {
                    rush_dom::Ns::Svg => "svg",
                    rush_dom::Ns::MathMl => "math",
                    _ => "html",
                }
            ));
            for a in &e.attrs {
                let n = if e.ns == rush_dom::Ns::Svg {
                    rush_dom::svg_attr_case(&a.name)
                } else {
                    &a.name
                };
                out.push_str(&format!(" {n}={}", a.value));
            }
            out.push('\n');
            if let Some(c) = d.template_content(id) {
                kids = c;
            }
        }
    }
    let next = if matches!(d.data(id), NodeData::Document) {
        depth
    } else {
        depth + 1
    };
    for c in d.children(kids) {
        dump(d, c, next, out);
    }
}

fn main() {
    let p = std::env::args().nth(1).expect("arquivo");
    let src = std::fs::read_to_string(p).unwrap();
    let mut out = String::new();
    for case in src.split('\u{1}') {
        let opts = rush_html::Options {
            scripting: false,
            declarative_shadow: false,
        };
        // `tag\x02html`: fragmento naquele contexto (`svg:g` = SVG).
        let d = match case.split_once('\u{2}') {
            Some((ctx, html)) => {
                let ctx = match ctx.strip_prefix("svg:") {
                    Some(t) => rush_dom::ElementData::new_ns(t, rush_dom::Ns::Svg),
                    None => rush_dom::ElementData::new(ctx),
                };
                rush_html::parse_fragment_in(html, &ctx, false, opts)
            }
            None => rush_html::parse_with(case, opts),
        };
        dump(&d, NodeId::ROOT, 0, &mut out);
        out.push_str(if d.quirks { "Q\u{1}" } else { "S\u{1}" });
    }
    print!("{out}");
}
