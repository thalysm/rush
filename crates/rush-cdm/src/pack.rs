//! Empacotador de teste: cifra um MP4 fragmentado em claro (H.264/AAC) com
//! Common Encryption, como o `mp4encrypt`/`shaka-packager` fariam, para os
//! testes de ponta a ponta da EME (o Rush não baixa executáveis).
//!
//! - `encv`/`enca` com `sinf` (`frma`, `schm`, `tenc`) e, se pedido, um
//!   `pssh` v1 com o SystemID comum no `moov`;
//! - em cada `traf`: `saiz`, `saio` e `senc` (IV por amostra no `cenc`, IV
//!   constante no `cbcs`); o `data_offset` dos `trun` acompanha o `moof`
//!   maior;
//! - vídeo em subamostras por NAL (cabeçalho do NAL em claro; no `cenc` a
//!   parte cifrada é múltipla de 16, no `cbcs` padrão 1:9); áudio inteiro.
//!
//! Só MP4 com `default-base-is-moof` (o que o ffmpeg gera com
//! `-movflags frag_keyframe+empty_moov+default_base_moof`).

use rush_media::cenc::{Pattern, SampleEncryption, Scheme, Subsample, COMMON_SYSTEM_ID};

use crate::aes::Key;
use crate::decrypt::encrypt_sample;

/// O que cifrar e com que chave.
#[derive(Clone, Debug)]
pub struct PackOptions {
    pub scheme: Scheme,
    pub kid: [u8; 16],
    pub key: [u8; 16],
    /// Põe um `pssh` comum (v1, com o KID) no `moov`.
    pub pssh: bool,
}

/// IV constante do `cbcs` do empacotador.
const CBCS_IV: [u8; 16] = *b"rush-cbcs-iv-16b";

fn bx(kind: &[u8], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

fn full(kind: &[u8], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = (u32::from(version) << 24 | flags).to_be_bytes().to_vec();
    b.extend_from_slice(body);
    bx(kind, &b)
}

fn be32(b: &[u8], at: usize) -> Result<u32, String> {
    b.get(at..at + 4)
        .map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| "caixa truncada".to_string())
}

/// Caixa filha: (tipo, caixa inteira).
type Child<'a> = ([u8; 4], &'a [u8]);

/// Caixas filhas.
fn children(b: &[u8]) -> Result<Vec<Child<'_>>, String> {
    let mut out = Vec::new();
    let mut p = 0;
    while p + 8 <= b.len() {
        let size = be32(b, p)? as usize;
        if size < 8 || p + size > b.len() {
            return Err("tamanho de caixa inválido (só caixas de 32 bits)".into());
        }
        let mut k = [0u8; 4];
        k.copy_from_slice(&b[p + 4..p + 8]);
        out.push((k, &b[p..p + size]));
        p += size;
    }
    Ok(out)
}

struct TrackMeta {
    id: u32,
    video: bool,
    default_size: u32,
}

fn tenc(o: &PackOptions, video: bool) -> Vec<u8> {
    let mut b = vec![0u8];
    match o.scheme {
        Scheme::Cbcs => {
            b.push(if video { 0x19 } else { 0x00 });
            b.push(1);
            b.push(0);
            b.extend_from_slice(&o.kid);
            b.push(16);
            b.extend_from_slice(&CBCS_IV);
            full(b"tenc", 1, 0, &b)
        }
        _ => {
            b.push(0);
            b.push(1);
            b.push(8);
            b.extend_from_slice(&o.kid);
            full(b"tenc", 0, 0, &b)
        }
    }
}

