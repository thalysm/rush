//! Texto internacional do Rush, sem dependências externas e sem `unsafe`.
//!
//! - Propriedades Unicode em tabelas compactas geradas (três etapas, ~130 KB
//!   no total; ver `tools/gen-tables`): classe bidi, espelhamento e
//!   colchetes pareados, classe de quebra de linha, quebra de grafema,
//!   `Indic_Conjunct_Break`, script, categoria geral, tipo de junção (árabe),
//!   classe combinante, propriedades de emoji, decomposições canônicas e as
//!   categorias do shaper índico.
//! - [`bidi`]: o algoritmo bidirecional completo (UAX #9).
//! - [`linebreak`]: oportunidades de quebra de linha (UAX #14, sem
//!   dicionário), com os ajustes do CSS (`word-break`, `line-break`).
//! - [`grapheme`]: aglomerados de grafemas estendidos (UAX #29).
//! - [`script`]: divisão do texto em trechos de mesmo script.
//! - [`search`]: busca sem diferenciar maiúsculas e acentos.

pub mod bidi;
pub mod grapheme;
pub mod linebreak;
pub mod script;
pub mod search;
#[rustfmt::skip]
#[allow(clippy::all)]
mod tables;

pub use bidi::BidiClass;
pub use linebreak::LineBreak;

/// Consulta de uma tabela de três etapas (ou das faixas acima de 0x30000).
#[allow(clippy::too_many_arguments)]
#[inline]
pub(crate) fn lookup(
    cp: u32,
    top: &[u16],
    index: &[u16],
    data: &[u8],
    high: &[(u32, u32, u8)],
    def: u8,
    shift: u32,
    ishift: u32,
) -> u8 {
    if cp < 0x30000 {
        let t = top[(cp >> (shift + ishift)) as usize] as usize;
        let b = index[(t << ishift) + ((cp >> shift) as usize & ((1 << ishift) - 1))] as usize;
        return data[(b << shift) + (cp as usize & ((1 << shift) - 1))];
    }
    match high.binary_search_by(|r| {
        if r.1 < cp {
            std::cmp::Ordering::Less
        } else if r.0 > cp {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    }) {
        Ok(i) => high[i].2,
        Err(_) => def,
    }
}

/// Categoria geral (`General_Category`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum GeneralCategory {
    #[default]
    Cn,
    Lu,
    Ll,
    Lt,
    Lm,
    Lo,
    Mn,
    Mc,
    Me,
    Nd,
    Nl,
    No,
    Pc,
    Pd,
    Ps,
    Pe,
    Pi,
    Pf,
    Po,
    Sm,
    Sc,
    Sk,
    So,
    Zs,
    Zl,
    Zp,
    Cc,
    Cf,
    Cs,
    Co,
}

impl GeneralCategory {
    const ALL: [GeneralCategory; 30] = {
        use GeneralCategory::*;
        [
            Cn, Lu, Ll, Lt, Lm, Lo, Mn, Mc, Me, Nd, Nl, No, Pc, Pd, Ps, Pe, Pi, Pf, Po, Sm, Sc, Sk,
            So, Zs, Zl, Zp, Cc, Cf, Cs, Co,
        ]
    };

    /// Marca (Mn, Mc, Me)?
    pub fn is_mark(self) -> bool {
        matches!(self, Self::Mn | Self::Mc | Self::Me)
    }

    pub fn is_letter(self) -> bool {
        matches!(self, Self::Lu | Self::Ll | Self::Lt | Self::Lm | Self::Lo)
    }
}

/// Tipo de junção (`Joining_Type`), usado pela moldagem árabe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum JoiningType {
    /// Não junta.
    U,
    /// Causa junção (tatweel, ZWJ).
    C,
    /// Junta dos dois lados.
    D,
    /// Junta só à direita (com o anterior).
    R,
    /// Junta só à esquerda.
    L,
    /// Transparente (marcas).
    T,
}

/// Classe de quebra de grafema (`Grapheme_Cluster_Break`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Gcb {
    Other,
    CR,
    LF,
    Control,
    Extend,
    ZWJ,
    RegionalIndicator,
    Prepend,
    SpacingMark,
    L,
    V,
    T,
    LV,
    LVT,
}

/// `Indic_Conjunct_Break`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum InCB {
    None,
    Linker,
    Consonant,
    Extend,
}

