//! O índice de um arquivo lido aos poucos ([`FileIndex`], [`webm`]) contra
//! arquivos reais do ffmpeg (ver `demux.rs`), e o que ele pede à rede:
//!
//! ```text
//! faststart.mp4: 4 s de H.264 (30 q/s) e AAC, com o moov no começo
//! curto.webm:    $V $A -t 4 -c:v libvpx -b:v 60k -g 10 -c:a libvorbis
//!                -b:a 32k -cluster_time_limit 1000 -shortest
//! ```

use rush_media::{demux_file, webm, FileIndex, Progress, TrackKind};

fn data(name: &str) -> Vec<u8> {
    let p = format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
}

/// Monta o índice só com o que ele pedir; devolve também os pedidos.
fn build(b: &[u8], total: bool) -> (FileIndex, Vec<(u64, u64)>) {
    let mut ix = FileIndex::new();
    let mut asked: Vec<(u64, u64)> = Vec::new();
    loop {
        let have = asked.clone();
        let read = |p: u64, n: usize| {
            let ok = have.iter().any(|r| r.0 <= p && p + n as u64 <= r.0 + r.1);
            ok.then(|| b[p as usize..p as usize + n].to_vec())
        };
        let end = total.then_some(b.len() as u64);
        match ix.advance(end, &read).expect("índice") {
            Progress::Need(p, n) => {
                assert!(p + n <= b.len() as u64, "pediu além do fim");
                asked.push((p, n));
            }
            Progress::Grew => {}
            Progress::Done => return (ix, asked),
        }
    }
}

#[test]
fn the_index_points_to_the_same_samples_the_demuxer_reads() {
    for name in [
        "prog.mp4",
        "prog_bf.mp4",
        "faststart.mp4",
        "frag.mp4",
        "frag_video_bf.mp4",
        "frag_audio.mp4",
    ] {
        let b = data(name);
        let (ix, _) = build(&b, true);
        let (tracks, samples) = demux_file(&b).unwrap();
        assert_eq!(ix.tracks.len(), tracks.len(), "{name}");
        for t in &ix.tracks {
            let want: Vec<_> = samples.iter().filter(|s| s.track_id == t.info.id).collect();
            assert_eq!(t.samples.len(), want.len(), "{name}");
            for (a, w) in t.samples.iter().zip(want) {
                assert_eq!(&b[a.offset as usize..a.end_offset() as usize], &w.data[..]);
                assert!((a.pts() - w.pts).abs() < 1e-5 && (a.dts - w.dts).abs() < 1e-9);
                assert_eq!(a.keyframe, w.keyframe, "{name}");
            }
        }
        let d = ix.duration().unwrap();
        let want = if name == "faststart.mp4" { 4.0 } else { 2.0 };
        assert!((d - want).abs() < 0.25, "{name}: {d}");
    }
}

#[test]
fn the_media_data_is_skipped_to_find_the_header_at_the_end() {
    let b = data("prog.mp4");
    let (_, asked) = build(&b, true);
    let bytes: u64 = asked.iter().map(|r| r.1).sum();
    let moov = b.windows(4).position(|w| w == b"moov").unwrap() as u64 - 4;
    assert!(asked.iter().any(|r| r.0 == moov), "{asked:?}");
    assert!(bytes < b.len() as u64 - moov + 100, "leu o mdat: {asked:?}");
}

#[test]
fn buffered_follows_the_bytes_that_arrived() {
    let b = data("faststart.mp4");
    let (ix, _) = build(&b, true);
    let all = |_: usize| true;
    let n = b.len() as u64;
    assert!(ix.buffered(&[], all).is_empty());
    let full = ix.buffered(&[(0, n)], all);
    assert_eq!(full.len(), 1);
    assert!(full.end().unwrap() >= 3.99, "{full:?}");
    // Metade do arquivo: um pedaço do começo, menor que o todo.
    let half = ix.buffered(&[(0, n / 2)], all);
    assert_eq!(half.len(), 1);
    let e = half.end().unwrap();
    assert!(e > 0.1 && e < 3.9, "{half:?}");
    // Um buraco no meio aparece.
    let hole = ix.buffered(&[(0, n / 2), (n * 3 / 4, n)], all);
    assert_eq!(hole.len(), 2, "{hole:?}");
}

#[test]
fn seeking_starts_at_a_keyframe() {
    let (ix, _) = build(&data("prog_bf.mp4"), true);
    let v = &ix.tracks[0];
    assert_eq!(v.info.kind, TrackKind::Video);
    let i = v.seek(1.3);
    assert!(v.samples[i].keyframe && v.samples[i].pts() <= 1.3);
    assert!(v.samples[i].pts() >= 0.7);
    assert_eq!(v.seek(0.0), 0);
}

/// Arquivos cortados e bytes trocados: erro ou menos amostras, nunca pânico
/// nem laço sem fim.
#[test]
fn broken_files_do_not_hang_or_panic() {
    for name in ["prog.mp4", "faststart.mp4", "frag.mp4", "curto.webm"] {
        let whole = data(name);
        for cut in (0..whole.len()).step_by(97) {
            for flip in [false, true] {
                let mut b = whole.clone();
                match flip {
                    true => b[cut] ^= 0xff,
                    false => b.truncate(cut),
                }
                let read = |p: u64, n: usize| {
                    let a = usize::try_from(p).ok()?;
                    b.get(a..a.checked_add(n)?).map(<[u8]>::to_vec)
                };
                let mut ix = FileIndex::new();
                for _ in 0..200 {
                    match ix.advance(Some(b.len() as u64), &read) {
                        Ok(Progress::Grew) => {}
                        _ => break,
                    }
                }
                if let Ok(h) = webm::header(&mut |p, n| read(p, n)) {
                    h.seek(2.0, &mut |p, n| read(p, n));
                }
            }
        }
    }
}

#[test]
fn webm_header_and_the_point_to_start_from() {
    let b = data("curto.webm");
    let mut far = 0;
    let mut read = |p: u64, n: usize| {
        far = far.max(p + n as u64);
        b.get(p as usize..p as usize + n).map(<[u8]>::to_vec)
    };
    let h = webm::header(&mut read).unwrap();
    assert_eq!(h.video, Some((64, 36)));
    assert!(h.audio);
    assert!((h.duration.unwrap() - 4.0).abs() < 0.1, "{h:?}");
    assert!((h.fps.unwrap() - 10.0).abs() < 0.1, "{h:?}");
    // Só o começo do arquivo.
    assert!(far <= h.data + 12, "{far} {h:?}");
    let mut read = |p: u64, n: usize| b.get(p as usize..p as usize + n).map(<[u8]>::to_vec);
    assert_eq!(h.seek(0.0, &mut read), h.data);
    let at = h.seek(2.5, &mut read);
    assert!(at > h.data);
    assert_eq!(&b[at as usize..at as usize + 4], b"\x1f\x43\xb6\x75");
    // Sem o índice, do começo.
    assert_eq!(h.seek(2.5, &mut |_, _| None), h.data);
}
