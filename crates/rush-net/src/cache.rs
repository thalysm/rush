//! Cache HTTP privado (como o do navegador), em memória e em disco.
//!
//! - Freshness pela RFC 9111: `Cache-Control: max-age` (o `s-maxage` é de
//!   caches compartilhados e fica de fora), `Expires` − `Date`, e a
//!   heurística de 10% da idade desde `Last-Modified` (no máximo 7 dias).
//! - `no-store` não grava; `no-cache` grava mas sempre revalida; velho com
//!   `ETag`/`Last-Modified` é revalidado com `If-None-Match`/
//!   `If-Modified-Since` (o 304 renova a entrada).
//! - `Vary`: guarda os valores dos cabeçalhos do pedido citados e só serve
//!   a quem pede igual; `Vary: *` não é guardado.
//! - Limites: 32 MB em memória e 256 MB em disco, com despejo do menos
//!   usado recentemente (LRU). No disco, cada entrada é um arquivo escrito
//!   de forma atômica (temporário + `rename`).
//!
//! A chave é particionada pelo site de quem pediu (como o Chrome desde
//! 2020): um site não descobre pelo tempo de resposta o que outro carregou.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::date;

/// Teto em memória.
pub const MEMORY_LIMIT: usize = 32 << 20;
/// Teto em disco.
pub const DISK_LIMIT: u64 = 256 << 20;
/// Corpos maiores que isso ficam só no disco.
const MEMORY_ENTRY_MAX: usize = 4 << 20;
/// Idade máxima pela heurística de `Last-Modified`.
const HEURISTIC_MAX_MS: i64 = 7 * 86_400_000;
const MAGIC: &str = "RUSHCACHE1";

/// Uma resposta guardada.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub key: String,
    pub url: String,
    pub status: u16,
    /// Cabeçalhos (nomes em minúsculas), sem `Set-Cookie` nem os de conexão.
    pub headers: Vec<(String, String)>,
    /// Valores dos cabeçalhos do pedido citados em `Vary`.
    pub vary: Vec<(String, String)>,
    /// Quando o pedido saiu e a resposta chegou (ms Unix).
    pub request_time: i64,
    pub response_time: i64,
    pub body: Vec<u8>,
}

impl Entry {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    fn size(&self) -> usize {
        self.body.len()
            + self.key.len()
            + self.url.len()
            + self
                .headers
                .iter()
                .chain(&self.vary)
                .map(|(k, v)| k.len() + v.len() + 48)
                .sum::<usize>()
            + 160
    }
}

/// Diretivas de `Cache-Control` que importam a um cache privado.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheControl {
    pub no_store: bool,
    pub no_cache: bool,
    pub max_age: Option<i64>,
    pub immutable: bool,
    /// `stale-while-revalidate` (s): por quanto tempo depois de vencer a
    /// entrada ainda pode ser servida enquanto é revalidada por trás.
    pub swr: Option<i64>,
}

impl CacheControl {
    pub fn parse<'a>(values: impl Iterator<Item = &'a str>) -> CacheControl {
        let mut cc = CacheControl::default();
        for v in values {
            for d in v.split(',') {
                let (k, val) = match d.split_once('=') {
                    Some((k, v)) => (k.trim(), Some(v.trim().trim_matches('"'))),
                    None => (d.trim(), None),
                };
                match k.to_ascii_lowercase().as_str() {
                    "no-store" => cc.no_store = true,
                    "no-cache" => cc.no_cache = true,
                    "max-age" => {
                        if let Some(n) = val.and_then(|v| v.parse::<i64>().ok()) {
                            // Repetido e conflitante: vale o menor (mais seguro).
                            cc.max_age = Some(cc.max_age.map_or(n, |m| m.min(n)).max(0));
                        }
                    }
                    "immutable" => cc.immutable = true,
                    "stale-while-revalidate" => {
                        cc.swr = val.and_then(|v| v.parse::<i64>().ok()).map(|n| n.max(0));
                    }
                    _ => {}
                }
            }
        }
        cc
    }

    pub fn of(headers: &[(String, String)]) -> CacheControl {
        CacheControl::parse(
            headers
                .iter()
                .filter(|(k, _)| k == "cache-control")
                .map(|(_, v)| v.as_str()),
        )
    }
}

