//! Transporte: um pedido HTTP (um salto, sem seguir redirecionamentos)
//! pelo `ureq`, e o limite de conexões por host com prioridade.
//!
//! O `ureq` mantém as conexões vivas (keep-alive) num grupo por agente; o
//! [`Limiter`] garante no máximo 6 em uso por host, como o Chrome em
//! HTTP/1.1, e escolhe quem entra pela prioridade do destino (documento,
//! CSS e scripts antes de fontes, `fetch` e, por último, imagens).

use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use ureq::http::{self, HeaderName, HeaderValue};
use ureq::Agent;

/// Conexões simultâneas por host (Chrome, HTTP/1.1).
pub const PER_HOST: usize = 6;
/// Vagas extras por host para pedidos de prioridade alta (≥ `fetch`) quando
/// as normais estão tomadas por imagens: um script não espera uma fila de
/// imagens grandes.
const HIGH_EXTRA: usize = 2;
/// Prioridade a partir da qual um pedido pode usar as vagas extras.
const HIGH_PRIORITY: u8 = 2;

/// Tamanho máximo de um corpo (protege a memória contra respostas gigantes).
pub const MAX_BODY: u64 = 32 * 1024 * 1024;

#[derive(Default)]
struct Host {
    active: usize,
    /// Em uso por pedidos de prioridade baixa (imagens).
    active_low: usize,
    /// Esperando: (prioridade, ordem de chegada).
    waiting: Vec<(u8, u64)>,
}

/// Limite de conexões por host, com fila por prioridade.
#[derive(Default)]
pub struct Limiter {
    hosts: Mutex<(HashMap<String, Host>, u64)>,
    cv: Condvar,
}

/// Vaga de conexão; devolvida ao sair de escopo.
pub struct Permit<'a> {
    limiter: &'a Limiter,
    host: String,
    low: bool,
    /// Quanto esperou pela vaga.
    pub waited: Duration,
}

impl Limiter {
    pub fn acquire(&self, host: &str, priority: u8) -> Permit<'_> {
        let t0 = Instant::now();
        let mut g = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        g.1 += 1;
        let me = (priority, g.1);
        g.0.entry(host.to_string()).or_default().waiting.push(me);
        loop {
            let h = g.0.get_mut(host).expect("host registrado");
            // O melhor da fila: maior prioridade, depois quem chegou antes.
            let best = h
                .waiting
                .iter()
                .copied()
                .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
            let room = h.active < PER_HOST
                || (priority >= HIGH_PRIORITY
                    && h.active_low > 0
                    && h.active < PER_HOST + HIGH_EXTRA);
            if best == Some(me) && room {
                h.waiting.retain(|w| *w != me);
                h.active += 1;
                let low = priority < HIGH_PRIORITY;
                if low {
                    h.active_low += 1;
                }
                // Quem vem atrás talvez também caiba (vagas extras).
                self.cv.notify_all();
                return Permit {
                    limiter: self,
                    host: host.to_string(),
                    low,
                    waited: t0.elapsed(),
                };
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut g = self.limiter.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = g.0.get_mut(&self.host) {
            h.active -= 1;
            if self.low {
                h.active_low -= 1;
            }
            if h.active == 0 && h.waiting.is_empty() {
                g.0.remove(&self.host);
            }
        }
        self.limiter.cv.notify_all();
    }
}

/// Resposta crua de um salto.
pub struct Raw {
    pub status: u16,
    pub status_text: String,
    /// Nomes em minúsculas.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Quando o pedido saiu e a resposta terminou (ms Unix).
    pub request_time: i64,
    pub response_time: i64,
}

/// Envia um pedido e lê a resposta inteira. `headers` já tem tudo o que vai
/// no fio (o `ureq` acrescenta `User-Agent`, `Accept-Encoding` e `Host`).
pub fn send(
    agent: &Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<Raw, String> {
    let request_time = crate::date::now_ms();
    let mut b = http::Request::builder().method(method).uri(url);
    if let Some(map) = b.headers_mut() {
        for (k, v) in headers {
            if let (Ok(n), Ok(v)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_bytes(v.as_bytes()),
            ) {
                map.append(n, v);
            }
        }
    }
    let mut resp = match body {
        Some(bytes) => {
            let req = b.body(bytes.to_vec()).map_err(|e| e.to_string())?;
            let req = agent
                .configure_request(req)
                .timeout_global(Some(timeout))
                .build();
            agent.run(req)
        }
        None => {
            let req = b.body(()).map_err(|e| e.to_string())?;
            let req = agent
                .configure_request(req)
                .timeout_global(Some(timeout))
                .build();
            agent.run(req)
        }
    }
    .map_err(|e| e.to_string())?;
    let status = resp.status();
    let mut out_headers: Vec<(String, String)> = resp
        .headers()
        .iter()
        .map(|(k, v)| {
            (
                k.as_str().to_ascii_lowercase(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let mut body = if method == "HEAD" || status.as_u16() == 204 || status.as_u16() == 304 {
        Vec::new()
    } else {
        resp.body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(|e| e.to_string())?
    };
    // gzip e br o `ureq` já tirou (e apagou o cabeçalho); sobra `deflate`.
    let deflate = out_headers
        .iter()
        .any(|(k, v)| k == "content-encoding" && v.trim().eq_ignore_ascii_case("deflate"));
    if deflate && !body.is_empty() {
        body = inflate(&body)?;
        out_headers.retain(|(k, _)| k != "content-encoding" && k != "content-length");
    }
    Ok(Raw {
        status: status.as_u16(),
        status_text: status.canonical_reason().unwrap_or("").to_string(),
        headers: out_headers,
        body,
        request_time,
        response_time: crate::date::now_ms(),
    })
}

/// `Content-Encoding: deflate`: o padrão manda zlib (RFC 1950), mas há
/// servidores que mandam deflate cru (RFC 1951); os navegadores aceitam os
/// dois.
fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut out = Vec::new();
    let zlib = flate2::read::ZlibDecoder::new(data)
        .take(MAX_BODY)
        .read_to_end(&mut out);
    if zlib.is_ok() {
        return Ok(out);
    }
    out.clear();
    flate2::read::DeflateDecoder::new(data)
        .take(MAX_BODY)
        .read_to_end(&mut out)
        .map_err(|e| format!("deflate inválido: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn inflate_zlib_and_raw() {
        use std::io::Write;
        let text = b"rush rush rush rush rush";
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(text).unwrap();
        assert_eq!(inflate(&z.finish().unwrap()).unwrap(), text);
        let mut d = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        d.write_all(text).unwrap();
        assert_eq!(inflate(&d.finish().unwrap()).unwrap(), text);
    }
    use std::sync::Arc;

    #[test]
    fn limiter_caps_per_host_and_prefers_priority() {
        let lim = Arc::new(Limiter::default());
        let peak = Arc::new(AtomicUsize::new(0));
        let cur = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..20 {
                let (lim, peak, cur) = (lim.clone(), peak.clone(), cur.clone());
                s.spawn(move || {
                    let _p = lim.acquire("h:443", 0);
                    let n = cur.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(n, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(5));
                    cur.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(peak.load(Ordering::SeqCst), PER_HOST);
        // Com as 6 vagas tomadas por imagens, um script entra numa extra.
        let held: Vec<_> = (0..PER_HOST).map(|_| lim.acquire("i:443", 0)).collect();
        let p = lim.acquire("i:443", 4);
        assert!(p.waited < Duration::from_millis(50));
        drop(p);
        drop(held);
        assert!(lim.hosts.lock().unwrap().0.is_empty());
    }
}
