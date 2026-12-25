//! Num processo próprio: o alto contraste vale para o processo inteiro.

use rush_css::{parse_stylesheet, set_forced_colors};
use rush_gfx::Color;
use rush_style::{compute_styles, StyleContext};

#[test]
fn page_colors_give_way_to_the_palette() {
    let doc = rush_html::parse(
        "<body><p>x <a href=x>y</a></p><div>g</div><i>n</i><b>s</b><u>v</u><input disabled>",
    );
    let css = "p { color: #777; background: #eee; border: 1px solid transparent }
        a { color: red }
        div { background: linear-gradient(red, blue), url(x.png); box-shadow: 0 0 4px red }
        i { forced-color-adjust: none; color: #123456; background: #abcdef }
        b { color: highlighttext; background: highlight }
        u { background: rgba(255, 0, 0, 0.5) }";
    let run = || {
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        compute_styles(&doc, &[parse_stylesheet(css)], &ctx)
    };
    set_forced_colors(Some([
        0x000000, 0xffffff, 0xffff00, 0x111111, 0xeeeeee, 0x1aebff, 0x000001, 0x3ff23f,
    ]));
    let st = run();
    set_forced_colors(None);
    let hex = Color::hex;
    let root = doc.document_element().unwrap();
    let find = |tag: &str| {
        let mut all = doc.descendants(root);
        all.find(|n| doc.tag(*n) == Some(tag)).unwrap()
    };
    let of = |tag: &str| st.get(find(tag)).unwrap();

    assert_eq!((of("p").color, of("p").background), (hex(0xffffff), hex(0)));
    let edge = of("p").border_colors()[0];
    assert_eq!(edge, hex(0xffffff), "a borda transparente aparece");
    assert_eq!(of("a").color, hex(0xffff00));
    assert!(of("div").box_shadow.is_none());
    assert_eq!(of("i").color, hex(0x123456));
    assert_eq!(of("i").background, hex(0xabcdef));
    assert_eq!((of("b").color, of("b").background), (hex(1), hex(0x1aebff)));
    let veil = of("u").background;
    assert_eq!((veil.r, veil.g, veil.b), (0, 0, 0));
    assert!(veil.a > 120 && veil.a < 135, "o véu segue transparente");
    assert_eq!(of("input").color, hex(0x3ff23f));

    // Desligado, tudo volta ao que a página pediu.
    let st = run();
    assert_eq!(st.get(find("p")).unwrap().color, hex(0x777777));
}
