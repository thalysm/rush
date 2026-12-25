//! `String` e `String.prototype` (sobre unidades UTF-16, como o JS).

use crate::heap::{ArrayIter, IterKind, NativeFn, ObjKind, Object, CONFIGURABLE, HIDDEN};
use crate::string::{is_js_whitespace, map_case};
use crate::value::{Key, StrRef, Value};
use crate::vm::Runtime;

use super::{arg, constructor, key, method, relative_index, sym_method, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let e = rt.atoms.empty;
    let sp = rt.heap.alloc_object(Object::new(op, ObjKind::String(e)));
    rt.realm.string_proto = Some(sp);
    let c = constructor(rt, "String", string_ctor, 1, sp);
    method(rt, c, "fromCharCode", from_char_code, 1);
    method(rt, c, "fromCodePoint", from_code_point, 1);
    method(rt, c, "raw", raw, 1);

    method(rt, sp, "toString", value_of, 0);
    method(rt, sp, "valueOf", value_of, 0);
    method(rt, sp, "charAt", char_at, 1);
    super::leaf_method(rt, sp, "charCodeAt", char_code_at, 1, char_code_leaf);
    method(rt, sp, "codePointAt", code_point_at, 1);
    method(rt, sp, "at", at, 1);
    method(rt, sp, "indexOf", index_of, 1);
    method(rt, sp, "lastIndexOf", last_index_of, 1);
    method(rt, sp, "includes", includes, 1);
    method(rt, sp, "startsWith", starts_with, 1);
    method(rt, sp, "endsWith", ends_with, 1);
    method(rt, sp, "slice", slice, 2);
    method(rt, sp, "substring", substring, 2);
    method(rt, sp, "substr", substr, 2);
    method(rt, sp, "split", split, 2);
    method(rt, sp, "toUpperCase", to_upper, 0);
    method(rt, sp, "toLowerCase", to_lower, 0);
    method(rt, sp, "toLocaleUpperCase", to_upper, 0);
    method(rt, sp, "toLocaleLowerCase", to_lower, 0);
    method(rt, sp, "trim", trim, 0);
    // Os nomes antigos são a mesma função (ECMA-262 § B.2.2).
    for (name, old, f) in [
        ("trimStart", "trimLeft", trim_start as NativeFn),
        ("trimEnd", "trimRight", trim_end),
    ] {
        let fo = method(rt, sp, name, f, 0);
        let k = key(rt, old);
        rt.define_data(sp, k, Value::Object(fo), HIDDEN);
    }
    method(rt, sp, "replace", replace, 2);
    method(rt, sp, "replaceAll", replace_all, 2);
    method(rt, sp, "repeat", repeat, 1);
    method(rt, sp, "padStart", pad_start, 2);
    method(rt, sp, "padEnd", pad_end, 2);
    method(rt, sp, "concat", concat, 1);
    method(rt, sp, "localeCompare", locale_compare, 1);
    method(rt, sp, "normalize", normalize, 0);
    method(rt, sp, "search", search, 1);
    method(rt, sp, "match", match_, 1);
    method(rt, sp, "matchAll", match_all, 1);
    method(rt, sp, "isWellFormed", is_well_formed, 0);
    method(rt, sp, "toWellFormed", to_well_formed, 0);
    for (name, tag, attr) in [
        ("anchor", "a", "name"),
        ("big", "big", ""),
        ("blink", "blink", ""),
        ("bold", "b", ""),
        ("fixed", "tt", ""),
        ("fontcolor", "font", "color"),
        ("fontsize", "font", "size"),
        ("italics", "i", ""),
        ("link", "a", "href"),
        ("small", "small", ""),
        ("strike", "strike", ""),
        ("sub", "sub", ""),
        ("sup", "sup", ""),
    ] {
        let data = rt.str_value(&format!("{tag}|{attr}"));
        let len = if attr.is_empty() { 0 } else { 1 };
        let f = rt.make_native(name, html_method, len, false, data);
        let k = super::key(rt, name);
        rt.define_data(sp, k, Value::Object(f), crate::heap::HIDDEN);
    }
    let it = rt.syms.iterator;
    sym_method(rt, sp, it, "[Symbol.iterator]", iterator, 0);

    let ip = rt.realm.iterator_proto;
    let sip = rt.heap.alloc_object(Object::new(ip, ObjKind::Ordinary));
    rt.realm.string_iter_proto = Some(sip);
    method(rt, sip, "next", string_iter_next, 0);
    let tag = Key::Sym(rt.syms.to_string_tag);
    let tv = rt.heap.intern_pinned("String Iterator");
    rt.define_data(sip, tag, Value::String(tv), CONFIGURABLE);
}

