//! Tabelas: colunas pelo conteúdo ou por `table-layout: fixed`, larguras em
//! px e `%`, `rowspan`/`colspan`, `border-spacing`, `border-collapse`,
//! `vertical-align` das células, legenda e fundos de linhas e grupos.

use super::flex::{margins, Act, Placed};
use super::*;

/// Célula posicionada na grade da tabela.
#[derive(Clone, Copy, Debug)]
struct TCell {
    node: NodeId,
    row: usize,
    col: usize,
    rows: usize,
    cols: usize,
}

/// Linha: elemento (`None` = anônima) e o grupo que a contém.
#[derive(Clone, Copy, Debug)]
struct TRow {
    node: Option<NodeId>,
    group: Option<NodeId>,
}

#[derive(Default)]
struct TableGrid {
    rows: Vec<TRow>,
    cells: Vec<TCell>,
    cols: usize,
    /// Larguras pedidas por `<col>`.
    col_w: Vec<Len>,
    /// Legendas (e, se há linhas, outros elementos soltos).
    captions: Vec<NodeId>,
    /// Conteúdo de uma tabela sem linhas (`figure { display: table }`): vale
    /// por uma célula anônima só.
    content: Vec<NodeId>,
    /// Filhos fora do fluxo, quando há linhas.
    abs: Vec<NodeId>,
}

/// Largura pedida, mínima e máxima de uma coluna.
#[derive(Clone, Copy, Debug, Default)]
struct Col {
    min: f32,
    max: f32,
    px: Option<f32>,
    pct: Option<f32>,
}

impl<'a> Lay<'a> {
    fn table_grid(&self, table: NodeId) -> TableGrid {
        let mut g = TableGrid::default();
        // Cabeçalho primeiro e rodapé por último, onde quer que apareçam.
        let mut parts: [Vec<TRow>; 3] = Default::default();
        let mut loose: Vec<NodeId> = Vec::new();
        let mut rows: Vec<(TRow, Vec<NodeId>)> = Vec::new();
        for c in self.kids(table) {
            let Some(s) = self.style(c).filter(|_| self.doc.element(c).is_some()) else {
                g.content.push(c);
                continue;
            };
            let tag = self.doc.tag(c).unwrap_or("");
            if matches!(tag, "col" | "colgroup") {
                self.read_cols(c, &mut g.col_w);
                continue;
            }
            if s.is_out_of_flow() {
                g.content.push(c);
                g.abs.push(c);
                continue;
            }
            match s.display {
                Display::None => {}
                _ if s.table_caption => g.captions.push(c),
                Display::TableRow => parts[1].push(TRow {
                    node: Some(c),
                    group: None,
                }),
                Display::TableRowGroup => {
                    let i = match tag {
                        "thead" => 0,
                        "tfoot" => 2,
                        _ => 1,
                    };
                    for r in self.kids(c) {
                        if self
                            .style(r)
                            .is_some_and(|s| s.display == Display::TableRow)
                        {
                            parts[i].push(TRow {
                                node: Some(r),
                                group: Some(c),
                            });
                        }
                    }
                }
                Display::TableCell => loose.push(c),
                _ => g.content.push(c),
            }
        }
        for r in parts.into_iter().flatten() {
            let cells = r.node.map(|n| self.cells_of(n)).unwrap_or_default();
            rows.push((r, cells));
        }
        if !loose.is_empty() {
            // `display: table` com células direto dentro: linha anônima.
            let r = TRow {
                node: None,
                group: None,
            };
            rows.push((r, loose));
        }
        let n_rows = rows.len();
        if n_rows > 0 {
            let extra = std::mem::take(&mut g.content)
                .into_iter()
                .filter(|c| self.doc.element(*c).is_some() && !g.abs.contains(c));
            g.captions.extend(extra);
        } else {
            g.abs.clear();
        }
        // Linhas ainda ocupadas por coluna (células de `rowspan`).
        let mut busy: Vec<usize> = Vec::new();
        for (i, (row, cells)) in rows.into_iter().enumerate() {
            g.rows.push(row);
            let mut j = 0;
            for node in cells {
                while busy.get(j).is_some_and(|&b| b > i) {
                    j += 1;
                }
                let span = |name: &str| {
                    self.doc
                        .element(node)
                        .and_then(|e| e.attr(name))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(1)
                };
                let cols = span("colspan").clamp(1, 1000);
                let rs = match span("rowspan") {
                    0 => n_rows - i,
                    n => n.min(n_rows - i),
                };
                if busy.len() < j + cols {
                    busy.resize(j + cols, 0);
                }
                busy[j..j + cols]
                    .iter_mut()
                    .for_each(|b| *b = (*b).max(i + rs));
                g.cells.push(TCell {
                    node,
                    row: i,
                    col: j,
                    rows: rs,
                    cols,
                });
                j += cols;
            }
        }
        g.cols = busy.len();
        g
    }

