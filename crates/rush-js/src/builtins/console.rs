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
    method(rt, c, "trace", debug, 0);
    method(rt, c, "dir", log, 0);
    method(rt, c, "table", log, 0);
    method(rt, c, "group", log, 0);
    method(rt, c, "groupCollapsed", log, 0);
    method(rt, c, "groupEnd", noop, 0);
    method(rt, c, "time", noop, 0);
    method(rt, c, "timeEnd", noop, 0);
    method(rt, c, "timeLog", noop, 0);
    method(rt, c, "count", noop, 0);
    method(rt, c, "assert", assert, 0);
    let g = rt.global_obj();
    super::hidden(rt, g, "console", Value::Object(c));
}

fn noop(_: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    Ok(Value::Undefined)
}

fn emit(rt: &mut Runtime, level: ConsoleLevel, args: &[Value]) -> NResult {
    let msg = format_args(rt, args)?;
    rt.console_out(level, &msg);
    Ok(Value::Undefined)
}

fn log(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Log, args)
}
fn info(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Info, args)
}
fn warn(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Warn, args)
}
fn error(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Error, args)
}
fn debug(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    emit(rt, ConsoleLevel::Debug, args)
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
    let mut parts: Vec<String> = Vec::new();
    let mut total_len = 0;
    if is_array {
        let els = rt.heap.obj(o).elements.clone();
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
        let els = rt.heap.obj(o).elements.clone();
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
        if is_array {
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
    let (open, close) = if is_array { ("[", "]") } else { ("{", "}") };
    if let Some(cn) = class_prefix {
        out.push_str(&cn);
        out.push(' ');
    } else if !prefix.is_empty() {
        out.push_str(&prefix);
        if parts.is_empty() {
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

fn has_visible_keys(rt: &mut Runtime, o: ObjRef) -> bool {
    rt.own_keys_attrs(o)
        .iter()
        .any(|(_, a)| a & ENUMERABLE != 0)
}

/// Nome da classe para objetos de classes de usuário (`Foo { x: 1 }`).
fn class_name(rt: &mut Runtime, o: ObjRef) -> Option<String> {
    let p = rt.heap.obj(o).proto?;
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
