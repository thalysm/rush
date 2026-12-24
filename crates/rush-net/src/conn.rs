//! Conexões: resolução de nomes (com cache curto), *happy eyeballs*
//! (RFC 8305: IPv6 e IPv4 intercalados, uma tentativa nova a cada 250 ms
//! até uma vencer), túnel por proxy HTTP (`CONNECT`) e o TLS do sistema
//! (`native-tls`: SChannel no Windows) com ALPN `h2`/`http/1.1`.
//!
//! O certificado do servidor é validado pelo sistema; daqui se lê a lista
//! de nomes (`subjectAltName`) para decidir se uma conexão HTTP/2 pode ser
//! reaproveitada por outro host (*coalescing*) e o resumo que o painel do
//! site mostra (`certs`). Um certificado recusado vira um erro reconhecível
//! para a página de aviso.

use crate::certs::{der, CertInfo};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Espera entre o início de duas tentativas de conexão (RFC 8305, seção 5).
const ATTEMPT_DELAY: Duration = Duration::from_millis(250);
/// Quanto esperar pelos dados de um certificado que o Windows já recusou: a
/// resposta (a página de aviso) não muda, só fica sem os detalhes.
const PROBE_MAX: Duration = Duration::from_secs(4);
/// Quanto tempo um resultado de DNS vale (o sistema também tem cache).
const DNS_TTL: Duration = Duration::from_secs(60);

/// O fluxo de bytes de uma conexão: TCP puro ou TLS sobre TCP.
pub enum Io {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Io {
    /// O soquete TCP por baixo (prazos, `peek`, modo não bloqueante).
    pub fn tcp(&self) -> &TcpStream {
        match self {
            Io::Plain(s) => s,
            Io::Tls(s) => s.get_ref(),
        }
    }

    /// A conexão ainda parece viva? (Sem bytes pendentes nem fim de fluxo:
    /// uma conexão ociosa que recebeu algo — um `close_notify`, um FIN —
    /// não serve mais.)
    pub fn idle_alive(&self) -> bool {
        let tcp = self.tcp();
        if tcp.set_nonblocking(true).is_err() {
            return false;
        }
        let mut b = [0u8; 1];
        let alive = matches!(tcp.peek(&mut b), Err(e) if e.kind() == io::ErrorKind::WouldBlock);
        tcp.set_nonblocking(false).is_ok() && alive
    }
}

impl Read for Io {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Io::Plain(s) => s.read(buf),
            Io::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Io {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Io::Plain(s) => s.write(buf),
            Io::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Io::Plain(s) => s.flush(),
            Io::Tls(s) => s.flush(),
        }
    }
}

/// Resultado de [`drain`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drained {
    /// Leu tudo o que havia (o próximo byte depende do soquete).
    Empty,
    /// Parou em `max`: pode haver mais já decifrado dentro do TLS, que um
    /// `peek` no soquete não vê; leia de novo antes de esperar.
    More,
    /// Fim do fluxo.
    Eof,
}

/// Lê sem bloquear tudo o que houver (inclusive o que o TLS já decifrou),
/// até `max` bytes. O soquete volta ao modo bloqueante no fim.
pub fn drain(io: &mut Io, buf: &mut Vec<u8>, tmp: &mut [u8], max: usize) -> io::Result<Drained> {
    io.tcp().set_nonblocking(true)?;
    let mut got = 0;
    let r = loop {
        match io.read(tmp) {
            Ok(0) => break Ok(Drained::Eof),
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                got += n;
                if got >= max {
                    break Ok(Drained::More);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break Ok(Drained::Empty),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => break Err(e),
        }
    };
    let _ = io.tcp().set_nonblocking(false);
    r
}

/// Proxy HTTP (`host:porta`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyAddr {
    pub host: String,
    pub port: u16,
    /// `Proxy-Authorization` da sessão, se a pessoa já entrou nele.
    pub auth: Option<String>,
}

impl ProxyAddr {
    pub fn name(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// Começo do erro de um túnel que o proxy só abre com login; depois dele vem
/// o desafio.
pub const PROXY_LOGIN: &str = "o proxy pede login: ";

/// O que discar.
pub struct Dial<'a> {
    pub https: bool,
    pub host: &'a str,
    pub port: u16,
    /// Oferecer `h2` no ALPN (WebSocket e o modo HTTP/1.1 não oferecem).
    pub offer_h2: bool,
    pub proxy: Option<&'a ProxyAddr>,
    pub deadline: Instant,
}

/// Uma conexão aberta.
pub struct Conn {
    pub io: Io,
    /// O servidor escolheu `h2` no ALPN.
    pub h2: bool,
    /// Endereço do servidor (ou do proxy).
    pub peer: Option<IpAddr>,
    /// Nomes DNS do certificado (minúsculas).
    pub names: Vec<String>,
    /// Tempo de DNS + TCP + TLS.
    pub took: Duration,
    /// Cada fase: DNS, TCP (com o túnel do proxy) e TLS.
    pub phases: [Duration; 3],
}

/// Erro de prazo (o chamador distingue de outros erros de E/S).
pub fn timed_out(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, format!("{what}: tempo esgotado"))
}

