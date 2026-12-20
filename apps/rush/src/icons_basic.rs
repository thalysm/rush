//! Ícones simples dos botões que as configurações ligam na barra lateral
//! (engrenagem, casa, download). Traço fino como os de `ui.rs`; a
//! biblioteca de ícones animados pode trocar o desenho mantendo estas
//! assinaturas.

use rush_gfx::{Color, Rect};

use crate::ui::Painter;

fn center(r: Rect) -> (f32, f32) {
    (r.x + r.w / 2.0, r.y + r.h / 2.0)
}

/// Engrenagem: anel com oito dentes e um furo no meio.
pub fn gear(p: &mut Painter, r: Rect, c: Color) {
    let (cx, cy) = center(r);
    let ring: Vec<(f32, f32)> = (0..=24)
        .map(|i| {
            let a = i as f32 / 24.0 * std::f32::consts::TAU;
            (cx + 4.6 * a.cos(), cy + 4.6 * a.sin())
        })
        .collect();
    p.polyline(&ring, 1.5, c);
    for i in 0..8 {
        let a = i as f32 / 8.0 * std::f32::consts::TAU;
        let (s, k) = (a.sin(), a.cos());
        p.line(
            (cx + 4.6 * k, cy + 4.6 * s),
            (cx + 7.0 * k, cy + 7.0 * s),
            2.2,
            c,
        );
    }
    let hole: Vec<(f32, f32)> = (0..=12)
        .map(|i| {
            let a = i as f32 / 12.0 * std::f32::consts::TAU;
            (cx + 1.7 * a.cos(), cy + 1.7 * a.sin())
        })
        .collect();
    p.polyline(&hole, 1.3, c);
}

/// Casa: telhado e paredes.
pub fn home(p: &mut Painter, r: Rect, c: Color) {
    let (cx, cy) = center(r);
    p.polyline(
        &[(cx - 6.0, cy - 0.5), (cx, cy - 6.0), (cx + 6.0, cy - 0.5)],
        1.6,
        c,
    );
    p.polyline(
        &[
            (cx - 4.4, cy - 1.8),
            (cx - 4.4, cy + 5.2),
            (cx + 4.4, cy + 5.2),
            (cx + 4.4, cy - 1.8),
        ],
        1.6,
        c,
    );
    p.line((cx, cy + 5.2), (cx, cy + 2.0), 1.6, c);
}

/// Download: seta para baixo sobre uma base.
pub fn download(p: &mut Painter, r: Rect, c: Color) {
    let (cx, cy) = center(r);
    p.line((cx, cy - 6.0), (cx, cy + 2.5), 1.6, c);
    p.polyline(
        &[(cx - 3.8, cy - 1.0), (cx, cy + 2.8), (cx + 3.8, cy - 1.0)],
        1.6,
        c,
    );
    p.polyline(
        &[
            (cx - 6.0, cy + 2.5),
            (cx - 6.0, cy + 6.0),
            (cx + 6.0, cy + 6.0),
            (cx + 6.0, cy + 2.5),
        ],
        1.6,
        c,
    );
}
