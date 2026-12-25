//! API JS do WebAssembly (`WebAssembly.Module`, `Instance`, `Memory`,
//! `Table`, `Global`, `Tag`, `Exception`, `validate`, `compile`,
//! `instantiate` e as versões em fluxo).
//!
//! O motor é o `rush-wasm` (decodificador, validador e interpretador
//! próprios). As classes JS ficam em `wasm.js`; aqui ficam as nativas que
//! elas chamam e a ponte de valores JS ↔ wasm.
//!
//! Cada `Runtime` que instala a API ganha um contexto (`Ctx`) com a sua
//! loja de wasm. Os objetos JS da API são objetos do embutidor
//! (`TAG_WASM`) cujo id aponta para uma entrada do contexto. Funções JS
//! importadas e `externref`s guardam raízes no `Runtime` enquanto o
//! contexto existir (o wasm pode chamá-las ou devolvê-las a qualquer
//! momento); o contexto morre com a página ([`CtxGuard`]) ou com a thread
//! do worker.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use rush_js::embed as E;
use rush_js::{Root, Runtime, Value};
use rush_wasm::runtime::{Exn, Host, InstantiateError};
use rush_wasm::{
    CompiledModule, Extern, ExternKind, Func, FuncType, Global, GlobalType, Instance, Limits,
    MemType, Memory, Store, Table, TableType, Tag, Trap, Val, ValType,
};

/// Etiqueta dos objetos do embutidor desta API ("WA").
pub(crate) const TAG_WASM: u32 = 0x5741;

const K_MODULE: u8 = 0;
const K_INSTANCE: u8 = 1;
const K_MEMORY: u8 = 2;
const K_TABLE: u8 = 3;
const K_GLOBAL: u8 = 4;
const K_TAG: u8 = 5;
const K_EXCEPTION: u8 = 6;
const N_KINDS: usize = 7;

type R = Result<Value, Value>;

enum Obj {
    Module(Rc<CompiledModule>),
    Instance {
        inst: Rc<Instance>,
        exports: Option<Root>,
    },
    Memory {
        mem: Rc<Memory>,
        buffer: Option<Root>,
    },
    Table(Rc<Table>),
    Global(Rc<Global>),
    Tag(Rc<Tag>),
    /// Referência de exceção na loja.
    Exception(u64),
}

impl Obj {
    fn kind(&self) -> u8 {
        match self {
            Obj::Module(_) => K_MODULE,
            Obj::Instance { .. } => K_INSTANCE,
            Obj::Memory { .. } => K_MEMORY,
            Obj::Table(_) => K_TABLE,
            Obj::Global(_) => K_GLOBAL,
            Obj::Tag(_) => K_TAG,
            Obj::Exception(_) => K_EXCEPTION,
        }
    }
}

struct Entry {
    obj: Obj,
    /// Índice do objeto JS (pode ter sido coletado; ver [`Ctx::js_of`]).
    js: Option<u32>,
}

#[derive(Default)]
struct Ctx {
    /// A política da página deixa compilar? (`None`: não há política.)
    may_compile: Option<fn() -> bool>,
    store: Store,
    entries: Vec<Entry>,
    /// Endereço do `Rc` de memória/tabela/global/tag → entrada (para que o
    /// mesmo objeto wasm seja sempre o mesmo objeto JS).
    by_ptr: HashMap<usize, u32>,
    /// Exceções já embrulhadas (referência → entrada).
    by_exn: HashMap<u64, u32>,
    /// Função exportada (endereço na loja) → função JS que a embrulha.
    wrappers: HashMap<u32, Root>,
    /// Índice do objeto JS da função embrulhada → endereço na loja.
    wrapper_addr: HashMap<u32, u32>,
    /// Funções JS importadas (id da função do embutidor).
    host_funcs: Vec<Root>,
    /// Valores `externref` (o wasm guarda `índice + 1`).
    externs: Vec<Root>,
    extern_by_obj: HashMap<u32, u32>,
    /// Valores JS lançados que atravessam o wasm (`Trap::Host`).
    thrown: HashMap<u64, Root>,
    next_thrown: u64,
    /// `CompileError`, `LinkError`, `RuntimeError`.
    errors: Vec<Root>,
    /// Protótipos por tipo de objeto.
    protos: Vec<Option<Root>>,
}

thread_local! {
    static CTXS: RefCell<HashMap<u32, Ctx>> = RefCell::new(HashMap::new());
    static NEXT_CTX: Cell<u32> = const { Cell::new(1) };
}

/// Solta o contexto de WebAssembly de uma página quando ela morre.
pub(crate) struct CtxGuard(u32);

impl Drop for CtxGuard {
    fn drop(&mut self) {
        // Pode rodar na destruição da thread (worker): ignora se o
        // `thread_local` já se foi.
        let _ = CTXS.try_with(|c| c.borrow_mut().remove(&self.0));
    }
}

/// Quem decide se a página pode compilar WebAssembly.
pub(crate) fn guard(ctx: &CtxGuard, may_compile: fn() -> bool) {
    with_ctx(ctx.0, |c| c.may_compile = Some(may_compile));
}

fn with_ctx<T>(id: u32, f: impl FnOnce(&mut Ctx) -> T) -> T {
    CTXS.with(|c| {
        let mut m = c.borrow_mut();
        let ctx = m.get_mut(&id).expect("rush-webapi: contexto wasm ausente");
        f(ctx)
    })
}

fn ctx_id(rt: &Runtime) -> u32 {
    match rt.callee_data() {
        Value::Number(n) => n as u32,
        _ => 0,
    }
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).copied().unwrap_or(Value::Undefined)
}

// ------------------------------------------------------------- erros

fn wasm_error(rt: &mut Runtime, ctx: u32, which: usize, msg: &str) -> Value {
    let ctor = with_ctx(ctx, |c| c.errors.get(which).copied());
    let m = rt.new_string(msg);
    match ctor {
        Some(r) => {
            let f = rt.rooted(r);
            match rt.construct(f, &[m]) {
                Ok(v) => v,
                Err(e) => e.value,
            }
        }
        None => rt.type_error(msg),
    }
}

fn compile_error(rt: &mut Runtime, ctx: u32, msg: &str) -> Value {
    wasm_error(rt, ctx, 0, &format!("WebAssembly.Module(): {msg}"))
}

fn link_error(rt: &mut Runtime, ctx: u32, msg: &str) -> Value {
    wasm_error(rt, ctx, 1, &format!("WebAssembly.Instance(): {msg}"))
}

/// Converte um trap (ou exceção) do wasm no valor JS a lançar.
fn trap_value(rt: &mut Runtime, ctx: u32, t: Trap) -> Value {
    match t {
        Trap::Host(id) => match with_ctx(ctx, |c| c.thrown.remove(&id)) {
            Some(r) => {
                let v = rt.rooted(r);
                rt.unroot(r);
                v
            }
            None => wasm_error(rt, ctx, 2, "host exception"),
        },
        Trap::Exception(exn) => exception_object(rt, ctx, exn),
        Trap::StackOverflow => rt.range_error("Maximum call stack size exceeded"),
        t => wasm_error(rt, ctx, 2, &t.to_string()),
    }
}

