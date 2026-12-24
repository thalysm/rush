//! O ponteiro do mouse: das palavras do CSS para o do sistema. O Windows não
//! tem a mão que segura, a lupa e alguns outros; esses o Rush desenha, com o
//! traço dos do sistema (corpo branco, contorno preto).

use rush_gfx::{Affine, Color, Rect};
use rush_paint::{Canvas, Path};
use winit::window::CursorIcon;

/// O ponteiro que uma página pode pedir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    Icon(CursorIcon),
    /// `cursor: none`.
    Hidden,
}

impl Pointer {
    pub const DEFAULT: Pointer = Pointer::Icon(CursorIcon::Default);

    /// Vem do processo da página: o que não for uma palavra do CSS é a seta.
    pub fn from_css(word: &str) -> Pointer {
        match word {
            "none" => Pointer::Hidden,
            w => Pointer::Icon(w.parse().unwrap_or(CursorIcon::Default)),
        }
    }
}

/// Lado do desenho, em px do sistema a 100%.
const SIZE: f32 = 32.0;

/// Um ponteiro desenhado, em RGBA.
pub struct Art {
    pub px: Vec<u8>,
    pub side: u16,
    /// O ponto que clica.
    pub hot: (u16, u16),
}

/// As formas: o corpo (traços de tal largura; os fechados, cheios) e o que
/// vai em preto por cima.
struct Shape {
    body: Vec<(Path, f32)>,
    ink: Vec<(Path, f32)>,
    hot: (f32, f32),
}

fn poly(pts: &[(f32, f32)], closed: bool) -> Path {
    let mut p = Path::new();
    p.polyline(pts, closed);
    p
}

fn arrow() -> Path {
    let pts = [
        (4.0, 3.0),
        (4.0, 20.0),
        (8.0, 16.2),
        (10.8, 22.4),
        (13.4, 21.2),
        (10.7, 15.2),
        (16.0, 15.2),
    ];
    poly(&pts, true)
}

/// A mão; `tops`: a altura da ponta de cada dedo.
fn hand(tops: [f32; 4], thumb: (f32, f32)) -> Shape {
    let finger = |i: usize| 11.5 + 3.2 * i as f32;
    let mut palm = Path::new();
    palm.round_rect(Rect::new(10.0, 15.0, 12.6, 10.0), 4.0);
    let mut body = vec![(palm, 0.0), (poly(&[thumb, (11.5, 21.0)], false), 3.2)];
    let mut ink = Vec::new();
    for (i, top) in tops.into_iter().enumerate() {
        body.push((poly(&[(finger(i), top), (finger(i), 18.0)], false), 3.2));
        if i > 0 {
            let x = finger(i) - 1.6;
            ink.push((
                poly(&[(x, top.max(tops[i - 1]) + 1.0), (x, 17.0)], false),
                0.9,
            ));
        }
    }
    Shape {
        body,
        ink,
        hot: (16.0, 16.0),
    }
}

/// O que o sistema não tem (`None`: ele tem; ver [`is_drawn`]).
fn shape(icon: CursorIcon) -> Option<Shape> {
    let lens = |plus: bool| {
        let mut glass = Path::new();
        glass.circle(13.0, 13.0, 7.0);
        let mut ink = vec![
            (glass.clone(), 1.6),
            (poly(&[(9.8, 13.0), (16.2, 13.0)], false), 1.6),
            (poly(&[(18.6, 18.6), (25.0, 25.0)], false), 2.6),
        ];
        if plus {
            ink.push((poly(&[(13.0, 9.8), (13.0, 16.2)], false), 1.6));
        }
        Shape {
            body: vec![
                (glass, 0.0),
                (poly(&[(18.6, 18.6), (25.0, 25.0)], false), 3.4),
            ],
            ink,
            hot: (13.0, 13.0),
        }
    };
    let with_arrow = |mark: Rect, ink: Vec<(Path, f32)>| {
        let mut card = Path::new();
        card.round_rect(mark, 1.5);
        Shape {
            body: vec![(arrow(), 0.0), (card, 0.0)],
            ink,
            hot: (4.0, 3.0),
        }
    };
    Some(match icon {
        CursorIcon::Grab => hand([9.5, 7.5, 8.0, 10.5], (7.2, 16.0)),
        CursorIcon::Grabbing => hand([14.0, 13.2, 13.4, 14.4], (9.0, 18.0)),
        CursorIcon::ZoomIn => lens(true),
        CursorIcon::ZoomOut => lens(false),
        CursorIcon::Cell => {
            let bars = [
                poly(&[(16.0, 9.0), (16.0, 23.0)], false),
                poly(&[(9.0, 16.0), (23.0, 16.0)], false),
            ];
            Shape {
                body: bars.map(|b| (b, 3.4)).into(),
                ink: Vec::new(),
                hot: (16.0, 16.0),
            }
        }
        CursorIcon::VerticalText => {
            let bar = poly(&[(8.0, 16.0), (24.0, 16.0)], false);
            let ends = [
                poly(&[(8.0, 13.0), (8.0, 19.0)], false),
                poly(&[(24.0, 13.0), (24.0, 19.0)], false),
            ];
            let all = || std::iter::once(bar.clone()).chain(ends.clone());
            Shape {
                body: all().map(|b| (b, 1.4)).collect(),
                ink: Vec::new(),
                hot: (16.0, 16.0),
            }
        }
        CursorIcon::Copy => with_arrow(
            Rect::new(17.0, 18.0, 11.0, 11.0),
            vec![
                (poly(&[(22.5, 20.5), (22.5, 26.5)], false), 1.4),
                (poly(&[(19.5, 23.5), (25.5, 23.5)], false), 1.4),
            ],
        ),
        CursorIcon::Alias => {
            let mut bend = Path::new();
            bend.move_to(19.8, 26.6).quad_to(19.8, 22.4, 24.8, 22.4);
            with_arrow(
                Rect::new(17.0, 18.0, 11.0, 11.0),
                vec![
                    (bend, 1.4),
                    (
                        poly(&[(22.8, 20.2), (25.2, 22.4), (22.8, 24.6)], false),
                        1.4,
                    ),
                ],
            )
        }
        CursorIcon::ContextMenu => with_arrow(
            Rect::new(17.0, 17.0, 11.0, 12.0),
            [20.0, 23.0, 26.0]
                .map(|y| (poly(&[(19.5, y), (25.5, y)], false), 1.2))
                .into(),
        ),
        _ => return None,
    })
}

