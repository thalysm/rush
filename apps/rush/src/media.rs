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
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| "no supported audio track".to_string())?;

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

        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| format!("codec init failed: {e}"))?;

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
                    let recreate = self
                        .sample_buf
                        .as_ref()
                        .map_or(true, |b| b.capacity() < decoded.frames() * spec.channels.count());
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

/// Gerencia players de mídia no processo do navegador (um por `<audio>`/`<video>`).
pub struct MediaManager {
    players: Mutex<HashMap<u32, Sender<MediaCommandKind>>>,
}

impl MediaManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            players: Mutex::new(HashMap::new()),
        })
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
                thread::Builder::new()
                    .name(format!("rush-media-{id}"))
                    .spawn(move || run_player_thread(id, rx, loader, send))
                    .ok();
                tx
            }
        };
        let _ = tx.send(cmd);
    }
}

fn run_player_thread(
    id: u32,
    rx: Receiver<MediaCommandKind>,
    loader: Arc<dyn ResourceLoader>,
    send: impl Fn(ToRenderer),
) {
    let mut decoder: Option<MediaDecoder> = None;
    let mut wave_out: Option<WaveOut> = None;
    let mut playing = false;
    let mut ended = false;
    let mut volume: f32 = 1.0;
    let mut muted = false;
    let mut current_time: f64 = 0.0;
    let mut duration: f64 = f64::NAN;
    let mut ready_state: u8 = 0;
    let mut error = false;
    let mut last_emit = Instant::now();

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
        }));
    };

    loop {
        let cmd = if playing {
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

        if let Some(cmd) = cmd {
            match cmd {
                MediaCommandKind::Dispose => break,
                MediaCommandKind::Load { url } => {
                    playing = false;
                    ended = false;
                    current_time = 0.0;
                    duration = f64::NAN;
                    ready_state = 0;
                    error = false;
                    wave_out = None;
                    decoder = None;
                    if let Ok(res) = loader.fetch_subresource(&url) {
                        let hint = if !res.content_type.is_empty() {
                            res.content_type.as_str()
                        } else {
                            url.as_str()
                        };
                        match MediaDecoder::open(res.body, Some(hint)) {
                            Ok(dec) => {
                                duration = dec.duration_secs;
                                ready_state = 4;
                                wave_out = WaveOut::open(dec.sample_rate, dec.channels).ok();
                                if let Some(w) = wave_out.as_mut() {
                                    w.set_volume(if muted { 0.0 } else { volume });
                                }
                                decoder = Some(dec);
                            }
                            Err(_) => {
                                error = true;
                            }
                        }
                    } else {
                        error = true;
                    }
                    emit(ready_state, duration, current_time, playing, ended, error);
                    last_emit = Instant::now();
                }
                MediaCommandKind::Play => {
                    if decoder.is_some() {
                        if ended {
                            if let Some(dec) = decoder.as_mut() {
                                let _ = dec.seek(0.0);
                            }
                            current_time = 0.0;
                            ended = false;
                        }
                        playing = true;
                    }
                    emit(ready_state, duration, current_time, playing, ended, error);
                    last_emit = Instant::now();
                }
                MediaCommandKind::Pause => {
                    playing = false;
                    if let Some(w) = wave_out.as_mut() {
                        w.reset();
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
                    if let Some(dec) = decoder.as_mut() {
                        if dec.seek(target).is_ok() {
                            current_time = target;
                            ended = false;
                            if let Some(w) = wave_out.as_mut() {
                                w.reset();
                            }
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
                        w.set_volume(if muted { 0.0 } else { volume });
                    }
                }
            }
            continue;
        }

        if playing {
            let Some(dec) = decoder.as_mut() else {
                playing = false;
                continue;
            };
            match dec.next_pcm_chunk() {
                Ok(Some(samples)) => {
                    let frames = samples.len() / dec.channels.max(1) as usize;
                    let chunk_secs = frames as f64 / dec.sample_rate.max(1) as f64;
                    if let Some(w) = wave_out.as_mut() {
                        let _ = w.write_pcm_i16(&samples);
                    } else if chunk_secs > 0.0 {
                        thread::sleep(Duration::from_secs_f64(chunk_secs.min(0.1)));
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
        let chunk = dec.next_pcm_chunk().expect("read chunk").expect("non-empty chunk");
        assert!(!chunk.is_empty());
    }
}
