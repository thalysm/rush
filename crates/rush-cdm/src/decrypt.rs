//! Decifragem de amostras do Common Encryption (ISO/IEC 23001-7) com o AES
//! da CNG ([`crate::aes`]).
//!
//! - `cenc`: AES-128-CTR. Os bytes protegidos de todas as subamostras
//!   formam um fluxo só (o contador continua de uma subamostra para a
//!   outra, inclusive no meio de um bloco). IV de 8 bytes = os 64 bits
//!   altos do contador.
//! - `cbcs`: AES-128-CBC com padrão (`crypt` blocos cifrados, `skip` em
//!   claro; 0:0 = todos), o IV volta ao início em cada subamostra e a
//!   corrente segue entre os blocos cifrados dela. O resto de menos de 16
//!   bytes de cada faixa protegida fica em claro.
//!
//! `cens` e `cbc1` são lidos pelo demuxer, mas não decifrados (o Chrome
//! também não os toca; a EME só tem nomes para `cenc` e `cbcs`).

use rush_media::cenc::{SampleEncryption, Scheme};

use crate::aes::{Key, BLOCK};
use crate::DecryptError;

/// Faixas `(início, tamanho)` protegidas da amostra, validadas.
fn protected_ranges(e: &SampleEncryption, len: usize) -> Result<Vec<(usize, usize)>, DecryptError> {
    if e.subsamples.is_empty() {
        return Ok(vec![(0, len)]);
    }
    let mut out = Vec::with_capacity(e.subsamples.len());
    let mut pos = 0usize;
    for s in &e.subsamples {
        let start = pos
            .checked_add(s.clear as usize)
            .ok_or(DecryptError::Malformed)?;
        let end = start
            .checked_add(s.protected as usize)
            .ok_or(DecryptError::Malformed)?;
        if end > len {
            return Err(DecryptError::Malformed);
        }
        out.push((start, s.protected as usize));
        pos = end;
    }
    // A soma das subamostras tem de ser a amostra inteira.
    if pos != len {
        return Err(DecryptError::Malformed);
    }
    Ok(out)
}

fn iv16(iv: &[u8]) -> Result<[u8; 16], DecryptError> {
    let mut b = [0u8; 16];
    match iv.len() {
        8 | 16 => {
            b[..iv.len()].copy_from_slice(iv);
            Ok(b)
        }
        _ => Err(DecryptError::Malformed),
    }
}

/// Decifra `data` (no lugar) com a chave da amostra.
pub fn decrypt_sample(
    key: &Key,
    e: &SampleEncryption,
    data: &mut [u8],
) -> Result<(), DecryptError> {
    apply(key, e, data, false)
}

/// O inverso de [`decrypt_sample`]: cifra `data` no lugar (testes e o
/// empacotador de teste). Mesmas regras de faixas, padrão e IV.
pub fn encrypt_sample(
    key: &Key,
    e: &SampleEncryption,
    data: &mut [u8],
) -> Result<(), DecryptError> {
    apply(key, e, data, true)
}

fn apply(
    key: &Key,
    e: &SampleEncryption,
    data: &mut [u8],
    encrypt: bool,
) -> Result<(), DecryptError> {
    let ranges = protected_ranges(e, data.len())?;
    let iv = iv16(&e.iv)?;
    match e.scheme {
        // CTR: cifrar e decifrar são a mesma operação. Junta os bytes
        // protegidos, passa de uma vez e devolve.
        Scheme::Cenc => {
            let total: usize = ranges.iter().map(|r| r.1).sum();
            let mut buf = Vec::with_capacity(total);
            for &(a, n) in &ranges {
                buf.extend_from_slice(&data[a..a + n]);
            }
            let mut counter = iv;
            if !key.ctr_xor(&mut counter, &mut buf) {
                return Err(DecryptError::Crypto);
            }
            let mut p = 0;
            for &(a, n) in &ranges {
                data[a..a + n].copy_from_slice(&buf[p..p + n]);
                p += n;
            }
            Ok(())
        }
        Scheme::Cbcs => {
            let (crypt, skip) = if e.pattern.is_none() {
                (usize::MAX, 0)
            } else {
                (usize::from(e.pattern.crypt), usize::from(e.pattern.skip))
            };
            for &(a, n) in &ranges {
                let mut chain = iv;
                let mut pos = a;
                let end = a + n;
                while end - pos >= BLOCK {
                    let whole = (end - pos) / BLOCK * BLOCK;
                    let c = whole.min(crypt.saturating_mul(BLOCK));
                    if c == 0 {
                        // Padrão 0:N (nenhum bloco cifrado): nada a fazer.
                        break;
                    }
                    let block = &mut data[pos..pos + c];
                    let ok = if encrypt {
                        key.cbc_encrypt(&mut chain, block)
                    } else {
                        key.cbc_decrypt(&mut chain, block)
                    };
                    if !ok {
                        return Err(DecryptError::Crypto);
                    }
                    pos += c;
                    pos += (skip * BLOCK).min(end - pos);
                }
            }
            Ok(())
        }
        Scheme::Cens | Scheme::Cbc1 => Err(DecryptError::Unsupported),
    }
}
