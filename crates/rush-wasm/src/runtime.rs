//! Loja (`Store`), instâncias e os objetos de execução: funções, memórias
//! lineares, tabelas, globais e tags.
//!
//! Não há uma loja central emprestada durante a execução: cada objeto é um
//! `Rc` com mutabilidade interior, então o embutidor pode ler a memória ou
//! chamar o wasm de novo de dentro de uma função importada. A memória
//! linear é um `Rc<RefCell<Vec<u8>>>` que o `rush-js` também enxerga como o
//! `ArrayBuffer` de `Memory.prototype.buffer`.
//!
//! Referências nos slots: `0` é nulo; uma `funcref` é `endereço + 1` no
//! vetor de funções da loja; uma `externref` é o identificador do
//! embutidor `+ 1`; uma `exnref` é `índice + 1` no vetor de exceções.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use crate::ir::Compiled;
use crate::module::{ConstExpr, ExternKind, Imm, ImportDesc, Module, SegMode, FD};
use crate::types::*;
use crate::{Error, Trap};

/// Tag especial das exceções do embutidor que atravessam o wasm.
pub const JS_TAG: u32 = u32::MAX;

/// Valor tipado na fronteira com o embutidor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Val {
    I32(i32),
    I64(i64),
    /// Bits do `f32`.
    F32(u32),
    /// Bits do `f64`.
    F64(u64),
    V128(u128),
    /// `0` nulo; senão endereço + 1.
    FuncRef(u64),
    ExternRef(u64),
    ExnRef(u64),
}

impl Val {
    pub fn ty(&self) -> ValType {
        match self {
            Val::I32(_) => ValType::I32,
            Val::I64(_) => ValType::I64,
            Val::F32(_) => ValType::F32,
            Val::F64(_) => ValType::F64,
            Val::V128(_) => ValType::V128,
            Val::FuncRef(_) => ValType::FuncRef,
            Val::ExternRef(_) => ValType::ExternRef,
            Val::ExnRef(_) => ValType::ExnRef,
        }
    }

    pub fn default_of(t: ValType) -> Val {
        Val::from_slots(t, &[0, 0])
    }

    pub fn push_slots(&self, out: &mut Vec<u64>) {
        match *self {
            Val::I32(v) => out.push(v as u32 as u64),
            Val::I64(v) => out.push(v as u64),
            Val::F32(v) => out.push(v as u64),
            Val::F64(v) => out.push(v),
            Val::V128(v) => {
                out.push(v as u64);
                out.push((v >> 64) as u64);
            }
            Val::FuncRef(v) | Val::ExternRef(v) | Val::ExnRef(v) => out.push(v),
        }
    }

    pub fn from_slots(t: ValType, s: &[u64]) -> Val {
        match t {
            ValType::I32 => Val::I32(s[0] as u32 as i32),
            ValType::I64 => Val::I64(s[0] as i64),
            ValType::F32 => Val::F32(s[0] as u32),
            ValType::F64 => Val::F64(s[0]),
            ValType::V128 => Val::V128(s[0] as u128 | ((s[1] as u128) << 64)),
            ValType::FuncRef => Val::FuncRef(s[0]),
            ValType::ExternRef => Val::ExternRef(s[0]),
            ValType::ExnRef => Val::ExnRef(s[0]),
        }
    }

    /// Valor de 128 bits como guardado num global.
    pub fn to_bits(&self) -> u128 {
        let mut v = Vec::with_capacity(2);
        self.push_slots(&mut v);
        v[0] as u128 | (v.get(1).copied().unwrap_or(0) as u128) << 64
    }
}

/// Exceção wasm lançada (a carga em slots).
#[derive(Clone, Debug)]
pub struct Exn {
    /// Endereço da tag na loja (ou [`JS_TAG`]).
    pub tag: u32,
    pub payload: Rc<[u64]>,
}

/// Quem atende as funções do embutidor (o JS, no navegador).
pub trait Host {
    /// Chama a função do embutidor `id` com os argumentos em slots e
    /// escreve os resultados em `results`.
    fn call(
        &mut self,
        store: &Store,
        id: u64,
        func: &Rc<Func>,
        args: &[u64],
        results: &mut [u64],
    ) -> Result<(), Trap>;
}

