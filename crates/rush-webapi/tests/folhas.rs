//! Folhas de estilo que vêm de arquivos: `@import` (com condições, um dentro
//! do outro) e `<link>` em shadow roots, no carregamento e criados pelo JS.

use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};

const URL: &str = "https://exemplo.test/pasta/pagina.html";

const FILES: &[(&str, &str)] = &[
    (
        "/css/a.css",
        "@import 'sub/b.css' layer(baixa); @import url(c.css) print;\
         @import 'd.css' screen; .a { top: 1px; background: url(a.png) }",
    ),
    (
        "/css/sub/b.css",
        "@import '../a.css'; .a { top: 2px; left: 2px } .b { background-image: url(b.png) }",
    ),
    ("/css/c.css", ".a { top: 3px !important }"),
    ("/css/d.css", ".a { right: 4px } .a { left: 4px"),
    (
        "/css/s.css",
        ":host { top: 5px } p { left: 5px; background: url(s.png) }",
    ),
];

struct Files;

impl ResourceLoader for Files {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        let path = url.trim_start_matches("https://exemplo.test");
        let css = FILES.iter().find(|f| f.0 == path).ok_or("não existe")?.1;
        Ok(Resource {
            url: url.to_string(),
            status: 200,
            content_type: "text/css".into(),
            body: css.as_bytes().to_vec(),
        })
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

fn open(html: &str) -> (Page, WebRuntime) {
    let mut page = Page::from_html(URL, html, &Files);
    let opts = Options {
        log: Some(Box::new(|m| eprintln!("{m}"))),
        ..Options::default()
    };
    let mut web = WebRuntime::new(&mut page, Arc::new(Files), opts);
    web.run_tasks(&mut page, Duration::from_millis(300));
    (page, web)
}

/// Roda `setup`, espera a rede e confere cada expressão.
fn check(html: &str, setup: &str, cases: &[(&str, &str)]) {
    let (mut p, mut w) = open(html);
    let cs = "function cs(e, k) { return getComputedStyle(e)[k] }";
    for src in [cs, setup] {
        w.eval(&mut p, src).unwrap();
    }
    // As respostas chegam de outra thread, e uma folha pede outra.
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(15));
        w.run_tasks(&mut p, Duration::from_millis(100));
        if w.is_quiet() && w.network_pending() == 0 {
            break;
        }
    }
    for (src, want) in cases {
        let got = w.eval(&mut p, src).unwrap_or_else(|e| panic!("{src}: {e}"));
        assert_eq!(got, *want, "{src}");
    }
}

const A: &[(&str, &str)] = &[
    ("cs(x, 'top')", "1px"),
    // A folha sem camada (d.css, sem a última chave) vence a da camada.
    ("cs(x, 'left')", "4px"),
    ("cs(x, 'right')", "4px"),
    (
        "cs(x, 'backgroundImage')",
        "url(\"https://exemplo.test/css/a.png\")",
    ),
    (
        "cs(y, 'backgroundImage')",
        "url(\"https://exemplo.test/css/sub/b.png\")",
    ),
];
const XY: &str =
    "<style>div{position:absolute}</style><div id=x class=a></div><div id=y class=b></div>";

#[test]
fn imports_when_the_page_loads() {
    check(&format!("<link rel=stylesheet href=/css/a.css>{XY}"), "", A);
    check(&format!("<style>@import '/css/a.css';</style>{XY}"), "", A);
}

#[test]
fn imports_added_by_script() {
    let link = "let l = document.createElement('link'); l.rel = 'stylesheet';
        window.loads = 0; l.onload = () => loads++; l.href = '../css/a.css'; document.head.append(l)";
    check(XY, link, A);
    check(
        XY,
        link,
        &[("loads", "1"), ("l.sheet.cssRules.length > 0", "true")],
    );
    let style = "let s = document.createElement('style'); s.onload = () => window.ok = 1;
        s.textContent = '@import \"/css/a.css\"; #x { bottom: 7px }'; document.head.append(s)";
    check(XY, style, A);
    check(XY, style, &[("cs(x, 'bottom')", "7px"), ("window.ok", "1")]);
    // Um arquivo que não existe não trava nem repete o pedido.
    check(
        XY,
        "let s = document.createElement('style'); s.onerror = () => window.no = 1;
         s.textContent = '@import \"/nada.css\"; #x { bottom: 7px }'; document.head.append(s)",
        &[("cs(x, 'bottom')", "7px"), ("window.no", "1")],
    );
}

#[test]
fn links_in_shadow_roots() {
    let html = "<style>*{position:absolute}</style><div id=h></div><div id=g></div>";
    let setup = "
        for (const e of [h, g]) {
          const r = e.attachShadow({mode: 'open'});
          r.innerHTML = '<style>p{right:1px;left:1px}</style><link rel=stylesheet href=/css/s.css><p>x</p>';
        }
        var p = h.shadowRoot.querySelector('p'), l = h.shadowRoot.querySelector('link');
        var q = g.shadowRoot.querySelector('p')";
    check(
        html,
        setup,
        &[
            (
                "(l.sheet && l.sheet.cssRules.length) + '|' + cs(p, 'left') + p.isConnected",
                "2|5pxtrue",
            ),
            ("cs(h, 'top') + cs(g, 'top')", "5px5px"),
            (
                "cs(p, 'left') + cs(q, 'left') + cs(p, 'right')",
                "5px5px1px",
            ),
            (
                "cs(p, 'backgroundImage')",
                "url(\"https://exemplo.test/css/s.png\")",
            ),
            ("l.sheet.cssRules.length", "2"),
            ("l.media = 'print'; cs(p, 'left')", "1px"),
            ("l.media = 'screen'; cs(p, 'left')", "5px"),
            ("l.disabled = true; cs(p, 'left')", "1px"),
            ("l.disabled = false; cs(p, 'left')", "5px"),
            ("l.sheet.insertRule('p{left:9px}', 2); cs(p, 'left')", "9px"),
            ("cs(q, 'left')", "5px"),
            ("l.remove(); cs(p, 'left') + cs(q, 'left')", "1px5px"),
        ],
    );
    check(
        html,
        "h.attachShadow({mode: 'open'}).innerHTML =
           '<style>@import \"/css/s.css\"; p{right:2px}</style><style media=print>p{right:3px}</style><p>x</p>';
         var p = h.shadowRoot.querySelector('p')",
        &[("cs(p, 'left') + cs(p, 'right') + cs(h, 'top')", "5px2px5px")],
    );
}

