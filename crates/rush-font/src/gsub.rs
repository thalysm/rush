//! Substituição de glifos (`GSUB`) do OpenType, lida direto dos bytes da
//! tabela (sem montar estruturas: a memória é só a cópia da tabela).
//!
//! Tipos de lookup: 1 (simples), 2 (múltipla), 3 (alternativa: a primeira,
//! ou a de número `valor` do recurso), 4 (ligadura), 5 e 6 (contextual e
//! contextual encadeada, formatos 1 a 3) e 7 (extensão). O tipo 8 (encadeada
//! reversa, usada no árabe) e as `FeatureVariations` não são aplicados.
//!
//! As `LookupFlag` (ignorar bases, ligaduras, marcas; classe de anexação de
//! marcas; conjuntos de marcas) usam as classes do `GDEF`.
//!
//! Como no HarfBuzz para scripts simples, todas as lookups dos recursos
//! pedidos são aplicadas em ordem de índice, cada uma percorrendo o texto
//! inteiro antes da próxima.

use crate::sfnt::{be16, be32, Sfnt};

/// Tag OpenType (`*b"liga"`).
pub type Tag = [u8; 4];

/// Um glifo no buffer de moldagem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub id: u16,
    /// Índice do primeiro caractere (no texto moldado) que gerou o glifo.
    /// Ligaduras ficam com o do primeiro componente; os demais somem.
    pub cluster: u32,
}

/// Aninhamento máximo de lookups contextuais.
const MAX_DEPTH: u8 = 8;

/// Tabelas `GSUB` e `GDEF` de uma fonte.
pub struct Gsub {
    gsub: Box<[u8]>,
    gdef: Box<[u8]>,
}

#[derive(Clone, Copy)]
struct Lookup {
    off: usize,
    kind: u16,
    flag: u16,
    count: u16,
    /// Conjunto de marcas (`UseMarkFilteringSet`).
    mfs: u16,
}

const IGNORE_BASE: u16 = 2;
const IGNORE_LIGATURES: u16 = 4;
const IGNORE_MARKS: u16 = 8;
const USE_MARK_FILTERING_SET: u16 = 0x10;

