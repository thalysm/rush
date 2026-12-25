//! Índice de um MP4 lido aos poucos: onde está cada amostra, sem os bytes
//! dela. Serve ao `<video src>` que toca enquanto o arquivo chega.
//!
//! [`FileIndex::advance`] anda de caixa em caixa pedindo só o que precisa: o
//! `mdat` é pulado pelo tamanho, então um `moov` no fim do arquivo é achado
//! com um pedido por faixa. Num MP4 fragmentado o índice cresce a cada
//! `moof`.

use crate::bits::{child, head, Head};
use crate::mp4::parse_moov;
use crate::{fail, FragmentedParser, MediaError, Res, TimeRanges, TrackInfo, TrackKind};

/// Maior `moov`/`moof` aceito.
const MAX_BOX: u64 = 64 << 20;
/// Amostras por faixa (mais de 10 h de vídeo e som).
const MAX_SAMPLES: usize = 2 << 20;
/// Amostras conferidas em cada ponta de uma faixa de bytes: a ordem de
/// apresentação difere da de decodificação por poucos quadros.
const REORDER: usize = 16;

/// Uma amostra: onde está e quando toca (segundos).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampleLoc {
    pub offset: u64,
    pub dts: f64,
    /// `pts - dts`.
    composition: f32,
    pub duration: f32,
    pub size: u32,
    pub keyframe: bool,
}

impl SampleLoc {
    pub fn pts(&self) -> f64 {
        self.dts + f64::from(self.composition)
    }

    pub fn end(&self) -> f64 {
        self.pts() + f64::from(self.duration)
    }

    /// Primeiro byte depois da amostra.
    pub fn end_offset(&self) -> u64 {
        self.offset.saturating_add(u64::from(self.size))
    }
}

/// Uma faixa e as amostras dela, em ordem de decodificação.
#[derive(Clone, Debug)]
pub struct IndexTrack {
    pub info: TrackInfo,
    pub samples: Vec<SampleLoc>,
    /// Os bytes estão na mesma ordem que o tempo.
    ordered: bool,
}

impl IndexTrack {
    fn new(info: TrackInfo) -> Self {
        IndexTrack {
            info,
            samples: Vec::new(),
            ordered: true,
        }
    }

    fn push(&mut self, s: SampleLoc) {
        if let Some(l) = self.samples.last() {
            self.ordered &= s.offset >= l.offset && s.dts >= l.dts;
        }
        self.samples.push(s);
    }

    /// Por onde começar a decodificar para mostrar `t`: no vídeo, o
    /// quadro-chave anterior; no som, o quadro que contém `t`.
    pub fn seek(&self, t: f64) -> usize {
        let s = &self.samples;
        if self.info.kind == TrackKind::Audio {
            return s.partition_point(|s| s.end() <= t + 1e-6);
        }
        let upto = s.partition_point(|s| s.dts <= t + 1e-6);
        s[..upto]
            .iter()
            .rposition(|s| s.keyframe && s.pts() <= t + 1e-6)
            .unwrap_or(0)
    }

    /// Fim da faixa em segundos, pelo que já se conhece dela.
    pub fn end(&self) -> f64 {
        let n = self.samples.len().saturating_sub(REORDER);
        self.samples[n..]
            .iter()
            .map(SampleLoc::end)
            .fold(0.0, f64::max)
    }