fn string_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let s = if args.is_empty() {
        rt.atoms.empty
    } else {
        match args[0] {
            Value::Symbol(sym) if rt.native_new_target.is_undefined() => {
                let t = rt.key_display(Key::Sym(sym));
                let Value::String(s) = rt.str_value(&t) else {
                    unreachable!()
                };
                s
            }
            v => rt.to_string(v)?,
        }
    };
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Ok(Value::String(s));
    }
    let sp = rt.realm.string_proto;
    let proto = rt.proto_from_ctor(nt, sp)?;
    Ok(Value::Object(
        rt.alloc_obj(Object::new(proto, ObjKind::String(s))),
    ))
}

fn from_char_code(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let mut u = Vec::with_capacity(args.len());
    for &a in args {
        let n = rt.to_number(a)?;
        u.push(crate::numconv::to_uint32(n) as u16);
    }
    Ok(rt.units_value(u))
}

fn from_code_point(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let mut u = Vec::with_capacity(args.len());
    for &a in args {
        let n = rt.to_number(a)?;
        if n.fract() != 0.0 || !(0.0..=1_114_111.0).contains(&n) {
            let d = crate::numconv::number_to_string(n);
            return Err(rt.range_error(&format!("Invalid code point {d}")));
        }
        push_code_point(&mut u, n as u32);
    }
    Ok(rt.units_value(u))
}

fn push_code_point(u: &mut Vec<u16>, cp: u32) {
    if cp < 0x10000 {
        u.push(cp as u16);
    } else {
        let c = cp - 0x10000;
        u.push(0xD800 + (c >> 10) as u16);
        u.push(0xDC00 + (c & 0x3FF) as u16);
    }
}

fn raw(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let strs = arg(args, 0);
    let rk = rt.atoms.raw;
    let r = rt.get_prop(strs, rk)?;
    let n = super::length_of(rt, r)?;
    let mut out = Vec::new();
    for i in 0..n {
        let v = super::get_index(rt, r, i)?;
        let s = rt.to_string(v)?;
        out.extend(rt.heap.str(s).units());
        if i + 1 < n && i + 1 < args.len() {
            let s = rt.to_string(args[i + 1])?;
            out.extend(rt.heap.str(s).units());
        }
    }
    Ok(rt.units_value(out))
}

// ------------------------------------------------------------ utilidades

/// `this` como string (RequireObjectCoercible + ToString).
fn this_str(rt: &mut Runtime, this: Value) -> Result<StrRef, Value> {
    match this {
        Value::String(s) => Ok(s),
        Value::Undefined | Value::Null => {
            Err(rt.type_error("String.prototype method called on null or undefined"))
        }
        v => rt.to_string(v),
    }
}

fn units(rt: &mut Runtime, this: Value) -> Result<Vec<u16>, Value> {
    let s = this_str(rt, this)?;
    Ok(rt.heap.str(s).to_units())
}

fn arg_units(rt: &mut Runtime, v: Value) -> Result<Vec<u16>, Value> {
    let s = rt.to_string(v)?;
    Ok(rt.heap.str(s).to_units())
}

fn find(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return if from <= hay.len() { Some(from) } else { None };
    }
    if needle.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

pub(crate) fn sub(rt: &mut Runtime, s: StrRef, a: usize, b: usize) -> Value {
    let js = rt.heap.str(s);
    if a == 0 && b >= js.len() {
        return Value::String(s);
    }
    if b <= a {
        return Value::String(rt.atoms.empty);
    }
    if b - a == 1 {
        let c = js.at(a);
        return rt.char_string(c);
    }
    let r = js.slice(a, b);
    Value::String(rt.alloc_str(r))
}

