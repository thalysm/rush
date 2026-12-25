//! Trilhas de grades: `subgrid` de linhas, `fit-content()` e proporção.

use super::*;

fn grids(t: &LayoutTree) -> Vec<Arc<GridLines>> {
    let mut v: Vec<_> = t.grids.iter().map(|(n, g)| (*n, g.clone())).collect();
    v.sort_by_key(|g| g.0);
    v.into_iter().map(|g| g.1).collect()
}

fn sizes(v: &[(f32, f32)]) -> Vec<f32> {
    v.iter().map(|t| t.1).collect()
}

/// Topo de cada fundo pintado.
fn tops(t: &LayoutTree) -> Vec<(f32, f32)> {
    let of = |i: &DisplayItem| match i {
        DisplayItem::Rect { rect, .. } => Some((rect.y, rect.h)),
        _ => None,
    };
    t.items.iter().filter_map(of).collect()
}

#[test]
fn rows_of_a_subgrid_are_the_parent_rows() {
    // Dois cartões de três linhas: título, texto e rodapé alinhados.
    let t = lay(
        "<div id=g><section><b style='height:20px'></b><i style='height:90px'></i><u></u></section>\
         <section><b style='height:50px'></b><i style='height:10px'></i><u></u></section></div>",
        "body{margin:0} #g{display:grid;grid-template-columns:100px 100px;row-gap:5px}
         section{display:grid;grid-row:span 3;grid-template-rows:subgrid;padding:4px 0}
         b,i,u{display:block} u{height:7px;background:red}",
        400.0,
    );
    let outer = &grids(&t)[0];
    assert_eq!(sizes(&outer.rows), [54.0, 90.0, 11.0]);
    // Os rodapés ficam na mesma altura nos dois.
    assert_eq!(tops(&t), [(154.0, 7.0); 2]);
}

#[test]
fn subgrid_rows_may_have_their_own_gap() {
    let t = lay(
        "<div id=g><section><u></u><u></u></section></div>",
        "body{margin:0} #g{display:grid;grid-template-rows:30px 30px;row-gap:10px}
         section{display:grid;grid-row:span 2;grid-template-rows:subgrid}
         u{display:block;background:red}",
        400.0,
    );
    assert_eq!(tops(&t), [(0.0, 30.0), (40.0, 30.0)]);
}

#[test]
fn fit_content_track_stops_at_the_limit() {
    let t = lay(
        "<div><p>aaaa bbbb cccc dddd</p><p>aa</p></div>",
        "body,p{margin:0} div{display:grid;width:400px;
         grid-template-columns:fit-content(100px) fit-content(100px) 1fr}",
        800.0,
    );
    assert_eq!(sizes(&grids(&t)[0].cols), [100.0, 16.0, 284.0]);
}

#[test]
fn aspect_ratio_is_a_minimum_for_flex_and_grid() {
    for display in ["flex", "grid", "block"] {
        let t = lay(
            "<div><p></p></div>",
            &format!(
                "body,p{{margin:0}} p{{height:300px;width:10px}}
                 div{{display:{display};width:200px;aspect-ratio:2;background:red}}"
            ),
            800.0,
        );
        assert_eq!(tops(&t), [(0.0, 300.0)], "{display}");
        let t = lay(
            "<div><p></p></div>",
            &format!(
                "body,p{{margin:0}} p{{height:30px;width:10px}}
                 div{{display:{display};width:200px;aspect-ratio:2;background:red}}"
            ),
            800.0,
        );
        assert_eq!(tops(&t), [(0.0, 100.0)], "{display}");
    }
}

/// A lista de notícias do crates.io: as datas mandam na primeira coluna,
/// com o recuo da linha, que é um `subgrid` dentro de outro.
#[test]
fn items_of_a_subgrid_size_the_parent_columns() {
    let css = "body{margin:0} ul,li{padding:0;margin:0}
         ul{display:grid;grid-template-columns:auto 1fr;column-gap:10px;width:400px}
         li,p{display:grid;grid-column:1/-1;grid-template-columns:subgrid;margin:0}
         b{display:block;width:50px;height:9px;background:red} s{display:block}";
    let cols = |html: &str| sizes(&grids(&lay(html, css, 800.0))[0].cols);
    let one = "<ul><li><p style='padding:0 5px 0 20px'><b></b><s></s></p></li>";
    assert_eq!(cols(one), [70.0, 320.0]);
    // Fora de ordem, e o maior de duas linhas.
    let two = format!("{one}<li><s style='order:1'></s><b style='width:90px'></b></li></ul>");
    assert_eq!(cols(&two), [90.0, 300.0]);
    // Só o recuo, sem itens; e o que ocupa as duas não pesa na `auto`.
    assert_eq!(
        cols("<ul><li style='padding-left:7px'></li></ul>"),
        [7.0, 383.0]
    );
    let wide = "<ul><li><b style='grid-column:1/3;width:300px'></b></li></ul>";
    assert_eq!(cols(wide), [0.0, 390.0]);
}

#[test]
fn a_subgrid_with_uneven_padding_keeps_the_parent_lines() {
    let t = lay(
        "<div id=g><section><i></i><u></u></section></div>",
        "body{margin:0} #g{display:grid;grid-template-columns:100px 100px}
         section{display:grid;grid-column:span 2;grid-template-columns:subgrid;padding-left:30px}
         i,u{display:block;height:5px} u{background:red}",
        400.0,
    );
    let x = t.items.iter().find_map(|i| match i {
        DisplayItem::Rect { rect, .. } => Some((rect.x, rect.w)),
        _ => None,
    });
    assert_eq!(x, Some((100.0, 100.0)));
}
