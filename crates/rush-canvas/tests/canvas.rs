//! Testes de imagem dourada: canvases pequenos com pixels esperados.

use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

use rush_canvas::*;

const RED: Color = Color::rgb(255, 0, 0);

const BLUE: Color = Color::rgb(0, 0, 255);

fn rgba(ctx: &Context2D, x: i32, y: i32) -> [u8; 4] {
    let d = ctx.get_image_data(x, y, 1, 1);
    [d[0], d[1], d[2], d[3]]
}

fn alpha(ctx: &Context2D, x: i32, y: i32) -> u8 {
    rgba(ctx, x, y)[3]
}

fn near(a: [u8; 4], b: [u8; 4], tol: u8) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= tol)
}

fn fill(ctx: &mut Context2D, c: Color) {
    ctx.set_fill_style(Paint::Color(c));
}

fn stroke_color(ctx: &mut Context2D, c: Color) {
    ctx.set_stroke_style(Paint::Color(c));
}

/// Imagem 2×2: vermelho, verde / azul, branco.
fn quad_image() -> Image {
    Image::from_rgba8(
        2,
        2,
        &[
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ],
    )
}

#[test]
fn fill_rect_is_crisp() {
    let mut ctx = Context2D::new(16, 16);
    fill(&mut ctx, RED);
    ctx.fill_rect(2.0, 2.0, 10.0, 10.0);
    for y in 0..16 {
        for x in 0..16 {
            let inside = (2..12).contains(&x) && (2..12).contains(&y);
            let want = if inside { [255, 0, 0, 255] } else { [0; 4] };
            assert_eq!(rgba(&ctx, x, y), want, "({x}, {y})");
        }
    }
    let mut ctx = Context2D::new(12, 12);
    ctx.fill_rect(0.0, 0.0, 10.0, 10.0);
    assert_eq!(ctx.image().px[9 * 12 + 9], 0xff00_0000);
    assert_eq!(ctx.image().px[9 * 12 + 10], 0);
    assert_eq!(ctx.image().px[10 * 12], 0);
}

#[test]
fn half_pixel_edges_are_half_covered() {
    let mut ctx = Context2D::new(8, 4);
    ctx.fill_rect(0.5, 0.0, 4.0, 4.0);
    assert!(alpha(&ctx, 0, 1).abs_diff(128) <= 1);
    assert_eq!(alpha(&ctx, 1, 1), 255);
    assert!(alpha(&ctx, 4, 1).abs_diff(128) <= 1);
    assert_eq!(alpha(&ctx, 5, 1), 0);
}

#[test]
fn nonzero_vs_evenodd() {
    let mut ctx = Context2D::new(16, 16);
    ctx.rect(0.0, 0.0, 16.0, 16.0);
    ctx.rect(4.0, 4.0, 8.0, 8.0);
    ctx.fill(None, FillRule::EvenOdd);
    assert_eq!(alpha(&ctx, 8, 8), 0);
    assert_eq!(alpha(&ctx, 1, 1), 255);
    ctx.fill(None, FillRule::NonZero);
    assert_eq!(alpha(&ctx, 8, 8), 255);

    // Estrela de cinco pontas autointersectante: o centro tem enrolamento 2.
    let star = |ctx: &mut Context2D| {
        ctx.begin_path();
        for i in 0..5 {
            let a = -FRAC_PI_2 + i as f32 * 4.0 * PI / 5.0;
            let (x, y) = (16.0 + 15.0 * a.cos(), 16.0 + 15.0 * a.sin());
            if i == 0 {
                ctx.move_to(x, y);
            } else {
                ctx.line_to(x, y);
            }
        }
        ctx.close_path();
    };
    let mut nz = Context2D::new(32, 32);
    star(&mut nz);
    nz.fill(None, FillRule::NonZero);
    let mut eo = Context2D::new(32, 32);
    star(&mut eo);
    eo.fill(None, FillRule::EvenOdd);
    assert_eq!(alpha(&nz, 16, 16), 255);
    assert_eq!(alpha(&eo, 16, 16), 0);
    // Uma ponta da estrela: preenchida nas duas regras.
    assert_eq!(alpha(&nz, 16, 6), 255);
    assert_eq!(alpha(&eo, 16, 6), 255);
}

#[test]
fn stroke_width_and_caps() {
    let line = |cap: LineCap| {
        let mut ctx = Context2D::new(16, 16);
        ctx.set_line_width(2.0);
        ctx.set_line_cap(cap);
        ctx.move_to(4.0, 8.0);
        ctx.line_to(12.0, 8.0);
        ctx.stroke(None);
        ctx
    };
    let butt = line(LineCap::Butt);
    assert_eq!(alpha(&butt, 4, 7), 255);
    assert_eq!(alpha(&butt, 11, 8), 255);
    assert_eq!(alpha(&butt, 3, 7), 0);
    assert_eq!(alpha(&butt, 12, 7), 0);
    assert_eq!(alpha(&butt, 8, 6), 0);
    assert_eq!(alpha(&butt, 8, 9), 0);
    // Quadrada estende w/2 = 1px nas pontas.
    let square = line(LineCap::Square);
    assert_eq!(alpha(&square, 3, 7), 255);
    assert_eq!(alpha(&square, 12, 8), 255);
    assert_eq!(alpha(&square, 2, 7), 0);
    let round = line(LineCap::Round);
    let a = alpha(&round, 3, 7);
    assert!(a > 0 && a < 255, "ponta redonda parcial: {a}");
}