/// Script Unicode (índice na tabela gerada; constantes com o código ISO
/// 15924 em maiúsculas: `Script::LATN`, `Script::ARAB`...).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Script(pub u8);

impl Script {
    /// Código ISO 15924 (`*b"Latn"`).
    pub fn code(self) -> [u8; 4] {
        tables::SCRIPT_CODES
            .get(self.0 as usize)
            .copied()
            .unwrap_or(*b"Zzzz")
    }

    /// `Common`, `Inherited` ou desconhecido: não decide o script de um trecho.
    pub fn is_neutral(self) -> bool {
        self.0 <= 2
    }

    /// Script de escrita da direita para a esquerda?
    pub fn is_rtl(self) -> bool {
        matches!(
            &self.code(),
            b"Arab" | b"Hebr" | b"Syrc" | b"Thaa" | b"Nkoo" | b"Samr" | b"Mand" | b"Adlm" | b"Rohg"
        )
    }

    /// Tags OpenType do script: a nova (`dev2`) e a antiga (`deva`), na
    /// ordem de preferência. Scripts neutros dão `DFLT`.
    pub fn ot_tags(self) -> [[u8; 4]; 2] {
        let c = self.code();
        let new = match &c {
            b"Deva" => Some(*b"dev2"),
            b"Beng" => Some(*b"bng2"),
            b"Guru" => Some(*b"gur2"),
            b"Gujr" => Some(*b"gjr2"),
            b"Orya" => Some(*b"ory2"),
            b"Taml" => Some(*b"tml2"),
            b"Telu" => Some(*b"tel2"),
            b"Knda" => Some(*b"knd2"),
            b"Mlym" => Some(*b"mlm2"),
            b"Mymr" => Some(*b"mym2"),
            _ => None,
        };
        let old = match &c {
            b"Zyyy" | b"Zinh" | b"Zzzz" => *b"DFLT",
            b"Hira" | b"Kana" | b"Hrkt" => *b"kana",
            b"Laoo" => *b"lao ",
            b"Yiii" => *b"yi  ",
            b"Nkoo" => *b"nko ",
            b"Vaii" => *b"vai ",
            _ => [
                c[0].to_ascii_lowercase(),
                c[1].to_ascii_lowercase(),
                c[2].to_ascii_lowercase(),
                c[3].to_ascii_lowercase(),
            ],
        };
        [new.unwrap_or(old), old]
    }
}

#[inline]
fn bidi_raw(cp: u32) -> u8 {
    if cp < 0x80 {
        return ASCII_BIDI[cp as usize];
    }
    tables::get_bidi(cp)
}

/// Classes bidi do ASCII (caminho rápido).
static ASCII_BIDI: [u8; 128] = {
    let mut t = [0u8; 128];
    let mut i = 0;
    while i < 128 {
        t[i] = tables::const_bidi(i as u32);
        i += 1;
    }
    t
};

/// Classe bidi.
#[inline]
pub fn bidi_class(c: char) -> BidiClass {
    BidiClass::from_u8(bidi_raw(c as u32))
}

/// Valor cru da tabela de quebra de linha: classe (6 bits) | largura do
/// leste asiático F/W/H (bit 6) | pictográfico estendido não atribuído (bit 7).
#[inline]
pub(crate) fn lb_raw(cp: u32) -> u8 {
    tables::get_lb(cp)
}

/// Classe de quebra de linha (sem as resoluções do LB1).
pub fn line_break(c: char) -> LineBreak {
    LineBreak::from_u8(lb_raw(c as u32) & 0x3F)
}

/// Largura do leste asiático é F, W ou H?
pub fn is_east_asian_wide(c: char) -> bool {
    lb_raw(c as u32) & 0x40 != 0
}

/// Quebra de grafema, `Indic_Conjunct_Break` e `Extended_Pictographic`.
#[inline]
pub fn grapheme_props(c: char) -> (Gcb, InCB, bool) {
    let v = tables::get_gcb(c as u32);
    let gcb = GCB_ALL[(v & 0xF) as usize % GCB_ALL.len()];
    let incb = [InCB::None, InCB::Linker, InCB::Consonant, InCB::Extend][((v >> 4) & 3) as usize];
    (gcb, incb, v & 0x40 != 0)
}

const GCB_ALL: [Gcb; 14] = {
    use Gcb::*;
    [
        Other,
        CR,
        LF,
        Control,
        Extend,
        ZWJ,
        RegionalIndicator,
        Prepend,
        SpacingMark,
        L,
        V,
        T,
        LV,
        LVT,
    ]
};

