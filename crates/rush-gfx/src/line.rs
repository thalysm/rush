//! Estilos de linha de `border-style` e `outline-style`: tons do relevo,
//! anéis das linhas duplas e o passo dos tracejados, com as medidas do
//! Chrome. Quem rasteriza (tela e PDF) só junta as peças.

use crate::{Color, Radii, Rect};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Line {
    /// `none` ou `hidden`.
    #[default]
    None,
    Solid,
    Dotted,
    Dashed,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

impl Line {
    /// Aparece (e a largura da borda conta)?
    pub fn on(self) -> bool {
        self != Line::None
    }

    /// Feita de traços ou pontos?
    pub fn broken(self) -> bool {
        matches!(self, Line::Dotted | Line::Dashed)
    }

    pub fn parse(k: &str) -> Option<Line> {
        const NAMES: [(&str, Line); 10] = [
            ("none", Line::None),
            ("hidden", Line::None),
            ("solid", Line::Solid),
            ("dotted", Line::Dotted),
            ("dashed", Line::Dashed),
            ("double", Line::Double),
            ("groove", Line::Groove),
            ("ridge", Line::Ridge),
            ("inset", Line::Inset),
            ("outset", Line::Outset),
        ];
        let hit = NAMES.iter().find(|(n, _)| k.eq_ignore_ascii_case(n));
        hit.map(|(_, l)| *l)
    }
}

/// Os tons escuro e claro do relevo feito com a cor `c`.
pub fn shades(c: Color) -> (Color, Color) {
    let v = c.r.max(c.g).max(c.b) as f32 / 255.0;
    let scaled = |c: Color, k: f32| {
        let one = |x: u8| (x as f32 * k).round().min(255.0) as u8;
        Color {
            r: one(c.r),
            g: one(c.g),
            b: one(c.b),
            a: c.a,
        }
    };
    let light = |c: Color| {
        let v = c.r.max(c.g).max(c.b) as f32 / 255.0;
        if v == 0.0 {
            Color {
                r: 84,
                g: 84,
                b: 84,
                a: c.a,
            }
        } else if v > 0.9 {
            c
        } else {
            scaled(c, (v + 0.33).min(1.0) / v)
        }
    };
    // Cor quase preta: os dois tons clareiam, para o relevo aparecer.
    if v < 0.125 {
        let dark = light(c);
        return (dark, light(dark));
    }
    (scaled(c, (v - 0.33).max(0.0) / v), light(c))
}

/// Anel de borda cheia: larguras e cores na ordem topo, direita, base,
/// esquerda.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ring {
    pub rect: Rect,
    pub radii: Radii,
    pub widths: [f32; 4],
    pub colors: [Color; 4],
}

/// Os anéis cheios que formam a borda: um, ou dois se algum lado é duplo ou
/// em relevo. Lados tracejados ficam transparentes (ver [`dash`]).
pub fn rings(
    rect: Rect,
    radii: &Radii,
    widths: [f32; 4],
    colors: [Color; 4],
    lines: [Line; 4],
) -> (Ring, Option<Ring>) {
    let clear = Color::BLACK.with_alpha(0);
    let mut out = Ring {
        rect,
        radii: *radii,
        widths,
        colors,
    };
    let mut inner = Ring {
        widths: [0.0; 4],
        colors: [clear; 4],
        ..out
    };
    // Quanto o anel de dentro começa depois da beirada.
    let mut skip = widths;
    for i in 0..4 {
        let (w, c) = (widths[i], colors[i]);
        // Topo e esquerda ficam na sombra de um `inset`.
        let lit = |shade: bool| {
            let (dark, light) = shades(c);
            if shade == (i == 0 || i == 3) {
                dark
            } else {
                light
            }
        };
        match lines[i] {
            Line::Solid => {}
            Line::None | Line::Dotted | Line::Dashed => out.colors[i] = clear,
            Line::Inset => out.colors[i] = lit(true),
            Line::Outset => out.colors[i] = lit(false),
            Line::Double if w >= 3.0 => {
                let third = (w / 3.0).round();
                out.widths[i] = third;
                inner.widths[i] = third;
                inner.colors[i] = c;
                skip[i] = w - third;
            }
            Line::Groove | Line::Ridge if w >= 2.0 => {
                let half = (w / 2.0).ceil();
                out.widths[i] = half;
                out.colors[i] = lit(lines[i] == Line::Groove);
                inner.widths[i] = w - half;
                inner.colors[i] = lit(lines[i] == Line::Ridge);
                skip[i] = half;
            }
            Line::Double | Line::Groove | Line::Ridge => {}
        }
    }
    if inner.widths == [0.0; 4] {
        return (out, None);
    }
    let [t, r, b, l] = skip;
    inner.rect = Rect::new(
        rect.x + l,
        rect.y + t,
        (rect.w - l - r).max(0.0),
        (rect.h - t - b).max(0.0),
    );
    inner.radii = radii.fit(rect.w, rect.h).shrink(skip);
    (out, Some(inner))
}

