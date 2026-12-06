//! WebSocket (RFC 6455), lado do cliente: aperto de mão HTTP/1.1
//! (`Upgrade: websocket`), quadros mascarados, fragmentação, ping/pong,
//! códigos de fechamento e `permessage-deflate` (RFC 7692).
//!
//! Uma conexão tem duas threads: a leitora (espera bytes com `peek` e lê
//! com o fluxo tomado, como no HTTP/2) e a escritora (fila de quadros;
//! `bufferedAmount` é o que está na fila). O SHA-1 abaixo só confere o
//! `Sec-WebSocket-Accept` do aperto de mão (não protege nada); a máscara
//! vem de `RandomState`, semeado pelo sistema.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rush_engine::{SocketEvent, SocketHandle};

use crate::conn::{Drained, Io};
use crate::h1::H1;
use crate::http::{Clock, Head};

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// Maior mensagem aceita.
const MAX_MESSAGE: usize = 32 << 20;
/// Quanto esperar pelo fechamento do outro lado.
const CLOSE_WAIT: Duration = Duration::from_secs(5);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 8 bytes imprevisíveis (SipHash com chaves aleatórias do sistema).
fn random_u64() -> u64 {
    static N: AtomicU64 = AtomicU64::new(0);
    let mut h = RandomState::new().build_hasher();
    h.write_u64(N.fetch_add(1, Ordering::Relaxed));
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.finish()
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// SHA-1 (FIPS 180-4), só para o `Sec-WebSocket-Accept`.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

pub fn accept_key(key: &str) -> String {
    base64(&sha1(format!("{key}{GUID}").as_bytes()))
}

/// Resultado do aperto de mão.
pub struct Opened {
    pub io: Io,
    /// Bytes que já vieram depois do cabeçalho.
    pub leftover: Vec<u8>,
    pub head: Head,
    pub protocol: String,
    pub extensions: String,
    pub deflate: Option<Deflate>,
}

/// Parâmetros do `permessage-deflate` aceitos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deflate {
    pub server_no_context: bool,
    pub client_no_context: bool,
}

fn parse_deflate(ext: &str) -> Result<Option<Deflate>, String> {
    let mut out = None;
    for e in ext.split(',') {
        let mut parts = e.split(';').map(str::trim);
        let name = parts.next().unwrap_or("");
        if name.is_empty() {
            continue;
        }
        if name != "permessage-deflate" || out.is_some() {
            return Err(format!("extensão não pedida: {name}"));
        }
        let mut d = Deflate::default();
        for p in parts {
            let (k, v) = p
                .split_once('=')
                .map_or((p, ""), |(k, v)| (k.trim(), v.trim().trim_matches('"')));
            match k {
                "server_no_context_takeover" => d.server_no_context = true,
                "client_no_context_takeover" => d.client_no_context = true,
                // Só aceitamos a janela padrão de 15 bits do servidor.
                "server_max_window_bits" if v == "15" => {}
                "client_max_window_bits" if v.is_empty() || v == "15" => {}
                _ => {
                    return Err(format!(
                        "parâmetro de permessage-deflate não suportado: {p}"
                    ))
                }
            }
        }
        out = Some(d);
    }
    Ok(out)
}

