//! Imagens animadas: GIF, WebP animado e APNG, um quadro por vez.
//!
//! Os quadros são decodificados conforme aparecem: abertos, um GIF de 5 MB
//! passa fácil de 200 MiB. Quando todos cabem em [`KEEP`] eles ficam guardados
//! e as voltas seguintes não decodificam mais nada.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::imageops::FilterType;
use image::{AnimationDecoder, Frames, ImageDecoder, ImageFormat, Limits};
use rush_engine::Animation;
use rush_gfx::Image;

use crate::{MAX_ALLOC, MAX_SIDE};

/// Quadros guardados por imagem, no máximo.
const KEEP: usize = 8 << 20;
/// Pausas curtas demais viram esta, como nos outros navegadores.
const SLOWED: Duration = Duration::from_millis(100);

/// Quantas vezes a animação toca (`None` = para sempre); erro se não é uma
/// animação.
fn plays(bytes: &[u8]) -> Option<(ImageFormat, Option<u32>)> {
    let count = |n: u32| (n > 0).then_some(n);
    match image::guess_format(bytes).ok()? {
        ImageFormat::Gif => {
            let n = gif_plays(bytes)?;
            Some((ImageFormat::Gif, n))
        }
        ImageFormat::WebP => {
            // RIFF....WEBP VP8X: o bit 1 é "animado"; `ANIM` traz as voltas
            // depois da cor de fundo.
            if bytes.get(12..16) != Some(b"VP8X") || bytes.get(20)? & 2 == 0 {
                return None;
            }
            let mut at = 12;
            loop {
                let head = bytes.get(at..at + 8)?;
                let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
                if &head[..4] == b"ANIM" {
                    let n = bytes.get(at + 12..at + 14)?;
                    let n = u16::from_le_bytes([n[0], n[1]]) as u32;
                    return Some((ImageFormat::WebP, count(n)));
                }
                at = at
                    .checked_add(8)?
                    .checked_add(size)?
                    .checked_add(size & 1)?;
            }
        }
        ImageFormat::Png => {
            // `acTL` (quadros, voltas) vem antes do `IDAT`.
            let mut at = 8;
            loop {
                let head = bytes.get(at..at + 8)?;
                let size = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
                match &head[4..] {
                    b"acTL" => {
                        let d = bytes.get(at + 8..at + 16)?;
                        let frames = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
                        let n = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
                        return (frames > 1).then_some((ImageFormat::Png, count(n)));
                    }
                    b"IDAT" => return None,
                    _ => at = at.checked_add(12)?.checked_add(size)?,
                }
            }
        }
        _ => None,
    }
}

/// Anda pelos blocos do GIF: `None` se só há um quadro; senão as voltas.
fn gif_plays(b: &[u8]) -> Option<Option<u32>> {
    let table = |flags: u8| {
        if flags & 0x80 != 0 {
            3usize << ((flags & 7) + 1)
        } else {
            0
        }
    };
    // Subblocos: tamanho, dados..., 0.
    let skip = |mut at: usize| {
        while let Some(&n) = b.get(at) {
            at += 1 + n as usize;
            if n == 0 {
                break;
            }
        }
        at
    };
    let mut at = 13 + table(*b.get(10)?);
    let mut frames = 0;
    // Sem a extensão de voltas, toca uma vez.
    let mut plays = Some(1);
    loop {
        match b.get(at) {
            Some(0x21) => {
                let data = at + 2;
                if b.get(data..data + 14) == Some(b"\x0bNETSCAPE2.0\x03\x01") {
                    let (lo, hi) = (*b.get(data + 14)?, *b.get(data + 15)?);
                    let n = u16::from_le_bytes([lo, hi]) as u32;
                    plays = (n > 0).then_some(n + 1);
                }
                at = skip(data);
            }
            Some(0x2c) => {
                frames += 1;
                // Descritor, tabela local e o tamanho mínimo do código LZW.
                at = skip(at + 10 + table(*b.get(at + 9)?) + 1);
            }
            // Fim, arquivo cortado ou lixo depois dos quadros.
            _ => return (frames > 1).then_some(plays),
        }
        // Já basta: a extensão de voltas vem antes do primeiro quadro.
        if frames > 1 {
            return Some(plays);
        }
    }
}

pub(crate) fn is_animated(bytes: &[u8]) -> bool {
    plays(bytes).is_some()
}

pub(crate) fn open(bytes: Arc<[u8]>) -> Option<Box<dyn Animation>> {
    let (format, plays) = plays(&bytes)?;
    Some(Box::new(Player {
        bytes,
        format,
        left: plays,
        frames: None,
        at: 0,
        kept: Vec::new(),
        kept_bytes: 0,
        all_kept: false,
    }))
}

struct Player {
    bytes: Arc<[u8]>,
    format: ImageFormat,
    /// Voltas que faltam, contando a atual.
    left: Option<u32>,
    frames: Option<Frames<'static>>,
    /// Próximo quadro da volta.
    at: usize,
    kept: Vec<(Arc<Image>, Duration)>,
    kept_bytes: usize,
    /// `kept` tem a volta inteira.
    all_kept: bool,
}

