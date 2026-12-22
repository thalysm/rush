//! Fontes incorporadas: `Type0` + `CIDFontType2` (TrueType em subconjunto,
//! com os ids de glifo originais e `CIDToGIDMap /Identity`) ou
//! `CIDFontType0` (OpenType/CFF inteira, `FontFile3 /OpenType`), larguras
//! (`/W`) e `ToUnicode` para o texto ser selecionável e pesquisável.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use rush_font::Sfnt;

use crate::obj::{name, num, Pdf};

/// Teto de uma fonte CFF incorporada inteira.
const MAX_CFF: usize = 12 << 20;

fn be16(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(at)?, *d.get(at + 1)?]))
}

fn bei16(d: &[u8], at: usize) -> Option<i16> {
    be16(d, at).map(|v| v as i16)
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes([
        *d.get(at)?,
        *d.get(at + 1)?,
        *d.get(at + 2)?,
        *d.get(at + 3)?,
    ]))
}

/// O que o PDF precisa saber de uma face.
pub struct FaceInfo {
    pub upem: f32,
    advances: Vec<u16>,
    bbox: [i16; 4],
    ascent: i16,
    descent: i16,
    cap_height: i16,
    italic_angle: f32,
    fixed: bool,
    weight: u16,
    pub ps_name: String,
    cff: bool,
    sfnt: Vec<u8>,
}

impl FaceInfo {
    pub fn parse(sfnt: Vec<u8>) -> Option<FaceInfo> {
        let (upem, advances, bbox, ascent, descent, cap, angle, fixed, weight, ps, cff) = {
            let s = Sfnt::parse(&sfnt).ok()?;
            let head = s.table(b"head")?;
            let hhea = s.table(b"hhea")?;
            let maxp = s.table(b"maxp")?;
            let hmtx = s.table(b"hmtx").unwrap_or(&[]);
            let upem = be16(head, 18).filter(|&u| u >= 16)? as f32;
            let bbox = [
                bei16(head, 36)?,
                bei16(head, 38)?,
                bei16(head, 40)?,
                bei16(head, 42)?,
            ];
            let ascent = bei16(hhea, 4)?;
            let descent = bei16(hhea, 6)?;
            let n_h = be16(hhea, 34)? as usize;
            let n = be16(maxp, 4)? as usize;
            let mut advances = Vec::with_capacity(n);
            let mut last = 0;
            for g in 0..n {
                if g < n_h {
                    last = be16(hmtx, g * 4).unwrap_or(last);
                }
                advances.push(last);
            }
            let os2 = s.table(b"OS/2");
            let weight = os2.and_then(|t| be16(t, 4)).unwrap_or(400);
            let cap = os2
                .filter(|t| be16(t, 0).unwrap_or(0) >= 2)
                .and_then(|t| bei16(t, 88))
                .filter(|&c| c > 0)
                .unwrap_or(ascent);
            let post = s.table(b"post");
            let angle = post
                .and_then(|t| be32(t, 4))
                .map_or(0.0, |v| v as i32 as f32 / 65536.0);
            let fixed = post.and_then(|t| be32(t, 12)).unwrap_or(0) != 0;
            let ps = s.table(b"name").and_then(ps_name).unwrap_or_default();
            let cff = s.table(b"CFF ").is_some() && s.table(b"glyf").is_none();
            (
                upem, advances, bbox, ascent, descent, cap, angle, fixed, weight, ps, cff,
            )
        };
        Some(FaceInfo {
            upem,
            advances,
            bbox,
            ascent,
            descent,
            cap_height: cap,
            italic_angle: angle,
            fixed,
            weight,
            ps_name: ps,
            cff,
            sfnt,
        })
    }

    /// Avanço do glifo em milésimos do em (a unidade do `/W`).
    pub fn width1000(&self, gid: u16) -> f32 {
        let a = self.advances.get(gid as usize).copied().unwrap_or(0) as f32;
        a * 1000.0 / self.upem
    }

    pub fn embeddable(&self) -> bool {
        !self.cff || self.sfnt.len() <= MAX_CFF
    }

    fn k(&self, v: i16) -> String {
        num(v as f32 * 1000.0 / self.upem)
    }
}

/// Nome PostScript (`nameID` 6) da tabela `name`.
fn ps_name(t: &[u8]) -> Option<String> {
    let count = be16(t, 2)? as usize;
    let base = be16(t, 4)? as usize;
    let mut best: Option<String> = None;
    for i in 0..count {
        let r = 6 + i * 12;
        let (pid, eid, nid) = (be16(t, r)?, be16(t, r + 2)?, be16(t, r + 6)?);
        if nid != 6 {
            continue;
        }
        let len = be16(t, r + 8)? as usize;
        let off = base + be16(t, r + 10)? as usize;
        let raw = t.get(off..off + len)?;
        let s = if pid == 3 || pid == 0 {
            let u: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16_lossy(&u)
        } else if pid == 1 && eid == 0 {
            raw.iter().map(|&b| b as char).collect()
        } else {
            continue;
        };
        let clean: String = s
            .chars()
            .filter(|c| c.is_ascii_graphic() && !"[](){}<>/%".contains(*c))
            .collect();
        if !clean.is_empty() {
            best = Some(clean);
            if pid == 3 {
                break;
            }
        }
    }
    best
}

/// Uma face em uso no documento.
pub struct Embedded {
    /// Nome no dicionário de recursos (`F1`...).
    pub res: String,
    pub id: u32,
    pub info: FaceInfo,
    /// Glifos usados e o texto de cada um (para o `ToUnicode`).
    pub used: BTreeMap<u16, String>,
}

