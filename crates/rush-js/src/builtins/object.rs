//! `Object` e `Object.prototype`.

use crate::heap::{ObjKind, PropLoc, ACCESSOR, CONFIGURABLE, ENUMERABLE, WRITABLE};
use crate::value::{Key, ObjRef, Value};
use crate::vm::props::{OwnProp, PropDesc};
use crate::vm::Runtime;

use super::{arg, constructor, getter, method, new_plain, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto.expect("Object.prototype");
    let c = constructor(rt, "Object", object_ctor, 1, op);
    rt.realm.object_ctor = Some(c);

    method(rt, op, "hasOwnProperty", has_own_property, 1);
    method(rt, op, "isPrototypeOf", is_prototype_of, 1);
    method(rt, op, "propertyIsEnumerable", property_is_enumerable, 1);
    method(rt, op, "toString", to_string, 0);
    method(rt, op, "toLocaleString", to_locale_string, 0);
    method(rt, op, "valueOf", value_of, 0);
    method(rt, op, "__defineGetter__", define_getter_legacy, 2);
    method(rt, op, "__defineSetter__", define_setter_legacy, 2);
    method(rt, op, "__lookupGetter__", lookup_getter_legacy, 1);
    method(rt, op, "__lookupSetter__", lookup_setter_legacy, 1);
    getter(rt, op, "__proto__", proto_get);
    let set = rt.make_native("set __proto__", proto_set, 1, false, Value::Undefined);
    let k = super::key(rt, "__proto__");
    rt.define_accessor(op, k, None, Some(Value::Object(set)), CONFIGURABLE);

    method(rt, c, "create", create, 2);
    method(rt, c, "keys", keys, 1);
    method(rt, c, "values", values, 1);
    method(rt, c, "entries", entries, 1);
    method(rt, c, "assign", assign, 2);
    method(rt, c, "defineProperty", define_property, 3);
    method(rt, c, "defineProperties", define_properties, 2);
    method(rt, c, "getOwnPropertyNames", get_own_property_names, 1);
    method(rt, c, "getOwnPropertySymbols", get_own_property_symbols, 1);
    method(
        rt,
        c,
        "getOwnPropertyDescriptor",
        get_own_property_descriptor,
        2,
    );
    method(
        rt,
        c,
        "getOwnPropertyDescriptors",
        get_own_property_descriptors,
        1,
    );
    method(rt, c, "getPrototypeOf", get_prototype_of, 1);
    method(rt, c, "setPrototypeOf", set_prototype_of, 2);
    method(rt, c, "freeze", freeze, 1);
    method(rt, c, "isFrozen", is_frozen, 1);
    method(rt, c, "seal", seal, 1);
    method(rt, c, "isSealed", is_sealed, 1);
    method(rt, c, "preventExtensions", prevent_extensions, 1);
    method(rt, c, "isExtensible", is_extensible, 1);
    method(rt, c, "is", is, 2);
    method(rt, c, "fromEntries", from_entries, 1);
    method(rt, c, "hasOwn", has_own, 2);
}

fn object_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let v = arg(args, 0);
    let nt = rt.native_new_target;
    if !nt.is_undefined()
        && rt
            .realm
            .object_ctor
            .map(Value::Object)
            .is_some_and(|c| !c.same_ref(nt))
    {
        let op = rt.realm.object_proto;
        let p = rt.proto_from_ctor(nt, op)?;
        return Ok(Value::Object(new_plain(rt, p)));
    }
    if v.is_nullish() {
        let op = rt.realm.object_proto;
        return Ok(Value::Object(new_plain(rt, op)));
    }
    Ok(Value::Object(rt.to_object(v)?))
}

fn this_obj(rt: &mut Runtime, this: Value) -> Result<ObjRef, Value> {
    rt.to_object(this)
}

fn has_own_property(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let k = rt.to_property_key(arg(args, 0))?;
    let o = this_obj(rt, this)?;
    Ok(Value::Bool(rt.has_own(o, k) && !rt.is_private_key(k)))
}

