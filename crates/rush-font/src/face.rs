//! Descritores de face (`@font-face`) e as regras de seleção do CSS Fonts 4
//! (§5.2): estilo primeiro, depois o peso mais próximo, e `unicode-range`
//! decidindo, caractere a caractere, qual arquivo de uma família serve.

/// Faixas de pontos de código (inclusivas), ordenadas. Vazia = todas.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct UnicodeRanges(Vec<(u32, u32)>);

impl UnicodeRanges {
    pub fn all() -> Self {
        Self(Vec::new())
    }

    pub fn new(mut ranges: Vec<(u32, u32)>) -> Self {
        ranges.retain(|r| r.0 <= r.1);
        ranges.sort_unstable();
        // Junta faixas sobrepostas ou vizinhas.
        let mut out: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
        for r in ranges {
            match out.last_mut() {
                Some(l) if r.0 <= l.1.saturating_add(1) => l.1 = l.1.max(r.1),
                _ => out.push(r),
            }
        }
        Self(out)
    }

    pub fn is_all(&self) -> bool {
        self.0.is_empty()
    }

    pub fn ranges(&self) -> &[(u32, u32)] {
        &self.0
    }

    pub fn contains(&self, c: u32) -> bool {
        if self.0.is_empty() {
            return true;
        }
        match self.0.binary_search_by(|r| r.0.cmp(&c)) {
            Ok(_) => true,
            Err(0) => false,
            Err(i) => c <= self.0[i - 1].1,
        }
    }

    /// Algum caractere de `chars` cai nas faixas?
    pub fn any(&self, chars: impl IntoIterator<Item = char>) -> bool {
        chars.into_iter().any(|c| self.contains(c as u32))
    }
}

/// Descritores de uma face registrada.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceDescriptor {
    /// Id da família (`rush_gfx::family::id`).
    pub family: u32,
    /// Faixa de pesos (fontes variáveis cobrem uma faixa; estáticas, um só).
    pub weight: (u16, u16),
    /// Faixa de larguras (`font-stretch`), em décimos de porcento.
    pub stretch: (u16, u16),
    /// `italic` ou `oblique`.
    pub italic: bool,
    pub ranges: UnicodeRanges,
    /// `size-adjust` (1.0 = sem ajuste).
    pub size_adjust: f32,
    /// `ascent-override` / `descent-override` / `line-gap-override`, em
    /// frações do em.
    pub ascent_override: Option<f32>,
    pub descent_override: Option<f32>,
    pub line_gap_override: Option<f32>,
}

impl FaceDescriptor {
    pub fn new(family: u32) -> Self {
        Self {
            family,
            weight: (400, 400),
            stretch: (1000, 1000),
            italic: false,
            ranges: UnicodeRanges::all(),
            size_adjust: 1.0,
            ascent_override: None,
            descent_override: None,
            line_gap_override: None,
        }
    }

    /// Chave de ordenação: menor é melhor (largura, estilo, depois peso).
    pub fn rank(&self, weight: u16, stretch: u16, italic: bool) -> ((u8, u16), u8, u8, u16) {
        let (tier, dist) = weight_rank(weight, self.weight.0, self.weight.1);
        let wide = stretch_rank(stretch, self.stretch.0, self.stretch.1);
        (wide, (self.italic != italic) as u8, tier, dist)
    }
}

/// Como [`weight_rank`], para a largura: até 100% as mais estreitas vêm
/// primeiro; acima, as mais largas.
fn stretch_rank(want: u16, lo: u16, hi: u16) -> (u8, u16) {
    if lo <= want && want <= hi {
        return (0, 0);
    }
    let narrow = hi < want;
    let dist = if narrow { want - hi } else { lo - want };
    (1 + (narrow != (want <= 1000)) as u8, dist)
}

