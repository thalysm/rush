//! Transporte: um salto HTTP (sem seguir redirecionamentos) por HTTP/2 ou
//! HTTP/1.1, com o grupo de conexões, o limite por host com prioridade,
//! prazos (total e "parado") e repetição de pedidos que falharam antes de
//! qualquer byte da resposta.
//!
//! Escolha do protocolo (como o Chrome):
//!
//! 1. há uma conexão HTTP/2 viva para a origem (ou uma que pode ser
//!    reaproveitada: mesmo IP e certificado que cobre o host) → um fluxo
//!    nela, sem limite de 6;
//! 2. uma conexão nova para a origem está sendo aberta e ainda não se sabe
//!    o protocolo → espera por ela (se vier `h2`, todos usam a mesma);
//! 3. senão, uma vaga do [`Limiter`] (6 por host, prioridade do destino) e
//!    uma conexão HTTP/1.1 ociosa do grupo (conferida: um FIN ou um
//!    `close_notify` pendente a descarta) ou uma nova. Se a nova negociar
//!    `h2` por ALPN, vira a conexão HTTP/2 da origem e a vaga é devolvida.
//!
//! Repetição: um pedido idempotente que falhou sem receber nenhum byte (a
//! conexão reaproveitada estava morta, o servidor fechou, o fluxo HTTP/2
//! foi recusado) é repetido numa conexão nova, até 2 vezes, dentro do prazo
//! total. Conta como morta a conexão reaproveitada que fica em silêncio; numa
//! nova o silêncio é do servidor, que só é lento. Um fluxo HTTP/2
//! recusado (`REFUSED_STREAM`, GOAWAY) é repetido qualquer que seja o
//! método: o servidor garante que não o processou.
//!
//! O que não muda ao tentar de novo ([`definitive`]: certificado recusado,
//! nome que não existe, porta fechada, rede inacessível) falha na primeira.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use url::Url;

use crate::cancel;
use crate::conn::{self, Dial, Dns, Io, ProxyAddr};
use crate::h1::{self, Framing, H1Body, RecvErr, H1};
use crate::h2::{H2Body, H2Conn};
use crate::proxy::ProxyConfig;

/// Conexões simultâneas por host em HTTP/1.1 (Chrome).
pub const PER_HOST: usize = 6;
/// Vagas extras por host para pedidos de prioridade alta (≥ `fetch`) quando
/// as normais estão tomadas por imagens.
const HIGH_EXTRA: usize = 2;
/// Prioridade a partir da qual um pedido pode usar as vagas extras.
const HIGH_PRIORITY: u8 = 2;
/// Prioridade de folhas de estilo e scripts: o desenho espera por eles.
const BLOCKING_PRIORITY: u8 = 4;
/// Imagens que podem começar num host que ainda entrega um desses. As outras
/// vagas só dividiriam a banda com o que segura o desenho da página.
const BESIDE_BLOCKING: usize = 2;
/// Um script que não chega nunca não segura as imagens para sempre.
const BLOCKING_WAIT: Duration = Duration::from_secs(4);
/// Um script costuma pedir outro: entre os dois, as imagens ainda esperam.
const BLOCKING_GAP: Duration = Duration::from_millis(150);
/// Conexões HTTP/1.1 ociosas guardadas.
const IDLE_PER_HOST: usize = 6;
const IDLE_TOTAL: usize = 64;
/// Quanto uma conexão ociosa vale.
const IDLE_MAX: Duration = Duration::from_secs(90);
/// Quanto uma conexão HTTP/2 sem fluxos fica aberta.
const H2_IDLE_MAX: Duration = Duration::from_secs(120);
/// Tentativas de um pedido (a primeira e até duas repetições).
const ATTEMPTS: usize = 3;
/// Quanto se espera por uma conexão nova (DNS, TCP e TLS).
const DIAL_MAX: Duration = Duration::from_secs(30);

/// Maior corpo juntado na memória (respostas gigantes). Quem recebe em
/// pedaços ([`crate::BodySink`]) decide o próprio teto: um download não tem.
pub const MAX_BODY: u64 = 32 * 1024 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------- prazos

/// Erro de "parado" (nenhum byte por [`Clock::stall`]).
#[derive(Debug)]
struct Stalled(String);

impl std::fmt::Display for Stalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Stalled {}

/// O erro é de "parado" (e não do prazo total)?
#[cfg(test)]
fn is_stall(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|i| i.is::<Stalled>())
}

/// Prazos de um pedido: o total até o cabeçalho da resposta e o de "parado"
/// (sem bytes por N s). O corpo só tem o segundo ([`Clock::body`]): um
/// arquivo que vem devagar numa rede ruim não se perde no meio.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    pub deadline: Instant,
    pub stall: Duration,
    /// O silêncio que faz desistir de uma conexão reaproveitada, que pode
    /// estar morta: o pedido vai por uma nova, e essa tem o prazo inteiro.
    pub probe: Duration,
    total: Duration,
}

impl Clock {
    pub fn new(total: Duration, stall: Duration) -> Clock {
        Clock {
            deadline: Instant::now() + total,
            stall: stall.min(total),
            probe: stall.min(total),
            total,
        }
    }

    pub fn with_probe(self, probe: Duration) -> Clock {
        Clock {
            probe: probe.min(self.stall),
            ..self
        }
    }

    /// Os do corpo: enquanto os bytes chegam, não há prazo total.
    pub fn body(self) -> Clock {
        let long = Duration::from_secs(30 * 24 * 3600);
        Clock {
            deadline: Instant::now() + long,
            total: long,
            ..self
        }
    }

    pub fn remaining(&self) -> io::Result<Duration> {
        let d = self.deadline.saturating_duration_since(Instant::now());
        if d.is_zero() {
            Err(self.deadline_error())
        } else {
            Ok(d)
        }
    }

