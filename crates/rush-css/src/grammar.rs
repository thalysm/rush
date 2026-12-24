//! Gramática das propriedades: a tabela de `props.rs`, escrita na notação
//! das especificações ("value definition syntax"), diz quais valores cada
//! propriedade aceita. A análise das folhas, `@supports`, `CSS.supports()` e
//! `el.style` consultam a mesma tabela, então nunca discordam.

use std::cell::Cell;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::OnceLock;

use crate::math::{is_math, math_kind, unit_kind, Kind};
use crate::props::{ALIASES, PROPS, QUIRKY, TERMS};
use crate::{color, Value};

/// O que a tabela diz de uma declaração.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Validity {
    Valid,
    /// Só vale numa página em modo de compatibilidade (`width: 100`).
    Quirk,
    Invalid,
}

/// Uma linha da tabela, lida da notação na primeira vez que é usada.
pub(crate) struct Entry {
    name: &'static str,
    syntax: &'static str,
    node: OnceLock<Node>,
}

pub(crate) const fn entry(name: &'static str, syntax: &'static str) -> Entry {
    Entry {
        name,
        syntax,
        node: OnceLock::new(),
    }
}

impl Entry {
    fn node(&self) -> &Node {
        self.node.get_or_init(|| compile(self.syntax))
    }
}

/// Faixa aceita por um tipo numérico.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Range {
    Any,
    NonNegative,
    /// A partir de 1.
    Positive,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Type {
    Number,
    Integer,
    Percent,
    Length,
    LengthPercent,
    Angle,
    Time,
    Resolution,
    /// `0` sem unidade.
    Zero,
    Fr,
    Color,
    Url,
    Str,
    /// Nome escolhido pelo autor (`custom-ident`).
    Name,
    /// `--nome`.
    Dashed,
    /// Um valor qualquer.
    Any,
}

pub(crate) enum Node {
    Word(&'static str),
    Type(Type, Range),
    Ref(&'static Entry),
    Func(&'static str, Box<Node>),
    Slash,
    Comma,
    Delim(char),
    Seq(Vec<Node>),
    /// `a && b`: todos, em qualquer ordem.
    All(Vec<Node>),
    /// `a || b`: um ou mais, em qualquer ordem.
    Some(Vec<Node>),
    /// `a | b`.
    One(Vec<Node>),
    Rep(Box<Node>, u32, u32),
    /// `a#`: separados por vírgula até o fim do valor.
    List(Box<Node>, u32, u32),
}

// ------------------------------------------------------------- consulta

/// FNV-1a: os nomes são curtos e a busca acontece a cada declaração.
#[derive(Default)]
struct Fnv(u64);

impl Hasher for Fnv {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0 ^ 0xcbf2_9ce4_8422_2325;
        for b in bytes {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 = h;
    }
}

struct Row {
    entry: &'static Entry,
    quirky: bool,
}

type Table = HashMap<&'static str, Row, BuildHasherDefault<Fnv>>;

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| {
        PROPS
            .iter()
            .map(|e| {
                let quirky = QUIRKY.contains(&e.name);
                (e.name, Row { entry: e, quirky })
            })
            .collect()
    })
}

/// Nome de hoje de uma propriedade antiga que virou outra
/// (`-webkit-transform` → `transform`).
pub fn canonical_name(name: &str) -> &str {
    static T: OnceLock<HashMap<&'static str, &'static str, BuildHasherDefault<Fnv>>> =
        OnceLock::new();
    if !name.starts_with('-') && !name.starts_with("grid-") && name != "word-wrap" {
        return name;
    }
    let t = T.get_or_init(|| ALIASES.iter().copied().collect());
    t.get(name).copied().unwrap_or(name)
}

/// O Rush conhece a propriedade `name` (já em minúsculas)?
pub fn known_property(name: &str) -> bool {
    name.starts_with("--") || table().contains_key(canonical_name(name))
}

/// Todas as propriedades, os nomes antigos inclusive, em ordem alfabética.
pub fn property_names() -> &'static [&'static str] {
    static T: OnceLock<Vec<&'static str>> = OnceLock::new();
    T.get_or_init(|| {
        let now = PROPS.iter().map(|e| e.name);
        let mut l: Vec<_> = now.chain(ALIASES.iter().map(|a| a.0)).collect();
        // As internas da folha do navegador não são da página.
        l.retain(|n| !n.starts_with("-rush-"));
        l.sort_unstable();
        l
    })
}

