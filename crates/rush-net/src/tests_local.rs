//! Testes contra servidores em 127.0.0.1 escritos aqui mesmo: HTTP/2 por
//! conhecimento prévio (h2c, com o HPACK e os quadros deste crate do lado
//! do servidor), HTTP/1.1 com respostas em pedaços, conexões que morrem ou
//! param, `stale-while-revalidate`, `Range` e WebSocket (eco, fragmentos,
//! ping e `permessage-deflate`).

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rush_engine::{
    BodySink, Destination, Request, ResourceLoader, Response, SocketEvent, SocketRequest,
};

use crate::h2::{code, encode_frame, flag, parse_frame, ty, PREFACE};
use crate::{hpack, ws, Cancel, Challenge, LoginAsk, NetLoader, Options};

fn loader(h2c: bool) -> NetLoader {
    NetLoader::with_options(
        None,
        Options {
            http2: true,
            h2c_prior_knowledge: h2c,
            system_proxy: false,
            proxy: None,
        },
    )
}

/// Pedido como o servidor viu (no HTTP/2, com os pseudocabeçalhos).
#[derive(Clone, Debug, Default)]
struct Seen {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Default)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    /// Pedaços do corpo, enviados com `gap` entre eles.
    parts: Vec<Vec<u8>>,
    gap: Duration,
    /// HTTP/2: responde `RST_STREAM(REFUSED_STREAM)`.
    refuse: bool,
}

fn reply(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Reply {
    Reply {
        status,
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        parts: vec![body.to_vec()],
        ..Reply::default()
    }
}

// ------------------------------------------------------------ HTTP/2 (h2c)

type H2Handler = dyn Fn(&Seen) -> Reply + Send + Sync;

/// Janelas de envio do servidor.
struct Flow {
    conn: i64,
    initial: i64,
    streams: HashMap<u32, i64>,
    reset: HashSet<u32>,
}

struct H2Server {
    port: u16,
    conns: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl H2Server {
    fn start(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> H2Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let conns = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let handler: Arc<H2Handler> = Arc::new(handler);
        let (c2, s2) = (conns.clone(), seen.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                c2.fetch_add(1, Ordering::SeqCst);
                let (h, s) = (handler.clone(), s2.clone());
                std::thread::spawn(move || h2_serve(stream, h, s));
            }
        });
        H2Server { port, conns, seen }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

type Out = Arc<Mutex<(TcpStream, hpack::Encoder)>>;

fn h2_serve(stream: TcpStream, h: Arc<H2Handler>, seen: Arc<Mutex<Vec<Seen>>>) {
    let mut rd = stream.try_clone().unwrap();
    let mut pre = [0u8; 24];
    if rd.read_exact(&mut pre).is_err() || pre != PREFACE {
        return;
    }
    let out: Out = Arc::new(Mutex::new((stream, hpack::Encoder::default())));
    let flow = Arc::new((
        Mutex::new(Flow {
            conn: 65_535,
            initial: 65_535,
            streams: HashMap::new(),
            reset: HashSet::new(),
        }),
        Condvar::new(),
    ));
    let send = |b: Vec<u8>| {
        let _ = out.lock().unwrap().0.write_all(&b);
    };
    send(encode_frame(ty::SETTINGS, 0, 0, &[0, 3, 0, 0, 0, 100]));
    let mut dec = hpack::Decoder::new(4096);
    let mut buf = Vec::new();
    let mut tmp = vec![0u8; 64 * 1024];
    let mut open: HashMap<u32, Seen> = HashMap::new();
    let mut block: Option<(u32, Vec<u8>, bool)> = None;
    loop {
        let n = match rd.read(&mut tmp) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&tmp[..n]);
        while let Some(Ok((f, used))) = parse_frame(&buf) {
            buf.drain(..used);
            let mut done: Option<u32> = None;
            match f.ty {
                ty::SETTINGS if f.flags & flag::ACK == 0 => {
                    let mut fl = flow.0.lock().unwrap();
                    for s in f.payload.chunks(6) {
                        if s.len() == 6 && u16::from_be_bytes([s[0], s[1]]) == 4 {
                            let v = u32::from_be_bytes([s[2], s[3], s[4], s[5]]) as i64;
                            let delta = v - fl.initial;
                            fl.initial = v;
                            for w in fl.streams.values_mut() {
                                *w += delta;
                            }
                        }
                    }
                    drop(fl);
                    flow.1.notify_all();
                    send(encode_frame(ty::SETTINGS, flag::ACK, 0, &[]));
                }
                ty::PING if f.flags & flag::ACK == 0 => {
                    send(encode_frame(ty::PING, flag::ACK, 0, &f.payload));
                }
                ty::WINDOW_UPDATE => {
                    let inc = (u32::from_be_bytes(f.payload[..4].try_into().unwrap()) & 0x7fff_ffff)
                        as i64;
                    let mut fl = flow.0.lock().unwrap();
                    if f.id == 0 {
                        fl.conn += inc;
                    } else {
                        *fl.streams.entry(f.id).or_insert(0) += inc;
                    }
                    drop(fl);
                    flow.1.notify_all();
                }
                ty::RST_STREAM => {
                    flow.0.lock().unwrap().reset.insert(f.id);
                    flow.1.notify_all();
                }
                ty::GOAWAY => return,
                ty::HEADERS | ty::CONTINUATION => {
                    let (id, mut frag, end) = match block.take() {
                        Some(b) => b,
                        None => (f.id, Vec::new(), f.flags & flag::END_STREAM != 0),
                    };
                    assert_eq!(f.flags & (flag::PADDED | flag::PRIORITY), 0);
                    frag.extend_from_slice(&f.payload);
                    if f.flags & flag::END_HEADERS == 0 {
                        block = Some((id, frag, end));
                        continue;
                    }
                    let fields = dec.decode(&frag).expect("HPACK do cliente");
                    let mut s = Seen::default();
                    for (k, v) in &fields {
                        match k.as_str() {
                            ":method" => s.method = v.clone(),
                            ":path" => s.path = v.clone(),
                            _ => {}
                        }
                    }
                    s.headers = fields;
                    let initial = {
                        let mut fl = flow.0.lock().unwrap();
                        let i = fl.initial;
                        fl.streams.insert(id, i);
                        i
                    };
                    let _ = initial;
                    open.insert(id, s);
                    if end {
                        done = Some(id);
                    }
                }
                ty::DATA => {
                    if let Some(s) = open.get_mut(&f.id) {
                        s.body.extend_from_slice(&f.payload);
                    }
                    if !f.payload.is_empty() {
                        let inc = (f.payload.len() as u32).to_be_bytes();
                        send(encode_frame(ty::WINDOW_UPDATE, 0, 0, &inc));
                        send(encode_frame(ty::WINDOW_UPDATE, 0, f.id, &inc));
                    }
                    if f.flags & flag::END_STREAM != 0 {
                        done = Some(f.id);
                    }
                }
                _ => {}
            }
            if let Some(id) = done {
                let s = open.remove(&id).unwrap();
                seen.lock().unwrap().push(s.clone());
                let (h, out, flow) = (h.clone(), out.clone(), flow.clone());
                std::thread::spawn(move || h2_respond(id, &s, &*h, &out, &flow));
            }
        }
    }
}

fn h2_respond(id: u32, s: &Seen, h: &H2Handler, out: &Out, flow: &(Mutex<Flow>, Condvar)) {
    let r = h(s);
    if r.refuse {
        let mut o = out.lock().unwrap();
        let _ = o.0.write_all(&encode_frame(
            ty::RST_STREAM,
            0,
            id,
            &code::REFUSED_STREAM.to_be_bytes(),
        ));
        return;
    }
    let mut fields = vec![(":status".to_string(), r.status.to_string())];
    fields.extend(r.headers.iter().cloned());
    let empty = r.parts.iter().all(Vec::is_empty);
    {
        let mut o = out.lock().unwrap();
        let block = o.1.encode(&fields);
        let fl = flag::END_HEADERS | if empty { flag::END_STREAM } else { 0 };
        let _ = o.0.write_all(&encode_frame(ty::HEADERS, fl, id, &block));
    }
    if empty {
        return;
    }
    let last_part = r.parts.len() - 1;
    for (pi, part) in r.parts.iter().enumerate() {
        if pi > 0 {
            std::thread::sleep(r.gap);
        }
        let mut pos = 0;
        while pos < part.len() {
            // Espera janela (da conexão e do fluxo).
            let n = {
                let mut fl = flow.0.lock().unwrap();
                loop {
                    if fl.reset.contains(&id) {
                        return;
                    }
                    let w = fl.conn.min(*fl.streams.get(&id).unwrap_or(&0));
                    if w > 0 {
                        let n = (w as usize).min(16_384).min(part.len() - pos);
                        fl.conn -= n as i64;
                        *fl.streams.get_mut(&id).unwrap() -= n as i64;
                        break n;
                    }
                    fl = flow.1.wait_timeout(fl, Duration::from_secs(5)).unwrap().0;
                }
            };
            let end = pi == last_part && pos + n == part.len();
            let mut o = out.lock().unwrap();
            let _ = o.0.write_all(&encode_frame(
                ty::DATA,
                if end { flag::END_STREAM } else { 0 },
                id,
                &part[pos..pos + n],
            ));
            pos += n;
        }
    }
}

#[test]
fn h2c_multiplexes_on_one_connection() {
    let srv = H2Server::start(|s| {
        if s.path.starts_with("/lento") {
            std::thread::sleep(Duration::from_millis(400));
        }
        reply(200, &[("content-type", "text/plain")], s.path.as_bytes())
    });
    let net = loader(true);
    let t0 = Instant::now();
    let handles: Vec<_> = (0..8)
        .map(|i| {
            let (net, url) = (net.clone(), srv.url(&format!("/lento/{i}")));
            std::thread::spawn(move || net.request(&Request::get(&url)).unwrap())
        })
        .collect();
    for (i, h) in handles.into_iter().enumerate() {
        let r = h.join().unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, format!("/lento/{i}").as_bytes());
    }
    // Em série seriam 3,2 s; multiplexados, pouco mais que 0,4 s.
    assert!(
        t0.elapsed() < Duration::from_millis(2000),
        "{:?}",
        t0.elapsed()
    );
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1);
    let seen = srv.seen.lock().unwrap().clone();
    let s = &seen[0];
    assert_eq!(s.get(":scheme"), Some("http"));
    assert_eq!(
        s.get(":authority"),
        Some(&*format!("127.0.0.1:{}", srv.port))
    );
    assert!(s.get("priority").is_some_and(|p| p.starts_with("u=")));
    assert!(s.get("user-agent").is_some());
    assert!(s.get("connection").is_none());
}

