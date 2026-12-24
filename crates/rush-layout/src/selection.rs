//! Seleção de texto sobre itens `DisplayItem::Text` da lista de pintura.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rush_dom::NodeId;
use rush_gfx::{Color, DisplayItem, FontSpec, Rect, TextMeasurer};
use rush_style::{ComputedStyle, PseudoElement};

use crate::LayoutTree;

/// Cor do trecho selecionado, sem `::selection`.
pub(crate) const COLOR: Color = Color::rgba(76, 132, 255, 95);

/// De onde veio um pedaço do texto pintado: os bytes `at..at+len` do que
/// aparece são os bytes `raw..raw+raw_len` do nó de texto. Com tamanhos
/// iguais, um a um; diferentes, o trecho é um sinal só (espaços juntados,
/// tabulação). Num elemento (`<br>`, imagem), `raw` 0 é antes dele e 1,
/// depois.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextPiece {
    pub node: NodeId,
    pub at: u32,
    pub len: u32,
    pub raw: u32,
    pub raw_len: u32,
}

impl TextPiece {
    pub fn raw_end(&self) -> u32 {
        self.raw + self.raw_len
    }

    /// Byte do texto pintado em que está o byte `raw` do nó.
    pub fn shown(&self, raw: u32) -> u32 {
        let k = raw.clamp(self.raw, self.raw_end()) - self.raw;
        if self.len == self.raw_len {
            self.at + k
        } else if k >= self.raw_len && k > 0 {
            self.at + self.len
        } else {
            self.at
        }
    }

    /// O contrário de [`TextPiece::shown`].
    pub fn raw_of(&self, at: u32) -> u32 {
        let k = at.clamp(self.at, self.at + self.len) - self.at;
        if self.len == self.raw_len {
            self.raw + k
        } else if k * 2 > self.len {
            self.raw_end()
        } else {
            self.raw
        }
    }
}

/// De onde veio um texto pintado inteiro.
#[derive(Clone, Debug, PartialEq)]
pub struct Origin {
    pub pieces: Arc<[TextPiece]>,
    /// O bloco cujas linhas o texto forma.
    pub block: NodeId,
    /// Sem `user-select: none`: a pessoa pode selecionar.
    pub selectable: bool,
    /// Quebras de linha obrigatórias entre o texto anterior do bloco e este.
    pub breaks: u8,
    /// O bloco é um parágrafo: o texto copiado leva uma linha em branco.
    pub paragraph: bool,
}

/// Origem de um `DisplayItem::Text` da árvore pronta.
#[derive(Clone, Debug)]
pub struct TextSource {
    /// Na lista `fixed` (senão em `items`).
    pub fixed: bool,
    pub index: usize,
    pub clip: Option<Rect>,
    pub origin: Origin,
}

/// Largura do texto até o byte `to`, que pode passar do fim: a linha não
/// pinta os espaços do fim dela.
pub(crate) fn width_to(m: &dyn TextMeasurer, text: &str, font: &FontSpec, to: usize) -> f32 {
    if to == 0 {
        return 0.0;
    }
    if to > text.len() {
        return m.advance(text, font) + m.advance(" ", font) * (to - text.len()) as f32;
    }
    let mut to = to;
    while !text.is_char_boundary(to) {
        to -= 1;
    }
    m.advance(&text[..to], font)
}

/// A seleção do documento, para o layout pintar.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    /// Bytes selecionados de cada nó (num `<br>`, `0..1`).
    pub ranges: rush_dom::NodeMap<(u32, u32)>,
    /// Onde o cursor fica, na ordem de preferência: vale o primeiro ponto
    /// que tenha texto na tela.
    pub caret: Vec<(NodeId, u32)>,
}

thread_local! {
    static SHOWN: RefCell<Option<Rc<Shown>>> = const { RefCell::new(None) };
}

/// Troca a seleção que os próximos layouts pintam. `true` se mudou.
pub fn show(v: Option<Shown>) -> bool {
    SHOWN.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_deref() == v.as_ref() {
            return false;
        }
        *s = v.map(Rc::new);
        true
    })
}

