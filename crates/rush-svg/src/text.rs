//! `<text>` e `<tspan>`: trechos com posição, alinhamento e tamanho próprios,
//! desenhados pelos contornos dos glifos (assim giram, escalam, recebem
//! degradê e contorno como qualquer forma).

use std::cell::OnceCell;
use std::rc::Rc;
use std::sync::OnceLock;

use rush_css::{parse_value, Value};
use rush_dom::{ElementData, NodeData, NodeId};
use rush_gfx::{family, FontSpec, OutlineSeg, TextMeasurer};

use crate::path::{cubic, nums, Mat};
use crate::raster::{Poly, Pt};
use crate::{at, css_len, Ctx, Paint, Pres};

/// Fontes de quem não tem as de um documento à mão.
pub type SystemText = fn() -> Option<Rc<dyn TextMeasurer>>;

static SYSTEM: OnceLock<SystemText> = OnceLock::new();

thread_local! {
    static OWN: OnceCell<Option<Rc<dyn TextMeasurer>>> = const { OnceCell::new() };
}

/// Diz de onde vêm as fontes dos desenhos avulsos (`<img src="x.svg">`,
/// favicons), que não enxergam as da página. Vale a primeira chamada; cada
/// thread abre as suas quando encontra o primeiro texto.
pub fn set_system_text(make: SystemText) {
    let _ = SYSTEM.set(make);
}

