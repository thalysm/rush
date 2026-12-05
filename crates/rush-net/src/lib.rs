//! Rede do Rush.
//!
//! HTTP/1.1 via `ureq` (síncrono, sem runtime async) com o TLS nativo do
//! sistema operacional: SChannel no Windows, Security.framework no macOS e
//! OpenSSL no Linux. Os certificados são validados pelo repositório de
//! confiança do próprio sistema, que recebe as atualizações dele. Não há
//! criptografia própria nem opção para desligar a validação.

use std::io::Read;
use std::time::Duration;

use rush_engine::{Resource, ResourceLoader};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::{Agent, ResponseExt};
use url::Url;

/// Tamanho máximo de um recurso (protege a memória contra respostas gigantes).
const MAX_BODY: u64 = 32 * 1024 * 1024;

/// User-Agent no formato que os sites esperam, com o nome e a versão do Rush.
pub fn user_agent() -> String {
    format!(
        "Mozilla/5.0 ({}; {}) Rush/{}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        env!("CARGO_PKG_VERSION")
    )
}

pub struct NetLoader {
    agent: Agent,
    /// Prazo menor para sub-recursos (CSS e imagens).
    sub: Agent,
}

impl Default for NetLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl NetLoader {
    pub fn new() -> Self {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let config = |secs: u64| {
            Agent::config_builder()
                .tls_config(tls.clone())
                .user_agent(user_agent())
                .http_status_as_error(false)
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_global(Some(Duration::from_secs(secs)))
                .max_redirects(10)
                .build()
        };
        Self {
            agent: config(30).into(),
            sub: config(12).into(),
        }
    }

    fn http(&self, agent: &Agent, url: &str) -> Result<Resource, String> {
        let mut resp = agent
            .get(url)
            .header(
                "Accept",
                "text/html,application/xhtml+xml,text/css,*/*;q=0.8",
            )
            .header("Accept-Language", "pt-BR,pt;q=0.9,en;q=0.8")
            .call()
            .map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let final_url = resp.get_uri().to_string();
        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(|e| e.to_string())?;
        Ok(Resource {
            url: final_url,
            status,
            content_type,
            body,
        })
    }

    fn file(&self, url: &Url) -> Result<Resource, String> {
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
            .take(MAX_BODY)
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
            "txt" | "md" | "rs" | "toml" | "json" | "js" | "log" => "text/plain",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "svg" => "image/svg+xml",
            _ => "application/octet-stream",
        };
        Ok(Resource {
            url: url.to_string(),
            status: 200,
            content_type: content_type.into(),
            body,
        })
    }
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

impl NetLoader {
    fn get(&self, agent: &Agent, url: &str) -> Result<Resource, String> {
        let parsed = Url::parse(url).map_err(|e| format!("URL inválida: {e}"))?;
        match parsed.scheme() {
            "http" | "https" => {
                let t0 = std::time::Instant::now();
                let r = self.http(agent, parsed.as_str());
                if std::env::var_os("RUSH_NET_LOG").is_some() {
                    let what = match &r {
                        Ok(res) => format!("{} {}B", res.status, res.body.len()),
                        Err(e) => format!("erro: {e}"),
                    };
                    eprintln!("[rede] {:>5} ms  {what}  {url}", t0.elapsed().as_millis());
                }
                r
            }
            "file" => self.file(&parsed),
            other => Err(format!("esquema não suportado: {other}")),
        }
    }
}

impl ResourceLoader for NetLoader {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        self.get(&self.agent, url)
    }

    fn fetch_subresource(&self, url: &str) -> Result<Resource, String> {
        self.get(&self.sub, url)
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
}