// ------------------------------------------------------------- métodos

fn value_of(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    match this {
        Value::String(_) => Ok(this),
        Value::Object(o) => match rt.heap.obj(o).kind {
            ObjKind::String(s) => Ok(Value::String(s)),
            _ => Err(rt.type_error("String.prototype.valueOf requires that 'this' be a String")),
        },
        _ => Err(rt.type_error("String.prototype.valueOf requires that 'this' be a String")),
    }
}

fn char_at(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let i = rt.to_integer(arg(args, 0))?;
    let len = rt.heap.str_len(s);
    if i < 0.0 || i >= len as f64 {
        return Ok(Value::String(rt.atoms.empty));
    }
    let c = rt.heap.str(s).at(i as usize);
    Ok(rt.char_string(c))
}

fn char_code_at(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let i = rt.to_integer(arg(args, 0))?;
    let js = rt.heap.str(s);
    if i < 0.0 || i >= js.len() as f64 {
        return Ok(Value::Number(f64::NAN));
    }
    Ok(Value::Number(js.at(i as usize) as f64))
}

fn char_code_leaf(h: &crate::heap::Heap, this: Value, args: &[Value]) -> Option<Value> {
    let (Value::String(s), Some(Value::Number(i))) = (this, args.first()) else {
        return None;
    };
    let js = h.str(s);
    // Índice negativo, NaN ou além do fim: caminho completo.
    let at = *i as usize;
    (*i >= 0.0 && at < js.len()).then(|| Value::Number(js.at(at) as f64))
}

fn code_point_at(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let i = rt.to_integer(arg(args, 0))?;
    let js = rt.heap.str(s);
    if i < 0.0 || i >= js.len() as f64 {
        return Ok(Value::Undefined);
    }
    let i = i as usize;
    let a = js.at(i);
    if (0xD800..0xDC00).contains(&a) && i + 1 < js.len() {
        let b = js.at(i + 1);
        if (0xDC00..0xE000).contains(&b) {
            let cp = 0x10000 + (((a as u32) - 0xD800) << 10) + ((b as u32) - 0xDC00);
            return Ok(Value::Number(cp as f64));
        }
    }
    Ok(Value::Number(a as f64))
}

fn at(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let len = rt.heap.str_len(s) as f64;
    let i = rt.to_integer(arg(args, 0))?;
    let k = if i < 0.0 { len + i } else { i };
    if k < 0.0 || k >= len {
        return Ok(Value::Undefined);
    }
    let c = rt.heap.str(s).at(k as usize);
    Ok(rt.char_string(c))
}

fn index_of(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let h = this_str(rt, this)?;
    let n = rt.to_string(arg(args, 0))?;
    let len = rt.heap.str_len(h);
    let from = rt.to_integer(arg(args, 1))?.clamp(0.0, len as f64) as usize;
    let r = rt.heap.str(h).index_of(rt.heap.str(n), from);
    Ok(Value::Number(r.map_or(-1.0, |i| i as f64)))
}

fn last_index_of(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let h = this_str(rt, this)?;
    let n = rt.to_string(arg(args, 0))?;
    let len = rt.heap.str_len(h);
    let p = rt.to_number(arg(args, 1))?;
    let from = if p.is_nan() {
        len
    } else {
        p.trunc().clamp(0.0, len as f64) as usize
    };
    let r = rt.heap.str(h).last_index_of(rt.heap.str(n), from);
    Ok(Value::Number(r.map_or(-1.0, |i| i as f64)))
}

fn not_regexp(rt: &mut Runtime, v: Value, name: &str) -> Result<(), Value> {
    if let Value::Object(_) = v {
        let mk = Key::Sym(rt.syms.match_);
        let m = rt.get_prop(v, mk)?;
        if !m.is_nullish() && rt.to_boolean(m) {
            return Err(rt.type_error(&format!(
                "First argument to String.prototype.{name} must not be a regular expression"
            )));
        }
    }
    Ok(())
}

