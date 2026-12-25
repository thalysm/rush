//! `Array`, `Array.prototype` e o iterador de arrays.
//!
//! Os métodos seguem o algoritmo genérico (funcionam em array-likes), com
//! atalhos para arrays densos de verdade.

use crate::heap::{IterKind, ObjKind, Object, CONFIGURABLE};
use crate::value::{Key, ObjRef, Value};
use crate::vm::Runtime;

use super::{
    arg, constructor, get_index, index_key, length_of, method, new_plain, relative_index,
    require_callable, sym_method, NResult,
};

/// Maior array suportado (elementos densos).
const MAX_LEN: usize = 1 << 26;

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let ap = rt.heap.alloc_object(Object::new(op, ObjKind::Array));
    rt.realm.array_proto = Some(ap);
    let c = constructor(rt, "Array", array_ctor, 1, ap);
    rt.realm.array_ctor = Some(c);
    let sp = rt.syms.species;
    super::getter_sym(rt, c, sp, "[Symbol.species]", species_getter);
    method(rt, c, "isArray", is_array, 1);
    method(rt, c, "of", of, 0);
    method(rt, c, "from", from, 1);
    method(rt, c, "fromAsync", from_async, 1);

    method(rt, ap, "push", push, 1);
    method(rt, ap, "pop", pop, 0);
    method(rt, ap, "shift", shift, 0);
    method(rt, ap, "unshift", unshift, 1);
    method(rt, ap, "slice", slice, 2);
    method(rt, ap, "splice", splice, 2);
    method(rt, ap, "concat", concat, 1);
    method(rt, ap, "join", join, 1);
    method(rt, ap, "toString", to_string, 0);
    method(rt, ap, "toLocaleString", to_locale_string, 0);
    method(rt, ap, "indexOf", index_of, 1);
    method(rt, ap, "lastIndexOf", last_index_of, 1);
    method(rt, ap, "includes", includes, 1);
    method(rt, ap, "map", map, 1);
    method(rt, ap, "filter", filter, 1);
    method(rt, ap, "forEach", for_each, 1);
    method(rt, ap, "reduce", reduce, 1);
    method(rt, ap, "reduceRight", reduce_right, 1);
    method(rt, ap, "some", some, 1);
    method(rt, ap, "every", every, 1);
    method(rt, ap, "find", find, 1);
    method(rt, ap, "findIndex", find_index, 1);
    method(rt, ap, "findLast", find_last, 1);
    method(rt, ap, "findLastIndex", find_last_index, 1);
    method(rt, ap, "sort", sort, 1);
    method(rt, ap, "reverse", reverse, 0);
    method(rt, ap, "fill", fill, 1);
    method(rt, ap, "flat", flat, 0);
    method(rt, ap, "flatMap", flat_map, 1);
    method(rt, ap, "at", at, 1);
    method(rt, ap, "copyWithin", copy_within, 2);
    method(rt, ap, "toReversed", to_reversed, 0);
    method(rt, ap, "toSorted", to_sorted, 1);
    method(rt, ap, "toSpliced", to_spliced, 2);
    method(rt, ap, "with", with, 2);

    // Array.prototype[@@unscopables]: nomes escondidos de `with`.
    let u = super::new_plain(rt, None);
    for name in [
        "at",
        "copyWithin",
        "entries",
        "fill",
        "find",
        "findIndex",
        "findLast",
        "findLastIndex",
        "flat",
        "flatMap",
        "includes",
        "keys",
        "toReversed",
        "toSorted",
        "toSpliced",
        "values",
    ] {
        let k = super::key(rt, name);
        rt.define_data(u, k, Value::Bool(true), crate::heap::DEFAULT_ATTRS);
    }
    let uk = Key::Sym(rt.syms.unscopables);
    rt.define_data(ap, uk, Value::Object(u), crate::heap::CONFIGURABLE);
    method(rt, ap, "keys", keys, 0);
    method(rt, ap, "entries", entries, 0);
    let values_fn = method(rt, ap, "values", values, 0);
    rt.realm.array_values = Some(values_fn);
    let ik = Key::Sym(rt.syms.iterator);
    rt.define_data(ap, ik, Value::Object(values_fn), crate::heap::HIDDEN);

    // %IteratorPrototype% e %ArrayIteratorPrototype%.
    let ip = new_plain(rt, op);
    rt.realm.iterator_proto = Some(ip);
    let it = rt.syms.iterator;
    sym_method(rt, ip, it, "[Symbol.iterator]", return_this, 0);
    let aip = new_plain(rt, Some(ip));
    rt.realm.array_iter_proto = Some(aip);
    let next = method(rt, aip, "next", array_iter_next, 0);
    rt.realm.array_iter_next = Some(next);
    let tag = Key::Sym(rt.syms.to_string_tag);
    let tv = rt.heap.intern_pinned("Array Iterator");
    rt.define_data(aip, tag, Value::String(tv), CONFIGURABLE);
}

fn return_this(_: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(this)
}

/// `{ value, done }`.
pub(crate) fn iter_result(rt: &mut Runtime, v: Value, done: bool) -> Value {
    let op = rt.realm.object_proto;
    let o = new_plain(rt, op);
    let (vk, dk) = (rt.atoms.value, rt.atoms.done);
    let d = crate::heap::DEFAULT_ATTRS;
    rt.heap.add_prop(o, vk, v, d);
    rt.heap.add_prop(o, dk, Value::Bool(done), d);
    Value::Object(o)
}

fn array_iter_next(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let Value::Object(o) = this else {
        return Err(rt.type_error("next method called on incompatible receiver"));
    };
    if !matches!(rt.heap.obj(o).kind, ObjKind::ArrayIter(_)) {
        return Err(rt.type_error("next method called on incompatible receiver"));
    }
    match rt.array_iter_step(o)? {
        Some(v) => Ok(iter_result(rt, v, false)),
        None => Ok(iter_result(rt, Value::Undefined, true)),
    }
}

// ----------------------------------------------------------- utilidades

fn this_obj(rt: &mut Runtime, this: Value) -> Result<ObjRef, Value> {
    rt.to_object(this)
}

