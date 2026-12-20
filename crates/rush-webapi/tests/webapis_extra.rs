use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{Color, DisplayItem, FontSpec, Image, LineMetrics, TextMeasurer};
use rush_layout::Picture;
use rush_webapi::{Options, WebRuntime};

struct FakeLoader {
    pages: HashMap<String, (&'static str, &'static [u8])>,
}
impl ResourceLoader for FakeLoader {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        if let Some((ct, body)) = self.pages.get(url) {
            return Ok(Resource {
                url: url.into(),
                status: 200,
                content_type: (*ct).into(),
                body: body.to_vec(),
            });
        }
        Err(format!("not found: {url}"))
    }
    fn resolve(&self, base: &str, rel: &str) -> Option<String> {
        if rel.starts_with("http://") || rel.starts_with("https://") {
            return Some(rel.to_string());
        }
        let b = base.rsplit_once('/').map_or(base, |p| p.0);
        Some(format!("{b}/{rel}"))
    }
}

struct DummyM;
impl TextMeasurer for DummyM {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        text.chars().count() as f32 * font.size * 0.5
    }
    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: font.size * 0.8,
            descent: font.size * 0.2,
            line_gap: 0.0,
        }
    }
}

#[test]
fn custom_elements_and_rendered_shadow_dom_with_slot() {
    let loader = Arc::new(FakeLoader {
        pages: HashMap::new(),
    });
    let mut page = Page::from_html(
        "https://ex.test/index.html",
        "<body style='margin:0'><my-card kind='v1'><span>LIGHT</span></my-card></body>",
        loader.as_ref(),
    );
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    web.eval(
        &mut page,
        r#"
        window.log = [];
        class MyCard extends HTMLElement {
          static get observedAttributes() { return ['kind']; }
          constructor() {
            super();
            this._root = this.attachShadow({ mode: 'open' });
            this._root.innerHTML = '<style>p{color:red}</style><p>SHADOW</p><slot></slot>';
          }
          connectedCallback() { window.log.push('conn'); }
          disconnectedCallback() { window.log.push('disc'); }
          attributeChangedCallback(n, o, v) { window.log.push('attr:' + n + ':' + o + '->' + v); }
        }
        customElements.define('my-card', MyCard);
        const card = document.querySelector('my-card');
        card.setAttribute('kind', 'v2');
        window.logStr = window.log.join('|');
        "#,
    )
    .unwrap();
    assert_eq!(
        web.eval(&mut page, "window.logStr").unwrap(),
        "attr:kind:null->v1|conn|attr:kind:v1->v2"
    );

    let tree = web.layout(&mut page, 400.0, 200.0, &DummyM);
    let mut texts: Vec<(String, Color)> = tree
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::Text { text, color, .. } => Some((text.to_string(), *color)),
            _ => None,
        })
        .collect();
    assert!(
        texts
            .iter()
            .any(|(t, c)| t == "SHADOW" && *c == Color::rgb(255, 0, 0)),
        "Shadow DOM com <style> não renderizou em vermelho: {texts:?}"
    );
    assert!(
        texts.iter().any(|(t, _)| t == "LIGHT"),
        "Slot não distribuiu filho light DOM: {texts:?}"
    );
    texts.clear();
}

#[test]
fn isconnected_on_detached_wrapper_does_not_throw() {
    let loader = Arc::new(FakeLoader {
        pages: HashMap::new(),
    });
    let mut page = Page::from_html(
        "https://ex.test/index.html",
        "<body><div id='a'></div></body>",
        loader.as_ref(),
    );
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    web.eval(
        &mut page,
        r#"
        // React pergunta isConnected em cada inserção. Um wrapper sem host
        // data (coletado ou de outro contexto) não pode lançar aqui.
        const fake = Object.create(Node.prototype);
        let threw = false, value;
        try { value = fake.isConnected; } catch (e) { threw = true; }
        window.result = [threw, value, document.getElementById('a').isConnected].join('|');
        "#,
    )
    .unwrap();
    assert_eq!(
        web.eval(&mut page, "window.result").unwrap(),
        "false|false|true"
    );
}

