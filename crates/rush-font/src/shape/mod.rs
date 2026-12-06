//! Moldagem de texto complexo (OpenType), no modelo do HarfBuzz: um buffer
//! de glifos com máscaras por glifo, um plano de recursos em estágios (com
//! pausas onde o shaper do script reordena), `GSUB` completo (tipos 1–8),
//! `GPOS` completo (tipos 1–9, com deltas de fontes variáveis) e shapers por
//! script:
//!
//! - árabe (e siríaco, N'Ko, mandaico...): formas de junção
//!   (`isol`/`init`/`medi`/`fina`...) pelos tipos de junção do Unicode,
//!   `rlig`, `calt`, `mset`;
//! - índico (devanágari, bengali, gurmukhi, guzerate, oriá, tâmil, télugo,
//!   canarês, malaiala): sílabas, consoante-base, reph, formas
//!   meias/subscritas/pós-base, reordenação inicial e final da
//!   especificação nova (`dev2`...);
//! - tailandês e laosiano: decomposição do SARA AM;
//! - o padrão (latim, grego, cirílico, hebraico, CJK...): `ccmp`, `locl`,
//!   ligaduras, `kern`, `mark`/`mkmk`.
//!
//! O texto entra em ordem lógica; a saída sai em ordem visual (invertida
//! para RTL), em unidades da fonte. Lacunas: Khmer, Myanmar, o USE (tibetano,
//! javanês, cingalês...), Hangul por jamos e o posicionamento de marcas de
//! reserva (fontes sem `GPOS`) usam o shaper padrão.

mod apply;
mod arabic;
mod indic;

use crate::ot::{Gdef, LayoutTable, Tag};
use crate::sfnt::Sfnt;
use apply::{Apply, LookupMap, BASE, MARK};
use rush_unicode::{GeneralCategory, Script};

pub(crate) const ATTACH_MARK: u8 = 1;
pub(crate) const ATTACH_CURSIVE: u8 = 2;

/// Bits de `GlyphInfo::uflags`.
const U_IGNORABLE: u8 = 1;
const U_ZWJ: u8 = 2;
const U_ZWNJ: u8 = 4;

/// Um glifo no buffer de moldagem.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GlyphInfo {
    pub glyph: u16,
    pub cluster: u32,
    pub mask: u32,
    /// Caractere de origem.
    pub ch: char,
    /// Classe (base/ligadura/marca) e o histórico (substituído, ligado...).
    pub props: u8,
    /// Id da ligadura (3 bits) e componente (4 bits).
    pub lig: u8,
    pub syllable: u8,
    /// Dados do shaper (categoria e posição índicas, ação árabe).
    pub cat: u8,
    pub pos: u8,
    pub uflags: u8,
    pub gc: GeneralCategory,
}

impl GlyphInfo {
    fn new(ch: char, cluster: u32) -> GlyphInfo {
        let mut uflags = 0;
        if rush_unicode::is_default_ignorable(ch) {
            uflags |= U_IGNORABLE;
        }
        match ch {
            '\u{200D}' => uflags |= U_ZWJ,
            '\u{200C}' => uflags |= U_ZWNJ,
            _ => {}
        }
        GlyphInfo {
            ch,
            cluster,
            uflags,
            gc: rush_unicode::general_category(ch),
            ..Default::default()
        }
    }

    #[inline]
    pub(crate) fn is_ignorable(&self) -> bool {
        self.uflags & U_IGNORABLE != 0
    }
    #[inline]
    pub(crate) fn is_zwj(&self) -> bool {
        self.uflags & U_ZWJ != 0
    }
    #[inline]
    pub(crate) fn is_zwnj(&self) -> bool {
        self.uflags & U_ZWNJ != 0
    }
}

/// Posição de um glifo (unidades da fonte).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GlyphPos {
    pub x_advance: i32,
    pub x_offset: i32,
    pub y_offset: i32,
    pub attach_chain: i16,
    pub attach_type: u8,
}

/// Buffer de moldagem.
pub(crate) struct Buf {
    pub info: Vec<GlyphInfo>,
    pub pos: Vec<GlyphPos>,
    pub rtl: bool,
    pub next_lig: u8,
    /// Tamanho máximo (substituições múltiplas).
    pub limit: usize,
}

/// Tabelas de layout de uma fonte (`GSUB`, `GPOS`, `GDEF`), copiadas.
#[derive(Default)]
pub struct Layout {
    gsub: Option<LayoutTable>,
    gpos: Option<LayoutTable>,
    gdef: Gdef,
}