/// Array denso e extensível em que dá para mexer direto nos elementos.
fn fast_array(rt: &Runtime, o: ObjRef) -> bool {
    let ob = rt.heap.obj(o);
    ob.is_array() && ob.extensible() && !ob.elems_frozen() && !ob.elems_sealed()
}

fn set_index(rt: &mut Runtime, o: ObjRef, i: usize, v: Value) -> Result<(), Value> {
    let k = index_key(rt, i);
    rt.set_prop(Value::Object(o), k, v, true)
}

fn set_len(rt: &mut Runtime, o: ObjRef, n: usize) -> Result<(), Value> {
    let lk = rt.atoms.length;
    rt.set_prop(Value::Object(o), lk, Value::Number(n as f64), true)
}

/// `get Array[Symbol.species]`: devolve o próprio `this`.
fn species_getter(_: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(this)
}

/// ArraySpeciesCreate(o, n). `None`: o resultado é um Array comum deste
/// realm, e os caminhos rápidos valem; `Some(a)`: objeto feito pelo
/// `constructor[Symbol.species]` de `o`, que se preenche com `put`.
fn species_create(rt: &mut Runtime, o: ObjRef, n: usize) -> Result<Option<Value>, Value> {
    if !rt.is_array_r(Value::Object(o))? {
        return Ok(None);
    }
    let ck = rt.atoms.constructor;
    let mut c = rt.get_prop(Value::Object(o), ck)?;
    if let Value::Object(co) = c {
        // `Array` de outro realm (um iframe): o resultado é um Array deste,
        // sem consultar `Symbol.species`.
        if Some(co) != rt.realm.array_ctor {
            if let ObjKind::Native(nf) = &rt.heap.obj(co).kind {
                if nf.f as usize == array_ctor as crate::heap::NativeFn as usize {
                    return Ok(None);
                }
            }
        }
    }
    if c.is_object() {
        let sk = Key::Sym(rt.syms.species);
        c = rt.get_prop(c, sk)?;
        if matches!(c, Value::Null) {
            c = Value::Undefined;
        }
    }
    if c.is_undefined() {
        return Ok(None);
    }
    if let Value::Object(co) = c {
        if Some(co) == rt.realm.array_ctor {
            return Ok(None);
        }
    }
    if !rt.is_constructor(c) {
        return Err(rt.type_error("object.constructor[Symbol.species] is not a constructor"));
    }
    let a = rt.construct_with(c, &[Value::Number(n as f64)], c)?;
    Ok(Some(rt.temp_root(a)))
}

/// CreateDataPropertyOrThrow(a, i, v).
fn put(rt: &mut Runtime, a: Value, i: usize, v: Value) -> Result<(), Value> {
    let Value::Object(ao) = a else {
        return Err(rt.type_error("Cannot add property to a non-object"));
    };
    let k = index_key(rt, i);
    rt.create_data_prop(ao, k, v)
}

/// Set(a, "length", n, true) num resultado de `species_create`.
fn put_len(rt: &mut Runtime, a: Value, n: usize) -> Result<(), Value> {
    let lk = rt.atoms.length;
    rt.set_prop(a, lk, Value::Number(n as f64), true)
}

fn has_index(rt: &mut Runtime, o: ObjRef, i: usize) -> bool {
    if let Some(v) = rt.heap.obj(o).elements().get(i) {
        if !v.is_empty() {
            return true;
        }
    }
    let k = index_key(rt, i);
    rt.has_property(o, k)
}

fn delete_index(rt: &mut Runtime, o: ObjRef, i: usize) -> Result<(), Value> {
    let k = index_key(rt, i);
    if !rt.delete_prop(o, k) {
        return Err(rt.type_error(&format!("Cannot delete property '{i}' of [object Array]")));
    }
    Ok(())
}

/// ArraySpeciesCreate simplificado: sempre um Array comum.
fn new_array(rt: &mut Runtime, items: Vec<Value>) -> ObjRef {
    rt.alloc_array(items)
}

fn check_len(rt: &mut Runtime, n: usize) -> Result<(), Value> {
    if n > MAX_LEN {
        return Err(rt.range_error("Invalid array length"));
    }
    Ok(())
}

// ---------------------------------------------------------- construtor

fn array_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let nt = rt.native_new_target;
    let ap = rt.realm.array_proto;
    let proto = if nt.is_undefined() {
        ap
    } else {
        rt.proto_from_ctor(nt, ap)?
    };
    let items = if args.len() == 1 {
        if let Value::Number(n) = args[0] {
            let len = crate::numconv::to_uint32(n);
            if len as f64 != n {
                return Err(rt.range_error("Invalid array length"));
            }
            check_len(rt, len as usize)?;
            vec![Value::Empty; len as usize]
        } else {
            vec![args[0]]
        }
    } else {
        args.to_vec()
    };
    let o = Object::with_elements(proto, ObjKind::Array, items);
    Ok(Value::Object(rt.alloc_obj(o)))
}

fn is_array(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(rt.is_array_r(arg(args, 0))?))
}

/// O construtor que `Array.of` e `Array.from` usam: `this`, se é um. `None`:
/// o `Array` deste realm.
fn maker(rt: &Runtime, this: Value) -> Option<Value> {
    let plain = matches!(this, Value::Object(o) if Some(o) == rt.realm.array_ctor);
    (!plain && rt.is_constructor(this)).then_some(this)
}

/// Um resultado novo para `put` e `put_len`, enraizado até o chamador soltar.
fn made(rt: &mut Runtime, ctor: Option<Value>, len: Option<usize>) -> Result<Value, Value> {
    let a = match ctor {
        Some(c) => {
            let n = len.map(|n| Value::Number(n as f64));
            rt.construct_with(c, n.as_slice(), c)?
        }
        None => Value::Object(new_array(rt, Vec::new())),
    };
    Ok(rt.temp_root(a))
}

fn of(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let Some(c) = maker(rt, this) else {
        return Ok(Value::Object(new_array(rt, args.to_vec())));
    };
    let a = made(rt, Some(c), Some(args.len()))?;
    for (i, &v) in args.iter().enumerate() {
        put(rt, a, i, v)?;
    }
    put_len(rt, a, args.len())?;
    Ok(a)
}