/// Status que um cache pode guardar sem validade explícita (RFC 9110 15.1).
fn heuristically_cacheable(status: u16) -> bool {
    matches!(
        status,
        200 | 203 | 204 | 206 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501
    )
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// Validade da resposta (ms), a partir dos cabeçalhos.
pub fn freshness_lifetime(status: u16, headers: &[(String, String)], response_time: i64) -> i64 {
    let cc = CacheControl::of(headers);
    if let Some(ma) = cc.max_age {
        return ma.saturating_mul(1000);
    }
    let date_ms = header(headers, "date")
        .and_then(date::parse)
        .map_or(response_time, |d| d * 1000);
    if let Some(exp) = header(headers, "expires") {
        return match date::parse(exp) {
            Some(t) => (t * 1000 - date_ms).max(0),
            None => 0,
        };
    }
    if heuristically_cacheable(status) {
        if let Some(lm) = header(headers, "last-modified").and_then(date::parse) {
            return ((date_ms - lm * 1000) / 10).clamp(0, HEURISTIC_MAX_MS);
        }
    }
    0
}

/// Idade atual da entrada (ms), RFC 9111 4.2.3.
pub fn current_age(e: &Entry, now: i64) -> i64 {
    let date_ms = e
        .header("date")
        .and_then(date::parse)
        .map_or(e.response_time, |d| d * 1000);
    let apparent = (e.response_time - date_ms).max(0);
    let age = e
        .header("age")
        .and_then(|a| a.trim().parse::<i64>().ok())
        .unwrap_or(0)
        * 1000;
    let corrected = age + (e.response_time - e.request_time).max(0);
    apparent.max(corrected) + (now - e.response_time).max(0)
}

/// A entrada ainda serve sem perguntar ao servidor?
pub fn is_fresh(e: &Entry, now: i64) -> bool {
    let cc = CacheControl::of(&e.headers);
    !cc.no_cache && current_age(e, now) < freshness_lifetime(e.status, &e.headers, e.response_time)
}

/// Vencida, mas dentro da janela de `stale-while-revalidate`: pode ser
/// servida já e revalidada por trás (RFC 5861).
pub fn within_swr(e: &Entry, now: i64) -> bool {
    let cc = CacheControl::of(&e.headers);
    let Some(swr) = cc.swr else {
        return false;
    };
    if cc.no_cache {
        return false;
    }
    let life = freshness_lifetime(e.status, &e.headers, e.response_time);
    let age = current_age(e, now);
    age >= life && age < life + swr.saturating_mul(1000)
}

/// Um intervalo `Range: bytes=a-b` (só um; `a-`, `-n` também) sobre um
/// corpo de `len` bytes. `None`: não é um intervalo simples que se saiba
/// atender; `Some(Err)`: fora do corpo (416).
pub fn byte_range(spec: &str, len: u64) -> Option<Result<(u64, u64), ()>> {
    let s = spec.trim().strip_prefix("bytes=")?.trim();
    if s.contains(',') {
        return None;
    }
    let (a, b) = s.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let r = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        if n == 0 || len == 0 {
            return Some(Err(()));
        }
        (len.saturating_sub(n), len - 1)
    } else {
        let start: u64 = a.parse().ok()?;
        let end = if b.is_empty() {
            len.saturating_sub(1)
        } else {
            b.parse::<u64>().ok()?.min(len.saturating_sub(1))
        };
        if start >= len || end < start {
            return Some(Err(()));
        }
        (start, end)
    };
    Some(Ok(r))
}

/// Tem validador para um pedido condicional?
pub fn validators(e: &Entry) -> Vec<(String, String)> {
    let mut v = Vec::new();
    if let Some(etag) = e.header("etag") {
        v.push(("if-none-match".to_string(), etag.to_string()));
    }
    if let Some(lm) = e.header("last-modified") {
        v.push(("if-modified-since".to_string(), lm.to_string()));
    }
    v
}

/// Vale a pena guardar esta resposta?
pub fn storable(status: u16, headers: &[(String, String)], response_time: i64) -> bool {
    if status == 206 || status == 304 || status < 200 {
        return false;
    }
    let cc = CacheControl::of(headers);
    if cc.no_store {
        return false;
    }
    if header(headers, "vary").is_some_and(|v| v.split(',').any(|x| x.trim() == "*")) {
        return false;
    }
    let explicit = cc.max_age.is_some() || header(headers, "expires").is_some();
    if !explicit && !heuristically_cacheable(status) {
        return false;
    }
    // Sem validade, janela de `stale-while-revalidate` nem validador, a
    // entrada nunca seria usada.
    freshness_lifetime(status, headers, response_time) > 0
        || cc.swr.is_some_and(|s| s > 0)
        || header(headers, "etag").is_some()
        || header(headers, "last-modified").is_some()
}

