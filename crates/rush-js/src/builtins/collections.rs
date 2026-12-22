//! `Map`, `Set` (com os métodos de conjunto do ES2025), `WeakMap`,
//! `WeakSet`, `WeakRef`, `FinalizationRegistry` e `Map.groupBy` /
//! `Object.groupBy`.
//!
//! Map/Set guardam as entradas em ordem de inserção num `Vec` e um índice
//! `HashMap<MapKey, posição>`. Apagar deixa um buraco (`Empty`) para que
//! os iteradores vivos sigam corretos; a compactação só ocorre quando
//! nenhum iterador está ativo. As coleções fracas são tratadas pelo coletor
//! (efêmerons e limpeza de `FinalizationRegistry`).

use std::collections::HashMap;

use crate::heap::{
    FinCell, FinReg, IterKind, MapData, MapKey, NativeIter, ObjKind, Object, WeakKey, CONFIGURABLE,
};
use crate::value::{Key, ObjRef, Value};
use crate::vm::Runtime;

use super::{arg, constructor, getter, getter_sym, method, new_plain, require_callable, NResult};

pub(crate) const ITER_MAP: u8 = 3;
pub(crate) const ITER_SET: u8 = 4;

fn tag(rt: &mut Runtime, o: ObjRef, name: &str) {
    let tk = Key::Sym(rt.syms.to_string_tag);
    let v = rt.str_value(name);
    rt.define_data(o, tk, v, CONFIGURABLE);
}

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let species = rt.syms.species;
    let it_sym = rt.syms.iterator;

    // Map.
    let mp = new_plain(rt, op);
    rt.realm.map_proto = Some(mp);
    let mc = constructor(rt, "Map", map_ctor, 0, mp);
    getter_sym(rt, mc, species, "[Symbol.species]", return_this);
    method(rt, mc, "groupBy", map_group_by, 2);
    method(rt, mp, "get", map_get, 1);
    method(rt, mp, "set", map_set, 2);
    method(rt, mp, "has", map_has, 1);
    method(rt, mp, "delete", map_delete, 1);
    method(rt, mp, "clear", map_clear, 0);
    method(rt, mp, "forEach", map_for_each, 1);
    getter(rt, mp, "size", map_size);
    method(rt, mp, "keys", map_keys, 0);
    method(rt, mp, "values", map_values, 0);
    let entries = method(rt, mp, "entries", map_entries, 0);
    rt.define_data(
        mp,
        Key::Sym(it_sym),
        Value::Object(entries),
        crate::heap::HIDDEN,
    );
    tag(rt, mp, "Map");

    // Set.
    let sp = new_plain(rt, op);
    rt.realm.set_proto = Some(sp);
    let sc = constructor(rt, "Set", set_ctor, 0, sp);
    getter_sym(rt, sc, species, "[Symbol.species]", return_this);
    method(rt, sp, "add", set_add, 1);
    method(rt, sp, "has", map_has, 1);
    method(rt, sp, "delete", map_delete, 1);
    method(rt, sp, "clear", map_clear, 0);
    method(rt, sp, "forEach", set_for_each, 1);
    getter(rt, sp, "size", map_size);
    method(rt, sp, "entries", set_entries, 0);
    let values = method(rt, sp, "values", set_values, 0);
    let vk = super::key(rt, "keys");
    rt.define_data(sp, vk, Value::Object(values), crate::heap::HIDDEN);
    rt.define_data(
        sp,
        Key::Sym(it_sym),
        Value::Object(values),
        crate::heap::HIDDEN,
    );
    method(rt, sp, "union", set_union, 1);
    method(rt, sp, "intersection", set_intersection, 1);
    method(rt, sp, "difference", set_difference, 1);
    method(rt, sp, "symmetricDifference", set_symmetric_difference, 1);
    method(rt, sp, "isSubsetOf", set_is_subset_of, 1);
    method(rt, sp, "isSupersetOf", set_is_superset_of, 1);
    method(rt, sp, "isDisjointFrom", set_is_disjoint_from, 1);
    tag(rt, sp, "Set");

    // Iteradores.
    let ip = rt.realm.iterator_proto;
    let mip = new_plain(rt, ip);
    rt.realm.map_iter_proto = Some(mip);
    method(rt, mip, "next", map_iter_next, 0);
    tag(rt, mip, "Map Iterator");
    let sip = new_plain(rt, ip);
    rt.realm.set_iter_proto = Some(sip);
    method(rt, sip, "next", map_iter_next, 0);
    tag(rt, sip, "Set Iterator");

    // WeakMap / WeakSet.
    let wmp = new_plain(rt, op);
    rt.realm.weakmap_proto = Some(wmp);
    constructor(rt, "WeakMap", weakmap_ctor, 0, wmp);
    method(rt, wmp, "get", weak_get, 1);
    method(rt, wmp, "set", weak_set, 2);
    method(rt, wmp, "has", weak_has, 1);
    method(rt, wmp, "delete", weak_delete, 1);
    tag(rt, wmp, "WeakMap");
    let wsp = new_plain(rt, op);
    rt.realm.weakset_proto = Some(wsp);
    constructor(rt, "WeakSet", weakset_ctor, 0, wsp);
    method(rt, wsp, "add", weak_add, 1);
    method(rt, wsp, "has", weak_has, 1);
    method(rt, wsp, "delete", weak_delete, 1);
    tag(rt, wsp, "WeakSet");

    // WeakRef / FinalizationRegistry.
    let wrp = new_plain(rt, op);
    rt.realm.weakref_proto = Some(wrp);
    constructor(rt, "WeakRef", weakref_ctor, 1, wrp);
    method(rt, wrp, "deref", weakref_deref, 0);
    tag(rt, wrp, "WeakRef");
    let frp = new_plain(rt, op);
    rt.realm.finreg_proto = Some(frp);
    constructor(rt, "FinalizationRegistry", finreg_ctor, 1, frp);
    method(rt, frp, "register", finreg_register, 2);
    method(rt, frp, "unregister", finreg_unregister, 1);
    tag(rt, frp, "FinalizationRegistry");

    // Object.groupBy.
    if let Some(oc) = rt.realm.object_ctor {
        method(rt, oc, "groupBy", object_group_by, 2);
    }
}

