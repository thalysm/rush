//! Certificados vistos nas conexões TLS: quem emitiu, para quem, validade e
//! se o sistema confiou nele. É o que o painel do site mostra ao clicar no
//! cadeado.
//!
//! Também guarda as exceções que a pessoa abriu na página de erro de
//! certificado ("continuar mesmo assim"): só para aquele host, só até o
//! navegador fechar. Um certificado recusado vira um erro que começa com
//! [`CERT_ERROR_PREFIX`], para a janela mostrar a página de aviso certa.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

/// Começo da mensagem de erro de um certificado recusado.
pub const CERT_ERROR_PREFIX: &str = "certificado inválido";

/// O que se sabe do certificado de um host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CertInfo {
    /// Nome comum (CN) do titular, ou a organização.
    pub subject: String,
    /// Organização do titular, se houver.
    pub subject_org: String,
    /// Nome comum do emissor (a autoridade certificadora).
    pub issuer: String,
    /// Organização do emissor.
    pub issuer_org: String,
    /// Validade (segundos Unix).
    pub not_before: i64,
    pub not_after: i64,
    /// Nomes DNS do `subjectAltName`.
    pub names: Vec<String>,
    /// O sistema confiou no certificado.
    pub trusted: bool,
    /// Motivo da recusa (quando não confiou).
    pub error: Option<String>,
    /// HTTP/2 negociado nessa conexão.
    pub h2: bool,
}

/// Um TLV DER: (etiqueta, conteúdo, resto).
pub(crate) fn der(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *b.first()?;
    let first = *b.get(1)?;
    let mut i = 2;
    let len = if first < 0x80 {
        first as usize
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 {
            return None;
        }
        let mut l = 0usize;
        for _ in 0..n {
            l = (l << 8) | *b.get(i)? as usize;
            i += 1;
        }
        l
    };
    let end = i.checked_add(len)?;
    (end <= b.len()).then(|| (tag, &b[i..end], &b[end..]))
}

/// Texto de um valor de atributo (UTF8String, PrintableString, IA5String,
/// T61String ou BMPString).
fn der_text(tag: u8, v: &[u8]) -> String {
    match tag {
        0x1e => {
            let u: Vec<u16> = v
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&u)
        }
        0x14 => v.iter().map(|&b| b as char).collect(),
        _ => String::from_utf8_lossy(v).into_owned(),
    }
}

/// CN e O de um `Name`.
fn name_parts(mut name: &[u8]) -> (String, String) {
    let (mut cn, mut o) = (String::new(), String::new());
    while let Some((_, set, rest)) = der(name) {
        name = rest;
        let mut set = set;
        while let Some((_, atv, rest)) = der(set) {
            set = rest;
            let Some((0x06, oid, val)) = der(atv) else {
                continue;
            };
            let Some((tag, v, _)) = der(val) else {
                continue;
            };
            match oid {
                [0x55, 0x04, 0x03] if cn.is_empty() => cn = der_text(tag, v),
                [0x55, 0x04, 0x0a] if o.is_empty() => o = der_text(tag, v),
                _ => {}
            }
        }
    }
    (cn, o)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `UTCTime` (`AAMMDDhhmmssZ`) ou `GeneralizedTime` (`AAAAMMDDhhmmssZ`).
fn der_time(tag: u8, v: &[u8]) -> Option<i64> {
    let s = std::str::from_utf8(v).ok()?;
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    let (y, rest) = match tag {
        0x17 if digits.len() >= 10 => {
            let yy: i64 = digits[..2].parse().ok()?;
            (if yy < 50 { 2000 + yy } else { 1900 + yy }, &digits[2..])
        }
        0x18 if digits.len() >= 12 => (digits[..4].parse().ok()?, &digits[4..]),
        _ => return None,
    };
    let n = |i: usize| -> Option<i64> { rest.get(i..i + 2)?.parse().ok() };
    let (mo, d, h, mi) = (n(0)?, n(2)?, n(4)?, n(6)?);
    let sec = n(8).unwrap_or(0);
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec)
}

