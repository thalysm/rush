//! Modo sem janela, para desenvolvimento do motor:
//!
//! ```text
//! rush --shot <url> <saida.png> [largura] [altura] [--at-ms N] [--js] [--js-ms N]
//! rush --bench-scroll <url> [largura] [altura] [escala]
//! rush --pdf <url> <saida.pdf> [--png prefixo] [--js] [--paper A4] [--landscape]
//!     [--margins default|none|minimum] [--scale 100] [--backgrounds] [--no-headers]
//!     [--pages 1-3]
//! rush --bench-anim <url> [ms] [largura] [altura]
//! ```
//!
//! `--shot` carrega a página com o mesmo motor, fontes e rasterizador da
//! janela e grava a página inteira (até 6000 px de altura) num PNG. Com
//! `--at-ms N`, as animações e transições CSS são amostradas N ms depois do
//! carregamento. Não abre janela.
//!
//! `--bench-scroll` mede a rolagem como a janela faz (rolagem suave, raster
//! com deslocamento e faixas, `fixed` composto por cima) e confere que o
//! resultado é igual a uma pintura completa.
//!
//! `--bench-anim` roda as animações CSS da primeira tela por `ms` (padrão
//! 3000) com o relógio de quadros da janela e mede custo por quadro, quadros
//! por segundo, CPU ocupada, layouts e a diferença para uma pintura nova.

use std::time::Instant;

use rush_core::motion::SCROLL_MS;
use rush_core::{FrameClock, SmoothScroll};
use rush_engine::{Live, Page, ResourceLoader};
use rush_gfx::Rect;
use rush_paint::Canvas;
use rush_text::Fonts;
use std::rc::Rc;

use crate::raster::{self, PageRaster};

const MAX_H: u32 = 6000;

/// Página carregada com fontes e imagens, e o relatório da carga.
struct Loaded {
    page: Page,
    report: String,
}

fn load(url: &str, fonts: &Rc<Fonts>, loader: &dyn ResourceLoader) -> Result<Loaded, String> {
    load_js(url, fonts, loader, None)
}

/// `load`, rodando antes o JS da página (`--js`) numa janela `w`×`h`: as
/// fontes e imagens buscadas são as do documento depois do JS.
fn load_js(
    url: &str,
    fonts: &Rc<Fonts>,
    loader: &dyn ResourceLoader,
    js: Option<(&crate::js::ShotOptions, f32, f32)>,
) -> Result<Loaded, String> {
    let url = rush_core::resolve_input(url);
    let t0 = Instant::now();
    let decoder = rush_image::Decoder;
    let mut page =
        rush_engine::load_document(&url, loader, Some(&decoder)).map_err(|e| e.to_string())?;
    let doc_ms = t0.elapsed().as_millis();
    let js_report = match js {
        Some((o, w, h)) => {
            // O JS guarda a porta de rede (respostas chegam depois).
            let loader: std::sync::Arc<dyn ResourceLoader> =
                std::sync::Arc::new(crate::internal::AppLoader::shared());
            format!(
                "\n{}",
                crate::js::run_for_shot(&mut page, loader, w, h, fonts.clone(), o)
            )
        }
        None => String::new(),
    };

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
    let registered = registered.iter().filter(|f| f.1).count();
    let register_us = t2.elapsed().as_micros();
    page.stats.images = images.len();
    page.images.extend(images);
    let sprites = page.sprite_requests(loader, &Default::default());
    rush_engine::fetch_sprites(&sprites, loader, &mut |f, d| page.add_sprite(&f, d));
    page.stats.fonts = registered;
    page.stats.font_ms = font_time.as_millis() as u32;
    let load_ms = t0.elapsed().as_millis();
    let net = crate::internal::AppLoader::shared().net;
    let cs = net.cache_stats();
    let net_report = format!(
        "\n  rede: cache em memória {:.1} MB ({} respostas) · em disco {:.1} MB ({}) · acertos: {} · revalidados: {} · da rede: {} · cookies: {}",
        cs.mem_bytes as f64 / 1048576.0,
        cs.mem_entries,
        cs.disk_bytes as f64 / 1048576.0,
        cs.disk_entries,
        cs.hits,
        cs.revalidated,
        cs.misses,
        net.cookie_count(),
    );
    let report = format!(
        "{url}\n  título: {}\n  nós: {} · folhas: {} · documento: {doc_ms} ms · subrecursos: {fetch_ms} ms · total: {load_ms} ms\n  \
         fontes: {} de {} pedidas ({} ms) · {:.1} KB baixados → {:.1} KB sfnt · decodificar: {:.1} ms · registrar: {:.1} ms · faces abertas: {}\n  \
         imagens: {}{net_report}",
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
    );
    Ok(Loaded {
        page,
        report: format!("{report}{js_report}"),
    })
}

