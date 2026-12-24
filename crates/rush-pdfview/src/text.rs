//! Junta os caracteres posicionados em trechos, para seleção e busca.

use rush_unicode::search::{self, Options};

use crate::interp::Glyph;

/// Trecho de texto numa linha reta. As posições são ao longo da linha de
/// base, a partir da origem.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    /// Origem na linha de base, em pontos, com o eixo y para baixo.
    pub x: f32,
    pub y: f32,
    /// Direção (unitária).
    pub ux: f32,
    pub uy: f32,
    pub ascent: f32,
    pub descent: f32,
    /// Posição de cada unidade UTF-16 do texto, e o fim.
    pub at: Vec<f32>,
    /// Separação para o trecho seguinte: nada, espaço ou quebra de linha.
    pub sep: Sep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sep {
    None,
    Space,
    Line,
}

impl Run {
    fn end(&self) -> f32 {
        self.at.last().copied().unwrap_or(0.0)
    }

    /// Caixa (x, y, largura, altura) das unidades `from..to`.
    pub fn rect(&self, from: usize, to: usize) -> Option<[f32; 4]> {
        let (a, b) = (*self.at.get(from)?, *self.at.get(to)?);
        if b <= a {
            return None;
        }
        // Os quatro cantos: ao longo da linha e acima/abaixo dela.
        let p = |t: f32, n: f32| {
            (
                self.x + self.ux * t + self.uy * n,
                self.y + self.uy * t - self.ux * n,
            )
        };
        let c = [
            p(a, self.ascent),
            p(b, self.ascent),
            p(a, self.descent),
            p(b, self.descent),
        ];
        let min = |f: fn(&(f32, f32)) -> f32| c.iter().map(f).fold(f32::MAX, f32::min);
        let max = |f: fn(&(f32, f32)) -> f32| c.iter().map(f).fold(f32::MIN, f32::max);
        let (x, y) = (min(|c| c.0), min(|c| c.1));
        Some([x, y, max(|c| c.0) - x, max(|c| c.1) - y])
    }

    fn push(&mut self, t: &str, from: f32, to: f32) {
        let n = t.encode_utf16().count();
        if n == 0 {
            return;
        }
        self.text.push_str(t);
        self.at.pop();
        // Ligadura: as letras dividem a largura do glifo.
        for i in 0..=n {
            self.at.push(from + (to - from) * i as f32 / n as f32);
        }
    }
}

pub fn runs(glyphs: &[Glyph]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut size = 0.0f32;
    for g in glyphs {
        let len = (g.dx * g.dx + g.dy * g.dy).sqrt();
        let blank = g.text.trim().is_empty();
        if g.text.is_empty() || g.size <= 0.0 {
            continue;
        }
        let (ux, uy) = if len > 1e-3 {
            (g.dx / len, g.dy / len)
        } else {
            out.last().map_or((1.0, 0.0), |r| (r.ux, r.uy))
        };
        if let Some(r) = out.last_mut() {
            let (px, py) = (g.x - r.x, g.y - r.y);
            let along = px * r.ux + py * r.uy;
            let across = (py * r.ux - px * r.uy).abs();
            let gap = along - r.end();
            let same_dir = ux * r.ux + uy * r.uy > 0.99;
            let em = size.max(g.size);
            let same_size = (size - g.size).abs() < 0.15 * em;
            if same_dir && same_size && across < 0.2 * em && gap > -0.35 * em && gap < 1.5 * em {
                let spaced = r.text.ends_with(' ');
                if blank && spaced {
                    let e = (along + len).max(r.end());
                    if let Some(l) = r.at.last_mut() {
                        *l = e;
                    }
                    continue;
                }
                let from = r.end();
                if gap > 0.18 * em && !spaced && !blank {
                    r.push(" ", from, along);
                }
                let from = r.end().min(along);
                if let Some(l) = r.at.last_mut() {
                    *l = from;
                }
                r.push(if blank { " " } else { &g.text }, along, along + len);
                continue;
            }
            // Vizinho na mesma linha (sobrescrito, coluna de tabela) ou
            // linha nova?
            r.sep = if same_dir && across < 0.6 * em && gap > -0.5 * em {
                if gap > 0.18 * em && !r.text.ends_with(' ') {
                    Sep::Space
                } else {
                    Sep::None
                }
            } else {
                Sep::Line
            };
        }
        if blank {
            continue;
        }
        size = g.size;
        let mut r = Run {
            text: String::new(),
            x: g.x,
            y: g.y,
            ux,
            uy,
            ascent: g.ascent * g.size,
            descent: g.descent * g.size,
            at: vec![0.0],
            sep: Sep::Line,
        };
        r.push(&g.text, 0.0, len);
        out.push(r);
    }
    out
}

