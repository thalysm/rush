//! `Math`.

use std::cell::Cell;

use crate::heap::{LeafFn, CONFIGURABLE};
use crate::value::{Key, Value};
use crate::vm::Runtime;

use super::{arg, constant, method, new_plain, NResult};

macro_rules! unary {
    ($($name:ident => $f:expr),* $(,)?) => {
        $(
            fn $name(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
                let x = rt.to_number(arg(args, 0))?;
                let f: fn(f64) -> f64 = $f;
                Ok(Value::Number(f(x)))
            }
        )*
    };
}

unary! {
    abs => f64::abs,
    acos => f64::acos,
    acosh => f64::acosh,
    asin => f64::asin,
    asinh => f64::asinh,
    atan => f64::atan,
    atanh => f64::atanh,
    cbrt => f64::cbrt,
    ceil => f64::ceil,
    cos => f64::cos,
    cosh => f64::cosh,
    exp => f64::exp,
    expm1 => f64::exp_m1,
    floor => f64::floor,
    fround => |x| x as f32 as f64,
    log => f64::ln,
    log1p => f64::ln_1p,
    log10 => f64::log10,
    log2 => f64::log2,
    sign => |x| if x.is_nan() || x == 0.0 { x } else { x.signum() },
    sin => f64::sin,
    sinh => f64::sinh,
    sqrt => f64::sqrt,
    tan => f64::tan,
    tanh => f64::tanh,
    trunc => f64::trunc,
    round => js_round,
    clz32 => js_clz32,
}

fn js_clz32(x: f64) -> f64 {
    crate::numconv::to_uint32(x).leading_zeros() as f64
}

fn js_imul(a: f64, b: f64) -> f64 {
    let int = crate::numconv::to_int32;
    int(a).wrapping_mul(int(b)) as f64
}

/// Atalhos para um e dois argumentos numéricos.
fn one(args: &[Value], f: fn(f64) -> f64) -> Option<Value> {
    match args {
        [Value::Number(x)] => Some(Value::Number(f(*x))),
        _ => None,
    }
}

fn two(args: &[Value], f: fn(f64, f64) -> Option<f64>) -> Option<Value> {
    match args {
        [Value::Number(x), Value::Number(y)] => f(*x, *y).map(Value::Number),
        _ => None,
    }
}

/// O escolhido entre dois números diferentes; iguais (±0) e NaN são do
/// caminho completo.
#[allow(clippy::double_comparisons)] // `x != y` aceitaria NaN
fn pick(x: f64, y: f64, first: bool) -> Option<f64> {
    (x < y || x > y).then_some(if first { x } else { y })
}

fn js_round(x: f64) -> f64 {
    if !x.is_finite() || x.trunc() == x {
        return x;
    }
    if (-0.5..0.0).contains(&x) {
        return -0.0;
    }
    let r = x.floor();
    if x - r >= 0.5 {
        r + 1.0
    } else {
        r
    }
}

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let m = new_plain(rt, op);
    let fns: [(&str, crate::heap::NativeFn, u32); 35] = [
        ("abs", abs, 1),
        ("acos", acos, 1),
        ("acosh", acosh, 1),
        ("asin", asin, 1),
        ("asinh", asinh, 1),
        ("atan", atan, 1),
        ("atanh", atanh, 1),
        ("atan2", atan2, 2),
        ("cbrt", cbrt, 1),
        ("ceil", ceil, 1),
        ("clz32", clz32, 1),
        ("cos", cos, 1),
        ("cosh", cosh, 1),
        ("exp", exp, 1),
        ("expm1", expm1, 1),
        ("floor", floor, 1),
        ("fround", fround, 1),
        ("hypot", hypot, 2),
        ("imul", imul, 2),
        ("log", log, 1),
        ("log1p", log1p, 1),
        ("log10", log10, 1),
        ("log2", log2, 1),
        ("max", max, 2),
        ("min", min, 2),
        ("pow", pow, 2),
        ("random", random, 0),
        ("round", round, 1),
        ("sign", sign, 1),
        ("sin", sin, 1),
        ("sinh", sinh, 1),
        ("sqrt", sqrt, 1),
        ("tan", tan, 1),
        ("tanh", tanh, 1),
        ("trunc", trunc, 1),
    ];
    for (n, f, l) in fns {
        method(rt, m, n, f, l);
    }
    let leaves: [(&str, LeafFn, crate::heap::NativeFn, u32); 10] = [
        ("abs", |_, _, a| one(a, f64::abs), abs, 1),
        ("ceil", |_, _, a| one(a, f64::ceil), ceil, 1),
        ("floor", |_, _, a| one(a, f64::floor), floor, 1),
        ("round", |_, _, a| one(a, js_round), round, 1),
        ("trunc", |_, _, a| one(a, f64::trunc), trunc, 1),
        ("sqrt", |_, _, a| one(a, f64::sqrt), sqrt, 1),
        ("clz32", |_, _, a| one(a, js_clz32), clz32, 1),
        (
            "imul",
            |_, _, a| two(a, |x, y| Some(js_imul(x, y))),
            imul,
            2,
        ),
        ("max", |_, _, a| two(a, |x, y| pick(x, y, x > y)), max, 2),
        ("min", |_, _, a| two(a, |x, y| pick(x, y, x < y)), min, 2),
    ];
    for (n, leaf, f, l) in leaves {
        super::leaf_method(rt, m, n, f, l, leaf);
    }
    let consts = [
        ("E", std::f64::consts::E),
        ("LN10", std::f64::consts::LN_10),
        ("LN2", std::f64::consts::LN_2),
        ("LOG10E", std::f64::consts::LOG10_E),
        ("LOG2E", std::f64::consts::LOG2_E),
        ("PI", std::f64::consts::PI),
        ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ("SQRT2", std::f64::consts::SQRT_2),
    ];
    for (n, v) in consts {
        constant(rt, m, n, Value::Number(v));
    }
    let tag = Key::Sym(rt.syms.to_string_tag);
    let tv = rt.heap.intern_pinned("Math");
    rt.define_data(m, tag, Value::String(tv), CONFIGURABLE);
    let g = rt.global_obj();
    super::hidden(rt, g, "Math", Value::Object(m));
}

