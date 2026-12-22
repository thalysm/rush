use super::*;
use rush_dom::NodeId;

const P: &str = "Este é um parágrafo com texto corrido, vírgulas e pontos. Ele tem tamanho \
suficiente para valer como prosa, porque descreve alguma coisa do começo ao fim, com calma.";

fn page(body: &str) -> Document {
    rush_html::parse(&format!(
        "<!doctype html><html lang=pt-BR><head><title>Um título de matéria - Jornal</title>\
         <meta property=og:site_name content=Jornal></head><body>{body}</body></html>"
    ))
}

fn abs(h: &str) -> Option<String> {
    if h.contains(':') {
        Some(h.to_string())
    } else {
        Some(format!("https://a.test/{}", h.trim_start_matches('/')))
    }
}

fn article(extra: &str) -> Article {
    let body = format!(
        "<nav><ul><li><a href=/>Início</a><li><a href=/x>Mundo</a></ul></nav>\
         <main><article><h1>Um título de matéria</h1>\
         <div class='texto'><p>{P}</p><p>{P}</p><p>{P}</p><p>{P}</p>{extra}</div></article>\
         <div class='related'><h2>Leia também</h2><p>{P}</p></div></main>\
         <footer><p>{P}</p></footer>"
    );
    extract(&page(&body), &abs).unwrap()
}

#[test]
fn finds_the_article_and_drops_the_rest() {
    let a = article("");
    assert_eq!(a.title, "Um título de matéria");
    assert_eq!(a.site, "Jornal");
    assert_eq!(a.lang, "pt-BR");
    assert_eq!(a.html.matches("<p>").count(), 4, "{}", a.html);
    assert!(!a.html.contains("Leia também") && !a.html.contains("Início"));
    assert!(
        !a.html.contains("<h2"),
        "o título não se repete: {}",
        a.html
    );
    assert!(a.words > 100 && a.minutes == 1, "{} {}", a.words, a.minutes);
}

#[test]
fn readable_only_for_articles() {
    let long = format!("<article>{}</article>", format!("<p>{P}</p>").repeat(8));
    let d = page(&long);
    assert!(readable(&d, "https://a.test/2026/materia"));
    assert!(!readable(&d, "https://a.test/"), "capa");
    let links =
        "<div><a href=/a>Uma chamada de capa bem comprida, com vírgula e tudo o mais</a></div>";
    assert!(!readable(&page(&links.repeat(60)), "https://a.test/x"));
    assert!(!readable(&page("<p>curto</p>"), "https://a.test/x"));
}