/// Separa `--nome valor` dos argumentos posicionais.
pub fn split_flag(args: &[String], name: &str) -> (Vec<String>, Option<String>) {
    let mut rest = Vec::new();
    let mut value = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            value = it.next().cloned();
        } else {
            rest.push(a.clone());
        }
    }
    (rest, value)
}

pub fn shot(
    args: &[String],
    shared: &Rc<Fonts>,
    loader: &dyn ResourceLoader,
) -> Result<String, String> {
    let fonts: &Fonts = shared;
    let (args, at_ms) = split_flag(args, "--at-ms");
    let viewport_only = args.iter().any(|a| a == "--viewport");
    let mut args: Vec<String> = args.into_iter().filter(|a| a != "--viewport").collect();
    let js = crate::js::ShotOptions::take(&mut args);
    let at_ms: Option<f64> = match at_ms {
        Some(v) => Some(v.parse().map_err(|_| format!("--at-ms inválido: {v}"))?),
        None => None,
    };
    let url = args
        .first()
        .ok_or("uso: rush --shot <url> <saida.png> [largura] [altura] [--at-ms N]")?;
    let out = args.get(1).ok_or("falta o arquivo de saída")?;
    let w: u32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1280);
    let vh: u32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(800);

    let js_opts = js.on.then_some((&js, w as f32, vh as f32));
    let Loaded { page, report } = load_js(url, shared, loader, js_opts)?;
    fonts.set_scope(Some(crate::webfonts::owner(0, 0)));
    let t1 = Instant::now();
    let (tree, anim) = match at_ms {
        None => (page.layout(w as f32, vh as f32, fonts), String::new()),
        Some(ms) => {
            // Linha do tempo começando no carregamento; a página inteira
            // conta como visível.
            let mut live = Live::new(&page, w as f32, vh as f32, fonts, 0.0);
            let view = Rect::new(0.0, 0.0, w as f32, MAX_H as f32);
            live.frame(&page, ms, view, fonts);
            let st = live.stats;
            let anim = format!(
                "\n  animação em {ms} ms: {} camadas · {} cores · {} layouts · próximo quadro: {}",
                st.layers,
                st.colors,
                st.layouts,
                live.next_frame(ms, view)
                    .map_or("nenhum".to_string(), |t| format!("{t:.0} ms"))
            );
            (std::mem::take(&mut live.tree), anim)
        }
    };
    let layout_ms = t1.elapsed().as_millis();

    let h = if viewport_only {
        vh
    } else {
        (tree.height.ceil() as u32).clamp(vh, MAX_H)
    };
    let mut px = vec![0u32; (w * h) as usize];
    {
        let mut c = Canvas::new(&mut px, w, h);
        c.clear(tree.background);
        c.draw_list(&tree.items, 0.0, 0.0, 1.0, fonts);
        c.draw_list(&tree.fixed, 0.0, 0.0, 1.0, fonts);
    }
    std::fs::write(out, encode_png(&px, w, h)).map_err(|e| format!("{out}: {e}"))?;
    Ok(format!(
        "{report} · layout: {layout_ms} ms · itens: {} · altura: {:.0}px → {out}{anim}",
        tree.items.len(),
        tree.height
    ))
}

