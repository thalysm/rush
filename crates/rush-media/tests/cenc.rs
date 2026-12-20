//! Common Encryption no demuxer, com caixas montadas à mão: `encv`/`enca`
//! com `sinf`, `pssh` v0/v1, `senc` (com e sem subamostras), IV constante e
//! padrão do `cbcs`, `saiz`/`saio` e grupos `seig` (rotação de chaves).

use rush_media::cenc::{parse_pssh_list, InitData, Pattern, Scheme, Subsample, COMMON_SYSTEM_ID};
use rush_media::{Event, FragmentedParser, Sample, TrackInfo};

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = (u32::from(version) << 24 | flags).to_be_bytes().to_vec();
    b.extend_from_slice(body);
    bx(kind, &b)
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

const KID1: [u8; 16] = [1; 16];
const KID2: [u8; 16] = [2; 16];
const WIDEVINE: [u8; 16] = [
    0xed, 0xef, 0x8b, 0xa9, 0x79, 0xd6, 0x4a, 0xce, 0xa3, 0xc8, 0x27, 0xdc, 0xd5, 0x1d, 0x21, 0xed,
];

fn pssh(version: u8, system: [u8; 16], kids: &[[u8; 16]], data: &[u8]) -> Vec<u8> {
    let mut b = system.to_vec();
    if version == 1 {
        b.extend_from_slice(&(kids.len() as u32).to_be_bytes());
        for k in kids {
            b.extend_from_slice(k);
        }
    }
    b.extend_from_slice(&(data.len() as u32).to_be_bytes());
    b.extend_from_slice(data);
    full(b"pssh", version, 0, &b)
}

/// `tenc`: v0 (sem padrão) ou v1 (com padrão).
fn tenc(pattern: Option<(u8, u8)>, iv_size: u8, kid: [u8; 16], constant_iv: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8];
    b.push(pattern.map_or(0, |(c, s)| c << 4 | s));
    b.push(1);
    b.push(iv_size);
    b.extend_from_slice(&kid);
    if iv_size == 0 {
        b.push(constant_iv.len() as u8);
        b.extend_from_slice(constant_iv);
    }
    full(b"tenc", u8::from(pattern.is_some()), 0, &b)
}

fn sinf(original: &[u8; 4], scheme: &[u8; 4], tenc: &[u8]) -> Vec<u8> {
    let mut schm = scheme.to_vec();
    schm.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    bx(
        b"sinf",
        &cat(&[
            &bx(b"frma", original),
            &full(b"schm", 0, 0, &schm),
            &bx(b"schi", tenc),
        ]),
    )
}

fn avcc() -> Vec<u8> {
    // Perfil 0x42, nível 0x1e, NAL de 4 bytes, um SPS e um PPS de mentira.
    bx(
        b"avcC",
        &[
            1, 0x42, 0xc0, 0x1e, 0xff, 0xe1, 0, 2, 0x67, 0x42, 1, 0, 1, 0x68,
        ],
    )
}

fn encv(sinf: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 6];
    b.extend_from_slice(&1u16.to_be_bytes()); // data_reference_index
    b.extend_from_slice(&[0u8; 16]);
    b.extend_from_slice(&64u16.to_be_bytes());
    b.extend_from_slice(&36u16.to_be_bytes());
    b.extend_from_slice(&[0u8; 50]);
    b.extend_from_slice(&avcc());
    b.extend_from_slice(sinf);
    bx(b"encv", &b)
}

fn enca(sinf: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; 6];
    b.extend_from_slice(&1u16.to_be_bytes());
    b.extend_from_slice(&[0u8; 8]); // versão, revisão, fornecedor
    b.extend_from_slice(&1u16.to_be_bytes()); // canais
    b.extend_from_slice(&16u16.to_be_bytes());
    b.extend_from_slice(&[0u8; 4]);
    b.extend_from_slice(&(44_100u32 << 16).to_be_bytes());
    // esds: ES_Descriptor > DecoderConfigDescriptor (0x40) > ASC (AAC-LC 44,1 kHz mono).
    let dsi = [5u8, 2, 0x12, 0x08];
    let mut dcd = vec![4u8, 13 + dsi.len() as u8, 0x40, 0x15];
    dcd.extend_from_slice(&[0u8; 11]);
    dcd.extend_from_slice(&dsi);
    let mut es = vec![3u8, (3 + dcd.len()) as u8, 0, 1, 0];
    es.extend_from_slice(&dcd);
    b.extend_from_slice(&full(b"esds", 0, 0, &es));
    b.extend_from_slice(sinf);
    bx(b"enca", &b)
}

