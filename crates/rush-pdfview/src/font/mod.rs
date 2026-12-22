//! Fontes do PDF: do código no texto ao contorno, à largura e ao caractere.

mod cff;
mod charstring;
mod cmap;
pub mod encoding;
mod truetype;
mod type1;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rush_canvas::Path;
use rush_gfx::Affine;

use crate::file::File;
use crate::obj::{Dict, Obj, Stream};
use cff::Cff;
use cmap::CMap;
use truetype::Sfnt;
use type1::Type1;

/// Fontes do sistema, para as que o arquivo não embute.
pub trait Fonts {
    /// Arquivo (e o índice na coleção) da face mais próxima da família.
    /// `None` se a família não está instalada.
    fn face(&self, family: &str, bold: bool, italic: bool) -> Option<(Rc<Vec<u8>>, u32)>;

    /// Letra de um código das codificações antigas do leste asiático
    /// (página de código do Windows).
    fn legacy(&self, _codepage: u32, _bytes: &[u8]) -> Option<char> {
        None
    }
}

/// Nenhuma fonte do sistema (testes).
pub struct NoFonts;

impl Fonts for NoFonts {
    fn face(&self, _: &str, _: bool, _: bool) -> Option<(Rc<Vec<u8>>, u32)> {
        None
    }
}

enum Program {
    None,
    Cff(Cff),
    Type1(Type1),
    TrueType(Sfnt),
    /// OpenType com contornos CFF.
    OpenType(Sfnt, Cff),
}

pub struct Type3 {
    pub procs: HashMap<Rc<str>, Rc<Stream>>,
    pub matrix: Affine,
    pub resources: Option<Rc<Dict>>,
}

/// Um código do texto, pronto para posicionar.
#[derive(Clone, Copy, Debug)]
pub struct Char {
    pub code: u32,
    /// Avanço em unidades do em (o vertical é negativo: desce).
    pub advance: f32,
    /// Escrita vertical: do ponto de origem horizontal ao vertical.
    pub origin: (f32, f32),
    /// Código de um byte 32: leva o espaçamento de palavra.
    pub space: bool,
}

pub struct Font {
    program: Program,
    composite: bool,
    pub vertical: bool,
    pub type3: Option<Type3>,
    /// Nome de cada código (fontes simples).
    names: Vec<Rc<str>>,
    has_encoding: bool,
    symbolic: bool,
    cmap: CMap,
    to_unicode: CMap,
    widths: HashMap<u32, f32>,
    default_width: f32,
    /// Sem `Widths`: a largura vem do programa.
    own_widths: bool,
    vertical_widths: HashMap<u32, [f32; 3]>,
    vertical_default: [f32; 2],
    cid_to_gid: Option<Vec<u8>>,
    /// Família padrão de símbolos, se é uma (`Symbol`, `ZapfDingbats`).
    pi: Option<&'static str>,
    subs: Vec<Sfnt>,
    cache: RefCell<HashMap<u32, Rc<Path>>>,
    pub ascent: f32,
    pub descent: f32,
}

/// Famílias que completam o que falta nas substitutas.
const FALLBACK: [&str; 7] = [
    "Segoe UI Symbol",
    "Cambria Math",
    "Yu Gothic",
    "MS Gothic",
    "Microsoft YaHei",
    "Malgun Gothic",
    "Segoe UI",
];