/// `--pdf`: carrega a página (com JS se `--js`), pagina para impressão e
/// grava o PDF; com `--png prefixo`, grava também cada página rasterizada
/// (`prefixo-1.png`...) a 96 dpi, para conferir a paginação a olho.
pub fn pdf(
    args: &[String],
    shared: &Rc<Fonts>,
    loader: &dyn ResourceLoader,
) -> Result<String, String> {
    let fonts: &Fonts = shared;
    let (args, png) = split_flag(args, "--png");
    let (args, paper) = split_flag(&args, "--paper");
    let (args, margins) = split_flag(&args, "--margins");
    let (args, scale) = split_flag(&args, "--scale");
    let (args, pages) = split_flag(&args, "--pages");
    let (args, printer) = split_flag(&args, "--printer");
    let flag = |n: &str| args.iter().any(|a| a == n);
    let (landscape, backgrounds, no_headers) = (
        flag("--landscape"),
        flag("--backgrounds"),
        flag("--no-headers"),
    );
    let mut args: Vec<String> = args
        .iter()
        .filter(|a| !matches!(a.as_str(), "--landscape" | "--backgrounds" | "--no-headers"))
        .cloned()
        .collect();
    let js = crate::js::ShotOptions::take(&mut args);
    let url = args
        .first()
        .ok_or("uso: rush --pdf <url> <saida.pdf> [--png prefixo]")?;
    let out = args.get(1).ok_or("falta o arquivo de saída")?;
    let js_opts = js.on.then_some((&js, 1280.0, 800.0));
    let Loaded { page, report } = load_js(url, shared, loader, js_opts)?;
    fonts.set_scope(Some(crate::webfonts::owner(0, 0)));

    let mut choice = crate::json::Json::obj()
        .with("landscape", landscape)
        .with("backgrounds", backgrounds)
        .with("headers", !no_headers);
    if let Some(p) = paper {
        choice.put("paper", p);
    }
    if let Some(m) = margins {
        choice.put("margins", m);
    }
    if let Some(s) = scale.and_then(|s| s.parse::<f64>().ok()) {
        choice.put("scale", s);
    }
    let now = crate::json::now_secs();
    let o = crate::printing::options_from(&choice, &page.title, &page.url, now);
    let t0 = Instant::now();
    let doc = page.print(fonts, &o, loader);
    let paginate_ms = t0.elapsed().as_millis();
    let which = rush_engine::print::parse_ranges(pages.as_deref().unwrap_or(""), doc.pages.len());
    let t1 = Instant::now();
    let jpeg = page.jpeg_source(loader);
    let bytes = rush_engine::print::write_pdf(&doc, &which, fonts, fonts, &jpeg, Some(now as i64));
    let write_ms = t1.elapsed().as_millis();
    std::fs::write(out, &bytes).map_err(|e| format!("{out}: {e}"))?;
    let check = match rush_pdf::verify::verify(&bytes) {
        Ok(r) => format!(
            "estrutura ok · {} páginas · {} fontes · {} links · sumário: {} · {} caracteres de texto",
            r.pages.len(),
            r.fonts,
            r.links,
            r.outline,
            r.text.iter().map(|t| t.chars().count()).sum::<usize>()
        ),
        Err(e) => format!("PDF INVÁLIDO: {e}"),
    };
    // `--printer <nome>`: as mesmas páginas pela impressora do sistema
    // (GDI), rasterizadas na resolução dela; o arquivo de saída vai para o
    // driver (impressoras virtuais como "Microsoft Print to PDF" gravam nele).
    let mut printed = String::new();
    if let Some(name) = printer {
        let dest = format!("{out}.impressora.pdf");
        let t2 = Instant::now();
        let mut job = rush_sys::print::PrintJob::start(
            &name,
            &page.title,
            doc.page_mm,
            1,
            Some(std::path::Path::new(&dest)),
        )?;
        let dpi = job.dpi().min(300);
        for &i in &which {
            let (w, h, px) =
                rush_engine::print::rasterize_page(&doc.pages[i], dpi as f32 / 96.0, fonts);
            job.page(w, h, &px)?;
        }
        job.finish()?;
        printed = format!(
            "\n  impressora \"{name}\": {} páginas a {dpi} dpi em {} ms → {dest}",
            which.len(),
            t2.elapsed().as_millis()
        );
    }
    let mut pngs = Vec::new();
    if let Some(prefix) = png {
        for (k, &i) in which.iter().enumerate() {
            let (w, h, px) = rush_engine::print::rasterize_page(&doc.pages[i], 1.0, fonts);
            let path = format!("{prefix}-{}.png", k + 1);
            std::fs::write(&path, encode_png(&px, w, h)).map_err(|e| format!("{path}: {e}"))?;
            pngs.push(path);
        }
    }
    Ok(format!(
        "{report}\n  impressão: {} páginas de {:.0}×{:.0} mm · paginar: {paginate_ms} ms · PDF: {write_ms} ms · {:.1} KB → {out}\n  {check}{printed}{}",
        doc.pages.len(),
        doc.page_mm.0,
        doc.page_mm.1,
        bytes.len() as f64 / 1024.0,
        if pngs.is_empty() {
            String::new()
        } else {
            format!("\n  PNGs: {}", pngs.join(", "))
        }
    ))
}

