//! Contexto de formatação inline: caixas inline de verdade (fundo, borda,
//! padding, `position: relative`), linhas com `vertical-align`, blocos dentro
//! de elementos inline, flutuantes na linha em que aparecem, justificação,
//! reticências e reordenação bidirecional.
//!
//! O trecho vira uma lista de peças ([`Tok`]); [`Run::scan`] acha o fim de
//! cada linha voltando à última oportunidade de quebra, e só então os
//! pedaços ([`Frag`]) da linha são montados e pintados.

use std::borrow::Cow;
use std::rc::Rc;

use super::*;

/// Folga para erros de arredondamento entre a medida "max-content" e a soma
/// das palavras.
const EPS: f32 = 0.05;

/// Caixa inline atômica (inline-block, imagem, controle) ou flutuante já
/// diagramada em (0, 0): seus itens ocupam `from..to` da lista em construção.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Atomic {
    /// Largura e altura da caixa de margem.
    pub w: f32,
    pub h: f32,
    /// Do topo da caixa de margem à linha de base (`None`: a borda de baixo).
    pub base: Option<f32>,
    pub valign: VAlign,
    /// Altura de linha do elemento (base da `%` de `vertical-align`).
    pub lh: f32,
    pub from: Mark,
    pub to: Mark,
    pub node: NodeId,
}

/// Elemento inline aberto (o índice 0 é o próprio bloco contêiner).
struct IBox<'a> {
    node: NodeId,
    s: &'a ComputedStyle,
    parent: u32,
    key: Key,
    box_key: Key,
    ctx: u32,
    layer: u32,
    /// Deslocamento de `position: relative`, somado ao dos ancestrais.
    rel: (f32, f32),
    href: Option<(Box<str>, bool)>,
    /// Margem e borda + padding de cada lado (esquerda, direita).
    margin: [f32; 2],
    edge: [f32; 2],
    /// Padding de cima e de baixo.
    vpad: [f32; 2],
    /// Ascendente e descendente da fonte (área de conteúdo).
    asc: f32,
    desc: f32,
    /// O mesmo com a entrelinha.
    above: f32,
    below: f32,
    /// Linha de base em relação à da caixa raiz do alinhamento (para baixo).
    off: f32,
    /// Raiz do alinhamento: 0, ou a própria caixa com `top`/`bottom`.
    aroot: u32,
    /// Absolutos pendentes criados dentro da caixa.
    pend: (usize, usize),
    /// Do primeiro ao último pedaço pintado (padding box).
    area: Option<Rect>,
}

struct TextEnt<'a> {
    text: Cow<'a, str>,
    s: &'a ComputedStyle,
    ib: u32,
    font: FontSpec,
    space: f32,
    node: NodeId,
    /// Onde o texto mostrado deixa de acompanhar o do documento, byte a byte
    /// (tabulações, `ß` em maiúsculas): (byte mostrado, byte no documento).
    /// Vazio = iguais.
    map: Vec<(u32, u32)>,
}

impl TextEnt<'_> {
    /// Pedaços de origem do texto mostrado em `a..b`, que na linha começa no
    /// byte `at`.
    fn pieces(&self, a: u32, b: u32, at: u32, out: &mut Vec<TextPiece>) {
        if self.map.is_empty() {
            return add_piece(out, self.node, at, b - a, a, b - a);
        }
        let mut i = self.map.partition_point(|m| m.0 <= a).max(1) - 1;
        let mut p = a;
        while p < b && i < self.map.len() {
            let (t, r) = self.map[i];
            let next = self.map.get(i + 1);
            let end = next.map_or(b, |n| n.0.min(b));
            // Entre dois marcos com o mesmo tamanho dos dois lados o passo é
            // igual; senão o trecho todo vale por um sinal só.
            if next.map_or(true, |n| n.0 - t == n.1 - r) {
                add_piece(out, self.node, at + p - a, end - p, r + p - t, end - p);
            } else if end > p {
                let raw = next.map_or(0, |n| n.1 - r);
                add_piece(out, self.node, at + p - a, end - p, r, raw);
            }
            p = end;
            i += 1;
        }
    }

    /// Byte do documento em que está o byte mostrado `a`.
    fn raw(&self, a: u32) -> u32 {
        match self.map.partition_point(|m| m.0 <= a) {
            0 => a,
            i => {
                let (t, r) = self.map[i - 1];
                let end = self.map.get(i).map_or(u32::MAX, |n| n.1);
                (r + a - t).min(end)
            }
        }
    }
}

fn add_piece(out: &mut Vec<TextPiece>, node: NodeId, at: u32, len: u32, raw: u32, raw_len: u32) {
    if let Some(l) = out.last_mut() {
        let next = l.node == node && l.at + l.len == at && l.raw + l.raw_len == raw;
        if next && l.len == l.raw_len && len == raw_len {
            l.len += len;
            l.raw_len += len;
            return;
        }
    }
    out.push(TextPiece {
        node,
        at,
        len,
        raw,
        raw_len,
    });
}

/// Marcos de `shown` contra `raw`, quando a transformação mudou tamanhos.
fn char_map(raw: &str, shown: &str) -> Vec<(u32, u32)> {
    let mut map = Vec::new();
    if raw.len() == shown.len() {
        return map;
    }
    // Uma letra pode virar duas (`ß` → `SS`).
    let grew = raw.chars().count() < shown.chars().count();
    let mut s = shown.char_indices();
    for (r, ch) in raw.char_indices() {
        let Some((t, _)) = s.next() else { break };
        map.push((t as u32, r as u32));
        if grew {
            for _ in 1..ch.to_uppercase().count() {
                s.next();
            }
        }
    }
    map.push((shown.len() as u32, raw.len() as u32));
    map
}

#[derive(Clone, Copy, Debug)]
enum Tok {
    /// Trecho sem oportunidade de quebra: bytes `a..b` do texto `t`.
    Word {
        t: u32,
        a: u32,
        b: u32,
        w: f32,
    },
    /// Os espaços em `a..b`; `keep`: preservados (`pre-wrap`), senão um só.
    Space {
        t: u32,
        a: u32,
        b: u32,
        w: f32,
        keep: bool,
    },
    Open(u32),
    Close(u32),
    Atomic {
        i: u32,
        ib: u32,
    },
    /// Quebra obrigatória: o `<br>`, ou o texto e o byte dele no documento.
    Break {
        node: NodeId,
        raw: u32,
        ib: u32,
    },
    Float(u32),
    Abs(u32),
    Block {
        node: NodeId,
        ib: u32,
    },
}

enum FragKind<'a> {
    Text {
        text: String,
        s: &'a ComputedStyle,
        /// De onde veio o texto. Pode passar do fim dele: são os espaços que
        /// a linha não pinta.
        src: Vec<TextPiece>,
    },
    Atomic(u32),
    Open,
    Close,
    Abs(u32),
}

/// Pedaço posicionado numa linha (x relativo ao início da linha).
struct Frag<'a> {
    x: f32,
    w: f32,
    ib: u32,
    kind: FragKind<'a>,
}

impl Frag<'_> {
    fn is_text(&self) -> bool {
        matches!(self.kind, FragKind::Text { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stop {
    /// Quebra por falta de espaço.
    Soft,
    /// `<br>`, quebra preservada ou fim do trecho.
    Hard,
    /// Bloco no meio do trecho.
    Block,
    /// Flutuante na peça `.0`, com a linha já em `.1` px.
    Float(usize, f32),
}

struct FloatSpec {
    a: Atomic,
    left: bool,
    clear: Clear,
}

/// Extensão horizontal de uma caixa inline numa linha.
#[derive(Clone, Copy)]
struct Span {
    ib: u32,
    x0: f32,
    x1: f32,
    first: bool,
    last: bool,
}

/// Larguras das palavras já medidas no cálculo das larguras intrínsecas,
/// por texto e estilo: a diagramação do mesmo texto não mede de novo.
pub(crate) type WordWidths = RefCell<HashMap<(*const u8, *const ComputedStyle), Rc<[f32]>>>;

/// Um trecho inline em preparação.
#[derive(Default)]
struct Run<'a> {
    boxes: Vec<IBox<'a>>,
    texts: Vec<TextEnt<'a>>,
    toks: Vec<Tok>,
    /// Oportunidades de quebra, como posições em `toks` (viram `can`).
    opps: Vec<usize>,
    /// `can[i]`: a linha pode quebrar antes da peça `i`.
    can: Vec<bool>,
    atomics: Vec<Atomic>,
    floats: Vec<FloatSpec>,
    /// Flutuantes já posicionados (por peça).
    placed: Vec<bool>,
    /// A última peça visível foi um espaço (colapsa com o próximo).
    after_space: bool,
    /// Último caractere, para decidir a quebra entre elementos.
    prev: Option<char>,
    /// Coluna atual do texto preservado (tabulações).
    col: usize,
    /// Larguras conhecidas do texto atual e a próxima a usar.
    known: Option<(Rc<[f32]>, usize)>,
    /// Só mede (larguras intrínsecas): guarda as larguras para depois.
    measuring: bool,
    fresh: Vec<f32>,
}

/// Onde o trecho terminou.
pub(crate) struct RunEnd {
    /// Fundo da última linha ou bloco (o `y` de entrada se nada ocupou altura).
    pub y: f32,
    /// Margem ainda pendente (para colapsar com o que vem depois).
    pub pending: f32,
}

/// Linha montada, em coordenadas relativas.
struct Line<'a> {
    frags: Vec<Frag<'a>>,
    w: f32,
    /// Caixas já abertas quando a linha começa.
    open: Vec<u32>,
}

/// Palavra latina comum (letras e dígitos, com pontuação só nas pontas): a
/// UAX #14 nunca a divide, e reconhecê-la é bem mais barato que rodá-la.
fn never_breaks(word: &str) -> bool {
    let open = |c: char| matches!(c, '(' | '[' | '"' | '\'');
    let close = |c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '"' | '\''
        )
    };
    let letter =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, 'À'..='\u{24F}' if c != '×' && c != '÷');
    let rest = word.trim_start_matches(open).trim_start_matches(letter);
    rest.chars().all(close)
}

fn unicode_break(a: char, b: char, opts: &rush_unicode::linebreak::Options) -> bool {
    if a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric() {
        return false;
    }
    rush_unicode::linebreak::breaks(&[a, b], opts)
        .get(1)
        .is_some_and(|b| *b != rush_unicode::linebreak::Break::None)
}

pub(crate) fn break_options(s: &ComputedStyle) -> rush_unicode::linebreak::Options {
    use rush_unicode::linebreak::{Options, Strictness, WordBreak};
    let inh = s.inh();
    Options {
        strictness: match inh.line_break {
            1 => Strictness::Strict,
            2 => Strictness::Loose,
            3 => Strictness::Anywhere,
            _ => Strictness::Normal,
        },
        word_break: match inh.word_break {
            1 => WordBreak::BreakAll,
            2 => WordBreak::KeepAll,
            _ => WordBreak::Normal,
        },
        css: true,
    }
}

impl<'a> Run<'a> {
    fn opp(&mut self) {
        self.opps.push(self.toks.len());
    }

