//! HSTS (RFC 6797): hosts que só aceitam HTTPS. Um pedido `http://` (ou
//! `ws://`) para eles vira `https://` antes de sair, como o "307 Internal
//! Redirect" do Chrome.
//!
//! Fontes: o cabeçalho `Strict-Transport-Security` de respostas HTTPS
//! (nunca de HTTP nem de endereços IP) e um subconjunto compacto da lista
//! de pré-carga do Chrome (TLDs inteiros do Google e sites muito usados).
//! Persistência: `HSTS.txt` no perfil (host, vencimento, subdomínios).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

use url::Url;

/// Pré-carga: (domínio, inclui subdomínios). TLDs inteiros entram como
/// um rótulo só.
const PRELOAD: &[(&str, bool)] = &[
    ("app", true),
    ("dev", true),
    ("page", true),
    ("new", true),
    ("day", true),
    ("foo", true),
    ("bank", true),
    ("insurance", true),
    ("google", true),
    ("youtube", true),
    ("chrome", true),
    ("gle", true),
    ("esq", true),
    ("prof", true),
    ("phd", true),
    ("nexus", true),
    ("meme", true),
    ("mov", true),
    ("zip", true),
    ("accounts.google.com", true),
    ("mail.google.com", true),
    ("github.com", true),
    ("gitlab.com", true),
    ("twitter.com", true),
    ("x.com", true),
    ("facebook.com", true),
    ("instagram.com", true),
    ("whatsapp.com", true),
    ("paypal.com", false),
    ("stripe.com", true),
    ("dropbox.com", true),
    ("wikipedia.org", true),
    ("wikimedia.org", true),
    ("mozilla.org", true),
    ("torproject.org", true),
    ("cloudflare.com", true),
    ("linkedin.com", true),
    ("apple.com", false),
    ("icloud.com", true),
];

#[derive(Clone, Copy, Debug)]
struct Entry {
    /// Vencimento (s Unix).
    expires: i64,
    subdomains: bool,
}

#[derive(Default)]
pub struct Hsts {
    map: Mutex<HashMap<String, Entry>>,
    file: Option<PathBuf>,
}

impl Hsts {
    pub fn new(file: Option<PathBuf>, now: i64) -> Hsts {
        let mut map = HashMap::new();
        if let Some(text) = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()) {
            for line in text.lines() {
                let mut p = line.split('\t');
                let (Some(h), Some(e), Some(s)) = (p.next(), p.next(), p.next()) else {
                    continue;
                };
                let Ok(expires) = e.parse::<i64>() else {
                    continue;
                };
                if expires > now {
                    map.insert(
                        h.to_string(),
                        Entry {
                            expires,
                            subdomains: s == "1",
                        },
                    );
                }
            }
        }
        Hsts {
            map: Mutex::new(map),
            file,
        }
    }

    /// O host exige HTTPS?
    pub fn is_secure_host(&self, host: &str, now: i64) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
            return false;
        }
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let mut cur = host.as_str();
        let mut exact = true;
        loop {
            if let Some(e) = map.get(cur) {
                if e.expires > now && (exact || e.subdomains) {
                    return true;
                }
            }
            if let Some((_, sub)) = PRELOAD.iter().find(|(d, _)| *d == cur) {
                if exact || *sub {
                    return true;
                }
            }
            match cur.split_once('.') {
                Some((_, rest)) => {
                    cur = rest;
                    exact = false;
                }
                None => return false,
            }
        }
    }

    /// `http://`/`ws://` para um host HSTS vira `https://`/`wss://` (a
    /// porta 80 vira a padrão).
    pub fn upgrade(&self, url: &str, now: i64) -> Option<String> {
        let mut u = Url::parse(url).ok()?;
        let secure = match u.scheme() {
            "http" => "https",
            "ws" => "wss",
            _ => return None,
        };
        if !self.is_secure_host(u.host_str()?, now) {
            return None;
        }
        let port = u.port();
        u.set_scheme(secure).ok()?;
        if port == Some(80) {
            u.set_port(None).ok()?;
        }
        Some(u.to_string())
    }

    /// `Strict-Transport-Security` de uma resposta HTTPS.
    pub fn observe(&self, url: &Url, value: &str, now: i64) {
        if url.scheme() != "https" {
            return;
        }
        let Some(host) = url.host_str() else {
            return;
        };
        if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
            return;
        }
        let mut max_age = None;
        let mut subdomains = false;
        for d in value.split(';') {
            let (k, v) = d
                .split_once('=')
                .map_or((d.trim(), ""), |(k, v)| (k.trim(), v.trim()));
            match k.to_ascii_lowercase().as_str() {
                "max-age" => max_age = v.trim_matches('"').parse::<i64>().ok(),
                "includesubdomains" => subdomains = true,
                _ => {}
            }
        }
        let Some(max_age) = max_age else {
            return;
        };
        let host = host.to_ascii_lowercase();
        let changed = {
            let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
            if max_age <= 0 {
                map.remove(&host).is_some()
            } else {
                let old = map.insert(
                    host,
                    Entry {
                        expires: now + max_age,
                        subdomains,
                    },
                );
                // Só regrava o arquivo se algo relevante mudou (o mesmo
                // cabeçalho vem em toda resposta).
                old.is_none_or_differs(subdomains, now + max_age)
            }
        };
        if changed {
            self.save(now);
        }
    }

    fn save(&self, now: i64) {
        let Some(f) = &self.file else {
            return;
        };
        let mut text = String::new();
        for (h, e) in self.map.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            if e.expires > now {
                text.push_str(&format!("{h}\t{}\t{}\n", e.expires, u8::from(e.subdomains)));
            }
        }
        let tmp = f.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, f);
        }
    }
}

