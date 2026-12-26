//! Larguras intrínsecas (min-content e max-content) de elementos e trechos
//! inline. As duas saem da mesma passada: o texto usa as mesmas peças que a
//! quebra de linhas ([`inline::Run`]), então a caixa que encolhe até o
//! conteúdo tem exatamente a largura que a linha vai ocupar.

use super::*;

pub(crate) fn px_len(l: Len) -> f32 {
    match l {
        Len::Px(v) => v,
        _ => 0.0,
    }
}

/// Bordas e padding dos lados; `%` conta como zero.
fn px_edges(s: &ComputedStyle) -> f32 {
    s.border_width[LEFT]
        + s.border_width[RIGHT]
        + px_len(s.padding[LEFT])
        + px_len(s.padding[RIGHT])
}

impl<'a> Lay<'a> {
    /// Largura max-content da caixa de margem (sem quebras opcionais).
    pub(crate) fn max_content(&self, node: NodeId) -> f32 {
        self.widths(node).1
    }

    /// Largura min-content da caixa de margem (o maior trecho indivisível).
    pub(crate) fn min_content(&self, node: NodeId) -> f32 {
        self.widths(node).0
    }

    /// (min-content, max-content) da caixa de margem, com cache.
    pub(crate) fn widths(&self, node: NodeId) -> (f32, f32) {
        if let Some(v) = self.width_cache.borrow().get(&node) {
            return *v;
        }
        let v = self.compute_widths(node);
        self.width_cache.borrow_mut().insert(node, v);
        v
    }

    fn compute_widths(&self, node: NodeId) -> (f32, f32) {
        Stats::bump(&self.stats.intrinsic);
        let e = match self.doc.data(node) {
            NodeData::Text(_) => {
                return match self.doc.parent(node) {
                    Some(p) => self.inline_widths(&[node], p),
                    None => (0.0, 0.0),
                };
            }
            NodeData::Element(e) => e,
            _ => return (0.0, 0.0),
        };
        let Some(s) = self.style(node) else {
            return (0.0, 0.0);
        };
        if s.display == Display::None {
            return (0.0, 0.0);
        }
        // Porcentagens de margem e padding contam como zero.
        let margins = px_len(s.margin[LEFT]) + px_len(s.margin[RIGHT]);
        let bp = px_edges(s);
        let to_b = |v: f32| if s.border_box { v.max(bp) } else { v + bp };
        let own = std::cell::OnceCell::new();
        let own = || *own.get_or_init(|| self.own_widths(node, e, s));
        // `fit-content` e `stretch` dependem do espaço: aqui não limitam.
        let fixed = |l: Len| match l {
            Len::Px(v) => Some(to_b(v)),
            Len::Fit(Fit::Min) => Some(own().0),
            Len::Fit(Fit::Max) => Some(own().1),
            _ => None,
        };
        let clamp = |mut w: f32| {
            if let Some(mx) = fixed(s.max_width) {
                w = w.min(mx);
            }
            if let Some(mn) = fixed(s.min_width) {
                w = w.max(mn);
            }
            margins + w
        };
        if let Some(w) = fixed(s.width) {
            let mut w = clamp(w);
            // A célula nunca fica menor que o conteúdo (`table-layout: fixed`
            // não passa por aqui).
            if s.display == Display::TableCell {
                w = w.max(margins + own().0);
            }
            return (w, w);
        }
        let (min, max) = own();
        (clamp(min), clamp(max))
    }

