//! Corrotinas: geradores, funções async e geradores assíncronos.
//!
//! Um frame suspenso (`yield`/`await`) sai do `Vec` de frames: os
//! registradores e a pilha de operandos dele são copiados para um
//! `SavedFrame` no heap, junto com os handlers de exceção ativos. Retomar
//! empilha tudo de novo e continua o laço do interpretador; nenhuma
//! recursão no Rust é necessária entre corrotinas.

use std::collections::VecDeque;

use crate::bytecode::Op;
use crate::heap::{
    AsyncGenRequest, CoKind, CoState, Coroutine, ObjKind, Object, ReactKind, Reaction, SavedFrame,
};
use crate::value::{ObjRef, Value};

use super::jobs::{RESUME_NEXT, RESUME_RETURN, RESUME_THROW};
use super::{Frame, Handler, JsResult, Runtime, MAX_FRAMES};

/// Resultado de tratar uma exceção no interpretador.
pub(crate) enum Unwound {
    /// Um handler (ou uma função async) pegou: continua o laço.
    Continue,
    /// O frame de entrada terminou "normalmente" (função async rejeitada).
    Return(Value),
    /// A exceção sai do `run`.
    Throw(Value),
}

impl Runtime {
    pub(crate) fn new_coroutine(&mut self, kind: CoKind, proto: Option<ObjRef>) -> ObjRef {
        self.alloc_obj(Object::new(
            proto,
            ObjKind::Coroutine(Box::new(Coroutine {
                kind,
                state: if kind == CoKind::Async {
                    CoState::Executing
                } else {
                    CoState::SuspendedStart
                },
                frame: None,
                promise: Value::Undefined,
                queue: VecDeque::new(),
                raw_result: false,
            })),
        ))
    }

    pub(crate) fn co_mut(&mut self, co: ObjRef) -> Option<&mut Coroutine> {
        match &mut self.heap.obj_mut(co).kind {
            ObjKind::Coroutine(c) => Some(c),
            _ => None,
        }
    }

    pub(crate) fn co_ref(&self, co: ObjRef) -> Option<&Coroutine> {
        match &self.heap.obj(co).kind {
            ObjKind::Coroutine(c) => Some(c),
            _ => None,
        }
    }

    /// Tira o frame `fi` (o do topo) da VM e devolve o estado salvo; a
    /// execução retoma em `pc`.
    pub(crate) fn save_frame(&mut self, fi: usize, pc: usize) -> Box<SavedFrame> {
        let base = self.frames[fi].base;
        let mut handlers = Vec::new();
        while self.handlers.last().is_some_and(|h| h.frame >= fi) {
            let h = self.handlers.pop().expect("handler");
            handlers.push((h.pc, h.sp - base, h.env));
        }
        handlers.reverse();
        let f = self.frames.pop().expect("frame");
        let regs = self.stack.split_off(base);
        self.stack.truncate(base - 2);
        Box::new(SavedFrame {
            code: f.code,
            pc,
            env: f.env,
            this: f.this,
            callee: f.callee,
            new_target: f.new_target,
            regs,
            handlers,
        })
    }

