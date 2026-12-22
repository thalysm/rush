//! Cifras e chaves assimétricas do `crypto.subtle` pela CNG do Windows
//! (BCrypt): nada de criptografia própria (ADR 0002). Fora do Windows tudo
//! devolve `None`, e a página recebe `NotSupportedError`.
//!
//! Números grandes (RSA, curvas) entram e saem com o byte mais alto na
//! frente. As partes de uma chave:
//!
//! - RSA pública: `n, e`; privada: `n, e, d, p, q, dp, dq, qi`;
//! - curva pública: `x, y`; privada: `x, y, d`;
//! - X25519 pública: `x`; privada: `x, d`.

use crate::subtle::Alg;

/// Partes de uma chave, na ordem acima.
pub type Parts = Vec<Vec<u8>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    P256,
    P384,
    P521,
    X25519,
}

impl Curve {
    pub fn from_name(s: &str) -> Option<Curve> {
        Some(match s {
            "P-256" => Curve::P256,
            "P-384" => Curve::P384,
            "P-521" => Curve::P521,
            "X25519" => Curve::X25519,
            _ => return None,
        })
    }

    /// Bytes de uma coordenada.
    pub fn len(self) -> usize {
        match self {
            Curve::P256 | Curve::X25519 => 32,
            Curve::P384 => 48,
            Curve::P521 => 66,
        }
    }
}

/// Preenchimento de uma assinatura RSA; no PSS, o tamanho do sal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RsaPad {
    Pkcs1,
    Pss(u32),
}

pub use imp::*;

/// AES-CTR: `bits` do fim do bloco contam; o resto é fixo. `None` quando os
/// blocos não cabem no contador (repetiriam a cifra).
pub fn aes_ctr(key: &[u8], counter: &[u8; 16], bits: u32, data: &[u8]) -> Option<Vec<u8>> {
    let blocks = data.len().div_ceil(16) as u128;
    if !(1..=128).contains(&bits) || (bits < 128 && blocks > 1u128 << bits) {
        return None;
    }
    let mask = if bits == 128 {
        u128::MAX
    } else {
        (1u128 << bits) - 1
    };
    let start = u128::from_be_bytes(*counter);
    let mut pad = Vec::with_capacity(blocks as usize * 16);
    for i in 0..blocks {
        let n = (start & !mask) | (start.wrapping_add(i) & mask);
        pad.extend_from_slice(&n.to_be_bytes());
    }
    let mut out = aes_ecb(key, &pad, true)?;
    out.truncate(data.len());
    out.iter_mut().zip(data).for_each(|(o, d)| *o ^= d);
    Some(out)
}

/// AES-KW (RFC 3394): embrulha chaves de 8 em 8 bytes.
pub fn aes_kw(key: &[u8], data: &[u8], wrap: bool) -> Option<Vec<u8>> {
    const IV: [u8; 8] = [0xa6; 8];
    let min = if wrap { 16 } else { 24 };
    if data.len() % 8 != 0 || data.len() < min {
        return None;
    }
    let (mut a, mut r) = if wrap {
        (IV, data.to_vec())
    } else {
        (data[..8].try_into().ok()?, data[8..].to_vec())
    };
    let n = r.len() / 8;
    let mut step = |i: usize, t: u64, a: &mut [u8; 8]| -> Option<()> {
        let mut block = [0u8; 16];
        block[..8].copy_from_slice(a);
        block[8..].copy_from_slice(&r[i * 8..i * 8 + 8]);
        let mix = |b: &mut [u8]| {
            b.iter_mut().zip(t.to_be_bytes()).for_each(|(x, y)| *x ^= y);
        };
        if !wrap {
            mix(&mut block[..8]);
        }
        let mut out = aes_ecb(key, &block, wrap)?;
        if wrap {
            mix(&mut out[..8]);
        }
        a.copy_from_slice(&out[..8]);
        r[i * 8..i * 8 + 8].copy_from_slice(&out[8..]);
        Some(())
    };
    let total = 6 * n as u64;
    for k in 0..total {
        let t = if wrap { k + 1 } else { total - k };
        step(((t - 1) % n as u64) as usize, t, &mut a)?;
    }
    if wrap {
        Some([&a[..], &r].concat())
    } else {
        crate::subtle::constant_eq(&a, &IV).then_some(r)
    }
}

/// Produto no corpo do GCM (NIST SP 800-38D, § 6.3).
fn gf_mul(x: u128, y: u128) -> u128 {
    let (mut z, mut v) = (0u128, y);
    for i in (0..128).rev() {
        let on = 0u128.wrapping_sub((x >> i) & 1);
        z ^= v & on;
        let low = 0u128.wrapping_sub(v & 1);
        v = (v >> 1) ^ (low & (0xe1u128 << 120));
    }
    z
}

fn ghash(h: u128, parts: [&[u8]; 2]) -> u128 {
    let mut y = 0;
    for p in parts {
        for c in p.chunks(16) {
            let mut b = [0; 16];
            b[..c.len()].copy_from_slice(c);
            y = gf_mul(y ^ u128::from_be_bytes(b), h);
        }
    }
    let bits = |p: &[u8]| p.len() as u128 * 8;
    gf_mul(y ^ (bits(parts[0]) << 64 | bits(parts[1])), h)
}