/// Ponto do texto: (trecho, unidade UTF-16).
pub type At = (usize, usize);

/// Ocorrências de `query` (sem diferenciar acentos), do começo ao fim de
/// cada uma.
pub fn search(runs: &[Run], query: &str, o: Options) -> Vec<(At, At)> {
    let fold = |c| search::fold(c, o.case);
    let q = search::pattern(query.trim(), o.case);
    if q.is_empty() {
        return Vec::new();
    }
    // Texto corrido com a origem de cada letra; quebras viram espaço e
    // palavras hifenizadas na quebra se juntam.
    let mut text: Vec<(char, At, At)> = Vec::new();
    for (i, r) in runs.iter().enumerate() {
        let mut u = 0;
        for c in r.text.chars() {
            let n = c.len_utf16();
            for f in fold(c) {
                if f == ' ' && text.last().is_some_and(|t| t.0 == ' ') {
                    continue;
                }
                text.push((f, (i, u), (i, u + n)));
            }
            u += n;
        }
        let hyphen = text.len() > 1
            && text[text.len() - 1].0 == '-'
            && text[text.len() - 2].0.is_alphabetic();
        match r.sep {
            Sep::Line if hyphen => {
                text.pop();
            }
            Sep::None => {}
            _ if text.last().is_some_and(|t| t.0 != ' ') => text.push((' ', (i, u), (i, u))),
            _ => {}
        }
    }
    let letters: Vec<char> = text.iter().map(|t| t.0).collect();
    search::find(&letters, &q, o.word, usize::MAX)
        .into_iter()
        .map(|i| (text[i].1, text[i + q.len() - 1].2))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(t: &str, x: f32, y: f32) -> Vec<Glyph> {
        t.chars()
            .enumerate()
            .filter(|(_, c)| *c != '_')
            .map(|(i, c)| Glyph {
                text: c.into(),
                x: x + i as f32 * 5.0,
                y,
                dx: 5.0,
                dy: 0.0,
                size: 10.0,
                ascent: 0.8,
                descent: -0.2,
            })
            .collect()
    }

    #[test]
    fn joins_lines_and_finds_across_them() {
        let mut g = line("Informa-", 10.0, 20.0);
        g.extend(line("ções_do ano", 10.0, 32.0));
        g.extend(line("2024", 200.0, 32.0));
        let r = runs(&g);
        assert_eq!(r.len(), 3);
        // O vão sem glifo vira espaço.
        assert_eq!(r[1].text, "ções do ano");
        assert_eq!((r[0].sep, r[1].sep), (Sep::Line, Sep::Space));
        assert_eq!(r[1].at.len(), 12);
        let any = Options::default();
        assert_eq!(search(&r, "INFORMACOES do", any), [((0, 0), (1, 7))]);
        assert_eq!(search(&r, "ano 2024", any), [((1, 8), (2, 4))]);
        assert!(search(&r, "xyz", any).is_empty());
        let word = Options { word: true, ..any };
        assert!(search(&r, "an", word).is_empty());
        assert_eq!(search(&r, "ano", word).len(), 1);
        let case = Options { case: true, ..any };
        assert!(search(&r, "ANO", case).is_empty());
    }
}