    fn text(
        &mut self,
        m: &dyn TextMeasurer,
        words: &WordWidths,
        // Nó de origem e onde o texto começa nele (`::first-letter` corta o
        // nó em pedaços).
        (node, base): (NodeId, u32),
        raw: &'a str,
        s: &'a ComputedStyle,
        ib: u32,
    ) {
        let key = (raw.as_ptr(), s as *const ComputedStyle);
        self.known = words.borrow().get(&key).map(|v| (v.clone(), 0));
        self.fresh.clear();
        let font = s.font();
        let t = self.texts.len() as u32;
        let ws = s.white_space;
        self.texts.push(TextEnt {
            text: crate::transform_text(raw, s.text_transform),
            s,
            ib,
            font,
            space: m.advance(" ", &font),
            node,
            map: Vec::new(),
        });
        {
            let e = &mut self.texts[t as usize];
            if let Cow::Owned(shown) = &e.text {
                e.map = char_map(raw, shown);
            }
            if base != 0 {
                if e.map.is_empty() {
                    e.map.push((0, 0));
                }
                e.map.iter_mut().for_each(|m| m.1 += base);
            }
        }
        if matches!(ws, WhiteSpace::Pre | WhiteSpace::PreWrap) {
            // Tabulações viram espaços até a próxima parada.
            let e = &mut self.texts[t as usize];
            if e.text.contains(['\t', '\r']) {
                let tab = s.inh().tab_size.unwrap_or(8.0).max(1.0) as usize;
                let mut out = String::with_capacity(e.text.len() + 16);
                let mut col = self.col;
                let mut map = vec![(0, base)];
                for (i, c) in e.text.char_indices() {
                    if matches!(c, '\t' | '\r') {
                        map.push((out.len() as u32, e.raw(i as u32)));
                    }
                    match c {
                        '\t' => {
                            let n = tab - col % tab;
                            out.extend(std::iter::repeat(' ').take(n));
                            col += n;
                            map.push((out.len() as u32, e.raw(i as u32 + 1)));
                        }
                        '\r' => map.push((out.len() as u32, e.raw(i as u32 + 1))),
                        '\n' => {
                            out.push(c);
                            col = 0;
                        }
                        c => {
                            out.push(c);
                            col += 1;
                        }
                    }
                }
                e.text = out.into();
                e.map = map;
            }
        }
        // O texto sai da tabela enquanto as peças entram.
        let text = std::mem::take(&mut self.texts[t as usize].text);
        let space = self.texts[t as usize].space;
        let wraps = ws.wraps();
        let mut i = 0;
        let bytes = text.as_bytes();
        while i < bytes.len() {
            let c = bytes[i];
            let start = i;
            if c == b'\n' && ws.keeps_newlines() {
                let raw = self.texts[t as usize].raw(i as u32);
                self.hard(Tok::Break { node, raw, ib });
                i += 1;
            } else if ws.collapses_spaces() && c.is_ascii_whitespace() {
                while i < bytes.len()
                    && bytes[i].is_ascii_whitespace()
                    && !(bytes[i] == b'\n' && ws.keeps_newlines())
                {
                    i += 1;
                }
                if !self.after_space {
                    self.push(Tok::Space {
                        t,
                        a: start as u32,
                        b: i as u32,
                        w: space,
                        keep: false,
                    });
                    self.after_space = true;
                    self.prev = None;
                }
                if wraps {
                    self.opp();
                }
            } else if ws == WhiteSpace::PreWrap && c == b' ' {
                while i < bytes.len() && bytes[i] == b' ' {
                    i += 1;
                }
                let n = (i - start) as u32;
                self.col += n as usize;
                self.push(Tok::Space {
                    t,
                    a: start as u32,
                    b: i as u32,
                    w: space * n as f32,
                    keep: true,
                });
                self.after_space = false;
                self.prev = None;
                self.opp();
            } else {
                while i < bytes.len()
                    && match ws {
                        WhiteSpace::Pre => bytes[i] != b'\n',
                        WhiteSpace::PreWrap => !matches!(bytes[i], b'\n' | b' '),
                        _ => !bytes[i].is_ascii_whitespace(),
                    }
                {
                    i += 1;
                }
                self.word(m, &text, t, start, i, s, &font, wraps);
                self.after_space = false;
            }
        }
        self.texts[t as usize].text = text;
        if self.measuring && self.known.is_none() {
            words.borrow_mut().insert(key, self.fresh.as_slice().into());
        }
    }

    /// Largura do próximo pedaço do texto atual.
    fn word_w(&mut self, m: &dyn TextMeasurer, piece: &str, font: &FontSpec) -> f32 {
        if let Some((v, i)) = &mut self.known {
            if let Some(w) = v.get(*i) {
                *i += 1;
                return *w;
            }
        }
        let w = m.advance(piece, font);
        if self.measuring {
            self.fresh.push(w);
        }
        w
    }

    /// Palavra `text[a..b]`, dividida nas oportunidades Unicode (UAX #14)
    /// conforme `word-break` e `line-break`.
    #[allow(clippy::too_many_arguments)]
    fn word(
        &mut self,
        m: &dyn TextMeasurer,
        text: &str,
        t: u32,
        a: usize,
        b: usize,
        s: &ComputedStyle,
        font: &FontSpec,
        wraps: bool,
    ) {
        let word = &text[a..b];
        let push = |run: &mut Self, a: usize, b: usize| {
            let w = run.word_w(m, &text[a..b], font);
            run.push(Tok::Word {
                t,
                a: a as u32,
                b: b as u32,
                w,
            });
        };
        self.col += word.chars().count();
        if !wraps {
            push(self, a, b);
            self.prev = word.chars().next_back();
            return;
        }
        let opts = break_options(s);
        if let (Some(p), Some(f)) = (self.prev, word.chars().next()) {
            if unicode_break(p, f, &opts) {
                self.opp();
            }
        }
        self.prev = word.chars().next_back();
        let anywhere = s.inh().line_break == 3;
        if !anywhere
            && opts.word_break != rush_unicode::linebreak::WordBreak::BreakAll
            && never_breaks(word)
        {
            push(self, a, b);
            return;
        }
        let chars: Vec<char> = word.chars().collect();
        let br = rush_unicode::linebreak::breaks(&chars, &opts);
        let mut from = a;
        let mut at = a;
        for (i, ch) in chars.iter().enumerate() {
            let mark = || {
                matches!(
                    rush_unicode::general_category(*ch),
                    rush_unicode::GeneralCategory::Mn | rush_unicode::GeneralCategory::Mc
                )
            };
            let k = br.get(i).copied();
            let hard = k == Some(rush_unicode::linebreak::Break::Mandatory);
            let allowed =
                hard || k == Some(rush_unicode::linebreak::Break::Allowed) || (anywhere && !mark());
            if i > 0 && allowed {
                push(self, from, at);
                if hard {
                    let (node, ib) = {
                        let e = &self.texts[t as usize];
                        (e.node, e.ib)
                    };
                    let raw = self.texts[t as usize].raw(at as u32);
                    self.push(Tok::Break { node, raw, ib });
                } else {
                    self.opp();
                }
                from = at;
            }
            at += ch.len_utf8();
        }
        push(self, from, b);
    }

    fn push(&mut self, t: Tok) {
        self.toks.push(t);
    }

    /// Peça que encerra a linha: o que vem depois recomeça do zero.
    fn hard(&mut self, t: Tok) {
        self.push(t);
        self.after_space = true;
        self.prev = None;
        self.col = 0;
    }

    /// O espaço `t` permite quebra?
    fn texts_wrap(&self, t: &Tok) -> bool {
        match t {
            Tok::Space { t, .. } => self.texts[*t as usize].s.white_space.wraps(),
            _ => false,
        }
    }

    /// Caixa atômica: quebra permitida em volta, salvo antes de pontuação.
    fn atomic(&mut self, a: Atomic, ib: u32, wraps: bool, opts: &ComputedStyle) {
        if wraps {
            let ok = match self.prev {
                Some(p) => unicode_break(p, '\u{FFFC}', &break_options(opts)),
                None => true,
            };
            if ok {
                self.opp();
            }
        }
        self.push(Tok::Atomic {
            i: self.atomics.len() as u32,
            ib,
        });
        self.atomics.push(a);
        self.after_space = false;
        self.prev = Some('\u{FFFC}');
        self.col += 1;
    }

    /// Fecha a lista de peças: oportunidades depois dos fechamentos e antes
    /// das aberturas (a borda de um elemento acompanha o conteúdo dele).
    fn seal(&mut self) {
        let n = self.toks.len();
        self.can = vec![false; n + 1];
        self.placed = vec![false; n];
        for &p in &self.opps {
            let mut p = p;
            while p > 0 && matches!(self.toks[p - 1], Tok::Open(_)) {
                p -= 1;
            }
            while p < n && matches!(self.toks[p], Tok::Close(_)) {
                p += 1;
            }
            self.can[p] = true;
        }
    }

    fn edge(&self, ib: u32, side: usize) -> f32 {
        let b = &self.boxes[ib as usize];
        // Lado 0 é onde a caixa abre: à direita em `rtl`.
        let side = if b.s.inh().rtl { 1 - side } else { side };
        b.margin[side] + b.edge[side]
    }

    /// Acha o fim da linha que começa na peça `i`: (fim, motivo, largura).
    fn scan(&mut self, m: &dyn TextMeasurer, i: usize, avail: f32) -> (usize, Stop, f32) {
        let mut x = 0.0f32;
        // Largura até a última peça visível.
        let mut solid = 0.0f32;
        let mut content = false;
        let mut opp: Option<(usize, f32)> = None;
        let mut j = i;
        while j < self.toks.len() {
            if self.can[j] && content {
                opp = Some((j, solid));
            }
            let (w, text) = match self.toks[j] {
                Tok::Space { w, keep, .. } => {
                    if content || keep {
                        x += w;
                        content |= keep;
                    }
                    j += 1;
                    continue;
                }
                Tok::Open(b) => {
                    x += self.edge(b, 0);
                    j += 1;
                    continue;
                }
                Tok::Abs(_) => {
                    j += 1;
                    continue;
                }
                Tok::Float(_) => {
                    if !self.placed[j] {
                        return (j, Stop::Float(j, solid), solid);
                    }
                    j += 1;
                    continue;
                }
                Tok::Break { .. } => return (j + 1, Stop::Hard, solid),
                Tok::Block { .. } => return (j, Stop::Block, solid),
                Tok::Close(b) => (self.edge(b, 1), None),
                Tok::Atomic { i, .. } => (self.atomics[i as usize].w, None),
                Tok::Word { t, a, b, w } => (w, Some((t, a, b))),
            };
            if x + w > avail + EPS && w > 0.0 {
                if let Some((p, sw)) = opp {
                    return (p, Stop::Soft, sw);
                }
                // Palavra maior que a linha com `overflow-wrap`: quebra por
                // caractere. Sem ele, transborda, como nos navegadores.
                if let Some((t, a, b)) = text {
                    let e = &self.texts[t as usize];
                    let inh = e.s.inh();
                    let may = e.s.white_space.wraps()
                        && (inh.overflow_wrap != 0 || inh.word_break == 1)
                        && avail > 0.0;
                    let word = &e.text[a as usize..b as usize];
                    let mut cw = 0.0;
                    let mut cut = 0;
                    let mut buf = [0u8; 4];
                    if may {
                        for (k, ch) in word.char_indices() {
                            let w1 = m.advance(ch.encode_utf8(&mut buf), &e.font);
                            if x + cw + w1 > avail + EPS && (k > 0 || content) {
                                break;
                            }
                            cw += w1;
                            cut = k + ch.len_utf8();
                        }
                    }
                    if may && cut < word.len() {
                        if cut == 0 {
                            return (j, Stop::Soft, solid);
                        }
                        let mid = a + cut as u32;
                        let rest = m.advance(&e.text[mid as usize..b as usize], &e.font);
                        self.toks[j] = Tok::Word {
                            t,
                            a,
                            b: mid,
                            w: cw,
                        };
                        self.toks.insert(
                            j + 1,
                            Tok::Word {
                                t,
                                a: mid,
                                b,
                                w: rest,
                            },
                        );
                        self.can.insert(j + 1, true);
                        self.placed.insert(j + 1, false);
                        return (j + 1, Stop::Soft, x + cw);
                    }
                }
            }
            x += w;
            if text.is_some() || matches!(self.toks[j], Tok::Atomic { .. }) {
                content = true;
            }
            solid = x;
            j += 1;
        }
        (j, Stop::Hard, solid)
    }

