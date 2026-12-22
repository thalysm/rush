//! DNS sobre HTTPS (RFC 8484): as consultas de nome vão cifradas a um
//! servidor escolhido, em vez de em claro ao da rede.
//!
//! O nome do próprio servidor é resolvido pelo sistema (o TLS garante que é
//! ele). Nomes da rede local nunca saem: `localhost`, `.local`, `.lan`, nomes
//! sem ponto. As consultas levam preenchimento até 128 bytes (RFC 8467), para
//! o tamanho não dizer o nome.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, UdpSocket};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use url::Url;

use crate::http::{Clock, Hop, Transport};
use crate::proxy::ProxyConfig;

/// Servidor de DNS sobre HTTPS escolhido.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doh {
    /// Endereço (`https://dns.exemplo/dns-query`; o `{?dns}` do final de um
    /// modelo é aceito e ignorado).
    pub url: String,
    /// Sem resposta do servidor, a página não abre (nunca cai para o DNS da
    /// rede).
    pub strict: bool,
}

/// Prazo de uma consulta: com o DNS da rede de reserva, desiste cedo.
const FALLBACK_AFTER: Duration = Duration::from_millis(2500);
const STRICT_LIMIT: Duration = Duration::from_secs(8);
/// Tempo a mais pelo outro tipo de endereço (RFC 8305, seção 3).
const RESOLUTION_DELAY: Duration = Duration::from_millis(50);
/// Depois de algumas falhas seguidas, o servidor descansa.
const FAILURES: u32 = 3;
const REST: Duration = Duration::from_secs(30);
const MAX_REPLY: usize = 64 << 10;

const TYPE_A: u16 = 1;
const TYPE_CNAME: u16 = 5;
const TYPE_AAAA: u16 = 28;

/// Endereço aceitável: `https` (ou `http` no próprio computador, em testes).
pub fn parse_url(url: &str) -> Option<Url> {
    let u = Url::parse(url.trim().trim_end_matches("{?dns}")).ok()?;
    let loopback = matches!(u.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    let ok = u.scheme() == "https" || (u.scheme() == "http" && loopback);
    (ok && u.host_str().is_some() && u.username().is_empty() && u.password().is_none()).then_some(u)
}

/// O nome é da rede local (ou não é um nome público)?
pub fn is_local_name(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    !h.contains('.')
        || [
            ".localhost",
            ".local",
            ".lan",
            ".internal",
            ".intranet",
            ".corp",
            ".home",
            ".home.arpa",
            ".test",
            ".onion",
        ]
        .iter()
        .any(|s| h.ends_with(s))
}

pub(crate) struct Client {
    conf: Doh,
    url: Option<Url>,
    transport: Arc<Transport>,
    failures: AtomicU32,
    resting: Mutex<Option<Instant>>,
}

/// Endereços e por quanto tempo valem.
pub(crate) type Answer = (Vec<IpAddr>, Duration);

impl Client {
    pub fn new(conf: Doh, proxy: ProxyConfig, log: bool) -> Client {
        Client {
            url: parse_url(&conf.url),
            conf,
            transport: Arc::new(Transport::new(proxy, log)),
            failures: AtomicU32::new(0),
            resting: Mutex::new(None),
        }
    }

    pub fn conf(&self) -> &Doh {
        &self.conf
    }

    /// `Ok(None)`: use o DNS da rede.
    pub fn lookup(&self, host: &str, deadline: Instant) -> io::Result<Option<Answer>> {
        if is_local_name(host) {
            return Ok(None);
        }
        if !self.conf.strict {
            let r = *self.resting.lock().unwrap_or_else(|e| e.into_inner());
            if r.is_some_and(|t| t.elapsed() < REST) {
                return Ok(None);
            }
        }
        let limit = if self.conf.strict {
            STRICT_LIMIT
        } else {
            FALLBACK_AFTER
        };
        match self.query_both(host, deadline.min(Instant::now() + limit)) {
            Ok(a) => {
                self.failures.store(0, Ordering::Relaxed);
                Ok(Some(a))
            }
            Err(e) if self.conf.strict => {
                Err(io::Error::new(e.kind(), format!("DNS seguro: {host}: {e}")))
            }
            // O servidor respondeu que o nome não existe: pode ser um nome
            // que só a rede daqui conhece.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => {
                if self.transport.log {
                    eprintln!("[rede] DNS seguro falhou para {host}: {e}");
                }
                if self.failures.fetch_add(1, Ordering::Relaxed) + 1 >= FAILURES {
                    self.failures.store(0, Ordering::Relaxed);
                    *self.resting.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                }
                Ok(None)
            }
        }
    }

    /// `A` e, se há rota IPv6, `AAAA`, ao mesmo tempo.
    fn query_both(&self, host: &str, deadline: Instant) -> io::Result<Answer> {
        let url = self
            .url
            .clone()
            .ok_or_else(|| io::Error::other("endereço do servidor inválido"))?;
        let types: &[u16] = if has_ipv6_route() {
            &[TYPE_AAAA, TYPE_A]
        } else {
            &[TYPE_A]
        };
        let (tx, rx) = mpsc::channel();
        for &ty in types {
            let (tx, url, host) = (tx.clone(), url.clone(), host.to_string());
            let transport = self.transport.clone();
            std::thread::Builder::new()
                .name("rush-doh".into())
                .spawn(move || {
                    let _ = tx.send((ty, query(&transport, &url, &host, ty, deadline)));
                })?;
        }
        drop(tx);
        let mut got: Vec<(u16, Answer)> = Vec::new();
        let mut error = None;
        for _ in types {
            let mut left = deadline.saturating_duration_since(Instant::now());
            if !got.is_empty() {
                left = left.min(RESOLUTION_DELAY);
            }
            match rx.recv_timeout(left) {
                Ok((ty, Ok(a))) if !a.0.is_empty() => got.push((ty, a)),
                Ok((_, Ok(_))) => {}
                Ok((_, Err(e))) => error = Some(e),
                Err(_) if got.is_empty() => return Err(crate::conn::timed_out("DNS seguro")),
                Err(_) => break,
            }
        }
        if got.is_empty() {
            return Err(error
                .unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "nome sem endereços")));
        }
        got.sort_by_key(|(ty, _)| *ty != TYPE_AAAA);
        let ttl = got.iter().map(|(_, a)| a.1).min().unwrap_or_default();
        Ok((got.into_iter().flat_map(|(_, a)| a.0).collect(), ttl))
    }
}