fn left(deadline: Instant) -> io::Result<Duration> {
    let d = deadline.saturating_duration_since(Instant::now());
    if d.is_zero() {
        Err(timed_out("conexão"))
    } else {
        Ok(d)
    }
}

/// Resolução de nomes com cache curto e prazo (o `getaddrinfo` do sistema
/// não tem prazo: roda numa thread e o chamador desiste no prazo).
#[derive(Default)]
pub struct Dns {
    /// Endereços e quando vencem.
    cache: Mutex<HashMap<String, (Instant, Vec<IpAddr>)>>,
    doh: Mutex<Option<Arc<crate::doh::Client>>>,
}

impl Dns {
    /// Liga, troca ou desliga o DNS sobre HTTPS.
    pub fn set_doh(&self, conf: Option<crate::Doh>, proxy: &crate::proxy::ProxyConfig, log: bool) {
        let mut g = self.doh.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().map(|c| c.conf()) == conf.as_ref() {
            return;
        }
        *g = conf.map(|c| Arc::new(crate::doh::Client::new(c, proxy.clone(), log)));
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    pub fn lookup(&self, host: &str, deadline: Instant) -> io::Result<Vec<IpAddr>> {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = bare.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        let key = bare.to_ascii_lowercase();
        if let Some((t, v)) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            if *t > Instant::now() {
                return Ok(v.clone());
            }
        }
        let doh = self.doh.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(c) = doh {
            if let Some((ips, ttl)) = c.lookup(&key, deadline)? {
                self.keep(key, &ips, ttl);
                return Ok(ips);
            }
        }
        let (tx, rx) = mpsc::channel();
        let name = format!("{key}:0");
        std::thread::Builder::new()
            .name("rush-dns".into())
            .spawn(move || {
                let r = name
                    .to_socket_addrs()
                    .map(|a| a.map(|s| s.ip()).collect::<Vec<_>>());
                let _ = tx.send(r);
            })?;
        let ips = match rx.recv_timeout(left(deadline)?) {
            Ok(r) => r.map_err(|e| io::Error::new(e.kind(), format!("DNS: {key}: {e}")))?,
            Err(_) => return Err(timed_out("DNS")),
        };
        if ips.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("DNS: {key} sem endereços"),
            ));
        }
        self.keep(key, &ips, DNS_TTL);
        Ok(ips)
    }

    fn keep(&self, key: String, ips: &[IpAddr], ttl: Duration) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, (Instant::now() + ttl, ips.to_vec()));
    }

    /// Endereços já conhecidos (sem ir ao DNS).
    pub fn cached(&self, host: &str) -> Option<Vec<IpAddr>> {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = bare.parse::<IpAddr>() {
            return Some(vec![ip]);
        }
        let g = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        g.get(&bare.to_ascii_lowercase())
            .filter(|(t, _)| *t > Instant::now())
            .map(|(_, v)| v.clone())
    }
}

/// Ordem das tentativas (RFC 8305, seção 4): famílias intercaladas,
/// começando pela do primeiro endereço que o sistema devolveu.
pub fn interleave(ips: &[IpAddr]) -> Vec<IpAddr> {
    let Some(first) = ips.first() else {
        return Vec::new();
    };
    let (mut a, mut b): (Vec<IpAddr>, Vec<IpAddr>) =
        ips.iter().partition(|ip| ip.is_ipv6() == first.is_ipv6());
    a.dedup();
    b.dedup();
    let mut out = Vec::with_capacity(ips.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() {
            out.push(a[i]);
            i += 1;
        }
        if j < b.len() {
            out.push(b[j]);
            j += 1;
        }
    }
    out
}

