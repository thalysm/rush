//! AudioSpecificConfig (ISO/IEC 14496-3 1.6.2.1) do AAC.

use crate::bits::BitRd;

/// Configuração do AAC lida do ASC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AacConfig {
    /// Audio Object Type como sinalizado (2 = LC, 5 = SBR/HE-AAC, 29 = PS/HE-AACv2).
    pub object_type: u8,
    /// Tipo do núcleo (2 no HE-AAC); igual a `object_type` sem SBR.
    pub core_object_type: u8,
    /// Taxa do núcleo (a do quadro AAC, sem SBR).
    pub core_sample_rate: u32,
    /// Taxa de saída (dobrada pelo SBR explícito).
    pub sample_rate: u32,
    /// Canais de saída (PS transforma 1 em 2); 0 quando o ASC não diz (config 0).
    pub channels: u16,
    pub sbr: bool,
    pub ps: bool,
}

const RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

fn object_type(r: &mut BitRd) -> Option<u8> {
    let t = r.bits(5)?;
    Some(if t == 31 { 32 + r.bits(6)? } else { t } as u8)
}

fn rate(r: &mut BitRd) -> Option<u32> {
    let i = r.bits(4)?;
    if i == 15 {
        r.bits(24)
    } else {
        Some(RATES.get(i as usize).copied().unwrap_or(0))
    }
}

/// Lê o AudioSpecificConfig. `None` se truncado.
pub fn parse_asc(asc: &[u8]) -> Option<AacConfig> {
    let mut r = BitRd::new(asc);
    let ot = object_type(&mut r)?;
    let core_rate = rate(&mut r)?;
    let chan_cfg = r.bits(4)?;
    let (mut core, mut out_rate, mut sbr, mut ps) = (ot, core_rate, false, false);
    if ot == 5 || ot == 29 {
        sbr = true;
        ps = ot == 29;
        out_rate = rate(&mut r)?;
        core = object_type(&mut r)?;
    }
    if core == 5 || core == 29 {
        // Sinalização estranha; trate como núcleo LC.
        core = 2;
        sbr = true;
    }
    let mut channels = match chan_cfg {
        1..=6 => chan_cfg as u16,
        7 | 12 | 14 => 8,
        11 => 7,
        _ => 0,
    };
    if ps && channels == 1 {
        channels = 2;
    }
    if out_rate == 0 {
        out_rate = core_rate;
    }
    Some(AacConfig {
        object_type: ot,
        core_object_type: core,
        core_sample_rate: core_rate,
        sample_rate: out_rate,
        channels,
        sbr,
        ps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Monta um ASC a partir de campos (valor, bits).
    fn asc(fields: &[(u32, u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut n = 0u32;
        for &(v, bits) in fields {
            for i in (0..bits).rev() {
                if n % 8 == 0 {
                    out.push(0);
                }
                *out.last_mut().unwrap() |= (((v >> i) & 1) as u8) << (7 - n % 8);
                n += 1;
            }
        }
        out
    }

    #[test]
    fn lc() {
        // 0x12 0x10: LC, 44,1 kHz, estéreo.
        let c = parse_asc(&[0x12, 0x10]).unwrap();
        assert_eq!(
            (c.object_type, c.sample_rate, c.channels, c.sbr),
            (2, 44100, 2, false)
        );
    }

    #[test]
    fn he_aac_explicit() {
        // SBR: núcleo 24 kHz estéreo, saída 48 kHz.
        let c = parse_asc(&asc(&[(5, 5), (6, 4), (2, 4), (3, 4), (2, 5)])).unwrap();
        assert_eq!(c.object_type, 5);
        assert_eq!(c.core_object_type, 2);
        assert_eq!(
            (c.core_sample_rate, c.sample_rate, c.channels),
            (24000, 48000, 2)
        );
        // PS: mono vira estéreo; taxa estendida explícita (índice 15).
        let c = parse_asc(&asc(&[
            (29, 5),
            (15, 4),
            (22050, 24),
            (1, 4),
            (15, 4),
            (44100, 24),
            (2, 5),
        ]))
        .unwrap();
        assert!(c.sbr && c.ps);
        assert_eq!(
            (c.core_sample_rate, c.sample_rate, c.channels),
            (22050, 44100, 2)
        );
        // Tipo com escape (31 → 32 + 6 bits).
        let c = parse_asc(&asc(&[(31, 5), (10, 6), (4, 4), (1, 4)])).unwrap();
        assert_eq!(c.object_type, 42);
        assert!(parse_asc(&[0x12]).is_none());
    }
}