fn from(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let src = arg(args, 0);
    let mapf = arg(args, 1);
    let this_arg = arg(args, 2);
    if !mapf.is_undefined() {
        require_callable(rt, mapf)?;
    }
    if src.is_nullish() {
        let d = super::console::inspect(rt, src);
        return Err(rt.type_error(&format!("{d} is not iterable")));
    }
    let ctor = maker(rt, this);
    let ik = Key::Sym(rt.syms.iterator);
    let iter_fn = rt.get_prop(src, ik)?;
    let listed = !iter_fn.is_nullish();
    // O caso comum: um Array deste realm, sem função.
    if listed && mapf.is_undefined() && ctor.is_none() {
        let items = rt.iterate_to_vec(src)?;
        return Ok(Value::Object(new_array(rt, items)));
    }
    let mut i = 0;
    let mut add = |rt: &mut Runtime, a: Value, x: Value| -> Result<(), Value> {
        let x = if mapf.is_undefined() {
            x
        } else {
            let r = rt.call_function(mapf, this_arg, &[x, Value::Number(i as f64)])?;
            rt.temp_root(r)
        };
        put(rt, a, i, x)?;
        i += 1;
        Ok(())
    };
    if listed {
        let a = made(rt, ctor, None)?;
        // Um erro no meio fecha o iterador.
        rt.for_each_item(src, |rt, x| add(rt, a, x))?;
        put_len(rt, a, i)?;
        return Ok(a);
    }
    let n = length_of(rt, src)?;
    if ctor.is_none() {
        check_len(rt, n)?;
    }
    let a = made(rt, ctor, Some(n))?;
    let mark = rt.temp_roots.len();
    for k in 0..n {
        let x = get_index(rt, src, k)?;
        rt.temp_root(x);
        add(rt, a, x)?;
        rt.temp_roots.truncate(mark);
    }
    put_len(rt, a, n)?;
    Ok(a)
}

// --------------------------------------------------- pilha e fila

fn push(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    if fast_array(rt, o) {
        let ob = rt.heap.obj_mut(o);
        if ob.elements().len() + args.len() <= MAX_LEN {
            ob.elements_mut().extend(args.iter().copied());
            return Ok(Value::Number(ob.elements().len() as f64));
        }
    }
    let mut n = length_of(rt, Value::Object(o))?;
    for &v in args {
        set_index(rt, o, n, v)?;
        n += 1;
    }
    set_len(rt, o, n)?;
    Ok(Value::Number(n as f64))
}

fn pop(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    if fast_array(rt, o) {
        let v = rt.heap.obj_mut(o).elements_mut().pop();
        return Ok(match v {
            Some(v) if !v.is_empty() => v,
            _ => Value::Undefined,
        });
    }
    let n = length_of(rt, Value::Object(o))?;
    if n == 0 {
        set_len(rt, o, 0)?;
        return Ok(Value::Undefined);
    }
    let v = get_index(rt, Value::Object(o), n - 1)?;
    delete_index(rt, o, n - 1)?;
    set_len(rt, o, n - 1)?;
    Ok(v)
}

fn shift(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    if fast_array(rt, o) {
        let ob = rt.heap.obj_mut(o);
        if ob.elements().is_empty() {
            return Ok(Value::Undefined);
        }
        let v = ob.elements_mut().remove(0);
        return Ok(if v.is_empty() { Value::Undefined } else { v });
    }
    let n = length_of(rt, Value::Object(o))?;
    if n == 0 {
        set_len(rt, o, 0)?;
        return Ok(Value::Undefined);
    }
    let first = get_index(rt, Value::Object(o), 0)?;
    for i in 1..n {
        if has_index(rt, o, i) {
            let v = get_index(rt, Value::Object(o), i)?;
            set_index(rt, o, i - 1, v)?;
        } else {
            delete_index(rt, o, i - 1)?;
        }
    }
    delete_index(rt, o, n - 1)?;
    set_len(rt, o, n - 1)?;
    Ok(first)
}

fn unshift(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    if fast_array(rt, o) {
        let ob = rt.heap.obj_mut(o);
        if ob.elements().len() + args.len() <= MAX_LEN {
            ob.elements_mut().splice(0..0, args.iter().copied());
            return Ok(Value::Number(ob.elements().len() as f64));
        }
    }
    let n = length_of(rt, Value::Object(o))?;
    let k = args.len();
    if k > 0 {
        for i in (0..n).rev() {
            if has_index(rt, o, i) {
                let v = get_index(rt, Value::Object(o), i)?;
                set_index(rt, o, i + k, v)?;
            } else {
                delete_index(rt, o, i + k)?;
            }
        }
        for (j, &v) in args.iter().enumerate() {
            set_index(rt, o, j, v)?;
        }
    }
    set_len(rt, o, n + k)?;
    Ok(Value::Number((n + k) as f64))
}

// ----------------------------------------------------- cópias e cortes

fn slice(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let start = relative_index(rt, arg(args, 0), n, 0)?;
    let end = relative_index(rt, arg(args, 1), n, n)?;
    if let Some(a) = species_create(rt, o, end.saturating_sub(start))? {
        let mut j = 0;
        for i in start..end.max(start) {
            if has_index(rt, o, i) {
                let v = get_index(rt, Value::Object(o), i)?;
                put(rt, a, j, v)?;
            }
            j += 1;
        }
        put_len(rt, a, j)?;
        return Ok(a);
    }
    if rt.heap.obj(o).is_array() {
        let els = rt.heap.obj(o).elements();
        let e = end.min(els.len());
        let items = if start < e {
            els.slice(start, e)
        } else {
            Vec::new()
        };
        if items.iter().all(|v| !v.is_empty()) {
            return Ok(Value::Object(new_array(rt, items)));
        }
    }
    if end.saturating_sub(start) > u32::MAX as usize {
        return Err(rt.range_error("Invalid array length"));
    }
    let a = new_array(rt, Vec::new());
    let mut j = 0;
    for i in start..end.max(start) {
        if has_index(rt, o, i) {
            let v = get_index(rt, Value::Object(o), i)?;
            rt.heap.obj_mut(a).elements_mut().resize(j, Value::Empty);
            rt.heap.obj_mut(a).elements_mut().push(v);
        }
        j += 1;
    }
    rt.heap.obj_mut(a).elements_mut().resize(j, Value::Empty);
    Ok(Value::Object(a))
}