    /// Retoma a corrotina com `v` no modo `RESUME_*` e roda até a próxima
    /// suspensão ou o fim. Devolve o valor entregue (`yield`, `return`).
    pub(crate) fn co_resume(&mut self, co: ObjRef, v: Value, mode: u8) -> JsResult<Value> {
        let saved = match self.co_mut(co) {
            Some(c) => {
                c.state = CoState::Executing;
                c.frame.take()
            }
            None => None,
        };
        let Some(saved) = saved else {
            return Err(self.type_error("Generator is already running"));
        };
        if self.frames.len() >= MAX_FRAMES {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        let SavedFrame {
            code,
            pc,
            env,
            this,
            callee,
            new_target,
            regs,
            handlers,
        } = *saved;
        self.stack
            .push(callee.map_or(Value::Undefined, Value::Object));
        self.stack.push(this);
        let base = self.stack.len();
        self.stack.extend(regs);
        if let Some(top) = self.frames.last_mut() {
            top.pc = self.pc;
        }
        let fi = self.frames.len();
        for (hpc, sp, henv) in handlers {
            self.handlers.push(Handler {
                frame: fi,
                pc: hpc,
                sp: base + sp,
                env: henv,
            });
        }
        let prev = code.ops[pc - 1];
        self.frames.push(Frame {
            code,
            pc,
            base,
            env,
            this,
            callee,
            new_target,
            construct: false,
            derived: false,
            co: Some(co),
        });
        self.pc = pc;
        self.resume_mode = mode;
        let mut throw = None;
        match prev {
            Op::InitialYield(_) => {}
            Op::Yield(t) => match mode {
                RESUME_NEXT => {
                    self.stack.push(v);
                    self.pc = t as usize;
                }
                RESUME_RETURN => self.stack.push(v),
                _ => throw = Some(v),
            },
            Op::YieldDelegate(r) | Op::AsyncDelegateStep(r) => {
                self.stack[base + r as usize + 2] = Value::Number(mode as f64);
                self.stack.push(v);
                self.pc = if matches!(prev, Op::YieldDelegate(_)) {
                    pc - 1
                } else {
                    pc - 3
                };
            }
            _ => {
                // `await`
                if mode == RESUME_NEXT {
                    self.stack.push(v);
                } else {
                    throw = Some(v);
                }
            }
        }
        match throw {
            Some(e) => self.run_from_native_throw(fi, e),
            None => self.run_from_native(fi),
        }
    }

    /// Começa a execução no frame `entry` já lançando `exc` nele.
    pub(crate) fn run_from_native_throw(&mut self, entry: usize, exc: Value) -> JsResult<Value> {
        let saved = std::mem::replace(&mut self.in_native, false);
        let r = match self.unwind(exc, entry) {
            Unwound::Continue => self.run(entry),
            Unwound::Return(v) => Ok(v),
            Unwound::Throw(e) => Err(e),
        };
        self.in_native = saved;
        if saved {
            match r {
                Ok(v) | Err(v) => self.temp_roots.push(v),
            }
        }
        r
    }

    /// Trata exceção: desvia para o handler mais próximo deste `run`. Uma
    /// função async no caminho rejeita a própria promise e devolve-a ao
    /// chamador; geradores no caminho terminam.
    pub(crate) fn unwind(&mut self, exc: Value, entry: usize) -> Unwound {
        loop {
            let top = self.frames.len() - 1;
            if let Some(h) = self.handlers.last() {
                if h.frame == top {
                    let h = self.handlers.pop().expect("handler");
                    self.stack.truncate(h.sp);
                    if let Some(f) = self.frames.last_mut() {
                        f.env = h.env;
                    }
                    self.pc = h.pc;
                    self.stack.push(exc);
                    return Unwound::Continue;
                }
            }
            let base = self.frames[top].base;
            if let Some(co) = self.frames[top].co {
                let kind = self.co_ref(co).map(|c| c.kind);
                if let Some(c) = self.co_mut(co) {
                    c.state = CoState::Completed;
                    c.frame = None;
                }
                if kind == Some(CoKind::Async) {
                    let p = self.co_ref(co).map_or(Value::Undefined, |c| c.promise);
                    if let Value::Object(po) = p {
                        self.reject_promise(po, exc);
                    }
                    self.frames.pop();
                    self.stack.truncate(base - 2);
                    if top == entry {
                        if let Some(f) = self.frames.last() {
                            self.pc = f.pc;
                        }
                        return Unwound::Return(p);
                    }
                    self.stack.push(p);
                    self.pc = self.frames[self.frames.len() - 1].pc;
                    return Unwound::Continue;
                }
            }
            self.frames.pop();
            self.stack.truncate(base - 2);
            if top == entry {
                if let Some(f) = self.frames.last() {
                    self.pc = f.pc;
                }
                return Unwound::Throw(exc);
            }
        }
    }

    // ------------------------------------------------------ geradores

    /// `next`/`throw`/`return` de um gerador síncrono.
    pub(crate) fn generator_resume(&mut self, this: Value, v: Value, mode: u8) -> JsResult<Value> {
        let co = match this {
            Value::Object(o) => match &self.heap.obj(o).kind {
                ObjKind::Coroutine(c) if c.kind == CoKind::Generator => Some((o, c.state)),
                _ => None,
            },
            _ => None,
        };
        let Some((co, state)) = co else {
            let name = match mode {
                RESUME_THROW => "throw",
                RESUME_RETURN => "return",
                _ => "next",
            };
            return Err(self.type_error(&format!("{name} method called on incompatible receiver")));
        };
        match state {
            CoState::Executing => return Err(self.type_error("Generator is already running")),
            CoState::Completed => {
                return match mode {
                    RESUME_THROW => Err(v),
                    RESUME_RETURN => Ok(self.iter_result(v, true)),
                    _ => Ok(self.iter_result(Value::Undefined, true)),
                }
            }
            CoState::SuspendedStart if mode != RESUME_NEXT => {
                if let Some(c) = self.co_mut(co) {
                    c.state = CoState::Completed;
                    c.frame = None;
                }
                return if mode == RESUME_THROW {
                    Err(v)
                } else {
                    Ok(self.iter_result(v, true))
                };
            }
            _ => {}
        }
        let r = self.co_resume(co, v, mode);
        let (done, raw) = self.co_ref(co).map_or((true, false), |c| {
            (c.state == CoState::Completed, c.raw_result)
        });
        match r {
            Ok(x) if raw && !done => Ok(x),
            Ok(x) => Ok(self.iter_result(x, done)),
            Err(e) => {
                if let Some(c) = self.co_mut(co) {
                    c.state = CoState::Completed;
                    c.frame = None;
                }
                Err(e)
            }
        }
    }

    // --------------------------------------------- geradores assíncronos

    /// AsyncGeneratorEnqueue + retomada: devolve a promise do pedido.
    pub(crate) fn async_gen_enqueue(&mut self, this: Value, v: Value, mode: u8) -> Value {
        let p = self.new_promise();
        let co = match this {
            Value::Object(o) => match &self.heap.obj(o).kind {
                ObjKind::Coroutine(c) if c.kind == CoKind::AsyncGenerator => Some(o),
                _ => None,
            },
            _ => None,
        };
        let Some(co) = co else {
            let e = self.type_error("AsyncGenerator method called on incompatible receiver");
            self.reject_promise(p, e);
            return Value::Object(p);
        };
        if let Some(c) = self.co_mut(co) {
            c.queue.push_back(AsyncGenRequest {
                mode,
                value: v,
                promise: p,
            });
        }
        self.async_gen_resume_next(co);
        Value::Object(p)
    }

    fn async_gen_front(&self, co: ObjRef) -> Option<(u8, Value, ObjRef)> {
        self.co_ref(co)
            .and_then(|c| c.queue.front())
            .map(|r| (r.mode, r.value, r.promise))
    }

    fn async_gen_pop(&mut self, co: ObjRef) -> Option<ObjRef> {
        self.co_mut(co)
            .and_then(|c| c.queue.pop_front())
            .map(|r| r.promise)
    }

    /// Processa a fila de pedidos enquanto o gerador não está rodando.
    pub(crate) fn async_gen_resume_next(&mut self, co: ObjRef) {
        loop {
            let Some(state) = self.co_ref(co).map(|c| c.state) else {
                return;
            };
            if matches!(state, CoState::Executing | CoState::AwaitingReturn) {
                return;
            }
            let Some((mode, value, _)) = self.async_gen_front(co) else {
                return;
            };
            let mut state = state;
            if mode != RESUME_NEXT && state == CoState::SuspendedStart {
                if let Some(c) = self.co_mut(co) {
                    c.state = CoState::Completed;
                    c.frame = None;
                }
                state = CoState::Completed;
            }
            if state == CoState::Completed {
                match mode {
                    RESUME_RETURN => {
                        if let Some(c) = self.co_mut(co) {
                            c.state = CoState::AwaitingReturn;
                        }
                        let mark = self.temp_roots.len();
                        self.temp_roots.push(Value::Object(co));
                        let pr = self.promise_resolve_intrinsic(value);
                        self.temp_roots.truncate(mark);
                        match pr {
                            Ok(p) => self.perform_then(
                                p,
                                Reaction {
                                    kind: ReactKind::AsyncGenReturn,
                                    cap: Value::Undefined,
                                    resolve: Value::Undefined,
                                    reject: Value::Undefined,
                                    on_ful: Value::Object(co),
                                    on_rej: Value::Undefined,
                                },
                            ),
                            Err(e) => self.async_gen_return_settled(co, e, true),
                        }
                        return;
                    }
                    RESUME_THROW => {
                        if let Some(p) = self.async_gen_pop(co) {
                            self.reject_promise(p, value);
                        }
                    }
                    _ => {
                        if let Some(p) = self.async_gen_pop(co) {
                            let r = self.iter_result(Value::Undefined, true);
                            self.fulfill_promise(p, r);
                        }
                    }
                }
                continue;
            }
            // Suspenso: retoma o corpo.
            let mark = self.temp_roots.len();
            self.temp_roots.push(Value::Object(co));
            let r = self.co_resume(co, value, mode);
            self.temp_roots.truncate(mark);
            self.async_gen_after_step(co, r);
        }
    }

    /// Depois de rodar o corpo: `yield` resolve o pedido da frente, o fim
    /// resolve com `done: true`, exceção rejeita; `await` não faz nada.
    pub(crate) fn async_gen_after_step(&mut self, co: ObjRef, r: JsResult<Value>) {
        let Some((state, has_frame)) = self.co_ref(co).map(|c| (c.state, c.frame.is_some())) else {
            return;
        };
        match r {
            Err(e) => {
                if let Some(c) = self.co_mut(co) {
                    c.state = CoState::Completed;
                    c.frame = None;
                }
                if let Some(p) = self.async_gen_pop(co) {
                    self.reject_promise(p, e);
                }
            }
            Ok(v) => match state {
                CoState::SuspendedYield => {
                    if let Some(p) = self.async_gen_pop(co) {
                        let res = self.iter_result(v, false);
                        self.fulfill_promise(p, res);
                    }
                }
                CoState::Completed => {
                    if let Some(p) = self.async_gen_pop(co) {
                        let res = self.iter_result(v, true);
                        self.fulfill_promise(p, res);
                    }
                }
                _ => {
                    // Parado num `await` (frame salvo): o job retoma.
                    let _ = has_frame;
                }
            },
        }
    }

    /// O valor de `return(v)` de um gerador já terminado foi resolvido.
    pub(crate) fn async_gen_return_settled(&mut self, co: ObjRef, v: Value, rejected: bool) {
        if let Some(c) = self.co_mut(co) {
            c.state = CoState::Completed;
        }
        if let Some(p) = self.async_gen_pop(co) {
            if rejected {
                self.reject_promise(p, v);
            } else {
                let r = self.iter_result(v, true);
                self.fulfill_promise(p, r);
            }
        }
        self.async_gen_resume_next(co);
    }
}
