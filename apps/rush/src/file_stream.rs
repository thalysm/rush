//! Formatos que não são MP4 com H.264, para o [`FilePlayer`]: MP3, WAV,
//! FLAC e o som do WebM pelo `symphonia`; o vídeo do WebM e de outros MP4
//! pelo `ffmpeg`, se há um instalado ([`crate::video`]).
//!
//! Quem decodifica fica em threads que leem o arquivo como se estivesse no
//! disco e esperam o que falta ([`Reader`]); o que elas produzem passa por
//! canais curtos, então ninguém corre muito à frente do que toca.
//!
//! [`FilePlayer`]: crate::file_player::FilePlayer

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rush_ipc::MseSampleMsg;
use rush_media::webm;
use symphonia::core::io::MediaSource;

use crate::file_player::{Plan, Source, PROBE, SLOT_HEAD};
use crate::media::MediaDecoder;
use crate::media_net::{Fail, NetFile, Reader};
use crate::mse_player::MsePlayer;
use crate::video::{self, Film, Input};

/// Som decodificado à frente do relógio (s).
const LOAD: f64 = 2.5;
/// Pedaços de som no canal.
const PIECES: usize = 32;
/// Faixa de som no player.
const KEY: u32 = 1;
/// Parado este tempo, o `ffmpeg` sai (volta ao tocar).
const REST: Duration = Duration::from_secs(4);
/// Maior arquivo que se baixa inteiro para o disco.
const MAX_DISK: u64 = 1 << 30;

/// O que a thread do som conta.
enum Sound {
    Open {
        rate: u32,
        channels: u16,
        duration: Option<f64>,
    },
    Pcm {
        at: f64,
        frames: Vec<i16>,
    },
    End,
    /// Não há som que se decodifique.
    Mute,
}

/// O que as duas leituras têm em comum.
#[derive(Clone)]
enum Form {
    /// Só som, do jeito que o `symphonia` descobrir (o tipo ajuda).
    Audio(String),
    WebM,
    /// Um formato (nome no `ffmpeg`) que só abre inteiro: baixa para o disco
    /// e toca de lá.
    Whole(&'static str),
}

/// Arquivo temporário: some com o último dono.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// O arquivo inteiro no disco e o vídeo que há nele.
type Whole = (Arc<Temp>, Option<video::VideoInfo>);

pub struct StreamSource {
    id: u32,
    form: Form,
    stop: Arc<AtomicBool>,
    sound: Option<Receiver<Sound>>,
    film: Option<Film>,
    /// Já saiu algum quadro do `ffmpeg`.
    framed: bool,
    /// Desde quando faltam quadros.
    dry: Option<Instant>,
    info: Option<video::VideoInfo>,
    header: Option<Receiver<Option<webm::Header>>>,
    disk: Option<Receiver<Option<Whole>>>,
    temp: Option<Arc<Temp>>,
    /// Já se sabe se há som e vídeo?
    sound_known: bool,
    film_known: bool,
    has_sound: bool,
    duration: Option<f64>,
    /// Fim do som que já está no player e se é o último.
    sound_end: f64,
    sound_done: bool,
    film_done: bool,
    /// De onde se está tocando desde a última busca.
    from: f64,
    paused_at: Option<Instant>,
    failure: Option<Fail>,
}

impl StreamSource {
    pub fn new(id: u32, net: &NetFile, kind: &str, head: &[u8]) -> Self {
        if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
            let mut s = Self::blank(id, Form::WebM);
            let mut r = net.reader(PROBE, &s.stop);
            s.header = work("rush-media-webm", move |tx| {
                let h = webm::header(&mut |p, n| r.exact(p, n)).ok();
                let _ = tx.send(h);
            });
            return s;
        }
        if head.starts_with(b"OggS") {
            return Self::whole(id, net, "ogg");
        }
        let mut s = Self::blank(id, Form::Audio(kind.to_string()));
        s.film_known = true;
        s.film_done = true;
        s.listen(net, 0.0);
        s
    }

    /// Um MP4 sem H.264 nem AAC que sirvam.
    pub fn other_mp4(id: u32, net: &NetFile, film: bool) -> Self {
        if film {
            return Self::whole(id, net, "mov");
        }
        Self::new(id, net, "audio/mp4", &[])
    }

    fn blank(id: u32, form: Form) -> Self {
        StreamSource {
            id,
            form,
            stop: Arc::default(),
            sound: None,
            film: None,
            framed: false,
            dry: None,
            info: None,
            header: None,
            disk: None,
            temp: None,
            sound_known: false,
            film_known: false,
            has_sound: false,
            duration: None,
            sound_end: 0.0,
            sound_done: false,
            film_done: false,
            from: 0.0,
            paused_at: None,
            failure: None,
        }
    }

