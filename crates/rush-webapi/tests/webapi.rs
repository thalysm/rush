//! Testes de ponta a ponta das Web APIs: uma página em memória, um
//! carregador falso e scripts que escrevem o resultado num global.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{HistoryOp, Options, WebRuntime};

/// Carregador em memória: URL → (tipo, corpo).
struct Fake {
    files: HashMap<String, (&'static str, String)>,
}

impl ResourceLoader for Fake {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        if url.contains("devagar") {
            std::thread::sleep(Duration::from_millis(300));
        }
        match self.files.get(url) {
            Some((ct, body)) => Ok(Resource {
                url: url.to_string(),
                status: 200,
                content_type: ct.to_string(),
                body: body.clone().into_bytes(),
            }),
            None => Ok(Resource {
                url: url.to_string(),
                status: 404,
                content_type: "text/plain".into(),
                body: b"nada".to_vec(),
            }),
        }
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

fn page_with(html: &str, files: &[(&str, &'static str, &str)]) -> (Page, WebRuntime) {
    let loader = Arc::new(Fake {
        files: files
            .iter()
            .map(|(u, ct, b)| (u.to_string(), (*ct, b.to_string())))
            .collect(),
    });
    let mut page = Page::from_html(
        "https://exemplo.test/pasta/index.html",
        html,
        loader.as_ref(),
    );
    let opts = Options {
        log: Some(Box::new(|m| eprintln!("{m}"))),
        ..Options::default()
    };
    let web = WebRuntime::new(&mut page, loader, opts);
    (page, web)
}

/// Roda o laço até ficar quieto (ou 2 s).
fn settle(page: &mut Page, web: &mut WebRuntime) {
    let t0 = std::time::Instant::now();
    loop {
        web.run_tasks(page, Duration::from_secs(1));
        web.run_timers(page);
        web.run_animation_frame(page);
        if web.is_quiet() && web.next_wake_time().is_none() {
            break;
        }
        if t0.elapsed() > Duration::from_secs(2) {
            break;
        }
        if web.network_pending() > 0 {
            web.wait_network(Duration::from_millis(50));
        } else if let Some(t) = web.next_wake_time() {
            let now = web.now();
            web.advance_clock(t - now);
        }
    }
}

/// Como [`settle`], sem adiantar o relógio: com uma mídia tocando sempre há
/// um próximo aviso, e o `settle` a levaria até o fim.
fn settle_now(page: &mut Page, web: &mut WebRuntime) {
    for _ in 0..5 {
        web.run_tasks(page, Duration::from_millis(50));
        web.run_timers(page);
    }
}

fn eval(page: &mut Page, web: &mut WebRuntime, src: &str) -> String {
    match web.eval(page, src) {
        Ok(v) => v,
        Err(e) => panic!("erro JS: {e}\nfonte: {src}"),
    }
}

#[test]
fn wrapper_identity_and_mutation() {
    let (mut page, mut web) = page_with("<body><div id=a><p>x</p></div></body>", &[]);
    settle(&mut page, &mut web);
    let r = eval(
        &mut page,
        &mut web,
        "var a = document.getElementById('a');
         var same = a === document.querySelector('#a') && a.firstChild === a.firstChild
            && a.firstChild.parentNode === a;
         var s = document.createElement('span');
         s.textContent = 'oi';
         a.insertBefore(s, a.firstChild);
         var b = document.createElement('b');
         a.appendChild(b);
         a.removeChild(a.querySelector('p'));
         same + ':' + a.innerHTML + ':' + (a.children.length) + ':' + (s.nextSibling === b)",
    );
    assert_eq!(r, "true:<span>oi</span><b></b>:2:true");
    // O documento da página mudou de verdade.
    let html = rush_html::serialize_node(&page.doc, page.doc.find_element("div").unwrap());
    assert_eq!(html, "<div id=\"a\"><span>oi</span><b></b></div>");
}

#[test]
fn prototype_chain() {
    let (mut page, mut web) = page_with("<body><div></div><svg><circle/></svg></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "var d = document.querySelector('div');
         [d instanceof HTMLDivElement, d instanceof HTMLElement, d instanceof Element,
          d instanceof Node, d instanceof EventTarget,
          document.querySelector('circle') instanceof SVGElement,
          document instanceof Document, window instanceof EventTarget,
          Object.getPrototypeOf(HTMLDivElement.prototype) === HTMLElement.prototype,
          Node.ELEMENT_NODE, d.nodeType, d.tagName].join()",
    );
    assert_eq!(r, "true,true,true,true,true,true,true,true,true,1,1,DIV");
}

#[test]
fn event_capture_and_bubble_order() {
    let (mut page, mut web) = page_with("<body><div id=o><span id=i>x</span></div></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "var log = [];
         var o = document.getElementById('o'), i = document.getElementById('i');
         window.addEventListener('ping', function () { log.push('w-cap'); }, true);
         document.addEventListener('ping', function () { log.push('d-bub'); });
         o.addEventListener('ping', function () { log.push('o-cap'); }, true);
         o.addEventListener('ping', function (e) { log.push('o-bub:' + e.eventPhase); });
         i.addEventListener('ping', function (e) { log.push('i:' + e.eventPhase + ':' + (e.currentTarget === i)); });
         i.addEventListener('ping', function () { log.push('i-once'); }, { once: true });
         var e = new CustomEvent('ping', { bubbles: true, detail: 7 });
         i.dispatchEvent(e);
         i.dispatchEvent(new CustomEvent('ping', { bubbles: false }));
         log.join(' ') + ' | ' + e.detail + ' ' + e.target.id",
    );
    assert_eq!(
        r,
        "w-cap o-cap i:2:true i-once o-bub:3 d-bub w-cap o-cap i:2:true | 7 i"
    );
}

#[test]
fn stop_propagation_and_prevent_default() {
    let (mut page, mut web) = page_with("<body><a id=l href=/x>x</a></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "var l = document.getElementById('l'), seen = [];
         l.addEventListener('click', function (e) { e.preventDefault(); e.stopImmediatePropagation(); seen.push(1); });
         l.addEventListener('click', function () { seen.push(2); });
         document.body.addEventListener('click', function () { seen.push(3); });
         var ok = l.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }));
         ok + ':' + seen.join()",
    );
    assert_eq!(r, "false:1");
}

#[test]
fn timers_and_microtasks_order() {
    let (mut page, mut web) = page_with("<body></body>", &[]);
    eval(
        &mut page,
        &mut web,
        "window.log = [];
         setTimeout(function () { log.push('t1'); Promise.resolve().then(function () { log.push('t1-micro'); }); }, 0);
         setTimeout(function () { log.push('t2'); }, 0);
         setTimeout(function () { log.push('t10'); }, 10);
         queueMicrotask(function () { log.push('micro'); });
         Promise.resolve().then(function () { log.push('promise'); });
         requestAnimationFrame(function (t) { log.push('raf:' + (typeof t)); });
         log.push('sync');",
    );
    settle(&mut page, &mut web);
    let r = eval(&mut page, &mut web, "log.join(' ')");
    assert!(r.starts_with("sync micro promise"), "{r}");
    let t1 = r.find("t1 t1-micro t2").expect(&r);
    let t10 = r.find("t10").expect(&r);
    assert!(t1 < t10, "{r}");
    assert!(r.contains("raf:number"), "{r}");
}

#[test]
fn clear_timeout_and_interval() {
    let (mut page, mut web) = page_with("<body></body>", &[]);
    eval(
        &mut page,
        &mut web,
        "window.n = 0; window.c = 0;
         var t = setTimeout(function () { c++; }, 5); clearTimeout(t);
         var iv = setInterval(function () { if (++n === 3) clearInterval(iv); }, 1);",
    );
    settle(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "n + ':' + c"), "3:0");
}

#[test]
fn mutation_observer_records() {
    let (mut page, mut web) = page_with("<body><ul id=l><li>a</li></ul></body>", &[]);
    eval(
        &mut page,
        &mut web,
        "window.recs = [];
         var l = document.getElementById('l');
         var mo = new MutationObserver(function (rs, obs) {
           rs.forEach(function (r) {
             recs.push(r.type + ':' + (r.attributeName || '') + ':' + r.addedNodes.length + ':' + r.removedNodes.length + ':' + (r.oldValue || ''));
           });
           recs.push(obs === mo);
         });
         mo.observe(l, { childList: true, attributes: true, attributeOldValue: true, subtree: true, characterData: true });
         l.appendChild(document.createElement('li'));
         l.setAttribute('class', 'x');
         l.setAttribute('class', 'y');
         l.firstChild.firstChild.data = 'b';
         l.removeChild(l.firstChild);
         recs.push('sync:' + recs.length);",
    );
    settle(&mut page, &mut web);
    let r = eval(&mut page, &mut web, "recs.join(' ')");
    assert_eq!(
        r,
        "sync:0 childList::1:0: attributes:class:0:0: attributes:class:0:0:x characterData::0:0: childList::0:1: true"
    );
}

#[test]
fn inner_html_round_trip() {
    let (mut page, mut web) = page_with("<body><div id=d></div></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "var d = document.getElementById('d');
         d.innerHTML = '<p class=\"a&amp;b\">1 &lt; 2 &amp; <b>x</b></p><!--c--><br>';
         var first = d.innerHTML;
         d.innerHTML = first;
         [first === d.innerHTML, first, d.firstChild.className, d.childNodes.length,
          d.querySelector('b').textContent, d.outerHTML.length > first.length].join('|')",
    );
    assert_eq!(
        r,
        "true|<p class=\"a&amp;b\">1 &lt; 2 &amp; <b>x</b></p><!--c--><br>|a&b|3|x|true"
    );
}

#[test]
fn inner_html_scripts_do_not_run() {
    let (mut page, mut web) = page_with("<body></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "window.ran = false;
         document.body.innerHTML = '<script>ran = true<\\/script>';
         var s = document.createElement('script');
         s.textContent = 'window.ran2 = 1';
         document.body.appendChild(s);
         ran + ':' + window.ran2",
    );
    assert_eq!(r, "false:1");
}

