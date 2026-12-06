//! Hashes e derivações de chave do `crypto.subtle`, sem dependências.
//!
//! SHA-1 e a família SHA-2 (SHA-256, SHA-384, SHA-512) seguem o FIPS 180-4,
//! com implementação incremental (blocos de 64 ou 128 bytes). Sobre eles:
//! HMAC (RFC 2104), PBKDF2-HMAC (RFC 8018, o `deriveBits` do PBKDF2) e HKDF
//! (RFC 5869). Tudo opera sobre bytes; a camada JS converte `BufferSource`
//! e promessas.

/// Algoritmo de hash aceito pelo `crypto.subtle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Alg {
    /// "SHA-1", "SHA-256", "SHA-384", "SHA-512" (sem diferenciar maiúsculas;
    /// aceita também "sha256" sem hífen).
    pub fn from_name(s: &str) -> Option<Alg> {
        let lower = s.to_ascii_lowercase();
        let rest = lower.strip_prefix("sha")?;
        let rest = rest.strip_prefix('-').unwrap_or(rest);
        match rest {
            "1" => Some(Alg::Sha1),
            "256" => Some(Alg::Sha256),
            "384" => Some(Alg::Sha384),
            "512" => Some(Alg::Sha512),
            _ => None,
        }
    }

    /// Nome canônico do WebCrypto (`"SHA-256"`).
    pub fn name(self) -> &'static str {
        match self {
            Alg::Sha1 => "SHA-1",
            Alg::Sha256 => "SHA-256",
            Alg::Sha384 => "SHA-384",
            Alg::Sha512 => "SHA-512",
        }
    }

    /// Tamanho do resumo, em bytes.
    pub fn output_len(self) -> usize {
        match self {
            Alg::Sha1 => 20,
            Alg::Sha256 => 32,
            Alg::Sha384 => 48,
            Alg::Sha512 => 64,
        }
    }

    /// Tamanho do bloco, em bytes (é o tamanho da chave do HMAC).
    pub fn block_len(self) -> usize {
        match self {
            Alg::Sha1 | Alg::Sha256 => 64,
            Alg::Sha384 | Alg::Sha512 => 128,
        }
    }
}

// ------------------------------------------------------------- constantes

const SHA1_H: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];

const SHA256_H: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA384_H: [u64; 8] = [
    0xcbbb9d5dc1059ed8,
    0x629a292a367cd507,
    0x9159015a3070dd17,
    0x152fecd8f70e5939,
    0x67332667ffc00b31,
    0x8eb44a8768581511,
    0xdb0c2e0d64f98fa7,
    0x47b5481dbefa4fa4,
];

const SHA512_H: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

// -------------------------------------------------------- funções de bloco