/// *Happy eyeballs*: começa pelo primeiro endereço e, a cada
/// [`ATTEMPT_DELAY`] sem resposta (ou logo após uma falha), abre mais uma
/// tentativa em paralelo. A primeira que conectar vence; as outras são
/// fechadas ao terminar.
pub fn connect_tcp(ips: &[IpAddr], port: u16, deadline: Instant) -> io::Result<TcpStream> {
    let order = interleave(ips);
    let (tx, rx) = mpsc::channel::<io::Result<TcpStream>>();
    let mut next = 0;
    let mut running = 0;
    let mut last_err: Option<io::Error> = None;
    // Cada volta do laço começa a próxima tentativa: depois de uma falha ou
    // de ATTEMPT_DELAY sem resposta (RFC 8305).
    loop {
        if next < order.len() {
            let addr = SocketAddr::new(order[next], port);
            next += 1;
            let budget = left(deadline)?;
            let tx = tx.clone();
            let spawned = std::thread::Builder::new()
                .name("rush-connect".into())
                .spawn(move || {
                    let _ = tx.send(TcpStream::connect_timeout(&addr, budget));
                });
            match spawned {
                Ok(_) => running += 1,
                Err(e) => last_err = Some(e),
            }
        }
        if running == 0 {
            if next < order.len() {
                continue;
            }
            return Err(last_err.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "nenhum endereço para conectar")
            }));
        }
        let remaining = left(deadline)?;
        let wait = if next < order.len() {
            ATTEMPT_DELAY.min(remaining)
        } else {
            remaining
        };
        match rx.recv_timeout(wait) {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => {
                running -= 1;
                last_err = Some(e);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if Instant::now() >= deadline {
                    return Err(timed_out("conexão TCP"));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(last_err.unwrap_or_else(|| timed_out("conexão TCP")))
            }
        }
    }
}

/// Conector TLS. `insecure`: aceita certificado inválido (só para hosts
/// com exceção aberta pela pessoa, ou para ler o certificado recusado).
fn connector_with(offer_h2: bool, insecure: bool) -> io::Result<native_tls::TlsConnector> {
    static H2: OnceLock<Option<native_tls::TlsConnector>> = OnceLock::new();
    static H1: OnceLock<Option<native_tls::TlsConnector>> = OnceLock::new();
    static H2_INSECURE: OnceLock<Option<native_tls::TlsConnector>> = OnceLock::new();
    static H1_INSECURE: OnceLock<Option<native_tls::TlsConnector>> = OnceLock::new();
    let cell = match (offer_h2, insecure) {
        (true, false) => &H2,
        (false, false) => &H1,
        (true, true) => &H2_INSECURE,
        (false, true) => &H1_INSECURE,
    };
    cell.get_or_init(|| {
        let mut b = native_tls::TlsConnector::builder();
        if offer_h2 {
            b.request_alpns(&["h2", "http/1.1"]);
        } else {
            b.request_alpns(&["http/1.1"]);
        }
        if insecure {
            b.danger_accept_invalid_certs(true);
            b.danger_accept_invalid_hostnames(true);
        }
        b.build().ok()
    })
    .clone()
    .ok_or_else(|| io::Error::other("TLS indisponível"))
}

/// O certificado foi recusado? Abre outra conexão aceitando qualquer
/// certificado só para lê-lo (nada é enviado por ela): se o aperto de mão
/// passar assim, o problema era o certificado. `known`: o sistema já disse
/// que era; a leitura só serve aos detalhes e não segura o aviso.
fn probe_rejected_cert(d: &Dial, dns: &Dns, sni: &str, why: &str, known: bool) -> Option<CertInfo> {
    let limit = if known {
        d.deadline.min(Instant::now() + PROBE_MAX)
    } else {
        d.deadline
    };
    let (host, port) = match d.proxy {
        Some(p) => (p.host.as_str(), p.port),
        None => (d.host, d.port),
    };
    let ips = dns.lookup(host, limit).ok()?;
    let mut tcp = connect_tcp(&ips, port, limit).ok()?;
    tcp.set_read_timeout(Some(left(limit).ok()?)).ok()?;
    tcp.set_write_timeout(Some(left(limit).ok()?)).ok()?;
    if d.proxy.is_some() {
        let auth = d.proxy.and_then(|p| p.auth.as_deref());
        tunnel(&mut tcp, d.host, d.port, auth).ok()?;
    }
    let tls = connector_with(false, true).ok()?.connect(sni, tcp).ok()?;
    let der = tls.peer_certificate().ok().flatten()?.to_der().ok()?;
    let mut info = crate::certs::parse(&der).unwrap_or_default();
    info.trusted = false;
    info.error = Some(why.to_string());
    Some(info)
}

