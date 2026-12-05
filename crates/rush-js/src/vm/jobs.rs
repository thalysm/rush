//! Promises (núcleo) e a fila de microtarefas.
//!
//! Segue a especificação: reações viram jobs na fila, resolução com
//! thenable agenda `NewPromiseResolveThenableJob`, `await` usa
//! `PerformPromiseThen` direto na promise (um tique para promises nativas),
//! o que reproduz a ordem de execução do V8/SpiderMonkey. As funções de
//! resolução internas (`Undefined` nos campos da reação) evitam criar
//! objetos de função no caso comum (`then` de promise nativa, `await`).

use crate::heap::{CoKind, ObjKind, Object, PState, PromiseData, ReactKind, Reaction};
use crate::value::{ObjRef, Value};

use super::{JsResult, Runtime};

pub(crate) const RESUME_NEXT: u8 = 0;
pub(crate) const RESUME_THROW: u8 = 1;
pub(crate) const RESUME_RETURN: u8 = 2;

pub(crate) enum Job {
    Reaction {
        r: Reaction,
        arg: Value,
        rejected: bool,
    },
    Thenable {
        promise: ObjRef,
        thenable: Value,
        then: Value,
    },
    /// Chama `f(arg)` (`arg` = `Empty`: sem argumentos).
    Call(Value, Value),
    /// CleanupFinalizationRegistry: chama o callback para cada célula
    /// morta que ainda estiver no registro.
    Cleanup(ObjRef),
}

impl Job {
    pub(crate) fn roots(&self, out: &mut Vec<Value>) {
        match self {
            Job::Reaction { r, arg, .. } => {
                out.extend([r.cap, r.resolve, r.reject, r.on_ful, r.on_rej, *arg]);
            }
            Job::Thenable {
                promise,
                thenable,
                then,
            } => out.extend([Value::Object(*promise), *thenable, *then]),
            Job::Call(f, a) => out.extend([*f, *a]),
            Job::Cleanup(o) => out.push(Value::Object(*o)),
        }
    }
}

impl Runtime {
    // ------------------------------------------------------------ criação

    pub(crate) fn new_promise_with_proto(&mut self, proto: Option<ObjRef>) -> ObjRef {
        self.alloc_obj(Object::new(
            proto,
            ObjKind::Promise(Box::new(PromiseData {
                state: PState::Pending,
                result: Value::Undefined,
                reactions: Vec::new(),
                handled: false,
            })),
        ))
    }

    pub(crate) fn new_promise(&mut self) -> ObjRef {
        let p = self.realm.promise_proto;
        self.new_promise_with_proto(p)
    }

    pub(crate) fn is_promise(&self, v: Value) -> bool {
        matches!(v, Value::Object(o) if matches!(self.heap.obj(o).kind, ObjKind::Promise(_)))
    }

    pub(crate) fn promise_state(&self, p: ObjRef) -> Option<(PState, Value)> {
        match &self.heap.obj(p).kind {
            ObjKind::Promise(d) => Some((d.state, d.result)),
            _ => None,
        }
    }

    // ------------------------------------------------------ transições

    fn settle(&mut self, p: ObjRef, v: Value, rejected: bool) {
        let (reactions, handled) = match &mut self.heap.obj_mut(p).kind {
            ObjKind::Promise(d) if d.state == PState::Pending => {
                d.state = if rejected {
                    PState::Rejected
                } else {
                    PState::Fulfilled
                };
                d.result = v;
                (std::mem::take(&mut d.reactions), d.handled)
            }
            _ => return,
        };
        if rejected && !handled {
            self.pending_rejections.push(p);
        }
        for r in reactions {
            self.jobs.push_back(Job::Reaction {
                r,
                arg: v,
                rejected,
            });
        }
    }

    pub(crate) fn fulfill_promise(&mut self, p: ObjRef, v: Value) {
        self.settle(p, v, false);
    }

