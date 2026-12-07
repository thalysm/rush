//! Faixas de tempo (`TimeRanges` do HTML): `SourceBuffer.buffered`,
//! `HTMLMediaElement.buffered`.

/// Folga (segundos) para unir faixas quase encostadas: quadros com tempos
/// arredondados não deixam buracos falsos.
pub const RANGE_TOLERANCE: f64 = 1e-3;

/// Conjunto ordenado de faixas `[início, fim)` em segundos, sem sobreposição.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimeRanges {
    r: Vec<(f64, f64)>,
}

impl TimeRanges {
    pub fn new() -> Self {
        Self::default()
    }

    /// Acrescenta `[start, end)`, unindo com faixas a até [`RANGE_TOLERANCE`].
    pub fn add(&mut self, start: f64, end: f64) {
        self.add_with_tolerance(start, end, RANGE_TOLERANCE);
    }

    /// Como [`TimeRanges::add`], com folga escolhida por quem chama.
    pub fn add_with_tolerance(&mut self, start: f64, end: f64, tol: f64) {
        if start.is_nan() || end.is_nan() || end <= start {
            return;
        }
        // Primeira faixa que pode encostar e primeira que já fica depois.
        let i = self.r.partition_point(|&(_, e)| e + tol < start);
        let j = self.r.partition_point(|&(s, _)| s - tol <= end);
        let (mut s, mut e) = (start, end);
        if i < j {
            s = s.min(self.r[i].0);
            e = e.max(self.r[j - 1].1);
        }
        self.r.splice(i..j, [(s, e)]);
    }

    /// Remove `[start, end)`, partindo faixas quando preciso.
    pub fn remove(&mut self, start: f64, end: f64) {
        if start.is_nan() || end.is_nan() || end <= start {
            return;
        }
        let mut out = Vec::with_capacity(self.r.len() + 1);
        for &(s, e) in &self.r {
            if e <= start || s >= end {
                out.push((s, e));
                continue;
            }
            if s < start {
                out.push((s, start));
            }
            if e > end {
                out.push((end, e));
            }
        }
        self.r = out;
    }

    /// Interseção (usada no `buffered` de um `SourceBuffer` com várias faixas).
    pub fn intersect(&self, other: &TimeRanges) -> TimeRanges {
        let (mut i, mut j) = (0, 0);
        let mut r = Vec::new();
        while i < self.r.len() && j < other.r.len() {
            let (a, b) = (self.r[i], other.r[j]);
            let (s, e) = (a.0.max(b.0), a.1.min(b.1));
            if s < e {
                r.push((s, e));
            }
            if a.1 < b.1 {
                i += 1;
            } else {
                j += 1;
            }
        }
        TimeRanges { r }
    }

    /// Une outro conjunto a este.
    pub fn union(&mut self, other: &TimeRanges) {
        for &(s, e) in &other.r {
            self.add(s, e);
        }
    }

    /// `t` está em alguma faixa (`início <= t < fim`)?
    pub fn contains(&self, t: f64) -> bool {
        let i = self.r.partition_point(|&(_, e)| e <= t);
        self.r.get(i).is_some_and(|&(s, _)| s <= t)
    }

    /// Faixa que contém `t`, se houver.
    pub fn range_at(&self, t: f64) -> Option<(f64, f64)> {
        let i = self.r.partition_point(|&(_, e)| e <= t);
        self.r.get(i).copied().filter(|&(s, _)| s <= t)
    }

    pub fn ranges(&self) -> &[(f64, f64)] {
        &self.r
    }

    pub fn len(&self) -> usize {
        self.r.len()
    }

    pub fn is_empty(&self) -> bool {
        self.r.is_empty()
    }

    /// Início da primeira faixa.
    pub fn start(&self) -> Option<f64> {
        self.r.first().map(|r| r.0)
    }

    /// Fim da última faixa.
    pub fn end(&self) -> Option<f64> {
        self.r.last().map(|r| r.1)
    }

    pub fn clear(&mut self) {
        self.r.clear();
    }
}