// ----------------------------------------------------- objetos e entradas

fn host_id(ctx: u32, entry: u32) -> u64 {
    ((ctx as u64) << 32) | entry as u64
}

/// Entrada de `v` se for um objeto desta API, deste contexto e do tipo
/// pedido.
fn entry_of(rt: &Runtime, ctx: u32, v: Value, kind: u8) -> Option<u32> {
    let (tag, id) = rt.host_data(v)?;
    if tag != TAG_WASM || (id >> 32) as u32 != ctx {
        return None;
    }
    let e = id as u32;
    with_ctx(ctx, |c| {
        c.entries
            .get(e as usize)
            .is_some_and(|x| x.obj.kind() == kind)
            .then_some(e)
    })
}

fn need(rt: &mut Runtime, ctx: u32, v: Value, kind: u8, what: &str) -> Result<u32, Value> {
    entry_of(rt, ctx, v, kind)
        .ok_or_else(|| rt.type_error(&format!("Argument must be a WebAssembly.{what}")))
}

/// Cria a entrada e o objeto JS (com o protótipo dado ou o padrão).
fn new_entry(rt: &mut Runtime, ctx: u32, obj: Obj, proto: Option<Value>) -> Value {
    let kind = obj.kind();
    let (e, def) = with_ctx(ctx, |c| {
        let e = c.entries.len() as u32;
        match &obj {
            Obj::Memory { mem, .. } => {
                c.by_ptr.insert(Rc::as_ptr(mem) as *const u8 as usize, e);
            }
            Obj::Table(t) => {
                c.by_ptr.insert(Rc::as_ptr(t) as *const u8 as usize, e);
            }
            Obj::Global(g) => {
                c.by_ptr.insert(Rc::as_ptr(g) as *const u8 as usize, e);
            }
            Obj::Tag(t) => {
                c.by_ptr.insert(Rc::as_ptr(t) as *const u8 as usize, e);
            }
            Obj::Exception(r) => {
                c.by_exn.insert(*r, e);
            }
            _ => {}
        }
        c.entries.push(Entry { obj, js: None });
        (e, c.protos.get(kind as usize).copied().flatten())
    });
    let proto = match proto {
        Some(p @ Value::Object(_)) => Some(p),
        _ => def.map(|r| rt.rooted(r)),
    };
    let o = rt.new_host_object(TAG_WASM, host_id(ctx, e), proto);
    let idx = E::object_index(o);
    with_ctx(ctx, |c| c.entries[e as usize].js = idx);
    o
}

/// Objeto JS da entrada (recria se o antigo foi coletado).
fn js_of(rt: &mut Runtime, ctx: u32, e: u32) -> Value {
    let (idx, kind) = with_ctx(ctx, |c| {
        let x = &c.entries[e as usize];
        (x.js, x.obj.kind())
    });
    if let Some(v) = idx.and_then(|i| E::object_from_index(rt, i)) {
        if rt.host_data(v) == Some((TAG_WASM, host_id(ctx, e))) {
            return v;
        }
    }
    let proto =
        with_ctx(ctx, |c| c.protos.get(kind as usize).copied().flatten()).map(|r| rt.rooted(r));
    let o = rt.new_host_object(TAG_WASM, host_id(ctx, e), proto);
    let idx = E::object_index(o);
    with_ctx(ctx, |c| c.entries[e as usize].js = idx);
    o
}

fn ptr_obj(rt: &mut Runtime, ctx: u32, ptr: usize, make: impl FnOnce() -> Obj) -> Value {
    match with_ctx(ctx, |c| c.by_ptr.get(&ptr).copied()) {
        Some(e) => js_of(rt, ctx, e),
        None => new_entry(rt, ctx, make(), None),
    }
}

fn exception_object(rt: &mut Runtime, ctx: u32, exn: u64) -> Value {
    match with_ctx(ctx, |c| c.by_exn.get(&exn).copied()) {
        Some(e) => js_of(rt, ctx, e),
        None => new_entry(rt, ctx, Obj::Exception(exn), None),
    }
}

fn extern_value(rt: &mut Runtime, ctx: u32, x: &Extern) -> Value {
    match x {
        Extern::Func(f) => func_wrapper(rt, ctx, f.addr),
        Extern::Memory(m) => {
            let m2 = m.clone();
            ptr_obj(rt, ctx, Rc::as_ptr(m) as *const u8 as usize, || {
                Obj::Memory {
                    mem: m2,
                    buffer: None,
                }
            })
        }
        Extern::Table(t) => {
            let t2 = t.clone();
            ptr_obj(rt, ctx, Rc::as_ptr(t) as *const u8 as usize, || {
                Obj::Table(t2)
            })
        }
        Extern::Global(g) => {
            let g2 = g.clone();
            ptr_obj(rt, ctx, Rc::as_ptr(g) as *const u8 as usize, || {
                Obj::Global(g2)
            })
        }
        Extern::Tag(t) => {
            let t2 = t.clone();
            ptr_obj(rt, ctx, Rc::as_ptr(t) as *const u8 as usize, || {
                Obj::Tag(t2)
            })
        }
    }
}

// ------------------------------------------------------- funções exportadas

/// A função JS que embrulha a função wasm de endereço `addr` (sempre a
/// mesma para o mesmo endereço).
fn func_wrapper(rt: &mut Runtime, ctx: u32, addr: u32) -> Value {
    if let Some(r) = with_ctx(ctx, |c| c.wrappers.get(&addr).copied()) {
        return rt.rooted(r);
    }
    let (n_params, name) = with_ctx(ctx, |c| {
        let f = c.store.func(addr);
        let name = match &f.kind {
            // O nome é o índice no espaço de funções (importadas primeiro).
            rush_wasm::FuncKind::Wasm { inst, index } => {
                let imported = inst.upgrade().map_or(0, |i| i.module.module.n_func_imports);
                (index + imported).to_string()
            }
            rush_wasm::FuncKind::Host(_) => addr.to_string(),
        };
        (f.ty.params.len() as u32, name)
    });
    let data = Value::Number(ctx as f64 * 4294967296.0 + addr as f64);
    let f = rt.new_function_with_data(&name, call_export, n_params, data);
    let r = rt.root(f);
    let idx = E::object_index(f).unwrap_or(u32::MAX);
    with_ctx(ctx, |c| {
        c.wrappers.insert(addr, r);
        c.wrapper_addr.insert(idx, addr);
    });
    f
}