    /// (min-content, max-content) da border box pelo que há dentro dela, sem
    /// olhar `width`, `min-width` e `max-width`.
    pub(crate) fn own_widths(
        &self,
        node: NodeId,
        e: &ElementData,
        s: &'a ComputedStyle,
    ) -> (f32, f32) {
        let bp = px_edges(s);
        let (min, max) = if self.is_replaced(node) {
            let w = self
                .replaced_size(node, s, f32::INFINITY, None, Force::default())
                .0;
            // Elementos substituídos com largura em `%` podem encolher a zero.
            let shrinks = s.width.is_relative() || s.max_width.is_relative();
            (if shrinks { 0.0 } else { w }, w)
        } else if crate::control::is_control(e) {
            let w = crate::control::control_info(self.doc, self.m, node, e, s)
                .map_or(0.0, |c| c.content_w);
            (if s.width.is_relative() { 0.0 } else { w }, w)
        } else if let (Some(ar), Len::Px(h)) = (s.aspect_ratio, s.height) {
            (h * ar, h * ar)
        } else if size_contained(s, 1) {
            (0.0, 0.0)
        } else {
            let (mut min, mut max) = self.content_widths(node, s);
            if let Some(l) = self.legend_of(node) {
                let (a, b) = self.widths(l);
                (min, max) = (min.max(a), max.max(b));
            }
            let bar = if rush_style::fields::is_list_box(e) {
                crate::control::LIST_BAR
            } else {
                0.0
            };
            (min + bar, max + bar)
        };
        (min + bp, max + bp)
    }

    /// Largura (border box) que `l` pede num contêiner de `cb_w`; `None` em
    /// `auto`. `room` é o espaço livre para a border box.
    pub(crate) fn width_of(
        &self,
        node: NodeId,
        s: &'a ComputedStyle,
        l: Len,
        cb_w: f32,
        room: f32,
    ) -> Option<f32> {
        let bp = s.border_width[LEFT]
            + s.border_width[RIGHT]
            + s.padding[LEFT].or_zero(cb_w)
            + s.padding[RIGHT].or_zero(cb_w);
        let Len::Fit(k) = l else {
            let v = l.resolve(cb_w)?;
            return Some(if s.border_box {
                v.max(bp)
            } else {
                v.max(0.0) + bp
            });
        };
        if k == Fit::Stretch {
            return room.is_finite().then(|| room.max(bp));
        }
        if self.is_replaced(node) {
            return None;
        }
        let (min, max) = self.own_widths(node, self.doc.element(node)?, s);
        let w = match k {
            Fit::Min => min,
            Fit::Max => max,
            _ => max.min(room.max(min)),
        };
        Some((w - px_edges(s) + bp).max(bp))
    }

    /// Larguras do conteúdo, conforme o tipo de contêiner.
    fn content_widths(&self, node: NodeId, s: &'a ComputedStyle) -> (f32, f32) {
        if s.display == Display::Table {
            return self.table_widths(node, s);
        }
        let flex = s.display.is_flex();
        if !flex && !s.display.is_grid() {
            let (min, max) = self.flow_widths(node);
            let Some(c) = multicol::columns_of(s) else {
                return (min, max);
            };
            let n = c.count.unwrap_or(1).max(1) as f32;
            let gap = column_gap(s) * (n - 1.0);
            let one = c.width.unwrap_or(max);
            return (min.min(c.width.unwrap_or(min)), one * n + gap);
        }
        let items = self.anon_items(node);
        if !flex {
            return self.grid_widths(node, s, &items);
        }
        let mut out = (0.0f32, 0.0f32);
        for it in &items {
            let (min, max) = self.item_widths(it, node);
            if s.flex_column {
                out = (out.0.max(min), out.1.max(max));
            } else {
                let (min, max) = flex_contribution(it, min, max);
                out.1 += max;
                out.0 = if s.flex_wrap {
                    out.0.max(min)
                } else {
                    out.0 + min
                };
            }
        }
        if !s.flex_column {
            let gaps = s.col_gap * items.len().saturating_sub(1) as f32;
            out.1 += gaps;
            if !s.flex_wrap {
                out.0 += gaps;
            }
        }
        out
    }

    /// Larguras de um item flex/grid (caixa de margem).
    pub(crate) fn item_widths(&self, it: &FItem<'a>, container: NodeId) -> (f32, f32) {
        match it.s {
            Some(_) => self.widths(it.node),
            None => self.inline_widths(&it.run, container),
        }
    }