/// Embutidor sem funções (para testes e para módulos sem imports).
pub struct NoHost;

impl Host for NoHost {
    fn call(
        &mut self,
        _: &Store,
        _: u64,
        _: &Rc<Func>,
        _: &[u64],
        _: &mut [u64],
    ) -> Result<(), Trap> {
        Err(Trap::Message("no host functions".into()))
    }
}

pub enum FuncKind {
    Wasm { inst: Weak<Instance>, index: u32 },
    Host(u64),
}

pub struct Func {
    pub ty: FuncType,
    /// Identidade estrutural do tipo na loja (para `call_indirect`).
    pub type_id: u32,
    pub kind: FuncKind,
    /// Endereço na loja.
    pub addr: u32,
}

/// Memória linear.
pub struct Memory {
    pub data: Rc<RefCell<Vec<u8>>>,
    pub ty: MemType,
}

impl Memory {
    pub fn new(ty: MemType) -> Result<Rc<Memory>, Trap> {
        let bytes = ty.limits.min * PAGE_SIZE;
        let mut v = Vec::new();
        if v.try_reserve_exact(bytes as usize).is_err() {
            return Err(Trap::Message("could not allocate memory".into()));
        }
        v.resize(bytes as usize, 0);
        Ok(Rc::new(Memory {
            data: Rc::new(RefCell::new(v)),
            ty,
        }))
    }

    pub fn pages(&self) -> u32 {
        (self.data.borrow().len() as u64 / PAGE_SIZE) as u32
    }

    pub fn max_pages(&self) -> u64 {
        self.ty.limits.max.unwrap_or(MAX_PAGES).min(MAX_PAGES)
    }

    /// `memory.grow`: devolve o tamanho antigo em páginas ou `None`.
    pub fn grow(&self, delta: u32) -> Option<u32> {
        let mut v = self.data.borrow_mut();
        self.grow_vec(&mut v, delta)
    }

    pub(crate) fn grow_vec(&self, v: &mut Vec<u8>, delta: u32) -> Option<u32> {
        let old = v.len() as u64 / PAGE_SIZE;
        let new = old + delta as u64;
        if new > self.max_pages() {
            return None;
        }
        if delta == 0 {
            return Some(old as u32);
        }
        let bytes = (new * PAGE_SIZE) as usize;
        let more = bytes - v.len();
        if v.try_reserve(more).is_err() && v.try_reserve_exact(more).is_err() {
            return None;
        }
        v.resize(bytes, 0);
        Some(old as u32)
    }
}

pub struct Table {
    pub elems: RefCell<Vec<u64>>,
    pub ty: TableType,
}

impl Table {
    pub fn new(ty: TableType, init: u64) -> Result<Rc<Table>, Trap> {
        if ty.limits.min > MAX_TABLE {
            return Err(Trap::Message("table too large".into()));
        }
        Ok(Rc::new(Table {
            elems: RefCell::new(vec![init; ty.limits.min as usize]),
            ty,
        }))
    }

    pub fn size(&self) -> u32 {
        self.elems.borrow().len() as u32
    }

    pub fn grow(&self, delta: u32, init: u64) -> Option<u32> {
        let mut v = self.elems.borrow_mut();
        let old = v.len() as u64;
        let new = old + delta as u64;
        let max = self.ty.limits.max.unwrap_or(u32::MAX as u64).min(MAX_TABLE);
        if new > max {
            return None;
        }
        if v.try_reserve(delta as usize).is_err() {
            return None;
        }
        v.resize(new as usize, init);
        Some(old as u32)
    }
}

pub struct Global {
    pub ty: GlobalType,
    pub val: Cell<u128>,
}

impl Global {
    pub fn new(ty: GlobalType, v: Val) -> Rc<Global> {
        Rc::new(Global {
            ty,
            val: Cell::new(v.to_bits()),
        })
    }

