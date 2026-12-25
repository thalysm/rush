//! O bastante de um WebM (Matroska) para tocar enquanto ele chega: tamanho,
//! duração e faixas do cabeçalho, e o ponto do arquivo onde começa um tempo
//! (`Cues`). Quem decodifica são os adaptadores de borda.

use crate::{fail, MediaError, Res};

const EBML: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114D_9B74;
const INFO: u32 = 0x1549_A966;
const TRACKS: u32 = 0x1654_AE6B;
const CLUSTER: u32 = 0x1F43_B675;
const CUES: u32 = 0x1C53_BB6B;

/// Maior elemento do cabeçalho ou índice que se guarda inteiro.
const MAX_PART: u64 = 16 << 20;
/// Pontos do índice (um por segundo em mais de 70 h).
const MAX_CUES: usize = 1 << 18;

/// O cabeçalho do arquivo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Header {
    /// Tamanho do vídeo, se há um.
    pub video: Option<(u32, u32)>,
    pub audio: bool,
    /// Duração em segundos, se o arquivo diz.
    pub duration: Option<f64>,
    /// Quadros por segundo, se o arquivo diz.
    pub fps: Option<f64>,
    /// Onde começa o primeiro `Cluster` (os dados): o que vem antes é
    /// preciso para tocar de qualquer ponto.
    pub data: u64,
    /// Onde fica o índice de tempos.
    cues_at: Option<u64>,
    /// Do que são contadas as posições do arquivo.
    base: u64,
    /// Segundos por unidade de tempo.
    scale: f64,
}

/// Lê bytes do arquivo (posição e quantidade).
type Read<'a> = &'a mut dyn FnMut(u64, usize) -> Option<Vec<u8>>;

/// Número de tamanho variável; `None` se for "desconhecido".
fn vint(b: &[u8]) -> Option<(Option<u64>, usize)> {
    let first = *b.first()?;
    let n = first.leading_zeros() as usize + 1;
    if n > 8 || b.len() < n {
        return None;
    }
    let mut v = u64::from(first) & ((1u64 << (8 - n)) - 1);
    for &x in &b[1..n] {
        v = v << 8 | u64::from(x);
    }
    let unknown = v == (1u64 << (7 * n)) - 1;
    Some(((!unknown).then_some(v), n))
}

/// Cabeçalho de um elemento: identificação, tamanho e quantos bytes ocupa.
fn element(b: &[u8]) -> Option<(u32, Option<u64>, usize)> {
    let n = b.first()?.leading_zeros() as usize + 1;
    if n > 4 || b.len() < n {
        return None;
    }
    let id = b[..n].iter().fold(0u32, |a, &x| a << 8 | u32::from(x));
    let (size, m) = vint(&b[n..])?;
    Some((id, size, n + m))
}

/// Percorre os filhos de um elemento (o que passa do fim é cortado).
fn children(mut b: &[u8], mut f: impl FnMut(u32, &[u8])) {
    while let Some((id, size, n)) = element(b) {
        let left = b.len() - n;
        let len = size.map_or(left, |s| usize::try_from(s).unwrap_or(left).min(left));
        f(id, &b[n..n + len]);
        b = &b[n + len..];
    }
}

fn uint(b: &[u8]) -> u64 {
    b.iter().take(8).fold(0, |a, &x| a << 8 | u64::from(x))
}

fn float(b: &[u8]) -> f64 {
    match b.len() {
        4 => f64::from(f32::from_bits(uint(b) as u32)),
        8 => f64::from_bits(uint(b)),
        _ => 0.0,
    }
}

/// Os 12 bytes do começo de um elemento (menos, no fim do arquivo).
fn head_at(read: Read, pos: u64) -> Option<(u32, Option<u64>, usize)> {
    element(&read(pos, 12).or_else(|| read(pos, 2))?)
}

