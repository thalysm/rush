//! Mapa de caracteres (`cmap`) próprio e subconjunto de glifos de uma fonte
//! TrueType, para abrir fontes grandes do sistema sem ler os contornos de
//! milhares de glifos que a página não usa.
//!
//! - [`CharMap`] responde "esta fonte tem este caractere?" e "qual glifo?"
//!   lendo só a subtabela Unicode do `cmap` (formatos 4 e 12), sem abrir a
//!   fonte inteira no rasterizador. Serve para escolher a fonte de fallback
//!   de um caractere (emoji, símbolos) sem carregar cada candidata.
//! - [`subset`] remonta a fonte com os contornos (`glyf`) só dos glifos
//!   pedidos (e dos componentes deles); os outros glifos ficam vazios mas
//!   mantêm o id e o avanço (`hmtx`), então ids, avanços, `cmap`, `GSUB` e
//!   kerning continuam valendo. Tabelas que o rasterizador não usa (dicas,
//!   `GPOS`, cores, assinaturas) saem.

use crate::glyf::parse_components;
use crate::sfnt::{be16, be32, build, Reader, Sfnt};

/// Subtabela Unicode do `cmap`, copiada (alguns KB a algumas dezenas de KB).
#[derive(Clone, Debug)]
pub struct CharMap {
    data: Box<[u8]>,
    format: u16,
}

/// Percorrer todos os códigos do `cmap` (é o que quem abre a fonte faz) tem um
/// custo razoável? O tamanho dos grupos vem do arquivo: um byte trocado diz
/// que um grupo tem quatro bilhões de caracteres, e a página nunca mais
/// responde. Fonte sem `cmap` passa.
pub fn cmap_is_sane(sfnt: &[u8], index: u32) -> bool {
    /// Todo o Unicode, quatro vezes: fontes de verdade repetem a tabela em
    /// dois ou três formatos.
    const MAX_CODES: u64 = 0x11_0000 * 4;
    let Ok(font) = Sfnt::parse_index(sfnt, index) else {
        return true;
    };
    let Some(cmap) = font.table(b"cmap") else {
        return true;
    };
    let mut total = 0u64;
    for i in 0..be16(cmap, 2).unwrap_or(0) as usize {
        let Some(off) = be32(cmap, 4 + i * 8 + 4) else {
            break;
        };
        let Some(d) = cmap.get(off as usize..) else {
            continue;
        };
        match be16(d, 0) {
            Some(4) => {
                let n = be16(d, 6).unwrap_or(0) as usize / 2;
                for s in 0..n {
                    let (Some(end), Some(start)) = (be16(d, 14 + s * 2), be16(d, 16 + (n + s) * 2))
                    else {
                        break;
                    };
                    total += u64::from(end.saturating_sub(start)) + 1;
                }
            }
            Some(12 | 13) => {
                let n = be32(d, 12).unwrap_or(0) as usize;
                for g in 0..n.min(d.len() / 12) {
                    let (Some(start), Some(end)) = (be32(d, 16 + g * 12), be32(d, 20 + g * 12))
                    else {
                        break;
                    };
                    if end > 0x10_ffff {
                        return false;
                    }
                    total += u64::from(end.saturating_sub(start)) + 1;
                }
            }
            // As outras não passam de 65.536 códigos.
            Some(_) => total += 0x1_0000,
            None => {}
        }
        if total > MAX_CODES {
            return false;
        }
    }
    true
}

impl CharMap {
    /// Lê o `cmap` de um sfnt e guarda a melhor subtabela Unicode: formato
    /// 12 (todos os planos) se houver, senão formato 4 (BMP).
    pub fn parse(sfnt: &[u8]) -> Option<Self> {
        Self::parse_face(sfnt, 0)
    }

    /// `cmap` da face `index` de uma coleção (`.ttc`).
    pub fn parse_face(sfnt: &[u8], index: u32) -> Option<Self> {
        Self::from_table(Sfnt::parse_index(sfnt, index).ok()?.table(b"cmap")?)
    }

