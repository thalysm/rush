//! Geradores, funções async e geradores assíncronos: protótipos
//! intrínsecos, construtores (`GeneratorFunction`...), `%AsyncIteratorPrototype%`
//! e o iterador assíncrono criado de um síncrono (`for await` sobre arrays).

use crate::heap::{IterKind, NativeIter, ObjKind, Object, ReactKind, Reaction, CONFIGURABLE};
use crate::value::{Key, ObjRef, Value};
use crate::vm::jobs::{RESUME_NEXT, RESUME_RETURN, RESUME_THROW};
use crate::vm::{JsResult, Runtime};

use super::{arg, method, new_plain, sym_method, NResult};

/// Tag de `NativeIter` do iterador assíncrono criado de um síncrono.
pub(crate) const ITER_ASYNC_FROM_SYNC: u8 = 1;

fn tag(rt: &mut Runtime, o: ObjRef, name: &str) {
    let tk = Key::Sym(rt.syms.to_string_tag);
    let v = rt.str_value(name);
    rt.define_data(o, tk, v, CONFIGURABLE);
}

pub(crate) fn init(rt: &mut Runtime) {
    let fp = rt.realm.function_proto;
    let ip = rt.realm.iterator_proto;
    // Geradores.
    let gp = new_plain(rt, ip);
    rt.realm.generator_proto = Some(gp);
    method(rt, gp, "next", gen_next, 1);
    method(rt, gp, "return", gen_return, 1);
    method(rt, gp, "throw", gen_throw, 1);
    tag(rt, gp, "Generator");
    let gfp = new_plain(rt, fp);
    rt.realm.generator_function_proto = Some(gfp);
    link_proto(rt, gfp, gp);
    tag(rt, gfp, "GeneratorFunction");
    fn_ctor(rt, gfp, "GeneratorFunction", gen_fn_ctor);
    // Iteradores assíncronos.
    let op = rt.realm.object_proto;
    let aip = new_plain(rt, op);
    rt.realm.async_iterator_proto = Some(aip);
    let ai = rt.syms.async_iterator;
    sym_method(rt, aip, ai, "[Symbol.asyncIterator]", return_this, 0);
    let agp = new_plain(rt, Some(aip));
    rt.realm.async_generator_proto = Some(agp);
    method(rt, agp, "next", agen_next, 1);
    method(rt, agp, "return", agen_return, 1);
    method(rt, agp, "throw", agen_throw, 1);
    tag(rt, agp, "AsyncGenerator");
    let agfp = new_plain(rt, fp);
    rt.realm.async_generator_function_proto = Some(agfp);
    link_proto(rt, agfp, agp);
    tag(rt, agfp, "AsyncGeneratorFunction");
    fn_ctor(rt, agfp, "AsyncGeneratorFunction", agen_fn_ctor);
    // Funções async.
    let afp = new_plain(rt, fp);
    rt.realm.async_function_proto = Some(afp);
    tag(rt, afp, "AsyncFunction");
    fn_ctor(rt, afp, "AsyncFunction", async_fn_ctor);
    // Async-from-sync.
    let afs = new_plain(rt, Some(aip));
    rt.realm.async_from_sync_proto = Some(afs);
    method(rt, afs, "next", afs_next, 1);
    method(rt, afs, "return", afs_return, 1);
    method(rt, afs, "throw", afs_throw, 1);
}

/// `F.prototype = P` e `P.constructor = F` (não graváveis).
fn link_proto(rt: &mut Runtime, f: ObjRef, p: ObjRef) {
    let pk = rt.atoms.prototype;
    rt.define_data(f, pk, Value::Object(p), CONFIGURABLE);
    let ck = rt.atoms.constructor;
    rt.define_data(p, ck, Value::Object(f), CONFIGURABLE);
}

fn fn_ctor(rt: &mut Runtime, proto: ObjRef, name: &str, f: crate::heap::NativeFn) {
    let c = rt.make_native(name, f, 1, true, Value::Undefined);
    if let Some(fc) = rt.realm.function_ctor {
        rt.heap.obj_mut(c).set_proto(Some(fc));
    }
    let pk = rt.atoms.prototype;
    rt.define_data(c, pk, Value::Object(proto), 0);
    let ck = rt.atoms.constructor;
    rt.define_data(proto, ck, Value::Object(c), CONFIGURABLE);
}

fn dynamic_function(rt: &mut Runtime, args: &[Value], prefix: &str) -> NResult {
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
        "({prefix} anonymous({}\n) {{\n{}\n}})",
        params.join(","),
        body
    );
    rt.may_eval(&body)?;
    let code = rt.compile_script(&src, "anonymous")?;
    rt.run_code(code)
}

fn gen_fn_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    dynamic_function(rt, args, "function*")
}

fn agen_fn_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    dynamic_function(rt, args, "async function*")
}

fn async_fn_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    dynamic_function(rt, args, "async function")
}

fn return_this(_: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(this)
}

