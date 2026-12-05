//! `BigInt` (função, `asIntN`/`asUintN`) e `BigInt.prototype`.

use crate::bigint::BigInt;
use crate::heap::{ObjKind, CONFIGURABLE};
use crate::value::{Key, Value};
use crate::vm::Runtime;

use super::{arg, constructor, method, new_plain, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let bp = new_plain(rt, op);
    rt.realm.bigint_proto = Some(bp);
    let c = constructor(rt, "BigInt", bigint_fn, 1, bp);
    method(rt, c, "asIntN", as_int_n, 2);
    method(rt, c, "asUintN", as_uint_n, 2);
    method(rt, bp, "toString", to_string, 0);
    method(rt, bp, "toLocaleString", to_locale_string, 0);
    method(rt, bp, "valueOf", value_of, 0);
    let tk = Key::Sym(rt.syms.to_string_tag);
    let tv = rt.str_value("BigInt");
    rt.define_data(bp, tk, tv, CONFIGURABLE);
}

fn bigint_fn(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    if !rt.native_new_target.is_undefined() {
        return Err(rt.type_error("BigInt is not a constructor"));
    }
    let p = rt.to_primitive(arg(args, 0), crate::vm::ops::Hint::Number)?;
    if let Value::Number(n) = p {
        if !n.is_finite() || n.fract() != 0.0 {
            let d = crate::numconv::number_to_string(n);
            return Err(rt.range_error(&format!(
                "The number {d} cannot be converted to a BigInt because it is not an integer"
            )));
        }
        return Ok(rt.new_bigint(BigInt::from_f64(n)));
    }
    let b = rt.to_bigint(p)?;
    Ok(rt.new_bigint(b))
}

fn this_bigint(rt: &mut Runtime, this: Value, name: &str) -> Result<BigInt, Value> {
    match this {
        Value::BigInt(b) => Ok(rt.heap.big(b).clone()),
        Value::Object(o) => match rt.heap.obj(o).kind {
            ObjKind::BigInt(b) => Ok(rt.heap.big(b).clone()),
            _ => Err(rt.type_error(&format!(
                "BigInt.prototype.{name} requires that 'this' be a BigInt"
            ))),
        },
        _ => Err(rt.type_error(&format!(
            "BigInt.prototype.{name} requires that 'this' be a BigInt"
        ))),
    }
}

fn to_string(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let b = this_bigint(rt, this, "toString")?;
    let r = arg(args, 0);
    let radix = if r.is_undefined() {
        10.0
    } else {
        rt.to_integer(r)?
    };
    if !(2.0..=36.0).contains(&radix) {
        return Err(rt.range_error("toString() radix must be between 2 and 36"));
    }
    let s = b.to_string_radix(radix as u32);
    Ok(rt.str_value(&s))
}

fn to_locale_string(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let b = this_bigint(rt, this, "toLocaleString")?;
    // Inteiros grandes: agrupa os dígitos exatos (sem passar por f64).
    let digits = b.to_string_radix(10);
    let (neg, digits) = match digits.strip_prefix('-') {
        Some(d) => (true, d.to_string()),
        None => (false, digits),
    };
    let x = b.to_f64();
    if x.abs() < 9e15 || !arg(args, 1).is_undefined() {
        let s = super::intl::format_number_with(rt, x, arg(args, 0), arg(args, 1))?;
        return Ok(rt.str_value(&s));
    }
    // Separador de milhar do locale (o mesmo de `1000`).
    let probe = super::intl::format_number_with(rt, 1000.0, arg(args, 0), Value::Undefined)?;
    let sep = probe
        .chars()
        .nth(1)
        .filter(|c| !c.is_ascii_digit())
        .unwrap_or(',');
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(c);
    }
    Ok(rt.str_value(&out))
}

fn value_of(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let b = this_bigint(rt, this, "valueOf")?;
    if let Value::BigInt(_) = this {
        return Ok(this);
    }
    Ok(rt.new_bigint(b))
}

fn to_index(rt: &mut Runtime, v: Value) -> Result<u64, Value> {
    let n = rt.to_integer(v)?;
    if !(0.0..=9_007_199_254_740_991.0).contains(&n) {
        return Err(rt.range_error("Invalid value: not (convertible to) a safe integer"));
    }
    Ok(n as u64)
}

fn as_int_n(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let bits = to_index(rt, arg(args, 0))?;
    let b = rt.to_bigint(arg(args, 1))?;
    Ok(rt.new_bigint(b.as_int_n(bits)))
}

fn as_uint_n(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let bits = to_index(rt, arg(args, 0))?;
    let b = rt.to_bigint(arg(args, 1))?;
    Ok(rt.new_bigint(b.as_uint_n(bits)))
}