#[test]
fn output_is_a_closed_list() {
    let a = article(
        "<p onclick=x()>Texto <a href='javascript:alert(1)'>perigoso</a> e \
         <a href='/ok' onmouseover=y() style=color:red>bom</a> <span class=z>solto</span>\
         <script>alert(2)</script><style>p{}</style></p>\
         <p><img src='https://a.test/f.jpg' onerror=alert(3) alt='\"><script>x</script>'></p>\
         <form><input name=q><p>formulário longo</p></form>\
         <object data=x></object><svg><a href=x>oi</a></svg>",
    );
    let h = &a.html;
    for bad in [
        "javascript:",
        "onclick",
        "onmouseover",
        "onerror=",
        "<script",
        "<style",
        "<form",
        "<input",
        "<svg",
        "<object",
        "style=",
        "<span",
    ] {
        assert!(!h.contains(bad), "{bad}: {h}");
    }
    assert!(h.contains(r#"<a href="https://a.test/ok">bom</a>"#), "{h}");
    assert!(h.contains("perigoso"), "o texto do link fica");
    assert!(
        h.contains(r#"alt="&quot;&gt;&lt;script&gt;x&lt;/script&gt;""#),
        "{h}"
    );
}

#[test]
fn keeps_code_lists_tables_and_figures() {
    let a = article(
        "<h2 id=cod>Código</h2><div><pre><code><span class=k>fn</span> x() {\n    <b>1</b>\n}</code></pre></div>\
         <ul><li>primeiro item</li><li>segundo <em>item</em></li></ul>\
         <table><tr><th>A<th>B<tr><td>1<td colspan=2>2</table>\
         <figure><img data-src=/foto.jpg src='data:image/gif;base64,R0' width=800 height=600>\
         <figcaption>Legenda <b>boa</b></figcaption></figure>\
         <p>Ver <a href=#cod>acima</a>.</p>\
         <h2>Seção vazia</h2><div class=share><a href=/z>Compartilhar</a></div>",
    );
    let h = &a.html;
    assert!(
        h.contains("<pre><code>fn x() {\n    1\n}</code></pre>"),
        "{h}"
    );
    assert!(
        h.contains("<ul><li>primeiro item</li>\n<li>segundo <em>item</em></li>"),
        "{h}"
    );
    assert!(
        h.contains("<tr><th>A</th><th>B</th></tr><tr><td>1</td><td colspan=\"2\">2</td></tr>"),
        "{h}"
    );
    assert!(
        h.contains(r#"<img src="https://a.test/foto.jpg" width="800" height="600">"#),
        "{h}"
    );
    assert!(
        h.contains("<figcaption>Legenda <strong>boa</strong></figcaption>"),
        "{h}"
    );
    assert!(
        h.contains(r##"<h2 id="r-cod">"##) && h.contains(r##"<a href="#r-cod">"##),
        "{h}"
    );
    assert!(!h.contains("Seção vazia"), "título sem conteúdo sai: {h}");
}

#[test]
fn old_pages_with_line_breaks() {
    let body = format!("<div>{P}<br><br>{P}<br> <br>{P}<br>{P}</div>");
    let a = extract(&page(&body), &abs).unwrap();
    assert_eq!(a.html.matches("<p>").count(), 3, "{}", a.html);
    assert_eq!(a.html.matches("<br>").count(), 1);
}

#[test]
fn class_names_do_not_hide_the_whole_page() {
    let body = format!(
        "<div class='comments widget'>{}</div>",
        format!("<p>{P}</p>").repeat(5)
    );
    assert!(extract(&page(&body), &abs).is_some());
}

#[test]
fn metadata_from_json_ld() {
    let ld = r#"{"@type":"NewsArticle","headline":"T\u00edtulo do JSON","author":[{"@type":"Person","name":"Ana \"Lu\" Dias","url":"x"}],"datePublished": "2026-12-01T10:00:00-03:00"}"#;
    assert_eq!(
        meta::ld_str(ld, "headline").as_deref(),
        Some("Título do JSON")
    );
    let html = format!(
        "<html><head><script type='application/ld+json'>{ld}</script></head><body><article>{}</article>",
        format!("<p>{P}</p>").repeat(4)
    );
    let a = extract(&rush_html::parse(&html), &abs).unwrap();
    assert_eq!(a.title, "Título do JSON");
    assert_eq!(a.byline, "Ana \"Lu\" Dias");
    assert_eq!(a.published, "2026-12-01T10:00:00-03:00");
}

#[test]
fn srcset_picks_the_largest_reasonable() {
    let s = |v| clean::srcset(v);
    assert_eq!(
        s("a.jpg 400w, b.jpg 1200w, c.jpg 4000w").as_deref(),
        Some("b.jpg")
    );
    assert_eq!(s("a.jpg, b.jpg 2x").as_deref(), Some("b.jpg"));
    assert_eq!(
        s("https://x/a,b/c.jpg 2x").as_deref(),
        Some("https://x/a,b/c.jpg")
    );
    assert_eq!(s(""), None);
}

#[test]
fn hostile_depth_is_bounded() {
    let deep = format!("{}{P}{}", "<div>".repeat(5000), "</div>".repeat(5000));
    let _ = extract(&page(&deep), &abs);
    let inline = format!("<p>{}{P}{}</p>", "<b>".repeat(3000), "</b>".repeat(3000));
    let _ = extract(&page(&inline), &abs);
}

#[test]
fn old_table_layout_with_br() {
    let p = "Texto corrido de uma página antiga, com vírgulas, pontos e nenhuma marcação de parágrafo. ".repeat(4);
    let html = format!(
        "<title>Ensaio antigo de teste</title><body><table><tr><td><a href=x>menu</a></td><td><font>{}</font></td></tr></table>",
        [p.as_str(); 6].join("<br><br>")
    );
    let doc = rush_html::parse(&html);
    assert!(readable(&doc, "https://a.com/ensaio.html"));
    let a = extract(&doc, &|u| Some(format!("https://a.com/{u}"))).unwrap();
    assert_eq!(a.html.matches("<p>").count(), 6, "{}", a.html);
    assert!(!a.html.contains("menu"));
}

#[test]
fn dates_in_the_path() {
    assert!(crate::dated("2024/11/28/Rust-1.83.0/"));
    assert!(crate::dated("ba/noticia/2026/12/21/x.html"));
    assert!(!crate::dated("produto/2024/99/x"));
}

#[test]
fn text_inside_shadow_trees() {
    let mut doc = page(&format!(
        "<article><p>{P}</p><p>{P}</p><x-code>de fora</x-code><p>{P}</p></article>\
         <div id=s><pre>let x = 1;</pre><p><slot></slot></p></div>"
    ));
    let find = |d: &Document, f: &dyn Fn(NodeId) -> bool| {
        (0..d.len() as u32).map(NodeId).find(|i| f(*i)).unwrap()
    };
    let host = find(&doc, &|i| doc.is_tag(i, "x-code"));
    let root = find(&doc, &|i| {
        doc.element(i).is_some_and(|e| e.attr("id") == Some("s"))
    });
    doc.detach(root);
    doc.set_shadow_root(host, root);
    let a = extract(&doc, &abs).unwrap();
    assert!(
        a.html.contains("<pre><code>let x = 1;</code></pre>"),
        "{}",
        a.html
    );
    assert!(a.html.contains("de fora"));
}
