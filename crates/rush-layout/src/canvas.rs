//! O fundo da página e os fundos presos à janela.
//!
//! O fundo do `<html>` (ou, se ele não tem um, o do `<body>`) é pintado na
//! tela inteira, não na caixa do elemento (css-backgrounds, 2.11): a caixa do
//! `<html>` só diz onde a imagem começa. `background-attachment: fixed`
//! posiciona a imagem na janela: ela vai numa camada que acompanha a rolagem
//! ([`StickyBox::pin`]), recortada pela caixa do elemento, que não acompanha.

use super::*;

/// Mais ladrilhos que numa caixa comum: a página inteira cabe nesse recorte.
const CANVAS_TILES: usize = 16384;

/// Dono ainda não anotado de um item ([`own`]).
pub(crate) const UNOWNED: NodeId = NodeId::ROOT;

/// Imagem de quem ainda não tem ladrilhos.
pub(crate) fn blank() -> Arc<rush_gfx::Image> {
    static ONE: std::sync::OnceLock<Arc<rush_gfx::Image>> = std::sync::OnceLock::new();
    let make = || {
        Arc::new(rush_gfx::Image {
            width: 1,
            height: 1,
            px: vec![0],
        })
    };
    ONE.get_or_init(make).clone()
}

/// Os fundos presos à janela em `items` são de `node`.
pub(crate) fn own(items: &mut [It], node: NodeId) {
    for it in items {
        if let Some((n, TagProp::FixedBg(_), _)) = &mut it.tag {
            *n = node;
        }
    }
}

/// O estilo de quem deu o fundo à tela: sobram a borda, a sombra...
pub(crate) fn without_background(s: &ComputedStyle) -> ComputedStyle {
    let mut s = s.clone();
    s.background = Color::TRANSPARENT;
    s.bg_layers = None;
    s
}

fn has_background(s: &ComputedStyle) -> bool {
    !s.background.is_transparent() || s.bg_layers.is_some()
}

impl<'a> Lay<'a> {
    /// De quem é o fundo da tela.
    pub(crate) fn canvas_source(&self, html: NodeId) -> Option<NodeId> {
        [Some(html), self.doc.body()]
            .into_iter()
            .flatten()
            .find(|&n| {
                self.style(n)
                    .is_some_and(|s| s.display != Display::None && has_background(s))
            })
    }

    /// O `<html>` ou `<body>` com estilo `s` pinta algo na própria caixa?
    pub(crate) fn paints_own_box(&self, node: NodeId, s: &ComputedStyle) -> bool {
        s.has_border()
            || s.box_shadow.is_some()
            || s.ext().outline.visible
            || (self.canvas_from != Some(node) && has_background(s))
    }

    /// Pinta as imagens de fundo da tela em `page`, a partir da caixa `root`
    /// do `<html>`. Devolve a área que posiciona as imagens.
    pub(crate) fn paint_canvas(&mut self, root: Rect, page: Rect) -> Rect {
        let Some(node) = self.canvas_from else {
            return page;
        };
        let Some(s) = self.style(node) else {
            return page;
        };
        let Some(layers) = s.bg_layers.as_ref().filter(|_| s.visible) else {
            return page;
        };
        // As caixas (`background-origin`) são as do `<html>`.
        let html = self.doc.document_element().and_then(|n| self.style(n));
        let bw = html.map_or([0.0; 4], |s| s.border_width);
        let mut area = Rect::new(
            root.x + bw[LEFT],
            root.y + bw[TOP],
            (root.w - bw[LEFT] - bw[RIGHT]).max(0.0),
            (root.h - bw[TOP] - bw[BOTTOM]).max(0.0),
        );
        if area.is_empty() {
            // Sem altura própria (só absolutos dentro): vale a janela.
            area = self.viewport;
        }
        let all = (page, Radii::ZERO);
        let pos_tag = tag_of(s, TagProp::BgPosition);
        let mut under = Vec::new();
        for (i, layer) in layers.iter().enumerate().rev() {
            let mut add = |d, tag: Tag| {
                under.push(It {
                    key: OWN_BOX,
                    clip: None,
                    fixed: false,
                    layer: 0,
                    d,
                    tag: tag.map(|(n, p)| (n, p, 1.0)),
                    src: None,
                })
            };
            if s.bg_lists().is_some_and(|l| l.is_fixed(i)) {
                let d = DisplayItem::Image {
                    rect: page,
                    clip: page,
                    radii: Radii::ZERO,
                    image: blank(),
                    alpha: 1.0,
                };
                add(d, Some((node, TagProp::FixedBg(i as u8))));
                continue;
            }
            for d in self.bg_layer((s, i, layer), area, all, pos_tag.is_some(), CANVAS_TILES) {
                add(d, pos_tag);
            }
        }
        self.items.splice(0..0, under);
        area
    }