fn includes(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let h = this_str(rt, this)?;
    not_regexp(rt, arg(args, 0), "includes")?;
    let n = rt.to_string(arg(args, 0))?;
    let len = rt.heap.str_len(h);
    let from = rt.to_integer(arg(args, 1))?.clamp(0.0, len as f64) as usize;
    Ok(Value::Bool(
        rt.heap.str(h).index_of(rt.heap.str(n), from).is_some(),
    ))
}

fn starts_with(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let h = units(rt, this)?;
    not_regexp(rt, arg(args, 0), "startsWith")?;
    let n = arg_units(rt, arg(args, 0))?;
    let p = rt.to_integer(arg(args, 1))?.clamp(0.0, h.len() as f64) as usize;
    Ok(Value::Bool(h[p..].starts_with(&n)))
}

fn ends_with(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let h = units(rt, this)?;
    not_regexp(rt, arg(args, 0), "endsWith")?;
    let n = arg_units(rt, arg(args, 0))?;
    let e = arg(args, 1);
    let end = if e.is_undefined() {
        h.len()
    } else {
        rt.to_integer(e)?.clamp(0.0, h.len() as f64) as usize
    };
    Ok(Value::Bool(h[..end].ends_with(&n)))
}

fn slice(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let len = rt.heap.str_len(s);
    let a = relative_index(rt, arg(args, 0), len, 0)?;
    let b = relative_index(rt, arg(args, 1), len, len)?;
    Ok(sub(rt, s, a, b))
}

fn substring(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let len = rt.heap.str_len(s) as f64;
    let a = rt.to_integer(arg(args, 0))?.clamp(0.0, len) as usize;
    let e = arg(args, 1);
    let b = if e.is_undefined() {
        len as usize
    } else {
        rt.to_integer(e)?.clamp(0.0, len) as usize
    };
    Ok(sub(rt, s, a.min(b), a.max(b)))
}

fn substr(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let len = rt.heap.str_len(s);
    let a = relative_index(rt, arg(args, 0), len, 0)?;
    let l = arg(args, 1);
    let n = if l.is_undefined() {
        len - a
    } else {
        rt.to_integer(l)?.clamp(0.0, (len - a) as f64) as usize
    };
    Ok(sub(rt, s, a, a + n))
}

fn split(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let sep = arg(args, 0);
    if this.is_nullish() {
        return Err(rt.type_error("String.prototype.split called on null or undefined"));
    }
    if let Value::Object(_) = sep {
        let sk = Key::Sym(rt.syms.split);
        let f = rt.get_prop(sep, sk)?;
        if !f.is_nullish() {
            return rt.call_function(f, sep, &[this, arg(args, 1)]);
        }
    }
    let s = this_str(rt, this)?;
    let lim = arg(args, 1);
    let limit = if lim.is_undefined() {
        u32::MAX as usize
    } else {
        rt.to_uint32(lim)? as usize
    };
    let a = rt.alloc_array(Vec::new());
    if limit == 0 {
        return Ok(Value::Object(a));
    }
    if sep.is_undefined() {
        rt.heap.obj_mut(a).elements_mut().push(Value::String(s));
        return Ok(Value::Object(a));
    }
    let sep = rt.to_string(sep)?;
    let (h, n) = (rt.heap.str(s), rt.heap.str(sep));
    let mut parts: Vec<(usize, usize)> = Vec::new();
    if n.is_empty() {
        for i in 0..h.len().min(limit) {
            parts.push((i, i + 1));
        }
    } else {
        let mut start = 0;
        while let Some(i) = h.index_of(n, start) {
            if parts.len() >= limit {
                break;
            }
            parts.push((start, i));
            start = i + n.len();
        }
        if parts.len() < limit {
            parts.push((start, h.len()));
        }
    }
    for (x, y) in parts {
        let v = sub(rt, s, x, y);
        rt.heap.obj_mut(a).elements_mut().push(v);
    }
    Ok(Value::Object(a))
}