#[test]
fn video_poster_and_iframe_srcdoc_and_src_render() {
    let mut pages: HashMap<String, (&'static str, &'static [u8])> = HashMap::new();
    pages.insert(
        "https://ex.test/sub.html".into(),
        (
            "text/html",
            b"<body style='margin:0;background:#00ff00'><p>IFRAME_SRC</p></body>",
        ),
    );
    let loader = Arc::new(FakeLoader { pages });
    let mut page = Page::from_html(
        "https://ex.test/index.html",
        "<body style='margin:0'>
           <video poster='poster.png' width='40' height='20'></video>
           <iframe srcdoc=\"<body style='margin:0'><p>SRCDOC</p></body>\" width='120' height='40'></iframe>
           <iframe src='sub.html' width='120' height='40'></iframe>
         </body>",
        loader.as_ref(),
    );
    page.images.insert(
        "poster.png".into(),
        Picture {
            svg_meet: false,
            image: Arc::new(Image::from_rgba8(2, 2, &[255, 0, 255, 255].repeat(4))),
            width: 2.0,
            height: 2.0,
        },
    );
    let reqs = page.image_requests(loader.as_ref());
    assert!(
        reqs.is_empty(),
        "poster já em cache não deve repedir: {reqs:?}"
    );
    page.fetch_images(loader.as_ref(), None);

    let tree = page.layout(400.0, 200.0, &DummyM);
    let has_poster = tree.items.iter().any(|it| match it {
        DisplayItem::Image { image, .. } => image.px.first() == Some(&0xffff_00ff),
        _ => false,
    });
    assert!(has_poster, "esperava imagem poster do <video>");

    let texts: Vec<String> = tree
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::Text { text, .. } => Some(text.to_string()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| t == "SRCDOC"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "IFRAME_SRC"), "{texts:?}");
}