    fn read_cols(&self, node: NodeId, out: &mut Vec<Len>) {
        if self.doc.is_tag(node, "colgroup") {
            let kids: Vec<NodeId> = self.doc.element_children(node).collect();
            if !kids.is_empty() {
                for c in kids {
                    self.read_cols(c, out);
                }
                return;
            }
        }
        let n = self
            .doc
            .element(node)
            .and_then(|e| e.attr("span"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 1000);
        let w = self.style(node).map_or(Len::Auto, |s| s.width);
        out.extend(std::iter::repeat(w).take(n));
    }

    fn cells_of(&self, row: NodeId) -> Vec<NodeId> {
        self.kids(row)
            .into_iter()
            .filter(|&c| {
                self.doc.element(c).is_some()
                    && self
                        .style(c)
                        .is_some_and(|s| s.display != Display::None && !s.is_out_of_flow())
            })
            .collect()
    }

    /// Espaço entre células: (horizontal, vertical, espaço também em volta).
    fn table_spacing(&self, s: &ComputedStyle, g: &TableGrid) -> (f32, f32, bool) {
        let inh = s.inh();
        if !inh.border_collapse {
            return (inh.border_spacing[0], inh.border_spacing[1], true);
        }
        // Bordas fundidas: as vizinhas se sobrepõem.
        let (mut h, mut v) = (0.0f32, 0.0f32);
        for c in &g.cells {
            if let Some(cs) = self.style(c.node) {
                let b = &cs.border_width;
                h = h.max(b[LEFT].min(b[RIGHT]));
                v = v.max(b[TOP].min(b[BOTTOM]));
            }
        }
        (-h, -v, false)
    }

    fn table_cols_spec(&self, g: &TableGrid, sp: f32) -> Vec<Col> {
        let mut cols = vec![Col::default(); g.cols];
        for (c, w) in cols.iter_mut().zip(&g.col_w) {
            match *w {
                Len::Px(v) => c.px = Some(v),
                Len::Pct(p) => c.pct = Some(p),
                _ => {}
            }
        }
        let mut wide = Vec::new();
        for cell in &g.cells {
            let Some(s) = self.style(cell.node) else {
                continue;
            };
            let (mut min, max) = self.widths(cell.node);
            if s.clips() && s.white_space.wraps() {
                min = min.min(max);
            }
            if cell.cols > 1 {
                wide.push((cell, min, max, s.width));
                continue;
            }
            let c = &mut cols[cell.col];
            c.min = c.min.max(min);
            c.max = c.max.max(max);
            match s.width {
                // A largura de uma célula é um desejo: o conteúdo indivisível
                // ainda pode alargá-la.
                Len::Px(_) => c.px = Some(c.px.unwrap_or(0.0).max(max)),
                Len::Pct(p) => c.pct = Some(c.pct.unwrap_or(0.0).max(p)),
                _ => {}
            }
        }
        wide.sort_by_key(|w| w.0.cols);
        for (cell, min, max, width) in wide {
            let r = cell.col..cell.col + cell.cols;
            let gaps = sp * (cell.cols - 1) as f32;
            if let Len::Pct(p) = width {
                let known: f32 = cols[r.clone()].iter().filter_map(|c| c.pct).sum();
                let free: Vec<usize> = r.clone().filter(|&k| cols[k].pct.is_none()).collect();
                for &k in &free {
                    cols[k].pct = Some((p - known).max(0.0) / free.len() as f32);
                }
            }
            let grow = |cols: &mut [Col], want: f32, get: fn(&mut Col) -> &mut f32| {
                let have: f32 = cols.iter_mut().map(|c| *get(c)).sum();
                let need = want - gaps - have;
                if need > 0.0 {
                    let n = cols.len() as f32;
                    for c in cols {
                        let v = get(c);
                        *v += if have > 0.0 {
                            need * *v / have
                        } else {
                            need / n
                        };
                    }
                }
            };
            grow(&mut cols[r.clone()], min, |c| &mut c.min);
            grow(&mut cols[r], max, |c| &mut c.max);
        }
        for c in &mut cols {
            c.max = c.max.max(c.min);
        }
        cols
    }

    /// (min-content, max-content) do conteúdo de uma tabela.
    pub(crate) fn table_widths(&self, node: NodeId, s: &'a ComputedStyle) -> (f32, f32) {
        let g = self.table_grid(node);
        let (sp, _, outer) = self.table_spacing(s, &g);
        let cols = self.table_cols_spec(&g, sp);
        let gaps = table_gaps(g.cols, sp, outer);
        let mut min = gaps + cols.iter().map(|c| c.min).sum::<f32>();
        let mut max = gaps
            + cols
                .iter()
                .map(|c| c.px.map_or(c.max, |p| p.max(c.min)))
                .sum::<f32>();
        // Colunas em `%` pedem uma tabela larga o bastante para as outras.
        for c in &cols {
            if let Some(p) = c.pct.filter(|p| *p > 0.0) {
                max = max.max((c.max * 100.0 / p).min(1e5) + gaps);
            }
        }
        if !g.content.is_empty() {
            (min, max) = self.kids_widths(node, &g.content);
        }
        for &c in &g.captions {
            let (a, _) = self.widths(c);
            min = min.max(a);
            max = max.max(a);
        }
        (min, max)
    }

    /// Larguras das colunas numa tabela cujo conteúdo tem até `w`. Com
    /// `fill`, ocupa `w` todo. Devolve as colunas e a largura do conteúdo.
    pub(crate) fn table_columns(
        &self,
        table: NodeId,
        s: &'a ComputedStyle,
        w: f32,
        fill: bool,
    ) -> (Vec<f32>, f32) {
        let g = self.table_grid(table);
        let (sp, _, outer) = self.table_spacing(s, &g);
        let gaps = table_gaps(g.cols, sp, outer);
        let avail = (w - gaps).max(0.0);
        if g.cols == 0 {
            let (min, max) = self.table_widths(table, s);
            return (Vec::new(), if fill { w } else { max.min(w) }.max(min));
        }
        if s.ext().table_layout_fixed && fill {
            let cols = self.fixed_columns(&g, avail);
            let total = cols.iter().sum::<f32>() + gaps;
            return (cols, total.max(w));
        }
        let cols = self.table_cols_spec(&g, sp);
        let sum_min: f32 = cols.iter().map(|c| c.min).sum();
        let target = if fill {
            avail
        } else {
            (self.table_widths(table, s).1 - gaps).min(avail)
        }
        .max(sum_min);
        let out = share_columns(&cols, target);
        let total = out.iter().sum::<f32>() + gaps;
        (out, total)
    }

    fn fixed_columns(&self, g: &TableGrid, w: f32) -> Vec<f32> {
        let mut spec: Vec<Option<f32>> = vec![None; g.cols];
        for (c, l) in spec.iter_mut().zip(&g.col_w) {
            *c = l.resolve(w);
        }
        for cell in g.cells.iter().filter(|c| c.row == 0) {
            let Some(cs) = self.style(cell.node) else {
                continue;
            };
            let bp = cs.border_width[LEFT]
                + cs.border_width[RIGHT]
                + cs.padding[LEFT].or_zero(w)
                + cs.padding[RIGHT].or_zero(w);
            let Some(v) = cs.width.resolve(w) else {
                continue;
            };
            let v = if cs.border_box || cs.width.is_relative() {
                v.max(bp)
            } else {
                v + bp
            };
            for c in &mut spec[cell.col..cell.col + cell.cols] {
                c.get_or_insert(v / cell.cols as f32);
            }
        }
        let known: f32 = spec.iter().flatten().sum();
        let autos = spec.iter().filter(|c| c.is_none()).count();
        let each = (w - known).max(0.0) / autos.max(1) as f32;
        let grow = if autos == 0 && known > 0.0 && known < w {
            w / known
        } else {
            1.0
        };
        spec.into_iter().map(|c| c.unwrap_or(each) * grow).collect()
    }

    /// Diagrama legendas, linhas e células; devolve a altura do conteúdo.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn table(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        cols: &[f32],
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let g = self.table_grid(node);
        let mut cy = y;
        let (below, above): (Vec<NodeId>, Vec<NodeId>) = g
            .captions
            .iter()
            .partition(|&&c| self.style(c).is_some_and(|s| s.inh().caption_bottom));
        for c in above {
            cy += self.block_with_margins(c, x, cy, w);
        }
        if g.rows.is_empty() {
            let (h, pending) = self.flow_kids(node, &g.content, s, x, cy, w, false);
            cy += h + pending;
            for c in below {
                cy += self.block_with_margins(c, x, cy, w);
            }
            return cy - y;
        }
        for &c in &g.abs {
            if let Some(cs) = self.style(c) {
                self.defer(c, cs, x, y);
            }
        }
        let (sp_x, sp_y, outer) = self.table_spacing(s, &g);
        let edge = |v: f32| if outer { v } else { 0.0 };
        let mut col_x = Vec::with_capacity(g.cols);
        let mut cx = x + edge(sp_x);
        for c in cols {
            col_x.push(cx);
            cx += c + sp_x;
        }
        let rtl = s.inh().rtl;
        if rtl {
            // Espelha: a primeira coluna fica à direita.
            let end = cx - sp_x + edge(sp_x);
            for (at, c) in col_x.iter_mut().zip(cols) {
                *at = x + end - *at - c;
            }
        }
        let top = cy + edge(sp_y);

        // Células na largura da coluna e com a altura do conteúdo.
        let n = g.rows.len();
        let mut placed: Vec<Placed> = Vec::with_capacity(g.cells.len());
        // Camadas e chaves de cada linha (`position`, `opacity`...).
        let cb_h = self.cb_h.take();
        let mut row_info = Vec::with_capacity(n);
        let mut k = 0;
        // O mesmo para o grupo de linhas aberto (`thead` preso no topo).
        let mut group_info = (self.key, self.layer);
        let mut in_group: Option<Saved> = None;
        for (i, r) in g.rows.iter().enumerate() {
            if i == 0 || g.rows[i - 1].group != r.group {
                if let Some(saved) = in_group.take() {
                    self.leave(saved);
                }
                let entered = r.group.and_then(|n| self.enter_part(n));
                let key = entered.as_ref().map_or(self.key, |s| s.1);
                group_info = (key, self.layer);
                in_group = entered.map(|s| s.0);
            }
            let saved = r.node.and_then(|n| self.enter_part(n));
            let key = saved.as_ref().map_or(self.key, |s| s.1);
            row_info.push((key, self.layer, group_info));
            while k < g.cells.len() && g.cells[k].row == i {
                let c = &g.cells[k];
                k += 1;
                let last = c.col + c.cols - 1;
                let (l, r) = if rtl { (last, c.col) } else { (c.col, last) };
                let cw = col_x[r] + cols[r] - col_x[l];
                let from = self.mark();
                let force = Force {
                    w: Some(cw),
                    ..Force::default()
                };
                let h = self.block_ex(c.node, col_x[l], top, cw, force);
                placed.push(Placed {
                    node: c.node,
                    from,
                    to: self.mark(),
                    x: col_x[l],
                    y: top,
                    w: cw,
                    cb_w: cw,
                    h,
                    text: false,
                    base: self.out.base.map(|b| b.0),
                    layer: self.layer,
                    key: self.key,
                    ctx: self.ctx,
                });
            }
            if let Some((saved, _)) = saved {
                self.leave(saved);
            }
        }
        if let Some(saved) = in_group {
            self.leave(saved);
        }
        self.cb_h = cb_h;

        // Altura das linhas: conteúdo, `height` e linhas de base.
        let mut row_h = vec![0.0f32; n];
        let mut asc = vec![0.0f32; n];
        for (r, h) in g.rows.iter().zip(&mut row_h) {
            if let Some(Len::Px(v)) = r.node.and_then(|n| self.style(n)).map(|s| s.height) {
                *h = v;
            }
        }
        let valign = |l: &Self, c: &TCell| l.style(c.node).map_or(VAlign::Middle, |s| s.valign);
        let on_base = |v: VAlign| !matches!(v, VAlign::Top | VAlign::Middle | VAlign::Bottom);
        for (p, c) in placed.iter().zip(&g.cells) {
            if on_base(valign(self, c)) {
                asc[c.row] = asc[c.row].max(p.base.unwrap_or(0.0));
            }
        }
        let needs: Vec<f32> = placed
            .iter()
            .zip(&g.cells)
            .map(|(p, c)| {
                p.h + if on_base(valign(self, c)) {
                    asc[c.row] - p.base.unwrap_or(0.0)
                } else {
                    0.0
                }
            })
            .collect();
        for (c, h) in g.cells.iter().zip(&needs).filter(|(c, _)| c.rows == 1) {
            row_h[c.row] = row_h[c.row].max(*h);
        }
        for (c, h) in g.cells.iter().zip(&needs).filter(|(c, _)| c.rows > 1) {
            let r = c.row..c.row + c.rows;
            let have = row_h[r.clone()].iter().sum::<f32>() + sp_y * (c.rows - 1) as f32;
            if *h > have {
                row_h[r.end - 1] += h - have;
            }
        }
        // `height` da tabela: a sobra vai para as linhas.
        let gaps = sp_y * (n - 1) as f32 + 2.0 * edge(sp_y);
        let total = row_h.iter().sum::<f32>() + gaps;
        let want = hd.def.unwrap_or(hd.min) - (cy - y);
        if want > total + 0.5 {
            let sum: f32 = row_h.iter().sum();
            for h in &mut row_h {
                *h += (want - total) * if sum > 0.0 { *h / sum } else { 1.0 / n as f32 };
            }
        }
        let mut row_y = Vec::with_capacity(n);
        let mut ry = top;
        for h in &row_h {
            row_y.push(ry);
            ry += h + sp_y;
        }

        let mut acts = Vec::with_capacity(placed.len());
        for (p, c) in placed.iter().zip(&g.cells) {
            let last = c.row + c.rows - 1;
            let h = row_y[last] + row_h[last] - row_y[c.row];
            let free = h - p.h;
            let dy = match valign(self, c) {
                VAlign::Top => 0.0,
                VAlign::Middle => free / 2.0,
                VAlign::Bottom => free,
                _ => asc[c.row] - p.base.unwrap_or(0.0),
            };
            let y = row_y[c.row];
            acts.push(if free > 0.5 && self.needs_relayout(c.node) {
                Act::Relayout {
                    x: p.x,
                    y,
                    w: p.w,
                    h: Some(h),
                    dy,
                }
            } else {
                Act::Shift(0.0, y - p.y + dy)
            });
        }
        let start = placed.first().map(|p| p.from);
        self.reflow(&placed, &acts);
        if let Some(i) = g.cells.iter().position(|c| c.row == 0) {
            let base = row_y[0]
                + if asc[0] > 0.0 {
                    asc[0]
                } else {
                    placed[i].base.unwrap_or(row_h[0])
                };
            self.note_base(base);
        }

        // Fundos (e bordas, se fundidas) de grupos e linhas, sob as células.
        let left = x + edge(sp_x);
        let width = cols.iter().sum::<f32>() + sp_x * g.cols.saturating_sub(1) as f32;
        let mut under: Vec<It> = Vec::new();
        let mut i = 0;
        while i < n {
            let group = g.rows[i].group;
            let end = (i..n).find(|&k| g.rows[k].group != group).unwrap_or(n);
            if let Some(gn) = group {
                let h = row_y[end - 1] + row_h[end - 1] - row_y[i];
                let r = Rect::new(left, row_y[i], width, h);
                self.table_part(gn, r, outer, row_info[i].2, &mut under);
            }
            for k in i..end {
                if let Some(rn) = g.rows[k].node {
                    let r = Rect::new(left, row_y[k], width, row_h[k]);
                    let (key, layer, _) = row_info[k];
                    self.table_part(rn, r, outer, (key, layer), &mut under);
                    self.stick_part(rn, r);
                }
            }
            if let Some(gn) = group {
                let h = row_y[end - 1] + row_h[end - 1] - row_y[i];
                self.stick_part(gn, Rect::new(left, row_y[i], width, h));
            }
            i = end;
        }
        if let Some(m) = start.filter(|_| !under.is_empty()) {
            self.items.splice(m.items..m.items, under);
        }
        let mut cy = ry - sp_y + edge(sp_y);
        for c in below {
            cy += self.block_with_margins(c, x, cy, w);
        }
        cy - y
    }

