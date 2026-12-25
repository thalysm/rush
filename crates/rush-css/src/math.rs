//! Funções matemáticas do CSS (Values 4 § 10): `calc()`, `min()`, `round()`,
//! `sin()`... A leitura é uma só ([`walk`]); quem chama diz o que fazer com
//! as folhas e com as operações: conferir o tipo ([`math_kind`]), calcular
//! ([`eval`]) ou montar uma árvore para o layout (comprimentos com
//! porcentagem, em `rush-style`).

use crate::Value;

/// Tipo de uma quantidade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Number,
    Length,
    Percent,
    Angle,
    Time,
    Frequency,
    Resolution,
}

/// Tipo de uma unidade (já em minúsculas, como o tokenizador as deixa).
pub fn unit_kind(unit: &str) -> Option<Kind> {
    Some(match unit {
        "px" | "em" | "rem" | "ch" | "ex" | "cap" | "ic" | "rex" | "rch" | "rcap" | "ric"
        | "lh" | "rlh" | "cqw" | "cqh" | "cqi" | "cqb" | "cqmin" | "cqmax" | "pt" | "pc" | "in"
        | "cm" | "mm" | "q" | "vw" | "vh" | "vi" | "vb" | "vmin" | "vmax" | "dvw" | "dvh"
        | "dvi" | "dvb" | "dvmin" | "dvmax" | "svw" | "svh" | "svi" | "svb" | "svmin" | "svmax"
        | "lvw" | "lvh" | "lvi" | "lvb" | "lvmin" | "lvmax" => Kind::Length,
        "deg" | "grad" | "rad" | "turn" => Kind::Angle,
        "s" | "ms" => Kind::Time,
        "hz" | "khz" => Kind::Frequency,
        "dppx" | "x" | "dpi" | "dpcm" => Kind::Resolution,
        _ => return None,
    })
}

/// Valor na unidade de referência do tipo (graus, milissegundos, `dppx`,
/// Hz). Comprimentos dependem do contexto: `None`.
pub fn canonical(n: f32, unit: &str) -> Option<(f32, Kind)> {
    let v = match unit {
        "deg" | "ms" | "hz" | "dppx" | "x" => n,
        "grad" => n * 0.9,
        "rad" => n.to_degrees(),
        "turn" => n * 360.0,
        "s" | "khz" => n * 1000.0,
        "dpi" => n / 96.0,
        "dpcm" => n * 2.54 / 96.0,
        _ => return None,
    };
    Some((v, unit_kind(unit)?))
}

/// Como `round()` arredonda.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    Nearest,
    Up,
    Down,
    ToZero,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    Round(Rounding),
    Mod,
    Rem,
    Abs,
    Sign,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Pow,
    Sqrt,
    Hypot,
    Log,
    Exp,
}

/// O que se faz com as partes de uma expressão.
pub trait Algebra {
    type T;
    /// Número, medida, porcentagem ou palavra (`pi`, canal de cor).
    fn leaf(&self, v: &Value) -> Option<Self::T>;
    fn op(&self, op: Op, args: Vec<Self::T>) -> Option<Self::T>;
}

/// `calc()`, os parênteses e as demais funções matemáticas.
pub fn is_math(name: &str) -> bool {
    matches!(
        name,
        "calc"
            | "-webkit-calc"
            | ""
            | "min"
            | "max"
            | "clamp"
            | "round"
            | "mod"
            | "rem"
            | "abs"
            | "sign"
            | "sin"
            | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "atan2"
            | "pow"
            | "sqrt"
            | "hypot"
            | "log"
            | "exp"
    )
}

/// Percorre um valor: uma folha ou uma função matemática.
pub fn walk<A: Algebra>(v: &Value, a: &A) -> Option<A::T> {
    match v {
        Value::Func(name, args) if is_math(name) => func(name, args, a),
        _ => a.leaf(v),
    }
}

