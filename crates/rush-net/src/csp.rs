//! Content-Security-Policy (CSP Level 3) e `X-Content-Type-Options: nosniff`.
//!
//! Analisa o cabeçalho `Content-Security-Policy` para controle de origens
//! permitidas, `upgrade-insecure-requests`, `block-all-mixed-content` e
//! validação de scripts inline/nonce.

use std::collections::HashMap;
use url::Url;

/// Política CSP consolidada de um documento.
#[derive(Clone, Debug, Default)]
pub struct Csp {
    directives: HashMap<String, Vec<String>>,
}

impl Csp {
    /// Analisa um valor de cabeçalho `Content-Security-Policy`.
    pub fn parse(header: &str) -> Self {
        let mut directives: HashMap<String, Vec<String>> = HashMap::new();
        for raw in header.split(';') {
            let mut parts = raw.split_ascii_whitespace();
            let Some(name) = parts.next() else { continue };
            let key = name.to_ascii_lowercase();
            // Pela spec CSP, a primeira ocorrência de uma diretiva vence.
            directives
                .entry(key)
                .or_insert_with(|| parts.map(str::to_string).collect());
        }
        Self { directives }
    }

    pub fn is_empty(&self) -> bool {
        self.directives.is_empty()
    }

    /// `upgrade-insecure-requests` presente?
    pub fn upgrades_insecure(&self) -> bool {
        self.directives.contains_key("upgrade-insecure-requests")
    }

    /// `block-all-mixed-content` presente?
    pub fn blocks_mixed_content(&self) -> bool {
        self.directives.contains_key("block-all-mixed-content")
    }

    /// Lista efetiva para `directive` (cai em `default-src` se ausente).
    fn effective(&self, directive: &str) -> Option<&[String]> {
        self.directives
            .get(directive)
            .or_else(|| self.directives.get("default-src"))
            .map(Vec::as_slice)
    }

    /// A política permite `<script>` inline (ou com `nonce`)?
    pub fn allows_inline_script(&self, nonce: Option<&str>) -> bool {
        let Some(list) = self.effective("script-src") else {
            return true;
        };
        if list.iter().any(|s| s.eq_ignore_ascii_case("'none'")) {
            return false;
        }
        if let Some(n) = nonce.filter(|n| !n.is_empty()) {
            let want = format!("'nonce-{n}'");
            if list.iter().any(|s| s == &want) {
                return true;
            }
        }
        let has_nonce_or_hash = list.iter().any(|s| {
            s.starts_with("'nonce-")
                || s.starts_with("'sha256-")
                || s.starts_with("'sha384-")
                || s.starts_with("'sha512-")
        });
        !has_nonce_or_hash
            && list
                .iter()
                .any(|s| s.eq_ignore_ascii_case("'unsafe-inline'"))
    }

    /// A política permite carregar `url` para `directive` (ex.: `"script-src"`, `"img-src"`)?
    pub fn allows_url(&self, directive: &str, url: &Url, page_url: &Url) -> bool {
        if self.blocks_mixed_content() && page_url.scheme() == "https" && url.scheme() == "http" {
            return false;
        }
        let Some(list) = self.effective(directive) else {
            return true;
        };
        if list.iter().any(|s| s.eq_ignore_ascii_case("'none'")) {
            return false;
        }
        for src in list {
            if src == "*" {
                if matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
                    return true;
                }
            } else if src.eq_ignore_ascii_case("'self'") {
                if url.origin() == page_url.origin() {
                    return true;
                }
            } else if let Some(scheme) = src.strip_suffix(':') {
                if url.scheme().eq_ignore_ascii_case(scheme) {
                    return true;
                }
            } else if host_source_matches(src, url) {
                return true;
            }
        }
        false
    }
}

fn host_source_matches(src: &str, url: &Url) -> bool {
    let (scheme, rest) = match src.split_once("://") {
        Some((s, r)) => (Some(s), r),
        None => (None, src),
    };
    if let Some(s) = scheme {
        if !url.scheme().eq_ignore_ascii_case(s) {
            return false;
        }
    }
    let host_part = rest.split('/').next().unwrap_or("");
    let host_only = host_part.split(':').next().unwrap_or("");
    let Some(uhost) = url.host_str() else {
        return false;
    };
    if let Some(suffix) = host_only.strip_prefix("*.") {
        uhost.ends_with(suffix)
            && uhost.len() > suffix.len()
            && uhost.as_bytes()[uhost.len() - suffix.len() - 1] == b'.'
    } else {
        uhost.eq_ignore_ascii_case(host_only)
    }
}

/// Com `X-Content-Type-Options: nosniff`, só MIME types de JS podem rodar como script.
pub fn nosniff_allows_script(content_type: &str) -> bool {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        mime.as_str(),
        "text/javascript"
            | "application/javascript"
            | "application/x-javascript"
            | "text/ecmascript"
            | "application/ecmascript"
            | "module"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_csp_directives_and_matches_urls() {
        let csp = Csp::parse(
            "default-src 'self'; script-src 'self' https://cdn.example.com 'nonce-abc123'; upgrade-insecure-requests",
        );
        assert!(csp.upgrades_insecure());
        assert!(csp.allows_inline_script(Some("abc123")));
        assert!(!csp.allows_inline_script(None));
        let page = Url::parse("https://app.example.com/").unwrap();
        assert!(csp.allows_url(
            "script-src",
            &Url::parse("https://cdn.example.com/a.js").unwrap(),
            &page
        ));
        assert!(!csp.allows_url(
            "script-src",
            &Url::parse("https://evil.test/x.js").unwrap(),
            &page
        ));
        assert!(nosniff_allows_script(
            "application/javascript; charset=utf-8"
        ));
        assert!(!nosniff_allows_script("text/plain"));
    }
}