#[test]
fn h2c_flow_control_large_body_and_post() {
    let big: Vec<u8> = (0..10_000_000u32).map(|i| (i % 251) as u8).collect();
    let big2 = big.clone();
    let srv = H2Server::start(move |s| match s.path.as_str() {
        "/grande" => reply(200, &[], &big2),
        "/eco" => reply(201, &[("x-tamanho", &s.body.len().to_string())], &s.body),
        _ => reply(404, &[], b""),
    });
    let net = loader(true);
    let r = net.request(&Request::get(&srv.url("/grande"))).unwrap();
    assert_eq!(r.body.len(), big.len());
    assert!(
        r.body == big,
        "corpo de 10 MB (maior que as janelas) chega inteiro"
    );
    // Corpo do pedido maior que a janela inicial do servidor (64 KiB).
    let mut req = Request::get(&srv.url("/eco"));
    req.method = "POST".into();
    req.body = Some(vec![7u8; 200_000]);
    let r = net.request(&req).unwrap();
    assert_eq!(r.status, 201);
    assert_eq!(r.header("x-tamanho").as_deref(), Some("200000"));
    assert_eq!(r.body.len(), 200_000);
    let seen = srv.seen.lock().unwrap().clone();
    let post = seen.iter().find(|s| s.method == "POST").unwrap();
    assert_eq!(post.get("content-length"), Some("200000"));
    req.body = None;
    net.request(&req).unwrap();
    let last = srv.seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(last.get("content-length"), Some("0"));
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1);
}

#[test]
fn h2c_refused_stream_is_retried() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c2 = calls.clone();
    let srv = H2Server::start(move |_| {
        if c2.fetch_add(1, Ordering::SeqCst) == 0 {
            Reply {
                refuse: true,
                ..Reply::default()
            }
        } else {
            reply(200, &[], b"segunda")
        }
    });
    let r = loader(true).request(&Request::get(&srv.url("/x"))).unwrap();
    assert_eq!(r.body, b"segunda");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

/// Junta os eventos de um pedido em fluxo com o instante de cada um.
#[derive(Default)]
struct Timeline {
    head: Option<(Instant, u16)>,
    chunks: Vec<(Instant, Vec<u8>)>,
    stop_after: Option<usize>,
}

impl BodySink for Timeline {
    fn head(&mut self, resp: &Response) -> bool {
        assert!(resp.body.is_empty());
        self.head = Some((Instant::now(), resp.status));
        true
    }
    fn data(&mut self, chunk: &[u8]) -> bool {
        self.chunks.push((Instant::now(), chunk.to_vec()));
        self.stop_after.map_or(true, |n| self.chunks.len() < n)
    }
}

fn streamed_parts(tl: &Timeline) -> (Vec<u8>, Duration) {
    let all: Vec<u8> = tl.chunks.iter().flat_map(|c| c.1.clone()).collect();
    let first = tl.chunks.first().unwrap().0;
    let last = tl.chunks.last().unwrap().0;
    (all, last - first)
}

#[test]
fn h2c_streams_body_as_it_arrives() {
    let srv = H2Server::start(|_| Reply {
        status: 200,
        parts: vec![b"primeiro ".to_vec(), b"segundo".to_vec()],
        gap: Duration::from_millis(500),
        ..Reply::default()
    });
    let mut tl = Timeline::default();
    loader(true)
        .request_streaming(&Request::get(&srv.url("/f")), &mut tl)
        .unwrap();
    let (all, spread) = streamed_parts(&tl);
    assert_eq!(all, b"primeiro segundo");
    assert_eq!(tl.head.unwrap().1, 200);
    assert!(spread >= Duration::from_millis(350), "{spread:?}");
}

