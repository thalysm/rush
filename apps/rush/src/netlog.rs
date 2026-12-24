//! Registro de rede de um processo de página, para a aba "Rede" das
//! ferramentas de desenvolvedor.
//!
//! Sempre ligado, mas barato: um anel com os últimos pedidos (método, URL,
//! tipo, estado, tamanho, tempos e cabeçalhos). Os corpos das respostas só
//! são guardados com o painel aberto (`detailed`) e com teto por resposta
//! e no total.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rush_engine::{Request, Response};

use crate::json::Json;

/// Pedidos guardados (os mais velhos saem).
const MAX_ENTRIES: usize = 500;
/// Corpo guardado por resposta e no total (com o painel aberto).
const MAX_BODY: usize = 2 << 20;
const MAX_BODIES: usize = 48 << 20;

struct Entry {
    id: u64,
    method: String,
    url: String,
    kind: &'static str,
    initiator: String,
    req_headers: Vec<(String, String)>,
    status: u16,
    status_text: String,
    mime: String,
    resp_headers: Vec<(String, String)>,
    size: u64,
    body: Option<Vec<u8>>,
    body_cut: bool,
    /// Início (ms desde 1970) e duração até a resposta e até o fim (ms).
    start: f64,
    t0: Instant,
    ttfb: Option<f64>,
    done: Option<f64>,
    error: Option<String>,
    from_cache: bool,
    from_sw: bool,
}

#[derive(Default)]
pub struct NetLog {
    entries: Mutex<VecDeque<Entry>>,
    next: AtomicU64,
    /// Painel aberto: guarda corpos.
    pub detailed: AtomicBool,
    /// "Desativar cache" do painel.
    pub no_cache: AtomicBool,
    /// Mudou desde a última leitura (para avisar o painel).
    pub changed: AtomicBool,
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// Tipo para o filtro do painel (como os do Chrome).
fn kind_of(req: &Request) -> &'static str {
    use rush_engine::Destination as D;
    match req.destination {
        D::Document | D::Iframe => "doc",
        D::Style => "css",
        D::Script => "js",
        D::Font => "font",
        D::Image => "img",
        D::Fetch | D::EventSource => "fetch",
        D::Other => "other",
    }
}

fn kind_from_mime(mime: &str) -> Option<&'static str> {
    let m = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    Some(match m.as_str() {
        "text/html" | "application/xhtml+xml" => "doc",
        "text/css" => "css",
        "text/javascript" | "application/javascript" | "application/x-javascript" => "js",
        m if m.starts_with("image/") => "img",
        m if m.starts_with("font/") || m.contains("font") => "font",
        m if m.starts_with("video/") || m.starts_with("audio/") => "media",
        "application/wasm" => "wasm",
        _ => return None,
    })
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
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

fn headers_json(h: &[(String, String)]) -> Json {
    Json::Arr(
        h.iter()
            .map(|(k, v)| Json::Arr(vec![Json::str(k.as_str()), Json::str(v.as_str())]))
            .collect(),
    )
}

impl NetLog {
    fn with(&self, id: u64, f: impl FnOnce(&mut Entry)) {
        if let Ok(mut l) = self.entries.lock() {
            if let Some(e) = l.iter_mut().rev().find(|e| e.id == id) {
                f(e);
            }
        }
        self.changed.store(true, Ordering::Relaxed);
    }

    fn push(&self, e: Entry) {
        if let Ok(mut l) = self.entries.lock() {
            if l.len() >= MAX_ENTRIES {
                l.pop_front();
            }
            l.push_back(e);
        }
        self.changed.store(true, Ordering::Relaxed);
    }

    /// Um pedido começou. `initiator`: o documento que pediu.
    pub fn begin(&self, req: &Request, initiator: Option<&str>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.push(Entry {
            id,
            method: req.method.clone(),
            url: req.url.chars().take(8192).collect(),
            kind: kind_of(req),
            initiator: initiator.unwrap_or("").chars().take(2048).collect(),
            req_headers: req.headers.clone(),
            status: 0,
            status_text: String::new(),
            mime: String::new(),
            resp_headers: Vec::new(),
            size: 0,
            body: None,
            body_cut: false,
            start: now_ms(),
            t0: Instant::now(),
            ttfb: None,
            done: None,
            error: None,
            from_cache: false,
            from_sw: false,
        });
        id
    }

    /// Chegaram o estado e os cabeçalhos.
    pub fn head(&self, id: u64, resp: &Response, from_sw: bool) {
        let detailed = self.detailed.load(Ordering::Relaxed);
        self.with(id, |e| {
            e.status = resp.status;
            e.status_text = resp.status_text.clone();
            e.resp_headers = resp.headers.clone();
            e.mime = resp
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            if matches!(e.kind, "fetch" | "other") {
                if let Some(k) = kind_from_mime(&e.mime) {
                    if k == "media" || k == "wasm" {
                        e.kind = k;
                    }
                }
            }
            e.from_cache = resp.from_cache;
            e.from_sw = from_sw;
            e.ttfb = Some(e.t0.elapsed().as_secs_f64() * 1000.0);
            if detailed {
                e.body = Some(Vec::new());
            }
        });
    }

