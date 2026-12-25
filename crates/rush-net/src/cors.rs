//! CORS (Fetch, seção 3.2): pedidos simples, pré-voo (`OPTIONS`) com cache,
//! a checagem de `Access-Control-Allow-Origin` e o filtro de cabeçalhos
//! que um script de outra origem pode ler.

use std::collections::HashMap;
use std::sync::Mutex;

use rush_engine::Request;

/// Validade padrão do pré-voo sem `Access-Control-Max-Age` (s) e o teto
/// do Chrome (2 h).
const PREFLIGHT_DEFAULT_SECS: i64 = 5;
const PREFLIGHT_MAX_SECS: i64 = 7200;

/// Cabeçalho que um script pode pôr num pedido simples (sem pré-voo).
pub fn safelisted_request_header(name: &str, value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    match name.to_ascii_lowercase().as_str() {
        "accept" | "accept-language" | "content-language" => value.bytes().all(|b| {
            !matches!(
                b,
                b'"' | b'('
                    | b')'
                    | b':'
                    | b'<'
                    | b'>'
                    | b'?'
                    | b'@'
                    | b'['
                    | b'\\'
                    | b']'
                    | b'{'
                    | b'}'
                    | 0x7f
            ) && (b >= 0x20 || b == b'\t')
        }),
        "content-type" => {
            let mime = value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            matches!(
                mime.as_str(),
                "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
            )
        }
        _ => false,
    }
}

/// Métodos que não exigem pré-voo.
pub fn simple_method(m: &str) -> bool {
    matches!(m, "GET" | "HEAD" | "POST")
}

/// Nomes (minúsculos, ordenados) dos cabeçalhos do autor que exigem
/// pré-voo.
pub fn unsafe_headers(req: &Request) -> Vec<String> {
    let mut v: Vec<String> = req
        .headers
        .iter()
        .filter(|(k, val)| !safelisted_request_header(k, val))
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// O pedido precisa de pré-voo?
pub fn needs_preflight(req: &Request) -> bool {
    // Os cabeçalhos de um `EventSource` são do navegador, não da página.
    let own = |k: &String| matches!(k.as_str(), "accept" | "cache-control" | "last-event-id");
    if req.destination == rush_engine::Destination::EventSource && req.method == "GET" {
        return !unsafe_headers(req).iter().all(own);
    }
    !simple_method(&req.method) || !unsafe_headers(req).is_empty()
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.trim())
}

/// Checagem CORS de uma resposta para `origin` (o valor enviado em
/// `Origin`). O erro tem o texto que o Chrome mostra no console.
pub fn check(headers: &[(String, String)], origin: &str, credentials: bool) -> Result<(), String> {
    let Some(acao) = header(headers, "access-control-allow-origin") else {
        return Err(
            "No 'Access-Control-Allow-Origin' header is present on the requested resource.".into(),
        );
    };
    if acao == "*" {
        if credentials {
            return Err("The value of the 'Access-Control-Allow-Origin' header in the response must not be the wildcard '*' when the request's credentials mode is 'include'.".into());
        }
        return Ok(());
    }
    if acao != origin {
        return Err(format!(
            "The 'Access-Control-Allow-Origin' header has a value '{acao}' that is not equal to the supplied origin."
        ));
    }
    if credentials && header(headers, "access-control-allow-credentials") != Some("true") {
        return Err("The value of the 'Access-Control-Allow-Credentials' header in the response is '' which must be 'true' when the request's credentials mode is 'include'.".into());
    }
    Ok(())
}

