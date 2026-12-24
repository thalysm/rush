//! Parser de padrões de expressão regular (ES2024, com o Anexo B fora do
//! modo `u`/`v`).

use std::collections::HashMap;
use std::rc::Rc;

use crate::unicode::{self, CpSet};

/// Nó do padrão.
#[derive(Debug, Clone)]
pub(crate) enum Node {
    Empty,
    Char(u32),
    Any,
    Class(ClassNode),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    /// Grupo (com índice de captura, se capturante).
    Group(Box<Node>, Option<u32>),
    Repeat {
        node: Box<Node>,
        min: u32,
        max: u32,
        greedy: bool,
    },
    Bol,
    Eol,
    WordB(bool),
    Look {
        node: Box<Node>,
        behind: bool,
        negate: bool,
    },
    BackRef(u32),
    NamedRef(String),
    /// Alternativa entre strings, as mais longas primeiro (modo `v`).
    Strings(Rc<Strings>),
}

/// Strings de uma classe do modo `v` (`\q{abc}`, `\p{RGI_Emoji}`), em ordem
/// decrescente de tamanho dentro de cada primeiro caractere.
#[derive(Debug, Default)]
pub(crate) struct Strings {
    pub(crate) by_first: HashMap<u32, Vec<Vec<u32>>>,
}

/// Conteúdo de uma classe do modo `v`: caracteres e strings (de tamanho
/// diferente de 1).
struct VSet {
    node: ClassNode,
    strings: Vec<Vec<u32>>,
}

impl VSet {
    fn chars(node: ClassNode) -> Self {
        VSet {
            node,
            strings: Vec::new(),
        }
    }

    /// Junta strings quaisquer: as de um caractere viram caracteres.
    fn from_strings(list: impl IntoIterator<Item = Vec<u32>>) -> Self {
        let mut ranges = Vec::new();
        let mut strings = Vec::new();
        for s in list {
            if let [c] = s[..] {
                ranges.push((c, c));
            } else {
                strings.push(s);
            }
        }
        VSet {
            node: ClassNode::Ranges(ranges),
            strings,
        }
    }
}

/// Classe de caracteres (o modo `v` permite operações de conjunto).
#[derive(Debug, Clone)]
pub(crate) enum ClassNode {
    Ranges(Vec<(u32, u32)>),
    /// Conjunto pronto e compartilhado (propriedades Unicode).
    Set(CpSet),
    Union(Vec<ClassNode>),
    Not(Box<ClassNode>),
    Inter(Vec<ClassNode>),
    Diff(Box<ClassNode>, Box<ClassNode>),
}

pub(crate) const INF: u32 = u32::MAX;

pub(crate) fn digit_class() -> ClassNode {
    ClassNode::Ranges(vec![(0x30, 0x39)])
}

pub(crate) fn word_class() -> ClassNode {
    ClassNode::Ranges(vec![(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)])
}

pub(crate) fn space_class() -> ClassNode {
    ClassNode::Ranges(vec![
        (0x09, 0x0D),
        (0x20, 0x20),
        (0xA0, 0xA0),
        (0x1680, 0x1680),
        (0x2000, 0x200A),
        (0x2028, 0x2029),
        (0x202F, 0x202F),
        (0x205F, 0x205F),
        (0x3000, 0x3000),
        (0xFEFF, 0xFEFF),
    ])
}

pub(crate) struct Parsed {
    pub(crate) node: Node,
    pub(crate) n_groups: u32,
    pub(crate) names: Vec<(String, u32)>,
}

struct Parser<'a> {
    s: &'a [u32],
    i: usize,
    unicode: bool,
    vmode: bool,
    named: bool,
    n_groups: u32,
    names: Vec<(String, u32)>,
    /// Total de grupos de captura (para decidir `\N` no Anexo B).
    total_groups: u32,
    /// Grupos e classes abertos ([`MAX_NESTING`]).
    depth: u32,
}

/// Grupos um dentro do outro, no máximo.
const MAX_NESTING: u32 = 1000;

type PResult<T> = Result<T, String>;

