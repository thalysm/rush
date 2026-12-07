//! Aplicação das lookups do `GSUB` (tipos 1–8) e do `GPOS` (tipos 1–9)
//! sobre o buffer, no modelo do HarfBuzz: máscaras por glifo, `LookupFlag`,
//! junções (ZWJ/ZWNJ) puláveis, ids de ligadura para as marcas e anexações
//! (marca e cursiva) resolvidas no fim.

use super::{Buf, GlyphInfo, ATTACH_CURSIVE, ATTACH_MARK};
use crate::ot::{
    class_of, coverage, device_delta, i16_at, Gdef, LayoutTable, Lookup, IGNORE_MARKS,
    RIGHT_TO_LEFT, USE_MARK_FILTERING_SET,
};
use crate::sfnt::be16;

/// Classes de glifo nas `props` (os mesmos bits do `LookupFlag`).
pub(crate) const BASE: u8 = 0x02;
pub(crate) const LIGATURE: u8 = 0x04;
pub(crate) const MARK: u8 = 0x08;
pub(crate) const CLASS_MASK: u8 = 0x0E;
pub(crate) const SUBSTITUTED: u8 = 0x10;
pub(crate) const LIGATED: u8 = 0x20;
pub(crate) const MULTIPLIED: u8 = 0x40;

/// Aninhamento máximo de lookups contextuais.
const MAX_DEPTH: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Skip {
    No,
    Yes,
    Maybe,
}

/// Uma lookup a aplicar e o modo como ela casa.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LookupMap {
    pub index: u16,
    pub mask: u32,
    pub auto_zwnj: bool,
    pub auto_zwj: bool,
    pub per_syllable: bool,
    /// Valor do recurso (alternativas).
    pub value: u32,
}

/// Contexto de aplicação de uma tabela (`GSUB` ou `GPOS`).
pub(crate) struct Apply<'a> {
    pub t: &'a LayoutTable,
    pub gdef: &'a Gdef,
    pub coords: &'a [f32],
    pub gpos: bool,
    pub map: LookupMap,
    /// Orçamento de operações (proteção contra fontes patológicas).
    pub budget: usize,
}

impl GlyphInfo {
    #[inline]
    pub(crate) fn is_mark(&self) -> bool {
        self.props & MARK != 0
    }
    #[inline]
    pub(crate) fn is_ligature(&self) -> bool {
        self.props & LIGATURE != 0
    }
    #[inline]
    pub(crate) fn is_base(&self) -> bool {
        self.props & BASE != 0
    }
    #[inline]
    pub(crate) fn ligated(&self) -> bool {
        self.props & LIGATED != 0
    }
    #[inline]
    pub(crate) fn multiplied(&self) -> bool {
        self.props & MULTIPLIED != 0
    }
    #[inline]
    pub(crate) fn substituted(&self) -> bool {
        self.props & SUBSTITUTED != 0
    }
    pub(crate) fn ligated_and_didnt_multiply(&self) -> bool {
        self.ligated() && !self.multiplied()
    }
    #[inline]
    pub(crate) fn lig_id(&self) -> u8 {
        self.lig >> 5
    }
    #[inline]
    fn lig_is_base(&self) -> bool {
        self.lig & 0x10 != 0
    }
    #[inline]
    pub(crate) fn lig_comp(&self) -> u8 {
        if self.lig_is_base() {
            0
        } else {
            self.lig & 0x0F
        }
    }
    pub(crate) fn lig_num_comps(&self) -> u8 {
        if self.is_ligature() && self.lig_is_base() {
            self.lig & 0x0F
        } else {
            1
        }
    }
    fn set_lig_for_ligature(&mut self, id: u8, comps: u8) {
        self.lig = (id << 5) | 0x10 | (comps & 0x0F);
    }
    fn set_lig_for_mark(&mut self, id: u8, comp: u8) {
        self.lig = (id << 5) | (comp & 0x0F);
    }
}

impl Buf {
    fn alloc_lig_id(&mut self) -> u8 {
        let id = self.next_lig & 7;
        self.next_lig = if id >= 7 { 1 } else { id + 1 };
        if id == 0 {
            return self.alloc_lig_id();
        }
        id
    }

    /// Junta os clusters de `start..end` no menor.
    pub(crate) fn merge_clusters(&mut self, start: usize, end: usize) {
        let (mut start, mut end) = (start, end.min(self.info.len()));
        if end <= start + 1 {
            return;
        }
        let info = &mut self.info;
        let min = info[start..end]
            .iter()
            .map(|g| g.cluster)
            .min()
            .unwrap_or(0);
        // Estende para os vizinhos que já estavam no mesmo aglomerado.
        if min != info[end - 1].cluster {
            while end < info.len() && info[end - 1].cluster == info[end].cluster {
                end += 1;
            }
        }
        if min != info[start].cluster {
            while start > 0 && info[start - 1].cluster == info[start].cluster {
                start -= 1;
            }
        }
        for g in &mut info[start..end] {
            g.cluster = min;
        }
    }
}

