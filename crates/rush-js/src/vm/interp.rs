//! Laço do interpretador de bytecode.
//!
//! Disciplina de GC: a coleta só acontece em pontos seguros (chamadas e
//! saltos para trás), quando todo valor vivo está na pilha da VM. Operações
//! que podem chamar JS (getters, `valueOf`...) leem os operandos sem tirá-los
//! da pilha e só os removem no fim.

use std::rc::Rc;

use crate::bytecode::{
    Op, CMP_EQ, CMP_GE, CMP_GT, CMP_LE, CMP_LT, CMP_STRICT_EQ, CMP_STRICT_NE, ERR_REFERENCE,
    ERR_SYNTAX, IC_ADD, METHOD_ENUMERABLE, METHOD_GETTER, METHOD_SETTER,
};
use crate::heap::{
    ForIn, ObjKind, Object, ACCESSOR, CONFIGURABLE, DICT_SHAPE, ENUMERABLE, WRITABLE,
};
use crate::numconv;
use crate::value::{Key, ObjRef, Value};

use super::call::Setup;
use super::coro::Unwound;
use super::jobs::{RESUME_NEXT, RESUME_RETURN, RESUME_THROW};
use super::{Handler, JsResult, Runtime};
use crate::heap::{CoKind, CoState};

impl Runtime {
    /// Executa até o frame `entry` retornar; devolve o valor de retorno.
    pub(crate) fn run(&mut self, entry: usize) -> JsResult<Value> {
        #[cfg(feature = "perfil")]
        super::perfil::start(self.frames.len() == 1);
        let mut code = self.frames[self.frames.len() - 1].code.clone();
        let mut fi = self.frames.len() - 1;
        let mut ip = self.pc;

        macro_rules! reload {
            () => {{
                fi = self.frames.len() - 1;
                code = self.frames[fi].code.clone();
                ip = self.pc;
            }};
        }
        macro_rules! throw {
            ($e:expr) => {{
                let exc = $e;
                match self.unwind(exc, entry) {
                    Unwound::Continue => {
                        reload!();
                        continue;
                    }
                    Unwound::Return(v) => return Ok(v),
                    Unwound::Throw(e) => return Err(e),
                }
            }};
        }
        /// Entrega `v` a quem chamou o frame `fi` (que já saiu da VM).
        macro_rules! deliver {
            ($v:expr) => {{
                let v = $v;
                if fi == entry {
                    if let Some(f) = self.frames.last() {
                        self.pc = f.pc;
                    }
                    return Ok(v);
                }
                self.stack.push(v);
                self.pc = self.frames[self.frames.len() - 1].pc;
                reload!();
            }};
        }
        macro_rules! tri {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(e) => throw!(e),
                }
            };
        }
        macro_rules! pop {
            () => {
                self.stack.pop().unwrap_or(Value::Undefined)
            };
        }
        macro_rules! top {
            () => {
                *self.stack.last().unwrap_or(&Value::Undefined)
            };
        }
        macro_rules! peek {
            ($n:expr) => {
                self.stack[self.stack.len() - 1 - $n]
            };
        }
        macro_rules! set_top {
            ($v:expr) => {{
                let v = $v;
                if let Some(t) = self.stack.last_mut() {
                    *t = v;
                }
            }};
        }
        /// Substitui os `n` operandos do topo por `v`.
        macro_rules! replace {
            ($n:expr, $v:expr) => {{
                let v = $v;
                let l = self.stack.len() - $n;
                self.stack.truncate(l);
                self.stack.push(v);
            }};
        }
        macro_rules! num_binop {
            ($op:expr, $f:expr) => {{
                let n = self.stack.len();
                let (a, b) = (self.stack[n - 2], self.stack[n - 1]);
                let r = if let (Value::Number(x), Value::Number(y)) = (a, b) {
                    Value::Number($f(x, y))
                } else {
                    tri!(self.arith_slow($op, a, b))
                };
                replace!(2, r);
            }};
        }
        macro_rules! int_binop {
            ($op:expr, $f:expr) => {{
                let n = self.stack.len();
                let (a, b) = (self.stack[n - 2], self.stack[n - 1]);
                let r = if let (Value::Number(x), Value::Number(y)) = (a, b) {
                    let r: f64 = $f(
                        numconv::to_int32(x),
                        numconv::to_int32(y),
                        numconv::to_uint32(y),
                    );
                    Value::Number(r)
                } else {
                    tri!(self.arith_slow($op, a, b))
                };
                replace!(2, r);
            }};
        }

        loop {
            // As instruções comuns correm no laço curto; ele para na primeira
            // que precisa deste.
            let pc = self.run_fast(entry, ip);
            // Frame pode ter mudado (chamadas e retornos simples são lá).
            // Mesmo índice não basta: pode ser outra chamada na mesma altura.
            let top = self.frames.len() - 1;
            if top != fi || !Rc::ptr_eq(&code, &self.frames[top].code) {
                fi = top;
                code = self.frames[fi].code.clone();
            }
            let base = self.frames[fi].base;
            let op = code.ops[pc];
            ip = pc + 1;
            // `self.pc` só é lido por quem observa o frame (pilhas de erro,
            // chamadas); o laço usa `ip` num registrador.
            self.pc = ip;
            #[cfg(feature = "perfil")]
            self.sample(None, "");
            match op {
                Op::Undef => self.stack.push(Value::Undefined),
                Op::Null => self.stack.push(Value::Null),
                Op::True => self.stack.push(Value::Bool(true)),
                Op::False => self.stack.push(Value::Bool(false)),
                Op::Empty => self.stack.push(Value::Empty),
                Op::Int(i) => self.stack.push(Value::Number(i as f64)),
                Op::Num(i) => self.stack.push(Value::Number(code.nums[i as usize])),
                Op::Str(i) => self.stack.push(Value::String(code.strs[i as usize])),
                Op::Pop => {
                    self.stack.pop();
                }
                Op::Dup => {
                    let v = top!();
                    self.stack.push(v);
                }
                Op::Dup2 => {
                    let (a, b) = (peek!(1), peek!(0));
                    self.stack.push(a);
                    self.stack.push(b);
                }
                Op::Dup3 => {
                    let n = self.stack.len();
                    self.stack.extend_from_within(n - 3..);
                }
                Op::Swap => {
                    let n = self.stack.len();
                    self.stack.swap(n - 1, n - 2);
                }
                Op::Rot3 => {
                    let n = self.stack.len();
                    self.stack[n - 3..].rotate_right(1);
                }
                Op::Rot4 => {
                    let n = self.stack.len();
                    self.stack[n - 4..].rotate_right(1);
                }
                Op::GetReg(r) => {
                    let v = self.stack[base + r as usize];
                    self.stack.push(v);
                }
                Op::SetReg(r) => {
                    let v = pop!();
                    self.stack[base + r as usize] = v;
                }
                Op::GetEnv(h, s) => {
                    let e = self.env_at(fi, h);
                    let v = self.heap.env(e).get(s as usize);
                    self.stack.push(v);
                }
                Op::SetEnv(h, s) => {
                    let v = pop!();
                    let e = self.env_at(fi, h);
                    self.heap.env_mut(e).set(s as usize, v);
                }
                Op::PushEnv(n) => {
                    let parent = self.frames[fi].env;
                    let e = self.heap.alloc_env(parent, n as usize);
                    self.frames[fi].env = Some(e);
                }
                Op::PopEnv => {
                    if let Some(e) = self.frames[fi].env {
                        self.frames[fi].env = self.heap.env(e).parent();
                    }
                }
                Op::CopyEnv => {
                    if let Some(e) = self.frames[fi].env {
                        let ne = self.heap.copy_env(e);
                        self.frames[fi].env = Some(ne);
                    }
                }
                Op::CheckTdz(n) => {
                    if top!().is_empty() {
                        let name = self.heap.str(code.strs[n as usize]).to_rust();
                        throw!(self.reference_error(&format!(
                            "Cannot access '{name}' before initialization"
                        )));
                    }
                }
                Op::ThrowConst(_) => {
                    throw!(self.type_error("Assignment to constant variable."));
                }
                Op::GetGlobal(s) => {
                    let v = tri!(self.global_get(&code, s, false));
                    self.stack.push(v);
                }
                Op::TypeofGlobal(s) => {
                    let v = tri!(self.global_get(&code, s, true));
                    let t = self.typeof_str(v);
                    self.stack.push(Value::String(t));
                }
                Op::SetGlobal(s) => {
                    let v = top!();
                    tri!(self.global_set(&code, s, v));
                    self.stack.pop();
                }
                Op::InitGlobalLex(s) => {
                    let v = pop!();
                    let key = code.sites[s as usize].key;
                    if let Some(e) = self.global_lex.get_mut(&key) {
                        e.0 = v;
                    }
                }
                Op::DeleteGlobal(s) => {
                    let key = code.sites[s as usize].key;
                    let r = if self.global_lex.contains_key(&key) {
                        false
                    } else {
                        let g = self.global_obj();
                        self.delete_prop(g, key)
                    };
                    self.stack.push(Value::Bool(r));
                }
                Op::DeclareGlobals(i) => {
                    tri!(self.declare_globals(&code, i));
                }
                Op::GetProp(s) => {
                    let site = &code.sites[s as usize];
                    let recv = top!();
                    if let Some(v) = self.quick_get(recv, site) {
                        set_top!(v);
                        continue;
                    }
                    let v = tri!(self.get_prop_ic(recv, site.key, &site.ic));
                    set_top!(v);
                }
                Op::GetMethod(s) => {
                    let site = &code.sites[s as usize];
                    let recv = top!();
                    let f = match self.quick_get(recv, site) {
                        Some(v) => v,
                        None => tri!(self.get_prop_ic(recv, site.key, &site.ic)),
                    };
                    set_top!(f);
                    self.stack.push(recv);
                }
                Op::SetProp(s) => {
                    let site = &code.sites[s as usize];
                    let (obj, v) = (peek!(1), peek!(0));
                    if let Value::Object(o) = obj {
                        if self.ic_set(o, site.ic.get(), v) {
                            replace!(2, v);
                            continue;
                        }
                    }
                    let from = match obj {
                        Value::Object(o) => self.heap.obj(o).shape,
                        _ => DICT_SHAPE,
                    };
                    tri!(self.set_prop(obj, site.key, v, code.strict));
                    if let Value::Object(o) = obj {
                        let to = self.heap.obj(o).shape;
                        if self.heap.added_by_set(from, site.key, to) {
                            // Propriedade nova: o próximo objeto igual pula
                            // a busca (`add_by_ic`).
                            site.ic.set(crate::bytecode::Ic {
                                shape: from,
                                slot: 0,
                                holder: IC_ADD,
                                holder_shape: to,
                                epoch: self.heap.epoch,
                            });
                        } else if let Some(ic) = self.ic_for_set(o, site.key) {
                            site.ic.set(ic);
                        }
                    }
                    replace!(2, v);
                }
                Op::GetElem => {
                    let (obj, key) = (peek!(1), peek!(0));
                    let v = tri!(self.get_elem(obj, key));
                    replace!(2, v);
                }
                Op::GetElemMethod => {
                    let (obj, key) = (peek!(1), peek!(0));
                    let f = tri!(self.get_elem(obj, key));
                    let n = self.stack.len();
                    self.stack[n - 2] = f;
                    self.stack[n - 1] = obj;
                }
                Op::SetElem => {
                    let (obj, key, v) = (peek!(2), peek!(1), peek!(0));
                    tri!(self.set_elem(obj, key, v, code.strict));
                    replace!(3, v);
                }
                Op::DeleteProp(s) => {
                    let key = code.sites[s as usize].key;
                    let obj = top!();
                    let r = tri!(self.delete_value(obj, key, code.strict));
                    set_top!(Value::Bool(r));
                }
                Op::DeleteElem => {
                    let (obj, k) = (peek!(1), peek!(0));
                    let key = tri!(self.to_property_key(k));
                    let r = tri!(self.delete_value(obj, key, code.strict));
                    replace!(2, Value::Bool(r));
                }
                Op::In => {
                    let (k, obj) = (peek!(1), peek!(0));
                    let Value::Object(o) = obj else {
                        let kd = crate::builtins::console::inspect(self, k);
                        let od = crate::builtins::console::inspect(self, obj);
                        throw!(self.type_error(&format!(
                            "Cannot use 'in' operator to search for '{kd}' in {od}"
                        )));
                    };
                    let key = tri!(self.to_property_key(k));
                    let r = tri!(self.has_property_r(o, key));
                    replace!(2, Value::Bool(r));
                }
                Op::ToPropertyKey => {
                    let v = top!();
                    if let Value::Object(_) = v {
                        let p = tri!(self.to_primitive(v, super::ops::Hint::String));
                        let k = match p {
                            Value::Symbol(_) => p,
                            _ => Value::String(tri!(self.to_string(p))),
                        };
                        set_top!(k);
                    }
                }
                Op::LoadHome => {
                    let h = self.frames[fi]
                        .callee
                        .and_then(|c| match &self.heap.obj(c).kind {
                            ObjKind::Function(f) => f.home,
                            _ => None,
                        });
                    self.stack.push(h.map_or(Value::Undefined, Value::Object));
                }
                Op::GetSuper(s) => {
                    let key = code.sites[s as usize].key;
                    let (home, this) = (peek!(1), peek!(0));
                    let v = tri!(self.super_get(home, this, key));
                    replace!(2, v);
                }
                Op::GetSuperElem => {
                    let (home, this, k) = (peek!(2), peek!(1), peek!(0));
                    let key = tri!(self.to_property_key(k));
                    let v = tri!(self.super_get(home, this, key));
                    replace!(3, v);
                }
                Op::SetSuper(s) => {
                    let key = code.sites[s as usize].key;
                    let (home, this, v) = (peek!(2), peek!(1), peek!(0));
                    tri!(self.super_set(home, this, key, v));
                    replace!(3, v);
                }
                Op::SetSuperElem => {
                    let (home, this, k, v) = (peek!(3), peek!(2), peek!(1), peek!(0));
                    let key = tri!(self.to_property_key(k));
                    tri!(self.super_set(home, this, key, v));
                    replace!(4, v);
                }
                Op::GetPrivate => {
                    let (obj, sym) = (peek!(1), peek!(0));
                    let v = tri!(self.private_get(obj, sym));
                    replace!(2, v);
                }
                Op::SetPrivate => {
                    let (obj, sym, v) = (peek!(2), peek!(1), peek!(0));
                    tri!(self.private_set(obj, sym, v));
                    replace!(3, v);
                }
                Op::DefinePrivate(kind) => {
                    let (obj, sym, v) = (peek!(2), peek!(1), peek!(0));
                    if let Value::Object(o) = obj {
                        tri!(self.define_private(o, sym, v, kind));
                    }
                    replace!(3, obj);
                }
                Op::HasPrivate => {
                    let (sym, obj) = (peek!(1), peek!(0));
                    let Value::Object(o) = obj else {
                        throw!(self.type_error("Cannot use 'in' operator to search for a private field in a non-object"));
                    };
                    let r = match sym {
                        Value::Symbol(s) => self.heap.find_own(o, Key::Sym(s)).is_some(),
                        _ => false,
                    };
                    replace!(2, Value::Bool(r));
                }
                Op::NewPrivateName(s) => {
                    let d = code.strs[s as usize];
                    let sym = self.heap.alloc_symbol(Some(d), true);
                    self.stack.push(Value::Symbol(sym));
                }
                Op::Add => {
                    let n = self.stack.len();
                    let (a, b) = (self.stack[n - 2], self.stack[n - 1]);
                    let r = if let (Value::Number(x), Value::Number(y)) = (a, b) {
                        Value::Number(x + y)
                    } else {
                        tri!(self.add(a, b))
                    };
                    replace!(2, r);
                }
                Op::Sub => num_binop!(op, |x: f64, y: f64| x - y),
                Op::Mul => num_binop!(op, |x: f64, y: f64| x * y),
                Op::Div => num_binop!(op, |x: f64, y: f64| x / y),
                Op::Rem => num_binop!(op, |x: f64, y: f64| x % y),
                Op::Exp => num_binop!(op, js_pow),
                Op::Shl => int_binop!(op, |x: i32, _y: i32, u: u32| x.wrapping_shl(u & 31) as f64),
                Op::Shr => int_binop!(op, |x: i32, _y: i32, u: u32| (x >> (u & 31)) as f64),
                Op::UShr => int_binop!(op, |x: i32, _y: i32, u: u32| ((x as u32) >> (u & 31))
                    as f64),
                Op::BitAnd => int_binop!(op, |x: i32, y: i32, _u: u32| (x & y) as f64),
                Op::BitOr => int_binop!(op, |x: i32, y: i32, _u: u32| (x | y) as f64),
                Op::BitXor => int_binop!(op, |x: i32, y: i32, _u: u32| (x ^ y) as f64),
                Op::Eq | Op::Ne => {
                    let (a, b) = (peek!(1), peek!(0));
                    let r = tri!(self.loose_equals(a, b));
                    replace!(2, Value::Bool(if op == Op::Eq { r } else { !r }));
                }
                Op::StrictEq => {
                    let b = pop!();
                    let a = top!();
                    let r = self.strict_equals(a, b);
                    set_top!(Value::Bool(r));
                }
                Op::StrictNe => {
                    let b = pop!();
                    let a = top!();
                    let r = !self.strict_equals(a, b);
                    set_top!(Value::Bool(r));
                }
                Op::Lt | Op::Gt | Op::Le | Op::Ge => {
                    let (a, b) = (peek!(1), peek!(0));
                    let r = if let (Value::Number(x), Value::Number(y)) = (a, b) {
                        match op {
                            Op::Lt => x < y,
                            Op::Gt => x > y,
                            Op::Le => x <= y,
                            _ => x >= y,
                        }
                    } else {
                        match op {
                            Op::Lt => tri!(self.less_than(a, b, true)) == Some(true),
                            Op::Gt => tri!(self.less_than(b, a, false)) == Some(true),
                            Op::Le => tri!(self.less_than(b, a, false)) == Some(false),
                            _ => tri!(self.less_than(a, b, true)) == Some(false),
                        }
                    };
                    replace!(2, Value::Bool(r));
                }
                Op::JumpIfNot(c, t) => {
                    let (a, b) = (peek!(1), peek!(0));
                    let r = if let (Value::Number(x), Value::Number(y)) = (a, b) {
                        match c {
                            CMP_LT => x < y,
                            CMP_GT => x > y,
                            CMP_LE => x <= y,
                            CMP_GE => x >= y,
                            CMP_STRICT_EQ | CMP_EQ => x == y,
                            _ => x != y,
                        }
                    } else {
                        tri!(self.compare(c, a, b))
                    };
                    let l = self.stack.len() - 2;
                    self.stack.truncate(l);
                    if !r {
                        ip = t as usize;
                    }
                }
                Op::JumpIfCmp(c, t) => {
                    let (a, b) = (peek!(1), peek!(0));
                    let r = if let (Value::Number(x), Value::Number(y)) = (a, b) {
                        match c {
                            CMP_LT => x < y,
                            CMP_GT => x > y,
                            CMP_LE => x <= y,
                            CMP_GE => x >= y,
                            CMP_STRICT_EQ | CMP_EQ => x == y,
                            _ => x != y,
                        }
                    } else {
                        tri!(self.compare(c, a, b))
                    };
                    let l = self.stack.len() - 2;
                    self.stack.truncate(l);
                    if r {
                        if (t as usize) <= pc {
                            self.maybe_gc();
                        }
                        ip = t as usize;
                    }
                }
                Op::IncReg(r) | Op::DecReg(r) => {
                    let slot = base + r as usize;
                    let v = self.stack[slot];
                    self.stack[slot] = match v {
                        Value::Number(n) => Value::Number(if matches!(op, Op::IncReg(_)) {
                            n + 1.0
                        } else {
                            n - 1.0
                        }),
                        _ => tri!(self.numeric_unary(op, v)),
                    };
                }
                Op::InstanceOf => {
                    let (v, t) = (peek!(1), peek!(0));
                    let r = tri!(self.instance_of(v, t));
                    replace!(2, Value::Bool(r));
                }
                Op::Neg => {
                    let v = top!();
                    let r = match v {
                        Value::Number(n) => Value::Number(-n),
                        _ => tri!(self.numeric_unary(op, v)),
                    };
                    set_top!(r);
                }
                Op::Plus => {
                    let v = top!();
                    if !matches!(v, Value::Number(_)) {
                        let n = tri!(self.to_number(v));
                        set_top!(Value::Number(n));
                    }
                }
                Op::ToNumeric => {
                    let v = top!();
                    if !matches!(v, Value::Number(_) | Value::BigInt(_)) {
                        let n = tri!(self.to_numeric(v));
                        set_top!(n);
                    }
                }
                Op::Not => {
                    let v = top!();
                    let b = self.to_boolean(v);
                    set_top!(Value::Bool(!b));
                }
                Op::BitNot => {
                    let v = top!();
                    let r = match v {
                        Value::Number(n) => Value::Number(!numconv::to_int32(n) as f64),
                        _ => tri!(self.numeric_unary(op, v)),
                    };
                    set_top!(r);
                }
                Op::Typeof => {
                    let v = top!();
                    let t = self.typeof_str(v);
                    set_top!(Value::String(t));
                }
                Op::Inc | Op::Dec => {
                    let v = top!();
                    let r = match v {
                        Value::Number(n) => {
                            Value::Number(if op == Op::Inc { n + 1.0 } else { n - 1.0 })
                        }
                        _ => tri!(self.numeric_unary(op, v)),
                    };
                    set_top!(r);
                }
                Op::ToStr => {
                    let v = top!();
                    if !matches!(v, Value::String(_)) {
                        let s = tri!(self.to_string(v));
                        set_top!(Value::String(s));
                    }
                }
                Op::RequireObjectCoercible => {
                    let v = top!();
                    if v.is_nullish() {
                        let d = if matches!(v, Value::Null) {
                            "null"
                        } else {
                            "undefined"
                        };
                        throw!(self.type_error(&format!("Cannot destructure '{d}' as it is {d}.")));
                    }
                }
                Op::Jump(t) => {
                    if (t as usize) <= pc {
                        self.maybe_gc();
                    }
                    ip = t as usize;
                }
                Op::JumpIfTrue(t) => {
                    let v = pop!();
                    if self.to_boolean(v) {
                        // Volta de laço rotacionado: ponto seguro do GC.
                        if (t as usize) <= pc {
                            self.maybe_gc();
                        }
                        ip = t as usize;
                    }
                }
                Op::JumpIfFalse(t) => {
                    let v = pop!();
                    if !self.to_boolean(v) {
                        ip = t as usize;
                    }
                }
                Op::JumpIfTrueKeep(t) => {
                    if self.to_boolean(top!()) {
                        ip = t as usize;
                    } else {
                        self.stack.pop();
                    }
                }
                Op::JumpIfFalseKeep(t) => {
                    if !self.to_boolean(top!()) {
                        ip = t as usize;
                    } else {
                        self.stack.pop();
                    }
                }
                Op::JumpIfNotNullish(t) => {
                    if !pop!().is_nullish() {
                        ip = t as usize;
                    }
                }
                Op::JumpIfNotNullishKeep(t) => {
                    if !top!().is_nullish() {
                        ip = t as usize;
                    } else {
                        self.stack.pop();
                    }
                }
                Op::JumpIfNotUndefined(t) => {
                    if !pop!().is_undefined() {
                        ip = t as usize;
                    }
                }
                Op::Call(argc) | Op::New(argc) => {
                    self.maybe_gc();
                    let argc = argc as usize;
                    let fidx = self.stack.len() - argc - 2;
                    let f = self.stack[fidx];
                    let is_new = matches!(op, Op::New(_));
                    if is_new {
                        if !self.is_constructor(f) {
                            let n = self.callee_name(&code, pc, f);
                            throw!(self.type_error(&format!("{n} is not a constructor")));
                        }
                    } else if !self.is_callable(f) {
                        let n = self.callee_name(&code, pc, f);
                        throw!(self.type_error(&format!("{n} is not a function")));
                    }
                    let nt = if is_new { Some(f) } else { None };
                    match tri!(self.setup_call(fidx, argc, nt)) {
                        Setup::Frame => reload!(),
                        Setup::Done(v) => {
                            self.stack.truncate(fidx);
                            self.stack.push(v);
                        }
                    }
                }
                Op::CallSpread | Op::NewSpread => {
                    self.maybe_gc();
                    let arr = pop!();
                    let args = match arr {
                        Value::Object(o) => self.heap.obj(o).elements().to_vec(),
                        _ => Vec::new(),
                    };
                    let argc = args.len();
                    self.stack.extend(args);
                    let fidx = self.stack.len() - argc - 2;
                    let f = self.stack[fidx];
                    let is_new = op == Op::NewSpread;
                    if is_new {
                        if !self.is_constructor(f) {
                            let n = self.callee_name(&code, pc, f);
                            throw!(self.type_error(&format!("{n} is not a constructor")));
                        }
                    } else if !self.is_callable(f) {
                        let n = self.callee_name(&code, pc, f);
                        throw!(self.type_error(&format!("{n} is not a function")));
                    }
                    let nt = if is_new { Some(f) } else { None };
                    match tri!(self.setup_call(fidx, argc, nt)) {
                        Setup::Frame => reload!(),
                        Setup::Done(v) => {
                            self.stack.truncate(fidx);
                            self.stack.push(v);
                        }
                    }
                }
                Op::SuperCall(_) | Op::SuperCallSpread => {
                    self.maybe_gc();
                    let args: Vec<Value> = if let Op::SuperCall(n) = op {
                        let n = n as usize;
                        let l = self.stack.len();
                        self.stack.drain(l - n..).collect()
                    } else {
                        let arr = pop!();
                        match arr {
                            Value::Object(o) => self.heap.obj(o).elements().to_vec(),
                            _ => Vec::new(),
                        }
                    };
                    let pv = pop!();
                    if !self.is_constructor(pv) {
                        throw!(self.type_error("Super constructor is not a constructor"));
                    }
                    let nt = self.frames[fi].new_target;
                    let fidx = self.stack.len();
                    let argc = args.len();
                    self.stack.push(pv);
                    self.stack.push(Value::Undefined);
                    self.stack.extend(args);
                    match tri!(self.setup_call(fidx, argc, Some(nt))) {
                        Setup::Frame => reload!(),
                        Setup::Done(v) => {
                            self.stack.truncate(fidx);
                            self.stack.push(v);
                        }
                    }
                }
                Op::SuperBind => {
                    let v = top!();
                    if !self.frames[fi].this.is_empty() {
                        throw!(self.reference_error("Super constructor may only be called once"));
                    }
                    self.frames[fi].this = v;
                }
                Op::SuperParent => {
                    let parent = match top!() {
                        Value::Object(c) => self.heap.obj(c).proto(),
                        _ => None,
                    };
                    set_top!(parent.map_or(Value::Null, Value::Object));
                }
                Op::SuperFields => {
                    let f = pop!();
                    if let Value::Object(c) = f {
                        let v = top!();
                        tri!(self.init_fields(c, v));
                    }
                }
                Op::SyncThis(h, s) => {
                    if self.frames[fi].this.is_empty() {
                        let e = self.env_at(fi, h);
                        self.frames[fi].this = self.heap.env(e).get(s as usize);
                    }
                }
                Op::InitFields => {
                    let this = self.frames[fi].this;
                    if let Some(c) = self.frames[fi].callee {
                        tri!(self.init_fields(c, this));
                    }
                }
                Op::Return => {
                    let mut v = pop!();
                    if let Some(co) = self.frames[fi].co {
                        v = self.co_complete(co, v);
                    }
                    let f = &self.frames[fi];
                    if f.construct && !v.is_object() {
                        if f.derived && !v.is_undefined() {
                            throw!(self.type_error(
                                "Derived constructors may only return object or undefined"
                            ));
                        }
                        v = f.this;
                        if v.is_empty() {
                            throw!(self.reference_error("Must call super constructor in derived class before accessing 'this' or returning from derived constructor"));
                        }
                    }
                    while self.handlers.last().is_some_and(|h| h.frame >= fi) {
                        self.handlers.pop();
                    }
                    let b = self.frames[fi].base;
                    if let Some(f) = self.frames.pop() {
                        self.enter_realm(f.saved_realm);
                    }
                    self.stack.truncate(b - 2);
                    if fi == entry {
                        if let Some(f) = self.frames.last() {
                            self.pc = f.pc;
                        }
                        return Ok(v);
                    }
                    self.stack.push(v);
                    self.pc = self.frames[self.frames.len() - 1].pc;
                    reload!();
                }
                Op::Throw => {
                    let v = pop!();
                    throw!(v);
                }
                Op::NewObject => {
                    let o = self.alloc_obj(Object::new(self.realm.object_proto, ObjKind::Ordinary));
                    self.stack.push(Value::Object(o));
                }
                Op::NewArray(n) => {
                    let o = self.alloc_array(Vec::with_capacity(n as usize));
                    self.stack.push(Value::Object(o));
                }
                Op::ArrayPush => {
                    let v = pop!();
                    if let Value::Object(a) = top!() {
                        self.heap.obj_mut(a).elements_mut().push(v);
                    }
                }
                Op::ArrayHole => {
                    if let Value::Object(a) = top!() {
                        self.heap.obj_mut(a).elements_mut().push(Value::Empty);
                    }
                }
                Op::ArraySpread => {
                    let src = top!();
                    let mark = self.temp_roots.len();
                    let items = self.iterate_to_vec(src);
                    let items = match items {
                        Ok(v) => v,
                        Err(e) => {
                            self.temp_roots.truncate(mark);
                            throw!(e);
                        }
                    };
                    self.stack.pop();
                    if let Value::Object(a) = top!() {
                        self.heap.obj_mut(a).elements_mut().extend(items);
                    }
                    self.temp_roots.truncate(mark);
                }
                Op::DefineField(s) => {
                    let key = code.sites[s as usize].key;
                    let (obj, v) = (peek!(1), peek!(0));
                    if let Value::Object(o) = obj {
                        let from = self.heap.obj(o).shape;
                        tri!(self.create_data_prop(o, key, v));
                        // O próximo literal igual pula a busca da transição.
                        let to = self.heap.obj(o).shape;
                        if from != to
                            && from != DICT_SHAPE
                            && to != DICT_SHAPE
                            && !matches!(key, Key::Index(_))
                        {
                            code.sites[s as usize].ic.set(crate::bytecode::Ic {
                                shape: from,
                                slot: 0,
                                holder: IC_ADD,
                                holder_shape: to,
                                epoch: self.heap.epoch,
                            });
                        }
                    }
                    self.stack.pop();
                }
                Op::DefineFieldComputed => {
                    let (obj, k, v) = (peek!(2), peek!(1), peek!(0));
                    let key = tri!(self.to_property_key(k));
                    if let Value::Object(o) = obj {
                        tri!(self.create_data_prop(o, key, v));
                        self.name_anonymous_fn(v, key, "");
                    }
                    self.stack.truncate(self.stack.len() - 2);
                }
                Op::DefineMethod(s, flags) => {
                    let key = code.sites[s as usize].key;
                    let (obj, f) = (peek!(1), peek!(0));
                    self.define_method(obj, key, f, flags);
                    self.stack.pop();
                }
                Op::DefineMethodComputed(flags) => {
                    let (obj, k, f) = (peek!(2), peek!(1), peek!(0));
                    let key = tri!(self.to_property_key(k));
                    let prefix = if flags & METHOD_GETTER != 0 {
                        "get "
                    } else if flags & METHOD_SETTER != 0 {
                        "set "
                    } else {
                        ""
                    };
                    self.name_anonymous_fn(f, key, prefix);
                    self.define_method(obj, key, f, flags);
                    self.stack.truncate(self.stack.len() - 2);
                }
                Op::CopyProps => {
                    let (obj, src) = (peek!(1), peek!(0));
                    if let Value::Object(o) = obj {
                        tri!(self.copy_data_props(o, src, &[]));
                    }
                    self.stack.pop();
                }
                Op::SetProtoLit => {
                    let p = pop!();
                    if let Value::Object(o) = top!() {
                        match p {
                            Value::Object(po) => self.heap.set_proto(o, Some(po)),
                            Value::Null => self.heap.set_proto(o, None),
                            _ => {}
                        }
                    }
                }
                Op::ObjectRest => {
                    let (src, keys) = (peek!(1), peek!(0));
                    let excl: Vec<Value> = match keys {
                        Value::Object(k) => self.heap.obj(k).elements().to_vec(),
                        _ => Vec::new(),
                    };
                    let ex: Result<Vec<_>, _> =
                        excl.into_iter().map(|k| self.to_property_key(k)).collect();
                    let ex = tri!(ex);
                    let o = self.alloc_obj(Object::new(self.realm.object_proto, ObjKind::Ordinary));
                    self.stack.push(Value::Object(o));
                    tri!(self.copy_data_props(o, src, &ex));
                    let r = pop!();
                    replace!(2, r);
                }
                Op::TemplateObject(i) => {
                    let v = self.template_object(&code, i);
                    self.stack.push(v);
                }
                Op::RegExp(i) => {
                    let v = tri!(self.regexp_literal(&code, i));
                    self.stack.push(v);
                }
                Op::BigInt(i) => {
                    let v = tri!(self.bigint_literal(code.strs[i as usize]));
                    self.stack.push(v);
                }
                Op::ImportMeta => {
                    let v = self.import_meta(&code);
                    self.stack.push(v);
                }
                Op::DynamicImport => {
                    let spec = top!();
                    let v = self.dynamic_import(&code, spec);
                    set_top!(v);
                }
                Op::Closure(i) => {
                    let info = code.funcs[i as usize].clone();
                    let f = &self.frames[fi];
                    let (env, this, nt) = (f.env, f.this, f.new_target);
                    let home = if info.flags.is_arrow {
                        f.callee.and_then(|c| match &self.heap.obj(c).kind {
                            ObjKind::Function(cl) => cl.home,
                            _ => None,
                        })
                    } else {
                        None
                    };
                    let o = self.make_closure(info, env, this, nt, home);
                    self.stack.push(Value::Object(o));
                }
                Op::CreateClass(i) => {
                    let sup = top!();
                    let info = code.funcs[i as usize].clone();
                    let env = self.frames[fi].env;
                    let (f, p) = tri!(self.create_class(sup, info, env));
                    set_top!(Value::Object(f));
                    self.stack.push(Value::Object(p));
                }
                Op::DefineClassField(kind) => {
                    let (f, k, v) = (peek!(2), peek!(1), peek!(0));
                    if let Value::Object(fo) = f {
                        if let ObjKind::Function(c) = &mut self.heap.obj_mut(fo).kind {
                            c.fields.push((k, v, kind));
                        }
                    }
                    self.stack.truncate(self.stack.len() - 2);
                }
                Op::SetHome => {
                    let h = pop!();
                    if let (Value::Object(f), Value::Object(ho)) = (top!(), h) {
                        if let ObjKind::Function(c) = &mut self.heap.obj_mut(f).kind {
                            c.home = Some(ho);
                        }
                    }
                }
                Op::Callee => {
                    let c = self.frames[fi].callee;
                    self.stack.push(c.map_or(Value::Undefined, Value::Object));
                }
                Op::This => {
                    let t = self.frames[fi].this;
                    if t.is_empty() {
                        throw!(self.reference_error("Must call super constructor in derived class before accessing 'this' or returning from derived constructor"));
                    }
                    self.stack.push(t);
                }
                Op::NewTarget => {
                    let t = self.frames[fi].new_target;
                    self.stack.push(t);
                }
                Op::GetIterator => {
                    let v = top!();
                    let (it, next) = tri!(self.get_iterator(v));
                    set_top!(it);
                    self.stack.push(next);
                }
                Op::IterNext(r) => {
                    let r = base + r as usize;
                    let (it, next) = (self.stack[r], self.stack[r + 1]);
                    match self.iter_step(it, next) {
                        Ok(Some(v)) => {
                            self.stack.push(v);
                            self.stack.push(Value::Bool(false));
                        }
                        Ok(None) => {
                            self.stack[r + 2] = Value::Bool(true);
                            self.stack.push(Value::Undefined);
                            self.stack.push(Value::Bool(true));
                        }
                        Err(e) => {
                            self.stack[r + 2] = Value::Bool(true);
                            throw!(e);
                        }
                    }
                }
                Op::IterStep(r) => {
                    let r = base + r as usize;
                    if matches!(self.stack[r + 2], Value::Bool(true)) {
                        self.stack.push(Value::Undefined);
                    } else {
                        let (it, next) = (self.stack[r], self.stack[r + 1]);
                        match self.iter_step(it, next) {
                            Ok(Some(v)) => self.stack.push(v),
                            Ok(None) => {
                                self.stack[r + 2] = Value::Bool(true);
                                self.stack.push(Value::Undefined);
                            }
                            Err(e) => {
                                self.stack[r + 2] = Value::Bool(true);
                                throw!(e);
                            }
                        }
                    }
                }
                Op::IterRest(r) => {
                    let r = base + r as usize;
                    let a = self.alloc_array(Vec::new());
                    self.stack.push(Value::Object(a));
                    if !matches!(self.stack[r + 2], Value::Bool(true)) {
                        let (it, next) = (self.stack[r], self.stack[r + 1]);
                        // `throw!` faz `continue`: não pode ficar dentro do laço.
                        let err = loop {
                            match self.iter_step(it, next) {
                                Ok(Some(v)) => self.heap.obj_mut(a).elements_mut().push(v),
                                Ok(None) => break None,
                                Err(e) => break Some(e),
                            }
                        };
                        self.stack[r + 2] = Value::Bool(true);
                        if let Some(e) = err {
                            throw!(e);
                        }
                    }
                }
                Op::IterClose(r) | Op::IterCloseQuiet(r) => {
                    let r = base + r as usize;
                    if !matches!(self.stack[r + 2], Value::Bool(true)) {
                        self.stack[r + 2] = Value::Bool(true);
                        let it = self.stack[r];
                        let res = self.iter_close(it);
                        if let (Err(e), Op::IterClose(_)) = (res, op) {
                            throw!(e);
                        }
                    }
                }
                Op::ForInStart => {
                    let v = top!();
                    let it = tri!(self.for_in_start(v));
                    set_top!(it);
                }
                Op::ForInNext(r) => {
                    let it = self.stack[base + r as usize];
                    let k = tri!(self.for_in_next(it));
                    match k {
                        Some(k) => {
                            self.stack.push(k);
                            self.stack.push(Value::Bool(false));
                        }
                        None => {
                            self.stack.push(Value::Undefined);
                            self.stack.push(Value::Bool(true));
                        }
                    }
                }
                Op::TryStart(t) => {
                    let env = self.frames[fi].env;
                    self.handlers.push(Handler {
                        frame: fi,
                        pc: t as usize,
                        sp: self.stack.len(),
                        env,
                    });
                }
                Op::TryEnd => {
                    self.handlers.pop();
                }
                Op::ThrowError(kind, m) => {
                    let msg = self.heap.str(code.strs[m as usize]).to_rust();
                    let e = match kind {
                        ERR_SYNTAX => self.syntax_error(&msg),
                        ERR_REFERENCE => self.reference_error(&msg),
                        _ => self.type_error(&msg),
                    };
                    throw!(e);
                }
                Op::InitialYield(2) => {
                    // Topo de módulo: corrotina async, retomada na avaliação.
                    let g = self.new_coroutine(CoKind::Async, None);
                    let p = self.new_promise();
                    if let Some(c) = self.co_mut(g) {
                        c.promise = Value::Object(p);
                        c.state = CoState::SuspendedStart;
                    }
                    self.stack.push(Value::Object(g));
                    let saved = self.save_frame_keep_top(fi, ip);
                    if let Some(c) = self.co_mut(g) {
                        c.frame = Some(saved);
                    }
                    deliver!(Value::Object(g));
                }
                Op::GetImport(k) => {
                    let v = tri!(self.read_import(&code, k));
                    self.stack.push(v);
                }
                Op::InitialYield(is_async) => {
                    let callee = self.frames[fi].callee;
                    let (kind, default) = if is_async != 0 {
                        (CoKind::AsyncGenerator, self.realm.async_generator_proto)
                    } else {
                        (CoKind::Generator, self.realm.generator_proto)
                    };
                    let proto = match callee {
                        Some(c) => {
                            let pk = self.atoms.prototype;
                            match tri!(self.get_prop(Value::Object(c), pk)) {
                                Value::Object(p) => Some(p),
                                _ => default,
                            }
                        }
                        None => default,
                    };
                    let g = self.new_coroutine(kind, proto);
                    self.stack.push(Value::Object(g));
                    let saved = self.save_frame_keep_top(fi, ip);
                    if let Some(c) = self.co_mut(g) {
                        c.frame = Some(saved);
                    }
                    deliver!(Value::Object(g));
                }
                Op::Yield(_) => {
                    let v = pop!();
                    let co = self.frames[fi].co;
                    let saved = self.save_frame(fi, ip);
                    if let Some(c) = co.and_then(|c| self.co_mut(c)) {
                        c.state = CoState::SuspendedYield;
                        c.raw_result = false;
                        c.frame = Some(saved);
                    }
                    deliver!(v);
                }
                Op::Await => {
                    let v = top!();
                    let Some(co) = self.frames[fi].co else {
                        throw!(self.syntax_error("await is only valid in async functions"));
                    };
                    tri!(self.await_value(v, co));
                    self.stack.pop();
                    let saved = self.save_frame(fi, ip);
                    let res = match self.co_mut(co) {
                        Some(c) => {
                            c.frame = Some(saved);
                            if c.kind == CoKind::Async {
                                c.promise
                            } else {
                                Value::Undefined
                            }
                        }
                        None => Value::Undefined,
                    };
                    deliver!(res);
                }
                Op::YieldDelegate(r) => {
                    let rb = base + r as usize;
                    let mode = match self.stack[rb + 2] {
                        Value::Number(n) => n as u8,
                        _ => RESUME_NEXT,
                    };
                    let received = top!();
                    let step = tri!(self.delegate_call(rb, received, mode, false));
                    let res = match step {
                        DelegateStep::Result(res) => res,
                        DelegateStep::Return(v) => {
                            set_top!(v);
                            ip = pc + 2;
                            continue;
                        }
                    };
                    // `res` fica na pilha (enraizado) enquanto lê `done`.
                    set_top!(res);
                    let (done, value) = tri!(self.iter_result_parts(res));
                    if done {
                        set_top!(value);
                        ip = if mode == RESUME_RETURN {
                            pc + 2
                        } else {
                            pc + 1
                        };
                        continue;
                    }
                    self.stack.pop();
                    let co = self.frames[fi].co;
                    let saved = self.save_frame(fi, ip);
                    if let Some(c) = co.and_then(|c| self.co_mut(c)) {
                        c.state = CoState::SuspendedYield;
                        c.raw_result = true;
                        c.frame = Some(saved);
                    }
                    deliver!(res);
                }
                Op::AsyncDelegateCall(r) => {
                    let rb = base + r as usize;
                    let mode = match self.stack[rb + 2] {
                        Value::Number(n) => n as u8,
                        _ => RESUME_NEXT,
                    };
                    let received = top!();
                    match tri!(self.delegate_call(rb, received, mode, true)) {
                        DelegateStep::Result(res) => set_top!(res),
                        DelegateStep::Return(v) => {
                            // Sem `return` no iterador: o valor recebido é
                            // o de retorno (ainda passa pelo `Await`).
                            self.stack[rb + 2] = Value::Number(MODE_RETURN_DIRECT as f64);
                            set_top!(v);
                        }
                    }
                }
                Op::AsyncDelegateStep(r) => {
                    let rb = base + r as usize;
                    let mode = match self.stack[rb + 2] {
                        Value::Number(n) => n as u8,
                        _ => RESUME_NEXT,
                    };
                    let res = top!();
                    if mode == MODE_RETURN_DIRECT {
                        ip = pc + 2;
                        continue;
                    }
                    let (done, value) = tri!(self.iter_result_parts(res));
                    if done {
                        set_top!(value);
                        ip = if mode == RESUME_RETURN {
                            pc + 2
                        } else {
                            pc + 1
                        };
                        continue;
                    }
                    self.stack.pop();
                    let co = self.frames[fi].co;
                    let saved = self.save_frame(fi, ip);
                    if let Some(c) = co.and_then(|c| self.co_mut(c)) {
                        c.state = CoState::SuspendedYield;
                        c.raw_result = false;
                        c.frame = Some(saved);
                    }
                    deliver!(value);
                }
                Op::GetAsyncIterator => {
                    let v = top!();
                    let (it, next) = tri!(self.get_async_iterator(v));
                    set_top!(it);
                    self.stack.push(next);
                }
                Op::CallIterNext(r) => {
                    let rb = base + r as usize;
                    let (it, next) = (self.stack[rb], self.stack[rb + 1]);
                    match self.call_function(next, it, &[]) {
                        Ok(v) => self.stack.push(v),
                        Err(e) => {
                            self.stack[rb + 2] = Value::Bool(true);
                            throw!(e);
                        }
                    }
                }
                Op::IterResultUnpack(r) => {
                    let rb = base + r as usize;
                    let res = top!();
                    match self.iter_result_parts(res) {
                        Ok((done, value)) => {
                            if done {
                                self.stack[rb + 2] = Value::Bool(true);
                            }
                            set_top!(value);
                            self.stack.push(Value::Bool(done));
                        }
                        Err(e) => {
                            self.stack[rb + 2] = Value::Bool(true);
                            throw!(e);
                        }
                    }
                }
                Op::AsyncCloseCall(r) => {
                    let rb = base + r as usize;
                    if matches!(self.stack[rb + 2], Value::Bool(true)) {
                        self.stack.push(Value::Undefined);
                    } else {
                        self.stack[rb + 2] = Value::Bool(true);
                        let it = self.stack[rb];
                        let rk = self.atoms.return_;
                        let m = tri!(self.get_prop(it, rk));
                        if m.is_nullish() {
                            self.stack.push(Value::Undefined);
                        } else {
                            let v = tri!(self.call_function(m, it, &[]));
                            self.stack.push(v);
                        }
                    }
                }
                Op::EnterWith => {
                    let v = top!();
                    if v.is_nullish() {
                        throw!(self.type_error("Cannot convert undefined or null to object"));
                    }
                    let o = tri!(self.to_object(v));
                    set_top!(Value::Object(o));
                    let parent = self.frames[fi].env;
                    let e = self.heap.alloc_env(parent, 1);
                    self.heap.env_mut(e).set(0, Value::Object(o));
                    self.frames[fi].env = Some(e);
                    self.stack.pop();
                }
                Op::WithHas(i) => {
                    let w = code.withs[i as usize];
                    let e = self.env_at(fi, w.hops);
                    if let Value::Object(o) = self.heap.env(e).get(0) {
                        let key = code.sites[w.site as usize].key;
                        if tri!(self.with_has(o, key)) {
                            self.stack.push(Value::Object(o));
                            ip = w.target as usize;
                        }
                    }
                }
                Op::Debug(i) => self.debug_stop(&code, i),
                Op::DirectEval(i) => {
                    let argc = code.evals[i as usize].argc as usize;
                    let fidx = self.stack.len() - argc - 2;
                    let f = self.stack[fidx];
                    if f.is_object() && f.as_object() == self.realm.eval_fn {
                        let arg = if argc > 0 {
                            self.stack[fidx + 2]
                        } else {
                            Value::Undefined
                        };
                        let r = match arg {
                            Value::String(s) => self.direct_eval(&code, i, fi, s),
                            v => Ok(v),
                        };
                        let v = tri!(r);
                        self.stack.truncate(fidx);
                        self.stack.push(v);
                        // Pula o `Call` que segue.
                        ip += 1;
                        self.pc = ip;
                    }
                }
            }
        }
    }

    /// `HasBinding` de um ambiente de `with`: a propriedade existe e não está
    /// em `@@unscopables`.
    fn with_has(&mut self, o: ObjRef, key: Key) -> JsResult<bool> {
        if !self.has_property_r(o, key)? {
            return Ok(false);
        }
        let uk = Key::Sym(self.syms.unscopables);
        if let Value::Object(u) = self.get_prop(Value::Object(o), uk)? {
            let blocked = self.get_prop(Value::Object(u), key)?;
            return Ok(!self.to_boolean(blocked));
        }
        Ok(true)
    }

    /// `eval` direto: compila `src` com a cadeia estática do sítio e roda num
    /// frame com o ambiente, o `this` e a função do chamador.
    fn direct_eval(
        &mut self,
        code: &Rc<crate::bytecode::Code>,
        i: u32,
        fi: usize,
        src: crate::value::StrRef,
    ) -> JsResult<Value> {
        let site = &code.evals[i as usize];
        let text = self.heap.str(src).to_rust();
        self.may_eval(&text)?;
        let c = self.compile_eval_src(
            &text,
            code.strict,
            site.scope.clone(),
            site.var_global,
            site.derived_this,
        )?;
        let f = &self.frames[fi];
        let (env, this, callee, nt) = (f.env, f.this, f.callee, f.new_target);
        self.run_eval_code(c, env, this, callee, nt)
    }

    /// Comparação genérica (`CMP_*`), com coerção.
    fn compare(&mut self, c: u8, a: Value, b: Value) -> JsResult<bool> {
        Ok(match c {
            CMP_LT => self.less_than(a, b, true)? == Some(true),
            CMP_GT => self.less_than(b, a, false)? == Some(true),
            CMP_LE => self.less_than(b, a, false)? == Some(false),
            CMP_GE => self.less_than(a, b, true)? == Some(false),
            CMP_STRICT_EQ => self.strict_equals(a, b),
            CMP_STRICT_NE => !self.strict_equals(a, b),
            CMP_EQ => self.loose_equals(a, b)?,
            _ => !self.loose_equals(a, b)?,
        })
    }

    #[inline]
    pub(super) fn env_at(&self, fi: usize, hops: u16) -> crate::value::EnvRef {
        let mut e = self.frames[fi].env.expect("ambiente ausente");
        for _ in 0..hops {
            e = self
                .heap
                .env(e)
                .parent()
                .expect("cadeia de ambientes curta");
        }
        e
    }

    fn callee_name(&mut self, code: &crate::bytecode::Code, pc: usize, f: Value) -> String {
        match code.call_name_at(pc) {
            Some(s) => self.heap.str(s).to_rust(),
            None => crate::builtins::console::inspect(self, f),
        }
    }

    // ------------------------------------------------------------ globais

    /// Leitura de propriedade resolvida só com o cache do sítio: objetos,
    /// métodos de strings e os `length` de arrays e strings.
    #[inline]
    pub(super) fn quick_get(&self, recv: Value, site: &crate::bytecode::PropSite) -> Option<Value> {
        match recv {
            Value::Object(o) => {
                if let Some(v) = self.ic_get(o, site.key, site.ic.get()) {
                    return Some(v);
                }
                if site.key == self.atoms.length {
                    let ob = self.heap.obj(o);
                    if matches!(ob.kind, ObjKind::Array) {
                        return Some(Value::Number(ob.elements().len() as f64));
                    }
                }
                self.memo_get(o, site)
            }
            Value::String(s) => {
                if site.key == self.atoms.length {
                    return Some(Value::Number(self.heap.str_len(s) as f64));
                }
                self.ic_get(self.realm.string_proto?, site.key, site.ic.get())
            }
            _ => None,
        }
    }

    fn global_get(
        &mut self,
        code: &crate::bytecode::Code,
        s: u32,
        for_typeof: bool,
    ) -> JsResult<Value> {
        let site = &code.sites[s as usize];
        let key = site.key;
        if !self.global_lex.is_empty() {
            if let Some(&(v, _)) = self.global_lex.get(&key) {
                if v.is_empty() {
                    let n = self.key_display(key);
                    return Err(
                        self.reference_error(&format!("Cannot access '{n}' before initialization"))
                    );
                }
                return Ok(v);
            }
        }
        let g = self.global_obj();
        if let Some(v) = self.ic_get(g, key, site.ic.get()) {
            return Ok(v);
        }
        if let Some(v) = self.constant_accessor(g, key) {
            return Ok(v);
        }
        if !self.has_property(g, key) {
            if for_typeof {
                return Ok(Value::Undefined);
            }
            let n = self.key_display(key);
            return Err(self.reference_error(&format!("{n} is not defined")));
        }
        self.get_prop_ic(Value::Object(g), key, &site.ic)
    }

    /// Valor de um acessor próprio feito por `embed::constant_function`
    /// (`document`, `navigator`...), sem a chamada.
    fn constant_accessor(&self, o: ObjRef, key: Key) -> Option<Value> {
        let (loc, attrs) = self.heap.find_own(o, key)?;
        if attrs & crate::heap::ACCESSOR == 0 {
            return None;
        }
        let Value::Object(acc) = self.heap.read_loc(o, loc) else {
            return None;
        };
        let ObjKind::Accessor(pair) = &self.heap.obj(acc).kind else {
            return None;
        };
        let Value::Object(get) = pair.get else {
            return None;
        };
        match &self.heap.obj(get).kind {
            ObjKind::Native(n) if n.f as usize == crate::embed::constant as *const () as usize => {
                Some(n.data)
            }
            _ => None,
        }
    }

    fn global_set(&mut self, code: &crate::bytecode::Code, s: u32, v: Value) -> JsResult<()> {
        let site = &code.sites[s as usize];
        let key = site.key;
        if let Some(e) = self.global_lex.get_mut(&key) {
            if e.0.is_empty() {
                let n = self.key_display(key);
                return Err(
                    self.reference_error(&format!("Cannot access '{n}' before initialization"))
                );
            }
            if e.1 {
                return Err(self.type_error("Assignment to constant variable."));
            }
            e.0 = v;
            return Ok(());
        }
        let g = self.global_obj();
        if self.ic_set(g, site.ic.get(), v) {
            return Ok(());
        }
        if self.ic_dict_set(g, key, site.ic.get(), v).is_some() {
            return Ok(());
        }
        if code.strict && !self.has_property(g, key) {
            let n = self.key_display(key);
            return Err(self.reference_error(&format!("{n} is not defined")));
        }
        let ok = self.set_on(g, key, v, Value::Object(g))?;
        if !ok && code.strict {
            let n = self.key_display(key);
            return Err(self.type_error(&format!(
                "Cannot assign to read only property '{n}' of object"
            )));
        }
        Ok(())
    }

    /// Escrita direta numa entrada de dicionário já conhecida pelo cache.
    fn ic_dict_set(
        &mut self,
        o: ObjRef,
        key: Key,
        ic: crate::bytecode::Ic,
        v: Value,
    ) -> Option<()> {
        if ic.epoch != self.heap.epoch || ic.shape != DICT_SHAPE || ic.holder != u32::MAX {
            return None;
        }
        let d = self.heap.obj_mut(o).dict_mut()?;
        let e = d.entries.get_mut(ic.slot as usize)?;
        if e.live() && e.key() == key && e.attrs() & ACCESSOR == 0 && e.attrs() & WRITABLE != 0 {
            e.set_value(v);
            return Some(());
        }
        None
    }

    fn declare_globals(&mut self, code: &crate::bytecode::Code, i: u32) -> JsResult<()> {
        let g = self.global_obj();
        let decls = &code.globals[i as usize];
        for &(k, is_const) in &decls.lexicals {
            if self.global_lex.contains_key(&k) {
                let n = self.key_display(k);
                return Err(
                    self.syntax_error(&format!("Identifier '{n}' has already been declared"))
                );
            }
            self.global_lex.insert(k, (Value::Empty, is_const));
        }
        for &k in decls.vars.iter().chain(decls.funcs.iter()) {
            if self.global_lex.contains_key(&k) {
                let n = self.key_display(k);
                return Err(
                    self.syntax_error(&format!("Identifier '{n}' has already been declared"))
                );
            }
            if !self.has_own(g, k) {
                let attrs = if decls.from_eval {
                    WRITABLE | ENUMERABLE | CONFIGURABLE
                } else {
                    WRITABLE | ENUMERABLE
                };
                self.heap.add_prop(g, k, Value::Undefined, attrs);
            }
        }
        Ok(())
    }

    // ------------------------------------------------------ elementos

    pub(crate) fn get_elem(&mut self, obj: Value, key: Value) -> JsResult<Value> {
        if let (Value::Object(o), Value::Number(n)) = (obj, key) {
            let ob = self.heap.obj(o);
            let i = n as usize;
            if i as f64 == n {
                if let Some(v) = ob.elements().get(i) {
                    if !v.is_empty() {
                        return Ok(v);
                    }
                }
            }
        }
        if let (Value::String(s), Value::Number(n)) = (obj, key) {
            let js = self.heap.str(s);
            let i = n as usize;
            if i as f64 == n && i < js.len() {
                let c = js.at(i);
                return Ok(self.char_string(c));
            }
        }
        if obj.is_nullish() {
            let k = crate::builtins::console::inspect(self, key);
            let what = if matches!(obj, Value::Null) {
                "null"
            } else {
                "undefined"
            };
            return Err(
                self.type_error(&format!("Cannot read properties of {what} (reading '{k}')"))
            );
        }
        let k = self.to_property_key(key)?;
        let v = self.get_prop(obj, k)?;
        if matches!(v, Value::Undefined) {
            if let Some(filter) = miss_trace_filter() {
                self.trace_miss(obj, key, filter);
            }
        }
        Ok(v)
    }

    /// Depuração (`RUSH_JS_MISS=<trecho do nome do script>`): acesso
    /// dinâmico `o[k]` que deu `undefined` — acha APIs que faltam.
    fn trace_miss(&mut self, obj: Value, key: Value, filter: &str) {
        use std::collections::HashMap;
        use std::sync::Mutex;
        static SEEN: Mutex<Option<HashMap<String, u32>>> = Mutex::new(None);
        let Some(f) = self.frames.last() else { return };
        if filter != "*" && !f.code.script.name.contains(filter) {
            return;
        }
        let Value::String(_) = key else { return };
        let k = crate::builtins::console::inspect(self, key);
        let what = match obj {
            Value::Object(o) if o == self.global_obj() => "window".to_string(),
            Value::Object(o) => {
                let ctor = self.atoms.constructor;
                match super::props::get_data_quiet(self, o, ctor) {
                    Some(Value::Object(c)) => {
                        let nm = self.atoms.name;
                        match super::props::get_data_quiet(self, c, nm) {
                            Some(Value::String(s)) => format!("<{}>", self.heap.str(s).to_rust()),
                            _ => "<?>".to_string(),
                        }
                    }
                    _ => "<obj>".to_string(),
                }
            }
            other => format!("<{}>", crate::builtins::console::inspect(self, other)),
        };
        let line = format!("{what}[{k}]");
        let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let n = g
            .get_or_insert_with(HashMap::new)
            .entry(line.clone())
            .or_insert(0);
        *n += 1;
        if *n == 1 {
            eprintln!("[rush-js miss] {line}");
        }
    }

    pub(crate) fn set_elem(
        &mut self,
        obj: Value,
        key: Value,
        v: Value,
        strict: bool,
    ) -> JsResult<()> {
        if let (Value::Object(o), Value::Number(n)) = (obj, key) {
            let ob = self.heap.obj_mut(o);
            let i = n as usize;
            if i as f64 == n && !ob.elems_frozen() {
                if ob.elements().has(i) {
                    ob.elements_mut().set(i, v);
                    return Ok(());
                }
                if i == ob.elements().len() && ob.is_array() && ob.extensible() {
                    ob.elements_mut().push(v);
                    return Ok(());
                }
            }
        }
        if obj.is_nullish() {
            let k = crate::builtins::console::inspect(self, key);
            let what = if matches!(obj, Value::Null) {
                "null"
            } else {
                "undefined"
            };
            return Err(
                self.type_error(&format!("Cannot set properties of {what} (setting '{k}')"))
            );
        }
        let k = self.to_property_key(key)?;
        self.set_prop(obj, k, v, strict)
    }

    fn delete_value(&mut self, obj: Value, key: Key, strict: bool) -> JsResult<bool> {
        match obj {
            Value::Object(o) => {
                let r = self.delete_prop_r(o, key)?;
                if !r && strict {
                    let k = self.key_display(key);
                    return Err(self.type_error(&format!("Cannot delete property '{k}' of object")));
                }
                Ok(r)
            }
            Value::Undefined | Value::Null => {
                Err(self.type_error("Cannot convert undefined or null to object"))
            }
            Value::String(s) => {
                let len = self.heap.str_len(s);
                Ok(match key {
                    Key::Index(i) => i as usize >= len,
                    k => k != self.atoms.length,
                })
            }
            _ => Ok(true),
        }
    }

    // ------------------------------------------------------------ super

    fn super_base(&mut self, home: Value) -> JsResult<Value> {
        match home {
            Value::Object(h) => Ok(self.heap.obj(h).proto().map_or(Value::Null, Value::Object)),
            _ => Err(self.syntax_error("'super' keyword unexpected here")),
        }
    }

    fn super_get(&mut self, home: Value, this: Value, key: Key) -> JsResult<Value> {
        let b = self.super_base(home)?;
        match b {
            Value::Object(p) => self.get_from(p, key, this),
            _ => self.get_prop(b, key),
        }
    }

    fn super_set(&mut self, home: Value, this: Value, key: Key, v: Value) -> JsResult<()> {
        let b = self.super_base(home)?;
        match b {
            Value::Object(p) => {
                let ok = self.set_on(p, key, v, this)?;
                if !ok {
                    let k = self.key_display(key);
                    return Err(self.type_error(&format!(
                        "Cannot assign to read only property '{k}' of object"
                    )));
                }
                Ok(())
            }
            _ => self.set_prop(b, key, v, true),
        }
    }

    // ---------------------------------------------------------- privados

    fn private_get(&mut self, obj: Value, sym: Value) -> JsResult<Value> {
        if let (Value::Object(o), Value::Symbol(s)) = (obj, sym) {
            if let Some(p) = self.get_own(o, Key::Sym(s)) {
                return match p {
                    super::props::OwnProp::Data(v, _) => Ok(v),
                    super::props::OwnProp::Accessor(g, _, _) => {
                        if g.is_undefined() {
                            Err(self.type_error("'#x' was defined without a getter"))
                        } else {
                            self.call_function(g, obj, &[])
                        }
                    }
                };
            }
        }
        let n = match sym {
            Value::Symbol(s) => self.key_display(Key::Sym(s)),
            _ => String::new(),
        };
        let n = n
            .trim_start_matches("Symbol(")
            .trim_end_matches(')')
            .to_string();
        Err(self.type_error(&format!(
            "Cannot read private member {n} from an object whose class did not declare it"
        )))
    }

    fn private_set(&mut self, obj: Value, sym: Value, v: Value) -> JsResult<()> {
        if let (Value::Object(o), Value::Symbol(s)) = (obj, sym) {
            let k = Key::Sym(s);
            if let Some(p) = self.get_own(o, k) {
                return match p {
                    super::props::OwnProp::Data(_, a) => {
                        if a & WRITABLE == 0 {
                            return Err(self.type_error("Private method is not writable"));
                        }
                        self.define_data(o, k, v, a);
                        Ok(())
                    }
                    super::props::OwnProp::Accessor(_, st, _) => {
                        if st.is_undefined() {
                            return Err(self.type_error("'#x' was defined without a setter"));
                        }
                        self.call_function(st, obj, &[v])?;
                        Ok(())
                    }
                };
            }
        }
        Err(self
            .type_error("Cannot write private member to an object whose class did not declare it"))
    }

    // ------------------------------------------------------ literais

    fn define_method(&mut self, obj: Value, key: Key, f: Value, flags: u8) {
        let Value::Object(o) = obj else { return };
        if let Value::Object(fo) = f {
            if let ObjKind::Function(c) = &mut self.heap.obj_mut(fo).kind {
                c.home = Some(o);
            }
        }
        let e = if flags & METHOD_ENUMERABLE != 0 {
            ENUMERABLE
        } else {
            0
        };
        if flags & METHOD_GETTER != 0 {
            self.define_accessor(o, key, Some(f), None, e | CONFIGURABLE);
        } else if flags & METHOD_SETTER != 0 {
            self.define_accessor(o, key, None, Some(f), e | CONFIGURABLE);
        } else {
            if let Some((_, a)) = self.heap.find_own(o, key) {
                if a & ACCESSOR != 0 {
                    self.heap.remove_prop(o, key);
                }
            }
            self.define_data(o, key, f, e | WRITABLE | CONFIGURABLE);
        }
    }

    /// Nome de função anônima a partir da chave computada.
    fn name_anonymous_fn(&mut self, f: Value, key: Key, prefix: &str) {
        let Value::Object(fo) = f else { return };
        let ObjKind::Function(c) = &self.heap.obj(fo).kind else {
            return;
        };
        if !c.info.name.is_empty() {
            return;
        }
        let nk = self.atoms.name;
        if let Some((loc, _)) = self.heap.find_own(fo, nk) {
            let mut n = self.key_display(key);
            if let Key::Sym(s) = key {
                let d = self
                    .heap
                    .symbol(s)
                    .desc
                    .map(|d| self.heap.str(d).to_rust())
                    .unwrap_or_default();
                n = if d.is_empty() {
                    String::new()
                } else {
                    format!("[{d}]")
                };
            }
            let v = self.str_value(&format!("{prefix}{n}"));
            self.heap.write_loc(fo, loc, v);
        }
    }

    /// CopyDataProperties (espalhamento e resto de objeto).
    pub(crate) fn copy_data_props(
        &mut self,
        target: ObjRef,
        src: Value,
        exclude: &[Key],
    ) -> JsResult<()> {
        let excluded = exclude.to_vec();
        self.guarded(&[&target, &src, &excluded], |rt| {
            rt.copy_data_props_in(target, src, exclude)
        })
    }

    fn copy_data_props_in(&mut self, target: ObjRef, src: Value, exclude: &[Key]) -> JsResult<()> {
        if src.is_nullish() {
            return Ok(());
        }
        if let Value::String(s) = src {
            let units = self.heap.str(s).to_units();
            for (i, c) in units.into_iter().enumerate() {
                let k = Key::Index(i as u32);
                if !exclude.contains(&k) {
                    let v = self.char_string(c);
                    self.create_data_prop(target, k, v)?;
                }
            }
            return Ok(());
        }
        let Value::Object(so) = src else {
            return Ok(());
        };
        for k in self.own_keys_only_r(so)? {
            if exclude.contains(&k) || self.is_private_key(k) {
                continue;
            }
            if let Some(v) = self.read_enumerable(so, k)? {
                self.create_data_prop(target, k, v)?;
            }
        }
        Ok(())
    }

    fn template_object(&mut self, code: &std::rc::Rc<crate::bytecode::Code>, i: u32) -> Value {
        let ck = (std::rc::Rc::as_ptr(code) as usize, i);
        if let Some((_, o)) = self.template_cache.get(&ck) {
            return Value::Object(*o);
        }
        let v = self.template_object_new(code, i);
        if let Value::Object(o) = v {
            self.template_cache.insert(ck, (code.clone(), o));
        }
        v
    }

    fn template_object_new(&mut self, code: &crate::bytecode::Code, i: u32) -> Value {
        let (cooked, raw) = &code.templates[i as usize];
        let cv: Vec<Value> = cooked
            .iter()
            .map(|c| c.map_or(Value::Undefined, Value::String))
            .collect();
        let rv: Vec<Value> = raw.iter().map(|r| Value::String(*r)).collect();
        let a = self.alloc_array(cv);
        self.stack.push(Value::Object(a));
        let r = self.alloc_array(rv);
        {
            let ro = self.heap.obj_mut(r);
            ro.set_elems_frozen(true);
            ro.set_elems_sealed(true);
            ro.set_extensible(false);
        }
        let rk = self.atoms.raw;
        self.heap.add_prop(a, rk, Value::Object(r), 0);
        let ao = self.heap.obj_mut(a);
        ao.set_elems_frozen(true);
        ao.set_elems_sealed(true);
        ao.set_extensible(false);
        self.stack.pop();
        Value::Object(a)
    }

    // ------------------------------------------------------------ for-in

    fn for_in_start(&mut self, v: Value) -> JsResult<Value> {
        self.guarded(&[&v], |rt| rt.for_in_start_in(v))
    }

    /// Nenhum objeto da cadeia a partir de `p` tem propriedade enumerável: o
    /// `for...in` não precisa andar por ela (o caso de `Object.prototype`).
    fn silent_chain(&mut self, p: ObjRef) -> bool {
        let mut cur = Some(p);
        while let Some(c) = cur {
            let ob = self.heap.obj(c);
            if !matches!(ob.kind, ObjKind::Ordinary | ObjKind::Function(_))
                || !ob.elements().is_empty()
                || !self.heap.hides_all_props(c)
            {
                return false;
            }
            cur = ob.proto();
        }
        true
    }

    fn for_in_start_in(&mut self, v: Value) -> JsResult<Value> {
        let mut keys: Vec<Value> = Vec::new();
        let obj = if v.is_nullish() {
            Value::Undefined
        } else {
            let o = self.to_object(v)?;
            let mut seen: Vec<Key> = Vec::new();
            let mut cur = Some(o);
            while let Some(c) = cur {
                for (k, a) in self.own_keys_r(c)? {
                    // As do próprio objeto não se repetem: só as dos
                    // protótipos precisam da busca.
                    if k.is_symbol() || (c != o && seen.contains(&k)) {
                        continue;
                    }
                    seen.push(k);
                    if a & ENUMERABLE != 0 {
                        let kv = self.key_to_value(k);
                        keys.push(kv);
                    }
                }
                cur = self.get_proto_r(c)?;
                if cur.is_some_and(|p| self.silent_chain(p)) {
                    break;
                }
            }
            Value::Object(o)
        };
        let it = self.alloc_obj(Object::new(
            None,
            ObjKind::ForIn(Box::new(ForIn { obj, keys, pos: 0 })),
        ));
        Ok(Value::Object(it))
    }

    /// A chave ainda existe no objeto ou nos protótipos? Um Proxy responde
    /// pelo descritor, não pela armadilha `has`.
    fn for_in_alive(&mut self, o: ObjRef, key: Key) -> JsResult<bool> {
        let mut cur = Some(o);
        while let Some(c) = cur {
            if self.get_own_r(c, key)?.is_some() {
                return Ok(true);
            }
            cur = self.get_proto_r(c)?;
        }
        Ok(false)
    }

    fn for_in_next(&mut self, it: Value) -> JsResult<Option<Value>> {
        let Value::Object(io) = it else {
            return Ok(None);
        };
        loop {
            let (obj, k) = match &mut self.heap.obj_mut(io).kind {
                ObjKind::ForIn(f) => {
                    if f.pos >= f.keys.len() {
                        return Ok(None);
                    }
                    f.pos += 1;
                    (f.obj, f.keys[f.pos - 1])
                }
                _ => return Ok(None),
            };
            // Chaves apagadas durante a iteração são puladas.
            if let (Value::Object(o), Value::String(s)) = (obj, k) {
                let key = self.heap.key_from_str(s);
                let alive = if self.is_proxy(o) {
                    self.guarded(&[&o, &key], |rt| rt.for_in_alive(o, key))?
                } else {
                    self.has_property(o, key)
                };
                if !alive {
                    continue;
                }
            }
            return Ok(Some(k));
        }
    }
}

