//! Partes do agente das ferramentas de desenvolvedor que olham a árvore e o
//! layout: caminhos (seletor CSS e XPath), busca, e o realce das trilhas de
//! grades e contêineres flexíveis.

use rush_dom::{Document, NodeData, NodeId};
use rush_gfx::{Color, FontSpec, Rect, TextMeasurer};
use rush_paint::Canvas;
use rush_style::Display;
use rush_text::Fonts;

use super::devtools::{box_model, BoxModel};
use super::PageState;

/// Resultados guardados de uma busca.
const MAX_FOUND: usize = 2000;

// ------------------------------------------------------------ caminhos

/// Nome CSS seguro (`#1a` precisa de escape).
fn css_ident(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        let ok = c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii();
        if i == 0 && c.is_ascii_digit() {
            out.push_str(&format!("\\{:x} ", c as u32));
        } else {
            if !ok {
                out.push('\\');
            }
            out.push(c);
        }
    }
    out
}

fn elements(doc: &Document) -> impl Iterator<Item = NodeId> + '_ {
    doc.descendants(NodeId::ROOT)
        .filter(|&n| doc.element(n).is_some())
}

fn unique_id(doc: &Document, n: NodeId) -> Option<&str> {
    let id = doc.element(n)?.id().filter(|i| !i.is_empty())?;
    let mut same = elements(doc).filter(|&m| doc.element(m).and_then(|e| e.id()) == Some(id));
    (same.next().is_some() && same.next().is_none()).then_some(id)
}

/// Irmãos com a mesma etiqueta: `(posição a partir de 1, total)`.
fn place(doc: &Document, n: NodeId) -> (usize, usize) {
    let (mut at, mut total) = (1, 0);
    let Some(p) = doc.parent(n) else {
        return (1, 1);
    };
    for c in doc.children(p).filter(|&c| doc.tag(c) == doc.tag(n)) {
        total += 1;
        if c == n {
            at = total;
        }
    }
    (at, total)
}

/// Seletor curto que casa só este elemento: para no primeiro `id` único.
pub(super) fn css_path(doc: &Document, n: NodeId) -> String {
    let mut parts = Vec::new();
    let mut cur = Some(n);
    while let Some(x) = cur {
        let Some(e) = doc.element(x) else { break };
        if let Some(id) = unique_id(doc, x) {
            parts.push(format!("#{}", css_ident(id)));
            break;
        }
        let mut s = e.tag.to_string();
        let (at, total) = place(doc, x);
        if total > 1 {
            s.push_str(&format!(":nth-of-type({at})"));
        }
        parts.push(s);
        cur = doc.parent(x);
    }
    parts.reverse();
    parts.join(" > ")
}

/// XPath do nó. `short`: começa no `id` único mais próximo.
pub(super) fn xpath(doc: &Document, n: NodeId, short: bool) -> String {
    let mut parts = Vec::new();
    let mut cur = Some(n);
    while let Some(x) = cur {
        let name = match doc.data(x) {
            NodeData::Element(e) => {
                if let Some(id) = unique_id(doc, x).filter(|i| short && !i.contains('"')) {
                    parts.push(format!("//*[@id=\"{id}\"]"));
                    parts.reverse();
                    return parts.join("/");
                }
                e.tag.to_string()
            }
            NodeData::Text(_) => "text()".into(),
            NodeData::Comment(_) => "comment()".into(),
            _ => break,
        };
        let (at, total) = if doc.element(x).is_some() {
            place(doc, x)
        } else {
            let same = |c: &NodeId| {
                std::mem::discriminant(doc.data(*c)) == std::mem::discriminant(doc.data(x))
            };
            let kids: Vec<NodeId> = doc
                .parent(x)
                .into_iter()
                .flat_map(|p| doc.children(p))
                .filter(same)
                .collect();
            (
                kids.iter().position(|&k| k == x).map_or(1, |i| i + 1),
                kids.len(),
            )
        };
        parts.push(if total > 1 {
            format!("{name}[{at}]")
        } else {
            name
        });
        cur = doc.parent(x);
    }
    parts.reverse();
    format!("/{}", parts.join("/"))
}

// --------------------------------------------------------------- busca

/// Nós cujo nome, atributos ou texto contêm `query` (sem diferenciar
/// maiúsculas), juntos dos que já casaram um seletor ou XPath (`extra`), na
/// ordem do documento.
pub(super) fn search(doc: &Document, query: &str, extra: &[NodeId]) -> Vec<NodeId> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    // `<div`, `</div`: só etiquetas.
    let tag_only = q.starts_with('<');
    let tag = q.trim_start_matches(['<', '/']).trim_end_matches('>');
    let has = |s: &str| s.to_lowercase().contains(&q);
    doc.descendants(NodeId::ROOT)
        .filter(|&n| {
            extra.contains(&n)
                || match doc.data(n) {
                    NodeData::Element(e) => {
                        if tag_only {
                            e.tag.starts_with(tag)
                        } else {
                            e.tag.contains(&*q)
                                || e.attrs.iter().any(|a| {
                                    has(&a.name)
                                        || has(&a.value)
                                        || has(&format!("{}=\"{}\"", a.name, a.value))
                                })
                        }
                    }
                    NodeData::Text(t) => !tag_only && has(t),
                    NodeData::Comment(t) => !tag_only && has(t),
                    _ => false,
                }
        })
        .take(MAX_FOUND)
        .collect()
}