#[test]
fn line_joins_and_miter_limit() {
    let corner = |join: LineJoin, limit: f32| {
        let mut ctx = Context2D::new(32, 32);
        ctx.set_line_width(4.0);
        ctx.set_line_join(join);
        ctx.set_miter_limit(limit);
        ctx.move_to(4.0, 4.0);
        ctx.line_to(20.0, 4.0);
        ctx.line_to(20.0, 20.0);
        ctx.stroke(None);
        alpha(&ctx, 21, 2)
    };
    assert_eq!(corner(LineJoin::Miter, 10.0), 255);
    assert_eq!(corner(LineJoin::Bevel, 10.0), 0);
    let r = corner(LineJoin::Round, 10.0);
    assert!(r > 0 && r < 255, "{r}");
    // Razão do miter num ângulo reto é √2 > 1: vira bevel.
    assert_eq!(corner(LineJoin::Miter, 1.0), 0);
}

#[test]
fn stroke_has_no_double_alpha() {
    // Polilinha em zigue-zague semitransparente: a junta não escurece.
    let mut ctx = Context2D::new(32, 32);
    stroke_color(&mut ctx, Color::rgba(0, 0, 0, 128));
    ctx.set_line_width(6.0);
    ctx.set_line_join(LineJoin::Round);
    ctx.move_to(2.0, 16.0);
    ctx.line_to(16.0, 16.0);
    ctx.line_to(16.0, 2.0);
    ctx.stroke(None);
    assert!(alpha(&ctx, 16, 16).abs_diff(128) <= 1);
    assert!(alpha(&ctx, 15, 15).abs_diff(128) <= 1);
    assert!(alpha(&ctx, 17, 17).abs_diff(128) <= 1);
}

#[test]
fn zero_length_subpath_draws_cap() {
    let dot = |cap: LineCap| {
        let mut ctx = Context2D::new(16, 16);
        ctx.set_line_width(6.0);
        ctx.set_line_cap(cap);
        ctx.move_to(8.0, 8.0);
        ctx.line_to(8.0, 8.0);
        ctx.stroke(None);
        (alpha(&ctx, 8, 8), alpha(&ctx, 5, 5))
    };
    assert_eq!(dot(LineCap::Butt), (0, 0));
    assert_eq!(dot(LineCap::Square), (255, 255));
    let (c, corner) = dot(LineCap::Round);
    assert_eq!(c, 255);
    assert!(corner < 128, "{corner}");
}

#[test]
fn dashed_line() {
    let dashed = |offset: f32| {
        let mut ctx = Context2D::new(32, 8);
        ctx.set_line_width(2.0);
        ctx.set_line_dash(vec![4.0, 4.0]);
        ctx.set_line_dash_offset(offset);
        ctx.move_to(0.0, 4.0);
        ctx.line_to(32.0, 4.0);
        ctx.stroke(None);
        (0..8)
            .map(|i| alpha(&ctx, i * 4 + 1, 4))
            .collect::<Vec<_>>()
    };
    assert_eq!(dashed(0.0), vec![255, 0, 255, 0, 255, 0, 255, 0]);
    assert_eq!(dashed(4.0), vec![0, 255, 0, 255, 0, 255, 0, 255]);
    // Contagem ímpar duplica; negativo é ignorado.
    let mut ctx = Context2D::new(4, 4);
    ctx.set_line_dash(vec![1.0, 2.0, 3.0]);
    assert_eq!(ctx.line_dash(), &[1.0, 2.0, 3.0, 1.0, 2.0, 3.0]);
    ctx.set_line_dash(vec![1.0, -2.0]);
    assert_eq!(ctx.line_dash().len(), 6);
}

#[test]
fn transforms() {
    let mut ctx = Context2D::new(16, 16);
    ctx.translate(5.0, 5.0);
    ctx.fill_rect(0.0, 0.0, 2.0, 2.0);
    assert_eq!(
        (alpha(&ctx, 5, 5), alpha(&ctx, 6, 6), alpha(&ctx, 7, 7)),
        (255, 255, 0)
    );

    let mut ctx = Context2D::new(16, 16);
    ctx.scale(2.0, 2.0);
    ctx.fill_rect(1.0, 1.0, 2.0, 2.0);
    assert_eq!(
        (
            alpha(&ctx, 1, 1),
            alpha(&ctx, 2, 2),
            alpha(&ctx, 5, 5),
            alpha(&ctx, 6, 6)
        ),
        (0, 255, 255, 0)
    );

    // translate(10, 0) rotate(90°): (x, y) → (10 - y, x).
    let mut ctx = Context2D::new(16, 16);
    ctx.translate(10.0, 0.0);
    ctx.rotate(FRAC_PI_2);
    ctx.fill_rect(0.0, 0.0, 4.0, 2.0);
    assert_eq!(alpha(&ctx, 8, 1), 255);
    assert_eq!(alpha(&ctx, 9, 3), 255);
    assert_eq!(alpha(&ctx, 10, 1), 0);
    assert_eq!(alpha(&ctx, 7, 1), 0);
    assert_eq!(alpha(&ctx, 8, 4), 0);

    // O caminho atual guarda pontos já transformados.
    let mut ctx = Context2D::new(16, 16);
    ctx.translate(8.0, 0.0);
    ctx.rect(0.0, 0.0, 2.0, 2.0);
    ctx.set_transform(Affine::IDENTITY);
    ctx.fill(None, FillRule::NonZero);
    assert_eq!((alpha(&ctx, 8, 0), alpha(&ctx, 0, 0)), (255, 0));
}

#[test]
fn stroke_under_non_uniform_scale() {
    // Caneta elíptica: linha horizontal sob scale(1, 4) fica 4× mais grossa.
    let mut ctx = Context2D::new(16, 32);
    ctx.scale(1.0, 4.0);
    ctx.set_line_width(2.0);
    ctx.move_to(0.0, 4.0);
    ctx.line_to(16.0, 4.0);
    ctx.stroke(None);
    assert_eq!(alpha(&ctx, 8, 12), 255);
    assert_eq!(alpha(&ctx, 8, 19), 255);
    assert_eq!(alpha(&ctx, 8, 11), 0);
    assert_eq!(alpha(&ctx, 8, 20), 0);
}

