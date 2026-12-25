//! Rede do Rush.
//!
//! Transporte próprio (ver ADR 0012): HTTP/1.1 ([`h1`]) e HTTP/2 ([`h2`],
//! com HPACK em [`hpack`]) sobre TCP com *happy eyeballs* e o TLS nativo
//! do sistema operacional (SChannel no Windows, Security.framework no
//! macOS e OpenSSL no Linux), com ALPN. Os certificados são validados pelo
//! repositório de confiança do próprio sistema. Não há criptografia própria
//! nem opção para desligar a validação.
//!
//! Por cima do transporte, o que o navegador faz:
//!
//! - o modelo de pedido do padrão Fetch ([`rush_engine::Request`]): método,
//!   cabeçalhos, corpo, credenciais, redirecionamentos (com a troca de
//!   método do 301/302/303), `Referer` com a política
//!   `strict-origin-when-cross-origin` e os `Sec-Fetch-*`;
//! - corpo em fluxo ([`ResourceLoader::request_streaming`]): os pedaços
//!   chegam a quem pediu à medida que chegam da rede;
//! - CORS ([`cors`]): pedidos simples, pré-voo com cache e bloqueio de
//!   respostas de outra origem sem `Access-Control-Allow-Origin`;
//! - cookies ([`cookies`]), aplicados a todo pedido e persistidos no perfil;
//! - cache HTTP ([`cache`]) em memória e em disco, com revalidação,
//!   `stale-while-revalidate` e intervalos (`Range`) servidos do cache;
//! - HSTS ([`hsts`]) e o proxy do sistema ([`proxy`]);
//! - WebSocket ([`ws`]).
//!
//! `RUSH_NET_LOG=1` registra cada salto: tempo, espera pela vaga de
//! conexão, status, bytes, protocolo e se veio do cache. Valores de
//! cookies nunca vão para o log. `RUSH_HTTP2=0` desliga o HTTP/2.

mod auth;
mod cache;
mod cancel;
pub mod certs;
mod conn;
mod cookies;
mod cors;
/// Content-Security-Policy, `integrity` e `nosniff`.
pub use rush_csp as csp;
mod date;
mod doh;
mod h1;
mod h2;
mod hpack;
mod hsts;
mod http;
mod prefs;
mod proxy;
mod psl;
pub mod tracking;
mod ws;

#[cfg(test)]
mod tests_local;

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use rush_engine::{
    same_origin, BodySink, CacheMode, Credentials, Destination, RedirectMode, Request, RequestMode,
    Resource, ResourceLoader, Response, ResponseType, SocketEvent, SocketHandle, SocketRequest,
};
use url::Url;

pub use auth::Challenge;
pub use cache::CacheStats;
pub use cancel::{Cancel, CANCELED};
pub use certs::CertInfo;
pub use doh::{parse_url as parse_doh_url, Doh};
pub use prefs::NetPrefs;
pub use psl::registrable_domain;

/// Redirecionamentos seguidos antes de desistir (o do Fetch).
const MAX_REDIRECTS: usize = 20;
/// `Accept-Language` do Chrome em português do Brasil.
const ACCEPT_LANGUAGE: &str = "pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7";
/// Codificações que o transporte decodifica.
const ACCEPT_ENCODING: &str = "gzip, deflate, br";
/// Intervalo mínimo entre gravações automáticas dos cookies.
const COOKIE_SAVE_EVERY: Duration = Duration::from_secs(2);
/// Corpo acumulado para o cache ao entregar em fluxo (acima disso, não
/// guarda).
const STREAM_CACHE_MAX: usize = 4 << 20;
/// Corpo de redirecionamento lido para reaproveitar a conexão.
const DRAIN_MAX: u64 = 64 * 1024;

/// User-Agent do Rush (o mesmo exposto no JS em `navigator.userAgent`).
/// Rush se apresenta como Rush: só os tokens de compatibilidade históricos
/// (`Mozilla/5.0`, `AppleWebKit ... like Gecko`), sem se passar por Chrome.
pub fn user_agent() -> String {
    let platform = match std::env::consts::OS {
        "windows" => "Windows NT 10.0; Win64; x64",
        "macos" => "Macintosh; Intel Mac OS X 10_15_7",
        _ => "X11; Linux x86_64",
    };
    format!(
        "Mozilla/5.0 ({platform}) AppleWebKit/537.36 (KHTML, like Gecko) Rush/{}",
        env!("CARGO_PKG_VERSION")
    )
}

/// `Accept` por destino, como o Chrome (sem AVIF, que o Rush não decodifica).
fn accept_for(d: Destination) -> &'static str {
    match d {
        Destination::Document | Destination::Iframe => {
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/webp,image/apng,*/*;q=0.8"
        }
        Destination::Style => "text/css,*/*;q=0.1",
        Destination::Image => "image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8",
        _ => "*/*",
    }
}

/// Prazos de um pedido por destino: até o cabeçalho da resposta, o de
/// "parado" (nenhum byte por N s) e o de desconfiar de uma conexão
/// reaproveitada (ver [`http`]). Folgados como os dos outros navegadores: uma
/// folha de estilo que demora ainda é melhor que a página sem ela.
fn clock_for(d: Destination) -> http::Clock {
    let (total, stall, probe) = match d {
        Destination::Document | Destination::Iframe => (300, 120, 10),
        // `fetch` pode ser uma consulta lenta ou *long polling*.
        Destination::Fetch | Destination::EventSource => (300, 300, 60),
        _ => (120, 60, 5),
    };
    let s = Duration::from_secs;
    http::Clock::new(s(total), s(stall)).with_probe(s(probe))
}