    pub(crate) fn reject_promise(&mut self, p: ObjRef, reason: Value) {
        self.settle(p, reason, true);
    }

    /// Lógica da função `resolve` (sem o "já resolvida"): thenables viram
    /// um job; erro ao ler `then` rejeita.
    pub(crate) fn resolve_promise(&mut self, p: ObjRef, resolution: Value) {
        if let Value::Object(r) = resolution {
            if r == p {
                let e = self.type_error("Chaining cycle detected for promise #<Promise>");
                self.reject_promise(p, e);
                return;
            }
            // Caminho rápido: promise nativa com `then` intacto.
            let then = if self.has_intact_then(r) {
                self.realm.promise_then.map(Value::Object)
            } else {
                None
            };
            let then = match then {
                Some(t) => t,
                None => {
                    let mark = self.temp_roots.len();
                    self.temp_roots.push(Value::Object(p));
                    self.temp_roots.push(resolution);
                    let tk = self.atoms.then;
                    let t = self.get_prop(resolution, tk);
                    self.temp_roots.truncate(mark);
                    match t {
                        Ok(t) => t,
                        Err(e) => {
                            self.reject_promise(p, e);
                            return;
                        }
                    }
                }
            };
            if self.is_callable(then) {
                self.jobs.push_back(Job::Thenable {
                    promise: p,
                    thenable: resolution,
                    then,
                });
                return;
            }
        }
        self.fulfill_promise(p, resolution);
    }

    /// Promise nativa cujo `then` é o original (sem propriedade própria e
    /// com o protótipo padrão).
    fn has_intact_then(&self, o: ObjRef) -> bool {
        let ob = self.heap.obj(o);
        if !matches!(ob.kind, ObjKind::Promise(_)) || ob.proto != self.realm.promise_proto {
            return false;
        }
        let (Some(pp), Some(then)) = (self.realm.promise_proto, self.realm.promise_then) else {
            return false;
        };
        let tk = self.atoms.then;
        if self.heap.find_own(o, tk).is_some() {
            return false;
        }
        matches!(super::props::get_data_quiet(self, pp, tk), Some(Value::Object(t)) if t == then)
    }

    // ------------------------------------------------ funções de resolução

    /// Cria o par `resolve`/`reject` de uma promise (com o "já resolvida"
    /// compartilhado num registro interno).
    pub(crate) fn create_resolving_functions(&mut self, p: ObjRef) -> (Value, Value) {
        let rec = self.alloc_array(vec![Value::Object(p), Value::Bool(false)]);
        let res = self.make_native("", resolve_fn, 1, false, Value::Object(rec));
        let rej = self.make_native("", reject_fn, 1, false, Value::Object(rec));
        (Value::Object(res), Value::Object(rej))
    }

    // ------------------------------------------------------------- then

    /// PerformPromiseThen.
    pub(crate) fn perform_then(&mut self, p: ObjRef, r: Reaction) {
        let (state, result) = match &mut self.heap.obj_mut(p).kind {
            ObjKind::Promise(d) => {
                let st = (d.state, d.result);
                if d.state == PState::Pending {
                    d.reactions.push(r);
                }
                d.handled = true;
                st
            }
            _ => return,
        };
        match state {
            PState::Pending => {}
            PState::Fulfilled => self.jobs.push_back(Job::Reaction {
                r,
                arg: result,
                rejected: false,
            }),
            PState::Rejected => self.jobs.push_back(Job::Reaction {
                r,
                arg: result,
                rejected: true,
            }),
        }
    }

    /// `then` com handlers de JS e promise derivada nativa (sem objetos de
    /// função de resolução).
    pub(crate) fn then_internal(&mut self, p: ObjRef, on_ful: Value, on_rej: Value) -> ObjRef {
        let d = self.new_promise();
        self.perform_then(
            p,
            Reaction {
                kind: ReactKind::Js,
                cap: Value::Object(d),
                resolve: Value::Undefined,
                reject: Value::Undefined,
                on_ful,
                on_rej,
            },
        );
        d
    }

