//! O arquivo de um `<audio>`/`<video>` baixado aos poucos: quem toca diz
//! que bytes quer ([`NetFile::want`]) e lê os que já chegaram; aqui se
//! decide o que pedir ao servidor.
//!
//! Com faixas (`Range`), a conexão vai aonde falta e fecha quando já há
//! bastante à frente. Sem elas, o arquivo vem em sequência: um ponto à
//! frente espera a passagem por ele, um que já foi descartado recomeça do
//! início, e com o bastante guardado a conexão fica em espera.
//!
//! A memória tem teto por arquivo e no processo: o que ficou longe de onde
//! se está tocando sai primeiro.

use std::collections::BTreeMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use rush_engine::{origin_of, BodySink, Request, ResourceLoader, Response};

const BLOCK: u64 = 64 << 10;
/// Um pedido novo não compensa para pular menos que isto.
const NEAR: u64 = 1 << 20;
/// O que se guarda atrás do ponto em que se está.
const BEHIND: u64 = 8 << 20;
/// Tetos por arquivo: com faixas, sem elas, e com a memória do processo
/// apertada.
const CAP_RANGED: u64 = 64 << 20;
const CAP_WHOLE: u64 = 128 << 20;
const CAP_TIGHT: u64 = 16 << 20;
/// Sem faixas, um arquivo até este tamanho vem inteiro de uma vez.
const SMALL: u64 = 16 << 20;
/// Mídia guardada no processo a partir da qual vale [`CAP_TIGHT`].
const TIGHT: usize = 256 << 20;
/// Sem nenhum byte por este tempo, avisa a página (`stalled`) e, depois,
/// tenta outra conexão.
const STALLED: Duration = Duration::from_secs(3);
const DEAD: Duration = Duration::from_secs(20);
/// Conexão em espera (sem faixas) antes de desistir dela.
const IDLE: Duration = Duration::from_secs(15);
/// Falhas seguidas sem receber nada.
const TRIES: u32 = 4;
/// Pedidos abandonados que ainda não perceberam.
const MAX_LANES: usize = 4;

/// Blocos guardados por todos os arquivos do processo.
static STORED: AtomicUsize = AtomicUsize::new(0);

/// Por que a carga acabou mal (`MediaError.code`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fail {
    Network = 2,
    Decode = 3,
    /// Endereço que não abre ou formato que não se toca.
    Source = 4,
}

/// Bytes que alguém quer: a partir de `pos`, `need` já e `ahead` com calma.
#[derive(Clone, Copy, Debug, Default)]
struct Want {
    pos: u64,
    need: u64,
    ahead: u64,
}

/// O pedido em andamento.
struct Lane {
    gen: u64,
    /// Próximo byte que chega (`None`: falta a resposta).
    at: Option<u64>,
    last: Instant,
    /// Parado de propósito, com o bastante guardado.
    idle: bool,
    /// Bytes recebidos e desde quando, para a velocidade.
    bytes: u64,
    since: Instant,
}

/// De onde o arquivo veio: as faixas seguintes têm de ser do mesmo.
struct Pin {
    origin: Option<String>,
    etag: Option<String>,
    modified: Option<String>,
}

impl Pin {
    /// `new` é outro arquivo? Máquinas diferentes de um mesmo serviço dão
    /// `ETag`s diferentes ao mesmo arquivo: a data igual basta.
    fn moved(&self, new: &Pin) -> bool {
        let differ = |a: &Option<String>, b| a.is_some() && Option::is_some(b) && a != b;
        let same = |a: &Option<String>, b| a.is_some() && a == b;
        let known = same(&self.etag, &new.etag) || same(&self.modified, &new.modified);
        let other = differ(&self.etag, &new.etag) || differ(&self.modified, &new.modified);
        self.origin != new.origin || (other && !known)
    }
}

#[derive(Default)]
struct St {
    blocks: BTreeMap<u64, Box<[u8]>>,
    /// Trechos guardados, em ordem e sem se tocar.
    have: Vec<(u64, u64)>,
    total: Option<u64>,
    /// O servidor atende faixas? (`None`: ainda não respondeu.)
    ranged: Option<bool>,
    kind: String,
    pin: Option<Pin>,
    wants: BTreeMap<u32, Want>,
    next_slot: u32,
    lane: Option<Lane>,
    gen: u64,
    fails: u32,
    retry_at: Option<Instant>,
    error: Option<Fail>,
    received: u64,
    speed: Option<f64>,
    closed: bool,
}