impl Font {
    pub fn new(f: &File, d: &Dict, sys: &dyn Fonts) -> Font {
        let subtype = f.get(d, "Subtype");
        let composite = subtype.name() == Some("Type0");
        let desc = f.get(d, "DescendantFonts");
        let desc = desc
            .array()
            .and_then(|a| a.first())
            .map_or(Obj::Null, |o| f.resolve(o));
        let cid_dict = desc.dict().filter(|_| composite);
        let main = cid_dict.unwrap_or(d);
        let info = f.get(main, "FontDescriptor");
        let empty = Dict::default();
        let info = info.dict().unwrap_or(&empty);
        let flags = f.get(info, "Flags").int().unwrap_or(0);
        let base = f.get(main, "BaseFont");
        let base = base.name().or(d.name("BaseFont")).unwrap_or("").to_owned();
        let to_unicode = match f.get(d, "ToUnicode") {
            Obj::Stream(s) => f
                .decode(&s)
                .map(|d| CMap::to_unicode(&d))
                .unwrap_or_default(),
            _ => CMap::default(),
        };
        let mut font = Font {
            program: program(f, info),
            composite,
            vertical: false,
            type3: None,
            names: Vec::new(),
            has_encoding: false,
            symbolic: flags & 4 != 0,
            cmap: CMap::default(),
            to_unicode,
            widths: HashMap::new(),
            default_width: 0.0,
            own_widths: false,
            vertical_widths: HashMap::new(),
            vertical_default: [0.88, -1.0],
            cid_to_gid: None,
            pi: None,
            subs: Vec::new(),
            cache: RefCell::default(),
            ascent: f.get(info, "Ascent").f32().unwrap_or(0.0) / 1000.0,
            descent: f.get(info, "Descent").f32().unwrap_or(0.0) / 1000.0,
        };
        let clean = base
            .split_once('+')
            .map_or(&base[..], |(p, r)| if p.len() == 6 { r } else { &base });
        if clean.starts_with("Symbol") {
            font.pi = Some("Symbol");
        } else if clean.starts_with("ZapfDingbats") || clean.starts_with("Dingbats") {
            font.pi = Some("ZapfDingbats");
        }
        if composite {
            font.load_composite(f, d, main);
            if font.cmap.codepage != 0
                && (matches!(font.program, Program::None) || !font.to_unicode.has_texts())
            {
                font.cmap.load_codepage(&|cp, b| sys.legacy(cp, b));
            }
        } else {
            font.load_simple(f, d, info);
        }
        if subtype.name() == Some("Type3") {
            font.load_type3(f, d);
        } else if matches!(font.program, Program::None) {
            font.substitute(sys, clean, flags, info);
        }
        if font.ascent <= 0.0 || font.ascent > 2.0 {
            font.ascent = 0.8;
        }
        if font.descent > 0.0 {
            font.descent = -font.descent;
        }
        if font.descent == 0.0 || font.descent < -1.0 {
            font.descent = -0.2;
        }
        font
    }

    fn load_simple(&mut self, f: &File, d: &Dict, info: &Dict) {
        let enc = f.get(d, "Encoding");
        let pi = match self.pi {
            Some("Symbol") => Some(encoding::symbol()),
            Some(_) => Some(encoding::zapf()),
            None => None,
        };
        let mut base = enc.name().and_then(encoding::by_name);
        let mut diffs = Obj::Null;
        if let Some(e) = enc.dict() {
            base = f.get(e, "BaseEncoding").name().and_then(encoding::by_name);
            diffs = f.get(e, "Differences");
        }
        self.has_encoding = base.is_some() || diffs.array().is_some_and(|a| !a.is_empty());
        let embedded = !matches!(self.program, Program::None);
        let truetype = matches!(self.program, Program::TrueType(_));
        let base = match (pi, base) {
            (Some(p), _) if !embedded => Some(p),
            (_, Some(b)) => Some(b),
            // Embutida sem codificação: vale a do programa.
            (_, None) if embedded && !truetype => None,
            _ => Some(encoding::standard()),
        };
        self.names = (0..256u32)
            .map(|c| -> Rc<str> {
                if let Some(b) = base {
                    return b[c as usize].into();
                }
                match &self.program {
                    Program::Type1(t) => t.code_name(c as u8).unwrap_or("").into(),
                    Program::Cff(t) | Program::OpenType(_, t) => t
                        .by_code(c as u8)
                        .and_then(|g| t.name(g))
                        .unwrap_or_default()
                        .into(),
                    _ => "".into(),
                }
            })
            .collect();
        let mut at = 0usize;
        for o in diffs.array().unwrap_or(&[]) {
            match f.resolve(o) {
                Obj::Name(n) => {
                    if let Some(s) = self.names.get_mut(at) {
                        *s = n;
                    }
                    at += 1;
                }
                o => at = o.int().unwrap_or(0).clamp(0, 256) as usize,
            }
        }
        self.default_width = f.get(info, "MissingWidth").f32().unwrap_or(0.0) / 1000.0;
        let first = f.get(d, "FirstChar").int().unwrap_or(0).clamp(0, 255) as u32;
        let widths = f.get(d, "Widths");
        match widths.array() {
            Some(w) => {
                for (i, o) in w.iter().take(256).enumerate() {
                    if let Some(v) = f.resolve(o).f32() {
                        self.widths.insert(first + i as u32, v / 1000.0);
                    }
                }
            }
            None => self.own_widths = true,
        }
    }

