//! Leitura e escrita do contêiner sfnt (TrueType/OpenType): diretório de
//! tabelas, somas de verificação e acesso big-endian.

use crate::Error;

/// Cursor big-endian sobre uma fatia.
#[derive(Clone)]
pub(crate) struct Reader<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn at(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::Truncated)?;
        let s = self.data.get(self.pos..end).ok_or(Error::Truncated)?;
        self.pos = end;
        Ok(s)
    }

    pub fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    pub fn i8(&mut self) -> Result<i8, Error> {
        Ok(self.u8()? as i8)
    }

    pub fn u16(&mut self) -> Result<u16, Error> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub fn i16(&mut self) -> Result<i16, Error> {
        Ok(self.u16()? as i16)
    }

    pub fn u32(&mut self) -> Result<u32, Error> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn i32(&mut self) -> Result<i32, Error> {
        Ok(self.u32()? as i32)
    }

    pub fn tag(&mut self) -> Result<[u8; 4], Error> {
        let b = self.take(4)?;
        Ok([b[0], b[1], b[2], b[3]])
    }

    pub fn skip(&mut self, n: usize) -> Result<(), Error> {
        self.take(n).map(|_| ())
    }
}

pub(crate) fn be16(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(at)?, *d.get(at + 1)?]))
}

pub(crate) fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes([
        *d.get(at)?,
        *d.get(at + 1)?,
        *d.get(at + 2)?,
        *d.get(at + 3)?,
    ]))
}

/// Uma fonte sfnt já em memória, com acesso às tabelas pelo nome.
pub struct Sfnt<'a> {
    pub data: &'a [u8],
    pub flavor: u32,
    /// (tag, deslocamento, tamanho)
    pub tables: Vec<([u8; 4], usize, usize)>,
}

impl<'a> Sfnt<'a> {
    /// Abre a fonte (numa coleção `.ttc`, a primeira face).
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        Self::parse_index(data, 0)
    }

    /// Abre a face `index` de uma coleção `.ttc` (ou a fonte, se não for
    /// coleção e `index` for 0). Os deslocamentos das tabelas de uma coleção
    /// são relativos ao arquivo inteiro, então `data` continua sendo ele.
    pub fn parse_index(data: &'a [u8], index: u32) -> Result<Self, Error> {
        let start = if be32(data, 0) == Some(TTCF) {
            if index >= face_count(data) {
                return Err(Error::Invalid("índice de face da coleção"));
            }
            be32(data, 12 + 4 * index as usize).ok_or(Error::Truncated)? as usize
        } else if index == 0 {
            0
        } else {
            return Err(Error::Invalid("índice de face sem coleção"));
        };
        let mut r = Reader::at(data, start);
        let flavor = r.u32()?;
        if !matches!(flavor, 0x0001_0000 | 0x4f54_544f | 0x7472_7565) {
            return Err(Error::Invalid("assinatura sfnt"));
        }
        let n = r.u16()? as usize;
        r.skip(6)?;
        let mut tables = Vec::with_capacity(n);
        for _ in 0..n {
            let tag = r.tag()?;
            let _sum = r.u32()?;
            let off = r.u32()? as usize;
            let len = r.u32()? as usize;
            if off.checked_add(len).map_or(true, |e| e > data.len()) {
                return Err(Error::Truncated);
            }
            tables.push((tag, off, len));
        }
        Ok(Self {
            data,
            flavor,
            tables,
        })
    }

    pub fn table(&self, tag: &[u8; 4]) -> Option<&'a [u8]> {
        self.tables
            .iter()
            .find(|t| &t.0 == tag)
            .map(|&(_, o, l)| &self.data[o..o + l])
    }
}

const TTCF: u32 = 0x7474_6366;

/// Quantas faces o arquivo tem (1 se não for coleção `.ttc`).
pub fn face_count(data: &[u8]) -> u32 {
    if be32(data, 0) == Some(TTCF) {
        be32(data, 8).unwrap_or(0).min(256)
    } else {
        1
    }
}

/// Soma de verificação de tabela (soma de u32 big-endian, com zeros no fim).
pub(crate) fn checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut chunks = data.chunks_exact(4);
    for c in &mut chunks {
        sum = sum.wrapping_add(u32::from_be_bytes([c[0], c[1], c[2], c[3]]));
    }
    let rest = chunks.remainder();
    if !rest.is_empty() {
        let mut b = [0u8; 4];
        b[..rest.len()].copy_from_slice(rest);
        sum = sum.wrapping_add(u32::from_be_bytes(b));
    }
    sum
}

/// Monta um arquivo sfnt a partir das tabelas (ordenadas por tag), com
/// somas de verificação e `head.checkSumAdjustment` recalculados.
pub(crate) fn build(flavor: u32, mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|t| t.0);
    let n = tables.len() as u16;
    let mut pow = 1u16;
    let mut log = 0u16;
    while pow * 2 <= n.max(1) {
        pow *= 2;
        log += 1;
    }
    let search = pow * 16;
    let header = 12 + 16 * tables.len();
    let total: usize = header + tables.iter().map(|t| (t.1.len() + 3) & !3).sum::<usize>();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search.to_be_bytes());
    out.extend_from_slice(&log.to_be_bytes());
    out.extend_from_slice(&(n * 16 - search).to_be_bytes());
    let mut off = header;
    let mut head_at = None;
    for (tag, data) in tables.iter_mut() {
        if tag == b"head" && data.len() >= 12 {
            data[8..12].fill(0);
            head_at = Some(off);
        }
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum(data).to_be_bytes());
        out.extend_from_slice(&(off as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        off += (data.len() + 3) & !3;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    if let Some(h) = head_at {
        let adj = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
        out[h + 8..h + 12].copy_from_slice(&adj.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_and_parse_roundtrip() {
        let mut head = vec![0u8; 54];
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        let f = build(
            0x0001_0000,
            vec![(*b"name", vec![1, 2, 3]), (*b"head", head)],
        );
        assert_eq!(checksum(&f), 0xB1B0_AFBA);
        let s = Sfnt::parse(&f).unwrap();
        assert_eq!(s.tables[0].0, *b"head");
        assert_eq!(s.table(b"name").unwrap(), &[1, 2, 3]);
    }
}