    pub fn get(&self) -> Val {
        let b = self.val.get();
        Val::from_slots(self.ty.ty, &[b as u64, (b >> 64) as u64])
    }

    pub fn set(&self, v: Val) {
        self.val.set(v.to_bits());
    }
}

pub struct Tag {
    pub ty: FuncType,
    /// Identidade na loja.
    pub addr: u32,
}

/// Objeto que pode ser importado ou exportado.
#[derive(Clone)]
pub enum Extern {
    Func(Rc<Func>),
    Table(Rc<Table>),
    Memory(Rc<Memory>),
    Global(Rc<Global>),
    Tag(Rc<Tag>),
}

impl Extern {
    pub fn kind(&self) -> ExternKind {
        match self {
            Extern::Func(_) => ExternKind::Func,
            Extern::Table(_) => ExternKind::Table,
            Extern::Memory(_) => ExternKind::Memory,
            Extern::Global(_) => ExternKind::Global,
            Extern::Tag(_) => ExternKind::Tag,
        }
    }
}

/// Módulo decodificado, validado e compilado (o `WebAssembly.Module`).
pub struct CompiledModule {
    pub module: Module,
    pub(crate) code: Rc<[Compiled]>,
}

impl CompiledModule {
    pub fn new(bytes: &[u8]) -> Result<Rc<CompiledModule>, Error> {
        let module = crate::module::decode(bytes)?;
        let code = crate::validate::validate_module(&module)?;
        Ok(Rc::new(CompiledModule {
            module,
            code: code.into(),
        }))
    }

    /// Tamanho total das instruções internas (para estatísticas).
    pub fn code_len(&self) -> usize {
        self.code.iter().map(|c| c.code.len()).sum()
    }
}

pub struct Instance {
    pub module: Rc<CompiledModule>,
    pub(crate) code: Rc<[Compiled]>,
    pub funcs: Vec<Rc<Func>>,
    pub tables: Vec<Rc<Table>>,
    pub mems: Vec<Rc<Memory>>,
    pub globals: Vec<Rc<Global>>,
    pub tags: Vec<Rc<Tag>>,
    pub(crate) type_ids: Vec<u32>,
    pub(crate) elems: RefCell<Vec<Rc<[u64]>>>,
    pub(crate) datas: RefCell<Vec<Rc<[u8]>>>,
    pub exports: Vec<(String, Extern)>,
}

impl Instance {
    pub fn export(&self, name: &str) -> Option<Extern> {
        self.exports
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, e)| e.clone())
    }

    pub fn func(&self, name: &str) -> Option<Rc<Func>> {
        match self.export(name) {
            Some(Extern::Func(f)) => Some(f),
            _ => None,
        }
    }
}

/// Falha de instanciação.
#[derive(Debug, Clone)]
pub enum InstantiateError {
    /// Import ausente ou de tipo incompatível (`LinkError`).
    Link(String),
    /// Trap ao aplicar segmentos ou na função de início (`RuntimeError`).
    Trap(Trap),
}

impl std::fmt::Display for InstantiateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstantiateError::Link(m) => f.write_str(m),
            InstantiateError::Trap(t) => write!(f, "{t}"),
        }
    }
}

pub(crate) struct StoreInner {
    funcs: RefCell<Vec<Rc<Func>>>,
    types: RefCell<HashMap<FuncType, u32>>,
    pub(crate) exns: RefCell<Vec<Exn>>,
    next_tag: Cell<u32>,
    pub(crate) depth: Cell<u32>,
    instances: RefCell<Vec<Rc<Instance>>>,
}

/// Loja: dona das funções e instâncias (que vivem enquanto ela viver).
#[derive(Clone)]
pub struct Store {
    pub(crate) inner: Rc<StoreInner>,
}

impl Default for Store {
    fn default() -> Self {
        Store::new()
    }
}

impl Store {
    pub fn new() -> Store {
        Store {
            inner: Rc::new(StoreInner {
                funcs: RefCell::new(Vec::new()),
                types: RefCell::new(HashMap::new()),
                exns: RefCell::new(Vec::new()),
                next_tag: Cell::new(0),
                depth: Cell::new(0),
                instances: RefCell::new(Vec::new()),
            }),
        }
    }