/// Estatísticas de uma série de tempos (ms): média, p50, p95, máximo.
pub fn summary(v: &[f64]) -> String {
    if v.is_empty() {
        return "sem quadros".into();
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let at = |q: f64| s[((s.len() - 1) as f64 * q).round() as usize];
    format!(
        "{} quadros · média {:.2} ms · p50 {:.2} · p95 {:.2} · máx {:.2}",
        s.len(),
        s.iter().sum::<f64>() / s.len() as f64,
        at(0.5),
        at(0.95),
        s[s.len() - 1]
    )
}

/// Compõe o cartão como a janela: copia o raster na região mudada e pinta
/// os `fixed` por cima.
fn compose(
    frame: &mut [u32],
    raster: &PageRaster,
    r: Rect,
    tree: &rush_engine::LayoutTree,
    s: f32,
    fonts: &Fonts,
) {
    let (w, h) = raster.size();
    raster::blit(raster.pixels(), w, r, frame, w, h, 0, 0);
    let mut c = Canvas::new(frame, w, h);
    c.set_clip(r);
    c.draw_list(&tree.fixed, 0.0, 0.0, s, fonts);
}

pub fn bench_scroll(
    args: &[String],
    shared: &Rc<Fonts>,
    loader: &dyn ResourceLoader,
) -> Result<String, String> {
    let fonts: &Fonts = shared;
    let url = args
        .first()
        .ok_or("uso: rush --bench-scroll <url> [largura] [altura] [escala]")?;
    let w: f32 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(1280.0);
    let vh: f32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(900.0);
    let s: f32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(1.0);

    let Loaded { page, report } = load(url, shared, loader)?;
    fonts.set_scope(Some(crate::webfonts::owner(0, 0)));
    let t = Instant::now();
    let mut live = Live::new(&page, w, vh, fonts, 0.0);
    let live_ms = t.elapsed().as_secs_f64() * 1000.0;
    let (cw, ch) = ((w * s).round() as u32, (vh * s).round() as u32);
    let whole = Rect::new(0.0, 0.0, cw as f32, ch as f32);
    let mut raster = PageRaster::new();
    let mut frame = vec![0u32; (cw * ch) as usize];
    let mut generation = 1u64;

    // Pintura completa, para comparar.
    let mut full = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        raster.invalidate();
        raster.update(&live.tree, generation, (cw, ch), s, (0, 0), &[], fonts);
        compose(&mut frame, &raster, whole, &live.tree, s, fonts);
        full.push(t.elapsed().as_secs_f64() * 1000.0);
    }

    // Rolagem: um "dente" de roda (100 px) a cada 3 quadros até o fim da
    // página, quadros a 60 Hz, como a janela.
    let max = (live.tree.height - vh).max(0.0);
    let dt = 1000.0 / 60.0;
    let mut sc = SmoothScroll::new();
    let mut now = 0.0;
    let mut times = Vec::new();
    let mut painted = 0u64;
    let mut fulls = 0;
    let mut layouts = 0;
    let mut i = 0u32;
    while i < 20_000 {
        if i % 3 == 0 && sc.target() < max {
            sc.scroll_by(100.0, max, now, SCROLL_MS);
        }
        if !sc.animating() && sc.pos() >= max {
            break;
        }
        let t = Instant::now();
        let y = sc.tick(now);
        let view = Rect::new(0.0, y, w, vh);
        let up = live.frame(&page, now, view, fonts);
        if up.full {
            generation += 1;
            layouts += 1;
        }
        let (work, changed) = raster.update(
            &live.tree,
            generation,
            (cw, ch),
            s,
            (0, (y * s).round() as i32),
            &up.page,
            fonts,
        );
        let mut region = changed.into_iter().reduce(|a, b| a.union(&b));
        for f in &up.fixed {
            let r = raster::snap(Rect::new(f.x * s, f.y * s, f.w * s, f.h * s).outset(2.0));
            region = Some(region.map_or(r, |x| x.union(&r)));
        }
        if let Some(r) = region {
            compose(
                &mut frame,
                &raster,
                r.intersect(&whole),
                &live.tree,
                s,
                fonts,
            );
        }
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        painted += work.painted;
        fulls += work.full as u32;
        now += dt;
        i += 1;
    }
    let frames = times.len().max(1) as u64;
    let end_y = sc.pos();

    // O raster incremental tem que ser igual a uma pintura do zero.
    let mut fresh = PageRaster::new();
    fresh.update(
        &live.tree,
        generation,
        (cw, ch),
        s,
        (0, (end_y * s).round() as i32),
        &[],
        fonts,
    );
    let diff = raster
        .pixels()
        .iter()
        .zip(fresh.pixels())
        .filter(|(a, b)| a != b)
        .count();

    // Animações paradas no topo: 2 s de quadros pedidos pela página.
    sc.jump(0.0);
    raster.update(&live.tree, generation, (cw, ch), s, (0, 0), &[], fonts);
    let view = Rect::new(0.0, 0.0, w, vh);
    let mut anim = Vec::new();
    let mut anim_px = 0u64;
    let start = now;
    let mut clock = FrameClock::new(60.0);
    while now < start + 2000.0 {
        let Some(at) = clock.next(now, live.next_frame(now, view), true) else {
            break;
        };
        now = at.max(now);
        let t = Instant::now();
        let up = live.frame(&page, now, view, fonts);
        if up.full {
            generation += 1;
        }
        let (work, changed) =
            raster.update(&live.tree, generation, (cw, ch), s, (0, 0), &up.page, fonts);
        let mut region = changed.into_iter().reduce(|a, b| a.union(&b));
        for f in &up.fixed {
            let r = raster::snap(Rect::new(f.x * s, f.y * s, f.w * s, f.h * s).outset(2.0));
            region = Some(region.map_or(r, |x| x.union(&r)));
        }
        if let Some(r) = region {
            compose(
                &mut frame,
                &raster,
                r.intersect(&whole),
                &live.tree,
                s,
                fonts,
            );
        }
        anim.push(t.elapsed().as_secs_f64() * 1000.0);
        anim_px += work.painted;
        clock.frame(now);
        clock.cost(anim[anim.len() - 1]);
        now += 0.01;
    }
    let idle = match live.next_frame(now, view) {
        None => "nenhum (ocioso)".to_string(),
        Some(t) => format!("em {:.0} ms", t - now),
    };
    let st = live.stats;
    Ok(format!(
        "{report}\n  viewport {w}×{vh} × {s} · altura {:.0}px · estilo+layout inicial {live_ms:.1} ms · camadas animadas {} · cores {}\n  \
         pintura completa: {}\n  \
         rolagem até {end_y:.0}px: {} · {:.0} px pintados/quadro ({:.1}% do cartão) · {fulls} completas · {layouts} layouts\n  \
         raster incremental × pintura do zero: {diff} pixels diferentes\n  \
         animações no topo (2 s): {} · {:.0} px pintados/quadro · CPU {:.0}%\n  \
         próximo quadro pedido: {idle}",
        live.tree.height,
        st.layers,
        st.colors,
        summary(&full),
        summary(&times),
        painted as f64 / frames as f64,
        painted as f64 / frames as f64 / (cw as f64 * ch as f64) * 100.0,
        summary(&anim),
        anim_px as f64 / anim.len().max(1) as f64,
        anim.iter().sum::<f64>() / 20.0,
    ))
}

