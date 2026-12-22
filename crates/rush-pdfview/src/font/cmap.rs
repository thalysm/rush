//! CMaps: código → CID (fontes compostas) e código → texto (`ToUnicode`).

use std::collections::BTreeMap;

use crate::file::File;
use crate::obj::{Lexer, Obj, Token};

const MAX_ENTRIES: usize = 1 << 20;

#[derive(Default, Debug)]
pub struct CMap {
    /// (bytes, de, até).
    spaces: Vec<(u8, u32, u32)>,
    /// (de, até, CID do primeiro), em ordem.
    cids: Vec<(u32, u32, u32)>,
    texts: BTreeMap<u32, String>,
    pub vertical: bool,
    /// CMap predefinido cujos códigos são Unicode (UCS-2 ou UTF-16).
    pub unicode: bool,
    /// Predefinido sem tabela: os CIDs não são conhecidos.
    pub unknown: bool,
    /// Página de código do Windows de um CMap antigo.
    pub codepage: u32,
}

impl CMap {
    pub fn identity(vertical: bool) -> CMap {
        CMap {
            spaces: vec![(2, 0, 0xffff)],
            cids: vec![(0, 0xffff, 0)],
            vertical,
            ..CMap::default()
        }
    }

    /// CMap da entrada `Encoding` de uma fonte composta.
    pub fn new(f: &File, o: &Obj) -> CMap {
        let mut m = match o {
            Obj::Name(n) => return CMap::named(n),
            Obj::Stream(s) => {
                let mut m = CMap::default();
                if let Some(d) = f.decode(s) {
                    m.parse(&d);
                }
                if f.get(&s.dict, "WMode").int() == Some(1) {
                    m.vertical = true;
                }
                let used = f.get(&s.dict, "UseCMap");
                if let Some(n) = used.name() {
                    let base = CMap::named(n);
                    if m.spaces.is_empty() {
                        m.spaces = base.spaces;
                    }
                    m.cids.extend(base.cids);
                }
                m
            }
            _ => return CMap::identity(false),
        };
        if m.spaces.is_empty() {
            m.spaces = vec![(2, 0, 0xffff)];
        }
        m.cids.sort_by_key(|r| r.0);
        m
    }

    fn named(n: &str) -> CMap {
        let vertical = n.ends_with("-V") || n == "V";
        if n.starts_with("Identity") {
            return CMap::identity(vertical);
        }
        // As tabelas código → CID da Adobe (vários MB) não vêm junto; dos
        // CMaps em Unicode sai o texto, e com ele o glifo da substituta.
        let unicode = n.contains("UCS2") || n.contains("UTF16");
        let spaces = if unicode {
            vec![(2, 0, 0xffff)]
        } else if n.contains("RKSJ") {
            vec![
                (1, 0, 0x80),
                (1, 0xa0, 0xdf),
                (2, 0x8140, 0x9ffc),
                (2, 0xe040, 0xfcfc),
            ]
        } else if n.contains("EUC") || n.starts_with("GBK") || n.contains("B5") || n.contains("KSC")
        {
            vec![(1, 0, 0x80), (2, 0x8140, 0xfefe)]
        } else {
            vec![(2, 0, 0xffff)]
        };
        let codepage = if n.contains("RKSJ") {
            932
        } else if n == "EUC-H" || n == "EUC-V" {
            20932
        } else if n.starts_with("GB") {
            936
        } else if n.starts_with("ETen") || n.contains("B5") {
            950
        } else if n.starts_with("KSC") {
            949
        } else {
            0
        };
        CMap {
            codepage: if unicode { 0 } else { codepage },
            spaces,
            vertical,
            unicode,
            unknown: true,
            ..CMap::default()
        }
    }

    pub fn to_unicode(d: &[u8]) -> CMap {
        let mut m = CMap::default();
        m.parse(d);
        m
    }

