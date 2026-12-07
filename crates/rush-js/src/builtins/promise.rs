//! `Promise` e `queueMicrotask`.

use crate::heap::{ObjKind, ReactKind, Reaction};
use crate::value::{ObjRef, Value};
use crate::vm::jobs::Job;
use crate::vm::Runtime;

use super::{arg, constructor, getter_sym, method, require_callable, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let pp = super::new_plain(rt, op);
    rt.realm.promise_proto = Some(pp);
    let then = method(rt, pp, "then", then, 2);
    rt.realm.promise_then = Some(then);
    method(rt, pp, "catch", catch, 1);
    method(rt, pp, "finally", finally, 1);
    let tag = rt.syms.to_string_tag;
    let tv = rt.str_value("Promise");
    rt.define_data(
        pp,
        crate::value::Key::Sym(tag),
        tv,
        crate::heap::CONFIGURABLE,
    );
    let c = constructor(rt, "Promise", promise_ctor, 1, pp);
    rt.realm.promise_ctor = Some(c);
    method(rt, c, "resolve", resolve, 1);
    method(rt, c, "reject", reject, 1);
    method(rt, c, "all", all, 1);
    method(rt, c, "allSettled", all_settled, 1);
    method(rt, c, "any", any, 1);
    method(rt, c, "race", race, 1);
    method(rt, c, "withResolvers", with_resolvers, 0);
    method(rt, c, "try", promise_try, 1);
    getter_sym(rt, c, rt.syms.species, "[Symbol.species]", species);
    let g = rt.global_obj();
    method(rt, g, "queueMicrotask", queue_microtask, 1);
}

fn species(_: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(this)
}

fn promise_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Err(rt.type_error("Promise constructor cannot be invoked without 'new'"));
    }
    let exec = arg(args, 0);
    if !rt.is_callable(exec) {
        let d = super::console::inspect(rt, exec);
        return Err(rt.type_error(&format!("Promise resolver {d} is not a function")));
    }
    let dp = rt.realm.promise_proto;
    let proto = rt.proto_from_ctor(nt, dp)?;
    let p = rt.new_promise_with_proto(proto);
    let (res, rej) = rt.create_resolving_functions(p);
    if let Err(e) = rt.call_function(exec, Value::Undefined, &[res, rej]) {
        rt.call_function(rej, Value::Undefined, &[e])?;
    }
    Ok(Value::Object(p))
}

/// Capacidade: (promise, resolve, reject). Para `%Promise%` usa resolução
/// interna (resolve/reject `Undefined`).
pub(crate) struct Cap {
    pub(crate) promise: Value,
    pub(crate) resolve: Value,
    pub(crate) reject: Value,
}

fn executor_capture(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let Value::Object(rec) = rt.callee_data() else {
        return Ok(Value::Undefined);
    };
    let els = rt.heap.obj(rec).elements();
    if !els.at(0).is_undefined() || !els.at(1).is_undefined() {
        return Err(
            rt.type_error("Promise executor has already been invoked with non-undefined arguments")
        );
    }
    let (a, b) = (arg(args, 0), arg(args, 1));
    let els = rt.heap.obj_mut(rec).elements_mut();
    els.set(0, a);
    els.set(1, b);
    Ok(Value::Undefined)
}

/// NewPromiseCapability(C).
pub(crate) fn new_capability(rt: &mut Runtime, c: Value) -> Result<Cap, Value> {
    if matches!((c, rt.realm.promise_ctor), (Value::Object(a), Some(b)) if a == b) {
        let p = rt.new_promise();
        return Ok(Cap {
            promise: Value::Object(p),
            resolve: Value::Undefined,
            reject: Value::Undefined,
        });
    }
    if !rt.is_constructor(c) {
        return Err(rt.type_error("Promise resolve or reject function is not callable"));
    }
    let rec = rt.alloc_array(vec![Value::Undefined, Value::Undefined]);
    let ex = rt.make_native("", executor_capture, 2, false, Value::Object(rec));
    let p = rt.construct_with(c, &[Value::Object(ex)], c)?;
    rt.temp_root(p);
    let els = rt.heap.obj(rec).elements().to_vec();
    if !rt.is_callable(els[0]) || !rt.is_callable(els[1]) {
        return Err(rt.type_error("Promise resolve or reject function is not callable"));
    }
    Ok(Cap {
        promise: p,
        resolve: els[0],
        reject: els[1],
    })
}

