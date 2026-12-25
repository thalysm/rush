//! `RegExp`: construtor, protótipo, métodos de símbolo (`@@match`,
//! `@@replace`, `@@split`...) e o iterador de `matchAll`.
//!
//! O motor de casamento mora em `crate::regexp`. Aqui fica a semântica
//! observável da especificação (`lastIndex`, `exec` sobrescrito, espécies),
//! com caminhos rápidos quando a expressão é uma `RegExp` "pura" (o `exec`
//! encontrado é o intrínseco): nesse caso as capturas vão direto do motor
//! para o resultado, sem montar arrays intermediários.

use std::rc::Rc;

use crate::bytecode::Code;
use crate::heap::{IterKind, NativeIter, ObjKind, Object, RegExpData, CONFIGURABLE, WRITABLE};
use crate::regexp::{self, Captures, Program};
use crate::value::{Key, ObjRef, StrRef, Value};
use crate::vm::{JsResult, Runtime};

use super::{arg, constructor, getter, getter_sym, key, method, new_plain, sym_method, NResult};

/// Tag de `NativeIter` do iterador de `matchAll`.
pub(crate) const ITER_REGEXP_STRING: u8 = 2;

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let rp = new_plain(rt, op);
    rt.realm.regexp_proto = Some(rp);
    let c = constructor(rt, "RegExp", regexp_ctor, 2, rp);
    rt.realm.regexp_ctor = Some(c);
    let sp = rt.syms.species;
    getter_sym(rt, c, sp, "[Symbol.species]", species);
    method(rt, c, "escape", escape, 1);
    legacy_statics(rt, c);
    let ex = method(rt, rp, "exec", exec, 1);
    rt.realm.regexp_exec = Some(ex);
    method(rt, rp, "test", test, 1);
    method(rt, rp, "toString", to_string, 0);
    method(rt, rp, "compile", compile, 2);
    getter(rt, rp, "flags", flags_get);
    getter(rt, rp, "source", source_get);
    getter(rt, rp, "global", global_get);
    getter(rt, rp, "ignoreCase", ignore_case_get);
    getter(rt, rp, "multiline", multiline_get);
    getter(rt, rp, "dotAll", dot_all_get);
    getter(rt, rp, "unicode", unicode_get);
    getter(rt, rp, "unicodeSets", unicode_sets_get);
    getter(rt, rp, "sticky", sticky_get);
    getter(rt, rp, "hasIndices", has_indices_get);
    let s = rt.syms.match_;
    sym_method(rt, rp, s, "[Symbol.match]", sym_match, 1);
    let s = rt.syms.match_all;
    sym_method(rt, rp, s, "[Symbol.matchAll]", sym_match_all, 1);
    let s = rt.syms.replace;
    sym_method(rt, rp, s, "[Symbol.replace]", sym_replace, 2);
    let s = rt.syms.search;
    sym_method(rt, rp, s, "[Symbol.search]", sym_search, 1);
    let s = rt.syms.split;
    sym_method(rt, rp, s, "[Symbol.split]", sym_split, 2);

    let ip = rt.realm.iterator_proto;
    let sip = new_plain(rt, ip);
    rt.realm.regexp_str_iter_proto = Some(sip);
    method(rt, sip, "next", string_iter_next, 0);
    let tk = Key::Sym(rt.syms.to_string_tag);
    let tv = rt.str_value("RegExp String Iterator");
    rt.define_data(sip, tk, tv, CONFIGURABLE);
}

/// Último casamento bem-sucedido, para as propriedades herdadas
/// `RegExp.$1`..`$9`, `lastMatch`, `leftContext`...
pub(crate) struct LastMatch {
    input: Rc<[u16]>,
    /// O casamento inteiro e os nove primeiros grupos.
    caps: [Option<(u32, u32)>; 10],
    /// Último grupo do padrão (`lastParen`).
    last: Option<(u32, u32)>,
    /// `RegExp.input = "..."`, até o próximo casamento.
    shown: Option<Rc<[u16]>>,
}

fn remember(rt: &mut Runtime, s: &Rc<[u16]>, c: &Captures) {
    let mut caps = [None; 10];
    for (o, g) in caps.iter_mut().zip(c) {
        *o = g.map(|(a, b)| (a as u32, b as u32));
    }
    let last = match c.len() {
        0 | 1 => None,
        n => c[n - 1].map(|(a, b)| (a as u32, b as u32)),
    };
    match &mut rt.regexp_last {
        Some(l) if Rc::ptr_eq(&l.input, s) => {
            l.caps = caps;
            l.last = last;
            l.shown = None;
        }
        l => {
            *l = Some(LastMatch {
                input: s.clone(),
                caps,
                last,
                shown: None,
            })
        }
    }
}

/// As propriedades só respondem no próprio `RegExp` (não em subclasses).
fn legacy_receiver(rt: &mut Runtime, this: Value) -> Result<(), Value> {
    match (this, rt.realm.regexp_ctor) {
        (Value::Object(t), Some(c)) if t == c => Ok(()),
        _ => Err(rt.type_error("RegExp static property accessed on an incompatible receiver")),
    }
}

fn legacy_get(rt: &mut Runtime, this: Value, f: fn(&LastMatch) -> Option<(u32, u32)>) -> NResult {
    legacy_receiver(rt, this)?;
    let u = rt
        .regexp_last
        .as_ref()
        .and_then(|l| f(l).map(|(a, b)| l.input[a as usize..b as usize].to_vec()))
        .unwrap_or_default();
    Ok(rt.units_value(u))
}

fn legacy_input(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    legacy_receiver(rt, this)?;
    let u = rt
        .regexp_last
        .as_ref()
        .map(|l| l.shown.as_ref().unwrap_or(&l.input).to_vec())
        .unwrap_or_default();
    Ok(rt.units_value(u))
}

fn legacy_set_input(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    legacy_receiver(rt, this)?;
    let s = rt.to_string(arg(args, 0))?;
    let u = str_units(rt, s);
    rt.regexp_last
        .get_or_insert_with(|| LastMatch {
            input: Vec::new().into(),
            caps: [None; 10],
            last: None,
            shown: None,
        })
        .shown = Some(u);
    Ok(Value::Undefined)
}

