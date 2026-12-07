//! Shaper índico (especificação nova, `dev2`/`bng2`/...; a antiga só no
//! básico), seguindo o HarfBuzz: categorias e posições do Unicode, divisão
//! em sílabas, reordenação inicial (consoante-base, reph, matras à
//! esquerda) com as máscaras dos recursos básicos (`rphf`, `half`, `blwf`,
//! `pstf`, `pref`...) e reordenação final (matra pré-base, reph e `pref`
//! nas posições certas depois das ligaduras).

use super::apply::Apply;
use super::{
    Buf, Builder, FontRef, GlyphInfo, Pause, Plan, F_GLOBAL, F_MANUAL_JOINERS, F_PER_SYLLABLE,
};
use crate::ot::Tag;
use rush_unicode::{GeneralCategory, Script};

// Categorias (as do HarfBuzz).
const X: u8 = 0;
const C: u8 = 1;
const V: u8 = 2;
const N: u8 = 3;
const H: u8 = 4;
const ZWNJ: u8 = 5;
const ZWJ: u8 = 6;
const M: u8 = 7;
const SM: u8 = 8;
const A: u8 = 9;
const PLACEHOLDER: u8 = 10;
const DOTTEDCIRCLE: u8 = 11;
const RS: u8 = 12;
const MPST: u8 = 13;
const REPHA: u8 = 14;
const RA: u8 = 15;
const CM: u8 = 16;
const SYMBOL: u8 = 17;
const CS: u8 = 18;

// Posições.
const POS_START: u8 = 0;
const POS_RA_TO_BECOME_REPH: u8 = 1;
const POS_PRE_M: u8 = 2;
const POS_PRE_C: u8 = 3;
const POS_BASE_C: u8 = 4;
const POS_AFTER_MAIN: u8 = 5;
const POS_BEFORE_SUB: u8 = 7;
const POS_BELOW_C: u8 = 8;
const POS_AFTER_SUB: u8 = 9;
const POS_BEFORE_POST: u8 = 10;
const POS_POST_C: u8 = 11;
const POS_AFTER_POST: u8 = 12;
const POS_SMVD: u8 = 13;
const POS_END: u8 = 14;

const fn flag(c: u8) -> u32 {
    1 << c
}
const CONSONANT: u32 =
    flag(C) | flag(CS) | flag(RA) | flag(CM) | flag(V) | flag(PLACEHOLDER) | flag(DOTTEDCIRCLE);
const JOINER: u32 = flag(ZWJ) | flag(ZWNJ);

/// Recursos com máscara própria, na ordem de `Plan::masks`.
pub(super) const MASKED: [[u8; 4]; 7] = [
    *b"rphf", *b"pref", *b"blwf", *b"abvf", *b"half", *b"pstf", *b"init",
];
const RPHF: usize = 0;
const PREF: usize = 1;
const BLWF: usize = 2;
const ABVF: usize = 3;
const HALF: usize = 4;
const PSTF: usize = 5;
const INIT: usize = 6;

