//! Interpretador dos fluxos de conteúdo: desenha num `Context2D` ou só
//! recolhe o texto com a posição.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rush_canvas::{
    Composite, Context2D, FillRule, LineCap, LineJoin, Paint, Path, Pattern, Repeat,
};
use rush_gfx::{Affine, Color as Rgba, Image};

use crate::color::Space;
use crate::file::File;
use crate::font::{Char, Font, Fonts};
use crate::func::Func;
use crate::image;
use crate::obj::{Dict, Lexer, Obj, Stream, Token};
use crate::shading::Shading;

/// Aninhamento de formulários, padrões e glifos Type 3.
const MAX_DEPTH: u32 = 14;
const MAX_GSTATE: usize = 512;
/// Operadores de uma página inteira (com os formulários).
const MAX_OPS: u64 = 30_000_000;
/// Pixels somados das camadas de transparência de uma página.
const MAX_LAYER_PIXELS: u64 = 1 << 30;

#[derive(Clone)]
struct Color {
    space: Rc<Space>,
    comps: Vec<f32>,
    rgb: [u8; 3],
    pattern: Option<Obj>,
}

impl Color {
    fn new(space: Rc<Space>, comps: Vec<f32>) -> Color {
        Color {
            rgb: space.rgb(&comps),
            space,
            comps,
            pattern: None,
        }
    }

    fn black() -> Color {
        Color::new(Rc::new(Space::Gray), vec![0.0])
    }
}

#[derive(Clone)]
struct Gs {
    ctm: Affine,
    fill: Color,
    stroke: Color,
    fill_alpha: f32,
    stroke_alpha: f32,
    width: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dash: (Vec<f32>, f32),
    blend: Composite,
    smask: Option<Rc<Vec<f32>>>,
    font: Option<Rc<Font>>,
    size: f32,
    char_space: f32,
    word_space: f32,
    scale: f32,
    leading: f32,
    rise: f32,
    mode: i64,
}

impl Gs {
    fn new(ctm: Affine) -> Gs {
        Gs {
            ctm,
            fill: Color::black(),
            stroke: Color::black(),
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: (Vec::new(), 0.0),
            blend: Composite::SourceOver,
            smask: None,
            font: None,
            size: 0.0,
            char_space: 0.0,
            word_space: 0.0,
            scale: 1.0,
            leading: 0.0,
            rise: 0.0,
            mode: 0,
        }
    }
}

/// Um caractere posicionado (em px da página na escala pedida).
#[derive(Clone, Debug)]
pub struct Glyph {
    pub text: String,
    /// Origem na linha de base.
    pub x: f32,
    pub y: f32,
    /// Vetor do avanço.
    pub dx: f32,
    pub dy: f32,
    /// Altura do corpo.
    pub size: f32,
    pub ascent: f32,
    pub descent: f32,
}

/// O que vale para todas as páginas de um documento.
pub struct Shared<'a> {
    pub file: &'a File,
    pub fonts: &'a dyn Fonts,
    /// Fontes já carregadas, pelo número do objeto.
    pub cache: &'a std::cell::RefCell<HashMap<u32, Rc<Font>>>,
    /// Grupos de conteúdo opcional desligados.
    pub hidden: &'a std::collections::HashSet<u32>,
    pub cancel: Option<&'a AtomicBool>,
    pub deadline: Option<Instant>,
}

pub struct Run<'a> {
    s: &'a Shared<'a>,
    cv: Context2D,
    gs: Gs,
    stack: Vec<Gs>,
    /// CTM do fluxo de conteúdo atual (o espaço dos padrões).
    base: Affine,
    res: Vec<Rc<Dict>>,
    depth: u32,
    /// Fluxos em execução, pelo lugar dos dados: um que se usa (direto ou por
    /// outro) não entra de novo.
    active: Vec<(usize, usize)>,
    ops: u64,
    layers: u64,
    paint: bool,
    pub glyphs: Option<Vec<Glyph>>,
    path: Path,
    /// Início e ponto atual do subcaminho.
    at: (f32, f32),
    from: (f32, f32),
    pending_clip: Option<FillRule>,
    tm: Affine,
    tlm: Affine,
    text_clip: Option<Path>,
    /// Marcações abertas: esta esconde?
    marks: Vec<Mark>,
    off: u32,
    /// Glifos e padrões sem cor: operadores de cor não valem.
    fixed_color: bool,
    stopped: bool,
    last_mask: Option<(usize, Affine, Rc<Vec<f32>>)>,
}

struct Mark {
    hides: bool,
    /// Glifo em que começou um `ActualText` e o texto dele.
    actual: Option<(usize, String)>,
}

fn rgba(c: [u8; 3]) -> Rgba {
    Rgba {
        r: c[0],
        g: c[1],
        b: c[2],
        a: 255,
    }
}

pub fn matrix(v: &[f32]) -> Option<Affine> {
    match v {
        [a, b, c, d, e, f] => Some(Affine::new(*a, *b, *c, *d, *e, *f)),
        _ => None,
    }
}

fn blend(n: &str) -> Composite {
    match n {
        "Multiply" => Composite::Multiply,
        "Screen" => Composite::Screen,
        "Overlay" => Composite::Overlay,
        "Darken" => Composite::Darken,
        "Lighten" => Composite::Lighten,
        "ColorDodge" => Composite::ColorDodge,
        "ColorBurn" => Composite::ColorBurn,
        "HardLight" => Composite::HardLight,
        "SoftLight" => Composite::SoftLight,
        "Difference" => Composite::Difference,
        "Exclusion" => Composite::Exclusion,
        "Hue" => Composite::Hue,
        "Saturation" => Composite::Saturation,
        "Color" => Composite::Color,
        "Luminosity" => Composite::Luminosity,
        _ => Composite::SourceOver,
    }
}