// ------------------------------------------------------------ HTTP/1.1

enum Act {
    Reply(Reply),
    /// Lê o pedido e fecha sem responder.
    Close,
    /// Lê o pedido e não responde nunca.
    Hang,
}

/// Recebe (o pedido, índice da conexão, índice do pedido nela).
type H1Handler = dyn Fn(&Seen, usize, usize) -> Act + Send + Sync;

struct H1Server {
    port: u16,
    conns: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl H1Server {
    fn start(handler: impl Fn(&Seen, usize, usize) -> Act + Send + Sync + 'static) -> H1Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let conns = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let handler: Arc<H1Handler> = Arc::new(handler);
        let (c2, s2) = (conns.clone(), seen.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let ci = c2.fetch_add(1, Ordering::SeqCst);
                let (h, s) = (handler.clone(), s2.clone());
                std::thread::spawn(move || h1_serve(stream, ci, &*h, &s));
            }
        });
        H1Server { port, conns, seen }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    fn count(&self, path: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.path == path)
            .count()
    }
}

fn h1_serve(stream: TcpStream, ci: usize, h: &H1Handler, seen: &Mutex<Vec<Seen>>) {
    let mut out = stream.try_clone().unwrap();
    let mut r = BufReader::new(stream);
    for ri in 0.. {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let mut s = Seen {
            method: parts.next().unwrap_or("").to_string(),
            path: parts.next().unwrap_or("").to_string(),
            ..Seen::default()
        };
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
                s.headers
                    .push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
        }
        let len: usize = s
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        s.body = vec![0; len];
        if r.read_exact(&mut s.body).is_err() {
            return;
        }
        seen.lock().unwrap().push(s.clone());
        let rep = match h(&s, ci, ri) {
            Act::Reply(rep) => rep,
            Act::Close => return,
            Act::Hang => {
                std::thread::sleep(Duration::from_secs(60));
                return;
            }
        };
        let mut head = format!("HTTP/1.1 {} X\r\n", rep.status);
        for (k, v) in &rep.headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        let chunked = rep.parts.len() > 1;
        if chunked {
            head.push_str("Transfer-Encoding: chunked\r\n\r\n");
        } else {
            let n = rep.parts.first().map_or(0, Vec::len);
            head.push_str(&format!("Content-Length: {n}\r\n\r\n"));
        }
        if out.write_all(head.as_bytes()).is_err() {
            return;
        }
        for (i, p) in rep.parts.iter().enumerate() {
            if i > 0 {
                std::thread::sleep(rep.gap);
            }
            let w = if chunked {
                let mut c = format!("{:x}\r\n", p.len()).into_bytes();
                c.extend_from_slice(p);
                c.extend_from_slice(b"\r\n");
                out.write_all(&c)
            } else {
                out.write_all(p)
            };
            if w.is_err() || out.flush().is_err() {
                return;
            }
        }
        if chunked && out.write_all(b"0\r\n\r\n").is_err() {
            return;
        }
    }
}

#[test]
fn h1_streams_chunked_body_and_cancels() {
    let srv = H1Server::start(|_, _, _| {
        Act::Reply(Reply {
            status: 200,
            parts: vec![b"um ".to_vec(), b"dois ".to_vec(), b"tres".to_vec()],
            gap: Duration::from_millis(300),
            ..Reply::default()
        })
    });
    let net = loader(false);
    let mut tl = Timeline::default();
    net.request_streaming(&Request::get(&srv.url("/a")), &mut tl)
        .unwrap();
    let (all, spread) = streamed_parts(&tl);
    assert_eq!(all, b"um dois tres");
    assert!(spread >= Duration::from_millis(450), "{spread:?}");
    // Cancelar no primeiro pedaço não espera o resto.
    let t0 = Instant::now();
    let mut tl = Timeline {
        stop_after: Some(1),
        ..Timeline::default()
    };
    net.request_streaming(&Request::get(&srv.url("/b")), &mut tl)
        .unwrap();
    assert_eq!(tl.chunks.len(), 1);
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "{:?}",
        t0.elapsed()
    );
}

/// Quem descomprime para no fim do gzip; o bloco vazio que encerra a resposta
/// também tem de ser lido para a conexão servir ao próximo pedido.
#[test]
fn compressed_chunked_body_keeps_the_connection() {
    let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(b"texto").unwrap();
    let body = z.finish().unwrap();
    let srv = H1Server::start(move |_, _, _| {
        let (a, b) = body.split_at(9);
        Act::Reply(Reply {
            status: 200,
            headers: vec![("Content-Encoding".into(), "gzip".into())],
            parts: vec![a.to_vec(), b.to_vec()],
            ..Reply::default()
        })
    });
    let net = loader(false);
    for path in ["/a", "/b", "/c"] {
        let r = net.request(&Request::get(&srv.url(path))).unwrap();
        assert_eq!(r.body, b"texto");
    }
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1);
}

#[test]
fn dead_pooled_connection_is_retried() {
    let srv = H1Server::start(|s, ci, ri| {
        if ci == 0 && ri == 1 {
            Act::Close
        } else {
            Act::Reply(reply(200, &[], format!("{}@{ci}", s.path).as_bytes()))
        }
    });
    let net = loader(false);
    let a = net.request(&Request::get(&srv.url("/a"))).unwrap();
    assert_eq!(a.body, b"/a@0");
    let b = net.request(&Request::get(&srv.url("/b"))).unwrap();
    assert_eq!(b.body, b"/b@1", "repetido numa conexão nova");
    assert_eq!(srv.conns.load(Ordering::SeqCst), 2);
    assert_eq!(srv.count("/b"), 2);
}

#[test]
fn redirect_check_stops_before_the_next_hop() {
    let srv = H1Server::start(|s, _, _| {
        Act::Reply(match s.path.as_str() {
            "/a" => reply(302, &[("location", "/rastreio")], b""),
            "/ok" => reply(302, &[("location", "/fim")], b""),
            _ => reply(200, &[], b"fim"),
        })
    });
    let net = loader(false);
    net.set_redirect_check(|r| {
        if r.url.ends_with("/rastreio") {
            return Err("bloqueado".into());
        }
        Ok(())
    });
    let e = net.request(&Request::get(&srv.url("/a"))).unwrap_err();
    assert!(e.to_string().contains("bloqueado"), "{e}");
    assert_eq!(srv.count("/rastreio"), 0, "o pedido nem saiu");
    let r = net.request(&Request::get(&srv.url("/ok"))).unwrap();
    assert_eq!(r.body, b"fim");
}

#[test]
fn stalled_request_is_retried_before_total_timeout() {
    let srv = H1Server::start(|s, ci, ri| {
        if ci == 0 && ri == 1 {
            Act::Hang
        } else {
            Act::Reply(reply(200, &[], format!("{}@{ci}", s.path).as_bytes()))
        }
    });
    let net = loader(false);
    let img = |p: &str| Request::subresource(&srv.url(p), Destination::Image, None);
    assert_eq!(net.request(&img("/a.png")).unwrap().body, b"/a.png@0");
    let t0 = Instant::now();
    let b = net.request(&img("/b.png")).unwrap();
    let took = t0.elapsed();
    assert_eq!(b.body, b"/b.png@1");
    // A conexão reaproveitada que se cala por 5 s é dada como morta.
    assert!(
        took >= Duration::from_millis(4500) && took < Duration::from_secs(9),
        "{took:?}"
    );
}