macro_rules! paren {
    ($($name:ident $i:literal),*) => {
        $(fn $name(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
            legacy_get(rt, this, |l| l.caps[$i])
        })*
    };
}
paren!(paren1 1, paren2 2, paren3 3, paren4 4, paren5 5, paren6 6, paren7 7, paren8 8, paren9 9);

fn last_match(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    legacy_get(rt, this, |l| l.caps[0])
}

fn last_paren(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    legacy_get(rt, this, |l| l.last)
}

fn left_context(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    legacy_get(rt, this, |l| l.caps[0].map(|(a, _)| (0, a)))
}

fn right_context(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    legacy_get(rt, this, |l| {
        l.caps[0].map(|(_, b)| (b, l.input.len() as u32))
    })
}

fn legacy_statics(rt: &mut Runtime, c: ObjRef) {
    let gets: [(&str, crate::heap::NativeFn); 17] = [
        ("$1", paren1),
        ("$2", paren2),
        ("$3", paren3),
        ("$4", paren4),
        ("$5", paren5),
        ("$6", paren6),
        ("$7", paren7),
        ("$8", paren8),
        ("$9", paren9),
        ("lastMatch", last_match),
        ("$&", last_match),
        ("lastParen", last_paren),
        ("$+", last_paren),
        ("leftContext", left_context),
        ("$`", left_context),
        ("rightContext", right_context),
        ("$'", right_context),
    ];
    for (name, f) in gets {
        getter(rt, c, name, f);
    }
    for name in ["input", "$_"] {
        let g = rt.make_native(
            &format!("get {name}"),
            legacy_input,
            0,
            false,
            Value::Undefined,
        );
        let s = rt.make_native(
            &format!("set {name}"),
            legacy_set_input,
            1,
            false,
            Value::Undefined,
        );
        let k = key(rt, name);
        rt.define_accessor(
            c,
            k,
            Some(Value::Object(g)),
            Some(Value::Object(s)),
            CONFIGURABLE,
        );
    }
}

/// `RegExp.escape(texto)`.
fn escape(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let Value::String(s) = arg(args, 0) else {
        return Err(rt.type_error("Input argument must be a string"));
    };
    let src = str_units(rt, s);
    let mut out: Vec<u16> = Vec::with_capacity(src.len() + 8);
    let hex = |out: &mut Vec<u16>, c: u16| {
        let t = if c < 0x100 {
            format!("\\x{c:02x}")
        } else {
            format!("\\u{c:04x}")
        };
        out.extend(t.encode_utf16());
    };
    for (i, &c) in src.iter().enumerate() {
        let ch = char::from_u32(c as u32);
        let lone = (0xD800..0xDC00).contains(&c)
            && !src.get(i + 1).is_some_and(|d| (0xDC00..0xE000).contains(d))
            || (0xDC00..0xE000).contains(&c) && !(i > 0 && (0xD800..0xDC00).contains(&src[i - 1]));
        match ch {
            Some(k) if i == 0 && k.is_ascii_alphanumeric() => hex(&mut out, c),
            Some(k) if "^$\\.*+?()[]{}|/".contains(k) => out.extend([0x5C, c]),
            Some('\t') => out.extend("\\t".encode_utf16()),
            Some('\n') => out.extend("\\n".encode_utf16()),
            Some('\u{b}') => out.extend("\\v".encode_utf16()),
            Some('\u{c}') => out.extend("\\f".encode_utf16()),
            Some('\r') => out.extend("\\r".encode_utf16()),
            Some(k) if ",-=<>#&!%:;@~'`\"".contains(k) || k.is_whitespace() || k == '\u{feff}' => {
                hex(&mut out, c)
            }
            _ if lone => hex(&mut out, c),
            _ => out.push(c),
        }
    }
    Ok(rt.units_value(out))
}

fn species(_: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(this)
}

// ------------------------------------------------------------ utilidades

fn regexp_ref(rt: &Runtime, v: Value) -> Option<ObjRef> {
    match v {
        Value::Object(o) if matches!(rt.heap.obj(o).kind, ObjKind::RegExp(_)) => Some(o),
        _ => None,
    }
}

fn this_regexp(rt: &mut Runtime, this: Value, name: &str) -> Result<ObjRef, Value> {
    match regexp_ref(rt, this) {
        Some(o) => Ok(o),
        None => {
            let d = super::console::inspect(rt, this);
            Err(rt.type_error(&format!(
                "Method RegExp.prototype.{name} called on incompatible receiver {d}"
            )))
        }
    }
}

fn prog_of(rt: &Runtime, o: ObjRef) -> Rc<Program> {
    match &rt.heap.obj(o).kind {
        ObjKind::RegExp(r) => r.prog.clone(),
        _ => unreachable!("não é RegExp"),
    }
}

/// Unidades de uma string (com cache da última, para laços de `exec`
/// sobre o mesmo texto grande).
pub(crate) fn str_units(rt: &mut Runtime, s: StrRef) -> Rc<[u16]> {
    if let Some((k, u)) = &rt.units_cache {
        if *k == s {
            return u.clone();
        }
    }
    let u: Rc<[u16]> = rt.heap.str(s).to_units().into();
    if u.len() >= 64 {
        rt.units_cache = Some((s, u.clone()));
    }
    u
}

fn to_length(rt: &mut Runtime, v: Value) -> Result<usize, Value> {
    if let Value::Number(n) = v {
        if (0.0..9e15).contains(&n) {
            return Ok(n as usize);
        }
    }
    let n = rt.to_integer(v)?;
    Ok(if n <= 0.0 {
        0
    } else {
        n.min(9_007_199_254_740_991.0) as usize
    })
}

/// AdvanceStringIndex.
pub(crate) fn advance(s: &[u16], i: usize, unicode: bool) -> usize {
    if !unicode || i + 1 >= s.len() {
        return i + 1;
    }
    if (0xD800..0xDC00).contains(&s[i]) && (0xDC00..0xE000).contains(&s[i + 1]) {
        i + 2
    } else {
        i + 1
    }
}

fn get_last_index(rt: &mut Runtime, r: Value) -> Result<usize, Value> {
    let lk = rt.atoms.last_index;
    let v = rt.get_prop(r, lk)?;
    to_length(rt, v)
}

