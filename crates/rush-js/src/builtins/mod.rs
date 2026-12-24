//! Biblioteca padrão: objetos globais e protótipos intrínsecos.
//!
//! Cada submódulo instala um grupo (Object, Array, String...). As funções
//! nativas seguem a assinatura [`crate::heap::NativeFn`]; erros voltam como
//! `Err(valor lançado)`.

pub(crate) mod array;
mod bigint;
mod clone;
pub(crate) mod collections;
pub(crate) mod console;
pub(crate) mod date;
mod error;
mod extras;
mod function;
pub(crate) mod generator;
mod global;
pub(crate) mod intl;
mod intl_ext;
mod json;
mod math;
mod number;
mod object;
pub(crate) mod promise;
mod reflect;
pub(crate) mod regexp;
pub(crate) mod string;
mod symbol;
pub(crate) mod typed;

use crate::heap::{LeafFn, NativeFn, ObjKind, Object, HIDDEN};
use crate::value::{Key, ObjRef, Value};
use crate::vm::Runtime;

pub(crate) type NResult = Result<Value, Value>;

/// Monta o realm: protótipos, construtores e o objeto global.
pub(crate) fn setup(rt: &mut Runtime) {
    let op = rt.heap.alloc_object(Object::new(None, ObjKind::Ordinary));
    rt.realm.object_proto = Some(op);
    let fp = rt.heap.alloc_object(Object::new(
        Some(op),
        ObjKind::Native(Box::new(crate::heap::Native {
            f: function::noop,
            leaf: None,
            ctor: false,
            data: Value::Undefined,
            realm: rt.cur_realm,
        })),
    ));
    rt.realm.function_proto = Some(fp);
    let g = rt
        .heap
        .alloc_object(Object::new(Some(op), ObjKind::Ordinary));
    rt.realm.global = Some(g);

    object::init(rt);
    function::init(rt);
    symbol::init(rt);
    error::init(rt);
    array::init(rt);
    generator::init(rt);
    string::init(rt);
    regexp::init(rt);
    number::init(rt);
    math::init(rt);
    json::init(rt);
    promise::init(rt);
    typed::init(rt);
    collections::init(rt);
    reflect::init(rt);
    bigint::init(rt);
    date::init(rt);
    intl::init(rt);
    clone::init(rt);
    global::init(rt);
    console::init(rt);
}

// ----------------------------------------------------------------- ajudas

/// Argumento `i` (ou `undefined`).
#[inline]
pub(crate) fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).copied().unwrap_or(Value::Undefined)
}

pub(crate) fn key(rt: &mut Runtime, name: &str) -> Key {
    let s = rt.heap.intern_pinned(name);
    rt.heap.key_from_str(s)
}

/// Define método nativo (não enumerável).
pub(crate) fn method(rt: &mut Runtime, obj: ObjRef, name: &str, f: NativeFn, len: u32) -> ObjRef {
    let fo = rt.make_native(name, f, len, false, Value::Undefined);
    let k = key(rt, name);
    rt.define_data(obj, k, Value::Object(fo), HIDDEN);
    fo
}

/// Como [`method`], com o atalho para os argumentos comuns.
pub(crate) fn leaf_method(
    rt: &mut Runtime,
    obj: ObjRef,
    name: &str,
    f: NativeFn,
    len: u32,
    leaf: LeafFn,
) {
    let fo = method(rt, obj, name, f, len);
    if let ObjKind::Native(n) = &mut rt.heap.obj_mut(fo).kind {
        n.leaf = Some(leaf);
    }
}

/// Define método com chave símbolo (`[Symbol.iterator]`...).
pub(crate) fn sym_method(
    rt: &mut Runtime,
    obj: ObjRef,
    sym: crate::value::SymRef,
    name: &str,
    f: NativeFn,
    len: u32,
) -> ObjRef {
    let fo = rt.make_native(name, f, len, false, Value::Undefined);
    rt.define_data(obj, Key::Sym(sym), Value::Object(fo), HIDDEN);
    fo
}

/// Define getter nativo.
pub(crate) fn getter(rt: &mut Runtime, obj: ObjRef, name: &str, f: NativeFn) {
    let fo = rt.make_native(&format!("get {name}"), f, 0, false, Value::Undefined);
    let k = key(rt, name);
    rt.define_accessor(
        obj,
        k,
        Some(Value::Object(fo)),
        None,
        crate::heap::CONFIGURABLE,
    );
}