fn has_own(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = rt.to_object(arg(args, 0))?;
    let k = rt.to_property_key(arg(args, 1))?;
    Ok(Value::Bool(rt.has_own(o, k) && !rt.is_private_key(k)))
}

fn is_prototype_of(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let Value::Object(v) = arg(args, 0) else {
        return Ok(Value::Bool(false));
    };
    let o = this_obj(rt, this)?;
    let mut cur = rt.get_proto_r(v)?;
    while let Some(c) = cur {
        if c == o {
            return Ok(Value::Bool(true));
        }
        cur = rt.get_proto_r(c)?;
    }
    Ok(Value::Bool(false))
}

fn property_is_enumerable(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let k = rt.to_property_key(arg(args, 0))?;
    let o = this_obj(rt, this)?;
    let r = match rt.get_own(o, k) {
        Some(OwnProp::Data(_, a)) | Some(OwnProp::Accessor(_, _, a)) => a & ENUMERABLE != 0,
        None => false,
    };
    Ok(Value::Bool(r))
}

/// `Object.prototype.toString`: `[object Tipo]`.
pub(crate) fn to_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let tag = match this {
        Value::Undefined => "Undefined".to_string(),
        Value::Null => "Null".to_string(),
        _ => {
            let o = rt.to_object(this)?;
            let proxy_arr = rt.is_proxy(o) && rt.is_array_r(Value::Object(o))?;
            let builtin = match &rt.heap.obj(o).kind {
                ObjKind::Array => "Array",
                ObjKind::Proxy(p) if p.callable => "Function",
                ObjKind::Proxy(_) if proxy_arr => "Array",
                ObjKind::Date(_) => "Date",
                ObjKind::RegExp(_) => "RegExp",
                ObjKind::Function(_) | ObjKind::Native(_) | ObjKind::Bound(_) => "Function",
                ObjKind::Error => "Error",
                ObjKind::Boolean(_) => "Boolean",
                ObjKind::Number(_) => "Number",
                ObjKind::String(_) => "String",
                ObjKind::Arguments => "Arguments",
                _ => "Object",
            };
            let tk = Key::Sym(rt.syms.to_string_tag);
            match rt.get_prop(Value::Object(o), tk)? {
                Value::String(s) => rt.heap.str(s).to_rust(),
                _ => builtin.to_string(),
            }
        }
    };
    Ok(rt.str_value(&format!("[object {tag}]")))
}

fn to_locale_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let k = rt.atoms.to_string;
    let f = rt.get_prop(this, k)?;
    rt.call_function(f, this, &[])
}

fn value_of(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(Value::Object(rt.to_object(this)?))
}

/// `__defineGetter__`/`__defineSetter__` (Annex B): DefinePropertyOrThrow.
fn define_legacy(rt: &mut Runtime, this: Value, args: &[Value], getter: bool) -> NResult {
    let o = rt.to_object(this)?;
    let f = super::require_callable(rt, arg(args, 1))?;
    let k = rt.to_property_key(arg(args, 0))?;
    let d = PropDesc {
        get: getter.then_some(f),
        set: (!getter).then_some(f),
        enumerable: Some(true),
        configurable: Some(true),
        ..PropDesc::default()
    };
    if !rt.define_own(o, k, d)? {
        let k = rt.key_display(k);
        return Err(rt.type_error(&format!("Cannot redefine property: {k}")));
    }
    Ok(Value::Undefined)
}

fn define_getter_legacy(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    define_legacy(rt, this, args, true)
}

fn define_setter_legacy(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    define_legacy(rt, this, args, false)
}

/// `__lookupGetter__`/`__lookupSetter__` (Annex B): sobe a cadeia de
/// protótipos até achar a propriedade.
fn lookup_legacy(rt: &mut Runtime, this: Value, args: &[Value], getter: bool) -> NResult {
    let mut o = rt.to_object(this)?;
    let k = rt.to_property_key(arg(args, 0))?;
    loop {
        if let Some(p) = rt.get_own_r(o, k)? {
            return Ok(match p {
                OwnProp::Accessor(g, s, _) => {
                    if getter {
                        g
                    } else {
                        s
                    }
                }
                OwnProp::Data(..) => Value::Undefined,
            });
        }
        match rt.get_proto_r(o)? {
            Some(p) => o = p,
            None => return Ok(Value::Undefined),
        }
    }
}

