//! Bordas e contornos que não são uma linha cheia: tracejados, pontos,
//! linhas duplas e relevo (ver [`rush_gfx::line`]).

use std::f32::consts::FRAC_PI_2;

use rush_gfx::line::{self, Line};
use rush_gfx::{Color, Radii, Rect};

use crate::{border_side, fx, Canvas};

impl Canvas<'_> {
    /// Borda com um estilo por lado (topo, direita, base, esquerda), em px
    /// do dispositivo e com as larguras já arredondadas.
    pub fn draw_lines(
        &mut self,
        r: Rect,
        radii: &Radii,
        widths: [f32; 4],
        colors: [Color; 4],
        lines: [Line; 4],
    ) {
        let (a, b) = line::rings(r, radii, widths, colors, lines);
        for k in std::iter::once(a).chain(b) {
            if k.radii.is_zero() {
                self.draw_border(k.rect, k.widths, k.colors);
            } else {
                self.stroke_rrect(k.rect, &k.radii, k.widths, k.colors);
            }
        }
        if !lines.iter().any(|l| l.broken()) {
            return;
        }
        if !radii.is_zero() {
            return self.dash_around(r, radii, widths, colors, lines);
        }
        for i in 0..4 {
            if lines[i].broken() && widths[i] > 0.0 && colors[i].a > 0 {
                self.dash_side(r, i, widths[i], colors[i], lines[i]);
            }
        }
    }

    /// Um lado reto, de ponta a ponta da caixa.
    fn dash_side(&mut self, r: Rect, side: usize, w: f32, c: Color, line: Line) {
        let flat = side % 2 == 0;
        let (x, y) = (r.x.round(), r.y.round());
        let (len, from) = if flat {
            (r.right().round() - x, x)
        } else {
            (r.bottom().round() - y, y)
        };
        let cross = match side {
            0 => y,
            1 => r.right().round() - w,
            2 => r.bottom().round() - w,
            _ => x,
        };
        let (on, step) = line::dash(len, w, line, false);
        if step <= 0.0 || len <= 0.0 {
            return;
        }
        // Só os traços à vista: a borda pode ter a altura da página.
        let view = self.clip();
        let (v0, v1) = if flat {
            (view.x0, view.x1)
        } else {
            (view.y0, view.y1)
        };
        let first = ((v0 as f32 - from - on) / step).floor().max(0.0) as u32;
        let last = ((len - 0.5).min(v1 as f32 - from) / step).ceil().max(0.0) as u32;
        for k in first..last {
            let at = from + k as f32 * step;
            if line == Line::Dotted && w > 3.0 {
                let (a, b) = (at + w / 2.0, cross + w / 2.0);
                let (cx, cy) = if flat { (a, b) } else { (b, a) };
                self.fill_circle(cx, cy, w / 2.0, c);
                continue;
            }
            let (a, b) = (at.round(), (at + on).min(from + len).round());
            let dash = if flat {
                Rect::new(a, cross, b - a, w)
            } else {
                Rect::new(cross, a, w, b - a)
            };
            self.fill_rect(dash, c);
        }
    }

    /// Traços ao longo da borda arredondada, a partir do fim da curva do
    /// canto de cima à esquerda.
    fn dash_around(
        &mut self,
        r: Rect,
        radii: &Radii,
        widths: [f32; 4],
        colors: [Color; 4],
        lines: [Line; 4],
    ) {
        let radii = radii.fit(r.w, r.h);
        let b = self.bounds(r);
        if b.is_empty() {
            return;
        }
        let [t, rt, bt, l] = widths;
        let inner = Rect::new(
            r.x + l,
            r.y + t,
            (r.w - l - rt).max(0.0),
            (r.h - t - bt).max(0.0),
        );
        let ir = radii.shrink(widths);
        let mid = Track::new(&r, &radii, widths);
        let steps: [(f32, f32); 4] = std::array::from_fn(|i| {
            if lines[i].broken() && widths[i] > 0.0 {
                line::dash(mid.len, widths[i], lines[i], true)
            } else {
                (0.0, 0.0)
            }
        });
        let skip = crate::interior_skip(&inner, &ir);
        for y in b.y0..b.y1 {
            let py = y as f32 + 0.5;
            let hole = skip(py);
            for x in b.x0..b.x1 {
                if hole.is_some_and(|(h0, h1)| x >= h0 && x < h1) {
                    continue;
                }
                let px = x as f32 + 0.5;
                let i = border_side(px, py, &r, widths);
                let (on, step) = steps[i];
                if step <= 0.0 || colors[i].a == 0 {
                    continue;
                }
                let inside = if inner.w > 0.0 && inner.h > 0.0 {
                    fx::rrect_cov_radii(px, py, &inner, &ir)
                } else {
                    0.0
                };
                let ring = (fx::corners_cov(px, py, &r, &radii) - inside).clamp(0.0, 1.0);
                if ring <= 0.0 {
                    continue;
                }
                let (s, off) = mid.at(px, py, i);
                let u = s.rem_euclid(step);
                let mask = if lines[i] == Line::Dotted && widths[i] > 3.0 {
                    let d = u.min(step - u).hypot(off);
                    (widths[i] / 2.0 - d + 0.5).clamp(0.0, 1.0)
                } else {
                    let part = |u: f32| (u + 0.5).min(on - u + 0.5).clamp(0.0, 1.0);
                    part(u).max(part(u - step))
                };
                let a = (ring * mask * colors[i].a as f32) as u32;
                if a > 0 {
                    self.put(y as usize * self.w as usize + x as usize, colors[i], a);
                }
            }
        }
    }
}