// ------------------------------------------------------------ PNG mínimo
// Deflate "stored" (sem compressão): simples e suficiente para depuração.

pub fn encode_png(px: &[u32], w: u32, h: u32) -> Vec<u8> {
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

pub fn bench_anim(
    args: &[String],
    shared: &Rc<Fonts>,
    loader: &dyn ResourceLoader,
) -> Result<String, String> {
    let fonts: &Fonts = shared;
    let url = args
        .first()
        .ok_or("uso: rush --bench-anim <url> [ms] [largura] [altura]")?;
    let ms: f64 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(3000.0);
    let w: f32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1280.0);
    let vh: f32 = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(900.0);

    let Loaded { page, report } = load(url, shared, loader)?;
    fonts.set_scope(Some(crate::webfonts::owner(0, 0)));
    let mut live = Live::new(&page, w, vh, fonts, 0.0);
    let (cw, ch) = (w as u32, vh as u32);
    let whole = Rect::new(0.0, 0.0, cw as f32, ch as f32);
    let view = Rect::new(0.0, 0.0, w, vh);
    let mut raster = PageRaster::new();
    let mut frame = vec![0u32; (cw * ch) as usize];
    let mut generation = 1u64;
    raster.update(&live.tree, generation, (cw, ch), 1.0, (0, 0), &[], fonts);
    let mut clock = FrameClock::new(60.0);
    let (mut now, mut times, mut px, mut layouts) = (0.0, Vec::new(), 0u64, 0);
    while now < ms {
        let Some(at) = clock.next(now, live.next_frame(now, view), true) else {
            break;
        };
        now = at.max(now);
        if now >= ms {
            break;
        }
        let t = Instant::now();
        let up = live.frame(&page, now, view, fonts);
        if up.full {
            generation += 1;
            layouts += 1;
        }
        let (work, changed) = raster.update(
            &live.tree,
            generation,
            (cw, ch),
            1.0,
            (0, 0),
            &up.page,
            fonts,
        );
        let mut region = changed.into_iter().reduce(|a, b| a.union(&b));
        for f in &up.fixed {
            let r = raster::snap(f.outset(2.0));
            region = Some(region.map_or(r, |x| x.union(&r)));
        }
        if let Some(r) = region {
            compose(
                &mut frame,
                &raster,
                r.intersect(&whole),
                &live.tree,
                1.0,
                fonts,
            );
        }
        let dt = t.elapsed().as_secs_f64() * 1000.0;
        times.push(dt);
        px += work.painted;
        clock.frame(now);
        clock.cost(dt);
        now += 0.01;
    }
    let busy: f64 = times.iter().sum();
    // O raster incremental tem de bater com uma pintura do zero.
    let diff = {
        let mut r = PageRaster::new();
        r.update(&live.tree, generation, (cw, ch), 1.0, (0, 0), &[], fonts);
        r.pixels()
            .iter()
            .zip(raster.pixels())
            .filter(|(a, b)| a != b)
            .count()
    };
    Ok(format!(
        "{report}
  animação {ms:.0} ms: {} · {:.0} px/quadro · {:.1} quadros/s · CPU {:.1}% · layouts {layouts} · pixels diferentes {diff}",
        summary(&times),
        px as f64 / times.len().max(1) as f64,
        times.len() as f64 / (ms / 1000.0),
        busy / ms * 100.0,
    ))
}

