//! `position: sticky` (css-position-3): a caixa fica no fluxo e, quando a
//! rolagem a levaria para fora da área visível, é deslocada o bastante para
//! ficar nela, sem sair do bloco contêiner.
//!
//! O layout só mede ([`StickyBox`]); quem rola a página pede o deslocamento
//! de cada caixa ([`offsets`]) e o aplica na camada dela, sem refazer nada.

use super::*;

/// Elemento `position: sticky`: acompanha a rolagem dentro de `bounds`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyBox {
    pub node: NodeId,
    /// Border box natural (no fluxo, antes do deslocamento sticky).
    pub rect: Rect,
    /// Até onde a border box pode ir (o bloco contêiner, sem as margens).
    pub bounds: Rect,
    /// `[top, right, bottom, left]` resolvidos em px.
    pub inset: [Option<f32>; 4],
    /// Contêiner de rolagem que o contém (`None` = janela).
    pub scroll_parent: Option<NodeId>,
    /// Área visível desse contêiner, nas coordenadas de `rect`.
    pub port: Option<Rect>,
    /// Quem mais o desloca: o índice, em [`LayoutTree::sticky`], do sticky
    /// que o contém. Vem sempre depois dele na lista.
    pub outer: Option<u32>,
    /// `rect` em coordenadas da janela (dentro de um `position: fixed`).
    pub fixed: bool,
    /// Um `position: fixed` com conteúdo da página por cima: fica na lista da
    /// página e acompanha a rolagem inteira.
    pub pin: bool,
}

impl StickyBox {
    /// [`Layer::owner`] da camada que o deslocamento move.
    pub fn owner(&self) -> u32 {
        if self.pin {
            pins::owner(self.node)
        } else {
            self.node.0 + 1
        }
    }
}

/// Uma caixa ainda em construção.
#[derive(Clone, Debug)]
pub(crate) struct Draft {
    pub(crate) b: StickyBox,
    /// O bloco contêiner ainda não terminou.
    pub(crate) open: bool,
}

/// Contêiner de rolagem aberto e o tamanho que se sabe dele (os recuos em %
/// se referem a essa medida).
pub(crate) type Scroller = (NodeId, [Option<f32>; 2]);

impl<'a> Lay<'a> {
    /// Anota `node`, já diagramado em `rect`.
    pub(crate) fn note_sticky(&mut self, node: NodeId, s: &ComputedStyle, rect: Rect) {
        let view = [Some(self.viewport.w), Some(self.viewport.h)];
        let (scroll_parent, [w, h]) = match self.scroll_stack.last() {
            Some(&(n, size)) => (Some(n), size),
            None => (None, view),
        };
        let x = |l: Len| w.map_or_else(|| resolve_h(l, None), |w| l.resolve(w));
        self.sticky_out.push(Draft {
            b: StickyBox {
                node,
                rect,
                bounds: rect,
                inset: [
                    resolve_h(s.inset[TOP], h),
                    x(s.inset[RIGHT]),
                    resolve_h(s.inset[BOTTOM], h),
                    x(s.inset[LEFT]),
                ],
                scroll_parent,
                port: None,
                outer: None,
                fixed: self.fixed_mode,
                pin: false,
            },
            open: true,
        });
    }

    /// `content` (a caixa de conteúdo) é o bloco contêiner dos sticky
    /// anotados desde `from` que ainda não têm um.
    pub(crate) fn close_sticky(&mut self, from: usize, content: Rect) {
        for d in self.sticky_out.iter_mut().skip(from).filter(|d| d.open) {
            d.open = false;
            let m = self
                .st
                .get(d.b.node)
                .map_or([0.0; 4], |s| s.margin.map(|m| m.or_zero(content.w)));
            d.b.bounds = Rect::new(
                content.x + m[LEFT],
                content.y + m[TOP],
                content.w - m[LEFT] - m[RIGHT],
                content.h - m[TOP] - m[BOTTOM],
            );
        }
    }

