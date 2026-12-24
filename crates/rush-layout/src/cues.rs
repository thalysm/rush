//! Legendas (`<track>`) desenhadas sobre o `<video>`.
//!
//! O `rush-webapi` diz quais falas valem agora ([`show`]); aqui elas são
//! quebradas em linhas e postas no lugar que os ajustes do WebVTT pedem,
//! sem uma cobrir a outra nem os controles. Escrita vertical sai deitada.

use std::cell::RefCell;
use std::rc::Rc;

use rush_dom::NodeId;
use rush_gfx::{family, Color, DisplayItem, FontSpec, Rect, TextMeasurer};

use super::Lay;

/// Trecho de uma fala com o mesmo estilo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// `0xRRGGBB` de uma classe de cor.
    pub color: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Start,
    Center,
    End,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub lines: Vec<Vec<Run>>,
    /// `line`: número da linha com `snap`, senão porcentagem da altura.
    pub line: Option<f32>,
    pub snap: bool,
    pub line_side: Side,
    /// `position` em porcentagem da largura.
    pub position: Option<f32>,
    pub position_side: Option<Side>,
    pub size: f32,
    pub align: Side,
}

impl Default for Cue {
    fn default() -> Self {
        Cue {
            lines: Vec::new(),
            line: None,
            snap: true,
            line_side: Side::Start,
            position: None,
            position_side: None,
            size: 100.0,
            align: Side::Center,
        }
    }
}

thread_local! {
    static SHOWN: RefCell<rush_dom::NodeMap<Rc<Vec<Cue>>>> = RefCell::new(Default::default());
}

/// Troca as falas à vista em `node`. Devolve se mudou.
pub fn show(node: NodeId, cues: Vec<Cue>) -> bool {
    SHOWN.with(|m| {
        let mut m = m.borrow_mut();
        if cues.is_empty() {
            return m.remove(&node).is_some();
        }
        let same = m.get(&node).is_some_and(|old| **old == cues);
        if !same {
            m.insert(node, Rc::new(cues));
        }
        !same
    })
}

/// As falas à vista em `node`.
pub fn shown(node: NodeId) -> Rc<Vec<Cue>> {
    SHOWN.with(|m| m.borrow().get(&node).cloned().unwrap_or_default())
}

/// Linha já quebrada: trechos com a posição a partir do começo dela.
struct Line {
    parts: Vec<(f32, Run)>,
    w: f32,
}

fn font(size: f32, r: &Run) -> FontSpec {
    let mut f = FontSpec::new(size);
    f.families[0] = family::SANS_SERIF;
    f.bold = r.bold;
    f.weight = if r.bold { 700 } else { 400 };
    f.italic = r.italic;
    f
}

/// Quebra uma linha da fala em linhas de até `max`: nos espaços e, se uma
/// palavra sozinha não couber, no meio dela.
fn wrap(m: &dyn TextMeasurer, runs: &[Run], size: f32, max: f32, out: &mut Vec<Line>) {
    let mut line = Line {
        parts: Vec::new(),
        w: 0.0,
    };
    let mut put = |r: &Run, piece: &str, w: f32, out: &mut Vec<Line>| {
        if line.w + w > max && line.w > 0.0 {
            let full = Line {
                parts: std::mem::take(&mut line.parts),
                w: line.w,
            };
            out.push(full);
            line.w = 0.0;
        }
        match line.parts.last_mut() {
            Some((_, last)) if same_style(last, r) => last.text.push_str(piece),
            _ => line.parts.push((
                line.w,
                Run {
                    text: piece.into(),
                    ..r.clone()
                },
            )),
        }
        line.w += w;
    };
    for r in runs {
        let f = font(size, r);
        for word in r.text.split_inclusive(' ') {
            let w = m.advance(word, &f);
            if m.advance(word.trim_end(), &f) <= max {
                put(r, word, w, out);
                continue;
            }
            for c in word.chars() {
                let c = c.to_string();
                let w = m.advance(&c, &f);
                put(r, &c, w, out);
            }
        }
    }
    out.push(line);
}

