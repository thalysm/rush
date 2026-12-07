//! Seleção de texto sobre itens `DisplayItem::Text` da lista de pintura.

use rush_gfx::{DisplayItem, FontSpec, Rect, TextMeasurer};

/// Um trecho contínuo de texto pintado na lista de exibição (em coordenadas do documento).
#[derive(Clone, Debug)]
pub struct TextRun {
    pub x: f32,
    pub baseline: f32,
    pub top: f32,
    pub height: f32,
    pub width: f32,
    pub text: Box<str>,
    pub font: FontSpec,
}

impl TextRun {
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }
}

/// Posição de cursor/seleção dentro da sequência de [`TextRun`]s do documento.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub run_idx: usize,
    pub byte_idx: usize,
}

/// Extrai todos os trechos de texto não vazios de uma lista de exibição.
pub fn collect_text_runs(items: &[DisplayItem], m: &dyn TextMeasurer) -> Vec<TextRun> {
    let mut runs = Vec::new();
    for item in items {
        let DisplayItem::Text {
            x,
            baseline,
            text,
            font,
            ..
        } = item
        else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let lm = m.line_metrics(font);
        let height = (lm.ascent + lm.descent).max(font.size);
        let top = *baseline - lm.ascent;
        let width = m.advance(text, font);
        runs.push(TextRun {
            x: *x,
            baseline: *baseline,
            top,
            height,
            width,
            text: text.clone(),
            font: *font,
        });
    }
    runs
}

/// Encontra a fronteira de caractere em `run` mais próxima de `x`.
fn closest_char_boundary(run: &TextRun, x: f32, m: &dyn TextMeasurer) -> usize {
    if x <= run.x {
        return 0;
    }
    if x >= run.right() {
        return run.text.len();
    }
    let mut best_b = 0;
    let mut best_dist = (x - run.x).abs();
    for (b, ch) in run.text.char_indices() {
        let next = b + ch.len_utf8();
        let cx = run.x + m.advance(&run.text[..next], &run.font);
        let d = (x - cx).abs();
        if d < best_dist {
            best_dist = d;
            best_b = next;
        }
    }
    best_b
}

/// Mapeia uma coordenada do documento `(x, y)` para a posição de texto mais próxima
/// (útil durante o arraste com o mouse, inclusive fora das margens).
pub fn hit_test_text(runs: &[TextRun], x: f32, y: f32, m: &dyn TextMeasurer) -> Option<TextPos> {
    if runs.is_empty() {
        return None;
    }
    let dist_y = |r: &TextRun| -> f32 {
        if y < r.top {
            r.top - y
        } else if y > r.bottom() {
            y - r.bottom()
        } else {
            0.0
        }
    };
    let dist_x = |r: &TextRun| -> f32 {
        if x < r.x {
            r.x - x
        } else if x > r.right() {
            x - r.right()
        } else {
            0.0
        }
    };

    let min_dy = runs.iter().map(dist_y).fold(f32::INFINITY, f32::min);
    let mut best_idx = 0;
    let mut best_dx = f32::INFINITY;
    let mut best_dy = f32::INFINITY;
    for (i, r) in runs.iter().enumerate() {
        let dy = dist_y(r);
        if dy <= min_dy + 2.0 {
            let dx = dist_x(r);
            if dx < best_dx - 0.5 || ((dx - best_dx).abs() <= 0.5 && dy < best_dy) {
                best_dx = dx;
                best_dy = dy;
                best_idx = i;
            }
        }
    }
    let byte_idx = closest_char_boundary(&runs[best_idx], x, m);
    Some(TextPos {
        run_idx: best_idx,
        byte_idx,
    })
}

