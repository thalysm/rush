//! Representação e parsing de seletores. O *matching* contra o DOM fica no
//! crate de estilo, que conhece as duas pontas.

use crate::tokenizer::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttrSelector {
    pub name: Box<str>,
    pub op: AttrOp,
    pub value: Box<str>,
    pub case_insensitive: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pseudo {
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    NthChild {
        a: i32,
        b: i32,
    },
    Link,
    Root,
    Empty,
    Not(Vec<Compound>),
    Is(Vec<Compound>),
    /// `:hover`: o elemento ou um descendente está sob o ponteiro. Quem
    /// calcula os estilos informa o estado (ver `rush-style`).
    Hover,
    /// `:is()` / `:matches()` com seletores complexos (`:is(.group:hover *)`,
    /// a forma do `group-hover:` do Tailwind v4).
    Matches(Vec<Selector>),
    /// `:where()` com seletores complexos: como `Matches`, sem especificidade.
    Where(Vec<Selector>),
    /// `:not()` com seletores complexos.
    NotMatches(Vec<Selector>),
    /// Estados dinâmicos ou pseudo-elementos ainda não suportados: nunca casa.
    Never,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compound {
    pub tag: Option<Box<str>>,
    pub id: Option<Box<str>>,
    pub classes: Vec<Box<str>>,
    pub attrs: Vec<AttrSelector>,
    pub pseudos: Vec<Pseudo>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    /// Da esquerda para a direita. `combinators[i]` liga `compounds[i]` a `compounds[i + 1]`.
    pub compounds: Vec<Compound>,
    pub combinators: Vec<Combinator>,
    pub specificity: u32,
}

impl Selector {
    pub fn subject(&self) -> &Compound {
        self.compounds.last().expect("seletor vazio")
    }
}

fn spec_of(c: &Compound) -> (u32, u32, u32) {
    let mut a = c.id.is_some() as u32;
    let mut b = (c.classes.len() + c.attrs.len()) as u32;
    let mut t = c.tag.is_some() as u32;
    for p in &c.pseudos {
        match p {
            Pseudo::Not(list) | Pseudo::Is(list) => {
                let best = list.iter().map(spec_of).max().unwrap_or((0, 0, 0));
                a += best.0;
                b += best.1;
                t += best.2;
            }
            Pseudo::Where(_) => {}
            Pseudo::Matches(list) | Pseudo::NotMatches(list) => {
                let best = list.iter().map(|s| s.specificity).max().unwrap_or(0);
                a += best >> 20;
                b += (best >> 10) & 1023;
                t += best & 1023;
            }
            _ => b += 1,
        }
    }
    (a, b, t)
}

/// Analisa uma lista de seletores separados por vírgula. Seletores inválidos
/// são descartados individualmente (mais tolerante que a especificação).
pub fn parse_selector_list(tokens: &[Token]) -> Vec<Selector> {
    split_commas(tokens).filter_map(parse_selector).collect()
}

fn split_commas(tokens: &[Token]) -> impl Iterator<Item = &[Token]> {
    let mut depth = 0i32;
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, t) in tokens.iter().enumerate() {
        match t {
            Token::Function(_) | Token::LParen | Token::LBracket => depth += 1,
            Token::RParen | Token::RBracket => depth -= 1,
            Token::Comma if depth == 0 => {
                parts.push(&tokens[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&tokens[start..]);
    parts.into_iter()
}

fn trim_ws(mut t: &[Token]) -> &[Token] {
    while t.first() == Some(&Token::Whitespace) {
        t = &t[1..];
    }
    while t.last() == Some(&Token::Whitespace) {
        t = &t[..t.len() - 1];
    }
    t
}

pub fn parse_selector(tokens: &[Token]) -> Option<Selector> {
    let tokens = trim_ws(tokens);
    if tokens.is_empty() {
        return None;
    }
    let mut compounds = Vec::new();
    let mut combinators = Vec::new();
    let mut i = 0;
    let mut pending: Option<Combinator> = None;
    while i < tokens.len() {
        match &tokens[i] {
            Token::Whitespace => {
                if pending.is_none() && !compounds.is_empty() {
                    pending = Some(Combinator::Descendant);
                }
                i += 1;
            }
            Token::Delim(c @ ('>' | '+' | '~')) => {
                if compounds.is_empty() {
                    return None;
                }
                pending = Some(match *c {
                    '>' => Combinator::Child,
                    '+' => Combinator::NextSibling,
                    _ => Combinator::SubsequentSibling,
                });
                i += 1;
            }
            _ => {
                let (comp, used) = parse_compound(&tokens[i..])?;
                if used == 0 {
                    return None;
                }
                if !compounds.is_empty() {
                    combinators.push(pending.take()?);
                }
                pending = None;
                compounds.push(comp);
                i += used;
            }
        }
    }
    if compounds.is_empty() || pending.is_some_and(|p| p != Combinator::Descendant) {
        return None;
    }
    let (a, b, c) = compounds
        .iter()
        .map(spec_of)
        .fold((0, 0, 0), |acc, s| (acc.0 + s.0, acc.1 + s.1, acc.2 + s.2));
    let specificity = (a.min(1023) << 20) | (b.min(1023) << 10) | c.min(1023);
    Some(Selector {
        compounds,
        combinators,
        specificity,
    })
}

/// Analisa um seletor composto; retorna quantos tokens consumiu.
fn parse_compound(t: &[Token]) -> Option<(Compound, usize)> {
    let mut c = Compound::default();
    let mut i = 0;
    match t.first() {
        Some(Token::Ident(n)) => {
            c.tag = Some(n.to_ascii_lowercase().into());
            i = 1;
        }
        Some(Token::Delim('*')) => i = 1,
        _ => {}
    }
    while i < t.len() {
        match &t[i] {
            Token::Hash(h) => {
                c.id = Some(h.clone());
                i += 1;
            }
            Token::Delim('.') => match t.get(i + 1) {
                Some(Token::Ident(n)) => {
                    c.classes.push(n.clone());
                    i += 2;
                }
                _ => return None,
            },
            Token::LBracket => {
                let end = t[i..].iter().position(|x| *x == Token::RBracket)? + i;
                c.attrs.push(parse_attr(&t[i + 1..end])?);
                i = end + 1;
            }
            Token::Colon => {
                let element = t.get(i + 1) == Some(&Token::Colon);
                let j = if element { i + 2 } else { i + 1 };
                match t.get(j) {
                    Some(Token::Ident(n)) => {
                        c.pseudos.push(if element {
                            Pseudo::Never
                        } else {
                            simple_pseudo(n)
                        });
                        i = j + 1;
                    }
                    Some(Token::Function(f)) => {
                        let close = matching_paren(t, j + 1)?;
                        let args = &t[j + 1..close];
                        c.pseudos.push(if element {
                            Pseudo::Never
                        } else {
                            func_pseudo(f, args)?
                        });
                        i = close + 1;
                    }
                    _ => return None,
                }
            }
            _ => break,
        }
    }
    Some((c, i))
}

fn matching_paren(t: &[Token], from: usize) -> Option<usize> {
    let mut depth = 1;
    for (k, tok) in t.iter().enumerate().skip(from) {
        match tok {
            Token::Function(_) | Token::LParen => depth += 1,
            Token::RParen => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

fn simple_pseudo(name: &str) -> Pseudo {
    match name.to_ascii_lowercase().as_str() {
        "first-child" => Pseudo::FirstChild,
        "last-child" => Pseudo::LastChild,
        "only-child" => Pseudo::OnlyChild,
        "first-of-type" => Pseudo::FirstOfType,
        "last-of-type" => Pseudo::LastOfType,
        "link" | "any-link" => Pseudo::Link,
        "root" => Pseudo::Root,
        "empty" => Pseudo::Empty,
        "hover" => Pseudo::Hover,
        // Formas antigas de pseudo-elemento com um só `:`.
        _ => Pseudo::Never,
    }
}

fn func_pseudo(name: &str, args: &[Token]) -> Option<Pseudo> {
    let compounds = |args: &[Token]| -> Option<Vec<Compound>> {
        let mut out = Vec::new();
        for part in split_commas(args) {
            let part = trim_ws(part);
            let (c, used) = parse_compound(part)?;
            if used != part.len() || used == 0 {
                return None;
            }
            out.push(c);
        }
        Some(out)
    };
    // Seletores complexos (com combinadores) só quando a forma simples falha.
    let complex = |args: &[Token]| -> Option<Vec<Selector>> {
        let parts: Vec<&[Token]> = split_commas(args).collect();
        let list: Vec<Selector> = parts.iter().filter_map(|p| parse_selector(p)).collect();
        (!list.is_empty() && list.len() == parts.len()).then_some(list)
    };
    Some(match name {
        "not" => match compounds(args) {
            Some(c) => Pseudo::Not(c),
            None => Pseudo::NotMatches(complex(args)?),
        },
        "where" => match compounds(args) {
            Some(c) => Pseudo::Is(c),
            None => Pseudo::Where(complex(args)?),
        },
        "is" | "matches" => match compounds(args) {
            Some(c) => Pseudo::Is(c),
            None => Pseudo::Matches(complex(args)?),
        },
        "nth-child" => {
            let (a, b) = parse_nth(trim_ws(args))?;
            Pseudo::NthChild { a, b }
        }
        _ => Pseudo::Never,
    })
}

/// `odd`, `even`, `3`, `2n+1`, `-n+3`, `n`.
fn parse_nth(t: &[Token]) -> Option<(i32, i32)> {
    let text: String = t
        .iter()
        .map(|tok| match tok {
            Token::Ident(s) => s.to_string(),
            Token::Number(n) => format!("{:+}", *n as i32),
            Token::Dimension(n, u) => format!("{:+}{}", *n as i32, u),
            Token::Delim(c) => c.to_string(),
            _ => String::new(),
        })
        .collect::<String>()
        .to_ascii_lowercase();
    let s = text.trim_start_matches('+');
    match s {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Some(np) = s.find('n') {
        let a = match &s[..np] {
            "" => 1,
            "-" => -1,
            x => x.trim_start_matches('+').parse().ok()?,
        };
        let rest = s[np + 1..].replace("+", "");
        let b = if rest.is_empty() {
            0
        } else {
            rest.parse().ok()?
        };
        Some((a, b))
    } else {
        Some((0, s.parse().ok()?))
    }
}

fn parse_attr(t: &[Token]) -> Option<AttrSelector> {
    let t = trim_ws(t);
    let name = match t.first()? {
        Token::Ident(n) => n.to_ascii_lowercase(),
        _ => return None,
    };
    let rest = trim_ws(&t[1..]);
    if rest.is_empty() {
        return Some(AttrSelector {
            name: name.into(),
            op: AttrOp::Exists,
            value: "".into(),
            case_insensitive: false,
        });
    }
    let (op, rest) = match rest {
        [Token::Delim('='), r @ ..] => (AttrOp::Equals, r),
        [Token::Delim('~'), Token::Delim('='), r @ ..] => (AttrOp::Includes, r),
        [Token::Delim('|'), Token::Delim('='), r @ ..] => (AttrOp::DashMatch, r),
        [Token::Delim('^'), Token::Delim('='), r @ ..] => (AttrOp::Prefix, r),
        [Token::Delim('$'), Token::Delim('='), r @ ..] => (AttrOp::Suffix, r),
        [Token::Delim('*'), Token::Delim('='), r @ ..] => (AttrOp::Substring, r),
        _ => return None,
    };
    let rest = trim_ws(rest);
    let value: Box<str> = match rest.first()? {
        Token::Ident(v) | Token::Str(v) => v.clone(),
        Token::Number(n) => n.to_string().into(),
        _ => return None,
    };
    let case_insensitive =
        matches!(trim_ws(&rest[1..]).first(), Some(Token::Ident(f)) if f.eq_ignore_ascii_case("i"));
    Some(AttrSelector {
        name: name.into(),
        op,
        value,
        case_insensitive,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokenizer::tokenize;

    fn sel(s: &str) -> Selector {
        parse_selector(&tokenize(s)).unwrap()
    }

    #[test]
    fn compound_and_combinators() {
        let s = sel("ul > li.item + li ~ a#x[href^=\"http\"]:first-child");
        assert_eq!(s.compounds.len(), 4);
        assert_eq!(
            s.combinators,
            [
                Combinator::Child,
                Combinator::NextSibling,
                Combinator::SubsequentSibling
            ]
        );
        let last = s.subject();
        assert_eq!(last.id.as_deref(), Some("x"));
        assert_eq!(last.attrs[0].op, AttrOp::Prefix);
        assert_eq!(last.pseudos, [Pseudo::FirstChild]);
    }

    #[test]
    fn specificity() {
        assert_eq!(sel("p").specificity, 1);
        assert_eq!(sel(".a.b").specificity, 2 << 10);
        assert_eq!(sel("#i p.a").specificity, (1 << 20) | (1 << 10) | 1);
        assert_eq!(sel("a:not(.x)").specificity, (1 << 10) | 1);
    }

    #[test]
    fn descendant_and_list() {
        let list = parse_selector_list(&tokenize("div p, .a  .b , h1::before"));
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].combinators, [Combinator::Descendant]);
        assert_eq!(list[2].subject().pseudos, [Pseudo::Never]);
    }

    #[test]
    fn hover_and_complex_is() {
        let s = sel("a:hover");
        assert_eq!(s.subject().pseudos, [Pseudo::Hover]);
        // `group-hover:` do Tailwind v4.
        let s = sel(".group-hover\\:x:is(:where(.group):hover *)");
        let Pseudo::Matches(list) = &s.subject().pseudos[0] else {
            panic!("{s:?}");
        };
        assert_eq!(list[0].compounds.len(), 2);
        assert_eq!(list[0].compounds[0].pseudos[1], Pseudo::Hover);
        assert_eq!(
            s.specificity,
            3 << 10,
            "classe + o mais específico da lista"
        );
        let s = sel("p:not(.a .b)");
        assert!(matches!(s.subject().pseudos[0], Pseudo::NotMatches(_)));
        assert_eq!(s.specificity, (2 << 10) | 1);
    }

    #[test]
    fn nth() {
        assert_eq!(parse_nth(&tokenize("2n+1")), Some((2, 1)));
        assert_eq!(parse_nth(&tokenize("odd")), Some((2, 1)));
        assert_eq!(parse_nth(&tokenize("3")), Some((0, 3)));
        assert_eq!(parse_nth(&tokenize("-n+3")), Some((-1, 3)));
    }
}