    fn whole(id: u32, net: &NetFile, format: &'static str) -> Self {
        let mut s = Self::blank(id, Form::Whole(format));
        let r = net.reader(u64::MAX, &s.stop);
        s.disk = work("rush-media-disco", move |tx| {
            let got = to_disk(id, r).map(|t| {
                let info = video::probe(&t.0, format);
                (Arc::new(t), info)
            });
            let _ = tx.send(got);
        });
        s
    }

    /// (Re)começa o som em `at`.
    fn listen(&mut self, net: &NetFile, at: f64) {
        let stop = Arc::clone(&self.stop);
        let form = self.form.clone();
        let temp = self.temp.clone();
        let mut r = net.reader(PROBE, &stop);
        self.sound = work("rush-media-som", move |tx| {
            let opened = match (&form, temp) {
                (Form::Audio(kind), _) => open_audio(Box::new(r), kind, at),
                (Form::WebM, _) => webm::header(&mut |p, n| r.exact(p, n))
                    .ok()
                    .and_then(|h| Splice::new(r, &h, at))
                    .and_then(|s| MediaDecoder::open(Box::new(s), "webm").ok()),
                (Form::Whole(_), Some(t)) => std::fs::File::open(&t.0)
                    .ok()
                    .and_then(|f| open_audio(Box::new(f), "", at)),
                (Form::Whole(_), None) => None,
            };
            play_sound(opened, at, &tx);
        });
    }

    /// (Re)começa o vídeo em `at`.
    fn watch(&mut self, net: &NetFile, at: f64) {
        self.film = None;
        self.dry = None;
        let Some(info) = self.info else { return };
        let stop = Arc::default();
        let input = match (&self.temp, &self.form) {
            (Some(t), Form::Whole(format)) => Input::File(t.0.clone(), format),
            _ => {
                let mut r = net.reader(PROBE, &stop);
                Input::Pipe(Box::new(move |out: &mut dyn Write| {
                    let h = webm::header(&mut |p, n| r.exact(p, n)).ok();
                    if let Some(mut s) = h.and_then(|h| Splice::new(r, &h, at)) {
                        let _ = io::copy(&mut s, out);
                    }
                }))
            }
        };
        self.film = Film::start(self.id, input, at, info, stop);
        self.film_done = self.film.is_none();
    }

    /// O que as threads do cabeçalho e do disco descobriram.
    fn learn(&mut self, net: &NetFile, m: &mut MsePlayer) {
        let mut opened = false;
        if let Some(h) = self.header.as_ref().and_then(answer) {
            self.header = None;
            let Some(h) = h else {
                return self.failure = Some(Fail::Source);
            };
            self.duration = h.duration;
            self.info = h.video.map(|(w, hgt)| video::VideoInfo::new(w, hgt, h.fps));
            (self.sound_known, self.sound_done) = (!h.audio, !h.audio);
            opened = true;
        }
        if let Some(d) = self.disk.as_ref().and_then(answer) {
            self.disk = None;
            let Some((temp, info)) = d else {
                return self.failure = Some(Fail::Source);
            };
            self.temp = Some(temp);
            self.duration = info.map(|i| i.duration).filter(|d| d.is_finite());
            self.info = info;
            opened = true;
        }
        if !opened {
            return;
        }
        self.film_known = true;
        self.film_done = self.info.is_none();
        if self.info.is_some() {
            m.raw_video();
        }
        if !self.sound_done {
            self.listen(net, self.from);
        }
        self.watch(net, self.from);
    }

