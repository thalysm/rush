//! Localizar na página: o texto de cada bloco como uma linha só, para achar
//! uma frase que atravessa elementos ou quebra no meio, e as caixas de cada
//! ocorrência.

use rush_gfx::{DisplayItem, Rect, TextMeasurer};
use rush_unicode::search::{self, Options, BREAK};

use crate::selection::{joint, width_to, TextRun};
use crate::LayoutTree;

/// Ocorrências guardadas; passando disso a contagem para.
pub const MAX_FOUND: usize = 100_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Uma caixa por trecho (elemento ou linha), na ordem do texto.
    pub rects: Vec<Rect>,
    /// O texto não rola com a página (`position: fixed`).
    pub fixed: bool,
}

/// Uma letra e de onde ela veio: trecho e bytes.
#[derive(Clone, Copy)]
struct From {
    run: u32,
    at: u32,
    end: u32,
}

/// Texto recortado até sumir (o "só para leitores de tela" de 1px).
fn cut_away(r: &TextRun) -> bool {
    r.clip.is_some_and(|c| c.w <= 1.0 || c.h <= 1.0)
}

/// Os textos pintados, na ordem do documento. O que não vem de um nó de
/// texto (valor de campo, marcador de lista) é um bloco à parte.
fn runs(tree: &LayoutTree, m: &dyn TextMeasurer) -> Vec<TextRun> {
    let mut out = Vec::new();
    for (list, fixed) in [(&tree.items, false), (&tree.fixed, true)] {
        let mut src = vec![None; list.len()];
        for t in tree.texts.iter().filter(|t| t.fixed == fixed) {
            if let Some(s) = src.get_mut(t.index) {
                *s = Some(t);
            }
        }
        for (d, s) in list.iter().zip(src) {
            if !matches!(d, DisplayItem::Text { text, .. } if !text.is_empty()) {
                continue;
            }
            let (origin, clip) = s.map_or((None, None), |t| (Some(t.origin.clone()), t.clip));
            out.extend(TextRun::new(d, m, origin, clip, fixed));
        }
    }
    out.retain(|r| !cut_away(r));
    out
}

/// Tudo o que combina com `query`, na ordem do documento.
pub fn find(tree: &LayoutTree, m: &dyn TextMeasurer, query: &str, o: Options) -> Vec<Found> {
    let pat = search::pattern(query, o.case);
    if pat.iter().all(|c| *c == ' ') {
        return Vec::new();
    }
    let runs = runs(tree, m);
    let mut text: Vec<char> = Vec::new();
    let mut from: Vec<From> = Vec::new();
    for (i, r) in runs.iter().enumerate() {
        let prev = i.checked_sub(1).map(|k| &runs[k]);
        if let Some(p) = prev {
            // Sem a origem não se sabe se é a mesma frase.
            let known = p.src.is_some() && r.src.is_some() && p.fixed == r.fixed;
            let sep = match joint(p, r).as_str() {
                "" if known => None,
                " " if known => Some(' '),
                _ => Some(BREAK),
            };
            if let Some(c) = sep {
                push(&mut text, &mut from, c, (i - 1, p.text.len(), p.text.len()));
            }
        }
        for (at, c) in r.text.char_indices() {
            for f in search::fold(c, o.case) {
                push(&mut text, &mut from, f, (i, at, at + c.len_utf8()));
            }
        }
        // O espaço do fim da linha, que ela não pinta.
        let n = r.text.len();
        let shown = r.pieces().last().map_or(0, |p| (p.at + p.len) as usize);
        if shown > n {
            push(&mut text, &mut from, ' ', (i, n, n));
        }
    }
    let mut ruler = Ruler::default();
    search::find(&text, &pat, o.word, MAX_FOUND)
        .into_iter()
        .map(|i| boxes(&runs, &from[i..i + pat.len()], &mut ruler, m))
        .filter(|f| !f.rects.is_empty())
        .collect()
}

fn push(
    text: &mut Vec<char>,
    from: &mut Vec<From>,
    c: char,
    (run, at, end): (usize, usize, usize),
) {
    // Espaços seguidos (fim de um elemento, começo do outro) são um.
    if c == ' ' && text.last() == Some(&' ') {
        return;
    }
    text.push(c);
    from.push(From {
        run: run as u32,
        at: at as u32,
        end: end as u32,
    });
}

/// A última medida, para não medir uma linha enorme desde o começo a cada
/// ocorrência dela.
#[derive(Default)]
struct Ruler {
    run: u32,
    at: usize,
    x: f32,
}

/// Até este tamanho o trecho é medido desde o começo (exato).
const SHORT: usize = 1024;

impl Ruler {
    fn x(&mut self, m: &dyn TextMeasurer, r: &TextRun, run: u32, to: usize) -> f32 {
        if to <= SHORT {
            return width_to(m, &r.text, &r.font, to);
        }
        if self.run != run || to < self.at {
            *self = Ruler {
                run,
                ..Ruler::default()
            };
        }
        self.x += m.advance(&r.text[self.at..to], &r.font);
        self.at = to;
        self.x
    }
}

fn boxes(runs: &[TextRun], letters: &[From], ruler: &mut Ruler, m: &dyn TextMeasurer) -> Found {
    let mut rects = Vec::new();
    let mut fixed = false;
    let mut i = 0;
    while i < letters.len() {
        let run = letters[i].run;
        let n = letters[i..].iter().take_while(|l| l.run == run).count();
        let part = &letters[i..i + n];
        i += n;
        let r = &runs[run as usize];
        let (a, b) = (part[0].at as usize, part[n - 1].end as usize);
        if a == b {
            continue;
        }
        fixed = r.fixed;
        let x0 = ruler.x(m, r, run, a);
        let x1 = ruler.x(m, r, run, b);
        rects.push(Rect::new(r.x + x0, r.top, (x1 - x0).max(2.0), r.height));
    }
    Found { rects, fixed }
}