fn return_this(_: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(this)
}

// --------------------------------------------------------------- chaves

/// Chave SameValueZero. `create`: interna strings (para inserir); sem
/// `create`, uma string nunca internada não pode estar no mapa.
fn map_key(rt: &mut Runtime, v: Value, create: bool) -> Option<(MapKey, Value)> {
    Some(match v {
        Value::Undefined | Value::Empty => (MapKey::Undef, Value::Undefined),
        Value::Null => (MapKey::Null, v),
        Value::Bool(b) => (MapKey::Bool(b), v),
        Value::Number(n) => {
            let n = if n == 0.0 { 0.0 } else { n };
            let bits = if n.is_nan() {
                f64::NAN.to_bits()
            } else {
                n.to_bits()
            };
            (MapKey::Num(bits), Value::Number(n))
        }
        Value::String(s) => {
            let r = if create {
                rt.heap.intern_ref(s)
            } else {
                rt.heap.find_interned(s)?
            };
            (MapKey::Str(r), Value::String(r))
        }
        Value::Symbol(s) => (MapKey::Sym(s), v),
        Value::Object(o) => (MapKey::Obj(o), v),
        Value::BigInt(b) => {
            let t = rt.heap.big(b).to_string_radix(10);
            (MapKey::Big(t.into_boxed_str()), v)
        }
    })
}

fn map_data(rt: &mut Runtime, this: Value, set: bool, name: &str) -> Result<ObjRef, Value> {
    if let Value::Object(o) = this {
        match rt.heap.obj(o).kind {
            ObjKind::Map(_) if !set => return Ok(o),
            ObjKind::Set(_) if set => return Ok(o),
            _ => {}
        }
    }
    let (cls, d) = if set { ("Set", "") } else { ("Map", "") };
    let desc = super::console::inspect(rt, this);
    Err(rt.type_error(&format!(
        "Method {cls}.prototype.{name} called on incompatible receiver {desc}{d}"
    )))
}

/// Map ou Set (para os métodos comuns).
fn any_data(rt: &mut Runtime, this: Value, name: &str) -> Result<ObjRef, Value> {
    if let Value::Object(o) = this {
        if matches!(rt.heap.obj(o).kind, ObjKind::Map(_) | ObjKind::Set(_)) {
            return Ok(o);
        }
    }
    let desc = super::console::inspect(rt, this);
    Err(rt.type_error(&format!(
        "Method Map.prototype.{name} called on incompatible receiver {desc}"
    )))
}