fn call_export(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let d = match rt.callee_data() {
        Value::Number(n) => n,
        _ => 0.0,
    };
    let ctx = (d / 4294967296.0) as u32;
    let addr = (d - ctx as f64 * 4294967296.0) as u32;
    let (store, f) = with_ctx(ctx, |c| (c.store.clone(), c.store.func(addr)));
    let mut raw = Vec::with_capacity(f.ty.params.len());
    for (i, &t) in f.ty.params.iter().enumerate() {
        let v = to_wasm(rt, ctx, arg(args, i), t)?;
        v.push_slots(&mut raw);
    }
    let mut host = JsHost { rt, ctx };
    let out = store.invoke_raw(&mut host, &f, &raw);
    let rt = host.rt;
    let out = out.map_err(|t| trap_value(rt, ctx, t))?;
    results_to_js(rt, ctx, &f.ty.results, &out)
}

fn results_to_js(rt: &mut Runtime, ctx: u32, tys: &[ValType], out: &[u64]) -> R {
    let mut vals = Vec::with_capacity(tys.len());
    let mut k = 0;
    for &t in tys {
        let v = Val::from_slots(t, &out[k..]);
        k += t.slots() as usize;
        vals.push(to_js(rt, ctx, v)?);
    }
    Ok(match vals.len() {
        0 => Value::Undefined,
        1 => vals[0],
        _ => rt.new_array(&vals),
    })
}

// ----------------------------------------------------- conversão de valores

/// `ToWebAssemblyValue`.
fn to_wasm(rt: &mut Runtime, ctx: u32, v: Value, t: ValType) -> Result<Val, Value> {
    Ok(match t {
        ValType::I32 => Val::I32(E::to_int32(rt, v)?),
        ValType::I64 => Val::I64(E::to_big_int64(rt, v)?),
        ValType::F32 => Val::F32((E::to_number(rt, v)? as f32).to_bits()),
        ValType::F64 => Val::F64(E::to_number(rt, v)?.to_bits()),
        ValType::V128 => {
            return Err(rt.type_error("type incompatibility when transforming from/to JS"))
        }
        ValType::ExnRef => {
            if matches!(v, Value::Null) {
                Val::ExnRef(0)
            } else {
                return Err(rt.type_error("type incompatibility when transforming from/to JS"));
            }
        }
        ValType::FuncRef => {
            if matches!(v, Value::Null) {
                return Ok(Val::FuncRef(0));
            }
            let addr =
                E::object_index(v).and_then(|i| with_ctx(ctx, |c| c.wrapper_addr.get(&i).copied()));
            match addr {
                Some(a) => Val::FuncRef(a as u64 + 1),
                None => return Err(rt.type_error(
                    "type incompatibility when transforming from/to JS: not a WebAssembly function",
                )),
            }
        }
        ValType::ExternRef => {
            if matches!(v, Value::Null) {
                return Ok(Val::ExternRef(0));
            }
            let idx = E::object_index(v);
            if let Some(i) = idx {
                if let Some(id) = with_ctx(ctx, |c| c.extern_by_obj.get(&i).copied()) {
                    return Ok(Val::ExternRef(id as u64 + 1));
                }
            }
            let r = rt.root(v);
            let id = with_ctx(ctx, |c| {
                let id = c.externs.len() as u32;
                c.externs.push(r);
                if let Some(i) = idx {
                    c.extern_by_obj.insert(i, id);
                }
                id
            });
            Val::ExternRef(id as u64 + 1)
        }
    })
}

/// `ToJSValue`.
fn to_js(rt: &mut Runtime, ctx: u32, v: Val) -> R {
    Ok(match v {
        Val::I32(x) => Value::Number(x as f64),
        Val::I64(x) => E::bigint_from_i64(rt, x),
        Val::F32(b) => Value::Number(f32::from_bits(b) as f64),
        Val::F64(b) => Value::Number(f64::from_bits(b)),
        Val::FuncRef(0) | Val::ExternRef(0) | Val::ExnRef(0) => Value::Null,
        Val::FuncRef(a) => func_wrapper(rt, ctx, (a - 1) as u32),
        Val::ExternRef(i) => match with_ctx(ctx, |c| c.externs.get((i - 1) as usize).copied()) {
            Some(r) => rt.rooted(r),
            None => Value::Undefined,
        },
        Val::V128(_) | Val::ExnRef(_) => {
            return Err(rt.type_error("type incompatibility when transforming from/to JS"))
        }
    })
}

fn val_type(rt: &mut Runtime, s: &str) -> Result<ValType, Value> {
    Ok(match s {
        "i32" => ValType::I32,
        "i64" => ValType::I64,
        "f32" => ValType::F32,
        "f64" => ValType::F64,
        "v128" => ValType::V128,
        "anyfunc" | "funcref" => ValType::FuncRef,
        "externref" => ValType::ExternRef,
        "exnref" => ValType::ExnRef,
        _ => return Err(rt.type_error(&format!("invalid value type '{s}'"))),
    })
}

fn type_name(t: ValType) -> &'static str {
    match t {
        ValType::I32 => "i32",
        ValType::I64 => "i64",
        ValType::F32 => "f32",
        ValType::F64 => "f64",
        ValType::V128 => "v128",
        ValType::FuncRef => "funcref",
        ValType::ExternRef => "externref",
        ValType::ExnRef => "exnref",
    }
}

/// Valor padrão de um tipo quando o JS não passa nenhum (`externref` vira
/// `undefined`, como manda a API).
fn default_value(rt: &mut Runtime, ctx: u32, t: ValType) -> Result<Val, Value> {
    if t == ValType::ExternRef {
        to_wasm(rt, ctx, Value::Undefined, t)
    } else {
        Ok(Val::default_of(t))
    }
}

// ------------------------------------------------------------- o embutidor

/// Atende as chamadas do wasm a funções JS importadas.
struct JsHost<'a> {
    rt: &'a mut Runtime,
    ctx: u32,
}

impl JsHost<'_> {
    /// Guarda o valor lançado pelo JS para relançá-lo do outro lado.
    fn throw(&mut self, v: Value) -> Trap {
        if let Some(e) = entry_of(self.rt, self.ctx, v, K_EXCEPTION) {
            if let Some(exn) = with_ctx(self.ctx, |c| match c.entries[e as usize].obj {
                Obj::Exception(x) => Some(x),
                _ => None,
            }) {
                return Trap::Exception(exn);
            }
        }
        let r = self.rt.root(v);
        let id = with_ctx(self.ctx, |c| {
            let id = c.next_thrown;
            c.next_thrown += 1;
            c.thrown.insert(id, r);
            id
        });
        Trap::Host(id)
    }
}

