//! Imagens: `XObject /Image` em RGB com Flate e alfa em `/SMask`, ou o
//! JPEG original passado direto (`/DCTDecode`) quando a imagem é opaca.

use rush_gfx::Image;

use crate::obj::Pdf;

/// Dimensões e componentes de um JPEG (do primeiro marcador SOF).
pub fn jpeg_info(b: &[u8]) -> Option<(u32, u32, u8)> {
    if b.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut i = 2;
    while i + 4 <= b.len() {
        if b[i] != 0xFF {
            i += 1;
            continue;
        }
        let m = b[i + 1];
        if m == 0xFF {
            i += 1;
            continue;
        }
        if m == 0xD8 || (0xD0..=0xD7).contains(&m) || m == 0x01 {
            i += 2;
            continue;
        }
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        // SOF0..SOF15, exceto DHT (C4), JPG (C8) e DAC (CC).
        if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            let s = b.get(i + 4..i + 2 + len)?;
            let h = u16::from_be_bytes([*s.get(1)?, *s.get(2)?]) as u32;
            let w = u16::from_be_bytes([*s.get(3)?, *s.get(4)?]) as u32;
            let n = *s.get(5)?;
            return Some((w, h, n));
        }
        i += 2 + len;
    }
    None
}

fn opaque(img: &Image) -> bool {
    img.px.iter().all(|&p| p >> 24 == 255)
}

/// Escreve a imagem como `XObject`; devolve o id.
pub fn write_image(pdf: &mut Pdf, img: &Image, jpeg: Option<&[u8]>, interpolate: bool) -> u32 {
    let id = pdf.alloc();
    let interp = if interpolate {
        " /Interpolate true"
    } else {
        ""
    };
    if let Some(j) = jpeg {
        if let Some((jw, jh, n)) = jpeg_info(j) {
            let same_shape =
                (jw as f32 / jh.max(1) as f32 - img.width as f32 / img.height.max(1) as f32).abs()
                    < 0.01;
            if (n == 1 || n == 3) && same_shape && opaque(img) {
                let cs = if n == 1 { "/DeviceGray" } else { "/DeviceRGB" };
                pdf.stream(
                    id,
                    &format!(
                        "/Type /XObject /Subtype /Image /Width {jw} /Height {jh} /ColorSpace {cs} /BitsPerComponent 8 /Filter /DCTDecode{interp}"
                    ),
                    j,
                    false,
                );
                return id;
            }
        }
    }
    let n = img.px.len();
    let mut rgb = Vec::with_capacity(n * 3);
    let mut alpha = Vec::with_capacity(n);
    let mut any_alpha = false;
    for &p in &img.px {
        let a = p >> 24;
        let un = |c: u32| -> u8 {
            if a == 0 {
                0
            } else if a == 255 {
                c as u8
            } else {
                ((c * 255 + a / 2) / a).min(255) as u8
            }
        };
        rgb.push(un((p >> 16) & 0xff));
        rgb.push(un((p >> 8) & 0xff));
        rgb.push(un(p & 0xff));
        alpha.push(a as u8);
        any_alpha |= a != 255;
    }
    let smask = if any_alpha {
        let m = pdf.alloc();
        pdf.stream(
            m,
            &format!(
                "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceGray /BitsPerComponent 8{interp}",
                img.width, img.height
            ),
            &alpha,
            true,
        );
        format!(" /SMask {m} 0 R")
    } else {
        String::new()
    };
    pdf.stream(
        id,
        &format!(
            "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8{smask}{interp}",
            img.width, img.height
        ),
        &rgb,
        true,
    );
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_jpeg_header() {
        // SOI, APP0 curto, SOF0 de 3×2 com 3 componentes.
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        j.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 8, 0, 2, 0, 3, 3]);
        j.extend_from_slice(&[0; 9]);
        assert_eq!(jpeg_info(&j), Some((3, 2, 3)));
        assert_eq!(jpeg_info(b"\x89PNG"), None);
    }
}