fn md(rt: &Runtime, o: ObjRef) -> &MapData {
    match &rt.heap.obj(o).kind {
        ObjKind::Map(m) | ObjKind::Set(m) => m,
        _ => unreachable!("não é Map/Set"),
    }
}

fn md_mut(rt: &mut Runtime, o: ObjRef) -> &mut MapData {
    match &mut rt.heap.obj_mut(o).kind {
        ObjKind::Map(m) | ObjKind::Set(m) => m,
        _ => unreachable!("não é Map/Set"),
    }
}

fn md_find(rt: &mut Runtime, o: ObjRef, k: Value) -> Option<usize> {
    let (mk, _) = map_key(rt, k, false)?;
    md(rt, o).index.get(&mk).map(|&i| i as usize)
}

pub(crate) fn md_insert(rt: &mut Runtime, o: ObjRef, k: Value, v: Value) {
    let Some((mk, kv)) = map_key(rt, k, true) else {
        return;
    };
    let m = md_mut(rt, o);
    if let Some(&i) = m.index.get(&mk) {
        m.entries[i as usize].1 = v;
        return;
    }
    let i = m.entries.len() as u32;
    m.entries.push((kv, v));
    m.index.insert(mk, i);
}

fn md_remove(rt: &mut Runtime, o: ObjRef, k: Value) -> bool {
    let Some((mk, _)) = map_key(rt, k, false) else {
        return false;
    };
    let m = md_mut(rt, o);
    match m.index.remove(&mk) {
        Some(i) => {
            m.entries[i as usize] = (Value::Empty, Value::Undefined);
            m.deleted += 1;
            m.compact_if_needed();
            true
        }
        None => false,
    }
}

fn new_map_obj(rt: &mut Runtime, proto: Option<ObjRef>, set: bool) -> ObjRef {
    let d = Box::<MapData>::default();
    let kind = if set {
        ObjKind::Set(d)
    } else {
        ObjKind::Map(d)
    };
    rt.alloc_obj(Object::new(proto, kind))
}

/// Entradas vivas (cópia) de um Map/Set.
pub(crate) fn live_entries(rt: &Runtime, o: ObjRef) -> Vec<(Value, Value)> {
    md(rt, o)
        .entries
        .iter()
        .filter(|(k, _)| !k.is_empty())
        .copied()
        .collect()
}

// ----------------------------------------------------------------- Map

fn map_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Err(rt.type_error("Constructor Map requires 'new'"));
    }
    let dp = rt.realm.map_proto;
    let proto = rt.proto_from_ctor(nt, dp)?;
    let m = new_map_obj(rt, proto, false);
    let it = arg(args, 0);
    if it.is_nullish() {
        return Ok(Value::Object(m));
    }
    let sk = super::key(rt, "set");
    let adder = rt.get_prop(Value::Object(m), sk)?;
    require_callable(rt, adder)?;
    rt.for_each_item(it, |rt, e| {
        if !e.is_object() {
            let d = super::console::inspect(rt, e);
            return Err(rt.type_error(&format!("Iterator value {d} is not an entry object")));
        }
        let k = super::get_index(rt, e, 0)?;
        let v = super::get_index(rt, e, 1)?;
        rt.call_function(adder, Value::Object(m), &[k, v])?;
        Ok(())
    })?;
    Ok(Value::Object(m))
}

fn map_get(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, false, "get")?;
    Ok(match md_find(rt, o, arg(args, 0)) {
        Some(i) => md(rt, o).entries[i].1,
        None => Value::Undefined,
    })
}

fn map_set(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, false, "set")?;
    md_insert(rt, o, arg(args, 0), arg(args, 1));
    Ok(this)
}

fn map_has(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = any_data(rt, this, "has")?;
    Ok(Value::Bool(md_find(rt, o, arg(args, 0)).is_some()))
}

fn map_delete(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = any_data(rt, this, "delete")?;
    Ok(Value::Bool(md_remove(rt, o, arg(args, 0))))
}

fn map_clear(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = any_data(rt, this, "clear")?;
    let m = md_mut(rt, o);
    m.index.clear();
    if m.iterating > 0 {
        for e in m.entries.iter_mut() {
            if !e.0.is_empty() {
                *e = (Value::Empty, Value::Undefined);
                m.deleted += 1;
            }
        }
    } else {
        m.entries.clear();
        m.deleted = 0;
    }
    Ok(Value::Undefined)
}

fn map_size(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = any_data(rt, this, "size")?;
    Ok(Value::Number(md(rt, o).live() as f64))
}

