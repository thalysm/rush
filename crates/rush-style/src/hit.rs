//! Quem está sob um ponto, na ordem de pintura.
//!
//! O alvo do ponteiro é o elemento pintado por último ali, não o mais fundo
//! da árvore: uma camada `position: fixed` rasa cobre o conteúdo aninhado
//! que ficou embaixo. A ordem segue o CSS 2.1 (apêndice E): dentro de cada
//! contexto de empilhamento, `z-index` negativo, conteúdo em fluxo,
//! posicionados com `z-index` automático ou zero e, por cima, os positivos.
//!
//! Também valem `pointer-events: none`, `visibility: hidden` e os recortes
//! de `overflow` dos blocos contêineres.

use std::cmp::Ordering;
use std::collections::HashMap;

use rush_dom::{Document, NodeId};
use rush_gfx::Rect;

use crate::{Blend, ComputedStyle, Position, Styles};

/// Caixa de borda de um elemento: px CSS do documento, ou da janela quando
/// `fixed`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HitBox {
    pub rect: Rect,
    pub fixed: bool,
}

/// Um degrau da ordem de pintura dentro de um contexto de empilhamento.
#[derive(Clone, Copy, Debug)]
struct Step {
    z: i32,
    /// Posicionados pintam sobre o conteúdo em fluxo do mesmo nível.
    lifted: bool,
    node: NodeId,
    /// Contexto de verdade (`false`: posicionado com `z-index: auto`, cujos
    /// descendentes posicionados empilham no contexto de fora).
    context: bool,
}

/// `(sai do fluxo de pintura, cria contexto, z)`: as mesmas regras do
/// layout (`rush-layout`), para o alvo ser o que se vê.
fn stacking(s: &ComputedStyle) -> (bool, bool, i32) {
    let positioned = s.is_positioned();
    let z = if positioned { s.z_index } else { None };
    let effects = s.opacity < 1.0
        || s.isolate
        || s.has_transform()
        || s.has_filter()
        || s.blend != Blend::Normal
        || s.will_animate
        || s.mask.as_ref().is_some_and(|m| m.is_active())
        || s.ext.as_ref().is_some_and(|e| e.clip_path.is_some());
    let context =
        z.is_some() || effects || matches!(s.position, Position::Fixed | Position::Sticky);
    (positioned || effects, context, z.unwrap_or(0))
}

fn contains(b: &HitBox, x: f32, y: f32, scroll: (f32, f32), axes: [bool; 2]) -> bool {
    let (px, py) = if b.fixed {
        (x, y)
    } else {
        (x + scroll.0, y + scroll.1)
    };
    let r = &b.rect;
    (!axes[0] || (px >= r.x && px < r.x + r.w)) && (!axes[1] || (py >= r.y && py < r.y + r.h))
}

/// O ponto está fora do recorte de algum bloco contêiner de `n`?
fn clipped_out(
    doc: &Document,
    styles: &Styles,
    lookup: &dyn Fn(NodeId) -> Option<HitBox>,
    n: NodeId,
    (x, y): (f32, f32),
    scroll: (f32, f32),
) -> bool {
    // `clip: rect(...)` recorta também a própria caixa.
    let cut = |n: NodeId, s: &ComputedStyle| {
        lookup(n).is_some_and(|b| {
            s.clip_rect(b.rect)
                .is_some_and(|rect| !contains(&HitBox { rect, ..b }, x, y, scroll, [true; 2]))
        })
    };
    if styles.get(n).is_some_and(|s| cut(n, s)) {
        return true;
    }
    let mut pos = styles.get(n).map_or(Position::Static, |s| s.position);
    let mut cur = doc.parent(n);
    while let Some(p) = cur {
        cur = doc.parent(p);
        // O `overflow` da raiz e do `body` vale para a janela.
        let root_like = cur.map_or(true, |g| {
            g == NodeId::ROOT || doc.parent(g) == Some(NodeId::ROOT)
        });
        let Some(s) = styles.get(p) else { continue };
        let holds = match pos {
            Position::Fixed => s.contains_fixed(),
            Position::Absolute => s.is_positioned() || s.contains_fixed(),
            _ => true,
        };
        if !holds {
            continue;
        }
        pos = s.position;
        if cut(p, s) {
            return true;
        }
        if s.clips() && !root_like {
            if let Some(b) = lookup(p) {
                if !contains(&b, x, y, scroll, s.overflow) {
                    return true;
                }
            }
        }
    }
    false
}

