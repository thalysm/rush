//! `fetch`/XHR/`document.cookie` sobre a porta de rede completa
//! (`ResourceLoader::request`), com um carregador falso que registra os
//! pedidos.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rush_engine::{
    Credentials, Page, Request, RequestMode, Resource, ResourceLoader, Response, ResponseType,
};
use rush_webapi::{Options, WebRuntime};

#[derive(Default)]
struct Fake {
    seen: Mutex<Vec<Request>>,
    jar: Mutex<Vec<String>>,
}

fn ok(url: &str, ct: &str, body: &[u8]) -> Response {
    Response {
        url: url.into(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-type".into(), ct.into())],
        body: body.to_vec(),
        ..Response::default()
    }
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
        self.seen.lock().unwrap().push(req.clone());
        let path = req.url.split_once(".test").map_or("", |p| p.1);
        let path = path.split('?').next().unwrap_or("");
        match path {
            "/echo" => {
                let body = req.body.clone().unwrap_or_default();
                let mut r = ok(&req.url, "text/plain", &body);
                r.status = 201;
                r.status_text = "Created".into();
                r.headers.push(("x-a".into(), "1".into()));
                r.headers.push(("x-a".into(), "2".into()));
                r.headers.push(("set-cookie".into(), "s=segredo".into()));
                Ok(r)
            }
            "/binario" => Ok(ok(
                &req.url,
                "text/plain; charset=x-user-defined",
                &[0x41, 0x80, 0xff],
            )),
            "/latino" => Ok(ok(
                &req.url,
                "text/plain; charset=ISO-8859-1",
                &[0x63, 0xe9],
            )),
            "/old" => {
                let mut r = ok("https://exemplo.test/new", "text/plain", b"novo");
                r.redirected = true;
                Ok(r)
            }
            "/opaco" => {
                let mut r = ok(&req.url, "text/plain", b"secreto");
                r.kind = if req.mode == RequestMode::NoCors {
                    ResponseType::Opaque
                } else {
                    ResponseType::Cors
                };
                Ok(r)
            }
            "/bloqueado" => Err(format!("CORS: acesso a '{}' bloqueado", req.url)),
            "/lento" => {
                std::thread::sleep(Duration::from_millis(300));
                Ok(ok(&req.url, "text/plain", b"tarde"))
            }
            _ => Ok(ok(&req.url, "text/plain", b"x")),
        }
    }

    fn document_cookie(&self, _url: &str) -> Option<String> {
        Some(self.jar.lock().unwrap().join("; "))
    }

    fn set_document_cookie(&self, _url: &str, cookie: &str) -> bool {
        let pair = cookie.split(';').next().unwrap_or("").trim().to_string();
        self.jar.lock().unwrap().push(pair);
        true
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

fn settle(page: &mut Page, web: &mut WebRuntime) {
    let t0 = std::time::Instant::now();
    loop {
        web.run_tasks(page, Duration::from_secs(1));
        web.run_timers(page);
        if web.is_quiet() && web.next_wake_time().is_none() {
            break;
        }
        if t0.elapsed() > Duration::from_secs(3) {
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

fn seen(l: &Fake, path: &str) -> Vec<Request> {
    l.seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.url.ends_with(path))
        .cloned()
        .collect()
}

#[test]
fn request_bodies_and_headers() {
    let (mut page, mut web, loader) = page();
    eval(
        &mut page,
        &mut web,
        "fetch('/echo?a', { method: 'post', body: JSON.stringify({ n: 1 }),
            headers: { 'Content-Type': 'application/json', 'X-Token': 't', 'Cookie': 'roubado=1' } });
         fetch('/echo?b', { method: 'PUT', body: new URLSearchParams({ q: 'a b', r: 'ç' }) });
         var fd = new FormData(); fd.append('nome', 'Ana'); fd.append('arq', new Blob(['oi'], { type: 'text/plain' }));
         fetch('/echo?c', { method: 'POST', body: fd });
         fetch('/echo?d', { method: 'PATCH', body: new Uint8Array([1, 2, 255]).buffer });
         fetch('/echo?e', { method: 'DELETE', body: new Blob(['xy'], { type: 'application/x-test' }), credentials: 'include' });",
    );
    settle(&mut page, &mut web);

    let a = &seen(&loader, "/echo?a")[0];
    assert_eq!(a.method, "POST");
    assert_eq!(a.header("content-type"), Some("application/json"));
    assert_eq!(a.header("x-token"), Some("t"));
    assert_eq!(a.header("cookie"), None, "cabeçalho proibido não passa");
    assert_eq!(a.body.as_deref(), Some(&b"{\"n\":1}"[..]));
    assert_eq!(a.mode, RequestMode::Cors);
    assert_eq!(a.credentials, Credentials::SameOrigin);
    assert_eq!(a.origin.as_deref(), Some("https://exemplo.test"));
    assert_eq!(
        a.referrer.as_deref(),
        Some("https://exemplo.test/index.html")
    );

    let b = &seen(&loader, "/echo?b")[0];
    assert_eq!(b.method, "PUT");
    assert_eq!(b.body.as_deref(), Some(&b"q=a+b&r=%C3%A7"[..]));
    assert!(b
        .header("content-type")
        .unwrap()
        .starts_with("application/x-www-form-urlencoded"));

    let c = &seen(&loader, "/echo?c")[0];
    let ct = c.header("content-type").unwrap().to_string();
    let boundary = ct
        .strip_prefix("multipart/form-data; boundary=")
        .expect(&ct);
    let body = String::from_utf8(c.body.clone().unwrap()).unwrap();
    assert!(body.starts_with(&format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"nome\"\r\n\r\nAna\r\n"
    )));
    assert!(
        body.contains("name=\"arq\"; filename=\"blob\"\r\nContent-Type: text/plain\r\n\r\noi\r\n")
    );
    assert!(body.ends_with(&format!("--{boundary}--\r\n")));

    let d = &seen(&loader, "/echo?d")[0];
    assert_eq!(d.method, "PATCH");
    assert_eq!(d.body.as_deref(), Some(&[1u8, 2, 255][..]));

    let e = &seen(&loader, "/echo?e")[0];
    assert_eq!(e.method, "DELETE");
    assert_eq!(e.body.as_deref(), Some(&b"xy"[..]));
    assert_eq!(e.header("content-type"), Some("application/x-test"));
    assert_eq!(e.credentials, Credentials::Include);
}

#[test]
fn response_fields_and_filtering() {
    let (mut page, mut web, _) = page();
    eval(
        &mut page,
        &mut web,
        "window.out = {};
         fetch('/echo', { method: 'POST', body: 'oi' }).then(function (r) {
           out.echo = [r.status, r.statusText, r.ok, r.headers.get('x-a'), r.headers.get('set-cookie'),
                       r.type, r.redirected, r.url].join('|');
           return r.text();
         }).then(function (t) { out.body = t; });
         fetch('/old').then(function (r) { out.redir = r.redirected + '|' + r.url; });
         fetch('https://outro.test/opaco', { mode: 'no-cors' }).then(function (r) {
           out.opaque = [r.type, r.status, r.ok, r.url, r.headers.get('content-type')].join('|');
           return r.text();
         }).then(function (t) { out.opaqueBody = '[' + t + ']'; });
         fetch('https://outro.test/opaco').then(function (r) { out.cors = r.type + '|' + r.status; });
         fetch('https://outro.test/bloqueado').catch(function (e) { out.blocked = e.name + ': ' + e.message; });
         fetch('/x', { method: 'HEAD' }).then(function (r) { out.head = String(r.body); });",
    );
    settle(&mut page, &mut web);
    let r = eval(
        &mut page,
        &mut web,
        "[out.echo, out.body, out.redir, out.opaque, out.opaqueBody, out.cors, out.blocked, out.head].join('\\n')",
    );
    assert_eq!(
        r,
        "201|Created|true|1, 2||basic|false|https://exemplo.test/echo\n\
         oi\n\
         true|https://exemplo.test/new\n\
         opaque|0|false||\n\
         []\n\
         cors|200\n\
         TypeError: Failed to fetch\n\
         null"
    );
}

#[test]
fn abort_signal_cancels() {
    let (mut page, mut web, _) = page();
    eval(
        &mut page,
        &mut web,
        "window.out = [];
         var c = new AbortController();
         fetch('/lento', { signal: c.signal }).then(function () { out.push('resolveu'); },
           function (e) { out.push('rejeitou:' + e.name); });
         setTimeout(function () { c.abort(); }, 10);
         fetch('/x', { signal: AbortSignal.abort() }).catch(function (e) { out.push('já:' + e.name); });
         var x = new XMLHttpRequest();
         x.open('GET', '/lento');
         x.onabort = function () { out.push('xhr-abort:' + x.readyState + ':' + x.status); };
         x.onload = function () { out.push('xhr-load'); };
         x.send();
         x.abort();",
    );
    settle(&mut page, &mut web);
    let r = eval(&mut page, &mut web, "out.sort().join(' ')");
    assert_eq!(r, "já:AbortError rejeitou:AbortError xhr-abort:4:0");
}

/// O charset da resposta vale para o texto do XHR (o Google Maps recebe os
/// blocos do mapa assim); o `fetch` lê sempre UTF-8.
#[test]
fn charset_da_resposta() {
    let (mut page, mut web, _) = page();
    let r = eval(
        &mut page,
        &mut web,
        "function ler(u, mime, tipo) { var x = new XMLHttpRequest(); x.open('GET', u, false); if (mime) x.overrideMimeType(mime); x.send(); return x.responseText }
         window.bin = function (s) { return Array.from(s, function (c) { return c.charCodeAt(0).toString(16) }).join() };
         window.t = ''; fetch('/latino').then(function (r) { return r.text() }).then(function (v) { t = v });
         [bin(ler('/binario')), ler('/latino'), bin(ler('/latino', 'text/plain; charset=x-user-defined'))].join(' ')",
    );
    assert_eq!(r, "41,f780,f7ff cé 63,f7e9");
    settle(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "t"), "c\u{fffd}");
}

