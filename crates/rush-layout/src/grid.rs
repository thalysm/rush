//! Grid: linhas nomeadas, áreas, trilhas implícitas, `repeat(auto-fit)`,
//! fluxo por coluna, `dense`, `minmax`/`fit-content`/`fr` e `subgrid`.

use super::flex::{justify, Act, Placed};
use super::*;
use rush_style::{GridTracks, Track, TrackSize};

/// Trilhas de uma grade: `(início, tamanho)` em px, a partir do canto da
/// caixa de conteúdo, e os nomes das linhas (índice a partir de 0).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridLines {
    pub cols: Vec<(f32, f32)>,
    pub rows: Vec<(f32, f32)>,
    pub col_names: Vec<(usize, Arc<str>)>,
    pub row_names: Vec<(usize, Arc<str>)>,
}

/// As trilhas usadas por cada grade do documento.
pub type Grids = Arc<rush_dom::NodeMap<Arc<GridLines>>>;

/// O que um `subgrid` recebe do pai num eixo: quantas trilhas ocupa, o vão
/// entre elas e os tamanhos (`None`: o pai ainda pergunta quanto precisam).
#[derive(Clone, Debug)]
pub(crate) struct Sub {
    count: usize,
    gap: f32,
    sizes: Option<Vec<f32>>,
}

/// Trilhas de um eixo já expandidas.
#[derive(Default)]
struct Axis {
    tracks: Vec<Track>,
    /// (linha 0-based, nome).
    names: Vec<(usize, Arc<str>)>,
    /// Trilhas de `auto-fit`, que somem se ficarem vazias.
    fit: std::ops::Range<usize>,
}

/// Posição pedida num eixo.
#[derive(Clone, Copy, Debug)]
struct Want {
    start: Option<usize>,
    span: usize,
}

/// Contribuição de um item para as trilhas que ocupa.
#[derive(Clone, Copy, Debug)]
struct Contrib {
    at: usize,
    span: usize,
    /// Mínimo automático, min-content e max-content (com margens).
    auto_min: f32,
    min: f32,
    max: f32,
}

/// Espaço para as trilhas.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Room {
    Def(f32),
    Min,
    Max,
}

fn track_name(a: &Axis, name: &str, end: bool) -> Option<usize> {
    let suffix = if end { "-end" } else { "-start" };
    let find = |f: &dyn Fn(&str) -> bool| a.names.iter().find(|(_, n)| f(n)).map(|(i, _)| *i);
    find(&|n| n.strip_suffix(suffix) == Some(name)).or_else(|| find(&|n| n == name))
}

/// Ocupação da grade no eixo principal (linhas do fluxo) × secundário.
struct Occupied {
    minor: usize,
    cells: Vec<bool>,
}

impl Occupied {
    fn free(&self, major: usize, ms: usize, minor: usize, ns: usize) -> bool {
        (major..major + ms).all(|r| {
            let row = r * self.minor;
            (minor..minor + ns).all(|c| !self.cells.get(row + c).copied().unwrap_or(false))
        })
    }

    fn take(&mut self, major: usize, ms: usize, minor: usize, ns: usize) {
        let need = (major + ms) * self.minor;
        if self.cells.len() < need {
            self.cells.resize(need, false);
        }
        for r in major..major + ms {
            let row = r * self.minor;
            self.cells[row + minor..row + minor + ns].fill(true);
        }
    }
}

/// Célula resolvida: (início, span) de coluna e de linha.
#[derive(Clone, Copy, Debug)]
struct Cell {
    col: (usize, usize),
    row: (usize, usize),
}

