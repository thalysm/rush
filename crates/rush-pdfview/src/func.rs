//! Funções do PDF: amostrada (0), exponencial (2), por partes (3) e
//! calculadora PostScript (4).

use crate::file::File;
use crate::obj::{Lexer, Obj, Token};

const MAX_DEPTH: u32 = 8;
const MAX_STACK: usize = 128;

#[derive(Debug)]
pub struct Func {
    domain: Vec<[f32; 2]>,
    range: Vec<[f32; 2]>,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    Sampled {
        size: Vec<usize>,
        encode: Vec<[f32; 2]>,
        decode: Vec<[f32; 2]>,
        /// 0..1, `n` saídas por ponto.
        samples: Vec<f32>,
        n: usize,
    },
    Exp {
        c0: Vec<f32>,
        c1: Vec<f32>,
        n: f32,
    },
    Stitch {
        funcs: Vec<Func>,
        bounds: Vec<f32>,
        encode: Vec<[f32; 2]>,
    },
    Calc(Vec<Op>),
    /// Lista de funções de uma saída cada.
    Many(Vec<Func>),
    Identity,
}

#[derive(Debug)]
enum Op {
    Num(f32),
    If(Vec<Op>),
    IfElse(Vec<Op>, Vec<Op>),
    Word(&'static str),
}

const WORDS: [&str; 40] = [
    "abs", "add", "atan", "ceiling", "cos", "cvi", "cvr", "div", "exp", "floor", "idiv", "ln",
    "log", "mod", "mul", "neg", "round", "sin", "sqrt", "sub", "truncate", "and", "bitshift", "eq",
    "false", "ge", "gt", "le", "lt", "ne", "not", "or", "true", "xor", "copy", "dup", "exch",
    "index", "pop", "roll",
];

fn pairs(v: &[f32]) -> Vec<[f32; 2]> {
    v.chunks_exact(2).map(|c| [c[0], c[1]]).collect()
}

fn lerp(x: f32, [a, b]: [f32; 2], [c, d]: [f32; 2]) -> f32 {
    if b == a {
        c
    } else {
        c + (x - a) * (d - c) / (b - a)
    }
}

fn clamp(x: f32, [a, b]: [f32; 2]) -> f32 {
    if x.is_nan() {
        a
    } else {
        x.max(a).min(b.max(a))
    }
}

impl Func {
    pub fn new(f: &File, o: &Obj) -> Option<Func> {
        Func::at(f, o, 0)
    }

