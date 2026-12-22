//! Regras cosméticas (esconder elementos): seletores por site e genéricos.
//!
//! As genéricas (dezenas de milhares) não vão para a página: ela manda as
//! classes e ids que tem, e volta só o que pode casar.

use std::collections::{HashMap, HashSet};

use crate::hash::{class_key, domain_hashes, fnv64, id_key};
use crate::index::{Index, MAX_RULES};
use crate::net::PageFlags;

const NONE: u32 = u32::MAX;
/// Teto do CSS devolvido por consulta.
const MAX_CSS: usize = 1 << 20;

/// Uma regra cosmética lida.
#[derive(Debug)]
pub struct CosRule<'a> {
    /// Domínios e se são negados (`~`).
    pub domains: Vec<(&'a str, bool)>,
    pub selector: &'a str,
    /// Declarações de `:style(...)`; `None` esconde.
    pub style: Option<&'a str>,
    /// `#@#`.
    pub exception: bool,
}

struct Rule {
    text: u32,
    len: u16,
    style: u16,
    /// Domínios excluídos: posição em `excl` (tamanho e hashes).
    excl: u32,
}

#[derive(Default)]
pub struct CosmeticsBuilder {
    text: String,
    rules: Vec<Rule>,
    excl: Vec<u64>,
    generic: Vec<(u32, u32)>,
    unkeyed: Vec<u32>,
    specific: Vec<(u32, u32)>,
    /// Exceções por domínio: (domínio, seletor).
    except: HashMap<u64, Vec<u64>>,
    /// Exceções sem domínio: seletores desligados em todo lugar.
    off: HashSet<u64>,
    interned: HashMap<u64, (u32, u16, u16)>,
    seen: HashSet<(u64, u64)>,
}

