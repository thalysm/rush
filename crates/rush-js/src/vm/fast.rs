//! Laço curto do interpretador: só as instruções mais comuns, e só quando
//! dão para resolver sem chamar JS, alocar nem lançar.
//!
//! O laço completo (`interp.rs`) tem tantos braços que o compilador guarda
//! tudo na memória entre uma instrução e outra (posição, código, pilha). Aqui
//! são poucos braços e poucas variáveis, e elas cabem nos registradores: a
//! mesma instrução sai umas três vezes mais barata.
//!
//! Regra de cada braço: ou faz a instrução inteira, igual ao laço completo,
//! ou não mexe em nada e devolve a posição dela para ele fazer.

use crate::bytecode::{
    Code, Op, CMP_EQ, CMP_GE, CMP_GT, CMP_LE, CMP_LT, CMP_STRICT_EQ, CMP_STRICT_NE, IC_ADD,
};
use crate::heap::{CtorKind, ObjKind};
use crate::numconv::{to_int32, to_uint32};
use crate::value::Value;

use super::{Frame, Runtime, MAX_FRAMES};

impl Runtime {
    /// Executa a partir de `ip` e devolve a posição da primeira instrução que
    /// precisa do laço completo. Chamadas e retornos simples trocam de frame
    /// aqui mesmo: quem chama confere se o frame do topo ainda é o dele.
    /// `entry` é o frame em que a execução termina (o retorno dele não é aqui).
    pub(super) fn run_fast(&mut self, entry: usize, ip: usize) -> usize {
        let mut ip = ip;
        loop {
            let fi = self.frames.len() - 1;
            let f = &self.frames[fi];
            let (code, base) = (f.code.clone(), f.base);
            let at = self.run_frame(&code, fi, base, entry, ip);
            #[cfg(feature = "perfil")]
            self.sample(None, "");
            if self.frames.len() - 1 == fi {
                return at;
            }
            ip = at;
        }
    }

    /// Chamada de uma função comum já compilada: monta o frame e devolve
    /// `true`. `false` (nada mudou): é do caminho completo (`setup_call`).
    #[inline]
    pub(super) fn enter_plain(&mut self, fidx: usize, argc: usize, ret: usize) -> bool {
        let Value::Object(fo) = self.stack[fidx] else {
            return false;
        };
        let ObjKind::Function(c) = &self.heap.obj(fo).kind else {
            return false;
        };
        let flags = c.info.flags;
        if flags.is_async
            || flags.is_generator
            || c.realm != self.cur_realm
            || matches!(c.ctor, CtorKind::Base | CtorKind::Derived)
            || self.frames.len() >= MAX_FRAMES
        {
            return false;
        }
        let code = match &*c.info.code.borrow() {
            Some(code) if code.rest_reg.is_none() && code.args_reg.is_none() => code.clone(),
            _ => return false,
        };
        let this = if flags.is_arrow {
            c.this_val()
        } else {
            match self.stack[fidx + 1] {
                t @ Value::Object(_) => t,
                t if code.strict => t,
                Value::Undefined | Value::Null => match self.realm.global {
                    Some(g) => Value::Object(g),
                    None => return false,
                },
                _ => return false,
            }
        };
        let new_target = if flags.is_arrow {
            c.new_target()
        } else {
            Value::Undefined
        };
        let env = c.env;
        let base = fidx + 2;
        let have = argc.min(code.n_params as usize);
        self.stack.truncate(base + have);
        self.stack
            .resize(base + code.n_regs as usize, Value::Undefined);
        if let Some(top) = self.frames.last_mut() {
            top.pc = ret;
        }
        self.frames.push(Frame {
            code,
            pc: 0,
            base,
            env,
            this,
            callee: Some(fo),
            new_target,
            construct: false,
            derived: false,
            co: None,
            saved_realm: self.cur_realm,
        });
        true
    }