/// Cabeçalhos que o autor não controla (Fetch: "forbidden request-header").
fn forbidden_header(name: &str) -> bool {
    rush_engine::forbidden_request_header(name)
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Navegação da página inteira (e não de algo dentro dela)?
fn is_top_nav(req: &Request) -> bool {
    req.destination == Destination::Document && req.mode == RequestMode::Navigate
}

/// [`site_of`] em texto (`https://exemplo.com`; vazio se opaco).
fn site_key(url: &str) -> String {
    site_of(url)
        .map(|(s, d)| format!("{s}://{d}"))
        .unwrap_or_default()
}

/// Site "com esquema" (esquema + domínio registrável) de uma URL/origem.
fn site_of(url: &str) -> Option<(String, String)> {
    let u = Url::parse(url).ok()?;
    let host = u.host_str()?;
    let scheme = match u.scheme() {
        "ws" => "http",
        "wss" => "https",
        s => s,
    };
    Some((scheme.to_string(), psl::registrable_domain(host)))
}

/// `document.referrer` de um documento de `to` aberto por `from`.
pub fn referrer_for(from: &str, to: &str, policy: csp::Referrer) -> String {
    let to = Url::parse(to).ok();
    to.and_then(|to| referrer_value(Some(from), policy, &to))
        .unwrap_or_default()
}

/// `Referer` de um pedido (Referrer Policy § 8.3).
fn referrer_value(referrer: Option<&str>, policy: csp::Referrer, target: &Url) -> Option<String> {
    use csp::Referrer as P;
    let mut r = Url::parse(referrer?).ok()?;
    if !matches!(r.scheme(), "http" | "https") {
        return None;
    }
    let down = r.scheme() == "https" && target.scheme() == "http";
    let same = r.origin() == target.origin();
    let whole = match policy {
        P::NoReferrer => return None,
        P::NoReferrerWhenDowngrade | P::StrictOrigin | P::StrictOriginWhenCrossOrigin if down => {
            return None
        }
        P::SameOrigin if !same => return None,
        P::SameOrigin | P::NoReferrerWhenDowngrade | P::UnsafeUrl => true,
        P::Origin | P::StrictOrigin => false,
        P::OriginWhenCrossOrigin | P::StrictOriginWhenCrossOrigin => same,
    };
    r.set_fragment(None);
    let _ = r.set_username("");
    let _ = r.set_password(None);
    if whole {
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

impl Pending {
    fn wait(self: &Arc<Self>) -> Result<Response, String> {
        let me = self.clone();
        let _watch = cancel::watch(move || {
            drop(me.done.lock());
            me.cv.notify_all();
        });
        let mut g = self.done.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(r) = &*g {
                return r.clone();
            }
            if cancel::canceled() {
                return Err(CANCELED.into());
            }
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Opções do carregador.
#[derive(Clone, Debug)]
pub struct Options {
    /// Oferecer HTTP/2 por ALPN (padrão: sim; `RUSH_HTTP2=0` desliga).
    pub http2: bool,
    /// HTTP/2 sem TLS por conhecimento prévio em `http://` (para testes
    /// locais; RFC 9113, seção 3.3).
    pub h2c_prior_knowledge: bool,
    /// Usar o proxy do sistema (padrão: sim).
    pub system_proxy: bool,
    /// Um proxy fixo (`host:porta`) no lugar do do sistema (para testes
    /// locais).
    pub proxy: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            http2: true,
            h2c_prior_knowledge: false,
            system_proxy: true,
            proxy: None,
        }
    }
}

struct Inner {
    transport: http::Transport,
    jar: Mutex<cookies::CookieJar>,
    cookie_file: Option<PathBuf>,
    last_save: Mutex<Option<Instant>>,
    cache: cache::HttpCache,
    preflight: cors::PreflightCache,
    inflight: Mutex<HashMap<String, Arc<Pending>>>,
    hsts: hsts::Hsts,
    /// Revalidações por trás (`stale-while-revalidate`) em curso.
    revalidating: Mutex<HashSet<String>>,
    /// A si mesmo, para as threads de revalidação.
    me: OnceLock<Weak<Inner>>,
    log: bool,
    /// Idiomas, sinais de privacidade e cookies de terceiros.
    prefs: std::sync::RwLock<NetPrefs>,
    /// Quem confere cada redirecionamento (o bloqueador de conteúdo).
    redirect_check: OnceLock<RedirectCheck>,
    /// Logins HTTP da sessão.
    logins: auth::Store,
}

/// Login que um servidor ou o proxy pediu ([`NetLoader::login_wanted`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginAsk {
    /// Quem vai receber: a origem do endereço ou, do proxy, `host:porta`.
    pub place: String,
    pub proxy: bool,
    /// O nome e a senha vão cifrados pela rede.
    pub secure: bool,
    pub challenge: Challenge,
}

/// Recebe o pedido já com o endereço novo; `Err` cancela.
pub type RedirectCheck = Box<dyn Fn(&Request) -> Result<(), String> + Send + Sync>;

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
        Self::with_options(None, Options::default())
    }

    /// Com perfil em `dir`: `Cookies.txt`, `HSTS.txt` e a pasta `Cache`.
    pub fn with_profile(dir: impl Into<PathBuf>) -> Self {
        Self::with_options(Some(dir.into()), Options::default())
    }

    pub fn with_options(profile: Option<PathBuf>, opts: Options) -> Self {
        let log = std::env::var_os("RUSH_NET_LOG").is_some_and(|v| v != "0");
        let fixed = opts.proxy.as_deref().and_then(proxy::parse_addr);
        let proxy = if fixed.is_some() {
            proxy::ProxyConfig {
                http: fixed.clone(),
                https: fixed,
                bypass: Vec::new(),
            }
        } else if opts.system_proxy {
            proxy::ProxyConfig::from_system(log)
        } else {
            proxy::ProxyConfig::default()
        };
        let mut transport = http::Transport::new(proxy, log);
        transport.http2 &= opts.http2;
        transport.h2c = opts.h2c_prior_knowledge;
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
        let inner = Arc::new(Inner {
            transport,
            jar: Mutex::new(jar),
            cookie_file,
            last_save: Mutex::new(None),
            hsts: hsts::Hsts::new(profile.as_ref().map(|p| p.join("HSTS.txt")), now),
            cache: cache::HttpCache::new(profile.map(|p| p.join("Cache"))),
            preflight: cors::PreflightCache::default(),
            inflight: Mutex::new(HashMap::new()),
            revalidating: Mutex::new(HashSet::new()),
            me: OnceLock::new(),
            log,
            prefs: std::sync::RwLock::new(NetPrefs::default()),
            redirect_check: OnceLock::new(),
            logins: auth::Store::default(),
        });
        let _ = inner.me.set(Arc::downgrade(&inner));
        NetLoader { inner }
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

    /// Abre a conexão (DNS, TCP e TLS) de um endereço que deve ser pedido
    /// logo em seguida. Nada é pedido; bloqueia até conectar ou falhar.
    pub fn preconnect(&self, url: &str) {
        if let Ok(u) = Url::parse(url) {
            self.inner
                .transport
                .preconnect(&u, clock_for(Destination::Document));
        }
    }

    /// A resposta de `url` pede um login? O 407 só vale vindo de um proxy
    /// em uso: um site não pode pedir em nome dele.
    pub fn login_wanted(
        &self,
        url: &str,
        status: u16,
        headers: &[(String, String)],
    ) -> Option<LoginAsk> {
        match status {
            401 => Some(LoginAsk {
                place: rush_engine::origin_of(url)?,
                proxy: false,
                secure: url.starts_with("https://"),
                challenge: auth::challenge(headers, "www-authenticate")?,
            }),
            407 if url.starts_with("http://") => {
                self.proxy_login(url, auth::challenge(headers, "proxy-authenticate")?)
            }
            _ => None,
        }
    }

    /// O mesmo para um túnel que o proxy não abriu (o erro da busca).
    pub fn login_wanted_by_tunnel(&self, url: &str, error: &str) -> Option<LoginAsk> {
        let asks = error.strip_prefix(conn::PROXY_LOGIN)?;
        let h = [("proxy-authenticate".to_string(), asks.to_string())];
        self.proxy_login(url, auth::challenge(&h, "proxy-authenticate")?)
    }

    fn proxy_login(&self, url: &str, challenge: Challenge) -> Option<LoginAsk> {
        let p = self.inner.transport.proxy_for(&Url::parse(url).ok()?)?;
        Some(LoginAsk {
            place: p.name(),
            proxy: true,
            secure: false,
            challenge,
        })
    }

    /// Guarda, até o navegador fechar, o que a pessoa respondeu a `ask` para
    /// `url`: só a origem dele (ou o proxy) recebe.
    pub fn set_login(&self, url: &str, ask: &LoginAsk, user: &str, password: &str) {
        let Challenge::Basic(realm) = &ask.challenge else {
            return;
        };
        let header = auth::basic(user, password);
        if ask.proxy {
            let mut l = self
                .inner
                .transport
                .proxy_logins
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            l.insert(ask.place.clone(), header);
        } else if rush_engine::origin_of(url).as_ref() == Some(&ask.place) {
            self.inner.logins.set(url, realm, header);
        }
    }

    /// Certificado da última conexão TLS com `host` (painel do site).
    pub fn cert_info(&self, host: &str) -> Option<CertInfo> {
        certs::info_for(host)
    }

    /// "Continuar mesmo assim" na página de erro de certificado: aceita o
    /// certificado inválido de `host` até o navegador fechar.
    pub fn allow_invalid_cert(&self, host: &str) {
        certs::allow_invalid(host);
    }

    /// Cookies do site de `host` (o domínio registrável e os subdomínios).
    pub fn cookies_for_site(&self, host: &str) -> Vec<CookieInfo> {
        let site = site_of_host(host);
        self.inner
            .jar()
            .list()
            .iter()
            // (Os que ele guardou dentro de outros sites não valem aqui.)
            .filter(|c| in_site(&c.domain, &site) && own_partition(c, &site))
            .map(|c| CookieInfo {
                name: c.name.clone(),
                value: c.value.clone(),
                domain: c.domain.clone(),
                path: c.path.clone(),
                expires: c.expires,
                secure: c.secure,
                http_only: c.http_only,
                host_only: c.host_only,
                same_site: match c.same_site {
                    cookies::SameSite::Unspecified => "",
                    cookies::SameSite::None => "None",
                    cookies::SameSite::Lax => "Lax",
                    cookies::SameSite::Strict => "Strict",
                },
            })
            .collect()
    }

    /// Apaga um cookie. `true` se ele existia.
    pub fn delete_cookie(&self, name: &str, domain: &str, path: &str) -> bool {
        let n = self
            .inner
            .jar()
            .remove_where(|c| same_cookie(c, name, domain, path));
        if n > 0 {
            self.inner.save_cookies();
        }
        n > 0
    }

    /// Cria ou troca um cookie pelas ferramentas de desenvolvedor, com as
    /// mesmas regras de um `Set-Cookie` recebido de `url`. `old` é a chave
    /// `(nome, domínio, caminho)` do cookie editado, que só sai se o novo
    /// for aceito.
    pub fn edit_cookie(
        &self,
        url: &str,
        old: Option<(&str, &str, &str)>,
        c: &CookieInfo,
    ) -> Result<(), String> {
        let u = Url::parse(url).map_err(|_| "endereço inválido")?;
        let bad = |s: &str| s.contains(|ch: char| ch == ';' || ch.is_control());
        if c.name.is_empty()
            || c.name.contains('=')
            || [&c.name, &c.value, &c.domain, &c.path]
                .into_iter()
                .any(|s| bad(s))
        {
            return Err("nome ou valor com caracteres não aceitos em cookies".into());
        }
        let mut h = format!("{}={}; Path={}", c.name, c.value, c.path);
        if !c.host_only {
            h.push_str(&format!("; Domain={}", c.domain));
        }
        let now = date::now_secs();
        if let Some(t) = c.expires {
            h.push_str(&format!("; Max-Age={}", t.saturating_sub(now)));
        }
        if c.secure {
            h.push_str("; Secure");
        }
        if c.http_only {
            h.push_str("; HttpOnly");
        }
        if !c.same_site.is_empty() {
            h.push_str(&format!("; SameSite={}", c.same_site));
        }
        let top = site_key(url);
        let ctx = cookies::Context {
            http: true,
            ..cookies::Context::script(&top)
        };
        {
            let mut jar = self.inner.jar();
            let partitioned = old.is_some_and(|(name, domain, path)| {
                jar.list()
                    .iter()
                    .any(|k| !k.partition.is_empty() && same_cookie(k, name, domain, path))
            });
            if partitioned {
                h.push_str("; Partitioned");
            }
            if !jar.set(&u, &h, ctx, now) && !c.expires.is_some_and(|t| t <= now) {
                return Err("o cookie foi recusado pelas regras do site                      (domínio, Secure ou SameSite)"
                    .into());
            }
            if let Some((name, domain, path)) = old {
                let domain_now = if c.host_only {
                    u.host_str().unwrap_or("").to_ascii_lowercase()
                } else {
                    c.domain.trim_start_matches('.').to_ascii_lowercase()
                };
                if (name, domain, path) != (&*c.name, &*domain_now, &*c.path) {
                    jar.remove_where(|k| same_cookie(k, name, domain, path));
                }
            }
        }
        self.inner.save_cookies();
        Ok(())
    }

    /// Apaga cookies criados desde `since_ms` (ms Unix; todos se `None`),
    /// só do site de `host` se houver (com os que terceiros guardaram dentro
    /// dele). Devolve quantos saíram.
    pub fn clear_cookies_where(&self, since_ms: Option<i64>, host: Option<&str>) -> usize {
        // Sair dos sites é sair também dos logins HTTP (não guardam a hora
        // nem valem para depois de fechar: saem todos).
        self.inner.logins.clear();
        let site = host.map(site_of_host);
        let n = self.inner.jar().remove_where(|c| {
            since_ms.map_or(true, |t| c.creation >= t)
                && site
                    .as_deref()
                    .map_or(true, |s| in_site(&c.domain, s) || partition_of(c, s))
        });
        if n > 0 {
            self.inner.save_cookies();
        }
        n
    }

    /// Apaga o cache HTTP gravado ou usado desde `since_ms` (todo se
    /// `None`), só do site de `host` se houver.
    pub fn clear_cache_where(&self, since_ms: Option<i64>, host: Option<&str>) -> usize {
        let site = host.map(site_of_host);
        self.inner
            .cache
            .clear_where(since_ms, &|url: &str| match &site {
                None => true,
                Some(s) => Url::parse(url)
                    .ok()
                    .and_then(|u| u.host_str().map(|h| in_site(h, s)))
                    .unwrap_or(false),
            })
    }

    /// Troca as preferências de privacidade (valem para os próximos pedidos).
    pub fn set_prefs(&self, p: NetPrefs) {
        self.inner.transport.set_doh(p.doh.clone());
        *self.inner.prefs.write().unwrap_or_else(|e| e.into_inner()) = p;
    }

    /// Confere cada redirecionamento antes de segui-lo (uma vez só: o
    /// segundo registro é ignorado).
    pub fn set_redirect_check(
        &self,
        f: impl Fn(&Request) -> Result<(), String> + Send + Sync + 'static,
    ) {
        let _ = self.inner.redirect_check.set(Box::new(f));
    }

    pub fn prefs(&self) -> NetPrefs {
        self.inner.prefs()
    }

    /// Apaga todos os cookies (e o arquivo do perfil, na próxima gravação).
    pub fn clear_cookies(&self) {
        self.inner.logins.clear();
        self.inner.jar().clear();
        self.inner.save_cookies();
    }

    /// Código pronto de um script, guardado por [`NetLoader::store_code`].
    /// Fica no cache HTTP: mesmo limite, mesma limpeza, e na memória numa
    /// janela privada.
    pub fn stored_code(&self, at: &CodeScope, key: &str) -> Option<Vec<u8>> {
        let e = self.inner.cache.lookup(&at.key(key))?;
        Some(e.body.clone())
    }

    pub fn store_code(&self, at: &CodeScope, key: &str, code: Vec<u8>) {
        let now = date::now_ms();
        self.inner.cache.store(cache::Entry {
            key: at.key(key),
            url: format!("{}/", at.origin),
            status: 200,
            request_time: now,
            response_time: now,
            body: code,
            ..Default::default()
        });
    }

    /// Esvazia o cache HTTP (memória e disco).
    pub fn clear_cache(&self) {
        self.inner.cache.clear();
    }
}

/// De quem é um código pronto: o site da aba e a origem do documento. Um
/// quadro de outra origem não alcança o do site em volta.
#[derive(Clone, Debug)]
pub struct CodeScope {
    /// Endereço do documento da aba.
    pub top: String,
    pub origin: String,
}

impl CodeScope {
    fn key(&self, key: &str) -> String {
        let (scheme, site) = site_of(&self.top).unwrap_or_default();
        format!("{scheme}://{site} rush-code:{}:{key}", self.origin)
    }
}

/// Resumo de um cookie para a interface (sem o valor).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookieInfo {
    pub name: String,
    /// Valor (para as ferramentas de desenvolvedor).
    pub value: String,
    pub domain: String,
    pub path: String,
    /// Segundos Unix; `None` para cookie de sessão.
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    /// Sem `Domain`: só vai ao próprio host.
    pub host_only: bool,
    /// `"Strict"`, `"Lax"`, `"None"` ou vazio (sem o atributo).
    pub same_site: &'static str,
}