impl Host for JsHost<'_> {
    fn call(
        &mut self,
        _: &Store,
        id: u64,
        func: &Rc<Func>,
        args: &[u64],
        results: &mut [u64],
    ) -> Result<(), Trap> {
        let ctx = self.ctx;
        let Some(r) = with_ctx(ctx, |c| c.host_funcs.get(id as usize).copied()) else {
            return Err(Trap::Message("unknown host function".into()));
        };
        let callee = self.rt.rooted(r);
        let mut jsargs = Vec::with_capacity(func.ty.params.len());
        let mut k = 0;
        for &t in &func.ty.params {
            let v = Val::from_slots(t, &args[k..]);
            k += t.slots() as usize;
            match to_js(self.rt, ctx, v) {
                Ok(j) => jsargs.push(j),
                Err(e) => return Err(self.throw(e)),
            }
        }
        let ret = match self.rt.call(callee, Value::Undefined, &jsargs) {
            Ok(v) => v,
            Err(e) => return Err(self.throw(e.value)),
        };
        let tys = &func.ty.results;
        let vals: Vec<Value> = match tys.len() {
            0 => return Ok(()),
            1 => vec![ret],
            n => {
                if !E::is_array(self.rt, ret) {
                    let e = self.rt.type_error("multi-value return must be an iterable");
                    return Err(self.throw(e));
                }
                let v = E::array_values(self.rt, ret);
                if v.len() != n {
                    let e = self.rt.type_error("multi-return length mismatch");
                    return Err(self.throw(e));
                }
                v
            }
        };
        let mut out = Vec::with_capacity(results.len());
        for (v, &t) in vals.into_iter().zip(tys) {
            match to_wasm(self.rt, ctx, v, t) {
                Ok(x) => x.push_slots(&mut out),
                Err(e) => return Err(self.throw(e)),
            }
        }
        results.copy_from_slice(&out[..results.len()]);
        Ok(())
    }
}

// ------------------------------------------------------------- nativas

/// `W.setup(CompileError, LinkError, RuntimeError, protos)`: `protos` é a
/// lista de protótipos na ordem dos tipos (Module, Instance, Memory, Table,
/// Global, Tag, Exception).
fn setup(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let errs: Vec<Root> = (0..3).map(|i| rt.root(arg(args, i))).collect();
    let list = E::array_values(rt, arg(args, 3));
    let protos: Vec<Option<Root>> = (0..N_KINDS)
        .map(|i| {
            list.get(i)
                .copied()
                .filter(|v| matches!(v, Value::Object(_)))
                .map(|v| rt.root(v))
        })
        .collect();
    with_ctx(ctx, |c| {
        c.errors = errs;
        c.protos = protos;
    });
    Ok(Value::Undefined)
}

fn bytes_arg(rt: &mut Runtime, v: Value) -> Result<Vec<u8>, Value> {
    E::buffer_bytes(rt, v).ok_or_else(|| rt.type_error("Argument 0 must be a buffer source"))
}

/// `W.validate(bytes)`.
fn validate(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let b = bytes_arg(rt, arg(args, 0))?;
    Ok(Value::Bool(rush_wasm::validate(&b).is_ok()))
}

/// `W.compile(bytes, proto)` → `WebAssembly.Module`.
fn compile(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    if with_ctx(ctx, |c| c.may_compile).is_some_and(|ok| !ok()) {
        return Err(compile_error(
            rt,
            ctx,
            "Refused to compile WebAssembly because of the page's Content Security Policy",
        ));
    }
    let b = bytes_arg(rt, arg(args, 0))?;
    match CompiledModule::new(&b) {
        Ok(m) => Ok(new_entry(rt, ctx, Obj::Module(m), Some(arg(args, 1)))),
        Err(e) => Err(compile_error(rt, ctx, &e.to_string())),
    }
}

fn module_of(rt: &mut Runtime, ctx: u32, v: Value) -> Result<Rc<CompiledModule>, Value> {
    let e = need(rt, ctx, v, K_MODULE, "Module")?;
    Ok(with_ctx(ctx, |c| match &c.entries[e as usize].obj {
        Obj::Module(m) => m.clone(),
        _ => unreachable!(),
    }))
}

fn kind_name(k: ExternKind) -> &'static str {
    match k {
        ExternKind::Func => "function",
        ExternKind::Table => "table",
        ExternKind::Memory => "memory",
        ExternKind::Global => "global",
        ExternKind::Tag => "tag",
    }
}

fn record(rt: &mut Runtime, fields: &[(&str, &str)]) -> Value {
    let o = rt.new_object();
    for (k, v) in fields {
        let s = rt.new_string(v);
        E::define_value(rt, o, k, s, true);
    }
    o
}

/// `W.imports(module)` → `[{module, name, kind}]`.
fn module_imports(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let m = module_of(rt, ctx, arg(args, 0))?;
    let mut out = Vec::new();
    for im in &m.module.imports {
        let o = record(
            rt,
            &[
                ("module", &im.module),
                ("name", &im.name),
                ("kind", kind_name(im.desc.kind())),
            ],
        );
        out.push(o);
    }
    Ok(rt.new_array(&out))
}

/// `W.exports(module)` → `[{name, kind}]`.
fn module_exports(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let m = module_of(rt, ctx, arg(args, 0))?;
    let mut out = Vec::new();
    for ex in &m.module.exports {
        let o = record(rt, &[("name", &ex.name), ("kind", kind_name(ex.kind))]);
        out.push(o);
    }
    Ok(rt.new_array(&out))
}

/// `W.customSections(module, name)` → `[ArrayBuffer]`.
fn module_custom(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let m = module_of(rt, ctx, arg(args, 0))?;
    let name = rt.to_rust_string(arg(args, 1)).map_err(|e| e.value)?;
    let mut out = Vec::new();
    for (n, data) in &m.module.customs {
        if *n == name {
            let u8a = E::new_uint8_array(rt, data)?;
            let buf = rt.get(u8a, "buffer").map_err(|e| e.value)?;
            out.push(buf);
        }
    }
    Ok(rt.new_array(&out))
}