/// O sistema não tem este ponteiro?
pub fn is_drawn(icon: CursorIcon) -> bool {
    use CursorIcon::*;
    matches!(
        icon,
        Grab | Grabbing | ZoomIn | ZoomOut | Cell | VerticalText | Copy | Alias | ContextMenu
    )
}

/// Desenha `icon` para uma tela em `scale`.
pub fn draw(icon: CursorIcon, scale: f32) -> Option<Art> {
    let s = shape(icon)?;
    let scale = scale.clamp(1.0, 4.0);
    let side = (SIZE * scale).round() as u32;
    let m = Affine::scale(scale, scale);
    let mut px = vec![0u32; (side * side) as usize];
    let mut c = Canvas::new_transparent(&mut px, side, side);
    // O contorno é o corpo todo mais gordo, por baixo.
    for (color, grow) in [(Color::BLACK, 2.0), (Color::WHITE, 0.0)] {
        for (p, w) in &s.body {
            if *w == 0.0 {
                c.fill_path(p, &m, color);
            }
            c.stroke_path(p, &m, (w + grow) * scale, color);
        }
    }
    for (p, w) in &s.ink {
        c.stroke_path(p, &m, w * scale, Color::BLACK);
    }
    // O canvas guarda a cor multiplicada pelo alfa; o sistema quer a cor.
    let rgba = px.iter().flat_map(|&p| {
        let a = p >> 24;
        let un = |v: u32| (v & 255) * 255 / a.max(1);
        [un(p >> 16), un(p >> 8), un(p), a].map(|v| v.min(255) as u8)
    });
    let at = |v: f32| (v * scale) as u16;
    Some(Art {
        px: rgba.collect(),
        side: side as u16,
        hot: (at(s.hot.0), at(s.hot.1)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_words_become_cursors() {
        let icon = |w: &str| Pointer::from_css(w);
        assert_eq!(icon("not-allowed"), Pointer::Icon(CursorIcon::NotAllowed));
        assert_eq!(icon("nwse-resize"), Pointer::Icon(CursorIcon::NwseResize));
        assert_eq!(icon("none"), Pointer::Hidden);
        assert_eq!(icon("C:\\x.cur"), Pointer::DEFAULT);
    }

    #[test]
    fn drawn_cursors_fit_and_have_a_visible_outline() {
        use CursorIcon::*;
        for icon in [
            Grab,
            Grabbing,
            ZoomIn,
            ZoomOut,
            Cell,
            VerticalText,
            Copy,
            Alias,
            ContextMenu,
        ] {
            for scale in [1.0, 1.5, 2.0] {
                let a = draw(icon, scale).unwrap();
                assert!(is_drawn(icon));
                let side = usize::from(a.side);
                assert_eq!(a.px.len(), side * side * 4);
                assert!(a.hot.0 < a.side && a.hot.1 < a.side);
                let at = |x: usize, y: usize| &a.px[(y * side + x) * 4..][..4];
                for i in 0..side {
                    for (x, y) in [(i, 0), (0, i), (i, side - 1), (side - 1, i)] {
                        assert_eq!(at(x, y)[3], 0, "{icon:?} encosta na borda");
                    }
                }
                let solid = |c: u8| {
                    let near = |p: &[u8]| p.iter().all(|v| v.abs_diff(c) < 25);
                    a.px.chunks(4).any(|p| p[3] > 230 && near(&p[..3]))
                };
                assert!(solid(0) && solid(255), "{icon:?} {scale}");
            }
        }
        assert!(!is_drawn(Default) && !is_drawn(NotAllowed));
    }
}