/// O que o próximo byte da conexão vale.
#[derive(Debug, PartialEq)]
enum Verdict {
    Go,
    Wait,
    Stop,
}

impl St {
    fn end(&self, x: u64) -> u64 {
        x.min(self.total.unwrap_or(u64::MAX))
    }

    /// Até onde está guardado sem buracos a partir de `pos`.
    fn reach(&self, pos: u64) -> u64 {
        let i = self.have.partition_point(|r| r.1 <= pos);
        match self.have.get(i) {
            Some(r) if r.0 <= pos => r.1,
            _ => pos,
        }
    }

    /// Primeiro byte que falta a quem não pode esperar.
    fn urgent(&self) -> Option<u64> {
        self.wants
            .values()
            .filter_map(|w| {
                let miss = self.reach(w.pos);
                (miss < self.end(w.pos.saturating_add(w.need))).then_some(miss)
            })
            .min()
    }

    /// Primeiro byte que falta a quem já consumiu metade do que tinha.
    fn lazy(&self) -> Option<u64> {
        self.wants
            .values()
            .filter_map(|w| {
                let miss = self.reach(w.pos);
                let low = miss - w.pos <= w.ahead / 2;
                (low && miss < self.end(w.pos.saturating_add(w.ahead))).then_some(miss)
            })
            .min()
    }

    fn judge(&self, at: u64) -> Verdict {
        let ranged = self.ranged == Some(true);
        if let Some(t) = self.urgent() {
            let near = at <= t && (!ranged || t - at <= NEAR);
            return if near { Verdict::Go } else { Verdict::Stop };
        }
        // Chegou ao fim: a conexão só fecha direito se o corpo termina. E sem
        // faixas, parar no meio de um arquivo pequeno prenderia uma das
        // poucas conexões do servidor, que os outros vídeos esperam.
        let done = self.total.is_some_and(|t| at >= t);
        let small = !ranged
            && self.total.is_some_and(|t| t <= SMALL)
            && STORED.load(Ordering::Relaxed) <= TIGHT;
        if done || small {
            return Verdict::Go;
        }
        let useful = self.wants.values().any(|w| {
            let from = if ranged { w.pos } else { 0 };
            from <= at
                && at < self.end(w.pos.saturating_add(w.ahead))
                && self.reach(w.pos) < self.end(w.pos.saturating_add(w.ahead))
        });
        // O que vem a seguir já está guardado: outro pedido pula o trecho.
        let again = ranged && self.reach(at) > at.saturating_add(NEAR);
        match () {
            () if useful && !again => Verdict::Go,
            () if ranged => Verdict::Stop,
            () => Verdict::Wait,
        }
    }

    fn store(&mut self, pos: u64, data: &[u8]) {
        let (mut at, mut rest) = (pos, data);
        while !rest.is_empty() {
            let (i, off) = (at / BLOCK, (at % BLOCK) as usize);
            let n = rest.len().min(BLOCK as usize - off);
            let b = self.blocks.entry(i).or_insert_with(|| {
                STORED.fetch_add(BLOCK as usize, Ordering::Relaxed);
                vec![0; BLOCK as usize].into_boxed_slice()
            });
            b[off..off + n].copy_from_slice(&rest[..n]);
            at += n as u64;
            rest = &rest[n..];
        }
        let (mut a, mut b) = (pos, pos + data.len() as u64);
        let lo = self.have.partition_point(|r| r.1 < a);
        let hi = self.have.partition_point(|r| r.0 <= b);
        if let Some(r) = self.have.get(lo..hi).filter(|r| !r.is_empty()) {
            a = a.min(r[0].0);
            b = b.max(r[r.len() - 1].1);
        }
        self.have.splice(lo..hi, [(a, b)]);
        self.evict();
    }

    fn cap(&self) -> u64 {
        match self.ranged {
            _ if STORED.load(Ordering::Relaxed) > TIGHT => CAP_TIGHT,
            Some(true) => CAP_RANGED,
            _ => CAP_WHOLE,
        }
    }