/// Elementos sob o ponto `(x, y)` da janela, de cima para baixo. `lookup`
/// dá a caixa de um elemento e `all` percorre as que existem.
pub fn hits_at(
    doc: &Document,
    styles: Option<&Styles>,
    all: &mut dyn Iterator<Item = (NodeId, HitBox)>,
    lookup: &dyn Fn(NodeId) -> Option<HitBox>,
    (x, y): (f32, f32),
    scroll: (f32, f32),
) -> Vec<NodeId> {
    let mut found: Vec<(NodeId, Vec<Step>)> = Vec::new();
    for (n, b) in all {
        if !contains(&b, x, y, scroll, [true; 2])
            || n.index() >= doc.len()
            || doc.element(n).is_none()
            || !doc.is_connected(n)
        {
            continue;
        }
        if let Some(st) = styles {
            if st
                .get(n)
                .is_some_and(|s| s.inh().pointer_events_none || !s.visible)
                || clipped_out(doc, st, lookup, n, (x, y), scroll)
            {
                continue;
            }
        }
        found.push((n, steps(doc, styles, n)));
    }
    if found.len() > 1 {
        let order = preorder(doc);
        found.sort_by(|a, b| compare(b, a, &order));
    }
    found.into_iter().map(|(n, _)| n).collect()
}

/// Caminho de `n` pelos contextos de empilhamento, de fora para dentro.
fn steps(doc: &Document, styles: Option<&Styles>, n: NodeId) -> Vec<Step> {
    let mut chain = vec![n];
    let mut cur = doc.parent(n);
    while let Some(p) = cur {
        chain.push(p);
        cur = doc.parent(p);
    }
    let mut out: Vec<Step> = Vec::new();
    for &a in chain.iter().rev() {
        let Some(s) = styles.and_then(|st| st.get(a)) else {
            continue;
        };
        let (lifted, context, z) = stacking(s);
        if lifted {
            while out.last().is_some_and(|l| !l.context) {
                out.pop();
            }
            out.push(Step {
                z,
                lifted: true,
                node: a,
                context,
            });
        }
    }
    if out.last().map_or(true, |l| l.node != n) {
        out.push(Step {
            z: 0,
            lifted: false,
            node: n,
            context: false,
        });
    }
    out
}

fn compare(
    a: &(NodeId, Vec<Step>),
    b: &(NodeId, Vec<Step>),
    order: &HashMap<NodeId, u32>,
) -> Ordering {
    let seq = |n: NodeId| order.get(&n).copied().unwrap_or(u32::MAX);
    let mut i = 0;
    loop {
        match (a.1.get(i), b.1.get(i)) {
            (Some(p), Some(q)) => {
                if p.node == q.node {
                    i += 1;
                    continue;
                }
                return (p.z, p.lifted)
                    .cmp(&(q.z, q.lifted))
                    .then_with(|| seq(p.node).cmp(&seq(q.node)));
            }
            // O próprio dono do contexto pinta embaixo de tudo que está
            // dentro, até do `z-index` negativo.
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (None, None) => return Ordering::Equal,
        }
    }
}

