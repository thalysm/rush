//! O que a página enxerga das próprias buscas: `performance` com os pedidos
//! de rede e `document.fonts` com as fontes.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rush_engine::{FetchTiming, Page, Request, Resource, ResourceLoader, Response};
use rush_webapi::{Options, WebRuntime};

/// Responde tudo com um corpo de 5 bytes e anota os pedidos.
#[derive(Default)]
struct Timed(Mutex<Vec<FetchTiming>>);

impl ResourceLoader for Timed {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Ok(Resource {
            url: url.to_string(),
            status: 200,
            content_type: "text/plain".into(),
            body: b"corpo".to_vec(),
        })
    }

    fn request(&self, req: &Request) -> Result<Response, String> {
        let start = std::time::Instant::now();
        let mut res = Response::from_resource(self.fetch(&req.url)?);
        if req.url.ends_with("aberto") {
            res.headers.push(("timing-allow-origin".into(), "*".into()));
        }
        res.headers
            .push(("access-control-allow-origin".into(), "*".into()));
        let t = FetchTiming::new(req, &res, start);
        self.0.lock().unwrap().push(t);
        Ok(res)
    }

    fn take_timings(&self) -> Vec<FetchTiming> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

fn open(html: &str) -> (Page, WebRuntime) {
    let loader = Arc::new(Timed::default());
    let mut page = Page::from_html("https://site.test/", html, loader.as_ref());
    let opts = Options {
        log: Some(Box::new(|m| eprintln!("{m}"))),
        ..Options::default()
    };
    let mut web = WebRuntime::new(&mut page, loader, opts);
    settle(&mut page, &mut web);
    (page, web)
}

fn settle(page: &mut Page, web: &mut WebRuntime) {
    for _ in 0..200 {
        web.set_boxes(page, (0.0, 0.0), Default::default(), &[]);
        web.run_tasks(page, Duration::from_millis(50));
        web.run_timers(page);
        web.run_animation_frame(page);
        if web.is_quiet() {
            break;
        }
        web.wait_network(Duration::from_millis(5));
    }
}

fn eval(page: &mut Page, web: &mut WebRuntime, src: &str) -> String {
    match web.eval(page, src) {
        Ok(v) => v,
        Err(e) => panic!("erro JS: {e}\nfonte: {src}"),
    }
}

#[test]
fn resource_timing_tells_what_was_fetched() {
    let (mut page, mut web) = open(
        "<script>seen = []; new PerformanceObserver(l => l.getEntries().forEach(e => seen.push(e.name.slice(-6) + ':' + e.initiatorType))).observe({ type: 'resource' });
         fetch('/a/meu'); fetch('https://outro.test/fechado'); fetch('https://outro.test/aberto');</script>",
    );
    for (js, want) in [
        ("seen.sort().join()", "/a/meu:fetch,aberto:fetch,echado:fetch"),
        ("performance.getEntriesByType('resource').length", "3"),
        ("P = n => performance.getEntriesByName(n)[0]; m = P('https://site.test/a/meu'); m instanceof PerformanceResourceTiming", "true"),
        ("[m.entryType, m.decodedBodySize, m.transferSize, m.responseStatus].join()", "resource,5,305,200"),
        ("m.startTime >= 0 && m.responseStart >= m.requestStart && m.responseEnd >= m.responseStart && m.duration === m.responseEnd - m.startTime", "true"),
        ("m.responseEnd <= performance.now()", "true"),
        ("m.toJSON().initiatorType", "fetch"),
        // Sem `Timing-Allow-Origin`, só começo e fim.
        ("f = P('https://outro.test/fechado'); [f.responseStart, f.requestStart, f.transferSize, f.decodedBodySize, f.responseStatus].join()", "0,0,0,0,0"),
        ("f.responseEnd >= f.fetchStart && f.fetchStart === f.startTime", "true"),
        ("P('https://outro.test/aberto').decodedBodySize", "5"),
        ("performance.clearResourceTimings(); performance.getEntriesByType('resource').length", "0"),
        ("performance.setResourceTimingBufferSize(1); full = 0; performance.onresourcetimingbufferfull = () => { full++; performance.setResourceTimingBufferSize(2) }; fetch('/1'); fetch('/2'); fetch('/3'); 0", "0"),
    ] {
        assert_eq!(eval(&mut page, &mut web, js), want, "{js}");
    }
    settle(&mut page, &mut web);
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "full + ':' + performance.getEntriesByType('resource').length"
        ),
        "2:2"
    );
}