pub(crate) fn shown() -> Option<Rc<Shown>> {
    SHOWN.with(|s| s.borrow().clone())
}

/// O melhor pedaço para o ponto `(node, raw)`: o que o contém (entre dois, o
/// de baixo) ou o mais perto.
pub fn piece_for<'p>(
    all: impl Iterator<Item = (usize, &'p [TextPiece])>,
    (node, raw): (NodeId, u32),
) -> Option<usize> {
    let mut best: Option<(u32, usize)> = None;
    for (i, src) in all {
        for p in src.iter().filter(|p| p.node == node) {
            let far = p.raw.saturating_sub(raw) + raw.saturating_sub(p.raw_end());
            if best.map_or(true, |b| far <= b.0) {
                best = Some((far, i));
            }
        }
    }
    best.map(|b| b.1)
}

impl Shown {
    /// O item em que o cursor fica e o ponto que valeu.
    pub(crate) fn caret_item<'p>(
        &self,
        all: impl Iterator<Item = (usize, &'p [TextPiece])> + Clone,
    ) -> Option<(usize, (NodeId, u32))> {
        self.caret
            .iter()
            .find_map(|&at| Some((piece_for(all.clone(), at)?, at)))
    }

    /// Fundo dos trechos selecionados de um texto.
    pub(crate) fn marks(
        &self,
        d: &DisplayItem,
        src: &[TextPiece],
        s: Option<&ComputedStyle>,
        m: &dyn TextMeasurer,
    ) -> Vec<DisplayItem> {
        let mut out = Vec::new();
        let DisplayItem::Text {
            x,
            baseline,
            text,
            font,
            ..
        } = d
        else {
            return out;
        };
        if self.ranges.is_empty() {
            return out;
        }
        let color = s
            .and_then(|s| s.pseudo(PseudoElement::Selection))
            .map(|p| p.background)
            .filter(|c| !c.is_transparent())
            .unwrap_or(COLOR);
        let lm = m.line_metrics(font);
        let mut spans: Vec<(f32, f32)> = Vec::new();
        for p in src {
            let Some(&(a, b)) = self.ranges.get(&p.node) else {
                continue;
            };
            let (a, b) = (
                a.max(p.raw),
                b.min(p.raw_end().max(p.raw + u32::from(p.len == 0))),
            );
            if a >= b {
                continue;
            }
            let x0 = width_to(m, text, font, p.shown(a) as usize);
            // A quebra de linha selecionada aparece como um espaço.
            let x1 = if p.len == 0 {
                x0 + m.advance(" ", font)
            } else {
                width_to(m, text, font, p.shown(b) as usize)
            };
            match spans.last_mut() {
                Some(l) if (l.1 - x0).abs() < 0.01 => l.1 = x1,
                _ => spans.push((x0, x1)),
            }
        }
        for (x0, x1) in spans {
            let (top, h) = (*baseline - lm.ascent, lm.ascent + lm.descent);
            out.push(DisplayItem::Rect {
                rect: Rect::new(x + x0, top, x1 - x0, h),
                color,
            });
        }
        out
    }

    pub(crate) fn caret(
        &self,
        d: &DisplayItem,
        src: &[TextPiece],
        at: (NodeId, u32),
        s: Option<&ComputedStyle>,
        m: &dyn TextMeasurer,
    ) -> Option<DisplayItem> {
        let DisplayItem::Text {
            x,
            baseline,
            text,
            font,
            color,
        } = d
        else {
            return None;
        };
        let rect = caret_rect(m, (*x, *baseline), text, font, src, at)?;
        let color = s.map_or(*color, |s| s.inh().caret_color.unwrap_or(s.color));
        Some(DisplayItem::Rect { rect, color })
    }
}

/// O traço do cursor no ponto `at` de um texto pintado em `(x, base)`.
fn caret_rect(
    m: &dyn TextMeasurer,
    (x, base): (f32, f32),
    text: &str,
    font: &FontSpec,
    src: &[TextPiece],
    at: (NodeId, u32),
) -> Option<Rect> {
    let i = piece_for(src.chunks(1).enumerate(), at)?;
    let cx = x + width_to(m, text, font, src[i].shown(at.1) as usize);
    let lm = m.line_metrics(font);
    Some(Rect::new(cx, base - lm.ascent, 1.0, lm.ascent + lm.descent))
}