/// Lista separada por vírgulas, em minúsculas.
fn list(headers: &[(String, String)], name: &str) -> Vec<String> {
    headers
        .iter()
        .filter(|(k, _)| k == name)
        .flat_map(|(_, v)| v.split(','))
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// O que um pré-voo liberou.
#[derive(Clone, Debug)]
struct Grant {
    methods: Vec<String>,
    headers: Vec<String>,
    any_method: bool,
    any_header: bool,
    until: i64,
}

/// Confere a resposta do pré-voo para o pedido; devolve a liberação.
fn grant_from(
    status: u16,
    headers: &[(String, String)],
    req: &Request,
    origin: &str,
    credentials: bool,
    now: i64,
) -> Result<Grant, String> {
    check(headers, origin, credentials).map_err(|e| {
        format!("Response to preflight request doesn't pass access control check: {e}")
    })?;
    if !(200..300).contains(&status) {
        return Err("Response to preflight request doesn't pass access control check: It does not have HTTP ok status.".into());
    }
    let methods = list(headers, "access-control-allow-methods");
    let allowed = list(headers, "access-control-allow-headers");
    let any_method = !credentials && methods.iter().any(|m| m == "*");
    let any_header = !credentials && allowed.iter().any(|h| h == "*");
    let age = header(headers, "access-control-max-age")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(PREFLIGHT_DEFAULT_SECS)
        .clamp(0, PREFLIGHT_MAX_SECS);
    let g = Grant {
        methods: methods.iter().map(|m| m.to_ascii_uppercase()).collect(),
        headers: allowed,
        any_method,
        any_header,
        until: now + age,
    };
    covers(&g, req).map(|_| g)
}

fn covers(g: &Grant, req: &Request) -> Result<(), String> {
    if !simple_method(&req.method) && !g.any_method && !g.methods.contains(&req.method) {
        return Err(format!(
            "Method {} is not allowed by Access-Control-Allow-Methods in preflight response.",
            req.method
        ));
    }
    for h in unsafe_headers(req) {
        // `Authorization` nunca é coberto pelo curinga.
        let wild = g.any_header && h != "authorization";
        if !wild && !g.headers.contains(&h) {
            return Err(format!(
                "Request header field {h} is not allowed by Access-Control-Allow-Headers in preflight response."
            ));
        }
    }
    Ok(())
}

/// Cache de pré-voos: (origem, URL, credenciais) → liberação.
#[derive(Default)]
pub struct PreflightCache {
    map: Mutex<HashMap<(String, String, bool), Grant>>,
}

impl PreflightCache {
    /// Um pré-voo válido já cobre este pedido?
    pub fn covered(&self, req: &Request, origin: &str, credentials: bool, now: i64) -> bool {
        let m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        m.get(&(origin.to_string(), req.url.clone(), credentials))
            .is_some_and(|g| g.until > now && covers(g, req).is_ok())
    }

    /// Confere a resposta de um pré-voo e guarda a liberação.
    pub fn record(
        &self,
        status: u16,
        headers: &[(String, String)],
        req: &Request,
        origin: &str,
        credentials: bool,
        now: i64,
    ) -> Result<(), String> {
        let g = grant_from(status, headers, req, origin, credentials, now)?;
        let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 512 {
            m.retain(|_, g| g.until > now);
        }
        m.insert((origin.to_string(), req.url.clone(), credentials), g);
        Ok(())
    }
}

/// Cabeçalhos de resposta que um script de outra origem pode ler: os da
/// lista segura e os de `Access-Control-Expose-Headers`.
pub fn filter_exposed(headers: &[(String, String)], credentials: bool) -> Vec<(String, String)> {
    let exposed = list(headers, "access-control-expose-headers");
    let star = !credentials && exposed.iter().any(|h| h == "*");
    headers
        .iter()
        .filter(|(k, _)| {
            matches!(
                k.as_str(),
                "cache-control"
                    | "content-language"
                    | "content-length"
                    | "content-type"
                    | "expires"
                    | "last-modified"
                    | "pragma"
            ) || (k != "set-cookie" && k != "set-cookie2" && (star || exposed.contains(k)))
        })
        .cloned()
        .collect()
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
    fn simple_vs_preflight() {
        let mut r = Request::new("POST", "https://api.b.com/x");
        r.headers
            .push(("Content-Type".into(), "text/plain;charset=UTF-8".into()));
        assert!(!needs_preflight(&r));
        r.headers
            .push(("Content-Type".into(), "application/json".into()));
        assert!(needs_preflight(&r));
        assert!(needs_preflight(&Request::new("DELETE", "https://b.com/")));
        let mut g = Request::get("https://b.com/");
        g.headers.push(("X-Token".into(), "1".into()));
        assert_eq!(unsafe_headers(&g), vec!["x-token"]);
    }

    #[test]
    fn checks() {
        let o = "https://a.com";
        assert!(check(&h(&[]), o, false).is_err());
        assert!(check(&h(&[("access-control-allow-origin", "*")]), o, false).is_ok());
        assert!(check(&h(&[("access-control-allow-origin", "*")]), o, true).is_err());
        assert!(check(
            &h(&[("access-control-allow-origin", "https://a.com")]),
            o,
            true
        )
        .is_err());
        assert!(check(
            &h(&[
                ("access-control-allow-origin", "https://a.com"),
                ("access-control-allow-credentials", "true")
            ]),
            o,
            true
        )
        .is_ok());
        assert!(check(
            &h(&[("access-control-allow-origin", "https://x.com")]),
            o,
            false
        )
        .is_err());
    }

    #[test]
    fn preflight_cache_and_exposed_headers() {
        let c = PreflightCache::default();
        let mut r = Request::new("PUT", "https://b.com/x");
        r.headers.push(("x-a".into(), "1".into()));
        let ok = h(&[
            ("access-control-allow-origin", "https://a.com"),
            ("access-control-allow-methods", "PUT, DELETE"),
            ("access-control-allow-headers", "X-A"),
            ("access-control-max-age", "60"),
        ]);
        assert!(c.record(204, &ok, &r, "https://a.com", false, 100).is_ok());
        assert!(c.covered(&r, "https://a.com", false, 120));
        assert!(!c.covered(&r, "https://a.com", false, 161));
        let mut r2 = r.clone();
        r2.method = "PATCH".into();
        assert!(!c.covered(&r2, "https://a.com", false, 120));
        assert!(c
            .record(204, &ok, &r2, "https://a.com", false, 100)
            .is_err());
        let f = filter_exposed(
            &h(&[
                ("content-type", "text/plain"),
                ("x-secret", "1"),
                ("x-open", "2"),
                ("set-cookie", "a=1"),
                ("access-control-expose-headers", "X-Open"),
            ]),
            false,
        );
        let names: Vec<&str> = f.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, vec!["content-type", "x-open"]);
    }

    #[test]
    fn an_event_source_asks_without_a_preflight() {
        let mut r = Request::get("https://b.test/s")
            .with_header("Accept", "text/event-stream")
            .with_header("Last-Event-ID", "7");
        assert!(needs_preflight(&r));
        r.destination = rush_engine::Destination::EventSource;
        assert!(!needs_preflight(&r));
        r.headers.push(("x-outro".into(), "1".into()));
        assert!(needs_preflight(&r), "só os cabeçalhos dele");
    }
}