#[test]
fn save_restore() {
    let mut ctx = Context2D::new(8, 8);
    ctx.save();
    fill(&mut ctx, RED);
    ctx.translate(3.0, 3.0);
    ctx.set_global_alpha(0.5);
    ctx.set_line_width(7.0);
    assert!(ctx.set_font("bold 20px serif"));
    ctx.restore();
    assert!(matches!(ctx.fill_style(), Paint::Color(c) if *c == Color::BLACK));
    assert_eq!(ctx.transform_matrix(), Affine::IDENTITY);
    assert_eq!((ctx.global_alpha(), ctx.line_width()), (1.0, 1.0));
    assert_eq!(ctx.font(), "10px sans-serif");
    ctx.restore(); // pilha vazia: nada
    ctx.set_global_alpha(2.0);
    ctx.set_global_alpha(f32::NAN);
    ctx.set_line_width(-1.0);
    assert_eq!((ctx.global_alpha(), ctx.line_width()), (1.0, 1.0));
}

#[test]
fn clip_limits_drawing() {
    let mut ctx = Context2D::new(16, 16);
    ctx.save();
    ctx.rect(4.0, 4.0, 4.0, 4.0);
    ctx.clip(None, FillRule::NonZero);
    ctx.fill_rect(0.0, 0.0, 16.0, 16.0);
    assert_eq!(alpha(&ctx, 4, 4), 255);
    assert_eq!(alpha(&ctx, 7, 7), 255);
    assert_eq!(alpha(&ctx, 3, 4), 0);
    assert_eq!(alpha(&ctx, 8, 8), 0);
    // Recortes se intersectam.
    ctx.begin_path();
    ctx.rect(6.0, 0.0, 10.0, 16.0);
    ctx.clip(None, FillRule::NonZero);
    fill(&mut ctx, RED);
    ctx.fill_rect(0.0, 0.0, 16.0, 16.0);
    assert_eq!(rgba(&ctx, 5, 5), [0, 0, 0, 255]);
    assert_eq!(rgba(&ctx, 6, 5), [255, 0, 0, 255]);
    ctx.restore();
    ctx.fill_rect(0.0, 0.0, 1.0, 1.0);
    assert_eq!(alpha(&ctx, 0, 0), 255, "restore desfaz o recorte");
    // clearRect respeita o recorte; putImageData não.
    let mut ctx = Context2D::new(8, 8);
    ctx.fill_rect(0.0, 0.0, 8.0, 8.0);
    ctx.rect(0.0, 0.0, 4.0, 8.0);
    ctx.clip(None, FillRule::NonZero);
    ctx.clear_rect(0.0, 0.0, 8.0, 2.0);
    assert_eq!(
        (alpha(&ctx, 1, 1), alpha(&ctx, 6, 1), alpha(&ctx, 1, 3)),
        (0, 255, 255)
    );
    ctx.put_image_data(&[0, 0, 255, 255], 1, 1, 6, 6, None);
    assert_eq!(rgba(&ctx, 6, 6), [0, 0, 255, 255]);
}

#[test]
fn clear_rect() {
    let mut ctx = Context2D::new(8, 8);
    ctx.fill_rect(0.0, 0.0, 8.0, 8.0);
    let g = ctx.generation();
    ctx.set_global_alpha(0.1);
    ctx.set_composite(Composite::Lighter);
    ctx.clear_rect(2.0, 2.0, 2.0, 2.0);
    assert!(ctx.generation() > g);
    assert_eq!(
        (alpha(&ctx, 2, 2), alpha(&ctx, 3, 3), alpha(&ctx, 4, 4)),
        (0, 0, 255)
    );
}

#[test]
fn linear_gradient() {
    let mut ctx = Context2D::new(16, 4);
    let mut g = Gradient::linear(0.0, 0.0, 16.0, 0.0);
    g.add_stop(0.0, RED);
    g.add_stop(1.0, BLUE);
    ctx.set_fill_style(Paint::Gradient(Arc::new(g)));
    ctx.fill_rect(0.0, 0.0, 16.0, 4.0);
    let t = |x: f32| (x + 0.5) / 16.0;
    for x in [0, 5, 8, 15] {
        let k = t(x as f32);
        let want = [
            (255.0 * (1.0 - k)).round() as u8,
            0,
            (255.0 * k).round() as u8,
            255,
        ];
        assert!(
            near(rgba(&ctx, x, 1), want, 2),
            "{x}: {:?} vs {want:?}",
            rgba(&ctx, x, 1)
        );
    }
    // O degradê é do espaço do usuário: sob translate ele anda junto.
    let mut ctx = Context2D::new(32, 4);
    let mut g = Gradient::linear(0.0, 0.0, 16.0, 0.0);
    g.add_stop(0.0, RED);
    g.add_stop(1.0, BLUE);
    ctx.set_fill_style(Paint::Gradient(Arc::new(g)));
    ctx.translate(16.0, 0.0);
    ctx.fill_rect(-16.0, 0.0, 32.0, 4.0);
    assert!(near(rgba(&ctx, 16, 1), [247, 0, 8, 255], 2));
    assert_eq!(
        rgba(&ctx, 2, 1),
        [255, 0, 0, 255],
        "antes do início: primeira cor"
    );
    // Degenerado (pontos iguais): nada.
    let mut ctx = Context2D::new(4, 4);
    let mut g = Gradient::linear(1.0, 1.0, 1.0, 1.0);
    g.add_stop(0.0, RED);
    ctx.set_fill_style(Paint::Gradient(Arc::new(g)));
    ctx.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert_eq!(alpha(&ctx, 1, 1), 0);
}