fn lookup_getter_legacy(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    lookup_legacy(rt, this, args, true)
}

fn lookup_setter_legacy(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    lookup_legacy(rt, this, args, false)
}

fn proto_get(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = rt.to_object(this)?;
    Ok(rt.get_proto_r(o)?.map_or(Value::Null, Value::Object))
}

fn proto_set(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if this.is_nullish() {
        return Err(rt.type_error("Object.prototype.__proto__ called on null or undefined"));
    }
    if let Value::Object(o) = this {
        let p = arg(args, 0);
        if matches!(p, Value::Object(_) | Value::Null) && !set_proto(rt, o, p)? {
            return Err(rt.type_error("#<Object> is not extensible"));
        }
    }
    Ok(Value::Undefined)
}

/// [[SetPrototypeOf]] com checagem de ciclo.
fn set_proto(rt: &mut Runtime, o: ObjRef, p: Value) -> Result<bool, Value> {
    if rt.is_proxy(o) {
        return rt.set_proto_r(o, p);
    }
    let np = p.as_object();
    if rt.heap.obj(o).proto() == np {
        return Ok(true);
    }
    if !rt.heap.obj(o).extensible() {
        return Ok(false);
    }
    let mut cur = np;
    while let Some(c) = cur {
        if c == o {
            return Err(rt.type_error("Cyclic __proto__ value"));
        }
        cur = rt.heap.obj(c).proto();
    }
    rt.heap.obj_mut(o).set_proto(np);
    rt.heap.epoch = rt.heap.epoch.wrapping_add(1);
    Ok(true)
}

fn create(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let p = match arg(args, 0) {
        Value::Object(p) => Some(p),
        Value::Null => None,
        v => {
            let d = super::console::inspect(rt, v);
            return Err(rt.type_error(&format!(
                "Object prototype may only be an Object or null: {d}"
            )));
        }
    };
    let o = new_plain(rt, p);
    let props = arg(args, 1);
    if !props.is_undefined() {
        define_props_from(rt, o, props)?;
    }
    Ok(Value::Object(o))
}

fn keys(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = rt.to_object(arg(args, 0))?;
    let mut ks = rt.own_keys_r(o)?;
    ks.retain(|(k, a)| a & ENUMERABLE != 0 && !k.is_symbol());
    let vals: Vec<Value> = ks.into_iter().map(|(k, _)| rt.key_to_value(k)).collect();
    Ok(Value::Object(rt.alloc_array(vals)))
}

fn values(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = rt.to_object(arg(args, 0))?;
    let a = rt.alloc_array(Vec::new());
    for k in rt.own_keys_only_r(o)? {
        if k.is_symbol() {
            continue;
        }
        if let Some(v) = rt.read_enumerable(o, k)? {
            rt.heap.obj_mut(a).elements_mut().push(v);
        }
    }
    Ok(Value::Object(a))
}

fn entries(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = rt.to_object(arg(args, 0))?;
    let a = rt.alloc_array(Vec::new());
    for k in rt.own_keys_only_r(o)? {
        if k.is_symbol() {
            continue;
        }
        if let Some(v) = rt.read_enumerable(o, k)? {
            let kv = rt.key_to_value(k);
            let pair = rt.alloc_array(vec![kv, v]);
            rt.heap.obj_mut(a).elements_mut().push(Value::Object(pair));
        }
    }
    Ok(Value::Object(a))
}

fn assign(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let t = rt.to_object(arg(args, 0))?;
    for &src in args.iter().skip(1) {
        if src.is_nullish() {
            continue;
        }
        let s = rt.to_object(src)?;
        for k in rt.own_keys_only_r(s)? {
            if let Some(v) = rt.read_enumerable(s, k)? {
                rt.set_prop(Value::Object(t), k, v, true)?;
            }
        }
    }
    Ok(Value::Object(t))
}

