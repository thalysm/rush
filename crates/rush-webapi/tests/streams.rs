//! Corpo em fluxo (`Response.body`, `TextDecoderStream`, `tee`...),
//! Streams/Blob/FileReader em JS puro, `EventSource` e `WebSocket`, sobre
//! um carregador falso que entrega o corpo em pedaços espaçados e ecoa os
//! WebSockets.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rush_engine::{
    BodySink, Page, Request, Resource, ResourceLoader, Response, SocketEvent, SocketHandle,
    SocketRequest,
};
use rush_webapi::{Options, WebRuntime};

#[derive(Default)]
struct Fake {
    /// `Last-Event-ID` de cada conexão ao `/sse`.
    sse_ids: Mutex<Vec<Option<String>>>,
    /// Pedaços que o `/longo` chegou a entregar antes do cancelamento.
    long_sent: Mutex<usize>,
}

fn head(url: &str, ct: &str) -> Response {
    Response {
        url: url.into(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-type".into(), ct.into())],
        ..Response::default()
    }
}

fn path(url: &str) -> &str {
    let p = url.split_once(".test").map_or("", |p| p.1);
    p.split('?').next().unwrap_or("")
}

impl ResourceLoader for Fake {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        self.request(&Request::get(url))
            .map(Response::into_resource)
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }

    fn request(&self, req: &Request) -> Result<Response, String> {
        let mut r = head(&req.url, "text/plain");
        r.body = b"inteiro".to_vec();
        Ok(r)
    }

    fn request_streaming(&self, req: &Request, sink: &mut dyn BodySink) -> Result<(), String> {
        let gap = || std::thread::sleep(Duration::from_millis(30));
        match path(&req.url) {
            "/pedacos" => {
                if !sink.head(&head(&req.url, "text/plain")) {
                    return Ok(());
                }
                for c in ["um,", "dois,", "três"] {
                    gap();
                    if !sink.data(c.as_bytes()) {
                        return Ok(());
                    }
                }
                Ok(())
            }
            // "ação" com o "ç" (C3 A7) partido entre dois pedaços.
            "/utf8" => {
                sink.head(&head(&req.url, "text/plain; charset=utf-8"));
                sink.data(b"a\xC3");
                gap();
                sink.data(b"\xA7\xC3\xA3o");
                Ok(())
            }
            "/longo" => {
                sink.head(&head(&req.url, "application/octet-stream"));
                for _ in 0..200 {
                    gap();
                    if !sink.data(&[7u8; 1000]) {
                        return Ok(());
                    }
                    *self.long_sent.lock().unwrap() += 1;
                }
                Ok(())
            }
            "/sse" => {
                let last = req.header("last-event-id").map(str::to_string);
                let first = last.is_none();
                self.sse_ids.lock().unwrap().push(last);
                sink.head(&head(&req.url, "text/event-stream"));
                if first {
                    // Linhas partidas entre pedaços, CRLF, comentário, `retry`.
                    for c in [
                        "retry: 40\n: comentário\n\ndata: u",
                        "m\r\n\r\nevent: x\ndata: dois\ndata: tr",
                        "ês\nid: 7\n\n",
                    ] {
                        gap();
                        sink.data(c.as_bytes());
                    }
                } else {
                    gap();
                    sink.data(b"data: fim\n\n");
                }
                // Fim da conexão: o EventSource reconecta.
                Ok(())
            }
            "/sse-errado" => {
                sink.head(&head(&req.url, "text/html"));
                Ok(())
            }
            _ => {
                let r = self.request(req)?;
                if sink.head(&r) {
                    sink.data(&r.body);
                }
                Ok(())
            }
        }
    }

    fn open_socket(
        &self,
        req: &SocketRequest,
        on_event: Box<dyn FnMut(SocketEvent) + Send>,
    ) -> Result<Arc<dyn SocketHandle>, String> {
        let ev = Arc::new(Mutex::new(on_event));
        if req.url.contains("recusa") {
            let ev = ev.clone();
            std::thread::spawn(move || {
                let mut f = ev.lock().unwrap();
                f(SocketEvent::Error("recusado".into()));
                f(SocketEvent::Closed {
                    code: 1006,
                    reason: String::new(),
                    clean: false,
                });
            });
        } else {
            let protocol = req.protocols.first().cloned().unwrap_or_default();
            let ev = ev.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(10));
                (ev.lock().unwrap())(SocketEvent::Open {
                    protocol,
                    extensions: "permessage-deflate".into(),
                });
            });
        }
        Ok(Arc::new(Echo { ev }))
    }
}