impl Embedded {
    pub fn note(&mut self, gid: u16, text: &str) {
        let e = self.used.entry(gid).or_default();
        if e.is_empty() && !text.is_empty() {
            *e = text.to_string();
        }
    }

    /// Escreve a fonte e os objetos dela (descritor, programa, `ToUnicode`).
    pub fn write(&self, pdf: &mut Pdf, index: usize) {
        let info = &self.info;
        let tag: String = {
            // Prefixo de subconjunto: seis letras maiúsculas, estável.
            let mut h: u32 = 0x811c_9dc5 ^ index as u32;
            for &g in self.used.keys() {
                h = (h ^ g as u32).wrapping_mul(0x0100_0193);
            }
            (0..6)
                .map(|i| (b'A' + ((h >> (i * 5)) % 26) as u8) as char)
                .collect()
        };
        let base = if info.ps_name.is_empty() {
            format!("RushFont{index}")
        } else {
            info.ps_name.clone()
        };
        let base_name = if info.cff {
            base.clone()
        } else {
            format!("{tag}+{base}")
        };
        let cid = pdf.alloc();
        let desc = pdf.alloc();
        let file = pdf.alloc();
        let tounicode = pdf.alloc();

        // Programa da fonte.
        let program_key = if info.cff {
            pdf.stream(file, "/Subtype /OpenType", &info.sfnt, true);
            "FontFile3"
        } else {
            let n = info.advances.len();
            let mut keep = vec![false; n];
            for &g in self.used.keys() {
                if (g as usize) < n {
                    keep[g as usize] = true;
                }
            }
            let sub =
                rush_font::subset_embed(&info.sfnt, &mut keep).unwrap_or_else(|| info.sfnt.clone());
            pdf.stream(file, &format!("/Length1 {}", sub.len()), &sub, true);
            "FontFile2"
        };

        let mut flags = 4; // simbólica (codificação própria)
        if info.fixed {
            flags |= 1;
        }
        if info.italic_angle != 0.0 {
            flags |= 64;
        }
        let stem = 50.0 + (info.weight as f32 / 65.0).powi(2);
        pdf.obj(
            desc,
            &format!(
                "<< /Type /FontDescriptor /FontName {} /Flags {flags} /FontBBox [{} {} {} {}] /ItalicAngle {} /Ascent {} /Descent {} /CapHeight {} /StemV {} /{program_key} {file} 0 R >>",
                name(&base_name),
                info.k(info.bbox[0]),
                info.k(info.bbox[1]),
                info.k(info.bbox[2]),
                info.k(info.bbox[3]),
                num(info.italic_angle),
                info.k(info.ascent),
                info.k(info.descent),
                info.k(info.cap_height),
                num(stem),
            ),
        );

        // Larguras dos glifos usados, em grupos de ids seguidos.
        let mut w = String::from("[");
        let mut run: Vec<(u16, f32)> = Vec::new();
        let flush = |run: &mut Vec<(u16, f32)>, w: &mut String| {
            if let Some(&(first, _)) = run.first() {
                let _ = write!(w, "{first} [");
                for (i, (_, v)) in run.iter().enumerate() {
                    if i > 0 {
                        w.push(' ');
                    }
                    w.push_str(&num(*v));
                }
                w.push(']');
            }
            run.clear();
        };
        for &g in self.used.keys() {
            if run.last().is_some_and(|&(p, _)| p + 1 != g) {
                flush(&mut run, &mut w);
            }
            run.push((g, info.width1000(g)));
        }
        flush(&mut run, &mut w);
        w.push(']');

        let subtype = if info.cff {
            "CIDFontType0"
        } else {
            "CIDFontType2"
        };
        let map = if info.cff {
            ""
        } else {
            " /CIDToGIDMap /Identity"
        };
        pdf.obj(
            cid,
            &format!(
                "<< /Type /Font /Subtype /{subtype} /BaseFont {} /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {desc} 0 R /DW 1000 /W {w}{map} >>",
                name(&base_name)
            ),
        );
        pdf.stream(tounicode, "", to_unicode(&self.used).as_bytes(), true);
        let type0_name = if info.cff {
            format!("{base_name}-Identity-H")
        } else {
            base_name.clone()
        };
        pdf.obj(
            self.id,
            &format!(
                "<< /Type /Font /Subtype /Type0 /BaseFont {} /Encoding /Identity-H /DescendantFonts [{cid} 0 R] /ToUnicode {tounicode} 0 R >>",
                name(&type0_name)
            ),
        );
    }
}

/// CMap `ToUnicode` (glifo → texto UTF-16BE).
pub fn to_unicode(used: &BTreeMap<u16, String>) -> String {
    let mut out = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let entries: Vec<(&u16, &String)> = used.iter().filter(|(_, t)| !t.is_empty()).collect();
    for chunk in entries.chunks(100) {
        let _ = writeln!(out, "{} beginbfchar", chunk.len());
        for (g, t) in chunk {
            let _ = write!(out, "<{:04X}> <", g);
            for u in t.encode_utf16() {
                let _ = write!(out, "{u:04X}");
            }
            out.push_str(">\n");
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tounicode_lists_glyphs() {
        let mut m = BTreeMap::new();
        m.insert(3u16, "A".to_string());
        m.insert(70u16, "fi".to_string());
        m.insert(71u16, String::new());
        let c = to_unicode(&m);
        assert!(c.contains("2 beginbfchar"));
        assert!(c.contains("<0003> <0041>"));
        assert!(c.contains("<0046> <00660069>"));
    }
}