fn set_last_index(rt: &mut Runtime, r: Value, n: usize) -> Result<(), Value> {
    let lk = rt.atoms.last_index;
    rt.set_prop(r, lk, Value::Number(n as f64), true)
}

fn too_complex(rt: &mut Runtime) -> Value {
    rt.range_error("Maximum regular expression complexity exceeded")
}

fn substr(rt: &mut Runtime, s: StrRef, a: usize, b: usize) -> Value {
    super::string::sub(rt, s, a, b)
}

/// IsRegExp.
pub(crate) fn is_regexp(rt: &mut Runtime, v: Value) -> Result<bool, Value> {
    if !v.is_object() {
        return Ok(false);
    }
    let mk = Key::Sym(rt.syms.match_);
    let m = rt.get_prop(v, mk)?;
    if !m.is_undefined() {
        return Ok(rt.to_boolean(m));
    }
    Ok(regexp_ref(rt, v).is_some())
}

/// `true` se `r` é uma RegExp cujo `exec` é o intrínseco (caminho rápido).
fn pristine(rt: &mut Runtime, r: Value) -> Result<bool, Value> {
    if regexp_ref(rt, r).is_none() {
        return Ok(false);
    }
    let ek = key(rt, "exec");
    let f = rt.get_prop(r, ek)?;
    Ok(rt
        .realm
        .regexp_exec
        .is_some_and(|e| f.same_ref(Value::Object(e))))
}

/// Letras de flags (`Get(R, "flags")`), como texto Rust.
fn flags_text(rt: &mut Runtime, r: Value) -> Result<String, Value> {
    if let Some(o) = regexp_ref(rt, r) {
        if rt.heap.obj(o).proto() == rt.realm.regexp_proto && pristine(rt, r)? {
            // Caminho rápido: getters intrínsecos.
            let fk = key(rt, "flags");
            if rt.heap.find_own(o, fk).is_none() {
                if let ObjKind::RegExp(d) = &rt.heap.obj(o).kind {
                    return Ok(rt.heap.str(d.flags).to_rust());
                }
            }
        }
    }
    let fk = key(rt, "flags");
    let f = rt.get_prop(r, fk)?;
    rt.to_rust(f)
}

// ------------------------------------------------------------ criação

/// RegExpAlloc + RegExpInitialize.
pub(crate) fn regexp_create(
    rt: &mut Runtime,
    proto: Option<ObjRef>,
    pattern: Value,
    flags: Value,
) -> Result<ObjRef, Value> {
    let ps = if pattern.is_undefined() {
        rt.atoms.empty
    } else {
        rt.to_string(pattern)?
    };
    let mark = rt.temp_roots.len();
    rt.temp_roots.push(Value::String(ps));
    let fs = if flags.is_undefined() {
        Ok(rt.atoms.empty)
    } else {
        rt.to_string(flags)
    };
    rt.temp_roots.truncate(mark);
    let fs = fs?;
    let units = rt.heap.str(ps).to_units();
    let ftext = rt.heap.str(fs).to_rust();
    let prog = match regexp::compile(&units, &ftext) {
        Ok(p) => Rc::new(p),
        Err(m) => return Err(rt.syntax_error(&m)),
    };
    Ok(alloc_regexp(rt, proto, ps, fs, prog))
}

fn alloc_regexp(
    rt: &mut Runtime,
    proto: Option<ObjRef>,
    source: StrRef,
    flags: StrRef,
    prog: Rc<Program>,
) -> ObjRef {
    let o = rt.alloc_obj(Object::new(
        proto,
        ObjKind::RegExp(Box::new(RegExpData {
            source,
            flags,
            prog,
        })),
    ));
    let lk = rt.atoms.last_index;
    rt.define_data(o, lk, Value::Number(0.0), WRITABLE);
    o
}

impl Runtime {
    /// Avalia o literal `/.../flags` número `i` de `code`: o programa é
    /// compilado uma vez por literal e compartilhado entre as avaliações.
    pub(crate) fn regexp_literal(&mut self, code: &Rc<Code>, i: u32) -> JsResult<Value> {
        let lit = &code.regexps[i as usize];
        let prog = match lit.prog.get() {
            Some(p) => p.clone(),
            None => {
                let units = self.heap.str(lit.pattern).to_units();
                let f = self.heap.str(lit.flags).to_rust();
                match regexp::compile(&units, &f) {
                    Ok(p) => {
                        let p = Rc::new(p);
                        let _ = lit.prog.set(p.clone());
                        p
                    }
                    Err(m) => return Err(self.syntax_error(&m)),
                }
            }
        };
        let proto = self.realm.regexp_proto;
        let (ps, fs) = (lit.pattern, lit.flags);
        Ok(Value::Object(alloc_regexp(self, proto, ps, fs, prog)))
    }
}

fn regexp_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let pattern = arg(args, 0);
    let flags = arg(args, 1);
    let nt = rt.native_new_target;
    let is_re = is_regexp(rt, pattern)?;
    let ctor = rt.realm.regexp_ctor.map_or(Value::Undefined, Value::Object);
    let new_target = if nt.is_undefined() {
        if is_re && flags.is_undefined() {
            let ck = rt.atoms.constructor;
            let pc = rt.get_prop(pattern, ck)?;
            if pc.same_ref(ctor) {
                return Ok(pattern);
            }
        }
        ctor
    } else {
        nt
    };
    let (p, f) = if let Some(o) = regexp_ref(rt, pattern) {
        let ObjKind::RegExp(d) = &rt.heap.obj(o).kind else {
            unreachable!()
        };
        let (src, fl) = (d.source, d.flags);
        (
            Value::String(src),
            if flags.is_undefined() {
                Value::String(fl)
            } else {
                flags
            },
        )
    } else if is_re {
        let sk = key(rt, "source");
        let src = rt.get_prop(pattern, sk)?;
        let f = if flags.is_undefined() {
            let fk = key(rt, "flags");
            rt.get_prop(pattern, fk)?
        } else {
            flags
        };
        (src, f)
    } else {
        (pattern, flags)
    };
    let dp = rt.realm.regexp_proto;
    let proto = rt.proto_from_ctor(new_target, dp)?;
    Ok(Value::Object(regexp_create(rt, proto, p, f)?))
}

