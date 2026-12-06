//! Codificação binária mínima: inteiros little-endian, `f32` finito,
//! textos UTF-8 e blocos de bytes com tamanho prefixado, sempre com teto.
//!
//! A decodificação trata a entrada como hostil: todo tamanho é conferido
//! contra o teto do campo e contra o que resta da mensagem antes de alocar,
//! enumerações desconhecidas são erro e sobra de bytes no fim também.

use std::fmt;

/// Erro de decodificação: a mensagem é inválida (o par que a mandou deve ser
/// tratado como comprometido).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError(pub &'static str);

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "mensagem IPC inválida: {}", self.0)
    }
}

impl std::error::Error for DecodeError {}

pub type Result<T> = std::result::Result<T, DecodeError>;

/// Montador de uma mensagem: prefixo de tamanho (u32) + etiqueta + campos.
pub struct Enc {
    buf: Vec<u8>,
}

impl Enc {
    pub fn new(tag: u8) -> Enc {
        let mut buf = Vec::with_capacity(64);
        buf.extend_from_slice(&[0, 0, 0, 0]);
        buf.push(tag);
        Enc { buf }
    }

    /// Mensagem pronta para a escrita: o prefixo recebe o tamanho do corpo.
    pub fn finish(mut self) -> Vec<u8> {
        let n = (self.buf.len() - 4) as u32;
        self.buf[..4].copy_from_slice(&n.to_le_bytes());
        self.buf
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn bool(&mut self, v: bool) {
        self.buf.push(v as u8);
    }

    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn f32(&mut self, v: f32) {
        // Valores não finitos não passam na decodificação: vão como zero.
        let v = if v.is_finite() { v } else { 0.0 };
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).unwrap_or(u32::MAX));
    }

    pub fn bytes(&mut self, b: &[u8]) {
        self.len(b.len());
        self.buf.extend_from_slice(b);
    }

    pub fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    pub fn opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(s) => {
                self.u8(1);
                self.str(s);
            }
            None => self.u8(0),
        }
    }

    /// Pixels (`0x00RRGGBB`) em sequência, sem prefixo de tamanho.
    pub fn pixels_raw(&mut self, px: &[u32]) {
        self.buf.reserve(px.len() * 4);
        for p in px {
            self.buf.extend_from_slice(&p.to_le_bytes());
        }
    }
}

/// Leitor de uma mensagem já recebida inteira.
pub struct Dec<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Dec<'a> {
    pub fn new(b: &'a [u8]) -> Dec<'a> {
        Dec { b, at: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.b.len() - self.at
    }

    /// Toda a mensagem tem de ter sido lida.
    pub fn end(&self) -> Result<()> {
        if self.at == self.b.len() {
            Ok(())
        } else {
            Err(DecodeError("bytes sobrando no fim"))
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.remaining() {
            return Err(DecodeError("mensagem truncada"));
        }
        let s = &self.b[self.at..self.at + n];
        self.at += n;
        Ok(s)
    }

    fn arr<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn bool(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError("booleano inválido")),
        }
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.arr()?))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.arr()?))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.arr()?))
    }

    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.arr()?))
    }

    pub fn f32(&mut self) -> Result<f32> {
        let v = f32::from_le_bytes(self.arr()?);
        if v.is_finite() {
            Ok(v)
        } else {
            Err(DecodeError("número não finito"))
        }
    }

    /// `f32` finito dentro de `[lo, hi]`.
    pub fn f32_in(&mut self, lo: f32, hi: f32) -> Result<f32> {
        let v = self.f32()?;
        if (lo..=hi).contains(&v) {
            Ok(v)
        } else {
            Err(DecodeError("número fora da faixa"))
        }
    }

    /// Quantidade de elementos de uma lista: até `max` e cabendo no resto
    /// da mensagem (`min_size` bytes por elemento, no mínimo 1).
    pub fn count(&mut self, max: usize, min_size: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(DecodeError("lista longa demais"));
        }
        if n.saturating_mul(min_size.max(1)) > self.remaining() {
            return Err(DecodeError("lista maior que a mensagem"));
        }
        Ok(n)
    }

    pub fn bytes(&mut self, max: usize) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(DecodeError("bloco de bytes longo demais"));
        }
        self.take(n)
    }

    pub fn str(&mut self, max: usize) -> Result<String> {
        let b = self.bytes(max)?;
        std::str::from_utf8(b)
            .map(str::to_owned)
            .map_err(|_| DecodeError("texto não é UTF-8"))
    }

    pub fn opt_str(&mut self, max: usize) -> Result<Option<String>> {
        Ok(if self.bool()? {
            Some(self.str(max)?)
        } else {
            None
        })
    }

    /// `n` pixels sem prefixo (o tamanho vem de campos já validados).
    pub fn pixels_raw(&mut self, n: usize) -> Result<Vec<u32>> {
        let bytes = self.take(n.checked_mul(4).ok_or(DecodeError("pixels demais"))?)?;
        Ok(bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_round_trip() {
        let mut e = Enc::new(7);
        e.u8(1);
        e.bool(true);
        e.u16(0xBEEF);
        e.u32(0xDEAD_BEEF);
        e.u64(u64::MAX - 3);
        e.i32(-42);
        e.f32(1.5);
        e.str("olá");
        e.opt_str(None);
        e.opt_str(Some("x"));
        e.bytes(&[1, 2, 3]);
        let msg = e.finish();
        let n = u32::from_le_bytes([msg[0], msg[1], msg[2], msg[3]]) as usize;
        assert_eq!(n, msg.len() - 4);
        let mut d = Dec::new(&msg[4..]);
        assert_eq!(d.u8().unwrap(), 7);
        assert_eq!(d.u8().unwrap(), 1);
        assert!(d.bool().unwrap());
        assert_eq!(d.u16().unwrap(), 0xBEEF);
        assert_eq!(d.u32().unwrap(), 0xDEAD_BEEF);
        assert_eq!(d.u64().unwrap(), u64::MAX - 3);
        assert_eq!(d.i32().unwrap(), -42);
        assert_eq!(d.f32().unwrap(), 1.5);
        assert_eq!(d.str(10).unwrap(), "olá");
        assert_eq!(d.opt_str(10).unwrap(), None);
        assert_eq!(d.opt_str(10).unwrap().as_deref(), Some("x"));
        assert_eq!(d.bytes(3).unwrap(), &[1, 2, 3]);
        d.end().unwrap();
    }

    #[test]
    fn limits_are_enforced() {
        let mut e = Enc::new(0);
        e.str("abcdef");
        let msg = e.finish();
        let mut d = Dec::new(&msg[5..]);
        assert!(d.str(5).is_err(), "teto do campo");
        // Tamanho maior que a mensagem não aloca nem lê fora.
        let mut d = Dec::new(&[0xFF, 0xFF, 0xFF, 0x7F, 1, 2]);
        assert!(d.bytes(usize::MAX).is_err());
        let mut d = Dec::new(&[0xFF, 0xFF, 0xFF, 0x00]);
        assert!(d.count(usize::MAX, 4).is_err());
        // Booleano só 0 ou 1; NaN não passa.
        assert!(Dec::new(&[2]).bool().is_err());
        assert!(Dec::new(&f32::NAN.to_le_bytes()).f32().is_err());
        assert!(Dec::new(&2.0f32.to_le_bytes()).f32_in(0.0, 1.0).is_err());
        // UTF-8 inválido.
        assert!(Dec::new(&[1, 0, 0, 0, 0xFF]).str(10).is_err());
    }
}
