//! `Proxy` (construtor e `Proxy.revocable`) e o namespace `Reflect`.
//! As armadilhas em si moram em `vm/proxy.rs`.

use crate::heap::{ObjKind, Object, ProxyData, CONFIGURABLE};
use crate::value::{Key, ObjRef, Value};
use crate::vm::Runtime;

use super::{arg, method, new_plain, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    // Proxy: construtor sem `prototype`.
    let pc = rt.make_native("Proxy", proxy_ctor, 2, true, Value::Undefined);
    method(rt, pc, "revocable", proxy_revocable, 2);
    let g = rt.global_obj();
    super::hidden(rt, g, "Proxy", Value::Object(pc));

    let op = rt.realm.object_proto;
    let r = new_plain(rt, op);
    method(rt, r, "apply", apply, 3);
    method(rt, r, "construct", construct, 2);
    method(rt, r, "defineProperty", define_property, 3);
    method(rt, r, "deleteProperty", delete_property, 2);
    method(rt, r, "get", get, 2);
    method(
        rt,
        r,
        "getOwnPropertyDescriptor",
        get_own_property_descriptor,
        2,
    );
    method(rt, r, "getPrototypeOf", get_prototype_of, 1);
    method(rt, r, "has", has, 2);
    method(rt, r, "isExtensible", is_extensible, 1);
    method(rt, r, "ownKeys", own_keys, 1);
    method(rt, r, "preventExtensions", prevent_extensions, 1);
    method(rt, r, "set", set, 3);
    method(rt, r, "setPrototypeOf", set_prototype_of, 2);
    let tk = Key::Sym(rt.syms.to_string_tag);
    let tv = rt.str_value("Reflect");
    rt.define_data(r, tk, tv, CONFIGURABLE);
    super::hidden(rt, g, "Reflect", Value::Object(r));
}

fn create_proxy(rt: &mut Runtime, target: Value, handler: Value) -> Result<ObjRef, Value> {
    if !target.is_object() || !handler.is_object() {
        return Err(rt.type_error("Cannot create proxy with a non-object as target or handler"));
    }
    let callable = rt.is_callable(target);
    let ctor = rt.is_constructor(target);
    Ok(rt.alloc_obj(Object::new(
        None,
        ObjKind::Proxy(Box::new(ProxyData {
            target,
            handler,
            callable,
            ctor,
            native: None,
        })),
    )))
}

fn proxy_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    if rt.native_new_target.is_undefined() {
        return Err(rt.type_error("Constructor Proxy requires 'new'"));
    }
    Ok(Value::Object(create_proxy(rt, arg(args, 0), arg(args, 1))?))
}

fn proxy_revocable(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let p = create_proxy(rt, arg(args, 0), arg(args, 1))?;
    let revoke = rt.make_native("", revoke, 0, false, Value::Object(p));
    let op = rt.realm.object_proto;
    let o = new_plain(rt, op);
    let pk = super::key(rt, "proxy");
    rt.define_data(o, pk, Value::Object(p), crate::heap::DEFAULT_ATTRS);
    let rk = super::key(rt, "revoke");
    rt.define_data(o, rk, Value::Object(revoke), crate::heap::DEFAULT_ATTRS);
    Ok(Value::Object(o))
}

fn revoke(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    // A função guarda o proxy nos dados; revogar duas vezes não faz nada.
    if let Value::Object(p) = rt.callee_data() {
        if let ObjKind::Proxy(d) = &mut rt.heap.obj_mut(p).kind {
            d.target = Value::Null;
            d.handler = Value::Null;
        }
    }
    Ok(Value::Undefined)
}

fn target(rt: &mut Runtime, v: Value, name: &str) -> Result<ObjRef, Value> {
    match v {
        Value::Object(o) => Ok(o),
        _ => Err(rt.type_error(&format!("Reflect.{name} called on non-object"))),
    }
}

fn apply(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let f = arg(args, 0);
    if !rt.is_callable(f) {
        let d = super::console::inspect(rt, f);
        return Err(rt.type_error(&format!(
            "Function.prototype.apply was called on {d}, which is not a function"
        )));
    }
    // Ao contrário de `Function.prototype.apply`, a lista é obrigatória.
    if arg(args, 2).is_nullish() {
        return Err(rt.type_error("CreateListFromArrayLike called on non-object"));
    }
    let list = super::function::list_from_array_like(rt, arg(args, 2))?;
    rt.call_function(f, arg(args, 1), &list)
}

fn construct(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let f = arg(args, 0);
    if !rt.is_constructor(f) {
        let d = super::console::inspect(rt, f);
        return Err(rt.type_error(&format!("{d} is not a constructor")));
    }
    let nt = if args.len() > 2 { args[2] } else { f };
    if !rt.is_constructor(nt) {
        let d = super::console::inspect(rt, nt);
        return Err(rt.type_error(&format!("{d} is not a constructor")));
    }
    if !arg(args, 1).is_object() {
        return Err(rt.type_error("CreateListFromArrayLike called on non-object"));
    }
    let list = super::function::list_from_array_like(rt, arg(args, 1))?;
    rt.construct_with(f, &list, nt)
}

fn define_property(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "defineProperty")?;
    let k = rt.to_property_key(arg(args, 1))?;
    let d = rt.to_prop_desc(arg(args, 2))?;
    Ok(Value::Bool(rt.define_own(o, k, d)?))
}

fn delete_property(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "deleteProperty")?;
    let k = rt.to_property_key(arg(args, 1))?;
    Ok(Value::Bool(rt.delete_prop_r(o, k)?))
}

fn get(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "get")?;
    let k = rt.to_property_key(arg(args, 1))?;
    let receiver = if args.len() > 2 {
        args[2]
    } else {
        Value::Object(o)
    };
    rt.get_from(o, k, receiver)
}

fn get_own_property_descriptor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "getOwnPropertyDescriptor")?;
    let k = rt.to_property_key(arg(args, 1))?;
    match rt.get_own_r(o, k)? {
        Some(p) => Ok(rt.own_prop_to_desc(p)),
        None => Ok(Value::Undefined),
    }
}

fn get_prototype_of(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "getPrototypeOf")?;
    Ok(rt.get_proto_r(o)?.map_or(Value::Null, Value::Object))
}

fn has(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "has")?;
    let k = rt.to_property_key(arg(args, 1))?;
    Ok(Value::Bool(rt.has_property_r(o, k)?))
}

fn is_extensible(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "isExtensible")?;
    Ok(Value::Bool(rt.is_extensible_r(o)?))
}

fn own_keys(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "ownKeys")?;
    let keys = rt.own_keys_only_r(o)?;
    let vals: Vec<Value> = keys.into_iter().map(|k| rt.key_to_value(k)).collect();
    Ok(Value::Object(rt.alloc_array(vals)))
}

fn prevent_extensions(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "preventExtensions")?;
    Ok(Value::Bool(rt.prevent_extensions_r(o)?))
}

fn set(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "set")?;
    let k = rt.to_property_key(arg(args, 1))?;
    let receiver = if args.len() > 3 {
        args[3]
    } else {
        Value::Object(o)
    };
    Ok(Value::Bool(rt.set_on(o, k, arg(args, 2), receiver)?))
}

fn set_prototype_of(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = target(rt, arg(args, 0), "setPrototypeOf")?;
    let p = arg(args, 1);
    if !p.is_object() && !matches!(p, Value::Null) {
        return Err(rt.type_error("Object prototype may only be an Object or null"));
    }
    Ok(Value::Bool(rt.set_proto_r(o, p)?))
}