/// Rede ruim: a resposta demora a começar e depois vem aos poucos, por mais
/// tempo do que qualquer prazo antigo (12 s). Nada se perde nem é pedido duas
/// vezes.
#[test]
fn a_slow_answer_is_waited_for() {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let asked = Arc::new(AtomicUsize::new(0));
    let n = asked.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            n.fetch_add(1, Ordering::SeqCst);
            let _ = s.read(&mut [0; 4096]);
            std::thread::sleep(Duration::from_secs(6));
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\n");
            for _ in 0..16 {
                let _ = s.write_all(b"x");
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    });
    let url = format!("http://127.0.0.1:{port}/a.css");
    let r = loader(false)
        .request(&Request::subresource(&url, Destination::Style, None))
        .unwrap();
    assert_eq!(r.body, [b'x'; 16]);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn stale_while_revalidate_serves_stale_and_refreshes() {
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let srv = H1Server::start(move |_, _, _| {
        let v = n2.fetch_add(1, Ordering::SeqCst) + 1;
        Act::Reply(reply(
            200,
            &[("cache-control", "max-age=0, stale-while-revalidate=60")],
            format!("v{v}").as_bytes(),
        ))
    });
    let net = loader(false);
    let url = srv.url("/swr");
    let r1 = net.request(&Request::get(&url)).unwrap();
    assert_eq!(r1.body, b"v1");
    let r2 = net.request(&Request::get(&url)).unwrap();
    assert_eq!(r2.body, b"v1", "velho servido na hora");
    assert!(r2.from_cache);
    let t0 = Instant::now();
    while n.load(Ordering::SeqCst) < 2 && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    let r3 = net.request(&Request::get(&url)).unwrap();
    assert_eq!(r3.body, b"v2", "revalidado por trás");
    assert!(r3.from_cache);
}

#[test]
fn range_is_served_from_cache_or_network() {
    let body: Vec<u8> = (0..1000u32).map(|i| (i % 256) as u8).collect();
    let b2 = body.clone();
    let srv = H1Server::start(move |s, _, _| {
        Act::Reply(match s.path.as_str() {
            "/inteiro" => reply(200, &[("cache-control", "max-age=600")], &b2),
            _ => reply(206, &[("content-range", "bytes 0-1/1000")], &b2[..2]),
        })
    });
    let net = loader(false);
    let full = net.request(&Request::get(&srv.url("/inteiro"))).unwrap();
    assert_eq!(full.body, body);
    let mut req = Request::get(&srv.url("/inteiro"));
    req.headers.push(("Range".into(), "bytes=10-19".into()));
    let r = net.request(&req).unwrap();
    assert_eq!(r.status, 206);
    assert_eq!(r.body, &body[10..20]);
    assert_eq!(
        r.header("content-range").as_deref(),
        Some("bytes 10-19/1000")
    );
    let mut req = Request::get(&srv.url("/inteiro"));
    req.headers.push(("Range".into(), "bytes=5000-".into()));
    assert_eq!(net.request(&req).unwrap().status, 416);
    assert_eq!(srv.count("/inteiro"), 1, "intervalos saíram do cache");
    // Sem cache: vai à rede, sem compressão.
    let mut req = Request::get(&srv.url("/parte"));
    req.headers.push(("Range".into(), "bytes=0-1".into()));
    let r = net.request(&req).unwrap();
    assert_eq!(r.status, 206);
    let seen = srv.seen.lock().unwrap().clone();
    let p = seen.iter().find(|s| s.path == "/parte").unwrap();
    assert_eq!(p.get("range"), Some("bytes=0-1"));
    assert_eq!(p.get("accept-encoding"), Some("identity"));
}

// ------------------------------------------------------------ WebSocket

fn deflate_msg(data: &[u8]) -> Vec<u8> {
    let mut c = flate2::Compress::new(flate2::Compression::default(), false);
    let mut out = Vec::with_capacity(data.len() + 64);
    loop {
        out.reserve(64 * 1024);
        let before = c.total_in() as usize;
        c.compress_vec(&data[before..], &mut out, flate2::FlushCompress::Sync)
            .unwrap();
        if c.total_in() as usize == data.len() && out.capacity() > out.len() {
            break;
        }
    }
    assert!(out.ends_with(&[0, 0, 0xff, 0xff]));
    out.truncate(out.len() - 4);
    out
}

fn inflate_msg(data: &[u8]) -> Vec<u8> {
    let mut d = flate2::Decompress::new(false);
    let mut input = data.to_vec();
    input.extend_from_slice(&[0, 0, 0xff, 0xff]);
    let mut out = Vec::new();
    loop {
        out.reserve(64 * 1024);
        let before = d.total_in() as usize;
        d.decompress_vec(&input[before..], &mut out, flate2::FlushDecompress::Sync)
            .unwrap();
        if d.total_in() as usize == input.len() && out.capacity() > out.len() {
            return out;
        }
    }
}

/// Servidor de eco. Ao abrir manda "oi, mundo" em dois fragmentos com um
/// ping no meio. Registra em `log` os pongs e o fechamento.
fn ws_server(deflate: bool) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let l2 = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = l2.clone();
            std::thread::spawn(move || ws_serve(stream, deflate, &log));
        }
    });
    (port, log)
}

fn ws_serve(mut s: TcpStream, deflate: bool, log: &Mutex<Vec<String>>) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 16 * 1024];
    let end = loop {
        let n = s.read(&mut tmp).unwrap();
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let text = String::from_utf8_lossy(&buf[..end]).to_string();
    buf.drain(..end);
    let get = |name: &str| {
        text.lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case(name)
                    .then(|| v.trim().to_string())
            })
            .unwrap_or_default()
    };
    log.lock()
        .unwrap()
        .push(format!("origin:{}", get("origin")));
    let offered = get("sec-websocket-extensions");
    assert!(offered.contains("permessage-deflate"));
    let mut resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\nSec-WebSocket-Protocol: chat\r\n",
        ws::accept_key(&get("sec-websocket-key"))
    );
    if deflate {
        resp.push_str("Sec-WebSocket-Extensions: permessage-deflate; server_no_context_takeover; client_no_context_takeover\r\n");
    }
    resp.push_str("\r\n");
    s.write_all(resp.as_bytes()).unwrap();
    // Mensagem em dois fragmentos (RSV1 só no primeiro), ping no meio.
    let hello: Vec<u8> = if deflate {
        deflate_msg(b"oi, mundo")
    } else {
        b"oi, mundo".to_vec()
    };
    let (a, b) = hello.split_at(hello.len() / 2);
    let mut first = vec![0x01 | if deflate { 0x40 } else { 0 }, a.len() as u8];
    first.extend_from_slice(a);
    let mut last = vec![0x80, b.len() as u8];
    last.extend_from_slice(b);
    s.write_all(&first).unwrap();
    s.write_all(&ws::encode_frame(0x9, false, b"p", None))
        .unwrap();
    s.write_all(&last).unwrap();
    loop {
        while let Ok(Some((f, used))) = ws::parse_frame(&buf, true) {
            buf.drain(..used);
            assert!(f.fin, "o cliente não fragmenta");
            match f.opcode {
                0x1 | 0x2 => {
                    let payload = if f.rsv1 {
                        inflate_msg(&f.payload)
                    } else {
                        f.payload
                    };
                    let frame = if deflate {
                        ws::encode_frame(f.opcode, true, &deflate_msg(&payload), None)
                    } else {
                        ws::encode_frame(f.opcode, false, &payload, None)
                    };
                    s.write_all(&frame).unwrap();
                }
                0xA => log
                    .lock()
                    .unwrap()
                    .push(format!("pong:{}", String::from_utf8_lossy(&f.payload))),
                0x8 => {
                    let code = u16::from_be_bytes([f.payload[0], f.payload[1]]);
                    log.lock().unwrap().push(format!("close:{code}"));
                    s.write_all(&ws::encode_frame(0x8, false, &f.payload, None))
                        .unwrap();
                    return;
                }
                _ => {}
            }
        }
        match s.read(&mut tmp) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
}

