//! SHA-2 (pela CNG do Windows) e a metadata de `integrity` (SRI).

/// Do mais fraco ao mais forte (a ordem decide no SRI).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Alg {
    Sha256,
    Sha384,
    Sha512,
}

impl Alg {
    /// `sha256-<base64>` → o algoritmo e o valor.
    pub fn split(s: &str) -> Option<(Alg, &str)> {
        let (name, value) = s.split_once('-')?;
        let alg = match name.to_ascii_lowercase().as_str() {
            "sha256" => Alg::Sha256,
            "sha384" => Alg::Sha384,
            "sha512" => Alg::Sha512,
            _ => return None,
        };
        Some((alg, value))
    }
}

/// Resumo de `data` em base64; `None` se o sistema não pôde calcular.
pub fn digest(alg: Alg, data: &[u8]) -> Option<String> {
    raw(alg, data).map(|d| base64(&d))
}

#[cfg(windows)]
fn raw(alg: Alg, data: &[u8]) -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{
        BCryptHash, BCRYPT_SHA256_ALG_HANDLE, BCRYPT_SHA384_ALG_HANDLE, BCRYPT_SHA512_ALG_HANDLE,
    };
    let (handle, len) = match alg {
        Alg::Sha256 => (BCRYPT_SHA256_ALG_HANDLE, 32),
        Alg::Sha384 => (BCRYPT_SHA384_ALG_HANDLE, 48),
        Alg::Sha512 => (BCRYPT_SHA512_ALG_HANDLE, 64),
    };
    let mut out = vec![0u8; len];
    let n = u32::try_from(data.len()).ok()?;
    // SAFETY: os ponteiros e tamanhos são de fatias vivas durante a chamada, e
    // o algoritmo é um dos pseudo-identificadores fixos do sistema (sem chave).
    let st = unsafe {
        BCryptHash(
            handle,
            std::ptr::null(),
            0,
            data.as_ptr(),
            n,
            out.as_mut_ptr(),
            len as u32,
        )
    };
    (st >= 0).then_some(out)
}

#[cfg(not(windows))]
fn raw(_: Alg, _: &[u8]) -> Option<Vec<u8>> {
    None
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = u32::from(c[0]) << 16
            | u32::from(*c.get(1).unwrap_or(&0)) << 8
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// O mesmo base64? (`-_` valem como `+/`, e o `=` do fim não conta.)
pub(crate) fn same(a: &str, b: &str) -> bool {
    let norm = |s: &str| -> String {
        s.trim_end_matches('=')
            .chars()
            .map(|c| match c {
                '-' => '+',
                '_' => '/',
                c => c,
            })
            .collect()
    };
    norm(a) == norm(b)
}

/// Os resumos que `integrity` traz (o que não se entende é ignorado).
pub(crate) fn parse(integrity: &str) -> Vec<(Alg, &str)> {
    integrity
        .split_ascii_whitespace()
        .filter_map(|t| Alg::split(t.split('?').next()?))
        .collect()
}

/// O arquivo é o que `integrity` diz? Vale o algoritmo mais forte da lista;
/// sem nenhum que se entenda, não há o que conferir (SRI § 3.3.4).
pub fn integrity_ok(integrity: &str, body: &[u8]) -> bool {
    let list = parse(integrity);
    let Some(best) = list.iter().map(|x| x.0).max() else {
        return true;
    };
    let Some(have) = digest(best, body) else {
        return false;
    };
    list.iter().any(|(a, v)| *a == best && same(v, &have))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn integrity_uses_the_strongest_hash() {
        // SHA-256 e SHA-384 de "alert(1)", conferidos com o openssl.
        let d256 = digest(Alg::Sha256, b"").unwrap();
        assert_eq!(d256, "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=");
        let body = b"alert(1)";
        let ok = |s: &str| integrity_ok(s, body);
        let a = format!("sha256-{}", digest(Alg::Sha256, body).unwrap());
        let b = format!("sha384-{}", digest(Alg::Sha384, body).unwrap());
        let bad = "sha384-AAAA";
        assert!(ok(&a) && ok(&b));
        assert!(ok(&format!("{bad} {b}")), "um dos mais fortes basta");
        assert!(!ok(&format!("{a} {bad}")), "o mais fraco não salva");
        assert!(!ok("sha256-AAAA"));
        assert!(ok("") && ok("md5-xyz lixo"));
        assert!(ok(&format!("{b}?ct=text/javascript")));
    }
}