    /// Como [`CharMap::parse`], a partir da tabela `cmap` já recortada (para
    /// quem lê só o diretório e o `cmap` do arquivo).
    pub fn from_table(cmap: &[u8]) -> Option<Self> {
        let n = be16(cmap, 2)? as usize;
        let mut best: Option<(u8, usize)> = None;
        for i in 0..n {
            let rec = 4 + i * 8;
            let (pid, eid) = (be16(cmap, rec)?, be16(cmap, rec + 2)?);
            let off = be32(cmap, rec + 4)? as usize;
            let Some(fmt) = be16(cmap, off) else {
                continue;
            };
            let rank = match (pid, eid, fmt) {
                (3, 10, 12) | (0, 4, 12) | (0, 6, 12) => 3,
                (3, 1, 4) | (0, 3, 4) => 2,
                (0, _, 4) => 1,
                _ => 0,
            };
            if rank > 0 && best.map_or(true, |(r, _)| r < rank) {
                best = Some((rank, off));
            }
        }
        let (_, off) = best?;
        let fmt = be16(cmap, off)?;
        let len = if fmt == 12 {
            be32(cmap, off + 4)? as usize
        } else {
            be16(cmap, off + 2)? as usize
        };
        let data = cmap.get(off..off.checked_add(len)?.min(cmap.len()))?;
        Some(Self {
            data: data.into(),
            format: fmt,
        })
    }

    /// Glifo do caractere (0 = não tem).
    pub fn glyph(&self, c: u32) -> u16 {
        let d = &self.data;
        if self.format == 12 {
            let n = be32(d, 12).unwrap_or(0) as usize;
            let (mut lo, mut hi) = (0usize, n.min((d.len().saturating_sub(16)) / 12));
            while lo < hi {
                let mid = (lo + hi) / 2;
                let g = 16 + mid * 12;
                let (Some(start), Some(end), Some(gid)) =
                    (be32(d, g), be32(d, g + 4), be32(d, g + 8))
                else {
                    return 0;
                };
                if c < start {
                    hi = mid;
                } else if c > end {
                    lo = mid + 1;
                } else {
                    return u16::try_from(gid as u64 + (c - start) as u64).unwrap_or(0);
                }
            }
            return 0;
        }
        // Formato 4: segmentos (fim, início, delta, deslocamento).
        if c > 0xFFFF {
            return 0;
        }
        let seg = be16(d, 6).unwrap_or(0) as usize / 2;
        let ends = 14;
        let starts = ends + seg * 2 + 2;
        let deltas = starts + seg * 2;
        let offsets = deltas + seg * 2;
        let (mut lo, mut hi) = (0usize, seg);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let Some(end) = be16(d, ends + mid * 2) else {
                return 0;
            };
            if (end as u32) < c {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= seg {
            return 0;
        }
        let (Some(start), Some(delta), Some(ro)) = (
            be16(d, starts + lo * 2),
            be16(d, deltas + lo * 2),
            be16(d, offsets + lo * 2),
        ) else {
            return 0;
        };
        if c < start as u32 {
            return 0;
        }
        if ro == 0 {
            return (c as u16).wrapping_add(delta);
        }
        let at = offsets + lo * 2 + ro as usize + (c - start as u32) as usize * 2;
        match be16(d, at) {
            Some(0) | None => 0,
            Some(g) => g.wrapping_add(delta),
        }
    }

    pub fn has(&self, c: char) -> bool {
        self.glyph(c as u32) != 0
    }

    pub fn heap_bytes(&self) -> usize {
        self.data.len()
    }
}

/// Tabelas que o rasterizador e o shaper usam (contornos, métricas,
/// `GSUB`/`GPOS`/`GDEF`, emoji colorido `COLR`/`CPAL`); o resto (dicas,
/// `post`, `DSIG`...) não entra no subconjunto.
const KEEP: [&[u8; 4]; 15] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"kern", b"GSUB", b"vhea",
    b"vmtx", b"GDEF", b"GPOS", b"COLR", b"CPAL",
];

/// Número de glifos (`maxp`).
pub fn glyph_count(sfnt: &[u8]) -> u16 {
    glyph_count_face(sfnt, 0)
}

/// Número de glifos da face `index` de uma coleção (`.ttc`).
pub fn glyph_count_face(sfnt: &[u8], index: u32) -> u16 {
    Sfnt::parse_index(sfnt, index)
        .ok()
        .and_then(|s| be16(s.table(b"maxp")?, 4))
        .unwrap_or(0)
}

/// Remonta uma fonte TrueType só com os contornos dos glifos marcados em
/// `keep` (índice = id do glifo; o glifo 0 sempre entra). `keep` volta com
/// os componentes dos compostos também marcados. `None` para fontes sem
/// `glyf` (CFF) ou malformadas.
pub fn subset(sfnt: &[u8], keep: &mut Vec<bool>) -> Option<Vec<u8>> {
    subset_face(sfnt, 0, keep)
}