fn func<A: Algebra>(name: &str, args: &[Value], a: &A) -> Option<A::T> {
    if matches!(name, "calc" | "-webkit-calc" | "") {
        return sum(args, a);
    }
    let mut parts: Vec<&[Value]> = args.split(|v| *v == Value::Comma).collect();
    let mut rounding = Rounding::Nearest;
    if name == "round" {
        if let [Value::Ident(k)] = parts[0] {
            let r = match &*k.to_ascii_lowercase() {
                "nearest" => Some(Rounding::Nearest),
                "up" => Some(Rounding::Up),
                "down" => Some(Rounding::Down),
                "to-zero" => Some(Rounding::ToZero),
                _ => None,
            };
            if let Some(r) = r {
                rounding = r;
                parts.remove(0);
            }
        }
    }
    let n = parts.len();
    if name == "clamp" {
        // `clamp(a, b, c)` = `max(a, min(b, c))`; `none` tira o limite.
        let [lo, mid, hi] = parts[..] else {
            return None;
        };
        let none = |p: &[Value]| matches!(p, [k] if k.is_ident("none"));
        let mut v = sum(mid, a)?;
        if !none(hi) {
            v = a.op(Op::Min, vec![v, sum(hi, a)?])?;
        }
        if !none(lo) {
            v = a.op(Op::Max, vec![sum(lo, a)?, v])?;
        }
        return Some(v);
    }
    let (op, arity) = match name {
        "min" => (Op::Min, 1..=usize::MAX),
        "max" => (Op::Max, 1..=usize::MAX),
        "hypot" => (Op::Hypot, 1..=usize::MAX),
        "round" => (Op::Round(rounding), 1..=2),
        "log" => (Op::Log, 1..=2),
        "mod" => (Op::Mod, 2..=2),
        "rem" => (Op::Rem, 2..=2),
        "atan2" => (Op::Atan2, 2..=2),
        "pow" => (Op::Pow, 2..=2),
        "abs" => (Op::Abs, 1..=1),
        "sign" => (Op::Sign, 1..=1),
        "sin" => (Op::Sin, 1..=1),
        "cos" => (Op::Cos, 1..=1),
        "tan" => (Op::Tan, 1..=1),
        "asin" => (Op::Asin, 1..=1),
        "acos" => (Op::Acos, 1..=1),
        "atan" => (Op::Atan, 1..=1),
        "sqrt" => (Op::Sqrt, 1..=1),
        "exp" => (Op::Exp, 1..=1),
        _ => return None,
    };
    if !arity.contains(&n) {
        return None;
    }
    let args = parts
        .into_iter()
        .map(|p| sum(p, a))
        .collect::<Option<Vec<_>>>()?;
    a.op(op, args)
}

/// `a + b * c - d / 2`, com a precedência de sempre.
fn sum<A: Algebra>(args: &[Value], a: &A) -> Option<A::T> {
    let mut i = 0;
    let mut total = product(args, &mut i, a)?;
    while let Some(op) = args.get(i) {
        let op = match op {
            Value::Delim('+') => Op::Add,
            Value::Delim('-') => Op::Sub,
            _ => return None,
        };
        i += 1;
        let next = product(args, &mut i, a)?;
        total = a.op(op, vec![total, next])?;
    }
    Some(total)
}

fn product<A: Algebra>(args: &[Value], i: &mut usize, a: &A) -> Option<A::T> {
    let mut term = walk(args.get(*i)?, a)?;
    *i += 1;
    loop {
        let op = match args.get(*i) {
            Some(Value::Delim('*')) => Op::Mul,
            Some(Value::Slash) => Op::Div,
            _ => return Some(term),
        };
        let next = walk(args.get(*i + 1)?, a)?;
        term = a.op(op, vec![term, next])?;
        *i += 2;
    }
}