#[test]
fn a_timer_does_not_overtake_an_answer_that_came_before_it() {
    // A página trava 150 ms: a resposta chega e, depois, o prazo vence.
    let (mut page, mut web) = open(
        "<script>log = []; fetch('/a').then(() => log.push('resposta')); setTimeout(() => log.push('prazo'), 100);
         for (const t = performance.now(); performance.now() - t < 150;);</script>",
    );
    assert_eq!(eval(&mut page, &mut web, "log.join()"), "resposta,prazo");
    // E a fila sempre cheia não prende os timers.
    eval(
        &mut page,
        &mut web,
        "c = new MessageChannel(); n = 0; c.port1.onmessage = () => { if (n < 1e4) c.port2.postMessage(++n) }; c.port2.postMessage(0); setTimeout(() => { n = 1e9 }, 5); 0",
    );
    for _ in 0..40 {
        web.run_tasks(&mut page, Duration::ZERO);
        web.run_timers(&mut page);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(eval(&mut page, &mut web, "n"), "1000000000");
}

#[test]
fn a_timer_does_not_wait_for_what_came_after_it() {
    let (mut page, mut web) = open("");
    web.hold_clock();
    // Dez tarefas esperando, e cada uma põe outra no fim da fila.
    eval(
        &mut page,
        &mut web,
        "c = new MessageChannel(); n = 0; at = -1; c.port1.onmessage = () => { if (++n < 1e3) c.port2.postMessage(0) };
         for (let i = 0; i < 10; i++) c.port2.postMessage(0); setTimeout(() => { at = n }, 5); 0",
    );
    let mut turns = 0;
    while eval(&mut page, &mut web, "at") == "-1" {
        turns += 1;
        assert!(turns < 100);
        web.advance_clock(4.0);
        web.run_tasks(&mut page, Duration::ZERO);
        web.run_timers(&mut page);
    }
    let at: usize = eval(&mut page, &mut web, "at").parse().unwrap();
    assert!((10..=12).contains(&at), "{at}");
}

/// Entrega ao conjunto o fim de tudo o que foi pedido, com `ok`.
fn finish_fonts(page: &mut Page, web: &mut WebRuntime, ok: bool) -> Vec<String> {
    let work = web.take_font_work(page);
    let keys: Vec<String> = work.loads.iter().map(|r| r.key()).collect();
    web.fonts_settled(keys.iter().map(|k| (k.clone(), ok)));
    settle(page, web);
    keys
}

#[test]
fn document_fonts_follow_the_real_loads() {
    let (mut page, mut web) = open(
        "<style>@font-face{font-family:K;src:url(k.ttf)}@font-face{font-family:K;font-weight:700;src:url(b.ttf)}</style>
         <script>F = document.fonts; log = []; for (const t of ['loading', 'loadingdone', 'loadingerror']) F.addEventListener(t, e => log.push(t + e.fontfaces.length));
         F.ready.then(s => { pronto = s === F })</script>",
    );
    for (js, want) in [
        ("F.size + ' ' + [...F].map(f => f.family + f.weight + f.status).join()", "2 Knormalunloaded,Kboldunloaded"),
        ("F instanceof FontFaceSet && [...F][0] === [...F][0] && [...F][0] instanceof FontFace", "true"),
        ("pronto + F.status", "trueloaded"),
        // Fonte que a página não declara não tem o que esperar.
        ("F.check('12px K') + ',' + F.check('12px Arial')", "false,true"),
        ("F.load('12px K', 'a').then(l => { got = l.map(f => f.weight + f.status).join() }); F.load('nada disso').catch(e => { bad = e.name }); 0", "0"),
        ("[...F][0].status", "loading"),
    ] {
        assert_eq!(eval(&mut page, &mut web, js), want, "{js}");
    }
    settle(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "F.status + bad"),
        "loadingSyntaxError"
    );
    let keys = finish_fonts(&mut page, &mut web, true);
    assert_eq!(keys.len(), 1);
    assert!(keys[0].contains("https://site.test/k.ttf"), "{keys:?}");
    for (js, want) in [
        ("got", "normalloaded"),
        (
            "F.check('12px K') + ',' + F.check('bold 12px K') + ',' + F.status",
            "true,false,loaded",
        ),
        ("log.join()", "loading0,loadingdone1"),
    ] {
        assert_eq!(eval(&mut page, &mut web, js), want, "{js}");
    }
}