type EvSink = Arc<Mutex<Box<dyn FnMut(SocketEvent) + Send>>>;

/// WebSocket de eco: devolve cada mensagem (de outra thread).
struct Echo {
    ev: EvSink,
}

impl Echo {
    fn later(&self, e: SocketEvent) {
        let ev = self.ev.clone();
        std::thread::spawn(move || (ev.lock().unwrap())(e));
    }
}

impl SocketHandle for Echo {
    fn send_text(&self, text: &str) -> bool {
        self.later(SocketEvent::Text(format!("eco:{text}")));
        true
    }
    fn send_binary(&self, data: &[u8]) -> bool {
        let mut d = data.to_vec();
        d.reverse();
        self.later(SocketEvent::Binary(d));
        true
    }
    fn close(&self, code: u16, reason: &str) {
        self.later(SocketEvent::Closed {
            code,
            reason: reason.into(),
            clean: true,
        });
    }
    fn buffered(&self) -> usize {
        0
    }
}

fn page() -> (Page, WebRuntime, Arc<Fake>) {
    let loader = Arc::new(Fake::default());
    let mut page = Page::from_html(
        "https://exemplo.test/index.html",
        "<body></body>",
        loader.as_ref(),
    );
    let opts = Options {
        log: Some(Box::new(|m| eprintln!("{m}"))),
        ..Options::default()
    };
    let web = WebRuntime::new(&mut page, loader.clone(), opts);
    (page, web, loader)
}

fn eval(page: &mut Page, web: &mut WebRuntime, src: &str) -> String {
    match web.eval(page, src) {
        Ok(v) => v,
        Err(e) => panic!("erro JS: {e}\nfonte: {src}"),
    }
}

/// Roda tarefas, timers e rede até `window.fim` (ou 5 s).
fn run_until_done(page: &mut Page, web: &mut WebRuntime) {
    let t0 = std::time::Instant::now();
    loop {
        web.run_tasks(page, Duration::from_secs(1));
        web.run_timers(page);
        if eval(page, web, "String(!!window.fim)") == "true" {
            return;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "não terminou: {}",
            eval(page, web, "JSON.stringify(window.out)")
        );
        if let Some(t) = web.next_wake_time() {
            let now = web.now();
            if t <= now {
                continue;
            }
            if web.network_pending() == 0 && t - now > 0.0 {
                // Timers à frente e nada na rede: espera um pouco por
                // eventos de soquete e adianta o relógio.
                web.wait_network(Duration::from_millis(5));
                web.advance_clock((t - now).min(20.0));
                continue;
            }
        }
        web.wait_network(Duration::from_millis(20));
    }
}