    /// Um pedaço do corpo.
    pub fn data(&self, id: u64, chunk: &[u8]) {
        let total = self.body_bytes();
        self.with(id, |e| {
            e.size += chunk.len() as u64;
            if let Some(b) = e.body.as_mut() {
                let room = MAX_BODY
                    .saturating_sub(b.len())
                    .min(MAX_BODIES.saturating_sub(total));
                let take = chunk.len().min(room);
                b.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    e.body_cut = true;
                }
            }
        });
    }

    /// Terminou (com erro ou não).
    pub fn finish(&self, id: u64, error: Option<&str>) {
        self.with(id, |e| {
            e.done = Some(e.t0.elapsed().as_secs_f64() * 1000.0);
            e.error = error.map(|s| s.chars().take(500).collect());
        });
    }

    /// O documento principal (buscado pelo navegador, não pelo renderer).
    pub fn document(
        &self,
        url: &str,
        status: u16,
        mime: &str,
        size: usize,
        ms: f64,
        error: Option<&str>,
    ) {
        let mut req = Request::get(url);
        req.destination = rush_engine::Destination::Document;
        let id = self.begin(&req, None);
        self.with(id, |e| {
            e.status = status;
            e.mime = mime.to_string();
            e.size = size as u64;
            e.start -= ms;
            e.ttfb = Some(ms);
            e.done = Some(ms);
            e.error = error.map(str::to_string);
            if !mime.is_empty() {
                e.resp_headers = vec![("content-type".into(), mime.to_string())];
            }
        });
    }

    fn body_bytes(&self) -> usize {
        self.entries.lock().map_or(0, |l| {
            l.iter().map(|e| e.body.as_ref().map_or(0, Vec::len)).sum()
        })
    }

    pub fn clear(&self) {
        if let Ok(mut l) = self.entries.lock() {
            l.clear();
        }
        self.changed.store(true, Ordering::Relaxed);
    }

    /// Solta os corpos guardados (painel fechado).
    pub fn drop_bodies(&self) {
        if let Ok(mut l) = self.entries.lock() {
            for e in l.iter_mut() {
                e.body = None;
            }
        }
    }

    /// Lista resumida (JSON) dos pedidos.
    pub fn list(&self) -> Json {
        let Ok(l) = self.entries.lock() else {
            return Json::Arr(Vec::new());
        };
        Json::Arr(
            l.iter()
                .map(|e| {
                    let mut j = Json::obj();
                    j.put("id", e.id);
                    j.put("method", e.method.as_str());
                    j.put("url", e.url.as_str());
                    j.put("type", e.kind);
                    j.put("status", e.status as u64);
                    j.put("mime", e.mime.as_str());
                    j.put("size", e.size);
                    j.put("start", e.start);
                    j.put("ttfb", e.ttfb.map_or(Json::Null, Json::from));
                    j.put("time", e.done.map_or(Json::Null, Json::from));
                    j.put("initiator", e.initiator.as_str());
                    j.put("cache", e.from_cache);
                    j.put("sw", e.from_sw);
                    if let Some(err) = &e.error {
                        j.put("error", err.as_str());
                    }
                    j
                })
                .collect(),
        )
    }

    /// Detalhes de um pedido: cabeçalhos e corpo (texto, ou imagem em
    /// base64), se guardado.
    pub fn detail(&self, id: u64) -> Option<Json> {
        let l = self.entries.lock().ok()?;
        let e = l.iter().find(|e| e.id == id)?;
        let mut j = Json::obj();
        j.put("id", e.id);
        j.put("url", e.url.as_str());
        j.put("method", e.method.as_str());
        j.put("status", e.status as u64);
        j.put("statusText", e.status_text.as_str());
        j.put("mime", e.mime.as_str());
        j.put("requestHeaders", headers_json(&e.req_headers));
        j.put("responseHeaders", headers_json(&e.resp_headers));
        j.put("ttfb", e.ttfb.map_or(Json::Null, Json::from));
        j.put("time", e.done.map_or(Json::Null, Json::from));
        if let Some(b) = &e.body {
            let image = e.mime.starts_with("image/");
            if image {
                j.put("bodyBase64", base64(b));
            } else {
                j.put("body", String::from_utf8_lossy(b).into_owned());
            }
            j.put("bodyCut", e.body_cut);
        }
        Some(j)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_requests_and_bodies_only_when_detailed() {
        let log = NetLog::default();
        let mut req = Request::get("https://exemplo.test/a.css");
        req.destination = rush_engine::Destination::Style;
        let a = log.begin(&req, Some("https://exemplo.test/"));
        let resp = Response {
            url: req.url.clone(),
            status: 200,
            status_text: "OK".into(),
            headers: vec![("content-type".into(), "text/css".into())],
            ..Default::default()
        };
        log.head(a, &resp, false);
        log.data(a, b"p{}");
        log.finish(a, None);
        log.detailed.store(true, Ordering::Relaxed);
        let b = log.begin(&Request::get("https://exemplo.test/x.json"), None);
        log.head(b, &resp, false);
        log.data(b, b"{\"a\":1}");
        log.finish(b, None);
        let list = log.list().to_compact();
        assert!(list.contains("\"type\":\"css\""), "{list}");
        assert!(list.contains("\"size\":3"), "{list}");
        assert!(log.detail(a).unwrap().get("body").is_none());
        let d = log.detail(b).unwrap();
        assert_eq!(d.get_str("body"), Some("{\"a\":1}"));
        assert!(d.to_compact().contains("content-type"));
        assert_eq!(base64(b"oi!"), "b2kh");
        assert_eq!(base64(b"o"), "bw==");
        log.clear();
        assert_eq!(log.list().to_compact(), "[]");
    }
}
