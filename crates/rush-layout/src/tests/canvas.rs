//! O fundo da página, que cobre a tela inteira, e o preso à janela.

use super::*;

const GRAD: &str = "linear-gradient(red,blue)";

/// Os degradês pintados: onde o ladrilho fica e o recorte.
fn gradients(t: &LayoutTree) -> Vec<(Rect, Rect)> {
    let of = |i: &DisplayItem| match i {
        DisplayItem::Gradient { rect, clip, .. } => Some((*rect, *clip)),
        _ => None,
    };
    t.items.iter().filter_map(of).collect()
}

#[test]
fn body_image_covers_the_canvas() {
    let css = format!("body{{margin:8px;background:{GRAD}}} p{{margin:0;height:84px}}");
    let t = lay("<p></p>", &css, 400.0);
    let g = gradients(&t);
    // Ladrilhos da altura do `<html>` (100px), repetidos pela tela toda.
    assert_eq!(g.len(), 6, "{g:?}");
    assert_eq!(g[0].0, Rect::new(0.0, 0.0, 400.0, 100.0));
    assert!(g.iter().all(|t| t.1 == Rect::new(0.0, 0.0, 400.0, 600.0)));
}

/// uol.com.br: o fundo hachurado do anúncio acabava no meio de uma linha.
#[test]
fn a_small_pattern_covers_the_whole_box() {
    let css = format!("body{{margin:0}} p{{margin:0;height:500px;background:{GRAD} 0 0/2px 2px}}");
    let t = lay("<p></p>", &css, 400.0);
    let tiles = t.items.iter().find_map(|i| match i {
        DisplayItem::Tiles(t) => Some(t),
        _ => None,
    });
    let tiles = tiles.expect("um item só");
    let whole = Rect::new(0.0, 0.0, 400.0, 500.0);
    assert_eq!((tiles.count, tiles.area()), ((200, 250), (whole, whole)));
}

#[test]
fn html_background_keeps_the_body_one_in_its_box() {
    let css = format!("html{{background:#eee}} body{{margin:8px;height:50px;background:{GRAD}}}");
    let t = lay("", &css, 400.0);
    assert_eq!(t.background, Color::rgb(0xee, 0xee, 0xee));
    let b = Rect::new(8.0, 8.0, 384.0, 50.0);
    assert_eq!(gradients(&t), [(b, b)]);
}

#[test]
fn canvas_color_does_not_erase_the_body_border() {
    let css = "body{margin:0;height:50px;background:rgba(0,0,0,.5);border:2px solid red}";
    let t = lay("", css, 400.0);
    // Meio preto sobre a tela branca.
    assert_eq!(t.background, Color::rgb(127, 127, 127));
    let border = |i: &DisplayItem| matches!(i, DisplayItem::Border { .. });
    assert_eq!(t.items.iter().filter(|i| border(i)).count(), 1);
    assert!(!t
        .items
        .iter()
        .any(|i| matches!(i, DisplayItem::Rect { .. })));
}

#[test]
fn fixed_attachment_follows_the_window() {
    let css = format!(
        "body{{margin:0;height:3000px}} div{{margin-top:700px;height:100px;background:{GRAD} fixed}}"
    );
    let t = lay("<div></div>", &css, 400.0);
    // O ladrilho é a janela; o recorte, a caixa do elemento.
    let window = Rect::new(0.0, 0.0, 400.0, 600.0);
    assert_eq!(gradients(&t)[0].0, window);
    let layer = t.items.iter().find_map(|i| match i {
        DisplayItem::PushLayer(l) if l.owner != 0 => Some(l),
        _ => None,
    });
    let layer = layer.expect("camada presa à janela");
    assert_eq!(layer.clip, Some(Rect::new(0.0, 700.0, 400.0, 100.0)));
    let pin = t
        .sticky
        .iter()
        .find(|s| s.pin)
        .expect("acompanha a rolagem");
    assert_eq!(pin.owner(), layer.owner);
}

#[test]
fn fixed_attachment_keeps_the_rounded_corners() {
    // Fora da janela no começo: a imagem só chega aos cantos ao rolar.
    let css = format!(
        "body{{margin:0;height:3000px}} \
         div{{margin-top:700px;height:100px;border-radius:20px;background:{GRAD} fixed}}"
    );
    let t = lay("<div></div>", &css, 400.0);
    let round = |i: &DisplayItem| matches!(i, DisplayItem::PushLayer(l) if l.round_clip.is_some());
    assert!(t.items.iter().any(round));
}