fn to_upper(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let js = rt.heap.str(s);
    if let Some(a) = js.as_ascii() {
        if !a.bytes().any(|b| b.is_ascii_lowercase()) {
            return Ok(Value::String(s));
        }
    }
    let u = map_case(&js.to_units(), true);
    Ok(rt.units_value(u))
}

fn to_lower(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let js = rt.heap.str(s);
    if let Some(a) = js.as_ascii() {
        if !a.bytes().any(|b| b.is_ascii_uppercase()) {
            return Ok(Value::String(s));
        }
    }
    let u = map_case(&js.to_units(), false);
    Ok(rt.units_value(u))
}

fn trim_impl(rt: &mut Runtime, this: Value, start: bool, end: bool) -> NResult {
    let s = this_str(rt, this)?;
    let js = rt.heap.str(s);
    let len = js.len();
    let mut a = 0;
    let mut b = len;
    if start {
        while a < b && is_js_whitespace(js.at(a)) {
            a += 1;
        }
    }
    if end {
        while b > a && is_js_whitespace(js.at(b - 1)) {
            b -= 1;
        }
    }
    Ok(sub(rt, s, a, b))
}

fn trim(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    trim_impl(rt, this, true, true)
}
fn trim_start(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    trim_impl(rt, this, true, false)
}
fn trim_end(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    trim_impl(rt, this, false, true)
}

fn replace_impl(rt: &mut Runtime, this: Value, args: &[Value], all: bool) -> NResult {
    let pat = arg(args, 0);
    let rep = arg(args, 1);
    if this.is_nullish() {
        return Err(rt.type_error("String.prototype.replace called on null or undefined"));
    }
    if !pat.is_nullish() {
        if all && super::regexp::is_regexp(rt, pat)? {
            let fk = super::key(rt, "flags");
            let f = rt.get_prop(pat, fk)?;
            if f.is_nullish() {
                return Err(rt.type_error("replaceAll must be called with a global RegExp"));
            }
            let fs = rt.to_rust(f)?;
            if !fs.contains('g') {
                return Err(rt.type_error("replaceAll must be called with a global RegExp"));
            }
        }
        if pat.is_object() {
            let rk = Key::Sym(rt.syms.replace);
            let f = rt.get_prop(pat, rk)?;
            if !f.is_nullish() {
                return rt.call_function(f, pat, &[this, rep]);
            }
        }
    }
    let s = this_str(rt, this)?;
    let h = rt.heap.str(s).to_units();
    let n = arg_units(rt, pat)?;
    let functional = rt.is_callable(rep);
    let rep_units = if functional {
        Vec::new()
    } else {
        arg_units(rt, rep)?
    };
    let mut positions = Vec::new();
    let mut start = 0;
    while let Some(i) = find(&h, &n, start) {
        positions.push(i);
        if !all {
            break;
        }
        start = i + n.len().max(1);
        if start > h.len() {
            break;
        }
    }
    if positions.is_empty() {
        return Ok(Value::String(s));
    }
    let mut out = Vec::with_capacity(h.len());
    let mut last = 0;
    for p in positions {
        out.extend_from_slice(&h[last..p]);
        if functional {
            let m = rt.units_value(n.clone());
            let r = rt.call_function(
                rep,
                Value::Undefined,
                &[m, Value::Number(p as f64), Value::String(s)],
            )?;
            let rs = rt.to_string(r)?;
            out.extend(rt.heap.str(rs).units());
        } else {
            super::regexp::get_substitution(
                rt,
                &n,
                &h,
                p,
                &[],
                &super::regexp::Named::None,
                &rep_units,
                &mut out,
            )?;
        }
        rt.check_str_len(out.len())?;
        last = p + n.len();
    }
    out.extend_from_slice(&h[last..]);
    Ok(rt.units_value(out))
}

fn replace(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    replace_impl(rt, this, args, false)
}

fn replace_all(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    replace_impl(rt, this, args, true)
}