/// Mapeia `(x, y)` apenas se o ponto estiver diretamente sobre um trecho de texto.
pub fn hit_test_text_strict(
    runs: &[TextRun],
    x: f32,
    y: f32,
    m: &dyn TextMeasurer,
) -> Option<TextPos> {
    for (i, r) in runs.iter().enumerate() {
        if y >= r.top - 2.0 && y <= r.bottom() + 2.0 && x >= r.x - 2.0 && x <= r.right() + 2.0 {
            let byte_idx = closest_char_boundary(r, x, m);
            return Some(TextPos {
                run_idx: i,
                byte_idx,
            });
        }
    }
    None
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Retorna o intervalo `(início, fim)` da palavra sob `(x, y)` para seleção por duplo clique.
pub fn word_range_at(
    runs: &[TextRun],
    x: f32,
    y: f32,
    m: &dyn TextMeasurer,
) -> Option<(TextPos, TextPos)> {
    let pos = hit_test_text_strict(runs, x, y, m)?;
    let run = &runs[pos.run_idx];
    if run.text.is_empty() {
        return None;
    }

    // Descobre o caractere sob o cursor: se byte_idx está no fim ou entre um
    // caractere não-palavra e uma palavra, tenta o caractere à esquerda/direita.
    let target_b = if pos.byte_idx < run.text.len() {
        let ch = run.text[pos.byte_idx..].chars().next()?;
        if !is_word_char(ch) && pos.byte_idx > 0 {
            let prev = run.text[..pos.byte_idx].chars().next_back()?;
            if is_word_char(prev) {
                pos.byte_idx - prev.len_utf8()
            } else {
                pos.byte_idx
            }
        } else {
            pos.byte_idx
        }
    } else {
        let prev = run.text.chars().next_back()?;
        run.text.len() - prev.len_utf8()
    };

    let ch = run.text[target_b..].chars().next()?;
    if is_word_char(ch) {
        let mut start = target_b;
        while start > 0 {
            let Some(prev) = run.text[..start].chars().next_back() else {
                break;
            };
            if !is_word_char(prev) {
                break;
            }
            start -= prev.len_utf8();
        }
        let mut end = target_b + ch.len_utf8();
        while end < run.text.len() {
            let Some(next) = run.text[end..].chars().next() else {
                break;
            };
            if !is_word_char(next) {
                break;
            }
            end += next.len_utf8();
        }
        Some((
            TextPos {
                run_idx: pos.run_idx,
                byte_idx: start,
            },
            TextPos {
                run_idx: pos.run_idx,
                byte_idx: end,
            },
        ))
    } else if !ch.is_whitespace() {
        Some((
            TextPos {
                run_idx: pos.run_idx,
                byte_idx: target_b,
            },
            TextPos {
                run_idx: pos.run_idx,
                byte_idx: target_b + ch.len_utf8(),
            },
        ))
    } else {
        None
    }
}

/// Intervalo que cobre todo o texto da página (`Ctrl+A`).
pub fn select_all_range(runs: &[TextRun]) -> Option<(TextPos, TextPos)> {
    let last = runs.last()?;
    Some((
        TextPos {
            run_idx: 0,
            byte_idx: 0,
        },
        TextPos {
            run_idx: runs.len() - 1,
            byte_idx: last.text.len(),
        },
    ))
}

/// Extrai o texto selecionado entre `a` e `b` (em qualquer ordem).
pub fn extract_selected_text(runs: &[TextRun], a: TextPos, b: TextPos) -> String {
    if runs.is_empty() || a == b {
        return String::new();
    }
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let last_idx = end.run_idx.min(runs.len() - 1);
    if start.run_idx > last_idx {
        return String::new();
    }

    let mut out = String::new();
    for i in start.run_idx..=last_idx {
        let run = &runs[i];
        let from = if i == start.run_idx {
            start.byte_idx.min(run.text.len())
        } else {
            0
        };
        let to = if i == end.run_idx {
            end.byte_idx.min(run.text.len())
        } else {
            run.text.len()
        };
        if from > to {
            continue;
        }
        let slice = &run.text[from..to];
        if i > start.run_idx && !out.is_empty() && !slice.is_empty() {
            let prev = &runs[i - 1];
            if (run.baseline - prev.baseline).abs() > 2.0 {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            } else {
                let prev_ends_ws = out.chars().next_back().is_some_and(char::is_whitespace);
                let cur_starts_ws = slice.chars().next().is_some_and(char::is_whitespace);
                if !prev_ends_ws && !cur_starts_ws && (run.x - prev.right()) > 1.5 {
                    out.push(' ');
                }
            }
        }
        out.push_str(slice);
    }
    out
}

/// Calcula os retângulos de destaque (em coordenadas do documento) para a seleção `a..b`.
pub fn selection_rects(
    runs: &[TextRun],
    a: TextPos,
    b: TextPos,
    m: &dyn TextMeasurer,
) -> Vec<Rect> {
    if runs.is_empty() || a == b {
        return Vec::new();
    }
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let last_idx = end.run_idx.min(runs.len() - 1);
    if start.run_idx > last_idx {
        return Vec::new();
    }

    let mut rects = Vec::new();
    for (i, run) in runs
        .iter()
        .enumerate()
        .take(last_idx + 1)
        .skip(start.run_idx)
    {
        let from = if i == start.run_idx {
            start.byte_idx.min(run.text.len())
        } else {
            0
        };
        let to = if i == end.run_idx {
            end.byte_idx.min(run.text.len())
        } else {
            run.text.len()
        };
        if from < to {
            let prefix_w = m.advance(&run.text[..from], &run.font);
            let sel_w = m.advance(&run.text[from..to], &run.font);
            if sel_w > 0.0 {
                rects.push(Rect::new(run.x + prefix_w, run.top, sel_w, run.height));
            }
        }
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::{Color, LineMetrics};

    struct Fixed;

    impl TextMeasurer for Fixed {
        fn advance(&self, text: &str, font: &FontSpec) -> f32 {
            text.chars().count() as f32 * (font.size * 0.5)
        }

        fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
            LineMetrics {
                ascent: font.size * 0.8,
                descent: font.size * 0.2,
                line_gap: 0.0,
            }
        }
    }

    fn text_item(x: f32, baseline: f32, text: &str) -> DisplayItem {
        DisplayItem::Text {
            x,
            baseline,
            text: text.into(),
            font: FontSpec::new(16.0), // 8px per char, height 16px, top = baseline - 12.8
            color: Color::rgb(0, 0, 0),
        }
    }

    #[test]
    fn single_run_partial_selection_and_rects() {
        let items = vec![text_item(10.0, 20.0, "Hello world")];
        let runs = collect_text_runs(&items, &Fixed);
        assert_eq!(runs.len(), 1);

        // "Hello" is 5 chars = 40px (10..50). Space at 50..58. "world" at 58..98.
        // Click at x=26 (2 chars = "He", byte 2) and drag to x=74 (8 chars = "Hello wo", byte 8)
        let a = hit_test_text(&runs, 26.0, 15.0, &Fixed).unwrap();
        let b = hit_test_text(&runs, 74.0, 15.0, &Fixed).unwrap();
        assert_eq!(
            a,
            TextPos {
                run_idx: 0,
                byte_idx: 2
            }
        );
        assert_eq!(
            b,
            TextPos {
                run_idx: 0,
                byte_idx: 8
            }
        );

        assert_eq!(extract_selected_text(&runs, a, b), "llo wo");
        // Reverse order produces identical text and rects
        assert_eq!(extract_selected_text(&runs, b, a), "llo wo");

        let rects = selection_rects(&runs, a, b, &Fixed);
        assert_eq!(rects.len(), 1);
        assert!((rects[0].x - 26.0).abs() < 0.01);
        assert!((rects[0].w - 48.0).abs() < 0.01);
        assert!((rects[0].h - 16.0).abs() < 0.01);
    }

    #[test]
    fn multi_run_and_multiline_selection() {
        let items = vec![
            text_item(10.0, 20.0, "First"),
            text_item(58.0, 20.0, "line"), // gap of 8px between 10+40=50 and 58
            text_item(10.0, 40.0, "Second line"),
        ];
        let runs = collect_text_runs(&items, &Fixed);
        assert_eq!(runs.len(), 3);

        // From "st" in "First" (byte 3) to "Sec" in "Second line" (byte 3)
        let a = TextPos {
            run_idx: 0,
            byte_idx: 3,
        };
        let b = TextPos {
            run_idx: 2,
            byte_idx: 3,
        };
        assert_eq!(extract_selected_text(&runs, a, b), "st line\nSec");

        let rects = selection_rects(&runs, a, b, &Fixed);
        assert_eq!(rects.len(), 3);
        assert!((rects[0].x - 34.0).abs() < 0.01);
        assert!((rects[0].w - 16.0).abs() < 0.01);
        assert!((rects[1].x - 58.0).abs() < 0.01);
        assert!((rects[1].w - 32.0).abs() < 0.01);
        assert!((rects[2].x - 10.0).abs() < 0.01);
        assert!((rects[2].w - 24.0).abs() < 0.01);
    }

    #[test]
    fn double_click_selects_word() {
        let items = vec![text_item(10.0, 20.0, "alpha beta_2 gamma")];
        let runs = collect_text_runs(&items, &Fixed);

        // "beta_2" starts at char 6 (10 + 48 = 58) and ends at char 12 (10 + 96 = 106)
        let (a, b) = word_range_at(&runs, 70.0, 15.0, &Fixed).unwrap();
        assert_eq!(extract_selected_text(&runs, a, b), "beta_2");

        // Double-click on empty space returns None
        assert!(word_range_at(&runs, 300.0, 300.0, &Fixed).is_none());
    }
}
