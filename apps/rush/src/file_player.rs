//! O arquivo único de `<video src>`/`<audio src>`: toca assim que há
//! cabeçalho e um pouco de dados, e o resto chega tocando.
//!
//! Quem baixa é o [`NetFile`]; quem toca é o [`MsePlayer`]. Aqui fica o meio
//! do caminho: uma [`Source`] por família de formato tira do arquivo o que
//! vai tocar logo, e o [`FilePlayer`] para quando falta, volta quando há, e
//! conta à página como vai (`readyState`, `buffered`, `networkState`...).

use std::sync::Arc;
use std::time::{Duration, Instant};

use rush_engine::ResourceLoader;
use rush_ipc::{MediaCommandKind, MediaFileMsg, MediaLoadMsg, ToRenderer, MAX_BUFFERED};

use crate::file_mp4::Mp4Source;
use crate::file_stream::StreamSource;
use crate::media_net::{Fail, NetFile, Status};
use crate::mse_player::MsePlayer;

/// Intervalo dos avisos à página.
const EMIT_EVERY: Duration = Duration::from_millis(100);
/// O que precisa haver à frente para começar e para voltar depois de faltar.
const START: f64 = 0.4;
const RESUME: f64 = 2.0;
/// Quanto se baixa à frente (s), e os limites em bytes.
const AHEAD: f64 = 30.0;
const AHEAD_MIN: f64 = (2 << 20) as f64;
const AHEAD_MAX: f64 = (32 << 20) as f64;
/// Um arquivo até este tamanho vem inteiro.
const SMALL: u64 = 16 << 20;
/// À frente de quem lê enquanto só se quer o cabeçalho.
pub const PROBE: u64 = 256 << 10;
/// O leitor que descobre o formato; a fonte o solta quando já pediu mais.
pub const SLOT_HEAD: u32 = 0;

/// O que o formato entrega ao player.
pub trait Source {
    /// Um passo: passa a `m` o que toca logo depois de `at`.
    fn feed(&mut self, net: &NetFile, m: &mut MsePlayer, at: f64, plan: &Plan);
    /// Tocar de `t`: `m` já esvaziado.
    fn seek(&mut self, net: &NetFile, m: &mut MsePlayer, t: f64);
    /// Faixas e tamanho já conhecidos?
    fn ready(&self) -> bool;
    /// Segundos prontos para tocar depois de `at` (infinito: até o fim).
    fn lead(&self, m: &MsePlayer, at: f64) -> f64;
    fn duration(&self) -> Option<f64>;
    fn buffered(&self, net: &NetFile, duration: f64) -> Vec<(f64, f64)>;
    fn size(&self) -> Option<(u32, u32)>;
    fn failure(&self) -> Option<Fail>;
}

/// Quanto buscar agora.
pub struct Plan {
    /// Vai tocar (ou a página pediu para já deixar pronto): adianta. Senão,
    /// só o bastante para o primeiro quadro.
    pub eager: bool,
    /// Bytes que cobrem os próximos [`AHEAD`] segundos.
    pub ahead: u64,
    pub total: Option<u64>,
}

/// O passo seguinte de um formato que ainda não se sabe qual é.
pub enum Found {
    Wait,
    Source(Box<dyn Source>),
}

pub struct FilePlayer {
    id: u32,
    send: Box<dyn Fn(ToRenderer) + Send>,
    load: MediaLoadMsg,
    net: NetFile,
    /// `None`: ainda se descobre o formato.
    source: Option<Box<dyn Source>>,
    m: MsePlayer,
    /// `false`: só os metadados, até o primeiro `play()`.
    eager: bool,
    failure: Option<Fail>,
    /// Buscas recebidas e se a última ainda espera dados.
    seeks: u32,
    seeking: bool,
    /// Já faltaram dados no meio: volta com mais folga.
    waited: bool,
    /// Bytes recebidos no último aviso.
    told: u64,
    last_emit: Instant,
}

