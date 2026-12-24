//! Decodificação de mídia em Rust puro (`symphonia`) e reprodução de áudio
//! no processo do navegador (`rush_sys::WaveOut` / fallback silencioso).

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rush_engine::ResourceLoader;
use rush_ipc::{MediaCommandKind, MediaStateMsg, ToRenderer};
use rush_sys::WaveOut;

use crate::video::{self, VideoDecoder, VideoFrame};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// Resultado da decodificação completa de um fluxo de áudio.
#[cfg(test)]
#[derive(Clone, Debug)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_secs: f64,
    pub samples: Vec<i16>,
}

/// Decodificador de áudio em Rust puro usando `symphonia`.
pub struct MediaDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_secs: f64,
    sample_buf: Option<SampleBuffer<i16>>,
}

impl MediaDecoder {
    /// Abre e sonda um fluxo de mídia em memória.
    pub fn open(bytes: Vec<u8>, hint_str: Option<&str>) -> Result<Self, String> {
        let mut hint = Hint::new();
        if let Some(h) = hint_str {
            let low = h.to_ascii_lowercase();
            if low.contains("wav") || low.contains("wave") {
                hint.with_extension("wav");
            } else if low.contains("mp3") || low.contains("mpeg") {
                hint.with_extension("mp3");
            } else if low.contains("aac") || low.contains("mp4") || low.contains("m4a") {
                hint.with_extension("m4a");
            } else if low.contains("ogg") || low.contains("vorbis") {
                hint.with_extension("ogg");
            } else if low.contains("flac") {
                hint.with_extension("flac");
            } else if low.contains("webm") || low.contains("matroska") || low.contains("mkv") {
                hint.with_extension("mkv");
            }
        }

        let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("probe failed: {e}"))?;

        let format = probed.format;
        // Um MP4/WebM de vídeo costuma anunciar a faixa de vídeo primeiro.
        // Escolher a primeira faixa não-nula faria `codec init failed` e o
        // `<video>` inteiro cairia no `error`. Probamos cada faixa com o
        // registro de codecs e ficamos com a primeira que realmente decorna
        // (hoje, apenas áudio; quadros de vídeo ainda não são pintados).
        let mut chosen = None;
        for track in format.tracks().iter().cloned() {
            if track.codec_params.codec == CODEC_TYPE_NULL {
                continue;
            }
            if let Ok(decoder) = symphonia::default::get_codecs()
                .make(&track.codec_params, &DecoderOptions::default())
            {
                chosen = Some((track, decoder));
                break;
            }
        }
        let (track, decoder) = chosen.ok_or_else(|| "no supported audio track".to_string())?;

        let track_id = track.id;
        let sample_rate = track.codec_params.sample_rate.unwrap_or(44_100);
        let channels = track
            .codec_params
            .channels
            .map_or(2, |c| c.count().clamp(1, 8) as u16);

        let duration_secs = match (track.codec_params.n_frames, track.codec_params.time_base) {
            (Some(frames), Some(tb)) => {
                let t = tb.calc_time(frames);
                t.seconds as f64 + t.frac
            }
            (Some(frames), None) if sample_rate > 0 => frames as f64 / sample_rate as f64,
            _ => f64::NAN,
        };