/// Define getter nativo com chave símbolo (`[Symbol.species]`...).
pub(crate) fn getter_sym(
    rt: &mut Runtime,
    obj: ObjRef,
    sym: crate::value::SymRef,
    name: &str,
    f: NativeFn,
) {
    let fo = rt.make_native(&format!("get {name}"), f, 0, false, Value::Undefined);
    rt.define_accessor(
        obj,
        Key::Sym(sym),
        Some(Value::Object(fo)),
        None,
        crate::heap::CONFIGURABLE,
    );
}

/// SpeciesConstructor(o, default).
pub(crate) fn species_constructor(
    rt: &mut Runtime,
    o: Value,
    default: Value,
) -> Result<Value, Value> {
    let ck = rt.atoms.constructor;
    let c = rt.get_prop(o, ck)?;
    if c.is_undefined() {
        return Ok(default);
    }
    if !c.is_object() {
        return Err(rt.type_error("object.constructor is not an object"));
    }
    let sk = Key::Sym(rt.syms.species);
    let s = rt.get_prop(c, sk)?;
    if s.is_nullish() {
        return Ok(default);
    }
    if rt.is_constructor(s) {
        return Ok(s);
    }
    Err(rt.type_error("object.constructor[Symbol.species] is not a constructor"))
}

/// Valor constante (não gravável, não enumerável, não configurável).
pub(crate) fn constant(rt: &mut Runtime, obj: ObjRef, name: &str, v: Value) {
    let k = key(rt, name);
    rt.define_data(obj, k, v, 0);
}

/// Propriedade comum não enumerável.
pub(crate) fn hidden(rt: &mut Runtime, obj: ObjRef, name: &str, v: Value) {
    let k = key(rt, name);
    rt.define_data(obj, k, v, HIDDEN);
}

/// Cria um construtor com `prototype` ligado e o publica no global.
pub(crate) fn constructor(
    rt: &mut Runtime,
    name: &str,
    f: NativeFn,
    len: u32,
    proto: ObjRef,
) -> ObjRef {
    let c = rt.make_native(name, f, len, true, Value::Undefined);
    let pk = rt.atoms.prototype;
    rt.define_data(c, pk, Value::Object(proto), 0);
    let ck = rt.atoms.constructor;
    rt.define_data(proto, ck, Value::Object(c), HIDDEN);
    let g = rt.global_obj();
    hidden(rt, g, name, Value::Object(c));
    c
}

/// Objeto comum novo com o protótipo dado.
pub(crate) fn new_plain(rt: &mut Runtime, proto: Option<ObjRef>) -> ObjRef {
    rt.alloc_obj(Object::new(proto, ObjKind::Ordinary))
}

/// Comprimento de um "array-like" (`ToLength(obj.length)`).
pub(crate) fn length_of(rt: &mut Runtime, v: Value) -> Result<usize, Value> {
    if let Value::Object(o) = v {
        if rt.heap.obj(o).is_array() {
            return Ok(rt.heap.obj(o).elements().len());
        }
    }
    let lk = rt.atoms.length;
    let l = rt.get_prop(v, lk)?;
    let n = rt.to_integer(l)?;
    Ok(if n <= 0.0 {
        0
    } else {
        n.min(9_007_199_254_740_991.0) as usize
    })
}

/// Índice relativo (`slice`, `at`...): negativo conta do fim.
pub(crate) fn relative_index(
    rt: &mut Runtime,
    v: Value,
    len: usize,
    default: usize,
) -> Result<usize, Value> {
    if v.is_undefined() {
        return Ok(default);
    }
    let n = rt.to_integer(v)?;
    Ok(if n < 0.0 {
        (len as f64 + n).max(0.0) as usize
    } else {
        n.min(len as f64) as usize
    })
}

/// Lê `obj[i]` com fast path para arrays densos.
pub(crate) fn get_index(rt: &mut Runtime, v: Value, i: usize) -> Result<Value, Value> {
    if let Value::Object(o) = v {
        if let Some(x) = rt.heap.obj(o).elements().get(i) {
            if !x.is_empty() {
                return Ok(x);
            }
        }
    }
    let k = index_key(rt, i);
    rt.get_prop(v, k)
}

/// Chave para um índice (que pode passar de `u32`).
pub(crate) fn index_key(rt: &mut Runtime, i: usize) -> Key {
    if i < u32::MAX as usize {
        Key::Index(i as u32)
    } else {
        rt.heap.key_from_rust(&i.to_string())
    }
}

/// Função chamável ou TypeError.
pub(crate) fn require_callable(rt: &mut Runtime, f: Value) -> Result<Value, Value> {
    if rt.is_callable(f) {
        Ok(f)
    } else {
        let d = console::inspect(rt, f);
        Err(rt.type_error(&format!("{d} is not a function")))
    }
}
