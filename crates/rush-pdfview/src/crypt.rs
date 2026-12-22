//! Segurança padrão do PDF: confere a senha e decifra textos e fluxos.
//!
//! Aqui só há o protocolo (que chave, que trecho). As cifras e os hashes vêm
//! do sistema pela porta [`Crypto`] (ADR 0002: nada de criptografia própria).

use crate::obj::{Dict, Id, Obj};

/// Cifras e hashes do sistema.
pub trait Crypto {
    fn md5(&self, data: &[u8]) -> Option<[u8; 16]>;
    /// SHA-256, 384 ou 512.
    fn sha2(&self, bits: u32, data: &[u8]) -> Option<Vec<u8>>;
    fn rc4(&self, key: &[u8], data: &[u8]) -> Option<Vec<u8>>;
    /// AES-CBC de blocos inteiros, sem tratar o enchimento.
    fn aes_cbc(&self, key: &[u8], iv: &[u8; 16], data: &[u8], encrypt: bool) -> Option<Vec<u8>>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Method {
    None,
    Rc4,
    Aes128,
    Aes256,
}

pub struct Crypt {
    key: Vec<u8>,
    strings: Method,
    streams: Method,
    pub metadata: bool,
}

/// Enchimento de senha do algoritmo 2.
const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failure {
    /// Precisa de (outra) senha.
    Password,
    Unsupported,
}

struct Params<'a> {
    r: i64,
    len: usize,
    o: &'a [u8],
    u: &'a [u8],
    p: i32,
    id: &'a [u8],
    metadata: bool,
}

impl Crypt {
    /// Lê `/Encrypt` (com as referências já resolvidas) e confere a senha
    /// (vazia primeiro).
    pub fn open(
        c: &dyn Crypto,
        enc: &Dict,
        id: &[u8],
        password: &[u8],
    ) -> Result<Crypt, Failure> {
        if enc.name("Filter").is_some_and(|f| f != "Standard") {
            return Err(Failure::Unsupported);
        }
        let v = enc.int("V").unwrap_or(0);
        let str_ = |k: &str| enc.get(k).and_then(Obj::str).unwrap_or(&[]);
        let mut p = Params {
            r: enc.int("R").unwrap_or(2),
            len: (enc.int("Length").unwrap_or(40).clamp(40, 256) / 8) as usize,
            o: str_("O"),
            u: str_("U"),
            // Alguns arquivos gravam /P sem sinal.
            p: enc.int("P").unwrap_or(0) as i32,
            id,
            metadata: enc.get("EncryptMetadata").and_then(Obj::bool).unwrap_or(true),
        };
        let (mut strings, mut streams) = (Method::Rc4, Method::Rc4);
        match v {
            1 => p.len = 5,
            2 | 3 => {}
            4 | 5 => {
                let cf = enc.get("CF").and_then(Obj::dict);
                let method = |k: &str| -> Result<Method, Failure> {
                    let name = enc.name(k).unwrap_or("Identity");
                    if name == "Identity" {
                        return Ok(Method::None);
                    }
                    let f = cf.and_then(|c| c.get(name)).and_then(Obj::dict);
                    match f.and_then(|f| f.name("CFM")) {
                        Some("V2") => Ok(Method::Rc4),
                        Some("AESV2") => Ok(Method::Aes128),
                        Some("AESV3") => Ok(Method::Aes256),
                        Some("None") => Ok(Method::None),
                        _ => Err(Failure::Unsupported),
                    }
                };
                strings = method("StrF")?;
                streams = method("StmF")?;
                p.len = if v == 5 { 32 } else { 16 };
            }
            _ => return Err(Failure::Unsupported),
        }
        let key = if v == 5 {
            key_r6(c, &p, enc, password)?
        } else {
            key_old(c, &p, password)?
        };
        Ok(Crypt {
            key,
            strings,
            streams,
            metadata: p.metadata,
        })
    }

    pub fn string(&self, c: &dyn Crypto, id: Id, data: &[u8]) -> Vec<u8> {
        self.apply(c, self.strings, id, data)
    }

    pub fn stream(&self, c: &dyn Crypto, id: Id, data: &[u8]) -> Vec<u8> {
        self.apply(c, self.streams, id, data)
    }

    fn apply(&self, c: &dyn Crypto, m: Method, id: Id, data: &[u8]) -> Vec<u8> {
        let plain = || data.to_vec();
        if m == Method::None {
            return plain();
        }
        let key = if m == Method::Aes256 {
            self.key.clone()
        } else {
            let mut k = self.key.clone();
            k.extend(&id.num.to_le_bytes()[..3]);
            k.extend(id.gen.to_le_bytes());
            if m == Method::Aes128 {
                k.extend(b"sAlT");
            }
            let n = (self.key.len() + 5).min(16);
            match c.md5(&k) {
                Some(h) => h[..n].to_vec(),
                None => return plain(),
            }
        };
        if m == Method::Rc4 {
            return c.rc4(&key, data).unwrap_or_else(plain);
        }
        // AES: 16 bytes de IV, blocos e enchimento PKCS#5.
        let Some((iv, body)) = data.split_at_checked(16) else {
            return Vec::new();
        };
        let body = &body[..body.len() / 16 * 16];
        let iv: [u8; 16] = iv.try_into().unwrap_or_default();
        let mut out = c.aes_cbc(&key, &iv, body, false).unwrap_or_default();
        if let Some(&n) = out.last() {
            if (1..=16).contains(&n) && out.len() >= n as usize {
                out.truncate(out.len() - n as usize);
            }
        }
        out
    }
}

