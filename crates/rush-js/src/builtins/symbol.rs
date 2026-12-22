//! `Symbol`.

use crate::heap::{ObjKind, CONFIGURABLE};
use crate::value::{Key, SymRef, Value};
use crate::vm::Runtime;

use super::{arg, constant, constructor, getter, method, new_plain, sym_method, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let sp = new_plain(rt, op);
    rt.realm.symbol_proto = Some(sp);
    let c = constructor(rt, "Symbol", symbol_ctor, 0, sp);
    method(rt, c, "for", symbol_for, 1);
    method(rt, c, "keyFor", key_for, 1);
    let s = &rt.syms;
    let wk = [
        ("iterator", s.iterator),
        ("asyncIterator", s.async_iterator),
        ("hasInstance", s.has_instance),
        ("toPrimitive", s.to_primitive),
        ("toStringTag", s.to_string_tag),
        ("species", s.species),
        ("isConcatSpreadable", s.is_concat_spreadable),
        ("unscopables", s.unscopables),
        ("match", s.match_),
        ("matchAll", s.match_all),
        ("replace", s.replace),
        ("search", s.search),
        ("split", s.split),
        ("dispose", s.dispose),
        ("asyncDispose", s.async_dispose),
    ];
    for (n, s) in wk {
        constant(rt, c, n, Value::Symbol(s));
    }
    method(rt, sp, "toString", to_string, 0);
    method(rt, sp, "valueOf", value_of, 0);
    getter(rt, sp, "description", description);
    let tp = rt.syms.to_primitive;
    sym_method(rt, sp, tp, "[Symbol.toPrimitive]", value_of, 1);
    rt.heap.set_attrs(sp, Key::Sym(tp), CONFIGURABLE);
    let tag = rt.syms.to_string_tag;
    let tv = rt.heap.intern_pinned("Symbol");
    rt.define_data(sp, Key::Sym(tag), Value::String(tv), CONFIGURABLE);
}

fn symbol_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    if !rt.native_new_target.is_undefined() {
        return Err(rt.type_error("Symbol is not a constructor"));
    }
    let d = arg(args, 0);
    let desc = if d.is_undefined() {
        None
    } else {
        Some(rt.to_string(d)?)
    };
    Ok(Value::Symbol(rt.heap.alloc_symbol(desc, false)))
}

fn symbol_for(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let s = rt.to_string(arg(args, 0))?;
    for &(k, sym) in &rt.symbol_registry {
        if rt.heap.strings_equal(k, s) {
            return Ok(Value::Symbol(sym));
        }
    }
    let sym = rt.heap.alloc_symbol(Some(s), false);
    rt.symbol_registry.push((s, sym));
    Ok(Value::Symbol(sym))
}

fn key_for(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let Value::Symbol(s) = arg(args, 0) else {
        let d = super::console::inspect(rt, arg(args, 0));
        return Err(rt.type_error(&format!("{d} is not a symbol")));
    };
    for &(k, sym) in &rt.symbol_registry {
        if sym == s {
            return Ok(Value::String(k));
        }
    }
    Ok(Value::Undefined)
}

fn this_symbol(rt: &mut Runtime, this: Value) -> Result<SymRef, Value> {
    match this {
        Value::Symbol(s) => Ok(s),
        Value::Object(o) => match rt.heap.obj(o).kind {
            ObjKind::Symbol(s) => Ok(s),
            _ => Err(rt.type_error("Symbol.prototype.valueOf requires that 'this' be a Symbol")),
        },
        _ => Err(rt.type_error("Symbol.prototype.valueOf requires that 'this' be a Symbol")),
    }
}

fn to_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let s = this_symbol(rt, this)?;
    let t = rt.key_display(Key::Sym(s));
    Ok(rt.str_value(&t))
}

fn value_of(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(Value::Symbol(this_symbol(rt, this)?))
}

fn description(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let s = this_symbol(rt, this)?;
    Ok(rt
        .heap
        .symbol(s)
        .desc
        .map_or(Value::Undefined, Value::String))
}
