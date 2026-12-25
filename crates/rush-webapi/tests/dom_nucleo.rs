//! Núcleo do DOM: elementos personalizados, shadow DOM, listas vivas,
//! intervalos, CSSOM, XML e SVG.

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};
use std::sync::Arc;
use std::time::{Duration, Instant};

const URL: &str = "https://exemplo.test/pasta/pagina.html";

struct NoNet;

impl ResourceLoader for NoNet {
    fn fetch(&self, _url: &str) -> Result<Resource, String> {
        Err("sem rede".into())
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

fn page(html: &str) -> (Page, WebRuntime) {
    let mut page = Page::from_html(URL, html, &NoNet);
    let opts = Options {
        log: Some(Box::new(|m| eprintln!("{m}"))),
        ..Options::default()
    };
    let mut web = WebRuntime::new(&mut page, Arc::new(NoNet), opts);
    web.set_image_decoder(Arc::new(rush_image::Decoder));
    (page, web)
}

fn eval(web: &mut WebRuntime, page: &mut Page, src: &str) -> String {
    web.eval(page, src)
        .unwrap_or_else(|e| panic!("eval `{src}` falhou: {e}"))
}

fn pump(
    web: &mut WebRuntime,
    page: &mut Page,
    mut done: impl FnMut(&mut WebRuntime, &mut Page) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !done(web, page) {
        web.run_tasks(page, Duration::from_millis(20));
        web.run_timers(page);
        web.run_animation_frame(page);
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// `eval` de uma lista de `[expressão, esperado]`.
fn check(html: &str, setup: &str, cases: &[(&str, &str)]) {
    let (mut p, mut w) = page(html);
    eval(&mut w, &mut p, setup);
    for (src, want) in cases {
        assert_eq!(eval(&mut w, &mut p, src), *want, "{src}");
    }
}

#[test]
fn elementos_personalizados() {
    check(
        "<x-a id=a k=1></x-a>",
        "globalThis.log = [];
         customElements.define('x-a', class extends HTMLElement {
           static observedAttributes = ['k'];
           #n = 1;
           constructor() { super(); log.push('c'); }
           connectedCallback() { log.push('on' + this.#n); }
           disconnectedCallback() { log.push('off'); }
           attributeChangedCallback(k, a, b) { log.push(k + a + b); }
         }); 0",
        &[
            ("log.join()", "c,knull1,on1"),
            ("log = []; a.setAttribute('k', '2'); a.remove(); log.join()", "k12,off"),
            ("log = []; const b = document.createElement('x-a'); document.body.append(b); log.join()", "c,on1"),
            ("try { customElements.define('x-a', class extends HTMLElement {}) } catch (e) { e.name }", "NotSupportedError"),
        ],
    );
}

#[test]
fn encaixes_e_redirecionamento_de_eventos() {
    let (mut p, mut w) = page("<div id=h><b slot=x id=b>1</b>texto</div>");
    eval(
        &mut w,
        &mut p,
        "globalThis.r = h.attachShadow({ mode: 'open' });
         r.innerHTML = '<slot name=x></slot><slot>padrão</slot><button>k</button>';
         globalThis.trocas = 0; r.addEventListener('slotchange', () => trocas++);
         globalThis.alvos = []; document.addEventListener('oi', (e) => alvos.push(e.target.id, e.composedPath().length > 5)); 0",
    );
    for (src, want) in [
        ("const [s1, s2] = r.querySelectorAll('slot'); s1.assignedElements()[0].id + s2.assignedNodes()[0].data + b.assignedSlot.name", "btextox"),
        ("r.querySelector('slot') instanceof HTMLSlotElement", "true"),
        ("r.querySelector('button').dispatchEvent(new CustomEvent('oi', { bubbles: true, composed: true })); alvos.join()", "h,true"),
        ("b.slot = ''; r.querySelectorAll('slot')[1].assignedElements().length", "1"),
    ] {
        assert_eq!(eval(&mut w, &mut p, src), want, "{src}");
    }
    pump(&mut w, &mut p, |w, p| eval(w, p, "trocas") != "0");
    assert_ne!(eval(&mut w, &mut p, "trocas"), "0");
}

#[test]
fn listas_vivas_e_atributos() {
    check(
        "<ul id=u><li>1<li>2</ul><p id=p class='a b' data-foo-bar=1></p>",
        "globalThis.kids = u.childNodes; globalThis.lis = document.getElementsByTagName('li'); 0",
        &[
            ("kids.length + ',' + lis.length", "2,2"),
            ("u.append(document.createElement('li')); kids.length + ',' + lis.length", "3,3"),
            ("while (kids.length) kids[0].remove(); lis.length", "0"),
            ("u.childNodes === kids", "true"),
            ("p.attributes.length + p.attributes[1].name + p.attributes.id.value + p.attributes.getNamedItem('class').ownerElement.id", "3classpp"),
            ("p.dataset.fooBar + ('fooBar' in p.dataset)", "1true"),
            ("p.getAttributeNode('id') === p.attributes.id", "true"),
            ("String(document.querySelectorAll('p')) + String(u.children)", "[object NodeList][object HTMLCollection]"),
            ("var ps = document.querySelectorAll('p'), n = ps.length, m = --ps.length; [n - m, ps.length - n, !!ps[m]].join()", "1,0,true"),
        ],
    );
}

#[test]
fn percursos_intervalos_e_selecao() {
    check(
        "<div id=d>um<b>dois</b><!--c-->tres</div>",
        "0",
        &[
            ("const t = document.createTreeWalker(d, NodeFilter.SHOW_TEXT); let s = []; while (t.nextNode()) s.push(t.currentNode.data); s.join()", "um,dois,tres"),
            ("const i = document.createNodeIterator(d, NodeFilter.SHOW_COMMENT); i.nextNode().data", "c"),
            ("const r = document.createRange(); r.setStart(d.firstChild, 1); r.setEnd(d.querySelector('b').firstChild, 2); String(r)", "mdo"),
            ("const f = r.cloneContents(); f.childNodes.length + f.textContent", "2mdo"),
            ("r.deleteContents(); d.innerHTML", "u<b>is</b><!--c-->tres"),
            ("const z = getSelection(); z.selectAllChildren(d); z.toString() + z.rangeCount", "uistres1"),
            ("d.firstChild.splitText(1); d.normalize(); d.childNodes.length", "4"),
            ("const x = document.createTextNode('a'); d.replaceChildren(x, 'b'); x.wholeText + x.data", "aba"),
        ],
    );
}

#[test]
fn folhas_de_estilo() {
    check(
        "<style id=s>.a { color: red } @media (min-width: 1px) { .a { margin: 1px } }</style><p id=p class=a></p>",
        "0",
        &[
            ("s.sheet.cssRules.length + s.sheet.cssRules[0].selectorText + s.sheet.cssRules[0].style.color", "2.ared"),
            ("s.sheet.cssRules[1].cssRules[0].cssText", ".a { margin: 1px; }"),
            ("s.sheet.insertRule('.a { color: rgb(0, 0, 255) }', 2); getComputedStyle(p).color", "rgb(0, 0, 255)"),
            ("s.sheet.deleteRule(2); getComputedStyle(p).color", "rgb(255, 0, 0)"),
            ("const c = new CSSStyleSheet(); c.replaceSync('.a { color: lime }'); document.adoptedStyleSheets = [c]; getComputedStyle(p).color", "rgb(0, 255, 0)"),
            ("document.styleSheets.length + String(s.sheet.ownerNode === s)", "1true"),
            // Folha recém-criada: `sheet` já existe (google.com lia antes).
            ("const n = document.createElement('style'); document.head.append(n); n.sheet.cssRules.length", "0"),
        ],
    );
}

#[test]
fn folha_de_impressao_que_vira_de_tela() {
    // `media=print` + `onload="this.media='all'"`; e a que continua só de
    // impressão não vale na tela nem some das folhas.
    let (mut p, mut w) = page(
        "<style id=s media=print>.a { color: rgb(1, 2, 3) }</style><style media=print>.a { color: rgb(9, 9, 9) }</style><p id=p class=a></p>",
    );
    assert_ne!(
        eval(&mut w, &mut p, "getComputedStyle(p).color"),
        "rgb(1, 2, 3)"
    );
    assert_eq!(
        eval(&mut w, &mut p, "s.media = 'all'; getComputedStyle(p).color"),
        "rgb(1, 2, 3)"
    );
    assert_eq!(p.sheets.len(), 2);
    assert!(p.sheets[1].rules[0].media.is_some());
}

#[test]
fn bordas_do_elemento() {
    check(
        "<div id=d style='border: 3px solid; border-left-width: 5px'></div>",
        "0",
        &[("d.clientTop + ',' + d.clientLeft", "3,5")],
    );
}

#[test]
fn xml_e_serializacao() {
    check(
        "",
        "globalThis.x = new DOMParser().parseFromString('<?xml version=\"1.0\"?><r xmlns:k=\"urn:k\"><Item k:id=\"1\"/><![CDATA[<a>]]></r>', 'application/xml'); 0",
        &[
            ("x.documentElement.nodeName + x.getElementsByTagName('Item').length + x.getElementsByTagName('item').length", "r10"),
            ("x.querySelector('Item').getAttributeNS('urn:k', 'id')", "1"),
            ("x.documentElement.lastChild.nodeType + x.documentElement.textContent", "4<a>"),
            ("new XMLSerializer().serializeToString(x.documentElement)", "<r xmlns:k=\"urn:k\"><Item k:id=\"1\"/><![CDATA[<a>]]></r>"),
            ("new DOMParser().parseFromString('<a><b></a>', 'text/xml').getElementsByTagName('parsererror').length", "1"),
            ("x instanceof XMLDocument", "true"),
        ],
    );
}

#[test]
fn svg_e_geometria() {
    check(
        "<svg id=g viewBox='0 0 10 10'><path id=a d='M0 0H10V10'/><rect id=q x=1 y=2 width=3 height=4 /></svg>",
        "0",
        &[
            ("a instanceof SVGPathElement && a.getTotalLength()", "20"),
            ("const pt = a.getPointAtLength(15); pt.x + ',' + pt.y", "10,5"),
            ("q.width.baseVal.value + ',' + g.viewBox.baseVal.width", "3,10"),
            ("const b = q.getBBox(); [b.x, b.y, b.width, b.height].join()", "1,2,3,4"),
            ("new DOMMatrix('translate(5px, 6px) scale(2)').transformPoint(new DOMPoint(1, 1)).x", "7"),
        ],
    );
}

#[test]
fn tabelas_e_formularios() {
    check(
        "<table id=t></table><form id=f><input name=n value=1><input type=radio name=r value=a><input type=radio name=r value=b checked></form>\
         <select id=s><option value=1>um<option value=2 selected>dois</select>",
        "0",
        &[
            ("const c = t.insertRow().insertCell(); c.textContent = 'x'; t.rows.length + t.innerHTML", "1<tbody><tr><td>x</td></tr></tbody>"),
            ("f.elements.n.value + f.elements.r.value + f.length + (f.n === f.elements.n)", "1b3true"),
            ("s.selectedOptions[0].text + s.options.length + s.options[1].index", "dois21"),
            ("s.add(new Option('tres', '3')); s.value = '3'; s.selectedIndex", "2"),
            ("window.f === f && document.forms[0] === f", "true"),
        ],
    );
}

/// Valores extremos viram exceção (ou o que a Web IDL manda), nunca queda.
#[test]
fn extreme_values_do_not_crash() {
    check(
        "<!doctype html><body><canvas id=c></canvas><select id=s><option>a</select>",
        "var t = document.createTextNode('abcdef'), c = document.getElementById('c').getContext('2d');
         var s = document.getElementById('s');
         var tenta = f => { try { return String(f()) } catch (e) { return e.name } };",
        &[
            ("t.substringData(1, Infinity)", ""),
            ("t.substringData(1, -1)", "bcdef"),
            ("t.substringData(1, 1e300)", ""),
            ("t.substringData(-4294967295, 2)", "bc"),
            ("tenta(() => t.substringData(7, 1))", "IndexSizeError"),
            ("tenta(() => t.deleteData(-1, 1))", "IndexSizeError"),
            ("t.replaceData(4, -1, 'x'), t.data", "abcdx"),
            ("tenta(() => c.getImageData(0, 0, 1e5, 1e5))", "RangeError"),
            ("tenta(() => new ImageData(1e5, 1e5))", "RangeError"),
            ("tenta(() => c.getImageData(0, 0, 0, 5))", "IndexSizeError"),
            ("var d = c.getImageData(5, 5, -3, -2); d.width + 'x' + d.height + ' ' + d.data.length", "3x2 24"),
            ("s.length = 1e6, s.length", "1"),
            ("s.length = 20000, s.options.length + ' ' + s.options[19999].parentNode.id", "20000 s"),
            ("s.length = 2, s.options.length + s.options[0].text", "2a"),
        ],
    );
}

/// Pilha esgotada dentro das reações de elementos personalizados: o erro é
/// avisado uma vez por nível, e avisar não esgota a pilha de novo.
#[test]
fn reentrant_custom_elements_end_in_an_error() {
    let run = || {
        rush_webapi::set_stack_budget(12 << 20);
        check(
            "<!doctype html><body>",
            "var erros = 0; onerror = () => { erros++; throw 1 };",
            &[
                (
                    "let n = 0;
                     customElements.define('x-c', class extends HTMLElement {
                       connectedCallback() { if (n++ < 1e5) document.body.append(document.createElement('x-c')) }
                     });
                     document.body.append(document.createElement('x-c')); n > 50 && n < 1e5",
                    "true",
                ),
                // Lá no fundo pode não sobrar pilha nem para avisar; aqui em
                // cima, o aviso volta a chegar.
                ("reportError(1); erros > 0", "true"),
                (
                    "let k = 0;
                     customElements.define('x-n', class extends HTMLElement {
                       constructor() { super(); if (k++ < 1e5) document.createElement('x-n') }
                     });
                     document.createElement('x-n'); k > 50 && k < 1e5",
                    "true",
                ),
                ("1 + 1", "2"),
            ],
        );
    };
    let t = std::thread::Builder::new().stack_size(32 << 20);
    t.spawn(run).unwrap().join().unwrap();
}

/// crates.io lê o feed do blog com `:root > entry`.
#[test]
fn raiz_de_outro_documento() {
    check(
        "<div id=h></div>",
        "globalThis.p = (s, t) => new DOMParser().parseFromString(s, t);
         globalThis.x = p('<feed><entry/><entry><entry/></entry></feed>', 'text/xml');
         globalThis.n = (d, s) => d.querySelectorAll(s).length; 0",
        &[
            ("n(x, ':root > entry') + ',' + n(x, ':root')", "2,1"),
            ("x.documentElement.matches(':root')", "true"),
            ("n(p('<p>a', 'text/html'), ':root > body')", "1"),
            ("n(document.implementation.createHTMLDocument(''), 'html:root')", "1"),
            ("n(x.cloneNode(true), ':root')", "1"),
            ("n(document, ':root')", "1"),
            // Fragmento e shadow root não têm elemento raiz.
            ("(() => { const f = document.createDocumentFragment(); f.append(document.createElement('p')); return n(f, ':root') })()", "0"),
            ("(() => { const s = h.attachShadow({ mode: 'open' }); s.innerHTML = '<p>'; return n(s, ':root') })()", "0"),
            ("(() => { const e = x.documentElement; e.remove(); return e.matches(':root') })()", "false"),
        ],
    );
}

/// Todos têm o endereço da página, mas cada `<script type=module>` escrito
/// nela é um módulo à parte (o player do Vimeo usa três).
#[test]
fn cada_modulo_da_pagina_roda() {
    let (mut p, mut w) = page(
        "<script>globalThis.r = []</script>
         <script type=module>const a = 1; r.push(a); r.push(import.meta.url)</script>
         <script type=module>const a = 2; r.push(a)</script>
         <script type=module>const a = 2; r.push(a)</script>",
    );
    pump(&mut w, &mut p, |w, p| {
        eval(w, p, "globalThis.r && r.length") == "4"
    });
    assert_eq!(eval(&mut w, &mut p, "r.join()"), format!("1,{URL},2,2"));
}

/// Milhares de coleções guardadas ao mesmo tempo: cada uma continua a ser o
/// mesmo objeto, e pedir mais uma não custa varrer todas as outras.
#[test]
fn milhares_de_colecoes_vivas_nao_travam_a_pagina() {
    let (mut p, mut w) = page("<body></body>");
    let t = Instant::now();
    let r = eval(
        &mut w,
        &mut p,
        "(() => { const els = [], kept = []; for (let i = 0; i < 20000; i++) { const e = document.createElement('p'); e.id = 'n' + i; els.push(e); kept.push(e.children, e.attributes); } return els.every((e, i) => e.children === kept[2 * i] && e.attributes === kept[2 * i + 1] && e.attributes[0].value === 'n' + i) + ' ' + kept.length })()",
    );
    assert_eq!(r, "true 40000");
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

/// `DOMTokenList`, `URLSearchParams` e as listas de fora do DOM usam as
/// funções de `Array`, que é o que as bibliotecas conferem.
#[test]
fn listas_da_web_usam_as_funcoes_de_array() {
    check(
        "<body class='a b'></body>",
        "var u = new URL('https://x.test/?a=1&b=2&c=3'), s = ''; u.searchParams.forEach((v, k) => { u.searchParams.delete('b'); s += k + v })",
        &[
            ("['values', 'keys', 'entries', 'forEach', Symbol.iterator].every(k => DOMTokenList.prototype[k] === Array.prototype[k === Symbol.iterator ? 'values' : k])", "true"),
            ("[...document.body.classList].join() + [...document.body.classList.entries()]", "a,b0,a,1,b"),
            ("PluginArray.prototype[Symbol.iterator] === [][Symbol.iterator] && [...navigator.plugins].length === navigator.plugins.length", "true"),
            ("s + ' ' + u.search", "a1c3 ?a=1&c=3"),
            ("[URL.canParse.length, URL.canParse('x', 'https://a.b'), URL.parse('x')].join()", "1,true,"),
            ("try { URL.canParse() } catch (e) { e.name }", "TypeError"),
        ],
    );
}
