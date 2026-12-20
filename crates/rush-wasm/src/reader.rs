//! Leitor de bytes do binário: LEB128 com os limites da especificação,
//! floats, nomes UTF-8 e vetores.

use crate::Error;

pub(crate) struct Reader<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) pos: usize,
    /// Deslocamento de `data` no arquivo (para mensagens de erro).
    pub(crate) base: usize,
}

pub(crate) type R<T> = Result<T, Error>;

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8], base: usize) -> Reader<'a> {
        Reader { data, pos: 0, base }
    }

    pub(crate) fn err<T>(&self, msg: &str) -> R<T> {
        Err(Error::malformed(format!(
            "{msg} (byte {:#x})",
            self.base + self.pos
        )))
    }

    #[inline]
    pub(crate) fn eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub(crate) fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    #[inline]
    pub(crate) fn byte(&mut self) -> R<u8> {
        match self.data.get(self.pos) {
            Some(&b) => {
                self.pos += 1;
                Ok(b)
            }
            None => self.err("unexpected end"),
        }
    }

    pub(crate) fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    pub(crate) fn bytes(&mut self, n: usize) -> R<&'a [u8]> {
        if n > self.remaining() {
            return self.err("unexpected end of section or function");
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    /// Inteiro sem sinal de `bits` bits em LEB128: no máximo
    /// `ceil(bits/7)` bytes, e os bits que sobram no último byte têm de ser
    /// zero.
    fn uleb(&mut self, bits: u32) -> R<u64> {
        let mut result: u64 = 0;
        let mut shift = 0u32;
        loop {
            let b = match self.byte() {
                Ok(b) => b,
                Err(_) => return self.err("unexpected end"),
            };
            if shift + 7 >= bits && shift < 64 {
                // Último byte permitido.
                let used = bits - shift;
                if b & 0x80 != 0 {
                    return self.err("integer representation too long");
                }
                if used < 7 && (b as u32) >> used != 0 {
                    return self.err("integer too large");
                }
                result |= (b as u64) << shift;
                return Ok(result);
            }
            result |= ((b & 0x7F) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
    }

    /// Inteiro com sinal de `bits` bits em LEB128 (os bits que sobram no
    /// último byte têm de repetir o sinal).
    fn sleb(&mut self, bits: u32) -> R<i64> {
        let mut result: i64 = 0;
        let mut shift = 0u32;
        loop {
            let b = match self.byte() {
                Ok(b) => b,
                Err(_) => return self.err("unexpected end"),
            };
            if shift + 7 >= bits {
                if b & 0x80 != 0 {
                    return self.err("integer representation too long");
                }
                // Bits úteis neste byte (1..=7); os de cima repetem o sinal.
                let used = bits - shift;
                let top = (b & 0x7F) >> (used - 1);
                if top != 0 && top != (0x7F >> (used - 1)) {
                    return self.err("integer too large");
                }
                result |= ((b & 0x7F) as i64) << shift;
                if bits < 64 {
                    result = (result << (64 - bits)) >> (64 - bits);
                }
                return Ok(result);
            }
            result |= ((b & 0x7F) as i64) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                if shift < 64 {
                    result = (result << (64 - shift)) >> (64 - shift);
                }
                return Ok(result);
            }
        }
    }

    pub(crate) fn u32(&mut self) -> R<u32> {
        self.uleb(32).map(|v| v as u32)
    }

    pub(crate) fn u64(&mut self) -> R<u64> {
        self.uleb(64)
    }

    pub(crate) fn s32(&mut self) -> R<i32> {
        self.sleb(32).map(|v| v as i32)
    }

    pub(crate) fn s33(&mut self) -> R<i64> {
        self.sleb(33)
    }

    pub(crate) fn s64(&mut self) -> R<i64> {
        self.sleb(64)
    }

    pub(crate) fn f32(&mut self) -> R<u32> {
        let b = self.bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub(crate) fn f64(&mut self) -> R<u64> {
        let b = self.bytes(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    pub(crate) fn name(&mut self) -> R<String> {
        let n = self.u32()? as usize;
        let b = self.bytes(n)?;
        match std::str::from_utf8(b) {
            Ok(s) => Ok(s.to_string()),
            Err(_) => self.err("malformed UTF-8 encoding"),
        }
    }

    /// Tamanho de vetor, recusando contagens que não cabem no que resta
    /// (cada elemento tem ao menos um byte).
    pub(crate) fn count(&mut self) -> R<u32> {
        let n = self.u32()?;
        if n as usize > self.remaining() {
            return self.err("unexpected end of section or function");
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leb_limites() {
        assert_eq!(Reader::new(&[0xE5, 0x8E, 0x26], 0).u32().unwrap(), 624485);
        assert!(Reader::new(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x00], 0)
            .u32()
            .is_err());
        assert!(Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0x1F], 0)
            .u32()
            .is_err());
        assert_eq!(
            Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F], 0)
                .u32()
                .unwrap(),
            u32::MAX
        );
        assert_eq!(Reader::new(&[0x7F], 0).s32().unwrap(), -1);
        assert_eq!(Reader::new(&[0xC0, 0xBB, 0x78], 0).s32().unwrap(), -123456);
        assert_eq!(
            Reader::new(&[0x80, 0x80, 0x80, 0x80, 0x78], 0)
                .s32()
                .unwrap(),
            i32::MIN
        );
        // Bits de sobra que não repetem o sinal.
        assert!(Reader::new(&[0x80, 0x80, 0x80, 0x80, 0x70], 0)
            .s32()
            .is_err());
        assert!(Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F], 0)
            .s32()
            .is_err());
        assert_eq!(
            Reader::new(&[0xFF, 0xFF, 0xFF, 0xFF, 0x07], 0)
                .s32()
                .unwrap(),
            i32::MAX
        );
        let m = [0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x7F];
        assert_eq!(Reader::new(&m, 0).s64().unwrap(), i64::MIN);
        let m = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
        assert_eq!(Reader::new(&m, 0).s64().unwrap(), i64::MAX);
        let m = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01];
        assert_eq!(Reader::new(&m, 0).u64().unwrap(), u64::MAX);
        assert!(Reader::new(
            &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x02],
            0
        )
        .u64()
        .is_err());
    }
}
