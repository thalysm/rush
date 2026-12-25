//! Construção da árvore como manda o WHATWG HTML (§ 13.2.6). Os resultados
//! esperados foram conferidos com o Edge.

use rush_dom::{ElementData, NodeId};
use rush_html::{parse, parse_fragment_in, parse_with, serialize_children, Options};

const OPTS: Options = Options {
    scripting: false,
    declarative_shadow: false,
};

/// `<body>` da página, serializado.
fn body(html: &str) -> String {
    let d = parse(&format!("<!DOCTYPE html>{html}"));
    let b = d
        .descendants(NodeId::ROOT)
        .find(|&n| d.is_tag(n, "body"))
        .expect("body");
    serialize_children(&d, b)
}

fn check(cases: &[(&str, &str)]) {
    for (html, want) in cases {
        assert_eq!(body(html), *want, "{html}");
    }
}

#[test]
fn agencia_de_adocao() {
    check(&[
        ("<b>1<p>2</b>3</p>", "<b>1</b><p><b>2</b>3</p>"),
        (
            "<a>1<div>2<div>3</a>4</div>5</div>",
            "<a>1</a><div><a>2</a><div><a>3</a>4</div>5</div>",
        ),
        (
            "<p>1<b>2<i>3</b>4</i>5</p>",
            "<p>1<b>2<i>3</i></b><i>4</i>5</p>",
        ),
        (
            "<a href=x>1<a href=y>2</a>",
            "<a href=\"x\">1</a><a href=\"y\">2</a>",
        ),
        ("<p><b>1<p>2", "<p><b>1</b></p><p><b>2</b></p>"),
    ]);
}

#[test]
fn conteudo_solto_em_tabela_sai_dela() {
    check(&[
        (
            "<table>x<tr><td>1</table>",
            "x<table><tbody><tr><td>1</td></tr></tbody></table>",
        ),
        (
            "<table><div>a</div><tr><td>1",
            "<div>a</div><table><tbody><tr><td>1</td></tr></tbody></table>",
        ),
        (
            "<table><tr> <td>1<table><td>2</table>3",
            "<table><tbody><tr> <td>1<table><tbody><tr><td>2</td></tr></tbody></table>3</td></tr></tbody></table>",
        ),
    ]);
}

#[test]
fn listas_titulos_e_select() {
    check(&[
        (
            "<ul><li>1<li>2<ul><li>3</ul><li>4</ul>",
            "<ul><li>1</li><li>2<ul><li>3</li></ul></li><li>4</li></ul>",
        ),
        ("<h1>1<h2>2</h1>3", "<h1>1</h1><h2>2</h2>3"),
        (
            "<select><option>1<option>2</select>",
            "<select><option>1</option><option>2</option></select>",
        ),
        ("<button>1<button>2", "<button>1</button><button>2</button>"),
        ("<pre>\nx</pre>", "<pre>x</pre>"),
    ]);
}

#[test]
fn conteudo_estrangeiro() {
    check(&[
        (
            "<svg viewbox='0 0 1 1'><foreignobject><p>1</p></foreignobject><circle/></svg>2",
            "<svg viewBox=\"0 0 1 1\"><foreignObject><p>1</p></foreignObject><circle></circle></svg>2",
        ),
        ("<svg><g><p>1", "<svg><g></g></svg><p>1</p>"),
        ("<svg><![CDATA[a<b]]></svg>", "<svg>a&lt;b</svg>"),
    ]);
}

#[test]
fn template_guarda_o_conteudo_a_parte() {
    let d = parse("<!DOCTYPE html><template><tr><td>1</td></tr></template>");
    let t = d
        .descendants(NodeId::ROOT)
        .find(|&n| d.is_tag(n, "template"))
        .expect("template");
    assert_eq!(d.children(t).count(), 0);
    let c = d.template_content(t).expect("conteúdo");
    assert_eq!(serialize_children(&d, c), "<tr><td>1</td></tr>");
}

#[test]
fn raiz_de_sombra_declarativa() {
    let html = "<!DOCTYPE html><div><template shadowrootmode=open><p>s</p></template>luz</div>";
    let on = Options {
        declarative_shadow: true,
        ..OPTS
    };
    let d = parse_with(html, on);
    let host = d
        .descendants(NodeId::ROOT)
        .find(|&n| d.is_tag(n, "div"))
        .expect("div");
    let root = d.shadow_root(host).expect("sombra");
    assert_eq!(serialize_children(&d, root), "<p>s</p>");
}

#[test]
fn fragmento_depende_do_contexto() {
    let frag = |tag: &str, html: &str| {
        let ctx = ElementData::new(tag);
        let d = parse_fragment_in(html, &ctx, false, OPTS);
        serialize_children(&d, NodeId::ROOT)
    };
    assert_eq!(frag("tr", "<td>1<td>2"), "<td>1</td><td>2</td>");
    assert_eq!(frag("div", "<td>1<td>2"), "12");
    assert_eq!(frag("textarea", "<b>1"), "&lt;b&gt;1");
}

#[test]
fn entidades_nomeadas() {
    check(&[
        ("&copy;&notin;&not;in&NotEqualTilde;", "©∉¬in≂\u{338}"),
        (
            "<a title='&copy=1&copy;'>&copy=1</a>",
            "<a title=\"&amp;copy=1©\">©=1</a>",
        ),
        ("&#x80;&#0;", "€\u{fffd}"),
    ]);
}

/// A árvore não passa de 512 níveis, sem perder nenhum elemento nem texto.
#[test]
fn arvore_tem_fundo() {
    for tag in ["div", "span", "b", "svg", "ul><li"] {
        let n = 20_000;
        let d = parse(&format!(
            "<!DOCTYPE html>{}fim",
            format!("<{tag}>").repeat(n)
        ));
        let depth = |mut id: NodeId| {
            let mut k = 0;
            while let Some(p) = d.parent(id) {
                id = p;
                k += 1;
            }
            k
        };
        let all: Vec<NodeId> = d.descendants(NodeId::ROOT).collect();
        let deepest = all.iter().map(|&id| depth(id)).max().unwrap();
        assert!((500..=514).contains(&deepest), "{tag}: {deepest}");
        assert!(all.len() > n, "{tag}");
        assert_eq!(d.text_content(NodeId::ROOT), "fim", "{tag}");
    }
    // Fechar as tags volta ao nível certo.
    let (open, close) = ("<div>".repeat(600), "</div>".repeat(600));
    let d = parse(&format!("<!DOCTYPE html>{open}{close}<p id=x>"));
    let p = d.descendants(NodeId::ROOT).find(|&n| d.is_tag(n, "p"));
    assert!(d.is_tag(d.parent(p.unwrap()).unwrap(), "body"));
}
