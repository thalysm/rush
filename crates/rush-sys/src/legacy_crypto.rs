//! Cifras e hashes que os PDFs protegidos usam (MD5, SHA-2, RC4 e AES-CBC),
//! pela CNG do Windows (ADR 0002: nada de criptografia própria), e as
//! páginas de código antigas do leste asiático.
//!
//! MD5 e RC4 são fracos: existem aqui só para abrir arquivos antigos, nunca
//! para proteger nada. Fora do Windows tudo devolve `None`.

/// MD5 de `data`.
pub fn md5(data: &[u8]) -> Option<[u8; 16]> {
    imp::hash(imp::Hash::Md5, data)?.try_into().ok()
}

/// SHA-256, 384 ou 512 (`bits`).
pub fn sha2(bits: u32, data: &[u8]) -> Option<Vec<u8>> {
    let h = match bits {
        256 => imp::Hash::Sha256,
        384 => imp::Hash::Sha384,
        512 => imp::Hash::Sha512,
        _ => return None,
    };
    imp::hash(h, data)
}

/// RC4 (cifrar e decifrar são a mesma operação).
pub fn rc4(key: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    imp::cipher(imp::Cipher::Rc4, key, None, data, true)
}

/// AES-CBC de blocos inteiros, sem enchimento.
pub fn aes_cbc(key: &[u8], iv: &[u8; 16], data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
    if data.len() % 16 != 0 {
        return None;
    }
    imp::cipher(imp::Cipher::AesCbc, key, Some(*iv), data, encrypt)
}

/// Letra de um código (1 ou 2 bytes) da página de código `codepage`.
pub fn codepage_char(codepage: u32, bytes: &[u8]) -> Option<char> {
    imp::codepage_char(codepage, bytes)
}

#[cfg(windows)]
mod imp {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Globalization::{MultiByteToWideChar, MB_ERR_INVALID_CHARS};
    use windows_sys::Win32::Security::Cryptography::{
        BCryptDecrypt, BCryptDestroyKey, BCryptEncrypt, BCryptGenerateSymmetricKey, BCryptHash,
        BCRYPT_AES_CBC_ALG_HANDLE, BCRYPT_KEY_HANDLE, BCRYPT_MD5_ALG_HANDLE, BCRYPT_RC4_ALG_HANDLE,
        BCRYPT_SHA256_ALG_HANDLE, BCRYPT_SHA384_ALG_HANDLE, BCRYPT_SHA512_ALG_HANDLE,
    };

    pub enum Hash {
        Md5,
        Sha256,
        Sha384,
        Sha512,
    }

    pub enum Cipher {
        Rc4,
        AesCbc,
    }

    pub fn hash(h: Hash, data: &[u8]) -> Option<Vec<u8>> {
        let (alg, len) = match h {
            Hash::Md5 => (BCRYPT_MD5_ALG_HANDLE, 16),
            Hash::Sha256 => (BCRYPT_SHA256_ALG_HANDLE, 32),
            Hash::Sha384 => (BCRYPT_SHA384_ALG_HANDLE, 48),
            Hash::Sha512 => (BCRYPT_SHA512_ALG_HANDLE, 64),
        };
        let n = u32::try_from(data.len()).ok()?;
        let mut out = vec![0u8; len];
        // SAFETY: `alg` é uma pseudo-alça da CNG; entrada e saída são buffers
        // vivos com os tamanhos informados; sem segredo (HMAC).
        let st = unsafe {
            BCryptHash(
                alg,
                null(),
                0,
                data.as_ptr(),
                n,
                out.as_mut_ptr(),
                len as u32,
            )
        };
        (st >= 0).then_some(out)
    }