/// Tipo do resultado de uma operação; `None` se os tipos não combinam.
pub fn op_kind(op: Op, k: &[Kind]) -> Option<Kind> {
    let first = *k.first()?;
    let same = || k.iter().all(|x| *x == first).then_some(first);
    let numbers = || (first == Kind::Number).then(same).flatten();
    match op {
        Op::Add | Op::Sub | Op::Min | Op::Max | Op::Mod | Op::Rem | Op::Hypot => same(),
        // Sem passo, `round()` só arredonda números.
        Op::Round(_) if k.len() == 1 => numbers(),
        Op::Round(_) => same(),
        Op::Mul => match k {
            [Kind::Number, x] | [x, Kind::Number] => Some(*x),
            _ => None,
        },
        Op::Div => match k {
            [x, Kind::Number] => Some(*x),
            [x, y] if x == y => Some(Kind::Number),
            _ => None,
        },
        Op::Abs => Some(first),
        Op::Sign => Some(Kind::Number),
        Op::Sin | Op::Cos | Op::Tan => {
            matches!(first, Kind::Number | Kind::Angle).then_some(Kind::Number)
        }
        Op::Asin | Op::Acos | Op::Atan => numbers().map(|_| Kind::Angle),
        Op::Atan2 => same().map(|_| Kind::Angle),
        Op::Pow | Op::Sqrt | Op::Log | Op::Exp => numbers(),
    }
}

/// O valor de uma operação. `radians`: o argumento de `sin()`... é um
/// número (radianos), não um ângulo (graus).
pub fn op_value(op: Op, v: &[f32], radians: bool) -> f32 {
    let a = v.first().copied().unwrap_or(0.0);
    let b = v.get(1).copied();
    let turn = |x: f32| f64::from(if radians { x } else { x.to_radians() });
    match op {
        Op::Add => a + b.unwrap_or(0.0),
        Op::Sub => a - b.unwrap_or(0.0),
        Op::Mul => a * b.unwrap_or(1.0),
        Op::Div => a / b.unwrap_or(1.0),
        Op::Min => v.iter().copied().fold(f32::INFINITY, f32::min),
        Op::Max => v.iter().copied().fold(f32::NEG_INFINITY, f32::max),
        Op::Round(how) => {
            let step = b.unwrap_or(1.0).abs();
            let q = f64::from(a) / f64::from(step);
            let q = match how {
                // Meio passo sobe, também nos negativos.
                Rounding::Nearest => (q + 0.5).floor(),
                Rounding::Up => q.ceil(),
                Rounding::Down => q.floor(),
                Rounding::ToZero => q.trunc(),
            };
            (q * f64::from(step)) as f32
        }
        Op::Mod => {
            let b = b.unwrap_or(1.0);
            let m = a % b;
            if m != 0.0 && (m < 0.0) != (b < 0.0) {
                m + b
            } else {
                m
            }
        }
        Op::Rem => a % b.unwrap_or(1.0),
        Op::Abs => a.abs(),
        Op::Sign => {
            if a == 0.0 {
                0.0
            } else {
                a.signum()
            }
        }
        Op::Sin => turn(a).sin() as f32,
        Op::Cos => turn(a).cos() as f32,
        Op::Tan => turn(a).tan() as f32,
        Op::Asin => a.asin().to_degrees(),
        Op::Acos => a.acos().to_degrees(),
        Op::Atan => a.atan().to_degrees(),
        Op::Atan2 => a.atan2(b.unwrap_or(1.0)).to_degrees(),
        Op::Pow => f64::from(a).powf(f64::from(b.unwrap_or(1.0))) as f32,
        Op::Sqrt => a.sqrt(),
        Op::Hypot => v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt() as f32,
        Op::Log => match b {
            Some(b) => (f64::from(a).ln() / f64::from(b).ln()) as f32,
            None => a.ln(),
        },
        Op::Exp => a.exp(),
    }
}

/// O maior valor que uma conta devolve: "infinito" para o layout.
const HUGE: f32 = 1e7;

/// Conta sem resultado vale zero; infinita, o maior valor.
pub fn finite(v: f32) -> f32 {
    if v.is_nan() {
        0.0
    } else if v.is_infinite() {
        HUGE.copysign(v)
    } else {
        v
    }
}