    /// Função de endereço `addr` (as `funcref` guardam `addr + 1`).
    pub fn func(&self, addr: u32) -> Rc<Func> {
        self.inner.funcs.borrow()[addr as usize].clone()
    }

    pub fn try_func(&self, addr: u32) -> Option<Rc<Func>> {
        self.inner.funcs.borrow().get(addr as usize).cloned()
    }

    pub fn type_id(&self, t: &FuncType) -> u32 {
        let mut m = self.inner.types.borrow_mut();
        let n = m.len() as u32;
        *m.entry(t.clone()).or_insert(n)
    }

    fn add_func(&self, ty: FuncType, kind: FuncKind) -> Rc<Func> {
        let type_id = self.type_id(&ty);
        let mut v = self.inner.funcs.borrow_mut();
        let f = Rc::new(Func {
            ty,
            type_id,
            kind,
            addr: v.len() as u32,
        });
        v.push(f.clone());
        f
    }

    /// Função do embutidor.
    pub fn host_func(&self, ty: FuncType, id: u64) -> Rc<Func> {
        self.add_func(ty, FuncKind::Host(id))
    }

    pub fn new_tag(&self, ty: FuncType) -> Rc<Tag> {
        let a = self.inner.next_tag.get();
        self.inner.next_tag.set(a + 1);
        Rc::new(Tag { ty, addr: a })
    }

    pub fn alloc_exn(&self, e: Exn) -> u64 {
        let mut v = self.inner.exns.borrow_mut();
        v.push(e);
        v.len() as u64
    }

    pub fn exn(&self, r: u64) -> Option<Exn> {
        self.inner
            .exns
            .borrow()
            .get((r as usize).wrapping_sub(1))
            .cloned()
    }

    /// Chama uma função com valores tipados.
    pub fn invoke(
        &self,
        host: &mut dyn Host,
        f: &Rc<Func>,
        args: &[Val],
    ) -> Result<Vec<Val>, Trap> {
        if args.len() != f.ty.params.len() {
            return Err(Trap::Message("wrong number of arguments".into()));
        }
        let mut raw = Vec::with_capacity(args.len() + 2);
        for (a, t) in args.iter().zip(&f.ty.params) {
            if a.ty() != *t {
                return Err(Trap::Message("argument type mismatch".into()));
            }
            a.push_slots(&mut raw);
        }
        let out = crate::exec::invoke(self, host, f, &raw)?;
        let mut res = Vec::with_capacity(f.ty.results.len());
        let mut k = 0;
        for &t in &f.ty.results {
            res.push(Val::from_slots(t, &out[k..]));
            k += t.slots() as usize;
        }
        Ok(res)
    }

    /// Chama com argumentos e resultados em slots.
    pub fn invoke_raw(
        &self,
        host: &mut dyn Host,
        f: &Rc<Func>,
        args: &[u64],
    ) -> Result<Vec<u64>, Trap> {
        crate::exec::invoke(self, host, f, args)
    }

