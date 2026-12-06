//! `Error` e subclasses nativas.

use crate::heap::{ObjKind, Object, HIDDEN};
use crate::value::{ObjRef, Value};
use crate::vm::Runtime;

use super::{arg, constructor, hidden, method, new_plain, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let ep = new_plain(rt, op);
    rt.realm.error_proto = Some(ep);
    let ec = constructor(rt, "Error", error_ctor, 1, ep);
    let n = rt.str_value("Error");
    hidden(rt, ep, "name", n);
    let e = Value::String(rt.atoms.empty);
    hidden(rt, ep, "message", e);
    method(rt, ep, "toString", to_string, 0);
    method(rt, ec, "captureStackTrace", capture_stack_trace, 2);
    let limit = Value::Number(10.0);
    super::hidden(rt, ec, "stackTraceLimit", limit);

    let kinds = [
        "TypeError",
        "RangeError",
        "SyntaxError",
        "ReferenceError",
        "EvalError",
        "URIError",
    ];
    for name in kinds {
        let p = new_plain(rt, Some(ep));
        let c = constructor(rt, name, error_ctor, 1, p);
        rt.heap.obj_mut(c).set_proto(Some(ec));
        let nv = rt.str_value(name);
        hidden(rt, p, "name", nv);
        let e = Value::String(rt.atoms.empty);
        hidden(rt, p, "message", e);
        let slot = match name {
            "TypeError" => &mut rt.realm.type_error_proto,
            "RangeError" => &mut rt.realm.range_error_proto,
            "SyntaxError" => &mut rt.realm.syntax_error_proto,
            "ReferenceError" => &mut rt.realm.reference_error_proto,
            "EvalError" => &mut rt.realm.eval_error_proto,
            _ => &mut rt.realm.uri_error_proto,
        };
        *slot = Some(p);
    }

    // AggregateError(errors, message, options).
    let p = new_plain(rt, Some(ep));
    let c = constructor(rt, "AggregateError", aggregate_error_ctor, 2, p);
    rt.heap.obj_mut(c).set_proto(Some(ec));
    let nv = rt.str_value("AggregateError");
    hidden(rt, p, "name", nv);
    let e = Value::String(rt.atoms.empty);
    hidden(rt, p, "message", e);
    rt.realm.aggregate_error_proto = Some(p);
}

fn aggregate_error_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let callee = rt.native_callee.map_or(Value::Undefined, Value::Object);
    let nt = if rt.native_new_target.is_undefined() {
        callee
    } else {
        rt.native_new_target
    };
    let dp = rt.realm.aggregate_error_proto;
    let proto = rt.proto_from_ctor(nt, dp)?;
    let o = rt.alloc_obj(Object::new(proto, ObjKind::Error));
    init_error(rt, o, arg(args, 1), arg(args, 2))?;
    let list = rt.iterate_to_vec(arg(args, 0))?;
    let a = rt.alloc_array(list);
    let k = super::key(rt, "errors");
    rt.define_data(o, k, Value::Object(a), HIDDEN);
    Ok(Value::Object(o))
}

/// Construtor comum a todos os tipos de erro: o protótipo vem do
/// `new.target` (ou da própria função, sem `new`).
fn error_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let callee = rt.native_callee.map_or(Value::Undefined, Value::Object);
    let nt = if rt.native_new_target.is_undefined() {
        callee
    } else {
        rt.native_new_target
    };
    let ep = rt.realm.error_proto;
    let proto = rt.proto_from_ctor(nt, ep)?;
    let o = rt.alloc_obj(Object::new(proto, ObjKind::Error));
    init_error(rt, o, arg(args, 0), arg(args, 1))?;
    Ok(Value::Object(o))
}

fn init_error(rt: &mut Runtime, o: ObjRef, msg: Value, opts: Value) -> Result<(), Value> {
    if !msg.is_undefined() {
        let s = rt.to_string(msg)?;
        let mk = rt.atoms.message;
        rt.define_data(o, mk, Value::String(s), HIDDEN);
    }
    if let Value::Object(oo) = opts {
        let ck = rt.atoms.cause;
        if rt.has_property(oo, ck) {
            let c = rt.get_from(oo, ck, opts)?;
            rt.define_data(o, ck, c, HIDDEN);
        }
    }
    rt.capture_stack(o);
    Ok(())
}

fn to_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("Error.prototype.toString requires that 'this' be an Object"));
    }
    let nk = rt.atoms.name;
    let mk = rt.atoms.message;
    let n = rt.get_prop(this, nk)?;
    let n = if n.is_undefined() {
        "Error".to_string()
    } else {
        rt.to_rust(n)?
    };
    let m = rt.get_prop(this, mk)?;
    let m = if m.is_undefined() {
        String::new()
    } else {
        rt.to_rust(m)?
    };
    let s = if n.is_empty() {
        m
    } else if m.is_empty() {
        n
    } else {
        format!("{n}: {m}")
    };
    Ok(rt.str_value(&s))
}

/// `Error.captureStackTrace(obj)` (API do V8 muito usada por bibliotecas).
fn capture_stack_trace(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let Value::Object(o) = arg(args, 0) else {
        return Err(rt.type_error("Invalid argument"));
    };
    let nk = rt.atoms.name;
    let mk = rt.atoms.message;
    let v = Value::Object(o);
    let n = match rt.get_prop(v, nk)? {
        Value::Undefined => "Error".to_string(),
        x => rt.to_rust(x)?,
    };
    let m = match rt.get_prop(v, mk)? {
        Value::Undefined => String::new(),
        x => rt.to_rust(x)?,
    };
    let header = if m.is_empty() { n } else { format!("{n}: {m}") };
    let st = format!("{header}{}", rt.stack_trace());
    let sv = rt.str_value(&st);
    let sk = rt.atoms.stack;
    rt.define_data(o, sk, sv, HIDDEN);
    Ok(Value::Undefined)
}
