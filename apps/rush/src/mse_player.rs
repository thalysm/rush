//! Player de Media Source Extensions (processo do navegador).
//!
//! Recebe do renderer as faixas e as amostras codificadas que a página
//! anexou (`SourceBuffer.appendBuffer`), guarda-as por faixa e toca: AAC
//! pelo `rush-codec` (symphonia) no `waveOut`, H.264 pelo `rush-codec`
//! (Media Foundation). O relógio é o áudio que já saiu na placa; sem
//! áudio, o relógio de parede. Os quadros de vídeo vão ao renderer quando
//! chega a hora deles.
//!
//! Conteúdo cifrado (EME): as amostras chegam com a cifragem (Common
//! Encryption) e ficam guardadas cifradas até o CDM do `MediaKeys` ligado ao
//! elemento ter a chave; aí são decifradas no lugar e seguem para os mesmos
//! decodificadores. Sem a chave, a reprodução para (`waiting_for_key`, que
//! vira `waitingforkey` na página) e volta sozinha quando a licença chega.
//!
//! O `<video src=arquivo>` usa este mesmo player ([`crate::file_player`]):
//! as amostras vêm do arquivo que está chegando, ou já decodificadas
//! ([`MsePlayer::raw_audio`], [`MsePlayer::raw_video`]) quando o formato
//! não é H.264 com AAC.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rush_cdm::host::{lock, SharedCdm};
use rush_cdm::{DecryptError, MediaPath, SampleEncryption};
use rush_codec::{AacDecoder, H264Decoder, VideoFrame};
use rush_ipc::{MediaCommandKind, MediaStateMsg, MseSampleMsg, MseTrackMsg, ToRenderer};
use rush_sys::WaveOut;

use crate::stretch::Stretch;
use crate::vstats::{self, Stat};

/// Contadores de `RUSH_VIDEO_STATS` (ver `vstats`).
static DECODE_US: Stat = Stat::new();
static SENT_GAP_MS: Stat = Stat::new();
static LATE_DROP: Stat = Stat::new();
static QUEUE: Stat = Stat::new();
static STEP_GAP_MS: Stat = Stat::new();
static STATS_LAST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// Maior quadro enviado ao renderer (o `<video>` escala para a caixa).
const MAX_FRAME_W: u32 = 1920;
const MAX_FRAME_H: u32 = 1080;
/// Quadros decodificados à frente do relógio.
const VIDEO_AHEAD: usize = 4;
/// Áudio por buffer do `waveOut` (s).
const AUDIO_CHUNK: f64 = 0.04;
/// Intervalo dos avisos de estado ao renderer.
const EMIT_EVERY: Duration = Duration::from_millis(100);
/// Intervalo entre as tentativas de decifrar o que espera chave.
const UNLOCK_EVERY: Duration = Duration::from_millis(20);

/// Amostra guardada (com o índice da configuração de codec em vigor
/// quando foi anexada: o YouTube troca de qualidade com um novo `avcC`).
struct Stored {
    pts: f64,
    dts: f64,
    duration: f64,
    keyframe: bool,
    cfg: usize,
    data: Vec<u8>,
    /// Ainda cifrada (EME): espera a chave do CDM.
    enc: Option<SampleEncryption>,
}

struct Track {
    key: u32,
    configs: Vec<Vec<u8>>,
    /// Ordenadas por `dts`.
    samples: Vec<Stored>,
    /// `dts` da próxima amostra a decodificar (`None`: do início).
    next_dts: Option<f64>,
}

impl Track {
    fn new(key: u32) -> Self {
        Track {
            key,
            configs: Vec::new(),
            samples: Vec::new(),
            next_dts: None,
        }
    }

    /// Índice da próxima amostra a decodificar.
    fn next_index(&self) -> usize {
        match self.next_dts {
            None => 0,
            Some(d) => self.samples.partition_point(|s| s.dts < d - 1e-6),
        }
    }

    fn insert(&mut self, batch: Vec<Stored>) {
        if batch.is_empty() {
            return;
        }
        let lo = batch.iter().map(|s| s.dts).fold(f64::INFINITY, f64::min);
        let hi = batch
            .iter()
            .map(|s| s.dts)
            .fold(f64::NEG_INFINITY, f64::max);
        // Amostras novas substituem as que já havia no mesmo intervalo
        // (troca de qualidade, nova anexação depois de uma busca).
        let a = self.samples.partition_point(|s| s.dts < lo - 1e-6);
        let b = self.samples.partition_point(|s| s.dts <= hi + 1e-6);
        let mut batch = batch;
        batch.sort_by(|x, y| x.dts.total_cmp(&y.dts));
        self.samples.splice(a..b, batch);
    }

    fn remove(&mut self, start: f64, end: f64) {
        self.samples.retain(|s| s.pts < start || s.pts >= end);
    }

    /// Posiciona a decodificação em `t`: vídeo a partir do quadro-chave
    /// anterior; áudio a partir do quadro que contém `t`.
    fn seek(&mut self, t: f64, video: bool) {
        let idx = if video {
            let upto = self.samples.partition_point(|s| s.dts <= t + 1e-6);
            self.samples[..upto]
                .iter()
                .rposition(|s| s.keyframe && s.pts <= t + 1e-6)
                .unwrap_or(0)
        } else {
            self.samples
                .partition_point(|s| s.pts + s.duration <= t + 1e-6)
        };
        self.next_dts = self.samples.get(idx).map(|s| s.dts).or(Some(t));
    }

