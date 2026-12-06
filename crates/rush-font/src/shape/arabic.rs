//! Shaper árabe (também siríaco, N'Ko, mandaico...): cada letra recebe a
//! forma de junção (`isol`, `fina`, `fin2`, `fin3`, `medi`, `med2`, `init`)
//! pela máquina de estados do HarfBuzz sobre os tipos de junção do Unicode;
//! depois vêm `rlig`, `calt` e `mset`, cada um no seu estágio.

use super::{Buf, Builder, Pause, Plan, F_GLOBAL, F_MANUAL_ZWJ};
use rush_unicode::JoiningType;

/// Recursos de forma, na ordem das ações.
pub(super) const FEATURES: [[u8; 4]; 7] = [
    *b"isol", *b"fina", *b"fin2", *b"fin3", *b"medi", *b"med2", *b"init",
];

const ISOL: u8 = 0;
const FINA: u8 = 1;
const FIN2: u8 = 2;
const FIN3: u8 = 3;
const MEDI: u8 = 4;
const MED2: u8 = 5;
const INIT: u8 = 6;
const NONE: u8 = 7;

pub(super) fn collect_features(b: &mut Builder) {
    b.add(b"stch", F_GLOBAL, 1);
    b.pause(Pause::None);
    b.add(b"ccmp", F_GLOBAL | F_MANUAL_ZWJ, 1);
    b.add(b"locl", F_GLOBAL | F_MANUAL_ZWJ, 1);
    b.pause(Pause::None);
    for f in &FEATURES {
        b.add(f, 0, 1);
        b.pause(Pause::None);
    }
    b.add(b"rlig", F_GLOBAL | F_MANUAL_ZWJ, 1);
    b.pause(Pause::None);
    b.add(b"calt", F_GLOBAL | F_MANUAL_ZWJ, 1);
    b.add(b"rclt", F_GLOBAL | F_MANUAL_ZWJ, 1);
    b.add(b"liga", F_GLOBAL | F_MANUAL_ZWJ, 1);
    b.add(b"clig", F_GLOBAL | F_MANUAL_ZWJ, 1);
    b.pause(Pause::None);
    b.add(b"mset", F_GLOBAL | F_MANUAL_ZWJ, 1);
}

/// (ação no anterior, ação no atual, próximo estado), por estado e coluna
/// (U, L, R, D, ALAPH, DALATH/RISH).
const STATES: [[(u8, u8, u8); 6]; 7] = [
    // 0: o anterior não junta.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (NONE, ISOL, 1),
        (NONE, ISOL, 2),
        (NONE, ISOL, 1),
        (NONE, ISOL, 6),
    ],
    // 1: o anterior é R ou ALAPH isolado.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (NONE, ISOL, 1),
        (NONE, ISOL, 2),
        (NONE, FIN2, 5),
        (NONE, ISOL, 6),
    ],
    // 2: o anterior é D/L isolado, pronto para juntar.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (INIT, FINA, 1),
        (INIT, FINA, 3),
        (INIT, FINA, 4),
        (INIT, FINA, 6),
    ],
    // 3: o anterior é D em forma final, pronto para juntar.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (MEDI, FINA, 1),
        (MEDI, FINA, 3),
        (MEDI, FINA, 4),
        (MEDI, FINA, 6),
    ],
    // 4: o anterior é ALAPH final.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (MED2, ISOL, 1),
        (MED2, ISOL, 2),
        (MED2, FIN2, 5),
        (MED2, ISOL, 6),
    ],
    // 5: o anterior é ALAPH FIN2/FIN3.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (ISOL, ISOL, 1),
        (ISOL, ISOL, 2),
        (ISOL, FIN2, 5),
        (ISOL, ISOL, 6),
    ],
    // 6: o anterior é DALATH/RISH.
    [
        (NONE, NONE, 0),
        (NONE, ISOL, 2),
        (NONE, ISOL, 1),
        (NONE, ISOL, 2),
        (NONE, FIN3, 5),
        (NONE, ISOL, 6),
    ],
];

/// Grupo de junção siríaco (colunas 4 e 5 da máquina).
fn syriac_group(c: char) -> Option<usize> {
    match c {
        '\u{0710}' => Some(4),
        '\u{0715}' | '\u{0716}' | '\u{072A}' | '\u{072F}' => Some(5),
        _ => None,
    }
}

pub(super) fn setup_masks(plan: &Plan, buf: &mut Buf) {
    let mut prev: Option<usize> = None;
    let mut state = 0usize;
    for i in 0..buf.info.len() {
        let c = buf.info[i].ch;
        let col = match syriac_group(c) {
            Some(g) => g,
            None => match rush_unicode::joining_type(c) {
                JoiningType::T => {
                    buf.info[i].cat = NONE;
                    continue;
                }
                JoiningType::U => 0,
                JoiningType::L => 1,
                JoiningType::R => 2,
                JoiningType::D | JoiningType::C => 3,
            },
        };
        let (pa, ca, next) = STATES[state][col];
        if pa != NONE {
            if let Some(p) = prev {
                buf.info[p].cat = pa;
            }
        }
        buf.info[i].cat = ca;
        prev = Some(i);
        state = next as usize;
    }
    for g in &mut buf.info {
        if g.cat < NONE {
            g.mask |= plan.masks[g.cat as usize];
        }
    }
}