impl Cap {
    pub(crate) fn settle(&self, rt: &mut Runtime, v: Value, rejected: bool) -> Result<(), Value> {
        let f = if rejected { self.reject } else { self.resolve };
        if f.is_undefined() {
            if let Value::Object(p) = self.promise {
                if rejected {
                    rt.reject_promise(p, v);
                } else {
                    rt.resolve_promise(p, v);
                }
            }
            return Ok(());
        }
        rt.call_function(f, Value::Undefined, &[v])?;
        Ok(())
    }
}

fn this_promise(rt: &mut Runtime, this: Value, name: &str) -> Result<ObjRef, Value> {
    match this {
        Value::Object(o) if matches!(rt.heap.obj(o).kind, ObjKind::Promise(_)) => Ok(o),
        _ => {
            let d = super::console::inspect(rt, this);
            Err(rt.type_error(&format!(
                "Method Promise.prototype.{name} called on incompatible receiver {d}"
            )))
        }
    }
}

/// SpeciesConstructor(o, %Promise%).
fn species_ctor(rt: &mut Runtime, o: Value) -> Result<Value, Value> {
    let default = rt
        .realm
        .promise_ctor
        .map_or(Value::Undefined, Value::Object);
    if let Value::Object(oo) = o {
        if rt.heap.obj(oo).proto() == rt.realm.promise_proto {
            let ck = rt.atoms.constructor;
            if rt.heap.find_own(oo, ck).is_none() {
                // Caminho rápido: promise nativa comum.
                let pp = rt.realm.promise_proto.expect("proto");
                if let Some(c) = crate::vm::props::get_data_quiet(rt, pp, ck) {
                    if c.same_ref(default) {
                        return Ok(default);
                    }
                }
            }
        }
    }
    let ck = rt.atoms.constructor;
    let c = rt.get_prop(o, ck)?;
    if c.is_undefined() {
        return Ok(default);
    }
    if !c.is_object() {
        return Err(rt.type_error("object.constructor is not an object"));
    }
    let sk = crate::value::Key::Sym(rt.syms.species);
    let s = rt.get_prop(c, sk)?;
    if s.is_nullish() {
        return Ok(default);
    }
    if rt.is_constructor(s) {
        return Ok(s);
    }
    Err(rt.type_error("object.constructor[Symbol.species] is not a constructor"))
}

fn then(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let p = this_promise(rt, this, "then")?;
    let c = species_ctor(rt, this)?;
    let cap = new_capability(rt, c)?;
    let (f, r) = (arg(args, 0), arg(args, 1));
    rt.perform_then(
        p,
        Reaction {
            kind: ReactKind::Js,
            cap: cap.promise,
            resolve: cap.resolve,
            reject: cap.reject,
            on_ful: if rt.is_callable(f) {
                f
            } else {
                Value::Undefined
            },
            on_rej: if rt.is_callable(r) {
                r
            } else {
                Value::Undefined
            },
        },
    );
    Ok(cap.promise)
}

fn invoke_then(rt: &mut Runtime, p: Value, f: Value, r: Value) -> NResult {
    if let Value::Object(o) = p {
        if rt.is_promise(p) && rt.heap.obj(o).proto() == rt.realm.promise_proto {
            let tk = rt.atoms.then;
            if rt.heap.find_own(o, tk).is_none() {
                if let (Some(pp), Some(t)) = (rt.realm.promise_proto, rt.realm.promise_then) {
                    if matches!(crate::vm::props::get_data_quiet(rt, pp, tk), Some(Value::Object(x)) if x == t)
                    {
                        return then(rt, p, &[f, r]);
                    }
                }
            }
        }
    }
    let tk = rt.atoms.then;
    let t = rt.get_prop(p, tk)?;
    rt.call_function(t, p, &[f, r])
}

fn catch(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    invoke_then(rt, this, Value::Undefined, arg(args, 0))
}

