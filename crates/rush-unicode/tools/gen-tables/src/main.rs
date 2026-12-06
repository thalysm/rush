//! Gera `crates/rush-unicode/src/tables.rs`.
//!
//! Fonte dos dados: as propriedades Unicode compiladas do ICU4X 2.4 (o
//! `icu_properties`/`icu_normalizer` com `compiled_data`) e, para as
//! categorias de moldagem índica, a tabela gerada do HarfBuzz (no
//! `rustybuzz`, MIT), que já resolve `IndicSyllabicCategory` e
//! `IndicPositionalCategory` nas posições que o shaper usa.
//!
//! ```text
//! cargo run --release --offline --manifest-path crates/rush-unicode/tools/gen-tables/Cargo.toml -- \
//!     crates/rush-unicode/src/tables.rs <caminho de ot_shaper_indic_table.rs>
//! ```

use std::collections::HashMap;
use std::fmt::Write;

use icu_normalizer::properties::{CanonicalCompositionBorrowed, CanonicalDecompositionBorrowed, Decomposed};
use icu_properties::props::*;
use icu_properties::{CodePointMapData, CodePointSetData, PropertyNamesShort};

/// Tabelas de duas etapas cobrem até aqui; acima, uma lista de faixas.
const LIMIT: u32 = 0x30000;

const BIDI: &[&str] = &[
    "L", "R", "AL", "EN", "ES", "ET", "AN", "CS", "NSM", "BN", "B", "S", "WS", "ON", "LRE", "LRO", "RLE",
    "RLO", "PDF", "LRI", "RLI", "FSI", "PDI",
];
const LB: &[&str] = &[
    "XX", "BK", "CR", "LF", "CM", "NL", "SG", "WJ", "ZW", "GL", "SP", "ZWJ", "B2", "BA", "BB", "HY", "CB",
    "CL", "CP", "EX", "IN", "NS", "OP", "QU", "IS", "NU", "PO", "PR", "SY", "AI", "AK", "AL", "AP", "AS",
    "CJ", "EB", "EM", "H2", "H3", "HL", "ID", "JL", "JV", "JT", "RI", "SA", "VF", "VI", "HH",
];
const GCB: &[&str] = &[
    "XX", "CR", "LF", "CN", "EX", "ZWJ", "RI", "PP", "SM", "L", "V", "T", "LV", "LVT",
];
const GC: &[&str] = &[
    "Cn", "Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl", "No", "Pc", "Pd", "Ps", "Pe", "Pi",
    "Pf", "Po", "Sm", "Sc", "Sk", "So", "Zs", "Zl", "Zp", "Cc", "Cf", "Cs", "Co",
];
const JT: &[&str] = &["U", "C", "D", "R", "L", "T"];

fn idx(list: &[&str], name: &str, what: &str) -> u8 {
    list.iter()
        .position(|n| *n == name)
        .unwrap_or_else(|| panic!("{what}: valor desconhecido {name}")) as u8
}