    fn parse(&mut self, d: &[u8]) {
        let mut lx = Lexer::new(d, 0);
        let mut last = Obj::Null;
        let mut budget = MAX_ENTRIES;
        while let Some(t) = lx.token() {
            match t {
                Token::Word(w) => match &*w {
                    "begincodespacerange" => {
                        self.each(&mut lx, "endcodespacerange", 2, &mut budget, |m, v| {
                            if let (Some(a), Some(b)) = (v[0].str(), v[1].str()) {
                                if !a.is_empty() && a.len() <= 4 {
                                    m.spaces.push((a.len() as u8, code(a), code(b)));
                                }
                            }
                        })
                    }
                    "begincidrange" => self.each(&mut lx, "endcidrange", 3, &mut budget, |m, v| {
                        if let (Some(a), Some(b), Some(c)) = (v[0].str(), v[1].str(), v[2].int()) {
                            m.cids.push((code(a), code(b), c.clamp(0, 0xffff) as u32));
                        }
                    }),
                    "begincidchar" => self.each(&mut lx, "endcidchar", 2, &mut budget, |m, v| {
                        if let (Some(a), Some(c)) = (v[0].str(), v[1].int()) {
                            m.cids.push((code(a), code(a), c.clamp(0, 0xffff) as u32));
                        }
                    }),
                    "beginbfchar" => self.each(&mut lx, "endbfchar", 2, &mut budget, |m, v| {
                        if let (Some(a), Some(t)) = (v[0].str(), v[1].str()) {
                            m.texts.insert(code(a), utf16(t, 0));
                        }
                    }),
                    "beginbfrange" => self.each(&mut lx, "endbfrange", 3, &mut budget, |m, v| {
                        let (Some(a), Some(b)) = (v[0].str(), v[1].str()) else {
                            return;
                        };
                        let (a, b) = (code(a), code(b));
                        if b < a || b - a > 0xffff || m.texts.len() > MAX_ENTRIES {
                            return;
                        }
                        match &v[2] {
                            Obj::Str(t) => {
                                for c in a..=b {
                                    m.texts.insert(c, utf16(t, c - a));
                                }
                            }
                            Obj::Array(l) => {
                                for (c, t) in (a..=b).zip(l.iter()) {
                                    if let Some(t) = t.str() {
                                        m.texts.insert(c, utf16(t, 0));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }),
                    "def" => {}
                    _ => {}
                },
                Token::Obj(Obj::Int(1)) if last.name() == Some("WMode") => self.vertical = true,
                Token::Obj(o) => last = o,
                _ => {}
            }
        }
    }

    fn each(
        &mut self,
        lx: &mut Lexer,
        end: &str,
        n: usize,
        budget: &mut usize,
        mut add: impl FnMut(&mut CMap, &[Obj]),
    ) {
        let mut v = Vec::with_capacity(n);
        while *budget > 0 {
            *budget -= 1;
            let Some(t) = lx.token() else { return };
            if matches!(&t, Token::Word(w) if &**w == end) {
                return;
            }
            if let Some(o) = lx.finish(t, 0) {
                v.push(o);
                if v.len() == n {
                    add(self, &v);
                    v.clear();
                }
            }
        }
    }

    /// Texto dos códigos de dois bytes de uma codificação antiga.
    pub fn load_codepage(&mut self, char_of: &dyn Fn(u32, &[u8]) -> Option<char>) {
        for (n, a, b) in self.spaces.clone() {
            for c in a..=b.min(0xffff) {
                let bytes = [(c >> 8) as u8, c as u8];
                let bytes = if n == 1 { &bytes[1..] } else { &bytes[..] };
                if c & 255 >= 0x20 {
                    if let Some(t) = char_of(self.codepage, bytes) {
                        self.texts.entry(c).or_insert_with(|| t.into());
                    }
                }
            }
        }
    }

    /// Próximo código de `s`: (código, bytes).
    pub fn next(&self, s: &[u8]) -> (u32, usize) {
        for n in 1..=4usize.min(s.len()) {
            let c = code(&s[..n]);
            let hit = self.spaces.iter().any(|(l, a, b)| {
                // Cada byte tem de cair na faixa do byte correspondente.
                *l as usize == n
                    && (0..n).all(|i| {
                        let sh = 8 * i;
                        let (x, a, b) = (c >> sh & 255, a >> sh & 255, b >> sh & 255);
                        (a..=b).contains(&x)
                    })
            });
            if hit {
                return (c, n);
            }
        }
        // Fora de todas as faixas: anda o tamanho da menor.
        let n = self.spaces.iter().map(|s| s.0 as usize).min().unwrap_or(1);
        let n = n.clamp(1, s.len().max(1));
        (code(&s[..n.min(s.len())]), n)
    }

    pub fn cid(&self, c: u32) -> u32 {
        let i = self.cids.partition_point(|r| r.0 <= c);
        self.cids[..i]
            .iter()
            .rev()
            .take(64)
            .find(|r| c <= r.1)
            .map_or(0, |r| r.2 + (c - r.0))
    }

    pub fn text(&self, c: u32) -> Option<&str> {
        self.texts.get(&c).map(String::as_str)
    }

    pub fn has_texts(&self) -> bool {
        !self.texts.is_empty()
    }
}

fn code(s: &[u8]) -> u32 {
    s.iter().take(4).fold(0, |v, b| v << 8 | *b as u32)
}

/// UTF-16BE com `add` somado à última unidade.
fn utf16(s: &[u8], add: u32) -> String {
    let mut u: Vec<u16> = if s.len() == 1 {
        vec![s[0] as u16]
    } else {
        s.chunks_exact(2)
            .take(64)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect()
    };
    if let Some(l) = u.last_mut() {
        *l = l.wrapping_add(add as u16);
    }
    let t = String::from_utf16_lossy(&u);
    t.chars()
        .filter(|c| *c != '\0' && *c != '\u{fffd}')
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_and_chars() {
        let m = CMap::to_unicode(
            b"/WMode 1 def 1 begincodespacerange <00> <7f> <8140> <9ffc> endcodespacerange
              2 beginbfchar <01> <0041> <02> <D83DDE00> endbfchar
              2 beginbfrange <0010> <0012> <0061> <20> <21> [<0066> <00660069>] endbfrange
              1 begincidrange <8140> <817e> 633 endcidrange",
        );
        assert!(m.vertical);
        assert_eq!(m.text(1), Some("A"));
        assert_eq!(m.text(2), Some("\u{1f600}"));
        assert_eq!(m.text(0x12), Some("c"));
        assert_eq!(m.text(0x21), Some("fi"));
        assert_eq!(m.next(&[0x41, 0x42]), (0x41, 1));
        assert_eq!(m.next(&[0x81, 0x42]), (0x8142, 2));
        assert_eq!(m.cid(0x8142), 635);
        assert_eq!(m.next(&[0xff]), (0xff, 1));
    }
}