/// `Extended_Pictographic`.
pub fn is_extended_pictographic(c: char) -> bool {
    grapheme_props(c).2
}

/// Script do caractere.
#[inline]
pub fn script(c: char) -> Script {
    if c.is_ascii() {
        return if c.is_ascii_alphabetic() {
            Script::LATN
        } else {
            Script::ZYYY
        };
    }
    Script(tables::get_script(c as u32))
}

/// Categoria geral.
#[inline]
pub fn general_category(c: char) -> GeneralCategory {
    let v = tables::get_gc(c as u32) & 0x1F;
    GeneralCategory::ALL[v as usize % 30]
}

/// Tipo de junção árabe (já com os transparentes derivados das marcas).
pub fn joining_type(c: char) -> JoiningType {
    match tables::get_gc(c as u32) >> 5 {
        1 => JoiningType::C,
        2 => JoiningType::D,
        3 => JoiningType::R,
        4 => JoiningType::L,
        5 => JoiningType::T,
        _ => JoiningType::U,
    }
}

/// Classe combinante canônica (`ccc`).
#[inline]
pub fn combining_class(c: char) -> u8 {
    if (c as u32) < 0x300 {
        return 0;
    }
    tables::get_ccc(c as u32)
}

fn emoji_bits(c: char) -> u8 {
    if (c as u32) < 0x80 {
        // Só `#`, `*` e dígitos são `Emoji` (e componentes) no ASCII.
        return if matches!(c, '#' | '*' | '0'..='9') {
            0b1001
        } else {
            0
        };
    }
    tables::get_emoji(c as u32)
}

/// Propriedade `Emoji`.
pub fn is_emoji(c: char) -> bool {
    emoji_bits(c) & 1 != 0
}

/// `Emoji_Presentation`: desenhado como emoji por padrão.
pub fn is_emoji_presentation(c: char) -> bool {
    emoji_bits(c) & 2 != 0
}

/// `Emoji_Modifier` (tons de pele).
pub fn is_emoji_modifier(c: char) -> bool {
    emoji_bits(c) & 4 != 0
}

/// `Emoji_Component`.
pub fn is_emoji_component(c: char) -> bool {
    emoji_bits(c) & 8 != 0
}

/// `Default_Ignorable_Code_Point` (ZWJ, seletores de variação, marcas bidi...).
pub fn is_default_ignorable(c: char) -> bool {
    emoji_bits(c) & 16 != 0
}

fn mirror_entry(c: char) -> Option<u32> {
    let cp = c as u32;
    tables::MIRRORS
        .binary_search_by_key(&cp, |e| e.0)
        .ok()
        .map(|i| tables::MIRRORS[i].1)
}

/// Glifo espelhado (`Bidi_Mirroring_Glyph`), para texto em nível ímpar.
pub fn mirror(c: char) -> Option<char> {
    let v = mirror_entry(c)? & 0xFF_FFFF;
    (v != c as u32).then(|| char::from_u32(v)).flatten()
}

/// Colchete pareado (`Bidi_Paired_Bracket` e se ele abre).
pub fn bracket(c: char) -> Option<(char, bool)> {
    let v = mirror_entry(c)?;
    match v >> 24 {
        1 => Some((char::from_u32(v & 0xFF_FFFF)?, true)),
        2 => Some((char::from_u32(v & 0xFF_FFFF)?, false)),
        _ => None,
    }
}

const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = 588;
const S_COUNT: u32 = 11172;

/// Decomposição canônica de um nível: `(a, Some(b))` ou `(a, None)`
/// (singleton). Hangul incluído.
pub fn decompose(c: char) -> Option<(char, Option<char>)> {
    let cp = c as u32;
    if (S_BASE..S_BASE + S_COUNT).contains(&cp) {
        let s = cp - S_BASE;
        if s % T_COUNT != 0 {
            let lv = cp - s % T_COUNT;
            return Some((char::from_u32(lv)?, char::from_u32(T_BASE + s % T_COUNT)));
        }
        let l = L_BASE + s / N_COUNT;
        let v = V_BASE + (s % N_COUNT) / T_COUNT;
        return Some((char::from_u32(l)?, char::from_u32(v)));
    }
    if cp < 0xC0 {
        return None;
    }
    let i = tables::DECOMP.binary_search_by_key(&cp, |e| e.0).ok()?;
    let (_, a, b) = tables::DECOMP[i];
    Some((
        char::from_u32(a)?,
        (b != 0).then(|| char::from_u32(b)).flatten(),
    ))
}

