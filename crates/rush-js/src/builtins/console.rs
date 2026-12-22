//! `console` e a formatação de valores para exibição (estilo Node/Chrome).
//!
//! A exibição nunca chama código JS (getters aparecem como `[Getter]`), para
//! poder ser usada em mensagens de erro sem efeitos colaterais.

use crate::heap::{ObjKind, ENUMERABLE};
use crate::numconv;
use crate::value::{Key, ObjRef, Value};
use crate::vm::props::OwnProp;
use crate::vm::{ConsoleLevel, Runtime};

use super::{arg, method, new_plain, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let c = new_plain(rt, op);
    method(rt, c, "log", log, 0);
    method(rt, c, "info", info, 0);
    method(rt, c, "warn", warn, 0);
    method(rt, c, "error", error, 0);
    method(rt, c, "debug", debug, 0);
    method(rt, c, "trace", trace, 0);
    method(rt, c, "dir", dir, 0);
    method(rt, c, "table", table, 0);
    method(rt, c, "group", group, 0);
    method(rt, c, "groupCollapsed", group, 0);
    method(rt, c, "groupEnd", group_end, 0);
    method(rt, c, "time", noop, 0);
    method(rt, c, "timeEnd", noop, 0);
    method(rt, c, "timeLog", noop, 0);
    method(rt, c, "timeStamp", noop, 0);
    method(rt, c, "count", noop, 0);
    method(rt, c, "clear", clear, 0);
    method(rt, c, "assert", assert, 0);
    let g = rt.global_obj();
    super::hidden(rt, g, "console", Value::Object(c));
}

fn noop(_: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    Ok(Value::Undefined)
}

fn emit(rt: &mut Runtime, level: ConsoleLevel, kind: &'static str, args: &[Value]) -> NResult {
    let msg = format_args(rt, args)?;
    rt.console_out(level, &msg);
    rt.console_values(kind, &msg, args);
    Ok(Value::Undefined)
}

fn log(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Log, "log", args)
}
fn info(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Info, "info", args)
}
fn warn(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Warn, "warn", args)
}
fn error(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Error, "error", args)
}
fn debug(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Debug, "debug", args)
}
fn trace(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Debug, "trace", args)
}
fn dir(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Log, "dir", args)
}
fn table(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Log, "table", args)
}
fn group(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Log, "group", args)
}
fn group_end(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    rt.console_values("groupEnd", "", &[]);
    Ok(Value::Undefined)
}
fn clear(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    rt.console_values("clear", "", &[]);
    Ok(Value::Undefined)
}

fn assert(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    if rt.to_boolean(arg(args, 0)) {
        return Ok(Value::Undefined);
    }
    let mut msg = "Assertion failed".to_string();
    if args.len() > 1 {
        msg.push_str(": ");
        msg.push_str(&format_args(rt, &args[1..])?);
    }
    rt.console_out(ConsoleLevel::Error, &msg);
    let rest = if args.len() > 1 { &args[1..] } else { &[] };
    rt.console_values("assert", &msg, rest);
    Ok(Value::Undefined)
}