#[test]
fn radial_gradient() {
    let mut ctx = Context2D::new(16, 16);
    let mut g = Gradient::radial(8.0, 8.0, 0.0, 8.0, 8.0, 8.0);
    g.add_stop(0.0, Color::WHITE);
    g.add_stop(1.0, Color::BLACK);
    ctx.set_fill_style(Paint::Gradient(Arc::new(g)));
    ctx.fill_rect(0.0, 0.0, 16.0, 16.0);
    // Centro do pixel (8, 8) está a √0.5 do centro: t ≈ 0.088.
    let c = rgba(&ctx, 8, 8);
    assert!(c[0].abs_diff(232) <= 2 && c[3] == 255, "{c:?}");
    assert_eq!(rgba(&ctx, 0, 0), [0, 0, 0, 255]);
    let mid = rgba(&ctx, 12, 8)[0]; // distância 4.5 → t ≈ 0.56
    assert!(mid.abs_diff(112) <= 3, "{mid}");
    // Foco fora do círculo final: cone; fora do cone, transparente.
    let mut ctx = Context2D::new(32, 16);
    let mut g = Gradient::radial(2.0, 8.0, 1.0, 24.0, 8.0, 4.0);
    g.add_stop(0.0, RED);
    g.add_stop(1.0, BLUE);
    ctx.set_fill_style(Paint::Gradient(Arc::new(g)));
    ctx.fill_rect(0.0, 0.0, 32.0, 16.0);
    assert_eq!(alpha(&ctx, 12, 8), 255);
    assert_eq!(alpha(&ctx, 12, 0), 0, "fora do cone");
}

#[test]
fn conic_gradient() {
    let mut ctx = Context2D::new(16, 16);
    let mut g = Gradient::conic(0.0, 8.0, 8.0);
    g.add_stop(0.0, RED);
    g.add_stop(1.0, BLUE);
    ctx.set_fill_style(Paint::Gradient(Arc::new(g)));
    ctx.fill_rect(0.0, 0.0, 16.0, 16.0);
    let right = rgba(&ctx, 15, 8);
    let below = rgba(&ctx, 8, 15); // 90° no sentido horário: t ≈ 0.25
    let left = rgba(&ctx, 0, 8); // t ≈ 0.5
    let above = rgba(&ctx, 8, 0); // t ≈ 0.75
    assert!(right[0] > 240, "{right:?}");
    assert!(below[0].abs_diff(191) <= 6, "{below:?}");
    assert!(left[0].abs_diff(128) <= 8, "{left:?}");
    assert!(above[2].abs_diff(191) <= 6, "{above:?}");
}

#[test]
fn pattern_repeat_modes() {
    let img = Arc::new(quad_image());
    let pat = |repeat: Repeat| {
        let mut ctx = Context2D::new(8, 8);
        ctx.set_fill_style(Paint::Pattern(Arc::new(Pattern {
            image: img.clone(),
            repeat,
            transform: Affine::IDENTITY,
        })));
        ctx.fill_rect(0.0, 0.0, 8.0, 8.0);
        ctx
    };
    let r = pat(Repeat::Repeat);
    assert_eq!(rgba(&r, 0, 0), [255, 0, 0, 255]);
    assert_eq!(rgba(&r, 3, 0), [0, 255, 0, 255]);
    assert_eq!(rgba(&r, 2, 3), [0, 0, 255, 255]);
    assert_eq!(rgba(&r, 5, 5), [255, 255, 255, 255]);
    let n = pat(Repeat::NoRepeat);
    assert_eq!(rgba(&n, 0, 0), [255, 0, 0, 255]);
    assert_eq!(alpha(&n, 2, 0), 0);
    let x = pat(Repeat::RepeatX);
    assert_eq!((alpha(&x, 6, 1), alpha(&x, 6, 2)), (255, 0));
    let y = pat(Repeat::RepeatY);
    assert_eq!((alpha(&y, 1, 6), alpha(&y, 2, 6)), (255, 0));
    // Transformação do padrão: escala 2.
    let mut ctx = Context2D::new(8, 8);
    ctx.set_image_smoothing(false);
    ctx.set_fill_style(Paint::Pattern(Arc::new(Pattern {
        image: img.clone(),
        repeat: Repeat::Repeat,
        transform: Affine::scale(2.0, 2.0),
    })));
    ctx.fill_rect(0.0, 0.0, 8.0, 8.0);
    assert_eq!(rgba(&ctx, 1, 1), [255, 0, 0, 255]);
    assert_eq!(rgba(&ctx, 2, 1), [0, 255, 0, 255]);
}

#[test]
fn global_alpha() {
    let mut ctx = Context2D::new(4, 4);
    fill(&mut ctx, RED);
    ctx.set_global_alpha(0.5);
    ctx.fill_rect(0.0, 0.0, 4.0, 4.0);
    let c = rgba(&ctx, 1, 1);
    assert!(near(c, [255, 0, 0, 128], 1), "{c:?}");
    ctx.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert!(near(rgba(&ctx, 1, 1), [255, 0, 0, 191], 1));
}

