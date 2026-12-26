//! Máquina virtual: o `Runtime` (heap + pilha + frames + realm) e a API
//! pública para o embutidor (o navegador).
//!
//! Os frames de JS ficam num `Vec` (não na pilha do Rust): uma chamada de
//! JS para JS não recursa no Rust. Só funções nativas que chamam de volta o
//! JS (ex.: `Array.prototype.map`) reentram no laço do interpretador. Isso
//! deixa o caminho aberto para suspender frames (geradores, async) no
//! marco 3.

mod call;
pub(crate) mod coro;
pub(crate) mod debug;
mod fast;
mod interp;
pub(crate) mod jobs;
pub(crate) mod module;
pub(crate) mod ops;
#[cfg(feature = "perfil")]
mod perfil;
pub(crate) mod props;
pub(crate) mod proxy;
mod realm;

pub use realm::MAX_REALMS;

use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use crate::bytecode::{Code, ScriptInfo, StaticScope};
use crate::heap::{Heap, ObjKind, Object};
use crate::lexer::FastBuild;
use crate::string::JsString;
use crate::value::{EnvRef, Key, ObjRef, StrRef, SymRef, Value};

pub use crate::heap::NativeFn;

pub(crate) type JsResult<T> = Result<T, Value>;

/// Limite de frames de JS (a pilha deles fica no heap do Rust).
const MAX_FRAMES: usize = 10_000;
/// Pilha do Rust que a reentrada nativo → JS (getters, `call`, `apply`)
/// pode gastar quando a thread não diz quanto tem. Threads comuns têm 2 MB.
const DEFAULT_STACK_BUDGET: usize = 1 << 20;

thread_local! {
    static STACK_BUDGET: std::cell::Cell<usize> =
        const { std::cell::Cell::new(DEFAULT_STACK_BUDGET) };
}

/// Quanto da pilha desta thread o JavaScript pode usar, para os [`Runtime`]
/// criados nela daqui em diante. Passar disso é `RangeError`, como nos
/// outros motores; deixe folga para o que o nativo gasta além.
pub fn set_stack_budget(bytes: usize) {
    STACK_BUDGET.with(|b| b.set(bytes));
}

pub(crate) fn stack_budget() -> usize {
    STACK_BUDGET.with(std::cell::Cell::get)
}

/// Posição atual na pilha.
pub(crate) fn stack_here() -> usize {
    let mark = 0u8;
    std::ptr::from_ref(&mark) as usize
}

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
    /// Corrotina dona do frame (gerador, função async).
    pub(crate) co: Option<ObjRef>,
    /// Realm ativo antes deste frame (restaurado quando ele sai).
    pub(crate) saved_realm: RealmId,
}

/// Índice de um realm em `Runtime::realms` (0 = o principal).
pub type RealmId = u16;

/// Realm inativo guardado: intrínsecos e as declarações léxicas globais.
pub(crate) struct RealmSlot {
    pub(crate) realm: Realm,
    pub(crate) global_lex: HashMap<Key, (Value, bool), FastBuild>,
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
    pub(crate) generator_proto: Option<ObjRef>,
    pub(crate) async_generator_proto: Option<ObjRef>,
    pub(crate) async_iterator_proto: Option<ObjRef>,
    pub(crate) async_from_sync_proto: Option<ObjRef>,
    pub(crate) generator_function_proto: Option<ObjRef>,
    pub(crate) async_function_proto: Option<ObjRef>,
    pub(crate) async_generator_function_proto: Option<ObjRef>,
    pub(crate) promise_proto: Option<ObjRef>,
    pub(crate) promise_ctor: Option<ObjRef>,
    pub(crate) promise_then: Option<ObjRef>,
    pub(crate) map_proto: Option<ObjRef>,
    pub(crate) set_proto: Option<ObjRef>,
    pub(crate) weakmap_proto: Option<ObjRef>,
    pub(crate) weakset_proto: Option<ObjRef>,
    pub(crate) weakref_proto: Option<ObjRef>,
    pub(crate) finreg_proto: Option<ObjRef>,
    pub(crate) map_iter_proto: Option<ObjRef>,
    pub(crate) set_iter_proto: Option<ObjRef>,
    pub(crate) regexp_proto: Option<ObjRef>,
    pub(crate) regexp_ctor: Option<ObjRef>,
    pub(crate) regexp_exec: Option<ObjRef>,
    pub(crate) regexp_str_iter_proto: Option<ObjRef>,
    pub(crate) date_proto: Option<ObjRef>,
    pub(crate) bigint_proto: Option<ObjRef>,
    pub(crate) array_buffer_proto: Option<ObjRef>,
    pub(crate) shared_array_buffer_proto: Option<ObjRef>,
    pub(crate) data_view_proto: Option<ObjRef>,
    pub(crate) typed_array_proto: Option<ObjRef>,
    pub(crate) typed_array_ctor: Option<ObjRef>,
    pub(crate) typed_array_protos: [Option<ObjRef>; 12],
    pub(crate) aggregate_error_proto: Option<ObjRef>,
    pub(crate) iterator_helper_proto: Option<ObjRef>,
    pub(crate) wrap_for_valid_iter_proto: Option<ObjRef>,
    /// Par acessor `{get, set}` = %ThrowTypeError%, compartilhado pelo
    /// `arguments.callee` de funções estritas.
    pub(crate) strict_callee: Option<ObjRef>,
    /// %eval% (identifica o `eval` direto).
    pub(crate) eval_fn: Option<ObjRef>,
    /// Símbolo privado onde os objetos `Intl.*` guardam suas opções.
    pub(crate) intl_slot: Option<SymRef>,
    pub(crate) intl_protos: [Option<ObjRef>; 8],
}