impl FilePlayer {
    pub fn new(
        id: u32,
        load: MediaLoadMsg,
        loader: Arc<dyn ResourceLoader>,
        send: impl Fn(ToRenderer) + Send + Clone + 'static,
    ) -> FilePlayer {
        let net = NetFile::open(&load.url, loader);
        FilePlayer {
            id,
            m: MsePlayer::for_file(id, send.clone()),
            send: Box::new(send),
            eager: !load.metadata_only,
            load,
            net,
            source: None,
            failure: None,
            seeks: 0,
            seeking: false,
            waited: false,
            told: 0,
            last_emit: Instant::now(),
        }
    }

    pub fn set_tab_muted(&mut self, on: bool) {
        self.m.set_tab_muted(on);
    }

    pub fn handle(&mut self, cmd: MediaCommandKind) {
        match cmd {
            MediaCommandKind::Play => {
                self.eager = true;
                if self.m.ended() {
                    self.seek(0.0);
                }
                self.m.handle(MediaCommandKind::Play);
            }
            MediaCommandKind::Seek { time_secs } => {
                self.seeks = self.seeks.wrapping_add(1);
                self.seek(time_secs);
            }
            c @ (MediaCommandKind::Pause
            | MediaCommandKind::SetVolume { .. }
            | MediaCommandKind::SetPlaybackRate(_)) => {
                self.m.handle(c);
            }
            // Comandos de MSE sem `MseOpen` antes: ignorados.
            _ => return,
        }
        self.emit();
    }

    fn seek(&mut self, t: f64) {
        let end = self.source.as_ref().and_then(|s| s.duration());
        let t = t.clamp(0.0, end.unwrap_or(f64::MAX));
        self.seeking = true;
        self.waited = false;
        self.m.restart(t);
        // Sem a fonte ainda, ela começa do ponto em que o player está.
        if let Some(s) = self.source.as_mut() {
            s.seek(&self.net, &mut self.m, t);
        }
    }

    pub fn step(&mut self) -> Duration {
        let st = self.net.status();
        if self.failure.is_none() {
            self.advance(&st);
        }
        let blank = !self.m.painted();
        let wait = self.m.step();
        // O primeiro quadro muda o `readyState`: a página sabe na hora.
        if self.last_emit.elapsed() >= EMIT_EVERY || (blank && self.m.painted()) {
            self.emit();
        }
        match self.failure {
            Some(_) => Duration::from_millis(200),
            // Falta algo para mostrar: o próximo pedaço vale assim que chega.
            None if self.source.is_none() || self.m.starved() || !self.m.painted() => {
                Duration::from_millis(3)
            }
            None => wait,
        }
    }

    fn advance(&mut self, st: &Status) {
        let at = self.m.position();
        if self.source.is_none() {
            match sniff(self.id, &self.net, st) {
                Ok(Found::Source(mut s)) => {
                    if at > 0.0 {
                        s.seek(&self.net, &mut self.m, at);
                    }
                    self.source = Some(s);
                }
                Ok(Found::Wait) => {}
                Err(f) => return self.fail(st.error.unwrap_or(f)),
            }
        }
        let Some(source) = self.source.as_mut() else {
            // Nada chegou ainda: a rede é que diz se vai chegar.
            if let Some(f) = st.error {
                self.fail(f);
            }
            self.m.set_starved(true);
            return;
        };
        let duration = source.duration();
        let plan = Plan {
            eager: self.eager,
            ahead: ahead(st.total, duration),
            total: st.total,
        };
        source.feed(&self.net, &mut self.m, at, &plan);
        if let Some(f) = source.failure() {
            return self.fail(st.error.unwrap_or(f));
        }
        let known = source.duration().unwrap_or(f64::INFINITY);
        if source.ready() {
            self.m.handle(MediaCommandKind::MseDuration(known));
        }
        let lead = source.lead(&self.m, at);
        let enough = if self.waited { RESUME } else { START };
        if !self.m.starved() {
            if lead < 0.05 {
                self.waited |= self.m.playing() && self.m.painted() && !self.seeking;
                self.m.set_starved(true);
            }
        } else if lead >= enough {
            self.m.set_starved(false);
        } else if let Some(f) = st.error {
            // Tocou tudo o que havia e não vem mais.
            return self.fail(f);
        }
        if self.seeking && source.ready() && self.m.painted() && lead >= START {
            self.seeking = false;
            self.emit();
        }
    }

