//! Motor de expressões regulares próprio: o padrão vira um bytecode pequeno
//! executado por uma VM de backtracking com pilha explícita (sem recursão
//! no Rust, exceto em lookarounds), com orçamento de passos: um padrão
//! catastrófico lança erro em vez de travar a aba.
//!
//! A entrada é UTF-16; nos modos `u`/`v` os pares de surrogates contam
//! como um caractere.

mod parse;

use parse::{ClassNode, Node, Strings, INF};

use std::rc::Rc;

use crate::unicode::{in_set, CpSet};

/// Orçamento de passos por `exec` (≈ meio segundo no pior caso).
pub(crate) const STEP_BUDGET: u64 = 60_000_000;
/// Limite da pilha de backtracking (entradas).
const STACK_LIMIT: usize = 8_000_000;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Flags {
    pub(crate) global: bool,
    pub(crate) ignore_case: bool,
    pub(crate) multiline: bool,
    pub(crate) dot_all: bool,
    pub(crate) unicode: bool,
    pub(crate) unicode_sets: bool,
    pub(crate) sticky: bool,
    pub(crate) has_indices: bool,
}

impl Flags {
    pub(crate) fn parse(s: &str) -> Option<Flags> {
        let mut f = Flags::default();
        for c in s.chars() {
            let slot = match c {
                'g' => &mut f.global,
                'i' => &mut f.ignore_case,
                'm' => &mut f.multiline,
                's' => &mut f.dot_all,
                'u' => &mut f.unicode,
                'v' => &mut f.unicode_sets,
                'y' => &mut f.sticky,
                'd' => &mut f.has_indices,
                _ => return None,
            };
            if *slot {
                return None;
            }
            *slot = true;
        }
        if f.unicode && f.unicode_sets {
            return None;
        }
        Some(f)
    }

    /// Modo Unicode (`u` ou `v`).
    pub(crate) fn full_unicode(&self) -> bool {
        self.unicode || self.unicode_sets
    }
}

/// Casador de um caractere.
#[derive(Clone, Debug)]
enum Single {
    Char(u32),
    Any,
    Class(u32),
}

#[derive(Clone, Copy, Debug)]
enum Inst {
    /// Caractere (já canonizado se `i`); `back` = lookbehind.
    Char(u32, bool),
    Any(bool),
    Class(u32, bool),
    /// Tenta `a`; no backtrack, `b`.
    Split(u32, u32),
    Jmp(u32),
    Save(u32),
    /// Limpa os slots `[a, b)` (capturas de uma repetição).
    ClearCaps(u32, u32),
    Bol,
    Eol,
    WordB(bool),
    BackRef(u32, bool),
    BackRefNamed(u32, bool),
    RepInit(u32),
    /// Decide entre entrar no corpo e sair: (registrador, min, max,
    /// guloso, saída).
    RepLoop(u32, u32, u32, bool, u32),
    /// Início do corpo: guarda a posição (detecção de iteração vazia).
    RepBody(u32),
    /// Fim do corpo: (registrador, min, laço).
    RepEnd(u32, u32, u32),
    /// Repetição de um casador simples: (casador, min, max, guloso).
    RepSingle(u32, u32, u32, bool),
    /// Lookaround: (atrás, negado, fim); o corpo vem a seguir e termina
    /// em `LookMatch`.
    Look(bool, bool, u32),
    LookMatch,
    /// Uma das strings da tabela (modo `v`), a mais longa primeiro.
    Strings(u32, bool),
    Match,
}

/// Programa compilado.
pub(crate) struct Program {
    insts: Vec<Inst>,
    classes: Vec<Class>,
    strings: Vec<Rc<Strings>>,
    singles: Vec<Single>,
    /// Grupos nomeados de mesmo nome (índice em `names` → grupos).
    named_refs: Vec<Vec<u32>>,
    n_regs: u32,
    pub(crate) n_groups: u32,
    pub(crate) names: Vec<(String, u32)>,
    pub(crate) flags: Flags,
    /// Primeiro caractere obrigatório (para pular posições).
    first: Option<u16>,
    /// Só pode casar no início (`^` sem `m`).
    anchored: bool,
}

/// Erro de execução (orçamento estourado).
#[derive(Debug)]
pub(crate) struct ExecLimit;

pub(crate) type Captures = Vec<Option<(usize, usize)>>;

