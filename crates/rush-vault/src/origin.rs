//! Origem de um site: esquema, host e porta.

/// `https://host[:porta]` de um endereço http(s), em minúsculas e sem a
/// porta padrão. `None` para qualquer outra coisa (outro esquema, nome de
/// usuário no endereço, host vazio ou com caracteres estranhos). Hosts com
/// acento precisam vir já em `xn--` (é como a rede do Rush os entrega).
pub fn origin_of(url: &str) -> Option<String> {
    let url = url.trim();
    if url.len() > 64 * 1024 {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    let auth = rest.split(['/', '?', '#', '\\']).next()?;
    if auth.is_empty() || auth.len() > 300 || auth.contains('@') {
        return None;
    }
    let (host, port) = if let Some(v6) = auth.strip_prefix('[') {
        let (h, tail) = v6.split_once(']')?;
        if h.is_empty()
            || !h
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return None;
        }
        (format!("[{}]", h.to_ascii_lowercase()), tail)
    } else {
        let cut = auth.find(':').unwrap_or(auth.len());
        let h = &auth[..cut];
        let ok = !h.is_empty()
            && !h.starts_with('.')
            && !h.contains("..")
            && h.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'));
        if !ok {
            return None;
        }
        (h.to_ascii_lowercase(), &auth[cut..])
    };
    let port = match port {
        "" | ":" => default,
        p => {
            let p = p.strip_prefix(':')?;
            if !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse::<u16>().ok().filter(|p| *p != 0)?
        }
    };
    Some(if port == default {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    })
}

pub fn is_https(origin: &str) -> bool {
    origin.starts_with("https://")
}

/// Origem para mostrar: o `https://` some, o `http://` fica à vista.
pub fn display_origin(origin: &str) -> &str {
    origin.strip_prefix("https://").unwrap_or(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_scheme_host_and_port() {
        for (url, want) in [
            ("https://Exemplo.com/a?b#c", "https://exemplo.com"),
            ("HTTPS://exemplo.com:443", "https://exemplo.com"),
            ("http://exemplo.com:80/", "http://exemplo.com"),
            ("http://127.0.0.1:8080/x", "http://127.0.0.1:8080"),
            ("https://[::1]:8443/", "https://[::1]:8443"),
            ("https://xn--caf-dma.com/", "https://xn--caf-dma.com"),
        ] {
            assert_eq!(origin_of(url).as_deref(), Some(want), "{url}");
        }
    }

    #[test]
    fn rejects_everything_else() {
        for url in [
            "",
            "exemplo.com",
            "about:settings",
            "file:///C:/x",
            "javascript://exemplo.com/%0aalert(1)",
            "data:text/html,x",
            "https://",
            "https:///x",
            "https://banco.com@evil.test/",
            "https://exemplo.com:0/",
            "https://exemplo.com:99999/",
            "https://exemplo.com:8a/",
            "https://exem plo.com/",
            "https://café.com/",
            "https://.com/",
            "https://a..b/",
            "https://[::1/",
            "https://[x]/",
        ] {
            assert_eq!(origin_of(url), None, "{url}");
        }
    }

    #[test]
    fn neighbours_are_different_origins() {
        let o = |u| origin_of(u).unwrap();
        let banco = o("https://banco.com");
        for other in [
            "http://banco.com",
            "https://www.banco.com",
            "https://banco.com.evil.test",
            "https://evilbanco.com",
            "https://banco.com:8443",
            "https://banco.co",
        ] {
            assert_ne!(banco, o(other), "{other}");
        }
    }
}
