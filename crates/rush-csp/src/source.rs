//! Listas de fontes (CSP3 § 2.3.1 e § 6.7.2).

use crate::addr::Url;
use crate::hash::Alg;

/// As palavras-chave de uma lista.
#[derive(Default)]
pub struct Flags {
    pub unsafe_inline: bool,
    pub unsafe_eval: bool,
    pub wasm_eval: bool,
    pub unsafe_hashes: bool,
    pub strict_dynamic: bool,
    pub nonce_or_hash: bool,
}

impl Flags {
    pub fn of(list: &[String]) -> Flags {
        let mut f = Flags::default();
        for s in list {
            match s.to_ascii_lowercase().as_str() {
                "'unsafe-inline'" => f.unsafe_inline = true,
                "'unsafe-eval'" => f.unsafe_eval = true,
                "'wasm-unsafe-eval'" => f.wasm_eval = true,
                "'unsafe-hashes'" => f.unsafe_hashes = true,
                "'strict-dynamic'" => f.strict_dynamic = true,
                l => f.nonce_or_hash |= l.starts_with("'nonce-") || quoted_hash(s).is_some(),
            }
        }
        f
    }
}

fn quoted_hash(s: &str) -> Option<(Alg, &str)> {
    Alg::split(s.strip_prefix('\'')?.strip_suffix('\'')?)
}

pub fn hashes(list: &[String]) -> impl Iterator<Item = (Alg, &str)> {
    list.iter().filter_map(|s| quoted_hash(s))
}

pub fn has_nonce(list: &[String], nonce: &str) -> bool {
    !nonce.is_empty()
        && list.iter().any(|s| {
            s.get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("'nonce-"))
                && s[7..].strip_suffix('\'') == Some(nonce)
        })
}

/// `url` casa com alguma fonte de `list`? (`'self'` é a origem de `page`.)
/// Uma lista vazia, ou só com `'none'`, não casa com nada.
pub fn list_allows(list: &[String], url: &Url, page: &Url, redirected: bool) -> bool {
    list.iter().any(|s| matches(s, url, page, redirected))
}

fn matches(src: &str, url: &Url, page: &Url, redirected: bool) -> bool {
    if src == "*" {
        return is_network(&url.scheme) || url.scheme == page.scheme;
    }
    if src.eq_ignore_ascii_case("'self'") {
        // A mesma origem, ou ela pela versão segura (ou por WebSocket).
        return page.host.is_some()
            && page.host == url.host
            && self_scheme(&page.scheme, &url.scheme)
            && page.port == url.port;
    }
    if src.starts_with('\'') {
        return false;
    }
    if let Some(scheme) = src.strip_suffix(':').filter(|s| !s.contains('.')) {
        return upgrades(&scheme.to_ascii_lowercase(), &url.scheme);
    }
    let (scheme, rest) = match src.split_once("://") {
        Some((s, r)) => (Some(s.to_ascii_lowercase()), r),
        None => (None, src),
    };
    let scheme_ok = match &scheme {
        Some(s) => upgrades(s, &url.scheme),
        None => self_scheme(&page.scheme, &url.scheme),
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p == "*" || p.bytes().all(|c| c.is_ascii_digit()) => (h, Some(p)),
        _ => (authority, None),
    };
    scheme_ok
        && host_ok(host, url)
        && port_ok(port, url)
        && (redirected || path_ok(path, &url.path))
}

fn is_network(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ws" | "wss")
}

/// Uma fonte com o esquema `want` aceita `have`, igual ou mais seguro.
fn upgrades(want: &str, have: &str) -> bool {
    want == have
        || matches!(
            (want, have),
            ("http", "https") | ("ws", "wss" | "http" | "https") | ("wss", "https")
        )
}

/// Sem esquema na fonte vale o da página, também para WebSocket.
fn self_scheme(page: &str, have: &str) -> bool {
    upgrades(page, have) || matches!((page, have), ("http", "ws" | "wss") | ("https", "wss"))
}

fn host_ok(want: &str, url: &Url) -> bool {
    let Some(host) = url.host.as_deref() else {
        return false;
    };
    if want == "*" {
        return true;
    }
    match want.strip_prefix("*.") {
        Some(base) => {
            host.len() > base.len() + 1 && {
                let at = host.len() - base.len();
                host.is_char_boundary(at)
                    && host[at..].eq_ignore_ascii_case(base)
                    && host.as_bytes()[at - 1] == b'.'
            }
        }
        None => host.eq_ignore_ascii_case(want),
    }
}

/// Sem porta na fonte, só a padrão do esquema da URL (CSP3 § 6.7.2.11).
fn port_ok(want: Option<&str>, url: &Url) -> bool {
    let have = url.known_port();
    match want {
        Some("*") => true,
        // `http://site:80` continua valendo na versão segura.
        Some("80") if have == Some(443) => matches!(&*url.scheme, "https" | "wss"),
        Some(p) => p.parse().ok() == have && have.is_some(),
        None => url.port.is_none(),
    }
}

/// Terminado em `/`, é uma pasta; senão, o caminho exato.
fn path_ok(want: &str, have: &str) -> bool {
    if want.is_empty() || want == "/" {
        return true;
    }
    let want = decode(want.split(['?', '#']).next().unwrap_or(want));
    let have = decode(have);
    if want.ends_with(b"/") {
        have.starts_with(&want)
    } else {
        have == want
    }
}

fn decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let hex = |c: Option<&u8>| (*c? as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], hex(b.get(i + 1)), hex(b.get(i + 2))) {
            (b'%', Some(h), Some(l)) => {
                out.push(h * 16 + l);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}