/// Compila `pattern` com as flags (texto). Erro: mensagem no estilo do V8.
pub(crate) fn compile(pattern: &[u16], flags: &str) -> Result<Program, String> {
    let f = Flags::parse(flags)
        .ok_or_else(|| format!("Invalid flags supplied to RegExp constructor '{flags}'"))?;
    let parsed = parse::parse(pattern, f.unicode, f.unicode_sets).map_err(|m| {
        format!(
            "Invalid regular expression: /{}/{}: {}",
            String::from_utf16_lossy(pattern),
            flags,
            m
        )
    })?;
    let mut c = Compiler {
        insts: Vec::new(),
        classes: Vec::new(),
        strings: Vec::new(),
        singles: Vec::new(),
        n_regs: 0,
        flags: f,
        names: &parsed.names,
        named_refs: Vec::new(),
    };
    c.insts.push(Inst::Save(0));
    c.node(&parsed.node, false);
    c.insts.push(Inst::Save(1));
    c.insts.push(Inst::Match);
    let first = if f.ignore_case {
        None
    } else {
        first_char(&parsed.node)
    };
    let anchored = !f.multiline && starts_anchored(&parsed.node);
    Ok(Program {
        insts: c.insts,
        classes: c.classes,
        strings: c.strings,
        singles: c.singles,
        named_refs: c.named_refs,
        n_regs: c.n_regs,
        n_groups: parsed.n_groups,
        names: parsed.names,
        flags: f,
        first,
        anchored,
    })
}

fn first_char(n: &Node) -> Option<u16> {
    match n {
        Node::Char(c) if *c < 0xD800 => Some(*c as u16),
        Node::Seq(v) => v.first().and_then(first_char),
        Node::Group(x, _) => first_char(x),
        Node::Repeat { node, min, .. } if *min > 0 => first_char(node),
        _ => None,
    }
}

fn starts_anchored(n: &Node) -> bool {
    match n {
        Node::Bol => true,
        Node::Seq(v) => v.first().is_some_and(starts_anchored),
        Node::Group(x, _) => starts_anchored(x),
        Node::Alt(v) => v.iter().all(starts_anchored),
        _ => false,
    }
}

/// Grupos de captura dentro de um nó: `[primeiro, último]`.
fn group_span(n: &Node, lo: &mut u32, hi: &mut u32) {
    match n {
        Node::Group(x, idx) => {
            if let Some(i) = idx {
                *lo = (*lo).min(*i);
                *hi = (*hi).max(*i);
            }
            group_span(x, lo, hi);
        }
        Node::Seq(v) | Node::Alt(v) => {
            for x in v {
                group_span(x, lo, hi);
            }
        }
        Node::Repeat { node, .. } | Node::Look { node, .. } => group_span(node, lo, hi),
        _ => {}
    }
}

struct Compiler<'a> {
    insts: Vec<Inst>,
    classes: Vec<Class>,
    strings: Vec<Rc<Strings>>,
    singles: Vec<Single>,
    n_regs: u32,
    flags: Flags,
    names: &'a [(String, u32)],
    named_refs: Vec<Vec<u32>>,
}