#[test]
fn composite_operators() {
    let base = || {
        let mut ctx = Context2D::new(16, 16);
        fill(&mut ctx, RED);
        ctx.fill_rect(0.0, 0.0, 8.0, 8.0);
        fill(&mut ctx, BLUE);
        ctx
    };
    // source-in: fora da forma tudo é limpo, mesmo o destino.
    let mut c = base();
    c.set_composite(Composite::SourceIn);
    c.fill_rect(4.0, 4.0, 8.0, 8.0);
    assert_eq!(rgba(&c, 5, 5), [0, 0, 255, 255]);
    assert_eq!(alpha(&c, 1, 1), 0);
    assert_eq!(alpha(&c, 10, 10), 0);
    // source-out: só onde o destino era vazio.
    let mut c = base();
    c.set_composite(Composite::SourceOut);
    c.fill_rect(4.0, 4.0, 8.0, 8.0);
    assert_eq!((alpha(&c, 5, 5), alpha(&c, 1, 1)), (0, 0));
    assert_eq!(rgba(&c, 10, 10), [0, 0, 255, 255]);
    // destination-out recorta o destino.
    let mut c = base();
    c.set_composite(Composite::DestinationOut);
    c.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert_eq!((alpha(&c, 1, 1), alpha(&c, 6, 6)), (0, 255));
    // destination-in: só o destino sob a forma sobrevive.
    let mut c = base();
    c.set_composite(Composite::DestinationIn);
    c.fill_rect(4.0, 4.0, 8.0, 8.0);
    assert_eq!(rgba(&c, 5, 5), [255, 0, 0, 255]);
    assert_eq!(alpha(&c, 1, 1), 0);
    // destination-over: por baixo.
    let mut c = base();
    c.set_composite(Composite::DestinationOver);
    c.fill_rect(4.0, 4.0, 8.0, 8.0);
    assert_eq!(rgba(&c, 5, 5), [255, 0, 0, 255]);
    assert_eq!(rgba(&c, 10, 10), [0, 0, 255, 255]);
    // lighter soma.
    let mut c = base();
    c.set_composite(Composite::Lighter);
    c.fill_rect(4.0, 4.0, 8.0, 8.0);
    assert_eq!(rgba(&c, 5, 5), [255, 0, 255, 255]);
    // xor: a interseção some.
    let mut c = base();
    c.set_composite(Composite::Xor);
    c.fill_rect(4.0, 4.0, 8.0, 8.0);
    assert_eq!(alpha(&c, 5, 5), 0);
    assert_eq!(rgba(&c, 1, 1), [255, 0, 0, 255]);
    assert_eq!(rgba(&c, 10, 10), [0, 0, 255, 255]);
    // copy: substitui, e limpa o resto do recorte.
    let mut c = base();
    c.set_composite(Composite::Copy);
    fill(&mut c, Color::rgba(0, 0, 255, 128));
    c.fill_rect(4.0, 4.0, 2.0, 2.0);
    assert!(near(rgba(&c, 4, 4), [0, 0, 255, 128], 1));
    assert_eq!(alpha(&c, 1, 1), 0);
    // source-atop: só onde há destino, por cima dele.
    let mut c = base();
    c.set_composite(Composite::SourceAtop);
    c.fill_rect(4.0, 4.0, 8.0, 8.0);
    assert_eq!(rgba(&c, 5, 5), [0, 0, 255, 255]);
    assert_eq!(alpha(&c, 10, 10), 0);
    assert_eq!(rgba(&c, 1, 1), [255, 0, 0, 255]);
    // multiply: branco × cinza = cinza; vermelho × azul = preto.
    let mut c = Context2D::new(4, 4);
    fill(&mut c, Color::WHITE);
    c.fill_rect(0.0, 0.0, 4.0, 2.0);
    fill(&mut c, RED);
    c.fill_rect(0.0, 2.0, 4.0, 2.0);
    c.set_composite(Composite::Multiply);
    fill(&mut c, Color::rgb(128, 128, 128));
    c.fill_rect(0.0, 0.0, 4.0, 2.0);
    fill(&mut c, BLUE);
    c.fill_rect(0.0, 2.0, 4.0, 2.0);
    assert_eq!(rgba(&c, 1, 1), [128, 128, 128, 255]);
    assert_eq!(rgba(&c, 1, 3), [0, 0, 0, 255]);
    // screen e difference.
    let mut c = Context2D::new(2, 2);
    fill(&mut c, Color::rgb(100, 0, 200));
    c.fill_rect(0.0, 0.0, 2.0, 2.0);
    c.set_composite(Composite::Difference);
    fill(&mut c, Color::rgb(50, 50, 50));
    c.fill_rect(0.0, 0.0, 2.0, 2.0);
    assert_eq!(rgba(&c, 0, 0), [50, 50, 150, 255]);
    // Operadores sem limite respeitam o recorte.
    let mut c = base();
    c.rect(0.0, 0.0, 2.0, 16.0);
    c.clip(None, FillRule::NonZero);
    c.set_composite(Composite::Copy);
    c.fill_rect(8.0, 8.0, 2.0, 2.0);
    assert_eq!(alpha(&c, 1, 1), 0);
    assert_eq!(alpha(&c, 5, 5), 255, "fora do recorte fica");
    assert_eq!(
        Composite::from_name("color-burn"),
        Some(Composite::ColorBurn)
    );
}