#[test]
fn xhr_full_request() {
    let (mut page, mut web, loader) = page();
    eval(
        &mut page,
        &mut web,
        "window.out = [];
         var x = new XMLHttpRequest();
         x.open('POST', '/echo?xhr');
         x.setRequestHeader('Content-Type', 'application/json');
         x.setRequestHeader('X-Multi', 'a');
         x.setRequestHeader('X-Multi', 'b');
         x.withCredentials = true;
         x.onload = function () {
           out.push(x.status + ':' + x.statusText + ':' + x.responseText + ':' + x.getResponseHeader('X-A'));
           out.push(JSON.stringify(x.getAllResponseHeaders()));
         };
         x.send('{\"k\":true}');
         var s = new XMLHttpRequest();
         s.open('GET', '/echo?sync', false);
         s.send();
         out.push('sync:' + s.readyState + ':' + s.status);",
    );
    settle(&mut page, &mut web);
    let r = eval(&mut page, &mut web, "out.join(' ')");
    assert_eq!(
        r,
        "sync:4:201 201:Created:{\"k\":true}:1, 2 \"content-type: text/plain\\r\\nx-a: 1, 2\\r\\n\""
    );
    let x = &seen(&loader, "/echo?xhr")[0];
    assert_eq!(x.header("x-multi"), Some("a, b"));
    assert_eq!(x.header("content-type"), Some("application/json"));
    assert_eq!(x.credentials, Credentials::Include);
}

