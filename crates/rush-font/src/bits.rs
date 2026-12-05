//! Leitor de bits (LSB primeiro, como no DEFLATE e no Brotli) e códigos de
//! prefixo canônicos, compartilhados pelos dois descompressores.

use crate::Error;

/// Leitor de bits do menos para o mais significativo de cada byte.
pub(crate) struct Bits<'a> {
    data: &'a [u8],
    /// Próximo byte a carregar no acumulador.
    pos: usize,
    acc: u64,
    /// Bits válidos em `acc`.
    n: u32,
    /// Bytes fictícios (zeros) carregados depois do fim dos dados.
    past_end: u32,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            n: 0,
            past_end: 0,
        }
    }

    #[inline]
    fn refill(&mut self) {
        while self.n <= 56 {
            let b = match self.data.get(self.pos) {
                Some(&b) => {
                    self.pos += 1;
                    b
                }
                None => {
                    self.past_end += 1;
                    0
                }
            };
            self.acc |= (b as u64) << self.n;
            self.n += 8;
        }
    }

    /// Os próximos `k` bits (k <= 32), sem consumir.
    #[inline]
    pub fn peek(&mut self, k: u32) -> u32 {
        if self.n < k {
            self.refill();
        }
        (self.acc & ((1u64 << k) - 1)) as u32
    }

    /// Consome `k` bits já espiados. Falha se passar do fim dos dados.
    #[inline]
    pub fn consume(&mut self, k: u32) -> Result<(), Error> {
        self.acc >>= k;
        self.n -= k;
        if self.past_end > 0 && self.n < self.past_end * 8 {
            return Err(Error::Truncated);
        }
        Ok(())
    }

    #[inline]
    pub fn read(&mut self, k: u32) -> Result<u32, Error> {
        if k == 0 {
            return Ok(0);
        }
        let v = self.peek(k);
        self.consume(k)?;
        Ok(v)
    }

    /// Descarta os bits até o próximo limite de byte; devolve-os.
    pub fn align(&mut self) -> Result<u32, Error> {
        let k = self.n % 8;
        self.read(k)
    }

    /// Lê `len` bytes alinhados (chame [`Bits::align`] antes).
    pub fn bytes(&mut self, len: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        let mut left = len;
        while left > 0 && self.n >= 8 {
            out.push(self.read(8)? as u8);
            left -= 1;
        }
        if left == 0 {
            return Ok(());
        }
        // Acumulador vazio: copia direto dos dados.
        let end = self.pos.checked_add(left).ok_or(Error::Truncated)?;
        let src = self.data.get(self.pos..end).ok_or(Error::Truncated)?;
        out.extend_from_slice(src);
        self.pos = end;
        Ok(())
    }

    /// Pula `len` bytes alinhados.
    pub fn skip_bytes(&mut self, len: usize) -> Result<(), Error> {
        let mut left = len;
        while left > 0 && self.n >= 8 {
            self.read(8)?;
            left -= 1;
        }
        let end = self.pos.checked_add(left).ok_or(Error::Truncated)?;
        if end > self.data.len() {
            return Err(Error::Truncated);
        }
        self.pos = end;
        Ok(())
    }

    /// Bytes de entrada ainda não lidos (contando os que estão no acumulador).
    pub fn byte_pos(&self) -> usize {
        let in_acc = (self.n / 8) as usize;
        self.pos - in_acc.saturating_sub(self.past_end as usize)
    }
}

/// Bits da tabela de consulta direta.
const FAST: u32 = 8;

/// Código de prefixo canônico (comprimentos de até 15 bits), com os bits do
/// código lidos do mais significativo para o menos, como em DEFLATE e Brotli.
pub(crate) struct Huffman {
    /// Para cada valor de `FAST` bits espiados: `(símbolo << 4) | comprimento`;
    /// comprimento 0 manda para o caminho lento.
    fast: Box<[u32]>,
    counts: [u16; 16],
    /// Símbolos ordenados por (comprimento, valor).
    symbols: Box<[u16]>,
    /// Código com um único símbolo, decodificado sem ler bits.
    single: Option<u16>,
}