#[test]
fn web_worker_runs_blob_and_external_scripts() {
    let mut pages: HashMap<String, (&'static str, &'static [u8])> = HashMap::new();
    pages.insert(
        "https://ex.test/w.js".into(),
        (
            "application/javascript",
            b"onmessage = function(e) { postMessage({ doubled: e.data * 2 }); };",
        ),
    );
    let loader = Arc::new(FakeLoader { pages });
    let mut page = Page::from_html(
        "https://ex.test/index.html",
        "<body></body>",
        loader.as_ref(),
    );
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    web.eval(
        &mut page,
        r#"
        window.out = [];
        const b = new Blob(["onmessage = e => postMessage('pong:' + e.data);"], { type: 'application/javascript' });
        const w1 = new Worker(URL.createObjectURL(b));
        w1.onmessage = e => { window.out.push(e.data); w1.terminate(); };
        w1.postMessage('ping');

        const w2 = new Worker('w.js');
        w2.onmessage = e => { window.out.push('n:' + e.data.doubled); w2.terminate(); };
        w2.postMessage(21);
        "#,
    )
    .unwrap();

    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(3) {
        web.run_tasks(&mut page, Duration::from_millis(50));
        if web.eval(&mut page, "String(window.out.length)").unwrap() == "2" {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = web
        .eval(&mut page, "window.out.slice().sort().join('|')")
        .unwrap();
    assert_eq!(out, "n:42|pong:ping");
}

#[test]
fn post_message_opener_and_iframe() {
    let loader = Arc::new(FakeLoader {
        pages: HashMap::new(),
    });
    let mut page = Page::from_html(
        "https://ex.test/index.html",
        "<body><iframe id='fr'></iframe></body>",
        loader.as_ref(),
    );
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    web.set_has_opener(&mut page, true);
    web.eval(
        &mut page,
        r#"
        window.log = [];
        window.addEventListener('message', e => window.log.push('win:' + e.origin + ':' + JSON.stringify(e.data)));
        window.opener.postMessage({ ok: 1 }, 'https://parent.test');

        const fr = document.getElementById('fr');
        fr.contentWindow.addEventListener('message', e => window.log.push('iframe:' + e.data.hello));
        fr.contentWindow.postMessage({ hello: 'frame' }, '*');
        fr.contentWindow.parent.postMessage({ back: 'parent' }, '*');
        "#,
    )
    .unwrap();

    let queued = web.take_post_messages();
    assert_eq!(
        queued,
        vec![(
            "https://parent.test".to_string(),
            "{\"ok\":1}".to_string(),
            true
        )]
    );

    web.dispatch_post_message(&mut page, "{\"reply\":42}", "https://child.test", false);
    web.advance_clock(50.0);
    web.run_timers(&mut page);
    web.run_tasks(&mut page, Duration::from_millis(50));

    let log = web.eval(&mut page, "window.log.join('|')").unwrap();
    assert!(
        log.contains("win:https://child.test:{\"reply\":42}"),
        "{log}"
    );
    assert!(log.contains("iframe:frame"), "{log}");
    assert!(
        log.contains("win:https://ex.test:{\"back\":\"parent\"}"),
        "{log}"
    );
}

#[test]
fn input_file_picked_populates_files_fakepath_change_and_formdata() {
    use rush_webapi::{NavRequest, PickedFileData};

    let loader = Arc::new(FakeLoader {
        pages: HashMap::new(),
    });
    let mut page = Page::from_html(
        "https://ex.test/index.html",
        "<body><form id='fm' enctype='multipart/form-data' method='post' action='/upload'><input id='f' type='file' name='doc' accept='.txt'></form></body>",
        loader.as_ref(),
    );
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    web.eval(
        &mut page,
        r#"
        window.events = [];
        const inp = document.getElementById('f');
        inp.addEventListener('input', () => window.events.push('input'));
        inp.addEventListener('change', () => window.events.push('change:' + inp.value + ':' + inp.files.length + ':' + inp.files[0].name + ':' + inp.files[0].size));
        inp.click();
        "#,
    )
    .unwrap();

    let picks = web.take_file_picks();
    assert_eq!(picks.len(), 1);
    let (id, accept, multiple) = (&picks[0].0, &picks[0].1, picks[0].2);
    assert_eq!(accept, ".txt");
    assert!(!multiple);

    web.apply_picked_files(
        &mut page,
        *id,
        vec![PickedFileData {
            name: "note.txt".into(),
            mime: "text/plain".into(),
            bytes: b"abc123".to_vec(),
            last_modified: 12345,
        }],
    );

    let evs = web.eval(&mut page, "window.events.join('|')").unwrap();
    assert_eq!(evs, "input|change:C:\\fakepath\\note.txt:1:note.txt:6");

    let fd_name = web
        .eval(
            &mut page,
            "new FormData(document.getElementById('fm')).get('doc').name",
        )
        .unwrap();
    assert_eq!(fd_name, "note.txt");

    web.eval(&mut page, "document.getElementById('fm').submit()")
        .unwrap();
    let navs = web.take_nav_requests();
    match navs.as_slice() {
        [NavRequest::Post {
            url,
            content_type,
            body,
        }] => {
            assert_eq!(url, "https://ex.test/upload");
            assert!(content_type.starts_with("multipart/form-data; boundary="));
            let s = String::from_utf8_lossy(body);
            assert!(s.contains("filename=\"note.txt\""), "{s}");
            assert!(s.contains("abc123"), "{s}");
        }
        other => panic!("esperava NavRequest::Post, veio {other:?}"),
    }
}

fn page_runtime(html: &str) -> (Page, WebRuntime) {
    let loader = Arc::new(FakeLoader {
        pages: HashMap::new(),
    });
    let mut page = Page::from_html("https://ex.test/index.html", html, loader.as_ref());
    let web = WebRuntime::new(&mut page, loader, Options::default());
    (page, web)
}

/// Roda `checks` (expressões JS que devem dar `true`) e diz quais falharam.
fn failing(web: &mut WebRuntime, page: &mut Page, checks: &[&str]) -> Vec<String> {
    checks
        .iter()
        .filter_map(|c| {
            let r = web.eval(page, &format!("String(!!({c}))"));
            (r.as_deref() != Ok("true")).then(|| format!("{c} → {r:?}"))
        })
        .collect()
}

#[test]
fn same_origin_iframe_has_its_own_realm() {
    let (mut page, mut web) = page_runtime("<body><p>x</p></body>");
    web.eval(
        &mut page,
        r#"
        window.f = document.createElement('iframe');
        window.detached = f.contentWindow;
        document.body.appendChild(f);
        window.w = f.contentWindow;
        window.pageGlobal = 1;
        "#,
    )
    .unwrap();
    let bad = failing(
        &mut web,
        &mut page,
        &[
            "detached === null",
            "typeof w.String === 'function'",
            "w.Array !== Array && w.Object !== Object",
            "f.contentWindow === w && w.window === w && w.self === w",
            "w.parent === window && w.frameElement === f",
            "w.document.defaultView === w",
            "Array.isArray(w.eval('[1]')) && !(w.eval('[1]') instanceof Array)",
            "w.eval('[1]') instanceof w.Array",
            "w.Function('return this')() === w",
            "!('pageGlobal' in w)",
            "typeof w.setTimeout === 'function' && typeof w.HTMLElement === 'function'",
            "Object.getPrototypeOf([]) === Array.prototype",
        ],
    );
    assert!(bad.is_empty(), "falhas: {bad:#?}");
}

#[test]
fn xpath_evaluate() {
    let (mut page, mut web) = page_runtime(
        "<body><div id='a'><p>um</p><p class='y'>dois <b>três</b></p><span title='t1'>s</span></div>\
         <ul><li>1</li><li>2</li><li>3</li></ul></body>",
    );
    let bad = failing(
        &mut web,
        &mut page,
        &[
            "document.evaluate('count(//p)', document, null, 1, null).numberValue === 2",
            "document.evaluate('string(//p[2])', document, null, 2, null).stringValue === 'dois três'",
            "document.evaluate('//span/@title', document, null, 2, null).stringValue === 't1'",
            "document.evaluate('//li[last()]', document, null, 9, null).singleNodeValue.textContent === '3'",
            "document.evaluate('//li', document, null, 7, null).snapshotLength === 3",
            "document.evaluate('//li[3]/preceding-sibling::li[1]', document, null, 9, null).singleNodeValue.textContent === '2'",
            "document.evaluate('//li[3] | //li[1]', document, null, 7, null).snapshotItem(0).textContent === '1'",
            "document.evaluate('count(//LI)', document, null, 1, null).numberValue === 3",
            "document.evaluate('(1 + 2) * 3 div 2 mod 4', document, null, 1, null).numberValue === 0.5",
            "document.evaluate('./p', document.getElementById('a'), null, 7, null).snapshotLength === 2",
            "new XPathEvaluator().evaluate('count(//li)', document, null, 1, null).numberValue === 3",
            "(function () { try { document.evaluate('//li[', document, null, 0, null); } catch (e) { return e.name === 'SyntaxError'; } })()",
            "(function () { try { document.evaluate('1', document, null, 0, null).singleNodeValue; } catch (e) { return e instanceof TypeError; } })()",
        ],
    );
    assert!(bad.is_empty(), "falhas: {bad:#?}");
}

#[test]
fn navigator_and_window_interfaces() {
    let (mut page, mut web) = page_runtime("<body></body>");
    let bad = failing(
        &mut web,
        &mut page,
        &[
            "navigator instanceof Navigator",
            "Object.getOwnPropertyNames(navigator).length === 0",
            "Object.prototype.toString.call(navigator) === '[object Navigator]'",
            "navigator.userAgent.indexOf('Rush/') > 0",
            "(function () { try { Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgent').get.call({}); } catch (e) { return e instanceof TypeError; } })()",
            "navigator.plugins instanceof PluginArray && navigator.plugins.length === 0",
            "navigator.mimeTypes instanceof MimeTypeArray && navigator.mimeTypes.length === 0",
            "navigator.userActivation instanceof UserActivation && !navigator.userActivation.hasBeenActive",
            "navigator.permissions instanceof Permissions",
            "menubar instanceof BarProp && toolbar.visible === true",
            "performance.timing instanceof PerformanceTiming && performance.timing.navigationStart > 0",
            "performance.getEntriesByType('navigation')[0] instanceof PerformanceNavigationTiming",
            "typeof performance.getEntriesByType('navigation')[0].responseStart === 'number'",
            "performance.navigation.type === PerformanceNavigation.TYPE_NAVIGATE",
            "WebKitCSSMatrix === DOMMatrix",
        ],
    );
    assert!(bad.is_empty(), "falhas: {bad:#?}");
    web.eval(
        &mut page,
        "window.perm = ''; navigator.permissions.query({ name: 'geolocation' }).then(function (s) { perm += s.state + ':' + s.name + ':' + (s instanceof PermissionStatus); }); \
         navigator.permissions.query({ name: 'bogus' }).catch(function (e) { perm += ':' + e.name; });",
    )
    .unwrap();
    // A consulta vai ao navegador (sem cartão) e volta pela ponte.
    let calls = web.take_browser_calls();
    let [rush_webapi::BrowserCall::Permission { id, name, prompt }] = calls.as_slice() else {
        panic!("esperava um pedido de permissão: {calls:?}");
    };
    assert_eq!((name.as_str(), *prompt), ("geolocation", false));
    web.permission_reply(&mut page, *id, "prompt");
    assert_eq!(
        web.eval(&mut page, "perm").unwrap(),
        ":TypeErrorprompt:geolocation:true"
    );
}

#[test]
fn notifications_and_internal_bridge() {
    let (mut page, mut web) = page_runtime("<body></body>");
    web.eval(
        &mut page,
        "window.out = []; Notification.requestPermission().then(function (p) { out.push(p);          var n = new Notification('Oi', { body: 'corpo' }); n.onshow = function () { out.push('show:' + n.title + ':' + n.body); }; });",
    )
    .unwrap();
    let calls = web.take_browser_calls();
    let [rush_webapi::BrowserCall::Permission { id, name, prompt }] = calls.as_slice() else {
        panic!("esperava um pedido de permissão: {calls:?}");
    };
    assert_eq!((name.as_str(), *prompt), ("notifications", true));
    web.permission_reply(&mut page, *id, "granted");
    // O aviso sai num `setTimeout(0)`.
    for _ in 0..20 {
        web.run_timers(&mut page);
        if web.eval(&mut page, "out.length").unwrap() == "2" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        web.eval(&mut page, "out.join('|')").unwrap(),
        "granted|show:Oi:corpo"
    );
    assert_eq!(
        web.take_browser_calls(),
        [rush_webapi::BrowserCall::Notify {
            title: "Oi".into(),
            body: "corpo".into()
        }]
    );
    // Página comum não tem a ponte interna.
    assert_eq!(
        web.eval(&mut page, "typeof rushInternal").unwrap(),
        "undefined"
    );
}

#[test]
fn embedder_channel_only_exists_when_installed() {
    let loader = Arc::new(FakeLoader {
        pages: HashMap::new(),
    });
    let mut page = Page::from_html("https://ex.test/", "<p>x</p>", loader.as_ref());
    let mut web = WebRuntime::new(&mut page, loader.clone(), Options::default());
    // Sem instalar: nada de canal nem da função oculta.
    assert_eq!(
        web.eval(&mut page, "typeof __rush_embedder_recv + typeof rushTest")
            .unwrap(),
        "undefinedundefined"
    );
    web.install_embedder_channel(
        &mut page,
        "(function (send) {
            var got = [];
            window.rushTest = { ping: function (v) { send(JSON.stringify({ v: v })); },
                                got: got };
            return function (m) { got.push(JSON.parse(m).r); };
        })",
    )
    .unwrap();
    web.eval(&mut page, "rushTest.ping(41); rushTest.ping('b')")
        .unwrap();
    assert_eq!(
        web.take_embedder_messages(),
        vec![r#"{"v":41}"#.to_string(), r#"{"v":"b"}"#.to_string()]
    );
    assert!(web.take_embedder_messages().is_empty());
    web.dispatch_embedder_message(&mut page, r#"{"r":42}"#);
    assert_eq!(web.eval(&mut page, "rushTest.got.join()").unwrap(), "42");
    // A nativa `send` não fica exposta com nome nenhum.
    assert_eq!(web.eval(&mut page, "typeof send").unwrap(), "undefined");
}

#[test]
fn get_elements_by_tag_name_ns_matches_local_name() {
    // O dash.js lê a resposta SOAP do servidor de licenças PlayReady com
    // `DOMParser` + `getElementsByTagNameNS(soap, 'Envelope')`.
    let loader = Arc::new(FakeLoader {
        pages: HashMap::new(),
    });
    let mut page = Page::from_html(
        "https://ex.test/index.html",
        "<body><svg id='s'><circle/></svg></body>",
        loader.as_ref(),
    );
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    let got = web
        .eval(
            &mut page,
            r#"
            var NS = 'http://schemas.xmlsoap.org/soap/envelope/';
            var d = new DOMParser().parseFromString('<?xml version="1.0"?><soap:Envelope xmlns:soap="' + NS + '"><soap:Body><soap:Fault><faultstring>x</faultstring></soap:Fault></soap:Body></soap:Envelope>', 'text/xml');
            var env = d.getElementsByTagNameNS(NS, 'Envelope')[0];
            var body = env.getElementsByTagNameNS(NS, 'Body')[0];
            [
              d.getElementsByTagNameNS(NS, 'Envelope').length,
              body.getElementsByTagNameNS(NS, 'Fault').length,
              d.getElementsByTagNameNS('*', '*').length > 3,
              document.getElementsByTagNameNS('http://www.w3.org/2000/svg', 'circle').length
            ].join('|')
            "#,
        )
        .unwrap();
    assert_eq!(got, "1|1|true|1");
}