/// O meio da borda: comprimento, cantos e onde cada trecho começa.
struct Track {
    rect: Rect,
    radii: Radii,
    len: f32,
    /// Topo, direita, base, esquerda: começo do trecho reto e da curva que
    /// vem depois dele.
    from: [(f32, f32); 4],
    arc: [f32; 4],
}

impl Track {
    fn new(r: &Rect, radii: &Radii, widths: [f32; 4]) -> Track {
        let half = widths.map(|w| w / 2.0);
        let [t, rt, b, l] = half;
        let m = Rect::new(
            r.x + l,
            r.y + t,
            (r.w - l - rt).max(0.0),
            (r.h - t - b).max(0.0),
        );
        let k = radii.shrink(half);
        let line = [
            m.w - k.x[0] - k.x[1],
            m.h - k.y[1] - k.y[2],
            m.w - k.x[2] - k.x[3],
            m.h - k.y[3] - k.y[0],
        ];
        // A curva depois de cada lado: a do canto seguinte.
        let arc = [1, 2, 3, 0]
            .map(|c: usize| FRAC_PI_2 * ((k.x[c].powi(2) + k.y[c].powi(2)) / 2.0).sqrt());
        let mut len = 0.0;
        let from = std::array::from_fn(|i| {
            let a = len;
            let b = a + line[i].max(0.0);
            len = b + arc[i];
            (a, b)
        });
        Track {
            rect: m,
            radii: k,
            len,
            from,
            arc,
        }
    }

    /// Posição ao longo da borda e distância do meio dela, para um ponto do
    /// lado `side`.
    fn at(&self, px: f32, py: f32, side: usize) -> (f32, f32) {
        let (m, k) = (&self.rect, &self.radii);
        // (canto, centro, eixo por onde a curva entra e por onde sai).
        let corner = [
            (m.x + k.x[0], m.y + k.y[0]),
            (m.right() - k.x[1], m.y + k.y[1]),
            (m.right() - k.x[2], m.bottom() - k.y[2]),
            (m.x + k.x[3], m.bottom() - k.y[3]),
        ];
        for (c, &(cx, cy)) in corner.iter().enumerate() {
            let dx = if c == 1 || c == 2 { px - cx } else { cx - px };
            let dy = if c >= 2 { py - cy } else { cy - py };
            let (rx, ry) = (k.x[c], k.y[c]);
            if dx <= 0.0 || dy <= 0.0 || rx <= 0.0 || ry <= 0.0 {
                continue;
            }
            let (ex, ey) = (dx / rx, dy / ry);
            // No sentido do relógio: do topo para a direita, e assim por diante.
            let turn = if c % 2 == 1 {
                ex.atan2(ey)
            } else {
                ey.atan2(ex)
            };
            let before = (c + 3) % 4;
            let s = self.from[before].1 + turn / FRAC_PI_2 * self.arc[before];
            return (s, (ex.hypot(ey) - 1.0) * (rx + ry) / 2.0);
        }
        let a = self.from[side].0;
        match side {
            0 => (a + px - m.x - k.x[0], py - m.y),
            1 => (a + py - m.y - k.y[1], px - m.right()),
            2 => (a + m.right() - k.x[2] - px, py - m.bottom()),
            _ => (a + m.bottom() - k.y[3] - py, px - m.x),
        }
    }
}
