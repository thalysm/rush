//! O que o cofre de senhas precisa do sistema. Nada de criptografia própria
//! (ADR 0002): a chave é embrulhada pela DPAPI do usuário, o conteúdo é
//! cifrado com AES-256-GCM pela CNG e os números aleatórios são da CNG.
//!
//! Fora do Windows não há adaptador: tudo devolve erro ([`available`] é
//! `false`) e o cofre fica desligado, sem gravar nada em claro.

/// Tamanho da chave do AES-256.
pub const KEY: usize = 32;
/// Tamanho do nonce do GCM.
pub const NONCE: usize = 12;
/// Tamanho da marca de autenticação do GCM.
pub const TAG: usize = 16;

/// Há como proteger segredos neste sistema.
pub fn available() -> bool {
    cfg!(windows)
}

/// Enche `out` com bytes aleatórios do gerador do sistema.
pub fn random(out: &mut [u8]) -> Result<(), String> {
    imp::random(out)
}

/// Embrulha `data` com a DPAPI: só abre para o mesmo usuário do Windows.
/// `context` amarra o embrulho a um uso (precisa ser o mesmo para abrir).
pub fn protect(data: &[u8], context: &[u8]) -> Result<Vec<u8>, String> {
    imp::protect(data, context)
}

/// Desfaz [`protect`].
pub fn unprotect(data: &[u8], context: &[u8]) -> Result<Vec<u8>, String> {
    imp::unprotect(data, context)
}

/// Cifra `data` com AES-256-GCM. `aad` vai autenticado e em claro. Devolve o
/// texto cifrado e a marca. O par (`key`, `nonce`) nunca pode se repetir.
pub fn seal(
    key: &[u8; KEY],
    nonce: &[u8; NONCE],
    aad: &[u8],
    data: &[u8],
) -> Result<(Vec<u8>, [u8; TAG]), String> {
    imp::seal(key, nonce, aad, data)
}

/// Decifra e confere a marca; erro se qualquer bit (inclusive do `aad`)
/// mudou.
pub fn open(
    key: &[u8; KEY],
    nonce: &[u8; NONCE],
    aad: &[u8],
    data: &[u8],
    tag: &[u8; TAG],
) -> Result<Vec<u8>, String> {
    imp::open(key, nonce, aad, data, tag)
}

/// Zera `bytes` sem que o compilador possa descartar a escrita.
pub fn wipe(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: `b` é uma referência exclusiva e válida.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Põe uma senha na área de transferência, marcada para não entrar no
/// histórico (Win+V), na nuvem nem nos programas que a vigiam.
pub fn clipboard_set(text: &str) -> Result<(), String> {
    imp::clipboard_set(text)
}

/// Esvazia a área de transferência se ela ainda tem `text`.
pub fn clipboard_clear_if(text: &str) -> bool {
    imp::clipboard_clear_if(text)
}

/// O que está na área de transferência leva as marcas de senha.
pub fn clipboard_is_marked() -> bool {
    imp::clipboard_is_marked()
}

/// Resultado do pedido de identidade.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// É a pessoa dona da sessão do Windows.
    Verified,
    /// Desistiu ou errou a credencial.
    Refused,
    /// O sistema não tem como perguntar.
    Unavailable(String),
}

/// Pede à pessoa que confirme que é ela: Windows Hello (PIN, digital,
/// rosto) ou, sem ele, a senha do Windows. Bloqueia até a resposta; não
/// chamar da thread da janela. `hwnd` é a janela dona do pedido.
pub fn verify_user(hwnd: isize, message: &str) -> Verdict {
    imp::verify_user(hwnd, message)
}

#[cfg(windows)]
mod imp {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        BCryptDecrypt, BCryptDestroyKey, BCryptEncrypt, BCryptGenRandom,
        BCryptGenerateSymmetricKey, CryptProtectData, CryptUnprotectData,
        BCRYPT_AES_GCM_ALG_HANDLE, BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO, BCRYPT_KEY_HANDLE,
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    use super::{Verdict, KEY, NONCE, TAG};

    pub fn random(out: &mut [u8]) -> Result<(), String> {
        let n = u32::try_from(out.len()).map_err(|_| "pedido grande demais")?;
        // SAFETY: `out` tem `n` bytes graváveis durante a chamada.
        let st = unsafe {
            BCryptGenRandom(
                null_mut(),
                out.as_mut_ptr(),
                n,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        (st >= 0)
            .then_some(())
            .ok_or_else(|| format!("BCryptGenRandom: {st:#x}"))
    }

    fn blob(b: &[u8]) -> Result<CRYPT_INTEGER_BLOB, String> {
        Ok(CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(b.len()).map_err(|_| "dados grandes demais")?,
            pbData: b.as_ptr() as *mut u8,
        })
    }

    /// Copia e libera a saída da DPAPI, zerando o original.
    ///
    /// # Safety
    /// `out` tem de ter sido preenchido por uma chamada bem-sucedida.
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let s = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let v = s.to_vec();
        super::wipe(s);
        LocalFree(out.pbData as _);
        v
    }