/// Um trecho contínuo de texto pintado na lista de exibição (em coordenadas do documento).
#[derive(Clone, Debug)]
pub struct TextRun {
    pub x: f32,
    pub baseline: f32,
    pub top: f32,
    pub height: f32,
    pub width: f32,
    pub text: Box<str>,
    pub font: FontSpec,
    /// Origem no documento (só em [`document_runs`]).
    pub src: Option<Origin>,
    pub clip: Option<Rect>,
    pub fixed: bool,
}

impl TextRun {
    pub(crate) fn new(
        d: &DisplayItem,
        m: &dyn TextMeasurer,
        src: Option<Origin>,
        clip: Option<Rect>,
        fixed: bool,
    ) -> Option<TextRun> {
        let DisplayItem::Text {
            x,
            baseline,
            text,
            font,
            ..
        } = d
        else {
            return None;
        };
        let lm = m.line_metrics(font);
        Some(TextRun {
            x: *x,
            baseline: *baseline,
            top: *baseline - lm.ascent,
            height: (lm.ascent + lm.descent).max(font.size),
            width: m.advance(text, font),
            text: text.clone(),
            font: *font,
            src,
            clip,
            fixed,
        })
    }

    pub fn pieces(&self) -> &[TextPiece] {
        self.src.as_ref().map(|o| &*o.pieces).unwrap_or_default()
    }

    /// O lugar do documento em que está o byte `at` do trecho.
    pub fn spot(&self, at: usize) -> Option<(NodeId, u32)> {
        let at = at as u32;
        let src = self.pieces();
        let p = src.iter().find(|p| at < p.at + p.len).or(src.last())?;
        Some((p.node, p.raw_of(at)))
    }

    pub fn selectable(&self) -> bool {
        self.src.as_ref().map_or(true, |o| o.selectable)
    }

    pub fn block(&self) -> NodeId {
        self.src.as_ref().map_or(NodeId::ROOT, |o| o.block)
    }

    /// O traço do cursor no ponto `(nó, byte)`, que está neste trecho.
    pub fn caret(&self, m: &dyn TextMeasurer, at: (NodeId, u32)) -> Option<Rect> {
        let from = (self.x, self.baseline);
        caret_rect(m, from, &self.text, &self.font, self.pieces(), at)
    }

    /// O ponto do documento mais perto da coluna `x`.
    pub fn point_at(&self, x: f32, m: &dyn TextMeasurer) -> Option<(NodeId, u32)> {
        let src = self.pieces();
        let end = src.iter().map(|p| p.at + p.len).max()?;
        let mut best = (f32::INFINITY, 0u32);
        let mut near = |b: u32| {
            let d = (self.x + width_to(m, &self.text, &self.font, b as usize) - x).abs();
            if d < best.0 {
                best = (d, b);
            }
        };
        let len = self.text.len() as u32;
        // Um emoji ou uma letra com acento composto não se parte.
        let mut b = 0;
        for g in rush_unicode::grapheme::graphemes(&self.text) {
            near(b);
            b += g.len() as u32;
        }
        (len..=end).for_each(&mut near);
        let b = best.1;
        let p = src
            .iter()
            .find(|p| p.at <= b && b < p.at + p.len)
            .or_else(|| src.iter().rev().find(|p| p.at + p.len <= b))
            .or(src.first())?;
        Some((p.node, p.raw_of(b)))
    }

    /// Caixas dos bytes `a..b` de `node` que estão neste trecho.
    pub fn rects(&self, m: &dyn TextMeasurer, node: NodeId, a: u32, b: u32) -> Vec<Rect> {
        let mut out: Vec<Rect> = Vec::new();
        for p in self.pieces().iter().filter(|p| p.node == node) {
            let (a, b) = (a.max(p.raw), b.min(p.raw_end()));
            if a > b || (a == b && p.raw_len > 0) {
                continue;
            }
            let x0 = width_to(m, &self.text, &self.font, p.shown(a) as usize);
            let x1 = width_to(m, &self.text, &self.font, p.shown(b) as usize);
            match out.last_mut() {
                Some(r) if (r.right() - self.x - x0).abs() < 0.01 => r.w = self.x + x1 - r.x,
                _ => out.push(Rect::new(self.x + x0, self.top, x1 - x0, self.height)),
            }
        }
        out
    }
}

