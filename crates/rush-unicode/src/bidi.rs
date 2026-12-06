//! Algoritmo bidirecional do Unicode (UAX #9), completo: níveis explícitos
//! (embutimentos, substituições e isolamentos, pilha de 125 níveis),
//! sequências de execução isoladas, regras fracas (W1–W7), colchetes
//! pareados (N0), neutros (N1–N2), níveis implícitos (I1–I2) e, por linha,
//! L1 (espaços do fim) e L2 (reordenação visual).
//!
//! Trabalha sobre as classes de cada caractere (índices de caractere, não
//! de byte). Caracteres removidos pela regra X9 (embutimentos, PDF, BN)
//! recebem o nível do anterior, como fazem as implementações usuais.

use crate::{bidi_class, bracket};

/// Classe bidirecional (`Bidi_Class`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
#[allow(clippy::upper_case_acronyms)]
pub enum BidiClass {
    L,
    R,
    AL,
    EN,
    ES,
    ET,
    AN,
    CS,
    NSM,
    BN,
    B,
    S,
    WS,
    ON,
    LRE,
    LRO,
    RLE,
    RLO,
    PDF,
    LRI,
    RLI,
    FSI,
    PDI,
}

use BidiClass::*;

impl BidiClass {
    const ALL: [BidiClass; 23] = [
        L, R, AL, EN, ES, ET, AN, CS, NSM, BN, B, S, WS, ON, LRE, LRO, RLE, RLO, PDF, LRI, RLI,
        FSI, PDI,
    ];

    pub(crate) fn from_u8(v: u8) -> BidiClass {
        Self::ALL[v as usize % 23]
    }

    /// Nome curto (`"AL"`), como nos arquivos de teste do Unicode.
    pub fn from_name(s: &str) -> Option<BidiClass> {
        const NAMES: [&str; 23] = [
            "L", "R", "AL", "EN", "ES", "ET", "AN", "CS", "NSM", "BN", "B", "S", "WS", "ON", "LRE",
            "LRO", "RLE", "RLO", "PDF", "LRI", "RLI", "FSI", "PDI",
        ];
        NAMES.iter().position(|n| *n == s).map(|i| Self::ALL[i])
    }

    /// Removido pela regra X9.
    pub fn is_removed(self) -> bool {
        matches!(self, RLE | LRE | RLO | LRO | PDF | BN)
    }

    fn is_isolate_initiator(self) -> bool {
        matches!(self, LRI | RLI | FSI)
    }

    /// Neutro ou isolador (NI das regras N1/N2).
    fn is_ni(self) -> bool {
        matches!(self, B | S | WS | ON | LRI | RLI | FSI | PDI)
    }
}

/// Nível de embutimento (par = esquerda para a direita).
pub type Level = u8;

/// Profundidade máxima dos níveis explícitos.
pub const MAX_DEPTH: u8 = 125;

/// Classes bidi de um texto, uma por caractere.
pub fn classes(text: &str) -> Vec<BidiClass> {
    text.chars().map(bidi_class).collect()
}

/// O texto pode precisar de bidi? (Algum caractere R, AL, AN ou de controle
/// explícito.) Texto só latino responde rápido.
pub fn needs_bidi(text: &str) -> bool {
    text.chars().any(|c| {
        (c as u32) >= 0x590
            && matches!(
                bidi_class(c),
                R | AL | AN | LRE | LRO | RLE | RLO | PDF | LRI | RLI | FSI | PDI
            )
    })
}

/// Fim do isolamento que começa em `i` (o PDI correspondente, BD9), ou o
/// fim do parágrafo (`cls.len()` ou o separador B).
fn matching_pdi(cls: &[BidiClass], i: usize) -> usize {
    let mut depth = 1usize;
    for (k, &c) in cls.iter().enumerate().skip(i + 1) {
        match c {
            LRI | RLI | FSI => depth += 1,
            PDI => {
                depth -= 1;
                if depth == 0 {
                    return k;
                }
            }
            B => return k,
            _ => {}
        }
    }
    cls.len()
}