/// `moov` com uma faixa (id 1) cuja entrada de amostra é `entry`.
fn moov(entry: &[u8], video: bool, extra: &[u8], stbl_extra: &[u8]) -> Vec<u8> {
    let mut mvhd = vec![0u8; 8];
    mvhd.extend_from_slice(&1000u32.to_be_bytes());
    mvhd.extend_from_slice(&[0u8; 84]);
    let mut tkhd = vec![0u8; 8];
    tkhd.extend_from_slice(&1u32.to_be_bytes());
    tkhd.extend_from_slice(&[0u8; 68]);
    tkhd.extend_from_slice(&(64u32 << 16).to_be_bytes());
    tkhd.extend_from_slice(&(36u32 << 16).to_be_bytes());
    let mut mdhd = vec![0u8; 8];
    mdhd.extend_from_slice(&1000u32.to_be_bytes());
    mdhd.extend_from_slice(&[0u8; 8]);
    let mut hdlr = vec![0u8; 4];
    hdlr.extend_from_slice(if video { b"vide" } else { b"soun" });
    hdlr.extend_from_slice(&[0u8; 13]);
    let mut stsd = 1u32.to_be_bytes().to_vec();
    stsd.extend_from_slice(entry);
    let stbl = bx(b"stbl", &cat(&[&full(b"stsd", 0, 0, &stsd), stbl_extra]));
    let mdia = bx(
        b"mdia",
        &cat(&[
            &full(b"mdhd", 0, 0, &mdhd),
            &full(b"hdlr", 0, 0, &hdlr),
            &bx(b"minf", &stbl),
        ]),
    );
    let trak = bx(b"trak", &cat(&[&full(b"tkhd", 0, 3, &tkhd), &mdia]));
    let mut trex = 1u32.to_be_bytes().to_vec();
    trex.extend_from_slice(&1u32.to_be_bytes());
    trex.extend_from_slice(&100u32.to_be_bytes());
    trex.extend_from_slice(&0u32.to_be_bytes());
    trex.extend_from_slice(&0u32.to_be_bytes());
    let mvex = bx(b"mvex", &full(b"trex", 0, 0, &trex));
    bx(
        b"moov",
        &cat(&[&full(b"mvhd", 0, 0, &mvhd), &trak, &mvex, extra]),
    )
}

/// `moof` + `mdat` com amostras dos tamanhos dados; `enc` são as caixas de
/// cifra do `traf` (montadas por quem chama, com `moof_len` conhecido).
fn fragment(sizes: &[u32], enc: &dyn Fn(usize) -> Vec<u8>) -> (Vec<u8>, Vec<u8>) {
    let build = |data_off: u32, moof_len: usize| {
        let mut tfhd = 1u32.to_be_bytes().to_vec();
        tfhd.extend_from_slice(&100u32.to_be_bytes());
        let mut trun = (sizes.len() as u32).to_be_bytes().to_vec();
        trun.extend_from_slice(&data_off.to_be_bytes());
        for s in sizes {
            trun.extend_from_slice(&s.to_be_bytes());
        }
        let traf = bx(
            b"traf",
            &cat(&[
                &full(b"tfhd", 0, 0x2_0008, &tfhd),
                &full(b"tfdt", 0, 0, &0u32.to_be_bytes()),
                &full(b"trun", 0, 0x201, &trun),
                &enc(moof_len),
            ]),
        );
        bx(
            b"moof",
            &cat(&[&full(b"mfhd", 0, 0, &1u32.to_be_bytes()), &traf]),
        )
    };
    // O tamanho do moof não depende do deslocamento: monta duas vezes.
    let len = build(0, 0).len();
    let moof = build(len as u32 + 8, len);
    assert_eq!(moof.len(), len);
    let total: u32 = sizes.iter().sum();
    let data: Vec<u8> = (0..total).map(|i| i as u8).collect();
    (moof, bx(b"mdat", &data))
}