fn ws_roundtrip(deflate: bool) {
    let (port, log) = ws_server(deflate);
    let (tx, rx) = mpsc::channel();
    let sock = loader(false)
        .open_socket(
            &SocketRequest {
                url: format!("ws://127.0.0.1:{port}/eco"),
                protocols: vec!["chat".into(), "outro".into()],
                origin: Some("http://exemplo.test".into()),
                top_site: None,
            },
            Box::new(move |e| {
                let _ = tx.send(e);
            }),
        )
        .unwrap();
    let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    match next() {
        SocketEvent::Open {
            protocol,
            extensions,
        } => {
            assert_eq!(protocol, "chat");
            assert_eq!(extensions.contains("permessage-deflate"), deflate);
        }
        e => panic!("esperava Open, veio {e:?}"),
    }
    assert_eq!(next(), SocketEvent::Text("oi, mundo".into()));
    assert!(sock.send_text("olá ✓"));
    assert_eq!(next(), SocketEvent::Text("olá ✓".into()));
    assert!(sock.send_binary(&[0, 1, 2, 255]));
    assert_eq!(next(), SocketEvent::Binary(vec![0, 1, 2, 255]));
    let big = "abc".repeat(70_000);
    assert!(sock.send_text(&big));
    assert_eq!(next(), SocketEvent::Text(big));
    sock.close(1000, "tchau");
    assert_eq!(
        next(),
        SocketEvent::Closed {
            code: 1000,
            reason: "tchau".into(),
            clean: true
        }
    );
    assert!(!sock.send_text("depois"));
    let log = log.lock().unwrap().clone();
    assert!(
        log.contains(&"origin:http://exemplo.test".to_string()),
        "{log:?}"
    );
    assert!(log.contains(&"pong:p".to_string()), "{log:?}");
    assert!(log.contains(&"close:1000".to_string()), "{log:?}");
}

#[test]
fn websocket_echo() {
    ws_roundtrip(false);
}

#[test]
fn websocket_echo_with_permessage_deflate() {
    ws_roundtrip(true);
}

#[test]
fn websocket_handshake_failure_reports_error_and_close() {
    let srv = H1Server::start(|_, _, _| Act::Reply(reply(403, &[], b"")));
    let (tx, rx) = mpsc::channel();
    let _sock = loader(false)
        .open_socket(
            &SocketRequest {
                url: format!("ws://127.0.0.1:{}/x", srv.port),
                ..SocketRequest::default()
            },
            Box::new(move |e| {
                let _ = tx.send(e);
            }),
        )
        .unwrap();
    let e = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(&e, SocketEvent::Error(m) if m.contains("403")),
        "{e:?}"
    );
    let c = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(
            c,
            SocketEvent::Closed {
                code: 1006,
                clean: false,
                ..
            }
        ),
        "{c:?}"
    );
}

#[test]
fn privacy_prefs_set_headers_and_block_third_party_cookies() {
    let srv = H1Server::start(move |s, _, _| {
        if s.path == "/set" {
            Act::Reply(reply(
                200,
                &[
                    ("set-cookie", "id=1; Max-Age=600; SameSite=None; Secure"),
                    ("cache-control", "no-store"),
                ],
                b"ok",
            ))
        } else {
            Act::Reply(reply(200, &[("cache-control", "no-store")], b"ok"))
        }
    });
    let net = loader(false);
    let last = |srv: &H1Server| srv.seen.lock().unwrap().last().cloned().unwrap();
    // Padrão: sem sinais e com o idioma padrão.
    net.request(&Request::get(&srv.url("/a"))).unwrap();
    let s = last(&srv);
    assert!(s.get("sec-gpc").is_none() && s.get("dnt").is_none());
    assert!(s.get("accept-language").unwrap().starts_with("pt-BR"));
    net.set_prefs(crate::NetPrefs {
        accept_language: "en-US,en;q=0.9".into(),
        gpc: true,
        dnt: true,
        block_third_party_cookies: true,
        ..crate::NetPrefs::default()
    });
    // Primeiro plano: o cookie é guardado e mandado de volta.
    net.request(&Request::get(&srv.url("/set"))).unwrap();
    assert_eq!(net.cookie_count(), 1);
    net.request(&Request::get(&srv.url("/b"))).unwrap();
    let s = last(&srv);
    assert_eq!(s.get("sec-gpc"), Some("1"));
    assert_eq!(s.get("dnt"), Some("1"));
    assert_eq!(s.get("accept-language"), Some("en-US,en;q=0.9"));
    assert_eq!(s.get("cookie"), Some("id=1"));
    assert_eq!(s.get("cache-control"), None);
    // Recarregar sem o que está guardado vale também para quem fica no meio.
    let mut again = Request::get(&srv.url("/b"));
    again.cache = crate::CacheMode::Reload;
    net.request(&again).unwrap();
    let s = last(&srv);
    assert_eq!(s.get("cache-control"), Some("no-cache"));
    assert_eq!(s.get("pragma"), Some("no-cache"));
    // Terceiros (outro site pedindo): nem manda nem guarda.
    let third = |path: &str| {
        let mut r = Request::subresource(
            &srv.url(path),
            Destination::Image,
            Some("https://outro.test/"),
        );
        r.origin = Some("https://outro.test".into());
        r.credentials = rush_engine::Credentials::Include;
        r
    };
    net.request(&third("/c")).unwrap();
    assert!(last(&srv).get("cookie").is_none());
    net.clear_cookies();
    assert_eq!(net.cookie_count(), 0);
    net.request(&third("/set")).unwrap();
    assert_eq!(net.cookie_count(), 0, "cookie de terceiros recusado");
    // Desligado o bloqueio, o cookie `SameSite=None` vai e volta.
    net.set_prefs(crate::NetPrefs::default());
    net.request(&third("/set")).unwrap();
    assert_eq!(net.cookie_count(), 1);
    net.request(&third("/c")).unwrap();
    assert_eq!(last(&srv).get("cookie"), Some("id=1"));
}

