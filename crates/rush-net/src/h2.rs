//! HTTP/2 (RFC 9113) próprio: quadros, HPACK ([`crate::hpack`]), controle
//! de fluxo, multiplexação de fluxos, SETTINGS/PING/GOAWAY/RST_STREAM. Push
//! fica desligado (`SETTINGS_ENABLE_PUSH = 0`); prioridades por quadro são
//! ignoradas (a urgência vai no cabeçalho `priority` da RFC 9218).
//!
//! Uma conexão tem uma thread leitora e é usada por várias threads que
//! pedem ao mesmo tempo:
//!
//! - o TLS do sistema não deixa ler e escrever ao mesmo tempo pelo mesmo
//!   fluxo, então o fluxo fica num `Mutex`. A leitora espera dados com
//!   `peek` no soquete (sem segurar o fluxo), e só então o toma e lê em
//!   modo não bloqueante até esvaziar (inclusive o que o TLS já decifrou);
//! - quem escreve toma o fluxo, escreve o quadro e solta. O codificador
//!   HPACK é tomado antes do fluxo, para que os blocos de cabeçalho saiam na
//!   ordem em que foram codificados (e os ids dos fluxos em ordem
//!   crescente);
//! - o estado (fluxos, janelas, SETTINGS do servidor) fica noutro `Mutex`
//!   com uma `Condvar`: quem espera cabeçalho, dados ou janela dorme nela.
//!
//! Janelas: anunciamos 6 MB por fluxo e 15 MB na conexão (como o Chrome).
//! A janela da conexão é devolvida assim que os dados chegam (um fluxo
//! lento não segura os outros); a do fluxo, quando quem pediu consome.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::conn::{Drained, Io};
use crate::h1::RecvErr;
use crate::hpack;
use crate::http::{Clock, Head};

pub const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const STREAM_WINDOW: u32 = 6 * 1024 * 1024;
const CONN_WINDOW: u32 = 15 * 1024 * 1024;
/// Maior quadro que aceitamos (anunciamos o padrão, 16 KB; toleramos mais).
const MAX_RECV_FRAME: usize = 1 << 24;
/// Teto lido de uma vez antes de soltar o fluxo para quem escreve.
const DRAIN_MAX: usize = 256 * 1024;
/// Prazo de escrita de um quadro.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

pub mod ty {
    pub const DATA: u8 = 0;
    pub const HEADERS: u8 = 1;
    pub const PRIORITY: u8 = 2;
    pub const RST_STREAM: u8 = 3;
    pub const SETTINGS: u8 = 4;
    pub const PUSH_PROMISE: u8 = 5;
    pub const PING: u8 = 6;
    pub const GOAWAY: u8 = 7;
    pub const WINDOW_UPDATE: u8 = 8;
    pub const CONTINUATION: u8 = 9;
}

pub mod flag {
    pub const END_STREAM: u8 = 0x1;
    pub const ACK: u8 = 0x1;
    pub const END_HEADERS: u8 = 0x4;
    pub const PADDED: u8 = 0x8;
    pub const PRIORITY: u8 = 0x20;
}

pub mod code {
    pub const NO_ERROR: u32 = 0;
    pub const PROTOCOL_ERROR: u32 = 1;
    pub const FLOW_CONTROL_ERROR: u32 = 3;
    pub const FRAME_SIZE_ERROR: u32 = 6;
    pub const REFUSED_STREAM: u32 = 7;
    pub const CANCEL: u32 = 8;
    pub const COMPRESSION_ERROR: u32 = 9;
    pub const HTTP_1_1_REQUIRED: u32 = 0xd;
}

/// Um quadro.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub ty: u8,
    pub flags: u8,
    pub id: u32,
    pub payload: Vec<u8>,
}

