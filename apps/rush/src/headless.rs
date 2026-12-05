//! Modo sem janela, para desenvolvimento do motor:
//!
//! ```text
//! rush --shot <url> <saida.png> [largura] [altura]
//! ```
//!
//! Carrega a página com o mesmo motor, fontes e rasterizador da janela e
//! grava a página inteira (até 6000 px de altura) num PNG. Não abre janela.

use std::time::Instant;

use rush_engine::ResourceLoader;
use rush_paint::Canvas;
use rush_text::Fonts;

const MAX_H: u32 = 6000;

pub fn shot(args: &[String], fonts: &Fonts, loader: &dyn ResourceLoader) -> Result<String, String> {
    let url = args
        .first()
        .ok_or("uso: rush --shot <url> <saida.png> [largura] [altura]")?;
    let out = args.get(1).ok_or("falta o arquivo de saída")?;
    let w: u32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1280);
    let vh: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(800);
    let url = rush_core::resolve_input(url);

    let t0 = Instant::now();
    let decoder = rush_image::Decoder;
    let mut page =
        rush_engine::load_document(&url, loader, Some(&decoder)).map_err(|e| e.to_string())?;
    let doc_ms = t0.elapsed().as_millis();

    // Fontes e imagens em paralelo; as fontes entram no registro antes do
    // layout (aqui não há prazo: a captura espera todas).
    let (img_reqs, font_reqs) = page.subresource_requests(loader);
    let font_reqs = if crate::webfonts::disabled() {
        Vec::new()
    } else {
        font_reqs
    };
    let t1 = Instant::now();
    let (web, images) = std::thread::scope(|s| {
        let fonts = s.spawn(|| {
            let t = Instant::now();
            (rush_engine::fetch_fonts(&font_reqs, loader), t.elapsed())
        });
        let images = rush_engine::fetch_images(&img_reqs, loader, Some(&decoder));
        (fonts.join().unwrap_or_default(), images)
    });
    let fetch_ms = t1.elapsed().as_millis();
    let (web, font_time) = web;
    let font_bytes: usize = web.iter().map(|f| f.transfer).sum();
    let sfnt_bytes: usize = web
        .iter()
        .map(|f| match &f.data {
            rush_engine::FontData::Sfnt(b) => b.len(),
            rush_engine::FontData::Local(_) => 0,
        })
        .sum();
    let decode_us: u32 = web.iter().map(|f| f.decode_us).sum();
    let t2 = Instant::now();
    let registered = crate::webfonts::register(fonts, crate::webfonts::owner(0, 0), web);
    let register_us = t2.elapsed().as_micros();
    page.stats.images = images.len();
    page.images.extend(images);
    page.stats.fonts = registered;
    page.stats.font_ms = font_time.as_millis() as u32;
    let load_ms = t0.elapsed().as_millis();
    let t1 = Instant::now();
    let tree = page.layout(w as f32, vh as f32, fonts);
    let layout_ms = t1.elapsed().as_millis();
    for _ in 0..3 { let t = Instant::now(); let _ = page.layout(w as f32, vh as f32, fonts); eprintln!("TMP layout {} ms", t.elapsed().as_millis()); }

    let h = (tree.height.ceil() as u32).clamp(vh, MAX_H);
    let mut px = vec![0u32; (w * h) as usize];
    {
        let mut c = Canvas::new(&mut px, w, h);
        c.clear(tree.background);
        c.draw_list(&tree.items, 0.0, 0.0, 1.0, fonts);
        c.draw_list(&tree.fixed, 0.0, 0.0, 1.0, fonts);
    }
    std::fs::write(out, encode_png(&px, w, h)).map_err(|e| format!("{out}: {e}"))?;
    Ok(format!(
        "{url}\n  título: {}\n  nós: {} · folhas: {} · documento: {doc_ms} ms · subrecursos: {fetch_ms} ms · total: {load_ms} ms · layout: {layout_ms} ms\n  \
         fontes: {} de {} pedidas ({} ms) · {:.1} KB baixados → {:.1} KB sfnt · decodificar: {:.1} ms · registrar: {:.1} ms · faces abertas: {}\n  \
         imagens: {} · itens: {} · altura: {:.0}px → {out}",
        page.title,
        page.stats.nodes,
        page.sheets.len(),
        page.stats.fonts,
        font_reqs.len(),
        page.stats.font_ms,
        font_bytes as f64 / 1024.0,
        sfnt_bytes as f64 / 1024.0,
        decode_us as f64 / 1000.0,
        register_us as f64 / 1000.0,
        fonts.loaded_faces(),
        page.stats.images,
        tree.items.len(),
        tree.height
    ))
}

// ------------------------------------------------------------ PNG mínimo
// Deflate "stored" (sem compressão): simples e suficiente para depuração.

fn encode_png(px: &[u32], w: u32, h: u32) -> Vec<u8> {
    let mut raw = Vec::with_capacity((w * 3 + 1) as usize * h as usize);
    for row in px.chunks(w as usize) {
        raw.push(0); // filtro: nenhum
        for &p in row {
            raw.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(chunk) = chunks.next() {
        z.push(u8::from(chunks.peek().is_none()));
        let len = chunk.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8 bits, RGB
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &z);
    chunk(&mut png, b"IEND", &[]);
    png
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}
