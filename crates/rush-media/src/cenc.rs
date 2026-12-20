//! Common Encryption (ISO/IEC 23001-7): o que o demuxer lê das caixas de
//! proteção de um MP4 fragmentado.
//!
//! - Entrada de amostra `encv`/`enca` com `sinf` (`frma`, `schm`,
//!   `schi`/`tenc`): esquema, formato original (`avc1`, `mp4a`) e os
//!   padrões da faixa ([`TrackProtection`]).
//! - `pssh` (v0 e v1, com KIDs) no `moov` e no `moof`: os dados de
//!   inicialização do evento `encrypted` ([`InitData`]).
//! - `senc` (e o `uuid` do PIFF), `saiz`/`saio` e grupos `seig`
//!   (`sgpd`/`sbgp`, rotação de chaves) no `traf`: KID, IV e subamostras de
//!   cada amostra ([`SampleEncryption`]).
//!
//! Aqui só se lê. Quem decifra é o CDM (`rush-cdm`).

use crate::bits::{boxes, child, Rd};
use crate::{fail, MediaError, Res};

/// SystemID comum (W3C "Common PSSH box"): os KIDs que o Clear Key lê.
pub const COMMON_SYSTEM_ID: [u8; 16] = [
    0x10, 0x77, 0xef, 0xec, 0xc0, 0xb2, 0x4d, 0x02, 0xac, 0xe3, 0x3c, 0x1e, 0x52, 0xe2, 0xfb, 0x4b,
];

/// `uuid` do `senc` do PIFF 1.1 (conteúdo antigo do Smooth Streaming).
const PIFF_SENC: [u8; 16] = [
    0xa2, 0x39, 0x4f, 0x52, 0x5a, 0x9b, 0x4f, 0x14, 0xa2, 0x44, 0x6c, 0x42, 0x7c, 0x64, 0x8d, 0xf4,
];

/// Esquema de proteção (`schm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scheme {
    /// AES-128-CTR, amostra inteira ou subamostras.
    Cenc,
    /// AES-128-CTR com padrão (raro; o Chrome não toca).
    Cens,
    /// AES-128-CBC sem padrão (raro; o Chrome não toca).
    Cbc1,
    /// AES-128-CBC com padrão (1:9 no vídeo) e IV constante: o do HLS/FairPlay.
    Cbcs,
}

impl Scheme {
    pub fn from_fourcc(f: &[u8]) -> Option<Scheme> {
        match f {
            b"cenc" => Some(Scheme::Cenc),
            b"cens" => Some(Scheme::Cens),
            b"cbc1" => Some(Scheme::Cbc1),
            b"cbcs" => Some(Scheme::Cbcs),
            _ => None,
        }
    }

    pub fn fourcc(self) -> &'static str {
        match self {
            Scheme::Cenc => "cenc",
            Scheme::Cens => "cens",
            Scheme::Cbc1 => "cbc1",
            Scheme::Cbcs => "cbcs",
        }
    }

    /// Modo CBC (os outros são CTR).
    pub fn is_cbc(self) -> bool {
        matches!(self, Scheme::Cbc1 | Scheme::Cbcs)
    }
}

/// Padrão de blocos de 16 bytes: `crypt` cifrados, `skip` em claro.
/// `0:0` = sem padrão (todos os blocos cifrados).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Pattern {
    pub crypt: u8,
    pub skip: u8,
}

impl Pattern {
    pub fn is_none(self) -> bool {
        self.crypt == 0 && self.skip == 0
    }
}

/// Subamostra: `clear` bytes em claro seguidos de `protected` cifrados.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Subsample {
    pub clear: u32,
    pub protected: u32,
}

/// Como uma amostra está cifrada.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SampleEncryption {
    pub scheme: Scheme,
    pub kid: [u8; 16],
    /// IV de 8 ou 16 bytes (por amostra ou o constante da faixa).
    pub iv: Vec<u8>,
    /// Vazio: a amostra inteira é protegida.
    pub subsamples: Vec<Subsample>,
    pub pattern: Pattern,
}

/// Padrões de chave de uma faixa (`tenc`) ou de um grupo `seig`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInfo {
    pub protected: bool,
    /// Tamanho do IV por amostra (0, 8 ou 16); 0 = IV constante.
    pub iv_size: u8,
    pub kid: [u8; 16],
    pub constant_iv: Vec<u8>,
    pub pattern: Pattern,
}

/// Proteção de uma faixa (`sinf`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackProtection {
    pub scheme: Scheme,
    /// Formato original (`frma`): `avc1`, `mp4a`...
    pub original_format: [u8; 4],
    pub default: KeyInfo,
}