    fn load_type3(&mut self, f: &File, d: &Dict) {
        let m = f.nums(&f.get(d, "FontMatrix"));
        let matrix = match m[..] {
            [a, b, c, d, e, f] => Affine::new(a, b, c, d, e, f),
            _ => Affine::scale(0.001, 0.001),
        };
        // As larguras estão no espaço do glifo.
        let k = matrix.a.abs().max(matrix.b.abs()) * 1000.0;
        for w in self.widths.values_mut() {
            *w *= k;
        }
        let procs = f.get(d, "CharProcs");
        let procs = procs.dict().map_or_else(HashMap::new, |p| {
            p.0.iter()
                .filter_map(|(n, o)| Some((Rc::clone(n), Rc::clone(f.resolve(o).stream()?))))
                .collect()
        });
        let resources = match f.get(d, "Resources") {
            Obj::Dict(r) => Some(r),
            _ => None,
        };
        self.type3 = Some(Type3 {
            procs,
            matrix,
            resources,
        });
    }

    fn load_composite(&mut self, f: &File, d: &Dict, cid: &Dict) {
        self.cmap = CMap::new(f, &f.get(d, "Encoding"));
        self.vertical = self.cmap.vertical;
        self.default_width = f.get(cid, "DW").f32().unwrap_or(1000.0) / 1000.0;
        if let Obj::Stream(s) = f.get(cid, "CIDToGIDMap") {
            self.cid_to_gid = f.decode(&s);
        }
        // `W`: c [w1 w2 ...] ou c1 c2 w.
        let runs = |key: &str, n: usize, put: &mut dyn FnMut(u32, &[f32])| {
            let w = f.get(cid, key);
            let w = w.array().unwrap_or(&[]);
            let mut i = 0;
            let mut left = 1 << 18;
            while i + 1 < w.len() && left > 0 {
                let Some(c) = f.resolve(&w[i]).int() else {
                    break;
                };
                let c = c.clamp(0, 0xffff) as u32;
                match f.resolve(&w[i + 1]) {
                    Obj::Array(l) => {
                        let v: Vec<f32> = l
                            .iter()
                            .map(|o| f.resolve(o).f32().unwrap_or(0.0))
                            .collect();
                        for (k, v) in v.chunks_exact(n).enumerate() {
                            put(c + k as u32, v);
                            left -= 1;
                        }
                        i += 2;
                    }
                    o => {
                        let to = o.int().unwrap_or(0).clamp(0, 0xffff) as u32;
                        let v: Vec<f32> = w
                            .get(i + 2..i + 2 + n)
                            .unwrap_or(&[])
                            .iter()
                            .map(|o| f.resolve(o).f32().unwrap_or(0.0))
                            .collect();
                        if v.len() < n {
                            break;
                        }
                        for c in c..=to {
                            put(c, &v);
                            left -= 1;
                        }
                        i += 2 + n;
                    }
                }
            }
        };
        let mut widths = HashMap::new();
        runs("W", 1, &mut |c, v| {
            widths.insert(c, v[0] / 1000.0);
        });
        self.widths = widths;
        if self.vertical {
            let dw = f.nums(&f.get(cid, "DW2"));
            if let [a, b] = dw[..] {
                self.vertical_default = [a / 1000.0, b / 1000.0];
            }
            let mut w2 = HashMap::new();
            runs("W2", 3, &mut |c, v| {
                w2.insert(c, [v[0] / 1000.0, v[1] / 1000.0, v[2] / 1000.0]);
            });
            self.vertical_widths = w2;
        }
    }