fn preorder(doc: &Document) -> HashMap<NodeId, u32> {
    doc.deep_nodes()
        .into_iter()
        .filter(|&n| doc.element(n).is_some())
        .zip(0u32..)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compute_styles, StyleContext};

    /// Monta o documento com uma caixa por id (as outras cobrem tudo).
    fn hit(
        html: &str,
        boxes: &[(&str, [f32; 4], bool)],
        x: f32,
        y: f32,
        scroll: f32,
    ) -> Vec<String> {
        let doc = rush_html::parse(html);
        let css: String = doc
            .descendants(NodeId::ROOT)
            .filter(|&n| doc.element(n).is_some_and(|e| &*e.tag == "style"))
            .map(|n| doc.text_content(n))
            .collect();
        let sheets = [rush_css::parse_stylesheet(&css)];
        let ctx = StyleContext {
            viewport_w: 800.0,
            viewport_h: 600.0,
            dark: false,
        };
        let styles = compute_styles(&doc, &sheets, &ctx);
        let map: HashMap<NodeId, HitBox> = doc
            .descendants(NodeId::ROOT)
            .filter_map(|n| {
                let id = doc.element(n)?.attr("id")?;
                let (_, r, fixed) = boxes.iter().find(|b| b.0 == id)?;
                Some((
                    n,
                    HitBox {
                        rect: Rect::new(r[0], r[1], r[2], r[3]),
                        fixed: *fixed,
                    },
                ))
            })
            .collect();
        hits_at(
            &doc,
            Some(&styles),
            &mut map.iter().map(|(&n, &b)| (n, b)),
            &|n| map.get(&n).copied(),
            (x, y),
            (0.0, scroll),
        )
        .into_iter()
        .filter_map(|n| doc.element(n)?.attr("id").map(str::to_string))
        .collect()
    }

    const FULL: [f32; 4] = [0.0, 0.0, 100.0, 100.0];

    #[test]
    fn shallow_overlay_beats_deep_content() {
        let html = "<style>#o{position:absolute}</style>\
            <div id=a><div id=b><p id=c>texto</p></div></div><div id=o></div>";
        let b = [
            ("a", FULL, false),
            ("b", FULL, false),
            ("c", FULL, false),
            ("o", FULL, false),
        ];
        assert_eq!(hit(html, &b, 5.0, 5.0, 0.0), ["o", "c", "b", "a"]);
    }

    #[test]
    fn z_index_orders_inside_its_context_only() {
        // `d` tem z enorme, mas preso num contexto de z 1; `e` tem z 2.
        let html = "<style>div{position:absolute}#c{z-index:1}#d{z-index:999}#e{z-index:2}\
            #n{z-index:-1}</style><div id=e></div><div id=c><div id=d></div></div><div id=n></div>";
        let b = [
            ("c", FULL, false),
            ("d", FULL, false),
            ("e", FULL, false),
            ("n", FULL, false),
        ];
        assert_eq!(hit(html, &b, 5.0, 5.0, 0.0), ["e", "d", "c", "n"]);
        // Sem contexto (z auto), o filho escapa para o de fora.
        let html = html.replace("#c{z-index:1}", "");
        assert_eq!(hit(&html, &b, 5.0, 5.0, 0.0), ["d", "e", "c", "n"]);
    }

    #[test]
    fn negative_child_stays_above_its_own_context() {
        let html = "<style>#c{position:relative;z-index:0}#n{position:absolute;z-index:-1}</style>\
            <div id=c><p id=t></p><div id=n></div></div>";
        let b = [("c", FULL, false), ("t", FULL, false), ("n", FULL, false)];
        assert_eq!(hit(html, &b, 5.0, 5.0, 0.0), ["t", "n", "c"]);
    }

    #[test]
    fn pointer_events_visibility_and_clips_are_respected() {
        let html = "<style>#o{position:absolute;pointer-events:none}#h{position:absolute;visibility:hidden}\
            #k{overflow:hidden}#abs{position:absolute}</style>\
            <div id=a></div><div id=k><p id=in></p><p id=abs></p></div><div id=o></div><div id=h></div>";
        let small = [0.0, 0.0, 100.0, 20.0];
        let b = [
            ("a", FULL, false),
            ("k", small, false),
            ("in", FULL, false),
            ("abs", FULL, false),
            ("o", FULL, false),
            ("h", FULL, false),
        ];
        assert_eq!(hit(html, &b, 5.0, 5.0, 0.0), ["abs", "in", "k", "a"]);
        // Fora de `k`: o filho em fluxo foi cortado; o absoluto escapa.
        assert_eq!(hit(html, &b, 5.0, 50.0, 0.0), ["abs", "a"]);
    }

    #[test]
    fn fixed_uses_window_coordinates() {
        let html = "<style>#f{position:fixed}</style><div id=f></div><div id=a></div>";
        let b = [
            ("a", [0.0, 0.0, 100.0, 5000.0], false),
            ("f", [0.0, 0.0, 100.0, 20.0], true),
        ];
        assert_eq!(hit(html, &b, 5.0, 5.0, 1000.0), ["f", "a"]);
        assert_eq!(hit(html, &b, 5.0, 50.0, 1000.0), ["a"]);
    }
}