#[test]
fn shadow_offset_and_blur() {
    let mut ctx = Context2D::new(16, 16);
    fill(&mut ctx, RED);
    ctx.set_shadow_color(Color::BLACK);
    ctx.set_shadow_offset(4.0, 4.0);
    ctx.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert_eq!(rgba(&ctx, 2, 2), [255, 0, 0, 255]);
    assert_eq!(rgba(&ctx, 5, 5), [0, 0, 0, 255]);
    assert_eq!(alpha(&ctx, 9, 9), 0);
    // O deslocamento não segue a transformação.
    let mut ctx = Context2D::new(32, 16);
    ctx.scale(2.0, 2.0);
    ctx.set_shadow_color(Color::rgb(0, 0, 255));
    ctx.set_shadow_offset(4.0, 0.0);
    ctx.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert_eq!(rgba(&ctx, 10, 2), [0, 0, 255, 255]);
    assert_eq!(alpha(&ctx, 12, 2), 0);
    // Forma fora do canvas projeta sombra para dentro.
    let mut ctx = Context2D::new(16, 16);
    ctx.set_shadow_color(Color::BLACK);
    ctx.set_shadow_offset(10.0, 0.0);
    ctx.fill_rect(-8.0, 0.0, 4.0, 4.0);
    assert_eq!(alpha(&ctx, 3, 1), 255);
    // Desfoque: espalha e suaviza.
    let mut ctx = Context2D::new(32, 32);
    ctx.set_shadow_color(Color::BLACK);
    ctx.set_shadow_blur(6.0);
    ctx.set_shadow_offset(0.0, 0.0);
    fill(&mut ctx, Color::rgba(255, 0, 0, 0));
    ctx.fill_rect(8.0, 8.0, 16.0, 16.0);
    assert_eq!(alpha(&ctx, 16, 16), 0, "tinta transparente: sem sombra");
    fill(&mut ctx, RED);
    ctx.set_global_alpha(1.0);
    ctx.fill_rect(8.0, 8.0, 16.0, 16.0);
    let a = alpha(&ctx, 6, 16);
    assert!(a > 20 && a < 200, "{a}");
    assert!(alpha(&ctx, 7, 16) > alpha(&ctx, 4, 16));
}

#[test]
fn draw_image_forms() {
    let img = quad_image();
    // Forma de 3 argumentos: cópia exata.
    let mut ctx = Context2D::new(4, 4);
    ctx.draw_image(&img, 0.0, 0.0, 2.0, 2.0, 1.0, 1.0, 2.0, 2.0);
    assert_eq!(rgba(&ctx, 1, 1), [255, 0, 0, 255]);
    assert_eq!(rgba(&ctx, 2, 1), [0, 255, 0, 255]);
    assert_eq!(rgba(&ctx, 1, 2), [0, 0, 255, 255]);
    assert_eq!(rgba(&ctx, 2, 2), [255, 255, 255, 255]);
    assert_eq!(alpha(&ctx, 0, 0), 0);
    // 5 argumentos (escala 2), vizinho mais próximo.
    let mut ctx = Context2D::new(4, 4);
    ctx.set_image_smoothing(false);
    ctx.draw_image(&img, 0.0, 0.0, 2.0, 2.0, 0.0, 0.0, 4.0, 4.0);
    assert_eq!(rgba(&ctx, 1, 1), [255, 0, 0, 255]);
    assert_eq!(rgba(&ctx, 2, 0), [0, 255, 0, 255]);
    assert_eq!(rgba(&ctx, 3, 3), [255, 255, 255, 255]);
    // Bilinear: o pixel 1 mistura vermelho e verde (u = 0.75).
    let mut ctx = Context2D::new(4, 4);
    ctx.draw_image(&img, 0.0, 0.0, 2.0, 2.0, 0.0, 0.0, 4.0, 4.0);
    let c = rgba(&ctx, 1, 0);
    assert!(near(c, [191, 64, 0, 255], 2), "{c:?}");
    assert_eq!(rgba(&ctx, 0, 0), [255, 0, 0, 255], "borda presa");
    // 9 argumentos: só o texel verde, ampliado, sem sangrar vizinhos.
    let mut ctx = Context2D::new(4, 4);
    ctx.draw_image(&img, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0, 4.0, 4.0);
    for (x, y) in [(0, 0), (3, 3), (0, 3)] {
        assert_eq!(rgba(&ctx, x, y), [0, 255, 0, 255]);
    }
    // Origem além da imagem: recorta e encolhe o destino na proporção.
    let mut ctx = Context2D::new(8, 8);
    ctx.draw_image(&img, 0.0, 0.0, 4.0, 4.0, 0.0, 0.0, 8.0, 8.0);
    assert_eq!(alpha(&ctx, 3, 3), 255);
    assert_eq!(alpha(&ctx, 4, 4), 0);
    // Alfa global e transformação.
    let mut ctx = Context2D::new(4, 4);
    ctx.set_global_alpha(0.5);
    ctx.translate(2.0, 2.0);
    ctx.draw_image(&img, 0.0, 0.0, 2.0, 2.0, 0.0, 0.0, 2.0, 2.0);
    assert!(near(rgba(&ctx, 2, 2), [255, 0, 0, 128], 1));
}

#[test]
fn image_data_round_trip() {
    let mut ctx = Context2D::new(4, 4);
    let data = [
        255, 128, 0, 128, // meio transparente
        10, 20, 30, 0, // transparente: cor perdida
        200, 100, 50, 3, // alfa baixo: arredondamento
        1, 2, 3, 255,
    ];
    ctx.set_global_alpha(0.2);
    ctx.translate(1.0, 1.0);
    ctx.put_image_data(&data, 2, 2, 1, 1, None);
    let out = ctx.get_image_data(1, 1, 2, 2);
    assert_eq!(&out[0..4], &[255, 128, 0, 128]);
    assert_eq!(&out[4..8], &[0, 0, 0, 0]);
    // 200·3/255 → 2 e 50·3/255 → 1 pré-multiplicados; de volta: 170 e 85.
    assert_eq!(&out[8..12], &[170, 85, 85, 3]);
    assert_eq!(&out[12..16], &[1, 2, 3, 255]);
    // Fora do bitmap = 0.
    let edge = ctx.get_image_data(-1, -1, 2, 2);
    assert_eq!(edge, vec![0; 16]);
    // Retângulo sujo: só (1, 1) dos dados vai para (dx + 1, dy + 1).
    let mut ctx = Context2D::new(4, 4);
    ctx.put_image_data(&data, 2, 2, 0, 0, Some((1, 1, 5, 5)));
    assert_eq!(alpha(&ctx, 0, 0), 0);
    assert_eq!(rgba(&ctx, 1, 1), [1, 2, 3, 255]);
    // Retângulo sujo negativo é normalizado.
    let mut ctx = Context2D::new(4, 4);
    ctx.put_image_data(&data, 2, 2, 0, 0, Some((2, 2, -1, -1)));
    assert_eq!(rgba(&ctx, 1, 1), [1, 2, 3, 255]);
    assert_eq!(alpha(&ctx, 0, 0), 0);
}