fn system_text() -> Option<Rc<dyn TextMeasurer>> {
    OWN.with(|o| o.get_or_init(|| SYSTEM.get().and_then(|f| f())).clone())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Anchor {
    Start,
    Middle,
    End,
}

/// Linha do texto que fica em `y` (`dominant-baseline`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Baseline {
    Alphabetic,
    Middle,
    Central,
    Hanging,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Type {
    pub font: FontSpec,
    pub anchor: Anchor,
    pub baseline: Baseline,
}

impl Default for Type {
    fn default() -> Self {
        let mut font = FontSpec::new(16.0);
        font.families[0] = family::SERIF;
        Type {
            font,
            anchor: Anchor::Start,
            baseline: Baseline::Alphabetic,
        }
    }
}

impl Type {
    /// Aplica `text-anchor` ou `dominant-baseline`.
    pub fn set_place(&mut self, k: &str, v: &Value) {
        let word = |w: &str| v.is_ident(w);
        if k == "text-anchor" {
            self.anchor = match () {
                _ if word("start") => Anchor::Start,
                _ if word("middle") => Anchor::Middle,
                _ if word("end") => Anchor::End,
                _ => self.anchor,
            };
            return;
        }
        self.baseline = match () {
            _ if word("middle") => Baseline::Middle,
            _ if word("central") => Baseline::Central,
            _ if word("hanging") => Baseline::Hanging,
            _ if word("text-before-edge") || word("text-top") => Baseline::Top,
            _ if word("text-after-edge") || word("text-bottom") || word("ideographic") => {
                Baseline::Bottom
            }
            _ if word("auto") || word("alphabetic") => Baseline::Alphabetic,
            _ => self.baseline,
        };
    }

    /// Propriedades de fonte de um desenho sem os estilos da página.
    pub fn set_font(&mut self, k: &str, v: &[Value]) {
        let Some(first) = v.first() else { return };
        let word = |w: &str| first.is_ident(w);
        let f = &mut self.font;
        match k {
            "font-size" => {
                let em = f.size;
                let px = match first {
                    Value::Dim(n, u) if &**u == "em" => Some(n * em),
                    Value::Percent(p) => Some(p / 100.0 * em),
                    v => css_len(v, em),
                };
                f.size = px.filter(|p| *p >= 0.0).unwrap_or(em);
            }
            "font-weight" => {
                f.weight = match first {
                    Value::Number(n) => n.clamp(1.0, 1000.0) as u16,
                    _ if word("bold") => 700,
                    _ if word("normal") => 400,
                    _ if word("bolder") => (f.weight + 300).min(900),
                    _ if word("lighter") => f.weight.saturating_sub(300).max(100),
                    _ => f.weight,
                };
                f.bold = f.weight >= 600;
            }
            "font-style" => f.italic = word("italic") || word("oblique"),
            "font-family" => {
                let mut ids = [0u32; 4];
                let mut n = 0;
                let mut name = String::new();
                let mut end = |name: &mut String| {
                    if !name.is_empty() && n < 4 {
                        ids[n] = family::id(name);
                        n += 1;
                    }
                    name.clear();
                };
                for v in v {
                    match v {
                        Value::Comma => end(&mut name),
                        Value::Str(s) => name.push_str(s),
                        v => {
                            if let Some(i) = v.ident() {
                                if !name.is_empty() {
                                    name.push(' ');
                                }
                                name.push_str(i);
                            }
                        }
                    }
                }
                end(&mut name);
                f.mono = ids[0] == family::MONOSPACE;
                if ids[0] != 0 {
                    f.families = ids;
                }
            }
            "letter-spacing" => {
                f.letter_spacing = match first {
                    Value::Dim(n, u) if &**u == "em" => n * f.size,
                    v => css_len(v, f.size).unwrap_or(0.0),
                }
            }
            _ => {}
        }
    }
}

/// Texto de um mesmo elemento, sem posição imposta no meio.
struct Piece {
    text: String,
    pres: Pres,
    /// Posição absoluta: começa um novo bloco de alinhamento.
    x: Option<f32>,
    y: Option<f32>,
    dx: f32,
    dy: f32,
}

/// Listas `x`, `y`, `dx` e `dy` em vigor, e onde cada uma começou.
#[derive(Clone, Default)]
struct Lists {
    from: usize,
    v: [Vec<f32>; 4],
}

struct Flow {
    pieces: Vec<Piece>,
    /// Caracteres já postos.
    count: usize,
    /// O último posto foi um espaço (ou ainda não há nada).
    space: bool,
}

/// Contornos com a pintura do trecho a que pertencem.
pub(crate) type Painted = Vec<(Pres, Vec<Poly>)>;

impl Ctx<'_> {
    /// Os trechos de um `<text>`, em polilinhas no espaço do usuário.
    pub(crate) fn text_shapes(&self, n: NodeId, e: &ElementData, p: &Pres, tol: f32) -> Painted {
        let own;
        let m: &dyn TextMeasurer = match self.text {
            Some(m) => m,
            None => match system_text() {
                Some(m) => {
                    own = m;
                    &*own
                }
                None => return Vec::new(),
            },
        };
        let mut flow = Flow {
            pieces: Vec::new(),
            count: 0,
            space: true,
        };
        self.collect(n, e, p, &mut vec![], &mut flow, 0);
        // O espaço do fim não conta para o alinhamento.
        if let Some(l) = flow.pieces.last_mut() {
            if l.text.ends_with(' ') {
                l.text.pop();
            }
        }
        let mut out: Painted = Vec::new();
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let total = self.geo(n, e, "textLength", self.view.0);
        let glyphs_only = at(e, "lengthAdjust").is_some_and(|v| v.trim() == "spacingAndGlyphs");
        let pieces = &flow.pieces;
        let mut i = 0;
        while i < pieces.len() {
            // Um bloco vai até a próxima posição absoluta.
            let more = pieces[i + 1..]
                .iter()
                .position(|p| p.x.is_some() || p.y.is_some());
            let end = more.map_or(pieces.len(), |k| i + 1 + k);
            let block = &pieces[i..end];
            let runs: Vec<Run> = block.iter().map(|p| Run::new(m, p)).collect();
            let width: f32 = runs.iter().zip(block).map(|(r, p)| r.width + p.dx).sum();
            // `textLength`: a folga vai entre as letras, ou estica tudo.
            let chars: usize = block.iter().map(|p| p.text.chars().count()).sum();
            let (mut gap, mut wide) = (0.0, 1.0);
            if let Some(t) = total.filter(|t| *t > 0.0 && end == pieces.len() && i == 0) {
                if glyphs_only && width > 0.0 {
                    wide = t / width;
                } else if chars > 1 {
                    gap = (t - width) / (chars - 1) as f32;
                }
            }
            let shown = width * wide + gap * chars.saturating_sub(1) as f32;
            x = block[0].x.unwrap_or(x);
            y = block[0].y.unwrap_or(y);
            x -= match block[0].pres.text.anchor {
                Anchor::Start => 0.0,
                Anchor::Middle => shown / 2.0,
                Anchor::End => shown,
            };
            for (r, p) in runs.iter().zip(block) {
                x += p.dx * wide;
                y += p.dy;
                if p.pres.visible {
                    r.polys(m, p, (x, y), (gap, wide), tol, &mut out);
                }
                x += r.width * wide + gap * p.text.chars().count() as f32;
            }
            i = end;
        }
        out
    }

    fn collect(
        &self,
        n: NodeId,
        e: &ElementData,
        p: &Pres,
        lists: &mut Vec<Lists>,
        flow: &mut Flow,
        depth: u32,
    ) {
        let list = |k: &str, base: f32| -> Vec<f32> {
            let Some(v) = at(e, k) else { return Vec::new() };
            if v.contains(|c: char| c == '%' || c.is_ascii_alphabetic()) {
                let em = p.text.font.size;
                return v
                    .split(|c: char| c.is_ascii_whitespace() || c == ',')
                    .filter(|t| !t.is_empty())
                    .filter_map(|t| match t.strip_suffix("em") {
                        Some(n) => n.parse::<f32>().ok().map(|n| n * em),
                        None => css_len(parse_value(t).first()?, base),
                    })
                    .collect();
            }
            nums(v)
        };
        let (vw, vh) = self.view;
        lists.push(Lists {
            from: flow.count,
            v: [list("x", vw), list("y", vh), list("dx", vw), list("dy", vh)],
        });
        for c in self.doc.children(n) {
            match self.doc.data(c) {
                NodeData::Text(t) => push_text(t, p, lists, flow),
                NodeData::Element(ce) if depth < 16 => {
                    if !matches!(&*ce.tag, "tspan" | "a") {
                        continue;
                    }
                    let (cp, own) = self.pres(c, ce, p);
                    if !own.hidden {
                        self.collect(c, ce, &cp, lists, flow, depth + 1);
                    }
                }
                _ => {}
            }
        }
        lists.pop();
    }
}