/// Lê titular, emissor, validade e nomes de um certificado DER.
pub fn parse(cert: &[u8]) -> Option<CertInfo> {
    let (_, c, _) = der(cert)?;
    let (_, tbs, _) = der(c)?;
    let mut fields = Vec::new();
    let mut rest = tbs;
    while let Some((tag, body, r)) = der(rest) {
        fields.push((tag, body));
        rest = r;
    }
    // Pula a versão explícita ([0]) se houver.
    let start = usize::from(fields.first()?.0 == 0xa0);
    // serial, algoritmo, emissor, validade, titular.
    let issuer = fields.get(start + 2)?.1;
    let validity = fields.get(start + 3)?.1;
    let subject = fields.get(start + 4)?.1;
    let (it, nb, after) = der(validity)?;
    let not_before = der_time(it, nb)?;
    let (at, na, _) = der(after)?;
    let not_after = der_time(at, na)?;
    let (icn, io) = name_parts(issuer);
    let (scn, so) = name_parts(subject);
    Some(CertInfo {
        subject: if scn.is_empty() { so.clone() } else { scn },
        subject_org: so,
        issuer: if icn.is_empty() { io.clone() } else { icn },
        issuer_org: io,
        not_before,
        not_after,
        names: crate::conn::cert_dns_names(cert),
        trusted: true,
        error: None,
        h2: false,
    })
}

fn records() -> &'static Mutex<HashMap<String, CertInfo>> {
    static R: OnceLock<Mutex<HashMap<String, CertInfo>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn exceptions() -> &'static Mutex<HashSet<String>> {
    static E: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    E.get_or_init(Default::default)
}

/// Guarda o certificado visto na última conexão com `host`.
pub(crate) fn record(host: &str, info: CertInfo) {
    let mut r = records().lock().unwrap_or_else(|e| e.into_inner());
    if r.len() > 4096 {
        r.clear();
    }
    r.insert(host.to_ascii_lowercase(), info);
}

/// Certificado da última conexão com `host`.
pub fn info_for(host: &str) -> Option<CertInfo> {
    records()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&host.to_ascii_lowercase())
        .cloned()
}

/// O certificado da última conexão com `host` foi aceito? `None`: nenhuma
/// conexão nesta sessão.
pub fn trusted(host: &str) -> Option<bool> {
    let r = records().lock().unwrap_or_else(|e| e.into_inner());
    r.get(&host.to_ascii_lowercase()).map(|c| c.trusted)
}

/// "Continuar mesmo assim": aceita o certificado inválido de `host` até o
/// navegador fechar.
pub fn allow_invalid(host: &str) {
    exceptions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(host.to_ascii_lowercase());
}

pub fn is_allowed_invalid(host: &str) -> bool {
    exceptions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&host.to_ascii_lowercase())
}

/// Volta a exigir certificado válido de `host`.
pub fn revoke_exception(host: &str) {
    exceptions()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&host.to_ascii_lowercase());
}

/// A mensagem de erro é de um certificado recusado?
pub fn is_cert_error(msg: &str) -> bool {
    msg.contains(CERT_ERROR_PREFIX)
}