/// Dados de inicialização encontrados no fluxo (evento `encrypted`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InitData {
    /// Caixas `pssh` inteiras, concatenadas (tipo `cenc`).
    Pssh(Vec<u8>),
    /// Conteúdo protegido sem nenhum `pssh`: os KIDs padrão das faixas
    /// (tipo `keyids`, montado por quem dispara o evento).
    KeyIds(Vec<[u8; 16]>),
}

/// Uma caixa `pssh` lida.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pssh {
    pub version: u8,
    pub system_id: [u8; 16],
    /// KIDs da caixa (só na versão 1).
    pub kids: Vec<[u8; 16]>,
    pub data: Vec<u8>,
}

fn kid16(b: &[u8]) -> [u8; 16] {
    let mut k = [0u8; 16];
    k.copy_from_slice(&b[..16]);
    k
}

/// Lê uma sequência de caixas `pssh` (os dados de inicialização `cenc`).
/// Qualquer outra caixa, ou uma `pssh` malformada, é erro.
pub fn parse_pssh_list(b: &[u8]) -> Result<Vec<Pssh>, MediaError> {
    let mut out = Vec::new();
    for c in boxes(b) {
        let (k, p) = c?;
        if &k != b"pssh" {
            return fail("dados cenc com caixa que não é pssh");
        }
        out.push(parse_pssh(p)?);
    }
    if out.is_empty() {
        return fail("dados cenc sem pssh");
    }
    Ok(out)
}

fn parse_pssh(p: &[u8]) -> Res<Pssh> {
    let mut r = Rd::new(p);
    let (version, _) = r.full()?;
    if version > 1 {
        return fail("pssh de versão desconhecida");
    }
    let system_id = kid16(r.take(16)?);
    let mut kids = Vec::new();
    if version == 1 {
        let n = r.u32()? as usize;
        if n > r.left() / 16 {
            return fail("pssh com KIDs truncados");
        }
        for _ in 0..n {
            kids.push(kid16(r.take(16)?));
        }
    }
    let n = r.u32()? as usize;
    let data = r.take(n)?.to_vec();
    if r.left() != 0 {
        return fail("pssh com bytes sobrando");
    }
    Ok(Pssh {
        version,
        system_id,
        kids,
        data,
    })
}

/// Corpo comum do `tenc` (depois do cabeçalho de FullBox) e da entrada
/// `seig`: `version` decide se o segundo byte é o padrão.
fn key_info(r: &mut Rd, with_pattern: bool) -> Res<KeyInfo> {
    r.u8()?;
    let pb = r.u8()?;
    let pattern = if with_pattern {
        Pattern {
            crypt: pb >> 4,
            skip: pb & 0xf,
        }
    } else {
        Pattern::default()
    };
    let protected = r.u8()? != 0;
    let iv_size = r.u8()?;
    if !matches!(iv_size, 0 | 8 | 16) {
        return fail("tamanho de IV inválido");
    }
    let kid = kid16(r.take(16)?);
    let mut constant_iv = Vec::new();
    if protected && iv_size == 0 {
        let n = r.u8()?;
        if !matches!(n, 8 | 16) {
            return fail("IV constante de tamanho inválido");
        }
        constant_iv = r.take(usize::from(n))?.to_vec();
    }
    Ok(KeyInfo {
        protected,
        iv_size,
        kid,
        constant_iv,
        pattern,
    })
}

/// `encv`/`enca`: lê o primeiro `sinf` com esquema conhecido entre as
/// caixas filhas da entrada de amostra.
pub(crate) fn parse_sinf(entry_children: &[u8]) -> Res<TrackProtection> {
    for c in boxes(entry_children) {
        let (k, sinf) = c?;
        if &k != b"sinf" {
            continue;
        }
        let Some(frma) = child(sinf, b"frma")? else {
            continue;
        };
        let original_format = {
            let mut r = Rd::new(frma);
            let mut f = [0u8; 4];
            f.copy_from_slice(r.take(4)?);
            f
        };
        let Some(schm) = child(sinf, b"schm")? else {
            continue;
        };
        let mut r = Rd::new(schm);
        r.full()?;
        let Some(scheme) = Scheme::from_fourcc(r.take(4)?) else {
            continue;
        };
        let Some(tenc) = child(sinf, b"schi")?
            .map(|s| child(s, b"tenc"))
            .transpose()?
        else {
            continue;
        };
        let Some(tenc) = tenc else { continue };
        let mut r = Rd::new(tenc);
        let (v, _) = r.full()?;
        let default = key_info(&mut r, v >= 1)?;
        return Ok(TrackProtection {
            scheme,
            original_format,
            default,
        });
    }
    fail("entrada criptografada sem sinf/tenc de esquema conhecido")
}

