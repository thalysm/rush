//! Flexbox: linhas e colunas com quebra, `flex-basis`, crescer e encolher com
//! mínimos e máximos, `align-*`/`justify-*`, linha de base e margens
//! automáticas.

use super::*;
use crate::intrinsic::px_len;

/// Medidas de um item flex no eixo principal.
#[derive(Clone, Copy, Debug)]
struct Flex {
    m: [f32; 4],
    auto: [bool; 4],
    base: f32,
    min: f32,
    max: f32,
    hypo: f32,
    main: f32,
    grow: f32,
    shrink: f32,
    frozen: bool,
    align: Align,
    h_auto: bool,
}

/// Item já diagramado de uma linha flex / grid.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placed {
    pub node: NodeId,
    pub from: Mark,
    pub to: Mark,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub cb_w: f32,
    pub h: f32,
    /// Trecho de texto anônimo (não estica nem é refeito).
    pub text: bool,
    /// Primeira linha de base, a partir do topo da border box.
    pub base: Option<f32>,
    /// Camada, chave e contexto em vigor.
    pub layer: u32,
    pub key: Key,
    pub ctx: u32,
}

/// O que fazer com um item já diagramado.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Act {
    Shift(f32, f32),
    Relayout {
        x: f32,
        y: f32,
        w: f32,
        h: Option<f32>,
        /// Deslocamento do conteúdo (`vertical-align` de células).
        dy: f32,
    },
}

fn resolve_flex(fs: &mut [Flex], avail: f32) {
    let sum_hypo: f32 = fs.iter().map(|f| f.hypo).sum();
    let growing = sum_hypo < avail;
    for f in fs.iter_mut() {
        f.main = f.hypo;
        f.frozen = if growing {
            f.grow <= 0.0 || f.base > f.hypo
        } else {
            f.shrink <= 0.0 || f.base < f.hypo
        };
    }
    let used = |fs: &[Flex]| -> f32 {
        fs.iter()
            .map(|f| if f.frozen { f.main } else { f.base })
            .sum()
    };
    let initial_free = avail - used(fs);
    for _ in 0..=fs.len() {
        if fs.iter().all(|f| f.frozen) {
            break;
        }
        let mut free = avail - used(fs);
        let sum = |k: fn(&Flex) -> f32| -> f32 { fs.iter().filter(|f| !f.frozen).map(k).sum() };
        let sum_grow = sum(|f| f.grow);
        let factor_sum = if growing { sum_grow } else { sum(|f| f.shrink) };
        if factor_sum < 1.0 {
            let lim = initial_free * factor_sum;
            if lim.abs() < free.abs() {
                free = lim;
            }
        }
        let scaled = sum(|f| f.shrink * f.base);
        let mut total_v = 0.0;
        let mut viol = vec![0.0f32; fs.len()];
        for (k, f) in fs.iter_mut().enumerate() {
            if f.frozen {
                continue;
            }
            let target = if growing {
                if sum_grow > 0.0 {
                    f.base + free * f.grow / sum_grow
                } else {
                    f.base
                }
            } else if scaled > 0.0 {
                f.base + free * f.shrink * f.base / scaled
            } else {
                f.base
            };
            let clamped = target.min(f.max).max(f.min).max(0.0);
            viol[k] = clamped - target;
            total_v += viol[k];
            f.main = clamped;
        }
        if total_v.abs() < 0.01 {
            fs.iter_mut().for_each(|f| f.frozen = true);
            break;
        }
        for (k, f) in fs.iter_mut().enumerate() {
            if !f.frozen && ((total_v > 0.0 && viol[k] > 0.0) || (total_v < 0.0 && viol[k] < 0.0)) {
                f.frozen = true;
            }
        }
    }
}

/// Deslocamento inicial e espaço extra entre itens para `justify-content` e
/// `align-content`.
pub(crate) fn justify(j: Justify, free: f32, n: usize) -> (f32, f32) {
    let n = n.max(1) as f32;
    match j {
        Justify::Start | Justify::FlexStart | Justify::Left | Justify::Stretch => (0.0, 0.0),
        Justify::End | Justify::FlexEnd | Justify::Right => (free, 0.0),
        Justify::Center => (free / 2.0, 0.0),
        _ if free <= 0.0 => (0.0, 0.0),
        Justify::SpaceBetween if n > 1.0 => (0.0, free / (n - 1.0)),
        Justify::SpaceBetween => (0.0, 0.0),
        Justify::SpaceAround => (free / (2.0 * n), free / n),
        Justify::SpaceEvenly => (free / (n + 1.0), free / (n + 1.0)),
    }
}