trait Changed {
    fn is_none_or_differs(&self, subdomains: bool, expires: i64) -> bool;
}

impl Changed for Option<Entry> {
    fn is_none_or_differs(&self, subdomains: bool, expires: i64) -> bool {
        match self {
            None => true,
            // Vencimento que andou mais de um dia também conta.
            Some(e) => e.subdomains != subdomains || (expires - e.expires).abs() > 86_400,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_preloaded_and_observed() {
        let h = Hsts::new(None, 0);
        assert_eq!(
            h.upgrade("http://github.com/x", 0).as_deref(),
            Some("https://github.com/x")
        );
        assert_eq!(
            h.upgrade("http://api.github.com:80/", 0).as_deref(),
            Some("https://api.github.com/")
        );
        assert!(h.upgrade("http://exemplo.dev/", 0).is_some());
        assert!(h.upgrade("http://paypal.com/", 0).is_some());
        assert!(h.upgrade("http://www.paypal.com/", 0).is_none());
        assert!(h.upgrade("http://site.com/", 0).is_none());
        let u = Url::parse("https://site.com/").unwrap();
        h.observe(&u, "max-age=100; includeSubDomains", 10);
        assert_eq!(
            h.upgrade("ws://a.site.com/s", 50).as_deref(),
            Some("wss://a.site.com/s")
        );
        assert!(h.upgrade("http://site.com/", 200).is_none(), "venceu");
        // Só de HTTPS e nunca de IP.
        h.observe(&Url::parse("http://outro.com/").unwrap(), "max-age=100", 10);
        h.observe(
            &Url::parse("https://127.0.0.1/").unwrap(),
            "max-age=100",
            10,
        );
        assert!(h.upgrade("http://outro.com/", 20).is_none());
        assert!(h.upgrade("http://127.0.0.1/", 20).is_none());
        h.observe(&u, "max-age=0", 20);
        assert!(h.upgrade("http://site.com/", 30).is_none());
    }

    #[test]
    fn persists() {
        let dir = std::env::temp_dir().join(format!("rush-hsts-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("HSTS.txt");
        let h = Hsts::new(Some(f.clone()), 0);
        h.observe(&Url::parse("https://p.com/").unwrap(), "max-age=1000", 1);
        let h2 = Hsts::new(Some(f), 2);
        assert!(h2.is_secure_host("p.com", 2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