/// A linha pode quebrar entre os dois sem um espaço: depois de um hífen,
/// ou em chinês e japonês.
fn unspaced(a: &TextRun, b: &TextRun) -> bool {
    let last = a.text.chars().next_back();
    let wide = |c: Option<char>| c.is_some_and(rush_unicode::is_east_asian_wide);
    last.is_some_and(|c| matches!(c, '-' | '\u{2010}'..='\u{2014}' | '/'))
        || wide(last)
        || wide(b.text.chars().next())
}

/// O que separa dois trechos seguidos no texto copiado: linhas quebradas só
/// por falta de espaço voltam a ser uma.
pub(crate) fn joint(a: &TextRun, b: &TextRun) -> String {
    let level = (a.baseline - b.baseline).abs() <= 2.0;
    let (Some(x), Some(y)) = (&a.src, &b.src) else {
        return if !level {
            "\n".into()
        } else if b.x - a.right() > 1.5 {
            " ".into()
        } else {
            String::new()
        };
    };
    if x.block != y.block {
        // Células da mesma linha, como no Chrome.
        return match (level, x.paragraph) {
            (true, _) => "\t",
            (false, true) => "\n\n",
            (false, false) => "\n",
        }
        .into();
    }
    if y.breaks > 0 {
        return "\n".repeat(y.breaks as usize);
    }
    let (p, q) = (x.pieces.last(), y.pieces.first());
    let lost = match (p, q) {
        (Some(p), Some(q)) if p.node == q.node => q.raw > p.raw_end(),
        // Linha nova num elemento: o espaço ficou no fim da outra.
        (_, Some(q)) => q.raw > 0 || (b.top >= a.baseline && !unspaced(a, b)),
        _ => false,
    };
    if lost {
        " ".into()
    } else {
        String::new()
    }
}

/// O texto dos bytes `ranges` de cada nó, como aparece na tela.
pub fn selected_text(runs: &[TextRun], ranges: &rush_dom::NodeMap<(u32, u32)>) -> String {
    let mut out = String::new();
    let mut last: Option<&TextRun> = None;
    for r in runs {
        let mut part = String::new();
        for p in r.pieces() {
            let Some(&(a, b)) = ranges.get(&p.node) else {
                continue;
            };
            let (a, b) = (a.max(p.raw), b.min(p.raw_end()));
            if a >= b {
                continue;
            }
            for k in p.shown(a)..p.shown(b) {
                let k = k as usize;
                match r.text.get(k..) {
                    Some("") | None if k >= r.text.len() => part.push(' '),
                    Some(t) => part.extend(t.chars().next()),
                    None => {}
                }
            }
        }
        if part.is_empty() {
            continue;
        }
        if let Some(l) = last {
            out.push_str(&joint(l, r));
        }
        out.push_str(&part);
        last = Some(r);
    }
    out
}

/// Os textos da árvore que vêm do documento, com a origem de cada um. Os
/// lugares editáveis sem texto entram com o texto vazio.
pub fn document_runs(tree: &LayoutTree, m: &dyn TextMeasurer) -> Vec<TextRun> {
    let run = |t: &TextSource| {
        let list = if t.fixed { &tree.fixed } else { &tree.items };
        TextRun::new(
            list.get(t.index)?,
            m,
            Some(t.origin.clone()),
            t.clip,
            t.fixed,
        )
    };
    tree.texts.iter().filter_map(run).collect()
}

impl TextRun {
    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }
}

/// Posição de cursor/seleção dentro da sequência de [`TextRun`]s do documento.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub run_idx: usize,
    pub byte_idx: usize,
}

/// Extrai todos os trechos de texto não vazios de uma lista de exibição.
pub fn collect_text_runs(items: &[DisplayItem], m: &dyn TextMeasurer) -> Vec<TextRun> {
    items
        .iter()
        .filter_map(|d| TextRun::new(d, m, None, None, false))
        .filter(|r| !r.text.is_empty())
        .collect()
}