fn for_each(rt: &mut Runtime, this: Value, args: &[Value], set: bool) -> NResult {
    let o = map_data(rt, this, set, "forEach")?;
    let f = require_callable(rt, arg(args, 0))?;
    let this_arg = arg(args, 1);
    md_mut(rt, o).iterating += 1;
    let mut i = 0;
    let r = loop {
        let m = md(rt, o);
        if i >= m.entries.len() {
            break Ok(Value::Undefined);
        }
        let (k, v) = m.entries[i];
        i += 1;
        if k.is_empty() {
            continue;
        }
        let v = if set { k } else { v };
        if let Err(e) = rt.call_function(f, this_arg, &[v, k, this]) {
            break Err(e);
        }
    };
    let m = md_mut(rt, o);
    m.iterating = m.iterating.saturating_sub(1);
    r
}

fn map_for_each(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    for_each(rt, this, args, false)
}

fn set_for_each(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    for_each(rt, this, args, true)
}

fn make_iter(rt: &mut Runtime, o: ObjRef, kind: IterKind, set: bool) -> Value {
    md_mut(rt, o).iterating += 1;
    let (proto, tag) = if set {
        (rt.realm.set_iter_proto, ITER_SET)
    } else {
        (rt.realm.map_iter_proto, ITER_MAP)
    };
    Value::Object(rt.alloc_obj(Object::new(
        proto,
        ObjKind::NativeIter(Box::new(NativeIter {
            tag,
            kind,
            target: Value::Object(o),
            index: 0,
            done: false,
            extra: Vec::new(),
        })),
    )))
}

fn map_keys(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = map_data(rt, this, false, "keys")?;
    Ok(make_iter(rt, o, IterKind::Keys, false))
}

fn map_values(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = map_data(rt, this, false, "values")?;
    Ok(make_iter(rt, o, IterKind::Values, false))
}

fn map_entries(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = map_data(rt, this, false, "entries")?;
    Ok(make_iter(rt, o, IterKind::Entries, false))
}

fn set_values(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "values")?;
    Ok(make_iter(rt, o, IterKind::Keys, true))
}

fn set_entries(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "entries")?;
    Ok(make_iter(rt, o, IterKind::Entries, true))
}

/// Próximo item de um iterador de Map/Set (`None` no fim).
pub(crate) fn map_iter_step(rt: &mut Runtime, it: ObjRef) -> Option<Value> {
    let (target, mut index, kind, done, set) = match &rt.heap.obj(it).kind {
        ObjKind::NativeIter(n) if n.tag == ITER_MAP || n.tag == ITER_SET => {
            (n.target, n.index, n.kind, n.done, n.tag == ITER_SET)
        }
        _ => return None,
    };
    if done {
        return None;
    }
    let Value::Object(o) = target else {
        return None;
    };
    let found = loop {
        let m = md(rt, o);
        if index >= m.entries.len() {
            break None;
        }
        let e = m.entries[index];
        index += 1;
        if !e.0.is_empty() {
            break Some(e);
        }
    };
    if let ObjKind::NativeIter(n) = &mut rt.heap.obj_mut(it).kind {
        n.index = index;
        if found.is_none() {
            n.done = true;
        }
    }
    let Some((k, v)) = found else {
        let m = md_mut(rt, o);
        m.iterating = m.iterating.saturating_sub(1);
        return None;
    };
    Some(match kind {
        IterKind::Keys => k,
        IterKind::Values => v,
        IterKind::Entries => {
            let v = if set { k } else { v };
            Value::Object(rt.alloc_array(vec![k, v]))
        }
    })
}

fn map_iter_next(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let ok = matches!(this, Value::Object(o) if matches!(&rt.heap.obj(o).kind,
        ObjKind::NativeIter(n) if n.tag == ITER_MAP || n.tag == ITER_SET));
    if !ok {
        return Err(rt.type_error("next method called on incompatible receiver"));
    }
    let Value::Object(it) = this else {
        unreachable!()
    };
    match map_iter_step(rt, it) {
        Some(v) => Ok(rt.iter_result(v, false)),
        None => Ok(rt.iter_result(Value::Undefined, true)),
    }
}

// ----------------------------------------------------------------- Set