/// Tabela de três etapas: escolhe os tamanhos de bloco que dão menos bytes.
fn trie(out: &mut String, name: &str, vals: &[u8]) -> usize {
    let low = &vals[..LIMIT as usize];
    let mut best: Option<(usize, u32, u32, Vec<u16>, Vec<u16>, Vec<u8>)> = None;
    for shift in 4..=8u32 {
        let bs = 1usize << shift;
        let mut blocks: HashMap<&[u8], u16> = HashMap::new();
        let mut data: Vec<u8> = Vec::new();
        let mut index = Vec::new();
        for chunk in low.chunks(bs) {
            let id = *blocks.entry(chunk).or_insert_with(|| {
                data.extend_from_slice(chunk);
                (data.len() / bs - 1) as u16
            });
            index.push(id);
        }
        for ishift in 2..=7u32 {
            let ibs = 1usize << ishift;
            let mut iblocks: HashMap<&[u16], u16> = HashMap::new();
            let mut mid: Vec<u16> = Vec::new();
            let mut top = Vec::new();
            for chunk in index.chunks(ibs) {
                let id = *iblocks.entry(chunk).or_insert_with(|| {
                    mid.extend_from_slice(chunk);
                    (mid.len() / ibs - 1) as u16
                });
                top.push(id);
            }
            let size = top.len() * 2 + mid.len() * 2 + data.len();
            if best.as_ref().map_or(true, |b| size < b.0) {
                best = Some((size, shift, ishift, top, mid, data.clone()));
            }
        }
    }
    let (size, shift, ishift, top, index, data) = best.unwrap();    // Faixas acima do limite (valor â‰  do mais comum).
    let high = &vals[LIMIT as usize..];
    let mut freq = [0usize; 256];
    for &v in high {
        freq[v as usize] += 1;
    }
    let def = (0..256).max_by_key(|&v| freq[v]).unwrap() as u8;
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < high.len() {
        let v = high[i];
        let mut j = i + 1;
        while j < high.len() && high[j] == v {
            j += 1;
        }
        if v != def {
            ranges.push((i as u32 + LIMIT, j as u32 - 1 + LIMIT, v));
        }
        i = j;
    }
    let up = name.to_uppercase();
    writeln!(out, "pub(crate) const {up}_SHIFT: u32 = {shift};").unwrap();
    writeln!(out, "pub(crate) const {up}_ISHIFT: u32 = {ishift};").unwrap();
    write!(out, "pub(crate) static {up}_TOP: [u16; {}] = [", top.len()).unwrap();
    for (k, v) in top.iter().enumerate() {
        if k % 24 == 0 {
            out.push('\n');
        }
        write!(out, "{v},").unwrap();
    }
    writeln!(out, "\n];").unwrap();
    writeln!(out, "pub(crate) const {up}_HIGH_DEFAULT: u8 = {def};").unwrap();
    write!(out, "pub(crate) static {up}_INDEX: [u16; {}] = [", index.len()).unwrap();
    for (k, v) in index.iter().enumerate() {
        if k % 24 == 0 {
            out.push('\n');
        }
        write!(out, "{v},").unwrap();
    }
    writeln!(out, "\n];").unwrap();
    write!(out, "pub(crate) static {up}_DATA: [u8; {}] = [", data.len()).unwrap();
    for (k, v) in data.iter().enumerate() {
        if k % 32 == 0 {
            out.push('\n');
        }
        write!(out, "{v},").unwrap();
    }
    writeln!(out, "\n];").unwrap();
    write!(out, "pub(crate) static {up}_HIGH: [(u32, u32, u8); {}] = [", ranges.len()).unwrap();
    for (a, b, v) in &ranges {
        write!(out, "\n(0x{a:X}, 0x{b:X}, {v}),").unwrap();
    }
    writeln!(out, "\n];").unwrap();
    writeln!(out, "#[inline]\npub(crate) fn get_{name}(cp: u32) -> u8 {{\n    crate::lookup(cp, &{up}_TOP, &{up}_INDEX, &{up}_DATA, &{up}_HIGH, {up}_HIGH_DEFAULT, {up}_SHIFT, {up}_ISHIFT)\n}}").unwrap();
    writeln!(out, "#[allow(dead_code)]\npub(crate) const fn const_{name}(cp: u32) -> u8 {{\n    let t = {up}_TOP[(cp >> ({up}_SHIFT + {up}_ISHIFT)) as usize] as usize;\n    let b = {up}_INDEX[(t << {up}_ISHIFT) + ((cp >> {up}_SHIFT) as usize & ((1 << {up}_ISHIFT) - 1))] as usize;\n    {up}_DATA[(b << {up}_SHIFT) + (cp as usize & ((1 << {up}_SHIFT) - 1))]\n}}\n").unwrap();
    size + ranges.len() * 12
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out_path = &args[1];
    let indic_src = std::fs::read_to_string(&args[2]).expect("tabela índica do HarfBuzz");

    let bidi = CodePointMapData::<BidiClass>::new();
    let bidi_n = PropertyNamesShort::<BidiClass>::new();
    let lb = CodePointMapData::<LineBreak>::new();
    let lb_n = PropertyNamesShort::<LineBreak>::new();
    let gcb = CodePointMapData::<GraphemeClusterBreak>::new();
    let gcb_n = PropertyNamesShort::<GraphemeClusterBreak>::new();
    let incb = CodePointMapData::<IndicConjunctBreak>::new();
    let incb_n = PropertyNamesShort::<IndicConjunctBreak>::new();
    let sc = CodePointMapData::<Script>::new();
    let sc_n = PropertyNamesShort::<Script>::new();
    let gc = CodePointMapData::<GeneralCategory>::new();
    let gc_n = PropertyNamesShort::<GeneralCategory>::new();
    let jt = CodePointMapData::<JoiningType>::new();
    let jt_n = PropertyNamesShort::<JoiningType>::new();
    let ea = CodePointMapData::<EastAsianWidth>::new();
    let ea_n = PropertyNamesShort::<EastAsianWidth>::new();
    let ccc = CodePointMapData::<CanonicalCombiningClass>::new();
    let mirror = CodePointMapData::<BidiMirroringGlyph>::new();
    let ext = CodePointSetData::new::<ExtendedPictographic>();
    let epres = CodePointSetData::new::<EmojiPresentation>();
    let emod = CodePointSetData::new::<EmojiModifier>();
    let ecomp = CodePointSetData::new::<EmojiComponent>();
    let emoji = CodePointSetData::new::<Emoji>();
    let di = CodePointSetData::new::<DefaultIgnorableCodePoint>();

    let n = 0x110000usize;
    let mut v_bidi = vec![0u8; n];
    let mut v_lb = vec![0u8; n];
    let mut v_gcb = vec![0u8; n];
    let mut v_sc = vec![0u8; n];
    let mut v_gc = vec![0u8; n];
    let mut v_ccc = vec![0u8; n];
    let mut v_emoji = vec![0u8; n];
    let mut scripts: Vec<String> = Vec::new();
    for s in ["Zyyy", "Zinh", "Zzzz"] {
        scripts.push(s.into());
    }
    let mut mirrors = Vec::new();
    for cp in 0..n as u32 {
        let b = bidi_n.get(bidi.get32(cp)).unwrap();
        v_bidi[cp as usize] = idx(BIDI, b, "bidi");
        let l = lb_n.get(lb.get32(cp)).unwrap();
        // O ICU ajusta U+00B7 para IS (catalão); o UCD e os testes dizem AI.
        let l = if cp == 0xB7 { "AI" } else { l };
        let e = ea_n.get(ea.get32(cp)).unwrap();
        let g = gc_n.get(gc.get32(cp)).unwrap();
        let extp = ext.contains32(cp);
        let east = matches!(e, "F" | "W" | "H");
        v_lb[cp as usize] = idx(LB, l, "lb")
            | (east as u8) << 6
            | ((extp && g == "Cn") as u8) << 7;
        let gb = gcb_n.get(gcb.get32(cp)).unwrap_or("XX");
        let gb = match gb {
            // Valores antigos (E_Base etc.) não aparecem mais nos dados.
            "EB" | "EM" | "GAZ" | "EBG" => "XX",
            x => x,
        };
        let ic = match incb_n.get(incb.get32(cp)).unwrap_or("None") {
            "None" => 0u8,
            "Linker" => 1,
            "Consonant" => 2,
            "Extend" => 3,
            x => panic!("InCB {x}"),
        };
        v_gcb[cp as usize] = idx(GCB, gb, "gcb") | ic << 4 | (extp as u8) << 6;
        let s = sc_n.get(sc.get32(cp)).unwrap().to_string();
        let si = match scripts.iter().position(|x| *x == s) {
            Some(i) => i,
            None => {
                scripts.push(s);
                scripts.len() - 1
            }
        };
        v_sc[cp as usize] = si as u8;
        let j = jt_n.get(jt.get32(cp)).unwrap_or("U");
        v_gc[cp as usize] = idx(GC, g, "gc") | idx(JT, j, "jt") << 5;
        v_ccc[cp as usize] = ccc.get32(cp).0;
        v_emoji[cp as usize] = (emoji.contains32(cp) as u8)
            | (epres.contains32(cp) as u8) << 1
            | (emod.contains32(cp) as u8) << 2
            | (ecomp.contains32(cp) as u8) << 3
            | (di.contains32(cp) as u8) << 4;
        let m = mirror.get32(cp);
        let bpt = match m.paired_bracket_type {
            icu_properties::props::BidiPairedBracketType::Open => 1u32,
            icu_properties::props::BidiPairedBracketType::Close => 2,
            _ => 0,
        };
        if let Some(mg) = m.mirroring_glyph {
            mirrors.push((cp, mg as u32 | bpt << 24));
        } else if bpt != 0 {
            mirrors.push((cp, cp | bpt << 24));
        }
    }
    assert!(scripts.len() < 256);

    let mut out = String::new();
    out.push_str(
        "// Gerado por tools/gen-tables (dados Unicode do ICU4X 2.4 e tabela índica do\n\
         // HarfBuzz). Não editar à mão.\n\n",
    );
    let mut total = 0;
    total += trie(&mut out, "bidi", &v_bidi);
    total += trie(&mut out, "lb", &v_lb);
    total += trie(&mut out, "gcb", &v_gcb);
    total += trie(&mut out, "script", &v_sc);
    total += trie(&mut out, "gc", &v_gc);
    total += trie(&mut out, "ccc", &v_ccc);
    total += trie(&mut out, "emoji", &v_emoji);

    write!(out, "pub(crate) static SCRIPT_CODES: [[u8; 4]; {}] = [", scripts.len()).unwrap();
    for s in &scripts {
        write!(out, "*b\"{s}\",").unwrap();
    }
    writeln!(out, "];\n").unwrap();
    out.push_str("#[allow(dead_code)]\nimpl crate::Script {\n");
    for (i, s) in scripts.iter().enumerate() {
        writeln!(out, "    pub const {}: Self = Self({i});", s.to_uppercase()).unwrap();
    }
    out.push_str("}\n\n");

    write!(out, "pub(crate) static MIRRORS: [(u32, u32); {}] = [", mirrors.len()).unwrap();
    for (k, (a, b)) in mirrors.iter().enumerate() {
        if k % 6 == 0 {
            out.push('\n');
        }
        write!(out, "(0x{a:X}, 0x{b:X}),").unwrap();
    }
    writeln!(out, "\n];\n").unwrap();
    total += mirrors.len() * 8;

    // Decomposições canônicas (um nível) e composições primárias.
    let dec = CanonicalDecompositionBorrowed::new();
    let comp = CanonicalCompositionBorrowed::new();
    let mut decs = Vec::new();
    let mut comps = Vec::new();
    for cp in 0..n as u32 {
        if (0xAC00..0xD7A4).contains(&cp) {
            continue; // Hangul: algorítmico
        }
        let Some(c) = char::from_u32(cp) else { continue };
        match dec.decompose(c) {
            Decomposed::Default => {}
            Decomposed::Singleton(a) => decs.push((cp, a as u32, 0)),
            Decomposed::Expansion(a, b) => {
                decs.push((cp, a as u32, b as u32));
                if comp.compose(a, b) == Some(c) {
                    comps.push((a as u32, b as u32, cp));
                }
            }
        }
    }
    comps.sort_unstable();
    write!(out, "pub(crate) static DECOMP: [(u32, u32, u32); {}] = [", decs.len()).unwrap();
    for (k, (a, b, c)) in decs.iter().enumerate() {
        if k % 4 == 0 {
            out.push('\n');
        }
        write!(out, "(0x{a:X}, 0x{b:X}, 0x{c:X}),").unwrap();
    }
    writeln!(out, "\n];\n").unwrap();
    write!(out, "pub(crate) static COMPOSE: [(u32, u32, u32); {}] = [", comps.len()).unwrap();
    for (k, (a, b, c)) in comps.iter().enumerate() {
        if k % 4 == 0 {
            out.push('\n');
        }
        write!(out, "(0x{a:X}, 0x{b:X}, 0x{c:X}),").unwrap();
    }
    writeln!(out, "\n];\n").unwrap();
    total += (decs.len() + comps.len()) * 12;

    // Categorias índicas (HarfBuzz): `use OT_X as _OT_X;` dá os apelidos;
    // linhas `/* HHHH */ (_OT_C,_POS_C), ...` dão 8 caracteres cada.
    let consts = [
        ("OT_X", 0), ("OT_C", 1), ("OT_V", 2), ("OT_N", 3), ("OT_H", 4), ("OT_ZWNJ", 5),
        ("OT_ZWJ", 6), ("OT_M", 7), ("OT_SM", 8), ("OT_A", 9), ("OT_VD", 9), ("OT_PLACEHOLDER", 10),
        ("OT_GB", 10), ("OT_DOTTEDCIRCLE", 11), ("OT_RS", 12), ("OT_MPst", 13), ("OT_Repha", 14),
        ("OT_Ra", 15), ("OT_CM", 16), ("OT_Symbol", 17), ("OT_CS", 18), ("OT_VAbv", 20),
        ("OT_VBlw", 21), ("OT_VPre", 22), ("OT_VPst", 23), ("OT_Robatic", 25), ("OT_Xgroup", 26),
        ("OT_Ygroup", 27), ("OT_As", 32), ("OT_MH", 35), ("OT_MR", 36), ("OT_MW", 37), ("OT_MY", 38),
        ("OT_PT", 39), ("OT_VS", 40), ("OT_ML", 41), ("POS_START", 0), ("POS_RA_TO_BECOME_REPH", 1),
        ("POS_PRE_M", 2), ("POS_PRE_C", 3), ("POS_BASE_C", 4), ("POS_AFTER_MAIN", 5),
        ("POS_ABOVE_C", 6), ("POS_BEFORE_SUB", 7), ("POS_BELOW_C", 8), ("POS_AFTER_SUB", 9),
        ("POS_BEFORE_POST", 10), ("POS_POST_C", 11), ("POS_AFTER_POST", 12), ("POS_SMVD", 13),
        ("POS_END", 14),
    ];
    let mut alias: HashMap<String, u8> = HashMap::new();
    for line in indic_src.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("use ") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() >= 3 && parts[1] == "as" {
                let to = parts[2].trim_end_matches(';');
                if let Some(&(_, v)) = consts.iter().find(|c| c.0 == parts[0]) {
                    alias.insert(to.to_string(), v);
                }
            }
        }
    }
    let mut indic: HashMap<u32, (u8, u8)> = HashMap::new();
    for line in indic_src.lines() {
        let l = line.trim();
        let Some(rest) = l.strip_prefix("/* ") else { continue };
        let Some((hex, tail)) = rest.split_once(" */") else { continue };
        let Ok(start) = u32::from_str_radix(hex.trim(), 16) else { continue };
        let mut k = 0;
        for tup in tail.split("),") {
            let t = tup.trim().trim_start_matches('(').trim_end_matches(')').trim_end_matches(',');
            let Some((a, b)) = t.split_once(',') else { continue };
            let (Some(&ca), Some(&pb)) = (alias.get(a.trim()), alias.get(b.trim())) else {
                continue;
            };
            indic.insert(start + k, (ca, pb));
            k += 1;
        }
    }
    indic.insert(0x00A0, (10, 4));
    indic.insert(0x25CC, (11, 4));
    let mut keys: Vec<u32> = indic.keys().copied().filter(|&c| indic[&c] != (0, 14)).collect();
    keys.sort_unstable();
    write!(out, "/// (código, categoria, posição) do shaper índico, como no HarfBuzz.\npub(crate) static INDIC: [(u32, u8, u8); {}] = [", keys.len()).unwrap();
    for (k, c) in keys.iter().enumerate() {
        if k % 6 == 0 {
            out.push('\n');
        }
        let (a, b) = indic[c];
        write!(out, "(0x{c:X}, {a}, {b}),").unwrap();
    }
    writeln!(out, "\n];").unwrap();
    total += keys.len() * 8;

    std::fs::write(out_path, out).unwrap();
    eprintln!("tabelas: ~{} KB, {} scripts, {} espelhos, {} decomposições, {} composições, {} índicos",
        total / 1024, scripts.len(), mirrors.len(), decs.len(), comps.len(), keys.len());
}
