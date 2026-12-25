//! Os players de mídia no processo do navegador (um por elemento) e a
//! decodificação de áudio em Rust puro (`symphonia`).

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use rush_engine::ResourceLoader;
use rush_ipc::{MediaCommandKind, ToRenderer};

use crate::file_player::FilePlayer;
use crate::mse_player::MsePlayer;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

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
    time_base: Option<TimeBase>,
    sample_buf: Option<SampleBuffer<i16>>,
}

impl MediaDecoder {
    /// Abre e sonda um fluxo de mídia; `hint_str` é o tipo ou a extensão.
    pub fn open(source: Box<dyn MediaSource>, hint_str: &str) -> Result<Self, String> {
        let mut hint = Hint::new();
        let low = hint_str.to_ascii_lowercase();
        if low.contains("wav") || low.contains("wave") {
            hint.with_extension("wav");
        } else if low.contains("mp3") || low.contains("mpeg") {
            hint.with_extension("mp3");
        } else if low.contains("flac") {
            hint.with_extension("flac");
        } else if low.contains("webm") || low.contains("matroska") || low.contains("mkv") {
            hint.with_extension("mkv");
        }

        let mss = MediaSourceStream::new(source, Default::default());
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
            time_base: track.codec_params.time_base,
            sample_buf: None,
        })
    }

    /// Decodifica o próximo pacote de áudio em amostras PCM `i16`
    /// intercaladas, com o tempo dele (s). `Ok(None)` no fim do fluxo.
    pub fn next_pcm_chunk(&mut self) -> Result<Option<(f64, Vec<i16>)>, String> {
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
            let at = match self.time_base {
                Some(tb) => {
                    let t = tb.calc_time(packet.ts());
                    t.seconds as f64 + t.frac
                }
                None => packet.ts() as f64 / f64::from(self.sample_rate.max(1)),
            };
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    // O cabeçalho pode não dizer (WebM).
                    self.channels = spec.channels.count() as u16;
                    self.sample_rate = spec.rate;
                    let capacity = decoded.capacity() as u64;
                    let recreate = self.sample_buf.as_ref().map_or(true, |b| {
                        b.capacity() < decoded.frames() * spec.channels.count()
                    });
                    if recreate {
                        self.sample_buf = Some(SampleBuffer::<i16>::new(capacity, spec));
                    }
                    if let Some(buf) = self.sample_buf.as_mut() {
                        buf.copy_interleaved_ref(decoded);
                        return Ok(Some((at, buf.samples().to_vec())));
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

    /// Reposiciona o decodificador para `time_secs`, ou perto: o tempo dos
    /// pedaços seguintes diz onde ficou. Nos formatos sem índice, vai pelos
    /// bytes em vez de ler (e baixar) tudo até lá.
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
                SeekMode::Coarse,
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
    pub fn decode_all(bytes: Vec<u8>, hint_str: &str) -> Result<DecodedAudio, String> {
        let source = Box::new(std::io::Cursor::new(bytes));
        let mut dec = Self::open(source, hint_str)?;
        let mut samples = Vec::new();
        while let Some((_, chunk)) = dec.next_pcm_chunk()? {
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

/// Um comando e quem busca o arquivo se ele for uma carga: as regras de uma
/// carga são as do documento que a pediu.
type Order = (MediaCommandKind, Arc<dyn ResourceLoader>);

/// Gerencia players de mídia no processo do navegador (um por `<audio>`/`<video>`).
pub struct MediaManager {
    players: Mutex<HashMap<u32, Sender<Order>>>,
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
                    let _ = tx.send((MediaCommandKind::Dispose, Arc::clone(loader)));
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
                let send = send_state.clone();
                let audio = Arc::clone(&self.audio);
                let cdm = Arc::clone(&self.cdm);
                let host = self.host.load(std::sync::atomic::Ordering::Relaxed);
                thread::Builder::new()
                    .name(format!("rush-media-{id}"))
                    .spawn(move || run_player_thread(id, host, rx, cdm, send, audio))
                    .ok();
                tx
            }
        };
        let _ = tx.send((cmd, Arc::clone(loader)));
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

/// O que toca no elemento agora.
enum Playing {
    Nothing,
    /// De um `MediaSource`.
    Mse(Box<MsePlayer>),
    /// Um arquivo.
    File(Box<FilePlayer>),
}

fn run_player_thread(
    id: u32,
    #[cfg_attr(not(windows), allow(unused_variables))] host: u64,
    rx: Receiver<Order>,
    cdm_host: Arc<Mutex<rush_cdm::host::CdmHost>>,
    send: impl Fn(ToRenderer) + Clone + Send + 'static,
    audio: Arc<crate::tab_audio::TabAudio>,
) {
    let mut now = Playing::Nothing;
    let mut rate: f64 = 1.0;
    let mut volume: f32 = 1.0;
    let mut muted = false;
    // Silenciar pela aba: conferido a cada volta (o laço gira rápido
    // enquanto toca; parado, nada sai mesmo).
    let mut tab_muted = audio.muted();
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

    loop {
        let tm = audio.muted();
        if tm != tab_muted {
            tab_muted = tm;
            match &mut now {
                Playing::Nothing => {}
                Playing::Mse(m) => m.set_tab_muted(tm),
                Playing::File(f) => f.set_tab_muted(tm),
            }
        }
        let wait = match &mut now {
            Playing::Nothing => Duration::MAX,
            Playing::Mse(m) => m.step(),
            Playing::File(f) => f.step(),
        };
        let order = match wait {
            Duration::MAX => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            w => rx.recv_timeout(w),
        };
        let (cmd, loader) = match order {
            Ok(o) => o,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };

        match &cmd {
            MediaCommandKind::SetVolume {
                volume: v,
                muted: m,
            } => {
                volume = v.clamp(0.0, 1.0);
                muted = *m;
            }
            MediaCommandKind::SetPlaybackRate(r) => rate = r.clamp(0.0625, 16.0),
            _ => {}
        }

        #[cfg(windows)]
        let cmd = match cmd {
            MediaCommandKind::ProtectedOpen => {
                // O que tocava antes sai; o sistema assume o `MediaSource`.
                now = Playing::Nothing;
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
            c if protected.is_some() => match c {
                // Outra fonte, ou o fim do elemento: o caminho protegido
                // acaba e o comando segue como sempre.
                MediaCommandKind::Load(_)
                | MediaCommandKind::MseOpen
                | MediaCommandKind::Dispose => {
                    protected = None;
                    c
                }
                MediaCommandKind::SetMediaKeys(keys) => {
                    cdm = keys.and_then(|k| cdm_host.lock().ok().and_then(|h| h.instance(k)));
                    if let Some(p) = protected.as_ref() {
                        p.set_media_keys(system_cdm(&cdm));
                    }
                    continue;
                }
                MediaCommandKind::SetVolume { .. } => {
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
        match cmd {
            MediaCommandKind::Dispose => break,
            MediaCommandKind::MseOpen => {
                // O anterior solta a placa de som antes.
                drop(std::mem::replace(&mut now, Playing::Nothing));
                let mut m = MsePlayer::new(id, send.clone());
                m.set_tab_muted(tab_muted);
                m.handle(MediaCommandKind::SetPlaybackRate(rate));
                if cdm.is_some() {
                    m.set_cdm(cdm.clone());
                }
                now = Playing::Mse(Box::new(m));
            }
            MediaCommandKind::Load(load) => {
                // Cancela a carga anterior antes de começar outra.
                drop(std::mem::replace(&mut now, Playing::Nothing));
                let mut f = FilePlayer::new(id, load, loader, send.clone());
                f.set_tab_muted(tab_muted);
                f.handle(MediaCommandKind::SetVolume { volume, muted });
                f.handle(MediaCommandKind::SetPlaybackRate(rate));
                now = Playing::File(Box::new(f));
            }
            MediaCommandKind::SetMediaKeys(keys) => {
                cdm = keys.and_then(|k| cdm_host.lock().ok().and_then(|h| h.instance(k)));
                if let Playing::Mse(m) = &mut now {
                    m.set_cdm(cdm.clone());
                }
            }
            c => match &mut now {
                Playing::Nothing => {}
                Playing::Mse(m) => {
                    m.handle(c);
                }
                Playing::File(f) => f.handle(c),
            },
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
        let decoded =
            MediaDecoder::decode_all(wav, "audio/wav").expect("symphonia should decode PCM WAV");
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
        let mut dec =
            MediaDecoder::open(Box::new(std::io::Cursor::new(wav)), "test.wav").expect("open wav");
        assert!((dec.duration_secs - 1.0).abs() < 0.01);
        dec.seek(0.5).expect("seek to 0.5s");
        let (at, chunk) = dec
            .next_pcm_chunk()
            .expect("read chunk")
            .expect("non-empty chunk");
        assert!(!chunk.is_empty());
        assert!((at - 0.5).abs() < 0.1, "{at}");
    }
}
