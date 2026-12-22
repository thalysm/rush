//! Texto em colunas (`columns`, `column-count`, `column-width`): o conteúdo é
//! diagramado numa coluna só e depois fatiado entre linhas de texto.

use super::*;

/// `column-gap` de um contêiner em colunas (`normal` = 1em).
pub(crate) fn column_gap(s: &ComputedStyle) -> f32 {
    if s.col_gap_normal {
        s.font_size
    } else {
        s.col_gap
    }
}

/// Colunas pedidas pelo estilo, se houver.
pub(crate) fn columns_of(s: &ComputedStyle) -> Option<&rush_style::Columns> {
    let c = &s.ext().columns;
    (c.count.is_some() || c.width.is_some()).then_some(c)
}

/// Topo de cada coluna quando elas têm até `h` de altura.
fn cut(units: &[(f32, f32)], y: f32, h: f32) -> Vec<f32> {
    let mut starts = vec![y];
    let mut a = y;
    for (i, u) in units.iter().enumerate() {
        if i > 0 && u.1 - a > h + 0.01 && u.0 > a {
            a = u.0;
            starts.push(a);
        }
    }
    starts
}

impl<'a> Lay<'a> {
    /// Registra um trecho que não pode ser cortado entre colunas.
    pub(crate) fn keep_together(&mut self, top: f32, h: f32) {
        if let Some(v) = &mut self.break_log {
            if h > 0.0 {
                v.push((top, top + h));
            }
        }
    }

    /// Fluxo em colunas; devolve a altura do conteúdo.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn columns(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        c: &rush_style::Columns,
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let gap = column_gap(s);
        let by_width = c
            .width
            .map(|cw| (((w + gap) / (cw.max(1.0) + gap)).floor() as usize).max(1));
        let n = match (c.count, by_width) {
            (Some(n), Some(b)) => (n as usize).min(b),
            (Some(n), None) => n as usize,
            (None, b) => b.unwrap_or(1),
        }
        .max(1);
        let cw = ((w - gap * (n - 1) as f32) / n as f32).max(0.0);
        let from = self.mark();
        let log = self.break_log.replace(Vec::new());
        let (h, pending) = self.flow(node, s, x, y, cw, false);
        let h = (h + pending).max(0.0);
        let mut raw = std::mem::replace(&mut self.break_log, log).unwrap_or_default();
        if n == 1 || raw.is_empty() {
            self.keep_together(y, h);
            return h;
        }
        raw.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut units: Vec<(f32, f32)> = Vec::with_capacity(raw.len());
        for u in raw {
            match units.last_mut() {
                Some(l) if u.0 < l.1 - 0.5 => l.1 = l.1.max(u.1),
                _ => units.push(u),
            }
        }
        // Altura das colunas: a pedida ou a menor que cabe em `n` colunas.
        let limit = hd.def.unwrap_or(hd.max);
        let starts = if c.fill_auto && limit.is_finite() {
            cut(&units, y, limit)
        } else {
            let tall = units.iter().map(|u| u.1 - u.0).fold(0.0, f32::max);
            let (mut lo, mut hi) = ((h / n as f32).max(tall), h.max(tall));
            if cut(&units, y, lo).len() > n {
                for _ in 0..14 {
                    if hi - lo < 0.5 {
                        break;
                    }
                    let mid = (lo + hi) / 2.0;
                    if cut(&units, y, mid).len() > n {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
            } else {
                hi = lo;
            }
            cut(&units, y, hi.min(limit.max(tall)))
        };
        let bottoms: Vec<f32> = (0..starts.len())
            .map(|i| match starts.get(i + 1) {
                Some(&next) => units
                    .iter()
                    .filter(|u| u.0 < next - 0.01)
                    .map(|u| u.1)
                    .fold(starts[i], f32::max),
                None => y + h,
            })
            .collect();
        let height = starts
            .iter()
            .zip(&bottoms)
            .map(|(a, b)| b - a)
            .fold(0.0, f32::max);
        let col_of = |v: f32| starts.iter().rposition(|a| v >= *a - 0.01).unwrap_or(0);
        let rtl = s.inh().rtl;
        let offset = |c: usize| {
            let dx = c as f32 * (cw + gap);
            (if rtl { w - cw - dx } else { dx }, y - starts[c])
        };

        let items = self.items.split_off(from.items);
        for mut it in items {
            let b = it.d.bounds();
            let text = matches!(it.d, DisplayItem::Text { .. });
            let (first, last) = if text || !b.h.is_finite() {
                let c = col_of(b.y + b.h / 2.0);
                (c, c)
            } else {
                (col_of(b.y + 0.5), col_of(b.bottom() - 0.5))
            };
            if first >= last {
                let (dx, dy) = offset(first);
                it.translate(dx, dy);
                self.items.push(it);
                continue;
            }
            // Fundo que atravessa colunas: um pedaço em cada uma.
            for c in first..=last {
                let mut piece = it.clone();
                let (dx, dy) = offset(c);
                piece.translate(dx, dy);
                let slice = Rect::new(-1e7, y, 2e7, bottoms[c] - starts[c]);
                piece.clip = Some(piece.clip.map_or(slice, |k| k.intersect(&slice)));
                self.items.push(piece);
            }
        }
        let links = self.links.split_off(from.links);
        for l in links {
            let (a, b) = (col_of(l.rect.y + 0.5), col_of(l.rect.bottom() - 0.5));
            for c in a..=b.max(a) {
                let mut l = l.clone();
                let top = l.rect.y.max(starts[c]);
                let bottom = l.rect.bottom().min(bottoms[c].max(top));
                let (dx, dy) = offset(c);
                l.rect = Rect::new(l.rect.x + dx, top + dy, l.rect.w, bottom - top);
                self.links.push(l);
            }
        }
        for p in &mut self.pend[from.pend..] {
            let (dx, dy) = offset(col_of(p.y));
            p.x += dx;
            p.y += dy;
        }
        for sc in &mut self.scrolls_out[from.scrolls..] {
            let (dx, dy) = offset(col_of(sc.rect.y + 0.5));
            sc.rect = sc.rect.translate(dx, dy);
        }
        if c.rule_visible && c.rule_width > 0.0 {
            let color = c.rule_color.unwrap_or(s.color);
            for i in 1..starts.len() {
                let mid = i as f32 * (cw + gap) - gap / 2.0;
                let rx = x + if rtl { w - mid } else { mid } - c.rule_width / 2.0;
                self.push(DisplayItem::Rect {
                    rect: Rect::new(rx, y, c.rule_width, height),
                    color,
                });
            }
        }
        self.keep_together(y, height);
        height
    }
}