/// `CONNECT host:porta` pelo proxy (só a resposta do proxy é lida, byte a
/// byte, para não consumir nada do fluxo seguinte).
fn tunnel(tcp: &mut TcpStream, host: &str, port: u16, auth: Option<&str>) -> io::Result<()> {
    let auth = auth.map_or_else(String::new, |a| format!("Proxy-Authorization: {a}\r\n"));
    let req = format!(
        "CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\nProxy-Connection: keep-alive\r\nUser-Agent: {}\r\n{auth}\r\n",
        crate::user_agent()
    );
    tcp.write_all(req.as_bytes())?;
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if tcp.read(&mut b)? == 0 || head.len() > 16 * 1024 {
            return Err(io::Error::other("proxy: resposta inválida ao CONNECT"));
        }
        head.push(b[0]);
    }
    let line = String::from_utf8_lossy(&head);
    let status = line.split_whitespace().nth(1).unwrap_or("");
    if status == "407" {
        let asks: Vec<&str> = line
            .lines()
            .filter_map(|l| l.split_once(':'))
            .filter(|(k, _)| k.trim().eq_ignore_ascii_case("proxy-authenticate"))
            .map(|(_, v)| v.trim())
            .collect();
        return Err(io::Error::other(format!(
            "{PROXY_LOGIN}{}",
            asks.join(", ")
        )));
    }
    if status != "200" {
        return Err(io::Error::other(format!(
            "proxy recusou o túnel: {}",
            line.lines().next().unwrap_or("")
        )));
    }
    Ok(())
}

/// Abre uma conexão (DNS, TCP, túnel, TLS) dentro do prazo.
pub fn dial(d: &Dial, dns: &Dns) -> io::Result<Conn> {
    let t0 = Instant::now();
    let (host, port) = match d.proxy {
        Some(p) => (p.host.as_str(), p.port),
        None => (d.host, d.port),
    };
    let ips = dns.lookup(host, d.deadline)?;
    let t_dns = t0.elapsed();
    let mut tcp = connect_tcp(&ips, port, d.deadline)?;
    let _ = tcp.set_nodelay(true);
    let peer = tcp.peer_addr().ok().map(|a| a.ip());
    if d.proxy.is_some() && d.https {
        tcp.set_read_timeout(Some(left(d.deadline)?))?;
        tcp.set_write_timeout(Some(left(d.deadline)?))?;
        let auth = d.proxy.and_then(|p| p.auth.as_deref());
        tunnel(&mut tcp, d.host, d.port, auth)?;
    }
    let t_tcp = t0.elapsed();
    if !d.https {
        tcp.set_read_timeout(None)?;
        tcp.set_write_timeout(None)?;
        return Ok(Conn {
            io: Io::Plain(tcp),
            h2: false,
            peer,
            names: Vec::new(),
            took: t_tcp,
            phases: [t_dns, t_tcp - t_dns, Duration::ZERO],
        });
    }
    tcp.set_read_timeout(Some(left(d.deadline)?))?;
    tcp.set_write_timeout(Some(left(d.deadline)?))?;
    let sni = d.host.trim_start_matches('[').trim_end_matches(']');
    let insecure = crate::certs::is_allowed_invalid(sni);
    let tls = match connector_with(d.offer_h2, insecure)?.connect(sni, tcp) {
        Ok(s) => s,
        Err(native_tls::HandshakeError::Failure(e)) => {
            let why = e.to_string();
            // Sem a segunda conexão (rede instável), o código do erro do
            // sistema ainda diz se foi o certificado.
            let known = crate::certs::is_system_cert_error(&why);
            let probed = probe_rejected_cert(d, dns, sni, &why, known);
            if probed.is_some() || known {
                if let Some(info) = probed {
                    crate::certs::record(sni, info);
                }
                return Err(io::Error::other(format!(
                    "TLS: {}: {why}",
                    crate::certs::CERT_ERROR_PREFIX
                )));
            }
            return Err(io::Error::other(format!("TLS: {e}")));
        }
        Err(native_tls::HandshakeError::WouldBlock(_)) => return Err(timed_out("TLS")),
    };
    let h2 = matches!(tls.negotiated_alpn(), Ok(Some(p)) if p == b"h2");
    let cert = tls
        .peer_certificate()
        .ok()
        .flatten()
        .and_then(|c| c.to_der().ok());
    let names = cert.as_deref().map(cert_dns_names).unwrap_or_default();
    if let Some(mut info) = cert.as_deref().and_then(crate::certs::parse) {
        info.h2 = h2;
        if insecure {
            info.trusted = false;
            info.error = Some("exceção aberta pela pessoa nesta sessão".into());
        }
        crate::certs::record(sni, info);
    }
    tls.get_ref().set_read_timeout(None)?;
    tls.get_ref().set_write_timeout(None)?;
    Ok(Conn {
        io: Io::Tls(Box::new(tls)),
        h2,
        peer,
        names,
        took: t0.elapsed(),
        phases: [t_dns, t_tcp - t_dns, t0.elapsed() - t_tcp],
    })
}