    /// Laço de um frame: para na primeira instrução que não resolve ou quando
    /// o frame do topo muda.
    #[inline(never)]
    fn run_frame(&mut self, code: &Code, fi: usize, base: usize, entry: usize, ip: usize) -> usize {
        let ops = &code.ops[..];
        let mut ip = ip;
        // Volta de laço com coleta pendente é do laço completo.
        let gc_due = |rt: &Runtime| {
            rt.heap.debt > rt.heap.threshold || rt.gc_stress || crate::breathe::asked()
        };

        /// Operação entre os dois números do topo.
        macro_rules! num2 {
            (|$x:ident, $y:ident| $r:expr) => {{
                let [.., a, Value::Number(y)] = &mut self.stack[..] else {
                    return ip;
                };
                let Value::Number(x) = a else { return ip };
                let ($x, $y) = (*x, *y);
                *a = $r;
                self.stack.pop();
            }};
        }
        macro_rules! cmp2 {
            ($c:expr) => {{
                let [.., a, b] = &self.stack[..] else {
                    return ip;
                };
                if let (Value::Number(x), Value::Number(y)) = (a, b) {
                    let (x, y) = (*x, *y);
                    match $c {
                        CMP_LT => x < y,
                        CMP_GT => x > y,
                        CMP_LE => x <= y,
                        CMP_GE => x >= y,
                        CMP_STRICT_EQ | CMP_EQ => x == y,
                        _ => x != y,
                    }
                } else if $c == CMP_STRICT_EQ {
                    self.strict_equals(*a, *b)
                } else if $c == CMP_STRICT_NE {
                    !self.strict_equals(*a, *b)
                } else {
                    return ip;
                }
            }};
        }
        macro_rules! truthy {
            ($v:expr) => {
                match $v {
                    Value::Bool(b) => *b,
                    v => self.to_boolean(*v),
                }
            };
        }

        loop {
            let Some(&op) = ops.get(ip) else { return ip };
            let mut next = ip + 1;
            match op {
                Op::Undef => self.stack.push(Value::Undefined),
                Op::Null => self.stack.push(Value::Null),
                Op::True => self.stack.push(Value::Bool(true)),
                Op::False => self.stack.push(Value::Bool(false)),
                Op::Int(i) => self.stack.push(Value::Number(i as f64)),
                Op::Num(i) => self.stack.push(Value::Number(code.nums[i as usize])),
                Op::Str(i) => self.stack.push(Value::String(code.strs[i as usize])),
                Op::Pop => {
                    self.stack.pop();
                }
                Op::Dup => {
                    let Some(&v) = self.stack.last() else {
                        return ip;
                    };
                    self.stack.push(v);
                }
                Op::Dup2 => {
                    let [.., a, b] = self.stack[..] else {
                        return ip;
                    };
                    self.stack.push(a);
                    self.stack.push(b);
                }
                Op::Swap => {
                    if let [.., a, b] = &mut self.stack[..] {
                        std::mem::swap(a, b);
                    }
                }
                Op::GetReg(r) => {
                    let v = self.stack[base + r as usize];
                    self.stack.push(v);
                }
                Op::SetReg(r) => {
                    let Some(v) = self.stack.pop() else {
                        return ip;
                    };
                    self.stack[base + r as usize] = v;
                }
                Op::IncReg(r) => {
                    let Value::Number(n) = &mut self.stack[base + r as usize] else {
                        return ip;
                    };
                    *n += 1.0;
                }
                Op::DecReg(r) => {
                    let Value::Number(n) = &mut self.stack[base + r as usize] else {
                        return ip;
                    };
                    *n -= 1.0;
                }
                Op::GetEnv(h, s) => {
                    let e = self.env_at(fi, h);
                    let v = self.heap.env(e).get(s as usize);
                    self.stack.push(v);
                }
                Op::SetEnv(h, s) => {
                    let Some(v) = self.stack.pop() else {
                        return ip;
                    };
                    let e = self.env_at(fi, h);
                    self.heap.env_mut(e).set(s as usize, v);
                }
                Op::CheckTdz(_) => {
                    if let None | Some(Value::Empty) = self.stack.last() {
                        return ip;
                    }
                }
                Op::This => {
                    let t = self.frames[fi].this;
                    if t.is_empty() {
                        return ip;
                    }
                    self.stack.push(t);
                }
                Op::GetGlobal(s) => {
                    let site = &code.sites[s as usize];
                    let v = match self.global_lex.is_empty() {
                        true => None,
                        false => self.global_lex.get(&site.key).map(|&(v, _)| v),
                    };
                    let v = match (v, self.realm.global) {
                        (Some(v), _) if v.is_empty() => return ip,
                        (Some(v), _) => v,
                        (None, Some(g)) => match self.ic_get(g, site.key, site.ic.get()) {
                            Some(v) => v,
                            None => return ip,
                        },
                        (None, None) => return ip,
                    };
                    self.stack.push(v);
                }
                Op::GetProp(s) => {
                    let Some(&recv) = self.stack.last() else {
                        return ip;
                    };
                    let Some(v) = self.quick_get(recv, &code.sites[s as usize]) else {
                        return ip;
                    };
                    if let Some(t) = self.stack.last_mut() {
                        *t = v;
                    }
                }
                Op::GetMethod(s) => {
                    let Some(&recv) = self.stack.last() else {
                        return ip;
                    };
                    let Some(f) = self.quick_get(recv, &code.sites[s as usize]) else {
                        return ip;
                    };
                    if let Some(t) = self.stack.last_mut() {
                        *t = f;
                    }
                    self.stack.push(recv);
                }
                Op::SetProp(s) => {
                    let [.., Value::Object(o), v] = self.stack[..] else {
                        return ip;
                    };
                    let site = &code.sites[s as usize];
                    let ic = site.ic.get();
                    if !self.ic_set(o, ic, v) && !self.add_by_ic(o, site.key, ic, v) {
                        return ip;
                    }
                    self.stack.pop();
                    if let Some(t) = self.stack.last_mut() {
                        *t = v;
                    }
                }
                Op::Add => num2!(|x, y| Value::Number(x + y)),
                Op::Sub => num2!(|x, y| Value::Number(x - y)),
                Op::Mul => num2!(|x, y| Value::Number(x * y)),
                Op::Div => num2!(|x, y| Value::Number(x / y)),
                Op::Shl => {
                    num2!(|x, y| Value::Number(to_int32(x).wrapping_shl(to_uint32(y) & 31) as f64))
                }
                Op::Shr => num2!(|x, y| Value::Number((to_int32(x) >> (to_uint32(y) & 31)) as f64)),
                Op::UShr => {
                    num2!(|x, y| Value::Number((to_uint32(x) >> (to_uint32(y) & 31)) as f64))
                }
                Op::BitAnd => num2!(|x, y| Value::Number((to_int32(x) & to_int32(y)) as f64)),
                Op::BitOr => num2!(|x, y| Value::Number((to_int32(x) | to_int32(y)) as f64)),
                Op::BitXor => num2!(|x, y| Value::Number((to_int32(x) ^ to_int32(y)) as f64)),
                Op::Lt => num2!(|x, y| Value::Bool(x < y)),
                Op::Gt => num2!(|x, y| Value::Bool(x > y)),
                Op::Le => num2!(|x, y| Value::Bool(x <= y)),
                Op::Ge => num2!(|x, y| Value::Bool(x >= y)),
                Op::StrictEq | Op::StrictNe => {
                    let [.., a, b] = self.stack[..] else {
                        return ip;
                    };
                    let eq = self.strict_equals(a, b) == (op == Op::StrictEq);
                    self.stack.pop();
                    if let Some(t) = self.stack.last_mut() {
                        *t = Value::Bool(eq);
                    }
                }
                Op::Not => {
                    let Some(v) = self.stack.last() else {
                        return ip;
                    };
                    let b = truthy!(v);
                    if let Some(t) = self.stack.last_mut() {
                        *t = Value::Bool(!b);
                    }
                }
                Op::JumpIfNot(c, t) => {
                    let r = cmp2!(c);
                    let l = self.stack.len() - 2;
                    self.stack.truncate(l);
                    if !r {
                        next = t as usize;
                    }
                }
                Op::JumpIfCmp(c, t) => {
                    let r = cmp2!(c);
                    if r {
                        if t as usize <= ip && gc_due(self) {
                            return ip;
                        }
                        next = t as usize;
                    }
                    let l = self.stack.len() - 2;
                    self.stack.truncate(l);
                }
                Op::Jump(t) => {
                    if t as usize <= ip && gc_due(self) {
                        return ip;
                    }
                    next = t as usize;
                }
                Op::JumpIfTrue(t) => {
                    let Some(v) = self.stack.last() else {
                        return ip;
                    };
                    if truthy!(v) {
                        if t as usize <= ip && gc_due(self) {
                            return ip;
                        }
                        next = t as usize;
                    }
                    self.stack.pop();
                }
                Op::JumpIfFalse(t) => {
                    let Some(v) = self.stack.last() else {
                        return ip;
                    };
                    if !truthy!(v) {
                        next = t as usize;
                    }
                    self.stack.pop();
                }
                Op::JumpIfTrueKeep(t) | Op::JumpIfFalseKeep(t) => {
                    let Some(v) = self.stack.last() else {
                        return ip;
                    };
                    if truthy!(v) == matches!(op, Op::JumpIfTrueKeep(_)) {
                        next = t as usize;
                    } else {
                        self.stack.pop();
                    }
                }
                Op::JumpIfNotNullish(t) => {
                    let Some(v) = self.stack.pop() else {
                        return ip;
                    };
                    if !v.is_nullish() {
                        next = t as usize;
                    }
                }
                Op::JumpIfNotUndefined(t) => {
                    let Some(v) = self.stack.pop() else {
                        return ip;
                    };
                    if !v.is_undefined() {
                        next = t as usize;
                    }
                }
                // Nativas simples com argumentos comuns (`charCodeAt`,
                // `Math.max`...): sem preparo de chamada.
                Op::Call(argc) => {
                    if gc_due(self) {
                        return ip;
                    }
                    let Some(fidx) = self.stack.len().checked_sub(argc as usize + 2) else {
                        return ip;
                    };
                    let [Value::Object(fo), this, args @ ..] = &self.stack[fidx..] else {
                        return ip;
                    };
                    let n = match &self.heap.obj(*fo).kind {
                        ObjKind::Native(n) => n,
                        ObjKind::Function(_) => {
                            return if self.enter_plain(fidx, argc as usize, next) {
                                0
                            } else {
                                ip
                            };
                        }
                        _ => return ip,
                    };
                    let Some(v) = n.leaf.and_then(|f| f(&self.heap, *this, args)) else {
                        return ip;
                    };
                    self.stack.truncate(fidx + 1);
                    if let Some(t) = self.stack.last_mut() {
                        *t = v;
                    }
                }
                Op::Return => {
                    let f = &self.frames[fi];
                    let Some(&v) = self.stack.last() else {
                        return ip;
                    };
                    if fi == entry
                        || f.construct
                        || f.co.is_some()
                        || f.saved_realm != self.cur_realm
                        || self.handlers.last().is_some_and(|h| h.frame >= fi)
                    {
                        return ip;
                    }
                    self.frames.pop();
                    // O resultado fica no lugar da função (`[f this ...]`).
                    self.stack.truncate(base - 1);
                    self.stack[base - 2] = v;
                    return self.frames[fi - 1].pc;
                }
                Op::GetElem => {
                    let (obj, n) = match self.stack[..] {
                        [.., obj, Value::Number(n)] => (obj, n),
                        [.., Value::Object(o), Value::String(k)] => {
                            let Some(v) = self.elem_by_name(o, k) else {
                                return ip;
                            };
                            self.stack.pop();
                            if let Some(t) = self.stack.last_mut() {
                                *t = v;
                            }
                            ip = next;
                            continue;
                        }
                        _ => return ip,
                    };
                    let i = n as usize;
                    if i as f64 != n {
                        return ip;
                    }
                    let v = match obj {
                        Value::Object(o) => self.heap.obj(o).elements().get(i),
                        Value::String(s) => {
                            let js = self.heap.str(s);
                            match i < js.len() {
                                true => self.char_cached(js.at(i)),
                                false => None,
                            }
                        }
                        _ => None,
                    };
                    match v {
                        Some(v) if !v.is_empty() => {
                            self.stack.pop();
                            if let Some(t) = self.stack.last_mut() {
                                *t = v;
                            }
                        }
                        _ => return ip,
                    }
                }
                Op::GetElemMethod => {
                    let [.., Value::Object(o), Value::String(k)] = self.stack[..] else {
                        return ip;
                    };
                    let Some(f) = self.elem_by_name(o, k) else {
                        return ip;
                    };
                    if let [.., a, b] = &mut self.stack[..] {
                        *a = f;
                        *b = Value::Object(o);
                    }
                }
                Op::SetElem => {
                    let [.., Value::Object(o), k, v] = self.stack[..] else {
                        return ip;
                    };
                    let done = match k {
                        Value::Number(n) => {
                            let i = n as usize;
                            let ob = self.heap.obj_mut(o);
                            i as f64 == n
                                && ob.elements().has(i)
                                && !ob.elems_frozen()
                                && ob.elements_mut().set_existing(i, v)
                        }
                        Value::String(k) => self.store_by_name(o, k, v),
                        _ => false,
                    };
                    if !done {
                        return ip;
                    }
                    let l = self.stack.len() - 2;
                    self.stack.truncate(l);
                    if let Some(t) = self.stack.last_mut() {
                        *t = v;
                    }
                }
                Op::DefineField(s) => {
                    let [.., Value::Object(o), v] = self.stack[..] else {
                        return ip;
                    };
                    let ic = code.sites[s as usize].ic.get();
                    if ic.holder != IC_ADD
                        || ic.epoch != self.heap.epoch
                        || self.heap.obj(o).shape != ic.shape
                    {
                        return ip;
                    }
                    self.heap.add_prop_transition(o, ic.holder_shape, v);
                    self.stack.pop();
                }
                _ => return ip,
            }
            ip = next;
        }
    }
}