    fn hear(&mut self, net: &NetFile, m: &mut MsePlayer, at: f64) {
        let mut batch = Vec::new();
        while !self.sound_done && self.sound_end < at + LOAD {
            let msg = match self.sound.as_ref().map(Receiver::try_recv) {
                Some(Ok(s)) => s,
                Some(Err(TryRecvError::Disconnected)) => Sound::End,
                Some(Err(TryRecvError::Empty)) | None => break,
            };
            match msg {
                Sound::Open {
                    rate,
                    channels,
                    duration,
                } => {
                    if !self.sound_known {
                        m.raw_audio(KEY, rate, channels);
                        (self.sound_known, self.has_sound) = (true, true);
                        self.duration = self.duration.or(duration);
                    }
                }
                Sound::Pcm { at, frames } => {
                    let (rate, ch) = m.raw_format().unwrap_or((1, 1));
                    let n = frames.len() / usize::from(ch.max(1));
                    let duration = n as f64 / f64::from(rate.max(1));
                    self.sound_end = at + duration;
                    batch.push(MseSampleMsg {
                        key: KEY,
                        pts: at,
                        dts: at,
                        duration,
                        keyframe: true,
                        data: frames.iter().flat_map(|s| s.to_le_bytes()).collect(),
                        enc: None,
                    });
                }
                // A rede falhou no meio: não é o fim (ver `lead`).
                Sound::End if net.status().error.is_some() => self.sound = None,
                Sound::End => self.sound_done = true,
                Sound::Mute => (self.sound_known, self.sound_done) = (true, true),
            }
        }
        if !batch.is_empty() {
            m.samples(batch);
        }
    }
}

impl Source for StreamSource {
    fn feed(&mut self, net: &NetFile, m: &mut MsePlayer, at: f64, plan: &Plan) {
        self.learn(net, m);
        net.read_ahead(match (plan.eager, &self.form) {
            (_, Form::Whole(_)) => u64::MAX,
            (true, _) => plan.ahead,
            (false, _) => PROBE,
        });
        self.hear(net, m, at);
        if self.ready() {
            net.forget(SLOT_HEAD);
        }
        // Parado há um tempo, o vídeo não precisa de um processo à espera.
        if m.playing() {
            self.paused_at = None;
            if self.film.is_none() && !self.film_done && self.info.is_some() {
                self.watch(net, at);
            }
        } else if m.painted() && self.film.is_some() {
            let since = *self.paused_at.get_or_insert_with(Instant::now);
            if since.elapsed() > REST {
                self.film = None;
            }
        }
        while m.wants_frame() {
            let Some(f) = self.film.as_ref() else { break };
            match f.next() {
                Ok(frame) => {
                    self.framed = true;
                    m.push_frame(frame, f.step());
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.film_done = net.status().error.is_none();
                    break;
                }
            }
        }
        if self.film_done && !self.framed && self.info.take().is_some() {
            // Sem `ffmpeg`, ou um vídeo que ele não abre: fica o som.
            m.no_video();
        }
        if self.info.is_none() || self.film_done || m.frames_end() > at + 0.01 {
            self.dry = None;
        } else if self.film.is_some() {
            self.dry.get_or_insert_with(Instant::now);
        }
        if self.ready() && !self.has_sound && self.info.is_none() {
            self.failure = Some(Fail::Source);
        }
        m.trim(at - 1.0);
        let sound = self.sound_known && self.sound_done;
        m.set_ends(sound, self.ready() && sound && self.film_done);
    }

    fn seek(&mut self, net: &NetFile, m: &mut MsePlayer, t: f64) {
        self.from = t;
        self.sound_end = t;
        self.paused_at = None;
        if !self.film_known {
            // O cabeçalho ainda vem: começa de `t` quando ele chegar.
            return;
        }
        self.stop.store(true, Ordering::Relaxed);
        self.stop = Arc::default();
        self.film = None;
        if self.has_sound || !self.sound_known {
            self.sound_done = false;
            self.listen(net, t);
        }
        if self.info.is_some() {
            m.raw_video();
            self.watch(net, t);
        }
    }

    fn ready(&self) -> bool {
        self.sound_known && self.film_known
    }

    fn lead(&self, m: &MsePlayer, at: f64) -> f64 {
        if !self.ready() {
            return 0.0;
        }
        let sound = match self.sound_done {
            true => f64::INFINITY,
            false => (self.sound_end - at).max(0.0),
        };
        // Poucos quadros esperam no player: basta haver o próximo.
        let late = |t: Instant| t.elapsed() > Duration::from_millis(200);
        match self.info {
            Some(_) if !self.film_done && (!m.painted() || self.dry.is_some_and(late)) => 0.0,
            _ => sound,
        }
    }

    fn duration(&self) -> Option<f64> {
        self.duration
    }

    /// Pelos bytes, como se o arquivo fosse uniforme: estes formatos não
    /// dizem onde cada tempo está sem ler tudo.
    fn buffered(&self, net: &NetFile, duration: f64) -> Vec<(f64, f64)> {
        let total = net.status().total.filter(|t| *t > 0);
        let Some(total) = total.filter(|_| duration.is_finite() && self.ready()) else {
            return Vec::new();
        };
        let at = |b: u64| b as f64 / total as f64 * duration;
        net.stored().iter().map(|r| (at(r.0), at(r.1))).collect()
    }