fn compile(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_regexp(rt, this, "compile")?;
    let (pattern, flags) = (arg(args, 0), arg(args, 1));
    let (p, f) = if let Some(po) = regexp_ref(rt, pattern) {
        if !flags.is_undefined() {
            return Err(
                rt.type_error("Cannot supply flags when constructing one RegExp from another")
            );
        }
        let ObjKind::RegExp(d) = &rt.heap.obj(po).kind else {
            unreachable!()
        };
        (Value::String(d.source), Value::String(d.flags))
    } else {
        (pattern, flags)
    };
    let fresh = regexp_create(rt, None, p, f)?;
    let data = std::mem::replace(&mut rt.heap.obj_mut(fresh).kind, ObjKind::Ordinary);
    rt.heap.obj_mut(o).kind = data;
    set_last_index(rt, this, 0)?;
    Ok(this)
}

// ------------------------------------------------------------ execução

/// RegExpBuiltinExec sem montar o resultado: lê/grava `lastIndex` como a
/// especificação e devolve as capturas.
fn exec_raw(rt: &mut Runtime, r: ObjRef, s: &Rc<[u16]>) -> Result<Option<Captures>, Value> {
    let rv = Value::Object(r);
    let li = get_last_index(rt, rv)?;
    let prog = prog_of(rt, r);
    let gy = prog.flags.global || prog.flags.sticky;
    let start = if gy { li } else { 0 };
    if start > s.len() {
        if gy {
            set_last_index(rt, rv, 0)?;
        }
        return Ok(None);
    }
    match prog.exec(s, start) {
        Err(_) => Err(too_complex(rt)),
        Ok(None) => {
            if gy {
                set_last_index(rt, rv, 0)?;
            }
            Ok(None)
        }
        Ok(Some(c)) => {
            if gy {
                let e = c[0].map_or(start, |m| m.1);
                set_last_index(rt, rv, e)?;
            }
            remember(rt, s, &c);
            Ok(Some(c))
        }
    }
}

/// Objeto `groups` (protótipo nulo) ou `undefined` sem grupos nomeados.
fn groups_object(
    rt: &mut Runtime,
    prog: &Program,
    s: StrRef,
    caps: &Captures,
    indices: bool,
) -> Value {
    if prog.names.is_empty() {
        return Value::Undefined;
    }
    let g = new_plain(rt, None);
    let mut seen: Vec<&str> = Vec::new();
    for (name, _) in &prog.names {
        if seen.contains(&name.as_str()) {
            continue;
        }
        seen.push(name);
        let hit = prog
            .names
            .iter()
            .filter(|(n, _)| n == name)
            .find_map(|&(_, gi)| caps.get(gi as usize).copied().flatten());
        let v = match hit {
            Some((a, b)) if indices => {
                let items = vec![Value::Number(a as f64), Value::Number(b as f64)];
                Value::Object(rt.alloc_array(items))
            }
            Some((a, b)) => substr(rt, s, a, b),
            None => Value::Undefined,
        };
        let k = rt.heap.key_from_rust(name);
        rt.define_data(g, k, v, crate::heap::DEFAULT_ATTRS);
    }
    Value::Object(g)
}

/// Monta o array de resultado de `exec`.
fn build_result(rt: &mut Runtime, prog: &Program, s: StrRef, caps: &Captures) -> Value {
    let mut items = Vec::with_capacity(caps.len());
    for c in caps {
        items.push(match *c {
            Some((a, b)) => substr(rt, s, a, b),
            None => Value::Undefined,
        });
    }
    let a = rt.alloc_array(items);
    let idx = caps[0].map_or(0, |m| m.0);
    let ik = rt.atoms.index;
    rt.define_data(a, ik, Value::Number(idx as f64), crate::heap::DEFAULT_ATTRS);
    let ik = rt.atoms.input;
    rt.define_data(a, ik, Value::String(s), crate::heap::DEFAULT_ATTRS);
    let g = groups_object(rt, prog, s, caps, false);
    let gk = rt.atoms.groups;
    rt.define_data(a, gk, g, crate::heap::DEFAULT_ATTRS);
    if prog.flags.has_indices {
        let mut pairs = Vec::with_capacity(caps.len());
        for c in caps {
            pairs.push(match *c {
                Some((x, y)) => {
                    let v = vec![Value::Number(x as f64), Value::Number(y as f64)];
                    Value::Object(rt.alloc_array(v))
                }
                None => Value::Undefined,
            });
        }
        let ia = rt.alloc_array(pairs);
        let g = groups_object(rt, prog, s, caps, true);
        let gk = rt.atoms.groups;
        rt.define_data(ia, gk, g, crate::heap::DEFAULT_ATTRS);
        let k = key(rt, "indices");
        rt.define_data(a, k, Value::Object(ia), crate::heap::DEFAULT_ATTRS);
    }
    Value::Object(a)
}

/// RegExpBuiltinExec completo.
fn builtin_exec(rt: &mut Runtime, r: ObjRef, s: StrRef) -> NResult {
    let u = str_units(rt, s);
    match exec_raw(rt, r, &u)? {
        None => Ok(Value::Null),
        Some(c) => {
            let prog = prog_of(rt, r);
            Ok(build_result(rt, &prog, s, &c))
        }
    }
}

/// RegExpExec(R, S): respeita `exec` sobrescrito.
fn regexp_exec(rt: &mut Runtime, r: Value, s: StrRef) -> NResult {
    let ek = key(rt, "exec");
    let f = rt.get_prop(r, ek)?;
    if rt.is_callable(f) {
        let is_intrinsic = rt
            .realm
            .regexp_exec
            .is_some_and(|e| f.same_ref(Value::Object(e)));
        if is_intrinsic {
            if let Some(o) = regexp_ref(rt, r) {
                return builtin_exec(rt, o, s);
            }
        }
        let res = rt.call_function(f, r, &[Value::String(s)])?;
        if !res.is_object() && !matches!(res, Value::Null) {
            return Err(rt.type_error("object or null expected from RegExp exec"));
        }
        return Ok(res);
    }
    let o = this_regexp(rt, r, "exec")?;
    builtin_exec(rt, o, s)
}