    /// Descarta os blocos mais longe de quem lê até caber no teto. O que
    /// está na janela de alguém fica.
    fn evict(&mut self) {
        while self.blocks.len() as u64 * BLOCK > self.cap() {
            let far = |i: u64| {
                let (a, b) = (i * BLOCK, (i + 1) * BLOCK);
                self.wants
                    .values()
                    .map(|w| {
                        let lo = w.pos.saturating_sub(BEHIND);
                        let hi = w.pos.saturating_add(w.ahead.max(w.need));
                        lo.saturating_sub(b).max(a.saturating_sub(hi))
                    })
                    .min()
                    .unwrap_or(0)
            };
            let Some((d, i)) = self.blocks.keys().map(|&i| (far(i), i)).max() else {
                return;
            };
            if d == 0 {
                return;
            }
            self.blocks.remove(&i);
            STORED.fetch_sub(BLOCK as usize, Ordering::Relaxed);
            let (a, b) = (i * BLOCK, (i + 1) * BLOCK);
            self.have = std::mem::take(&mut self.have)
                .into_iter()
                .flat_map(|(x, y)| [(x, y.min(a)), (x.max(b), y)])
                .filter(|r| r.0 < r.1)
                .collect();
        }
    }

    fn copy(&self, pos: u64, out: &mut [u8]) {
        let (mut at, mut done) = (pos, 0);
        while done < out.len() {
            let off = (at % BLOCK) as usize;
            let n = (out.len() - done).min(BLOCK as usize - off);
            if let Some(b) = self.blocks.get(&(at / BLOCK)) {
                out[done..done + n].copy_from_slice(&b[off..off + n]);
            }
            done += n;
            at += n as u64;
        }
    }

    fn failed(&mut self, e: &str) {
        self.lane = None;
        self.fails += 1;
        if rush_net_log() {
            eprintln!("[mídia] falha {}: {e}", self.fails);
        }
        if self.pin.is_none() {
            // Nunca respondeu: não há o que retomar.
            self.error = Some(Fail::Source);
        } else if self.fails > TRIES {
            self.error = Some(Fail::Network);
        } else {
            let wait = Duration::from_millis(250 << self.fails);
            self.retry_at = Some(Instant::now() + wait);
        }
    }
}

impl Drop for St {
    fn drop(&mut self) {
        STORED.fetch_sub(self.blocks.len() * BLOCK as usize, Ordering::Relaxed);
    }
}

fn rush_net_log() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_NET_LOG").is_some())
}

struct Inner {
    st: Mutex<St>,
    cv: Condvar,
    url: String,
    loader: Arc<dyn ResourceLoader>,
    lanes: AtomicUsize,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Confere a conexão em andamento e abre outra se falta algo.
    fn pump(self: &Arc<Self>, st: &mut St) {
        if st.closed || st.error.is_some() {
            return;
        }
        if let Some(l) = &st.lane {
            let dead = !l.idle && l.last.elapsed() > DEAD;
            if dead {
                st.failed("o servidor parou de responder");
            } else if l.at.is_some_and(|at| st.judge(at) == Verdict::Stop) {
                st.lane = None;
            }
        }
        if st.lane.is_some() || st.retry_at.is_some_and(|t| Instant::now() < t) {
            return;
        }
        let Some(target) = st.urgent().or_else(|| st.lazy()) else {
            return;
        };
        if self.lanes.load(Ordering::Relaxed) >= MAX_LANES {
            return;
        }
        let from = if st.ranged == Some(false) { 0 } else { target };
        st.retry_at = None;
        st.gen += 1;
        let (gen, ranged) = (st.gen, st.ranged != Some(false));
        st.lane = Some(Lane {
            gen,
            at: None,
            last: Instant::now(),
            idle: false,
            bytes: 0,
            since: Instant::now(),
        });
        self.lanes.fetch_add(1, Ordering::Relaxed);
        let me = Arc::clone(self);
        let run = move || {
            let mut req = Request::get(&me.url);
            if ranged {
                req = req.with_header("Range", &format!("bytes={from}-"));
            }
            let mut sink = Lines {
                inner: &me,
                gen,
                from,
            };
            let r = me.loader.request_streaming(&req, &mut sink);
            me.lanes.fetch_sub(1, Ordering::Relaxed);
            me.finished(gen, r);
            // Quem espera a vez entra agora.
            me.pump(&mut me.lock());
        };
        let t = std::thread::Builder::new().name("rush-media-rede".into());
        if t.spawn(run).is_err() {
            self.lanes.fetch_sub(1, Ordering::Relaxed);
            st.failed("sem thread");
        }
    }

