//! Rede do Rush.
//!
//! HTTP/1.1 via `ureq` (síncrono, sem runtime async) com o TLS nativo do
//! sistema operacional: SChannel no Windows, Security.framework no macOS e
//! OpenSSL no Linux. Os certificados são validados pelo repositório de
//! confiança do próprio sistema, que recebe as atualizações dele. Não há
//! criptografia própria nem opção para desligar a validação.
//!
//! Por cima do transporte, o que o navegador faz (ver ADR 0012):
//!
//! - o modelo de pedido do padrão Fetch ([`rush_engine::Request`]): método,
//!   cabeçalhos, corpo, credenciais, redirecionamentos (com a troca de
//!   método do 301/302/303), `Referer` com a política
//!   `strict-origin-when-cross-origin` e os `Sec-Fetch-*`;
//! - CORS ([`cors`]): pedidos simples, pré-voo com cache e bloqueio de
//!   respostas de outra origem sem `Access-Control-Allow-Origin`;
//! - cookies ([`cookies`]), aplicados a todo pedido e persistidos no perfil;
//! - cache HTTP ([`cache`]) em memória e em disco, com revalidação;
//! - no máximo 6 conexões por host, reaproveitadas (keep-alive), com fila
//!   por prioridade ([`http::Limiter`]).
//!
//! `RUSH_NET_LOG=1` registra cada salto: tempo, espera pela vaga de
//! conexão, status, bytes e se veio do cache. Valores de cookies nunca vão
//! para o log.

mod cache;
mod cookies;
mod cors;
mod date;
mod http;
mod psl;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rush_engine::{
    same_origin, CacheMode, Credentials, Destination, RedirectMode, Request, RequestMode, Resource,
    ResourceLoader, Response, ResponseType,
};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::Agent;
use url::Url;

pub use cache::CacheStats;
pub use psl::registrable_domain;

/// Redirecionamentos seguidos antes de desistir (o do Fetch).
const MAX_REDIRECTS: usize = 20;
/// `Accept-Language` do Chrome em português do Brasil.
const ACCEPT_LANGUAGE: &str = "pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7";
/// O que o `ureq` envia em `Accept-Encoding` (e decodifica sozinho).
const ACCEPT_ENCODING: &str = "gzip, deflate, br";
/// Intervalo mínimo entre gravações automáticas dos cookies.
const COOKIE_SAVE_EVERY: Duration = Duration::from_secs(2);

/// User-Agent no formato que os sites esperam, com o nome e a versão do Rush.
pub fn user_agent() -> String {
    format!(
        "Mozilla/5.0 ({}; {}) Rush/{}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        env!("CARGO_PKG_VERSION")
    )
}