fn set_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Err(rt.type_error("Constructor Set requires 'new'"));
    }
    let dp = rt.realm.set_proto;
    let proto = rt.proto_from_ctor(nt, dp)?;
    let s = new_map_obj(rt, proto, true);
    let it = arg(args, 0);
    if it.is_nullish() {
        return Ok(Value::Object(s));
    }
    let ak = super::key(rt, "add");
    let adder = rt.get_prop(Value::Object(s), ak)?;
    require_callable(rt, adder)?;
    let intrinsic = rt
        .realm
        .set_proto
        .and_then(|p| crate::vm::props::get_data_quiet(rt, p, ak))
        .is_some_and(|f| f.same_ref(adder));
    rt.for_each_item(it, |rt, v| {
        if intrinsic {
            md_insert(rt, s, v, Value::Undefined);
        } else {
            rt.call_function(adder, Value::Object(s), &[v])?;
        }
        Ok(())
    })?;
    Ok(Value::Object(s))
}

fn set_add(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "add")?;
    let v = arg(args, 0);
    if md_find(rt, o, v).is_none() {
        md_insert(rt, o, v, Value::Undefined);
    }
    Ok(this)
}

/// GetSetRecord: (tamanho, has, keys).
fn set_record(rt: &mut Runtime, v: Value) -> Result<(f64, Value, Value), Value> {
    if !v.is_object() {
        return Err(rt.type_error("The argument must be set-like"));
    }
    let sk = super::key(rt, "size");
    let size = rt.get_prop(v, sk)?;
    let n = rt.to_number(size)?;
    if n.is_nan() {
        return Err(rt.type_error("The 'size' property must be a number"));
    }
    let n = n.trunc();
    if n < 0.0 {
        return Err(rt.range_error("The 'size' property must not be negative"));
    }
    let hk = super::key(rt, "has");
    let has = rt.get_prop(v, hk)?;
    if !rt.is_callable(has) {
        return Err(rt.type_error("The 'has' property must be a function"));
    }
    let kk = super::key(rt, "keys");
    let keys = rt.get_prop(v, kk)?;
    if !rt.is_callable(keys) {
        return Err(rt.type_error("The 'keys' property must be a function"));
    }
    Ok((n, has, keys))
}

fn other_has(rt: &mut Runtime, other: Value, has: Value, v: Value) -> Result<bool, Value> {
    let r = rt.call_function(has, other, &[v])?;
    Ok(rt.to_boolean(r))
}

/// Chaves do "set-like" (pelo método `keys`).
fn other_keys(rt: &mut Runtime, other: Value, keys: Value) -> Result<(Value, Value), Value> {
    let it = rt.call_function(keys, other, &[])?;
    if !it.is_object() {
        return Err(rt.type_error("keys() result is not an object"));
    }
    let nk = rt.atoms.next;
    let next = rt.get_prop(it, nk)?;
    Ok((it, next))
}

fn copy_set(rt: &mut Runtime, o: ObjRef) -> ObjRef {
    let p = rt.realm.set_proto;
    let n = new_map_obj(rt, p, true);
    for (k, _) in live_entries(rt, o) {
        md_insert(rt, n, k, Value::Undefined);
    }
    n
}

fn set_union(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "union")?;
    let other = arg(args, 0);
    let (_, _, keys) = set_record(rt, other)?;
    let (it, next) = other_keys(rt, other, keys)?;
    let r = copy_set(rt, o);
    while let Some(v) = rt.iter_step(it, next)? {
        let v = if matches!(v, Value::Number(n) if n == 0.0) {
            Value::Number(0.0)
        } else {
            v
        };
        md_insert(rt, r, v, Value::Undefined);
    }
    Ok(Value::Object(r))
}

fn set_intersection(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "intersection")?;
    let other = arg(args, 0);
    let (size, has, keys) = set_record(rt, other)?;
    let p = rt.realm.set_proto;
    let r = new_map_obj(rt, p, true);
    if (md(rt, o).live() as f64) <= size {
        for (k, _) in live_entries(rt, o) {
            if other_has(rt, other, has, k)? {
                md_insert(rt, r, k, Value::Undefined);
            }
        }
    } else {
        let (it, next) = other_keys(rt, other, keys)?;
        while let Some(v) = rt.iter_step(it, next)? {
            if md_find(rt, o, v).is_some() {
                md_insert(rt, r, v, Value::Undefined);
            }
        }
    }
    Ok(Value::Object(r))
}