fn exec(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_regexp(rt, this, "exec")?;
    let s = rt.to_string(arg(args, 0))?;
    builtin_exec(rt, o, s)
}

fn test(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("RegExp.prototype.test called on incompatible receiver"));
    }
    let s = rt.to_string(arg(args, 0))?;
    if pristine(rt, this)? {
        let o = regexp_ref(rt, this).expect("regexp");
        let u = str_units(rt, s);
        return Ok(Value::Bool(exec_raw(rt, o, &u)?.is_some()));
    }
    let r = regexp_exec(rt, this, s)?;
    Ok(Value::Bool(!matches!(r, Value::Null)))
}

/// EscapeRegExpPattern.
fn escape_source(src: &[u16]) -> Vec<u16> {
    if src.is_empty() {
        return "(?:)".encode_utf16().collect();
    }
    let mut out = Vec::with_capacity(src.len());
    let mut in_class = false;
    let mut i = 0;
    while i < src.len() {
        let c = src[i];
        match c {
            0x5C => {
                out.push(c);
                if i + 1 < src.len() {
                    i += 1;
                    let d = src[i];
                    match d {
                        0x0A => out.extend("n".encode_utf16()),
                        0x0D => out.extend("r".encode_utf16()),
                        0x2028 => out.extend("u2028".encode_utf16()),
                        0x2029 => out.extend("u2029".encode_utf16()),
                        _ => out.push(d),
                    }
                }
            }
            0x5B => {
                in_class = true;
                out.push(c);
            }
            0x5D => {
                in_class = false;
                out.push(c);
            }
            0x2F if !in_class => out.extend("\\/".encode_utf16()),
            0x0A => out.extend("\\n".encode_utf16()),
            0x0D => out.extend("\\r".encode_utf16()),
            0x2028 => out.extend("\\u2028".encode_utf16()),
            0x2029 => out.extend("\\u2029".encode_utf16()),
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

fn source_get(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    if let Some(o) = regexp_ref(rt, this) {
        let ObjKind::RegExp(d) = &rt.heap.obj(o).kind else {
            unreachable!()
        };
        let u = rt.heap.str(d.source).to_units();
        let e = escape_source(&u);
        return Ok(rt.units_value(e));
    }
    if this.is_object()
        && this.same_ref(
            rt.realm
                .regexp_proto
                .map_or(Value::Undefined, Value::Object),
        )
    {
        return Ok(rt.str_value("(?:)"));
    }
    Err(rt.type_error("RegExp.prototype.source getter called on non-RegExp object"))
}

fn flags_get(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("RegExp.prototype.flags getter called on non-object"));
    }
    let mut s = String::new();
    for (ch, name) in [
        ('d', "hasIndices"),
        ('g', "global"),
        ('i', "ignoreCase"),
        ('m', "multiline"),
        ('s', "dotAll"),
        ('u', "unicode"),
        ('v', "unicodeSets"),
        ('y', "sticky"),
    ] {
        let k = key(rt, name);
        let v = rt.get_prop(this, k)?;
        if rt.to_boolean(v) {
            s.push(ch);
        }
    }
    Ok(rt.str_value(&s))
}

fn flag_get(rt: &mut Runtime, this: Value, name: &str, f: fn(&regexp::Flags) -> bool) -> NResult {
    if let Some(o) = regexp_ref(rt, this) {
        let p = prog_of(rt, o);
        return Ok(Value::Bool(f(&p.flags)));
    }
    if this.is_object()
        && this.same_ref(
            rt.realm
                .regexp_proto
                .map_or(Value::Undefined, Value::Object),
        )
    {
        return Ok(Value::Undefined);
    }
    Err(rt.type_error(&format!(
        "RegExp.prototype.{name} getter called on non-RegExp object"
    )))
}

macro_rules! flag_getter {
    ($f:ident, $name:literal, $field:ident) => {
        fn $f(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
            flag_get(rt, this, $name, |f| f.$field)
        }
    };
}

flag_getter!(global_get, "global", global);
flag_getter!(ignore_case_get, "ignoreCase", ignore_case);
flag_getter!(multiline_get, "multiline", multiline);
flag_getter!(dot_all_get, "dotAll", dot_all);
flag_getter!(unicode_get, "unicode", unicode);
flag_getter!(unicode_sets_get, "unicodeSets", unicode_sets);
flag_getter!(sticky_get, "sticky", sticky);
flag_getter!(has_indices_get, "hasIndices", has_indices);

fn to_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("RegExp.prototype.toString called on non-object"));
    }
    let sk = key(rt, "source");
    let src = rt.get_prop(this, sk)?;
    let mut out: Vec<u16> = vec![b'/' as u16];
    let s = rt.to_string(src)?;
    out.extend(rt.heap.str(s).units());
    out.push(b'/' as u16);
    let fk = key(rt, "flags");
    let f = rt.get_prop(this, fk)?;
    let fs = rt.to_string(f)?;
    out.extend(rt.heap.str(fs).units());
    Ok(rt.units_value(out))
}

// ------------------------------------------------------- substituição

/// De onde vêm os grupos nomeados em `$<nome>`.
pub(crate) enum Named<'a> {
    None,
    /// Direto do programa (caminho rápido).
    Prog(&'a Program, &'a Captures, &'a [u16]),
    /// Objeto `groups` (caminho genérico).
    Obj(Value),
}