/// Posiciona os itens; `wants` traz (colunas, linhas). Devolve as células.
fn place(wants: &[(Want, Want)], cols: usize, rows: usize, by_col: bool, dense: bool) -> Vec<Cell> {
    // Eixo secundário: o que dá a volta (colunas, no fluxo por linha).
    let split = |w: &(Want, Want)| if by_col { (w.1, w.0) } else { *w };
    let mut minor = if by_col { rows } else { cols }.max(1);
    for w in wants {
        let (n, _) = split(w);
        minor = minor.max(n.start.unwrap_or(0) + n.span);
    }
    let mut occ = Occupied {
        minor,
        cells: Vec::new(),
    };
    let mut out: Vec<Option<(usize, usize)>> = vec![None; wants.len()];
    // Totalmente explícitos.
    for (i, w) in wants.iter().enumerate() {
        let (n, m) = split(w);
        if let (Some(a), Some(b)) = (n.start, m.start) {
            occ.take(b, m.span, a, n.span);
            out[i] = Some((a, b));
        }
    }
    // Presos a uma linha do eixo principal.
    for (i, w) in wants.iter().enumerate() {
        let (n, m) = split(w);
        if let (None, Some(b)) = (n.start, m.start) {
            let a = (0..=minor - n.span)
                .find(|&a| occ.free(b, m.span, a, n.span))
                .unwrap_or(0);
            occ.take(b, m.span, a, n.span);
            out[i] = Some((a, b));
        }
    }
    // Os demais, com o cursor.
    let (mut b, mut a) = (0usize, 0usize);
    for (i, w) in wants.iter().enumerate() {
        if out[i].is_some() {
            continue;
        }
        let (n, m) = split(w);
        if dense {
            (b, a) = (0, 0);
        }
        if let Some(st) = n.start {
            if st < a {
                b += 1;
            }
            a = st;
            while !occ.free(b, m.span, a, n.span) {
                b += 1;
            }
        } else {
            while a + n.span > minor || !occ.free(b, m.span, a, n.span) {
                a += 1;
                if a + n.span > minor {
                    a = 0;
                    b += 1;
                }
            }
        }
        occ.take(b, m.span, a, n.span);
        out[i] = Some((a, b));
        a += n.span;
    }
    wants
        .iter()
        .zip(out)
        .map(|(w, p)| {
            let (n, m) = split(w);
            let (a, b) = p.unwrap_or_default();
            if by_col {
                Cell {
                    col: (b, m.span),
                    row: (a, n.span),
                }
            } else {
                Cell {
                    col: (a, n.span),
                    row: (b, m.span),
                }
            }
        })
        .collect()
}