/// `name: vals` vale? Com `var()` ou `env()` a resposta só sai na cascata:
/// aqui, vale.
pub fn validity(name: &str, vals: &[Value]) -> Validity {
    if name.starts_with("--") {
        return Validity::Valid;
    }
    let Some(row) = table().get(canonical_name(name)) else {
        return Validity::Invalid;
    };
    if let [Value::Ident(k)] = vals {
        if is_wide(k) {
            return Validity::Valid;
        }
    } else if has_var(vals) {
        return Validity::Valid;
    }
    let node = row.entry.node();
    if node.accepts(vals, false) {
        Validity::Valid
    } else if row.quirky && node.accepts(vals, true) {
        Validity::Quirk
    } else {
        Validity::Invalid
    }
}

/// Palavras que toda propriedade aceita sozinhas.
pub fn is_wide(k: &str) -> bool {
    let wide = ["inherit", "initial", "unset", "revert", "revert-layer"];
    wide.iter().any(|w| k.eq_ignore_ascii_case(w))
}

fn has_var(vals: &[Value]) -> bool {
    vals.iter().any(|v| match v {
        Value::Func(n, a) => matches!(&**n, "var" | "env") || has_var(a),
        _ => false,
    })
}

// ------------------------------------------------------------ casamento

/// O que falta casar depois de um pedaço: recebe a posição em que ele parou.
type Rest<'r> = &'r mut dyn FnMut(usize) -> bool;

struct Run {
    quirks: bool,
    /// Passos que ainda se pode dar. Um valor absurdo (centenas de itens
    /// ambíguos) não trava a análise: ao acabar, passa como válido.
    fuel: Cell<u32>,
    /// Chamadas empilhadas: cada item casado empilha algumas.
    depth: Cell<u32>,
}

/// Fundura em que se desiste de conferir (uns 150 itens numa lista sem
/// vírgulas): também passa como válido, sem estourar a pilha.
const MAX_DEPTH: u32 = 900;

impl Node {
    pub(crate) fn accepts(&self, vals: &[Value], quirks: bool) -> bool {
        let run = Run {
            quirks,
            fuel: Cell::new(20_000),
            depth: Cell::new(0),
        };
        self.go(&run, vals, 0, &mut |i| i == vals.len()) || run.fuel.get() == 0
    }

    fn go(&self, run: &Run, v: &[Value], i: usize, rest: Rest) -> bool {
        let fuel = run.fuel.get();
        if fuel == 0 {
            return true;
        }
        let depth = run.depth.get();
        run.fuel.set(if depth < MAX_DEPTH { fuel - 1 } else { 0 });
        run.depth.set(depth + 1);
        let hit = self.step(run, v, i, rest);
        run.depth.set(depth);
        hit
    }

    fn step(&self, run: &Run, v: &[Value], i: usize, rest: Rest) -> bool {
        let one = |hit: bool, rest: Rest| hit && rest(i + 1);
        match self {
            Node::Word(w) => {
                let hit = matches!(v.get(i), Some(Value::Ident(k)) if k.eq_ignore_ascii_case(w));
                one(hit, rest)
            }
            Node::Type(t, r) => one(v.get(i).is_some_and(|x| t.fits(x, *r, run.quirks)), rest),
            Node::Ref(e) => e.node().go(run, v, i, rest),
            Node::Func(name, args) => {
                let hit = matches!(v.get(i), Some(Value::Func(n, a)) if **n == **name
                    && args.go(run, a, 0, &mut |j| j == a.len()));
                one(hit, rest)
            }
            Node::Slash => one(v.get(i) == Some(&Value::Slash), rest),
            Node::Comma => one(v.get(i) == Some(&Value::Comma), rest),
            Node::Delim(c) => one(v.get(i) == Some(&Value::Delim(*c)), rest),
            Node::Seq(l) => seq(l, run, v, i, rest),
            Node::All(l) => any_order(l, 0, true, run, v, i, rest),
            Node::Some(l) => any_order(l, 0, false, run, v, i, rest),
            Node::One(l) => l.iter().any(|n| n.go(run, v, i, rest)),
            Node::Rep(n, min, max) => repeat(n, *min, *max, run, v, i, rest),
            Node::List(n, min, max) => {
                let mut count = 0;
                let all = v[i.min(v.len())..]
                    .split(|x| *x == Value::Comma)
                    .all(|part| {
                        count += 1;
                        n.go(run, part, 0, &mut |j| j == part.len())
                    });
                all && count >= *min && count <= *max && rest(v.len())
            }
        }
    }
}

