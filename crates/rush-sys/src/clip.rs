//! O que há na área de transferência além de texto puro: o HTML e a imagem,
//! nos formatos do Windows. Aqui só a leitura dos bytes, que vêm de outro
//! programa e podem estar errados; quem abre a área é `imp`.

/// O que foi copiado, já em formatos da web.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rich {
    pub text: Option<String>,
    pub html: Option<String>,
    pub image: Option<ClipImage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipImage {
    /// Um PNG, sem os metadados (autor, programa, lugar…).
    Png(Vec<u8>),
    /// Um `DIB` do Windows, como veio (ver [`dib_rgba`]).
    Dib(Vec<u8>),
}

/// "HTML Format": um cabeçalho com posições em bytes e o documento em UTF-8.
/// Fica só o trecho copiado; o endereço de onde ele saiu, não.
pub fn html_fragment(b: &[u8]) -> Option<String> {
    let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    let b = &b[..end];
    let head = String::from_utf8_lossy(&b[..b.len().min(1024)]);
    let at = |name: &str| -> Option<usize> {
        let (_, v) = head.split_once(name)?;
        let v = v.trim_start();
        let n = v.bytes().take_while(u8::is_ascii_digit).count();
        v[..n].parse().ok()
    };
    let (from, to) = (at("StartFragment:")?, at("EndFragment:")?);
    let s = String::from_utf8_lossy(b.get(from..to)?).into_owned();
    (!s.trim().is_empty()).then_some(s)
}

/// O PNG só com o que desenha a imagem. `None`: não é um PNG inteiro.
pub fn plain_png(b: &[u8]) -> Option<Vec<u8>> {
    const SIGN: &[u8] = b"\x89PNG\r\n\x1a\n";
    const KEEP: [&[u8]; 9] = [
        b"IHDR", b"PLTE", b"tRNS", b"IDAT", b"IEND", b"sRGB", b"gAMA", b"cHRM", b"iCCP",
    ];
    let mut rest = b.strip_prefix(SIGN)?;
    let mut out = SIGN.to_vec();
    loop {
        let n = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let kind = rest.get(4..8)?;
        let whole = rest.get(..n.checked_add(12)?)?;
        if out.len() == SIGN.len() && kind != b"IHDR" {
            return None;
        }
        if KEEP.contains(&kind) {
            out.extend_from_slice(whole);
        }
        if kind == b"IEND" {
            return Some(out);
        }
        rest = &rest[whole.len()..];
    }
}