#[derive(Clone, Debug, PartialEq)]
pub struct RegionDiff {
    pub col: usize,
    pub row: usize,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub rmse: f64,
    pub diff_pct: f64,
    pub max_delta: u8,
}

/// Compara dois bitmaps (RGB/ARGB pré-multiplicado em `u32`, `(px, w, h)`) região
/// por região numa grade `cols × rows`. Retorna `(match_pct_total, rmse_total, regiões)`.
pub fn compare_regions(
    a: (&[u32], u32, u32),
    b: (&[u32], u32, u32),
    cols: usize,
    rows: usize,
) -> (f64, f64, Vec<RegionDiff>) {
    let (a_px, a_w, a_h) = a;
    let (b_px, b_w, b_h) = b;
    let w = a_w.min(b_w);
    let h = a_h.min(b_h);
    let cols = cols.max(1);
    let rows = rows.max(1);
    if w == 0 || h == 0 {
        return (0.0, 255.0, Vec::new());
    }
    let mut regions = Vec::with_capacity(cols * rows);
    let mut total_sq = 0u64;
    let mut total_diff = 0u64;
    let total_px = w as u64 * h as u64;

    for row in 0..rows {
        let y0 = (row as u32 * h) / rows as u32;
        let y1 = ((row as u32 + 1) * h) / rows as u32;
        for col in 0..cols {
            let x0 = (col as u32 * w) / cols as u32;
            let x1 = ((col as u32 + 1) * w) / cols as u32;
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let mut sq = 0u64;
            let mut diff_cnt = 0u64;
            let mut max_d = 0u8;
            let cnt = (x1 - x0) as u64 * (y1 - y0) as u64;
            for py in y0..y1 {
                let ra = py as usize * a_w as usize;
                let rb = py as usize * b_w as usize;
                for px in x0..x1 {
                    let pa = a_px[ra + px as usize];
                    let pb = b_px[rb + px as usize];
                    let dr = (((pa >> 16) & 0xff) as i32 - ((pb >> 16) & 0xff) as i32).abs();
                    let dg = (((pa >> 8) & 0xff) as i32 - ((pb >> 8) & 0xff) as i32).abs();
                    let db = ((pa & 0xff) as i32 - (pb & 0xff) as i32).abs();
                    let d = dr.max(dg).max(db) as u8;
                    if d > 8 {
                        diff_cnt += 1;
                    }
                    max_d = max_d.max(d);
                    sq += (dr * dr + dg * dg + db * db) as u64;
                }
            }
            total_sq += sq;
            total_diff += diff_cnt;
            let rmse = (sq as f64 / (cnt * 3) as f64).sqrt();
            let diff_pct = diff_cnt as f64 * 100.0 / cnt as f64;
            regions.push(RegionDiff {
                col,
                row,
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
                rmse,
                diff_pct,
                max_delta: max_d,
            });
        }
    }
    let rmse_all = (total_sq as f64 / (total_px * 3) as f64).sqrt();
    let match_pct = 100.0 - (total_diff as f64 * 100.0 / total_px as f64);
    (match_pct, rmse_all, regions)
}