#[test]
fn response_body_streams_as_it_arrives() {
    let (mut page, mut web, loader) = page();
    eval(
        &mut page,
        &mut web,
        r#"window.out = {};
        var pend = 6;
        function ok() { if (--pend === 0) window.fim = true; }
        fetch('/pedacos').then(function (r) {
          var rd = r.body.getReader();
          var parts = [];
          out.lockedAfter = String(r.body.locked) + '|' + r.bodyUsed;
          function step() {
            return rd.read().then(function (x) {
              if (x.done) { out.reader = parts.join('/') + '|' + r.bodyUsed; ok(); return; }
              parts.push(x.value.constructor.name + ':' + new TextDecoder().decode(x.value));
              return step();
            });
          }
          return step();
        });
        fetch('/pedacos').then(function (r) { return r.text(); }).then(function (t) { out.text = t; ok(); });
        fetch('/pedacos').then(function (r) {
          var c = r.clone();
          return Promise.all([r.text(), c.arrayBuffer()]);
        }).then(function (v) { out.clone = v[0] + '|' + v[1].byteLength; ok(); });
        fetch('/utf8').then(function (r) {
          var rd = r.body.pipeThrough(new TextDecoderStream()).getReader();
          var s = [];
          function step() {
            return rd.read().then(function (x) {
              if (x.done) { out.utf8 = s.join('+'); ok(); return; }
              s.push(x.value);
              return step();
            });
          }
          return step();
        });
        (async function () {
          var r = await fetch('/pedacos');
          var n = 0;
          for await (var c of r.body) n += c.length;
          out.forAwait = n;
          ok();
        })();
        fetch('/longo').then(function (r) {
          var rd = r.body.getReader();
          return rd.read().then(function () { return rd.cancel('chega'); });
        }).then(function () { out.cancel = 'ok'; setTimeout(ok, 200); });
        "#,
    );
    run_until_done(&mut page, &mut web);
    let r = eval(
        &mut page,
        &mut web,
        "[out.lockedAfter, out.reader, out.text, out.clone, out.utf8, out.forAwait, out.cancel].join('\\n')",
    );
    assert_eq!(
        r,
        "true|false\n\
         Uint8Array:um,/Uint8Array:dois,/Uint8Array:três|true\n\
         um,dois,três\n\
         um,dois,três|13\n\
         a+ção\n\
         13\n\
         ok"
    );
    // O cancelamento interrompe o envio (bem antes dos 200 pedaços).
    let sent = *loader.long_sent.lock().unwrap();
    assert!(sent < 50, "{sent} pedaços depois do cancel");
}

#[test]
fn streams_blob_and_file_reader() {
    let (mut page, mut web, _) = page();
    eval(
        &mut page,
        &mut web,
        r#"window.out = {};
        var pend = 7;
        function ok() { if (--pend === 0) window.fim = true; }
        // Pull com contrapressão: com highWaterMark 2, só puxa o que cabe.
        var pulls = 0;
        var rs = new ReadableStream({
          pull: function (c) { pulls++; c.enqueue(pulls); if (pulls === 5) c.close(); }
        }, { highWaterMark: 2 });
        setTimeout(function () {
          out.pullsBefore = pulls;
          var t = rs.tee();
          Promise.all([readAllOf(t[0]), readAllOf(t[1])]).then(function (v) { out.tee = v[0] + '|' + v[1]; ok(); });
        }, 0);
        function readAllOf(s) {
          var rd = s.getReader(), acc = [];
          function step() { return rd.read().then(function (x) { if (x.done) return acc.join(','); acc.push(x.value); return step(); }); }
          return step();
        }
        // TransformStream + pipeTo + WritableStream.
        var got = [];
        var ws = new WritableStream({
          write: function (c) { return new Promise(function (res) { setTimeout(function () { got.push(c); res(); }, 1); }); },
          close: function () { got.push('fechou'); }
        });
        var up = new TransformStream({ transform: function (c, ctl) { ctl.enqueue(String(c).toUpperCase()); } });
        ReadableStream.from(['a', 'b', 'c']).pipeThrough(up).pipeTo(ws).then(function () { out.pipe = got.join(','); ok(); });
        // Escritor: ready/desiredSize/close.
        var w2 = new WritableStream({}, new CountQueuingStrategy({ highWaterMark: 2 })).getWriter();
        out.desired = w2.desiredSize;
        w2.write('x');
        out.desired2 = w2.desiredSize;
        w2.close().then(function () { out.wclosed = true; ok(); });
        // Erro propaga do fluxo ao leitor.
        new ReadableStream({ start: function (c) { c.error(new TypeError('quebrou')); } }).getReader().read()
          .catch(function (e) { out.err = e.message; ok(); });
        // Blob/File/FileReader/URL.createObjectURL.
        var b = new Blob(['olá ', new Uint8Array([109, 117, 110, 100, 111])], { type: 'Text/Plain' });
        var f = new File([b], 'a.txt', { lastModified: 5 });
        out.blob = [b.size, b.type, f.name, f.lastModified, f instanceof Blob, b.slice(0, 3, 'x/y').type].join('|');
        var fr = new FileReader();
        fr.onload = function () { out.reader = fr.readyState + '|' + fr.result; ok(); };
        fr.readAsDataURL(new Blob(['oi'], { type: 'text/plain' }));
        out.readerState = fr.readyState;
        b.stream().getReader().read().then(function (x) { return new Blob([x.value]).text(); })
          .then(function (t) { out.blobStream = t; ok(); });
        var u = URL.createObjectURL(f);
        fetch(u).then(function (r) { return r.text(); }).then(function (t) { out.blobUrl = t; ok(); });
        "#,
    );
    run_until_done(&mut page, &mut web);
    let r = eval(
        &mut page,
        &mut web,
        "[out.pullsBefore, out.tee, out.pipe, out.desired, out.desired2, out.wclosed, out.err, out.blob,
          out.readerState, out.reader, out.blobStream, out.blobUrl].join('\\n')",
    );
    assert_eq!(
        r,
        "2\n\
         1,2,3,4,5|1,2,3,4,5\n\
         A,B,C,fechou\n\
         2\n\
         1\n\
         true\n\
         quebrou\n\
         10|text/plain|a.txt|5|true|x/y\n\
         1\n\
         2|data:text/plain;base64,b2k=\n\
         olá mundo\n\
         olá mundo"
    );
}