fn seq(l: &[Node], run: &Run, v: &[Value], i: usize, rest: Rest) -> bool {
    match l {
        [] => rest(i),
        [n] => n.go(run, v, i, rest),
        [n, more @ ..] => n.go(run, v, i, &mut |j| seq(more, run, v, j, rest)),
    }
}

fn any_order(
    l: &[Node],
    used: u32,
    all: bool,
    run: &Run,
    v: &[Value],
    i: usize,
    rest: Rest,
) -> bool {
    for (k, n) in l.iter().enumerate() {
        let bit = 1 << k;
        // Um item vazio (`[ x ]?`) não conta como avanço.
        let mut next = |j: usize| (all || j > i) && any_order(l, used | bit, all, run, v, j, rest);
        if used & bit == 0 && n.go(run, v, i, &mut next) {
            return true;
        }
    }
    let done = if all {
        used == (1 << l.len()) - 1
    } else {
        used != 0
    };
    done && rest(i)
}

fn repeat(n: &Node, min: u32, max: u32, run: &Run, v: &[Value], i: usize, rest: Rest) -> bool {
    if max > 0 {
        let less = max.saturating_sub(u32::from(max != u32::MAX));
        let mut next = |j: usize| j > i && repeat(n, min.saturating_sub(1), less, run, v, j, rest);
        if n.go(run, v, i, &mut next) {
            return true;
        }
    }
    min == 0 && rest(i)
}

impl Type {
    fn fits(self, v: &Value, r: Range, quirks: bool) -> bool {
        let ok = |n: f32| match r {
            Range::Any => true,
            Range::NonNegative => n >= 0.0,
            Range::Positive => n >= 1.0,
        };
        let unit =
            |v: &Value, k: Kind| matches!(v, Value::Dim(n, u) if ok(*n) && unit_kind(u) == Some(k));
        let calc = |k: Kind, percent: Option<Kind>| {
            matches!(v, Value::Func(f, _) if is_math(f)) && math_kind(v, percent) == Some(k)
        };
        // `0` é um comprimento; outro número, só no modo de compatibilidade.
        let bare = |v: &Value| matches!(v, Value::Number(n) if *n == 0.0 || quirks && ok(*n));
        match self {
            Type::Number => matches!(v, Value::Number(n) if ok(*n)) || calc(Kind::Number, None),
            Type::Integer => {
                matches!(v, Value::Number(n) if ok(*n) && n.fract() == 0.0)
                    || calc(Kind::Number, None)
            }
            Type::Percent => matches!(v, Value::Percent(n) if ok(*n)) || calc(Kind::Percent, None),
            Type::Length => bare(v) || unit(v, Kind::Length) || calc(Kind::Length, None),
            Type::LengthPercent => {
                bare(v)
                    || unit(v, Kind::Length)
                    || matches!(v, Value::Percent(n) if ok(*n))
                    || calc(Kind::Length, Some(Kind::Length))
                    || calc(Kind::Percent, None)
            }
            Type::Angle => unit(v, Kind::Angle) || calc(Kind::Angle, None),
            Type::Time => unit(v, Kind::Time) || calc(Kind::Time, None),
            Type::Resolution => unit(v, Kind::Resolution) || calc(Kind::Resolution, None),
            Type::Zero => *v == Value::Number(0.0),
            Type::Fr => matches!(v, Value::Dim(n, u) if *n >= 0.0 && &**u == "fr"),
            Type::Color => color::is_color(v),
            Type::Url => {
                matches!(v, Value::Url(_)) || matches!(v, Value::Func(f, _) if &**f == "url")
            }
            Type::Str => matches!(v, Value::Str(_)),
            Type::Name => {
                matches!(v, Value::Ident(k) if !is_wide(k) && !k.eq_ignore_ascii_case("default"))
            }
            Type::Dashed => matches!(v, Value::Ident(k) if k.starts_with("--")),
            Type::Any => true,
        }
    }
}

// ----------------------------------------------------- leitura da notação