pub fn compare(args: &[String]) -> Result<String, String> {
    let a_path = args
        .first()
        .ok_or("uso: rush --compare <rush.png> <chrome.png> [cols] [rows]")?;
    let b_path = args
        .get(1)
        .ok_or("uso: rush --compare <rush.png> <chrome.png> [cols] [rows]")?;
    let cols: usize = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(4);
    let rows: usize = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(4);

    let dec = rush_image::Decoder;
    use rush_engine::ImageDecoder as _;
    let a_bytes = std::fs::read(a_path).map_err(|e| format!("{a_path}: {e}"))?;
    let b_bytes = std::fs::read(b_path).map_err(|e| format!("{b_path}: {e}"))?;
    let a = dec
        .decode(&a_bytes)
        .ok_or_else(|| format!("{a_path}: imagem inválida"))?;
    let b = dec
        .decode(&b_bytes)
        .ok_or_else(|| format!("{b_path}: imagem inválida"))?;

    let (match_pct, rmse, regions) = compare_regions(
        (&a.px, a.width, a.height),
        (&b.px, b.width, b.height),
        cols,
        rows,
    );
    let mut out = format!(
        "comparação {a_path} ({}x{}) vs {b_path} ({}x{}) · grade {cols}x{rows}\n  semelhança: {match_pct:.2}% · RMSE: {rmse:.2}\n",
        a.width, a.height, b.width, b.height
    );
    for r in &regions {
        out.push_str(&format!(
            "  [{},{}] ({}..{}, {}..{}): diff {:5.2}% · rmse {:5.2} · maxΔ {}\n",
            r.row,
            r.col,
            r.x,
            r.x + r.w,
            r.y,
            r.y + r.h,
            r.diff_pct,
            r.rmse,
            r.max_delta
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_regions_identifies_changed_quadrant() {
        let mut a = vec![0xffff_ffffu32; 8 * 8];
        let mut b = a.clone();
        // Altera apenas o quadrante inferior direito (x=4..8, y=4..8).
        for y in 4..8 {
            for x in 4..8 {
                b[y * 8 + x] = 0xff00_0000;
            }
        }
        let (match_pct, _rmse, regions) = compare_regions((&a, 8, 8), (&b, 8, 8), 2, 2);
        assert!((match_pct - 75.0).abs() < 0.01, "{match_pct}");
        assert_eq!(regions[0].diff_pct, 0.0);
        assert_eq!(regions[1].diff_pct, 0.0);
        assert_eq!(regions[2].diff_pct, 0.0);
        assert_eq!(regions[3].diff_pct, 100.0);
        assert_eq!(regions[3].max_delta, 255);
        let _ = &mut a;
    }
}