/// [`subset`] da face `index` de uma coleção (`.ttc`): o resultado é uma
/// fonte avulsa, com os mesmos ids de glifo.
pub fn subset_face(sfnt: &[u8], index: u32, keep: &mut Vec<bool>) -> Option<Vec<u8>> {
    subset_tables(sfnt, index, keep, &KEEP, |_, t| Some(t.to_vec()))
}

/// Tabelas de uma fonte incorporada num PDF (`FontFile2`): contornos e
/// métricas; `cmap`, `name` e `OS/2` ajudam leitores que conferem a fonte
/// (os grandes demais saem, e o `cmap` vira um mínimo). Sem as dicas
/// (`fpgm`/`prep`/`cvt `): numa instância de fonte variável o `cvt ` não
/// acompanha os contornos e as dicas deformam os glifos; os leitores de PDF
/// desenham bem sem elas.
const EMBED: [&[u8; 4]; 7] = [
    b"head", b"hhea", b"hmtx", b"maxp", b"OS/2", b"name", b"cmap",
];

/// `cmap` mínimo válido (formato 4, só o segmento final), para fontes
/// incorporadas cujo `cmap` original é grande demais.
fn tiny_cmap() -> Vec<u8> {
    let mut t = Vec::new();
    for v in [0u16, 1, 3, 1] {
        t.extend_from_slice(&v.to_be_bytes());
    }
    t.extend_from_slice(&12u32.to_be_bytes());
    // Formato 4 com um segmento (0xFFFF).
    for v in [4u16, 24, 0, 2, 2, 0, 0, 0xFFFF, 0, 0xFFFF, 1, 0] {
        t.extend_from_slice(&v.to_be_bytes());
    }
    t
}

/// Subconjunto para incorporar num PDF: os contornos só dos glifos de
/// `keep` (e componentes), com os mesmos ids (o PDF usa `CIDToGIDMap
/// /Identity`). `None` para fontes sem `glyf` (CFF) ou malformadas.
pub fn subset_embed(sfnt: &[u8], keep: &mut Vec<bool>) -> Option<Vec<u8>> {
    subset_tables(sfnt, 0, keep, &EMBED, |tag, t| match tag {
        b"cmap" if t.len() > 32 << 10 => Some(tiny_cmap()),
        b"name" if t.len() > 16 << 10 => None,
        _ => Some(t.to_vec()),
    })
}