    fn end_time(&self) -> f64 {
        self.samples
            .iter()
            .rev()
            .take(64)
            .map(|s| s.pts + s.duration)
            .fold(0.0, f64::max)
    }
}

struct VideoState {
    /// Os quadros chegam prontos ([`MsePlayer::push_frame`]), sem amostras.
    raw: bool,
    /// Fim do último quadro pronto que chegou.
    raw_end: f64,
    track: Track,
    dec: Option<H264Decoder>,
    dec_cfg: usize,
    /// Decodificados, em ordem de apresentação.
    frames: VecDeque<VideoFrame>,
    /// Último quadro mostrado (pts), para não repetir.
    shown: Option<f64>,
    /// Depois de uma busca: descarta quadros antes deste tempo.
    skip_before: f64,
    failed: bool,
    decoded: u64,
    dropped: u64,
    /// Quando o último quadro foi ao renderer (`RUSH_VIDEO_STATS`).
    last_sent: Option<Instant>,
}

struct AudioState {
    /// As amostras já são PCM (`i16` intercalado).
    raw: bool,
    /// Quadros escritos na placa desde o último `reset`.
    written: u64,
    track: Track,
    dec: Option<AacDecoder>,
    dec_cfg: usize,
    out: Option<WaveOut>,
    rate: u32,
    channels: u16,
    /// PCM decodificado esperando completar um buffer.
    pending: Vec<i16>,
    /// Tempo de mídia do primeiro quadro escrito desde o último `reset`.
    base: Option<f64>,
    /// Quadros (amostras por canal) a descartar no começo (busca no meio
    /// de um quadro AAC).
    trim: usize,
    /// Fora da velocidade normal, muda a do som sem mudar o tom.
    stretch: Option<Stretch>,
    failed: bool,
}

pub struct MsePlayer {
    id: u32,
    send: Box<dyn Fn(ToRenderer) + Send>,
    video: Option<VideoState>,
    audio: Option<AudioState>,
    duration: f64,
    stream_ended: bool,
    /// Todo o som já está aqui (o vídeo pode faltar).
    sound_ended: bool,
    playing: bool,
    ended: bool,
    volume: f32,
    muted: bool,
    /// Aba silenciada pela pessoa (soma com o `muted` do elemento).
    tab_muted: bool,
    playback_rate: f64,
    /// Posição quando não há relógio de áudio (ou antes de o áudio sair).
    pos: f64,
    /// Relógio de parede: (instante, posição) do último ajuste.
    wall: Option<(Instant, f64)>,
    /// O relógio está parado em `pos` até sair o primeiro quadro (ver
    /// [`MsePlayer::prerolling`]).
    held: bool,
    last_emit: Instant,
    /// Último `step` (`RUSH_VIDEO_STATS`).
    last_step: Option<Instant>,
    /// CDM do `MediaKeys` ligado ao elemento (EME).
    cdm: Option<SharedCdm>,
    /// Pode haver amostra guardada ainda cifrada.
    locked: bool,
    /// Última tentativa de decifrar (`None`: tentar já).
    last_unlock: Option<Instant>,
    /// Parado esperando chave.
    waiting_for_key: bool,
    /// Parado esperando a rede (arquivo).
    starved: bool,
    /// Os avisos à página são de quem usa o player.
    silent: bool,
}

impl MsePlayer {
    pub fn new(id: u32, send: impl Fn(ToRenderer) + Send + 'static) -> Self {
        MsePlayer {
            id,
            send: Box::new(send),
            video: None,
            audio: None,
            duration: f64::NAN,
            stream_ended: false,
            sound_ended: false,
            playing: false,
            ended: false,
            volume: 1.0,
            muted: false,
            tab_muted: false,
            playback_rate: 1.0,
            pos: 0.0,
            wall: None,
            held: false,
            last_emit: Instant::now(),
            last_step: None,
            cdm: None,
            locked: false,
            last_unlock: None,
            waiting_for_key: false,
            starved: false,
            silent: false,
        }
    }

    /// `setMediaKeys`: o CDM que decifra as amostras deste elemento.
    ///
    /// Um CDM de caminho protegido ([`MediaPath::Protected`], o PlayReady
    /// pela Media Foundation) não entrega chaves ao Rush: com ele o pipeline
    /// de mídia inteiro é do sistema e este player não toca as amostras (o
    /// elemento continua esperando chave até o caminho protegido assumir).
    pub fn set_cdm(&mut self, cdm: Option<SharedCdm>) {
        if let Some(c) = &cdm {
            if lock(c).path() == MediaPath::Protected {
                eprintln!("[eme] CDM de caminho protegido: o player do Rush não decifra");
            }
        }
        self.cdm = cdm;
        self.last_unlock = None;
        self.step_keys();
        self.emit();
    }

