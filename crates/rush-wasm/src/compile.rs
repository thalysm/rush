//! Validador e compilador de funções: um passe só sobre os [`Op`]
//! decodificados, conferindo os tipos como manda a especificação (pilha de
//! tipos, quadros de controle, código inalcançável polimórfico) e emitindo a
//! forma interna de [`crate::ir`].
//!
//! A pilha de operandos do validador é também a do compilador: cada entrada
//! sabe seu slot natural (`nat`) e, se ainda não foi materializada, de qual
//! slot de local ou constante é apelido (`alias`). Apelidos viram cópias só
//! quando preciso: antes de um `local.set` no mesmo local, na entrada de
//! blocos, antes de chamadas e em desvios que levam valores.

use std::collections::{HashMap, HashSet};

use crate::ir::{self, BrEntry, Cmp, Compiled, Handler, HandlerCatch, Instr};
use crate::module::{Catch, Imm, MemArg, Module, Op, FC, FD};
use crate::types::*;
use crate::Error;

const NONE: u32 = u32::MAX;
/// Teto de constantes distintas guardadas no quadro (as demais viram
/// instruções `Const`).
const MAX_CONSTS: usize = 1024;

#[derive(Clone, Copy, Debug)]
struct Opnd {
    /// `None`: tipo desconhecido (vindo de código inalcançável).
    ty: Option<ValType>,
    nat: u32,
    alias: u32,
}

impl Opnd {
    #[inline]
    fn slot(&self) -> u32 {
        if self.alias != NONE {
            self.alias
        } else {
            self.nat
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Func,
    Block,
    Loop,
    If,
    Else,
    TryTable,
    Try,
    Catch,
}

#[derive(Clone, Copy, Debug)]
enum Fixup {
    /// Campo de alvo da instrução de índice dado.
    Instr(usize),
    /// Entrada de `br_table`.
    Table(usize),
    /// Captura de tratador (`handler`, `catch`).
    Catch(usize, usize),
}

struct Ctrl {
    kind: Kind,
    params: Vec<ValType>,
    results: Vec<ValType>,
    /// Tamanho da pilha de operandos na entrada (sem os parâmetros).
    height: usize,
    /// Slot do primeiro parâmetro/resultado.
    slot: u32,
    unreachable: bool,
    /// O bloco começou em código morto: nada nele é emitido.
    dead_entry: bool,
    start_pc: u32,
    fixups: Vec<Fixup>,
    else_fixup: Option<usize>,
    /// Tratador do `try_table`/`try`.
    handler: Option<usize>,
    /// `try` legado: slot onde a exceção capturada fica (para `rethrow`).
    exn_slot: u32,
}

impl Ctrl {
    fn label_types(&self) -> &[ValType] {
        if self.kind == Kind::Loop {
            &self.params
        } else {
            &self.results
        }
    }
}

/// Informação do módulo usada na validação das funções.
pub(crate) struct Env<'m> {
    pub m: &'m Module,
    /// Funções que podem aparecer em `ref.func` (declaradas fora dos
    /// corpos: elementos, exportações, inicializadores).
    pub refs: HashSet<u32>,
}

fn invalid<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error::invalid(msg))
}

pub(crate) fn block_sig(m: &Module, bt: BlockType) -> Result<(Vec<ValType>, Vec<ValType>), Error> {
    Ok(match bt {
        BlockType::Empty => (vec![], vec![]),
        BlockType::Value(t) => (vec![], vec![t]),
        BlockType::Func(i) => match m.types.get(i as usize) {
            Some(f) => (f.params.clone(), f.results.clone()),
            None => return invalid("unknown type"),
        },
    })
}

struct Compiler<'a, 'm> {
    env: &'a Env<'m>,
    locals: Vec<ValType>,
    /// Slot de cada local.
    local_slot: Vec<u32>,
    stack: Vec<Opnd>,
    ctrls: Vec<Ctrl>,
    code: Vec<Instr>,
    /// Slot do topo (próximo `nat`).
    base: u32,
    max_slot: u32,
    /// Índice da última instrução que escreveu só no `nat` do topo e pode
    /// ter o destino trocado.
    last: Option<usize>,
    consts: HashMap<u64, u32>,
    consts128: HashMap<u128, u32>,
    const_vals: Vec<u64>,
    const_base: u32,
    br_tables: Vec<BrEntry>,
    shuffles: Vec<[u8; 16]>,
    handlers: Vec<Handler>,
    exn_slots: u32,
    next_exn_slot: u32,
    results: Vec<ValType>,
}

pub(crate) fn compile_func(
    env: &Env,
    func_index: u32,
    type_index: u32,
    locals: &[ValType],
    ops: &[Op],
) -> Result<Compiled, Error> {
    let m = env.m;
    let Some(ft) = m.types.get(type_index as usize) else {
        return invalid("unknown type");
    };
    let _ = func_index;
    let mut all = ft.params.clone();
    all.extend_from_slice(locals);
    let mut local_slot = Vec::with_capacity(all.len());
    let mut s = 0u32;
    for t in &all {
        local_slot.push(s);
        s += t.slots();
    }
    let n_locals = s;
    let n_params = ft.param_slots();

    // Pré-varredura: constantes distintas e `try` legados.
    let mut c = Compiler {
        env,
        locals: all,
        local_slot,
        stack: Vec::new(),
        ctrls: Vec::new(),
        code: Vec::with_capacity(ops.len()),
        base: 0,
        max_slot: 0,
        last: None,
        consts: HashMap::new(),
        consts128: HashMap::new(),
        const_vals: Vec::new(),
        const_base: n_locals,
        br_tables: Vec::new(),
        shuffles: Vec::new(),
        handlers: Vec::new(),
        exn_slots: 0,
        next_exn_slot: 0,
        results: ft.results.clone(),
    };
    for op in ops {
        match (&op.code, &op.imm) {
            (0x41, Imm::I32(v)) => c.intern(*v as u32 as u64),
            (0x42, Imm::I64(v)) => c.intern(*v as u64),
            (0x43, Imm::F32(v)) => c.intern(*v as u64),
            (0x44, Imm::F64(v)) => c.intern(*v),
            (0xD0, _) => c.intern(0),
            (code, Imm::V128(v)) if *code == FD + 12 => c.intern128(*v),
            (0x06, _) => c.exn_slots += 1,
            _ => {}
        }
    }
    let n_consts = c.const_vals.len() as u32;
    c.base = n_locals + n_consts + c.exn_slots;
    c.next_exn_slot = n_locals + n_consts;
    c.max_slot = c.base;
    let rs = ft.results.clone();
    c.ctrls.push(Ctrl {
        kind: Kind::Func,
        params: vec![],
        results: rs,
        height: 0,
        slot: c.base,
        unreachable: false,
        dead_entry: false,
        start_pc: 0,
        fixups: vec![],
        else_fixup: None,
        handler: None,
        exn_slot: NONE,
    });
    for (i, op) in ops.iter().enumerate() {
        if c.ctrls.is_empty() {
            return invalid("operators remaining after end of function");
        }
        c.op(op)
            .map_err(|e| e.context(format!("in function body at op {i}")))?;
    }
    if !c.ctrls.is_empty() {
        return invalid("unexpected end: function body not closed");
    }
    // Os tratadores são achados do fim para o começo: os de dentro têm de
    // vir depois. Os `try_table` são criados na abertura (fora antes de
    // dentro), então a ordem já está certa.
    Ok(Compiled {
        code: c.code,
        n_params,
        n_locals,
        consts: c.const_vals,
        frame_size: c.max_slot + 4,
        br_tables: c.br_tables,
        shuffles: c.shuffles,
        handlers: c.handlers,
        n_results: ft.result_slots(),
    })
}