#[test]
fn query_selector() {
    let (mut page, mut web) = page_with(
        "<body><div class='c x'><p id=p1 class=c>1</p><p>2</p></div><p class=c>3</p></body>",
        &[],
    );
    let r = eval(
        &mut page,
        &mut web,
        "[document.querySelectorAll('.c').length,
          document.querySelector('div > p.c').id,
          document.querySelectorAll('div p').length,
          document.getElementsByClassName('c').length,
          document.getElementsByTagName('p').length,
          document.getElementById('p1').closest('div').className,
          document.getElementById('p1').matches('.c, .nada'),
          document.querySelector('p:not(.c)').textContent,
          document.body.querySelector(':scope > p').textContent].join()",
    );
    assert_eq!(r, "3,p1,2,3,3,c x,true,2,3");
    let err = web
        .eval(&mut page, "document.querySelector('[[')")
        .unwrap_err();
    assert!(err.contains("SyntaxError"), "{err}");
}

#[test]
fn class_list_style_and_dataset() {
    let (mut page, mut web) =
        page_with("<body><div id=d class=a data-foo-bar=1></div></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "var d = document.getElementById('d');
         d.classList.add('b', 'c'); d.classList.remove('a'); d.classList.toggle('c');
         d.style.backgroundColor = 'red'; d.style.setProperty('--x', '3px');
         d.style.marginTop = '4px';
         [d.className, d.getAttribute('style'), d.style.getPropertyValue('--x'),
          d.dataset.fooBar, d.classList.contains('b')].join('|')",
    );
    assert_eq!(
        r,
        "b|background-color: red; --x: 3px; margin-top: 4px;|3px|1|true"
    );
}

#[test]
fn url_and_search_params() {
    let (mut page, mut web) = page_with("<body></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "var u = new URL('../a/b?x=1&y=%20z#h', location.href);
         u.searchParams.append('k', 'v w');
         [u.href, u.pathname, u.searchParams.get('y'), u.host, location.origin,
          new URLSearchParams('a=1&a=2&b=%C3%A9').getAll('a').join('+'),
          new URLSearchParams({q: 'á b'}).toString(),
          URL.canParse('nada')].join('|')",
    );
    assert_eq!(
        r,
        "https://exemplo.test/a/b?x=1&y=+z&k=v+w#h|/a/b| z|exemplo.test|https://exemplo.test|1+2|q=%C3%A1+b|false"
    );
}

/// Um `async` que chega cedo não passa na frente dos scripts que o parser
/// ainda tem de rodar antes dele.
#[test]
fn async_scripts_wait_for_the_parser() {
    let (mut page, mut web) = page_with(
        "<script>window.log = []</script><script src=/cedo.js async></script>\
         <script src=/devagar.js></script><script>log.push('inline')</script>\
         <script src=/tarde.js async></script><script type=module async>log.push('mod')</script>\
         <script>addEventListener('load', () => log.push('load'))</script>",
        &[
            (
                "https://exemplo.test/cedo.js",
                "text/javascript",
                "log.push('cedo')",
            ),
            (
                "https://exemplo.test/devagar.js",
                "text/javascript",
                "log.push('devagar')",
            ),
            (
                "https://exemplo.test/tarde.js",
                "text/javascript",
                "log.push('tarde')",
            ),
        ],
    );
    settle(&mut page, &mut web);
    let r = eval(&mut page, &mut web, "log.join(' ')");
    assert!(r.starts_with("cedo devagar inline "), "{r}");
    assert!(
        r.ends_with(" load") && r.contains("tarde") && r.contains("mod"),
        "{r}"
    );
}

#[test]
fn scripts_order_and_lifecycle() {
    let html = "<head><script src=/a.js defer></script><script src=/b.js></script>\
                <script>log.push('inline:' + document.readyState)</script></head>\
                <body><script src=/c.js async></script></body>";
    let (mut page, mut web) = page_with(
        &format!("<script>window.log = []; document.addEventListener('DOMContentLoaded', function () {{ log.push('dcl') }}); window.addEventListener('load', function () {{ log.push('load:' + document.readyState) }});</script>{html}"),
        &[
            ("https://exemplo.test/a.js", "text/javascript", "log.push('defer')"),
            ("https://exemplo.test/b.js", "text/javascript", "log.push('sync:' + (document.currentScript && document.currentScript.src))"),
            ("https://exemplo.test/c.js", "text/javascript", "log.push('async')"),
        ],
    );
    settle(&mut page, &mut web);
    let r = eval(&mut page, &mut web, "log.join(' ')");
    assert!(
        r.starts_with("sync:https://exemplo.test/b.js inline:loading"),
        "{r}"
    );
    let defer = r.find("defer").expect(&r);
    let dcl = r.find("dcl").expect(&r);
    let load = r.find("load:complete").expect(&r);
    assert!(defer < dcl && dcl < load, "{r}");
    assert!(r.contains("async"), "{r}");
    assert!(web.loaded());
}

#[test]
fn fetch_and_xhr() {
    let (mut page, mut web) = page_with(
        "<body></body>",
        &[(
            "https://exemplo.test/api/x.json",
            "application/json",
            "{\"n\": 41}",
        )],
    );
    eval(
        &mut page,
        &mut web,
        "window.out = [];
         fetch('/api/x.json').then(function (r) { out.push(r.status + ':' + r.ok + ':' + r.headers.get('content-type')); return r.json(); })
           .then(function (j) { out.push('json:' + (j.n + 1)); });
         fetch('/nada').then(function (r) { out.push('404:' + r.ok); });
         var x = new XMLHttpRequest();
         x.open('GET', '/api/x.json');
         x.onload = function () { out.push('xhr:' + x.status + ':' + JSON.parse(x.responseText).n); };
         x.send();",
    );
    settle(&mut page, &mut web);
    let r = eval(&mut page, &mut web, "out.sort().join(' ')");
    assert_eq!(r, "200:true:application/json 404:false json:42 xhr:200:41");
}

#[test]
fn storage_match_media_and_misc() {
    let (mut page, mut web) = page_with("<body></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "localStorage.setItem('a', 1);
         [localStorage.getItem('a'), localStorage.length, localStorage.getItem('z'),
          matchMedia('(min-width: 1000px)').matches, matchMedia('(max-width: 600px)').matches,
          matchMedia('(prefers-color-scheme: dark)').matches,
          btoa('oi'), atob('b2k='), typeof crypto.randomUUID(), navigator.language,
          new TextDecoder().decode(new TextEncoder().encode('ção')),
          getComputedStyle(document.body).display].join('|')",
    );
    assert_eq!(r, "1|1||true|false|false|b2k=|oi|string|pt-BR|ção|block");
    assert_eq!(
        web.take_local_storage(),
        Some(vec![("a".to_string(), "1".to_string())])
    );
}

#[test]
fn computed_style_orders_layers_across_sheets() {
    // A primeira folha declara a ordem; a segunda só preenche as camadas.
    let (mut page, mut web) = page_with(
        "<style>@layer base, topo;</style>\
         <style>@layer topo { p { color: red } } @layer base { p { color: blue } }</style><p>x</p>",
        &[],
    );
    let r = eval(
        &mut page,
        &mut web,
        "getComputedStyle(document.querySelector('p')).color",
    );
    assert_eq!(r, "rgb(255, 0, 0)");
}

#[test]
fn history_push_state() {
    let (mut page, mut web) = page_with("<body></body>", &[]);
    eval(
        &mut page,
        &mut web,
        "window.pops = [];
         window.addEventListener('popstate', function (e) { pops.push(JSON.stringify(e.state) + '@' + location.pathname); });
         history.pushState({n: 1}, '', '/p1');
         history.pushState({n: 2}, '', '/p2?q=1');
         history.back();",
    );
    settle(&mut page, &mut web);
    let r = eval(
        &mut page,
        &mut web,
        "pops.join() + '|' + location.href + '|' + history.length",
    );
    assert_eq!(r, "{\"n\":1}@/p1|https://exemplo.test/p1|3");
    let url = |p: &str| format!("https://exemplo.test{p}");
    assert_eq!(
        web.take_history(),
        [
            HistoryOp::Push(url("/p1")),
            HistoryOp::Push(url("/p2?q=1")),
            HistoryOp::Replace(url("/p1")),
            HistoryOp::Scroll(0.0),
        ]
    );
    // Numa aba, quem anda é o navegador, que conhece as outras entradas.
    web.set_history_around(2, 1);
    let r = eval(
        &mut page,
        &mut web,
        "history.go(-2); history.scrollRestoration = 'manual'; history.length + location.pathname",
    );
    assert_eq!(r, "6/p1");
    assert_eq!(web.take_history(), [HistoryOp::Go(-2)]);
    assert!(web.scroll_manual());
}

/// O que gruda na rolagem é medido (e achado pelo ponto) onde aparece.
#[test]
fn stuck_elements_are_measured_where_they_show() {
    let html = "<style>body{margin:0} div{height:40px} .k{position:sticky;top:0}</style>
        <div style='height:200px'></div><div class=k id=n><b id=b>x</b></div>
        <div id=sc style='height:100px;overflow:auto'><div class=k id=t>t</div><div style='height:900px'></div></div>
        <div style='height:3000px'></div>";
    let (mut page, mut web) = page_with(html, &[]);
    let _ = web.layout(&mut page, 800.0, 600.0, &DummyMeasurer);
    let r = eval(
        &mut page,
        &mut web,
        "const y = e => e.getBoundingClientRect().top, dt = y(t) - y(sc);
         scrollTo(0, 500); sc.scrollTop = 70;
         [y(n), y(b) - y(n), n.offsetTop, document.elementFromPoint(5, 5) === b,
          y(t) - y(sc) - dt, t.offsetTop - sc.offsetTop].join()",
    );
    assert_eq!(r, "0,0,500,true,0,70");
}