pub(super) fn collect_features(b: &mut Builder) {
    b.add(b"locl", F_GLOBAL | F_PER_SYLLABLE, 1);
    b.add(b"ccmp", F_GLOBAL | F_PER_SYLLABLE, 1);
    b.pause(Pause::IndicInitial);
    let g = F_GLOBAL | F_MANUAL_JOINERS | F_PER_SYLLABLE;
    let m = F_MANUAL_JOINERS | F_PER_SYLLABLE;
    for (t, f) in [
        (b"nukt", g),
        (b"akhn", g),
        (b"rphf", m),
        (b"rkrf", g),
        (b"pref", m),
        (b"blwf", m),
        (b"abvf", m),
        (b"half", m),
        (b"pstf", m),
        (b"vatu", g),
        (b"cjct", g),
    ] {
        b.add(t, f, 1);
        b.pause(Pause::None);
    }
    b.pause(Pause::IndicFinal);
    for (t, f) in [
        (b"init", m),
        (b"pres", g),
        (b"abvs", g),
        (b"blws", g),
        (b"psts", g),
        (b"haln", g),
    ] {
        b.add(t, f, 1);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RephMode {
    Implicit,
    Explicit,
    LogRepha,
}

/// Configuração e dados do plano para um script índico.
pub(super) struct IndicPlan {
    code: [u8; 4],
    virama: u16,
    reph_pos: u8,
    reph_mode: RephMode,
    blwf_post_only: bool,
    old_spec: bool,
    /// Regras contextuais só contam sem contexto (especificação antiga).
    zero_context: bool,
    rphf: Vec<u16>,
    pref: Vec<u16>,
    blwf: Vec<u16>,
    pstf: Vec<u16>,
    vatu: Vec<u16>,
}

impl IndicPlan {
    pub(super) fn new(
        script: Script,
        found: Option<Tag>,
        lookups: &dyn Fn(&[u8; 4]) -> Vec<u16>,
        glyph: &dyn Fn(char) -> u16,
    ) -> IndicPlan {
        let code = script.code();
        let (virama, reph_pos, reph_mode, post_only) = match &code {
            b"Deva" => (0x094D, POS_BEFORE_POST, RephMode::Implicit, false),
            b"Beng" => (0x09CD, POS_AFTER_SUB, RephMode::Implicit, false),
            b"Guru" => (0x0A4D, POS_BEFORE_SUB, RephMode::Implicit, false),
            b"Gujr" => (0x0ACD, POS_BEFORE_POST, RephMode::Implicit, false),
            b"Orya" => (0x0B4D, POS_AFTER_MAIN, RephMode::Implicit, false),
            b"Taml" => (0x0BCD, POS_AFTER_POST, RephMode::Implicit, false),
            b"Telu" => (0x0C4D, POS_AFTER_POST, RephMode::Explicit, true),
            b"Knda" => (0x0CCD, POS_AFTER_POST, RephMode::Implicit, true),
            b"Mlym" => (0x0D4D, POS_AFTER_MAIN, RephMode::LogRepha, false),
            _ => (0, POS_BEFORE_POST, RephMode::Implicit, false),
        };
        let old_spec = found.map_or(true, |t| t[3] != b'2');
        IndicPlan {
            code,
            virama: char::from_u32(virama).map_or(0, glyph),
            reph_pos,
            reph_mode,
            blwf_post_only: post_only,
            old_spec,
            zero_context: old_spec && &code != b"Mlym",
            rphf: lookups(b"rphf"),
            pref: lookups(b"pref"),
            blwf: lookups(b"blwf"),
            pstf: lookups(b"pstf"),
            vatu: lookups(b"vatu"),
        }
    }
}

impl GlyphInfo {
    fn is_one_of(&self, flags: u32) -> bool {
        !self.ligated() && flag(self.cat) & flags != 0
    }
    fn is_consonant(&self) -> bool {
        self.is_one_of(CONSONANT)
    }
    fn is_joiner(&self) -> bool {
        self.is_one_of(JOINER)
    }
    fn is_halant(&self) -> bool {
        self.is_one_of(flag(H))
    }
}

// ---- Sílabas ----------------------------------------------------------

/// Conjunto de posições de fim (bits relativos ao início da sílaba).
type Set = u128;

struct Machine<'a> {
    cats: &'a [u8],
    base: usize,
}

impl Machine<'_> {
    fn lit(&self, s: Set, cats: u32) -> Set {
        let mut out = 0;
        let mut bits = s;
        while bits != 0 {
            let k = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if let Some(&c) = self.cats.get(self.base + k) {
                if k < 127 && flag(c) & cats != 0 {
                    out |= 1 << (k + 1);
                }
            }
        }
        out
    }
    fn opt(&self, s: Set, f: &dyn Fn(Set) -> Set) -> Set {
        s | f(s)
    }
    fn star(&self, s: Set, f: &dyn Fn(Set) -> Set) -> Set {
        let mut all = s;
        let mut cur = s;
        loop {
            let next = f(cur) & !all;
            if next == 0 {
                return all;
            }
            all |= next;
            cur = next;
        }
    }

    // n = (ZWNJ? RS)? (N N?)?
    fn n(&self, s: Set) -> Set {
        let a = self.opt(s, &|s| {
            self.lit(self.opt(s, &|s| self.lit(s, flag(ZWNJ))), flag(RS))
        });
        self.opt(a, &|s| {
            let x = self.lit(s, flag(N));
            self.opt(x, &|s| self.lit(s, flag(N)))
        })
    }
    // cn = c ZWJ? n
    fn cn(&self, s: Set) -> Set {
        let x = self.lit(s, flag(C) | flag(RA));
        let x = self.opt(x, &|s| self.lit(s, flag(ZWJ)));
        self.n(x)
    }
    // reph = Ra H | Repha
    fn reph(&self, s: Set) -> Set {
        self.lit(self.lit(s, flag(RA)), flag(H)) | self.lit(s, flag(REPHA))
    }
    // matra_group = z* (M | SM? MPst) N? H?
    fn matra_group(&self, s: Set) -> Set {
        let x = self.star(s, &|s| self.lit(s, JOINER));
        let m =
            self.lit(x, flag(M)) | self.lit(self.opt(x, &|s| self.lit(s, flag(SM))), flag(MPST));
        let m = self.opt(m, &|s| self.lit(s, flag(N)));
        self.opt(m, &|s| self.lit(s, flag(H)))
    }
    // syllable_tail = (z? SM SM? ZWNJ?)? A*
    fn syllable_tail(&self, s: Set) -> Set {
        let x = self.opt(s, &|s| {
            let a = self.opt(s, &|s| self.lit(s, JOINER));
            let a = self.lit(a, flag(SM));
            let a = self.opt(a, &|s| self.lit(s, flag(SM)));
            self.opt(a, &|s| self.lit(s, flag(ZWNJ)))
        });
        self.star(x, &|s| self.lit(s, flag(A)))
    }
    // halant_group = z? H (ZWJ N?)?
    fn halant_group(&self, s: Set) -> Set {
        let a = self.opt(s, &|s| self.lit(s, JOINER));
        let a = self.lit(a, flag(H));
        self.opt(a, &|s| {
            let z = self.lit(s, flag(ZWJ));
            self.opt(z, &|s| self.lit(s, flag(N)))
        })
    }
    // complex_syllable_tail = (halant_group cn)* CM? (final_halant_group | matra_group*) syllable_tail
    fn complex_tail(&self, s: Set) -> Set {
        let a = self.star(s, &|s| self.cn(self.halant_group(s)));
        let a = self.opt(a, &|s| self.lit(s, flag(CM)));
        let fh = self.halant_group(a) | self.lit(self.lit(a, flag(H)), flag(ZWNJ));
        let mg = self.star(a, &|s| self.matra_group(s));
        self.syllable_tail(fh | mg)
    }
}