/// Junta os argumentos como o `console.log` (com `%s`, `%d`, `%o`...).
fn format_args(rt: &mut Runtime, args: &[Value]) -> Result<String, Value> {
    let mut out = String::new();
    let mut rest = args;
    if let Some(Value::String(s)) = args.first() {
        let f = rt.heap.str(*s).to_rust();
        if f.contains('%') && args.len() > 1 {
            let mut i = 1;
            let mut chars = f.chars().peekable();
            while let Some(c) = chars.next() {
                if c != '%' {
                    out.push(c);
                    continue;
                }
                match chars.peek().copied() {
                    Some('%') => {
                        chars.next();
                        out.push('%');
                    }
                    Some(t @ ('s' | 'd' | 'i' | 'f' | 'o' | 'O' | 'j' | 'c')) if i < args.len() => {
                        chars.next();
                        let v = args[i];
                        i += 1;
                        match t {
                            's' => match v {
                                Value::String(_) => out.push_str(&inspect(rt, v)),
                                _ => out.push_str(&inspect_nested(rt, v, 1)),
                            },
                            'd' | 'i' => {
                                let n = match v {
                                    Value::Object(_) => f64::NAN,
                                    _ => rt.to_number(v)?,
                                };
                                let n = if t == 'i' { n.trunc() } else { n };
                                out.push_str(&numconv::number_to_string(n));
                            }
                            'f' => {
                                let n = rt.to_number(v)?;
                                out.push_str(&numconv::number_to_string(n));
                            }
                            'c' => {}
                            _ => out.push_str(&inspect_nested(rt, v, 0)),
                        }
                    }
                    _ => out.push('%'),
                }
            }
            rest = &args[i..];
            for v in rest {
                out.push(' ');
                let s = inspect(rt, *v);
                out.push_str(&s);
            }
            return Ok(out);
        }
    }
    for (i, v) in rest.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let s = inspect(rt, *v);
        out.push_str(&s);
    }
    Ok(out)
}

/// Exibição de um valor: strings sem aspas no nível de cima.
pub(crate) fn inspect(rt: &mut Runtime, v: Value) -> String {
    match v {
        Value::String(s) => rt.heap.str(s).to_rust(),
        _ => inspect_nested(rt, v, 0),
    }
}

/// Exibição com aspas em strings (valor dentro de objeto/array).
fn inspect_nested(rt: &mut Runtime, v: Value, depth: usize) -> String {
    let mut seen = Vec::new();
    let mut out = String::new();
    fmt_value(rt, v, depth, &mut seen, &mut out);
    out
}

fn fmt_number(n: f64) -> String {
    if n == 0.0 && n.is_sign_negative() {
        "-0".to_string()
    } else {
        numconv::number_to_string(n)
    }
}