/// Encontra a fronteira de caractere em `run` mais próxima de `x`.
fn closest_char_boundary(run: &TextRun, x: f32, m: &dyn TextMeasurer) -> usize {
    if x <= run.x {
        return 0;
    }
    if x >= run.right() {
        return run.text.len();
    }
    let mut best_b = 0;
    let mut best_dist = (x - run.x).abs();
    for (b, ch) in run.text.char_indices() {
        let next = b + ch.len_utf8();
        let cx = run.x + m.advance(&run.text[..next], &run.font);
        let d = (x - cx).abs();
        if d < best_dist {
            best_dist = d;
            best_b = next;
        }
    }
    best_b
}

/// Mapeia uma coordenada do documento `(x, y)` para a posição de texto mais próxima
/// (útil durante o arraste com o mouse, inclusive fora das margens).
pub fn hit_test_text(runs: &[TextRun], x: f32, y: f32, m: &dyn TextMeasurer) -> Option<TextPos> {
    if runs.is_empty() {
        return None;
    }
    let dist_y = |r: &TextRun| -> f32 {
        if y < r.top {
            r.top - y
        } else if y > r.bottom() {
            y - r.bottom()
        } else {
            0.0
        }
    };
    let dist_x = |r: &TextRun| -> f32 {
        if x < r.x {
            r.x - x
        } else if x > r.right() {
            x - r.right()
        } else {
            0.0
        }
    };

    let min_dy = runs.iter().map(dist_y).fold(f32::INFINITY, f32::min);
    let mut best_idx = 0;
    let mut best_dx = f32::INFINITY;
    let mut best_dy = f32::INFINITY;
    for (i, r) in runs.iter().enumerate() {
        let dy = dist_y(r);
        if dy <= min_dy + 2.0 {
            let dx = dist_x(r);
            if dx < best_dx - 0.5 || ((dx - best_dx).abs() <= 0.5 && dy < best_dy) {
                best_dx = dx;
                best_dy = dy;
                best_idx = i;
            }
        }
    }
    let byte_idx = closest_char_boundary(&runs[best_idx], x, m);
    Some(TextPos {
        run_idx: best_idx,
        byte_idx,
    })
}