/// `W.instantiate(module, values, proto)`: `values` traz o valor de cada
/// import, na ordem da seção de imports (o JS já leu o objeto de imports).
fn instantiate(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let m = module_of(rt, ctx, arg(args, 0))?;
    let vals = E::array_values(rt, arg(args, 1));
    let store = with_ctx(ctx, |c| c.store.clone());
    let mut imports = Vec::with_capacity(m.module.imports.len());
    for (i, im) in m.module.imports.iter().enumerate() {
        let v = vals.get(i).copied().unwrap_or(Value::Undefined);
        let what = format!("Import #{i} \"{}\" \"{}\"", im.module, im.name);
        let x = match &im.desc {
            rush_wasm::module::ImportDesc::Func(ti) => {
                if !E::is_callable(rt, v) {
                    return Err(link_error(
                        rt,
                        ctx,
                        &format!("{what}: function import requires a callable"),
                    ));
                }
                let wrapped = E::object_index(v)
                    .and_then(|o| with_ctx(ctx, |c| c.wrapper_addr.get(&o).copied()));
                match wrapped {
                    Some(a) => Extern::Func(store.func(a)),
                    None => {
                        let ty = m.module.types[*ti as usize].clone();
                        let r = rt.root(v);
                        let id = with_ctx(ctx, |c| {
                            c.host_funcs.push(r);
                            c.host_funcs.len() as u64 - 1
                        });
                        Extern::Func(store.host_func(ty, id))
                    }
                }
            }
            rush_wasm::module::ImportDesc::Memory(_) => match entry_of(rt, ctx, v, K_MEMORY) {
                Some(e) => with_ctx(ctx, |c| match &c.entries[e as usize].obj {
                    Obj::Memory { mem, .. } => Extern::Memory(mem.clone()),
                    _ => unreachable!(),
                }),
                None => {
                    return Err(link_error(
                        rt,
                        ctx,
                        &format!("{what}: memory import must be a WebAssembly.Memory object"),
                    ))
                }
            },
            rush_wasm::module::ImportDesc::Table(_) => match entry_of(rt, ctx, v, K_TABLE) {
                Some(e) => with_ctx(ctx, |c| match &c.entries[e as usize].obj {
                    Obj::Table(t) => Extern::Table(t.clone()),
                    _ => unreachable!(),
                }),
                None => {
                    return Err(link_error(
                        rt,
                        ctx,
                        &format!("{what}: table import requires a WebAssembly.Table"),
                    ))
                }
            },
            rush_wasm::module::ImportDesc::Tag(_) => match entry_of(rt, ctx, v, K_TAG) {
                Some(e) => with_ctx(ctx, |c| match &c.entries[e as usize].obj {
                    Obj::Tag(t) => Extern::Tag(t.clone()),
                    _ => unreachable!(),
                }),
                None => {
                    return Err(link_error(
                        rt,
                        ctx,
                        &format!("{what}: tag import requires a WebAssembly.Tag"),
                    ))
                }
            },
            rush_wasm::module::ImportDesc::Global(gt) => match entry_of(rt, ctx, v, K_GLOBAL) {
                Some(e) => with_ctx(ctx, |c| match &c.entries[e as usize].obj {
                    Obj::Global(g) => Extern::Global(g.clone()),
                    _ => unreachable!(),
                }),
                None => {
                    let ok = match gt.ty {
                        ValType::I64 => matches!(v, Value::BigInt(_)),
                        ValType::I32 | ValType::F32 | ValType::F64 => matches!(v, Value::Number(_)),
                        ValType::V128 | ValType::ExnRef => false,
                        ValType::FuncRef | ValType::ExternRef => true,
                    };
                    if !ok || gt.mutable {
                        return Err(link_error(
                            rt,
                            ctx,
                            &format!("{what}: global import must be a number, valid Wasm reference, or WebAssembly.Global object"),
                        ));
                    }
                    let val = match to_wasm(rt, ctx, v, gt.ty) {
                        Ok(x) => x,
                        Err(_) => {
                            return Err(link_error(
                                rt,
                                ctx,
                                &format!("{what}: imported global value has the wrong type"),
                            ))
                        }
                    };
                    Extern::Global(Global::new(*gt, val))
                }
            },
        };
        imports.push(x);
    }
    let mut host = JsHost { rt, ctx };
    let r = store.instantiate(&mut host, &m, &imports);
    let rt = host.rt;
    match r {
        Ok(inst) => Ok(new_entry(
            rt,
            ctx,
            Obj::Instance {
                inst,
                exports: None,
            },
            Some(arg(args, 2)),
        )),
        Err(InstantiateError::Link(msg)) => Err(link_error(rt, ctx, &msg)),
        Err(InstantiateError::Trap(t)) => Err(trap_value(rt, ctx, t)),
    }
}

/// `W.instExports(instance)`: o objeto `exports` (o JS o congela).
fn inst_exports(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let e = need(rt, ctx, arg(args, 0), K_INSTANCE, "Instance")?;
    let (inst, cached) = with_ctx(ctx, |c| match &c.entries[e as usize].obj {
        Obj::Instance { inst, exports } => (inst.clone(), *exports),
        _ => unreachable!(),
    });
    if let Some(r) = cached {
        return Ok(rt.rooted(r));
    }
    let o = E::new_object_with_proto(rt, Value::Null);
    for (name, x) in &inst.exports {
        let v = extern_value(rt, ctx, x);
        E::define_value(rt, o, name, v, true);
    }
    let r = rt.root(o);
    with_ctx(ctx, |c| {
        if let Obj::Instance { exports, .. } = &mut c.entries[e as usize].obj {
            *exports = Some(r);
        }
    });
    Ok(o)
}

fn u32_arg(rt: &mut Runtime, v: Value) -> Result<u32, Value> {
    let n = E::to_number(rt, v)?;
    if !n.is_finite() || n < 0.0 || n > u32::MAX as f64 {
        return Err(rt.type_error("value must be an unsigned 32-bit integer"));
    }
    Ok(n as u32)
}

fn opt_u32(rt: &mut Runtime, v: Value) -> Result<Option<u32>, Value> {
    if v.is_undefined() {
        Ok(None)
    } else {
        u32_arg(rt, v).map(Some)
    }
}

/// `W.memNew(initial, maximum, proto)`.
fn mem_new(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let initial = u32_arg(rt, arg(args, 0))?;
    let max = opt_u32(rt, arg(args, 1))?;
    if initial as u64 > rush_wasm::MAX_PAGES {
        return Err(rt.range_error(
            "WebAssembly.Memory(): Property 'initial': value is above the upper bound",
        ));
    }
    if let Some(m) = max {
        if (m as u64) > rush_wasm::MAX_PAGES || m < initial {
            return Err(
                rt.range_error("WebAssembly.Memory(): Property 'maximum': value is out of range")
            );
        }
    }
    let ty = MemType {
        limits: Limits {
            min: initial as u64,
            max: max.map(u64::from),
        },
        shared: false,
    };
    let mem = Memory::new(ty)
        .map_err(|_| rt.range_error("WebAssembly.Memory(): could not allocate memory"))?;
    Ok(new_entry(
        rt,
        ctx,
        Obj::Memory { mem, buffer: None },
        Some(arg(args, 2)),
    ))
}

fn memory_of(rt: &mut Runtime, ctx: u32, v: Value) -> Result<(u32, Rc<Memory>), Value> {
    let e = need(rt, ctx, v, K_MEMORY, "Memory")?;
    Ok((
        e,
        with_ctx(ctx, |c| match &c.entries[e as usize].obj {
            Obj::Memory { mem, .. } => mem.clone(),
            _ => unreachable!(),
        }),
    ))
}

/// `W.memBuffer(memory)`: o `ArrayBuffer` sobre a memória linear (o mesmo
/// até a memória crescer).
fn mem_buffer(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let (e, mem) = memory_of(rt, ctx, arg(args, 0))?;
    let cached = with_ctx(ctx, |c| match &c.entries[e as usize].obj {
        Obj::Memory { buffer, .. } => *buffer,
        _ => None,
    });
    if let Some(r) = cached {
        let b = rt.rooted(r);
        if E::external_buffer_is(rt, b, &mem.data) {
            return Ok(b);
        }
        E::detach_array_buffer(rt, b);
        rt.unroot(r);
    }
    let b = E::new_external_array_buffer(rt, mem.data.clone());
    let r = rt.root(b);
    with_ctx(ctx, |c| {
        if let Obj::Memory { buffer, .. } = &mut c.entries[e as usize].obj {
            *buffer = Some(r);
        }
    });
    Ok(b)
}

