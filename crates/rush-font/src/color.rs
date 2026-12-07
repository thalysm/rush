//! Emoji colorido (`COLR` v0 + `CPAL`), sem dependências.

use crate::sfnt::{be16, be32, Sfnt};

/// Tabelas `COLR` + `CPAL` de uma fonte, guardadas em memória para pintar
/// glifos coloridos por camadas.
#[derive(Clone, Default)]
pub struct ColorFont {
    colr: Vec<u8>,
    /// Paleta padrão (paleta 0): `[r, g, b, a]` em sRGB não pré-multiplicado.
    palette: Vec<[u8; 4]>,
}

impl ColorFont {
    /// Lê `COLR` e `CPAL` de um sfnt; `None` se a fonte não tem emoji vetorial.
    pub fn parse(sfnt: &[u8]) -> Option<ColorFont> {
        let s = Sfnt::parse(sfnt).ok()?;
        let colr = s.table(b"COLR")?.to_vec();
        let cpal = s.table(b"CPAL")?.to_vec();
        // Cabeçalho mínimo do COLR v0 (14 bytes) e CPAL (14 bytes).
        if colr.len() < 14 || cpal.len() < 14 {
            return None;
        }
        let n_entries = be16(&cpal, 2)? as usize;
        let n_palettes = be16(&cpal, 4)? as usize;
        let n_records = be16(&cpal, 6)? as usize;
        let rec_off = be32(&cpal, 8)? as usize;
        if n_palettes == 0 || n_entries == 0 {
            return None;
        }
        let start_idx = be16(&cpal, 12)? as usize;
        if start_idx + n_entries > n_records || rec_off + (start_idx + n_entries) * 4 > cpal.len() {
            return None;
        }
        let mut palette = Vec::with_capacity(n_entries);
        for i in 0..n_entries {
            let at = rec_off + (start_idx + i) * 4;
            // CPAL armazena BGRA.
            palette.push([cpal[at + 2], cpal[at + 1], cpal[at], cpal[at + 3]]);
        }
        Some(ColorFont { colr, palette })
    }

    /// Camadas coloridas `(glyph_id, Some([r, g, b, a]))` (`None` = cor do
    /// texto, `paletteIndex == 0xFFFF`) em ordem de pintura (fundo → frente).
    pub fn layers(&self, glyph: u16) -> Option<Vec<(u16, Option<[u8; 4]>)>> {
        let n_base = be16(&self.colr, 2)? as usize;
        let base_off = be32(&self.colr, 4)? as usize;
        let layer_off = be32(&self.colr, 8)? as usize;
        let n_layers = be16(&self.colr, 12)? as usize;
        if base_off + n_base * 6 > self.colr.len() {
            return None;
        }
        let mut lo = 0usize;
        let mut hi = n_base;
        let mut found = None;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let at = base_off + mid * 6;
            let g = be16(&self.colr, at)?;
            match g.cmp(&glyph) {
                std::cmp::Ordering::Equal => {
                    found = Some((
                        be16(&self.colr, at + 2)? as usize,
                        be16(&self.colr, at + 4)? as usize,
                    ));
                    break;
                }
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        let (first, count) = found?;
        if count == 0
            || first + count > n_layers
            || layer_off + (first + count) * 4 > self.colr.len()
        {
            return None;
        }
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let at = layer_off + (first + i) * 4;
            let gid = be16(&self.colr, at)?;
            let pidx = be16(&self.colr, at + 2)?;
            let color = if pidx == 0xFFFF {
                None
            } else {
                Some(*self.palette.get(pidx as usize)?)
            };
            out.push((gid, color));
        }
        Some(out)
    }
}

