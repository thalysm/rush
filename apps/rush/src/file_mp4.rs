//! MP4 com H.264 e AAC (progressivo ou fragmentado) para o [`FilePlayer`]:
//! o índice diz onde está cada amostra e elas vão ao player pouco antes da
//! hora. Outro codec dentro do MP4 passa ao [`StreamSource`].
//!
//! [`FilePlayer`]: crate::file_player::FilePlayer

use rush_ipc::{MediaCommandKind, MseSampleMsg, MseTrackMsg};
use rush_media::{FileIndex, IndexTrack, Progress, TrackKind};

use crate::file_player::{Plan, Source, PROBE, SLOT_HEAD};
use crate::file_stream::StreamSource;
use crate::media_net::{Fail, NetFile};
use crate::mse_player::MsePlayer;

/// Leitores do arquivo: o índice e um por faixa.
const SLOT_INDEX: u32 = SLOT_HEAD;
const SLOT_TRACK: u32 = 1;
/// Segundos passados ao player à frente do relógio.
const LOAD: f64 = 3.0;
/// Segundos pedidos sem demora à rede.
const SOON: f64 = 1.0;
/// Até onde o índice de um arquivo fragmentado vai à frente (s).
const INDEX_AHEAD: f64 = 40.0;

/// Uma faixa que toca e a próxima amostra dela.
struct Feed {
    ix: usize,
    next: usize,
}

pub struct Mp4Source {
    id: u32,
    index: FileIndex,
    feeds: Vec<Feed>,
    /// Busca para um ponto que o índice ainda não alcançou.
    pending: Option<f64>,
    failure: Option<Fail>,
    /// Codec que não é daqui: outro caminho assume.
    other: Option<StreamSource>,
}

fn usable(t: &IndexTrack) -> bool {
    let mime = format!("video/mp4; codecs=\"{}\"", t.info.codec);
    rush_media::codecs::mse_supported(&mime)
}

/// Bytes da amostra `from` até a última que começa antes de `t`.
fn span(t: &IndexTrack, from: usize, until: f64) -> u64 {
    let s = &t.samples;
    let n = s.partition_point(|x| x.dts <= until).max(from + 1);
    s[n - 1].end_offset().saturating_sub(s[from].offset)
}

impl Mp4Source {
    pub fn new(id: u32) -> Self {
        Mp4Source {
            id,
            index: FileIndex::new(),
            feeds: Vec::new(),
            pending: None,
            failure: None,
            other: None,
        }
    }

    /// Até onde todas as faixas estão no índice (s).
    fn indexed(&self) -> f64 {
        if self.index.complete() {
            return f64::INFINITY;
        }
        self.feeds
            .iter()
            .map(|f| self.index.tracks[f.ix].end())
            .fold(f64::INFINITY, f64::min)
    }

    /// Lê mais do índice, se falta. `true`: espera a rede para isso.
    fn grow(&mut self, net: &NetFile, m: &mut MsePlayer, at: f64, plan: &Plan) -> bool {
        let until = self.pending.unwrap_or(at) + if plan.eager { INDEX_AHEAD } else { LOAD };
        // Bastantes caixas por passo, sem prender o player.
        for _ in 0..64 {
            let known = self.index.ready();
            if self.index.complete() || (known && self.indexed() > until) {
                break;
            }
            match self.index.advance(plan.total, &|p, n| net.read(p, n)) {
                Ok(Progress::Need(p, n)) => {
                    // Folga: o que vem depois do cabeçalho costuma ser o
                    // próximo pedido, e a mesma conexão serve.
                    net.want(SLOT_INDEX, p, n, n.max(PROBE));
                    return true;
                }
                Ok(_) if !known && self.index.ready() => self.open(net, m, at),
                Ok(_) => {}
                Err(e) => {
                    self.failure = Some(if known { Fail::Decode } else { Fail::Source });
                    if std::env::var_os("RUSH_MSE_LOG").is_some() {
                        eprintln!("[mídia] MP4: {e:?}");
                    }
                    break;
                }
            }
            if self.other.is_some() {
                break;
            }
        }
        false
    }

    /// As faixas apareceram: configura o player.
    fn open(&mut self, net: &NetFile, m: &mut MsePlayer, at: f64) {
        let find = |kind| {
            let is = |t: &IndexTrack| t.info.kind == kind && usable(t);
            self.index.tracks.iter().position(is)
        };
        let (v, a) = (find(TrackKind::Video), find(TrackKind::Audio));
        let has_video = |t: &IndexTrack| t.info.kind == TrackKind::Video;
        let film = self.index.tracks.iter().any(has_video);
        if v.is_none() && (film || a.is_none()) {
            let mut s = StreamSource::other_mp4(self.id, net, film);
            if at > 0.0 {
                s.seek(net, m, at);
            }
            self.other = Some(s);
            return;
        }
        let tracks = v.into_iter().chain(a).map(|ix| {
            self.feeds.push(Feed { ix, next: 0 });
            let t = &self.index.tracks[ix].info;
            let video = t.kind == TrackKind::Video;
            MseTrackMsg {
                key: t.id,
                video,
                codec: t.codec.clone(),
                config: if video { t.avcc.clone() } else { t.asc.clone() },
                width: t.width,
                height: t.height,
                sample_rate: t.sample_rate,
                channels: t.channels,
            }
        });
        m.handle(MediaCommandKind::MseTracks(tracks.collect()));
        if at > 0.0 {
            m.restart(at);
            self.pending = Some(at);
        }
    }