    /// Decifra o que já tem chave e recalcula `waiting_for_key`. Devolve
    /// `true` se o estado de espera mudou.
    fn step_keys(&mut self) -> bool {
        let due = match self.last_unlock {
            None => true,
            Some(t) => t.elapsed() >= UNLOCK_EVERY,
        };
        if self.locked && due {
            self.last_unlock = Some(Instant::now());
            let mut still = false;
            if let Some(cdm) = self.cdm.clone() {
                let cdm = lock(&cdm);
                for t in self.tracks_mut() {
                    for s in &mut t.samples {
                        let Some(e) = &s.enc else { continue };
                        if !cdm.has_key(&e.kid) {
                            still = true;
                            continue;
                        }
                        match cdm.decrypt(e, &mut s.data) {
                            Ok(()) => {}
                            // Malformada ou esquema sem suporte: vai vazia
                            // ao decodificador, que a pula.
                            Err(DecryptError::NoKey | DecryptError::ProtectedPath) => {
                                still = true;
                                continue;
                            }
                            Err(_) => s.data.clear(),
                        }
                        s.enc = None;
                    }
                }
            } else {
                still = true;
            }
            self.locked = still;
        }
        let waiting = self.locked && self.next_locked();
        if waiting == self.waiting_for_key {
            return false;
        }
        self.pos = self.clock();
        self.waiting_for_key = waiting;
        self.freeze();
        true
    }

    /// Tocando, mas à espera de uma chave ou da rede.
    fn frozen(&self) -> bool {
        self.waiting_for_key || self.starved
    }

    /// Para ou solta o relógio, em `pos`, conforme [`MsePlayer::frozen`].
    fn freeze(&mut self) {
        let frozen = self.frozen();
        let out = self.audio.as_mut().and_then(|a| a.out.as_mut());
        if frozen {
            // O áudio pausa e o relógio de parede congela.
            self.wall = None;
            if let Some(o) = out {
                o.pause();
            }
        } else if self.playing {
            self.wall = Some((Instant::now(), self.pos));
            if let Some(o) = out {
                o.resume();
            }
        }
    }

    /// A próxima amostra a decodificar de alguma faixa ainda está cifrada.
    fn next_locked(&self) -> bool {
        let v = self.video.as_ref().map(|v| &v.track);
        let a = self.audio.as_ref().map(|a| &a.track);
        v.into_iter().chain(a).any(|t| {
            t.samples
                .get(t.next_index())
                .is_some_and(|s| s.enc.is_some())
        })
    }

    pub fn set_volume(&mut self, volume: f32, muted: bool) {
        self.volume = volume;
        self.muted = muted;
        let silent = muted || self.tab_muted;
        if let Some(o) = self.audio.as_mut().and_then(|a| a.out.as_mut()) {
            o.set_volume(if silent { 0.0 } else { volume });
        }
    }

    /// Silencia (ou não) pela aba, sem mexer no volume do elemento.
    pub fn set_tab_muted(&mut self, on: bool) {
        if self.tab_muted != on {
            self.tab_muted = on;
            self.set_volume(self.volume, self.muted);
        }
    }

    /// Trata um comando; devolve `false` se não for de MSE.
    pub fn handle(&mut self, cmd: MediaCommandKind) -> bool {
        match cmd {
            MediaCommandKind::MseOpen => {
                self.video = None;
                self.audio = None;
                self.duration = f64::NAN;
                self.stream_ended = false;
                self.sound_ended = false;
                self.ended = false;
                self.pos = 0.0;
                self.wall = self.playing.then(|| (Instant::now(), 0.0));
                self.held = self.playing;
                self.locked = false;
                self.waiting_for_key = false;
                self.starved = false;
            }
            MediaCommandKind::MseTracks(tracks) => self.tracks(tracks),
            MediaCommandKind::MseSamples(samples) => self.samples(samples),
            MediaCommandKind::MseRemove { keys, start, end } => {
                for t in self.tracks_mut() {
                    if keys.contains(&t.key) {
                        t.remove(start, end);
                    }
                }
            }
            MediaCommandKind::MseDuration(d) => self.duration = d,
            MediaCommandKind::MseEnd(b) => {
                self.stream_ended = b;
                self.sound_ended = b;
                if !b {
                    self.ended = false;
                }
            }
            MediaCommandKind::Play => self.play(),
            MediaCommandKind::Pause => self.pause(),
            MediaCommandKind::Seek { time_secs } => self.seek(time_secs),
            MediaCommandKind::SetVolume { volume, muted } => self.set_volume(volume, muted),
            MediaCommandKind::SetPlaybackRate(rate) => {
                let rate = rate.clamp(0.0625, 16.0);
                if rate != self.playback_rate {
                    self.pos = self.clock();
                    self.playback_rate = rate;
                    self.wall = self.playing.then(|| (Instant::now(), self.pos));
                    // O som na fila é da velocidade antiga.
                    self.seek_audio(self.pos);
                }
            }
            _ => return false,
        }
        self.emit();
        true
    }

    fn tracks_mut(&mut self) -> impl Iterator<Item = &mut Track> {
        self.video
            .iter_mut()
            .map(|v| &mut v.track)
            .chain(self.audio.iter_mut().map(|a| &mut a.track))
    }

    fn tracks(&mut self, tracks: Vec<MseTrackMsg>) {
        for t in tracks {
            if t.video {
                let v = self.video.get_or_insert_with(|| VideoState::new(t.key));
                if v.track.key != t.key {
                    // Outro `SourceBuffer` de vídeo: o YouTube usa um só;
                    // ficamos com o primeiro.
                    continue;
                }
                if v.track.configs.last() != Some(&t.config) {
                    v.track.configs.push(t.config);
                }
            } else {
                let a = self.audio.get_or_insert_with(|| AudioState::new(t.key));
                if a.track.key != t.key {
                    continue;
                }
                if a.track.configs.last() != Some(&t.config) {
                    a.track.configs.push(t.config);
                }
                if a.rate == 0 {
                    a.rate = t.sample_rate;
                    a.channels = t.channels;
                }
            }
        }
    }