    /// Acabou o corpo do pedido `gen` (ou ele falhou).
    fn finished(&self, gen: u64, r: Result<(), String>) {
        let mut st = self.lock();
        let Some(l) = st.lane.as_ref().filter(|l| l.gen == gen) else {
            return;
        };
        let at = l.at;
        match (r, at, st.total) {
            (Err(e), _, _) => st.failed(&e),
            (Ok(()), Some(at), None) => {
                // Tamanho não dito: acaba onde o corpo acabou.
                st.total = Some(at);
                st.lane = None;
            }
            (Ok(()), Some(at), Some(t)) if at >= t => st.lane = None,
            _ => st.failed("a resposta acabou antes da hora"),
        }
        drop(st);
        self.cv.notify_all();
    }
}

/// Recebe a resposta de um pedido.
struct Lines<'a> {
    inner: &'a Inner,
    gen: u64,
    from: u64,
}

/// `Content-Range: bytes a-b/total`.
fn content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let (span, total) = v.trim().strip_prefix("bytes")?.trim().split_once('/')?;
    let start = span.split_once('-')?.0.trim().parse().ok()?;
    Some((start, total.trim().parse().ok()))
}

impl BodySink for Lines<'_> {
    fn head(&mut self, r: &Response) -> bool {
        let mut guard = self.inner.lock();
        let st = &mut *guard;
        if st.closed || st.lane.as_ref().map(|l| l.gen) != Some(self.gen) {
            return false;
        }
        let first = st.pin.is_none();
        let start = match r.status {
            206 => {
                let Some((a, total)) = r.header("content-range").and_then(|v| content_range(&v))
                else {
                    st.failed("faixa sem posição");
                    return false;
                };
                if a != self.from || (st.total.is_some() && total.is_some() && st.total != total) {
                    st.failed("o arquivo mudou");
                    st.error = Some(Fail::Network);
                    return false;
                }
                st.total = st.total.or(total);
                st.ranged = Some(true);
                a
            }
            // Pediu-se uma faixa que ele não sabe atender: tudo, sem faixa.
            416 if first && st.ranged.is_none() => {
                st.ranged = Some(false);
                st.lane = None;
                return false;
            }
            200..=299 => {
                let takes = |v: String| v.trim().eq_ignore_ascii_case("bytes");
                let encoded = r
                    .header("content-encoding")
                    .is_some_and(|v| !v.trim().eq_ignore_ascii_case("identity"));
                st.ranged = Some(first && !encoded && r.header("accept-ranges").is_some_and(takes));
                if !encoded && st.total.is_none() {
                    st.total = r
                        .header("content-length")
                        .and_then(|v| v.trim().parse().ok());
                }
                0
            }
            s => {
                st.failed(&format!("HTTP {s}"));
                if !first && s < 500 && s != 408 && s != 429 {
                    st.error = Some(Fail::Network);
                }
                return false;
            }
        };
        // Outra origem, outra versão: juntar os pedaços daria um arquivo que
        // ninguém serviu (e deixaria uma página medir o de outro site).
        let pin = Pin {
            origin: origin_of(&r.url),
            etag: r.header("etag"),
            modified: r.header("last-modified"),
        };
        match &st.pin {
            Some(p) if p.moved(&pin) => {
                st.failed("o arquivo mudou");
                st.error = Some(Fail::Network);
                return false;
            }
            Some(_) => {}
            None => {
                st.kind = r.content_type();
                st.pin = Some(pin);
            }
        }
        if let Some(l) = st.lane.as_mut() {
            l.at = Some(start);
            l.last = Instant::now();
            l.since = l.last;
        }
        drop(guard);
        self.inner.cv.notify_all();
        true
    }

    fn data(&mut self, chunk: &[u8]) -> bool {
        let mut st = self.inner.lock();
        let mine = |st: &St| !st.closed && st.lane.as_ref().map(|l| l.gen) == Some(self.gen);
        if !mine(&st) {
            return false;
        }
        let Some(l) = st.lane.as_mut() else {
            return false;
        };
        let pos = l.at.unwrap_or(self.from);
        let at = pos + chunk.len() as u64;
        l.at = Some(at);
        l.last = Instant::now();
        l.bytes += chunk.len() as u64;
        let secs = l.since.elapsed().as_secs_f64();
        if secs > 0.25 {
            let speed = l.bytes as f64 / secs;
            st.speed = Some(speed);
        }
        st.received += chunk.len() as u64;
        st.fails = 0;
        st.store(pos, chunk);
        self.inner.cv.notify_all();
        let mut idle: Option<Instant> = None;
        loop {
            if !mine(&st) {
                return false;
            }
            let v = match idle {
                Some(t) if t.elapsed() > IDLE => Verdict::Stop,
                _ => st.judge(at),
            };
            let now = Instant::now();
            match (v, st.lane.as_mut()) {
                (Verdict::Go, Some(l)) => {
                    if idle.is_some() {
                        (l.idle, l.last, l.since, l.bytes) = (false, now, now, 0);
                    }
                    return true;
                }
                (Verdict::Wait, Some(l)) => {
                    l.idle = true;
                    idle.get_or_insert(now);
                }
                _ => {
                    st.lane = None;
                    return false;
                }
            }
            let wait = Duration::from_millis(200);
            st = match self.inner.cv.wait_timeout(st, wait) {
                Ok(g) => g.0,
                Err(e) => e.into_inner().0,
            };
        }
    }
}