pub(crate) fn parse(pattern: &[u16], unicode: bool, vmode: bool) -> PResult<Parsed> {
    let s: Vec<u32> = if unicode || vmode {
        char::decode_utf16(pattern.iter().copied())
            .map(|r| match r {
                Ok(c) => c as u32,
                Err(e) => e.unpaired_surrogate() as u32,
            })
            .collect()
    } else {
        pattern.iter().map(|&u| u as u32).collect()
    };
    let (total, has_names) = prescan(&s);
    let mut p = Parser {
        s: &s,
        i: 0,
        unicode: unicode || vmode,
        vmode,
        named: unicode || vmode || has_names,
        n_groups: 0,
        names: Vec::new(),
        total_groups: total,
        depth: 0,
    };
    let node = p.disjunction()?;
    if p.i < p.s.len() {
        return Err(if p.s[p.i] == ')' as u32 {
            "Unmatched ')'".into()
        } else {
            "Unexpected character".into()
        });
    }
    // Referências nomeadas precisam existir.
    check_named_refs(&node, &p.names)?;
    // Nomes repetidos só em alternativas diferentes (ES2025).
    if p.names.len() > 1 {
        names_in(&node, &p.names)?;
    }
    Ok(Parsed {
        node,
        n_groups: p.n_groups + 1,
        names: p.names,
    })
}

/// Nomes de grupos que podem participar juntos de um casamento; erro se
/// um nome se repete fora de alternativas distintas.
fn names_in(n: &Node, names: &[(String, u32)]) -> PResult<Vec<u32>> {
    let name_of = |idx: u32| {
        names
            .iter()
            .find(|(_, i)| *i == idx)
            .map(|(n, _)| n.as_str())
    };
    let merge = |acc: &mut Vec<u32>, more: Vec<u32>| -> PResult<()> {
        for m in more {
            let nm = name_of(m);
            if acc.iter().any(|&x| name_of(x) == nm) {
                return Err("Duplicate capture group name".into());
            }
            acc.push(m);
        }
        Ok(())
    };
    let mut acc = Vec::new();
    match n {
        Node::Alt(v) => {
            for x in v {
                for m in names_in(x, names)? {
                    if !acc.iter().any(|&y| name_of(y) == name_of(m)) {
                        acc.push(m);
                    }
                }
            }
        }
        Node::Seq(v) => {
            for x in v {
                merge(&mut acc, names_in(x, names)?)?;
            }
        }
        Node::Group(x, idx) => {
            if let Some(i) = idx {
                if name_of(*i).is_some() {
                    acc.push(*i);
                }
            }
            merge(&mut acc, names_in(x, names)?)?;
        }
        Node::Repeat { node: x, .. } | Node::Look { node: x, .. } => {
            merge(&mut acc, names_in(x, names)?)?;
        }
        _ => {}
    }
    Ok(acc)
}

fn check_named_refs(n: &Node, names: &[(String, u32)]) -> PResult<()> {
    match n {
        Node::NamedRef(name) => {
            if !names.iter().any(|(x, _)| x == name) {
                return Err("Invalid named capture referenced".into());
            }
        }
        Node::Seq(v) | Node::Alt(v) => {
            for x in v {
                check_named_refs(x, names)?;
            }
        }
        Node::Group(x, _) | Node::Repeat { node: x, .. } | Node::Look { node: x, .. } => {
            check_named_refs(x, names)?
        }
        _ => {}
    }
    Ok(())
}

/// Conta os grupos de captura e se há grupos nomeados.
fn prescan(s: &[u32]) -> (u32, bool) {
    let mut n = 0;
    let mut named = false;
    let mut i = 0;
    let mut in_class = false;
    while i < s.len() {
        let c = s[i];
        if c == '\\' as u32 {
            i += 2;
            continue;
        }
        if in_class {
            if c == ']' as u32 {
                in_class = false;
            }
        } else if c == '[' as u32 {
            in_class = true;
        } else if c == '(' as u32 {
            if s.get(i + 1) == Some(&('?' as u32)) {
                if s.get(i + 2) == Some(&('<' as u32))
                    && !matches!(s.get(i + 3).map(|&x| x as u8), Some(b'=') | Some(b'!'))
                {
                    n += 1;
                    named = true;
                }
            } else {
                n += 1;
            }
        }
        i += 1;
    }
    (n, named)
}

fn is_syntax_char(c: u32) -> bool {
    matches!(
        char::from_u32(c),
        Some(
            '^' | '$'
                | '\\'
                | '.'
                | '*'
                | '+'
                | '?'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '|'
                | '/'
        )
    )
}

