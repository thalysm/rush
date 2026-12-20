//! Demuxer com arquivos reais gerados pelo ffmpeg (os testes só leem os
//! arquivos de `tests/data`; o ffmpeg não roda no teste).
//!
//! Todos: testsrc2 64x36 a 10 fps por 2 s (GOP 5), seno de 440 Hz a 44,1 kHz
//! mono em AAC-LC. Base dos comandos:
//!
//! ```text
//! V="-f lavfi -i testsrc2=size=64x36:rate=10"
//! A="-f lavfi -i sine=frequency=440:sample_rate=44100"
//! X="-g 5 -keyint_min 5 -sc_threshold 0 -pix_fmt yuv420p"
//! F="-movflags frag_keyframe+empty_moov+default_base_moof"
//! prog.mp4:          $V $A -t 2 -c:v libx264 -profile:v main -bf 0 $X -c:a aac -b:a 24k -shortest
//! frag.mp4:          o mesmo + $F
//! frag_video_bf.mp4: $V -t 2 -c:v libx264 -profile:v high -bf 2 $X $F
//! prog_bf.mp4:       $V -t 2 -c:v libx264 -profile:v high -bf 2 $X
//! frag_audio.mp4:    $A -t 2 -c:a aac -b:a 24k $F -frag_duration 500000
//! ```

use rush_media::avc::{parse_avcc, to_annexb};
use rush_media::{demux_file, Event, FragmentedParser, Sample, TrackInfo, TrackKind};

fn data(name: &str) -> Vec<u8> {
    let p = format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
}

fn of(samples: &[Sample], id: u32) -> Vec<&Sample> {
    samples.iter().filter(|s| s.track_id == id).collect()
}

fn track(tracks: &[TrackInfo], kind: TrackKind) -> &TrackInfo {
    tracks.iter().find(|t| t.kind == kind).expect("faixa")
}

/// Empurra em pedaços de tamanhos que se repetem; devolve faixas e amostras.
fn push_chunks(bytes: &[u8], sizes: &[usize]) -> (Vec<TrackInfo>, Vec<Sample>) {
    let mut p = FragmentedParser::new();
    let (mut tracks, mut samples) = (Vec::new(), Vec::new());
    let mut off = 0;
    let mut k = 0;
    while off < bytes.len() {
        let n = sizes[k % sizes.len()].min(bytes.len() - off);
        k += 1;
        for e in p.push(&bytes[off..off + n]).expect("push") {
            match e {
                Event::Init(t) => tracks = t,
                Event::Samples(s) => samples.extend(s),
                Event::Protection(_) => {}
            }
        }
        off += n;
    }
    assert_eq!(p.tracks(), &tracks[..]);
    (tracks, samples)
}

fn check_video(v: &TrackInfo, profile: &str) {
    assert!(
        v.codec.starts_with(&format!("avc1.{profile}")),
        "{}",
        v.codec
    );
    assert!(v.codec.ends_with("0a"), "{}", v.codec); // nível 1.0
    assert_eq!(v.codec.len(), "avc1.4d400a".len());
    assert_eq!((v.width, v.height), (64, 36));
    assert_eq!(v.timescale, 10240);
    let c = parse_avcc(&v.avcc).expect("avcC");
    assert_eq!(c.nal_length_size, 4);
    assert!(!c.sps.is_empty() && !c.sps[0].is_empty());
    assert!(!c.pps.is_empty() && !c.pps[0].is_empty());
    assert_eq!(
        format!("avc1.{:02x}{:02x}{:02x}", c.profile, c.compat, c.level),
        v.codec
    );
}

fn check_audio(a: &TrackInfo) {
    assert_eq!(a.codec, "mp4a.40.2");
    assert_eq!(a.sample_rate, 44100);
    assert_eq!(a.channels, 1);
    assert_eq!(a.timescale, 44100);
    assert!(!a.asc.is_empty());
    let c = rush_media::aac::parse_asc(&a.asc).unwrap();
    assert_eq!((c.object_type, c.sample_rate, c.channels), (2, 44100, 1));
}

fn check_video_samples(v: &[&Sample]) {
    assert_eq!(v.len(), 20);
    for (i, s) in v.iter().enumerate() {
        assert_eq!(s.keyframe, i % 5 == 0, "amostra {i}");
        // No frag.mp4 o ffmpeg estica o primeiro quadro (0,123242 s) para
        // compensar a pré-rolagem do AAC; ffprobe confirma.
        assert!(
            (s.duration - 0.1).abs() < 1e-9 || (i == 0 && (s.duration - 0.123242).abs() < 1e-6)
        );
        assert!(!s.data.is_empty());
    }
    for w in v.windows(2) {
        assert!(w[1].dts > w[0].dts);
    }
}

