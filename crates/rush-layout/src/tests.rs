use super::*;
use rush_css::parse_stylesheet;
use rush_gfx::LineMetrics;
use rush_style::{compute_styles, StyleContext};

mod canvas;
mod grid;
mod pintura;
mod sticky;
mod texto;

/// Fonte monoespaçada fictícia: cada caractere mede metade do tamanho.
struct Fixed;

impl TextMeasurer for Fixed {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        text.chars().count() as f32 * (font.size * 0.5 + font.letter_spacing)
            + text.matches(' ').count() as f32 * font.word_spacing
    }

    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: font.size * 0.8,
            descent: font.size * 0.2,
            line_gap: 0.0,
        }
    }
}

fn lay(html: &str, css: &str, w: f32) -> LayoutTree {
    let doc = rush_html::parse(html);
    let sheets = vec![parse_stylesheet(css)];
    let ctx = StyleContext {
        viewport_w: w,
        viewport_h: 600.0,
        dark: false,
    };
    let st = compute_styles(&doc, &sheets, &ctx);
    layout(&doc, &st, w, 600.0, &Fixed)
}

fn texts(t: &LayoutTree) -> Vec<(f32, f32, String)> {
    t.items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Text {
                x, baseline, text, ..
            } => Some((*x, *baseline, text.to_string())),
            _ => None,
        })
        .collect()
}

#[test]
fn wraps_text_into_lines() {
    // 16px → 8px por caractere; largura útil 100px = 12 caracteres.
    let t = lay(
        "<p>aaaa bbbb cccc dddd</p>",
        "body { margin: 0 } p { margin: 0 }",
        100.0,
    );
    let tx = texts(&t);
    assert_eq!(tx.len(), 2, "{tx:?}");
    assert_eq!(tx[0].2, "aaaa bbbb");
    assert_eq!(tx[1].2, "cccc dddd");
    assert!(tx[1].1 > tx[0].1, "segunda linha fica abaixo");
}

#[test]
fn collapses_whitespace_across_elements() {
    let t = lay(
        "<p>um   <b>dois</b>\n  tres</p>",
        "body{margin:0} p{margin:0}",
        800.0,
    );
    let tx = texts(&t);
    let all: Vec<&str> = tx.iter().map(|t| t.2.as_str()).collect();
    assert_eq!(all, ["um", "dois", "tres"]);
    // "um " = 3 chars → "dois" começa em x = 24.
    assert_eq!(tx[1].0, 24.0);
}

#[test]
fn margins_collapse_between_siblings() {
    let t = lay(
        "<div id=a></div><div id=b></div>",
        "body{margin:0} div{height:10px; margin: 20px 0; background: red}",
        300.0,
    );
    let rects: Vec<Rect> = t
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Rect { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(rects.len(), 2);
    assert_eq!(rects[0].y, 20.0);
    assert_eq!(rects[1].y, 50.0, "20px colapsado entre os dois, não 40px");
}

#[test]
fn centered_block_with_auto_margins() {
    let t = lay(
        "<div></div>",
        "body{margin:0} div{width:100px;height:5px;margin:0 auto;background:blue}",
        500.0,
    );
    match &t.items[0] {
        DisplayItem::Rect { rect, .. } => assert_eq!(rect.x, 200.0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn links_are_clickable() {
    let t = lay(
        "<p><a href='/x'>link</a></p>",
        "body{margin:0} p{margin:0}",
        400.0,
    );
    assert_eq!(t.link_at(5.0, 5.0), Some("/x"));
    assert_eq!(t.link_at(300.0, 5.0), None);
}

#[test]
fn list_markers_and_numbers() {
    let t = lay("<ol><li>a<li>b</ol>", "", 400.0);
    let tx = texts(&t);
    assert!(tx.iter().any(|t| t.2 == "1."));
    assert!(tx.iter().any(|t| t.2 == "2."));
}

#[test]
fn table_columns_align() {
    let t = lay(
        "<table><tr><td>a</td><td>bbbbbbbb</td></tr><tr><td>cccc</td><td>d</td></tr></table>",
        "body{margin:0} td{padding:0}",
        800.0,
    );
    let tx = texts(&t);
    let b = tx.iter().find(|t| t.2 == "bbbbbbbb").unwrap();
    let d = tx.iter().find(|t| t.2 == "d").unwrap();
    assert_eq!(b.0, d.0, "segunda coluna alinhada entre as linhas");
}

#[test]
fn flex_row_places_items_side_by_side() {
    let t = lay(
        "<nav><a href=a>um</a><a href=b>dois</a></nav>",
        "body{margin:0} nav{display:flex; gap:10px}",
        800.0,
    );
    let tx = texts(&t);
    assert_eq!(tx.len(), 2);
    assert_eq!(tx[0].1, tx[1].1, "mesma linha");
    assert_eq!(tx[1].0, 16.0 + 10.0);
}

#[test]
fn display_none_and_pre() {
    let t = lay(
        "<p style='display:none'>x</p><pre>a  b\nc</pre>",
        "body{margin:0}",
        800.0,
    );
    let tx = texts(&t);
    let all: Vec<&str> = tx.iter().map(|t| t.2.as_str()).collect();
    assert_eq!(all, ["a  b", "c"]);
}

#[test]
fn center_element_centers_narrow_table_but_not_cell_text_in_quirks() {
    // Sem doctype (como o Hacker News): modo de compatibilidade.
    let t = lay(
        "<center><table width='50%' bgcolor='#00f'><tr><td>ab</td></tr></table></center>",
        "body{margin:0} table{border-spacing:0} td{padding:0}",
        400.0,
    );
    let bg = t.items.iter().find_map(|i| match i {
        DisplayItem::Rect { rect, .. } => Some(*rect),
        _ => None,
    });
    assert_eq!(bg.map(|r| (r.x, r.w)), Some((100.0, 200.0)));
    let tx = texts(&t);
    assert_eq!(
        tx[0].0, 100.0,
        "texto da célula alinhado à esquerda: {tx:?}"
    );
}

#[test]
fn inline_margins_and_padding_push_neighbors() {
    // 16px → 8px por caractere. "ab" ocupa 16px; margin-right 5 + padding 3+3.
    let t = lay(
        "<p><b>ab</b><i>cd</i></p>",
        "body{margin:0} p{margin:0} b{margin-right:5px;padding:0 3px;font-weight:normal}",
        400.0,
    );
    let tx = texts(&t);
    let cd = tx.iter().find(|t| t.2 == "cd").expect("cd");
    let ab = tx.iter().find(|t| t.2 == "ab").expect("ab");
    assert_eq!(ab.0, 3.0);
    assert_eq!(cd.0, 3.0 + 16.0 + 3.0 + 5.0);
}

#[test]
fn nbsp_is_not_collapsible_whitespace() {
    let t = lay("<p>a\u{a0}\u{a0}b</p>", "body{margin:0} p{margin:0}", 400.0);
    let tx = texts(&t);
    assert_eq!(tx.len(), 1, "{tx:?}");
    assert_eq!(tx[0].2, "a\u{a0}\u{a0}b");
}

fn layer_balance(items: &[DisplayItem]) -> (usize, i32) {
    let (mut pushes, mut depth, mut min) = (0, 0i32, 0i32);
    for i in items {
        match i {
            DisplayItem::PushLayer(_) => {
                pushes += 1;
                depth += 1;
            }
            DisplayItem::PopLayer => depth -= 1,
            _ => {}
        }
        min = min.min(depth);
    }
    assert!(min >= 0, "PopLayer sem PushLayer");
    (pushes, depth)
}

fn layers(items: &[DisplayItem]) -> Vec<&Layer> {
    items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::PushLayer(l) => Some(&**l),
            _ => None,
        })
        .collect()
}

#[test]
fn tailwind_shadow_composition_emits_box_shadows() {
    // Tailwind v4: `--tw-*` com enchimentos `0 0 #0000` em `*`.
    let css = "body{margin:0} * { --tw-shadow: 0 0 #0000; --tw-ring-shadow: 0 0 #0000; --tw-inset-shadow: 0 0 #0000 }
        .card { width: 100px; height: 50px; background: white; border-radius: 8px;
          --tw-shadow: 0 10px 15px -3px var(--tw-shadow-color, rgb(0 0 0 / 0.1)), 0 4px 6px -4px var(--tw-shadow-color, rgb(0 0 0 / 0.1));
          box-shadow: var(--tw-inset-shadow), var(--tw-ring-shadow), var(--tw-shadow) }";
    let t = lay("<div class=card></div>", css, 400.0);
    let shadows: Vec<(usize, &Shadow)> = t
        .items
        .iter()
        .enumerate()
        .filter_map(|(i, d)| match d {
            DisplayItem::BoxShadow { shadow, radii, .. } => {
                assert_eq!(radii.as_uniform(), Some(8.0));
                Some((i, shadow))
            }
            _ => None,
        })
        .collect();
    assert_eq!(shadows.len(), 2, "{:?}", t.items);
    // A primeira sombra da lista pinta por último (fica por cima).
    assert_eq!(shadows[0].1.y, 4.0);
    assert_eq!(shadows[1].1.y, 10.0);
    let bg = t
        .items
        .iter()
        .position(|d| matches!(d, DisplayItem::RoundRect { .. }))
        .unwrap();
    assert!(
        shadows.iter().all(|(i, _)| *i < bg),
        "sombras externas sob o fundo"
    );
}

#[test]
fn rotate_creates_layer_and_translate_does_not() {
    let t = lay(
        "<div id=a>x</div><div id=b>y</div>",
        "body{margin:0} div{width:100px;height:20px;background:red} #a{transform:rotate(45deg)} #b{translate: 10px 0}",
        400.0,
    );
    let (pushes, depth) = layer_balance(&t.items);
    assert_eq!((pushes, depth), (1, 0));
    let l = layers(&t.items)[0];
    let m = l.transform.expect("matriz");
    // Gira em torno do centro da caixa (50, 10).
    let (cx, cy) = m.apply(50.0, 10.0);
    assert!((cx - 50.0).abs() < 1e-3 && (cy - 10.0).abs() < 1e-3);
    let b = l.bounds;
    assert!(b.x <= 0.0 && b.y <= 0.0 && b.right() >= 100.0 && b.bottom() >= 20.0);
    // #b só deslocado, sem camada.
    let b = t
        .items
        .iter()
        .rev()
        .find_map(|d| match d {
            DisplayItem::Rect { rect, .. } => Some(*rect),
            _ => None,
        })
        .unwrap();
    assert_eq!((b.x, b.y), (10.0, 20.0));
}

#[test]
fn opacity_groups_and_folding() {
    let t = lay(
        "<div id=a><p>um</p><p>dois</p></div><div id=b>só</div><div id=c>nada</div>",
        "body{margin:0} p{margin:0} #a{opacity:.5;background:blue} #b{opacity:.5} #c{opacity:0}",
        400.0,
    );
    let (pushes, depth) = layer_balance(&t.items);
    assert_eq!(depth, 0);
    assert_eq!(
        pushes, 1,
        "só #a vira grupo: #b tem um item, #c é invisível"
    );
    assert_eq!(layers(&t.items)[0].opacity, 0.5);
    let tx = texts(&t);
    assert!(tx.iter().all(|t| t.2 != "nada"));
    let so = t.items.iter().find_map(|d| match d {
        DisplayItem::Text { text, color, .. } if &**text == "só" => Some(*color),
        _ => None,
    });
    assert_eq!(so.map(|c| c.a), Some(128), "item único esmaecido direto");
}

#[test]
fn filters_backdrop_and_text_shadow_layers() {
    let t = lay(
        "<nav>menu</nav><h1>Título</h1><img id=i>",
        "body{margin:0} nav{height:40px;backdrop-filter:blur(12px);background:rgb(0 0 0 / .5)}
         h1{margin:0;text-shadow:0 2px 4px black, 1px 1px red} img{width:10px;height:10px;display:block;filter:grayscale(1)}",
        400.0,
    );
    let (_, depth) = layer_balance(&t.items);
    assert_eq!(depth, 0);
    let ls = layers(&t.items);
    let nav = ls.iter().find(|l| !l.backdrop.is_empty()).expect("vidro");
    assert_eq!(nav.backdrop_rect, Rect::new(0.0, 0.0, 400.0, 40.0));
    assert!(
        ls.iter()
            .any(|l| l.filters == [rush_gfx::Filter::Blur(2.0)]),
        "sombra de texto desfocada"
    );
    // Sombra nítida: texto vermelho deslocado, antes do texto principal.
    let tx: Vec<_> = t
        .items
        .iter()
        .filter_map(|d| match d {
            DisplayItem::Text { text, color, x, .. } if &**text == "Título" => Some((*color, *x)),
            _ => None,
        })
        .collect();
    assert_eq!(tx.len(), 3);
    assert_eq!(
        tx[0],
        (Color::rgb(255, 0, 0), 1.0),
        "a última sombra pinta primeiro"
    );
    assert_eq!(tx[2].0, Color::BLACK);
}

#[test]
fn transformed_parent_contains_fixed_and_clips_apply_outside() {
    let t = lay(
        "<div id=o><div id=r><span id=f>x</span></div></div>",
        "body{margin:0} #o{overflow:hidden;width:50px;height:50px} #r{transform:rotate(10deg);height:30px}
         #f{position:fixed;top:5px;left:5px}",
        400.0,
    );
    assert!(t.fixed.is_empty(), "fixed sob transform rola com a página");
    let (_, depth) = layer_balance(&t.items);
    assert_eq!(depth, 0);
    let l = layers(&t.items)[0];
    assert_eq!(
        l.clip,
        Some(Rect::new(0.0, 0.0, 50.0, 50.0)),
        "recorte do pai vale fora da rotação"
    );
}

#[test]
fn text_wrap_balance_evens_lines() {
    // 8px por caractere, 200px = 25 caracteres. Sem balance: 25 + 5.
    let html = "<p>aaaa bbbb cccc dddd eeee ffff</p>";
    let t = lay(html, "body{margin:0} p{margin:0}", 200.0);
    let tx = texts(&t);
    assert_eq!(tx[0].2, "aaaa bbbb cccc dddd eeee");
    let t = lay(
        html,
        "body{margin:0} p{margin:0; text-wrap: balance}",
        200.0,
    );
    let tx = texts(&t);
    assert_eq!(tx.len(), 2, "{tx:?}");
    assert_eq!(tx[0].2, "aaaa bbbb cccc");
    assert_eq!(tx[1].2, "dddd eeee ffff");
}

#[test]
fn letter_spacing_widens_text() {
    let t = lay(
        "<p>ab <b>cd</b></p>",
        "body{margin:0} p{margin:0; letter-spacing: 0.25em}",
        800.0,
    );
    let tx = texts(&t);
    // Cada caractere: 8px + 4px. "ab " = 3 caracteres → 36px.
    assert_eq!(tx[1].0, 36.0, "{tx:?}");
}

#[test]
fn grid_auto_row_stretches_in_flexed_container() {
    // Herói do atlastreino: seção flex coluna com min-height; grid flex-1
    // com uma linha auto e items-center → conteúdo centralizado na vertical.
    let t = lay(
        "<section><div class=g><p>oi</p></div></section>",
        "body{margin:0} p{margin:0} section{display:flex; flex-direction:column; min-height:400px} \
         .g{display:grid; flex:1; align-items:center}",
        800.0,
    );
    let tx = texts(&t);
    assert!(tx[0].1 > 180.0 && tx[0].1 < 220.0, "{tx:?}");
}

/// Retângulos de fundo com a cor `c` (Rect ou RoundRect).
fn fills(t: &LayoutTree, c: Color) -> Vec<Rect> {
    t.items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Rect { rect, color } | DisplayItem::RoundRect { rect, color, .. }
                if *color == c =>
            {
                Some(*rect)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn per_corner_and_elliptical_radii() {
    let t = lay(
        "<div class=a></div><div class=b></div>",
        "body{margin:0} .a{width:40px; height:20px; background:red; border-radius:10px 0 / 5px 0} \
         .b{width:40px; height:20px; background:blue; border-top-left-radius:8px; \
            border-top-right-radius:8px; border:2px solid red; border-right-color:green}",
        400.0,
    );
    let radii: Vec<Radii> = t
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::RoundRect { radii, .. } => Some(*radii),
            _ => None,
        })
        .collect();
    assert_eq!(radii[0].x, [10.0, 0.0, 10.0, 0.0]);
    assert_eq!(radii[0].y, [5.0, 0.0, 5.0, 0.0]);
    assert_eq!(radii[1].x, [8.0, 8.0, 0.0, 0.0]);
    // Lados de cores diferentes com cantos: `Border` com raios.
    let border = t.items.iter().find_map(|i| match i {
        DisplayItem::Border { radii, colors, .. } => Some((*radii, *colors)),
        _ => None,
    });
    let (r, c) = border.expect("borda");
    assert_eq!(r.x[0], 8.0);
    assert_eq!(c[1], Color::rgb(0, 128, 0));
}

#[test]
fn rounded_overflow_clips_content_in_a_layer() {
    let css = "body{margin:0} .c{width:100px; height:50px; overflow:hidden; border-radius:12px} \
               .full{height:50px; background:blue} .mid{margin:20px; height:10px; background:blue}";
    // Conteúdo chega aos cantos: camada com recorte arredondado.
    let t = lay("<div class=c><div class=full></div></div>", css, 400.0);
    let l = layers(&t.items);
    assert_eq!(l.len(), 1, "{:?}", t.items);
    let (r, radii) = l[0].round_clip.expect("recorte arredondado");
    assert_eq!(r, Rect::new(0.0, 0.0, 100.0, 50.0));
    assert_eq!(radii.as_uniform(), Some(12.0));
    // Conteúdo só no miolo: a camada some e fica o recorte retangular.
    let t = lay("<div class=c><div class=mid></div></div>", css, 400.0);
    assert!(layers(&t.items).is_empty(), "{:?}", t.items);
}

#[test]
fn script_built_tree_paints_parent_background_under_children() {
    // Como no React: os filhos são criados (ids menores) antes do pai. A
    // ordem de pintura segue a árvore, não os ids: o fundo da seção fica
    // sob o conteúdo da camada de recorte arredondado.
    let mut doc = rush_html::parse("<body></body>");
    let body = doc.body().expect("body");
    let glow = doc.create_element("div");
    doc.set_attr(glow, "class", "glow");
    let text = doc.create_element("div");
    doc.set_attr(text, "class", "txt");
    doc.append_text(text, "oi");
    let sec = doc.create_element("section");
    doc.set_attr(sec, "class", "sec");
    doc.append(sec, glow);
    doc.append(sec, text);
    doc.append(body, sec);
    assert!(glow.0 < sec.0 && text.0 < sec.0);
    let css = "body{margin:0} .sec{position:relative; overflow:hidden; border-radius:24px;                background:rgb(1,2,3); height:100px}                .glow{position:absolute; left:-20px; top:-20px; width:80px; height:80px;                background:red} .txt{position:relative}";
    let sheets = vec![parse_stylesheet(css)];
    let ctx = StyleContext {
        viewport_w: 400.0,
        viewport_h: 600.0,
        dark: false,
    };
    let st = compute_styles(&doc, &sheets, &ctx);
    let t = layout(&doc, &st, 400.0, 600.0, &Fixed);
    let bg = t
        .items
        .iter()
        .position(
            |i| matches!(i, DisplayItem::RoundRect { color, .. } if *color == Color::rgb(1, 2, 3)),
        )
        .expect("fundo da seção");
    let layer = t
        .items
        .iter()
        .position(|i| matches!(i, DisplayItem::PushLayer(l) if l.round_clip.is_some()))
        .expect("camada de recorte");
    assert!(bg < layer, "fundo depois do conteúdo: {:?}", t.items);
}

#[test]
fn blend_mode_makes_a_layer_and_isolation_alone_does_not() {
    let t = lay(
        "<div class=i><div class=b></div></div>",
        "body{margin:0} .i{isolation:isolate} .b{height:10px; background:red; mix-blend-mode:multiply}",
        400.0,
    );
    let l = layers(&t.items);
    assert_eq!(
        l.len(),
        2,
        "grupo isolado + camada que mistura: {:?}",
        t.items
    );
    assert_eq!(l[1].blend, Blend::Multiply);
    let t = lay(
        "<div class=i><div class=b></div></div>",
        "body{margin:0} .i{isolation:isolate} .b{height:10px; background:red}",
        400.0,
    );
    assert!(
        layers(&t.items).is_empty(),
        "isolation sem mistura não custa camada"
    );
}

/// Sem `viewBox`, uma unidade do desenho é um px CSS, qualquer que seja o
/// tamanho da caixa (o texto do botão da stripe.com saía pela metade).
#[test]
fn svg_without_a_viewbox_uses_css_pixels() {
    for attrs in ["", "width=30 height=30"] {
        let t = lay(
            &format!("<svg {attrs}><rect width=50 height=10 fill=red></rect></svg>"),
            "body{margin:0} svg{display:block;width:100px;height:20px}",
            400.0,
        );
        let [DisplayItem::Image { image, .. }] = &t.items[..] else {
            panic!("{:?}", t.items);
        };
        let row = |x: u32| image.px[(5 * image.width + x) as usize] >> 24;
        let edge = image.width / 2;
        assert_eq!((row(edge - 2), row(edge + 2)), (255, 0), "{attrs}");
    }
}

#[test]
fn svg_without_a_viewbox_follows_zoom() {
    // As duas caixas têm 100px; a unidade da segunda vale o dobro.
    let t = lay(
        "<svg><rect width=25 height=10 fill=red></rect></svg>\
         <svg id=z><rect width=25 height=10 fill=red></rect></svg>",
        "body{margin:0} svg{display:block;width:100px;height:20px}\
         #z{zoom:2;width:50px;height:10px}",
        400.0,
    );
    let ends: Vec<_> = t
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Image { image, .. } => {
                let row = image.px[..image.width as usize].iter();
                Some(row.filter(|p| **p >> 24 == 255).count() as u32 * 100 / image.width)
            }
            _ => None,
        })
        .collect();
    assert_eq!(ends, [25, 50]);
}

