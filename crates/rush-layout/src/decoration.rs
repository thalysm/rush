//! `text-decoration`: os traços de quem decora passam por todo o texto de
//! dentro dele, com a cor, o estilo e a espessura dele (css-text-decor-3).

use super::*;
use rush_style::DecoLine;
use rush_style::{DECORATED, DECO_LINES};

/// Pixels da onda por px CSS.
const WAVE_SCALE: f32 = 2.0;

impl<'a> Lay<'a> {
    /// Quem traça linhas no texto de `node` (com estilo `s`), de fora para
    /// dentro.
    pub(crate) fn decorators(&self, node: NodeId, s: &'a ComputedStyle) -> Vec<&'a ComputedStyle> {
        let mut out = Vec::new();
        let (mut n, mut s) = (node, s);
        loop {
            if s.decoration & DECO_LINES != 0 {
                out.push(s);
            }
            // Flutuantes, absolutos e caixas atômicas não herdam o traço.
            let stops = s.is_out_of_flow()
                || s.float != Float::None
                || matches!(
                    s.display,
                    Display::InlineBlock | Display::InlineFlex | Display::InlineGrid
                );
            if s.decoration & DECORATED == 0 || stops {
                break;
            }
            let up = self.doc.parent(n).and_then(|p| Some((p, self.style(p)?)));
            let Some(up) = up else { break };
            (n, s) = up;
        }
        out.reverse();
        out
    }

    /// As linhas `which` de `d` num pedaço de texto de largura `w`.
    pub(crate) fn decorate(
        &mut self,
        d: &'a ComputedStyle,
        which: u8,
        x: f32,
        baseline: f32,
        w: f32,
    ) {
        let lines = d.decoration & which;
        if lines == 0 || w <= 0.0 {
            return;
        }
        let deco = &d.ext().deco;
        let size = d.font_size;
        let thick = match deco.thickness.and_then(|l| l.resolve(size)) {
            Some(t) => t.max(1.0),
            None => (size / 14.0).max(1.0),
        };
        let fill = deco.color.or(d.inh().text_fill_color);
        let color = fill.unwrap_or(d.color);
        let tag = tag_of(d, TagProp::Color).filter(|_| fill.is_none());
        let wavy = deco.line == DecoLine::Wavy;
        let double = deco.line == DecoLine::Double;
        for bit in [UNDERLINE, OVERLINE, LINE_THROUGH] {
            let y = match lines & bit {
                0 => continue,
                UNDERLINE => match d.inh().underline_offset.and_then(|l| l.resolve(size)) {
                    Some(o) => baseline + o,
                    None => baseline + (size * 0.12).max(1.0),
                },
                OVERLINE => {
                    let up = control::line_metrics(self.m, &d.font())[0] + thick;
                    // O segundo traço do duplo e a onda crescem para fora.
                    baseline - up - if double { 2.0 * thick } else { 0.0 }
                }
                // No meio das letras, qualquer que seja a espessura.
                _ => baseline - size * 0.3 - (thick - (size / 14.0).max(1.0)) / 2.0,
            };
            if wavy {
                self.wave(x, y, w, thick, color);
                continue;
            }
            let rect = Rect::new(x, y, w, thick);
            let line = match deco.line {
                DecoLine::Dotted => Line::Dotted,
                DecoLine::Dashed => Line::Dashed,
                _ => Line::Solid,
            };
            if line == Line::Solid {
                self.push_tagged(DisplayItem::Rect { rect, color }, tag);
                if double {
                    let rect = rect.translate(0.0, 2.0 * thick);
                    self.push_tagged(DisplayItem::Rect { rect, color }, tag);
                }
                continue;
            }
            let item = DisplayItem::Border {
                rect,
                widths: [thick, 0.0, 0.0, 0.0],
                colors: [color; 4],
                radii: Radii::ZERO,
                lines: [line, Line::Solid, Line::Solid, Line::Solid],
            };
            self.push_tagged(item, tag);
        }
    }

    /// `wavy`: a onda desenhada numa imagem do tamanho do trecho.
    fn wave(&mut self, x: f32, y: f32, w: f32, thick: f32, color: Color) {
        // Comprimento e altura da onda como no Chrome.
        let period = 1.0 + 4.0 * (2.0 * thick + 0.5).round() / 2.0;
        let high = 0.29 * (0.5 + (3.0 * thick + 0.5).round());
        let w = w.min(4096.0);
        let h = 2.0 * high + thick + 1.0;
        let size = [w, h].map(|v| (v * WAVE_SCALE).ceil().max(1.0) as u32);
        let mut px = Vec::with_capacity((size[0] * size[1]) as usize);
        let k = std::f32::consts::TAU / period;
        for j in 0..size[1] {
            let v = (j as f32 + 0.5) / WAVE_SCALE - h / 2.0;
            for i in 0..size[0] {
                // A fase vem da página: pedaços vizinhos se emendam.
                let a = (x + (i as f32 + 0.5) / WAVE_SCALE) * k;
                let slope = high * k * a.cos();
                let far = (v - high * a.sin()).abs() / (1.0 + slope * slope).sqrt();
                let cover = ((thick / 2.0 - far) * WAVE_SCALE + 0.5).clamp(0.0, 1.0);
                let alpha = color.a as f32 * cover;
                let ch = |c: u8| (c as f32 * alpha / 255.0).round() as u32;
                px.push(
                    (alpha.round() as u32) << 24
                        | ch(color.r) << 16
                        | ch(color.g) << 8
                        | ch(color.b),
                );
            }
        }
        let rect = Rect::new(
            x,
            y,
            size[0] as f32 / WAVE_SCALE,
            size[1] as f32 / WAVE_SCALE,
        );
        self.push(DisplayItem::Image {
            rect,
            clip: Rect::new(x, y, w, h),
            radii: Radii::ZERO,
            image: Arc::new(rush_gfx::Image {
                width: size[0],
                height: size[1],
                px,
            }),
            alpha: 1.0,
        });
    }
}