impl<'a> Run<'a> {
    pub fn new(s: &'a Shared<'a>, cv: Context2D, base: Affine, paint: bool) -> Run<'a> {
        Run {
            s,
            cv,
            gs: Gs::new(base),
            stack: Vec::new(),
            base,
            res: Vec::new(),
            depth: 0,
            active: Vec::new(),
            ops: 0,
            layers: 0,
            paint,
            glyphs: (!paint).then(Vec::new),
            path: Path::new(),
            at: (0.0, 0.0),
            from: (0.0, 0.0),
            pending_clip: None,
            tm: Affine::IDENTITY,
            tlm: Affine::IDENTITY,
            text_clip: None,
            marks: Vec::new(),
            off: 0,
            fixed_color: false,
            stopped: false,
            last_mask: None,
        }
    }

    pub fn finish(self) -> (Image, Option<Vec<Glyph>>) {
        let img = self.cv.image().clone();
        (img, self.glyphs)
    }

    /// Parou antes do fim (tempo, limite ou cancelamento)?
    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn resource(&self, kind: &str, name: &str) -> Obj {
        for r in self.res.iter().rev() {
            let d = self.s.file.get(r, kind);
            if let Some(v) = d.dict().and_then(|d| d.get(name)) {
                return v.clone();
            }
        }
        Obj::Null
    }

    fn spaces(&self) -> Option<Rc<Dict>> {
        match self.s.file.get(self.res.last()?, "ColorSpace") {
            Obj::Dict(d) => Some(d),
            _ => None,
        }
    }

    fn halt(&mut self) -> bool {
        if self.stopped {
            return true;
        }
        let late = self.s.deadline.is_some_and(|d| Instant::now() > d);
        let cancelled = self.s.cancel.is_some_and(|c| c.load(Ordering::Relaxed));
        self.stopped = late || cancelled || self.ops > MAX_OPS;
        self.stopped
    }

    /// Executa o conteúdo (já decodificado) de um formulário, padrão ou glifo.
    fn execute(&mut self, s: &Stream, data: &[u8], res: Option<Rc<Dict>>) {
        let key = (s.data.as_ptr() as usize, s.data.len());
        if self.active.contains(&key) {
            return;
        }
        self.active.push(key);
        self.content(data, res);
        self.active.pop();
    }

    /// Executa um fluxo de conteúdo com os recursos `res`.
    pub fn content(&mut self, data: &[u8], res: Option<Rc<Dict>>) {
        if self.depth >= MAX_DEPTH {
            return;
        }
        self.depth += 1;
        let pushed = res.is_some();
        self.res.extend(res);
        let level = self.stack.len();
        let marks = self.marks.len();
        let mut lx = Lexer::new(data, 0);
        let mut args: Vec<Obj> = Vec::new();
        while let Some(t) = lx.token() {
            match t {
                Token::Word(w) => {
                    self.ops += 1;
                    if self.ops % 64 == 0 && self.halt() {
                        break;
                    }
                    if &*w == "BI" {
                        self.inline_image(&mut lx);
                    } else {
                        self.op(&w, &args, level);
                    }
                    args.clear();
                }
                t => {
                    if let Some(o) = lx.finish_plain(t) {
                        args.push(o);
                        if args.len() > 4096 {
                            args.clear();
                        }
                    }
                }
            }
        }
        while self.stack.len() > level {
            self.pop();
        }
        while self.marks.len() > marks {
            self.end_mark();
        }
        if pushed {
            self.res.pop();
        }
        self.depth -= 1;
    }

    fn push(&mut self) {
        if self.stack.len() < MAX_GSTATE {
            self.stack.push(self.gs.clone());
            self.cv.save();
        }
    }

    fn pop(&mut self) {
        if let Some(g) = self.stack.pop() {
            self.gs = g;
            self.cv.restore();
        }
    }

    fn op(&mut self, w: &str, a: &[Obj], level: usize) {
        let n = |i: usize| a.get(i).and_then(Obj::f32).unwrap_or(0.0);
        let name = |i: usize| a.get(i).and_then(Obj::name).unwrap_or("");
        match w {
            // Estado.
            "q" => self.push(),
            "Q" => {
                if self.stack.len() > level {
                    self.pop();
                }
            }
            "cm" => {
                let m = Affine::new(n(0), n(1), n(2), n(3), n(4), n(5));
                self.gs.ctm = self.gs.ctm.then(&m);
            }
            "w" => self.gs.width = n(0).abs(),
            "J" => {
                self.gs.cap = match n(0) as i32 {
                    1 => LineCap::Round,
                    2 => LineCap::Square,
                    _ => LineCap::Butt,
                }
            }
            "j" => {
                self.gs.join = match n(0) as i32 {
                    1 => LineJoin::Round,
                    2 => LineJoin::Bevel,
                    _ => LineJoin::Miter,
                }
            }
            "M" => self.gs.miter = n(0).max(1.0),
            "d" => self.set_dash(a.first(), n(1)),
            "gs" => self.ext_gstate(name(0)),
            // Caminho.
            "m" => {
                self.at = (n(0), n(1));
                self.from = self.at;
                self.path.move_to(n(0), n(1));
            }
            "l" => {
                self.at = (n(0), n(1));
                self.path.line_to(n(0), n(1));
            }
            "c" => {
                self.at = (n(4), n(5));
                self.path.bezier_to(n(0), n(1), n(2), n(3), n(4), n(5));
            }
            "v" => {
                let p = self.at;
                self.at = (n(2), n(3));
                self.path.bezier_to(p.0, p.1, n(0), n(1), n(2), n(3));
            }
            "y" => {
                self.at = (n(2), n(3));
                self.path.bezier_to(n(0), n(1), n(2), n(3), n(2), n(3));
            }
            "h" => {
                self.path.close();
                self.at = self.from;
            }
            "re" => {
                self.path.rect(n(0), n(1), n(2), n(3));
                self.at = (n(0), n(1));
                self.from = self.at;
            }
            "S" => self.paint_path(None, true),
            "s" => {
                self.path.close();
                self.paint_path(None, true);
            }
            "f" | "F" => self.paint_path(Some(FillRule::NonZero), false),
            "f*" => self.paint_path(Some(FillRule::EvenOdd), false),
            "B" => self.paint_path(Some(FillRule::NonZero), true),
            "B*" => self.paint_path(Some(FillRule::EvenOdd), true),
            "b" => {
                self.path.close();
                self.paint_path(Some(FillRule::NonZero), true);
            }
            "b*" => {
                self.path.close();
                self.paint_path(Some(FillRule::EvenOdd), true);
            }
            "n" => self.paint_path(None, false),
            "W" => self.pending_clip = Some(FillRule::NonZero),
            "W*" => self.pending_clip = Some(FillRule::EvenOdd),
            // Cor.
            "g" | "G" | "rg" | "RG" | "k" | "K" => {
                let (s, k) = match w {
                    "g" | "G" => (Space::Gray, 1),
                    "rg" | "RG" => (Space::Rgb, 3),
                    _ => (Space::Cmyk, 4),
                };
                let c = Color::new(Rc::new(s), (0..k).map(n).collect());
                self.set_color(c, w.as_bytes()[0].is_ascii_uppercase());
            }
            "cs" | "CS" => {
                let spaces = self.spaces();
                if let Some(o) = a.first() {
                    if let Some(s) = Space::new(self.s.file, o, spaces.as_deref()) {
                        let c = s.initial();
                        self.set_color(Color::new(s, c), w == "CS");
                    }
                }
            }
            "sc" | "scn" | "SC" | "SCN" => {
                let stroke = w.starts_with('S');
                let cur = if stroke {
                    &self.gs.stroke
                } else {
                    &self.gs.fill
                };
                let comps: Vec<f32> = a.iter().filter_map(Obj::f32).collect();
                let mut c = Color {
                    space: Rc::clone(&cur.space),
                    comps,
                    rgb: [0; 3],
                    pattern: None,
                };
                match &*c.space {
                    Space::Pattern(b) => {
                        if let Some(p) = a.last().and_then(Obj::name) {
                            c.pattern = Some(self.s.file.resolve(&self.resource("Pattern", p)));
                        }
                        if let Some(b) = b {
                            c.rgb = b.rgb(&c.comps);
                        }
                    }
                    s => c.rgb = s.rgb(&c.comps),
                }
                self.set_color(c, stroke);
            }
            "sh" => {
                let o = self.resource("Shading", name(0));
                if self.paint && self.off == 0 {
                    let spaces = self.spaces();
                    if let Some(s) = Shading::new(self.s.file, &o, spaces.as_deref()) {
                        let ctm = self.gs.ctm;
                        self.shade(&s, &ctm, self.gs.fill_alpha, false);
                    }
                }
            }
            // Texto.
            "BT" => {
                self.tm = Affine::IDENTITY;
                self.tlm = self.tm;
            }
            "ET" => {
                if let Some(p) = self.text_clip.take() {
                    self.cv.set_transform(Affine::IDENTITY);
                    self.cv.clip(Some(&p), FillRule::NonZero);
                }
            }
            "Tc" => self.gs.char_space = n(0),
            "Tw" => self.gs.word_space = n(0),
            "Tz" => self.gs.scale = n(0) / 100.0,
            "TL" => self.gs.leading = n(0),
            "Ts" => self.gs.rise = n(0),
            "Tr" => self.gs.mode = n(0) as i64,
            "Tf" => {
                self.gs.size = n(1);
                self.gs.font = self.font(&self.resource("Font", name(0)));
            }
            "Td" => self.next_line(n(0), n(1)),
            "TD" => {
                self.gs.leading = -n(1);
                self.next_line(n(0), n(1));
            }
            "Tm" => {
                self.tm = Affine::new(n(0), n(1), n(2), n(3), n(4), n(5));
                self.tlm = self.tm;
            }
            "T*" => self.next_line(0.0, -self.gs.leading),
            "Tj" => {
                if let Some(s) = a.first().and_then(Obj::str) {
                    self.show(s);
                }
            }
            "'" => {
                self.next_line(0.0, -self.gs.leading);
                if let Some(s) = a.first().and_then(Obj::str) {
                    self.show(s);
                }
            }
            "\"" => {
                self.gs.word_space = n(0);
                self.gs.char_space = n(1);
                self.next_line(0.0, -self.gs.leading);
                if let Some(s) = a.get(2).and_then(Obj::str) {
                    self.show(s);
                }
            }
            "TJ" => {
                for o in a.first().and_then(Obj::array).unwrap_or(&[]) {
                    match o {
                        Obj::Str(s) => self.show(s),
                        o => {
                            let d = -o.f32().unwrap_or(0.0) / 1000.0 * self.gs.size;
                            let vertical = self.gs.font.as_ref().is_some_and(|f| f.vertical);
                            let t = if vertical {
                                Affine::translate(0.0, d)
                            } else {
                                Affine::translate(d * self.gs.scale, 0.0)
                            };
                            self.tm = self.tm.then(&t);
                        }
                    }
                }
            }
            // Objetos externos e marcações.
            "Do" => {
                let o = self.s.file.resolve(&self.resource("XObject", name(0)));
                if let Obj::Stream(s) = o {
                    self.xobject(&s);
                }
            }
            "BMC" => self.marks.push(Mark {
                hides: false,
                actual: None,
            }),
            "BDC" => self.begin_mark(name(0), a.get(1)),
            "EMC" => self.end_mark(),
            // Glifo Type 3 sem cor própria.
            "d1" => self.fixed_color = true,
            _ => {}
        }
    }

    fn set_color(&mut self, c: Color, stroke: bool) {
        if self.fixed_color {
            return;
        }
        if stroke {
            self.gs.stroke = c;
        } else {
            self.gs.fill = c;
        }
    }

    fn set_dash(&mut self, a: Option<&Obj>, phase: f32) {
        let v: Vec<f32> = a
            .and_then(Obj::array)
            .unwrap_or(&[])
            .iter()
            .take(64)
            .map(|o| self.s.file.resolve(o).f32().unwrap_or(0.0).max(0.0))
            .collect();
        let v = if v.iter().sum::<f32>() > 0.0 {
            v
        } else {
            Vec::new()
        };
        self.gs.dash = (v, phase);
    }

    fn begin_mark(&mut self, tag: &str, props: Option<&Obj>) {
        let raw = match props {
            Some(Obj::Name(n)) => self.resource("Properties", n),
            Some(o) => o.clone(),
            None => Obj::Null,
        };
        let hides = tag == "OC" && self.optional_off(&raw);
        let d = self.s.file.resolve(&raw);
        let actual = d
            .dict()
            .map(|d| self.s.file.get(d, "ActualText"))
            .and_then(|o| Some(crate::obj::text(o.str()?)));
        let at = self.glyphs.as_ref().map_or(0, Vec::len);
        self.off += hides as u32;
        self.marks.push(Mark {
            hides,
            actual: actual.map(|t| (at, t)),
        });
    }

    fn end_mark(&mut self) {
        let Some(m) = self.marks.pop() else { return };
        self.off -= m.hides as u32;
        if let (Some((at, t)), Some(g)) = (m.actual, self.glyphs.as_mut()) {
            // O texto todo fica no 1º glifo do trecho.
            if let Some((first, rest)) = g.get_mut(at..).and_then(<[Glyph]>::split_first_mut) {
                first.text = t;
                if let Some(l) = rest.last() {
                    first.dx = l.x + l.dx - first.x;
                    first.dy = l.y + l.dy - first.y;
                }
                g.truncate(at + 1);
            }
        }
    }

    /// Conteúdo opcional desligado (`OCG` ou `OCMD`)?
    fn optional_off(&self, o: &Obj) -> bool {
        let f = self.s.file;
        let off = |o: &Obj| matches!(o, Obj::Ref(i) if self.s.hidden.contains(&i.num));
        if off(o) {
            return true;
        }
        let d = f.resolve(o);
        let Some(d) = d.dict().filter(|d| d.name("Type") == Some("OCMD")) else {
            return false;
        };
        let Some(g) = d.get("OCGs") else { return false };
        let list = match f.resolve(g) {
            Obj::Array(a) => a.to_vec(),
            _ => vec![g.clone()],
        };
        if list.is_empty() {
            return false;
        }
        match f.get(d, "P").name().unwrap_or("AnyOn") {
            "AllOn" => list.iter().any(off),
            "AnyOff" => !list.iter().any(off),
            "AllOff" => !list.iter().all(off),
            _ => list.iter().all(off),
        }
    }

    fn ext_gstate(&mut self, name: &str) {
        let f = self.s.file;
        let d = f.resolve(&self.resource("ExtGState", name));
        let Some(d) = d.dict() else { return };
        for (k, v) in &d.0 {
            let v = f.resolve(v);
            match &**k {
                "LW" => self.gs.width = v.f32().unwrap_or(1.0).abs(),
                "LC" => self.op("J", &[v], 0),
                "LJ" => self.op("j", &[v], 0),
                "ML" => self.op("M", &[v], 0),
                "D" => {
                    if let Some(a) = v.array() {
                        let p = a.get(1).and_then(Obj::f32).unwrap_or(0.0);
                        self.set_dash(a.first().map(|o| f.resolve(o)).as_ref(), p);
                    }
                }
                "Font" => {
                    if let Some([r, s, ..]) = v.array() {
                        self.gs.font = self.font(r);
                        self.gs.size = f.resolve(s).f32().unwrap_or(1.0);
                    }
                }
                "ca" => self.gs.fill_alpha = v.f32().unwrap_or(1.0).clamp(0.0, 1.0),
                "CA" => self.gs.stroke_alpha = v.f32().unwrap_or(1.0).clamp(0.0, 1.0),
                "BM" => {
                    let n = match &v {
                        Obj::Array(a) => a.first().map(|o| f.resolve(o)).unwrap_or_default(),
                        v => v.clone(),
                    };
                    self.gs.blend = blend(n.name().unwrap_or("Normal"));
                }
                "SMask" => {
                    self.gs.smask = match v.dict() {
                        Some(m) if self.paint => self.soft_mask(m),
                        _ => None,
                    }
                }
                _ => {}
            }
        }
    }

    fn font(&self, o: &Obj) -> Option<Rc<Font>> {
        let load = || {
            let d = self.s.file.resolve(o);
            Some(Rc::new(Font::new(self.s.file, d.dict()?, self.s.fonts)))
        };
        let Obj::Ref(i) = o else { return load() };
        if let Some(f) = self.s.cache.borrow().get(&i.num) {
            return Some(Rc::clone(f));
        }
        let f = load()?;
        self.s.cache.borrow_mut().insert(i.num, Rc::clone(&f));
        Some(f)
    }

    // -------------------------------------------------------------- pintura

    /// Prepara alfa, mistura e máscara suave, e desenha.
    fn draw(&mut self, alpha: f32, f: impl FnOnce(&mut Context2D)) {
        self.cv.set_global_alpha(alpha);
        self.cv.set_composite(self.gs.blend);
        match self.gs.smask.clone() {
            None => f(&mut self.cv),
            Some(m) => {
                self.cv.save();
                self.cv.clip_mask(&m);
                f(&mut self.cv);
                self.cv.restore();
            }
        }
    }

    fn paint_path(&mut self, fill: Option<FillRule>, stroke: bool) {
        let path = std::mem::take(&mut self.path);
        let visible = self.paint && self.off == 0;
        if visible {
            if let Some(rule) = fill {
                let ctm = self.gs.ctm;
                self.fill_path(&path, &ctm, rule);
            }
            if stroke {
                let ctm = self.gs.ctm;
                self.stroke_path(&path, &ctm);
            }
        }
        if let Some(rule) = self.pending_clip.take() {
            if self.paint {
                self.cv.set_transform(self.gs.ctm);
                self.cv.clip(Some(&path), rule);
            }
        }
    }

    fn fill_path(&mut self, path: &Path, m: &Affine, rule: FillRule) {
        let c = &self.gs.fill;
        if !c.space.paints() {
            return;
        }
        if matches!(*c.space, Space::Pattern(_)) {
            let c = c.clone();
            self.cv.save();
            self.cv.set_transform(*m);
            self.cv.clip(Some(path), rule);
            self.fill_pattern(&c, self.gs.fill_alpha);
            self.cv.restore();
            return;
        }
        let (rgb, m) = (c.rgb, *m);
        self.draw(self.gs.fill_alpha, |cv| {
            cv.set_transform(m);
            cv.set_fill_style(Paint::Color(rgba(rgb)));
            cv.fill(Some(path), rule);
        });
    }

    fn stroke_path(&mut self, path: &Path, m: &Affine) {
        let g = &self.gs;
        if !g.stroke.space.paints() {
            return;
        }
        let k = m.det().abs().sqrt();
        if !(k > 0.0 && k.is_finite()) {
            return;
        }
        // Linhas mais finas que um pixel somem; ficam com um.
        let width = g.width.max(1.0 / k);
        let (cap, join, miter) = (g.cap, g.join, g.miter);
        // Tracejado menor que uma fração de pixel é linha cheia.
        let dash = if g.dash.0.iter().sum::<f32>() * k < 0.5 {
            Vec::new()
        } else {
            g.dash.0.clone()
        };
        let phase = g.dash.1;
        let m = *m;
        let color = g.stroke.clone();
        let set = move |cv: &mut Context2D| {
            cv.set_transform(m);
            cv.set_line_width(width);
            cv.set_line_cap(cap);
            cv.set_line_join(join);
            cv.set_miter_limit(miter);
            cv.set_line_dash(dash);
            cv.set_line_dash_offset(phase);
        };
        if matches!(*color.space, Space::Pattern(_)) {
            // O contorno vira máscara para o padrão.
            let (w, h) = (self.cv.width(), self.cv.height());
            if !self.budget(w, h) {
                return;
            }
            let mut t = Context2D::new(w, h);
            set(&mut t);
            t.stroke(Some(path));
            self.masked(&t, |r| r.fill_pattern(&color, r.gs.stroke_alpha));
            return;
        }
        self.draw(self.gs.stroke_alpha, |cv| {
            set(cv);
            cv.set_stroke_style(Paint::Color(rgba(color.rgb)));
            cv.stroke(Some(path));
        });
    }

    /// Desenha com o alfa de `t` como recorte.
    fn masked(&mut self, t: &Context2D, f: impl FnOnce(&mut Self)) {
        let a: Vec<f32> = t
            .image()
            .px
            .iter()
            .map(|p| (p >> 24) as f32 / 255.0)
            .collect();
        self.cv.save();
        self.cv.clip_mask(&a);
        f(self);
        self.cv.restore();
    }

    fn budget(&mut self, w: u32, h: u32) -> bool {
        self.layers += w as u64 * h as u64;
        if self.layers > MAX_LAYER_PIXELS {
            self.stopped = true;
            return false;
        }
        true
    }

    /// Preenche o recorte atual com o padrão de `c`.
    fn fill_pattern(&mut self, c: &Color, alpha: f32) {
        let f = self.s.file;
        let Some(p) = &c.pattern else { return };
        let Some(d) = p.dict() else { return };
        let m = matrix(&f.nums(&f.get(d, "Matrix"))).unwrap_or(Affine::IDENTITY);
        let m = self.base.then(&m);
        if f.get(d, "PatternType").int() == Some(2) {
            let spaces = self.spaces();
            let Some(o) = d.get("Shading") else { return };
            if let Some(s) = Shading::new(f, o, spaces.as_deref()) {
                self.shade(&s, &m, alpha, true);
            }
            return;
        }
        let Some(s) = p.stream() else { return };
        self.tile(s, c, &m, alpha);
    }

    fn shade(&mut self, s: &Shading, m: &Affine, alpha: f32, background: bool) {
        let (x0, y0, x1, y1) = self.cv.clip_bounds();
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
        let Some(img) = s.render(m, x0, y0, w, h, background) else {
            return;
        };
        self.draw(alpha, |cv| {
            cv.set_transform(Affine::IDENTITY);
            cv.set_image_smoothing(false);
            let (fw, fh) = (w as f32, h as f32);
            cv.draw_image(&img, 0.0, 0.0, fw, fh, x0 as f32, y0 as f32, fw, fh);
            cv.set_image_smoothing(true);
        });
    }

    /// Padrão de ladrilhos.
    fn tile(&mut self, s: &Rc<Stream>, c: &Color, m: &Affine, alpha: f32) {
        let f = self.s.file;
        let d = &s.dict;
        let num = |k: &str| f.get(d, k).f32().unwrap_or(0.0);
        let bbox: [f32; 4] = match f.nums(&f.get(d, "BBox")).try_into() {
            Ok(b) => norm(b),
            Err(_) => return,
        };
        let (mut sx, mut sy) = (num("XStep").abs(), num("YStep").abs());
        if sx == 0.0 {
            sx = bbox[2] - bbox[0];
        }
        if sy == 0.0 {
            sy = bbox[3] - bbox[1];
        }
        let Some(inv) = m.invert() else { return };
        let (x0, y0, x1, y1) = self.cv.clip_bounds();
        if x1 <= x0 || y1 <= y0 || !(sx > 0.0 && sy > 0.0) {
            return;
        }
        let area = inv.map_rect(&rush_gfx::Rect::new(
            x0 as f32,
            y0 as f32,
            (x1 - x0) as f32,
            (y1 - y0) as f32,
        ));
        let span = |lo: f32, hi: f32, a: f32, b: f32, step: f32| {
            (
                ((lo - b) / step).floor() as i64,
                ((hi - a) / step).ceil() as i64,
            )
        };
        let (i0, i1) = span(area.x, area.x + area.w, bbox[0], bbox[2], sx);
        let (j0, j1) = span(area.y, area.y + area.h, bbox[1], bbox[3], sy);
        let count = (i1 - i0 + 1).max(0).saturating_mul((j1 - j0 + 1).max(0));
        let Some(data) = f.decode(s) else { return };
        let res = match f.get(d, "Resources") {
            Obj::Dict(r) => Some(r),
            _ => None,
        };
        let uncolored = f.get(d, "PaintType").int() == Some(2);
        let color = if uncolored {
            Color::new(
                Rc::new(Space::Rgb),
                c.rgb.iter().map(|v| *v as f32 / 255.0).collect(),
            )
        } else {
            Color::black()
        };
        // Poucos ladrilhos: desenha cada um, nítido.
        let cell = |r: &mut Self, m: Affine, alpha: f32| {
            let mut gs = Gs::new(m);
            gs.fill = color.clone();
            gs.stroke = color.clone();
            gs.fill_alpha = alpha;
            gs.stroke_alpha = alpha;
            gs.smask = r.gs.smask.clone();
            gs.blend = r.gs.blend;
            r.nested(gs, Some(&bbox), |r| {
                let was = std::mem::replace(&mut r.fixed_color, uncolored);
                r.execute(s, &data, res.clone());
                r.fixed_color = was;
            });
        };
        if count <= 24 {
            for j in j0..=j1 {
                for i in i0..=i1 {
                    if self.stopped {
                        return;
                    }
                    cell(
                        self,
                        m.then(&Affine::translate(i as f32 * sx, j as f32 * sy)),
                        alpha,
                    );
                }
            }
            return;
        }
        // Muitos: uma célula vira imagem que se repete.
        let (kx, ky) = (
            (m.a * m.a + m.b * m.b).sqrt(),
            (m.c * m.c + m.d * m.d).sqrt(),
        );
        let w = (sx * kx).round().clamp(1.0, 2048.0);
        let h = (sy * ky).round().clamp(1.0, 2048.0);
        if !self.budget(w as u32, h as u32) {
            return;
        }
        let to_px = Affine::new(
            w / sx,
            0.0,
            0.0,
            h / sy,
            -bbox[0] * w / sx,
            -bbox[1] * h / sy,
        );
        let outer = std::mem::replace(&mut self.cv, Context2D::new(w as u32, h as u32));
        let saved = (
            self.gs.smask.take(),
            std::mem::replace(&mut self.gs.blend, Composite::SourceOver),
        );
        // O que passa da célula invade as vizinhas.
        let (ex, ey) = (
            ((bbox[2] - bbox[0]) / sx).ceil().clamp(1.0, 4.0) as i32,
            ((bbox[3] - bbox[1]) / sy).ceil().clamp(1.0, 4.0) as i32,
        );
        for j in (1 - ey)..1 {
            for i in (1 - ex)..1 {
                cell(
                    self,
                    to_px.then(&Affine::translate(i as f32 * sx, j as f32 * sy)),
                    1.0,
                );
            }
        }
        (self.gs.smask, self.gs.blend) = saved;
        let img = std::mem::replace(&mut self.cv, outer).image().clone();
        let Some(back) = to_px.invert() else { return };
        let paint = Paint::Pattern(std::sync::Arc::new(Pattern {
            image: std::sync::Arc::new(img),
            repeat: Repeat::Repeat,
            transform: m.then(&back),
        }));
        self.draw(alpha, |cv| {
            cv.set_transform(Affine::IDENTITY);
            cv.set_fill_style(paint);
            cv.fill_rect(x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32);
        });
    }

    /// Roda `f` com outro estado gráfico, recortado em `bbox` (se há), e volta.
    fn nested(&mut self, gs: Gs, bbox: Option<&[f32; 4]>, f: impl FnOnce(&mut Self)) {
        if self.stack.len() + 1 >= MAX_GSTATE || self.depth >= MAX_DEPTH {
            return;
        }
        self.push();
        let base = std::mem::replace(&mut self.base, gs.ctm);
        let path = std::mem::take(&mut self.path);
        let text = (self.tm, self.tlm, self.text_clip.take());
        self.gs = gs;
        if let Some(bbox) = bbox.filter(|_| self.paint) {
            let mut p = Path::new();
            p.rect(bbox[0], bbox[1], bbox[2] - bbox[0], bbox[3] - bbox[1]);
            self.cv.set_transform(self.gs.ctm);
            self.cv.clip(Some(&p), FillRule::NonZero);
        }
        f(self);
        self.base = base;
        self.path = path;
        (self.tm, self.tlm, self.text_clip) = text;
        self.pop();
    }

    // ------------------------------------------------------ objetos externos

    fn xobject(&mut self, s: &Rc<Stream>) {
        let f = self.s.file;
        if self.off > 0 || s.dict.get("OC").is_some_and(|o| self.optional_off(o)) {
            return;
        }
        match f.get(&s.dict, "Subtype").name() {
            Some("Image") => self.image(s),
            Some("Form") => self.form(s),
            _ => {}
        }
    }

    pub fn form(&mut self, s: &Rc<Stream>) {
        let f = self.s.file;
        let d = &s.dict;
        let m = matrix(&f.nums(&f.get(d, "Matrix"))).unwrap_or(Affine::IDENTITY);
        let bbox: [f32; 4] = match f.nums(&f.get(d, "BBox")).try_into() {
            Ok(b) => norm(b),
            Err(_) => [-1e6, -1e6, 1e6, 1e6],
        };
        let Some(data) = f.decode(s) else { return };
        let res = match f.get(d, "Resources") {
            Obj::Dict(r) => Some(r),
            _ => None,
        };
        let mut gs = self.gs.clone();
        gs.ctm = gs.ctm.then(&m);
        let group = f.get(d, "Group");
        let group = group
            .dict()
            .filter(|g| f.get(g, "S").name() == Some("Transparency"));
        let plain = self.gs.fill_alpha >= 1.0
            && self.gs.blend == Composite::SourceOver
            && self.gs.smask.is_none();
        let layer = self.paint
            && group.is_some_and(|g| {
                let isolated =
                    f.get(g, "I").bool() == Some(true) || f.get(g, "K").bool() == Some(true);
                !plain || isolated && res.as_ref().is_some_and(|r| self.blends(r))
            });
        if !layer {
            self.nested(gs, Some(&bbox), |r| r.execute(s, &data, res));
            return;
        }
        // Grupo de transparência: desenha à parte e compõe de uma vez.
        let r = gs.ctm.map_rect(&rush_gfx::Rect::new(
            bbox[0],
            bbox[1],
            bbox[2] - bbox[0],
            bbox[3] - bbox[1],
        ));
        let c = self.cv.clip_bounds();
        let clip = |v: f32, lo: i32, hi: i32| (v.clamp(-1e6, 1e6) as i32).clamp(lo, hi);
        let (x0, y0) = (clip(r.x.floor(), c.0, c.2), clip(r.y.floor(), c.1, c.3));
        let (x1, y1) = (
            clip((r.x + r.w).ceil(), c.0, c.2),
            clip((r.y + r.h).ceil(), c.1, c.3),
        );
        if x1 <= x0 || y1 <= y0 || !self.budget((x1 - x0) as u32, (y1 - y0) as u32) {
            return;
        }
        let shift = Affine::translate(-x0 as f32, -y0 as f32);
        gs.ctm = shift.then(&gs.ctm);
        gs.fill_alpha = 1.0;
        gs.stroke_alpha = 1.0;
        gs.blend = Composite::SourceOver;
        gs.smask = None;
        let new = Context2D::new((x1 - x0) as u32, (y1 - y0) as u32);
        let outer = std::mem::replace(&mut self.cv, new);
        self.nested(gs, Some(&bbox), |r| r.execute(s, &data, res));
        let img = std::mem::replace(&mut self.cv, outer).image().clone();
        self.draw(self.gs.fill_alpha, |cv| {
            cv.set_transform(Affine::IDENTITY);
            cv.set_image_smoothing(false);
            let (w, h) = (img.width as f32, img.height as f32);
            cv.draw_image(&img, 0.0, 0.0, w, h, x0 as f32, y0 as f32, w, h);
            cv.set_image_smoothing(true);
        });
    }

    /// Os recursos usam algum modo de mistura?
    fn blends(&self, r: &Dict) -> bool {
        let f = self.s.file;
        let g = f.get(r, "ExtGState");
        g.dict().is_some_and(|g| {
            g.0.iter().take(64).any(|(_, v)| {
                let v = f.resolve(v);
                let bm = v.dict().map(|d| f.get(d, "BM")).unwrap_or_default();
                !matches!(bm.name(), None | Some("Normal" | "Compatible"))
            })
        })
    }

    fn soft_mask(&mut self, m: &Dict) -> Option<Rc<Vec<f32>>> {
        let f = self.s.file;
        let g = f.get(m, "G");
        let s = g.stream()?;
        let key = Rc::as_ptr(s) as usize;
        let size = (self.cv.width(), self.cv.height());
        if let Some((k, c, v)) = &self.last_mask {
            if *k == key && *c == self.gs.ctm && v.len() == size.0 as usize * size.1 as usize {
                return Some(Rc::clone(v));
            }
        }
        if self.depth >= MAX_DEPTH || !self.budget(size.0, size.1) {
            return None;
        }
        let lum = f.get(m, "S").name() == Some("Luminosity");
        let mut t = Context2D::new(size.0, size.1);
        if lum {
            // Fundo do grupo: preto, ou `BC` no espaço dele.
            let bc = f.nums(&f.get(m, "BC"));
            let cs = f.get(&s.dict, "Group");
            let cs = cs.dict().and_then(|g| Space::new(f, g.get("CS")?, None));
            let c = match cs {
                Some(s) if s.comps() == bc.len() => s.rgb(&bc),
                _ => [0; 3],
            };
            t.set_fill_style(Paint::Color(rgba(c)));
            t.fill_rect(0.0, 0.0, size.0 as f32, size.1 as f32);
        }
        let outer = std::mem::replace(&mut self.cv, t);
        let gs = std::mem::replace(&mut self.gs, Gs::new(Affine::IDENTITY));
        self.gs.ctm = gs.ctm;
        self.form(s);
        self.gs = gs;
        let img = std::mem::replace(&mut self.cv, outer).image().clone();
        let tr = m.get("TR").and_then(|o| Func::new(f, o));
        let lut: Vec<f32> = (0..256)
            .map(|i| {
                let v = i as f32 / 255.0;
                tr.as_ref().map_or(v, |t| {
                    t.eval(&[v]).first().copied().unwrap_or(v).clamp(0.0, 1.0)
                })
            })
            .collect();
        let v: Vec<f32> = img
            .px
            .iter()
            .map(|p| {
                let k = if lum {
                    let c = |s: u32| p >> s & 255;
                    (c(16) * 77 + c(8) * 151 + c(0) * 28) >> 8
                } else {
                    p >> 24
                };
                lut[k as usize]
            })
            .collect();
        let v = Rc::new(v);
        self.last_mask = Some((key, self.gs.ctm, Rc::clone(&v)));
        Some(v)
    }

    // -------------------------------------------------------------- imagens

    fn image(&mut self, s: &Rc<Stream>) {
        if !self.paint || self.halt() {
            return;
        }
        let f = self.s.file;
        let m = self.gs.ctm;
        let (tw, th) = (
            (m.a * m.a + m.b * m.b).sqrt(),
            (m.c * m.c + m.d * m.d).sqrt(),
        );
        let (x0, y0, x1, y1) = self.cv.clip_bounds();
        let r = m.map_rect(&rush_gfx::Rect::new(0.0, 0.0, 1.0, 1.0));
        if r.x > x1 as f32 || r.y > y1 as f32 || r.x + r.w < x0 as f32 || r.y + r.h < y0 as f32 {
            return;
        }
        if f.get2(&s.dict, "ImageMask", "IM").bool() == Some(true) {
            let straight = m.b.abs() < 1e-3 && m.c.abs() < 1e-3;
            // Em pé, o recorte vai exato para os pixels: é como chegam os
            // glifos em bitmap e as páginas digitalizadas.
            let (rw, rh) = if straight { (1e9, 1e9) } else { (tw, th) };
            let Some(mut p) = image::stencil(f, s, rw, rh) else {
                return;
            };
            let mut at = None;
            if straight {
                let mut r = [m.e, m.f + m.d, m.e + m.a, m.f];
                if tw > 64.0 || th > 64.0 {
                    // Faixas de uma imagem maior não podem deixar emendas.
                    r = r.map(f32::round);
                    if r[0] == r[2] || r[1] == r[3] {
                        return;
                    }
                }
                let Some((q, x, y)) = p.fit(r, (x0, y0, x1, y1)) else {
                    return;
                };
                p = q;
                at = Some((x as f32, y as f32));
            }
            let place = |cv: &mut Context2D, img: &Image| match at {
                Some((x, y)) => {
                    let (w, h) = (img.width as f32, img.height as f32);
                    cv.set_transform(Affine::IDENTITY);
                    cv.set_image_smoothing(false);
                    cv.draw_image(img, 0.0, 0.0, w, h, x, y, w, h);
                    cv.set_image_smoothing(true);
                }
                None => place(cv, img, &m),
            };
            let c = self.gs.fill.clone();
            if !c.space.paints() {
                return;
            }
            let pattern = matches!(*c.space, Space::Pattern(_));
            let rgb = if pattern { [0; 3] } else { c.rgb };
            let img = Image {
                width: p.w as u32,
                height: p.h as u32,
                px: p
                    .a
                    .iter()
                    .map(|&a| {
                        let a = a as u32;
                        let m = |v: u8| (v as u32 * a + 127) / 255;
                        a << 24 | m(rgb[0]) << 16 | m(rgb[1]) << 8 | m(rgb[2])
                    })
                    .collect(),
            };
            if pattern {
                let (w, h) = (self.cv.width(), self.cv.height());
                if self.budget(w, h) {
                    let mut t = Context2D::new(w, h);
                    place(&mut t, &img);
                    self.masked(&t, |r| r.fill_pattern(&c, r.gs.fill_alpha));
                }
                return;
            }
            self.draw(self.gs.fill_alpha, |cv| place(cv, &img));
            return;
        }
        let spaces = self.spaces();
        let Some(img) = image::color(f, s, spaces.as_deref(), tw, th) else {
            return;
        };
        self.draw(self.gs.fill_alpha, |cv| place(cv, &img, &m));
    }

    fn inline_image(&mut self, lx: &mut Lexer) {
        let mut d = Dict::default();
        loop {
            match lx.token() {
                None => return,
                Some(Token::Word(w)) if &*w == "ID" => break,
                Some(Token::Obj(Obj::Name(k))) => {
                    let Some(v) = lx.object() else { continue };
                    d.0.push((k, v));
                }
                _ => {}
            }
        }
        // Um espaço depois de `ID`.
        let from = lx.at + 1;
        let f = self.s.file;
        let raw = if d.get("F").is_none() && d.get("Filter").is_none() {
            let int =
                |a: &str, b: &str| f.get2(&d, a, b).int().unwrap_or(0).clamp(0, 1 << 16) as usize;
            let mask = f.get2(&d, "ImageMask", "IM").bool() == Some(true);
            let bits = if mask {
                1
            } else {
                int("BitsPerComponent", "BPC").max(1)
            };
            let spaces = self.spaces();
            let n = Space::new(f, &f.get2(&d, "ColorSpace", "CS"), spaces.as_deref())
                .map_or(1, |s| s.comps());
            Some((int("Width", "W") * bits * n).div_ceil(8) * int("Height", "H"))
        } else {
            None
        };
        let end = |p: usize| {
            lx.d.get(p..p + 2) == Some(b"EI")
                && lx.d.get(p + 2).copied().map_or(true, crate::obj::is_space)
                && lx.d[(p + 2).min(lx.d.len())..]
                    .iter()
                    .take(12)
                    .all(|b| (9..127).contains(b))
        };
        let start = raw.map_or(from, |n| from.saturating_add(n));
        let mut p = start.min(lx.d.len());
        while p < lx.d.len() && !end(p) {
            p += 1;
        }
        let data = lx.d.get(from..p).unwrap_or(&[]).to_vec();
        lx.at = (p + 2).min(lx.d.len());
        if self.off == 0 {
            self.image(&Rc::new(Stream {
                dict: d,
                data: data.into(),
            }));
        }
    }

    // ---------------------------------------------------------------- texto

    fn next_line(&mut self, x: f32, y: f32) {
        self.tlm = self.tlm.then(&Affine::translate(x, y));
        self.tm = self.tlm;
    }

    fn show(&mut self, s: &[u8]) {
        let Some(font) = self.gs.font.clone() else {
            return;
        };
        let (size, hs) = (self.gs.size, self.gs.scale);
        for ch in font.decode(s) {
            let local = Affine::new(size * hs, 0.0, 0.0, size, 0.0, self.gs.rise);
            let mut m = self.tm.then(&local);
            if font.vertical {
                m = m.then(&Affine::translate(-ch.origin.0, -ch.origin.1));
            }
            let extra = self.gs.char_space + if ch.space { self.gs.word_space } else { 0.0 };
            let t = if font.vertical {
                Affine::translate(0.0, ch.advance * size + extra)
            } else {
                Affine::translate((ch.advance * size + extra) * hs, 0.0)
            };
            if self.off == 0 {
                self.collect(&font, &ch, &m, size, hs);
                if self.paint {
                    self.glyph(&font, &ch, &m);
                }
            }
            self.tm = self.tm.then(&t);
        }
    }

    fn collect(&mut self, font: &Font, ch: &Char, m: &Affine, size: f32, hs: f32) {
        let Some(g) = &mut self.glyphs else { return };
        if g.len() >= 1 << 20 {
            return;
        }
        let m = self.gs.ctm.then(m);
        let (x, y) = m.apply(0.0, 0.0);
        let (w, v) = if font.vertical {
            (0.0, ch.advance)
        } else {
            (ch.advance, 0.0)
        };
        let (ex, ey) = m.apply(w, v);
        // Altura do corpo no dispositivo, sem o esticamento horizontal.
        let h = (m.c * m.c + m.d * m.d).sqrt();
        let _ = (size, hs);
        if ![x, y, ex, ey, h].iter().all(|v| v.is_finite()) {
            return;
        }
        g.push(Glyph {
            text: font.text(ch.code),
            x,
            y,
            dx: ex - x,
            dy: ey - y,
            size: h,
            ascent: font.ascent,
            descent: font.descent,
        });
    }

    fn glyph(&mut self, font: &Rc<Font>, ch: &Char, m: &Affine) {
        let mode = self.gs.mode;
        if let Some(t) = &font.type3 {
            if mode == 3 {
                return;
            }
            let Some(s) = t.procs.get(font.name(ch.code)) else {
                return;
            };
            let Some(data) = self.s.file.decode(s) else {
                return;
            };
            let mut gs = self.gs.clone();
            gs.ctm = gs.ctm.then(m).then(&t.matrix);
            gs.stroke = gs.fill.clone();
            gs.stroke_alpha = gs.fill_alpha;
            gs.width = 1.0;
            gs.dash = (Vec::new(), 0.0);
            gs.mode = 0;
            let base = self.base;
            let res = t.resources.clone();
            let fixed = self.fixed_color;
            self.nested(gs, None, |r| {
                r.base = base;
                r.execute(s, &data, res);
            });
            self.fixed_color = fixed;
            return;
        }
        let p = font.outline(ch);
        let (fill, stroke, clip) = (
            matches!(mode, 0 | 2 | 4 | 6),
            matches!(mode, 1 | 2 | 5 | 6),
            mode >= 4,
        );
        if fill {
            let m = self.gs.ctm.then(m);
            self.fill_path(&p, &m, FillRule::NonZero);
        }
        if stroke {
            let ctm = self.gs.ctm;
            self.stroke_path(&p.transformed(m), &ctm);
        }
        if clip {
            let m = self.gs.ctm.then(m);
            self.text_clip
                .get_or_insert_with(Path::new)
                .add_path(&p, Some(m));
        }
    }

    /// Aparência de uma anotação, levada ao retângulo dela.
    pub fn appearance(&mut self, s: &Rc<Stream>, rect: [f32; 4]) {
        let f = self.s.file;
        let Ok(b) = <[f32; 4]>::try_from(f.nums(&f.get(&s.dict, "BBox"))) else {
            return;
        };
        let m = matrix(&f.nums(&f.get(&s.dict, "Matrix"))).unwrap_or(Affine::IDENTITY);
        let b = norm(b);
        let q = m.map_rect(&rush_gfx::Rect::new(b[0], b[1], b[2] - b[0], b[3] - b[1]));
        if q.w <= 0.0 || q.h <= 0.0 {
            return;
        }
        let r = norm(rect);
        let (kx, ky) = ((r[2] - r[0]) / q.w, (r[3] - r[1]) / q.h);
        let a = Affine::new(kx, 0.0, 0.0, ky, r[0] - q.x * kx, r[1] - q.y * ky);
        self.push();
        self.gs.ctm = self.base.then(&a);
        self.form(s);
        self.pop();
    }
}

