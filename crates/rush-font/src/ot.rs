//! Peças comuns do OpenType Layout (`GSUB`, `GPOS`, `GDEF`), lidas direto
//! dos bytes: cobertura, classes, listas de scripts/recursos/lookups, as
//! classes de glifo do `GDEF` e os deltas de fontes variáveis
//! (`ItemVariationStore` e tabelas `Device` do tipo `VariationIndex`).

use crate::sfnt::{be16, be32};

/// Tag OpenType (`*b"liga"`).
pub type Tag = [u8; 4];

/// Índice de cobertura de `g` na tabela `Coverage` em `off`.
pub(crate) fn coverage(t: &[u8], off: usize, g: u16) -> Option<usize> {
    let n = be16(t, off + 2)? as usize;
    match be16(t, off)? {
        1 => {
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let v = be16(t, off + 4 + mid * 2)?;
                match v.cmp(&g) {
                    std::cmp::Ordering::Equal => return Some(mid),
                    std::cmp::Ordering::Less => lo = mid + 1,
                    std::cmp::Ordering::Greater => hi = mid,
                }
            }
            None
        }
        2 => {
            let (mut lo, mut hi) = (0, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let r = off + 4 + mid * 6;
                let (start, end) = (be16(t, r)?, be16(t, r + 2)?);
                if g < start {
                    hi = mid;
                } else if g > end {
                    lo = mid + 1;
                } else {
                    return Some(be16(t, r + 4)? as usize + (g - start) as usize);
                }
            }
            None
        }
        _ => None,
    }
}

/// Classe de `g` na tabela `ClassDef` em `off` (0 se fora).
pub(crate) fn class_of(t: &[u8], off: usize, g: u16) -> u16 {
    let get = || -> Option<u16> {
        match be16(t, off)? {
            1 => {
                let start = be16(t, off + 2)?;
                let n = be16(t, off + 4)?;
                let i = g.checked_sub(start).filter(|&i| i < n)?;
                be16(t, off + 6 + i as usize * 2)
            }
            2 => {
                let n = be16(t, off + 2)? as usize;
                let (mut lo, mut hi) = (0, n);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let r = off + 4 + mid * 6;
                    let (start, end) = (be16(t, r)?, be16(t, r + 2)?);
                    if g < start {
                        hi = mid;
                    } else if g > end {
                        lo = mid + 1;
                    } else {
                        return be16(t, r + 4);
                    }
                }
                None
            }
            _ => None,
        }
    };
    get().unwrap_or(0)
}

pub(crate) fn i16_at(t: &[u8], o: usize) -> Option<i16> {
    be16(t, o).map(|v| v as i16)
}

/// Fator de uma região de variação nas coordenadas normalizadas.
fn region_scalar(t: &[u8], list: usize, region: u16, coords: &[f32]) -> f32 {
    let axes = be16(t, list).unwrap_or(0) as usize;
    let count = be16(t, list + 2).unwrap_or(0);
    if region >= count {
        return 0.0;
    }
    let base = list + 4 + region as usize * axes * 6;
    let mut s = 1.0f32;
    for a in 0..axes {
        let f = |k: usize| i16_at(t, base + a * 6 + k * 2).unwrap_or(0) as f32 / 16384.0;
        let (start, peak, end) = (f(0), f(1), f(2));
        if start > peak || peak > end || (start < 0.0 && end > 0.0) || peak == 0.0 {
            continue;
        }
        let v = coords.get(a).copied().unwrap_or(0.0);
        if v < start || v > end {
            return 0.0;
        }
        if v == peak {
            continue;
        }
        s *= if v < peak {
            (v - start) / (peak - start)
        } else {
            (end - v) / (end - peak)
        };
    }
    s
}