/// Posição de uma face de pesos `lo..=hi` na ordem de preferência do CSS
/// para o peso pedido `want`: `(faixa, distância)`, menor é melhor.
///
/// - Peso dentro da faixa: casa.
/// - Pedido entre 400 e 500: pesos acima até 500, depois abaixo (do mais
///   próximo para o mais leve), depois acima de 500.
/// - Pedido abaixo de 400: mais leves primeiro, depois mais pesados.
/// - Pedido acima de 500: mais pesados primeiro, depois mais leves.
pub fn weight_rank(want: u16, lo: u16, hi: u16) -> (u8, u16) {
    if lo <= want && want <= hi {
        return (0, 0);
    }
    if (400..=500).contains(&want) {
        if lo > want && lo <= 500 {
            (1, lo - want)
        } else if hi < want {
            (2, want - hi)
        } else {
            (3, lo - want)
        }
    } else if want < 400 {
        if hi < want {
            (1, want - hi)
        } else {
            (2, lo - want)
        }
    } else if lo > want {
        (1, lo - want)
    } else {
        (2, want - hi)
    }
}

/// Peso efetivo ao usar uma face de faixa `lo..=hi` para o peso pedido.
pub fn used_weight(want: u16, lo: u16, hi: u16) -> u16 {
    want.clamp(lo, hi.max(lo))
}

/// Índices das faces escolhidas para `(weight, italic)` dentre `faces`: o
/// grupo com o melhor descritor (todas as faixas `unicode-range` dele).
pub fn select<'a>(
    faces: impl IntoIterator<Item = (usize, &'a FaceDescriptor)> + Clone,
    weight: u16,
    stretch: u16,
    italic: bool,
) -> Vec<usize> {
    let best = faces
        .clone()
        .into_iter()
        .map(|(_, f)| f.rank(weight, stretch, italic))
        .min();
    let Some(best) = best else {
        return Vec::new();
    };
    faces
        .into_iter()
        .filter(|(_, f)| f.rank(weight, stretch, italic) == best)
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(weights: &[u16], want: u16) -> u16 {
        *weights
            .iter()
            .min_by_key(|&&w| weight_rank(want, w, w))
            .unwrap()
    }

    #[test]
    fn css_weight_matching() {
        let all = [100, 300, 400, 500, 600, 700, 900];
        assert_eq!(pick(&all, 400), 400);
        // 400 ausente: prefere 500, depois mais leves.
        assert_eq!(pick(&[300, 500, 700], 400), 500);
        assert_eq!(pick(&[300, 700], 400), 300);
        assert_eq!(pick(&[700, 900], 400), 700);
        // 500 ausente: 400 antes de 600.
        assert_eq!(pick(&[400, 600], 500), 400);
        assert_eq!(pick(&[300, 600], 500), 300);
        // 600+: mais pesados primeiro.
        assert_eq!(pick(&[400, 700], 600), 700);
        assert_eq!(pick(&[400, 500], 600), 500);
        assert_eq!(pick(&[300, 400, 900], 800), 900);
        // Abaixo de 400: mais leves primeiro.
        assert_eq!(pick(&[100, 400], 300), 100);
        assert_eq!(pick(&[400, 500], 200), 400);
        assert_eq!(pick(&[500, 400], 350), 400);
    }

    #[test]
    fn variable_ranges() {
        assert_eq!(weight_rank(650, 100, 900), (0, 0));
        assert_eq!(used_weight(650, 100, 900), 650);
        assert_eq!(used_weight(900, 500, 800), 800);
        // Faixa 500..800 para 400: está acima, até 500 → preferida.
        assert!(weight_rank(400, 500, 800) < weight_rank(400, 200, 300));
    }

    #[test]
    fn style_beats_weight() {
        let mut normal = FaceDescriptor::new(20);
        normal.weight = (700, 700);
        let mut italic = FaceDescriptor::new(20);
        italic.italic = true;
        let faces = [normal, italic];
        assert_eq!(select(faces.iter().enumerate(), 700, 1000, true), vec![1]);
        assert_eq!(select(faces.iter().enumerate(), 400, 1000, false), vec![0]);
    }

    #[test]
    fn unicode_ranges() {
        let r = UnicodeRanges::new(vec![(0x100, 0x17f), (0, 0xff), (0x2000, 0x206f)]);
        assert_eq!(r.ranges(), &[(0, 0x17f), (0x2000, 0x206f)]);
        assert!(r.contains('a' as u32));
        assert!(r.contains(0x2014));
        assert!(!r.contains(0x400));
        assert!(r.any("Привет, mundo".chars()));
        assert!(!r.any("Привет".chars()));
        assert!(UnicodeRanges::all().contains(0x1f600));
    }
}