/// AES-GCM; a etiqueta (`tag` bytes) vai no fim do texto cifrado. A CNG só
/// aceita IV de 12 bytes; com outro tamanho o contador inicial é calculado
/// aqui e o AES continua dela.
pub fn aes_gcm(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    tag: usize,
    data: &[u8],
    encrypt: bool,
) -> Option<Vec<u8>> {
    if !matches!(tag, 4 | 8 | 12..=16) || (!encrypt && data.len() < tag) {
        return None;
    }
    if iv.len() == 12 && tag >= 12 {
        return gcm_12(key, iv, aad, tag, data, encrypt);
    }
    let h = aes_ecb(key, &[0; 16], true)?;
    let h = u128::from_be_bytes(h.try_into().ok()?);
    let j0 = if iv.len() == 12 {
        let mut b = [0; 16];
        b[..12].copy_from_slice(iv);
        b[15] = 1;
        u128::from_be_bytes(b)
    } else {
        ghash(h, [&[], iv])
    };
    let next = (j0 & !0xffff_ffff) | u128::from((j0 as u32).wrapping_add(1));
    let ctr = |d: &[u8]| aes_ctr(key, &next.to_be_bytes(), 32, d);
    let seal = |c: &[u8]| {
        let e = aes_ecb(key, &j0.to_be_bytes(), true)?;
        let mut t = ghash(h, [aad, c]).to_be_bytes().to_vec();
        t.iter_mut().zip(e).for_each(|(a, b)| *a ^= b);
        t.truncate(tag);
        Some(t)
    };
    if encrypt {
        let mut out = ctr(data)?;
        let t = seal(&out)?;
        out.extend(t);
        Some(out)
    } else {
        let (c, t) = data.split_at(data.len() - tag);
        crate::subtle::constant_eq(&seal(c)?, t).then_some(())?;
        ctr(c)
    }
}

#[cfg(windows)]
mod imp {
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    use windows_sys::core::PCWSTR;
    use windows_sys::Win32::Security::Cryptography::*;

    use super::{Alg, Curve, Parts, RsaPad};

    const fn ok(st: i32) -> bool {
        st >= 0
    }

    fn len32(b: &[u8]) -> Option<u32> {
        u32::try_from(b.len()).ok()
    }