fn repeat(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let n = rt.to_integer(arg(args, 0))?;
    if n < 0.0 || n.is_infinite() {
        let d = crate::numconv::number_to_string(n);
        return Err(rt.range_error(&format!("Invalid count value: {d}")));
    }
    let len = rt.heap.str_len(s);
    if len == 0 {
        return Ok(Value::String(s));
    }
    rt.check_str_len(((len as f64) * n) as usize)?;
    let u = rt.heap.str(s).to_units();
    let mut out = Vec::with_capacity(len * n as usize);
    for _ in 0..n as usize {
        out.extend_from_slice(&u);
    }
    Ok(rt.units_value(out))
}

fn pad(rt: &mut Runtime, this: Value, args: &[Value], at_start: bool) -> NResult {
    let s = this_str(rt, this)?;
    let max = rt.to_integer(arg(args, 0))?;
    let len = rt.heap.str_len(s);
    if max <= len as f64 {
        return Ok(Value::String(s));
    }
    rt.check_str_len(max as usize)?;
    let f = arg(args, 1);
    let fill = if f.is_undefined() {
        vec![b' ' as u16]
    } else {
        arg_units(rt, f)?
    };
    if fill.is_empty() {
        return Ok(Value::String(s));
    }
    let need = max as usize - len;
    let mut padding = Vec::with_capacity(need);
    while padding.len() < need {
        let take = (need - padding.len()).min(fill.len());
        padding.extend_from_slice(&fill[..take]);
    }
    let u = rt.heap.str(s).to_units();
    let out = if at_start {
        [padding, u].concat()
    } else {
        [u, padding].concat()
    };
    Ok(rt.units_value(out))
}

fn pad_start(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    pad(rt, this, args, true)
}

fn pad_end(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    pad(rt, this, args, false)
}

fn concat(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let mut out = units(rt, this)?;
    for &a in args {
        let u = arg_units(rt, a)?;
        rt.check_str_len(out.len() + u.len())?;
        out.extend(u);
    }
    Ok(rt.units_value(out))
}

fn locale_compare(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let a = this_str(rt, this)?;
    let b = rt.to_string(arg(args, 0))?;
    super::intl::locale_compare(
        rt,
        Value::String(a),
        Value::String(b),
        arg(args, 1),
        arg(args, 2),
    )
}

fn normalize(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let u = units(rt, this)?;
    let f = arg(args, 0);
    let form = if f.is_undefined() {
        "NFC".to_string()
    } else {
        rt.to_rust(f)?
    };
    let (compose, compat) = match form.as_str() {
        "NFC" => (true, false),
        "NFD" => (false, false),
        "NFKC" => (true, true),
        "NFKD" => (false, true),
        _ => {
            return Err(
                rt.range_error("The normalization form should be one of NFC, NFD, NFKC, NFKD.")
            )
        }
    };
    // Caminho rápido: ASCII já está normalizado.
    if u.iter().all(|&c| c < 0x80) {
        return Ok(Value::String(this_str(rt, this)?));
    }
    let out = crate::unicode::normalize_utf16(&u, compose, compat);
    Ok(rt.units_value(out))
}

fn is_well_formed(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let u = units(rt, this)?;
    Ok(Value::Bool(
        char::decode_utf16(u.iter().copied()).all(|c| c.is_ok()),
    ))
}

fn to_well_formed(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let u = units(rt, this)?;
    let mut out = Vec::with_capacity(u.len());
    for c in char::decode_utf16(u.iter().copied()) {
        let c = c.unwrap_or('\u{FFFD}');
        let mut b = [0u16; 2];
        out.extend_from_slice(c.encode_utf16(&mut b));
    }
    Ok(rt.units_value(out))
}

/// Métodos HTML do Anexo B (`"x".bold()` → `<b>x</b>`).
fn html_method(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let spec = rt.callee_data();
    let spec = rt.to_rust(spec)?;
    let (tag, attr) = spec.split_once('|').unwrap_or((&spec, ""));
    let s = this_str(rt, this)?;
    let mut out = format!("<{tag}");
    if !attr.is_empty() {
        let v = rt.to_rust(arg(args, 0))?;
        out.push_str(&format!(" {attr}=\"{}\"", v.replace('"', "&quot;")));
    }
    out.push('>');
    let body = rt.heap.str(s).to_rust();
    out.push_str(&body);
    out.push_str(&format!("</{tag}>"));
    Ok(rt.str_value(&out))
}