/// O lado da caixa (`Start` é a esquerda ou o topo) de um `justify-content` ou
/// `align-content`: `flipped`, o eixo flexível vai ao contrário; `rtl`, o
/// texto também (só na horizontal).
pub(crate) fn pack(j: Justify, flipped: bool, rtl: bool, column: bool) -> Justify {
    let side = |end: bool| if end { Justify::End } else { Justify::Start };
    match j {
        Justify::FlexStart | Justify::Stretch => side(flipped),
        Justify::FlexEnd => side(!flipped),
        Justify::Start | Justify::Left | Justify::Right if column => side(false),
        Justify::End if column => side(true),
        Justify::Start => side(rtl),
        Justify::End => side(!rtl),
        Justify::Left => side(false),
        Justify::Right => side(true),
        j => j,
    }
}

fn reversed_align(a: Align, on: bool) -> Align {
    match a {
        Align::Start if on => Align::End,
        Align::End if on => Align::Start,
        a => a,
    }
}

impl<'a> Lay<'a> {
    pub(crate) fn flex(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let items = self.flex_children(node, x, y);
        if items.is_empty() {
            return hd.clamp(hd.def.unwrap_or(0.0));
        }
        if s.flex_column {
            self.flex_col(node, s, &items, x, y, w, hd)
        } else {
            self.flex_row(node, s, &items, x, y, w, hd)
        }
    }

    /// Medidas no eixo principal de um item de uma linha flex de largura `w`.
    fn flex_sizes(
        &self,
        it: &FItem<'a>,
        container: NodeId,
        cs: &ComputedStyle,
        w: f32,
        line_h: Option<f32>,
    ) -> Flex {
        let (min_c, max_c) = self.item_widths(it, container);
        let Some(s) = it.s else {
            return Flex {
                m: [0.0; 4],
                auto: [false; 4],
                base: max_c,
                min: min_c,
                max: f32::INFINITY,
                hypo: max_c.max(min_c),
                main: max_c,
                grow: 0.0,
                shrink: 1.0,
                frozen: false,
                align: cs.align_items,
                h_auto: true,
            };
        };
        let m = margins(s, w);
        let auto = [0, 1, 2, 3].map(|i| s.margin[i].is_auto());
        let bp = s.border_width[LEFT]
            + s.border_width[RIGHT]
            + s.padding[LEFT].or_zero(w)
            + s.padding[RIGHT].or_zero(w);
        let to_b = |v: f32| if s.border_box { v.max(bp) } else { v + bp };
        // As larguras em cache ignoram padding em `%`.
        let px_edges = |v: f32| {
            let px = |l: Len| match l {
                Len::Px(v) => v,
                _ => 0.0,
            };
            let own = px(s.margin[LEFT]) + px(s.margin[RIGHT]);
            let pad = px(s.padding[LEFT]) + px(s.padding[RIGHT]);
            (v - own - pad + s.padding[LEFT].or_zero(w) + s.padding[RIGHT].or_zero(w)).max(bp)
        };
        let align = s.align_self.unwrap_or(cs.align_items);
        let stretch = line_h.filter(|_| {
            align == Align::Stretch && s.height.is_auto() && !auto[TOP] && !auto[BOTTOM]
        });
        let content = if self.is_replaced(it.node) {
            // Imagem esticada na altura da linha mantém a proporção.
            let force = Force {
                h: stretch.map(|h| (h - m[TOP] - m[BOTTOM]).max(0.0)),
                ..Force::default()
            };
            bp + self.replaced_size(it.node, s, w, self.cb_h, force).0
        } else if let (Some(ar), Some(h)) = (s.aspect_ratio, resolve_h(s.height, self.cb_h)) {
            to_b(h * ar)
        } else if let (Some(ar), Some(h)) = (s.aspect_ratio, stretch) {
            // Esticado na altura da linha, a proporção dá a largura.
            (h - m[TOP] - m[BOTTOM]).max(0.0) * ar
        } else {
            px_edges(max_c)
        };
        let room = (w - m[LEFT] - m[RIGHT]).max(0.0);
        let width = |l: Len| self.width_of(it.node, s, l, w, room);
        let spec_w = width(s.width);
        let base = width(s.flex_basis).or(spec_w).unwrap_or(content);
        let max = width(s.max_width).unwrap_or(f32::INFINITY);
        let min = match s.min_width {
            Len::Auto if s.clips() => bp,
            Len::Auto => {
                // Com `width`, o mínimo ainda é o do conteúdo: uma caixa de
                // 300 px com uma palavra dentro encolhe até a palavra.
                let inner = match self.doc.element(it.node) {
                    Some(e) if spec_w.is_some() => {
                        let own = self.own_widths(it.node, e, s).0;
                        px_edges(own + px_len(s.margin[LEFT]) + px_len(s.margin[RIGHT]))
                    }
                    _ => px_edges(min_c),
                };
                let mc = inner.min(content.max(spec_w.unwrap_or(0.0)));
                spec_w.map_or(mc, |sw| mc.min(sw)).min(max)
            }
            l => width(l).unwrap_or(0.0),
        };
        Flex {
            m,
            auto,
            base,
            min,
            max,
            hypo: base.min(max).max(min),
            main: base,
            grow: s.flex_grow,
            shrink: s.flex_shrink,
            frozen: false,
            align,
            h_auto: s.height.is_auto(),
        }
    }