    /// Amostras prontas de uma faixa, até `until`.
    fn take(&mut self, i: usize, net: &NetFile, until: f64) -> Vec<MseSampleMsg> {
        let Feed { ix, next } = self.feeds[i];
        let t = &self.index.tracks[ix];
        let mut out = Vec::new();
        for s in &t.samples[next.min(t.samples.len())..] {
            if s.dts > until {
                break;
            }
            let Some(data) = net.read(s.offset, s.size as usize) else {
                break;
            };
            out.push(MseSampleMsg {
                key: t.info.id,
                pts: s.pts(),
                dts: s.dts,
                duration: f64::from(s.duration),
                keyframe: s.keyframe,
                data,
                enc: None,
            });
        }
        self.feeds[i].next += out.len();
        out
    }

    /// Passa ao player o que toca logo e pede à rede o que vem depois.
    fn play_on(&mut self, net: &NetFile, m: &mut MsePlayer, at: f64, plan: &Plan) {
        if self.other.is_some() || !self.index.ready() || self.failure.is_some() {
            return;
        }
        if let Some(t) = self.pending {
            if self.indexed() < t + 0.5 {
                return;
            }
            self.pending = None;
            for f in &mut self.feeds {
                f.next = self.index.tracks[f.ix].seek(t);
            }
        }
        let idle = !plan.eager && m.painted() && self.lead(m, at) >= SOON / 2.0;
        for i in 0..self.feeds.len() {
            let slot = SLOT_TRACK + i as u32;
            if !idle {
                let batch = self.take(i, net, at + LOAD);
                if !batch.is_empty() {
                    m.samples(batch);
                }
            }
            let Feed { ix, next } = self.feeds[i];
            let t = &self.index.tracks[ix];
            match t.samples.get(next).filter(|_| !idle) {
                Some(s) => {
                    let need = span(t, next, at.max(s.dts) + SOON);
                    let ahead = if plan.eager { plan.ahead } else { need };
                    net.want(slot, s.offset, need, ahead);
                }
                None => net.forget(slot),
            }
        }
        m.trim(at - 1.0);
        let over = |f: &&Feed| {
            let t = &self.index.tracks[f.ix];
            self.index.complete() && f.next >= t.samples.len()
        };
        let sound = |f: &&Feed| self.index.tracks[f.ix].info.kind == TrackKind::Audio;
        m.set_ends(
            self.feeds.iter().filter(sound).all(|f| over(&f)),
            self.feeds.iter().all(|f| over(&f)),
        );
    }
}

impl Source for Mp4Source {
    fn feed(&mut self, net: &NetFile, m: &mut MsePlayer, at: f64, plan: &Plan) {
        if let Some(o) = self.other.as_mut() {
            return o.feed(net, m, at, plan);
        }
        let waits = self.grow(net, m, at, plan);
        self.play_on(net, m, at, plan);
        // Só depois dos pedidos das faixas, que seguem na mesma conexão.
        if !waits {
            net.forget(SLOT_INDEX);
        }
    }

    fn seek(&mut self, net: &NetFile, m: &mut MsePlayer, t: f64) {
        match self.other.as_mut() {
            Some(o) => o.seek(net, m, t),
            None => self.pending = Some(t),
        }
    }

    fn ready(&self) -> bool {
        match &self.other {
            Some(o) => o.ready(),
            None => !self.feeds.is_empty(),
        }
    }

    fn lead(&self, m: &MsePlayer, at: f64) -> f64 {
        if let Some(o) = &self.other {
            return o.lead(m, at);
        }
        if self.pending.is_some() || self.feeds.is_empty() {
            return 0.0;
        }
        self.feeds
            .iter()
            .map(|f| {
                let s = &self.index.tracks[f.ix].samples;
                match s.get(f.next) {
                    Some(s) => (s.dts - at).max(0.0),
                    None if self.index.complete() => f64::INFINITY,
                    None => (s.last().map_or(0.0, |s| s.end()) - at).max(0.0),
                }
            })
            .fold(f64::INFINITY, f64::min)
    }

    fn duration(&self) -> Option<f64> {
        match &self.other {
            Some(o) => o.duration(),
            None => self.index.duration(),
        }
    }

    fn buffered(&self, net: &NetFile, duration: f64) -> Vec<(f64, f64)> {
        if let Some(o) = &self.other {
            return o.buffered(net, duration);
        }
        let plays = |i: usize| self.feeds.iter().any(|f| f.ix == i);
        self.index
            .buffered(&net.stored(), plays)
            .ranges()
            .iter()
            .map(|&(a, b)| (a.min(duration), b.min(duration)))
            .filter(|r| r.1 > r.0)
            .collect()
    }

    fn size(&self) -> Option<(u32, u32)> {
        if let Some(o) = &self.other {
            return o.size();
        }
        self.feeds
            .iter()
            .map(|f| &self.index.tracks[f.ix].info)
            .find(|t| t.kind == TrackKind::Video)
            .map(|t| (t.width, t.height))
    }

    fn failure(&self) -> Option<Fail> {
        self.failure
            .or_else(|| self.other.as_ref().and_then(|o| o.failure()))
    }
}
