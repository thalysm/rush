//! `position: fixed` com conteúdo da página por cima.
//!
//! Os fixos são pintados numa lista à parte, por cima da página já pronta:
//! rolar não os repinta. Isso só dá o desenho certo quando nada da página
//! fica acima deles. Um fundo fixo com `z-index: -1` ou o véu de um menu com
//! o botão em destaque voltam para a lista da página, no lugar deles na
//! ordem de pintura, dentro de uma camada que acompanha a rolagem como a de
//! um `sticky` ([`StickyBox::pin`]).

use super::sticky::StickyBox;
use super::*;

/// Marca, no dono da camada, que ela é a de um fixo na lista da página (o
/// elemento pode ter outra, a das animações).
const PIN: u32 = 1 << 31;

/// Dono da camada que segura o fixo `node`.
pub(crate) fn owner(node: NodeId) -> u32 {
    (node.0 + 1) | PIN
}

/// A camada segura um fixo (não é a de um elemento animado)?
pub fn holds(owner: u32) -> bool {
    owner & PIN != 0
}

/// Um fixo e tudo o que está nele.
struct Group {
    /// Camada que o contém.
    layer: u32,
    node: NodeId,
    /// Onde pinta, na janela.
    area: Rect,
    /// Último item dele na ordem de pintura.
    last: usize,
    /// Mistura com o que está embaixo (`mix-blend-mode`): a camada que
    /// segura não pode isolá-lo do resto da página. (Para o
    /// `backdrop-filter`, a pintura passa por ela.)
    blends: bool,
    /// A camada do próprio elemento, se tudo dele está nela.
    own: Option<u32>,
    /// Já dentro de algo que o motor desloca.
    held: bool,
}

/// Onde `it` aparece, já com as transformações e os recortes das camadas.
fn shown(it: &It, nodes: &[LNode]) -> Rect {
    if let DisplayItem::Rect { color, .. } = &it.d {
        if color.a == 0 && it.tag.is_none() {
            return Rect::default();
        }
    }
    let cut = |b: Rect, c: &Option<Rect>| c.as_ref().map_or(b, |c| b.intersect(c));
    let mut b = cut(it.d.bounds(), &it.clip);
    let mut id = it.layer;
    while id != 0 && !b.is_empty() {
        let n = &nodes[id as usize - 1];
        if let Some(m) = &n.l.transform {
            b = m.map_rect(&b);
        }
        b = cut(b, &n.l.clip);
        b = cut(b, &n.l.round_clip.as_ref().map(|c| c.0));
        id = n.parent;
    }
    b
}

/// Decide quais fixos vão para a lista da página e marca os itens e as
/// camadas deles; os outros perdem a camada. `items` já em ordem de pintura;
/// `room` é o quanto a página rola.
pub(crate) fn settle(
    items: &mut [It],
    nodes: &mut [LNode],
    dead: &mut [bool],
    sticky: impl Fn(NodeId) -> bool,
    viewport: Rect,
    room: f32,
) -> Vec<StickyBox> {
    if nodes.iter().all(|n| n.pin.is_none()) {
        return Vec::new();
    }
    // O fixo mais de fora de cada camada (índice em `groups` + 1).
    let mut of = vec![0usize; nodes.len() + 1];
    let mut groups: Vec<Group> = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        let up = of[n.parent as usize];
        of[i + 1] = up;
        match n.pin {
            Some(node) if up == 0 => {
                let mut held = false;
                let mut id = n.parent;
                while id != 0 {
                    let p = &nodes[id as usize - 1];
                    held |= p.l.owner != 0 && sticky(NodeId(p.l.owner - 1));
                    id = p.parent;
                }
                groups.push(Group {
                    layer: i as u32 + 1,
                    node,
                    area: Rect::default(),
                    last: 0,
                    blends: false,
                    own: None,
                    held,
                });
                of[i + 1] = groups.len();
            }
            _ if up != 0 => {
                let g = &mut groups[up - 1];
                if n.parent == g.layer {
                    g.blends |= n.l.blend != Blend::Normal;
                    g.own = match g.own {
                        None => Some(i as u32 + 1),
                        Some(_) => Some(0),
                    };
                }
                if n.l.owner != 0 {
                    // O motor pode levá-lo a qualquer canto da janela.
                    g.area = viewport;
                }
            }
            _ => {}
        }
    }
    for (i, it) in items.iter().enumerate() {
        let g = of[it.layer as usize];
        if g != 0 {
            let r = shown(it, nodes);
            let g = &mut groups[g - 1];
            g.area = g.area.union(&r);
            g.last = i;
            if it.layer == g.layer {
                g.own = Some(0);
            }
        }
    }
    // De cima para baixo: um fixo desce se algo que já está na lista da
    // página passa por cima dele em alguma rolagem.
    let mut order: Vec<usize> = (0..groups.len()).collect();
    order.sort_unstable_by_key(|&g| std::cmp::Reverse(groups[g].last));
    let mut down: Vec<usize> = Vec::new();
    // Caixas dos itens da página, calculadas uma vez.
    let mut above: Vec<Rect> = Vec::new();
    let mut seen = items.len();
    for g in order {
        let (last, a) = (groups[g].last, groups[g].area);
        for it in items[last..seen].iter().rev() {
            if of[it.layer as usize] == 0 && !it.fixed {
                let b = shown(it, nodes);
                if !b.is_empty() {
                    above.push(b);
                }
            }
        }
        seen = last;
        // A camada do elemento pode seguir a rolagem ela mesma?
        let own = groups[g].own.filter(|&id| {
            id != 0 && {
                let l = &nodes[id as usize - 1].l;
                l.owner == 0 && l.transform.is_none() && nodes[id as usize - 1].space.is_none()
            }
        });
        groups[g].own = own;
        if a.is_empty() || (groups[g].blends && own.is_none()) || groups[g].held {
            continue;
        }
        let beside = |b: &Rect| b.x >= a.right() || b.right() <= a.x;
        let meets = above.iter().any(|b| {
            !beside(b) && (b.y - a.bottom()).max(0.0) < (b.bottom() - a.y).min(room + 0.01)
        }) || down.iter().any(|&d| {
            let b = groups[d].area.intersect(&a);
            !b.is_empty()
        });
        if meets {
            down.push(g);
        }
    }
    let mut out = Vec::new();
    for &g in &down {
        let g = &groups[g];
        nodes[g.own.unwrap_or(g.layer) as usize - 1].l.owner = owner(g.node);
        out.push(StickyBox {
            node: g.node,
            rect: g.area,
            bounds: viewport,
            inset: [None; 4],
            scroll_parent: None,
            port: None,
            outer: None,
            fixed: false,
            pin: true,
        });
    }
    for it in items.iter_mut() {
        let g = of[it.layer as usize];
        if g != 0 && down.contains(&(g - 1)) {
            it.fixed = false;
        }
    }
    // As camadas que não seguram nada saem do caminho.
    let idle = |nodes: &[LNode], mut id: u32| {
        while id != 0 {
            let n = &nodes[id as usize - 1];
            if n.pin.is_none() || n.l.owner != 0 {
                break;
            }
            id = n.parent;
        }
        id
    };
    for it in items.iter_mut() {
        it.layer = idle(nodes, it.layer);
    }
    for i in 0..nodes.len() {
        nodes[i].parent = idle(nodes, nodes[i].parent);
    }
    for (i, n) in nodes.iter().enumerate() {
        if n.pin.is_some() && n.l.owner == 0 {
            dead[i + 1] = true;
        }
    }
    out
}
