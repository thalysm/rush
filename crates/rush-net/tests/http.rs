//! Testes do `NetLoader` contra um servidor HTTP/1.1 local (127.0.0.1,
//! `std::net`, sem dependências): métodos e corpos, redirecionamentos,
//! cookies, cache com revalidação, CORS, gzip/deflate e o limite por host.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rush_engine::{
    CacheMode, Credentials, Destination, RedirectMode, Request, RequestMode, ResourceLoader,
    ResponseType,
};
use rush_net::NetLoader;

/// Pedido como o servidor viu.
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn reply(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Reply {
    Reply {
        status,
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: body.to_vec(),
    }
}

type Handler = dyn Fn(&Seen) -> Reply + Send + Sync;

struct Server {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    /// Pico de conexões atendendo pedidos ao mesmo tempo.
    peak: Arc<AtomicUsize>,
}

impl Server {
    fn start(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let peak = Arc::new(AtomicUsize::new(0));
        let busy = Arc::new(AtomicUsize::new(0));
        let handler: Arc<Handler> = Arc::new(handler);
        let (s2, p2) = (seen.clone(), peak.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (h, s, p, b) = (handler.clone(), s2.clone(), p2.clone(), busy.clone());
                std::thread::spawn(move || serve(stream, &*h, &s, &p, &b));
            }
        });
        Server { port, seen, peak }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    fn count(&self, method: &str, path: &str) -> usize {
        self.seen()
            .iter()
            .filter(|s| s.method == method && s.path == path)
            .count()
    }
}

/// Atende uma conexão (keep-alive: vários pedidos em sequência).
fn serve(
    stream: TcpStream,
    h: &Handler,
    seen: &Mutex<Vec<Seen>>,
    peak: &AtomicUsize,
    busy: &AtomicUsize,
) {
    let mut out = stream.try_clone().unwrap();
    let mut r = BufReader::new(stream);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let path = parts.next().unwrap_or("").to_string();
        let mut headers = HashMap::new();
        loop {
            let mut l = String::new();
            if r.read_line(&mut l).unwrap_or(0) == 0 {
                return;
            }
            let l = l.trim_end();
            if l.is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
        let n: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0; n];
        if r.read_exact(&mut body).is_err() {
            return;
        }
        let req = Seen {
            method,
            path,
            headers,
            body,
        };
        let now = busy.fetch_add(1, Ordering::SeqCst) + 1;
        peak.fetch_max(now, Ordering::SeqCst);
        seen.lock().unwrap().push(req.clone());
        let rep = h(&req);
        busy.fetch_sub(1, Ordering::SeqCst);
        let mut head = format!("HTTP/1.1 {} X\r\n", rep.status);
        for (k, v) in &rep.headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        let no_body = req.method == "HEAD" || rep.status == 304 || rep.status == 204;
        head.push_str(&format!("Content-Length: {}\r\n\r\n", rep.body.len()));
        if out.write_all(head.as_bytes()).is_err() {
            return;
        }
        if !no_body && out.write_all(&rep.body).is_err() {
            return;
        }
    }
}

/// Eco: método, corpo e alguns cabeçalhos do pedido.
fn echo(s: &Seen) -> Reply {
    let get = |k: &str| s.headers.get(k).cloned().unwrap_or_default();
    let text = format!(
        "{} {} body={} cookie={} origin={} referer={} ct={} x={}",
        s.method,
        s.path,
        String::from_utf8_lossy(&s.body),
        get("cookie"),
        get("origin"),
        get("referer"),
        get("content-type"),
        get("x-token"),
    );
    reply(200, &[("Content-Type", "text/plain")], text.as_bytes())
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// gzip com um bloco DEFLATE "stored".
fn gzip(data: &[u8]) -> Vec<u8> {
    let mut g = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255];
    g.push(1);
    let len = data.len() as u16;
    g.extend_from_slice(&len.to_le_bytes());
    g.extend_from_slice(&(!len).to_le_bytes());
    g.extend_from_slice(data);
    g.extend_from_slice(&crc32(data).to_le_bytes());
    g.extend_from_slice(&(data.len() as u32).to_le_bytes());
    g
}

