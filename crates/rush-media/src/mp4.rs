//! `moov` (faixas, entradas de amostra, tabelas) e o demuxer de arquivo inteiro.

use crate::bits::{boxes, child, head, Head, Rd};
use crate::{
    aac, avc, cenc, fail, Event, FragmentedParser, MediaError, Res, Sample, TrackInfo, TrackKind,
};

/// Padrões do `trex` (mvex) para os fragmentos de uma faixa.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Trex {
    pub duration: u32,
    pub size: u32,
    pub flags: u32,
}

/// Amostra de um MP4 progressivo, montada a partir das tabelas do `stbl`.
pub(crate) struct SampleRef {
    pub offset: u64,
    pub size: u32,
    pub dts: i64,
    pub cto: i32,
    pub duration: u32,
    pub key: bool,
}

pub(crate) struct Track {
    pub info: TrackInfo,
    pub trex: Trex,
    pub(crate) refs: Vec<SampleRef>,
    /// Segundos somados a dts/pts pelo edit list.
    pub(crate) shift: f64,
    /// Grupos `seig` do `stbl` (rotação de chaves).
    pub(crate) seig: Vec<cenc::KeyInfo>,
}

/// Duração em segundos, se conhecida (0 e "tudo 1" significam desconhecida).
fn secs(d: u64, ts: u32) -> Option<f64> {
    (ts > 0 && d > 0 && d != u64::MAX && d != u64::from(u32::MAX)).then(|| d as f64 / f64::from(ts))
}

/// Lê o `moov`. `max_samples` limita as tabelas de amostras; 0 = não as lê
/// (MP4 fragmentado, onde as amostras vêm dos `moof`).
pub(crate) fn parse_moov(moov: &[u8], max_samples: usize) -> Res<Vec<Track>> {
    let (mut movie_ts, mut movie_dur) = (0u32, 0u64);
    if let Some(mvhd) = child(moov, b"mvhd")? {
        let mut r = Rd::new(mvhd);
        let (v, _) = r.full()?;
        r.uv(v)?;
        r.uv(v)?;
        movie_ts = r.u32()?;
        movie_dur = r.uv(v)?;
    }
    let mut trex = Vec::new();
    let mut frag_dur = None;
    if let Some(mvex) = child(moov, b"mvex")? {
        for c in boxes(mvex) {
            let (k, p) = c?;
            let mut r = Rd::new(p);
            let (v, _) = r.full()?;
            match &k {
                b"trex" => {
                    let id = r.u32()?;
                    r.u32()?; // índice da descrição de amostra
                    let t = Trex {
                        duration: r.u32()?,
                        size: r.u32()?,
                        flags: r.u32()?,
                    };
                    trex.push((id, t));
                }
                b"mehd" => frag_dur = Some(r.uv(v)?),
                _ => {}
            }
        }
    }
    let movie_secs = frag_dur
        .and_then(|d| secs(d, movie_ts))
        .or_else(|| secs(movie_dur, movie_ts));
    let mut tracks = Vec::new();
    for c in boxes(moov) {
        let (k, p) = c?;
        if &k != b"trak" {
            continue;
        }
        if let Some(mut t) = parse_trak(p, movie_ts, max_samples)? {
            if let Some(&(_, x)) = trex.iter().find(|(id, _)| *id == t.info.id) {
                t.trex = x;
            }
            if t.info.duration.is_none() {
                t.info.duration = movie_secs;
            }
            tracks.push(t);
        }
    }
    Ok(tracks)
}

fn need<'a>(b: &'a [u8], kind: &[u8; 4], what: &str) -> Res<&'a [u8]> {
    match child(b, kind)? {
        Some(p) => Ok(p),
        None => Err(MediaError(format!("caixa {what} ausente"))),
    }
}