const CONSONANT_SYLLABLE: u8 = 0;
const VOWEL_SYLLABLE: u8 = 1;
const STANDALONE: u8 = 2;
const SYMBOL_CLUSTER: u8 = 3;
const BROKEN: u8 = 4;
const NON_INDIC: u8 = 5;

/// Divide o buffer em sílabas: `syllable = serial << 4 | tipo`.
fn find_syllables(buf: &mut Buf) -> bool {
    let cats: Vec<u8> = buf.info.iter().map(|g| g.cat).collect();
    let mut i = 0;
    let mut serial = 1u8;
    let mut broken = false;
    while i < cats.len() {
        let m = Machine {
            cats: &cats,
            base: i,
        };
        let s0: Set = 1;
        let longest = |s: Set| {
            if s == 0 {
                0
            } else {
                127 - s.leading_zeros() as usize
            }
        };
        let cs = {
            let a = m.opt(s0, &|s| m.lit(s, flag(REPHA) | flag(CS)));
            m.complex_tail(m.cn(a))
        };
        let vs = {
            let a = m.opt(s0, &|s| m.reph(s));
            let a = m.n(m.lit(a, flag(V)));
            m.lit(a, flag(ZWJ)) | m.complex_tail(a)
        };
        let sa = {
            let a = m.lit(
                m.opt(s0, &|s| m.lit(s, flag(REPHA) | flag(CS))),
                flag(PLACEHOLDER),
            );
            let b = m.lit(m.opt(s0, &|s| m.reph(s)), flag(DOTTEDCIRCLE));
            m.complex_tail(m.n(a | b))
        };
        let sy = {
            let a = m.lit(s0, flag(SYMBOL));
            m.syllable_tail(m.opt(a, &|s| m.lit(s, flag(N))))
        };
        let br = {
            let a = m.opt(s0, &|s| m.reph(s));
            m.complex_tail(m.n(a))
        };
        let cands = [
            (longest(cs), CONSONANT_SYLLABLE),
            (longest(vs), VOWEL_SYLLABLE),
            (longest(sa), STANDALONE),
            (longest(sy), SYMBOL_CLUSTER),
            (longest(br), BROKEN),
            (1, NON_INDIC),
        ];
        let mut best = cands[5];
        for c in cands {
            if c.0 > best.0 || (c.0 == best.0 && c.0 > 0 && c.1 < best.1) {
                best = c;
            }
        }
        let len = best.0.max(1).min(cats.len() - i);
        if best.1 == BROKEN {
            broken = true;
        }
        for g in &mut buf.info[i..i + len] {
            g.syllable = (serial << 4) | best.1;
        }
        serial = if serial >= 15 { 1 } else { serial + 1 };
        i += len;
    }
    broken
}

fn next_syllable(buf: &Buf, start: usize) -> usize {
    let s = buf.info[start].syllable;
    let mut j = start + 1;
    while j < buf.info.len() && buf.info[j].syllable == s {
        j += 1;
    }
    j
}