impl Parser<'_> {
    fn peek(&self) -> Option<u32> {
        self.s.get(self.i).copied()
    }

    fn peek_is(&self, c: char) -> bool {
        self.peek() == Some(c as u32)
    }

    fn peek_at(&self, k: usize) -> Option<u32> {
        self.s.get(self.i + k).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek_is(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    /// Entra num grupo ou classe. O casador e as conferências descem a mesma
    /// árvore, uma chamada por nível: aninhar sem fim é erro de sintaxe.
    fn enter(&mut self) -> PResult<()> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err("Regular expression too large".into());
        }
        Ok(())
    }

    fn disjunction(&mut self) -> PResult<Node> {
        self.enter()?;
        let r = self.disjunction_in();
        self.depth -= 1;
        r
    }

    fn disjunction_in(&mut self) -> PResult<Node> {
        let mut alts = vec![self.alternative()?];
        while self.eat('|') {
            alts.push(self.alternative()?);
        }
        Ok(if alts.len() == 1 {
            alts.pop().unwrap_or(Node::Empty)
        } else {
            Node::Alt(alts)
        })
    }

    fn alternative(&mut self) -> PResult<Node> {
        let mut items: Vec<Node> = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' as u32 || c == ')' as u32 {
                break;
            }
            let t = self.term()?;
            // Junta caracteres literais vizinhos? Mantém simples.
            items.push(t);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap_or(Node::Empty),
            _ => Node::Seq(items),
        })
    }

    fn term(&mut self) -> PResult<Node> {
        let start = self.i;
        let c = self.peek().unwrap_or(0);
        // Asserções.
        if c == '^' as u32 {
            self.i += 1;
            return Ok(Node::Bol);
        }
        if c == '$' as u32 {
            self.i += 1;
            return Ok(Node::Eol);
        }
        if c == '\\' as u32 {
            match self.peek_at(1).and_then(char::from_u32) {
                Some('b') => {
                    self.i += 2;
                    return Ok(Node::WordB(true));
                }
                Some('B') => {
                    self.i += 2;
                    return Ok(Node::WordB(false));
                }
                _ => {}
            }
        }
        if c == '(' as u32 && self.peek_at(1) == Some('?' as u32) {
            let k = self.peek_at(2).and_then(char::from_u32);
            let k2 = self.peek_at(3).and_then(char::from_u32);
            let look = match (k, k2) {
                (Some('='), _) => Some((false, false, 3)),
                (Some('!'), _) => Some((false, true, 3)),
                (Some('<'), Some('=')) => Some((true, false, 4)),
                (Some('<'), Some('!')) => Some((true, true, 4)),
                _ => None,
            };
            if let Some((behind, negate, len)) = look {
                self.i += len;
                let d = self.disjunction()?;
                if !self.eat(')') {
                    return Err("Unterminated group".into());
                }
                let node = Node::Look {
                    node: Box::new(d),
                    behind,
                    negate,
                };
                // Anexo B: lookahead pode ter quantificador fora do modo u.
                if !behind && !self.unicode {
                    return self.quantifier(node, start);
                }
                return Ok(node);
            }
        }
        let atom = self.atom()?;
        self.quantifier(atom, start)
    }

    fn quantifier(&mut self, atom: Node, _start: usize) -> PResult<Node> {
        let c = match self.peek().and_then(char::from_u32) {
            Some(c) => c,
            None => return Ok(atom),
        };
        let (min, max) = match c {
            '*' => {
                self.i += 1;
                (0, INF)
            }
            '+' => {
                self.i += 1;
                (1, INF)
            }
            '?' => {
                self.i += 1;
                (0, 1)
            }
            '{' => match self.braces()? {
                Some(r) => r,
                None => return Ok(atom),
            },
            _ => return Ok(atom),
        };
        if max < min {
            return Err("numbers out of order in {} quantifier".into());
        }
        let greedy = !self.eat('?');
        if matches!(
            atom,
            Node::Bol | Node::Eol | Node::WordB(_) | Node::Look { behind: true, .. }
        ) {
            return Err("Nothing to repeat".into());
        }
        Ok(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
            greedy,
        })
    }

    /// `{n}`, `{n,}`, `{n,m}`; `None` se não for quantificador (Anexo B).
    fn braces(&mut self) -> PResult<Option<(u32, u32)>> {
        let save = self.i;
        self.i += 1;
        let a = self.number();
        let r = match a {
            Some(a) => {
                if self.eat('}') {
                    Some((a, a))
                } else if self.eat(',') {
                    if self.eat('}') {
                        Some((a, INF))
                    } else {
                        match self.number() {
                            Some(b) if self.eat('}') => Some((a, b)),
                            _ => None,
                        }
                    }
                } else {
                    None
                }
            }
            None => None,
        };
        if r.is_none() {
            self.i = save;
            if self.unicode {
                return Err("Incomplete quantifier".into());
            }
        }
        Ok(r)
    }

    fn number(&mut self) -> Option<u32> {
        let mut n: u64 = 0;
        let mut any = false;
        while let Some(d) = self.peek().and_then(|c| char::from_u32(c)?.to_digit(10)) {
            n = (n * 10 + d as u64).min(u32::MAX as u64 - 1);
            self.i += 1;
            any = true;
        }
        any.then_some(n as u32)
    }

    fn atom(&mut self) -> PResult<Node> {
        let c = match self.peek() {
            Some(c) => c,
            None => return Ok(Node::Empty),
        };
        match char::from_u32(c) {
            Some('.') => {
                self.i += 1;
                Ok(Node::Any)
            }
            Some('(') => self.group(),
            Some('[') => {
                self.i += 1;
                if self.vmode {
                    return self.class_v_node();
                }
                Ok(Node::Class(self.class()?))
            }
            Some('\\') => {
                self.i += 1;
                self.atom_escape()
            }
            Some('*' | '+' | '?') => Err("Nothing to repeat".into()),
            Some('{') => {
                if self.unicode {
                    return Err("Lone quantifier brackets".into());
                }
                // Anexo B: `{` literal, a menos que seja quantificador.
                let save = self.i;
                if let Ok(Some(_)) = self.braces() {
                    self.i = save;
                    return Err("Nothing to repeat".into());
                }
                self.i = save + 1;
                Ok(Node::Char(c))
            }
            Some('}' | ']') if self.unicode => Err("Lone quantifier brackets".into()),
            _ => {
                self.i += 1;
                Ok(Node::Char(c))
            }
        }
    }

    fn group(&mut self) -> PResult<Node> {
        self.i += 1;
        if self.eat('?') {
            if self.eat(':') {
                let d = self.disjunction()?;
                if !self.eat(')') {
                    return Err("Unterminated group".into());
                }
                return Ok(Node::Group(Box::new(d), None));
            }
            if self.eat('<') {
                let name = self.group_name()?;
                self.n_groups += 1;
                let idx = self.n_groups;
                if self.names.iter().any(|(n, _)| *n == name) {
                    // Nomes repetidos só em alternativas diferentes (ES2025):
                    // aceitamos e a referência usa o que participou.
                }
                self.names.push((name, idx));
                let d = self.disjunction()?;
                if !self.eat(')') {
                    return Err("Unterminated group".into());
                }
                return Ok(Node::Group(Box::new(d), Some(idx)));
            }
            // Modificadores `(?i:...)` (ES2025): aceita e ignora as flags.
            let save = self.i;
            while let Some(c) = self.peek().and_then(char::from_u32) {
                if matches!(c, 'i' | 'm' | 's' | '-') {
                    self.i += 1;
                } else {
                    break;
                }
            }
            if self.i > save && self.eat(':') {
                let d = self.disjunction()?;
                if !self.eat(')') {
                    return Err("Unterminated group".into());
                }
                return Ok(Node::Group(Box::new(d), None));
            }
            return Err("Invalid group".into());
        }
        self.n_groups += 1;
        let idx = self.n_groups;
        let d = self.disjunction()?;
        if !self.eat(')') {
            return Err("Unterminated group".into());
        }
        Ok(Node::Group(Box::new(d), Some(idx)))
    }

    fn group_name(&mut self) -> PResult<String> {
        let mut name = String::new();
        loop {
            let c = match self.peek() {
                Some(c) => c,
                None => return Err("Invalid capture group name".into()),
            };
            self.i += 1;
            if c == '>' as u32 {
                break;
            }
            let c = if c == '\\' as u32 {
                if !self.eat('u') {
                    return Err("Invalid capture group name".into());
                }
                self.unicode_escape_any()?
            } else {
                c
            };
            let ch = char::from_u32(c).ok_or("Invalid capture group name")?;
            let ok = if name.is_empty() {
                ch == '$' || ch == '_' || unicode::is_id_start(c)
            } else {
                ch == '$'
                    || ch == '_'
                    || ch == '\u{200C}'
                    || ch == '\u{200D}'
                    || unicode::is_id_continue(c)
            };
            if !ok {
                return Err("Invalid capture group name".into());
            }
            name.push(ch);
        }
        if name.is_empty() {
            return Err("Invalid capture group name".into());
        }
        Ok(name)
    }

    /// `\u` já consumido: `XXXX`, par de surrogates ou `{...}`.
    fn unicode_escape_any(&mut self) -> PResult<u32> {
        if self.eat('{') {
            let mut v: u32 = 0;
            let mut any = false;
            while let Some(d) = self.peek().and_then(|c| char::from_u32(c)?.to_digit(16)) {
                v = v.saturating_mul(16).saturating_add(d);
                self.i += 1;
                any = true;
            }
            if !any || !self.eat('}') || v > 0x10FFFF {
                return Err("Invalid Unicode escape".into());
            }
            return Ok(v);
        }
        let v = self.hex_n(4).ok_or("Invalid Unicode escape")?;
        if (0xD800..0xDC00).contains(&v)
            && self.peek_is('\\')
            && self.peek_at(1) == Some('u' as u32)
        {
            let save = self.i;
            self.i += 2;
            if let Some(lo) = self.hex_n(4) {
                if (0xDC00..0xE000).contains(&lo) {
                    return Ok(0x10000 + ((v - 0xD800) << 10) + (lo - 0xDC00));
                }
            }
            self.i = save;
        }
        Ok(v)
    }

    fn hex_n(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for k in 0..n {
            let d = self
                .peek_at(k)
                .and_then(|c| char::from_u32(c)?.to_digit(16))?;
            v = v * 16 + d;
        }
        self.i += n;
        Some(v)
    }

    fn atom_escape(&mut self) -> PResult<Node> {
        let c = match self.peek() {
            Some(c) => c,
            None => return Err("\\ at end of pattern".into()),
        };
        let ch = char::from_u32(c).unwrap_or('\0');
        // Referências.
        if ('1'..='9').contains(&ch) {
            let save = self.i;
            let n = self.number().unwrap_or(0);
            if self.unicode || n <= self.total_groups {
                if n > self.total_groups {
                    return Err("Invalid escape".into());
                }
                return Ok(Node::BackRef(n));
            }
            // Anexo B: escape octal ou caractere literal.
            self.i = save;
            if ch >= '8' {
                self.i += 1;
                return Ok(Node::Char(c));
            }
            return Ok(Node::Char(self.legacy_octal()));
        }
        if ch == 'k' && self.named {
            self.i += 1;
            if !self.eat('<') {
                return Err("Invalid named reference".into());
            }
            let name = self.group_name()?;
            return Ok(Node::NamedRef(name));
        }
        if let Some(v) = self.string_property()? {
            return Ok(vset_node(v));
        }
        if let Some(cls) = self.class_escape()? {
            return Ok(Node::Class(cls));
        }
        Ok(Node::Char(self.char_escape(false)?))
    }

    fn legacy_octal(&mut self) -> u32 {
        let mut v = 0;
        let mut k = 0;
        while let Some(d) = self.peek().and_then(|c| char::from_u32(c)?.to_digit(8)) {
            if k == 3 || v * 8 + d > 0o377 {
                break;
            }
            v = v * 8 + d;
            self.i += 1;
            k += 1;
        }
        v
    }

    /// `{nome}` depois de `\p`.
    fn property_name(&mut self) -> PResult<String> {
        if !self.eat('{') {
            return Err("Invalid property name".into());
        }
        let mut name = String::new();
        while let Some(c) = self.peek().and_then(char::from_u32) {
            self.i += 1;
            if c == '}' {
                return Ok(name);
            }
            name.push(c);
        }
        Err("Invalid property name".into())
    }

    /// `\p{...}` com uma propriedade de strings (só no modo `v`; o `\` já
    /// consumido). Não consome nada se não for o caso.
    fn string_property(&mut self) -> PResult<Option<VSet>> {
        if !self.vmode || !(self.peek_is('p') || self.peek_is('P')) {
            return Ok(None);
        }
        let save = self.i;
        let negated = self.peek_is('P');
        self.i += 1;
        let name = self.property_name()?;
        match unicode::string_prop(&name) {
            Some(_) if negated => Err("Invalid property name".into()),
            Some(list) => Ok(Some(VSet::from_strings(
                list.into_iter()
                    .map(|s| s.chars().map(|c| c as u32).collect()),
            ))),
            None => {
                self.i = save;
                Ok(None)
            }
        }
    }

    /// `\d \D \s \S \w \W \p{..} \P{..}` (o `\` já consumido).
    fn class_escape(&mut self) -> PResult<Option<ClassNode>> {
        let ch = self.peek().and_then(char::from_u32).unwrap_or('\0');
        let r = match ch {
            'd' => digit_class(),
            'D' => ClassNode::Not(Box::new(digit_class())),
            's' => space_class(),
            'S' => ClassNode::Not(Box::new(space_class())),
            'w' => word_class(),
            'W' => ClassNode::Not(Box::new(word_class())),
            'p' | 'P' if self.unicode => {
                self.i += 1;
                let name = self.property_name()?;
                let cls = property_class(&name).ok_or("Invalid property name")?;
                if ch == 'p' {
                    return Ok(Some(cls));
                }
                let not = ClassNode::Not(Box::new(cls));
                // Com `iu`, o complemento vem antes das equivalências de
                // caixa (`/\P{Lu}/iu` casa "A"); no modo `v`, depois.
                return Ok(Some(if self.vmode {
                    not
                } else {
                    ClassNode::Union(vec![not])
                }));
            }
            _ => return Ok(None),
        };
        self.i += 1;
        Ok(Some(r))
    }

    /// Escape de caractere (o `\` já consumido).
    fn char_escape(&mut self, in_class: bool) -> PResult<u32> {
        let c = self.peek().ok_or("\\ at end of pattern")?;
        self.i += 1;
        let ch = char::from_u32(c).unwrap_or('\0');
        Ok(match ch {
            't' => 9,
            'n' => 10,
            'v' => 11,
            'f' => 12,
            'r' => 13,
            'b' if in_class => 8,
            '-' if in_class && self.unicode => '-' as u32,
            'c' => {
                match self.peek().and_then(char::from_u32) {
                    Some(l) if l.is_ascii_alphabetic() => {
                        self.i += 1;
                        (l as u32) % 32
                    }
                    Some(l) if in_class && !self.unicode && (l.is_ascii_digit() || l == '_') => {
                        self.i += 1;
                        (l as u32) % 32
                    }
                    _ => {
                        if self.unicode {
                            return Err("Invalid unicode escape".into());
                        }
                        // Anexo B: `\c` literal.
                        self.i -= 1;
                        '\\' as u32
                    }
                }
            }
            '0' if !self.peek().is_some_and(|d| (0x30..=0x39).contains(&d)) => 0,
            '0'..='7' if !self.unicode => {
                self.i -= 1;
                self.legacy_octal()
            }
            'x' => match self.hex_n(2) {
                Some(v) => v,
                None => {
                    if self.unicode {
                        return Err("Invalid escape".into());
                    }
                    'x' as u32
                }
            },
            'u' => {
                if self.unicode {
                    self.unicode_escape_any()?
                } else {
                    match self.hex_n(4) {
                        Some(v) => v,
                        None => 'u' as u32,
                    }
                }
            }
            _ => {
                if self.unicode {
                    if is_syntax_char(c) || c == '-' as u32 && in_class {
                        c
                    } else {
                        return Err("Invalid escape".into());
                    }
                } else if ch == 'k' && self.named {
                    return Err("Invalid named reference".into());
                } else {
                    c
                }
            }
        })
    }

    /// Corpo de `[...]` (o `[` já consumido).
    fn class(&mut self) -> PResult<ClassNode> {
        let negated = self.eat('^');
        let body = self.class_ranges()?;
        Ok(if negated {
            ClassNode::Not(Box::new(body))
        } else {
            body
        })
    }

    fn class_ranges(&mut self) -> PResult<ClassNode> {
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut items: Vec<ClassNode> = Vec::new();
        loop {
            let c = match self.peek() {
                Some(c) => c,
                None => return Err("Unterminated character class".into()),
            };
            if c == ']' as u32 {
                self.i += 1;
                break;
            }
            let a = self.class_atom()?;
            if self.peek_is('-') && self.peek_at(1).is_some() && self.peek_at(1) != Some(']' as u32)
            {
                self.i += 1;
                let b = self.class_atom()?;
                match (&a, &b) {
                    (ClassAtom::Char(x), ClassAtom::Char(y)) => {
                        if x > y {
                            return Err("Range out of order in character class".into());
                        }
                        ranges.push((*x, *y));
                    }
                    _ => {
                        if self.unicode {
                            return Err("Invalid character class".into());
                        }
                        // Anexo B: `\d-x` vale como os dois mais `-`.
                        for at in [a, b] {
                            match at {
                                ClassAtom::Char(x) => ranges.push((x, x)),
                                ClassAtom::Class(c) => items.push(c),
                            }
                        }
                        ranges.push(('-' as u32, '-' as u32));
                    }
                }
                continue;
            }
            match a {
                ClassAtom::Char(x) => ranges.push((x, x)),
                ClassAtom::Class(c) => items.push(c),
            }
        }
        if items.is_empty() {
            return Ok(ClassNode::Ranges(ranges));
        }
        if !ranges.is_empty() {
            items.push(ClassNode::Ranges(ranges));
        }
        Ok(ClassNode::Union(items))
    }

    fn class_atom(&mut self) -> PResult<ClassAtom> {
        let c = self.peek().ok_or("Unterminated character class")?;
        self.i += 1;
        if c != '\\' as u32 {
            return Ok(ClassAtom::Char(c));
        }
        if let Some(cls) = self.class_escape()? {
            return Ok(ClassAtom::Class(cls));
        }
        Ok(ClassAtom::Char(self.char_escape(true)?))
    }

    /// `[...]` do modo `v` (o `[` já consumido) como nó do padrão.
    fn class_v_node(&mut self) -> PResult<Node> {
        Ok(vset_node(self.class_v_nested()?))
    }

    /// Conteúdo de `[...]` no modo `v`, com o `^` opcional.
    fn class_v_nested(&mut self) -> PResult<VSet> {
        let negated = self.eat('^');
        self.enter()?;
        let v = self.class_v()?;
        self.depth -= 1;
        if !negated {
            return Ok(v);
        }
        if !v.strings.is_empty() {
            return Err("Negated character class may contain strings".into());
        }
        Ok(VSet::chars(ClassNode::Not(Box::new(v.node))))
    }

    /// Classe no modo `v`: união, `&&`, `--`, classes aninhadas e `\q{}`.
    fn class_v(&mut self) -> PResult<VSet> {
        const BAD_OP: &str = "Invalid set operation in character class";
        let Some((mut acc, mut is_range)) = self.class_v_operand()? else {
            self.i += 1; // `]`
            return Ok(VSet::chars(ClassNode::Ranges(Vec::new())));
        };
        let is_op = |p: &Self, c: char| p.peek_is(c) && p.peek_at(1) == Some(c as u32);
        for op in ['&', '-'] {
            if !is_op(self, op) {
                continue;
            }
            while is_op(self, op) {
                self.i += 2;
                if op == '&' && self.peek_is('&') {
                    return Err("Invalid character in character class".into());
                }
                let (b, b_range) = self.class_v_operand()?.ok_or(BAD_OP)?;
                if is_range || b_range {
                    return Err(BAD_OP.into());
                }
                acc = if op == '&' {
                    VSet {
                        node: ClassNode::Inter(vec![acc.node, b.node]),
                        strings: acc
                            .strings
                            .into_iter()
                            .filter(|s| b.strings.contains(s))
                            .collect(),
                    }
                } else {
                    VSet {
                        node: ClassNode::Diff(Box::new(acc.node), Box::new(b.node)),
                        strings: acc
                            .strings
                            .into_iter()
                            .filter(|s| !b.strings.contains(s))
                            .collect(),
                    }
                };
            }
            if !self.eat(']') {
                return Err(BAD_OP.into());
            }
            return Ok(acc);
        }
        let mut nodes = vec![acc.node];
        let mut strings = acc.strings;
        while let Some((x, r)) = self.class_v_operand()? {
            nodes.push(x.node);
            strings.extend(x.strings);
            is_range = r;
            if is_op(self, '&') || is_op(self, '-') {
                return Err(BAD_OP.into());
            }
        }
        let _ = is_range;
        self.i += 1; // `]`
        Ok(VSet {
            node: ClassNode::Union(nodes),
            strings,
        })
    }

    /// Um operando do modo `v`: caractere/intervalo (o segundo valor diz se
    /// é intervalo), escape de classe, classe aninhada ou `\q{...}`. `None`
    /// em `]` (sem consumir).
    fn class_v_operand(&mut self) -> PResult<Option<(VSet, bool)>> {
        let c = self.peek().ok_or("Unterminated character class")?;
        if c == ']' as u32 {
            return Ok(None);
        }
        if c == '[' as u32 {
            self.i += 1;
            return Ok(Some((self.class_v_nested()?, false)));
        }
        if c == '\\' as u32 {
            if self.peek_at(1) == Some('q' as u32) {
                self.i += 2;
                return Ok(Some((self.class_v_strings()?, false)));
            }
            self.i += 1;
            if let Some(v) = self.string_property()? {
                return Ok(Some((v, false)));
            }
            if let Some(cls) = self.class_escape()? {
                return Ok(Some((VSet::chars(cls), false)));
            }
            self.i -= 1;
        }
        let x = self.class_v_char()?;
        if self.peek_is('-') && self.peek_at(1) != Some('-' as u32) {
            self.i += 1;
            let y = self.class_v_char()?;
            if x > y {
                return Err("Range out of order in character class".into());
            }
            return Ok(Some((VSet::chars(ClassNode::Ranges(vec![(x, y)])), true)));
        }
        Ok(Some((VSet::chars(ClassNode::Ranges(vec![(x, x)])), false)))
    }

    /// ClassSetCharacter: um caractere, com as pontuações reservadas do modo
    /// `v` só por escape.
    fn class_v_char(&mut self) -> PResult<u32> {
        const BAD: &str = "Invalid character in character class";
        let c = self.peek().ok_or("Unterminated character class")?;
        let ch = char::from_u32(c).unwrap_or('\0');
        self.i += 1;
        if ch == '\\' {
            if let Some(e) = self.peek().and_then(char::from_u32) {
                if "&-!#%,:;<=>@`~".contains(e) {
                    self.i += 1;
                    return Ok(e as u32);
                }
            }
            return self.char_escape(true);
        }
        if "()[]{}/-|".contains(ch) {
            return Err(BAD.into());
        }
        if self.peek() == Some(c) && "&!#$%*+,.:;<=>?@^`~".contains(ch) {
            return Err("Invalid set operation in character class".into());
        }
        Ok(c)
    }

    /// `\q{a|bc|}` (o `\q` já consumido).
    fn class_v_strings(&mut self) -> PResult<VSet> {
        if !self.eat('{') {
            return Err("Invalid escape".into());
        }
        let mut list = vec![Vec::new()];
        loop {
            let c = self.peek().ok_or("Unterminated character class")?;
            if c == '}' as u32 {
                self.i += 1;
                return Ok(VSet::from_strings(list));
            }
            if c == '|' as u32 {
                self.i += 1;
                list.push(Vec::new());
                continue;
            }
            let x = self.class_v_char()?;
            if let Some(l) = list.last_mut() {
                l.push(x);
            }
        }
    }
}