    /// `port` é a área visível de `scroller`, que contém os sticky desde
    /// `from`.
    pub(crate) fn port_sticky(&mut self, from: usize, scroller: NodeId, port: Rect) {
        for d in self.sticky_out.iter_mut().skip(from) {
            if d.b.scroll_parent == Some(scroller) {
                d.b.port = Some(port);
            }
        }
    }

    /// As caixas prontas, cada uma ligada ao sticky que a contém.
    pub(crate) fn take_sticky(&mut self) -> Vec<StickyBox> {
        let drafts = std::mem::take(&mut self.sticky_out);
        let mut out: Vec<StickyBox> = drafts.into_iter().map(|d| d.b).collect();
        if out.len() < 2 {
            return out;
        }
        let at: rush_dom::NodeMap<u32> = out
            .iter()
            .enumerate()
            .map(|(i, b)| (b.node, i as u32))
            .collect();
        for (i, b) in out.iter_mut().enumerate() {
            let mut cur = Some(b.node);
            while let Some(n) = cur {
                // Um fixo não acompanha quem o contém.
                if self
                    .st
                    .get(n)
                    .is_some_and(|s| s.position == Position::Fixed)
                {
                    break;
                }
                cur = self.doc.flat_parent(n);
                let up = cur.and_then(|p| at.get(&p));
                if let Some(&k) = up.filter(|&&k| k > i as u32) {
                    b.outer = Some(k);
                    break;
                }
            }
        }
        out
    }
}

/// Deslocamento `(dx, dy)` de cada caixa de `boxes`, fora o do sticky que a
/// contém (as camadas estão uma dentro da outra). `view` é a parte visível da
/// página e `ahead`, quanto um contêiner já rolou além do que o layout sabe.
pub fn offsets(
    boxes: &[StickyBox],
    view: Rect,
    ahead: &dyn Fn(NodeId) -> [f32; 2],
) -> Vec<(f32, f32)> {
    let mut out = vec![(0.0, 0.0); boxes.len()];
    // Quanto cada um anda na área de rolagem dele, com os de fora.
    let mut total = vec![(0.0f32, 0.0f32); boxes.len()];
    for (i, b) in boxes.iter().enumerate().rev() {
        if b.pin {
            out[i] = (view.x, view.y);
            continue;
        }
        let (mut tx, mut ty) = match b.outer {
            // Com outra área de rolagem no meio, ela anda junto com ele.
            Some(k) if boxes[k as usize].scroll_parent == b.scroll_parent => total[k as usize],
            _ => (0.0, 0.0),
        };
        let port = match (b.scroll_parent, b.port) {
            (Some(n), Some(p)) => {
                let [ax, ay] = ahead(n);
                (tx, ty) = (tx - ax, ty - ay);
                p
            }
            // O contêiner não chegou a ser medido.
            (Some(_), None) => continue,
            (None, _) if b.fixed => Rect::new(0.0, 0.0, view.w, view.h),
            (None, _) => view,
        };
        let (r, lim) = (b.rect.translate(tx, ty), b.bounds.translate(tx, ty));
        let d = (
            slide(
                (r.x, r.right()),
                (lim.x, lim.right()),
                (port.x, port.right()),
                (b.inset[LEFT], b.inset[RIGHT]),
            ),
            slide(
                (r.y, r.bottom()),
                (lim.y, lim.bottom()),
                (port.y, port.bottom()),
                (b.inset[TOP], b.inset[BOTTOM]),
            ),
        );
        out[i] = d;
        total[i] = match b.outer {
            Some(k) if boxes[k as usize].scroll_parent == b.scroll_parent => {
                (total[k as usize].0 + d.0, total[k as usize].1 + d.1)
            }
            _ => d,
        };
    }
    out
}

/// Um eixo: `a` é a caixa, `lim` até onde ela vai, `port` a área visível.
/// Os dois recuos valem; se a caixa não cabe entre eles, ganha o do começo.
fn slide(
    a: (f32, f32),
    lim: (f32, f32),
    port: (f32, f32),
    inset: (Option<f32>, Option<f32>),
) -> f32 {
    let mut d = 0.0;
    if let Some(e) = inset.1 {
        let over = port.1 - e - a.1;
        if over < 0.0 {
            d = over.max((lim.0 - a.0).min(0.0));
        }
    }
    if let Some(s) = inset.0 {
        let over = port.0 + s - (a.0 + d);
        if over > 0.0 {
            d += over.min((lim.1 - (a.1 + d)).max(0.0));
        }
    }
    d
}