// ------------------------------------------------------- grid e flex

/// `"grid"` ou `"flex"`, se o elemento é um desses contêineres.
pub(super) fn container_kind(p: &PageState, n: NodeId) -> Option<&'static str> {
    match p.live.as_ref()?.styles().get(n)?.display {
        Display::Grid | Display::InlineGrid => Some("grid"),
        Display::Flex | Display::InlineFlex => Some("flex"),
        _ => None,
    }
}

/// Cores dos realces ligados, em rodízio.
const INKS: [(u8, u8, u8); 5] = [
    (148, 92, 255),
    (0, 150, 136),
    (233, 102, 44),
    (214, 51, 132),
    (33, 118, 217),
];

/// Pinta as trilhas (ou os itens) de cada contêiner marcado, em px de
/// dispositivo.
pub(super) fn paint_containers(
    list: &[NodeId],
    p: &PageState,
    fonts: &Fonts,
    s: f32,
    c: &mut Canvas,
    scroll: (f32, f32),
) {
    for (i, &n) in list.iter().enumerate() {
        let Some(b) = box_model(p, n) else { continue };
        let (r, g, bl) = INKS[i % INKS.len()];
        let ink = Color::rgb(r, g, bl);
        let soft = Color::rgba(r, g, bl, 46);
        let (dx, dy) = if b.fixed { (0.0, 0.0) } else { scroll };
        let dev = |r: Rect| Rect::new(r.x * s - dx, r.y * s - dy, r.w * s, r.h * s);
        outline(c, dev(b.border_box), 1.5 * s, ink);
        let lines = p.live.as_ref().and_then(|l| l.tree.grids.get(&n));
        match (container_kind(p, n), lines) {
            (Some("grid"), Some(lines)) => {
                let cb = b.content_box;
                for (k, &(x, w)) in lines.cols.iter().enumerate() {
                    let col = dev(Rect::new(cb.x + x, cb.y, w, cb.h));
                    dashed(c, col, s, ink, true);
                    if let Some(&(nx, _)) = lines.cols.get(k + 1) {
                        c.fill_rect(dev(Rect::new(cb.x + x + w, cb.y, nx - x - w, cb.h)), soft);
                    }
                    badge(c, fonts, col.x, col.y, s, &(k + 1).to_string(), ink);
                    if k + 1 == lines.cols.len() {
                        badge(c, fonts, col.right(), col.y, s, &(k + 2).to_string(), ink);
                    }
                }
                for (k, &(y, h)) in lines.rows.iter().enumerate() {
                    let row = dev(Rect::new(cb.x, cb.y + y, cb.w, h));
                    dashed(c, row, s, ink, false);
                    if let Some(&(ny, _)) = lines.rows.get(k + 1) {
                        c.fill_rect(dev(Rect::new(cb.x, cb.y + y + h, cb.w, ny - y - h)), soft);
                    }
                    if k > 0 {
                        badge(c, fonts, row.x, row.y, s, &(k + 1).to_string(), ink);
                    }
                    if k + 1 == lines.rows.len() {
                        badge(c, fonts, row.x, row.bottom(), s, &(k + 2).to_string(), ink);
                    }
                }
            }
            _ => {
                // Flex: o espaço livre em volta dos itens fica tingido.
                let items: Vec<Rect> = p
                    .page
                    .doc
                    .element_children(n)
                    .filter_map(|k| box_model(p, k))
                    .map(|m: BoxModel| dev(m.margin_box))
                    .filter(|r| r.w > 0.0 && r.h > 0.0)
                    .collect();
                for r in free_space(dev(b.content_box), &items) {
                    c.fill_rect(r, soft);
                }
                for r in items {
                    dashed(c, r, s, ink, true);
                    dashed(c, r, s, ink, false);
                }
            }
        }
    }
}

/// O que sobra de `area` fora de `holes`, em retângulos.
fn free_space(area: Rect, holes: &[Rect]) -> Vec<Rect> {
    let mut out = vec![area];
    for h in holes {
        let mut next = Vec::with_capacity(out.len() + 3);
        for a in out {
            let i = a.intersect(h);
            if i.w <= 0.0 || i.h <= 0.0 {
                next.push(a);
                continue;
            }
            for r in [
                Rect::new(a.x, a.y, a.w, i.y - a.y),
                Rect::new(a.x, i.bottom(), a.w, a.bottom() - i.bottom()),
                Rect::new(a.x, i.y, i.x - a.x, i.h),
                Rect::new(i.right(), i.y, a.right() - i.right(), i.h),
            ] {
                if r.w > 0.01 && r.h > 0.01 {
                    next.push(r);
                }
            }
        }
        out = next;
        if out.len() > 4096 {
            break;
        }
    }
    out
}

