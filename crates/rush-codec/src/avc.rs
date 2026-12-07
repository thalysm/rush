//! Registro `avcC` (AVCDecoderConfigurationRecord, ISO/IEC 14496-15) e
//! conversão de amostras AVCC (NALs prefixadas pelo tamanho) para Annex B
//! (códigos de início `00 00 00 01`), que é o que o decodificador do sistema
//! aceita.

/// Código de início Annex B de quatro bytes.
const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// Tipo de NAL de fatia IDR.
const NAL_IDR: u8 = 5;

/// Configuração H.264 lida de um registro `avcC`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvcConfig {
    /// `AVCProfileIndication`.
    pub profile: u8,
    /// `profile_compatibility`.
    pub compatibility: u8,
    /// `AVCLevelIndication`.
    pub level: u8,
    /// Tamanho, em bytes, do prefixo de comprimento de cada NAL (1 a 4).
    pub nal_length_size: usize,
    /// Conjuntos de parâmetros de sequência (NALs completas, sem prefixo).
    pub sps: Vec<Vec<u8>>,
    /// Conjuntos de parâmetros de imagem (NALs completas, sem prefixo).
    pub pps: Vec<Vec<u8>>,
}

impl AvcConfig {
    /// SPS e PPS em Annex B, prontos para ir antes de uma unidade de acesso
    /// IDR.
    pub fn annexb_parameter_sets(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for nal in self.sps.iter().chain(&self.pps) {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(nal);
        }
        out
    }
}

/// Lê um registro `avcC` cru (o conteúdo da caixa, sem o cabeçalho de caixa).
pub fn parse_avcc(b: &[u8]) -> Result<AvcConfig, String> {
    let err = || "avcC truncado ou inválido".to_string();
    if b.len() < 7 {
        return Err(err());
    }
    if b[0] != 1 {
        return Err(format!("avcC: versão {} não suportada", b[0]));
    }
    let nal_length_size = (b[4] & 0b11) as usize + 1;
    let mut pos = 5;
    let read_list = |count: usize, pos: &mut usize| -> Result<Vec<Vec<u8>>, String> {
        let mut list = Vec::with_capacity(count);
        for _ in 0..count {
            let len_bytes = b.get(*pos..*pos + 2).ok_or_else(err)?;
            let len = u16::from_be_bytes([len_bytes[0], len_bytes[1]]) as usize;
            *pos += 2;
            let nal = b.get(*pos..*pos + len).ok_or_else(err)?;
            *pos += len;
            if !nal.is_empty() {
                list.push(nal.to_vec());
            }
        }
        Ok(list)
    };
    let num_sps = (b[5] & 0x1f) as usize;
    pos += 1;
    let sps = read_list(num_sps, &mut pos)?;
    let num_pps = *b.get(pos).ok_or_else(err)? as usize;
    pos += 1;
    let pps = read_list(num_pps, &mut pos)?;
    if sps.is_empty() || pps.is_empty() {
        return Err("avcC sem SPS ou PPS".to_string());
    }
    Ok(AvcConfig {
        profile: b[1],
        compatibility: b[2],
        level: b[3],
        nal_length_size,
        sps,
        pps,
    })
}

/// Converte uma unidade de acesso AVCC para Annex B, acrescentando em `out`.
/// Devolve se a unidade tem uma fatia IDR.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn avcc_to_annexb(
    sample: &[u8],
    nal_length_size: usize,
    out: &mut Vec<u8>,
) -> Result<bool, String> {
    let mut has_idr = false;
    let mut pos = 0;
    while pos < sample.len() {
        let len_bytes = sample
            .get(pos..pos + nal_length_size)
            .ok_or("amostra H.264 truncada (prefixo de tamanho)")?;
        let len = len_bytes
            .iter()
            .fold(0usize, |acc, &byte| (acc << 8) | byte as usize);
        pos += nal_length_size;
        let nal = sample
            .get(pos..pos + len)
            .ok_or("amostra H.264 truncada (NAL)")?;
        pos += len;
        if let Some(&header) = nal.first() {
            has_idr |= header & 0x1f == NAL_IDR;
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(nal);
        }
    }
    Ok(has_idr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_avcc_and_converts() {
        let avcc = [
            1, 0x64, 0, 0x1f, 0xff, 0xe1, 0, 3, 0x67, 1, 2, 1, 0, 2, 0x68, 9,
        ];
        let cfg = parse_avcc(&avcc).unwrap();
        assert_eq!(cfg.nal_length_size, 4);
        assert_eq!(cfg.sps, vec![vec![0x67, 1, 2]]);
        assert_eq!(cfg.pps, vec![vec![0x68, 9]]);
        assert_eq!(
            cfg.annexb_parameter_sets(),
            vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 9]
        );

        let sample = [0, 0, 0, 2, 0x65, 7, 0, 0, 0, 1, 0x06];
        let mut out = Vec::new();
        assert!(avcc_to_annexb(&sample, 4, &mut out).unwrap());
        assert_eq!(out, vec![0, 0, 0, 1, 0x65, 7, 0, 0, 0, 1, 0x06]);

        let mut out = Vec::new();
        assert!(!avcc_to_annexb(&[0, 2, 0x41, 1], 2, &mut out).unwrap());
        assert!(avcc_to_annexb(&[0, 0, 0, 9, 0x41], 4, &mut out).is_err());
        assert!(parse_avcc(&avcc[..9]).is_err());
    }
}