    pub(crate) fn samples(&mut self, samples: Vec<MseSampleMsg>) {
        let mut v_batch = Vec::new();
        let mut a_batch = Vec::new();
        let vkey = self
            .video
            .as_ref()
            .map(|v| (v.track.key, v.track.configs.len().saturating_sub(1)));
        let akey = self
            .audio
            .as_ref()
            .map(|a| (a.track.key, a.track.configs.len().saturating_sub(1)));
        for s in samples {
            let enc = match &s.enc {
                None => None,
                Some(m) => match rush_cdm::encryption_from_msg(m) {
                    Some(e) => Some(e),
                    // Esquema desconhecido: não há como tocar.
                    None => continue,
                },
            };
            if enc.is_some() {
                self.locked = true;
                self.last_unlock = None;
            }
            let st = |cfg| Stored {
                pts: s.pts,
                dts: s.dts,
                duration: s.duration,
                keyframe: s.keyframe,
                cfg,
                data: s.data,
                enc,
            };
            match (vkey, akey) {
                (Some((k, c)), _) if k == s.key => v_batch.push(st(c)),
                (_, Some((k, c))) if k == s.key => a_batch.push(st(c)),
                _ => {}
            }
        }
        if let Some(v) = self.video.as_mut() {
            v.track.insert(v_batch);
        }
        if let Some(a) = self.audio.as_mut() {
            a.track.insert(a_batch);
        }
    }

    // ------------------------------------------------------- relógio

    /// Posição atual da reprodução (s).
    fn clock(&mut self) -> f64 {
        if self.held {
            return self.pos;
        }
        if let Some(a) = self.audio.as_mut() {
            if let (Some(base), Some(out)) = (a.base, a.out.as_mut()) {
                if a.rate > 0 {
                    let played = out.played_frames() as f64 / a.rate as f64;
                    return base + played * self.playback_rate;
                }
            }
        }
        match self.wall {
            Some((t0, p0)) if self.playing => p0 + t0.elapsed().as_secs_f64() * self.playback_rate,
            _ => self.pos,
        }
    }

    /// Tocando, mas o primeiro quadro (do começo ou depois de uma busca)
    /// ainda não saiu do decodificador: som e relógio esperam por ele, como
    /// no Chrome. Sem isto, abrir o decodificador numa máquina ocupada
    /// comia o começo do vídeo. Termina sempre: ou sai um quadro, ou o
    /// vídeo falha, ou acabam as amostras já anexadas.
    fn prerolling(&self) -> bool {
        if self.audio.as_ref().is_some_and(|a| a.base.is_some()) {
            return false;
        }
        let no_audio = self
            .audio
            .as_ref()
            .map_or(true, |a| a.track.samples.is_empty());
        let Some(v) = self.video.as_ref() else {
            return no_audio && !self.stream_ended;
        };
        if v.failed || v.shown.is_some() {
            return false;
        }
        if v.raw {
            return v.frames.is_empty() && !self.stream_ended;
        }
        if v.track.samples.is_empty() {
            return no_audio && !self.stream_ended;
        }
        v.track.next_index() < v.track.samples.len()
    }

    /// Prende ou solta o relógio conforme [`MsePlayer::prerolling`].
    fn update_hold(&mut self) {
        let hold = self.playing && !self.frozen() && self.prerolling();
        if hold && !self.held {
            self.pos = self.clock();
            self.held = true;
        } else if !hold && self.held {
            self.held = false;
            if self.playing && !self.frozen() {
                self.wall = Some((Instant::now(), self.pos));
            }
        }
    }

    fn has_audio_clock(&self) -> bool {
        self.audio
            .as_ref()
            .is_some_and(|a| !a.failed && !a.track.samples.is_empty())
    }

    fn play(&mut self) {
        if self.ended {
            self.seek(0.0);
            self.ended = false;
        }
        if !self.playing {
            // Até o próximo passo decidir se ainda falta o primeiro quadro.
            self.pos = self.clock();
            self.held = true;
        }
        self.playing = true;
        if self.frozen() {
            return;
        }
        self.wall = Some((Instant::now(), self.pos));
        if let Some(o) = self.audio.as_mut().and_then(|a| a.out.as_mut()) {
            o.resume();
        }
    }

    fn pause(&mut self) {
        self.pos = self.clock();
        self.playing = false;
        self.held = false;
        self.wall = None;
        if let Some(o) = self.audio.as_mut().and_then(|a| a.out.as_mut()) {
            o.pause();
        }
    }

    fn seek(&mut self, t: f64) {
        self.pos = t.max(0.0);
        self.ended = false;
        self.wall = (self.playing && !self.frozen()).then(|| (Instant::now(), self.pos));
        self.held = self.playing;
        if let Some(v) = self.video.as_mut() {
            v.track.seek(t, true);
            v.frames.clear();
            v.shown = None;
            v.skip_before = t - 1e-3;
            if let Some(d) = v.dec.as_mut() {
                d.reset();
            }
        }
        self.seek_audio(t);
    }

    fn seek_audio(&mut self, t: f64) {
        if let Some(a) = self.audio.as_mut() {
            a.track.seek(t, false);
            a.pending.clear();
            a.base = None;
            a.written = 0;
            a.trim = 0;
            a.stretch = None;
            if let Some(o) = a.out.as_mut() {
                o.reset();
                if !self.playing || self.starved {
                    o.pause();
                }
            }
            if let Some(d) = a.dec.as_mut() {
                d.reset();
            }
        }
    }

