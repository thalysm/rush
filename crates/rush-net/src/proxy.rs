//! Proxy do sistema.
//!
//! Ordem: variáveis de ambiente (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`,
//! `NO_PROXY`, em maiúsculas ou minúsculas) e, no Windows, as configurações
//! de Internet do usuário (as mesmas do WinINET/Edge/Chrome:
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`,
//! `ProxyEnable`, `ProxyServer`, `ProxyOverride`). Proxy automático (PAC,
//! WPAD) não é suportado: fica registrado no log e a conexão é direta.
//! Só proxies HTTP (túnel `CONNECT` para HTTPS e WebSocket seguro); SOCKS
//! é ignorado. `localhost` e endereços de loopback nunca passam pelo proxy.

use url::Url;

use crate::conn::ProxyAddr;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyConfig {
    pub http: Option<ProxyAddr>,
    pub https: Option<ProxyAddr>,
    /// Exceções: `*.dominio`, `.dominio`, `dominio`, prefixos de IP `10.*`;
    /// `<local>` (nomes sem ponto).
    pub bypass: Vec<String>,
}

/// `http://usuario@host:porta/`, `host:porta` ou `host` (porta 80).
pub fn parse_addr(s: &str) -> Option<ProxyAddr> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let s = if s.contains("://") {
        let (scheme, rest) = s.split_once("://")?;
        if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
            return None;
        }
        rest
    } else {
        s
    };
    let s = s.split('/').next()?;
    let s = s.rsplit('@').next()?;
    let (host, port) = if let Some(rest) = s.strip_prefix('[') {
        let (h, p) = rest.split_once(']')?;
        (
            h.to_string(),
            p.strip_prefix(':').and_then(|p| p.parse().ok()),
        )
    } else {
        match s.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().ok()),
            None => (s.to_string(), None),
        }
    };
    (!host.is_empty()).then(|| ProxyAddr {
        host,
        port: port.unwrap_or(80),
        auth: None,
    })
}