fn same_style(a: &Run, b: &Run) -> bool {
    (a.bold, a.italic, a.underline, a.color) == (b.bold, b.italic, b.underline, b.color)
}

/// Começo e largura da caixa da fala, em porcentagem da largura do vídeo.
fn span(c: &Cue) -> (f32, f32) {
    let at = c.position.unwrap_or(match c.align {
        Side::Start => 0.0,
        Side::Center => 50.0,
        Side::End => 100.0,
    });
    let side = c.position_side.unwrap_or(c.align);
    let max = match side {
        Side::Start => 100.0 - at,
        Side::Center => at.min(100.0 - at) * 2.0,
        Side::End => at,
    };
    let w = c.size.min(max);
    let x = match side {
        Side::Start => at,
        Side::Center => at - w / 2.0,
        Side::End => at - w,
    };
    (x, w)
}

/// Topo de uma caixa de altura `h` em `area`, fora das já postas (`taken`).
fn top(c: &Cue, x: f32, w: f32, h: f32, step: f32, area: Rect, taken: &[Rect]) -> f32 {
    let lowest = (area.bottom() - h).max(area.y);
    if let (Some(l), false) = (c.line, c.snap) {
        let y = area.y + area.h * l / 100.0;
        let y = match c.line_side {
            Side::Start => y,
            Side::Center => y - h / 2.0,
            Side::End => y - h,
        };
        return y.clamp(area.y, lowest);
    }
    let (start, up) = match c.line {
        Some(l) if l >= 0.0 => (area.y + l * step, false),
        Some(l) => (area.bottom() + l * step, true),
        None => (lowest, true),
    };
    let start = start.clamp(area.y, lowest);
    let free = |y: f32| {
        let r = Rect::new(x, y, w, h);
        taken.iter().all(|t| t.intersect(&r).is_empty())
    };
    // Ocupado: anda linha a linha para um lado e, se acabar, para o outro.
    for dir in if up { [-1.0, 1.0] } else { [1.0, -1.0] } {
        let mut y = start;
        while y >= area.y - 0.5 && y <= lowest + 0.5 {
            if free(y) {
                return y;
            }
            y += dir * step / 4.0;
        }
    }
    start
}