    fn fail(&mut self, f: Fail) {
        self.failure = Some(f);
        self.m.handle(MediaCommandKind::Pause);
        self.emit();
    }

    /// `HTMLMediaElement.readyState`.
    fn ready_state(&self, at: f64, buffered: &[(f64, f64)], st: &Status) -> u8 {
        let Some(s) = self.source.as_ref().filter(|s| s.ready()) else {
            return 0;
        };
        if !self.m.painted() || self.seeking {
            return 1;
        }
        if self.m.starved() {
            return 2;
        }
        let end = s.duration().unwrap_or(f64::INFINITY);
        let have = buffered
            .iter()
            .find(|r| r.0 <= at + 0.3 && at <= r.1)
            .map_or(0.0, |r| r.1 - at);
        // Nada mais vem antes de tocar (só se pediram os metadados, ou a
        // janela está cheia): é o que há para esperar, como no Chrome.
        let full = !self.eager || st.complete || (!st.loading && have > 1.0);
        let keeps_up = match (st.speed, st.total) {
            (Some(v), Some(t)) if end.is_finite() && end > 0.0 => v > 1.2 * t as f64 / end,
            _ => false,
        };
        if full || have >= AHEAD * 0.7 || at + have >= end - 0.3 || (keeps_up && have > 1.0) {
            4
        } else {
            3
        }
    }

    fn emit(&mut self) {
        self.last_emit = Instant::now();
        let net = self.net.status();
        let mut st = self.m.state();
        let duration = self.source.as_ref().and_then(|s| s.duration());
        let mut buffered = match &self.source {
            Some(s) => s.buffered(&self.net, duration.unwrap_or(f64::INFINITY)),
            None => Vec::new(),
        };
        buffered.truncate(MAX_BUFFERED);
        st.ready_state = self.ready_state(st.current_time, &buffered, &net);
        st.duration = match &self.source {
            Some(s) if s.ready() => duration.unwrap_or(f64::INFINITY),
            _ => f64::NAN,
        };
        st.error = self.failure.is_some();
        let ready = self.source.as_ref().is_some_and(|s| s.ready());
        st.file = Some(MediaFileMsg {
            load: self.load.load,
            seeks: self.seeks,
            seeking: self.seeking,
            loading: self.failure.is_none() && (net.loading || !ready),
            stalled: self.failure.is_none() && net.stalled,
            progress: net.received > self.told,
            buffered,
            size: self.source.as_ref().and_then(|s| s.size()),
            failure: self.failure.map_or(0, |f| f as u8),
        });
        self.told = net.received;
        (self.send)(ToRenderer::MediaState(st));
    }
}

/// Bytes que cobrem os próximos segundos.
fn ahead(total: Option<u64>, duration: Option<f64>) -> u64 {
    match (total, duration) {
        (Some(t), _) if t <= SMALL => u64::MAX,
        (Some(t), Some(d)) if d > 0.0 => (t as f64 / d * AHEAD).clamp(AHEAD_MIN, AHEAD_MAX) as u64,
        _ => AHEAD_MIN as u64 * 2,
    }
}

/// Descobre o formato pelos primeiros bytes.
fn sniff(id: u32, net: &NetFile, st: &Status) -> Result<Found, Fail> {
    let n = st.total.unwrap_or(12).min(12);
    if st.total.is_some_and(|t| t < 12) {
        return Err(Fail::Source);
    }
    let Some(b) = net.read(0, n as usize) else {
        net.want(SLOT_HEAD, 0, n, PROBE);
        return Ok(Found::Wait);
    };
    let boxes: [&[u8]; 8] = [
        b"ftyp", b"moov", b"free", b"skip", b"wide", b"mdat", b"styp", b"pnot",
    ];
    Ok(Found::Source(if boxes.contains(&&b[4..8]) {
        Box::new(Mp4Source::new(id))
    } else {
        Box::new(StreamSource::new(id, net, &st.kind, &b))
    }))
}

#[cfg(test)]
pub(crate) mod tests;
