//! O sublinhado ondulado das palavras que o corretor não conhece.

use rush_gfx::{Color, DisplayItem, TextMeasurer};
use rush_style::fields::Misspelled;

use crate::selection::{width_to, TextPiece};

/// Lê-se sobre fundo claro e sobre escuro.
const COLOR: Color = Color::rgb(0xe5, 0x39, 0x35);
/// Altura da onda e o respiro abaixo da linha de base.
const HIGH: f32 = 4.0;
const GAP: f32 = 1.5;

/// A onda sob um trecho que começa em `x`, sem passar de `bottom`.
pub(crate) fn under(x: f32, baseline: f32, w: f32, bottom: f32) -> DisplayItem {
    let y = (baseline + GAP).min(bottom - HIGH);
    crate::decoration::wave(x, y, w, 1.0, COLOR)
}

/// As ondas de um texto pintado.
pub(crate) fn waves(
    d: &DisplayItem,
    src: &[TextPiece],
    bad: &Misspelled,
    m: &dyn TextMeasurer,
) -> Vec<DisplayItem> {
    let DisplayItem::Text {
        x,
        baseline,
        text,
        font,
        ..
    } = d
    else {
        return Vec::new();
    };
    let mut spans: Vec<(f32, f32)> = Vec::new();
    for p in src {
        for &(a, b) in bad.get(&p.node).into_iter().flatten() {
            let (a, b) = (a.max(p.raw), b.min(p.raw_end()));
            if a >= b {
                continue;
            }
            let x0 = width_to(m, text, font, p.shown(a) as usize);
            let x1 = width_to(m, text, font, p.shown(b) as usize);
            match spans.last_mut() {
                Some(l) if (l.1 - x0).abs() < 0.01 => l.1 = x1,
                _ => spans.push((x0, x1)),
            }
        }
    }
    let wave = |(a, b): (f32, f32)| under(x + a, *baseline, b - a, f32::INFINITY);
    spans.into_iter().map(wave).collect()
}