/// Delta de `(outer, inner)` no `ItemVariationStore` em `store`.
pub(crate) fn ivs_delta(t: &[u8], store: usize, outer: u16, inner: u16, coords: &[f32]) -> f32 {
    let get = || -> Option<f32> {
        if coords.iter().all(|&c| c == 0.0) {
            return Some(0.0);
        }
        let list = store + be32(t, store + 2)? as usize;
        if outer >= be16(t, store + 6)? {
            return Some(0.0);
        }
        let data = store + be32(t, store + 8 + outer as usize * 4)? as usize;
        let items = be16(t, data)?;
        let words_raw = be16(t, data + 2)?;
        let regions = be16(t, data + 4)? as usize;
        if inner >= items {
            return Some(0.0);
        }
        let long = words_raw & 0x8000 != 0;
        let words = (words_raw & 0x7FFF) as usize;
        let (wsize, ssize) = if long { (4, 2) } else { (2, 1) };
        let row = words * wsize + regions.saturating_sub(words) * ssize;
        let mut o = data + 6 + regions * 2 + inner as usize * row;
        let mut total = 0.0;
        for r in 0..regions {
            let (d, step) = if r < words {
                if long {
                    (be32(t, o)? as i32, 4)
                } else {
                    (i16_at(t, o)? as i32, 2)
                }
            } else if long {
                (i16_at(t, o)? as i32, 2)
            } else {
                (*t.get(o)? as i8 as i32, 1)
            };
            o += step;
            if d != 0 {
                let ri = be16(t, data + 6 + r * 2)?;
                total += d as f32 * region_scalar(t, list, ri, coords);
            }
        }
        Some(total)
    };
    get().unwrap_or(0.0)
}

/// `GDEF`: classes de glifo, de anexação de marca, conjuntos de marcas e o
/// armazém de variações.
#[derive(Default)]
pub struct Gdef {
    data: Box<[u8]>,
    classes: usize,
    mark_classes: usize,
    mark_sets: usize,
    store: usize,
}

impl Gdef {
    pub(crate) fn parse(t: &[u8]) -> Gdef {
        let d: Box<[u8]> = t.into();
        let off16 = |o| be16(&d, o).map_or(0, |v| v as usize);
        let minor = be16(&d, 2).unwrap_or(0);
        let classes = off16(4);
        let mark_classes = off16(10);
        let mark_sets = if minor >= 2 { off16(12) } else { 0 };
        let store = if minor >= 3 {
            be32(&d, 14).map_or(0, |v| v as usize)
        } else {
            0
        };
        Gdef {
            data: d,
            classes,
            mark_classes,
            mark_sets,
            store,
        }
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.data.len()
    }

    /// A fonte define classes de glifo?
    pub(crate) fn has_classes(&self) -> bool {
        self.classes != 0
    }

    /// 1 base, 2 ligadura, 3 marca, 4 componente; 0 sem classe.
    pub(crate) fn glyph_class(&self, g: u16) -> u16 {
        if self.classes == 0 {
            return 0;
        }
        class_of(&self.data, self.classes, g)
    }

    pub(crate) fn mark_class(&self, g: u16) -> u16 {
        if self.mark_classes == 0 {
            return 0;
        }
        class_of(&self.data, self.mark_classes, g)
    }

    pub(crate) fn in_mark_set(&self, set: u16, g: u16) -> bool {
        if self.mark_sets == 0 {
            return false;
        }
        let d = &self.data;
        let s = self.mark_sets;
        if set >= be16(d, s + 2).unwrap_or(0) {
            return false;
        }
        be32(d, s + 4 + set as usize * 4).is_some_and(|o| coverage(d, s + o as usize, g).is_some())
    }

    /// Delta de variação (`VariationIndex`).
    pub(crate) fn delta(&self, outer: u16, inner: u16, coords: &[f32]) -> f32 {
        if self.store == 0 || coords.is_empty() {
            return 0.0;
        }
        ivs_delta(&self.data, self.store, outer, inner, coords)
    }
}

/// Delta de uma tabela `Device`/`VariationIndex` em `off` de `t` (as de
/// dicas por ppem são ignoradas, como no Chrome).
pub(crate) fn device_delta(t: &[u8], off: usize, gdef: &Gdef, coords: &[f32]) -> f32 {
    if off == 0 || coords.is_empty() {
        return 0.0;
    }
    match (be16(t, off), be16(t, off + 2), be16(t, off + 4)) {
        (Some(outer), Some(inner), Some(0x8000)) => gdef.delta(outer, inner, coords),
        _ => 0.0,
    }
}

/// Navegação comum a `GSUB` e `GPOS`: scripts, línguas, recursos, lookups.
pub(crate) struct LayoutTable {
    pub data: Box<[u8]>,
}

/// Uma lookup: tipo, `LookupFlag`, subtabelas, conjunto de marcas.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lookup {
    pub off: usize,
    pub kind: u16,
    pub flag: u16,
    pub count: u16,
    pub mfs: u16,
}