/// SVGs grandes que passam do teto do cache, mas estão na página: o layout
/// seguinte usa os mesmos pixels em vez de desenhar tudo de novo.
#[test]
fn shown_svgs_stay_in_the_cache() {
    let svgs: String = (0..6)
        .map(|i| {
            format!(
                "<svg width=900 height=700><rect x={i} width=90 height=50 fill=red></rect></svg>"
            )
        })
        .collect();
    let (first, second) = (lay(&svgs, "", 1000.0), lay(&svgs, "", 1000.0));
    let pixels = |t: &LayoutTree| -> Vec<std::sync::Arc<rush_gfx::Image>> {
        let img = |it: &DisplayItem| match it {
            DisplayItem::Image { image, .. } => Some(image.clone()),
            _ => None,
        };
        t.items.iter().filter_map(img).collect()
    };
    let (a, b) = (pixels(&first), pixels(&second));
    assert_eq!(a.len(), 6);
    assert!(a.iter().zip(&b).all(|(a, b)| std::sync::Arc::ptr_eq(a, b)));
}

#[test]
fn floats_shorten_lines_and_stack() {
    // Linhas de 16px; o flutuante de 40px encurta as três primeiras.
    let t = lay(
        "<div class=f></div><div class=r></div>\
         <p>aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj</p>",
        "body{margin:0} p{margin:0} .f{float:left; width:50px; height:40px; background:red} \
         .r{float:right; width:20px; height:10px; background:blue}",
        170.0,
    );
    assert_eq!(
        fills(&t, Color::rgb(255, 0, 0)),
        [Rect::new(0.0, 0.0, 50.0, 40.0)]
    );
    assert_eq!(
        fills(&t, Color::rgb(0, 0, 255)),
        [Rect::new(150.0, 0.0, 20.0, 10.0)]
    );
    let tx = texts(&t);
    // Primeira linha entre os dois flutuantes (100px = 12 caracteres).
    assert_eq!((tx[0].0, tx[0].2.as_str()), (50.0, "aaaa bbbb"), "{tx:?}");
    // Depois do azul a linha vai até a borda direita (120px = 15 caracteres).
    assert_eq!(
        (tx[1].0, tx[1].2.as_str()),
        (50.0, "cccc dddd eeee"),
        "{tx:?}"
    );
    // Abaixo do vermelho, largura toda (170px = 21 caracteres).
    let last = tx.last().unwrap();
    assert_eq!(last.0, 0.0, "{tx:?}");
}

#[test]
fn clear_and_block_formatting_contexts() {
    let css = "body{margin:0} .f{float:left; width:50px; height:40px; background:red} \
               .c{clear:left; height:5px; background:green} \
               .o{overflow:hidden; height:10px; background:blue} \
               .w{display:flow-root; background:yellow}";
    let t = lay("<div class=f></div><div class=c></div>", css, 200.0);
    assert_eq!(fills(&t, Color::rgb(0, 128, 0))[0].y, 40.0, "clear desce");
    // Raiz de BFC fica ao lado do flutuante, sem passar por baixo.
    let t = lay("<div class=f></div><div class=o></div>", css, 200.0);
    assert_eq!(
        fills(&t, Color::rgb(0, 0, 255)),
        [Rect::new(50.0, 0.0, 150.0, 10.0)]
    );
    // flow-root contém o flutuante: altura 40.
    let t = lay("<div class=w><div class=f></div></div>", css, 200.0);
    assert_eq!(fills(&t, Color::rgb(255, 255, 0))[0].h, 40.0);
}

#[test]
fn floats_count_in_intrinsic_width() {
    // Contêiner inline-block com um flutuante e texto: max-content soma os dois.
    let t = lay(
        "<div class=ib><div class=f></div>abcd</div>",
        "body{margin:0} .ib{display:inline-block; background:blue} \
         .f{float:left; width:30px; height:10px}",
        400.0,
    );
    assert_eq!(fills(&t, Color::rgb(0, 0, 255))[0].w, 30.0 + 32.0);
}

#[test]
fn links_follow_transforms() {
    let t = lay(
        "<a href=/x></a>",
        "body{margin:0} a{display:block; width:100px; height:20px; transform:rotate(90deg)}",
        400.0,
    );
    let r = t.links[0].rect;
    assert!(
        (r.w - 20.0).abs() < 0.01 && (r.h - 100.0).abs() < 0.01,
        "{r:?}"
    );
    assert!(
        (r.x - 40.0).abs() < 0.01 && (r.y + 40.0).abs() < 0.01,
        "{r:?}"
    );
}

#[test]
fn max_content_keeps_space_between_text_nodes() {
    // "Série <!-- -->1" (React): dois nós de texto; o espaço entre eles conta
    // na largura intrínseca e o item flex não quebra linha.
    let t = lay(
        "<div class=f><span>ab <!-- -->1</span><span>x</span></div>",
        "body{margin:0} .f{display:flex; justify-content:space-between; width:200px}",
        400.0,
    );
    let tx = texts(&t);
    assert_eq!(tx[0].2, "ab 1", "{tx:?}");
    assert_eq!(tx[0].1, tx[1].1, "mesma linha: {tx:?}");
}

#[test]
fn unicode_linebreak_wraps_cjk_and_hyphens() {
    // Largura fixa (16px ~ 2 chars no medidor sintético): "你好世界" quebra
    // entre ideogramas sem precisar de espaços.
    let t = lay("你好世界", "body{margin:0; font-size:16px}", 20.0);
    let tx = texts(&t);
    assert!(tx.len() >= 2, "esperava quebra CJK: {tx:?}");
    assert_ne!(tx[0].1, tx[1].1, "linhas diferentes: {tx:?}");

    // Quebra após hífen (UAX #14 BA/HY) quando a palavra composta não cabe.
    let t = lay("alpha-beta", "body{margin:0; font-size:16px}", 50.0);
    let tx = texts(&t);
    assert_eq!(tx.len(), 2, "{tx:?}");
    assert_eq!(tx[0].2, "alpha-");
    assert_eq!(tx[1].2, "beta");
}

#[test]
fn bidi_reorders_mixed_ltr_rtl_and_arabic_words() {
    // Parágrafo LTR com trecho hebraico e duas palavras hebraicas em RTL.
    let t = lay(
        "<p>Olá שלום mundo</p><p dir='rtl' style='direction:rtl'>אב גד</p>",
        "body{margin:0}",
        400.0,
    );
    let tx = texts(&t);
    assert_eq!(tx[0].2, "Olá ");
    assert_eq!(tx[1].2, "שלום");
    assert_eq!(tx[2].2, " mundo");
    assert!(tx[0].0 < tx[1].0 && tx[1].0 < tx[2].0, "{tx:?}");

    // Na segunda linha ("אב גד" com direction:rtl), "גד" fica à esquerda de "אב".
    let line2: Vec<_> = tx[3..].iter().filter(|x| x.2.trim() != "").collect();
    assert_eq!(line2.len(), 2, "{tx:?}");
    assert_eq!(line2[0].2, "גד");
    assert_eq!(line2[1].2, "אב");
    assert!(line2[0].0 < line2[1].0, "{line2:?}");
}

#[test]
fn sticky_and_overflow_scroll_clamp_correctly() {
    let sheet = [parse_stylesheet("body{margin:0}")];
    // Sticky preso a top: 10px num contêiner de 300px, rolado para y = 80 e y = 500.
    let doc = rush_html::parse(
        "<div style='height:300px'><div style='position:sticky; top:10px; height:40px'>s</div></div>",
    );
    let styles = compute_styles(
        &doc,
        &sheet,
        &StyleContext {
            viewport_w: 200.0,
            viewport_h: 100.0,
            dark: false,
        },
    );
    let tree = crate::layout_with_scrolls(
        &doc,
        &styles,
        200.0,
        100.0,
        &Fixed,
        &Images::new(),
        [0.0, 0.0],
        &rush_dom::NodeMap::default(),
    );
    assert_eq!(tree.sticky.len(), 1);
    let off = |y: f32| {
        let view = Rect::new(0.0, y, 200.0, 100.0);
        crate::sticky::offsets(&tree.sticky, view, &|_| [0.0; 2])[0]
    };
    assert_eq!(off(0.0), (0.0, 10.0));
    assert_eq!(off(80.0), (0.0, 90.0));
    // Clampado no limite inferior do contêiner (bounds.bottom() - rect.h = 300 - 40 = 260).
    assert_eq!(off(500.0), (0.0, 260.0));

    // Caixa com overflow:auto desloca o conteúdo interno quando há box_scroll.
    let sdoc = rush_html::parse(
        "<div id=sc style='height:50px; overflow:auto'><div style='height:120px; background:red'></div></div>",
    );
    let sstyles = compute_styles(
        &sdoc,
        &sheet,
        &StyleContext {
            viewport_w: 200.0,
            viewport_h: 200.0,
            dark: false,
        },
    );
    let sc_id = sdoc
        .descendants(NodeId::ROOT)
        .find(|&n| sdoc.element(n).and_then(|e| e.attr("id")) == Some("sc"))
        .unwrap();
    let mut bscroll = rush_dom::NodeMap::default();
    bscroll.insert(sc_id, [0.0, 30.0]);
    let stree = crate::layout_with_scrolls(
        &sdoc,
        &sstyles,
        200.0,
        200.0,
        &Fixed,
        &Images::new(),
        [0.0, 0.0],
        &bscroll,
    );
    assert_eq!(stree.scrolls.len(), 1);
    assert_eq!(stree.scrolls[0].max[1], 70.0);
    assert_eq!(stree.scrolls[0].scroll[1], 30.0);
    assert_eq!(fills(&stree, Color::rgb(255, 0, 0))[0].y, -30.0);
}

#[test]
fn grid_justify_items_and_area_overlap() {
    // justify-items: center + justify-self: end shrink auto-width items and align horizontally.
    let tree = lay(
        r#"<div style="display:grid; grid-template-columns: 200px; justify-items: center">
            <div style="height:20px; background:red">ab</div>
            <div style="justify-self:end; height:20px; background:blue">cd</div>
        </div>"#,
        "body { margin: 0 }",
        400.0,
    );
    let r = fills(&tree, Color::rgb(255, 0, 0))[0];
    let b = fills(&tree, Color::rgb(0, 0, 255))[0];
    assert!(r.w < 200.0 && r.w > 0.0, "auto-width item shrinks: {}", r.w);
    assert!(
        (r.x - (200.0 - r.w) / 2.0).abs() < 0.1,
        "centered x={}, w={}",
        r.x,
        r.w
    );
    assert!(
        (b.x - (200.0 - b.w)).abs() < 0.1,
        "end-aligned x={}, w={}",
        b.x,
        b.w
    );

    // grid-area: 1/1 places multiple items in the same cell (0, 0) instead of stacking rows.
    let tree2 = lay(
        r#"<div style="display:grid; grid-template-columns: 100px 100px">
            <div style="grid-area:1/1; height:20px; background:red"></div>
            <div style="grid-area:1/1; height:20px; background:green"></div>
            <div style="height:20px; background:blue"></div>
        </div>"#,
        "body { margin: 0 }",
        400.0,
    );
    let r2 = fills(&tree2, Color::rgb(255, 0, 0))[0];
    let g2 = fills(&tree2, Color::rgb(0, 128, 0))[0];
    let b2 = fills(&tree2, Color::rgb(0, 0, 255))[0];
    assert_eq!((r2.x, r2.y), (0.0, 0.0));
    assert_eq!((g2.x, g2.y), (0.0, 0.0));
    assert_eq!((b2.x, b2.y), (100.0, 0.0));
}