        Ok(MediaDecoder {
            format,
            decoder,
            track_id,
            sample_rate,
            channels,
            duration_secs,
            sample_buf: None,
        })
    }

    /// Decodifica o próximo pacote de áudio em amostras PCM `i16` intercaladas.
    /// Retorna `Ok(None)` no fim do fluxo.
    pub fn next_pcm_chunk(&mut self) -> Result<Option<Vec<i16>>, String> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(ref e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(None);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(e) => return Err(format!("read packet failed: {e}")),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    let capacity = decoded.capacity() as u64;
                    let recreate = self.sample_buf.as_ref().map_or(true, |b| {
                        b.capacity() < decoded.frames() * spec.channels.count()
                    });
                    if recreate {
                        self.sample_buf = Some(SampleBuffer::<i16>::new(capacity, spec));
                    }
                    if let Some(buf) = self.sample_buf.as_mut() {
                        buf.copy_interleaved_ref(decoded);
                        return Ok(Some(buf.samples().to_vec()));
                    }
                }
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(SymphoniaError::IoError(ref e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(None);
                }
                Err(e) => return Err(format!("decode failed: {e}")),
            }
        }
    }

    /// Reposiciona o decodificador para `time_secs`.
    pub fn seek(&mut self, time_secs: f64) -> Result<(), String> {
        let t = if time_secs.is_finite() && time_secs >= 0.0 {
            time_secs
        } else {
            0.0
        };
        let secs = t.trunc() as u64;
        let frac = t - (secs as f64);
        self.format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::new(secs, frac),
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| format!("seek failed: {e}"))?;
        self.decoder.reset();
        Ok(())
    }

    /// Decodifica todo o áudio em memória (útil para testes e validação).
    #[cfg(test)]
    pub fn decode_all(bytes: Vec<u8>, hint_str: Option<&str>) -> Result<DecodedAudio, String> {
        let mut dec = Self::open(bytes, hint_str)?;
        let mut samples = Vec::new();
        while let Some(chunk) = dec.next_pcm_chunk()? {
            samples.extend_from_slice(&chunk);
        }
        let frames = samples.len() / dec.channels.max(1) as usize;
        let duration_secs = if dec.duration_secs.is_finite() && dec.duration_secs > 0.0 {
            dec.duration_secs
        } else if dec.sample_rate > 0 {
            frames as f64 / dec.sample_rate as f64
        } else {
            0.0
        };
        Ok(DecodedAudio {
            sample_rate: dec.sample_rate,
            channels: dec.channels,
            duration_secs,
            samples,
        })
    }
}

/// Quem manda mensagens ao renderer de fora da thread que lê o IPC.
type SendFn = Arc<dyn Fn(ToRenderer) + Send + Sync>;

/// Gerencia players de mídia no processo do navegador (um por `<audio>`/`<video>`).
pub struct MediaManager {
    players: Mutex<HashMap<u32, Sender<MediaCommandKind>>>,
    /// Som da aba (silenciar, quem está tocando).
    audio: Arc<crate::tab_audio::TabAudio>,
    /// Os CDMs da EME das páginas deste renderer (`MediaKeys`): atendem os
    /// pedidos da página e decifram para os players.
    cdm: Arc<Mutex<rush_cdm::host::CdmHost>>,
    /// O `Host::id` da aba (a sobreposição dos vídeos protegidos é por aba).
    host: std::sync::atomic::AtomicU64,
    /// Para respostas da EME que saem de outra thread (ver
    /// [`MediaManager::set_cdm_notify`]).
    cdm_send: Mutex<Option<SendFn>>,
}

impl MediaManager {
    /// Gerenciador com o som da aba próprio (testes).
    #[cfg(test)]
    pub fn new() -> Arc<Self> {
        Self::with_audio(Arc::default())
    }

    pub fn with_audio(audio: Arc<crate::tab_audio::TabAudio>) -> Arc<Self> {
        #[allow(unused_mut)]
        let mut registry = rush_cdm::Registry::with_platform();
        // PlayReady pelo Media Foundation (caminho protegido).
        #[cfg(windows)]
        crate::playready::register(&mut registry);
        Arc::new(Self {
            players: Mutex::new(HashMap::new()),
            audio,
            cdm: Arc::new(Mutex::new(rush_cdm::host::CdmHost::new(registry))),
            host: std::sync::atomic::AtomicU64::new(0),
            cdm_send: Mutex::new(None),
        })
    }

    /// O `Host::id` da aba servida (para a sobreposição do vídeo protegido).
    pub fn set_host(&self, id: u64) {
        self.host.store(id, std::sync::atomic::Ordering::Relaxed);
    }

    /// Para CDMs que respondem depois (eventos de threads do sistema, como
    /// o PlayReady): quando um avisa, as respostas pendentes saem por
    /// `send` (numa thread curta, para não segurar travas do CDM).
    pub fn set_cdm_notify(self: &Arc<Self>, send: impl Fn(ToRenderer) + Send + Sync + 'static) {
        let me = Arc::downgrade(self);
        let send: SendFn = Arc::new(send);
        if let Ok(mut s) = self.cdm_send.lock() {
            *s = Some(Arc::clone(&send));
        }
        let notify: rush_cdm::Notify = Arc::new(move || {
            let me = me.clone();
            let send = Arc::clone(&send);
            let _ = thread::Builder::new()
                .name("rush-cdm-aviso".into())
                .spawn(move || {
                    let Some(m) = me.upgrade() else { return };
                    let replies = match m.cdm.lock() {
                        Ok(mut h) => h.poll(),
                        Err(_) => return,
                    };
                    for r in replies {
                        send(ToRenderer::Cdm(r));
                    }
                });
        });
        if let Ok(mut h) = self.cdm.lock() {
            h.set_notify(notify);
        }
    }

