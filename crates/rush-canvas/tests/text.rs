//! Texto com uma porta falsa: avanço fixo de 1em por caractere e glifos
//! quadrados de 0.5em apoiados na linha de base.

use rush_canvas::*;

struct Mock;

impl TextMeasurer for Mock {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        text.chars().count() as f32 * font.size
    }

    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: font.size * 0.8,
            descent: font.size * 0.2,
            line_gap: 0.0,
        }
    }

    fn outlines(&self, text: &str, font: &FontSpec) -> Vec<GlyphOutline> {
        let s = font.size * 0.5;
        let square = vec![
            OutlineSeg::Move([0.0, 0.0]),
            OutlineSeg::Line([s, 0.0]),
            OutlineSeg::Line([s, -s]),
            OutlineSeg::Line([0.0, -s]),
            OutlineSeg::Close,
        ];
        let glyph = |i: usize| GlyphOutline {
            x: i as f32 * font.size,
            y: 0.0,
            char: i as u32,
            color: None,
            segs: square.clone(),
        };
        (0..text.chars().count()).map(glyph).collect()
    }
}

fn alpha(ctx: &Context2D, x: i32, y: i32) -> u8 {
    ctx.get_image_data(x, y, 1, 1)[3]
}

/// Linhas e colunas com alfa > 127.
fn ink(ctx: &Context2D) -> Option<(i32, i32, i32, i32)> {
    let (w, h) = (ctx.width() as i32, ctx.height() as i32);
    let mut r: Option<(i32, i32, i32, i32)> = None;
    for y in 0..h {
        for x in 0..w {
            if alpha(ctx, x, y) > 127 {
                r = Some(match r {
                    None => (x, y, x + 1, y + 1),
                    Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x + 1), d.max(y + 1)),
                });
            }
        }
    }
    r
}

fn draw(setup: impl Fn(&mut Context2D), text: &str, x: f32, y: f32) -> Context2D {
    let mut ctx = Context2D::new(48, 48);
    assert!(ctx.set_font("10px test"));
    setup(&mut ctx);
    ctx.fill_text(text, x, y, None, Some(&Mock));
    ctx
}

#[test]
fn fill_text_position_and_alignment() {
    let c = draw(|_| {}, "A", 10.0, 20.0);
    assert_eq!(ink(&c), Some((10, 15, 15, 20)));
    let c = draw(|c| c.set_text_align(TextAlign::Center), "AB", 20.0, 20.0);
    assert_eq!(ink(&c), Some((10, 15, 25, 20)));
    assert_eq!(alpha(&c, 17, 17), 0, "espaço entre os glifos");
    let c = draw(|c| c.set_text_align(TextAlign::Right), "AB", 30.0, 20.0);
    assert_eq!(ink(&c), Some((10, 15, 25, 20)));
    let c = draw(|c| c.set_text_align(TextAlign::End), "A", 30.0, 20.0);
    assert_eq!(ink(&c), Some((20, 15, 25, 20)));
}

#[test]
fn fill_text_baselines() {
    let rows = |b: TextBaseline| {
        let c = draw(|c| c.set_text_baseline(b), "A", 10.0, 20.0);
        let r = ink(&c).unwrap();
        (r.1, r.3)
    };
    assert_eq!(rows(TextBaseline::Alphabetic), (15, 20));
    assert_eq!(rows(TextBaseline::Top), (23, 28));
    assert_eq!(rows(TextBaseline::Middle), (18, 23));
    assert_eq!(rows(TextBaseline::Bottom), (13, 18));
    assert_eq!(rows(TextBaseline::Ideographic), (13, 18));
    assert_eq!(rows(TextBaseline::Hanging), (21, 26));
}

