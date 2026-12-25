//! Leitor de WebVTT: o arquivo (cabeçalho, blocos, tempos, ajustes) e o
//! texto de cada fala (`<b>`, `<i>`, `<u>`, `<c.classe>`, `<v Nome>`,
//! `<ruby>`, `<lang>`, marcas de tempo e entidades).
//!
//! Um bloco com defeito é pulado, como manda a especificação: uma fala
//! ruim não derruba a legenda. `STYLE` e `REGION` são lidos e ignorados.

use rush_layout::cues::Run;

/// Limites contra um arquivo hostil.
const MAX_CUES: usize = 50_000;
const MAX_CUE_TEXT: usize = 16 << 10;
const MAX_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cue {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub vertical: &'static str,
    pub snap: bool,
    /// `None`: `auto`.
    pub line: Option<f64>,
    pub line_align: &'static str,
    pub position: Option<f64>,
    pub position_align: &'static str,
    pub size: f64,
    pub align: &'static str,
}

impl Default for Cue {
    fn default() -> Self {
        Cue {
            id: String::new(),
            start: 0.0,
            end: 0.0,
            text: String::new(),
            vertical: "",
            snap: true,
            line: None,
            line_align: "start",
            position: None,
            position_align: "auto",
            size: 100.0,
            align: "center",
        }
    }
}

/// As falas de um arquivo, na ordem dele. `None`: não é WebVTT.
pub(crate) fn parse(text: &str) -> Option<Vec<Cue>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let head = text.strip_prefix("WEBVTT")?;
    if !(head.is_empty() || head.starts_with([' ', '\t', '\n'])) {
        return None;
    }
    let mut lines = head.split('\n').skip(1).peekable();
    // O cabeçalho vai até a linha vazia (ou até uma linha de tempo).
    while let Some(l) = lines.peek() {
        if l.is_empty() || l.contains("-->") {
            break;
        }
        lines.next();
    }
    let mut out = Vec::new();
    while out.len() < MAX_CUES {
        while lines.peek().is_some_and(|l| l.is_empty()) {
            lines.next();
        }
        let Some(first) = lines.next() else { break };
        let (id, timing) = if first.contains("-->") {
            ("", Some(first))
        } else if lines.peek().is_some_and(|l| l.contains("-->")) {
            (first, lines.next())
        } else {
            (first, None)
        };
        let mut cue = timing.and_then(times);
        let mut body = String::new();
        while let Some(l) = lines.peek().filter(|l| !l.is_empty()) {
            // Uma linha de tempo sem linha vazia antes começa outra fala.
            if l.contains("-->") {
                break;
            }
            if body.len() + l.len() <= MAX_CUE_TEXT {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(l);
            }
            lines.next();
        }
        if let Some(c) = cue.as_mut() {
            c.id = id.into();
            c.text = body;
        }
        out.extend(cue);
    }
    Some(out)
}

/// `00:01.000 --> 00:04.000 line:0 align:start`.
fn times(line: &str) -> Option<Cue> {
    let (a, rest) = line.split_once("-->")?;
    let rest = rest.trim_start();
    let cut = rest.find([' ', '\t']).unwrap_or(rest.len());
    let mut c = Cue {
        start: time(a.trim())?,
        end: time(&rest[..cut])?,
        ..Cue::default()
    };
    if c.end <= c.start {
        return None;
    }
    for s in rest[cut..].split_ascii_whitespace() {
        if let Some((k, v)) = s.split_once(':') {
            setting(&mut c, k, v);
        }
    }
    Some(c)
}

