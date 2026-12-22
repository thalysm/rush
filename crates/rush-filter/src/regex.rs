//! Expressões regulares das regras `/.../`: o bastante para as listas
//! (classes, grupos, alternância, quantificadores, `^`, `$`, `\b`,
//! `(?=)`, `(?!)`), sobre bytes, com orçamento de passos: uma regra
//! patológica desiste (não casa) em vez de travar a rede.

const MAX_STEPS: u32 = 20_000;
const MAX_DEPTH: u32 = 400;

/// Conjunto de bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Set([u64; 4]);

impl Set {
    const EMPTY: Set = Set([0; 4]);

    fn add(&mut self, b: u8) {
        self.0[(b >> 6) as usize] |= 1 << (b & 63);
    }

    fn range(&mut self, a: u8, b: u8) {
        for c in a..=b {
            self.add(c);
        }
    }

    fn has(&self, b: u8) -> bool {
        self.0[(b >> 6) as usize] >> (b & 63) & 1 != 0
    }

    fn not(self) -> Set {
        Set(self.0.map(|w| !w))
    }

    fn or(&mut self, o: Set) {
        for i in 0..4 {
            self.0[i] |= o.0[i];
        }
    }

    /// Maiúsculas e minúsculas iguais.
    fn fold(&mut self) {
        for c in b'a'..=b'z' {
            let u = c.to_ascii_uppercase();
            if self.has(c) || self.has(u) {
                self.add(c);
                self.add(u);
            }
        }
    }
}

enum Node {
    Set(Set),
    Start,
    End,
    Word(bool),
    Look(bool, Box<Node>),
    Seq(Vec<Node>),
    Alt(Vec<Node>),
    Repeat(Box<Node>, u32, u32, bool),
}

pub struct Regex {
    root: Node,
}

struct Parser<'a> {
    s: &'a [u8],
    at: usize,
    fold: bool,
    depth: u32,
}

impl Regex {
    pub fn new(src: &str, case_sensitive: bool) -> Option<Regex> {
        let mut p = Parser {
            s: src.as_bytes(),
            at: 0,
            fold: !case_sensitive,
            depth: 0,
        };
        let root = p.alt()?;
        (p.at == p.s.len()).then_some(Regex { root })
    }