fn gen_next(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    rt.generator_resume(this, arg(args, 0), RESUME_NEXT)
}

fn gen_return(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    rt.generator_resume(this, arg(args, 0), RESUME_RETURN)
}

fn gen_throw(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    rt.generator_resume(this, arg(args, 0), RESUME_THROW)
}

fn agen_next(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    Ok(rt.async_gen_enqueue(this, arg(args, 0), RESUME_NEXT))
}

fn agen_return(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    Ok(rt.async_gen_enqueue(this, arg(args, 0), RESUME_RETURN))
}

fn agen_throw(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    Ok(rt.async_gen_enqueue(this, arg(args, 0), RESUME_THROW))
}

// ------------------------------------------------------ async-from-sync

impl Runtime {
    /// GetIterator(v, async): `(iterador, next)`.
    pub(crate) fn get_async_iterator(&mut self, v: Value) -> JsResult<(Value, Value)> {
        let ak = Key::Sym(self.syms.async_iterator);
        let m = self.get_prop(v, ak)?;
        if m.is_nullish() {
            let (it, next) = self.get_iterator(v)?;
            let mark = self.temp_roots.len();
            self.temp_roots.push(it);
            self.temp_roots.push(next);
            let p = self.realm.async_from_sync_proto;
            let o = self.alloc_obj(Object::new(
                p,
                ObjKind::NativeIter(Box::new(NativeIter {
                    tag: ITER_ASYNC_FROM_SYNC,
                    kind: IterKind::Values,
                    target: it,
                    index: 0,
                    done: false,
                    extra: vec![next],
                })),
            ));
            self.temp_roots.push(Value::Object(o));
            let nk = self.atoms.next;
            let n = self.get_prop(Value::Object(o), nk);
            self.temp_roots.truncate(mark);
            return Ok((Value::Object(o), n?));
        }
        if !self.is_callable(m) {
            let d = super::console::inspect(self, v);
            return Err(self.type_error(&format!("{d} is not async iterable")));
        }
        let it = self.call_function(m, v, &[])?;
        if !it.is_object() {
            return Err(
                self.type_error("Result of the Symbol.asyncIterator method is not an object")
            );
        }
        let mark = self.temp_roots.len();
        self.temp_roots.push(it);
        let nk = self.atoms.next;
        let next = self.get_prop(it, nk);
        self.temp_roots.truncate(mark);
        Ok((it, next?))
    }
}

fn afs_parts(rt: &Runtime, this: Value) -> Option<(Value, Value)> {
    let Value::Object(o) = this else { return None };
    match &rt.heap.obj(o).kind {
        ObjKind::NativeIter(n) if n.tag == ITER_ASYNC_FROM_SYNC => Some((
            n.target,
            n.extra.first().copied().unwrap_or(Value::Undefined),
        )),
        _ => None,
    }
}

/// Continua com o resultado síncrono `res` (promise `p` recebe
/// `{ value: await value, done }`).
fn afs_continue(rt: &mut Runtime, p: ObjRef, res: Value) -> Result<(), Value> {
    if !res.is_object() {
        return Err(rt.type_error("Iterator result is not an object"));
    }
    let (done, value) = rt.iter_result_parts(res)?;
    let w = rt.promise_resolve_intrinsic(value)?;
    rt.perform_then(
        w,
        Reaction {
            kind: ReactKind::AsyncFromSync,
            cap: Value::Object(p),
            resolve: Value::Undefined,
            reject: Value::Undefined,
            on_ful: Value::Undefined,
            on_rej: Value::Bool(done),
        },
    );
    Ok(())
}

fn afs_step(rt: &mut Runtime, this: Value, v: Value, mode: u8) -> NResult {
    let p = rt.new_promise();
    let r = (|| {
        let Some((it, next)) = afs_parts(rt, this) else {
            return Err(rt.type_error("not an async-from-sync iterator"));
        };
        let res = match mode {
            RESUME_NEXT => rt.call_function(next, it, &[v])?,
            _ => {
                let name = if mode == RESUME_RETURN {
                    "return"
                } else {
                    "throw"
                };
                let k = super::key(rt, name);
                let m = rt.get_prop(it, k)?;
                if m.is_nullish() {
                    if mode == RESUME_RETURN {
                        let r = rt.iter_result(v, true);
                        rt.fulfill_promise(p, r);
                        return Ok(());
                    }
                    let _ = rt.iter_close(it);
                    return Err(rt.type_error("The iterator does not provide a 'throw' method"));
                }
                rt.call_function(m, it, &[v])?
            }
        };
        afs_continue(rt, p, res)
    })();
    if let Err(e) = r {
        rt.reject_promise(p, e);
    }
    Ok(Value::Object(p))
}

fn afs_next(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    afs_step(rt, this, arg(args, 0), RESUME_NEXT)
}

fn afs_return(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    afs_step(rt, this, arg(args, 0), RESUME_RETURN)
}

fn afs_throw(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    afs_step(rt, this, arg(args, 0), RESUME_THROW)
}