fn compile(src: &'static str) -> Node {
    let mut p = Reader { src, at: 0 };
    let n = p.one_of();
    p.space();
    assert!(p.at == src.len(), "notação mal escrita: {src} em {}", p.at);
    n
}

struct Reader {
    src: &'static str,
    at: usize,
}

impl Reader {
    fn space(&mut self) {
        while self.rest().starts_with([' ', '\n']) {
            self.at += 1;
        }
    }

    fn rest(&self) -> &'static str {
        &self.src[self.at..]
    }

    fn eat(&mut self, t: &str) -> bool {
        let hit = self.rest().starts_with(t);
        if hit {
            self.at += t.len();
        }
        hit
    }

    /// Itens de `next` separados por `op`.
    fn level(
        &mut self,
        op: &str,
        next: fn(&mut Self) -> Node,
        join: fn(Vec<Node>) -> Node,
    ) -> Node {
        let mut l = vec![next(self)];
        loop {
            self.space();
            // `|` não pode comer a metade de `||`.
            if op == "|" && self.rest().starts_with("||") || !self.eat(op) {
                break;
            }
            l.push(next(self));
        }
        if l.len() == 1 {
            l.remove(0)
        } else {
            join(l)
        }
    }

    fn one_of(&mut self) -> Node {
        self.level("|", Self::some_of, Node::One)
    }

    fn some_of(&mut self) -> Node {
        self.level("||", Self::all_of, Node::Some)
    }

    fn all_of(&mut self) -> Node {
        self.level("&&", Self::sequence, Node::All)
    }

    fn sequence(&mut self) -> Node {
        let mut l = Vec::new();
        loop {
            self.space();
            let r = self.rest();
            if r.is_empty() || r.starts_with(['|', '&', ']', ')']) {
                break;
            }
            l.push(self.item());
        }
        if l.len() == 1 {
            l.remove(0)
        } else {
            Node::Seq(l)
        }
    }

    fn item(&mut self) -> Node {
        let mut n = self.atom();
        loop {
            n = if self.eat("?") {
                Node::Rep(Box::new(n), 0, 1)
            } else if self.eat("*") {
                Node::Rep(Box::new(n), 0, u32::MAX)
            } else if self.eat("+") {
                Node::Rep(Box::new(n), 1, u32::MAX)
            } else if self.eat("#") {
                let (a, b) = self.count().unwrap_or((1, u32::MAX));
                Node::List(Box::new(n), a, b)
            } else if let Some((a, b)) = self.count() {
                Node::Rep(Box::new(n), a, b)
            } else {
                return n;
            };
        }
    }

    /// `{2}`, `{1,4}` ou `{2,}`.
    fn count(&mut self) -> Option<(u32, u32)> {
        let body = self.rest().strip_prefix('{')?;
        let body = &body[..body.find('}')?];
        self.at += body.len() + 2;
        let (a, b) = body.split_once(',').unwrap_or((body, body));
        Some((a.parse().ok()?, b.parse().unwrap_or(u32::MAX)))
    }

    fn atom(&mut self) -> Node {
        let r = self.rest();
        if self.eat("[") {
            let n = self.one_of();
            self.space();
            assert!(self.eat("]"), "falta ] em {}", self.src);
            return n;
        }
        if self.eat("/") {
            return Node::Slash;
        }
        if self.eat(",") {
            return Node::Comma;
        }
        if let Some(r) = r.strip_prefix('<') {
            let end = r.find('>').expect("falta >");
            self.at += end + 2;
            return term(&r[..end]);
        }
        if let Some(r) = r.strip_prefix('\'') {
            // `'x'`: um sinal (`[`, `+`) que a notação usa para outra coisa.
            let c = r.chars().next().expect("falta o sinal");
            self.at += 2 + c.len_utf8();
            return Node::Delim(c);
        }
        let end = r
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(r.len());
        assert!(end > 0, "notação mal escrita: {r}");
        self.at += end;
        if self.eat("(") {
            let n = self.one_of();
            self.space();
            assert!(self.eat(")"), "falta ) em {}", self.src);
            return Node::Func(&r[..end], Box::new(n));
        }
        Node::Word(&r[..end])
    }
}