fn splice(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let start = relative_index(rt, arg(args, 0), n, 0)?;
    let del = match args.len() {
        0 => 0,
        1 => n - start,
        _ => {
            let d = rt.to_integer(args[1])?;
            (d.max(0.0) as usize).min(n - start)
        }
    };
    let items: &[Value] = if args.len() > 2 { &args[2..] } else { &[] };
    check_len(rt, n - del + items.len())?;
    let species = species_create(rt, o, del)?;
    if species.is_none() && fast_array(rt, o) && rt.heap.obj(o).elements().len() == n {
        let removed: Vec<Value> = rt
            .heap
            .obj_mut(o)
            .elements_mut()
            .splice(start..start + del, items.iter().copied());
        return Ok(Value::Object(new_array(rt, removed)));
    }
    // Genérico: lê tudo, edita e regrava.
    let removed = match species {
        Some(a) => a,
        None => Value::Object(new_array(rt, Vec::new())),
    };
    for i in 0..del {
        if has_index(rt, o, start + i) {
            let v = get_index(rt, Value::Object(o), start + i)?;
            put(rt, removed, i, v)?;
        }
    }
    put_len(rt, removed, del)?;
    let ic = items.len();
    if ic < del {
        for k in start..n - del {
            if has_index(rt, o, k + del) {
                let v = get_index(rt, Value::Object(o), k + del)?;
                set_index(rt, o, k + ic, v)?;
            } else {
                delete_index(rt, o, k + ic)?;
            }
        }
        for k in (n - del + ic..n).rev() {
            delete_index(rt, o, k)?;
        }
    } else if ic > del {
        for k in (start..n - del).rev() {
            if has_index(rt, o, k + del) {
                let v = get_index(rt, Value::Object(o), k + del)?;
                set_index(rt, o, k + ic, v)?;
            } else {
                delete_index(rt, o, k + ic)?;
            }
        }
    }
    for (j, &v) in items.iter().enumerate() {
        set_index(rt, o, start + j, v)?;
    }
    set_len(rt, o, n - del + ic)?;
    Ok(removed)
}

fn is_spreadable(rt: &mut Runtime, v: Value) -> Result<bool, Value> {
    let Value::Object(o) = v else {
        return Ok(false);
    };
    let sk = Key::Sym(rt.syms.is_concat_spreadable);
    let s = rt.get_prop(v, sk)?;
    if !s.is_undefined() {
        return Ok(rt.to_boolean(s));
    }
    rt.is_array_r(Value::Object(o))
}

fn concat(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    if let Some(a) = species_create(rt, o, 0)? {
        let mut n = 0;
        let first = [Value::Object(o)];
        for &item in first.iter().chain(args.iter()) {
            if is_spreadable(rt, item)? {
                let Value::Object(io) = item else { continue };
                let len = length_of(rt, item)?;
                check_len(rt, n + len)?;
                for i in 0..len {
                    if has_index(rt, io, i) {
                        let v = get_index(rt, item, i)?;
                        put(rt, a, n, v)?;
                    }
                    n += 1;
                }
            } else {
                check_len(rt, n + 1)?;
                put(rt, a, n, item)?;
                n += 1;
            }
        }
        put_len(rt, a, n)?;
        return Ok(a);
    }
    let a = new_array(rt, Vec::new());
    let first = [Value::Object(o)];
    for &item in first.iter().chain(args.iter()) {
        if is_spreadable(rt, item)? {
            let Value::Object(io) = item else { continue };
            if rt.heap.obj(io).is_array() {
                let els = rt.heap.obj(io).elements().to_vec();
                if els.iter().all(|v| !v.is_empty()) {
                    let total = rt.heap.obj(a).elements().len() + els.len();
                    check_len(rt, total)?;
                    rt.heap.obj_mut(a).elements_mut().extend(els);
                    continue;
                }
            }
            let n = length_of(rt, item)?;
            let base = rt.heap.obj(a).elements().len();
            check_len(rt, base + n)?;
            for i in 0..n {
                let v = if has_index(rt, io, i) {
                    get_index(rt, item, i)?
                } else {
                    Value::Empty
                };
                rt.heap.obj_mut(a).elements_mut().push(v);
            }
        } else {
            rt.heap.obj_mut(a).elements_mut().push(item);
        }
    }
    Ok(Value::Object(a))
}

fn join(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    if rt.join_stack.contains(&o) {
        return Ok(Value::String(rt.atoms.empty));
    }
    let sep_v = arg(args, 0);
    let sep: Vec<u16> = if sep_v.is_undefined() {
        vec![b',' as u16]
    } else {
        let s = rt.to_string(sep_v)?;
        rt.heap.str(s).to_units()
    };
    let n = length_of(rt, Value::Object(o))?;
    rt.join_stack.push(o);
    let r = join_inner(rt, o, n, &sep);
    rt.join_stack.pop();
    let units = r?;
    Ok(rt.units_value(units))
}

fn join_inner(rt: &mut Runtime, o: ObjRef, n: usize, sep: &[u16]) -> Result<Vec<u16>, Value> {
    let mut out: Vec<u16> = Vec::new();
    for i in 0..n {
        if i > 0 {
            out.extend_from_slice(sep);
        }
        rt.check_str_len(out.len())?;
        let v = get_index(rt, Value::Object(o), i)?;
        if v.is_nullish() {
            continue;
        }
        let s = rt.to_string(v)?;
        out.extend(rt.heap.str(s).units());
    }
    rt.check_str_len(out.len())?;
    Ok(out)
}