#[test]
fn isolated_third_parties_and_clean_redirects() {
    let srv = H1Server::start(move |s, _, _| match s.path.as_str() {
        "/set" => Act::Reply(reply(
            200,
            &[
                ("set-cookie", "id=1; Max-Age=600; SameSite=None; Secure"),
                ("cache-control", "no-store"),
            ],
            b"ok",
        )),
        "/click" => {
            let port = s
                .get("host")
                .and_then(|h| h.rsplit(':').next())
                .unwrap_or("");
            let to = format!("http://localhost:{port}/page?id=7&utm_source=x&fbclid=y");
            Act::Reply(reply(302, &[("location", &to)], b""))
        }
        _ => Act::Reply(reply(200, &[("cache-control", "no-store")], b"ok")),
    });
    let net = loader(false);
    let last = || srv.seen.lock().unwrap().last().cloned().unwrap();
    let from = |site: &str, path: &str| {
        let mut r = Request::subresource(&srv.url(path), Destination::Image, Some(site));
        r.credentials = rush_engine::Credentials::Include;
        net.request(&r).unwrap();
        last().get("cookie").map(str::to_string)
    };
    net.set_prefs(crate::NetPrefs {
        isolate_third_party_cookies: true,
        ..crate::NetPrefs::default()
    });
    from("https://um.test/", "/set");
    assert_eq!(from("https://um.test/", "/a").as_deref(), Some("id=1"));
    assert_eq!(from("https://dois.test/", "/a"), None);
    net.request(&Request::get(&srv.url("/a"))).unwrap();
    assert!(last().get("cookie").is_none(), "o site em si não vê");
    // Limpar o site visitado leva os cookies que terceiros guardaram nele.
    assert!(net.cookies_for_site("127.0.0.1").is_empty());
    assert_eq!(net.clear_cookies_where(None, Some("um.test")), 1);

    // 127.0.0.1 e localhost são sites diferentes.
    let mut nav = Request::get(&srv.url("/click"));
    nav.mode = rush_engine::RequestMode::Navigate;
    net.request(&nav).unwrap();
    assert_eq!(last().path, "/page?id=7&utm_source=x&fbclid=y");
    net.set_prefs(crate::NetPrefs {
        strip_tracking: true,
        ..crate::NetPrefs::default()
    });
    let r = net.request(&nav).unwrap();
    assert_eq!(last().path, "/page?id=7");
    assert_eq!(last().get("upgrade-insecure-requests"), Some("1"));
    assert!(r.url.ends_with("/page?id=7"));
}

/// Um quadro de terceiros faz os próprios pedidos: o dono da partição é a
/// página de cima, não o quadro.
#[test]
fn frames_use_the_partition_of_the_top_page() {
    let srv = H1Server::start(move |s, _, _| {
        let value = match s.path.as_str() {
            "/set" => "id=1; Max-Age=600; SameSite=None; Secure",
            "/chips" => "ch=1; Max-Age=600; SameSite=None; Secure; Partitioned",
            _ => return Act::Reply(reply(200, &[("cache-control", "no-store")], b"ok")),
        };
        let head = [("set-cookie", value), ("cache-control", "no-store")];
        Act::Reply(reply(200, &head, b"ok"))
    });
    let net = loader(false);
    let me = srv.url("/").trim_end_matches('/').to_string();
    let sent = || {
        let s = srv.seen.lock().unwrap().last().cloned().unwrap();
        s.get("cookie").map(str::to_string)
    };
    // O documento do quadro (quem pede é a página) e um pedido de dentro
    // dele (quem pede é o próprio site do quadro).
    let document = |top: &str, path: &str| {
        let mut r = Request::get(&srv.url(path));
        r.destination = Destination::Iframe;
        r.mode = rush_engine::RequestMode::Navigate;
        r.credentials = rush_engine::Credentials::Include;
        r.origin = Some(top.into());
        r.top_site = Some(format!("{top}/pagina"));
        net.request(&r).unwrap();
        sent()
    };
    let inside = |top: &str, path: &str| {
        let mut r = Request::subresource(&srv.url(path), Destination::Image, Some(&me));
        r.credentials = rush_engine::Credentials::Include;
        r.top_site = Some(format!("{top}/pagina"));
        net.request(&r).unwrap();
        sent()
    };
    let (a, b) = ("https://um.test", "https://dois.test");
    let script = |top: &str| net.script_cookies(&srv.url("/"), Some(top));

    // Permitir: o cookie comum é um só; o `Partitioned` é de cada página.
    document(a, "/set");
    inside(a, "/chips");
    assert_eq!(document(a, "/x").as_deref(), Some("id=1; ch=1"));
    assert_eq!(inside(b, "/x").as_deref(), Some("id=1"));
    assert_eq!((script(a), script(b)), ("id=1; ch=1".into(), "id=1".into()));

    // Isolar: até o comum fica na partição da página de cima.
    net.clear_cookies();
    net.set_prefs(crate::NetPrefs {
        isolate_third_party_cookies: true,
        ..crate::NetPrefs::default()
    });
    inside(a, "/set");
    net.set_script_cookie(&srv.url("/"), Some(a), "js=1; SameSite=None; Secure");
    assert_eq!(document(a, "/x").as_deref(), Some("id=1; js=1"));
    assert_eq!(inside(a, "/x").as_deref(), Some("id=1; js=1"));
    assert_eq!(document(b, "/x"), None);
    assert_eq!((script(a), script(b)), ("id=1; js=1".into(), String::new()));
    net.request(&Request::get(&srv.url("/x"))).unwrap();
    assert_eq!(sent(), None, "o site aberto direto não vê");

    // Bloquear: o comum não entra nem sai; o `Partitioned` continua.
    net.clear_cookies();
    net.set_prefs(crate::NetPrefs {
        block_third_party_cookies: true,
        ..crate::NetPrefs::default()
    });
    document(a, "/set");
    inside(a, "/set");
    net.set_script_cookie(&srv.url("/"), Some(a), "js=1; SameSite=None; Secure");
    assert_eq!(net.cookie_count(), 0);
    inside(a, "/chips");
    assert_eq!(document(a, "/x").as_deref(), Some("ch=1"));
    assert_eq!(inside(b, "/x"), None);
    assert_eq!(script(b), "");
}