/// Nó de uma classe do modo `v`: as strings (mais longas primeiro), depois os
/// caracteres, depois a string vazia.
fn vset_node(v: VSet) -> Node {
    if v.strings.is_empty() {
        return Node::Class(v.node);
    }
    let mut alts = Vec::new();
    let has_empty = v.strings.iter().any(Vec::is_empty);
    let mut t = Strings::default();
    for s in v.strings {
        if let Some(&f) = s.first() {
            t.by_first.entry(f).or_default().push(s);
        }
    }
    for l in t.by_first.values_mut() {
        l.sort_by_key(|s| std::cmp::Reverse(s.len()));
        l.dedup();
    }
    if !t.by_first.is_empty() {
        alts.push(Node::Strings(Rc::new(t)));
    }
    alts.push(Node::Class(v.node));
    if has_empty {
        alts.push(Node::Empty);
    }
    Node::Group(Box::new(Node::Alt(alts)), None)
}

enum ClassAtom {
    Char(u32),
    Class(ClassNode),
}

/// `\p{...}`: categoria geral, script ou propriedade binária.
fn property_class(name: &str) -> Option<ClassNode> {
    let gc = |v: &str| unicode::category_mask(v).map(unicode::category_set);
    let set = match name.split_once('=') {
        Some(("General_Category" | "gc", v)) => gc(v),
        Some(("Script" | "sc", v)) => unicode::script(v),
        Some(("Script_Extensions" | "scx", v)) => unicode::script_extensions(v),
        Some(_) => None,
        None => gc(name).or_else(|| unicode::binary(name)),
    };
    set.map(ClassNode::Set)
}