impl Realm {
    fn roots(&self) -> impl Iterator<Item = Value> + '_ {
        [
            self.generator_proto,
            self.async_generator_proto,
            self.async_iterator_proto,
            self.async_from_sync_proto,
            self.generator_function_proto,
            self.async_function_proto,
            self.async_generator_function_proto,
            self.promise_proto,
            self.promise_ctor,
            self.promise_then,
            self.map_proto,
            self.set_proto,
            self.weakmap_proto,
            self.weakset_proto,
            self.weakref_proto,
            self.finreg_proto,
            self.map_iter_proto,
            self.set_iter_proto,
            self.regexp_proto,
            self.regexp_ctor,
            self.regexp_exec,
            self.regexp_str_iter_proto,
            self.date_proto,
            self.bigint_proto,
            self.array_buffer_proto,
            self.shared_array_buffer_proto,
            self.data_view_proto,
            self.typed_array_proto,
            self.typed_array_ctor,
            self.aggregate_error_proto,
            self.iterator_helper_proto,
            self.wrap_for_valid_iter_proto,
            self.strict_callee,
            self.eval_fn,
        ]
        .into_iter()
        .chain(self.typed_array_protos)
        .chain([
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
        ])
        .chain(self.intl_protos)
        .flatten()
        .map(Value::Object)
        .chain(self.intl_slot.map(Value::Symbol))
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
    pub(crate) dispose: SymRef,
    pub(crate) async_dispose: SymRef,
}