fn push_text(t: &str, p: &Pres, lists: &[Lists], flow: &mut Flow) {
    let mut open = false;
    for c in t.chars() {
        let c = if c.is_ascii_whitespace() { ' ' } else { c };
        if c == ' ' && flow.space {
            continue;
        }
        flow.space = c == ' ';
        // A lista do elemento mais próximo que ainda tem um valor para aqui.
        let get = |k: usize| {
            let own = |l: &Lists| l.v[k].get(flow.count - l.from).copied();
            lists.iter().rev().find_map(own)
        };
        let (x, y) = (get(0), get(1));
        let (dx, dy) = (get(2).unwrap_or(0.0), get(3).unwrap_or(0.0));
        flow.count += 1;
        let moved = x.is_some() || y.is_some() || dx != 0.0 || dy != 0.0;
        match flow.pieces.last_mut() {
            Some(l) if open && !moved => l.text.push(c),
            _ => flow.pieces.push(Piece {
                text: c.to_string(),
                pres: p.clone(),
                x,
                y,
                dx,
                dy,
            }),
        }
        open = true;
    }
}

/// Um trecho medido. As fontes são lidas num tamanho comum e o resto é
/// escala: o texto de um desenho pode ter 0,1 ou 2000 unidades de altura.
struct Run {
    font: FontSpec,
    k: f32,
    width: f32,
}

impl Run {
    fn new(m: &dyn TextMeasurer, p: &Piece) -> Run {
        let mut font = p.pres.text.font;
        let mut k = 1.0;
        if !(8.0..=200.0).contains(&font.size) {
            k = (font.size / 64.0).max(1e-6);
            font.size = 64.0;
            font.letter_spacing /= k;
            font.word_spacing /= k;
        }
        Run {
            width: m.advance(&p.text, &font) * k,
            font,
            k,
        }
    }

    fn polys(
        &self,
        m: &dyn TextMeasurer,
        p: &Piece,
        (x, y): Pt,
        (gap, wide): (f32, f32),
        tol: f32,
        out: &mut Painted,
    ) {
        let k = self.k;
        let lm = m.line_metrics(&self.font);
        let up = match p.pres.text.baseline {
            Baseline::Alphabetic => 0.0,
            Baseline::Middle => m.x_height(&self.font) / 2.0,
            Baseline::Central => (lm.ascent - lm.descent) / 2.0,
            Baseline::Hanging => lm.ascent * 0.8,
            Baseline::Top => lm.ascent,
            Baseline::Bottom => -lm.descent,
        };
        let mut plain = Vec::new();
        for g in m.outlines(&p.text, &self.font) {
            let to = Mat([
                k * wide,
                0.0,
                0.0,
                k,
                x + g.x * k * wide + gap * g.char as f32,
                y + (g.y + up) * k,
            ]);
            let Some(c) = g.color else {
                flatten(&g.segs, to, tol, &mut plain);
                continue;
            };
            // Camada de emoji: a cor é dela, sem contorno.
            let mut polys = Vec::new();
            flatten(&g.segs, to, tol, &mut polys);
            let pres = Pres {
                fill: Paint::Color(c),
                stroke: Paint::None,
                ..p.pres.clone()
            };
            out.push((pres, polys));
        }
        if !plain.is_empty() {
            out.push((p.pres.clone(), plain));
        }
    }
}

/// Contornos em polilinhas fechadas.
fn flatten(segs: &[OutlineSeg], to: Mat, tol: f32, out: &mut Vec<Poly>) {
    let mut cur: Vec<Pt> = Vec::new();
    let mut close = |cur: &mut Vec<Pt>| {
        if cur.len() > 2 {
            let first = cur[0];
            cur.push(first);
            out.push((std::mem::take(cur), true));
        }
        cur.clear();
    };
    for s in segs {
        let p = |v: [f32; 2]| to.apply(v[0], v[1]);
        let last = cur.last().copied();
        match (*s, last) {
            (OutlineSeg::Move(a), _) => {
                close(&mut cur);
                cur.push(p(a));
            }
            (OutlineSeg::Line(a), Some(_)) => cur.push(p(a)),
            (OutlineSeg::Quad(c, a), Some(o)) => {
                let (c, a) = (p(c), p(a));
                let mid = |q: Pt| (q.0 + (c.0 - q.0) * 2.0 / 3.0, q.1 + (c.1 - q.1) * 2.0 / 3.0);
                cubic(&mut cur, o, mid(o), mid(a), a, tol);
            }
            (OutlineSeg::Cubic(b, c, a), Some(o)) => cubic(&mut cur, o, p(b), p(c), p(a), tol),
            _ => {}
        }
    }
    close(&mut cur);
}