fn parse_trak(trak: &[u8], movie_ts: u32, max_samples: usize) -> Res<Option<Track>> {
    let mut r = Rd::new(need(trak, b"tkhd", "tkhd")?);
    let (v, _) = r.full()?;
    r.uv(v)?;
    r.uv(v)?;
    let id = r.u32()?;
    r.u32()?;
    let tk_dur = r.uv(v)?;
    r.skip(8 + 2 + 2 + 2 + 2 + 36)?;
    let (tk_w, tk_h) = (r.u32()? >> 16, r.u32()? >> 16);

    let mdia = need(trak, b"mdia", "mdia")?;
    let mut r = Rd::new(need(mdia, b"hdlr", "hdlr")?);
    r.full()?;
    r.u32()?;
    let kind = match r.take(4)? {
        b"vide" => TrackKind::Video,
        b"soun" => TrackKind::Audio,
        _ => return Ok(None),
    };
    let mut r = Rd::new(need(mdia, b"mdhd", "mdhd")?);
    let (v, _) = r.full()?;
    r.uv(v)?;
    r.uv(v)?;
    let timescale = r.u32()?;
    let md_dur = r.uv(v)?;
    if timescale == 0 {
        return fail("timescale zero no mdhd");
    }
    let stbl = need(need(mdia, b"minf", "minf")?, b"stbl", "stbl")?;
    let mut r = Rd::new(need(stbl, b"stsd", "stsd")?);
    r.full()?;
    r.u32()?;
    let (ekind, entry) = match boxes(r.rest()).next() {
        Some(e) => e?,
        None => return fail("stsd sem entradas"),
    };

    let mut info = TrackInfo {
        id,
        kind,
        codec: String::new(),
        timescale,
        duration: secs(md_dur, timescale).or_else(|| secs(tk_dur, movie_ts)),
        width: 0,
        height: 0,
        avcc: Vec::new(),
        sample_rate: 0,
        channels: 0,
        asc: Vec::new(),
        protection: None,
    };
    sample_entry(&mut info, ekind, entry)?;
    if kind == TrackKind::Video && (info.width == 0 || info.height == 0) {
        info.width = tk_w;
        info.height = tk_h;
    }
    let refs = if max_samples > 0 {
        sample_table(stbl, max_samples)?
    } else {
        Vec::new()
    };
    let shift = edit_shift(trak, movie_ts, timescale).unwrap_or(0.0);
    let mut seig = Vec::new();
    if info.protection.is_some() {
        for c in boxes(stbl) {
            let (k, p) = c?;
            if &k == b"sgpd" {
                let g = cenc::parse_seig_sgpd(p)?;
                if !g.is_empty() {
                    seig = g;
                }
            }
        }
    }
    Ok(Some(Track {
        info,
        trex: Trex::default(),
        refs,
        shift,
        seig,
    }))
}

/// Deslocamento do edit list em segundos: atraso das edições vazias menos o
/// `media_time` da primeira edição com mídia.
fn edit_shift(trak: &[u8], movie_ts: u32, media_ts: u32) -> Option<f64> {
    let elst = child(child(trak, b"edts").ok()??, b"elst").ok()??;
    let mut r = Rd::new(elst);
    let (v, _) = r.full().ok()?;
    let n = r.u32().ok()?;
    let mut delay = 0.0;
    for _ in 0..n {
        let dur = r.uv(v).ok()?;
        let mt = if v == 1 {
            r.u64().ok()? as i64
        } else {
            i64::from(r.u32().ok()? as i32)
        };
        r.skip(4).ok()?;
        if mt == -1 {
            if movie_ts > 0 {
                delay += dur as f64 / f64::from(movie_ts);
            }
            continue;
        }
        return Some(delay - mt as f64 / f64::from(media_ts));
    }
    Some(delay)
}

fn fourcc_codec(k: [u8; 4]) -> String {
    String::from_utf8_lossy(&k).trim().to_ascii_lowercase()
}

