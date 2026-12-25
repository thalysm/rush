//! Num processo próprio: o alto contraste vale para o processo inteiro.

use rush_css::{named_color, parse_stylesheet, set_forced_colors, MediaEnv};
use rush_gfx::Color;

#[test]
fn media_queries_and_system_colors() {
    let s = parse_stylesheet(
        "@media (forced-colors: active) { a { color: red } }\
         @media (prefers-contrast: more) { a { color: red } }\
         @media (prefers-contrast) { a { color: red } }\
         @media (forced-colors: none) { a { color: red } }",
    );
    let env = MediaEnv {
        width: 800.0,
        height: 600.0,
        dark: false,
    };
    let all = || {
        let m = |i: usize| s.rules[i].media.as_ref().unwrap().matches(&env);
        [m(0), m(1), m(2), m(3)]
    };
    assert_eq!(all(), [false, false, false, true]);
    set_forced_colors(Some([
        0x000000, 0xffffff, 0xffff00, 0x000000, 0xffffff, 0x1aebff, 0x000000, 0x3ff23f,
    ]));
    assert_eq!(all(), [true, true, true, false]);
    assert_eq!(named_color("LinkText"), Some(Color::hex(0xffff00)));
    assert_eq!(named_color("red"), Some(Color::hex(0xff0000)));
    set_forced_colors(None);
    assert_eq!(all(), [false, false, false, true]);
}