    /// Escolhe faces do sistema para uma fonte que não veio no arquivo.
    fn substitute(&mut self, sys: &dyn Fonts, name: &str, flags: i64, info: &Dict) {
        let low: String = name
            .to_ascii_lowercase()
            .chars()
            .filter(|c| !matches!(c, ' ' | '_'))
            .collect();
        let has = |l: &[&str]| l.iter().any(|w| low.contains(w));
        let weight = info.int("FontWeight").unwrap_or(400);
        let bold =
            has(&["bold", "black", "heavy", "demi"]) || weight >= 600 || flags & (1 << 18) != 0;
        let italic = has(&["italic", "oblique"]) || flags & 64 != 0;
        // `Família,Estilo` ou `Família-Estilo`; "Família" em CamelCase.
        let family = name.split([',', '-']).next().unwrap_or("");
        let family = family
            .strip_suffix("PSMT")
            .or(family.strip_suffix("MT"))
            .unwrap_or(family);
        let family = family.strip_suffix("PS").unwrap_or(family);
        let mut spaced = String::new();
        for c in family.chars() {
            if c.is_ascii_uppercase() && spaced.ends_with(|p: char| p.is_ascii_lowercase()) {
                spaced.push(' ');
            }
            spaced.push(c);
        }
        let generic = if has(&["courier", "mono", "consol", "typewriter"]) || flags & 1 != 0 {
            "Courier New"
        } else if has(&[
            "times", "serif", "roman", "georgia", "garamond", "palatino", "bookman", "century",
            "minion", "cambria",
        ]) && !has(&["sans"])
            || flags & 2 != 0 && !has(&["arial", "helvetica"])
        {
            "Times New Roman"
        } else {
            "Arial"
        };
        let mut want: Vec<&str> = match self.pi {
            Some("Symbol") => vec!["Symbol"],
            Some(_) => vec![],
            None if has(&["helvetica", "arial"]) && !has(&["narrow"]) => vec![],
            None => vec![family, &spaced],
        };
        want.push(generic);
        want.extend(FALLBACK);
        for n in want {
            if n.is_empty() {
                continue;
            }
            // A 1ª que existe manda; as de reserva entram só se fazem falta.
            if self.subs.len() > 1 && !self.lacks() {
                break;
            }
            if let Some(f) = sys.face(n, bold, italic).and_then(|(d, i)| Sfnt::new(d, i)) {
                self.subs.push(f);
            }
        }
    }

    /// Alguma letra conhecida desta fonte não está nas substitutas?
    fn lacks(&self) -> bool {
        let has = |t: &str| {
            t.chars().next().map_or(true, |c| {
                c.is_whitespace()
                    || c.is_control()
                    || self.subs.iter().any(|s| s.unicode(c).is_some())
            })
        };
        if self.composite {
            // As letras só se conhecem no uso.
            return true;
        }
        self.names
            .iter()
            .filter(|n| !n.is_empty())
            .any(|n| encoding::unicode(n).is_some_and(|t| !has(&t)))
    }

    /// Separa um trecho de texto em códigos.
    pub fn decode(&self, s: &[u8]) -> Vec<Char> {
        if !self.composite {
            return s
                .iter()
                .map(|&b| Char {
                    code: b as u32,
                    advance: self.width(b as u32),
                    origin: (0.0, 0.0),
                    space: b == 32,
                })
                .collect();
        }
        let mut out = Vec::with_capacity(s.len() / 2);
        let mut at = 0;
        while at < s.len() {
            let (code, n) = self.cmap.next(&s[at..]);
            at += n.max(1);
            let cid = self.cmap.cid(code);
            let w = self.widths.get(&cid).copied().unwrap_or(self.default_width);
            let (advance, origin) = if self.vertical {
                match self.vertical_widths.get(&cid) {
                    Some([w1, vx, vy]) => (*w1, (*vx, *vy)),
                    None => (
                        self.vertical_default[1],
                        (w / 2.0, self.vertical_default[0]),
                    ),
                }
            } else {
                (w, (0.0, 0.0))
            };
            out.push(Char {
                code,
                advance,
                origin,
                space: n == 1 && code == 32,
            });
        }
        out
    }

    fn width(&self, code: u32) -> f32 {
        if let Some(w) = self.widths.get(&code) {
            return *w;
        }
        if !self.own_widths {
            return self.default_width;
        }
        let name = &self.names[code as usize & 255];
        if let (Some(pi), Program::None) = (self.pi, &self.program) {
            if let Some(w) = encoding::width(pi, name) {
                return w / 1000.0;
            }
        }
        match &self.program {
            Program::TrueType(t) | Program::OpenType(t, _) => self
                .simple_gid(t, code)
                .and_then(|g| t.advance(g))
                .unwrap_or(self.default_width),
            Program::None => self
                .substitute_for(code)
                .and_then(|(f, g)| f.advance(g))
                .unwrap_or(self.default_width),
            // Type 1 e CFF sem `Widths`: quase nunca; meio corpo.
            _ => 0.5,
        }
    }

    pub fn name(&self, code: u32) -> &str {
        self.names.get(code as usize).map_or("", |n| n)
    }

