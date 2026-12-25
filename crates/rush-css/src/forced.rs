//! Alto contraste do sistema: as cores que a pessoa escolheu lá, para
//! `forced-colors`, `prefers-contrast` e as cores de sistema (`Canvas`...).
//! É do processo inteiro, como as outras preferências.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use rush_gfx::Color;

/// As cores do contraste (0xRRGGBB): janela, texto, link, botão, texto do
/// botão, realce, texto do realce e desligado.
pub type Contrast = [u32; 8];

static ON: AtomicBool = AtomicBool::new(false);
static COLORS: [AtomicU32; 8] = [const { AtomicU32::new(0) }; 8];

pub fn set_forced_colors(c: Option<Contrast>) {
    for (to, from) in COLORS.iter().zip(c.unwrap_or_default()) {
        to.store(from, Relaxed);
    }
    ON.store(c.is_some(), Relaxed);
}

pub fn forced_colors() -> Option<Contrast> {
    ON.load(Relaxed)
        .then(|| std::array::from_fn(|i| COLORS[i].load(Relaxed)))
}

/// A cor de sistema `name` (minúsculas) na paleta do contraste.
pub(crate) fn system(c: &Contrast, name: &str) -> u32 {
    c[match name {
        "canvastext" | "fieldtext" => 1,
        "linktext" | "visitedtext" | "activetext" => 2,
        "buttonface" => 3,
        "buttontext" | "buttonborder" => 4,
        "highlight" | "selecteditem" | "accentcolor" | "mark" => 5,
        "highlighttext" | "selecteditemtext" | "accentcolortext" | "marktext" => 6,
        "graytext" => 7,
        _ => 0,
    }]
}

fn luminance(c: u32) -> f32 {
    let ch = |shift: u32| {
        let v = ((c >> shift) & 0xff) as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
}

/// `prefers-contrast` de uma paleta: `more` ou `less` pelo contraste entre
/// texto e janela, `custom` no meio (Media Queries 5 § 11.4).
pub(crate) fn preference(c: &Contrast) -> &'static str {
    let (a, b) = (luminance(c[0]), luminance(c[1]));
    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
    if ratio >= 7.0 {
        "more"
    } else if ratio < 4.5 {
        "less"
    } else {
        "custom"
    }
}

/// Fundo da página sob o contraste.
pub fn forced_canvas() -> Option<Color> {
    forced_colors().map(|c| Color::hex(c[0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preference_follows_the_palette() {
        let of = |canvas, text| preference(&[canvas, text, 0, 0, 0, 0, 0, 0]);
        assert_eq!(of(0x000000, 0xffffff), "more");
        assert_eq!(of(0xffffff, 0x767676), "custom");
        assert_eq!(of(0x333333, 0x777777), "less");
    }
}