    /// Os tempos que as faixas de bytes `stored` (em ordem) já cobrem.
    fn ranges(&self, stored: &[(u64, u64)]) -> TimeRanges {
        let mut out = TimeRanges::default();
        if self.ordered {
            for &(a, b) in stored {
                let lo = self.samples.partition_point(|s| s.offset < a);
                let hi = self.samples.partition_point(|s| s.end_offset() <= b);
                if lo >= hi {
                    continue;
                }
                let run = &self.samples[lo..hi];
                let start = run[..run.len().min(REORDER)]
                    .iter()
                    .map(SampleLoc::pts)
                    .fold(f64::INFINITY, f64::min);
                let end = run[run.len().saturating_sub(REORDER)..]
                    .iter()
                    .map(SampleLoc::end)
                    .fold(0.0, f64::max);
                out.add(start.max(0.0), end);
            }
            return out;
        }
        for s in &self.samples {
            let i = stored.partition_point(|r| r.1 <= s.offset);
            if stored
                .get(i)
                .is_some_and(|r| r.0 <= s.offset && s.end_offset() <= r.1)
            {
                out.add(s.pts().max(0.0), s.end());
            }
        }
        out
    }
}

/// O que o próximo passo do índice precisa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Faltam estes bytes do arquivo (posição e quantidade).
    Need(u64, u64),
    /// Entraram faixas ou amostras; pode haver mais.
    Grew,
    /// Nada mais a ler.
    Done,
}

/// Índice de um arquivo MP4, montado aos poucos.
#[derive(Default)]
pub struct FileIndex {
    pub tracks: Vec<IndexTrack>,
    /// Onde começa a próxima caixa.
    pos: u64,
    frag: Option<FragmentedParser>,
    done: bool,
}