    /// Um pedido de EME da página; devolve as respostas e os eventos.
    pub fn handle_cdm(&self, req: rush_ipc::CdmRequest) -> Vec<rush_ipc::CdmReply> {
        #[cfg(windows)]
        if crate::playready::log_on() {
            if let rush_ipc::CdmRequest::Access { key_system, .. } = &req {
                eprintln!("[eme] a página pediu {key_system}");
            }
        }
        // O PlayReady pergunta ao Media Foundation, que bloqueia (muito, na
        // primeira individualização): numa thread, com a resposta saindo
        // por `cdm_send`, para não parar a leitura do IPC (rede, quadros).
        #[cfg(windows)]
        if crate::playready::is_slow(&req) {
            let send = self.cdm_send.lock().ok().and_then(|s| s.clone());
            if let Some(send) = send {
                let host = Arc::clone(&self.cdm);
                let _ = thread::Builder::new()
                    .name("rush-cdm-acesso".into())
                    .spawn(move || {
                        for r in slow_cdm_request(&host, req) {
                            send(ToRenderer::Cdm(r));
                        }
                    });
                return Vec::new();
            }
        }
        match self.cdm.lock() {
            Ok(mut h) => h.handle(req),
            Err(_) => Vec::new(),
        }
    }

    pub fn handle_command(
        &self,
        id: u32,
        cmd: MediaCommandKind,
        loader: &Arc<dyn ResourceLoader>,
        send_state: &(impl Fn(ToRenderer) + Send + Sync + Clone + 'static),
    ) {
        if matches!(cmd, MediaCommandKind::Dispose) {
            if let Ok(mut map) = self.players.lock() {
                if let Some(tx) = map.remove(&id) {
                    let _ = tx.send(MediaCommandKind::Dispose);
                }
            }
            return;
        }
        let tx = {
            let mut map = match self.players.lock() {
                Ok(m) => m,
                Err(_) => return,
            };
            if let Some(existing) = map.get(&id) {
                existing.clone()
            } else {
                let (tx, rx) = mpsc::channel();
                map.insert(id, tx.clone());
                let loader = Arc::clone(loader);
                let send = send_state.clone();
                let audio = Arc::clone(&self.audio);
                let cdm = Arc::clone(&self.cdm);
                let host = self.host.load(std::sync::atomic::Ordering::Relaxed);
                thread::Builder::new()
                    .name(format!("rush-media-{id}"))
                    .spawn(move || run_player_thread(id, host, rx, loader, cdm, send, audio))
                    .ok();
                tx
            }
        };
        let _ = tx.send(cmd);
    }
}

/// Atende numa thread um pedido que pode bloquear (acesso ou criação de
/// `MediaKeys` do PlayReady). O acesso não segura a trava do host (outros
/// pedidos da página seguem enquanto o sistema responde).
#[cfg(windows)]
fn slow_cdm_request(
    host: &Mutex<rush_cdm::host::CdmHost>,
    req: rush_ipc::CdmRequest,
) -> Vec<rush_ipc::CdmReply> {
    use rush_ipc::{CdmReply, CdmRequest};
    match req {
        CdmRequest::Access {
            req,
            key_system,
            configs,
        } => {
            let Some(registry) = host.lock().ok().map(|h| h.registry().clone()) else {
                return Vec::new();
            };
            let r = rush_cdm::Configuration::parse_list(&configs)
                .and_then(|c| registry.request_access(&key_system, &c));
            vec![match r {
                Ok(c) => CdmReply::Done {
                    req,
                    value: rush_ipc::eme::CdmValue::Text(c.to_json()),
                },
                Err(error) => CdmReply::Failed { req, error },
            }]
        }
        other => match host.lock() {
            Ok(mut h) => h.handle(other),
            Err(_) => Vec::new(),
        },
    }
}

/// Abre um MP4 progressivo no player de amostras se ele tiver vídeo
/// H.264 (o áudio sozinho continua no symphonia).
pub(crate) fn progressive_mp4(
    id: u32,
    body: &[u8],
    send: impl Fn(ToRenderer) + Send + 'static,
) -> Option<crate::mse_player::MsePlayer> {
    let (tracks, samples) = rush_media::demux_file(body).ok()?;
    let usable = |t: &rush_media::TrackInfo| {
        rush_media::codecs::mse_supported(&format!("video/mp4; codecs=\"{}\"", t.codec))
    };
    if !tracks
        .iter()
        .any(|t| t.kind == rush_media::TrackKind::Video && usable(t))
    {
        return None;
    }
    let duration = tracks
        .iter()
        .filter_map(|t| t.duration)
        .reduce(f64::max)
        .unwrap_or(f64::INFINITY);
    let msgs = tracks
        .iter()
        .filter(|t| usable(t))
        .map(|t| {
            let video = t.kind == rush_media::TrackKind::Video;
            rush_ipc::MseTrackMsg {
                key: t.id,
                video,
                codec: t.codec.clone(),
                config: if video { t.avcc.clone() } else { t.asc.clone() },
                width: t.width,
                height: t.height,
                sample_rate: t.sample_rate,
                channels: t.channels,
            }
        })
        .collect();
    let mut m = crate::mse_player::MsePlayer::new(id, send);
    // Antes das amostras: o primeiro aviso à página já leva a duração.
    m.handle(MediaCommandKind::MseDuration(duration));
    m.handle(MediaCommandKind::MseTracks(msgs));
    m.handle(MediaCommandKind::MseSamples(
        samples
            .into_iter()
            .map(|s| rush_ipc::MseSampleMsg {
                key: s.track_id,
                pts: s.pts,
                dts: s.dts,
                duration: s.duration,
                keyframe: s.keyframe,
                data: s.data,
                enc: None,
            })
            .collect(),
    ));
    m.handle(MediaCommandKind::MseEnd(true));
    Some(m)
}

/// O que muda a velocidade do som; `None` na normal.
fn new_stretch(dec: Option<&MediaDecoder>, rate: f64) -> Option<crate::stretch::Stretch> {
    let dec = dec.filter(|_| rate != 1.0)?;
    let ch = dec.channels.max(1) as usize;
    Some(crate::stretch::Stretch::new(dec.sample_rate, ch, rate))
}

fn run_player_thread(
    id: u32,
    #[cfg_attr(not(windows), allow(unused_variables))] host: u64,
    rx: Receiver<MediaCommandKind>,
    loader: Arc<dyn ResourceLoader>,
    cdm_host: Arc<Mutex<rush_cdm::host::CdmHost>>,
    send: impl Fn(ToRenderer) + Clone + Send + 'static,
    audio: Arc<crate::tab_audio::TabAudio>,
) {
    let send_frames = {
        let send = send.clone();
        move |f: VideoFrame| {
            send(ToRenderer::MediaFrame {
                id: f.id,
                w: f.width,
                h: f.height,
                rgba: f.rgba,
            })
        }
    };
    let mut decoder: Option<MediaDecoder> = None;
    let mut rate: f64 = 1.0;
    let mut stretch: Option<crate::stretch::Stretch> = None;
    let mut wave_out: Option<WaveOut> = None;
    let mut video_player: Option<VideoDecoder> = None;
    let mut video_path: Option<std::path::PathBuf> = None;
    let mut playing = false;
    let mut ended = false;
    let mut volume: f32 = 1.0;
    let mut muted = false;
    // Silenciar pela aba: conferido a cada volta (o laço gira rápido
    // enquanto toca; parado, nada sai mesmo).
    let mut tab_muted = audio.muted();
    let mut current_time: f64 = 0.0;
    let mut duration: f64 = f64::NAN;
    let mut ready_state: u8 = 0;
    let mut error = false;
    let mut last_emit = Instant::now();
    // Elemento tocando de um `MediaSource` (MSE): outro player.
    let mut mse: Option<crate::mse_player::MsePlayer> = None;
    // CDM do `MediaKeys` do elemento (EME), que vale também para um
    // `MediaSource` ligado depois.
    let mut cdm: Option<rush_cdm::host::SharedCdm> = None;
    // Caminho protegido (PlayReady): o `MediaSource` toca no Media Engine do
    // sistema; os comandos vão para ele.
    #[cfg(windows)]
    let mut protected: Option<crate::protected_media::ProtectedSession> = None;
    #[cfg(windows)]
    let system_cdm = |c: &Option<rush_cdm::host::SharedCdm>| {
        c.as_ref()
            .and_then(|c| crate::playready::system_cdm(&mut **rush_cdm::host::lock(c)))
    };

    let emit = |ready_state: u8,
                duration: f64,
                current_time: f64,
                playing: bool,
                ended: bool,
                error: bool| {
        send(ToRenderer::MediaState(MediaStateMsg {
            id,
            ready_state,
            duration,
            current_time,
            paused: !playing,
            ended,
            error,
            waiting_for_key: false,
        }));
    };

    loop {
        let tm = audio.muted();
        if tm != tab_muted {
            tab_muted = tm;
            if let Some(w) = wave_out.as_mut() {
                w.set_volume(if muted || tab_muted { 0.0 } else { volume });
            }
            if let Some(m) = mse.as_mut() {
                m.set_tab_muted(tab_muted);
            }
        }
        let cmd = if let Some(m) = mse.as_mut() {
            let wait = m.step();
            match rx.recv_timeout(wait) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else if playing {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };

        #[cfg(windows)]
        let cmd = match cmd {
            Some(MediaCommandKind::ProtectedOpen) => {
                // O que tocava antes sai; o sistema assume o `MediaSource`.
                mse = None;
                playing = false;
                wave_out = None;
                decoder = None;
                if let Some(v) = video_player.as_mut() {
                    v.dispose();
                }
                video_player = None;
                if let Some(p) = video_path.take() {
                    video::remove_temp_file(&p);
                }
                // O anterior sai antes (ele tira o registro da sobreposição,
                // que é por elemento, ao terminar).
                drop(protected.take());
                protected = Some(crate::protected_media::ProtectedSession::start(
                    id,
                    host,
                    system_cdm(&cdm),
                    volume,
                    muted,
                    send.clone(),
                ));
                continue;
            }
            Some(c) if protected.is_some() => match c {
                // Outra fonte, ou o fim do elemento: o caminho protegido
                // acaba e o comando segue como sempre.
                MediaCommandKind::Load { .. }
                | MediaCommandKind::MseOpen
                | MediaCommandKind::Dispose => {
                    protected = None;
                    Some(c)
                }
                MediaCommandKind::SetMediaKeys(keys) => {
                    cdm = keys.and_then(|k| cdm_host.lock().ok().and_then(|h| h.instance(k)));
                    if let Some(p) = protected.as_ref() {
                        p.set_media_keys(system_cdm(&cdm));
                    }
                    continue;
                }
                MediaCommandKind::SetVolume {
                    volume: v,
                    muted: m,
                } => {
                    volume = v.clamp(0.0, 1.0);
                    muted = m;
                    if let Some(p) = protected.as_ref() {
                        p.command(MediaCommandKind::SetVolume { volume, muted });
                    }
                    continue;
                }
                c => {
                    if let Some(p) = protected.as_ref() {
                        p.command(c);
                    }
                    continue;
                }
            },
            c => c,
        };
        let cmd = match cmd {
            Some(MediaCommandKind::MseOpen) => {
                playing = false;
                wave_out = None;
                decoder = None;
                if let Some(v) = video_player.as_mut() {
                    v.dispose();
                }
                video_player = None;
                if let Some(p) = video_path.take() {
                    video::remove_temp_file(&p);
                }
                let mut m = crate::mse_player::MsePlayer::new(id, send.clone());
                m.set_tab_muted(tab_muted);
                m.handle(MediaCommandKind::SetPlaybackRate(rate));
                if cdm.is_some() {
                    m.set_cdm(cdm.clone());
                }
                mse = Some(m);
                continue;
            }
            Some(MediaCommandKind::SetMediaKeys(keys)) => {
                cdm = keys.and_then(|k| cdm_host.lock().ok().and_then(|h| h.instance(k)));
                if let Some(m) = mse.as_mut() {
                    m.set_cdm(cdm.clone());
                }
                continue;
            }
            Some(MediaCommandKind::Load { url }) => {
                mse = None;
                Some(MediaCommandKind::Load { url })
            }
            Some(MediaCommandKind::Dispose) if mse.is_some() => break,
            Some(c) => match mse.as_mut() {
                Some(m) => {
                    m.handle(c);
                    continue;
                }
                None => Some(c),
            },
            None if mse.is_some() => continue,
            None => None,
        };
        if let Some(cmd) = cmd {
            match cmd {
                MediaCommandKind::Dispose => {
                    if let Some(v) = video_player.as_mut() {
                        v.dispose();
                    }
                    if let Some(p) = video_path.take() {
                        video::remove_temp_file(&p);
                    }
                    break;
                }
                MediaCommandKind::Load { url } => {
                    playing = false;
                    ended = false;
                    current_time = 0.0;
                    duration = f64::NAN;
                    ready_state = 0;
                    error = false;
                    wave_out = None;
                    decoder = None;
                    if let Some(v) = video_player.as_mut() {
                        v.dispose();
                    }
                    video_player = None;
                    if let Some(p) = video_path.take() {
                        video::remove_temp_file(&p);
                    }
                    if let Ok(res) = loader.fetch_subresource(&url) {
                        // MP4 com H.264/AAC: nosso demuxer e o mesmo player
                        // do MSE (sem processo externo).
                        if let Some(mut m) = progressive_mp4(id, &res.body, send.clone()) {
                            m.set_tab_muted(tab_muted);
                            m.set_volume(volume, muted);
                            m.handle(MediaCommandKind::SetPlaybackRate(rate));
                            mse = Some(m);
                            continue;
                        }
                        let hint = if !res.content_type.is_empty() {
                            res.content_type.as_str()
                        } else {
                            url.as_str()
                        };
                        let frames = video::temp_media_file(id, &url, &res.content_type, &res.body)
                            .and_then(|p| video::probe(&p).map(|info| (p, info)));
                        if let Some((path, info)) = frames {
                            if info.duration.is_finite() && info.duration > 0.0 {
                                duration = duration.max(info.duration);
                            }
                            ready_state = 4;
                            video_player = Some(VideoDecoder::start(
                                id,
                                path.clone(),
                                info,
                                send_frames.clone(),
                            ));
                            video_path = Some(path);
                        }
                        match MediaDecoder::open(res.body, Some(hint)) {
                            Ok(dec) => {
                                duration = dec.duration_secs;
                                ready_state = 4;
                                wave_out = WaveOut::open(dec.sample_rate, dec.channels).ok();
                                if let Some(w) = wave_out.as_mut() {
                                    w.set_volume(if muted || tab_muted { 0.0 } else { volume });
                                }
                                decoder = Some(dec);
                                stretch = new_stretch(decoder.as_ref(), rate);
                            }
                            Err(_) => {
                                // Um arquivo só de vídeo não tem faixa de
                                // áudio: isso não é erro se os quadros foram
                                // iniciados.
                                error = video_player.is_none();
                            }
                        }
                    } else {
                        error = true;
                    }
                    if ready_state > 0 && duration.is_nan() {
                        // O arquivo não diz quanto dura.
                        duration = f64::INFINITY;
                    }
                    emit(ready_state, duration, current_time, playing, ended, error);
                    last_emit = Instant::now();
                }
                MediaCommandKind::Play => {
                    if decoder.is_some() || video_player.is_some() {
                        if ended {
                            if let Some(dec) = decoder.as_mut() {
                                let _ = dec.seek(0.0);
                            }
                            current_time = 0.0;
                            ended = false;
                        }
                        playing = true;
                        if let Some(v) = video_player.as_ref() {
                            v.play(current_time);
                        }
                    }
                    emit(ready_state, duration, current_time, playing, ended, error);
                    last_emit = Instant::now();
                }
                MediaCommandKind::Pause => {
                    playing = false;
                    if let Some(w) = wave_out.as_mut() {
                        w.reset();
                    }
                    if let Some(v) = video_player.as_ref() {
                        v.pause();
                    }
                    emit(ready_state, duration, current_time, playing, ended, error);
                    last_emit = Instant::now();
                }
                MediaCommandKind::Seek { time_secs } => {
                    let target = if duration.is_finite() {
                        time_secs.clamp(0.0, duration)
                    } else {
                        time_secs.max(0.0)
                    };
                    let sought = match decoder.as_mut() {
                        Some(dec) => dec.seek(target).is_ok(),
                        None => video_player.is_some(),
                    };
                    if sought {
                        current_time = target;
                        ended = false;
                        if let Some(w) = wave_out.as_mut() {
                            w.reset();
                        }
                        stretch = new_stretch(decoder.as_ref(), rate);
                        if let Some(v) = video_player.as_ref() {
                            v.seek(target);
                        }
                    }
                    emit(ready_state, duration, current_time, playing, ended, error);
                    last_emit = Instant::now();
                }
                MediaCommandKind::SetVolume {
                    volume: v,
                    muted: m,
                } => {
                    volume = v.clamp(0.0, 1.0);
                    muted = m;
                    if let Some(w) = wave_out.as_mut() {
                        w.set_volume(if muted || tab_muted { 0.0 } else { volume });
                    }
                }
                MediaCommandKind::SetPlaybackRate(r) => {
                    rate = r.clamp(0.0625, 16.0);
                    stretch = new_stretch(decoder.as_ref(), rate);
                    if let Some(v) = video_player.as_ref() {
                        v.set_speed(rate);
                    }
                }
                // Comandos de MSE sem `MseOpen` antes: ignorados.
                _ => {}
            }
            continue;
        }

        if playing && decoder.is_none() {
            // Arquivo só de vídeo: o áudio não avança o relógio.
            if video_player.is_none() {
                playing = false;
                continue;
            }
            thread::sleep(Duration::from_millis(50));
            current_time += 0.05 * rate;
            if duration.is_finite() && current_time >= duration {
                playing = false;
                ended = true;
                current_time = duration;
            }
            if last_emit.elapsed() >= Duration::from_millis(200) {
                emit(ready_state, duration, current_time, playing, ended, error);
                last_emit = Instant::now();
            }
        }
        if playing {
            if let Some(dec) = decoder.as_mut() {
                match dec.next_pcm_chunk() {
                    Ok(Some(samples)) => {
                        let frames = samples.len() / dec.channels.max(1) as usize;
                        let chunk_secs = frames as f64 / dec.sample_rate.max(1) as f64;
                        if let Some(w) = wave_out.as_mut() {
                            let samples = match stretch.as_mut() {
                                Some(s) => s.push(&samples),
                                None => samples,
                            };
                            if !samples.is_empty() {
                                let _ = w.write_pcm_i16(&samples);
                            }
                        } else if chunk_secs > 0.0 {
                            thread::sleep(Duration::from_secs_f64((chunk_secs / rate).min(0.1)));
                        }
                        current_time += chunk_secs;
                        if last_emit.elapsed() >= Duration::from_millis(200) {
                            emit(ready_state, duration, current_time, playing, ended, error);
                            last_emit = Instant::now();
                        }
                    }
                    Ok(None) => {
                        playing = false;
                        ended = true;
                        if duration.is_finite() {
                            current_time = duration;
                        }
                        emit(ready_state, duration, current_time, playing, ended, error);
                        last_emit = Instant::now();
                    }
                    Err(_) => {
                        playing = false;
                        error = true;
                        emit(ready_state, duration, current_time, playing, ended, error);
                        last_emit = Instant::now();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MediaDecoder;

    fn make_pcm_wav(sample_rate: u32, channels: u16, frames: usize) -> Vec<u8> {
        let bits_per_sample: u16 = 16;
        let block_align = channels * (bits_per_sample / 8);
        let byte_rate = sample_rate * block_align as u32;
        let data_bytes = (frames * block_align as usize) as u32;
        let riff_size = 36 + data_bytes;

        let mut buf = Vec::with_capacity(44 + data_bytes as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let sample = ((i % 100) as i16).saturating_mul(200);
            for _ in 0..channels {
                buf.extend_from_slice(&sample.to_le_bytes());
            }
        }
        buf
    }

    #[test]
    fn symphonia_decodes_in_memory_wav_duration_and_samples() {
        let wav = make_pcm_wav(44_100, 1, 4_410);
        let decoded = MediaDecoder::decode_all(wav, Some("audio/wav"))
            .expect("symphonia should decode PCM WAV");
        assert_eq!(decoded.sample_rate, 44_100);
        assert_eq!(decoded.channels, 1);
        assert!(
            (decoded.duration_secs - 0.1).abs() < 0.01,
            "expected ~0.1s duration, got {}",
            decoded.duration_secs
        );
        assert_eq!(decoded.samples.len(), 4_410);
        assert_eq!(decoded.samples[0], 0);
        assert_eq!(decoded.samples[1], 200);
    }

    #[test]
    fn symphonia_seeks_within_wav_stream() {
        let wav = make_pcm_wav(22_050, 2, 22_050);
        let mut dec = MediaDecoder::open(wav, Some("test.wav")).expect("open wav");
        assert!((dec.duration_secs - 1.0).abs() < 0.01);
        dec.seek(0.5).expect("seek to 0.5s");
        let chunk = dec
            .next_pcm_chunk()
            .expect("read chunk")
            .expect("non-empty chunk");
        assert!(!chunk.is_empty());
    }
}