#[test]
fn event_source_parses_and_reconnects() {
    let (mut page, mut web, loader) = page();
    eval(
        &mut page,
        &mut web,
        r#"window.out = [];
        var es = new EventSource('/sse');
        out.push('estado:' + es.readyState + ':' + (es.url === location.origin + '/sse'));
        es.onopen = function () { out.push('open:' + es.readyState); };
        es.onmessage = function (e) {
          out.push('msg:' + e.data + ':' + e.lastEventId + ':' + e.origin);
          if (e.data === 'fim') { es.close(); out.push('fechado:' + es.readyState); window.fim = true; }
        };
        es.addEventListener('x', function (e) { out.push('x:' + JSON.stringify(e.data) + ':' + e.lastEventId); });
        es.onerror = function () { out.push('erro:' + es.readyState); };
        var bad = new EventSource('/sse-errado');
        bad.onerror = function () { window.ruim = 'ruim:' + bad.readyState; };
        "#,
    );
    run_until_done(&mut page, &mut web);
    let r = eval(&mut page, &mut web, "window.ruim + '\\n' + out.join('\\n')");
    assert_eq!(
        r,
        "ruim:2\n\
         estado:0:true\n\
         open:1\n\
         msg:um::https://exemplo.test\n\
         x:\"dois\\ntrês\":7\n\
         erro:0\n\
         open:1\n\
         msg:fim:7:https://exemplo.test\n\
         fechado:2"
    );
    assert_eq!(
        *loader.sse_ids.lock().unwrap(),
        vec![None, Some("7".to_string())]
    );
}