/// Dados dos callbacks de `finally`: `[onFinally, C]`.
fn finally_data(rt: &mut Runtime) -> (Value, Value) {
    match rt.callee_data() {
        Value::Object(d) => {
            let e = rt.heap.obj(d).elements();
            (e.at(0), e.at(1))
        }
        _ => (Value::Undefined, Value::Undefined),
    }
}

fn value_thunk(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    Ok(rt.callee_data())
}

fn thrower(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    Err(rt.callee_data())
}

fn finally_ok(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let (f, c) = finally_data(rt);
    let r = rt.call_function(f, Value::Undefined, &[])?;
    rt.temp_root(r);
    let p = promise_resolve(rt, c, r)?;
    let v = arg(args, 0);
    let t = rt.make_native("", value_thunk, 0, false, v);
    invoke_then(rt, p, Value::Object(t), Value::Undefined)
}

fn finally_err(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let (f, c) = finally_data(rt);
    let r = rt.call_function(f, Value::Undefined, &[])?;
    rt.temp_root(r);
    let p = promise_resolve(rt, c, r)?;
    let v = arg(args, 0);
    let t = rt.make_native("", thrower, 0, false, v);
    invoke_then(rt, p, Value::Object(t), Value::Undefined)
}

fn finally(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("Promise.prototype.finally called on a non-object"));
    }
    let c = species_ctor(rt, this)?;
    let f = arg(args, 0);
    if !rt.is_callable(f) {
        return invoke_then(rt, this, f, f);
    }
    let d = Value::Object(rt.alloc_array(vec![f, c]));
    let ok = rt.make_native("", finally_ok, 1, false, d);
    let err = rt.make_native("", finally_err, 1, false, d);
    invoke_then(rt, this, Value::Object(ok), Value::Object(err))
}

/// PromiseResolve(C, x).
pub(crate) fn promise_resolve(rt: &mut Runtime, c: Value, x: Value) -> NResult {
    if rt.is_promise(x) {
        let ck = rt.atoms.constructor;
        let xc = rt.get_prop(x, ck)?;
        if xc.same_ref(c) {
            return Ok(x);
        }
    }
    let cap = new_capability(rt, c)?;
    cap.settle(rt, x, false)?;
    Ok(cap.promise)
}

fn resolve(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("PromiseResolve called on non-object"));
    }
    promise_resolve(rt, this, arg(args, 0))
}

fn reject(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cap = new_capability(rt, this)?;
    cap.settle(rt, arg(args, 0), true)?;
    Ok(cap.promise)
}

fn with_resolvers(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let cap = new_capability(rt, this)?;
    let (res, rej) = if cap.resolve.is_undefined() {
        let Value::Object(p) = cap.promise else {
            return Ok(Value::Undefined);
        };
        rt.create_resolving_functions(p)
    } else {
        (cap.resolve, cap.reject)
    };
    let o = super::new_plain(rt, rt.realm.object_proto);
    for (n, v) in [("promise", cap.promise), ("resolve", res), ("reject", rej)] {
        let k = super::key(rt, n);
        rt.define_data(o, k, v, crate::heap::DEFAULT_ATTRS);
    }
    Ok(Value::Object(o))
}

fn promise_try(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cap = new_capability(rt, this)?;
    let f = arg(args, 0);
    let rest = if args.len() > 1 { &args[1..] } else { &[] };
    match rt.call_function(f, Value::Undefined, rest) {
        Ok(v) => cap.settle(rt, v, false)?,
        Err(e) => cap.settle(rt, e, true)?,
    }
    Ok(cap.promise)
}

// ------------------------------------------------------- combinadores

const COMB_ALL: u8 = 0;
const COMB_SETTLED: u8 = 1;
const COMB_ANY: u8 = 2;