fn atan2(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let y = rt.to_number(arg(args, 0))?;
    let x = rt.to_number(arg(args, 1))?;
    Ok(Value::Number(y.atan2(x)))
}

fn pow(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let x = rt.to_number(arg(args, 0))?;
    let y = rt.to_number(arg(args, 1))?;
    if y.is_nan() || (x.abs() == 1.0 && y.is_infinite()) {
        return Ok(Value::Number(f64::NAN));
    }
    Ok(Value::Number(x.powf(y)))
}

fn imul(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let a = rt.to_int32(arg(args, 0))?;
    let b = rt.to_int32(arg(args, 1))?;
    Ok(Value::Number(a.wrapping_mul(b) as f64))
}

fn hypot(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let mut nums = Vec::with_capacity(args.len());
    for &a in args {
        nums.push(rt.to_number(a)?);
    }
    if nums.iter().any(|x| x.is_infinite()) {
        return Ok(Value::Number(f64::INFINITY));
    }
    if nums.iter().any(|x| x.is_nan()) {
        return Ok(Value::Number(f64::NAN));
    }
    // Escala pelo maior módulo (como o V8) para não estourar nem zerar, com
    // soma compensada (Kahan).
    let max = nums.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    if max == 0.0 {
        return Ok(Value::Number(0.0));
    }
    let (mut sum, mut comp) = (0.0f64, 0.0f64);
    for x in &nums {
        let r = x / max;
        let y = r * r - comp;
        let t = sum + y;
        comp = (t - sum) - y;
        sum = t;
    }
    Ok(Value::Number(sum.sqrt() * max))
}

fn max(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let mut r = f64::NEG_INFINITY;
    let mut nan = false;
    for &a in args {
        let x = match a {
            Value::Number(x) => x,
            _ => rt.to_number(a)?,
        };
        if x.is_nan() {
            nan = true;
        } else if x > r || (x == 0.0 && r == 0.0 && !x.is_sign_negative()) {
            r = x;
        }
    }
    Ok(Value::Number(if nan { f64::NAN } else { r }))
}

fn min(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let mut r = f64::INFINITY;
    let mut nan = false;
    for &a in args {
        let x = match a {
            Value::Number(x) => x,
            _ => rt.to_number(a)?,
        };
        if x.is_nan() {
            nan = true;
        } else if x < r || (x == 0.0 && r == 0.0 && x.is_sign_negative()) {
            r = x;
        }
    }
    Ok(Value::Number(if nan { f64::NAN } else { r }))
}

thread_local! {
    static RNG: Cell<u64> = const { Cell::new(0) };
}

/// xorshift64* semeado pelo relógio.
fn random(_: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    let r = RNG.with(|c| {
        let mut x = c.get();
        if x == 0 {
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0x9E37_79B9_7F4A_7C15, |d| d.as_nanos() as u64);
            x = t | 1;
        }
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        c.set(x);
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    });
    Ok(Value::Number((r >> 11) as f64 / (1u64 << 53) as f64))
}