fn check_audio_samples(a: &[&Sample]) {
    assert_eq!(a.len(), 88);
    assert!(a.iter().all(|s| s.keyframe && s.pts == s.dts));
    for w in a.windows(2) {
        assert!(w[1].dts > w[0].dts);
    }
    let total: f64 = a.iter().map(|s| s.duration).sum();
    assert!((total - 2.0).abs() < 0.05, "duração do áudio {total}");
}

#[test]
fn progressive() {
    let (tracks, samples) = demux_file(&data("prog.mp4")).unwrap();
    assert_eq!(tracks.len(), 2);
    let v = track(&tracks, TrackKind::Video);
    let a = track(&tracks, TrackKind::Audio);
    check_video(v, "4d");
    check_audio(a);
    assert!((v.duration.unwrap() - 2.0).abs() < 1e-6);
    let vs = of(&samples, v.id);
    check_video_samples(&vs);
    for (i, s) in vs.iter().enumerate() {
        assert!((s.dts - i as f64 * 0.1).abs() < 1e-9);
        assert_eq!(s.pts, s.dts);
    }
    let au = of(&samples, a.id);
    check_audio_samples(&au);
    // Edit list com 1024 amostras de pré-rolagem do AAC: o primeiro quadro fica antes de 0.
    assert!((au[0].pts + 1024.0 / 44100.0).abs() < 1e-9, "{}", au[0].pts);
    assert!(au[1].pts.abs() < 1e-9);
    // Intercaladas por dts.
    for w in samples.windows(2) {
        assert!(w[1].dts >= w[0].dts);
    }
}

#[test]
fn progressive_bframes() {
    let (tracks, samples) = demux_file(&data("prog_bf.mp4")).unwrap();
    assert_eq!(tracks.len(), 1);
    check_video(&tracks[0], "64");
    let vs = of(&samples, tracks[0].id);
    check_video_samples(&vs);
    // Edit list tira o atraso dos quadros B: pts começa em 0 e dts em -0,2.
    assert!((vs[0].dts + 0.2).abs() < 1e-9, "{}", vs[0].dts);
    assert!(vs.iter().any(|s| (s.pts - s.dts).abs() > 1e-9));
    assert!(vs.iter().all(|s| s.pts >= s.dts - 1e-9));
    let mut pts: Vec<f64> = vs.iter().map(|s| s.pts).collect();
    pts.sort_by(f64::total_cmp);
    for (i, p) in pts.iter().enumerate() {
        assert!((p - i as f64 * 0.1).abs() < 1e-9, "pts {i} = {p}");
    }
    // Ordem de decodificação do ffprobe: 0.0 0.3 0.1 0.2 0.4 | 0.5 ...
    let first: Vec<f64> = vs[..5].iter().map(|s| (s.pts * 10.0).round()).collect();
    assert_eq!(first, [0.0, 3.0, 1.0, 2.0, 4.0]);
}

#[test]
fn fragmented_av() {
    let bytes = data("frag.mp4");
    let (tracks, samples) = push_chunks(&bytes, &[bytes.len()]);
    assert_eq!(tracks.len(), 2);
    let v = track(&tracks, TrackKind::Video);
    let a = track(&tracks, TrackKind::Audio);
    check_video(v, "4d");
    check_audio(a);
    let vs = of(&samples, v.id);
    check_video_samples(&vs);
    // Tempos do ffprobe -show_packets: 0, 0.123242, 0.223242, ...
    for (i, s) in vs.iter().enumerate() {
        let want = if i == 0 {
            0.0
        } else {
            0.023242 + i as f64 * 0.1
        };
        assert!((s.dts - want).abs() < 1e-6, "dts {i} = {}", s.dts);
        assert_eq!(s.pts, s.dts);
    }
    let au = of(&samples, a.id);
    check_audio_samples(&au);
    assert_eq!(au[0].dts, 0.0);

    // Pedaços de qualquer tamanho dão exatamente as mesmas amostras.
    for sizes in [&[1][..], &[7], &[333], &[5, 1, 4096, 13, 2]] {
        let (t2, s2) = push_chunks(&bytes, sizes);
        assert_eq!(t2, tracks);
        assert_eq!(s2, samples, "pedaços {sizes:?}");
    }

    // demux_file no fragmentado dá as mesmas amostras por faixa.
    let (t3, s3) = demux_file(&bytes).unwrap();
    assert_eq!(t3, tracks);
    for id in [v.id, a.id] {
        assert_eq!(of(&s3, id), of(&samples, id));
    }
}

