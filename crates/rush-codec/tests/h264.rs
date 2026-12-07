//! Decodificação H.264 de ponta a ponta pelo Media Foundation.
//!
//! O fixture `clip.h264` é Annex B com delimitadores de unidade de acesso
//! (testsrc2 160x90, 10 quadros a 10 fps, High, 2 quadros B, GOP 5), gerado
//! com:
//!
//! ```text
//! ffmpeg -f lavfi -i testsrc2=size=160x90:rate=10 -t 1 -c:v libx264 -profile:v high \
//!        -bf 2 -g 5 -pix_fmt yuv420p -x264-params aud=1 clip.mp4
//! ffmpeg -i clip.mp4 -c:v copy -bsf:v h264_mp4toannexb -f h264 clip.h264
//! ffprobe -select_streams v -show_entries packet=pts_time -of csv=p=0 clip.mp4 > clip.pts
//! ffmpeg -i clip.h264 -frames:v 1 -vf crop=160:88:0:0,format=rgb24,scale=20:11:flags=area \
//!        -f rawvideo -pix_fmt rgb24 first_20x11.rgb
//! ```
//!
//! `clip.pts` tem o instante de apresentação de cada unidade, na ordem de
//! decodificação; `first_20x11.rgb` é o primeiro quadro (decodificado pelo
//! ffmpeg) reduzido por média de blocos 8x8.
#![cfg(windows)]

use rush_codec::{h264_available, H264Decoder, VideoFrame};

const CLIP: &[u8] = include_bytes!("data/clip.h264");
const PTS: &str = include_str!("data/clip.pts");
const FIRST_20X11: &[u8] = include_bytes!("data/first_20x11.rgb");

/// Divide Annex B em NALs (sem os códigos de início).
fn split_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut nals = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = starts.get(k + 1).map_or(data.len(), |&n| n - 3);
        // Tira o zero extra de um código de início de 4 bytes.
        while e > s && data[e - 1] == 0 {
            e -= 1;
        }
        nals.push(&data[s..e]);
    }
    nals
}

struct Stream {
    avcc: Vec<u8>,
    /// (amostra AVCC com prefixo de 4 bytes, pts, chave)
    samples: Vec<(Vec<u8>, f64, bool)>,
}

/// Monta o avcC e as amostras AVCC como um demuxer de MP4 entregaria.
fn load_stream() -> Stream {
    let nals = split_nals(CLIP);
    let mut sps = None;
    let mut pps = None;
    let mut units: Vec<Vec<&[u8]>> = Vec::new();
    for nal in nals {
        match nal[0] & 0x1f {
            9 => units.push(Vec::new()),
            7 => sps = Some(nal),
            8 => pps = Some(nal),
            _ => match units.last_mut() {
                Some(unit) => unit.push(nal),
                None => units.push(vec![nal]),
            },
        }
    }
    // O SEI antes do primeiro delimitador vira uma unidade própria: junta com
    // a seguinte.
    if units.len() > 1 && units[0].iter().all(|n| n[0] & 0x1f == 6) {
        let first = units.remove(0);
        let mut merged = first;
        merged.extend(units[0].iter().copied());
        units[0] = merged;
    }
    let sps = sps.expect("SPS");
    let pps = pps.expect("PPS");
    let mut avcc = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
    avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(sps);
    avcc.push(1);
    avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(pps);

    let pts: Vec<f64> = PTS.lines().map(|l| l.trim().parse().unwrap()).collect();
    assert_eq!(units.len(), pts.len(), "unidades de acesso x pts");
    let samples = units
        .into_iter()
        .zip(pts)
        .map(|(unit, pts)| {
            let key = unit.iter().any(|n| n[0] & 0x1f == 5);
            let mut sample = Vec::new();
            for nal in unit {
                sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                sample.extend_from_slice(nal);
            }
            (sample, pts, key)
        })
        .collect();
    Stream { avcc, samples }
}

fn decode_all(dec: &mut H264Decoder, stream: &Stream) -> Vec<VideoFrame> {
    let mut frames = Vec::new();
    for (sample, pts, key) in &stream.samples {
        frames.extend(dec.decode(sample, *pts, *key).expect("decode"));
    }
    frames.extend(dec.flush());
    frames
}