    /// Diagrama um item flex/grid com largura (border box) `w` em (x, y).
    /// Devolve a altura e a primeira linha de base.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn place_item(
        &mut self,
        it: &FItem<'a>,
        container: NodeId,
        cs: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        cb_w: f32,
        force_h: Option<f32>,
    ) -> Placed {
        let from = self.mark();
        let (h, base) = match it.s {
            None => {
                let saved = self.base_acc.take();
                let floats = std::mem::take(&mut self.floats);
                let end = self.inline_run(&it.run, container, cs, x, y, w, 0.0);
                self.floats = floats;
                let base = std::mem::replace(&mut self.base_acc, saved);
                (end.y - y, base.map(|b| b.0 - y))
            }
            Some(_) => {
                let force = Force {
                    w: Some(w),
                    h: force_h,
                    dy: 0.0,
                    ..Force::default()
                };
                let h = self.block_ex(it.node, x, y, cb_w, force);
                (h, self.out.base.map(|b| b.0))
            }
        };
        Placed {
            node: it.node,
            from,
            to: self.mark(),
            x,
            y,
            w,
            cb_w,
            h,
            text: it.s.is_none(),
            base,
            layer: self.layer,
            key: self.key,
            ctx: self.ctx,
        }
    }

    /// Vale a pena diagramar de novo um item esticado? Só se a altura nova
    /// mudar algo visível: fundo, borda, alinhamento interno ou filhos que
    /// dependem da altura.
    pub(crate) fn needs_relayout(&self, node: NodeId) -> bool {
        self.style(node).is_some_and(|s| {
            !s.background.is_transparent()
                || s.bg_layers.is_some()
                || s.has_border()
                || s.box_shadow.is_some()
        }) || self.height_matters(node)
    }

    /// A altura forçada muda mais do que o fundo e a borda da caixa?
    fn height_matters(&self, node: NodeId) -> bool {
        let Some(s) = self.style(node) else {
            return false;
        };
        if s.mask.is_some()
            || s.bg_clip_text()
            || s.z_index.is_some()
            || s.has_filter()
            || s.has_transform()
            || s.is_positioned()
            || s.display.is_flex()
            || s.display.is_grid()
            || s.clips()
            || multicol::columns_of(s).is_some()
            || self.is_replaced(node)
            || matches!(self.doc.tag(node), Some("a" | "input" | "textarea" | "select" | "button"))
            // Caixas pedidas pelo motor (hover, animações) e fundos marcados
            // precisam do tamanho final.
            || self.wants_box(node, s)
            || s.will_animate
            || s.paint_tag & rush_style::TAG_BOX != 0
        {
            return true;
        }
        self.kids(node).iter().any(|&c| {
            self.style(c).is_some_and(|cs| {
                cs.height.is_relative()
                    || cs.min_height.is_relative()
                    || cs.max_height.is_relative()
                    || (cs.is_out_of_flow() && !cs.inset[BOTTOM].is_auto())
            })
        })
    }

    /// Reposiciona (ou diagrama de novo) itens já emitidos em sequência.
    pub(crate) fn reflow(&mut self, placed: &[Placed], acts: &[Act]) {
        if acts.iter().all(|a| *a == Act::Shift(0.0, 0.0)) {
            return;
        }
        let Some(first) = placed.first() else { return };
        let start = first.from;
        if acts.iter().all(|a| matches!(a, Act::Shift(..))) {
            for (p, a) in placed.iter().zip(acts) {
                if let Act::Shift(dx, dy) = *a {
                    self.shift(p.from, Some(p.to), dx, dy);
                }
            }
            return;
        }
        let mut items = self.items.split_off(start.items).into_iter();
        let mut links = self.links.split_off(start.links).into_iter();
        let mut pend = self
            .pend
            .split_off(start.pend.min(self.pend.len()))
            .into_iter();
        let mut sticky = self.sticky_out.split_off(start.sticky).into_iter();
        let mut scrolls = self.scrolls_out.split_off(start.scrolls).into_iter();
        for (p, a) in placed.iter().zip(acts) {
            let ni = p.to.items - p.from.items;
            let nl = p.to.links - p.from.links;
            let np = p.to.pend.saturating_sub(p.from.pend);
            let ns = p.to.sticky - p.from.sticky;
            let nc = p.to.scrolls - p.from.scrolls;
            match *a {
                Act::Shift(dx, dy) => {
                    let to = self.mark();
                    self.shift_layers(p.from, p.to, dx, dy);
                    self.items.extend(items.by_ref().take(ni));
                    self.links.extend(links.by_ref().take(nl));
                    self.pend.extend(pend.by_ref().take(np));
                    self.sticky_out.extend(sticky.by_ref().take(ns));
                    self.scrolls_out.extend(scrolls.by_ref().take(nc));
                    self.shift(to, None, dx, dy);
                }
                Act::Relayout {
                    x,
                    y,
                    w,
                    h: Some(h),
                    dy,
                } if (x, w) == (p.x, p.w) && !p.text && !self.height_matters(p.node) => {
                    // Só a caixa cresce: troca os itens dela e desloca o
                    // resto, que já está pronto.
                    let saved = (self.layer, self.key, self.ctx);
                    (self.layer, self.key, self.ctx) = (p.layer, p.key, p.ctx);
                    let boxed = |l: &Self, y: f32, h: f32| {
                        let s = l.style(p.node);
                        s.map_or(Vec::new(), |s| l.box_items(s, Rect::new(x, y, w, h), p.key))
                    };
                    let old = boxed(self, p.y, p.h).len().min(ni);
                    let mut new = boxed(self, y, h);
                    canvas::own(&mut new, p.node);
                    (self.layer, self.key, self.ctx) = saved;
                    items.by_ref().take(old).for_each(drop);
                    self.items.extend(new);
                    let to = self.mark();
                    let dy = y - p.y + dy;
                    self.shift_layers(p.from, p.to, 0.0, dy);
                    self.items.extend(items.by_ref().take(ni - old));
                    self.links.extend(links.by_ref().take(nl));
                    self.pend.extend(pend.by_ref().take(np));
                    self.sticky_out.extend(sticky.by_ref().take(ns));
                    self.scrolls_out.extend(scrolls.by_ref().take(nc));
                    self.shift(to, None, 0.0, dy);
                }
                Act::Relayout { x, y, w, h, dy } => {
                    Stats::bump(&self.stats.relayouts);
                    items.by_ref().take(ni).for_each(drop);
                    links.by_ref().take(nl).for_each(drop);
                    pend.by_ref().take(np).for_each(drop);
                    sticky.by_ref().take(ns).for_each(drop);
                    scrolls.by_ref().take(nc).for_each(drop);
                    let force = Force {
                        w: Some(w),
                        h,
                        dy,
                        rtl: false,
                    };
                    let saved = (self.layer, self.key, self.ctx);
                    (self.layer, self.key, self.ctx) = (p.layer, p.key, p.ctx);
                    self.block_ex(p.node, x, y, p.cb_w, force);
                    (self.layer, self.key, self.ctx) = saved;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn flex_row(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        items: &[FItem<'a>],
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let gap = s.col_gap;
        // A linha corre no sentido da escrita: `rtl` a espelha.
        let reverse = s.flex_reverse != s.inh().rtl;
        let line_def = if s.flex_wrap { None } else { hd.def };
        let mut fs: Vec<Flex> = items
            .iter()
            .map(|it| self.flex_sizes(it, node, s, w, line_def))
            .collect();

        // Linhas (uma só, sem wrap).
        let outer = |f: &Flex| f.hypo + f.m[LEFT] + f.m[RIGHT];
        let lines = split_lines(fs.iter().map(outer), gap, w, s.flex_wrap);

        let justify_kw = pack(s.justify, reverse, s.inh().rtl, false);
        let mut placed: Vec<Placed> = Vec::with_capacity(items.len());
        let mut order: Vec<usize> = Vec::with_capacity(items.len());
        // Por linha: (primeiro em `placed`, topo, altura do conteúdo, linha
        // de base).
        let mut info: Vec<(usize, f32, f32, f32)> = Vec::with_capacity(lines.len());
        let mut cy = y;
        for range in &lines {
            let n = range.len();
            let margins: f32 = fs[range.clone()]
                .iter()
                .map(|f| f.m[LEFT] + f.m[RIGHT])
                .sum();
            let avail = w - margins - gap * n.saturating_sub(1) as f32;
            resolve_flex(&mut fs[range.clone()], avail);
            let line = &fs[range.clone()];
            let free = avail - line.iter().map(|f| f.main).sum::<f32>();
            let autos: usize = line
                .iter()
                .map(|f| f.auto[LEFT] as usize + f.auto[RIGHT] as usize)
                .sum();
            let (off, between, auto_each) = if autos > 0 && free > 0.0 {
                (0.0, 0.0, free / autos as f32)
            } else {
                let (o, b) = justify(justify_kw, free, n);
                (o, b, 0.0)
            };
            let first = placed.len();
            if reverse {
                order.extend(range.clone().rev());
            } else {
                order.extend(range.clone());
            }
            let mut cx = x + off;
            for (j, &k) in order.iter().enumerate().skip(first).take(n) {
                let f = fs[k];
                if j > first {
                    cx += gap + between;
                }
                cx += f.m[LEFT] + if f.auto[LEFT] { auto_each } else { 0.0 };
                let stretch_h = line_def
                    .filter(|_| {
                        items[k].s.is_some()
                            && f.align == Align::Stretch
                            && f.h_auto
                            && !f.auto[TOP]
                            && !f.auto[BOTTOM]
                    })
                    .map(|c| (c - f.m[TOP] - f.m[BOTTOM]).max(0.0));
                let p =
                    self.place_item(&items[k], node, s, cx, cy + f.m[TOP], f.main, w, stretch_h);
                placed.push(p);
                cx += f.main + f.m[RIGHT] + if f.auto[RIGHT] { auto_each } else { 0.0 };
            }
            // Itens com `baseline` alinham as primeiras linhas de texto.
            let (mut asc, mut desc, mut content) = (0.0f32, 0.0f32, 0.0f32);
            for (p, &k) in placed[first..].iter().zip(&order[first..]) {
                let f = &fs[k];
                let h = p.h + f.m[TOP] + f.m[BOTTOM];
                if f.align == Align::Baseline {
                    let b = f.m[TOP] + p.base.unwrap_or(p.h);
                    asc = asc.max(b);
                    desc = desc.max(h - b);
                } else {
                    content = content.max(h);
                }
            }
            let content = content.max(asc + desc);
            info.push((first, cy, content, asc));
            cy += content + s.row_gap;
        }

        // Altura das linhas e `align-content`.
        let gaps = s.row_gap * lines.len().saturating_sub(1) as f32;
        let mut cross: Vec<f32> = info.iter().map(|i| i.2).collect();
        let total = cross.iter().sum::<f32>() + gaps;
        let inner = hd.def.unwrap_or_else(|| hd.clamp(total));
        let (mut top, mut between) = (0.0, 0.0);
        if s.flex_wrap {
            let free = inner - total;
            if s.align_content == Justify::Stretch {
                if free > 0.0 {
                    let each = free / cross.len() as f32;
                    cross.iter_mut().for_each(|c| *c += each);
                } else if s.wrap_reverse {
                    top = free;
                }
            } else {
                let kw = pack(s.align_content, s.wrap_reverse, false, true);
                (top, between) = justify(kw, free, cross.len());
            }
        } else {
            cross[0] = inner;
        }
        let mut tops = vec![0.0f32; cross.len()];
        let mut at = y + top;
        let mut place = |l: usize| {
            tops[l] = at;
            at += cross[l] + s.row_gap + between;
        };
        if s.wrap_reverse {
            (0..cross.len()).rev().for_each(&mut place);
        } else {
            (0..cross.len()).for_each(&mut place);
        }

        let mut acts: Vec<Act> = Vec::with_capacity(placed.len());
        for (l, &(first, cy, _, asc)) in info.iter().enumerate() {
            let end = info.get(l + 1).map_or(placed.len(), |i| i.0);
            let ly = tops[l] - cy;
            for (p, &k) in placed[first..end].iter().zip(&order[first..end]) {
                let f = &fs[k];
                let free = cross[l] - p.h - f.m[TOP] - f.m[BOTTOM];
                if f.auto[TOP] || f.auto[BOTTOM] {
                    let share = match (f.auto[TOP], f.auto[BOTTOM]) {
                        (true, true) => free.max(0.0) / 2.0,
                        (true, false) => free.max(0.0),
                        _ => 0.0,
                    };
                    acts.push(Act::Shift(0.0, ly + share));
                    continue;
                }
                acts.push(match reversed_align(f.align, s.wrap_reverse) {
                    Align::Stretch
                        if f.h_auto && !p.text && free > 0.5 && self.needs_relayout(p.node) =>
                    {
                        Act::Relayout {
                            x: p.x,
                            y: p.y + ly,
                            w: p.w,
                            h: Some(cross[l] - f.m[TOP] - f.m[BOTTOM]),
                            dy: 0.0,
                        }
                    }
                    Align::Center => Act::Shift(0.0, ly + free / 2.0),
                    Align::End => Act::Shift(0.0, ly + free),
                    Align::Baseline => Act::Shift(0.0, ly + asc - f.m[TOP] - p.base.unwrap_or(p.h)),
                    _ => Act::Shift(0.0, ly),
                });
            }
        }
        self.reflow(&placed, &acts);
        let first_line = info.get(1).map_or(placed.len(), |i| i.0);
        let pick = (0..first_line)
            .find(|&j| fs[order[j]].align == Align::Baseline)
            .unwrap_or(0);
        self.note_item_base(&placed[pick], acts[pick]);
        inner
    }

    /// A linha de base do contêiner é a de um dos itens dele.
    pub(crate) fn note_item_base(&mut self, p: &Placed, a: Act) {
        let y = match a {
            Act::Shift(_, dy) => p.y + dy,
            Act::Relayout { y, .. } => y,
        };
        self.note_base(y + p.base.unwrap_or(p.h));
    }

    /// Largura (border box) e deslocamento de um item no eixo horizontal de
    /// uma área de largura `w` (coluna flex, célula de grid).
    pub(crate) fn cross_width(
        &self,
        it: &FItem<'a>,
        container: NodeId,
        align: Align,
        w: f32,
    ) -> ([f32; 4], f32, f32) {
        let rtl = self.style(container).is_some_and(|s| s.inh().rtl);
        let place = |free: f32| match align {
            Align::Center => free / 2.0,
            Align::End if rtl => 0.0,
            Align::End => free,
            _ if rtl => free,
            _ => 0.0,
        };
        let Some(cs) = it.s else {
            let bw = if align == Align::Stretch {
                w
            } else {
                self.item_widths(it, container).1.min(w)
            };
            return ([0.0; 4], bw, place(w - bw));
        };
        let m = margins(cs, w);
        let (al, ar) = (cs.margin[LEFT].is_auto(), cs.margin[RIGHT].is_auto());
        let room = (w - m[LEFT] - m[RIGHT]).max(0.0);
        let stretch = align == Align::Stretch && !al && !ar && !self.is_replaced(it.node);
        // Numa grade, a altura pedida dá a largura pela proporção; numa
        // coluna flex o item estica do mesmo jeito.
        let sized = self.style(container).is_some_and(|s| s.display.is_grid())
            && cs.aspect_ratio.is_some()
            && matches!(cs.height, Len::Px(_));
        let bw = if cs.width == Len::Auto && stretch && !sized {
            let bp = cs.border_width[LEFT]
                + cs.border_width[RIGHT]
                + cs.padding[LEFT].or_zero(w)
                + cs.padding[RIGHT].or_zero(w);
            let mut bw = room;
            if let Some(mx) = self.width_of(it.node, cs, cs.max_width, w, room) {
                bw = bw.min(mx);
            }
            if let Some(mn) = self.width_of(it.node, cs, cs.min_width, w, room) {
                bw = bw.max(mn);
            }
            bw.max(bp)
        } else {
            self.fit_width(it.node, cs, w)
        };
        let free = room - bw;
        let ox = if al && ar {
            free.max(0.0) / 2.0
        } else if al {
            free.max(0.0)
        } else if ar {
            0.0
        } else {
            place(free)
        };
        (m, bw, m[LEFT] + ox)
    }

    #[allow(clippy::too_many_arguments)]
    fn flex_col(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        items: &[FItem<'a>],
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let gap = s.row_gap;
        // Altura contra a qual a coluna quebra.
        let limit = hd.def.or((hd.max.is_finite()).then_some(hd.max));
        let wraps = s.flex_wrap && limit.is_some();
        let n = items.len();
        let mut placed: Vec<Placed> = Vec::with_capacity(n);
        let mut fs: Vec<Flex> = Vec::with_capacity(n);
        let order: Vec<usize> = if s.flex_reverse {
            (0..n).rev().collect()
        } else {
            (0..n).collect()
        };
        for &k in &order {
            let it = &items[k];
            let mut align = it.s.and_then(|c| c.align_self).unwrap_or(s.align_items);
            if wraps && align == Align::Stretch {
                // Só se sabe a largura da coluna depois de medir os itens.
                align = Align::Start;
            }
            let (m, bw, ox) = self.cross_width(it, node, align, w);
            let p = self.place_item(it, node, s, x + ox, y + m[TOP], bw, w, None);
            fs.push(self.col_sizes(it, &p, m, w, hd.def));
            placed.push(p);
        }

        // Colunas (uma só, sem wrap).
        let outer = |f: &Flex| f.hypo + f.m[TOP] + f.m[BOTTOM];
        let lines = split_lines(
            fs.iter().map(outer),
            gap,
            limit.unwrap_or(f32::INFINITY),
            wraps,
        );
        let mut acts = vec![Act::Shift(0.0, 0.0); n];
        let mut inner = hd.def.unwrap_or(0.0);
        if hd.def.is_none() {
            for r in &lines {
                let total = fs[r.clone()].iter().map(outer).sum::<f32>()
                    + gap * r.len().saturating_sub(1) as f32;
                inner = inner.max(total);
            }
            inner = hd.clamp(inner);
        }

        // Largura das colunas e `align-content`.
        let mut widths: Vec<f32> = lines
            .iter()
            .map(|r| {
                r.clone()
                    .map(|j| placed[j].w + fs[j].m[LEFT] + fs[j].m[RIGHT])
                    .fold(0.0, f32::max)
            })
            .collect();
        let (mut left, mut between) = (0.0, 0.0);
        if wraps {
            let gaps = s.col_gap * lines.len().saturating_sub(1) as f32;
            let free = w - gaps - widths.iter().sum::<f32>();
            if s.align_content == Justify::Stretch {
                let each = free.max(0.0) / widths.len() as f32;
                widths.iter_mut().for_each(|v| *v += each);
            } else {
                (left, between) = justify(s.align_content, free, widths.len());
            }
        }
        let justify_kw = pack(s.justify, s.flex_reverse, false, true);
        let mut lx = left;
        for (l, r) in lines.iter().enumerate() {
            let margins: f32 = fs[r.clone()].iter().map(|f| f.m[TOP] + f.m[BOTTOM]).sum();
            let avail = inner - margins - gap * r.len().saturating_sub(1) as f32;
            resolve_flex(&mut fs[r.clone()], avail);
            let line = &fs[r.clone()];
            let free = avail - line.iter().map(|f| f.main).sum::<f32>();
            let autos: usize = line
                .iter()
                .map(|f| f.auto[TOP] as usize + f.auto[BOTTOM] as usize)
                .sum();
            let (off, extra, auto_each) = if autos > 0 && free > 0.0 {
                (0.0, 0.0, free / autos as f32)
            } else {
                let (o, b) = justify(justify_kw, free, r.len());
                (o, b, 0.0)
            };
            let mut cy = y + off;
            for j in r.clone() {
                let (f, p) = (&fs[j], &placed[j]);
                if j > r.start {
                    cy += gap + extra;
                }
                cy += f.m[TOP] + if f.auto[TOP] { auto_each } else { 0.0 };
                let (mut dx, mut nw) = (0.0, p.w);
                if wraps {
                    let it = &items[order[j]];
                    let align = it.s.and_then(|c| c.align_self).unwrap_or(s.align_items);
                    let (_, bw, ox) = self.cross_width(it, node, align, widths[l]);
                    // As colunas também correm no sentido da escrita.
                    let at = if s.inh().rtl { w - lx - widths[l] } else { lx };
                    dx = x + at + ox - p.x;
                    nw = bw;
                }
                let resized = (f.main - p.h).abs() > 0.5 && self.needs_relayout(p.node);
                acts[j] = if !p.text && (resized || (nw - p.w).abs() > 0.5) {
                    Act::Relayout {
                        x: p.x + dx,
                        y: cy,
                        w: nw,
                        h: Some(f.main),
                        dy: 0.0,
                    }
                } else {
                    Act::Shift(dx, cy - p.y)
                };
                cy += f.main + f.m[BOTTOM] + if f.auto[BOTTOM] { auto_each } else { 0.0 };
            }
            lx += widths[l] + s.col_gap + between;
        }
        self.reflow(&placed, &acts);
        let first = if s.flex_reverse { n - 1 } else { 0 };
        self.note_item_base(&placed[first], acts[first]);
        inner
    }

    /// Medidas no eixo principal (altura) de um item de coluna flex já
    /// diagramado com a altura do conteúdo.
    fn col_sizes(
        &self,
        it: &FItem<'a>,
        p: &Placed,
        m: [f32; 4],
        w: f32,
        cb_h: Option<f32>,
    ) -> Flex {
        let mut f = Flex {
            m,
            auto: [false; 4],
            base: p.h,
            min: p.h,
            max: f32::INFINITY,
            hypo: p.h,
            main: p.h,
            grow: 0.0,
            shrink: 1.0,
            frozen: false,
            align: Align::Start,
            h_auto: true,
        };
        let Some(s) = it.s else { return f };
        let vbp = s.border_width[TOP]
            + s.border_width[BOTTOM]
            + s.padding[TOP].or_zero(w)
            + s.padding[BOTTOM].or_zero(w);
        let to_b = |v: f32| if s.border_box { v.max(vbp) } else { v + vbp };
        f.auto = [0, 1, 2, 3].map(|i| s.margin[i].is_auto());
        (f.grow, f.shrink) = (s.flex_grow, s.flex_shrink);
        if let Some(b) = resolve_h(s.flex_basis, cb_h) {
            f.base = to_b(b);
        }
        f.max = resolve_h(s.max_height, cb_h).map_or(f32::INFINITY, to_b);
        f.min = match resolve_h(s.min_height, cb_h) {
            Some(v) => to_b(v),
            None if s.clips() => vbp,
            // Mínimo automático: o conteúdo, sem passar da altura pedida.
            None => {
                let content = self.out.content_h.min(p.h);
                if s.height.is_auto() { p.h } else { content }.min(f.max)
            }
        };
        f.hypo = f.base.min(f.max).max(f.min);
        f
    }
}

/// Divide itens de tamanhos `outer` em linhas de até `limit`.
fn split_lines(
    outer: impl Iterator<Item = f32>,
    gap: f32,
    limit: f32,
    wrap: bool,
) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let (mut start, mut used, mut n) = (0, 0.0, 0);
    for (i, o) in outer.enumerate() {
        n = i + 1;
        let add = if i > start { gap + o } else { o };
        if wrap && i > start && used + add > limit + 0.05 {
            lines.push(start..i);
            start = i;
            used = o;
        } else {
            used += add;
        }
    }
    lines.push(start..n);
    lines
}

/// Margens resolvidas contra a largura `w` (automáticas valem zero).
pub(crate) fn margins(s: &ComputedStyle, w: f32) -> [f32; 4] {
    [0, 1, 2, 3].map(|i| s.margin[i].or_zero(w))
}
