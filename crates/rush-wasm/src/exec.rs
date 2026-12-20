//! Interpretador da forma interna ([`crate::ir`]).
//!
//! Chamadas wasm → wasm não recursam no Rust: os quadros moram num `Vec` e
//! os valores numa pilha de slots `u64` só (o quadro do chamado começa nos
//! argumentos que o chamador deixou no topo, sem cópia). O laço interno
//! segura a memória linear emprestada (`RefMut`) e só a solta para sair:
//! chamada ao embutidor, troca de instância, exceção ou fim. Assim o
//! embutidor (o JS) pode ler e escrever a memória pelo `ArrayBuffer` dentro
//! de uma função importada, e chamar o wasm de volta (reentrada).

use std::cell::RefCell;
use std::rc::Rc;

use crate::ir::{Compiled, Instr};
use crate::runtime::{Exn, Func, FuncKind, Host, Instance, Store, JS_TAG};
use crate::simd;
use crate::types::PAGE_SIZE;
use crate::Trap;

/// Teto de quadros por execução.
const MAX_FRAMES: usize = 40_000;
/// Teto de slots da pilha de valores (8 bytes cada: 64 MiB).
const MAX_SLOTS: usize = 8 << 20;
/// Teto de execuções aninhadas (wasm → embutidor → wasm ...).
pub(crate) const MAX_NESTING: u32 = 96;

#[derive(Clone, Copy, Debug)]
struct Frame {
    /// Índice da função entre as definidas do módulo da instância.
    func: u32,
    /// Índice em `Exec::insts`.
    inst: u32,
    pc: u32,
    base: u32,
}

enum Exit {
    Done,
    /// O quadro do topo é de outra instância.
    Switch,
    Call {
        func: Rc<Func>,
        base: usize,
        tail: bool,
    },
    Throw(u64),
}

thread_local! {
    static POOL: RefCell<Vec<Vec<u64>>> = const { RefCell::new(Vec::new()) };
}

struct Exec<'s> {
    store: &'s Store,
    stack: Vec<u64>,
    frames: Vec<Frame>,
    insts: Vec<Rc<Instance>>,
}

/// Chama `func` com os argumentos em slots (`v128` em dois) e devolve os
/// resultados em slots.
pub(crate) fn invoke(
    store: &Store,
    host: &mut dyn Host,
    func: &Rc<Func>,
    args: &[u64],
) -> Result<Vec<u64>, Trap> {
    let depth = store.inner.depth.get();
    if depth >= MAX_NESTING {
        return Err(Trap::StackOverflow);
    }
    store.inner.depth.set(depth + 1);
    let r = invoke_inner(store, host, func, args);
    store.inner.depth.set(depth);
    r
}

fn invoke_inner(
    store: &Store,
    host: &mut dyn Host,
    func: &Rc<Func>,
    args: &[u64],
) -> Result<Vec<u64>, Trap> {
    let (inst, index) = match &func.kind {
        FuncKind::Host(id) => {
            let mut out = vec![0u64; func.ty.result_slots() as usize];
            host.call(store, *id, func, args, &mut out)?;
            return Ok(out);
        }
        FuncKind::Wasm { inst, index } => match inst.upgrade() {
            Some(i) => (i, *index),
            None => return Err(Trap::Message("instance was dropped".into())),
        },
    };
    let stack = POOL.with(|p| p.borrow_mut().pop()).unwrap_or_default();
    let mut ex = Exec {
        store,
        stack,
        frames: Vec::with_capacity(16),
        insts: vec![inst.clone()],
    };
    let f = &inst.code[index as usize];
    let need = f.frame_size as usize;
    ex.stack.clear();
    ex.stack.resize(need.max(args.len()).max(1024), 0);
    ex.stack[..args.len()].copy_from_slice(args);
    init_frame(&mut ex.stack, 0, f);
    ex.frames.push(Frame {
        func: index,
        inst: 0,
        pc: 0,
        base: 0,
    });
    let n_res = func.ty.result_slots() as usize;
    let r = ex.run(host);
    let out = r.map(|_| ex.stack[..n_res].to_vec());
    let mut stack = std::mem::take(&mut ex.stack);
    if stack.capacity() <= 1 << 20 {
        stack.clear();
        POOL.with(|p| p.borrow_mut().push(stack));
    }
    out
}

/// Zera os locais declarados e copia as constantes para o quadro.
#[inline(always)]
fn init_frame(stack: &mut [u64], base: usize, f: &Compiled) {
    let p = base + f.n_params as usize;
    let l = base + f.n_locals as usize;
    stack[p..l].fill(0);
    stack[l..l + f.consts.len()].copy_from_slice(&f.consts);
}

#[inline(always)]
fn v128(r: &[u64], s: u32) -> u128 {
    r[s as usize] as u128 | ((r[s as usize + 1] as u128) << 64)
}

#[inline(always)]
fn set_v128(r: &mut [u64], d: u32, v: u128) {
    r[d as usize] = v as u64;
    r[d as usize + 1] = (v >> 64) as u64;
}

#[inline(always)]
fn f32_of(x: u64) -> f32 {
    f32::from_bits(x as u32)
}

#[inline(always)]
fn f64_of(x: u64) -> f64 {
    f64::from_bits(x)
}

pub(crate) fn fmin32(a: f32, b: f32) -> f32 {
    if a < b {
        a
    } else if b < a {
        b
    } else if a == b {
        f32::from_bits(a.to_bits() | b.to_bits())
    } else {
        a + b
    }
}

pub(crate) fn fmax32(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else if b > a {
        b
    } else if a == b {
        f32::from_bits(a.to_bits() & b.to_bits())
    } else {
        a + b
    }
}

pub(crate) fn fmin64(a: f64, b: f64) -> f64 {
    if a < b {
        a
    } else if b < a {
        b
    } else if a == b {
        f64::from_bits(a.to_bits() | b.to_bits())
    } else {
        a + b
    }
}

pub(crate) fn fmax64(a: f64, b: f64) -> f64 {
    if a > b {
        a
    } else if b > a {
        b
    } else if a == b {
        f64::from_bits(a.to_bits() & b.to_bits())
    } else {
        a + b
    }
}

/// Truncamento com trap: `lo < t < hi` (limites exclusivos).
#[inline(always)]
fn trunc_checked(x: f64, lo: f64, hi: f64) -> Result<f64, Trap> {
    if x.is_nan() {
        return Err(Trap::InvalidConversion);
    }
    let t = x.trunc();
    if t <= lo || t >= hi {
        return Err(Trap::IntegerOverflow);
    }
    Ok(t)
}