/// `**` com as regras do JS (NaN para base ±1 e expoente infinito).
pub(crate) fn js_pow(x: f64, y: f64) -> f64 {
    if y.is_nan() || (x.abs() == 1.0 && y.is_infinite()) {
        return f64::NAN;
    }
    x.powf(y)
}

/// Modo interno do `yield*` assíncrono: o iterador não tem `return`.
const MODE_RETURN_DIRECT: u8 = 9;

pub(crate) enum DelegateStep {
    /// Resultado do método do iterador interno.
    Result(Value),
    /// Retorno direto com o valor (o iterador não tem `return`).
    Return(Value),
}

impl Runtime {
    /// Um passo de `yield*`: chama `next`/`throw`/`return` do iterador nos
    /// registradores `rb`/`rb+1`.
    fn delegate_call(
        &mut self,
        rb: usize,
        received: Value,
        mode: u8,
        is_async: bool,
    ) -> JsResult<DelegateStep> {
        let (it, next) = (self.stack[rb], self.stack[rb + 1]);
        match mode {
            RESUME_THROW => {
                let tk = self.heap.key_from_rust("throw");
                let m = self.get_prop(it, tk)?;
                if m.is_nullish() {
                    if is_async {
                        let rk = self.atoms.return_;
                        let rm = self.get_prop(it, rk)?;
                        if !rm.is_nullish() {
                            self.call_function(rm, it, &[])?;
                        }
                    } else {
                        self.iter_close(it)?;
                    }
                    return Err(self.type_error("The iterator does not provide a 'throw' method"));
                }
                Ok(DelegateStep::Result(self.call_function(
                    m,
                    it,
                    &[received],
                )?))
            }
            RESUME_RETURN => {
                let rk = self.atoms.return_;
                let m = self.get_prop(it, rk)?;
                if m.is_nullish() {
                    return Ok(DelegateStep::Return(received));
                }
                Ok(DelegateStep::Result(self.call_function(
                    m,
                    it,
                    &[received],
                )?))
            }
            _ => Ok(DelegateStep::Result(self.call_function(
                next,
                it,
                &[received],
            )?)),
        }
    }