fn to_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let jk = super::key(rt, "join");
    let f = rt.get_prop(Value::Object(o), jk)?;
    if rt.is_callable(f) {
        return rt.call_function(f, Value::Object(o), &[]);
    }
    super::object::to_string(rt, Value::Object(o), &[])
}

// ------------------------------------------------------------- busca

fn index_of(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let target = arg(args, 0);
    let start = relative_index(rt, arg(args, 1), n, 0)?;
    let mut from = start;
    if rt.heap.obj(o).is_array() {
        // Caminho rápido até o primeiro buraco: um buraco consulta o
        // protótipo (que pode ter índices), então daí em diante vai pelo lento.
        let els = rt.heap.obj(o).elements();
        let len = els.len();
        let mut hole = None;
        for (i, v) in els.iter().enumerate().skip(start) {
            if v.is_empty() {
                hole = Some(i);
                break;
            }
            if rt.strict_equals(v, target) {
                return Ok(Value::Number(i as f64));
            }
        }
        match hole {
            Some(i) => from = i,
            None if len >= n => return Ok(Value::Number(-1.0)),
            None => from = len.max(start),
        }
    }
    for i in from..n {
        if has_index(rt, o, i) {
            let v = get_index(rt, Value::Object(o), i)?;
            if rt.strict_equals(v, target) {
                return Ok(Value::Number(i as f64));
            }
        }
    }
    Ok(Value::Number(-1.0))
}

fn last_index_of(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    if n == 0 {
        return Ok(Value::Number(-1.0));
    }
    let target = arg(args, 0);
    let from = if args.len() > 1 {
        let f = rt.to_integer(args[1])?;
        if f < 0.0 {
            let x = n as f64 + f;
            if x < 0.0 {
                return Ok(Value::Number(-1.0));
            }
            x as usize
        } else {
            (f as usize).min(n - 1)
        }
    } else {
        n - 1
    };
    for i in (0..=from).rev() {
        if has_index(rt, o, i) {
            let v = get_index(rt, Value::Object(o), i)?;
            if rt.strict_equals(v, target) {
                return Ok(Value::Number(i as f64));
            }
        }
    }
    Ok(Value::Number(-1.0))
}

fn includes(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let target = arg(args, 0);
    let start = relative_index(rt, arg(args, 1), n, 0)?;
    for i in start..n {
        let v = get_index(rt, Value::Object(o), i)?;
        if rt.same_value_zero(v, target) {
            return Ok(Value::Bool(true));
        }
    }
    Ok(Value::Bool(false))
}

// ------------------------------------------------------ iteração com função

/// Percorre índices existentes chamando `f(valor, índice, array)`;
/// `visit` decide se para (devolve `Some`).
fn each<T>(
    rt: &mut Runtime,
    this: Value,
    args: &[Value],
    rev: bool,
    skip_holes: bool,
    mut visit: impl FnMut(&mut Runtime, usize, Value, Value) -> Result<Option<T>, Value>,
) -> Result<Option<T>, Value> {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let f = require_callable(rt, arg(args, 0))?;
    let t = arg(args, 1);
    let ov = Value::Object(o);
    for j in 0..n {
        let i = if rev { n - 1 - j } else { j };
        if skip_holes && !has_index(rt, o, i) {
            continue;
        }
        let v = get_index(rt, ov, i)?;
        let r = rt.call_function(f, t, &[v, Value::Number(i as f64), ov])?;
        if let Some(x) = visit(rt, i, v, r)? {
            return Ok(Some(x));
        }
    }
    Ok(None)
}

fn for_each(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    each::<()>(rt, this, args, false, true, |_, _, _, _| Ok(None))?;
    Ok(Value::Undefined)
}

fn map(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    require_callable(rt, arg(args, 0))?;
    if let Some(a) = species_create(rt, o, n)? {
        each::<()>(rt, Value::Object(o), args, false, true, |rt, i, _, r| {
            put(rt, a, i, r)?;
            Ok(None)
        })?;
        return Ok(a);
    }
    check_len(rt, n)?;
    let a = new_array(rt, vec![Value::Empty; n]);
    each::<()>(rt, Value::Object(o), args, false, true, |rt, i, _, r| {
        let el = rt.heap.obj_mut(a).elements_mut();
        if i < el.len() {
            el.set(i, r);
        }
        Ok(None)
    })?;
    Ok(Value::Object(a))
}

fn filter(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    length_of(rt, Value::Object(o))?;
    require_callable(rt, arg(args, 0))?;
    if let Some(a) = species_create(rt, o, 0)? {
        let mut to = 0;
        each::<()>(rt, Value::Object(o), args, false, true, |rt, _, v, r| {
            if rt.to_boolean(r) {
                put(rt, a, to, v)?;
                to += 1;
            }
            Ok(None)
        })?;
        return Ok(a);
    }
    let a = new_array(rt, Vec::new());
    each::<()>(rt, this, args, false, true, |rt, _, v, r| {
        if rt.to_boolean(r) {
            rt.heap.obj_mut(a).elements_mut().push(v);
        }
        Ok(None)
    })?;
    Ok(Value::Object(a))
}

fn some(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let r = each(rt, this, args, false, true, |rt, _, _, r| {
        Ok(if rt.to_boolean(r) { Some(()) } else { None })
    })?;
    Ok(Value::Bool(r.is_some()))
}

fn every(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let r = each(rt, this, args, false, true, |rt, _, _, r| {
        Ok(if rt.to_boolean(r) { None } else { Some(()) })
    })?;
    Ok(Value::Bool(r.is_none()))
}

fn find(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let r = each(rt, this, args, false, false, |rt, _, v, r| {
        Ok(if rt.to_boolean(r) { Some(v) } else { None })
    })?;
    Ok(r.unwrap_or(Value::Undefined))
}

fn find_index(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let r = each(rt, this, args, false, false, |rt, i, _, r| {
        Ok(if rt.to_boolean(r) { Some(i) } else { None })
    })?;
    Ok(Value::Number(r.map_or(-1.0, |i| i as f64)))
}

fn find_last(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let r = each(rt, this, args, true, false, |rt, _, v, r| {
        Ok(if rt.to_boolean(r) { Some(v) } else { None })
    })?;
    Ok(r.unwrap_or(Value::Undefined))
}