/// Lê um ValueRecord: `(x_off, y_off, x_adv)` em unidades da fonte.
fn value_record(
    t: &[u8],
    o: usize,
    fmt: u16,
    base: usize,
    gdef: &Gdef,
    coords: &[f32],
) -> (i32, i32, i32) {
    let mut p = o;
    let mut rd = |bit: u16| -> i32 {
        if fmt & bit == 0 {
            return 0;
        }
        let v = i16_at(t, p).unwrap_or(0) as i32;
        p += 2;
        v
    };
    let (mut xo, mut yo, mut xa) = (rd(1), rd(2), rd(4));
    let _ya = rd(8);
    if fmt & 0xF0 != 0 && !coords.is_empty() {
        let mut dev = |bit: u16| -> f32 {
            if fmt & bit == 0 {
                return 0.0;
            }
            let d = be16(t, p).unwrap_or(0) as usize;
            p += 2;
            if d == 0 {
                return 0.0;
            }
            device_delta(t, base + d, gdef, coords)
        };
        xo += dev(0x10).round() as i32;
        yo += dev(0x20).round() as i32;
        xa += dev(0x40).round() as i32;
    }
    (xo, yo, xa)
}

fn value_size(fmt: u16) -> usize {
    (fmt & 0xFF).count_ones() as usize * 2
}

/// Ponto de uma `Anchor` (com deltas de variação no formato 3).
fn anchor(t: &[u8], off: usize, gdef: &Gdef, coords: &[f32]) -> (f32, f32) {
    let fmt = be16(t, off).unwrap_or(0);
    let x = i16_at(t, off + 2).unwrap_or(0) as f32;
    let y = i16_at(t, off + 4).unwrap_or(0) as f32;
    if fmt == 3 && !coords.is_empty() {
        let dx = be16(t, off + 6).unwrap_or(0) as usize;
        let dy = be16(t, off + 8).unwrap_or(0) as usize;
        let ddx = if dx != 0 {
            device_delta(t, off + dx, gdef, coords)
        } else {
            0.0
        };
        let ddy = if dy != 0 {
            device_delta(t, off + dy, gdef, coords)
        } else {
            0.0
        };
        return (x + ddx, y + ddy);
    }
    (x, y)
}

impl<'a> Apply<'a> {
    /// A lookup enxerga este glifo (`LookupFlag` e classes do `GDEF`)?
    fn check_props(&self, lk: &Lookup, flag: u16, g: &GlyphInfo) -> bool {
        let props = g.props & CLASS_MASK;
        if props as u16 & flag & 0x0E != 0 {
            return false;
        }
        if props & MARK != 0 {
            if flag & USE_MARK_FILTERING_SET != 0 {
                return self.gdef.in_mark_set(lk.mfs, g.glyph);
            }
            let want = flag >> 8;
            if want != 0 {
                return self.gdef.mark_class(g.glyph) == want;
            }
        }
        true
    }

    fn may_skip(&self, lk: &Lookup, flag: u16, g: &GlyphInfo, ctx: bool) -> Skip {
        if !self.check_props(lk, flag, g) {
            return Skip::Yes;
        }
        let ignore_zwnj = self.gpos || ctx || self.map.auto_zwnj;
        let ignore_zwj = self.gpos || ctx || self.map.auto_zwj;
        if g.is_ignorable() && (ignore_zwnj || !g.is_zwnj()) && (ignore_zwj || !g.is_zwj()) {
            return Skip::Maybe;
        }
        Skip::No
    }

    /// Próximo glifo (para a frente ou para trás) que casa com `pred`,
    /// pulando o que a lookup ignora. `ctx`: contexto (sem conferir a
    /// máscara nem a sílaba).
    #[allow(clippy::too_many_arguments)]
    fn seek(
        &self,
        buf: &Buf,
        lk: &Lookup,
        flag: u16,
        from: usize,
        forward: bool,
        ctx: bool,
        syllable: u8,
        pred: Option<&dyn Fn(&GlyphInfo) -> bool>,
    ) -> Option<usize> {
        let n = buf.info.len();
        let mut j = from;
        loop {
            if forward {
                j += 1;
                if j >= n {
                    return None;
                }
            } else {
                if j == 0 {
                    return None;
                }
                j -= 1;
            }
            let g = &buf.info[j];
            let skip = self.may_skip(lk, flag, g, ctx);
            if skip == Skip::Yes {
                continue;
            }
            // Casa: sim, não ou "talvez" (sem predicado); o talvez só vale
            // para glifos que não se podem pular (como no HarfBuzz).
            let mask_ok = ctx || g.mask & self.map.mask != 0;
            let syl_ok = ctx || syllable == 0 || g.syllable == syllable;
            let m = match pred {
                _ if !(mask_ok && syl_ok) => Skip::No,
                Some(p) => {
                    if p(g) {
                        Skip::Yes
                    } else {
                        Skip::No
                    }
                }
                None => Skip::Maybe,
            };
            if m == Skip::Yes || (m == Skip::Maybe && skip == Skip::No) {
                return Some(j);
            }
            if skip == Skip::No {
                return None;
            }
        }
    }

    /// Aplica a lookup ao buffer inteiro.
    pub(crate) fn apply_lookup(&mut self, buf: &mut Buf) {
        let Some(lk) = self.t.lookup(self.map.index) else {
            return;
        };
        let reverse = !self.gpos && self.lookup_kind(&lk) == 8;
        if reverse {
            let mut i = buf.info.len();
            while i > 0 {
                i -= 1;
                if self.budget == 0 {
                    return;
                }
                self.budget -= 1;
                let g = buf.info[i];
                if g.mask & self.map.mask != 0 && self.check_props(&lk, lk.flag, &g) {
                    self.apply_at(buf, &lk, i, 0);
                }
            }
            return;
        }
        let mut i = 0;
        while i < buf.info.len() {
            if self.budget == 0 {
                return;
            }
            self.budget -= 1;
            let g = buf.info[i];
            if g.mask & self.map.mask != 0 && self.check_props(&lk, lk.flag, &g) {
                let len = buf.info.len();
                if let Some(next) = self.apply_at(buf, &lk, i, 0) {
                    // `next == i` só avança se o glifo saiu (apagado).
                    i = if next > i || buf.info.len() < len {
                        next
                    } else {
                        i + 1
                    };
                    continue;
                }
            }
            i += 1;
        }
    }