/// Preenche codec e parâmetros a partir da entrada de amostra do `stsd`.
fn sample_entry(info: &mut TrackInfo, kind: [u8; 4], p: &[u8]) -> Res<()> {
    let mut r = Rd::new(p);
    r.skip(8)?; // reservado + data_reference_index
    match info.kind {
        TrackKind::Video => {
            r.skip(16)?;
            info.width = u32::from(r.u16()?);
            info.height = u32::from(r.u16()?);
            r.skip(50)?; // resto dos 78 bytes da VisualSampleEntry
            let kids = r.rest();
            let kind = unprotect(info, kind, kids)?;
            if &kind == b"avc1" || &kind == b"avc3" {
                let avcc = need(kids, b"avcC", "avcC")?;
                let Some(c) = avc::parse_avcc(avcc) else {
                    return fail("avcC inválido");
                };
                info.codec = format!(
                    "{}.{:02x}{:02x}{:02x}",
                    fourcc_codec(kind),
                    c.profile,
                    c.compat,
                    c.level
                );
                info.avcc = avcc.to_vec();
            } else {
                info.codec = fourcc_codec(kind);
            }
        }
        TrackKind::Audio => {
            let version = r.u16()?;
            r.skip(6)?;
            info.channels = r.u16()?;
            r.skip(6)?;
            info.sample_rate = r.u32()? >> 16;
            match version {
                1 => r.skip(16)?,
                2 => r.skip(36)?,
                _ => {}
            }
            let kids = r.rest();
            let kind = unprotect(info, kind, kids)?;
            if &kind != b"mp4a" {
                info.codec = fourcc_codec(kind);
                return Ok(());
            }
            let esds = match child(kids, b"esds")? {
                Some(e) => Some(e),
                None => match child(kids, b"wave")? {
                    Some(w) => child(w, b"esds")?,
                    None => None,
                },
            };
            let Some(esds) = esds else {
                info.codec = "mp4a".into();
                return Ok(());
            };
            let (oti, asc) = parse_esds(esds)?;
            let cfg = aac::parse_asc(&asc);
            info.codec = match (oti, cfg) {
                (0x40, Some(c)) => format!("mp4a.40.{}", c.object_type),
                (0x40, None) => "mp4a.40".into(),
                _ => format!("mp4a.{oti:02x}"),
            };
            if let Some(c) = cfg {
                if c.sample_rate > 0 {
                    info.sample_rate = c.sample_rate;
                }
                if c.channels > 0 {
                    info.channels = c.channels;
                }
            }
            info.asc = asc;
        }
    }
    Ok(())
}

/// `encv`/`enca`: guarda a proteção da faixa e devolve o formato original
/// (`frma`); as outras entradas passam como estão.
fn unprotect(info: &mut TrackInfo, kind: [u8; 4], kids: &[u8]) -> Res<[u8; 4]> {
    if &kind != b"encv" && &kind != b"enca" {
        return Ok(kind);
    }
    let p = cenc::parse_sinf(kids)?;
    let original = p.original_format;
    info.protection = Some(p);
    Ok(original)
}

/// Descritor MPEG-4: tag + tamanho em até 4 bytes de 7 bits. Tamanho além
/// do disponível é cortado (há muxers que erram por pouco).
fn descriptor<'a>(r: &mut Rd<'a>) -> Res<(u8, &'a [u8])> {
    let tag = r.u8()?;
    let mut len = 0usize;
    for _ in 0..4 {
        let b = r.u8()?;
        len = (len << 7) | usize::from(b & 0x7f);
        if b & 0x80 == 0 {
            break;
        }
    }
    let n = len.min(r.left());
    Ok((tag, r.take(n)?))
}

/// `esds`: devolve objectTypeIndication e o DecoderSpecificInfo (ASC).
fn parse_esds(p: &[u8]) -> Res<(u8, Vec<u8>)> {
    let mut r = Rd::new(p);
    r.full()?;
    let (tag, es) = descriptor(&mut r)?;
    if tag != 3 {
        return fail("esds sem ES_Descriptor");
    }
    let mut r = Rd::new(es);
    r.u16()?;
    let f = r.u8()?;
    if f & 0x80 != 0 {
        r.u16()?;
    }
    if f & 0x40 != 0 {
        let n = r.u8()?;
        r.skip(usize::from(n))?;
    }
    if f & 0x20 != 0 {
        r.u16()?;
    }
    while r.left() > 0 {
        let (tag, dc) = descriptor(&mut r)?;
        if tag != 4 {
            continue;
        }
        let mut d = Rd::new(dc);
        let oti = d.u8()?;
        d.skip(12)?;
        while d.left() > 0 {
            let (tag, dsi) = descriptor(&mut d)?;
            if tag == 5 {
                return Ok((oti, dsi.to_vec()));
            }
        }
        return Ok((oti, Vec::new()));
    }
    fail("esds sem DecoderConfigDescriptor")
}

/// Iterador de corridas (count, valor) do stts/ctts. Esgotado, repete o último valor.
struct Runs<'a> {
    r: Rd<'a>,
    left: u32,
    val: u32,
}

impl<'a> Runs<'a> {
    fn new(p: Option<&'a [u8]>) -> Self {
        let mut r = Rd::new(p.unwrap_or(&[]));
        // FullBox + entry_count; o fim real vem do tamanho da caixa.
        let _ = r.skip(8);
        Self { r, left: 0, val: 0 }
    }

    fn next(&mut self) -> u32 {
        while self.left == 0 {
            match (self.r.u32(), self.r.u32()) {
                (Ok(c), Ok(v)) => {
                    self.left = c;
                    self.val = v;
                }
                _ => return self.val,
            }
        }
        self.left -= 1;
        self.val
    }
}

