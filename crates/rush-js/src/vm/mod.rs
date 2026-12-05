//! Máquina virtual: o `Runtime` (heap + pilha + frames + realm) e a API
//! pública para o embutidor (o navegador).
//!
//! Os frames de JS ficam num `Vec` (não na pilha do Rust): uma chamada de
//! JS para JS não recursa no Rust. Só funções nativas que chamam de volta o
//! JS (ex.: `Array.prototype.map`) reentram no laço do interpretador. Isso
//! deixa o caminho aberto para suspender frames (geradores, async) no
//! marco 3.

mod call;
mod interp;
pub(crate) mod ops;
pub(crate) mod props;

use std::collections::HashMap;
use std::rc::Rc;

use crate::bytecode::{Code, ScriptInfo};
use crate::heap::{Heap, ObjKind, Object};
use crate::lexer::FastBuild;
use crate::string::JsString;
use crate::value::{EnvRef, Key, ObjRef, StrRef, SymRef, Value};

pub use crate::heap::NativeFn;

pub(crate) type JsResult<T> = Result<T, Value>;

/// Limite de frames de JS (a pilha deles fica no heap do Rust).
const MAX_FRAMES: usize = 10_000;
/// Limite de reentrada nativo → JS (cada uma usa a pilha do Rust).
const MAX_NATIVE_DEPTH: u32 = 200;

pub(crate) struct Frame {
    pub(crate) code: Rc<Code>,
    pub(crate) pc: usize,
    /// Índice do registrador 0 na pilha (callee e this ficam antes).
    pub(crate) base: usize,
    pub(crate) env: Option<EnvRef>,
    pub(crate) this: Value,
    pub(crate) callee: Option<ObjRef>,
    pub(crate) new_target: Value,
    pub(crate) construct: bool,
    pub(crate) derived: bool,
}

pub(crate) struct Handler {
    pub(crate) frame: usize,
    pub(crate) pc: usize,
    pub(crate) sp: usize,
    pub(crate) env: Option<EnvRef>,
}

/// Objetos intrínsecos do realm.
#[derive(Default)]
pub(crate) struct Realm {
    pub(crate) global: Option<ObjRef>,
    pub(crate) object_proto: Option<ObjRef>,
    pub(crate) function_proto: Option<ObjRef>,
    pub(crate) array_proto: Option<ObjRef>,
    pub(crate) string_proto: Option<ObjRef>,
    pub(crate) number_proto: Option<ObjRef>,
    pub(crate) boolean_proto: Option<ObjRef>,
    pub(crate) symbol_proto: Option<ObjRef>,
    pub(crate) error_proto: Option<ObjRef>,
    pub(crate) type_error_proto: Option<ObjRef>,
    pub(crate) range_error_proto: Option<ObjRef>,
    pub(crate) syntax_error_proto: Option<ObjRef>,
    pub(crate) reference_error_proto: Option<ObjRef>,
    pub(crate) eval_error_proto: Option<ObjRef>,
    pub(crate) uri_error_proto: Option<ObjRef>,
    pub(crate) iterator_proto: Option<ObjRef>,
    pub(crate) array_iter_proto: Option<ObjRef>,
    pub(crate) string_iter_proto: Option<ObjRef>,
    pub(crate) array_values: Option<ObjRef>,
    pub(crate) array_iter_next: Option<ObjRef>,
    pub(crate) object_ctor: Option<ObjRef>,
    pub(crate) array_ctor: Option<ObjRef>,
    pub(crate) function_ctor: Option<ObjRef>,
}

impl Realm {
    fn roots(&self) -> impl Iterator<Item = Value> + '_ {
        [
            self.global,
            self.object_proto,
            self.function_proto,
            self.array_proto,
            self.string_proto,
            self.number_proto,
            self.boolean_proto,
            self.symbol_proto,
            self.error_proto,
            self.type_error_proto,
            self.range_error_proto,
            self.syntax_error_proto,
            self.reference_error_proto,
            self.eval_error_proto,
            self.uri_error_proto,
            self.iterator_proto,
            self.array_iter_proto,
            self.string_iter_proto,
            self.array_values,
            self.array_iter_next,
            self.object_ctor,
            self.array_ctor,
            self.function_ctor,
        ]
        .into_iter()
        .flatten()
        .map(Value::Object)
    }
}