/// ToPropertyDescriptor.
pub(crate) fn to_descriptor(rt: &mut Runtime, v: Value) -> Result<PropDesc, Value> {
    let Value::Object(o) = v else {
        let d = super::console::inspect(rt, v);
        return Err(rt.type_error(&format!("Property description must be an object: {d}")));
    };
    let mut d = PropDesc::default();
    let a = rt.atoms.enumerable;
    if rt.has_property(o, a) {
        let x = rt.get_from(o, a, v)?;
        d.enumerable = Some(rt.to_boolean(x));
    }
    let a = rt.atoms.configurable;
    if rt.has_property(o, a) {
        let x = rt.get_from(o, a, v)?;
        d.configurable = Some(rt.to_boolean(x));
    }
    let a = rt.atoms.value;
    if rt.has_property(o, a) {
        d.value = Some(rt.get_from(o, a, v)?);
    }
    let a = rt.atoms.writable;
    if rt.has_property(o, a) {
        let x = rt.get_from(o, a, v)?;
        d.writable = Some(rt.to_boolean(x));
    }
    let a = rt.atoms.get;
    if rt.has_property(o, a) {
        let g = rt.get_from(o, a, v)?;
        if !g.is_undefined() && !rt.is_callable(g) {
            let s = super::console::inspect(rt, g);
            return Err(rt.type_error(&format!("Getter must be a function: {s}")));
        }
        d.get = Some(g);
    }
    let a = rt.atoms.set;
    if rt.has_property(o, a) {
        let s = rt.get_from(o, a, v)?;
        if !s.is_undefined() && !rt.is_callable(s) {
            let x = super::console::inspect(rt, s);
            return Err(rt.type_error(&format!("Setter must be a function: {x}")));
        }
        d.set = Some(s);
    }
    if d.is_accessor() && (d.value.is_some() || d.writable.is_some()) {
        return Err(rt.type_error(
            "Invalid property descriptor. Cannot both specify accessors and a value or writable attribute",
        ));
    }
    Ok(d)
}

fn from_own(rt: &mut Runtime, p: OwnProp) -> Value {
    let o = {
        let op = rt.realm.object_proto;
        new_plain(rt, op)
    };
    let (vk, wk, gk, sk, ek, ck) = (
        rt.atoms.value,
        rt.atoms.writable,
        rt.atoms.get,
        rt.atoms.set,
        rt.atoms.enumerable,
        rt.atoms.configurable,
    );
    let d = crate::heap::DEFAULT_ATTRS;
    let attrs = match p {
        OwnProp::Data(v, a) => {
            rt.heap.add_prop(o, vk, v, d);
            rt.heap.add_prop(o, wk, Value::Bool(a & WRITABLE != 0), d);
            a
        }
        OwnProp::Accessor(g, s, a) => {
            rt.heap.add_prop(o, gk, g, d);
            rt.heap.add_prop(o, sk, s, d);
            a
        }
    };
    rt.heap
        .add_prop(o, ek, Value::Bool(attrs & ENUMERABLE != 0), d);
    rt.heap
        .add_prop(o, ck, Value::Bool(attrs & CONFIGURABLE != 0), d);
    Value::Object(o)
}

fn define_property(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let target = arg(args, 0);
    let Value::Object(o) = target else {
        return Err(rt.type_error("Object.defineProperty called on non-object"));
    };
    let k = rt.to_property_key(arg(args, 1))?;
    let d = to_descriptor(rt, arg(args, 2))?;
    if !rt.define_own(o, k, d)? {
        let n = rt.key_display(k);
        return Err(rt.type_error(&format!("Cannot redefine property: {n}")));
    }
    rt.heap.epoch = rt.heap.epoch.wrapping_add(1);
    Ok(target)
}

