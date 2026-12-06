//! `structuredClone`: cópia profunda com ciclos (algoritmo de clonagem
//! estruturada do HTML), para objetos comuns, arrays, Date, RegExp, Map,
//! Set, erros, invólucros primitivos, ArrayBuffer e arrays tipados.

use std::collections::HashMap;

use crate::heap::{ObjKind, Object, DEFAULT_ATTRS, ENUMERABLE};
use crate::value::{Key, ObjRef, Value};
use crate::vm::Runtime;

use super::{arg, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let g = rt.global_obj();
    super::method(rt, g, "structuredClone", structured_clone, 1);
}

fn data_clone_error(rt: &mut Runtime, what: &str) -> Value {
    let e = rt.make_error(
        rt.realm.error_proto,
        &format!("{what} could not be cloned."),
    );
    if let Value::Object(o) = e {
        let nk = rt.atoms.name;
        let n = rt.str_value("DataCloneError");
        rt.define_data(o, nk, n, crate::heap::HIDDEN);
    }
    e
}

fn structured_clone(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let mut memo: HashMap<ObjRef, ObjRef> = HashMap::new();
    clone_value(rt, arg(args, 0), &mut memo)
}

fn clone_value(rt: &mut Runtime, v: Value, memo: &mut HashMap<ObjRef, ObjRef>) -> NResult {
    let Value::Object(o) = v else {
        if let Value::Symbol(_) = v {
            return Err(data_clone_error(rt, "Symbol()"));
        }
        return Ok(v);
    };
    if let Some(&c) = memo.get(&o) {
        return Ok(Value::Object(c));
    }
    if rt.is_callable(v) {
        let d = super::console::inspect(rt, v);
        return Err(data_clone_error(rt, &d));
    }
    let new_kind = match &rt.heap.obj(o).kind {
        ObjKind::Ordinary | ObjKind::Error | ObjKind::Array => None,
        ObjKind::Boolean(b) => Some((rt.realm.boolean_proto, ObjKind::Boolean(*b))),
        ObjKind::Number(n) => Some((rt.realm.number_proto, ObjKind::Number(*n))),
        ObjKind::String(s) => Some((rt.realm.string_proto, ObjKind::String(*s))),
        ObjKind::BigInt(b) => Some((rt.realm.bigint_proto, ObjKind::BigInt(*b))),
        ObjKind::Date(t) => Some((rt.realm.date_proto, ObjKind::Date(*t))),
        ObjKind::Map(_)
        | ObjKind::Set(_)
        | ObjKind::RegExp(_)
        | ObjKind::ArrayBuffer(_)
        | ObjKind::TypedArray(_) => None,
        _ => {
            let d = super::console::inspect(rt, v);
            return Err(data_clone_error(rt, &d));
        }
    };
    if let Some((proto, kind)) = new_kind {
        let c = rt.alloc_obj(Object::new(proto, kind));
        memo.insert(o, c);
        return Ok(Value::Object(c));
    }
    enum K {
        Plain,
        Array,
        Error,
        Map,
        Set,
        RegExp,
        Buffer,
        Typed,
    }
    let k = match &rt.heap.obj(o).kind {
        ObjKind::Array => K::Array,
        ObjKind::Error => K::Error,
        ObjKind::Map(_) => K::Map,
        ObjKind::Set(_) => K::Set,
        ObjKind::RegExp(_) => K::RegExp,
        ObjKind::ArrayBuffer(_) => K::Buffer,
        ObjKind::TypedArray(_) => K::Typed,
        _ => K::Plain,
    };
    match k {
        K::RegExp => {
            let (src, flags) = match &rt.heap.obj(o).kind {
                ObjKind::RegExp(r) => (r.source, r.flags),
                _ => unreachable!(),
            };
            let p = rt.realm.regexp_proto;
            let c = super::regexp::regexp_create(rt, p, Value::String(src), Value::String(flags))?;
            memo.insert(o, c);
            Ok(Value::Object(c))
        }
        K::Buffer => {
            let c = super::typed::clone_buffer(rt, o)?;
            memo.insert(o, c);
            Ok(Value::Object(c))
        }
        K::Typed => {
            let c = super::typed::clone_typed(rt, o)?;
            memo.insert(o, c);
            Ok(Value::Object(c))
        }
        K::Map | K::Set => {
            let set = matches!(k, K::Set);
            let proto = if set {
                rt.realm.set_proto
            } else {
                rt.realm.map_proto
            };
            let d = Box::default();
            let kind = if set {
                ObjKind::Set(d)
            } else {
                ObjKind::Map(d)
            };
            let c = rt.alloc_obj(Object::new(proto, kind));
            memo.insert(o, c);
            for (key, val) in super::collections::live_entries(rt, o) {
                let k2 = clone_value(rt, key, memo)?;
                let v2 = clone_value(rt, val, memo)?;
                super::collections::md_insert(rt, c, k2, v2);
            }
            Ok(Value::Object(c))
        }
        K::Error => {
            let nk = rt.atoms.name;
            let name = rt.get_prop(v, nk)?;
            let name = rt.to_rust(name)?;
            let proto = match name.as_str() {
                "TypeError" => rt.realm.type_error_proto,
                "RangeError" => rt.realm.range_error_proto,
                "SyntaxError" => rt.realm.syntax_error_proto,
                "ReferenceError" => rt.realm.reference_error_proto,
                "EvalError" => rt.realm.eval_error_proto,
                "URIError" => rt.realm.uri_error_proto,
                _ => rt.realm.error_proto,
            };
            let c = rt.alloc_obj(Object::new(proto, ObjKind::Error));
            memo.insert(o, c);
            for key in [rt.atoms.message, rt.atoms.stack, rt.atoms.cause] {
                if let Some(crate::vm::props::OwnProp::Data(val, _)) = rt.get_own(o, key) {
                    let v2 = clone_value(rt, val, memo)?;
                    rt.define_data(c, key, v2, crate::heap::HIDDEN);
                }
            }
            Ok(Value::Object(c))
        }
        K::Array | K::Plain => {
            let c = if matches!(k, K::Array) {
                let n = rt.heap.obj(o).elements().len();
                rt.alloc_array(Vec::with_capacity(n))
            } else {
                let op = rt.realm.object_proto;
                rt.alloc_obj(Object::new(op, ObjKind::Ordinary))
            };
            memo.insert(o, c);
            if matches!(k, K::Array) {
                let lk = rt.atoms.length;
                let len = rt.get_prop(v, lk)?;
                rt.set_prop(Value::Object(c), lk, len, true)?;
            }
            let keys = rt.own_keys_attrs(o);
            for (key, attrs) in keys {
                if attrs & ENUMERABLE == 0 || matches!(key, Key::Sym(_)) {
                    continue;
                }
                let val = rt.get_from(o, key, v)?;
                let v2 = clone_value(rt, val, memo)?;
                rt.define_data(c, key, v2, DEFAULT_ATTRS);
            }
            Ok(Value::Object(c))
        }
    }
}
