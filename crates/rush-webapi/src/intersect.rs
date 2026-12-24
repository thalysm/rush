//! `IntersectionObserver`: quanto do alvo aparece, segundo a especificação
//! (<https://w3c.github.io/IntersectionObserver/>). O retângulo do alvo é
//! recortado por cada caixa com `overflow` da cadeia de blocos contêineres e,
//! no fim, pela raiz com a margem dela. Quem guarda os avisos já dados é o
//! `prelude.js`.

use rush_dom::NodeId;
use rush_js::{Runtime, Value};
use rush_style::Position;

use crate::dom::{arg, str_arg, R};
use crate::geom;
use crate::state::{with, BoxRect, State};
use crate::wrap::node_of;

/// Bordas `[esquerda, topo, direita, base]` em coordenadas da janela.
type Edges = [f32; 4];

fn edges(b: BoxRect) -> Edges {
    [b.x, b.y, b.x + b.w, b.y + b.h]
}

/// Interseção; `None` se nem se encostam. Área zero conta: é assim que uma
/// sentinela de altura 0 funciona.
fn meet(a: Edges, b: Edges) -> Option<Edges> {
    let r = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (r[0] <= r[2] && r[1] <= r[3]).then_some(r)
}

/// `rootMargin` já validado pelo JS: quatro medidas em `px` ou `%`.
fn grow(e: Edges, margin: &str) -> Edges {
    let (w, h) = (e[2] - e[0], e[3] - e[1]);
    let mut m = [0.0; 4];
    for (i, v) in margin.split(' ').take(4).enumerate() {
        let of = if i % 2 == 0 { h } else { w };
        m[i] = match v.strip_suffix('%') {
            Some(p) => p.parse::<f32>().unwrap_or(0.0) * of / 100.0,
            None => v.trim_end_matches("px").parse().unwrap_or(0.0),
        };
    }
    [e[0] - m[3], e[1] - m[0], e[2] + m[1], e[3] + m[2]]
}

/// A área que uma caixa com `overflow` deixa ver, com `scrollMargin`. O eixo
/// que não recorta fica aberto.
fn clip_of(s: &State, id: NodeId, margin: &str) -> Option<Edges> {
    let st = s.styles()?.get(id)?;
    if !st.clips() {
        return None;
    }
    let mut e = grow(edges(geom::padding_box(s, id)?), margin);
    for (axis, on) in st.overflow.iter().enumerate() {
        if !on {
            e[axis] = f32::NEG_INFINITY;
            e[axis + 2] = f32::INFINITY;
        }
    }
    Some(e)
}

struct Seen {
    target: Edges,
    /// A raiz com a margem.
    root: Edges,
    /// Parte visível; `None` se não há.
    part: Option<Edges>,
}

fn look(s: &State, id: NodeId, root: Option<NodeId>, margins: [&str; 2]) -> Option<Seen> {
    let target = edges(geom::shown_rect(s, id)?);
    let viewport = [0.0, 0.0, s.viewport.0, s.viewport.1];
    // O `overflow` do `<html>` (e o do `<body>`) é o da janela.
    let top = s.doc.document_element();
    let area = match root {
        Some(r) if Some(r) != top => {
            let clips = s.styles()?.get(r).is_some_and(|st| st.clips());
            edges(if clips {
                geom::padding_box(s, r)?
            } else {
                geom::shown_rect(s, r)?
            })
        }
        _ => viewport,
    };
    let root_area = grow(area, margins[0]);
    let mut part = Some(target);
    let mut reached = root.is_none();
    // De quem é a posição da vez, e até onde ela pula os ancestrais.
    let style = |n: NodeId| s.styles().and_then(|x| x.get(n));
    let mut position = style(id).map_or(Position::Static, |st| st.position);
    let mut cur = s.doc.flat_parent(id);
    while let Some(n) = cur {
        cur = s.doc.flat_parent(n);
        let st = style(n);
        let holds = match position {
            Position::Fixed => st.is_some_and(|st| st.contains_fixed()),
            Position::Absolute => {
                st.is_some_and(|st| st.position != Position::Static || st.contains_fixed())
            }
            _ => true,
        };
        if Some(n) == root {
            reached = holds;
            break;
        }
        if !holds {
            continue;
        }
        let Some(st) = st else { continue };
        position = st.position;
        if s.doc.is_tag(n, "body") || Some(n) == top {
            continue;
        }
        if let (Some(p), Some(c)) = (part, clip_of(s, n, margins[1])) {
            part = meet(p, c);
        }
    }
    if !reached {
        part = None;
    }
    Some(Seen {
        target,
        root: root_area,
        part: part.and_then(|p| meet(p, root_area)),
    })
}

/// `N.intersect(alvo, raiz, rootMargin, scrollMargin)`: `null` sem layout que
/// sirva (espera o próximo); `false` se o alvo não é desenhado; senão
/// `[...alvo, ...raiz, ...parte]`, sem a parte se ela não existe.
fn intersect(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(id) = node_of(rt, arg(args, 0)) else {
        return Ok(Value::Bool(false));
    };
    let root = node_of(rt, arg(args, 1));
    let (rm, sm) = (str_arg(rt, args, 2)?, str_arg(rt, args, 3)?);
    enum Out {
        Wait,
        Hidden,
        Seen(Seen),
    }
    let out = with(|s| {
        s.geometry_used = true;
        let Some((epoch, _)) = s.boxes.as_ref() else {
            return Out::Wait;
        };
        let fresh = *epoch == s.doc.epoch();
        if !s.doc.is_connected(id) {
            return Out::Hidden;
        }
        crate::computed::ensure_styles(s);
        match look(s, id, root, [&rm, &sm]) {
            Some(v) => Out::Seen(v),
            // Nó novo, que o layout ainda não viu.
            None if !fresh => Out::Wait,
            None => Out::Hidden,
        }
    });
    let v = match out {
        Out::Wait => return Ok(Value::Null),
        Out::Hidden => return Ok(Value::Bool(false)),
        Out::Seen(v) => v,
    };
    let mut vals = Vec::with_capacity(12);
    for e in [Some(v.target), Some(v.root), v.part].into_iter().flatten() {
        vals.extend([e[0], e[1], e[2] - e[0], e[3] - e[1]].map(|x| Value::Number(x as f64)));
    }
    Ok(rt.new_array(&vals))
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    rt.define_function(n, "intersect", intersect, 4);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins_grow_and_shrink_the_root() {
        let v = [0.0, 0.0, 800.0, 600.0];
        let out = grow(v, "10px 0px -50% 25%");
        assert_eq!(out, [-200.0, -10.0, 800.0, 300.0]);
    }

    #[test]
    fn touching_edges_count_and_apart_does_not() {
        let v = [0.0, 0.0, 800.0, 600.0];
        assert!(meet([0.0, 600.0, 100.0, 600.0], v).is_some());
        assert!(meet([0.0, 600.5, 100.0, 700.0], v).is_none());
    }
}