/// Estado compartilhado: `[valores(array), restantes, capPromise,
/// capResolve, capReject, tipo]`.
fn comb_element(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    // Dados: `[estado, índice, jáChamado, rejeitou]`.
    let Value::Object(d) = rt.callee_data() else {
        return Ok(Value::Undefined);
    };
    let (st, idx, called, is_rej) = {
        let e = rt.heap.obj(d).elements();
        (e.at(0), e.at(1), e.at(2), e.at(3))
    };
    if matches!(called, Value::Bool(true)) {
        return Ok(Value::Undefined);
    }
    rt.heap.obj_mut(d).elements_mut().set(2, Value::Bool(true));
    let Value::Object(st) = st else {
        return Ok(Value::Undefined);
    };
    let i = match idx {
        Value::Number(n) => n as usize,
        _ => 0,
    };
    let x = arg(args, 0);
    let (vals, kind) = {
        let e = rt.heap.obj(st).elements();
        (e.at(0), e.at(5))
    };
    let kind = match kind {
        Value::Number(n) => n as u8,
        _ => COMB_ALL,
    };
    let item = if kind == COMB_SETTLED {
        let o = super::new_plain(rt, rt.realm.object_proto);
        let rej = matches!(is_rej, Value::Bool(true));
        let sk = super::key(rt, "status");
        let sv = rt.str_value(if rej { "rejected" } else { "fulfilled" });
        rt.define_data(o, sk, sv, crate::heap::DEFAULT_ATTRS);
        let vk = super::key(rt, if rej { "reason" } else { "value" });
        rt.define_data(o, vk, x, crate::heap::DEFAULT_ATTRS);
        Value::Object(o)
    } else {
        x
    };
    if let Value::Object(va) = vals {
        let els = rt.heap.obj_mut(va).elements_mut();
        if els.len() <= i {
            els.resize(i + 1, Value::Undefined);
        }
        els.set(i, item);
    }
    comb_dec(rt, st)
}

/// Decrementa os restantes; no zero, conclui.
fn comb_dec(rt: &mut Runtime, st: ObjRef) -> NResult {
    let left = match rt.heap.obj(st).elements().at(1) {
        Value::Number(n) => n - 1.0,
        _ => 0.0,
    };
    rt.heap
        .obj_mut(st)
        .elements_mut()
        .set(1, Value::Number(left));
    if left == 0.0 {
        let e = rt.heap.obj(st).elements().to_vec();
        let cap = Cap {
            promise: e[2],
            resolve: e[3],
            reject: e[4],
        };
        let kind = match e[5] {
            Value::Number(n) => n as u8,
            _ => COMB_ALL,
        };
        if kind == COMB_ANY {
            let err = aggregate_error(rt, e[0], "All promises were rejected");
            cap.settle(rt, err, true)?;
        } else {
            cap.settle(rt, e[0], false)?;
        }
    }
    Ok(Value::Undefined)
}

pub(crate) fn aggregate_error(rt: &mut Runtime, errors: Value, msg: &str) -> Value {
    let p = rt.realm.aggregate_error_proto;
    let e = rt.make_error(p, msg);
    if let Value::Object(o) = e {
        let k = super::key(rt, "errors");
        rt.define_data(o, k, errors, crate::heap::HIDDEN);
    }
    e
}

fn combinator(rt: &mut Runtime, c: Value, iterable: Value, kind: u8) -> NResult {
    let cap = new_capability(rt, c)?;
    let r = combinator_body(rt, c, iterable, kind, &cap);
    match r {
        Ok(v) => Ok(v),
        Err(e) => {
            cap.settle(rt, e, true)?;
            Ok(cap.promise)
        }
    }
}