    fn lookup_kind(&self, lk: &Lookup) -> u16 {
        let ext = if self.gpos { 9 } else { 7 };
        if lk.kind == ext {
            self.t.subtable(lk, 0, ext).map_or(lk.kind, |s| s.0)
        } else {
            lk.kind
        }
    }

    /// Aplica a primeira subtabela que casar em `i`; devolve onde seguir.
    fn apply_at(&mut self, buf: &mut Buf, lk: &Lookup, i: usize, depth: u8) -> Option<usize> {
        if i >= buf.info.len() {
            return None;
        }
        let ext = if self.gpos { 9 } else { 7 };
        for s in 0..lk.count as usize {
            let Some((kind, off)) = self.t.subtable(lk, s, ext) else {
                continue;
            };
            let r = if self.gpos {
                match kind {
                    1 => self.single_pos(buf, off, i),
                    2 => self.pair_pos(buf, lk, off, i),
                    3 => self.cursive(buf, lk, off, i),
                    4 => self.mark_base(buf, lk, off, i),
                    5 => self.mark_lig(buf, lk, off, i),
                    6 => self.mark_mark(buf, lk, off, i),
                    7 => self.context(buf, lk, off, i, depth),
                    8 => self.chain_context(buf, lk, off, i, depth),
                    _ => None,
                }
            } else {
                match kind {
                    1..=4 => self.simple_subst(buf, lk, kind, off, i),
                    5 => self.context(buf, lk, off, i, depth),
                    6 => self.chain_context(buf, lk, off, i, depth),
                    8 => self.reverse_chain(buf, lk, off, i),
                    _ => None,
                }
            };
            if r.is_some() {
                return r;
            }
        }
        None
    }

    /// Classe do glifo novo (do `GDEF`, ou a sugerida).
    fn set_glyph(&self, g: &mut GlyphInfo, id: u16, guess: u8, extra: u8) {
        g.glyph = id;
        let class = match self.gdef.glyph_class(id) {
            1 => BASE,
            2 => LIGATURE,
            3 => MARK,
            _ if self.gdef.has_classes() => 0,
            _ => {
                if guess != 0 {
                    guess
                } else {
                    g.props & CLASS_MASK
                }
            }
        };
        let mut keep = g.props & (SUBSTITUTED | LIGATED | MULTIPLIED);
        if extra & LIGATED != 0 {
            // Como o Uniscribe: vale só a última entre ligar e multiplicar.
            keep &= !MULTIPLIED;
        }
        g.props = keep | class | SUBSTITUTED | extra;
    }