    // ------------------------------------------------------- trabalho

    /// Um passo da reprodução: alimenta o áudio, decodifica vídeo à frente
    /// e mostra o quadro da vez. Devolve quanto esperar até o próximo passo.
    pub fn step(&mut self) -> Duration {
        if vstats::on() {
            let now_i = Instant::now();
            if let Some(t) = self.last_step {
                STEP_GAP_MS.add(now_i.duration_since(t).as_millis() as u64);
            }
            self.last_step = Some(now_i);
            vstats::report(
                "player",
                &STATS_LAST,
                &[
                    ("decod µs", &DECODE_US),
                    ("enviados intervalo ms", &SENT_GAP_MS),
                    ("atrasados", &LATE_DROP),
                    ("fila", &QUEUE),
                    ("passo ms", &STEP_GAP_MS),
                ],
            );
        }
        if self.step_keys() {
            self.emit();
        }
        self.update_hold();
        if self.playing && !self.frozen() && !self.held {
            self.feed_audio();
            self.retire_audio_clock();
        }
        let now = self.clock();
        // Sem relógio de áudio, o relógio de parede só anda com dados.
        if self.playing && !self.frozen() && !self.held && !self.has_audio_clock() {
            let end = self.video.as_ref().map_or(0.0, VideoState::end_time);
            if now > end + 0.05 && !self.stream_ended {
                self.pos = end;
                self.wall = Some((Instant::now(), end));
            }
        }
        self.feed_video(now);
        self.present(now);
        if self.playing {
            let end = self.duration_or_end();
            if self.stream_ended && now >= end - 0.02 && self.queues_empty() {
                self.pos = end;
                self.playing = false;
                self.ended = true;
                self.emit();
            }
        }
        if self.last_emit.elapsed() >= EMIT_EVERY {
            self.emit();
        }
        if self.playing {
            Duration::from_millis(4)
        } else {
            Duration::from_millis(50)
        }
    }

    fn duration_or_end(&self) -> f64 {
        if self.duration.is_finite() {
            return self.duration;
        }
        let v = self.video.as_ref().map_or(0.0, VideoState::end_time);
        let a = self.audio.as_ref().map_or(0.0, |a| a.track.end_time());
        v.max(a)
    }

    /// O som acabou antes do vídeo: o que falta segue pelo relógio de
    /// parede (o da placa parou no último som).
    fn retire_audio_clock(&mut self) {
        let Some(a) = self.audio.as_mut().filter(|_| self.sound_ended) else {
            return;
        };
        let fed = a.pending.is_empty() && a.track.next_index() >= a.track.samples.len();
        let (Some(_), Some(out)) = (a.base, a.out.as_mut().filter(|_| fed)) else {
            return;
        };
        if out.played_frames() < a.written {
            return;
        }
        let pos = self.clock();
        if let Some(a) = self.audio.as_mut() {
            a.base = None;
        }
        self.pos = pos;
        self.wall = Some((Instant::now(), pos));
    }

    fn queues_empty(&self) -> bool {
        let v = self.video.as_ref().map_or(true, |v| {
            v.frames.is_empty() && v.track.next_index() >= v.track.samples.len()
        });
        let a = self
            .audio
            .as_ref()
            .map_or(true, |a| a.track.next_index() >= a.track.samples.len());
        v && a
    }