impl Player {
    fn start(&self) -> Option<Frames<'static>> {
        let r = Cursor::new(self.bytes.clone());
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(MAX_ALLOC);
        Some(match self.format {
            ImageFormat::Gif => {
                let mut d = GifDecoder::new(r).ok()?;
                d.set_limits(limits).ok()?;
                d.into_frames()
            }
            ImageFormat::WebP => {
                let mut d = WebPDecoder::new(r).ok()?;
                d.set_limits(limits).ok()?;
                d.into_frames()
            }
            _ => PngDecoder::with_limits(r, limits)
                .ok()?
                .apng()
                .ok()?
                .into_frames(),
        })
    }

    /// Fim de uma volta: `false` se era a última.
    fn rewind(&mut self) -> bool {
        self.at = 0;
        self.frames = None;
        match &mut self.left {
            Some(n) => {
                *n -= 1;
                *n > 0
            }
            None => true,
        }
    }
}

impl Animation for Player {
    fn next(&mut self, w: u32, h: u32) -> Option<(Arc<Image>, Duration)> {
        if self.left == Some(0) {
            return None;
        }
        if self.all_kept {
            if self.at >= self.kept.len() && !self.rewind() {
                return None;
            }
            self.at += 1;
            return self.kept.get(self.at - 1).cloned();
        }
        if self.frames.is_none() {
            self.frames = Some(self.start()?);
        }
        let frame = match self.frames.as_mut()?.next() {
            Some(Ok(f)) => f,
            // Fim da volta, ou um quadro estragado: o que veio antes dele vale.
            _ => {
                let shown = self.at;
                if shown < 2 || !self.rewind() {
                    self.left = Some(0);
                    return None;
                }
                self.all_kept = self.kept.len() == shown;
                return self.next(w, h);
            }
        };
        let (num, den) = frame.delay().numer_denom_ms();
        let delay = Duration::from_micros(num as u64 * 1000 / den.max(1) as u64);
        let delay = if delay <= Duration::from_millis(10) {
            SLOWED
        } else {
            delay
        };
        let mut rgba = frame.into_buffer();
        if rgba.dimensions() != (w, h) {
            rgba = image::imageops::resize(&rgba, w.max(1), h.max(1), FilterType::Triangle);
        }
        let img = Arc::new(Image::from_rgba8(w, h, rgba.as_raw()));
        if self.kept.len() == self.at {
            if self.kept_bytes + img.bytes() <= KEEP {
                self.kept_bytes += img.bytes();
                self.kept.push((img.clone(), delay));
            } else {
                self.kept = Vec::new();
                self.kept_bytes = 0;
            }
        }
        self.at += 1;
        Some((img, delay))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, Rgba, RgbaImage};

    fn gif(colors: &[[u8; 4]], ms: u32, repeat: Option<Repeat>) -> Arc<[u8]> {
        let mut out = Vec::new();
        {
            let mut e = GifEncoder::new(&mut out);
            if let Some(r) = repeat {
                e.set_repeat(r).unwrap();
            }
            for c in colors {
                let img = RgbaImage::from_pixel(8, 4, Rgba(*c));
                let d = Delay::from_numer_denom_ms(ms, 1);
                e.encode_frame(Frame::from_parts(img, 0, 0, d)).unwrap();
            }
        }
        out.into()
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    #[test]
    fn a_still_gif_is_not_an_animation() {
        assert!(!is_animated(&gif(&[RED], 100, Some(Repeat::Infinite))));
        assert!(!is_animated(b"GIF89a"));
        assert!(!is_animated(b"nada"));
        assert!(open(gif(&[RED], 100, None)).is_none());
    }

    #[test]
    fn frames_loop_with_their_delays_and_size() {
        let mut a = open(gif(&[RED, BLUE], 70, Some(Repeat::Infinite))).unwrap();
        for _ in 0..3 {
            let (img, d) = a.next(8, 4).unwrap();
            assert_eq!((img.width, img.height, img.px[0]), (8, 4, 0xffff_0000));
            assert_eq!(d, Duration::from_millis(70));
            assert_eq!(a.next(8, 4).unwrap().0.px[31], 0xff00_00ff);
        }
        // No tamanho pedido, qualquer que seja o do arquivo.
        let mut a = open(gif(&[RED, BLUE], 0, Some(Repeat::Infinite))).unwrap();
        let (img, d) = a.next(4, 2).unwrap();
        assert_eq!((img.width, img.height, img.px.len()), (4, 2, 8));
        assert_eq!(d, SLOWED);
    }

    #[test]
    fn a_finite_animation_stops() {
        // Sem a extensão: uma volta. Com "2 repetições": três.
        let mut once = open(gif(&[RED, BLUE], 50, None)).unwrap();
        assert!(once.next(8, 4).is_some() && once.next(8, 4).is_some());
        assert!(once.next(8, 4).is_none() && once.next(8, 4).is_none());
        let mut thrice = open(gif(&[RED, BLUE], 50, Some(Repeat::Finite(2)))).unwrap();
        let n = std::iter::from_fn(|| thrice.next(8, 4)).take(50).count();
        assert_eq!(n, 6);
    }

    #[test]
    fn a_cut_file_keeps_what_arrived() {
        let whole = gif(&[RED, BLUE, RED, BLUE], 50, Some(Repeat::Infinite));
        for n in 0..whole.len() {
            if let Some(mut a) = open(whole[..n].into()) {
                for _ in 0..12 {
                    if a.next(8, 4).is_none() {
                        break;
                    }
                }
            }
        }
    }
}