impl ProxyConfig {
    /// O proxy do sistema (ambiente, depois o registro no Windows).
    pub fn from_system(log: bool) -> ProxyConfig {
        let env = |names: &[&str]| {
            names
                .iter()
                .find_map(|n| std::env::var(n).ok().filter(|v| !v.trim().is_empty()))
        };
        let all = env(&["ALL_PROXY", "all_proxy"]);
        let http = env(&["HTTP_PROXY", "http_proxy"]).or_else(|| all.clone());
        let https = env(&["HTTPS_PROXY", "https_proxy"]).or(all);
        if http.is_some() || https.is_some() {
            let bypass = env(&["NO_PROXY", "no_proxy"])
                .map(|v| {
                    v.split(',')
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            return ProxyConfig {
                http: http.as_deref().and_then(parse_addr),
                https: https.as_deref().and_then(parse_addr),
                bypass,
            };
        }
        system(log)
    }

    /// `ProxyServer` do Windows: `host:porta` (todos os protocolos) ou
    /// `http=h:p;https=h:p;socks=...`.
    pub fn from_windows_strings(server: &str, overrides: &str) -> ProxyConfig {
        let mut c = ProxyConfig::default();
        if server.contains('=') {
            for part in server.split(';') {
                if let Some((k, v)) = part.split_once('=') {
                    match k.trim().to_ascii_lowercase().as_str() {
                        "http" => c.http = parse_addr(v),
                        "https" => c.https = parse_addr(v),
                        _ => {}
                    }
                }
            }
        } else {
            c.http = parse_addr(server);
            c.https = c.http.clone();
        }
        c.bypass = overrides
            .split(';')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        c
    }

    /// O proxy para esta URL (`None`: direto).
    pub fn for_url(&self, url: &Url) -> Option<ProxyAddr> {
        let p = match url.scheme() {
            "https" | "wss" => self.https.as_ref(),
            _ => self.http.as_ref(),
        }?;
        let host = url
            .host_str()?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if host == "localhost"
            || host.ends_with(".localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        {
            return None;
        }
        for b in &self.bypass {
            if b == "*" {
                return None;
            }
            if b == "<local>" {
                if !host.contains('.') {
                    return None;
                }
                continue;
            }
            let b = b.split("://").last().unwrap_or(b);
            let pat = b.split(':').next().unwrap_or(b);
            if let Some(suffix) = pat.strip_prefix("*.") {
                if host == suffix || host.ends_with(&format!(".{suffix}")) {
                    return None;
                }
            } else if let Some(suffix) = pat.strip_prefix('.') {
                if host.ends_with(&format!(".{suffix}")) || host == suffix {
                    return None;
                }
            } else if let Some(prefix) = pat.strip_suffix('*') {
                if host.starts_with(prefix) {
                    return None;
                }
            } else if host == pat || host.ends_with(&format!(".{pat}")) {
                return None;
            }
        }
        Some(p.clone())
    }
}

#[cfg(not(windows))]
fn system(_log: bool) -> ProxyConfig {
    ProxyConfig::default()
}

#[cfg(windows)]
fn system(log: bool) -> ProxyConfig {
    win::system(log)
}

#[cfg(windows)]
mod win {
    //! Leitura do registro pelo `advapi32` (sem crates).

    use super::ProxyConfig;

    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            sub_key: *const u16,
            value: *const u16,
            flags: u32,
            ty: *mut u32,
            data: *mut core::ffi::c_void,
            len: *mut u32,
        ) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn get_dword(name: &str) -> Option<u32> {
        let (k, n) = (wide(KEY), wide(name));
        let mut v: u32 = 0;
        let mut len = 4u32;
        // SAFETY: cadeias terminadas em zero e um DWORD de 4 bytes; `len`
        // diz o tamanho do destino.
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut v as *mut u32).cast(),
                &mut len,
            )
        };
        (r == 0).then_some(v)
    }

    fn get_string(name: &str) -> Option<String> {
        let (k, n) = (wide(KEY), wide(name));
        let mut len = 0u32;
        // SAFETY: a primeira chamada só pergunta o tamanho (destino nulo).
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut len,
            )
        };
        if r != 0 || len == 0 {
            return None;
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        let mut len2 = (buf.len() * 2) as u32;
        // SAFETY: `buf` tem `len2` bytes.
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                n.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len2,
            )
        };
        if r != 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    pub fn system(log: bool) -> ProxyConfig {
        if log && get_string("AutoConfigURL").is_some_and(|s| !s.is_empty()) {
            eprintln!("[rede] proxy automático (PAC) configurado no sistema: não suportado, conexão direta");
        }
        if get_dword("ProxyEnable") != Some(1) {
            return ProxyConfig::default();
        }
        let server = get_string("ProxyServer").unwrap_or_default();
        let overrides = get_string("ProxyOverride").unwrap_or_default();
        let c = ProxyConfig::from_windows_strings(&server, &overrides);
        if log {
            eprintln!(
                "[rede] proxy do sistema: http={:?} https={:?}",
                c.http, c.https
            );
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_bypasses() {
        assert_eq!(
            parse_addr("http://u:p@proxy.lan:3128/"),
            Some(ProxyAddr {
                host: "proxy.lan".into(),
                port: 3128,
                auth: None
            })
        );
        assert_eq!(parse_addr("socks5://x:1"), None);
        let c = ProxyConfig::from_windows_strings(
            "http=p1:8080;https=p2:8443;socks=s:1080",
            "*.local;<local>;10.*;intra.com",
        );
        assert_eq!(c.http.as_ref().unwrap().host, "p1");
        assert_eq!(c.https.as_ref().unwrap().port, 8443);
        let u = |s: &str| Url::parse(s).unwrap();
        assert!(c.for_url(&u("https://a.com/")).is_some());
        assert!(c.for_url(&u("https://x.local/")).is_none());
        assert!(c.for_url(&u("http://servidor/")).is_none());
        assert!(c.for_url(&u("http://10.0.0.5/")).is_none());
        assert!(c.for_url(&u("https://w.intra.com/")).is_none());
        assert!(c.for_url(&u("http://127.0.0.1:9/")).is_none());
        let one = ProxyConfig::from_windows_strings("p:3128", "");
        assert_eq!(one.http, one.https);
        // O registro deste computador é lido sem falhar.
        let _ = ProxyConfig::from_system(false);
    }
}