/// Índice de cobertura de `g` na tabela `Coverage` em `off`.
fn coverage(t: &[u8], off: usize, g: u16) -> Option<usize> {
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
fn class_of(t: &[u8], off: usize, g: u16) -> u16 {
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

/// Script OpenType de um caractere (os comuns, como dígitos e pontuação,
/// não têm).
pub fn script_of(c: char) -> Option<Tag> {
    let c = c as u32;
    Some(match c {
        0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x24F | 0x1E00..=0x1EFF | 0x2C60..=0x2C7F => *b"latn",
        0x370..=0x3FF | 0x1F00..=0x1FFF => *b"grek",
        0x400..=0x52F | 0x1C80..=0x1C8F | 0x2DE0..=0x2DFF | 0xA640..=0xA69F => *b"cyrl",
        0x590..=0x5FF => *b"hebr",
        0x600..=0x6FF | 0x750..=0x77F => *b"arab",
        _ => return None,
    })
}

impl Gsub {
    /// Lê `GSUB` (e `GDEF`, se houver) de um sfnt. `None` sem `GSUB`.
    pub fn parse(sfnt: &[u8]) -> Option<Gsub> {
        let s = Sfnt::parse(sfnt).ok()?;
        let t = s.table(b"GSUB")?;
        if t.len() < 10 || be16(t, 0)? != 1 {
            return None;
        }
        Some(Gsub {
            gsub: t.into(),
            gdef: s.table(b"GDEF").unwrap_or(&[]).into(),
        })
    }

    /// Memória das tabelas copiadas.
    pub fn heap_bytes(&self) -> usize {
        self.gsub.len() + self.gdef.len()
    }

    /// `LangSys` escolhido: o do script pedido, senão `DFLT`, `dflt` ou
    /// `latn`; a língua, se dada e presente, senão o padrão do script.
    fn lang_sys(&self, script: Tag, lang: Option<Tag>) -> Option<usize> {
        let t = &self.gsub;
        let list = be16(t, 4)? as usize;
        let n = be16(t, list)? as usize;
        let find = |want: &Tag| -> Option<usize> {
            (0..n).find_map(|i| {
                let r = list + 2 + i * 6;
                (t.get(r..r + 4)? == want).then(|| be16(t, r + 4).map(|o| list + o as usize))?
            })
        };
        let s = [script, *b"DFLT", *b"dflt", *b"latn"]
            .iter()
            .find_map(find)?;
        if let Some(lang) = lang {
            let count = be16(t, s + 2)? as usize;
            for i in 0..count {
                let r = s + 4 + i * 6;
                if t.get(r..r + 4) == Some(&lang[..]) {
                    return Some(s + be16(t, r + 4)? as usize);
                }
            }
        }
        let def = be16(t, s)? as usize;
        (def != 0).then_some(s + def)
    }

    /// Recursos (índice na `FeatureList`) do `LangSys`, com o obrigatório.
    fn features_of(&self, ls: usize) -> Vec<(u16, bool)> {
        let t = &self.gsub;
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

    fn feature_record(&self, idx: u16) -> Option<(Tag, usize)> {
        let t = &self.gsub;
        let list = be16(t, 6)? as usize;
        if idx >= be16(t, list)? {
            return None;
        }
        let r = list + 2 + idx as usize * 6;
        let tag: Tag = t.get(r..r + 4)?.try_into().ok()?;
        Some((tag, list + be16(t, r + 4)? as usize))
    }

    /// Tags dos recursos disponíveis para o script (diagnóstico e testes).
    pub fn features(&self, script: Tag) -> Vec<Tag> {
        let Some(ls) = self.lang_sys(script, None) else {
            return Vec::new();
        };
        let mut v: Vec<Tag> = self
            .features_of(ls)
            .into_iter()
            .filter_map(|(f, _)| self.feature_record(f).map(|r| r.0))
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Plano de moldagem: as lookups (em ordem de índice, sem repetição) dos
    /// recursos pedidos com valor > 0, cada uma com o valor do recurso (usado
    /// pelas alternativas). O recurso obrigatório do `LangSys` sempre entra.
    pub fn plan(&self, script: Tag, lang: Option<Tag>, features: &[(Tag, u32)]) -> Vec<(u16, u32)> {
        let t = &self.gsub;
        let Some(ls) = self.lang_sys(script, lang) else {
            return Vec::new();
        };
        let mut out: Vec<(u16, u32)> = Vec::new();
        for (fi, required) in self.features_of(ls) {
            let Some((tag, fo)) = self.feature_record(fi) else {
                continue;
            };
            let val = if required {
                1
            } else {
                // A última menção de uma tag vale (como no CSS).
                match features.iter().rev().find(|f| f.0 == tag) {
                    Some(&(_, v)) if v > 0 => v,
                    _ => continue,
                }
            };
            let n = be16(t, fo + 2).unwrap_or(0) as usize;
            for i in 0..n {
                if let Some(l) = be16(t, fo + 4 + i * 2) {
                    out.push((l, val));
                }
            }
        }
        out.sort_unstable();
        // Mesma lookup em dois recursos: fica o maior valor.
        out.dedup_by(|b, a| {
            if a.0 == b.0 {
                a.1 = a.1.max(b.1);
                true
            } else {
                false
            }
        });
        out
    }

    fn lookup(&self, li: u16) -> Option<Lookup> {
        let t = &self.gsub;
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

    /// Tipo e posição reais de uma subtabela (resolve a extensão).
    fn subtable(&self, lk: &Lookup, i: usize) -> Option<(u16, usize)> {
        let t = &self.gsub;
        let off = lk.off + be16(t, lk.off + 6 + i * 2)? as usize;
        if lk.kind == 7 {
            let kind = be16(t, off + 2)?;
            let ext = be32(t, off + 4)? as usize;
            return (kind != 7).then_some((kind, off + ext));
        }
        Some((lk.kind, off))
    }

    fn glyph_class(&self, g: u16) -> u16 {
        match be16(&self.gdef, 4) {
            Some(o) if o != 0 => class_of(&self.gdef, o as usize, g),
            _ => 0,
        }
    }

    fn in_mark_set(&self, set: u16, g: u16) -> bool {
        let d = &self.gdef;
        if be16(d, 2).unwrap_or(0) < 2 {
            return false;
        }
        let Some(sets) = be16(d, 12).filter(|&o| o != 0).map(|o| o as usize) else {
            return false;
        };
        if set >= be16(d, sets + 2).unwrap_or(0) {
            return false;
        }
        be32(d, sets + 4 + set as usize * 4)
            .is_some_and(|o| coverage(d, sets + o as usize, g).is_some())
    }

    /// O glifo é pulado pela lookup (`LookupFlag`)?
    fn skip(&self, lk: &Lookup, g: u16) -> bool {
        if lk.flag & 0xFF1E == 0 || self.gdef.is_empty() {
            return false;
        }
        match self.glyph_class(g) {
            1 => lk.flag & IGNORE_BASE != 0,
            2 => lk.flag & IGNORE_LIGATURES != 0,
            3 => {
                if lk.flag & IGNORE_MARKS != 0 {
                    return true;
                }
                if lk.flag & USE_MARK_FILTERING_SET != 0 {
                    return !self.in_mark_set(lk.mfs, g);
                }
                let want = lk.flag >> 8;
                if want != 0 {
                    let o = be16(&self.gdef, 10).unwrap_or(0) as usize;
                    return o == 0 || class_of(&self.gdef, o, g) != want;
                }
                false
            }
            _ => false,
        }
    }

    fn next(&self, lk: &Lookup, buf: &[Glyph], j: usize) -> Option<usize> {
        (j + 1..buf.len()).find(|&k| !self.skip(lk, buf[k].id))
    }

    fn prev(&self, lk: &Lookup, buf: &[Glyph], j: usize) -> Option<usize> {
        (0..j).rev().find(|&k| !self.skip(lk, buf[k].id))
    }

    /// Aplica o plano ao buffer (glifos de uma mesma fonte, em ordem lógica).
    pub fn apply(&self, plan: &[(u16, u32)], buf: &mut Vec<Glyph>) {
        let limit = buf.len() * 4 + 32;
        let mut budget = buf.len() * 128 + 2048;
        for &(li, val) in plan {
            let Some(lk) = self.lookup(li) else {
                continue;
            };
            let mut i = 0;
            while i < buf.len() {
                if budget == 0 {
                    return;
                }
                budget -= 1;
                if !self.skip(&lk, buf[i].id) {
                    if let Some(next) = self.apply_at(&lk, val, buf, i, 0, limit) {
                        i = next;
                        continue;
                    }
                }
                i += 1;
            }
        }
    }

    /// Aplica a primeira subtabela que casar em `i`; devolve onde continuar.
    fn apply_at(
        &self,
        lk: &Lookup,
        val: u32,
        buf: &mut Vec<Glyph>,
        i: usize,
        depth: u8,
        limit: usize,
    ) -> Option<usize> {
        if i >= buf.len() {
            return None;
        }
        for s in 0..lk.count as usize {
            let Some((kind, off)) = self.subtable(lk, s) else {
                continue;
            };
            let r = match kind {
                1..=4 => self.simple(kind, off, val, lk, buf, i, limit),
                5 => self.context(off, val, lk, buf, i, depth, limit),
                6 => self.chain_context(off, val, lk, buf, i, depth, limit),
                _ => None,
            };
            if r.is_some() {
                return r;
            }
        }
        None
    }

    /// Tipos 1 a 4.
    #[allow(clippy::too_many_arguments)]
    fn simple(
        &self,
        kind: u16,
        off: usize,
        val: u32,
        lk: &Lookup,
        buf: &mut Vec<Glyph>,
        i: usize,
        limit: usize,
    ) -> Option<usize> {
        let t = &self.gsub;
        let g = buf[i].id;
        let fmt = be16(t, off)?;
        let ci = coverage(t, off + be16(t, off + 2)? as usize, g)?;
        match (kind, fmt) {
            (1, 1) => {
                buf[i].id = g.wrapping_add(be16(t, off + 4)?);
                Some(i + 1)
            }
            (1, 2) => {
                if ci >= be16(t, off + 4)? as usize {
                    return None;
                }
                buf[i].id = be16(t, off + 6 + ci * 2)?;
                Some(i + 1)
            }
            (2, 1) => {
                if ci >= be16(t, off + 4)? as usize {
                    return None;
                }
                let so = off + be16(t, off + 6 + ci * 2)? as usize;
                let n = be16(t, so)? as usize;
                if buf.len() + n > limit + 1 {
                    return None;
                }
                let ids = (0..n)
                    .map(|k| be16(t, so + 2 + k * 2))
                    .collect::<Option<Vec<u16>>>()?;
                let cluster = buf[i].cluster;
                buf.splice(i..i + 1, ids.into_iter().map(|id| Glyph { id, cluster }));
                Some(i + n)
            }
            (3, 1) => {
                if ci >= be16(t, off + 4)? as usize {
                    return None;
                }
                let so = off + be16(t, off + 6 + ci * 2)? as usize;
                let n = be16(t, so)? as usize;
                let k = val.max(1) as usize - 1;
                if k >= n {
                    return None;
                }
                buf[i].id = be16(t, so + 2 + k * 2)?;
                Some(i + 1)
            }
            (4, 1) => {
                if ci >= be16(t, off + 4)? as usize {
                    return None;
                }
                let ls = off + be16(t, off + 6 + ci * 2)? as usize;
                let n = be16(t, ls)? as usize;
                let mut pos = Vec::new();
                'ligs: for k in 0..n {
                    let lo = ls + be16(t, ls + 2 + k * 2)? as usize;
                    let lig = be16(t, lo)?;
                    let comps = be16(t, lo + 2)? as usize;
                    if comps == 0 {
                        continue;
                    }
                    pos.clear();
                    let mut j = i;
                    for c in 1..comps {
                        let want = be16(t, lo + 4 + (c - 1) * 2)?;
                        match self.next(lk, buf, j) {
                            Some(nj) if buf[nj].id == want => {
                                pos.push(nj);
                                j = nj;
                            }
                            _ => continue 'ligs,
                        }
                    }
                    buf[i].id = lig;
                    for &p in pos.iter().rev() {
                        buf.remove(p);
                    }
                    return Some(i + 1);
                }
                None
            }
            _ => None,
        }
    }

    /// Casa a entrada (a partir de `i`, já com o primeiro glifo conferido),
    /// o contexto anterior e o posterior. Devolve as posições da entrada.
    #[allow(clippy::too_many_arguments)]
    fn match_ctx(
        &self,
        lk: &Lookup,
        buf: &[Glyph],
        i: usize,
        n_in: usize,
        f_in: &dyn Fn(usize, u16) -> bool,
        n_back: usize,
        f_back: &dyn Fn(usize, u16) -> bool,
        n_ahead: usize,
        f_ahead: &dyn Fn(usize, u16) -> bool,
    ) -> Option<Vec<usize>> {
        let mut pos = Vec::with_capacity(n_in);
        pos.push(i);
        let mut j = i;
        for k in 1..n_in {
            j = self.next(lk, buf, j)?;
            if !f_in(k, buf[j].id) {
                return None;
            }
            pos.push(j);
        }
        let mut b = i;
        for k in 0..n_back {
            b = self.prev(lk, buf, b)?;
            if !f_back(k, buf[b].id) {
                return None;
            }
        }
        let mut a = j;
        for k in 0..n_ahead {
            a = self.next(lk, buf, a)?;
            if !f_ahead(k, buf[a].id) {
                return None;
            }
        }
        Some(pos)
    }

    /// Aplica os `SequenceLookupRecord`s nas posições casadas; devolve a
    /// posição depois da entrada.
    #[allow(clippy::too_many_arguments)]
    fn apply_records(
        &self,
        rec: usize,
        count: usize,
        val: u32,
        buf: &mut Vec<Glyph>,
        mut pos: Vec<usize>,
        depth: u8,
        limit: usize,
    ) -> usize {
        let t = &self.gsub;
        for r in 0..count {
            let (Some(seq), Some(li)) = (be16(t, rec + r * 4), be16(t, rec + r * 4 + 2)) else {
                break;
            };
            let seq = seq as usize;
            if seq >= pos.len() || depth >= MAX_DEPTH {
                continue;
            }
            let p = pos[seq];
            let Some(nested) = self.lookup(li) else {
                continue;
            };
            let before = buf.len();
            if self
                .apply_at(&nested, val, buf, p, depth + 1, limit)
                .is_some()
            {
                let delta = buf.len() as isize - before as isize;
                if delta != 0 {
                    for q in pos.iter_mut().filter(|q| **q > p) {
                        *q = (*q as isize + delta).max(p as isize) as usize;
                    }
                }
            }
        }
        pos.last().map_or(0, |&l| l + 1).min(buf.len())
    }

    /// Tipo 5 (contextual), formatos 1 a 3.
    #[allow(clippy::too_many_arguments)]
    fn context(
        &self,
        off: usize,
        val: u32,
        lk: &Lookup,
        buf: &mut Vec<Glyph>,
        i: usize,
        depth: u8,
        limit: usize,
    ) -> Option<usize> {
        let t = &self.gsub;
        let g = buf[i].id;
        let none = |_: usize, _: u16| true;
        match be16(t, off)? {
            1 | 2 => {
                let fmt2 = be16(t, off)? == 2;
                let ci = coverage(t, off + be16(t, off + 2)? as usize, g)?;
                let (cd, sets_at) = if fmt2 {
                    (off + be16(t, off + 4)? as usize, off + 6)
                } else {
                    (0, off + 4)
                };
                let set_idx = if fmt2 {
                    class_of(t, cd, g) as usize
                } else {
                    ci
                };
                if set_idx >= be16(t, sets_at)? as usize {
                    return None;
                }
                let so = be16(t, sets_at + 2 + set_idx * 2)? as usize;
                if so == 0 {
                    return None;
                }
                let rs = off + so;
                for r in 0..be16(t, rs)? as usize {
                    let ro = rs + be16(t, rs + 2 + r * 2)? as usize;
                    let gc = be16(t, ro)? as usize;
                    let sc = be16(t, ro + 2)? as usize;
                    if gc == 0 {
                        continue;
                    }
                    let inp = ro + 4;
                    let f = |k: usize, g: u16| {
                        let want = be16(t, inp + (k - 1) * 2);
                        if fmt2 {
                            want == Some(class_of(t, cd, g))
                        } else {
                            want == Some(g)
                        }
                    };
                    if let Some(pos) = self.match_ctx(lk, buf, i, gc, &f, 0, &none, 0, &none) {
                        let rec = inp + (gc - 1) * 2;
                        return Some(self.apply_records(rec, sc, val, buf, pos, depth, limit));
                    }
                }
                None
            }
            3 => {
                let gc = be16(t, off + 2)? as usize;
                let sc = be16(t, off + 4)? as usize;
                let cov = |k: usize, g: u16| {
                    be16(t, off + 6 + k * 2)
                        .is_some_and(|o| coverage(t, off + o as usize, g).is_some())
                };
                if gc == 0 || !cov(0, g) {
                    return None;
                }
                let pos = self.match_ctx(lk, buf, i, gc, &cov, 0, &none, 0, &none)?;
                let rec = off + 6 + gc * 2;
                Some(self.apply_records(rec, sc, val, buf, pos, depth, limit))
            }
            _ => None,
        }
    }

    /// Tipo 6 (contextual encadeada), formatos 1 a 3.
    #[allow(clippy::too_many_arguments)]
    fn chain_context(
        &self,
        off: usize,
        val: u32,
        lk: &Lookup,
        buf: &mut Vec<Glyph>,
        i: usize,
        depth: u8,
        limit: usize,
    ) -> Option<usize> {
        let t = &self.gsub;
        let g = buf[i].id;
        match be16(t, off)? {
            fmt @ (1 | 2) => {
                let fmt2 = fmt == 2;
                let ci = coverage(t, off + be16(t, off + 2)? as usize, g)?;
                let (cds, sets_at) = if fmt2 {
                    let cd = |k: usize| -> Option<usize> {
                        Some(off + be16(t, off + 4 + k * 2)? as usize)
                    };
                    ([cd(0)?, cd(1)?, cd(2)?], off + 10)
                } else {
                    ([0; 3], off + 4)
                };
                let set_idx = if fmt2 {
                    class_of(t, cds[1], g) as usize
                } else {
                    ci
                };
                if set_idx >= be16(t, sets_at)? as usize {
                    return None;
                }
                let so = be16(t, sets_at + 2 + set_idx * 2)? as usize;
                if so == 0 {
                    return None;
                }
                let rs = off + so;
                for r in 0..be16(t, rs)? as usize {
                    let ro = rs + be16(t, rs + 2 + r * 2)? as usize;
                    let bc = be16(t, ro)? as usize;
                    let back = ro + 2;
                    let ic = be16(t, back + bc * 2)? as usize;
                    if ic == 0 {
                        continue;
                    }
                    let inp = back + bc * 2 + 2;
                    let lc = be16(t, inp + (ic - 1) * 2)? as usize;
                    let ahead = inp + (ic - 1) * 2 + 2;
                    let sc = be16(t, ahead + lc * 2)? as usize;
                    let rec = ahead + lc * 2 + 2;
                    let test = |arr: usize, cd: usize, k: usize, g: u16| {
                        let want = be16(t, arr + k * 2);
                        if fmt2 {
                            want == Some(class_of(t, cd, g))
                        } else {
                            want == Some(g)
                        }
                    };
                    let f_in = |k: usize, g: u16| test(inp, cds[1], k - 1, g);
                    let f_back = |k: usize, g: u16| test(back, cds[0], k, g);
                    let f_ahead = |k: usize, g: u16| test(ahead, cds[2], k, g);
                    if let Some(pos) =
                        self.match_ctx(lk, buf, i, ic, &f_in, bc, &f_back, lc, &f_ahead)
                    {
                        return Some(self.apply_records(rec, sc, val, buf, pos, depth, limit));
                    }
                }
                None
            }
            3 => {
                let bc = be16(t, off + 2)? as usize;
                let back = off + 4;
                let ic = be16(t, back + bc * 2)? as usize;
                let inp = back + bc * 2 + 2;
                let lc = be16(t, inp + ic * 2)? as usize;
                let ahead = inp + ic * 2 + 2;
                let sc = be16(t, ahead + lc * 2)? as usize;
                let rec = ahead + lc * 2 + 2;
                let cov = |arr: usize, k: usize, g: u16| {
                    be16(t, arr + k * 2).is_some_and(|o| coverage(t, off + o as usize, g).is_some())
                };
                if ic == 0 || !cov(inp, 0, g) {
                    return None;
                }
                let f_in = |k: usize, g: u16| cov(inp, k, g);
                let f_back = |k: usize, g: u16| cov(back, k, g);
                let f_ahead = |k: usize, g: u16| cov(ahead, k, g);
                let pos = self.match_ctx(lk, buf, i, ic, &f_in, bc, &f_back, lc, &f_ahead)?;
                Some(self.apply_records(rec, sc, val, buf, pos, depth, limit))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn be(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_be_bytes()).collect()
    }

    #[test]
    fn coverage_and_class_formats() {
        let c1 = be(&[1, 3, 5, 9, 20]);
        assert_eq!(coverage(&c1, 0, 9), Some(1));
        assert_eq!(coverage(&c1, 0, 10), None);
        let c2 = be(&[2, 2, 10, 20, 0, 30, 31, 11]);
        assert_eq!(coverage(&c2, 0, 15), Some(5));
        assert_eq!(coverage(&c2, 0, 31), Some(12));
        assert_eq!(coverage(&c2, 0, 25), None);
        let d1 = be(&[1, 5, 3, 7, 0, 2]);
        assert_eq!(
            (
                class_of(&d1, 0, 5),
                class_of(&d1, 0, 7),
                class_of(&d1, 0, 8)
            ),
            (7, 2, 0)
        );
        let d2 = be(&[2, 1, 40, 49, 3]);
        assert_eq!((class_of(&d2, 0, 45), class_of(&d2, 0, 50)), (3, 0));
    }

    #[test]
    fn scripts() {
        assert_eq!(script_of('a'), Some(*b"latn"));
        assert_eq!(script_of('é'), Some(*b"latn"));
        assert_eq!(script_of('Ж'), Some(*b"cyrl"));
        assert_eq!(script_of('1'), None);
    }
}