/// O sistema tem para onde mandar IPv6? (Escolher a rota não envia nada.)
fn has_ipv6_route() -> bool {
    UdpSocket::bind("[::]:0")
        .and_then(|s| s.connect("[2001:4860:4860::8888]:53"))
        .is_ok()
}

fn query(t: &Transport, url: &Url, host: &str, ty: u16, deadline: Instant) -> io::Result<Answer> {
    let msg = encode_query(host, ty)?;
    let mut url = url.clone();
    let mut q = url.query().map(|q| format!("{q}&")).unwrap_or_default();
    q.push_str("dns=");
    q.push_str(&base64url(&msg));
    url.set_query(Some(&q));
    let left = deadline.saturating_duration_since(Instant::now());
    let mut raw = t
        .send(&Hop {
            method: "GET",
            url: &url,
            headers: &[("accept".into(), "application/dns-message".into())],
            body: None,
            priority: 5,
            clock: Clock::new(left, left),
        })
        .map_err(io::Error::other)?;
    if raw.status != 200 {
        return Err(io::Error::other(format!(
            "o servidor respondeu {}",
            raw.status
        )));
    }
    let mut body = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = raw.body.read_chunk(&mut buf).map_err(io::Error::other)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
        if body.len() > MAX_REPLY {
            return Err(io::Error::other("resposta grande demais"));
        }
    }
    parse_reply(&body, host, ty)
}

fn base64url(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut o = String::with_capacity(b.len() * 4 / 3 + 3);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            o.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    o
}