/// Servidor de DNS sobre HTTPS que diz que todo nome é 127.0.0.1.
#[test]
fn names_resolve_over_https_and_fall_back() {
    let mode = Arc::new(AtomicUsize::new(0));
    let m = mode.clone();
    let srv = H1Server::start(move |s, _, _| {
        if !s.path.starts_with("/dns-query?dns=") {
            return Act::Reply(reply(200, &[("cache-control", "no-store")], b"site"));
        }
        if m.load(Ordering::SeqCst) == 1 {
            return Act::Reply(reply(500, &[], b""));
        }
        // Pergunta em base64url: o tipo vem logo depois do nome.
        let q = unbase64url(&s.path["/dns-query?dns=".len()..]);
        let end = 12 + q[12..].iter().position(|&b| b == 0).unwrap() + 5;
        let ty = q[end - 3];
        let mut r = vec![0, 0, 0x81, 0x80, 0, 1, 0, u8::from(ty == 1), 0, 0, 0, 0];
        r.extend_from_slice(&q[12..end]);
        if ty == 1 {
            r.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 127, 0, 0, 1]);
        }
        Act::Reply(reply(
            200,
            &[("content-type", "application/dns-message")],
            &r,
        ))
    });
    let port = srv
        .url("/")
        .trim_end_matches('/')
        .rsplit(':')
        .next()
        .unwrap()
        .to_string();
    let net = loader(false);
    let doh = |strict| crate::NetPrefs {
        doh: Some(crate::Doh {
            url: srv.url("/dns-query"),
            strict,
        }),
        ..crate::NetPrefs::default()
    };
    net.set_prefs(doh(true));
    // `.invalid` nunca existe no DNS do sistema (RFC 6761).
    let page = |n: &str| Request::get(&format!("http://{n}.invalid:{port}/"));
    assert_eq!(net.request(&page("um")).unwrap().body, b"site");
    let asked = |srv: &H1Server| {
        let s = srv.seen.lock().unwrap();
        s.iter().filter(|s| s.path.starts_with("/dns")).count()
    };
    let n = asked(&srv);
    assert!(n >= 1);
    // Do cache: sem outra consulta.
    net.request(&page("um")).unwrap();
    assert_eq!(asked(&srv), n);
    // Servidor com defeito: no modo estrito a página não abre.
    mode.store(1, Ordering::SeqCst);
    let e = net.request(&page("dois")).unwrap_err();
    assert!(e.contains("DNS seguro"), "{e}");
    // No outro, vale o DNS do sistema (que também não conhece o nome, mas
    // conhece `localhost`, que nem é perguntado).
    net.set_prefs(doh(false));
    let e = net.request(&page("tres")).unwrap_err();
    assert!(!e.contains("DNS seguro"), "{e}");
    let n = asked(&srv);
    let local = Request::get(&format!("http://localhost:{port}/"));
    assert_eq!(net.request(&local).unwrap().body, b"site");
    assert_eq!(asked(&srv), n);
}

fn unbase64url(s: &str) -> Vec<u8> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            _ => 63,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

// ------------------------------------------------------------ Login HTTP

/// Servidor com `/a/` fechada por `Basic` (`eu` e `certa`).
fn locked_server() -> H1Server {
    H1Server::start(|s, _, _| {
        let ok = s.get("authorization") == Some(&crate::auth::basic("eu", "certa"));
        let to = |l: &str| Act::Reply(reply(302, &[("location", l)], b""));
        if let Some(l) = s.path.strip_prefix("/vai?") {
            return to(l);
        }
        if let (true, Some(l)) = (ok, s.path.strip_prefix("/a/vai?")) {
            return to(l);
        }
        Act::Reply(if ok || !s.path.starts_with("/a/") {
            reply(200, &[], b"dentro")
        } else {
            reply(401, &[("www-authenticate", "Basic realm=\"r\"")], b"fora")
        })
    })
}

fn asked(net: &NetLoader, r: &Response) -> Option<LoginAsk> {
    net.login_wanted(&r.url, r.status, &r.headers)
}

fn nav(url: &str) -> Request {
    Request {
        mode: rush_engine::RequestMode::Navigate,
        ..Request::get(url)
    }
}

/// Navega até a área fechada e entra.
fn log_in(net: &NetLoader, url: &str) {
    let r = net.request(&nav(url)).unwrap();
    net.set_login(url, &asked(net, &r).unwrap(), "eu", "certa");
    assert_eq!(net.request(&nav(url)).unwrap().body, b"dentro");
}

fn logins_seen(srv: &H1Server) -> Vec<String> {
    let seen = srv.seen.lock().unwrap();
    seen.iter()
        .filter(|s| s.get("authorization").is_some())
        .map(|s| s.path.clone())
        .collect()
}

#[test]
fn basic_login_asks_enters_and_forgets_a_wrong_password() {
    let srv = locked_server();
    let net = loader(false);
    let url = srv.url("/a/x");
    let r = net.request(&nav(&url)).unwrap();
    assert_eq!((r.status, &r.body[..]), (401, &b"fora"[..]));
    let ask = asked(&net, &r).unwrap();
    assert_eq!(ask.place, srv.url(""));
    assert_eq!((ask.proxy, ask.secure), (false, false));
    assert_eq!(ask.challenge, Challenge::Basic("r".into()));
    // Errada: pede de novo e não insiste nela.
    net.set_login(&url, &ask, "eu", "errada");
    assert_eq!(net.request(&nav(&url)).unwrap().status, 401);
    let tries = logins_seen(&srv).len();
    assert_eq!(net.request(&nav(&url)).unwrap().status, 401);
    assert_eq!(logins_seen(&srv).len(), tries);
    // Certa: a pasta toda vai com o login sem esperar o 401.
    log_in(&net, &url);
    assert_eq!(net.request(&nav(&srv.url("/a/y"))).unwrap().status, 200);
    assert_eq!(srv.count("/a/y"), 1);
    // Fora da pasta não vai.
    net.request(&nav(&srv.url("/b"))).unwrap();
    assert!(!logins_seen(&srv).contains(&"/b".to_string()));
    // Apagar os cookies sai dos logins.
    net.clear_cookies();
    assert_eq!(net.request(&nav(&url)).unwrap().status, 401);
}

#[test]
fn a_login_never_reaches_another_origin() {
    let (srv, other) = (locked_server(), locked_server());
    let net = loader(false);
    log_in(&net, &srv.url("/a/x"));
    // O servidor manda para outra origem, com o mesmo realm.
    let to = srv.url(&format!("/a/vai?{}", other.url("/a/x")));
    let r = net.request(&nav(&to)).unwrap();
    assert_eq!((r.url, r.status), (other.url("/a/x"), 401));
    assert_eq!(logins_seen(&other), Vec::<String>::new());
    // Uma página de outra origem não faz o login ir, nem por redirecionamento
    // da própria origem, nem num quadro.
    let before = logins_seen(&srv).len();
    let page = other.url("/pagina");
    let img = |u: &str| Request::subresource(u, Destination::Image, Some(&page));
    for u in [
        srv.url("/a/x"),
        other.url(&format!("/vai?{}", srv.url("/a/x"))),
    ] {
        assert_eq!(net.request(&img(&u)).unwrap().status, 401, "{u}");
    }
    let mut frame = nav(&srv.url("/a/x")).with_destination(Destination::Iframe);
    frame.origin = Some(srv.url(""));
    frame.top_site = Some("https://outro.test".into());
    assert_eq!(net.request(&frame).unwrap().status, 401);
    assert_eq!(logins_seen(&srv).len(), before);
    // A própria página, sim.
    let own = Request::subresource(
        &srv.url("/a/i.png"),
        Destination::Image,
        Some(&srv.url("/a/x")),
    );
    assert_eq!(net.request(&own).unwrap().status, 200);
}