    /// Quanto esperar numa leitura: o menor entre "parado" e o que falta.
    pub fn wait(&self) -> io::Result<Duration> {
        Ok(self.remaining()?.min(self.stall))
    }

    fn deadline_error(&self) -> io::Error {
        io::Error::new(
            io::ErrorKind::TimedOut,
            format!("tempo esgotado ({} s)", self.total.as_secs()),
        )
    }

    /// O erro de uma espera que venceu: prazo total ou "parado".
    pub fn timeout_error(&self) -> io::Error {
        if Instant::now() >= self.deadline {
            self.deadline_error()
        } else {
            io::Error::new(
                io::ErrorKind::TimedOut,
                Stalled(format!("parado: {} s sem dados", self.stall.as_secs())),
            )
        }
    }
}

/// Cabeçalho de uma resposta.
#[derive(Clone, Debug, Default)]
pub struct Head {
    pub status: u16,
    /// Nomes em minúsculas, na ordem recebida.
    pub headers: Vec<(String, String)>,
    pub http10: bool,
}

impl Head {
    /// Valores de `name` unidos por `, `.
    pub fn get(&self, name: &str) -> Option<String> {
        let v: Vec<&str> = self
            .headers
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .collect();
        (!v.is_empty()).then(|| v.join(", "))
    }
}

// ------------------------------------------------------------ limitador

#[derive(Default)]
struct Host {
    active: usize,
    /// Em uso por pedidos de prioridade baixa (imagens).
    active_low: usize,
    /// Estilos e scripts em curso, desde quando há algum e quando o último
    /// acabou.
    blocking: usize,
    blocking_since: Option<Instant>,
    blocking_end: Option<Instant>,
    /// Esperando: (prioridade, ordem de chegada).
    waiting: Vec<(u8, u64)>,
}

#[derive(Default)]
struct LimiterInner {
    hosts: Mutex<(HashMap<String, Host>, u64)>,
    cv: Condvar,
}

/// Limite de conexões HTTP/1.1 por host, com fila por prioridade.
#[derive(Clone, Default)]
pub struct Limiter {
    inner: Arc<LimiterInner>,
}

/// Vaga de conexão; devolvida ao sair de escopo.
pub struct Permit {
    inner: Arc<LimiterInner>,
    host: String,
    low: bool,
    blocking: bool,
    /// Quanto esperou pela vaga.
    pub waited: Duration,
}

impl Host {
    /// Quanto falta para as imagens deixarem de dar passagem.
    fn yielding(&self) -> Option<Duration> {
        let mut end = self.blocking_since? + BLOCKING_WAIT;
        if self.blocking == 0 {
            end = end.min(self.blocking_end? + BLOCKING_GAP);
        }
        end.checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    }
}

impl Limiter {
    /// `None`: desistiram do pedido durante a espera.
    pub fn acquire(&self, host: &str, priority: u8) -> Option<Permit> {
        let t0 = Instant::now();
        let li = &self.inner;
        let all = li.clone();
        let _watch = cancel::watch(move || {
            drop(lock(&all.hosts));
            all.cv.notify_all();
        });
        let mut g = lock(&li.hosts);
        g.1 += 1;
        let me = (priority, g.1);
        g.0.entry(host.to_string()).or_default().waiting.push(me);
        loop {
            let h = g.0.get_mut(host).expect("host registrado");
            if cancel::canceled() {
                h.waiting.retain(|w| *w != me);
                if h.active == 0 && h.waiting.is_empty() {
                    g.0.remove(host);
                }
                // Quem esperava atrás deste talvez já caiba.
                li.cv.notify_all();
                return None;
            }
            // O melhor da fila: maior prioridade, depois quem chegou antes.
            let best = h
                .waiting
                .iter()
                .copied()
                .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
            let low = priority < HIGH_PRIORITY;
            let yielding = h
                .yielding()
                .filter(|_| low && h.active_low >= BESIDE_BLOCKING);
            let room = h.active < PER_HOST
                || (priority >= HIGH_PRIORITY
                    && h.active_low > 0
                    && h.active < PER_HOST + HIGH_EXTRA);
            if best == Some(me) && room && yielding.is_none() {
                h.waiting.retain(|w| *w != me);
                h.active += 1;
                if low {
                    h.active_low += 1;
                }
                let blocking = priority == BLOCKING_PRIORITY;
                if blocking {
                    let now = Instant::now();
                    let chained =
                        h.blocking > 0 || h.blocking_end.is_some_and(|t| now - t < BLOCKING_GAP);
                    if !chained {
                        h.blocking_since = Some(now);
                    }
                    h.blocking += 1;
                }
                // Quem vem atrás talvez também caiba (vagas extras).
                li.cv.notify_all();
                return Some(Permit {
                    inner: li.clone(),
                    host: host.to_string(),
                    low,
                    blocking,
                    waited: t0.elapsed(),
                });
            }
            g = match yielding {
                Some(d) => {
                    let r = li.cv.wait_timeout(g, d);
                    r.unwrap_or_else(|e| e.into_inner()).0
                }
                None => li.cv.wait(g).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut g = lock(&self.inner.hosts);
        if let Some(h) = g.0.get_mut(&self.host) {
            h.active -= 1;
            if self.low {
                h.active_low -= 1;
            }
            if self.blocking {
                h.blocking -= 1;
                h.blocking_end = Some(Instant::now());
            }
            if h.active == 0 && h.waiting.is_empty() {
                g.0.remove(&self.host);
            }
        }
        self.inner.cv.notify_all();
    }
}

// ---------------------------------------------------------------- corpo

/// Corpo de uma resposta em fluxo, já sem `Content-Encoding`.
pub struct Body {
    inner: Option<Box<dyn Read + Send>>,
    /// A vaga HTTP/1.1 fica tomada até o corpo acabar.
    permit: Option<Permit>,
    pub bytes: u64,
}

impl Body {
    /// Lê até `buf.len()` bytes; 0 no fim.
    pub fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        let Some(r) = self.inner.as_mut() else {
            return Ok(0);
        };
        loop {
            match r.read(buf) {
                Ok(0) => {
                    self.inner = None;
                    self.permit = None;
                    return Ok(0);
                }
                Ok(n) => {
                    self.bytes += n as u64;
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    self.inner = None;
                    self.permit = None;
                    if cancel::canceled() {
                        return Err(cancel::CANCELED.into());
                    }
                    return Err(format!("corpo: {e}"));
                }
            }
        }
    }

    /// O corpo inteiro.
    pub fn read_all(&mut self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = self.read_chunk(&mut buf)?;
            if n == 0 {
                return Ok(out);
            }
            if self.bytes > MAX_BODY {
                self.inner = None;
                self.permit = None;
                return Err(format!("corpo maior que {} MB", MAX_BODY >> 20));
            }
            out.extend_from_slice(&buf[..n]);
        }
    }
}