    /// `GSUB` 1 a 4.
    fn simple_subst(
        &mut self,
        buf: &mut Buf,
        lk: &Lookup,
        kind: u16,
        off: usize,
        i: usize,
    ) -> Option<usize> {
        let t = &self.t.data;
        let g = buf.info[i].glyph;
        let fmt = be16(t, off)?;
        let ci = coverage(t, off + be16(t, off + 2)? as usize, g)?;
        match (kind, fmt) {
            (1, 1) => {
                let id = g.wrapping_add(be16(t, off + 4)?);
                let mut gi = buf.info[i];
                self.set_glyph(&mut gi, id, 0, 0);
                buf.info[i] = gi;
                Some(i + 1)
            }
            (1, 2) => {
                if ci >= be16(t, off + 4)? as usize {
                    return None;
                }
                let id = be16(t, off + 6 + ci * 2)?;
                let mut gi = buf.info[i];
                self.set_glyph(&mut gi, id, 0, 0);
                buf.info[i] = gi;
                Some(i + 1)
            }
            (2, 1) => {
                if ci >= be16(t, off + 4)? as usize {
                    return None;
                }
                let so = off + be16(t, off + 6 + ci * 2)? as usize;
                let n = be16(t, so)? as usize;
                if buf.info.len() + n > buf.limit {
                    return None;
                }
                if n == 0 {
                    buf.info.remove(i);
                    return Some(i);
                }
                let ids = (0..n)
                    .map(|k| be16(t, so + 2 + k * 2))
                    .collect::<Option<Vec<u16>>>()?;
                let base = buf.info[i];
                if n == 1 {
                    let mut gi = base;
                    self.set_glyph(&mut gi, ids[0], 0, 0);
                    buf.info[i] = gi;
                    return Some(i + 1);
                }
                let mut new = Vec::with_capacity(n);
                let guess = if base.is_ligature() { BASE } else { 0 };
                for (k, &id) in ids.iter().enumerate() {
                    let mut gi = base;
                    // Componente `k`, salvo se já pertence a uma ligadura.
                    if base.lig_id() == 0 {
                        gi.lig = (k as u8) & 0x0F;
                    }
                    self.set_glyph(&mut gi, id, guess, MULTIPLIED);
                    new.push(gi);
                }
                buf.info.splice(i..i + 1, new);
                Some(i + n)
            }
            (3, 1) => {
                if ci >= be16(t, off + 4)? as usize {
                    return None;
                }
                let so = off + be16(t, off + 6 + ci * 2)? as usize;
                let n = be16(t, so)? as usize;
                let k = self.map.value.max(1) as usize - 1;
                if k >= n {
                    return None;
                }
                let id = be16(t, so + 2 + k * 2)?;
                let mut gi = buf.info[i];
                self.set_glyph(&mut gi, id, 0, 0);
                buf.info[i] = gi;
                Some(i + 1)
            }
            (4, 1) => {
                if ci >= be16(t, off + 4)? as usize {
                    return None;
                }
                let ls = off + be16(t, off + 6 + ci * 2)? as usize;
                let n = be16(t, ls)? as usize;
                let syl = if self.map.per_syllable {
                    buf.info[i].syllable
                } else {
                    0
                };
                for k in 0..n {
                    let lo = ls + be16(t, ls + 2 + k * 2)? as usize;
                    let lig = be16(t, lo)?;
                    let comps = be16(t, lo + 2)? as usize;
                    if comps == 0 {
                        continue;
                    }
                    let mut pos = Vec::with_capacity(comps);
                    pos.push(i);
                    let mut j = i;
                    let mut ok = true;
                    for c in 1..comps {
                        let want = be16(t, lo + 4 + (c - 1) * 2)?;
                        match self.seek(
                            buf,
                            lk,
                            lk.flag,
                            j,
                            true,
                            false,
                            syl,
                            Some(&|g| g.glyph == want),
                        ) {
                            Some(nj) => {
                                pos.push(nj);
                                j = nj;
                            }
                            None => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        continue;
                    }
                    self.ligate(buf, &pos, lig);
                    return Some(i + 1);
                }
                None
            }
            _ => None,
        }
    }

    /// Forma a ligadura nas posições casadas (como o `ligate_input` do
    /// HarfBuzz: ids de ligadura e componentes das marcas no meio).
    fn ligate(&self, buf: &mut Buf, pos: &[usize], lig: u16) {
        let first = buf.info[pos[0]];
        let mut is_base_lig = first.is_base();
        let mut is_mark_lig = first.is_mark();
        for &p in &pos[1..] {
            if !buf.info[p].is_mark() {
                is_base_lig = false;
                is_mark_lig = false;
                break;
            }
        }
        let is_lig = !is_base_lig && !is_mark_lig;
        let total: u32 = pos
            .iter()
            .map(|&p| buf.info[p].lig_num_comps() as u32)
            .sum();
        let lig_id = if is_lig { buf.alloc_lig_id() } else { 0 };
        let last = *pos.last().unwrap();
        buf.merge_clusters(pos[0], last + 1);
        let mut last_lig_id = buf.info[pos[0]].lig_id();
        let mut last_comps = buf.info[pos[0]].lig_num_comps() as u32;
        let mut so_far = last_comps;
        {
            let mut g = buf.info[pos[0]];
            if is_lig {
                g.set_lig_for_ligature(lig_id, total.min(15) as u8);
            }
            let guess = if is_lig { LIGATURE } else { 0 };
            self.set_glyph(&mut g, lig, guess, LIGATED);
            buf.info[pos[0]] = g;
        }
        for w in 1..pos.len() {
            for info_k in buf.info.iter_mut().take(pos[w]).skip(pos[w - 1] + 1) {
                if is_lig {
                    let mut this = info_k.lig_comp() as u32;
                    if this == 0 {
                        this = last_comps;
                    }
                    let new = so_far - last_comps + this.min(last_comps);
                    info_k.set_lig_for_mark(lig_id, new.min(15) as u8);
                }
            }
            last_lig_id = buf.info[pos[w]].lig_id();
            last_comps = buf.info[pos[w]].lig_num_comps() as u32;
            so_far += last_comps;
        }
        if !is_mark_lig && last_lig_id != 0 {
            for k in last + 1..buf.info.len() {
                if buf.info[k].lig_id() != last_lig_id {
                    break;
                }
                let this = buf.info[k].lig_comp() as u32;
                if this == 0 {
                    break;
                }
                let new = so_far - last_comps + this.min(last_comps);
                buf.info[k].set_lig_for_mark(lig_id, new.min(15) as u8);
            }
        }
        for &p in pos[1..].iter().rev() {
            buf.info.remove(p);
        }
    }

    /// Casa a entrada a partir de `i` (o primeiro já conferido) e os
    /// contextos. Devolve as posições da entrada.
    #[allow(clippy::too_many_arguments)]
    fn match_ctx(
        &self,
        buf: &Buf,
        lk: &Lookup,
        i: usize,
        n_in: usize,
        f_in: &dyn Fn(usize, u16) -> bool,
        n_back: usize,
        f_back: &dyn Fn(usize, u16) -> bool,
        n_ahead: usize,
        f_ahead: &dyn Fn(usize, u16) -> bool,
    ) -> Option<Vec<usize>> {
        let syl = if self.map.per_syllable {
            buf.info[i].syllable
        } else {
            0
        };
        let mut pos = Vec::with_capacity(n_in);
        pos.push(i);
        let mut j = i;
        for k in 1..n_in {
            j = self.seek(
                buf,
                lk,
                lk.flag,
                j,
                true,
                false,
                syl,
                Some(&|g| f_in(k, g.glyph)),
            )?;
            pos.push(j);
        }
        let mut b = i;
        for k in 0..n_back {
            b = self.seek(
                buf,
                lk,
                lk.flag,
                b,
                false,
                true,
                0,
                Some(&|g| f_back(k, g.glyph)),
            )?;
        }
        let mut a = j;
        for k in 0..n_ahead {
            a = self.seek(
                buf,
                lk,
                lk.flag,
                a,
                true,
                true,
                0,
                Some(&|g| f_ahead(k, g.glyph)),
            )?;
        }
        Some(pos)
    }

    /// Aplica os `SequenceLookupRecord`s; devolve a posição depois da entrada.
    fn apply_records(
        &mut self,
        buf: &mut Buf,
        rec: usize,
        count: usize,
        mut pos: Vec<usize>,
        depth: u8,
    ) -> usize {
        for r in 0..count {
            let t = &self.t.data;
            let (Some(seq), Some(li)) = (be16(t, rec + r * 4), be16(t, rec + r * 4 + 2)) else {
                break;
            };
            let seq = seq as usize;
            if seq >= pos.len() || depth >= MAX_DEPTH {
                continue;
            }
            let p = pos[seq];
            let Some(nested) = self.t.lookup(li) else {
                continue;
            };
            let before = buf.info.len();
            if self.apply_at(buf, &nested, p, depth + 1).is_some() {
                let delta = buf.info.len() as isize - before as isize;
                if delta != 0 {
                    for q in pos.iter_mut().filter(|q| **q > p) {
                        *q = (*q as isize + delta).max(p as isize) as usize;
                    }
                }
            }
        }
        pos.last().map_or(0, |&l| l + 1).min(buf.info.len())
    }

    /// Contextual (`GSUB` 5, `GPOS` 7), formatos 1 a 3.
    fn context(
        &mut self,
        buf: &mut Buf,
        lk: &Lookup,
        off: usize,
        i: usize,
        depth: u8,
    ) -> Option<usize> {
        let t = &self.t.data;
        let g = buf.info[i].glyph;
        let none = |_: usize, _: u16| true;
        match be16(t, off)? {
            fmt @ (1 | 2) => {
                let fmt2 = fmt == 2;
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
                    if let Some(pos) = self.match_ctx(buf, lk, i, gc, &f, 0, &none, 0, &none) {
                        let rec = inp + (gc - 1) * 2;
                        return Some(self.apply_records(buf, rec, sc, pos, depth));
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
                let pos = self.match_ctx(buf, lk, i, gc, &cov, 0, &none, 0, &none)?;
                let rec = off + 6 + gc * 2;
                Some(self.apply_records(buf, rec, sc, pos, depth))
            }
            _ => None,
        }
    }

    /// Contextual encadeada (`GSUB` 6, `GPOS` 8), formatos 1 a 3.
    fn chain_context(
        &mut self,
        buf: &mut Buf,
        lk: &Lookup,
        off: usize,
        i: usize,
        depth: u8,
    ) -> Option<usize> {
        let t = &self.t.data;
        let g = buf.info[i].glyph;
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
                        self.match_ctx(buf, lk, i, ic, &f_in, bc, &f_back, lc, &f_ahead)
                    {
                        return Some(self.apply_records(buf, rec, sc, pos, depth));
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
                let pos = self.match_ctx(buf, lk, i, ic, &f_in, bc, &f_back, lc, &f_ahead)?;
                Some(self.apply_records(buf, rec, sc, pos, depth))
            }
            _ => None,
        }
    }

    /// `GSUB` 8: substituição simples com contexto, aplicada de trás para a
    /// frente (árabe nastaliq e afins).
    fn reverse_chain(&mut self, buf: &mut Buf, lk: &Lookup, off: usize, i: usize) -> Option<usize> {
        let t = &self.t.data;
        let g = buf.info[i].glyph;
        if be16(t, off)? != 1 {
            return None;
        }
        let ci = coverage(t, off + be16(t, off + 2)? as usize, g)?;
        let bc = be16(t, off + 4)? as usize;
        let back = off + 6;
        let lc = be16(t, back + bc * 2)? as usize;
        let ahead = back + bc * 2 + 2;
        let gc = be16(t, ahead + lc * 2)? as usize;
        let subs = ahead + lc * 2 + 2;
        if ci >= gc {
            return None;
        }
        let cov = |arr: usize, k: usize, g: u16| {
            be16(t, arr + k * 2).is_some_and(|o| coverage(t, off + o as usize, g).is_some())
        };
        let mut b = i;
        for k in 0..bc {
            b = self.seek(
                buf,
                lk,
                lk.flag,
                b,
                false,
                true,
                0,
                Some(&|x| cov(back, k, x.glyph)),
            )?;
        }
        let mut a = i;
        for k in 0..lc {
            a = self.seek(
                buf,
                lk,
                lk.flag,
                a,
                true,
                true,
                0,
                Some(&|x| cov(ahead, k, x.glyph)),
            )?;
        }
        let id = be16(t, subs + ci * 2)?;
        let mut gi = buf.info[i];
        self.set_glyph(&mut gi, id, 0, 0);
        buf.info[i] = gi;
        Some(i)
    }

    /// `GPOS` 1.
    fn single_pos(&mut self, buf: &mut Buf, off: usize, i: usize) -> Option<usize> {
        let t = &self.t.data;
        let g = buf.info[i].glyph;
        let fmt = be16(t, off)?;
        let ci = coverage(t, off + be16(t, off + 2)? as usize, g)?;
        let vf = be16(t, off + 4)?;
        let rec = match fmt {
            1 => off + 6,
            2 => {
                if ci >= be16(t, off + 6)? as usize {
                    return None;
                }
                off + 8 + ci * value_size(vf)
            }
            _ => return None,
        };
        let (xo, yo, xa) = value_record(t, rec, vf, off, self.gdef, self.coords);
        let p = &mut buf.pos[i];
        p.x_offset += xo;
        p.y_offset += yo;
        p.x_advance += xa;
        Some(i + 1)
    }

    /// `GPOS` 2: pares (glifos ou classes).
    fn pair_pos(&mut self, buf: &mut Buf, lk: &Lookup, off: usize, i: usize) -> Option<usize> {
        let t = &self.t.data;
        let g = buf.info[i].glyph;
        let fmt = be16(t, off)?;
        let ci = coverage(t, off + be16(t, off + 2)? as usize, g)?;
        let vf1 = be16(t, off + 4)?;
        let vf2 = be16(t, off + 6)?;
        let (s1, s2) = (value_size(vf1), value_size(vf2));
        let j = self.seek(buf, lk, lk.flag, i, true, false, 0, None)?;
        let second = buf.info[j].glyph;
        let (r1, base1, r2, base2) = match fmt {
            1 => {
                if ci >= be16(t, off + 8)? as usize {
                    return None;
                }
                let set = off + be16(t, off + 10 + ci * 2)? as usize;
                let n = be16(t, set)? as usize;
                let rec = 2 + s1 + s2;
                let (mut lo, mut hi) = (0usize, n);
                let mut found = None;
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let r = set + 2 + mid * rec;
                    match be16(t, r)?.cmp(&second) {
                        std::cmp::Ordering::Equal => {
                            found = Some(r);
                            break;
                        }
                        std::cmp::Ordering::Less => lo = mid + 1,
                        std::cmp::Ordering::Greater => hi = mid,
                    }
                }
                let r = found?;
                (r + 2, set, r + 2 + s1, set)
            }
            2 => {
                let c1 = class_of(t, off + be16(t, off + 8)? as usize, g) as usize;
                let c2 = class_of(t, off + be16(t, off + 10)? as usize, second) as usize;
                let n1 = be16(t, off + 12)? as usize;
                let n2 = be16(t, off + 14)? as usize;
                if c1 >= n1 || c2 >= n2 {
                    return None;
                }
                let r = off + 16 + (c1 * n2 + c2) * (s1 + s2);
                (r, off, r + s1, off)
            }
            _ => return None,
        };
        let (xo, yo, xa) = value_record(t, r1, vf1, base1, self.gdef, self.coords);
        let p = &mut buf.pos[i];
        p.x_offset += xo;
        p.y_offset += yo;
        p.x_advance += xa;
        if s2 != 0 {
            let (xo, yo, xa) = value_record(t, r2, vf2, base2, self.gdef, self.coords);
            let p = &mut buf.pos[j];
            p.x_offset += xo;
            p.y_offset += yo;
            p.x_advance += xa;
            return Some(j + 1);
        }
        Some(j)
    }