/// Reescreve uma caixa do `moov` (recursivo nos contêineres).
fn rewrite_moov_box(
    kind: [u8; 4],
    b: &[u8],
    o: &PackOptions,
    video: &mut bool,
) -> Result<Vec<u8>, String> {
    match &kind {
        b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
            let mut body = Vec::new();
            for (k, c) in children(&b[8..])? {
                if &k == b"hdlr" {
                    *video = c.get(16..20) == Some(b"vide");
                }
                body.extend(rewrite_moov_box(k, c, o, video)?);
            }
            if &kind == b"moov" && o.pssh {
                let mut p = COMMON_SYSTEM_ID.to_vec();
                p.extend_from_slice(&1u32.to_be_bytes());
                p.extend_from_slice(&o.kid);
                p.extend_from_slice(&0u32.to_be_bytes());
                body.extend(full(b"pssh", 1, 0, &p));
            }
            Ok(bx(&kind, &body))
        }
        b"stsd" => {
            let mut body = b[8..16].to_vec();
            for (k, e) in children(&b[16..])? {
                let enc = match &k {
                    b"avc1" | b"avc3" => b"encv",
                    b"mp4a" => b"enca",
                    _ => return Err("entrada de amostra sem suporte no empacotador".into()),
                };
                let mut schm = o.scheme.fourcc().as_bytes().to_vec();
                schm.extend_from_slice(&0x0001_0000u32.to_be_bytes());
                let sinf = bx(
                    b"sinf",
                    &[
                        bx(b"frma", &k),
                        full(b"schm", 0, 0, &schm),
                        bx(b"schi", &tenc(o, *video)),
                    ]
                    .concat(),
                );
                let mut entry = e[8..].to_vec();
                entry.extend(sinf);
                body.extend(bx(enc, &entry));
            }
            Ok(bx(b"stsd", &body))
        }
        _ => Ok(b.to_vec()),
    }
}

/// Faixas do `moov`: id, se é vídeo, tamanho padrão do `trex`.
fn track_meta(moov: &[u8]) -> Result<Vec<TrackMeta>, String> {
    let mut out = Vec::new();
    let mut trex = Vec::new();
    for (k, c) in children(&moov[8..])? {
        match &k {
            b"trak" => {
                let mut id = 0;
                let mut video = false;
                for (k2, c2) in children(&c[8..])? {
                    if &k2 == b"tkhd" {
                        let v = c2[8];
                        id = be32(c2, if v == 1 { 8 + 4 + 16 } else { 8 + 4 + 8 })?;
                    }
                    if &k2 == b"mdia" {
                        for (k3, c3) in children(&c2[8..])? {
                            if &k3 == b"hdlr" {
                                video = c3.get(16..20) == Some(b"vide");
                            }
                        }
                    }
                }
                out.push(TrackMeta {
                    id,
                    video,
                    default_size: 0,
                });
            }
            b"mvex" => {
                for (k2, c2) in children(&c[8..])? {
                    if &k2 == b"trex" {
                        trex.push((be32(c2, 12)?, be32(c2, 24)?));
                    }
                }
            }
            _ => {}
        }
    }
    for t in &mut out {
        if let Some(&(_, size)) = trex.iter().find(|(id, _)| *id == t.id) {
            t.default_size = size;
        }
    }
    Ok(out)
}

/// Subamostras de um quadro H.264 (NALs com prefixo de 4 bytes).
fn avc_subsamples(data: &[u8], scheme: Scheme) -> Vec<Subsample> {
    let mut out = Vec::new();
    let mut clear = 0u32;
    let mut p = 0usize;
    while p + 4 <= data.len() {
        let n = u32::from_be_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
        let end = (p + 4 + n).min(data.len());
        let nal_type = data.get(p + 4).map_or(0, |h| h & 0x1f);
        let payload = (end - p).saturating_sub(5);
        // Só fatias (tipos 1 a 5) grandes o bastante são cifradas.
        if (1..=5).contains(&nal_type) && payload >= 32 {
            let (c, prot) = match scheme {
                Scheme::Cbcs => (5, payload),
                _ => (5 + payload % 16, payload - payload % 16),
            };
            out.push(Subsample {
                clear: clear + c as u32,
                protected: prot as u32,
            });
            clear = 0;
        } else {
            clear += (end - p) as u32;
        }
        p = end;
    }
    clear += (data.len() - p) as u32;
    if clear > 0 || out.is_empty() {
        out.push(Subsample {
            clear,
            protected: 0,
        });
    }
    out
}

struct TrafPlan {
    track: usize,
    /// (posição do dado no arquivo, tamanho) de cada amostra.
    samples: Vec<(usize, usize)>,
    encs: Vec<SampleEncryption>,
    extra: Vec<u8>,
}