/// Traço e passo de uma linha de comprimento `len` e largura `w`, ajustados
/// para ela começar e acabar num traço (ou se fechar, com `closed`).
pub fn dash(len: f32, w: f32, line: Line, closed: bool) -> (f32, f32) {
    let (on, gap) = match line {
        Line::Dotted => (w, w),
        _ if w >= 3.0 => (w * 2.0, w),
        _ => (w * 3.0, w * 2.0),
    };
    let room = if closed { len } else { len + gap };
    let few = (room / (on + gap)).floor();
    let fit = |n: f32| {
        let gaps = if closed { n } else { n - 1.0 };
        (len - n * on) / gaps
    };
    let (loose, tight) = (fit(few), fit(few + 1.0));
    let best = if tight <= 0.0 || (loose - gap).abs() < (tight - gap).abs() {
        loose
    } else {
        tight
    };
    // Curto demais para um intervalo: um traço só.
    if !best.is_finite() || best <= 0.0 {
        return (on.min(len.max(0.0)), len.max(on) + gap);
    }
    (on, on + best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashes_start_and_end_the_side() {
        // Medidas do Chrome: (comprimento, largura, estilo, passo).
        for (len, w, line, step) in [
            (92.0, 1.0, Line::Dotted, 1.978),
            (92.0, 1.0, Line::Dashed, 4.944),
            (96.0, 3.0, Line::Dashed, 9.0),
            (98.0, 4.0, Line::Dashed, 11.25),
            (60.0, 10.0, Line::Dashed, 40.0),
        ] {
            let (on, period) = dash(len, w, line, false);
            assert!((period - step).abs() < 0.01, "{len} {w}: {period}");
            let last = (len / period).floor() * period + on;
            assert!((last - len).abs() < 0.1, "acaba num traço: {last}");
        }
        let (on, period) = dash(5.0, 10.0, Line::Dashed, false);
        assert!(on == 5.0 && period > 5.0);
        assert!(dash(0.0, 0.0, Line::Dotted, true).1 >= 0.0);
    }

    #[test]
    fn relief_and_double_make_two_rings() {
        let c = Color::rgb(51, 102, 204);
        let r = Rect::new(0.0, 0.0, 100.0, 50.0);
        let make = |l: Line, w: f32| rings(r, &Radii::ZERO, [w; 4], [c; 4], [l; 4]);
        let (a, b) = make(Line::Double, 10.0);
        let b = b.unwrap();
        assert_eq!((a.widths[0], b.widths[0], b.rect.y), (3.0, 3.0, 7.0));
        let (a, b) = make(Line::Groove, 10.0);
        let b = b.unwrap();
        assert_eq!(a.colors[0], Color::rgb(30, 60, 120));
        assert_eq!((a.colors[0], a.colors[2]), (b.colors[2], b.colors[0]));
        assert!(make(Line::Double, 2.0).1.is_none());
        assert_eq!(make(Line::Dashed, 2.0).0.colors[0].a, 0);
        assert_eq!(shades(Color::BLACK).0, Color::rgb(84, 84, 84));
    }
}