/// Entradas `seig` de um `sgpd` (lista vazia se o grupo for de outro tipo).
pub(crate) fn parse_seig_sgpd(p: &[u8]) -> Res<Vec<KeyInfo>> {
    let mut r = Rd::new(p);
    let (v, _) = r.full()?;
    if r.take(4)? != b"seig" {
        return Ok(Vec::new());
    }
    let default_len = if v == 1 { r.u32()? } else { 0 };
    if v >= 2 {
        r.u32()?; // default_sample_description_index
    }
    let n = r.u32()? as usize;
    if n > r.left() / 20 + 1 {
        return fail("sgpd com contagem inválida");
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let entry = if v == 1 {
            let len = if default_len == 0 {
                r.u32()?
            } else {
                default_len
            };
            r.take(len as usize)?
        } else {
            // Versão 0: as entradas seguem sem tamanho; o `seig` se delimita.
            r.rest()
        };
        let mut e = Rd::new(entry);
        out.push(key_info(&mut e, true)?);
        if v != 1 {
            // Volta o cursor para depois da entrada lida.
            let used = entry.len() - e.left();
            r = Rd::new(&entry[used..]);
        }
    }
    Ok(out)
}

/// `sbgp` do tipo `seig`: corridas (amostras, índice do grupo).
fn parse_seig_sbgp(p: &[u8]) -> Res<Option<Vec<(u32, u32)>>> {
    let mut r = Rd::new(p);
    let (v, _) = r.full()?;
    if r.take(4)? != b"seig" {
        return Ok(None);
    }
    if v == 1 {
        r.u32()?;
    }
    let n = r.u32()? as usize;
    if n > r.left() / 8 {
        return fail("sbgp truncado");
    }
    let mut runs = Vec::with_capacity(n);
    for _ in 0..n {
        runs.push((r.u32()?, r.u32()?));
    }
    Ok(Some(runs))
}

/// Onde estão as informações auxiliares (IV e subamostras) do `traf`.
enum Aux<'a> {
    /// `senc` (ou `uuid` do PIFF): carga depois do número de amostras.
    Senc {
        data: Rd<'a>,
        subsamples: bool,
    },
    /// `saiz`/`saio`: bytes contíguos, um tamanho por amostra.
    Saiz {
        data: &'a [u8],
        sizes: Vec<u8>,
    },
    None,
}

fn senc_body(p: &[u8], piff: bool) -> Res<(Rd<'_>, bool, u32)> {
    let mut r = Rd::new(p);
    let (_, flags) = r.full()?;
    if piff && flags & 1 != 0 {
        r.skip(3 + 1 + 16)?; // AlgorithmID, IV_size, KID (os do tenc valem)
    }
    let n = r.u32()?;
    Ok((r, flags & 2 != 0, n))
}

/// Contexto de um `traf` para achar as informações auxiliares fora do
/// `senc`: o corpo do `moof` e onde ele começa no fluxo, e a base dos
/// deslocamentos do `traf` (a mesma dos `trun`).
pub(crate) struct MoofCtx<'a> {
    pub body: &'a [u8],
    pub body_start: u64,
    pub base: u64,
}