fn run(init: &[u8], frag: &[u8]) -> (Vec<TrackInfo>, Vec<InitData>, Vec<Sample>) {
    let mut p = FragmentedParser::new();
    let (mut tracks, mut inits, mut samples) = (Vec::new(), Vec::new(), Vec::new());
    // Byte a byte no começo, para cortar as caixas em todo ponto.
    let all = [init, frag].concat();
    let mut evs = Vec::new();
    for b in all[..64].chunks(1) {
        evs.extend(p.push(b).expect("push"));
    }
    evs.extend(p.push(&all[64..]).expect("push"));
    for e in evs {
        match e {
            Event::Init(t) => tracks = t,
            Event::Protection(d) => inits.push(d),
            Event::Samples(s) => samples.extend(s),
        }
    }
    (tracks, inits, samples)
}

fn senc(flags: u32, ivs: &[&[u8]], subs: &[&[(u16, u32)]]) -> Vec<u8> {
    let mut b = (ivs.len() as u32).to_be_bytes().to_vec();
    for (i, iv) in ivs.iter().enumerate() {
        b.extend_from_slice(iv);
        if flags & 2 != 0 {
            b.extend_from_slice(&(subs[i].len() as u16).to_be_bytes());
            for &(c, p) in subs[i] {
                b.extend_from_slice(&c.to_be_bytes());
                b.extend_from_slice(&p.to_be_bytes());
            }
        }
    }
    full(b"senc", 0, flags, &b)
}

#[test]
fn pssh_v0_and_v1() {
    let a = pssh(0, WIDEVINE, &[], b"dados");
    let b = pssh(1, COMMON_SYSTEM_ID, &[KID1, KID2], &[]);
    let l = parse_pssh_list(&cat(&[&a, &b])).unwrap();
    assert_eq!(l.len(), 2);
    assert_eq!((l[0].version, l[0].system_id), (0, WIDEVINE));
    assert!(l[0].kids.is_empty());
    assert_eq!(l[0].data, b"dados");
    assert_eq!(l[1].kids, vec![KID1, KID2]);
    assert!(parse_pssh_list(&bx(b"free", &[])).is_err());
    assert!(parse_pssh_list(&a[..a.len() - 1]).is_err());
    assert!(parse_pssh_list(&[]).is_err());
}

#[test]
fn cenc_video_with_subsamples_and_pssh() {
    let s = sinf(b"avc1", b"cenc", &tenc(None, 8, KID1, &[]));
    let ps = cat(&[
        &pssh(1, COMMON_SYSTEM_ID, &[KID1], &[]),
        &pssh(0, WIDEVINE, &[], b"x"),
    ]);
    let init = moov(&encv(&s), true, &ps, &[]);
    let (moof, mdat) = fragment(&[40, 30], &|_| {
        senc(2, &[&[9; 8], &[7; 8]], &[&[(5, 32), (3, 0)], &[(30, 0)]])
    });
    let (tracks, inits, samples) = run(&init, &cat(&[&moof, &mdat]));
    assert_eq!(tracks[0].codec, "avc1.42c01e");
    let p = tracks[0].protection.as_ref().unwrap();
    assert_eq!((p.scheme, &p.original_format), (Scheme::Cenc, b"avc1"));
    assert_eq!(inits, vec![InitData::Pssh(ps.clone())]);
    assert_eq!(samples.len(), 2);
    let e = samples[0].encryption.as_ref().unwrap();
    assert_eq!(
        (e.scheme, e.kid, &e.iv[..]),
        (Scheme::Cenc, KID1, &[9u8; 8][..])
    );
    assert_eq!(
        e.subsamples,
        vec![
            Subsample {
                clear: 5,
                protected: 32
            },
            Subsample {
                clear: 3,
                protected: 0
            }
        ]
    );
    assert!(e.pattern.is_none());
    let e = samples[1].encryption.as_ref().unwrap();
    assert_eq!(e.iv, vec![7; 8]);
    assert_eq!(samples[1].data, (40u8..70).collect::<Vec<_>>());
}

