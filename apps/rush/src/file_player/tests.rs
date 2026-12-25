use super::*;
use crate::media_net::tests::Fake;
use rush_ipc::MediaStateMsg;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

type Told = Arc<Mutex<Vec<MediaStateMsg>>>;

struct Run {
    p: FilePlayer,
    net: Arc<Fake>,
    told: Told,
    frames: Arc<Mutex<Vec<Instant>>>,
}

fn data(name: &str) -> Vec<u8> {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/rush-media/tests/data/"
    );
    std::fs::read(format!("{dir}{name}")).unwrap()
}

/// Um WAV mudo de `secs` segundos (16 kB por segundo).
fn wav(secs: u32) -> Vec<u8> {
    let n = secs * 16_000;
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + n).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1, 0, 1, 0]);
    b.extend(8000u32.to_le_bytes());
    b.extend(16_000u32.to_le_bytes());
    b.extend([2, 0, 16, 0]);
    b.extend(b"data");
    b.extend(n.to_le_bytes());
    b.resize(b.len() + n as usize, 0);
    b
}

fn run(f: Fake, metadata_only: bool) -> Run {
    let net = Arc::new(f);
    let (told, frames) = (Told::default(), Arc::<Mutex<Vec<Instant>>>::default());
    let (t, fr) = (told.clone(), frames.clone());
    let load = MediaLoadMsg {
        url: "https://a.test/v".into(),
        load: 7,
        metadata_only,
        ..MediaLoadMsg::default()
    };
    let mut p = FilePlayer::new(1, load, net.clone(), move |m| match m {
        ToRenderer::MediaState(s) => t.lock().unwrap().push(s),
        ToRenderer::MediaFrame { .. } => fr.lock().unwrap().push(Instant::now()),
        _ => {}
    });
    p.handle(MediaCommandKind::SetVolume {
        volume: 0.0,
        muted: true,
    });
    Run {
        p,
        net,
        told,
        frames,
    }
}

impl Run {
    fn last(&self) -> MediaStateMsg {
        self.told.lock().unwrap().last().unwrap().clone()
    }

    fn until(&mut self, what: &str, ok: impl Fn(&MediaStateMsg) -> bool) -> MediaStateMsg {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let w = self.p.step().min(Duration::from_millis(5));
            let s = self.last();
            if ok(&s) {
                return s;
            }
            assert!(Instant::now() < end, "não chegou a {what}: {s:?}");
            std::thread::sleep(w);
        }
    }

    fn sent(&self) -> usize {
        self.net.sent.load(Ordering::Relaxed)
    }
}

#[test]
fn it_plays_long_before_the_file_ends() {
    // 60 s de som que levariam uns 10 s para chegar.
    for ranged in [true, false] {
        let mut f = Fake::new(wav(60), ranged);
        f.kind = "audio/wav";
        f.rate = 100_000;
        let total = f.body.len();
        let mut r = run(f, false);
        r.p.handle(MediaCommandKind::Play);
        let t = Instant::now();
        let s = r.until("tocar", |s| s.current_time > 0.2);
        assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
        assert!(r.sent() < total / 2, "esperou {} bytes", r.sent());
        assert!((s.duration - 60.0).abs() < 0.1, "{}", s.duration);
        assert!(s.ready_state >= 3 && !s.paused && !s.error);
        let file = s.file.unwrap();
        assert_eq!((file.load, file.loading), (7, true));
        // `buffered` acompanha o que chegou.
        let end = file.buffered.last().unwrap().1;
        assert!(end > 0.5 && end < 40.0, "{end}");
    }
}

#[test]
fn mp4_shows_a_frame_with_part_of_the_file() {
    let mut f = Fake::new(data("faststart.mp4"), true);
    f.rate = 10_000;
    let total = f.body.len();
    let mut r = run(f, false);
    let s = r.until("ter um quadro", |s| s.ready_state >= 2);
    assert!(r.sent() < total, "esperou o arquivo inteiro");
    assert_eq!(r.frames.lock().unwrap().len(), 1);
    assert!(s.duration.is_finite() && s.file.unwrap().size.is_some());
}