fn set_difference(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "difference")?;
    let other = arg(args, 0);
    let (size, has, keys) = set_record(rt, other)?;
    let r = copy_set(rt, o);
    if (md(rt, o).live() as f64) <= size {
        for (k, _) in live_entries(rt, o) {
            if other_has(rt, other, has, k)? {
                md_remove(rt, r, k);
            }
        }
    } else {
        let (it, next) = other_keys(rt, other, keys)?;
        while let Some(v) = rt.iter_step(it, next)? {
            md_remove(rt, r, v);
        }
    }
    Ok(Value::Object(r))
}

fn set_symmetric_difference(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "symmetricDifference")?;
    let other = arg(args, 0);
    let (_, _, keys) = set_record(rt, other)?;
    let (it, next) = other_keys(rt, other, keys)?;
    let r = copy_set(rt, o);
    while let Some(v) = rt.iter_step(it, next)? {
        if md_find(rt, o, v).is_some() {
            md_remove(rt, r, v);
        } else {
            md_insert(rt, r, v, Value::Undefined);
        }
    }
    Ok(Value::Object(r))
}

fn set_is_subset_of(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "isSubsetOf")?;
    let other = arg(args, 0);
    let (size, has, _) = set_record(rt, other)?;
    if md(rt, o).live() as f64 > size {
        return Ok(Value::Bool(false));
    }
    for (k, _) in live_entries(rt, o) {
        if !other_has(rt, other, has, k)? {
            return Ok(Value::Bool(false));
        }
    }
    Ok(Value::Bool(true))
}

fn set_is_superset_of(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "isSupersetOf")?;
    let other = arg(args, 0);
    let (size, _, keys) = set_record(rt, other)?;
    if (md(rt, o).live() as f64) < size {
        return Ok(Value::Bool(false));
    }
    let (it, next) = other_keys(rt, other, keys)?;
    while let Some(v) = rt.iter_step(it, next)? {
        if md_find(rt, o, v).is_none() {
            let _ = rt.iter_close(it);
            return Ok(Value::Bool(false));
        }
    }
    Ok(Value::Bool(true))
}

fn set_is_disjoint_from(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = map_data(rt, this, true, "isDisjointFrom")?;
    let other = arg(args, 0);
    let (size, has, keys) = set_record(rt, other)?;
    if (md(rt, o).live() as f64) <= size {
        for (k, _) in live_entries(rt, o) {
            if other_has(rt, other, has, k)? {
                return Ok(Value::Bool(false));
            }
        }
    } else {
        let (it, next) = other_keys(rt, other, keys)?;
        while let Some(v) = rt.iter_step(it, next)? {
            if md_find(rt, o, v).is_some() {
                let _ = rt.iter_close(it);
                return Ok(Value::Bool(false));
            }
        }
    }
    Ok(Value::Bool(true))
}

// ------------------------------------------------------------- groupBy

fn group_by(
    rt: &mut Runtime,
    args: &[Value],
    property_keys: bool,
) -> Result<Vec<(Value, Vec<Value>)>, Value> {
    let items = arg(args, 0);
    if items.is_nullish() {
        return Err(rt.type_error("groupBy called on null or undefined"));
    }
    let f = require_callable(rt, arg(args, 1))?;
    let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
    let mut index: HashMap<MapKey, usize> = HashMap::new();
    let mut i = 0;
    // Os itens e as chaves só estão em `groups`: sem esta raiz, o próximo
    // passo do iterador poderia coletá-los.
    let held = rt.alloc_array(Vec::new());
    rt.for_each_item(items, |rt, v| {
        let k = rt.call_function(f, Value::Undefined, &[v, Value::Number(i as f64)])?;
        i += 1;
        let k = if property_keys {
            let pk = rt.to_property_key(k)?;
            rt.key_to_value(pk)
        } else {
            k
        };
        let Some((mk, kv)) = map_key(rt, k, true) else {
            return Ok(());
        };
        rt.heap.obj_mut(held).elements_mut().push(v);
        rt.heap.obj_mut(held).elements_mut().push(kv);
        match index.get(&mk) {
            Some(&g) => groups[g].1.push(v),
            None => {
                index.insert(mk, groups.len());
                groups.push((kv, vec![v]));
            }
        }
        Ok(())
    })?;
    // As listas seguem vivas até o fim da função nativa que chamou.
    rt.root_if_native(Value::Object(held));
    Ok(groups)
}

