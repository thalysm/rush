//! Adaptador da porta [`rush_engine::ImageDecoder`] sobre a crate `image`.
//!
//! Fica na borda, como `rush-net` e `rush-text` (ver docs/adr/0002 e 0004):
//! o núcleo só conhece [`rush_gfx::Image`].

use std::io::Cursor;

use image::{ImageReader, Limits};
use rush_gfx::Image;

/// Decodificador de PNG, JPEG, GIF (primeiro quadro) e WebP.
#[derive(Clone, Copy, Debug, Default)]
pub struct Decoder;

/// Imagens acima disso são recusadas antes de alocar.
const MAX_SIDE: u32 = 12_000;
const MAX_ALLOC: u64 = 512 << 20;

impl rush_engine::ImageDecoder for Decoder {
    fn decode(&self, bytes: &[u8]) -> Option<Image> {
        let mut reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_SIDE);
        limits.max_image_height = Some(MAX_SIDE);
        limits.max_alloc = Some(MAX_ALLOC);
        reader.limits(limits);
        let rgba = reader.decode().ok()?.into_rgba8();
        let (w, h) = rgba.dimensions();
        Some(Image::from_rgba8(w, h, rgba.as_raw()))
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
}
