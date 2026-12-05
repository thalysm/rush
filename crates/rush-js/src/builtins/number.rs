//! `Number`, `Boolean` e as funções globais `parseInt`/`parseFloat`.

use crate::heap::{ObjKind, Object};
use crate::numconv;
use crate::value::Value;
use crate::vm::Runtime;

use super::{arg, constant, constructor, hidden, method, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let np = rt.heap.alloc_object(Object::new(op, ObjKind::Number(0.0)));
    rt.realm.number_proto = Some(np);
    let c = constructor(rt, "Number", number_ctor, 1, np);
    method(rt, c, "isInteger", is_integer, 1);
    method(rt, c, "isSafeInteger", is_safe_integer, 1);
    method(rt, c, "isFinite", is_finite, 1);
    method(rt, c, "isNaN", is_nan, 1);
    let pf = method(rt, c, "parseFloat", parse_float, 1);
    let pi = method(rt, c, "parseInt", parse_int, 2);
    let g = rt.global_obj();
    hidden(rt, g, "parseFloat", Value::Object(pf));
    hidden(rt, g, "parseInt", Value::Object(pi));
    let consts = [
        ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
        ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
        ("EPSILON", f64::EPSILON),
        ("MAX_VALUE", f64::MAX),
        ("MIN_VALUE", 5e-324),
        ("POSITIVE_INFINITY", f64::INFINITY),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("NaN", f64::NAN),
    ];
    for (n, v) in consts {
        constant(rt, c, n, Value::Number(v));
    }
    method(rt, np, "toString", to_string, 1);
    method(rt, np, "toLocaleString", to_locale_string, 0);
    method(rt, np, "valueOf", value_of, 0);
    method(rt, np, "toFixed", to_fixed, 1);
    method(rt, np, "toPrecision", to_precision, 1);
    method(rt, np, "toExponential", to_exponential, 1);

    let bp = rt
        .heap
        .alloc_object(Object::new(op, ObjKind::Boolean(false)));
    rt.realm.boolean_proto = Some(bp);
    constructor(rt, "Boolean", boolean_ctor, 1, bp);
    method(rt, bp, "toString", bool_to_string, 0);
    method(rt, bp, "valueOf", bool_value_of, 0);
}

fn number_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let n = if args.is_empty() {
        0.0
    } else {
        rt.to_number(args[0])?
    };
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Ok(Value::Number(n));
    }
    let np = rt.realm.number_proto;
    let proto = rt.proto_from_ctor(nt, np)?;
    Ok(Value::Object(
        rt.alloc_obj(Object::new(proto, ObjKind::Number(n))),
    ))
}

fn this_number(rt: &mut Runtime, this: Value, name: &str) -> Result<f64, Value> {
    match this {
        Value::Number(n) => Ok(n),
        Value::Object(o) => match rt.heap.obj(o).kind {
            ObjKind::Number(n) => Ok(n),
            _ => Err(rt.type_error(&format!(
                "Number.prototype.{name} requires that 'this' be a Number"
            ))),
        },
        _ => Err(rt.type_error(&format!(
            "Number.prototype.{name} requires that 'this' be a Number"
        ))),
    }
}

fn is_integer(_: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(
        matches!(arg(args, 0), Value::Number(n) if n.is_finite() && n.trunc() == n),
    ))
}

fn is_safe_integer(_: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(matches!(arg(args, 0),
        Value::Number(n) if n.is_finite() && n.trunc() == n && n.abs() <= 9_007_199_254_740_991.0)))
}

fn is_finite(_: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(
        matches!(arg(args, 0), Value::Number(n) if n.is_finite()),
    ))
}

fn is_nan(_: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(
        matches!(arg(args, 0), Value::Number(n) if n.is_nan()),
    ))
}

pub(crate) fn parse_float(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let s = rt.to_string(arg(args, 0))?;
    let u = rt.heap.str(s).to_units();
    Ok(Value::Number(numconv::parse_float(&u)))
}

pub(crate) fn parse_int(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let s = rt.to_string(arg(args, 0))?;
    let r = rt.to_int32(arg(args, 1))?;
    let u = rt.heap.str(s).to_units();
    Ok(Value::Number(numconv::parse_int(&u, r)))
}