/// Aperto de mão sobre uma conexão já aberta. `extra`: cabeçalhos do
/// navegador (Origin, Cookie, User-Agent...).
pub fn handshake(
    mut conn: H1,
    host: &str,
    path: &str,
    protocols: &[String],
    extra: &[(String, String)],
    deadline: Instant,
) -> Result<Opened, String> {
    let key = base64(&[random_u64().to_le_bytes(), random_u64().to_le_bytes()].concat());
    let mut h: Vec<(String, String)> = vec![
        ("Pragma".into(), "no-cache".into()),
        ("Cache-Control".into(), "no-cache".into()),
        ("Upgrade".into(), "websocket".into()),
        ("Connection".into(), "Upgrade".into()),
        ("Sec-WebSocket-Version".into(), "13".into()),
        ("Sec-WebSocket-Key".into(), key.clone()),
        (
            "Sec-WebSocket-Extensions".into(),
            "permessage-deflate; client_max_window_bits".into(),
        ),
    ];
    if !protocols.is_empty() {
        h.push(("Sec-WebSocket-Protocol".into(), protocols.join(", ")));
    }
    h.extend(extra.iter().cloned());
    let total = deadline.saturating_duration_since(Instant::now());
    let clock = Clock::new(
        total.max(Duration::from_millis(1)),
        total.max(Duration::from_millis(1)),
    );
    conn.send_request("GET", path, host, &h, None, &clock)
        .map_err(|e| format!("WebSocket: {e}"))?;
    let (head, _) = conn
        .read_head(&clock, "GET")
        .map_err(|e| format!("WebSocket: {}", e.err))?;
    if head.status != 101 {
        return Err(format!(
            "Error during WebSocket handshake: Unexpected response code: {}",
            head.status
        ));
    }
    let has = |name: &str, token: &str| {
        head.get(name)
            .is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
    };
    if !has("upgrade", "websocket") || !has("connection", "upgrade") {
        return Err("Error during WebSocket handshake: 'Upgrade' header is missing".into());
    }
    if head.get("sec-websocket-accept").as_deref().map(str::trim) != Some(accept_key(&key).as_str())
    {
        return Err(
            "Error during WebSocket handshake: Incorrect 'Sec-WebSocket-Accept' header value"
                .into(),
        );
    }
    let protocol = head.get("sec-websocket-protocol").unwrap_or_default();
    if !protocol.is_empty() && !protocols.contains(&protocol) {
        return Err("Error during WebSocket handshake: Sent non-empty 'Sec-WebSocket-Protocol' header but no response was received".into());
    }
    if protocol.is_empty() && !protocols.is_empty() && head.get("sec-websocket-protocol").is_some()
    {
        return Err("Error during WebSocket handshake: empty protocol".into());
    }
    let extensions = head.get("sec-websocket-extensions").unwrap_or_default();
    let deflate =
        parse_deflate(&extensions).map_err(|e| format!("Error during WebSocket handshake: {e}"))?;
    let (leftover, io) = conn.into_parts();
    Ok(Opened {
        io,
        leftover,
        head,
        protocol,
        extensions,
        deflate,
    })
}

/// Um quadro do servidor.
#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub fin: bool,
    pub rsv1: bool,
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// Lê um quadro do começo de `b`: `Ok(None)` se incompleto.
pub fn parse_frame(b: &[u8], expect_masked: bool) -> Result<Option<(Frame, usize)>, (u16, String)> {
    if b.len() < 2 {
        return Ok(None);
    }
    let fin = b[0] & 0x80 != 0;
    let rsv1 = b[0] & 0x40 != 0;
    if b[0] & 0x30 != 0 {
        return Err((1002, "bits reservados".into()));
    }
    let opcode = b[0] & 0x0f;
    let masked = b[1] & 0x80 != 0;
    if masked != expect_masked {
        return Err((1002, "máscara errada".into()));
    }
    let mut pos = 2;
    let mut len = (b[1] & 0x7f) as u64;
    if len == 126 {
        if b.len() < 4 {
            return Ok(None);
        }
        len = u16::from_be_bytes([b[2], b[3]]) as u64;
        pos = 4;
    } else if len == 127 {
        if b.len() < 10 {
            return Ok(None);
        }
        len = u64::from_be_bytes(b[2..10].try_into().unwrap_or([0; 8]));
        pos = 10;
    }
    if len > MAX_MESSAGE as u64 {
        return Err((1009, "mensagem grande demais".into()));
    }
    if opcode >= 8 && (len > 125 || !fin) {
        return Err((1002, "quadro de controle inválido".into()));
    }
    let mask = if masked {
        if b.len() < pos + 4 {
            return Ok(None);
        }
        let m = [b[pos], b[pos + 1], b[pos + 2], b[pos + 3]];
        pos += 4;
        Some(m)
    } else {
        None
    };
    let end = pos + len as usize;
    if b.len() < end {
        return Ok(None);
    }
    let mut payload = b[pos..end].to_vec();
    if let Some(m) = mask {
        for (i, x) in payload.iter_mut().enumerate() {
            *x ^= m[i % 4];
        }
    }
    Ok(Some((
        Frame {
            fin,
            rsv1,
            opcode,
            payload,
        },
        end,
    )))
}