#[test]
fn fragments_scroll_and_become_the_target() {
    let css = "html { scroll-padding-top: 50px } h2 { scroll-margin-top: 10px; height: 20px;
               margin: 0 } :target { color: red } body { margin: 0 } div { height: 2000px }";
    let html = format!(
        "<style>{css}</style><a id=l href='#s%C3%A9c'>x</a><div></div><h2 id='séc'>a</h2>
         <a name=velha></a><div></div>"
    );
    let (mut page, mut web) = page_with(&html, &[]);
    let m = DummyMeasurer;
    let _ = web.layout(&mut page, 800.0, 600.0, &m);
    let log = "window.log = []; ['popstate', 'hashchange'].forEach(t => addEventListener(t, e =>
         log.push(t + location.hash)));
         const h = document.querySelector('h2'), cor = () => getComputedStyle(h).color;
         const topo = () => h.getBoundingClientRect().top;";
    eval(&mut page, &mut web, log);
    let r = eval(
        &mut page,
        &mut web,
        "location.href = '#s%C3%A9c'; [location.hash, topo(), cor(), history.length].join()",
    );
    assert_eq!(r, "#s%C3%A9c,60,rgb(255, 0, 0),2");
    settle(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "log.splice(0).join()"),
        "popstate#s%C3%A9c,hashchange#s%C3%A9c"
    );
    // De novo no mesmo: rola, sem entrada nova nem evento.
    let r = eval(
        &mut page,
        &mut web,
        "scrollTo(0, 0); l.click(); [topo(), history.length, document.querySelector(':target').id].join()",
    );
    settle(&mut page, &mut web);
    assert_eq!(r, "60,2,séc");
    assert_eq!(eval(&mut page, &mut web, "log.length"), "0");
    let r = eval(
        &mut page,
        &mut web,
        "location.replace('#velha'); [cor(), scrollY > 1000, history.length].join()",
    );
    assert_eq!(r, "rgb(0, 0, 0),true,2");
    let r = eval(&mut page, &mut web, "location.hash = 'top'; scrollY");
    assert_eq!(r, "0");
    assert!(web.take_nav_requests().is_empty());
}

#[test]
fn dynamic_stylesheet_and_inline_onload() {
    let (mut page, mut web) = page_with(
        "<head><link rel=stylesheet href=/s.css media=print onload=\"this.media='all';window.loaded=1\"></head><body><p>x</p></body>",
        &[("https://exemplo.test/s.css", "text/css", "p { color: rgb(1, 2, 3) }")],
    );
    let base = page.sheets.len();
    settle(&mut page, &mut web);
    // Não carregou no início (media=print); o JS insere outra folha.
    eval(
        &mut page,
        &mut web,
        "var l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '/s.css';
         l.onload = function () { window.loaded2 = 1; };
         document.head.appendChild(l);",
    );
    settle(&mut page, &mut web);
    let r = eval(
        &mut page,
        &mut web,
        "window.loaded2 + ':' + getComputedStyle(document.querySelector('p')).color",
    );
    assert_eq!(r, "1:rgb(1, 2, 3)");
    assert!(page.sheets.len() > base);
}

#[test]
fn detached_nodes_are_collected() {
    let (mut page, mut web) = page_with("<body></body>", &[]);
    eval(
        &mut page,
        &mut web,
        "for (var i = 0; i < 50; i++) { var d = document.createElement('div'); d.innerHTML = '<b>x</b><i>y</i>'; }
         window.keep = document.createElement('section');",
    );
    let before = page.doc.live_nodes();
    web.collect_garbage(&mut page);
    let after = page.doc.live_nodes();
    assert!(after + 100 <= before, "{before} -> {after}");
    // O que o JS ainda alcança continua válido.
    let r = eval(
        &mut page,
        &mut web,
        "keep.tagName + ':' + (document.createElement('p').tagName)",
    );
    assert_eq!(r, "SECTION:P");
}

#[test]
fn language_builtins_present() {
    let (mut page, mut web) = page_with("<body></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "var m = new Map([[1, 'a'], ['1', 'b']]); m.delete(1);
         var s = new Set([1, 2, 2]); var k = {}; var w = new WeakMap(); w.set(k, 3);
         var d = new Date(Date.UTC(2024, 1, 29, 13, 5, 9, 7));
         [m.size, m.get('1'), s.size, w.get(k), Object.keys(k).length,
          d.toISOString(), Date.parse('2026-12-05T10:00:00Z'), typeof Reflect.ownKeys,
          new Proxy({a: 1}, {get: function (t, p) { return t[p] + 1; }}).a].join()",
    );
    assert_eq!(
        r,
        "1,b,2,3,0,2024-02-29T13:05:09.007Z,1796464800000,function,2"
    );
}

#[test]
fn live_attributes_shadow_and_scope() {
    let (mut page, mut web) = page_with("<body><div id=d a=1 b=2><p>x</p></div></body>", &[]);
    let r = eval(
        &mut page,
        &mut web,
        "var d = document.getElementById('d'); var at = d.attributes; var n = 0;
         while (at.length && n < 10) { d.removeAttributeNode(at[0]); n++; }
         var host = document.createElement('span');
         var root = host.attachShadow({mode: 'open'}); root.appendChild(document.createElement('i'));
         [n, d.attributes.length, host.shadowRoot === root, root.childNodes.length,
          root instanceof ShadowRoot, d.querySelectorAll(':scope > p').length,
          document.body.querySelectorAll(':scope > p').length].join()",
    );
    assert_eq!(r, "3,0,true,1,true,1,0");
}

#[test]
fn microtasks_of_a_script_see_current_script() {
    let (mut page, mut web) = page_with(
        "<body><script id=s>window.seen = null; Promise.resolve().then(function () { seen = document.currentScript && document.currentScript.id; });</script></body>",
        &[],
    );
    settle(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "seen"), "s");
}

#[test]
fn animation_frames_follow_the_page_clock() {
    let (mut page, mut web) = page_with(
        "<body><script>window.frames_n = 0; function f() { frames_n++; requestAnimationFrame(f); } requestAnimationFrame(f);</script></body>",
        &[],
    );
    settle(&mut page, &mut web);
    // Com o relógio de verdade, as 50 voltas numa máquina cheia passam de um
    // quadro.
    web.hold_clock();
    web.run_animation_frame(&mut page);
    let before = eval(&mut page, &mut web, "frames_n");
    // Sem o relógio andar, nenhum quadro novo.
    for _ in 0..50 {
        web.run_animation_frame(&mut page);
    }
    let same = eval(&mut page, &mut web, "frames_n");
    web.advance_clock(1000.0);
    web.run_animation_frame(&mut page);
    let after = eval(&mut page, &mut web, "frames_n");
    assert_eq!(before, same);
    assert_eq!(
        after.parse::<u32>().unwrap(),
        same.parse::<u32>().unwrap() + 1
    );
}

struct DummyMeasurer;
impl rush_gfx::TextMeasurer for DummyMeasurer {
    fn advance(&self, text: &str, font: &rush_gfx::FontSpec) -> f32 {
        text.chars().count() as f32 * font.size * 0.5
    }
    fn line_metrics(&self, font: &rush_gfx::FontSpec) -> rush_gfx::LineMetrics {
        rush_gfx::LineMetrics {
            ascent: font.size * 0.8,
            descent: font.size * 0.2,
            line_gap: 0.0,
        }
    }
}

#[test]
fn focus_tab_cycling_and_active_element() {
    let (mut page, mut web) = page_with(
        r#"<body>
            <a id="a1" href="/x">link</a>
            <button id="b1">btn</button>
            <input id="i1" type="text">
            <button id="b_dis" disabled>off</button>
            <div id="d_neg" tabindex="-1">neg</div>
            <div id="d_pos" tabindex="0">pos</div>
            <div id="ce" contenteditable="true">edit</div>
            <script>
                window.log = [];
                for (const id of ['a1', 'b1', 'i1', 'd_pos', 'ce']) {
                    const el = document.getElementById(id);
                    el.addEventListener('focus', () => log.push('f:' + id));
                    el.addEventListener('blur', () => log.push('b:' + id));
                }
            </script>
        </body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let mods = rush_webapi::Modifiers::default();
    let shift = rush_webapi::Modifiers {
        shift: true,
        ..mods
    };

    for expected in ["a1", "b1", "i1", "d_pos", "ce", "a1"] {
        web.key(&mut page, "Tab", "Tab", true, mods);
        assert_eq!(
            eval(&mut page, &mut web, "document.activeElement.id"),
            expected
        );
    }
    web.key(&mut page, "Tab", "Tab", true, shift);
    assert_eq!(eval(&mut page, &mut web, "document.activeElement.id"), "ce");
    assert_eq!(
        eval(&mut page, &mut web, "log.join(',')"),
        "f:a1,b:a1,f:b1,b:b1,f:i1,b:i1,f:d_pos,b:d_pos,f:ce,b:ce,f:a1,b:a1,f:ce"
    );
    assert!(rush_style::focused().is_some());
}

#[test]
fn text_input_editing_caret_and_clipboard() {
    let (mut page, mut web) = page_with(
        r#"<body>
            <input id="inp" type="text" value="hi">
            <input id="pwd" type="password" value="sec">
            <textarea id="ta">a</textarea>
            <script>
                window.events = [];
                const inp = document.getElementById('inp');
                inp.addEventListener('input', () => events.push('input:' + inp.value));
                inp.addEventListener('change', () => events.push('change:' + inp.value));
            </script>
        </body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let mods = rush_webapi::Modifiers::default();
    let ctrl = rush_webapi::Modifiers { ctrl: true, ..mods };

    eval(
        &mut page,
        &mut web,
        "document.getElementById('inp').focus()",
    );
    assert!(web.has_text_focus(&page));

    // Digitar, Backspace, ArrowLeft, Home, Delete, Ctrl+A, Ctrl+C, Paste, Ctrl+X
    web.key_with_text(&mut page, "!", "Digit1", "!", true, false, mods);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('inp').value"),
        "hi!"
    );
    web.key(&mut page, "ArrowLeft", "ArrowLeft", true, mods);
    web.key(&mut page, "Backspace", "Backspace", true, mods);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('inp').value"),
        "h!"
    );
    web.key(&mut page, "Home", "Home", true, mods);
    web.key(&mut page, "Delete", "Delete", true, mods);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('inp').value"),
        "!"
    );

    web.key(&mut page, "a", "KeyA", true, ctrl);
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "document.getElementById('inp').selectionStart"
        ),
        "0"
    );
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "document.getElementById('inp').selectionEnd"
        ),
        "1"
    );
    web.key(&mut page, "c", "KeyC", true, ctrl);
    assert_eq!(web.take_clipboard().as_deref(), Some("!"));
    web.paste(&mut page, "ok");
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('inp').value"),
        "ok"
    );

    // Blur dispara change
    eval(&mut page, &mut web, "document.getElementById('inp').blur()");
    assert!(eval(&mut page, &mut web, "events.join('|')").contains("change:ok"));

    // Password não copia para área de transferência, mas mantém valor no DOM
    eval(
        &mut page,
        &mut web,
        "document.getElementById('pwd').focus()",
    );
    web.key(&mut page, "a", "KeyA", true, ctrl);
    web.key(&mut page, "c", "KeyC", true, ctrl);
    assert_eq!(web.take_clipboard(), None);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('pwd').value"),
        "sec"
    );

    // Textarea insere quebra de linha com Enter
    eval(&mut page, &mut web, "document.getElementById('ta').focus()");
    web.key(&mut page, "Enter", "Enter", true, mods);
    web.key_with_text(&mut page, "b", "KeyB", "b", true, false, mods);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('ta').value"),
        "a\nb"
    );
}

