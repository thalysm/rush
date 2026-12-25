//! Corpos grandes e pedidos presos: nada se perde em silêncio, e um servidor
//! que não responde não para os outros.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rush_engine::{BodySink, Page, Request, Resource, ResourceLoader, Response};
use rush_webapi::{Options, WebRuntime};

const PIECE: usize = 1 << 20;

#[derive(Default)]
struct Server {
    /// Bytes que a página já aceitou.
    sent: AtomicUsize,
    /// Presos em `preso.test`, e quantos foram cancelados.
    stuck: AtomicUsize,
    freed: Arc<AtomicUsize>,
}

/// O byte `i` de um corpo: o período não divide o tamanho de nenhum pedaço,
/// então um que falte aparece.
fn byte(i: usize) -> u8 {
    (i % 251) as u8
}

impl Server {
    fn hang(&self, sink: &mut dyn BodySink) -> Result<(), String> {
        self.stuck.fetch_add(1, Ordering::SeqCst);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (g, freed) = (gate.clone(), self.freed.clone());
        let once = AtomicBool::new(false);
        sink.on_cancel(Box::new(move || {
            if !once.swap(true, Ordering::SeqCst) {
                *g.0.lock().unwrap() = true;
                g.1.notify_all();
                freed.fetch_add(1, Ordering::SeqCst);
            }
        }));
        let mut open = gate.0.lock().unwrap();
        while !*open {
            open = gate.1.wait(open).unwrap();
        }
        Err("cancelado".into())
    }
}

impl ResourceLoader for Server {
    fn fetch(&self, _: &str) -> Result<Resource, String> {
        Err("sem documentos".into())
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }

    fn request(&self, req: &Request) -> Result<Response, String> {
        Ok(Response {
            url: req.url.clone(),
            status: 200,
            body: b"oi".to_vec(),
            ..Response::default()
        })
    }

    fn request_streaming(&self, req: &Request, sink: &mut dyn BodySink) -> Result<(), String> {
        if req.url.contains("preso") {
            return self.hang(sink);
        }
        let mut head = self.request(req)?;
        let Some(mb) = req.url.split_once("mb=").and_then(|p| p.1.parse().ok()) else {
            if sink.head(&head) {
                sink.data(b"oi");
            }
            return Ok(());
        };
        head.body.clear();
        if !sink.head(&head) {
            return Ok(());
        }
        for p in 0..mb {
            let piece: Vec<u8> = (p * PIECE..(p + 1) * PIECE).map(byte).collect();
            if !sink.data(&piece) {
                break;
            }
            self.sent.fetch_add(PIECE, Ordering::SeqCst);
        }
        Ok(())
    }
}

fn page() -> (Page, WebRuntime, Arc<Server>) {
    let loader = Arc::new(Server::default());
    let mut page = Page::from_html("https://a.test/", "<body></body>", loader.as_ref());
    let web = WebRuntime::new(&mut page, loader.clone(), Options::default());
    (page, web, loader)
}

/// Roda até `out` ter valor.
fn answer(page: &mut Page, web: &mut WebRuntime, src: &str) -> String {
    web.eval(page, &format!("var out = ''; {src}")).unwrap();
    let t0 = Instant::now();
    loop {
        web.run_tasks(page, Duration::from_millis(50));
        web.run_timers(page);
        let out = web.eval(page, "out").unwrap();
        if !out.is_empty() {
            return out;
        }
        assert!(t0.elapsed() < Duration::from_secs(120), "sem resposta");
        web.wait_network(Duration::from_millis(20));
    }
}

/// Confere o conteúdo sem um laço por byte: um pulo a cada 4 KB.
const CHECK: &str = "var pos = 0, bad = 0;
    function check(u) {
      for (var i = 0; i < u.length; i += 4093) if (u[i] !== (pos + i) % 251) bad++;
      pos += u.length;
    }";

#[test]
fn a_body_over_the_page_limit_arrives_whole() {
    let (mut p, mut w, _) = page();
    let src = format!(
        "{CHECK} fetch('/x?mb=140').then(r => r.arrayBuffer()).then(b => {{
           check(new Uint8Array(b)); out = pos + ' ' + bad; }}, e => out = 'erro ' + e)"
    );
    assert_eq!(
        answer(&mut p, &mut w, &src),
        format!("{} 0", 140 * PIECE),
        "arrayBuffer"
    );
    let src = "fetch('/x?mb=140').then(r => r.body.getReader()).then(rd => {
           (function next() { rd.read().then(r => {
             if (r.done) { out = pos + ' ' + bad; return; }
             check(r.value); next();
           }, e => out = 'erro ' + e); })();
         })";
    let src = format!("{CHECK} {src}");
    assert_eq!(answer(&mut p, &mut w, &src), format!("{} 0", 140 * PIECE));
}

#[test]
fn a_body_nobody_reads_holds_the_network() {
    let (mut p, mut w, srv) = page();
    let out = answer(
        &mut p,
        &mut w,
        "var kept; fetch('/x?mb=300').then(r => { kept = r; setTimeout(() => out = 'ok', 1500); })",
    );
    assert_eq!(out, "ok");
    let held = srv.sent.load(Ordering::SeqCst);
    assert!(held <= 130 * PIECE, "{held}");
    // Lido depois, chega inteiro.
    let src = format!(
        "{CHECK} kept.arrayBuffer().then(b => {{ check(new Uint8Array(b)); out = pos + ' ' + bad; }})"
    );
    assert_eq!(answer(&mut p, &mut w, &src), format!("{} 0", 300 * PIECE));
}

#[test]
fn a_body_too_big_for_memory_is_an_error() {
    let (mut p, mut w, _) = page();
    let src = "fetch('/x?mb=600').then(r => r.arrayBuffer()).then(b => out = 'veio ' + b.byteLength, e => out = e.name)";
    assert_eq!(answer(&mut p, &mut w, src), "TypeError");
}

#[test]
fn stuck_requests_leave_the_network_to_others() {
    let (mut p, mut w, srv) = page();
    let src = "var ctl = new AbortController(), failed = 0;
       for (var i = 0; i < 200; i++)
         fetch('https://preso' + i % 2 + '.test/' + i, { signal: ctl.signal }).catch(() => failed++);
       var x = new XMLHttpRequest(); x.open('GET', 'https://preso9.test/'); x.send();
       fetch('https://livre.test/').then(r => r.text()).then(t => out = t)";
    assert_eq!(answer(&mut p, &mut w, src), "oi");
    // Abortados, os que esperam o servidor soltam as threads na hora.
    let out = answer(
        &mut p,
        &mut w,
        "ctl.abort(); x.abort(); setTimeout(() => out = String(failed), 300)",
    );
    assert_eq!(out, "200");
    let t0 = Instant::now();
    while srv.freed.load(Ordering::SeqCst) < srv.stuck.load(Ordering::SeqCst) {
        assert!(t0.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
}
