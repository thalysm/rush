//! Oportunidades de quebra de linha (UAX #14, regras LB1–LB31 da versão
//! dos dados, sem dicionário), com os ajustes do CSS Text 3:
//! `line-break` (`strict`/`normal`/`loose`/`anywhere`) e `word-break`
//! (`break-all`, `keep-all`).
//!
//! Sem dicionário, os scripts sem espaço entre palavras (tailandês, laosiano,
//! khmer, birmanês: classe SA) não quebram dentro das palavras (LB1 os trata
//! como letras), salvo com `word-break: break-all`.

use crate::{general_category, lb_raw, GeneralCategory};

/// Classe de quebra de linha (`Line_Break`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
#[allow(clippy::upper_case_acronyms)]
pub enum LineBreak {
    XX,
    BK,
    CR,
    LF,
    CM,
    NL,
    SG,
    WJ,
    ZW,
    GL,
    SP,
    ZWJ,
    B2,
    BA,
    BB,
    HY,
    CB,
    CL,
    CP,
    EX,
    IN,
    NS,
    OP,
    QU,
    IS,
    NU,
    PO,
    PR,
    SY,
    AI,
    AK,
    AL,
    AP,
    AS,
    CJ,
    EB,
    EM,
    H2,
    H3,
    HL,
    ID,
    JL,
    JV,
    JT,
    RI,
    SA,
    VF,
    VI,
    HH,
}

use LineBreak::*;

impl LineBreak {
    const ALL: [LineBreak; 49] = [
        XX, BK, CR, LF, CM, NL, SG, WJ, ZW, GL, SP, ZWJ, B2, BA, BB, HY, CB, CL, CP, EX, IN, NS,
        OP, QU, IS, NU, PO, PR, SY, AI, AK, AL, AP, AS, CJ, EB, EM, H2, H3, HL, ID, JL, JV, JT, RI,
        SA, VF, VI, HH,
    ];

    pub(crate) fn from_u8(v: u8) -> LineBreak {
        Self::ALL.get(v as usize).copied().unwrap_or(XX)
    }
}

/// Tipo de oportunidade entre dois caracteres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum Break {
    /// Não quebra.
    #[default]
    None = 0,
    /// Pode quebrar.
    Allowed = 1,
    /// Quebra obrigatória (fim de linha forçado).
    Mandatory = 2,
}

/// `line-break` do CSS.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Strictness {
    #[default]
    Normal,
    Strict,
    Loose,
    /// Quebra entre quaisquer grafemas (`line-break: anywhere`): tratado por
    /// quem chama; aqui é como `Loose`.
    Anywhere,
}

/// `word-break` do CSS.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WordBreak {
    #[default]
    Normal,
    BreakAll,
    KeepAll,
}

/// Ajustes do CSS sobre o UAX #14. O padrão é o algoritmo do Unicode como
/// nos testes de conformidade (LB1 com CJ → NS).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Options {
    pub strictness: Strictness,
    pub word_break: WordBreak,
    /// `true` = comportamento do CSS (CJ → ID fora de `strict`); `false` =
    /// o padrão do Unicode (CJ → NS).
    pub css: bool,
}

/// Unidade depois do LB9: um caractere-base com as marcas que se juntam a ele.
#[derive(Clone, Copy)]
struct Unit {
    cls: LineBreak,
    /// Primeiro caractere (índice).
    start: usize,
    /// Caractere-base.
    ch: char,
    /// Termina num ZWJ (LB8a).
    zwj: bool,
    ea: bool,
    /// Pictográfico estendido não atribuído (LB30b).
    pict_cn: bool,
}

