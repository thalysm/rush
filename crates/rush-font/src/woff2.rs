//! WOFF 2.0 (W3C): diretório de tabelas, fluxo Brotli único e reconstrução
//! das transformações de `glyf`/`loca` e `hmtx`.

use crate::glyf::{self, Simple};
use crate::sfnt::{self, Reader};
use crate::{brotli, Error, MAX_FONT};

const KNOWN_TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm",
    b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern",
    b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC",
    b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar",
    b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty",
    b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat",
    b"Gloc", b"Feat", b"Sill",
];

struct Entry {
    tag: [u8; 4],
    orig_len: usize,
    /// Tamanho no fluxo descomprimido.
    len: usize,
    transformed: bool,
    offset: usize,
}

fn base128(r: &mut Reader) -> Result<u32, Error> {
    let mut v: u32 = 0;
    for i in 0..5 {
        let b = r.u8()?;
        if i == 0 && b == 0x80 {
            return Err(Error::Invalid("UIntBase128 com zero à esquerda"));
        }
        if v & 0xFE00_0000 != 0 {
            return Err(Error::Invalid("UIntBase128 transborda"));
        }
        v = (v << 7) | (b & 0x7f) as u32;
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(Error::Invalid("UIntBase128 longo demais"))
}

fn read_255u16(r: &mut Reader) -> Result<u16, Error> {
    let c = r.u8()?;
    Ok(match c {
        253 => r.u16()?,
        255 => r.u8()? as u16 + 253,
        254 => r.u8()? as u16 + 506,
        c => c as u16,
    })
}

pub fn decode(data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut r = Reader::new(data);
    if r.tag()? != *b"wOF2" {
        return Err(Error::Invalid("assinatura WOFF2"));
    }
    let flavor = r.u32()?;
    if flavor == 0x7474_6366 {
        return Err(Error::Unsupported("coleção WOFF2"));
    }
    let _length = r.u32()?;
    let num_tables = r.u16()? as usize;
    r.skip(2)?;
    let total_sfnt = r.u32()? as usize;
    let compressed_len = r.u32()? as usize;
    r.skip(4 + 12 + 8)?; // versão, metadados, dados privados
    if num_tables == 0 || total_sfnt > MAX_FONT {
        return Err(Error::TooLarge);
    }

    let mut entries = Vec::with_capacity(num_tables);
    let mut offset = 0usize;
    for _ in 0..num_tables {
        let flags = r.u8()?;
        let tag = if flags & 0x3f == 63 {
            r.tag()?
        } else {
            *KNOWN_TAGS[(flags & 0x3f) as usize]
        };
        let version = flags >> 6;
        let orig_len = base128(&mut r)? as usize;
        let is_glyf_loca = &tag == b"glyf" || &tag == b"loca";
        let transformed = if is_glyf_loca {
            version == 0
        } else {
            version != 0
        };
        let len = if transformed {
            base128(&mut r)? as usize
        } else {
            orig_len
        };
        if transformed && !is_glyf_loca && &tag != b"hmtx" {
            return Err(Error::Unsupported("transformação WOFF2 desconhecida"));
        }
        entries.push(Entry {
            tag,
            orig_len,
            len,
            transformed,
            offset,
        });
        offset = offset.checked_add(len).ok_or(Error::TooLarge)?;
        if offset > MAX_FONT {
            return Err(Error::TooLarge);
        }
    }
    let comp = r.take(compressed_len)?;
    let stream = brotli::decompress(comp, offset)?;
    if stream.len() != offset {
        return Err(Error::Invalid("fluxo WOFF2 com tamanho inesperado"));
    }
    let raw = |e: &Entry| &stream[e.offset..e.offset + e.len];
    let find = |tag: &[u8; 4]| entries.iter().find(|e| &e.tag == tag);

    let mut out: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(num_tables);
    // glyf/loca transformados.
    let mut x_mins: Option<Vec<i16>> = None;
    let mut index_format = None;
    if let Some(g) = find(b"glyf").filter(|e| e.transformed) {
        let loca = find(b"loca").ok_or(Error::Invalid("glyf sem loca"))?;
        let (glyf_data, loca_data, mins, fmt) = reconstruct_glyf(raw(g))?;
        if loca.orig_len != loca_data.len() && loca.orig_len != 0 {
            return Err(Error::Invalid("loca com tamanho diferente"));
        }
        out.push((*b"glyf", glyf_data));
        out.push((*b"loca", loca_data));
        x_mins = Some(mins);
        index_format = Some(fmt);
    }
    for e in &entries {
        if (&e.tag == b"glyf" || &e.tag == b"loca") && x_mins.is_some() {
            continue;
        }
        if e.transformed && &e.tag == b"hmtx" {
            let mins = x_mins
                .as_deref()
                .ok_or(Error::Invalid("hmtx transformado sem glyf"))?;
            let hhea = find(b"hhea").ok_or(Error::Invalid("sem hhea"))?;
            let n_hm = sfnt::be16(raw(hhea), 34).ok_or(Error::Truncated)? as usize;
            out.push((*b"hmtx", reconstruct_hmtx(raw(e), n_hm, mins)?));
            continue;
        }
        let mut data = raw(e).to_vec();
        if &e.tag == b"head" {
            if let (Some(fmt), true) = (index_format, data.len() >= 52) {
                data[50..52].copy_from_slice(&fmt.to_be_bytes());
            }
        }
        out.push((e.tag, data));
    }
    Ok(sfnt::build(flavor, out))
}

/// `glyf`, `loca`, xMin de cada glifo e formato do `loca`.
type GlyfParts = (Vec<u8>, Vec<u8>, Vec<i16>, u16);

/// Reconstrói `glyf` e `loca`; devolve também o xMin de cada glifo (para o
/// `hmtx` transformado) e o formato do `loca`.
fn reconstruct_glyf(t: &[u8]) -> Result<GlyfParts, Error> {
    let mut h = Reader::new(t);
    h.skip(2)?;
    let option_flags = h.u16()?;
    let num_glyphs = h.u16()? as usize;
    let index_format = h.u16()?;
    let mut sizes = [0usize; 7];
    for s in sizes.iter_mut() {
        *s = h.u32()? as usize;
    }
    let mut pos = h.pos;
    let mut stream = |n: usize| -> Result<Reader, Error> {
        let end = pos.checked_add(n).ok_or(Error::Truncated)?;
        let s = t.get(pos..end).ok_or(Error::Truncated)?;
        pos = end;
        Ok(Reader::new(s))
    };
    let mut n_contour = stream(sizes[0])?;
    let mut n_points = stream(sizes[1])?;
    let mut flags_s = stream(sizes[2])?;
    let mut glyph_s = stream(sizes[3])?;
    let mut comp_s = stream(sizes[4])?;
    let mut bbox_s = stream(sizes[5])?;
    let mut instr_s = stream(sizes[6])?;
    let overlap = if option_flags & 1 != 0 {
        Some(stream(num_glyphs.div_ceil(8))?)
    } else {
        None
    };
    let bitmap_len = 4 * num_glyphs.div_ceil(32);
    let bbox_bitmap = bbox_s.take(bitmap_len)?;
    let has_bbox = |i: usize| bbox_bitmap[i >> 3] & (0x80 >> (i & 7)) != 0;
    let has_overlap = |i: usize| {
        overlap
            .as_ref()
            .is_some_and(|o| o.data[i >> 3] & (0x80 >> (i & 7)) != 0)
    };

    let mut glyf_out = Vec::with_capacity(t.len() * 2);
    let mut offsets = Vec::with_capacity(num_glyphs + 1);
    let mut x_mins = vec![0i16; num_glyphs];
    for (i, x_min) in x_mins.iter_mut().enumerate() {
        offsets.push(glyf_out.len());
        let nc = n_contour.i16()?;
        if nc == 0 {
            if has_bbox(i) {
                return Err(Error::Invalid("glifo vazio com bbox"));
            }
            continue;
        }
        if nc < 0 {
            // Composto: bbox sempre explícita.
            if !has_bbox(i) {
                return Err(Error::Invalid("composto sem bbox"));
            }
            let bbox = [
                bbox_s.i16()? as i32,
                bbox_s.i16()? as i32,
                bbox_s.i16()? as i32,
                bbox_s.i16()? as i32,
            ];
            *x_min = bbox[0] as i16;
            // Os componentes vêm do fluxo de compostos; as instruções, dos
            // fluxos de glifos (tamanho) e de instruções.
            let start = comp_s.pos;
            let have_instr = skip_components(&mut comp_s)?;
            let comp_bytes = &comp_s.data[start..comp_s.pos];
            glyf_out.extend_from_slice(&(-1i16).to_be_bytes());
            for v in bbox {
                glyf_out.extend_from_slice(&(v as i16).to_be_bytes());
            }
            glyf_out.extend_from_slice(comp_bytes);
            if have_instr {
                let n = read_255u16(&mut glyph_s)? as usize;
                glyf_out.extend_from_slice(&(n as u16).to_be_bytes());
                glyf_out.extend_from_slice(instr_s.take(n)?);
            }
        } else {
            let mut g = Simple {
                overlap: has_overlap(i),
                ..Default::default()
            };
            let mut total = 0usize;
            for _ in 0..nc {
                total += read_255u16(&mut n_points)? as usize;
                if total == 0 || total > 0xffff {
                    return Err(Error::Invalid("contorno vazio"));
                }
                g.end_pts.push((total - 1) as u16);
            }
            g.xs.reserve(total);
            g.ys.reserve(total);
            let (mut x, mut y) = (0i32, 0i32);
            for _ in 0..total {
                let f = flags_s.u8()?;
                g.on.push(f >> 7 == 0);
                let (dx, dy) = triplet(f & 0x7f, &mut glyph_s)?;
                x += dx;
                y += dy;
                g.xs.push(x);
                g.ys.push(y);
            }
            let ilen = read_255u16(&mut glyph_s)? as usize;
            g.instructions = instr_s.take(ilen)?.to_vec();
            let bbox = if has_bbox(i) {
                Some([
                    bbox_s.i16()? as i32,
                    bbox_s.i16()? as i32,
                    bbox_s.i16()? as i32,
                    bbox_s.i16()? as i32,
                ])
            } else {
                None
            };
            let b = bbox.unwrap_or_else(|| g.bbox());
            *x_min = b[0] as i16;
            g.encode(Some(b), &mut glyf_out);
        }
        while glyf_out.len() % 4 != 0 {
            glyf_out.push(0);
        }
    }
    offsets.push(glyf_out.len());
    let mut loca = Vec::with_capacity((num_glyphs + 1) * 4);
    if index_format == 0 {
        if glyf_out.len() > 0x1_fffe {
            return Err(Error::Invalid("loca curto não comporta glyf"));
        }
        for o in offsets {
            loca.extend_from_slice(&((o / 2) as u16).to_be_bytes());
        }
    } else {
        for o in offsets {
            loca.extend_from_slice(&(o as u32).to_be_bytes());
        }
    }
    Ok((glyf_out, loca, x_mins, index_format))
}

/// Avança sobre os componentes de um composto; diz se há instruções.
fn skip_components(r: &mut Reader) -> Result<bool, Error> {
    let mut have = false;
    loop {
        let flags = r.u16()?;
        have |= flags & glyf::HAVE_INSTRUCTIONS != 0;
        let args = if flags & glyf::ARG_WORDS != 0 { 4 } else { 2 };
        let tr = if flags & glyf::HAVE_SCALE != 0 {
            2
        } else if flags & glyf::HAVE_XY_SCALE != 0 {
            4
        } else if flags & glyf::HAVE_2X2 != 0 {
            8
        } else {
            0
        };
        r.skip(2 + args + tr)?;
        if flags & glyf::MORE == 0 {
            return Ok(have);
        }
    }
}

/// Decodifica um ponto do fluxo de "tripletos" do WOFF2.
fn triplet(flag: u8, r: &mut Reader) -> Result<(i32, i32), Error> {
    let sign = |f: u8, v: i32| if f & 1 != 0 { v } else { -v };
    let f = flag;
    Ok(if f < 10 {
        let b0 = r.u8()? as i32;
        (0, sign(f, (((f as i32) & 14) << 7) + b0))
    } else if f < 20 {
        let b0 = r.u8()? as i32;
        (sign(f, ((((f - 10) as i32) & 14) << 7) + b0), 0)
    } else if f < 84 {
        let b0 = (f - 20) as i32;
        let b1 = r.u8()? as i32;
        (
            sign(f, 1 + (b0 & 0x30) + (b1 >> 4)),
            sign(f >> 1, 1 + ((b0 & 0x0c) << 2) + (b1 & 0x0f)),
        )
    } else if f < 120 {
        let b0 = (f - 84) as i32;
        let (b1, b2) = (r.u8()? as i32, r.u8()? as i32);
        (
            sign(f, 1 + ((b0 / 12) << 8) + b1),
            sign(f >> 1, 1 + (((b0 % 12) >> 2) << 8) + b2),
        )
    } else if f < 124 {
        let (b1, b2, b3) = (r.u8()? as i32, r.u8()? as i32, r.u8()? as i32);
        (
            sign(f, (b1 << 4) + (b2 >> 4)),
            sign(f >> 1, ((b2 & 0x0f) << 8) + b3),
        )
    } else {
        let (b1, b2, b3, b4) = (
            r.u8()? as i32,
            r.u8()? as i32,
            r.u8()? as i32,
            r.u8()? as i32,
        );
        (sign(f, (b1 << 8) + b2), sign(f >> 1, (b3 << 8) + b4))
    })
}

fn reconstruct_hmtx(t: &[u8], n_hm: usize, x_mins: &[i16]) -> Result<Vec<u8>, Error> {
    let num_glyphs = x_mins.len();
    if n_hm == 0 || n_hm > num_glyphs {
        return Err(Error::Invalid("numberOfHMetrics inválido"));
    }
    let mut r = Reader::new(t);
    let flags = r.u8()?;
    let mut adv = Vec::with_capacity(n_hm);
    for _ in 0..n_hm {
        adv.push(r.u16()?);
    }
    let mut lsb = Vec::with_capacity(num_glyphs);
    for &xm in &x_mins[..n_hm] {
        lsb.push(if flags & 1 == 0 { r.i16()? } else { xm });
    }
    for &xm in &x_mins[n_hm..] {
        lsb.push(if flags & 2 == 0 { r.i16()? } else { xm });
    }
    let mut out = Vec::with_capacity(n_hm * 4 + (num_glyphs - n_hm) * 2);
    for i in 0..num_glyphs {
        if i < n_hm {
            out.extend_from_slice(&adv[i].to_be_bytes());
        }
        out.extend_from_slice(&lsb[i].to_be_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base128_and_255u16() {
        let mut r = Reader::new(&[0x3f, 0x81, 0x00, 0xff, 0x01, 0xfd, 0x01, 0x00, 0x0a]);
        assert_eq!(base128(&mut r).unwrap(), 63);
        assert_eq!(base128(&mut r).unwrap(), 128);
        assert_eq!(read_255u16(&mut r).unwrap(), 254);
        assert_eq!(read_255u16(&mut r).unwrap(), 256);
        assert_eq!(read_255u16(&mut r).unwrap(), 10);
        assert!(base128(&mut Reader::new(&[0x80, 0x01])).is_err());
    }

    #[test]
    fn triplets() {
        // Bandeira 0: dx = 0, dy = -(b0); bandeira 1: dy positivo.
        assert_eq!(triplet(0, &mut Reader::new(&[5])).unwrap(), (0, -5));
        assert_eq!(triplet(1, &mut Reader::new(&[5])).unwrap(), (0, 5));
        // Bandeira 11: dx = +b0, dy = 0.
        assert_eq!(triplet(11, &mut Reader::new(&[7])).unwrap(), (7, 0));
        // Bandeira 127: palavras com sinal positivo nos dois eixos.
        assert_eq!(
            triplet(127, &mut Reader::new(&[0x01, 0x00, 0x00, 0x10])).unwrap(),
            (256, 16)
        );
    }
}