/// Compressões uma sobre a outra que se aceita desfazer.
const MAX_CODINGS: usize = 4;

/// Desfaz o `Content-Encoding`, da última compressão para a primeira.
/// Devolve se decodificou (uma desconhecida deixa o corpo como veio).
fn decoded(mut raw: Box<dyn Read + Send>, encoding: &str) -> (Box<dyn Read + Send>, bool) {
    let list = encoding.to_ascii_lowercase();
    let list: Vec<&str> = list
        .split(',')
        .map(str::trim)
        .filter(|c| !matches!(*c, "" | "identity"))
        .collect();
    let known = |c: &&str| matches!(*c, "gzip" | "x-gzip" | "br" | "deflate");
    if list.is_empty() || list.len() > MAX_CODINGS || !list.iter().all(known) {
        return (raw, false);
    }
    for c in list.into_iter().rev() {
        raw = decoder(raw, c);
    }
    (raw, true)
}

/// Envolve o corpo no decodificador de uma compressão (gzip, br, deflate
/// zlib ou cru).
fn decoder(raw: Box<dyn Read + Send>, coding: &str) -> Box<dyn Read + Send> {
    let raw = Shared(Arc::new(Mutex::new(raw)));
    let rest = raw.clone();
    let dec: Box<dyn Read + Send> = match coding {
        "br" => Box::new(brotli_decompressor::Decompressor::new(raw, 64 * 1024)),
        "deflate" => Box::new(Inflate::new(Box::new(raw))),
        _ => Box::new(flate2::read::GzDecoder::new(raw)),
    };
    let rest = Some(rest);
    Box::new(ToEnd { dec, rest })
}

/// O corpo cru, também na mão de quem o decodifica.
#[derive(Clone)]
struct Shared(Arc<Mutex<Box<dyn Read + Send>>>);

impl Read for Shared {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        lock(&self.0).read(buf)
    }
}

/// Lê o corpo cru até o fim depois que a compressão acabou: numa resposta em
/// blocos ainda falta o bloco vazio, e sem ele a conexão não volta ao grupo.
struct ToEnd {
    dec: Box<dyn Read + Send>,
    rest: Option<Shared>,
}

/// O que se aceita ler depois do fim da compressão.
const TRAILING_MAX: usize = 64 * 1024;

impl Read for ToEnd {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.dec.read(buf)?;
        if n == 0 && !buf.is_empty() {
            if let Some(mut raw) = self.rest.take() {
                let (mut tmp, mut got) = ([0; 1024], 0);
                while let Ok(n @ 1..) = raw.read(&mut tmp) {
                    got += n;
                    if got > TRAILING_MAX {
                        break;
                    }
                }
            }
        }
        Ok(n)
    }
}

/// `Content-Encoding: deflate`: o padrão manda zlib (RFC 1950), mas há
/// servidores que mandam deflate cru (RFC 1951); os navegadores aceitam os
/// dois. Olha o primeiro byte: zlib começa com `x?8` (CM = 8).
struct Inflate {
    inner: Option<Box<dyn Read + Send>>,
    dec: Option<Box<dyn Read + Send>>,
}

impl Inflate {
    fn new(inner: Box<dyn Read + Send>) -> Inflate {
        Inflate {
            inner: Some(inner),
            dec: None,
        }
    }
}

/// Um leitor que devolve primeiro alguns bytes já lidos.
struct Prefixed {
    head: Vec<u8>,
    pos: usize,
    rest: Box<dyn Read + Send>,
}

impl Read for Prefixed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.head.len() {
            let n = (self.head.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.head[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        self.rest.read(buf)
    }
}

impl Read for Inflate {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.dec.is_none() {
            let Some(mut inner) = self.inner.take() else {
                return Ok(0);
            };
            let mut first = [0u8; 2];
            let mut got = 0;
            while got < 2 {
                let n = inner.read(&mut first[got..])?;
                if n == 0 {
                    break;
                }
                got += n;
            }
            if got == 0 {
                return Ok(0);
            }
            let zlib = got == 2
                && first[0] & 0x0f == 8
                && (u16::from(first[0]) << 8 | u16::from(first[1])) % 31 == 0;
            let src = Prefixed {
                head: first[..got].to_vec(),
                pos: 0,
                rest: inner,
            };
            self.dec = Some(if zlib {
                Box::new(flate2::read::ZlibDecoder::new(src))
            } else {
                Box::new(flate2::read::DeflateDecoder::new(src))
            });
        }
        self.dec.as_mut().map_or(Ok(0), |d| d.read(buf))
    }
}

