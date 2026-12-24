//! `position: sticky`: até onde a caixa anda e em relação a quê.

use super::*;
use crate::sticky::{offsets, Stuck};

const W: f32 = 300.0;
const H: f32 = 200.0;

fn by_id(doc: &Document, id: &str) -> NodeId {
    let is = |n: &NodeId| doc.element(*n).and_then(|e| e.id()) == Some(id);
    doc.descendants(NodeId::ROOT).find(is).unwrap()
}

struct P {
    doc: Document,
    tree: LayoutTree,
}

/// Diagrama com as caixas de `rolled` (id, x, y) roladas.
fn stuck(html: &str, css: &str, rolled: &[(&str, f32, f32)]) -> P {
    let doc = rush_html::parse(html);
    let css = format!("body{{margin:0;font:16px/20px x}} {css}");
    let ctx = StyleContext {
        viewport_w: W,
        viewport_h: H,
        dark: false,
    };
    let mut st = compute_styles(&doc, &[parse_stylesheet(&css)], &ctx);
    st.all_boxes = true;
    let scrolls = rolled
        .iter()
        .map(|(id, x, y)| (by_id(&doc, id), [*x, *y]))
        .collect();
    let tree = crate::layout_with_scrolls(
        &doc,
        &st,
        W,
        H,
        &Fixed,
        &Images::new(),
        [0.0, 0.0],
        &scrolls,
    );
    P { doc, tree }
}

impl P {
    /// Onde a caixa de `id` aparece na janela, com a página em `y`.
    fn at(&self, id: &str, y: f32) -> (f32, f32) {
        let n = by_id(&self.doc, id);
        let r = self.tree.links.iter().find(|l| l.node == Some(n)).unwrap();
        let mut s = Stuck::new(&self.doc, &self.tree.sticky);
        s.scrolled(Rect::new(0.0, y, W, H), &|_| [0.0; 2]);
        let [dx, dy] = s.shift(n, false);
        (r.rect.x + dx, r.rect.y + dy - y)
    }
}

const LONG: &str = "<div style='height:3000px'></div>";

#[test]
fn stays_inside_its_container_with_padding_and_margins() {
    let p = stuck(
        &format!(
            "<div id=c><div id=s>a</div><div id=dentro style='height:500px'></div></div>{LONG}"
        ),
        "#c{padding:30px 0} #s{position:sticky;top:10px;height:40px;margin-bottom:7px}",
        &[],
    );
    assert_eq!(p.at("s", 0.0).1, 30.0);
    assert_eq!(p.at("s", 100.0).1, 10.0);
    // Conteúdo de 30 a 577; a margem de baixo conta: para em 530.
    assert_eq!(p.at("s", 560.0).1, -30.0);
}

#[test]
fn bottom_and_both_insets() {
    let p = stuck(
        "<div style='height:500px'></div><div id=s>a</div><div style='height:500px'></div>",
        "#s{position:sticky;bottom:0;top:0;height:40px}",
        &[],
    );
    // Abaixo da janela: encosta embaixo. Acima dela: encosta em cima.
    assert_eq!(p.at("s", 0.0).1, H - 40.0);
    assert_eq!(p.at("s", 400.0).1, 100.0);
    assert_eq!(p.at("s", 700.0).1, 0.0);
    // Não cabe entre os dois recuos: vale o de cima.
    let p = stuck(
        &format!("<div id=s>a</div>{LONG}"),
        "#s{position:sticky;top:10px;bottom:10px;height:400px}",
        &[],
    );
    assert_eq!(p.at("s", 100.0).1, 10.0);
}