    fn feed_audio(&mut self) {
        let (volume, muted, playing, pos) = (
            self.volume,
            self.muted || self.tab_muted,
            self.playing,
            self.pos,
        );
        let (speed, over) = (self.playback_rate, self.sound_ended);
        let Some(a) = self.audio.as_mut() else { return };
        if a.failed {
            return;
        }
        if a.stretch.is_none() && speed != 1.0 && a.rate > 0 {
            let ch = a.channels.clamp(1, 2);
            a.stretch = Some(Stretch::new(a.rate, ch.into(), speed));
        }
        loop {
            if a.out.as_ref().is_some_and(|o| o.free_slots() == 0) {
                return;
            }
            let idx = a.track.next_index();
            let Some(s) = a.track.samples.get(idx) else {
                // Acabou o que foi anexado: escreve o resto do PCM.
                if !a.pending.is_empty() {
                    flush_pcm(a, playing);
                }
                if let Some(s) = a.stretch.as_mut().filter(|_| over) {
                    let rest = s.finish();
                    write_pcm(a, &rest, playing);
                }
                return;
            };
            if s.enc.is_some() {
                // Sem a chave ainda.
                return;
            }
            if a.raw {
                if a.dec_cfg != s.cfg {
                    a.dec_cfg = s.cfg;
                    a.out = WaveOut::open(a.rate, a.channels).ok();
                    if let Some(o) = a.out.as_mut() {
                        o.set_volume(if muted { 0.0 } else { volume });
                    }
                }
            } else if a.dec.is_none() || a.dec_cfg != s.cfg {
                let cfg = a.track.configs.get(s.cfg).cloned().unwrap_or_default();
                match AacDecoder::new(&cfg, a.rate, a.channels) {
                    Ok(d) => {
                        let (rate, ch) = (d.sample_rate(), d.channels().clamp(1, 2));
                        if a.out.is_none() || rate != a.rate || ch != a.channels.clamp(1, 2) {
                            a.rate = rate;
                            a.channels = d.channels();
                            a.out = WaveOut::open(rate, ch).ok();
                            a.base = None;
                            a.written = 0;
                            a.stretch =
                                (speed != 1.0).then(|| Stretch::new(rate, ch.into(), speed));
                            if let Some(o) = a.out.as_mut() {
                                o.set_volume(if muted { 0.0 } else { volume });
                            }
                        }
                        a.dec = Some(d);
                        a.dec_cfg = s.cfg;
                    }
                    Err(_) => {
                        a.failed = true;
                        return;
                    }
                }
            }
            let (pts, data) = (s.pts, s.data.clone());
            let next = a.track.samples.get(idx + 1).map(|n| n.dts);
            a.track.next_dts = Some(next.unwrap_or(s.dts + s.duration.max(1e-3)));
            if a.base.is_none() {
                // Primeiro quadro desde a busca: o relógio começa em `pos`
                // e os quadros PCM antes dele são cortados.
                let start = pos.max(pts);
                a.base = Some(start);
                a.trim = ((start - pts).max(0.0) * a.rate as f64) as usize;
            }
            if a.raw {
                let ch = a.channels.max(1) as usize;
                let skip = a.trim.min(data.len() / (2 * ch));
                a.trim -= skip;
                a.pending.extend(
                    data[skip * 2 * ch..]
                        .chunks_exact(2)
                        .map(|b| i16::from_le_bytes([b[0], b[1]])),
                );
                if a.pending.len() / ch >= (AUDIO_CHUNK * a.rate as f64) as usize {
                    flush_pcm(a, playing);
                }
                continue;
            }
            let Some(dec) = a.dec.as_mut() else { return };
            let pcm = match dec.decode(&data) {
                Ok(p) => p,
                Err(_) => continue,
            };
            let ch_in = dec.channels().max(1) as usize;
            for frame in pcm.chunks(ch_in) {
                if a.trim > 0 {
                    a.trim -= 1;
                    continue;
                }
                let l = frame[0];
                let r = *frame.get(1).unwrap_or(&l);
                a.pending.push((l.clamp(-1.0, 1.0) * 32767.0) as i16);
                if ch_in > 1 {
                    a.pending.push((r.clamp(-1.0, 1.0) * 32767.0) as i16);
                }
            }
            let ch_out = ch_in.min(2);
            if a.pending.len() / ch_out >= (AUDIO_CHUNK * a.rate as f64) as usize {
                flush_pcm(a, playing);
            }
        }
    }

    fn feed_video(&mut self, now: f64) {
        let Some(v) = self.video.as_mut() else { return };
        if v.failed {
            return;
        }
        let mut budget = 3;
        while v.frames.len() < VIDEO_AHEAD && budget > 0 {
            budget -= 1;
            let idx = v.track.next_index();
            let Some(s) = v.track.samples.get(idx) else {
                // Acabou o que foi anexado: no fim do fluxo, o
                // decodificador ainda segura quadros (abaixo).
                break;
            };
            if s.enc.is_some() {
                // Sem a chave ainda.
                return;
            }
            if v.dec.is_none() || v.dec_cfg != s.cfg {
                if !s.keyframe {
                    // Configuração nova só começa num quadro-chave.
                    v.track.next_dts = v.track.samples.get(idx + 1).map(|n| n.dts);
                    continue;
                }
                let cfg = v.track.configs.get(s.cfg).cloned().unwrap_or_default();
                match H264Decoder::new(&cfg) {
                    Ok(mut d) => {
                        d.set_max_output(MAX_FRAME_W, MAX_FRAME_H);
                        v.dec = Some(d);
                        v.dec_cfg = s.cfg;
                    }
                    Err(_) => {
                        v.failed = true;
                        return;
                    }
                }
            }
            let next = v.track.samples.get(idx + 1).map(|n| n.dts);
            v.track.next_dts = Some(next.unwrap_or(s.dts + s.duration.max(1e-3)));
            let (pts, key) = (s.pts, s.keyframe);
            // Atrasado demais (busca, CPU lenta): pula até o próximo
            // quadro-chave se ele já estiver no passado.
            let Some(dec) = v.dec.as_mut() else { return };
            let t_dec = Instant::now();
            let res = dec.decode(&s.data, pts, key);
            if vstats::on() {
                DECODE_US.add(t_dec.elapsed().as_micros() as u64);
            }
            match res {
                Ok(frames) => {
                    for f in frames {
                        v.decoded += 1;
                        if f.pts < v.skip_before || f.pts < now - 0.25 {
                            v.dropped += 1;
                            LATE_DROP.add(1);
                            continue;
                        }
                        let at = v.frames.partition_point(|x| x.pts <= f.pts);
                        v.frames.insert(at, f);
                    }
                }
                Err(_) => {
                    v.dec = None;
                }
            }
        }
        // Fim do fluxo: tira o que o decodificador ainda segura.
        if self.stream_ended && v.track.next_index() >= v.track.samples.len() {
            if let Some(dec) = v.dec.as_mut() {
                for f in dec.flush() {
                    let at = v.frames.partition_point(|x| x.pts <= f.pts);
                    v.frames.insert(at, f);
                }
            }
        }
    }