/// Tamanhos das trilhas (algoritmo da especificação, simplificado: a sobra
/// de itens de várias trilhas se divide por igual entre as intrínsecas).
fn size_tracks(
    tracks: &[Track],
    items: &[Contrib],
    gap: f32,
    room: Room,
    stretch: bool,
) -> Vec<f32> {
    let n = tracks.len();
    let def = match room {
        Room::Def(w) => Some(w),
        _ => None,
    };
    let len = |t: TrackSize| match t {
        TrackSize::Len(l) if l.is_relative() => def.and_then(|w| l.resolve(w)),
        TrackSize::Len(l) => l.resolve(0.0),
        _ => None,
    };
    let fr = |t: &Track| match t.max {
        TrackSize::Fr(f) => Some(f.max(0.0)),
        _ => None,
    };
    let mut base = vec![0.0f32; n];
    let mut limit = vec![f32::INFINITY; n];
    // Trilha com limite fixo (ou `fr`) não cresce com o conteúdo.
    let mut open = vec![false; n];
    for (k, t) in tracks.iter().enumerate() {
        base[k] = len(t.min).unwrap_or(0.0).max(0.0);
        match len(t.max) {
            Some(l) => limit[k] = l.max(base[k]),
            None => open[k] = fr(t).is_none(),
        }
    }
    let intrinsic_min = |t: &Track| len(t.min).is_none();
    let want_min = |t: &Track, i: &Contrib| match t.min {
        TrackSize::MaxContent => i.max,
        TrackSize::MinContent => i.min,
        _ if room == Room::Max => i.max.min(i.auto_min.max(i.min)),
        _ => i.auto_min,
    };
    let want_max = |t: &Track, i: &Contrib| match t.max {
        TrackSize::MinContent => i.min,
        _ => i.max,
    };
    // Percentual sem espaço definido não limita nada.
    let fit = |t: &Track, base: f32, v: f32| match t.fit.and_then(|l| len(TrackSize::Len(l))) {
        Some(f) => v.min(f.max(base)),
        None => v,
    };
    let mut lim_c = vec![0.0f32; n];
    for i in items.iter().filter(|i| i.span == 1) {
        let (k, t) = (i.at, &tracks[i.at]);
        if intrinsic_min(t) {
            base[k] = base[k].max(want_min(t, i));
        }
        if open[k] {
            lim_c[k] = lim_c[k].max(want_max(t, i));
        }
    }
    for (k, t) in tracks.iter().enumerate() {
        if open[k] {
            lim_c[k] = fit(t, base[k], lim_c[k]).max(base[k]);
        }
        if limit[k] < base[k] {
            limit[k] = base[k];
        }
    }
    // Itens de várias trilhas, dos menores para os maiores.
    let mut multi: Vec<&Contrib> = items.iter().filter(|i| i.span > 1).collect();
    multi.sort_by_key(|i| i.span);
    for i in multi {
        let r = i.at..i.at + i.span;
        let gaps = gap * (i.span - 1) as f32;
        let flexible = r.clone().any(|k| fr(&tracks[k]).is_some());
        let pick: Vec<usize> = r
            .clone()
            .filter(|&k| intrinsic_min(&tracks[k]) && (!flexible || fr(&tracks[k]).is_some()))
            .collect();
        if !pick.is_empty() {
            let want = pick
                .iter()
                .map(|&k| want_min(&tracks[k], i))
                .fold(0.0, f32::max);
            let mut need = want - gaps - r.clone().map(|k| base[k]).sum::<f32>();
            // Primeiro até o limite de cada uma; o resto por igual.
            let mut grow: Vec<usize> = pick.clone();
            while need > 0.01 && !grow.is_empty() {
                let each = need / grow.len() as f32;
                grow.retain(|&k| {
                    let cap = if open[k] { lim_c[k] } else { limit[k] };
                    let add = each.min((cap - base[k]).max(0.0));
                    base[k] += add;
                    need -= add;
                    add >= each - 1e-4
                });
            }
            if need > 0.01 {
                let each = need / pick.len() as f32;
                pick.iter().for_each(|&k| base[k] += each);
            }
        }
        for k in r.clone().filter(|&k| open[k]) {
            lim_c[k] = lim_c[k].max(base[k]);
        }
        if !flexible {
            let tall: Vec<usize> = r.clone().filter(|&k| open[k]).collect();
            let used: f32 = r
                .clone()
                .map(|k| if open[k] { lim_c[k] } else { limit[k].min(1e6) })
                .sum();
            let need = i.max - gaps - used;
            if need > 0.0 && !tall.is_empty() {
                let each = need / tall.len() as f32;
                for k in tall {
                    lim_c[k] = fit(&tracks[k], base[k], lim_c[k] + each).max(base[k]);
                }
            }
        }
    }
    for k in 0..n {
        if open[k] {
            limit[k] = lim_c[k].max(base[k]);
        }
    }

    let gaps = gap * n.saturating_sub(1) as f32;
    let has_fr = tracks.iter().any(|t| fr(t).is_some());
    let plain = |k: &usize| fr(&tracks[*k]).is_none();
    match room {
        Room::Min => return finish_fr(tracks, base, items, false),
        Room::Max => {
            for k in (0..n).filter(plain) {
                base[k] = limit[k];
            }
            return finish_fr(tracks, base, items, true);
        }
        Room::Def(_) => {}
    }
    let Room::Def(w) = room else { return base };
    // Cresce até os limites.
    let mut free = w - gaps - base.iter().sum::<f32>();
    let mut grow: Vec<usize> = (0..n)
        .filter(plain)
        .filter(|&k| limit[k] > base[k] + 0.01)
        .collect();
    while free > 0.01 && !grow.is_empty() {
        let each = free / grow.len() as f32;
        let before = free;
        grow.retain(|&k| {
            let add = each.min(limit[k] - base[k]);
            base[k] += add;
            free -= add;
            limit[k] - base[k] > 0.01
        });
        if before - free < 0.01 {
            break;
        }
    }
    if has_fr {
        // Tamanho de 1fr: trilhas cuja base já é maior ficam de fora.
        let mut rigid: Vec<bool> = tracks.iter().map(|t| fr(t).is_none()).collect();
        loop {
            let left = w - gaps - (0..n).filter(|&k| rigid[k]).map(|k| base[k]).sum::<f32>();
            let sum: f32 = (0..n)
                .filter(|&k| !rigid[k])
                .filter_map(|k| fr(&tracks[k]))
                .sum();
            let unit = left.max(0.0) / sum.max(1.0);
            let mut again = false;
            for k in 0..n {
                if !rigid[k] && base[k] > unit * fr(&tracks[k]).unwrap_or(0.0) + 0.01 {
                    rigid[k] = true;
                    again = true;
                }
            }
            if !again {
                for k in (0..n).filter(|&k| !rigid[k]) {
                    base[k] = unit * fr(&tracks[k]).unwrap_or(0.0);
                }
                break;
            }
        }
    } else if stretch {
        let free = w - gaps - base.iter().sum::<f32>();
        let autos: Vec<usize> = (0..n)
            .filter(|&k| tracks[k].max == TrackSize::Auto && tracks[k].fit.is_none())
            .collect();
        if free > 0.0 && !autos.is_empty() {
            let each = free / autos.len() as f32;
            autos.into_iter().for_each(|k| base[k] += each);
        }
    }
    base
}

/// `fr` sem espaço definido: a maior fração que o conteúdo pede.
fn finish_fr(tracks: &[Track], mut base: Vec<f32>, items: &[Contrib], max: bool) -> Vec<f32> {
    let fr = |k: usize| match tracks[k].max {
        TrackSize::Fr(f) => Some(f),
        _ => None,
    };
    let mut unit = 0.0f32;
    for (k, b) in base.iter().enumerate() {
        if let Some(f) = fr(k) {
            unit = unit.max(b / f.max(1.0));
        }
    }
    if max {
        for i in items {
            let r = i.at..i.at + i.span;
            let sum: f32 = r.clone().filter_map(fr).sum();
            if sum > 0.0 {
                let fixed: f32 = r.filter(|&k| fr(k).is_none()).map(|k| base[k]).sum();
                unit = unit.max((i.max - fixed) / sum.max(1.0));
            }
        }
        for (k, b) in base.iter_mut().enumerate() {
            if let Some(f) = fr(k) {
                *b = b.max(unit * f);
            }
        }
    }
    base
}