impl FileIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// As faixas já são conhecidas?
    pub fn ready(&self) -> bool {
        !self.tracks.is_empty()
    }

    /// Todas as amostras já estão no índice?
    pub fn complete(&self) -> bool {
        self.done
    }

    /// Duração em segundos: a que o arquivo diz ou, com o índice inteiro, a
    /// das amostras.
    pub fn duration(&self) -> Option<f64> {
        let max = |it: &mut dyn Iterator<Item = f64>| it.reduce(f64::max);
        max(&mut self.tracks.iter().filter_map(|t| t.info.duration)).or_else(|| {
            self.done
                .then(|| max(&mut self.tracks.iter().map(IndexTrack::end)))
                .flatten()
        })
    }

    /// `buffered` do elemento: o que as faixas `keep` têm em comum nas
    /// partes `stored` do arquivo.
    pub fn buffered(&self, stored: &[(u64, u64)], keep: impl Fn(usize) -> bool) -> TimeRanges {
        let mut acc: Option<TimeRanges> = None;
        let mut top = 0.0f64;
        let all: Vec<(TimeRanges, f64)> = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(i, t)| keep(*i) && !t.samples.is_empty())
            .map(|(_, t)| (t.ranges(stored), t.end()))
            .collect();
        for (_, end) in &all {
            top = top.max(*end);
        }
        for (mut r, end) in all {
            // Uma faixa que acaba antes da outra não deixa buraco no fim.
            if self.done && end < top && r.end().is_some_and(|e| e >= end - 1e-3) {
                r.add(end - 1e-3, top);
            }
            acc = Some(match acc {
                None => r,
                Some(a) => a.intersect(&r),
            });
        }
        acc.unwrap_or_default()
    }

    /// Lê a próxima caixa. `read` devolve os bytes pedidos se já chegaram;
    /// `total` é o tamanho do arquivo, se conhecido.
    pub fn advance(
        &mut self,
        total: Option<u64>,
        read: &dyn Fn(u64, usize) -> Option<Vec<u8>>,
    ) -> Result<Progress, MediaError> {
        loop {
            if self.done {
                return Ok(Progress::Done);
            }
            let left = total.map(|t| t.saturating_sub(self.pos));
            if left.is_some_and(|l| l < 8) {
                return self.finish();
            }
            // O cabeçalho pode ter 16 bytes, mas a última caixa do arquivo
            // pode ter só 8.
            let want = left.unwrap_or(16).min(16);
            let Some(h) = read(self.pos, want as usize) else {
                return Ok(Progress::Need(self.pos, want));
            };
            let Head::Box { kind, hdr, size } = head(&h)? else {
                return fail("cabeçalho de caixa truncado");
            };
            let Some(size) = size.or(left) else {
                // Vai até o fim, que ainda não se sabe onde é.
                return match &kind {
                    b"moov" | b"moof" => fail("caixa de tamanho 0 num fluxo"),
                    _ => self.finish(),
                };
            };
            let keep = match &kind {
                b"moov" => !self.ready(),
                b"moof" => self.frag.is_some(),
                _ => false,
            };
            if !keep {
                self.pos = self.pos.saturating_add(size);
                continue;
            }
            if size > MAX_BOX {
                return fail("caixa grande demais");
            }
            if left.is_some_and(|l| l < size) {
                // Arquivo cortado: o que já se sabe dele toca.
                return match self.ready() {
                    true => self.finish(),
                    false => fail("moov truncado"),
                };
            }
            let Some(bytes) = read(self.pos, size as usize) else {
                return Ok(Progress::Need(self.pos, size));
            };
            let start = self.pos;
            self.pos += size;
            let body = &bytes[hdr..];
            if &kind == b"moov" {
                self.moov(body, total)?;
            } else {
                self.moof(body, start, start + hdr as u64)?;
            }
            return Ok(Progress::Grew);
        }
    }

    fn finish(&mut self) -> Res<Progress> {
        if !self.ready() {
            return fail("moov ausente");
        }
        self.done = true;
        self.frag = None;
        Ok(Progress::Done)
    }

    fn moov(&mut self, body: &[u8], total: Option<u64>) -> Res<()> {
        let fragmented = child(body, b"mvex")?.is_some();
        let max = total.map_or(MAX_SAMPLES, |t| {
            usize::try_from(t).unwrap_or(MAX_SAMPLES).min(MAX_SAMPLES)
        });
        let tracks = parse_moov(body, max)?;
        if tracks.is_empty() {
            return fail("nenhuma faixa de áudio ou vídeo");
        }
        if tracks.iter().any(|t| t.info.protection.is_some()) {
            return fail("arquivo cifrado não suportado");
        }
        self.tracks = tracks
            .into_iter()
            .map(|t| {
                let ts = f64::from(t.info.timescale);
                let audio = t.info.kind == TrackKind::Audio;
                let shift = t.shift;
                let mut out = IndexTrack::new(t.info);
                out.samples.reserve_exact(t.refs.len());
                for r in &t.refs {
                    // O que passa do fim é de um arquivo cortado.
                    if total.is_some_and(|n| r.offset.saturating_add(r.size.into()) > n) {
                        break;
                    }
                    out.push(SampleLoc {
                        offset: r.offset,
                        dts: r.dts as f64 / ts + shift,
                        composition: (f64::from(r.cto) / ts) as f32,
                        duration: (f64::from(r.duration) / ts) as f32,
                        size: r.size,
                        keyframe: audio || r.key,
                    });
                }
                out
            })
            .collect();
        if fragmented {
            let mut p = FragmentedParser::new();
            p.init(body)?;
            self.frag = Some(p);
        } else {
            self.done = true;
        }
        Ok(())
    }

    fn moof(&mut self, body: &[u8], start: u64, body_start: u64) -> Res<()> {
        let Some(p) = self.frag.as_mut() else {
            return Ok(());
        };
        for (id, s) in p.locate(body, start, body_start)? {
            let Some(t) = self.tracks.iter_mut().find(|t| t.info.id == id) else {
                continue;
            };
            if t.samples.len() >= MAX_SAMPLES {
                return fail("amostras demais");
            }
            t.push(s);
        }
        Ok(())
    }
}

impl SampleLoc {
    pub(crate) fn new(
        offset: u64,
        size: u32,
        dts: f64,
        pts: f64,
        duration: f64,
        keyframe: bool,
    ) -> Self {
        SampleLoc {
            offset,
            dts,
            composition: (pts - dts) as f32,
            duration: duration as f32,
            size,
            keyframe,
        }
    }
}