fn object_group_by(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let groups = group_by(rt, args, true)?;
    let o = new_plain(rt, None);
    for (k, vals) in groups {
        let a = rt.alloc_array(vals);
        let pk = rt.to_property_key(k)?;
        rt.define_data(o, pk, Value::Object(a), crate::heap::DEFAULT_ATTRS);
    }
    Ok(Value::Object(o))
}

fn map_group_by(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let groups = group_by(rt, args, false)?;
    let p = rt.realm.map_proto;
    let m = new_map_obj(rt, p, false);
    for (k, vals) in groups {
        let a = rt.alloc_array(vals);
        md_insert(rt, m, k, Value::Object(a));
    }
    Ok(Value::Object(m))
}

// ------------------------------------------------------------- fracos

/// CanBeHeldWeakly: objetos e símbolos não registrados.
fn weak_key(rt: &Runtime, v: Value) -> Option<WeakKey> {
    match v {
        Value::Object(o) => Some(WeakKey::Obj(o)),
        Value::Symbol(s) if !rt.symbol_registry.iter().any(|&(_, r)| r == s) => {
            Some(WeakKey::Sym(s))
        }
        _ => None,
    }
}

fn weak_ctor(rt: &mut Runtime, args: &[Value], set: bool) -> NResult {
    let nt = rt.native_new_target;
    let name = if set { "WeakSet" } else { "WeakMap" };
    if nt.is_undefined() {
        return Err(rt.type_error(&format!("Constructor {name} requires 'new'")));
    }
    let dp = if set {
        rt.realm.weakset_proto
    } else {
        rt.realm.weakmap_proto
    };
    let proto = rt.proto_from_ctor(nt, dp)?;
    let d = Box::default();
    let kind = if set {
        ObjKind::WeakSet(d)
    } else {
        ObjKind::WeakMap(d)
    };
    let o = rt.alloc_obj(Object::new(proto, kind));
    let it = arg(args, 0);
    if it.is_nullish() {
        return Ok(Value::Object(o));
    }
    let ak = super::key(rt, if set { "add" } else { "set" });
    let adder = rt.get_prop(Value::Object(o), ak)?;
    require_callable(rt, adder)?;
    rt.for_each_item(it, |rt, e| {
        if set {
            rt.call_function(adder, Value::Object(o), &[e])?;
        } else {
            if !e.is_object() {
                return Err(rt.type_error("Iterator value is not an entry object"));
            }
            let k = super::get_index(rt, e, 0)?;
            let v = super::get_index(rt, e, 1)?;
            rt.call_function(adder, Value::Object(o), &[k, v])?;
        }
        Ok(())
    })?;
    Ok(Value::Object(o))
}

fn weakmap_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    weak_ctor(rt, args, false)
}

fn weakset_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    weak_ctor(rt, args, true)
}

type WeakTable = HashMap<WeakKey, Value, crate::lexer::FastBuild>;

fn weak_table<'a>(
    rt: &'a mut Runtime,
    this: Value,
    set: Option<bool>,
    name: &str,
) -> Result<&'a mut WeakTable, Value> {
    let ok = match this {
        Value::Object(o) => match rt.heap.obj(o).kind {
            ObjKind::WeakMap(_) => set != Some(true),
            ObjKind::WeakSet(_) => set != Some(false),
            _ => false,
        },
        _ => false,
    };
    if !ok {
        let cls = if set == Some(true) {
            "WeakSet"
        } else {
            "WeakMap"
        };
        return Err(rt.type_error(&format!(
            "Method {cls}.prototype.{name} called on incompatible receiver"
        )));
    }
    let Value::Object(o) = this else {
        unreachable!()
    };
    match &mut rt.heap.obj_mut(o).kind {
        ObjKind::WeakMap(m) | ObjKind::WeakSet(m) => Ok(m),
        _ => unreachable!(),
    }
}

fn weak_get(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let k = weak_key(rt, arg(args, 0));
    let t = weak_table(rt, this, Some(false), "get")?;
    Ok(k.and_then(|k| t.get(&k).copied())
        .unwrap_or(Value::Undefined))
}

fn weak_set(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    weak_table(rt, this, Some(false), "set")?;
    let Some(k) = weak_key(rt, arg(args, 0)) else {
        let d = super::console::inspect(rt, arg(args, 0));
        return Err(rt.type_error(&format!("Invalid value used as weak map key: {d}")));
    };
    let t = weak_table(rt, this, Some(false), "set")?;
    t.insert(k, arg(args, 1));
    Ok(this)
}

