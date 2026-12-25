//! Traços, espaçamento, alinhamento da última linha e primeira letra.

use super::*;
use rush_gfx::Line;

const RESET: &str = "body,p{margin:0;font:20px/20px x}";
const RED: Color = Color::rgb(255, 0, 0);
const BLUE: Color = Color::rgb(0, 0, 255);

fn page(html: &str, css: &str, w: f32) -> LayoutTree {
    lay(html, &format!("{RESET}{css}"), w)
}

fn rects(t: &LayoutTree) -> Vec<(Rect, Color)> {
    let of = |i: &DisplayItem| match i {
        DisplayItem::Rect { rect, color } => Some((*rect, *color)),
        _ => None,
    };
    t.items.iter().filter_map(of).collect()
}

#[test]
fn decoration_keeps_the_origin_color_and_thickness() {
    let t = page(
        "<p>aa<b>bb</b></p>",
        "p{color:red;text-decoration:underline 3px;text-underline-offset:5px} b{color:blue}",
        400.0,
    );
    // Linha de base em 16px; o traço passa por todo o texto, em vermelho.
    let r = rects(&t);
    assert_eq!(r.len(), 2, "{r:?}");
    assert_eq!(r[0], (Rect::new(0.0, 21.0, 20.0, 3.0), RED));
    assert_eq!(r[1], (Rect::new(20.0, 21.0, 20.0, 3.0), RED));
}

#[test]
fn decoration_styles_and_overline() {
    let one = |css: &str| page("<p>aa</p>", &format!("p{{{css}}}"), 400.0);
    let t = one("text-decoration:underline double blue 2px");
    let r = rects(&t);
    assert_eq!(r.len(), 2);
    assert_eq!((r[1].0.y - r[0].0.y, r[0].1), (4.0, BLUE));
    // Por cima das letras (16px acima da linha de base).
    let t = one("text-decoration:overline;text-decoration-thickness:2px");
    assert_eq!(rects(&t)[0].0.bottom(), 0.0);
    for (name, want) in [("dotted", Line::Dotted), ("dashed", Line::Dashed)] {
        let t = one(&format!("text-decoration:line-through {name}"));
        let line = t.items.iter().find_map(|i| match i {
            DisplayItem::Border { lines, .. } => Some(lines[TOP]),
            _ => None,
        });
        assert_eq!(line, Some(want));
    }
    let t = one("text-decoration:underline wavy red");
    let wave = |i: &DisplayItem| matches!(i, DisplayItem::Image { .. });
    assert!(t.items.iter().any(wave));
}

#[test]
fn decoration_and_word_spacing_follow_zoom() {
    let t = page(
        "<div><p>a a</p></div>",
        "div{word-spacing:4px;text-underline-offset:5px} p{zoom:2;text-decoration:underline 3px}",
        400.0,
    );
    // Letras de 20px, espaço de 20 + 8, linha de base em 32px.
    assert_eq!(rects(&t)[0].0, Rect::new(0.0, 42.0, 68.0, 6.0));
}

#[test]
fn decoration_skips_atomic_boxes_and_covers_the_gaps() {
    let t = page(
        "<p>aa <i>bb</i> <u></u></p>",
        "p{text-decoration:underline} i{display:inline-block} u{display:none}",
        400.0,
    );
    let r = rects(&t);
    // Só "aa": o traço da caixa atômica não vem de fora.
    assert!(r.iter().all(|r| r.0.x < 30.0), "{r:?}");
    let t = page("<p>aa <b>bb</b></p>", "p{text-decoration:underline}", 400.0);
    let r = rects(&t);
    assert_eq!(r[0].0.right(), r[1].0.x, "sem buraco no espaço");
}

