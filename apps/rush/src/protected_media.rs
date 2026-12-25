//! O caminho protegido de um `<video>`: o `MediaSource` da página tocando
//! no Media Engine do sistema ([`ProtectedPlayer`]), com as chaves do CDM
//! PlayReady ([`crate::playready`]).
//!
//! O renderer manda os segmentos inteiros (`MediaCommandKind::Protected*`)
//! e os comandos de sempre (duração, fim do fluxo, play/pause/busca/volume/
//! velocidade); cada `SourceBuffer` da página vira um do sistema. Daqui
//! voltam para a página o estado do elemento (`currentTime`, `ended`,
//! `error`, `waitingforkey`) como `MediaState`, e um quadro preto no tamanho
//! do vídeo para o renderer dar lugar ao `<video>` (a imagem de verdade só
//! o compositor do sistema vê: a sobreposição do DirectComposition em
//! [`crate::overlay`] a põe no retângulo do `VideoLayer` do elemento).
//!
//! `buffered`, `readyState`, os eventos do `SourceBuffer` e o `encrypted`
//! continuam saindo do demuxer do renderer (a contabilidade da página); o
//! sistema só toca.
//!
//! Tudo que chega do renderer é conferido: tetos de `SourceBuffer`s e do
//! que fica esperando a fonte abrir.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rush_ipc::{MediaCommandKind, MediaStateMsg, ToRenderer, MAX_PROTECTED_BUFFERS};
use rush_mfplayer::{BufferId, PlayerConfig, PlayerControl, PlayerEvent, ProtectedPlayer};

use crate::playready::log_on;

/// O que espera a fonte abrir, no máximo (bytes de segmentos).
const MAX_PENDING_BYTES: usize = 256 << 20;
/// Intervalo dos avisos de estado enquanto toca.
const STATE_EVERY: Duration = Duration::from_millis(200);
/// Largura máxima do quadro preto que reserva o lugar do vídeo.
const PLACEHOLDER_MAX_W: u32 = 1280;

enum In {
    Cmd(MediaCommandKind),
    Keys(Option<rush_mfplayer::Cdm>),
    Ev(PlayerEvent),
    Stop,
}

/// Um `<video>` no caminho protegido (dono da thread). Ao soltar, encerra
/// o player e o tira da sobreposição.
pub struct ProtectedSession {
    tx: Sender<In>,
    thread: Option<JoinHandle<()>>,
}

impl ProtectedSession {
    /// Cria o player do elemento `media` da aba servida por `host` e liga as
    /// chaves (`cdm`, se já houver).
    pub fn start(
        media: u32,
        host: u64,
        cdm: Option<rush_mfplayer::Cdm>,
        volume: f32,
        muted: bool,
        send: impl Fn(ToRenderer) + Send + 'static,
    ) -> ProtectedSession {
        let (tx, rx) = channel();
        let events = tx.clone();
        let thread = std::thread::Builder::new()
            .name(format!("rush-protegido-{media}"))
            .spawn(move || {
                let config = PlayerConfig {
                    hwnd: crate::overlay::window(),
                    volume: Some(f64::from(volume)),
                    muted,
                };
                let player = match ProtectedPlayer::new(config, move |e| {
                    let _ = events.send(In::Ev(e));
                }) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("[protegido] player do sistema indisponível: {e}");
                        send(ToRenderer::MediaState(MediaStateMsg {
                            id: media,
                            ready_state: 0,
                            duration: f64::NAN,
                            current_time: 0.0,
                            paused: true,
                            ended: false,
                            error: true,
                            waiting_for_key: false,
                            audible: false,
                            file: None,
                        }));
                        return;
                    }
                };
                if let Some(c) = cdm.as_ref() {
                    player.set_media_keys(Some(c));
                }
                crate::overlay::register(host, media, player.control());
                if log_on() {
                    eprintln!(
                        "[protegido] el={media}: player do sistema criado (chaves: {})",
                        cdm.is_some()
                    );
                }
                let mut run = Run {
                    media,
                    control: player.control(),
                    send: Box::new(send),
                    open: false,
                    pending: VecDeque::new(),
                    pending_bytes: 0,
                    buffers: HashMap::new(),
                    waiting_key: false,
                    audible: volume > 0.0 && !muted,
                    error: false,
                    last: None,
                    last_emit: Instant::now(),
                    placeholder: None,
                    last_log: Instant::now(),
                };
                loop {
                    match rx.recv_timeout(STATE_EVERY) {
                        Ok(In::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                        Ok(In::Cmd(c)) => run.command(c),
                        Ok(In::Keys(k)) => run.control.set_media_keys(k.as_ref()),
                        Ok(In::Ev(e)) => run.event(e),
                        Err(RecvTimeoutError::Timeout) => {}
                    }
                    run.tick();
                }
                crate::overlay::unregister(host, media);
                drop(run);
                drop(player);
                if log_on() {
                    eprintln!("[protegido] el={media}: player encerrado");
                }
            })
            .ok();
        ProtectedSession { tx, thread }
    }

    /// Um comando da página.
    pub fn command(&self, c: MediaCommandKind) {
        let _ = self.tx.send(In::Cmd(c));
    }

    /// `setMediaKeys` depois de criado.
    pub fn set_media_keys(&self, cdm: Option<rush_mfplayer::Cdm>) {
        let _ = self.tx.send(In::Keys(cdm));
    }
}