/// `<tipo>`, `<tipo 0+>` (não negativo), `<tipo 1+>`, ou um termo da tabela.
pub(crate) fn term(t: &'static str) -> Node {
    let (name, range) = match t.split_once(' ') {
        Some((n, "0+")) => (n, Range::NonNegative),
        Some((n, "1+")) => (n, Range::Positive),
        Some(_) => panic!("faixa desconhecida: {t}"),
        None => (t, Range::Any),
    };
    let ty = match name {
        "number" => Type::Number,
        "integer" => Type::Integer,
        "percentage" => Type::Percent,
        "length" => Type::Length,
        "length-percentage" => Type::LengthPercent,
        "angle" => Type::Angle,
        "time" => Type::Time,
        "resolution" => Type::Resolution,
        "zero" => Type::Zero,
        "fr" => Type::Fr,
        "color" => Type::Color,
        "url" => Type::Url,
        "string" => Type::Str,
        "name" => Type::Name,
        "dashed" => Type::Dashed,
        "any" => Type::Any,
        _ => {
            let e = TERMS.iter().chain(&PROPS).find(|e| e.name == name);
            return Node::Ref(e.unwrap_or_else(|| panic!("termo desconhecido: {t}")));
        }
    };
    Node::Type(ty, range)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_value;

    fn ok(name: &str, value: &str) -> bool {
        validity(name, &parse_value(value)) == Validity::Valid
    }

    /// A notação só é lida quando a propriedade aparece: aqui, toda ela.
    #[test]
    fn the_whole_table_compiles() {
        for e in PROPS.iter().chain(&TERMS) {
            e.node();
        }
        let mut names: Vec<_> = PROPS.iter().map(|e| e.name).collect();
        names.sort_unstable();
        for w in names.windows(2) {
            assert_ne!(w[0], w[1], "repetida");
        }
        for (old, now) in ALIASES {
            assert!(names.binary_search(now).is_ok(), "{old} -> {now}");
            assert_eq!(canonical_name(old), *now);
        }
        for q in QUIRKY {
            assert!(names.binary_search(q).is_ok(), "{q}");
        }
    }

    #[test]
    fn values() {
        for (name, good, bad) in [
            ("width", "calc(100% - 2em)", "calc(1px + 2)"),
            ("width", "fit-content(20em)", "-1px"),
            ("margin", "0 auto", "1px 2px 3px 4px 5px"),
            ("opacity", "50%", "1px"),
            ("z-index", "calc(10 * -1)", "1.5"),
            ("display", "inline-flex", "hidden"),
            ("border", "1px solid red", "1px solid 2px"),
            ("border-radius", "1px 2px / 3px", "none"),
            ("transform", "translate(1px, 2%) rotate(3deg)", "rotate(3)"),
            (
                "transition",
                "opacity .2s ease-in, color 1s",
                "opacity 0 0 linear",
            ),
            ("animation", "x 1s infinite both", "x 1s 2s 3s"),
            ("font", "italic bold 12px/1.5 Arial, sans-serif", "12px"),
            ("font-family", "\"A B\", C D, serif", "1a"),
            (
                "background",
                "url(a.png) center / cover no-repeat, #fff",
                "red, blue",
            ),
            ("background", "red url(a) center", "url(a) red url(b)"),
            (
                "background-image",
                "linear-gradient(to right, red 0 10%, blue)",
                "red",
            ),
            (
                "grid-template-columns",
                "[a] 1fr repeat(auto-fill, minmax(10px, 1fr))",
                "1fr, 1fr",
            ),
            (
                "box-shadow",
                "0 0 1px 2px rgb(0 0 0 / 5%), inset 0 0 red",
                "0",
            ),
            ("flex", "1 1 0%", "1 1 1 1"),
            ("content", "\"x\" attr(title) counter(a)", "x"),
            (
                "filter",
                "blur(2px) drop-shadow(0 0 1px red)",
                "alpha(opacity=50)",
            ),
            ("aspect-ratio", "auto 16 / 9", "16 9"),
            ("color", "var(--x)", "bluee"),
        ] {
            assert!(ok(name, good), "{name}: {good}");
            assert!(!ok(name, bad), "{name}: {bad}");
            assert!(ok(name, "inherit") && ok(name, "revert-layer"));
        }
    }

    #[test]
    fn an_absurd_value_does_not_hang() {
        let many = "1px ".repeat(3000);
        validity("grid-template-columns", &parse_value(&many));
        validity("background", &parse_value(&many));
        validity("font", &parse_value(&"normal ".repeat(500)));
    }
}