impl Huffman {
    /// Monta o código a partir dos comprimentos (0 = símbolo ausente).
    /// Com `zero_bit_single`, um único símbolo presente vira código de 0 bits
    /// (regra do Brotli); sem ele, um único símbolo usa 1 bit (DEFLATE).
    pub fn new(lengths: &[u8], zero_bit_single: bool) -> Result<Self, Error> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            if l > 15 {
                return Err(Error::Invalid("comprimento de código > 15"));
            }
            counts[l as usize] += 1;
        }
        counts[0] = 0;
        let present = counts.iter().map(|&c| c as u32).sum::<u32>();
        if present == 0 {
            return Err(Error::Invalid("código de prefixo vazio"));
        }
        if present == 1 && zero_bit_single {
            let s = lengths.iter().position(|&l| l != 0).unwrap_or(0) as u16;
            return Ok(Self {
                fast: Box::new([]),
                counts,
                symbols: Box::new([s]),
                single: Some(s),
            });
        }
        // Rejeita códigos com excesso de símbolos.
        let mut left: i32 = 1;
        for &c in &counts[1..] {
            left <<= 1;
            left -= c as i32;
            if left < 0 {
                return Err(Error::Invalid("código de prefixo com excesso"));
            }
        }
        let mut offs = [0u16; 16];
        for l in 1..15 {
            offs[l + 1] = offs[l] + counts[l];
        }
        let mut symbols = vec![0u16; present as usize];
        for (s, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[offs[l as usize] as usize] = s as u16;
                offs[l as usize] += 1;
            }
        }
        // Tabela rápida: códigos de até FAST bits, com os bits invertidos
        // (o primeiro bit do código é o primeiro lido do fluxo).
        let mut fast = vec![0u32; 1 << FAST].into_boxed_slice();
        let mut code = 0u32;
        let mut idx = 0usize;
        for len in 1..=FAST {
            for _ in 0..counts[len as usize] {
                let sym = symbols[idx] as u32;
                let rev = code.reverse_bits() >> (32 - len);
                let mut k = rev;
                while k < (1 << FAST) {
                    fast[k as usize] = (sym << 4) | len;
                    k += 1 << len;
                }
                code += 1;
                idx += 1;
            }
            code <<= 1;
        }
        Ok(Self {
            fast,
            counts,
            symbols: symbols.into_boxed_slice(),
            single: None,
        })
    }

    #[inline]
    pub fn decode(&self, br: &mut Bits) -> Result<u16, Error> {
        if let Some(s) = self.single {
            return Ok(s);
        }
        let e = self.fast[br.peek(FAST) as usize];
        if e & 15 != 0 {
            br.consume(e & 15)?;
            return Ok((e >> 4) as u16);
        }
        // Caminho lento, bit a bit (estilo "puff").
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= br.read(1)? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                return Ok(self.symbols[(index + code - first) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(Error::Invalid("código de prefixo inexistente"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lsb_first() {
        let mut b = Bits::new(&[0b1010_0110, 0xff]);
        assert_eq!(b.read(1).unwrap(), 0);
        assert_eq!(b.read(2).unwrap(), 0b11);
        assert_eq!(b.read(5).unwrap(), 0b10100);
        assert_eq!(b.read(8).unwrap(), 0xff);
        assert!(b.read(1).is_err());
    }

    #[test]
    fn canonical_code() {
        // Comprimentos A=2, B=1, C=3, D=3 → B=0, A=10, C=110, D=111.
        let h = Huffman::new(&[2, 1, 3, 3], false).unwrap();
        // Fluxo: B, A, D, C → bits 0 | 1 0 | 1 1 1 | 1 1 0 (primeiro bit = LSB).
        let bits = [0, 1, 0, 1, 1, 1, 1, 1, 0];
        let mut v = 0u16;
        for (i, b) in bits.iter().enumerate() {
            v |= b << i;
        }
        let data = v.to_le_bytes();
        let mut br = Bits::new(&data);
        let got: Vec<u16> = (0..4).map(|_| h.decode(&mut br).unwrap()).collect();
        assert_eq!(got, vec![1, 0, 3, 2]);
    }
}