    /// Instancia o módulo com os imports na ordem da seção de imports.
    pub fn instantiate(
        &self,
        host: &mut dyn Host,
        cm: &Rc<CompiledModule>,
        imports: &[Extern],
    ) -> Result<Rc<Instance>, InstantiateError> {
        let m = &cm.module;
        if imports.len() != m.imports.len() {
            return Err(InstantiateError::Link("wrong number of imports".into()));
        }
        let mut funcs = Vec::new();
        let mut tables = Vec::new();
        let mut mems = Vec::new();
        let mut globals = Vec::new();
        let mut tags = Vec::new();
        let link = |msg: &str, im: &crate::module::Import| {
            InstantiateError::Link(format!("{msg}: import \"{}\" \"{}\"", im.module, im.name))
        };
        for (im, ex) in m.imports.iter().zip(imports) {
            match (&im.desc, ex) {
                (ImportDesc::Func(t), Extern::Func(f)) => {
                    let want = &m.types[*t as usize];
                    if f.ty != *want {
                        return Err(link("incompatible import type", im));
                    }
                    funcs.push(f.clone());
                }
                (ImportDesc::Table(tt), Extern::Table(t)) => {
                    let cur = Limits {
                        min: t.size() as u64,
                        max: t.ty.limits.max,
                    };
                    if t.ty.elem != tt.elem || !cur.matches(&tt.limits) {
                        return Err(link("incompatible import type", im));
                    }
                    tables.push(t.clone());
                }
                (ImportDesc::Memory(mt), Extern::Memory(mem)) => {
                    let cur = Limits {
                        min: mem.pages() as u64,
                        max: mem.ty.limits.max,
                    };
                    if !cur.matches(&mt.limits) || mt.shared != mem.ty.shared {
                        return Err(link("incompatible import type", im));
                    }
                    mems.push(mem.clone());
                }
                (ImportDesc::Global(gt), Extern::Global(g)) => {
                    if g.ty != *gt {
                        return Err(link("incompatible import type", im));
                    }
                    globals.push(g.clone());
                }
                (ImportDesc::Tag(tt), Extern::Tag(tag)) => {
                    if tag.ty != m.types[tt.type_index as usize] {
                        return Err(link("incompatible import type", im));
                    }
                    tags.push(tag.clone());
                }
                _ => return Err(link("incompatible import type", im)),
            }
        }
        let type_ids: Vec<u32> = m.types.iter().map(|t| self.type_id(t)).collect();
        // Funções definidas apontam para a instância (fraco); o resto da
        // instância depende delas (`ref.func` nos inicializadores).
        let mut err: Option<InstantiateError> = None;
        let inst = Rc::new_cyclic(|w: &Weak<Instance>| {
            for (i, &t) in m.funcs.iter().enumerate() {
                let ty = m.types[t as usize].clone();
                funcs.push(self.add_func(
                    ty,
                    FuncKind::Wasm {
                        inst: w.clone(),
                        index: i as u32,
                    },
                ));
            }
            for g in &m.globals {
                let v = eval_const(&g.init, &globals, &funcs);
                globals.push(Rc::new(Global {
                    ty: g.ty,
                    val: Cell::new(v),
                }));
            }
            for t in &m.tables {
                let init = t
                    .init
                    .as_ref()
                    .map_or(0, |e| eval_const(e, &globals, &funcs) as u64);
                match Table::new(t.ty, init) {
                    Ok(t) => tables.push(t),
                    Err(e) => {
                        err = Some(InstantiateError::Trap(e));
                        tables.push(Rc::new(Table {
                            elems: RefCell::new(Vec::new()),
                            ty: t.ty,
                        }));
                    }
                }
            }
            for &mt in &m.memories {
                match Memory::new(mt) {
                    Ok(mm) => mems.push(mm),
                    Err(e) => {
                        err = Some(InstantiateError::Trap(e));
                        mems.push(Rc::new(Memory {
                            data: Rc::new(RefCell::new(Vec::new())),
                            ty: mt,
                        }));
                    }
                }
            }
            for t in &m.tags {
                tags.push(self.new_tag(m.types[t.type_index as usize].clone()));
            }
            let elems: Vec<Rc<[u64]>> = m
                .elems
                .iter()
                .map(|e| {
                    e.items
                        .iter()
                        .map(|x| eval_const(x, &globals, &funcs) as u64)
                        .collect()
                })
                .collect();
            let datas: Vec<Rc<[u8]>> = m.datas.iter().map(|d| d.bytes.clone()).collect();
            let mut exports = Vec::with_capacity(m.exports.len());
            for e in &m.exports {
                let i = e.index as usize;
                let x = match e.kind {
                    ExternKind::Func => Extern::Func(funcs[i].clone()),
                    ExternKind::Table => Extern::Table(tables[i].clone()),
                    ExternKind::Memory => Extern::Memory(mems[i].clone()),
                    ExternKind::Global => Extern::Global(globals[i].clone()),
                    ExternKind::Tag => Extern::Tag(tags[i].clone()),
                };
                exports.push((e.name.clone(), x));
            }
            Instance {
                module: cm.clone(),
                code: cm.code.clone(),
                funcs: std::mem::take(&mut funcs),
                tables: std::mem::take(&mut tables),
                mems: std::mem::take(&mut mems),
                globals: std::mem::take(&mut globals),
                tags: std::mem::take(&mut tags),
                type_ids,
                elems: RefCell::new(elems),
                datas: RefCell::new(datas),
                exports,
            }
        });
        if let Some(e) = err {
            return Err(e);
        }
        self.inner.instances.borrow_mut().push(inst.clone());
        // Segmentos ativos, na ordem; um trap interrompe (o que já foi
        // escrito fica, como no spec).
        for (i, e) in m.elems.iter().enumerate() {
            match &e.mode {
                SegMode::Active { index, offset } => {
                    let off = eval_const(offset, &inst.globals, &inst.funcs) as u32 as usize;
                    let seg = inst.elems.borrow()[i].clone();
                    let t = &inst.tables[*index as usize];
                    let mut el = t.elems.borrow_mut();
                    if off + seg.len() > el.len() {
                        return Err(InstantiateError::Trap(Trap::TableOutOfBounds));
                    }
                    el[off..off + seg.len()].copy_from_slice(&seg);
                    inst.elems.borrow_mut()[i] = Rc::from(Vec::new());
                }
                SegMode::Declarative => inst.elems.borrow_mut()[i] = Rc::from(Vec::new()),
                SegMode::Passive => {}
            }
        }
        for (i, d) in m.datas.iter().enumerate() {
            if let SegMode::Active { index, offset } = &d.mode {
                let off = eval_const(offset, &inst.globals, &inst.funcs) as u32 as usize;
                let mem = &inst.mems[*index as usize];
                let mut v = mem.data.borrow_mut();
                if off + d.bytes.len() > v.len() {
                    return Err(InstantiateError::Trap(Trap::MemoryOutOfBounds));
                }
                v[off..off + d.bytes.len()].copy_from_slice(&d.bytes);
                drop(v);
                inst.datas.borrow_mut()[i] = Rc::from(Vec::new());
            }
        }
        if let Some(s) = m.start {
            let f = inst.funcs[s as usize].clone();
            crate::exec::invoke(self, host, &f, &[]).map_err(InstantiateError::Trap)?;
        }
        Ok(inst)
    }
}