fn assert_increasing(frames: &[VideoFrame]) {
    for pair in frames.windows(2) {
        assert!(
            pair[1].pts > pair[0].pts,
            "pts fora de ordem: {} depois de {}",
            pair[1].pts,
            pair[0].pts
        );
    }
}

#[test]
fn decodes_clip_with_b_frames() {
    assert!(h264_available());
    let stream = load_stream();
    assert_eq!(stream.samples.len(), 10);
    let mut dec = H264Decoder::with_low_latency(&stream.avcc, true).expect("H264Decoder");
    assert!(!dec.hardware());
    // Baixa latência: os quadros saem durante a decodificação, não só no
    // esvaziamento final.
    let mut frames = Vec::new();
    for (sample, pts, key) in &stream.samples {
        frames.extend(dec.decode(sample, *pts, *key).expect("decode"));
    }
    assert!(
        frames.len() >= 7,
        "só {} quadros antes do flush",
        frames.len()
    );
    frames.extend(dec.flush());
    assert_eq!(frames.len(), 10);
    for f in &frames {
        assert_eq!((f.width, f.height), (160, 90));
        assert_eq!(f.rgba.len(), 160 * 90 * 4);
        assert!(f.rgba.chunks_exact(4).all(|p| p[3] == 255));
    }
    assert_increasing(&frames);
    assert!((frames[0].pts - 0.0).abs() < 1e-6);
    assert!((frames[9].pts - 0.9).abs() < 1e-6);

    // Cores: média de blocos 8x8 contra a referência do ffmpeg.
    let first = &frames[0];
    let mut diff = [0u64; 3];
    for by in 0..11 {
        for bx in 0..20 {
            let mut sum = [0u32; 3];
            for y in by * 8..by * 8 + 8 {
                for x in bx * 8..bx * 8 + 8 {
                    let p = &first.rgba[(y * 160 + x) * 4..];
                    for c in 0..3 {
                        sum[c] += p[c] as u32;
                    }
                }
            }
            let r = &FIRST_20X11[(by * 20 + bx) * 3..];
            for c in 0..3 {
                let mean = (sum[c] + 32) / 64;
                diff[c] += (mean as i32 - r[c] as i32).unsigned_abs() as u64;
            }
        }
    }
    for (c, d) in diff.iter().enumerate() {
        let mad = *d as f64 / 220.0;
        assert!(mad < 6.0, "canal {c}: diferença média {mad:.2}");
    }
}

#[test]
fn scales_output_and_survives_reset() {
    let stream = load_stream();
    let mut dec = H264Decoder::new(&stream.avcc).unwrap();
    dec.set_max_output(80, 80);
    let frames = decode_all(&mut dec, &stream);
    assert_eq!(frames.len(), 10);
    for f in &frames {
        assert_eq!((f.width, f.height), (80, 45));
        assert_eq!(f.rgba.len(), 80 * 45 * 4);
    }
    assert_increasing(&frames);

    // Busca para o segundo GOP: reset, depois só a partir do quadro chave.
    dec.reset();
    dec.set_max_output(0, 0);
    let mut after = Vec::new();
    // Amostras não chave antes de um quadro chave são ignoradas.
    let (s, p, k) = &stream.samples[1];
    assert!(!k);
    assert!(dec.decode(s, *p, *k).unwrap().is_empty());
    for (s, p, k) in &stream.samples[5..] {
        after.extend(dec.decode(s, *p, *k).unwrap());
    }
    after.extend(dec.flush());
    assert_eq!(after.len(), 5);
    assert_eq!((after[0].width, after[0].height), (160, 90));
    assert!((after[0].pts - 0.5).abs() < 1e-6);
    assert_increasing(&after);
}

#[test]
fn rejects_bad_config() {
    assert!(H264Decoder::new(&[]).is_err());
    assert!(H264Decoder::new(&[1, 0x64, 0, 0x1f, 0xff, 0xe0, 0]).is_err());
}