// ------------------------------------------------------------- X.509

/// Nomes DNS do `subjectAltName` (OID 2.5.29.17) de um certificado DER.
pub fn cert_dns_names(cert: &[u8]) -> Vec<String> {
    fn walk(cert: &[u8]) -> Option<Vec<String>> {
        let (_, c, _) = der(cert)?;
        let (_, mut tbs, _) = der(c)?;
        while !tbs.is_empty() {
            let (tag, body, rest) = der(tbs)?;
            tbs = rest;
            if tag != 0xa3 {
                continue;
            }
            let (_, mut exts, _) = der(body)?;
            while !exts.is_empty() {
                let (_, ext, rest) = der(exts)?;
                exts = rest;
                let (tag, oid, mut e) = der(ext)?;
                if tag != 0x06 || oid != [0x55, 0x1d, 0x11] {
                    continue;
                }
                let mut out = Vec::new();
                while !e.is_empty() {
                    let (tag, v, rest) = der(e)?;
                    e = rest;
                    if tag != 0x04 {
                        continue;
                    }
                    let (_, mut names, _) = der(v)?;
                    while !names.is_empty() {
                        let (tag, n, rest) = der(names)?;
                        names = rest;
                        if tag == 0x82 {
                            out.push(String::from_utf8_lossy(n).to_ascii_lowercase());
                        }
                    }
                }
                return Some(out);
            }
        }
        Some(Vec::new())
    }
    walk(cert).unwrap_or_default()
}

/// O certificado com estes nomes vale para `host`? (`*.a.com` cobre
/// `b.a.com`, não `a.com` nem `c.b.a.com`.)
pub fn cert_covers(names: &[String], host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    names.iter().any(|n| {
        if let Some(suffix) = n.strip_prefix("*.") {
            host.split_once('.')
                .is_some_and(|(label, rest)| !label.is_empty() && rest == suffix)
        } else {
            *n == host
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interleaves_families() {
        let v6: IpAddr = "2606:4700::1".parse().unwrap();
        let v6b: IpAddr = "2606:4700::2".parse().unwrap();
        let v4: IpAddr = "104.21.0.1".parse().unwrap();
        let v4b: IpAddr = "172.67.0.1".parse().unwrap();
        assert_eq!(interleave(&[v6, v6b, v4, v4b]), vec![v6, v4, v6b, v4b]);
        assert_eq!(interleave(&[v4, v6]), vec![v4, v6]);
    }

    #[test]
    fn happy_eyeballs_skips_dead_address() {
        // 10.255.255.1 não responde (rota sem destino): a segunda tentativa
        // começa 250 ms depois e vence.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let dead: IpAddr = "10.255.255.1".parse().unwrap();
        let ok: IpAddr = "127.0.0.1".parse().unwrap();
        let t0 = Instant::now();
        let s = connect_tcp(&[dead, ok], port, Instant::now() + Duration::from_secs(5));
        assert!(s.is_ok(), "{s:?}");
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    }

    #[test]
    fn wildcard_names() {
        let n = vec!["*.a.com".to_string(), "a.com".to_string()];
        assert!(cert_covers(&n, "b.a.com"));
        assert!(cert_covers(&n, "A.com"));
        assert!(!cert_covers(&n, "c.b.a.com"));
        assert!(!cert_covers(&n, "b.com"));
    }

    #[test]
    fn san_from_der() {
        // Certificado mínimo: SEQ { SEQ(tbs) { [3] { SEQ { SEQ { OID SAN,
        // OCTET { SEQ { [2] "a.com", [2] "*.b.com" } } } } } } }
        let names = [b"a.com".as_slice(), b"*.b.com".as_slice()];
        let mut gn = Vec::new();
        for n in names {
            gn.push(0x82);
            gn.push(n.len() as u8);
            gn.extend_from_slice(n);
        }
        let wrap = |tag: u8, body: Vec<u8>| {
            let mut v = vec![tag, body.len() as u8];
            v.extend(body);
            v
        };
        let mut ext = vec![0x06, 3, 0x55, 0x1d, 0x11];
        ext.extend(wrap(0x04, wrap(0x30, gn)));
        let exts = wrap(0xa3, wrap(0x30, wrap(0x30, ext)));
        let mut tbs = vec![0x02, 1, 1];
        tbs.extend(exts);
        let cert = wrap(0x30, wrap(0x30, tbs));
        assert_eq!(cert_dns_names(&cert), vec!["a.com", "*.b.com"]);
    }
}
