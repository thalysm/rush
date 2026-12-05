//! Moldagem (`GSUB`) com uma fonte real: Geist (subconjunto latino), que
//! tem ligaduras (`liga`: fi, fl, ff, tt, setas), `tnum`, `frac` (com
//! contextual encadeada formato 3) e `ccmp`. Os ids de glifo vêm da ordem de
//! glifos da própria fonte (conferidos com o fontTools).

use rush_font::{decode, Glyph, Gsub, Tag};

const GEIST: &[u8] = include_bytes!("data/geist-latin.woff2");

const F: u16 = 78;
const I: u16 = 81;
const L: u16 = 92;
const T: u16 = 110;
const FI: u16 = 124;
const FL: u16 = 125;
const F_F: u16 = 123;
const T_T: u16 = 126;
const HYPHEN: u16 = 205;
const GREATER: u16 = 254;
const ARROW: u16 = 187;
const ONE: u16 = 131;
const TWO: u16 = 132;
const SLASH: u16 = 201;
const ONE_NUMR: u16 = 161;
const FRACTION: u16 = 170;
const TWO_DNOM: u16 = 152;
const ZERO: u16 = 130;
const ZERO_TF: u16 = 140;
const ONE_TF: u16 = 141;

fn gsub() -> Gsub {
    Gsub::parse(&decode(GEIST).unwrap()).expect("Geist tem GSUB")
}

fn shape(g: &Gsub, ids: &[u16], features: &[(Tag, u32)]) -> Vec<Glyph> {
    let plan = g.plan(*b"latn", None, features);
    let mut buf: Vec<Glyph> = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| Glyph {
            id,
            cluster: i as u32,
        })
        .collect();
    g.apply(&plan, &mut buf);
    buf
}

fn ids(b: &[Glyph]) -> Vec<u16> {
    b.iter().map(|g| g.id).collect()
}

const DEFAULT: &[(Tag, u32)] = &[
    (*b"ccmp", 1),
    (*b"locl", 1),
    (*b"rlig", 1),
    (*b"liga", 1),
    (*b"clig", 1),
    (*b"calt", 1),
];

#[test]
fn lists_features() {
    let f = gsub().features(*b"latn");
    for t in [b"ccmp", b"liga", b"tnum", b"frac"] {
        assert!(f.contains(t), "{:?}", String::from_utf8_lossy(t));
    }
    assert!(gsub().heap_bytes() > 1000);
}

#[test]
fn ligatures_fi_ffi_fl() {
    let g = gsub();
    let fi = shape(&g, &[F, I], DEFAULT);
    assert_eq!(ids(&fi), [FI]);
    assert_eq!(fi[0].cluster, 0);
    // "ffi": a primeira ligadura da lista (f+f) ganha, depois sobra o i.
    let ffi = shape(&g, &[F, F, I], DEFAULT);
    assert_eq!(ids(&ffi), [F_F, I]);
    assert_eq!(ffi[1].cluster, 2, "o i continua com o próprio caractere");
    assert_eq!(ids(&shape(&g, &[F, L, T, T], DEFAULT)), [FL, T_T]);
    // Ligadura de três componentes (-->) e a de dois (->).
    assert_eq!(ids(&shape(&g, &[HYPHEN, GREATER], DEFAULT)), [ARROW]);
    // Sem `liga`: nada muda.
    let off: Vec<(Tag, u32)> = DEFAULT
        .iter()
        .filter(|f| &f.0 != b"liga")
        .copied()
        .collect();
    assert_eq!(ids(&shape(&g, &[F, F, I], &off)), [F, F, I]);
    // `liga` 0 depois de ligado: a última menção vale.
    let mut zero = DEFAULT.to_vec();
    zero.push((*b"liga", 0));
    assert_eq!(ids(&shape(&g, &[F, I], &zero)), [F, I]);
}

#[test]
fn tabular_numbers() {
    let g = gsub();
    assert_eq!(ids(&shape(&g, &[ZERO, ONE], DEFAULT)), [ZERO, ONE]);
    let mut tnum = DEFAULT.to_vec();
    tnum.push((*b"tnum", 1));
    assert_eq!(ids(&shape(&g, &[ZERO, ONE], &tnum)), [ZERO_TF, ONE_TF]);
}

#[test]
fn chained_context_fractions() {
    // frac: barra → fraction; dígitos → numeradores; os numeradores depois
    // de fraction viram denominadores (contextual encadeada, formato 3, com
    // contexto anterior e lookup aninhada).
    let g = gsub();
    let mut frac = DEFAULT.to_vec();
    frac.push((*b"frac", 1));
    assert_eq!(
        ids(&shape(&g, &[ONE, SLASH, TWO], &frac)),
        [ONE_NUMR, FRACTION, TWO_DNOM]
    );
    assert_eq!(
        ids(&shape(&g, &[ONE, SLASH, TWO], DEFAULT)),
        [ONE, SLASH, TWO]
    );
}

#[test]
fn hostile_input_is_bounded() {
    let g = gsub();
    let long: Vec<u16> = (0..2000).map(|i| [F, I, HYPHEN, GREATER][i % 4]).collect();
    let out = shape(&g, &long, DEFAULT);
    assert_eq!(out.len(), 1000);
    // Ids fora da fonte não quebram nada.
    let junk = shape(&g, &[u16::MAX, 0, 60000], DEFAULT);
    assert_eq!(junk.len(), 3);
}
