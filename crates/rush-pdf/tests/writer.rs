//! Escritor de PDF de ponta a ponta: gera um documento com texto (fontes
//! reais do sistema e da web), formas, degradês, imagem, camadas e link, e
//! confere com o verificador estrutural.

use std::sync::Arc;

use rush_gfx::{
    family, Affine, Color, DisplayItem, FontSpec, Gradient, GradientKind, Image, Layer, Radii,
    Rect, Shadow,
};
use rush_pdf::{verify::verify, Band, Document, Env, Link, OutlineItem, Page};
use rush_text::{FaceDescriptor, Fonts};

const GEIST: &[u8] = include_bytes!("../../rush-font/tests/data/geist-latin.woff2");

fn fonts() -> Fonts {
    let f = Fonts::system().expect("fonte do sistema");
    let mut d = FaceDescriptor::new(family::id("Geist"));
    d.weight = (100, 900);
    let sfnt = rush_font::decode(GEIST).unwrap();
    assert!(f.register_web_font(1, &d, sfnt));
    f
}

fn text(x: f32, y: f32, s: &str, size: f32, fam: &str, weight: u16) -> DisplayItem {
    let mut f = FontSpec::new(size);
    f.families[0] = family::id(fam);
    f.weight = weight;
    f.bold = weight >= 600;
    DisplayItem::Text {
        x,
        baseline: y,
        text: s.into(),
        font: f,
        color: Color::rgb(20, 20, 30),
    }
}

fn sample() -> Vec<DisplayItem> {
    let img = Arc::new(Image {
        width: 4,
        height: 4,
        px: (0..16)
            .map(|i| if i % 2 == 0 { 0xffff0000 } else { 0x80008000 })
            .collect(),
    });
    let grad = Arc::new(Gradient {
        kind: GradientKind::Linear { angle: 90.0 },
        stops: vec![
            (Color::rgb(255, 0, 0), 0.0),
            (Color::rgba(0, 0, 255, 0), 1.0),
        ],
        repeating: false,
    });
    let radial = Arc::new(Gradient {
        kind: GradientKind::Radial {
            cx: 50.0,
            cy: 50.0,
            rx: 50.0,
            ry: 50.0,
        },
        stops: vec![(Color::WHITE, 0.0), (Color::BLACK, 1.0)],
        repeating: false,
    });
    let mut layer = Layer::new(Rect::new(40.0, 400.0, 300.0, 100.0));
    layer.opacity = 0.5;
    layer.transform = Some(Affine::rotate(5.0));
    let mut blur = Layer::new(Rect::new(400.0, 400.0, 100.0, 100.0));
    blur.filters.push(rush_gfx::Filter::Blur(4.0));
    vec![
        DisplayItem::Rect {
            rect: Rect::new(0.0, 0.0, 794.0, 60.0),
            color: Color::rgb(230, 240, 255),
        },
        text(40.0, 40.0, "Olá, mundo do PDF", 24.0, "Geist", 700),
        text(
            40.0,
            90.0,
            "Texto pesquisável em Segoe UI: ação, coração",
            14.0,
            "Segoe UI",
            400,
        ),
        DisplayItem::RoundRect {
            rect: Rect::new(40.0, 120.0, 200.0, 80.0),
            radii: Radii::uniform(16.0),
            color: Color::rgba(0, 120, 255, 200),
        },
        DisplayItem::Border {
            lines: [rush_gfx::Line::Solid; 4],
            rect: Rect::new(260.0, 120.0, 200.0, 80.0),
            widths: [2.0, 4.0, 6.0, 8.0],
            colors: [
                Color::BLACK,
                Color::rgb(255, 0, 0),
                Color::BLACK,
                Color::BLACK,
            ],
            radii: Radii::ZERO,
        },
        DisplayItem::Gradient {
            rect: Rect::new(40.0, 220.0, 300.0, 80.0),
            clip: Rect::new(40.0, 220.0, 300.0, 80.0),
            radii: Radii::uniform(8.0),
            gradient: grad,
            alpha: 1.0,
        },
        DisplayItem::Gradient {
            rect: Rect::new(360.0, 220.0, 100.0, 100.0),
            clip: Rect::new(360.0, 220.0, 100.0, 100.0),
            radii: Radii::ZERO,
            gradient: radial,
            alpha: 1.0,
        },
        DisplayItem::Image {
            rect: Rect::new(480.0, 220.0, 80.0, 80.0),
            clip: Rect::new(480.0, 220.0, 80.0, 80.0),
            radii: Radii::uniform(40.0),
            image: img,
            alpha: 1.0,
        },
        DisplayItem::BoxShadow {
            rect: Rect::new(40.0, 320.0, 100.0, 50.0),
            radii: Radii::ZERO,
            shadow: Shadow {
                x: 4.0,
                y: 4.0,
                blur: 8.0,
                spread: 0.0,
                color: Color::rgba(0, 0, 0, 100),
                inset: false,
            },
        },
        DisplayItem::PushLayer(Box::new(layer)),
        text(50.0, 450.0, "Camada translúcida girada", 18.0, "Geist", 400),
        DisplayItem::PopLayer,
        DisplayItem::PushLayer(Box::new(blur)),
        DisplayItem::Rect {
            rect: Rect::new(420.0, 420.0, 60.0, 60.0),
            color: Color::rgb(0, 160, 0),
        },
        DisplayItem::PopLayer,
    ]
}