/// Os pixels RGBA de um `DIB` de 24 ou 32 bits (os que os programas de hoje
/// copiam): largura, altura e bytes.
pub fn dib_rgba(b: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?));
    let u32_at = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let head = u32_at(0)? as usize;
    let (w, h) = (u32_at(4)? as i32, u32_at(8)? as i32);
    let (bits, packing) = (u16_at(14)?, u32_at(16)?);
    let colors = u32_at(32)? as usize;
    if !(40..=1024).contains(&head) || w <= 0 || h == 0 || h == i32::MIN {
        return None;
    }
    let (w, rows) = (w as usize, h.unsigned_abs() as usize);
    if w > 16_384 || rows > 16_384 || w * rows > 64_000_000 || colors > 256 {
        return None;
    }
    let mut masks = [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0];
    let mut at = head;
    match (packing, bits) {
        (0, 24 | 32) => {}
        (3 | 6, 32) => {
            // No cabeçalho curto, as máscaras vêm depois dele.
            for (i, m) in masks.iter_mut().enumerate().take(3) {
                *m = u32_at(40 + 4 * i)?;
            }
            if head >= 56 {
                masks[3] = u32_at(52)?;
            } else if head == 40 {
                at += if packing == 6 { 16 } else { 12 };
            }
        }
        _ => return None,
    }
    at += colors * 4;
    let size = bits as usize / 8;
    let stride = (w * size + 3) & !3;
    let px = b.get(at..at.checked_add(stride * rows)?)?;
    let pick = |v: u32, m: u32| {
        if m == 0 {
            return 255;
        }
        let top = m >> m.trailing_zeros();
        ((u64::from((v & m) >> m.trailing_zeros()) * 255) / u64::from(top)) as u8
    };
    let mut out = Vec::with_capacity(w * rows * 4);
    let mut seen_alpha = false;
    for y in 0..rows {
        // De baixo para cima, a não ser com a altura negativa.
        let y = if h > 0 { rows - 1 - y } else { y };
        for p in px[y * stride..][..w * size].chunks_exact(size) {
            let v = u32::from_le_bytes([p[0], p[1], p[2], p.get(3).copied().unwrap_or(0)]);
            let a = pick(v, masks[3]);
            seen_alpha |= a != 0;
            out.extend([pick(v, masks[0]), pick(v, masks[1]), pick(v, masks[2]), a]);
        }
    }
    if !seen_alpha {
        // Há programas que declaram a transparência e a deixam zerada.
        for p in out.chunks_exact_mut(4) {
            p[3] = 255;
        }
    }
    Some((w as u32, rows as u32, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_copied_piece_of_the_html() {
        let body = "<html><body><!--StartFragment--><b>é</b><!--EndFragment--></body></html>";
        let head = "Version:0.9\r\nStartHTML:0000\r\nEndHTML:0000\r\n\
            StartFragment:AAAA\r\nEndFragment:BBBB\r\nSourceURL:https://segredo.test/\r\n";
        let from = head.len() + body.find("<b>").unwrap();
        let to = head.len() + body.find("<!--End").unwrap();
        let all = format!("{head}{body}")
            .replace("AAAA", &format!("{from:04}"))
            .replace("BBBB", &format!("{to:04}"));
        let mut b = all.clone().into_bytes();
        b.extend([0, 7, 7]);
        assert_eq!(html_fragment(&b).as_deref(), Some("<b>é</b>"));
        // Posições fora do bloco, trocadas ou ausentes.
        assert_eq!(html_fragment(b"StartFragment:90\r\nEndFragment:99"), None);
        assert_eq!(
            html_fragment(b"StartFragment:9\r\nEndFragment:2 xxxxx"),
            None
        );
        assert_eq!(html_fragment(b"<b>oi</b>"), None);
        assert_eq!(html_fragment(&[0xff; 40]), None);
    }

    #[test]
    fn a_png_loses_its_notes() {
        let chunk = |k: &[u8], d: &[u8]| {
            let mut v = (d.len() as u32).to_be_bytes().to_vec();
            v.extend_from_slice(k);
            v.extend_from_slice(d);
            v.extend([0; 4]);
            v
        };
        let sign = b"\x89PNG\r\n\x1a\n".to_vec();
        let parts = [
            chunk(b"IHDR", &[1; 13]),
            chunk(b"tEXt", b"Author\0Fulano"),
            chunk(b"eXIf", b"lugar"),
            chunk(b"IDAT", &[2, 3]),
            chunk(b"IEND", &[]),
        ];
        let mut all = sign.clone();
        all.extend(parts.concat());
        let clean = [sign, parts[0].clone(), parts[3].clone(), parts[4].clone()].concat();
        assert_eq!(plain_png(&all), Some(clean));
        assert_eq!(plain_png(&all[..all.len() - 1]), None);
        assert_eq!(plain_png(b"GIF89a"), None);
        let mut long = all.clone();
        long[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(plain_png(&long), None);
    }

    fn dib(w: i32, h: i32, bits: u16, packing: u32, head: u32) -> Vec<u8> {
        let mut b = vec![0u8; head as usize];
        b[0..4].copy_from_slice(&head.to_le_bytes());
        b[4..8].copy_from_slice(&w.to_le_bytes());
        b[8..12].copy_from_slice(&h.to_le_bytes());
        b[12] = 1;
        b[14..16].copy_from_slice(&bits.to_le_bytes());
        b[16..20].copy_from_slice(&packing.to_le_bytes());
        b
    }

    #[test]
    fn reads_the_bitmaps_programs_copy() {
        // 24 bits, de baixo para cima, linhas múltiplas de 4.
        let mut b = dib(1, 2, 24, 0, 40);
        b.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        assert_eq!(dib_rgba(&b), Some((1, 2, vec![6, 5, 4, 255, 3, 2, 1, 255])));
        // 32 bits sem transparência declarada: opaca.
        let mut b = dib(1, -1, 32, 0, 40);
        b.extend([1, 2, 3, 0]);
        assert_eq!(dib_rgba(&b), Some((1, 1, vec![3, 2, 1, 255])));
        // O nosso próprio V5, com transparência.
        let mut v5 = crate::dib_v5(&[0xff10_2030], 1, 1);
        *v5.last_mut().unwrap() = 0x80;
        let (w, h, px) = dib_rgba(&v5).unwrap();
        assert_eq!((w, h, px), (1, 1, vec![0x10, 0x20, 0x30, 0x80]));
        // Máscaras depois do cabeçalho curto.
        let mut b = dib(1, 1, 32, 3, 40);
        for m in [0xffu32, 0xff00, 0xff_0000] {
            b.extend(m.to_le_bytes());
        }
        b.extend([9, 8, 7, 0]);
        assert_eq!(dib_rgba(&b), Some((1, 1, vec![9, 8, 7, 255])));
    }

    #[test]
    fn broken_bitmaps_are_refused() {
        assert_eq!(dib_rgba(&[]), None);
        assert_eq!(dib_rgba(&dib(9, 9, 32, 0, 40)), None);
        assert_eq!(dib_rgba(&dib(i32::MAX, i32::MAX, 32, 0, 40)), None);
        assert_eq!(dib_rgba(&dib(1, i32::MIN, 32, 0, 40)), None);
        assert_eq!(dib_rgba(&dib(1, 1, 4, 1, 40)), None);
        assert_eq!(dib_rgba(&dib(1, 1, 32, 3, 40)), None);
    }
}