#[test]
fn an_index_at_the_end_is_fetched_first_when_the_server_allows() {
    for ranged in [true, false] {
        let mut r = run(Fake::new(data("prog.mp4"), ranged), false);
        r.p.handle(MediaCommandKind::Play);
        let s = r.until("o fim", |s| s.ended);
        assert!((s.current_time - s.duration).abs() < 0.2, "{s:?}");
        // De novo, do começo.
        r.p.handle(MediaCommandKind::Play);
        r.until("recomeçar", |s| {
            !s.ended && s.current_time > 0.05 && s.current_time < 0.5
        });
    }
}

#[test]
fn running_out_of_data_stops_the_clock_and_plays_again() {
    // Chega na metade da velocidade em que toca.
    let mut f = Fake::new(wav(4), true);
    f.kind = "audio/wav";
    f.rate = 8_000;
    let mut r = run(f, false);
    r.p.handle(MediaCommandKind::Play);
    r.until("tocar", |s| s.current_time > 0.1 && s.ready_state >= 3);
    let s = r.until("faltar", |s| s.ready_state == 2);
    assert!(!s.paused && !s.ended && !s.error);
    let at = s.current_time;
    let t = Instant::now();
    r.until("nada", |_| t.elapsed() > Duration::from_millis(300));
    assert!((r.last().current_time - at).abs() < 0.05);
    r.until("voltar", |s| {
        s.ready_state >= 3 && s.current_time > at + 0.1
    });
    r.until("o fim", |s| s.ended);
}

#[test]
fn a_seek_past_what_came_asks_for_that_part() {
    let mut f = Fake::new(wav(600), true);
    f.kind = "audio/wav";
    f.rate = 200_000;
    let mut r = run(f, false);
    r.p.handle(MediaCommandKind::Play);
    r.until("tocar", |s| s.current_time > 0.1);
    r.p.handle(MediaCommandKind::Seek { time_secs: 500.0 });
    let s = r.last();
    assert_eq!(s.file.map(|f| (f.seeks, f.seeking)), Some((1, true)));
    let s = r.until("chegar lá", |s| {
        s.current_time > 500.1 && s.file.as_ref().is_some_and(|f| !f.seeking)
    });
    assert!(s.current_time < 502.0);
    assert!(r.sent() < r.net.body.len() / 2, "baixou o meio");
    assert_eq!(s.file.unwrap().buffered.len(), 2);
}

#[test]
fn metadata_only_waits_for_play_to_download_the_rest() {
    let mut f = Fake::new(wav(1200), true);
    f.kind = "audio/wav";
    f.rate = 20_000_000;
    let total = f.body.len();
    let mut r = run(f, true);
    let s = r.until("os metadados", |s| s.ready_state >= 1);
    assert!((s.duration - 1200.0).abs() < 0.1);
    let s = r.until("parar de baixar", |s| {
        s.ready_state == 4 && !s.file.as_ref().unwrap().loading
    });
    assert!(s.paused);
    let few = r.sent();
    assert!(few < total / 10, "{few}");
    r.p.handle(MediaCommandKind::Play);
    r.until("baixar mais", |s| s.current_time > 0.3);
    assert!(r.sent() > few);
}

#[test]
fn errors_say_what_went_wrong() {
    // Não abre; não é mídia; a rede cai no meio e não volta.
    let mut gone = Fake::new(b"nao achei isso aqui".to_vec(), true);
    gone.twist = |_, r| r.status = 404;
    let mut broken = Fake::new(wav(30), false);
    broken.kind = "audio/wav";
    broken.cut = 40_000;
    broken.twist = |n, r| {
        if n > 0 {
            r.status = 500;
        }
    };
    for (f, code) in [
        (gone, 4),
        (Fake::new(vec![b'x'; 4000], true), 4),
        (broken, 2),
    ] {
        let mut r = run(f, false);
        r.p.handle(MediaCommandKind::Play);
        let s = r.until("o erro", |s| s.error);
        assert_eq!(s.file.unwrap().failure, code);
        assert!(s.paused);
    }
}

#[test]
fn webm_plays_its_sound_and_knows_its_size() {
    let mut f = Fake::new(data("curto.webm"), true);
    f.kind = "video/webm";
    let mut r = run(f, false);
    r.p.handle(MediaCommandKind::Play);
    let s = r.until("tocar", |s| s.current_time > 0.2);
    assert!(s.duration.is_finite() && s.ready_state >= 3);
    r.p.handle(MediaCommandKind::Seek { time_secs: 0.5 });
    r.until("o fim", |s| s.ended);
}