fn find_last_index(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let r = each(rt, this, args, true, false, |rt, i, _, r| {
        Ok(if rt.to_boolean(r) { Some(i) } else { None })
    })?;
    Ok(Value::Number(r.map_or(-1.0, |i| i as f64)))
}

fn reduce_impl(rt: &mut Runtime, this: Value, args: &[Value], rev: bool) -> NResult {
    let o = this_obj(rt, this)?;
    let ov = Value::Object(o);
    let n = length_of(rt, ov)?;
    let f = require_callable(rt, arg(args, 0))?;
    let mut idx: Vec<usize> = Vec::new();
    let order = |j: usize| if rev { n - 1 - j } else { j };
    let mut j = 0;
    let mut acc = if args.len() >= 2 {
        args[1]
    } else {
        loop {
            if j >= n {
                return Err(rt.type_error("Reduce of empty array with no initial value"));
            }
            let i = order(j);
            j += 1;
            if has_index(rt, o, i) {
                break get_index(rt, ov, i)?;
            }
        }
    };
    idx.clear();
    while j < n {
        let i = order(j);
        j += 1;
        if !has_index(rt, o, i) {
            continue;
        }
        let v = get_index(rt, ov, i)?;
        acc = rt.call_function(f, Value::Undefined, &[acc, v, Value::Number(i as f64), ov])?;
    }
    Ok(acc)
}

fn reduce(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    reduce_impl(rt, this, args, false)
}

fn reduce_right(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    reduce_impl(rt, this, args, true)
}

// ------------------------------------------------------------ ordenação

/// Ordenação estável (merge sort) com comparador que pode lançar.
fn merge_sort(
    rt: &mut Runtime,
    v: &mut Vec<Value>,
    cmp: &mut dyn FnMut(&mut Runtime, Value, Value) -> Result<bool, Value>,
) -> Result<(), Value> {
    // `cmp(a, b)` = a deve vir depois de b (a > b).
    let n = v.len();
    if n < 2 {
        return Ok(());
    }
    // Inserção para pedaços pequenos.
    const RUN: usize = 16;
    let mut start = 0;
    while start < n {
        let end = (start + RUN).min(n);
        for i in start + 1..end {
            let mut j = i;
            while j > start && cmp(rt, v[j - 1], v[j])? {
                v.swap(j - 1, j);
                j -= 1;
            }
        }
        start = end;
    }
    let mut width = RUN;
    let mut buf = v.clone();
    while width < n {
        let mut lo = 0;
        while lo < n {
            let mid = (lo + width).min(n);
            let hi = (lo + 2 * width).min(n);
            let (mut i, mut j, mut k) = (lo, mid, lo);
            while i < mid && j < hi {
                if cmp(rt, v[i], v[j])? {
                    buf[k] = v[j];
                    j += 1;
                } else {
                    buf[k] = v[i];
                    i += 1;
                }
                k += 1;
            }
            buf[k..k + (mid - i)].copy_from_slice(&v[i..mid]);
            k += mid - i;
            buf[k..k + (hi - j)].copy_from_slice(&v[j..hi]);
            lo = hi;
        }
        std::mem::swap(v, &mut buf);
        width *= 2;
    }
    Ok(())
}

fn sort(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cmpf = arg(args, 0);
    if !cmpf.is_undefined() && !rt.is_callable(cmpf) {
        return Err(rt.type_error("The comparison function must be either a function or undefined"));
    }
    let o = this_obj(rt, this)?;
    let ov = Value::Object(o);
    let n = length_of(rt, ov)?;
    let mut vals = Vec::with_capacity(n);
    let mut undefs = 0;
    for i in 0..n {
        if !has_index(rt, o, i) {
            continue;
        }
        let v = get_index(rt, ov, i)?;
        if v.is_undefined() {
            undefs += 1;
        } else {
            rt.temp_root(v);
            vals.push(v);
        }
    }
    let holes = n - vals.len() - undefs;
    if cmpf.is_undefined() {
        // Compara pelas strings (pré-calculadas).
        let mut keyed: Vec<Value> = Vec::with_capacity(vals.len());
        for &v in &vals {
            let s = match v {
                Value::String(_) => v,
                _ => Value::String(rt.to_string(v)?),
            };
            keyed.push(s);
        }
        let mut idx: Vec<usize> = (0..vals.len()).collect();
        idx.sort_by(|&a, &b| {
            let (Value::String(x), Value::String(y)) = (keyed[a], keyed[b]) else {
                return std::cmp::Ordering::Equal;
            };
            rt.heap.str(x).compare(rt.heap.str(y))
        });
        vals = idx.into_iter().map(|i| vals[i]).collect();
    } else {
        let mut cmp = |rt: &mut Runtime, a: Value, b: Value| -> Result<bool, Value> {
            let r = rt.call_function(cmpf, Value::Undefined, &[a, b])?;
            let x = match r {
                Value::Number(x) => x,
                _ => rt.to_number(r)?,
            };
            Ok(x > 0.0)
        };
        merge_sort(rt, &mut vals, &mut cmp)?;
    }
    let total = vals.len();
    if fast_array(rt, o) && rt.heap.obj(o).elements().len() == n {
        let ob = rt.heap.obj_mut(o);
        ob.elements_mut().clear();
        ob.elements_mut().extend(vals);
        ob.elements_mut()
            .extend(std::iter::repeat(Value::Undefined).take(undefs));
        ob.elements_mut()
            .extend(std::iter::repeat(Value::Empty).take(holes));
        return Ok(ov);
    }
    for (i, v) in vals.into_iter().enumerate() {
        set_index(rt, o, i, v)?;
    }
    for i in total..total + undefs {
        set_index(rt, o, i, Value::Undefined)?;
    }
    for i in total + undefs..n {
        delete_index(rt, o, i)?;
    }
    Ok(ov)
}

