//! WOFF 1.0 (W3C): tabelas sfnt, cada uma opcionalmente comprimida com zlib.

use crate::sfnt::{self, Reader};
use crate::{inflate, Error, MAX_FONT};

pub fn decode(data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut r = Reader::new(data);
    if r.tag()? != *b"wOFF" {
        return Err(Error::Invalid("assinatura WOFF"));
    }
    let flavor = r.u32()?;
    let _length = r.u32()?;
    let num_tables = r.u16()? as usize;
    r.skip(2)?;
    let total_sfnt = r.u32()? as usize;
    if total_sfnt > MAX_FONT {
        return Err(Error::TooLarge);
    }
    r.skip(4 + 12 + 8)?;
    let mut tables = Vec::with_capacity(num_tables);
    let mut total = 0usize;
    for _ in 0..num_tables {
        let tag = r.tag()?;
        let off = r.u32()? as usize;
        let comp_len = r.u32()? as usize;
        let orig_len = r.u32()? as usize;
        let _sum = r.u32()?;
        total += orig_len;
        if total > MAX_FONT {
            return Err(Error::TooLarge);
        }
        let src = Reader::at(data, off).take(comp_len)?;
        let body = if comp_len < orig_len {
            let t = inflate::zlib_decompress(src, orig_len)?;
            if t.len() != orig_len {
                return Err(Error::Invalid("tabela WOFF com tamanho errado"));
            }
            t
        } else if comp_len == orig_len {
            src.to_vec()
        } else {
            return Err(Error::Invalid("tabela WOFF maior comprimida"));
        };
        tables.push((tag, body));
    }
    Ok(sfnt::build(flavor, tables))
}