/// Constantes de `calc()`.
pub fn constant(name: &str) -> Option<f32> {
    Some(match name.to_ascii_lowercase().as_str() {
        "pi" => std::f32::consts::PI,
        "e" => std::f32::consts::E,
        "infinity" => HUGE,
        "-infinity" => -HUGE,
        "nan" => 0.0,
        _ => return None,
    })
}

struct Kinds {
    /// Porcentagem que se soma a outro tipo (`calc(100% - 10px)`).
    percent: Option<Kind>,
}

impl Algebra for Kinds {
    type T = Kind;

    fn leaf(&self, v: &Value) -> Option<Kind> {
        match v {
            Value::Number(_) => Some(Kind::Number),
            Value::Percent(_) => Some(self.percent.unwrap_or(Kind::Percent)),
            Value::Dim(_, u) => unit_kind(u),
            Value::Ident(k) => constant(k).map(|_| Kind::Number),
            _ => None,
        }
    }

    fn op(&self, op: Op, args: Vec<Kind>) -> Option<Kind> {
        op_kind(op, &args)
    }
}

/// Tipo de um número, medida ou função matemática, sem calcular nada.
/// `percent`: o tipo a que as porcentagens se somam na propriedade.
pub fn math_kind(v: &Value, percent: Option<Kind>) -> Option<Kind> {
    match v {
        // Palavras soltas (`e`) não são números fora de uma conta.
        Value::Ident(_) => None,
        _ => walk(v, &Kinds { percent }),
    }
}

/// O valor de uma folha que não depende do contexto.
pub fn known(v: &Value) -> Option<(f32, Kind)> {
    match v {
        Value::Number(n) => Some((*n, Kind::Number)),
        Value::Percent(p) => Some((*p, Kind::Percent)),
        Value::Dim(n, u) => canonical(*n, u),
        Value::Ident(k) => constant(k).map(|n| (n, Kind::Number)),
        _ => None,
    }
}

/// Faz as contas que não dependem do contexto (`calc(10 * -1)`, `sin(45deg)`
/// dentro de um comprimento), em qualquer nível: quem lê os valores encontra
/// o número pronto.
pub fn fold(vals: &mut [Value]) {
    for v in vals {
        let done = match v {
            Value::Func(name, _) if is_math(name) => eval(v, &|_| None),
            _ => None,
        };
        *v = match (done, &mut *v) {
            (Some((n, Kind::Number)), _) => Value::Number(n),
            (Some((n, Kind::Percent)), _) => Value::Percent(n),
            (Some((n, Kind::Angle)), _) => Value::Dim(n, "deg".into()),
            (Some((n, Kind::Time)), _) => Value::Dim(n, "ms".into()),
            (Some((n, Kind::Frequency)), _) => Value::Dim(n, "hz".into()),
            (Some((n, Kind::Resolution)), _) => Value::Dim(n, "dppx".into()),
            // Só `var()` guarda o texto como veio.
            (_, Value::Func(name, args)) if &**name != "var" => {
                fold(args);
                continue;
            }
            _ => continue,
        };
    }
}

struct Eval<'a> {
    leaf: &'a dyn Fn(&Value) -> Option<(f32, Kind)>,
}

impl Algebra for Eval<'_> {
    type T = (f32, Kind);

    fn leaf(&self, v: &Value) -> Option<(f32, Kind)> {
        (self.leaf)(v).or_else(|| known(v))
    }

    fn op(&self, op: Op, args: Vec<(f32, Kind)>) -> Option<(f32, Kind)> {
        let kinds: Vec<Kind> = args.iter().map(|a| a.1).collect();
        let vals: Vec<f32> = args.iter().map(|a| a.0).collect();
        let kind = op_kind(op, &kinds)?;
        Some((op_value(op, &vals, kinds[0] == Kind::Number), kind))
    }
}