impl Syms {
    fn all(&self) -> [SymRef; 15] {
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
            self.dispose,
            self.async_dispose,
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
    pub(crate) then: Key,
    pub(crate) last_index: Key,
    pub(crate) index: Key,
    pub(crate) input: Key,
    pub(crate) groups: Key,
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
    /// Coletas menores (só a geração jovem) entre as `collections`.
    pub minor_collections: u32,
    /// Maior pausa de coleta, em microssegundos.
    pub max_pause_us: u64,
    /// Soma das pausas de coleta, em microssegundos.
    pub total_pause_us: u64,
}

type ConsoleFn = Box<dyn FnMut(ConsoleLevel, &str)>;
/// Gancho do embutidor com os valores de cada chamada do `console`
/// (ferramentas de desenvolvedor): tipo (`"log"`, `"warn"`, `"table"`,
/// `"clear"`...), texto já formatado e os argumentos.
/// Pode transformar este texto em código?
pub type EvalGate = fn(&mut Runtime, &str) -> bool;
pub type ConsoleHook = fn(&mut Runtime, &'static str, &str, &[Value]);
type RejectionFn = Box<dyn FnMut(&mut Runtime, Value, Value)>;
type ExceptionFn = Box<dyn FnMut(&mut Runtime, &JsError)>;

pub struct Runtime {
    pub(crate) heap: Heap,
    pub(crate) stack: Vec<Value>,
    pub(crate) frames: Vec<Frame>,
    pub(crate) handlers: Vec<Handler>,
    /// pc do frame do topo (os outros frames guardam o seu em `Frame::pc`).
    pub(crate) pc: usize,
    /// Intrínsecos do realm atual (o da função em execução).
    pub(crate) realm: Realm,
    /// Id do realm atual.
    pub(crate) cur_realm: RealmId,
    /// Os outros realms (o atual fica `None`, emprestado em `realm`).
    pub(crate) realms: Vec<Option<Box<RealmSlot>>>,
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
    /// Pilha no nível zero de `native_depth` e quanto dá para gastar dali.
    stack_base: usize,
    stack_budget: usize,
    /// `true` enquanto o código em execução é nativo (alocações vão para
    /// `temp_roots`); volta a `false` quando o nativo chama JS.
    pub(crate) in_native: bool,
    /// `new.target` da chamada nativa atual (`Undefined` se não é `new`).
    pub(crate) native_new_target: Value,
    /// Operações dos objetos exóticos do embutidor, por etiqueta.
    pub(crate) exotics: Vec<(u32, crate::heap::ExoticOps)>,
    pub(crate) native_callee: Option<ObjRef>,
    /// Unidades UTF-16 da última string grande usada por RegExp (laços de
    /// `exec` sobre o mesmo texto). Limpo a cada coleta.
    pub(crate) units_cache: Option<(StrRef, Rc<[u16]>)>,
    /// `RegExp.$1`, `RegExp.lastMatch`...
    pub(crate) regexp_last: Option<crate::builtins::regexp::LastMatch>,
    console: Option<ConsoleFn>,
    console_hook: Option<ConsoleHook>,
    eval_gate: Option<EvalGate>,
    gc_stress: bool,
    /// No modo de teste, um ponto seguro a cada tantos (e quantos faltam).
    gc_every: (u32, u32),
    /// Diagnóstico (`RUSH_JS_DIAG`): cada coleta e o detalhamento do heap
    /// vão para o stderr.
    diag: bool,
    /// Registro de `Symbol.for`.
    pub(crate) symbol_registry: Vec<(StrRef, SymRef)>,
    /// Arrays em `join` (evita recursão infinita em estruturas cíclicas).
    pub(crate) join_stack: Vec<ObjRef>,
    /// Fila de microtarefas (jobs de promises e `queueMicrotask`).
    pub(crate) jobs: VecDeque<jobs::Job>,
    /// Promises rejeitadas ainda sem handler (avisadas no fim do ciclo).
    pub(crate) pending_rejections: Vec<ObjRef>,
    rejection_hook: Option<RejectionFn>,
    exception_hook: Option<ExceptionFn>,
    /// Roda as microtarefas sozinho ao fim de `eval_script`/`call` quando a
    /// pilha de JS fica vazia (o "checkpoint" do HTML).
    auto_microtasks: bool,
    in_checkpoint: bool,
    /// Modo da retomada de uma corrotina (`RESUME_*`), lido pelo `yield*`.
    pub(crate) resume_mode: u8,
    /// Alvos de `WeakRef.deref()` mantidos vivos até o fim do job atual.
    pub(crate) kept_alive: Vec<Value>,
    /// Módulos ES carregados.
    pub(crate) modules: module::Modules,
    /// Objetos de template (`` tag`...` ``) por sítio: (código, índice). O
    /// `Rc<Code>` impede que o endereço do código seja reaproveitado.
    pub(crate) template_cache: HashMap<(usize, u32), (Rc<Code>, ObjRef), FastBuild>,
    /// Fuso horário local (o do SO, se ninguém fixar outro).
    pub(crate) tz: crate::builtins::date::LocalTz,
    /// Idioma de `Intl` e `toLocale*` quando a página não diz qual.
    pub(crate) default_locale: String,
    /// Depurador (só com ele ligado) e os scripts da página.
    pub(crate) debugger: Option<Box<debug::Debugger>>,
    pub(crate) scripts: debug::Scripts,
    code_store: Option<Rc<dyn crate::CodeStore>>,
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
            dispose: mk_sym(&mut heap, "Symbol.dispose"),
            async_dispose: mk_sym(&mut heap, "Symbol.asyncDispose"),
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
            then: k("then"),
            last_index: k("lastIndex"),
            index: k("index"),
            input: k("input"),
            groups: k("groups"),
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
            cur_realm: 0,
            realms: vec![None],
            syms,
            atoms,
            global_lex: HashMap::default(),
            roots: Vec::new(),
            free_roots: Vec::new(),
            temp_roots: Vec::new(),
            native_depth: 0,
            stack_base: 0,
            stack_budget: stack_budget(),
            in_native: false,
            native_new_target: Value::Undefined,
            exotics: Vec::new(),
            native_callee: None,
            units_cache: None,
            regexp_last: None,
            console: None,
            console_hook: None,
            eval_gate: None,
            gc_stress: false,
            gc_every: (1, 0),
            diag: std::env::var_os("RUSH_JS_DIAG").is_some(),
            symbol_registry: Vec::new(),
            join_stack: Vec::new(),
            jobs: VecDeque::new(),
            pending_rejections: Vec::new(),
            rejection_hook: None,
            exception_hook: None,
            auto_microtasks: true,
            in_checkpoint: false,
            resume_mode: 0,
            kept_alive: Vec::new(),
            modules: module::Modules::default(),
            template_cache: HashMap::default(),
            tz: Default::default(),
            default_locale: "en-US".into(),
            debugger: None,
            scripts: debug::Scripts::default(),
            code_store: None,
        };
        crate::builtins::setup(&mut rt);
        rt.gc_stress_from_env();
        rt
    }