/// Site (domínio registrável) de um host; IPs e `localhost` ficam iguais.
/// `host` faz parte do site de `of` (o mesmo domínio registrável)?
pub fn host_in_site(host: &str, of: &str) -> bool {
    in_site(host, &site_of_host(of))
}

fn site_of_host(host: &str) -> String {
    let h = host.trim().trim_start_matches('.').to_ascii_lowercase();
    if psl::is_ip(&h) || !h.contains('.') {
        return h;
    }
    let r = psl::registrable_domain(&h);
    if r.is_empty() {
        h
    } else {
        r
    }
}

/// `domain` é o próprio site ou um subdomínio dele.
/// O cookie fica na partição do site?
fn partition_of(c: &cookies::Cookie, site: &str) -> bool {
    c.partition
        .split_once("://")
        .is_some_and(|(_, host)| host == site)
}

/// Cookie comum, ou particionado dentro do próprio site.
fn own_partition(c: &cookies::Cookie, site: &str) -> bool {
    c.partition.is_empty() || partition_of(c, site)
}

/// O cookie que o próprio site vê com essa chave.
fn same_cookie(c: &cookies::Cookie, name: &str, domain: &str, path: &str) -> bool {
    c.name == name
        && c.domain == domain
        && c.path == path
        && own_partition(c, &site_of_host(domain))
}

fn in_site(domain: &str, site: &str) -> bool {
    let d = domain.trim_start_matches('.').to_ascii_lowercase();
    d == site || d.ends_with(&format!(".{site}"))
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

/// Linha do log de uma resposta, completada quando o corpo termina.
struct LogNote {
    t0: Instant,
    /// Com `{corpo}` no lugar dos bytes (ou do erro).
    line: String,
    /// `RUSH_NET_LOG=2` e status de erro: imprime o começo do corpo.
    dump: bool,
}

/// `RUSH_NET_LOG=2`: além da linha, mostra corpos de pedidos e de erros.
fn verbose_log() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| std::env::var_os("RUSH_NET_LOG").is_some_and(|v| v == "2"))
}

/// Bytes em hexadecimal, para o log detalhado.
fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Começo legível de um corpo, para o log detalhado.
fn preview(b: &[u8]) -> String {
    let n = b.len().min(1500);
    String::from_utf8_lossy(&b[..n])
        .chars()
        .map(|c| if c.is_control() { '·' } else { c })
        .collect()
}

/// Corpo de uma resposta ainda por entregar.
enum Src {
    /// Já inteiro (cache, 304 revalidado, redirecionamento manual).
    Ready(Vec<u8>),
    /// Da rede, em fluxo; `store` é a entrada a gravar no cache quando o
    /// corpo terminar.
    Net {
        body: http::Body,
        store: Option<Box<cache::Entry>>,
        log: Option<LogNote>,
    },
}