    /// Entra no contexto de pintura de uma linha ou grupo, se tem um.
    fn enter_part(&mut self, node: NodeId) -> Option<(Saved, Key)> {
        let s = self.style(node)?;
        (s.is_positioned() || s.opacity < 1.0 || s.has_filter()).then(|| self.enter(node, s))
    }

    /// Linha ou grupo preso na rolagem: as células dele já foram anotadas.
    fn stick_part(&mut self, node: NodeId, rect: Rect) {
        if let Some(s) = self.style(node) {
            if s.position == Position::Sticky {
                self.note_sticky(node, s, rect);
            }
        }
    }

    /// Caixa de uma linha ou grupo de linhas.
    fn table_part(
        &mut self,
        node: NodeId,
        rect: Rect,
        separate: bool,
        at: (Key, u32),
        out: &mut Vec<It>,
    ) {
        let Some(s) = self.style(node) else { return };
        let layer = std::mem::replace(&mut self.layer, at.1);
        if separate && s.has_border() {
            // Com bordas separadas, linhas e grupos não têm borda.
            let mut c = s.clone();
            c.border_width = [0.0; 4];
            out.extend(self.box_items(&c, rect, at.0));
        } else {
            let mut own = self.box_items(s, rect, at.0);
            canvas::own(&mut own, node);
            out.extend(own);
        }
        self.layer = layer;
        if self.wants_box(node, s) {
            self.links.push(LinkArea::of(self.public(node), rect));
        }
    }