/// `W.memGrow(memory, delta)` → tamanho antigo em páginas.
fn mem_grow(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let (e, mem) = memory_of(rt, ctx, arg(args, 0))?;
    let delta = u32_arg(rt, arg(args, 1))?;
    let old = mem
        .grow(delta)
        .ok_or_else(|| rt.range_error("WebAssembly.Memory.grow(): Maximum memory size exceeded"))?;
    // O buffer antigo é desligado mesmo com delta 0.
    if let Some(r) = with_ctx(ctx, |c| match &mut c.entries[e as usize].obj {
        Obj::Memory { buffer, .. } => buffer.take(),
        _ => None,
    }) {
        let b = rt.rooted(r);
        E::detach_array_buffer(rt, b);
        rt.unroot(r);
    }
    Ok(Value::Number(old as f64))
}

fn table_of(rt: &mut Runtime, ctx: u32, v: Value) -> Result<Rc<Table>, Value> {
    let e = need(rt, ctx, v, K_TABLE, "Table")?;
    Ok(with_ctx(ctx, |c| match &c.entries[e as usize].obj {
        Obj::Table(t) => t.clone(),
        _ => unreachable!(),
    }))
}

fn elem_value(rt: &mut Runtime, ctx: u32, t: ValType, v: Value, has: bool) -> Result<u64, Value> {
    let x = if has {
        to_wasm(rt, ctx, v, t)?
    } else {
        default_value(rt, ctx, t)?
    };
    Ok(x.to_bits() as u64)
}

/// `W.tableNew(element, initial, maximum, value, hasValue, proto)`.
fn table_new(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let el = rt.to_rust_string(arg(args, 0)).map_err(|e| e.value)?;
    let elem = match el.as_str() {
        "anyfunc" | "funcref" => ValType::FuncRef,
        "externref" => ValType::ExternRef,
        _ => return Err(rt.type_error("WebAssembly.Table(): Descriptor property 'element' must be a WebAssembly reference type")),
    };
    let initial = u32_arg(rt, arg(args, 1))?;
    let max = opt_u32(rt, arg(args, 2))?;
    if initial as u64 > rush_wasm::MAX_TABLE {
        return Err(rt.range_error(
            "WebAssembly.Table(): Property 'initial': value is above the upper bound",
        ));
    }
    if max.is_some_and(|m| m < initial) {
        return Err(
            rt.range_error("WebAssembly.Table(): Property 'maximum': value is below 'initial'")
        );
    }
    let init = elem_value(
        rt,
        ctx,
        elem,
        arg(args, 3),
        matches!(arg(args, 4), Value::Bool(true)),
    )?;
    let ty = TableType {
        elem,
        limits: Limits {
            min: initial as u64,
            max: max.map(u64::from),
        },
    };
    let t = Table::new(ty, init)
        .map_err(|_| rt.range_error("WebAssembly.Table(): could not allocate table"))?;
    Ok(new_entry(rt, ctx, Obj::Table(t), Some(arg(args, 5))))
}

fn table_length(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let t = table_of(rt, ctx, arg(args, 0))?;
    Ok(Value::Number(t.size() as f64))
}

fn table_get(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let t = table_of(rt, ctx, arg(args, 0))?;
    let i = u32_arg(rt, arg(args, 1))?;
    let raw = t.elems.borrow().get(i as usize).copied();
    let Some(raw) = raw else {
        return Err(rt.range_error("WebAssembly.Table.get(): invalid address"));
    };
    to_js(rt, ctx, Val::from_slots(t.ty.elem, &[raw, 0]))
}

fn table_set(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let t = table_of(rt, ctx, arg(args, 0))?;
    let i = u32_arg(rt, arg(args, 1))?;
    if i >= t.size() {
        return Err(rt.range_error("WebAssembly.Table.set(): invalid address"));
    }
    let v = elem_value(
        rt,
        ctx,
        t.ty.elem,
        arg(args, 2),
        matches!(arg(args, 3), Value::Bool(true)),
    )?;
    t.elems.borrow_mut()[i as usize] = v;
    Ok(Value::Undefined)
}

fn table_grow(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let t = table_of(rt, ctx, arg(args, 0))?;
    let d = u32_arg(rt, arg(args, 1))?;
    let v = elem_value(
        rt,
        ctx,
        t.ty.elem,
        arg(args, 2),
        matches!(arg(args, 3), Value::Bool(true)),
    )?;
    match t.grow(d, v) {
        Some(old) => Ok(Value::Number(old as f64)),
        None => Err(rt.range_error("WebAssembly.Table.grow(): failed to grow table")),
    }
}

/// `W.globalNew(type, mutable, value, hasValue, proto)`.
fn global_new(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let ts = rt.to_rust_string(arg(args, 0)).map_err(|e| e.value)?;
    let ty = val_type(rt, &ts)?;
    if ty == ValType::ExnRef {
        return Err(rt.type_error("WebAssembly.Global(): invalid value type"));
    }
    let mutable = matches!(arg(args, 1), Value::Bool(true));
    let has = matches!(arg(args, 3), Value::Bool(true)) && !arg(args, 2).is_undefined();
    let v = if !has {
        default_value(rt, ctx, ty)?
    } else if ty == ValType::V128 {
        return Err(rt.type_error("WebAssembly.Global(): cannot initialize a v128 global from JS"));
    } else {
        to_wasm(rt, ctx, arg(args, 2), ty)?
    };
    let g = Global::new(GlobalType { ty, mutable }, v);
    Ok(new_entry(rt, ctx, Obj::Global(g), Some(arg(args, 4))))
}

fn global_of(rt: &mut Runtime, ctx: u32, v: Value) -> Result<Rc<Global>, Value> {
    let e = need(rt, ctx, v, K_GLOBAL, "Global")?;
    Ok(with_ctx(ctx, |c| match &c.entries[e as usize].obj {
        Obj::Global(g) => g.clone(),
        _ => unreachable!(),
    }))
}

fn global_get(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let g = global_of(rt, ctx, arg(args, 0))?;
    to_js(rt, ctx, g.get())
}

fn global_set(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let g = global_of(rt, ctx, arg(args, 0))?;
    if !g.ty.mutable {
        return Err(rt.type_error("Can't set the value of an immutable global."));
    }
    let v = to_wasm(rt, ctx, arg(args, 1), g.ty.ty)?;
    g.set(v);
    Ok(Value::Undefined)
}

/// `W.globalType(global)` → `{value, mutable}`.
fn global_type(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let g = global_of(rt, ctx, arg(args, 0))?;
    let o = record(rt, &[("value", type_name(g.ty.ty))]);
    E::define_value(rt, o, "mutable", Value::Bool(g.ty.mutable), true);
    Ok(o)
}