fn u32_table(r: &mut Rd, n: usize) -> Res<Vec<u32>> {
    if n > r.left() / 4 {
        return fail("tabela truncada");
    }
    (0..n).map(|_| r.u32()).collect()
}

/// Monta as amostras de uma faixa progressiva a partir do `stbl`.
fn sample_table(stbl: &[u8], max: usize) -> Res<Vec<SampleRef>> {
    let (constant, sizes, count) = if let Some(stsz) = child(stbl, b"stsz")? {
        let mut r = Rd::new(stsz);
        r.full()?;
        let c = r.u32()?;
        let n = r.u32()? as usize;
        if n > max {
            return fail("tabela de amostras grande demais");
        }
        if c != 0 {
            // Tamanho constante: o arquivo tem de caber as amostras.
            (c, Vec::new(), n.min(max / c as usize))
        } else {
            (0, u32_table(&mut r, n)?, n)
        }
    } else if let Some(stz2) = child(stbl, b"stz2")? {
        let mut r = Rd::new(stz2);
        r.full()?;
        r.skip(3)?;
        let fs = r.u8()?;
        let n = r.u32()? as usize;
        if n > max {
            return fail("tabela de amostras grande demais");
        }
        let data = r.rest();
        let need = match fs {
            4 => n.div_ceil(2),
            8 => n,
            16 => n * 2,
            _ => return fail("stz2 com campo inválido"),
        };
        if data.len() < need {
            return fail("stz2 truncado");
        }
        let v = (0..n)
            .map(|i| match fs {
                4 => u32::from((data[i / 2] >> if i % 2 == 0 { 4 } else { 0 }) & 0xf),
                8 => u32::from(data[i]),
                _ => u32::from(u16::from_be_bytes([data[2 * i], data[2 * i + 1]])),
            })
            .collect();
        (0, v, n)
    } else {
        return Ok(Vec::new());
    };

    let chunks: Vec<u64> = if let Some(stco) = child(stbl, b"stco")? {
        let mut r = Rd::new(stco);
        r.full()?;
        let n = r.u32()? as usize;
        u32_table(&mut r, n)?.into_iter().map(u64::from).collect()
    } else if let Some(co64) = child(stbl, b"co64")? {
        let mut r = Rd::new(co64);
        r.full()?;
        let n = r.u32()? as usize;
        if n > r.left() / 8 {
            return fail("co64 truncado");
        }
        (0..n).map(|_| r.u64()).collect::<Res<_>>()?
    } else {
        return fail("stco/co64 ausente");
    };
    let stsc: Vec<(u32, u32)> = {
        let mut r = Rd::new(need(stbl, b"stsc", "stsc")?);
        r.full()?;
        let n = r.u32()? as usize;
        if n > r.left() / 12 {
            return fail("stsc truncado");
        }
        (0..n)
            .map(|_| {
                let first = r.u32()?;
                let spc = r.u32()?;
                r.u32()?;
                Ok((first, spc))
            })
            .collect::<Res<_>>()?
    };
    let stss = match child(stbl, b"stss")? {
        Some(p) => {
            let mut r = Rd::new(p);
            r.full()?;
            let n = r.u32()? as usize;
            Some(u32_table(&mut r, n)?)
        }
        None => None,
    };
    let mut stts = Runs::new(child(stbl, b"stts")?);
    let mut ctts = Runs::new(child(stbl, b"ctts")?);

    let mut out = Vec::with_capacity(count);
    let (mut si, mut ss, mut dts) = (0usize, 0usize, 0i64);
    'chunks: for (ci, &chunk_off) in chunks.iter().enumerate() {
        let chunk_no = ci as u64 + 1;
        while si + 1 < stsc.len() && u64::from(stsc[si + 1].0) <= chunk_no {
            si += 1;
        }
        let spc = stsc.get(si).map_or(0, |e| e.1);
        let mut off = chunk_off;
        for _ in 0..spc {
            let i = out.len();
            if i >= count {
                break 'chunks;
            }
            let size = if constant != 0 { constant } else { sizes[i] };
            let duration = stts.next();
            let cto = ctts.next() as i32;
            let key = match &stss {
                None => true,
                Some(s) => {
                    let n = i as u64 + 1;
                    while ss < s.len() && u64::from(s[ss]) < n {
                        ss += 1;
                    }
                    ss < s.len() && u64::from(s[ss]) == n
                }
            };
            out.push(SampleRef {
                offset: off,
                size,
                dts,
                cto,
                duration,
                key,
            });
            dts += i64::from(duration);
            off = off.saturating_add(u64::from(size));
        }
    }
    Ok(out)
}