/// Símbolos bem conhecidos.
pub(crate) struct Syms {
    pub(crate) iterator: SymRef,
    pub(crate) async_iterator: SymRef,
    pub(crate) has_instance: SymRef,
    pub(crate) to_primitive: SymRef,
    pub(crate) to_string_tag: SymRef,
    pub(crate) species: SymRef,
    pub(crate) is_concat_spreadable: SymRef,
    pub(crate) unscopables: SymRef,
    pub(crate) match_: SymRef,
    pub(crate) match_all: SymRef,
    pub(crate) replace: SymRef,
    pub(crate) search: SymRef,
    pub(crate) split: SymRef,
}

impl Syms {
    fn all(&self) -> [SymRef; 13] {
        [
            self.iterator,
            self.async_iterator,
            self.has_instance,
            self.to_primitive,
            self.to_string_tag,
            self.species,
            self.is_concat_spreadable,
            self.unscopables,
            self.match_,
            self.match_all,
            self.replace,
            self.search,
            self.split,
        ]
    }
}

/// Chaves usadas pelo próprio motor (internadas e fixas).
pub(crate) struct Atoms {
    pub(crate) length: Key,
    pub(crate) prototype: Key,
    pub(crate) constructor: Key,
    pub(crate) name: Key,
    pub(crate) message: Key,
    pub(crate) stack: Key,
    pub(crate) cause: Key,
    pub(crate) to_string: Key,
    pub(crate) value_of: Key,
    pub(crate) next: Key,
    pub(crate) done: Key,
    pub(crate) value: Key,
    pub(crate) get: Key,
    pub(crate) set: Key,
    pub(crate) writable: Key,
    pub(crate) enumerable: Key,
    pub(crate) configurable: Key,
    pub(crate) callee: Key,
    pub(crate) raw: Key,
    pub(crate) return_: Key,
    pub(crate) to_json: Key,
    pub(crate) empty: StrRef,
    /// Resultados de `typeof`: undefined, object, boolean, number, string,
    /// symbol, function, bigint.
    pub(crate) typeofs: [StrRef; 8],
}

/// Nível de uma mensagem do `console`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleLevel {
    Log,
    Info,
    Warn,
    Error,
    Debug,
}

/// Erro de JS que escapou para o embutidor.
#[derive(Clone, Debug)]
pub struct JsError {
    /// `TypeError`, `SyntaxError`... (ou vazio se o valor lançado não é erro).
    pub name: String,
    pub message: String,
    /// Mensagem com a pilha de chamadas (`at f (arquivo:linha:coluna)`).
    pub stack: String,
    /// O valor lançado (válido enquanto alcançável; enraíze se for guardar).
    pub value: Value,
}

impl std::fmt::Display for JsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.stack.is_empty() {
            write!(f, "{}: {}", self.name, self.message)
        } else {
            f.write_str(&self.stack)
        }
    }
}

impl std::error::Error for JsError {}

/// Raiz do embutidor: mantém um valor vivo até `unroot`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Root(u32);

/// Estatísticas de compilação (para `compile_check`).
#[derive(Clone, Copy, Debug, Default)]
pub struct CompileStats {
    pub functions: usize,
    pub ops: usize,
    pub bytecode_bytes: usize,
}

/// Estatísticas do heap.
#[derive(Clone, Copy, Debug, Default)]
pub struct HeapStats {
    pub bytes: usize,
    pub objects: usize,
    pub strings: usize,
    pub envs: usize,
    pub shapes: usize,
    pub collections: u32,
}

type ConsoleFn = Box<dyn FnMut(ConsoleLevel, &str)>;