impl<'a, 'm> Compiler<'a, 'm> {
    fn intern(&mut self, v: u64) {
        if self.consts.contains_key(&v) || self.const_vals.len() >= MAX_CONSTS {
            return;
        }
        let s = self.const_base + self.const_vals.len() as u32;
        self.consts.insert(v, s);
        self.const_vals.push(v);
    }

    fn intern128(&mut self, v: u128) {
        if self.consts128.contains_key(&v) || self.const_vals.len() + 1 >= MAX_CONSTS {
            return;
        }
        let s = self.const_base + self.const_vals.len() as u32;
        self.consts128.insert(v, s);
        self.const_vals.push(v as u64);
        self.const_vals.push((v >> 64) as u64);
    }

    // ------------------------------------------------------------ emissão

    #[inline]
    fn dead(&self) -> bool {
        let c = self.ctrls.last().unwrap();
        c.unreachable || c.dead_entry
    }

    fn pc(&self) -> u32 {
        self.code.len() as u32
    }

    fn emit(&mut self, i: Instr) -> usize {
        self.last = None;
        if self.dead() {
            return usize::MAX;
        }
        self.code.push(i);
        self.code.len() - 1
    }

    /// Emite uma instrução que escreve só no `nat` do topo que vai ser
    /// empilhado (candidata a ter o destino trocado por `local.set`).
    fn emit_producer(&mut self, i: Instr) {
        let at = self.emit(i);
        if at != usize::MAX {
            self.last = Some(at);
        }
    }

    // ------------------------------------------------------------ pilha

    fn top_slot(&self) -> u32 {
        match self.stack.last() {
            Some(o) => o.nat + o.ty.map_or(1, |t| t.slots()),
            None => self.ctrls.last().map_or(self.base, |c| c.slot),
        }
    }

    fn push_ty(&mut self, ty: Option<ValType>) -> u32 {
        let nat = self.top_slot();
        let end = nat + ty.map_or(1, |t| t.slots());
        if end > self.max_slot {
            self.max_slot = end;
        }
        self.stack.push(Opnd {
            ty,
            nat,
            alias: NONE,
        });
        nat
    }

    fn push(&mut self, ty: ValType) -> u32 {
        self.push_ty(Some(ty))
    }

    fn push_alias(&mut self, ty: ValType, alias: u32) {
        let nat = self.push(ty);
        let _ = nat;
        self.stack.last_mut().unwrap().alias = alias;
    }

    fn pop_any(&mut self) -> Result<Opnd, Error> {
        let c = self.ctrls.last().unwrap();
        if self.stack.len() == c.height {
            if c.unreachable {
                return Ok(Opnd {
                    ty: None,
                    nat: self.top_slot(),
                    alias: NONE,
                });
            }
            return invalid("type mismatch: operand stack underflow");
        }
        Ok(self.stack.pop().unwrap())
    }

    fn pop(&mut self, want: ValType) -> Result<Opnd, Error> {
        let o = self.pop_any()?;
        match o.ty {
            Some(t) if t != want => invalid(format!("type mismatch: expected {want}, found {t}")),
            _ => Ok(o),
        }
    }

    /// Confere (sem tirar) que o topo tem os tipos dados.
    fn check_top(&mut self, types: &[ValType]) -> Result<(), Error> {
        self.check_top_as(types, true)
    }

    /// Confere o topo contra `types` sem consumir. Com `retype`, as de
    /// baixo (tipo desconhecido, em código inalcançável) viram o tipo
    /// esperado (como `br_if`, que devolve os tipos do rótulo); sem, ficam
    /// desconhecidas (como `br_table`, que devolve o que tirou).
    fn check_top_as(&mut self, types: &[ValType], retype: bool) -> Result<(), Error> {
        let mut popped = Vec::with_capacity(types.len());
        let mut res = Ok(());
        for &t in types.iter().rev() {
            match self.pop(t) {
                Ok(o) => popped.push(o),
                Err(e) => {
                    res = Err(e);
                    break;
                }
            }
        }
        let n = popped.len();
        for (k, mut o) in popped.into_iter().rev().enumerate() {
            if retype && o.ty.is_none() {
                o.ty = Some(types[types.len() - n + k]);
            }
            let nat = self.top_slot();
            if o.alias == NONE && o.nat != nat {
                o.nat = nat;
            }
            o.nat = nat;
            self.stack.push(o);
        }
        res
    }

    fn materialize(&mut self, i: usize) {
        let o = self.stack[i];
        if o.alias == NONE {
            return;
        }
        if !self.dead() {
            let ins = if o.ty == Some(ValType::V128) {
                Instr::Copy2 {
                    d: o.nat,
                    s: o.alias,
                }
            } else {
                Instr::Copy {
                    d: o.nat,
                    s: o.alias,
                }
            };
            self.code.push(ins);
        }
        self.last = None;
        self.stack[i].alias = NONE;
    }

    fn flush_from(&mut self, from: usize) {
        for i in from..self.stack.len() {
            self.materialize(i);
        }
    }

    fn flush_all(&mut self) {
        self.flush_from(0);
    }

    /// Materializa os `n` do topo.
    fn flush_top(&mut self, n: usize) {
        let from = self.stack.len().saturating_sub(n);
        self.flush_from(from);
    }

    fn set_unreachable(&mut self) {
        let c = self.ctrls.last_mut().unwrap();
        c.unreachable = true;
        let h = c.height;
        self.stack.truncate(h);
        self.last = None;
    }

    // ------------------------------------------------------------ desvios

    fn label(&self, depth: u32) -> Result<usize, Error> {
        let n = self.ctrls.len();
        if depth as usize >= n {
            return invalid("unknown label");
        }
        Ok(n - 1 - depth as usize)
    }

    fn label_slot(&self, idx: usize) -> u32 {
        self.ctrls[idx].slot
    }

    /// Emite as cópias dos valores do topo para os slots do rótulo.
    fn emit_moves(&mut self, idx: usize) {
        let types = self.ctrls[idx].label_types().to_vec();
        let n = types.len();
        if n == 0 || self.dead() {
            return;
        }
        let mut dst = self.label_slot(idx);
        let first = self.stack.len() - n;
        for k in 0..n {
            let o = self.stack[first + k];
            let src = o.slot();
            let t = types[k];
            if src != dst {
                let ins = if t == ValType::V128 {
                    Instr::Copy2 { d: dst, s: src }
                } else {
                    Instr::Copy { d: dst, s: src }
                };
                self.code.push(ins);
            }
            dst += t.slots();
        }
        self.last = None;
    }

    fn needs_moves(&self, idx: usize) -> bool {
        let types = self.ctrls[idx].label_types();
        let n = types.len();
        if n == 0 {
            return false;
        }
        let mut dst = self.label_slot(idx);
        let first = self.stack.len() - n;
        for (k, t) in types.iter().enumerate() {
            if self.stack[first + k].slot() != dst {
                return true;
            }
            dst += t.slots();
        }
        false
    }

