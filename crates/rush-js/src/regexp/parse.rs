//! Parser de padrões de expressão regular (ES2024, com o Anexo B fora do
//! modo `u`/`v`).

use crate::unicode::{self, BinProp};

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
}

/// Classe de caracteres (o modo `v` permite operações de conjunto).
#[derive(Debug, Clone)]
pub(crate) enum ClassNode {
    Ranges(Vec<(u32, u32)>),
    Gc(u32),
    Script(u8),
    Bin(BinProp),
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
}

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

    fn disjunction(&mut self) -> PResult<Node> {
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
                ch == '$' || ch == '_' || unicode::has_binary(c, BinProp::IdStart)
            } else {
                ch == '$'
                    || ch == '_'
                    || ch == '\u{200C}'
                    || ch == '\u{200D}'
                    || unicode::has_binary(c, BinProp::IdContinue)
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
                if !self.eat('{') {
                    return Err("Invalid property name".into());
                }
                let mut name = String::new();
                while let Some(c) = self.peek().and_then(char::from_u32) {
                    if c == '}' {
                        break;
                    }
                    name.push(c);
                    self.i += 1;
                }
                if !self.eat('}') {
                    return Err("Invalid property name".into());
                }
                let cls = property_class(&name).ok_or("Invalid property name")?;
                return Ok(Some(if ch == 'P' {
                    ClassNode::Not(Box::new(cls))
                } else {
                    cls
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
        let body = if self.vmode {
            self.class_v()?
        } else {
            self.class_ranges()?
        };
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

    /// Classe no modo `v`: união, `&&`, `--`, classes aninhadas e `\q{}`.
    fn class_v(&mut self) -> PResult<ClassNode> {
        let first = self.class_v_operand()?;
        let mut acc = match first {
            Some(x) => x,
            None => {
                if self.eat(']') {
                    return Ok(ClassNode::Ranges(Vec::new()));
                }
                return Err("Invalid set operation in character class".into());
            }
        };
        // Operador?
        if self.peek_is('&') && self.peek_at(1) == Some('&' as u32) {
            let mut parts = vec![acc];
            while self.peek_is('&') && self.peek_at(1) == Some('&' as u32) {
                self.i += 2;
                parts.push(
                    self.class_v_operand()?
                        .ok_or("Invalid set operation in character class")?,
                );
            }
            if !self.eat(']') {
                return Err("Invalid set operation in character class".into());
            }
            return Ok(ClassNode::Inter(parts));
        }
        if self.peek_is('-') && self.peek_at(1) == Some('-' as u32) {
            while self.peek_is('-') && self.peek_at(1) == Some('-' as u32) {
                self.i += 2;
                let b = self
                    .class_v_operand()?
                    .ok_or("Invalid set operation in character class")?;
                acc = ClassNode::Diff(Box::new(acc), Box::new(b));
            }
            if !self.eat(']') {
                return Err("Invalid set operation in character class".into());
            }
            return Ok(acc);
        }
        let mut items = vec![acc];
        loop {
            if self.eat(']') {
                break;
            }
            match self.class_v_operand()? {
                Some(x) => items.push(x),
                None => return Err("Unterminated character class".into()),
            }
        }
        Ok(if items.len() == 1 {
            items.pop().unwrap_or(ClassNode::Ranges(Vec::new()))
        } else {
            ClassNode::Union(items)
        })
    }

    /// Um operando do modo `v`: caractere/intervalo, escape de classe,
    /// classe aninhada ou `\q{...}`. `None` em `]`.
    fn class_v_operand(&mut self) -> PResult<Option<ClassNode>> {
        let c = match self.peek() {
            Some(c) => c,
            None => return Err("Unterminated character class".into()),
        };
        if c == ']' as u32 {
            return Ok(None);
        }
        if c == '[' as u32 {
            self.i += 1;
            return Ok(Some(self.class()?));
        }
        if c == '\\' as u32 && self.peek_at(1) == Some('q' as u32) {
            self.i += 2;
            if !self.eat('{') {
                return Err("Invalid escape".into());
            }
            // Só alternativas de um caractere (strings longas: TODO raro).
            let mut ranges = Vec::new();
            loop {
                let c = self.peek().ok_or("Unterminated character class")?;
                if c == '}' as u32 {
                    self.i += 1;
                    break;
                }
                if c == '|' as u32 {
                    self.i += 1;
                    continue;
                }
                self.i += 1;
                let x = if c == '\\' as u32 {
                    self.char_escape(true)?
                } else {
                    c
                };
                ranges.push((x, x));
            }
            return Ok(Some(ClassNode::Ranges(ranges)));
        }
        let a = self.class_atom()?;
        match a {
            ClassAtom::Class(c) => Ok(Some(c)),
            ClassAtom::Char(x) => {
                if self.peek_is('-')
                    && self.peek_at(1) != Some('-' as u32)
                    && self.peek_at(1) != Some(']' as u32)
                {
                    self.i += 1;
                    match self.class_atom()? {
                        ClassAtom::Char(y) if x <= y => Ok(Some(ClassNode::Ranges(vec![(x, y)]))),
                        _ => Err("Range out of order in character class".into()),
                    }
                } else {
                    Ok(Some(ClassNode::Ranges(vec![(x, x)])))
                }
            }
        }
    }
}

enum ClassAtom {
    Char(u32),
    Class(ClassNode),
}

/// `\p{...}`: categoria geral, script ou propriedade binária.
fn property_class(name: &str) -> Option<ClassNode> {
    if let Some((k, v)) = name.split_once('=') {
        return match k {
            "General_Category" | "gc" => unicode::category_mask(v).map(ClassNode::Gc),
            "Script" | "sc" | "Script_Extensions" | "scx" => {
                unicode::script_index(v).map(ClassNode::Script)
            }
            _ => None,
        };
    }
    if let Some(m) = unicode::category_mask(name) {
        return Some(ClassNode::Gc(m));
    }
    if let Some(b) = unicode::binary_prop(name) {
        return Some(ClassNode::Bin(b));
    }
    match name {
        "Regional_Indicator" | "RI" => Some(ClassNode::Ranges(vec![(0x1F1E6, 0x1F1FF)])),
        "Emoji_Modifier" | "EMod" => Some(ClassNode::Ranges(vec![(0x1F3FB, 0x1F3FF)])),
        "Emoji_Component" | "EComp" => Some(ClassNode::Ranges(vec![
            (0x0023, 0x0023),
            (0x002A, 0x002A),
            (0x0030, 0x0039),
            (0x200D, 0x200D),
            (0x20E3, 0x20E3),
            (0xFE0F, 0xFE0F),
            (0x1F1E6, 0x1F1FF),
            (0x1F3FB, 0x1F3FF),
            (0xE0020, 0xE007F),
        ])),
        "Emoji"
        | "Emoji_Presentation"
        | "EPres"
        | "Emoji_Modifier_Base"
        | "EBase"
        | "Extended_Pictographic"
        | "ExtPict" => Some(ClassNode::Ranges(vec![
            (0x00A9, 0x00A9),
            (0x00AE, 0x00AE),
            (0x203C, 0x203C),
            (0x2049, 0x2049),
            (0x2122, 0x2122),
            (0x2139, 0x2139),
            (0x2194, 0x2199),
            (0x21A9, 0x21AA),
            (0x231A, 0x231B),
            (0x2328, 0x2328),
            (0x23CF, 0x23CF),
            (0x23E9, 0x23F3),
            (0x23F8, 0x23FA),
            (0x24C2, 0x24C2),
            (0x25AA, 0x25AB),
            (0x25B6, 0x25B6),
            (0x25C0, 0x25C0),
            (0x25FB, 0x25FE),
            (0x2600, 0x27BF),
            (0x2934, 0x2935),
            (0x2B05, 0x2B07),
            (0x2B1B, 0x2B1C),
            (0x2B50, 0x2B55),
            (0x3030, 0x3030),
            (0x303D, 0x303D),
            (0x3297, 0x3297),
            (0x3299, 0x3299),
            (0x1F000, 0x1FAFF),
        ])),
        _ => None,
    }
}
