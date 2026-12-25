//! MP4 fragmentado em fluxo (Media Source Extensions).
//!
//! Os bytes chegam em pedaços arbitrários. Caixas `moov`, `moof` e o `mdat`
//! que um `moof` referencia são guardadas até ficarem completas; as demais
//! (`ftyp`, `styp`, `sidx`, `emsg`, `free`, `skip`, `prft`, `mfra`...) são
//! descartadas à medida que chegam, sem ocupar memória.

use crate::bits::{boxes, child, head, raw_children, Head, Rd};
use crate::cenc::{self, InitData, KeyInfo, MoofCtx, SampleEncryption, TrackProtection};
use crate::index::SampleLoc;
use crate::mp4::{parse_moov, Trex};
use crate::{fail, Event, MediaError, Res, Sample, TrackInfo, TrackKind};

/// Maior caixa que o parser aceita guardar inteira (`moov`, `moof`, `mdat`).
const MAX_BOX: u64 = 256 << 20;
/// Limite de amostras num `trun` sem campos por amostra (contagens absurdas).
const MAX_TRUN: u32 = 1 << 20;

struct FragTrack {
    id: u32,
    timescale: f64,
    audio: bool,
    trex: Trex,
    /// Próximo tempo de decodificação (ticks), para `traf` sem `tfdt`.
    next_dts: u64,
    /// Segundos somados pelo edit list do segmento de inicialização (como
    /// no Chrome: o vídeo com quadros B começa em 0, não em um quadro).
    shift: f64,
    /// Faixa cifrada: proteção do `tenc` e grupos `seig` do `stbl`.
    prot: Option<TrackProtection>,
    seig: Vec<KeyInfo>,
}

/// Amostra descrita por um `moof` cujos bytes ainda não chegaram.
struct Pending {
    track: usize,
    /// Posição absoluta no fluxo (desde o último `reset`).
    offset: u64,
    size: u32,
    dts: f64,
    pts: f64,
    duration: f64,
    key: bool,
    enc: Option<SampleEncryption>,
}

/// Demuxer de MP4 fragmentado em fluxo. Os tempos saem em segundos, como
/// estão no arquivo (`tfdt` + durações); o `timestampOffset` do
/// `SourceBuffer` é responsabilidade de quem chama.
#[derive(Default)]
pub struct FragmentedParser {
    /// Bytes ainda não consumidos (uma caixa incompleta).
    buf: Vec<u8>,
    /// Posição absoluta de `buf[0]` no fluxo.
    base: u64,
    /// Bytes restantes de uma caixa ignorada que ainda vão chegar.
    skip: u64,
    infos: Vec<TrackInfo>,
    tracks: Vec<FragTrack>,
    pending: Vec<Pending>,
}