    /// Desvio incondicional para o rótulo (com fixup se for para frente).
    fn emit_jump(&mut self, idx: usize) {
        if self.dead() {
            return;
        }
        if self.ctrls[idx].kind == Kind::Loop {
            let t = self.ctrls[idx].start_pc;
            self.emit(Instr::Br { t });
        } else {
            let at = self.emit(Instr::Br { t: 0 });
            self.ctrls[idx].fixups.push(Fixup::Instr(at));
        }
    }

    /// Instrução de desvio condicional já emitida em `at` aponta para `idx`.
    fn link(&mut self, at: usize, idx: usize) {
        if at == usize::MAX {
            return;
        }
        if self.ctrls[idx].kind == Kind::Loop {
            let t = self.ctrls[idx].start_pc;
            set_target(&mut self.code[at], t);
        } else {
            self.ctrls[idx].fixups.push(Fixup::Instr(at));
        }
    }

    /// Desvio condicional pelo valor `c` (já tirado da pilha): `negate`
    /// desvia quando é zero. Tenta dobrar a comparação recém-emitida.
    fn emit_cond(&mut self, c: Opnd, negate: bool) -> usize {
        if self.dead() {
            return usize::MAX;
        }
        if let (Some(at), true) = (self.last, c.alias == NONE) {
            if at + 1 == self.code.len() {
                let fused = match self.code[at] {
                    ref i if ir_dst(i) == Some(c.nat) => fuse_cmp(i, negate),
                    _ => None,
                };
                if let Some(f) = fused {
                    self.code[at] = f;
                    self.last = None;
                    return at;
                }
            }
        }
        let s = c.slot();
        if negate {
            self.emit(Instr::BrIfEqz { c: s, t: 0 })
        } else {
            self.emit(Instr::BrIfNez { c: s, t: 0 })
        }
    }

    fn patch(&mut self, f: Fixup, pc: u32) {
        match f {
            Fixup::Instr(at) => {
                if at != usize::MAX {
                    set_target(&mut self.code[at], pc);
                }
            }
            Fixup::Table(at) => self.br_tables[at].pc = pc,
            Fixup::Catch(h, k) => self.handlers[h].catches[k].pc = pc,
        }
    }

    // ------------------------------------------------------------ blocos

    fn open(&mut self, kind: Kind, bt: BlockType) -> Result<(), Error> {
        let (params, results) = block_sig(self.env.m, bt)?;
        self.check_top(&params)?;
        self.flush_all();
        self.last = None;
        let height = self.stack.len() - params.len();
        let slot = if params.is_empty() {
            self.top_slot()
        } else {
            self.stack[height].nat
        };
        let dead = self.dead();
        self.ctrls.push(Ctrl {
            kind,
            params,
            results,
            height,
            slot,
            unreachable: false,
            dead_entry: dead,
            start_pc: self.pc(),
            fixups: vec![],
            else_fixup: None,
            handler: None,
            exn_slot: NONE,
        });
        Ok(())
    }

    /// Confere a pilha no fim de um bloco e materializa os resultados.
    fn close_check(&mut self) -> Result<(), Error> {
        let c = self.ctrls.last().unwrap();
        let results = c.results.clone();
        let h = c.height;
        self.check_top(&results)?;
        if self.stack.len() != h + results.len() {
            return invalid("type mismatch: values remaining on stack at end of block");
        }
        self.flush_from(h);
        Ok(())
    }

    fn end(&mut self) -> Result<(), Error> {
        let kind = self.ctrls.last().unwrap().kind;
        if kind == Kind::Func {
            self.close_check()?;
            // Os resultados (do fim e dos desvios para o rótulo da função)
            // estão a partir do slot do rótulo.
            let c = self.ctrls.pop().unwrap();
            if !c.fixups.is_empty() || !(c.unreachable || c.dead_entry) {
                let s = c.slot;
                let n: u32 = c.results.iter().map(|t| t.slots()).sum();
                let pc = self.pc();
                self.code.push(match n {
                    0 => Instr::Return0,
                    1 => Instr::Return1 { s },
                    _ => Instr::ReturnN { s, n },
                });
                self.ctrls.push(c);
                let fixups = std::mem::take(&mut self.ctrls.last_mut().unwrap().fixups);
                for f in fixups {
                    self.patch(f, pc);
                }
                self.ctrls.pop();
            }
            return Ok(());
        }
        if kind == Kind::If {
            let c = self.ctrls.last().unwrap();
            if c.params != c.results {
                return invalid("type mismatch: if without else must have matching types");
            }
        }
        self.close_check()?;
        let c = self.ctrls.pop().unwrap();
        let pc = self.pc();
        if let Some(at) = c.else_fixup {
            self.patch(Fixup::Instr(at), pc);
        }
        if let Some(h) = c.handler {
            if self.handlers[h].end == 0 {
                self.handlers[h].end = pc;
            }
        }
        for f in c.fixups {
            self.patch(f, pc);
        }
        self.stack.truncate(c.height);
        for t in c.results {
            self.push(t);
        }
        self.last = None;
        Ok(())
    }

    fn emit_return(&mut self) {
        if self.dead() {
            return;
        }
        let n = self.results.len();
        let slots: u32 = self.results.iter().map(|t| t.slots()).sum();
        if n == 0 {
            self.emit(Instr::Return0);
        } else if n == 1 {
            let o = *self.stack.last().unwrap();
            if slots == 1 {
                self.emit(Instr::Return1 { s: o.slot() });
            } else {
                self.emit(Instr::ReturnN {
                    s: o.slot(),
                    n: slots,
                });
            }
        } else {
            self.flush_top(n);
            let first = self.stack[self.stack.len() - n].nat;
            self.emit(Instr::ReturnN { s: first, n: slots });
        }
    }

    // ------------------------------------------------------------ módulo

    fn func_type(&self, f: u32) -> Result<FuncType, Error> {
        match self.env.m.func_type_index(f) {
            Some(t) => match self.env.m.types.get(t as usize) {
                Some(ft) => Ok(ft.clone()),
                None => invalid("unknown type"),
            },
            None => invalid(format!("unknown function {f}")),
        }
    }

    fn type_at(&self, t: u32) -> Result<FuncType, Error> {
        match self.env.m.types.get(t as usize) {
            Some(ft) => Ok(ft.clone()),
            None => invalid("unknown type"),
        }
    }

    fn table(&self, t: u32) -> Result<TableType, Error> {
        match self.env.m.table_type(t) {
            Some(tt) => Ok(tt),
            None => invalid(format!("unknown table {t}")),
        }
    }

    fn check_mem(&self, mem: u32) -> Result<(), Error> {
        if mem >= self.env.m.total_mems() {
            return invalid(format!("unknown memory {mem}"));
        }
        if mem != 0 {
            return invalid("multiple memories are not supported");
        }
        Ok(())
    }

    fn memarg(&self, a: &MemArg, natural: u32) -> Result<u32, Error> {
        self.check_mem(a.mem)?;
        if a.align > natural {
            return invalid("alignment must not be larger than natural");
        }
        if a.offset > u32::MAX as u64 {
            return invalid("offset out of range");
        }
        Ok(a.offset as u32)
    }

    fn check_data(&self, i: u32) -> Result<(), Error> {
        match self.env.m.data_count {
            Some(n) if i < n => Ok(()),
            Some(_) => invalid(format!("unknown data segment {i}")),
            None => invalid("data count section required"),
        }
    }

    fn check_elem(&self, i: u32) -> Result<ValType, Error> {
        match self.env.m.elems.get(i as usize) {
            Some(e) => Ok(e.ty),
            None => invalid(format!("unknown elem segment {i}")),
        }
    }