fn define_props_from(rt: &mut Runtime, o: ObjRef, props: Value) -> Result<(), Value> {
    let p = rt.to_object(props)?;
    let mut descs = Vec::new();
    for k in rt.own_keys_only_r(p)? {
        if let Some(dv) = rt.read_enumerable(p, k)? {
            descs.push((k, to_descriptor(rt, dv)?));
        }
    }
    for (k, d) in descs {
        if !rt.define_own(o, k, d)? {
            let n = rt.key_display(k);
            return Err(rt.type_error(&format!("Cannot redefine property: {n}")));
        }
    }
    rt.heap.epoch = rt.heap.epoch.wrapping_add(1);
    Ok(())
}

fn define_properties(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let target = arg(args, 0);
    let Value::Object(o) = target else {
        return Err(rt.type_error("Object.defineProperties called on non-object"));
    };
    define_props_from(rt, o, arg(args, 1))?;
    Ok(target)
}

fn get_own_property_names(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = rt.to_object(arg(args, 0))?;
    let mut ks = rt.own_keys_only_r(o)?;
    ks.retain(|k| !k.is_symbol());
    let vals: Vec<Value> = ks.into_iter().map(|k| rt.key_to_value(k)).collect();
    Ok(Value::Object(rt.alloc_array(vals)))
}

fn get_own_property_symbols(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = rt.to_object(arg(args, 0))?;
    let vals: Vec<Value> = rt
        .own_keys_only_r(o)?
        .into_iter()
        .filter_map(|k| match k {
            Key::Sym(s) => Some(Value::Symbol(s)),
            _ => None,
        })
        .collect();
    Ok(Value::Object(rt.alloc_array(vals)))
}

fn get_own_property_descriptor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = rt.to_object(arg(args, 0))?;
    let k = rt.to_property_key(arg(args, 1))?;
    if rt.is_private_key(k) {
        return Ok(Value::Undefined);
    }
    match rt.get_own_r(o, k)? {
        Some(p) => Ok(from_own(rt, p)),
        None => Ok(Value::Undefined),
    }
}

fn get_own_property_descriptors(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = rt.to_object(arg(args, 0))?;
    let op = rt.realm.object_proto;
    let r = new_plain(rt, op);
    for k in rt.own_keys_only_r(o)? {
        if let Some(p) = rt.get_own_r(o, k)? {
            let d = from_own(rt, p);
            rt.create_data_prop(r, k, d)?;
        }
    }
    Ok(Value::Object(r))
}

fn get_prototype_of(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let o = rt.to_object(arg(args, 0))?;
    Ok(rt.get_proto_r(o)?.map_or(Value::Null, Value::Object))
}

fn set_prototype_of(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let t = arg(args, 0);
    if t.is_nullish() {
        return Err(rt.type_error("Object.setPrototypeOf called on null or undefined"));
    }
    let p = arg(args, 1);
    if !matches!(p, Value::Object(_) | Value::Null) {
        let d = super::console::inspect(rt, p);
        return Err(rt.type_error(&format!(
            "Object prototype may only be an Object or null: {d}"
        )));
    }
    if let Value::Object(o) = t {
        if !set_proto(rt, o, p)? {
            return Err(rt.type_error("#<Object> is not extensible"));
        }
    }
    Ok(t)
}

/// SetIntegrityLevel de um Proxy: tudo passa pelas armadilhas.
fn set_integrity_proxy(rt: &mut Runtime, o: ObjRef, freeze: bool) -> Result<bool, Value> {
    if !rt.prevent_extensions_r(o)? {
        return Ok(false);
    }
    for k in rt.own_keys_only_r(o)? {
        let mut d = PropDesc {
            configurable: Some(false),
            ..PropDesc::default()
        };
        if freeze {
            match rt.get_own_r(o, k)? {
                Some(OwnProp::Data(..)) => d.writable = Some(false),
                Some(OwnProp::Accessor(..)) => {}
                None => continue,
            }
        }
        if !rt.define_own(o, k, d)? {
            let n = rt.key_display(k);
            return Err(rt.type_error(&format!("Cannot redefine property: {n}")));
        }
    }
    Ok(true)
}

