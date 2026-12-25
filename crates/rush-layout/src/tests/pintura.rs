//! Degradês que se repetem e as caixas de `mask`.

use super::*;

fn gradient(css: &str) -> rush_gfx::Gradient {
    let css = format!("body{{margin:0}} div{{width:100px;height:100px;background:{css}}}");
    let t = lay("<div></div>", &css, 400.0);
    let of = |i: &DisplayItem| match i {
        DisplayItem::Gradient { gradient, .. } => Some((**gradient).clone()),
        _ => None,
    };
    t.items.iter().find_map(of).expect("degradê")
}

#[test]
fn repeating_gradient_keeps_the_period() {
    let g = gradient("repeating-linear-gradient(to right,red 0 10px,blue 10px 20px)");
    assert!(g.repeating);
    let (from, len) = g.period();
    assert!(
        from.abs() < 1e-6 && (len - 0.2).abs() < 1e-6,
        "{from} {len}"
    );
    // Uma volta do tamanho da linha não precisa se repetir.
    assert!(!gradient("repeating-linear-gradient(red,blue)").repeating);
    // Sem comprimento: a última cor.
    let g = gradient("repeating-linear-gradient(red 5px,blue 5px)");
    assert!(!g.repeating && g.stops.iter().all(|s| s.0 == Color::rgb(0, 0, 255)));
}

#[test]
fn mask_boxes_make_a_frame() {
    // A borda em degradê: a máscara tira a caixa de conteúdo.
    let css = "body{margin:0} div{width:80px;height:60px;padding:10px;background:red;
         mask:linear-gradient(#000 0 0) content-box,linear-gradient(#000 0 0);
         mask-composite:exclude}";
    let t = lay("<div></div>", css, 400.0);
    let mask = t.items.iter().find_map(|i| match i {
        DisplayItem::PushLayer(l) => l.mask.clone(),
        _ => None,
    });
    let mask = mask.expect("máscara");
    let mut clips: Vec<Rect> = mask.layers.iter().map(|l| l.clip).collect();
    clips.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(
        clips,
        [
            Rect::new(0.0, 0.0, 100.0, 80.0),
            Rect::new(10.0, 10.0, 80.0, 60.0)
        ]
    );
}

#[test]
fn natural_size_of_backgrounds_and_masks_follows_zoom() {
    let tile = |css: &str| {
        let pic = Picture {
            svg_meet: false,
            ratio_only: false,
            image: Arc::new(Image {
                width: 1,
                height: 1,
                px: vec![0xff00_ff00],
            }),
            width: 40.0,
            height: 10.0,
        };
        let css = format!("body{{margin:0}} div{{zoom:2;width:50px;height:50px;{css}}}");
        let doc = rush_html::parse("<div></div>");
        let ctx = StyleContext {
            viewport_w: 300.0,
            viewport_h: 300.0,
            dark: false,
        };
        let st = compute_styles(&doc, &[parse_stylesheet(&css)], &ctx);
        let images = Images::from([("i.png".into(), pic)]);
        let t = layout_with(&doc, &st, 300.0, 300.0, &Fixed, &images);
        let of = |i: &DisplayItem| match i {
            DisplayItem::Image { rect, .. } => Some(*rect),
            DisplayItem::PushLayer(l) => Some(l.mask.as_ref()?.layers[0].tiles[0]),
            _ => None,
        };
        t.items.iter().find_map(of).expect("um ladrilho")
    };
    let want = Rect::new(0.0, 0.0, 80.0, 20.0);
    assert_eq!(tile("background:url(i.png) no-repeat"), want);
    assert_eq!(tile("background:url(i.png) no-repeat fixed"), want);
    assert_eq!(tile("background:red;mask:url(i.png) no-repeat"), want);
}