    fn at(f: &File, o: &Obj, depth: u32) -> Option<Func> {
        if depth > MAX_DEPTH {
            return None;
        }
        let o = f.resolve(o);
        if o.name() == Some("Identity") {
            return Some(Func {
                domain: Vec::new(),
                range: Vec::new(),
                kind: Kind::Identity,
            });
        }
        if let Some(a) = o.array() {
            let v: Option<Vec<Func>> = a
                .iter()
                .take(32)
                .map(|o| Func::at(f, o, depth + 1))
                .collect();
            return Some(Func {
                domain: Vec::new(),
                range: Vec::new(),
                kind: Kind::Many(v?),
            });
        }
        let d = o.dict()?;
        let nums = |k: &str| f.nums(&f.get(d, k));
        let domain = pairs(&nums("Domain"));
        let range = pairs(&nums("Range"));
        let kind = match f.get(d, "FunctionType").int()? {
            0 => {
                let s = o.stream()?;
                let size: Vec<usize> = nums("Size")
                    .iter()
                    .map(|v| (*v as usize).clamp(1, 1 << 16))
                    .collect();
                let (m, n) = (domain.len(), range.len());
                if m == 0 || n == 0 || size.len() != m || m > 8 || n > 32 {
                    return None;
                }
                let bits = f.get(d, "BitsPerSample").int()?.clamp(1, 32) as usize;
                let total = size
                    .iter()
                    .try_fold(n, |a, b| a.checked_mul(*b))
                    .filter(|t| *t <= 1 << 24)?;
                let data = f.decode(s)?;
                let max = ((1u64 << bits) - 1) as f32;
                let samples = (0..total)
                    .map(|i| {
                        let mut v = 0u64;
                        let at = i * bits;
                        for b in at..at + bits {
                            let bit = data.get(b / 8).map_or(0, |x| x >> (7 - b % 8) & 1);
                            v = v << 1 | bit as u64;
                        }
                        v as f32 / max
                    })
                    .collect();
                let mut encode = pairs(&nums("Encode"));
                if encode.len() != m {
                    encode = size.iter().map(|s| [0.0, (*s - 1) as f32]).collect();
                }
                let mut decode = pairs(&nums("Decode"));
                if decode.len() != n {
                    decode = range.clone();
                }
                Kind::Sampled {
                    size,
                    encode,
                    decode,
                    samples,
                    n,
                }
            }
            2 => {
                let or = |v: Vec<f32>, x: f32| if v.is_empty() { vec![x] } else { v };
                Kind::Exp {
                    c0: or(nums("C0"), 0.0),
                    c1: or(nums("C1"), 1.0),
                    n: f.get(d, "N").f32().unwrap_or(1.0),
                }
            }
            3 => {
                let fs = f.get(d, "Functions");
                let funcs: Option<Vec<Func>> = fs
                    .array()?
                    .iter()
                    .take(1024)
                    .map(|o| Func::at(f, o, depth + 1))
                    .collect();
                let funcs = funcs?;
                let bounds = nums("Bounds");
                let mut encode = pairs(&nums("Encode"));
                encode.resize(funcs.len(), [0.0, 1.0]);
                if funcs.is_empty() || bounds.len() + 1 < funcs.len() || domain.is_empty() {
                    return None;
                }
                Kind::Stitch {
                    funcs,
                    bounds,
                    encode,
                }
            }
            4 => {
                let data = f.decode(o.stream()?)?;
                let mut lx = Lexer::new(&data, 0);
                if lx.token()? != Token::BraceOpen {
                    return None;
                }
                let mut left = 1 << 16;
                Kind::Calc(block(&mut lx, 0, &mut left)?)
            }
            _ => return None,
        };
        Some(Func {
            domain,
            range,
            kind,
        })
    }