/// Criptografia de cada uma das `count` amostras de um `traf`, na ordem dos
/// `trun`. `prot`: a proteção da faixa; `groups`: entradas `seig` do `stbl`.
pub(crate) fn traf_encryption(
    traf: &[u8],
    prot: &TrackProtection,
    groups: &[KeyInfo],
    count: usize,
    ctx: &MoofCtx,
) -> Res<Vec<Option<SampleEncryption>>> {
    let mut local = Vec::new();
    let mut runs = None;
    let mut aux = Aux::None;
    let mut saiz: Option<(u8, Vec<u8>, u32)> = None;
    let mut saio: Option<Vec<u64>> = None;
    for c in boxes(traf) {
        let (k, p) = c?;
        match &k {
            b"sgpd" => {
                let g = parse_seig_sgpd(p)?;
                if !g.is_empty() {
                    local = g;
                }
            }
            b"sbgp" => {
                if let Some(r) = parse_seig_sbgp(p)? {
                    runs = Some(r);
                }
            }
            b"senc" => {
                let (data, subsamples, n) = senc_body(p, false)?;
                if (n as usize) < count {
                    return fail("senc com menos amostras que o trun");
                }
                aux = Aux::Senc { data, subsamples };
            }
            b"uuid" if p.len() >= 16 && p[..16] == PIFF_SENC && matches!(aux, Aux::None) => {
                let (data, subsamples, n) = senc_body(&p[16..], true)?;
                if (n as usize) < count {
                    return fail("senc (PIFF) com menos amostras que o trun");
                }
                aux = Aux::Senc { data, subsamples };
            }
            b"saiz" => {
                let mut r = Rd::new(p);
                let (_, f) = r.full()?;
                if f & 1 != 0 {
                    r.skip(8)?;
                }
                let default = r.u8()?;
                let n = r.u32()?;
                let sizes = if default == 0 {
                    r.take(n as usize)?.to_vec()
                } else {
                    Vec::new()
                };
                saiz = Some((default, sizes, n));
            }
            b"saio" => {
                let mut r = Rd::new(p);
                let (v, f) = r.full()?;
                if f & 1 != 0 {
                    r.skip(8)?;
                }
                let n = r.u32()? as usize;
                if n > r.left() / 4 {
                    return fail("saio truncado");
                }
                let offs = (0..n).map(|_| r.uv(v)).collect::<Res<Vec<_>>>()?;
                saio = Some(offs);
            }
            _ => {}
        }
    }
    if matches!(aux, Aux::None) {
        if let (Some((default, sizes, n)), Some(offs)) = (saiz, saio) {
            if (n as usize) < count {
                return fail("saiz com menos amostras que o trun");
            }
            let sizes: Vec<u8> = if default != 0 {
                vec![default; count]
            } else {
                sizes
            };
            let total: u64 = sizes.iter().map(|&s| u64::from(s)).sum();
            let [off] = offs[..] else {
                return fail("saio com mais de um deslocamento não suportado");
            };
            let at = ctx.base.saturating_add(off);
            let end = at.saturating_add(total);
            let body_end = ctx.body_start + ctx.body.len() as u64;
            if at < ctx.body_start || end > body_end {
                return fail("informação auxiliar de cifra fora do moof");
            }
            let a = (at - ctx.body_start) as usize;
            aux = Aux::Saiz {
                data: &ctx.body[a..a + total as usize],
                sizes,
            };
        }
    }

    let mut out = Vec::with_capacity(count);
    let mut run = 0usize;
    let mut left_in_run = runs.as_ref().and_then(|r| r.first()).map_or(0, |r| r.0);
    let mut saiz_pos = 0usize;
    for i in 0..count {
        // Grupo `seig` da amostra (0 = os padrões da faixa).
        let mut group = 0u32;
        if let Some(rs) = runs.as_ref() {
            while left_in_run == 0 && run + 1 < rs.len() {
                run += 1;
                left_in_run = rs[run].0;
            }
            if left_in_run > 0 {
                group = rs[run].1;
                left_in_run -= 1;
            }
        }
        let info = match group {
            0 => &prot.default,
            g if g > 0x1_0000 => match local.get((g - 0x1_0001) as usize) {
                Some(k) => k,
                None => return fail("sbgp aponta para grupo seig inexistente"),
            },
            g => match groups.get((g - 1) as usize) {
                Some(k) => k,
                None => return fail("sbgp aponta para grupo seig inexistente"),
            },
        };
        // As informações auxiliares existem para toda amostra, protegida
        // ou não: lê sempre, para manter o cursor.
        let (iv, subs) = match &mut aux {
            Aux::Senc { data, subsamples } => {
                let iv = data.take(usize::from(info.iv_size))?.to_vec();
                let subs = if *subsamples {
                    read_subsamples(data)?
                } else {
                    Vec::new()
                };
                (iv, subs)
            }
            Aux::Saiz { data, sizes } => {
                let size = usize::from(*sizes.get(i).unwrap_or(&0));
                let Some(chunk) = data.get(saiz_pos..saiz_pos + size) else {
                    return fail("informação auxiliar truncada");
                };
                saiz_pos += size;
                let mut r = Rd::new(chunk);
                let iv_n = usize::from(info.iv_size).min(size);
                let iv = r.take(iv_n)?.to_vec();
                let subs = if r.left() > 0 {
                    read_subsamples(&mut r)?
                } else {
                    Vec::new()
                };
                (iv, subs)
            }
            Aux::None => (Vec::new(), Vec::new()),
        };
        if !info.protected {
            out.push(None);
            continue;
        }
        let iv = if info.iv_size == 0 {
            info.constant_iv.clone()
        } else if iv.len() == usize::from(info.iv_size) {
            iv
        } else {
            return fail("amostra cifrada sem IV (faltam senc/saiz)");
        };
        out.push(Some(SampleEncryption {
            scheme: prot.scheme,
            kid: info.kid,
            iv,
            subsamples: subs,
            pattern: info.pattern,
        }));
    }
    Ok(out)
}

fn read_subsamples(r: &mut Rd) -> Res<Vec<Subsample>> {
    let n = usize::from(r.u16()?);
    if n > r.left() / 6 {
        return fail("subamostras truncadas");
    }
    (0..n)
        .map(|_| {
            Ok(Subsample {
                clear: u32::from(r.u16()?),
                protected: r.u32()?,
            })
        })
        .collect()
}