/// Categorias, posições e sílabas (antes do `GSUB`).
pub(super) fn setup(_plan: &Plan, buf: &mut Buf) {
    for g in &mut buf.info {
        let (cat, pos) = rush_unicode::indic_category(g.ch);
        g.cat = cat;
        g.pos = pos;
    }
    if find_syllables(buf) {
        // Marca as sílabas quebradas (o círculo pontilhado entra depois).
        for g in &mut buf.info {
            if g.syllable & 0x0F == BROKEN {
                g.uflags |= 0x80;
            }
        }
    }
}

fn would(ip: &IndicPlan, font: &FontRef, lookups: &[u16], glyphs: &[u16]) -> bool {
    match font.layout.gsub.as_ref() {
        Some(t) if !lookups.is_empty() => {
            Apply::would_substitute(t, lookups, glyphs, ip.zero_context)
        }
        _ => false,
    }
}

fn consonant_position(ip: &IndicPlan, font: &FontRef, consonant: u16) -> u8 {
    let v = ip.virama;
    let pairs = [[v, consonant], [consonant, v]];
    if pairs
        .iter()
        .any(|p| would(ip, font, &ip.blwf, p) || would(ip, font, &ip.vatu, p))
    {
        return POS_BELOW_C;
    }
    if pairs
        .iter()
        .any(|p| would(ip, font, &ip.pstf, p) || would(ip, font, &ip.pref, p))
    {
        return POS_POST_C;
    }
    POS_BASE_C
}

pub(super) fn initial_reordering(plan: &Plan, font: &FontRef, buf: &mut Buf) {
    let Some(ip) = plan.indic.as_ref() else {
        return;
    };
    if buf.info.is_empty() {
        return;
    }
    if ip.virama != 0 {
        for i in 0..buf.info.len() {
            if buf.info[i].pos == POS_BASE_C {
                buf.info[i].pos = consonant_position(ip, font, buf.info[i].glyph);
            }
        }
    }
    insert_dotted_circles(font, buf);
    let mut start = 0;
    while start < buf.info.len() {
        let end = next_syllable(buf, start);
        match buf.info[start].syllable & 0x0F {
            CONSONANT_SYLLABLE | VOWEL_SYLLABLE | STANDALONE | BROKEN => {
                initial_consonant_syllable(plan, ip, font, buf, start, end)
            }
            _ => {}
        }
        start = end;
    }
}

/// Sílabas quebradas (marca sem base) ganham um círculo pontilhado.
fn insert_dotted_circles(font: &FontRef, buf: &mut Buf) {
    if !buf.info.iter().any(|g| g.uflags & 0x80 != 0) {
        return;
    }
    let dc = (font.glyph)('\u{25CC}');
    if dc == 0 {
        return;
    }
    let mut out: Vec<GlyphInfo> = Vec::with_capacity(buf.info.len() + 4);
    let mut last = 0u8;
    let mut i = 0;
    while i < buf.info.len() {
        let g = buf.info[i];
        if g.syllable != last && g.syllable & 0x0F == BROKEN {
            last = g.syllable;
            let mut d = GlyphInfo::new('\u{25CC}', g.cluster);
            d.glyph = dc;
            d.cat = DOTTEDCIRCLE;
            d.pos = POS_END;
            d.mask = g.mask;
            d.syllable = g.syllable;
            d.props = super::apply::BASE;
            while i < buf.info.len() && buf.info[i].syllable == last && buf.info[i].cat == REPHA {
                out.push(buf.info[i]);
                i += 1;
            }
            out.push(d);
            continue;
        }
        out.push(g);
        i += 1;
    }
    buf.info = out;
}