/// Como vai a carga.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub total: Option<u64>,
    pub kind: String,
    pub error: Option<Fail>,
    pub loading: bool,
    pub stalled: bool,
    /// Está tudo guardado.
    pub complete: bool,
    pub received: u64,
    /// Bytes por segundo da última conexão.
    pub speed: Option<f64>,
}

/// Um arquivo de mídia da rede. Soltar cancela a carga.
pub struct NetFile {
    inner: Arc<Inner>,
}

impl Drop for NetFile {
    fn drop(&mut self) {
        let mut st = self.inner.lock();
        st.closed = true;
        st.lane = None;
        st.wants.clear();
        // Um pedido parado na rede ainda segura o estado por um tempo.
        STORED.fetch_sub(st.blocks.len() * BLOCK as usize, Ordering::Relaxed);
        st.blocks.clear();
        st.have.clear();
        drop(st);
        self.inner.cv.notify_all();
    }
}

impl NetFile {
    /// Todo pedido, de cada faixa, passa por `loader`.
    pub fn open(url: &str, loader: Arc<dyn ResourceLoader>) -> NetFile {
        let mut st = St::default();
        st.next_slot = 16;
        NetFile {
            inner: Arc::new(Inner {
                st: Mutex::new(st),
                cv: Condvar::new(),
                url: url.to_string(),
                loader,
                lanes: AtomicUsize::new(0),
            }),
        }
    }

    /// O leitor `slot` (menor que 16) quer `need` bytes a partir de `pos`
    /// já, e `ahead` com calma.
    pub fn want(&self, slot: u32, pos: u64, need: u64, ahead: u64) {
        let mut st = self.inner.lock();
        st.wants.insert(slot, Want { pos, need, ahead });
        self.inner.pump(&mut st);
        drop(st);
        self.inner.cv.notify_all();
    }

    pub fn forget(&self, slot: u32) {
        self.inner.lock().wants.remove(&slot);
    }

    /// Quanto os [`Reader`]s deixam vir à frente.
    pub fn read_ahead(&self, bytes: u64) {
        let mut st = self.inner.lock();
        for (_, w) in st.wants.iter_mut().filter(|(s, _)| **s >= 16) {
            w.ahead = bytes;
        }
        self.inner.pump(&mut st);
    }

    /// Os bytes, se já chegaram todos.
    pub fn read(&self, pos: u64, len: usize) -> Option<Vec<u8>> {
        let st = self.inner.lock();
        if st.reach(pos) < pos.checked_add(len as u64)? {
            return None;
        }
        let mut out = vec![0; len];
        st.copy(pos, &mut out);
        Some(out)
    }

    /// Trechos guardados, em ordem.
    pub fn stored(&self) -> Vec<(u64, u64)> {
        self.inner.lock().have.clone()
    }