#[test]
fn form_controls_checkbox_radio_range_select_and_label() {
    let (mut page, mut web) = page_with(
        r#"<body style="margin:0">
            <label id="lbl" for="cb" style="display:block;width:100px;height:20px">Check</label>
            <input id="cb" type="checkbox" style="display:block;width:20px;height:20px">
            <input id="r1" type="radio" name="g" value="1">
            <input id="r2" type="radio" name="g" value="2">
            <input id="rng" type="range" min="0" max="10" step="2" value="4">
            <select id="sel">
                <option value="a">A</option>
                <option value="b">B</option>
            </select>
        </body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &DummyMeasurer);
    let mods = rush_webapi::Modifiers::default();

    // Clicar no <label for="cb"> foca e alterna o checkbox
    web.click(&mut page, 10.0, 10.0, rush_webapi::Button::Left, mods);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('cb').checked"),
        "true"
    );
    assert_eq!(eval(&mut page, &mut web, "document.activeElement.id"), "cb");

    // Radio group mutual exclusion via Space
    eval(&mut page, &mut web, "document.getElementById('r1').focus()");
    web.key(&mut page, " ", "Space", true, mods);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('r1').checked"),
        "true"
    );
    eval(&mut page, &mut web, "document.getElementById('r2').focus()");
    web.key(&mut page, " ", "Space", true, mods);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('r1').checked"),
        "false"
    );
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('r2').checked"),
        "true"
    );

    // Range keyboard step
    eval(
        &mut page,
        &mut web,
        "document.getElementById('rng').focus()",
    );
    web.key(&mut page, "ArrowRight", "ArrowRight", true, mods);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('rng').value"),
        "6"
    );

    // Select keyboard cycling
    eval(
        &mut page,
        &mut web,
        "document.getElementById('sel').focus()",
    );
    web.key(&mut page, "ArrowDown", "ArrowDown", true, mods);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('sel').value"),
        "b"
    );
}

#[test]
fn form_submission_get_post_and_prevent_default() {
    let (mut page, mut web) = page_with(
        r#"<body>
            <form id="f_get" action="https://example.com/search" method="get">
                <input id="q" name="q" value="rust lang">
                <input type="checkbox" name="ok" checked>
            </form>
            <form id="f_post" action="https://example.com/login" method="post">
                <input name="user" value="alice">
            </form>
            <form id="f_cancel" action="https://example.com/nope" method="get">
                <input id="c_in" name="x" value="1">
            </form>
            <script>
                document.getElementById('f_cancel').addEventListener('submit', (e) => {
                    e.preventDefault();
                    window.canceled = true;
                });
            </script>
        </body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let mods = rush_webapi::Modifiers::default();

    // Enter em <input> envia o formulário GET
    eval(&mut page, &mut web, "document.getElementById('q').focus()");
    web.key(&mut page, "Enter", "Enter", true, mods);
    let navs = web.take_nav_requests();
    assert_eq!(
        navs,
        vec![rush_webapi::NavRequest::Load {
            url: "https://example.com/search?q=rust+lang&ok=on".into(),
            replace: false,
        }]
    );

    // requestSubmit() no POST envia NavRequest::Post
    eval(
        &mut page,
        &mut web,
        "document.getElementById('f_post').requestSubmit()",
    );
    let navs = web.take_nav_requests();
    assert_eq!(
        navs,
        vec![rush_webapi::NavRequest::Post {
            url: "https://example.com/login".into(),
            content_type: "application/x-www-form-urlencoded".into(),
            body: b"user=alice".to_vec(),
        }]
    );

    // preventDefault() no evento submit cancela a navegação
    eval(
        &mut page,
        &mut web,
        "document.getElementById('c_in').focus()",
    );
    web.key(&mut page, "Enter", "Enter", true, mods);
    assert_eq!(eval(&mut page, &mut web, "window.canceled"), "true");
    assert!(web.take_nav_requests().is_empty());
}

/// O `finish` de uma animação mexe na lista enquanto o quadro a percorre:
/// nada pode ser pulado, descartado nem ressuscitado.
#[test]
fn waapi_finish_callbacks_may_change_the_running_animations() {
    let (mut page, mut web) = page_with(
        "<body><i id=a></i><i id=b></i><i id=c></i><i id=d></i><i id=e></i><i id=f></i></body>",
        &[],
    );
    settle(&mut page, &mut web);
    eval(
        &mut page,
        &mut web,
        r#"
        window.log = [];
        const go = (id, duration) => {
            const an = document.getElementById(id).animate(
                { opacity: [0, 1] }, { duration, easing: 'linear', fill: 'both' });
            an.addEventListener('finish', () => log.push(id));
            return an;
        };
        // `a` se cancela ao terminar (como as bibliotecas de animação fazem).
        const a = go('a', 50);
        a.onfinish = () => a.cancel();
        const b = go('b', 100);
        const c = go('c', 100);
        // `d` vem antes de `e` na lista e é cancelada por ela.
        const d = go('d', 100);
        const e = go('e', 50);
        e.onfinish = () => { d.cancel(); go('f', 100); };
        window.states = () => [b, c, d].map((x) => x.playState).join();
        "#,
    );
    for _ in 0..5 {
        web.advance_clock(60.0);
        web.run_animation_frame(&mut page);
        web.run_tasks(&mut page, Duration::from_millis(50));
    }
    assert_eq!(eval(&mut page, &mut web, "log.join()"), "a,e,b,c,f");
    assert_eq!(
        eval(&mut page, &mut web, "states()"),
        "finished,finished,idle"
    );
}

#[test]
fn waapi_animate_progress_and_cancel() {
    let (mut page, mut web) = page_with(
        r#"<body><div id="box" style="opacity:0"></div></body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    eval(
        &mut page,
        &mut web,
        r#"
        window.done = false;
        window.aborted = false;
        const el = document.getElementById('box');
        window.anim = el.animate(
            [{ opacity: 0 }, { opacity: 1 }],
            { duration: 100, easing: 'linear', fill: 'forwards' }
        );
        window.anim.finished.then(() => { window.done = true; });
        const anim2 = el.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 200 });
        anim2.finished.catch(() => { window.aborted = true; });
        anim2.cancel();
        window.anim2State = anim2.playState;
        "#,
    );
    web.advance_clock(50.0);
    web.run_animation_frame(&mut page);
    let mid: f64 = eval(
        &mut page,
        &mut web,
        "parseFloat(getComputedStyle(document.getElementById('box')).opacity)",
    )
    .parse()
    .unwrap();
    assert!(
        mid > 0.1 && mid < 0.9,
        "progresso intermediário esperado, veio {mid}"
    );
    assert_eq!(eval(&mut page, &mut web, "window.anim2State"), "idle");

    web.advance_clock(60.0);
    web.run_animation_frame(&mut page);
    web.run_tasks(&mut page, std::time::Duration::from_millis(50));
    assert_eq!(
        eval(&mut page, &mut web, "window.anim.playState"),
        "finished"
    );
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "getComputedStyle(document.getElementById('box')).opacity"
        ),
        "1"
    );
    // O atributo é da página: a animação não escreve nele.
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "document.getElementById('box').getAttribute('style')"
        ),
        "opacity:0"
    );
    assert_eq!(eval(&mut page, &mut web, "window.done"), "true");
    assert_eq!(eval(&mut page, &mut web, "window.aborted"), "true");
}

struct FixedMeasurer;
impl rush_engine::TextMeasurer for FixedMeasurer {
    fn advance(&self, text: &str, font: &rush_gfx::FontSpec) -> f32 {
        text.chars().count() as f32 * font.size * 0.5
    }
    fn line_metrics(&self, font: &rush_gfx::FontSpec) -> rush_gfx::LineMetrics {
        rush_gfx::LineMetrics {
            ascent: font.size * 0.8,
            descent: font.size * 0.2,
            line_gap: 0.0,
        }
    }
}

#[test]
fn element_from_point_and_elements_from_point() {
    let (mut page, mut web) = page_with(
        r#"<body style="margin:0">
            <div id="outer" style="width:200px;height:200px">
                <div id="inner" style="width:80px;height:80px"></div>
            </div>
        </body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    assert_eq!(
        eval(&mut page, &mut web, "document.elementFromPoint(20, 20)?.id"),
        "inner"
    );
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "document.elementFromPoint(150, 150)?.id"
        ),
        "outer"
    );
    assert_eq!(
        eval(&mut page, &mut web, "document.elementFromPoint(-5, 10)"),
        "null"
    );
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "document.elementsFromPoint(20, 20).map(e => e.id).filter(Boolean).join(',')"
        ),
        "inner,outer"
    );
}