#[test]
fn shadow_dom_slot_layout() {
    let mut doc = rush_html::parse(
        r#"<div id="host"><div style="height:15px; background:red"></div><div slot="unused" style="height:15px; background:blue"></div></div>"#,
    );
    let host = doc
        .descendants(NodeId::ROOT)
        .find(|&n| doc.element(n).and_then(|e| e.attr("id")) == Some("host"))
        .unwrap();
    let frag = doc.create(rush_dom::NodeData::Document);
    let style_el = doc.create_element("style");
    doc.append_text(style_el, ".wrap { padding-top: 10px }");
    doc.append(frag, style_el);
    let wrap = doc.create_element("div");
    doc.set_attr(wrap, "class", "wrap");
    let slot = doc.create_element("slot");
    doc.append(wrap, slot);
    doc.append(frag, wrap);
    doc.set_shadow_root(host, frag);

    let styles = compute_styles(
        &doc,
        &[rush_css::parse_stylesheet("body { margin: 0 }")],
        &StyleContext {
            viewport_w: 200.0,
            viewport_h: 200.0,
            dark: false,
        },
    );
    let tree = crate::layout(&doc, &styles, 200.0, 200.0, &Fixed);
    let red = fills(&tree, Color::rgb(255, 0, 0));
    assert_eq!(red.len(), 1);
    assert_eq!(red[0].y, 10.0, "slotted child sits inside shadow .wrap");
    assert!(
        fills(&tree, Color::rgb(0, 0, 255)).is_empty(),
        "unmatched light-DOM child is not rendered"
    );
}

#[test]
fn target_blank_sets_link_area_new_tab() {
    let doc = rush_html::parse(
        r#"<body style="margin:0"><a href="/a" target="_blank">go</a> <a href="/b">stay</a></body>"#,
    );
    let styles = compute_styles(
        &doc,
        &[rush_css::parse_stylesheet("body { margin: 0 }")],
        &StyleContext {
            viewport_w: 300.0,
            viewport_h: 100.0,
            dark: false,
        },
    );
    let tree = crate::layout(&doc, &styles, 300.0, 100.0, &Fixed);
    let blank = tree
        .links
        .iter()
        .find(|l| &*l.href == "/a")
        .expect("link /a");
    let same = tree
        .links
        .iter()
        .find(|l| &*l.href == "/b")
        .expect("link /b");
    assert!(blank.new_tab);
    assert!(!same.new_tab);
}

#[test]
fn object_shows_its_image_or_what_is_inside() {
    let doc = rush_html::parse(
        "<p>a <object><b>x</b></object> <object data=ok.svg>y</object> \
         <object data=no.png width=90 height=90>z</object> <object data=ok.svg type=text/html>w</object> \
         <embed src=ok.svg width=20><embed src=no.swf></p>",
    );
    let ctx = StyleContext {
        viewport_w: 800.0,
        viewport_h: 400.0,
        dark: false,
    };
    let styles = compute_styles(&doc, &[], &ctx);
    let mut images = Images::new();
    images.insert(
        "ok.svg".into(),
        Picture {
            svg_meet: false,
            ratio_only: false,
            image: std::sync::Arc::new(rush_gfx::Image {
                width: 4,
                height: 2,
                px: vec![0xffff0000; 8],
            }),
            width: 40.0,
            height: 20.0,
        },
    );
    let none = rush_dom::NodeMap::default();
    let tree = crate::layout_with_frames(
        &doc,
        &styles,
        800.0,
        400.0,
        &Fixed,
        &images,
        None,
        [0.0, 0.0],
        &none,
    );
    let words: String = texts(&tree).into_iter().map(|t| t.2).collect();
    assert_eq!(words.split_whitespace().collect::<String>(), "axzw");
    let sizes: Vec<(f32, f32)> = tree
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Image { rect, .. } => Some((rect.w, rect.h)),
            _ => None,
        })
        .collect();
    assert_eq!(sizes, [(40.0, 20.0), (20.0, 10.0)]);
}

#[test]
fn only_what_may_be_an_image_is_asked_for() {
    let key = |tag: &str, attrs: &str| {
        let doc = rush_html::parse(&format!("<{tag} {attrs}>"));
        let n = doc.descendants(NodeId::ROOT).find(|&n| doc.is_tag(n, tag));
        crate::img_key(doc.element(n.unwrap()).unwrap()).map(str::to_string)
    };
    assert_eq!(
        key("object", "data=https://x.y/badge/v1").as_deref(),
        Some("https://x.y/badge/v1")
    );
    assert_eq!(
        key("object", "data=a.PNG?b=1.swf").as_deref(),
        Some("a.PNG?b=1.swf")
    );
    assert_eq!(key("object", "data=a.pdf"), None);
    assert_eq!(key("object", "data=a type=application/pdf"), None);
    assert_eq!(key("object", "data='data:text/html,x'"), None);
    assert_eq!(key("embed", "src=a.svg").as_deref(), Some("a.svg"));
    assert_eq!(key("iframe", "src=a.svg"), None);
}

#[test]
fn video_frame_image_is_painted_under_controls() {
    let doc = rush_html::parse(r#"<body style="margin:0"><video controls></video></body>"#);
    let styles = compute_styles(
        &doc,
        &[rush_css::parse_stylesheet("body { margin: 0 }")],
        &StyleContext {
            viewport_w: 800.0,
            viewport_h: 400.0,
            dark: false,
        },
    );
    let node = doc
        .descendants(NodeId::ROOT)
        .find(|&n| doc.element(n).is_some_and(|e| &*e.tag == "video"))
        .expect("vídeo");
    let mut images = Images::new();
    images.insert(
        format!("__video:{}", node.0).into_boxed_str(),
        Picture {
            svg_meet: false,
            ratio_only: false,
            image: std::sync::Arc::new(rush_gfx::Image {
                width: 4,
                height: 2,
                px: vec![0xffff0000; 8],
            }),
            width: 4.0,
            height: 2.0,
        },
    );
    let tree = crate::layout_with_frames(
        &doc,
        &styles,
        800.0,
        400.0,
        &Fixed,
        &images,
        None,
        [0.0, 0.0],
        &rush_dom::NodeMap::default(),
    );
    assert!(
        tree.items
            .iter()
            .any(|it| matches!(it, DisplayItem::Image { .. })),
        "quadro do vídeo não entrou na display list"
    );
}

#[test]
fn audio_and_video_controls_layout_and_paint() {
    let doc = rush_html::parse(
        r#"<body style="margin:0"><audio id="a1"></audio><audio id="a2" controls></audio><video id="v1" controls></video></body>"#,
    );
    let styles = compute_styles(
        &doc,
        &[rush_css::parse_stylesheet("body { margin: 0 }")],
        &StyleContext {
            viewport_w: 800.0,
            viewport_h: 400.0,
            dark: false,
        },
    );
    let tree = crate::layout(&doc, &styles, 800.0, 400.0, &Fixed);
    // <audio> sem controles é display:none; com eles, 300x40. O vídeo tem
    // o degradê dos controles no pé.
    let bars: Vec<Rect> = tree
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::RoundRect { rect, .. } if rect.h == 40.0 => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(bars.len(), 1, "um fundo de controles de áudio");
    assert_eq!(bars[0].w, 300.0);
    let shades: Vec<Rect> = tree
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::Gradient { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(shades.len(), 1, "um fundo de controles de vídeo");
    assert_eq!(shades[0].w, 300.0);

    let time_texts: Vec<_> = tree
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::Text { text, .. } if text.contains('/') => Some(text.as_ref()),
            _ => None,
        })
        .collect();
    assert_eq!(time_texts.len(), 2, "o tempo no áudio e no vídeo");
    assert_eq!(time_texts[0], "0:00 / 0:00");
}

#[test]
fn grid_template_areas_place_items_by_name() {
    // Como a Wikipédia (Vector 2022): a ordem no HTML não é a da grade.
    let t = lay(
        "<div class=g><main>m</main><nav>n</nav><header>h</header><footer>f</footer></div>",
        "body{margin:0} .g{display:grid; grid-template-areas:'head head' 'nav main' 'foot foot'; \
         grid-template-columns:200px 1fr} \
         header{grid-area:head; height:50px; background:red} \
         nav{grid-area:nav; height:300px; background:green} \
         main{grid-area:main; height:100px; background:blue} \
         footer{grid-area:foot; height:30px; background:yellow}",
        800.0,
    );
    let r = |c| fills(&t, c)[0];
    let (h, n, m, f) = (
        r(Color::rgb(255, 0, 0)),
        r(Color::rgb(0, 128, 0)),
        r(Color::rgb(0, 0, 255)),
        r(Color::rgb(255, 255, 0)),
    );
    assert_eq!((h.x, h.y, h.w), (0.0, 0.0, 800.0), "{h:?}");
    assert_eq!((n.x, n.y, n.w), (0.0, 50.0, 200.0), "{n:?}");
    assert_eq!((m.x, m.y, m.w), (200.0, 50.0, 600.0), "{m:?}");
    // A linha do meio tem a altura do nav (300px).
    assert_eq!((f.x, f.y, f.w), (0.0, 350.0, 800.0), "{f:?}");
}

#[test]
fn grid_area_spanning_rows_grows_auto_rows() {
    // `side` ocupa as duas linhas `auto`: o que falta (120px) se divide por
    // igual entre elas, e o rodapé vem depois.
    let t = lay(
        "<div class=g><i class=s></i><i class=a></i><i class=b></i><i class=f></i></div>",
        "body{margin:0} i{display:block} .g{display:grid; grid-template-columns:1fr 100px; \
         grid-template-areas:'a side' 'b side' 'f f'} \
         .s{grid-area:side; height:200px; background:red} \
         .a{grid-area:a; height:40px; background:green} \
         .b{grid-area:b; height:40px; background:blue} \
         .f{grid-area:f; height:10px; background:yellow}",
        500.0,
    );
    let r = |c| fills(&t, c)[0];
    assert_eq!(r(Color::rgb(0, 0, 255)).y, 100.0);
    assert_eq!(r(Color::rgb(255, 0, 0)).x, 400.0);
    assert_eq!(r(Color::rgb(255, 255, 0)).y, 200.0);
}

#[test]
fn grid_template_rows_fixed_and_fr() {
    let t = lay(
        "<div class=g><i class=a></i><i class=b></i><i class=c></i></div>",
        "body{margin:0} i{display:block} .g{display:grid; height:400px; \
         grid-template:50px 1fr 30px / 1fr} \
         .a{background:red} .b{background:green} .c{background:blue}",
        300.0,
    );
    let r = |c| fills(&t, c)[0];
    let (a, b, c) = (
        r(Color::rgb(255, 0, 0)),
        r(Color::rgb(0, 128, 0)),
        r(Color::rgb(0, 0, 255)),
    );
    assert_eq!((a.y, a.h), (0.0, 50.0), "{a:?}");
    assert_eq!((b.y, b.h), (50.0, 320.0), "{b:?}");
    assert_eq!((c.y, c.h), (370.0, 30.0), "{c:?}");
}

#[test]
fn grid_minmax_track_grows_up_to_its_limit() {
    // Wikipédia: `minmax(0, 59.25rem) min-content` não pode empurrar a
    // segunda coluna para fora do contêiner.
    let t = lay(
        "<div class=g><i class=a></i><i class=b></i></div>",
        "body{margin:0} i{display:block; height:10px} \
         .g{display:grid; grid-template-columns:minmax(0, 948px) min-content; width:600px} \
         .a{background:red} .b{width:150px; background:blue}",
        800.0,
    );
    let r = |c| fills(&t, c)[0];
    let (a, b) = (r(Color::rgb(255, 0, 0)), r(Color::rgb(0, 0, 255)));
    assert_eq!((a.x, a.w), (0.0, 450.0), "{a:?}");
    assert_eq!((b.x, b.w), (450.0, 150.0), "{b:?}");
}

#[test]
fn incremental_layout_cache_reuses_unchanged_subtrees() {
    let html = "<div id=a style='height:40px;background:red'>one</div>\
                <div id=b style='height:60px;background:blue'>two</div>";
    let doc = rush_html::parse(html);
    let ctx = StyleContext {
        viewport_w: 400.0,
        viewport_h: 300.0,
        dark: false,
    };
    let styles = compute_styles(&doc, &[], &ctx);
    let images = Images::new();
    let scrolls = rush_dom::NodeMap::default();
    let mut cache = LayoutCache::new();

    let t1 = layout_with_cache(
        &doc,
        &styles,
        400.0,
        300.0,
        &Fixed,
        &images,
        None,
        [0.0, 0.0],
        &scrolls,
        Some(&mut cache),
    );
    assert!(cache.cached_blocks() >= 2, "expected cached blocks");

    // Invalida apenas #a e verifica que #b permanece no cache e o resultado bate.
    let find_id = |id: &str| {
        doc.descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).and_then(|e| e.attr("id")) == Some(id))
            .unwrap()
    };
    let node_a = find_id("a");
    let node_b = find_id("b");
    cache.invalidate_node(&doc, node_a);
    assert!(cache.blocks.contains_key(&node_b));
    assert!(!cache.blocks.contains_key(&node_a));

    let t2 = layout_with_cache(
        &doc,
        &styles,
        400.0,
        300.0,
        &Fixed,
        &images,
        None,
        [0.0, 0.0],
        &scrolls,
        Some(&mut cache),
    );
    assert_eq!(t1.height, t2.height);
    assert_eq!(t1.items.len(), t2.items.len());
}

/// Um artigo com figura flutuante, tabela, selo posicionado e nota opaca: um
/// texto trocado no fim não rediagrama nada do que veio antes, e o desenho é o
/// de um layout do zero, mesmo com o artigo empurrado para baixo.
#[test]
fn cache_holds_positioned_and_beside_floats() {
    let sheets = vec![parse_stylesheet(
        ".f{float:right;width:90px;height:400px}.r{position:relative;z-index:1}\
         .a{position:absolute;top:2px;right:0}.o{opacity:.5}.t{transform:rotate(3deg)}\
         td{vertical-align:middle}.k{position:relative}.s{height:9px}\
         .k:before,.s:before{content:'';position:absolute;top:0;width:9px;height:9px;background:#00f}\
         .k i{position:absolute;top:0;width:9px;height:9px;background:#0f0}",
    )];
    let mut html = String::from("<body><p id=top>topo</p><div class=f>figura</div>");
    for i in 0..20 {
        html.push_str(&format!(
            "<p>texto {i} ao lado <span class=r>da<b class=a>{i}</b></span></p>\
             <div class=r>caixa <i class=a>x</i></div><div class=o>a<p class=t>b</p></div>\
             <table><tr><td>um<td>dois<br>tres</table>\
             <div class=k><i></i></div><div class=k><div class=s></div><i></i></div>"
        ));
    }
    html.push_str("<p id=end>fim</p>");
    let mut doc = rush_html::parse(&html);
    let (images, scrolls) = (Images::new(), rush_dom::NodeMap::default());
    let mut cache = LayoutCache::new();
    let run = |doc: &Document, cache: Option<&mut LayoutCache>| {
        let ctx = StyleContext {
            viewport_w: 400.0,
            viewport_h: 300.0,
            dark: false,
        };
        let styles = compute_styles(doc, &sheets, &ctx);
        let zero = [0.0, 0.0];
        layout_with_cache(
            doc, &styles, 400.0, 300.0, &Fixed, &images, None, zero, &scrolls, cache,
        )
    };
    run(&doc, Some(&mut cache));
    // Levar uma camada girada de um lugar a outro arredonda diferente de já
    // nascer lá, e a área sem `backdrop-filter` não quer dizer nada.
    let seen = |t: &LayoutTree| -> Vec<DisplayItem> {
        let mut items = t.items.clone();
        for i in &mut items {
            let DisplayItem::PushLayer(l) = i else {
                continue;
            };
            (l.bounds, l.backdrop_rect) = Default::default();
            if let Some(t) = &mut l.transform {
                (t.e, t.f) = (t.e.round(), t.f.round());
            }
        }
        items
    };
    let id = |doc: &Document, id: &str| {
        let mut all = doc.descendants(NodeId::ROOT);
        all.find(|&n| doc.element(n).and_then(|e| e.attr("id")) == Some(id))
    };
    for who in ["end", "top"] {
        let n = id(&doc, who).unwrap();
        // Vários nós: os pseudo-elementos trocam de id com os que entram.
        for _ in 0..7 {
            let br = doc.create_element("br");
            doc.append(n, br);
        }
        doc.append_text(n, "mais");
        cache.invalidate_children(&doc, n);
        BLOCKS.with(|b| b.set(0));
        let part = run(&doc, Some(&mut cache));
        let done = BLOCKS.with(|b| b.get());
        assert!(done < 12, "{who}: {done} blocos rediagramados");
        let full = run(&doc, None);
        assert_eq!(seen(&part), seen(&full), "{who}");
        assert_eq!(part.height, full.height, "{who}");
    }
}