    /// Texto do código, para seleção e busca.
    pub fn text(&self, code: u32) -> String {
        if let Some(t) = self.to_unicode.text(code) {
            return expand(t);
        }
        if self.composite {
            if let Some(t) = self.cmap.text(code) {
                return expand(t);
            }
            if self.cmap.unicode {
                return char::from_u32(code).map(String::from).unwrap_or_default();
            }
            return String::new();
        }
        let n = self.name(code);
        if let Some(t) = encoding::unicode(n) {
            return expand(&t);
        }
        // Sem nome conhecido (subconjuntos com nomes próprios): o código,
        // se é uma letra comum.
        if self.to_unicode.has_texts() {
            return String::new();
        }
        let w = encoding::win_ansi()[code as usize & 255];
        encoding::unicode(w).unwrap_or_default()
    }

    /// Contorno do código em unidades do em (eixo y para cima).
    pub fn outline(&self, ch: &Char) -> Rc<Path> {
        if let Some(p) = self.cache.borrow().get(&ch.code) {
            return Rc::clone(p);
        }
        let p = Rc::new(self.draw(ch));
        self.cache.borrow_mut().insert(ch.code, Rc::clone(&p));
        p
    }

    fn draw(&self, ch: &Char) -> Path {
        let code = ch.code;
        if let Program::None = self.program {
            let Some((f, g)) = self.substitute_for(code) else {
                return Path::new();
            };
            let p = face_outline(f, g);
            // Ajusta à largura que o documento espera.
            let w = if self.vertical { 0.0 } else { ch.advance };
            if let Some(a) = f.advance(g).filter(|a| *a > 0.0 && w > 0.0) {
                let k = (w / a).clamp(0.4, 1.2);
                if (k - 1.0).abs() > 0.02 && self.pi.is_none() {
                    return p.transformed(&Affine::scale(k, 1.0));
                }
            }
            return p;
        }
        if self.composite {
            let cid = self.cmap.cid(code) as u16;
            return match &self.program {
                Program::Cff(c) => match self.mapped(cid) {
                    Some(g) if !c.cid => c.outline(g),
                    _ => c.by_cid(cid).map_or_else(Path::new, |g| c.outline(g)),
                },
                Program::OpenType(t, c) => {
                    let g = if self.cmap.unknown {
                        char::from_u32(code).and_then(|c| t.unicode(c))
                    } else if c.cid {
                        c.by_cid(cid)
                    } else {
                        self.mapped(cid)
                    };
                    g.map_or_else(Path::new, |g| c.outline(g))
                }
                Program::TrueType(t) => {
                    let g = if self.cmap.unknown {
                        char::from_u32(code)
                            .filter(|_| self.cmap.unicode)
                            .and_then(|c| t.unicode(c))
                    } else {
                        self.mapped(cid)
                    };
                    g.map_or_else(Path::new, |g| t.outline(g))
                }
                Program::Type1(_) | Program::None => Path::new(),
            };
        }
        let name = self.name(code);
        match &self.program {
            Program::Type1(t) => {
                if t.has(name) {
                    return t.outline(name);
                }
                // Nome que a fonte não tem: a codificação dela resolve.
                t.code_name(code as u8)
                    .filter(|n| t.has(n) && name.is_empty())
                    .map_or_else(Path::new, |n| t.outline(n))
            }
            Program::Cff(c) => self
                .cff_gid(c, code)
                .map_or_else(Path::new, |g| c.outline(g)),
            Program::OpenType(t, c) => self
                .cff_gid(c, code)
                .or_else(|| self.simple_gid(t, code))
                .map_or_else(Path::new, |g| c.outline(g)),
            Program::TrueType(t) => self
                .simple_gid(t, code)
                .map_or_else(Path::new, |g| t.outline(g)),
            Program::None => Path::new(),
        }
    }

    /// CID → glifo pelo `CIDToGIDMap`.
    fn mapped(&self, cid: u16) -> Option<u16> {
        let Some(m) = &self.cid_to_gid else {
            return Some(cid);
        };
        let i = cid as usize * 2;
        Some(u16::from_be_bytes([*m.get(i)?, *m.get(i + 1)?]))
    }

    fn cff_gid(&self, c: &Cff, code: u32) -> Option<u16> {
        if c.cid {
            return Some(code as u16).filter(|g| (*g as usize) < c.glyphs());
        }
        let name = self.name(code);
        c.by_name(name).or_else(|| {
            if name.is_empty() {
                c.by_code(code as u8)
            } else {
                None
            }
        })
    }