    fn present(&mut self, now: f64) {
        let Some(v) = self.video.as_mut() else { return };
        // O quadro da vez é o último com `pts <= agora`; parado (ou antes
        // de começar), o primeiro disponível.
        let mut pick = None;
        while v.frames.front().is_some_and(|f| f.pts <= now + 0.005) {
            if pick.is_some() {
                v.dropped += 1;
                LATE_DROP.add(1);
            }
            pick = v.frames.pop_front();
        }
        if pick.is_none() && v.shown.is_none() {
            pick = v.frames.pop_front();
        }
        let Some(f) = pick else { return };
        if v.shown == Some(f.pts) {
            return;
        }
        v.shown = Some(f.pts);
        if vstats::on() {
            QUEUE.add(v.frames.len() as u64);
            let now_i = Instant::now();
            if let Some(t) = v.last_sent {
                SENT_GAP_MS.add(now_i.duration_since(t).as_millis() as u64);
            }
            v.last_sent = Some(now_i);
        }
        (self.send)(ToRenderer::MediaFrame {
            id: self.id,
            w: f.width,
            h: f.height,
            rgba: f.rgba,
        });
    }

    fn emit(&mut self) {
        if self.silent {
            return;
        }
        self.last_emit = Instant::now();
        let st = self.state();
        (self.send)(ToRenderer::MediaState(st));
    }

    /// O estado para a página.
    pub fn state(&mut self) -> MediaStateMsg {
        MediaStateMsg {
            id: self.id,
            ready_state: 4,
            duration: self.duration,
            current_time: self.clock(),
            paused: !self.playing,
            ended: self.ended,
            error: false,
            waiting_for_key: self.waiting_for_key,
            audible: self.audio.as_ref().is_some_and(|a| !a.failed)
                && !self.muted
                && self.volume > 0.0,
            file: None,
        }
    }

    // ------------------------------------------------------- arquivo

    /// Para um arquivo: os avisos à página ficam com quem o usa.
    pub fn for_file(id: u32, send: impl Fn(ToRenderer) + Send + 'static) -> Self {
        MsePlayer {
            silent: true,
            ..MsePlayer::new(id, send)
        }
    }

    pub fn position(&mut self) -> f64 {
        self.clock()
    }

    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    /// Já saiu um quadro do ponto atual (ou não há vídeo a esperar)?
    pub fn painted(&self) -> bool {
        self.video.as_ref().map_or(true, |v| {
            let over = self.stream_ended
                && v.frames.is_empty()
                && v.track.next_index() >= v.track.samples.len();
            v.failed || v.shown.is_some() || over
        })
    }

    /// Faltam dados: som e relógio param até haver.
    pub fn set_starved(&mut self, on: bool) {
        if on != self.starved {
            self.pos = self.clock();
            self.starved = on;
            self.freeze();
        }
    }

    pub fn starved(&self) -> bool {
        self.starved
    }

    /// Todo o som, e tudo o que há para tocar, já está aqui?
    pub fn set_ends(&mut self, sound: bool, all: bool) {
        self.sound_ended = sound || all;
        self.stream_ended = all;
    }

    /// Recomeça em `t` sem nada guardado: as amostras de lá vêm depois.
    pub fn restart(&mut self, t: f64) {
        for tr in self.tracks_mut() {
            tr.samples.clear();
        }
        self.stream_ended = false;
        self.sound_ended = false;
        self.seek(t);
        for tr in self.tracks_mut() {
            tr.next_dts = None;
        }
    }

    /// Solta as amostras já tocadas que acabam antes de `t`.
    pub fn trim(&mut self, t: f64) {
        for tr in self.tracks_mut() {
            let next = tr.next_index();
            let n = tr.samples[..next]
                .iter()
                .take_while(|s| s.pts + s.duration < t)
                .count();
            // De uma vez: mexer na lista a cada quadro custa caro.
            if n >= 32 {
                tr.samples.drain(..n);
            }
        }
    }

    /// Faixa de som `key` que chega em PCM.
    pub fn raw_audio(&mut self, key: u32, rate: u32, channels: u16) {
        let mut a = AudioState::new(key);
        (a.raw, a.rate, a.channels) = (true, rate, channels);
        a.track.configs.push(Vec::new());
        self.audio = Some(a);
    }

    /// Frequência e canais da faixa em PCM.
    pub fn raw_format(&self) -> Option<(u32, u16)> {
        let a = self.audio.as_ref().filter(|a| a.raw)?;
        Some((a.rate, a.channels))
    }

    pub fn no_video(&mut self) {
        self.video = None;
    }

    /// Vídeo que chega em quadros prontos.
    pub fn raw_video(&mut self) {
        let mut v = VideoState::new(u32::MAX);
        v.raw = true;
        self.video = Some(v);
    }

    /// Cabe mais um quadro pronto?
    pub fn wants_frame(&self) -> bool {
        self.video
            .as_ref()
            .is_some_and(|v| v.raw && v.frames.len() < VIDEO_AHEAD)
    }

    pub fn push_frame(&mut self, f: VideoFrame, duration: f64) {
        if let Some(v) = self.video.as_mut() {
            v.raw_end = f.pts + duration;
            v.frames.push_back(f);
        }
    }

    /// Até onde há quadros prontos.
    pub fn frames_end(&self) -> f64 {
        self.video.as_ref().map_or(0.0, |v| v.raw_end)
    }
}

impl VideoState {
    fn new(key: u32) -> Self {
        VideoState {
            raw: false,
            raw_end: 0.0,
            track: Track::new(key),
            dec: None,
            dec_cfg: usize::MAX,
            frames: VecDeque::new(),
            shown: None,
            skip_before: 0.0,
            failed: false,
            decoded: 0,
            dropped: 0,
            last_sent: None,
        }
    }