#[test]
fn intersection_observer_fires_on_scroll() {
    let (mut page, mut web) = page_with(
        r#"<body style="margin:0">
            <div style="height:900px"></div>
            <div id="lazy" style="width:100px;height:100px"></div>
        </body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    eval(
        &mut page,
        &mut web,
        r#"
        window.seen = [];
        const io = new IntersectionObserver((entries) => {
            for (const e of entries) window.seen.push(e.isIntersecting);
        });
        io.observe(document.getElementById('lazy'));
        "#,
    );
    web.run_animation_frame(&mut page);
    assert_eq!(eval(&mut page, &mut web, "window.seen.join(',')"), "false");

    web.scrolled(&mut page, 0.0, 500.0);
    web.advance_clock(50.0);
    web.run_animation_frame(&mut page);
    assert_eq!(
        eval(&mut page, &mut web, "window.seen.join(',')"),
        "false,true"
    );
}

#[test]
fn window_open_requests_new_tab() {
    let (mut page, mut web) = page_with("<body></body>", &[]);
    settle(&mut page, &mut web);
    eval(&mut page, &mut web, "window.open('/other', '_blank')");
    assert_eq!(
        web.take_nav_requests(),
        vec![rush_webapi::NavRequest::Window {
            id: 1,
            url: "https://exemplo.test/other".into(),
            features: String::new(),
        }]
    );
}

/// O fluxo de login com pop-up: abre em branco, navega, espera fechar.
#[test]
fn opened_window_can_be_driven_and_reports_its_end() {
    use rush_webapi::{NavRequest, WindowOp};
    let (mut page, mut web) = page_with("<body></body>", &[]);
    settle(&mut page, &mut web);
    eval(
        &mut page,
        &mut web,
        "var w = window.open('', 'login', 'width=500,height=600');
         w.location.href = '/entrar'; w.focus(); w.close(); window.close();",
    );
    let op = |id, op| NavRequest::WindowOp { id, op };
    assert_eq!(
        web.take_nav_requests(),
        vec![
            NavRequest::Window {
                id: 1,
                url: "about:blank".into(),
                features: "width=500,height=600".into(),
            },
            op(1, WindowOp::Navigate("https://exemplo.test/entrar".into())),
            op(1, WindowOp::Focus),
            op(1, WindowOp::Close),
            op(0, WindowOp::Close),
        ]
    );
    // Mesmo nome: a mesma janela.
    let same = "String(window.open('/b', 'login') === w) + w.closed";
    assert_eq!(eval(&mut page, &mut web, same), "truefalse");
    web.window_closed(&mut page, 1);
    assert_eq!(eval(&mut page, &mut web, "String(w.closed)"), "true");
    let none = "String(window.open('/c', '', 'noopener'))";
    assert_eq!(eval(&mut page, &mut web, none), "null");
}

#[test]
fn script_cache_is_dropped_after_execution_and_gc() {
    let body = "window.ran_big = 42; /* ".to_string() + &"x".repeat(4096) + " */";
    let (mut page, mut web) = page_with(
        "<script src='/big.js'></script>",
        &[(
            "https://exemplo.test/big.js",
            "application/javascript",
            &body,
        )],
    );
    settle(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "window.ran_big"), "42");
    assert_eq!(web.memory(&page).script_cache, 0);
    web.collect_garbage(&mut page);
    assert_eq!(web.memory(&page).script_cache, 0);
}

#[test]
fn window_get_selection_syncs_and_clears() {
    let (mut page, mut web) = page_with("<body><p>Hello world Hello world</p></body>", &[]);
    settle(&mut page, &mut web);

    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().toString()"),
        ""
    );
    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().rangeCount"),
        "0"
    );
    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().isCollapsed"),
        "true"
    );

    // As pontas da seleção chegam como nó e byte: vale a segunda ocorrência.
    let text = page
        .doc
        .descendants(rush_dom::NodeId::ROOT)
        .filter(|&n| matches!(page.doc.data(n), rush_dom::NodeData::Text(_)))
        .last()
        .unwrap();
    web.select_text(
        &mut page,
        "Hello world".to_string(),
        Some(((text, 12), (text, 23))),
    );
    assert_eq!(
        eval(&mut page, &mut web, "getSelection().anchorOffset"),
        "12"
    );
    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().toString()"),
        "Hello world"
    );
    assert_eq!(
        eval(&mut page, &mut web, "document.getSelection().toString()"),
        "Hello world"
    );
    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().rangeCount"),
        "1"
    );
    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().isCollapsed"),
        "false"
    );
    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().type"),
        "Range"
    );

    eval(
        &mut page,
        &mut web,
        "window.getSelection().removeAllRanges()",
    );
    assert!(web.take_selection_cleared());
    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().toString()"),
        ""
    );
    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().rangeCount"),
        "0"
    );

    web.select_text(
        &mut page,
        "world".to_string(),
        Some(((text, 18), (text, 23))),
    );
    eval(&mut page, &mut web, "document.getSelection().empty()");
    assert!(web.take_selection_cleared());
    assert_eq!(
        eval(&mut page, &mut web, "window.getSelection().toString()"),
        ""
    );
}

#[test]
fn html_media_element_playback_and_events() {
    let (mut page, mut web) = page_with(r#"<body><audio id="a" controls></audio></body>"#, &[]);
    settle(&mut page, &mut web);

    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "document.getElementById('a').canPlayType('audio/wav')"
        ),
        // Como o Chrome: sem `codecs`, WAV é "maybe".
        "maybe"
    );
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "document.getElementById('a').canPlayType('audio/mpeg')"
        ),
        "probably"
    );
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "document.getElementById('a').canPlayType('text/plain')"
        ),
        ""
    );

    eval(
        &mut page,
        &mut web,
        r#"
        window.__events = [];
        var a = document.getElementById('a');
        ['loadedmetadata', 'canplay', 'play', 'pause', 'timeupdate', 'ended', 'volumechange'].forEach(function (ev) {
            a.addEventListener(ev, function () { window.__events.push(ev); });
        });
        a.src = 'https://example.com/sound.wav';
        "#,
    );
    settle(&mut page, &mut web);
    // Sem o motor ter aberto o arquivo, não se sabe nada dele.
    assert_eq!(
        eval(&mut page, &mut web, "a.readyState + ' ' + a.duration"),
        "0 NaN"
    );
    let id = web.take_media_commands()[0].0;
    web.apply_media_state(&mut page, id, 4, 10.0, 0.0, true, false, false);
    settle(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "a.readyState"), "4");
    assert_eq!(eval(&mut page, &mut web, "a.duration"), "10");
    assert_eq!(eval(&mut page, &mut web, "a.paused"), "true");
    assert_eq!(
        eval(&mut page, &mut web, "window.__events.join(',')"),
        "loadedmetadata,canplay"
    );

    eval(&mut page, &mut web, "a.volume = 0.5; a.muted = true;");
    settle(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "a.volume"), "0.5");
    assert_eq!(eval(&mut page, &mut web, "a.muted"), "true");
    assert!(eval(&mut page, &mut web, "window.__events.join(',')").contains("volumechange"));

    eval(&mut page, &mut web, "a.play();");
    settle_now(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "a.paused"), "false");
    assert!(eval(&mut page, &mut web, "window.__events.join(',')").contains("play"));

    web.apply_media_state(&mut page, id, 4, 10.0, 2.5, false, false, false);
    settle_now(&mut page, &mut web);
    let t: f64 = eval(&mut page, &mut web, "a.currentTime").parse().unwrap();
    assert!(t >= 2.0, "expected currentTime >= 2.0, got {t}");
    assert!(eval(&mut page, &mut web, "window.__events.join(',')").contains("timeupdate"));

    // Com a página ocupada, os avisos de posição não se acumulam.
    eval(&mut page, &mut web, "window.__events = []");
    for t in [3.0, 3.5, 4.0] {
        web.apply_media_state(&mut page, id, 4, 10.0, t, false, false, false);
    }
    settle_now(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "window.__events.join(',')"),
        "timeupdate"
    );

    eval(&mut page, &mut web, "a.pause();");
    settle_now(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "a.paused"), "true");
    assert!(eval(&mut page, &mut web, "window.__events.join(',')").contains("pause"));

    eval(&mut page, &mut web, "a.currentTime = 9.5; a.play();");
    settle_now(&mut page, &mut web);
    web.apply_media_state(&mut page, id, 4, 10.0, 10.0, true, true, false);
    settle_now(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "a.ended"), "true");
    assert_eq!(eval(&mut page, &mut web, "a.paused"), "true");
    assert!(eval(&mut page, &mut web, "window.__events.join(',')").contains("ended"));
}

#[test]
fn html_media_element_interactive_controls_click() {
    let (mut page, mut web) = page_with(
        r#"<body style="margin:0"><audio id="a" controls src="https://example.com/a.wav"></audio></body>"#,
        &[],
    );
    let id = web.take_media_commands()[0].0;
    web.apply_media_state(&mut page, id, 4, 10.0, 0.0, true, false, false);
    settle_now(&mut page, &mut web);
    let _ = web.layout(&mut page, 400.0, 200.0, &DummyMeasurer);

    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('a').paused"),
        "true"
    );
    // Click Play button (left side of 300x40 bar).
    web.click(
        &mut page,
        18.0,
        20.0,
        rush_webapi::Button::Left,
        rush_webapi::Modifiers::default(),
    );
    settle_now(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('a').paused"),
        "false"
    );

    // Click Pause button (same left-side button).
    web.click(
        &mut page,
        18.0,
        20.0,
        rush_webapi::Button::Left,
        rush_webapi::Modifiers::default(),
    );
    settle_now(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('a').paused"),
        "true"
    );

    use rush_layout::media_ui::{place, MediaUi, Part};
    let ui = MediaUi {
        duration: 10.0,
        ..MediaUi::default()
    };
    let lay = place(rush_gfx::Rect::new(0.0, 0.0, 300.0, 40.0), false, &ui);

    // Click Mute button (right side of 300x40 bar).
    let mute = lay.rect(Part::Mute).unwrap();
    web.click(
        &mut page,
        mute.x + mute.w * 0.5,
        20.0,
        rush_webapi::Button::Left,
        rush_webapi::Modifiers::default(),
    );
    settle_now(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "document.getElementById('a').muted"),
        "true"
    );

    // Click scrub bar at midpoint.
    let track = lay.rect(Part::Track).unwrap();
    let mid_x = track.x + track.w * 0.5;
    web.click(
        &mut page,
        mid_x,
        20.0,
        rush_webapi::Button::Left,
        rush_webapi::Modifiers::default(),
    );
    settle_now(&mut page, &mut web);
    let ct: f64 = eval(
        &mut page,
        &mut web,
        "document.getElementById('a').currentTime",
    )
    .parse()
    .unwrap();
    assert!((ct - 5.0).abs() < 0.5, "expected seek near 5.0s, got {ct}");
}