/// Cifra um MP4 fragmentado inteiro.
pub fn encrypt_fmp4(input: &[u8], o: &PackOptions) -> Result<Vec<u8>, String> {
    if !matches!(o.scheme, Scheme::Cenc | Scheme::Cbcs) {
        return Err("o empacotador só faz cenc e cbcs".into());
    }
    let key = Key::new(&o.key).ok_or("CNG indisponível")?;
    let top = children(input)?;
    let base = input.as_ptr() as usize;
    let mut tracks = Vec::new();
    let mut out = Vec::with_capacity(input.len() + 4096);
    let mut iv_counter = 0u64;
    let mut i = 0;
    while i < top.len() {
        let (k, b) = top[i];
        match &k {
            b"moov" => {
                tracks = track_meta(b)?;
                let mut video = false;
                out.extend(rewrite_moov_box(k, b, o, &mut video)?);
            }
            b"moof" => {
                let moof_start = b.as_ptr() as usize - base;
                let Some((b"mdat", mdat)) = top.get(i + 1).map(|(k, m)| (k, *m)) else {
                    return Err("moof sem mdat logo depois".into());
                };
                let mdat_start = mdat.as_ptr() as usize - base;
                // 1ª passada: amostras e caixas novas de cada traf.
                let mut plans = Vec::new();
                for (tk, traf) in children(&b[8..])? {
                    if &tk != b"traf" {
                        continue;
                    }
                    let mut plan = TrafPlan {
                        track: usize::MAX,
                        samples: Vec::new(),
                        encs: Vec::new(),
                        extra: Vec::new(),
                    };
                    let mut dsize = 0;
                    for (ck, c) in children(&traf[8..])? {
                        match &ck {
                            b"tfhd" => {
                                let flags = be32(c, 8)? & 0xff_ffff;
                                if flags & 0x1 != 0 || flags & 0x2_0000 == 0 {
                                    return Err("só default-base-is-moof".into());
                                }
                                let id = be32(c, 12)?;
                                plan.track = tracks
                                    .iter()
                                    .position(|t| t.id == id)
                                    .ok_or("traf de faixa desconhecida")?;
                                dsize = tracks[plan.track].default_size;
                                let mut at = 16;
                                if flags & 0x2 != 0 {
                                    at += 4;
                                }
                                if flags & 0x8 != 0 {
                                    at += 4;
                                }
                                if flags & 0x10 != 0 {
                                    dsize = be32(c, at)?;
                                }
                            }
                            b"trun" => {
                                let flags = be32(c, 8)? & 0xff_ffff;
                                let n = be32(c, 12)? as usize;
                                let mut at = 16;
                                if flags & 0x1 == 0 {
                                    return Err("trun sem data_offset".into());
                                }
                                let off = be32(c, at)? as i32;
                                at += 4;
                                if flags & 0x4 != 0 {
                                    at += 4;
                                }
                                let mut pos = (moof_start as i64 + i64::from(off)) as usize;
                                for _ in 0..n {
                                    if flags & 0x100 != 0 {
                                        at += 4;
                                    }
                                    let size = if flags & 0x200 != 0 {
                                        let s = be32(c, at)?;
                                        at += 4;
                                        s
                                    } else {
                                        dsize
                                    } as usize;
                                    if flags & 0x400 != 0 {
                                        at += 4;
                                    }
                                    if flags & 0x800 != 0 {
                                        at += 4;
                                    }
                                    plan.samples.push((pos, size));
                                    pos += size;
                                }
                            }
                            _ => {}
                        }
                    }
                    let video = tracks.get(plan.track).is_some_and(|t| t.video);
                    for &(pos, size) in &plan.samples {
                        let data = input
                            .get(pos..pos + size)
                            .ok_or("amostra fora do arquivo")?;
                        iv_counter += 1;
                        let (iv, pattern) = match o.scheme {
                            Scheme::Cbcs => (
                                CBCS_IV.to_vec(),
                                if video {
                                    Pattern { crypt: 1, skip: 9 }
                                } else {
                                    Pattern::default()
                                },
                            ),
                            _ => (
                                (iv_counter << 20).to_be_bytes().to_vec(),
                                Pattern::default(),
                            ),
                        };
                        plan.encs.push(SampleEncryption {
                            scheme: o.scheme,
                            kid: o.kid,
                            iv,
                            subsamples: if video {
                                avc_subsamples(data, o.scheme)
                            } else {
                                Vec::new()
                            },
                            pattern,
                        });
                    }
                    plans.push(plan);
                }
                // Tamanho das caixas novas (não depende dos deslocamentos).
                let aux = |e: &SampleEncryption| -> Vec<u8> {
                    let mut a = Vec::new();
                    if o.scheme == Scheme::Cenc {
                        a.extend_from_slice(&e.iv);
                    }
                    if !e.subsamples.is_empty() {
                        a.extend_from_slice(&(e.subsamples.len() as u16).to_be_bytes());
                        for s in &e.subsamples {
                            a.extend_from_slice(&(s.clear as u16).to_be_bytes());
                            a.extend_from_slice(&s.protected.to_be_bytes());
                        }
                    }
                    a
                };
                let extra_len = |p: &TrafPlan| -> usize {
                    let aux_len: usize = p.encs.iter().map(|e| aux(e).len()).sum();
                    let saiz = 8 + 4 + 1 + 4 + p.encs.len();
                    saiz + 20 + 16 + aux_len
                };
                let grow: usize = plans.iter().map(extra_len).sum();
                // 2ª passada: monta o moof novo.
                let mut moof_body = Vec::new();
                let mut plan_i = 0;
                for (tk, traf) in children(&b[8..])? {
                    if &tk != b"traf" {
                        moof_body.extend_from_slice(traf);
                        continue;
                    }
                    let plan = &mut plans[plan_i];
                    plan_i += 1;
                    let traf_at = 8 + moof_body.len();
                    let mut body = Vec::new();
                    for (ck, c) in children(&traf[8..])? {
                        if &ck == b"trun" {
                            let mut t = c.to_vec();
                            let off = be32(c, 16)? as i32 + grow as i32;
                            t[16..20].copy_from_slice(&off.to_be_bytes());
                            body.extend(t);
                        } else {
                            body.extend_from_slice(c);
                        }
                    }
                    let auxes: Vec<Vec<u8>> = plan.encs.iter().map(aux).collect();
                    let mut saiz = vec![0u8];
                    saiz.extend_from_slice(&(auxes.len() as u32).to_be_bytes());
                    saiz.extend(auxes.iter().map(|a| a.len() as u8));
                    let saiz = full(b"saiz", 0, 0, &saiz);
                    let senc_data_at = traf_at + 8 + body.len() + saiz.len() + 20 + 16;
                    let mut saio = 1u32.to_be_bytes().to_vec();
                    saio.extend_from_slice(&(senc_data_at as u32).to_be_bytes());
                    let saio = full(b"saio", 0, 0, &saio);
                    let subs = plan.encs.iter().any(|e| !e.subsamples.is_empty());
                    let mut senc = (auxes.len() as u32).to_be_bytes().to_vec();
                    for a in &auxes {
                        senc.extend_from_slice(a);
                    }
                    let senc = full(b"senc", 0, if subs { 2 } else { 0 }, &senc);
                    plan.extra = [saiz, saio, senc].concat();
                    body.extend_from_slice(&plan.extra);
                    moof_body.extend(bx(b"traf", &body));
                }
                let new_moof = bx(b"moof", &moof_body);
                if new_moof.len() != b.len() + grow {
                    return Err("tamanho do moof novo inesperado".into());
                }
                // mdat cifrado.
                let mut mdat_new = mdat.to_vec();
                for plan in &plans {
                    for (&(pos, size), e) in plan.samples.iter().zip(&plan.encs) {
                        let a = pos.checked_sub(mdat_start).ok_or("amostra antes do mdat")?;
                        let s = mdat_new
                            .get_mut(a..a + size)
                            .ok_or("amostra fora do mdat")?;
                        encrypt_sample(&key, e, s).map_err(|e| e.to_string())?;
                    }
                }
                out.extend(new_moof);
                out.extend(mdat_new);
                i += 1;
            }
            _ => out.extend_from_slice(b),
        }
        i += 1;
    }
    Ok(out)
}