    pub fn eval(&self, x: &[f32]) -> Vec<f32> {
        let x: Vec<f32> = x
            .iter()
            .enumerate()
            .map(|(i, v)| self.domain.get(i).map_or(*v, |d| clamp(*v, *d)))
            .collect();
        let mut out = match &self.kind {
            Kind::Identity => x,
            Kind::Many(fs) => fs
                .iter()
                .map(|f| f.eval(&x).first().copied().unwrap_or(0.0))
                .collect(),
            Kind::Exp { c0, c1, n } => {
                let t = x.first().copied().unwrap_or(0.0);
                let k = if *n == 1.0 { t } else { t.max(0.0).powf(*n) };
                (0..c0.len().max(c1.len()))
                    .map(|i| {
                        let a = c0.get(i).copied().unwrap_or(0.0);
                        let b = c1.get(i).copied().unwrap_or(0.0);
                        a + k * (b - a)
                    })
                    .collect()
            }
            Kind::Stitch {
                funcs,
                bounds,
                encode,
            } => {
                let t = x.first().copied().unwrap_or(0.0);
                let i = bounds
                    .iter()
                    .take(funcs.len() - 1)
                    .take_while(|b| t >= **b)
                    .count();
                let lo = if i == 0 {
                    self.domain[0][0]
                } else {
                    bounds[i - 1]
                };
                let hi = if i + 1 == funcs.len() {
                    self.domain[0][1]
                } else {
                    bounds[i]
                };
                funcs[i].eval(&[lerp(t, [lo, hi], encode[i])])
            }
            Kind::Sampled {
                size,
                encode,
                decode,
                samples,
                n,
            } => {
                let m = size.len();
                let mut lo = [0usize; 8];
                let mut fr = [0f32; 8];
                for i in 0..m {
                    let v = x.get(i).copied().unwrap_or(0.0);
                    let e = clamp(
                        lerp(v, self.domain[i], encode[i]),
                        [0.0, (size[i] - 1) as f32],
                    );
                    lo[i] = (e as usize).min(size[i].saturating_sub(2));
                    fr[i] = e - lo[i] as f32;
                }
                let mut out = vec![0.0; *n];
                for corner in 0..1usize << m {
                    let (mut w, mut at, mut step) = (1.0, 0, 1);
                    for i in 0..m {
                        let up = corner >> i & 1;
                        w *= if up == 1 { fr[i] } else { 1.0 - fr[i] };
                        at += (lo[i] + up).min(size[i] - 1) * step;
                        step *= size[i];
                    }
                    if w > 0.0 {
                        for (j, o) in out.iter_mut().enumerate() {
                            *o += w * samples[at * n + j];
                        }
                    }
                }
                for (o, d) in out.iter_mut().zip(decode) {
                    *o = lerp(*o, [0.0, 1.0], *d);
                }
                out
            }
            Kind::Calc(ops) => {
                let mut st = x;
                let mut fuel = 20_000;
                run(ops, &mut st, &mut fuel);
                let n = self.range.len();
                if st.len() > n && n > 0 {
                    st.drain(..st.len() - n);
                }
                st.resize(n, 0.0);
                st
            }
        };
        for (o, r) in out.iter_mut().zip(&self.range) {
            *o = clamp(*o, *r);
        }
        out
    }
}

fn block(lx: &mut Lexer, depth: u32, left: &mut u32) -> Option<Vec<Op>> {
    if depth > 32 {
        return None;
    }
    let mut ops = Vec::new();
    let mut blocks: Vec<Vec<Op>> = Vec::new();
    loop {
        *left = left.checked_sub(1)?;
        match lx.token()? {
            Token::BraceClose => return Some(ops),
            Token::BraceOpen => blocks.push(block(lx, depth + 1, left)?),
            Token::Obj(Obj::Bool(b)) => ops.push(Op::Num(b as u8 as f32)),
            Token::Obj(o) => ops.push(Op::Num(o.f32()?)),
            Token::Word(w) => match &*w {
                "if" => ops.push(Op::If(blocks.pop()?)),
                "ifelse" => {
                    let b = blocks.pop()?;
                    ops.push(Op::IfElse(blocks.pop()?, b));
                }
                w => ops.push(Op::Word(WORDS.iter().find(|x| **x == w)?)),
            },
            _ => return None,
        }
    }
}

/// `None` = pilha vazia ou estourada: para onde está.
fn run(ops: &[Op], s: &mut Vec<f32>, fuel: &mut u32) -> Option<()> {
    for op in ops {
        *fuel = fuel.checked_sub(1)?;
        match op {
            Op::Num(n) => s.push(*n),
            Op::If(b) => {
                if s.pop()? != 0.0 {
                    run(b, s, fuel)?;
                }
            }
            Op::IfElse(a, b) => {
                let c = s.pop()?;
                run(if c != 0.0 { a } else { b }, s, fuel)?;
            }
            Op::Word(w) => word(w, s)?,
        }
        if s.len() > MAX_STACK {
            return None;
        }
    }
    Some(())
}

fn word(w: &str, s: &mut Vec<f32>) -> Option<()> {
    let r = match w {
        "true" => 1.0,
        "false" => 0.0,
        "pop" => {
            s.pop()?;
            return Some(());
        }
        "dup" => *s.last()?,
        "exch" => {
            let n = s.len().checked_sub(2)?;
            s.swap(n, n + 1);
            return Some(());
        }
        "copy" => {
            let n = s.pop()?.max(0.0) as usize;
            let at = s.len().checked_sub(n)?;
            if n > MAX_STACK {
                return None;
            }
            s.extend_from_within(at..);
            return Some(());
        }
        "index" => {
            let n = s.pop()?.max(0.0) as usize;
            s[s.len().checked_sub(n + 1)?]
        }
        "roll" => {
            let j = s.pop()? as i64;
            let n = s.pop()?.max(0.0) as usize;
            let at = s.len().checked_sub(n)?;
            if n > 0 {
                s[at..].rotate_right(j.rem_euclid(n as i64) as usize);
            }
            return Some(());
        }
        "abs" => s.pop()?.abs(),
        "ceiling" => s.pop()?.ceil(),
        "floor" => s.pop()?.floor(),
        "round" => (s.pop()? + 0.5).floor(),
        "truncate" | "cvi" => s.pop()?.trunc(),
        "cvr" => s.pop()?,
        "neg" => -s.pop()?,
        "sqrt" => s.pop()?.max(0.0).sqrt(),
        "sin" => s.pop()?.to_radians().sin(),
        "cos" => s.pop()?.to_radians().cos(),
        "ln" => s.pop()?.max(1e-30).ln(),
        "log" => s.pop()?.max(1e-30).log10(),
        "not" => {
            let v = s.pop()?;
            if v == 0.0 || v == 1.0 {
                1.0 - v
            } else {
                !(v as i32) as f32
            }
        }
        _ => {
            let b = s.pop()?;
            let a = s.pop()?;
            let t = |c: bool| c as u8 as f32;
            let div = |a: f32, b: f32| if b == 0.0 { 0.0 } else { a / b };
            match w {
                "add" => a + b,
                "sub" => a - b,
                "mul" => a * b,
                "div" => div(a, b),
                "idiv" => div(a.trunc(), b.trunc()).trunc(),
                "mod" => {
                    if b.trunc() == 0.0 {
                        0.0
                    } else {
                        a.trunc() % b.trunc()
                    }
                }
                "exp" => a.powf(b),
                "atan" => a.atan2(b).to_degrees().rem_euclid(360.0),
                "eq" => t(a == b),
                "ne" => t(a != b),
                "gt" => t(a > b),
                "ge" => t(a >= b),
                "lt" => t(a < b),
                "le" => t(a <= b),
                "and" => (a as i32 & b as i32) as f32,
                "or" => (a as i32 | b as i32) as f32,
                "xor" => (a as i32 ^ b as i32) as f32,
                "bitshift" => {
                    let (a, b) = (a as i32, (b as i32).clamp(-31, 31));
                    (if b >= 0 {
                        a.wrapping_shl(b as u32)
                    } else {
                        a >> -b
                    }) as f32
                }
                _ => return None,
            }
        }
    };
    s.push(if r.is_finite() { r } else { 0.0 });
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calc(src: &str, x: &[f32]) -> Vec<f32> {
        let mut lx = Lexer::new(src.as_bytes(), 0);
        lx.token();
        let ops = block(&mut lx, 0, &mut 1000).unwrap();
        let mut s = x.to_vec();
        run(&ops, &mut s, &mut 1000);
        s
    }

    #[test]
    fn postscript_calculator() {
        assert_eq!(calc("{ 2 copy add 3 1 roll sub }", &[5.0, 3.0]), [8.0, 2.0]);
        assert_eq!(
            calc("{ dup 0.5 gt { pop 1 } { 2 mul } ifelse }", &[0.25]),
            [0.5]
        );
        assert_eq!(calc("{ dup 0.5 gt { pop 1 } if }", &[0.75]), [1.0]);
        assert_eq!(calc("{ 1 index exch }", &[1.0, 2.0]), [1.0, 1.0, 2.0]);
        assert_eq!(calc("{ pop pop pop }", &[1.0]), Vec::<f32>::new());
    }
}