fn outline(c: &mut Canvas, r: Rect, w: f32, col: Color) {
    c.fill_rect(Rect::new(r.x, r.y, r.w, w), col);
    c.fill_rect(Rect::new(r.x, r.bottom() - w, r.w, w), col);
    c.fill_rect(Rect::new(r.x, r.y, w, r.h), col);
    c.fill_rect(Rect::new(r.right() - w, r.y, w, r.h), col);
}

/// Tracejado nas bordas da esquerda e da direita (`vertical`) ou em cima e
/// embaixo.
fn dashed(c: &mut Canvas, r: Rect, s: f32, col: Color, vertical: bool) {
    let (dash, gap, w) = (5.0 * s, 4.0 * s, s.max(1.0));
    let len = if vertical { r.h } else { r.w };
    let mut at = 0.0;
    while at < len.min(20_000.0) {
        let d = dash.min(len - at);
        if vertical {
            c.fill_rect(Rect::new(r.x, r.y + at, w, d), col);
            c.fill_rect(Rect::new(r.right() - w, r.y + at, w, d), col);
        } else {
            c.fill_rect(Rect::new(r.x + at, r.y, d, w), col);
            c.fill_rect(Rect::new(r.x + at, r.bottom() - w, d, w), col);
        }
        at += dash + gap;
    }
}

/// Número de uma linha da grade.
fn badge(c: &mut Canvas, fonts: &Fonts, x: f32, y: f32, s: f32, text: &str, col: Color) {
    let f = FontSpec {
        weight: 600,
        bold: true,
        ..FontSpec::new(10.0 * s)
    };
    let w = fonts.advance(text, &f) + 8.0 * s;
    let r = Rect::new((x - w / 2.0).max(0.0), (y - 7.0 * s).max(0.0), w, 14.0 * s);
    c.fill_round_rect(r, 4.0 * s, col);
    c.draw_text(fonts, r.x + 4.0 * s, r.y + 10.5 * s, text, &f, Color::WHITE);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_tag(doc: &Document, tag: &str, nth: usize) -> NodeId {
        elements(doc)
            .filter(|&n| doc.tag(n) == Some(tag))
            .nth(nth)
            .unwrap()
    }

    const PAGE: &str =
        "<html><head></head><body><div id=x><p>um</p><p class='a b'>Dois <i>três</i></p></div>\
         <div id='1a'><b>q</b></div><div id=dup></div><div id=dup><u>z</u></div></body></html>";

    #[test]
    fn paths_are_unique_and_short() {
        let doc = rush_html::parse(PAGE);
        let p = by_tag(&doc, "p", 1);
        assert_eq!(css_path(&doc, p), "#x > p:nth-of-type(2)");
        assert_eq!(css_path(&doc, by_tag(&doc, "b", 0)), "#\\31 a > b");
        // Um `id` repetido não identifica ninguém.
        assert_eq!(
            css_path(&doc, by_tag(&doc, "u", 0)),
            "html > body > div:nth-of-type(4) > u"
        );
        assert_eq!(xpath(&doc, p, true), "//*[@id=\"x\"]/p[2]");
        assert_eq!(xpath(&doc, p, false), "/html/body/div[1]/p[2]");
        let text = doc.children(p).next().unwrap();
        assert_eq!(xpath(&doc, text, false), "/html/body/div[1]/p[2]/text()");
    }

    #[test]
    fn search_covers_names_attributes_and_text() {
        let doc = rush_html::parse(PAGE);
        let p = by_tag(&doc, "p", 1);
        assert!(search(&doc, "A B", &[]).contains(&p));
        assert!(search(&doc, "class=\"a", &[]).contains(&p));
        assert_eq!(search(&doc, "TRÊS", &[]).len(), 1);
        assert_eq!(search(&doc, "<p", &[]).len(), 2);
        assert!(search(&doc, "  ", &[]).is_empty());
        // O resultado de um seletor entra na ordem do documento.
        let u = by_tag(&doc, "u", 0);
        assert_eq!(search(&doc, "nada-disso", &[u]), [u]);
    }

    #[test]
    fn free_space_leaves_only_the_gaps() {
        let a = Rect::new(0.0, 0.0, 100.0, 10.0);
        let holes = [
            Rect::new(0.0, 0.0, 40.0, 10.0),
            Rect::new(60.0, 0.0, 40.0, 10.0),
        ];
        assert_eq!(free_space(a, &holes), [Rect::new(40.0, 0.0, 20.0, 10.0)]);
        assert!(free_space(a, &[a]).is_empty());
    }
}
