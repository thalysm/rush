//! Adaptador de codecs: H.264 (Media Foundation no Windows) e AAC
//! (symphonia).
//!
//! Fica na borda (ADR 0002): o motor não conhece Media Foundation nem
//! symphonia. A entrada é a configuração do codec (registro `avcC`,
//! `AudioSpecificConfig`) mais amostras codificadas isoladas; a separação do
//! contêiner (MP4 fragmentado, WebM) é feita em outro lugar.
//!
//! - [`H264Decoder`]: decodifica unidades de acesso H.264 no formato AVCC
//!   (NALs prefixadas pelo tamanho) e entrega quadros RGBA8 já convertidos de
//!   NV12 e reduzidos para caber no tamanho pedido.
//! - [`AacDecoder`]: decodifica quadros AAC crus (sem cabeçalho ADTS) para PCM
//!   `f32` intercalado.
//! - [`nv12_to_rgba`]: a conversão YUV → RGBA com redução usada pelo
//!   decodificador de vídeo, exposta para quem tiver quadros NV12 de outra
//!   fonte.

mod aac;
mod avc;
#[cfg(windows)]
mod mf;
#[cfg(windows)]
pub mod speech;
mod yuv;

pub use aac::AacDecoder;
pub use avc::{parse_avcc, AvcConfig};
pub use yuv::{fit_size, nv12_to_rgba, Nv12, YuvMatrix};

#[cfg(windows)]
pub use mf::{h264_available, H264Decoder};

/// Um quadro de vídeo decodificado.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoFrame {
    /// Largura em pixels (depois do recorte e da redução).
    pub width: u32,
    /// Altura em pixels (depois do recorte e da redução).
    pub height: u32,
    /// Instante de apresentação, em segundos.
    pub pts: f64,
    /// RGBA8 opaco (alfa 255), linha a linha, passo `width * 4`.
    pub rgba: Vec<u8>,
}

#[cfg(not(windows))]
mod stub {
    use crate::VideoFrame;

    const UNAVAILABLE: &str = "H.264 indisponível nesta plataforma";

    /// Decodificador H.264. Fora do Windows não há decodificador do sistema
    /// ligado ainda: [`H264Decoder::new`] sempre falha.
    pub struct H264Decoder {
        _private: (),
    }

    impl H264Decoder {
        /// Sempre falha fora do Windows.
        pub fn new(_avcc: &[u8]) -> Result<Self, String> {
            Err(UNAVAILABLE.to_string())
        }

        /// Sempre falha fora do Windows.
        pub fn with_low_latency(_avcc: &[u8], _low_latency: bool) -> Result<Self, String> {
            Err(UNAVAILABLE.to_string())
        }

        /// Sem efeito fora do Windows.
        pub fn set_max_output(&mut self, _max_w: u32, _max_h: u32) {}

        /// Sempre falha fora do Windows.
        pub fn decode(
            &mut self,
            _sample: &[u8],
            _pts: f64,
            _keyframe: bool,
        ) -> Result<Vec<VideoFrame>, String> {
            Err(UNAVAILABLE.to_string())
        }

        /// Nada a esvaziar fora do Windows.
        pub fn flush(&mut self) -> Vec<VideoFrame> {
            Vec::new()
        }

        /// Sem efeito fora do Windows.
        pub fn reset(&mut self) {}

        /// Nunca há aceleração fora do Windows.
        pub fn hardware(&self) -> bool {
            false
        }
    }

    /// Fora do Windows o H.264 não está disponível.
    pub fn h264_available() -> bool {
        false
    }
}

#[cfg(not(windows))]
pub use stub::{h264_available, H264Decoder};