pub(crate) const RIGHT_TO_LEFT: u16 = 1;
pub(crate) const IGNORE_MARKS: u16 = 8;
pub(crate) const USE_MARK_FILTERING_SET: u16 = 0x10;

impl LayoutTable {
    pub(crate) fn new(t: &[u8]) -> Option<LayoutTable> {
        (t.len() >= 10 && be16(t, 0)? == 1).then(|| LayoutTable { data: t.into() })
    }

    /// `LangSys` do primeiro script de `scripts` presente (depois `DFLT`,
    /// `dflt`, `latn`), na língua pedida se houver; e se o script achado
    /// foi o pedido.
    pub(crate) fn lang_sys(&self, scripts: &[Tag], lang: Option<Tag>) -> Option<(usize, Tag)> {
        let t = &self.data;
        let list = be16(t, 4)? as usize;
        let n = be16(t, list)? as usize;
        let find = |want: &Tag| -> Option<(usize, Tag)> {
            (0..n).find_map(|i| {
                let r = list + 2 + i * 6;
                (t.get(r..r + 4)? == want)
                    .then(|| be16(t, r + 4).map(|o| (list + o as usize, *want)))?
            })
        };
        let (s, tag) = scripts
            .iter()
            .chain([*b"DFLT", *b"dflt", *b"latn"].iter())
            .find_map(find)?;
        if let Some(lang) = lang {
            let count = be16(t, s + 2)? as usize;
            for i in 0..count {
                let r = s + 4 + i * 6;
                if t.get(r..r + 4) == Some(&lang[..]) {
                    return Some((s + be16(t, r + 4)? as usize, tag));
                }
            }
        }
        let def = be16(t, s)? as usize;
        (def != 0).then_some((s + def, tag))
    }

    /// Recursos `(índice, obrigatório)` de um `LangSys`.
    pub(crate) fn lang_features(&self, ls: usize) -> Vec<(u16, bool)> {
        let t = &self.data;
        let mut out = Vec::new();
        if let Some(req) = be16(t, ls + 2).filter(|&r| r != 0xFFFF) {
            out.push((req, true));
        }
        let n = be16(t, ls + 4).unwrap_or(0) as usize;
        for i in 0..n {
            if let Some(f) = be16(t, ls + 6 + i * 2) {
                out.push((f, false));
            }
        }
        out
    }

    /// Tag e lookups de um recurso.
    pub(crate) fn feature(&self, idx: u16) -> Option<(Tag, Vec<u16>)> {
        let t = &self.data;
        let list = be16(t, 6)? as usize;
        if idx >= be16(t, list)? {
            return None;
        }
        let r = list + 2 + idx as usize * 6;
        let tag: Tag = t.get(r..r + 4)?.try_into().ok()?;
        let fo = list + be16(t, r + 4)? as usize;
        let n = be16(t, fo + 2)? as usize;
        let lookups = (0..n).filter_map(|i| be16(t, fo + 4 + i * 2)).collect();
        Some((tag, lookups))
    }

    pub(crate) fn lookup(&self, li: u16) -> Option<Lookup> {
        let t = &self.data;
        let list = be16(t, 8)? as usize;
        if li >= be16(t, list)? {
            return None;
        }
        let off = list + be16(t, list + 2 + li as usize * 2)? as usize;
        let count = be16(t, off + 4)?;
        let flag = be16(t, off + 2)?;
        let mfs = if flag & USE_MARK_FILTERING_SET != 0 {
            be16(t, off + 6 + count as usize * 2)?
        } else {
            0
        };
        Some(Lookup {
            off,
            kind: be16(t, off)?,
            flag,
            count,
            mfs,
        })
    }

    /// Tipo real e posição de uma subtabela (resolve a extensão, tipo 7 no
    /// `GSUB` e 9 no `GPOS`).
    pub(crate) fn subtable(&self, lk: &Lookup, i: usize, ext_kind: u16) -> Option<(u16, usize)> {
        let t = &self.data;
        let off = lk.off + be16(t, lk.off + 6 + i * 2)? as usize;
        if lk.kind == ext_kind {
            let kind = be16(t, off + 2)?;
            let ext = be32(t, off + 4)? as usize;
            return (kind != ext_kind).then_some((kind, off + ext));
        }
        Some((lk.kind, off))
    }
}