/// Avalia uma expressão constante já validada.
fn eval_const(e: &ConstExpr, globals: &[Rc<Global>], funcs: &[Rc<Func>]) -> u128 {
    let mut st: Vec<u128> = Vec::with_capacity(2);
    for op in e {
        match (op.code, &op.imm) {
            (0x41, Imm::I32(v)) => st.push(*v as u32 as u128),
            (0x42, Imm::I64(v)) => st.push(*v as u64 as u128),
            (0x43, Imm::F32(v)) => st.push(*v as u128),
            (0x44, Imm::F64(v)) => st.push(*v as u128),
            (c, Imm::V128(v)) if c == FD + 12 => st.push(*v),
            (0xD0, _) => st.push(0),
            (0xD2, Imm::Idx(f)) => st.push(funcs[*f as usize].addr as u128 + 1),
            (0x23, Imm::Idx(g)) => st.push(globals[*g as usize].val.get()),
            (c @ (0x6A..=0x6C), _) => {
                let b = st.pop().unwrap() as u32;
                let a = st.pop().unwrap() as u32;
                let r = match c {
                    0x6A => a.wrapping_add(b),
                    0x6B => a.wrapping_sub(b),
                    _ => a.wrapping_mul(b),
                };
                st.push(r as u128);
            }
            (c @ (0x7C..=0x7E), _) => {
                let b = st.pop().unwrap() as u64;
                let a = st.pop().unwrap() as u64;
                let r = match c {
                    0x7C => a.wrapping_add(b),
                    0x7D => a.wrapping_sub(b),
                    _ => a.wrapping_mul(b),
                };
                st.push(r as u128);
            }
            _ => {}
        }
    }
    st.pop().unwrap_or(0)
}