fn combinator_body(rt: &mut Runtime, c: Value, iterable: Value, kind: u8, cap: &Cap) -> NResult {
    let rk = super::key(rt, "resolve");
    let pres = rt.get_prop(c, rk)?;
    require_callable(rt, pres)?;
    let vals = Value::Object(rt.alloc_array(Vec::new()));
    let st = rt.alloc_array(vec![
        vals,
        Value::Number(1.0),
        cap.promise,
        cap.resolve,
        cap.reject,
        Value::Number(kind as f64),
    ]);
    rt.temp_root(Value::Object(st));
    let (it, next) = rt.get_iterator(iterable)?;
    rt.temp_root(it);
    rt.temp_root(next);
    let mut i = 0usize;
    while let Some(x) = rt.iter_step(it, next)? {
        let r = (|| {
            if let Value::Object(va) = vals {
                rt.heap.obj_mut(va).elements_mut().push(Value::Undefined);
            }
            let p = rt.call_function(pres, c, &[x])?;
            rt.temp_root(p);
            if let Value::Number(n) = rt.heap.obj(st).elements().at(1) {
                rt.heap
                    .obj_mut(st)
                    .elements_mut()
                    .set(1, Value::Number(n + 1.0));
            }
            let mk = |rt: &mut Runtime, rej: bool| -> Value {
                let d = rt.alloc_array(vec![
                    Value::Object(st),
                    Value::Number(i as f64),
                    Value::Bool(false),
                    Value::Bool(rej),
                ]);
                Value::Object(rt.make_native("", comb_element, 1, false, Value::Object(d)))
            };
            let (on_ful, on_rej) = match kind {
                COMB_ALL => (mk(rt, false), cap.reject_fn(rt)),
                COMB_SETTLED => {
                    // Os dois compartilham o "já chamado".
                    let d = rt.alloc_array(vec![
                        Value::Object(st),
                        Value::Number(i as f64),
                        Value::Bool(false),
                        Value::Bool(false),
                    ]);
                    let f = rt.make_native("", comb_element, 1, false, Value::Object(d));
                    let d2 = rt.alloc_array(vec![
                        Value::Object(st),
                        Value::Number(i as f64),
                        Value::Bool(false),
                        Value::Bool(true),
                    ]);
                    let g = rt.make_native("", comb_element, 1, false, Value::Object(d2));
                    (Value::Object(f), Value::Object(g))
                }
                _ => (cap.resolve_fn(rt), mk(rt, true)),
            };
            invoke_then(rt, p, on_ful, on_rej)
        })();
        if let Err(e) = r {
            let _ = rt.iter_close(it);
            return Err(e);
        }
        i += 1;
    }
    comb_dec(rt, st)?;
    Ok(cap.promise)
}

impl Cap {
    fn resolve_fn(&self, rt: &mut Runtime) -> Value {
        if !self.resolve.is_undefined() {
            return self.resolve;
        }
        self.ensure_fns(rt).0
    }

    fn reject_fn(&self, rt: &mut Runtime) -> Value {
        if !self.reject.is_undefined() {
            return self.reject;
        }
        self.ensure_fns(rt).1
    }

    fn ensure_fns(&self, rt: &mut Runtime) -> (Value, Value) {
        match self.promise {
            Value::Object(p) => rt.create_resolving_functions(p),
            _ => (Value::Undefined, Value::Undefined),
        }
    }
}

fn all(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    combinator(rt, this, arg(args, 0), COMB_ALL)
}

fn all_settled(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    combinator(rt, this, arg(args, 0), COMB_SETTLED)
}

fn any(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    combinator(rt, this, arg(args, 0), COMB_ANY)
}

fn race(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cap = new_capability(rt, this)?;
    let r = (|| {
        let rk = super::key(rt, "resolve");
        let pres = rt.get_prop(this, rk)?;
        require_callable(rt, pres)?;
        let (it, next) = rt.get_iterator(arg(args, 0))?;
        rt.temp_root(it);
        rt.temp_root(next);
        let (f, g) = (cap.resolve_fn(rt), cap.reject_fn(rt));
        rt.temp_root(f);
        rt.temp_root(g);
        while let Some(x) = rt.iter_step(it, next)? {
            let r = (|| {
                let p = rt.call_function(pres, this, &[x])?;
                invoke_then(rt, p, f, g)
            })();
            if let Err(e) = r {
                let _ = rt.iter_close(it);
                return Err(e);
            }
        }
        Ok(cap.promise)
    })();
    match r {
        Ok(v) => Ok(v),
        Err(e) => {
            cap.settle(rt, e, true)?;
            Ok(cap.promise)
        }
    }
}

fn queue_microtask(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let f = arg(args, 0);
    if !rt.is_callable(f) {
        return Err(rt.type_error(
            "Failed to execute 'queueMicrotask' on 'Window': parameter 1 is not of type 'Function'.",
        ));
    }
    rt.jobs.push_back(Job::Call(f, Value::Empty));
    Ok(Value::Undefined)
}