#[test]
fn sync_layout_restyles_only_what_changed() {
    // Leituras de geometria seguidas reaproveitam os estilos da anterior
    // (só os nós que o diário do documento aponta são recalculados): o
    // resultado tem de ser o mesmo de uma cascata inteira.
    let (mut page, mut web) = page_with(
        "<style>.w{width:100px} .big .w{width:300px} .x + .w{width:50px}</style>\
         <body><div id=o><div id=a class=w>a</div></div></body>",
        &[],
    );
    settle(&mut page, &mut web);
    let gap = || std::thread::sleep(Duration::from_millis(150));
    let w = |page: &mut Page, web: &mut WebRuntime, js: &str| eval(page, web, js);
    assert_eq!(
        w(
            &mut page,
            &mut web,
            "document.getElementById('a').getBoundingClientRect().width"
        ),
        "100"
    );
    gap();
    let r = w(
        &mut page,
        &mut web,
        "var o = document.getElementById('o'); o.className = 'big';
         var d = document.createElement('div'); d.className = 'w'; o.appendChild(d);
         d.getBoundingClientRect().width",
    );
    assert_eq!(r, "300", "classe nova no ancestral");
    gap();
    let r = w(
        &mut page,
        &mut web,
        "o.className = '';
         var e = document.createElement('div'); e.className = 'w'; o.appendChild(e);
         e.getBoundingClientRect().width",
    );
    assert_eq!(r, "100", "classe removida do ancestral");
    gap();
    let r = w(
        &mut page,
        &mut web,
        "d.className = 'x';
         var f = document.createElement('div'); f.className = 'w'; o.insertBefore(f, e);
         f.getBoundingClientRect().width + ':' + (function () {
           var g = document.createElement('div'); g.className = 'w'; g.style.width = '70px';
           o.appendChild(g); return 0; })()",
    );
    assert_eq!(r, "50:0", "irmão anterior com classe nova");
    gap();
    let r = w(
        &mut page,
        &mut web,
        "o.lastChild.getBoundingClientRect().width",
    );
    assert_eq!(r, "70", "estilo inline");
}

/// Uma caixa que o motor levou sem layout: o lugar vale na hora, e até onde
/// o contêiner dela rola é medido de novo.
#[test]
fn a_box_that_slid_is_seen_where_it_is() {
    let (mut page, mut web) = page_with(
        "<style>body{margin:0} #p{position:relative;width:300px;height:100px;overflow:hidden}\
         #t{position:absolute;left:5px;width:40px;height:10px}</style>\
         <body><div id=p><div id=t></div></div>",
        &[],
    );
    settle(&mut page, &mut web);
    let ids = "var [p, t] = ['p', 't'].map(i => document.getElementById(i));";
    let r = eval(
        &mut page,
        &mut web,
        &format!("{ids} p.scrollWidth + ':' + t.offsetLeft"),
    );
    assert_eq!(r, "300:5");
    let at = |id: &str| {
        let mut all = page.doc.descendants(rush_dom::NodeId::ROOT);
        all.find(|&n| page.doc.element(n).and_then(|e| e.id()) == Some(id))
            .unwrap()
    };
    let (p, t) = (at("p"), at("t"));
    let rect = |x: f32, w: f32, h: f32| rush_webapi::BoxRect {
        x,
        y: 0.0,
        w,
        h,
        fixed: false,
    };
    let boxes = [(p, rect(0.0, 300.0, 100.0)), (t, rect(5.0, 40.0, 10.0))];
    web.set_boxes(&page, (800.0, 600.0), boxes.into_iter().collect(), &[]);
    eval(&mut page, &mut web, "t.style.left = '400px'");
    let before = web.stats().sync_layouts;
    assert!(web.boxes_unchanged(&page, [(t, rect(400.0, 40.0, 10.0), true)].into_iter()));
    let r = eval(&mut page, &mut web, "t.offsetLeft + ':' + p.clientWidth");
    assert_eq!(r, "400:300");
    assert_eq!(web.stats().sync_layouts, before, "as caixas valem");
    assert_eq!(eval(&mut page, &mut web, "p.scrollWidth"), "440");
}

/// Medir quem está fora de uma dica `position: absolute` que andou não
/// diagrama nada; quem está dentro dela, ou depois de algo que mudou no
/// fluxo, é medido de novo.
#[test]
fn loose_changes_do_not_remeasure_the_rest() {
    let (mut page, mut web) = page_with(
        "<style>body{margin:0} #p{position:relative;width:300px;height:100px}\
         #t{position:absolute;left:5px;width:40px;height:10px} #q{height:20px}</style>\
         <body><div id=q></div><div id=p><div id=t><b id=b>x</b></div></div>",
        &[],
    );
    settle(&mut page, &mut web);
    eval(
        &mut page,
        &mut web,
        "var [q, p, t, b] = ['q', 'p', 't', 'b'].map(i => document.getElementById(i));
         q.style.width = '200px'; p.clientWidth",
    );
    let before = web.stats().sync_layouts;
    let r = eval(
        &mut page,
        &mut web,
        "t.style.left = '50px'; b.textContent = 'mais'; p.clientWidth + ':' + p.offsetTop",
    );
    assert_eq!(r, "300:20");
    assert_eq!(web.stats().sync_layouts, before, "nada fora da dica mudou");
    let r = eval(
        &mut page,
        &mut web,
        "var r = [t.offsetLeft];
         t.style.left = '60px'; r.push(p.clientWidth, b.getBoundingClientRect().left);
         t.style.position = 'static'; t.style.height = '30px'; p.style.height = 'auto';
         r.push(p.clientHeight);
         q.style.height = '70px'; t.style.width = '41px'; r.push(p.offsetTop);
         t.style.position = 'absolute'; r.push(p.clientHeight);
         t.style.left = '900px'; r.push(p.clientWidth, p.scrollWidth); r.join()",
    );
    assert_eq!(r, "50,300,60,30,70,0,300,941");
}

/// Medir um escondido não faz passar por nova a caixa dos outros.
#[test]
fn hidden_read_keeps_the_others_stale() {
    let (mut page, mut web) = page_with(
        "<body><i id=h style='display:none'></i><div id=a style='width:100px'></div>",
        &[],
    );
    settle(&mut page, &mut web);
    let r = eval(
        &mut page,
        &mut web,
        "var a = document.getElementById('a'), h = document.getElementById('h');
         a.style.width = '70px'; h.offsetWidth + ':' + a.offsetWidth",
    );
    assert_eq!(r, "0:70");
}

#[test]
fn hidden_element_geometry_skips_layout() {
    // Medir um elemento sem caixa (`display: none` nele ou num ancestral,
    // como a "pílula" do framer-motion numa barra escondida) devolve zero
    // sem diagramar a página; a geometria dos outros continua certa.
    let (mut page, mut web) = page_with(
        "<style>.off{display:none} .w{width:120px}</style>\
         <body><nav class=off><span id=p>x</span></nav><div id=a class=w>a</div></body>",
        &[],
    );
    settle(&mut page, &mut web);
    std::thread::sleep(Duration::from_millis(150));
    let before = web.stats().sync_layouts;
    let r = eval(
        &mut page,
        &mut web,
        "var n = document.createElement('i'); document.getElementById('p').appendChild(n);
         var r = n.getBoundingClientRect(); r.width + ':' + r.height",
    );
    assert_eq!(r, "0:0");
    assert_eq!(
        web.stats().sync_layouts,
        before,
        "sem layout para quem não tem caixa"
    );
    std::thread::sleep(Duration::from_millis(150));
    let r = eval(
        &mut page,
        &mut web,
        "var d = document.createElement('div'); d.className = 'w'; document.body.appendChild(d);
         d.getBoundingClientRect().width",
    );
    assert_eq!(r, "120");
}

/// Modo responsivo: DPR e toque da tela imitada, e o gesto de um dedo.
#[test]
fn emulated_device_reports_touch_and_dispatches_it() {
    let (mut page, mut web) = page_with(
        r#"<body style="margin:0"><div id="a" style="height:100px"></div></body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 400.0, 200.0, &DummyMeasurer);
    let what =
        "[devicePixelRatio, navigator.maxTouchPoints, 'ontouchstart' in window, matchMedia('(pointer: coarse)').matches].join()";
    assert_eq!(eval(&mut page, &mut web, what), "1,0,false,false");
    rush_css::set_device(Some(rush_css::Device {
        dpr: 3.0,
        touch: true,
    }));
    web.device_changed(&mut page);
    assert_eq!(eval(&mut page, &mut web, what), "3,5,true,true");
    eval(
        &mut page,
        &mut web,
        "window.ev = []; var a = document.getElementById('a');
         ['pointerdown', 'touchstart', 'touchmove', 'pointerup', 'touchend', 'mousedown', 'click'].forEach(function (t) {
           a.addEventListener(t, function (e) {
             ev.push(t + (e.changedTouches ? ':' + e.changedTouches[0].clientX + '/' + e.touches.length : e.pointerType ? ':' + e.pointerType : ''));
           });
         });
         a.ontouchstart = function (e) { e.preventDefault(); }",
    );
    use rush_webapi::TouchPhase as T;
    let m = rush_webapi::Modifiers::default();
    assert!(!web.touch(&mut page, T::Start, 10.0, 20.0, m, false));
    // O gesto é do elemento onde começou, mesmo fora dele.
    assert!(web.touch(&mut page, T::Move, 10.0, 180.0, m, false));
    assert!(web.touch(&mut page, T::End, 12.0, 180.0, m, false));
    web.set_tapping(true);
    web.click(&mut page, 10.0, 20.0, rush_webapi::Button::Left, m);
    web.set_tapping(false);
    assert_eq!(
        eval(&mut page, &mut web, "ev.join(' ')"),
        "pointerdown:touch touchstart:10/1 touchmove:10/1 pointerup:touch touchend:12/0 mousedown click:touch"
    );
    rush_css::set_device(None);
    web.device_changed(&mut page);
    assert_eq!(eval(&mut page, &mut web, what), "1,0,false,false");
}

#[test]
fn ime_composition_replaces_the_draft_and_tells_the_page() {
    let (mut page, mut web) = page_with(
        "<body><input id=a value=xy><script>
         var log = [], a = document.getElementById('a');
         ['compositionstart', 'compositionupdate', 'compositionend', 'input'].forEach(function (t) {
           a.addEventListener(t, function (e) {
             log.push(t.replace('composition', 'c-') + ':' + e.data + (e.isComposing ? '*' : ''));
           });
         });
         a.focus(); a.setSelectionRange(1, 1);
         </script></body>",
        &[],
    );
    settle(&mut page, &mut web);
    web.compose(&mut page, "に", false);
    web.compose(&mut page, "にほ", false);
    assert_eq!(
        eval(&mut page, &mut web, "a.value + a.selectionStart"),
        "xにほy3"
    );
    web.compose(&mut page, "日本", true);
    assert_eq!(
        eval(&mut page, &mut web, "a.value + a.selectionStart"),
        "x日本y3"
    );
    assert_eq!(
        eval(&mut page, &mut web, "log.join(' ')"),
        "c-start: c-update:に input:に* c-update:にほ input:にほ* input:日本 c-end:日本"
    );
    // Sem rascunho antes: texto comum (acento montado, emoji).
    eval(&mut page, &mut web, "log = []");
    web.compose(&mut page, "é", true);
    assert_eq!(
        eval(&mut page, &mut web, "a.value + ' ' + log"),
        "x日本éy input:é"
    );
    // Desistir apaga só o rascunho.
    web.compose(&mut page, "zz", false);
    web.compose(&mut page, "", true);
    assert_eq!(eval(&mut page, &mut web, "a.value"), "x日本éy");
}

#[test]
fn inline_controls_have_boxes_and_take_the_focus() {
    let (mut page, mut web) = page_with(
        "<style>body{margin:0}</style><p>Nome: <input id=a style='width:200px'></p>
         <p><label>Aceito <input id=c type=checkbox></label> <select id=s><option>x</select></p>",
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &DummyMeasurer);
    let w = "['a', 'c', 's'].map(function (i) {
        return document.getElementById(i).getBoundingClientRect().width > 8 }).join()";
    assert_eq!(eval(&mut page, &mut web, w), "true,true,true");
    let at = eval(
        &mut page,
        &mut web,
        "var r = document.getElementById('a').getBoundingClientRect(); (r.left + 5) + ' ' + (r.top + 5)",
    );
    let (x, y) = at.split_once(' ').unwrap();
    let (x, y) = (x.parse().unwrap(), y.parse().unwrap());
    web.mouse_down(
        &mut page,
        x,
        y,
        rush_webapi::Button::Left,
        Default::default(),
    );
    assert_eq!(eval(&mut page, &mut web, "document.activeElement.id"), "a");
}