/// `W.tagNew(parameters, proto)`.
fn tag_new(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let list = E::array_values(rt, arg(args, 0));
    let mut params = Vec::with_capacity(list.len());
    for v in list {
        let s = rt.to_rust_string(v).map_err(|e| e.value)?;
        params.push(val_type(rt, &s)?);
    }
    let tag = with_ctx(ctx, |c| c.store.new_tag(FuncType::new(params, vec![])));
    Ok(new_entry(rt, ctx, Obj::Tag(tag), Some(arg(args, 1))))
}

fn tag_of(rt: &mut Runtime, ctx: u32, v: Value) -> Result<Rc<Tag>, Value> {
    let e = need(rt, ctx, v, K_TAG, "Tag")?;
    Ok(with_ctx(ctx, |c| match &c.entries[e as usize].obj {
        Obj::Tag(t) => t.clone(),
        _ => unreachable!(),
    }))
}

/// `W.tagType(tag)` → `{parameters}`.
fn tag_type(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let t = tag_of(rt, ctx, arg(args, 0))?;
    let names: Vec<Value> =
        t.ty.params
            .iter()
            .map(|&p| rt.new_string(type_name(p)))
            .collect();
    let arr = rt.new_array(&names);
    let o = rt.new_object();
    E::define_value(rt, o, "parameters", arr, true);
    Ok(o)
}

/// `W.exnNew(tag, payload, proto)`.
fn exn_new(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let tag = tag_of(rt, ctx, arg(args, 0))?;
    let vals = E::array_values(rt, arg(args, 1));
    if vals.len() != tag.ty.params.len() {
        return Err(rt.type_error(
            "WebAssembly.Exception(): Number of exception values does not match signature length",
        ));
    }
    let mut payload = Vec::new();
    for (v, &t) in vals.into_iter().zip(&tag.ty.params) {
        to_wasm(rt, ctx, v, t)?.push_slots(&mut payload);
    }
    let exn = with_ctx(ctx, |c| {
        c.store.alloc_exn(Exn {
            tag: tag.addr,
            payload: payload.into(),
        })
    });
    Ok(new_entry(rt, ctx, Obj::Exception(exn), Some(arg(args, 2))))
}

fn exn_of(rt: &mut Runtime, ctx: u32, v: Value) -> Result<Exn, Value> {
    let e = need(rt, ctx, v, K_EXCEPTION, "Exception")?;
    let r = with_ctx(ctx, |c| match &c.entries[e as usize].obj {
        Obj::Exception(r) => c.store.exn(*r),
        _ => None,
    });
    r.ok_or_else(|| rt.type_error("invalid WebAssembly.Exception"))
}

/// `W.exnIs(exception, tag)`.
fn exn_is(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let x = exn_of(rt, ctx, arg(args, 0))?;
    let tag = tag_of(rt, ctx, arg(args, 1))?;
    Ok(Value::Bool(x.tag == tag.addr))
}

/// `W.exnGetArg(exception, tag, index)`.
fn exn_get_arg(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let x = exn_of(rt, ctx, arg(args, 0))?;
    let tag = tag_of(rt, ctx, arg(args, 1))?;
    if x.tag != tag.addr {
        return Err(rt.type_error(
            "WebAssembly.Exception.getArg(): First argument does not match the exception tag",
        ));
    }
    let i = u32_arg(rt, arg(args, 2))? as usize;
    if i >= tag.ty.params.len() {
        return Err(rt.range_error("WebAssembly.Exception.getArg(): Index out of range"));
    }
    let off: usize = tag.ty.params[..i].iter().map(|t| t.slots() as usize).sum();
    let v = Val::from_slots(tag.ty.params[i], &x.payload[off..]);
    to_js(rt, ctx, v)
}

/// `W.kind(v)` → tipo do objeto da API (ou -1).
fn kind(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let v = arg(args, 0);
    let k = match rt.host_data(v) {
        Some((TAG_WASM, id)) if (id >> 32) as u32 == ctx => with_ctx(ctx, |c| {
            c.entries.get(id as u32 as usize).map(|e| e.obj.kind())
        }),
        _ => None,
    };
    Ok(Value::Number(k.map_or(-1.0, |k| k as f64)))
}

/// `W.memInfo(memory)` → `[páginas, máximo ou -1]` (para `toString` e
/// depuração).
fn mem_info(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let ctx = ctx_id(rt);
    let (_, mem) = memory_of(rt, ctx, arg(args, 0))?;
    let max = mem.ty.limits.max.map_or(-1.0, |m| m as f64);
    Ok(rt.new_array(&[Value::Number(mem.pages() as f64), Value::Number(max)]))
}

const WASM_JS: &str = include_str!("wasm.js");

