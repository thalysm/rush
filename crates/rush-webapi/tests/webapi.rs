//! Testes de ponta a ponta das Web APIs: uma página em memória, um
//! carregador falso e scripts que escrevem o resultado num global.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};

/// Carregador em memória: URL → (tipo, corpo).
struct Fake {
    files: HashMap<String, (&'static str, String)>,
}

impl ResourceLoader for Fake {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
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
    assert_eq!(
        web.take_url_change().as_deref(),
        Some("https://exemplo.test/p1")
    );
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
    let before = eval(&mut page, &mut web, "frames_n");
    // Sem o relógio andar, nenhum quadro novo.
    for _ in 0..50 {
        web.run_animation_frame(&mut page);
    }
    let same = eval(&mut page, &mut web, "frames_n");
    web.advance_clock(rush_webapi::FRAME_MS);
    web.run_animation_frame(&mut page);
    let after = eval(&mut page, &mut web, "frames_n");
    assert_eq!(before, same);
    assert_eq!(
        after.parse::<u32>().unwrap(),
        same.parse::<u32>().unwrap() + 1
    );
}
