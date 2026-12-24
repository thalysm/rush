//! O que a página enxerga das próprias buscas: `performance` com os pedidos
//! de rede.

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