    /// Alça de chave da CNG, destruída ao sair.
    struct Key(BCRYPT_KEY_HANDLE);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: a alça veio da CNG e só é destruída aqui.
            unsafe { BCryptDestroyKey(self.0) };
        }
    }

    fn aes_key(alg: BCRYPT_ALG_HANDLE, key: &[u8]) -> Option<Key> {
        if !matches!(key.len(), 16 | 24 | 32) {
            return None;
        }
        let mut h: BCRYPT_KEY_HANDLE = null_mut();
        // SAFETY: pseudo-alça da CNG; `key` vive durante a chamada e a CNG
        // guarda o objeto da chave na própria memória (tamanho 0).
        let st = unsafe {
            BCryptGenerateSymmetricKey(alg, &mut h, null_mut(), 0, key.as_ptr(), len32(key)?, 0)
        };
        ok(st).then_some(Key(h))
    }

    /// Cifra ou decifra com a CNG: `extra` é o modo autenticado, `iv` é
    /// alterado por ela.
    fn crypt(
        k: &Key,
        data: &[u8],
        extra: *const core::ffi::c_void,
        iv: &mut [u8],
        flags: u32,
        encrypt: bool,
    ) -> Option<Vec<u8>> {
        let f = if encrypt {
            BCryptEncrypt
        } else {
            BCryptDecrypt
        };
        // A saída tem no máximo um bloco a mais (preenchimento) ou o tamanho
        // do módulo (RSA).
        let mut out = vec![0u8; data.len() + 16];
        let mut n = 0u32;
        let iv_ptr = if iv.is_empty() {
            null_mut()
        } else {
            iv.as_mut_ptr()
        };
        // SAFETY: entrada, IV e saída são buffers distintos do tamanho
        // informado, vivos durante a chamada; `extra` é nulo ou aponta para
        // a estrutura que `flags`/o modo pedem.
        let st = unsafe {
            f(
                k.0,
                data.as_ptr(),
                len32(data)?,
                extra,
                iv_ptr,
                iv.len() as u32,
                out.as_mut_ptr(),
                len32(&out)?,
                &mut n,
                flags,
            )
        };
        out.truncate(n as usize);
        ok(st).then_some(out)
    }

    /// Blocos soltos, sem preenchimento.
    pub fn aes_ecb(key: &[u8], data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
        if data.len() % 16 != 0 {
            return None;
        }
        let k = aes_key(BCRYPT_AES_ECB_ALG_HANDLE, key)?;
        if data.is_empty() {
            return Some(Vec::new());
        }
        crypt(&k, data, null(), &mut [], 0, encrypt)
    }

    /// AES-CBC com o preenchimento do PKCS #7.
    pub fn aes_cbc(key: &[u8], iv: &[u8; 16], data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
        if !encrypt && (data.is_empty() || data.len() % 16 != 0) {
            return None;
        }
        let k = aes_key(BCRYPT_AES_CBC_ALG_HANDLE, key)?;
        crypt(
            &k,
            data,
            null(),
            &mut { *iv },
            BCRYPT_BLOCK_PADDING,
            encrypt,
        )
    }

    pub(super) fn gcm_12(
        key: &[u8],
        iv: &[u8],
        aad: &[u8],
        tag: usize,
        data: &[u8],
        encrypt: bool,
    ) -> Option<Vec<u8>> {
        let k = aes_key(BCRYPT_AES_GCM_ALG_HANDLE, key)?;
        let (body, mut mark) = if encrypt {
            (data, vec![0u8; tag])
        } else {
            let (b, t) = data.split_at(data.len() - tag);
            (b, t.to_vec())
        };
        let mut iv = iv.to_vec();
        let mut aad = aad.to_vec();
        // SAFETY: a estrutura aceita zeros; os campos usados vêm a seguir.
        let mut info: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO = unsafe { std::mem::zeroed() };
        info.cbSize = size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32;
        info.dwInfoVersion = BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION;
        info.pbNonce = iv.as_mut_ptr();
        info.cbNonce = len32(&iv)?;
        info.pbAuthData = aad.as_mut_ptr();
        info.cbAuthData = len32(&aad)?;
        info.pbTag = mark.as_mut_ptr();
        info.cbTag = tag as u32;
        let mut out = crypt(
            &k,
            body,
            std::ptr::from_ref(&info).cast(),
            &mut [],
            0,
            encrypt,
        )?;
        out.truncate(body.len());
        if encrypt {
            out.extend(mark);
        }
        Some(out)
    }

    // ------------------------------------------------------ chaves em blob

    fn import(alg: BCRYPT_ALG_HANDLE, kind: PCWSTR, blob: &[u8], flags: u32) -> Option<Key> {
        let mut h: BCRYPT_KEY_HANDLE = null_mut();
        // SAFETY: `blob` vive durante a chamada e leva o próprio cabeçalho,
        // que a CNG confere contra o tamanho.
        let st = unsafe {
            BCryptImportKeyPair(
                alg,
                null_mut(),
                kind,
                &mut h,
                blob.as_ptr(),
                len32(blob)?,
                flags,
            )
        };
        ok(st).then_some(Key(h))
    }

    fn export(k: &Key, kind: PCWSTR) -> Option<Vec<u8>> {
        let mut n = 0u32;
        // SAFETY: a primeira chamada só pede o tamanho; a segunda escreve
        // num buffer desse tamanho.
        unsafe {
            if !ok(BCryptExportKey(
                k.0,
                null_mut(),
                kind,
                null_mut(),
                0,
                &mut n,
                0,
            )) {
                return None;
            }
            let mut out = vec![0u8; n as usize];
            let st = BCryptExportKey(k.0, null_mut(), kind, out.as_mut_ptr(), n, &mut n, 0);
            out.truncate(n as usize);
            ok(st).then_some(out)
        }
    }

    fn generate(alg: BCRYPT_ALG_HANDLE, bits: u32) -> Option<Key> {
        let mut h: BCRYPT_KEY_HANDLE = null_mut();
        // SAFETY: cria e completa um par novo; a alça vai para `Key`.
        unsafe {
            if !ok(BCryptGenerateKeyPair(alg, &mut h, bits, 0)) {
                return None;
            }
            let k = Key(h);
            ok(BCryptFinalizeKeyPair(k.0, 0)).then_some(k)
        }
    }

    fn words(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    fn word(b: &[u8], i: usize) -> Option<usize> {
        let w = b.get(i * 4..i * 4 + 4)?;
        Some(u32::from_le_bytes(w.try_into().ok()?) as usize)
    }

    /// Sem zeros à esquerda.
    fn trim(b: &[u8]) -> &[u8] {
        &b[b.iter().take_while(|x| **x == 0).count()..]
    }

    /// Com zeros à esquerda até `n` bytes.
    fn fit(b: &[u8], n: usize) -> Option<Vec<u8>> {
        let b = trim(b);
        let mut out = vec![0; n.checked_sub(b.len())?];
        out.extend_from_slice(b);
        Some(out)
    }

    // ------------------------------------------------------------- RSA

    fn rsa_key(parts: &Parts, private: bool) -> Option<Key> {
        let (n, e) = (trim(parts.first()?), trim(parts.get(1)?));
        let bits = n.len() * 8 - n.first()?.leading_zeros() as usize;
        let (mut p, mut q): (&[u8], &[u8]) = (&[], &[]);
        if private {
            (p, q) = (trim(parts.get(3)?), trim(parts.get(4)?));
        }
        let magic = if private {
            BCRYPT_RSAPRIVATE_MAGIC
        } else {
            BCRYPT_RSAPUBLIC_MAGIC
        };
        let head = [
            magic,
            bits as u32,
            e.len() as u32,
            n.len() as u32,
            p.len() as u32,
            q.len() as u32,
        ];
        let blob = [&words(&head)[..], e, n, p, q].concat();
        let kind = if private {
            BCRYPT_RSAPRIVATE_BLOB
        } else {
            BCRYPT_RSAPUBLIC_BLOB
        };
        import(BCRYPT_RSA_ALG_HANDLE, kind, &blob, 0)
    }

    /// As partes formam uma chave? A CNG só usa os primos: o que ela não
    /// confere é comparado com o que calculou, e uma assinatura prova que os
    /// primos são os do módulo.
    pub fn rsa_valid(parts: &Parts, private: bool) -> bool {
        let Some(k) = rsa_key(parts, private) else {
            return false;
        };
        if !private {
            return true;
        }
        let full = export(&k, BCRYPT_RSAFULLPRIVATE_BLOB).and_then(|b| rsa_parts(&b));
        let same =
            full.is_some_and(|f| f.len() == parts.len() && (5..8).all(|i| f[i] == trim(&parts[i])));
        let sig = rsa_sign(parts, Alg::Sha256, RsaPad::Pkcs1, b"");
        same && sig
            .is_some_and(|s| rsa_verify(parts, Alg::Sha256, RsaPad::Pkcs1, b"", &s) == Some(true))
    }

    /// As partes de um RSAFULLPRIVATE_BLOB.
    fn rsa_parts(b: &[u8]) -> Option<Parts> {
        let (e, n) = (word(b, 2)?, word(b, 3)?);
        let (p, q) = (word(b, 4)?, word(b, 5)?);
        let mut at = 24;
        let mut take = |len: usize| {
            let v = b.get(at..at + len).map(|v| trim(v).to_vec());
            at += len;
            v
        };
        let [e, n, vp, vq, dp, dq, qi, d] = [e, n, p, q, p, q, p, n].map(&mut take);
        Some(vec![n?, e?, d?, vp?, vq?, dp?, dq?, qi?])
    }

    /// Par novo, com o expoente público 65537.
    pub fn rsa_generate(bits: u32) -> Option<Parts> {
        let k = generate(BCRYPT_RSA_ALG_HANDLE, bits)?;
        rsa_parts(&export(&k, BCRYPT_RSAFULLPRIVATE_BLOB)?)
    }

    fn hash_id(h: Alg) -> PCWSTR {
        match h {
            Alg::Sha1 => BCRYPT_SHA1_ALGORITHM,
            Alg::Sha256 => BCRYPT_SHA256_ALGORITHM,
            Alg::Sha384 => BCRYPT_SHA384_ALGORITHM,
            Alg::Sha512 => BCRYPT_SHA512_ALGORITHM,
        }
    }

    /// Chama `f` com a estrutura e a opção do preenchimento.
    fn with_pad<T>(h: Alg, pad: RsaPad, f: impl FnOnce(*const core::ffi::c_void, u32) -> T) -> T {
        match pad {
            RsaPad::Pkcs1 => {
                let i = BCRYPT_PKCS1_PADDING_INFO {
                    pszAlgId: hash_id(h),
                };
                f(std::ptr::from_ref(&i).cast(), BCRYPT_PAD_PKCS1)
            }
            RsaPad::Pss(salt) => {
                let i = BCRYPT_PSS_PADDING_INFO {
                    pszAlgId: hash_id(h),
                    cbSalt: salt,
                };
                f(std::ptr::from_ref(&i).cast(), BCRYPT_PAD_PSS)
            }
        }
    }

    fn sign_hash(
        k: &Key,
        pad: *const core::ffi::c_void,
        flags: u32,
        hash: &[u8],
        room: usize,
    ) -> Option<Vec<u8>> {
        let mut out = vec![0u8; room];
        let mut n = 0u32;
        // SAFETY: `hash` e `out` têm os tamanhos informados; `pad` é nulo
        // (curvas) ou a estrutura que `flags` indica.
        let st = unsafe {
            BCryptSignHash(
                k.0,
                pad,
                hash.as_ptr(),
                len32(hash)?,
                out.as_mut_ptr(),
                room as u32,
                &mut n,
                flags,
            )
        };
        out.truncate(n as usize);
        ok(st).then_some(out)
    }

    fn verify_hash(
        k: &Key,
        pad: *const core::ffi::c_void,
        flags: u32,
        hash: &[u8],
        sig: &[u8],
    ) -> bool {
        // SAFETY: como em `sign_hash`; nada é escrito.
        let st = unsafe {
            BCryptVerifySignature(
                k.0,
                pad,
                hash.as_ptr(),
                hash.len() as u32,
                sig.as_ptr(),
                sig.len() as u32,
                flags,
            )
        };
        ok(st)
    }

    pub fn rsa_sign(key: &Parts, h: Alg, pad: RsaPad, data: &[u8]) -> Option<Vec<u8>> {
        let k = rsa_key(key, true)?;
        let hash = crate::subtle::digest(h, data);
        let room = trim(&key[0]).len();
        with_pad(h, pad, |i, f| sign_hash(&k, i, f, &hash, room))
    }

    pub fn rsa_verify(key: &Parts, h: Alg, pad: RsaPad, data: &[u8], sig: &[u8]) -> Option<bool> {
        let k = rsa_key(key, false)?;
        let hash = crate::subtle::digest(h, data);
        Some(
            sig.len() == trim(&key[0]).len()
                && with_pad(h, pad, |i, f| verify_hash(&k, i, f, &hash, sig)),
        )
    }

    pub fn rsa_oaep(
        key: &Parts,
        h: Alg,
        label: &[u8],
        data: &[u8],
        encrypt: bool,
    ) -> Option<Vec<u8>> {
        let size = trim(key.first()?).len();
        let room = size.checked_sub(2 * h.output_len() + 2)?;
        if (encrypt && data.len() > room) || (!encrypt && data.len() != size) {
            return None;
        }
        let k = rsa_key(key, !encrypt)?;
        let mut label = label.to_vec();
        let i = BCRYPT_OAEP_PADDING_INFO {
            pszAlgId: hash_id(h),
            pbLabel: label.as_mut_ptr(),
            cbLabel: len32(&label)?,
        };
        let f = if encrypt {
            BCryptEncrypt
        } else {
            BCryptDecrypt
        };
        let mut out = vec![0u8; size];
        let mut n = 0u32;
        // SAFETY: a saída tem o tamanho do módulo, o máximo que o RSA
        // escreve; `i` e o rótulo vivem durante a chamada.
        let st = unsafe {
            f(
                k.0,
                data.as_ptr(),
                len32(data)?,
                std::ptr::from_ref(&i).cast(),
                null_mut(),
                0,
                out.as_mut_ptr(),
                size as u32,
                &mut n,
                BCRYPT_PAD_OAEP,
            )
        };
        out.truncate(n as usize);
        ok(st).then_some(out)
    }

    // ---------------------------------------------------------- curvas

    /// O provedor da curva 25519 não tem pseudo-alça: é aberto uma vez.
    fn x25519() -> Option<BCRYPT_ALG_HANDLE> {
        static ALG: OnceLock<usize> = OnceLock::new();
        let h = *ALG.get_or_init(|| {
            let mut h: BCRYPT_ALG_HANDLE = null_mut();
            let name: Vec<u16> = "curve25519\0".encode_utf16().collect();
            // SAFETY: abre o provedor e escolhe a curva pelo nome (UTF-16
            // com zero no fim); a alça vale até o fim do processo.
            unsafe {
                if !ok(BCryptOpenAlgorithmProvider(
                    &mut h,
                    BCRYPT_ECDH_ALGORITHM,
                    null(),
                    0,
                )) {
                    return 0;
                }
                let st = BCryptSetProperty(
                    h,
                    BCRYPT_ECC_CURVE_NAME,
                    name.as_ptr().cast(),
                    (name.len() * 2) as u32,
                    0,
                );
                if ok(st) {
                    h as usize
                } else {
                    BCryptCloseAlgorithmProvider(h, 0);
                    0
                }
            }
        });
        (h != 0).then_some(h as BCRYPT_ALG_HANDLE)
    }

    /// Algoritmo e marcas (pública, privada) do blob da curva.
    fn curve_alg(c: Curve, sign: bool) -> Option<(BCRYPT_ALG_HANDLE, u32, u32)> {
        Some(match (c, sign) {
            (Curve::P256, true) => (
                BCRYPT_ECDSA_P256_ALG_HANDLE,
                BCRYPT_ECDSA_PUBLIC_P256_MAGIC,
                BCRYPT_ECDSA_PRIVATE_P256_MAGIC,
            ),
            (Curve::P384, true) => (
                BCRYPT_ECDSA_P384_ALG_HANDLE,
                BCRYPT_ECDSA_PUBLIC_P384_MAGIC,
                BCRYPT_ECDSA_PRIVATE_P384_MAGIC,
            ),
            (Curve::P521, true) => (
                BCRYPT_ECDSA_P521_ALG_HANDLE,
                BCRYPT_ECDSA_PUBLIC_P521_MAGIC,
                BCRYPT_ECDSA_PRIVATE_P521_MAGIC,
            ),
            (Curve::P256, false) => (
                BCRYPT_ECDH_P256_ALG_HANDLE,
                BCRYPT_ECDH_PUBLIC_P256_MAGIC,
                BCRYPT_ECDH_PRIVATE_P256_MAGIC,
            ),
            (Curve::P384, false) => (
                BCRYPT_ECDH_P384_ALG_HANDLE,
                BCRYPT_ECDH_PUBLIC_P384_MAGIC,
                BCRYPT_ECDH_PRIVATE_P384_MAGIC,
            ),
            (Curve::P521, false) => (
                BCRYPT_ECDH_P521_ALG_HANDLE,
                BCRYPT_ECDH_PUBLIC_P521_MAGIC,
                BCRYPT_ECDH_PRIVATE_P521_MAGIC,
            ),
            (Curve::X25519, false) => (
                x25519()?,
                BCRYPT_ECDH_PUBLIC_GENERIC_MAGIC,
                BCRYPT_ECDH_PRIVATE_GENERIC_MAGIC,
            ),
            (Curve::X25519, true) => return None,
        })
    }

    fn ec_key(c: Curve, parts: &Parts, private: bool, sign: bool) -> Option<Key> {
        let (alg, public_magic, private_magic) = curve_alg(c, sign)?;
        let n = c.len();
        let magic = if private { private_magic } else { public_magic };
        let mut blob = words(&[magic, n as u32]);
        if c == Curve::X25519 {
            blob.extend(raw_32(parts.first()?)?);
            blob.extend([0; 32]);
            if private {
                blob.extend(clamped(parts.get(1)?)?);
            }
        } else {
            blob.extend(fit(parts.first()?, n)?);
            blob.extend(fit(parts.get(1)?, n)?);
            if private {
                blob.extend(fit(parts.get(2)?, n)?);
            }
        }
        let kind = if private {
            BCRYPT_ECCPRIVATE_BLOB
        } else {
            BCRYPT_ECCPUBLIC_BLOB
        };
        // Todo x de 32 bytes serve na curva 25519 (RFC 7748, § 5).
        let flags = if c == Curve::X25519 {
            BCRYPT_NO_KEY_VALIDATION
        } else {
            0
        };
        import(alg, kind, &blob, flags)
    }

    fn raw_32(b: &[u8]) -> Option<[u8; 32]> {
        b.try_into().ok()
    }

    /// Escalar da curva 25519 com os bits fixos (RFC 7748, § 5), que a CNG
    /// exige já postos.
    fn clamped(b: &[u8]) -> Option<[u8; 32]> {
        let mut d = raw_32(b)?;
        d[0] &= 248;
        d[31] = (d[31] & 127) | 64;
        Some(d)
    }

    /// `[x, y, d]` (ou `[x, d]`) de um blob da CNG.
    fn ec_parts(c: Curve, blob: &[u8]) -> Option<Parts> {
        let n = word(blob, 1)?;
        let mut v: Parts = blob.get(8..)?.chunks(n).map(<[u8]>::to_vec).collect();
        if c == Curve::X25519 {
            v.remove(1);
        }
        Some(v)
    }

    pub fn ec_generate(c: Curve) -> Option<Parts> {
        let bits = match c {
            Curve::P256 => 256,
            Curve::P384 => 384,
            Curve::P521 => 521,
            Curve::X25519 => 255,
        };
        let k = generate(curve_alg(c, false)?.0, bits)?;
        ec_parts(c, &export(&k, BCRYPT_ECCPRIVATE_BLOB)?)
    }

    /// A chave é um ponto da curva? Numa privada sem a parte pública (zeros),
    /// a CNG a calcula. Devolve as partes completas.
    pub fn ec_complete(c: Curve, parts: &Parts, private: bool) -> Option<Parts> {
        let k = ec_key(c, parts, private, false)?;
        let kind = if private {
            BCRYPT_ECCPRIVATE_BLOB
        } else {
            BCRYPT_ECCPUBLIC_BLOB
        };
        let mut got = ec_parts(c, &export(&k, kind)?)?;
        if c == Curve::X25519 && private {
            // O escalar volta como veio (a página o exporta igual).
            got[1] = parts[1].clone();
        }
        if private && got[0].iter().all(|b| *b == 0) {
            return None;
        }
        // Parte pública que não é a da privada.
        let given = |i: usize| parts.get(i).filter(|p| p.iter().any(|b| *b != 0));
        let public = got.len() - usize::from(private);
        for (i, g) in got[..public].iter().enumerate() {
            if given(i).is_some_and(|p| trim(p) != trim(g)) {
                return None;
            }
        }
        Some(got)
    }

    /// ECDSA; a assinatura é `r` e `s` juntos, como o WebCrypto quer.
    pub fn ec_sign(c: Curve, key: &Parts, h: Alg, data: &[u8]) -> Option<Vec<u8>> {
        let k = ec_key(c, key, true, true)?;
        let hash = cut(c, crate::subtle::digest(h, data));
        sign_hash(&k, null(), 0, &hash, c.len() * 2)
    }

    pub fn ec_verify(c: Curve, key: &Parts, h: Alg, data: &[u8], sig: &[u8]) -> Option<bool> {
        let k = ec_key(c, key, false, true)?;
        let hash = cut(c, crate::subtle::digest(h, data));
        Some(sig.len() == c.len() * 2 && verify_hash(&k, null(), 0, &hash, sig))
    }

    /// Só os bits mais altos do resumo, até o tamanho da curva.
    fn cut(c: Curve, mut hash: Vec<u8>) -> Vec<u8> {
        hash.truncate(c.len());
        hash
    }

    /// ECDH/X25519: o segredo comum (a coordenada x).
    pub fn ec_derive(c: Curve, key: &Parts, peer: &Parts) -> Option<Vec<u8>> {
        let mine = ec_key(c, key, true, false)?;
        let other = ec_key(c, peer, false, false)?;
        let mut s: BCRYPT_SECRET_HANDLE = null_mut();
        let mut out = vec![0u8; c.len()];
        let mut n = 0u32;
        // SAFETY: as duas chaves vivem até o fim; o segredo é destruído
        // aqui, uma vez, e escrito num buffer do tamanho da coordenada.
        let st = unsafe {
            if !ok(BCryptSecretAgreement(mine.0, other.0, &mut s, 0)) {
                return None;
            }
            let st = BCryptDeriveKey(
                s,
                BCRYPT_KDF_RAW_SECRET,
                null(),
                out.as_mut_ptr(),
                out.len() as u32,
                &mut n,
                0,
            );
            BCryptDestroySecret(s);
            st
        };
        if !ok(st) || n as usize > out.len() {
            return None;
        }
        out.truncate(n as usize);
        // A CNG entrega com o byte mais baixo na frente.
        out.resize(c.len(), 0);
        out.reverse();
        Some(out)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Alg, Curve, Parts, RsaPad};

    pub fn aes_ecb(_: &[u8], _: &[u8], _: bool) -> Option<Vec<u8>> {
        None
    }
    pub fn aes_cbc(_: &[u8], _: &[u8; 16], _: &[u8], _: bool) -> Option<Vec<u8>> {
        None
    }
    pub(super) fn gcm_12(
        _: &[u8],
        _: &[u8],
        _: &[u8],
        _: usize,
        _: &[u8],
        _: bool,
    ) -> Option<Vec<u8>> {
        None
    }
    pub fn rsa_valid(_: &Parts, _: bool) -> bool {
        false
    }
    pub fn rsa_generate(_: u32) -> Option<Parts> {
        None
    }
    pub fn rsa_sign(_: &Parts, _: Alg, _: RsaPad, _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    pub fn rsa_verify(_: &Parts, _: Alg, _: RsaPad, _: &[u8], _: &[u8]) -> Option<bool> {
        None
    }
    pub fn rsa_oaep(_: &Parts, _: Alg, _: &[u8], _: &[u8], _: bool) -> Option<Vec<u8>> {
        None
    }
    pub fn ec_generate(_: Curve) -> Option<Parts> {
        None
    }
    pub fn ec_complete(_: Curve, _: &Parts, _: bool) -> Option<Parts> {
        None
    }
    pub fn ec_sign(_: Curve, _: &Parts, _: Alg, _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    pub fn ec_verify(_: Curve, _: &Parts, _: Alg, _: &[u8], _: &[u8]) -> Option<bool> {
        None
    }
    pub fn ec_derive(_: Curve, _: &Parts, _: &Parts) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        let s: Vec<u8> = s.bytes().filter(u8::is_ascii_hexdigit).collect();
        s.chunks(2)
            .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
            .collect()
    }

    /// NIST SP 800-38A, F.2.1 e F.5.1.
    #[test]
    fn aes_cbc_and_ctr_vectors() {
        let key = unhex("2b7e151628aed2a6abf7158809cf4f3c");
        let text = unhex("6bc1bee22e409f96e93d7e117393172a");
        let iv: [u8; 16] = unhex("000102030405060708090a0b0c0d0e0f")
            .try_into()
            .unwrap();
        let c = aes_cbc(&key, &iv, &text, true).unwrap();
        assert_eq!(c[..16], unhex("7649abac8119b246cee98e9b12e9197d"));
        assert_eq!(c.len(), 32, "um bloco inteiro de preenchimento");
        assert_eq!(aes_cbc(&key, &iv, &c, false).unwrap(), text);
        assert_eq!(aes_cbc(&key, &iv, &c[..16], false), None);
        let n: [u8; 16] = unhex("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff")
            .try_into()
            .unwrap();
        assert_eq!(
            aes_ctr(&key, &n, 64, &text).unwrap(),
            unhex("874d6191b620e3261bef6864990db6ce")
        );
        // Dois blocos não cabem num contador de um bit... e cabem em dois.
        assert!(aes_ctr(&key, &n, 1, &[0; 33]).is_none());
        assert!(aes_ctr(&key, &n, 2, &[0; 33]).is_some());
    }

    /// Vetores 4 e 6 do documento original do GCM (IV de 12 e de 60 bytes).
    #[test]
    fn aes_gcm_vectors() {
        let key = unhex("feffe9928665731c6d6a8f9467308308");
        let text = unhex(
            "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        );
        let aad = unhex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let iv = unhex("cafebabefacedbaddecaf888");
        let c = aes_gcm(&key, &iv, &aad, 16, &text, true).unwrap();
        assert_eq!(c[text.len()..], unhex("5bc94fbc3221a5db94fae95ae7121a47"));
        assert_eq!(c[..4], unhex("42831ec2"));
        let long = unhex(
            "9313225df88406e555909c5aff5269aa6a7a9538534f7da1e4c303d2a318a728
             c3c0c95156809539fcf0e2429a6b525416aedbf5a0de6a57a637b39b",
        );
        let d = aes_gcm(&key, &long, &aad, 16, &text, true).unwrap();
        assert_eq!(d[..4], unhex("8ce24998"));
        assert_eq!(d[text.len()..], unhex("619cc5aefffe0bfa462af43c1699d050"));
        for (iv, c) in [(&iv, &c), (&long, &d)] {
            assert_eq!(aes_gcm(&key, iv, &aad, 16, c, false).unwrap(), text);
            let mut bad = c.clone();
            bad[3] ^= 1;
            assert_eq!(aes_gcm(&key, iv, &aad, 16, &bad, false), None);
        }
    }

    /// RFC 3394, 4.1.
    #[test]
    fn aes_kw_vector() {
        let kek = unhex("000102030405060708090a0b0c0d0e0f");
        let key = unhex("00112233445566778899aabbccddeeff");
        let w = aes_kw(&kek, &key, true).unwrap();
        assert_eq!(w, unhex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5"));
        assert_eq!(aes_kw(&kek, &w, false).unwrap(), key);
        assert_eq!(aes_kw(&key, &w, false), None);
    }

    /// Valores de outra implementação da RFC 7748.
    #[test]
    fn x25519_vector() {
        let a = unhex("77076d0a7318a57d3c16c17251b26645df4c2f92ebc0992ac177fba51db92c2a");
        let pub_a = unhex("f8a9535a2d2ff605e8e144d54f4ef5c62313a2055dbb21fddd3fd9c299eb015d");
        let pub_b = unhex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
        let key = ec_complete(Curve::X25519, &vec![vec![0; 32], a], true).unwrap();
        assert_eq!(key[0], pub_a);
        assert_eq!(
            ec_derive(Curve::X25519, &key, &vec![pub_b]).unwrap(),
            unhex("ec555394277877e3ef665c2af39d396d8572f112cc8ce2af0972cb6a3989406d")
        );
    }

    /// RFC 5903, 8.1 (P-256) e a chave do RFC 6979, A.2.5.
    #[test]
    fn nist_curves() {
        let i = unhex("c88f01f510d9ac3f70a292daa2316de544e9aab8afe84049c62a9c57862d1433");
        let gix = unhex("dad0b65394221cf9b051e1feca5787d098dfe637fc90b9ef945d0c3772581180");
        let grx = unhex("d12dfb5289c8d4f81208b70270398c342296970a0bccb74c736fc7554494bf63");
        let gry = unhex("56fbf3ca366cc23e8157854c13c58d6aac23f046ada30f8353e74f33039872ab");
        let secret = unhex("d6840f6b42f6edafd13116e0e12565202fef8e9ece7dce03812464d04b9442de");
        let zero = vec![0; 32];
        let key = ec_complete(Curve::P256, &vec![zero.clone(), zero, i], true).unwrap();
        assert_eq!(key[0], gix);
        let peer = vec![grx, gry.clone()];
        assert_eq!(ec_derive(Curve::P256, &key, &peer).unwrap(), secret);
        // Fora da curva.
        assert!(ec_complete(Curve::P256, &vec![gry.clone(), gry], false).is_none());
        for c in [Curve::P256, Curve::P384, Curve::P521] {
            let k = ec_generate(c).unwrap();
            let public = k[..2].to_vec();
            for h in [Alg::Sha1, Alg::Sha256, Alg::Sha512] {
                let s = ec_sign(c, &k, h, b"texto").unwrap();
                assert_eq!(s.len(), 2 * c.len());
                assert_eq!(ec_verify(c, &public, h, b"texto", &s), Some(true));
                assert_eq!(ec_verify(c, &public, h, b"outro", &s), Some(false));
            }
        }
    }

    #[test]
    fn rsa_round_trips() {
        let k = rsa_generate(2048).unwrap();
        assert_eq!(k[1], [1, 0, 1]);
        assert_eq!(k[0].len(), 256);
        let public = k[..2].to_vec();
        for pad in [RsaPad::Pkcs1, RsaPad::Pss(32), RsaPad::Pss(0)] {
            let s = rsa_sign(&k, Alg::Sha256, pad, b"texto").unwrap();
            let check = |t: &[u8]| rsa_verify(&public, Alg::Sha256, pad, t, &s);
            assert_eq!(check(b"texto"), Some(true), "{pad:?}");
            assert_eq!(check(b"texta"), Some(false), "{pad:?}");
        }
        for (label, h) in [(&b""[..], Alg::Sha1), (b"rotulo", Alg::Sha256)] {
            let c = rsa_oaep(&public, h, label, b"segredo", true).unwrap();
            assert_eq!(
                rsa_oaep(&k, h, label, &c, false).as_deref(),
                Some(&b"segredo"[..])
            );
            assert_eq!(rsa_oaep(&k, h, b"x", &c, false), None);
        }
        assert!(rsa_oaep(&public, Alg::Sha256, b"", &[0; 191], true).is_none());
    }
}