/// `mm:ss.ttt` ou `hh:mm:ss.ttt`, em segundos.
fn time(s: &str) -> Option<f64> {
    let (rest, ms) = s.split_once('.')?;
    let num = |s: &str, min: usize, max: usize| {
        let ok = (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
        ok.then(|| s.parse::<f64>().ok()).flatten()
    };
    let parts: Vec<&str> = rest.split(':').collect();
    let (h, m, s) = match parts[..] {
        [m, s] => (0.0, m, s),
        [h, m, s] => (num(h, 2, 9)?, m, s),
        _ => return None,
    };
    let (m, s) = (num(m, 2, 2)?, num(s, 2, 2)?);
    if m > 59.0 || s > 59.0 {
        return None;
    }
    Some(h * 3600.0 + m * 60.0 + s + num(ms, 3, 3)? / 1000.0)
}

fn percent(s: &str) -> Option<f64> {
    let n = s.strip_suffix('%')?;
    let plain = n.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let v = n.parse::<f64>().ok().filter(|_| plain)?;
    (0.0..=100.0).contains(&v).then_some(v)
}

fn one_of(v: &str, known: &[&'static str]) -> Option<&'static str> {
    known.iter().find(|k| **k == v).copied()
}

fn setting(c: &mut Cue, k: &str, v: &str) {
    let (first, second) = match v.split_once(',') {
        Some((a, b)) => (a, Some(b)),
        None => (v, None),
    };
    match k {
        "vertical" => c.vertical = one_of(v, &["rl", "lr"]).unwrap_or(c.vertical),
        "line" => {
            let pct = percent(first);
            let n = pct.or_else(|| {
                let digits = first.strip_prefix('-').unwrap_or(first);
                let ok = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
                first.parse::<f64>().ok().filter(|_| ok)
            });
            let align = match second {
                Some(a) => match one_of(a, &["start", "center", "end"]) {
                    Some(a) => a,
                    None => return,
                },
                None => c.line_align,
            };
            if n.is_some() {
                (c.line, c.snap, c.line_align) = (n, pct.is_none(), align);
            }
        }
        "position" => {
            let align = match second {
                Some(a) => match one_of(a, &["line-left", "center", "line-right"]) {
                    Some(a) => a,
                    None => return,
                },
                None => c.position_align,
            };
            if let Some(p) = percent(first) {
                (c.position, c.position_align) = (Some(p), align);
            }
        }
        "size" => c.size = percent(v).unwrap_or(c.size),
        "align" => {
            c.align = one_of(v, &["start", "center", "end", "left", "right"]).unwrap_or(c.align);
        }
        _ => {}
    }
}

// --------------------------------------------------------- texto da fala

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Token {
    Text(String),
    Open {
        tag: &'static str,
        classes: Vec<String>,
        /// O nome em `<v Nome>`, a língua em `<lang en>`.
        note: String,
    },
    Close,
    /// Marca de tempo no meio da fala, em segundos.
    Time(f64),
}

/// O texto de uma fala em pedaços, com as marcas já casadas: todo
/// [`Token::Open`] tem o seu [`Token::Close`].
pub(crate) fn tokens(text: &str) -> Vec<Token> {
    let mut out: Vec<Token> = Vec::new();
    let mut open: Vec<&'static str> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some(body) = rest.strip_prefix('<') else {
            let cut = rest.find('<').unwrap_or(rest.len());
            let t = entities(&rest[..cut]);
            if !t.is_empty() {
                out.push(Token::Text(t));
            }
            rest = &rest[cut..];
            continue;
        };
        let cut = body.find('>').unwrap_or(body.len());
        let tag = &body[..cut];
        rest = body.get(cut + 1..).unwrap_or("");
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim();
            // `</ruby>` fecha também o `<rt>` aberto dentro.
            let up = match open.last() {
                Some(t) if *t == name => 1,
                Some(&"rt") if name == "ruby" => 2,
                _ => 0,
            };
            for _ in 0..up {
                open.pop();
                out.push(Token::Close);
            }
            continue;
        }
        if tag.starts_with(|c: char| c.is_ascii_digit()) {
            out.extend(time(tag.trim()).map(Token::Time));
            continue;
        }
        let (head, note) = match tag.split_once([' ', '\t', '\n']) {
            Some((h, n)) => (h, n.split_whitespace().collect::<Vec<_>>().join(" ")),
            None => (tag, String::new()),
        };
        let mut names = head.split('.');
        let known = ["b", "i", "u", "c", "v", "ruby", "rt", "lang"];
        let name = one_of(names.next().unwrap_or(""), &known);
        let Some(name) = name.filter(|n| *n != "rt" || open.last() == Some(&"ruby")) else {
            continue;
        };
        if open.len() < MAX_DEPTH {
            open.push(name);
            out.push(Token::Open {
                tag: name,
                classes: names
                    .filter(|c| !c.is_empty())
                    .map(str::to_string)
                    .collect(),
                note: entities(&note),
            });
        }
    }
    out.extend(open.iter().map(|_| Token::Close));
    out
}