    /// Monta os pedaços das peças `i..end`; `extra` é somado a cada espaço
    /// entre palavras (`text-align: justify`).
    fn build(&self, i: usize, end: usize, extra: f32) -> (Vec<Frag<'a>>, f32, usize) {
        let mut out: Vec<Frag<'a>> = Vec::new();
        let last = (i..end)
            .rev()
            .find(|&j| matches!(self.toks[j], Tok::Word { .. } | Tok::Atomic { .. }));
        let mut x = 0.0f32;
        let mut content = false;
        let mut spaces = 0;
        // Texto do último pedaço (para juntar palavras e espaços) e os
        // espaços à espera da próxima palavra.
        let mut cur: Option<u32> = None;
        let mut gap = 0u32;
        // Espaços já anotados na origem depois do último texto.
        let mut over = 0u32;
        let bare = |s, ib| Frag {
            x: 0.0,
            w: 0.0,
            ib,
            kind: FragKind::Text {
                text: String::new(),
                s,
                src: Vec::new(),
            },
        };
        // Nós de texto vizinhos do mesmo elemento formam um pedaço só.
        let same = |cur: Option<u32>, t: u32| {
            cur.is_some_and(|c| {
                let (a, b) = (&self.texts[c as usize], &self.texts[t as usize]);
                c == t || (a.ib == b.ib && std::ptr::eq(a.s, b.s))
            })
        };
        for j in i..end {
            match self.toks[j] {
                Tok::Space { t, a, b, w, keep } => {
                    let e = &self.texts[t as usize];
                    let n = if keep { b - a } else { 1 };
                    let tail = last.map_or(true, |l| j > l);
                    if keep && !matches!(out.last(), Some(f) if f.is_text()) {
                        // Só espaços: a linha existe mesmo assim.
                        out.push(Frag {
                            x,
                            ..bare(e.s, e.ib)
                        });
                        cur = Some(t);
                        (gap, over) = (0, 0);
                    }
                    if keep || (content && !tail) {
                        if let Some(FragKind::Text { text, src, .. }) =
                            out.last_mut().map(|f| &mut f.kind)
                        {
                            let at = text.len() as u32 + over;
                            if keep {
                                e.pieces(a, b, at, src);
                            } else {
                                let (ra, rb) = (e.raw(a), e.raw(b));
                                add_piece(src, e.node, at, 1, ra, rb - ra);
                            }
                            over += n;
                        }
                    }
                    if !(content || keep) || tail {
                        continue;
                    }
                    if content && !keep {
                        spaces += 1;
                    }
                    if same(cur, t) && extra == 0.0 {
                        gap += n;
                    } else {
                        cur = None;
                    }
                    x += w + if content && !keep { extra } else { 0.0 };
                    content |= keep;
                }
                Tok::Word { t, a, b, w } => {
                    let e = &self.texts[t as usize];
                    let word = &e.text[a as usize..b as usize];
                    match out.last_mut() {
                        Some(Frag {
                            x: fx,
                            w: fw,
                            kind: FragKind::Text { text, src, .. },
                            ..
                        }) if same(cur, t) => {
                            text.extend(std::iter::repeat(' ').take(gap as usize));
                            e.pieces(a, b, text.len() as u32, src);
                            text.push_str(word);
                            *fw = x + w - *fx;
                        }
                        _ => {
                            let mut src = Vec::with_capacity(1);
                            e.pieces(a, b, 0, &mut src);
                            out.push(Frag {
                                x,
                                w,
                                ib: e.ib,
                                kind: FragKind::Text {
                                    text: word.to_owned(),
                                    s: e.s,
                                    src,
                                },
                            });
                        }
                    }
                    cur = Some(t);
                    (gap, over) = (0, 0);
                    x += w;
                    content = true;
                }
                Tok::Atomic { i, ib } => {
                    let w = self.atomics[i as usize].w;
                    out.push(Frag {
                        x,
                        w,
                        ib,
                        kind: FragKind::Atomic(i),
                    });
                    x += w;
                    content = true;
                    cur = None;
                }
                Tok::Open(b) | Tok::Close(b) => {
                    let open = matches!(self.toks[j], Tok::Open(_));
                    let w = self.edge(b, usize::from(!open));
                    out.push(Frag {
                        x,
                        w,
                        ib: b,
                        kind: if open {
                            FragKind::Open
                        } else {
                            FragKind::Close
                        },
                    });
                    x += w;
                    cur = None;
                }
                Tok::Abs(p) => out.push(Frag {
                    x,
                    w: 0.0,
                    ib: 0,
                    kind: FragKind::Abs(p),
                }),
                Tok::Break { node, raw, ib } => {
                    // Onde o cursor fica numa linha vazia.
                    let s = self.boxes[ib as usize].s;
                    if s.inh().editable {
                        let mut f = Frag { x, ..bare(s, ib) };
                        if let FragKind::Text { src, .. } = &mut f.kind {
                            add_piece(src, node, 0, 0, raw, 0);
                        }
                        out.push(f);
                    }
                }
                Tok::Float(_) | Tok::Block { .. } => {}
            }
        }
        (out, x, spaces)
    }

    /// Linha de base das caixas em relação à raiz do alinhamento delas.
    fn align_boxes(&mut self, m: &dyn TextMeasurer) {
        for i in 1..self.boxes.len() {
            let (above, below, lh) = {
                let b = &self.boxes[i];
                (b.above, b.below, b.above + b.below)
            };
            let p = self.boxes[i].parent;
            let v = self.boxes[i].s.valign;
            let (off, own) = self.shift(m, p, v, above, below, lh);
            let b = &self.boxes[p as usize];
            let (po, pr) = (b.off, b.aroot);
            let b = &mut self.boxes[i];
            (b.off, b.aroot) = if own { (0.0, i as u32) } else { (po + off, pr) };
        }
    }

    /// Deslocamento da linha de base de uma caixa filha de `p` (para baixo);
    /// `true` para `top`/`bottom`, alinhadas à linha e não à base.
    fn shift(
        &self,
        m: &dyn TextMeasurer,
        p: u32,
        v: VAlign,
        above: f32,
        below: f32,
        lh: f32,
    ) -> (f32, bool) {
        let b = &self.boxes[p as usize];
        let size = b.s.font_size;
        let off = match v {
            VAlign::Baseline => 0.0,
            VAlign::Sub => size / 5.0 + 1.0,
            VAlign::Super => -(size / 3.0 + 1.0),
            VAlign::Middle => (above - below) / 2.0 - m.x_height(&b.s.font()) / 2.0,
            VAlign::TextTop => above - b.asc,
            VAlign::TextBottom => b.desc - below,
            VAlign::Len(l) => -l.or_zero(lh),
            VAlign::Top | VAlign::Bottom => return (0.0, true),
        };
        (off, false)
    }

    /// Cadeia de caixas de `ib` até a raiz (sem ela), de dentro para fora.
    fn chain(&self, ib: u32) -> impl Iterator<Item = u32> + '_ {
        let mut i = ib;
        std::iter::from_fn(move || {
            (i != 0).then(|| {
                let c = i;
                i = self.boxes[i as usize].parent;
                c
            })
        })
    }

    /// Extensão de cada caixa aberta na linha.
    fn spans(&self, line: &Line<'a>, reordered: bool) -> Vec<Span> {
        let mut out: Vec<Span> = line
            .open
            .iter()
            .map(|&ib| Span {
                ib,
                x0: 0.0,
                x1: line.w,
                first: false,
                last: false,
            })
            .collect();
        if reordered {
            // Fora de ordem: a união dos pedaços de dentro.
            for s in &mut out {
                (s.x0, s.x1) = (f32::MAX, f32::MIN);
            }
            for f in &line.frags {
                for ib in self.chain(f.ib) {
                    let k = out.iter().position(|s| s.ib == ib).unwrap_or_else(|| {
                        out.push(Span {
                            ib,
                            x0: f32::MAX,
                            x1: f32::MIN,
                            first: true,
                            last: true,
                        });
                        out.len() - 1
                    });
                    // As margens da própria caixa ficam de fora dela.
                    let b = &self.boxes[ib as usize];
                    let rtl = b.s.inh().rtl;
                    let (l, r) = match f.kind {
                        FragKind::Open if ib == f.ib && rtl => (0.0, b.margin[1]),
                        FragKind::Open if ib == f.ib => (b.margin[0], 0.0),
                        FragKind::Close if ib == f.ib && rtl => (b.margin[0], 0.0),
                        FragKind::Close if ib == f.ib => (0.0, b.margin[1]),
                        _ => (0.0, 0.0),
                    };
                    out[k].x0 = out[k].x0.min(f.x + l);
                    out[k].x1 = out[k].x1.max(f.x + f.w - r);
                }
            }
            out.retain(|s| s.x1 >= s.x0);
            out.sort_by_key(|s| s.ib);
            return out;
        }
        for f in &line.frags {
            match f.kind {
                FragKind::Open => out.push(Span {
                    ib: f.ib,
                    x0: f.x + self.boxes[f.ib as usize].margin[0],
                    x1: line.w,
                    first: true,
                    last: false,
                }),
                FragKind::Close => {
                    if let Some(s) = out.iter_mut().rev().find(|s| s.ib == f.ib) {
                        s.x1 = f.x + self.boxes[f.ib as usize].edge[1];
                        s.last = true;
                    }
                }
                _ => {}
            }
        }
        out
    }
}