/// Cabeçalhos que não são guardados: os de conexão e `Set-Cookie` (o
/// cookie já foi para o pote; repeti-lo a cada acerto seria errado).
pub fn keep_header(name: &str) -> bool {
    !matches!(
        name,
        "set-cookie"
            | "set-cookie2"
            | "connection"
            | "keep-alive"
            | "transfer-encoding"
            | "proxy-connection"
            | "upgrade"
            | "te"
            | "trailer"
    )
}

/// Números do cache (para o relatório e a memória).
#[derive(Clone, Copy, Debug, Default)]
pub struct CacheStats {
    pub mem_bytes: usize,
    pub mem_entries: usize,
    pub disk_bytes: u64,
    pub disk_entries: usize,
    /// Servidas frescas, revalidadas (304), buscadas na rede, gravadas.
    pub hits: u64,
    pub revalidated: u64,
    pub misses: u64,
    pub stored: u64,
}

struct DiskItem {
    size: u64,
    used: i64,
}

#[derive(Default)]
struct Inner {
    mem: HashMap<String, (Arc<Entry>, i64)>,
    mem_bytes: usize,
    disk: HashMap<String, DiskItem>,
    disk_bytes: u64,
    stats: CacheStats,
    /// Relógio lógico do LRU em memória.
    tick: i64,
}

pub struct HttpCache {
    inner: Mutex<Inner>,
    dir: Option<PathBuf>,
    mem_limit: usize,
    disk_limit: u64,
}

/// Nome do arquivo de uma chave (FNV-1a de 64 bits em hexadecimal).
fn file_name(key: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}")
}

impl HttpCache {
    /// Cache em memória e, com `dir`, também em disco.
    pub fn new(dir: Option<PathBuf>) -> HttpCache {
        HttpCache::with_limits(dir, MEMORY_LIMIT, DISK_LIMIT)
    }

