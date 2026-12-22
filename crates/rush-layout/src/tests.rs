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
        &std::collections::HashMap::new(),
    );
    assert_eq!(tree.sticky.len(), 1);
    let sb = &tree.sticky[0];
    assert_eq!(
        crate::sticky_offset(sb, Rect::new(0.0, 0.0, 200.0, 100.0), &[]),
        (0.0, 10.0)
    );
    assert_eq!(
        crate::sticky_offset(sb, Rect::new(0.0, 80.0, 200.0, 100.0), &[]),
        (0.0, 90.0)
    );
    // Clampado no limite inferior do contêiner (bounds.bottom() - rect.h = 300 - 40 = 260).
    assert_eq!(
        crate::sticky_offset(sb, Rect::new(0.0, 500.0, 200.0, 100.0), &[]),
        (0.0, 260.0)
    );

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
    let mut bscroll = std::collections::HashMap::new();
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
        &std::collections::HashMap::new(),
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
    // <audio> without controls is display:none; <audio controls> is 300x40; <video controls> is 300x150.
    let bar_bg = fills(&tree, Color::rgba(24, 26, 32, 245));
    assert_eq!(bar_bg.len(), 1, "expected 1 audio controls bar");
    assert_eq!(bar_bg[0].w, 300.0);
    assert_eq!(bar_bg[0].h, 40.0);

    let video_bar = fills(&tree, Color::rgba(24, 26, 32, 215));
    assert_eq!(video_bar.len(), 1, "expected 1 video overlay controls bar");
    assert_eq!(video_bar[0].w, 300.0);
    assert_eq!(video_bar[0].h, 40.0);

    let time_texts: Vec<_> = tree
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::Text { text, .. } if text.contains('/') => Some(text.as_ref()),
            _ => None,
        })
        .collect();
    assert_eq!(
        time_texts.len(),
        2,
        "expected mm:ss / mm:ss on both audio and video"
    );
    assert_eq!(time_texts[0], "00:00 / --:--");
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
fn grid_area_spanning_rows_sizes_the_last_row() {
    // `side` ocupa as duas linhas; o rodapé vem depois dela, sem buraco
    // entre `a` e `b`.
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
    assert_eq!(r(Color::rgb(0, 0, 255)).y, 40.0);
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
    let scrolls = HashMap::new();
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
            let l = t
                .links
                .iter()
                .find(|l| rush_style::anchor_node(&l.href) == Some(n));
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

/// Células de uma linha têm a mesma altura, e o conteúdo fica no lugar do
/// `vertical-align`; células sem linha formam uma anônima.
#[test]
fn table_cells_share_the_row_height_and_align_vertically() {
    let texts = |html: &str| {
        let css = ".t{display:table;height:100%} td{padding:0}\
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
