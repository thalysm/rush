//! Kerning de pares: recurso `kern` da tabela `GPOS` (PairPos formatos 1 e 2,
//! inclusive via Extension) e, sem ele, a tabela `kern` antiga (formato 0).
//!
//! Só o ajuste de avanço horizontal do primeiro glifo (`XAdvance` do
//! `valueRecord1`), que é o que o kerning de texto latino usa na prática.
//! Os valores são os padrões da fonte (deltas de fontes variáveis em tabelas
//! `Device`/`VariationIndex` são ignorados).

use crate::sfnt::{be16, Sfnt};

#[derive(Clone, Debug)]
enum Coverage {
    List(Vec<u16>),
    /// (início, fim, índice de cobertura do início)
    Ranges(Vec<(u16, u16, u16)>),
}

impl Coverage {
    fn parse(t: &[u8], off: usize) -> Option<Self> {
        let fmt = be16(t, off)?;
        let n = be16(t, off + 2)? as usize;
        match fmt {
            1 => {
                let v = (0..n)
                    .map(|i| be16(t, off + 4 + i * 2))
                    .collect::<Option<Vec<_>>>()?;
                Some(Coverage::List(v))
            }
            2 => {
                let v = (0..n)
                    .map(|i| {
                        let o = off + 4 + i * 6;
                        Some((be16(t, o)?, be16(t, o + 2)?, be16(t, o + 4)?))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(Coverage::Ranges(v))
            }
            _ => None,
        }
    }

    fn index(&self, g: u16) -> Option<usize> {
        match self {
            Coverage::List(v) => v.binary_search(&g).ok(),
            Coverage::Ranges(v) => {
                let i = v.partition_point(|r| r.1 < g);
                let r = v.get(i)?;
                (r.0 <= g).then(|| (r.2 + (g - r.0)) as usize)
            }
        }
    }
}

#[derive(Clone, Debug)]
enum ClassDef {
    Array { start: u16, classes: Vec<u16> },
    Ranges(Vec<(u16, u16, u16)>),
}

impl ClassDef {
    fn parse(t: &[u8], off: usize) -> Option<Self> {
        match be16(t, off)? {
            1 => {
                let start = be16(t, off + 2)?;
                let n = be16(t, off + 4)? as usize;
                let classes = (0..n)
                    .map(|i| be16(t, off + 6 + i * 2))
                    .collect::<Option<Vec<_>>>()?;
                Some(ClassDef::Array { start, classes })
            }
            2 => {
                let n = be16(t, off + 2)? as usize;
                let v = (0..n)
                    .map(|i| {
                        let o = off + 4 + i * 6;
                        Some((be16(t, o)?, be16(t, o + 2)?, be16(t, o + 4)?))
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(ClassDef::Ranges(v))
            }
            _ => None,
        }
    }

    fn class(&self, g: u16) -> u16 {
        match self {
            ClassDef::Array { start, classes } => g
                .checked_sub(*start)
                .and_then(|i| classes.get(i as usize).copied())
                .unwrap_or(0),
            ClassDef::Ranges(v) => {
                let i = v.partition_point(|r| r.1 < g);
                v.get(i).filter(|r| r.0 <= g).map_or(0, |r| r.2)
            }
        }
    }
}

#[derive(Clone, Debug)]
enum Sub {
    /// Formato 1: pares explícitos por primeiro glifo (segundo, ajuste).
    Pairs {
        cov: Coverage,
        sets: Vec<Vec<(u16, i16)>>,
    },
    /// Formato 2: matriz de classes.
    Classes {
        cov: Coverage,
        c1: ClassDef,
        c2: ClassDef,
        n2: usize,
        vals: Vec<i16>,
    },
}

/// Ajustes de kerning de uma fonte, em unidades da fonte.
#[derive(Clone, Debug, Default)]
pub struct Kerning {
    lookups: Vec<Vec<Sub>>,
    /// Tabela `kern` antiga: ((esquerdo << 16) | direito, ajuste), ordenada.
    legacy: Vec<(u32, i16)>,
}

/// Bytes de um ValueRecord e a posição do `XAdvance` dentro dele.
fn value_layout(fmt: u16) -> (usize, Option<usize>) {
    let size = (fmt & 0xFF).count_ones() as usize * 2;
    let xadv = (fmt & 4 != 0).then(|| (fmt & 3).count_ones() as usize * 2);
    (size, xadv)
}

fn read_i16(t: &[u8], o: usize) -> Option<i16> {
    be16(t, o).map(|v| v as i16)
}

fn pair_pos(t: &[u8], off: usize) -> Option<Sub> {
    let fmt = be16(t, off)?;
    let cov = Coverage::parse(t, off + be16(t, off + 2)? as usize)?;
    let vf1 = be16(t, off + 4)?;
    let vf2 = be16(t, off + 6)?;
    let (s1, x1) = value_layout(vf1);
    let (s2, _) = value_layout(vf2);
    match fmt {
        1 => {
            let n = be16(t, off + 8)? as usize;
            let mut sets = Vec::with_capacity(n);
            for i in 0..n {
                let so = off + be16(t, off + 10 + i * 2)? as usize;
                let count = be16(t, so)? as usize;
                let rec = 2 + s1 + s2;
                let mut v = Vec::with_capacity(count);
                for k in 0..count {
                    let r = so + 2 + k * rec;
                    let second = be16(t, r)?;
                    let adj = match x1 {
                        Some(x) => read_i16(t, r + 2 + x)?,
                        None => 0,
                    };
                    if adj != 0 {
                        v.push((second, adj));
                    }
                }
                v.sort_unstable_by_key(|p| p.0);
                sets.push(v);
            }
            Some(Sub::Pairs { cov, sets })
        }
        2 => {
            let c1 = ClassDef::parse(t, off + be16(t, off + 8)? as usize)?;
            let c2 = ClassDef::parse(t, off + be16(t, off + 10)? as usize)?;
            let n1 = be16(t, off + 12)? as usize;
            let n2 = be16(t, off + 14)? as usize;
            if n1 * n2 > 1 << 20 {
                return None;
            }
            let rec = s1 + s2;
            let mut vals = vec![0i16; n1 * n2];
            if let Some(x) = x1 {
                for (i, v) in vals.iter_mut().enumerate() {
                    *v = read_i16(t, off + 16 + i * rec + x)?;
                }
            }
            Some(Sub::Classes {
                cov,
                c1,
                c2,
                n2,
                vals,
            })
        }
        _ => None,
    }
}

/// Índices das lookups do recurso `kern` (script `latn`, senão `DFLT`, senão
/// todos os recursos `kern`).
fn kern_lookups(t: &[u8]) -> Option<Vec<u16>> {
    let scripts = be16(t, 4)? as usize;
    let features = be16(t, 6)? as usize;
    let feat_count = be16(t, features)? as usize;
    let mut feature_ids: Option<Vec<u16>> = None;
    let script_count = be16(t, scripts)? as usize;
    let mut pick = None;
    for want in [b"latn", b"DFLT"] {
        for i in 0..script_count {
            let r = scripts + 2 + i * 6;
            if t.get(r..r + 4)? == want {
                pick = Some(scripts + be16(t, r + 4)? as usize);
                break;
            }
        }
        if pick.is_some() {
            break;
        }
    }
    if let Some(s) = pick {
        let def = be16(t, s)? as usize;
        if def != 0 {
            let ls = s + def;
            let n = be16(t, ls + 4)? as usize;
            feature_ids = Some(
                (0..n)
                    .map(|i| be16(t, ls + 6 + i * 2))
                    .collect::<Option<Vec<_>>>()?,
            );
        }
    }
    let ids: Vec<u16> = feature_ids.unwrap_or_else(|| (0..feat_count as u16).collect());
    let mut lookups = Vec::new();
    for id in ids {
        let r = features + 2 + id as usize * 6;
        if t.get(r..r + 4) != Some(b"kern") {
            continue;
        }
        let f = features + be16(t, r + 4)? as usize;
        let n = be16(t, f + 2)? as usize;
        for i in 0..n {
            lookups.push(be16(t, f + 4 + i * 2)?);
        }
    }
    lookups.sort_unstable();
    lookups.dedup();
    Some(lookups)
}

fn parse_gpos(t: &[u8]) -> Option<Vec<Vec<Sub>>> {
    let list = be16(t, 8)? as usize;
    let count = be16(t, list)? as usize;
    let mut out = Vec::new();
    for li in kern_lookups(t)? {
        if li as usize >= count {
            continue;
        }
        let lo = list + be16(t, list + 2 + li as usize * 2)? as usize;
        let kind = be16(t, lo)?;
        let n = be16(t, lo + 4)? as usize;
        let mut subs = Vec::new();
        for i in 0..n {
            let mut so = lo + be16(t, lo + 6 + i * 2)? as usize;
            let mut k = kind;
            if k == 9 {
                // Extension: o subtable real fica num deslocamento de 32 bits.
                k = be16(t, so + 2)?;
                let ext = crate::sfnt::be32(t, so + 4)? as usize;
                so += ext;
            }
            if k == 2 {
                if let Some(s) = pair_pos(t, so) {
                    subs.push(s);
                }
            }
        }
        if !subs.is_empty() {
            out.push(subs);
        }
    }
    Some(out)
}

fn parse_legacy(t: &[u8]) -> Vec<(u32, i16)> {
    let mut out = Vec::new();
    let (Some(0), Some(n)) = (be16(t, 0), be16(t, 2)) else {
        return out;
    };
    let mut o = 4usize;
    for _ in 0..n {
        let (Some(len), Some(cov)) = (be16(t, o + 2), be16(t, o + 4)) else {
            break;
        };
        // Formato 0, horizontal, sem mínimo nem perpendicular.
        if cov >> 8 == 0 && cov & 0x7 == 1 {
            let pairs = be16(t, o + 6).unwrap_or(0) as usize;
            for k in 0..pairs {
                let r = o + 14 + k * 6;
                let (Some(l), Some(rg), Some(v)) = (be16(t, r), be16(t, r + 2), read_i16(t, r + 4))
                else {
                    break;
                };
                out.push((((l as u32) << 16) | rg as u32, v));
            }
        }
        if len == 0 {
            break;
        }
        o += len as usize;
    }
    out.sort_unstable_by_key(|p| p.0);
    out.dedup_by_key(|p| p.0);
    out
}

impl Kerning {
    /// Lê o kerning de um sfnt. `None` se a fonte não tem nenhum.
    pub fn parse(sfnt: &[u8]) -> Option<Kerning> {
        let s = Sfnt::parse(sfnt).ok()?;
        let lookups = s.table(b"GPOS").and_then(parse_gpos).unwrap_or_default();
        let legacy = if lookups.is_empty() {
            s.table(b"kern").map(parse_legacy).unwrap_or_default()
        } else {
            Vec::new()
        };
        (!lookups.is_empty() || !legacy.is_empty()).then_some(Kerning { lookups, legacy })
    }

    /// Ajuste (unidades da fonte) do avanço de `left` quando seguido de `right`.
    pub fn get(&self, left: u16, right: u16) -> i16 {
        if !self.legacy.is_empty() {
            let key = ((left as u32) << 16) | right as u32;
            return self
                .legacy
                .binary_search_by_key(&key, |p| p.0)
                .map_or(0, |i| self.legacy[i].1);
        }
        let mut total = 0i32;
        for subs in &self.lookups {
            for s in subs {
                match s {
                    Sub::Pairs { cov, sets } => {
                        let Some(i) = cov.index(left) else { continue };
                        let Some(set) = sets.get(i) else { continue };
                        if let Ok(k) = set.binary_search_by_key(&right, |p| p.0) {
                            total += set[k].1 as i32;
                            break;
                        }
                    }
                    Sub::Classes {
                        cov,
                        c1,
                        c2,
                        n2,
                        vals,
                    } => {
                        if cov.index(left).is_none() {
                            continue;
                        }
                        let a = c1.class(left) as usize;
                        let b = c2.class(right) as usize;
                        if b < *n2 {
                            total += vals.get(a * n2 + b).copied().unwrap_or(0) as i32;
                        }
                        break;
                    }
                }
            }
        }
        total.clamp(i16::MIN as i32, i16::MAX as i32) as i16
    }

    /// Memória aproximada (bytes) das tabelas lidas.
    pub fn heap_bytes(&self) -> usize {
        let cov = |c: &Coverage| match c {
            Coverage::List(v) => v.len() * 2,
            Coverage::Ranges(v) => v.len() * 6,
        };
        let cd = |c: &ClassDef| match c {
            ClassDef::Array { classes, .. } => classes.len() * 2,
            ClassDef::Ranges(v) => v.len() * 6,
        };
        let subs: usize = self
            .lookups
            .iter()
            .flatten()
            .map(|s| match s {
                Sub::Pairs { cov: c, sets } => {
                    cov(c) + sets.iter().map(|v| v.len() * 4 + 24).sum::<usize>()
                }
                Sub::Classes {
                    cov: c,
                    c1,
                    c2,
                    vals,
                    ..
                } => cov(c) + cd(c1) + cd(c2) + vals.len() * 2,
            })
            .sum();
        subs + self.legacy.len() * 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_and_classes() {
        let c = Coverage::Ranges(vec![(10, 20, 0), (30, 31, 11)]);
        assert_eq!(c.index(10), Some(0));
        assert_eq!(c.index(20), Some(10));
        assert_eq!(c.index(31), Some(12));
        assert_eq!(c.index(25), None);
        let d = ClassDef::Ranges(vec![(5, 9, 2), (40, 40, 7)]);
        assert_eq!((d.class(5), d.class(40), d.class(41)), (2, 7, 0));
        let a = ClassDef::Array {
            start: 3,
            classes: vec![1, 0, 4],
        };
        assert_eq!((a.class(2), a.class(5), a.class(6)), (0, 4, 0));
    }

    #[test]
    fn value_record_layout() {
        assert_eq!(value_layout(0x0004), (2, Some(0)));
        assert_eq!(value_layout(0x0005), (4, Some(2)));
        assert_eq!(value_layout(0x0000), (0, None));
        assert_eq!(value_layout(0x00FF), (16, Some(4)));
    }
}