    /// Troca as marcas de [`TagProp::FixedBg`] pelos ladrilhos na janela, em
    /// camadas que a acompanham.
    pub(crate) fn pin_backgrounds(&mut self, sticky: &mut Vec<StickyBox>) {
        let waits = |it: &It| matches!(it.tag, Some((n, TagProp::FixedBg(_), _)) if n != UNOWNED);
        if !self.items.iter().any(waits) {
            return;
        }
        let view = self.viewport;
        let mut out = Vec::with_capacity(self.items.len() + 1);
        // A última camada aberta: as imagens de um elemento vão juntas.
        let mut last: Option<(NodeId, u32)> = None;
        for it in std::mem::take(&mut self.items) {
            let (Some((node, TagProp::FixedBg(i), alpha)), DisplayItem::Image { clip, radii, .. }) =
                (it.tag, &it.d)
            else {
                out.push(it);
                continue;
            };
            let Some(s) = self.style(node) else { continue };
            let Some(layer) = s.bg_layers.as_ref().and_then(|l| l.get(i as usize)) else {
                continue;
            };
            // Já numa camada que acompanha a janela, os ladrilhos vão com
            // ela; dentro de uma transformação, `fixed` vale como `scroll`.
            let chain = || {
                std::iter::successors(self.layers.get(it.layer.wrapping_sub(1) as usize), |n| {
                    self.layers.get(n.parent.wrapping_sub(1) as usize)
                })
            };
            let moved = chain().any(|n| n.l.transform.is_some() || n.space.is_some());
            let pinned = it.fixed || moved || chain().any(|n| n.pin.is_some());
            let view = if moved { *clip } else { view };
            let clip = it.clip.map_or(*clip, |c| c.intersect(clip));
            let id = match last {
                Some((n, id)) if n == node => id,
                _ => {
                    let mut l = Layer::new(Rect::default());
                    l.clip = Some(clip);
                    l.round_clip = (!radii.is_zero()).then_some((clip, *radii));
                    if !pinned {
                        l.owner = pins::owner(node);
                        sticky.push(StickyBox {
                            node,
                            rect: view,
                            bounds: view,
                            inset: [None; 4],
                            scroll_parent: None,
                            port: None,
                            outer: None,
                            fixed: false,
                            pin: true,
                        });
                    }
                    self.layers.push(LNode {
                        parent: it.layer,
                        l,
                        space: None,
                        pin: None,
                    });
                    last = Some((node, self.layers.len() as u32));
                    self.layers.len() as u32
                }
            };
            let whole = (view, Radii::ZERO);
            for mut d in self.bg_layer((s, i as usize, layer), view, whole, false, BG_TILE_CAP) {
                d.fade(alpha);
                out.push(It {
                    key: it.key,
                    clip: None,
                    fixed: it.fixed,
                    layer: id,
                    d,
                    tag: None,
                    src: None,
                });
            }
        }
        self.items = out;
    }
}