impl Layout {
    /// Lê as tabelas de um sfnt (vazio se a fonte não tem nenhuma).
    pub fn parse(sfnt: &[u8]) -> Layout {
        let Ok(s) = Sfnt::parse(sfnt) else {
            return Layout::default();
        };
        Layout {
            gsub: s.table(b"GSUB").and_then(LayoutTable::new),
            gpos: s.table(b"GPOS").and_then(LayoutTable::new),
            gdef: s.table(b"GDEF").map(Gdef::parse).unwrap_or_default(),
        }
    }

    pub fn heap_bytes(&self) -> usize {
        self.gsub.as_ref().map_or(0, |t| t.data.len())
            + self.gpos.as_ref().map_or(0, |t| t.data.len())
            + self.gdef.heap_bytes()
    }

    pub fn has_gsub(&self) -> bool {
        self.gsub.is_some()
    }

    pub fn has_gpos(&self) -> bool {
        self.gpos.is_some()
    }
}

/// O que o moldador precisa da fonte além das tabelas.
pub struct FontRef<'a> {
    pub layout: &'a Layout,
    /// Glifo nominal de um caractere (`cmap`; 0 = não tem).
    pub glyph: &'a dyn Fn(char) -> u16,
    /// Avanço horizontal de um glifo (unidades da fonte).
    pub advance: &'a dyn Fn(u16) -> i32,
    /// Coordenadas normalizadas de variação (vazio = fonte estática ou
    /// instância padrão).
    pub coords: &'a [f32],
}

/// Um glifo moldado, em ordem visual, em unidades da fonte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shaped {
    pub glyph: u16,
    /// Índice do primeiro caractere do aglomerado de origem.
    pub cluster: u32,
    pub x_advance: i32,
    pub x_offset: i32,
    /// Para cima (como na fonte).
    pub y_offset: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shaper {
    Default,
    Arabic,
    Indic,
    Thai,
    Hebrew,
}

/// Pausa entre estágios do `GSUB` (onde o shaper mexe no buffer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pause {
    None,
    IndicInitial,
    IndicFinal,
}

#[derive(Default)]
struct Stage {
    lookups: Vec<LookupMap>,
}

const F_GLOBAL: u8 = 1;
const F_MANUAL_ZWNJ: u8 = 2;
const F_MANUAL_ZWJ: u8 = 4;
const F_PER_SYLLABLE: u8 = 8;
const F_MANUAL_JOINERS: u8 = F_MANUAL_ZWNJ | F_MANUAL_ZWJ;

struct FeatureReq {
    tag: Tag,
    value: u32,
    flags: u8,
    stage: usize,
    order: usize,
}

/// Plano de moldagem de um script numa fonte: recursos em estágios, com as
/// lookups de cada um e as máscaras.
pub struct Plan {
    shaper: Shaper,
    script: Script,
    rtl: bool,
    gsub: Vec<Stage>,
    pauses: Vec<Pause>,
    gpos: Vec<LookupMap>,
    global_mask: u32,
    /// Máscaras dos recursos por glifo (árabe: `isol`..`init`; índico:
    /// `rphf`, `pref`, `blwf`, `abvf`, `half`, `pstf`, `init`).
    masks: [u32; 8],
    indic: Option<indic::IndicPlan>,
    zero_marks: bool,
    /// Hebraico sem `mark` no `GPOS`: letra+ponto viram formas de
    /// apresentação (U+FB1D..FB4F).
    hebrew_forms: bool,
}

/// Recursos que o plano liga por padrão, em ordem (como o HarfBuzz).
const COMMON: [(&[u8; 4], u8); 7] = [
    (b"abvm", F_GLOBAL),
    (b"blwm", F_GLOBAL),
    (b"ccmp", F_GLOBAL),
    (b"locl", F_GLOBAL),
    (b"mark", F_GLOBAL | F_MANUAL_JOINERS),
    (b"mkmk", F_GLOBAL | F_MANUAL_JOINERS),
    (b"rlig", F_GLOBAL),
];
const HORIZONTAL: [(&[u8; 4], u8); 7] = [
    (b"calt", F_GLOBAL | F_MANUAL_JOINERS),
    (b"clig", F_GLOBAL),
    (b"curs", F_GLOBAL),
    (b"dist", F_GLOBAL),
    (b"kern", F_GLOBAL),
    (b"liga", F_GLOBAL),
    (b"rclt", F_GLOBAL),
];

struct Builder {
    feats: Vec<FeatureReq>,
    stage: usize,
    pauses: Vec<Pause>,
}

impl Builder {
    fn add(&mut self, tag: &[u8; 4], flags: u8, value: u32) {
        let order = self.feats.len();
        self.feats.push(FeatureReq {
            tag: *tag,
            value,
            flags,
            stage: self.stage,
            order,
        });
    }

    fn pause(&mut self, p: Pause) {
        self.pauses.push(p);
        self.stage += 1;
    }
}