fn initial_consonant_syllable(
    plan: &Plan,
    ip: &IndicPlan,
    font: &FontRef,
    buf: &mut Buf,
    start: usize,
    end: usize,
) {
    let info = &mut buf.info;
    // Canarês: Ra,H,ZWJ se comporta como Ra,ZWJ,H.
    if &ip.code == b"Knda"
        && start + 3 <= end
        && info[start].is_one_of(flag(RA))
        && info[start + 1].is_one_of(flag(H))
        && info[start + 2].is_one_of(flag(ZWJ))
    {
        info.swap(start + 1, start + 2);
    }

    // 1. Consoante-base.
    let mut base = end;
    let mut has_reph = false;
    let mut limit = start;
    let rphf_mask = plan.masks[RPHF];
    if rphf_mask != 0
        && start + 3 <= end
        && ((ip.reph_mode == RephMode::Implicit && !info[start + 2].is_joiner())
            || (ip.reph_mode == RephMode::Explicit && info[start + 2].cat == ZWJ))
    {
        let g = [
            info[start].glyph,
            info[start + 1].glyph,
            info[start + 2].glyph,
        ];
        if would(ip, font, &ip.rphf, &g[..2])
            || (ip.reph_mode == RephMode::Explicit && would(ip, font, &ip.rphf, &g))
        {
            limit += 2;
            while limit < end && info[limit].is_joiner() {
                limit += 1;
            }
            base = start;
            has_reph = true;
        }
    } else if ip.reph_mode == RephMode::LogRepha && info[start].cat == REPHA {
        limit += 1;
        while limit < end && info[limit].is_joiner() {
            limit += 1;
        }
        base = start;
        has_reph = true;
    }
    {
        let mut i = end;
        let mut seen_below = false;
        loop {
            i -= 1;
            if info[i].is_consonant() {
                if info[i].pos != POS_BELOW_C && (info[i].pos != POS_POST_C || seen_below) {
                    base = i;
                    break;
                }
                if info[i].pos == POS_BELOW_C {
                    seen_below = true;
                }
                base = i;
            } else if start < i && info[i].cat == ZWJ && info[i - 1].cat == H {
                break;
            }
            if i <= limit {
                break;
            }
        }
    }
    if has_reph && base == start && limit - base <= 2 {
        has_reph = false;
    }

    // Posições antes da base, base e reph.
    for g in &mut info[start..base] {
        g.pos = g.pos.min(POS_PRE_C);
    }
    if base < end {
        info[base].pos = POS_BASE_C;
    }
    if has_reph {
        info[start].pos = POS_RA_TO_BECOME_REPH;
    }

    // Marcas soltas acompanham o caractere anterior.
    {
        let mut last_pos = POS_START;
        for i in start..end {
            let c = info[i].cat;
            if flag(c) & (JOINER | flag(N) | flag(RS) | flag(CM) | flag(H)) != 0 {
                info[i].pos = last_pos;
                if c == H && info[i].pos == POS_PRE_M {
                    for j in (start + 1..=i).rev() {
                        if info[j - 1].pos != POS_PRE_M {
                            info[i].pos = info[j - 1].pos;
                            break;
                        }
                    }
                }
            } else if info[i].pos != POS_SMVD {
                if c == MPST && i > start && info[i - 1].cat == SM {
                    info[i - 1].pos = info[i].pos;
                }
                last_pos = info[i].pos;
            }
        }
    }
    // Consoantes pós-base levam o que vem antes delas.
    {
        let mut last = base;
        for i in base + 1..end {
            if info[i].is_consonant() {
                for j in last + 1..i {
                    if info[j].pos < POS_SMVD {
                        info[j].pos = info[i].pos;
                    }
                }
                last = i;
            } else if flag(info[i].cat) & (flag(M) | flag(MPST)) != 0 {
                last = i;
            }
        }
    }

    // Ordena pela posição (estável), juntando aglomerados quebrados.
    {
        let syllable = info[start].syllable;
        for (k, g) in info[start..end].iter_mut().enumerate() {
            g.syllable = k.min(254) as u8;
        }
        info[start..end].sort_by_key(|g| g.pos);
        let mut first_left = end;
        let mut last_left = end;
        base = end;
        for (i, g) in info.iter().enumerate().take(end).skip(start) {
            if g.pos == POS_BASE_C {
                base = i;
                break;
            } else if g.pos == POS_PRE_M {
                if first_left == end {
                    first_left = i;
                }
                last_left = i;
            }
        }
        if first_left < last_left {
            info[first_left..=last_left].reverse();
            let mut i = first_left;
            for j in first_left..=last_left {
                if flag(info[j].cat) & (flag(M) | flag(MPST)) != 0 {
                    info[i..=j].reverse();
                    i = j + 1;
                }
            }
        }
        // Aglomerados depois da base: cada ciclo da permutação feita pela
        // ordenação vira um aglomerado só (na especificação antiga, tudo).
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        if ip.old_spec || end - start > 127 {
            ranges.push((base, end));
        } else {
            let mut orig: Vec<u8> = info[start..end].iter().map(|g| g.syllable).collect();
            for i in base..end {
                if orig[i - start] == 255 {
                    continue;
                }
                let (mut min, mut max) = (i, i);
                let mut j = start + orig[i - start] as usize;
                while j != i {
                    min = min.min(j);
                    max = max.max(j);
                    let next = start + orig[j - start] as usize;
                    orig[j - start] = 255;
                    j = next;
                }
                ranges.push((min.max(base), max + 1));
            }
        }
        for g in &mut info[start..end] {
            g.syllable = syllable;
        }
        for (a, b) in ranges {
            buf.merge_clusters(a, b);
        }
    }
    let info = &mut buf.info;

    // Máscaras dos recursos básicos.
    for g in info[start..end].iter_mut() {
        if g.pos != POS_RA_TO_BECOME_REPH {
            break;
        }
        g.mask |= plan.masks[RPHF];
    }
    let mut pre = plan.masks[HALF];
    if !ip.old_spec && !ip.blwf_post_only {
        pre |= plan.masks[BLWF];
    }
    for g in &mut info[start..base.min(end)] {
        g.mask |= pre;
    }
    let post = plan.masks[BLWF] | plan.masks[ABVF] | plan.masks[PSTF];
    for g in info[(base + 1).min(end)..end].iter_mut() {
        g.mask |= post;
    }
    // `pref`: Halant,Ra pós-base que forma pré-base.
    if plan.masks[PREF] != 0 && base + 2 < end {
        for i in base + 1..end - 1 {
            let g = [info[i].glyph, info[i + 1].glyph];
            if would(ip, font, &ip.pref, &g) {
                info[i].mask |= plan.masks[PREF];
                info[i + 1].mask |= plan.masks[PREF];
                break;
            }
        }
    }
    // ZWNJ desliga a forma meia das consoantes anteriores.
    for i in start + 1..end {
        if info[i].is_joiner() {
            let non_joiner = info[i].cat == ZWNJ;
            let mut j = i;
            loop {
                j -= 1;
                if non_joiner {
                    info[j].mask &= !plan.masks[HALF];
                }
                if j <= start || info[j].is_consonant() {
                    break;
                }
            }
        }
    }
}