/// Lê o cabeçalho. `read` espera os bytes chegarem; `None` é o fim (ou a
/// desistência) da leitura.
pub fn header(read: Read) -> Result<Header, MediaError> {
    let Some((EBML, Some(size), n)) = head_at(read, 0) else {
        return fail("não é um WebM");
    };
    let mut pos = (n as u64).saturating_add(size);
    let Some((SEGMENT, _, n)) = head_at(read, pos) else {
        return fail("segmento ausente");
    };
    pos = pos.saturating_add(n as u64);
    let mut h = Header {
        base: pos,
        scale: 1e-3,
        ..Header::default()
    };
    let mut length = 0.0;
    let mut tracks = false;
    loop {
        let Some((id, size, n)) = head_at(read, pos) else {
            return fail("cabeçalho incompleto");
        };
        if id == CLUSTER {
            break;
        }
        let Some(size) = size else {
            return fail("elemento sem tamanho antes dos dados");
        };
        let at = pos.saturating_add(n as u64);
        if id == CUES {
            h.cues_at = Some(pos);
        }
        if matches!(id, SEEK_HEAD | INFO | TRACKS) {
            if size > MAX_PART {
                return fail("cabeçalho grande demais");
            }
            let Some(b) = read(at, size as usize) else {
                return fail("cabeçalho incompleto");
            };
            match id {
                INFO => children(&b, |id, b| match id {
                    0x2A_D7B1 => h.scale = uint(b) as f64 / 1e9,
                    0x4489 => length = float(b),
                    _ => {}
                }),
                TRACKS => {
                    tracks = true;
                    children(&b, |id, b| {
                        if id == 0xAE {
                            track(&mut h, b);
                        }
                    });
                }
                _ => children(&b, |id, b| {
                    let (mut what, mut at) = (0, None);
                    if id == 0x4DBB {
                        children(b, |id, b| match id {
                            0x53AB => what = uint(b) as u32,
                            0x53AC => at = Some(uint(b)),
                            _ => {}
                        });
                    }
                    if what == CUES {
                        h.cues_at = at.map(|a| h.base.saturating_add(a));
                    }
                }),
            }
        }
        pos = at.saturating_add(size);
    }
    if !tracks || (h.video.is_none() && !h.audio) {
        return fail("nenhuma faixa de áudio ou vídeo");
    }
    h.data = pos;
    let d = length * h.scale;
    h.duration = (d.is_finite() && d > 0.0).then_some(d);
    Ok(h)
}

fn track(h: &mut Header, b: &[u8]) {
    let (mut kind, mut every, mut size) = (0, 0, (0, 0));
    children(b, |id, b| match id {
        0x83 => kind = uint(b),
        0x23_E383 => every = uint(b),
        0xE0 => children(b, |id, b| match id {
            0xB0 => size.0 = uint(b) as u32,
            0xBA => size.1 = uint(b) as u32,
            _ => {}
        }),
        _ => {}
    });
    match kind {
        1 if h.video.is_none() && size.0 > 0 && size.1 > 0 => {
            h.video = Some(size);
            h.fps = (every > 0).then(|| 1e9 / every as f64);
        }
        2 => h.audio = true,
        _ => {}
    }
}

impl Header {
    /// Onde começar a ler para tocar de `t`: o último ponto do índice antes
    /// dele, ou o começo dos dados se não há índice.
    pub fn seek(&self, t: f64, read: Read) -> u64 {
        if t <= 0.0 {
            return self.data;
        }
        self.cues(read)
            .unwrap_or_default()
            .iter()
            .filter(|c| c.0 <= t + 1e-3 && c.1 >= self.data)
            .map(|c| c.1)
            .max()
            .unwrap_or(self.data)
    }

    /// O índice: tempo e posição de cada ponto.
    fn cues(&self, read: Read) -> Res<Vec<(f64, u64)>> {
        let Some(at) = self.cues_at else {
            return Ok(Vec::new());
        };
        let Some((CUES, Some(size), n)) = head_at(read, at) else {
            return fail("índice ausente");
        };
        if size > MAX_PART {
            return fail("índice grande demais");
        }
        let Some(b) = read(at.saturating_add(n as u64), size as usize) else {
            return fail("índice incompleto");
        };
        let mut out = Vec::new();
        children(&b, |id, b| {
            if id != 0xBB || out.len() >= MAX_CUES {
                return;
            }
            let (mut time, mut pos) = (0, None);
            children(b, |id, b| match id {
                0xB3 => time = uint(b),
                0xB7 => children(b, |id, b| {
                    if id == 0xF1 && pos.is_none() {
                        pos = Some(uint(b));
                    }
                }),
                _ => {}
            });
            if let Some(p) = pos {
                out.push((time as f64 * self.scale, self.base.saturating_add(p)));
            }
        });
        Ok(out)
    }
}