    pub fn protect(data: &[u8], context: &[u8]) -> Result<Vec<u8>, String> {
        let (d, c) = (blob(data)?, blob(context)?);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        // SAFETY: as entradas vivem durante a chamada e só são lidas; `out`
        // recebe um bloco do sistema, liberado em `take`.
        unsafe {
            if CryptProtectData(
                &d,
                null(),
                &c,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            ) == 0
            {
                return Err(format!("DPAPI: {}", std::io::Error::last_os_error()));
            }
            Ok(take(out))
        }
    }

    pub fn unprotect(data: &[u8], context: &[u8]) -> Result<Vec<u8>, String> {
        let (d, c) = (blob(data)?, blob(context)?);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        // SAFETY: como em `protect`.
        unsafe {
            if CryptUnprotectData(
                &d,
                null_mut(),
                &c,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            ) == 0
            {
                return Err(format!("DPAPI: {}", std::io::Error::last_os_error()));
            }
            Ok(take(out))
        }
    }

    struct Key(BCRYPT_KEY_HANDLE);

    impl Key {
        fn new(key: &[u8; KEY]) -> Result<Key, String> {
            let mut h: BCRYPT_KEY_HANDLE = null_mut();
            // SAFETY: pseudo-alça da CNG e chave de 32 bytes viva durante a
            // chamada; `h` recebe a alça nova.
            let st = unsafe {
                BCryptGenerateSymmetricKey(
                    BCRYPT_AES_GCM_ALG_HANDLE,
                    &mut h,
                    null_mut(),
                    0,
                    key.as_ptr(),
                    KEY as u32,
                    0,
                )
            };
            if st < 0 || h.is_null() {
                return Err(format!("AES-GCM indisponível: {st:#x}"));
            }
            Ok(Key(h))
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: a alça foi criada em `new` e não é usada depois.
            unsafe { BCryptDestroyKey(self.0) };
        }
    }

    fn info(
        nonce: &[u8; NONCE],
        aad: &[u8],
        tag: *mut u8,
    ) -> Result<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO, String> {
        // SAFETY: estrutura C só de inteiros e ponteiros: zero é válido.
        let mut i: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO = unsafe { std::mem::zeroed() };
        i.cbSize = std::mem::size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32;
        i.dwInfoVersion = 1;
        i.pbNonce = nonce.as_ptr() as *mut u8;
        i.cbNonce = NONCE as u32;
        i.pbAuthData = aad.as_ptr() as *mut u8;
        i.cbAuthData = u32::try_from(aad.len()).map_err(|_| "cabeçalho grande demais")?;
        i.pbTag = tag;
        i.cbTag = TAG as u32;
        Ok(i)
    }

    pub fn seal(
        key: &[u8; KEY],
        nonce: &[u8; NONCE],
        aad: &[u8],
        data: &[u8],
    ) -> Result<(Vec<u8>, [u8; TAG]), String> {
        let k = Key::new(key)?;
        let n = u32::try_from(data.len()).map_err(|_| "dados grandes demais")?;
        let mut tag = [0u8; TAG];
        let i = info(nonce, aad, tag.as_mut_ptr())?;
        let mut out = vec![0u8; data.len()];
        let mut done = 0u32;
        // SAFETY: entrada, saída, nonce, AAD e marca são buffers distintos
        // dos tamanhos informados, vivos durante a chamada.
        let st = unsafe {
            BCryptEncrypt(
                k.0,
                data.as_ptr(),
                n,
                &i as *const _ as *const _,
                null_mut(),
                0,
                out.as_mut_ptr(),
                n,
                &mut done,
                0,
            )
        };
        if st < 0 || done != n {
            return Err(format!("AES-GCM (cifrar): {st:#x}"));
        }
        Ok((out, tag))
    }