/// GetSubstitution: `$$`, `$&`, `` $` ``, `$'`, `$n`, `$nn`, `$<nome>`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn get_substitution(
    rt: &mut Runtime,
    matched: &[u16],
    s: &[u16],
    position: usize,
    captures: &[Option<Vec<u16>>],
    named: &Named,
    repl: &[u16],
    out: &mut Vec<u16>,
) -> Result<(), Value> {
    let m = captures.len();
    let digit = |c: u16| (0x30..=0x39).contains(&c);
    let mut i = 0;
    while i < repl.len() {
        let c = repl[i];
        if c != 0x24 || i + 1 >= repl.len() {
            out.push(c);
            i += 1;
            continue;
        }
        // Cada `$&` pode copiar o texto inteiro.
        rt.check_str_len(out.len())?;
        let d = repl[i + 1];
        match d {
            0x24 => {
                out.push(0x24);
                i += 2;
            }
            0x26 => {
                out.extend_from_slice(matched);
                i += 2;
            }
            0x60 => {
                out.extend_from_slice(&s[..position.min(s.len())]);
                i += 2;
            }
            0x27 => {
                let e = (position + matched.len()).min(s.len());
                out.extend_from_slice(&s[e..]);
                i += 2;
            }
            _ if digit(d) => {
                let one = (d - 0x30) as usize;
                let two = if i + 2 < repl.len() && digit(repl[i + 2]) {
                    Some(one * 10 + (repl[i + 2] - 0x30) as usize)
                } else {
                    None
                };
                let (n, len) = match two {
                    Some(t) if (1..=m).contains(&t) => (t, 3),
                    _ if (1..=m).contains(&one) => (one, 2),
                    _ => {
                        out.push(0x24);
                        i += 1;
                        continue;
                    }
                };
                if let Some(cap) = &captures[n - 1] {
                    out.extend_from_slice(cap);
                }
                i += len;
            }
            0x3C => {
                let close = repl[i + 2..].iter().position(|&u| u == 0x3E);
                match (named, close) {
                    (Named::None, _) | (_, None) => {
                        out.push(0x24);
                        i += 1;
                    }
                    (Named::Prog(prog, caps, input), Some(k)) => {
                        let name = String::from_utf16_lossy(&repl[i + 2..i + 2 + k]);
                        let hit = prog
                            .names
                            .iter()
                            .filter(|(n, _)| *n == name)
                            .find_map(|&(_, gi)| caps.get(gi as usize).copied().flatten());
                        if let Some((a, b)) = hit {
                            out.extend_from_slice(&input[a..b]);
                        }
                        i += k + 3;
                    }
                    (Named::Obj(g), Some(k)) => {
                        let name = rt.units_value(repl[i + 2..i + 2 + k].to_vec());
                        let nk = rt.to_property_key(name)?;
                        let v = rt.get_prop(*g, nk)?;
                        if !v.is_undefined() {
                            let vs = rt.to_string(v)?;
                            out.extend(rt.heap.str(vs).units());
                        }
                        i += k + 3;
                    }
                }
            }
            _ => {
                out.push(0x24);
                i += 1;
            }
        }
    }
    Ok(())
}

fn sym_replace(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("RegExp.prototype[Symbol.replace] called on non-object"));
    }
    let sv = rt.to_string(arg(args, 0))?;
    let su = str_units(rt, sv);
    let rep = arg(args, 1);
    let functional = rt.is_callable(rep);
    let rep_units: Vec<u16> = if functional {
        Vec::new()
    } else {
        let r = rt.to_string(rep)?;
        rt.heap.str(r).to_units()
    };
    if pristine(rt, this)? {
        return replace_fast(rt, this, sv, &su, rep, functional, &rep_units);
    }
    let flags = flags_text(rt, this)?;
    let global = flags.contains('g');
    let full_unicode = flags.contains('u') || flags.contains('v');
    if global {
        set_last_index(rt, this, 0)?;
    }
    // Dentro de nativos, alocações e resultados de chamadas ficam
    // enraizados até o retorno; os valores guardados aqui estão seguros.
    let mut results = Vec::new();
    {
        loop {
            let res = regexp_exec(rt, this, sv)?;
            if matches!(res, Value::Null) {
                break;
            }
            results.push(res);
            if !global {
                break;
            }
            let m0 = super::get_index(rt, res, 0)?;
            let ms = rt.to_string(m0)?;
            if rt.heap.str(ms).is_empty() {
                let li = get_last_index(rt, this)?;
                set_last_index(rt, this, advance(&su, li, full_unicode))?;
            }
        }
        let mut acc: Vec<u16> = Vec::with_capacity(su.len());
        let mut next = 0usize;
        for &res in &results {
            let n_caps = super::length_of(rt, res)?.max(1) - 1;
            let m0 = super::get_index(rt, res, 0)?;
            let ms = rt.to_string(m0)?;
            let matched = rt.heap.str(ms).to_units();
            let ik = rt.atoms.index;
            let pv = rt.get_prop(res, ik)?;
            let pos = rt.to_integer(pv)?.clamp(0.0, su.len() as f64) as usize;
            let mut caps: Vec<Option<Vec<u16>>> = Vec::with_capacity(n_caps);
            let mut cap_vals = Vec::with_capacity(n_caps);
            for n in 1..=n_caps {
                let c = super::get_index(rt, res, n)?;
                if c.is_undefined() {
                    caps.push(None);
                    cap_vals.push(Value::Undefined);
                } else {
                    let cs = rt.to_string(c)?;
                    caps.push(Some(rt.heap.str(cs).to_units()));
                    cap_vals.push(Value::String(cs));
                }
            }
            let gk = rt.atoms.groups;
            let groups = rt.get_prop(res, gk)?;
            let mut replacement = Vec::new();
            if functional {
                let mut fargs = vec![Value::String(ms)];
                fargs.extend(cap_vals);
                fargs.push(Value::Number(pos as f64));
                fargs.push(Value::String(sv));
                if !groups.is_undefined() {
                    fargs.push(groups);
                }
                let rv = rt.call_function(rep, Value::Undefined, &fargs)?;
                let rs = rt.to_string(rv)?;
                replacement.extend(rt.heap.str(rs).units());
            } else {
                let named = if groups.is_undefined() {
                    Named::None
                } else {
                    let go = rt.to_object(groups)?;
                    Named::Obj(Value::Object(go))
                };
                get_substitution(
                    rt,
                    &matched,
                    &su,
                    pos,
                    &caps,
                    &named,
                    &rep_units,
                    &mut replacement,
                )?;
            }
            if pos >= next {
                acc.extend_from_slice(&su[next..pos]);
                acc.extend_from_slice(&replacement);
                rt.check_str_len(acc.len())?;
                next = pos + matched.len();
            }
        }
        if next < su.len() {
            acc.extend_from_slice(&su[next..]);
        }
        Ok(rt.units_value(acc))
    }
}

