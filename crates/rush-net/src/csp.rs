//! Content-Security-Policy (CSP Level 3) e `X-Content-Type-Options: nosniff`.
//!
//! Analisa o cabeçalho `Content-Security-Policy` para controle de origens
//! permitidas, `upgrade-insecure-requests`, `block-all-mixed-content` e
//! validação de scripts inline/nonce.

use std::collections::HashMap;
use url::Url;

/// Os documentos que estão em volta de um quadro podem embuti-lo?
/// `ancestors`: as URLs deles, do pai ao topo. `Err` diz qual regra barrou.
///
/// `frame-ancestors` (CSP) manda e, presente, desliga o `X-Frame-Options`
/// (CSP3 § 7.7.1); sem ele vale o `X-Frame-Options` (HTML § 7.4.7):
/// `SAMEORIGIN` confere todos os ancestrais, e valores em conflito barram.
pub fn may_embed(
    url: &str,
    csp: &[String],
    x_frame_options: &[String],
    ancestors: &[String],
) -> Result<(), String> {
    let url = &Url::parse(url).map_err(|e| e.to_string())?;
    let parsed: Vec<Option<Url>> = ancestors.iter().map(|a| Url::parse(a).ok()).collect();
    let mut decided = false;
    for policy in csp.iter().flat_map(|h| h.split(',')) {
        let p = Csp::parse(policy);
        let Some(list) = p.directives.get("frame-ancestors") else {
            continue;
        };
        decided = true;
        for a in &parsed {
            let ok = a.as_ref().is_some_and(|a| source_list_allows(list, a, url));
            if !ok {
                return Err(format!(
                    "a política de segurança (frame-ancestors) de {} não deixa esta página embuti-lo",
                    host_label(url)
                ));
            }
        }
    }
    if decided {
        return Ok(());
    }
    let values: std::collections::BTreeSet<String> = x_frame_options
        .iter()
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().to_ascii_uppercase())
        .filter(|v| !v.is_empty())
        .collect();
    let known = |v: &str| matches!(v, "DENY" | "SAMEORIGIN" | "ALLOWALL");
    let deny = values.contains("DENY")
        // Valores diferentes ao mesmo tempo, algum deles válido: recusa.
        || (values.len() > 1 && values.iter().any(|v| known(v)))
        || (values.contains("SAMEORIGIN")
            && !parsed
                .iter()
                .all(|a| a.as_ref().is_some_and(|a| a.origin() == url.origin())));
    if deny {
        return Err(format!(
            "{} não deixa outras páginas embuti-lo (X-Frame-Options)",
            host_label(url)
        ));
    }
    Ok(())
}

/// As políticas `csp` da página `page` deixam um quadro dela ir para `url`?
pub fn allows_frame(csp: &[String], url: &str, page: &str) -> bool {
    let (Ok(u), Ok(p)) = (Url::parse(url), Url::parse(page)) else {
        return true;
    };
    csp.iter()
        .flat_map(|h| h.split(','))
        .all(|one| Csp::parse(one).allows_frame(&u, &p))
}

fn host_label(url: &Url) -> String {
    url.host_str().unwrap_or("o site").to_string()
}

/// `url` casa com alguma fonte de `list`? (`'self'` é a origem de `page`.)
fn source_list_allows(list: &[String], url: &Url, page: &Url) -> bool {
    list.iter().any(|src| {
        if src == "*" {
            matches!(url.scheme(), "http" | "https" | "ws" | "wss")
        } else if src.eq_ignore_ascii_case("'self'") {
            url.origin() == page.origin()
        } else if let Some(scheme) = src.strip_suffix(':') {
            url.scheme().eq_ignore_ascii_case(scheme)
                || (scheme.eq_ignore_ascii_case("http") && url.scheme() == "https")
        } else {
            host_source_matches(src, url)
        }
    })
}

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

    /// `frame-src` (que cai em `child-src` e depois em `default-src`) deixa
    /// um quadro desta página ir para `url`?
    pub fn allows_frame(&self, url: &Url, page_url: &Url) -> bool {
        let list = ["frame-src", "child-src", "default-src"]
            .iter()
            .find_map(|d| self.directives.get(*d));
        list.map_or(true, |l| source_list_allows(l, url, page_url))
    }

    /// Marcas da diretiva `sandbox`, se a política tem uma.
    pub fn sandbox(&self) -> Option<String> {
        self.directives.get("sandbox").map(|l| l.join(" "))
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

    /// [`Csp::allows_url`] com os endereços em texto.
    pub fn allows(&self, directive: &str, url: &str, page_url: &str) -> bool {
        match (Url::parse(url), Url::parse(page_url)) {
            (Ok(u), Ok(p)) => self.allows_url(directive, &u, &p),
            _ => false,
        }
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
    let (host_only, port) = match host_part.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_part, None),
    };
    // Sem porta na fonte, só a padrão do esquema da URL (CSP3 § 6.7.2.11).
    let port_ok = match port {
        Some("*") => true,
        Some(p) => {
            url.port_or_known_default()
                .map(|v| v.to_string())
                .as_deref()
                == Some(p)
        }
        None => url.port().is_none(),
    };
    if !port_ok {
        return false;
    }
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
    fn embedding_rules_follow_frame_ancestors_then_x_frame_options() {
        let u = |s: &str| Url::parse(s).unwrap();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let page = u("https://widget.test/x");
        let may = |csp: &[&str], xfo: &[&str], anc: &[&str]| {
            may_embed(page.as_str(), &s(csp), &s(xfo), &s(anc)).is_ok()
        };
        let out = &["https://site.com/a"][..];
        assert!(may(&[], &[], out));
        assert!(!may(&[], &["DENY"], out));
        assert!(!may(&[], &["SameOrigin"], out));
        assert!(may(&[], &["sameorigin"], &["https://widget.test/"]));
        // Todos os ancestrais contam, não só o pai.
        assert!(!may(
            &[],
            &["SAMEORIGIN"],
            &["https://widget.test/", "https://site.com/"]
        ));
        assert!(!may(&[], &["SAMEORIGIN, ALLOWALL"], out));
        assert!(
            may(&[], &["ALLOW-FROM https://x.com"], out),
            "valor desconhecido"
        );
        // frame-ancestors presente desliga o X-Frame-Options.
        assert!(may(&["frame-ancestors https://site.com"], &["DENY"], out));
        assert!(!may(&["frame-ancestors 'none'"], &[], out));
        assert!(!may(&["frame-ancestors 'self'"], &[], out));
        assert!(may(&["frame-ancestors https://*.b.com https:"], &[], out));
        assert!(!may(
            &["default-src 'none', frame-ancestors a.com"],
            &[],
            out
        ));
        // Sem ser uma das duas, uma política qualquer não barra.
        assert!(may(&["default-src 'none'"], &[], out));
        // Porta: sem dizer, só a padrão.
        let local = &["http://localhost:81/"][..];
        assert!(!may(&["frame-ancestors http://localhost"], &[], local));
        assert!(may(&["frame-ancestors http://localhost:81"], &[], local));
        assert!(may(&["frame-ancestors http://localhost:*"], &[], local));
        let c = Csp::parse("default-src 'self'; child-src https://a.com");
        assert!(c.allows_frame(&u("https://a.com/f"), &page));
        assert!(!c.allows_frame(&u("https://b.com/f"), &page));
        assert!(!Csp::parse("frame-src 'none'").allows_frame(&page, &page));
        assert_eq!(
            Csp::parse("sandbox allow-scripts").sandbox().as_deref(),
            Some("allow-scripts")
        );
    }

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