fn routes(s: &Seen) -> Reply {
    let path = s.path.split('?').next().unwrap_or("");
    match path {
        "/echo" => echo(s),
        "/r301" => reply(301, &[("Location", "/echo")], b""),
        "/r302" => reply(302, &[("Location", "/echo")], b""),
        "/r303" => reply(303, &[("Location", "/echo")], b""),
        "/r307" => reply(307, &[("Location", "/echo")], b""),
        "/r308" => reply(308, &[("Location", "/echo")], b""),
        "/loop" => reply(302, &[("Location", "/loop")], b""),
        "/setcookie" => reply(
            200,
            &[
                ("Set-Cookie", "a=1; Path=/"),
                ("Set-Cookie", "h=2; HttpOnly; Max-Age=3600; Path=/"),
                ("Set-Cookie", "keep=3; Max-Age=3600; Path=/"),
            ],
            b"ok",
        ),
        "/cookie-redirect" => reply(
            302,
            &[("Set-Cookie", "r=9; Path=/"), ("Location", "/echo")],
            b"",
        ),
        "/cached" => reply(
            200,
            &[
                ("Cache-Control", "public, max-age=600"),
                ("Content-Type", "text/plain"),
            ],
            b"v1",
        ),
        "/etag" => {
            if s.headers.get("if-none-match").map(String::as_str) == Some("\"v1\"") {
                reply(304, &[("ETag", "\"v1\""), ("X-Revalidated", "1")], b"")
            } else {
                reply(
                    200,
                    &[("ETag", "\"v1\""), ("Cache-Control", "no-cache")],
                    b"corpo-etag",
                )
            }
        }
        "/lastmod" => {
            if s.headers.contains_key("if-modified-since") {
                reply(304, &[], b"")
            } else {
                reply(
                    200,
                    &[
                        ("Last-Modified", "Wed, 21 Oct 2015 07:28:00 GMT"),
                        ("Cache-Control", "max-age=0"),
                    ],
                    b"corpo-lm",
                )
            }
        }
        "/vary" => {
            let lang = s.headers.get("x-lang").cloned().unwrap_or_default();
            reply(
                200,
                &[("Cache-Control", "max-age=600"), ("Vary", "X-Lang")],
                format!("lang={lang}").as_bytes(),
            )
        }
        "/nostore" => reply(200, &[("Cache-Control", "no-store")], b"x"),
        "/deflate" => {
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            z.write_all("zlib também".as_bytes()).unwrap();
            reply(
                200,
                &[("Content-Encoding", "deflate")],
                &z.finish().unwrap(),
            )
        }
        "/gzip" => reply(
            200,
            &[("Content-Encoding", "gzip"), ("Content-Type", "text/plain")],
            &gzip(b"descomprimido!"),
        ),
        "/cors/open" => reply(
            200,
            &[
                ("Access-Control-Allow-Origin", "*"),
                ("X-Hidden", "1"),
                ("X-Shown", "2"),
                ("Access-Control-Expose-Headers", "X-Shown"),
                ("Content-Type", "text/plain"),
            ],
            b"aberto",
        ),
        "/cors/closed" => reply(200, &[("Content-Type", "text/plain")], b"fechado"),
        "/cors/put" => {
            let o = s.headers.get("origin").cloned().unwrap_or_default();
            if s.method == "OPTIONS" {
                reply(
                    204,
                    &[
                        ("Access-Control-Allow-Origin", o.as_str()),
                        ("Access-Control-Allow-Methods", "PUT"),
                        ("Access-Control-Allow-Headers", "X-Token, Content-Type"),
                        ("Access-Control-Max-Age", "600"),
                    ],
                    b"",
                )
            } else {
                reply(
                    200,
                    &[("Access-Control-Allow-Origin", o.as_str())],
                    b"put-ok",
                )
            }
        }
        "/slow" => {
            std::thread::sleep(Duration::from_millis(80));
            reply(200, &[], b"devagar")
        }
        _ => reply(404, &[], b"nada"),
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn req(method: &str, url: &str) -> Request {
    let mut r = Request::new(method, url);
    r.destination = Destination::Fetch;
    r
}

#[test]
fn methods_and_bodies() {
    let s = Server::start(routes);
    let n = NetLoader::new();
    for m in ["POST", "PUT", "PATCH", "DELETE"] {
        let mut r = req(m, &s.url("/echo"));
        r.body = Some(format!("corpo-{m}").into_bytes());
        r.headers.push(("Content-Type".into(), "text/plain".into()));
        let resp = n.request(&r).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.status_text, "OK");
        let t = text(&resp.body);
        assert!(t.starts_with(&format!("{m} /echo body=corpo-{m}")), "{t}");
        assert!(t.contains("ct=text/plain"), "{t}");
        assert_eq!(resp.header("content-type").as_deref(), Some("text/plain"));
    }
    let head = n.request(&req("HEAD", &s.url("/echo"))).unwrap();
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    let opt = n.request(&req("OPTIONS", &s.url("/echo"))).unwrap();
    assert!(text(&opt.body).starts_with("OPTIONS"));
    // Os atalhos antigos continuam.
    let r = n.fetch(&s.url("/echo")).unwrap();
    assert_eq!(r.content_type, "text/plain");
    assert_eq!(n.fetch_subresource(&s.url("/x")).unwrap().status, 404);
}

#[test]
fn redirects_rewrite_methods() {
    let s = Server::start(routes);
    let n = NetLoader::new();
    let post = |path: &str| {
        let mut r = req("POST", &s.url(path));
        r.body = Some(b"dados".to_vec());
        r.headers.push(("Content-Type".into(), "text/plain".into()));
        n.request(&r).unwrap()
    };
    for p in ["/r301", "/r302", "/r303"] {
        let r = post(p);
        assert!(r.redirected);
        assert_eq!(r.url, s.url("/echo"));
        assert!(
            text(&r.body).starts_with("GET /echo body= "),
            "{p}: {}",
            text(&r.body)
        );
        assert!(
            text(&r.body).contains("ct= "),
            "content-type cai junto com o corpo"
        );
    }
    for p in ["/r307", "/r308"] {
        let r = post(p);
        assert!(text(&r.body).starts_with("POST /echo body=dados"), "{p}");
    }
    let mut put = req("PUT", &s.url("/r303"));
    put.body = Some(b"x".to_vec());
    assert!(text(&n.request(&put).unwrap().body).starts_with("GET"));
    let mut e = req("GET", &s.url("/r302"));
    e.redirect = RedirectMode::Error;
    assert!(n.request(&e).is_err());
    let mut m = req("GET", &s.url("/r302"));
    m.redirect = RedirectMode::Manual;
    let r = n.request(&m).unwrap();
    assert_eq!((r.kind, r.status), (ResponseType::OpaqueRedirect, 0));
    assert!(n.request(&req("GET", &s.url("/loop"))).is_err());
}

#[test]
fn cookies_applied_and_persisted() {
    let s = Server::start(routes);
    let dir = std::env::temp_dir().join(format!("rush-net-cookies-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let n = NetLoader::with_profile(&dir);
        n.request(&req("GET", &s.url("/setcookie"))).unwrap();
        let t = text(&n.request(&req("GET", &s.url("/echo"))).unwrap().body);
        assert!(t.contains("cookie=a=1; h=2; keep=3"), "{t}");
        // document.cookie não vê HttpOnly; escrever por ele vale para a rede.
        let page = s.url("/pagina");
        assert_eq!(n.document_cookie(&page).as_deref(), Some("a=1; keep=3"));
        assert!(n.set_document_cookie(&page, "js=4; Max-Age=3600; Path=/"));
        let t = text(&n.request(&req("GET", &s.url("/echo"))).unwrap().body);
        assert!(t.contains("js=4"), "{t}");
        // Omit não manda nada.
        let mut omit = req("GET", &s.url("/echo"));
        omit.credentials = Credentials::Omit;
        assert!(text(&n.request(&omit).unwrap().body).contains("cookie= "));
        // same-origin para outra origem também não.
        let mut cross = req("GET", &s.url("/echo"));
        cross.credentials = Credentials::SameOrigin;
        cross.origin = Some("http://outro.test".into());
        assert!(text(&n.request(&cross).unwrap().body).contains("cookie= "));
        // Cookie de uma resposta de redirecionamento vale no salto seguinte.
        let t = text(
            &n.request(&req("GET", &s.url("/cookie-redirect")))
                .unwrap()
                .body,
        );
        assert!(t.contains("r=9"), "{t}");
        n.flush();
    }
    // Outro processo (perfil relido): só os cookies com validade.
    let n = NetLoader::with_profile(&dir);
    let t = text(&n.request(&req("GET", &s.url("/echo"))).unwrap().body);
    assert!(t.contains("cookie=h=2; keep=3; js=4"), "{t}");
    let cookies = std::fs::read_to_string(dir.join("Cookies.txt")).unwrap();
    assert!(
        !cookies.contains("\ta\t"),
        "cookie de sessão não vai para o disco"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cache_fresh_revalidated_and_on_disk() {
    let s = Server::start(routes);
    let dir = std::env::temp_dir().join(format!("rush-net-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let n = NetLoader::with_profile(&dir);
        let a = n.request(&req("GET", &s.url("/cached"))).unwrap();
        let b = n.request(&req("GET", &s.url("/cached"))).unwrap();
        assert!(!a.from_cache && b.from_cache);
        assert_eq!(text(&b.body), "v1");
        assert_eq!(s.count("GET", "/cached"), 1);
        // ETag + no-cache: sempre pergunta, o 304 serve o corpo guardado.
        n.request(&req("GET", &s.url("/etag"))).unwrap();
        let r = n.request(&req("GET", &s.url("/etag"))).unwrap();
        assert_eq!((r.status, text(&r.body).as_str()), (200, "corpo-etag"));
        assert!(r.from_cache);
        assert_eq!(r.header("x-revalidated").as_deref(), Some("1"));
        let last = s
            .seen()
            .into_iter()
            .rev()
            .find(|x| x.path == "/etag")
            .unwrap();
        assert_eq!(last.headers.get("if-none-match").unwrap(), "\"v1\"");
        // Last-Modified + max-age=0.
        n.request(&req("GET", &s.url("/lastmod"))).unwrap();
        let r = n.request(&req("GET", &s.url("/lastmod"))).unwrap();
        assert_eq!(text(&r.body), "corpo-lm");
        // Vary: cabeçalho diferente não usa a entrada.
        let mut v1 = req("GET", &s.url("/vary"));
        v1.headers.push(("X-Lang".into(), "pt".into()));
        let mut v2 = req("GET", &s.url("/vary"));
        v2.headers.push(("X-Lang".into(), "en".into()));
        assert_eq!(text(&n.request(&v1).unwrap().body), "lang=pt");
        assert_eq!(text(&n.request(&v2).unwrap().body), "lang=en");
        assert!(!n.request(&v2).unwrap().body.is_empty());
        // no-store nunca é guardado; cache: no-store ignora o cache.
        n.request(&req("GET", &s.url("/nostore"))).unwrap();
        n.request(&req("GET", &s.url("/nostore"))).unwrap();
        assert_eq!(s.count("GET", "/nostore"), 2);
        let mut ns = req("GET", &s.url("/cached"));
        ns.cache = CacheMode::NoStore;
        assert!(!n.request(&ns).unwrap().from_cache);
        let st = n.cache_stats();
        assert!(
            st.hits >= 1 && st.revalidated >= 2 && st.disk_entries >= 3,
            "{st:?}"
        );
    }
    // Segunda "visita" (outro carregador, mesmo perfil): vem do disco.
    let before = s.count("GET", "/cached");
    let n = NetLoader::with_profile(&dir);
    let r = n.request(&req("GET", &s.url("/cached"))).unwrap();
    assert!(r.from_cache);
    assert_eq!(s.count("GET", "/cached"), before);
    // Um POST invalida a entrada.
    n.request(&req("POST", &s.url("/cached"))).unwrap();
    assert!(
        !n.request(&req("GET", &s.url("/cached")))
            .unwrap()
            .from_cache
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cors_blocks_and_preflights() {
    let api = Server::start(routes);
    let n = NetLoader::new();
    let page = "http://pagina.test";
    let cors = |method: &str, path: &str| {
        let mut r = req(method, &api.url(path));
        r.mode = RequestMode::Cors;
        r.credentials = Credentials::SameOrigin;
        r.origin = Some(page.into());
        r.referrer = Some(format!("{page}/app?x=1"));
        r
    };
    let err = n.request(&cors("GET", "/cors/closed")).unwrap_err();
    assert!(err.contains("Access-Control-Allow-Origin"), "{err}");
    let ok = n.request(&cors("GET", "/cors/open")).unwrap();
    assert_eq!(ok.kind, ResponseType::Cors);
    assert_eq!(text(&ok.body), "aberto");
    assert!(ok.header("x-hidden").is_none());
    assert_eq!(ok.header("x-shown").as_deref(), Some("2"));
    let seen = api.seen();
    let last = seen.last().unwrap();
    assert_eq!(last.headers.get("origin").map(String::as_str), Some(page));
    // Outra origem recebe só a origem no Referer.
    assert_eq!(
        last.headers.get("referer").map(String::as_str),
        Some("http://pagina.test/")
    );
    // PUT com cabeçalho próprio: pré-voo uma vez (fica no cache).
    for _ in 0..2 {
        let mut p = cors("PUT", "/cors/put");
        p.headers.push(("X-Token".into(), "t".into()));
        p.headers
            .push(("Content-Type".into(), "application/json".into()));
        p.body = Some(b"{}".to_vec());
        let r = n.request(&p).unwrap();
        assert_eq!(text(&r.body), "put-ok");
    }
    assert_eq!(api.count("OPTIONS", "/cors/put"), 1);
    assert_eq!(api.count("PUT", "/cors/put"), 2);
    let pre = api
        .seen()
        .into_iter()
        .find(|x| x.method == "OPTIONS")
        .unwrap();
    assert_eq!(
        pre.headers.get("access-control-request-headers").unwrap(),
        "content-type,x-token"
    );
    assert!(!pre.headers.contains_key("cookie"));
    // Sem CORS (no-cors), a resposta é opaca para scripts, mas o corpo fica
    // para o motor (imagem de outra origem).
    let mut nc = req("GET", &api.url("/cors/closed"));
    nc.origin = Some(page.into());
    let r = n.request(&nc).unwrap();
    assert_eq!(r.kind, ResponseType::Opaque);
    assert_eq!(text(&r.body), "fechado");
    // Mesma origem: tipo basic, sem pré-voo.
    let mut same = cors("DELETE", "/echo");
    same.origin = Some(api.origin());
    let r = n.request(&same).unwrap();
    assert_eq!(r.kind, ResponseType::Basic);
    assert!(text(&r.body).contains(&format!("origin={}", api.origin())));
}

#[test]
fn gzip_is_decoded() {
    let s = Server::start(routes);
    let r = NetLoader::new()
        .request(&req("GET", &s.url("/gzip")))
        .unwrap();
    assert_eq!(text(&r.body), "descomprimido!");
    let r = NetLoader::new()
        .request(&req("GET", &s.url("/deflate")))
        .unwrap();
    assert_eq!(text(&r.body), "zlib também");
    assert_eq!(r.header("content-encoding"), None);
}

#[test]
fn six_connections_per_host_with_reuse() {
    let s = Server::start(routes);
    let n = NetLoader::new();
    std::thread::scope(|sc| {
        for _ in 0..14 {
            let n = n.clone();
            let url = s.url("/slow");
            sc.spawn(move || {
                let mut r = Request::subresource(&url, Destination::Image, None);
                r.cache = CacheMode::NoStore;
                assert_eq!(n.request(&r).unwrap().status, 200);
            });
        }
    });
    assert_eq!(s.peak.load(Ordering::SeqCst), 6);
}