#[test]
fn fill_text_transforms_and_max_width() {
    let c = draw(|c| c.scale(2.0, 2.0), "A", 10.0, 20.0);
    assert_eq!(ink(&c), Some((20, 30, 30, 40)));
    // maxWidth condensa na horizontal.
    let mut ctx = Context2D::new(48, 48);
    ctx.set_font("10px test");
    ctx.fill_text("AB", 10.0, 20.0, Some(10.0), Some(&Mock));
    assert!(alpha(&ctx, 11, 17) > 200);
    assert!(alpha(&ctx, 16, 17) > 200);
    assert!(alpha(&ctx, 18, 17) < 60);
    assert!(alpha(&ctx, 13, 17) < 200);
    // maxWidth ≤ 0: nada.
    ctx.fill_text("AB", 10.0, 40.0, Some(0.0), Some(&Mock));
    assert_eq!(alpha(&ctx, 11, 37), 0);
    // Rotação: amostragem transformada.
    let c = draw(
        |c| {
            c.translate(20.0, 0.0);
            c.rotate(std::f32::consts::FRAC_PI_2);
        },
        "A",
        0.0,
        0.0,
    );
    assert!(alpha(&c, 22, 2) > 200);
    assert_eq!(alpha(&c, 17, 2), 0);
    // Sem porta: nada.
    let mut ctx = Context2D::new(8, 8);
    ctx.fill_text("A", 0.0, 8.0, None, None);
    assert!(ctx.image().px.iter().all(|&p| p == 0));
}

#[test]
fn stroke_text_draws_an_outline() {
    let mut ctx = Context2D::new(32, 32);
    ctx.set_font("20px test");
    ctx.set_line_width(2.0);
    ctx.stroke_text("A", 10.0, 20.0, None, Some(&Mock));
    // Glifo 10×10 em (10..20, 10..20): borda pintada, miolo vazio.
    assert_eq!(alpha(&ctx, 15, 15), 0);
    assert!(alpha(&ctx, 10, 15) > 100);
    assert!(alpha(&ctx, 9, 15) > 100);
    assert_eq!(alpha(&ctx, 6, 15), 0);
}

#[test]
fn measure_text_with_and_without_port() {
    let mut ctx = Context2D::new(4, 4);
    ctx.set_font("10px test");
    let m = ctx.measure_text("AB", Some(&Mock));
    assert_eq!(m.width, 20.0);
    assert_eq!((m.actual_left, m.actual_right), (0.0, 15.0));
    assert_eq!((m.actual_ascent, m.actual_descent), (5.0, 0.0));
    assert_eq!((m.font_ascent, m.font_descent), (8.0, 2.0));
    assert_eq!((m.em_ascent, m.em_descent), (8.0, 2.0));
    assert_eq!(m.alphabetic_baseline, 0.0);
    assert_eq!(m.ideographic_baseline, -2.0);
    ctx.set_text_baseline(TextBaseline::Top);
    ctx.set_text_align(TextAlign::Center);
    let m = ctx.measure_text("AB", Some(&Mock));
    assert_eq!(m.alphabetic_baseline, -8.0);
    assert_eq!(m.actual_ascent, -3.0);
    assert_eq!((m.actual_left, m.actual_right), (10.0, 5.0));
    // Sem porta: 0.55em por caractere, ascent 0.8em, descent 0.2em.
    let mut ctx = Context2D::new(4, 4);
    let m = ctx.measure_text("abcd", None);
    assert!((m.width - 22.0).abs() < 1e-4);
    assert!((m.font_ascent - 8.0).abs() < 1e-4 && (m.font_descent - 2.0).abs() < 1e-4);
    ctx.set_font("20px serif");
    assert!((ctx.measure_text("ab", None).width - 22.0).abs() < 1e-4);
}

#[test]
fn text_respects_fill_style_and_shadow() {
    let mut ctx = Context2D::new(48, 48);
    ctx.set_font("10px test");
    ctx.set_fill_style(Paint::Color(Color::rgb(255, 0, 0)));
    ctx.set_shadow_color(Color::rgb(0, 0, 255));
    ctx.set_shadow_offset(20.0, 0.0);
    ctx.fill_text("A", 10.0, 20.0, None, Some(&Mock));
    assert_eq!(ctx.get_image_data(12, 17, 1, 1), vec![255, 0, 0, 255]);
    assert_eq!(ctx.get_image_data(32, 17, 1, 1), vec![0, 0, 255, 255]);
}