impl Lay<'_> {
    /// Desenha as falas de `node` em `content`, acima de `floor` px do fundo
    /// (os controles à vista).
    pub(crate) fn paint_cues(&mut self, node: NodeId, content: Rect, floor: f32) {
        let cues = shown(node);
        if cues.is_empty() || content.w < 40.0 || content.h < 30.0 {
            return;
        }
        let size = (content.h * 0.05).clamp(12.0, 64.0);
        let step = (size * 1.3).round();
        let gap = content.h * 0.02;
        let area = Rect::new(
            content.x + gap,
            content.y + gap,
            content.w - 2.0 * gap,
            (content.h - gap - gap.max(floor)).max(step),
        );
        let pad = (size * 0.3).round();
        let mut taken: Vec<Rect> = Vec::new();
        for c in cues.iter() {
            let (x, w) = span(c);
            let (x, w) = (area.x + area.w * x / 100.0, area.w * w / 100.0);
            let mut lines = Vec::new();
            for l in &c.lines {
                wrap(self.m, l, size, (w - 2.0 * pad).max(size), &mut lines);
            }
            let h = lines.len() as f32 * step;
            let y = top(c, x, w, h, step, area, &taken);
            taken.push(Rect::new(x, y, w, h));
            for (i, l) in lines.iter().enumerate() {
                if l.w <= 0.0 {
                    continue;
                }
                // O espaço do fim da linha não conta para centrar.
                let trail = l.parts.last().map_or(0.0, |(_, r)| {
                    let f = font(size, r);
                    self.m.advance(&r.text, &f) - self.m.advance(r.text.trim_end(), &f)
                });
                let lw = l.w - trail;
                let lx = match c.align {
                    Side::Start => x + pad,
                    Side::Center => x + (w - lw) / 2.0,
                    Side::End => x + w - pad - lw,
                };
                self.paint_cue_line(l, lx, y + i as f32 * step, lw, step, size, pad);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_cue_line(&mut self, l: &Line, x: f32, y: f32, w: f32, step: f32, size: f32, pad: f32) {
        self.push(DisplayItem::Rect {
            rect: Rect::new(x - pad, y, w + 2.0 * pad, step),
            color: Color::rgba(0, 0, 0, 200),
        });
        let baseline = (y + step / 2.0 + size * 0.36).round();
        for (dx, r) in &l.parts {
            let f = font(size, r);
            let color = r.color.map_or(Color::WHITE, Color::hex);
            if r.underline {
                self.push(DisplayItem::Rect {
                    rect: Rect::new(
                        x + dx,
                        baseline + size * 0.1,
                        self.m.advance(r.text.trim_end(), &f),
                        (size / 14.0).max(1.0),
                    ),
                    color,
                });
            }
            self.push(DisplayItem::Text {
                x: x + dx,
                baseline,
                text: r.text.as_str().into(),
                font: f,
                color,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0.0, 0.0, 400.0, 200.0);

    fn one(text: &str) -> Vec<Run> {
        vec![Run {
            text: text.into(),
            ..Run::default()
        }]
    }

    struct Fixed;

    impl TextMeasurer for Fixed {
        fn advance(&self, text: &str, _: &FontSpec) -> f32 {
            10.0 * text.chars().count() as f32
        }

        fn line_metrics(&self, _: &FontSpec) -> rush_gfx::LineMetrics {
            rush_gfx::LineMetrics {
                ascent: 8.0,
                descent: 2.0,
                line_gap: 0.0,
            }
        }
    }

    fn wrapped(text: &str, max: f32) -> Vec<String> {
        let mut out = Vec::new();
        wrap(&Fixed, &one(text), 10.0, max, &mut out);
        out.iter()
            .map(|l| l.parts.iter().map(|p| &*p.1.text).collect())
            .collect()
    }

    #[test]
    fn breaks_at_spaces_and_inside_huge_words() {
        assert_eq!(wrapped("um dois tres", 80.0), ["um dois ", "tres"]);
        assert_eq!(wrapped("abcdefghij", 40.0), ["abcd", "efgh", "ij"]);
        assert_eq!(wrapped("", 40.0), [""]);
    }

    #[test]
    fn settings_place_the_box() {
        let c = Cue::default();
        assert_eq!(span(&c), (0.0, 100.0));
        let c = Cue {
            position: Some(20.0),
            align: Side::Start,
            size: 50.0,
            ..Cue::default()
        };
        assert_eq!(span(&c), (20.0, 50.0));
        let c = Cue {
            position: Some(80.0),
            ..Cue::default()
        };
        assert_eq!(span(&c), (60.0, 40.0));
    }

    #[test]
    fn boxes_stack_without_covering_each_other() {
        let c = Cue::default();
        let mut taken = Vec::new();
        for want in [160.0, 120.0, 80.0] {
            let y = top(&c, 0.0, 400.0, 40.0, 20.0, AREA, &taken);
            assert_eq!(y, want);
            taken.push(Rect::new(0.0, y, 400.0, 40.0));
        }
        let first = Cue {
            line: Some(0.0),
            ..Cue::default()
        };
        assert_eq!(top(&first, 0.0, 400.0, 20.0, 20.0, AREA, &taken), 0.0);
        let last = Cue {
            line: Some(-1.0),
            ..Cue::default()
        };
        assert_eq!(top(&last, 0.0, 400.0, 20.0, 20.0, AREA, &[]), 180.0);
        let half = Cue {
            line: Some(50.0),
            snap: false,
            line_side: Side::Center,
            ..Cue::default()
        };
        assert_eq!(top(&half, 0.0, 400.0, 40.0, 20.0, AREA, &taken), 80.0);
    }
}