fn quote(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(q);
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\\' => out.push_str("\\\\"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

fn is_ident(s: &str) -> bool {
    let mut cs = s.chars();
    match cs.next() {
        Some(c) if c.is_alphabetic() || c == '_' || c == '$' => {}
        _ => return false,
    }
    cs.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

fn fmt_key(rt: &Runtime, k: Key) -> String {
    match k {
        Key::Index(i) => i.to_string(),
        Key::Str(s) => {
            let t = rt.heap.str(s).to_rust();
            if is_ident(&t) {
                t
            } else {
                quote(&t)
            }
        }
        Key::Sym(_) => format!("[{}]", rt.key_display(k)),
    }
}

fn fn_name(rt: &mut Runtime, o: ObjRef) -> String {
    let nk = rt.atoms.name;
    match crate::vm::props::get_data_quiet(rt, o, nk) {
        Some(Value::String(s)) => rt.heap.str(s).to_rust(),
        _ => String::new(),
    }
}

fn fmt_value(rt: &mut Runtime, v: Value, depth: usize, seen: &mut Vec<ObjRef>, out: &mut String) {
    match v {
        Value::Undefined | Value::Empty => out.push_str("undefined"),
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&fmt_number(n)),
        Value::String(s) => {
            let t = rt.heap.str(s).to_rust();
            out.push_str(&quote(&t));
        }
        Value::Symbol(_) => {
            if let Value::Symbol(s) = v {
                out.push_str(&rt.key_display(Key::Sym(s)));
            }
        }
        Value::BigInt(b) => {
            out.push_str(&rt.heap.big(b).to_string_radix(10));
            out.push('n');
        }
        Value::Object(o) => fmt_object(rt, o, depth, seen, out),
    }
}

fn fmt_object(rt: &mut Runtime, o: ObjRef, depth: usize, seen: &mut Vec<ObjRef>, out: &mut String) {
    if seen.contains(&o) {
        out.push_str("[Circular]");
        return;
    }
    let mut prefix = String::new();
    let mut is_array = false;
    // Itens internos (Map, Set, arrays tipados...) mostrados antes das chaves.
    let mut pre: Vec<String> = Vec::new();
    let mut skip_index = false;
    let mut braces = false;
    if let Some(done) = fmt_special(rt, o, depth, seen, out, &mut prefix, &mut pre) {
        if done {
            return;
        }
        skip_index = true;
        braces = matches!(
            rt.heap.obj(o).kind,
            ObjKind::Map(_) | ObjKind::Set(_) | ObjKind::Promise(_) | ObjKind::ArrayBuffer(_)
        );
        is_array = !braces;
    }
    match &rt.heap.obj(o).kind {
        ObjKind::Function(c) => {
            let is_class = matches!(
                c.ctor,
                crate::heap::CtorKind::Base | crate::heap::CtorKind::Derived
            );
            let n = fn_name(rt, o);
            let head = if is_class {
                format!("[class {}]", if n.is_empty() { "(anonymous)" } else { &n })
            } else if n.is_empty() {
                "[Function (anonymous)]".to_string()
            } else {
                format!("[Function: {n}]")
            };
            if !has_visible_keys(rt, o) {
                out.push_str(&head);
                return;
            }
            prefix = head;
        }
        ObjKind::Native(_) | ObjKind::Bound(_) => {
            let n = fn_name(rt, o);
            let head = if n.is_empty() {
                "[Function (anonymous)]".to_string()
            } else {
                format!("[Function: {n}]")
            };
            if !has_visible_keys(rt, o) {
                out.push_str(&head);
                return;
            }
            prefix = head;
        }
        ObjKind::Error => {
            let sk = rt.atoms.stack;
            let s = match crate::vm::props::get_data_quiet(rt, o, sk) {
                Some(Value::String(s)) => rt.heap.str(s).to_rust(),
                _ => {
                    let nk = rt.atoms.name;
                    let mk = rt.atoms.message;
                    let n = match crate::vm::props::get_data_quiet(rt, o, nk) {
                        Some(Value::String(s)) => rt.heap.str(s).to_rust(),
                        _ => "Error".into(),
                    };
                    let m = match crate::vm::props::get_data_quiet(rt, o, mk) {
                        Some(Value::String(s)) => rt.heap.str(s).to_rust(),
                        _ => String::new(),
                    };
                    if m.is_empty() {
                        n
                    } else {
                        format!("{n}: {m}")
                    }
                }
            };
            if depth > 0 {
                out.push('[');
                out.push_str(s.lines().next().unwrap_or(""));
                out.push(']');
            } else {
                out.push_str(&s);
            }
            return;
        }
        ObjKind::Boolean(b) => prefix = format!("[Boolean: {b}]"),
        ObjKind::Number(n) => prefix = format!("[Number: {}]", fmt_number(*n)),
        ObjKind::String(s) => {
            let t = rt.heap.str(*s).to_rust();
            prefix = format!("[String: {}]", quote(&t));
        }
        ObjKind::Symbol(s) => prefix = format!("[Symbol: {}]", rt.key_display(Key::Sym(*s))),
        ObjKind::Array => is_array = true,
        ObjKind::Arguments => prefix = "[Arguments]".into(),
        ObjKind::ArrayIter(_) => prefix = "Object [Array Iterator]".into(),
        ObjKind::StringIter(_) => prefix = "Object [String Iterator]".into(),
        _ => {}
    }
    if depth > 2 {
        out.push_str(if is_array { "[Array]" } else { "[Object]" });
        return;
    }
    seen.push(o);
    let mut parts: Vec<String> = std::mem::take(&mut pre);
    let mut total_len = 0;
    if skip_index {
        // Itens já formatados por `fmt_special`.
    } else if is_array {
        let els = rt.heap.obj(o).elements().to_vec();
        let mut holes = 0;
        for (i, e) in els.iter().enumerate() {
            if i >= 100 {
                parts.push(format!("... {} more items", els.len() - 100));
                break;
            }
            if e.is_empty() {
                holes += 1;
                continue;
            }
            if holes > 0 {
                parts.push(format!(
                    "<{holes} empty item{}>",
                    if holes > 1 { "s" } else { "" }
                ));
                holes = 0;
            }
            let mut s = String::new();
            fmt_value(rt, *e, depth + 1, seen, &mut s);
            parts.push(s);
        }
        if holes > 0 {
            parts.push(format!(
                "<{holes} empty item{}>",
                if holes > 1 { "s" } else { "" }
            ));
        }
    } else if matches!(rt.heap.obj(o).kind, ObjKind::Arguments) {
        let els = rt.heap.obj(o).elements().to_vec();
        for e in els {
            let mut s = String::new();
            fmt_value(rt, e, depth + 1, seen, &mut s);
            parts.push(s);
        }
        is_array = true;
    }
    let keys = rt.own_keys_attrs(o);
    for (k, a) in keys {
        if a & ENUMERABLE == 0 {
            continue;
        }
        if is_array || skip_index {
            if let Key::Index(_) = k {
                continue;
            }
        }
        if let (ObjKind::String(_), Key::Index(_)) = (&rt.heap.obj(o).kind, k) {
            continue;
        }
        let ks = fmt_key(rt, k);
        let val = match rt.get_own(o, k) {
            Some(OwnProp::Data(v, _)) => {
                let mut s = String::new();
                fmt_value(rt, v, depth + 1, seen, &mut s);
                s
            }
            Some(OwnProp::Accessor(g, s, _)) => match (g.is_undefined(), s.is_undefined()) {
                (false, false) => "[Getter/Setter]".into(),
                (false, true) => "[Getter]".into(),
                _ => "[Setter]".into(),
            },
            None => continue,
        };
        parts.push(format!("{ks}: {val}"));
    }
    seen.pop();
    for p in &parts {
        total_len += p.len() + 2;
    }
    let class_prefix = if prefix.is_empty() && !is_array {
        class_name(rt, o)
    } else {
        None
    };
    let multiline = total_len > 72 || parts.iter().any(|p| p.contains('\n'));
    let (open, close) = if is_array && !braces {
        ("[", "]")
    } else {
        ("{", "}")
    };
    if let Some(cn) = class_prefix {
        out.push_str(&cn);
        out.push(' ');
    } else if !prefix.is_empty() {
        out.push_str(&prefix);
        if parts.is_empty() && !skip_index {
            return;
        }
        out.push(' ');
    }
    if parts.is_empty() {
        out.push_str(open);
        out.push_str(close);
        return;
    }
    if multiline {
        let ind = "  ".repeat(depth + 1);
        out.push_str(open);
        out.push('\n');
        for (i, p) in parts.iter().enumerate() {
            out.push_str(&ind);
            out.push_str(&p.replace('\n', &format!("\n{}", "  ")));
            if i + 1 < parts.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str(&"  ".repeat(depth));
        out.push_str(close);
    } else {
        out.push_str(open);
        out.push(' ');
        out.push_str(&parts.join(", "));
        out.push(' ');
        out.push_str(close);
    }
}

/// Tipos com estado interno visível. `Some(true)`: já escreveu tudo;
/// `Some(false)`: preencheu `prefix`/`pre` e segue com as chaves comuns.
fn fmt_special(
    rt: &mut Runtime,
    o: ObjRef,
    depth: usize,
    seen: &mut Vec<ObjRef>,
    out: &mut String,
    prefix: &mut String,
    pre: &mut Vec<String>,
) -> Option<bool> {
    enum S {
        Map(bool),
        Promise,
        RegExp,
        Date(f64),
        Big,
        Proxy(Value),
        Typed(&'static str),
        Buffer,
        Weak(&'static str),
        Tagged,
        Namespace,
    }
    let s = match &rt.heap.obj(o).kind {
        ObjKind::Map(_) => S::Map(false),
        ObjKind::Set(_) => S::Map(true),
        ObjKind::Promise(_) => S::Promise,
        ObjKind::RegExp(_) => S::RegExp,
        ObjKind::Date(t) => S::Date(*t),
        ObjKind::BigInt(_) => S::Big,
        ObjKind::Proxy(p) if p.native.is_none() => S::Proxy(p.target),
        ObjKind::TypedArray(t) => S::Typed(ta_name(t.kind)),
        ObjKind::ArrayBuffer(_) => S::Buffer,
        ObjKind::WeakMap(_) => S::Weak("WeakMap"),
        ObjKind::WeakSet(_) => S::Weak("WeakSet"),
        ObjKind::WeakRef(_) => S::Weak("WeakRef"),
        ObjKind::FinReg(_) => S::Weak("FinalizationRegistry"),
        ObjKind::Coroutine(_) | ObjKind::NativeIter(_) | ObjKind::DataView(_) => S::Tagged,
        ObjKind::Namespace(_) => S::Namespace,
        _ => return None,
    };
    let deep = depth > 2;
    match s {
        S::Map(is_set) => {
            let name = if is_set { "Set" } else { "Map" };
            let n = match &rt.heap.obj(o).kind {
                ObjKind::Map(m) | ObjKind::Set(m) => m.live(),
                _ => 0,
            };
            *prefix = format!("{name}({n})");
            if deep {
                out.push_str(&format!("[{name}]"));
                return Some(true);
            }
            seen.push(o);
            let entries = super::collections::live_entries(rt, o);
            for (k, v) in entries.iter().take(100) {
                let mut t = String::new();
                fmt_value(rt, *k, depth + 1, seen, &mut t);
                if !is_set {
                    t.push_str(" => ");
                    fmt_value(rt, *v, depth + 1, seen, &mut t);
                }
                pre.push(t);
            }
            if entries.len() > 100 {
                pre.push(format!("... {} more items", entries.len() - 100));
            }
            seen.pop();
            Some(false)
        }
        S::Promise => {
            *prefix = "Promise".into();
            let (st, r) = match &rt.heap.obj(o).kind {
                ObjKind::Promise(p) => (p.state, p.result),
                _ => return None,
            };
            let mut t = String::new();
            match st {
                crate::heap::PState::Pending => t.push_str("<pending>"),
                crate::heap::PState::Fulfilled => fmt_value(rt, r, depth + 1, seen, &mut t),
                crate::heap::PState::Rejected => {
                    t.push_str("<rejected> ");
                    fmt_value(rt, r, depth + 1, seen, &mut t);
                }
            }
            pre.push(t);
            Some(false)
        }
        S::RegExp => {
            let (src, fl) = match &rt.heap.obj(o).kind {
                ObjKind::RegExp(r) => (r.source, r.flags),
                _ => return None,
            };
            out.push('/');
            out.push_str(&rt.heap.str(src).to_rust());
            out.push('/');
            out.push_str(&rt.heap.str(fl).to_rust());
            Some(true)
        }
        S::Date(t) => {
            if t.is_nan() {
                out.push_str("Invalid Date");
            } else {
                out.push_str(&super::date::iso_string(t));
            }
            Some(true)
        }
        S::Big => {
            let b = match &rt.heap.obj(o).kind {
                ObjKind::BigInt(b) => *b,
                _ => return None,
            };
            out.push_str(&format!(
                "[BigInt: {}n]",
                rt.heap.big(b).to_string_radix(10)
            ));
            Some(true)
        }
        S::Proxy(t) => {
            // Como o Node: mostra o alvo, sem disparar armadilhas.
            match t {
                Value::Object(_) => fmt_value(rt, t, depth, seen, out),
                _ => out.push_str("<Revoked Proxy>"),
            }
            Some(true)
        }
        S::Typed(name) => {
            let n = rt.typed_array_len(o);
            *prefix = format!("{name}({n})");
            if deep {
                out.push_str(&format!("[{name}]"));
                return Some(true);
            }
            for i in 0..n.min(100) {
                let v = rt.typed_array_get(o, i);
                let mut t = String::new();
                fmt_value(rt, v, depth + 1, seen, &mut t);
                pre.push(t);
            }
            if n > 100 {
                pre.push(format!("... {} more items", n - 100));
            }
            Some(false)
        }
        S::Buffer => {
            *prefix = "ArrayBuffer".into();
            let (bytes, len) = match &rt.heap.obj(o).kind {
                ObjKind::ArrayBuffer(b) => (
                    b.copy_range(0, b.byte_len().min(50))
                        .unwrap_or_default()
                        .iter()
                        .map(|x| format!("{x:02x}"))
                        .collect::<Vec<_>>(),
                    b.byte_len(),
                ),
                _ => return None,
            };
            let more = if len > 50 {
                format!(" ... {} more bytes", len - 50)
            } else {
                String::new()
            };
            pre.push(format!("[Uint8Contents]: <{}{more}>", bytes.join(" ")));
            pre.push(format!("byteLength: {len}"));
            Some(false)
        }
        S::Weak(name) => {
            out.push_str(name);
            out.push_str(" { <items unknown> }");
            Some(true)
        }
        S::Tagged => {
            let tag = to_string_tag(rt, o).unwrap_or_else(|| "Object".into());
            out.push_str(&format!("Object [{tag}] {{}}"));
            Some(true)
        }
        S::Namespace => {
            *prefix = "[Module: null prototype]".into();
            None
        }
    }
}

/// `@@toStringTag` lido sem efeitos colaterais (só propriedades de dados).
fn to_string_tag(rt: &mut Runtime, o: ObjRef) -> Option<String> {
    let k = Key::Sym(rt.syms.to_string_tag);
    let mut cur = Some(o);
    while let Some(c) = cur {
        if let Some((loc, a)) = rt.heap.find_own(c, k) {
            if a & crate::heap::ACCESSOR != 0 {
                return None;
            }
            return match rt.heap.read_loc(c, loc) {
                Value::String(s) => Some(rt.heap.str(s).to_rust()),
                _ => None,
            };
        }
        cur = rt.heap.obj(c).proto();
    }
    None
}

fn ta_name(k: crate::heap::TaKind) -> &'static str {
    use crate::heap::TaKind as T;
    match k {
        T::Int8 => "Int8Array",
        T::Uint8 => "Uint8Array",
        T::Uint8Clamped => "Uint8ClampedArray",
        T::Int16 => "Int16Array",
        T::Uint16 => "Uint16Array",
        T::Int32 => "Int32Array",
        T::Uint32 => "Uint32Array",
        T::Float16 => "Float16Array",
        T::Float32 => "Float32Array",
        T::Float64 => "Float64Array",
        T::BigInt64 => "BigInt64Array",
        T::BigUint64 => "BigUint64Array",
    }
}

fn has_visible_keys(rt: &mut Runtime, o: ObjRef) -> bool {
    rt.own_keys_attrs(o)
        .iter()
        .any(|(_, a)| a & ENUMERABLE != 0)
}

/// Nome da classe para objetos de classes de usuário (`Foo { x: 1 }`).
fn class_name(rt: &mut Runtime, o: ObjRef) -> Option<String> {
    let p = rt.heap.obj(o).proto()?;
    if Some(p) == rt.realm.object_proto {
        return None;
    }
    let ck = rt.atoms.constructor;
    let c = match rt.heap.find_own(p, ck) {
        Some((loc, a)) if a & crate::heap::ACCESSOR == 0 => rt.heap.read_loc(p, loc),
        _ => return None,
    };
    match c {
        Value::Object(co) => {
            let n = fn_name(rt, co);
            if n.is_empty() {
                None
            } else {
                Some(n)
            }
        }
        _ => None,
    }
}