#[test]
fn fragmented_bframes() {
    let bytes = data("frag_video_bf.mp4");
    let (tracks, samples) = push_chunks(&bytes, &[1000]);
    assert_eq!(tracks.len(), 1);
    check_video(&tracks[0], "64");
    let vs = of(&samples, tracks[0].id);
    check_video_samples(&vs);
    // Sem edit list no MSE: pts começa em 0,2 (atraso dos quadros B), dts em 0.
    assert_eq!(vs[0].dts, 0.0);
    assert!(vs.iter().all(|s| s.pts >= s.dts - 1e-9));
    let mut pts: Vec<f64> = vs.iter().map(|s| s.pts).collect();
    pts.sort_by(f64::total_cmp);
    for (i, p) in pts.iter().enumerate() {
        assert!((p - (0.2 + i as f64 * 0.1)).abs() < 1e-9, "pts {i} = {p}");
    }
}

#[test]
fn fragmented_audio_only() {
    let bytes = data("frag_audio.mp4");
    let (tracks, samples) = push_chunks(&bytes, &[7]);
    assert_eq!(tracks.len(), 1);
    check_audio(&tracks[0]);
    check_audio_samples(&of(&samples, tracks[0].id));
}

/// Caixas de nível superior: (tipo, início, fim).
fn top_boxes(b: &[u8]) -> Vec<([u8; 4], usize, usize)> {
    let mut v = Vec::new();
    let mut p = 0;
    while p + 8 <= b.len() {
        let n = u32::from_be_bytes(b[p..p + 4].try_into().unwrap()) as usize;
        v.push((b[p + 4..p + 8].try_into().unwrap(), p, p + n));
        p += n;
    }
    v
}

#[test]
fn reset_drops_partial_fragment() {
    let bytes = data("frag.mp4");
    let boxes = top_boxes(&bytes);
    let moofs: Vec<_> = boxes.iter().filter(|b| &b.0 == b"moof").collect();
    assert!(moofs.len() >= 3);
    let init_end = moofs[0].1;
    let (f1, f2) = (moofs[0].1, moofs[1].1);
    let f3 = moofs[2].1;

    let mut p = FragmentedParser::new();
    let ev = p.push(&bytes[..init_end]).unwrap();
    assert!(matches!(&ev[..], [Event::Init(t)] if t.len() == 2));
    // Metade do primeiro fragmento (moof inteiro, mdat pela metade), depois abort().
    let mid = (f1 + f2) / 2;
    assert!(p.push(&bytes[f1..mid]).unwrap().is_empty());
    p.reset();
    assert_eq!(p.tracks().len(), 2);
    // O segundo fragmento inteiro sai normalmente.
    let ev = p.push(&bytes[f2..f3]).unwrap();
    let [Event::Samples(s)] = &ev[..] else {
        panic!("{ev:?}")
    };
    let (_, all) = demux_file(&bytes).unwrap();
    let mut want: Vec<_> = all
        .into_iter()
        .filter(|x| s.iter().any(|y| y.track_id == x.track_id && y.dts == x.dts))
        .collect();
    want.sort_by(|a, b| {
        (a.track_id, a.dts)
            .partial_cmp(&(b.track_id, b.dts))
            .unwrap()
    });
    let mut got = s.clone();
    got.sort_by(|a, b| {
        (a.track_id, a.dts)
            .partial_cmp(&(b.track_id, b.dts))
            .unwrap()
    });
    assert!(!got.is_empty());
    assert_eq!(got, want);
    assert!(got.iter().any(|x| x.keyframe));
}

#[test]
fn moof_and_mdat_in_separate_pushes() {
    let bytes = data("frag.mp4");
    let boxes = top_boxes(&bytes);
    let mut p = FragmentedParser::new();
    let mut n = 0;
    for (k, s, e) in boxes {
        let ev = p.push(&bytes[s..e]).unwrap();
        if &k == b"moof" {
            assert!(ev.is_empty());
        }
        for e in ev {
            if let Event::Samples(v) = e {
                n += v.len();
            }
        }
    }
    assert_eq!(n, 108);
}

#[test]
fn reinit_on_new_moov() {
    let bytes = data("frag_audio.mp4");
    let boxes = top_boxes(&bytes);
    let init_end = boxes.iter().find(|b| &b.0 == b"moov").unwrap().2;
    let mut p = FragmentedParser::new();
    let mut inits = 0;
    for _ in 0..2 {
        for e in p.push(&bytes).unwrap() {
            inits += usize::from(matches!(e, Event::Init(_)));
        }
    }
    assert_eq!(inits, 2);
    assert!(p.push(&bytes[..init_end]).is_ok());
}

#[test]
fn moof_without_init_is_error() {
    let bytes = data("frag.mp4");
    let moof = top_boxes(&bytes)
        .into_iter()
        .find(|b| &b.0 == b"moof")
        .unwrap();
    let mut p = FragmentedParser::new();
    assert!(p.push(&bytes[moof.1..]).is_err());
}