    /// PromiseResolve(%Promise%, v).
    pub(crate) fn promise_resolve_intrinsic(&mut self, v: Value) -> JsResult<ObjRef> {
        if let Value::Object(o) = v {
            if matches!(self.heap.obj(o).kind, ObjKind::Promise(_)) {
                let ck = self.atoms.constructor;
                let c = self.get_prop(v, ck)?;
                if matches!((c, self.realm.promise_ctor), (Value::Object(a), Some(b)) if a == b) {
                    return Ok(o);
                }
            }
        }
        let mark = self.temp_roots.len();
        self.temp_roots.push(v);
        let p = self.new_promise();
        self.temp_roots.push(Value::Object(p));
        self.resolve_promise(p, v);
        self.temp_roots.truncate(mark);
        Ok(p)
    }

    /// `await v`: liga a corrotina à promise.
    pub(crate) fn await_value(&mut self, v: Value, co: ObjRef) -> JsResult<()> {
        let p = self.promise_resolve_intrinsic(v)?;
        self.perform_then(
            p,
            Reaction {
                kind: ReactKind::Await,
                cap: Value::Undefined,
                resolve: Value::Undefined,
                reject: Value::Undefined,
                on_ful: Value::Object(co),
                on_rej: Value::Undefined,
            },
        );
        Ok(())
    }

    // -------------------------------------------------------------- jobs

    pub(crate) fn run_job(&mut self, job: Job) -> JsResult<()> {
        let mark = self.temp_roots.len();
        job.roots(&mut self.temp_roots);
        let r = self.run_job_inner(job);
        self.temp_roots.truncate(mark);
        r
    }

    fn run_job_inner(&mut self, job: Job) -> JsResult<()> {
        match job {
            Job::Call(f, a) => {
                if a.is_empty() {
                    self.call_function(f, Value::Undefined, &[])?;
                } else {
                    self.call_function(f, Value::Undefined, &[a])?;
                }
                Ok(())
            }
            Job::Thenable {
                promise,
                thenable,
                then,
            } => {
                let (res, rej) = self.create_resolving_functions(promise);
                self.temp_roots.push(res);
                self.temp_roots.push(rej);
                if let Err(e) = self.call_function(then, thenable, &[res, rej]) {
                    self.temp_roots.push(e);
                    self.call_function(rej, Value::Undefined, &[e])?;
                }
                Ok(())
            }
            Job::Reaction { r, arg, rejected } => self.run_reaction(r, arg, rejected),
            Job::Cleanup(o) => {
                let mut held = Vec::new();
                let mut cb = Value::Undefined;
                if let ObjKind::FinReg(f) = &mut self.heap.obj_mut(o).kind {
                    cb = f.callback;
                    f.cells.retain(|c| {
                        if c.target.is_none() {
                            held.push(c.held);
                            false
                        } else {
                            true
                        }
                    });
                }
                let mark = self.temp_roots.len();
                self.temp_roots.extend_from_slice(&held);
                let mut r = Ok(());
                for h in held {
                    if let Err(e) = self.call_function(cb, Value::Undefined, &[h]) {
                        r = Err(e);
                        break;
                    }
                }
                self.temp_roots.truncate(mark);
                r
            }
        }
    }