    pub fn with_limits(dir: Option<PathBuf>, mem_limit: usize, disk_limit: u64) -> HttpCache {
        let mut inner = Inner::default();
        if let Some(d) = &dir {
            let _ = std::fs::create_dir_all(d);
            if let Ok(rd) = std::fs::read_dir(d) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let Ok(meta) = e.metadata() else { continue };
                    if name.ends_with(".tmp") {
                        // Sobra de uma escrita interrompida.
                        let _ = std::fs::remove_file(e.path());
                        continue;
                    }
                    if name.len() != 16 || !meta.is_file() {
                        continue;
                    }
                    let used = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map_or(0, |d| d.as_millis() as i64);
                    inner.disk_bytes += meta.len();
                    inner.disk.insert(
                        name,
                        DiskItem {
                            size: meta.len(),
                            used,
                        },
                    );
                }
            }
        }
        let cache = HttpCache {
            inner: Mutex::new(inner),
            dir,
            mem_limit,
            disk_limit,
        };
        cache.trim_disk();
        cache
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn stats(&self) -> CacheStats {
        let g = self.lock();
        let mut s = g.stats;
        s.mem_bytes = g.mem_bytes;
        s.mem_entries = g.mem.len();
        s.disk_bytes = g.disk_bytes;
        s.disk_entries = g.disk.len();
        s
    }

    pub fn count_hit(&self) {
        self.lock().stats.hits += 1;
    }

    pub fn count_revalidated(&self) {
        self.lock().stats.revalidated += 1;
    }

    pub fn count_miss(&self) {
        self.lock().stats.misses += 1;
    }

    /// Entrada da chave (memória, depois disco).
    pub fn lookup(&self, key: &str) -> Option<Arc<Entry>> {
        {
            let mut g = self.lock();
            g.tick += 1;
            let t = g.tick;
            if let Some((e, used)) = g.mem.get_mut(key) {
                *used = t;
                return Some(e.clone());
            }
        }
        let dir = self.dir.as_ref()?;
        let name = file_name(key);
        if !self.lock().disk.contains_key(&name) {
            return None;
        }
        let path = dir.join(&name);
        let bytes = std::fs::read(&path).ok()?;
        let e = decode(&bytes).filter(|e| e.key == key)?;
        let e = Arc::new(e);
        let now = date::now_ms();
        {
            let mut g = self.lock();
            if let Some(d) = g.disk.get_mut(&name) {
                d.used = now;
            }
        }
        // Marca o uso no próprio arquivo (o LRU sobrevive ao reinício).
        if let Ok(f) = std::fs::File::options().write(true).open(&path) {
            let _ = f.set_modified(std::time::SystemTime::now());
        }
        self.put_mem(e.clone());
        Some(e)
    }

    fn put_mem(&self, e: Arc<Entry>) {
        let size = e.size();
        if e.body.len() > MEMORY_ENTRY_MAX || size > self.mem_limit {
            return;
        }
        let mut g = self.lock();
        g.tick += 1;
        let t = g.tick;
        if let Some((old, _)) = g.mem.insert(e.key.clone(), (e, t)) {
            g.mem_bytes -= old.size();
        }
        g.mem_bytes += size;
        while g.mem_bytes > self.mem_limit {
            let Some(victim) = g
                .mem
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((old, _)) = g.mem.remove(&victim) {
                g.mem_bytes -= old.size();
            }
        }
    }

    /// Guarda (ou substitui) uma entrada.
    pub fn store(&self, e: Entry) -> Arc<Entry> {
        let e = Arc::new(e);
        self.lock().stats.stored += 1;
        self.put_mem(e.clone());
        if let Some(dir) = &self.dir {
            let name = file_name(&e.key);
            let bytes = encode(&e);
            // Nome temporário único: duas threads podem gravar a mesma chave.
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tmp = dir.join(format!("{name}.{}-{seq}.tmp", std::process::id()));
            let ok = std::fs::write(&tmp, &bytes).is_ok()
                && std::fs::rename(&tmp, dir.join(&name)).is_ok();
            if ok {
                let mut g = self.lock();
                let size = bytes.len() as u64;
                if let Some(old) = g.disk.insert(
                    name,
                    DiskItem {
                        size,
                        used: date::now_ms(),
                    },
                ) {
                    g.disk_bytes -= old.size;
                }
                g.disk_bytes += size;
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
            self.trim_disk();
        }
        e
    }

    /// Esvazia o cache: memória e os arquivos da pasta em disco.
    pub fn clear(&self) {
        let names: Vec<String> = {
            let mut g = self.lock();
            g.mem.clear();
            g.mem_bytes = 0;
            g.disk_bytes = 0;
            g.disk.drain().map(|(k, _)| k).collect()
        };
        if let Some(dir) = &self.dir {
            for n in names {
                let _ = std::fs::remove_file(dir.join(n));
            }
        }
    }

    /// Tira a entrada (métodos que mudam o recurso a invalidam).
    pub fn remove(&self, key: &str) {
        let name = file_name(key);
        let had_disk = {
            let mut g = self.lock();
            if let Some((old, _)) = g.mem.remove(key) {
                g.mem_bytes -= old.size();
            }
            match g.disk.remove(&name) {
                Some(d) => {
                    g.disk_bytes -= d.size;
                    true
                }
                None => false,
            }
        };
        if had_disk {
            if let Some(dir) = &self.dir {
                let _ = std::fs::remove_file(dir.join(name));
            }
        }
    }

    /// Apaga as entradas cujo endereço satisfaz `pred` e que foram gravadas
    /// ou usadas desde `since_ms` (todas, se `None`). Devolve quantas saíram.
    pub fn clear_where(&self, since_ms: Option<i64>, pred: &dyn Fn(&str) -> bool) -> usize {
        let since = since_ms.unwrap_or(i64::MIN);
        let mut removed = 0;
        let disk_candidates: Vec<String> = {
            let mut g = self.lock();
            let victims: Vec<String> = g
                .mem
                .iter()
                .filter(|(_, (e, _))| e.response_time >= since && pred(&e.url))
                .map(|(k, _)| k.clone())
                .collect();
            for k in victims {
                if let Some((old, _)) = g.mem.remove(&k) {
                    g.mem_bytes -= old.size();
                    removed += 1;
                }
            }
            g.disk
                .iter()
                .filter(|(_, d)| d.used >= since)
                .map(|(k, _)| k.clone())
                .collect()
        };
        let Some(dir) = &self.dir else {
            return removed;
        };
        for name in disk_candidates {
            let path = dir.join(&name);
            // Só o cabeçalho do arquivo: `MAGIC`, chave e endereço.
            let url = std::fs::File::open(&path).ok().and_then(|f| {
                use std::io::Read;
                let mut head = vec![0u8; 8192];
                let n = f.take(8192).read(&mut head).ok()?;
                let text = String::from_utf8_lossy(&head[..n]).into_owned();
                let mut lines = text.lines();
                (lines.next()? == MAGIC).then_some(())?;
                lines.next()?;
                lines.next().map(str::to_string)
            });
            // Entrada ilegível: sai junto quando a limpeza é de tudo.
            let hit = match &url {
                Some(u) => pred(u),
                None => since_ms.is_none(),
            };
            if !hit {
                continue;
            }
            let size = {
                let mut g = self.lock();
                g.disk.remove(&name).map(|d| d.size)
            };
            if let Some(sz) = size {
                self.lock().disk_bytes -= sz;
                let _ = std::fs::remove_file(path);
                removed += 1;
            }
        }
        removed
    }

    /// Disco acima do teto: apaga os menos usados até 90% dele.
    fn trim_disk(&self) {
        let Some(dir) = &self.dir else { return };
        let victims: Vec<String> = {
            let mut g = self.lock();
            if g.disk_bytes <= self.disk_limit {
                return;
            }
            let mut items: Vec<(i64, String, u64)> = g
                .disk
                .iter()
                .map(|(k, d)| (d.used, k.clone(), d.size))
                .collect();
            items.sort();
            let target = self.disk_limit / 10 * 9;
            let mut out = Vec::new();
            for (_, name, size) in items {
                if g.disk_bytes <= target {
                    break;
                }
                g.disk.remove(&name);
                g.disk_bytes -= size;
                out.push(name);
            }
            out
        };
        for name in victims {
            let _ = std::fs::remove_file(dir.join(name));
        }
    }
}