/// Integridade: `freeze` = true congela; `false` só sela.
fn set_integrity(rt: &mut Runtime, o: ObjRef, freeze: bool) -> Result<(), Value> {
    if rt.is_proxy(o) {
        if set_integrity_proxy(rt, o, freeze)? {
            return Ok(());
        }
        return Err(rt.type_error("'preventExtensions' on proxy: trap returned falsish"));
    }
    if freeze && matches!(rt.heap.obj(o).kind, ObjKind::TypedArray(_)) && rt.typed_array_len(o) > 0
    {
        return Err(rt.type_error("Cannot freeze array buffer views with elements"));
    }
    let keys = rt.heap.own_keys(o);
    for (k, a) in keys {
        if let Some((PropLoc::Elem(_), _)) = rt.heap.find_own(o, k) {
            continue;
        }
        let mut na = a & !CONFIGURABLE;
        if freeze && a & ACCESSOR == 0 {
            na &= !WRITABLE;
        }
        if na != a {
            rt.heap.set_attrs(o, k, na);
        }
    }
    let ob = rt.heap.obj_mut(o);
    ob.set_extensible(false);
    ob.set_elems_sealed(true);
    if freeze {
        ob.set_elems_frozen(true);
    }
    rt.heap.epoch = rt.heap.epoch.wrapping_add(1);
    Ok(())
}

fn test_integrity(rt: &mut Runtime, o: ObjRef, frozen: bool) -> Result<bool, Value> {
    if rt.is_extensible_r(o)? {
        return Ok(false);
    }
    if rt.is_proxy(o) {
        for k in rt.own_keys_only_r(o)? {
            let fixed = match rt.get_own_r(o, k)? {
                Some(OwnProp::Data(_, a)) => {
                    a & CONFIGURABLE == 0 && (!frozen || a & WRITABLE == 0)
                }
                Some(OwnProp::Accessor(_, _, a)) => a & CONFIGURABLE == 0,
                None => true,
            };
            if !fixed {
                return Ok(false);
            }
        }
        return Ok(true);
    }
    Ok(rt
        .own_keys_attrs(o)
        .into_iter()
        .all(|(_, a)| a & CONFIGURABLE == 0 && (!frozen || a & ACCESSOR != 0 || a & WRITABLE == 0)))
}

fn freeze(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let v = arg(args, 0);
    if let Value::Object(o) = v {
        set_integrity(rt, o, true)?;
    }
    Ok(v)
}

fn seal(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let v = arg(args, 0);
    if let Value::Object(o) = v {
        set_integrity(rt, o, false)?;
    }
    Ok(v)
}

fn is_frozen(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(match arg(args, 0) {
        Value::Object(o) => test_integrity(rt, o, true)?,
        _ => true,
    }))
}

fn is_sealed(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(match arg(args, 0) {
        Value::Object(o) => test_integrity(rt, o, false)?,
        _ => true,
    }))
}

fn prevent_extensions(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let v = arg(args, 0);
    if let Value::Object(o) = v {
        if !rt.prevent_extensions_r(o)? {
            return Err(rt.type_error("Cannot prevent extensions"));
        }
    }
    Ok(v)
}

fn is_extensible(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(match arg(args, 0) {
        Value::Object(o) => rt.is_extensible_r(o)?,
        _ => false,
    }))
}

fn is(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(rt.same_value(arg(args, 0), arg(args, 1))))
}

fn from_entries(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let op = rt.realm.object_proto;
    let o = new_plain(rt, op);
    rt.for_each_item(arg(args, 0), |rt, it| {
        if !it.is_object() {
            let d = super::console::inspect(rt, it);
            return Err(rt.type_error(&format!("Iterator value {d} is not an entry object")));
        }
        let k = super::get_index(rt, it, 0)?;
        let v = super::get_index(rt, it, 1)?;
        let key = rt.to_property_key(k)?;
        rt.create_data_prop(o, key, v)
    })?;
    Ok(Value::Object(o))
}