impl<'s> Exec<'s> {
    fn inst_id(&mut self, inst: &Rc<Instance>) -> u32 {
        if let Some(i) = self.insts.iter().position(|x| Rc::ptr_eq(x, inst)) {
            return i as u32;
        }
        self.insts.push(inst.clone());
        (self.insts.len() - 1) as u32
    }

    fn ensure(&mut self, need: usize) -> Result<(), Trap> {
        if need > self.stack.len() {
            if need > MAX_SLOTS {
                return Err(Trap::StackOverflow);
            }
            let n = need.max(self.stack.len() * 2).min(MAX_SLOTS);
            self.stack.resize(n, 0);
        }
        Ok(())
    }

    fn run(&mut self, host: &mut dyn Host) -> Result<(), Trap> {
        loop {
            let Some(&top) = self.frames.last() else {
                return Ok(());
            };
            let inst = self.insts[top.inst as usize].clone();
            let exit = match inst.mems.first() {
                Some(m) => {
                    let mut g = m.data.borrow_mut();
                    self.inner(&inst, &mut g)
                }
                None => {
                    let mut empty = Vec::new();
                    self.inner(&inst, &mut empty)
                }
            };
            let exit = match exit {
                Ok(e) => e,
                Err(Trap::Host(id)) => {
                    // Exceção do embutidor atravessando o wasm: vira uma
                    // exceção com a tag especial (capturável por
                    // `catch_all`).
                    let exn = self.store.alloc_exn(Exn {
                        tag: JS_TAG,
                        payload: vec![id].into(),
                    });
                    Exit::Throw(exn)
                }
                Err(t) => return Err(t),
            };
            match exit {
                Exit::Done => return Ok(()),
                Exit::Switch => {}
                Exit::Call { func, base, tail } => {
                    if let Err(t) = self.call_other(host, func, base, tail) {
                        match t {
                            Trap::Host(id) => {
                                let exn = self.store.alloc_exn(Exn {
                                    tag: JS_TAG,
                                    payload: vec![id].into(),
                                });
                                self.unwind(exn)?;
                            }
                            Trap::Exception(exn) => self.unwind(exn)?,
                            t => return Err(t),
                        }
                    }
                }
                Exit::Throw(exn) => self.unwind(exn)?,
            }
        }
    }

    /// Chamada para outra instância ou para o embutidor.
    fn call_other(
        &mut self,
        host: &mut dyn Host,
        func: Rc<Func>,
        base: usize,
        tail: bool,
    ) -> Result<(), Trap> {
        match &func.kind {
            FuncKind::Wasm { inst, index } => {
                let Some(inst) = inst.upgrade() else {
                    return Err(Trap::Message("instance was dropped".into()));
                };
                let id = self.inst_id(&inst);
                let f = &inst.code[*index as usize];
                let np = f.n_params as usize;
                let nb = if tail {
                    let cur = self.frames.last().unwrap().base as usize;
                    self.stack.copy_within(base..base + np, cur);
                    self.frames.pop();
                    cur
                } else {
                    if self.frames.len() >= MAX_FRAMES {
                        return Err(Trap::StackOverflow);
                    }
                    base
                };
                self.ensure(nb + f.frame_size as usize)?;
                init_frame(&mut self.stack, nb, f);
                self.frames.push(Frame {
                    func: *index,
                    inst: id,
                    pc: 0,
                    base: nb as u32,
                });
                Ok(())
            }
            FuncKind::Host(hid) => {
                let np = func.ty.param_slots() as usize;
                let nr = func.ty.result_slots() as usize;
                let args = self.stack[base..base + np].to_vec();
                let mut out = vec![0u64; nr];
                host.call(self.store, *hid, &func, &args, &mut out)?;
                self.ensure(base + nr)?;
                if tail {
                    // Volta do quadro atual com os resultados do embutidor.
                    let fr = self.frames.pop().unwrap();
                    let b = fr.base as usize;
                    self.stack[b..b + nr].copy_from_slice(&out);
                } else {
                    self.stack[base..base + nr].copy_from_slice(&out);
                }
                Ok(())
            }
        }
    }

    /// Procura um tratador para a exceção, do quadro do topo para baixo.
    fn unwind(&mut self, exn: u64) -> Result<(), Trap> {
        let (tag, payload) = {
            let e = self.store.inner.exns.borrow();
            let x = &e[(exn - 1) as usize];
            (x.tag, x.payload.clone())
        };
        while let Some(fr) = self.frames.last().copied() {
            let inst = self.insts[fr.inst as usize].clone();
            let f = &inst.code[fr.func as usize];
            let pc = fr.pc.saturating_sub(1);
            let covers = |k: usize| pc >= f.handlers[k].start && pc < f.handlers[k].end;
            // Tratador mais interno que cobre o pc (os de dentro vêm depois).
            let mut cand = (0..f.handlers.len()).rev().find(|&k| covers(k));
            let mut found = None;
            while let Some(h) = cand {
                let hd = &f.handlers[h];
                if let Some(to) = hd.delegate {
                    cand = (to != u32::MAX).then_some(to as usize);
                    continue;
                }
                let hit = hd.catches.iter().find(|c| match c.tag {
                    None => true,
                    Some(t) => {
                        tag != JS_TAG && inst.tags.get(t as usize).is_some_and(|x| x.addr == tag)
                    }
                });
                if let Some(c) = hit {
                    found = Some(*c);
                    break;
                }
                // Nenhuma captura casou: o tratador de fora.
                cand = (0..h).rev().find(|&k| covers(k));
            }
            if let Some(c) = found {
                let base = fr.base as usize;
                let mut d = base + c.dst as usize;
                if c.tag.is_some() {
                    self.stack[d..d + payload.len()].copy_from_slice(&payload);
                    d += payload.len();
                }
                if c.with_ref {
                    self.stack[d] = exn;
                }
                if let Some(s) = c.save {
                    self.stack[base + s as usize] = exn;
                }
                self.frames.last_mut().unwrap().pc = c.pc;
                return Ok(());
            }
            self.frames.pop();
        }
        if tag == JS_TAG {
            return Err(Trap::Host(payload[0]));
        }
        Err(Trap::Exception(exn))
    }