fn weak_add(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    weak_table(rt, this, Some(true), "add")?;
    let Some(k) = weak_key(rt, arg(args, 0)) else {
        let d = super::console::inspect(rt, arg(args, 0));
        return Err(rt.type_error(&format!("Invalid value used in weak set: {d}")));
    };
    let t = weak_table(rt, this, Some(true), "add")?;
    t.insert(k, Value::Undefined);
    Ok(this)
}

fn weak_has(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let k = weak_key(rt, arg(args, 0));
    let t = weak_table(rt, this, None, "has")?;
    Ok(Value::Bool(k.is_some_and(|k| t.contains_key(&k))))
}

fn weak_delete(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let k = weak_key(rt, arg(args, 0));
    let t = weak_table(rt, this, None, "delete")?;
    Ok(Value::Bool(k.is_some_and(|k| t.remove(&k).is_some())))
}

fn weakref_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Err(rt.type_error("Constructor WeakRef requires 'new'"));
    }
    let t = arg(args, 0);
    let Some(k) = weak_key(rt, t) else {
        return Err(rt.type_error("WeakRef: invalid target"));
    };
    let dp = rt.realm.weakref_proto;
    let proto = rt.proto_from_ctor(nt, dp)?;
    Ok(Value::Object(
        rt.alloc_obj(Object::new(proto, ObjKind::WeakRef(Some(k)))),
    ))
}

fn weakref_deref(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    if let Value::Object(o) = this {
        if let ObjKind::WeakRef(k) = rt.heap.obj(o).kind {
            let v = match k {
                Some(WeakKey::Obj(x)) => Value::Object(x),
                Some(WeakKey::Sym(s)) => Value::Symbol(s),
                None => Value::Undefined,
            };
            // O alvo fica vivo até o fim do job atual (KeepDuringJob).
            if !v.is_undefined() {
                rt.kept_alive.push(v);
            }
            return Ok(v);
        }
    }
    Err(rt.type_error("WeakRef.prototype.deref called on incompatible receiver"))
}

fn finreg_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Err(rt.type_error("Constructor FinalizationRegistry requires 'new'"));
    }
    let cb = arg(args, 0);
    if !rt.is_callable(cb) {
        return Err(rt.type_error("FinalizationRegistry: cleanup must be callable"));
    }
    let dp = rt.realm.finreg_proto;
    let proto = rt.proto_from_ctor(nt, dp)?;
    let o = rt.alloc_obj(Object::new(
        proto,
        ObjKind::FinReg(Box::new(FinReg {
            callback: cb,
            cells: Vec::new(),
        })),
    ));
    Ok(Value::Object(o))
}

fn this_finreg(rt: &mut Runtime, this: Value) -> Result<ObjRef, Value> {
    if let Value::Object(o) = this {
        if matches!(rt.heap.obj(o).kind, ObjKind::FinReg(_)) {
            return Ok(o);
        }
    }
    Err(rt.type_error("FinalizationRegistry method called on incompatible receiver"))
}

fn finreg_register(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_finreg(rt, this)?;
    let (target, held, token) = (arg(args, 0), arg(args, 1), arg(args, 2));
    let Some(t) = weak_key(rt, target) else {
        return Err(rt.type_error("FinalizationRegistry.prototype.register: invalid target"));
    };
    if rt.same_value(target, held) {
        return Err(rt.type_error(
            "FinalizationRegistry.prototype.register: target and holdings must not be same",
        ));
    }
    let tok = if token.is_undefined() {
        None
    } else {
        match weak_key(rt, token) {
            Some(k) => Some(k),
            None => {
                return Err(rt.type_error(
                    "FinalizationRegistry.prototype.register: invalid unregister token",
                ))
            }
        }
    };
    if let ObjKind::FinReg(f) = &mut rt.heap.obj_mut(o).kind {
        f.cells.push(FinCell {
            target: Some(t),
            held,
            token: tok,
        });
    }
    Ok(Value::Undefined)
}

fn finreg_unregister(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_finreg(rt, this)?;
    let Some(tok) = weak_key(rt, arg(args, 0)) else {
        return Err(rt.type_error("Invalid unregisterToken"));
    };
    let mut removed = false;
    if let ObjKind::FinReg(f) = &mut rt.heap.obj_mut(o).kind {
        f.cells.retain(|c| {
            if c.token == Some(tok) {
                removed = true;
                false
            } else {
                true
            }
        });
    }
    Ok(Value::Bool(removed))
}