/// Serializa um quadro; `mask` = `Some` no cliente.
pub fn encode_frame(opcode: u8, rsv1: bool, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | if rsv1 { 0x40 } else { 0 } | opcode);
    let m = if mask.is_some() { 0x80 } else { 0 };
    let n = payload.len();
    if n < 126 {
        out.push(m | n as u8);
    } else if n <= 0xffff {
        out.push(m | 126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(m | 127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    match mask {
        Some(k) => {
            out.extend_from_slice(&k);
            out.extend(payload.iter().enumerate().map(|(i, b)| b ^ k[i % 4]));
        }
        None => out.extend_from_slice(payload),
    }
    out
}

fn mask_key() -> [u8; 4] {
    let r = random_u64().to_le_bytes();
    [r[0], r[1], r[2], r[3]]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Connecting,
    Open,
    Closing,
    Closed,
}

enum Out {
    Frame(Vec<u8>),
    Stop,
}

struct Comp {
    c: flate2::Compress,
    reset: bool,
}

/// Um WebSocket (o lado que o JS segura).
pub struct Socket {
    phase: Mutex<Phase>,
    tx: Mutex<Option<Sender<Out>>>,
    buffered: Arc<AtomicUsize>,
    comp: Mutex<Option<Comp>>,
    /// Fecho pedido antes de abrir.
    early_close: Mutex<Option<(u16, String)>>,
}

impl Socket {
    pub fn new() -> Arc<Socket> {
        Arc::new(Socket {
            phase: Mutex::new(Phase::Connecting),
            tx: Mutex::new(None),
            buffered: Arc::new(AtomicUsize::new(0)),
            comp: Mutex::new(None),
            early_close: Mutex::new(None),
        })
    }

    fn queue(&self, frame: Vec<u8>) -> bool {
        let tx = lock(&self.tx);
        let Some(tx) = tx.as_ref() else {
            return false;
        };
        self.buffered.fetch_add(frame.len(), Ordering::SeqCst);
        tx.send(Out::Frame(frame)).is_ok()
    }

    fn send_message(&self, opcode: u8, data: &[u8]) -> bool {
        if *lock(&self.phase) != Phase::Open {
            return false;
        }
        let mut comp = lock(&self.comp);
        if let Some(c) = comp.as_mut() {
            if data.len() > 64 {
                if c.reset {
                    c.c.reset();
                }
                let mut out = Vec::with_capacity(data.len() / 2 + 64);
                let ok =
                    c.c.compress_vec(data, &mut out, flate2::FlushCompress::Sync)
                        .is_ok();
                if ok && out.ends_with(&[0, 0, 0xff, 0xff]) {
                    out.truncate(out.len() - 4);
                    drop(comp);
                    return self.queue(encode_frame(opcode, true, &out, Some(mask_key())));
                }
            }
        }
        drop(comp);
        self.queue(encode_frame(opcode, false, data, Some(mask_key())))
    }

    /// Falhou o aperto de mão (ou a conexão): avisa e fecha.
    pub fn fail(&self, why: &str, on_event: &mut dyn FnMut(SocketEvent)) {
        *lock(&self.phase) = Phase::Closed;
        on_event(SocketEvent::Error(why.to_string()));
        on_event(SocketEvent::Closed {
            code: 1006,
            reason: String::new(),
            clean: false,
        });
    }

    /// Roda a conexão aberta até fechar (na thread de quem chama).
    pub fn run(self: &Arc<Socket>, o: Opened, mut on_event: Box<dyn FnMut(SocketEvent) + Send>) {
        let tcp = match o.io.tcp().try_clone() {
            Ok(t) => t,
            Err(e) => return self.fail(&e.to_string(), &mut *on_event),
        };
        let _ = o.io.tcp().set_write_timeout(Some(Duration::from_secs(30)));
        let io = Arc::new(Mutex::new(o.io));
        let (tx, rx) = mpsc::channel();
        *lock(&self.tx) = Some(tx);
        if let Some(d) = o.deflate {
            *lock(&self.comp) = Some(Comp {
                c: flate2::Compress::new(flate2::Compression::fast(), false),
                reset: d.client_no_context,
            });
        }
        let writer = {
            let io = io.clone();
            let buffered = self.buffered.clone();
            std::thread::Builder::new()
                .name("rush-ws-out".into())
                .spawn(move || writer_loop(io, rx, buffered))
        };
        if writer.is_err() {
            return self.fail("thread", &mut *on_event);
        }
        let early = lock(&self.early_close).take();
        *lock(&self.phase) = Phase::Open;
        on_event(SocketEvent::Open {
            protocol: o.protocol.clone(),
            extensions: o.extensions.clone(),
        });
        if let Some((code, reason)) = early {
            self.close(code, &reason);
        }
        self.read_loop(&io, tcp, o.leftover, o.deflate, &mut *on_event);
        if let Some(tx) = lock(&self.tx).take() {
            let _ = tx.send(Out::Stop);
        }
        let _ = lock(&io).tcp().shutdown(std::net::Shutdown::Both);
    }

    fn read_loop(
        &self,
        io: &Mutex<Io>,
        tcp: TcpStream,
        mut buf: Vec<u8>,
        deflate: Option<Deflate>,
        on_event: &mut dyn FnMut(SocketEvent),
    ) {
        let _ = tcp.set_read_timeout(Some(Duration::from_millis(500)));
        let mut tmp = vec![0u8; 32 * 1024];
        let mut inflate = deflate.map(|_| flate2::Decompress::new(false));
        // Mensagem fragmentada em montagem: (opcode, comprimida, bytes).
        let mut partial: Option<(u8, bool, Vec<u8>)> = None;
        let mut closing_since: Option<Instant> = None;
        // Pode haver bytes já decifrados dentro do TLS (a última leitura
        // parou no limite, ou sobrou algo do aperto de mão): lê antes de
        // esperar no soquete.
        let mut more = true;
        let fail = |code: u16, why: &str, on_event: &mut dyn FnMut(SocketEvent)| {
            let mut p = code.to_be_bytes().to_vec();
            p.extend_from_slice(why.as_bytes());
            p.truncate(125);
            self.queue(encode_frame(8, false, &p, Some(mask_key())));
            *lock(&self.phase) = Phase::Closed;
            on_event(SocketEvent::Error(why.to_string()));
            on_event(SocketEvent::Closed {
                code: 1006,
                reason: String::new(),
                clean: false,
            });
        };
        loop {
            // Quadros completos.
            loop {
                let f = match parse_frame(&buf, false) {
                    Ok(Some((f, used))) => {
                        buf.drain(..used);
                        f
                    }
                    Ok(None) => break,
                    Err((code, why)) => return fail(code, &why, on_event),
                };
                match f.opcode {
                    0..=2 => {
                        let (op, comp, mut data) = match (f.opcode, partial.take()) {
                            (0, Some((op, c, mut d))) => {
                                d.extend_from_slice(&f.payload);
                                (op, c, d)
                            }
                            (0, None) => return fail(1002, "continuação sem início", on_event),
                            (_, Some(_)) => {
                                return fail(1002, "mensagem nova no meio de outra", on_event)
                            }
                            (op, None) => {
                                if f.rsv1 && inflate.is_none() {
                                    return fail(1002, "RSV1 sem extensão", on_event);
                                }
                                (op, f.rsv1, f.payload)
                            }
                        };
                        if data.len() > MAX_MESSAGE {
                            return fail(1009, "mensagem grande demais", on_event);
                        }
                        if !f.fin {
                            partial = Some((op, comp, data));
                            continue;
                        }
                        if comp {
                            let Some(d) = inflate.as_mut() else {
                                return fail(1002, "RSV1 sem extensão", on_event);
                            };
                            data.extend_from_slice(&[0, 0, 0xff, 0xff]);
                            match inflate_all(d, &data) {
                                Ok(out) => data = out,
                                Err(e) => return fail(1007, &e, on_event),
                            }
                            if deflate.is_some_and(|x| x.server_no_context) {
                                d.reset(false);
                            }
                        }
                        if *lock(&self.phase) != Phase::Open {
                            continue;
                        }
                        if op == 1 {
                            match String::from_utf8(data) {
                                Ok(s) => on_event(SocketEvent::Text(s)),
                                Err(_) => return fail(1007, "texto inválido (UTF-8)", on_event),
                            }
                        } else {
                            on_event(SocketEvent::Binary(data));
                        }
                    }
                    8 => {
                        let (code, reason) = if f.payload.len() >= 2 {
                            let c = u16::from_be_bytes([f.payload[0], f.payload[1]]);
                            match String::from_utf8(f.payload[2..].to_vec()) {
                                Ok(r) => (c, r),
                                Err(_) => return fail(1007, "motivo inválido", on_event),
                            }
                        } else {
                            (1005, String::new())
                        };
                        let we_started = *lock(&self.phase) == Phase::Closing;
                        if !we_started {
                            let echo = if code == 1005 {
                                Vec::new()
                            } else {
                                code.to_be_bytes().to_vec()
                            };
                            self.queue(encode_frame(8, false, &echo, Some(mask_key())));
                        }
                        *lock(&self.phase) = Phase::Closed;
                        on_event(SocketEvent::Closed {
                            code,
                            reason,
                            clean: true,
                        });
                        // Dá tempo à escritora de mandar o eco.
                        std::thread::sleep(Duration::from_millis(20));
                        return;
                    }
                    9 => {
                        self.queue(encode_frame(10, false, &f.payload, Some(mask_key())));
                    }
                    10 => {}
                    _ => return fail(1002, "opcode desconhecido", on_event),
                }
            }
            let phase = *lock(&self.phase);
            if phase == Phase::Closed {
                return;
            }
            if phase == Phase::Closing {
                let t = *closing_since.get_or_insert_with(Instant::now);
                if t.elapsed() > CLOSE_WAIT {
                    *lock(&self.phase) = Phase::Closed;
                    on_event(SocketEvent::Closed {
                        code: 1006,
                        reason: String::new(),
                        clean: false,
                    });
                    return;
                }
            }
            // Espera bytes sem segurar o fluxo (a não ser que o TLS ainda
            // tenha bytes decifrados); depois esvazia.
            if !more {
                let mut b = [0u8; 1];
                match tcp.peek(&mut b) {
                    Ok(_) => {}
                    Err(e) if crate::h1::is_timeout(&e) => continue,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return self.lost(&e.to_string(), on_event),
                }
            }
            more = false;
            match crate::conn::drain(&mut lock(io), &mut buf, &mut tmp, 1 << 20) {
                Ok(Drained::Eof) => {
                    // Fim do fluxo: processa o que veio e encerra.
                    if parse_frame(&buf, false).ok().flatten().is_some() {
                        continue;
                    }
                    return self.lost("conexão fechada", on_event);
                }
                Ok(Drained::More) => more = true,
                Ok(Drained::Empty) => {}
                Err(e) => return self.lost(&e.to_string(), on_event),
            }
        }
    }

    fn lost(&self, why: &str, on_event: &mut dyn FnMut(SocketEvent)) {
        let was = std::mem::replace(&mut *lock(&self.phase), Phase::Closed);
        if was == Phase::Closed {
            return;
        }
        if was == Phase::Open {
            on_event(SocketEvent::Error(why.to_string()));
        }
        on_event(SocketEvent::Closed {
            code: 1006,
            reason: String::new(),
            clean: false,
        });
    }
}

fn inflate_all(d: &mut flate2::Decompress, data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(data.len() * 3);
    let mut pos = 0;
    loop {
        if out.len() == out.capacity() {
            out.reserve(out.len().max(4096));
        }
        let before_in = d.total_in();
        let before_out = d.total_out();
        d.decompress_vec(&data[pos..], &mut out, flate2::FlushDecompress::Sync)
            .map_err(|e| format!("permessage-deflate: {e}"))?;
        pos += (d.total_in() - before_in) as usize;
        if out.len() > MAX_MESSAGE {
            return Err("mensagem grande demais".into());
        }
        let progressed = d.total_in() != before_in || d.total_out() != before_out;
        if pos >= data.len() && out.len() < out.capacity() {
            return Ok(out);
        }
        if !progressed && out.len() < out.capacity() {
            return Ok(out);
        }
    }
}

fn writer_loop(io: Arc<Mutex<Io>>, rx: Receiver<Out>, buffered: Arc<AtomicUsize>) {
    while let Ok(Out::Frame(f)) = rx.recv() {
        let r = {
            let mut io = lock(&io);
            io.write_all(&f).and_then(|_| io.flush())
        };
        buffered.fetch_sub(
            f.len().min(buffered.load(Ordering::SeqCst)),
            Ordering::SeqCst,
        );
        if r.is_err() {
            return;
        }
    }
}

impl SocketHandle for Socket {
    fn send_text(&self, text: &str) -> bool {
        self.send_message(1, text.as_bytes())
    }

    fn send_binary(&self, data: &[u8]) -> bool {
        self.send_message(2, data)
    }

    fn close(&self, code: u16, reason: &str) {
        let mut phase = lock(&self.phase);
        match *phase {
            Phase::Connecting => {
                *lock(&self.early_close) = Some((code, reason.to_string()));
            }
            Phase::Open => {
                *phase = Phase::Closing;
                drop(phase);
                let mut p = code.to_be_bytes().to_vec();
                p.extend_from_slice(reason.as_bytes());
                p.truncate(125);
                self.queue(encode_frame(8, false, &p, Some(mask_key())));
            }
            Phase::Closing | Phase::Closed => {}
        }
    }

    fn buffered(&self) -> usize {
        self.buffered.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_and_accept() {
        let hex: String = sha1(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
        // Exemplo da RFC 6455, seção 1.3.
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        assert_eq!(base64(b"fo"), "Zm8=");
    }

    #[test]
    fn frames_round_trip() {
        let big = vec![7u8; 70_000];
        for (data, masked) in [(&b"oi"[..], true), (&big[..], true), (&b"x"[..], false)] {
            let mask = masked.then(mask_key);
            let wire = encode_frame(2, false, data, mask);
            let (f, used) = parse_frame(&wire, masked).unwrap().unwrap();
            assert_eq!(used, wire.len());
            assert_eq!(f.payload, data);
            assert!(parse_frame(&wire[..wire.len() - 1], masked)
                .unwrap()
                .is_none());
        }
        // Servidor não pode mascarar.
        let wire = encode_frame(1, false, b"a", Some([1, 2, 3, 4]));
        assert!(parse_frame(&wire, false).is_err());
    }

    #[test]
    fn deflate_params() {
        assert_eq!(parse_deflate("").unwrap(), None);
        let d = parse_deflate("permessage-deflate; server_no_context_takeover")
            .unwrap()
            .unwrap();
        assert!(d.server_no_context);
        assert!(parse_deflate("x-webkit-deflate-frame").is_err());
        // Mensagem da RFC 7692, 7.2.3.1: "Hello" comprimido.
        let mut d = flate2::Decompress::new(false);
        let mut data = vec![0xf2, 0x48, 0xcd, 0xc9, 0xc9, 0x07, 0x00];
        data.extend_from_slice(&[0, 0, 0xff, 0xff]);
        assert_eq!(inflate_all(&mut d, &data).unwrap(), b"Hello");
    }
}