    // ------------------------------------------------------------ chamadas

    /// Tira os argumentos, materializa e devolve o slot base.
    fn call_args(&mut self, params: &[ValType]) -> Result<u32, Error> {
        self.check_top(params)?;
        self.flush_top(params.len());
        let base = if params.is_empty() {
            self.top_slot()
        } else {
            self.stack[self.stack.len() - params.len()].nat
        };
        for &t in params.iter().rev() {
            self.pop(t)?;
        }
        Ok(base)
    }

    fn push_results(&mut self, results: &[ValType]) {
        for &t in results {
            self.push(t);
        }
        // O quadro do chamado precisa de espaço: o interpretador confere
        // na entrada. Resultados ficam a partir da base.
    }

    // ------------------------------------------------------------ operações

    fn op(&mut self, op: &Op) -> Result<(), Error> {
        let code = op.code;
        if let Some((a, r, ctor)) = ir::binop(code) {
            let b = self.pop(a)?;
            let x = self.pop(a)?;
            let d = x.nat;
            let (sa, sb) = (x.slot(), b.slot());
            let _ = self.push(r);
            self.emit_producer(ctor(d, sa, sb));
            return Ok(());
        }
        if let Some((a, r, ctor)) = ir::unop(code) {
            let x = self.pop(a)?;
            let d = x.nat;
            let s = x.slot();
            let _ = self.push(r);
            self.emit_producer(ctor(d, s));
            return Ok(());
        }
        match code {
            0x00 => {
                self.emit(Instr::Unreachable);
                self.set_unreachable();
            }
            0x01 => {}
            0x02 => {
                let Imm::Block(bt) = op.imm else {
                    unreachable!()
                };
                self.open(Kind::Block, bt)?;
            }
            0x03 => {
                let Imm::Block(bt) = op.imm else {
                    unreachable!()
                };
                self.open(Kind::Loop, bt)?;
            }
            0x04 => {
                let Imm::Block(bt) = op.imm else {
                    unreachable!()
                };
                let c = self.pop(ValType::I32)?;
                // Materializa antes do desvio (vale nos dois caminhos);
                // a condição já saiu da pilha e não é tocada pelas cópias.
                let (params, _) = block_sig(self.env.m, bt)?;
                self.check_top(&params)?;
                let had_last = self.last;
                self.flush_all();
                if self.last.is_none()
                    && had_last.is_some()
                    && self.code.len() == had_last.unwrap() + 1
                {
                    self.last = had_last;
                }
                let at = self.emit_cond(c, true);
                self.open(Kind::If, bt)?;
                self.ctrls.last_mut().unwrap().else_fixup = Some(at);
            }
            0x05 => {
                let c = self.ctrls.last().unwrap();
                if c.kind != Kind::If {
                    return invalid("else without if");
                }
                self.close_check()?;
                let idx = self.ctrls.len() - 1;
                self.emit_jump(idx);
                let pc = self.pc();
                let c = self.ctrls.last_mut().unwrap();
                c.kind = Kind::Else;
                c.unreachable = false;
                let ef = c.else_fixup.take();
                let h = c.height;
                let params = c.params.clone();
                if let Some(at) = ef {
                    self.patch(Fixup::Instr(at), pc);
                }
                self.stack.truncate(h);
                for t in params {
                    self.push(t);
                }
                self.last = None;
            }
            0x0B => self.end()?,
            0x0C => {
                let Imm::Idx(l) = op.imm else { unreachable!() };
                let idx = self.label(l)?;
                let types = self.ctrls[idx].label_types().to_vec();
                self.check_top(&types)?;
                self.emit_moves(idx);
                self.emit_jump(idx);
                self.set_unreachable();
            }
            0x0D => {
                let Imm::Idx(l) = op.imm else { unreachable!() };
                let c = self.pop(ValType::I32)?;
                let idx = self.label(l)?;
                let types = self.ctrls[idx].label_types().to_vec();
                self.check_top(&types)?;
                if !self.needs_moves(idx) || self.dead() {
                    let at = self.emit_cond(c, false);
                    self.link(at, idx);
                } else {
                    let skip = self.emit_cond(c, true);
                    self.emit_moves(idx);
                    self.emit_jump(idx);
                    let pc = self.pc();
                    self.patch(Fixup::Instr(skip), pc);
                }
                self.last = None;
            }
            0x0E => {
                let Imm::BrTable(ref ls) = op.imm else {
                    unreachable!()
                };
                let i = self.pop(ValType::I32)?;
                let default = *ls.last().unwrap();
                let di = self.label(default)?;
                let arity = self.ctrls[di].label_types().len();
                for &l in ls.iter() {
                    let idx = self.label(l)?;
                    let types = self.ctrls[idx].label_types().to_vec();
                    if types.len() != arity {
                        return invalid("type mismatch: br_table targets have different arity");
                    }
                    self.check_top_as(&types, false)?;
                }
                self.flush_top(arity);
                let src = if arity == 0 {
                    0
                } else {
                    self.stack[self.stack.len() - arity].nat
                };
                let n: u32 = self.ctrls[di].label_types().iter().map(|t| t.slots()).sum();
                if !self.dead() {
                    let start = self.br_tables.len() as u32;
                    for &l in ls.iter() {
                        let idx = self.label(l)?;
                        let dst = self.label_slot(idx);
                        let e = BrEntry {
                            pc: 0,
                            dst,
                            src,
                            n: if dst == src { 0 } else { n },
                        };
                        let at = self.br_tables.len();
                        self.br_tables.push(e);
                        if self.ctrls[idx].kind == Kind::Loop {
                            self.br_tables[at].pc = self.ctrls[idx].start_pc;
                        } else {
                            self.ctrls[idx].fixups.push(Fixup::Table(at));
                        }
                    }
                    self.emit(Instr::BrTable {
                        s: i.slot(),
                        start,
                        len: ls.len() as u32,
                    });
                }
                self.set_unreachable();
            }
            0x0F => {
                let r = self.results.clone();
                self.check_top(&r)?;
                self.emit_return();
                self.set_unreachable();
            }
            0x10 | 0x12 => {
                let Imm::Idx(f) = op.imm else { unreachable!() };
                let ft = self.func_type(f)?;
                if code == 0x12 && ft.results != self.results {
                    return invalid("type mismatch: return_call result types");
                }
                let base = self.call_args(&ft.params)?;
                let imp = f < self.env.m.n_func_imports;
                let def = f.wrapping_sub(self.env.m.n_func_imports);
                let ins = match (code, imp) {
                    (0x10, true) => Instr::CallImport { f, base },
                    (0x10, false) => Instr::Call { f: def, base },
                    (_, true) => Instr::ReturnCallImport { f, base },
                    (_, false) => Instr::ReturnCall { f: def, base },
                };
                self.emit(ins);
                if code == 0x10 {
                    self.push_results(&ft.results);
                } else {
                    self.set_unreachable();
                }
            }
            0x11 | 0x13 => {
                let Imm::Idx2(ty, table) = op.imm else {
                    unreachable!()
                };
                let tt = self.table(table)?;
                if tt.elem != ValType::FuncRef {
                    return invalid("type mismatch: call_indirect on non-funcref table");
                }
                let ft = self.type_at(ty)?;
                if code == 0x13 && ft.results != self.results {
                    return invalid("type mismatch: return_call_indirect result types");
                }
                let i = self.pop(ValType::I32)?;
                let base = self.call_args(&ft.params)?;
                let is = i.slot();
                if code == 0x11 {
                    self.emit(Instr::CallIndirect {
                        ty,
                        table,
                        i: is,
                        base,
                    });
                    self.push_results(&ft.results);
                } else {
                    self.emit(Instr::ReturnCallIndirect {
                        ty,
                        table,
                        i: is,
                        base,
                    });
                    self.set_unreachable();
                }
            }
            0x1A => {
                self.pop_any()?;
                self.last = None;
            }
            0x1B | 0x1C => {
                let c = self.pop(ValType::I32)?;
                let explicit = match &op.imm {
                    Imm::SelectT(ts) => {
                        if ts.len() != 1 {
                            return invalid("invalid result arity");
                        }
                        Some(ts[0])
                    }
                    _ => None,
                };
                let (b, a) = match explicit {
                    Some(t) => (self.pop(t)?, self.pop(t)?),
                    None => {
                        let b = self.pop_any()?;
                        let a = self.pop_any()?;
                        for t in [a.ty, b.ty].into_iter().flatten() {
                            if t.is_ref() {
                                return invalid("type mismatch: select without type on references");
                            }
                        }
                        if let (Some(x), Some(y)) = (a.ty, b.ty) {
                            if x != y {
                                return invalid("type mismatch: select operands");
                            }
                        }
                        (b, a)
                    }
                };
                let ty = explicit.or(a.ty).or(b.ty);
                let d = a.nat;
                let nat = self.push_ty(ty);
                let _ = d;
                let ins = if ty == Some(ValType::V128) {
                    Instr::Select2 {
                        d: nat,
                        a: a.slot(),
                        b: b.slot(),
                        c: c.slot(),
                    }
                } else {
                    Instr::Select {
                        d: nat,
                        a: a.slot(),
                        b: b.slot(),
                        c: c.slot(),
                    }
                };
                self.emit_producer(ins);
            }
            0x20 => {
                let Imm::Idx(x) = op.imm else { unreachable!() };
                let Some(&t) = self.locals.get(x as usize) else {
                    return invalid(format!("unknown local {x}"));
                };
                let s = self.local_slot[x as usize];
                self.push_alias(t, s);
                self.last = None;
            }
            0x21 | 0x22 => {
                let Imm::Idx(x) = op.imm else { unreachable!() };
                let Some(&t) = self.locals.get(x as usize) else {
                    return invalid(format!("unknown local {x}"));
                };
                let ls = self.local_slot[x as usize];
                // O valor a gravar fica no topo; apelidos do local abaixo
                // dele precisam ser materializados antes.
                let v = self.pop(t)?;
                let last = self.last;
                let mut copied = false;
                for i in 0..self.stack.len() {
                    if self.stack[i].alias == ls {
                        self.materialize(i);
                        copied = true;
                    }
                }
                if !self.dead() {
                    let retarget = !copied
                        && v.alias == NONE
                        && last.is_some_and(|at| {
                            at + 1 == self.code.len() && ir_dst(&self.code[at]) == Some(v.nat)
                        });
                    if retarget {
                        let at = last.unwrap();
                        set_dst(&mut self.code[at], ls);
                    } else if v.slot() != ls {
                        let ins = if t == ValType::V128 {
                            Instr::Copy2 { d: ls, s: v.slot() }
                        } else {
                            Instr::Copy { d: ls, s: v.slot() }
                        };
                        self.code.push(ins);
                    }
                }
                self.last = None;
                if code == 0x22 {
                    self.push_alias(t, ls);
                }
            }
            0x23 => {
                let Imm::Idx(g) = op.imm else { unreachable!() };
                let Some(gt) = self.env.m.global_type(g) else {
                    return invalid(format!("unknown global {g}"));
                };
                let d = self.push(gt.ty);
                if gt.ty == ValType::V128 {
                    self.emit_producer(Instr::GlobalGet2 { d, g });
                } else {
                    self.emit_producer(Instr::GlobalGet { d, g });
                }
            }
            0x24 => {
                let Imm::Idx(g) = op.imm else { unreachable!() };
                let Some(gt) = self.env.m.global_type(g) else {
                    return invalid(format!("unknown global {g}"));
                };
                if !gt.mutable {
                    return invalid("global is immutable");
                }
                let v = self.pop(gt.ty)?;
                if gt.ty == ValType::V128 {
                    self.emit(Instr::GlobalSet2 { g, s: v.slot() });
                } else {
                    self.emit(Instr::GlobalSet { g, s: v.slot() });
                }
            }
            0x25 => {
                let Imm::Idx(t) = op.imm else { unreachable!() };
                let tt = self.table(t)?;
                let i = self.pop(ValType::I32)?;
                let d = self.push(tt.elem);
                self.emit_producer(Instr::TableGet {
                    table: t,
                    d,
                    i: i.slot(),
                });
                let _ = i;
            }
            0x26 => {
                let Imm::Idx(t) = op.imm else { unreachable!() };
                let tt = self.table(t)?;
                let v = self.pop(tt.elem)?;
                let i = self.pop(ValType::I32)?;
                self.emit(Instr::TableSet {
                    table: t,
                    i: i.slot(),
                    v: v.slot(),
                });
            }
            0x28..=0x35 => {
                let Imm::Mem(ref a) = op.imm else {
                    unreachable!()
                };
                let (natural, ty, mk): (u32, ValType, crate::ir::MkBin) = match code {
                    0x28 => (2, ValType::I32, Instr::Load32U),
                    0x29 => (3, ValType::I64, Instr::Load64),
                    0x2A => (2, ValType::F32, Instr::Load32U),
                    0x2B => (3, ValType::F64, Instr::Load64),
                    0x2C => (0, ValType::I32, Instr::Load8S),
                    0x2D => (0, ValType::I32, Instr::Load8U),
                    0x2E => (1, ValType::I32, Instr::Load16S),
                    0x2F => (1, ValType::I32, Instr::Load16U),
                    0x30 => (0, ValType::I64, Instr::Load8S),
                    0x31 => (0, ValType::I64, Instr::Load8U),
                    0x32 => (1, ValType::I64, Instr::Load16S),
                    0x33 => (1, ValType::I64, Instr::Load16U),
                    0x34 => (2, ValType::I64, Instr::Load32S),
                    _ => (2, ValType::I64, Instr::Load32U),
                };
                let off = self.memarg(a, natural)?;
                let addr = self.pop(ValType::I32)?;
                let d = self.push(ty);
                self.emit_producer(mk(d, addr.slot(), off));
            }
            0x36..=0x3E => {
                let Imm::Mem(ref a) = op.imm else {
                    unreachable!()
                };
                let (natural, ty, mk): (u32, ValType, crate::ir::MkBin) = match code {
                    0x36 => (2, ValType::I32, Instr::Store32),
                    0x37 => (3, ValType::I64, Instr::Store64),
                    0x38 => (2, ValType::F32, Instr::Store32),
                    0x39 => (3, ValType::F64, Instr::Store64),
                    0x3A => (0, ValType::I32, Instr::Store8),
                    0x3B => (1, ValType::I32, Instr::Store16),
                    0x3C => (0, ValType::I64, Instr::Store8),
                    0x3D => (1, ValType::I64, Instr::Store16),
                    _ => (2, ValType::I64, Instr::Store32),
                };
                let off = self.memarg(a, natural)?;
                let v = self.pop(ty)?;
                let addr = self.pop(ValType::I32)?;
                self.emit(mk(addr.slot(), v.slot(), off));
            }
            0x3F => {
                let Imm::Idx(mem) = op.imm else {
                    unreachable!()
                };
                self.check_mem(mem)?;
                let d = self.push(ValType::I32);
                self.emit_producer(Instr::MemorySize { d });
            }
            0x40 => {
                let Imm::Idx(mem) = op.imm else {
                    unreachable!()
                };
                self.check_mem(mem)?;
                let n = self.pop(ValType::I32)?;
                let d = self.push(ValType::I32);
                self.emit_producer(Instr::MemoryGrow { d, s: n.slot() });
            }
            0x41..=0x44 => {
                let (ty, bits) = match op.imm {
                    Imm::I32(v) => (ValType::I32, v as u32 as u64),
                    Imm::I64(v) => (ValType::I64, v as u64),
                    Imm::F32(v) => (ValType::F32, v as u64),
                    Imm::F64(v) => (ValType::F64, v),
                    _ => unreachable!(),
                };
                self.push_const(ty, bits);
            }
            // Reinterpretações e `wrap` não mudam os bits guardados.
            0xA7 | 0xBC | 0xBD | 0xBE | 0xBF => {
                let (from, to) = match code {
                    0xA7 => (ValType::I64, ValType::I32),
                    0xBC => (ValType::F32, ValType::I32),
                    0xBD => (ValType::F64, ValType::I64),
                    0xBE => (ValType::I32, ValType::F32),
                    _ => (ValType::I64, ValType::F64),
                };
                let mut o = self.pop(from)?;
                o.ty = Some(to);
                let keep = self.last;
                self.stack.push(o);
                self.last = keep;
            }
            0xD0 => {
                let Imm::Ref(t) = op.imm else { unreachable!() };
                self.push_const(t, 0);
            }
            0xD1 => {
                let o = self.pop_any()?;
                if let Some(t) = o.ty {
                    if !t.is_ref() {
                        return invalid("type mismatch: ref.is_null on non-reference");
                    }
                }
                let d = self.push(ValType::I32);
                self.emit_producer(Instr::RefIsNull { d, s: o.slot() });
            }
            0xD2 => {
                let Imm::Idx(f) = op.imm else { unreachable!() };
                self.func_type(f)?;
                if !self.env.refs.contains(&f) {
                    return invalid("undeclared function reference");
                }
                let d = self.push(ValType::FuncRef);
                self.emit_producer(Instr::RefFunc { d, f });
            }
            // Exceções.
            0x08 => {
                let Imm::Idx(tag) = op.imm else {
                    unreachable!()
                };
                let ft = self.tag_sig(tag)?;
                let base = self.call_args(&ft.params)?;
                self.emit(Instr::Throw { tag, base });
                self.set_unreachable();
            }
            0x0A => {
                let o = self.pop(ValType::ExnRef)?;
                self.emit(Instr::ThrowRef { s: o.slot() });
                self.set_unreachable();
            }
            0x1F => {
                let Imm::TryTable(bt, ref catches) = op.imm else {
                    unreachable!()
                };
                self.try_table(bt, catches)?;
            }
            0x06 => {
                let Imm::Block(bt) = op.imm else {
                    unreachable!()
                };
                self.open(Kind::Try, bt)?;
                let slot = self.next_exn_slot;
                self.next_exn_slot += 1;
                let h = self.handlers.len();
                let pc = self.pc();
                self.handlers.push(Handler {
                    start: pc,
                    end: 0,
                    catches: vec![],
                    delegate: None,
                });
                let c = self.ctrls.last_mut().unwrap();
                c.handler = Some(h);
                c.exn_slot = slot;
            }
            0x07 | 0x19 => self.legacy_catch(op)?,
            0x18 => {
                let Imm::Idx(l) = op.imm else { unreachable!() };
                let c = self.ctrls.last().unwrap();
                if c.kind != Kind::Try {
                    return invalid("delegate without try");
                }
                // O rótulo conta a partir de fora do `try`.
                let n = self.ctrls.len() - 1;
                if l as usize >= n {
                    return invalid("unknown label");
                }
                let target = n - 1 - l as usize;
                let mut to = u32::MAX;
                for k in (0..=target).rev() {
                    let ck = &self.ctrls[k];
                    if matches!(ck.kind, Kind::Try | Kind::TryTable) {
                        if let Some(h) = ck.handler {
                            to = h as u32;
                            break;
                        }
                    }
                }
                let h = self.ctrls.last().unwrap().handler.unwrap();
                let pc = self.pc();
                self.handlers[h].end = pc;
                self.handlers[h].delegate = Some(to);
                self.end()?;
            }
            0x09 => {
                let Imm::Idx(l) = op.imm else { unreachable!() };
                let idx = self.label(l)?;
                let c = &self.ctrls[idx];
                if c.kind != Kind::Catch {
                    return invalid("invalid rethrow label");
                }
                let s = c.exn_slot;
                self.emit(Instr::Rethrow { s });
                self.set_unreachable();
            }
            _ if (FC..FC + 0x100).contains(&code) => self.op_fc(op)?,
            _ if (FD..FD + 0x200).contains(&code) => self.op_simd(op)?,
            _ => return invalid(format!("unsupported opcode {code:#x}")),
        }
        Ok(())
    }