/// Uma resposta com o corpo por ler.
/// `X-Content-Type-Options: nosniff`: a resposta é do tipo que o pedido usa?
fn sniffs(req: &Request, resp: &Response) -> Result<(), String> {
    let kind = match req.destination {
        Destination::Style => csp::Kind::Style,
        Destination::Script => csp::Kind::Script,
        _ => return Ok(()),
    };
    let head = |k: &str| resp.header(k).unwrap_or_default();
    let ty = head("content-type");
    match csp::nosniff_ok(kind, &head("x-content-type-options"), &ty) {
        true => Ok(()),
        false => Err(format!("{}: o tipo '{ty}' não serve (nosniff)", req.url)),
    }
}

struct Fetched {
    resp: Response,
    src: Src,
}

impl Fetched {
    /// Resposta já inteira.
    fn ready(mut resp: Response) -> Fetched {
        let b = std::mem::take(&mut resp.body);
        Fetched {
            resp,
            src: Src::Ready(b),
        }
    }

    /// Lê o corpo inteiro.
    fn into_response(self, inner: &Inner) -> Result<Response, String> {
        let mut resp = self.resp;
        match self.src {
            Src::Ready(b) => resp.body = b,
            Src::Net {
                mut body,
                store,
                log,
            } => {
                let r = body.read_all();
                if let (Some(n), Ok(b)) = (log.as_ref(), r.as_ref()) {
                    if n.dump {
                        eprintln!("[rede]   corpo da resposta: {}", preview(b));
                    }
                }
                inner.log_body(log, &r.as_ref().map(Vec::len).map_err(String::clone));
                resp.body = r?;
                if let Some(mut e) = store {
                    e.body = resp.body.clone();
                    inner.cache.store(*e);
                }
            }
        }
        Ok(resp)
    }

    /// Entrega o cabeçalho e os pedaços a `sink` à medida que chegam.
    fn stream(self, inner: &Inner, sink: &mut dyn BodySink) -> Result<(), String> {
        let resp = self.resp;
        match self.src {
            Src::Ready(b) => {
                if sink.head(&resp) && !b.is_empty() {
                    sink.data(&b);
                }
                Ok(())
            }
            Src::Net {
                mut body,
                mut store,
                log,
            } => {
                if !sink.head(&resp) {
                    inner.log_body(log, &Err("cancelado".into()));
                    return Ok(());
                }
                let mut acc = Vec::new();
                let mut buf = vec![0u8; 64 * 1024];
                let mut dump = log.as_ref().is_some_and(|n| n.dump);
                let mut first = log.is_some() && verbose_log();
                let mut acc_seen = 0usize;
                loop {
                    match body.read_chunk(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            // Respostas binárias pequenas (protocolos como o
                            // SABR do YouTube): em hexadecimal.
                            if first && acc_seen + n < 512 && !dump {
                                eprintln!(
                                    "[rede]   corpo da resposta (+{n} B): {}",
                                    hex(&buf[..n])
                                );
                            } else {
                                first = false;
                            }
                            acc_seen += n;
                            if dump {
                                eprintln!("[rede]   corpo da resposta: {}", preview(&buf[..n]));
                                dump = false;
                            }
                            if store.is_some() {
                                if acc.len() + n > STREAM_CACHE_MAX {
                                    store = None;
                                    acc = Vec::new();
                                } else {
                                    acc.extend_from_slice(&buf[..n]);
                                }
                            }
                            if !sink.data(&buf[..n]) {
                                // Cancelado: a conexão HTTP/1.1 fecha com o
                                // corpo; no HTTP/2 o fluxo leva RST_STREAM.
                                inner.log_body(log, &Err("cancelado".into()));
                                return Ok(());
                            }
                        }
                        Err(e) => {
                            inner.log_body(log, &Err(e.clone()));
                            return Err(e);
                        }
                    }
                }
                inner.log_body(log, &Ok(body.bytes as usize));
                if let Some(mut e) = store {
                    e.body = acc;
                    inner.cache.store(*e);
                }
                Ok(())
            }
        }
    }

    /// Descarta o corpo (redirecionamentos, pré-voos, 304); lê um pouco
    /// para a conexão HTTP/1.1 poder voltar ao grupo.
    fn discard(self, inner: &Inner) {
        if let Src::Net { mut body, log, .. } = self.src {
            let mut buf = vec![0u8; 16 * 1024];
            let mut r = Ok(0);
            while body.bytes < DRAIN_MAX {
                match body.read_chunk(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => r = Ok(body.bytes as usize),
                    Err(e) => {
                        r = Err(e);
                        break;
                    }
                }
            }
            inner.log_body(log, &r);
        }
    }
}

/// O que [`Inner::send`] devolve: a resposta em fluxo e os tempos do
/// pedido e da resposta (para a idade no cache).
struct Sent {
    fetched: Fetched,
    request_time: i64,
    response_time: i64,
}