impl Drop for ProtectedSession {
    fn drop(&mut self) {
        let _ = self.tx.send(In::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Operação na fila de um `SourceBuffer` (na ordem da página: o
/// `timestampOffset` vale para os segmentos anexados depois dele).
enum Op {
    Append(Vec<u8>),
    Remove(f64, f64),
    Offset(f64),
    Window(f64, f64),
}

struct Buf {
    id: BufferId,
    queue: VecDeque<Op>,
    /// Um `append`/`remove` em curso no sistema.
    busy: bool,
}

struct Run {
    media: u32,
    control: PlayerControl,
    send: Box<dyn Fn(ToRenderer) + Send>,
    /// O `sourceopen` do sistema já veio.
    open: bool,
    /// Comandos que esperam a fonte abrir.
    pending: VecDeque<MediaCommandKind>,
    pending_bytes: usize,
    /// `SourceBuffer` da página → do sistema.
    buffers: HashMap<u32, Buf>,
    waiting_key: bool,
    /// Nem mudo nem no volume zero.
    audible: bool,
    error: bool,
    /// Último estado mandado: tempo, pausado, fim, erro, esperando chave.
    last: Option<(f64, bool, bool, bool, bool)>,
    last_emit: Instant,
    /// Tamanho do quadro preto já mandado.
    placeholder: Option<(u32, u32)>,
    last_log: Instant,
}

impl Run {
    fn command(&mut self, c: MediaCommandKind) {
        if !self.open {
            let size = match &c {
                MediaCommandKind::ProtectedAppend { data, .. } => data.len(),
                _ => 0,
            };
            if self.pending_bytes + size > MAX_PENDING_BYTES {
                eprintln!(
                    "[protegido] el={}: segmentos demais antes do sourceopen",
                    self.media
                );
                self.fail();
                return;
            }
            self.pending_bytes += size;
            self.pending.push_back(c);
            return;
        }
        match c {
            MediaCommandKind::ProtectedAddBuffer { sb, mime } => {
                if self.buffers.contains_key(&sb) || self.buffers.len() >= MAX_PROTECTED_BUFFERS {
                    eprintln!("[protegido] el={}: SourceBuffer {sb} recusado", self.media);
                    self.fail();
                    return;
                }
                match self.control.add_source_buffer(&mime) {
                    Ok(id) => {
                        if log_on() {
                            eprintln!(
                                "[protegido] el={}: addSourceBuffer({mime}) = {id:?}",
                                self.media
                            );
                        }
                        self.buffers.insert(
                            sb,
                            Buf {
                                id,
                                queue: VecDeque::new(),
                                busy: false,
                            },
                        );
                    }
                    Err(e) => {
                        eprintln!(
                            "[protegido] el={}: addSourceBuffer({mime}): {e}",
                            self.media
                        );
                        self.fail();
                    }
                }
            }
            MediaCommandKind::ProtectedRemoveBuffer { sb } => {
                if let Some(b) = self.buffers.remove(&sb) {
                    self.control.remove_source_buffer(b.id);
                }
            }
            MediaCommandKind::ProtectedAppend { sb, data } => self.enqueue(sb, Op::Append(data)),
            MediaCommandKind::ProtectedRemove { sb, start, end } => {
                self.enqueue(sb, Op::Remove(start, end))
            }
            MediaCommandKind::ProtectedTimestampOffset { sb, offset } => {
                self.enqueue(sb, Op::Offset(offset))
            }
            MediaCommandKind::ProtectedAppendWindow { sb, start, end } => {
                self.enqueue(sb, Op::Window(start, end))
            }
            MediaCommandKind::ProtectedAbort { sb } => {
                if let Some(b) = self.buffers.get_mut(&sb) {
                    b.queue.clear();
                    b.busy = false;
                    self.control.abort(b.id);
                }
            }
            MediaCommandKind::MseDuration(d) => {
                if !d.is_nan() {
                    self.control.set_duration(d);
                }
            }
            MediaCommandKind::MseEnd(true) => self.control.end_of_stream(None),
            MediaCommandKind::Play => self.control.play(),
            MediaCommandKind::Pause => self.control.pause(),
            MediaCommandKind::Seek { time_secs } => self.control.seek(time_secs),
            MediaCommandKind::SetVolume { volume, muted } => {
                self.audible = !muted && volume > 0.0;
                self.control.set_volume(f64::from(volume));
                self.control.set_muted(muted);
            }
            MediaCommandKind::SetPlaybackRate(r) => self.control.set_playback_rate(r),
            // O resto (amostras demuxadas, reabertura) não vale aqui.
            _ => {}
        }
    }

    fn enqueue(&mut self, sb: u32, op: Op) {
        let Some(b) = self.buffers.get_mut(&sb) else {
            // Página pedindo um `SourceBuffer` que não criou aqui.
            return;
        };
        b.queue.push_back(op);
        self.pump(sb);
    }

    /// Começa as próximas operações do `SourceBuffer`: as de propriedade na
    /// hora, um `append`/`remove` de cada vez.
    fn pump(&mut self, sb: u32) {
        let Some(b) = self.buffers.get_mut(&sb) else {
            return;
        };
        while !b.busy {
            match b.queue.pop_front() {
                None => return,
                Some(Op::Offset(t)) => self.control.set_timestamp_offset(b.id, t),
                Some(Op::Window(a, z)) => self.control.set_append_window(b.id, a, z),
                Some(Op::Append(data)) => {
                    b.busy = true;
                    self.control.append(b.id, data);
                }
                Some(Op::Remove(a, z)) => {
                    b.busy = true;
                    self.control.remove(b.id, a, z);
                }
            }
        }
    }

    fn event(&mut self, e: PlayerEvent) {
        match e {
            PlayerEvent::SourceOpen => {
                if log_on() {
                    eprintln!("[protegido] el={}: sourceopen", self.media);
                }
                self.open = true;
                self.pending_bytes = 0;
                for c in std::mem::take(&mut self.pending) {
                    self.command(c);
                }
            }
            PlayerEvent::UpdateEnd(id) => {
                let sb = self
                    .buffers
                    .iter_mut()
                    .find(|(_, b)| b.id == id)
                    .map(|(sb, b)| {
                        b.busy = false;
                        *sb
                    });
                if let Some(sb) = sb {
                    self.pump(sb);
                }
            }
            PlayerEvent::BufferError(id, hr) => {
                eprintln!(
                    "[protegido] el={}: erro ao anexar em {id:?}: 0x{hr:08X}",
                    self.media
                );
                self.fail();
            }
            PlayerEvent::Error { code, hresult } => {
                eprintln!(
                    "[protegido] el={}: MediaError {code} (0x{hresult:08X})",
                    self.media
                );
                self.fail();
            }
            PlayerEvent::WaitingForKey => {
                if log_on() {
                    eprintln!("[protegido] el={}: waitingforkey", self.media);
                }
                self.waiting_key = true;
                self.emit(true);
            }
            PlayerEvent::Encrypted { init_data_type, .. } => {
                // O `encrypted` da página sai do demuxer do renderer.
                if log_on() {
                    eprintln!(
                        "[protegido] el={}: o sistema achou dados {init_data_type}",
                        self.media
                    );
                }
            }
            PlayerEvent::VideoSize { width, height } => self.placeholder(width, height),
            PlayerEvent::Media(n) => {
                if n == "playing" {
                    self.waiting_key = false;
                }
                if log_on() && n != "timeupdate" && n != "progress" {
                    let st = self.control.state();
                    eprintln!(
                        "[protegido] el={}: {n} (t={:.2}, readyState={}, protegido={})",
                        self.media, st.current_time, st.ready_state, st.protected
                    );
                }
                self.emit(n != "timeupdate");
            }
            _ => {}
        }
    }

    fn fail(&mut self) {
        if !self.error {
            self.error = true;
            self.emit(true);
        }
    }

    /// Manda o estado se mudou (o tempo, no ritmo de [`STATE_EVERY`]).
    fn emit(&mut self, now: bool) {
        let st = self.control.state();
        if st.current_time > 0.0 && self.waiting_key {
            if let Some((t, ..)) = self.last {
                if st.current_time > t + 0.05 {
                    self.waiting_key = false;
                }
            }
        }
        let time = if st.current_time.is_finite() {
            st.current_time.max(0.0)
        } else {
            0.0
        };
        let cur = (time, st.paused, st.ended, self.error, self.waiting_key);
        let changed = match self.last {
            None => true,
            Some(l) => {
                l.1 != cur.1
                    || l.2 != cur.2
                    || l.3 != cur.3
                    || l.4 != cur.4
                    || (l.0 - cur.0).abs() > 0.01
            }
        };
        if !changed || (!now && self.last_emit.elapsed() < STATE_EVERY) {
            return;
        }
        self.last = Some(cur);
        self.last_emit = Instant::now();
        (self.send)(ToRenderer::MediaState(MediaStateMsg {
            id: self.media,
            ready_state: st.ready_state.min(4) as u8,
            duration: st.duration,
            current_time: time,
            paused: st.paused,
            ended: st.ended,
            error: self.error,
            waiting_for_key: self.waiting_key,
            audible: self.audible,
            file: None,
        }));
    }

    fn tick(&mut self) {
        self.emit(false);
        if log_on() && self.last_log.elapsed() >= Duration::from_secs(2) {
            self.last_log = Instant::now();
            let st = self.control.state();
            if st.source_open {
                eprintln!(
                    "[protegido] el={}: t={:.2} readyState={} pausado={} quadros={} descartados={} protegido={} vídeo={}x{} buffered={:?}",
                    self.media,
                    st.current_time,
                    st.ready_state,
                    st.paused,
                    st.frames_rendered,
                    st.frames_dropped,
                    st.protected,
                    st.video_size.0,
                    st.video_size.1,
                    st.buffered
                );
            }
        }
    }

    /// Um quadro preto no tamanho do vídeo (reduzido, mantendo a
    /// proporção): o renderer passa a ter um `VideoLayer` para o elemento,
    /// e a sobreposição se posiciona por ele.
    fn placeholder(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        let (w, h) = if width > PLACEHOLDER_MAX_W {
            let h = (u64::from(height) * u64::from(PLACEHOLDER_MAX_W) / u64::from(width)).max(1);
            (PLACEHOLDER_MAX_W, h.min(16384) as u32)
        } else {
            (width, height.min(16384))
        };
        if self.placeholder == Some((w, h)) {
            return;
        }
        self.placeholder = Some((w, h));
        let mut rgba = vec![0u8; w as usize * h as usize * 4];
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        (self.send)(ToRenderer::MediaFrame {
            id: self.media,
            w,
            h,
            rgba,
        });
    }
}