impl<'a> Lay<'a> {
    /// Registra um absoluto à espera do bloco contêiner.
    pub(crate) fn defer(&mut self, node: NodeId, s: &ComputedStyle, x: f32, y: f32) {
        // A camada de cima sai do contexto e das camadas de quem a contém.
        let top = top_of(s).is_some();
        self.pend.push(Pending {
            node,
            x,
            y,
            align: [0.0; 2],
            fixed: s.position == Position::Fixed,
            top,
            layer: if top { 0 } else { self.layer },
            key: if top { CONTENT } else { self.key },
            ctx: if top { 0 } else { self.ctx },
        });
    }

    fn inline_box(&self, node: NodeId, s: &'a ComputedStyle, parent: u32, avail: f32) -> IBox<'a> {
        let [asc, desc, _] = control::line_metrics(self.m, &s.font());
        let (above, lh) = self.line_box(s);
        let side = |i: usize| s.border_width[i] + s.padding[i].or_zero(avail);
        IBox {
            node,
            s,
            parent,
            key: self.key,
            box_key: self.key,
            ctx: self.ctx,
            layer: self.layer,
            rel: (0.0, 0.0),
            href: None,
            margin: [
                s.margin[LEFT].or_zero(avail),
                s.margin[RIGHT].or_zero(avail),
            ],
            edge: [side(LEFT), side(RIGHT)],
            vpad: [
                s.padding[TOP].or_zero(avail),
                s.padding[BOTTOM].or_zero(avail),
            ],
            asc,
            desc,
            above,
            below: lh - above,
            off: 0.0,
            aroot: 0,
            pend: (0, 0),
            area: None,
        }
    }

    /// Junta em `run` as peças de `node`, filho da caixa `ib`.
    fn collect(&mut self, node: NodeId, ib: u32, avail: f32, run: &mut Run<'a>) {
        let doc: &'a Document = self.doc;
        let e = match doc.data(node) {
            NodeData::Text(t) => {
                if let Some(s) = doc.parent(node).and_then(|p| self.style(p)) {
                    if s.display != Display::None {
                        let from = self.st.excerpts.get(&node).copied();
                        run.text(
                            self.m,
                            &self.word_widths,
                            from.unwrap_or((node, 0)),
                            t,
                            s,
                            ib,
                        );
                    }
                }
                return;
            }
            NodeData::Element(e) => e,
            _ => return,
        };
        let Some(s) = self.style(node) else { return };
        if s.display == Display::None {
            return;
        }
        if s.is_out_of_flow() {
            run.push(Tok::Abs(self.pend.len() as u32));
            self.defer(node, s, 0.0, 0.0);
            return;
        }
        if s.float != Float::None {
            let a = self.atomic_block(node, s, avail);
            run.push(Tok::Float(run.floats.len() as u32));
            run.floats.push(FloatSpec {
                a,
                left: s.float != Float::Right,
                clear: s.clear,
            });
            return;
        }
        if s.display == Display::Contents {
            for c in doc.children(node) {
                self.collect(c, ib, avail, run);
            }
            return;
        }
        if &*e.tag == "wbr" {
            if s.white_space.wraps() {
                run.opp();
                run.prev = None;
            }
            return;
        }
        if &*e.tag == "br" {
            run.hard(Tok::Break { node, raw: 0, ib });
            return;
        }
        if s.display.is_block_level() {
            run.hard(Tok::Block { node, ib });
            return;
        }
        let outer = run.boxes[ib as usize].s;
        if self.is_replaced(node) && &*e.tag == "img" {
            if let Some(alt) = self.alt_text(node, e, s, avail) {
                run.text(self.m, &self.word_widths, (node, 0), alt, s, ib);
                return;
            }
        }
        let control = control::is_control(e);
        // `<button>` tem sempre a própria caixa, mesmo com `display: inline`.
        if control || self.is_replaced(node) || s.display != Display::Inline || &*e.tag == "button"
        {
            if &*e.tag == "input" && control::control_info(self.doc, self.m, node, e, s).is_none() {
                return;
            }
            let a = self.atomic_block(node, s, avail);
            run.atomic(a, ib, outer.white_space.wraps(), outer);
            return;
        }

        // Elemento inline comum. Camada e contexto de empilhamento valem
        // para todas as linhas dele.
        let lift = s.is_positioned()
            || s.opacity < 1.0
            || s.has_filter()
            || s.blend != Blend::Normal
            || s.stacks()
            || s.will_animate;
        let saved = lift.then(|| self.enter(node, s));
        let mut b = self.inline_box(node, s, ib, avail);
        if let Some((_, box_key)) = &saved {
            b.box_key = *box_key;
        }
        b.rel = run.boxes[ib as usize].rel;
        if s.position == Position::Relative {
            let (dx, dy) = self.relative_offset(s, avail, self.cb_h);
            b.rel.0 += dx;
            b.rel.1 += dy;
        }
        if &*e.tag == "a" && !s.inh().pointer_events_none {
            b.href = e
                .attr("href")
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(|h| {
                    let new_tab = e
                        .attr("target")
                        .is_some_and(|t| t.trim().eq_ignore_ascii_case("_blank"));
                    (h.into(), new_tab)
                });
        }
        b.pend.0 = self.pend.len();
        let id = run.boxes.len() as u32;
        run.boxes.push(b);
        run.push(Tok::Open(id));
        for c in doc.children(node) {
            self.collect(c, id, avail, run);
        }
        run.push(Tok::Close(id));
        run.boxes[id as usize].pend.1 = self.pend.len();
        if let Some((saved, _)) = saved {
            self.leave(saved);
        }
    }

    /// Deslocamento de `position: relative`.
    pub(crate) fn relative_offset(
        &self,
        s: &ComputedStyle,
        cb_w: f32,
        cb_h: Option<f32>,
    ) -> (f32, f32) {
        let dx = match (s.inset[LEFT].resolve(cb_w), s.inset[RIGHT].resolve(cb_w)) {
            (Some(l), _) => l,
            (None, Some(r)) => -r,
            _ => 0.0,
        };
        let dy = match (
            resolve_h(s.inset[TOP], cb_h),
            resolve_h(s.inset[BOTTOM], cb_h),
        ) {
            (Some(t), _) => t,
            (None, Some(b)) => -b,
            _ => 0.0,
        };
        (dx, dy)
    }

    /// Diagrama um trecho inline a partir de `y`, com a margem `pending`
    /// ainda por colapsar.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn inline_run(
        &mut self,
        nodes: &[NodeId],
        container: NodeId,
        cs: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
        pending: f32,
    ) -> RunEnd {
        let mut run = Run {
            after_space: cs.white_space.collapses_spaces(),
            ..Run::default()
        };
        run.boxes.push(self.inline_box(container, cs, 0, w));
        for &n in nodes {
            self.collect(n, 0, w, &mut run);
        }
        let mut end = RunEnd { y, pending };
        if run.toks.is_empty() {
            return end;
        }
        run.seal();
        run.align_boxes(self.m);
        let line = (container, 0, self.is_paragraph(container));
        let outer_line = std::mem::replace(&mut self.line_of, line);

        let strut = self.line_h(cs);
        let mut indent = cs.inh().text_indent.map_or(0.0, |l| l.or_zero(w));
        if self.inside == Some(container) {
            let m = self.marker_of(container, cs);
            indent += m.map_or(0.0, |m| m.w + m.gap);
        }
        let limit = self.balance(cs, &mut run, y, w, indent);
        let max_lines = match (cs.ext().line_clamp, self.clamp) {
            (Some(n), _) => n.max(1) as usize,
            (None, (n, of)) if n > 0 && of == container => n as usize,
            _ => usize::MAX,
        };
        let ellipsis = cs.overflow[0] && cs.ext().text_overflow_ellipsis;
        let mut lines = 0usize;
        let mut hidden = false;
        let mut open: Vec<u32> = Vec::new();
        let mut i = 0;
        let mut deferred: Vec<usize> = Vec::new();
        while i < run.toks.len() {
            if let Tok::Block { node, ib } = run.toks[i] {
                i += 1;
                self.block_in_run(&run, node, ib, x, w, &mut end);
                continue;
            }
            Stats::bump(&self.stats.lines);
            let mut top = end.y + end.pending;
            for j in deferred.drain(..) {
                self.put_float(&run, j, x, top, w);
            }
            let ind = if lines == 0 { indent } else { 0.0 };
            // Acha o fim da linha; flutuantes no caminho a encurtam.
            let (stop, lx, avail, end_tok) = loop {
                let (l, r) = self.float_band(top, strut, x, x + w);
                let avail = r - l - ind;
                let (e, stop, lw) = run.scan(self.m, i, avail.min(limit));
                if let Stop::Float(j, at) = stop {
                    run.placed[j] = true;
                    let Tok::Float(f) = run.toks[j] else {
                        break (stop, l, avail, e);
                    };
                    if at == 0.0 || at + run.floats[f as usize].a.w <= avail + EPS {
                        self.put_float(&run, j, x, top, w);
                    } else {
                        deferred.push(j);
                    }
                    continue;
                }
                // Não coube ao lado dos flutuantes: desce.
                if lw > avail + EPS && r - l < w - 0.01 {
                    let next = self
                        .floats
                        .iter()
                        .filter(|f| f.top < top + strut && f.bottom > top)
                        .map(|f| f.bottom)
                        .reduce(f32::min);
                    if let Some(b) = next {
                        top = b;
                        continue;
                    }
                }
                break (stop, l, avail, e);
            };
            let (mut frags, mut lw, spaces) = run.build(i, end_tok, 0.0);
            let soft = stop == Stop::Soft;
            let align = if soft {
                cs.text_align
            } else {
                // Última linha, ou a de antes de uma quebra obrigatória.
                cs.inh().align_last.unwrap_or(match cs.text_align {
                    TextAlign::Justify => TextAlign::Start,
                    a => a,
                })
            };
            if align == TextAlign::Justify && spaces > 0 && avail > lw {
                (frags, lw, _) = run.build(i, end_tok, (avail - lw) / spaces as f32);
            }
            let has_break = matches!(run.toks[end_tok - 1], Tok::Break { .. });
            let mut line = Line {
                frags,
                w: lw,
                open: open.clone(),
            };
            for t in &run.toks[i..end_tok] {
                match *t {
                    Tok::Open(b) => open.push(b),
                    Tok::Close(b) => open.retain(|o| *o != b),
                    _ => {}
                }
            }
            i = end_tok;
            if hidden {
                self.hide_line(&run, &line);
                self.line_ext[1] += strut;
                continue;
            }
            // Linha sem nada que ocupe espaço: altura zero.
            let empty = !has_break
                && line.frags.iter().all(|f| match f.kind {
                    FragKind::Open | FragKind::Close => {
                        let b = &run.boxes[f.ib as usize];
                        b.margin == [0.0; 2] && b.edge == [0.0; 2]
                    }
                    FragKind::Abs(_) => true,
                    _ => false,
                });
            let more = run.toks[i..]
                .iter()
                .any(|t| matches!(t, Tok::Word { .. } | Tok::Atomic { .. }));
            let clamped = !empty && lines + 1 == max_lines && more;
            let whole = line.w;
            if clamped || (ellipsis && line.w > avail + 0.5) {
                self.truncate(&run, &mut line, cs, avail, clamped);
            }
            let h = self.emit_line(
                &mut run,
                line,
                (cs, align),
                lx + ind,
                top,
                avail,
                x,
                empty,
                has_break,
            );
            if has_break {
                self.line_of.1 = self.line_of.1.saturating_add(1);
            }
            if !empty {
                let ext = &mut self.line_ext;
                *ext = [ext[0].max(lx + ind + whole), ext[1].max(top + h)];
                end.y = top + h;
                end.pending = 0.0;
                lines += 1;
                hidden = clamped;
            }
        }
        for j in deferred {
            self.put_float(&run, j, x, end.y + end.pending, w);
        }
        self.place_in_boxes(&run);
        self.line_of = outer_line;
        end
    }