    // ------------------------------------------------------------ scripts

    /// Executa um script clássico e devolve o valor de conclusão.
    pub fn eval_script(&mut self, src: &str, filename: &str) -> Result<Value, JsError> {
        let code = self
            .compile_script(src, filename)
            .map_err(|e| self.to_js_error(e))?;
        let r = self.run_code(code);
        let r = self.finish_outer(r);
        r.map_err(|e| self.to_js_error(e))
    }

    /// Onde procurar e deixar o código pronto dos scripts.
    pub fn set_code_store(&mut self, store: Option<Rc<dyn crate::CodeStore>>) {
        self.code_store = store;
    }

    /// O bytecode de `src`, com todas as funções, para embutir no executável
    /// de quem usa o motor e rodar com [`Runtime::eval_ready`]. `None` se o
    /// script usa algo que não se guarda (`eval` direto).
    pub fn compile_ready(&mut self, src: &str, filename: &str) -> Result<Option<Vec<u8>>, JsError> {
        let code = self
            .compile_script(src, filename)
            .map_err(|e| self.to_js_error(e))?;
        Ok(crate::code_cache::blob_of(&mut self.heap, &code))
    }

    /// Como [`Runtime::eval_script`], com o bytecode já pronto: nada é
    /// analisado, e cada função é lida na primeira chamada. `bytes` tem de
    /// vir de [`Runtime::compile_ready`] com este mesmo `src` e esta mesma
    /// versão do motor — nunca de fora do executável.
    pub fn eval_ready(
        &mut self,
        src: &'static str,
        filename: &str,
        bytes: &'static [u8],
    ) -> Result<Value, JsError> {
        // O depurador precisa do código com os pontos de parada.
        if self.debugger.is_some() {
            return self.eval_script(src, filename);
        }
        let script = Rc::new(ScriptInfo::new(filename, src));
        let Some(code) = crate::code_cache::decode_ready(bytes, &mut self.heap, script) else {
            return self.eval_script(src, filename);
        };
        self.debug_register(&code.script);
        let r = self.run_code(code);
        let r = self.finish_outer(r);
        r.map_err(|e| self.to_js_error(e))
    }

    /// Fim de uma execução vinda do embutidor: com a pilha de JS vazia,
    /// roda as microtarefas (checkpoint), mantendo o resultado enraizado.
    pub(crate) fn finish_outer(&mut self, r: JsResult<Value>) -> JsResult<Value> {
        if self.auto_microtasks && self.frames.is_empty() && !self.in_checkpoint {
            let v = match r {
                Ok(v) | Err(v) => v,
            };
            let root = self.root(v);
            self.run_microtasks();
            self.unroot(root);
        }
        r
    }

    pub(crate) fn compile_script(&mut self, src: &str, filename: &str) -> JsResult<Rc<Code>> {
        let t0 = std::time::Instant::now();
        // O depurador precisa do código com os pontos de parada.
        let store = self.code_store.clone().filter(|_| self.debugger.is_none());
        let store = store.and_then(|s| Some((s, crate::code_cache::store_key(src)?)));
        let stored = store.as_ref().and_then(|(s, key)| s.get(key));
        // Vazio: esse script não se guarda.
        let store = store.filter(|_| !stored.as_ref().is_some_and(Vec::is_empty));
        let cached = stored.and_then(|blob| {
            let script = Rc::new(ScriptInfo::new(filename, Rc::from(src)));
            crate::code_cache::decode_stored(blob, &mut self.heap, script)
        });
        if let Some(cached) = cached {
            self.debug_register(&cached.script);
            crate::perf::update(|p| {
                p.cache_hits += 1;
                p.cache_load_us += crate::perf::us(t0);
            });
            return Ok(cached);
        }
        let t0 = std::time::Instant::now();
        let prog = crate::parser::parse_script(src);
        crate::perf::update(|p| {
            p.parse_us += crate::perf::us(t0);
            p.parse_bytes += src.len() as u64;
        });
        let prog = match prog {
            Ok(p) => p,
            Err(e) => {
                let msg = Self::syntax_msg(&e.msg, filename, e.line, e.col);
                return Err(self.syntax_error(&msg));
            }
        };
        let script = Rc::new(ScriptInfo::new(filename, Rc::from(src)));
        self.debug_new_script(&script);
        let t0 = std::time::Instant::now();
        let compiled = crate::compiler::compile_program(&mut self.heap, &prog, script.clone());
        crate::perf::update(|p| p.compile_us += crate::perf::us(t0));
        match compiled {
            Ok(c) => {
                if let Some((s, key)) = store {
                    s.missing(&key, src);
                }
                Ok(c)
            }
            Err(e) => {
                let (l, c) = script.line_col(e.pos);
                let msg = Self::syntax_msg(&e.msg, filename, l, c);
                Err(self.syntax_error(&msg))
            }
        }
    }