#[test]
fn writes_valid_searchable_pdf() {
    let fonts = fonts();
    let items = sample();
    let page = |i: usize| Page {
        width: 794.0,
        height: 1123.0,
        background: Some(Color::WHITE),
        bands: vec![Band {
            items: &items,
            clip: Rect::new(0.0, 0.0, 794.0, 1123.0),
            origin: (0.0, i as f32 * 5.0),
            scale: 1.0,
        }],
        links: vec![Link {
            rect: Rect::new(40.0, 70.0, 200.0, 24.0),
            href: "https://example.com/a(b)",
        }],
    };
    let doc = Document {
        title: "Teste — Rush",
        pages: vec![page(0), page(1)],
        outline: vec![
            OutlineItem {
                level: 1,
                title: "Início",
                page: 0,
                y: 20.0,
            },
            OutlineItem {
                level: 2,
                title: "Seção",
                page: 1,
                y: 200.0,
            },
        ],
        created: Some(1_798_000_000),
    };
    let no_jpeg = |_: &Arc<Image>| None;
    let env = Env {
        runs: &fonts,
        glyphs: &fonts,
        jpeg: &no_jpeg,
    };
    let pdf = rush_pdf::write(&doc, &env);
    if let Some(dir) = std::env::var_os("RUSH_PDF_OUT") {
        std::fs::write(std::path::Path::new(&dir).join("rush-pdf-teste.pdf"), &pdf).unwrap();
    }
    let r = verify(&pdf).unwrap_or_else(|e| panic!("PDF inválido: {e}"));
    assert_eq!(r.pages.len(), 2);
    assert_eq!(r.links, 2);
    assert_eq!(r.outline, 2);
    assert!(r.fonts >= 2, "Geist e Segoe UI incorporadas: {}", r.fonts);
    let t = &r.text[0];
    assert!(t.contains("Olá, mundo do PDF"), "texto extraído: {t:?}");
    assert!(t.contains("ação, coração"), "texto extraído: {t:?}");
    assert!(
        t.contains("Camada translúcida girada"),
        "texto extraído: {t:?}"
    );
    // Subconjunto: bem menor que a fonte inteira.
    assert!(pdf.len() < 400_000, "PDF grande demais: {}", pdf.len());
    let s = String::from_utf8_lossy(&pdf);
    assert!(s.contains("/Producer (Rush)"));
    assert!(s.contains("/CIDToGIDMap /Identity"));
}