/// Classe da tabela com o LB1 e os ajustes.
fn resolve_class(c: char, o: &Options) -> (LineBreak, bool, bool) {
    let raw = if (c as u32) < 0x80 {
        ASCII_LB[c as usize]
    } else {
        lb_raw(c as u32)
    };
    let mut cls = LineBreak::from_u8(raw & 0x3F);
    cls = match cls {
        AI | SG | XX => AL,
        SA => {
            if matches!(
                general_category(c),
                GeneralCategory::Mn | GeneralCategory::Mc
            ) {
                CM
            } else {
                AL
            }
        }
        CJ => {
            if o.css && o.strictness != Strictness::Strict {
                ID
            } else {
                NS
            }
        }
        x => x,
    };
    if o.css {
        if matches!(o.strictness, Strictness::Loose | Strictness::Anywhere)
            && cls == NS
            && matches!(
                c as u32,
                0x3005 | 0x303B | 0x309D | 0x309E | 0x30FB..=0x30FE
            )
        {
            cls = ID;
        }
        match o.word_break {
            WordBreak::BreakAll if matches!(cls, AL | HL | NU | AK | AS) => cls = ID,
            WordBreak::BreakAll if raw & 0x3F == SA as u8 && cls == AL => cls = ID,
            WordBreak::KeepAll if matches!(cls, ID | H2 | H3 | JL | JV | JT) => cls = AL,
            _ => {}
        }
    }
    (cls, raw & 0x40 != 0, raw & 0x80 != 0)
}

static ASCII_LB: [u8; 128] = {
    let mut t = [0u8; 128];
    let mut i = 0;
    while i < 128 {
        t[i] = crate::tables::const_lb(i as u32);
        i += 1;
    }
    t
};

fn is_pi(c: char) -> bool {
    general_category(c) == GeneralCategory::Pi
}

fn is_pf(c: char) -> bool {
    general_category(c) == GeneralCategory::Pf
}

/// Oportunidades de quebra de `chars`: o elemento `i` diz se dá para quebrar
/// antes do caractere `i` (o `0` nunca; o último elemento, `chars.len()`,
/// é o fim do texto: obrigatória).
pub fn breaks(chars: &[char], o: &Options) -> Vec<Break> {
    let n = chars.len();
    let mut out = vec![Break::None; n + 1];
    if n == 0 {
        return out;
    }
    out[n] = Break::Mandatory;
    // LB9/LB10: junta marcas e ZWJ ao caractere-base.
    let mut units: Vec<Unit> = Vec::with_capacity(n);
    for (i, &c) in chars.iter().enumerate() {
        let (cls, ea, pict_cn) = resolve_class(c, o);
        if matches!(cls, CM | ZWJ) {
            if let Some(u) = units.last_mut() {
                if !matches!(u.cls, BK | CR | LF | NL | SP | ZW) {
                    u.zwj = cls == ZWJ;
                    continue;
                }
            }
            units.push(Unit {
                cls: AL,
                start: i,
                ch: c,
                zwj: cls == ZWJ,
                ea,
                pict_cn,
            });
            continue;
        }
        units.push(Unit {
            cls,
            start: i,
            ch: c,
            zwj: false,
            ea,
            pict_cn,
        });
    }
    let m = units.len();
    let cls = |k: usize| units[k].cls;
    for k in 1..m {
        let b = decide(&units, k, &cls);
        out[units[k].start] = b;
    }
    // Quebra obrigatória no fim se o último é BK/CR/LF/NL já vale (LB3).
    let _ = m;
    out
}

/// Classe da unidade não-espaço que precede `k` (pulando SP), e o índice.
fn before_spaces(units: &[Unit], k: usize) -> Option<usize> {
    let mut j = k;
    while j > 0 {
        j -= 1;
        if units[j].cls != SP {
            return Some(j);
        }
    }
    None
}