fn encode(e: &Entry) -> Vec<u8> {
    let mut s = format!(
        "{MAGIC}\n{}\n{}\n{} {} {}\n{}\n",
        e.key,
        e.url,
        e.status,
        e.request_time,
        e.response_time,
        e.headers.len()
    );
    for (k, v) in &e.headers {
        s.push_str(&format!("{k}\t{v}\n"));
    }
    s.push_str(&format!("{}\n", e.vary.len()));
    for (k, v) in &e.vary {
        s.push_str(&format!("{k}\t{v}\n"));
    }
    let mut out = s.into_bytes();
    out.extend_from_slice(&e.body);
    out
}

/// Leitor de linhas sobre os bytes de uma entrada.
struct Lines<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Lines<'_> {
    fn line(&mut self) -> Option<String> {
        let rest = self.bytes.get(self.pos..)?;
        let end = rest.iter().position(|&b| b == b'\n')?;
        let l = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.pos += end + 1;
        Some(l)
    }

    fn pairs(&mut self) -> Option<Vec<(String, String)>> {
        let n: usize = self.line()?.parse().ok()?;
        let mut v = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            let l = self.line()?;
            let (k, val) = l.split_once('\t')?;
            v.push((k.to_string(), val.to_string()));
        }
        Some(v)
    }
}