#[test]
fn arc_arcto_ellipse_round_rect_geometry() {
    let mut ctx = Context2D::new(32, 32);
    ctx.arc(8.0, 8.0, 5.0, 0.0, TAU, false).unwrap();
    let inside = |c: &Context2D, x: f32, y: f32| c.is_point_in_path(None, x, y, FillRule::NonZero);
    assert!(inside(&ctx, 8.0, 8.0));
    assert!(inside(&ctx, 12.9, 8.0));
    assert!(!inside(&ctx, 13.2, 8.0));
    assert!(!inside(&ctx, 11.8, 11.8));
    assert!(ctx.arc(0.0, 0.0, -1.0, 0.0, 1.0, false).is_err());
    // Meio círculo (0 → π, horário = metade de baixo).
    ctx.begin_path();
    ctx.arc(16.0, 16.0, 8.0, 0.0, PI, false).unwrap();
    assert!(inside(&ctx, 16.0, 20.0));
    assert!(!inside(&ctx, 16.0, 12.0));
    // Anti-horário: metade de cima.
    ctx.begin_path();
    ctx.arc(16.0, 16.0, 8.0, 0.0, PI, true).unwrap();
    assert!(inside(&ctx, 16.0, 12.0));
    assert!(!inside(&ctx, 16.0, 20.0));

    // arcTo arredonda o canto (10, 0) com raio 5.
    ctx.begin_path();
    ctx.move_to(0.0, 10.0);
    ctx.line_to(0.0, 0.0);
    ctx.arc_to(10.0, 0.0, 10.0, 10.0, 5.0).unwrap();
    ctx.line_to(10.0, 10.0);
    ctx.close_path();
    assert!(inside(&ctx, 5.0, 5.0));
    assert!(inside(&ctx, 4.0, 0.5));
    assert!(!inside(&ctx, 9.5, 0.5));
    assert!(inside(&ctx, 8.0, 3.0));
    assert!(ctx.arc_to(1.0, 1.0, 2.0, 2.0, -1.0).is_err());

    // Elipse 6 × 3.
    ctx.begin_path();
    ctx.ellipse(16.0, 16.0, 6.0, 3.0, 0.0, 0.0, TAU, false)
        .unwrap();
    assert!(inside(&ctx, 21.5, 16.0));
    assert!(inside(&ctx, 16.0, 18.5));
    assert!(!inside(&ctx, 16.0, 19.5));
    // Girada 90°: agora alta.
    ctx.begin_path();
    ctx.ellipse(16.0, 16.0, 6.0, 3.0, FRAC_PI_2, 0.0, TAU, false)
        .unwrap();
    assert!(inside(&ctx, 16.0, 21.5));
    assert!(!inside(&ctx, 21.5, 16.0));

    // roundRect com raio 5.
    ctx.begin_path();
    ctx.round_rect(0.0, 0.0, 20.0, 20.0, [(5.0, 5.0); 4])
        .unwrap();
    assert!(!inside(&ctx, 0.8, 0.8));
    assert!(inside(&ctx, 2.0, 2.0));
    assert!(inside(&ctx, 10.0, 0.5));
    assert!(!inside(&ctx, 19.2, 19.2));
    assert!(ctx
        .round_rect(0.0, 0.0, 1.0, 1.0, [(-1.0, 0.0); 4])
        .is_err());
    // Raios grandes demais encolhem: vira círculo.
    ctx.begin_path();
    ctx.round_rect(0.0, 0.0, 10.0, 10.0, [(100.0, 100.0); 4])
        .unwrap();
    assert!(!inside(&ctx, 1.0, 1.0));
    assert!(inside(&ctx, 5.0, 0.2));
    // Largura negativa espelha.
    ctx.begin_path();
    ctx.round_rect(20.0, 0.0, -10.0, 10.0, [(0.0, 0.0); 4])
        .unwrap();
    assert!(inside(&ctx, 15.0, 5.0));
}

#[test]
fn point_in_path_and_stroke() {
    let mut ctx = Context2D::new(32, 32);
    ctx.set_line_width(4.0);
    ctx.move_to(0.0, 10.0);
    ctx.line_to(20.0, 10.0);
    assert!(ctx.is_point_in_stroke(None, 10.0, 11.5));
    assert!(!ctx.is_point_in_stroke(None, 10.0, 12.5));
    assert!(!ctx.is_point_in_stroke(None, 22.0, 10.0));
    // Path2D é transformado pela matriz atual; o ponto não.
    let mut p = Path::new();
    p.rect(0.0, 0.0, 4.0, 4.0);
    ctx.translate(10.0, 10.0);
    assert!(ctx.is_point_in_path(Some(&p), 12.0, 12.0, FillRule::NonZero));
    assert!(!ctx.is_point_in_path(Some(&p), 2.0, 2.0, FillRule::NonZero));
    // A largura do contorno é em espaço do usuário.
    ctx.set_transform(Affine::scale(2.0, 2.0));
    let mut l = Path::new();
    l.move_to(0.0, 5.0);
    l.line_to(10.0, 5.0);
    assert!(ctx.is_point_in_stroke(Some(&l), 10.0, 13.5));
    assert!(!ctx.is_point_in_stroke(Some(&l), 10.0, 14.5));
    // fill com Path2D não mexe no caminho atual.
    let mut ctx = Context2D::new(8, 8);
    let mut p = Path::new();
    p.rect(0.0, 0.0, 2.0, 2.0);
    let mut q = Path::new();
    q.add_path(&p, Some(Affine::translate(4.0, 4.0)));
    ctx.fill(Some(&q), FillRule::NonZero);
    assert_eq!((alpha(&ctx, 5, 5), alpha(&ctx, 1, 1)), (255, 0));
}