    /// `GPOS` 3: anexação cursiva (o glifo anterior sai pelo ponto de
    /// saída, este entra pelo de entrada).
    fn cursive(&mut self, buf: &mut Buf, lk: &Lookup, off: usize, j: usize) -> Option<usize> {
        let t = &self.t.data;
        if be16(t, off)? != 1 {
            return None;
        }
        let cov = off + be16(t, off + 2)? as usize;
        let n = be16(t, off + 4)? as usize;
        let rec = |g: u16| -> Option<(usize, usize)> {
            let ci = coverage(t, cov, g)?;
            if ci >= n {
                return None;
            }
            let r = off + 6 + ci * 4;
            Some((be16(t, r)? as usize, be16(t, r + 2)? as usize))
        };
        let (entry, _) = rec(buf.info[j].glyph)?;
        if entry == 0 {
            return None;
        }
        let i = self.seek(buf, lk, lk.flag, j, false, false, 0, None)?;
        let (_, exit) = rec(buf.info[i].glyph)?;
        if exit == 0 {
            return None;
        }
        let (ex, ey) = anchor(t, off + exit, self.gdef, self.coords);
        let (nx, ny) = anchor(t, off + entry, self.gdef, self.coords);
        let pos = &mut buf.pos;
        if !buf.rtl {
            pos[i].x_advance = ex.round() as i32 + pos[i].x_offset;
            let d = nx.round() as i32 + pos[j].x_offset;
            pos[j].x_advance -= d;
            pos[j].x_offset -= d;
        } else {
            let d = ex.round() as i32 + pos[i].x_offset;
            pos[i].x_advance -= d;
            pos[i].x_offset -= d;
            pos[j].x_advance = nx.round() as i32 + pos[j].x_offset;
        }
        let (mut child, mut parent) = (i, j);
        let mut y = (ny - ey).round() as i32;
        if lk.flag & RIGHT_TO_LEFT == 0 {
            std::mem::swap(&mut child, &mut parent);
            y = -y;
        }
        reverse_cursive(pos, child, parent, 0);
        pos[child].attach_type = ATTACH_CURSIVE;
        pos[child].attach_chain = (parent as isize - child as isize) as i16;
        pos[child].y_offset = y;
        if pos[parent].attach_chain == -pos[child].attach_chain {
            pos[parent].attach_chain = 0;
            pos[parent].y_offset = 0;
        }
        Some(j + 1)
    }