fn decide(units: &[Unit], k: usize, cls: &dyn Fn(usize) -> LineBreak) -> Break {
    let p = cls(k - 1);
    let c = cls(k);
    let pu = &units[k - 1];
    let cu = &units[k];
    let next = units.get(k + 1).map(|u| u.cls);
    let pp = if k >= 2 { Some(cls(k - 2)) } else { None };
    let no = Break::None;
    let yes = Break::Allowed;
    // LB4, LB5
    if p == BK {
        return Break::Mandatory;
    }
    if p == CR && c == LF {
        return no;
    }
    if matches!(p, CR | LF | NL) {
        return Break::Mandatory;
    }
    // LB6, LB7
    if matches!(c, BK | CR | LF | NL | SP | ZW) {
        return no;
    }
    // LB8: ZW SP* ÷
    let b = before_spaces(units, k);
    if b.is_some_and(|j| units[j].cls == ZW) {
        return yes;
    }
    // LB8a
    if pu.zwj {
        return no;
    }
    // LB11
    if c == WJ || p == WJ {
        return no;
    }
    // LB12, LB12a
    if p == GL {
        return no;
    }
    if c == GL && !matches!(p, SP | BA | HY | HH) {
        return no;
    }
    // LB13
    if matches!(c, CL | CP | EX | SY) {
        return no;
    }
    let bc = b.map(|j| units[j].cls);
    // LB14
    if bc == Some(OP) {
        return no;
    }
    // LB15a: (sot|BK|CR|LF|NL|OP|QU|GL|SP|ZW) [QU & Pi] SP* ×
    if let Some(j) = b {
        if units[j].cls == QU && is_pi(units[j].ch) {
            let ctx_ok =
                j == 0 || matches!(units[j - 1].cls, BK | CR | LF | NL | OP | QU | GL | SP | ZW);
            if ctx_ok {
                return no;
            }
        }
    }
    // LB15b: × [QU & Pf] (SP|GL|WJ|CL|QU|CP|EX|IS|SY|BK|CR|LF|NL|ZW|eot)
    if c == QU
        && is_pf(cu.ch)
        && next.map_or(true, |n| {
            matches!(
                n,
                SP | GL | WJ | CL | QU | CP | EX | IS | SY | BK | CR | LF | NL | ZW
            )
        })
    {
        return no;
    }
    // LB15c, LB15d
    if p == SP && c == IS && next == Some(NU) {
        return yes;
    }
    if c == IS {
        return no;
    }
    // LB16, LB17
    if matches!(bc, Some(CL | CP)) && c == NS {
        return no;
    }
    if bc == Some(B2) && c == B2 {
        return no;
    }
    // LB18
    if p == SP {
        return yes;
    }
    // LB19
    if c == QU && !is_pi(cu.ch) {
        return no;
    }
    if p == QU && !is_pf(pu.ch) {
        return no;
    }
    // LB19a
    if c == QU {
        if !pu.ea {
            return no;
        }
        if units.get(k + 1).map_or(true, |u| !u.ea) {
            return no;
        }
    }
    if p == QU {
        if !cu.ea {
            return no;
        }
        if k < 2 || !units[k - 2].ea {
            return no;
        }
    }
    // LB20
    if c == CB || p == CB {
        return yes;
    }
    // LB20a
    if matches!(p, HY | HH)
        && matches!(c, AL | HL)
        && (k < 2 || matches!(pp, Some(BK | CR | LF | NL | SP | ZW | CB | GL)))
    {
        return no;
    }
    // LB21
    if matches!(c, BA | HY | NS | HH) || p == BB {
        return no;
    }
    // LB21a
    if pp == Some(HL) && matches!(p, HY | HH) && c != HL {
        return no;
    }
    // LB21b
    if p == SY && c == HL {
        return no;
    }
    // LB22
    if c == IN {
        return no;
    }
    // LB23, LB23a
    if (matches!(p, AL | HL) && c == NU) || (p == NU && matches!(c, AL | HL)) {
        return no;
    }
    if (p == PR && matches!(c, ID | EB | EM)) || (matches!(p, ID | EB | EM) && c == PO) {
        return no;
    }
    // LB24
    if (matches!(p, PR | PO) && matches!(c, AL | HL))
        || (matches!(p, AL | HL) && matches!(c, PR | PO))
    {
        return no;
    }
    // LB25
    if matches!(p, PR | PO) && (c == NU || (matches!(c, OP | HY) && next == Some(NU))) {
        return no;
    }
    if matches!(p, OP | HY | IS) && c == NU {
        return no;
    }
    if p == NU && matches!(c, NU | SY | IS) {
        return no;
    }
    if matches!(c, NU | SY | IS | CL | CP) && num_seq_ends_at(units, k - 1) {
        return no;
    }
    if matches!(c, PO | PR) {
        let q = if matches!(p, CL | CP) {
            k.checked_sub(2)
        } else {
            Some(k - 1)
        };
        if q.is_some_and(|q| num_seq_ends_at(units, q)) {
            return no;
        }
    }
    // LB26, LB27
    if p == JL && matches!(c, JL | JV | H2 | H3) {
        return no;
    }
    if matches!(p, JV | H2) && matches!(c, JV | JT) {
        return no;
    }
    if matches!(p, JT | H3) && c == JT {
        return no;
    }
    if matches!(p, JL | JV | JT | H2 | H3) && c == PO {
        return no;
    }
    if p == PR && matches!(c, JL | JV | JT | H2 | H3) {
        return no;
    }
    // LB28
    if matches!(p, AL | HL) && matches!(c, AL | HL) {
        return no;
    }
    // LB28a
    let ak = |u: &Unit| matches!(u.cls, AK | AS) || u.ch == '\u{25CC}';
    let ak_dc = |u: &Unit| u.cls == AK || u.ch == '\u{25CC}';
    if p == AP && ak(cu) {
        return no;
    }
    if ak(pu) && matches!(c, VF | VI) {
        return no;
    }
    if k >= 2 && ak(&units[k - 2]) && p == VI && ak_dc(cu) {
        return no;
    }
    if ak(pu) && ak(cu) && next == Some(VF) {
        return no;
    }
    // LB29
    if p == IS && matches!(c, AL | HL) {
        return no;
    }
    // LB30
    if matches!(p, AL | HL | NU) && c == OP && !cu.ea {
        return no;
    }
    if p == CP && !pu.ea && matches!(c, AL | HL | NU) {
        return no;
    }
    // LB30a
    if p == RI && c == RI {
        let mut count = 0;
        let mut j = k;
        while j > 0 && units[j - 1].cls == RI {
            count += 1;
            j -= 1;
        }
        if count % 2 == 1 {
            return no;
        }
    }
    // LB30b
    if c == EM && (p == EB || pu.pict_cn) {
        return no;
    }
    yes
}

