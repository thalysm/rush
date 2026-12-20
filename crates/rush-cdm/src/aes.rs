//! AES-128 pela CNG do Windows (BCrypt): o único lugar do Rush que cifra
//! ou decifra (ADR 0002: nada de criptografia própria).
//!
//! A CNG dá o AES em ECB e em CBC (as alças de algoritmo prontas
//! `BCRYPT_AES_ECB_ALG_HANDLE` e `BCRYPT_AES_CBC_ALG_HANDLE`, Windows 10 em
//! diante). O CTR do `cenc` é o AES-ECB da CNG aplicado aos blocos de
//! contador e somado (XOR) aos dados: a cifra de bloco continua sendo a do
//! sistema; o modo é só a sequência de contadores.
//!
//! Fora do Windows não há adaptador: [`Key::new`] devolve `None` e o Clear
//! Key não aparece como disponível.

/// Bloco do AES.
pub const BLOCK: usize = 16;

/// Chave AES-128 importada na CNG (uma alça para ECB e outra para CBC).
pub struct Key {
    imp: imp::Key,
}

impl Key {
    /// Importa a chave. `None` se a CNG não estiver disponível.
    pub fn new(key: &[u8; 16]) -> Option<Key> {
        imp::Key::new(key).map(|imp| Key { imp })
    }

    /// AES-ECB em blocos inteiros (`data.len()` múltiplo de 16).
    pub fn ecb_encrypt(&self, data: &mut [u8]) -> bool {
        data.len() % BLOCK == 0 && self.imp.ecb_encrypt(data)
    }

    /// AES-CBC: decifra blocos inteiros no lugar. `iv` sai com o último
    /// bloco cifrado (a corrente continua numa próxima chamada).
    pub fn cbc_decrypt(&self, iv: &mut [u8; 16], data: &mut [u8]) -> bool {
        data.len() % BLOCK == 0 && self.imp.cbc(iv, data, false)
    }

    /// AES-CBC: cifra blocos inteiros no lugar (testes e empacotador).
    pub fn cbc_encrypt(&self, iv: &mut [u8; 16], data: &mut [u8]) -> bool {
        data.len() % BLOCK == 0 && self.imp.cbc(iv, data, true)
    }

    /// AES-CTR (cifrar e decifrar são a mesma operação): soma ao `data` o
    /// fluxo de chave a partir do bloco de contador `counter` (128 bits,
    /// big-endian), que sai apontando para o próximo bloco. `data` pode
    /// ter qualquer tamanho; o resto do último bloco é descartado.
    pub fn ctr_xor(&self, counter: &mut [u8; 16], data: &mut [u8]) -> bool {
        // Fluxo em lotes de até 64 KiB: uma chamada à CNG por lote.
        const BATCH: usize = 4096;
        let mut ks = Vec::with_capacity(BATCH * BLOCK);
        for chunk in data.chunks_mut(BATCH * BLOCK) {
            let blocks = chunk.len().div_ceil(BLOCK);
            ks.clear();
            for _ in 0..blocks {
                ks.extend_from_slice(counter);
                increment(counter);
            }
            if !self.imp.ecb_encrypt(&mut ks) {
                return false;
            }
            for (d, k) in chunk.iter_mut().zip(&ks) {
                *d ^= k;
            }
        }
        true
    }
}

/// Soma 1 ao contador de 128 bits (big-endian).
pub fn increment(c: &mut [u8; 16]) {
    for b in c.iter_mut().rev() {
        *b = b.wrapping_add(1);
        if *b != 0 {
            break;
        }
    }
}

/// A CNG funciona aqui (o Clear Key pode ser anunciado).
pub fn available() -> bool {
    Key::new(&[0; 16]).is_some_and(|k| {
        let mut b = [0u8; 16];
        k.ecb_encrypt(&mut b)
    })
}