/// `Accept` por destino, como o Chrome (sem AVIF, que o Rush não decodifica).
fn accept_for(d: Destination) -> &'static str {
    match d {
        Destination::Document => {
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,image/apng,*/*;q=0.8"
        }
        Destination::Style => "text/css,*/*;q=0.1",
        Destination::Image => "image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        _ => "*/*",
    }
}

/// Prazo total de um pedido por destino.
fn timeout_for(d: Destination) -> Duration {
    match d {
        Destination::Document => Duration::from_secs(30),
        Destination::Fetch => Duration::from_secs(60),
        _ => Duration::from_secs(12),
    }
}

/// Cabeçalhos que o autor não controla (Fetch: "forbidden request-header").
fn forbidden_header(name: &str) -> bool {
    rush_engine::forbidden_request_header(name)
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Site "com esquema" (esquema + domínio registrável) de uma URL/origem.
fn site_of(url: &str) -> Option<(String, String)> {
    let u = Url::parse(url).ok()?;
    let host = u.host_str()?;
    Some((u.scheme().to_string(), psl::registrable_domain(host)))
}

/// `Referer` pela política `strict-origin-when-cross-origin`.
fn referrer_value(referrer: Option<&str>, target: &Url) -> Option<String> {
    let mut r = Url::parse(referrer?).ok()?;
    if !matches!(r.scheme(), "http" | "https") {
        return None;
    }
    if r.scheme() == "https" && target.scheme() == "http" {
        return None;
    }
    r.set_fragment(None);
    let _ = r.set_username("");
    let _ = r.set_password(None);
    if r.origin() == target.origin() {
        Some(r.to_string())
    } else {
        Some(format!("{}/", r.origin().ascii_serialization()))
    }
}

/// Resposta servida por quem esperou um pedido idêntico em curso.
struct Pending {
    done: Mutex<Option<Result<Response, String>>>,
    cv: Condvar,
}

struct Inner {
    agent: Agent,
    limiter: http::Limiter,
    jar: Mutex<cookies::CookieJar>,
    cookie_file: Option<PathBuf>,
    last_save: Mutex<Instant>,
    cache: cache::HttpCache,
    preflight: cors::PreflightCache,
    inflight: Mutex<HashMap<String, Arc<Pending>>>,
    log: bool,
}

/// Carregador de rede. Clonar é barato e compartilha conexões, cookies e
/// cache (um por perfil).
#[derive(Clone)]
pub struct NetLoader {
    inner: Arc<Inner>,
}

impl Default for NetLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl NetLoader {
    /// Sem perfil: cookies e cache só em memória.
    pub fn new() -> Self {
        Self::build(None)
    }

    /// Com perfil em `dir`: `Cookies.txt` e a pasta `Cache`.
    pub fn with_profile(dir: impl Into<PathBuf>) -> Self {
        Self::build(Some(dir.into()))
    }

    fn build(profile: Option<PathBuf>) -> Self {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let agent: Agent = Agent::config_builder()
            .tls_config(tls)
            .user_agent(user_agent())
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .max_redirects(0)
            // Conexões vivas: as 6 por host e até 64 no total, por 90 s (o
            // padrão do ureq é 3 por host e 15 s, o que fazia cada leva de
            // imagens abrir conexões e handshakes TLS novos).
            .max_idle_connections(64)
            .max_idle_connections_per_host(http::PER_HOST)
            .max_idle_age(Duration::from_secs(90))
            .build()
            .into();
        let now = date::now_secs();
        let cookie_file = profile.as_ref().map(|p| p.join("Cookies.txt"));
        let jar = cookie_file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|t| cookies::CookieJar::load(&t, now))
            .unwrap_or_default();
        if let Some(p) = &profile {
            let _ = std::fs::create_dir_all(p);
        }
        NetLoader {
            inner: Arc::new(Inner {
                agent,
                limiter: http::Limiter::default(),
                jar: Mutex::new(jar),
                cookie_file,
                last_save: Mutex::new(Instant::now()),
                cache: cache::HttpCache::new(profile.map(|p| p.join("Cache"))),
                preflight: cors::PreflightCache::default(),
                inflight: Mutex::new(HashMap::new()),
                log: std::env::var_os("RUSH_NET_LOG").is_some_and(|v| v != "0"),
            }),
        }
    }

    /// Grava os cookies no perfil (se mudaram).
    pub fn flush(&self) {
        self.inner.save_cookies();
    }

    pub fn cache_stats(&self) -> CacheStats {
        self.inner.cache.stats()
    }

    /// Cookies guardados (sessão e persistentes).
    pub fn cookie_count(&self) -> usize {
        self.inner.jar().len()
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.save_cookies();
    }
}

/// Grava `text` em `path` de forma atômica (temporário + `rename`).
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

impl Inner {
    fn jar(&self) -> std::sync::MutexGuard<'_, cookies::CookieJar> {
        self.jar.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save_cookies(&self) {
        let Some(file) = &self.cookie_file else {
            return;
        };
        let text = {
            let mut jar = self.jar();
            if !jar.is_dirty() {
                return;
            }
            jar.serialize(date::now_secs())
        };
        if let Err(e) = write_atomic(file, &text) {
            eprintln!("[rede] não foi possível gravar os cookies: {e}");
        }
        *self.last_save.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    /// Grava os cookies se mudaram e já faz um tempo desde a última vez.
    fn maybe_save_cookies(&self) {
        if self.cookie_file.is_none() || !self.jar().is_dirty() {
            return;
        }
        let due = self
            .last_save
            .lock()
            .map_or(true, |t| t.elapsed() >= COOKIE_SAVE_EVERY);
        if due {
            self.save_cookies();
        }
    }

    fn log(&self, msg: &str) {
        if self.log {
            eprintln!("{msg}");
        }
    }

    /// Contexto dos cookies de um pedido.
    fn cookie_context(&self, req: &Request) -> cookies::Context {
        let same_site = match &req.origin {
            None => true,
            Some(o) => site_of(o).is_some() && site_of(o) == site_of(&req.url),
        };
        cookies::Context {
            http: true,
            same_site,
            top_level_nav: req.destination == Destination::Document
                && req.mode == RequestMode::Navigate,
            safe_method: req.method == "GET" || req.method == "HEAD",
        }
    }

    /// O pedido leva (e aceita) cookies?
    fn uses_cookies(req: &Request) -> bool {
        match req.credentials {
            Credentials::Omit => false,
            Credentials::SameOrigin => req
                .origin
                .as_deref()
                .map_or(true, |o| same_origin(o, &req.url)),
            Credentials::Include => true,
        }
    }

    /// Chave do cache: site de quem pediu + URL sem fragmento.
    fn cache_key(req: &Request) -> String {
        let url = req.url.split('#').next().unwrap_or(&req.url);
        let top = req
            .origin
            .as_deref()
            .and_then(site_of)
            .or_else(|| site_of(url))
            .map(|(s, d)| format!("{s}://{d}"))
            .unwrap_or_default();
        format!("{top} {url}")
    }

    /// Cabeçalhos que vão no fio para `cur` (fora os condicionais).
    fn wire_headers(
        &self,
        cur: &Request,
        url: &Url,
        origin_hdr: &str,
        tainted: bool,
    ) -> Vec<(String, String)> {
        let mut h: Vec<(String, String)> = cur
            .headers
            .iter()
            .filter(|(k, _)| !forbidden_header(k))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
            .collect();
        let has = |h: &[(String, String)], n: &str| h.iter().any(|(k, _)| k == n);
        if !has(&h, "accept") {
            h.push(("accept".into(), accept_for(cur.destination).into()));
        }
        if !has(&h, "accept-language") {
            h.push(("accept-language".into(), ACCEPT_LANGUAGE.into()));
        }
        // O `ureq` decodifica gzip e br; `deflate` é decodificado em `http::send`.
        h.push(("accept-encoding".into(), ACCEPT_ENCODING.into()));
        let unsafe_method = cur.method != "GET" && cur.method != "HEAD";
        if !origin_hdr.is_empty() && ((cur.mode == RequestMode::Cors && tainted) || unsafe_method) {
            h.push(("origin".into(), origin_hdr.into()));
        }
        if let Some(r) = referrer_value(cur.referrer.as_deref(), url) {
            h.push(("referer".into(), r));
        }
        if url.scheme() == "https" {
            let site = match &cur.origin {
                None => "none",
                Some(o) if same_origin(o, &cur.url) => "same-origin",
                Some(o) if site_of(o).is_some() && site_of(o) == site_of(&cur.url) => "same-site",
                Some(_) => "cross-site",
            };
            h.push(("sec-fetch-site".into(), site.into()));
            h.push(("sec-fetch-mode".into(), cur.mode.as_str().into()));
            h.push(("sec-fetch-dest".into(), cur.destination.as_str().into()));
        }
        if cur.destination == Destination::Document && cur.mode == RequestMode::Navigate {
            h.push(("upgrade-insecure-requests".into(), "1".into()));
        }
        if Self::uses_cookies(cur) {
            let ctx = self.cookie_context(cur);
            if let Some(c) = self.jar().get(url, ctx, date::now_secs()) {
                h.push(("cookie".into(), c));
            }
        }
        h
    }

    /// Valor de um cabeçalho do pedido para `Vary`.
    fn vary_value(wire: &[(String, String)], name: &str) -> String {
        match name {
            "accept-encoding" => ACCEPT_ENCODING.to_string(),
            "user-agent" => user_agent(),
            _ => wire
                .iter()
                .filter(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        }
    }

    /// Main fetch: redirecionamentos, CORS e tipo da resposta.
    fn http_fetch(&self, req: &Request) -> Result<Response, String> {
        let origin = req.origin.clone();
        let cross_now = |u: &str| origin.as_deref().is_some_and(|o| !same_origin(o, u));
        if req.mode == RequestMode::SameOrigin && cross_now(&req.url) {
            return Err(format!(
                "pedido same-origin para outra origem bloqueado: {}",
                req.url
            ));
        }
        let credentials = req.credentials == Credentials::Include;
        let mut cur = req.clone();
        let mut redirected = false;
        let mut tainted = false;
        let mut tainted_origin = false;
        for _ in 0..=MAX_REDIRECTS {
            if cross_now(&cur.url) {
                tainted = true;
            }
            let origin_hdr = match (&origin, tainted_origin) {
                (Some(_), true) => "null".to_string(),
                (Some(o), false) => o.clone(),
                (None, _) => String::new(),
            };
            let cors = cur.mode == RequestMode::Cors && tainted;
            if cors && cors::needs_preflight(&cur) {
                self.preflight(&cur, &origin_hdr, credentials)?;
            }
            let resp = self.fetch_hop(&cur, &origin_hdr, tainted)?;
            if cors {
                if let Err(e) = cors::check(&resp.headers, &origin_hdr, credentials) {
                    return Err(self.cors_blocked(req, &e));
                }
            }
            let location = if is_redirect(resp.status) {
                resp.header("location")
            } else {
                None
            };
            let Some(location) = location else {
                let mut resp = resp;
                resp.url = cur.url.clone();
                resp.redirected = redirected;
                resp.kind = if !tainted {
                    ResponseType::Basic
                } else if cur.mode == RequestMode::Cors {
                    resp.headers = cors::filter_exposed(&resp.headers, credentials);
                    ResponseType::Cors
                } else {
                    // O corpo fica (o motor usa imagens/CSS de outra
                    // origem); quem entrega ao JS esconde tudo.
                    ResponseType::Opaque
                };
                return Ok(resp);
            };
            match cur.redirect {
                RedirectMode::Error => {
                    return Err(format!("redirecionamento com redirect=error: {}", cur.url))
                }
                RedirectMode::Manual => {
                    return Ok(Response {
                        url: cur.url.clone(),
                        kind: ResponseType::OpaqueRedirect,
                        redirected,
                        ..Response::default()
                    })
                }
                RedirectMode::Follow => {}
            }
            let base = Url::parse(&cur.url).map_err(|e| e.to_string())?;
            let next = base
                .join(location.trim())
                .map_err(|e| format!("Location inválido ({e}): {location}"))?;
            if !matches!(next.scheme(), "http" | "https") {
                return Err(format!(
                    "redirecionamento para esquema não suportado: {next}"
                ));
            }
            if cors && (!next.username().is_empty() || next.password().is_some()) {
                return Err("redirecionamento CORS para URL com credenciais".into());
            }
            let next = next.to_string();
            if !same_origin(&next, &cur.url)
                && origin.as_deref().is_some_and(|o| !same_origin(o, &cur.url))
            {
                tainted_origin = true;
            }
            // Fetch 4.4, passo 12: 301/302 com POST e 303 (fora GET/HEAD)
            // viram GET sem corpo.
            if ((resp.status == 301 || resp.status == 302) && cur.method == "POST")
                || (resp.status == 303 && cur.method != "GET" && cur.method != "HEAD")
            {
                cur.method = "GET".into();
                cur.body = None;
                cur.headers.retain(|(k, _)| {
                    !matches!(
                        k.to_ascii_lowercase().as_str(),
                        "content-type"
                            | "content-encoding"
                            | "content-language"
                            | "content-location"
                    )
                });
            }
            if !same_origin(&next, &cur.url) {
                cur.headers
                    .retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
            }
            cur.url = next;
            redirected = true;
        }
        Err(format!("redirecionamentos demais: {}", req.url))
    }

    fn cors_blocked(&self, req: &Request, why: &str) -> String {
        let msg = format!(
            "CORS: acesso a '{}' a partir da origem '{}' bloqueado: {why}",
            req.url,
            req.origin.as_deref().unwrap_or("null")
        );
        self.log(&format!("[rede] {msg}"));
        msg
    }

    /// Pré-voo CORS (com cache).
    fn preflight(&self, req: &Request, origin_hdr: &str, credentials: bool) -> Result<(), String> {
        let now = date::now_secs();
        if self.preflight.covered(req, origin_hdr, credentials, now) {
            return Ok(());
        }
        let url = Url::parse(&req.url).map_err(|e| e.to_string())?;
        let mut h = vec![
            ("accept".to_string(), "*/*".to_string()),
            ("origin".to_string(), origin_hdr.to_string()),
            (
                "access-control-request-method".to_string(),
                req.method.clone(),
            ),
        ];
        let names = cors::unsafe_headers(req);
        if !names.is_empty() {
            h.push(("access-control-request-headers".into(), names.join(",")));
        }
        if let Some(r) = referrer_value(req.referrer.as_deref(), &url) {
            h.push(("referer".into(), r));
        }
        if url.scheme() == "https" {
            h.push(("sec-fetch-mode".into(), "cors".into()));
            h.push(("sec-fetch-dest".into(), "empty".into()));
        }
        let raw = self.send(req, &url, "OPTIONS", &h, None, "pré-voo")?;
        self.preflight
            .record(raw.status, &raw.headers, req, origin_hdr, credentials, now)
            .map_err(|e| self.cors_blocked(req, &e))
    }

    /// Um salto, passando pelo cache e juntando pedidos iguais em curso.
    fn fetch_hop(
        &self,
        cur: &Request,
        origin_hdr: &str,
        tainted: bool,
    ) -> Result<Response, String> {
        let url = Url::parse(&cur.url).map_err(|e| e.to_string())?;
        let wire = self.wire_headers(cur, &url, origin_hdr, tainted);
        let mut mode = cur.cache;
        let req_cc = cache::CacheControl::parse(
            cur.headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("cache-control"))
                .map(|(_, v)| v.as_str()),
        );
        let pragma_no_cache = cur
            .header("pragma")
            .is_some_and(|p| p.to_ascii_lowercase().contains("no-cache"));
        if req_cc.no_store {
            mode = CacheMode::NoStore;
        } else if mode == CacheMode::Default
            && (req_cc.no_cache || req_cc.max_age == Some(0) || pragma_no_cache)
        {
            mode = CacheMode::NoCache;
        }
        let cacheable = cur.method == "GET"
            && mode != CacheMode::NoStore
            && cur.header("authorization").is_none()
            && cur.header("range").is_none();
        if !cacheable {
            let r = self.network(cur, &url, &wire, None, None);
            // Métodos que mudam o recurso invalidam o que o cache tem dele.
            if matches!(cur.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE")
                && r.as_ref().is_ok_and(|r| r.status < 400)
            {
                let mut get = cur.clone();
                get.method = "GET".into();
                self.cache.remove(&Self::cache_key(&get));
            }
            return r;
        }
        let key = Self::cache_key(cur);
        let now = date::now_ms();
        let mut stale = None;
        if mode != CacheMode::Reload {
            let hit = self
                .cache
                .lookup(&key)
                .filter(|e| e.vary.iter().all(|(k, v)| Self::vary_value(&wire, k) == *v));
            if let Some(e) = hit {
                let fresh = cache::is_fresh(&e, now);
                if fresh && mode == CacheMode::Default
                    || matches!(mode, CacheMode::ForceCache | CacheMode::OnlyIfCached)
                {
                    self.cache.count_hit();
                    self.log(&format!(
                        "[rede]     0 ms  {} {}B  cache  {}",
                        e.status,
                        e.body.len(),
                        cur.url
                    ));
                    return Ok(entry_response(&e));
                }
                stale = Some(e);
            }
        }
        if mode == CacheMode::OnlyIfCached {
            return Err(format!("only-if-cached: fora do cache: {}", cur.url));
        }
        // Pedido igual em curso (ex.: a mesma folha pedida pelo motor e
        // pelo JS): espera a resposta dele em vez de buscar de novo.
        let coalesce = cur.headers.is_empty() && stale.is_none();
        if coalesce {
            let waiting = {
                let mut m = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
                match m.get(&key) {
                    Some(p) => Some(p.clone()),
                    None => {
                        m.insert(
                            key.clone(),
                            Arc::new(Pending {
                                done: Mutex::new(None),
                                cv: Condvar::new(),
                            }),
                        );
                        None
                    }
                }
            };
            if let Some(p) = waiting {
                let mut g = p.done.lock().unwrap_or_else(|e| e.into_inner());
                while g.is_none() {
                    g = p.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                }
                return g.clone().unwrap_or_else(|| Err("pedido perdido".into()));
            }
        }
        let r = self.network(cur, &url, &wire, Some(&key), stale);
        if coalesce {
            let p = self
                .inflight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            if let Some(p) = p {
                *p.done.lock().unwrap_or_else(|e| e.into_inner()) = Some(r.clone());
                p.cv.notify_all();
            }
        }
        r
    }

    /// Vai à rede (condicional se há entrada velha) e atualiza o cache.
    fn network(
        &self,
        cur: &Request,
        url: &Url,
        wire: &[(String, String)],
        key: Option<&str>,
        stale: Option<Arc<cache::Entry>>,
    ) -> Result<Response, String> {
        let mut headers = wire.to_vec();
        if let Some(e) = &stale {
            headers.extend(cache::validators(e));
        }
        let raw = self.send(cur, url, &cur.method, &headers, cur.body.as_deref(), "")?;
        if let (Some(e), 304) = (&stale, raw.status) {
            let mut updated = (**e).clone();
            for (k, v) in &raw.headers {
                if cache::keep_header(k)
                    && !matches!(k.as_str(), "content-length" | "content-encoding")
                {
                    updated.headers.retain(|(n, _)| n != k);
                    updated.headers.push((k.clone(), v.clone()));
                }
            }
            updated.request_time = raw.request_time;
            updated.response_time = raw.response_time;
            let e = self.cache.store(updated);
            self.cache.count_revalidated();
            return Ok(entry_response(&e));
        }
        let resp = Response {
            url: cur.url.clone(),
            status: raw.status,
            status_text: raw.status_text,
            headers: raw.headers,
            body: raw.body,
            ..Response::default()
        };
        if let Some(key) = key {
            self.cache.count_miss();
            if cache::storable(resp.status, &resp.headers, raw.response_time) {
                let vary: Vec<(String, String)> = resp
                    .header("vary")
                    .unwrap_or_default()
                    .split(',')
                    .map(|v| v.trim().to_ascii_lowercase())
                    .filter(|v| !v.is_empty())
                    .map(|v| {
                        let val = Self::vary_value(wire, &v);
                        (v, val)
                    })
                    .collect();
                self.cache.store(cache::Entry {
                    key: key.to_string(),
                    url: cur.url.clone(),
                    status: resp.status,
                    headers: resp
                        .headers
                        .iter()
                        .filter(|(k, _)| cache::keep_header(k))
                        .cloned()
                        .collect(),
                    vary,
                    request_time: raw.request_time,
                    response_time: raw.response_time,
                    body: resp.body.clone(),
                });
            } else if stale.is_some() {
                self.cache.remove(key);
            }
        }
        Ok(resp)
    }

    /// Envia pelo transporte, respeitando o limite por host; guarda os
    /// cookies da resposta e registra no log.
    fn send(
        &self,
        cur: &Request,
        url: &Url,
        method: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        tag: &str,
    ) -> Result<http::Raw, String> {
        let host = format!(
            "{}:{}",
            url.host_str().unwrap_or(""),
            url.port_or_known_default().unwrap_or(0)
        );
        let permit = self.limiter.acquire(&host, cur.destination.priority());
        let waited = permit.waited;
        let t0 = Instant::now();
        let r = http::send(
            &self.agent,
            method,
            url.as_str(),
            headers,
            body,
            timeout_for(cur.destination),
        );
        drop(permit);
        if self.log {
            let what = match &r {
                Ok(raw) => format!("{} {}B", raw.status, raw.body.len()),
                Err(e) => format!("erro: {e}"),
            };
            let wait = if waited.as_millis() > 0 {
                format!("  espera {} ms", waited.as_millis())
            } else {
                String::new()
            };
            let method = if method == "GET" {
                String::new()
            } else {
                format!("{method} ")
            };
            let conditional = headers
                .iter()
                .any(|(k, _)| k == "if-none-match" || k == "if-modified-since");
            let note = match (tag.is_empty(), conditional) {
                (false, _) => format!("  ({tag})"),
                (true, true) => "  (condicional)".to_string(),
                (true, false) => String::new(),
            };
            eprintln!(
                "[rede] {:>5} ms  {what}{wait}  {method}{url}{note}",
                t0.elapsed().as_millis()
            );
        }
        let raw = r?;
        if method != "OPTIONS" && Self::uses_cookies(cur) {
            let ctx = self.cookie_context(cur);
            let now = date::now_secs();
            let mut any = false;
            {
                let mut jar = self.jar();
                for (k, v) in &raw.headers {
                    if k == "set-cookie" {
                        any |= jar.set(url, v, ctx, now);
                    }
                }
            }
            if any {
                self.maybe_save_cookies();
            }
        }
        Ok(raw)
    }
}