impl Inner {
    fn jar(&self) -> std::sync::MutexGuard<'_, cookies::CookieJar> {
        self.jar.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn prefs(&self) -> NetPrefs {
        self.prefs
            .read()
            .map_or_else(|e| e.into_inner().clone(), |p| p.clone())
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
        *self.last_save.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    /// Grava os cookies se mudaram e já faz um tempo desde a última vez.
    fn maybe_save_cookies(&self) {
        if self.cookie_file.is_none() || !self.jar().is_dirty() {
            return;
        }
        let due = self.last_save.lock().map_or(true, |t| {
            t.map_or(true, |prev| prev.elapsed() >= COOKIE_SAVE_EVERY)
        });
        if due {
            self.save_cookies();
        }
    }

    fn log(&self, msg: &str) {
        if self.log {
            eprintln!("{msg}");
        }
    }

    fn log_body(&self, note: Option<LogNote>, r: &Result<usize, String>) {
        let Some(n) = note else {
            return;
        };
        let what = match r {
            Ok(b) => format!("{b}B"),
            Err(e) => format!("corpo: {e}"),
        };
        eprintln!(
            "[rede] {:>5} ms  {}",
            n.t0.elapsed().as_millis(),
            n.line.replace("{corpo}", &what)
        );
    }

    /// Contexto dos cookies de um pedido.
    fn cookie_context<'a>(&self, req: &Request, top: &'a str) -> cookies::Context<'a> {
        let top_level_nav = is_top_nav(req);
        let same = |o: &String| site_of(o).is_some() && site_of(o) == site_of(&req.url);
        // Num quadro, o site do topo também conta: uma página estranha que
        // embute o site não pode usar a sessão `SameSite` dele.
        let same_site =
            req.origin.as_ref().map_or(true, same) && req.top_site.as_ref().map_or(true, same);
        cookies::Context {
            http: true,
            same_site,
            top_level_nav,
            safe_method: req.method == "GET" || req.method == "HEAD",
            top,
            plain: if same_site || top_level_nav {
                cookies::Plain::Allow
            } else {
                match self.prefs.read() {
                    Ok(p) if p.block_third_party_cookies => cookies::Plain::Block,
                    Ok(p) if p.isolate_third_party_cookies => cookies::Plain::Isolate,
                    _ => cookies::Plain::Allow,
                }
            },
        }
    }

    /// Site da página aberta (`https://exemplo.com`), dono das partições de
    /// cookies: numa navegação, o de destino; num quadro, o da página em
    /// volta ([`Request::top_site`]).
    fn top_site(req: &Request) -> String {
        match req.top_site.as_deref().or(req.origin.as_deref()) {
            Some(o) if !is_top_nav(req) => site_key(o),
            _ => site_key(&req.url),
        }
    }

    /// O pedido leva (e aceita) cookies?
    fn uses_cookies(&self, req: &Request) -> bool {
        match req.credentials {
            Credentials::Omit => false,
            Credentials::SameOrigin => req
                .origin
                .as_deref()
                .map_or(true, |o| same_origin(o, &req.url)),
            Credentials::Include => true,
        }
    }

    /// Guarda os `Set-Cookie` de uma resposta.
    fn take_cookies(&self, req: &Request, url: &Url, headers: &[(String, String)]) {
        let top = Self::top_site(req);
        let ctx = self.cookie_context(req, &top);
        let now = date::now_secs();
        let mut any = false;
        {
            let mut jar = self.jar();
            for (k, v) in headers {
                if k == "set-cookie" {
                    any |= jar.set(url, v, ctx, now);
                }
            }
        }
        if any {
            self.maybe_save_cookies();
        }
    }

    /// Chave do cache: site de quem pediu + URL sem fragmento.
    fn cache_key(req: &Request) -> String {
        let url = req.url.split('#').next().unwrap_or(&req.url);
        let top = req
            .top_site
            .as_deref()
            .or(req.origin.as_deref())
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
        h.push(("user-agent".into(), user_agent()));
        if !has(&h, "accept") {
            h.push(("accept".into(), accept_for(cur.destination).into()));
        }
        let prefs = self.prefs();
        if !has(&h, "accept-language") {
            let lang = if prefs::header_safe(&prefs.accept_language) {
                prefs.accept_language.as_str()
            } else {
                ACCEPT_LANGUAGE
            };
            h.push(("accept-language".into(), lang.into()));
        }
        if prefs.gpc {
            h.push(("sec-gpc".into(), "1".into()));
        }
        if prefs.dnt {
            h.push(("dnt".into(), "1".into()));
        }
        // Quem não quer o que está guardado avisa também os caches do caminho
        // (Fetch, "HTTP-network-or-cache fetch").
        if matches!(cur.cache, CacheMode::NoStore | CacheMode::Reload) {
            for name in ["pragma", "cache-control"] {
                if !has(&h, name) {
                    h.push((name.into(), "no-cache".into()));
                }
            }
        }
        // Intervalos de bytes valem sobre o corpo sem compressão (como o
        // Chrome faz com mídia).
        let enc = if has(&h, "range") {
            "identity"
        } else {
            ACCEPT_ENCODING
        };
        h.push(("accept-encoding".into(), enc.into()));
        let unsafe_method = cur.method != "GET" && cur.method != "HEAD";
        if !origin_hdr.is_empty() && ((cur.mode == RequestMode::Cors && tainted) || unsafe_method) {
            h.push(("origin".into(), origin_hdr.into()));
        }
        if let Some(r) = referrer_value(
            cur.referrer.as_deref(),
            cur.asker.referrer.unwrap_or_default(),
            url,
        ) {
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
        if matches!(cur.destination, Destination::Document | Destination::Iframe)
            && cur.mode == RequestMode::Navigate
        {
            h.push(("upgrade-insecure-requests".into(), "1".into()));
        }
        if self.uses_cookies(cur) {
            let top = Self::top_site(cur);
            let ctx = self.cookie_context(cur, &top);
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

    /// Troca `http://` por `https://` para hosts HSTS.
    fn hsts_upgrade(&self, url: &str) -> Option<String> {
        let up = self.hsts.upgrade(url, date::now_secs())?;
        self.log(&format!("[rede] HSTS: {url} -> {up}"));
        Some(up)
    }

    /// Main fetch: HSTS, redirecionamentos, CORS e tipo da resposta.
    fn http_fetch(&self, req: &Request, streaming: bool) -> Result<Fetched, String> {
        let origin = req.origin.clone();
        let cross_now = |u: &str| origin.as_deref().is_some_and(|o| !same_origin(o, u));
        let mut cur = req.clone();
        // Origem e cookies são decididos pelo texto: que seja o mesmo que a
        // conexão usa.
        cur.url = normal_url(&cur.url).ok_or("URL inválida")?;
        if let Some(up) = self.hsts_upgrade(&cur.url) {
            cur.url = up;
        }
        if req.mode == RequestMode::SameOrigin && cross_now(&cur.url) {
            return Err(format!(
                "pedido same-origin para outra origem bloqueado: {}",
                req.url
            ));
        }
        let credentials = req.credentials == Credentials::Include;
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
            let fetched = self.fetch_hop_logged(&cur, &origin_hdr, tainted, streaming)?;
            if cors {
                if let Err(e) = cors::check(&fetched.resp.headers, &origin_hdr, credentials) {
                    fetched.discard(self);
                    return Err(self.cors_blocked(req, &e));
                }
            }
            let location = if is_redirect(fetched.resp.status) {
                fetched.resp.header("location")
            } else {
                None
            };
            let Some(location) = location else {
                if let Err(e) = sniffs(&cur, &fetched.resp) {
                    fetched.discard(self);
                    return Err(e);
                }
                let mut f = fetched;
                f.resp.url = cur.url.clone();
                f.resp.redirected = redirected;
                f.resp.kind = if !tainted {
                    ResponseType::Basic
                } else if cur.mode == RequestMode::Cors {
                    f.resp.headers = cors::filter_exposed(&f.resp.headers, credentials);
                    ResponseType::Cors
                } else {
                    // O corpo fica (o motor usa imagens/CSS de outra
                    // origem); quem entrega ao JS esconde tudo.
                    ResponseType::Opaque
                };
                return Ok(f);
            };
            let status = fetched.resp.status;
            let told = fetched.resp.header("referrer-policy");
            if let Some(p) = told.and_then(|p| csp::Referrer::header(&p)) {
                cur.asker.referrer = Some(p);
            }
            fetched.discard(self);
            match cur.redirect {
                RedirectMode::Error => {
                    return Err(format!("redirecionamento com redirect=error: {}", cur.url))
                }
                RedirectMode::Manual => {
                    return Ok(Fetched::ready(Response {
                        url: cur.url.clone(),
                        kind: ResponseType::OpaqueRedirect,
                        redirected,
                        ..Response::default()
                    }))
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
            let mut next = next.to_string();
            if let Some(up) = self.hsts_upgrade(&next) {
                next = up;
            }
            if !same_origin(&next, &cur.url)
                && origin.as_deref().is_some_and(|o| !same_origin(o, &cur.url))
            {
                tainted_origin = true;
            }
            // Fetch 4.4, passo 12: 301/302 com POST e 303 (fora GET/HEAD)
            // viram GET sem corpo.
            if ((status == 301 || status == 302) && cur.method == "POST")
                || (status == 303 && cur.method != "GET" && cur.method != "HEAD")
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
            // Clique num anúncio ou encurtador: o destino não recebe o
            // identificador.
            if is_top_nav(&cur)
                && cur.method == "GET"
                && self.prefs.read().is_ok_and(|p| p.strip_tracking)
                && site_of(&next) != site_of(&cur.url)
            {
                next = tracking::strip(&next).unwrap_or(next);
            }
            if req.mode == RequestMode::SameOrigin && cross_now(&next) {
                return Err(format!(
                    "pedido same-origin redirecionado para outra origem: {}",
                    req.url
                ));
            }
            cur.url = next;
            if let Some(check) = self.redirect_check.get() {
                check(&cur)?;
            }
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
            ("user-agent".to_string(), user_agent()),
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
        if let Some(r) = referrer_value(
            req.referrer.as_deref(),
            req.asker.referrer.unwrap_or_default(),
            &url,
        ) {
            h.push(("referer".into(), r));
        }
        if url.scheme() == "https" {
            h.push(("sec-fetch-mode".into(), "cors".into()));
            h.push(("sec-fetch-dest".into(), "empty".into()));
        }
        let sent = self.send(req, &url, "OPTIONS", &h, None, "pré-voo")?;
        let (status, headers) = (sent.fetched.resp.status, sent.fetched.resp.headers.clone());
        sent.fetched.discard(self);
        self.preflight
            .record(status, &headers, req, origin_hdr, credentials, now)
            .map_err(|e| self.cors_blocked(req, &e))
    }

    /// Responde um `Range` simples a partir de uma entrada inteira (200) do
    /// cache: 206 com o pedaço, ou 416 se o intervalo não cabe.
    fn range_from_cache(&self, cur: &Request, range: &str, e: &cache::Entry) -> Option<Fetched> {
        if e.status != 200 {
            return None;
        }
        let len = e.body.len() as u64;
        let r = cache::byte_range(range, len)?;
        let mut headers: Vec<(String, String)> = e
            .headers
            .iter()
            .filter(|(k, _)| k != "content-length" && k != "content-range")
            .cloned()
            .collect();
        let (status, body) = match r {
            Ok((a, b)) => {
                headers.push(("content-range".into(), format!("bytes {a}-{b}/{len}")));
                (206, e.body[a as usize..=b as usize].to_vec())
            }
            Err(()) => {
                headers.push(("content-range".into(), format!("bytes */{len}")));
                (416, Vec::new())
            }
        };
        headers.push(("content-length".into(), body.len().to_string()));
        self.cache.count_hit();
        self.log(&format!(
            "[rede]     0 ms  {status} {}B  cache (intervalo)  {}",
            body.len(),
            cur.url
        ));
        Some(Fetched::ready(Response {
            url: e.url.clone(),
            status,
            status_text: rush_engine::status_text(status).to_string(),
            headers,
            body,
            from_cache: true,
            ..Response::default()
        }))
    }

    /// Quem recebe um login guardado: a navegação da aba e os pedidos que a
    /// página faz à própria origem. Outra origem nunca o faz ir, nem um
    /// quadro dentro da página de outro site.
    fn may_log_in(cur: &Request) -> bool {
        if cur.credentials == Credentials::Omit || cur.header("authorization").is_some() {
            return false;
        }
        let home = cur.top_site.as_deref().map_or(true, |t| {
            site_of(t).is_some() && site_of(t) == site_of(&cur.url)
        });
        is_top_nav(cur)
            || (home
                && cur
                    .origin
                    .as_deref()
                    .is_some_and(|o| same_origin(o, &cur.url)))
    }

    /// Um salto com o login HTTP que a pessoa já deu para este endereço. Ele
    /// entra só na cópia deste salto: o próximo, se for de outra origem, não
    /// o vê.
    fn fetch_hop_logged(
        &self,
        cur: &Request,
        origin_hdr: &str,
        tainted: bool,
        streaming: bool,
    ) -> Result<Fetched, String> {
        if !Self::may_log_in(cur) {
            return self.fetch_hop(cur, origin_hdr, tainted, streaming);
        }
        let go = |login: Option<&String>| {
            let Some(login) = login else {
                return self.fetch_hop(cur, origin_hdr, tainted, streaming);
            };
            let mut cur = cur.clone();
            cur.headers.push(("authorization".into(), login.clone()));
            self.fetch_hop(&cur, origin_hdr, tainted, streaming)
        };
        let sent = self.logins.ahead(&cur.url);
        let first = go(sent.as_ref())?;
        if first.resp.status != 401 {
            return Ok(first);
        }
        let asked = auth::challenge(&first.resp.headers, "www-authenticate");
        let Some(Challenge::Basic(realm)) = asked else {
            return Ok(first);
        };
        let Some(known) = self.logins.for_realm(&cur.url, &realm) else {
            return Ok(first);
        };
        if sent.as_ref() == Some(&known) {
            self.logins.refused(&cur.url, &realm, &known);
            return Ok(first);
        }
        first.discard(self);
        let second = go(Some(&known))?;
        if second.resp.status == 401 {
            self.logins.refused(&cur.url, &realm, &known);
        }
        Ok(second)
    }

    /// Um salto, passando pelo cache e juntando pedidos iguais em curso.
    fn fetch_hop(
        &self,
        cur: &Request,
        origin_hdr: &str,
        tainted: bool,
        streaming: bool,
    ) -> Result<Fetched, String> {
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
        let vary_ok =
            |e: &cache::Entry| e.vary.iter().all(|(k, v)| Self::vary_value(&wire, k) == *v);
        // Intervalo: servido de uma entrada inteira e fresca, se houver;
        // senão vai à rede sem passar pelo cache (206 não é guardado).
        if let Some(range) = cur.header("range") {
            if cur.method == "GET" && matches!(mode, CacheMode::Default | CacheMode::ForceCache) {
                let key = Self::cache_key(cur);
                let now = date::now_ms();
                let hit = self.cache.lookup(&key).filter(|e| {
                    vary_ok(e) && (mode == CacheMode::ForceCache || cache::is_fresh(e, now))
                });
                if let Some(f) = hit.and_then(|e| self.range_from_cache(cur, range, &e)) {
                    return Ok(f);
                }
            }
        }
        let cacheable = cur.method == "GET"
            && mode != CacheMode::NoStore
            && cur.header("authorization").is_none()
            && cur.header("range").is_none();
        if !cacheable {
            let r = self.network(cur, &url, &wire, None, None);
            // Métodos que mudam o recurso invalidam o que o cache tem dele.
            if matches!(cur.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE")
                && r.as_ref().is_ok_and(|r| r.resp.status < 400)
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
            if let Some(e) = self.cache.lookup(&key).filter(|e| vary_ok(e)) {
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
                    return Ok(Fetched::ready(entry_response(&e)));
                }
                if mode == CacheMode::Default && cache::within_swr(&e, now) {
                    // stale-while-revalidate (RFC 5861): serve já e
                    // revalida por trás.
                    self.cache.count_hit();
                    self.log(&format!(
                        "[rede]     0 ms  {} {}B  cache (velho, revalidando)  {}",
                        e.status,
                        e.body.len(),
                        cur.url
                    ));
                    self.revalidate_later(cur, &url, &wire, &key, e.clone());
                    return Ok(Fetched::ready(entry_response(&e)));
                }
                stale = Some(e);
            }
        }
        if mode == CacheMode::OnlyIfCached {
            return Err(format!("only-if-cached: fora do cache: {}", cur.url));
        }
        // Pedido igual em curso (ex.: a mesma folha pedida pelo motor e
        // pelo JS): espera a resposta dele em vez de buscar de novo. Quem
        // recebe em fluxo não entra (nem espera nem é esperado).
        let coalesce = !streaming && cur.headers.is_empty() && stale.is_none();
        if coalesce {
            let waiting = loop {
                let mut m = self.inflight.lock().unwrap_or_else(|e| e.into_inner());
                let p = match m.get(&key) {
                    Some(p) => p.clone(),
                    None => {
                        m.insert(
                            key.clone(),
                            Arc::new(Pending {
                                done: Mutex::new(None),
                                cv: Condvar::new(),
                            }),
                        );
                        break None;
                    }
                };
                drop(m);
                match p.wait() {
                    // Só quem ia buscar desistiu (outra aba, por exemplo).
                    Err(e) if e == CANCELED && !cancel::canceled() => {}
                    r => break Some(r),
                }
            };
            if let Some(r) = waiting {
                return r.map(Fetched::ready);
            }
        }
        let r = self.network(cur, &url, &wire, Some(&key), stale);
        if !coalesce {
            return r;
        }
        let full = r.and_then(|f| f.into_response(self));
        let p = self
            .inflight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        if let Some(p) = p {
            *p.done.lock().unwrap_or_else(|e| e.into_inner()) = Some(full.clone());
            p.cv.notify_all();
        }
        full.map(Fetched::ready)
    }

    /// `stale-while-revalidate`: pedido condicional numa thread à parte
    /// (um por chave de cada vez).
    fn revalidate_later(
        &self,
        cur: &Request,
        url: &Url,
        wire: &[(String, String)],
        key: &str,
        stale: Arc<cache::Entry>,
    ) {
        let Some(me) = self.me.get().and_then(Weak::upgrade) else {
            return;
        };
        let fresh_key = self
            .revalidating
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.to_string());
        if !fresh_key {
            return;
        }
        let (cur, url, wire, key2) = (cur.clone(), url.clone(), wire.to_vec(), key.to_string());
        let spawned = std::thread::Builder::new()
            .name("rush-swr".into())
            .spawn(move || {
                if let Ok(f) = me.network(&cur, &url, &wire, Some(&key2), Some(stale)) {
                    let _ = f.into_response(&me);
                }
                me.revalidating
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key2);
            });
        if spawned.is_err() {
            self.revalidating
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(key);
        }
    }

    /// Vai à rede (condicional se há entrada velha) e prepara a gravação
    /// no cache para quando o corpo terminar.
    fn network(
        &self,
        cur: &Request,
        url: &Url,
        wire: &[(String, String)],
        key: Option<&str>,
        stale: Option<Arc<cache::Entry>>,
    ) -> Result<Fetched, String> {
        let mut headers = wire.to_vec();
        if let Some(e) = &stale {
            headers.extend(cache::validators(e));
        }
        let sent = self.send(cur, url, &cur.method, &headers, cur.body.as_deref(), "")?;
        let (request_time, response_time) = (sent.request_time, sent.response_time);
        let mut fetched = sent.fetched;
        if let (Some(e), 304) = (&stale, fetched.resp.status) {
            let fresh_headers = std::mem::take(&mut fetched.resp.headers);
            fetched.discard(self);
            let mut updated = (**e).clone();
            for (k, v) in &fresh_headers {
                if cache::keep_header(k)
                    && !matches!(k.as_str(), "content-length" | "content-encoding")
                {
                    updated.headers.retain(|(n, _)| n != k);
                    updated.headers.push((k.clone(), v.clone()));
                }
            }
            updated.request_time = request_time;
            updated.response_time = response_time;
            let e = self.cache.store(updated);
            self.cache.count_revalidated();
            return Ok(Fetched::ready(entry_response(&e)));
        }
        let Some(key) = key else {
            return Ok(fetched);
        };
        self.cache.count_miss();
        let resp = &fetched.resp;
        if cache::storable(resp.status, &resp.headers, response_time) {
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
            let entry = cache::Entry {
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
                request_time,
                response_time,
                body: Vec::new(),
            };
            match &mut fetched.src {
                Src::Net { store, .. } => *store = Some(Box::new(entry)),
                Src::Ready(b) => {
                    let mut entry = entry;
                    entry.body = b.clone();
                    self.cache.store(entry);
                }
            }
        } else if stale.is_some() {
            self.cache.remove(key);
        }
        Ok(fetched)
    }

    /// Envia pelo transporte; guarda os cookies e o HSTS da resposta e
    /// prepara a linha do log (escrita quando o corpo terminar).
    fn send(
        &self,
        cur: &Request,
        url: &Url,
        method: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        tag: &str,
    ) -> Result<Sent, String> {
        let t0 = Instant::now();
        let hop = http::Hop {
            method,
            url,
            headers,
            body,
            priority: cur.destination.priority(),
            clock: clock_for(cur.destination),
        };
        let method_s = if method == "GET" {
            String::new()
        } else {
            format!("{method} ")
        };
        if self.log && verbose_log() && method != "GET" {
            eprintln!("[rede] >> {method} {url}");
            for (k, v) in headers {
                let v = if k == "authorization" { "…" } else { v };
                eprintln!("[rede] >>   {k}: {v}");
            }
            if let Some(b) = body {
                eprintln!("[rede] >>   corpo ({} B): {}", b.len(), preview(b));
            }
        }
        let raw = match self.transport.send(&hop) {
            Ok(raw) => raw,
            Err(e) => {
                if self.log {
                    eprintln!(
                        "[rede] {:>5} ms  erro: {e}  {method_s}{url}",
                        t0.elapsed().as_millis()
                    );
                }
                return Err(e);
            }
        };
        if method != "OPTIONS" && self.uses_cookies(cur) {
            self.take_cookies(cur, url, &raw.headers);
        }
        if let Some((_, v)) = raw
            .headers
            .iter()
            .find(|(k, _)| k == "strict-transport-security")
        {
            self.hsts.observe(url, v, date::now_secs());
        }
        let log = self.log.then(|| {
            let wait = if raw.waited.as_millis() > 0 {
                format!("  espera {} ms", raw.waited.as_millis())
            } else {
                String::new()
            };
            let conditional = headers
                .iter()
                .any(|(k, _)| k == "if-none-match" || k == "if-modified-since");
            let mut note = match (tag.is_empty(), conditional) {
                (false, _) => format!("  ({tag})"),
                (true, true) => "  (condicional)".to_string(),
                (true, false) => String::new(),
            };
            let retries = if raw.retries > 0 {
                format!(", repetido {}x", raw.retries)
            } else {
                String::new()
            };
            note.push_str(&format!(
                "  [{}{}{retries}]",
                raw.proto,
                if raw.reused { "" } else { " nova" },
            ));
            LogNote {
                t0,
                line: format!("{} {{corpo}}{wait}  {method_s}{url}{note}", raw.status),
                dump: verbose_log() && raw.status >= 400,
            }
        });
        let resp = Response {
            url: cur.url.clone(),
            status: raw.status,
            status_text: raw.status_text,
            headers: raw.headers,
            ..Response::default()
        };
        Ok(Sent {
            fetched: Fetched {
                resp,
                src: Src::Net {
                    body: raw.body,
                    store: None,
                    log,
                },
            },
            request_time: raw.request_time,
            response_time: raw.response_time,
        })
    }

    /// Abre o WebSocket (numa thread própria): conexão HTTP/1.1 exclusiva,
    /// aperto de mão com `Origin` e cookies, e depois o laço do socket.
    fn socket_thread(
        &self,
        sock: Arc<ws::Socket>,
        url: Url,
        req: SocketRequest,
        mut on_event: Box<dyn FnMut(SocketEvent) + Send>,
    ) {
        let t0 = Instant::now();
        let deadline = t0 + Duration::from_secs(30);
        let mut http_url = url.clone();
        let _ = http_url.set_scheme(if url.scheme() == "wss" {
            "https"
        } else {
            "http"
        });
        let conn = match self.transport.dial_h1(&url, deadline) {
            Ok(c) => c,
            Err(e) => {
                self.log(&format!("[rede] WebSocket {url}: {e}"));
                return sock.fail(&e.to_string(), &mut *on_event);
            }
        };
        // Para os cookies, o aperto de mão é um pedido de outra origem com
        // credenciais (as regras de SameSite valem como num `fetch`).
        let as_req = Request {
            url: http_url.to_string(),
            origin: req.origin.clone(),
            top_site: req.top_site.clone(),
            destination: Destination::Fetch,
            mode: RequestMode::Cors,
            credentials: Credentials::Include,
            ..Request::get(http_url.as_str())
        };
        let prefs = self.prefs();
        let lang = if prefs::header_safe(&prefs.accept_language) {
            prefs.accept_language.clone()
        } else {
            ACCEPT_LANGUAGE.to_string()
        };
        let mut headers = vec![
            ("User-Agent".to_string(), user_agent()),
            ("Accept-Language".to_string(), lang),
        ];
        if let Some(o) = &req.origin {
            headers.push(("Origin".into(), o.clone()));
        }
        let top = Self::top_site(&as_req);
        let ctx = self.cookie_context(&as_req, &top);
        if let Some(c) = self.jar().get(&http_url, ctx, date::now_secs()) {
            headers.push(("Cookie".into(), c));
        }
        match ws::handshake(
            conn,
            &http::authority(&url),
            &http::path_of(&url),
            &req.protocols,
            &headers,
            deadline,
        ) {
            Ok(o) => {
                self.take_cookies(&as_req, &http_url, &o.head.headers);
                self.log(&format!(
                    "[rede] {:>5} ms  101 WebSocket aberto{}  {url}",
                    t0.elapsed().as_millis(),
                    if o.deflate.is_some() {
                        " (deflate)"
                    } else {
                        ""
                    }
                ));
                sock.run(o, on_event);
                self.log(&format!("[rede] WebSocket fechado  {url}"));
            }
            Err(e) => {
                self.log(&format!("[rede] WebSocket {url}: {e}"));
                sock.fail(&e, &mut *on_event);
            }
        }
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

/// Um arquivo a partir do ponto pedido, em partes e sem teto: a mídia não
/// guarda o arquivo inteiro.
fn file_range(url: &Url, req: &Request, sink: &mut dyn BodySink) -> Result<(), String> {
    let path = file_path(url)?;
    let mut f = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut r = Response::from_resource(Resource {
        url: url.to_string(),
        status: 206,
        content_type: file_type(&path).into(),
        body: Vec::new(),
    });
    let span = cache::byte_range(req.header("range").unwrap_or_default(), len);
    let Some(Ok((a, b))) = span else {
        r.status = 416;
        sink.head(&r);
        return Ok(());
    };
    r.headers
        .push(("content-range".into(), format!("bytes {a}-{b}/{len}")));
    if !sink.head(&r) {
        return Ok(());
    }
    f.seek(SeekFrom::Start(a)).map_err(|e| e.to_string())?;
    let mut f = f.take(b - a + 1);
    let mut buf = vec![0u8; 256 << 10];
    loop {
        match f.read(&mut buf).map_err(|e| e.to_string())? {
            0 => return Ok(()),
            n if !sink.data(&buf[..n]) => return Ok(()),
            _ => {}
        }
    }
}

fn file_path(url: &Url) -> Result<std::path::PathBuf, String> {
    url.to_file_path()
        .map_err(|_| "caminho de arquivo inválido".to_string())
}

fn file_type(path: &std::path::Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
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
        "pdf" => "application/pdf",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => "application/octet-stream",
    }
}

fn file(url: &Url) -> Result<Resource, String> {
    let path = file_path(url)?;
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
    Ok(Resource {
        url: url.to_string(),
        status: 200,
        content_type: file_type(&path).into(),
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

/// `url` na forma que a rede abre (esquema e nome em minúsculas, sem tabs nem
/// barras invertidas). `None`: não é uma URL absoluta.
pub fn normal_url(url: &str) -> Option<String> {
    Url::parse(url).ok().map(String::from)
}

/// Resolve `href` relativo a `base` sem rede nem estado: o mesmo que
/// `NetLoader::resolve`, para quem não tem um `NetLoader` (o processo de
/// página, que não acessa a rede; ADR 0005).
pub fn resolve_url(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.starts_with("javascript:") {
        return None;
    }
    let joined = match Url::parse(base) {
        Ok(b) => b.join(href).ok()?,
        Err(_) => Url::parse(href).ok()?,
    };
    Some(joined.to_string())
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
            "http" | "https" => self
                .inner
                .http_fetch(req, false)?
                .into_response(&self.inner),
            "file" => file(&parsed).map(Response::from_resource),
            other => Err(format!("esquema não suportado: {other}")),
        }
    }

    fn request_streaming(&self, req: &Request, sink: &mut dyn BodySink) -> Result<(), String> {
        let parsed = Url::parse(&req.url).map_err(|e| format!("URL inválida: {e}"))?;
        match parsed.scheme() {
            "http" | "https" => self.inner.http_fetch(req, true)?.stream(&self.inner, sink),
            "file" if req.header("range").is_some() => file_range(&parsed, req, sink),
            _ => {
                let mut r = self.request(req)?;
                let body = std::mem::take(&mut r.body);
                if sink.head(&r) && !body.is_empty() {
                    sink.data(&body);
                }
                Ok(())
            }
        }
    }

    fn open_socket(
        &self,
        req: &SocketRequest,
        on_event: Box<dyn FnMut(SocketEvent) + Send>,
    ) -> Result<Arc<dyn SocketHandle>, String> {
        let mut url = Url::parse(&req.url).map_err(|e| format!("URL inválida: {e}"))?;
        if !matches!(url.scheme(), "ws" | "wss") {
            return Err(format!("esquema não suportado: {}", url.scheme()));
        }
        if url.fragment().is_some() {
            return Err("URL de WebSocket com fragmento".into());
        }
        if let Some(up) = self.inner.hsts_upgrade(url.as_str()) {
            url = Url::parse(&up).map_err(|e| e.to_string())?;
        }
        let sock = ws::Socket::new();
        let (inner, s, req) = (self.inner.clone(), sock.clone(), req.clone());
        std::thread::Builder::new()
            .name("rush-ws".into())
            .spawn(move || inner.socket_thread(s, url, req, on_event))
            .map_err(|e| e.to_string())?;
        Ok(sock)
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        resolve_url(base, href)
    }

    fn document_cookie(&self, url: &str) -> Option<String> {
        Some(self.script_cookies(url, None))
    }

    fn set_document_cookie(&self, url: &str, cookie: &str) -> bool {
        self.set_script_cookie(url, None, cookie);
        true
    }
}

impl NetLoader {
    /// Contexto de `document.cookie` num documento `url` da página `top`
    /// (os dois sites iguais: ele é o topo ou um quadro do mesmo site), com
    /// as preferências de cookies de terceiros.
    fn script_context<'a>(&self, url: &str, top: &'a str) -> cookies::Context<'a> {
        let same = !top.is_empty() && top == site_key(url);
        let prefs = self.inner.prefs();
        cookies::Context {
            same_site: same,
            top_level_nav: same,
            plain: match same {
                true => cookies::Plain::Allow,
                false if prefs.block_third_party_cookies => cookies::Plain::Block,
                false if prefs.isolate_third_party_cookies => cookies::Plain::Isolate,
                false => cookies::Plain::Allow,
            },
            ..cookies::Context::script(top)
        }
    }

    /// `document.cookie` de `url` num quadro da página `top`: em contexto de
    /// terceiros só os `SameSite=None` existem.
    pub fn script_cookies(&self, url: &str, top: Option<&str>) -> String {
        let Ok(u) = Url::parse(url) else {
            return String::new();
        };
        if !matches!(u.scheme(), "http" | "https") {
            return String::new();
        }
        let top = site_key(top.unwrap_or(url));
        let ctx = self.script_context(url, &top);
        let c = self.inner.jar().get(&u, ctx, date::now_secs());
        c.unwrap_or_default()
    }

    /// `document.cookie = ...`, com as mesmas regras.
    pub fn set_script_cookie(&self, url: &str, top: Option<&str>, cookie: &str) {
        let Ok(u) = Url::parse(url) else { return };
        if !matches!(u.scheme(), "http" | "https") {
            return;
        }
        let top = site_key(top.unwrap_or(url));
        let ctx = self.script_context(url, &top);
        if self.inner.jar().set(&u, cookie, ctx, date::now_secs()) {
            self.inner.maybe_save_cookies();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O Rush não se passa por outro navegador, nem por compatibilidade
    /// (decisão do dono do projeto).
    #[test]
    fn user_agent_names_only_rush() {
        let ua = user_agent();
        assert!(ua.ends_with(concat!(" Rush/", env!("CARGO_PKG_VERSION"))));
        for other in ["Chrome", "Chromium", "Firefox", "Safari", "Edg", "OPR"] {
            assert!(!ua.contains(other), "{other} em {ua}");
        }
    }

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
        // Os links de outros programas também são endereços.
        for u in ["mailto:ana@x.test?subject=oi", "tel:+5511"] {
            assert_eq!(n.resolve("https://a.com/x/", u).as_deref(), Some(u));
        }
    }

    #[test]
    fn devtools_edit_cookies_like_set_cookie() {
        let n = NetLoader::new();
        let url = "https://www.a.test/";
        n.set_document_cookie(url, "x=1");
        let mut c = n.cookies_for_site("www.a.test").remove(0);
        assert!(c.host_only);
        // Trocar o nome tira o antigo.
        c.name = "novo".into();
        c.value = "2".into();
        c.http_only = true;
        c.same_site = "Lax";
        n.edit_cookie(url, Some(("x", "www.a.test", "/")), &c)
            .unwrap();
        assert_eq!(n.cookies_for_site("a.test"), [c.clone()]);
        // Recusado (outro domínio): o antigo fica.
        let mut bad = c.clone();
        bad.host_only = false;
        bad.domain = "b.test".into();
        assert!(n
            .edit_cookie(url, Some(("novo", "www.a.test", "/")), &bad)
            .is_err());
        // Um `;` não injeta atributos.
        bad = c.clone();
        bad.value = "1; Domain=a.test".into();
        assert!(n.edit_cookie(url, None, &bad).is_err());
        assert_eq!(n.cookie_count(), 1);
        assert!(n.delete_cookie("novo", "www.a.test", "/"));
        assert!(!n.delete_cookie("novo", "www.a.test", "/"));
    }

    #[test]
    fn clears_cookies_and_cache_by_site_and_time() {
        let n = NetLoader::new();
        assert!(n.set_document_cookie("https://www.a.test/", "x=1; Max-Age=3600"));
        n.set_document_cookie("https://sub.a.test/", "y=2");
        n.set_document_cookie("https://b.test/", "z=3; Max-Age=3600");
        assert_eq!(n.cookies_for_site("www.a.test").len(), 2);
        assert_eq!(n.cookies_for_site("b.test")[0].name, "z");
        // Nada criado no futuro.
        assert_eq!(n.clear_cookies_where(Some(i64::MAX), None), 0);
        assert_eq!(n.clear_cookies_where(None, Some("a.test")), 2);
        assert_eq!(n.cookie_count(), 1);
        let now = date::now_ms();
        for (key, url) in [("k1", "https://a.test/x"), ("k2", "https://b.test/y")] {
            n.inner.cache.store(cache::Entry {
                key: key.into(),
                url: url.into(),
                status: 200,
                response_time: now,
                request_time: now,
                ..Default::default()
            });
        }
        assert_eq!(n.clear_cache_where(None, Some("www.a.test")), 1);
        assert!(n.inner.cache.lookup("k1").is_none());
        assert!(n.inner.cache.lookup("k2").is_some());
        assert_eq!(n.clear_cache_where(Some(now + 10_000), None), 0);
        assert_eq!(n.clear_cache_where(None, None), 1);
        // O código pronto é de um site e de uma origem, e sai com eles.
        let at = |top: &str, origin: &str| CodeScope {
            top: top.into(),
            origin: origin.into(),
        };
        let a = at("https://www.a.test/x", "https://www.a.test");
        n.store_code(&a, "k", vec![7]);
        assert_eq!(n.stored_code(&a, "k"), Some(vec![7]));
        assert_eq!(n.stored_code(&a, "outra"), None);
        for other in [
            at("https://www.a.test/x", "https://quadro.test"),
            at("https://b.test/", "https://www.a.test"),
            at("http://www.a.test/x", "https://www.a.test"),
        ] {
            assert_eq!(n.stored_code(&other, "k"), None, "{other:?}");
        }
        assert_eq!(n.clear_cache_where(None, Some("b.test")), 0);
        assert_eq!(n.clear_cache_where(None, Some("a.test")), 1);
        assert_eq!(n.stored_code(&a, "k"), None);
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
        use csp::Referrer as P;
        let sent = |p: P, to: &str| referrer_for("https://u:s@a.com/p?q#f", to, p);
        let (same, cross, down) = ("https://a.com/x", "https://b.com/", "http://b.com/");
        let (full, origin) = ("https://a.com/p?q", "https://a.com/");
        for (p, want) in [
            (P::NoReferrer, ["", "", ""]),
            (P::NoReferrerWhenDowngrade, [full, full, ""]),
            (P::SameOrigin, [full, "", ""]),
            (P::Origin, [origin, origin, origin]),
            (P::StrictOrigin, [origin, origin, ""]),
            (P::OriginWhenCrossOrigin, [full, origin, origin]),
            (P::StrictOriginWhenCrossOrigin, [full, origin, ""]),
            (P::UnsafeUrl, [full, full, full]),
        ] {
            assert_eq!([same, cross, down].map(|to| sent(p, to)), want, "{p:?}");
        }
        let t = |s: &str| Url::parse(s).unwrap();
        assert_eq!(
            referrer_value(
                Some("https://a.com/p?q#f"),
                P::default(),
                &t("https://a.com/x")
            )
            .as_deref(),
            Some("https://a.com/p?q")
        );
        assert_eq!(
            referrer_value(
                Some("https://a.com/p?q"),
                P::default(),
                &t("https://b.com/x")
            )
            .as_deref(),
            Some("https://a.com/")
        );
        assert_eq!(
            referrer_value(Some("https://a.com/p"), P::default(), &t("http://a.com/x")),
            None
        );
    }
}
