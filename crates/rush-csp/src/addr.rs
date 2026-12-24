//! O que a CSP precisa de um endereço absoluto já normalizado (quem resolve
//! as URLs é a porta de rede).

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    /// `None`: não é um endereço de rede (`data:`, `blob:`, `about:`).
    pub host: Option<String>,
    /// `None`: a padrão do esquema.
    pub port: Option<u16>,
    pub path: String,
    /// Com a `?`.
    query: String,
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        _ => None,
    }
}

impl Url {
    pub fn parse(s: &str) -> Option<Url> {
        let s = s.trim();
        let (scheme, rest) = s.split_once(':')?;
        let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
        if !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) || !scheme.chars().all(ok) {
            return None;
        }
        let scheme = scheme.to_ascii_lowercase();
        let Some(rest) = rest.strip_prefix("//") else {
            // De um `data:` só o esquema conta; o resto pode ter megabytes.
            let (host, port, path, query) = (None, None, String::new(), String::new());
            return Some(Url {
                scheme,
                host,
                port,
                path,
                query,
            });
        };
        let rest = rest.split('#').next()?;
        // A barra invertida fecha o nome como a outra (como em `origin_of`).
        let end = rest.find(['/', '\\', '?']).unwrap_or(rest.len());
        let (auth, tail) = rest.split_at(end);
        let auth = auth.rsplit('@').next()?;
        let (host, port) = match auth.rsplit_once(':') {
            Some((h, p)) if !p.contains(']') => (h, p),
            _ => (auth, ""),
        };
        let port = match port {
            "" => None,
            p => Some(p.parse().ok()?),
        };
        let (path, query) = tail.split_at(tail.find('?').unwrap_or(tail.len()));
        if host.is_empty() && default_port(&scheme).is_some() {
            return None;
        }
        Some(Url {
            port: port.filter(|p| Some(*p) != default_port(&scheme)),
            scheme,
            host: (!host.is_empty()).then(|| host.to_ascii_lowercase()),
            path: if path.is_empty() { "/" } else { path }.to_string(),
            query: query.to_string(),
        })
    }

    pub fn known_port(&self) -> Option<u16> {
        self.port.or_else(|| default_port(&self.scheme))
    }

    /// `https://exemplo.com:8443`; `null` fora da rede.
    pub fn origin(&self) -> String {
        match (&self.host, self.port) {
            (Some(h), Some(p)) => format!("{}://{h}:{p}", self.scheme),
            (Some(h), None) => format!("{}://{h}", self.scheme),
            _ => "null".into(),
        }
    }

    /// Sem fragmento nem senha.
    pub fn href(&self) -> String {
        match &self.host {
            Some(_) => format!("{}{}{}", self.origin(), self.path, self.query),
            None => format!("{}:", self.scheme),
        }
    }

    /// `to`, relativo a este endereço.
    pub fn join(&self, to: &str) -> String {
        let to = to.trim();
        let head = to.split(['/', '?', '#']).next().unwrap_or("");
        if head.contains(':') {
            return to.to_string();
        }
        if to.starts_with("//") {
            return format!("{}:{to}", self.scheme);
        }
        if to.starts_with('/') {
            return format!("{}{to}", self.origin());
        }
        let dir = &self.path[..self.path.rfind('/').map_or(0, |i| i + 1)];
        format!("{}{dir}{to}", self.origin())
    }
}

#[cfg(test)]
mod tests {
    use super::Url;

    #[test]
    fn addresses_are_split_where_the_network_splits_them() {
        let u = Url::parse("HTTPS://u:p@A.test:443/x/y?q=1#f").unwrap();
        assert_eq!(u.origin(), "https://a.test");
        assert_eq!((u.path.as_str(), u.known_port()), ("/x/y", Some(443)));
        assert_eq!(u.href(), "https://a.test/x/y?q=1");
        assert_eq!(u.join("r"), "https://a.test/x/r");
        assert_eq!(u.join("/r?a:b"), "https://a.test/r?a:b");
        assert_eq!(u.join("//b.test/r"), "https://b.test/r");
        assert_eq!(u.join("http://b.test"), "http://b.test");
        let o = |s: &str| Url::parse(s).map(|u| u.origin());
        assert_eq!(o("https://b.test\\@a.test/").unwrap(), "https://b.test");
        assert_eq!(o("http://[::1]:81").unwrap(), "http://[::1]:81");
        assert_eq!(o("data:text/html,//a.test/").unwrap(), "null");
        assert_eq!(o("null"), None);
        assert_eq!(o("https://"), None);
        assert_eq!(o("https://a.test:x/"), None);
    }
}