#[test]
fn element_scrolling_moves_geometry_and_fires_scroll() {
    let (mut page, mut web) = page_with(
        r#"<body style="margin:0">
        <div id="box" style="height:100px;width:200px;overflow-y:auto">
          <div style="height:300px"></div><p id="p" style="margin:0;height:50px">x</p>
          <div style="height:150px"></div>
        </div>
        <div id="fold" style="height:0;overflow:hidden"><div style="height:80px"></div></div>
        <script>window.seen = [];
        document.getElementById('box').addEventListener('scroll', e => seen.push(e.target.scrollTop + ':' + e.bubbles));
        </script>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    eval(
        &mut page,
        &mut web,
        "window.box1 = document.getElementById('box')",
    );
    let mut check = |js: &str, want: &str| {
        assert_eq!(eval(&mut page, &mut web, js), want, "{js}");
    };
    check(
        "[box1.scrollHeight, box1.clientHeight, box1.scrollTop].join()",
        "500,100,0",
    );
    check("document.getElementById('fold').scrollHeight", "80");
    // Limitada ao conteúdo; a geometria dos filhos acompanha.
    check("box1.scrollTop = 9999; box1.scrollTop", "400");
    check(
        "document.getElementById('p').getBoundingClientRect().top",
        "-100",
    );
    check("box1.scrollBy(0, -50); box1.scrollTop", "350");
    check(
        "document.getElementById('p').scrollIntoView({block: 'nearest'}); box1.scrollTop",
        "300",
    );
    check("box1.scrollTo({top: 20}); box1.scrollTop", "20");
    check(
        "document.getElementById('p').scrollTop = 10; document.getElementById('p').scrollTop",
        "0",
    );
    let tree = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    assert_eq!(tree.scrolls[0].scroll, [0.0, 20.0]);
    assert_eq!(eval(&mut page, &mut web, "seen.join()"), "20:false");
    // Conteúdo novo e `scrollTop = scrollHeight` antes do layout.
    eval(
        &mut page,
        &mut web,
        "for (let i = 0; i < 3; i++) { const d = document.createElement('div'); d.style.height = '30px'; box1.appendChild(d); } box1.scrollTop = box1.scrollHeight",
    );
    let tree = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    assert_eq!(tree.scrolls[0].scroll, [0.0, 490.0]);
}

#[test]
fn inner_boxes_scroll_from_js_and_fire_scroll() {
    let (mut page, mut web) = page_with(
        "<style>body{margin:0} #c{width:200px;height:100px;overflow:auto}
         #c div{height:50px} #n{height:60px;overflow:hidden}</style>
         <div id=c></div><div id=n><p>x</p></div>
         <script>
           var c = document.getElementById('c'), n = document.getElementById('n'), log = [], bubbled = 0;
           for (var i = 0; i < 20; i++) c.appendChild(document.createElement('div')).id = 'l' + i;
           c.addEventListener('scroll', function (e) { log.push(c.scrollTop + '/' + e.isTrusted) });
           document.body.addEventListener('scroll', function () { bubbled++ });
         </script>",
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &DummyMeasurer);
    let dims = "[c.scrollTop, c.scrollHeight, c.clientHeight].join()";
    assert_eq!(eval(&mut page, &mut web, dims), "0,1000,100");
    assert_eq!(eval(&mut page, &mut web, "log.length"), "0");
    // Rola, limita ao conteúdo e avisa uma vez só, sem subir na árvore.
    eval(&mut page, &mut web, "c.scrollTop = 250; c.scrollBy(0, 50)");
    assert_eq!(eval(&mut page, &mut web, "c.scrollTop"), "300");
    // Antes do próximo quadro, o ponto já acha quem rolou até ali.
    let hit = "document.elementFromPoint(5, 5).id";
    assert_eq!(eval(&mut page, &mut web, hit), "l6");
    let _ = web.layout(&mut page, 800.0, 600.0, &DummyMeasurer);
    assert_eq!(
        eval(&mut page, &mut web, "log + ' ' + bubbled"),
        "300/true 0"
    );
    let top = "document.getElementById('l6').getBoundingClientRect().top";
    assert_eq!(eval(&mut page, &mut web, top), "0");
    let _ = web.layout(&mut page, 800.0, 600.0, &DummyMeasurer);
    assert_eq!(eval(&mut page, &mut web, "log.length"), "1");
    eval(&mut page, &mut web, "c.scrollTop = 1e9");
    assert_eq!(eval(&mut page, &mut web, "c.scrollTop"), "900");
    // `scrollIntoView` rola a caixa, não a janela.
    let into = "document.getElementById('l3').scrollIntoView(OPT); c.scrollTop + ' ' + scrollY";
    assert_eq!(eval(&mut page, &mut web, &into.replace("OPT", "")), "150 0");
    let _ = web.layout(&mut page, 800.0, 600.0, &DummyMeasurer);
    let near = into
        .replace("l3", "l5")
        .replace("OPT", "{block: 'nearest'}");
    assert_eq!(eval(&mut page, &mut web, &near), "200 0");
    // Vai para o fim do conteúdo que acabou de entrar.
    let more = "for (i = 0; i < 80; i++) c.appendChild(document.createElement('div')); c.scrollTop = c.scrollHeight";
    eval(&mut page, &mut web, more);
    let _ = web.layout(&mut page, 800.0, 600.0, &DummyMeasurer);
    assert_eq!(eval(&mut page, &mut web, dims), "4900,5000,100");
    // Conteúdo que cabe não rola.
    assert_eq!(
        eval(&mut page, &mut web, "n.scrollTop = 30; n.scrollTop"),
        "0"
    );
}

#[test]
fn scroll_size_counts_cut_lines() {
    let (mut page, mut web) = page_with(
        r#"<style>body{margin:0;font:20px/20px x} div{width:100px;overflow:hidden}
           #a{white-space:nowrap;text-overflow:ellipsis} #b{height:40px} #b p{margin:0}
           #c{display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical}
           #d{overflow:visible;height:20px} #e{height:20px;padding-bottom:7px}
           #f{overflow:visible;height:20px} #f div{height:20px}</style>
           <div id=a>aaaaaaaaaa bbbbbbbbbb</div>
           <div id=b><p>aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd</p></div>
           <div id=c>aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd</div>
           <div id=d>aaaaaaaaaa bbbbbbbbbb</div>
           <div id=e>aaaaaaaaaa bbbbbbbbbb</div>
           <div id=f><div>aaaaaaaaaa bbbbbbbbbb cccccccccc</div></div>
           <div id=g>aaaa</div>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    let mut size = |id: &str| {
        let js = format!(
            "var x = document.getElementById('{id}'); x.scrollWidth + 'x' + x.scrollHeight"
        );
        eval(&mut page, &mut web, &js)
    };
    // Texto cortado por reticências: a largura inteira.
    assert_eq!(size("a"), "210x20");
    assert_eq!(size("b"), "100x80");
    assert_eq!(size("c"), "100x80");
    assert_eq!(size("d"), "100x40");
    assert_eq!(size("e"), "100x47");
    // O que a caixa de dentro recorta não conta na de fora.
    assert_eq!(size("f"), "100x20");
    assert_eq!(size("g"), "100x20");
}

#[test]
fn grid_template_is_resolved_to_used_tracks() {
    let (mut page, mut web) = page_with(
        r#"<style>body{margin:0} div{display:grid;width:400px}
           #a{grid-template-columns:[ini] 1fr [meio] 3fr [fim];gap:0}
           #b{grid-template-columns:repeat(auto-fill,minmax(90px,1fr));column-gap:10px;grid-auto-rows:30px}
           #c{display:none;grid-template-columns:1fr 2fr}</style>
           <div id=a><i></i></div><div id=b><i></i><i></i></div><div id=c></div>
           <div id=d></div>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    let mut get = |id: &str, prop: &str| {
        let js = format!("getComputedStyle(document.getElementById('{id}')).{prop}");
        eval(&mut page, &mut web, &js)
    };
    let cols = "gridTemplateColumns";
    assert_eq!(get("a", cols), "[ini] 100px [meio] 300px [fim]");
    assert_eq!(get("b", cols), "92.5px 92.5px 92.5px 92.5px");
    assert_eq!(get("b", "gridTemplateRows"), "30px");
    // Sem caixa, vale o que foi declarado.
    assert_eq!(get("c", cols), "1fr 2fr");
    assert_eq!(get("d", cols), "none");
}

#[test]
fn smooth_scrolling_moves_a_frame_at_a_time() {
    let (mut page, mut web) = page_with(
        "<style>body{margin:0;height:3000px} #c{width:100px;height:100px;overflow:auto;scroll-behavior:smooth}
         #c div{height:1000px}</style><div id=c><div></div></div>
         <script>var c = document.getElementById('c'), log = [], ends = [];
           addEventListener('scroll', function () { log.push(scrollY) });
           addEventListener('scrollend', function (e) { ends.push('janela ' + scrollY) });
           c.addEventListener('scrollend', function (e) { ends.push('caixa ' + c.scrollTop + e.bubbles) });
           function now(s) { return Math.round(eval(s)) }</script>",
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    let frame = |page: &mut Page, web: &mut WebRuntime, ms: f64| {
        web.advance_clock(ms);
        web.run_animation_frame(page);
        let _ = web.layout(page, 800.0, 600.0, &FixedMeasurer);
    };
    eval(
        &mut page,
        &mut web,
        "scrollTo({top: 900, behavior: 'smooth'})",
    );
    assert_eq!(eval(&mut page, &mut web, "scrollY"), "0");
    // 30 quadros (a raiz de 900): na metade, meio caminho.
    frame(&mut page, &mut web, 250.0);
    assert_eq!(eval(&mut page, &mut web, "now('scrollY')"), "450");
    assert_eq!(eval(&mut page, &mut web, "ends.length"), "0");
    frame(&mut page, &mut web, 300.0);
    frame(&mut page, &mut web, 20.0);
    assert_eq!(eval(&mut page, &mut web, "ends.join()"), "janela 900");
    assert_eq!(eval(&mut page, &mut web, "log.length"), "2");
    // `scroll-behavior` vale para `scrollTop`, menos com `instant`.
    eval(&mut page, &mut web, "ends = []; c.scrollTop = 400");
    assert_eq!(eval(&mut page, &mut web, "c.scrollTop"), "0");
    for _ in 0..4 {
        frame(&mut page, &mut web, 200.0);
    }
    assert_eq!(eval(&mut page, &mut web, "ends.join()"), "caixa 400false");
    let js = "c.scrollTo({top: 50, behavior: 'instant'}); c.scrollTop";
    assert_eq!(eval(&mut page, &mut web, js), "50");
    // A pessoa rola no meio: a rolagem suave para ali.
    eval(
        &mut page,
        &mut web,
        "scrollTo({top: 0, behavior: 'smooth'})",
    );
    frame(&mut page, &mut web, 100.0);
    web.scrolled(&mut page, 0.0, 700.0);
    frame(&mut page, &mut web, 300.0);
    assert_eq!(eval(&mut page, &mut web, "scrollY"), "700");
    // A página larga também anda para o lado aos poucos.
    let js = "document.body.style.width = '2000px'; document.body.offsetWidth";
    assert_eq!(eval(&mut page, &mut web, js), "2000");
    let js = "scrollTo({left: 5000, behavior: 'smooth'}); scrollX";
    assert_eq!(eval(&mut page, &mut web, js), "0");
    frame(&mut page, &mut web, 100.0);
    let js = "scrollX > 0 && scrollX < 1200";
    assert_eq!(eval(&mut page, &mut web, js), "true");
    frame(&mut page, &mut web, 800.0);
    assert_eq!(
        eval(&mut page, &mut web, "scrollX + ',' + scrollY"),
        "1200,700"
    );
    let bad = "try { scrollTo({behavior: 'x'}) } catch (e) { e.name }";
    assert_eq!(eval(&mut page, &mut web, bad), "TypeError");
}

#[test]
fn script_scrolling_snaps_and_honors_margins() {
    let (mut page, mut web) = page_with(
        "<style>body{margin:0} #c{display:flex;width:300px;height:100px;overflow:auto;
         scroll-snap-type:x mandatory;scroll-padding-left:10px}
         #c div{flex:none;width:200px;scroll-snap-align:start;background:red}
         #v{height:100px;overflow:auto;scroll-padding:5px 0} #v div{height:80px} #x{scroll-margin:7px}</style>
         <div id=c><div></div><div></div><div></div><div></div><div></div></div>
         <div id=v><div></div><div></div><div id=x></div><div></div><div></div></div>
         <script>var c = document.getElementById('c'), v = document.getElementById('v')</script>",
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    let mut x = |js: &str| {
        let got = eval(&mut page, &mut web, &format!("{js}; c.scrollLeft"));
        let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
        got
    };
    assert_eq!(x("c.scrollLeft = 260"), "190");
    // Um pouco adiante já leva ao próximo.
    assert_eq!(x("c.scrollBy(30, 0)"), "390");
    assert_eq!(x("c.scrollBy(-30, 0)"), "190");
    assert_eq!(x("c.scrollTo(0, 0)"), "0");
    let js = "document.getElementById('x').scrollIntoView(); v.scrollTop";
    assert_eq!(eval(&mut page, &mut web, js), "148");
}

/// Observa vários alvos e devolve o que o `IntersectionObserver` disse.
const WATCH: &str = r#"
    window.seen = {};
    window.watch = (opts, ...ids) => {
        const io = new IntersectionObserver((es) => {
            for (const e of es) (seen[e.target.id] ||= []).push(e.isIntersecting);
        }, opts);
        for (const id of ids) io.observe(document.getElementById(id));
        return io;
    };
"#;

#[test]
fn intersection_observer_waits_for_the_first_layout() {
    let (mut page, mut web) = page_with(
        r#"<body style="margin:0"><div id=a style="height:900px"></div><div id=b style="height:9px"></div></body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    eval(&mut page, &mut web, WATCH);
    eval(&mut page, &mut web, "watch({}, 'a', 'b')");
    eval(
        &mut page,
        &mut web,
        "window.sizes = []; new ResizeObserver(es => es.forEach(e => sizes.push(e.contentRect.height))).observe(b)",
    );
    web.advance_clock(50.0);
    web.run_animation_frame(&mut page);
    let seen = "JSON.stringify(seen)";
    assert_eq!(eval(&mut page, &mut web, seen), "{}");
    assert_eq!(eval(&mut page, &mut web, "sizes.join()"), "");
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    assert_eq!(
        eval(&mut page, &mut web, seen),
        r#"{"a":[true],"b":[false]}"#
    );
    assert_eq!(eval(&mut page, &mut web, "sizes.join()"), "9");
}

#[test]
fn intersection_observer_clips_by_the_overflow_of_the_ancestors() {
    let (mut page, mut web) = page_with(
        r#"<body style="margin:0">
          <div id=c style="width:200px;height:100px;overflow:hidden;border:5px solid">
            <div style="width:600px;height:100px;position:relative">
              <div id=s1 style="position:absolute;left:0;width:200px;height:50px"></div>
              <div id=s2 style="position:absolute;left:260px;width:200px;height:50px"></div>
            </div>
            <div id=out style="position:absolute;left:300px;top:0;width:50px;height:50px"></div>
          </div>
          <div id=none style="display:none"></div>
          <div id=zero style="height:0"></div>
        </body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    eval(&mut page, &mut web, WATCH);
    eval(
        &mut page,
        &mut web,
        "watch({}, 's1', 's2', 'out', 'none', 'zero')",
    );
    web.advance_clock(50.0);
    web.run_animation_frame(&mut page);
    // `out` é absoluto e a caixa que recorta não é o bloco contêiner dele.
    assert_eq!(
        eval(&mut page, &mut web, "JSON.stringify(seen)"),
        r#"{"s1":[true],"s2":[false],"out":[true],"none":[false],"zero":[true]}"#
    );
    // Com a caixa de raiz, a margem dela traz o vizinho; quem não é
    // descendente nunca aparece.
    eval(
        &mut page,
        &mut web,
        "seen = {}; watch({ root: c, rootMargin: '0px 100px 0px 0px' }, 's2', 'zero')",
    );
    web.advance_clock(50.0);
    web.run_animation_frame(&mut page);
    assert_eq!(
        eval(&mut page, &mut web, "JSON.stringify(seen)"),
        r#"{"s2":[true],"zero":[false]}"#
    );
}

#[test]
fn intersection_observer_margins_and_thresholds() {
    let (mut page, mut web) = page_with(
        r#"<body style="margin:0"><div style="height:550px"></div>
           <div id=a style="height:100px"></div><div id=b style="height:900px"></div></body>"#,
        &[],
    );
    settle(&mut page, &mut web);
    let _ = web.layout(&mut page, 800.0, 600.0, &FixedMeasurer);
    eval(&mut page, &mut web, WATCH);
    eval(
        &mut page,
        &mut web,
        "watch({ threshold: 0.6 }, 'a'); watch({ rootMargin: '0px 0px 10%' }, 'b')",
    );
    web.advance_clock(50.0);
    web.run_animation_frame(&mut page);
    // `a` está 50% à mostra: menos do que o limite pedido.
    assert_eq!(
        eval(&mut page, &mut web, "JSON.stringify(seen)"),
        r#"{"a":[false],"b":[true]}"#
    );
    web.scrolled(&mut page, 0.0, 20.0);
    web.advance_clock(50.0);
    web.run_animation_frame(&mut page);
    assert_eq!(eval(&mut page, &mut web, "seen.a.join()"), "false,true");
    for (margin, ok) in [
        ("1em", false),
        ("10", false),
        ("0", true),
        ("-5% 1px", true),
    ] {
        let js = format!(
            "(() => {{ try {{ return new IntersectionObserver(() => {{}}, {{ rootMargin: '{margin}' }}).rootMargin }} catch (e) {{ return e.name }} }})()"
        );
        let got = eval(&mut page, &mut web, &js);
        assert_eq!(got != "SyntaxError", ok, "{margin}: {got}");
    }
}

#[test]
fn computed_style_reads_lower_case_webkit_names() {
    let (mut page, mut web) = page_with(
        "<style>p{-webkit-line-clamp:2;font-stretch:condensed}</style><p>x",
        &[],
    );
    let js = "var c = getComputedStyle(document.querySelector('p')); \
              c.webkitLineClamp + ' ' + c.WebkitLineClamp + ' ' + c.fontStretch";
    assert_eq!(eval(&mut page, &mut web, js), "2 2 75%");
}