impl Compiler<'_> {
    fn pc(&self) -> u32 {
        self.insts.len() as u32
    }

    fn canon(&self, c: u32) -> u32 {
        if self.flags.ignore_case {
            canonicalize(c, self.flags.full_unicode())
        } else {
            c
        }
    }

    fn add_class(&mut self, cls: &ClassNode) {
        let c = Class::new(cls, self.flags.ignore_case, self.flags.full_unicode());
        self.classes.push(c);
    }

    fn single_of(&mut self, n: &Node) -> Option<Single> {
        match n {
            Node::Char(c) => Some(Single::Char(self.canon(*c))),
            Node::Any => Some(Single::Any),
            Node::Class(cls) => {
                self.add_class(cls);
                Some(Single::Class(self.classes.len() as u32 - 1))
            }
            Node::Group(x, None) => self.single_of(x),
            _ => None,
        }
    }

    fn node(&mut self, n: &Node, back: bool) {
        match n {
            Node::Empty => {}
            Node::Char(c) => {
                let c = self.canon(*c);
                self.insts.push(Inst::Char(c, back));
            }
            Node::Any => self.insts.push(Inst::Any(back)),
            Node::Class(cls) => {
                self.add_class(cls);
                let i = self.classes.len() as u32 - 1;
                self.insts.push(Inst::Class(i, back));
            }
            Node::Seq(v) => {
                if back {
                    for x in v.iter().rev() {
                        self.node(x, back);
                    }
                } else {
                    for x in v {
                        self.node(x, back);
                    }
                }
            }
            Node::Alt(v) => {
                // Split(L1, next) L1: a; Jmp end; next: Split(L2, next2)...
                let mut jumps = Vec::new();
                for (k, x) in v.iter().enumerate() {
                    if k + 1 < v.len() {
                        let sp = self.pc();
                        self.insts.push(Inst::Split(sp + 1, 0));
                        self.node(x, back);
                        jumps.push(self.pc());
                        self.insts.push(Inst::Jmp(0));
                        let next = self.pc();
                        self.insts[sp as usize] = Inst::Split(sp + 1, next);
                    } else {
                        self.node(x, back);
                    }
                }
                let end = self.pc();
                for j in jumps {
                    self.insts[j as usize] = Inst::Jmp(end);
                }
            }
            Node::Group(x, idx) => match idx {
                Some(i) => {
                    let (a, b) = if back {
                        (2 * i + 1, 2 * i)
                    } else {
                        (2 * i, 2 * i + 1)
                    };
                    self.insts.push(Inst::Save(a));
                    self.node(x, back);
                    self.insts.push(Inst::Save(b));
                }
                None => self.node(x, back),
            },
            Node::Strings(t) => {
                self.strings.push(t.clone());
                let i = self.strings.len() as u32 - 1;
                self.insts.push(Inst::Strings(i, back));
            }
            Node::Bol => self.insts.push(Inst::Bol),
            Node::Eol => self.insts.push(Inst::Eol),
            Node::WordB(b) => self.insts.push(Inst::WordB(*b)),
            Node::BackRef(i) => self.insts.push(Inst::BackRef(*i, back)),
            Node::NamedRef(name) => {
                let groups: Vec<u32> = self
                    .names
                    .iter()
                    .filter(|(n, _)| n == name)
                    .map(|(_, g)| *g)
                    .collect();
                if groups.len() == 1 {
                    self.insts.push(Inst::BackRef(groups[0], back));
                } else {
                    self.named_refs.push(groups);
                    let k = self.named_refs.len() as u32 - 1;
                    self.insts.push(Inst::BackRefNamed(k, back));
                }
            }
            Node::Look {
                node,
                behind,
                negate,
            } => {
                let at = self.pc();
                self.insts.push(Inst::Look(*behind, *negate, 0));
                self.node(node, *behind);
                self.insts.push(Inst::LookMatch);
                let end = self.pc();
                self.insts[at as usize] = Inst::Look(*behind, *negate, end);
            }
            Node::Repeat {
                node,
                min,
                max,
                greedy,
            } => {
                let (mut lo, mut hi) = (u32::MAX, 0);
                group_span(node, &mut lo, &mut hi);
                let has_groups = lo <= hi;
                if *max == 0 {
                    return;
                }
                if !has_groups && !back {
                    if let Some(s) = self.single_of(node) {
                        self.singles.push(s);
                        let k = self.singles.len() as u32 - 1;
                        self.insts.push(Inst::RepSingle(k, *min, *max, *greedy));
                        return;
                    }
                }
                if *min == 1 && *max == 1 {
                    self.node(node, back);
                    return;
                }
                let reg = self.n_regs;
                self.n_regs += 2;
                self.insts.push(Inst::RepInit(reg));
                let lp = self.pc();
                self.insts.push(Inst::RepLoop(reg, *min, *max, *greedy, 0));
                self.insts.push(Inst::RepBody(reg));
                if has_groups {
                    self.insts.push(Inst::ClearCaps(2 * lo, 2 * hi + 2));
                }
                self.node(node, back);
                self.insts.push(Inst::RepEnd(reg, *min, lp));
                let exit = self.pc();
                self.insts[lp as usize] = Inst::RepLoop(reg, *min, *max, *greedy, exit);
            }
        }
    }
}

// ------------------------------------------------------------- caixa

/// Canonicalize (ES): sem `u`, maiúscula simples (sem mapear não-ASCII
/// para ASCII); com `u`, dobra simples de caixa.
pub(crate) fn canonicalize(c: u32, unicode: bool) -> u32 {
    if c < 0x80 {
        if unicode {
            return if (0x41..=0x5A).contains(&c) {
                c + 32
            } else {
                c
            };
        }
        return if (0x61..=0x7A).contains(&c) {
            c - 32
        } else {
            c
        };
    }
    let Some(ch) = char::from_u32(c) else {
        return c;
    };
    if unicode {
        let mut up = ch.to_uppercase();
        let base = match (up.next(), up.next()) {
            (Some(u), None) => u,
            _ => ch,
        };
        let mut lo = base.to_lowercase();
        match (lo.next(), lo.next()) {
            (Some(l), None) => l as u32,
            _ => {
                let mut lo = ch.to_lowercase();
                match (lo.next(), lo.next()) {
                    (Some(l), None) => l as u32,
                    _ => c,
                }
            }
        }
    } else {
        let mut up = ch.to_uppercase();
        match (up.next(), up.next()) {
            (Some(u), None) => {
                let u = u as u32;
                if u < 0x80 {
                    c
                } else {
                    u
                }
            }
            _ => c,
        }
    }
}

// ------------------------------------------------------------ classes