impl Plan {
    /// Monta o plano. `user`: recursos pedidos (`(tag, valor)`, valor 0
    /// desliga, a última menção vale); `glyph`: o `cmap` da fonte.
    pub fn new(
        layout: &Layout,
        script: Script,
        rtl: bool,
        lang: Option<Tag>,
        user: &[(Tag, u32)],
        glyph: &dyn Fn(char) -> u16,
    ) -> Plan {
        let code = script.code();
        let shaper = match &code {
            b"Arab" | b"Syrc" | b"Nkoo" | b"Mand" | b"Mani" | b"Mong" | b"Phlp" => Shaper::Arabic,
            b"Deva" | b"Beng" | b"Guru" | b"Gujr" | b"Orya" | b"Taml" | b"Telu" | b"Knda"
            | b"Mlym" => Shaper::Indic,
            b"Thai" | b"Laoo" => Shaper::Thai,
            b"Hebr" => Shaper::Hebrew,
            _ => Shaper::Default,
        };
        let mut b = Builder {
            feats: Vec::new(),
            stage: 0,
            pauses: Vec::new(),
        };
        b.add(b"rvrn", F_GLOBAL, 1);
        b.pause(Pause::None);
        if rtl {
            b.add(b"rtla", F_GLOBAL, 1);
        } else {
            b.add(b"ltra", F_GLOBAL, 1);
            b.add(b"ltrm", F_GLOBAL, 1);
        }
        match shaper {
            Shaper::Arabic => arabic::collect_features(&mut b),
            Shaper::Indic => indic::collect_features(&mut b),
            _ => {}
        }
        for (t, f) in COMMON.iter().chain(HORIZONTAL.iter()) {
            b.add(t, *f, 1);
        }
        for &(tag, v) in user {
            b.add(&tag, F_GLOBAL, v);
        }
        if shaper == Shaper::Indic {
            // O índico desliga as ligaduras opcionais (como o HarfBuzz).
            b.add(b"liga", F_GLOBAL, 0);
        }

        // Tags de script e `LangSys` de cada tabela.
        let tags = script.ot_tags();
        let script_tags: Vec<Tag> = if tags[0] == tags[1] {
            vec![tags[0]]
        } else {
            tags.to_vec()
        };
        let ls_gsub = layout
            .gsub
            .as_ref()
            .and_then(|t| t.lang_sys(&script_tags, lang));
        let ls_gpos = layout
            .gpos
            .as_ref()
            .and_then(|t| t.lang_sys(&script_tags, lang));
        let feature_lookups = |table: &Option<LayoutTable>,
                               ls: Option<(usize, Tag)>,
                               tag: &Tag|
         -> (Vec<u16>, bool) {
            let (Some(t), Some((ls, _))) = (table.as_ref(), ls) else {
                return (Vec::new(), false);
            };
            let mut out = Vec::new();
            let mut found = false;
            for (fi, _) in t.lang_features(ls) {
                if let Some((ft, lookups)) = t.feature(fi) {
                    if &ft == tag {
                        found = true;
                        out.extend(lookups);
                    }
                }
            }
            (out, found)
        };

        // Junta as menções de uma mesma tag: a última define o valor.
        let mut feats = b.feats;
        feats.sort_by(|a, b| a.tag.cmp(&b.tag).then(a.order.cmp(&b.order)));
        let mut merged: Vec<FeatureReq> = Vec::new();
        for f in feats {
            match merged.last_mut() {
                Some(m) if m.tag == f.tag => {
                    if f.flags & F_GLOBAL != 0 {
                        m.value = f.value;
                        m.flags |= F_GLOBAL;
                    } else {
                        m.value = m.value.max(f.value);
                    }
                    m.flags |= f.flags & (F_MANUAL_JOINERS | F_PER_SYLLABLE);
                    m.stage = m.stage.min(f.stage);
                }
                _ => merged.push(f),
            }
        }

        let stages = b.stage + 1;
        let mut gsub: Vec<Stage> = (0..stages).map(|_| Stage::default()).collect();
        let mut gpos: Vec<LookupMap> = Vec::new();
        let mut global_mask = 1u32;
        let mut next_bit = 1u32;
        let mut tag_masks: Vec<(Tag, u32)> = Vec::new();
        let mut gsub_feature_lookups: Vec<(Tag, Vec<u16>)> = Vec::new();
        let mut gpos_mark = false;
        for f in &merged {
            if f.value == 0 && f.flags & F_GLOBAL != 0 {
                continue;
            }
            let (sl, sf) = feature_lookups(&layout.gsub, ls_gsub, &f.tag);
            let (pl, pf) = feature_lookups(&layout.gpos, ls_gpos, &f.tag);
            if !sf && !pf {
                continue;
            }
            gpos_mark |= pf && &f.tag == b"mark";
            let mask = if f.flags & F_GLOBAL != 0 && f.value <= 1 {
                1
            } else {
                let bits = 32 - f.value.max(1).leading_zeros();
                if next_bit + bits > 31 {
                    continue;
                }
                let m = ((1u32 << bits) - 1) << next_bit;
                if f.flags & F_GLOBAL != 0 {
                    global_mask |= (f.value << next_bit) & m;
                }
                next_bit += bits;
                m
            };
            tag_masks.push((f.tag, mask));
            let lm = |index: u16| LookupMap {
                index,
                mask,
                auto_zwnj: f.flags & F_MANUAL_ZWNJ == 0,
                auto_zwj: f.flags & F_MANUAL_ZWJ == 0,
                per_syllable: f.flags & F_PER_SYLLABLE != 0,
                value: f.value,
            };
            gsub[f.stage].lookups.extend(sl.iter().map(|&i| lm(i)));
            gpos.extend(pl.iter().map(|&i| lm(i)));
            gsub_feature_lookups.push((f.tag, sl));
        }
        // Recurso obrigatório do `LangSys`.
        for (table, ls, dst) in [
            (&layout.gsub, ls_gsub, 0usize),
            (&layout.gpos, ls_gpos, 1usize),
        ] {
            let (Some(t), Some((ls, _))) = (table.as_ref(), ls) else {
                continue;
            };
            for (fi, req) in t.lang_features(ls) {
                if !req {
                    continue;
                }
                if let Some((_, lookups)) = t.feature(fi) {
                    let maps = lookups.into_iter().map(|index| LookupMap {
                        index,
                        mask: 1,
                        auto_zwnj: true,
                        auto_zwj: true,
                        per_syllable: false,
                        value: 1,
                    });
                    if dst == 0 {
                        gsub[0].lookups.extend(maps);
                    } else {
                        gpos.extend(maps);
                    }
                }
            }
        }
        let dedup = |v: &mut Vec<LookupMap>| {
            v.sort_by_key(|l| l.index);
            v.dedup_by(|b, a| {
                if a.index == b.index {
                    a.mask |= b.mask;
                    a.auto_zwnj &= b.auto_zwnj;
                    a.auto_zwj &= b.auto_zwj;
                    a.per_syllable |= b.per_syllable;
                    a.value = a.value.max(b.value);
                    true
                } else {
                    false
                }
            });
        };
        for s in &mut gsub {
            dedup(&mut s.lookups);
        }
        dedup(&mut gpos);

        let mask_of = |t: &[u8; 4]| {
            tag_masks
                .iter()
                .find(|m| &m.0 == t)
                .map_or(0, |m| m.1)
        };
        let mut masks = [0u32; 8];
        match shaper {
            Shaper::Arabic => {
                for (i, t) in arabic::FEATURES.iter().enumerate() {
                    masks[i] = mask_of(t);
                }
            }
            Shaper::Indic => {
                for (i, t) in indic::MASKED.iter().enumerate() {
                    masks[i] = mask_of(t);
                }
            }
            _ => {}
        }
        let found = ls_gsub.map(|x| x.1);
        let indic = (shaper == Shaper::Indic).then(|| {
            let lookups = |t: &[u8; 4]| {
                gsub_feature_lookups
                    .iter()
                    .find(|f| &f.0 == t)
                    .map(|f| f.1.clone())
                    .unwrap_or_default()
            };
            indic::IndicPlan::new(script, found, &lookups, glyph)
        });
        Plan {
            shaper,
            script,
            rtl,
            gsub,
            pauses: b.pauses,
            gpos,
            global_mask,
            masks,
            indic,
            zero_marks: shaper != Shaper::Indic,
            hebrew_forms: shaper == Shaper::Hebrew && !gpos_mark,
        }
    }