    /// Glifo de um código numa TrueType simples.
    fn simple_gid(&self, t: &Sfnt, code: u32) -> Option<u16> {
        let name = self.name(code);
        let c = code as u8;
        let by_name = || {
            if name.is_empty() {
                return None;
            }
            let u = encoding::unicode(name).and_then(|s| s.chars().next());
            u.and_then(|u| t.unicode(u))
                .or_else(|| {
                    let m = encoding::mac_roman().iter().position(|n| *n == name)?;
                    t.lookup(1, 0, m as u32)
                })
                .or_else(|| t.by_name(name))
        };
        let names_first = self.has_encoding && (!self.symbolic || !t.has_cmap(3, 0));
        let g = if names_first {
            by_name().or_else(|| t.symbolic(c))
        } else {
            t.symbolic(c).or_else(by_name)
        };
        g.or_else(|| {
            // Sem tabela nenhuma: o código é o glifo.
            let bare = !t.has_cmap(3, 1) && !t.has_cmap(3, 0) && !t.has_cmap(1, 0);
            (bare && (code as usize) < t.glyphs()).then_some(code as u16)
        })
    }

    fn substitute_for(&self, code: u32) -> Option<(&Sfnt, u16)> {
        if self.pi == Some("Symbol") && !self.has_encoding {
            let f = self.subs.first()?;
            if let Some(g) = f.symbolic(code as u8) {
                return Some((f, g));
            }
        }
        let t = self.text(code);
        let c = t.chars().next()?;
        self.subs
            .iter()
            .find_map(|f| Some((f, f.unicode(c)?)))
            .or_else(|| {
                // Traço suave, espaço duro.
                let c = match c {
                    '\u{a0}' => ' ',
                    '\u{ad}' | '\u{2010}' | '\u{2011}' => '-',
                    _ => return None,
                };
                self.subs.iter().find_map(|f| Some((f, f.unicode(c)?)))
            })
    }
}

/// Separa as ligaduras: quem busca digita "fi", não "ﬁ".
fn expand(t: &str) -> String {
    let mut o = String::with_capacity(t.len());
    for c in t.chars() {
        match c {
            '\u{fb00}' => o.push_str("ff"),
            '\u{fb01}' => o.push_str("fi"),
            '\u{fb02}' => o.push_str("fl"),
            '\u{fb03}' => o.push_str("ffi"),
            '\u{fb04}' => o.push_str("ffl"),
            '\u{fb05}' | '\u{fb06}' => o.push_str("st"),
            '\u{a0}' => o.push(' '),
            '\u{ad}' => o.push('-'),
            c if c.is_control() => {}
            c => o.push(c),
        }
    }
    o
}

fn face_outline(f: &Sfnt, g: u16) -> Path {
    if f.has_glyf() {
        return f.outline(g);
    }
    f.table(b"CFF ")
        .and_then(|d| Cff::new(d.to_vec()))
        .map_or_else(Path::new, |c| c.outline(g))
}

/// Programa embutido, reconhecido pelo conteúdo (a chave às vezes mente).
fn program(f: &File, info: &Dict) -> Program {
    for k in ["FontFile", "FontFile2", "FontFile3"] {
        let Obj::Stream(s) = f.get(info, k) else {
            continue;
        };
        let Some(d) = f.decode(&s) else { continue };
        let sfnt = [&b"\0\x01\0\0"[..], b"true", b"OTTO", b"ttcf"]
            .iter()
            .any(|m| d.starts_with(m));
        if sfnt {
            let Some(t) = Sfnt::new(Rc::new(d), 0) else {
                continue;
            };
            if t.has_glyf() {
                return Program::TrueType(t);
            }
            if let Some(c) = t.table(b"CFF ").and_then(|c| Cff::new(c.to_vec())) {
                return Program::OpenType(t, c);
            }
        } else if d.starts_with(b"%!") || d.first() == Some(&0x80) || k == "FontFile" {
            if let Some(t) = Type1::new(&d) {
                return Program::Type1(t);
            }
            if let Some(c) = Cff::new(d) {
                return Program::Cff(c);
            }
        } else if let Some(c) = Cff::new(d) {
            return Program::Cff(c);
        }
    }
    Program::None
}
