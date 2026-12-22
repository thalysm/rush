//! `Function` e `Function.prototype` (call, apply, bind, toString).

use crate::heap::{Bound, ObjKind, Object, CONFIGURABLE};
use crate::value::{Key, ObjRef, Value};
use crate::vm::Runtime;

use super::{arg, constructor, method, sym_method, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let fp = rt.realm.function_proto.expect("Function.prototype");
    let lk = rt.atoms.length;
    let nk = rt.atoms.name;
    rt.heap.add_prop(fp, lk, Value::Number(0.0), CONFIGURABLE);
    let e = Value::String(rt.atoms.empty);
    rt.heap.add_prop(fp, nk, e, CONFIGURABLE);
    let c = constructor(rt, "Function", function_ctor, 1, fp);
    rt.realm.function_ctor = Some(c);
    // %ThrowTypeError% e o par acessor do `arguments.callee` estrito.
    let tte = rt.make_native("", throw_type_error, 0, false, Value::Undefined);
    rt.heap.obj_mut(tte).set_extensible(false);
    let acc = rt.alloc_obj(crate::heap::Object::new(
        None,
        crate::heap::ObjKind::Accessor(Box::new(crate::heap::Accessor {
            get: Value::Object(tte),
            set: Value::Object(tte),
        })),
    ));
    rt.realm.strict_callee = Some(acc);
    method(rt, fp, "call", call, 1);
    method(rt, fp, "apply", apply, 2);
    method(rt, fp, "bind", bind, 1);
    method(rt, fp, "toString", to_string, 0);
    let hi = rt.syms.has_instance;
    let f = sym_method(rt, fp, hi, "[Symbol.hasInstance]", has_instance, 1);
    rt.heap.set_attrs(fp, Key::Sym(hi), 0);
    let _ = f;
}

fn throw_type_error(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    Err(rt.type_error(
        "'caller', 'callee', and 'arguments' properties may not be accessed on strict mode functions or the arguments objects for calls to them",
    ))
}

pub(crate) fn noop(_: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    Ok(Value::Undefined)
}

/// `new Function(a, b, corpo)`: compila como expressão de função global.
fn function_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let mut params = Vec::new();
    let mut body = String::new();
    for (i, a) in args.iter().enumerate() {
        let s = rt.to_rust(*a)?;
        if i + 1 == args.len() {
            body = s;
        } else {
            params.push(s);
        }
    }
    let src = format!(
        "(function anonymous({}\n) {{\n{}\n}})",
        params.join(","),
        body
    );
    let code = rt.compile_script(&src, "anonymous")?;
    rt.run_code(code)
}

fn call(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let f = super::require_callable(rt, this)?;
    let t = arg(args, 0);
    let rest = if args.len() > 1 { &args[1..] } else { &[] };
    rt.call_function(f, t, rest)
}

/// Lista de argumentos a partir de um array-like.
pub(crate) fn list_from_array_like(rt: &mut Runtime, v: Value) -> Result<Vec<Value>, Value> {
    if v.is_nullish() {
        return Ok(Vec::new());
    }
    if let Value::Object(o) = v {
        let ob = rt.heap.obj(o);
        // Caminho rápido: array denso (sem buracos) copia os elementos.
        if ob.is_array() && ob.elements().iter().all(|x| !x.is_empty()) {
            return Ok(ob.elements().to_vec());
        }
    } else {
        return Err(rt.type_error("CreateListFromArrayLike called on non-object"));
    }
    let n = super::length_of(rt, v)?;
    let mut out = Vec::with_capacity(n.min(1 << 16));
    for i in 0..n {
        let x = super::get_index(rt, v, i)?;
        rt.temp_root(x);
        out.push(x);
    }
    Ok(out)
}

fn apply(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let f = super::require_callable(rt, this)?;
    let list = list_from_array_like(rt, arg(args, 1))?;
    rt.call_function(f, arg(args, 0), &list)
}

fn bind(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let f = super::require_callable(rt, this)?;
    let Value::Object(target) = f else {
        unreachable!()
    };
    let bthis = arg(args, 0);
    let bargs: Vec<Value> = args.iter().skip(1).copied().collect();
    let nb = bargs.len();
    let lk = rt.atoms.length;
    let nk = rt.atoms.name;
    // BoundFunctionCreate: só um `length` próprio e numérico conta.
    let own_len = rt.get_own_r(target, lk)?.is_some();
    let len = if own_len {
        match rt.get_prop(f, lk)? {
            Value::Number(n) if n == f64::INFINITY => n,
            Value::Number(n) if n.is_nan() || n == f64::NEG_INFINITY => 0.0,
            Value::Number(n) => (n.trunc() - nb as f64).max(0.0),
            _ => 0.0,
        }
    } else {
        0.0
    };
    let name = match rt.get_prop(f, nk)? {
        Value::String(s) => rt.heap.str(s).to_rust(),
        _ => String::new(),
    };
    let proto = rt.heap.obj(target).proto();
    let b = rt.alloc_obj(Object::new(
        proto,
        ObjKind::Bound(Box::new(Bound {
            target,
            this: bthis,
            args: bargs,
        })),
    ));
    rt.heap.add_prop(b, lk, Value::Number(len), CONFIGURABLE);
    let nv = rt.str_value(&format!("bound {name}"));
    rt.heap.add_prop(b, nk, nv, CONFIGURABLE);
    Ok(Value::Object(b))
}

/// Texto de um embutido. O nome só entra se for um nome de propriedade
/// (`get $&` do RegExp não é): a gramática de NativeFunction.
fn native_text(rt: &Runtime, o: ObjRef) -> String {
    let n = match crate::vm::props::get_data_quiet(rt, o, rt.atoms.name) {
        Some(Value::String(s)) => rt.heap.str(s).to_rust(),
        _ => String::new(),
    };
    let bare = n
        .strip_prefix("get ")
        .or_else(|| n.strip_prefix("set "))
        .unwrap_or(&n);
    let ok = bare.starts_with('[')
        || (!bare.starts_with(|c: char| c.is_ascii_digit())
            && bare
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$')));
    let n = if ok { n.as_str() } else { "" };
    format!("function {n}() {{ [native code] }}")
}

fn to_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let Value::Object(o) = this else {
        return Err(rt.type_error("Function.prototype.toString requires that 'this' be a Function"));
    };
    let text = match &rt.heap.obj(o).kind {
        // Os embutidos escritos em JavaScript (`rush:`) se apresentam como
        // os outros.
        ObjKind::Function(c) if c.info.script.name.starts_with("rush:") => {
            native_text(rt, o)
        }
        ObjKind::Function(c) => {
            let (s, e) = c.info.src_range;
            let src = &c.info.script.source;
            src.get(s as usize..e as usize)
                .map(|t| t.to_string())
                .unwrap_or_else(|| "function () { [native code] }".to_string())
        }
        // Funções ligadas e Proxies chamáveis não têm nome no texto (V8).
        ObjKind::Bound(_) => "function () { [native code] }".to_string(),
        ObjKind::Proxy(p) if p.callable => "function () { [native code] }".to_string(),
        ObjKind::Native(_) => {
            native_text(rt, o)
        }
        _ => {
            return Err(
                rt.type_error("Function.prototype.toString requires that 'this' be a Function")
            )
        }
    };
    Ok(rt.str_value(&text))
}

fn has_instance(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(rt.ordinary_has_instance(this, arg(args, 0))?))
}