    fn push_const(&mut self, ty: ValType, bits: u64) {
        match self.consts.get(&bits) {
            Some(&s) => {
                self.push_alias(ty, s);
                self.last = None;
            }
            None => {
                let d = self.push(ty);
                let ins = if bits >> 32 == 0 {
                    Instr::Const32 { d, v: bits as u32 }
                } else {
                    Instr::Const64 {
                        d,
                        lo: bits as u32,
                        hi: (bits >> 32) as u32,
                    }
                };
                self.emit_producer(ins);
            }
        }
    }

    fn tag_sig(&self, tag: u32) -> Result<FuncType, Error> {
        let Some(tt) = self.env.m.tag_type(tag) else {
            return invalid(format!("unknown tag {tag}"));
        };
        let ft = self.type_at(tt.type_index)?;
        if !ft.results.is_empty() {
            return invalid("non-empty tag result type");
        }
        Ok(ft)
    }

    fn try_table(&mut self, bt: BlockType, catches: &[Catch]) -> Result<(), Error> {
        // Os rótulos das capturas contam a partir de fora do bloco.
        let mut hc = Vec::with_capacity(catches.len());
        let mut fix = Vec::new();
        for (k, c) in catches.iter().enumerate() {
            let mut types = if c.kind < 2 {
                self.tag_sig(c.tag)?.params
            } else {
                vec![]
            };
            let with_ref = c.kind == 1 || c.kind == 3;
            if with_ref {
                types.push(ValType::ExnRef);
            }
            let idx = self.label(c.label)?;
            if self.ctrls[idx].label_types() != types.as_slice() {
                return invalid("type mismatch: catch label types");
            }
            let dst = self.label_slot(idx);
            let pc = if self.ctrls[idx].kind == Kind::Loop {
                self.ctrls[idx].start_pc
            } else {
                fix.push((idx, k));
                0
            };
            hc.push(HandlerCatch {
                tag: (c.kind < 2).then_some(c.tag),
                with_ref,
                pc,
                dst,
                save: None,
            });
        }
        self.open(Kind::TryTable, bt)?;
        let h = self.handlers.len();
        let pc = self.pc();
        self.handlers.push(Handler {
            start: pc,
            end: 0,
            catches: hc,
            delegate: None,
        });
        if !self.ctrls.last().unwrap().dead_entry {
            for (idx, k) in fix {
                self.ctrls[idx].fixups.push(Fixup::Catch(h, k));
            }
        }
        self.ctrls.last_mut().unwrap().handler = Some(h);
        Ok(())
    }