#[test]
fn stroke_rect_and_closed_corners() {
    let mut ctx = Context2D::new(16, 16);
    ctx.set_line_width(2.0);
    ctx.stroke_rect(4.0, 4.0, 8.0, 8.0);
    // Cantos cheios (junta miter no fechamento), miolo vazio.
    assert_eq!(alpha(&ctx, 3, 3), 255);
    assert_eq!(alpha(&ctx, 12, 12), 255);
    assert_eq!(alpha(&ctx, 8, 8), 0);
    assert_eq!(alpha(&ctx, 2, 2), 0);
    // Altura zero: uma linha.
    let mut ctx = Context2D::new(16, 16);
    ctx.set_line_width(2.0);
    ctx.stroke_rect(2.0, 8.0, 10.0, 0.0);
    assert_eq!(
        (alpha(&ctx, 5, 7), alpha(&ctx, 5, 8), alpha(&ctx, 5, 9)),
        (255, 255, 0)
    );
}

#[test]
fn anti_aliased_circle_edges() {
    let mut ctx = Context2D::new(32, 32);
    ctx.arc(16.0, 16.0, 10.0, 0.0, TAU, false).unwrap();
    ctx.fill(None, FillRule::NonZero);
    assert_eq!(alpha(&ctx, 16, 16), 255);
    let edge = alpha(&ctx, 23, 23); // centro a ~10.6: parcialmente coberto
    assert!(edge > 0 && edge < 255, "{edge}");
    let mut total = 0u32;
    for y in 0..32 {
        for x in 0..32 {
            total += alpha(&ctx, x, y) as u32;
        }
    }
    let area = total as f32 / 255.0;
    assert!((area - PI * 100.0).abs() < 2.0, "área {area}");
}

#[test]
fn resize_and_reset() {
    let mut ctx = Context2D::new(4, 4);
    ctx.fill_rect(0.0, 0.0, 4.0, 4.0);
    ctx.translate(1.0, 1.0);
    ctx.resize(6, 2);
    assert_eq!((ctx.width(), ctx.height()), (6, 2));
    assert_eq!(ctx.image().px.len(), 12);
    assert!(ctx.image().px.iter().all(|&p| p == 0));
    assert_eq!(ctx.transform_matrix(), Affine::IDENTITY);
    ctx.fill_rect(0.0, 0.0, 1.0, 1.0);
    ctx.rect(0.0, 0.0, 6.0, 2.0);
    ctx.reset();
    ctx.fill(None, FillRule::NonZero);
    assert!(
        ctx.image().px.iter().all(|&p| p == 0),
        "reset esvazia o caminho"
    );
}

#[test]
fn big_canvas_is_fast_enough() {
    let mut ctx = Context2D::new(1280, 900);
    let start = std::time::Instant::now();
    for i in 0..300 {
        let (x, y) = ((i * 37 % 1200) as f32, (i * 53 % 850) as f32);
        fill(&mut ctx, Color::rgba((i * 7) as u8, 100, 200, 200));
        ctx.begin_path();
        ctx.arc(x + 20.0, y + 20.0, 30.0, 0.0, TAU, false).unwrap();
        ctx.fill(None, FillRule::NonZero);
        ctx.stroke(None);
    }
    fill(&mut ctx, Color::WHITE);
    ctx.set_global_alpha(0.5);
    ctx.fill_rect(0.0, 0.0, 1280.0, 900.0);
    let ms = start.elapsed().as_millis();
    assert!(ms < 3000, "{ms} ms");
}

#[test]
fn stroked_curve_has_no_holes_or_double_alpha() {
    for join in [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel] {
        let mut ctx = Context2D::new(40, 40);
        stroke_color(&mut ctx, Color::rgba(0, 0, 0, 128));
        ctx.set_line_width(4.0);
        ctx.set_line_join(join);
        ctx.arc(20.0, 20.0, 10.0, 0.0, TAU, false).unwrap();
        ctx.stroke(None);
        for y in 0..40 {
            for x in 0..40 {
                // Distâncias do pixel inteiro ao centro.
                let d = |px: f32, py: f32| (px - 20.0).hypot(py - 20.0);
                let (fx, fy) = (x as f32, y as f32);
                let ds = [
                    d(fx, fy),
                    d(fx + 1.0, fy),
                    d(fx, fy + 1.0),
                    d(fx + 1.0, fy + 1.0),
                ];
                let (lo, hi) = (
                    ds.iter().cloned().fold(f32::MAX, f32::min),
                    ds.iter().cloned().fold(0.0, f32::max),
                );
                let a = alpha(&ctx, x, y);
                if lo > 8.05 && hi < 11.95 {
                    assert!(a.abs_diff(128) <= 1, "{join:?} ({x}, {y}) = {a}");
                } else if hi < 7.95 || lo > 12.05 {
                    assert_eq!(a, 0, "{join:?} ({x}, {y})");
                }
            }
        }
    }
}

#[test]
fn thick_stroke_on_tiny_circle_fills_disk() {
    let mut ctx = Context2D::new(24, 24);
    ctx.set_line_width(10.0);
    ctx.arc(12.0, 12.0, 2.0, 0.0, TAU, false).unwrap();
    ctx.close_path();
    ctx.stroke(None);
    let mut bad = Vec::new();
    for y in 0..24 {
        for x in 0..24 {
            let d = (x as f32 + 0.5 - 12.0).hypot(y as f32 + 0.5 - 12.0);
            let a = alpha(&ctx, x, y);
            if d < 6.0 && a != 255 {
                bad.push((x, y, a));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}