    pub fn is_match(&self, text: &[u8]) -> bool {
        let mut m = Matcher {
            text,
            steps: MAX_STEPS,
            depth: 0,
        };
        let anchored = matches!(&self.root, Node::Seq(v) if matches!(v.first(), Some(Node::Start)));
        let last = if anchored { 0 } else { text.len() };
        (0..=last).any(|i| m.run(&self.root, i, &mut |_, _| true))
    }
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.at).copied()
    }

    fn eat(&mut self, b: u8) -> bool {
        let ok = self.peek() == Some(b);
        self.at += usize::from(ok);
        ok
    }

    fn alt(&mut self) -> Option<Node> {
        self.depth += 1;
        if self.depth > 50 {
            return None;
        }
        let mut v = vec![self.seq()?];
        while self.eat(b'|') {
            v.push(self.seq()?);
        }
        self.depth -= 1;
        Some(if v.len() == 1 { v.pop()? } else { Node::Alt(v) })
    }

    fn seq(&mut self) -> Option<Node> {
        let mut v = Vec::new();
        while let Some(b) = self.peek() {
            if b == b'|' || b == b')' {
                break;
            }
            let atom = self.atom()?;
            v.push(self.quantified(atom)?);
        }
        Some(Node::Seq(v))
    }

    fn quantified(&mut self, atom: Node) -> Option<Node> {
        let (lo, hi) = match self.peek() {
            Some(b'*') => (0, u32::MAX),
            Some(b'+') => (1, u32::MAX),
            Some(b'?') => (0, 1),
            Some(b'{') => {
                let Some((lo, hi, len)) = self.braces() else {
                    // `{` solto é literal (como no JS).
                    return Some(atom);
                };
                self.at += len - 1;
                (lo, hi)
            }
            _ => return Some(atom),
        };
        self.at += 1;
        let greedy = !self.eat(b'?');
        if lo > hi || lo > 1000 {
            return None;
        }
        Some(Node::Repeat(Box::new(atom), lo, hi, greedy))
    }

    /// `{m}`, `{m,}` ou `{m,n}` na posição atual.
    fn braces(&self) -> Option<(u32, u32, usize)> {
        let rest = &self.s[self.at..];
        let end = rest.iter().position(|b| *b == b'}')?;
        let body = std::str::from_utf8(&rest[1..end]).ok()?;
        let (lo, hi) = match body.split_once(',') {
            None => {
                let n = body.parse().ok()?;
                (n, n)
            }
            Some((a, "")) => (a.parse().ok()?, u32::MAX),
            Some((a, b)) => (a.parse().ok()?, b.parse().ok()?),
        };
        Some((lo, hi, end + 1))
    }

    fn single(&self, b: u8) -> Node {
        let mut s = Set::EMPTY;
        s.add(b);
        if self.fold {
            s.fold();
        }
        Node::Set(s)
    }

    fn atom(&mut self) -> Option<Node> {
        let b = self.peek()?;
        self.at += 1;
        Some(match b {
            b'^' => Node::Start,
            b'$' => Node::End,
            b'.' => Node::Set(Set::EMPTY.not()),
            b'(' => {
                if self.eat(b'?') {
                    let kind = self.peek()?;
                    self.at += 1;
                    let look = match kind {
                        b':' => None,
                        b'=' => Some(true),
                        b'!' => Some(false),
                        // Olhar para trás e grupos nomeados: fora.
                        _ => return None,
                    };
                    let n = self.alt()?;
                    self.eat(b')').then_some(())?;
                    match look {
                        None => n,
                        Some(want) => Node::Look(want, Box::new(n)),
                    }
                } else {
                    let n = self.alt()?;
                    self.eat(b')').then_some(())?;
                    n
                }
            }
            b'[' => {
                let mut set = Set::EMPTY;
                let neg = self.eat(b'^');
                loop {
                    let c = self.peek()?;
                    self.at += 1;
                    if c == b']' {
                        break;
                    }
                    let lo = if c == b'\\' {
                        match self.escape()? {
                            Esc::Set(s) => {
                                set.or(s);
                                continue;
                            }
                            Esc::Byte(b) => b,
                            Esc::Word(_) => 8,
                        }
                    } else {
                        c
                    };
                    if self.peek() == Some(b'-')
                        && self.s.get(self.at + 1).is_some_and(|c| *c != b']')
                    {
                        self.at += 1;
                        let mut hi = self.peek()?;
                        self.at += 1;
                        if hi == b'\\' {
                            match self.escape()? {
                                Esc::Byte(b) => hi = b,
                                Esc::Set(s) => {
                                    set.or(s);
                                    set.add(lo);
                                    set.add(b'-');
                                    continue;
                                }
                                Esc::Word(_) => return None,
                            }
                        }
                        if lo > hi {
                            return None;
                        }
                        set.range(lo, hi);
                    } else {
                        set.add(lo);
                    }
                }
                if self.fold {
                    set.fold();
                }
                Node::Set(if neg { set.not() } else { set })
            }
            b'\\' => match self.escape()? {
                Esc::Byte(b) => self.single(b),
                Esc::Set(s) => Node::Set(s),
                Esc::Word(w) => Node::Word(w),
            },
            b'*' | b'+' | b'?' => return None,
            b => self.single(b),
        })
    }

    fn escape(&mut self) -> Option<Esc> {
        let b = self.peek()?;
        self.at += 1;
        let mut s = Set::EMPTY;
        Some(match b {
            b'd' | b'D' => {
                s.range(b'0', b'9');
                Esc::Set(if b == b'd' { s } else { s.not() })
            }
            b'w' | b'W' => {
                s.range(b'0', b'9');
                s.range(b'a', b'z');
                s.range(b'A', b'Z');
                s.add(b'_');
                Esc::Set(if b == b'w' { s } else { s.not() })
            }
            b's' | b'S' => {
                for c in [b' ', b'\t', b'\n', b'\r', 11, 12] {
                    s.add(c);
                }
                Esc::Set(if b == b's' { s } else { s.not() })
            }
            b'b' => Esc::Word(true),
            b'B' => Esc::Word(false),
            b'n' => Esc::Byte(b'\n'),
            b'r' => Esc::Byte(b'\r'),
            b't' => Esc::Byte(b'\t'),
            b'x' => {
                let h = std::str::from_utf8(self.s.get(self.at..self.at + 2)?).ok()?;
                self.at += 2;
                Esc::Byte(u8::from_str_radix(h, 16).ok()?)
            }
            // Referências a grupos: fora.
            b'1'..=b'9' => return None,
            b => Esc::Byte(b),
        })
    }
}