/// Erro do TLS do sistema que é sobre o certificado (raiz não confiável,
/// vencido, nome errado, revogado, cadeia quebrada), pelo código
/// (Windows: `CERT_E_*`, `SEC_E_*`) ou pelo texto (OpenSSL, Security.framework).
pub fn is_system_cert_error(msg: &str) -> bool {
    const CODES: [i64; 11] = [
        0x800B_0101, // CERT_E_EXPIRED
        0x800B_0109, // CERT_E_UNTRUSTEDROOT
        0x800B_010A, // CERT_E_CHAINING
        0x800B_010C, // CERT_E_REVOKED
        0x800B_010F, // CERT_E_CN_NO_MATCH
        0x800B_0112, // CERT_E_UNTRUSTEDCA
        0x8009_0322, // SEC_E_WRONG_PRINCIPAL
        0x8009_0325, // SEC_E_UNTRUSTED_ROOT
        0x8009_0327, // SEC_E_CERT_UNKNOWN
        0x8009_0328, // SEC_E_CERT_EXPIRED
        0x8009_0349, // SEC_E_CERT_WRONG_USAGE
    ];
    let code = msg
        .rsplit_once("os error ")
        .and_then(|(_, r)| r.trim_end_matches(')').trim().parse::<i64>().ok());
    if let Some(c) = code {
        // O sistema mostra o HRESULT como `i32` (negativo).
        let c = c & 0xFFFF_FFFF;
        if CODES.contains(&c) {
            return true;
        }
    }
    let l = msg.to_ascii_lowercase();
    [
        "certificate verify failed",
        "self signed certificate",
        "certificate has expired",
        "unable to get local issuer",
        "hostname mismatch",
    ]
    .iter()
    .any(|k| l.contains(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_system_certificate_errors() {
        assert!(is_system_cert_error(
            "Uma cadeia de certificação foi processada, mas terminou em um certificado raiz que não é confiável. (os error -2146762487)"
        ));
        assert!(is_system_cert_error("expired (os error -2146893016)"));
        assert!(is_system_cert_error(
            "error:0A000086:SSL routines::certificate verify failed"
        ));
        assert!(!is_system_cert_error("Conexão recusada (os error 10061)"));
        assert!(!is_system_cert_error("tempo esgotado"));
    }

    fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut v = vec![tag];
        if body.len() < 0x80 {
            v.push(body.len() as u8);
        } else {
            v.push(0x82);
            v.extend_from_slice(&(body.len() as u16).to_be_bytes());
        }
        v.extend_from_slice(body);
        v
    }

    fn name(cn: &str, o: &str) -> Vec<u8> {
        let mut rdns = Vec::new();
        for (oid, val) in [([0x55u8, 0x04, 0x0a], o), ([0x55, 0x04, 0x03], cn)] {
            let mut atv = tlv(0x06, &oid);
            atv.extend(tlv(0x0c, val.as_bytes()));
            rdns.extend(tlv(0x31, &tlv(0x30, &atv)));
        }
        tlv(0x30, &rdns)
    }

    #[test]
    fn parses_names_and_validity() {
        let mut tbs = tlv(0xa0, &tlv(0x02, &[2]));
        tbs.extend(tlv(0x02, &[0x01, 0x23]));
        tbs.extend(tlv(0x30, &tlv(0x06, &[0x2a, 0x86, 0x48])));
        tbs.extend(name("R11", "Let's Encrypt"));
        let mut validity = tlv(0x17, b"260101000000Z");
        validity.extend(tlv(0x18, b"20270401123000Z"));
        tbs.extend(tlv(0x30, &validity));
        tbs.extend(name("exemplo.com.br", ""));
        tbs.extend(tlv(0x30, &[]));
        let cert = tlv(0x30, &tlv(0x30, &tbs));
        let info = parse(&cert).unwrap();
        assert_eq!(info.issuer, "R11");
        assert_eq!(info.issuer_org, "Let's Encrypt");
        assert_eq!(info.subject, "exemplo.com.br");
        // 2026-01-01T00:00:00Z e 2027-04-01T12:30:00Z.
        assert_eq!(info.not_before, 1_767_225_600);
        assert_eq!(info.not_after, 1_806_582_600);
    }

    #[test]
    fn exceptions_are_per_host() {
        allow_invalid("Self-Signed.test");
        assert!(is_allowed_invalid("self-signed.test"));
        assert!(!is_allowed_invalid("other.test"));
        revoke_exception("self-signed.test");
        assert!(!is_allowed_invalid("self-signed.test"));
        assert!(is_cert_error(&format!(
            "TLS: {CERT_ERROR_PREFIX}: raiz não confiável"
        )));
    }
}