/// Resposta a partir de uma entrada do cache.
fn entry_response(e: &cache::Entry) -> Response {
    Response {
        url: e.url.clone(),
        status: e.status,
        status_text: rush_engine::status_text(e.status).to_string(),
        headers: e.headers.clone(),
        body: e.body.clone(),
        from_cache: true,
        ..Response::default()
    }
}

fn file(url: &Url) -> Result<Resource, String> {
    let path = url
        .to_file_path()
        .map_err(|_| "caminho de arquivo inválido".to_string())?;
    if path.is_dir() {
        return Ok(Resource {
            url: url.to_string(),
            status: 200,
            content_type: "text/html".into(),
            body: directory_listing(&path).into_bytes(),
        });
    }
    let mut f = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let mut body = Vec::new();
    f.by_ref()
        .take(http::MAX_BODY)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let content_type = match ext.as_str() {
        "html" | "htm" | "xhtml" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "txt" | "md" | "rs" | "toml" | "log" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => "application/octet-stream",
    };
    Ok(Resource {
        url: url.to_string(),
        status: 200,
        content_type: content_type.into(),
        body,
    })
}

fn directory_listing(path: &std::path::Path) -> String {
    let mut names: Vec<(bool, String)> = std::fs::read_dir(path)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| {
                    (
                        e.path().is_dir(),
                        e.file_name().to_string_lossy().into_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    let mut html = format!(
        "<title>{}</title><h1>{}</h1><ul>",
        path.display(),
        path.display()
    );
    for (dir, n) in names {
        let href = if dir { format!("{n}/") } else { n.clone() };
        let esc = n.replace('&', "&amp;").replace('<', "&lt;");
        html.push_str(&format!(
            "<li><a href=\"{}\">{}{}</a></li>",
            href.replace('"', "%22"),
            esc,
            if dir { "/" } else { "" }
        ));
    }
    html.push_str("</ul>");
    html
}

impl ResourceLoader for NetLoader {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        let mut r = Request::get(url);
        r.mode = RequestMode::Navigate;
        self.request(&r).map(Response::into_resource)
    }

    fn fetch_subresource(&self, url: &str) -> Result<Resource, String> {
        let r = Request::subresource(url, Destination::Other, None);
        self.request(&r).map(Response::into_resource)
    }

    fn request(&self, req: &Request) -> Result<Response, String> {
        let parsed = Url::parse(&req.url).map_err(|e| format!("URL inválida: {e}"))?;
        match parsed.scheme() {
            "http" | "https" => self.inner.http_fetch(req),
            "file" => file(&parsed).map(Response::from_resource),
            other => Err(format!("esquema não suportado: {other}")),
        }
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        let href = href.trim();
        if href.starts_with("javascript:")
            || href.starts_with("mailto:")
            || href.starts_with("tel:")
        {
            return None;
        }
        let joined = match Url::parse(base) {
            Ok(b) => b.join(href).ok()?,
            Err(_) => Url::parse(href).ok()?,
        };
        Some(joined.to_string())
    }

    fn document_cookie(&self, url: &str) -> Option<String> {
        let u = Url::parse(url).ok()?;
        if !matches!(u.scheme(), "http" | "https") {
            return Some(String::new());
        }
        let c = self
            .inner
            .jar()
            .get(&u, cookies::Context::script(), date::now_secs());
        Some(c.unwrap_or_default())
    }

    fn set_document_cookie(&self, url: &str, cookie: &str) -> bool {
        let Ok(u) = Url::parse(url) else {
            return true;
        };
        if matches!(u.scheme(), "http" | "https") {
            let changed =
                self.inner
                    .jar()
                    .set(&u, cookie, cookies::Context::script(), date::now_secs());
            if changed {
                self.inner.maybe_save_cookies();
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_urls() {
        let n = NetLoader::new();
        assert_eq!(
            n.resolve("https://a.com/x/y.html", "../z.css").as_deref(),
            Some("https://a.com/z.css")
        );
        assert_eq!(
            n.resolve("https://a.com/x/", "//b.com/p").as_deref(),
            Some("https://b.com/p")
        );
        assert_eq!(n.resolve("https://a.com/", "javascript:void(0)"), None);
    }

    #[test]
    fn reads_local_files() {
        let dir = std::env::temp_dir().join("rush-net-test");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p.html");
        std::fs::write(&file, "<p>oi</p>").unwrap();
        let url = Url::from_file_path(&file).unwrap();
        let r = NetLoader::new().fetch(url.as_str()).unwrap();
        assert_eq!(r.content_type, "text/html");
        assert_eq!(r.body, b"<p>oi</p>");
    }

    #[test]
    fn referrer_policy() {
        let t = |s: &str| Url::parse(s).unwrap();
        assert_eq!(
            referrer_value(Some("https://a.com/p?q#f"), &t("https://a.com/x")).as_deref(),
            Some("https://a.com/p?q")
        );
        assert_eq!(
            referrer_value(Some("https://a.com/p?q"), &t("https://b.com/x")).as_deref(),
            Some("https://a.com/")
        );
        assert_eq!(
            referrer_value(Some("https://a.com/p"), &t("http://a.com/x")),
            None
        );
    }
}