#[test]
fn script_faces_enter_the_page() {
    let (mut page, mut web) = open("");
    let js = "z = new FontFace('Z', 'url(z.ttf)', { weight: '100 900', display: 'swap' }); z.load().catch(e => { erro = e.name }); z.weight + z.display + z.status";
    assert_eq!(eval(&mut page, &mut web, js), "100 900swaploading");
    assert_eq!(finish_fonts(&mut page, &mut web, false).len(), 1);
    assert_eq!(
        eval(&mut page, &mut web, "z.status + erro"),
        "errorNetworkError"
    );
    // Só depois do `add` ela vale para o texto.
    assert!(page.script_faces.is_empty());
    let js = "y = new FontFace('Y', new Uint8Array(4)); document.fonts.add(y).add(y); y.loaded.then(() => { veio = 1 }); document.fonts.size + y.status";
    assert_eq!(eval(&mut page, &mut web, js), "1loading");
    finish_fonts(&mut page, &mut web, true);
    assert_eq!(page.script_faces.len(), 1);
    assert_eq!(eval(&mut page, &mut web, "veio + y.status"), "1loaded");
    let js =
        "document.fonts.delete(y) + ',' + document.fonts.delete(y) + ',' + document.fonts.has(y)";
    assert_eq!(eval(&mut page, &mut web, js), "true,false,false");
    let work = web.take_font_work(&mut page);
    assert_eq!(
        (work.dropped.len(), page.script_faces.len(), work.changed),
        (1, 0, true)
    );
    let js = "f = new FontFace('X', 'isto nao'); f.loaded.catch(e => { ruim = e.name }); f.status";
    assert_eq!(eval(&mut page, &mut web, js), "error");
    settle(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "ruim"), "SyntaxError");
}

/// Uma página antiga em Shift_JIS, sem `charset` no cabeçalho.
struct Legacy;

impl ResourceLoader for Legacy {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        let mut body =
            b"<meta charset=Shift_JIS><title>\x93\xfa\x96\x7b</title><a href='?q=".to_vec();
        body.extend(b"\x93\xfa'>x</a>");
        Ok(Resource {
            url: url.to_string(),
            status: 200,
            content_type: "text/html".into(),
            body,
        })
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

#[test]
fn a_legacy_page_keeps_its_encoding() {
    let loader = Arc::new(Legacy);
    let mut page =
        rush_engine::load_document("https://antigo.test/", loader.as_ref(), None).unwrap();
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    settle(&mut page, &mut web);
    for (js, want) in [
        ("document.title + document.characterSet", "日本Shift_JIS"),
        // O texto da busca volta na codificação da página.
        ("document.links[0].search", "?q=%93%FA"),
        (
            "let b = document.createElement('base'); b.href = 'sub/';
             document.head.append(b); document.links[0].href + b.href",
            "https://antigo.test/sub/?q=%93%FAhttps://antigo.test/sub/",
        ),
        ("new URL('?q=日', 'https://a.test/').search", "?q=%E6%97%A5"),
    ] {
        assert_eq!(eval(&mut page, &mut web, js), want, "{js}");
    }
}