fn reverse(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let ov = Value::Object(o);
    if fast_array(rt, o) {
        rt.heap.obj_mut(o).elements_mut().reverse();
        return Ok(ov);
    }
    let n = length_of(rt, ov)?;
    for lo in 0..n / 2 {
        let hi = n - 1 - lo;
        let (le, he) = (has_index(rt, o, lo), has_index(rt, o, hi));
        let lv = get_index(rt, ov, lo)?;
        let hv = get_index(rt, ov, hi)?;
        if he {
            set_index(rt, o, lo, hv)?;
        } else {
            delete_index(rt, o, lo)?;
        }
        if le {
            set_index(rt, o, hi, lv)?;
        } else {
            delete_index(rt, o, hi)?;
        }
    }
    Ok(ov)
}

fn fill(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let ov = Value::Object(o);
    let n = length_of(rt, ov)?;
    let v = arg(args, 0);
    let s = relative_index(rt, arg(args, 1), n, 0)?;
    let e = relative_index(rt, arg(args, 2), n, n)?;
    for i in s..e.max(s) {
        set_index(rt, o, i, v)?;
    }
    Ok(ov)
}

fn flatten_into(
    rt: &mut Runtime,
    out: ObjRef,
    src: Value,
    depth: f64,
    mapper: Option<(Value, Value)>,
) -> Result<(), Value> {
    let Value::Object(so) = src else {
        return Ok(());
    };
    // `flat(Infinity)` desce uma chamada nativa por nível.
    if rt.stack_spent() {
        return Err(rt.range_error("Maximum call stack size exceeded"));
    }
    let n = length_of(rt, src)?;
    for i in 0..n {
        if !has_index(rt, so, i) {
            continue;
        }
        let mut v = get_index(rt, src, i)?;
        if let Some((f, t)) = mapper {
            v = rt.call_function(f, t, &[v, Value::Number(i as f64), src])?;
        }
        // Um `Proxy` de array também se abre: os do Vue 3 são todos assim.
        if depth > 0.0 && rt.is_array_r(v)? {
            flatten_into(rt, out, v, depth - 1.0, None)?;
        } else {
            let len = rt.heap.obj(out).elements().len();
            check_len(rt, len + 1)?;
            rt.heap.obj_mut(out).elements_mut().push(v);
        }
    }
    Ok(())
}

/// FlattenIntoArray para um destino de `species_create`.
fn flatten_species(
    rt: &mut Runtime,
    out: Value,
    n: &mut usize,
    src: Value,
    depth: f64,
    mapper: Option<(Value, Value)>,
) -> Result<(), Value> {
    let Value::Object(so) = src else {
        return Ok(());
    };
    if rt.stack_spent() {
        return Err(rt.range_error("Maximum call stack size exceeded"));
    }
    let len = length_of(rt, src)?;
    for i in 0..len {
        if !has_index(rt, so, i) {
            continue;
        }
        let mut v = get_index(rt, src, i)?;
        if let Some((f, t)) = mapper {
            v = rt.call_function(f, t, &[v, Value::Number(i as f64), src])?;
        }
        if depth > 0.0 && rt.is_array_r(v)? {
            flatten_species(rt, out, n, v, depth - 1.0, None)?;
        } else {
            check_len(rt, *n + 1)?;
            put(rt, out, *n, v)?;
            *n += 1;
        }
    }
    Ok(())
}

fn flat(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let d = arg(args, 0);
    let depth = if d.is_undefined() {
        1.0
    } else {
        rt.to_integer(d)?
    };
    if let Some(a) = species_create(rt, o, 0)? {
        flatten_species(rt, a, &mut 0, Value::Object(o), depth, None)?;
        return Ok(a);
    }
    let a = new_array(rt, Vec::new());
    flatten_into(rt, a, Value::Object(o), depth, None)?;
    Ok(Value::Object(a))
}

fn flat_map(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let f = require_callable(rt, arg(args, 0))?;
    if let Some(a) = species_create(rt, o, 0)? {
        flatten_species(
            rt,
            a,
            &mut 0,
            Value::Object(o),
            1.0,
            Some((f, arg(args, 1))),
        )?;
        return Ok(a);
    }
    let a = new_array(rt, Vec::new());
    flatten_into(rt, a, Value::Object(o), 1.0, Some((f, arg(args, 1))))?;
    Ok(Value::Object(a))
}

fn at(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let ov = Value::Object(o);
    let n = length_of(rt, ov)? as f64;
    let i = rt.to_integer(arg(args, 0))?;
    let k = if i < 0.0 { n + i } else { i };
    if k < 0.0 || k >= n {
        return Ok(Value::Undefined);
    }
    get_index(rt, ov, k as usize)
}

fn copy_within(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let ov = Value::Object(o);
    let n = length_of(rt, ov)?;
    let to = relative_index(rt, arg(args, 0), n, 0)?;
    let from = relative_index(rt, arg(args, 1), n, 0)?;
    let end = relative_index(rt, arg(args, 2), n, n)?;
    let count = end.saturating_sub(from).min(n - to);
    let mut items = Vec::with_capacity(count);
    for i in 0..count {
        let present = has_index(rt, o, from + i);
        let v = if present {
            get_index(rt, ov, from + i)?
        } else {
            Value::Empty
        };
        items.push(v);
    }
    for (i, v) in items.into_iter().enumerate() {
        if v.is_empty() {
            delete_index(rt, o, to + i)?;
        } else {
            set_index(rt, o, to + i, v)?;
        }
    }
    Ok(ov)
}

// ------------------------------------------------------------ iteradores

fn keys(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    Ok(rt.new_array_iter(Value::Object(o), IterKind::Keys))
}

fn values(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    Ok(rt.new_array_iter(Value::Object(o), IterKind::Values))
}

fn entries(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    Ok(rt.new_array_iter(Value::Object(o), IterKind::Entries))
}

// ------------------------------------------------- métodos que copiam

/// Cópia densa (buracos viram `undefined`) dos `n` primeiros elementos.
fn dense_copy(rt: &mut Runtime, o: ObjRef, n: usize) -> Result<Vec<Value>, Value> {
    check_len(rt, n)?;
    if rt.heap.obj(o).is_array() && rt.heap.obj(o).elements().len() == n {
        let els = rt.heap.obj(o).elements();
        if els.iter().all(|v| !v.is_empty()) {
            return Ok(els.to_vec());
        }
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(get_index(rt, Value::Object(o), i)?);
    }
    Ok(out)
}