// ------------------------------------------------------------- salto

/// Um salto a enviar.
pub struct Hop<'a> {
    pub method: &'a str,
    pub url: &'a Url,
    /// Tudo o que vai no fio, menos `Host`/`Content-Length`.
    pub headers: &'a [(String, String)],
    pub body: Option<&'a [u8]>,
    /// Prioridade do destino (5 documento ... 0 imagem).
    pub priority: u8,
    pub clock: Clock,
}

/// Resposta crua de um salto.
pub struct Raw {
    pub status: u16,
    pub status_text: String,
    /// Nomes em minúsculas.
    pub headers: Vec<(String, String)>,
    pub body: Body,
    /// Quando o pedido saiu e o cabeçalho chegou (ms Unix).
    pub request_time: i64,
    pub response_time: i64,
    /// `h2` ou `h1`.
    pub proto: &'static str,
    /// Conexão reaproveitada.
    pub reused: bool,
    /// Espera pela vaga de conexão.
    pub waited: Duration,
    /// Repetições feitas.
    pub retries: u32,
}

/// Falha de uma tentativa.
struct Fail {
    msg: String,
    /// Nada da resposta chegou.
    nothing: bool,
    /// O servidor garante que não processou (HTTP/2 recusado).
    unprocessed: bool,
    /// `HTTP_1_1_REQUIRED`: repetir em HTTP/1.1.
    want_h1: bool,
}

/// Abrir a conexão falhou por um motivo que uma segunda tentativa, no mesmo
/// segundo, só repetiria? Insistir triplica a espera e pode trocar o aviso
/// certo (certificado) por "demorou demais". O que é passageiro (conexão
/// caída no meio, DNS que pediu para tentar de novo) continua repetível.
fn definitive(e: &io::Error) -> bool {
    // Rede ou servidor inacessível (o `ErrorKind` disso é de depois do 1.80).
    let unreachable: &[i32] = if cfg!(windows) {
        &[10050, 10051, 10065]
    } else {
        &[100, 101, 113]
    };
    let msg = e.to_string();
    crate::certs::is_cert_error(&msg)
        || matches!(
            e.kind(),
            io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
        )
        || e.raw_os_error().is_some_and(|c| unreachable.contains(&c))
        // `getaddrinfo` não tem `ErrorKind`: "host desconhecido" e "sem
        // endereços" do Windows (11002 é "tente de novo") e do Unix.
        || (msg.starts_with("DNS: ")
            && ["os error 11001", "os error 11004", "not known", "No address"]
                .iter()
                .any(|k| msg.contains(k)))
}

impl Fail {
    /// Não deu para abrir a conexão: nada foi enviado.
    fn dial(e: io::Error) -> Fail {
        // Uma conexão que não se abriu em [`DIAL_MAX`] também não se abre logo
        // depois (o sistema já insistiu).
        let nothing = !definitive(&e) && e.kind() != io::ErrorKind::TimedOut;
        Fail::io(e, nothing)
    }

    fn from_recv(e: RecvErr) -> Fail {
        let unprocessed = e.nothing
            && matches!(
                e.err.kind(),
                io::ErrorKind::ConnectionAborted | io::ErrorKind::Unsupported
            );
        Fail {
            want_h1: e.err.kind() == io::ErrorKind::Unsupported,
            msg: e.err.to_string(),
            nothing: e.nothing,
            unprocessed,
        }
    }