    pub fn open(
        key: &[u8; KEY],
        nonce: &[u8; NONCE],
        aad: &[u8],
        data: &[u8],
        tag: &[u8; TAG],
    ) -> Result<Vec<u8>, String> {
        let k = Key::new(key)?;
        let n = u32::try_from(data.len()).map_err(|_| "dados grandes demais")?;
        let mut t = *tag;
        let i = info(nonce, aad, t.as_mut_ptr())?;
        let mut out = vec![0u8; data.len()];
        let mut done = 0u32;
        // SAFETY: como em `seal`; na decifragem a marca só é lida.
        let st = unsafe {
            BCryptDecrypt(
                k.0,
                data.as_ptr(),
                n,
                &i as *const _ as *const _,
                null_mut(),
                0,
                out.as_mut_ptr(),
                n,
                &mut done,
                0,
            )
        };
        if st < 0 || done != n {
            super::wipe(&mut out);
            return Err("o conteúdo não confere com a marca de autenticação".into());
        }
        Ok(out)
    }

    pub fn clipboard_set(text: &str) -> Result<(), String> {
        crate::win::clipboard_set_secret(text).map_err(|e| e.to_string())
    }

    pub fn clipboard_clear_if(text: &str) -> bool {
        crate::win::clipboard_clear_if(text)
    }

    pub fn clipboard_is_marked() -> bool {
        crate::win::clipboard_is_marked_secret()
    }

    pub fn verify_user(hwnd: isize, message: &str) -> Verdict {
        crate::win::verify::verify_user(hwnd, message)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{Verdict, KEY, NONCE, TAG};

    const NO: &str = "o cofre de senhas só existe no Windows por enquanto";

    pub fn random(out: &mut [u8]) -> Result<(), String> {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(out))
            .map_err(|e| e.to_string())
    }

    pub fn protect(_: &[u8], _: &[u8]) -> Result<Vec<u8>, String> {
        Err(NO.into())
    }

    pub fn unprotect(_: &[u8], _: &[u8]) -> Result<Vec<u8>, String> {
        Err(NO.into())
    }

    pub fn seal(
        _: &[u8; KEY],
        _: &[u8; NONCE],
        _: &[u8],
        _: &[u8],
    ) -> Result<(Vec<u8>, [u8; TAG]), String> {
        Err(NO.into())
    }

    pub fn open(
        _: &[u8; KEY],
        _: &[u8; NONCE],
        _: &[u8],
        _: &[u8],
        _: &[u8; TAG],
    ) -> Result<Vec<u8>, String> {
        Err(NO.into())
    }

    pub fn clipboard_set(_: &str) -> Result<(), String> {
        Err(NO.into())
    }

    pub fn clipboard_clear_if(_: &str) -> bool {
        false
    }

    pub fn clipboard_is_marked() -> bool {
        false
    }

    pub fn verify_user(_: isize, _: &str) -> Verdict {
        Verdict::Unavailable(NO.into())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_is_bound_to_context() {
        let w = protect(b"chave", b"uso A").unwrap();
        assert!(!w.windows(5).any(|x| x == b"chave"));
        assert_eq!(unprotect(&w, b"uso A").unwrap(), b"chave");
        assert!(unprotect(&w, b"uso B").is_err());
        let mut bad = w.clone();
        let n = bad.len() / 2;
        bad[n] ^= 1;
        assert!(unprotect(&bad, b"uso A").is_err());
    }

    /// Caso 14 do documento do GCM (NIST/McGrew): AES-256, um bloco de zeros.
    #[test]
    fn gcm_known_answer() {
        let (c, t) = seal(&[0; 32], &[0; 12], b"", &[0; 16]).unwrap();
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(&c), "cea7403d4d606b6e074ec5d3baf39d18");
        assert_eq!(hex(&t), "d0d1c8a799996bf0265b98b5d48ab919");
    }

    #[test]
    fn gcm_rejects_any_change() {
        let mut key = [0u8; KEY];
        let mut nonce = [0u8; NONCE];
        random(&mut key).unwrap();
        random(&mut nonce).unwrap();
        let (c, t) = seal(&key, &nonce, b"cab", b"segredo").unwrap();
        assert_eq!(open(&key, &nonce, b"cab", &c, &t).unwrap(), b"segredo");
        assert!(open(&key, &nonce, b"caB", &c, &t).is_err());
        let mut c2 = c.clone();
        c2[0] ^= 1;
        assert!(open(&key, &nonce, b"cab", &c2, &t).is_err());
        let mut t2 = t;
        t2[15] ^= 1;
        assert!(open(&key, &nonce, b"cab", &c, &t2).is_err());
        // Vazio também é autenticado.
        let (c, t) = seal(&key, &nonce, b"", b"").unwrap();
        assert!(open(&key, &nonce, b"", &c, &t).unwrap().is_empty());
    }
}