/// Serializa um quadro (cabeçalho de 9 bytes + carga).
pub fn encode_frame(ty: u8, flags: u8, id: u32, payload: &[u8]) -> Vec<u8> {
    let n = payload.len();
    let mut out = Vec::with_capacity(9 + n);
    out.extend_from_slice(&[(n >> 16) as u8, (n >> 8) as u8, n as u8, ty, flags]);
    out.extend_from_slice(&(id & 0x7fff_ffff).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// Um quadro do começo de `b`: `None` se ainda incompleto; `Some(Err)` se
/// grande demais.
pub fn parse_frame(b: &[u8]) -> Option<Result<(Frame, usize), String>> {
    if b.len() < 9 {
        return None;
    }
    let n = (b[0] as usize) << 16 | (b[1] as usize) << 8 | b[2] as usize;
    if n > MAX_RECV_FRAME {
        return Some(Err(format!("quadro grande demais ({n} bytes)")));
    }
    if b.len() < 9 + n {
        return None;
    }
    let id = u32::from_be_bytes([b[5], b[6], b[7], b[8]]) & 0x7fff_ffff;
    Some(Ok((
        Frame {
            ty: b[3],
            flags: b[4],
            id,
            payload: b[9..9 + n].to_vec(),
        },
        9 + n,
    )))
}

/// Tira o enchimento (`PADDED`) de DATA/HEADERS. Devolve (início, fim).
fn unpad(f: &Frame) -> Result<(usize, usize), String> {
    if f.flags & flag::PADDED == 0 {
        return Ok((0, f.payload.len()));
    }
    let pad = *f.payload.first().ok_or("quadro com enchimento vazio")? as usize;
    if pad + 1 > f.payload.len() {
        return Err("enchimento maior que o quadro".into());
    }
    Ok((1, f.payload.len() - pad))
}

fn settings_payload(list: &[(u16, u32)]) -> Vec<u8> {
    let mut p = Vec::new();
    for (k, v) in list {
        p.extend_from_slice(&k.to_be_bytes());
        p.extend_from_slice(&v.to_be_bytes());
    }
    p
}

/// O primeiro envio do cliente: prefácio, SETTINGS e a janela da conexão.
pub fn client_preface() -> Vec<u8> {
    let mut out = PREFACE.to_vec();
    out.extend(encode_frame(
        ty::SETTINGS,
        0,
        0,
        &settings_payload(&[
            (0x2, 0),             // ENABLE_PUSH
            (0x3, 1000),          // MAX_CONCURRENT_STREAMS (do servidor; sem push, simbólico)
            (0x4, STREAM_WINDOW), // INITIAL_WINDOW_SIZE
            (0x6, 256 * 1024),    // MAX_HEADER_LIST_SIZE
        ]),
    ));
    out.extend(encode_frame(
        ty::WINDOW_UPDATE,
        0,
        0,
        &(CONN_WINDOW - 65_535).to_be_bytes(),
    ));
    out
}

#[derive(Default)]
struct Stream {
    send_window: i64,
    head: Option<Head>,
    data: VecDeque<Vec<u8>>,
    end: bool,
    reset: Option<u32>,
    /// Chegou algum quadro deste fluxo.
    got_any: bool,
    /// Bytes consumidos ainda não devolvidos com WINDOW_UPDATE.
    unacked: u32,
}

struct State {
    streams: HashMap<u32, Stream>,
    next_id: u32,
    send_window: i64,
    peer_init_window: i64,
    peer_max_frame: usize,
    peer_max_streams: u32,
    /// GOAWAY recebido: último fluxo que o servidor processa.
    goaway: Option<u32>,
    dead: Option<String>,
    last_recv: Instant,
    last_used: Instant,
    conn_unacked: u32,
    /// SETTINGS do servidor já chegaram (o primeiro quadro dele).
    settled: bool,
}

struct Shared {
    io: Mutex<Io>,
    enc: Mutex<hpack::Encoder>,
    st: Mutex<State>,
    cv: Condvar,
    closed: AtomicBool,
}

/// Uma conexão HTTP/2. Clonar compartilha a conexão.
#[derive(Clone)]
pub struct H2Conn {
    sh: Arc<Shared>,
    pub peer: Option<IpAddr>,
    pub names: Arc<Vec<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn err(kind: io::ErrorKind, msg: impl Into<String>) -> io::Error {
    io::Error::new(kind, msg.into())
}

impl H2Conn {
    /// Começa uma conexão HTTP/2 sobre `io` (já negociada por ALPN, ou h2c
    /// com conhecimento prévio): envia o prefácio e sobe a thread leitora.
    pub fn start(mut io: Io, peer: Option<IpAddr>, names: Vec<String>) -> io::Result<H2Conn> {
        io.tcp().set_write_timeout(Some(WRITE_TIMEOUT))?;
        io.write_all(&client_preface())?;
        io.flush()?;
        let tcp = io.tcp().try_clone()?;
        let now = Instant::now();
        let sh = Arc::new(Shared {
            io: Mutex::new(io),
            enc: Mutex::new(hpack::Encoder::default()),
            st: Mutex::new(State {
                streams: HashMap::new(),
                next_id: 1,
                send_window: 65_535,
                peer_init_window: 65_535,
                peer_max_frame: 16_384,
                peer_max_streams: 100,
                goaway: None,
                dead: None,
                last_recv: now,
                last_used: now,
                conn_unacked: 0,
                settled: false,
            }),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
        });
        let reader = sh.clone();
        std::thread::Builder::new()
            .name("rush-h2".into())
            .spawn(move || reader_loop(reader, tcp))?;
        Ok(H2Conn {
            sh,
            peer,
            names: Arc::new(names),
        })
    }

    /// Aceita fluxos novos?
    pub fn usable(&self) -> bool {
        let st = lock(&self.sh.st);
        st.dead.is_none()
            && st.goaway.is_none()
            && !self.sh.closed.load(Ordering::Relaxed)
            && st.next_id < 0x7fff_0000
    }

    /// Sem fluxos e sem uso há `d`.
    pub fn idle_for(&self, d: Duration) -> bool {
        let st = lock(&self.sh.st);
        st.streams.is_empty() && st.last_used.elapsed() >= d
    }

    pub fn active_streams(&self) -> usize {
        lock(&self.sh.st).streams.len()
    }

    /// Fecha a conexão (GOAWAY) e encerra a thread leitora.
    pub fn close(&self) {
        if !self.sh.closed.swap(true, Ordering::SeqCst) {
            let mut p = 0u32.to_be_bytes().to_vec();
            p.extend_from_slice(&code::NO_ERROR.to_be_bytes());
            let _ = write_frame(&self.sh, ty::GOAWAY, 0, 0, &p);
            let _ = lock(&self.sh.io).tcp().shutdown(std::net::Shutdown::Both);
        }
    }

    /// Envia um pedido e espera o cabeçalho da resposta. `nothing` no erro
    /// diz se o servidor certamente não processou o pedido (pode repetir).
    #[allow(clippy::too_many_arguments)]
    pub fn request(
        &self,
        method: &str,
        scheme: &str,
        authority: &str,
        path: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        clock: &Clock,
    ) -> Result<(Head, H2Body), RecvErr> {
        let sh = &self.sh;
        let refused = |m: String| RecvErr {
            err: err(io::ErrorKind::ConnectionAborted, m),
            nothing: true,
        };
        let mut fields: Vec<(String, String)> = vec![
            (":method".into(), method.into()),
            (":scheme".into(), scheme.into()),
            (":authority".into(), authority.into()),
            (":path".into(), path.into()),
        ];
        for (k, v) in headers {
            let k = k.to_ascii_lowercase();
            if matches!(
                k.as_str(),
                "host"
                    | "connection"
                    | "keep-alive"
                    | "proxy-connection"
                    | "transfer-encoding"
                    | "upgrade"
                    | "te"
            ) {
                continue;
            }
            if k == "cookie" {
                // Separar as migalhas comprime melhor (RFC 9113, 8.2.3).
                for c in v.split("; ").filter(|c| !c.is_empty()) {
                    fields.push((k.clone(), c.to_string()));
                }
                continue;
            }
            fields.push((k, v.clone()));
        }
        // Também sem corpo: há servidor que recusa o POST vazio sem tamanho
        // (411).
        if body.is_some() || matches!(method, "POST" | "PUT" | "PATCH") {
            let n = body.map_or(0, |b| b.len());
            fields.push(("content-length".into(), n.to_string()));
        }
        let _watch = self.watch();
        // Espera vaga (MAX_CONCURRENT_STREAMS) e aloca o id já com o
        // codificador tomado: o id e o bloco saem em ordem.
        let mut enc = lock(&sh.enc);
        let (id, max_frame) = {
            let mut st = lock(&sh.st);
            loop {
                if let Some(d) = &st.dead {
                    return Err(refused(format!("conexão HTTP/2 caiu: {d}")));
                }
                if st.goaway.is_some() || sh.closed.load(Ordering::Relaxed) {
                    return Err(refused("conexão HTTP/2 encerrada (GOAWAY)".into()));
                }
                if (st.streams.len() as u32) < st.peer_max_streams {
                    break;
                }
                if crate::cancel::canceled() {
                    return Err(refused(crate::cancel::CANCELED.into()));
                }
                let wait = clock.wait().map_err(|e| RecvErr {
                    err: e,
                    nothing: true,
                })?;
                st = sh
                    .cv
                    .wait_timeout(st, wait)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
            let id = st.next_id;
            st.next_id += 2;
            let w = st.peer_init_window;
            st.streams.insert(
                id,
                Stream {
                    send_window: w,
                    ..Stream::default()
                },
            );
            st.last_used = Instant::now();
            (id, st.peer_max_frame)
        };
        let block = enc.encode(&fields);
        let end_stream = if body.is_none() { flag::END_STREAM } else { 0 };
        let mut wire = Vec::with_capacity(block.len() + 32);
        let mut chunks = block.chunks(max_frame.max(1));
        let first = chunks.next().unwrap_or(&[]);
        let more = block.len() > max_frame;
        wire.extend(encode_frame(
            ty::HEADERS,
            end_stream | if more { 0 } else { flag::END_HEADERS },
            id,
            first,
        ));
        let rest: Vec<&[u8]> = chunks.collect();
        for (i, c) in rest.iter().enumerate() {
            let last = i + 1 == rest.len();
            wire.extend(encode_frame(
                ty::CONTINUATION,
                if last { flag::END_HEADERS } else { 0 },
                id,
                c,
            ));
        }
        let w = write_raw(sh, &wire);
        drop(enc);
        if let Err(e) = w {
            self.forget(id);
            return Err(RecvErr {
                err: e,
                nothing: true,
            });
        }
        let mut guard = StreamGuard {
            conn: self.clone(),
            id,
            done: false,
        };
        if let Some(b) = body {
            self.send_body(id, b, clock).map_err(|e| RecvErr {
                err: e,
                nothing: false,
            })?;
        }
        // Espera o cabeçalho. "Parado" conta desde o envio: notificações de
        // outros fluxos acordam a espera, mas não contam como progresso.
        let head = {
            let mut st = lock(&sh.st);
            let since = st.last_recv;
            let t0 = Instant::now();
            loop {
                let s = st.streams.get_mut(&id);
                let Some(s) = s else {
                    return Err(refused("fluxo HTTP/2 sumiu".into()));
                };
                if let Some(h) = s.head.take() {
                    break h;
                }
                if let Some(c) = s.reset {
                    let nothing = c == code::REFUSED_STREAM || c == code::HTTP_1_1_REQUIRED;
                    let kind = if c == code::HTTP_1_1_REQUIRED {
                        io::ErrorKind::Unsupported
                    } else {
                        io::ErrorKind::ConnectionReset
                    };
                    return Err(RecvErr {
                        err: err(
                            kind,
                            format!("fluxo HTTP/2 cancelado pelo servidor (código {c})"),
                        ),
                        nothing: nothing || !s.got_any,
                    });
                }
                if let Some(d) = &st.dead {
                    let nothing = !st.streams.get(&id).is_some_and(|s| s.got_any);
                    return Err(RecvErr {
                        err: err(
                            io::ErrorKind::ConnectionAborted,
                            format!("conexão HTTP/2 caiu: {d}"),
                        ),
                        nothing,
                    });
                }
                if crate::cancel::canceled() {
                    return Err(RecvErr {
                        err: crate::cancel::error(),
                        nothing: false,
                    });
                }
                if clock.remaining().is_err() {
                    let got = st.streams.get(&id).is_some_and(|s| s.got_any);
                    return Err(RecvErr {
                        err: clock.timeout_error(),
                        nothing: !got,
                    });
                }
                let waited = t0.elapsed();
                // Nada chegou na conexão inteira durante a espera: ela está
                // morta (o próximo pedido abre outra).
                let silent = waited >= clock.probe && st.last_recv == since;
                if silent {
                    st.dead = Some("parada (sem quadros)".into());
                    sh.cv.notify_all();
                }
                if silent || waited >= clock.stall {
                    let got = st.streams.get(&id).is_some_and(|s| s.got_any);
                    return Err(RecvErr {
                        err: clock.timeout_error(),
                        // Depois do prazo inteiro, o lento é o servidor.
                        nothing: !got && waited < clock.stall,
                    });
                }
                let next = if waited < clock.probe {
                    clock.probe
                } else {
                    clock.stall
                };
                let wait = clock
                    .wait()
                    .unwrap_or(Duration::from_millis(1))
                    .min(next.saturating_sub(waited))
                    .max(Duration::from_millis(1));
                st = sh
                    .cv
                    .wait_timeout(st, wait)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        };
        guard.done = true;
        Ok((
            head,
            H2Body {
                conn: self.clone(),
                id,
                cur: Vec::new(),
                pos: 0,
                clock: clock.body(),
                finished: false,
            },
        ))
    }

    /// Quem cancelar o pedido acorda a espera por esta conexão.
    fn watch(&self) -> Option<crate::cancel::Watch> {
        let sh = self.sh.clone();
        crate::cancel::watch(move || {
            drop(lock(&sh.st));
            sh.cv.notify_all();
        })
    }

    fn send_body(&self, id: u32, mut b: &[u8], clock: &Clock) -> io::Result<()> {
        let sh = &self.sh;
        while !b.is_empty() {
            let n = {
                let mut st = lock(&sh.st);
                loop {
                    if let Some(d) = &st.dead {
                        return Err(err(io::ErrorKind::ConnectionAborted, d.clone()));
                    }
                    let Some(s) = st.streams.get(&id) else {
                        return Err(err(io::ErrorKind::ConnectionReset, "fluxo encerrado"));
                    };
                    if s.reset.is_some() {
                        return Err(err(io::ErrorKind::ConnectionReset, "fluxo cancelado"));
                    }
                    let avail = st
                        .send_window
                        .min(s.send_window)
                        .min(st.peer_max_frame as i64);
                    if avail > 0 {
                        let n = (avail as usize).min(b.len());
                        st.send_window -= n as i64;
                        if let Some(s) = st.streams.get_mut(&id) {
                            s.send_window -= n as i64;
                        }
                        break n;
                    }
                    let wait = clock.wait()?;
                    let (g, to) = sh
                        .cv
                        .wait_timeout(st, wait)
                        .unwrap_or_else(|e| e.into_inner());
                    st = g;
                    if to.timed_out() {
                        clock.wait()?;
                    }
                }
            };
            let last = n == b.len();
            write_frame(
                sh,
                ty::DATA,
                if last { flag::END_STREAM } else { 0 },
                id,
                &b[..n],
            )?;
            b = &b[n..];
        }
        Ok(())
    }

    /// Tira o fluxo do mapa (e cancela no servidor se não terminou).
    fn forget(&self, id: u32) {
        let cancel = {
            let mut st = lock(&self.sh.st);
            let cancel = st
                .streams
                .remove(&id)
                .is_some_and(|s| !s.end && s.reset.is_none());
            st.last_used = Instant::now();
            self.sh.cv.notify_all();
            cancel && st.dead.is_none()
        };
        if cancel {
            let _ = write_frame(&self.sh, ty::RST_STREAM, 0, id, &code::CANCEL.to_be_bytes());
        }
    }
}

/// Cancela o fluxo se o pedido desistiu antes do cabeçalho.
struct StreamGuard {
    conn: H2Conn,
    id: u32,
    done: bool,
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        if !self.done {
            self.conn.forget(self.id);
        }
    }
}

/// Corpo de uma resposta HTTP/2 em fluxo.
pub struct H2Body {
    conn: H2Conn,
    id: u32,
    cur: Vec<u8>,
    pos: usize,
    clock: Clock,
    finished: bool,
}

impl Read for H2Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.cur.len() {
            let n = (self.cur.len() - self.pos).min(out.len());
            out[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        if self.finished {
            return Ok(0);
        }
        let sh = &self.conn.sh;
        let _watch = self.conn.watch();
        let (chunk, update) = {
            let mut st = lock(&sh.st);
            let t0 = Instant::now();
            loop {
                let dead = st.dead.clone();
                let Some(s) = st.streams.get_mut(&self.id) else {
                    return Err(err(io::ErrorKind::ConnectionReset, "fluxo HTTP/2 sumiu"));
                };
                if let Some(c) = s.data.pop_front() {
                    s.unacked += c.len() as u32;
                    let update = if s.unacked >= STREAM_WINDOW / 2 && !s.end {
                        std::mem::take(&mut s.unacked)
                    } else {
                        0
                    };
                    break (Some(c), update);
                }
                if s.end {
                    break (None, 0);
                }
                if let Some(c) = s.reset {
                    return Err(err(
                        io::ErrorKind::ConnectionReset,
                        format!("fluxo HTTP/2 cancelado pelo servidor (código {c})"),
                    ));
                }
                if let Some(d) = dead {
                    return Err(err(
                        io::ErrorKind::ConnectionAborted,
                        format!("conexão HTTP/2 caiu: {d}"),
                    ));
                }
                if crate::cancel::canceled() {
                    return Err(crate::cancel::error());
                }
                self.clock.remaining()?;
                let waited = t0.elapsed();
                if waited >= self.clock.stall {
                    return Err(self.clock.timeout_error());
                }
                let wait = self.clock.wait()?.min(self.clock.stall - waited);
                st = sh
                    .cv
                    .wait_timeout(st, wait)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        };
        if update > 0 {
            let _ = write_frame(sh, ty::WINDOW_UPDATE, 0, self.id, &update.to_be_bytes());
        }
        match chunk {
            Some(c) => {
                self.cur = c;
                self.pos = 0;
                self.read(out)
            }
            None => {
                self.finished = true;
                self.conn.forget(self.id);
                Ok(0)
            }
        }
    }
}

impl Drop for H2Body {
    fn drop(&mut self) {
        if !self.finished {
            self.conn.forget(self.id);
        }
    }
}

fn write_raw(sh: &Shared, bytes: &[u8]) -> io::Result<()> {
    let r = {
        let mut io = lock(&sh.io);
        io.write_all(bytes).and_then(|_| io.flush())
    };
    if let Err(e) = &r {
        let mut st = lock(&sh.st);
        if st.dead.is_none() {
            st.dead = Some(format!("escrita: {e}"));
        }
        sh.cv.notify_all();
    }
    r
}

fn write_frame(sh: &Shared, t: u8, flags: u8, id: u32, payload: &[u8]) -> io::Result<()> {
    write_raw(sh, &encode_frame(t, flags, id, payload))
}

fn die(sh: &Shared, why: String) {
    let mut st = lock(&sh.st);
    if st.dead.is_none() {
        st.dead = Some(why);
    }
    sh.cv.notify_all();
}

fn goaway(sh: &Shared, c: u32, why: &str) {
    let last = lock(&sh.st).next_id.saturating_sub(2);
    let mut p = last.to_be_bytes().to_vec();
    p.extend_from_slice(&c.to_be_bytes());
    p.extend_from_slice(why.as_bytes());
    let _ = write_frame(sh, ty::GOAWAY, 0, 0, &p);
    die(sh, why.to_string());
}

/// Thread leitora: espera bytes com `peek`, lê tudo o que houver e trata
/// os quadros.
fn reader_loop(sh: Arc<Shared>, tcp: TcpStream) {
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(1)));
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    let mut tmp = vec![0u8; 32 * 1024];
    let mut dec = hpack::Decoder::default();
    // Bloco de cabeçalhos em montagem: (fluxo, bytes, END_STREAM).
    let mut pending: Option<(u32, Vec<u8>, bool)> = None;
    loop {
        if sh.closed.load(Ordering::Relaxed) {
            die(&sh, "fechada".into());
            return;
        }
        // Esvazia o que houver (sem bloquear).
        let drained = crate::conn::drain(&mut lock(&sh.io), &mut buf, &mut tmp, DRAIN_MAX);
        let (eof, more) = match drained {
            Ok(d) => (d == Drained::Eof, d == Drained::More),
            Err(e) => {
                die(&sh, format!("leitura: {e}"));
                return;
            }
        };
        // Quadros completos.
        let mut off = 0;
        let mut touched = false;
        while let Some(r) = parse_frame(&buf[off..]) {
            match r {
                Ok((f, used)) => {
                    off += used;
                    touched = true;
                    if let Err((c, why)) = handle(&sh, f, &mut dec, &mut pending) {
                        goaway(&sh, c, &why);
                        return;
                    }
                }
                Err(e) => {
                    goaway(&sh, code::FRAME_SIZE_ERROR, &e);
                    return;
                }
            }
        }
        buf.drain(..off);
        if touched {
            let mut st = lock(&sh.st);
            st.last_recv = Instant::now();
            sh.cv.notify_all();
        }
        if eof {
            die(&sh, "o servidor fechou a conexão".into());
            return;
        }
        if more {
            // Ainda há o que ler dentro do TLS: o `peek` não veria.
            continue;
        }
        // Espera mais bytes sem segurar o fluxo.
        let mut b = [0u8; 1];
        match tcp.peek(&mut b) {
            Ok(0) => {
                // Fim do fluxo: a próxima volta lê o que o TLS tiver e acaba.
                continue;
            }
            Ok(_) => {}
            Err(e) if crate::h1::is_timeout(&e) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                die(&sh, format!("leitura: {e}"));
                return;
            }
        }
        let st = lock(&sh.st);
        if st.dead.is_some() || (st.goaway.is_some() && st.streams.is_empty()) {
            return;
        }
    }
}

type ConnErr = (u32, String);

fn handle(
    sh: &Shared,
    f: Frame,
    dec: &mut hpack::Decoder,
    pending: &mut Option<(u32, Vec<u8>, bool)>,
) -> Result<(), ConnErr> {
    let proto = |m: &str| (code::PROTOCOL_ERROR, m.to_string());
    if let Some((id, _, _)) = pending {
        if f.ty != ty::CONTINUATION || f.id != *id {
            return Err(proto("esperava CONTINUATION"));
        }
    }
    match f.ty {
        ty::DATA => {
            if f.id == 0 {
                return Err(proto("DATA no fluxo 0"));
            }
            let (a, b) = unpad(&f).map_err(|e| proto(&e))?;
            let len = f.payload.len() as u32;
            let mut conn_update = 0;
            let mut pad_update = 0;
            {
                let mut st = lock(&sh.st);
                st.conn_unacked += len;
                if st.conn_unacked >= 1024 * 1024 {
                    conn_update = std::mem::take(&mut st.conn_unacked);
                }
                if let Some(s) = st.streams.get_mut(&f.id) {
                    s.got_any = true;
                    if b > a {
                        s.data.push_back(f.payload[a..b].to_vec());
                    }
                    // O enchimento conta na janela mas ninguém o consome.
                    pad_update = len - (b - a) as u32;
                    if f.flags & flag::END_STREAM != 0 {
                        s.end = true;
                    }
                }
            }
            if conn_update > 0 {
                let _ = write_frame(sh, ty::WINDOW_UPDATE, 0, 0, &conn_update.to_be_bytes());
            }
            if pad_update > 0 {
                let _ = write_frame(sh, ty::WINDOW_UPDATE, 0, f.id, &pad_update.to_be_bytes());
            }
        }
        ty::HEADERS => {
            if f.id == 0 {
                return Err(proto("HEADERS no fluxo 0"));
            }
            let (mut a, b) = unpad(&f).map_err(|e| proto(&e))?;
            if f.flags & flag::PRIORITY != 0 {
                a += 5;
            }
            if a > b {
                return Err(proto("HEADERS curto"));
            }
            let end = f.flags & flag::END_STREAM != 0;
            let block = f.payload[a..b].to_vec();
            if f.flags & flag::END_HEADERS == 0 {
                *pending = Some((f.id, block, end));
            } else {
                headers_done(sh, f.id, &block, end, dec)?;
            }
        }
        ty::CONTINUATION => {
            let Some((id, mut block, end)) = pending.take() else {
                return Err(proto("CONTINUATION solta"));
            };
            block.extend_from_slice(&f.payload);
            if block.len() > 1024 * 1024 {
                return Err(proto("bloco de cabeçalhos grande demais"));
            }
            if f.flags & flag::END_HEADERS == 0 {
                *pending = Some((id, block, end));
            } else {
                headers_done(sh, id, &block, end, dec)?;
            }
        }
        ty::PRIORITY => {}
        ty::RST_STREAM => {
            if f.payload.len() != 4 {
                return Err((
                    code::FRAME_SIZE_ERROR,
                    "RST_STREAM com tamanho errado".into(),
                ));
            }
            let c = u32::from_be_bytes([f.payload[0], f.payload[1], f.payload[2], f.payload[3]]);
            let mut st = lock(&sh.st);
            if let Some(s) = st.streams.get_mut(&f.id) {
                if !(s.end && c == code::NO_ERROR) {
                    s.reset = Some(c);
                }
            }
        }
        ty::SETTINGS => {
            if f.flags & flag::ACK != 0 {
                return Ok(());
            }
            if f.payload.len() % 6 != 0 {
                return Err((code::FRAME_SIZE_ERROR, "SETTINGS com tamanho errado".into()));
            }
            let mut table = None;
            {
                let mut st = lock(&sh.st);
                for c in f.payload.chunks(6) {
                    let k = u16::from_be_bytes([c[0], c[1]]);
                    let v = u32::from_be_bytes([c[2], c[3], c[4], c[5]]);
                    match k {
                        0x1 => table = Some(v as usize),
                        0x3 => st.peer_max_streams = v.max(1),
                        0x4 => {
                            if v > 0x7fff_ffff {
                                return Err((
                                    code::FLOW_CONTROL_ERROR,
                                    "janela inicial inválida".into(),
                                ));
                            }
                            let delta = v as i64 - st.peer_init_window;
                            st.peer_init_window = v as i64;
                            for s in st.streams.values_mut() {
                                s.send_window += delta;
                            }
                        }
                        0x5 => {
                            if !(16_384..=16_777_215).contains(&v) {
                                return Err(proto("MAX_FRAME_SIZE inválido"));
                            }
                            st.peer_max_frame = v as usize;
                        }
                        _ => {}
                    }
                }
                st.settled = true;
                sh.cv.notify_all();
            }
            if let Some(t) = table {
                lock(&sh.enc).set_max(t);
            }
            let _ = write_frame(sh, ty::SETTINGS, flag::ACK, 0, &[]);
        }
        ty::PUSH_PROMISE => return Err(proto("PUSH_PROMISE com push desligado")),
        ty::PING => {
            if f.payload.len() != 8 {
                return Err((code::FRAME_SIZE_ERROR, "PING com tamanho errado".into()));
            }
            if f.flags & flag::ACK == 0 {
                let _ = write_frame(sh, ty::PING, flag::ACK, 0, &f.payload);
            }
        }
        ty::GOAWAY => {
            if f.payload.len() < 8 {
                return Err((code::FRAME_SIZE_ERROR, "GOAWAY curto".into()));
            }
            let last = u32::from_be_bytes([f.payload[0], f.payload[1], f.payload[2], f.payload[3]])
                & 0x7fff_ffff;
            let mut st = lock(&sh.st);
            st.goaway = Some(last);
            for (id, s) in st.streams.iter_mut() {
                if *id > last && !s.end {
                    s.reset = Some(code::REFUSED_STREAM);
                }
            }
            sh.cv.notify_all();
        }
        ty::WINDOW_UPDATE => {
            if f.payload.len() != 4 {
                return Err((
                    code::FRAME_SIZE_ERROR,
                    "WINDOW_UPDATE com tamanho errado".into(),
                ));
            }
            let inc = (u32::from_be_bytes([f.payload[0], f.payload[1], f.payload[2], f.payload[3]])
                & 0x7fff_ffff) as i64;
            let mut st = lock(&sh.st);
            if f.id == 0 {
                st.send_window += inc;
                if st.send_window > 0x7fff_ffff {
                    return Err((
                        code::FLOW_CONTROL_ERROR,
                        "janela da conexão estourou".into(),
                    ));
                }
            } else if let Some(s) = st.streams.get_mut(&f.id) {
                s.send_window += inc;
            }
            sh.cv.notify_all();
        }
        _ => {}
    }
    Ok(())
}

fn headers_done(
    sh: &Shared,
    id: u32,
    block: &[u8],
    end: bool,
    dec: &mut hpack::Decoder,
) -> Result<(), ConnErr> {
    // O bloco é decodificado mesmo se o fluxo já sumiu (a tabela dinâmica
    // é da conexão).
    let fields = dec
        .decode(block)
        .map_err(|e| (code::COMPRESSION_ERROR, e))?;
    let mut st = lock(&sh.st);
    let Some(s) = st.streams.get_mut(&id) else {
        return Ok(());
    };
    s.got_any = true;
    if s.head.is_none() && !s.end {
        let status = fields
            .iter()
            .find(|(k, _)| k == ":status")
            .and_then(|(_, v)| v.parse::<u16>().ok());
        match status {
            Some(st_code) if (100..200).contains(&st_code) => {
                // Informativa (103 Early Hints...): o cabeçalho final vem depois.
            }
            Some(st_code) => {
                s.head = Some(Head {
                    status: st_code,
                    headers: fields
                        .into_iter()
                        .filter(|(k, _)| !k.starts_with(':'))
                        .collect(),
                    http10: false,
                });
            }
            None => s.reset = Some(code::PROTOCOL_ERROR),
        }
    }
    if end {
        s.end = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let b = encode_frame(ty::HEADERS, flag::END_HEADERS, 3, b"abc");
        assert_eq!(&b[..9], &[0, 0, 3, 1, 4, 0, 0, 0, 3]);
        let (f, used) = parse_frame(&b).unwrap().unwrap();
        assert_eq!(used, 12);
        assert_eq!(
            (f.ty, f.flags, f.id, f.payload.as_slice()),
            (1, 4, 3, b"abc".as_slice())
        );
        assert!(parse_frame(&b[..10]).is_none());
        let padded = Frame {
            ty: ty::DATA,
            flags: flag::PADDED,
            id: 1,
            payload: vec![2, b'x', b'y', 0, 0],
        };
        assert_eq!(unpad(&padded).unwrap(), (1, 3));
        let preface = client_preface();
        assert!(preface.starts_with(PREFACE));
    }
}