enum Esc {
    Byte(u8),
    Set(Set),
    Word(bool),
}

struct Matcher<'a> {
    text: &'a [u8],
    steps: u32,
    depth: u32,
}

type Next<'n> = &'n mut dyn FnMut(&mut Matcher, usize) -> bool;

impl Matcher<'_> {
    fn word_at(&self, i: usize) -> bool {
        let w = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
        let before = i > 0 && self.text.get(i - 1).is_some_and(w);
        before != self.text.get(i).is_some_and(w)
    }

    fn run(&mut self, n: &Node, i: usize, k: Next) -> bool {
        if self.steps == 0 || self.depth >= MAX_DEPTH {
            return false;
        }
        self.steps -= 1;
        self.depth += 1;
        let r = self.step(n, i, k);
        self.depth -= 1;
        r
    }

    fn step(&mut self, n: &Node, i: usize, k: Next) -> bool {
        match n {
            Node::Set(s) => self.text.get(i).is_some_and(|b| s.has(*b)) && k(self, i + 1),
            Node::Start => i == 0 && k(self, i),
            Node::End => i == self.text.len() && k(self, i),
            Node::Word(w) => self.word_at(i) == *w && k(self, i),
            Node::Look(want, n) => self.run(n, i, &mut |_, _| true) == *want && k(self, i),
            Node::Alt(v) => v.iter().any(|n| self.run(n, i, k)),
            Node::Seq(v) => self.seq(v, i, k),
            Node::Repeat(n, lo, hi, greedy) => match &**n {
                // Um byte por vez: laço, sem recursão.
                Node::Set(s) => {
                    let avail = self.text[i.min(self.text.len())..]
                        .iter()
                        .take(*hi as usize)
                        .take_while(|b| s.has(**b))
                        .count();
                    let lo = *lo as usize;
                    if avail < lo {
                        return false;
                    }
                    if *greedy {
                        (lo..=avail).rev().any(|c| self.steps > 0 && k(self, i + c))
                    } else {
                        (lo..=avail).any(|c| self.steps > 0 && k(self, i + c))
                    }
                }
                _ => self.repeat(n, *lo, *hi, *greedy, i, k),
            },
        }
    }

    fn seq(&mut self, v: &[Node], i: usize, k: Next) -> bool {
        match v.split_first() {
            None => k(self, i),
            Some((n, [])) => self.run(n, i, k),
            Some((n, rest)) => self.run(n, i, &mut |m, j| m.seq(rest, j, k)),
        }
    }

    fn repeat(&mut self, n: &Node, lo: u32, hi: u32, greedy: bool, i: usize, k: Next) -> bool {
        if self.steps == 0 {
            return false;
        }
        if lo == 0 && !greedy && k(self, i) {
            return true;
        }
        if hi > 0 {
            let left = if hi == u32::MAX { hi } else { hi - 1 };
            let took = self.run(n, i, &mut |m, j| {
                // Volta vazia não avança: para de repetir.
                (j != i || lo > 0) && m.repeat(n, lo.saturating_sub(1), left, greedy, j, k)
            });
            if took {
                return true;
            }
        }
        lo == 0 && greedy && k(self, i)
    }
}