/// Consulta com um nome, `RD`, e um `OPT` (EDNS) que a preenche até 128 B.
fn encode_query(host: &str, ty: u16) -> io::Result<Vec<u8>> {
    let bad = || io::Error::new(io::ErrorKind::InvalidInput, "nome inválido");
    let name = host.trim_end_matches('.');
    if name.is_empty() || name.len() > 253 || !name.is_ascii() {
        return Err(bad());
    }
    // ID 0 (o HTTP já casa pedido e resposta), RD, 1 pergunta, 1 adicional.
    let mut m = vec![0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 1];
    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(bad());
        }
        m.push(label.len() as u8);
        m.extend_from_slice(label.as_bytes());
    }
    m.push(0);
    m.extend_from_slice(&ty.to_be_bytes());
    m.extend_from_slice(&[0, 1]);
    // OPT: nome raiz, tipo 41, 4096 B de UDP, sem flags; opção 12 (padding).
    m.extend_from_slice(&[0, 0, 41, 0x10, 0, 0, 0, 0, 0]);
    let total = m.len() + 6;
    let pad = total.div_ceil(128) * 128 - total;
    m.extend_from_slice(&(pad as u16 + 4).to_be_bytes());
    m.extend_from_slice(&[0, 12]);
    m.extend_from_slice(&(pad as u16).to_be_bytes());
    m.resize(m.len() + pad, 0);
    Ok(m)
}

/// Lê um nome (com compressão) e devolve também onde ele termina.
fn read_name(m: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut end = None;
    for _ in 0..128 {
        let n = *m.get(at)? as usize;
        match n {
            0 => return Some((out, end.unwrap_or(at + 1))),
            1..=63 => {
                let l = m.get(at + 1..at + 1 + n)?;
                if !out.is_empty() {
                    out.push('.');
                }
                out.extend(l.iter().map(|&b| b.to_ascii_lowercase() as char));
                if out.len() > 255 {
                    return None;
                }
                at += 1 + n;
            }
            0xc0.. => {
                let to = (n & 0x3f) << 8 | *m.get(at + 1)? as usize;
                end = end.or(Some(at + 2));
                // Só para trás: um laço de ponteiros não prende.
                if to >= at {
                    return None;
                }
                at = to;
            }
            _ => return None,
        }
    }
    None
}