#[test]
fn wbr_opens_a_break() {
    let t = page("<p>aaaa<wbr>bbbb</p>", "", 60.0);
    let tx = texts(&t);
    assert_eq!(tx.len(), 2, "{tx:?}");
    assert_eq!((tx[1].0, tx[1].2.as_str()), (0.0, "bbbb"));
    // Cabendo, não quebra; com `nowrap`, nunca.
    let t = page("<p>aaaa<wbr>bbbb</p>", "", 90.0);
    assert!(texts(&t).iter().all(|t| t.1 == 16.0));
    let t = page("<p>aaaa<wbr>bbbb</p>", "p{white-space:nowrap}", 60.0);
    assert!(texts(&t).iter().all(|t| t.1 == 16.0));
}

#[test]
fn last_line_has_its_own_alignment() {
    let x = |css: &str| {
        let t = page("<p>aaaa bbbb cc</p>", css, 100.0);
        let last = texts(&t).pop().unwrap();
        (last.0, last.2)
    };
    assert_eq!(x("p{text-align-last:right}"), (80.0, "cc".into()));
    assert_eq!(x("p{text-align:right;text-align-last:left}").0, 0.0);
    assert_eq!(x("p{text-align:justify}").0, 0.0);
    // Justificada até a última.
    let t = page("<p>aa bb</p>", "p{text-align-last:justify}", 100.0);
    let end = texts(&t).last().unwrap().0;
    assert_eq!(end, 80.0);
}

#[test]
fn first_letter_has_its_own_style() {
    let css = "p::first-letter{font-size:40px;color:red} b{color:blue}";
    let t = page("<p> <b>“Era</b> uma vez</p>", css, 400.0);
    let first = t.items.iter().find_map(|i| match i {
        DisplayItem::Text {
            text, font, color, ..
        } => Some((text.to_string(), font.size, *color)),
        _ => None,
    });
    assert_eq!(first, Some(("“E".into(), 40.0, RED)));
    let tx = texts(&t);
    assert_eq!(tx[1], (40.0, tx[0].1, "ra".into()));
    // As origens apontam para o texto do documento.
    let got = sources("<p>“Era</p>", "p::first-letter{color:red}", 400.0);
    assert_eq!(got, ["“E<0+4=0+4>", "ra<0+2=4+2>"]);
    // Flutuante: a capitular, com o texto ao lado.
    let css = "p::first-letter{float:left;font-size:40px;line-height:40px}";
    let t = page("<p>Era uma vez</p>", css, 60.0);
    let tx = texts(&t);
    let at: Vec<f32> = tx.iter().filter(|t| t.2 != "E").map(|t| t.0).collect();
    assert_eq!(at[0], 20.0, "{tx:?}");
    assert_eq!(*at.last().unwrap(), 0.0, "{tx:?}");
}

#[test]
fn word_spacing_widens_the_spaces() {
    let t = page("<p>aa bb</p>", "p{word-spacing:6px}", 400.0);
    let tx = texts(&t);
    assert_eq!(tx.len(), 1, "{tx:?}");
    let ps = page("<p>aa <b>bb</b></p>", "p{word-spacing:6px}", 400.0);
    assert_eq!(texts(&ps)[1].0, 36.0);
}

/// GitHub: o rótulo mora dentro do campo e o texto de exemplo só aparece com
/// o foco (`::placeholder { opacity: 0 }`).
#[test]
fn placeholder_has_its_own_opacity_and_font() {
    let hint = |css: &str| {
        let t = page("<input placeholder=abc>", css, 400.0);
        t.items.iter().find_map(|i| match i {
            DisplayItem::Text { font, color, .. } => Some((font.size, color.a)),
            _ => None,
        })
    };
    assert_eq!(hint("input::placeholder{opacity:0}"), None);
    assert_eq!(
        hint("input{font-size:20px} input::placeholder{color:#000;opacity:.6;font-size:10px}"),
        Some((10.0, 153))
    );
}

/// react.dev: `padding` alto num campo baixo cortava a palavra ao meio.
#[test]
fn a_field_shows_its_text_over_the_padding() {
    let css = "body{margin:0} input{box-sizing:border-box;height:40px;padding:16px;border:0}";
    let t = lay("<input value=gato>", css, 300.0);
    let cut = |i: &DisplayItem| matches!(i, DisplayItem::Clip(Some(_)));
    assert!(!t.items.iter().any(cut), "{:?}", t.items);
}