impl FragmentedParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Faixas do último segmento de inicialização.
    pub fn tracks(&self) -> &[TrackInfo] {
        &self.infos
    }

    /// `SourceBuffer.abort()`: descarta o que estava pela metade e mantém a
    /// configuração das faixas.
    pub fn reset(&mut self) {
        self.buf.clear();
        self.base = 0;
        self.skip = 0;
        self.pending.clear();
    }

    /// Entrega mais bytes. As caixas podem ser cortadas em qualquer ponto.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Event>, MediaError> {
        self.push_impl(bytes, false)
    }

    /// `eof`: os bytes são o arquivo inteiro (tamanho 0 = até o fim).
    pub(crate) fn push_impl(&mut self, bytes: &[u8], eof: bool) -> Res<Vec<Event>> {
        let mut input = bytes;
        if self.skip > 0 {
            let n = self.skip.min(input.len() as u64);
            input = &input[n as usize..];
            self.skip -= n;
            self.base += n;
        }
        let mut buf = std::mem::take(&mut self.buf);
        buf.extend_from_slice(input);
        let mut ev = Vec::new();
        let mut pos = 0usize;
        match self.parse_boxes(&buf, &mut pos, eof, &mut ev) {
            Ok(()) => {
                buf.drain(..pos);
                self.base += pos as u64;
                self.buf = buf;
                Ok(ev)
            }
            Err(e) => {
                // Erro de anexação: o resto do que estava pela metade se perde.
                self.base += buf.len() as u64;
                buf.clear();
                self.buf = buf;
                self.skip = 0;
                self.pending.clear();
                Err(e)
            }
        }
    }

    fn parse_boxes(
        &mut self,
        buf: &[u8],
        pos: &mut usize,
        eof: bool,
        ev: &mut Vec<Event>,
    ) -> Res<()> {
        loop {
            let rest = &buf[*pos..];
            if rest.is_empty() {
                return Ok(());
            }
            let Head::Box { kind, hdr, size } = head(rest)? else {
                return Ok(());
            };
            let size = match size {
                Some(s) => s,
                None if eof => rest.len() as u64,
                None => return fail("caixa de tamanho 0 (até o fim) num fluxo"),
            };
            let keep = match &kind {
                b"moov" | b"moof" => true,
                b"mdat" => !self.pending.is_empty(),
                _ => false,
            };
            let avail = rest.len() as u64;
            if !keep {
                if size <= avail {
                    *pos += size as usize;
                    continue;
                }
                // Descarta o resto da caixa quando chegar.
                self.skip = if eof { 0 } else { size - avail };
                *pos = buf.len();
                return Ok(());
            }
            if size > MAX_BOX {
                return fail("caixa grande demais");
            }
            if size > avail {
                return Ok(());
            }
            let start = self.base + *pos as u64;
            let body = &rest[hdr..size as usize];
            match &kind {
                b"moov" => {
                    let prot = self.init(body)?;
                    ev.push(Event::Init(self.infos.clone()));
                    ev.extend(prot.map(Event::Protection));
                }
                b"moof" => {
                    let pssh = self.moof(body, start, start + hdr as u64)?;
                    if !pssh.is_empty() {
                        ev.push(Event::Protection(InitData::Pssh(pssh)));
                    }
                }
                _ => {
                    let s = self.mdat(body, start + hdr as u64);
                    if !s.is_empty() {
                        ev.push(Event::Samples(s));
                    }
                }
            }
            *pos += size as usize;
        }
    }

    /// Lê o `moov`; devolve os dados de inicialização se houver faixa cifrada.
    pub(crate) fn init(&mut self, moov: &[u8]) -> Res<Option<InitData>> {
        let tracks = parse_moov(moov, 0)?;
        self.pending.clear();
        let old = std::mem::take(&mut self.tracks);
        self.tracks = tracks
            .iter()
            .map(|t| FragTrack {
                id: t.info.id,
                timescale: f64::from(t.info.timescale),
                audio: t.info.kind == TrackKind::Audio,
                trex: t.trex,
                next_dts: old
                    .iter()
                    .find(|o| o.id == t.info.id)
                    .map_or(0, |o| o.next_dts),
                shift: t.shift,
                prot: t.info.protection.clone(),
                seig: t.seig.clone(),
            })
            .collect();
        self.infos = tracks.into_iter().map(|t| t.info).collect();
        let pssh = raw_children(moov, b"pssh")?.concat();
        if !pssh.is_empty() {
            return Ok(Some(InitData::Pssh(pssh)));
        }
        let mut kids: Vec<[u8; 16]> = Vec::new();
        for p in self.infos.iter().filter_map(|t| t.protection.as_ref()) {
            if p.default.protected && !kids.contains(&p.default.kid) {
                kids.push(p.default.kid);
            }
        }
        Ok((!kids.is_empty()).then_some(InitData::KeyIds(kids)))
    }

    /// Lê um `moof`; devolve as caixas `pssh` dele, concatenadas.
    fn moof(&mut self, moof: &[u8], moof_start: u64, body_start: u64) -> Res<Vec<u8>> {
        if self.tracks.is_empty() {
            return fail("moof antes do segmento de inicialização");
        }
        // Amostras de um moof anterior cujo mdat não veio não chegam mais.
        self.pending.clear();
        let mut prev_end = moof_start;
        for c in boxes(moof) {
            let (k, traf) = c?;
            if &k == b"traf" {
                prev_end = self.traf(traf, moof_start, prev_end, moof, body_start)?;
            }
        }
        Ok(raw_children(moof, b"pssh")?.concat())
    }

    /// Só onde estão as amostras de um `moof` (id da faixa e lugar no
    /// arquivo), para quem lê os bytes depois ([`crate::FileIndex`]).
    pub(crate) fn locate(
        &mut self,
        moof: &[u8],
        moof_start: u64,
        body_start: u64,
    ) -> Res<Vec<(u32, SampleLoc)>> {
        self.moof(moof, moof_start, body_start)?;
        let tracks = &self.tracks;
        Ok(self
            .pending
            .drain(..)
            .map(|p| {
                let s = SampleLoc::new(p.offset, p.size, p.dts, p.pts, p.duration, p.key);
                (tracks[p.track].id, s)
            })
            .collect())
    }

    /// Lê um `traf`; devolve o fim dos dados dele (base implícita do próximo).
    fn traf(
        &mut self,
        traf: &[u8],
        moof_start: u64,
        prev_end: u64,
        moof_body: &[u8],
        body_start: u64,
    ) -> Res<u64> {
        let Some(tfhd) = child(traf, b"tfhd")? else {
            return fail("traf sem tfhd");
        };
        let mut r = Rd::new(tfhd);
        let (_, fl) = r.full()?;
        let id = r.u32()?;
        let ti = self.tracks.iter().position(|t| t.id == id);
        let trex = ti.map(|i| self.tracks[i].trex).unwrap_or_default();
        let base = if fl & 0x1 != 0 {
            r.u64()?
        } else if fl & 0x2_0000 != 0 {
            moof_start
        } else {
            prev_end
        };
        if fl & 0x2 != 0 {
            r.u32()?; // índice da descrição de amostra
        }
        let ddur = if fl & 0x8 != 0 {
            r.u32()?
        } else {
            trex.duration
        };
        let dsize = if fl & 0x10 != 0 { r.u32()? } else { trex.size };
        let dflags = if fl & 0x20 != 0 { r.u32()? } else { trex.flags };
        let mut dts = match child(traf, b"tfdt")? {
            Some(p) => {
                let mut r = Rd::new(p);
                let (v, _) = r.full()?;
                r.uv(v)?
            }
            None => ti.map_or(0, |i| self.tracks[i].next_dts),
        };
        let (ts, audio, shift) = ti.map_or((1.0, false, 0.0), |i| {
            let t = &self.tracks[i];
            (t.timescale, t.audio, t.shift)
        });

        let first = self.pending.len();
        let mut data = base;
        for c in boxes(traf) {
            let (k, trun) = c?;
            if &k != b"trun" {
                continue;
            }
            let mut r = Rd::new(trun);
            let (_, f) = r.full()?;
            let n = r.u32()?;
            if f & 0x1 != 0 {
                let off = i64::from(r.u32()? as i32);
                let Some(d) = base.checked_add_signed(off) else {
                    return fail("data_offset fora do fluxo");
                };
                data = d;
            }
            let first = if f & 0x4 != 0 { Some(r.u32()?) } else { None };
            let per = [0x100, 0x200, 0x400, 0x800]
                .iter()
                .filter(|&&b| f & b != 0)
                .count()
                * 4;
            if (per == 0 && n > MAX_TRUN) || (per > 0 && n as usize > r.left() / per) {
                return fail("trun com contagem de amostras inválida");
            }
            if ti.is_some() {
                self.pending.reserve(n as usize);
            }
            for i in 0..n {
                let dur = if f & 0x100 != 0 { r.u32()? } else { ddur };
                let size = if f & 0x200 != 0 { r.u32()? } else { dsize };
                let sf = if f & 0x400 != 0 {
                    r.u32()?
                } else if i == 0 {
                    first.unwrap_or(dflags)
                } else {
                    dflags
                };
                // v0 é sem sinal, mas há muxers que gravam negativos: lê com sinal.
                let cto = if f & 0x800 != 0 { r.u32()? as i32 } else { 0 };
                if let Some(track) = ti {
                    let depends_on = (sf >> 24) & 3;
                    let non_sync = sf & 0x1_0000 != 0;
                    let d = dts as f64;
                    self.pending.push(Pending {
                        track,
                        offset: data,
                        size,
                        dts: d / ts + shift,
                        pts: (d + f64::from(cto)) / ts + shift,
                        duration: f64::from(dur) / ts,
                        key: audio || depends_on == 2 || !non_sync,
                        enc: None,
                    });
                }
                data = data.saturating_add(u64::from(size));
                dts = dts.saturating_add(u64::from(dur));
            }
        }
        if let Some(i) = ti {
            self.tracks[i].next_dts = dts;
            if let Some(prot) = self.tracks[i].prot.as_ref() {
                let count = self.pending.len() - first;
                let ctx = MoofCtx {
                    body: moof_body,
                    body_start,
                    base,
                };
                let encs = cenc::traf_encryption(traf, prot, &self.tracks[i].seig, count, &ctx)?;
                for (p, e) in self.pending[first..].iter_mut().zip(encs) {
                    p.enc = e;
                }
            }
        }
        Ok(data)
    }

    /// Recorta do `mdat` (dados a partir de `start`) as amostras pendentes que cabem nele.
    fn mdat(&mut self, body: &[u8], start: u64) -> Vec<Sample> {
        let end = start + body.len() as u64;
        let tracks = &self.tracks;
        let mut out = Vec::new();
        self.pending.retain_mut(|p| {
            let p_end = p.offset.saturating_add(u64::from(p.size));
            if p.offset < start || p_end > end {
                return true;
            }
            let a = (p.offset - start) as usize;
            out.push(Sample {
                track_id: tracks[p.track].id,
                dts: p.dts,
                pts: p.pts,
                duration: p.duration,
                keyframe: p.key,
                data: body[a..a + p.size as usize].to_vec(),
                encryption: p.enc.take(),
            });
            false
        });
        out
    }
}
