//! Fontes Type 1 (PFA e PFB): decifra e lê o que o desenho precisa.

use std::collections::HashMap;

use rush_canvas::Path;
use rush_gfx::Affine;

use super::charstring;
use super::encoding;
use crate::file::find;
use crate::obj::{Lexer, Obj, Token};

pub struct Type1 {
    subrs: Vec<Vec<u8>>,
    glyphs: HashMap<String, Vec<u8>>,
    /// Codificação embutida (`None` = a padrão).
    codes: Option<HashMap<u8, String>>,
    m: Affine,
}

/// A cifra do Type 1 é só ofuscação, com chave pública na especificação.
fn decrypt(d: &[u8], mut r: u16, skip: usize) -> Vec<u8> {
    let mut out: Vec<u8> = d
        .iter()
        .map(|&c| {
            let p = c ^ (r >> 8) as u8;
            r = (c as u16)
                .wrapping_add(r)
                .wrapping_mul(52845)
                .wrapping_add(22719);
            p
        })
        .collect();
    out.drain(..skip.min(out.len()));
    out
}

/// Tira os cabeçalhos de segmento do PFB.
fn unwrap_pfb(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(h) = d.get(at..at + 6) {
        if h[0] != 0x80 || h[1] == 3 {
            break;
        }
        let n = u32::from_le_bytes([h[2], h[3], h[4], h[5]]) as usize;
        let from = at + 6;
        let to = from.saturating_add(n).min(d.len());
        out.extend_from_slice(&d[from..to]);
        at = to;
    }
    out
}

impl Type1 {
    pub fn new(d: &[u8]) -> Option<Type1> {
        let own;
        let d = if d.first() == Some(&0x80) {
            own = unwrap_pfb(d);
            &own[..]
        } else {
            d
        };
        let at = find(d, b"eexec", 0)?;
        let clear = &d[..at];
        let mut p = at + 5;
        // Um espaço (ou CR LF) separa o `eexec` dos dados.
        while matches!(d.get(p), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            p += 1;
        }
        let body = &d[p..];
        let hex = body.len() >= 4 && body[..4].iter().all(u8::is_ascii_hexdigit);
        let private = if hex {
            decrypt(
                &crate::filter::ascii_hex(body, crate::filter::MAX_OUT),
                55665,
                4,
            )
        } else {
            decrypt(body, 55665, 4)
        };
        let mut f = Type1 {
            subrs: Vec::new(),
            glyphs: HashMap::new(),
            codes: None,
            m: Affine::new(0.001, 0.0, 0.0, 0.001, 0.0, 0.0),
        };
        f.header(clear);
        f.private(&private);
        (!f.glyphs.is_empty()).then_some(f)
    }

    fn header(&mut self, d: &[u8]) {
        if let Some(p) = find(d, b"/FontMatrix", 0) {
            let mut lx = Lexer::new(d, p + 11);
            if let Some(o) = lx.object() {
                let v: Vec<f32> = o
                    .array()
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(Obj::f32)
                    .collect();
                if let [a, b, c, d, e, f] = v[..] {
                    if a * d - b * c != 0.0 {
                        self.m = Affine::new(a, b, c, d, e, f);
                    }
                }
            }
        }
        let Some(p) = find(d, b"/Encoding", 0) else {
            return;
        };
        let mut lx = Lexer::new(d, p + 9);
        if matches!(lx.token(), Some(Token::Word(w)) if &*w == "StandardEncoding") {
            return;
        }
        let mut m = HashMap::new();
        while let Some(t) = lx.token() {
            let Token::Word(w) = t else { continue };
            match &*w {
                "dup" => {
                    if let (Some(Token::Obj(Obj::Int(c))), Some(Token::Obj(Obj::Name(n)))) =
                        (lx.token(), lx.token())
                    {
                        if let Ok(c) = u8::try_from(c) {
                            m.insert(c, n.to_string());
                        }
                    }
                }
                "def" | "readonly" => break,
                _ => {}
            }
        }
        self.codes = Some(m);
    }

