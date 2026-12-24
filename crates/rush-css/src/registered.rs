//! `@property` e `CSS.registerProperty()`: a sintaxe que o autor dá a uma
//! propriedade personalizada (Properties and Values 1).

use std::sync::Arc;

use crate::grammar::{term, Node};
use crate::math::{self, unit_kind, Kind};
use crate::{is_wide, PropertyRule, Token, Value};

/// A sintaxe de uma propriedade registrada: alternativas separadas por `|`.
#[derive(Clone, Debug, PartialEq)]
pub struct Syntax(Arc<[Part]>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Repeat {
    One,
    /// `+`: separados por espaço.
    Spaces,
    /// `#`: separados por vírgula.
    Commas,
}

#[derive(Clone, Debug, PartialEq)]
struct Part {
    what: What,
    repeat: Repeat,
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    /// `<length>`: um termo da tabela.
    Type(&'static str),
    Word(Box<str>),
}

/// Os tipos que a especificação deixa usar, com o termo da tabela de cada um.
const TYPES: [(&str, &str); 15] = [
    ("length", "length"),
    ("number", "number"),
    ("percentage", "percentage"),
    ("length-percentage", "length-percentage"),
    ("color", "color"),
    ("image", "image"),
    ("url", "url"),
    ("integer", "integer"),
    ("angle", "angle"),
    ("time", "time"),
    ("resolution", "resolution"),
    ("string", "string"),
    ("custom-ident", "name"),
    ("transform-function", "transform-fn"),
    ("transform-list", "transform-fn"),
];

impl Syntax {
    /// `None`: sintaxe inválida. `Some(None)`: `*`, vale qualquer coisa.
    pub fn parse(src: &str) -> Option<Option<Syntax>> {
        let src = src.trim();
        if src == "*" {
            return Some(None);
        }
        let parts = src.split('|').map(|p| Part::parse(p.trim()));
        Some(Some(Syntax(parts.collect::<Option<Vec<_>>>()?.into())))
    }

    pub fn accepts(&self, v: &[Value]) -> bool {
        self.part(v).is_some()
    }

    /// A alternativa que o valor segue.
    fn part(&self, v: &[Value]) -> Option<&Part> {
        self.0.iter().find(|p| !v.is_empty() && p.accepts(v))
    }

    /// O valor é lido como cor?
    pub fn is_color(&self, v: &[Value]) -> bool {
        let t = self.part(v).map(|p| &p.what);
        matches!(t, Some(What::Type("color")))
    }

    /// O valor computado, já sem `var()`: medidas em px e contas feitas.
    /// `px` converte os comprimentos que dependem do elemento. `None`: não
    /// segue a sintaxe.
    pub fn compute(
        &self,
        mut v: Vec<Value>,
        px: &mut dyn FnMut(f32, &str) -> Option<f32>,
    ) -> Option<Vec<Value>> {
        let part = self.part(&v)?;
        absolute(&mut v, px);
        math::fold(&mut v);
        if part.what == What::Type("integer") {
            round(&mut v);
        }
        Some(v)
    }

    /// Um `<integer>` no meio de uma animação cai no inteiro mais próximo;
    /// `None` se o valor já serve.
    pub fn between(&self, v: &[Value]) -> Option<Vec<Value>> {
        if self.accepts(v) {
            return None;
        }
        let mut v = v.to_vec();
        round(&mut v);
        self.accepts(&v).then_some(v)
    }
}

fn round(vals: &mut [Value]) {
    for v in vals {
        if let Value::Number(n) = v {
            *n = (*n + 0.5).floor();
        }
    }
}

/// Troca cada comprimento pela medida em px, e as contas só de comprimentos
/// pelo resultado.
fn absolute(vals: &mut [Value], px: &mut dyn FnMut(f32, &str) -> Option<f32>) {
    let pixels = |v: &Value| match v {
        Value::Dim(n, u) if &**u == "px" => Some((*n, Kind::Length)),
        _ => None,
    };
    for v in vals {
        match v {
            Value::Dim(n, u) if &**u != "px" && unit_kind(u) == Some(Kind::Length) => {
                if let Some(n) = px(*n, u) {
                    *v = Value::Dim(n, "px".into());
                }
            }
            Value::Func(_, args) => {
                absolute(args, px);
                if let Some((n, Kind::Length)) = math::eval(v, &pixels) {
                    *v = Value::Dim(n, "px".into());
                }
            }
            _ => {}
        }
    }
}

impl Part {
    fn parse(p: &str) -> Option<Part> {
        let (p, repeat) = match p.as_bytes().last()? {
            b'+' => (&p[..p.len() - 1], Repeat::Spaces),
            b'#' => (&p[..p.len() - 1], Repeat::Commas),
            _ => (p, Repeat::One),
        };
        if let Some(t) = p.strip_prefix('<') {
            let t = t.strip_suffix('>')?;
            let (_, term) = TYPES.iter().find(|x| x.0 == t)?;
            let list = t == "transform-list";
            if list && repeat != Repeat::One {
                return None;
            }
            return Some(Part {
                what: What::Type(term),
                repeat: if list { Repeat::Spaces } else { repeat },
            });
        }
        let word = match &crate::tokenize(p)[..] {
            [Token::Ident(w)] => w.clone(),
            _ => return None,
        };
        (!is_wide(&word) && !word.eq_ignore_ascii_case("default")).then_some(Part {
            what: What::Word(word),
            repeat,
        })
    }

    fn accepts(&self, v: &[Value]) -> bool {
        let node = match &self.what {
            What::Type(t) => Some(term(t)),
            What::Word(_) => None,
        };
        let one = |v: &[Value]| match (&node, &self.what) {
            (Some(n), _) => Node::accepts(n, v, false),
            (_, What::Word(w)) => matches!(v, [Value::Ident(k)] if k == w),
            _ => false,
        };
        match self.repeat {
            Repeat::One => one(v),
            Repeat::Spaces => v.chunks(1).all(one),
            Repeat::Commas => v.split(|x| *x == Value::Comma).all(one),
        }
    }
}

/// O valor é o mesmo em qualquer elemento? Só um assim serve de
/// `initial-value`.
fn independent(v: &[Value]) -> bool {
    v.iter().all(|x| match x {
        Value::Dim(_, u) => {
            let fixed = ["px", "cm", "mm", "q", "in", "pt", "pc"];
            unit_kind(u) != Some(Kind::Length) || fixed.contains(&&**u)
        }
        Value::Func(f, a) => !matches!(&**f, "var" | "env") && independent(a),
        _ => true,
    })
}

impl PropertyRule {
    /// Um registro completo; `None` se ele não vale: nome sem `--`, sintaxe
    /// que não existe, ou um valor inicial que falta ou não segue a sintaxe.
    pub fn new(
        name: &str,
        syntax: &str,
        inherits: bool,
        initial: Option<Vec<Value>>,
    ) -> Option<PropertyRule> {
        let syntax = Syntax::parse(syntax)?;
        if let Some(s) = &syntax {
            let v = initial.as_ref()?;
            if !s.accepts(v) || !independent(v) {
                return None;
            }
        }
        (name.len() > 2 && name.starts_with("--")).then(|| PropertyRule {
            name: name.into(),
            syntax,
            inherits,
            initial,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_value;

    #[test]
    fn syntaxes() {
        for (syntax, yes, no) in [
            (
                "<length>",
                "10px 2em 0 calc(1em+2px)",
                "10% azul 5 10px,10px",
            ),
            ("<length-percentage>", "10px 5%", "5 red"),
            ("<color>", "red #fff currentcolor rgb(1,2,3)", "10px rubro"),
            ("<angle>", "0deg 1turn", "0 10px"),
            ("<integer>", "3 -1", "1.5 1px"),
            ("grande | <number>", "grande 2.5", "Grande pequeno 2px"),
            ("<custom-ident>", "nome", "inherit 5"),
        ] {
            let s = Syntax::parse(syntax).unwrap().unwrap();
            for v in yes.split(' ') {
                assert!(
                    s.accepts(&parse_value(&v.replace('+', " + "))),
                    "{v}: {syntax}"
                );
            }
            for v in no.split(' ') {
                assert!(!s.accepts(&parse_value(v)), "{v}: {syntax}");
            }
        }
        let list = |s: &str, v: &str| Syntax::parse(s).unwrap().unwrap().accepts(&parse_value(v));
        assert!(list("<length>+", "1px 2px"));
        assert!(!list("<length>+", "1px, 2px"));
        assert!(list("<length>#", "1px, 2px"));
        assert!(list("<transform-list>", "rotate(1deg) scale(2)"));
        assert_eq!(Syntax::parse("*"), Some(None));
        for bad in [
            "",
            "<nada>",
            "<length",
            "inherit",
            "a b",
            "<length> |",
            "<transform-list>+",
        ] {
            assert_eq!(Syntax::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn computed() {
        let of = |syntax: &str, v: &str| {
            let s = Syntax::parse(syntax).unwrap().unwrap();
            let v = s.compute(parse_value(v), &mut |n, u| (u == "em").then_some(n * 20.0));
            v.map(|v| crate::values_to_css(&v))
        };
        assert_eq!(of("<length>", "2em").unwrap(), "40px");
        assert_eq!(of("<length>", "calc(2em + 5px)").unwrap(), "45px");
        assert_eq!(of("<integer>", "calc(5 / 2)").unwrap(), "3");
        assert_eq!(of("<length>+", "1em 2px").unwrap(), "20px 2px");
        assert_eq!(of("<length>", "azul"), None);
    }

    #[test]
    fn rules() {
        let of = |css: &str| crate::parse_stylesheet(css).properties;
        let ok = of("@property --a { syntax: '<length>'; inherits: false; initial-value: 2px }");
        assert_eq!(ok[0].initial, Some(vec![Value::Dim(2.0, "px".into())]));
        assert!(!ok[0].inherits);
        assert_eq!(of("@property --a { syntax: '*'; inherits: true }").len(), 1);
        for bad in [
            "@property --a { syntax: '<length>'; inherits: false }",
            "@property --a { syntax: '<length>'; inherits: false; initial-value: 2em }",
            "@property --a { syntax: '<length>'; inherits: false; initial-value: red }",
            "@property --a { syntax: '<length>'; initial-value: 2px }",
            "@property --a { inherits: false; initial-value: 2px }",
            "@property a { syntax: '*'; inherits: true }",
        ] {
            assert!(of(bad).is_empty(), "{bad}");
        }
    }
}