pub fn norm(b: [f32; 4]) -> [f32; 4] {
    [
        b[0].min(b[2]),
        b[1].min(b[3]),
        b[0].max(b[2]),
        b[1].max(b[3]),
    ]
}

/// Desenha a imagem no quadrado unitário transformado por `m`.
fn place(cv: &mut Context2D, img: &Image, m: &Affine) {
    let (w, h) = (img.width as f32, img.height as f32);
    let straight = m.b.abs() < 1e-3 && m.c.abs() < 1e-3;
    if straight {
        // Em pé: encosta nos pixels inteiros, para as faixas em que muitos
        // geradores cortam as imagens não deixarem riscos entre elas.
        let (xa, xb) = (m.e.min(m.e + m.a), m.e.max(m.e + m.a));
        let (ya, yb) = (m.f.min(m.f + m.d), m.f.max(m.f + m.d));
        let (xa, ya) = ((xa + 0.01).floor(), (ya + 0.01).floor());
        let (xb, yb) = (
            (xb - 0.01).ceil().max(xa + 1.0),
            (yb - 0.01).ceil().max(ya + 1.0),
        );
        // A imagem cresce para baixo; o espaço do PDF, para cima.
        let (fx, fy) = (m.a < 0.0, m.d > 0.0);
        cv.set_transform(Affine::new(
            if fx { -1.0 } else { 1.0 },
            0.0,
            0.0,
            if fy { -1.0 } else { 1.0 },
            if fx { xb } else { xa },
            if fy { yb } else { ya },
        ));
        cv.draw_image(img, 0.0, 0.0, w, h, 0.0, 0.0, xb - xa, yb - ya);
        return;
    }
    cv.set_transform(m.then(&Affine::new(1.0 / w, 0.0, 0.0, -1.0 / h, 0.0, 1.0)));
    cv.draw_image(img, 0.0, 0.0, w, h, 0.0, 0.0, w, h);
}