    fn private(&mut self, d: &[u8]) {
        let int = |k: &[u8]| {
            find(d, k, 0).and_then(|p| match Lexer::new(d, p + k.len()).token() {
                Some(Token::Obj(Obj::Int(n))) => Some(n),
                _ => None,
            })
        };
        let skip = int(b"/lenIV").unwrap_or(4);
        let open = |s: &[u8]| {
            if skip < 0 {
                s.to_vec()
            } else {
                decrypt(s, 4330, skip as usize)
            }
        };
        // `<n> RD <bytes>`: o operador muda de nome, os bytes vêm depois de
        // um espaço.
        let binary = |lx: &mut Lexer, n: i64| -> Option<Vec<u8>> {
            lx.token()?;
            let from = lx.at + 1;
            let to = from.checked_add(usize::try_from(n).ok()?)?;
            let s = d.get(from..to)?;
            lx.at = to;
            Some(open(s))
        };
        let glyphs = find(d, b"/CharStrings", 0).unwrap_or(d.len());
        if let Some(p) = find(d, b"/Subrs", 0).filter(|p| *p < glyphs) {
            let mut lx = Lexer::new(d, p + 6);
            while lx.at < glyphs {
                let Some(t) = lx.token() else { break };
                if !matches!(t, Token::Word(w) if &*w == "dup") {
                    continue;
                }
                let (Some(Token::Obj(Obj::Int(i))), Some(Token::Obj(Obj::Int(n)))) =
                    (lx.token(), lx.token())
                else {
                    continue;
                };
                let Some(s) = binary(&mut lx, n) else { break };
                if let Some(i) = usize::try_from(i).ok().filter(|i| *i < 65536) {
                    if self.subrs.len() <= i {
                        self.subrs.resize(i + 1, Vec::new());
                    }
                    self.subrs[i] = s;
                }
            }
        }
        let mut lx = Lexer::new(d, glyphs + 12);
        while let Some(t) = lx.token() {
            match t {
                Token::Obj(Obj::Name(name)) => {
                    let Some(Token::Obj(Obj::Int(n))) = lx.token() else {
                        continue;
                    };
                    let Some(s) = binary(&mut lx, n) else { break };
                    self.glyphs.entry(name.to_string()).or_insert(s);
                }
                Token::Word(w) if &*w == "end" => break,
                _ => {}
            }
        }
    }

    pub fn has(&self, name: &str) -> bool {
        self.glyphs.contains_key(name)
    }

    pub fn code_name(&self, c: u8) -> Option<&str> {
        match &self.codes {
            Some(m) => m.get(&c).map(String::as_str),
            None => encoding::standard()
                .get(c as usize)
                .copied()
                .filter(|n| !n.is_empty()),
        }
    }

    pub fn outline(&self, name: &str) -> Path {
        self.outline_at(name, 0).0
    }

    fn outline_at(&self, name: &str, depth: u32) -> (Path, f32) {
        let mut out = Path::new();
        let Some(c) = self.glyphs.get(name) else {
            return (out, 0.0);
        };
        let mut t = charstring::Type1::new(&self.subrs);
        t.run(c);
        out.add_path(&t.pen.path, Some(self.m));
        if let (Some((dx, dy, b, a)), 0) = (t.seac, depth) {
            let std = encoding::standard();
            out.add_path(&self.outline_at(std[b as usize], 1).0, None);
            let m = &self.m;
            let (ox, oy) = (m.a * dx + m.c * dy, m.b * dx + m.d * dy);
            // O deslocamento é o da origem do acento, que já vem no contorno.
            out.add_path(
                &self.outline_at(std[a as usize], 1).0,
                Some(Affine::translate(ox, oy)),
            );
        }
        (out, t.width * self.m.a)
    }
}