/// Calcula um número, medida ou função matemática. `leaf` lê o que depende
/// do contexto (comprimentos, porcentagens, canais de cor); números,
/// ângulos, tempos e constantes já são conhecidos.
pub fn eval(v: &Value, leaf: &dyn Fn(&Value) -> Option<(f32, Kind)>) -> Option<(f32, Kind)> {
    let (n, k) = match v {
        Value::Ident(_) => leaf(v)?,
        _ => walk(v, &Eval { leaf })?,
    };
    Some((finite(n), k))
}

/// Calcula um valor do tipo `kind` que não depende do contexto (número,
/// ângulo em graus, tempo em ms, resolução em `dppx`).
pub fn eval_as(v: &Value, kind: Kind) -> Option<f32> {
    match v {
        Value::Number(n) if kind == Kind::Number => Some(*n),
        _ => eval(v, &|_| None).filter(|r| r.1 == kind).map(|r| r.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_value;

    fn px(v: &Value) -> Option<(f32, Kind)> {
        match v {
            Value::Dim(n, u) if &**u == "px" => Some((*n, Kind::Length)),
            _ => None,
        }
    }

    fn run(s: &str) -> Option<(f32, Kind)> {
        eval(&parse_value(s)[0], &px)
    }

    #[test]
    fn functions() {
        use Kind::*;
        for (s, v, k) in [
            ("calc(1px + 2px * 3)", 7.0, Length),
            ("calc((1px + 2px) * 3 / 2)", 4.5, Length),
            ("calc(10px / 4px)", 2.5, Number),
            ("round(12.4px, 5px)", 10.0, Length),
            ("round(up, 12.4px, 5px)", 15.0, Length),
            ("round(down, -12.4px, 5px)", -15.0, Length),
            ("round(to-zero, -12.4px, 5px)", -10.0, Length),
            ("round(-2.5)", -2.0, Number),
            ("mod(-18px, 5px)", 2.0, Length),
            ("rem(-18px, 5px)", -3.0, Length),
            ("mod(140deg, -90deg)", -40.0, Angle),
            ("abs(-4px)", 4.0, Length),
            ("sign(-4px)", -1.0, Number),
            ("sin(30deg)", 0.5, Number),
            ("cos(0)", 1.0, Number),
            ("tan(45deg)", 1.0, Number),
            ("asin(1)", 90.0, Angle),
            ("atan2(1px, 1px)", 45.0, Angle),
            ("pow(2, 10)", 1024.0, Number),
            ("sqrt(16)", 4.0, Number),
            ("hypot(3px, 4px)", 5.0, Length),
            ("log(8, 2)", 3.0, Number),
            ("exp(0)", 1.0, Number),
            ("clamp(1px, 5px, 3px)", 3.0, Length),
            ("clamp(none, 5px, 3px)", 3.0, Length),
            ("calc(1 / 0)", HUGE, Number),
            ("calc(sin(pi / 6) * 10px)", 5.0, Length),
            ("calc(1s + 20ms)", 1020.0, Time),
        ] {
            let (n, kind) = run(s).unwrap_or_else(|| panic!("{s}"));
            assert!((n - v).abs() < 1e-3, "{s} = {n}");
            assert_eq!(kind, k, "{s}");
        }
    }

    #[test]
    fn type_errors() {
        for s in [
            "calc(1px + 1)",
            "calc(1px * 1px)",
            "calc(1 / 1px)",
            "calc(1px 2px)",
            "calc()",
            "calc(1px +)",
            "min(1px, 1s)",
            "round(1px)",
            "pow(2px, 2)",
            "sin(1px)",
            "clamp(1px, 2px)",
            "calc(foo * 1px)",
        ] {
            assert_eq!(run(s), None, "{s}");
            assert_eq!(math_kind(&parse_value(s)[0], None), None, "{s}");
        }
        let kind = |s: &str, p| math_kind(&parse_value(s)[0], p);
        assert_eq!(kind("calc(100% - 1px)", None), None);
        assert_eq!(
            kind("calc(100% - 1px)", Some(Kind::Length)),
            Some(Kind::Length)
        );
    }
}
