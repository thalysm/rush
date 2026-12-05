use super::*;
use rush_css::parse_stylesheet;
use rush_gfx::LineMetrics;
use rush_style::{compute_styles, StyleContext};

/// Fonte monoespaçada fictícia: cada caractere mede metade do tamanho.
struct Fixed;

impl TextMeasurer for Fixed {
    fn advance(&self, text: &str, font: &FontSpec) -> f32 {
        text.chars().count() as f32 * (font.size * 0.5 + font.letter_spacing)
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