#[test]
fn a_proxy_asks_for_its_own_login() {
    let proxy = H1Server::start(|s, _, _| {
        let ok = s.get("proxy-authorization") == Some(&crate::auth::basic("eu", "certa"));
        Act::Reply(match (ok, s.method.as_str()) {
            (false, _) => reply(407, &[("proxy-authenticate", "Basic realm=\"p\"")], b""),
            (true, "CONNECT") => reply(502, &[], b""),
            (true, _) => reply(200, &[], b"pelo proxy"),
        })
    });
    let net = NetLoader::with_options(
        None,
        Options {
            proxy: Some(format!("127.0.0.1:{}", proxy.port)),
            ..Options::default()
        },
    );
    let e = net
        .request(&nav("https://site.test/"))
        .unwrap_err()
        .to_string();
    let ask = net
        .login_wanted_by_tunnel("https://site.test/", &e)
        .unwrap();
    assert_eq!(ask.place, format!("127.0.0.1:{}", proxy.port));
    let r = net.request(&nav("http://site.test/")).unwrap();
    assert_eq!(r.status, 407);
    assert_eq!(asked(&net, &r), Some(ask.clone()));
    net.set_login("http://site.test/", &ask, "eu", "certa");
    let r = net.request(&nav("http://site.test/")).unwrap();
    assert_eq!(r.body, b"pelo proxy");
    let e = net.request(&nav("https://site.test/")).unwrap_err();
    assert!(e.to_string().contains("502"), "{e}");
    // Um site que imita o proxy não abre cartão.
    let h = [(
        "proxy-authenticate".to_string(),
        "Basic realm=x".to_string(),
    )];
    assert_eq!(net.login_wanted("https://site.test/", 407, &h), None);
    assert_eq!(
        loader(false).login_wanted("http://site.test/", 407, &h),
        None
    );
}

#[test]
fn a_local_file_is_served_from_the_point_asked() {
    let dir = std::env::temp_dir().join(format!("rush-net-faixa-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("v.bin");
    std::fs::write(&path, b"0123456789").unwrap();
    let url = url::Url::from_file_path(&path).unwrap();
    let ask = |range: &str| {
        let mut req = nav(url.as_str());
        req.headers.push(("range".into(), range.into()));
        let mut tl = Timeline::default();
        NetLoader::new().request_streaming(&req, &mut tl).unwrap();
        let body: Vec<u8> = tl.chunks.iter().flat_map(|c| c.1.clone()).collect();
        (tl.head.unwrap().1, body)
    };
    assert_eq!(ask("bytes=0-"), (206, b"0123456789".to_vec()));
    assert_eq!(ask("bytes=7-"), (206, b"789".to_vec()));
    assert_eq!(ask("bytes=2-4"), (206, b"234".to_vec()));
    assert_eq!(ask("bytes=10-"), (416, Vec::new()));
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------ desistência

/// Faz `req` numa thread que se pode cancelar.
fn cancelable(
    net: &Arc<NetLoader>,
    req: Request,
) -> (Arc<Cancel>, mpsc::Receiver<Result<Response, String>>) {
    let cancel = Arc::new(Cancel::default());
    let (tx, rx) = mpsc::channel();
    let (c, net) = (cancel.clone(), net.clone());
    std::thread::spawn(move || {
        let _ = tx.send(c.scope(|| net.request(&req)));
    });
    (cancel, rx)
}

fn until(what: &str, f: impl Fn() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed() < Duration::from_secs(20), "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const LONG: Duration = Duration::from_secs(20);

/// Seis pedidos presos ocupam o servidor; cancelados, soltam na hora as
/// conexões e quem esperava vaga.
#[test]
fn canceled_requests_free_their_host() {
    let srv = H1Server::start(|s, _, _| match s.path.as_str() {
        "/ok" => Act::Reply(reply(200, &[], b"ok")),
        _ => Act::Hang,
    });
    let net = Arc::new(loader(false));
    let stuck: Vec<_> = (0..8)
        .map(|i| {
            cancelable(
                &net,
                Request::subresource(&srv.url(&format!("/{i}")), Destination::Image, None),
            )
        })
        .collect();
    until("os seis saem", || srv.conns.load(Ordering::SeqCst) == 6);
    let (_c, ok) = cancelable(
        &net,
        Request::subresource(&srv.url("/ok"), Destination::Image, None),
    );
    assert!(ok.recv_timeout(Duration::from_millis(200)).is_err());
    for (c, _) in &stuck {
        c.cancel();
    }
    for (_, rx) in &stuck {
        assert_eq!(rx.recv_timeout(LONG).unwrap().unwrap_err(), crate::CANCELED);
    }
    assert_eq!(ok.recv_timeout(LONG).unwrap().unwrap().body, b"ok");
}

#[test]
fn a_canceled_h2_request_keeps_the_connection() {
    let srv = H2Server::start(|s| Reply {
        status: 200,
        parts: match s.path.as_str() {
            "/ok" => vec![b"ok".to_vec()],
            _ => vec![b"um".to_vec(), b"dois".to_vec()],
        },
        gap: Duration::from_secs(60),
        ..Reply::default()
    });
    let net = Arc::new(loader(true));
    let (c, rx) = cancelable(&net, Request::get(&srv.url("/preso")));
    until("o pedido chega", || !srv.seen.lock().unwrap().is_empty());
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    c.cancel();
    assert_eq!(rx.recv_timeout(LONG).unwrap().unwrap_err(), crate::CANCELED);
    let (_c, rx) = cancelable(&net, Request::get(&srv.url("/ok")));
    assert_eq!(rx.recv_timeout(LONG).unwrap().unwrap().body, b"ok");
    assert_eq!(srv.conns.load(Ordering::SeqCst), 1);
}

/// Dois pedidos iguais andam juntos; desistir do que saiu não derruba o que
/// pegou carona.
#[test]
fn a_canceled_request_does_not_take_its_twin() {
    let srv = H1Server::start(|_, conn, _| match conn {
        0 => Act::Hang,
        _ => Act::Reply(reply(200, &[], b"ok")),
    });
    let net = Arc::new(loader(false));
    let url = srv.url("/a.png");
    let twin = || Request::subresource(&url, Destination::Image, None);
    let (first, gone) = cancelable(&net, twin());
    until("o primeiro sai", || srv.count("/a.png") == 1);
    let (_c, second) = cancelable(&net, twin());
    let (third_cancel, third) = cancelable(&net, twin());
    assert!(second.recv_timeout(Duration::from_millis(200)).is_err());
    // Um que só espera também pode desistir.
    third_cancel.cancel();
    assert_eq!(
        third.recv_timeout(LONG).unwrap().unwrap_err(),
        crate::CANCELED
    );
    first.cancel();
    assert!(gone.recv_timeout(LONG).unwrap().is_err());
    assert_eq!(second.recv_timeout(LONG).unwrap().unwrap().body, b"ok");
}

/// Um corpo grande chega em pedaços do tamanho que quem lê pede, não do
/// buffer da conexão.
#[test]
fn a_large_h1_body_comes_in_large_pieces() {
    let body: Vec<u8> = (0..8 << 20).map(|i: usize| (i % 251) as u8).collect();
    let sent = body.clone();
    let srv = H1Server::start(move |_, _, _| Act::Reply(reply(200, &[], &sent)));
    let mut tl = Timeline::default();
    loader(false)
        .request_streaming(&Request::get(&srv.url("/g")), &mut tl)
        .unwrap();
    assert!(streamed_parts(&tl).0 == body);
    assert!(tl.chunks.iter().any(|c| c.1.len() > 16 * 1024));
}