    fn run_reaction(&mut self, r: Reaction, arg: Value, rejected: bool) -> JsResult<()> {
        match r.kind {
            ReactKind::Js => {
                let handler = if rejected { r.on_rej } else { r.on_ful };
                let res = if self.is_callable(handler) {
                    self.call_function(handler, Value::Undefined, &[arg])
                } else if rejected {
                    Err(arg)
                } else {
                    Ok(arg)
                };
                if r.cap.is_undefined() {
                    return Ok(());
                }
                match res {
                    Ok(v) => {
                        self.temp_roots.push(v);
                        self.cap_settle(&r, v, false)
                    }
                    Err(e) => {
                        self.temp_roots.push(e);
                        self.cap_settle(&r, e, true)
                    }
                }
            }
            ReactKind::Await => {
                let Value::Object(co) = r.on_ful else {
                    return Ok(());
                };
                let mode = if rejected { RESUME_THROW } else { RESUME_NEXT };
                self.co_resume_job(co, arg, mode);
                Ok(())
            }
            ReactKind::AsyncGenReturn => {
                let Value::Object(g) = r.on_ful else {
                    return Ok(());
                };
                self.async_gen_return_settled(g, arg, rejected);
                Ok(())
            }
            ReactKind::AsyncFromSync => {
                let Value::Object(cap) = r.cap else {
                    return Ok(());
                };
                if rejected {
                    self.reject_promise(cap, arg);
                } else {
                    let done = matches!(r.on_rej, Value::Bool(true));
                    let res = self.iter_result(arg, done);
                    self.fulfill_promise(cap, res);
                }
                Ok(())
            }
        }
    }

    /// Resolve/rejeita a promise derivada de uma reação.
    fn cap_settle(&mut self, r: &Reaction, v: Value, rejected: bool) -> JsResult<()> {
        let f = if rejected { r.reject } else { r.resolve };
        if f.is_undefined() {
            if let Value::Object(p) = r.cap {
                if rejected {
                    self.reject_promise(p, v);
                } else {
                    self.resolve_promise(p, v);
                }
            }
            return Ok(());
        }
        self.call_function(f, Value::Undefined, &[v])?;
        Ok(())
    }

    /// Retoma uma corrotina a partir de um job de `await`.
    fn co_resume_job(&mut self, co: ObjRef, v: Value, mode: u8) {
        let kind = match &self.heap.obj(co).kind {
            ObjKind::Coroutine(c) => c.kind,
            _ => return,
        };
        let r = self.co_resume(co, v, mode);
        match kind {
            CoKind::AsyncGenerator => {
                self.async_gen_after_step(co, r);
                self.async_gen_resume_next(co);
            }
            _ => {
                // Funções async capturam as próprias exceções (rejeitam a
                // promise); um erro aqui só pode ser interno.
                if let Err(e) = r {
                    self.report_exception(e);
                }
            }
        }
    }

    /// `{ value, done }`.
    pub(crate) fn iter_result(&mut self, value: Value, done: bool) -> Value {
        let o = self.alloc_obj(Object::new(self.realm.object_proto, ObjKind::Ordinary));
        let vk = self.atoms.value;
        let dk = self.atoms.done;
        self.heap.add_prop(o, vk, value, crate::heap::DEFAULT_ATTRS);
        self.heap
            .add_prop(o, dk, Value::Bool(done), crate::heap::DEFAULT_ATTRS);
        Value::Object(o)
    }
}

/// Lê o registro `[promise, jaResolvida]` da função de resolução.
fn take_record(rt: &mut Runtime) -> Option<ObjRef> {
    let Value::Object(rec) = rt.callee_data() else {
        return None;
    };
    let ob = rt.heap.obj_mut(rec);
    if matches!(ob.elements.get(1), Some(Value::Bool(true))) {
        return None;
    }
    let p = ob.elements.first().copied();
    if let Some(slot) = ob.elements.get_mut(1) {
        *slot = Value::Bool(true);
    }
    match p {
        Some(Value::Object(p)) => Some(p),
        _ => None,
    }
}

fn resolve_fn(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(p) = take_record(rt) {
        let v = args.first().copied().unwrap_or(Value::Undefined);
        rt.resolve_promise(p, v);
    }
    Ok(Value::Undefined)
}

fn reject_fn(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    if let Some(p) = take_record(rt) {
        let v = args.first().copied().unwrap_or(Value::Undefined);
        rt.reject_promise(p, v);
    }
    Ok(Value::Undefined)
}