/// Amostras de uma faixa progressiva, copiadas do arquivo. Para na primeira
/// amostra fora do arquivo (download incompleto).
fn track_samples(t: &Track, bytes: &[u8]) -> Vec<Sample> {
    let ts = f64::from(t.info.timescale);
    let audio = t.info.kind == TrackKind::Audio;
    let mut v = Vec::with_capacity(t.refs.len());
    for s in &t.refs {
        let range = usize::try_from(s.offset)
            .ok()
            .and_then(|a| Some(a..a.checked_add(s.size as usize)?));
        let Some(data) = range.and_then(|r| bytes.get(r)) else {
            break;
        };
        v.push(Sample {
            track_id: t.info.id,
            dts: s.dts as f64 / ts + t.shift,
            pts: (s.dts + i64::from(s.cto)) as f64 / ts + t.shift,
            duration: f64::from(s.duration) / ts,
            keyframe: audio || s.key,
            data: data.to_vec(),
            encryption: None,
        });
    }
    v
}

/// Intercala as faixas por dts (cada faixa já vem em ordem de decodificação).
fn merge(per_track: Vec<Vec<Sample>>) -> Vec<Sample> {
    let total = per_track.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    let mut its: Vec<_> = per_track
        .into_iter()
        .map(|v| v.into_iter().peekable())
        .collect();
    loop {
        let mut best: Option<(usize, f64)> = None;
        for (i, it) in its.iter_mut().enumerate() {
            if let Some(s) = it.peek() {
                if !matches!(best, Some((_, d)) if d <= s.dts) {
                    best = Some((i, s.dts));
                }
            }
        }
        let Some((i, _)) = best else { break };
        out.extend(its[i].next());
    }
    out
}

/// Demultiplexa um arquivo MP4 inteiro: progressivo (tabelas do `moov`, com
/// o edit list aplicado) ou fragmentado (`moof`, via [`FragmentedParser`],
/// com o edit list do `moov`, como no MSE do Chrome). As amostras saem em ordem de dts dentro de
/// cada faixa (e intercaladas por dts entre faixas).
pub fn demux_file(bytes: &[u8]) -> Result<(Vec<TrackInfo>, Vec<Sample>), MediaError> {
    let mut moov = None;
    let mut fragmented = false;
    let mut p = 0usize;
    while p < bytes.len() {
        let rest = &bytes[p..];
        let Head::Box { kind, hdr, size } = head(rest)? else {
            break;
        };
        // Caixa truncada no fim (download parcial): vai até o fim do arquivo.
        let total = size.map_or(rest.len() as u64, |s| s.min(rest.len() as u64)) as usize;
        if total < hdr {
            break;
        }
        match &kind {
            b"moov" if size.is_some_and(|s| s > rest.len() as u64) => {
                return fail("moov truncado");
            }
            b"moov" => moov = Some(&rest[hdr..total]),
            b"moof" => fragmented = true,
            _ => {}
        }
        p += total;
    }
    if fragmented {
        let mut parser = FragmentedParser::new();
        let mut samples = Vec::new();
        for e in parser.push_impl(bytes, true)? {
            if let Event::Samples(s) = e {
                samples.extend(s);
            }
        }
        let tracks = parser.tracks().to_vec();
        let mut per: Vec<Vec<Sample>> = vec![Vec::new(); tracks.len()];
        for s in samples {
            if let Some(i) = tracks.iter().position(|t| t.id == s.track_id) {
                per[i].push(s);
            }
        }
        return Ok((tracks, merge(per)));
    }
    let Some(moov) = moov else {
        return fail("moov ausente");
    };
    let tracks = parse_moov(moov, bytes.len())?;
    if tracks.is_empty() {
        return fail("nenhuma faixa de áudio ou vídeo");
    }
    if tracks.iter().any(|t| t.info.protection.is_some()) {
        // As informações de cifra de um MP4 progressivo ficam no `stbl`
        // (`saiz`/`saio`); só o fragmentado é lido hoje.
        return fail("MP4 progressivo cifrado não suportado");
    }
    let per = tracks.iter().map(|t| track_samples(t, bytes)).collect();
    Ok((tracks.into_iter().map(|t| t.info).collect(), merge(per)))
}