/// Os sticky de um layout com o que há dentro deles: diz onde cada elemento
/// aparece com a página rolada.
#[derive(Clone, Debug, Default)]
pub struct Stuck {
    boxes: Arc<[StickyBox]>,
    /// O sticky mais de dentro que contém cada elemento.
    inside: Arc<rush_dom::NodeMap<u32>>,
    /// Quanto cada um aparece fora do lugar dele, com os de fora.
    total: Vec<[f32; 2]>,
}

impl Stuck {
    pub fn new(doc: &Document, boxes: &[StickyBox]) -> Stuck {
        let mut inside: rush_dom::NodeMap<u32> = Default::default();
        // De fora para dentro: o de dentro toma o lugar.
        for (i, b) in boxes.iter().enumerate().rev() {
            // Os fixos têm a posição da janela: não saem do lugar.
            if b.pin || b.node.index() >= doc.len() {
                continue;
            }
            let mut todo = vec![b.node];
            while let Some(n) = todo.pop() {
                inside.insert(n, i as u32);
                // A árvore como a tela a vê: cada nó uma vez só.
                if let Some(root) = doc.shadow_root(n) {
                    todo.push(root);
                    continue;
                }
                let slotted = doc.assigned(n);
                if slotted.is_empty() {
                    todo.extend(doc.children(n));
                } else {
                    todo.extend(slotted);
                }
            }
        }
        Stuck {
            boxes: boxes.into(),
            inside: Arc::new(inside),
            total: vec![[0.0; 2]; boxes.len()],
        }
    }

    /// A página rolou para `view` (ver [`offsets`], que é o que devolve).
    pub fn scrolled(&mut self, view: Rect, ahead: &dyn Fn(NodeId) -> [f32; 2]) -> Vec<(f32, f32)> {
        let own = offsets(&self.boxes, view, ahead);
        for i in (0..self.boxes.len()).rev() {
            let up = self.boxes[i]
                .outer
                .map_or([0.0; 2], |k| self.total[k as usize]);
            self.total[i] = [up[0] + own[i].0, up[1] + own[i].1];
        }
        own
    }

    pub fn is_empty(&self) -> bool {
        self.inside.is_empty()
    }

    /// Quanto a caixa de `n` está longe do lugar dela no fluxo. `fixed`: a
    /// caixa é da janela (um fixo dentro de um sticky não o acompanha).
    pub fn shift(&self, n: NodeId, fixed: bool) -> [f32; 2] {
        match self.inside.get(&n) {
            Some(&i) if self.boxes[i as usize].fixed == fixed => self.total[i as usize],
            _ => [0.0; 2],
        }
    }
}

/// Desloca as camadas dos sticky para a janela em `view`.
pub(crate) fn apply(tree: &mut LayoutTree, view: Rect) {
    if tree.sticky.is_empty() {
        return;
    }
    let off = offsets(&tree.sticky, view, &|_| [0.0; 2]);
    let moves: std::collections::HashMap<(u32, bool), (f32, f32)> = tree
        .sticky
        .iter()
        .zip(off)
        .filter(|(_, d)| *d != (0.0, 0.0))
        .map(|(b, d)| ((b.owner(), b.fixed), d))
        .collect();
    for (fixed, list) in [(false, &mut tree.items), (true, &mut tree.fixed)] {
        for it in list {
            let DisplayItem::PushLayer(l) = it else {
                continue;
            };
            if let Some(&(dx, dy)) = moves.get(&(l.owner, fixed)) {
                let t = Affine::translate(dx, dy);
                l.transform = Some(match l.transform {
                    Some(m) => t.then(&m),
                    None => t,
                });
            }
        }
    }
}