    pub fn cipher(
        c: Cipher,
        key: &[u8],
        mut iv: Option<[u8; 16]>,
        data: &[u8],
        encrypt: bool,
    ) -> Option<Vec<u8>> {
        if data.is_empty() {
            return Some(Vec::new());
        }
        let alg = match c {
            Cipher::Rc4 => BCRYPT_RC4_ALG_HANDLE,
            Cipher::AesCbc => BCRYPT_AES_CBC_ALG_HANDLE,
        };
        let n = u32::try_from(data.len()).ok()?;
        let mut h: BCRYPT_KEY_HANDLE = null_mut();
        // SAFETY: pseudo-alça da CNG; a chave vive durante a chamada; `h`
        // recebe a alça nova.
        let st = unsafe {
            BCryptGenerateSymmetricKey(
                alg,
                &mut h,
                null_mut(),
                0,
                key.as_ptr(),
                key.len() as u32,
                0,
            )
        };
        if st < 0 || h.is_null() {
            return None;
        }
        let mut out = vec![0u8; data.len()];
        let mut done = 0u32;
        let (ivp, ivn) = iv
            .as_mut()
            .map_or((null_mut(), 0), |v| (v.as_mut_ptr(), 16));
        let f = if encrypt {
            BCryptEncrypt
        } else {
            BCryptDecrypt
        };
        // SAFETY: buffers distintos de `n` bytes e IV de 16 bytes (ou nenhum),
        // vivos durante a chamada; sem enchimento. A alça é solta uma vez.
        let st = unsafe {
            let st = f(
                h,
                data.as_ptr(),
                n,
                null(),
                ivp,
                ivn,
                out.as_mut_ptr(),
                n,
                &mut done,
                0,
            );
            BCryptDestroyKey(h);
            st
        };
        (st >= 0 && done == n).then_some(out)
    }

    pub fn codepage_char(codepage: u32, bytes: &[u8]) -> Option<char> {
        let mut w = [0u16; 2];
        // SAFETY: entrada e saída são buffers vivos com os tamanhos dados.
        let n = unsafe {
            MultiByteToWideChar(
                codepage,
                MB_ERR_INVALID_CHARS,
                bytes.as_ptr(),
                bytes.len() as i32,
                w.as_mut_ptr(),
                2,
            )
        };
        let mut it = char::decode_utf16(w[..n.max(0) as usize].iter().copied());
        let c = it.next()?.ok()?;
        it.next().is_none().then_some(c)
    }
}

#[cfg(not(windows))]
mod imp {
    pub enum Hash {
        Md5,
        Sha256,
        Sha384,
        Sha512,
    }

    pub enum Cipher {
        Rc4,
        AesCbc,
    }

    pub fn hash(_: Hash, _: &[u8]) -> Option<Vec<u8>> {
        None
    }

    pub fn cipher(_: Cipher, _: &[u8], _: Option<[u8; 16]>, _: &[u8], _: bool) -> Option<Vec<u8>> {
        None
    }

    pub fn codepage_char(_: u32, _: &[u8]) -> Option<char> {
        None
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn known_vectors() {
        assert_eq!(
            hex(&md5(b"abc").unwrap()),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert!(hex(&sha2(256, b"abc").unwrap()).starts_with("ba7816bf8f01cfea"));
        assert_eq!(sha2(384, b"").unwrap().len(), 48);
        assert_eq!(sha2(512, b"").unwrap().len(), 64);
        assert_eq!(sha2(1, b""), None);
        assert_eq!(
            hex(&rc4(b"Key", b"Plaintext").unwrap()),
            "bbf316e8d940af0ad3"
        );
        // Chave de 40 bits, a dos arquivos mais antigos.
        assert!(rc4(&[1, 2, 3, 4, 5], b"x").is_some());
        for n in [16, 32] {
            let key = vec![7u8; n];
            let c = aes_cbc(&key, &[3; 16], &[9; 48], true).unwrap();
            assert_ne!(c, [9; 48]);
            assert_eq!(aes_cbc(&key, &[3; 16], &c, false).unwrap(), [9; 48]);
        }
        assert_eq!(aes_cbc(&[0; 16], &[0; 16], &[0; 15], false), None);
    }

    #[test]
    fn old_codepages() {
        assert_eq!(codepage_char(932, &[0x82, 0xa0]), Some('あ'));
        assert_eq!(codepage_char(20932, &[0xa4, 0xa4]), Some('い'));
        assert_eq!(codepage_char(932, &[0x41]), Some('A'));
        assert_eq!(codepage_char(932, &[0x82]), None);
    }
}
