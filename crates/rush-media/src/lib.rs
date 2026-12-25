//! Mídia do Rush: demuxer MP4/fMP4 próprio, faixas de tempo e suporte de
//! codecs (MSE). Sem dependências externas.
//!
//! Este crate só lê contêineres: separa as faixas, extrai as amostras
//! codificadas (com tempos em segundos) e a configuração do codec (`avcC`,
//! `AudioSpecificConfig`). A decodificação mora em outro crate.
//!
//! - [`FragmentedParser`]: MP4 fragmentado em fluxo, para Media Source
//!   Extensions (`SourceBuffer.appendBuffer`).
//! - [`demux_file`]: arquivo inteiro (MP4 progressivo ou fragmentado), para
//!   `<video src=arquivo.mp4>`.
//! - [`FileIndex`]: o mesmo arquivo lido aos poucos: onde está cada amostra,
//!   para tocar enquanto ele chega.
//! - [`webm`]: o cabeçalho de um WebM e o ponto de onde tocar.
//! - [`TimeRanges`]: faixas de tempo armazenadas (`buffered`).
//! - [`codecs`]: respostas de `isTypeSupported` e `canPlayType`.
//! - [`cenc`]: Common Encryption (`encv`/`enca`, `pssh`, `senc`...): o
//!   demuxer devolve, por amostra, KID, IV, subamostras e padrão; quem
//!   decifra é o CDM (`rush-cdm`).
//!
//! Os tempos devolvidos são os do arquivo. O `timestampOffset` do
//! `SourceBuffer` não é aplicado aqui: quem chama soma.

mod bits;
mod frag;
mod index;
mod mp4;
mod ranges;

pub mod aac;
pub mod avc;
pub mod cenc;
pub mod codecs;
pub mod webm;

pub use frag::FragmentedParser;
pub use index::{FileIndex, IndexTrack, Progress, SampleLoc};
pub use mp4::demux_file;
pub use ranges::{TimeRanges, RANGE_TOLERANCE};

use std::fmt;

/// Tipo de faixa.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrackKind {
    Video,
    Audio,
}

/// Descrição de uma faixa, tirada do `moov`.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackInfo {
    pub id: u32,
    pub kind: TrackKind,
    /// Codec no formato da RFC 6381, derivado do fluxo: `avc1.64001f`,
    /// `mp4a.40.2`. Codecs que o Rush não conhece ficam só com o fourcc
    /// (`hvc1`, `vp09`, `opus`...).
    pub codec: String,
    /// Unidades de tempo por segundo da mídia (`mdhd`).
    pub timescale: u32,
    /// Duração em segundos, quando conhecida (`mdhd`, `tkhd` ou `mehd`).
    pub duration: Option<f64>,
    /// Vídeo: dimensões codificadas (entrada `avc1`; `tkhd` se faltar).
    pub width: u32,
    pub height: u32,
    /// Vídeo H.264: carga crua da caixa `avcC` (AVCDecoderConfigurationRecord).
    pub avcc: Vec<u8>,
    /// Áudio: taxa de amostragem e canais de saída (do ASC quando houver).
    pub sample_rate: u32,
    pub channels: u16,
    /// Áudio AAC: AudioSpecificConfig (DecoderSpecificInfo do `esds`).
    pub asc: Vec<u8>,
    /// Faixa cifrada (`encv`/`enca`): esquema e padrões do `tenc`. O
    /// `codec` acima já é o do formato original.
    pub protection: Option<cenc::TrackProtection>,
}

/// Uma amostra codificada. Tempos em segundos, sem `timestampOffset`.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub track_id: u32,
    /// Tempo de decodificação.
    pub dts: f64,
    /// Tempo de apresentação (dts + deslocamento de composição).
    pub pts: f64,
    pub duration: f64,
    /// Ponto de acesso aleatório (quadro-chave). Áudio é sempre `true`.
    pub keyframe: bool,
    /// Bytes como estão no arquivo: NALs com prefixo de tamanho (AVCC) no
    /// H.264, quadro AAC cru no áudio.
    pub data: Vec<u8>,
    /// Amostra cifrada: como decifrá-la (os bytes acima estão cifrados).
    pub encryption: Option<cenc::SampleEncryption>,
}

/// O que o [`FragmentedParser`] produz a cada `push`.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Segmento de inicialização (`moov`) lido; vem de novo a cada `moov`.
    Init(Vec<TrackInfo>),
    /// Amostras de um fragmento (`moof` + `mdat`), em ordem de decodificação.
    Samples(Vec<Sample>),
    /// Dados de inicialização de conteúdo cifrado (`pssh` do `moov` ou de
    /// um `moof`): disparam o evento `encrypted` da EME. Vem logo depois
    /// do `Init` (ou do fragmento) que os trouxe.
    Protection(cenc::InitData),
}

/// Erro de mídia (arquivo malformado, truncado ou não suportado).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaError(pub String);

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "erro de mídia: {}", self.0)
    }
}

impl std::error::Error for MediaError {}

pub(crate) type Res<T> = Result<T, MediaError>;

pub(crate) fn fail<T>(msg: &str) -> Res<T> {
    Err(MediaError(msg.to_string()))
}