    fn legacy_catch(&mut self, op: &Op) -> Result<(), Error> {
        let kind = self.ctrls.last().unwrap().kind;
        if kind != Kind::Try && kind != Kind::Catch {
            return invalid("catch without try");
        }
        if kind == Kind::Catch && self.ctrls.last().unwrap().handler.is_none() {
            return invalid("catch after catch_all");
        }
        self.close_check()?;
        let idx = self.ctrls.len() - 1;
        self.emit_jump(idx);
        let pc = self.pc();
        let c = self.ctrls.last_mut().unwrap();
        let h = c.handler.expect("try sem tratador");
        let height = c.height;
        let slot = c.slot;
        let save = c.exn_slot;
        let dead = c.dead_entry;
        c.kind = Kind::Catch;
        c.unreachable = false;
        if self.handlers[h].end == 0 {
            self.handlers[h].end = pc;
        }
        self.stack.truncate(height);
        let (tag, types) = if op.code == 0x07 {
            let Imm::Idx(tag) = op.imm else {
                unreachable!()
            };
            (Some(tag), self.tag_sig(tag)?.params)
        } else {
            (None, vec![])
        };
        if !dead {
            self.handlers[h].catches.push(HandlerCatch {
                tag,
                with_ref: false,
                pc,
                dst: slot,
                save: Some(save),
            });
        }
        for t in types {
            self.push(t);
        }
        if op.code == 0x19 {
            // Depois do `catch_all` não cabe outro `catch`.
            self.ctrls.last_mut().unwrap().handler = None;
            self.ctrls.last_mut().unwrap().exn_slot = save;
        }
        self.last = None;
        Ok(())
    }