#[test]
fn cbcs_constant_iv_pattern_without_pssh() {
    let civ = [0xab; 16];
    let s = sinf(b"avc1", b"cbcs", &tenc(Some((1, 9)), 0, KID2, &civ));
    let init = moov(&encv(&s), true, &[], &[]);
    // IV constante: o senc só traz subamostras.
    let (moof, mdat) = fragment(&[100], &|_| senc(2, &[&[]], &[&[(4, 96)]]));
    let (_, inits, samples) = run(&init, &cat(&[&moof, &mdat]));
    // Sem pssh: os KIDs padrão (para o tipo `keyids`).
    assert_eq!(inits, vec![InitData::KeyIds(vec![KID2])]);
    let e = samples[0].encryption.as_ref().unwrap();
    assert_eq!(e.scheme, Scheme::Cbcs);
    assert_eq!(e.iv, civ.to_vec());
    assert_eq!(e.pattern, Pattern { crypt: 1, skip: 9 });
    assert_eq!(e.subsamples.len(), 1);
}

#[test]
fn audio_enca_whole_sample() {
    let s = sinf(b"mp4a", b"cenc", &tenc(None, 16, KID1, &[]));
    let init = moov(&enca(&s), false, &[], &[]);
    let (moof, mdat) = fragment(&[10, 12], &|_| senc(0, &[&[1; 16], &[2; 16]], &[]));
    let (tracks, _, samples) = run(&init, &cat(&[&moof, &mdat]));
    assert_eq!(tracks[0].codec, "mp4a.40.2");
    assert_eq!(tracks[0].sample_rate, 44_100);
    let e = samples[1].encryption.as_ref().unwrap();
    assert_eq!(e.iv, vec![2; 16]);
    assert!(e.subsamples.is_empty());
}

#[test]
fn saiz_saio_inside_moof() {
    let s = sinf(b"avc1", b"cenc", &tenc(None, 8, KID1, &[]));
    let init = moov(&encv(&s), true, &[], &[]);
    // Sem senc: as informações auxiliares ficam numa caixa `free` do
    // traf, apontadas pelo saio (deslocamento a partir do moof).
    let aux = |iv: u8| {
        let mut a = vec![iv; 8];
        a.extend_from_slice(&1u16.to_be_bytes());
        a.extend_from_slice(&2u16.to_be_bytes());
        a.extend_from_slice(&16u32.to_be_bytes());
        a
    };
    let (moof, mdat) = fragment(&[20, 20], &|moof_len| {
        // free fica no fim do traf, que fica no fim do moof.
        let data = cat(&[&aux(1), &aux(2)]);
        let free = bx(b"free", &data);
        let mut saiz = vec![16u8];
        saiz.extend_from_slice(&2u32.to_be_bytes());
        let saiz = full(b"saiz", 0, 0, &saiz);
        let saio_len = 8 + 4 + 4 + 4;
        let off = moof_len.saturating_sub(data.len()) as u32;
        let mut saio = 1u32.to_be_bytes().to_vec();
        saio.extend_from_slice(&off.to_be_bytes());
        let saio = full(b"saio", 0, 0, &saio);
        assert_eq!(saio.len(), saio_len);
        cat(&[&saiz, &saio, &free])
    });
    let (_, _, samples) = run(&init, &cat(&[&moof, &mdat]));
    let e0 = samples[0].encryption.as_ref().unwrap();
    let e1 = samples[1].encryption.as_ref().unwrap();
    assert_eq!((e0.iv.clone(), e1.iv.clone()), (vec![1; 8], vec![2; 8]));
    assert_eq!(
        e1.subsamples,
        vec![Subsample {
            clear: 2,
            protected: 16
        }]
    );
}