    /// Mensagem de SyntaxError: código que a página compila em tempo de
    /// execução (`eval`, `new Function`) recebe só a mensagem, como no V8;
    /// scripts nomeados levam a posição (útil no log do host).
    pub(crate) fn syntax_msg(msg: &str, filename: &str, line: u32, col: u32) -> String {
        if matches!(filename, "eval" | "anonymous") {
            msg.to_string()
        } else {
            format!("{msg} ({filename}:{line}:{col})")
        }
    }

    pub(crate) fn compile_eval_src(
        &mut self,
        src: &str,
        strict: bool,
        scope: Option<std::sync::Arc<StaticScope>>,
        var_global: bool,
        derived_this: bool,
    ) -> JsResult<Rc<Code>> {
        // Depuração: `RUSH_JS_EVALS=1` imprime o código de cada `eval` direto.
        if std::env::var_os("RUSH_JS_EVALS").is_some() {
            let s: String = src.chars().take(400).collect();
            eprintln!("[rush-js evals] {} chars: {s:?}", src.len());
        }
        let t0 = std::time::Instant::now();
        let prog = crate::parser::parse_eval(src, strict, derived_this);
        crate::perf::update(|p| {
            p.parse_us += crate::perf::us(t0);
            p.parse_bytes += src.len() as u64;
        });
        let prog = match prog {
            Ok(p) => p,
            Err(e) => {
                if std::env::var_os("RUSH_JS_THROWS").is_some() {
                    let s: String = src.chars().take(160).collect();
                    eprintln!(
                        "[rush-js eval] {} (eval:{}:{}): {s:?}",
                        e.msg, e.line, e.col
                    );
                }
                return Err(self.syntax_error(&e.msg));
            }
        };
        let script = Rc::new(ScriptInfo::new("eval", Rc::from(src)));
        let t0 = std::time::Instant::now();
        let compiled = crate::compiler::compile_eval(
            &mut self.heap,
            &prog,
            script.clone(),
            scope,
            var_global,
            derived_this,
        );
        crate::perf::update(|p| p.compile_us += crate::perf::us(t0));
        match compiled {
            Ok(c) => Ok(c),
            Err(e) => Err(self.syntax_error(&e.msg)),
        }
    }

    /// A reentrada nativo → JS já gastou a pilha que podia?
    pub(crate) fn stack_spent(&mut self) -> bool {
        let here = stack_here();
        if self.native_depth == 0 {
            self.stack_base = here;
            return false;
        }
        self.stack_base.abs_diff(here) > self.stack_budget
    }