    fn io(e: io::Error, nothing: bool) -> Fail {
        Fail {
            msg: e.to_string(),
            nothing,
            unprocessed: false,
            want_h1: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Proto {
    H1,
    H2,
}

#[derive(Default)]
struct PoolState {
    idle: HashMap<String, Vec<H1>>,
    h2: HashMap<String, H2Conn>,
    proto: HashMap<String, Proto>,
    /// Origens com uma conexão nova em curso, de protocolo ainda desconhecido.
    connecting: HashSet<String>,
}

#[derive(Default)]
struct Pool {
    st: Mutex<PoolState>,
    cv: Condvar,
}

impl Pool {
    fn put(&self, key: &str, c: H1) {
        let mut p = lock(&self.st);
        let total: usize = p.idle.values().map(Vec::len).sum();
        if total >= IDLE_TOTAL {
            // Tira a ociosa mais antiga de todas.
            let oldest = p
                .idle
                .iter()
                .filter_map(|(k, v)| v.first().map(|c| (k.clone(), c.idle_since)))
                .min_by_key(|x| x.1)
                .map(|x| x.0);
            if let Some(k) = oldest {
                if let Some(v) = p.idle.get_mut(&k) {
                    v.remove(0);
                }
            }
        }
        let v = p.idle.entry(key.to_string()).or_default();
        if v.len() >= IDLE_PER_HOST {
            v.remove(0);
        }
        v.push(c);
    }

    /// A conexão ociosa mais recente que ainda está viva.
    fn take(&self, key: &str) -> Option<H1> {
        loop {
            let c = {
                let mut p = lock(&self.st);
                let v = p.idle.get_mut(key)?;
                v.retain(|c| c.idle_since.elapsed() < IDLE_MAX);
                v.pop()?
            };
            if c.alive() {
                return Some(c);
            }
        }
    }
}

/// O transporte: DNS, conexões, grupo, protocolo e repetições.
pub struct Transport {
    dns: Dns,
    pub limiter: Limiter,
    pool: Arc<Pool>,
    pub proxy: ProxyConfig,
    /// Login de cada proxy (`host:porta`), só na memória.
    pub proxy_logins: Mutex<HashMap<String, String>>,
    /// Oferecer `h2` no ALPN.
    pub http2: bool,
    /// HTTP/2 sem TLS por conhecimento prévio (testes).
    pub h2c: bool,
    pub log: bool,
}

fn idempotent(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "OPTIONS" | "PUT" | "DELETE")
}

impl Transport {
    pub fn new(proxy: ProxyConfig, log: bool) -> Transport {
        Transport {
            dns: Dns::default(),
            limiter: Limiter::default(),
            pool: Arc::new(Pool::default()),
            proxy,
            proxy_logins: Mutex::new(HashMap::new()),
            http2: std::env::var_os("RUSH_HTTP2").map_or(true, |v| v != "0"),
            h2c: false,
            log,
        }
    }

    /// Troca o servidor de DNS sobre HTTPS (`None`: o DNS do sistema).
    pub fn set_doh(&self, conf: Option<crate::Doh>) {
        self.dns.set_doh(conf, &self.proxy, self.log);
    }

    /// Envia um salto, repetindo numa conexão nova o que falhou sem
    /// resposta (ver o comentário do módulo).
    pub fn send(&self, hop: &Hop) -> Result<Raw, String> {
        let idempotent = idempotent(hop.method);
        let mut fresh = false;
        let mut force_h1 = false;
        let mut retries = 0;
        loop {
            match self.attempt(hop, fresh, force_h1) {
                Ok(mut raw) => {
                    raw.retries = retries;
                    return Ok(raw);
                }
                Err(_) if cancel::canceled() => return Err(cancel::CANCELED.into()),
                Err(f) => {
                    let again = (f.nothing && idempotent) || f.unprocessed || f.want_h1;
                    if !again || retries as usize + 1 >= ATTEMPTS || hop.clock.remaining().is_err()
                    {
                        return Err(f.msg);
                    }
                    retries += 1;
                    fresh = true;
                    force_h1 |= f.want_h1;
                    if self.log {
                        eprintln!("[rede] repetindo ({}): {}  {}", retries, f.msg, hop.url);
                    }
                }
            }
        }
    }

    /// Abre a conexão de `url` antes do primeiro pedido, se ainda não há uma.
    pub fn preconnect(&self, url: &Url, clock: Clock) {
        if url.scheme() != "https" || !self.http2 {
            return;
        }
        let Some(host) = url.host_str() else { return };
        let proxy = self.proxy_for(url);
        let key = Self::key_of(url, proxy.as_ref());
        if self.h2_for(&key, url, proxy.is_some()).is_some() {
            return;
        }
        {
            let mut p = lock(&self.pool.st);
            let ready = p.idle.get(&key).is_some_and(|v| !v.is_empty());
            // Quem chegar enquanto isso espera por esta conexão.
            if ready || !p.connecting.insert(key.clone()) {
                return;
            }
        }
        let hop = Hop {
            method: "GET",
            url,
            headers: &[],
            body: None,
            priority: 4,
            clock,
        };
        let r = self.dial(url, host, proxy.as_ref(), true, &hop);
        if let Ok(Dialed::H1(c)) = r {
            self.pool.put(&key, c);
        }
        lock(&self.pool.st).connecting.remove(&key);
        self.pool.cv.notify_all();
    }

    pub fn proxy_for(&self, url: &Url) -> Option<ProxyAddr> {
        let mut p = self.proxy.for_url(url)?;
        p.auth = lock(&self.proxy_logins).get(&p.name()).cloned();
        Some(p)
    }

    fn key_of(url: &Url, proxy: Option<&ProxyAddr>) -> String {
        let mut k = format!(
            "{}://{}:{}",
            url.scheme(),
            url.host_str().unwrap_or(""),
            url.port_or_known_default().unwrap_or(0)
        );
        if let Some(p) = proxy {
            k.push_str(&format!(" via {}:{}", p.host, p.port));
        }
        k
    }

    /// Conexão HTTP/2 para `key` (ou outra que pode ser reaproveitada:
    /// mesmo IP e certificado que cobre o host, sem proxy).
    fn h2_for(&self, key: &str, url: &Url, proxied: bool) -> Option<H2Conn> {
        let mut p = lock(&self.pool.st);
        p.h2.retain(|_, c| {
            let keep = c.usable() && !c.idle_for(H2_IDLE_MAX);
            if !keep && c.active_streams() == 0 {
                c.close();
            }
            keep
        });
        if let Some(c) = p.h2.get(key) {
            return Some(c.clone());
        }
        if proxied || url.scheme() != "https" {
            return None;
        }
        let host = url.host_str()?;
        let ips = self.dns.cached(host)?;
        let port = url.port_or_known_default()?;
        let suffix = format!(":{port}");
        let found =
            p.h2.iter()
                .find(|(k, c)| {
                    k.starts_with("https://")
                        && k.ends_with(&suffix)
                        && c.peer.is_some_and(|ip| ips.contains(&ip))
                        && conn::cert_covers(&c.names, host)
                })
                .map(|(_, c)| c.clone())?;
        if self.log {
            eprintln!("[rede] HTTP/2 reaproveitado para {host} (mesmo IP e certificado)");
        }
        p.h2.insert(key.to_string(), found.clone());
        p.proto.insert(key.to_string(), Proto::H2);
        Some(found)
    }

    fn attempt(&self, hop: &Hop, fresh: bool, force_h1: bool) -> Result<Raw, Fail> {
        let url = hop.url;
        let https = url.scheme() == "https";
        let proxy = self.proxy_for(url);
        let key = Self::key_of(url, proxy.as_ref());
        let host = url.host_str().unwrap_or("").to_string();
        let use_h2 =
            !force_h1 && ((self.http2 && https) || (self.h2c && !https && proxy.is_none()));
        let request_time = crate::date::now_ms();
        if use_h2 {
            // 1 e 2: sessão viva ou uma conexão nova em curso.
            loop {
                if let Some(c) = self.h2_for(&key, url, proxy.is_some()) {
                    return self.via_h2(&c, hop, request_time, true, Duration::ZERO);
                }
                let mut p = lock(&self.pool.st);
                let waiting = p.connecting.contains(&key) && p.proto.get(&key) != Some(&Proto::H1);
                if !waiting || cancel::canceled() {
                    break;
                }
                let wait = hop
                    .clock
                    .remaining()
                    .map_err(|e| Fail::io(e, true))?
                    .min(Duration::from_millis(200));
                p = self
                    .pool
                    .cv
                    .wait_timeout(p, wait)
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
                drop(p);
            }
        }
        // 3: vaga HTTP/1.1.
        let limiter_host = format!("{host}:{}", url.port_or_known_default().unwrap_or(0));
        let permit = self
            .limiter
            .acquire(&limiter_host, hop.priority)
            .ok_or_else(|| Fail::io(cancel::error(), false))?;
        let waited = permit.waited;
        if use_h2 {
            if let Some(c) = self.h2_for(&key, url, proxy.is_some()) {
                drop(permit);
                return self.via_h2(&c, hop, request_time, true, waited);
            }
        }
        let pooled = if fresh { None } else { self.pool.take(&key) };
        let reused = pooled.is_some();
        let conn = match pooled {
            Some(c) => c,
            None => {
                let unknown = use_h2 && !lock(&self.pool.st).proto.contains_key(&key);
                if unknown {
                    lock(&self.pool.st).connecting.insert(key.clone());
                }
                let r = self.dial(url, &host, proxy.as_ref(), use_h2, hop);
                if unknown {
                    lock(&self.pool.st).connecting.remove(&key);
                    self.pool.cv.notify_all();
                }
                match r? {
                    Dialed::H1(c) => c,
                    Dialed::H2(c) => {
                        drop(permit);
                        return self.via_h2(&c, hop, request_time, false, waited);
                    }
                }
            }
        };
        // HTTP/1.1.
        let mut conn = conn;
        let target = match (&proxy, https) {
            (Some(_), false) => url.as_str().split('#').next().unwrap_or("").to_string(),
            _ => path_of(url),
        };
        // Sem TLS o proxy lê o pedido: o login dele vai junto. Num túnel, já
        // foi no `CONNECT`.
        let mut with_login = None;
        if let (Some(a), false) = (proxy.as_ref().and_then(|p| p.auth.clone()), https) {
            let mut h = hop.headers.to_vec();
            h.push(("proxy-authorization".into(), a));
            with_login = Some(h);
        }
        if let Err(e) = conn.send_request(
            hop.method,
            &target,
            &authority(url),
            with_login.as_deref().unwrap_or(hop.headers),
            hop.body,
            &hop.clock,
        ) {
            return Err(Fail::io(e, true));
        }
        // Numa conexão nova, silêncio é um servidor lento: repetir o pedido
        // só o atrasaria mais.
        let mut clock = hop.clock;
        if reused && idempotent(hop.method) {
            clock.stall = clock.probe;
        }
        let (head, framing) = conn.read_head(&clock, hop.method).map_err(|mut e| {
            e.nothing &= reused || e.err.kind() != io::ErrorKind::TimedOut;
            Fail::from_recv(e)
        })?;
        let keep = h1::keep_alive(&head, framing);
        let pool = self.pool.clone();
        let k = key.clone();
        let body = H1Body::new(
            conn,
            framing,
            keep,
            hop.clock.body(),
            Box::new(move |c| pool.put(&k, c)),
        );
        let empty = framing == Framing::Empty;
        Ok(self.finish(
            head,
            Box::new(body),
            if empty { None } else { Some(permit) },
            request_time,
            "h1",
            reused,
            waited,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        head: Head,
        raw: Box<dyn Read + Send>,
        permit: Option<Permit>,
        request_time: i64,
        proto: &'static str,
        reused: bool,
        waited: Duration,
    ) -> Raw {
        let mut headers = head.headers;
        let enc = headers
            .iter()
            .filter(|(k, _)| k == "content-encoding")
            .map(|(_, v)| v.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let (inner, did) = decoded(raw, &enc);
        if did {
            headers.retain(|(k, _)| k != "content-encoding" && k != "content-length");
        }
        Raw {
            status: head.status,
            // A frase padrão, igual em HTTP/1.1 e HTTP/2 (que não tem frase),
            // como sempre foi no Rush.
            status_text: rush_engine::status_text(head.status).to_string(),
            headers,
            body: Body {
                inner: Some(inner),
                permit,
                bytes: 0,
            },
            request_time,
            response_time: crate::date::now_ms(),
            proto,
            reused,
            waited,
            retries: 0,
        }
    }

    fn via_h2(
        &self,
        c: &H2Conn,
        hop: &Hop,
        request_time: i64,
        reused: bool,
        waited: Duration,
    ) -> Result<Raw, Fail> {
        let url = hop.url;
        let mut headers = hop.headers.to_vec();
        if !headers.iter().any(|(k, _)| k == "priority") {
            // Urgência da RFC 9218 (0 = mais urgente); imagens são incrementais.
            let u = 5u8.saturating_sub(hop.priority).min(7);
            let v = if hop.priority == 0 {
                format!("u={u}, i")
            } else {
                format!("u={u}")
            };
            headers.push(("priority".into(), v));
        }
        let mut clock = hop.clock;
        if !(reused && idempotent(hop.method)) {
            clock.probe = clock.stall;
        }
        let (head, body): (Head, H2Body) = c
            .request(
                hop.method,
                url.scheme(),
                &authority(url),
                &path_of(url),
                &headers,
                hop.body,
                &clock,
            )
            .map_err(Fail::from_recv)?;
        Ok(self.finish(
            head,
            Box::new(body),
            None,
            request_time,
            "h2",
            reused,
            waited,
        ))
    }

    fn dial(
        &self,
        url: &Url,
        host: &str,
        proxy: Option<&ProxyAddr>,
        offer_h2: bool,
        hop: &Hop,
    ) -> Result<Dialed, Fail> {
        let https = url.scheme() == "https";
        let port = url.port_or_known_default().unwrap_or(0);
        // Resolve antes: outra conexão HTTP/2 talvez sirva (mesmo IP).
        if proxy.is_none() && offer_h2 && https {
            let until = hop.clock.deadline.min(Instant::now() + DIAL_MAX);
            let _ = self.dns.lookup(host, until);
            let key = Self::key_of(url, None);
            if let Some(c) = self.h2_for(&key, url, false) {
                return Ok(Dialed::H2(c));
            }
        }
        let conn = conn::dial(
            &Dial {
                https,
                host,
                port,
                offer_h2: offer_h2 && https,
                proxy,
                deadline: hop.clock.deadline.min(Instant::now() + DIAL_MAX),
            },
            &self.dns,
        )
        .map_err(Fail::dial)?;
        let key = Self::key_of(url, proxy);
        let h2 = conn.h2 || (self.h2c && offer_h2 && !https);
        if self.log {
            let [dns, tcp, tls] = conn.phases.map(|d| d.as_millis());
            eprintln!(
                "[rede] conexão {key}: {} em {} ms (DNS {dns}, TCP {tcp}, TLS {tls}; {})",
                if h2 { "h2" } else { "http/1.1" },
                conn.took.as_millis(),
                conn.peer.map(|ip| ip.to_string()).unwrap_or_default()
            );
        }
        if !h2 {
            if offer_h2 {
                lock(&self.pool.st).proto.insert(key, Proto::H1);
            }
            return Ok(Dialed::H1(H1::new(conn.io)));
        }
        let io: Io = conn.io;
        let c = H2Conn::start(io, conn.peer, conn.names).map_err(|e| Fail::io(e, true))?;
        {
            let mut p = lock(&self.pool.st);
            p.proto.insert(key.clone(), Proto::H2);
            if let Some(old) = p.h2.insert(key, c.clone()) {
                if old.active_streams() == 0 {
                    old.close();
                }
            }
        }
        self.pool.cv.notify_all();
        Ok(Dialed::H2(c))
    }

    /// Conexão HTTP/1.1 nova só para quem a pede (WebSocket): sem grupo e
    /// sem `h2` no ALPN.
    pub fn dial_h1(&self, url: &Url, deadline: Instant) -> io::Result<H1> {
        let https = matches!(url.scheme(), "https" | "wss");
        let host = url.host_str().unwrap_or("");
        let port = url
            .port_or_known_default()
            .unwrap_or(if https { 443 } else { 80 });
        let http_url = Url::parse(&format!(
            "{}://{}:{}/",
            if https { "https" } else { "http" },
            host,
            port
        ))
        .map_err(|e| io::Error::other(e.to_string()))?;
        let proxy = self.proxy_for(&http_url);
        let c = conn::dial(
            &Dial {
                https,
                host,
                port,
                offer_h2: false,
                // HTTP puro por proxy precisaria de túnel também; só TLS usa.
                proxy: proxy.as_ref().filter(|_| https),
                deadline,
            },
            &self.dns,
        )?;
        Ok(H1::new(c.io))
    }
}

enum Dialed {
    H1(H1),
    H2(H2Conn),
}

/// `host[:porta]` como vai em `Host`/`:authority`.
pub fn authority(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    match url.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    }
}

/// Caminho + consulta.
pub fn path_of(url: &Url) -> String {
    let mut p = url.path().to_string();
    if p.is_empty() {
        p.push('/');
    }
    if let Some(q) = url.query() {
        p.push('?');
        p.push_str(q);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn body_of(data: Vec<u8>, enc: &str) -> Vec<u8> {
        let (mut r, _) = decoded(Box::new(io::Cursor::new(data)), enc);
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        out
    }

    #[test]
    fn stacked_encodings_are_all_undone() {
        let gz = |data: &[u8]| {
            let mut out = Vec::new();
            let level = flate2::Compression::fast();
            flate2::read::GzEncoder::new(data, level)
                .read_to_end(&mut out)
                .unwrap();
            out
        };
        let (one, two) = (gz(b"oi"), gz(&gz(b"oi")));
        assert_eq!(body_of(one.clone(), "GZIP"), b"oi");
        assert_eq!(body_of(two.clone(), "gzip, gzip"), b"oi");
        assert_eq!(body_of(two.clone(), "identity, x-gzip,gzip"), b"oi");
        assert_eq!(body_of(two, "gzip"), one);
        assert_eq!(body_of(one.clone(), "nova, gzip"), one);
        assert_eq!(body_of(one.clone(), "gzip,gzip,gzip,gzip,gzip"), one);
    }

    #[test]
    fn only_bodies_kept_in_memory_have_a_limit() {
        let body = || Body {
            inner: Some(Box::new(io::repeat(7).take(MAX_BODY + 10))),
            permit: None,
            bytes: 0,
        };
        assert!(body().read_all().is_err());
        let (mut b, mut buf) = (body(), vec![0u8; 1 << 20]);
        while b.read_chunk(&mut buf).unwrap() > 0 {}
        assert_eq!(b.bytes, MAX_BODY + 10);
    }

    #[test]
    fn only_passing_failures_are_worth_another_try() {
        let e = |k, m: &str| io::Error::new(k, m.to_string());
        use io::ErrorKind::*;
        for err in [
            e(Other, "TLS: certificado inválido: raiz não confiável"),
            e(ConnectionRefused, "recusou (os error 10061)"),
            e(
                Other,
                "DNS: x.invalid: Este host não é conhecido. (os error 11001)",
            ),
            e(NotFound, "DNS: x.test sem endereços"),
        ] {
            assert!(definitive(&err) && !Fail::dial(err).nothing);
        }
        for err in [
            e(ConnectionReset, "TLS: caiu (os error 10054)"),
            e(Other, "DNS: x.test: falha temporária (os error 11002)"),
            e(UnexpectedEof, "TLS: fechou"),
        ] {
            assert!(Fail::dial(err).nothing);
        }
    }

    #[test]
    fn decodes_gzip_deflate_br() {
        use std::io::Write;
        let text = b"rush rush rush rush rush";
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(text).unwrap();
        assert_eq!(body_of(z.finish().unwrap(), "deflate"), text);
        let mut d = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        d.write_all(text).unwrap();
        assert_eq!(body_of(d.finish().unwrap(), "deflate"), text);
        let mut g = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        g.write_all(text).unwrap();
        assert_eq!(body_of(g.finish().unwrap(), "gzip"), text);
        // br: um meta-bloco "não comprimido" (RFC 7932): WBITS=16, ISLAST=0,
        // MNIBBLES=4, MLEN-1, ISUNCOMPRESSED=1; depois o bloco final vazio.
        let br = brotli_stored(b"oi");
        assert_eq!(body_of(br, "br"), b"oi");
        assert_eq!(body_of(b"plano".to_vec(), "identity"), b"plano");
    }

    fn brotli_stored(data: &[u8]) -> Vec<u8> {
        // Bits do fluxo, do menos para o mais significativo.
        let mut bits: Vec<u8> = Vec::new();
        let mut push = |v: u32, n: u32| {
            for i in 0..n {
                bits.push(((v >> i) & 1) as u8);
            }
        };
        push(0, 1); // WBITS = 16
        push(0, 1); // ISLAST = 0
        push(0, 2); // MNIBBLES = 4
        push((data.len() - 1) as u32, 16); // MLEN - 1
        push(1, 1); // ISUNCOMPRESSED
        let mut out = Vec::new();
        let mut cur = 0u8;
        for (i, b) in bits.iter().enumerate() {
            cur |= b << (i % 8);
            if i % 8 == 7 {
                out.push(cur);
                cur = 0;
            }
        }
        if bits.len() % 8 != 0 {
            out.push(cur);
        }
        out.extend_from_slice(data);
        out.push(0b11); // ISLAST = 1, ISLASTEMPTY = 1
        out
    }

    #[test]
    fn limiter_caps_per_host_and_prefers_priority() {
        let lim = Limiter::default();
        let peak = Arc::new(AtomicUsize::new(0));
        let cur = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..20 {
                let (lim, peak, cur) = (lim.clone(), peak.clone(), cur.clone());
                s.spawn(move || {
                    let _p = lim.acquire("h:443", 0).unwrap();
                    let n = cur.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(n, Ordering::SeqCst);
                    // Segura a vaga até todas encherem: em máquina ocupada as
                    // threads não se cruzam sozinhas.
                    let start = Instant::now();
                    while peak.load(Ordering::SeqCst) < PER_HOST
                        && start.elapsed() < Duration::from_secs(10)
                    {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                    cur.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(peak.load(Ordering::SeqCst), PER_HOST);
        // Com as 6 vagas tomadas por imagens, um script entra numa extra.
        let held: Vec<_> = (0..PER_HOST)
            .map(|_| lim.acquire("i:443", 0).unwrap())
            .collect();
        let p = lim.acquire("i:443", 4).unwrap();
        assert!(p.waited < Duration::from_millis(50));
        drop(p);
        drop(held);
        assert!(lim.inner.hosts.lock().unwrap().0.is_empty());
    }

    #[test]
    fn images_make_way_for_a_script_but_not_forever() {
        let lim = Limiter::default();
        let script = lim.acquire("h:80", BLOCKING_PRIORITY).unwrap();
        let held: Vec<_> = (0..BESIDE_BLOCKING)
            .map(|_| lim.acquire("h:80", 0).unwrap())
            .collect();
        assert!(held.iter().all(|p| p.waited < BLOCKING_WAIT / 4));
        // A terceira imagem espera o script; um `fetch` não.
        let third = std::thread::spawn({
            let lim = lim.clone();
            move || lim.acquire("h:80", 0).unwrap().waited
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(!third.is_finished());
        assert!(lim.acquire("h:80", HIGH_PRIORITY).unwrap().waited < BLOCKING_WAIT / 4);
        // Nem no intervalo até o script que este pede.
        drop(script);
        let script = lim.acquire("h:80", BLOCKING_PRIORITY).unwrap();
        std::thread::sleep(BLOCKING_GAP * 2);
        assert!(!third.is_finished());
        drop(script);
        let waited = third.join().unwrap();
        assert!(waited >= Duration::from_millis(50) && waited < BLOCKING_WAIT);
        // Um script preso: as imagens seguem depois do prazo.
        let _stuck = lim.acquire("h:80", BLOCKING_PRIORITY).unwrap();
        assert!(lim.acquire("h:80", 0).unwrap().waited > BLOCKING_WAIT / 2);
    }

    #[test]
    fn clock_distinguishes_stall_and_deadline() {
        let c = Clock::new(Duration::from_secs(10), Duration::from_secs(2));
        assert!(is_stall(&c.timeout_error()));
        let c = Clock::new(Duration::from_millis(1), Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(5));
        assert!(!is_stall(&c.timeout_error()));
        assert!(c.wait().is_err());
    }
}