#[test]
fn inside_scrolling_boxes() {
    let css = "#sc{height:100px;overflow:auto;width:200px} #s{position:sticky;top:5px;height:20px}
        .c{height:400px} #f{position:sticky;bottom:0;height:20px} #l{position:sticky;left:0;width:50px;flex:none}";
    let html = "<div style='height:30px'></div><div id=sc><div>x</div><div id=s>a</div>
        <div class=c></div><div id=f>b</div></div>";
    let parado = stuck(html, css, &[]);
    assert_eq!(parado.at("s", 0.0).1, 50.0);
    assert_eq!(
        parado.at("f", 0.0).1,
        110.0,
        "o rodapé aparece sem rolar nada"
    );
    let rolado = stuck(html, css, &[("sc", 0.0, 150.0)]);
    assert_eq!(rolado.at("s", 0.0).1, 35.0);
    assert_eq!(rolado.at("f", 0.0).1, 110.0);
    // A página rola junto com a caixa.
    assert_eq!(rolado.at("s", 20.0).1, 15.0);
    let lado = stuck(
        "<div id=sc><div style='display:flex;width:600px'><div id=l>a</div><div class=c style='width:550px;flex:none'></div></div></div>",
        css,
        &[("sc", 60.0, 0.0)],
    );
    assert_eq!(lado.at("l", 0.0).0, 0.0);
}

/// `hidden` é contêiner de rolagem (não rola: nada anda); `clip` não é.
#[test]
fn hidden_holds_it_and_clip_does_not() {
    let html = format!("<div id=w><div id=s>a</div>{LONG}</div>");
    let css = "#s{position:sticky;top:0;height:20px}";
    let p = stuck(&html, &format!("{css} #w{{overflow:hidden}}"), &[]);
    assert_eq!(p.at("s", 300.0).1, -300.0);
    let p = stuck(&html, &format!("{css} #w{{overflow-x:clip}}"), &[]);
    assert_eq!(p.at("s", 300.0).1, 0.0);
}

#[test]
fn in_grid_and_flex_items_moved_after_layout() {
    let p = stuck(
        "<div id=g><div class=b></div><div id=s>a</div><div class=m></div></div>",
        "#g{display:grid;grid-template-rows:auto auto 1fr} .b{height:91px} .m{height:4000px}
         #s{position:sticky;top:0;height:60px}",
        &[],
    );
    assert_eq!(p.at("s", 0.0).1, 91.0);
    assert_eq!(p.at("s", 500.0).1, 0.0);
    let p = stuck(
        &format!("<div id=g><div style='height:90px;width:10px'></div><div id=s>a</div><div class=m></div></div>{LONG}"),
        "#g{display:flex} .m{height:1000px;width:10px} #s{position:sticky;top:0;align-self:end;height:60px}
         #s{bottom:0}",
        &[],
    );
    assert_eq!(p.at("s", 0.0).1, H - 60.0);
}

#[test]
fn nested_ones_add_up_once() {
    let p = stuck(
        &format!(
            "<div style='height:50px'></div><div id=f>
             <div id=d>a</div><div style='height:100px'></div></div>{LONG}"
        ),
        "#f{position:sticky;top:0;height:150px} #d{position:sticky;top:30px;height:20px}",
        &[],
    );
    assert_eq!(p.at("f", 40.0).1, 10.0);
    // O de fora já está preso: o de dentro só anda o que falta para os 30.
    assert_eq!(p.at("f", 500.0).1, 0.0);
    assert_eq!(p.at("d", 500.0).1, 30.0);
    let own = offsets(&p.tree.sticky, Rect::new(0.0, 500.0, W, H), &|_| [0.0; 2]);
    assert!(own.contains(&(0.0, 30.0)) && own.contains(&(0.0, 450.0)));
}

#[test]
fn table_headers_and_rows() {
    let rows = "<tr><td>x</td></tr>".repeat(40);
    let html = |head: &str| {
        format!("<div style='height:40px'></div><table>{head}<tbody>{rows}</tbody></table>{LONG}")
    };
    let css = "table{border-spacing:0} td,th{padding:0;line-height:20px} .s{position:sticky;top:0}";
    for head in [
        "<thead><tr><th id=h class=s>a</th></tr></thead>",
        "<thead class=s><tr><th id=h>a</th></tr></thead>",
        "<thead><tr class=s><th id=h>a</th></tr></thead>",
    ] {
        let p = stuck(&html(head), css, &[]);
        assert_eq!(p.at("h", 0.0).1, 40.0, "{head}");
        assert_eq!(p.at("h", 300.0).1, 0.0, "{head}");
        // Sai com a tabela: 41 linhas de 20 px a partir de 40.
        assert_eq!(p.at("h", 855.0).1, -15.0, "{head}");
    }
}