/// Posições das trilhas a partir de 0, com `*-content` aplicado.
fn track_offsets(size: &[f32], gap: f32, kw: Justify, room: Option<f32>) -> Vec<f32> {
    let n = size.len();
    let total = size.iter().sum::<f32>() + gap * n.saturating_sub(1) as f32;
    let (off, between) = room.map_or((0.0, 0.0), |w| justify(kw, w - total, n));
    let mut at = off;
    size.iter()
        .map(|s| {
            let p = at;
            at += s + gap + between;
            p
        })
        .collect()
}

impl<'a> Lay<'a> {
    /// Expande a lista de trilhas de um eixo.
    fn grid_axis(&self, s: &ComputedStyle, rows: bool, room: Option<f32>) -> Axis {
        let gap = if rows { s.row_gap } else { s.col_gap };
        let spec: Option<&GridTracks> = if rows {
            s.grid_rows.as_deref()
        } else {
            s.grid_cols.as_deref()
        };
        let mut a = Axis::default();
        if let Some(g) = spec {
            let (mut at, mut len, mut reps) = (g.tracks.len(), 0, 0);
            if let Some(r) = g.auto_repeat {
                (at, len) = (r.at as usize, r.len as usize);
                let size = |t: &Track| {
                    let v = |x: TrackSize| match x {
                        TrackSize::Len(l) => l.resolve(room.unwrap_or(0.0)),
                        _ => None,
                    };
                    v(t.max)
                        .or(v(t.min))
                        .unwrap_or(0.0)
                        .max(v(t.min).unwrap_or(0.0))
                };
                let rep: f32 =
                    g.tracks[at..at + len].iter().map(size).sum::<f32>() + gap * len as f32;
                let fixed: f32 = g.tracks[..at]
                    .iter()
                    .chain(&g.tracks[at + len..])
                    .map(|t| size(t) + gap)
                    .sum();
                reps = match room {
                    Some(w) if rep > 0.0 => {
                        (((w + gap - fixed) / rep + 1e-3).floor().max(1.0) as usize).min(512)
                    }
                    _ => 1,
                };
                if r.fit {
                    a.fit = at..at + len * reps;
                }
            }
            a.tracks.extend_from_slice(&g.tracks[..at]);
            for _ in 0..reps {
                a.tracks.extend_from_slice(&g.tracks[at..at + len]);
            }
            a.tracks.extend_from_slice(&g.tracks[at + len..]);
            for (i, n) in &g.names {
                let i = *i as usize;
                if len == 0 || i < at {
                    a.names.push((i, n.clone()));
                } else if i <= at + len {
                    // Dentro da repetição: uma linha por volta.
                    for r in 0..reps {
                        a.names.push((i + r * len, n.clone()));
                    }
                } else {
                    a.names.push((i + (reps - 1) * len, n.clone()));
                }
            }
            a.names.sort_by_key(|n| n.0);
        }
        if let Some(ar) = &s.grid_areas {
            let want = if rows { ar.rows } else { ar.cols } as usize;
            let auto = s.ext().grid_auto.as_deref();
            let mut k = 0;
            while a.tracks.len() < want {
                a.tracks.push(auto_track(auto, rows, k));
                k += 1;
            }
        }
        a
    }

    fn grid_cells(
        &self,
        s: &ComputedStyle,
        items: &[FItem<'a>],
        cols: &Axis,
        rows: &Axis,
    ) -> Vec<Cell> {
        let areas = s.grid_areas.as_deref();
        let want = |it: &FItem<'a>, is_row: bool| -> Want {
            let Some(cs) = it.s else {
                return Want {
                    start: None,
                    span: 1,
                };
            };
            let ax = if is_row { rows } else { cols };
            let n = ax.tracks.len();
            let g = if is_row { cs.grid_row } else { cs.grid_col };
            let names = cs
                .grid_names
                .as_deref()
                .map(|g| if is_row { &g.row } else { &g.col });
            let line = |v: i16| match v {
                0 => None,
                v if v > 0 => Some((v as usize - 1).min(1000)),
                v => Some((n as i32 + 1 + v as i32).max(0) as usize),
            };
            let pick = |i: usize, v: i16| match names.and_then(|n| n[i].as_deref()) {
                Some(name) => areas
                    .and_then(|a| a.line(name, is_row, i == 1).map(usize::from))
                    .or_else(|| track_name(ax, name, i == 1)),
                None => line(v),
            };
            let (a, b) = (pick(0, g.start), pick(1, g.end));
            let span = g.span.clamp(1, 512) as usize;
            match (a, b) {
                (Some(a), Some(b)) if a != b => Want {
                    start: Some(a.min(b)),
                    span: a.abs_diff(b),
                },
                (Some(a), _) => Want {
                    start: Some(a),
                    span,
                },
                (None, Some(b)) => Want {
                    start: Some(b.saturating_sub(span)),
                    span: span.min(b.max(1)),
                },
                (None, None) => Want { start: None, span },
            }
        };
        let wants: Vec<(Want, Want)> = items
            .iter()
            .map(|it| (want(it, false), want(it, true)))
            .collect();
        let auto = s.ext().grid_auto.as_deref();
        place(
            &wants,
            cols.tracks.len(),
            rows.tracks.len(),
            auto.is_some_and(|g| g.by_column),
            auto.is_some_and(|g| g.dense),
        )
    }

