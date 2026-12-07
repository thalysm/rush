//! Adaptador da porta [`rush_engine::ImageDecoder`] sobre a crate `image`.
//!
//! Fica na borda, como `rush-net` e `rush-text` (ver docs/adr/0002 e 0004):
//! o núcleo só conhece [`rush_gfx::Image`].

use std::io::Cursor;

use image::{imageops::FilterType, ImageReader, Limits, RgbaImage};
use rush_gfx::Image;

/// Decodificador de PNG, JPEG, GIF (primeiro quadro) e WebP.
#[derive(Clone, Copy, Debug, Default)]
pub struct Decoder;

/// Imagens acima disso são recusadas antes de alocar.
const MAX_SIDE: u32 = 12_000;
const MAX_ALLOC: u64 = 512 << 20;

fn decode_rgba(bytes: &[u8]) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    Some(reader.decode().ok()?.into_rgba8())
}

impl Decoder {
    /// Decodifica e reduz proporcionalmente para RGBA8 não pré-multiplicado.
    pub fn decode_rgba_scaled(
        &self,
        bytes: &[u8],
        max_w: u32,
        max_h: u32,
    ) -> Option<(u32, u32, Vec<u8>)> {
        let rgba = decode_rgba(bytes)?;
        let (w, h) = rgba.dimensions();
        if w == 0 || h == 0 {
            return None;
        }
        let mw = max_w.max(1);
        let mh = max_h.max(1);
        if w <= mw && h <= mh {
            return Some((w, h, rgba.into_raw()));
        }
        let scale = (mw as f64 / w as f64).min(mh as f64 / h as f64);
        let nw = ((w as f64 * scale).round() as u32).clamp(1, mw);
        let nh = ((h as f64 * scale).round() as u32).clamp(1, mh);
        let resized = image::imageops::resize(&rgba, nw, nh, FilterType::Triangle);
        Some((nw, nh, resized.into_raw()))
    }

    /// Decodifica e reduz proporcionalmente com filtro bilinear rápido
    /// (`FilterType::Triangle`) quando alguma dimensão excede `max_w` ou
    /// `max_h`, mantendo ao menos 1 px em cada eixo.
    pub fn decode_scaled(&self, bytes: &[u8], max_w: u32, max_h: u32) -> Option<Image> {
        let (w, h, raw) = self.decode_rgba_scaled(bytes, max_w, max_h)?;
        Some(Image::from_rgba8(w, h, &raw))
    }
}

impl rush_engine::ImageDecoder for Decoder {
    fn decode(&self, bytes: &[u8]) -> Option<Image> {
        let rgba = decode_rgba(bytes)?;
        let (w, h) = rgba.dimensions();
        Some(Image::from_rgba8(w, h, rgba.as_raw()))
    }

    fn decode_scaled(&self, bytes: &[u8], max_w: u32, max_h: u32) -> Option<Image> {
        Decoder::decode_scaled(self, bytes, max_w, max_h)
    }

    fn dimensions(&self, bytes: &[u8]) -> Option<(u32, u32)> {
        let reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        reader.into_dimensions().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_engine::ImageDecoder;

    #[test]
    fn decodes_png_premultiplied() {
        let mut img = image::RgbaImage::new(2, 1);
        img.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        img.put_pixel(1, 0, image::Rgba([0, 0, 255, 128]));
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let out = Decoder.decode(&png).unwrap();
        assert_eq!((out.width, out.height), (2, 1));
        assert_eq!(out.px[0], 0xffff0000);
        assert_eq!(out.px[1], 0x80000080);
    }

    #[test]
    fn rejects_garbage() {
        assert!(Decoder.decode(b"nao e imagem").is_none());
    }

    fn make_png(w: u32, h: u32) -> Vec<u8> {
        let mut img = image::RgbaImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgba([(x & 0xff) as u8, (y & 0xff) as u8, 128, 255]);
        }
        let mut png = Vec::new();
        img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        png
    }

    #[test]
    fn decode_scaled_keeps_dimensions_when_within_bounds() {
        let png = make_png(4, 2);
        let out = Decoder.decode_scaled(&png, 10, 10).unwrap();
        assert_eq!((out.width, out.height), (4, 2));
        let full = Decoder.decode(&png).unwrap();
        assert_eq!(out.px, full.px);
    }

    #[test]
    fn decode_scaled_preserves_aspect_ratio() {
        let wide = make_png(200, 100);
        let out_wide = Decoder.decode_scaled(&wide, 50, 50).unwrap();
        assert_eq!((out_wide.width, out_wide.height), (50, 25));

        let tall = make_png(100, 200);
        let out_tall = Decoder.decode_scaled(&tall, 50, 50).unwrap();
        assert_eq!((out_tall.width, out_tall.height), (25, 50));
    }

    #[test]
    fn decode_scaled_clamps_to_at_least_1px() {
        let strip = make_png(400, 4);
        let out = Decoder.decode_scaled(&strip, 10, 10).unwrap();
        assert_eq!((out.width, out.height), (10, 1));

        let tiny = make_png(8, 8);
        let out_zero = Decoder.decode_scaled(&tiny, 0, 0).unwrap();
        assert_eq!((out_zero.width, out_zero.height), (1, 1));
    }

    #[test]
    fn decode_scaled_rejects_garbage() {
        assert!(Decoder.decode_scaled(b"nao e imagem", 64, 64).is_none());
    }
}