#[test]
fn decoder_is_send() {
    fn is_send<T: Send>() {}
    is_send::<H264Decoder>();
    let stream = load_stream();
    // Criado numa thread, usado em outra.
    let dec = H264Decoder::new(&stream.avcc).unwrap();
    let frames = std::thread::spawn(move || {
        let mut dec = dec;
        decode_all(&mut dec, &stream).len()
    })
    .join()
    .unwrap();
    assert_eq!(frames, 10);
}

/// Mede decodificação + conversão de um clipe maior. Não roda por padrão:
/// `RUSH_CODEC_BENCH=caminho.h264 cargo test --release -p rush-codec --test h264 -- --ignored --nocapture`
/// (Annex B com delimitadores de unidade, `-bf 0`, para os pts saírem na
/// ordem de decodificação).
#[test]
#[ignore]
fn bench_from_env() {
    // Só a conversão: NV12 1920x1080 (alocado 1920x1088) → RGBA.
    let (w, h) = (1920usize, 1080usize);
    let luma: Vec<u8> = (0..w * 1088).map(|i| (i * 7 % 251) as u8).collect();
    let chroma: Vec<u8> = (0..w * 544).map(|i| (i * 13 % 241) as u8).collect();
    let src = rush_codec::Nv12 {
        y: &luma,
        y_stride: w,
        uv: &chroma,
        uv_stride: w,
        width: w,
        height: h,
    };
    for (dw, dh) in [(1920, 1080), (1280, 720), (640, 360)] {
        let reps = 20;
        let start = std::time::Instant::now();
        for _ in 0..reps {
            let out = rush_codec::nv12_to_rgba(&src, rush_codec::YuvMatrix::Bt709, false, dw, dh);
            assert!(out.is_some());
        }
        let ms = start.elapsed().as_secs_f64() * 1e3 / reps as f64;
        println!("conversão 1920x1080 → {dw}x{dh}: {ms:.2} ms");
    }
    let Ok(path) = std::env::var("RUSH_CODEC_BENCH") else {
        return;
    };
    let data = std::fs::read(&path).unwrap();
    let nals = split_nals(&data);
    let mut sps = None;
    let mut pps = None;
    let mut units: Vec<Vec<&[u8]>> = Vec::new();
    for nal in nals {
        match nal[0] & 0x1f {
            9 => units.push(Vec::new()),
            7 => sps = Some(nal),
            8 => pps = Some(nal),
            _ => match units.last_mut() {
                Some(unit) => unit.push(nal),
                None => units.push(vec![nal]),
            },
        }
    }
    let (sps, pps) = (sps.unwrap(), pps.unwrap());
    let mut avcc = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1];
    avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(sps);
    avcc.push(1);
    avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(pps);
    let samples: Vec<(Vec<u8>, bool)> = units
        .into_iter()
        .filter(|u| !u.is_empty())
        .map(|unit| {
            let key = unit.iter().any(|n| n[0] & 0x1f == 5);
            let mut s = Vec::new();
            for nal in unit {
                s.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                s.extend_from_slice(nal);
            }
            (s, key)
        })
        .collect();
    for (label, max, low_latency) in [
        ("nativo, vazão", (0, 0), false),
        ("reduzido a 1280x720, vazão", (1280, 720), false),
        ("nativo, baixa latência", (0, 0), true),
        ("reduzido a 1280x720, baixa latência", (1280, 720), true),
    ] {
        let mut dec = H264Decoder::with_low_latency(&avcc, low_latency).unwrap();
        dec.set_max_output(max.0, max.1);
        let start = std::time::Instant::now();
        let mut n = 0;
        let mut size = (0, 0);
        for (i, (s, key)) in samples.iter().enumerate() {
            for f in dec.decode(s, i as f64 / 30.0, *key).unwrap() {
                size = (f.width, f.height);
                n += 1;
            }
        }
        n += dec.flush().len();
        let el = start.elapsed();
        println!(
            "{label}: {n} quadros {}x{} em {:.1} ms ({:.2} ms/quadro)",
            size.0,
            size.1,
            el.as_secs_f64() * 1e3,
            el.as_secs_f64() * 1e3 / n as f64
        );
    }
}