/// Instala `WebAssembly` no global do `rt`. Devolve o guarda do contexto
/// (soltá-lo apaga a loja de wasm).
pub(crate) fn install(rt: &mut Runtime) -> Option<CtxGuard> {
    let id = NEXT_CTX.with(|n| {
        let id = n.get();
        n.set(id.wrapping_add(1).max(1));
        id
    });
    CTXS.with(|c| c.borrow_mut().insert(id, Ctx::default()));
    let guard = CtxGuard(id);
    let w = rt.new_object();
    let data = Value::Number(id as f64);
    for (name, f, len) in [
        ("setup", setup as rush_js::NativeFn, 4),
        ("validate", validate, 1),
        ("compile", compile, 2),
        ("imports", module_imports, 1),
        ("exports", module_exports, 1),
        ("customSections", module_custom, 2),
        ("instantiate", instantiate, 3),
        ("instExports", inst_exports, 1),
        ("memNew", mem_new, 3),
        ("memBuffer", mem_buffer, 1),
        ("memGrow", mem_grow, 2),
        ("memInfo", mem_info, 1),
        ("tableNew", table_new, 6),
        ("tableLength", table_length, 1),
        ("tableGet", table_get, 2),
        ("tableSet", table_set, 4),
        ("tableGrow", table_grow, 4),
        ("globalNew", global_new, 5),
        ("globalGet", global_get, 1),
        ("globalSet", global_set, 2),
        ("globalType", global_type, 1),
        ("tagNew", tag_new, 2),
        ("tagType", tag_type, 1),
        ("exnNew", exn_new, 3),
        ("exnIs", exn_is, 2),
        ("exnGetArg", exn_get_arg, 3),
        ("kind", kind, 1),
    ] {
        let fv = rt.new_function_with_data(name, f, len, data);
        E::define_value(rt, w, name, fv, false);
    }
    let f = match rt.eval_script(WASM_JS, "rush:wasm.js") {
        Ok(f) => f,
        Err(e) => {
            eprintln!("[wasm] wasm.js não compilou: {e}");
            return Some(guard);
        }
    };
    let g = rt.global();
    if let Err(e) = rt.call(f, Value::Undefined, &[w, g]) {
        eprintln!("[wasm] wasm.js falhou: {e}\n{}", e.stack);
    }
    Some(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(rt: &mut Runtime, src: &str) -> String {
        match rt.eval_script(src, "t.js") {
            Ok(v) => rt.display(v),
            Err(e) => format!("erro: {e}"),
        }
    }

    // (module (func (export "add") (param i32 i32) (result i32)
    //   local.get 0 local.get 1 i32.add))
    const ADD: &str = "[0,97,115,109,1,0,0,0,1,7,1,96,2,127,127,1,127,3,2,1,0,7,7,1,3,97,100,100,0,0,10,9,1,7,0,32,0,32,1,106,11]";

    #[test]
    fn modulo_simples() {
        let mut rt = Runtime::new();
        let _g = install(&mut rt);
        let src = format!(
            "var b = new Uint8Array({ADD}); var m = new WebAssembly.Module(b);
             var i = new WebAssembly.Instance(m, {{}});
             [WebAssembly.validate(b), i.exports.add(2, 40), WebAssembly.Module.exports(m)[0].name,
              typeof i.exports.add, i.exports.add === i.exports.add].join()"
        );
        assert_eq!(run(&mut rt, &src), "true,42,add,function,true");
    }

    #[test]
    fn memoria_e_buffer() {
        let mut rt = Runtime::new();
        let _g = install(&mut rt);
        let r = run(
            &mut rt,
            "var m = new WebAssembly.Memory({initial: 1, maximum: 3});
             var b = m.buffer; var u = new Uint8Array(b); u[10] = 7;
             var same = m.buffer === b;
             var old = m.grow(1);
             [same, b.byteLength, m.buffer.byteLength, old, new Uint8Array(m.buffer)[10], u.length].join()",
        );
        assert_eq!(r, "true,0,131072,1,7,0");
    }

    #[test]
    fn erros_e_global() {
        let mut rt = Runtime::new();
        let _g = install(&mut rt);
        let r = run(
            &mut rt,
            "var e1; try { new WebAssembly.Module(new Uint8Array([0,1,2])) } catch (e) { e1 = e instanceof WebAssembly.CompileError }
             var g = new WebAssembly.Global({value: 'i64', mutable: true}, 5n);
             g.value = 7n;
             [e1, typeof g.value, g.value === 7n, WebAssembly.validate(new Uint8Array([1]))].join()",
        );
        assert_eq!(r, "true,bigint,true,false");
    }

    fn wat_bytes(src: &str) -> String {
        let b = rush_wat::parse_module(src).expect("wat");
        format!("new Uint8Array({:?})", b)
    }

    #[test]
    fn imports_excecoes_e_reentrada() {
        let mut rt = Runtime::new();
        let _g = install(&mut rt);
        let bytes = wat_bytes(
            r#"(module
              (import "env" "log" (func $log (param i32 i64) (result i32)))
              (import "env" "boom" (func $boom))
              (import "env" "back" (func $back (param i32) (result i32)))
              (tag $t (export "t") (param i32))
              (memory (export "mem") 1)
              (table (export "tab") 2 funcref)
              (global (export "g") (mut i32) (i32.const 3))
              (elem (i32.const 0) $sq)
              (func $sq (export "sq") (param i32) (result i32) (i32.mul (local.get 0) (local.get 0)))
              (func (export "callLog") (result i32) (call $log (i32.const 5) (i64.const -2)))
              (func (export "big") (param i64) (result i64) (i64.add (local.get 0) (i64.const 1)))
              (func (export "throwIt") (throw $t (i32.const 9)))
              (func (export "catchJs") (result i32)
                (block $h (try_table (catch_all $h) (call $boom)) (return (i32.const 0)))
                (i32.const 1))
              (func (export "reenter") (param i32) (result i32) (call $back (local.get 0)))
              (func (export "trap") (unreachable))
              (func (export "store") (param i32 i32) (i32.store (local.get 0) (local.get 1)))
              (func (export "pair") (result i32 i64) (i32.const 1) (i64.const 2)))"#,
        );
        let src = format!(
            "var out = [];
             var inst = new WebAssembly.Instance(new WebAssembly.Module({bytes}), {{ env: {{
               log: function (a, b) {{ out.push('log:' + a + ':' + typeof b + ':' + b); return 11; }},
               boom: function () {{ throw new Error('js'); }},
               back: function (x) {{ return x > 0 ? inst.exports.reenter(x - 1) + 1 : 100; }}
             }} }});
             var e = inst.exports;
             out.push(e.callLog());
             out.push(e.big(41n) === 42n);
             try {{ e.throwIt(); }} catch (x) {{ out.push(x instanceof WebAssembly.Exception, x.is(e.t), x.getArg(e.t, 0)); }}
             out.push(e.catchJs());
             out.push(e.reenter(5));
             try {{ e.trap(); }} catch (x) {{ out.push(x instanceof WebAssembly.RuntimeError, x.message); }}
             e.store(8, 0x01020304);
             out.push(new Uint8Array(e.mem.buffer)[8], new DataView(e.mem.buffer).getUint32(8, true));
             out.push(e.tab.get(0) === e.sq, e.tab.get(0)(7), e.tab.get(1));
             e.tab.set(1, e.sq); out.push(e.tab.get(1) === e.sq);
             try {{ e.tab.set(0, function () {{}}); }} catch (x) {{ out.push(x instanceof TypeError); }}
             e.g.value = 8; out.push(e.g.value);
             out.push(e.pair().join('/'));
             out.push(Object.isFrozen(e), Object.keys(e).length, e.sq.length, e.sq.name);
             out.join()",
        );
        assert_eq!(
            run(&mut rt, &src),
            "log:5:bigint:-2,11,true,true,true,9,1,105,true,unreachable,4,16909060,true,49,,true,true,8,1/2,true,13,1,3"
        );
    }

    #[test]
    fn promessas() {
        let mut rt = Runtime::new();
        let _g = install(&mut rt);
        let bytes = wat_bytes(r#"(module (func (export "f") (result i32) (i32.const 7)))"#);
        let src = format!(
            "var r = []; WebAssembly.instantiate({bytes}).then(function (o) {{
               r.push(o.module instanceof WebAssembly.Module, o.instance.exports.f());
               return WebAssembly.instantiate(o.module);
             }}).then(function (i) {{ r.push(i instanceof WebAssembly.Instance); }});
             WebAssembly.compile(new Uint8Array([1,2])).catch(function (e) {{ r.push(e.name); }});
             r"
        );
        let arr = rt.eval_script(&src, "t.js").expect("eval");
        let root = rt.root(arr);
        rt.run_microtasks();
        let arr = rt.rooted(root);
        let s = rt.display(arr);
        assert!(
            s.contains("true, 7, true") || s.contains("true,7,true"),
            "{s}"
        );
        assert!(s.contains("CompileError"), "{s}");
    }
}