pub(super) fn final_reordering(plan: &Plan, buf: &mut Buf) {
    let Some(ip) = plan.indic.as_ref() else {
        return;
    };
    let mut start = 0;
    while start < buf.info.len() {
        let end = next_syllable(buf, start);
        final_syllable(plan, ip, buf, start, end);
        start = end;
    }
}

fn final_syllable(plan: &Plan, ip: &IndicPlan, buf: &mut Buf, start: usize, end: usize) {
    // Viramas que perderam a classe numa ligadura+multiplicação voltam a ser H.
    if ip.virama != 0 {
        for g in &mut buf.info[start..end] {
            if g.glyph == ip.virama && g.ligated() && g.multiplied() {
                g.cat = H;
                g.props &= !(super::apply::LIGATED | super::apply::MULTIPLIED);
            }
        }
    }
    let is_mlym_taml = matches!(&ip.code, b"Mlym" | b"Taml");
    let mut try_pref = plan.masks[PREF] != 0;
    let pref_mask = plan.masks[PREF];

    // Acha a base de novo.
    let mut base = start;
    {
        let info = &mut buf.info;
        while base < end {
            if info[base].pos >= POS_BASE_C {
                if try_pref && base + 1 < end {
                    for i in base + 1..end {
                        if info[i].mask & pref_mask != 0 {
                            if !(info[i].substituted() && info[i].ligated_and_didnt_multiply()) {
                                base = i;
                                while base < end && info[base].is_halant() {
                                    base += 1;
                                }
                                if base < end {
                                    info[base].pos = POS_BASE_C;
                                }
                                try_pref = false;
                            }
                            break;
                        }
                    }
                    if base == end {
                        break;
                    }
                }
                if &ip.code == b"Mlym" {
                    let mut i = base + 1;
                    while i < end {
                        while i < end && info[i].is_joiner() {
                            i += 1;
                        }
                        if i == end || !info[i].is_halant() {
                            break;
                        }
                        i += 1;
                        while i < end && info[i].is_joiner() {
                            i += 1;
                        }
                        if i < end && info[i].is_consonant() && info[i].pos == POS_BELOW_C {
                            base = i;
                            info[base].pos = POS_BASE_C;
                        }
                        i += 1;
                    }
                }
                if start < base && info[base].pos > POS_BASE_C {
                    base -= 1;
                }
                break;
            }
            base += 1;
        }
        if base == end && start < base && info[base - 1].is_one_of(flag(ZWJ)) {
            base -= 1;
        }
        if base < end {
            while start < base && info[base].is_one_of(flag(N) | flag(H)) {
                base -= 1;
            }
        }
    }

    // Matra pré-base vai para perto da base (depois do último halant solto).
    if start + 1 < end && start < base {
        let info = &buf.info;
        let mut new_pos = if base == end { base - 2 } else { base - 1 };
        if !is_mlym_taml {
            'search: loop {
                while new_pos > start && !info[new_pos].is_one_of(flag(M) | flag(MPST) | flag(H)) {
                    new_pos -= 1;
                }
                if info[new_pos].is_halant() && info[new_pos].pos != POS_PRE_M {
                    if new_pos + 1 < end && info[new_pos + 1].cat == ZWJ && new_pos > start {
                        new_pos -= 1;
                        continue 'search;
                    }
                } else {
                    new_pos = start;
                }
                break;
            }
        }
        if start < new_pos && buf.info[new_pos].pos != POS_PRE_M {
            let mut i = new_pos;
            while i > start {
                if buf.info[i - 1].pos == POS_PRE_M {
                    let old = i - 1;
                    if old < base && base <= new_pos {
                        base -= 1;
                    }
                    let tmp = buf.info.remove(old);
                    buf.info.insert(new_pos, tmp);
                    buf.merge_clusters(new_pos, (base + 1).min(end));
                    new_pos -= 1;
                }
                i -= 1;
            }
        } else {
            for i in start..base {
                if buf.info[i].pos == POS_PRE_M {
                    buf.merge_clusters(i, (base + 1).min(end));
                    break;
                }
            }
        }
    }

    // Reph para a posição final.
    if start + 1 < end
        && buf.info[start].pos == POS_RA_TO_BECOME_REPH
        && ((buf.info[start].cat == REPHA) ^ buf.info[start].ligated_and_didnt_multiply())
    {
        let info = &buf.info;
        let after_halant = || -> Option<usize> {
            let mut p = start + 1;
            while p < base && !info[p].is_halant() {
                p += 1;
            }
            if p < base && info[p].is_halant() {
                if p + 1 < base && info[p + 1].is_joiner() {
                    p += 1;
                }
                return Some(p);
            }
            None
        };
        let mut target: Option<usize> = None;
        if ip.reph_pos != POS_AFTER_POST {
            target = after_halant();
            if target.is_none() && ip.reph_pos == POS_AFTER_MAIN {
                let mut p = base;
                while p + 1 < end && info[p + 1].pos <= POS_AFTER_MAIN {
                    p += 1;
                }
                if p < end {
                    target = Some(p);
                }
            }
            if target.is_none() && ip.reph_pos == POS_AFTER_SUB {
                let mut p = base;
                while p + 1 < end
                    && !matches!(info[p + 1].pos, POS_POST_C | POS_AFTER_POST | POS_SMVD)
                {
                    p += 1;
                }
                if p < end {
                    target = Some(p);
                }
            }
        }
        if target.is_none() {
            target = after_halant();
        }
        let new_reph = match target {
            Some(p) => p,
            None => {
                let mut p = end - 1;
                while p > start && info[p].pos == POS_SMVD {
                    p -= 1;
                }
                if info[p].is_halant() {
                    let dec = info[base + 1..p]
                        .iter()
                        .filter(|g| flag(g.cat) & (flag(M) | flag(MPST)) != 0)
                        .count();
                    p -= dec;
                }
                p
            }
        };
        buf.merge_clusters(start, new_reph + 1);
        let reph = buf.info.remove(start);
        buf.info.insert(new_reph, reph);
        if start < base && base <= new_reph {
            base -= 1;
        }
    }

    // Consoante pré-base reordenada (`pref`).
    if try_pref && base + 1 < end {
        for i in base + 1..end {
            if buf.info[i].mask & pref_mask != 0 {
                if buf.info[i].ligated_and_didnt_multiply() {
                    let info = &buf.info;
                    let mut new_pos = base;
                    if !is_mlym_taml {
                        while new_pos > start
                            && !info[new_pos - 1].is_one_of(flag(M) | flag(MPST) | flag(H))
                        {
                            new_pos -= 1;
                        }
                    }
                    if new_pos > start
                        && info[new_pos - 1].is_halant()
                        && new_pos < end
                        && info[new_pos].is_joiner()
                    {
                        new_pos += 1;
                    }
                    buf.merge_clusters(new_pos, i + 1);
                    let tmp = buf.info.remove(i);
                    buf.info.insert(new_pos, tmp);
                }
                break;
            }
        }
    }

    // `init` no matra à esquerda em começo de palavra.
    let info = &mut buf.info;
    if info[start].pos == POS_PRE_M
        && (start == 0
            || !matches!(
                info[start - 1].gc,
                GeneralCategory::Cf
                    | GeneralCategory::Cn
                    | GeneralCategory::Co
                    | GeneralCategory::Cs
                    | GeneralCategory::Ll
                    | GeneralCategory::Lm
                    | GeneralCategory::Lo
                    | GeneralCategory::Lt
                    | GeneralCategory::Lu
                    | GeneralCategory::Mc
                    | GeneralCategory::Me
                    | GeneralCategory::Mn
            ))
    {
        info[start].mask |= plan.masks[INIT];
    }
    let _ = (X, A, POS_AFTER_SUB, POS_BEFORE_SUB, POS_BEFORE_POST);
}