    fn size(&self) -> Option<(u32, u32)> {
        self.info.map(|i| i.natural)
    }

    fn failure(&self) -> Option<Fail> {
        self.failure
    }
}

impl Drop for StreamSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Uma thread que responde por um canal curto.
fn work<T: Send + 'static>(
    name: &str,
    f: impl FnOnce(SyncSender<T>) + Send + 'static,
) -> Option<Receiver<T>> {
    let (tx, rx) = sync_channel(PIECES);
    let t = std::thread::Builder::new().name(name.into());
    t.spawn(move || f(tx)).ok()?;
    Some(rx)
}

/// A resposta única de um [`work`]; a thread que morreu vale por `None`.
fn answer<T>(rx: &Receiver<Option<T>>) -> Option<Option<T>> {
    match rx.try_recv() {
        Ok(v) => Some(v),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(None),
    }
}

fn open_audio(src: Box<dyn MediaSource>, kind: &str, at: f64) -> Option<MediaDecoder> {
    let mut d = MediaDecoder::open(src, kind).ok()?;
    if at > 0.0 {
        // Sem poder pular (nem faixas nem o arquivo inteiro), lê até lá.
        let _ = d.seek(at);
    }
    Some(d)
}

/// Decodifica até o fim, até ninguém mais ouvir ou até a leitura parar.
fn play_sound(d: Option<MediaDecoder>, from: f64, tx: &SyncSender<Sound>) {
    let Some(mut d) = d else {
        let _ = tx.send(Sound::Mute);
        return;
    };
    let mut next = f64::NAN;
    let mut opened = false;
    while let Ok(Some((said, pcm))) = d.next_pcm_chunk() {
        if !opened {
            // Só depois do primeiro pedaço se sabe quantos canais há.
            opened = true;
            let open = Sound::Open {
                rate: d.sample_rate,
                channels: d.channels.min(2),
                duration: Some(d.duration_secs).filter(|d| d.is_finite() && *d > 0.0),
            };
            if tx.send(open).is_err() {
                return;
            }
        }
        let ch = usize::from(d.channels.max(1));
        // O WebM arredonda os tempos (e dá o mesmo a pacotes juntos): sem um
        // salto de verdade, um pedaço começa onde o outro acabou.
        let at = match (said - next).abs() < 0.1 {
            true => next,
            false => said,
        };
        let secs = (pcm.len() / ch) as f64 / f64::from(d.sample_rate.max(1));
        next = at + secs;
        if at + secs <= from {
            continue;
        }
        let frames = match ch {
            1 | 2 => pcm,
            _ => pcm.chunks_exact(ch).flat_map(|f| [f[0], f[1]]).collect(),
        };
        if tx.send(Sound::Pcm { at, frames }).is_err() {
            return;
        }
    }
    let _ = tx.send(if opened { Sound::End } else { Sound::Mute });
}

/// O cabeçalho de um WebM seguido dos dados a partir de um tempo: um
/// arquivo que começa ali.
struct Splice {
    r: Reader,
    /// O que ainda falta entregar do cabeçalho.
    head: io::Cursor<Vec<u8>>,
}

impl Splice {
    fn new(mut r: Reader, h: &webm::Header, at: f64) -> Option<Splice> {
        // Sem poder pular, ir ao índice (no fim) seria baixar tudo: vem do
        // começo e o que é antes de `at` não toca.
        let from = match r.span() {
            Some(_) => h.seek(at, &mut |p, n| r.exact(p, n)),
            None => h.data,
        };
        let head = r.exact(0, usize::try_from(h.data).ok()?)?;
        io::Seek::seek(&mut r, io::SeekFrom::Start(from)).ok()?;
        Some(Splice {
            r,
            head: io::Cursor::new(head),
        })
    }
}

impl Read for Splice {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.head.read(buf)? {
            0 => self.r.read(buf),
            n => Ok(n),
        }
    }
}

impl io::Seek for Splice {
    fn seek(&mut self, _: io::SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "só em frente"))
    }
}

impl MediaSource for Splice {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

/// Copia o arquivo para o disco enquanto chega.
fn to_disk(id: u32, r: Reader) -> Option<Temp> {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let name = format!("rush-media-{}-{id}-{n}.bin", std::process::id());
    let t = Temp(std::env::temp_dir().join(name));
    let mut f = std::fs::File::create(&t.0).ok()?;
    let got = io::copy(&mut r.take(MAX_DISK + 1), &mut f).ok()?;
    (got > 0 && got <= MAX_DISK).then_some(t)
}