/// Um elemento novo muda o id de todos os pseudo-elementos (que vêm depois
/// dos da página): o bloco guardado que tem um posicionado, ou à espera do
/// contêiner, continua a pintar cada coisa na sua ordem.
#[test]
fn cached_pseudo_elements_survive_new_nodes() {
    let sheets = vec![parse_stylesheet(
        "div,b{position:relative;height:9px;width:9px}p{margin:0}\
         .s{height:4px}.s:before,label:before,div:after{content:'';position:absolute;\
         top:0;left:0;width:9px;height:9px;background:#00f}div:after{background:#0ff}\
         label{display:block;height:9px}i{position:absolute;top:0;left:0;width:9px;\
         height:9px;background:#0f0}b{display:block;background:#f00;margin-top:-9px}",
    )];
    let mut doc = rush_html::parse(
        "<body><div><label></label><i></i></div>\
         <div><p class=s></p><p id=in>x</p><i></i></div>\
         <div style=height:auto><p id=mid><b></b></p><p><b></b></p></div>\
         <div><label></label><i></i></div>",
    );
    let (images, scrolls) = (Images::new(), rush_dom::NodeMap::default());
    let mut cache = LayoutCache::new();
    let run = |doc: &Document, cache: Option<&mut LayoutCache>| {
        let ctx = StyleContext {
            viewport_w: 400.0,
            viewport_h: 300.0,
            dark: false,
        };
        let styles = compute_styles(doc, &sheets, &ctx);
        let zero = [0.0, 0.0];
        layout_with_cache(
            doc, &styles, 400.0, 300.0, &Fixed, &images, None, zero, &scrolls, cache,
        )
    };
    run(&doc, Some(&mut cache));
    for who in ["in", "mid"] {
        let all: Vec<NodeId> = doc.descendants(NodeId::ROOT).collect();
        let n = all
            .into_iter()
            .find(|&n| doc.element(n).and_then(|e| e.attr("id")) == Some(who))
            .unwrap();
        for _ in 0..9 {
            let u = doc.create_element("u");
            let first = doc.children(n).next();
            doc.insert_before(n, u, first);
        }
        cache.invalidate_children(&doc, n);
        let part = run(&doc, Some(&mut cache));
        assert_eq!(part.items, run(&doc, None).items, "{who}");
    }
}

/// Retângulo do primeiro fundo da cor dada.
fn fill(t: &LayoutTree, hex: u32) -> Rect {
    let c = Color::rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
    let v = fills(t, c);
    assert!(!v.is_empty(), "sem fundo {hex:06x}");
    v[0]
}

const STD: &str = "body{margin:0; font-size:16px; line-height:20px}";

fn std_lay(html: &str, css: &str, w: f32) -> LayoutTree {
    lay(&format!("<!DOCTYPE html>{html}"), &format!("{STD}{css}"), w)
}

#[test]
fn inline_box_paints_background_with_padding_and_border() {
    let t = std_lay(
        "<p>ab <code>cd ef</code> g</p>",
        "p{margin:0} code{padding:2px 6px; margin:0 3px; background:#f00; font:inherit}",
        400.0,
    );
    // Um fundo só para o elemento, com o padding dos dois lados.
    assert_eq!(fills(&t, Color::rgb(255, 0, 0)).len(), 1);
    let r = fill(&t, 0xff0000);
    assert_eq!((r.x, r.w), (24.0 + 3.0, 40.0 + 12.0));
    assert_eq!((r.y, r.h), (0.0, 20.0));
}

#[test]
fn split_inline_box_keeps_outer_edges_only() {
    let t = std_lay(
        "<p><b>aaaa bbbb</b></p>",
        "p{margin:0} b{font:inherit; padding:0 8px; background:#f00}",
        60.0,
    );
    let v = fills(&t, Color::rgb(255, 0, 0));
    assert_eq!(v.len(), 2, "{v:?}");
    assert_eq!((v[0].x, v[0].w), (0.0, 40.0));
    assert_eq!((v[1].x, v[1].w), (0.0, 40.0));
    assert_eq!(v[1].y - v[0].y, 20.0);
}

#[test]
fn relative_inline_moves_and_contains_absolutes() {
    let t = std_lay(
        "<p>ab <span>cd<i></i></span></p>",
        "p{margin:0} span{position:relative; top:4px; left:10px} \
         i{position:absolute; right:0; top:0; width:5px; height:5px; background:#f00}",
        400.0,
    );
    let tx = texts(&t);
    assert_eq!(tx[1].0, 24.0 + 10.0);
    assert_eq!(tx[1].1, tx[0].1 + 4.0);
    let r = fill(&t, 0xff0000);
    assert_eq!((r.x, r.y), (34.0 + 16.0 - 5.0, 2.0 + 4.0));
}

#[test]
fn block_inside_inline_link_spans_the_container() {
    // `<a>` inline em volta de blocos (cartões): ocupa a largura toda e a
    // área clicável acompanha.
    let t = std_lay(
        "<a href=/x><div class=c>ab</div></a><p>z</p>",
        ".c{background:#f00; height:30px} p{margin:0}",
        400.0,
    );
    let r = fill(&t, 0xff0000);
    assert_eq!((r.x, r.y, r.w, r.h), (0.0, 0.0, 400.0, 30.0));
    assert!(t.links.iter().any(|l| l.rect == r), "{:?}", t.links);
    let tx = texts(&t);
    assert!(tx.last().unwrap().1 > 30.0, "{tx:?}");
}

#[test]
fn vertical_align_positions_atomics_and_text() {
    let base = "p{margin:0} i{display:inline-block; width:10px; height:40px; background:#f00}";
    let y = |v: &str| {
        let t = std_lay(
            "<p>a<i></i>b</p>",
            &format!("{base} i{{vertical-align:{v}}}"),
            400.0,
        );
        let r = fill(&t, 0xff0000);
        (r.y, texts(&t)[0].1)
    };
    // Base do texto: 15 (entrelinha de 20px, métricas arredondadas). Caixa sem linhas: base embaixo.
    assert_eq!(y("baseline"), (0.0, 40.0));
    assert_eq!(y("top"), (0.0, 15.0));
    let (b, tx) = y("middle");
    assert!((b + 20.0 - (tx - 4.0)).abs() < 0.01, "{b} {tx}");
    let (b, tx) = y("bottom");
    assert_eq!(b, 0.0);
    assert!((tx - 35.0).abs() < 0.01, "{tx}");
    // Índices sobem e descem.
    let t = std_lay("<p>a<sup>b</sup><sub>c</sub></p>", "p{margin:0}", 400.0);
    let tx = texts(&t);
    assert!(tx[1].1 < tx[0].1 && tx[2].1 > tx[0].1, "{tx:?}");
}

#[test]
fn inline_block_aligns_by_its_last_line() {
    // Caso do rustdoc: rótulo inline-block de várias linhas dentro de `<pre>`.
    let t = std_lay(
        "<pre>xx<span>a\nbb</span>c</pre>",
        "pre{margin:0; font-family:inherit; font-size:16px} span{display:inline-block}",
        400.0,
    );
    let tx = texts(&t);
    let y = |s: &str| tx.iter().find(|t| t.2 == s).unwrap().1.round();
    assert_eq!(y("bb"), y("xx"));
    assert_eq!(y("a"), y("xx") - 20.0);
    assert_eq!(y("c"), y("bb"));
}

#[test]
fn float_after_text_does_not_push_the_line() {
    let t = std_lay(
        "<p>ab <i></i>cd</p>",
        "p{margin:0} i{float:right; width:50px; height:10px; background:#f00}",
        400.0,
    );
    let r = fill(&t, 0xff0000);
    assert_eq!((r.x, r.y), (350.0, 0.0));
    let tx = texts(&t);
    assert_eq!(tx.first().unwrap().1, tx.last().unwrap().1);
}

#[test]
fn justify_stretches_all_lines_but_the_last() {
    let t = std_lay("<p>aa bb cc</p>", "p{margin:0; text-align:justify}", 60.0);
    let tx = texts(&t);
    // "aa" e "bb" nas pontas da primeira linha; "cc" sem esticar.
    assert_eq!((tx[0].0, tx[1].0), (0.0, 44.0), "{tx:?}");
    assert_eq!(tx[2].0, 0.0);
}

#[test]
fn parent_and_child_margins_collapse() {
    let t = std_lay(
        "<div class=a><p>x</p></div><div class=b></div><div class=c></div>",
        "p{margin:30px 0} .a{margin:10px 0; background:#f00} .b{margin:40px 0} \
         .c{height:5px; background:#00f}",
        400.0,
    );
    // A margem do parágrafo atravessa o `div` sem borda nem padding.
    let a = fill(&t, 0xff0000);
    assert_eq!((a.y, a.h), (30.0, 20.0));
    // A caixa vazia não soma margens: só a maior conta.
    assert_eq!(fill(&t, 0x0000ff).y, 50.0 + 40.0);
    // Padding impede o colapso.
    let t = std_lay(
        "<div class=a><p>x</p></div>",
        "p{margin:30px 0} .a{padding:1px; background:#f00}",
        400.0,
    );
    let a = fill(&t, 0xff0000);
    assert_eq!((a.y, a.h), (0.0, 82.0));
}

#[test]
fn stacking_follows_nested_contexts() {
    // z-index vale dentro do contexto do pai e em itens flex estáticos.
    let t = std_lay(
        "<div class=p><i class=a></i><i class=n></i></div><i class=b></i>",
        "i{position:absolute; width:9px; height:9px} \
         .p{position:relative; z-index:1; background:#111; height:9px} \
         .a{z-index:99; background:#f00} .n{z-index:-1; background:#0f0} \
         .b{z-index:2; background:#00f}",
        400.0,
    );
    let pos = |hex: u32| {
        let c = Color::rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8);
        t.items
            .iter()
            .position(|i| matches!(i, DisplayItem::Rect { color, .. } if *color == c))
            .unwrap()
    };
    assert!(
        pos(0x111111) < pos(0x00ff00),
        "fundo do contexto fica embaixo"
    );
    assert!(pos(0x00ff00) < pos(0xff0000));
    assert!(pos(0xff0000) < pos(0x0000ff), "99 dentro de 1 fica sob 2");
}

#[test]
fn grid_named_lines_and_implicit_columns() {
    let t = std_lay(
        "<div class=g><i class=a></i><i class=b></i></div>",
        "i{height:10px} .g{display:grid; \
         grid-template-columns:[full-start] 50px [texto-start] 100px 100px [texto-end] 50px [full-end]} \
         .a{grid-column:texto; background:#f00} .b{grid-column:full-start / full-end; background:#00f}",
        300.0,
    );
    let (a, b) = (fill(&t, 0xff0000), fill(&t, 0x0000ff));
    assert_eq!((a.x, a.w, a.y), (50.0, 200.0, 0.0));
    assert_eq!((b.x, b.w, b.y), (0.0, 300.0, 10.0));
    // Colunas implícitas de `grid-auto-flow: column`.
    let t = std_lay(
        "<div class=g><i class=a></i><i class=b></i></div>",
        "i{height:10px} .g{display:grid; grid-auto-flow:column; grid-auto-columns:80px} \
         .a{background:#f00} .b{background:#00f}",
        300.0,
    );
    assert_eq!((fill(&t, 0x0000ff).x, fill(&t, 0x0000ff).y), (80.0, 0.0));
}

#[test]
fn grid_fr_respects_min_content_and_auto_fit_collapses() {
    let t = std_lay(
        "<div class=g><i class=a>aaaaaaaaaa</i><i class=b></i></div>",
        ".g{display:grid; grid-template-columns:1fr 3fr} .a{background:#f00} .b{background:#00f}",
        200.0,
    );
    // 1/4 de 200 seria 50; a palavra tem 80.
    assert_eq!((fill(&t, 0xff0000).w, fill(&t, 0x0000ff).x), (80.0, 80.0));
    let t = std_lay(
        "<div class=g><i class=a>x</i><i class=b>y</i></div>",
        ".g{display:grid; grid-template-columns:repeat(auto-fit, minmax(50px, 1fr))} \
         .a{background:#f00} .b{background:#00f}",
        300.0,
    );
    assert_eq!((fill(&t, 0xff0000).w, fill(&t, 0x0000ff).x), (150.0, 150.0));
}

#[test]
fn grid_percent_height_and_row_alignment() {
    let t = std_lay(
        "<div class=g><i class=a></i><i class=b></i></div>",
        ".g{display:grid; grid-template-columns:50px 50px; height:100px; align-content:center} \
         .a{height:40px; background:#f00} .b{height:50%; background:#00f}",
        200.0,
    );
    assert_eq!(fill(&t, 0xff0000).y, 30.0);
    assert_eq!((fill(&t, 0x0000ff).y, fill(&t, 0x0000ff).h), (30.0, 20.0));
}

#[test]
fn flex_column_uses_basis_reverse_and_auto_margins() {
    let t = std_lay(
        "<div class=f><i class=a></i><i class=b></i></div>",
        ".f{display:flex; flex-direction:column; height:300px} \
         .a{flex:1; background:#f00} .b{flex:2 1 0; background:#00f}",
        200.0,
    );
    assert_eq!((fill(&t, 0xff0000).h, fill(&t, 0x0000ff).h), (100.0, 200.0));
    let t = std_lay(
        "<div class=f><i class=a></i><i class=b></i></div>",
        "i{height:20px} .f{display:flex; flex-direction:column-reverse; height:100px} \
         .a{background:#f00} .b{background:#00f; margin-bottom:auto}",
        200.0,
    );
    assert_eq!((fill(&t, 0xff0000).y, fill(&t, 0x0000ff).y), (80.0, 0.0));
}

#[test]
fn flex_wrap_align_content_and_baseline() {
    let css = "i{width:60px; height:20px} .f{display:flex; flex-wrap:wrap; height:100px} \
               .a{background:#f00} .b{background:#00f}";
    let y = |extra: &str| {
        let t = std_lay(
            "<div class=f><i class=a></i><i class=b></i></div>",
            &format!("{css}{extra}"),
            100.0,
        );
        (fill(&t, 0xff0000).y, fill(&t, 0x0000ff).y)
    };
    assert_eq!(y(""), (0.0, 50.0), "linhas esticadas");
    assert_eq!(y(".f{align-content:center}"), (30.0, 50.0));
    assert_eq!(
        y(".f{flex-wrap:wrap-reverse; align-content:flex-start}"),
        (80.0, 60.0)
    );
    let t = std_lay(
        "<div class=f><b>a</b><u>b</u></div>",
        ".f{display:flex; align-items:baseline} b{font:inherit; padding-top:30px} u{text-decoration:none}",
        400.0,
    );
    let tx = texts(&t);
    assert_eq!(tx[0].1, tx[1].1, "{tx:?}");
}

#[test]
fn table_rowspan_valign_and_spacing() {
    let t = std_lay(
        "<table><tr><td rowspan=2 class=a>x</td><td class=b>y</td></tr>\
         <tr><td class=c>z</td></tr></table>",
        "table{border-spacing:4px; width:208px; table-layout:fixed} td{padding:0} \
         .a{background:#f00} .b{height:40px; background:#0f0} .c{height:20px; background:#00f}",
        400.0,
    );
    let (a, b, c) = (fill(&t, 0xff0000), fill(&t, 0x00ff00), fill(&t, 0x0000ff));
    assert_eq!((a.x, a.y, a.w, a.h), (4.0, 4.0, 98.0, 64.0));
    assert_eq!((b.x, b.y, b.h), (106.0, 4.0, 40.0));
    assert_eq!((c.x, c.y), (106.0, 48.0));
    // `vertical-align: middle` é o padrão das células.
    let tx = texts(&t);
    assert!((tx[0].1 - (4.0 + 22.0 + 15.0)).abs() < 0.01, "{tx:?}");
}

#[test]
fn table_columns_honor_width_and_percent() {
    let t = std_lay(
        "<table><tr><td class=a>x</td><td class=b>y</td><td class=c>z</td></tr></table>",
        "table{border-spacing:0; width:400px} td{padding:0} .a{width:25%; background:#f00} \
         .b{width:60px; background:#0f0} .c{background:#00f}",
        500.0,
    );
    assert_eq!(fill(&t, 0xff0000).w, 100.0);
    assert_eq!(fill(&t, 0x00ff00).w, 60.0);
    assert_eq!(fill(&t, 0x0000ff).w, 240.0);
}