fn to_string(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let n = this_number(rt, this, "toString")?;
    let r = arg(args, 0);
    let radix = if r.is_undefined() {
        10.0
    } else {
        rt.to_integer(r)?
    };
    if !(2.0..=36.0).contains(&radix) {
        return Err(rt.range_error("toString() radix must be between 2 and 36"));
    }
    if radix == 10.0 {
        return Ok(Value::String(rt.number_to_str(n)));
    }
    let s = numconv::number_to_radix(n, radix as u32);
    Ok(rt.str_value(&s))
}

/// `toLocaleString` no formato en-US (agrupamento de milhar, até 3 casas).
fn to_locale_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let n = this_number(rt, this, "toLocaleString")?;
    if !n.is_finite() {
        let s = if n.is_nan() {
            "NaN"
        } else if n > 0.0 {
            "∞"
        } else {
            "-∞"
        };
        return Ok(rt.str_value(s));
    }
    let fixed = numconv::to_fixed(n.abs(), 3);
    let (ip, fp) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let fp = fp.trim_end_matches('0');
    let mut grouped = String::new();
    for (i, c) in ip.chars().enumerate() {
        if i > 0 && (ip.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let mut s = String::new();
    if n < 0.0 && (grouped != "0" || !fp.is_empty()) {
        s.push('-');
    }
    s.push_str(&grouped);
    if !fp.is_empty() {
        s.push('.');
        s.push_str(fp);
    }
    Ok(rt.str_value(&s))
}

fn value_of(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(Value::Number(this_number(rt, this, "valueOf")?))
}

fn to_fixed(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let n = this_number(rt, this, "toFixed")?;
    let d = rt.to_integer(arg(args, 0))?;
    if !(0.0..=100.0).contains(&d) {
        return Err(rt.range_error("toFixed() digits argument must be between 0 and 100"));
    }
    let s = numconv::to_fixed(n, d as usize);
    Ok(rt.str_value(&s))
}

fn to_precision(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let n = this_number(rt, this, "toPrecision")?;
    let p = arg(args, 0);
    if p.is_undefined() {
        return Ok(Value::String(rt.number_to_str(n)));
    }
    let p = rt.to_integer(p)?;
    if !n.is_finite() {
        return Ok(Value::String(rt.number_to_str(n)));
    }
    if !(1.0..=100.0).contains(&p) {
        return Err(rt.range_error("toPrecision() argument must be between 1 and 100"));
    }
    let s = numconv::to_precision(n, p as usize);
    Ok(rt.str_value(&s))
}

fn to_exponential(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let n = this_number(rt, this, "toExponential")?;
    let f = arg(args, 0);
    if !n.is_finite() {
        return Ok(Value::String(rt.number_to_str(n)));
    }
    let s = if f.is_undefined() {
        let s = format!("{:e}", n);
        s
    } else {
        let d = rt.to_integer(f)?;
        if !(0.0..=100.0).contains(&d) {
            return Err(rt.range_error("toExponential() argument must be between 0 and 100"));
        }
        format!("{:.*e}", d as usize, n)
    };
    // Rust: "1.5e2" / "1.5e-7"; JS: "1.5e+2" / "1.5e-7".
    let s = match s.split_once('e') {
        Some((m, e)) if !e.starts_with('-') => format!("{m}e+{e}"),
        _ => s,
    };
    Ok(rt.str_value(&s))
}

fn boolean_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let b = rt.to_boolean(arg(args, 0));
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Ok(Value::Bool(b));
    }
    let bp = rt.realm.boolean_proto;
    let proto = rt.proto_from_ctor(nt, bp)?;
    Ok(Value::Object(
        rt.alloc_obj(Object::new(proto, ObjKind::Boolean(b))),
    ))
}

fn this_bool(rt: &mut Runtime, this: Value) -> Result<bool, Value> {
    match this {
        Value::Bool(b) => Ok(b),
        Value::Object(o) => match rt.heap.obj(o).kind {
            ObjKind::Boolean(b) => Ok(b),
            _ => Err(rt.type_error("Boolean.prototype.valueOf requires that 'this' be a Boolean")),
        },
        _ => Err(rt.type_error("Boolean.prototype.valueOf requires that 'this' be a Boolean")),
    }
}

fn bool_to_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let b = this_bool(rt, this)?;
    Ok(rt.str_value(if b { "true" } else { "false" }))
}

fn bool_value_of(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(Value::Bool(this_bool(rt, this)?))
}