    fn op_fc(&mut self, op: &Op) -> Result<(), Error> {
        let sub = op.code - FC;
        match sub {
            8 => {
                let Imm::Idx2(seg, mem) = op.imm else {
                    unreachable!()
                };
                self.check_mem(mem)?;
                self.check_data(seg)?;
                let base = self.call_args(&[ValType::I32; 3])?;
                self.emit(Instr::MemoryInit { seg, base });
            }
            9 => {
                let Imm::Idx(seg) = op.imm else {
                    unreachable!()
                };
                self.check_data(seg)?;
                self.emit(Instr::DataDrop { seg });
            }
            10 => {
                let Imm::Idx2(a, b) = op.imm else {
                    unreachable!()
                };
                self.check_mem(a)?;
                self.check_mem(b)?;
                let base = self.call_args(&[ValType::I32; 3])?;
                self.emit(Instr::MemoryCopy { base });
            }
            11 => {
                let Imm::Idx(m) = op.imm else { unreachable!() };
                self.check_mem(m)?;
                let base = self.call_args(&[ValType::I32; 3])?;
                self.emit(Instr::MemoryFill { base });
            }
            12 => {
                let Imm::Idx2(seg, table) = op.imm else {
                    unreachable!()
                };
                let tt = self.table(table)?;
                let et = self.check_elem(seg)?;
                if et != tt.elem {
                    return invalid("type mismatch: table.init element type");
                }
                let base = self.call_args(&[ValType::I32; 3])?;
                self.emit(Instr::TableInit { table, seg, base });
            }
            13 => {
                let Imm::Idx(seg) = op.imm else {
                    unreachable!()
                };
                self.check_elem(seg)?;
                self.emit(Instr::ElemDrop { seg });
            }
            14 => {
                let Imm::Idx2(dst, src) = op.imm else {
                    unreachable!()
                };
                let a = self.table(dst)?;
                let b = self.table(src)?;
                if a.elem != b.elem {
                    return invalid("type mismatch: table.copy element types");
                }
                let base = self.call_args(&[ValType::I32; 3])?;
                self.emit(Instr::TableCopy { dst, src, base });
            }
            15 => {
                let Imm::Idx(t) = op.imm else { unreachable!() };
                let tt = self.table(t)?;
                let base = self.call_args(&[tt.elem, ValType::I32])?;
                self.emit(Instr::TableGrow { table: t, base });
                self.push(ValType::I32);
            }
            16 => {
                let Imm::Idx(t) = op.imm else { unreachable!() };
                self.table(t)?;
                let d = self.push(ValType::I32);
                self.emit_producer(Instr::TableSize { table: t, d });
            }
            17 => {
                let Imm::Idx(t) = op.imm else { unreachable!() };
                let tt = self.table(t)?;
                let base = self.call_args(&[ValType::I32, tt.elem, ValType::I32])?;
                self.emit(Instr::TableFill { table: t, base });
            }
            _ => return invalid(format!("unsupported opcode 0xfc {sub}")),
        }
        Ok(())
    }