/// Classes e ids que o seletor exige em algum elemento da página: a última
/// citada fora de `:not()`/`:is()` e afins (parênteses e colchetes), que
/// costuma ser a mais específica.
fn selector_key(sel: &str) -> Option<u32> {
    let b = sel.as_bytes();
    // Lista de seletores no topo: nenhuma chave vale para todos.
    let mut depth = 0i32;
    let mut best = None;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'"' | b'\'' => {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    i += 1 + usize::from(b[i] == b'\\');
                }
            }
            b'\\' => return None,
            b',' if depth == 0 => return None,
            c @ (b'.' | b'#') if depth == 0 => {
                let s = i + 1;
                let mut e = s;
                while e < b.len()
                    && (b[e].is_ascii_alphanumeric() || matches!(b[e], b'-' | b'_') || b[e] >= 0x80)
                {
                    e += 1;
                }
                if b.get(e) == Some(&b'\\') {
                    return None;
                }
                if e > s {
                    let name = sel.get(s..e)?;
                    best = Some(if c == b'.' {
                        class_key(name)
                    } else {
                        id_key(name)
                    });
                    i = e;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    best
}

impl CosmeticsBuilder {
    pub fn add(&mut self, r: &CosRule) -> bool {
        let style = r.style.unwrap_or("");
        if r.selector.len() > 4096 || style.len() > 1024 || self.rules.len() >= MAX_RULES {
            return false;
        }
        let sel_hash = fnv64(r.selector.as_bytes());
        let (inc, exc): (Vec<_>, Vec<_>) = r.domains.iter().partition(|(_, neg)| !neg);
        if r.exception {
            if inc.is_empty() {
                self.off.insert(sel_hash);
            }
            for (d, _) in &inc {
                self.except
                    .entry(fnv64(d.as_bytes()))
                    .or_default()
                    .push(sel_hash);
            }
            return true;
        }
        let mut dom: Vec<u64> = r
            .domains
            .iter()
            .map(|(d, n)| fnv64(d.as_bytes()) ^ u64::from(*n))
            .collect();
        dom.sort_unstable();
        let dom_hash = dom.iter().fold(fnv64(style.as_bytes()), |h, d| {
            h.rotate_left(7).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ d
        });
        if !self.seen.insert((sel_hash, dom_hash)) {
            return true;
        }
        // O mesmo seletor aparece em muitos sites: um texto só.
        let key = sel_hash ^ fnv64(style.as_bytes()).rotate_left(1);
        let (text, len, slen) = *self.interned.entry(key).or_insert_with(|| {
            let at = self.text.len() as u32;
            self.text.push_str(r.selector);
            self.text.push_str(style);
            (at, r.selector.len() as u16, style.len() as u16)
        });
        let excl = if exc.is_empty() {
            NONE
        } else {
            let at = self.excl.len() as u32;
            self.excl.push(exc.len() as u64);
            self.excl
                .extend(exc.iter().map(|(d, _)| fnv64(d.as_bytes())));
            at
        };
        let n = self.rules.len() as u32;
        self.rules.push(Rule {
            text,
            len,
            style: slen,
            excl,
        });
        if inc.is_empty() {
            match selector_key(r.selector) {
                Some(k) => self.generic.push((k, n)),
                None => self.unkeyed.push(n),
            }
        } else {
            self.specific
                .extend(inc.iter().map(|(d, _)| (fnv64(d.as_bytes()) as u32, n)));
        }
        true
    }

    pub fn build(mut self) -> Cosmetics {
        self.text.shrink_to_fit();
        self.rules.shrink_to_fit();
        self.excl.shrink_to_fit();
        self.specific.sort_unstable();
        self.specific.shrink_to_fit();
        Cosmetics {
            generic: Index::build(&self.generic),
            specific: self.specific,
            text: self.text,
            rules: self.rules,
            excl: self.excl,
            unkeyed: self.unkeyed,
            except: self
                .except
                .into_iter()
                .map(|(k, v)| (k, v.into_boxed_slice()))
                .collect(),
            off: self.off,
        }
    }
}

pub struct Cosmetics {
    text: String,
    rules: Vec<Rule>,
    excl: Vec<u64>,
    generic: Index,
    /// Genéricas sem classe nem id (`[data-ad]`, `iframe[src*=...]`).
    unkeyed: Vec<u32>,
    /// (domínio, regra), em ordem: aqui o hash inteiro tem de bater (nada
    /// mais confere o domínio depois).
    specific: Vec<(u32, u32)>,
    except: HashMap<u64, Box<[u64]>>,
    off: HashSet<u64>,
}

impl Cosmetics {
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn bytes(&self) -> usize {
        self.text.capacity()
            + self.rules.capacity() * std::mem::size_of::<Rule>()
            + self.excl.capacity() * 8
            + self.generic.bytes()
            + self.specific.capacity() * 8
            + self.unkeyed.capacity() * 4
            + self
                .except
                .values()
                .map(|v| 32 + v.len() * 8)
                .sum::<usize>()
            + self.off.capacity() * 9
    }

    pub fn specific(&self, host: &str, site: &str, flags: PageFlags) -> String {
        let mut out = Css::new(self, host, site);
        if flags.allow_all || flags.no_cosmetic {
            return String::new();
        }
        if !flags.no_specific_hide {
            for d in out.domains.clone() {
                let d = d as u32;
                let from = self.specific.partition_point(|e| e.0 < d);
                for (_, n) in self.specific[from..].iter().take_while(|e| e.0 == d) {
                    out.push(*n);
                }
            }
        }
        if !flags.no_generic_hide {
            for n in &self.unkeyed {
                out.push(*n);
            }
        }
        out.css
    }

    pub fn generic(&self, host: &str, site: &str, flags: PageFlags, keys: &[u32]) -> String {
        if flags.allow_all || flags.no_cosmetic || flags.no_generic_hide {
            return String::new();
        }
        let mut out = Css::new(self, host, site);
        for k in keys {
            for n in self.generic.get(*k) {
                out.push(n);
            }
        }
        out.css
    }
}

/// Monta a folha de uma consulta: sem repetir regra e sem as exceções.
struct Css<'a> {
    c: &'a Cosmetics,
    domains: Vec<u64>,
    off: HashSet<u64>,
    seen: HashSet<u32>,
    css: String,
}

impl<'a> Css<'a> {
    fn new(c: &'a Cosmetics, host: &str, site: &str) -> Css<'a> {
        let domains = domain_hashes(host, site);
        Css {
            off: domains
                .iter()
                .filter_map(|d| c.except.get(d))
                .flat_map(|v| v.iter().copied())
                .collect(),
            domains,
            c,
            seen: HashSet::new(),
            css: String::new(),
        }
    }

    fn push(&mut self, n: u32) {
        let r = &self.c.rules[n as usize];
        if self.css.len() > MAX_CSS || !self.seen.insert(n) {
            return;
        }
        if r.excl != NONE {
            let at = r.excl as usize;
            let list = &self.c.excl[at + 1..at + 1 + self.c.excl[at] as usize];
            if list.iter().any(|d| self.domains.contains(d)) {
                return;
            }
        }
        let s = r.text as usize;
        let sel = &self.c.text[s..s + r.len as usize];
        let h = fnv64(sel.as_bytes());
        if self.off.contains(&h) || self.c.off.contains(&h) {
            return;
        }
        // Uma regra por seletor: um que o motor não entenda não derruba os
        // outros.
        self.css.push_str(sel);
        self.css.push('{');
        if r.style == 0 {
            self.css.push_str("display:none!important");
        } else {
            let e = s + r.len as usize;
            self.css.push_str(&self.c.text[e..e + r.style as usize]);
        }
        self.css.push_str("}\n");
    }
}