/// Subconjunto mínimo só com os glifos de camadas `gids` mapeados em `cmap`
/// (`0x100000 + i -> gid`), para que rasterizadores que só leem contornos
/// alcançáveis pelo `cmap` carreguem as camadas do `COLR`.
pub fn layer_subset(sfnt: &[u8], gids: &[u16]) -> Option<Vec<u8>> {
    let n = crate::glyph_count(sfnt) as usize;
    let mut keep = vec![false; n];
    let mut sorted: Vec<u16> = gids.iter().copied().filter(|&g| (g as usize) < n).collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return None;
    }
    for &g in &sorted {
        keep[g as usize] = true;
    }
    let sub = crate::subset(sfnt, &mut keep)?;
    let s = Sfnt::parse(&sub).ok()?;
    let mut cmap = Vec::with_capacity(28 + sorted.len() * 12);
    cmap.extend_from_slice(&0u16.to_be_bytes()); // version
    cmap.extend_from_slice(&1u16.to_be_bytes()); // numTables
    cmap.extend_from_slice(&3u16.to_be_bytes()); // platformID: Windows
    cmap.extend_from_slice(&10u16.to_be_bytes()); // encodingID: Unicode full
    cmap.extend_from_slice(&12u32.to_be_bytes()); // offset
                                                  // format 12 subtable
    let sub_len = (16 + sorted.len() * 12) as u32;
    cmap.extend_from_slice(&12u16.to_be_bytes()); // format
    cmap.extend_from_slice(&0u16.to_be_bytes()); // reserved
    cmap.extend_from_slice(&sub_len.to_be_bytes());
    cmap.extend_from_slice(&0u32.to_be_bytes()); // language
    cmap.extend_from_slice(&(sorted.len() as u32).to_be_bytes()); // numGroups
    for (i, &g) in sorted.iter().enumerate() {
        let cp = 0x10_0000u32 + i as u32;
        cmap.extend_from_slice(&cp.to_be_bytes());
        cmap.extend_from_slice(&cp.to_be_bytes());
        cmap.extend_from_slice(&(g as u32).to_be_bytes());
    }
    let mut tables: Vec<([u8; 4], Vec<u8>)> = s
        .tables
        .iter()
        .filter(|&&(t, _, _)| {
            &t != b"cmap" && &t != b"GSUB" && &t != b"GPOS" && &t != b"COLR" && &t != b"CPAL"
        })
        .map(|&(t, o, l)| (t, sub[o..o + l].to_vec()))
        .collect();
    tables.push((*b"cmap", cmap));
    Some(crate::sfnt::build(s.flavor, tables))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sfnt::build;

    #[test]
    fn parses_colr_v0_and_cpal() {
        // 1 paleta, 2 entradas (vermelho e azul em BGRA).
        let mut cpal = Vec::new();
        cpal.extend_from_slice(&0u16.to_be_bytes()); // version
        cpal.extend_from_slice(&2u16.to_be_bytes()); // numPaletteEntries
        cpal.extend_from_slice(&1u16.to_be_bytes()); // numPalettes
        cpal.extend_from_slice(&2u16.to_be_bytes()); // numColorRecords
        cpal.extend_from_slice(&14u32.to_be_bytes()); // colorRecordsArrayOffset
        cpal.extend_from_slice(&0u16.to_be_bytes()); // palette 0 start
        cpal.extend_from_slice(&[0, 0, 255, 255]); // vermelho BGRA
        cpal.extend_from_slice(&[255, 0, 0, 128]); // azul semitransparente BGRA

        // 1 base glyph (gid 42) com 2 camadas (10 com cor 0, 11 com foreground 0xFFFF).
        let mut colr = Vec::new();
        colr.extend_from_slice(&0u16.to_be_bytes()); // version
        colr.extend_from_slice(&1u16.to_be_bytes()); // numBaseGlyphRecords
        colr.extend_from_slice(&14u32.to_be_bytes()); // baseGlyphRecordsOffset
        colr.extend_from_slice(&20u32.to_be_bytes()); // layerRecordsOffset
        colr.extend_from_slice(&2u16.to_be_bytes()); // numLayerRecords
        colr.extend_from_slice(&42u16.to_be_bytes());
        colr.extend_from_slice(&0u16.to_be_bytes());
        colr.extend_from_slice(&2u16.to_be_bytes());
        colr.extend_from_slice(&10u16.to_be_bytes());
        colr.extend_from_slice(&0u16.to_be_bytes());
        colr.extend_from_slice(&11u16.to_be_bytes());
        colr.extend_from_slice(&0xFFFFu16.to_be_bytes());

        let sfnt = build(0x0001_0000, vec![(*b"COLR", colr), (*b"CPAL", cpal)]);
        let cf = ColorFont::parse(&sfnt).expect("color font");
        assert!(cf.layers(99).is_none());
        assert_eq!(
            cf.layers(42).unwrap(),
            vec![(10, Some([255, 0, 0, 255])), (11, None)]
        );
    }
}