    /// Completa as trilhas implícitas e tira as vazias de `auto-fit`.
    fn fill_axis(&self, s: &ComputedStyle, a: &mut Axis, cells: &mut [Cell], rows: bool) {
        fn pos(c: &mut Cell, rows: bool) -> &mut (usize, usize) {
            if rows {
                &mut c.row
            } else {
                &mut c.col
            }
        }
        let auto = s.ext().grid_auto.as_deref();
        let need = cells
            .iter_mut()
            .map(|c| pos(c, rows).0 + pos(c, rows).1)
            .max()
            .unwrap_or(0);
        let explicit = a.tracks.len();
        while a.tracks.len() < need {
            a.tracks
                .push(auto_track(auto, rows, a.tracks.len() - explicit));
        }
        if a.fit.is_empty() {
            return;
        }
        let mut used = vec![false; a.tracks.len()];
        for c in cells.iter_mut() {
            let (p, n) = *pos(c, rows);
            used[p..p + n].fill(true);
        }
        for k in a.fit.clone().rev() {
            if !used[k] {
                a.tracks.remove(k);
                for c in cells.iter_mut() {
                    let p = pos(c, rows);
                    if p.0 > k {
                        p.0 -= 1;
                    }
                }
            }
        }
    }

    /// Contribuições dos itens para as colunas `tracks`. Com o espaço
    /// `definite`, trilhas de comprimento ou `minmax(0, 1fr)` não olham o
    /// conteúdo: medir a página inteira por elas seria trabalho à toa.
    fn col_contribs(
        &self,
        node: NodeId,
        items: &[FItem<'a>],
        cells: &[Cell],
        tracks: &[Track],
        definite: bool,
    ) -> Vec<Contrib> {
        let blind = |t: &Track| {
            matches!(t.min, TrackSize::Len(_))
                && matches!(t.max, TrackSize::Len(_) | TrackSize::Fr(_))
                && t.fit.is_none()
        };
        let mut out = Vec::with_capacity(items.len());
        for (it, c) in items.iter().zip(cells) {
            let (at, span) = c.col;
            if definite && tracks[at..at + span].iter().all(blind) {
                continue;
            }
            if let Some(cs) = it.s.filter(|_| spans(it, false)) {
                self.sub_contribs(it.node, cs, at, span, &mut out);
                continue;
            }
            let (min, max) = self.item_widths(it, node);
            // Itens que recortam podem encolher além do conteúdo.
            let auto_min = match it.s {
                Some(cs) if cs.clips() && cs.width.is_auto() && cs.min_width.is_auto() => {
                    cs.border_width[LEFT]
                        + cs.border_width[RIGHT]
                        + cs.padding[LEFT].or_zero(0.0)
                        + cs.padding[RIGHT].or_zero(0.0)
                }
                _ => min,
            };
            out.push(Contrib {
                at,
                span,
                auto_min,
                min,
                max,
            });
        }
        out
    }

    /// Um `subgrid` nas colunas `at..at + span` do pai: quem pede largura são
    /// os itens dele, cada um na sua trilha, com o recuo do `subgrid` nas das
    /// pontas.
    fn sub_contribs(
        &self,
        node: NodeId,
        s: &'a ComputedStyle,
        at: usize,
        span: usize,
        out: &mut Vec<Contrib>,
    ) {
        let items = self.anon_items(node);
        let mut cols = self.grid_axis(s, false, None);
        cols.tracks = vec![Track::AUTO; span];
        let rows = self.grid_axis(s, true, None);
        let mut cells = self.grid_cells(s, &items, &cols, &rows);
        for c in &mut cells {
            // Um `subgrid` não tem colunas além das do pai.
            c.col.0 = c.col.0.min(span - 1);
            c.col.1 = c.col.1.min(span - c.col.0);
        }
        let edge = sub_edges(s, 0.0);
        let inner = self.col_contribs(node, &items, &cells, &cols.tracks, false);
        let bare = [0, span - 1].map(|at| Contrib {
            at,
            span: 1,
            auto_min: 0.0,
            min: 0.0,
            max: 0.0,
        });
        for c in inner.into_iter().chain(bare) {
            let first = if c.at == 0 { edge[0] } else { 0.0 };
            let last = if c.at + c.span == span { edge[1] } else { 0.0 };
            let more = first + last;
            out.push(Contrib {
                at: at + c.at,
                span: c.span,
                auto_min: c.auto_min + more,
                min: c.min + more,
                max: c.max + more,
            });
        }
    }

    /// (min-content, max-content) do conteúdo de um grid.
    pub(crate) fn grid_widths(
        &self,
        node: NodeId,
        s: &'a ComputedStyle,
        items: &[FItem<'a>],
    ) -> (f32, f32) {
        let mut cols = self.grid_axis(s, false, None);
        let rows = self.grid_axis(s, true, None);
        let mut cells = self.grid_cells(s, items, &cols, &rows);
        self.fill_axis(s, &mut cols, &mut cells, false);
        if cols.tracks.is_empty() {
            return (0.0, 0.0);
        }
        let contribs = self.col_contribs(node, items, &cells, &cols.tracks, false);
        let gaps = s.col_gap * (cols.tracks.len() - 1) as f32;
        let sum = |room| {
            size_tracks(&cols.tracks, &contribs, s.col_gap, room, false)
                .iter()
                .sum::<f32>()
                + gaps
        };
        (sum(Room::Min), sum(Room::Max))
    }

    pub(crate) fn grid(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        hd: HDef,
    ) -> f32 {
        let items = self.flex_children(node, x, y);
        let sub = s
            .grid_cols
            .as_ref()
            .filter(|g| g.subgrid)
            .and_then(|_| self.subgrids.get(&node).cloned());
        let mut cols = self.grid_axis(s, false, Some(w));
        let mut col_gap = s.col_gap;
        if let Some((sizes, gap)) = sub {
            // As trilhas do pai, descontando borda e padding deste elemento.
            let total: f32 = sizes.iter().sum::<f32>() + gap * (sizes.len() - 1) as f32;
            let edge = sub_edges(s, total);
            let last = sizes.len() - 1;
            cols.tracks = sizes
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    let first = if i == 0 { edge[0] } else { 0.0 };
                    let cut = first + if i == last { edge[1] } else { 0.0 };
                    let l = TrackSize::Len(Len::Px((v - cut).max(0.0)));
                    Track {
                        min: l,
                        max: l,
                        fit: None,
                    }
                })
                .collect();
            if s.col_gap_normal {
                col_gap = gap;
            }
        }
        let mut rows = self.grid_axis(s, true, hd.def);
        let mut row_gap = s.row_gap;
        let sub = s.grid_rows.as_ref().filter(|g| g.subgrid);
        if let Some(sub) = sub.and_then(|_| self.row_subgrids.get(&node).cloned()) {
            // Descontando a borda e o padding deste elemento.
            let edge = [TOP, BOTTOM].map(|i| s.border_width[i] + s.padding[i].or_zero(w));
            rows.tracks = match sub.sizes {
                None => vec![Track::AUTO; sub.count],
                Some(sizes) => (0..sizes.len())
                    .map(|i| {
                        let first = if i == 0 { edge[0] } else { 0.0 };
                        let last = if i + 1 == sizes.len() { edge[1] } else { 0.0 };
                        let l = TrackSize::Len(Len::Px((sizes[i] - first - last).max(0.0)));
                        Track {
                            min: l,
                            max: l,
                            fit: None,
                        }
                    })
                    .collect(),
            };
            if s.row_gap_normal {
                row_gap = sub.gap;
            }
        }
        let mut cells = self.grid_cells(s, &items, &cols, &rows);
        self.fill_axis(s, &mut cols, &mut cells, false);
        self.fill_axis(s, &mut rows, &mut cells, true);

        // Colunas.
        let contribs = self.col_contribs(node, &items, &cells, &cols.tracks, true);
        let col_w = size_tracks(
            &cols.tracks,
            &contribs,
            col_gap,
            Room::Def(w),
            s.justify == Justify::Stretch,
        );
        let mut col_x = track_offsets(&col_w, col_gap, s.justify, Some(w));
        let rtl = s.inh().rtl;
        if rtl {
            for (at, cw) in col_x.iter_mut().zip(&col_w) {
                *at = w - *at - cw;
            }
        }

        // Itens na largura da área e com a altura do conteúdo.
        let cb_h = self.cb_h;
        let mut placed: Vec<Placed> = Vec::with_capacity(items.len());
        let mut meta: Vec<([f32; 4], Align)> = Vec::with_capacity(items.len());
        for (it, c) in items.iter().zip(&cells) {
            let last = c.col.0 + c.col.1 - 1;
            // A coluna mais à esquerda e a mais à direita da área.
            let (l, r) = if rtl {
                (last, c.col.0)
            } else {
                (c.col.0, last)
            };
            let aw = col_x[r] + col_w[r] - col_x[l];
            let ji =
                it.s.and_then(|cs| cs.justify_self)
                    .unwrap_or(s.justify_items);
            let (m, bw, ox) = self.cross_width(it, node, ji, aw);
            // Alturas em `%` valem contra a área, que ainda não se sabe.
            self.cb_h = None;
            if it
                .s
                .and_then(|cs| cs.grid_cols.as_deref())
                .is_some_and(|g| g.subgrid)
            {
                let sizes = col_w[c.col.0..=last].to_vec();
                self.subgrids.insert(it.node, (sizes, col_gap));
            }
            if spans_rows(it) {
                let sub = Sub {
                    count: c.row.1,
                    gap: row_gap,
                    sizes: None,
                };
                self.row_subgrids.insert(it.node, sub);
            }
            let ix = x + col_x[l] + ox;
            placed.push(self.place_item(it, node, s, ix, y + m[TOP], bw, aw, None));
            let al = it.s.and_then(|cs| cs.align_self).unwrap_or(s.align_items);
            meta.push((m, al));
        }
        self.cb_h = cb_h;

        // Linha de base comum por linha da grade.
        let mut asc = vec![0.0f32; rows.tracks.len()];
        for ((p, (m, al)), c) in placed.iter().zip(&meta).zip(&cells) {
            if *al == Align::Baseline {
                let a = &mut asc[c.row.0];
                *a = a.max(m[TOP] + p.base.unwrap_or(p.h));
            }
        }
        let shim = |p: &Placed, m: &[f32; 4], al: Align, c: &Cell| {
            if al == Align::Baseline {
                asc[c.row.0] - m[TOP] - p.base.unwrap_or(p.h)
            } else {
                0.0
            }
        };
        let mut contribs: Vec<Contrib> = Vec::with_capacity(placed.len());
        for (((p, (m, al)), c), it) in placed.iter().zip(&meta).zip(&cells).zip(&items) {
            let mut add = |at, span, h| {
                contribs.push(Contrib {
                    at,
                    span,
                    auto_min: h,
                    min: h,
                    max: h,
                })
            };
            let inner = self.grids.get(&it.node).filter(|_| spans_rows(it));
            if let (Some(lines), Some(cs)) = (inner, it.s) {
                // Num `subgrid`, quem pede altura são os itens dele, cada um
                // na sua trilha.
                let edge = |i: usize| m[i] + cs.border_width[i] + cs.padding[i].or_zero(p.cb_w);
                let last = lines.rows.len().saturating_sub(1);
                for (i, (_, h)) in lines.rows.iter().enumerate().take(c.row.1) {
                    let top = if i == 0 { edge(TOP) } else { 0.0 };
                    let bottom = if i == last { edge(BOTTOM) } else { 0.0 };
                    add(c.row.0 + i, 1, h + top + bottom);
                }
                continue;
            }
            let h = p.h + m[TOP] + m[BOTTOM] + shim(p, m, *al, c);
            add(c.row.0, c.row.1, h);
        }
        let stretch = s.align_content == Justify::Stretch;
        let size = |room| size_tracks(&rows.tracks, &contribs, row_gap, room, stretch);
        let sum = |v: &[f32]| v.iter().sum::<f32>() + row_gap * v.len().saturating_sub(1) as f32;
        let (row_h, inner) = match hd.def {
            Some(h) => (size(Room::Def(h)), h),
            None => {
                let auto = size(Room::Max);
                let total = sum(&auto);
                let inner = hd.clamp(total);
                if (inner - total).abs() > 0.5 {
                    (size(Room::Def(inner)), inner)
                } else {
                    (auto, inner.max(total))
                }
            }
        };
        let row_y = track_offsets(&row_h, row_gap, s.align_content, Some(inner));

        let tracks =
            |at: &[f32], size: &[f32]| at.iter().copied().zip(size.iter().copied()).collect();
        let lines = GridLines {
            cols: tracks(&col_x, &col_w),
            rows: tracks(&row_y, &row_h),
            col_names: cols.names,
            row_names: rows.names,
        };
        if self.grids.get(&node).map(|g| &**g) != Some(&lines) {
            Arc::make_mut(&mut self.grids).insert(node, Arc::new(lines));
        }

        let mut acts = Vec::with_capacity(placed.len());
        for (((p, (m, al)), c), it) in placed.iter().zip(&meta).zip(&cells).zip(&items) {
            let last = c.row.0 + c.row.1 - 1;
            let ah = row_y[last] + row_h[last] - row_y[c.row.0];
            let top = y + row_y[c.row.0] + m[TOP];
            let free = ah - p.h - m[TOP] - m[BOTTOM];
            let mut dy = top - p.y;
            if spans_rows(it) {
                let sub = Sub {
                    count: c.row.1,
                    gap: row_gap,
                    sizes: Some(row_h[c.row.0..=last].to_vec()),
                };
                self.row_subgrids.insert(it.node, sub);
                acts.push(Act::Relayout {
                    x: p.x,
                    y: top,
                    w: p.w,
                    h: Some((ah - m[TOP] - m[BOTTOM]).max(0.0)),
                    dy: 0.0,
                });
                continue;
            }
            if let Some(cs) = it.s {
                let (mt, mb) = (cs.margin[TOP].is_auto(), cs.margin[BOTTOM].is_auto());
                // Altura em `%` da área.
                if let Some(h) = resolve_h(cs.height, Some(ah)).filter(|_| cs.height.is_relative())
                {
                    let vbp = cs.border_width[TOP]
                        + cs.border_width[BOTTOM]
                        + cs.padding[TOP].or_zero(p.cb_w)
                        + cs.padding[BOTTOM].or_zero(p.cb_w);
                    // Os limites valem antes do alinhamento: o que sobra da
                    // área vai para as margens `auto` ou para `align-self`.
                    let max = resolve_h(cs.max_height, Some(ah)).unwrap_or(f32::MAX);
                    let min = resolve_h(cs.min_height, Some(ah)).unwrap_or(0.0);
                    let h = h.min(max).max(min);
                    let h = if cs.border_box { h.max(vbp) } else { h + vbp };
                    let free = ah - h - m[TOP] - m[BOTTOM];
                    let shift = match (mt, mb) {
                        (true, true) => free.max(0.0) / 2.0,
                        (true, false) => free.max(0.0),
                        (false, true) => 0.0,
                        _ => match al {
                            Align::Center => free / 2.0,
                            Align::End => free,
                            _ => 0.0,
                        },
                    };
                    acts.push(Act::Relayout {
                        x: p.x,
                        y: top + shift,
                        w: p.w,
                        h: Some(h),
                        dy: 0.0,
                    });
                    continue;
                }
                let auto = cs.height.is_auto() && cs.aspect_ratio.is_none();
                if *al == Align::Stretch
                    && auto
                    && !mt
                    && !mb
                    && !self.is_replaced(it.node)
                    && free.abs() > 0.5
                    && (free > 0.0 || cs.clips())
                    && self.needs_relayout(p.node)
                {
                    acts.push(Act::Relayout {
                        x: p.x,
                        y: top,
                        w: p.w,
                        h: Some((ah - m[TOP] - m[BOTTOM]).max(0.0)),
                        dy: 0.0,
                    });
                    continue;
                }
                dy += match (mt, mb) {
                    (true, true) => free.max(0.0) / 2.0,
                    (true, false) => free.max(0.0),
                    _ => 0.0,
                };
                if mt || mb {
                    acts.push(Act::Shift(0.0, dy));
                    continue;
                }
            }
            dy += match al {
                Align::Center => free / 2.0,
                Align::End => free,
                Align::Baseline => shim(p, m, *al, c),
                _ => 0.0,
            };
            acts.push(Act::Shift(0.0, dy));
        }
        self.reflow(&placed, &acts);
        let first = (0..placed.len()).min_by_key(|&i| (cells[i].row.0, cells[i].col.0));
        if let Some(i) = first {
            self.note_item_base(&placed[i], acts[i]);
        }
        inner
    }
}

