//! Hashes dos índices (FNV-1a com mistura final) e domínios.

pub fn fnv32(bytes: &[u8]) -> u32 {
    fnv64(bytes) as u32
}

pub fn fnv64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in bytes {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    mix(h)
}

fn mix(mut h: u64) -> u64 {
    h ^= h >> 32;
    h = h.wrapping_mul(0xd6e8_feb8_6659_fd93);
    h ^ (h >> 32)
}

/// Chave de uma classe para [`crate::Engine::generic_css`].
pub fn class_key(name: &str) -> u32 {
    key(b'.', name)
}

/// Chave de um `id` para [`crate::Engine::generic_css`].
pub fn id_key(name: &str) -> u32 {
    key(b'#', name)
}

fn key(kind: u8, name: &str) -> u32 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in std::iter::once(kind).chain(name.bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    mix(h) as u32
}

/// Sufixos de `host` nas fronteiras dos rótulos: `a.b.com`, `b.com`, `com`.
pub fn suffixes(host: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(host).filter(|h| !h.is_empty());
    std::iter::from_fn(move || {
        let cur = rest?;
        rest = cur.split_once('.').map(|(_, r)| r);
        Some(cur)
    })
}

/// Hashes de domínio que uma regra pode citar para `host`: os sufixos e as
/// "entidades" (`google.*` para `www.google.com.br`, cujo site é
/// `google.com.br`).
pub fn domain_hashes(host: &str, site: &str) -> Vec<u64> {
    let mut v: Vec<u64> = suffixes(host).map(|s| fnv64(s.as_bytes())).collect();
    // Host sem o sufixo público: `www.google`.
    if let Some((_, public)) = site.split_once('.') {
        if let Some(name) = host
            .strip_suffix(public)
            .and_then(|h| h.strip_suffix('.'))
            .filter(|n| !n.is_empty())
        {
            for s in suffixes(name) {
                let mut t = String::with_capacity(s.len() + 2);
                t.push_str(s);
                t.push_str(".*");
                v.push(fnv64(t.as_bytes()));
            }
        }
    }
    v
}