fn decode(bytes: &[u8]) -> Option<Entry> {
    let mut r = Lines { bytes, pos: 0 };
    if r.line()? != MAGIC {
        return None;
    }
    let key = r.line()?;
    let url = r.line()?;
    let nums = r.line()?;
    let mut it = nums.split(' ');
    let status = it.next()?.parse().ok()?;
    let request_time = it.next()?.parse().ok()?;
    let response_time = it.next()?.parse().ok()?;
    let headers = r.pairs()?;
    let vary = r.pairs()?;
    Some(Entry {
        key,
        url,
        status,
        headers,
        vary,
        request_time,
        response_time,
        body: bytes[r.pos..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn freshness_rules() {
        let now = 1_800_000_000_000;
        let e = Entry {
            status: 200,
            headers: h(&[("cache-control", "public, max-age=60, s-maxage=9999")]),
            request_time: now - 10_000,
            response_time: now - 10_000,
            ..Entry::default()
        };
        assert!(is_fresh(&e, now));
        assert!(!is_fresh(&e, now + 51_000));
        let e2 = Entry {
            headers: h(&[("cache-control", "max-age=60"), ("age", "70")]),
            ..e.clone()
        };
        assert!(!is_fresh(&e2, now), "Age conta");
        let e3 = Entry {
            headers: h(&[("cache-control", "no-cache, max-age=600")]),
            ..e.clone()
        };
        assert!(!is_fresh(&e3, now));
        // Expires − Date; e a heurística de Last-Modified.
        let hdr = h(&[
            ("date", "Wed, 21 Oct 2015 07:28:00 GMT"),
            ("expires", "Wed, 21 Oct 2015 08:28:00 GMT"),
        ]);
        assert_eq!(freshness_lifetime(200, &hdr, 0), 3_600_000);
        let hdr = h(&[
            ("date", "Wed, 21 Oct 2015 07:28:00 GMT"),
            ("last-modified", "Wed, 11 Oct 2015 07:28:00 GMT"),
        ]);
        assert_eq!(freshness_lifetime(200, &hdr, 0), 86_400_000);
        assert!(storable(200, &hdr, 0));
        assert!(!storable(200, &h(&[("cache-control", "no-store")]), 0));
        assert!(!storable(200, &h(&[]), 0), "sem validade nem validador");
        assert!(storable(200, &h(&[("etag", "\"x\"")]), 0));
        assert!(!storable(200, &h(&[("vary", "*"), ("etag", "1")]), 0));
        assert!(!storable(302, &h(&[("etag", "1")]), 0));
        assert!(storable(302, &h(&[("cache-control", "max-age=5")]), 0));
    }

    #[test]
    fn disk_roundtrip_and_lru() {
        let dir = std::env::temp_dir().join(format!("rush-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let entry = |k: &str, n: usize| Entry {
            key: k.to_string(),
            url: format!("https://a.com/{k}"),
            status: 200,
            headers: h(&[("content-type", "text/plain"), ("x", "a\tb")]),
            vary: h(&[("accept", "*/*")]),
            request_time: 1,
            response_time: 2,
            body: vec![7u8; n],
        };
        {
            let c = HttpCache::with_limits(Some(dir.clone()), 3000, 10_000);
            c.store(entry("a", 1000));
            c.store(entry("b", 1000));
            c.store(entry("c", 1000));
            let s = c.stats();
            assert!(s.mem_bytes <= 3000, "{s:?}");
            assert_eq!(s.disk_entries, 3);
        }
        // Outro processo (cache novo) lê do disco.
        let c = HttpCache::with_limits(Some(dir.clone()), 3000, 10_000);
        let got = c.lookup("b").unwrap();
        assert_eq!(got.body.len(), 1000);
        assert_eq!(got.header("x"), Some("a\tb"));
        assert_eq!(got.vary, h(&[("accept", "*/*")]));
        assert!(c.lookup("zz").is_none());
        // Passa do teto de disco: some o menos usado.
        for k in ["d", "e", "f", "g", "h", "i", "j", "k"] {
            c.store(entry(k, 1000));
        }
        assert!(c.stats().disk_bytes <= 10_000);
        assert!(c.lookup("k").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_cache_cap_is_256mb_and_evicts_lru_oldest() {
        assert_eq!(DISK_LIMIT, 256 << 20);
        let dir = std::env::temp_dir().join(format!("rush-cache-lru-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let entry = |k: &str, n: usize| Entry {
            key: k.to_string(),
            url: format!("https://a.com/{k}"),
            status: 200,
            headers: h(&[("cache-control", "max-age=60")]),
            vary: Vec::new(),
            request_time: 1,
            response_time: 2,
            body: vec![3u8; n],
        };
        let c = HttpCache::with_limits(Some(dir.clone()), 64, 5_000);
        c.store(entry("first", 1_800));
        std::thread::sleep(std::time::Duration::from_millis(5));
        c.store(entry("second", 1_800));
        std::thread::sleep(std::time::Duration::from_millis(5));
        // Touch "first" so "second" becomes the least recently used entry.
        assert!(c.lookup("first").is_some());
        std::thread::sleep(std::time::Duration::from_millis(5));
        c.store(entry("third", 1_800));
        let s = c.stats();
        assert!(s.disk_bytes <= 5_000, "{s:?}");
        assert!(c.lookup("first").is_some(), "recently used entry kept");
        assert!(c.lookup("second").is_none(), "oldest LRU entry evicted");
        assert!(c.lookup("third").is_some(), "newest entry kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