/// O item é um grid que usa as linhas (`rows`) ou as colunas do pai
/// (`grid-template-*: subgrid`)?
fn spans(it: &FItem, rows: bool) -> bool {
    let sub = |s: &ComputedStyle| {
        let g = if rows { &s.grid_rows } else { &s.grid_cols };
        g.as_deref().is_some_and(|g| g.subgrid)
    };
    it.s.is_some_and(|s| s.display.is_grid() && sub(s))
}

fn spans_rows(it: &FItem) -> bool {
    spans(it, true)
}

/// Margem, borda e padding de um `subgrid` na primeira e na última coluna;
/// `cb` é a largura da área dele.
fn sub_edges(s: &ComputedStyle, cb: f32) -> [f32; 2] {
    let edge = |i: usize| s.margin[i].or_zero(cb) + s.border_width[i] + s.padding[i].or_zero(cb);
    if s.inh().rtl {
        [edge(RIGHT), edge(LEFT)]
    } else {
        [edge(LEFT), edge(RIGHT)]
    }
}

fn auto_track(auto: Option<&rush_style::GridAuto>, rows: bool, k: usize) -> Track {
    let list = auto.map_or(&[][..], |g| if rows { &g.rows } else { &g.cols });
    if list.is_empty() {
        Track::AUTO
    } else {
        list[k % list.len()]
    }
}