#[cfg(windows)]
mod imp {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Security::Cryptography::{
        BCryptDecrypt, BCryptDestroyKey, BCryptEncrypt, BCryptGenerateSymmetricKey,
        BCRYPT_AES_CBC_ALG_HANDLE, BCRYPT_AES_ECB_ALG_HANDLE, BCRYPT_KEY_HANDLE,
    };

    pub struct Key {
        ecb: BCRYPT_KEY_HANDLE,
        cbc: BCRYPT_KEY_HANDLE,
    }

    // SAFETY: as alças de chave da CNG não pertencem a uma thread; o Rush
    // só as usa por `&self` dentro do `Mutex` do CDM, nunca ao mesmo tempo.
    unsafe impl Send for Key {}

    fn import(
        alg: windows_sys::Win32::Security::Cryptography::BCRYPT_ALG_HANDLE,
        key: &[u8; 16],
    ) -> Option<BCRYPT_KEY_HANDLE> {
        let mut h: BCRYPT_KEY_HANDLE = null_mut();
        // SAFETY: a alça de algoritmo é uma pseudo-alça da CNG; a chave tem
        // 16 bytes válidos durante a chamada; `h` recebe a alça nova.
        let st =
            unsafe { BCryptGenerateSymmetricKey(alg, &mut h, null_mut(), 0, key.as_ptr(), 16, 0) };
        (st >= 0 && !h.is_null()).then_some(h)
    }

    impl Key {
        pub fn new(key: &[u8; 16]) -> Option<Key> {
            let ecb = import(BCRYPT_AES_ECB_ALG_HANDLE, key)?;
            let Some(cbc) = import(BCRYPT_AES_CBC_ALG_HANDLE, key) else {
                // SAFETY: `ecb` acabou de ser criada e não é usada depois.
                unsafe { BCryptDestroyKey(ecb) };
                return None;
            };
            Some(Key { ecb, cbc })
        }

        pub fn ecb_encrypt(&self, data: &mut [u8]) -> bool {
            if data.is_empty() {
                return true;
            }
            let Ok(n) = u32::try_from(data.len()) else {
                return false;
            };
            let input = data.to_vec();
            let mut out = 0u32;
            // SAFETY: entrada e saída são buffers distintos de `n` bytes,
            // vivos durante a chamada; sem IV nem preenchimento (ECB em
            // blocos inteiros).
            let st = unsafe {
                BCryptEncrypt(
                    self.ecb,
                    input.as_ptr(),
                    n,
                    null(),
                    null_mut(),
                    0,
                    data.as_mut_ptr(),
                    n,
                    &mut out,
                    0,
                )
            };
            st >= 0 && out == n
        }

        pub fn cbc(&self, iv: &mut [u8; 16], data: &mut [u8], encrypt: bool) -> bool {
            if data.is_empty() {
                return true;
            }
            let Ok(n) = u32::try_from(data.len()) else {
                return false;
            };
            let input = data.to_vec();
            let mut out = 0u32;
            // SAFETY: buffers distintos de `n` bytes e IV de 16 bytes, vivos
            // durante a chamada. A CNG grava no IV o último bloco cifrado
            // (encadeamento entre chamadas); sem preenchimento.
            let st = unsafe {
                let f = if encrypt {
                    BCryptEncrypt
                } else {
                    BCryptDecrypt
                };
                f(
                    self.cbc,
                    input.as_ptr(),
                    n,
                    null(),
                    iv.as_mut_ptr(),
                    16,
                    data.as_mut_ptr(),
                    n,
                    &mut out,
                    0,
                )
            };
            st >= 0 && out == n
        }
    }

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: alças criadas em `new`, destruídas uma vez.
            unsafe {
                BCryptDestroyKey(self.ecb);
                BCryptDestroyKey(self.cbc);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct Key;

    impl Key {
        pub fn new(_: &[u8; 16]) -> Option<Key> {
            None
        }

        pub fn ecb_encrypt(&self, _: &mut [u8]) -> bool {
            false
        }

        pub fn cbc(&self, _: &mut [u8; 16], _: &mut [u8], _: bool) -> bool {
            false
        }
    }
}