    /// Bloco avulso com as próprias margens; devolve a altura total.
    fn block_with_margins(&mut self, node: NodeId, x: f32, y: f32, w: f32) -> f32 {
        let Some(s) = self.style(node) else {
            return 0.0;
        };
        let m = margins(s, w);
        let h = self.block(node, x, y + m[TOP], w);
        m[TOP] + h + m[BOTTOM]
    }
}

fn table_gaps(cols: usize, sp: f32, outer: bool) -> f32 {
    if cols == 0 {
        return 0.0;
    }
    sp * (cols - 1) as f32 + if outer { 2.0 * sp } else { 0.0 }
}

/// Divide `w` entre as colunas (algoritmo automático do CSS 2.1): `%`
/// primeiro, depois as de largura fixa e o resto entre as automáticas.
fn share_columns(cols: &[Col], w: f32) -> Vec<f32> {
    let n = cols.len();
    let mut out: Vec<f32> = cols.iter().map(|c| c.min).collect();
    let mut left = w - out.iter().sum::<f32>();
    if left <= 0.0 {
        return out;
    }
    let pct_sum: f32 = cols.iter().filter_map(|c| c.pct).sum();
    let pct_k = if pct_sum > 100.0 {
        100.0 / pct_sum
    } else {
        1.0
    };
    let want: Vec<f32> = cols
        .iter()
        .map(|c| match (c.pct, c.px) {
            (Some(p), _) => w * p * pct_k / 100.0,
            (None, Some(p)) => p,
            _ => c.max,
        })
        .collect();
    let class = |c: &Col| match (c.pct, c.px) {
        (Some(_), _) => 0,
        (None, Some(_)) => 1,
        _ => 2,
    };
    for k in 0..3 {
        let need: f32 = (0..n)
            .filter(|&i| class(&cols[i]) == k)
            .map(|i| (want[i] - out[i]).max(0.0))
            .sum();
        if need <= 0.0 {
            continue;
        }
        let f = (left / need).min(1.0);
        for i in (0..n).filter(|&i| class(&cols[i]) == k) {
            out[i] += (want[i] - out[i]).max(0.0) * f;
        }
        left -= need * f;
        if left <= 0.01 {
            return out;
        }
    }
    // Sobra: automáticas na proporção do conteúdo; sem elas, as fixas e, por
    // fim, as de `%`.
    for k in [2, 1, 0] {
        let pick: Vec<usize> = (0..n).filter(|&i| class(&cols[i]) == k).collect();
        if pick.is_empty() {
            continue;
        }
        let sum: f32 = pick.iter().map(|&i| want[i]).sum();
        for &i in &pick {
            out[i] += left
                * if sum > 0.0 {
                    want[i] / sum
                } else {
                    1.0 / pick.len() as f32
                };
        }
        break;
    }
    out
}