/// Trechos literais que toda URL que casa `src` tem, em minúsculas: servem
/// para nem rodar a expressão. Conservador: grupos, classes e curingas só
/// separam trechos, e alternância no nível de fora não promete nada.
pub fn required_literals(src: &str) -> Vec<String> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    let mut cut = |cur: &mut String| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    };
    while i < b.len() {
        let mut lit = None;
        match b[i] {
            b'|' => return Vec::new(),
            b'\\' => {
                i += 1;
                match b.get(i) {
                    Some(c) if c.is_ascii_punctuation() => lit = Some(*c),
                    // `\x41`, `\u0041`: os dígitos não são literais.
                    Some(b'x') => i += 2,
                    Some(b'u') => i += 4,
                    _ => {}
                }
            }
            b'[' => {
                i += 1;
                while i < b.len() && b[i] != b']' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'(' => {
                let mut depth = 0;
                while i < b.len() {
                    match b[i] {
                        b'\\' => i += 1,
                        b'[' => {
                            i += 1;
                            while i < b.len() && b[i] != b']' {
                                i += if b[i] == b'\\' { 2 } else { 1 };
                            }
                        }
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
            }
            b'.' | b'^' | b'$' | b')' | b'?' | b'*' | b'+' | b'{' => {
                if b[i] == b'{' {
                    while i < b.len() && b[i] != b'}' {
                        i += 1;
                    }
                }
            }
            c if c.is_ascii() => lit = Some(c),
            _ => {}
        }
        i += 1;
        let Some(c) = lit else {
            cut(&mut cur);
            continue;
        };
        match b.get(i) {
            // Pode aparecer zero vezes.
            Some(b'?' | b'*' | b'{') => cut(&mut cur),
            _ => cur.push(c.to_ascii_lowercase() as char),
        }
    }
    cut(&mut cur);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_literals_are_conservative() {
        let l = |s| required_literals(s);
        assert_eq!(
            l(r"^https?:\/\/[a-z]{8,15}\.xyz\/[%0-9]{170,}$"),
            ["http", "://", ".xyz/"]
        );
        assert_eq!(l(r"(https?:\/\/)104\.154\..{100,}"), ["104.154."]);
        assert_eq!(l(r"\/Ads+\/a(b[)]c)*d\d{2}x?y"), ["/ads", "/a", "d", "y"]);
        assert!(l(r"abc|def").is_empty());
        for bad in ["(", "[", "\\", "a{", "\\x", "(a[b"] {
            l(bad);
        }
    }

    fn m(re: &str, t: &str) -> bool {
        Regex::new(re, false).unwrap().is_match(t.as_bytes())
    }

    #[test]
    fn matches_what_lists_use() {
        assert!(m(
            r"^https?:\/\/[0-9a-z]{8,}\.com\/",
            "https://abcdefgh1.com/x"
        ));
        assert!(!m(r"^https?:\/\/[0-9a-z]{8,}\.com\/", "https://abc.com/x"));
        assert!(m(
            r"\/(ad|banner)s?\d+\.(?:gif|png)$",
            "http://a/BANNERS12.png"
        ));
        assert!(!m(
            r"\/(ad|banner)s?\d+\.(?:gif|png)$",
            "http://a/banner.png"
        ));
        assert!(m(r"(?=.*foo)(?!.*bar)x", "x foo"));
        assert!(!m(r"(?=.*foo)(?!.*bar)x", "x foo bar"));
        assert!(m(r"\bads\b", "/ads/"));
        assert!(!m(r"\bads\b", "/loads/"));
        assert!(m(r"(a+)+$", "aaaa"));
        assert!(m(r"^[^.]+?\.x{2}(ab){2,3}$", "q.xxababab"));
        assert!(m("a{b", "a{b"));
    }

    #[test]
    fn hostile_patterns_give_up() {
        let t = "a".repeat(4000) + "!";
        let r = Regex::new("(a|a)*(a|a)*$x", false).unwrap();
        assert!(!r.is_match(t.as_bytes()));
        for bad in [
            "(",
            "[",
            "a)",
            "*a",
            "(?<=a)b",
            r"(a)\1",
            "a{2,1}",
            &"(".repeat(200),
        ] {
            assert!(Regex::new(bad, false).is_none(), "{bad}");
        }
    }

    #[test]
    fn case_sensitive_when_asked() {
        assert!(!Regex::new("Ad", true).unwrap().is_match(b"/ad"));
        assert!(Regex::new("Ad", true).unwrap().is_match(b"/Ad"));
    }
}