    /// Âncora de uma marca e a do glifo de destino; anexa.
    #[allow(clippy::too_many_arguments)]
    fn attach_mark(
        &self,
        buf: &mut Buf,
        i: usize,
        j: usize,
        marks: usize,
        mark_index: usize,
        rows: usize,
        row: usize,
        classes: usize,
    ) -> Option<usize> {
        let t = &self.t.data;
        if mark_index >= be16(t, marks)? as usize {
            return None;
        }
        let mr = marks + 2 + mark_index * 4;
        let class = be16(t, mr)? as usize;
        let ma = be16(t, mr + 2)? as usize;
        if class >= classes {
            return None;
        }
        let a = be16(t, rows + 2 + (row * classes + class) * 2)? as usize;
        if a == 0 {
            return None;
        }
        let (mx, my) = anchor(t, marks + ma, self.gdef, self.coords);
        let (bx, by) = anchor(t, rows + a, self.gdef, self.coords);
        let p = &mut buf.pos[i];
        p.x_offset = (bx - mx).round() as i32;
        p.y_offset = (by - my).round() as i32;
        p.attach_type = ATTACH_MARK;
        p.attach_chain = (j as isize - i as isize) as i16;
        Some(i + 1)
    }

    /// Glifo anterior que não é marca (para `MarkBase`/`MarkLig`).
    fn prev_base(
        &self,
        buf: &Buf,
        lk: &Lookup,
        i: usize,
        in_coverage: &dyn Fn(u16) -> bool,
    ) -> Option<usize> {
        let flag = (lk.flag & !0xFF1E) | IGNORE_MARKS;
        let mut from = i;
        loop {
            let j = self.seek(buf, lk, flag, from, false, false, 0, None)?;
            let g = &buf.info[j];
            // Só o primeiro glifo de uma substituição múltipla recebe marcas
            // (a não ser que os outros estejam na cobertura de bases).
            let reject = g.multiplied()
                && !in_coverage(g.glyph)
                && g.lig_comp() != 0
                && j > 0
                && !buf.info[j - 1].is_mark()
                && buf.info[j - 1].multiplied()
                && g.lig_id() == buf.info[j - 1].lig_id()
                && g.lig_comp() == buf.info[j - 1].lig_comp() + 1;
            if !reject {
                return Some(j);
            }
            from = j;
        }
    }