fn replace_fast(
    rt: &mut Runtime,
    this: Value,
    sv: StrRef,
    su: &Rc<[u16]>,
    rep: Value,
    functional: bool,
    rep_units: &[u16],
) -> NResult {
    let o = regexp_ref(rt, this).expect("regexp");
    let prog = prog_of(rt, o);
    let global = prog.flags.global;
    let full_unicode = prog.flags.full_unicode();
    if global {
        set_last_index(rt, this, 0)?;
    }
    let mut results: Vec<Captures> = Vec::new();
    while let Some(c) = exec_raw(rt, o, su)? {
        let (a, b) = c[0].unwrap_or((0, 0));
        results.push(c);
        if !global {
            break;
        }
        if a == b {
            let li = get_last_index(rt, this)?;
            set_last_index(rt, this, advance(su, li, full_unicode))?;
        }
    }
    if results.is_empty() {
        return Ok(Value::String(sv));
    }
    // Substituição simples sem `$`: evita alocar as capturas.
    let plain = !functional && !rep_units.contains(&0x24);
    let mut acc: Vec<u16> = Vec::with_capacity(su.len());
    let mut next = 0usize;
    for c in &results {
        let (pos, end) = c[0].unwrap_or((0, 0));
        if pos < next {
            continue;
        }
        acc.extend_from_slice(&su[next..pos]);
        next = end;
        rt.check_str_len(acc.len())?;
        if plain {
            acc.extend_from_slice(rep_units);
            continue;
        }
        if functional {
            let mut fargs = Vec::with_capacity(c.len() + 3);
            for g in c {
                fargs.push(match *g {
                    Some((a, b)) => substr(rt, sv, a, b),
                    None => Value::Undefined,
                });
            }
            fargs.push(Value::Number(pos as f64));
            fargs.push(Value::String(sv));
            let g = groups_object(rt, &prog, sv, c, false);
            if !g.is_undefined() {
                fargs.push(g);
            }
            let rv = rt.call_function(rep, Value::Undefined, &fargs)?;
            let rs = rt.to_string(rv)?;
            acc.extend(rt.heap.str(rs).units());
        } else {
            let caps: Vec<Option<Vec<u16>>> = c[1..]
                .iter()
                .map(|g| g.map(|(a, b)| su[a..b].to_vec()))
                .collect();
            let named = if prog.names.is_empty() {
                Named::None
            } else {
                Named::Prog(&prog, c, su)
            };
            get_substitution(
                rt,
                &su[pos..end],
                su,
                pos,
                &caps,
                &named,
                rep_units,
                &mut acc,
            )?;
        }
    }
    if next < su.len() {
        acc.extend_from_slice(&su[next..]);
    }
    rt.check_str_len(acc.len())?;
    Ok(rt.units_value(acc))
}

// ------------------------------------------------------ match / search

fn sym_match(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("RegExp.prototype[Symbol.match] called on non-object"));
    }
    let sv = rt.to_string(arg(args, 0))?;
    if pristine(rt, this)? {
        let o = regexp_ref(rt, this).expect("regexp");
        let prog = prog_of(rt, o);
        if !prog.flags.global {
            return builtin_exec(rt, o, sv);
        }
        let su = str_units(rt, sv);
        set_last_index(rt, this, 0)?;
        let mut out = Vec::new();
        while let Some(c) = exec_raw(rt, o, &su)? {
            let (a, b) = c[0].unwrap_or((0, 0));
            let v = substr(rt, sv, a, b);
            out.push(v);
            if a == b {
                let li = get_last_index(rt, this)?;
                set_last_index(rt, this, advance(&su, li, prog.flags.full_unicode()))?;
            }
        }
        if out.is_empty() {
            return Ok(Value::Null);
        }
        return Ok(Value::Object(rt.alloc_array(out)));
    }
    let flags = flags_text(rt, this)?;
    if !flags.contains('g') {
        return regexp_exec(rt, this, sv);
    }
    let full_unicode = flags.contains('u') || flags.contains('v');
    set_last_index(rt, this, 0)?;
    let a = rt.alloc_array(Vec::new());
    let mut n = 0usize;
    loop {
        let res = regexp_exec(rt, this, sv)?;
        if matches!(res, Value::Null) {
            return Ok(if n == 0 {
                Value::Null
            } else {
                Value::Object(a)
            });
        }
        let m0 = super::get_index(rt, res, 0)?;
        let ms = rt.to_string(m0)?;
        rt.heap.obj_mut(a).elements_mut().push(Value::String(ms));
        n += 1;
        if rt.heap.str(ms).is_empty() {
            let li = get_last_index(rt, this)?;
            let su = str_units(rt, sv);
            set_last_index(rt, this, advance(&su, li, full_unicode))?;
        }
    }
}

fn sym_search(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("RegExp.prototype[Symbol.search] called on non-object"));
    }
    let sv = rt.to_string(arg(args, 0))?;
    let lk = rt.atoms.last_index;
    let prev = rt.get_prop(this, lk)?;
    if !rt.same_value(prev, Value::Number(0.0)) {
        rt.set_prop(this, lk, Value::Number(0.0), true)?;
    }
    let idx = if pristine(rt, this)? {
        let o = regexp_ref(rt, this).expect("regexp");
        let su = str_units(rt, sv);
        exec_raw(rt, o, &su)?.map_or(-1.0, |c| c[0].map_or(0, |m| m.0) as f64)
    } else {
        let res = regexp_exec(rt, this, sv)?;
        if matches!(res, Value::Null) {
            -1.0
        } else {
            let ik = rt.atoms.index;
            let v = rt.get_prop(res, ik)?;
            rt.to_number(v)?
        }
    };
    let cur = rt.get_prop(this, lk)?;
    if !rt.same_value(cur, prev) {
        rt.set_prop(this, lk, prev, true)?;
    }
    Ok(Value::Number(idx))
}