/// Composição canônica primária de um par (Hangul incluído).
pub fn compose(a: char, b: char) -> Option<char> {
    let (a, b) = (a as u32, b as u32);
    if (L_BASE..L_BASE + 19).contains(&a) && (V_BASE..V_BASE + 21).contains(&b) {
        return char::from_u32(S_BASE + ((a - L_BASE) * 21 + (b - V_BASE)) * T_COUNT);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&a)
        && (a - S_BASE) % T_COUNT == 0
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)
    {
        return char::from_u32(a + b - T_BASE);
    }
    let i = tables::COMPOSE
        .binary_search_by_key(&(a, b), |e| (e.0, e.1))
        .ok()?;
    char::from_u32(tables::COMPOSE[i].2)
}

/// Categoria e posição do shaper índico (os valores do HarfBuzz; `(0, 14)`
/// = nenhuma).
pub fn indic_category(c: char) -> (u8, u8) {
    let cp = c as u32;
    match tables::INDIC.binary_search_by_key(&cp, |e| e.0) {
        Ok(i) => (tables::INDIC[i].1, tables::INDIC[i].2),
        Err(_) => (0, 14),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_properties() {
        assert_eq!(bidi_class('a'), BidiClass::L);
        assert_eq!(bidi_class('א'), BidiClass::R);
        assert_eq!(bidi_class('ب'), BidiClass::AL);
        assert_eq!(bidi_class('1'), BidiClass::EN);
        assert_eq!(bidi_class('\u{0660}'), BidiClass::AN);
        assert_eq!(bidi_class('\u{2067}'), BidiClass::RLI);
        assert_eq!(bidi_class('\u{E0001}'), BidiClass::BN);
        assert_eq!(mirror('('), Some(')'));
        assert_eq!(mirror('«'), Some('»'));
        assert_eq!(bracket('['), Some((']', true)));
        assert_eq!(bracket(')'), Some(('(', false)));
        assert_eq!(bracket('«'), None);
        assert_eq!(line_break('a'), LineBreak::AL);
        assert_eq!(line_break(' '), LineBreak::SP);
        assert_eq!(line_break('中'), LineBreak::ID);
        assert!(is_east_asian_wide('中'));
        assert_eq!(line_break('\u{E01}'), LineBreak::SA);
        assert_eq!(script('a'), Script::LATN);
        assert_eq!(script('ب'), Script::ARAB);
        assert_eq!(script('क'), Script::DEVA);
        assert_eq!(script('中'), Script::HANI);
        assert_eq!(script('\u{300}'), Script::ZINH);
        assert_eq!(script('\u{30000}'), Script::HANI);
        assert_eq!(Script::DEVA.ot_tags(), [*b"dev2", *b"deva"]);
        assert_eq!(Script::HIRA.ot_tags()[0], *b"kana");
        assert_eq!(general_category('\u{301}'), GeneralCategory::Mn);
        assert_eq!(joining_type('ب'), JoiningType::D);
        assert_eq!(joining_type('ا'), JoiningType::R);
        assert_eq!(joining_type('\u{64E}'), JoiningType::T);
        assert_eq!(combining_class('\u{301}'), 230);
        assert_eq!(combining_class('\u{94D}'), 9);
        assert!(is_emoji_presentation('😀'));
        assert!(is_emoji_modifier('\u{1F3FD}'));
        assert!(is_default_ignorable('\u{200D}'));
        assert!(is_extended_pictographic('❤'));
        assert_eq!(grapheme_props('\u{200D}').0, Gcb::ZWJ);
        assert_eq!(grapheme_props('क').1, InCB::Consonant);
        assert_eq!(grapheme_props('\u{94D}').1, InCB::Linker);
        assert_eq!(decompose('é'), Some(('e', Some('\u{301}'))));
        assert_eq!(compose('e', '\u{301}'), Some('é'));
        assert_eq!(compose('\u{1100}', '\u{1161}'), Some('가'));
        assert_eq!(decompose('각'), Some(('가', Some('\u{11A8}'))));
        assert_eq!(compose('가', '\u{11A8}'), Some('각'));
        assert_eq!(indic_category('क'), (1, 4));
        assert_eq!(indic_category('\u{93F}').0, 7);
        assert_eq!(indic_category('\u{93F}').1, 2);
    }
}
