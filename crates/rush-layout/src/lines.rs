//! Quebra de linhas do contexto de formatação inline.

use std::mem;

use crate::Mark;
use rush_gfx::{FontSpec, TextMeasurer};
use rush_style::ComputedStyle;

/// Caixa inline atômica (inline-block, imagem, controle) já diagramada em
/// (0, 0): seus itens ocupam o intervalo `from..to` da lista em construção.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Atomic {
    pub w: f32,
    pub h: f32,
    pub from: Mark,
    pub to: Mark,
}

pub(crate) enum FragKind<'a> {
    Text {
        text: String,
        s: &'a ComputedStyle,
        link: Option<u32>,
        bg: bool,
    },
    Atomic {
        idx: usize,
        link: Option<u32>,
    },
}

/// Pedaço posicionado numa linha (x relativo ao início da linha).
pub(crate) struct Frag<'a> {
    pub x: f32,
    pub w: f32,
    pub kind: FragKind<'a>,
}

pub(crate) struct Lines<'a> {
    m: &'a dyn TextMeasurer,
    w: f32,
    /// Larguras das primeiras linhas, quando diferem de `w` (flutuantes).
    widths: Vec<f32>,
    done: Vec<Vec<Frag<'a>>>,
    cur: Vec<Frag<'a>>,
    x: f32,
    /// Largura do espaço pendente antes da próxima palavra (0 = nenhum).
    space: f32,
}

impl<'a> Lines<'a> {
    pub fn new(m: &'a dyn TextMeasurer, w: f32) -> Self {
        Self {
            m,
            w,
            widths: Vec::new(),
            done: Vec::new(),
            cur: Vec::new(),
            x: 0.0,
            space: 0.0,
        }
    }

    pub fn set_widths(&mut self, widths: &[f32]) {
        self.widths = widths.to_vec();
    }

    /// Largura da linha em construção.
    fn width(&self) -> f32 {
        self.widths.get(self.done.len()).copied().unwrap_or(self.w)
    }

    pub fn newline(&mut self) {
        let line = mem::take(&mut self.cur);
        self.done.push(line);
        self.x = 0.0;
        self.space = 0.0;
    }

    /// Espaço colapsável: ignorado no início da linha.
    pub fn space(&mut self, _s: &ComputedStyle, font: &FontSpec) {
        if !self.cur.is_empty() {
            self.space = self.m.advance(" ", font);
        }
    }

    /// Avanço fixo que não colapsa nem quebra linha sozinho (bordas de inline).
    pub fn gap(&mut self, w: f32) {
        if self.cur.is_empty() {
            self.x += w;
        } else {
            self.x += self.space + w;
            self.space = 0.0;
        }
    }

    /// Espaço preservado (`pre-wrap`): acumula, inclusive no início da linha.
    pub fn add_space_force(&mut self, _s: &ComputedStyle, font: &FontSpec) {
        let w = self.m.advance(" ", font);
        if self.cur.is_empty() {
            self.x += w;
        } else {
            self.space += w;
        }
    }

    pub fn word(
        &mut self,
        word: &str,
        s: &'a ComputedStyle,
        font: &FontSpec,
        link: Option<u32>,
        bg: bool,
        wraps: bool,
    ) {
        let ww = self.m.advance(word, font);
        let mut sp = if self.cur.is_empty() { 0.0 } else { self.space };
        if wraps && !self.cur.is_empty() && self.x + sp + ww > self.width() + 0.01 {
            self.newline();
            sp = 0.0;
        }
        let lw = self.width();
        let inh = s.inh();
        let may_split = inh.overflow_wrap != 0 || inh.word_break == 1;
        if wraps
            && may_split
            && self.cur.is_empty()
            && ww > lw + 0.01
            && lw > 0.0
            && word.chars().nth(1).is_some()
        {
            // Palavra maior que a linha com `overflow-wrap: break-word`/
            // `anywhere` (URLs longas): quebra por caractere. Sem ele, a
            // palavra transborda, como nos outros navegadores.
            let mut chunk = String::new();
            let mut cw = 0.0;
            let mut buf = [0u8; 4];
            for ch in word.chars() {
                let w1 = self.m.advance(ch.encode_utf8(&mut buf), font);
                if cw + w1 > self.width() + 0.01 && !chunk.is_empty() {
                    self.place(&chunk, cw, 0.0, s, link, bg);
                    self.newline();
                    chunk.clear();
                    cw = 0.0;
                }
                chunk.push(ch);
                cw += w1;
            }
            if !chunk.is_empty() {
                self.place(&chunk, cw, 0.0, s, link, bg);
            }
            return;
        }
        self.place(word, ww, sp, s, link, bg);
    }

    fn place(
        &mut self,
        word: &str,
        ww: f32,
        sp: f32,
        s: &'a ComputedStyle,
        link: Option<u32>,
        bg: bool,
    ) {
        let start = self.x + sp;
        if let Some(last) = self.cur.last_mut() {
            let contiguous = (last.x + last.w - self.x).abs() < 0.01;
            if let FragKind::Text {
                text,
                s: ls,
                link: ll,
                bg: lbg,
            } = &mut last.kind
            {
                if contiguous && std::ptr::eq(*ls, s) && *ll == link && *lbg == bg {
                    if sp > 0.0 {
                        text.push(' ');
                    }
                    text.push_str(word);
                    last.w = start + ww - last.x;
                    self.x = start + ww;
                    self.space = 0.0;
                    return;
                }
            }
        }
        self.cur.push(Frag {
            x: start,
            w: ww,
            kind: FragKind::Text {
                text: word.to_owned(),
                s,
                link,
                bg,
            },
        });
        self.x = start + ww;
        self.space = 0.0;
    }

    pub fn add_atomic(&mut self, idx: usize, w: f32, link: Option<u32>, wraps: bool) {
        let mut sp = if self.cur.is_empty() { 0.0 } else { self.space };
        if wraps && !self.cur.is_empty() && self.x + sp + w > self.width() + 0.01 {
            self.newline();
            sp = 0.0;
        }
        self.cur.push(Frag {
            x: self.x + sp,
            w,
            kind: FragKind::Atomic { idx, link },
        });
        self.x += sp + w;
        self.space = 0.0;
    }

    pub fn finish(mut self) -> Vec<Vec<Frag<'a>>> {
        if !self.cur.is_empty() {
            let line = mem::take(&mut self.cur);
            self.done.push(line);
        }
        self.done
    }
}