fn sha1_block(h: &mut [u32; 5], block: &[u8]) {
    let mut w = [0u32; 80];
    for (wi, c) in w.iter_mut().zip(block.chunks_exact(4)) {
        *wi = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *h;
    for (i, &wi) in w.iter().enumerate() {
        let (f, k) = match i {
            0..=19 => ((b & c) | (!b & d), 0x5a827999),
            20..=39 => (b ^ c ^ d, 0x6ed9eba1),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
            _ => (b ^ c ^ d, 0xca62c1d6),
        };
        let t = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(wi);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    for (x, v) in h.iter_mut().zip([a, b, c, d, e]) {
        *x = x.wrapping_add(v);
    }
}

fn sha256_block(h: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for (wi, c) in w.iter_mut().zip(block.chunks_exact(4)) {
        *wi = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for (&k, &wi) in SHA256_K.iter().zip(w.iter()) {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(k)
            .wrapping_add(wi);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (x, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
        *x = x.wrapping_add(v);
    }
}

fn sha512_block(h: &mut [u64; 8], block: &[u8]) {
    let mut w = [0u64; 80];
    for (wi, c) in w.iter_mut().zip(block.chunks_exact(8)) {
        *wi = u64::from_be_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
    }
    for i in 16..80 {
        let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
        let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for (&k, &wi) in SHA512_K.iter().zip(w.iter()) {
        let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
        let ch = (e & f) ^ (!e & g);
        let t1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(k)
            .wrapping_add(wi);
        let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (x, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
        *x = x.wrapping_add(v);
    }
}

// ---------------------------------------------------------- hash incremental

#[derive(Clone)]
enum State {
    S1([u32; 5]),
    S256([u32; 8]),
    S512([u64; 8]),
}

/// Hash incremental: `update` quantas vezes quiser, depois `finish`.
#[derive(Clone)]
pub struct Hasher {
    alg: Alg,
    state: State,
    buf: [u8; 128],
    used: usize,
    /// Total de bytes consumidos.
    len: u128,
}

impl Hasher {
    pub fn new(alg: Alg) -> Hasher {
        let state = match alg {
            Alg::Sha1 => State::S1(SHA1_H),
            Alg::Sha256 => State::S256(SHA256_H),
            Alg::Sha384 => State::S512(SHA384_H),
            Alg::Sha512 => State::S512(SHA512_H),
        };
        Hasher {
            alg,
            state,
            buf: [0; 128],
            used: 0,
            len: 0,
        }
    }

    fn compress(&mut self, block: &[u8]) {
        match &mut self.state {
            State::S1(h) => sha1_block(h, block),
            State::S256(h) => sha256_block(h, block),
            State::S512(h) => sha512_block(h, block),
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        let bl = self.alg.block_len();
        self.len = self.len.wrapping_add(data.len() as u128);
        if self.used > 0 {
            let take = (bl - self.used).min(data.len());
            self.buf[self.used..self.used + take].copy_from_slice(&data[..take]);
            self.used += take;
            data = &data[take..];
            if self.used < bl {
                return;
            }
            let block = self.buf;
            self.compress(&block[..bl]);
            self.used = 0;
        }
        let mut blocks = data.chunks_exact(bl);
        for block in &mut blocks {
            self.compress(block);
        }
        let rest = blocks.remainder();
        self.buf[..rest.len()].copy_from_slice(rest);
        self.used = rest.len();
    }

    pub fn finish(mut self) -> Vec<u8> {
        let bl = self.alg.block_len();
        // Comprimento em bits: 64 bits (SHA-1/256) ou 128 bits (SHA-384/512).
        let len_bytes = if bl == 64 { 8 } else { 16 };
        let bits = self.len.wrapping_mul(8).to_be_bytes();
        let mut pad = vec![0x80u8];
        while (self.used + pad.len()) % bl != bl - len_bytes {
            pad.push(0);
        }
        pad.extend_from_slice(&bits[16 - len_bytes..]);
        self.update(&pad);
        debug_assert_eq!(self.used, 0);
        let mut out = Vec::with_capacity(64);
        match &self.state {
            State::S1(h) => h
                .iter()
                .for_each(|w| out.extend_from_slice(&w.to_be_bytes())),
            State::S256(h) => h
                .iter()
                .for_each(|w| out.extend_from_slice(&w.to_be_bytes())),
            State::S512(h) => h
                .iter()
                .for_each(|w| out.extend_from_slice(&w.to_be_bytes())),
        }
        out.truncate(self.alg.output_len());
        out
    }
}

/// Resumo de `data` (`crypto.subtle.digest`).
pub fn digest(alg: Alg, data: &[u8]) -> Vec<u8> {
    let mut h = Hasher::new(alg);
    h.update(data);
    h.finish()
}

// ------------------------------------------------------------------- HMAC

/// Chave HMAC preparada: os estados internos já absorveram `K ^ ipad` e
/// `K ^ opad`, então cada MAC custa só os blocos da mensagem (importa no
/// PBKDF2, que calcula milhares de MACs com a mesma chave).
#[derive(Clone)]
struct HmacKey {
    inner: Hasher,
    outer: Hasher,
}

impl HmacKey {
    fn new(alg: Alg, key: &[u8]) -> HmacKey {
        let bl = alg.block_len();
        let mut k = if key.len() > bl {
            digest(alg, key)
        } else {
            key.to_vec()
        };
        k.resize(bl, 0);
        let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
        let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
        let mut inner = Hasher::new(alg);
        inner.update(&ipad);
        let mut outer = Hasher::new(alg);
        outer.update(&opad);
        HmacKey { inner, outer }
    }

    /// MAC de várias partes concatenadas.
    fn mac(&self, parts: &[&[u8]]) -> Vec<u8> {
        let mut inner = self.inner.clone();
        for p in parts {
            inner.update(p);
        }
        let mut outer = self.outer.clone();
        outer.update(&inner.finish());
        outer.finish()
    }
}

/// HMAC (RFC 2104) — `crypto.subtle.sign` com `{ name: "HMAC" }`.
pub fn hmac(alg: Alg, key: &[u8], data: &[u8]) -> Vec<u8> {
    HmacKey::new(alg, key).mac(&[data])
}

/// Comparação em tempo constante (verify do HMAC).
pub fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ------------------------------------------------------------- derivações

/// PBKDF2-HMAC (deriveBits) — bibliotecas de autenticação usam.
///
/// `iterations` 0 é tratado como 1 (o WebCrypto rejeita 0 antes de chegar
/// aqui).
pub fn pbkdf2(alg: Alg, password: &[u8], salt: &[u8], iterations: u32, out_len: usize) -> Vec<u8> {
    let key = HmacKey::new(alg, password);
    let mut out = Vec::with_capacity(out_len);
    let mut index: u32 = 1;
    while out.len() < out_len {
        let mut u = key.mac(&[salt, &index.to_be_bytes()]);
        let mut t = u.clone();
        for _ in 1..iterations {
            u = key.mac(&[&u]);
            for (ti, ui) in t.iter_mut().zip(&u) {
                *ti ^= ui;
            }
        }
        let take = (out_len - out.len()).min(t.len());
        out.extend_from_slice(&t[..take]);
        index = index.wrapping_add(1);
    }
    out
}

/// HKDF (RFC 5869) extract+expand.
///
/// `salt` vazio vale `HashLen` zeros, como na RFC. `out_len` acima de
/// 255 × `HashLen` é inválido: devolve vetor vazio (o chamador deve
/// rejeitar antes, como o `OperationError` do WebCrypto).
pub fn hkdf(alg: Alg, ikm: &[u8], salt: &[u8], info: &[u8], out_len: usize) -> Vec<u8> {
    let hl = alg.output_len();
    if out_len > 255 * hl {
        return Vec::new();
    }
    let zeros = vec![0u8; hl];
    let salt = if salt.is_empty() { &zeros[..] } else { salt };
    let prk = hmac(alg, salt, ikm);
    let key = HmacKey::new(alg, &prk);
    let mut out = Vec::with_capacity(out_len);
    let mut t: Vec<u8> = Vec::new();
    let mut counter: u8 = 1;
    while out.len() < out_len {
        t = key.mac(&[&t, info, &[counter]]);
        let take = (out_len - out.len()).min(t.len());
        out.extend_from_slice(&t[..take]);
        counter = counter.wrapping_add(1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    const M448: &str = "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    const M896: &str = "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";

    #[test]
    fn names() {
        assert_eq!(Alg::from_name("SHA-256"), Some(Alg::Sha256));
        assert_eq!(Alg::from_name("sha-1"), Some(Alg::Sha1));
        assert_eq!(Alg::from_name("sha384"), Some(Alg::Sha384));
        assert_eq!(Alg::from_name("Sha-512"), Some(Alg::Sha512));
        assert_eq!(Alg::from_name("SHA-3"), None);
        assert_eq!(Alg::from_name("MD5"), None);
        assert_eq!(Alg::Sha384.name(), "SHA-384");
    }

    /// Vetores do FIPS 180-4 / NIST CAVS.
    #[test]
    fn digests() {
        let cases: &[(Alg, &[u8], &str)] = &[
            (Alg::Sha1, b"", "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
            (Alg::Sha1, b"abc", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (
                Alg::Sha1,
                M448.as_bytes(),
                "84983e441c3bd26ebaae4aa1f95129e5e54670f1",
            ),
            (
                Alg::Sha1,
                M896.as_bytes(),
                "a49b2446a02c645bf419f995b67091253a04a259",
            ),
            (
                Alg::Sha256,
                b"",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                Alg::Sha256,
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                Alg::Sha256,
                M448.as_bytes(),
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            (
                Alg::Sha256,
                M896.as_bytes(),
                "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
            ),
            (
                Alg::Sha384,
                b"",
                "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da274edebfe76f65fbd51ad2f14898b95b",
            ),
            (
                Alg::Sha384,
                b"abc",
                "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7",
            ),
            (
                Alg::Sha384,
                M448.as_bytes(),
                "3391fdddfc8dc7393707a65b1b4709397cf8b1d162af05abfe8f450de5f36bc6b0455a8520bc4e6f5fe95b1fe3c8452b",
            ),
            (
                Alg::Sha384,
                M896.as_bytes(),
                "09330c33f71147e83d192fc782cd1b4753111b173b3b05d22fa08086e3b0f712fcc7c71a557e2db966c3e9fa91746039",
            ),
            (
                Alg::Sha512,
                b"",
                "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
            ),
            (
                Alg::Sha512,
                b"abc",
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            ),
            (
                Alg::Sha512,
                M448.as_bytes(),
                "204a8fc6dda82f0a0ced7beb8e08a41657c16ef468b228a8279be331a703c33596fd15c13b1b07f9aa1d3bea57789ca031ad85c7a71dd70354ec631238ca3445",
            ),
            (
                Alg::Sha512,
                M896.as_bytes(),
                "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909",
            ),
        ];
        for (alg, data, want) in cases {
            assert_eq!(hex(&digest(*alg, data)), *want, "{alg:?} {data:?}");
        }
    }

    #[test]
    fn million_a() {
        let cases = [
            (Alg::Sha1, "34aa973cd4c4daa4f61eeb2bdbad27316534016f"),
            (
                Alg::Sha256,
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            ),
            (
                Alg::Sha384,
                "9d0e1809716474cb086e834e310a4a1ced149e9c00f248527972cec5704c2a5b07b8b3dc38ecc4ebae97ddd87f3d8985",
            ),
            (
                Alg::Sha512,
                "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973ebde0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b",
            ),
        ];
        let chunk = [b'a'; 1000];
        for (alg, want) in cases {
            // Em pedaços de tamanho que não divide o bloco, para exercitar o buffer.
            let mut h = Hasher::new(alg);
            let mut left = 1_000_000usize;
            let mut step = 1;
            while left > 0 {
                let n = step.min(left);
                h.update(&chunk[..n]);
                left -= n;
                step = step % 991 + 7;
            }
            assert_eq!(hex(&h.finish()), want, "{alg:?}");
            assert_eq!(hex(&digest(alg, &vec![b'a'; 1_000_000])), want, "{alg:?}");
        }
    }

    /// RFC 4231, casos 1–7 (o 5 é truncado em 128 bits).
    #[test]
    fn hmac_sha2() {
        let key4: Vec<u8> = (1..=25).collect();
        let big = vec![0xaa; 131];
        let cases: Vec<(Vec<u8>, Vec<u8>, [&str; 3])> = vec![
            (
                vec![0x0b; 20],
                b"Hi There".to_vec(),
                [
                    "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7",
                    "afd03944d84895626b0825f4ab46907f15f9dadbe4101ec682aa034c7cebc59cfaea9ea9076ede7f4af152e8b2fa9cb6",
                    "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854",
                ],
            ),
            (
                b"Jefe".to_vec(),
                b"what do ya want for nothing?".to_vec(),
                [
                    "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
                    "af45d2e376484031617f78d2b58a6b1b9c7ef464f5a01b47e42ec3736322445e8e2240ca5e69e2c78b3239ecfab21649",
                    "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737",
                ],
            ),
            (
                vec![0xaa; 20],
                vec![0xdd; 50],
                [
                    "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe",
                    "88062608d3e6ad8a0aa2ace014c8a86f0aa635d947ac9febe83ef4e55966144b2a5ab39dc13814b94e3ab6e101a34f27",
                    "fa73b0089d56a284efb0f0756c890be9b1b5dbdd8ee81a3655f83e33b2279d39bf3e848279a722c806b485a47e67c807b946a337bee8942674278859e13292fb",
                ],
            ),
            (
                key4,
                vec![0xcd; 50],
                [
                    "82558a389a443c0ea4cc819899f2083a85f0faa3e578f8077a2e3ff46729665b",
                    "3e8a69b7783c25851933ab6290af6ca77a9981480850009cc5577c6e1f573b4e6801dd23c4a7d679ccf8a386c674cffb",
                    "b0ba465637458c6990e5a8c5f61d4af7e576d97ff94b872de76f8050361ee3dba91ca5c11aa25eb4d679275cc5788063a5f19741120c4f2de2adebeb10a298dd",
                ],
            ),
            (
                vec![0x0c; 20],
                b"Test With Truncation".to_vec(),
                [
                    "a3b6167473100ee06e0c796c2955552b",
                    "3abf34c3503b2a23a46efc619baef897",
                    "415fad6271580a531d4179bc891d87a6",
                ],
            ),
            (
                big.clone(),
                b"Test Using Larger Than Block-Size Key - Hash Key First".to_vec(),
                [
                    "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
                    "4ece084485813e9088d2c63a041bc5b44f9ef1012a2b588f3cd11f05033ac4c60c2ef6ab4030fe8296248df163f44952",
                    "80b24263c7c1a3ebb71493c1dd7be8b49b46d1f41b4aeec1121b013783f8f3526b56d037e05f2598bd0fd2215d6a1e5295e64f73f63f0aec8b915a985d786598",
                ],
            ),
            (
                big,
                b"This is a test using a larger than block-size key and a larger than block-size data. The key needs to be hashed before being used by the HMAC algorithm.".to_vec(),
                [
                    "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2",
                    "6617178e941f020d351e2f254e8fd32c602420feb0b8fb9adccebb82461e99c5a678cc31e799176d3860e6110c46523e",
                    "e37b6a775dc87dbaa4dfa9f96e5e3ffddebd71f8867289865df5a32d20cdc944b6022cac3c4982b10d5eeb55c3e4de15134676fb6de0446065c97440fa8c6a58",
                ],
            ),
        ];
        for (n, (key, data, wants)) in cases.iter().enumerate() {
            for (alg, want) in [Alg::Sha256, Alg::Sha384, Alg::Sha512]
                .into_iter()
                .zip(wants)
            {
                let mac = hmac(alg, key, data);
                let got = hex(&mac[..want.len() / 2]);
                assert_eq!(got, *want, "caso {} {alg:?}", n + 1);
            }
        }
    }

    /// RFC 2202, HMAC-SHA-1.
    #[test]
    fn hmac_sha1() {
        let key4: Vec<u8> = (1..=25).collect();
        let cases: Vec<(Vec<u8>, Vec<u8>, &str)> = vec![
            (
                vec![0x0b; 20],
                b"Hi There".to_vec(),
                "b617318655057264e28bc0b6fb378c8ef146be00",
            ),
            (
                b"Jefe".to_vec(),
                b"what do ya want for nothing?".to_vec(),
                "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79",
            ),
            (
                vec![0xaa; 20],
                vec![0xdd; 50],
                "125d7342b9ac11cd91a39af48aa17b4f63f175d3",
            ),
            (
                key4,
                vec![0xcd; 50],
                "4c9007f4026250c6bc8414f9bf50c86c2d7235da",
            ),
            (
                vec![0x0c; 20],
                b"Test With Truncation".to_vec(),
                "4c1a03424b55e07fe7f27be1d58bb9324a9a5a04",
            ),
            (
                vec![0xaa; 80],
                b"Test Using Larger Than Block-Size Key - Hash Key First".to_vec(),
                "aa4ae5e15272d00e95705637ce8a3b55ed402112",
            ),
            (
                vec![0xaa; 80],
                b"Test Using Larger Than Block-Size Key and Larger Than One Block-Size Data"
                    .to_vec(),
                "e8e99d0f45237d786d6bbaa7965c7808bbff1a91",
            ),
        ];
        for (n, (key, data, want)) in cases.iter().enumerate() {
            assert_eq!(hex(&hmac(Alg::Sha1, key, data)), *want, "caso {}", n + 1);
        }
    }

    #[test]
    fn constant_time_eq() {
        assert!(constant_eq(b"abc", b"abc"));
        assert!(!constant_eq(b"abc", b"abd"));
        assert!(!constant_eq(b"abc", b"ab"));
        assert!(constant_eq(b"", b""));
    }

    /// RFC 6070 (sem o caso de 16777216 iterações) e um vetor de SHA-256.
    #[test]
    fn pbkdf2_vectors() {
        let cases: &[(&[u8], &[u8], u32, &str)] = &[
            (
                b"password",
                b"salt",
                1,
                "0c60c80f961f0e71f3a9b524af6012062fe037a6",
            ),
            (
                b"password",
                b"salt",
                2,
                "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957",
            ),
            (
                b"password",
                b"salt",
                4096,
                "4b007901b765489abead49d926f721d065a429c1",
            ),
            (
                b"passwordPASSWORDpassword",
                b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
                4096,
                "3d2eec4fe41c849b80c8d83662c0e44a8b291a964cf2f07038",
            ),
            (
                b"pass\0word",
                b"sa\0lt",
                4096,
                "56fa6aa75548099dcc37d7f03425e0c3",
            ),
        ];
        for (p, s, c, want) in cases {
            let got = pbkdf2(Alg::Sha1, p, s, *c, want.len() / 2);
            assert_eq!(hex(&got), *want, "c={c}");
        }
        assert_eq!(
            hex(&pbkdf2(Alg::Sha256, b"password", b"salt", 1, 32)),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
    }

    /// RFC 5869, casos 1–3 (SHA-256) e 4 (SHA-1).
    #[test]
    fn hkdf_vectors() {
        let ikm = vec![0x0b; 22];
        let salt = unhex("000102030405060708090a0b0c");
        let info = unhex("f0f1f2f3f4f5f6f7f8f9");
        assert_eq!(
            hex(&hmac(Alg::Sha256, &salt, &ikm)),
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"
        );
        assert_eq!(
            hex(&hkdf(Alg::Sha256, &ikm, &salt, &info, 42)),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );

        let ikm2: Vec<u8> = (0x00..=0x4f).collect();
        let salt2: Vec<u8> = (0x60..=0xaf).collect();
        let info2: Vec<u8> = (0xb0..=0xff).collect();
        assert_eq!(
            hex(&hkdf(Alg::Sha256, &ikm2, &salt2, &info2, 82)),
            "b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c\
             59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71\
             cc30c58179ec3e87c14c01d5c1f3434f1d87"
        );

        assert_eq!(
            hex(&hkdf(Alg::Sha256, &ikm, &[], &[], 42)),
            "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"
        );

        assert_eq!(
            hex(&hkdf(Alg::Sha1, &[0x0b; 11], &salt, &info, 42)),
            "085a01ea1b10f36933068b56efa5ad81a4f14b822f5b091568a9cdd4f155fda2c22e422478d305f3f896"
        );

        assert!(hkdf(Alg::Sha256, &ikm, &[], &[], 255 * 32 + 1).is_empty());
        assert_eq!(hkdf(Alg::Sha256, &ikm, &[], &[], 255 * 32).len(), 255 * 32);
    }
}