/// Cria uma RegExp e invoca nela o método de símbolo `sym`.
fn regexp_invoke(
    rt: &mut Runtime,
    this: Value,
    pattern: Value,
    flags: Value,
    sym: crate::value::SymRef,
) -> NResult {
    let s = this_str(rt, this)?;
    let proto = rt.realm.regexp_proto;
    let rx = super::regexp::regexp_create(rt, proto, pattern, flags)?;
    let f = rt.get_prop(Value::Object(rx), Key::Sym(sym))?;
    rt.call_function(f, Value::Object(rx), &[Value::String(s)])
}

fn search(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let p = arg(args, 0);
    if this.is_nullish() {
        return Err(rt.type_error("String.prototype.search called on null or undefined"));
    }
    if p.is_object() {
        let sk = Key::Sym(rt.syms.search);
        let f = rt.get_prop(p, sk)?;
        if !f.is_nullish() {
            return rt.call_function(f, p, &[this]);
        }
    }
    let sym = rt.syms.search;
    regexp_invoke(rt, this, p, Value::Undefined, sym)
}

fn match_(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let p = arg(args, 0);
    if this.is_nullish() {
        return Err(rt.type_error("String.prototype.match called on null or undefined"));
    }
    if p.is_object() {
        let mk = Key::Sym(rt.syms.match_);
        let f = rt.get_prop(p, mk)?;
        if !f.is_nullish() {
            return rt.call_function(f, p, &[this]);
        }
    }
    let sym = rt.syms.match_;
    regexp_invoke(rt, this, p, Value::Undefined, sym)
}

fn match_all(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let p = arg(args, 0);
    if this.is_nullish() {
        return Err(rt.type_error("String.prototype.matchAll called on null or undefined"));
    }
    if !p.is_nullish() {
        if super::regexp::is_regexp(rt, p)? {
            let fk = super::key(rt, "flags");
            let f = rt.get_prop(p, fk)?;
            let global = if f.is_nullish() {
                false
            } else {
                rt.to_rust(f)?.contains('g')
            };
            if !global {
                return Err(rt.type_error(
                    "String.prototype.matchAll called with a non-global RegExp argument",
                ));
            }
        }
        if p.is_object() {
            let mk = Key::Sym(rt.syms.match_all);
            let f = rt.get_prop(p, mk)?;
            if !f.is_nullish() {
                return rt.call_function(f, p, &[this]);
            }
        }
    }
    let g = rt.str_value("g");
    let sym = rt.syms.match_all;
    regexp_invoke(rt, this, p, g, sym)
}

// ------------------------------------------------------------- iterador

fn iterator(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let s = this_str(rt, this)?;
    let p = rt.realm.string_iter_proto;
    let it = rt.alloc_obj(Object::new(
        p,
        ObjKind::StringIter(Box::new(ArrayIter {
            target: Value::String(s),
            index: 0,
            kind: IterKind::Values,
            done: false,
        })),
    ));
    Ok(Value::Object(it))
}

fn string_iter_next(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let Value::Object(o) = this else {
        return Err(rt.type_error("next method called on incompatible receiver"));
    };
    let (target, index) = match &rt.heap.obj(o).kind {
        ObjKind::StringIter(a) => (a.target, a.index as usize),
        _ => return Err(rt.type_error("next method called on incompatible receiver")),
    };
    let Value::String(s) = target else {
        return Ok(super::array::iter_result(rt, Value::Undefined, true));
    };
    let js = rt.heap.str(s);
    if index >= js.len() {
        return Ok(super::array::iter_result(rt, Value::Undefined, true));
    }
    let a = js.at(index);
    let mut n = 1;
    if (0xD800..0xDC00).contains(&a) && index + 1 < js.len() {
        let b = js.at(index + 1);
        if (0xDC00..0xE000).contains(&b) {
            n = 2;
        }
    }
    if let ObjKind::StringIter(it) = &mut rt.heap.obj_mut(o).kind {
        it.index += n as u32;
    }
    let v = sub(rt, s, index, index + n);
    Ok(super::array::iter_result(rt, v, false))
}