fn entities(s: &str) -> String {
    if !s.contains('&') {
        return s.into();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let known = [
            ("&amp;", '&'),
            ("&lt;", '<'),
            ("&gt;", '>'),
            ("&nbsp;", '\u{a0}'),
            ("&lrm;", '\u{200e}'),
            ("&rlm;", '\u{200f}'),
            ("&quot;", '"'),
        ];
        let hit = known.iter().find(|(k, _)| rest.starts_with(k));
        let numeric = || {
            let end = rest.find(';').filter(|e| *e <= 10)?;
            let n = rest[..end].strip_prefix("&#")?;
            let code = match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok()?,
                None => n.parse().ok()?,
            };
            Some((end + 1, char::from_u32(code).filter(|c| *c != '\0')?))
        };
        let (len, c) = match hit {
            Some((k, c)) => (k.len(), *c),
            None => numeric().unwrap_or((1, '&')),
        };
        out.push(c);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

/// Cores que as classes padrão dão ao texto (`<c.yellow>`).
const COLORS: [(&str, u32); 8] = [
    ("white", 0xffffff),
    ("lime", 0x00ff00),
    ("cyan", 0x00ffff),
    ("red", 0xff0000),
    ("yellow", 0xffff00),
    ("magenta", 0xff00ff),
    ("blue", 0x0000ff),
    ("black", 0x000000),
];

/// `HH:MM:SS.mmm`, como a especificação escreve as marcas de tempo.
pub(crate) fn stamp(t: f64) -> String {
    let ms = (t * 1000.0).round() as u64;
    let (s, ms) = (ms / 1000, ms % 1000);
    format!("{:02}:{:02}:{:02}.{ms:03}", s / 3600, s / 60 % 60, s % 60)
}

/// O texto como se desenha: linhas de trechos com o mesmo estilo. O texto
/// de cima do `<ruby>` (`<rt>`) fica de fora.
pub(crate) fn runs(text: &str) -> Vec<Vec<Run>> {
    let mut lines: Vec<Vec<Run>> = vec![Vec::new()];
    let mut stack = vec![(Run::default(), false)];
    for t in tokens(text) {
        let (style, hidden) = stack.last().cloned().unwrap_or_default();
        match t {
            Token::Open { tag, classes, .. } => {
                let mut s = style;
                s.bold |= tag == "b";
                s.italic |= tag == "i";
                s.underline |= tag == "u";
                for c in &classes {
                    if let Some((_, rgb)) = COLORS.iter().find(|(n, _)| n == c) {
                        s.color = Some(*rgb);
                    }
                }
                stack.push((s, hidden || tag == "rt"));
            }
            Token::Close => {
                stack.pop();
            }
            Token::Text(t) if !hidden => {
                for (i, part) in t.split('\n').enumerate() {
                    if i > 0 {
                        lines.push(Vec::new());
                    }
                    if let Some(l) = lines.last_mut().filter(|_| !part.is_empty()) {
                        l.push(Run {
                            text: part.into(),
                            ..style.clone()
                        });
                    }
                }
            }
            Token::Text(_) | Token::Time(_) => {}
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_file_with_everything() {
        let src = "\u{feff}WEBVTT - título\r\nKind: captions\r\n\r\nNOTE uma nota\r\nde duas linhas\r\n\r\n\
            STYLE\r\n::cue { color: red }\r\n\r\n1\r\n00:01.000 --> 00:02.500 align:start line:0 position:10%,line-left size:50%\r\n\
            Olá\r\nmundo\r\n\r\n01:00:00.000 --> 01:00:01.250\r\nHora";
        let c = parse(src).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].id.as_str(), c[0].start, c[0].end), ("1", 1.0, 2.5));
        assert_eq!(c[0].text, "Olá\nmundo");
        assert_eq!(
            (c[0].align, c[0].line, c[0].snap),
            ("start", Some(0.0), true)
        );
        assert_eq!((c[0].position, c[0].size), (Some(10.0), 50.0));
        assert_eq!(c[0].position_align, "line-left");
        assert_eq!((c[1].start, c[1].end), (3600.0, 3601.25));
    }

    #[test]
    fn skips_only_what_is_broken() {
        assert!(parse("WEBVTTX\n\n00:00.000 --> 00:01.000\na").is_none());
        assert!(parse("<!doctype html>").is_none());
        assert_eq!(parse("WEBVTT").unwrap(), []);
        let c = parse(
            "WEBVTT\n00:00.000 --> 00:01.000\ncolada\n\n0:1 --> 2\nruim\n\n\
             00:05.000 --> 00:04.000\nao contrário\n\n00:03.000-->00:04.000 line:x align:meio\n\
             boa\n00:04.000 --> 00:05.000\nsem linha vazia\n\n00:61.000 --> 01:00.000\nruim",
        )
        .unwrap();
        let t: Vec<&str> = c.iter().map(|c| &*c.text).collect();
        assert_eq!(t, ["colada", "boa", "sem linha vazia"]);
        assert_eq!((c[1].line, c[1].align), (None, "center"));
    }

    #[test]
    fn line_in_percent_does_not_snap() {
        let c = parse("WEBVTT\n\n00:00.000 --> 00:01.000 line:85%,end\na\n\n00:00.000 --> 00:01.000 line:-2\nb").unwrap();
        assert_eq!(
            (c[0].line, c[0].snap, c[0].line_align),
            (Some(85.0), false, "end")
        );
        assert_eq!((c[1].line, c[1].snap), (Some(-2.0), true));
    }

    #[test]
    fn cue_text_becomes_styled_runs() {
        let l =
            runs("<v Ana>Oi, <b>você</b> &amp; <i.yellow>eu\nali</i></b>&#33; <00:01.000>fim<x>");
        type Plain<'a> = (&'a str, bool, bool, Option<u32>);
        let flat: Vec<Vec<Plain>> = l
            .iter()
            .map(|l| {
                l.iter()
                    .map(|r| (&*r.text, r.bold, r.italic, r.color))
                    .collect()
            })
            .collect();
        let y = Some(0xffff00);
        assert_eq!(
            flat,
            [
                vec![
                    ("Oi, ", false, false, None),
                    ("você", true, false, None),
                    (" & ", false, false, None),
                    ("eu", false, true, y),
                ],
                vec![
                    ("ali", false, true, y),
                    ("! ", false, false, None),
                    ("fim", false, false, None),
                ],
            ]
        );
    }

    #[test]
    fn marks_always_match() {
        for s in [
            "<b><i>a</b>",
            "</b>a",
            "<ruby>a<rt>b</ruby>c",
            "<",
            "<b",
            "a<b.",
            "&",
            "&#x;",
            "&#999999999;",
        ] {
            let t = tokens(s);
            let open = t.iter().filter(|t| matches!(t, Token::Open { .. })).count();
            let close = t.iter().filter(|t| matches!(t, Token::Close)).count();
            assert_eq!(open, close, "{s}");
        }
        let deep = tokens(&"<b>".repeat(500));
        assert_eq!(deep.len(), 2 * MAX_DEPTH);
    }
}