/// Une faixas quaisquer num conjunto ordenado e disjunto.
fn normalize_ranges(mut v: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    v.sort_unstable();
    let mut out: Vec<(u32, u32)> = Vec::with_capacity(v.len());
    for (a, b) in v {
        match out.last_mut() {
            Some(l) if a <= l.1.saturating_add(1) => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

fn complement(v: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out = Vec::with_capacity(v.len() + 1);
    let mut next = 0;
    for &(a, b) in v {
        if a > next {
            out.push((next, a - 1));
        }
        next = b + 1;
    }
    if next <= 0x10FFFF {
        out.push((next, 0x10FFFF));
    }
    out
}

fn intersect(a: &[(u32, u32)], b: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < a.len() && j < b.len() {
        let (lo, hi) = (a[i].0.max(b[j].0), a[i].1.min(b[j].1));
        if lo <= hi {
            out.push((lo, hi));
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// Resolve a árvore da classe num conjunto de faixas.
fn class_set(cls: &ClassNode) -> CpSet {
    match cls {
        ClassNode::Set(s) => s.clone(),
        ClassNode::Ranges(r) => normalize_ranges(r.clone()).into(),
        ClassNode::Union(v) if v.len() == 1 => class_set(&v[0]),
        ClassNode::Union(v) => {
            let all = v.iter().flat_map(|x| class_set(x).to_vec()).collect();
            normalize_ranges(all).into()
        }
        ClassNode::Not(x) => complement(&class_set(x)).into(),
        ClassNode::Inter(v) => {
            let mut it = v.iter();
            let mut acc = it.next().map_or_else(|| Vec::new().into(), class_set);
            for x in it {
                acc = intersect(&acc, &class_set(x)).into();
            }
            acc
        }
        ClassNode::Diff(a, b) => intersect(&class_set(a), &complement(&class_set(b))).into(),
    }
}

/// Classe compilada: mapa de bits para ASCII e busca binária para o resto.
struct Class {
    ascii: u128,
    set: CpSet,
    /// Negada por fora (com `i`, a negação vale depois das equivalências).
    negate: bool,
}

impl Class {
    fn new(cls: &ClassNode, icase: bool, unicode: bool) -> Self {
        let (inner, negate) = match cls {
            ClassNode::Not(x) => (&**x, true),
            _ => (cls, false),
        };
        let set = class_set(inner);
        let mut c = Class {
            ascii: 0,
            set,
            negate,
        };
        for k in 0..128 {
            if c.has_slow(k, icase, unicode) {
                c.ascii |= 1 << k;
            }
        }
        c
    }

    #[inline]
    fn has(&self, c: u32, icase: bool, unicode: bool) -> bool {
        if c < 128 {
            return self.ascii & (1 << c) != 0;
        }
        self.has_slow(c, icase, unicode)
    }

    fn has_slow(&self, c: u32, icase: bool, unicode: bool) -> bool {
        let r = in_set(c, &self.set) || (icase && set_has_ic(&self.set, c, unicode));
        r != self.negate
    }
}

/// Algum outro equivalente de caixa de `c` está no conjunto?
fn set_has_ic(set: &[(u32, u32)], c: u32, unicode: bool) -> bool {
    let k = canonicalize(c, unicode);
    if k != c && in_set(k, set) {
        return true;
    }
    if let Some(ch) = char::from_u32(c) {
        for v in ch.to_lowercase().chain(ch.to_uppercase()) {
            let v = v as u32;
            if v != c && canonicalize(v, unicode) == k && in_set(v, set) {
                return true;
            }
        }
    }
    false
}

// ----------------------------------------------------------------- VM

#[derive(Clone, Copy)]
enum Bt {
    Branch(u32, usize),
    Slot(u32, usize),
    Reg(u32, usize),
    /// Repetição gulosa: (próximo pc, posição mínima, posição atual).
    Greedy(u32, usize, usize),
    /// Repetição preguiçosa: (pc da instrução, contagem, posição).
    Lazy(u32, u32, usize),
}

const UNSET: usize = usize::MAX;

struct Vm<'a> {
    p: &'a Program,
    input: &'a [u16],
    caps: Vec<usize>,
    regs: Vec<usize>,
    stack: Vec<Bt>,
    steps: u64,
    unicode: bool,
    icase: bool,
}

fn is_line_term(c: u32) -> bool {
    matches!(c, 0x0A | 0x0D | 0x2028 | 0x2029)
}

fn is_word(c: u32) -> bool {
    matches!(c, 0x30..=0x39 | 0x41..=0x5A | 0x5F | 0x61..=0x7A)
}

impl Vm<'_> {
    #[inline]
    fn read_fwd(&self, pos: usize) -> Option<(u32, usize)> {
        let u = *self.input.get(pos)? as u32;
        if self.unicode && (0xD800..0xDC00).contains(&u) {
            if let Some(&lo) = self.input.get(pos + 1) {
                let lo = lo as u32;
                if (0xDC00..0xE000).contains(&lo) {
                    return Some((0x10000 + ((u - 0xD800) << 10) + (lo - 0xDC00), pos + 2));
                }
            }
        }
        Some((u, pos + 1))
    }

    #[inline]
    fn read_back(&self, pos: usize) -> Option<(u32, usize)> {
        if pos == 0 {
            return None;
        }
        let u = self.input[pos - 1] as u32;
        if self.unicode && (0xDC00..0xE000).contains(&u) && pos >= 2 {
            let hi = self.input[pos - 2] as u32;
            if (0xD800..0xDC00).contains(&hi) {
                return Some((0x10000 + ((hi - 0xD800) << 10) + (u - 0xDC00), pos - 2));
            }
        }
        Some((u, pos - 1))
    }

    #[inline]
    fn read(&self, pos: usize, back: bool) -> Option<(u32, usize)> {
        if back {
            self.read_back(pos)
        } else {
            self.read_fwd(pos)
        }
    }

    #[inline]
    fn single_ok(&self, s: &Single, c: u32) -> bool {
        match s {
            Single::Char(x) => {
                if self.icase {
                    canonicalize(c, self.unicode) == *x
                } else {
                    c == *x
                }
            }
            Single::Any => self.p.flags.dot_all || !is_line_term(c),
            Single::Class(k) => self.class_ok(*k, c),
        }
    }

    #[inline]
    fn class_ok(&self, k: u32, c: u32) -> bool {
        self.p.classes[k as usize].has(c, self.icase, self.unicode)
    }

    fn is_word_at(&self, pos: usize) -> bool {
        pos < self.input.len() && is_word(self.input[pos] as u32)
    }

    fn set_slot(&mut self, i: u32, v: usize) {
        let old = self.caps[i as usize];
        self.stack.push(Bt::Slot(i, old));
        self.caps[i as usize] = v;
    }

    fn set_reg(&mut self, i: u32, v: usize) {
        let old = self.regs[i as usize];
        self.stack.push(Bt::Reg(i, old));
        self.regs[i as usize] = v;
    }

    /// Compara a captura `g` em `pos` (para trás se `back`).
    fn backref(&self, g: u32, pos: usize, back: bool) -> Option<usize> {
        let (s, e) = (
            self.caps.get(2 * g as usize).copied().unwrap_or(UNSET),
            self.caps.get(2 * g as usize + 1).copied().unwrap_or(UNSET),
        );
        if s == UNSET || e == UNSET || e < s {
            return Some(pos);
        }
        let len = e - s;
        let (from, to) = if back {
            if pos < len {
                return None;
            }
            (pos - len, pos - len)
        } else {
            if pos + len > self.input.len() {
                return None;
            }
            (pos, pos + len)
        };
        for k in 0..len {
            let a = self.input[s + k] as u32;
            let b = self.input[from + k] as u32;
            if a != b
                && !(self.icase && canonicalize(a, self.unicode) == canonicalize(b, self.unicode))
            {
                return None;
            }
        }
        Some(to)
    }

    /// Posições depois de cada string da tabela que casa em `pos`, da mais
    /// longa para a mais curta.
    fn match_strings(&self, t: &Strings, pos: usize, back: bool) -> Vec<usize> {
        let eq = |a: u32, b: u32| {
            a == b
                || (self.icase && canonicalize(a, self.unicode) == canonicalize(b, self.unicode))
        };
        let try_one = |s: &[u32]| -> Option<usize> {
            let mut p = pos;
            for k in 0..s.len() {
                let want = if back { s[s.len() - 1 - k] } else { s[k] };
                let (c, np) = self.read(p, back)?;
                if !eq(c, want) {
                    return None;
                }
                p = np;
            }
            Some(p)
        };
        let mut hits: Vec<(usize, usize)> = Vec::new();
        if back || self.icase {
            // Sem índice pelo primeiro caractere: olha todas.
            for s in t.by_first.values().flatten() {
                hits.extend(try_one(s).map(|p| (s.len(), p)));
            }
            hits.sort_unstable_by_key(|h| std::cmp::Reverse(h.0));
        } else if let Some(l) = self.read(pos, back).and_then(|(c, _)| t.by_first.get(&c)) {
            hits.extend(l.iter().filter_map(|s| Some((s.len(), try_one(s)?))));
        }
        hits.into_iter().map(|h| h.1).collect()
    }

    /// Executa a partir de `pc`/`pos` até `Match`/`LookMatch`; devolve a
    /// posição final ou `None` (falha). A pilha abaixo de `base` não é
    /// tocada.
    fn run(&mut self, mut pc: u32, mut pos: usize) -> Result<Option<usize>, ExecLimit> {
        let base = self.stack.len();
        loop {
            self.steps += 1;
            if self.steps > STEP_BUDGET || self.stack.len() > STACK_LIMIT {
                return Err(ExecLimit);
            }
            let mut ok = true;
            match self.p.insts[pc as usize] {
                Inst::Char(c, back) => match self.read(pos, back) {
                    Some((x, np)) => {
                        let eq = if self.icase {
                            x == c || canonicalize(x, self.unicode) == c
                        } else {
                            x == c
                        };
                        if eq {
                            pos = np;
                            pc += 1;
                        } else {
                            ok = false;
                        }
                    }
                    None => ok = false,
                },
                Inst::Any(back) => match self.read(pos, back) {
                    Some((x, np)) if self.p.flags.dot_all || !is_line_term(x) => {
                        pos = np;
                        pc += 1;
                    }
                    _ => ok = false,
                },
                Inst::Class(k, back) => match self.read(pos, back) {
                    Some((x, np)) if self.class_ok(k, x) => {
                        pos = np;
                        pc += 1;
                    }
                    _ => ok = false,
                },
                Inst::Strings(k, back) => {
                    let ends = self.match_strings(&self.p.strings[k as usize], pos, back);
                    match ends.split_first() {
                        Some((&first, rest)) => {
                            for &e in rest.iter().rev() {
                                self.stack.push(Bt::Branch(pc + 1, e));
                            }
                            pos = first;
                            pc += 1;
                        }
                        None => ok = false,
                    }
                }
                Inst::Split(a, b) => {
                    self.stack.push(Bt::Branch(b, pos));
                    pc = a;
                }
                Inst::Jmp(a) => pc = a,
                Inst::Save(i) => {
                    self.set_slot(i, pos);
                    pc += 1;
                }
                Inst::ClearCaps(a, b) => {
                    for i in a..b {
                        if self.caps[i as usize] != UNSET {
                            self.set_slot(i, UNSET);
                        }
                    }
                    pc += 1;
                }
                Inst::Bol => {
                    if pos == 0
                        || (self.p.flags.multiline && is_line_term(self.input[pos - 1] as u32))
                    {
                        pc += 1;
                    } else {
                        ok = false;
                    }
                }
                Inst::Eol => {
                    if pos == self.input.len()
                        || (self.p.flags.multiline && is_line_term(self.input[pos] as u32))
                    {
                        pc += 1;
                    } else {
                        ok = false;
                    }
                }
                Inst::WordB(want) => {
                    let a = pos > 0 && self.is_word_at(pos - 1);
                    let b = self.is_word_at(pos);
                    if (a != b) == want {
                        pc += 1;
                    } else {
                        ok = false;
                    }
                }
                Inst::BackRef(g, back) => match self.backref(g, pos, back) {
                    Some(np) => {
                        pos = np;
                        pc += 1;
                    }
                    None => ok = false,
                },
                Inst::BackRefNamed(k, back) => {
                    let groups = &self.p.named_refs[k as usize];
                    let g = groups
                        .iter()
                        .copied()
                        .find(|g| self.caps[2 * *g as usize] != UNSET)
                        .unwrap_or(groups[0]);
                    match self.backref(g, pos, back) {
                        Some(np) => {
                            pos = np;
                            pc += 1;
                        }
                        None => ok = false,
                    }
                }
                Inst::RepInit(r) => {
                    self.set_reg(r, 0);
                    pc += 1;
                }
                Inst::RepLoop(r, min, max, greedy, exit) => {
                    let c = self.regs[r as usize] as u32;
                    if c < min {
                        pc += 1;
                    } else if max != INF && c >= max {
                        pc = exit;
                    } else if greedy {
                        self.stack.push(Bt::Branch(exit, pos));
                        pc += 1;
                    } else {
                        self.stack.push(Bt::Branch(pc + 1, pos));
                        pc = exit;
                    }
                }
                Inst::RepBody(r) => {
                    self.set_reg(r + 1, pos);
                    pc += 1;
                }
                Inst::RepEnd(r, min, lp) => {
                    let c = self.regs[r as usize] as u32;
                    if c >= min && pos == self.regs[r as usize + 1] {
                        ok = false;
                    } else {
                        self.set_reg(r, c as usize + 1);
                        pc = lp;
                    }
                }
                Inst::RepSingle(k, min, max, greedy) => {
                    let s = &self.p.singles[k as usize];
                    let mut p = pos;
                    let mut n = 0u32;
                    while n < min {
                        match self.read_fwd(p) {
                            Some((x, np)) if self.single_ok(s, x) => {
                                p = np;
                                n += 1;
                            }
                            _ => break,
                        }
                    }
                    if n < min {
                        ok = false;
                    } else if greedy {
                        let min_pos = p;
                        while max == INF || n < max {
                            match self.read_fwd(p) {
                                Some((x, np)) if self.single_ok(s, x) => {
                                    p = np;
                                    n += 1;
                                }
                                _ => break,
                            }
                            self.steps += 1;
                        }
                        if p > min_pos {
                            self.stack.push(Bt::Greedy(pc + 1, min_pos, p));
                        }
                        pos = p;
                        pc += 1;
                    } else {
                        if max == INF || n < max {
                            self.stack.push(Bt::Lazy(pc, n, p));
                        }
                        pos = p;
                        pc += 1;
                    }
                }
                Inst::Look(behind, negate, end) => {
                    let h = self.stack.len();
                    let r = self.run(pc + 1, pos)?;
                    match (r.is_some(), negate) {
                        (true, false) => {
                            // Mantém as capturas (os desfazimentos ficam).
                            let undo: Vec<Bt> = self.stack[h..]
                                .iter()
                                .filter(|b| matches!(b, Bt::Slot(..) | Bt::Reg(..)))
                                .copied()
                                .collect();
                            self.stack.truncate(h);
                            self.stack.extend(undo);
                            pc = end;
                        }
                        (false, true) => pc = end,
                        (true, true) => {
                            self.unwind_to(h);
                            ok = false;
                        }
                        (false, false) => ok = false,
                    }
                    let _ = behind;
                }
                Inst::LookMatch | Inst::Match => return Ok(Some(pos)),
            }
            if ok {
                continue;
            }
            // Backtrack.
            loop {
                if self.stack.len() <= base {
                    return Ok(None);
                }
                match self.stack.pop() {
                    Some(Bt::Branch(p, q)) => {
                        pc = p;
                        pos = q;
                        break;
                    }
                    Some(Bt::Slot(i, v)) => self.caps[i as usize] = v,
                    Some(Bt::Reg(i, v)) => self.regs[i as usize] = v,
                    Some(Bt::Greedy(next, min_pos, cur)) => {
                        let np = match self.read_back(cur) {
                            Some((_, np)) if np >= min_pos => np,
                            _ => min_pos,
                        };
                        if np > min_pos {
                            self.stack.push(Bt::Greedy(next, min_pos, np));
                        }
                        pc = next;
                        pos = np;
                        break;
                    }
                    Some(Bt::Lazy(at, n, cur)) => {
                        let Inst::RepSingle(k, _, max, _) = self.p.insts[at as usize] else {
                            continue;
                        };
                        let s = &self.p.singles[k as usize];
                        match self.read_fwd(cur) {
                            Some((x, np)) if self.single_ok(s, x) => {
                                if max == INF || n + 1 < max {
                                    self.stack.push(Bt::Lazy(at, n + 1, np));
                                }
                                pc = at + 1;
                                pos = np;
                                break;
                            }
                            _ => continue,
                        }
                    }
                    None => return Ok(None),
                }
            }
        }
    }

    /// Desfaz tudo acima de `h`.
    fn unwind_to(&mut self, h: usize) {
        while self.stack.len() > h {
            match self.stack.pop() {
                Some(Bt::Slot(i, v)) => self.caps[i as usize] = v,
                Some(Bt::Reg(i, v)) => self.regs[i as usize] = v,
                _ => {}
            }
        }
    }
}

impl Program {
    /// Procura a partir de `start` (com `sticky`, só em `start`). Devolve
    /// as capturas (índices em unidades UTF-16).
    pub(crate) fn exec(&self, input: &[u16], start: usize) -> Result<Option<Captures>, ExecLimit> {
        let mut vm = Vm {
            p: self,
            input,
            caps: vec![UNSET; 2 * self.n_groups as usize],
            regs: vec![0; self.n_regs as usize],
            stack: Vec::new(),
            steps: 0,
            unicode: self.flags.full_unicode(),
            icase: self.flags.ignore_case,
        };
        let mut s = start;
        while s <= input.len() {
            if !self.flags.sticky {
                if self.anchored && s > 0 {
                    return Ok(None);
                }
                if let Some(f) = self.first {
                    match input[s..].iter().position(|&u| u == f) {
                        Some(k) => s += k,
                        None => return Ok(None),
                    }
                }
            }
            vm.stack.clear();
            for c in vm.caps.iter_mut() {
                *c = UNSET;
            }
            if vm.run(0, s)?.is_some() {
                let caps = (0..self.n_groups as usize)
                    .map(|g| {
                        let (a, b) = (vm.caps[2 * g], vm.caps[2 * g + 1]);
                        if a == UNSET || b == UNSET {
                            None
                        } else {
                            Some((a.min(b), a.max(b)))
                        }
                    })
                    .collect();
                return Ok(Some(caps));
            }
            if self.flags.sticky {
                return Ok(None);
            }
            // Avança um caractere (par de surrogates no modo Unicode).
            s += match vm.read_fwd(s) {
                Some((_, np)) => np - s,
                None => 1,
            };
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, f: &str, s: &str) -> Option<Vec<Option<String>>> {
        let pu: Vec<u16> = p.encode_utf16().collect();
        let su: Vec<u16> = s.encode_utf16().collect();
        let prog = compile(&pu, f).unwrap();
        prog.exec(&su, 0).unwrap().map(|caps| {
            caps.into_iter()
                .map(|c| c.map(|(a, b)| String::from_utf16_lossy(&su[a..b])))
                .collect()
        })
    }

    fn m0(p: &str, f: &str, s: &str) -> Option<String> {
        m(p, f, s).and_then(|v| v[0].clone())
    }

    #[test]
    fn basico() {
        assert_eq!(m0("abc", "", "xxabcx"), Some("abc".into()));
        assert_eq!(m0("a+b", "", "caaab"), Some("aaab".into()));
        assert_eq!(m0("a+?", "", "aaa"), Some("a".into()));
        assert_eq!(m0("a*?b", "", "aab"), Some("aab".into()));
        assert_eq!(m0("\\d{2,3}", "", "a12345"), Some("123".into()));
        assert_eq!(m0("^\\w+$", "", "hello_1"), Some("hello_1".into()));
        assert_eq!(m0("[^a-c]+", "", "abcdefa"), Some("def".into()));
        assert_eq!(m0("(?:ab)+", "", "ababab!"), Some("ababab".into()));
        assert_eq!(m0("x|y|z", "", "--z"), Some("z".into()));
        assert_eq!(m0("ABC", "i", "xabcx"), Some("abc".into()));
        assert_eq!(m0("^b", "m", "a\nb"), Some("b".into()));
        assert_eq!(m0("a.c", "", "a\nc"), None);
        assert_eq!(m0("a.c", "s", "a\nc"), Some("a\nc".into()));
        assert_eq!(m0("\\bfoo\\b", "", "a foo b"), Some("foo".into()));
    }

    #[test]
    fn capturas() {
        let r = m("(a)|(b)", "", "b").unwrap();
        assert_eq!(r[1], None);
        assert_eq!(r[2], Some("b".into()));
        let r = m("(a|(b))+", "", "ba").unwrap();
        assert_eq!(r[1], Some("a".into()));
        assert_eq!(r[2], None);
        let r = m("(\\w)\\1", "", "abccd").unwrap();
        assert_eq!(r[0], Some("cc".into()));
        let r = m("(?<y>\\d{4})-(?<m>\\d\\d)", "", "em 2024-05").unwrap();
        assert_eq!(r[1], Some("2024".into()));
        let r = m("(?<a>.)\\k<a>", "", "xyyz").unwrap();
        assert_eq!(r[0], Some("yy".into()));
        assert_eq!(m0("(a*)*b", "", "aab"), Some("aab".into()));
        assert_eq!(m0("(a*)+$", "", "b"), Some("".into()));
    }

    #[test]
    fn lookaround() {
        assert_eq!(m0("a(?=b)", "", "acab"), Some("a".into()));
        assert_eq!(m0("a(?!b)", "", "abac"), Some("a".into()));
        assert_eq!(m0("(?<=\\$)\\d+", "", "x $42"), Some("42".into()));
        assert_eq!(m0("(?<!\\$)\\b\\d+", "", "$4 5"), Some("5".into()));
        let r = m("(?<=(\\d+)(\\d+))$", "", "1053").unwrap();
        assert_eq!(r[1], Some("1".into()));
        assert_eq!(r[2], Some("053".into()));
    }

    #[test]
    fn unicode() {
        assert_eq!(m0("\\p{L}+", "u", "12 ação!"), Some("ação".into()));
        assert_eq!(m0("[\\p{N}]+", "u", "ab١٢3"), Some("١٢3".into()));
        assert_eq!(m0(".", "u", "😀"), Some("😀".into()));
        assert_eq!(m0("^.$", "", "😀"), None);
        assert_eq!(m0("\\u{1F600}", "u", "x😀"), Some("😀".into()));
        assert_eq!(m0("[\\p{L}--[a-z]]+", "v", "abcÁÉ"), Some("ÁÉ".into()));
        assert_eq!(m0("\\p{Emoji}", "u", "hi 😀"), Some("😀".into()));
    }

    #[test]
    fn anexo_b() {
        assert_eq!(m0("a{", "", "a{"), Some("a{".into()));
        assert_eq!(m0("\\x41", "", "A"), Some("A".into()));
        assert_eq!(m0("]", "", "]"), Some("]".into()));
        assert_eq!(m0("\\1(a)", "", "a"), Some("a".into()));
        assert!(compile(&"(".encode_utf16().collect::<Vec<_>>(), "").is_err());
        assert!(compile(&"a**".encode_utf16().collect::<Vec<_>>(), "").is_err());
    }

    #[test]
    fn orcamento() {
        let p: Vec<u16> = "(a+)+$".encode_utf16().collect();
        let s: Vec<u16> = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa!"
            .encode_utf16()
            .collect();
        let prog = compile(&p, "").unwrap();
        assert!(prog.exec(&s, 0).is_err());
    }
}