    pub fn status(&self) -> Status {
        let mut st = self.inner.lock();
        self.inner.pump(&mut st);
        let quiet = |l: &Lane| !l.idle && l.last.elapsed() > STALLED;
        Status {
            total: st.total,
            kind: st.kind.clone(),
            error: st.error,
            loading: st.lane.as_ref().is_some_and(|l| !l.idle) || st.retry_at.is_some(),
            stalled: st.error.is_none()
                && (st.retry_at.is_some() || st.lane.as_ref().is_some_and(quiet)),
            complete: st.total.is_some_and(|t| st.reach(0) >= t),
            received: st.received,
            speed: st.speed,
        }
    }

    /// Um leitor que espera os bytes chegarem. `stop` o interrompe.
    pub fn reader(&self, ahead: u64, stop: &Arc<AtomicBool>) -> Reader {
        let mut st = self.inner.lock();
        let slot = st.next_slot;
        st.next_slot += 1;
        Reader {
            inner: Arc::downgrade(&self.inner),
            slot,
            pos: 0,
            ahead,
            stop: Arc::clone(stop),
        }
    }
}

/// Lê o arquivo como se estivesse no disco, esperando o que falta.
pub struct Reader {
    /// Fraco: um leitor esquecido não segura a memória do arquivo.
    inner: Weak<Inner>,
    slot: u32,
    pos: u64,
    ahead: u64,
    stop: Arc<AtomicBool>,
}

/// Bytes que um leitor quer já.
const READ_NEED: u64 = 128 << 10;

impl Reader {
    /// Os bytes de `pos` a `pos + len`, esperando por eles; `None` no fim
    /// do arquivo ou se a carga acabou.
    pub fn exact(&mut self, pos: u64, len: usize) -> Option<Vec<u8>> {
        self.pos = pos;
        let mut out = vec![0; len];
        self.read_exact(&mut out).ok().map(|()| out)
    }

    /// Tamanho do arquivo, se dá para pular nele.
    pub fn span(&self) -> Option<u64> {
        let inner = self.inner.upgrade()?;
        let st = inner.lock();
        let whole = st.total.is_some_and(|t| st.reach(0) >= t);
        st.total.filter(|_| st.ranged == Some(true) || whole)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(i) = self.inner.upgrade() {
            i.lock().wants.remove(&self.slot);
        }
    }
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let gone = || io::Error::new(io::ErrorKind::ConnectionAborted, "a carga acabou");
        let inner = self.inner.upgrade().ok_or_else(gone)?;
        let mut st = inner.lock();
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if st.closed || self.stop.load(Ordering::Relaxed) {
                return Err(gone());
            }
            if st.total.is_some_and(|t| self.pos >= t) {
                return Ok(0);
            }
            let have = st.reach(self.pos) - self.pos;
            let n = usize::try_from(have).unwrap_or(usize::MAX).min(buf.len());
            if n > 0 {
                st.copy(self.pos, &mut buf[..n]);
                self.pos += n as u64;
            }
            // Mantém a janela que o player escolheu desde a criação.
            let ahead = st.wants.get(&self.slot).map_or(self.ahead, |w| w.ahead);
            self.ahead = ahead;
            let want = Want {
                pos: self.pos,
                need: READ_NEED,
                ahead,
            };
            st.wants.insert(self.slot, want);
            inner.pump(&mut st);
            if n > 0 {
                return Ok(n);
            }
            if st.error.is_some() {
                return Err(gone());
            }
            let wait = Duration::from_millis(50);
            st = match inner.cv.wait_timeout(st, wait) {
                Ok(g) => g.0,
                Err(e) => e.into_inner().0,
            };
        }
    }
}

impl Seek for Reader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let bad = || io::Error::new(io::ErrorKind::InvalidInput, "posição inválida");
        self.pos = match to {
            SeekFrom::Start(p) => p,
            SeekFrom::Current(d) => self.pos.checked_add_signed(d).ok_or_else(bad)?,
            SeekFrom::End(d) => self
                .span()
                .and_then(|t| t.checked_add_signed(d))
                .ok_or_else(bad)?,
        };
        Ok(self.pos)
    }
}

impl symphonia::core::io::MediaSource for Reader {
    fn is_seekable(&self) -> bool {
        self.span().is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.span()
    }
}

#[cfg(test)]
pub(crate) mod tests;