#[test]
fn links_in_declarative_shadow_roots() {
    let html = "<style>*{position:absolute}</style><div id=h><template shadowrootmode=open>
        <link rel=stylesheet href=/css/s.css><p>x</p></template></div>";
    check(
        html,
        "var p = h.shadowRoot.querySelector('p')",
        &[
            ("cs(p, 'left') + cs(h, 'top')", "5px5px"),
            ("h.shadowRoot.querySelector('link').sheet !== null", "true"),
        ],
    );
}

#[test]
fn cssom_edits_in_shadow_roots() {
    check(
        "<style>*{position:absolute}</style><div id=h></div>",
        "h.attachShadow({mode: 'open'}).innerHTML =
           '<style>p{left:1px} p{top:1px}</style><style>p{right:1px}</style><p>x</p>';
         var p = h.shadowRoot.querySelector('p'), [a, b] = h.shadowRoot.styleSheets",
        &[
            ("a.deleteRule(0); cs(p, 'left') + cs(p, 'top')", "auto1px"),
            // A ordem é a dos elementos, não a das mudanças.
            ("a.insertRule('p{right:2px}', 0); cs(p, 'right')", "1px"),
            ("b.disabled = true; cs(p, 'right')", "2px"),
            ("b.disabled = false; cs(p, 'right')", "1px"),
            (
                "b.ownerNode.textContent = 'p{top:4px}'; cs(p, 'right') + cs(p, 'top')",
                "2px4px",
            ),
            ("a.ownerNode.remove(); cs(p, 'top')", "4px"),
        ],
    );
}

/// `getComputedStyle` das propriedades lidas da declaração vencedora
/// (`resolved.rs`): folhas do shadow root, `:host`, `::slotted()` e a ordem
/// entre elas e as de fora.
#[test]
fn computed_style_reads_shadow_sheets() {
    check(
        "<style>p { background: url(fora.png) } #h { background: url(h.png); --v: 3px }
           #s { cursor: help } #t { cursor: help !important }</style>
         <div id=h><b id=s></b><b id=t></b></div>",
        "h.attachShadow({mode: 'open'}).innerHTML = `<style>
             :host { background: url(dentro.png); cursor: wait; --w: url(w.png) }
             ::slotted(b) { cursor: move; background: url(slot.png) }
             ::slotted(#t) { cursor: crosshair !important }
             p { background: url(p.png); background: var(--w) }
             p::before { content: '-'; background: url(antes.png) }
           </style><p></p><slot></slot>`;
         var p = h.shadowRoot.querySelector('p'), im = (e, q) => getComputedStyle(e, q).backgroundImage.replace(/.*\\/|\"\\)/g, '')",
        &[
            ("im(h)", "h.png"),
            ("im(p)", "w.png"),
            ("im(p, '::before')", "antes.png"),
            ("im(s)", "slot.png"),
            ("cs(h, 'cursor')", "wait"),
            ("cs(s, 'cursor')", "help"),
            ("cs(t, 'cursor')", "crosshair"),
            ("cs(p, 'cursor')", "wait"),
            ("getComputedStyle(p).getPropertyValue('--v')", "3px"),
        ],
    );
}

#[test]
fn the_texts_to_save_are_the_ones_in_use() {
    let html = "<style id=a>p{color:red}</style><style id=b>i{}</style><style id=c>u{}</style>";
    let (mut p, mut w) = open(html);
    let js = "a.sheet.insertRule('b{color:blue}', 1); b.sheet.disabled = true;
        let s = new CSSStyleSheet(); s.replaceSync('q{top:1px}');
        let off = new CSSStyleSheet(); off.replaceSync('s{top:2px}'); off.disabled = true;
        document.adoptedStyleSheets = [s, off]; ''";
    w.eval(&mut p, js).unwrap();
    let t = w.sheet_texts(&mut p);
    let id = |n: rush_dom::NodeId| p.doc.element(n).unwrap().id().unwrap().to_string();
    assert_eq!(t.edited.len(), 1);
    assert_eq!(id(t.edited[0].0), "a");
    assert!(t.edited[0].1.contains("red") && t.edited[0].1.contains("blue"));
    let off: Vec<String> = t
        .disabled
        .iter()
        .filter(|n| p.doc.is_connected(**n))
        .map(|n| id(*n))
        .collect();
    assert_eq!(off, ["b"]);
    assert!(
        t.adopted.contains("top:1px") && !t.adopted.contains("2px"),
        "{}",
        t.adopted
    );
}