fn sym_match_all(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("RegExp.prototype[Symbol.matchAll] called on non-object"));
    }
    let sv = rt.to_string(arg(args, 0))?;
    let default = rt.realm.regexp_ctor.map_or(Value::Undefined, Value::Object);
    let c = super::species_constructor(rt, this, default)?;
    let flags = flags_text(rt, this)?;
    let fv = rt.str_value(&flags);
    let matcher = if c.same_ref(default) && regexp_ref(rt, this).is_some() {
        let ObjKind::RegExp(d) = &rt.heap.obj(regexp_ref(rt, this).expect("re")).kind else {
            unreachable!()
        };
        let src = d.source;
        let proto = rt.realm.regexp_proto;
        Value::Object(regexp_create(rt, proto, Value::String(src), fv)?)
    } else {
        rt.construct_with(c, &[this, fv], c)?
    };
    let li = get_last_index(rt, this)?;
    set_last_index(rt, matcher, li)?;
    let bits =
        flags.contains('g') as usize | ((flags.contains('u') || flags.contains('v')) as usize) << 1;
    let p = rt.realm.regexp_str_iter_proto;
    let it = rt.alloc_obj(Object::new(
        p,
        ObjKind::NativeIter(Box::new(NativeIter {
            tag: ITER_REGEXP_STRING,
            kind: IterKind::Values,
            target: Value::String(sv),
            index: bits,
            done: false,
            extra: vec![matcher],
        })),
    ));
    Ok(Value::Object(it))
}

fn string_iter_next(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let Value::Object(o) = this else {
        return Err(rt.type_error("next method called on incompatible receiver"));
    };
    let (sv, bits, done, r) = match &rt.heap.obj(o).kind {
        ObjKind::NativeIter(n) if n.tag == ITER_REGEXP_STRING => {
            (n.target, n.index, n.done, n.extra[0])
        }
        _ => return Err(rt.type_error("next method called on incompatible receiver")),
    };
    if done {
        return Ok(rt.iter_result(Value::Undefined, true));
    }
    let Value::String(s) = sv else { unreachable!() };
    let res = regexp_exec(rt, r, s)?;
    let set_done = |rt: &mut Runtime| {
        if let ObjKind::NativeIter(n) = &mut rt.heap.obj_mut(o).kind {
            n.done = true;
        }
    };
    if matches!(res, Value::Null) {
        set_done(rt);
        return Ok(rt.iter_result(Value::Undefined, true));
    }
    if bits & 1 != 0 {
        let m0 = super::get_index(rt, res, 0)?;
        let ms = rt.to_string(m0)?;
        if rt.heap.str(ms).is_empty() {
            let li = get_last_index(rt, r)?;
            let su = str_units(rt, s);
            set_last_index(rt, r, advance(&su, li, bits & 2 != 0))?;
        }
    } else {
        set_done(rt);
    }
    Ok(rt.iter_result(res, false))
}

// ------------------------------------------------------------- split

fn sym_split(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("RegExp.prototype[Symbol.split] called on non-object"));
    }
    let sv = rt.to_string(arg(args, 0))?;
    let default = rt.realm.regexp_ctor.map_or(Value::Undefined, Value::Object);
    let c = super::species_constructor(rt, this, default)?;
    let flags = flags_text(rt, this)?;
    let unicode = flags.contains('u') || flags.contains('v');
    let lim = arg(args, 1);
    let fast = c.same_ref(default) && pristine(rt, this)?;
    let splitter = if fast {
        Value::Undefined
    } else {
        let nf = if flags.contains('y') {
            flags.clone()
        } else {
            format!("{flags}y")
        };
        let nfv = rt.str_value(&nf);
        rt.construct_with(c, &[this, nfv], c)?
    };
    let limit = if lim.is_undefined() {
        u32::MAX as usize
    } else {
        rt.to_uint32(lim)? as usize
    };
    let a = rt.alloc_array(Vec::new());
    if limit == 0 {
        return Ok(Value::Object(a));
    }
    let su = str_units(rt, sv);
    let size = su.len();
    let push = |rt: &mut Runtime, v: Value| -> bool {
        rt.heap.obj_mut(a).elements_mut().push(v);
        rt.heap.obj(a).elements().len() >= limit
    };
    if fast {
        let o = regexp_ref(rt, this).expect("regexp");
        let prog = prog_of(rt, o);
        if size == 0 {
            let m = prog.exec(&su, 0).map_err(|_| too_complex(rt))?;
            if m.is_none() {
                push(rt, Value::String(sv));
            }
            return Ok(Value::Object(a));
        }
        let (mut p, mut q) = (0usize, 0usize);
        while q < size {
            let m = prog.exec(&su, q).map_err(|_| too_complex(rt))?;
            let Some(caps) = m else {
                if prog.flags.sticky {
                    q = advance(&su, q, unicode);
                    continue;
                }
                break;
            };
            let (ms, e) = caps[0].unwrap_or((q, q));
            if ms >= size {
                break;
            }
            let e = e.min(size);
            if e == p {
                q = advance(&su, ms, unicode);
                continue;
            }
            let v = substr(rt, sv, p, ms);
            if push(rt, v) {
                return Ok(Value::Object(a));
            }
            p = e;
            for g in &caps[1..] {
                let v = match *g {
                    Some((x, y)) => substr(rt, sv, x, y),
                    None => Value::Undefined,
                };
                if push(rt, v) {
                    return Ok(Value::Object(a));
                }
            }
            q = p;
        }
        let v = substr(rt, sv, p, size);
        push(rt, v);
        return Ok(Value::Object(a));
    }
    if size == 0 {
        let z = regexp_exec(rt, splitter, sv)?;
        if matches!(z, Value::Null) {
            push(rt, Value::String(sv));
        }
        return Ok(Value::Object(a));
    }
    let (mut p, mut q) = (0usize, 0usize);
    while q < size {
        set_last_index(rt, splitter, q)?;
        let z = regexp_exec(rt, splitter, sv)?;
        if matches!(z, Value::Null) {
            q = advance(&su, q, unicode);
            continue;
        }
        let e = get_last_index(rt, splitter)?.min(size);
        if e == p {
            q = advance(&su, q, unicode);
            continue;
        }
        let v = substr(rt, sv, p, q);
        if push(rt, v) {
            return Ok(Value::Object(a));
        }
        p = e;
        let n = super::length_of(rt, z)?.max(1) - 1;
        for i in 1..=n {
            let v = super::get_index(rt, z, i)?;
            if push(rt, v) {
                return Ok(Value::Object(a));
            }
        }
        q = p;
    }
    let v = substr(rt, sv, p, size);
    push(rt, v);
    Ok(Value::Object(a))
}