    /// Filhos em fluxo normal: blocos e trechos inline.
    fn flow_widths(&self, node: NodeId) -> (f32, f32) {
        self.kids_widths(node, &self.kids(node))
    }

    /// Como [`Self::flow_widths`], só com os filhos `kids`.
    pub(crate) fn kids_widths(&self, node: NodeId, kids: &[NodeId]) -> (f32, f32) {
        let (mut min, mut max) = (0.0f32, 0.0f32);
        let mut run: Vec<NodeId> = Vec::new();
        // Flutuantes seguidos (e o que vem ao lado deles) somam.
        let mut add = |w: (f32, f32)| {
            min = min.max(w.0);
            max = max.max(w.1);
        };
        for &c in kids {
            match self.classify(c) {
                Kind::Skip | Kind::Abs => {}
                Kind::Inline | Kind::Float => run.push(c),
                Kind::Block(_) => {
                    if !run.is_empty() {
                        add(self.inline_widths(&run, node));
                        run.clear();
                    }
                    add(self.widths(c));
                }
            }
        }
        if !run.is_empty() {
            add(self.inline_widths(&run, node));
        }
        (min, max)
    }

    /// Filhos de um contêiner flex/grid sem registrar os absolutos.
    pub(crate) fn anon_items(&self, node: NodeId) -> Vec<FItem<'a>> {
        let mut out: Vec<FItem<'a>> = Vec::new();
        let mut run: Vec<NodeId> = Vec::new();
        let flush = |run: &mut Vec<NodeId>, out: &mut Vec<FItem<'a>>| {
            let text = run.iter().any(|&n| match self.doc.data(n) {
                NodeData::Text(t) => !is_blank(t),
                _ => true,
            });
            if text {
                out.push(FItem {
                    node: run[0],
                    s: None,
                    run: std::mem::take(run),
                });
            } else {
                run.clear();
            }
        };
        for c in self.kids(node) {
            match self.doc.data(c) {
                NodeData::Text(_) => run.push(c),
                NodeData::Element(_) => {
                    let Some(cs) = self.style(c) else { continue };
                    if cs.display == Display::None || cs.is_out_of_flow() {
                        continue;
                    }
                    flush(&mut run, &mut out);
                    out.push(FItem {
                        node: c,
                        s: Some(cs),
                        run: Vec::new(),
                    });
                }
                _ => {}
            }
        }
        flush(&mut run, &mut out);
        out.sort_by_key(|i| i.s.map_or(0, |s| s.order));
        out
    }
}

/// Contribuição de um item flex para a largura do contêiner: a base manda
/// quando o item não pode crescer ou encolher.
/// O conteúdo não influi no tamanho da caixa (`container-type`)? `axis`: 1 =
/// largura, 2 = altura (só `size`).
pub(crate) fn size_contained(s: &ComputedStyle, axis: u8) -> bool {
    let kind = s.ext().container.as_ref().map_or(0, |c| c.kind);
    kind >= axis && !matches!(s.display, Display::Table | Display::Inline)
}

fn flex_contribution(it: &FItem<'_>, min: f32, max: f32) -> (f32, f32) {
    let Some(s) = it.s else { return (min, max) };
    let (Len::Px(b), Len::Auto) = (s.flex_basis, s.width) else {
        return (min, max);
    };
    let px = |l: Len| match l {
        Len::Px(v) => v,
        _ => 0.0,
    };
    let bp =
        s.border_width[LEFT] + s.border_width[RIGHT] + px(s.padding[LEFT]) + px(s.padding[RIGHT]);
    let base =
        px(s.margin[LEFT]) + px(s.margin[RIGHT]) + if s.border_box { b.max(bp) } else { b + bp };
    let (mut lo, mut hi) = (min, max);
    if s.flex_grow <= 0.0 {
        hi = hi.min(base.max(min));
    }
    if s.flex_shrink <= 0.0 {
        lo = lo.max(base);
        hi = hi.max(base);
    }
    (lo, hi)
}