    /// `(done, value)` de um objeto resultado de iterador.
    pub(crate) fn iter_result_parts(&mut self, res: Value) -> JsResult<(bool, Value)> {
        if !res.is_object() {
            let d = crate::builtins::console::inspect(self, res);
            return Err(self.type_error(&format!("Iterator result {d} is not an object")));
        }
        let dk = self.atoms.done;
        let d = self.get_prop(res, dk)?;
        let done = self.to_boolean(d);
        let vk = self.atoms.value;
        let v = self.get_prop(res, vk)?;
        Ok((done, v))
    }

    /// `return` dentro de uma corrotina: resolve a promise (async) ou marca
    /// o fim (geradores). Devolve o valor a entregar.
    fn co_complete(&mut self, co: crate::value::ObjRef, v: Value) -> Value {
        let (kind, promise) = match self.co_ref(co) {
            Some(c) => (c.kind, c.promise),
            None => return v,
        };
        if let Some(c) = self.co_mut(co) {
            c.state = CoState::Completed;
            c.frame = None;
        }
        if kind == CoKind::Async {
            if let Value::Object(p) = promise {
                self.stack.push(v);
                self.resolve_promise(p, v);
                self.stack.pop();
            }
            return promise;
        }
        v
    }

    /// Como `save_frame`, mas o topo da pilha (o objeto recém-criado) fica
    /// enraizado até o fim.
    fn save_frame_keep_top(&mut self, fi: usize, pc: usize) -> Box<crate::heap::SavedFrame> {
        let g = self.stack.pop().unwrap_or(Value::Undefined);
        let mark = self.temp_roots.len();
        self.temp_roots.push(g);
        let s = self.save_frame(fi, pc);
        self.temp_roots.truncate(mark);
        s
    }
}

pub(super) fn miss_trace_filter() -> Option<&'static str> {
    static F: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    F.get_or_init(|| std::env::var("RUSH_JS_MISS").ok().filter(|s| !s.is_empty()))
        .as_deref()
}