pub struct Runtime {
    pub(crate) heap: Heap,
    pub(crate) stack: Vec<Value>,
    pub(crate) frames: Vec<Frame>,
    pub(crate) handlers: Vec<Handler>,
    /// pc do frame do topo (os outros frames guardam o seu em `Frame::pc`).
    pub(crate) pc: usize,
    pub(crate) realm: Realm,
    pub(crate) syms: Syms,
    pub(crate) atoms: Atoms,
    /// `let`/`const`/`class` do topo dos scripts (não viram propriedade do
    /// objeto global).
    pub(crate) global_lex: HashMap<Key, (Value, bool), FastBuild>,
    roots: Vec<Option<Value>>,
    free_roots: Vec<u32>,
    /// Valores temporários de funções nativas (descartados na saída delas).
    pub(crate) temp_roots: Vec<Value>,
    pub(crate) native_depth: u32,
    /// `true` enquanto o código em execução é nativo (alocações vão para
    /// `temp_roots`); volta a `false` quando o nativo chama JS.
    pub(crate) in_native: bool,
    /// `new.target` da chamada nativa atual (`Undefined` se não é `new`).
    pub(crate) native_new_target: Value,
    pub(crate) native_callee: Option<ObjRef>,
    console: Option<ConsoleFn>,
    gc_stress: bool,
    /// Registro de `Symbol.for`.
    pub(crate) symbol_registry: Vec<(StrRef, SymRef)>,
    /// Arrays em `join` (evita recursão infinita em estruturas cíclicas).
    pub(crate) join_stack: Vec<ObjRef>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl Runtime {
    pub fn new() -> Runtime {
        let mut heap = Heap::new();
        let mk_sym = |heap: &mut Heap, d: &str| {
            let s = heap.intern_pinned(d);
            heap.alloc_symbol(Some(s), false)
        };
        let syms = Syms {
            iterator: mk_sym(&mut heap, "Symbol.iterator"),
            async_iterator: mk_sym(&mut heap, "Symbol.asyncIterator"),
            has_instance: mk_sym(&mut heap, "Symbol.hasInstance"),
            to_primitive: mk_sym(&mut heap, "Symbol.toPrimitive"),
            to_string_tag: mk_sym(&mut heap, "Symbol.toStringTag"),
            species: mk_sym(&mut heap, "Symbol.species"),
            is_concat_spreadable: mk_sym(&mut heap, "Symbol.isConcatSpreadable"),
            unscopables: mk_sym(&mut heap, "Symbol.unscopables"),
            match_: mk_sym(&mut heap, "Symbol.match"),
            match_all: mk_sym(&mut heap, "Symbol.matchAll"),
            replace: mk_sym(&mut heap, "Symbol.replace"),
            search: mk_sym(&mut heap, "Symbol.search"),
            split: mk_sym(&mut heap, "Symbol.split"),
        };
        let mut k = |s: &str| Key::Str(heap.intern_pinned(s));
        let atoms = Atoms {
            length: k("length"),
            prototype: k("prototype"),
            constructor: k("constructor"),
            name: k("name"),
            message: k("message"),
            stack: k("stack"),
            cause: k("cause"),
            to_string: k("toString"),
            value_of: k("valueOf"),
            next: k("next"),
            done: k("done"),
            value: k("value"),
            get: k("get"),
            set: k("set"),
            writable: k("writable"),
            enumerable: k("enumerable"),
            configurable: k("configurable"),
            callee: k("callee"),
            raw: k("raw"),
            return_: k("return"),
            to_json: k("toJSON"),
            empty: heap.intern_pinned(""),
            typeofs: [
                "undefined",
                "object",
                "boolean",
                "number",
                "string",
                "symbol",
                "function",
                "bigint",
            ]
            .map(|s| heap.intern_pinned(s)),
        };
        let mut rt = Runtime {
            heap,
            stack: Vec::with_capacity(1024),
            frames: Vec::new(),
            handlers: Vec::new(),
            pc: 0,
            realm: Realm::default(),
            syms,
            atoms,
            global_lex: HashMap::default(),
            roots: Vec::new(),
            free_roots: Vec::new(),
            temp_roots: Vec::new(),
            native_depth: 0,
            in_native: false,
            native_new_target: Value::Undefined,
            native_callee: None,
            console: None,
            gc_stress: false,
            symbol_registry: Vec::new(),
            join_stack: Vec::new(),
        };
        crate::builtins::setup(&mut rt);
        rt
    }

    // ------------------------------------------------------------ scripts

    /// Executa um script clássico e devolve o valor de conclusão.
    pub fn eval_script(&mut self, src: &str, filename: &str) -> Result<Value, JsError> {
        let code = self
            .compile_script(src, filename)
            .map_err(|e| self.to_js_error(e))?;
        self.run_code(code).map_err(|e| self.to_js_error(e))
    }

    pub(crate) fn compile_script(&mut self, src: &str, filename: &str) -> JsResult<Rc<Code>> {
        let prog = match crate::parser::parse_script(src) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("{} ({}:{}:{})", e.msg, filename, e.line, e.col);
                return Err(self.syntax_error(&msg));
            }
        };
        let script = Rc::new(ScriptInfo::new(filename, Rc::from(src)));
        match crate::compiler::compile_program(&mut self.heap, &prog, script.clone()) {
            Ok(c) => Ok(c),
            Err(e) => {
                let (l, c) = script.line_col(e.pos);
                let msg = format!("{} ({}:{}:{})", e.msg, filename, l, c);
                Err(self.syntax_error(&msg))
            }
        }
    }

    /// Executa um `Code` de topo de script (sem argumentos, `this` global).
    pub(crate) fn run_code(&mut self, code: Rc<Code>) -> JsResult<Value> {
        let global = Value::Object(self.global_obj());
        self.stack.push(Value::Undefined);
        self.stack.push(global);
        let base = self.stack.len();
        for _ in 0..code.n_regs {
            self.stack.push(Value::Undefined);
        }
        if self.frames.len() >= MAX_FRAMES {
            self.stack.truncate(base - 2);
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        if let Some(f) = self.frames.last_mut() {
            f.pc = self.pc;
        }
        self.frames.push(Frame {
            code,
            pc: 0,
            base,
            env: None,
            this: global,
            callee: None,
            new_target: Value::Undefined,
            construct: false,
            derived: false,
        });
        self.pc = 0;
        let depth = self.frames.len() - 1;
        self.run_from_native(depth)
    }

    /// Compila um script ou módulo inteiro, inclusive todas as funções
    /// internas (que normalmente só compilam na primeira chamada), sem
    /// executar nada. Serve para validar o compilador com código real.
    pub fn compile_check(
        &mut self,
        src: &str,
        filename: &str,
        module: bool,
    ) -> Result<CompileStats, JsError> {
        let prog = if module {
            crate::parser::parse_module(src)
        } else {
            crate::parser::parse_script(src)
        };
        let prog = match prog {
            Ok(p) => p,
            Err(e) => {
                let v = self.syntax_error(&format!("{} ({}:{})", e.msg, e.line, e.col));
                return Err(self.to_js_error(v));
            }
        };
        let script = Rc::new(ScriptInfo::new(filename, Rc::from(src)));
        let fail = |rt: &mut Runtime, e: crate::compiler::CompileError| {
            let (l, c) = script.line_col(e.pos);
            let v = rt.syntax_error(&format!("{} ({filename}:{l}:{c})", e.msg));
            rt.to_js_error(v)
        };
        let top = match crate::compiler::compile_program(&mut self.heap, &prog, script.clone()) {
            Ok(c) => c,
            Err(e) => return Err(fail(self, e)),
        };
        let mut stats = CompileStats::default();
        let mut work = vec![top];
        while let Some(code) = work.pop() {
            stats.functions += 1;
            stats.ops += code.ops.len();
            stats.bytecode_bytes += code.byte_size();
            for f in &code.funcs {
                match crate::compiler::compile_function(&mut self.heap, f) {
                    Ok(c) => work.push(c),
                    Err(e) => return Err(fail(self, e)),
                }
            }
        }
        Ok(stats)
    }

    /// Bytecode de um script e de todas as suas funções, em texto (para
    /// depurar o compilador).
    #[doc(hidden)]
    pub fn dump_bytecode(&mut self, src: &str) -> Result<String, JsError> {
        let top = self
            .compile_script(src, "dump")
            .map_err(|e| self.to_js_error(e))?;
        let mut out = String::new();
        let mut work = vec![top];
        while let Some(code) = work.pop() {
            out.push_str(&format!(
                "== {} (regs {}, params {})\n",
                if code.name.is_empty() {
                    "<top>"
                } else {
                    &code.name
                },
                code.n_regs,
                code.n_params
            ));
            for (i, op) in code.ops.iter().enumerate() {
                out.push_str(&format!("{i:5}  {op:?}\n"));
            }
            for f in &code.funcs {
                if let Ok(c) = crate::compiler::compile_function(&mut self.heap, f) {
                    work.push(c);
                }
            }
        }
        Ok(out)
    }

    // ----------------------------------------------------------- valores

    pub(crate) fn global_obj(&self) -> ObjRef {
        self.realm.global.expect("realm sem objeto global")
    }

    /// O objeto global (`globalThis`).
    pub fn global(&self) -> Value {
        Value::Object(self.global_obj())
    }

    pub fn new_object(&mut self) -> Value {
        let o = self.alloc_obj(Object::new(self.realm.object_proto, ObjKind::Ordinary));
        Value::Object(o)
    }

    pub fn new_array(&mut self, items: &[Value]) -> Value {
        let o = self.alloc_array(items.to_vec());
        Value::Object(o)
    }

    pub fn new_string(&mut self, s: &str) -> Value {
        Value::String(self.alloc_str(JsString::from_str(s)))
    }

    /// Objeto do embutidor com etiqueta e identificador (ex.: nó do DOM).
    pub fn new_host_object(&mut self, tag: u32, id: u64, proto: Option<Value>) -> Value {
        let p = match proto {
            Some(Value::Object(p)) => Some(p),
            Some(_) => None,
            None => self.realm.object_proto,
        };
        Value::Object(self.alloc_obj(Object::new(p, ObjKind::Host { tag, id })))
    }

    /// Etiqueta e identificador de um objeto do embutidor.
    pub fn host_data(&self, v: Value) -> Option<(u32, u64)> {
        match v {
            Value::Object(o) => match self.heap.obj(o).kind {
                ObjKind::Host { tag, id } => Some((tag, id)),
                _ => None,
            },
            _ => None,
        }
    }

    /// Texto de uma string JS (ou `None` se não for string).
    pub fn string_value(&self, v: Value) -> Option<String> {
        match v {
            Value::String(s) => Some(self.heap.str(s).to_rust()),
            _ => None,
        }
    }

    /// ToString do JS (pode chamar `toString` do objeto).
    pub fn to_rust_string(&mut self, v: Value) -> Result<String, JsError> {
        match self.to_string(v) {
            Ok(s) => Ok(self.heap.str(s).to_rust()),
            Err(e) => Err(self.to_js_error(e)),
        }
    }

    /// ToNumber do JS.
    pub fn to_f64(&mut self, v: Value) -> Result<f64, JsError> {
        self.to_number(v).map_err(|e| self.to_js_error(e))
    }

    /// Representação para exibição (como o `console.log`).
    pub fn display(&mut self, v: Value) -> String {
        crate::builtins::console::inspect(self, v)
    }

    pub fn get(&mut self, obj: Value, key: &str) -> Result<Value, JsError> {
        let k = self.heap.key_from_rust(key);
        self.get_prop(obj, k).map_err(|e| self.to_js_error(e))
    }

    pub fn set(&mut self, obj: Value, key: &str, v: Value) -> Result<(), JsError> {
        let k = self.heap.key_from_rust(key);
        self.set_prop(obj, k, v, true)
            .map_err(|e| self.to_js_error(e))
    }

    pub fn get_index(&mut self, obj: Value, i: u32) -> Result<Value, JsError> {
        self.get_prop(obj, Key::Index(i))
            .map_err(|e| self.to_js_error(e))
    }

    /// Cria uma função nativa.
    pub fn new_function(&mut self, name: &str, f: NativeFn, length: u32) -> Value {
        Value::Object(self.make_native(name, f, length, false, Value::Undefined))
    }

    /// Função nativa com um dado associado (ver [`Runtime::callee_data`]).
    pub fn new_function_with_data(
        &mut self,
        name: &str,
        f: NativeFn,
        length: u32,
        data: Value,
    ) -> Value {
        Value::Object(self.make_native(name, f, length, false, data))
    }

    /// Dado associado à função nativa em execução.
    pub fn callee_data(&self) -> Value {
        match self.native_callee {
            Some(o) => match &self.heap.obj(o).kind {
                ObjKind::Native(n) => n.data,
                _ => Value::Undefined,
            },
            None => Value::Undefined,
        }
    }

    /// `true` se a função nativa em execução foi chamada com `new`.
    pub fn is_construct_call(&self) -> bool {
        !self.native_new_target.is_undefined()
    }

    /// Define uma função nativa como propriedade (não enumerável) de `obj`.
    pub fn define_function(&mut self, obj: Value, name: &str, f: NativeFn, length: u32) {
        if let Value::Object(o) = obj {
            let fo = self.make_native(name, f, length, false, Value::Undefined);
            let k = self.heap.key_from_rust(name);
            self.define_data(o, k, Value::Object(fo), crate::heap::HIDDEN);
        }
    }

    pub fn call(&mut self, f: Value, this: Value, args: &[Value]) -> Result<Value, JsError> {
        self.call_function(f, this, args)
            .map_err(|e| self.to_js_error(e))
    }

    pub fn construct(&mut self, f: Value, args: &[Value]) -> Result<Value, JsError> {
        self.construct_with(f, args, f)
            .map_err(|e| self.to_js_error(e))
    }

    /// Cria um TypeError (para funções nativas devolverem em `Err`).
    pub fn type_error(&mut self, msg: &str) -> Value {
        let p = self.realm.type_error_proto;
        self.make_error(p, msg)
    }

    pub fn range_error(&mut self, msg: &str) -> Value {
        let p = self.realm.range_error_proto;
        self.make_error(p, msg)
    }

    pub fn syntax_error(&mut self, msg: &str) -> Value {
        let p = self.realm.syntax_error_proto;
        self.make_error(p, msg)
    }

    pub fn reference_error(&mut self, msg: &str) -> Value {
        let p = self.realm.reference_error_proto;
        self.make_error(p, msg)
    }

    // ------------------------------------------------------------- raízes

    /// Mantém `v` vivo até [`Runtime::unroot`].
    pub fn root(&mut self, v: Value) -> Root {
        if let Some(i) = self.free_roots.pop() {
            self.roots[i as usize] = Some(v);
            return Root(i);
        }
        self.roots.push(Some(v));
        Root((self.roots.len() - 1) as u32)
    }

    pub fn rooted(&self, r: Root) -> Value {
        self.roots
            .get(r.0 as usize)
            .copied()
            .flatten()
            .unwrap_or(Value::Undefined)
    }

    pub fn unroot(&mut self, r: Root) {
        if let Some(slot) = self.roots.get_mut(r.0 as usize) {
            if slot.take().is_some() {
                self.free_roots.push(r.0);
            }
        }
    }

    /// Protege um valor temporário dentro de uma função nativa (solto ao
    /// fim da chamada nativa).
    pub fn temp_root(&mut self, v: Value) -> Value {
        self.temp_roots.push(v);
        v
    }

    // ---------------------------------------------------------------- GC

    /// Coleta de lixo completa (só entre execuções ou em pontos seguros).
    pub fn gc(&mut self) {
        let mut roots: Vec<Value> = Vec::with_capacity(self.stack.len() + 64);
        roots.extend_from_slice(&self.stack);
        let mut envs = Vec::new();
        for f in &self.frames {
            roots.push(f.this);
            roots.push(f.new_target);
            if let Some(c) = f.callee {
                roots.push(Value::Object(c));
            }
            if let Some(e) = f.env {
                envs.push(e);
            }
        }
        for h in &self.handlers {
            if let Some(e) = h.env {
                envs.push(e);
            }
        }
        roots.extend(self.realm.roots());
        roots.extend(self.syms.all().iter().map(|s| Value::Symbol(*s)));
        for (s, _) in &self.symbol_registry {
            roots.push(Value::String(*s));
        }
        roots.extend(self.symbol_registry.iter().map(|(_, s)| Value::Symbol(*s)));
        for (k, (v, _)) in &self.global_lex {
            roots.push(*v);
            match k {
                Key::Str(s) => roots.push(Value::String(*s)),
                Key::Sym(s) => roots.push(Value::Symbol(*s)),
                Key::Index(_) => {}
            }
        }
        roots.extend(self.roots.iter().flatten().copied());
        roots.extend_from_slice(&self.temp_roots);
        roots.push(self.native_new_target);
        if let Some(c) = self.native_callee {
            roots.push(Value::Object(c));
        }
        self.heap.collect(&roots, &envs);
    }

    #[inline]
    pub(crate) fn maybe_gc(&mut self) {
        if self.heap.debt > self.heap.threshold || self.gc_stress {
            self.gc();
        }
    }

    /// Modo de teste: coleta em todo ponto seguro e nunca reaproveita
    /// alças, para que um valor sem raiz cause pânico logo.
    pub fn set_gc_stress(&mut self, on: bool) {
        self.gc_stress = on;
        self.heap.set_no_reuse(on);
    }

    /// Bytes ocupados pelo heap de JS (estimativa).
    pub fn heap_bytes(&self) -> usize {
        self.heap.heap_bytes()
    }

    pub fn heap_stats(&self) -> HeapStats {
        let (objects, strings, envs, shapes) = self.heap.counts();
        HeapStats {
            bytes: self.heap.heap_bytes(),
            objects,
            strings,
            envs,
            shapes,
            collections: self.heap.gc_count,
        }
    }

    // ------------------------------------------------------------ console

    /// Destino das mensagens do `console` (sem isto, vão para stdout/stderr).
    pub fn set_console(&mut self, f: impl FnMut(ConsoleLevel, &str) + 'static) {
        self.console = Some(Box::new(f));
    }

    pub(crate) fn console_out(&mut self, level: ConsoleLevel, msg: &str) {
        match &mut self.console {
            Some(f) => f(level, msg),
            None => match level {
                ConsoleLevel::Error | ConsoleLevel::Warn => eprintln!("{msg}"),
                _ => println!("{msg}"),
            },
        }
    }

    // ----------------------------------------------------------- alocação

    pub(crate) fn alloc_obj(&mut self, o: Object) -> ObjRef {
        let r = self.heap.alloc_object(o);
        if self.in_native {
            self.temp_roots.push(Value::Object(r));
        }
        r
    }

    pub(crate) fn alloc_str(&mut self, s: JsString) -> StrRef {
        let r = self.heap.alloc_string(s);
        if self.in_native {
            self.temp_roots.push(Value::String(r));
        }
        r
    }

    pub(crate) fn alloc_array(&mut self, items: Vec<Value>) -> ObjRef {
        let mut o = Object::new(self.realm.array_proto, ObjKind::Array);
        o.elements = items;
        self.alloc_obj(o)
    }

    pub(crate) fn str_value(&mut self, s: &str) -> Value {
        if s.is_empty() {
            return Value::String(self.atoms.empty);
        }
        self.new_string(s)
    }

    pub(crate) fn units_value(&mut self, u: Vec<u16>) -> Value {
        Value::String(self.alloc_str(JsString::from_units(u)))
    }

    // ------------------------------------------------------------- erros

    /// Converte um valor lançado em `JsError` para o embutidor.
    pub(crate) fn to_js_error(&mut self, v: Value) -> JsError {
        let mut name = String::new();
        let message;
        let mut stack = String::new();
        if let Value::Object(o) = v {
            if matches!(self.heap.obj(o).kind, ObjKind::Error) {
                let nk = self.atoms.name;
                let mk = self.atoms.message;
                let sk = self.atoms.stack;
                name = self.safe_get_string(v, nk);
                message = self.safe_get_string(v, mk);
                stack = self.safe_get_string(v, sk);
                return JsError {
                    name,
                    message,
                    stack,
                    value: v,
                };
            }
        }
        message = self.safe_display(v);
        if stack.is_empty() {
            stack = format!("Uncaught {message}");
        }
        JsError {
            name: std::mem::take(&mut name),
            message,
            stack,
            value: v,
        }
    }

    fn safe_get_string(&mut self, v: Value, k: Key) -> String {
        match self.get_prop(v, k) {
            Ok(Value::String(s)) => self.heap.str(s).to_rust(),
            Ok(Value::Undefined) | Err(_) => String::new(),
            Ok(x) => self.safe_display(x),
        }
    }

    fn safe_display(&mut self, v: Value) -> String {
        match self.to_string(v) {
            Ok(s) => self.heap.str(s).to_rust(),
            Err(_) => crate::builtins::console::inspect(self, v),
        }
    }

    /// Pilha de chamadas atual no formato do V8.
    pub(crate) fn stack_trace(&self) -> String {
        let mut out = String::new();
        let top = self.frames.len();
        for (i, f) in self.frames.iter().enumerate().rev().take(20) {
            let pc = if i + 1 == top { self.pc } else { f.pc };
            let pos = f.code.pos_at(pc.saturating_sub(1));
            let (l, c) = f.code.script.line_col(pos);
            let file = &f.code.script.name;
            let name = &f.code.name;
            if f.callee.is_none() || name.is_empty() {
                if f.callee.is_none() {
                    out.push_str(&format!("\n    at {file}:{l}:{c}"));
                } else {
                    out.push_str(&format!("\n    at <anonymous> ({file}:{l}:{c})"));
                }
            } else {
                out.push_str(&format!("\n    at {name} ({file}:{l}:{c})"));
            }
        }
        out
    }

    /// Cria um objeto de erro com `message` e `stack`.
    pub(crate) fn make_error(&mut self, proto: Option<ObjRef>, msg: &str) -> Value {
        let o = self.alloc_obj(Object::new(proto, ObjKind::Error));
        let m = self.str_value(msg);
        let mk = self.atoms.message;
        self.define_data(o, mk, m, crate::heap::HIDDEN);
        self.capture_stack(o);
        Value::Object(o)
    }

    /// Define `stack` em `o` com o cabeçalho `Nome: mensagem`.
    pub(crate) fn capture_stack(&mut self, o: ObjRef) {
        let nk = self.atoms.name;
        let mk = self.atoms.message;
        let name = match props::get_data_quiet(self, o, nk) {
            Some(Value::String(s)) => self.heap.str(s).to_rust(),
            _ => "Error".to_string(),
        };
        let msg = match props::get_data_quiet(self, o, mk) {
            Some(Value::String(s)) => self.heap.str(s).to_rust(),
            _ => String::new(),
        };
        let header = if msg.is_empty() {
            name
        } else {
            format!("{name}: {msg}")
        };
        let st = format!("{header}{}", self.stack_trace());
        let sv = self.str_value(&st);
        let sk = self.atoms.stack;
        self.define_data(o, sk, sv, crate::heap::HIDDEN);
    }
}

/// Tamanho de um `Value` em bytes (para relatórios).
pub const VALUE_SIZE: usize = std::mem::size_of::<Value>();