#[test]
fn document_cookie_uses_loader_jar() {
    let (mut page, mut web, loader) = page();
    let r = eval(
        &mut page,
        &mut web,
        "document.cookie = 'a=1; path=/'; document.cookie = 'b=2'; document.cookie",
    );
    assert_eq!(r, "a=1; b=2");
    assert_eq!(loader.jar.lock().unwrap().len(), 2);
}

/// O `fetch` usa os campos internos do `Request`, não as propriedades
/// públicas: o YouTube sobrescreve `url`/`method`/`mode` com getters num
/// `Request` de `data:` para testar se o `fetch` é nativo, e espera de volta
/// o JSON da URL `data:` (sem nenhum pedido de rede).
#[test]
fn fetch_ignores_overridden_request_getters() {
    let (mut page, mut web, l) = page();
    eval(
        &mut page,
        &mut web,
        r#"globalThis.out = 'pendente';
        var w = new Request('data:application/json;base64,' + btoa('{"ok":42}'));
        Object.defineProperty(w, 'url', { get() { return 'https://exemplo.test/echo'; } });
        Object.defineProperty(w, 'method', { get() { return 'POST'; } });
        Object.defineProperty(w, 'mode', { get() { return 'same-origin'; } });
        Object.defineProperty(w, 'body', { get() { return new ReadableStream(); } });
        fetch(w).then(r => r.json()).then(j => { out = 'ok=' + j.ok; }, e => { out = 'erro ' + e; });"#,
    );
    settle(&mut page, &mut web);
    assert_eq!(eval(&mut page, &mut web, "out"), "ok=42");
    assert!(seen(&l, "/echo").is_empty(), "não deve ir à rede");
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "[Request, Response, Headers].map(c => Object.prototype.toString.call(c === Request ? new c('/x') : new c())).join()"
        ),
        "[object Request],[object Response],[object Headers]"
    );
}
