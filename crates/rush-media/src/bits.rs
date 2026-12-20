//! Leitura de bytes big-endian, de bits e de caixas ISO BMFF. Nada aqui
//! entra em pânico: toda leitura fora dos limites vira `MediaError`.

use crate::{fail, Res};

/// Cursor sobre uma fatia de bytes (big-endian).
pub(crate) struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }

    pub fn left(&self) -> usize {
        self.b.len() - self.p
    }

    pub fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        if n > self.left() {
            return fail("caixa truncada");
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }

    pub fn skip(&mut self, n: usize) -> Res<()> {
        self.take(n).map(|_| ())
    }

    pub fn rest(&mut self) -> &'a [u8] {
        let s = &self.b[self.p..];
        self.p = self.b.len();
        s
    }

    pub fn u8(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Res<u16> {
        let s = self.take(2)?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }

    pub fn u32(&mut self) -> Res<u32> {
        let s = self.take(4)?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    pub fn u64(&mut self) -> Res<u64> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_be_bytes(a))
    }

    /// Cabeçalho de FullBox: (versão, flags).
    pub fn full(&mut self) -> Res<(u8, u32)> {
        let v = self.u32()?;
        Ok(((v >> 24) as u8, v & 0x00ff_ffff))
    }

    /// Lê um campo de 32 ou 64 bits conforme a versão da caixa.
    pub fn uv(&mut self, version: u8) -> Res<u64> {
        if version == 1 {
            self.u64()
        } else {
            self.u32().map(u64::from)
        }
    }
}

/// Resultado da leitura de um cabeçalho de caixa.
pub(crate) enum Head {
    /// Faltam bytes para o cabeçalho.
    Need,
    /// Tipo, tamanho do cabeçalho e tamanho total (`None`: até o fim).
    Box {
        kind: [u8; 4],
        hdr: usize,
        size: Option<u64>,
    },
}

/// Lê o cabeçalho da caixa no começo de `b` (tamanho 1 = 64 bits, 0 = até o fim).
pub(crate) fn head(b: &[u8]) -> Res<Head> {
    if b.len() < 8 {
        return Ok(Head::Need);
    }
    let size32 = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let kind = [b[4], b[5], b[6], b[7]];
    match size32 {
        0 => Ok(Head::Box {
            kind,
            hdr: 8,
            size: None,
        }),
        1 => {
            if b.len() < 16 {
                return Ok(Head::Need);
            }
            let mut a = [0u8; 8];
            a.copy_from_slice(&b[8..16]);
            let size = u64::from_be_bytes(a);
            if size < 16 {
                return fail("tamanho de caixa de 64 bits inválido");
            }
            Ok(Head::Box {
                kind,
                hdr: 16,
                size: Some(size),
            })
        }
        n if n < 8 => fail("tamanho de caixa inválido"),
        n => Ok(Head::Box {
            kind,
            hdr: 8,
            size: Some(u64::from(n)),
        }),
    }
}

/// Itera as caixas filhas de uma carga. Sobra de menos de 8 bytes no fim
/// (preenchimento) é ignorada; caixa que passa do pai é erro.
pub(crate) struct Boxes<'a> {
    b: &'a [u8],
}

pub(crate) fn boxes(b: &[u8]) -> Boxes<'_> {
    Boxes { b }
}

impl<'a> Iterator for Boxes<'a> {
    type Item = Res<([u8; 4], &'a [u8])>;

    fn next(&mut self) -> Option<Self::Item> {
        let b = self.b;
        let r = match head(b) {
            Ok(Head::Need) => None,
            Err(e) => Some(Err(e)),
            Ok(Head::Box { kind, hdr, size }) => {
                let total = size.unwrap_or(b.len() as u64);
                if total > b.len() as u64 || (total as usize) < hdr {
                    Some(fail("caixa maior que a caixa-mãe"))
                } else {
                    let t = total as usize;
                    self.b = &b[t..];
                    return Some(Ok((kind, &b[hdr..t])));
                }
            }
        };
        self.b = &[];
        r
    }
}

/// Primeira caixa filha do tipo pedido.
pub(crate) fn child<'a>(b: &'a [u8], kind: &[u8; 4]) -> Res<Option<&'a [u8]>> {
    for c in boxes(b) {
        let (k, p) = c?;
        if &k == kind {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// Leitor de bits (MSB primeiro) para o AudioSpecificConfig.
pub(crate) struct BitRd<'a> {
    b: &'a [u8],
    bit: usize,
}

impl<'a> BitRd<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Self { b, bit: 0 }
    }

    pub fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.b.get(self.bit / 8)?;
            v = (v << 1) | u32::from((byte >> (7 - self.bit % 8)) & 1);
            self.bit += 1;
        }
        Some(v)
    }
}

/// Caixas filhas do tipo pedido, inteiras (com o cabeçalho): o `pssh` vai
/// assim, sem mudanças, para o evento `encrypted`.
pub(crate) fn raw_children(b: &[u8], kind: &[u8; 4]) -> Res<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let mut p = 0usize;
    while p < b.len() {
        let rest = &b[p..];
        let Head::Box { kind: k, hdr, size } = head(rest)? else {
            break;
        };
        let total = size.unwrap_or(rest.len() as u64);
        if total > rest.len() as u64 || (total as usize) < hdr {
            return fail("caixa maior que a caixa-mãe");
        }
        let t = total as usize;
        if &k == kind {
            out.push(rest[..t].to_vec());
        }
        p += t;
    }
    Ok(out)
}
