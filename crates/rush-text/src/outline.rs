//! Contornos dos glifos de um texto moldado (texto dentro de SVG).

use std::rc::Rc;

use rush_gfx::{Color, FontSpec, GlyphOutline, GlyphRuns, OutlineSeg, RunGlyph};
use ttf_parser::{Face, GlyphId, OutlineBuilder};

use crate::{synth, Fonts};

/// Quantos glifos ficam guardados.
const KEEP: usize = 4096;

/// Recebe o contorno em unidades da fonte e guarda em unidades de em.
struct Build {
    k: f32,
    segs: Vec<OutlineSeg>,
}

impl Build {
    fn p(&self, x: f32, y: f32) -> [f32; 2] {
        [x * self.k, -y * self.k]
    }
}

impl OutlineBuilder for Build {
    fn move_to(&mut self, x: f32, y: f32) {
        self.segs.push(OutlineSeg::Move(self.p(x, y)));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.segs.push(OutlineSeg::Line(self.p(x, y)));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let s = OutlineSeg::Quad(self.p(x1, y1), self.p(x, y));
        self.segs.push(s);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let s = OutlineSeg::Cubic(self.p(x1, y1), self.p(x2, y2), self.p(x, y));
        self.segs.push(s);
    }
    fn close(&mut self) {
        self.segs.push(OutlineSeg::Close);
    }
}

fn map(s: OutlineSeg, f: impl Fn([f32; 2]) -> [f32; 2]) -> OutlineSeg {
    match s {
        OutlineSeg::Move(a) => OutlineSeg::Move(f(a)),
        OutlineSeg::Line(a) => OutlineSeg::Line(f(a)),
        OutlineSeg::Quad(a, b) => OutlineSeg::Quad(f(a), f(b)),
        OutlineSeg::Cubic(a, b, c) => OutlineSeg::Cubic(f(a), f(b), f(c)),
        OutlineSeg::Close => OutlineSeg::Close,
    }
}

impl Fonts {
    /// Camadas coloridas de um glifo (`COLR`), de baixo para cima.
    fn layers(&self, face: u32, gid: u16) -> Option<Vec<(u16, Option<Color>)>> {
        let r = self.reg.borrow();
        let colr = r.faces.get(face as usize)?.as_ref()?.colr.clone()?;
        let color = |c: [u8; 4]| Color {
            r: c[0],
            g: c[1],
            b: c[2],
            a: c[3],
        };
        let layers = colr.layers(gid)?;
        Some(layers.iter().map(|&(g, c)| (g, c.map(color))).collect())
    }

    pub(crate) fn glyph_outlines(&self, text: &str, font: &FontSpec) -> Vec<GlyphOutline> {
        let mut run: Vec<(RunGlyph, Option<Color>)> = Vec::new();
        for g in self.glyph_run(text, font) {
            let layers = g.color.then(|| self.layers(g.face, g.gid)).flatten();
            match layers {
                Some(l) => run.extend(l.into_iter().map(|(gid, c)| (RunGlyph { gid, ..g }, c))),
                None => run.push((g, None)),
            }
        }
        let mut missing: Vec<(u32, u16)> = {
            let r = self.reg.borrow();
            run.iter()
                .map(|(g, _)| (g.face, g.gid))
                .filter(|k| !r.outlines.contains_key(k))
                .collect()
        };
        missing.sort_unstable();
        missing.dedup();
        for group in missing.chunk_by(|a, b| a.0 == b.0) {
            // O arquivo da fonte é lido uma vez para todos os que faltam.
            let program = self.face_program(group[0].0);
            let face = program.as_ref().and_then(|p| Face::parse(&p.sfnt, 0).ok());
            let mut r = self.reg.borrow_mut();
            if r.outlines.len() > KEEP {
                r.outlines.clear();
            }
            for &key in group {
                let mut b = Build {
                    k: face.as_ref().map_or(0.0, |f| 1.0 / f.units_per_em() as f32),
                    segs: Vec::new(),
                };
                if let Some(f) = &face {
                    f.outline_glyph(GlyphId(key.1), &mut b);
                }
                r.outlines.insert(key, b.segs.into());
            }
        }
        let r = self.reg.borrow();
        let mut out = Vec::with_capacity(run.len());
        for (g, color) in &run {
            let Some(segs) = r.outlines.get(&(g.face, g.gid)).map(Rc::clone) else {
                continue;
            };
            if segs.is_empty() {
                continue;
            }
            let lean = if g.synth & 2 != 0 { synth::SKEW } else { 0.0 };
            let at = |p: [f32; 2]| [(p[0] - p[1] * lean) * g.size, p[1] * g.size];
            let mut glyph = GlyphOutline {
                x: g.x,
                y: g.y,
                char: g.chars.0,
                color: *color,
                segs: segs.iter().map(|s| map(*s, at)).collect(),
            };
            if g.synth & 1 != 0 {
                // Negrito sintético: o mesmo contorno outra vez, ao lado.
                let e = synth::bold_extra(g.size);
                let twin: Vec<_> = glyph
                    .segs
                    .iter()
                    .map(|s| map(*s, |p| [p[0] + e, p[1]]))
                    .collect();
                glyph.segs.extend(twin);
                glyph.x -= e / 2.0;
            }
            out.push(glyph);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::TextMeasurer;

    #[test]
    fn outlines_follow_the_shaped_text() {
        let fonts = Fonts::system().unwrap();
        let f = FontSpec::new(100.0);
        let v = fonts.outlines("Il o", &f);
        assert_eq!(v.len(), 3, "o espaço não tem contorno");
        assert_eq!(v.iter().map(|g| g.char).collect::<Vec<_>>(), [0, 1, 3]);
        assert!((v[1].x - fonts.advance("I", &f)).abs() < 0.5);
        let ys = v[0].segs.iter().filter_map(|s| match s {
            OutlineSeg::Move(p) | OutlineSeg::Line(p) => Some(p[1]),
            _ => None,
        });
        let top = ys.fold(0.0f32, f32::min);
        assert!((-80.0..-60.0).contains(&top), "altura do I: {top}");
    }
}
