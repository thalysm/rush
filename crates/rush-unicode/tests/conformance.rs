//! Conformidade com os arquivos de teste do Unicode 17
//! (`LineBreakTest.txt`, `GraphemeBreakTest.txt`). Em `tests/data` ficam
//! recortes; os arquivos completos podem ser apontados por
//! `RUSH_UNICODE_TESTDATA` (pasta com `LineBreakTest_17.txt` e
//! `GraphemeBreakTest_17.txt`).

use rush_unicode::linebreak::{breaks, Break, Options};

fn data(name: &str, full: &str) -> String {
    if let Ok(dir) = std::env::var("RUSH_UNICODE_TESTDATA") {
        let p = std::path::Path::new(&dir).join(full);
        if let Ok(s) = std::fs::read_to_string(&p) {
            return s;
        }
    }
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    std::fs::read_to_string(p).expect("dados de teste")
}

/// Lê uma linha `× 0041 ÷ 0020 × ...`: caracteres e se há quebra antes de
/// cada posição (`0..=n`).
fn parse(line: &str) -> Option<(Vec<char>, Vec<bool>)> {
    let body = line.split('#').next()?.trim();
    if body.is_empty() {
        return None;
    }
    let mut chars = Vec::new();
    let mut brk = Vec::new();
    for tok in body.split_whitespace() {
        match tok {
            "×" => brk.push(false),
            "÷" => brk.push(true),
            hex => chars.push(char::from_u32(u32::from_str_radix(hex, 16).ok()?)?),
        }
    }
    Some((chars, brk))
}

fn run(name: &str, full: &str, f: &dyn Fn(&[char]) -> Vec<bool>) -> (usize, usize, Vec<String>) {
    let text = data(name, full);
    let (mut ok, mut total) = (0, 0);
    let mut fails = Vec::new();
    for line in text.lines() {
        let Some((chars, want)) = parse(line) else {
            continue;
        };
        total += 1;
        let mut got = f(&chars);
        // A posição 0 é "÷" por convenção nos dois arquivos.
        got[0] = want[0];
        if got == want {
            ok += 1;
        } else if fails.len() < 20 {
            let marks: String = got.iter().map(|&b| if b { '/' } else { '.' }).collect();
            fails.push(format!(
                "{marks} <- {}",
                line.split('#').next().unwrap_or("")
            ));
        }
    }
    (ok, total, fails)
}

#[test]
fn line_break_conformance() {
    let (ok, total, fails) = run("LineBreakTest.txt", "LineBreakTest_17.txt", &|c| {
        breaks(c, &Options::default())
            .iter()
            .map(|b| *b != Break::None)
            .collect()
    });
    eprintln!("UAX #14: {ok}/{total}");
    for f in &fails {
        eprintln!("FALHA {f}");
    }
    assert_eq!(ok, total);
}

#[test]
fn grapheme_conformance() {
    let (ok, total, fails) = run("GraphemeBreakTest.txt", "GraphemeBreakTest_17.txt", &|c| {
        let mut v = rush_unicode::grapheme::starts(c);
        v.push(true);
        v
    });
    eprintln!("UAX #29: {ok}/{total}");
    for f in &fails {
        eprintln!("FALHA {f}");
    }
    assert_eq!(ok, total);
}

/// Casos no formato do `BidiCharacterTest.txt`, gerados com o ICU do
/// Windows como oráculo (ver o cabeçalho do arquivo). Compara o nível do
/// parágrafo, a paridade dos níveis depois da regra L1 e a ordem visual,
/// ignorando os caracteres removidos no X9.
#[test]
fn bidi_conformance() {
    use rush_unicode::bidi;
    let text = data("BidiCharacterTest-icu.txt", "BidiCharacterTest-icu.txt");
    let (mut ok, mut total) = (0, 0);
    let mut fails = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split(';').collect();
        let chars: Vec<char> = f[0]
            .split_whitespace()
            .map(|h| char::from_u32(u32::from_str_radix(h, 16).unwrap()).unwrap())
            .collect();
        let base = match f[1] {
            "0" => Some(0),
            "1" => Some(1),
            _ => None,
        };
        let want_para: u8 = f[2].parse().unwrap();
        let want: Vec<Option<u8>> = f[3].split_whitespace().map(|t| t.parse().ok()).collect();
        let cls: Vec<_> = chars.iter().map(|&c| rush_unicode::bidi_class(c)).collect();
        let want_order: Vec<usize> = f[4]
            .split_whitespace()
            .map(|t| t.parse().unwrap())
            .collect();
        let p = bidi::resolve(&chars, &cls, base);
        let got = bidi::line_levels(&cls, &p, 0..chars.len());
        let order: Vec<usize> = bidi::reorder(&got)
            .into_iter()
            .filter(|&i| !cls[i].is_removed())
            .collect();
        total += 1;
        let same = p.level == want_para
            && order == want_order
            && want
                .iter()
                .zip(&got)
                .all(|(w, g)| w.is_none_or(|w| w % 2 == *g % 2));
        if same {
            ok += 1;
        } else if fails.len() < 20 {
            fails.push(format!("{line}  => {} {:?}", p.level, got));
        }
    }
    eprintln!("UAX #9: {ok}/{total}");
    for f in &fails {
        eprintln!("FALHA {f}");
    }
    assert_eq!(ok, total);
}