fn padded(pw: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    let n = pw.len().min(32);
    out[..n].copy_from_slice(&pw[..n]);
    out[n..].copy_from_slice(&PAD[..32 - n]);
    out
}

/// RC4 com a chave somada (XOR) a `0..=19`, na ordem dada.
fn rc4_steps(
    c: &dyn Crypto,
    key: &[u8],
    data: &[u8],
    steps: impl Iterator<Item = u8>,
) -> Option<Vec<u8>> {
    let mut d = data.to_vec();
    for i in steps {
        let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
        d = c.rc4(&k, &d)?;
    }
    Some(d)
}

/// Revisões 2 a 4 (RC4 e AES-128).
fn key_old(c: &dyn Crypto, p: &Params, password: &[u8]) -> Result<Vec<u8>, Failure> {
    use Failure::Unsupported;
    if p.o.len() < 32 || p.u.len() < 16 {
        return Err(Unsupported);
    }
    let from_user = |pw: &[u8]| -> Option<Vec<u8>> {
        let mut m = padded(pw).to_vec();
        m.extend(&p.o[..32]);
        m.extend(p.p.to_le_bytes());
        m.extend(p.id);
        if p.r >= 4 && !p.metadata {
            m.extend([0xff; 4]);
        }
        let mut h = c.md5(&m)?;
        if p.r >= 3 {
            for _ in 0..50 {
                h = c.md5(&h[..p.len.min(16)])?;
            }
        }
        let key = h[..p.len.min(16)].to_vec();
        // Confere contra /U.
        let ok = if p.r == 2 {
            c.rc4(&key, &PAD)?[..16] == p.u[..16]
        } else {
            let mut m = PAD.to_vec();
            m.extend(p.id);
            rc4_steps(c, &key, &c.md5(&m)?, 0..20)?[..16] == p.u[..16]
        };
        ok.then_some(key)
    };
    c.md5(b"").ok_or(Unsupported)?;
    if let Some(k) = from_user(password) {
        return Ok(k);
    }
    // Como senha do dono: dela sai a do usuário.
    let user = || -> Option<Vec<u8>> {
        let mut h = c.md5(&padded(password))?;
        if p.r >= 3 {
            for _ in 0..50 {
                h = c.md5(&h)?;
            }
        }
        let key = &h[..p.len.min(16)];
        if p.r == 2 {
            c.rc4(key, &p.o[..32])
        } else {
            rc4_steps(c, key, &p.o[..32], (0..20).rev())
        }
    };
    user().and_then(|u| from_user(&u)).ok_or(Failure::Password)
}

/// Revisões 5 e 6 (AES-256).
fn key_r6(
    c: &dyn Crypto,
    p: &Params,
    enc: &Dict,
    password: &[u8],
) -> Result<Vec<u8>, Failure> {
    use Failure::Unsupported;
    let get = |k: &str| enc.get(k).and_then(Obj::str).unwrap_or(&[]);
    let (oe, ue) = (get("OE"), get("UE"));
    if p.o.len() < 48 || p.u.len() < 48 || oe.len() < 32 || ue.len() < 32 {
        return Err(Unsupported);
    }
    let pw = &password[..password.len().min(127)];
    let hash = |salt: &[u8], extra: &[u8]| -> Option<Vec<u8>> {
        let first = c.sha2(256, &[pw, salt, extra].concat())?;
        if p.r < 6 {
            return Some(first);
        }
        // Algoritmo 2.B.
        let mut k = first;
        let mut i = 0;
        loop {
            let one = [pw, &k, extra].concat();
            let k1 = one.repeat(64);
            let iv: [u8; 16] = k.get(16..32)?.try_into().ok()?;
            let e = c.aes_cbc(&k[..16], &iv, &k1, true)?;
            let m: u32 = e[..16].iter().map(|b| *b as u32).sum::<u32>() % 3;
            k = c.sha2([256, 384, 512][m as usize], &e)?;
            i += 1;
            if i >= 64 && *e.last()? as u32 <= i - 32 {
                break;
            }
        }
        k.truncate(32);
        Some(k)
    };
    let open = |salt: &[u8], extra: &[u8], blob: &[u8]| -> Option<Vec<u8>> {
        c.aes_cbc(&hash(salt, extra)?, &[0; 16], &blob[..32], false)
    };
    c.sha2(256, b"").ok_or(Unsupported)?;
    let (o, u) = (&p.o[..48], &p.u[..48]);
    if hash(&u[32..40], &[]).as_deref() == Some(&u[..32]) {
        return open(&u[40..48], &[], ue).ok_or(Unsupported);
    }
    if hash(&o[32..40], u).as_deref() == Some(&o[..32]) {
        return open(&o[40..48], u, oe).ok_or(Unsupported);
    }
    Err(Failure::Password)
}