    /// Executa um `Code` de `eval` direto no frame/escopo do chamador.
    pub(crate) fn run_eval_code(
        &mut self,
        code: Rc<Code>,
        env: Option<EnvRef>,
        this: Value,
        callee: Option<ObjRef>,
        new_target: Value,
    ) -> JsResult<Value> {
        if self.stack_spent() || self.frames.len() >= MAX_FRAMES {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        self.stack
            .push(callee.map_or(Value::Undefined, Value::Object));
        self.stack.push(this);
        let base = self.stack.len();
        self.stack
            .resize(base + code.n_regs as usize, Value::Undefined);
        if let Some(f) = self.frames.last_mut() {
            f.pc = self.pc;
        }
        self.frames.push(Frame {
            code,
            pc: 0,
            base,
            env,
            this,
            callee,
            new_target,
            construct: false,
            derived: false,
            co: None,
            saved_realm: self.cur_realm,
        });
        self.pc = 0;
        let depth = self.frames.len() - 1;
        self.native_depth += 1;
        let r = self.run_from_native(depth);
        self.native_depth -= 1;
        r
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
            co: None,
            saved_realm: self.cur_realm,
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
        let id = [id as u32, (id >> 32) as u32];
        Value::Object(self.alloc_obj(Object::new(p, ObjKind::Host { tag, id })))
    }

    /// Objeto exótico do embutidor: as propriedades virtuais vêm das
    /// [`ExoticOps`](crate::embed::ExoticOps) registradas para `tag`; o
    /// resto (protótipo, propriedades avulsas) é o de `target`.
    pub fn new_exotic_object(&mut self, tag: u32, id: u64, target: Value) -> Value {
        Value::Object(self.alloc_obj(Object::new(
            None,
            ObjKind::Proxy(Box::new(crate::heap::ProxyData {
                target,
                handler: Value::Null,
                callable: false,
                ctor: false,
                native: Some((tag, id)),
            })),
        )))
    }

    pub fn set_exotic_ops(&mut self, tag: u32, ops: crate::heap::ExoticOps) {
        self.exotics.retain(|(t, _)| *t != tag);
        self.exotics.push((tag, ops));
    }

    /// Etiqueta e identificador de um objeto do embutidor.
    pub fn host_data(&self, v: Value) -> Option<(u32, u64)> {
        match v {
            Value::Object(o) => match self.heap.obj(o).kind {
                ObjKind::Host { tag, id } => Some((tag, id[0] as u64 | (id[1] as u64) << 32)),
                ObjKind::Proxy(ref p) => p.native,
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
        let r = self.call_function(f, this, args);
        let r = self.finish_outer(r);
        r.map_err(|e| self.to_js_error(e))
    }

    pub fn construct(&mut self, f: Value, args: &[Value]) -> Result<Value, JsError> {
        let r = self.construct_with(f, args, f);
        let r = self.finish_outer(r);
        r.map_err(|e| self.to_js_error(e))
    }

    // -------------------------------------------------------- microtarefas

    /// Roda a fila de microtarefas até esvaziar (inclusive as que forem
    /// criadas no caminho). O laço de eventos do navegador chama isto depois
    /// de cada tarefa; exceções de `queueMicrotask` são relatadas e não
    /// interrompem a fila. No fim, avisa as rejeições sem tratamento.
    pub fn run_microtasks(&mut self) {
        if self.in_checkpoint {
            return;
        }
        self.in_checkpoint = true;
        loop {
            while let Some(job) = self.jobs.pop_front() {
                if let Err(e) = self.run_job(job) {
                    self.report_exception(e);
                }
                self.temp_roots.clear();
            }
            self.kept_alive.clear();
            if !self.flush_rejections() && self.jobs.is_empty() {
                break;
            }
        }
        self.in_checkpoint = false;
    }

    /// `true` se há microtarefas na fila.
    pub fn has_pending_jobs(&self) -> bool {
        !self.jobs.is_empty()
    }

    /// Enfileira uma função como microtarefa (`queueMicrotask`).
    pub fn queue_microtask(&mut self, f: Value) {
        self.jobs.push_back(jobs::Job::Call(f, Value::Undefined));
    }

    /// Liga/desliga o checkpoint automático de microtarefas no fim de
    /// `eval_script`, `eval_module`, `call` e `construct` (ligado por padrão).
    pub fn set_auto_microtasks(&mut self, on: bool) {
        self.auto_microtasks = on;
    }

    /// Recebe as promises rejeitadas sem handler: `(promise, motivo)`. Sem
    /// isto, vão para o console como `Uncaught (in promise)`.
    pub fn set_rejection_handler(&mut self, f: impl FnMut(&mut Runtime, Value, Value) + 'static) {
        self.rejection_hook = Some(Box::new(f));
    }

    /// Recebe exceções não capturadas de microtarefas e callbacks internos.
    /// Sem isto, vão para o console.
    pub fn set_exception_handler(&mut self, f: impl FnMut(&mut Runtime, &JsError) + 'static) {
        self.exception_hook = Some(Box::new(f));
    }

    /// Relata uma exceção que escapou de um job.
    pub(crate) fn report_exception(&mut self, e: Value) {
        let err = self.to_js_error(e);
        if let Some(mut h) = self.exception_hook.take() {
            h(self, &err);
            if self.exception_hook.is_none() {
                self.exception_hook = Some(h);
            }
        } else {
            let msg = format!("Uncaught {err}");
            self.console_out(ConsoleLevel::Error, &msg);
        }
    }

    /// Avisa as rejeições não tratadas; `true` se avisou alguma.
    fn flush_rejections(&mut self) -> bool {
        if self.pending_rejections.is_empty() {
            return false;
        }
        let list = std::mem::take(&mut self.pending_rejections);
        let mut any = false;
        for p in list {
            let (handled, reason) = match &self.heap.obj(p).kind {
                crate::heap::ObjKind::Promise(d) => (d.handled, d.result),
                _ => continue,
            };
            if handled {
                continue;
            }
            any = true;
            let root = self.root(Value::Object(p));
            if let Some(mut h) = self.rejection_hook.take() {
                h(self, Value::Object(p), reason);
                if self.rejection_hook.is_none() {
                    self.rejection_hook = Some(h);
                }
            } else {
                let err = self.to_js_error(reason);
                let msg = format!("Uncaught (in promise) {err}");
                self.console_out(ConsoleLevel::Error, &msg);
            }
            self.unroot(root);
        }
        any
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

    /// Uma visita do embutidor: tudo que `f` criar ou receber do motor fica
    /// vivo até ela terminar, como numa função nativa. Sem isto, um valor que
    /// só está numa variável do Rust some se o JS rodar no meio.
    pub fn host_scope<R>(&mut self, f: impl FnOnce(&mut Runtime) -> R) -> R {
        let mark = self.temp_roots.len();
        let saved = std::mem::replace(&mut self.in_native, true);
        let r = f(self);
        self.in_native = saved;
        self.temp_roots.truncate(mark);
        r
    }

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
        self.collect_garbage(true, false);
    }

    /// Coleta completa ou só da geração jovem (ver `Heap::collect`).
    /// `lazy`: a destruição das células mortas fica para as alocações
    /// seguintes (pausa menor); a coleta pedida pelo embutidor não usa,
    /// para que a memória medida logo depois seja a real.
    fn collect_garbage(&mut self, full: bool, lazy: bool) {
        let t0 = std::time::Instant::now();
        self.units_cache = None;
        let mut roots: Vec<Value> = Vec::with_capacity(self.stack.len() + 64);
        roots.extend_from_slice(&self.stack);
        let mut envs = Vec::new();
        for f in &self.frames {
            roots.push(f.this);
            roots.push(f.new_target);
            if let Some(c) = f.callee {
                roots.push(Value::Object(c));
            }
            if let Some(c) = f.co {
                roots.push(Value::Object(c));
            }
            if let Some(e) = f.env {
                envs.push(e);
            }
        }
        for j in &self.jobs {
            j.roots(&mut roots);
        }
        roots.extend(self.pending_rejections.iter().map(|&p| Value::Object(p)));
        roots.extend_from_slice(&self.kept_alive);
        self.modules.roots(&mut roots, &mut envs);
        roots.extend(self.template_cache.values().map(|(_, o)| Value::Object(*o)));
        for h in &self.handlers {
            if let Some(e) = h.env {
                envs.push(e);
            }
        }
        roots.extend(self.realm.roots());
        for slot in self.realms.iter().flatten() {
            roots.extend(slot.realm.roots());
            for (k, (v, _)) in &slot.global_lex {
                roots.push(*v);
                match k {
                    Key::Str(s) => roots.push(Value::String(*s)),
                    Key::Sym(s) => roots.push(Value::Symbol(*s)),
                    Key::Index(_) => {}
                }
            }
        }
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
        let cleanups = self.heap.collect(&roots, &envs, full, lazy);
        #[cfg(feature = "perfil")]
        self.sample(None, "coleta de lixo");
        for reg in cleanups {
            self.jobs.push_back(jobs::Job::Cleanup(reg));
        }
        let us = t0.elapsed().as_micros() as u64;
        self.heap.max_pause_us = self.heap.max_pause_us.max(us);
        self.heap.total_pause_us += us;
        crate::perf::update(|p| {
            p.gc_us += us;
            p.gc_max_us = p.gc_max_us.max(us);
            p.gc_count += 1;
        });
        if self.diag {
            eprintln!(
                "[rush-js gc] {} {} µs (marcação {} µs), vivos {} KiB",
                if full { "completa" } else { "menor" },
                us,
                self.heap.last_mark_us,
                self.heap.last_live_bytes / 1024
            );
            if full {
                let roots = self.roots.len() - self.free_roots.len();
                let mut line = format!("[rush-js gc]   raízes {roots}");
                for (k, v) in self.heap.breakdown() {
                    if k.starts_with("(tamanho") {
                        continue;
                    }
                    line.push_str(&format!(" | {k} {v}"));
                }
                eprintln!("{line}");
            }
        }
    }

    #[inline]
    pub(crate) fn maybe_gc(&mut self) {
        if crate::breathe::asked() {
            crate::breathe::run();
        }
        if self.heap.debt > self.heap.threshold || self.gc_stress {
            if self.gc_stress && self.heap.debt <= self.heap.threshold && self.gc_every.1 > 0 {
                self.gc_every.1 -= 1;
                return;
            }
            self.gc_every.1 = self.gc_every.0 - 1;
            // No modo de teste, alterna: duas menores para cada completa.
            let full = if self.gc_stress {
                self.heap.gc_count % 3 == 0
            } else {
                self.heap.wants_full()
            };
            self.collect_garbage(full, true);
            // `RUSH_JS_GC_STACK`: a pilha JS de quem está alocando, para
            // achar laços que não terminam.
            // `RUSH_JS_GC_STACK=N` mostra N frames (1 = 8).
            static GC_STACK: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
            let depth = *GC_STACK.get_or_init(|| {
                std::env::var("RUSH_JS_GC_STACK")
                    .ok()
                    .map_or(0, |v| v.parse::<usize>().unwrap_or(1).max(1))
            });
            if depth > 0 {
                eprintln!("[rush-js gc-stack]");
                let n = self.frames.len();
                self.print_frames(n, if depth == 1 { 8 } else { depth });
            }
        }
    }

    /// Modo de teste: coleta em todo ponto seguro e nunca reaproveita
    /// alças, para que um valor sem raiz cause pânico logo.
    pub fn set_gc_stress(&mut self, on: bool) {
        self.gc_stress = on;
        self.heap.set_no_reuse(on);
    }

    /// `RUSH_JS_GC_STRESS=N`: o modo de teste em páginas reais, coletando a
    /// cada N pontos seguros.
    fn gc_stress_from_env(&mut self) {
        static EVERY: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        let n = *EVERY.get_or_init(|| {
            let v = std::env::var("RUSH_JS_GC_STRESS").ok();
            v.and_then(|v| v.parse().ok()).unwrap_or(0)
        });
        if n > 0 {
            self.gc_every = (n, 0);
            self.set_gc_stress(true);
        }
    }

    /// Bytes ocupados pelo heap de JS (estimativa).
    pub fn heap_bytes(&self) -> usize {
        self.heap.heap_bytes()
    }

    /// Memória do heap por categoria (nome, bytes), para diagnóstico.
    pub fn heap_breakdown(&self) -> Vec<(&'static str, usize)> {
        self.heap.breakdown()
    }

    pub fn heap_stats(&self) -> HeapStats {
        let (objects, strings, envs, shapes) = self.heap.counts();
        if self.diag {
            for (k, v) in self.heap.breakdown() {
                eprintln!("[rush-js heap] {k:<28} {v:>9}");
            }
            eprintln!(
                "[rush-js heap] coletas {} (menores {}), pausa máx {} µs, total {} µs",
                self.heap.gc_count,
                self.heap.minor_count,
                self.heap.max_pause_us,
                self.heap.total_pause_us
            );
        }
        HeapStats {
            bytes: self.heap.heap_bytes(),
            objects,
            strings,
            envs,
            shapes,
            collections: self.heap.gc_count,
            minor_collections: self.heap.minor_count,
            max_pause_us: self.heap.max_pause_us,
            total_pause_us: self.heap.total_pause_us,
        }
    }

    // ------------------------------------------------------------ console

    /// Destino das mensagens do `console` (sem isto, vão para stdout/stderr).
    pub fn set_console(&mut self, f: impl FnMut(ConsoleLevel, &str) + 'static) {
        self.console = Some(Box::new(f));
    }

    /// Instala quem decide se a página pode usar `eval` e `new Function`.
    pub fn set_eval_gate(&mut self, f: EvalGate) {
        self.eval_gate = Some(f);
    }

    pub(crate) fn may_eval(&mut self, src: &str) -> JsResult<()> {
        if self.eval_gate.map_or(true, |f| f(self, src)) {
            return Ok(());
        }
        let p = self.realm.eval_error_proto;
        Err(self.make_error(
            p,
            "Refused to evaluate a string as JavaScript because of the page's Content Security Policy.",
        ))
    }

    /// Instala o gancho com os valores das chamadas do `console`.
    pub fn set_console_hook(&mut self, f: ConsoleHook) {
        self.console_hook = Some(f);
    }

    pub(crate) fn console_values(&mut self, kind: &'static str, msg: &str, args: &[Value]) {
        if let Some(f) = self.console_hook {
            f(self, kind, msg, args);
        }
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
        let o = Object::with_elements(self.realm.array_proto, ObjKind::Array, items);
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

    /// Pilha de chamadas atual (formato do V8), para o embutidor.
    pub fn current_stack(&self) -> String {
        self.stack_trace()
    }

    /// Arquivo, linha e coluna do código JS em execução (quadro do topo).
    pub fn caller_location(&self) -> Option<(String, u32, u32)> {
        let f = self.frames.last()?;
        let pos = f.code.pos_at(self.pc.saturating_sub(1));
        let (l, c) = f.code.script.line_col(pos);
        Some((f.code.script.name.to_string(), l, c))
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