#[test]
fn multicol_balances_lines_between_columns() {
    let t = std_lay(
        "<div>a<br>b<br>c<br>d</div>",
        "div{column-count:2; column-gap:20px; background:#f00}",
        220.0,
    );
    let tx = texts(&t);
    let at = |i: usize| (tx[i].0, tx[i].1.round());
    assert_eq!(at(2), (120.0, at(0).1), "{tx:?}");
    assert_eq!(at(3), (120.0, at(1).1));
    assert_eq!(fill(&t, 0xff0000).h, 40.0);
}

#[test]
fn empty_inline_boxes_do_not_create_a_line() {
    let t = std_lay(
        "<div class=a><span></span> <span></span></div><div class=b></div>",
        ".b{height:5px; background:#f00}",
        220.0,
    );
    assert_eq!(fill(&t, 0xff0000).y, 0.0);
}

#[test]
fn min_max_functions_resolve_against_the_container() {
    let t = std_lay(
        "<div></div>",
        "div{width:min(100% - 40px, 500px); height:9px; background:#f00}",
        300.0,
    );
    assert_eq!(fill(&t, 0xff0000).w, 260.0);
}

/// Retângulo e pixels da primeira imagem.
fn picture(t: &LayoutTree) -> (Rect, Arc<Image>) {
    t.items
        .iter()
        .find_map(|i| match i {
            DisplayItem::Image { rect, image, .. } => Some((*rect, image.clone())),
            _ => None,
        })
        .expect("uma imagem")
}

#[test]
fn svg_size_follows_ratio_and_limits() {
    let size = |attrs: &str, css: &str| {
        let html = format!("<svg {attrs}><rect width=1 height=1></rect></svg>");
        let r = picture(&std_lay(&html, css, 400.0)).0;
        (r.w, r.h)
    };
    let vb = "viewBox='0 0 40 10'";
    assert_eq!(size(vb, ""), (400.0, 100.0), "só proporção: largura toda");
    assert_eq!(size(vb, "svg{height:20px}"), (80.0, 20.0));
    assert_eq!(size("", ""), (300.0, 150.0));
    assert_eq!(size("width=60", ""), (60.0, 150.0));
    let big = "width=800 height=200 viewBox='0 0 40 10'";
    // `width`/`height` valem como CSS: a proporção só volta com `auto`.
    assert_eq!(size(big, "svg{max-width:100%}"), (400.0, 200.0));
    assert_eq!(size(big, "svg{max-width:100%;height:auto}"), (400.0, 100.0));
    assert_eq!(size(big, "svg{max-height:50px;width:auto}"), (200.0, 50.0));
}

#[test]
fn page_css_paints_inline_svg() {
    let t = std_lay(
        "<div class=i><svg width=10 height=10><path class=p d='M0 0h5v10h-5z'></path>\
         <path d='M5 0h5v10h-5z'></path></svg></div>",
        ".i{fill:#00f} .p{fill:#0f0}",
        100.0,
    );
    let img = picture(&t).1;
    let at = |x: u32| img.px[(10 * img.width + x) as usize] & 0xff_ffff;
    assert_eq!((at(4), at(15)), (0x00ff00, 0x0000ff));
}

/// Recorte com as formas do CSS dentro do desenho, no estilo e no atributo, e
/// atributos com `var()`.
#[test]
fn css_shapes_clip_inside_inline_svg() {
    let shot = |body: &str| {
        let t = std_lay(
            &format!("<svg width=20 height=20 viewBox='0 0 20 20'>{body}</svg>"),
            ":root{--on:inline;--off:none} svg{display:block}",
            100.0,
        );
        let img = picture(&t).1.clone();
        let k = img.width as f32 / 20.0;
        move |x: f32, y: f32| img.px[((y * k) as u32 * img.width + (x * k) as u32) as usize]
    };
    let (green, none) = (0xff00_ff00, 0);
    let rect = "<rect width=20 height=20 fill='#0f0'></rect>";
    let p = shot(&format!(
        "<g style='clip-path:path(\"M10 0L20 20H0z\")'>{rect}</g>"
    ));
    assert_eq!(
        (p(10.0, 15.0), p(2.0, 2.0)),
        (green, none),
        "path no estilo"
    );
    let p = shot(&format!("<g clip-path='inset(5px)'>{rect}</g>"));
    assert_eq!((p(10.0, 10.0), p(2.0, 10.0)), (green, none), "inset");
    let p = shot(&format!("<g clip-path='inset(0 round 10px)'>{rect}</g>"));
    assert_eq!((p(10.0, 0.5), p(1.0, 1.0)), (green, none), "inset redondo");
    let p = shot(
        "<rect x=10 width=10 height=10 fill='#0f0' style='clip-path:circle(50%)'></rect>\
         <rect y=10 width=10 height=10 fill='#0f0' clip-path='polygon(0 0,100% 0,0 100%)'></rect>",
    );
    assert_eq!((p(15.0, 5.0), p(10.5, 0.5)), (green, none), "circle");
    assert_eq!((p(2.0, 12.0), p(9.0, 19.0)), (green, none), "polygon");
    let p = shot(
        "<path fill='#0f0' d='M0 0h20v20H0z' display='var(--on)'></path>\
         <path fill='red' d='M0 0h20v20H0z' display='var(--off)'></path>",
    );
    assert_eq!(p(10.0, 10.0), green, "display com var()");
}

/// Matriz da primeira camada com transformação.
fn matrices(t: &LayoutTree) -> Vec<rush_gfx::Affine> {
    t.items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::PushLayer(l) => l.transform,
            _ => None,
        })
        .collect()
}

#[test]
fn perspective_scales_children_by_depth() {
    let t = std_lay(
        "<div class=p><div class=c></div></div>",
        ".p{perspective:100px; width:100px; height:100px} \
         .c{width:100px; height:100px; background:#f00; transform:translateZ(50px)}",
        400.0,
    );
    let m = matrices(&t);
    assert_eq!(m.len(), 1, "{m:?}");
    assert!((m[0].a - 2.0).abs() < 1e-3, "o dobro do tamanho: {m:?}");
    assert!(
        (m[0].apply(50.0, 50.0).0 - 50.0).abs() < 1e-2,
        "no mesmo centro"
    );
}

#[test]
fn preserve_3d_orders_by_depth_and_hides_back_faces() {
    let css = "div{width:50px; height:50px} .s{transform-style:preserve-3d} \
         .a{background:#f00; transform:translateZ(10px)} \
         .b{background:#0f0; transform:translateZ(-10px); margin-top:-50px} \
         .c{background:#00f; transform:rotateY(180deg); backface-visibility:hidden}";
    let t = std_lay(
        "<div class=s><div class=a></div><div class=b></div><div class=c></div></div>",
        css,
        400.0,
    );
    let colors: Vec<u8> = t
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Rect { color, .. } => Some(color.g),
            _ => None,
        })
        .collect();
    assert_eq!(
        colors,
        [255, 0],
        "o mais distante primeiro, o de costas some"
    );
}

#[test]
fn neutral_transform_and_will_change_contain_absolutes() {
    for decl in [
        "transform:translateZ(0)",
        "will-change:transform",
        "contain:layout",
    ] {
        let t = std_lay(
            "<div class=p><i></i></div>",
            &format!(
                ".p{{margin-left:30px; height:40px; width:50px; {decl}}} \
                 i{{position:absolute; right:0; bottom:0; width:10px; height:10px; background:#f00}}"
            ),
            400.0,
        );
        let r = fill(&t, 0xff0000);
        assert_eq!((r.x, r.y), (70.0, 30.0), "{decl}");
    }
}

#[test]
fn generated_images_and_outer_counters() {
    let doc = rush_html::parse("<section><h2>t</h2></section>");
    let css =
        "body{margin:0;counter-reset:s} section{counter-increment:s} h2{margin:0;font-size:10px}\
         h2::before{content:counter(s) url(i.png) '-'}";
    let ctx = StyleContext {
        viewport_w: 300.0,
        viewport_h: 300.0,
        dark: false,
    };
    let st = compute_styles(&doc, &[parse_stylesheet(css)], &ctx);
    let pic = Picture {
        svg_meet: false,
        ratio_only: false,
        image: Arc::new(Image {
            width: 1,
            height: 1,
            px: vec![0xff00_ff00],
        }),
        width: 12.0,
        height: 8.0,
    };
    let images = Images::from([("i.png".into(), pic)]);
    let t = layout_with(&doc, &st, 300.0, 300.0, &Fixed, &images);
    let tx = texts(&t);
    let all: Vec<&str> = tx.iter().map(|t| t.2.as_str()).collect();
    assert_eq!(all, ["1", "-", "t"], "o contador já vale no `::before`");
    let r = picture(&t).0;
    assert_eq!((r.x, r.w, r.h), (5.0, 12.0, 8.0));
    assert_eq!(tx[1].0, 17.0);
}

#[test]
fn table_without_rows_wraps_its_content() {
    // Figura encolhida em volta da imagem, com a legenda embaixo.
    let t = lay(
        "<figure><a><b></b></a><figcaption>aa bb</figcaption></figure>",
        "body{margin:0} figure{display:table;margin:0 auto;background:#f00} \
         figcaption{display:table-caption;caption-side:bottom;font-size:10px} \
         b{display:inline-block;width:100px;height:20px;background:#00f}",
        300.0,
    );
    let (red, blue) = (fill(&t, 0xff0000), fill(&t, 0x0000ff));
    assert_eq!((red.x, red.w), (100.0, 100.0));
    assert_eq!((blue.x, blue.w), (100.0, 100.0));
    assert!(texts(&t)[0].1 >= blue.bottom(), "legenda embaixo");
}

#[test]
fn ratio_only_image_as_background_fits_the_box() {
    let draw = |ratio_only: bool, html: &str, css: &str| {
        let doc = rush_html::parse(html);
        let ctx = StyleContext {
            viewport_w: 300.0,
            viewport_h: 300.0,
            dark: false,
        };
        let st = compute_styles(&doc, &[parse_stylesheet(css)], &ctx);
        let pic = Picture {
            svg_meet: true,
            ratio_only,
            image: Arc::new(Image {
                width: 1,
                height: 1,
                px: vec![0xff00_ff00],
            }),
            width: 400.0,
            height: 100.0,
        };
        let images = Images::from([("i.svg".into(), pic)]);
        let r = picture(&layout_with(&doc, &st, 300.0, 300.0, &Fixed, &images)).0;
        (r.w, r.h)
    };
    let css = |size: &str| {
        format!(
            "body{{margin:0}} div{{width:80px;height:40px;\
             background:url(i.svg) no-repeat center{size}}}"
        )
    };
    let bg = |only: bool, size: &str| draw(only, "<div></div>", &css(size));
    assert_eq!(bg(true, ""), (80.0, 20.0), "auto vale contain");
    assert_eq!(bg(true, "/auto auto"), (80.0, 20.0));
    assert_eq!(bg(false, ""), (400.0, 100.0), "tamanho natural");
    // Tamanho explícito: igual nos dois casos.
    for (size, want) in [
        ("/40px 30px", (40.0, 30.0)),
        ("/40px auto", (40.0, 10.0)),
        ("/cover", (160.0, 40.0)),
        ("/contain", (80.0, 20.0)),
    ] {
        assert_eq!(bg(true, size), want, "{size}");
        assert_eq!(bg(false, size), want, "{size}");
    }
    // `<img>` só com proporção ocupa a largura, como um bloco.
    let img = |only| draw(only, "<img src=i.svg>", "body{margin:0}");
    assert_eq!(img(true), (300.0, 75.0));
    assert_eq!(img(false), (400.0, 100.0));
}

/// `clip: rect()` recorta a caixa toda, e só em absolutos e `fixed`.
#[test]
fn legacy_clip_cuts_positioned_boxes() {
    let seen = |css: &str| -> Vec<Rect> {
        let css = format!("body{{margin:0}} b{{background:red;width:50px;height:40px;{css}}}");
        lay("<b>oi</b>", &css, 300.0)
            .items
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Clip(Some(r)) => Some(*r),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        seen("position:absolute;top:10px;left:20px;clip:rect(1px, 11px, 21px, 1px)"),
        [Rect::new(21.0, 11.0, 10.0, 20.0)]
    );
    assert_eq!(
        seen("position:absolute;clip:rect(auto auto 5px auto)"),
        [Rect::new(0.0, 0.0, 50.0, 5.0)]
    );
    assert_eq!(seen("display:block;clip:rect(0 0 0 0)"), []);
}

#[test]
fn absolute_child_of_flex_or_grid_follows_alignment() {
    for css in [
        "p{display:flex;align-items:center;justify-content:center}",
        "p{display:flex;flex-direction:column;align-items:center;justify-content:center}",
        "p{display:grid;place-items:center}",
    ] {
        let t = lay(
            "<p><b></b></p>",
            &format!(
                "body{{margin:0}} p{{margin:0;width:100px;height:60px}} {css} \
                 b{{position:absolute;width:20px;height:10px;background:#f00}}"
            ),
            300.0,
        );
        let r = fill(&t, 0xff0000);
        assert_eq!((r.x, r.y), (40.0, 25.0), "{css}");
    }
}

#[test]
fn border_image_slices_the_source() {
    let css = "body{margin:0} p{margin:0;width:80px;height:20px;border:10px solid red;\
               border-image:linear-gradient(90deg,#f00,#00f) 5}";
    let t = lay("<p></p>", css, 300.0);
    let parts: Vec<(Rect, Rect)> = t
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Gradient { rect, clip, .. } => Some((*rect, *clip)),
            _ => None,
        })
        .collect();
    assert_eq!(parts.len(), 8, "quatro cantos e quatro lados, sem o miolo");
    assert_eq!(parts[0].1, Rect::new(0.0, 0.0, 10.0, 10.0));
    assert_eq!(
        parts[0].0,
        Rect::new(0.0, 0.0, 200.0, 80.0),
        "5 px viram 10"
    );
    assert_eq!(parts[1].1, Rect::new(10.0, 0.0, 80.0, 10.0));
    assert!(!t
        .items
        .iter()
        .any(|i| matches!(i, DisplayItem::Border { .. })));
    // Sem a imagem, a borda comum.
    let t = lay(
        "<p></p>",
        "p{border:3px solid red;border-image:url(x.png) 5}",
        300.0,
    );
    assert!(t
        .items
        .iter()
        .any(|i| matches!(i, DisplayItem::Border { .. })));
}

#[test]
fn tables_do_not_scroll() {
    let t = lay(
        "<div><p>aaaaaaaaaaaaaaaaaaaa</p></div>",
        "div{display:table;overflow:auto;width:50px;height:10px} p{white-space:nowrap}",
        300.0,
    );
    assert!(t.scrolls.is_empty());
}

#[test]
fn video_without_a_frame_is_transparent() {
    let t = lay("<video></video>", "", 800.0);
    assert!(t.items.is_empty(), "{:?}", t.items);
    let t = lay("<video controls></video>", "", 800.0);
    assert!(!t.items.is_empty());
}

#[test]
fn page_scrolls_past_a_fixed_height_root() {
    let html = "<div id=a><p></p></div>";
    let h = |css: &str| {
        let base = "body{margin:0} p{margin:0;height:3000px;background:red}";
        lay(html, &format!("{base} {css}"), 300.0).height
    };
    assert_eq!(h("html{height:100%} body{min-height:100%}"), 3000.0);
    assert_eq!(h("html,body{height:100%}"), 3000.0);
    assert_eq!(h("html,body,#a{height:100%}"), 3000.0);
    assert_eq!(
        h("html,body{height:100%} html{overflow-y:auto} body{overflow:hidden}"),
        3000.0
    );
    // Quem corta ou tranca a rolagem continua do tamanho da janela.
    let view = h("html,body,#a{height:100%} #a{overflow:hidden}");
    assert!(view < 3000.0);
    assert_eq!(h("html,body{height:100%} body{overflow:hidden}"), view);
}

#[test]
fn size_containers_ignore_their_content() {
    // O contêiner não alarga a trilha automática nem o item flex.
    let css = "body{margin:0} #g{display:grid} #c{container-type:inline-size;background:red} \
               p{width:900px;margin:0;height:10px}";
    let t = lay("<div id=g><div id=c><p></p></div></div>", css, 300.0);
    assert_eq!(first_rect(&t), Rect::new(0.0, 0.0, 300.0, 10.0));
}