    /// `text-wrap: balance`: a menor largura que mantém o número de linhas
    /// (o Chrome só equilibra blocos de até 6 linhas).
    fn balance(&self, cs: &ComputedStyle, run: &mut Run<'a>, y: f32, w: f32, indent: f32) -> f32 {
        let plain = run
            .toks
            .iter()
            .all(|t| !matches!(t, Tok::Float(_) | Tok::Block { .. }));
        if !cs.text_balance || !plain || w <= 0.0 || indent != 0.0 {
            return f32::INFINITY;
        }
        self.ask_floats(y);
        if self.floats_below(y) {
            return f32::INFINITY;
        }
        let mut count = |limit: f32| {
            Stats::bump(&self.stats.lines);
            let (mut i, mut n, mut widest) = (0, 0, 0.0f32);
            while i < run.toks.len() && n < 7 {
                let (e, _, lw) = run.scan(self.m, i, limit);
                widest = widest.max(lw);
                n += 1;
                i = e;
            }
            (n, widest)
        };
        let (n, widest) = count(w);
        if !(2..=6).contains(&n) {
            return f32::INFINITY;
        }
        let (mut lo, mut hi) = (widest / n as f32, widest);
        for _ in 0..12 {
            if hi - lo < 0.5 {
                break;
            }
            let mid = (lo + hi) / 2.0;
            let (c, wide) = count(mid);
            if c <= n && wide <= mid + EPS {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        hi
    }

    /// Posiciona o flutuante da peça `j`, a partir de `y`, na faixa
    /// [x, x+w): o mais alto possível e encostado no seu lado.
    fn put_float(&mut self, run: &Run<'a>, j: usize, x: f32, y: f32, w: f32) {
        let Tok::Float(f) = run.toks[j] else { return };
        let FloatSpec { a, left, clear } = &run.floats[f as usize];
        let (a, left) = (*a, *left);
        let mut y = y;
        if let Some(c) = self.clearance(*clear, y) {
            y = y.max(c);
        }
        // Um flutuante não sobe acima de um anterior.
        if let Some(f) = self.floats.last() {
            y = y.max(f.top);
        }
        let mut fx = if left { x } else { x + w - a.w };
        for _ in 0..64 {
            let (l, r) = self.float_band(y, a.h, x, x + w);
            fx = if left { l } else { r - a.w };
            if r - l >= a.w - 0.01 || (l <= x && r >= x + w) {
                break;
            }
            // Não cabe: desce até o próximo fim de flutuante na faixa.
            match self
                .floats
                .iter()
                .filter(|f| f.top < y + a.h.max(0.01) && f.bottom > y)
                .map(|f| f.bottom)
                .reduce(f32::min)
            {
                Some(b) => y = b,
                None => break,
            }
        }
        self.shift(a.from, Some(a.to), fx, y);
        self.keep_together(y, a.h);
        self.floats.push(FloatBox {
            left,
            x0: fx,
            x1: fx + a.w,
            top: y,
            bottom: y + a.h,
        });
    }

    /// Bloco dentro de elementos inline (`<a><div>…</div></a>`): interrompe
    /// as linhas e ocupa a largura toda do contêiner.
    fn block_in_run(
        &mut self,
        run: &Run<'a>,
        node: NodeId,
        ib: u32,
        x: f32,
        w: f32,
        end: &mut RunEnd,
    ) {
        let Some(cs) = self.style(node) else { return };
        let b = &run.boxes[ib as usize];
        let (key, ctx, layer) = (self.key, self.ctx, self.layer);
        (self.key, self.ctx, self.layer) = (b.key, b.ctx, b.layer);
        let from = self.mark();
        self.flow_block(node, cs, x, w, &mut end.y, &mut end.pending, false);
        self.shift(from, None, b.rel.0, b.rel.1);
        (self.key, self.ctx, self.layer) = (key, ctx, layer);
        // `<a>` em volta de blocos: a área clicável é a do bloco.
        let r = self.out.rect;
        self.push_chain(run, ib, r.translate(b.rel.0, b.rel.1));
    }

    /// Áreas clicáveis (o link mais interno) e caixas pedidas pelo motor dos
    /// elementos inline em volta, de fora para dentro.
    fn push_chain(&mut self, run: &Run<'a>, ib: u32, rect: Rect) {
        let mut real = false;
        let mut out: Vec<LinkArea> = Vec::new();
        for i in run.chain(ib) {
            let b = &run.boxes[i as usize];
            if let Some((h, new_tab)) = b.href.as_ref().filter(|_| !real) {
                real = true;
                out.push(LinkArea {
                    rect,
                    node: None,
                    href: h.clone(),
                    new_tab: *new_tab,
                    spill: false,
                });
            }
            if self.wants_box(b.node, b.s) {
                out.push(LinkArea::of(self.public(b.node), rect));
            }
        }
        self.links.extend(out.into_iter().rev());
    }

    /// Some com as caixas atômicas de uma linha cortada.
    fn hide_line(&mut self, run: &Run<'a>, line: &Line<'a>) {
        for f in &line.frags {
            if let FragKind::Atomic(i) = f.kind {
                self.hide(run.atomics[i as usize]);
            }
        }
    }

    fn hide(&mut self, a: Atomic) {
        for it in &mut self.items[a.from.items..a.to.items] {
            it.clip = Some(Rect::default());
        }
        for l in &mut self.links[a.from.links..a.to.links] {
            l.rect = Rect::default();
        }
    }

    /// Corta a linha em `avail` com reticências (`text-overflow: ellipsis`
    /// ou a última linha de `line-clamp`, com `force`).
    fn truncate(
        &mut self,
        run: &Run<'a>,
        line: &mut Line<'a>,
        cs: &'a ComputedStyle,
        avail: f32,
        force: bool,
    ) {
        const ELL: &str = "\u{2026}";
        let ell_w = self.m.advance(ELL, &cs.font());
        let budget = (avail - ell_w).max(0.0);
        let mut out: Vec<Frag<'a>> = Vec::new();
        let mut x = 0.0f32;
        let (mut s, mut ib) = (cs, 0);
        let mut cut = false;
        for f in std::mem::take(&mut line.frags) {
            let fits = f.x + f.w <= budget;
            match f.kind {
                FragKind::Abs(_) => {
                    out.push(Frag {
                        x: f.x.min(avail),
                        ..f
                    });
                    continue;
                }
                FragKind::Atomic(i) if cut || !fits => {
                    self.hide(run.atomics[i as usize]);
                    cut = true;
                    continue;
                }
                _ if cut => continue,
                FragKind::Text { text, s: ts, src } if !fits => {
                    (s, ib) = (ts, f.ib);
                    let font = ts.font();
                    let rem = budget - f.x;
                    let mut end = 0;
                    for (k, ch) in text.char_indices() {
                        let next = k + ch.len_utf8();
                        if self.m.advance(&text[..next], &font) > rem {
                            break;
                        }
                        end = next;
                    }
                    let prefix = text[..end].trim_end();
                    x = f.x;
                    if !prefix.is_empty() {
                        let w = self.m.advance(prefix, &font);
                        x += w;
                        out.push(Frag {
                            x: f.x,
                            w,
                            ib: f.ib,
                            kind: FragKind::Text {
                                text: prefix.to_owned(),
                                s: ts,
                                src,
                            },
                        });
                    }
                    cut = true;
                    continue;
                }
                _ => {}
            }
            if let FragKind::Text { s: ts, .. } = &f.kind {
                (s, ib) = (ts, f.ib);
            }
            x = f.x + f.w;
            out.push(f);
        }
        if cut || force {
            let w = self.m.advance(ELL, &s.font());
            out.push(Frag {
                x,
                w,
                ib,
                kind: FragKind::Text {
                    text: ELL.to_owned(),
                    s,
                    src: Vec::new(),
                },
            });
            x += w;
        }
        line.w = x;
        line.frags = out;
    }

    /// Alinha e pinta uma linha com topo em `y`; devolve a altura.
    #[allow(clippy::too_many_arguments)]
    fn emit_line(
        &mut self,
        run: &mut Run<'a>,
        mut line: Line<'a>,
        (cs, align): (&'a ComputedStyle, TextAlign),
        x: f32,
        y: f32,
        avail: f32,
        block_x: f32,
        empty: bool,
        has_break: bool,
    ) -> f32 {
        // Alturas: (acima, abaixo) da base de cada raiz de alinhamento.
        let quirks = self.doc.quirks;
        let direct = |ib: u32| {
            line.frags
                .iter()
                .any(|f| f.ib == ib && matches!(f.kind, FragKind::Text { .. }))
        };
        let mut roots: Vec<(u32, f32, f32)> = vec![(0, f32::MIN, f32::MIN)];
        let mut add = |root: u32, a: f32, b: f32| match roots.iter_mut().find(|r| r.0 == root) {
            Some(r) => {
                r.1 = r.1.max(a);
                r.2 = r.2.max(b);
            }
            None => roots.push((root, a, b)),
        };
        // No modo de compatibilidade, só texto direto dá altura à linha.
        if !quirks || direct(0) || has_break {
            add(0, run.boxes[0].above, run.boxes[0].below);
        }
        let mut seen: Vec<u32> = line.open.clone();
        seen.extend(
            line.frags
                .iter()
                .filter(|f| matches!(f.kind, FragKind::Open))
                .map(|f| f.ib),
        );
        for ib in seen {
            if !quirks || direct(ib) {
                let b = &run.boxes[ib as usize];
                add(b.aroot, b.above - b.off, b.below + b.off);
            }
        }
        // Topo das atômicas em relação à base da raiz (com raiz própria nas
        // alinhadas por `top`/`bottom`, numeradas depois das caixas).
        let mut tops: Vec<(u32, u32, f32)> = Vec::new();
        let nb = run.boxes.len() as u32;
        for f in &line.frags {
            match &f.kind {
                FragKind::Text { s, .. } => {
                    let b = &run.boxes[f.ib as usize];
                    // Texto com estilo próprio (`display: contents`).
                    if !std::ptr::eq(*s, b.s) {
                        let (a, h) = self.line_box(s);
                        add(b.aroot, a - b.off, h - a + b.off);
                    }
                }
                FragKind::Atomic(i) => {
                    let a = &run.atomics[*i as usize];
                    let above = a.base.unwrap_or(a.h);
                    let below = a.h - above;
                    let (off, own) = run.shift(self.m, f.ib, a.valign, above, below, a.lh);
                    let (root, base) = if own {
                        (nb + i, 0.0)
                    } else {
                        let b = &run.boxes[f.ib as usize];
                        (b.aroot, b.off + off)
                    };
                    add(root, above - base, below + base);
                    tops.push((*i, root, base - above));
                }
                _ => {}
            }
        }
        let (mut a0, mut b0) = (roots[0].1, roots[0].2);
        if a0 == f32::MIN {
            (a0, b0) = (0.0, 0.0);
        }
        let is_top = |r: u32| {
            let v = if r >= nb {
                run.atomics[(r - nb) as usize].valign
            } else {
                run.boxes[r as usize].s.valign
            };
            v == VAlign::Top
        };
        for &(r, a, b) in &roots[1..] {
            let grow = a + b - (a0 + b0);
            if grow > 0.0 {
                if is_top(r) {
                    b0 += grow;
                } else {
                    a0 += grow;
                }
            }
        }
        let line_h = if empty { 0.0 } else { (a0 + b0).max(0.0) };
        let base_of = |root: u32| -> f32 {
            if root == 0 {
                return y + a0;
            }
            match roots.iter().find(|r| r.0 == root) {
                Some(&(r, a, b)) => {
                    if is_top(r) {
                        y + a
                    } else {
                        y + line_h - b
                    }
                }
                None => y + a0,
            }
        };
        if !empty {
            self.note_base(y + a0);
            self.keep_together(y, line_h);
        }

        let rtl = cs.inh().rtl;
        let off = match align {
            // O que não cabe sai pelo lado do fim.
            TextAlign::Start | TextAlign::Justify if rtl => avail - line.w,
            TextAlign::End if !rtl => (avail - line.w).max(0.0),
            TextAlign::Start | TextAlign::End | TextAlign::Left | TextAlign::Justify => 0.0,
            TextAlign::Center | TextAlign::BlockCenter => ((avail - line.w) / 2.0).max(0.0),
            TextAlign::Right => (avail - line.w).max(0.0),
        };
        let mut x = x + off;
        // Marcador `inside`: no começo da linha, que o recuo abriu.
        if !empty && self.inside == Some(self.line_of.0) {
            self.inside = None;
            if let Some(m) = self.marker_of(self.line_of.0, cs) {
                let room = m.w + m.gap;
                let at = if rtl {
                    x -= room;
                    x + line.w + m.gap
                } else {
                    x - room
                };
                self.paint_marker(cs, m, at, y + a0);
            }
        }
        let bidi = rtl
            || line.frags.iter().any(|f| match &f.kind {
                FragKind::Text { text, s, .. } => {
                    s.inh().rtl || rush_unicode::bidi::needs_bidi(text)
                }
                _ => false,
            });
        if bidi {
            line.frags = self.reorder(std::mem::take(&mut line.frags), rtl);
        }
        let spans = run.spans(&line, bidi);

        let (key, layer) = (self.key, self.layer);
        // Caixas que continuam da linha anterior pintam primeiro.
        for sp in &spans {
            if bidi || !sp.first {
                self.paint_inline_box(run, sp, x, base_of);
            }
        }
        for (i, f) in line.frags.iter().enumerate() {
            let fx = x + f.x;
            match &f.kind {
                FragKind::Open => {
                    if let Some(sp) = spans.iter().find(|s| s.ib == f.ib).filter(|_| !bidi) {
                        self.paint_inline_box(run, sp, x, base_of);
                    }
                }
                FragKind::Close => {}
                FragKind::Text { text, s, src } => {
                    let b = &run.boxes[f.ib as usize];
                    (self.key, self.layer) = (b.key, b.layer);
                    let base = base_of(b.aroot) + b.off + b.rel.1;
                    let area = spans
                        .iter()
                        .find(|s| s.ib == f.ib)
                        .map_or(Rect::new(fx, base - b.asc, f.w, b.asc + b.desc), |sp| {
                            Rect::new(x + sp.x0, base - b.asc, sp.x1 - sp.x0, b.asc + b.desc)
                        });
                    let area = area.translate(b.rel.0, 0.0);
                    // O espaço até o próximo pedaço também é sublinhado.
                    let w = match line.frags.get(i + 1).filter(|_| !bidi) {
                        Some(n) if !matches!(n.kind, FragKind::Close) => (n.x - f.x).max(f.w),
                        _ => f.w,
                    };
                    let inner = (f.ib != 0).then_some(area);
                    self.emit_text(fx + b.rel.0, base, w, text, s, b.node, inner);
                    self.mark_source(fx + b.rel.0, base, text, s, src);
                }
                FragKind::Atomic(i) => {
                    let a = run.atomics[*i as usize];
                    let b = &run.boxes[f.ib as usize];
                    let (_, root, top) = *tops.iter().find(|t| t.0 == *i).expect("medida acima");
                    let (ax, ay) = (fx + b.rel.0, base_of(root) + top + b.rel.1);
                    self.shift(a.from, Some(a.to), ax, ay);
                    self.push_chain(run, f.ib, Rect::new(ax, ay, a.w, a.h));
                    if b.s.inh().editable {
                        // O cursor para dos dois lados de uma imagem.
                        let base = base_of(b.aroot) + b.off + b.rel.1;
                        for (raw, x) in [(0, ax), (1, ax + a.w)] {
                            let mut src = Vec::new();
                            add_piece(&mut src, a.node, 0, 0, raw, 0);
                            self.mark_source(x, base, "", b.s, &src);
                        }
                    }
                }
                FragKind::Abs(p) => {
                    let inline = self
                        .style(self.pend[*p as usize].node)
                        .is_some_and(|s| s.was_inline);
                    let q = &mut self.pend[*p as usize];
                    // Um bloco começaria na linha de baixo.
                    q.align[0] = f32::from(u8::from(rtl));
                    (q.x, q.y) = if inline {
                        (fx, y)
                    } else {
                        let at = if rtl { block_x + avail } else { block_x };
                        (at, if f.x > 0.0 { y + line_h } else { y })
                    };
                }
            }
        }
        (self.key, self.layer) = (key, layer);

        // Bloco contêiner dos absolutos: do primeiro ao último pedaço.
        let mut areas: Vec<(u32, Rect)> = Vec::new();
        for sp in &spans {
            let b = &run.boxes[sp.ib as usize];
            if !b.s.is_positioned() || b.pend.0 == b.pend.1 {
                continue;
            }
            let base = base_of(b.aroot) + b.off;
            let r = inline_rect(b, sp, x, base).translate(b.rel.0, b.rel.1);
            let bw = &b.s.border_width;
            let r = Rect::new(
                r.x + bw[LEFT],
                r.y + bw[TOP],
                (r.w - bw[LEFT] - bw[RIGHT]).max(0.0),
                (r.h - bw[TOP] - bw[BOTTOM]).max(0.0),
            );
            areas.push((sp.ib, r));
        }
        for (ib, r) in areas {
            let b = &mut run.boxes[ib as usize];
            b.area = Some(match b.area {
                Some(a) => Rect::new(a.x, a.y, (r.right() - a.x).max(0.0), r.bottom() - a.y),
                None => r,
            });
        }
        line_h
    }

    /// Absolutos cujo bloco contêiner é um elemento inline posicionado.
    fn place_in_boxes(&mut self, run: &Run<'a>) {
        let mut mine: Vec<(usize, Rect)> = Vec::new();
        for b in run.boxes[1..].iter().rev() {
            let Some(area) = b.area else { continue };
            let from = b.pend.0;
            for (i, p) in self.pend.iter().enumerate().take(b.pend.1).skip(from) {
                if !p.fixed && !p.top && !mine.iter().any(|m| m.0 == i) {
                    mine.push((i, area));
                }
            }
        }
        if mine.is_empty() {
            return;
        }
        mine.sort_by_key(|m| m.0);
        let list: Vec<(Pending, Rect)> = mine.iter().map(|&(i, r)| (self.pend[i], r)).collect();
        let mut i = 0;
        self.pend.retain(|_| {
            i += 1;
            !mine.iter().any(|m| m.0 == i - 1)
        });
        for (p, cb) in list {
            self.place_abs(p, cb);
        }
    }

    /// (min-content, max-content) de um trecho inline, com as mesmas peças
    /// da quebra de linhas mas sem diagramar nada.
    pub(crate) fn inline_widths(&self, nodes: &[NodeId], container: NodeId) -> (f32, f32) {
        let Some(cs) = self.style(container) else {
            return (0.0, 0.0);
        };
        let mut run = Run {
            after_space: cs.white_space.collapses_spaces(),
            measuring: true,
            ..Run::default()
        };
        run.boxes.push(self.inline_box(container, cs, 0, 0.0));
        for &n in nodes {
            self.measure(n, 0, &mut run);
        }
        run.seal();
        let (mut min, mut max) = (0.0f32, 0.0f32);
        // Linha e trecho indivisível atuais; `gap`: espaços à espera de
        // conteúdo.
        let lead = if self.marks_inside(cs) {
            self.marker_of(container, cs).map_or(0.0, |m| m.w + m.gap)
        } else {
            0.0
        };
        let (mut line, mut seg, mut gap) = (lead, lead, 0.0f32);
        let mut content = false;
        let mut floats = 0.0f32;
        for (i, t) in run.toks.iter().enumerate() {
            if run.can[i] {
                min = min.max(seg);
                seg = 0.0;
            }
            match *t {
                Tok::Word { w, .. } => {
                    line += gap + w;
                    seg += w;
                    (gap, content) = (0.0, true);
                }
                Tok::Space { w, keep, .. } => {
                    if keep {
                        line += gap + w;
                        gap = 0.0;
                        content = true;
                    } else if content {
                        gap += w;
                    }
                    if !run.texts_wrap(t) {
                        seg += w;
                    }
                }
                Tok::Open(b) => {
                    line += run.edge(b, 0);
                    seg += run.edge(b, 0);
                }
                Tok::Close(b) => {
                    line += run.edge(b, 1);
                    seg += run.edge(b, 1);
                }
                Tok::Atomic { i, .. } => {
                    let a = &run.atomics[i as usize];
                    line += gap + a.w;
                    seg += a.h;
                    (gap, content) = (0.0, true);
                }
                Tok::Float(i) => {
                    let a = &run.floats[i as usize].a;
                    floats += a.w;
                    min = min.max(a.h);
                }
                Tok::Break { .. } | Tok::Block { .. } => {
                    max = max.max(line + floats);
                    min = min.max(seg);
                    (line, seg, gap, content) = (0.0, 0.0, 0.0, false);
                    if let Tok::Block { node, .. } = *t {
                        let (a, b) = self.widths(node);
                        min = min.max(a);
                        max = max.max(b);
                        floats = 0.0;
                    }
                }
                Tok::Abs(_) => {}
            }
        }
        (min.max(seg), max.max(line + floats))
    }

    /// Peças de `node` só para medir: nas atômicas e flutuantes, `w` é a
    /// largura max-content e `h` a min-content.
    fn measure(&self, node: NodeId, ib: u32, run: &mut Run<'a>) {
        let doc: &'a Document = self.doc;
        let e = match doc.data(node) {
            NodeData::Text(t) => {
                if let Some(s) = doc.parent(node).and_then(|p| self.style(p)) {
                    if s.display != Display::None {
                        let from = self.st.excerpts.get(&node).copied();
                        run.text(
                            self.m,
                            &self.word_widths,
                            from.unwrap_or((node, 0)),
                            t,
                            s,
                            ib,
                        );
                    }
                }
                return;
            }
            NodeData::Element(e) => e,
            _ => return,
        };
        let Some(s) = self.style(node) else { return };
        if s.display == Display::None || s.is_out_of_flow() {
            return;
        }
        let atomic = || {
            let (min, max) = self.widths(node);
            Atomic {
                w: max,
                h: min,
                base: None,
                valign: VAlign::Baseline,
                lh: 0.0,
                from: Mark::default(),
                to: Mark::default(),
                node,
            }
        };
        if s.float != Float::None {
            run.push(Tok::Float(run.floats.len() as u32));
            run.floats.push(FloatSpec {
                a: atomic(),
                left: true,
                clear: Clear::None,
            });
            return;
        }
        if s.display == Display::Contents {
            for c in doc.children(node) {
                self.measure(c, ib, run);
            }
            return;
        }
        if &*e.tag == "wbr" {
            if s.white_space.wraps() {
                run.opp();
                run.prev = None;
            }
            return;
        }
        if &*e.tag == "br" {
            run.hard(Tok::Break { node, raw: 0, ib });
            return;
        }
        if s.display.is_block_level() {
            run.hard(Tok::Block { node, ib });
            return;
        }
        let replaced = self.is_replaced(node);
        if replaced && &*e.tag == "img" {
            if let Some(alt) = self.alt_text(node, e, s, f32::INFINITY) {
                run.text(self.m, &self.word_widths, (node, 0), alt, s, ib);
                return;
            }
        }
        let control = control::is_control(e);
        if control || replaced || s.display != Display::Inline {
            if &*e.tag == "input" && control::control_info(self.doc, self.m, node, e, s).is_none() {
                return;
            }
            let outer = run.boxes[ib as usize].s;
            run.atomic(atomic(), ib, outer.white_space.wraps(), outer);
            return;
        }
        let id = run.boxes.len() as u32;
        run.boxes.push(self.inline_box(node, s, ib, 0.0));
        run.push(Tok::Open(id));
        for c in doc.children(node) {
            self.measure(c, id, run);
        }
        run.push(Tok::Close(id));
    }

    /// Texto alternativo de uma imagem que não ocupa espaço.
    fn alt_text(
        &self,
        node: NodeId,
        e: &'a ElementData,
        s: &ComputedStyle,
        avail: f32,
    ) -> Option<&'a str> {
        let (w, h) = self.replaced_size(node, s, avail, self.cb_h, Force::default());
        (w < 0.5 && h < 0.5).then(|| e.attr("alt").unwrap_or(""))
    }

    /// Fundo, borda e sombra de uma caixa inline numa linha, e a área dela.
    fn paint_inline_box(&mut self, run: &Run<'a>, sp: &Span, x: f32, base_of: impl Fn(u32) -> f32) {
        let b = &run.boxes[sp.ib as usize];
        let s = b.s;
        let base = base_of(b.aroot) + b.off;
        let rect = inline_rect(b, sp, x, base).translate(b.rel.0, b.rel.1);
        let boxed = self.wants_box(b.node, s);
        if b.href.is_some() || boxed {
            let mut push = |href: Box<str>, new_tab| {
                self.links.push(LinkArea {
                    rect,
                    node: None,
                    href,
                    new_tab,
                    spill: false,
                })
            };
            if let Some((h, t)) = &b.href {
                push(h.clone(), *t);
            }
            if boxed {
                self.links.push(LinkArea::of(self.public(b.node), rect));
            }
        }
        let decorated = !s.background.is_transparent()
            || s.bg_layers.is_some()
            || s.has_border()
            || s.box_shadow.is_some()
            || s.ext().outline.visible
            || s.paint_tag & (rush_style::TAG_BOX | rush_style::TAG_BG) != 0;
        if !decorated || !s.visible {
            return;
        }
        self.layer = b.layer;
        let items = if sp.first && sp.last {
            self.box_items(s, rect, b.box_key)
        } else {
            // Pedaço do meio: sem borda nem cantos do lado cortado.
            let mut c = s.clone();
            let zero = (Len::Px(0.0), Len::Px(0.0));
            let (left, right) = if s.inh().rtl {
                (sp.last, sp.first)
            } else {
                (sp.first, sp.last)
            };
            if !left {
                c.border_width[LEFT] = 0.0;
                (c.radius[0], c.radius[3]) = (zero, zero);
            }
            if !right {
                c.border_width[RIGHT] = 0.0;
                (c.radius[1], c.radius[2]) = (zero, zero);
            }
            self.box_items(&c, rect, b.box_key)
        };
        self.items.extend(items);
    }

    /// Texto com sombras, contorno e traços de decoração.
    #[allow(clippy::too_many_arguments)]
    fn emit_text(
        &mut self,
        x: f32,
        baseline: f32,
        w: f32,
        text: &str,
        s: &'a ComputedStyle,
        node: NodeId,
        area: Option<Rect>,
    ) {
        if !s.visible || text.is_empty() {
            return;
        }
        let font = s.font();
        for sh in s.text_shadow.iter().flat_map(|l| l.iter()).rev() {
            self.text_shadow(x, baseline, text, font, sh);
        }
        // `-webkit-text-fill-color` troca a cor dos glifos e, como no
        // Chrome, a dos traços de `text-decoration`.
        let fill = s.inh().text_fill_color;
        let fg_tag = tag_of(s, TagProp::Color).filter(|_| fill.is_none());
        let color = fill.unwrap_or(s.color);
        if let Some(area) = area.filter(|_| s.bg_clip_text()) {
            // Fundo recortado pelos glifos deste pedaço.
            let glyphs = DisplayItem::Text {
                x,
                baseline,
                text: text.into(),
                font,
                color: Color::BLACK,
            };
            let items = self.clip_text_bg(s, area, vec![glyphs], self.key);
            self.items.extend(items);
        }
        // Os traços por baixo do texto, e depois dele o que o risca.
        let lines = if s.decoration == 0 {
            Vec::new()
        } else {
            self.decorators(node, s)
        };
        for d in &lines {
            self.decorate(d, UNDERLINE | OVERLINE, x, baseline, w);
        }
        self.push_tagged(
            DisplayItem::Text {
                x,
                baseline,
                text: text.into(),
                font,
                color,
            },
            fg_tag,
        );
        self.last_text = self.items.len() - 1;
        self.text_stroke(x, baseline, text, font, s);
        for d in &lines {
            self.decorate(d, LINE_THROUGH, x, baseline, w);
        }
    }

    /// `<p>` ou título com margem de pelo menos meia letra: ao copiar, uma
    /// linha em branco o separa do seguinte.
    fn is_paragraph(&self, n: NodeId) -> bool {
        matches!(
            self.doc.tag(n),
            Some("p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        ) && self.style(n).is_some_and(
            |s| matches!(s.margin[2], rush_style::Len::Px(m) if m * 2.0 >= s.font_size),
        )
    }

    /// Anota de onde veio o texto que [`Lay::emit_text`] acabou de pintar.
    /// Sem texto, só num lugar editável: é onde o cursor pode ficar.
    fn mark_source(
        &mut self,
        x: f32,
        baseline: f32,
        text: &str,
        s: &'a ComputedStyle,
        src: &[TextPiece],
    ) {
        let own = |p: &TextPiece| (p.node.0 as usize) < self.orig_nodes;
        if !s.visible || src.is_empty() || !src.iter().all(own) {
            return;
        }
        if text.is_empty() {
            if !s.inh().editable {
                return;
            }
            self.push(DisplayItem::Text {
                x,
                baseline,
                text: "".into(),
                font: s.font(),
                color: s.color,
            });
            self.last_text = self.items.len() - 1;
        }
        if let Some(it) = self.items.get_mut(self.last_text) {
            it.src = Some(Origin {
                pieces: src.into(),
                block: self.line_of.0,
                selectable: s
                    .inh
                    .as_ref()
                    .map_or(true, |i| i.editable || !i.user_select_none),
                breaks: std::mem::take(&mut self.line_of.1),
                paragraph: self.line_of.2,
            });
        }
    }

    /// Bloco editável sem nada dentro: continua com uma linha, onde se
    /// digita.
    pub(crate) fn empty_host(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        x: f32,
        y: f32,
        w: f32,
    ) -> f32 {
        let (base, h) = self.line_box(s);
        let x = match s.text_align {
            TextAlign::Center | TextAlign::BlockCenter => x + w / 2.0,
            TextAlign::Right => x + w,
            TextAlign::Start if s.inh().rtl => x + w,
            TextAlign::End if !s.inh().rtl => x + w,
            _ => x,
        };
        let mut src = Vec::new();
        add_piece(&mut src, node, 0, 0, 0, 0);
        let outer_line = std::mem::replace(&mut self.line_of, (node, 0, false));
        self.mark_source(x, y + base, "", s, &src);
        self.line_of = outer_line;
        h
    }

    /// `-webkit-text-stroke`: o contorno dos glifos, por cima do
    /// preenchimento, numa camada cujo filtro troca o alfa pelo anel.
    fn text_stroke(
        &mut self,
        x: f32,
        baseline: f32,
        text: &str,
        font: FontSpec,
        s: &ComputedStyle,
    ) {
        let width = s.inh().text_stroke_width;
        let color = s.inh().text_stroke_color.unwrap_or(s.color);
        if width <= 0.0 || color.is_transparent() || text.trim().is_empty() {
            return;
        }
        let saved = self.layer;
        let mut l = Layer::new(Rect::default());
        l.filters.push(Filter::Stroke { width, color });
        self.open_layer(l);
        self.push(DisplayItem::Text {
            x,
            baseline,
            text: text.into(),
            font,
            color: Color::BLACK,
        });
        self.layer = saved;
    }

    /// Uma sombra de `text-shadow`: cópia deslocada do texto, desfocada numa
    /// camada própria quando há `blur`.
    fn text_shadow(&mut self, x: f32, baseline: f32, text: &str, font: FontSpec, sh: &Shadow) {
        if sh.color.is_transparent() {
            return;
        }
        let saved = self.layer;
        if sh.blur >= 0.5 {
            let mut l = Layer::new(Rect::default());
            l.filters.push(Filter::Blur(sh.blur / 2.0));
            self.open_layer(l);
        }
        self.push(DisplayItem::Text {
            x: x + sh.x,
            baseline: baseline + sh.y,
            text: text.into(),
            font,
            color: sh.color,
        });
        self.layer = saved;
    }

    /// Reordenação bidirecional (UAX #9): os pedaços da linha em ordem
    /// visual, da esquerda para a direita.
    fn reorder(&self, frags: Vec<Frag<'a>>, rtl: bool) -> Vec<Frag<'a>> {
        #[derive(Clone, Copy)]
        enum Unit<'a> {
            /// O sinal, o estilo, a caixa e a origem dele.
            Char(char, &'a ComputedStyle, u32, Option<(NodeId, u32, u32)>),
            Gap(f32),
            /// Pedaço que não é texto: índice em `frags`.
            Whole(usize),
        }
        let mut units: Vec<Unit<'a>> = Vec::new();
        // Marcas do cursor sem texto: ficam no fim da linha.
        let mut bare: Vec<usize> = Vec::new();
        let mut chars: Vec<char> = Vec::new();
        let mut cur = 0.0f32;
        for (i, f) in frags.iter().enumerate() {
            if f.x > cur + 0.01 {
                units.push(Unit::Gap(f.x - cur));
                chars.push(' ');
            }
            match &f.kind {
                FragKind::Text { text, s, src } => {
                    let mut from = src.iter().peekable();
                    for (k, ch) in text.char_indices() {
                        let k = k as u32;
                        while from.next_if(|p| p.at + p.len <= k).is_some() {}
                        let at = from.peek().filter(|p| p.at <= k).map(|p| {
                            let step = ch.len_utf8() as u32;
                            if p.len == p.raw_len {
                                (p.node, p.raw + k - p.at, step)
                            } else {
                                (p.node, p.raw, p.raw_len)
                            }
                        });
                        units.push(Unit::Char(ch, s, f.ib, at));
                        chars.push(ch);
                    }
                    if text.is_empty() {
                        bare.push(i);
                    }
                }
                k => {
                    units.push(Unit::Whole(i));
                    chars.push(if matches!(k, FragKind::Atomic(_)) {
                        '\u{FFFC}'
                    } else {
                        // Bordas de elementos não influem na ordem.
                        '\u{200B}'
                    });
                }
            }
            cur = f.x + f.w;
        }
        if chars.is_empty() {
            return frags;
        }
        let line: String = chars.iter().collect();
        let cls = rush_unicode::bidi::classes(&line);
        let para = rush_unicode::bidi::resolve(&chars, &cls, Some(u8::from(rtl)));
        let mut levels = rush_unicode::bidi::line_levels(&cls, &para, 0..chars.len());
        // As bordas de um elemento ficam por fora do conteúdo dele: seguem o
        // menor nível dos vizinhos, e não o da letra encostada.
        let edge = |i: usize| match units[i] {
            Unit::Whole(k) => matches!(frags[k].kind, FragKind::Open | FragKind::Close),
            _ => false,
        };
        let outer = u8::from(rtl);
        let mut i = 0;
        while i < levels.len() {
            if !edge(i) {
                i += 1;
                continue;
            }
            let end = (i..levels.len())
                .find(|&k| !edge(k))
                .unwrap_or(levels.len());
            let before = if i == 0 { outer } else { levels[i - 1] };
            let after = levels.get(end).copied().unwrap_or(outer);
            levels[i..end].fill(before.min(after));
            i = end;
        }
        let is_ctrl = |c: char| {
            matches!(
                c,
                '\u{200E}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
        };
        let mut frags: Vec<Option<Frag<'a>>> = frags.into_iter().map(Some).collect();
        let mut out: Vec<Frag<'a>> = Vec::new();
        let mut vx = 0.0f32;
        let text_frag =
            |vx: &mut f32, text: String, src: Vec<TextPiece>, s: &'a ComputedStyle, ib: u32| {
                let w = self.m.advance(&text, &s.font());
                let x = *vx;
                *vx += w;
                Frag {
                    x,
                    w,
                    ib,
                    kind: FragKind::Text { text, s, src },
                }
            };
        for (rs, re, level) in rush_unicode::bidi::visual_runs(&levels) {
            let rtl_run = level % 2 != 0;
            // Trecho LTR: caracteres contíguos do mesmo estilo. RTL: palavras
            // da mesma escrita, em ordem lógica (o `rush-text` molda e
            // espelha), emitidas da última para a primeira.
            let mut groups: Vec<(String, Vec<TextPiece>, Unit<'a>)> = Vec::new();
            let note = |src: &mut Vec<TextPiece>, txt: &str, ch: char, at| {
                if let Some((node, raw, raw_len)) = at {
                    let len = ch.len_utf8() as u32;
                    add_piece(src, node, txt.len() as u32, len, raw, raw_len);
                }
            };
            let mut i = rs;
            while i < re {
                let u = units[i];
                i += 1;
                let Unit::Char(ch, s, ib, at) = u else {
                    groups.push((String::new(), Vec::new(), u));
                    continue;
                };
                if is_ctrl(ch) {
                    continue;
                }
                let sc = rush_unicode::script(ch);
                let mut txt = String::new();
                let mut src = Vec::new();
                if rtl_run && !ch.is_whitespace() && !sc.is_rtl() {
                    let ch = rush_unicode::mirror(ch).unwrap_or(ch);
                    note(&mut src, &txt, ch, at);
                    txt.push(ch);
                    groups.push((txt, src, u));
                    continue;
                }
                note(&mut src, &txt, ch, at);
                txt.push(ch);
                if rtl_run && ch.is_whitespace() {
                    groups.push((txt, src, u));
                    continue;
                }
                while i < re {
                    let Unit::Char(c2, s2, ib2, at2) = units[i] else {
                        break;
                    };
                    if !std::ptr::eq(s2, s) || ib2 != ib {
                        break;
                    }
                    if !is_ctrl(c2) {
                        if rtl_run {
                            let sc2 = rush_unicode::script(c2);
                            let mark = sc2.is_neutral()
                                && matches!(
                                    rush_unicode::general_category(c2),
                                    rush_unicode::GeneralCategory::Mn
                                        | rush_unicode::GeneralCategory::Mc
                                );
                            if c2.is_whitespace() || (sc2 != sc && !mark) {
                                break;
                            }
                        }
                        note(&mut src, &txt, c2, at2);
                        txt.push(c2);
                    }
                    i += 1;
                }
                groups.push((txt, src, u));
            }
            if rtl_run {
                groups.reverse();
            }
            for (txt, src, u) in groups {
                match u {
                    Unit::Char(_, s, ib, _) => out.push(text_frag(&mut vx, txt, src, s, ib)),
                    Unit::Gap(w) => vx += w,
                    Unit::Whole(k) => {
                        if let Some(mut f) = frags[k].take() {
                            f.x = vx;
                            vx += f.w;
                            out.push(f);
                        }
                    }
                }
            }
        }
        for k in bare {
            if let Some(mut f) = frags[k].take() {
                f.x = if rtl { 0.0 } else { vx };
                out.push(f);
            }
        }
        out
    }

    /// Diagrama `node` como bloco inline ou flutuante, na origem.
    pub(crate) fn atomic_block(
        &mut self,
        node: NodeId,
        s: &'a ComputedStyle,
        avail: f32,
    ) -> Atomic {
        let from = self.mark();
        let mt = s.margin[TOP].or_zero(avail);
        let mb = s.margin[BOTTOM].or_zero(avail);
        let (ml, mr) = (
            s.margin[LEFT].or_zero(avail),
            s.margin[RIGHT].or_zero(avail),
        );
        let bw = self.fit_width(node, s, avail);
        // Quem diz às colunas onde o que está numa linha fica é a linha.
        let log = self.break_log.take();
        let h = self.block_ex(
            node,
            ml,
            mt,
            avail,
            Force {
                w: Some(bw),
                ..Force::default()
            },
        );
        self.break_log = log;
        // Tabelas não encolhem além do conteúdo, nem com `width`.
        let bw = if s.display == Display::Table {
            bw.max(self.out.rect.w)
        } else {
            bw
        };
        let base = self.out.base.map(|(first, last)| {
            mt + if s.display == Display::InlineBlock || self.doc.is_tag(node, "button") {
                last
            } else {
                first
            }
        });
        // `overflow` diferente de `visible` num inline-block: a borda de baixo.
        let base = base.filter(|_| s.display != Display::InlineBlock || !s.clips());
        Atomic {
            w: ml + bw + mr,
            h: mt + h + mb,
            base,
            valign: s.valign,
            lh: self.line_h(s),
            from,
            to: self.mark(),
            node,
        }
    }

    /// Largura (border box) de uma caixa que encolhe até o conteúdo:
    /// inline-block, flutuante, item sem esticar.
    pub(crate) fn fit_width(&self, node: NodeId, s: &'a ComputedStyle, avail: f32) -> f32 {
        let hz = self.horizontal(node, s, avail);
        let bp = hz.bp();
        if self.is_replaced(node) {
            return bp
                + self
                    .replaced_size(node, s, avail, self.cb_h, Force::default())
                    .0;
        }
        if !s.width.is_auto() {
            return bp + hz.w;
        }
        let margins = hz.ml + hz.mr;
        let max = self.max_content(node) - margins;
        let room = (avail - margins).max(0.0);
        let mut bw = if max <= room {
            max
        } else {
            room.max((self.min_content(node) - margins).min(max))
        };
        if let Some(mx) = self.width_of(node, s, s.max_width, avail, room) {
            bw = bw.min(mx);
        }
        if let Some(mn) = self.width_of(node, s, s.min_width, avail, room) {
            bw = bw.max(mn);
        }
        bw.max(bp)
    }
}

/// Border box de uma caixa inline numa linha de base `base`.
fn inline_rect(b: &IBox<'_>, sp: &Span, x: f32, base: f32) -> Rect {
    let s = b.s;
    let top = base - b.asc - b.vpad[0] - s.border_width[TOP];
    let bottom = base + b.desc + b.vpad[1] + s.border_width[BOTTOM];
    Rect::new(x + sp.x0, top, (sp.x1 - sp.x0).max(0.0), bottom - top)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_unicode::linebreak::{breaks, Break, Options, Strictness, WordBreak};

    /// O atalho só pode responder "não quebra" quando a UAX #14 concorda.
    #[test]
    fn shortcut_agrees_with_uax14() {
        let set = "aZ9éçßž([\"'.,;:!?)]-/%$×÷«»ªº—…中";
        let abc: Vec<char> = set.chars().collect();
        let mut seen = 0;
        for word_break in [WordBreak::Normal, WordBreak::KeepAll] {
            for strictness in [Strictness::Normal, Strictness::Loose, Strictness::Strict] {
                let o = Options {
                    strictness,
                    word_break,
                    css: true,
                };
                for i in 0..abc.len().pow(4) {
                    let mut k = i;
                    let w: Vec<char> = (0..4)
                        .map(|_| {
                            let c = abc[k % abc.len()];
                            k /= abc.len();
                            c
                        })
                        .collect();
                    if never_breaks(&w.iter().collect::<String>()) {
                        seen += 1;
                        let b = breaks(&w, &o);
                        assert!(b[1..4].iter().all(|b| *b == Break::None), "{w:?}: {b:?}");
                    }
                }
            }
        }
        assert!(seen > 1000);
        assert!(never_breaks("República,") && !never_breaks("bem-vindo"));
    }
}
