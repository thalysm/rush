//! Testes com um arquivo WOFF2 real (Geist, subconjunto latino).

use rush_font::{decode, instance, is_variable, variation_axes, Kerning, Sfnt};

const GEIST: &[u8] = include_bytes!("data/geist-latin.woff2");

fn be16(d: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([d[at], d[at + 1]])
}

/// Avanço do glifo `gid` (hmtx com numberOfHMetrics = n).
fn advance(sfnt: &[u8], gid: usize) -> u16 {
    let s = Sfnt::parse(sfnt).unwrap();
    let n = be16(s.table(b"hhea").unwrap(), 34) as usize;
    be16(s.table(b"hmtx").unwrap(), gid.min(n - 1) * 4)
}

#[test]
fn brotli_stream_matches_reference_decoder() {
    // Fluxo Brotli do arquivo: começa depois do diretório de tabelas. O
    // Adler-32 esperado vem do decodificador de referência (brotli-decompressor).
    let n = be16(GEIST, 12) as usize;
    let comp_len = u32::from_be_bytes([GEIST[20], GEIST[21], GEIST[22], GEIST[23]]) as usize;
    let mut p = 48;
    let mut total = 0usize;
    let base128 = |p: &mut usize| {
        let mut v = 0usize;
        loop {
            let b = GEIST[*p];
            *p += 1;
            v = (v << 7) | (b & 0x7f) as usize;
            if b & 0x80 == 0 {
                return v;
            }
        }
    };
    for _ in 0..n {
        let flags = GEIST[p];
        p += 1;
        let tag = flags & 63;
        if tag == 63 {
            p += 4; // tag fora da lista conhecida (HVAR, MVAR, STAT)
        }
        let orig = base128(&mut p);
        let v = flags >> 6;
        let transformed = if tag == 10 || tag == 11 {
            v == 0
        } else {
            v != 0
        };
        total += if transformed { base128(&mut p) } else { orig };
    }
    let out = rush_font::brotli_decompress(&GEIST[p..p + comp_len], total).unwrap();
    assert_eq!(out.len(), 61724);
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &out {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    assert_eq!((b << 16) | a, 0x7ef8_92d3);
}

#[test]
fn decodes_woff2_with_glyf_transform() {
    let sfnt = decode(GEIST).unwrap();
    let s = Sfnt::parse(&sfnt).unwrap();
    for t in [b"glyf", b"loca", b"hmtx", b"cmap", b"head", b"gvar"] {
        assert!(s.table(t).is_some(), "{}", String::from_utf8_lossy(t));
    }
    assert_eq!(be16(s.table(b"maxp").unwrap(), 4), 288);
    // Soma de verificação total do sfnt.
    let mut sum = 0u32;
    for c in sfnt.chunks(4) {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        sum = sum.wrapping_add(u32::from_be_bytes(w));
    }
    assert_eq!(sum, 0xB1B0_AFBA);
    // "A" é o glifo 1: avanço 668 no padrão (wght 400).
    assert_eq!(advance(&sfnt, 1), 668);
}

#[test]
fn decodes_woff1_with_zlib_tables() {
    // WOFF 1.0 montado aqui: `glyf` comprimida com zlib (o texto do teste de
    // inflate) e `head` sem compressão.
    let text: Vec<u8> = (0..2000u32)
        .map(|i| b"the quick brown fox jumps over the lazy dog "[(i * 7 % 44) as usize])
        .collect();
    let z = include_bytes!("data/dynamic.zlib");
    let head = vec![7u8; 54];
    let mut w = Vec::new();
    w.extend_from_slice(b"wOFF");
    w.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    w.extend_from_slice(&0u32.to_be_bytes()); // length (não conferido)
    w.extend_from_slice(&2u16.to_be_bytes());
    w.extend_from_slice(&[0; 2]);
    w.extend_from_slice(&4096u32.to_be_bytes());
    w.extend_from_slice(&[0; 24]);
    let data_start = 44 + 2 * 20;
    let entries: [(&[u8; 4], usize, usize, usize); 2] = [
        (b"glyf", data_start, z.len(), text.len()),
        (b"head", data_start + z.len(), head.len(), head.len()),
    ];
    for (tag, off, comp, orig) in entries {
        w.extend_from_slice(tag);
        w.extend_from_slice(&(off as u32).to_be_bytes());
        w.extend_from_slice(&(comp as u32).to_be_bytes());
        w.extend_from_slice(&(orig as u32).to_be_bytes());
        w.extend_from_slice(&0u32.to_be_bytes());
    }
    w.extend_from_slice(z);
    w.extend_from_slice(&head);
    let sfnt = decode(&w).unwrap();
    let s = Sfnt::parse(&sfnt).unwrap();
    assert_eq!(s.table(b"glyf").unwrap(), &text[..]);
    assert_eq!(s.table(b"head").unwrap()[..8], [7u8; 8]);
}

#[test]
fn instances_match_fonttools() {
    let sfnt = decode(GEIST).unwrap();
    assert!(is_variable(&sfnt));
    let axes = variation_axes(&sfnt);
    assert_eq!(axes.len(), 1);
    assert_eq!(
        (axes[0].min, axes[0].default, axes[0].max),
        (100.0, 400.0, 900.0)
    );
    // Valores conferidos com `fontTools.varLib.instancer`.
    let bold = instance(&sfnt, &[(*b"wght", 700.0)]).unwrap();
    assert!(!is_variable(&bold));
    assert_eq!(advance(&bold, 1), 730);
    let light = instance(&sfnt, &[(*b"wght", 300.0)]).unwrap();
    assert_eq!(advance(&light, 1), 649);
}

#[test]
fn gpos_pair_kerning_matches_fonttools() {
    let sfnt = decode(GEIST).unwrap();
    let k = Kerning::parse(&sfnt).expect("Geist tem kerning no GPOS");
    // (esquerdo, direito, ajuste) conferidos com fontTools (recurso `kern`):
    // AV, To, LT, Wa, r., kg, tr.
    for (l, r, v) in [
        (1, 54, -106),
        (48, 96, -80),
        (31, 48, -140),
        (55, 60, -44),
        (107, 188, -60),
        (91, 79, -50),
        (110, 107, 5),
    ] {
        assert_eq!(k.get(l, r), v, "par {l},{r}");
    }
    assert_eq!(k.get(1, 1), 0);
    // A instância estática mantém o GPOS.
    let bold = instance(&sfnt, &[(*b"wght", 700.0)]).unwrap();
    assert_eq!(Kerning::parse(&bold).unwrap().get(1, 54), -106);
}