#[test]
fn grid_item_with_percent_height_honors_limits_and_auto_margins() {
    let css = |extra: &str| {
        format!(
            "body{{margin:0}} #g{{display:grid;height:200px;grid-template-rows:minmax(0,1fr)}} \
             #c{{background:red;height:100%;max-height:50px;{extra}}}"
        )
    };
    let at = |extra: &str| first_rect(&lay("<div id=g><div id=c></div></div>", &css(extra), 300.0));
    assert_eq!(at(""), Rect::new(0.0, 0.0, 300.0, 50.0));
    assert_eq!(at("margin-top:auto"), Rect::new(0.0, 150.0, 300.0, 50.0));
    assert_eq!(at("align-self:center"), Rect::new(0.0, 75.0, 300.0, 50.0));
}

#[test]
fn auto_height_image_follows_the_picture_not_the_attributes() {
    // `width=24 height=24` num arquivo de 4x8 com `height: auto`.
    let doc = rush_html::parse("<img src=i.png width=24 height=24>");
    let css = "body{margin:0} img{display:block;max-width:100%;height:auto}";
    let ctx = StyleContext {
        viewport_w: 300.0,
        viewport_h: 300.0,
        dark: false,
    };
    let st = compute_styles(&doc, &[parse_stylesheet(css)], &ctx);
    let pic = Picture {
        svg_meet: false,
        ratio_only: false,
        image: Arc::new(Image {
            width: 1,
            height: 2,
            px: vec![0xffff_0000; 2],
        }),
        width: 4.0,
        height: 8.0,
    };
    let images = Images::from([("i.png".into(), pic)]);
    let r = picture(&layout_with(&doc, &st, 300.0, 300.0, &Fixed, &images)).0;
    assert_eq!(r, Rect::new(0.0, 0.0, 24.0, 48.0));
}

#[test]
fn svg_attributes_accept_css_units() {
    let css = "body{margin:0;font-size:20px} svg{display:block;background:red}";
    let t = lay(
        "<svg width='1em' height='2em' viewBox='0 0 9 9'></svg>",
        css,
        300.0,
    );
    assert_eq!(first_rect(&t), Rect::new(0.0, 0.0, 20.0, 40.0));
    let t = lay(
        "<svg width='50%' height='20' viewBox='0 0 9 9'></svg>",
        css,
        300.0,
    );
    assert_eq!(first_rect(&t), Rect::new(0.0, 0.0, 150.0, 20.0));
}

/// O primeiro retângulo pintado.
fn first_rect(t: &LayoutTree) -> Rect {
    t.items
        .iter()
        .find_map(|i| match i {
            DisplayItem::Rect { rect, .. } => Some(*rect),
            _ => None,
        })
        .expect("um retângulo")
}

#[test]
fn absolute_auto_margins_center_intrinsic_sizes() {
    let css = "body{margin:0} div{position:relative;height:100px} \
               p{position:absolute;left:0;right:0;margin:0 auto;width:max-content;background:red} \
               i{display:block;width:40px;height:20px}";
    let t = lay("<div><p><i></i></p></div>", css, 300.0);
    assert_eq!(first_rect(&t), Rect::new(130.0, 0.0, 40.0, 20.0));
    let css = format!("{css} p{{margin:0 10px 0 auto}}");
    let t = lay("<div><p><i></i></p></div>", &css, 300.0);
    assert_eq!(first_rect(&t).x, 250.0);
}

/// Texto que cabe exato e sombra não criam rolagem horizontal; texto largo
/// demais cria, com a largura medida.
#[test]
fn horizontal_scroll_uses_the_real_text_width() {
    let width = |css: &str| {
        let css = format!(
            "body{{margin:0;font:10px a}} i{{display:block;box-shadow:0 0 9px red}}
             div{{overflow-x:auto;white-space:nowrap;{css}}}"
        );
        let t = lay("<!DOCTYPE html><div><i>abcdefghij</i></div>", &css, 400.0);
        t.scrolls.iter().map(|s| s.max[0]).fold(0.0, f32::max)
    };
    assert_eq!(width("width:50px"), 0.0);
    assert_eq!(width("width:max-content"), 0.0);
    assert_eq!(width("width:30px"), 20.0);
}

#[test]
fn inline_controls_report_their_box() {
    // `getBoundingClientRect` de `<input>`, `<select>` e `<textarea>` no
    // meio do texto vem da área marcada com `anchor`.
    let doc = rush_html::parse(
        "<p>ab <input style='width:50px;height:20px;padding:0;border:0'>\
         <select><option>x</select><textarea></textarea><input type=checkbox></p>",
    );
    let ctx = StyleContext {
        viewport_w: 800.0,
        viewport_h: 600.0,
        dark: false,
    };
    let mut st = compute_styles(&doc, &[parse_stylesheet("p{margin:0}body{margin:0}")], &ctx);
    let controls: Vec<NodeId> = doc
        .descendants(NodeId::ROOT)
        .filter(|&n| matches!(doc.tag(n), Some("input" | "select" | "textarea")))
        .collect();
    assert_eq!(controls.len(), 4);
    for &n in &controls {
        st.get_mut(n).unwrap().anchor = true;
    }
    let t = layout(&doc, &st, 800.0, 600.0, &Fixed);
    let rects: Vec<Rect> = controls
        .iter()
        .map(|&n| {
            let l = t.links.iter().find(|l| l.node == Some(n));
            l.expect("controle sem caixa").rect
        })
        .collect();
    assert_eq!((rects[0].x, rects[0].w, rects[0].h), (24.0, 50.0, 20.0));
    assert!(rects.iter().all(|r| r.w > 5.0 && r.h > 5.0), "{rects:?}");
    assert!(rects[1].x >= rects[0].right());
}

#[test]
fn text_that_fits_makes_no_horizontal_scroll() {
    // Texto curto, sombra e filho recortado: nada disso rola na horizontal.
    let html = "<div style=\"overflow:auto;width:200px;height:50px\">\
        <p style=\"margin:0;box-shadow:0 0 40px #000\">iiiiiiiiiiiiiiiiiiii</p>\
        <div style=\"overflow:hidden;width:100px\"><b style=\"display:block;width:900px;background:red\">x</b></div></div>";
    let tree = lay(html, "", 800.0);
    assert!(tree.scrolls.iter().all(|s| s.max[0] == 0.0));
}

/// Itens esticados que só têm fundo e borda não são diagramados de novo;
/// o resultado tem de ser o mesmo de quem passa pelo caminho completo.
#[test]
fn stretching_only_the_box_matches_a_full_relayout() {
    let html = "<!DOCTYPE html>
        <table><tr><td>um<td>a b c d e f g h<tr><td><p>dois</p><td><i>x</i> <a href=/y>y</a><p>z</p></table>
        <div class=f><section>a<b>b</b></section><section>a b c d e f g h i j k</section></div>
        <div class=g><section>a<b>b</b></section><section>a b c d e f g h i j k</section></div>";
    let css =
        "body{margin:0;font:10px a} td,section{background:#abc;border:2px solid red;padding:3px}
        td{width:40px} td p{background:lime} i,b{background:blue}
        .f{display:flex;width:90px} .g{display:grid;grid-template-columns:40px 40px}";
    let dump = |t: &LayoutTree| (format!("{:?}", t.items), t.links.clone(), t.height);
    let quick = dump(&lay(html, css, 300.0));
    // `z-index` sem posição não pinta nada, mas força o caminho completo.
    let full = dump(&lay(html, &format!("{css} td{{z-index:0}}"), 300.0));
    assert_eq!(quick, full);

    let grown = |extra: &str| {
        let t = lay(html, &format!("{css}{extra}"), 300.0);
        fills(&t, Color::rgb(0xaa, 0xbb, 0xcc))
    };
    // Um filho com altura em `%` também força.
    assert_eq!(grown(""), grown(" section b{min-height:0%}"));
}

/// Células de uma linha têm a mesma altura, e o conteúdo fica no lugar do
/// `vertical-align`; células sem linha formam uma anônima.
#[test]
fn table_cells_share_the_row_height_and_align_vertically() {
    let texts = |html: &str| {
        let css = ".t{display:table;height:100%} table{border-spacing:0} td{padding:0}\
            .c{display:table-cell;vertical-align:middle}";
        let t = lay(html, css, 600.0);
        t.items
            .iter()
            .filter_map(|i| match i {
                DisplayItem::Text { x, baseline, .. } => Some((*x, *baseline)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let base = texts("<body style='margin:0'><div>a</div>")[0].1;
    // Uma linha só numa tabela de altura definida (a caixa do reCAPTCHA).
    let got = texts(
        "<body style='margin:0'><div style='height:80px'><div class=t><div class=c>a</div> <div class=c>b</div></div></div>",
    );
    let lh = texts("<body style='margin:0'><div>a</div><div>b</div>");
    let lh = lh[1].1 - lh[0].1;
    assert_eq!(got[0].1, base + (80.0 - lh) / 2.0);
    assert_eq!(got[1].1, got[0].1);
    assert!(got[1].0 > got[0].0);
    // `td` fica no meio; `valign` da linha ou da célula muda.
    let got = texts(
        "<body style='margin:0'><table>\
         <tr><td><div style='height:100px'></div><td>m<td valign=top>t<td valign=bottom>b\
         <tr valign=top><td><div style='height:50px'></div><td>x</table>",
    );
    let at: Vec<f32> = got.iter().map(|g| g.1 - base).collect();
    assert_eq!(at, [(100.0 - lh) / 2.0, 0.0, 100.0 - lh, 100.0]);
}

/// Posição do texto `what`.
fn at(t: &LayoutTree, what: &str) -> f32 {
    let tx = texts(t);
    let hit = tx.iter().find(|t| t.2 == what);
    hit.unwrap_or_else(|| panic!("sem «{what}»: {tx:?}")).0
}

#[test]
fn right_to_left_mirrors_boxes() {
    // 8px por caractere numa página de 400px.
    let page = |body: &str| {
        lay(
            &format!("<html dir=rtl><body>{body}"),
            "body,p{margin:0} .f{display:flex;gap:10px} td{padding:0} table{border-spacing:0}
             .g{display:grid;grid-template-columns:100px 200px} ul{margin:0}
             .m{margin-inline-start:40px;padding-inline-start:10px;width:200px}",
            400.0,
        )
    };
    assert_eq!(at(&page("<p>abcd"), "abcd"), 400.0 - 32.0);
    assert_eq!(at(&page("<p style='text-align:left'>abcd"), "abcd"), 0.0);
    assert_eq!(at(&page("<p style='text-align:end'>abcd"), "abcd"), 0.0);
    assert_eq!(at(&page("<p dir=ltr>abcd"), "abcd"), 0.0);
    assert_eq!(at(&page("<p dir=auto>abcd"), "abcd"), 0.0);

    let t = page("<div class=f><i>aa</i><i>bb</i></div>");
    assert_eq!((at(&t, "aa"), at(&t, "bb")), (384.0, 358.0));
    let t = page("<div class=f style='flex-direction:row-reverse'><i>aa</i><i>bb</i></div>");
    assert_eq!((at(&t, "aa"), at(&t, "bb")), (0.0, 26.0));

    // Colunas de 100 e 200 a partir da direita; `span 2` ocupa as duas.
    let t = page("<div class=g dir=rtl><b>a</b><b>b</b><b style='grid-column:span 2'>c</b></div>");
    assert_eq!(
        (at(&t, "a"), at(&t, "b"), at(&t, "c")),
        (392.0, 292.0, 392.0)
    );

    let t = page("<table><tr><td>aa<td>b<tr><td colspan=2>c</table>");
    assert_eq!(
        (at(&t, "aa"), at(&t, "b"), at(&t, "c")),
        (384.0, 376.0, 392.0)
    );

    // Largura fixa encosta à direita, com a margem e o padding lógicos.
    assert_eq!(
        at(&page("<div class=m>ab</div>"), "ab"),
        400.0 - 50.0 - 16.0
    );
    let t = page("<ul><li>ab</ul>");
    assert_eq!(at(&t, "ab"), 400.0 - 40.0 - 16.0);
    assert!(at(&t, "•") > 360.0);

    let t = page("<div style='position:relative'><b style='position:absolute'>abc</b></div>");
    assert_eq!(at(&t, "abc"), 376.0);
    let t = page("<b style='position:absolute;inset-inline-start:20px'>abc</b>");
    assert_eq!(at(&t, "abc"), 356.0);
}

#[test]
fn a_box_around_ltr_text_stays_whole_in_rtl() {
    let t = lay(
        "<html dir=rtl><body><p>אב <b>ab</b> גד</p>",
        "body,p{margin:0} b{background:red;padding:0 4px;margin:0 2px}",
        400.0,
    );
    let r = fills(&t, Color::rgb(255, 0, 0));
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].x, r[0].w), (at(&t, "ab") - 4.0, 24.0));
}

#[test]
fn floated_table_reserves_its_real_width() {
    let t = lay(
        "<body><table style='float:left;width:20px;border-spacing:0'><td style='padding:0'>\
         <div style='width:100px;height:50px'></div></table>abc",
        "body{margin:0}",
        400.0,
    );
    assert_eq!(at(&t, "abc"), 100.0);
}

// ------------------------------------------------- controles de formulário

/// As medidas da Arial: com elas, os tamanhos têm de ser os do Edge.
struct Arial;

impl TextMeasurer for Arial {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        let em = |c| if matches!(c, 'c' | 'x') { 0.5 } else { 0.55615 };
        text.chars().map(em).sum::<f32>() * font.size
    }

    fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: font.size * 0.90527,
            descent: font.size * 0.21191,
            line_gap: font.size * 0.03271,
        }
    }

    fn char_widths(&self, font: &FontSpec) -> (f32, f32) {
        (font.size * 0.5, (font.size * 2.6646).round())
    }
}

/// Caixas dos controles de `html`, na ordem, e o desenho.
fn controls(html: &str) -> (Vec<Rect>, LayoutTree) {
    let doc = rush_html::parse(html);
    let ctx = StyleContext {
        viewport_w: 800.0,
        viewport_h: 600.0,
        dark: false,
    };
    let mut st = compute_styles(&doc, &[parse_stylesheet("p,body{margin:0}")], &ctx);
    let tags = ["input", "select", "textarea", "button"];
    let nodes: Vec<NodeId> = doc
        .descendants(NodeId::ROOT)
        .filter(|&n| doc.tag(n).is_some_and(|t| tags.contains(&t)))
        .collect();
    for &n in &nodes {
        st.get_mut(n).unwrap().anchor = true;
    }
    let t = layout(&doc, &st, 800.0, 600.0, &Arial);
    let rect = |n: &NodeId| {
        let mut l = t.links.iter();
        let l = l.find(|l| l.node == Some(*n));
        l.expect("controle sem caixa").rect
    };
    (nodes.iter().map(rect).collect(), t)
}

#[test]
fn controls_have_the_sizes_of_edge() {
    let cases = [
        ("<input>", 177.0, 21.0),
        ("<input size=10>", 107.0, 21.0),
        ("<input style='font:16px Arial'>", 203.0, 24.0),
        ("<input type=number size=4>", 177.0, 21.0),
        ("<input type=color>", 50.0, 27.0),
        ("<input type=checkbox>", 13.0, 13.0),
        ("<select><option>abc</select>", 44.0, 19.0),
        ("<button>abc</button>", 37.5, 21.0),
        ("<input type=button value=abc>", 37.5, 21.0),
        (
            "<textarea rows=3 cols=30 style='font-family:Arial'></textarea>",
            231.0,
            51.0,
        ),
    ];
    for (html, w, h) in cases {
        let r = controls(html).0[0];
        assert!(
            (r.w - w).abs() < 0.2 && (r.h - h).abs() < 0.2,
            "{html}: {}x{}",
            r.w,
            r.h
        );
    }
}

#[test]
fn controls_sit_on_the_line_of_the_text() {
    let (r, t) = controls("<p>ab <input value=cd><input type=color><input type=checkbox></p>");
    let base = |s: &str| texts(&t).iter().find(|t| t.2 == s).unwrap().1;
    assert_eq!(base("ab"), base("cd"));
    assert_eq!(r[0].bottom() - base("ab"), 6.0);
    assert_eq!(r[1].bottom() - base("ab"), 6.0, "o pé da amostra");
    assert_eq!(r[2].bottom(), base("ab"));
}

#[test]
fn a_button_flows_its_content_like_text() {
    let (r, t) = controls("<button>um <b>dois</b><br>x</button>");
    assert_eq!(r[0].h, 36.0);
    let tx = texts(&t);
    assert!(tx[2].1 > tx[0].1, "{tx:?}");
    let space = tx[1].0 - tx[0].0 - 2.0 * 0.55615 * 13.3333;
    assert!(space > 5.0, "o espaço sumiu: {space}");
}

