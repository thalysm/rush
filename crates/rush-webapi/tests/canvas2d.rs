use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{DisplayItem, FontSpec, LineMetrics, TextMeasurer};
use rush_webapi::{Options, WebRuntime};

struct Stub;
impl ResourceLoader for Stub {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("stub: {url}"))
    }
    fn resolve(&self, _base: &str, rel: &str) -> Option<String> {
        Some(rel.to_string())
    }
}

struct DummyMeasurer;
impl TextMeasurer for DummyMeasurer {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        text.chars().count() as f32 * font.size * 0.5
    }
    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: font.size * 0.8,
            descent: font.size * 0.2,
            line_gap: 0.0,
        }
    }
}

#[test]
fn canvas_2d_draws_pixels_exports_png_and_renders_in_layout() {
    let loader = Arc::new(Stub);
    let mut page = Page::from_html(
        "https://ex.test/",
        "<!doctype html><body style='margin:0'><canvas id=c width=20 height=10></canvas></body>",
        loader.as_ref(),
    );
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    web.eval(
        &mut page,
        r#"
        const c = document.getElementById('c');
        const ctx = c.getContext('2d');
        ctx.fillStyle = '#ff0000';
        ctx.fillRect(0, 0, 10, 10);
        const p = new Path2D();
        p.rect(10, 0, 10, 10);
        const g = ctx.createLinearGradient(10, 0, 20, 0);
        g.addColorStop(0, '#00ff00');
        g.addColorStop(1, '#0000ff');
        ctx.fillStyle = g;
        ctx.fill(p);
        const px = ctx.getImageData(2, 2, 1, 1).data;
        window.px = Array.from(px).join(',');
        window.url = c.toDataURL();
        c.toBlob(b => { window.blobSize = b ? b.size : 0; });
        "#,
    )
    .unwrap();
    web.run_timers(&mut page);
    web.run_tasks(&mut page, Duration::from_millis(200));

    assert_eq!(web.eval(&mut page, "window.px").unwrap(), "255,0,0,255");
    let url = web.eval(&mut page, "window.url").unwrap();
    assert!(url.starts_with("data:image/png;base64,"), "{url}");
    let bsize: usize = web
        .eval(&mut page, "String(window.blobSize)")
        .unwrap()
        .parse()
        .unwrap();
    assert!(bsize > 20, "blobSize={bsize}");

    // Verifica que o canvas sincronizado para page.images é desenhado no layout.
    let tree = web.layout(&mut page, 200.0, 200.0, &DummyMeasurer);
    let has_canvas_img = tree.items.iter().any(|it| match it {
        DisplayItem::Image { image, .. } => {
            image.width == 20 && image.height == 10 && image.px[2 * 20 + 2] == 0xffff_0000
        }
        _ => false,
    });
    assert!(has_canvas_img, "esperava imagem de canvas na display list");
}

/// Um canvas por quadro, largado a seguir: a memória não cresce com eles.
#[test]
fn dropped_canvases_give_their_pixels_back() {
    let html = "<!doctype html><body><canvas id=c width=8 height=8></canvas></body>";
    let loader = Arc::new(Stub);
    let mut page = Page::from_html("https://exemplo.test/", html, loader.as_ref());
    let mut web = WebRuntime::new(&mut page, loader, Options::default());
    let copies = |p: &Page| {
        p.images
            .keys()
            .filter(|k| k.starts_with("__canvas:"))
            .count()
    };
    web.run_tasks(&mut page, Duration::from_millis(100));
    // 100 de 4 MB: sem coleta, 400 MB.
    for i in 0..100 {
        let src = match i % 2 {
            0 => "var c = document.createElement('canvas'); c.width = c.height = 1000; c.getContext('2d').fillRect(0, 0, 9, 9); c = null",
            _ => "var o = new OffscreenCanvas(1000, 1000); o.getContext('2d').fillRect(0, 0, 9, 9); o = null",
        };
        web.eval(&mut page, src).unwrap();
        web.run_tasks(&mut page, Duration::from_millis(100));
        assert_eq!(copies(&page), 0, "fora da árvore, sem cópia para pintar");
        std::thread::sleep(Duration::from_millis(5));
    }
    let left = web.memory(&page).canvas;
    assert!(left < 200 << 20, "{left}");
    // O que a página ainda usa fica, dentro e fora da árvore.
    web.eval(
        &mut page,
        "var keep = document.createElement('canvas'); keep.getContext('2d').fillRect(1, 1, 1, 1)",
    )
    .unwrap();
    web.collect_garbage(&mut page);
    assert!(web.memory(&page).canvas < 1 << 20);
    let px = "keep.getContext('2d').getImageData(1, 1, 1, 1).data[3]";
    assert_eq!(web.eval(&mut page, px).unwrap(), "255");
    // Posto na página, aparece mesmo sem desenhar de novo; tirado, solta a cópia.
    web.eval(&mut page, "document.body.appendChild(keep)")
        .unwrap();
    assert_eq!(copies(&page), 1);
    web.eval(&mut page, "keep.remove()").unwrap();
    assert_eq!(copies(&page), 0);
}