    /// Script do plano.
    pub fn script(&self) -> Script {
        self.script
    }
}

/// Decomposição canônica completa de `c`.
fn decompose_full(c: char, out: &mut Vec<char>) {
    match rush_unicode::decompose(c) {
        Some((a, b)) => {
            decompose_full(a, out);
            if let Some(b) = b {
                out.push(b);
            }
        }
        None => out.push(c),
    }
}

/// Normalização do HarfBuzz (modo "diacríticos compostos"): decompõe o que
/// a fonte não tem (ou sempre, no índico), ordena as marcas pela classe
/// combinante e recompõe o que a fonte tem.
fn normalize(
    shaper: Shaper,
    hebrew_forms: bool,
    chars: &mut Vec<(char, u32)>,
    has: &dyn Fn(char) -> bool,
) {
    if chars.iter().all(|c| (c.0 as u32) < 0xC0) {
        return;
    }
    // Como o HarfBuzz, só recompõe se houver marca depois do primeiro
    // caractere.
    let any_mark = chars
        .iter()
        .skip(1)
        .any(|c| rush_unicode::general_category(c.0).is_mark());
    let mut out: Vec<(char, u32)> = Vec::with_capacity(chars.len() + 4);
    let mut tmp = Vec::new();
    for &(c, cl) in chars.iter() {
        let always = shaper == Shaper::Indic
            && !matches!(c, '\u{0931}' | '\u{09DC}' | '\u{09DD}' | '\u{0B94}');
        if (c as u32) < 0xC0 || (!always && has(c)) {
            out.push((c, cl));
            continue;
        }
        tmp.clear();
        decompose_full(c, &mut tmp);
        if tmp.len() > 1 && (always || tmp.iter().all(|&d| has(d))) {
            out.extend(tmp.iter().map(|&d| (d, cl)));
        } else {
            out.push((c, cl));
        }
    }
    // Ordena as marcas de cada trecho pela classe combinante modificada
    // (inserção estável; quem anda junta o aglomerado), com os ajustes do
    // árabe e do hebraico.
    let mut cc: Vec<u8> = out.iter().map(|c| modified_ccc(c.0)).collect();
    let mut i = 0;
    while i < out.len() {
        if cc[i] == 0 {
            i += 1;
            continue;
        }
        let s = i;
        while i < out.len() && cc[i] != 0 {
            i += 1;
        }
        if i - s < 2 || i - s > 32 {
            continue;
        }
        for k in s + 1..i {
            let mut j = k;
            while j > s && cc[j - 1] > cc[k] {
                j -= 1;
            }
            if j == k {
                continue;
            }
            let cl = out[j..=k].iter().map(|x| x.1).min().unwrap_or(0);
            out[j..=k].rotate_right(1);
            cc[j..=k].rotate_right(1);
            for x in &mut out[j..=k] {
                x.1 = cl;
            }
        }
        match shaper {
            Shaper::Arabic => arabic_reorder_marks(&mut out[s..i], &mut cc[s..i]),
            Shaper::Hebrew => {
                for k in 2..i - s {
                    let (c0, c1, c2) = (cc[s + k - 2], cc[s + k - 1], cc[s + k]);
                    // patah/qamats + sheva/hiriq + meteg/abaixo.
                    if matches!(c0, 20 | 21) && matches!(c1, 22 | 23) && matches!(c2, 25 | 220) {
                        let cl = out[s + k - 1].1.min(out[s + k].1);
                        out.swap(s + k - 1, s + k);
                        cc.swap(s + k - 1, s + k);
                        out[s + k - 1].1 = cl;
                        out[s + k].1 = cl;
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    // Recompõe marca com a base, se a fonte tem a forma composta (só se a
    // entrada tinha marcas, como o HarfBuzz).
    if !any_mark {
        *chars = out;
        return;
    }
    let mut res: Vec<(char, u32)> = Vec::with_capacity(out.len());
    let mut res_cc: Vec<u8> = Vec::with_capacity(out.len());
    let mut starter: Option<usize> = None;
    for (&(c, cl), &ccc) in out.iter().zip(cc.iter()) {
        if rush_unicode::general_category(c).is_mark() {
            if let Some(st) = starter {
                let unblocked = st == res.len() - 1 || res_cc[res.len() - 1] < ccc;
                let a = res[st].0;
                let composed = if shaper == Shaper::Indic {
                    if rush_unicode::general_category(a).is_mark() {
                        None
                    } else if a == '\u{09AF}' && c == '\u{09BC}' {
                        Some('\u{09DF}')
                    } else {
                        rush_unicode::compose(a, c)
                    }
                } else {
                    rush_unicode::compose(a, c)
                        .or_else(|| hebrew_forms.then(|| hebrew_compose(a, c)).flatten())
                };
                if let Some(x) = composed.filter(|&x| unblocked && has(x)) {
                    res[st].0 = x;
                    res[st].1 = res[st].1.min(cl);
                    continue;
                }
            }
        }
        res.push((c, cl));
        res_cc.push(ccc);
        if ccc == 0 {
            starter = Some(res.len() - 1);
        }
    }
    *chars = res;
}

/// Classe combinante modificada do HarfBuzz: no hebraico e no árabe a
/// ordem segue a do desenho (daguesh antes das vogais, shadda antes das
/// outras marcas); no tailandês/laosiano/télugo/tibetano, ajustes pontuais.
fn modified_ccc(c: char) -> u8 {
    match c {
        '\u{1A60}' | '\u{0FC6}' => return 254,
        '\u{0F39}' => return 127,
        _ => {}
    }
    let k = rush_unicode::combining_class(c);
    match k {
        10..=26 => [22, 15, 16, 17, 23, 18, 19, 20, 21, 14, 24, 12, 25, 13, 10, 11, 26][k as usize - 10],
        27..=33 => [28, 29, 30, 31, 32, 33, 27][k as usize - 27],
        84 | 91 => 0,
        103 => 3,
        130 => 132,
        132 => 131,
        _ => k,
    }
}

/// Árabe: as marcas modificadoras (hamza acima/abaixo etc., classes 220 e
/// 230) vão para o começo da sequência de marcas, como no HarfBuzz.
fn arabic_reorder_marks(out: &mut [(char, u32)], cc: &mut [u8]) {
    let is_mcm = |c: char| {
        matches!(
            c,
            '\u{0654}'
                | '\u{0655}'
                | '\u{0658}'
                | '\u{06DC}'
                | '\u{06E3}'
                | '\u{06E7}'
                | '\u{06E8}'
                | '\u{08CA}'
                | '\u{08CB}'
                | '\u{08CD}'
                | '\u{08CE}'
                | '\u{08CF}'
                | '\u{08D3}'
                | '\u{08F3}'
        )
    };
    let end = out.len();
    let mut start = 0;
    let mut i = 0;
    for class in [220u8, 230] {
        while i < end && cc[i] < class {
            i += 1;
        }
        if i == end {
            break;
        }
        if cc[i] > class {
            continue;
        }
        let mut j = i;
        while j < end && cc[j] == class && is_mcm(out[j].0) {
            j += 1;
        }
        if i == j {
            continue;
        }
        let cl = out[start..j].iter().map(|x| x.1).min().unwrap_or(0);
        out[start..j].rotate_right(j - i);
        cc[start..j].rotate_right(j - i);
        for x in &mut out[start..j] {
            x.1 = cl;
        }
        let new_start = start + j - i;
        let new_cc = if class == 220 { 25 } else { 26 };
        while start < new_start {
            cc[start] = new_cc;
            start += 1;
        }
        i = j;
    }
}

/// Molda `text` (ordem lógica, um trecho de um script e uma direção) com o
/// plano; `out` recebe os glifos em ordem visual. `cluster0` é somado aos
/// índices de aglomerado.
pub fn shape(font: &FontRef, plan: &Plan, text: &[char], cluster0: u32, out: &mut Vec<Shaped>) {
    let glyph = font.glyph;
    let has = |c: char| glyph(c) != 0;
    let mut chars: Vec<(char, u32)> = text
        .iter()
        .enumerate()
        .map(|(i, &c)| (c, cluster0 + i as u32))
        .collect();
    form_clusters(&mut chars);
    if plan.shaper == Shaper::Indic {
        indic::vowel_constraints(plan.script, &mut chars);
    }
    // Espelhamento (parênteses etc.) em trechos RTL.
    if plan.rtl {
        for c in &mut chars {
            if let Some(m) = rush_unicode::mirror(c.0) {
                if has(m) {
                    c.0 = m;
                }
            }
        }
    }
    if plan.shaper == Shaper::Thai {
        thai_sara_am(&mut chars);
    }
    normalize(plan.shaper, plan.hebrew_forms, &mut chars, &has);

    let n = chars.len();
    let mut buf = Buf {
        info: Vec::with_capacity(n + 8),
        pos: Vec::new(),
        rtl: plan.rtl,
        next_lig: 1,
        limit: n * 8 + 64,
    };
    for &(c, cl) in &chars {
        let mut g = GlyphInfo::new(c, cl);
        g.glyph = glyph(c);
        g.mask = plan.global_mask;
        buf.info.push(g);
    }
    // Classes de glifo (do `GDEF`, ou pela categoria Unicode).
    let gdef = &font.layout.gdef;
    for g in &mut buf.info {
        g.props = if gdef.has_classes() {
            match gdef.glyph_class(g.glyph) {
                1 => BASE,
                2 => apply::LIGATURE,
                3 => MARK,
                _ => 0,
            }
        } else if g.gc == GeneralCategory::Mn && !g.is_ignorable() {
            MARK
        } else {
            BASE
        };
    }
    match plan.shaper {
        Shaper::Arabic => arabic::setup_masks(plan, &mut buf),
        Shaper::Indic => indic::setup(plan, &mut buf),
        _ => {}
    }

    // GSUB, estágio a estágio.
    if let Some(t) = font.layout.gsub.as_ref() {
        for (si, stage) in plan.gsub.iter().enumerate() {
            for lm in &stage.lookups {
                let mut a = Apply {
                    t,
                    gdef,
                    coords: font.coords,
                    gpos: false,
                    map: *lm,
                    budget: buf.info.len() * 64 + 4096,
                };
                a.apply_lookup(&mut buf);
            }
            match plan.pauses.get(si) {
                Some(Pause::IndicInitial) => indic::initial_reordering(plan, font, &mut buf),
                Some(Pause::IndicFinal) => indic::final_reordering(plan, &mut buf),
                _ => {}
            }
        }
    } else if let Some(ip) = &plan.indic {
        // Sem `GSUB` ainda vale a reordenação (o i-matra vai para a frente).
        let _ = ip;
        indic::initial_reordering(plan, font, &mut buf);
        indic::final_reordering(plan, &mut buf);
    }

    // Posições: avanços da fonte e `GPOS`.
    buf.pos = buf
        .info
        .iter()
        .map(|g| GlyphPos {
            x_advance: (font.advance)(g.glyph),
            ..Default::default()
        })
        .collect();
    if let Some(t) = font.layout.gpos.as_ref() {
        for lm in &plan.gpos {
            let mut a = Apply {
                t,
                gdef,
                coords: font.coords,
                gpos: true,
                map: *lm,
                budget: buf.info.len() * 64 + 4096,
            };
            a.apply_lookup(&mut buf);
        }
    }
    if plan.zero_marks {
        for (g, p) in buf.info.iter().zip(buf.pos.iter_mut()) {
            if g.is_mark() {
                p.x_advance = 0;
            }
        }
    }
    // Invisíveis (ZWJ, seletores de variação...) não ocupam espaço.
    for (g, p) in buf.info.iter().zip(buf.pos.iter_mut()) {
        if g.is_ignorable() && !g.substituted() {
            *p = GlyphPos::default();
        }
    }
    // Anexações (marcas e cursivas) acumulam o deslocamento do pai.
    for i in 0..buf.pos.len() {
        propagate(&mut buf.pos, i, plan.rtl, 0);
    }
    // Os invisíveis que sobraram viram o glifo do espaço (sem avanço), como
    // no HarfBuzz; sem espaço na fonte, saem.
    let space = glyph(' ');
    let start = out.len();
    for (g, p) in buf.info.iter().zip(buf.pos.iter()) {
        let hidden = g.is_ignorable() && !g.substituted();
        if hidden && space == 0 {
            continue;
        }
        out.push(Shaped {
            glyph: if hidden { space } else { g.glyph },
            cluster: g.cluster,
            x_advance: p.x_advance,
            x_offset: p.x_offset,
            y_offset: p.y_offset,
        });
    }
    if plan.rtl {
        out[start..].reverse();
    }
}

/// Formas de apresentação hebraicas com daguesh (U+05D0..05EA).
const DAGESH_FORMS: [u16; 27] = [
    0xFB30, 0xFB31, 0xFB32, 0xFB33, 0xFB34, 0xFB35, 0xFB36, 0, 0xFB38, 0xFB39, 0xFB3A, 0xFB3B,
    0xFB3C, 0, 0xFB3E, 0, 0xFB40, 0xFB41, 0, 0xFB43, 0xFB44, 0, 0xFB46, 0xFB47, 0xFB48, 0xFB49,
    0xFB4A,
];

/// Composição hebraica de recurso (como o HarfBuzz) para fontes sem
/// posicionamento de marcas: letra + ponto na forma de apresentação.
fn hebrew_compose(a: char, b: char) -> Option<char> {
    let (a, b) = (a as u32, b as u32);
    let r = match (b, a) {
        (0x05B4, 0x05D9) => 0xFB1D,
        (0x05B7, 0x05F2) => 0xFB1F,
        (0x05B7, 0x05D0) => 0xFB2E,
        (0x05B8, 0x05D0) => 0xFB2F,
        (0x05B9, 0x05D5) => 0xFB4B,
        (0x05BC, 0x05D0..=0x05EA) => DAGESH_FORMS[(a - 0x05D0) as usize] as u32,
        (0x05BC, 0xFB2A) => 0xFB2C,
        (0x05BC, 0xFB2B) => 0xFB2D,
        (0x05BF, 0x05D1) => 0xFB4C,
        (0x05BF, 0x05DB) => 0xFB4D,
        (0x05BF, 0x05E4) => 0xFB4E,
        (0x05C1, 0x05E9) => 0xFB2A,
        (0x05C1, 0xFB49) => 0xFB2C,
        (0x05C2, 0x05E9) => 0xFB2B,
        (0x05C2, 0xFB49) => 0xFB2D,
        _ => 0,
    };
    char::from_u32(r).filter(|_| r != 0)
}

/// Aglomerados por grafema (o `MonotoneGraphemes` do HarfBuzz): marcas,
/// ZWJ (e o pictograma depois dele), modificadores de emoji, tags e o
/// segundo indicador regional de cada par ficam no aglomerado do anterior.
fn form_clusters(chars: &mut [(char, u32)]) {
    let is_ri = |c: char| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c);
    let mut run = usize::from(chars.first().is_some_and(|c| is_ri(c.0)));
    for i in 1..chars.len() {
        let c = chars[i].0;
        let prev = chars[i - 1].0;
        let mut cont = rush_unicode::general_category(c).is_mark()
            || c == '\u{200D}'
            || (prev == '\u{200D}' && rush_unicode::is_extended_pictographic(c))
            || ('\u{1F3FB}'..='\u{1F3FF}').contains(&c)
            || ('\u{E0020}'..='\u{E007F}').contains(&c)
            || matches!(c, '\u{FF9E}' | '\u{FF9F}');
        if is_ri(c) {
            cont |= run % 2 == 1;
            run += 1;
        } else {
            run = 0;
        }
        if cont {
            chars[i].1 = chars[i - 1].1;
        }
    }
}

fn propagate(pos: &mut [GlyphPos], i: usize, rtl: bool, depth: u8) {
    let chain = pos[i].attach_chain;
    let kind = pos[i].attach_type;
    if chain == 0 {
        return;
    }
    pos[i].attach_chain = 0;
    let j = i as isize + chain as isize;
    if j < 0 || j as usize >= pos.len() || depth > 64 {
        return;
    }
    let j = j as usize;
    propagate(pos, j, rtl, depth + 1);
    if kind & ATTACH_CURSIVE != 0 {
        pos[i].y_offset += pos[j].y_offset;
    } else if j < i {
        pos[i].x_offset += pos[j].x_offset;
        pos[i].y_offset += pos[j].y_offset;
        if !rtl {
            for k in j..i {
                pos[i].x_offset -= pos[k].x_advance;
            }
        } else {
            for k in j + 1..=i {
                pos[i].x_offset += pos[k].x_advance;
            }
        }
    }
}

/// Tailandês/laosiano: SARA AM vira NIKHAHIT + SARA AA, e o NIKHAHIT passa
/// para antes das marcas superiores que o precedem (como o Uniscribe).
fn thai_sara_am(chars: &mut Vec<(char, u32)>) {
    let is_am = |c: char| (c as u32 & !0x80) == 0x0E33;
    if !chars.iter().any(|c| is_am(c.0)) {
        return;
    }
    let above = |c: char| {
        let u = c as u32 & !0x80;
        matches!(u, 0x0E34..=0x0E37 | 0x0E47..=0x0E4E | 0x0E31 | 0x0E3B)
    };
    let mut out: Vec<(char, u32)> = Vec::with_capacity(chars.len() + 2);
    for &(c, cl) in chars.iter() {
        if !is_am(c) {
            out.push((c, cl));
            continue;
        }
        let u = c as u32;
        let nikhahit = char::from_u32(u - 0x0E33 + 0x0E4D).unwrap_or(c);
        let aa = char::from_u32(u - 1).unwrap_or(c);
        let mut at = out.len();
        while at > 0 && above(out[at - 1].0) {
            at -= 1;
        }
        let moved = at < out.len();
        out.insert(at, (nikhahit, cl));
        out.push((aa, cl));
        // O NIKHAHIT é marca: junta com o aglomerado anterior (a base).
        let mut s = if moved { at } else { at.saturating_sub(1) };
        while s > 0 && out[s - 1].1 == out[s].1 {
            s -= 1;
        }
        let cluster = out[s..].iter().map(|x| x.1).min().unwrap_or(cl);
        for x in &mut out[s..] {
            x.1 = cluster;
        }
    }
    *chars = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thai_sara_am_moves_nikhahit() {
        let mut v: Vec<(char, u32)> = "\u{0E14}\u{0E4B}\u{0E33}"
            .chars()
            .enumerate()
            .map(|(i, c)| (c, i as u32))
            .collect();
        thai_sara_am(&mut v);
        let s: String = v.iter().map(|x| x.0).collect();
        assert_eq!(s, "\u{0E14}\u{0E4D}\u{0E4B}\u{0E32}");
    }

    #[test]
    fn normalization_composes_when_font_has_it() {
        let mut v = vec![('e', 0), ('\u{301}', 1)];
        normalize(Shaper::Default, false, &mut v, &|c| c == 'é' || c == 'e');
        assert_eq!(v, [('é', 0)]);
        let mut v = vec![('é', 0)];
        normalize(Shaper::Default, false, &mut v, &|c| c == 'e' || c == '\u{301}');
        assert_eq!(v, [('e', 0), ('\u{301}', 0)]);
        // Marcas reordenadas pela classe combinante (230 depois de 220).
        let mut v = vec![('a', 0), ('\u{301}', 1), ('\u{323}', 2)];
        normalize(Shaper::Default, false, &mut v, &|_| false);
        assert_eq!(v[1].0, '\u{323}');
    }
}