#[test]
fn a_textarea_shows_every_line() {
    // 20 colunas de 7px.
    let (r, t) = controls(
        "<textarea rows=6 style='font-family:Arial'>um\ndois xxxx xxxx xxxx xxxx xxxx\n\nfim</textarea>",
    );
    let tx = texts(&t);
    let lines: Vec<&str> = tx.iter().map(|t| t.2.trim_end()).collect();
    assert_eq!(lines, ["um", "dois xxxx xxxx xxxx", "xxxx xxxx", "fim"]);
    assert_eq!(tx[3].1 - tx[0].1, 60.0, "a linha vazia ocupa o lugar dela");
    assert!(tx.iter().all(|t| r[0].contains(t.0, t.1)));
}

#[test]
fn a_date_is_drawn_part_by_part() {
    let all =
        |html: &str| -> String { texts(&controls(html).1).into_iter().map(|t| t.2).collect() };
    let cases = [
        ("<input type=date>", "dd/mm/aaaa"),
        ("<input type=date value=2026-12-22>", "22/12/2026"),
        ("<input type=date value=2026-13-22>", "dd/mm/aaaa"),
        ("<input type=time value=14:30>", "14:30"),
        (
            "<input type=datetime-local value=2026-12-22T14:30>",
            "22/12/2026 14:30",
        ),
        ("<input type=month value=2026-12>", "dezembro de 2026"),
        ("<input type=week value=2026-W52>", "Semana 52, 2026"),
    ];
    for (html, want) in cases {
        assert_eq!(all(html), want, "{html}");
    }
    // O valor não muda o tamanho do campo.
    let (r, _) = controls("<input type=date><input type=date value=2026-12-22>");
    assert_eq!(r[0].w, r[1].w);
}

#[test]
fn a_half_typed_date_shows_until_the_value_changes() {
    use rush_forms::{Draft, Kind, Limits};
    let html = |v: &str| format!("<input type=date value='{v}'>");
    let id = {
        let doc = rush_html::parse(&html(""));
        let mut nodes = doc.descendants(NodeId::ROOT);
        nodes.find(|n| doc.is_tag(*n, "input")).unwrap()
    };
    let mut d = Draft::new(Kind::Date, "", &Limits::new(Kind::Date, None, None, None));
    d.type_char(0, '7');
    rush_style::fields::set_drafts(std::rc::Rc::new([(id, d)].into_iter().collect()));
    let shown = |v: &str| -> String {
        let t = controls(&html(v)).1;
        texts(&t).into_iter().map(|t| t.2).collect()
    };
    assert_eq!(shown(""), "07/mm/aaaa");
    assert_eq!(shown("2026-12-22"), "22/12/2026");
    rush_style::fields::reset();
}

#[test]
fn a_legend_sits_on_the_fieldset_border() {
    let css = "body{margin:0} fieldset{margin:0;border:2px solid red;padding:5px 10px} \
               legend{padding:0} #a{width:200px}";
    let t = lay(
        "<fieldset id=a><legend>ab</legend>cd</fieldset><p>z",
        css,
        400.0,
    );
    // A borda começa no meio da legenda e se abre onde ela está.
    let clips: Vec<Rect> = t
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Border { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect();
    let line = 16.0;
    assert!(clips.len() >= 3, "{clips:?}");
    assert_eq!(clips[0].y, (line - 2.0) / 2.0);
    let y = |s: &str| texts(&t).into_iter().find(|x| x.2.contains(s)).unwrap().1;
    // O conteúdo vem depois da legenda e do espaçamento.
    assert_eq!(y("cd") - y("ab"), line + 5.0);
    // Sem legenda que valha (flutuante), a borda é uma só.
    let t = lay(
        "<fieldset><legend style=float:left>ab</legend>cd</fieldset>",
        css,
        400.0,
    );
    let n = t.items.iter().filter(|i| {
        matches!(
            i,
            DisplayItem::Border { .. } | DisplayItem::RoundBorder { .. }
        )
    });
    assert_eq!(n.count(), 1);
}

#[test]
fn justify_start_is_not_flex_start_on_a_reversed_axis() {
    let at = |css: &str| {
        let t = lay(
            "<div><i>a</i><i>b</i></div>",
            &format!("body{{margin:0}} div{{display:flex;width:100px;height:100px;{css}}} i{{width:10px;height:20px;text-align:left}}"),
            300.0,
        );
        let v = texts(&t);
        let of = |s: &str| v.iter().find(|x| x.2 == s).map(|x| (x.0, x.1)).unwrap();
        (of("a"), of("b"))
    };
    let y = |css: &str| at(css).0 .1 - at("").0 .1;
    let col = "flex-direction:column-reverse;justify-content";
    assert_eq!(y(&format!("{col}:start")), 20.0);
    assert_eq!(y(&format!("{col}:flex-start")), 80.0);
    assert_eq!(y(&format!("{col}:end")), 80.0);
    assert_eq!(y(&format!("{col}:right")), 20.0);
    let x = |css: &str| at(css).0 .0;
    let row = "flex-direction:row-reverse;justify-content";
    for (k, want) in [
        ("start", 10.0),
        ("left", 10.0),
        ("flex-start", 90.0),
        ("right", 90.0),
    ] {
        assert_eq!(x(&format!("{row}:{k}")), want, "{k}");
    }
    assert_eq!(x("direction:rtl;justify-content:start"), 90.0);
    assert_eq!(x("direction:rtl;justify-content:left"), 10.0);
}

#[test]
fn line_styles_reach_the_painter() {
    use rush_gfx::Line;
    let t = lay(
        "<p></p><b>x</b>",
        "p{border:2px dashed red;border-left:0} b{display:block;outline:1px dotted red}",
        300.0,
    );
    let lines: Vec<[Line; 4]> = t
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::Border { lines, .. } => Some(*lines),
            _ => None,
        })
        .collect();
    let d = Line::Dashed;
    assert_eq!(lines, [[d, d, d, Line::Solid], [Line::Dotted; 4]]);
}

/// Cada texto pintado com a origem: `texto<nó a..b, …>`.
fn sources(html: &str, css: &str, w: f32) -> Vec<String> {
    let t = lay(html, css, w);
    crate::document_runs(&t, &Fixed)
        .iter()
        .map(|r| {
            let p: Vec<String> = r
                .pieces()
                .iter()
                .map(|p| format!("{}+{}={}+{}", p.at, p.len, p.raw, p.raw_len))
                .collect();
            format!("{}<{}>", r.text, p.join(" "))
        })
        .collect()
}

#[test]
fn painted_text_knows_where_it_came_from() {
    // Espaços juntados valem um sinal; o resto anda byte a byte.
    assert_eq!(
        sources("<p>um  dois\n três</p>", "", 800.0),
        ["um dois três<0+2=0+2 2+1=2+2 3+4=4+4 7+1=8+2 8+5=10+5>"]
    );
    // Dois nós do mesmo elemento, e o espaço antes do `<b>`.
    assert_eq!(
        sources("<p>oi <b>tu</b>!</p>", "", 800.0),
        ["oi<0+3=0+3>", "tu<0+2=0+2>", "!<0+1=0+1>"]
    );
    // Tabulação no texto preservado.
    let got = sources("<pre>a\tb</pre>", "pre{tab-size:4}", 800.0);
    assert_eq!(got, ["a   b<0+1=0+1 1+3=1+1 4+1=2+1>"]);
    // Maiúscula que cresce.
    let got = sources("<p>aﬁc</p>", "p{text-transform:uppercase}", 800.0);
    assert_eq!(got, ["AFIC<0+1=0+1 1+2=1+3 3+1=4+1>"]);
}

#[test]
fn editable_lines_without_text_have_a_place_for_the_caret() {
    // Sem edição, nada além do texto.
    assert_eq!(sources("<div>a<br><br>b</div>", "", 800.0).len(), 2);
    let html = "<div contenteditable>a<br><br>b</div>";
    assert_eq!(
        sources(html, "", 800.0),
        ["a<0+1=0+1>", "<0+0=0+0>", "<0+0=0+0>", "b<0+1=0+1>"]
    );
    // Vazio: uma linha de altura, e o conteúdo continua do tamanho dele.
    let t = lay("<div contenteditable></div><p>x</p>", "p{margin:0}", 800.0);
    let runs = crate::document_runs(&t, &Fixed);
    assert_eq!(runs.len(), 2);
    assert!(runs[1].top > runs[0].top + 10.0, "{runs:?}");
    let t = lay("<div></div><p>x</p>", "p{margin:0}", 800.0);
    assert!(crate::document_runs(&t, &Fixed)[0].top < 10.0);
    // Espaços preservados no fim continuam contando para o cursor.
    let html = "<div contenteditable style='white-space:pre-wrap'>ab  \n   </div>";
    assert_eq!(
        sources(html, "", 800.0),
        ["ab<0+4=0+4>", "<0+0=4+0>", "<0+3=5+3>"]
    );
}

#[test]
fn selection_and_caret_are_painted_with_the_text() {
    use crate::selection::{show, Shown};
    let html = "<div contenteditable>abc def</div>";
    let plain = lay(html, "", 800.0);
    let node = plain.texts[0].origin.pieces[0].node;
    let x = crate::document_runs(&plain, &Fixed)[0].x;
    let mut v = Shown {
        caret: vec![(node, 3)],
        ..Shown::default()
    };
    show(Some(v.clone()));
    let t = lay(html, "", 800.0);
    let Some(DisplayItem::Rect { rect, .. }) = t.items.get(t.texts[0].index + 1) else {
        panic!("sem cursor: {:?}", t.items);
    };
    let step = Fixed.advance("abc", &crate::document_runs(&t, &Fixed)[0].font);
    assert_eq!((rect.x, rect.w), (x + step, 1.0));
    v.ranges.insert(node, (1, 3));
    show(Some(v));
    let t = lay(html, "", 800.0);
    let Some(DisplayItem::Rect { rect, .. }) = t.items.get(t.texts[0].index - 1) else {
        panic!("sem seleção: {:?}", t.items);
    };
    assert_eq!((rect.x, rect.w), (x + step / 3.0, step * 2.0 / 3.0));
    show(None);
}

#[test]
fn copied_text_joins_lines_that_only_wrapped() {
    let html = "<p>aaaa bbbb cccc</p><p>dd<br><br>ee <b>ff</b></p><table><tr><td>x<td>y</table>";
    let t = lay(html, "", 100.0);
    let runs = crate::document_runs(&t, &Fixed);
    let (a, b) = crate::select_all_range(&runs).unwrap();
    let got = crate::extract_selected_text(&runs, a, b);
    assert_eq!(got, "aaaa bbbb cccc\n\ndd\n\nee ff\n\nx\ty");
    let all = runs
        .iter()
        .flat_map(|r| r.pieces())
        .map(|p| (p.node, (0, 99)))
        .collect();
    let got = crate::selection::selected_text(&runs, &all);
    assert_eq!(got, "aaaa bbbb cccc\n\ndd\n\nee ff\n\nx\ty");
}

#[test]
fn list_numbers_follow_start_reversed_and_value() {
    let markers = |html: &str| -> Vec<String> {
        let t = lay(html, "", 300.0);
        let dot = |i: &DisplayItem| match i {
            DisplayItem::Text { text, .. } if text.ends_with('.') => Some(text.to_string()),
            _ => None,
        };
        t.items.iter().filter_map(dot).collect()
    };
    assert_eq!(markers("<ol><li>a<li>b<li>c</ol>"), ["1.", "2.", "3."]);
    assert_eq!(markers("<ol start=0><li>a<li>b</ol>"), ["0.", "1."]);
    assert_eq!(
        markers("<ol><li>a<li value=7>b<li>c</ol>"),
        ["1.", "7.", "8."]
    );
    assert_eq!(
        markers("<ol reversed><li>a<li>b<li>c</ol>"),
        ["3.", "2.", "1."]
    );
}

/// O véu fica sob o botão em destaque e sobre o resto; o aviso que nada cobre
/// continua na lista dos fixos.
#[test]
fn fixed_boxes_go_under_what_the_page_puts_over_them() {
    let tree = lay(
        "<div class=b style='background:#010101'></div>\
         <div class=f style='top:0;z-index:10;background:#020202'></div>\
         <div class=b style='z-index:11;background:#030303'></div>\
         <div class=f style='top:50px;z-index:12;background:#040404'></div>\
         <div class=f style='top:0;left:150px;width:20px;z-index:1;background:#050505'></div>",
        "body{margin:0}.f{position:fixed;left:0;width:200px;height:50px}\
         .b{position:relative;height:20px;width:100px}",
        200.0,
    );
    let tones = |l: &[DisplayItem]| -> Vec<u8> {
        l.iter()
            .filter_map(|it| match it {
                DisplayItem::Rect { color, .. } if color.a > 0 => Some(color.r),
                _ => None,
            })
            .collect()
    };
    // O último não encosta em nada da página, mas o véu passa por cima dele.
    assert_eq!(tones(&tree.items), [1, 5, 2, 3]);
    assert_eq!(tones(&tree.fixed), [4]);
    // Stripe: o aviso de cookies é um fixo com dois filhos, um deles de vidro
    // fosco, e o véu de vidro do menu ainda está aparecendo (é do motor).
    let tree = lay(
        "<div class=f style='bottom:0;z-index:9'><p>x</p><div class=g></div></div>\
         <div class='f g' style='top:0;height:100%;z-index:10;will-change:opacity'></div>\
         <div class=m></div>",
        "body,p{margin:0}.f{position:fixed;left:0;width:200px}\
         .g{height:50px;background:#020202;backdrop-filter:blur(5px)}\
         .m{position:absolute;top:0;z-index:11;width:150px;height:600px;background:#030303}",
        200.0,
    );
    assert_eq!(tones(&tree.items), [2, 2, 3]);
    assert!(tree.fixed.is_empty());
}

/// Correios: o rodapé vem depois de um `<div style="clear:both">` vazio.
#[test]
fn an_empty_cleared_block_pushes_what_comes_after_it() {
    let t = lay(
        "<div class=f></div><div class=c></div><p>x</p>",
        "body,p{margin:0}.f{float:left;width:100%;height:80px}.c{clear:both}p{background:#010101}",
        200.0,
    );
    assert_eq!(fill(&t, 0x010101).y, 80.0);
    let t = lay(
        "<div class=f></div><div class=c></div><p>x</p>",
        "body{margin:0}.f{float:left;width:100%;height:80px}.c{clear:both;margin:10px 0}\
         p{margin:30px 0 0;background:#010101}",
        200.0,
    );
    // As margens do vazio se fundem com a do parágrafo a partir da caixa dele.
    assert_eq!(fill(&t, 0x010101).y, 100.0);
}

/// KaBuM!: a capa do carrossel, com largura em `%` e proporção, chegava a uma
/// largura infinita dentro de um flex que encolhe até o conteúdo.
#[test]
fn a_percent_wide_picture_is_not_infinite_in_max_content() {
    let t = lay(
        "<div class=o><div class=s><div class=w><div class=i><img src=x></div></div></div></div>",
        "*{margin:0}.o,.w{display:flex}.o{width:600px}.s{background:#010101}\
         .w{width:100%}.i{flex-shrink:0;width:100%;height:10px}\
         img{width:100%;aspect-ratio:2/1;display:block}",
        800.0,
    );
    let r = fills(&t, Color::rgb(1, 1, 1));
    assert!(r.iter().all(|r| r.w <= 600.0), "{r:?}");
}

/// `popover` e `dialog` modal ficam acima de tudo (até do maior `z-index`),
/// sem os recortes e as transformações de quem os contém, na ordem em que
/// entraram e cada um com o seu `::backdrop` por baixo.
#[test]
fn the_top_layer_goes_over_everything() {
    let t = lay(
        "<div class=box><dialog open data-rush-modal=2>b</dialog></div>\
         <div popover data-rush-popover-open=1>a</div><p class=top></p>",
        "*{margin:0;padding:0;border:0}\
         .box{position:relative;width:10px;height:10px;overflow:hidden;transform:translateX(5px);opacity:.5}\
         .top{position:absolute;inset:0;z-index:2147483647;background:#010101}\
         dialog{width:100px;height:50px;margin:auto;background:#020202}\
         dialog::backdrop{background:#030303}\
         [popover]{width:40px;height:40px;background:#040404}",
        300.0,
    );
    let all: Vec<&DisplayItem> = t.items.iter().chain(&t.fixed).collect();
    let at = |c: u8| {
        let i = all.iter().position(
            |it| matches!(it, DisplayItem::Rect { color, .. } if *color == Color::rgb(c, c, c)),
        );
        i.unwrap_or_else(|| panic!("falta a cor {c}"))
    };
    let order = [at(1), at(4), at(3), at(2)];
    assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    let back = all[at(3)].bounds();
    assert_eq!((back.x, back.y, back.w), (0.0, 0.0, 300.0), "a janela toda");
    let d = all[at(2)].bounds();
    assert_eq!((d.x, d.w, d.h), (100.0, 100.0, 50.0), "centrado na janela");
}