/// `NU (NU | SY | IS)*` termina na unidade `q`?
fn num_seq_ends_at(units: &[Unit], q: usize) -> bool {
    let mut j = q as isize;
    while j >= 0 {
        match units[j as usize].cls {
            NU => return true,
            SY | IS => j -= 1,
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opps(s: &str) -> Vec<usize> {
        let chars: Vec<char> = s.chars().collect();
        breaks(&chars, &Options::default())
            .iter()
            .enumerate()
            .filter(|(_, b)| **b != Break::None)
            .map(|(i, _)| i)
            .collect()
    }

    #[test]
    fn words_and_cjk() {
        assert_eq!(opps("\u{7279}\u{B7}\u{9A6C}"), [1, 2, 3]);
        assert_eq!(opps("ab cd"), [3, 5]);
        assert_eq!(opps("中文字"), [1, 2, 3]);
        assert_eq!(opps("a-b"), [2, 3]);
        assert_eq!(opps("(12.5%)"), [7]);
        // Tailandês sem dicionário: sem quebra dentro da palavra.
        assert_eq!(opps("สวัสดี"), [6]);
        let chars: Vec<char> = "สวัสดี".chars().collect();
        let o = Options {
            word_break: WordBreak::BreakAll,
            css: true,
            ..Options::default()
        };
        assert!(
            breaks(&chars, &o)
                .iter()
                .filter(|b| **b != Break::None)
                .count()
                > 2
        );
    }
}