/// Restrições de vogais (como o HarfBuzz, dados do USE): vogal
/// independente seguida de um sinal que a faria parecer outra vogal ganha
/// um círculo pontilhado no meio (contra falsificação visual).
pub(super) fn vowel_constraints(script: Script, chars: &mut Vec<(char, u32)>) {
    let rule = |a: u32, b: u32| -> bool {
        match &script.code() {
            b"Deva" => match a {
                0x0905 => matches!(
                    b,
                    0x093A
                        | 0x093B
                        | 0x093E
                        | 0x0945
                        | 0x0946
                        | 0x0949
                        | 0x094A
                        | 0x094B
                        | 0x094C
                        | 0x094F
                        | 0x0956
                        | 0x0957
                ),
                0x0906 => matches!(b, 0x093A | 0x0945 | 0x0946 | 0x0947 | 0x0948),
                0x0909 => b == 0x0941,
                0x090F => matches!(b, 0x0945..=0x0947),
                _ => false,
            },
            b"Beng" => matches!(
                (a, b),
                (0x0985, 0x09BE) | (0x098B, 0x09C3) | (0x098C, 0x09E2)
            ),
            b"Guru" => match a {
                0x0A05 => matches!(b, 0x0A3E | 0x0A48 | 0x0A4C),
                0x0A72 => matches!(b, 0x0A3F | 0x0A40 | 0x0A47),
                0x0A73 => matches!(b, 0x0A41 | 0x0A42 | 0x0A4B),
                _ => false,
            },
            b"Gujr" => match a {
                0x0A85 => matches!(
                    b,
                    0x0ABE | 0x0AC5 | 0x0AC7 | 0x0AC8 | 0x0AC9 | 0x0ACB | 0x0ACC
                ),
                0x0AC5 => b == 0x0ABE,
                _ => false,
            },
            b"Orya" => matches!((a, b), (0x0B05, 0x0B3E) | (0x0B0F | 0x0B13, 0x0B57)),
            b"Taml" => (a, b) == (0x0B85, 0x0BC2),
            b"Telu" => match a {
                0x0C12 => matches!(b, 0x0C4C | 0x0C55),
                0x0C3F | 0x0C46 | 0x0C4A => b == 0x0C55,
                _ => false,
            },
            b"Knda" => matches!((a, b), (0x0C89 | 0x0C8B, 0x0CBE) | (0x0C92, 0x0CCC)),
            b"Mlym" => matches!(
                (a, b),
                (0x0D07 | 0x0D09, 0x0D57) | (0x0D0E, 0x0D46) | (0x0D12, 0x0D3E | 0x0D57)
            ),
            _ => false,
        }
    };
    let deva = &script.code() == b"Deva";
    let mut i = 0;
    while i + 1 < chars.len() {
        let (a, b) = (chars[i].0 as u32, chars[i + 1].0 as u32);
        if deva && a == 0x0930 && b == 0x094D && chars.get(i + 2).is_some_and(|c| c.0 == '\u{0907}')
        {
            let cl = chars[i + 2].1;
            chars.insert(i + 2, ('\u{25CC}', cl));
            i += 4;
            continue;
        }
        if rule(a, b) {
            let cl = chars[i + 1].1;
            chars.insert(i + 1, ('\u{25CC}', cl));
            i += 2;
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn syllables(s: &str) -> Vec<(usize, u8)> {
        let mut buf = Buf {
            info: s
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    let mut g = GlyphInfo::new(c, i as u32);
                    let (cat, pos) = rush_unicode::indic_category(c);
                    g.cat = cat;
                    g.pos = pos;
                    g
                })
                .collect(),
            pos: Vec::new(),
            rtl: false,
            next_lig: 1,
            limit: 1000,
        };
        find_syllables(&mut buf);
        let mut out = Vec::new();
        let mut start = 0;
        while start < buf.info.len() {
            let end = next_syllable(&buf, start);
            out.push((end - start, buf.info[start].syllable & 0x0F));
            start = end;
        }
        out
    }

    #[test]
    fn devanagari_syllables() {
        // हिन्दी = ह ि | न ् द ी
        assert_eq!(syllables("हिन्दी"), [(2, 0), (4, 0)]);
        // क्षत्रिय: क्ष | त्रि | य
        assert_eq!(syllables("क्षत्रिय"), [(3, 0), (4, 0), (1, 0)]);
        // अं (vogal + anusvara)
        assert_eq!(syllables("अं"), [(2, 1)]);
        // Matra solta: sílaba quebrada.
        assert_eq!(syllables("ि"), [(1, 4)]);
        assert_eq!(syllables("a"), [(1, 5)]);
    }
}