/// Endereços de `host` na resposta, seguindo os `CNAME`.
fn parse_reply(m: &[u8], host: &str, ty: u16) -> io::Result<Answer> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "resposta malformada");
    let u16_at = |i: usize| -> io::Result<u16> {
        Ok(u16::from_be_bytes([
            *m.get(i).ok_or_else(bad)?,
            *m.get(i + 1).ok_or_else(bad)?,
        ]))
    };
    let flags = u16_at(2)?;
    if flags & 0x8000 == 0 {
        return Err(bad());
    }
    match flags & 15 {
        0 => {}
        3 => return Err(io::Error::new(io::ErrorKind::NotFound, "o nome não existe")),
        c => return Err(io::Error::other(format!("erro {c} do servidor"))),
    }
    let want = host.trim_end_matches('.').to_ascii_lowercase();
    let mut at = 12;
    for _ in 0..u16_at(4)? {
        let (q, next) = read_name(m, at).ok_or_else(bad)?;
        if q != want {
            return Err(bad());
        }
        at = next + 4;
    }
    let mut names = vec![want];
    let mut ips = Vec::new();
    let mut ttl = u32::MAX;
    for _ in 0..u16_at(6)?.min(256) {
        let (owner, next) = read_name(m, at).ok_or_else(bad)?;
        let (kind, class) = (u16_at(next)?, u16_at(next + 2)?);
        let t = (u16_at(next + 4)? as u32) << 16 | u16_at(next + 6)? as u32;
        let len = u16_at(next + 8)? as usize;
        let start = next + 10;
        let data = m.get(start..start + len).ok_or_else(bad)?;
        at = start + len;
        if class != 1 || !names.contains(&owner) {
            continue;
        }
        match kind {
            TYPE_CNAME => {
                names.push(read_name(m, start).ok_or_else(bad)?.0);
                ttl = ttl.min(t);
            }
            TYPE_A if ty == TYPE_A => {
                let b: [u8; 4] = data.try_into().map_err(|_| bad())?;
                ips.push(IpAddr::V4(Ipv4Addr::from(b)));
                ttl = ttl.min(t);
            }
            TYPE_AAAA if ty == TYPE_AAAA => {
                let b: [u8; 16] = data.try_into().map_err(|_| bad())?;
                ips.push(IpAddr::V6(Ipv6Addr::from(b)));
                ttl = ttl.min(t);
            }
            _ => {}
        }
    }
    Ok((ips, Duration::from_secs(ttl.clamp(30, 3600) as u64)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Resposta com um `CNAME` (alvo comprimido) e dois `A`.
    fn sample() -> Vec<u8> {
        let mut m = vec![0, 0, 0x81, 0x80, 0, 1, 0, 3, 0, 0, 0, 0];
        m.extend_from_slice(b"\x03www\x07exemplo\x03com\x00\x00\x01\x00\x01");
        // www.exemplo.com CNAME cdn.exemplo.com (exemplo.com está em 16)
        m.extend_from_slice(b"\xc0\x0c\x00\x05\x00\x01\x00\x00\x01\x2c\x00\x06\x03cdn\xc0\x10");
        let cdn = m.len() - 6;
        for ip in [[93, 184, 216, 34], [93, 184, 216, 35]] {
            m.extend_from_slice(&[0xc0, cdn as u8, 0, 1, 0, 1, 0, 0, 0, 200, 0, 4]);
            m.extend_from_slice(&ip);
        }
        m
    }

    #[test]
    fn queries_are_padded_and_replies_follow_cnames() {
        for h in ["a.com", "um-nome-bem-mais-comprido.exemplo.com.br"] {
            let q = encode_query(h, TYPE_A).unwrap();
            assert_eq!(q.len(), 128);
            assert_eq!(read_name(&q, 12).unwrap().0, h);
        }
        assert!(encode_query(&"a".repeat(64), TYPE_A).is_err());
        assert!(encode_query("a..b", TYPE_A).is_err());
        assert_eq!(base64url(b"\xff\xfe\xfd\xfc"), "__79_A");
        let (ips, ttl) = parse_reply(&sample(), "WWW.exemplo.com.", TYPE_A).unwrap();
        assert_eq!(ips.len(), 2);
        assert_eq!(ips[0].to_string(), "93.184.216.34");
        assert_eq!(ttl.as_secs(), 200);
        // Resposta para outro nome não serve.
        assert!(parse_reply(&sample(), "outro.com", TYPE_A).is_err());
        let mut nx = sample();
        nx[3] = 0x83;
        assert_eq!(
            parse_reply(&nx, "www.exemplo.com", TYPE_A)
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn hostile_replies_do_not_panic() {
        let good = sample();
        for n in 0..good.len() {
            let _ = parse_reply(&good[..n], "www.exemplo.com", TYPE_A);
        }
        for i in 0..good.len() {
            for v in [0, 1, 0x3f, 0x40, 0x80, 0xc0, 0xff] {
                let mut m = good.clone();
                m[i] = v;
                let _ = parse_reply(&m, "www.exemplo.com", TYPE_A);
            }
        }
        // Ponteiro para si mesmo.
        assert!(read_name(b"\xc0\x00", 0).is_none());
    }

    #[test]
    fn urls_and_local_names() {
        assert!(parse_url("https://dns.exemplo/dns-query{?dns}").is_some());
        assert!(parse_url("http://127.0.0.1:80/q").is_some());
        for u in [
            "http://dns.exemplo/q",
            "https://u:p@dns.exemplo/",
            "dns.exemplo",
            "",
        ] {
            assert!(parse_url(u).is_none(), "{u}");
        }
        for h in [
            "localhost",
            "nas",
            "impressora.local",
            "roteador.lan",
            "a.home.arpa",
        ] {
            assert!(is_local_name(h), "{h}");
        }
        assert!(!is_local_name("exemplo.com") && !is_local_name("local.com"));
    }

    /// Pergunta aos servidores de verdade (precisa de rede).
    #[test]
    #[ignore]
    fn real_servers() {
        for url in [
            "https://cloudflare-dns.com/dns-query",
            "https://dns.quad9.net/dns-query",
            "https://dns.google/dns-query",
        ] {
            let conf = Doh {
                url: url.into(),
                strict: true,
            };
            let c = Client::new(conf, ProxyConfig::default(), false);
            for h in ["www.wikipedia.org", "g1.globo.com", "www.wikipedia.org"] {
                let t = Instant::now();
                let (ips, ttl) = c
                    .lookup(h, t + Duration::from_secs(10))
                    .unwrap()
                    .expect("respondido pelo servidor");
                println!("{url} {h}: {ips:?} {ttl:?} em {:?}", t.elapsed());
                assert!(!ips.is_empty());
            }
            let e = c.lookup(
                "nao-existe-mesmo.example.com",
                Instant::now() + STRICT_LIMIT,
            );
            assert_eq!(e.unwrap_err().kind(), io::ErrorKind::NotFound);
        }
    }
}