#[test]
fn seig_groups_rotate_keys() {
    let s = sinf(b"avc1", b"cenc", &tenc(None, 8, KID1, &[]));
    let init = moov(&encv(&s), true, &[], &[]);
    let (moof, mdat) = fragment(&[10, 10, 10], &|_| {
        // Grupo local 1 (índice 0x10001): KID2, IV de 16; amostra 2 em claro (grupo 0x10002).
        let mut e1 = vec![0u8, 0, 1, 16];
        e1.extend_from_slice(&KID2);
        let mut e2 = vec![0u8, 0, 0, 0];
        e2.extend_from_slice(&[0; 16]);
        let mut sgpd = b"seig".to_vec();
        sgpd.extend_from_slice(&20u32.to_be_bytes());
        sgpd.extend_from_slice(&2u32.to_be_bytes());
        sgpd.extend_from_slice(&e1);
        sgpd.extend_from_slice(&e2);
        let mut sbgp = b"seig".to_vec();
        sbgp.extend_from_slice(&3u32.to_be_bytes());
        for (n, g) in [(1u32, 0u32), (1, 0x1_0001), (1, 0x1_0002)] {
            sbgp.extend_from_slice(&n.to_be_bytes());
            sbgp.extend_from_slice(&g.to_be_bytes());
        }
        cat(&[
            &full(b"sgpd", 1, 0, &sgpd),
            &full(b"sbgp", 0, 0, &sbgp),
            &senc(0, &[&[1; 8], &[2; 16], &[]], &[]),
        ])
    });
    let (_, _, samples) = run(&init, &cat(&[&moof, &mdat]));
    let e0 = samples[0].encryption.as_ref().unwrap();
    let e1 = samples[1].encryption.as_ref().unwrap();
    assert_eq!((e0.kid, e0.iv.len()), (KID1, 8));
    assert_eq!((e1.kid, e1.iv.len()), (KID2, 16));
    assert!(samples[2].encryption.is_none());
}

#[test]
fn encrypted_without_aux_info_is_error() {
    let s = sinf(b"avc1", b"cenc", &tenc(None, 8, KID1, &[]));
    let init = moov(&encv(&s), true, &[], &[]);
    let (moof, mdat) = fragment(&[10], &|_| Vec::new());
    let mut p = FragmentedParser::new();
    p.push(&init).unwrap();
    assert!(p.push(&cat(&[&moof, &mdat])).is_err());
}

#[test]
fn moof_pssh_fires_protection() {
    let s = sinf(b"avc1", b"cenc", &tenc(None, 8, KID1, &[]));
    let ps = pssh(1, COMMON_SYSTEM_ID, &[KID2], &[]);
    let init = moov(&encv(&s), true, &pssh(0, WIDEVINE, &[], b"a"), &[]);
    let (moof, mdat) = fragment(&[10], &|_| cat(&[&senc(0, &[&[0; 8]], &[]), &ps]));
    // O pssh dentro do traf não conta; só o do moof. Monta um moof com o
    // pssh como filho direto.
    let body = &moof[8..];
    let moof2 = bx(b"moof", &cat(&[body, &ps]));
    let _ = moof;
    let mut mdat = mdat;
    // O mdat continua logo depois: o deslocamento do trun aumenta junto.
    let mut p = FragmentedParser::new();
    p.push(&init).unwrap();
    let grow = ps.len() as u32;
    let fix = fix_trun_offset(&moof2, grow);
    let ev = p.push(&cat(&[&fix, &mdat])).unwrap();
    assert!(matches!(&ev[0], Event::Protection(InitData::Pssh(d)) if *d == ps));
    assert!(matches!(&ev[1], Event::Samples(s) if s.len() == 1));
    mdat.clear();
}

/// Soma `grow` ao data_offset do único trun (procura a caixa pelo nome).
fn fix_trun_offset(moof: &[u8], grow: u32) -> Vec<u8> {
    let mut m = moof.to_vec();
    let at = m.windows(4).position(|w| w == b"trun").unwrap();
    // tamanho(4) tipo(4) versão/flags(4) contagem(4) data_offset(4)
    let o = at + 4 + 4 + 4;
    let v = u32::from_be_bytes([m[o], m[o + 1], m[o + 2], m[o + 3]]) + grow;
    m[o..o + 4].copy_from_slice(&v.to_be_bytes());
    m
}