    /// `GPOS` 4: marca sobre base.
    fn mark_base(&mut self, buf: &mut Buf, lk: &Lookup, off: usize, i: usize) -> Option<usize> {
        let t = &self.t.data;
        let mi = coverage(t, off + be16(t, off + 2)? as usize, buf.info[i].glyph)?;
        let base_cov = off + be16(t, off + 4)? as usize;
        let j = self.prev_base(buf, lk, i, &|g| coverage(t, base_cov, g).is_some())?;
        let bi = coverage(t, base_cov, buf.info[j].glyph)?;
        let classes = be16(t, off + 6)? as usize;
        let marks = off + be16(t, off + 8)? as usize;
        let bases = off + be16(t, off + 10)? as usize;
        if bi >= be16(t, bases)? as usize {
            return None;
        }
        self.attach_mark(buf, i, j, marks, mi, bases, bi, classes)
    }

    /// `GPOS` 5: marca sobre um componente de ligadura.
    fn mark_lig(&mut self, buf: &mut Buf, lk: &Lookup, off: usize, i: usize) -> Option<usize> {
        let t = &self.t.data;
        let mi = coverage(t, off + be16(t, off + 2)? as usize, buf.info[i].glyph)?;
        let flag = (lk.flag & !0xFF1E) | IGNORE_MARKS;
        let j = self.seek(buf, lk, flag, i, false, false, 0, None)?;
        let li = coverage(t, off + be16(t, off + 4)? as usize, buf.info[j].glyph)?;
        let classes = be16(t, off + 6)? as usize;
        let marks = off + be16(t, off + 8)? as usize;
        let ligs = off + be16(t, off + 10)? as usize;
        if li >= be16(t, ligs)? as usize {
            return None;
        }
        let attach = ligs + be16(t, ligs + 2 + li * 2)? as usize;
        let comps = be16(t, attach)? as usize;
        if comps == 0 {
            return None;
        }
        let lig_id = buf.info[j].lig_id();
        let mark_id = buf.info[i].lig_id();
        let mark_comp = buf.info[i].lig_comp() as usize;
        let comp = if lig_id != 0 && lig_id == mark_id && mark_comp > 0 {
            comps.min(mark_comp) - 1
        } else {
            comps - 1
        };
        self.attach_mark(buf, i, j, marks, mi, attach, comp, classes)
    }

    /// `GPOS` 6: marca sobre marca.
    fn mark_mark(&mut self, buf: &mut Buf, lk: &Lookup, off: usize, i: usize) -> Option<usize> {
        let t = &self.t.data;
        let mi = coverage(t, off + be16(t, off + 2)? as usize, buf.info[i].glyph)?;
        let flag = lk.flag & !0x0E;
        let j = self.seek(buf, lk, flag, i, false, false, 0, None)?;
        if !buf.info[j].is_mark() {
            return None;
        }
        let (id1, id2) = (buf.info[i].lig_id(), buf.info[j].lig_id());
        let (c1, c2) = (buf.info[i].lig_comp(), buf.info[j].lig_comp());
        let good = if id1 == id2 {
            id1 == 0 || c1 == c2
        } else {
            (id1 > 0 && c1 == 0) || (id2 > 0 && c2 == 0)
        };
        if !good {
            return None;
        }
        let m2 = coverage(t, off + be16(t, off + 4)? as usize, buf.info[j].glyph)?;
        let classes = be16(t, off + 6)? as usize;
        let marks = off + be16(t, off + 8)? as usize;
        let m2s = off + be16(t, off + 10)? as usize;
        if m2 >= be16(t, m2s)? as usize {
            return None;
        }
        self.attach_mark(buf, i, j, marks, mi, m2s, m2, classes)
    }

    /// O recurso (lookups em `lookups`) substituiria exatamente esta
    /// sequência de glifos? Com `zero_context`, regras contextuais só valem
    /// sem contexto antes/depois; sem ele o contexto é ignorado (como o
    /// `would_apply` do HarfBuzz). Usado pelo shaper índico para achar a
    /// forma de cada consoante.
    pub(crate) fn would_substitute(
        t: &LayoutTable,
        lookups: &[u16],
        glyphs: &[u16],
        zero_context: bool,
    ) -> bool {
        lookups.iter().any(|&li| {
            let Some(lk) = t.lookup(li) else {
                return false;
            };
            (0..lk.count as usize).any(|s| {
                let Some((kind, off)) = t.subtable(&lk, s, 7) else {
                    return false;
                };
                would_sub(&t.data, kind, off, glyphs, zero_context).unwrap_or(false)
            })
        })
    }
}

