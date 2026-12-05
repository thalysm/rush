//! Mede a vazão de `TextMeasurer::advance` em texto longo, palavra a palavra
//! (como o layout faz) e linha a linha, com a fonte do sistema e com a
//! Geist da web.
//!
//! ```text
//! cargo run --release -p rush-text --example bench_advance
//! ```

use std::time::Instant;

use rush_gfx::{family, FontSpec, GlyphSource, TextMeasurer};
use rush_text::{FaceDescriptor, Fonts};

const GEIST: &[u8] = include_bytes!("../../rush-font/tests/data/geist-latin.woff2");

fn text() -> String {
    // Texto determinístico com palavras repetidas e algumas raras, como numa
    // página real (~200 KB).
    let base = "Treinos personalizados para personal trainers e alunos: fichas, \
                avaliações físicas, office hours, efficient workflows, financeiro e \
                agenda — tudo num só lugar. Office affinity, fluffy waffles, \
                1234567890 R$ 49,90 por mês. ";
    let mut s = String::new();
    let mut n = 0u32;
    while s.len() < 200_000 {
        s.push_str(base);
        // Palavras únicas (números de série) para exercitar o caminho frio.
        n = n.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        s.push_str(&format!("ref{} ", n % 100_000));
    }
    s
}

fn spec(fam: &str, size: f32) -> FontSpec {
    let mut s = FontSpec::new(size);
    s.families[0] = family::id(fam);
    s.families[1] = family::SANS_SERIF;
    s
}

fn main() {
    let fonts = Fonts::system().expect("fonte do sistema");
    let mut d = FaceDescriptor::new(family::id("Geist"));
    d.weight = (100, 900);
    fonts.register_web_font(1, &d, rush_font::decode(GEIST).unwrap());
    let text = text();
    let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
    let lines: Vec<String> = words.chunks(12).map(|c| c.join(" ")).collect();
    for fam in ["Segoe UI", "Geist"] {
        let s = spec(fam, 15.0);
        for pass in ["frio", "quente"] {
            let t = Instant::now();
            let mut w = 0.0;
            for word in &words {
                w += fonts.advance(word, &s);
            }
            let dt = t.elapsed();
            let mb = text.len() as f64 / 1e6 / dt.as_secs_f64();
            println!(
                "{fam:9} palavras ({pass:6}): {:>7.2} ms  {:>6.1} MB/s  {:>5.1} M palavras/s  (largura {w:.0})",
                dt.as_secs_f64() * 1e3,
                mb,
                words.len() as f64 / 1e6 / dt.as_secs_f64()
            );
        }
        let t = Instant::now();
        let mut w = 0.0;
        for l in &lines {
            w += fonts.advance(l, &s);
        }
        let dt = t.elapsed();
        println!(
            "{fam:9} linhas            : {:>7.2} ms  {:>6.1} MB/s  (largura {w:.0})",
            dt.as_secs_f64() * 1e3,
            text.len() as f64 / 1e6 / dt.as_secs_f64()
        );
        let t = Instant::now();
        let mut n = 0usize;
        for l in lines.iter().take(400) {
            fonts.for_each_glyph(l, &s, &mut |_, _| n += 1);
        }
        println!(
            "{fam:9} glifos (400 linhas): {:>7.2} ms  ({n} glifos)",
            t.elapsed().as_secs_f64() * 1e3
        );
    }
}