fn subset_tables(
    sfnt: &[u8],
    index: u32,
    keep: &mut Vec<bool>,
    tags: &[&[u8; 4]],
    pick: impl Fn(&[u8; 4], &[u8]) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    let s = Sfnt::parse_index(sfnt, index).ok()?;
    let head = s.table(b"head")?;
    let n = be16(s.table(b"maxp")?, 4)? as usize;
    let long = be16(head, 50)? != 0;
    let loca = s.table(b"loca")?;
    let glyf = s.table(b"glyf")?;
    let range = |g: usize| -> Option<(usize, usize)> {
        let (a, b) = if long {
            (be32(loca, g * 4)? as usize, be32(loca, g * 4 + 4)? as usize)
        } else {
            (
                be16(loca, g * 2)? as usize * 2,
                be16(loca, g * 2 + 2)? as usize * 2,
            )
        };
        (a <= b && b <= glyf.len()).then_some((a, b))
    };
    keep.resize(n, false);
    if n > 0 {
        keep[0] = true;
    }
    // Fecho pelos componentes dos glifos compostos.
    let mut stack: Vec<u16> = (0..n).filter(|&g| keep[g]).map(|g| g as u16).collect();
    while let Some(g) = stack.pop() {
        let Some((a, b)) = range(g as usize) else {
            continue;
        };
        let data = &glyf[a..b];
        if data.len() < 10 || i16::from_be_bytes([data[0], data[1]]) >= 0 {
            continue;
        }
        let mut r = Reader::at(data, 10);
        // Lê os componentes até onde der (um glifo truncado só perde o resto).
        if let Ok((comps, _)) = parse_components(&mut r) {
            for c in comps {
                let i = c.glyph as usize;
                if i < n && !keep[i] {
                    keep[i] = true;
                    stack.push(c.glyph);
                }
            }
        }
    }
    let mut new_glyf = Vec::new();
    let mut new_loca = Vec::with_capacity((n + 1) * 4);
    for (g, &k) in keep.iter().enumerate().take(n) {
        new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());
        if k {
            if let Some((a, b)) = range(g) {
                new_glyf.extend_from_slice(&glyf[a..b]);
                while new_glyf.len() % 4 != 0 {
                    new_glyf.push(0);
                }
            }
        }
    }
    new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(tags.len() + 2);
    for &tag in tags {
        if let Some(t) = s.table(tag).and_then(|t| pick(tag, t)) {
            let mut t = t;
            if tag == b"head" && t.len() >= 52 {
                t[50..52].copy_from_slice(&1u16.to_be_bytes());
            }
            tables.push((*tag, t));
        }
    }
    tables.push((*b"loca", new_loca));
    tables.push((*b"glyf", new_glyf));
    Some(build(s.flavor, tables))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geist() -> Vec<u8> {
        crate::decode(include_bytes!("../tests/data/geist-latin.woff2")).unwrap()
    }

    /// Fonte só com um `cmap` de uma subtabela.
    fn with_cmap(sub: &[u8]) -> Vec<u8> {
        let mut t = vec![0, 0, 0, 1, 0, 3, 0, 10, 0, 0, 0, 12];
        t.extend_from_slice(sub);
        let mut f = vec![0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        f.extend_from_slice(b"cmap\0\0\0\0");
        f.extend_from_slice(&28u32.to_be_bytes());
        f.extend_from_slice(&(t.len() as u32).to_be_bytes());
        f.extend_from_slice(&t);
        f
    }

    #[test]
    fn character_maps_too_big_to_walk_are_refused() {
        let groups = |list: &[(u32, u32)]| {
            let mut d = vec![0, 12, 0, 0];
            for v in [16 + 12 * list.len() as u32, 0, list.len() as u32] {
                d.extend_from_slice(&v.to_be_bytes());
            }
            for &(a, b) in list {
                for v in [a, b, 1] {
                    d.extend_from_slice(&v.to_be_bytes());
                }
            }
            with_cmap(&d)
        };
        assert!(cmap_is_sane(&geist(), 0));
        assert!(cmap_is_sane(
            &groups(&[(32, 126), (0x2_0000, 0x10_ffff)]),
            0
        ));
        assert!(!cmap_is_sane(
            &groups(&[(32, 126), (0x400, 0xffff_fff0)]),
            0
        ));
        assert!(!cmap_is_sane(&groups(&[(0, 0x10_ffff); 50]), 0));
        // Formato 4 com segmentos repetidos do começo ao fim do BMP.
        let n = 8000usize;
        let mut d = vec![0, 4, 0, 0, 0, 0];
        d.extend_from_slice(&(n as u16 * 2).to_be_bytes());
        d.extend_from_slice(&[0; 6]);
        d.extend(std::iter::repeat(0xff).take(n * 2));
        d.extend(std::iter::repeat(0).take(2 + n * 6));
        assert!(!cmap_is_sane(&with_cmap(&d), 0));
    }

    #[test]
    fn charmap_matches_known_glyphs() {
        let f = geist();
        let m = CharMap::parse(&f).unwrap();
        // Ids conferidos com o fontTools (ver tests/gsub.rs).
        assert_eq!(m.glyph('f' as u32), 78);
        assert_eq!(m.glyph('i' as u32), 81);
        assert_eq!(m.glyph('0' as u32), 130);
        assert!(!m.has('\u{4E00}'));
        assert!(!m.has('\u{1F332}'));
    }

    #[test]
    fn subset_keeps_ids_and_drops_outlines() {
        let f = geist();
        let n = glyph_count(&f) as usize;
        let mut keep = vec![false; n];
        keep[78] = true;
        let small = subset(&f, &mut keep).unwrap();
        assert!(small.len() < f.len() / 2, "{} vs {}", small.len(), f.len());
        let s = Sfnt::parse(&small).unwrap();
        assert_eq!(glyph_count(&small) as usize, n);
        let loca = s.table(b"loca").unwrap();
        let len = |g: usize| be32(loca, g * 4 + 4).unwrap() - be32(loca, g * 4).unwrap();
        assert!(len(78) > 0);
        assert_eq!(len(81), 0);
        assert!(s.table(b"post").is_none());
        assert!(s.table(b"prep").is_none());
        assert!(s.table(b"GSUB").is_some());
        // O cmap continua inteiro.
        assert_eq!(CharMap::parse(&small).unwrap().glyph('i' as u32), 81);
    }
}
