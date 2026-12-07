//! AAC via o decodificador do symphonia (só AAC-LC, até dois canais; o HE-AAC
//! sinalizado explicitamente é decodificado só pelo núcleo LC, na metade da
//! taxa e sem a banda alta).

use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_AAC};
use symphonia::core::formats::Packet;
use symphonia::default::codecs::AacDecoder as SymphoniaAac;

/// Amostras por quadro AAC-LC.
const FRAME_SAMPLES: u64 = 1024;

/// Taxas indexadas por `samplingFrequencyIndex` (ISO/IEC 14496-3).
const SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

/// Decodificador AAC: quadros crus (sem ADTS) → PCM `f32` intercalado.
pub struct AacDecoder {
    inner: Box<dyn Decoder>,
    sample_rate: u32,
    channels: u16,
    out: Option<(SampleBuffer<f32>, SignalSpec, u64)>,
    ts: u64,
}

impl AacDecoder {
    /// `asc` é o `AudioSpecificConfig` (a carga do `esds`/`DecoderSpecificInfo`,
    /// ou o `codec_private` do WebM). Pode vir vazio: aí valem `sample_rate` e
    /// `channels`.
    pub fn new(asc: &[u8], sample_rate: u32, channels: u16) -> Result<Self, String> {
        let parsed = parse_asc(asc);
        let (rate, chans) = match parsed {
            Some((r, c)) if r > 0 && c > 0 => (r, c),
            Some((r, _)) if r > 0 => (r, channels),
            _ => (sample_rate, channels),
        };
        if rate == 0 || chans == 0 {
            return Err("AAC: taxa ou número de canais desconhecido".to_string());
        }
        let mut params = CodecParameters::new();
        params.for_codec(CODEC_TYPE_AAC).with_sample_rate(rate);
        if let Some(layout) = channel_mask(chans) {
            params.with_channels(layout);
        }
        let opts = DecoderOptions::default();
        let with_asc = if asc.len() >= 2 {
            let mut p = params.clone();
            p.with_extra_data(asc.to_vec().into_boxed_slice());
            SymphoniaAac::try_new(&p, &opts).ok()
        } else {
            None
        };
        let inner = match with_asc {
            Some(dec) => dec,
            // Sem ASC (ou com um que o symphonia recusa): AAC-LC com a taxa e
            // os canais conhecidos.
            None => SymphoniaAac::try_new(&params, &opts).map_err(|e| format!("AAC: {e}"))?,
        };
        Ok(AacDecoder {
            inner: Box::new(inner),
            sample_rate: rate,
            channels: chans,
            out: None,
            ts: 0,
        })
    }

    /// Decodifica um quadro AAC cru. Devolve as amostras intercaladas (pode
    /// vir vazio para um quadro sem áudio).
    pub fn decode(&mut self, frame: &[u8]) -> Result<Vec<f32>, String> {
        if frame.is_empty() {
            return Ok(Vec::new());
        }
        let packet = Packet::new_from_slice(0, self.ts, FRAME_SAMPLES, frame);
        self.ts += FRAME_SAMPLES;
        let decoded = self
            .inner
            .decode(&packet)
            .map_err(|e| format!("AAC: {e}"))?;
        let spec = *decoded.spec();
        let frames = decoded.frames() as u64;
        if frames == 0 {
            return Ok(Vec::new());
        }
        let reuse = matches!(&self.out, Some((_, s, cap)) if *s == spec && *cap >= frames);
        if !reuse {
            let cap = frames.max(FRAME_SAMPLES);
            self.out = Some((SampleBuffer::new(cap, spec), spec, cap));
        }
        let (buf, _, _) = self.out.as_mut().expect("buffer criado acima");
        buf.copy_interleaved_ref(decoded);
        self.sample_rate = spec.rate;
        self.channels = spec.channels.count() as u16;
        Ok(buf.samples().to_vec())
    }

    /// Taxa de amostragem da saída, em Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Número de canais da saída.
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Esquece o estado entre quadros (para busca).
    pub fn reset(&mut self) {
        self.inner.reset();
        self.ts = 0;
    }
}

fn channel_mask(channels: u16) -> Option<symphonia::core::audio::Channels> {
    use symphonia::core::audio::Channels;
    match channels {
        1 => Some(Channels::FRONT_LEFT),
        2 => Some(Channels::FRONT_LEFT | Channels::FRONT_RIGHT),
        _ => None,
    }
}

/// Lê taxa (do núcleo) e canais de um `AudioSpecificConfig`.
fn parse_asc(asc: &[u8]) -> Option<(u32, u16)> {
    let mut bits = BitReader { data: asc, pos: 0 };
    // Tipo de objeto (5 bits, ou 6 a mais no escape 31): não importa aqui,
    // a taxa lida a seguir já é a do núcleo.
    if bits.read(5)? == 31 {
        bits.read(6)?;
    }
    let sfi = bits.read(4)? as usize;
    let rate = if sfi == 15 {
        bits.read(24)?
    } else {
        *SAMPLE_RATES.get(sfi)?
    };
    let channels = bits.read(4)? as u16;
    Some((rate, channels))
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl BitReader<'_> {
    fn read(&mut self, n: usize) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.data.get(self.pos / 8)?;
            let bit = (byte >> (7 - self.pos % 8)) & 1;
            v = (v << 1) | bit as u32;
            self.pos += 1;
        }
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asc() {
        // AAC-LC, 44100 Hz (índice 4), mono.
        assert_eq!(parse_asc(&[0x12, 0x08]), Some((44100, 1)));
        // AAC-LC, 48000 Hz, estéreo.
        assert_eq!(parse_asc(&[0x11, 0x90]), Some((48000, 2)));
        assert_eq!(parse_asc(&[0x12]), None);
        let dec = AacDecoder::new(&[0x11, 0x90], 0, 0).unwrap();
        assert_eq!((dec.sample_rate(), dec.channels()), (48000, 2));
        let dec = AacDecoder::new(&[], 22050, 1).unwrap();
        assert_eq!((dec.sample_rate(), dec.channels()), (22050, 1));
        assert!(AacDecoder::new(&[], 0, 0).is_err());
    }
}