    fn op_simd(&mut self, op: &Op) -> Result<(), Error> {
        use ValType::*;
        let sub = op.code - FD;
        let s = sub;
        match sub {
            0..=10 | 92 | 93 => {
                let Imm::Mem(ref a) = op.imm else {
                    unreachable!()
                };
                let natural = match sub {
                    0 => 4,
                    1..=6 => 3,
                    7 => 0,
                    8 => 1,
                    9 | 92 => 2,
                    _ => 3,
                };
                let off = self.memarg(a, natural)?;
                let addr = self.pop(I32)?;
                let d = self.push(V128);
                self.emit_producer(Instr::SimdLoad {
                    op: s,
                    d,
                    a: addr.slot(),
                    off,
                });
            }
            11 => {
                let Imm::Mem(ref a) = op.imm else {
                    unreachable!()
                };
                let off = self.memarg(a, 4)?;
                let v = self.pop(V128)?;
                let addr = self.pop(I32)?;
                self.emit(Instr::SimdStore {
                    a: addr.slot(),
                    v: v.slot(),
                    off,
                });
            }
            12 => {
                let Imm::V128(v) = op.imm else { unreachable!() };
                match self.consts128.get(&v) {
                    Some(&slot) => {
                        self.push_alias(V128, slot);
                        self.last = None;
                    }
                    None => {
                        let d = self.push(V128);
                        let lo = v as u64;
                        let hi = (v >> 64) as u64;
                        self.emit(Instr::Const64 {
                            d,
                            lo: lo as u32,
                            hi: (lo >> 32) as u32,
                        });
                        self.emit(Instr::Const64 {
                            d: d + 1,
                            lo: hi as u32,
                            hi: (hi >> 32) as u32,
                        });
                    }
                }
            }
            13 => {
                let Imm::Shuffle(ref lanes) = op.imm else {
                    unreachable!()
                };
                if lanes.iter().any(|&l| l >= 32) {
                    return invalid("invalid lane index");
                }
                let b = self.pop(V128)?;
                let a = self.pop(V128)?;
                let d = self.push(V128);
                let imm = self.shuffles.len() as u32;
                self.shuffles.push(**lanes);
                self.emit_producer(Instr::SimdShuffle {
                    d,
                    a: a.slot(),
                    b: b.slot(),
                    imm,
                });
            }
            15..=20 => {
                let t = match sub {
                    15..=17 => I32,
                    18 => I64,
                    19 => F32,
                    _ => F64,
                };
                let x = self.pop(t)?;
                let d = self.push(V128);
                self.emit_producer(Instr::SimdUn {
                    op: s,
                    d,
                    s: x.slot(),
                });
            }
            21..=34 => {
                let Imm::Lane(lane) = op.imm else {
                    unreachable!()
                };
                let (lanes, t, replace) = match sub {
                    21 | 22 => (16, I32, false),
                    23 => (16, I32, true),
                    24 | 25 => (8, I32, false),
                    26 => (8, I32, true),
                    27 => (4, I32, false),
                    28 => (4, I32, true),
                    29 => (2, I64, false),
                    30 => (2, I64, true),
                    31 => (4, F32, false),
                    32 => (4, F32, true),
                    33 => (2, F64, false),
                    _ => (2, F64, true),
                };
                if lane >= lanes {
                    return invalid("invalid lane index");
                }
                if replace {
                    let x = self.pop(t)?;
                    let v = self.pop(V128)?;
                    let d = self.push(V128);
                    self.emit_producer(Instr::SimdReplace {
                        op: s,
                        d,
                        a: v.slot(),
                        b: x.slot(),
                        lane: lane as u32,
                    });
                } else {
                    let v = self.pop(V128)?;
                    let d = self.push(t);
                    self.emit_producer(Instr::SimdExtract {
                        op: s,
                        d,
                        s: v.slot(),
                        lane: lane as u32,
                    });
                }
            }
            84..=91 => {
                let Imm::MemLane(ref a, lane) = op.imm else {
                    unreachable!()
                };
                let (natural, lanes) = match sub {
                    84 | 88 => (0, 16),
                    85 | 89 => (1, 8),
                    86 | 90 => (2, 4),
                    _ => (3, 2),
                };
                let off = self.memarg(a, natural)?;
                if lane >= lanes {
                    return invalid("invalid lane index");
                }
                let base = self.call_args(&[I32, V128])?;
                if sub <= 87 {
                    self.emit(Instr::SimdLoadLane {
                        op: s,
                        base,
                        off,
                        lane: lane as u32,
                    });
                    self.push(V128);
                } else {
                    self.emit(Instr::SimdStoreLane {
                        op: s,
                        base,
                        off,
                        lane: lane as u32,
                    });
                }
            }
            82 | 0x105..=0x10C | 0x113 => {
                let base = self.call_args(&[V128, V128, V128])?;
                self.emit(Instr::SimdTer { op: s, base });
                self.push(V128);
            }
            83 | 99 | 100 | 131 | 132 | 163 | 164 | 195 | 196 => {
                let x = self.pop(V128)?;
                let d = self.push(I32);
                self.emit_producer(Instr::SimdUn {
                    op: s,
                    d,
                    s: x.slot(),
                });
            }
            107..=109 | 139..=141 | 171..=173 | 203..=205 => {
                let n = self.pop(I32)?;
                let v = self.pop(V128)?;
                let d = self.push(V128);
                self.emit_producer(Instr::SimdBin {
                    op: s,
                    d,
                    a: v.slot(),
                    b: n.slot(),
                });
            }
            77
            | 94..=98
            | 103..=106
            | 116
            | 117
            | 122
            | 124..=129
            | 135..=138
            | 148
            | 160
            | 161
            | 167..=170
            | 192
            | 193
            | 199..=202
            | 224
            | 225
            | 227
            | 236
            | 237
            | 239
            | 248..=255
            | 0x101..=0x104 => {
                let x = self.pop(V128)?;
                let d = self.push(V128);
                self.emit_producer(Instr::SimdUn {
                    op: s,
                    d,
                    s: x.slot(),
                });
            }
            14
            | 35..=76
            | 78..=81
            | 101
            | 102
            | 110..=115
            | 118..=121
            | 123
            | 130
            | 133
            | 134
            | 142..=147
            | 149..=153
            | 155..=159
            | 174
            | 177
            | 181..=186
            | 188..=191
            | 206
            | 209
            | 213..=223
            | 228..=235
            | 240..=247
            | 0x100
            | 0x10D..=0x112 => {
                let b = self.pop(V128)?;
                let a = self.pop(V128)?;
                let d = self.push(V128);
                self.emit_producer(Instr::SimdBin {
                    op: s,
                    d,
                    a: a.slot(),
                    b: b.slot(),
                });
            }
            _ => return invalid(format!("unsupported simd opcode {sub}")),
        }
        Ok(())
    }
}

/// Destino da instrução, se ela só escreve num slot.
pub(crate) fn ir_dst(i: &Instr) -> Option<u32> {
    let mut c = *i;
    let p = dst_mut(&mut c)?;
    Some(*p)
}

fn set_dst(i: &mut Instr, d: u32) {
    if let Some(p) = dst_mut(i) {
        *p = d;
    }
}

fn set_target(i: &mut Instr, pc: u32) {
    match i {
        Instr::Br { t }
        | Instr::BrIfNez { t, .. }
        | Instr::BrIfEqz { t, .. }
        | Instr::BrIf32 { t, .. }
        | Instr::BrIf64 { t, .. } => *t = pc,
        _ => {}
    }
}

/// Troca uma comparação por um desvio condicional com ela.
fn fuse_cmp(i: &Instr, negate: bool) -> Option<Instr> {
    let (is64, cmp, a, b) = match *i {
        Instr::I32Eqz(_, s) => {
            return Some(if negate {
                Instr::BrIfNez { c: s, t: 0 }
            } else {
                Instr::BrIfEqz { c: s, t: 0 }
            })
        }
        Instr::I32Eq(_, a, b) => (false, Cmp::Eq, a, b),
        Instr::I32Ne(_, a, b) => (false, Cmp::Ne, a, b),
        Instr::I32LtS(_, a, b) => (false, Cmp::LtS, a, b),
        Instr::I32LtU(_, a, b) => (false, Cmp::LtU, a, b),
        Instr::I32GtS(_, a, b) => (false, Cmp::GtS, a, b),
        Instr::I32GtU(_, a, b) => (false, Cmp::GtU, a, b),
        Instr::I32LeS(_, a, b) => (false, Cmp::LeS, a, b),
        Instr::I32LeU(_, a, b) => (false, Cmp::LeU, a, b),
        Instr::I32GeS(_, a, b) => (false, Cmp::GeS, a, b),
        Instr::I32GeU(_, a, b) => (false, Cmp::GeU, a, b),
        Instr::I64Eq(_, a, b) => (true, Cmp::Eq, a, b),
        Instr::I64Ne(_, a, b) => (true, Cmp::Ne, a, b),
        Instr::I64LtS(_, a, b) => (true, Cmp::LtS, a, b),
        Instr::I64LtU(_, a, b) => (true, Cmp::LtU, a, b),
        Instr::I64GtS(_, a, b) => (true, Cmp::GtS, a, b),
        Instr::I64GtU(_, a, b) => (true, Cmp::GtU, a, b),
        Instr::I64LeS(_, a, b) => (true, Cmp::LeS, a, b),
        Instr::I64LeU(_, a, b) => (true, Cmp::LeU, a, b),
        Instr::I64GeS(_, a, b) => (true, Cmp::GeS, a, b),
        Instr::I64GeU(_, a, b) => (true, Cmp::GeU, a, b),
        _ => return None,
    };
    let cmp = if negate { cmp.negate() } else { cmp };
    Some(if is64 {
        Instr::BrIf64 { cmp, a, b, t: 0 }
    } else {
        Instr::BrIf32 { cmp, a, b, t: 0 }
    })
}

include!("dst.rs");