#[test]
fn annexb_round_trip() {
    let (tracks, samples) = demux_file(&data("prog.mp4")).unwrap();
    let v = track(&tracks, TrackKind::Video);
    let cfg = parse_avcc(&v.avcc).unwrap();
    for s in of(&samples, v.id) {
        let mut out = vec![0xAA];
        assert!(to_annexb(&s.data, cfg.nal_length_size, &mut out));
        assert_eq!(out[0], 0xAA);
        // Volta para AVCC separando pelos códigos de início (o x264 não
        // gera 00 00 00 01 dentro de um NAL, graças à prevenção de emulação).
        let body = &out[1..];
        assert_eq!(&body[..4], &[0, 0, 0, 1]);
        let mut starts = Vec::new();
        for i in 0..body.len() - 3 {
            if body[i..i + 4] == [0, 0, 0, 1] {
                starts.push(i);
            }
        }
        starts.push(body.len());
        let mut back = Vec::new();
        let mut types = Vec::new();
        for w in starts.windows(2) {
            let nal = &body[w[0] + 4..w[1]];
            types.push(nal[0] & 0x1f);
            back.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            back.extend_from_slice(nal);
        }
        assert_eq!(back, s.data);
        assert_eq!(types.contains(&5), s.keyframe, "IDR {types:?}");
    }
    // Amostra malformada: falha e não mexe na saída.
    let mut out = vec![1, 2];
    assert!(!to_annexb(&[0, 0, 0, 9, 1], 4, &mut out));
    assert_eq!(out, [1, 2]);
    assert!(!to_annexb(&[0, 0], 3, &mut out));
}

/// Gerador pseudoaleatório simples (sem dependências).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

#[test]
fn malformed_input_never_panics() {
    let mut rng = Lcg(42);
    for name in ["prog.mp4", "frag.mp4", "prog_bf.mp4", "frag_audio.mp4"] {
        let bytes = data(name);
        // Truncado em vários pontos.
        for cut in (0..bytes.len()).step_by(41) {
            let _ = demux_file(&bytes[..cut]);
            let mut p = FragmentedParser::new();
            let _ = p.push(&bytes[..cut]);
        }
        // Bytes trocados ao acaso.
        for _ in 0..300 {
            let mut b = bytes.clone();
            for _ in 0..1 + rng.next() % 8 {
                let i = (rng.next() as usize) % b.len();
                b[i] = rng.next() as u8;
            }
            let _ = demux_file(&b);
            let mut p = FragmentedParser::new();
            let _ = p.push(&b);
            let mut p = FragmentedParser::new();
            for c in b.chunks(97) {
                if p.push(c).is_err() {
                    p.reset();
                }
            }
        }
    }
}

#[test]
fn odd_box_sizes() {
    // Tamanho 1 = 64 bits: um `free` com largesize é pulado.
    let mut b = vec![0, 0, 0, 1];
    b.extend_from_slice(b"free");
    b.extend_from_slice(&20u64.to_be_bytes());
    b.extend_from_slice(&[9, 9, 9, 9]);
    let mut p = FragmentedParser::new();
    assert!(p.push(&b).unwrap().is_empty());
    // Depois dele o fluxo segue normal.
    let bytes = data("frag_audio.mp4");
    let ev = p.push(&bytes).unwrap();
    assert!(matches!(ev[0], Event::Init(_)));
    // Tamanho 0 (até o fim) num fluxo é erro; largesize menor que o cabeçalho também.
    assert!(FragmentedParser::new().push(b"\0\0\0\0moov").is_err());
    let mut bad = vec![0, 0, 0, 1];
    bad.extend_from_slice(b"moov");
    bad.extend_from_slice(&3u64.to_be_bytes());
    assert!(FragmentedParser::new().push(&bad).is_err());
    assert!(demux_file(&bad).is_err());
    // Tamanho absurdo num moov: erro, sem tentar alocar.
    let mut huge = vec![0xff, 0xff, 0xff, 0xff];
    huge.extend_from_slice(b"moov");
    assert!(FragmentedParser::new().push(&huge).is_err());
    assert!(demux_file(&huge).is_err());
    // Caixa ignorada enorme é descartada aos poucos, sem guardar.
    let mut p = FragmentedParser::new();
    let mut skip = vec![0x7f, 0xff, 0xff, 0xff];
    skip.extend_from_slice(b"skip");
    assert!(p.push(&skip).unwrap().is_empty());
    assert!(p.push(&[0u8; 4096]).unwrap().is_empty());
    assert!(demux_file(&[]).is_err());
    assert!(demux_file(b"\0\0\0\x08ftyp").is_err());
}