/// Células soltas num bloco ganham uma tabela anônima: o ícone e o texto do
/// aviso de cookies da Microsoft ficam lado a lado (valores do Chromium).
#[test]
fn loose_table_cells_sit_side_by_side() {
    let t = lay(
        "<div class=w><span class='a s'><u></u></span> <!-- x --> <p class=b></p></div>\
         <b class=t><i class=a></i><i class=b></i></b>",
        "*{margin:0} .w{padding:8px 0 8px 64px;width:600px} .t{display:inline-table}\
         .a,.b{display:table-cell;vertical-align:middle}\
         .a{padding:12px;width:24px;height:24px;background:#010101} .s{box-sizing:border-box}\
         u{display:block;width:24px;height:24px} .b{width:200px;height:20px;background:#020202}",
        800.0,
    );
    let (a, b) = (
        fills(&t, Color::rgb(1, 1, 1)),
        fills(&t, Color::rgb(2, 2, 2)),
    );
    assert_eq!((a[0].x, a[0].y, a[0].w, a[0].h), (64.0, 8.0, 48.0, 48.0));
    assert_eq!((b[0].x, b[0].y, b[0].h), (112.0, 8.0, 48.0));
    assert_eq!((a[1].y, b[1].y), (64.0, 64.0));
    assert_eq!(b[1].x, a[1].right());
}

/// python.org: o botão "GO" com `display: inline` continua uma caixa só, e
/// a linha que encolhe até o conteúdo cabe nela mesma.
#[test]
fn an_inline_button_keeps_its_own_box() {
    let t = lay(
        "<form><span></span> <button>\n GO \n</button></form>",
        "*{margin:0} form{display:inline-block;background:#010101} span{display:inline-block;width:30px;height:9px}\
         button{display:inline;appearance:none;border:0;padding:4px 12px;font-size:10px;background:#020202}",
        800.0,
    );
    let (f, b) = (fill(&t, 0x010101), fill(&t, 0x020202));
    assert_eq!(b.w, 34.0);
    assert_eq!(f.right(), b.right());
    assert!(b.x >= 30.0, "na mesma linha: {b:?}");
}

/// A proporção é o tamanho mínimo quando o conteúdo não cabe, e itens de
/// flex e de grade com proporção ocupam a largura deles.
#[test]
fn aspect_ratio_grows_with_content_and_fills_items() {
    let r = |css: &str, html: &str| {
        let base = ".r{aspect-ratio:2/1;background:red} i{display:block;height:200px}";
        fill(&std_lay(html, &format!("{base}{css}"), 300.0), 0xff0000)
    };
    let size = |b: Rect| (b.w, b.h);
    let tall = "<div class=r><i></i></div>";
    assert_eq!(size(r("", tall)), (300.0, 200.0));
    assert_eq!(size(r("", "<div class=r></div>")), (300.0, 150.0));
    // Com recorte ou mínimo pedido, a proporção vale.
    assert_eq!(size(r(".r{overflow:hidden}", tall)), (300.0, 150.0));
    assert_eq!(size(r(".r{min-height:0}", tall)), (300.0, 150.0));
    assert_eq!(size(r(".r{max-height:170px}", tall)), (300.0, 170.0));
    // Itens.
    let inside = |css: &str| r(css, "<div class=p><div class=r></div></div>");
    let grid = ".p{display:grid;grid-template-columns:100px 100px}";
    assert_eq!(size(inside(grid)), (100.0, 50.0));
    assert_eq!(
        size(inside(&format!("{grid}.r{{height:20px}}"))),
        (40.0, 20.0)
    );
    let col = ".p{display:flex;flex-direction:column}";
    assert_eq!(size(inside(col)), (300.0, 150.0));
    assert_eq!(
        size(inside(&format!("{col}.r{{height:50px}}"))),
        (300.0, 50.0)
    );
    let row = ".p{display:flex;height:90px}";
    assert_eq!(size(inside(row)), (180.0, 90.0));
    assert_eq!(
        size(inside(&format!("{row}.r{{width:40px}}"))),
        (40.0, 90.0)
    );
}

/// A página rola para o lado quando algo passa da janela, a não ser que ela
/// esconda o que passa.
#[test]
fn page_width_follows_what_overflows() {
    let w = |css: &str, html: &str| lay(html, css, 300.0).scroll_width;
    let wide = "<div class=w></div>";
    let css = "body{margin:0} .w{width:800px;height:10px;background:red}";
    let with = |more: &str| format!("{css}{more}");
    assert_eq!(w(css, wide), 800.0);
    assert_eq!(w(css, "<p>oi</p>"), 300.0);
    // Um `<body>` mais largo que a janela conta mesmo sem nada pintado.
    assert_eq!(w("body{margin:0;width:700px}", "<p>oi</p>"), 700.0);
    assert_eq!(w(&with("html{overflow-x:hidden}"), wide), 300.0);
    assert_eq!(w(&with("body{overflow-x:hidden}"), wide), 300.0);
    // Comum: a janela segue o `<html>`, e o `<body>` recorta.
    let both = with("html{overflow-y:scroll} body{overflow-x:hidden}");
    assert_eq!(w(&both, wide), 300.0);
    // O que um recorte ou uma caixa com rolagem segura não conta.
    let boxed = format!("<section>{wide}</section>");
    assert_eq!(w(&with("section{overflow:hidden}"), &boxed), 300.0);
    assert_eq!(w(&with("section{overflow:auto}"), &boxed), 300.0);
    // Nem os presos à janela, nem as sombras.
    assert_eq!(w(&with(".w{position:fixed;left:200px}"), wide), 300.0);
    let shadow = "body{margin:0} p{margin:0;box-shadow:0 0 50px red}";
    assert_eq!(w(shadow, "<p>oi</p>"), 300.0);
    // Texto que não quebra: a largura dele, não a folga da pintura.
    let line = lay(
        "<pre>aaaaaaaaaa</pre>",
        "pre{margin:0} body{margin:0}",
        50.0,
    );
    assert_eq!(line.scroll_width, 80.0);
}

/// Quantas ocorrências de `q`, e em quantos trechos está a primeira.
fn found(html: &str, css: &str, w: f32, q: &str) -> (usize, usize) {
    let f = crate::find::find(&lay(html, css, w), &Fixed, q, Default::default());
    (f.len(), f.first().map_or(0, |f| f.rects.len()))
}

#[test]
fn closed_details_show_only_the_summary_and_its_triangle() {
    let texts = |html: &str| -> Vec<(String, f32, f32)> {
        let t = lay(html, "body { margin: 0 }", 400.0);
        let items = t.items.iter().filter_map(|d| match d {
            DisplayItem::Text {
                x, baseline, text, ..
            } => Some((text.to_string(), *x, *baseline)),
            _ => None,
        });
        items.collect()
    };
    let inner = "<summary>Mais</summary>solto <b>negrito</b><p>par</p></details>";
    let closed = texts(&format!("<details>{inner}"));
    let words: Vec<&str> = closed.iter().map(|t| &*t.0).collect();
    assert_eq!(words, ["▸", "Mais"]);
    // O texto abre espaço para o triângulo, na mesma linha.
    assert_eq!((closed[0].1, closed[1].1 > 10.0), (0.0, true), "{closed:?}");
    assert_eq!(closed[0].2, closed[1].2);
    let open = texts(&format!("<details open>{inner}"));
    let words: Vec<&str> = open.iter().map(|t| &*t.0).collect();
    assert_eq!(words, ["▾", "Mais", "solto", "negrito", "par"]);
    // Sem marcador, sem espaço.
    let bare = texts("<details><summary style='list-style: none'>Mais</summary></details>");
    assert_eq!((bare.len(), bare[0].1), (1, 0.0));
}

#[test]
fn an_inside_marker_goes_with_the_text() {
    let x_of = |css: &str, body: &str, what: &str| {
        let t = lay(body, css, 400.0);
        t.items
            .iter()
            .find_map(|d| match d {
                DisplayItem::Text {
                    x, baseline, text, ..
                } if &**text == what => Some((*x, *baseline)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{what}"))
    };
    let css = "body, ul, p { margin: 0; padding: 0 } ul { list-style-position: inside }";
    let li = "<ul><li>texto</li></ul>";
    assert_eq!(x_of(css, li, "•").0, 0.0);
    assert!(x_of(css, li, "texto").0 > 5.0);
    // Centralizado, os dois vão juntos.
    let mid = format!("{css} li {{ text-align: center }}");
    let gap = x_of(css, li, "texto").0;
    let (m, t) = (x_of(&mid, li, "•").0, x_of(&mid, li, "texto").0);
    assert!(m > 100.0 && (t - m - gap).abs() < 0.1);
    // Antes de um bloco, o marcador tem a linha dele.
    let p = "<ul><li><p>texto</p></li></ul>";
    assert!(x_of(css, p, "texto").1 > x_of(css, p, "•").1 + 5.0);
}

#[test]
fn find_crosses_elements_and_lines_but_not_blocks() {
    let css = "body, p { margin: 0 } .off { visibility: hidden } .none { display: none }";
    let html = "<p>uma frase <b>partida</b> no meio</p><p>Coração</p>";
    assert_eq!(found(html, css, 800.0, "frase partida no"), (1, 3));
    assert_eq!(found(html, css, 800.0, "CORACAO"), (1, 1));
    assert_eq!(found(html, css, 800.0, "meio coração"), (0, 0));
    // A linha quebra em qualquer lugar da frase.
    for w in [70.0, 100.0, 140.0] {
        assert_eq!(found(html, css, w, "uma frase partida").0, 1, "{w}");
    }
    assert_eq!(found("<p>a<br>b</p>", css, 800.0, "a b"), (0, 0));
    // Expoente e hífen na quebra não ganham espaço.
    assert_eq!(found("<p>x<sup>2</sup></p>", css, 800.0, "x2"), (1, 2));
    assert_eq!(
        found("<p>guarda-<b>chuva</b></p>", css, 70.0, "a-chuva"),
        (1, 2)
    );
    // Palavra dividida entre elementos, e texto que não aparece.
    assert_eq!(
        found("<p>im<i>poss</i>ível</p>", css, 800.0, "impossivel"),
        (1, 3)
    );
    let hidden = "<p>x <span class=off>segredo</span><span class=none>segredo</span></p>\
        <div style='position:absolute;width:1px;height:1px;overflow:hidden'>segredo</div>";
    assert_eq!(found(hidden, css, 800.0, "segredo"), (0, 0));
    assert_eq!(
        found("<input value='meu valor'>", css, 800.0, "valor"),
        (1, 1)
    );
}

#[test]
fn find_boxes_are_on_the_words() {
    let t = lay("<p>um dois um</p>", "body, p { margin: 0 }", 800.0);
    let f = crate::find::find(&t, &Fixed, "um", Default::default());
    let xs: Vec<(f32, f32)> = f.iter().map(|f| (f.rects[0].x, f.rects[0].w)).collect();
    assert_eq!(xs, [(0.0, 16.0), (64.0, 16.0)]);
}

#[test]
fn find_handles_ten_thousand_matches_in_one_line() {
    let html = format!("<pre>{}</pre>", "ovo ".repeat(10_000));
    let t = lay(&html, "body, pre { margin: 0 }", 800.0);
    let at = std::time::Instant::now();
    let f = crate::find::find(&t, &Fixed, "ovo", Default::default());
    assert_eq!(f.len(), 10_000);
    assert!((f[9_999].rects[0].x - 9_999.0 * 32.0).abs() < 1.0);
    assert!(at.elapsed().as_secs() < 3, "{:?}", at.elapsed());
}

#[test]
fn select_arrow_stays_by_the_border() {
    // Texto de 144px; a seta (8px) fica entre ele e a borda, sem encostar.
    let html = "<select><option>Português (pt-BR)</select>";
    let ends = |css: &str| {
        let css = format!("body{{margin:0}} select{{font:16px x;margin:0;{css}}}");
        let t = lay(html, &css, 400.0);
        let dots = t.items.iter().filter_map(|i| match i {
            DisplayItem::RoundRect { rect, .. } if rect.w < 2.0 => Some(rect.x + rect.w / 2.0),
            _ => None,
        });
        let (lo, hi) = dots.fold((f32::MAX, f32::MIN), |m, x| (m.0.min(x), m.1.max(x)));
        (texts(&t)[0].0, lo, hi)
    };
    let text = "Português (pt-BR)".chars().count() as f32 * 8.0;
    let end = 1.0 + 4.0 + text;
    assert_eq!(ends(""), (5.0, end + 4.0, end + 12.0));
    // O `padding` afasta o texto, não a seta.
    let x = ends("padding:0 30px");
    assert_eq!(x, (35.0, end + 64.0, end + 72.0));
    // Da direita para a esquerda, ela fica do outro lado.
    assert_eq!(ends("direction:rtl"), (17.0, 5.0, 13.0));
}

/// A ordem de pintura é a de `sort_by_key`: estável entre os do mesmo lugar.
#[test]
fn ranked_items_sort_like_a_stable_sort() {
    let mut seed = 7u32;
    let mut next = |n: u32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 16) % n
    };
    for len in [0, 1, 2, 5, 40, 200] {
        let rank: Vec<u32> = (0..9).map(|_| next(6)).collect();
        let mut items: Vec<It> = (0..len)
            .map(|i| It {
                key: next(9),
                clip: None,
                fixed: false,
                layer: i,
                d: DisplayItem::PopLayer,
                tag: None,
                src: None,
            })
            .collect();
        let mut slow: Vec<(Key, u32)> = items.iter().map(|it| (it.key, it.layer)).collect();
        slow.sort_by_key(|it| rank[it.0 as usize]);
        sort_ranked(&mut items, &rank);
        let got: Vec<(Key, u32)> = items.iter().map(|it| (it.key, it.layer)).collect();
        assert_eq!(got, slow, "{len}");
    }
}

/// `line-clamp` num bloco cujo texto está dentro de outro bloco (os títulos
/// do YouTube): corta igual, e só quando esse é o único filho.
#[test]
fn line_clamp_reaches_the_only_block_inside() {
    let css = "h3{margin:0;overflow:hidden;display:-webkit-box;-webkit-line-clamp:2;\
               -webkit-box-orient:vertical} a{display:block}";
    let rows = |html: &str| {
        let t = lay(html, css, 80.0);
        let shown = texts(&t);
        let last = shown.iter().map(|x| x.1).fold(0.0, f32::max);
        let cut = shown.iter().any(|x| x.2.contains('\u{2026}'));
        (shown.iter().filter(|x| x.1 == last).count(), last, cut)
    };
    let text = "aaaaaaa bbbbbbb ccccccc ddddddd";
    let plain = rows(&format!("<h3>{text}</h3>"));
    assert!(plain.2);
    let inner = rows(&format!("<h3> <a><span>{text}</span></a> </h3>"));
    assert_eq!(inner, plain);
    let two = rows(&format!("<h3><a>{text}</a><a>x</a></h3>"));
    assert!(!two.2);
}

/// O mínimo automático de um item flex com `width` é o do conteúdo: ele
/// encolhe abaixo da largura pedida, mas não corta uma palavra.
#[test]
fn flex_items_with_a_width_still_shrink() {
    let xs = |html: &str| {
        let css = "#f{display:flex;width:100px} #f>*{flex-shrink:1} \
                   .w{width:80px} .big{width:200px} svg{display:block}";
        let t = lay(html, css, 400.0);
        texts(&t).iter().map(|x| x.0).collect::<Vec<_>>()
    };
    let start = xs("<div id=f><div>a</div></div>")[0];
    // 80 + 80 em 100: cada um fica com 50.
    let v = xs("<div id=f><div class=w>a</div><div class=w>b</div></div>");
    assert_eq!(v, [start, start + 50.0]);
    // A palavra de 10 letras (80 px) não cabe em menos.
    let v = xs("<div id=f><div class=big>aaaaaaaaaa</div><div class=big>b</div></div>");
    assert_eq!(v, [start, start + 80.0]);
    // Um desenho em `%` não segura a caixa (os ícones do YouTube).
    let icon = "<div style='width:24px'><svg width=24 height=24 style='width:100%'></svg></div>";
    let v = xs(&format!(
        "<div id=f><div style='display:flex;width:12px;flex:none'>{icon}</div><div>b</div></div>"
    ));
    assert_eq!(v, [start + 12.0]);
}