/// A sequência de entrada de uma regra (`n` itens a partir de `at`, sem o
/// primeiro) casa com `glyphs[1..]`, por glifo ou por classe.
fn rule_input(t: &[u8], at: usize, glyphs: &[u16], classes: Option<usize>) -> Option<bool> {
    for (k, &g) in glyphs.iter().enumerate().skip(1) {
        let v = be16(t, at + (k - 1) * 2)?;
        let ok = match classes {
            Some(cd) => class_of(t, cd, g) == v,
            None => g == v,
        };
        if !ok {
            return Some(false);
        }
    }
    Some(true)
}

fn would_sub(t: &[u8], kind: u16, off: usize, glyphs: &[u16], zero_context: bool) -> Option<bool> {
    let first = *glyphs.first()?;
    let fmt = be16(t, off)?;
    let n = glyphs.len();
    match (kind, fmt) {
        (1..=3, _) => {
            Some(n == 1 && coverage(t, off + be16(t, off + 2)? as usize, first).is_some())
        }
        (4, 1) => {
            let ci = coverage(t, off + be16(t, off + 2)? as usize, first)?;
            if ci >= be16(t, off + 4)? as usize {
                return Some(false);
            }
            let ls = off + be16(t, off + 6 + ci * 2)? as usize;
            for k in 0..be16(t, ls)? as usize {
                let lo = ls + be16(t, ls + 2 + k * 2)? as usize;
                if be16(t, lo + 2)? as usize == n && rule_input(t, lo + 4, glyphs, None)? {
                    return Some(true);
                }
            }
            Some(false)
        }
        (5, 1) | (5, 2) => {
            let ci = coverage(t, off + be16(t, off + 2)? as usize, first)?;
            let (cd, base) = if fmt == 2 {
                (Some(off + be16(t, off + 4)? as usize), off + 6)
            } else {
                (None, off + 4)
            };
            let set = match cd {
                Some(cd) => class_of(t, cd, first) as usize,
                None => ci,
            };
            if set >= be16(t, base)? as usize {
                return Some(false);
            }
            let so = be16(t, base + 2 + set * 2)? as usize;
            if so == 0 {
                return Some(false);
            }
            let rs = off + so;
            for k in 0..be16(t, rs)? as usize {
                let r = rs + be16(t, rs + 2 + k * 2)? as usize;
                if be16(t, r)? as usize == n && rule_input(t, r + 4, glyphs, cd)? {
                    return Some(true);
                }
            }
            Some(false)
        }
        (5, 3) => {
            if be16(t, off + 2)? as usize != n {
                return Some(false);
            }
            Some((0..n).all(|k| {
                be16(t, off + 6 + k * 2)
                    .is_some_and(|o| coverage(t, off + o as usize, glyphs[k]).is_some())
            }))
        }
        (6, 1) | (6, 2) => {
            let ci = coverage(t, off + be16(t, off + 2)? as usize, first)?;
            let (cd, base) = if fmt == 2 {
                (Some(off + be16(t, off + 6)? as usize), off + 10)
            } else {
                (None, off + 4)
            };
            let set = match cd {
                Some(cd) => class_of(t, cd, first) as usize,
                None => ci,
            };
            if set >= be16(t, base)? as usize {
                return Some(false);
            }
            let so = be16(t, base + 2 + set * 2)? as usize;
            if so == 0 {
                return Some(false);
            }
            let rs = off + so;
            for k in 0..be16(t, rs)? as usize {
                let r = rs + be16(t, rs + 2 + k * 2)? as usize;
                let bc = be16(t, r)? as usize;
                let inp = r + 2 + bc * 2;
                let ic = be16(t, inp)? as usize;
                let la = be16(t, inp + 2 + ic.saturating_sub(1) * 2)? as usize;
                if zero_context && (bc != 0 || la != 0) {
                    continue;
                }
                if ic == n && rule_input(t, inp + 2, glyphs, cd)? {
                    return Some(true);
                }
            }
            Some(false)
        }
        (6, 3) => {
            let bc = be16(t, off + 2)? as usize;
            let inp = off + 4 + bc * 2;
            let ic = be16(t, inp)? as usize;
            let lc = be16(t, inp + 2 + ic * 2)? as usize;
            if (zero_context && (bc != 0 || lc != 0)) || ic != n {
                return Some(false);
            }
            Some((0..ic).all(|k| {
                be16(t, inp + 2 + k * 2)
                    .is_some_and(|o| coverage(t, off + o as usize, glyphs[k]).is_some())
            }))
        }
        _ => Some(false),
    }
}

fn reverse_cursive(pos: &mut [super::GlyphPos], i: usize, new_parent: usize, depth: u8) {
    let chain = pos[i].attach_chain;
    let kind = pos[i].attach_type;
    if chain == 0 || kind & ATTACH_CURSIVE == 0 || depth > 32 {
        return;
    }
    pos[i].attach_chain = 0;
    let j = (i as isize + chain as isize) as usize;
    if j == new_parent || j >= pos.len() {
        return;
    }
    reverse_cursive(pos, j, new_parent, depth + 1);
    pos[j].y_offset = -pos[i].y_offset;
    pos[j].attach_chain = -chain;
    pos[j].attach_type = kind;
}