/// Regras P2–P3: nível pelo primeiro forte (pulando isolamentos), entre
/// `from` e `to`.
fn first_strong_level(cls: &[BidiClass], from: usize, to: usize) -> Option<Level> {
    let mut i = from;
    while i < to {
        match cls[i] {
            L => return Some(0),
            R | AL => return Some(1),
            LRI | RLI | FSI => {
                i = matching_pdi(cls, i);
            }
            B => return None,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Nível do parágrafo pelas regras P2–P3 (0 sem caractere forte).
pub fn paragraph_level(cls: &[BidiClass]) -> Level {
    first_strong_level(cls, 0, cls.len()).unwrap_or(0)
}

/// Resultado de um parágrafo.
#[derive(Clone, Debug)]
pub struct Paragraph {
    /// Nível do parágrafo.
    pub level: Level,
    /// Nível de cada caractere (antes da regra L1, que é por linha).
    pub levels: Vec<Level>,
}

#[derive(Clone, Copy)]
struct Status {
    level: Level,
    /// `Some(L)`/`Some(R)` com substituição.
    over: Option<BidiClass>,
    isolate: bool,
}

/// Resolve os níveis de um parágrafo. `base`: nível dado (`direction` do
/// CSS) ou `None` para as regras P2–P3 (`unicode-bidi: plaintext`, `dir=auto`).
pub fn resolve(chars: &[char], cls: &[BidiClass], base: Option<Level>) -> Paragraph {
    let n = cls.len();
    let para = base.unwrap_or_else(|| paragraph_level(cls));
    let mut levels = vec![para; n];
    let mut types: Vec<BidiClass> = cls.to_vec();
    if n == 0 {
        return Paragraph {
            level: para,
            levels,
        };
    }

    // X1–X8: níveis explícitos.
    let mut stack: Vec<Status> = Vec::with_capacity(MAX_DEPTH as usize + 2);
    stack.push(Status {
        level: para,
        over: None,
        isolate: false,
    });
    let (mut over_iso, mut over_emb, mut valid_iso) = (0usize, 0usize, 0usize);
    for i in 0..n {
        let top = *stack.last().unwrap();
        match cls[i] {
            RLE | LRE | RLO | LRO => {
                let rtl = matches!(cls[i], RLE | RLO);
                let new = if rtl {
                    (top.level + 1) | 1
                } else {
                    (top.level + 2) & !1
                };
                levels[i] = top.level;
                if new <= MAX_DEPTH && over_iso == 0 && over_emb == 0 {
                    stack.push(Status {
                        level: new,
                        over: match cls[i] {
                            RLO => Some(R),
                            LRO => Some(L),
                            _ => None,
                        },
                        isolate: false,
                    });
                } else if over_iso == 0 {
                    over_emb += 1;
                }
            }
            RLI | LRI | FSI => {
                levels[i] = top.level;
                if let Some(o) = top.over {
                    types[i] = o;
                }
                let rtl = match cls[i] {
                    RLI => true,
                    LRI => false,
                    _ => first_strong_level(cls, i + 1, matching_pdi(cls, i)) == Some(1),
                };
                let new = if rtl {
                    (top.level + 1) | 1
                } else {
                    (top.level + 2) & !1
                };
                if new <= MAX_DEPTH && over_iso == 0 && over_emb == 0 {
                    valid_iso += 1;
                    stack.push(Status {
                        level: new,
                        over: None,
                        isolate: true,
                    });
                } else {
                    over_iso += 1;
                }
            }
            PDI => {
                if over_iso > 0 {
                    over_iso -= 1;
                } else if valid_iso > 0 {
                    over_emb = 0;
                    while stack.last().is_some_and(|s| !s.isolate) {
                        stack.pop();
                    }
                    stack.pop();
                    valid_iso -= 1;
                }
                let top = *stack.last().unwrap();
                levels[i] = top.level;
                if let Some(o) = top.over {
                    types[i] = o;
                }
            }
            PDF => {
                levels[i] = top.level;
                if over_iso > 0 {
                } else if over_emb > 0 {
                    over_emb -= 1;
                } else if !top.isolate && stack.len() >= 2 {
                    stack.pop();
                }
            }
            B => {
                // X8: o separador fecha tudo e fica no nível do parágrafo.
                levels[i] = para;
                stack.truncate(1);
                over_iso = 0;
                over_emb = 0;
                valid_iso = 0;
            }
            BN => levels[i] = top.level,
            _ => {
                levels[i] = top.level;
                if let Some(o) = top.over {
                    types[i] = o;
                }
            }
        }
    }

    // X9: os removidos ficam de fora. X10: sequências de execução isoladas.
    let kept: Vec<usize> = (0..n).filter(|&i| !cls[i].is_removed()).collect();
    if kept.is_empty() {
        return Paragraph {
            level: para,
            levels,
        };
    }
    // Execuções de nível (só caracteres mantidos).
    let mut runs: Vec<(usize, usize)> = Vec::new(); // faixas em `kept`
    let mut s = 0;
    for k in 1..=kept.len() {
        if k == kept.len() || levels[kept[k]] != levels[kept[s]] {
            runs.push((s, k));
            s = k;
        }
    }
    // Liga as execuções: uma que termina num iniciador com PDI correspondente
    // continua na execução que começa nesse PDI.
    let mut pdi_of: Vec<usize> = vec![usize::MAX; n];
    let mut matched = vec![false; n];
    for i in 0..n {
        if cls[i].is_isolate_initiator() {
            let m = matching_pdi(cls, i);
            if m < n && cls[m] == PDI {
                pdi_of[i] = m;
                matched[m] = true;
            }
        }
    }
    let run_start_at: std::collections::HashMap<usize, usize> = runs
        .iter()
        .enumerate()
        .map(|(ri, r)| (kept[r.0], ri))
        .collect();
    let mut used = vec![false; runs.len()];
    let mut sequences: Vec<Vec<usize>> = Vec::new();
    for ri in 0..runs.len() {
        if used[ri] {
            continue;
        }
        // Uma execução que começa num PDI casado pertence à sequência do
        // seu iniciador (já tratada).
        let first = kept[runs[ri].0];
        if cls[first] == PDI && matched[first] {
            continue;
        }
        let mut seq = Vec::new();
        let mut cur = ri;
        loop {
            used[cur] = true;
            seq.extend(runs[cur].0..runs[cur].1);
            let last = kept[runs[cur].1 - 1];
            let m = pdi_of[last];
            if !cls[last].is_isolate_initiator() || m == usize::MAX {
                break;
            }
            match run_start_at.get(&m) {
                Some(&nr) if !used[nr] => cur = nr,
                _ => break,
            }
        }
        sequences.push(seq.into_iter().map(|k| kept[k]).collect());
    }

    // sos/eos usam os níveis explícitos, antes das regras I1–I2.
    let explicit = levels.clone();
    for seq in &sequences {
        resolve_sequence(seq, chars, cls, &explicit, &mut types, &mut levels, para);
    }

    // Removidos: nível do anterior (ou do parágrafo).
    let mut prev = para;
    for i in 0..n {
        if cls[i].is_removed() {
            levels[i] = prev;
        } else {
            prev = levels[i];
        }
    }
    Paragraph {
        level: para,
        levels,
    }
}

fn strong_dir(t: BidiClass) -> Option<BidiClass> {
    match t {
        L => Some(L),
        R | AL | EN | AN => Some(R),
        _ => None,
    }
}

/// Regras W, N e I de uma sequência de execução isolada (`seq`: índices de
/// caractere em ordem).
#[allow(clippy::too_many_arguments)]
fn resolve_sequence(
    seq: &[usize],
    chars: &[char],
    cls: &[BidiClass],
    explicit: &[Level],
    types: &mut [BidiClass],
    levels: &mut [Level],
    para: Level,
) {
    let n = cls.len();
    let level = explicit[seq[0]];
    let first = seq[0];
    let last = *seq.last().unwrap();
    // sos/eos (X10).
    let before = (0..first)
        .rev()
        .find(|&j| !cls[j].is_removed())
        .map_or(para, |j| explicit[j]);
    let after = if cls[last].is_isolate_initiator() {
        para
    } else {
        (last + 1..n)
            .find(|&j| !cls[j].is_removed())
            .map_or(para, |j| explicit[j])
    };
    let dir = |l: Level| if l % 2 == 1 { R } else { L };
    let sos = dir(level.max(before));
    let eos = dir(level.max(after));
    let m = seq.len();
    let mut t: Vec<BidiClass> = seq.iter().map(|&i| types[i]).collect();

    // W1: NSM.
    for k in 0..m {
        if t[k] == NSM {
            t[k] = if k == 0 {
                sos
            } else if matches!(t[k - 1], LRI | RLI | FSI | PDI) {
                ON
            } else {
                t[k - 1]
            };
        }
    }
    // W2: EN depois de AL vira AN. W3: AL → R.
    let mut last_strong = sos;
    for x in t.iter_mut() {
        match *x {
            L | R | AL => last_strong = *x,
            EN if last_strong == AL => *x = AN,
            _ => {}
        }
    }
    for x in t.iter_mut() {
        if *x == AL {
            *x = R;
        }
    }
    // W4: separador único entre números.
    for k in 1..m.saturating_sub(1) {
        match (t[k - 1], t[k], t[k + 1]) {
            (EN, ES | CS, EN) => t[k] = EN,
            (AN, CS, AN) => t[k] = AN,
            _ => {}
        }
    }
    // W5: ETs encostados em EN.
    let mut k = 0;
    while k < m {
        if t[k] == ET {
            let s = k;
            while k < m && t[k] == ET {
                k += 1;
            }
            let touches = (s > 0 && t[s - 1] == EN) || (k < m && t[k] == EN);
            if touches {
                for x in &mut t[s..k] {
                    *x = EN;
                }
            }
        } else {
            k += 1;
        }
    }
    // W6: separadores restantes → ON.
    for x in t.iter_mut() {
        if matches!(*x, ES | ET | CS) {
            *x = ON;
        }
    }
    // W7: EN depois de L (ou sos L) → L.
    let mut last_strong = sos;
    for x in t.iter_mut() {
        match *x {
            L | R => last_strong = *x,
            EN if last_strong == L => *x = L,
            _ => {}
        }
    }

    // N0: colchetes pareados (BD16).
    let e = dir(level);
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    let mut openers: Vec<(char, usize)> = Vec::new();
    for k in 0..m {
        if t[k] != ON {
            continue;
        }
        let Some(&c) = chars.get(seq[k]) else {
            continue;
        };
        let Some((pair, open)) = bracket(c) else {
            continue;
        };
        if open {
            if openers.len() == 63 {
                break;
            }
            openers.push((canon(pair), k));
        } else {
            let me = canon(c);
            if let Some(pos) = openers.iter().rposition(|o| o.0 == me) {
                pairs.push((openers[pos].1, k));
                openers.truncate(pos);
            }
        }
    }
    pairs.sort_unstable();
    for &(o, c) in &pairs {
        let mut found_e = false;
        let mut found_opp = false;
        for x in &t[o + 1..c] {
            if let Some(d) = strong_dir(*x) {
                if d == e {
                    found_e = true;
                    break;
                }
                found_opp = true;
            }
        }
        let new = if found_e {
            Some(e)
        } else if found_opp {
            let ctx = t[..o]
                .iter()
                .rev()
                .find_map(|x| strong_dir(*x))
                .unwrap_or(sos);
            Some(if ctx != e { ctx } else { e })
        } else {
            None
        };
        if let Some(d) = new {
            t[o] = d;
            t[c] = d;
            // NSMs originais logo depois de cada colchete seguem o colchete.
            for b in [o, c] {
                let mut j = b + 1;
                while j < m && cls[seq[j]] == NSM {
                    t[j] = d;
                    j += 1;
                }
            }
        }
    }

    // N1/N2: neutros.
    let mut k = 0;
    while k < m {
        if !t[k].is_ni() {
            k += 1;
            continue;
        }
        let s = k;
        while k < m && t[k].is_ni() {
            k += 1;
        }
        let prev = if s == 0 {
            sos
        } else {
            strong_dir(t[s - 1]).unwrap_or(e)
        };
        let next = if k == m {
            eos
        } else {
            strong_dir(t[k]).unwrap_or(e)
        };
        let d = if prev == next { prev } else { e };
        for x in &mut t[s..k] {
            *x = d;
        }
    }

    // I1/I2.
    for k in 0..m {
        let i = seq[k];
        let lv = levels[i];
        levels[i] = if lv % 2 == 0 {
            match t[k] {
                R => lv + 1,
                AN | EN => lv + 2,
                _ => lv,
            }
        } else {
            match t[k] {
                L | EN | AN => lv + 1,
                _ => lv,
            }
        };
        types[i] = t[k];
    }
}

/// Colchetes canonicamente equivalentes (U+2329/U+232A = U+3008/U+3009).
fn canon(c: char) -> char {
    match c {
        '\u{2329}' => '\u{3008}',
        '\u{232A}' => '\u{3009}',
        c => c,
    }
}

/// Níveis de uma linha (`range` em índices de caractere) com a regra L1:
/// separadores de segmento e de parágrafo, e espaços/isoladores antes deles
/// ou no fim da linha, voltam ao nível do parágrafo.
pub fn line_levels(cls: &[BidiClass], p: &Paragraph, range: std::ops::Range<usize>) -> Vec<Level> {
    let mut out: Vec<Level> = p.levels[range.clone()].to_vec();
    let base = range.start;
    let mut trailing = true;
    for k in (0..out.len()).rev() {
        let c = cls[base + k];
        match c {
            S | B => {
                out[k] = p.level;
                trailing = true;
            }
            WS | LRI | RLI | FSI | PDI if trailing => out[k] = p.level,
            _ if c.is_removed() && trailing => out[k] = p.level,
            _ => trailing = false,
        }
    }
    out
}

/// Regra L2: ordem visual (índices lógicos, da esquerda para a direita).
pub fn reorder(levels: &[Level]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let Some(&max) = levels.iter().max() else {
        return order;
    };
    let min_odd = levels.iter().copied().filter(|l| l % 2 == 1).min();
    let Some(min_odd) = min_odd else {
        return order;
    };
    let mut lv = max;
    while lv >= min_odd {
        let mut k = 0;
        while k < order.len() {
            if levels[order[k]] >= lv {
                let s = k;
                while k < order.len() && levels[order[k]] >= lv {
                    k += 1;
                }
                order[s..k].reverse();
            } else {
                k += 1;
            }
        }
        if lv == 0 {
            break;
        }
        lv -= 1;
    }
    order
}

/// Trechos de mesmo nível em ordem visual: `(início, fim, nível)` em
/// índices lógicos, da esquerda para a direita.
pub fn visual_runs(levels: &[Level]) -> Vec<(usize, usize, Level)> {
    let mut runs: Vec<(usize, usize, Level)> = Vec::new();
    let mut s = 0;
    for k in 1..=levels.len() {
        if k == levels.len() || levels[k] != levels[s] {
            runs.push((s, k, levels[s]));
            s = k;
        }
    }
    if runs.is_empty() {
        return runs;
    }
    let lv: Vec<Level> = runs.iter().map(|r| r.2).collect();
    reorder(&lv).into_iter().map(|i| runs[i]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lv(s: &str, base: Option<Level>) -> Vec<Level> {
        let chars: Vec<char> = s.chars().collect();
        let cls = classes(s);
        let p = resolve(&chars, &cls, base);
        line_levels(&cls, &p, 0..chars.len())
    }

    #[test]
    fn simple_mixed() {
        // "abc אבג def" num parágrafo LTR.
        assert_eq!(lv("ab אב cd", Some(0)), [0, 0, 0, 1, 1, 0, 0, 0]);
        // Parágrafo RTL com número: EN em RTL sobe para 2.
        assert_eq!(lv("אב 12", Some(1)), [1, 1, 1, 2, 2]);
        // Árabe com número: AN.
        assert_eq!(lv("ب ١٢", None), [1, 1, 2, 2]);
        // Espaço no fim volta ao nível do parágrafo (L1).
        assert_eq!(lv("אב ", Some(0)), [1, 1, 0]);
    }

    #[test]
    fn brackets_pair() {
        // BidiCharacterTest: "a(b)אג" → colchetes seguem a direção de dentro.
        assert_eq!(lv("א(ב)a", Some(1)), [1, 1, 1, 1, 2]);
        assert_eq!(lv("a(ב)", Some(0)), [0, 0, 1, 0]);
    }

    #[test]
    fn isolates_and_reorder() {
        let s = "a\u{2067}בג\u{2069}d";
        assert_eq!(lv(s, Some(0)), [0, 0, 1, 1, 0, 0]);
        let order = reorder(&lv("ab אבג cd", Some(0)));
        assert_eq!(order, [0, 1, 2, 5, 4, 3, 6, 7, 8]);
        assert!(!needs_bidi("Olá, mundo!"));
        assert!(needs_bidi("Olá שלום"));
    }
}