#[test]
fn websocket_echo_and_close() {
    let (mut page, mut web, _) = page();
    eval(
        &mut page,
        &mut web,
        r#"window.out = [];
        function tryNew(u, p) { try { new WebSocket(u, p); return 'ok'; } catch (e) { return e.name; } }
        out.push('erros:' + [tryNew('ftp://x.test/'), tryNew('wss://x.test/#a'), tryNew('wss://x.test/', ['a', 'a']),
                             tryNew('ws://x.test/')].join(','));
        var ws = new WebSocket('/eco', ['chat', 'super']);
        out.push('url:' + ws.url + ':' + ws.readyState);
        try { ws.send('cedo'); } catch (e) { out.push('cedo:' + e.name); }
        ws.binaryType = 'arraybuffer';
        ws.onopen = function (e) {
          out.push('open:' + ws.protocol + ':' + ws.extensions + ':' + e.isTrusted);
          ws.send('oi');
        };
        ws.onmessage = function (e) {
          if (typeof e.data === 'string') {
            out.push('texto:' + e.data);
            ws.send(new Uint8Array([1, 2, 3]));
          } else {
            out.push('bin:' + (e.data instanceof ArrayBuffer) + ':' + Array.from(new Uint8Array(e.data)).join(','));
            try { ws.close(1001); } catch (x) { out.push('close1001:' + x.name); }
            ws.close(1000, 'tchau');
            out.push('closing:' + ws.readyState);
          }
        };
        ws.onclose = function (e) {
          out.push('close:' + e.code + ':' + e.reason + ':' + e.wasClean + ':' + ws.readyState);
          var bad = new WebSocket('wss://recusa.test/');
          bad.onerror = function () { out.push('recusa-erro'); };
          bad.onclose = function (e) { out.push('recusa:' + e.code + ':' + e.wasClean); window.fim = true; };
        };
        "#,
    );
    run_until_done(&mut page, &mut web);
    let r = eval(&mut page, &mut web, "out.join('\\n')");
    assert_eq!(
        r,
        "erros:SyntaxError,SyntaxError,SyntaxError,SecurityError\n\
         url:wss://exemplo.test/eco:0\n\
         cedo:InvalidStateError\n\
         open:chat:permessage-deflate:true\n\
         texto:eco:oi\n\
         bin:true:3,2,1\n\
         close1001:InvalidAccessError\n\
         closing:2\n\
         close:1000:tchau:true:3\n\
         recusa-erro\n\
         recusa:1006:false"
    );
}

#[test]
fn compression_streams_go_both_ways() {
    let (mut page, mut web, _) = page();
    eval(
        &mut page,
        &mut web,
        r#"window.out = [];
        function text(rs) { return new Response(rs).text(); }
        function chunks(list) { return new ReadableStream({ start: function (c) { list.forEach(function (x) { c.enqueue(x); }); c.close(); } }); }
        function why(p) { return p.then(function () { return 'passou'; }, function (e) { return e.name; }); }
        (async function () {
          var long = 'olá mundo '.repeat(30000);
          for (var f of ['gzip', 'deflate', 'deflate-raw']) {
            var z = await new Response(new Blob([long]).stream().pipeThrough(new CompressionStream(f))).arrayBuffer();
            var back = await text(new Blob([z]).stream().pipeThrough(new DecompressionStream(f)));
            out.push(f + ':' + (z.byteLength < 3000) + ':' + (back === long));
          }
          // Um gzip feito por outro programa ("oi").
          var gz = Uint8Array.from([31, 139, 8, 0, 0, 0, 0, 0, 0, 255, 203, 207, 4, 0, 107, 188, 210, 151, 2, 0, 0, 0]);
          out.push(await text(chunks([gz.slice(0, 5), gz.slice(5).buffer]).pipeThrough(new DecompressionStream('gzip'))));
          out.push(await why(text(chunks([gz.slice(0, 15)]).pipeThrough(new DecompressionStream('gzip')))));
          out.push(await why(text(chunks(['texto']).pipeThrough(new CompressionStream('gzip')))));
          try { new CompressionStream('br'); } catch (e) { out.push(e.name); }
          // Quem lê devagar não recebe tudo de uma vez.
          var zeros = await new Response(new Blob([new Uint8Array(8 << 20)]).stream().pipeThrough(new CompressionStream('gzip'))).blob();
          var ds = new DecompressionStream('gzip'), rd = ds.readable.getReader(), w = ds.writable.getWriter();
          w.write(await zeros.arrayBuffer()).catch(function () {});
          var first = await rd.read();
          out.push(first.value.length <= 131072 && zeros.size < 20000);
          await rd.cancel('chega');
          out.push(String(ds) + String(new CompressionStream('gzip')));
          window.fim = true;
        })().catch(function (e) { out.push('erro: ' + e); window.fim = true; });
        "#,
    );
    run_until_done(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "out.join('\\n')"),
        "gzip:true:true\ndeflate:true:true\ndeflate-raw:true:true\noi\nTypeError\nTypeError\n\
         TypeError\ntrue\n[object DecompressionStream][object CompressionStream]"
    );
}