    fn end_time(&self) -> f64 {
        match self.raw {
            true => self.raw_end,
            false => self.track.end_time(),
        }
    }
}

impl AudioState {
    fn new(key: u32) -> Self {
        AudioState {
            raw: false,
            written: 0,
            track: Track::new(key),
            dec: None,
            dec_cfg: usize::MAX,
            out: None,
            rate: 0,
            channels: 0,
            pending: Vec::new(),
            base: None,
            trim: 0,
            stretch: None,
            failed: false,
        }
    }
}

/// Escreve o PCM pendente num buffer do `waveOut`.
fn flush_pcm(a: &mut AudioState, playing: bool) {
    let pcm = std::mem::take(&mut a.pending);
    match a.stretch.as_mut().map(|s| s.push(&pcm)) {
        Some(fast) => write_pcm(a, &fast, playing),
        None => write_pcm(a, &pcm, playing),
    }
}

fn write_pcm(a: &mut AudioState, pcm: &[i16], playing: bool) {
    let Some(o) = a.out.as_mut().filter(|_| !pcm.is_empty()) else {
        return;
    };
    a.written += (pcm.len() / usize::from(a.channels.clamp(1, 2))) as u64;
    let _ = o.write_pcm_i16(pcm);
    if !playing {
        o.pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Sent = Arc<Mutex<Vec<Vec<u8>>>>;

    fn player(with_audio: bool) -> (MsePlayer, Sent) {
        let data = include_bytes!("../../../crates/rush-media/tests/data/prog.mp4");
        let (tracks, samples) = rush_media::demux_file(data).unwrap();
        let sent = Sent::default();
        let out = sent.clone();
        let mut m = MsePlayer::new(1, move |m| {
            if let ToRenderer::MediaFrame { rgba, .. } = m {
                out.lock().unwrap().push(rgba);
            }
        });
        let longest = tracks.iter().filter_map(|t| t.duration).reduce(f64::max);
        m.handle(MediaCommandKind::MseDuration(longest.unwrap()));
        let tracks = tracks.into_iter().map(|t| {
            let video = t.kind == rush_media::TrackKind::Video;
            MseTrackMsg {
                key: t.id,
                video,
                codec: t.codec,
                config: if video { t.avcc } else { t.asc },
                width: t.width,
                height: t.height,
                sample_rate: t.sample_rate,
                channels: t.channels,
            }
        });
        m.handle(MediaCommandKind::MseTracks(tracks.collect()));
        let samples = samples.into_iter().map(|s| MseSampleMsg {
            key: s.track_id,
            pts: s.pts,
            dts: s.dts,
            duration: s.duration,
            keyframe: s.keyframe,
            data: s.data,
            enc: None,
        });
        m.handle(MediaCommandKind::MseSamples(samples.collect()));
        m.handle(MediaCommandKind::MseEnd(true));
        m.set_volume(0.0, true);
        if !with_audio {
            m.audio = None;
        }
        (m, sent)
    }

    /// Dá passos até sair um quadro.
    fn first_frame(m: &mut MsePlayer, sent: &Sent) -> Vec<u8> {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            m.step();
            if let Some(f) = sent.lock().unwrap().first() {
                return f.clone();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("nenhum quadro em 20 s");
    }

    /// O alto-falante da aba segue o que se ouve de verdade.
    #[test]
    fn audible_only_with_sound_that_can_be_heard() {
        let (mut m, _) = player(true);
        m.set_volume(1.0, false);
        assert!(m.state().audible);
        m.set_volume(1.0, true);
        assert!(!m.state().audible);
        m.set_volume(0.0, false);
        assert!(!m.state().audible);
        let (mut m, _) = player(false);
        m.set_volume(1.0, false);
        assert!(!m.state().audible);
    }

    #[test]
    fn slow_start_still_shows_the_first_frame() {
        // Parado, o player mostra o quadro 0: a referência.
        let (mut m, sent) = player(false);
        let want = first_frame(&mut m, &sent);
        for audio in [false, true] {
            let (mut m, sent) = player(audio);
            m.handle(MediaCommandKind::Play);
            // Máquina ocupada: o primeiro passo demora a acontecer.
            std::thread::sleep(Duration::from_millis(300));
            assert!(
                first_frame(&mut m, &sent) == want,
                "pulou o começo (áudio: {audio})"
            );
            assert!(m.clock() < 0.05, "o relógio andou antes do quadro");
            // E o relógio anda depois dele.
            for _ in 0..60 {
                m.step();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(m.clock() > 0.1, "parou em {} (áudio: {audio})", m.clock());
        }
    }

    #[test]
    fn clock_waits_again_after_a_seek_and_reaches_the_end() {
        let (mut m, sent) = player(false);
        m.handle(MediaCommandKind::Play);
        first_frame(&mut m, &sent);
        m.handle(MediaCommandKind::Seek { time_secs: 0.4 });
        std::thread::sleep(Duration::from_millis(200));
        assert!((m.clock() - 0.4).abs() < 1e-6, "andou sem quadro");
        m.handle(MediaCommandKind::MseEnd(true));
        let end = Instant::now() + Duration::from_secs(20);
        while !m.ended && Instant::now() < end {
            m.step();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(m.ended, "não chegou ao fim; parou em {}", m.clock());
    }
}