/// Mapeia `(x, y)` apenas se o ponto estiver diretamente sobre um trecho de texto.
pub fn hit_test_text_strict(
    runs: &[TextRun],
    x: f32,
    y: f32,
    m: &dyn TextMeasurer,
) -> Option<TextPos> {
    for (i, r) in runs.iter().enumerate() {
        if y >= r.top - 2.0 && y <= r.bottom() + 2.0 && x >= r.x - 2.0 && x <= r.right() + 2.0 {
            let byte_idx = closest_char_boundary(r, x, m);
            return Some(TextPos {
                run_idx: i,
                byte_idx,
            });
        }
    }
    None
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Retorna o intervalo `(início, fim)` da palavra sob `(x, y)` para seleção por duplo clique.
pub fn word_range_at(
    runs: &[TextRun],
    x: f32,
    y: f32,
    m: &dyn TextMeasurer,
) -> Option<(TextPos, TextPos)> {
    let pos = hit_test_text_strict(runs, x, y, m)?;
    let run = &runs[pos.run_idx];
    if run.text.is_empty() {
        return None;
    }

    // Descobre o caractere sob o cursor: se byte_idx está no fim ou entre um
    // caractere não-palavra e uma palavra, tenta o caractere à esquerda/direita.
    let target_b = if pos.byte_idx < run.text.len() {
        let ch = run.text[pos.byte_idx..].chars().next()?;
        if !is_word_char(ch) && pos.byte_idx > 0 {
            let prev = run.text[..pos.byte_idx].chars().next_back()?;
            if is_word_char(prev) {
                pos.byte_idx - prev.len_utf8()
            } else {
                pos.byte_idx
            }
        } else {
            pos.byte_idx
        }
    } else {
        let prev = run.text.chars().next_back()?;
        run.text.len() - prev.len_utf8()
    };

    let ch = run.text[target_b..].chars().next()?;
    if is_word_char(ch) {
        let mut start = target_b;
        while start > 0 {
            let Some(prev) = run.text[..start].chars().next_back() else {
                break;
            };
            if !is_word_char(prev) {
                break;
            }
            start -= prev.len_utf8();
        }
        let mut end = target_b + ch.len_utf8();
        while end < run.text.len() {
            let Some(next) = run.text[end..].chars().next() else {
                break;
            };
            if !is_word_char(next) {
                break;
            }
            end += next.len_utf8();
        }
        Some((
            TextPos {
                run_idx: pos.run_idx,
                byte_idx: start,
            },
            TextPos {
                run_idx: pos.run_idx,
                byte_idx: end,
            },
        ))
    } else if !ch.is_whitespace() {
        Some((
            TextPos {
                run_idx: pos.run_idx,
                byte_idx: target_b,
            },
            TextPos {
                run_idx: pos.run_idx,
                byte_idx: target_b + ch.len_utf8(),
            },
        ))
    } else {
        None
    }
}

/// Intervalo que cobre todo o texto da página (`Ctrl+A`).
pub fn select_all_range(runs: &[TextRun]) -> Option<(TextPos, TextPos)> {
    let last = runs.last()?;
    Some((
        TextPos {
            run_idx: 0,
            byte_idx: 0,
        },
        TextPos {
            run_idx: runs.len() - 1,
            byte_idx: last.text.len(),
        },
    ))
}

/// Extrai o texto selecionado entre `a` e `b` (em qualquer ordem).
pub fn extract_selected_text(runs: &[TextRun], a: TextPos, b: TextPos) -> String {
    if runs.is_empty() || a == b {
        return String::new();
    }
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let last_idx = end.run_idx.min(runs.len() - 1);
    if start.run_idx > last_idx {
        return String::new();
    }

    let mut out = String::new();
    for i in start.run_idx..=last_idx {
        let run = &runs[i];
        let from = if i == start.run_idx {
            start.byte_idx.min(run.text.len())
        } else {
            0
        };
        let to = if i == end.run_idx {
            end.byte_idx.min(run.text.len())
        } else {
            run.text.len()
        };
        if from > to {
            continue;
        }
        let slice = &run.text[from..to];
        if i > start.run_idx && !out.is_empty() && !slice.is_empty() {
            let gap = joint(&runs[i - 1], run);
            let ends_ws = out.chars().next_back().is_some_and(char::is_whitespace);
            let starts_ws = slice.chars().next().is_some_and(char::is_whitespace);
            if gap != " " || !(ends_ws || starts_ws) {
                out.push_str(&gap);
            }
        }
        out.push_str(slice);
        // Espaços que a linha não pinta (antes de um elemento, no fim dela).
        if i < end.run_idx && to == run.text.len() {
            let shown = run.pieces().last().map_or(0, |p| (p.at + p.len) as usize);
            out.extend(std::iter::repeat(' ').take(shown.saturating_sub(to)));
        }
    }
    out
}

/// Calcula os retângulos de destaque (em coordenadas do documento) para a seleção `a..b`.
pub fn selection_rects(
    runs: &[TextRun],
    a: TextPos,
    b: TextPos,
    m: &dyn TextMeasurer,
) -> Vec<Rect> {
    if runs.is_empty() || a == b {
        return Vec::new();
    }
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let last_idx = end.run_idx.min(runs.len() - 1);
    if start.run_idx > last_idx {
        return Vec::new();
    }

    let mut rects = Vec::new();
    for (i, run) in runs
        .iter()
        .enumerate()
        .take(last_idx + 1)
        .skip(start.run_idx)
    {
        let from = if i == start.run_idx {
            start.byte_idx.min(run.text.len())
        } else {
            0
        };
        let to = if i == end.run_idx {
            end.byte_idx.min(run.text.len())
        } else {
            run.text.len()
        };
        if from < to {
            let prefix_w = m.advance(&run.text[..from], &run.font);
            let sel_w = m.advance(&run.text[from..to], &run.font);
            if sel_w > 0.0 {
                rects.push(Rect::new(run.x + prefix_w, run.top, sel_w, run.height));
            }
        }
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_gfx::{Color, LineMetrics};

    struct Fixed;

    impl TextMeasurer for Fixed {
        fn advance(&self, text: &str, font: &FontSpec) -> f32 {
            text.chars().count() as f32 * (font.size * 0.5)
        }

        fn line_metrics(&self, font: &FontSpec) -> LineMetrics {
            LineMetrics {
                ascent: font.size * 0.8,
                descent: font.size * 0.2,
                line_gap: 0.0,
            }
        }
    }

    fn text_item(x: f32, baseline: f32, text: &str) -> DisplayItem {
        DisplayItem::Text {
            x,
            baseline,
            text: text.into(),
            font: FontSpec::new(16.0), // 8px per char, height 16px, top = baseline - 12.8
            color: Color::rgb(0, 0, 0),
        }
    }

    #[test]
    fn single_run_partial_selection_and_rects() {
        let items = vec![text_item(10.0, 20.0, "Hello world")];
        let runs = collect_text_runs(&items, &Fixed);
        assert_eq!(runs.len(), 1);

        // "Hello" is 5 chars = 40px (10..50). Space at 50..58. "world" at 58..98.
        // Click at x=26 (2 chars = "He", byte 2) and drag to x=74 (8 chars = "Hello wo", byte 8)
        let a = hit_test_text(&runs, 26.0, 15.0, &Fixed).unwrap();
        let b = hit_test_text(&runs, 74.0, 15.0, &Fixed).unwrap();
        assert_eq!(
            a,
            TextPos {
                run_idx: 0,
                byte_idx: 2
            }
        );
        assert_eq!(
            b,
            TextPos {
                run_idx: 0,
                byte_idx: 8
            }
        );

        assert_eq!(extract_selected_text(&runs, a, b), "llo wo");
        // Reverse order produces identical text and rects
        assert_eq!(extract_selected_text(&runs, b, a), "llo wo");

        let rects = selection_rects(&runs, a, b, &Fixed);
        assert_eq!(rects.len(), 1);
        assert!((rects[0].x - 26.0).abs() < 0.01);
        assert!((rects[0].w - 48.0).abs() < 0.01);
        assert!((rects[0].h - 16.0).abs() < 0.01);
    }

    #[test]
    fn multi_run_and_multiline_selection() {
        let items = vec![
            text_item(10.0, 20.0, "First"),
            text_item(58.0, 20.0, "line"), // gap of 8px between 10+40=50 and 58
            text_item(10.0, 40.0, "Second line"),
        ];
        let runs = collect_text_runs(&items, &Fixed);
        assert_eq!(runs.len(), 3);

        // From "st" in "First" (byte 3) to "Sec" in "Second line" (byte 3)
        let a = TextPos {
            run_idx: 0,
            byte_idx: 3,
        };
        let b = TextPos {
            run_idx: 2,
            byte_idx: 3,
        };
        assert_eq!(extract_selected_text(&runs, a, b), "st line\nSec");

        let rects = selection_rects(&runs, a, b, &Fixed);
        assert_eq!(rects.len(), 3);
        assert!((rects[0].x - 34.0).abs() < 0.01);
        assert!((rects[0].w - 16.0).abs() < 0.01);
        assert!((rects[1].x - 58.0).abs() < 0.01);
        assert!((rects[1].w - 32.0).abs() < 0.01);
        assert!((rects[2].x - 10.0).abs() < 0.01);
        assert!((rects[2].w - 24.0).abs() < 0.01);
    }

    #[test]
    fn double_click_selects_word() {
        let items = vec![text_item(10.0, 20.0, "alpha beta_2 gamma")];
        let runs = collect_text_runs(&items, &Fixed);

        // "beta_2" starts at char 6 (10 + 48 = 58) and ends at char 12 (10 + 96 = 106)
        let (a, b) = word_range_at(&runs, 70.0, 15.0, &Fixed).unwrap();
        assert_eq!(extract_selected_text(&runs, a, b), "beta_2");

        // Double-click on empty space returns None
        assert!(word_range_at(&runs, 300.0, 300.0, &Fixed).is_none());
    }
}
