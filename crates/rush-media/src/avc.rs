//! H.264: AVCDecoderConfigurationRecord (`avcC`) e conversão AVCC → Annex B.

/// Conteúdo do `avcC` (ISO/IEC 14496-15 5.3.3.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvcConfig {
    pub profile: u8,
    pub compat: u8,
    pub level: u8,
    /// Bytes do prefixo de tamanho de cada NAL nas amostras (1, 2 ou 4).
    pub nal_length_size: u8,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
}

/// Lê a carga de uma caixa `avcC`. `None` se malformada.
pub fn parse_avcc(b: &[u8]) -> Option<AvcConfig> {
    if b.len() < 6 || b[0] != 1 {
        return None;
    }
    let nal_length_size = (b[4] & 3) + 1;
    if nal_length_size == 3 {
        return None;
    }
    let mut p = 6;
    let sps = param_sets(b, usize::from(b[5] & 0x1f), &mut p)?;
    let npps = usize::from(*b.get(p)?);
    p += 1;
    let pps = param_sets(b, npps, &mut p)?;
    Some(AvcConfig {
        profile: b[1],
        compat: b[2],
        level: b[3],
        nal_length_size,
        sps,
        pps,
    })
}

/// Lê `count` conjuntos de parâmetros (`u16` de tamanho + bytes) a partir de `*p`.
fn param_sets(b: &[u8], count: usize, p: &mut usize) -> Option<Vec<Vec<u8>>> {
    let mut v = Vec::with_capacity(count.min(32));
    for _ in 0..count {
        let n = usize::from(u16::from_be_bytes([*b.get(*p)?, *b.get(*p + 1)?]));
        v.push(b.get(*p + 2..*p + 2 + n)?.to_vec());
        *p += 2 + n;
    }
    Some(v)
}

/// Converte uma amostra AVCC (NALs com prefixo de tamanho) em Annex B
/// (`00 00 00 01` antes de cada NAL), acrescentando a `out`. Devolve
/// `false` (e deixa `out` como estava) se a amostra estiver malformada.
pub fn to_annexb(sample: &[u8], nal_length_size: u8, out: &mut Vec<u8>) -> bool {
    let n = usize::from(nal_length_size);
    if !(1..=4).contains(&n) {
        return false;
    }
    let start = out.len();
    out.reserve(sample.len() + sample.len() / 8 + 8);
    let mut p = 0;
    while p < sample.len() {
        let Some(len) = sample.get(p..p + n) else {
            out.truncate(start);
            return false;
        };
        let len = len.iter().fold(0usize, |a, &x| (a << 8) | usize::from(x));
        p += n;
        let Some(nal) = sample.get(p..p.saturating_add(len)) else {
            out.truncate(start);
            return false;
        };
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
        p += len;
    }
    true
}