fn to_reversed(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let mut v = dense_copy(rt, o, n)?;
    v.reverse();
    Ok(Value::Object(new_array(rt, v)))
}

fn to_sorted(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cmpf = arg(args, 0);
    if !cmpf.is_undefined() && !rt.is_callable(cmpf) {
        return Err(rt.type_error("The comparison function must be either a function or undefined"));
    }
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let v = dense_copy(rt, o, n)?;
    let a = new_array(rt, v);
    sort(rt, Value::Object(a), args)
}

fn to_spliced(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let start = relative_index(rt, arg(args, 0), n, 0)?;
    let skip = if args.is_empty() {
        0
    } else if args.len() == 1 {
        n - start
    } else {
        let d = rt.to_integer(args[1])?;
        (d.max(0.0) as usize).min(n - start)
    };
    let items = if args.len() > 2 { &args[2..] } else { &[] };
    let new_len = n - skip + items.len();
    check_len(rt, new_len)?;
    let mut out = Vec::with_capacity(new_len);
    for i in 0..start {
        out.push(get_index(rt, Value::Object(o), i)?);
    }
    out.extend_from_slice(items);
    for i in start + skip..n {
        out.push(get_index(rt, Value::Object(o), i)?);
    }
    Ok(Value::Object(new_array(rt, out)))
}

fn with(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let rel = rt.to_integer(arg(args, 0))?;
    let idx = if rel < 0.0 { n as f64 + rel } else { rel };
    if idx < 0.0 || idx >= n as f64 {
        return Err(rt.range_error("Invalid index"));
    }
    let mut v = dense_copy(rt, o, n)?;
    v[idx as usize] = arg(args, 1);
    Ok(Value::Object(new_array(rt, v)))
}

// ------------------------------------------------------- Array.fromAsync

/// Corpo de `Array.fromAsync` em JS: depende de `await` em laço, que é
/// trivial no próprio motor e trabalhoso como nativo. Compilado só na
/// primeira chamada; os intrínsecos usados são capturados nesse momento.
const FROM_ASYNC_SRC: &str = r#"(function () {
  'use strict';
  const dp = Object.defineProperty, TE = TypeError, aSym = Symbol.asyncIterator,
    iSym = Symbol.iterator, ArrayC = Array;
  const put = (A, k, v) => dp(A, k, { value: v, writable: true, enumerable: true, configurable: true });
  return async function fromAsync(items, mapfn, thisArg) {
    const C = this;
    if (mapfn !== undefined && typeof mapfn !== 'function') throw new TE(String(mapfn) + ' is not a function');
    const isCtor = typeof C === 'function' && C.prototype !== undefined;
    const make = (n) => isCtor ? (n === undefined ? new C() : new C(n)) : (n === undefined ? [] : new ArrayC(n));
    if (items == null) throw new TE('Array.fromAsync requires an array-like or iterable');
    const ai = items[aSym];
    const si = ai == null ? items[iSym] : undefined;
    let k = 0;
    if (ai != null || si != null) {
      const isAsync = ai != null;
      const it = isAsync ? ai.call(items) : si.call(items);
      if (Object(it) !== it) throw new TE('Result of the Symbol.iterator method is not an object');
      const next = it.next;
      const A = make();
      for (;;) {
        let r = next.call(it);
        if (isAsync) r = await r;
        if (Object(r) !== r) throw new TE('Iterator result ' + String(r) + ' is not an object');
        if (r.done) { A.length = k; return A; }
        let v = r.value;
        try {
          if (!isAsync) v = await v;
          if (mapfn !== undefined) v = await mapfn.call(thisArg, v, k);
          put(A, k, v);
        } catch (e) {
          const ret = it.return;
          if (typeof ret === 'function') {
            try { const x = ret.call(it); if (isAsync) await x; } catch (_) {}
          }
          throw e;
        }
        k++;
      }
    }
    const src = Object(items);
    let len = Math.trunc(Number(src.length)) || 0;
    len = Math.min(Math.max(len, 0), 9007199254740991);
    const A = make(len);
    for (; k < len; k++) {
      let v = await src[k];
      if (mapfn !== undefined) v = await mapfn.call(thisArg, v, k);
      put(A, k, v);
    }
    A.length = len;
    return A;
  };
})()"#;

fn from_async(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let Some(callee) = rt.native_callee else {
        return Ok(Value::Undefined);
    };
    let cached = match &rt.heap.obj(callee).kind {
        crate::heap::ObjKind::Native(n) => n.data,
        _ => Value::Undefined,
    };
    let f = if cached.is_undefined() {
        let code = rt.compile_script(FROM_ASYNC_SRC, "Array.fromAsync")?;
        let f = rt.run_code(code)?;
        if let crate::heap::ObjKind::Native(n) = &mut rt.heap.obj_mut(callee).kind {
            n.data = f;
        }
        f
    } else {
        cached
    };
    rt.call_function(f, this, args)
}

/// `Array.prototype.toLocaleString`: `toLocaleString(locales, options)` de
/// cada elemento, separados por vírgula.
fn to_locale_string(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_obj(rt, this)?;
    let n = length_of(rt, Value::Object(o))?;
    let k = super::key(rt, "toLocaleString");
    let mut out: Vec<u16> = Vec::new();
    for i in 0..n {
        if i > 0 {
            out.push(b',' as u16);
        }
        let e = get_index(rt, Value::Object(o), i)?;
        if e.is_nullish() {
            continue;
        }
        let f = rt.get_prop(e, k)?;
        if !rt.is_callable(f) {
            return Err(rt.type_error("toLocaleString is not a function"));
        }
        let r = rt.call_function(f, e, &[arg(args, 0), arg(args, 1)])?;
        let s = rt.to_string(r)?;
        out.extend(rt.heap.str(s).to_units());
    }
    Ok(rt.units_value(out))
}