    /// Laço quente: executa enquanto a instância não mudar.
    #[allow(clippy::cognitive_complexity)]
    fn inner(&mut self, inst: &Instance, mem: &mut Vec<u8>) -> Result<Exit, Trap> {
        let cur_inst = self.frames.last().unwrap().inst;
        let mut fr = *self.frames.last().unwrap();
        let mut f: &Compiled = &inst.code[fr.func as usize];
        let mut code: &[Instr] = &f.code;
        let mut pc = fr.pc as usize;
        let mut base = fr.base as usize;
        let store = self.store;
        let mut r: &mut [u64] = &mut self.stack[base..base + f.frame_size as usize];

        macro_rules! exit {
            ($e:expr) => {{
                self.frames.last_mut().unwrap().pc = pc as u32;
                return Ok($e);
            }};
        }
        macro_rules! trap {
            ($t:expr) => {{
                self.frames.last_mut().unwrap().pc = pc as u32;
                return Err($t);
            }};
        }
        macro_rules! un32 {
            ($d:expr, $s:expr, $e:expr) => {{
                let x = r[$s as usize] as u32;
                r[$d as usize] = ($e)(x) as u64;
            }};
        }
        macro_rules! un64 {
            ($d:expr, $s:expr, $e:expr) => {{
                let x = r[$s as usize];
                r[$d as usize] = ($e)(x) as u64;
            }};
        }
        macro_rules! bin32 {
            ($d:expr, $a:expr, $b:expr, $e:expr) => {{
                let x = r[$a as usize] as u32;
                let y = r[$b as usize] as u32;
                r[$d as usize] = ($e)(x, y) as u64;
            }};
        }
        macro_rules! bin64 {
            ($d:expr, $a:expr, $b:expr, $e:expr) => {{
                let x = r[$a as usize];
                let y = r[$b as usize];
                r[$d as usize] = ($e)(x, y) as u64;
            }};
        }
        macro_rules! fbin32 {
            ($d:expr, $a:expr, $b:expr, $e:expr) => {{
                let x = f32_of(r[$a as usize]);
                let y = f32_of(r[$b as usize]);
                let z: f32 = ($e)(x, y);
                r[$d as usize] = z.to_bits() as u64;
            }};
        }
        macro_rules! fbin64 {
            ($d:expr, $a:expr, $b:expr, $e:expr) => {{
                let x = f64_of(r[$a as usize]);
                let y = f64_of(r[$b as usize]);
                let z: f64 = ($e)(x, y);
                r[$d as usize] = z.to_bits();
            }};
        }
        macro_rules! fcmp32 {
            ($d:expr, $a:expr, $b:expr, $e:expr) => {{
                let x = f32_of(r[$a as usize]);
                let y = f32_of(r[$b as usize]);
                r[$d as usize] = ($e)(x, y) as u64;
            }};
        }
        macro_rules! fcmp64 {
            ($d:expr, $a:expr, $b:expr, $e:expr) => {{
                let x = f64_of(r[$a as usize]);
                let y = f64_of(r[$b as usize]);
                r[$d as usize] = ($e)(x, y) as u64;
            }};
        }
        macro_rules! fun32 {
            ($d:expr, $s:expr, $e:expr) => {{
                let x = f32_of(r[$s as usize]);
                let z: f32 = ($e)(x);
                r[$d as usize] = z.to_bits() as u64;
            }};
        }
        macro_rules! fun64 {
            ($d:expr, $s:expr, $e:expr) => {{
                let x = f64_of(r[$s as usize]);
                let z: f64 = ($e)(x);
                r[$d as usize] = z.to_bits();
            }};
        }
        macro_rules! ea {
            ($a:expr, $off:expr, $n:expr) => {{
                let ea = (r[$a as usize] as u32 as usize) + $off as usize;
                match mem.get(ea..ea + $n) {
                    Some(b) => {
                        let mut t = [0u8; $n];
                        t.copy_from_slice(b);
                        t
                    }
                    None => trap!(Trap::MemoryOutOfBounds),
                }
            }};
        }
        macro_rules! store {
            ($a:expr, $off:expr, $bytes:expr) => {{
                let bytes = $bytes;
                let ea = (r[$a as usize] as u32 as usize) + $off as usize;
                match mem.get_mut(ea..ea + bytes.len()) {
                    Some(b) => b.copy_from_slice(&bytes),
                    None => trap!(Trap::MemoryOutOfBounds),
                }
            }};
        }
        // Volta para o quadro de baixo (depois de copiar os resultados).
        macro_rules! do_return {
            () => {{
                self.frames.pop();
                match self.frames.last() {
                    None => return Ok(Exit::Done),
                    Some(c) => {
                        if c.inst != cur_inst {
                            return Ok(Exit::Switch);
                        }
                        fr = *c;
                        f = &inst.code[fr.func as usize];
                        code = &f.code;
                        pc = fr.pc as usize;
                        base = fr.base as usize;
                        r = &mut self.stack[base..base + f.frame_size as usize];
                    }
                }
            }};
        }
        // Entra numa função da mesma instância com quadro em `nb`.
        macro_rules! enter {
            ($fi:expr, $nb:expr) => {{
                let fi = $fi as usize;
                let nb = $nb;
                let callee: &Compiled = &inst.code[fi];
                let need = nb + callee.frame_size as usize;
                if need > self.stack.len() {
                    if need > MAX_SLOTS {
                        trap!(Trap::StackOverflow);
                    }
                    let n = need.max(self.stack.len() * 2).min(MAX_SLOTS);
                    self.stack.resize(n, 0);
                }
                init_frame(&mut self.stack, nb, callee);
                f = callee;
                code = &f.code;
                pc = 0;
                base = nb;
                r = &mut self.stack[base..base + f.frame_size as usize];
            }};
        }

        loop {
            let ins = code[pc];
            pc += 1;
            match ins {
                Instr::Unreachable => trap!(Trap::Unreachable),
                Instr::Trap(_) => trap!(Trap::Unreachable),
                Instr::Br { t } => pc = t as usize,
                Instr::BrIfNez { c, t } => {
                    if r[c as usize] as u32 != 0 {
                        pc = t as usize;
                    }
                }
                Instr::BrIfEqz { c, t } => {
                    if r[c as usize] as u32 == 0 {
                        pc = t as usize;
                    }
                }
                Instr::BrIf32 { cmp, a, b, t } => {
                    if cmp.eval32(r[a as usize] as u32, r[b as usize] as u32) {
                        pc = t as usize;
                    }
                }
                Instr::BrIf64 { cmp, a, b, t } => {
                    if cmp.eval64(r[a as usize], r[b as usize]) {
                        pc = t as usize;
                    }
                }
                Instr::BrTable { s, start, len } => {
                    let i = (r[s as usize] as u32).min(len - 1);
                    let e = f.br_tables[(start + i) as usize];
                    if e.n != 0 {
                        let (src, dst, n) = (e.src as usize, e.dst as usize, e.n as usize);
                        r.copy_within(src..src + n, dst);
                    }
                    pc = e.pc as usize;
                }
                Instr::Copy { d, s } => r[d as usize] = r[s as usize],
                Instr::Copy2 { d, s } => {
                    r[d as usize] = r[s as usize];
                    r[d as usize + 1] = r[s as usize + 1];
                }
                Instr::CopyN { d, s, n } => {
                    r.copy_within(s as usize..(s + n) as usize, d as usize);
                }
                Instr::Return0 => do_return!(),
                Instr::Return1 { s } => {
                    r[0] = r[s as usize];
                    do_return!()
                }
                Instr::ReturnN { s, n } => {
                    r.copy_within(s as usize..(s + n) as usize, 0);
                    do_return!()
                }
                Instr::Call { f: fi, base: cb } => {
                    if self.frames.len() >= MAX_FRAMES {
                        trap!(Trap::StackOverflow);
                    }
                    self.frames.last_mut().unwrap().pc = pc as u32;
                    let nb = base + cb as usize;
                    self.frames.push(Frame {
                        func: fi,
                        inst: cur_inst,
                        pc: 0,
                        base: nb as u32,
                    });
                    enter!(fi, nb);
                }
                Instr::ReturnCall { f: fi, base: cb } => {
                    let callee = &inst.code[fi as usize];
                    let np = callee.n_params as usize;
                    let src = cb as usize;
                    r.copy_within(src..src + np, 0);
                    let top = self.frames.last_mut().unwrap();
                    top.func = fi;
                    top.pc = 0;
                    let nb = base;
                    enter!(fi, nb);
                }
                Instr::CallImport { f: fi, base: cb }
                | Instr::ReturnCallImport { f: fi, base: cb } => {
                    let tail = matches!(ins, Instr::ReturnCallImport { .. });
                    let func = inst.funcs[fi as usize].clone();
                    let nb = base + cb as usize;
                    exit!(Exit::Call {
                        func,
                        base: nb,
                        tail
                    })
                }
                Instr::CallIndirect {
                    ty,
                    table,
                    i,
                    base: cb,
                }
                | Instr::ReturnCallIndirect {
                    ty,
                    table,
                    i,
                    base: cb,
                } => {
                    let tail = matches!(ins, Instr::ReturnCallIndirect { .. });
                    let idx = r[i as usize] as u32 as usize;
                    let v = {
                        let t = inst.tables[table as usize].elems.borrow();
                        match t.get(idx) {
                            Some(&v) => v,
                            None => trap!(Trap::UndefinedElement),
                        }
                    };
                    if v == 0 {
                        trap!(Trap::UninitializedElement);
                    }
                    let func = store.func((v - 1) as u32);
                    if func.type_id != inst.type_ids[ty as usize] {
                        trap!(Trap::IndirectCallTypeMismatch);
                    }
                    let nb = base + cb as usize;
                    let same = match &func.kind {
                        FuncKind::Wasm { inst: w, index } if std::ptr::eq(w.as_ptr(), inst) => {
                            Some(*index)
                        }
                        _ => None,
                    };
                    match same {
                        Some(fi) if !tail => {
                            if self.frames.len() >= MAX_FRAMES {
                                trap!(Trap::StackOverflow);
                            }
                            self.frames.last_mut().unwrap().pc = pc as u32;
                            self.frames.push(Frame {
                                func: fi,
                                inst: cur_inst,
                                pc: 0,
                                base: nb as u32,
                            });
                            enter!(fi, nb);
                        }
                        Some(fi) => {
                            let np = inst.code[fi as usize].n_params as usize;
                            let src = cb as usize;
                            r.copy_within(src..src + np, 0);
                            let top = self.frames.last_mut().unwrap();
                            top.func = fi;
                            top.pc = 0;
                            let nb = base;
                            enter!(fi, nb);
                        }
                        None => exit!(Exit::Call {
                            func,
                            base: nb,
                            tail
                        }),
                    }
                }
                Instr::Select { d, a, b, c } => {
                    r[d as usize] = if r[c as usize] as u32 != 0 {
                        r[a as usize]
                    } else {
                        r[b as usize]
                    };
                }
                Instr::Select2 { d, a, b, c } => {
                    let s = if r[c as usize] as u32 != 0 { a } else { b };
                    let v = v128(r, s);
                    set_v128(r, d, v);
                }
                Instr::GlobalGet { d, g } => {
                    r[d as usize] = inst.globals[g as usize].val.get() as u64
                }
                Instr::GlobalSet { g, s } => {
                    inst.globals[g as usize].val.set(r[s as usize] as u128)
                }
                Instr::GlobalGet2 { d, g } => {
                    let v = inst.globals[g as usize].val.get();
                    set_v128(r, d, v);
                }
                Instr::GlobalSet2 { g, s } => inst.globals[g as usize].val.set(v128(r, s)),
                Instr::Const32 { d, v } => r[d as usize] = v as u64,
                Instr::Const64 { d, lo, hi } => r[d as usize] = lo as u64 | ((hi as u64) << 32),
                Instr::RefIsNull { d, s } => r[d as usize] = (r[s as usize] == 0) as u64,
                Instr::RefFunc { d, f: fi } => {
                    r[d as usize] = inst.funcs[fi as usize].addr as u64 + 1
                }
                Instr::TableGet { table, d, i } => {
                    let t = inst.tables[table as usize].elems.borrow();
                    match t.get(r[i as usize] as u32 as usize) {
                        Some(&v) => r[d as usize] = v,
                        None => trap!(Trap::TableOutOfBounds),
                    }
                }
                Instr::TableSet { table, i, v } => {
                    let mut t = inst.tables[table as usize].elems.borrow_mut();
                    match t.get_mut(r[i as usize] as u32 as usize) {
                        Some(x) => *x = r[v as usize],
                        None => trap!(Trap::TableOutOfBounds),
                    }
                }
                Instr::TableSize { table, d } => {
                    r[d as usize] = inst.tables[table as usize].elems.borrow().len() as u64;
                }
                Instr::TableGrow { table, base: b } => {
                    let init = r[b as usize];
                    let n = r[b as usize + 1] as u32;
                    let old = inst.tables[table as usize].grow(n, init);
                    r[b as usize] = old.unwrap_or(u32::MAX) as u64;
                }
                Instr::TableFill { table, base: b } => {
                    let i = r[b as usize] as u32 as usize;
                    let v = r[b as usize + 1];
                    let n = r[b as usize + 2] as u32 as usize;
                    let mut t = inst.tables[table as usize].elems.borrow_mut();
                    if i + n > t.len() {
                        drop(t);
                        trap!(Trap::TableOutOfBounds);
                    }
                    t[i..i + n].fill(v);
                }
                Instr::TableCopy { dst, src, base: b } => {
                    let di = r[b as usize] as u32 as usize;
                    let si = r[b as usize + 1] as u32 as usize;
                    let n = r[b as usize + 2] as u32 as usize;
                    if dst == src {
                        let mut t = inst.tables[dst as usize].elems.borrow_mut();
                        if si + n > t.len() || di + n > t.len() {
                            drop(t);
                            trap!(Trap::TableOutOfBounds);
                        }
                        t.copy_within(si..si + n, di);
                    } else {
                        let s = inst.tables[src as usize].elems.borrow();
                        let mut d = inst.tables[dst as usize].elems.borrow_mut();
                        if si + n > s.len() || di + n > d.len() {
                            drop(s);
                            drop(d);
                            trap!(Trap::TableOutOfBounds);
                        }
                        d[di..di + n].copy_from_slice(&s[si..si + n]);
                    }
                }
                Instr::TableInit {
                    table,
                    seg,
                    base: b,
                } => {
                    let di = r[b as usize] as u32 as usize;
                    let si = r[b as usize + 1] as u32 as usize;
                    let n = r[b as usize + 2] as u32 as usize;
                    let segs = inst.elems.borrow();
                    let s = &segs[seg as usize];
                    let mut t = inst.tables[table as usize].elems.borrow_mut();
                    if si + n > s.len() || di + n > t.len() {
                        drop(t);
                        drop(segs);
                        trap!(Trap::TableOutOfBounds);
                    }
                    t[di..di + n].copy_from_slice(&s[si..si + n]);
                }
                Instr::ElemDrop { seg } => {
                    inst.elems.borrow_mut()[seg as usize] = Rc::from(Vec::new())
                }
                Instr::MemorySize { d } => r[d as usize] = mem.len() as u64 / PAGE_SIZE,
                Instr::MemoryGrow { d, s } => {
                    let delta = r[s as usize] as u32;
                    let old = inst.mems[0].grow_vec(mem, delta);
                    r[d as usize] = old.unwrap_or(u32::MAX) as u64;
                }
                Instr::MemoryFill { base: b } => {
                    let di = r[b as usize] as u32 as usize;
                    let v = r[b as usize + 1] as u8;
                    let n = r[b as usize + 2] as u32 as usize;
                    match mem.get_mut(di..di + n) {
                        Some(x) => x.fill(v),
                        None => trap!(Trap::MemoryOutOfBounds),
                    }
                }
                Instr::MemoryCopy { base: b } => {
                    let di = r[b as usize] as u32 as usize;
                    let si = r[b as usize + 1] as u32 as usize;
                    let n = r[b as usize + 2] as u32 as usize;
                    if si + n > mem.len() || di + n > mem.len() {
                        trap!(Trap::MemoryOutOfBounds);
                    }
                    mem.copy_within(si..si + n, di);
                }
                Instr::MemoryInit { seg, base: b } => {
                    let di = r[b as usize] as u32 as usize;
                    let si = r[b as usize + 1] as u32 as usize;
                    let n = r[b as usize + 2] as u32 as usize;
                    let segs = inst.datas.borrow();
                    let s = &segs[seg as usize];
                    if si + n > s.len() || di + n > mem.len() {
                        drop(segs);
                        trap!(Trap::MemoryOutOfBounds);
                    }
                    mem[di..di + n].copy_from_slice(&s[si..si + n]);
                }
                Instr::DataDrop { seg } => {
                    inst.datas.borrow_mut()[seg as usize] = Rc::from(Vec::new())
                }

                Instr::Load8S(d, a, o) => {
                    r[d as usize] = i8::from_le_bytes(ea!(a, o, 1)) as i64 as u64
                }
                Instr::Load8U(d, a, o) => r[d as usize] = u8::from_le_bytes(ea!(a, o, 1)) as u64,
                Instr::Load16S(d, a, o) => {
                    r[d as usize] = i16::from_le_bytes(ea!(a, o, 2)) as i64 as u64
                }
                Instr::Load16U(d, a, o) => r[d as usize] = u16::from_le_bytes(ea!(a, o, 2)) as u64,
                Instr::Load32S(d, a, o) => {
                    r[d as usize] = i32::from_le_bytes(ea!(a, o, 4)) as i64 as u64
                }
                Instr::Load32U(d, a, o) => r[d as usize] = u32::from_le_bytes(ea!(a, o, 4)) as u64,
                Instr::Load64(d, a, o) => r[d as usize] = u64::from_le_bytes(ea!(a, o, 8)),
                Instr::Store8(a, v, o) => store!(a, o, (r[v as usize] as u8).to_le_bytes()),
                Instr::Store16(a, v, o) => store!(a, o, (r[v as usize] as u16).to_le_bytes()),
                Instr::Store32(a, v, o) => store!(a, o, (r[v as usize] as u32).to_le_bytes()),
                Instr::Store64(a, v, o) => store!(a, o, r[v as usize].to_le_bytes()),

                Instr::I32Eqz(d, s) => un32!(d, s, |x: u32| x == 0),
                Instr::I64Eqz(d, s) => un64!(d, s, |x: u64| x == 0),
                Instr::I32Clz(d, s) => un32!(d, s, |x: u32| x.leading_zeros()),
                Instr::I32Ctz(d, s) => un32!(d, s, |x: u32| x.trailing_zeros()),
                Instr::I32Popcnt(d, s) => un32!(d, s, |x: u32| x.count_ones()),
                Instr::I64Clz(d, s) => un64!(d, s, |x: u64| x.leading_zeros()),
                Instr::I64Ctz(d, s) => un64!(d, s, |x: u64| x.trailing_zeros()),
                Instr::I64Popcnt(d, s) => un64!(d, s, |x: u64| x.count_ones()),
                Instr::F32Abs(d, s) => r[d as usize] = (r[s as usize] as u32 & 0x7FFF_FFFF) as u64,
                Instr::F32Neg(d, s) => r[d as usize] = (r[s as usize] as u32 ^ 0x8000_0000) as u64,
                Instr::F32Ceil(d, s) => fun32!(d, s, |x: f32| x.ceil()),
                Instr::F32Floor(d, s) => fun32!(d, s, |x: f32| x.floor()),
                Instr::F32Trunc(d, s) => fun32!(d, s, |x: f32| x.trunc()),
                Instr::F32Nearest(d, s) => fun32!(d, s, |x: f32| x.round_ties_even()),
                Instr::F32Sqrt(d, s) => fun32!(d, s, |x: f32| x.sqrt()),
                Instr::F64Abs(d, s) => r[d as usize] = r[s as usize] & 0x7FFF_FFFF_FFFF_FFFF,
                Instr::F64Neg(d, s) => r[d as usize] = r[s as usize] ^ 0x8000_0000_0000_0000,
                Instr::F64Ceil(d, s) => fun64!(d, s, |x: f64| x.ceil()),
                Instr::F64Floor(d, s) => fun64!(d, s, |x: f64| x.floor()),
                Instr::F64Trunc(d, s) => fun64!(d, s, |x: f64| x.trunc()),
                Instr::F64Nearest(d, s) => fun64!(d, s, |x: f64| x.round_ties_even()),
                Instr::F64Sqrt(d, s) => fun64!(d, s, |x: f64| x.sqrt()),
                Instr::I32TruncF32S(d, s) => {
                    match trunc_checked(f32_of(r[s as usize]) as f64, -2147483649.0, 2147483648.0) {
                        Ok(t) => r[d as usize] = t as i32 as u32 as u64,
                        Err(e) => trap!(e),
                    }
                }
                Instr::I32TruncF32U(d, s) => {
                    match trunc_checked(f32_of(r[s as usize]) as f64, -1.0, 4294967296.0) {
                        Ok(t) => r[d as usize] = t as u32 as u64,
                        Err(e) => trap!(e),
                    }
                }
                Instr::I32TruncF64S(d, s) => {
                    match trunc_checked(f64_of(r[s as usize]), -2147483649.0, 2147483648.0) {
                        Ok(t) => r[d as usize] = t as i32 as u32 as u64,
                        Err(e) => trap!(e),
                    }
                }
                Instr::I32TruncF64U(d, s) => {
                    match trunc_checked(f64_of(r[s as usize]), -1.0, 4294967296.0) {
                        Ok(t) => r[d as usize] = t as u32 as u64,
                        Err(e) => trap!(e),
                    }
                }
                Instr::I64ExtendI32S(d, s) => r[d as usize] = r[s as usize] as i32 as i64 as u64,
                Instr::I64ExtendI32U(d, s) => r[d as usize] = r[s as usize] as u32 as u64,
                Instr::I64TruncF32S(d, s) => {
                    match trunc_checked(
                        f32_of(r[s as usize]) as f64,
                        -9223373136366403584.0,
                        9223372036854775808.0,
                    ) {
                        Ok(t) => r[d as usize] = t as i64 as u64,
                        Err(e) => trap!(e),
                    }
                }
                Instr::I64TruncF32U(d, s) => {
                    match trunc_checked(f32_of(r[s as usize]) as f64, -1.0, 18446744073709551616.0)
                    {
                        Ok(t) => r[d as usize] = t as u64,
                        Err(e) => trap!(e),
                    }
                }
                Instr::I64TruncF64S(d, s) => {
                    match trunc_checked(
                        f64_of(r[s as usize]),
                        -9223372036854777856.0,
                        9223372036854775808.0,
                    ) {
                        Ok(t) => r[d as usize] = t as i64 as u64,
                        Err(e) => trap!(e),
                    }
                }
                Instr::I64TruncF64U(d, s) => {
                    match trunc_checked(f64_of(r[s as usize]), -1.0, 18446744073709551616.0) {
                        Ok(t) => r[d as usize] = t as u64,
                        Err(e) => trap!(e),
                    }
                }
                Instr::F32ConvertI32S(d, s) => {
                    r[d as usize] = ((r[s as usize] as i32) as f32).to_bits() as u64
                }
                Instr::F32ConvertI32U(d, s) => {
                    r[d as usize] = ((r[s as usize] as u32) as f32).to_bits() as u64
                }
                Instr::F32ConvertI64S(d, s) => {
                    r[d as usize] = ((r[s as usize] as i64) as f32).to_bits() as u64
                }
                Instr::F32ConvertI64U(d, s) => {
                    r[d as usize] = (r[s as usize] as f32).to_bits() as u64
                }
                Instr::F32DemoteF64(d, s) => {
                    r[d as usize] = (f64_of(r[s as usize]) as f32).to_bits() as u64
                }
                Instr::F64ConvertI32S(d, s) => {
                    r[d as usize] = ((r[s as usize] as i32) as f64).to_bits()
                }
                Instr::F64ConvertI32U(d, s) => {
                    r[d as usize] = ((r[s as usize] as u32) as f64).to_bits()
                }
                Instr::F64ConvertI64S(d, s) => {
                    r[d as usize] = ((r[s as usize] as i64) as f64).to_bits()
                }
                Instr::F64ConvertI64U(d, s) => r[d as usize] = (r[s as usize] as f64).to_bits(),
                Instr::F64PromoteF32(d, s) => {
                    r[d as usize] = (f32_of(r[s as usize]) as f64).to_bits()
                }
                Instr::I32Extend8S(d, s) => {
                    r[d as usize] = r[s as usize] as i8 as i32 as u32 as u64
                }
                Instr::I32Extend16S(d, s) => {
                    r[d as usize] = r[s as usize] as i16 as i32 as u32 as u64
                }
                Instr::I64Extend8S(d, s) => r[d as usize] = r[s as usize] as i8 as i64 as u64,
                Instr::I64Extend16S(d, s) => r[d as usize] = r[s as usize] as i16 as i64 as u64,
                Instr::I64Extend32S(d, s) => r[d as usize] = r[s as usize] as i32 as i64 as u64,
                Instr::I32TruncSatF32S(d, s) => {
                    r[d as usize] = f32_of(r[s as usize]) as i32 as u32 as u64
                }
                Instr::I32TruncSatF32U(d, s) => r[d as usize] = f32_of(r[s as usize]) as u32 as u64,
                Instr::I32TruncSatF64S(d, s) => {
                    r[d as usize] = f64_of(r[s as usize]) as i32 as u32 as u64
                }
                Instr::I32TruncSatF64U(d, s) => r[d as usize] = f64_of(r[s as usize]) as u32 as u64,
                Instr::I64TruncSatF32S(d, s) => r[d as usize] = f32_of(r[s as usize]) as i64 as u64,
                Instr::I64TruncSatF32U(d, s) => r[d as usize] = f32_of(r[s as usize]) as u64,
                Instr::I64TruncSatF64S(d, s) => r[d as usize] = f64_of(r[s as usize]) as i64 as u64,
                Instr::I64TruncSatF64U(d, s) => r[d as usize] = f64_of(r[s as usize]) as u64,

                Instr::I32Eq(d, a, b) => bin32!(d, a, b, |x, y| x == y),
                Instr::I32Ne(d, a, b) => bin32!(d, a, b, |x, y| x != y),
                Instr::I32LtS(d, a, b) => bin32!(d, a, b, |x: u32, y: u32| (x as i32) < (y as i32)),
                Instr::I32LtU(d, a, b) => bin32!(d, a, b, |x: u32, y: u32| x < y),
                Instr::I32GtS(d, a, b) => bin32!(d, a, b, |x: u32, y: u32| (x as i32) > (y as i32)),
                Instr::I32GtU(d, a, b) => bin32!(d, a, b, |x: u32, y: u32| x > y),
                Instr::I32LeS(d, a, b) => {
                    bin32!(d, a, b, |x: u32, y: u32| (x as i32) <= (y as i32))
                }
                Instr::I32LeU(d, a, b) => bin32!(d, a, b, |x: u32, y: u32| x <= y),
                Instr::I32GeS(d, a, b) => {
                    bin32!(d, a, b, |x: u32, y: u32| (x as i32) >= (y as i32))
                }
                Instr::I32GeU(d, a, b) => bin32!(d, a, b, |x: u32, y: u32| x >= y),
                Instr::I64Eq(d, a, b) => bin64!(d, a, b, |x, y| x == y),
                Instr::I64Ne(d, a, b) => bin64!(d, a, b, |x, y| x != y),
                Instr::I64LtS(d, a, b) => bin64!(d, a, b, |x: u64, y: u64| (x as i64) < (y as i64)),
                Instr::I64LtU(d, a, b) => bin64!(d, a, b, |x: u64, y: u64| x < y),
                Instr::I64GtS(d, a, b) => bin64!(d, a, b, |x: u64, y: u64| (x as i64) > (y as i64)),
                Instr::I64GtU(d, a, b) => bin64!(d, a, b, |x: u64, y: u64| x > y),
                Instr::I64LeS(d, a, b) => {
                    bin64!(d, a, b, |x: u64, y: u64| (x as i64) <= (y as i64))
                }
                Instr::I64LeU(d, a, b) => bin64!(d, a, b, |x: u64, y: u64| x <= y),
                Instr::I64GeS(d, a, b) => {
                    bin64!(d, a, b, |x: u64, y: u64| (x as i64) >= (y as i64))
                }
                Instr::I64GeU(d, a, b) => bin64!(d, a, b, |x: u64, y: u64| x >= y),
                Instr::F32Eq(d, a, b) => fcmp32!(d, a, b, |x, y| x == y),
                Instr::F32Ne(d, a, b) => fcmp32!(d, a, b, |x, y| x != y),
                Instr::F32Lt(d, a, b) => fcmp32!(d, a, b, |x, y| x < y),
                Instr::F32Gt(d, a, b) => fcmp32!(d, a, b, |x, y| x > y),
                Instr::F32Le(d, a, b) => fcmp32!(d, a, b, |x, y| x <= y),
                Instr::F32Ge(d, a, b) => fcmp32!(d, a, b, |x, y| x >= y),
                Instr::F64Eq(d, a, b) => fcmp64!(d, a, b, |x, y| x == y),
                Instr::F64Ne(d, a, b) => fcmp64!(d, a, b, |x, y| x != y),
                Instr::F64Lt(d, a, b) => fcmp64!(d, a, b, |x, y| x < y),
                Instr::F64Gt(d, a, b) => fcmp64!(d, a, b, |x, y| x > y),
                Instr::F64Le(d, a, b) => fcmp64!(d, a, b, |x, y| x <= y),
                Instr::F64Ge(d, a, b) => fcmp64!(d, a, b, |x, y| x >= y),
                Instr::I32Add(d, a, b) => bin32!(d, a, b, |x: u32, y| x.wrapping_add(y)),
                Instr::I32Sub(d, a, b) => bin32!(d, a, b, |x: u32, y| x.wrapping_sub(y)),
                Instr::I32Mul(d, a, b) => bin32!(d, a, b, |x: u32, y| x.wrapping_mul(y)),
                Instr::I32DivS(d, a, b) => {
                    let x = r[a as usize] as i32;
                    let y = r[b as usize] as i32;
                    if y == 0 {
                        trap!(Trap::DivideByZero);
                    }
                    if x == i32::MIN && y == -1 {
                        trap!(Trap::IntegerOverflow);
                    }
                    r[d as usize] = (x / y) as u32 as u64;
                }
                Instr::I32DivU(d, a, b) => {
                    let y = r[b as usize] as u32;
                    if y == 0 {
                        trap!(Trap::DivideByZero);
                    }
                    r[d as usize] = (r[a as usize] as u32 / y) as u64;
                }
                Instr::I32RemS(d, a, b) => {
                    let y = r[b as usize] as i32;
                    if y == 0 {
                        trap!(Trap::DivideByZero);
                    }
                    r[d as usize] = (r[a as usize] as i32).wrapping_rem(y) as u32 as u64;
                }
                Instr::I32RemU(d, a, b) => {
                    let y = r[b as usize] as u32;
                    if y == 0 {
                        trap!(Trap::DivideByZero);
                    }
                    r[d as usize] = (r[a as usize] as u32 % y) as u64;
                }
                Instr::I32And(d, a, b) => bin32!(d, a, b, |x: u32, y| x & y),
                Instr::I32Or(d, a, b) => bin32!(d, a, b, |x: u32, y| x | y),
                Instr::I32Xor(d, a, b) => bin32!(d, a, b, |x: u32, y| x ^ y),
                Instr::I32Shl(d, a, b) => bin32!(d, a, b, |x: u32, y| x.wrapping_shl(y)),
                Instr::I32ShrS(d, a, b) => {
                    bin32!(d, a, b, |x: u32, y| (x as i32).wrapping_shr(y) as u32)
                }
                Instr::I32ShrU(d, a, b) => bin32!(d, a, b, |x: u32, y| x.wrapping_shr(y)),
                Instr::I32Rotl(d, a, b) => bin32!(d, a, b, |x: u32, y| x.rotate_left(y)),
                Instr::I32Rotr(d, a, b) => bin32!(d, a, b, |x: u32, y| x.rotate_right(y)),
                Instr::I64Add(d, a, b) => bin64!(d, a, b, |x: u64, y| x.wrapping_add(y)),
                Instr::I64Sub(d, a, b) => bin64!(d, a, b, |x: u64, y| x.wrapping_sub(y)),
                Instr::I64Mul(d, a, b) => bin64!(d, a, b, |x: u64, y| x.wrapping_mul(y)),
                Instr::I64DivS(d, a, b) => {
                    let x = r[a as usize] as i64;
                    let y = r[b as usize] as i64;
                    if y == 0 {
                        trap!(Trap::DivideByZero);
                    }
                    if x == i64::MIN && y == -1 {
                        trap!(Trap::IntegerOverflow);
                    }
                    r[d as usize] = (x / y) as u64;
                }
                Instr::I64DivU(d, a, b) => {
                    let y = r[b as usize];
                    if y == 0 {
                        trap!(Trap::DivideByZero);
                    }
                    r[d as usize] = r[a as usize] / y;
                }
                Instr::I64RemS(d, a, b) => {
                    let y = r[b as usize] as i64;
                    if y == 0 {
                        trap!(Trap::DivideByZero);
                    }
                    r[d as usize] = (r[a as usize] as i64).wrapping_rem(y) as u64;
                }
                Instr::I64RemU(d, a, b) => {
                    let y = r[b as usize];
                    if y == 0 {
                        trap!(Trap::DivideByZero);
                    }
                    r[d as usize] = r[a as usize] % y;
                }
                Instr::I64And(d, a, b) => bin64!(d, a, b, |x: u64, y| x & y),
                Instr::I64Or(d, a, b) => bin64!(d, a, b, |x: u64, y| x | y),
                Instr::I64Xor(d, a, b) => bin64!(d, a, b, |x: u64, y| x ^ y),
                Instr::I64Shl(d, a, b) => {
                    bin64!(d, a, b, |x: u64, y: u64| x.wrapping_shl(y as u32))
                }
                Instr::I64ShrS(d, a, b) => bin64!(d, a, b, |x: u64, y: u64| (x as i64)
                    .wrapping_shr(y as u32)
                    as u64),
                Instr::I64ShrU(d, a, b) => {
                    bin64!(d, a, b, |x: u64, y: u64| x.wrapping_shr(y as u32))
                }
                Instr::I64Rotl(d, a, b) => {
                    bin64!(d, a, b, |x: u64, y: u64| x.rotate_left((y & 63) as u32))
                }
                Instr::I64Rotr(d, a, b) => {
                    bin64!(d, a, b, |x: u64, y: u64| x.rotate_right((y & 63) as u32))
                }
                Instr::F32Add(d, a, b) => fbin32!(d, a, b, |x, y| x + y),
                Instr::F32Sub(d, a, b) => fbin32!(d, a, b, |x, y| x - y),
                Instr::F32Mul(d, a, b) => fbin32!(d, a, b, |x, y| x * y),
                Instr::F32Div(d, a, b) => fbin32!(d, a, b, |x, y| x / y),
                Instr::F32Min(d, a, b) => fbin32!(d, a, b, fmin32),
                Instr::F32Max(d, a, b) => fbin32!(d, a, b, fmax32),
                Instr::F32Copysign(d, a, b) => {
                    let x = r[a as usize] as u32;
                    let y = r[b as usize] as u32;
                    r[d as usize] = ((x & 0x7FFF_FFFF) | (y & 0x8000_0000)) as u64;
                }
                Instr::F64Add(d, a, b) => fbin64!(d, a, b, |x, y| x + y),
                Instr::F64Sub(d, a, b) => fbin64!(d, a, b, |x, y| x - y),
                Instr::F64Mul(d, a, b) => fbin64!(d, a, b, |x, y| x * y),
                Instr::F64Div(d, a, b) => fbin64!(d, a, b, |x, y| x / y),
                Instr::F64Min(d, a, b) => fbin64!(d, a, b, fmin64),
                Instr::F64Max(d, a, b) => fbin64!(d, a, b, fmax64),
                Instr::F64Copysign(d, a, b) => {
                    let x = r[a as usize];
                    let y = r[b as usize];
                    r[d as usize] = (x & 0x7FFF_FFFF_FFFF_FFFF) | (y & 0x8000_0000_0000_0000);
                }

                Instr::SimdUn { op, d, s } => simd::un(op, r, d, s),
                Instr::SimdBin { op, d, a, b } => simd::bin(op, r, d, a, b),
                Instr::SimdTer { op, base: b } => simd::ter(op, r, b),
                Instr::SimdLoad { op, d, a, off } => {
                    let ea = (r[a as usize] as u32 as usize) + off as usize;
                    match simd::load(op, mem, ea) {
                        Some(v) => set_v128(r, d, v),
                        None => trap!(Trap::MemoryOutOfBounds),
                    }
                }
                Instr::SimdStore { a, v, off } => {
                    let x = v128(r, v);
                    store!(a, off, x.to_le_bytes())
                }
                Instr::SimdLoadLane {
                    op,
                    base: b,
                    off,
                    lane,
                } => {
                    let ea = (r[b as usize] as u32 as usize) + off as usize;
                    let v = v128(r, b + 1);
                    match simd::load_lane(op, mem, ea, v, lane) {
                        Some(x) => set_v128(r, b, x),
                        None => trap!(Trap::MemoryOutOfBounds),
                    }
                }
                Instr::SimdStoreLane {
                    op,
                    base: b,
                    off,
                    lane,
                } => {
                    let ea = (r[b as usize] as u32 as usize) + off as usize;
                    let v = v128(r, b + 1);
                    if !simd::store_lane(op, mem, ea, v, lane) {
                        trap!(Trap::MemoryOutOfBounds);
                    }
                }
                Instr::SimdExtract { op, d, s, lane } => simd::extract(op, r, d, s, lane),
                Instr::SimdReplace { op, d, a, b, lane } => simd::replace(op, r, d, a, b, lane),
                Instr::SimdShuffle { d, a, b, imm } => {
                    let x = v128(r, a).to_le_bytes();
                    let y = v128(r, b).to_le_bytes();
                    let m = &f.shuffles[imm as usize];
                    let mut o = [0u8; 16];
                    for k in 0..16 {
                        let l = m[k] as usize;
                        o[k] = if l < 16 { x[l] } else { y[l - 16] };
                    }
                    set_v128(r, d, u128::from_le_bytes(o));
                }

                Instr::Throw { tag, base: b } => {
                    let t = &inst.tags[tag as usize];
                    let n = t.ty.param_slots() as usize;
                    let payload: Rc<[u64]> = r[b as usize..b as usize + n].into();
                    let exn = store.alloc_exn(Exn {
                        tag: t.addr,
                        payload,
                    });
                    exit!(Exit::Throw(exn))
                }
                Instr::ThrowRef { s } | Instr::Rethrow { s } => {
                    let exn = r[s as usize];
                    if exn == 0 {
                        trap!(Trap::NullReference);
                    }
                    exit!(Exit::Throw(exn))
                }
            }
        }
    }
}
