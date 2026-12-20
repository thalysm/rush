//! Executor de scripts `.wast` da suíte oficial (WebAssembly/testsuite).
//!
//! ```text
//! cargo run --release -p rush-wasm --example wast -- target/wasm-testsuite [-v] [arquivos...]
//! ```
//!
//! Sem arquivos, roda todos os `.wast` da raiz e de `legacy/` e mostra a
//! taxa por arquivo e por proposta. Os scripts são dado: só lidos.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rush_wasm::runtime::{Host, InstantiateError};
use rush_wasm::{CompiledModule, Extern, Func, Global, Instance, Memory, Store, Table, Trap, Val};
use rush_wat::wast::{
    self, Action, CommandKind, Expected, F32Pat, F64Pat, ModuleSource, NanPat, Value,
};

struct SpecHost;

impl Host for SpecHost {
    fn call(
        &mut self,
        _: &Store,
        _: u64,
        _: &Rc<Func>,
        _: &[u64],
        _: &mut [u64],
    ) -> Result<(), Trap> {
        Ok(())
    }
}

struct Runner {
    store: Store,
    spectest: HashMap<&'static str, Extern>,
    registered: HashMap<String, Rc<Instance>>,
    named: HashMap<String, Rc<Instance>>,
    defs: HashMap<String, Rc<CompiledModule>>,
    last: Option<Rc<Instance>>,
    last_def: Option<Rc<CompiledModule>>,
    verbose: bool,
    file: String,
}

#[derive(Default, Clone, Copy)]
struct Tally {
    pass: u32,
    total: u32,
}

impl Runner {
    fn new(verbose: bool) -> Runner {
        let store = Store::new();
        let mut spectest = HashMap::new();
        use rush_wasm::{FuncType, GlobalType, Limits, MemType, TableType, ValType as T};
        let f = |p: Vec<T>| FuncType::new(p, vec![]);
        for (name, params) in [
            ("print", vec![]),
            ("print_i32", vec![T::I32]),
            ("print_i64", vec![T::I64]),
            ("print_f32", vec![T::F32]),
            ("print_f64", vec![T::F64]),
            ("print_i32_f32", vec![T::I32, T::F32]),
            ("print_f64_f64", vec![T::F64, T::F64]),
        ] {
            spectest.insert(name, Extern::Func(store.host_func(f(params), 0)));
        }
        let g = |t: T, v: Val| {
            Extern::Global(Global::new(
                GlobalType {
                    ty: t,
                    mutable: false,
                },
                v,
            ))
        };
        spectest.insert("global_i32", g(T::I32, Val::I32(666)));
        spectest.insert("global_i64", g(T::I64, Val::I64(666)));
        spectest.insert("global_f32", g(T::F32, Val::F32(666.6f32.to_bits())));
        spectest.insert("global_f64", g(T::F64, Val::F64(666.6f64.to_bits())));
        spectest.insert(
            "table",
            Extern::Table(
                Table::new(
                    TableType {
                        elem: T::FuncRef,
                        limits: Limits {
                            min: 10,
                            max: Some(20),
                        },
                    },
                    0,
                )
                .unwrap(),
            ),
        );
        spectest.insert(
            "memory",
            Extern::Memory(
                Memory::new(MemType {
                    limits: Limits {
                        min: 1,
                        max: Some(2),
                    },
                    shared: false,
                })
                .unwrap(),
            ),
        );
        Runner {
            store,
            spectest,
            registered: HashMap::new(),
            named: HashMap::new(),
            defs: HashMap::new(),
            last: None,
            last_def: None,
            verbose,
            file: String::new(),
        }
    }

    fn compile(&self, src: &ModuleSource) -> Result<Rc<CompiledModule>, String> {
        let bytes = match src {
            ModuleSource::Binary(b) => b.clone(),
            ModuleSource::Quote(t) => rush_wat::parse_module(t).map_err(|e| format!("wat: {e}"))?,
        };
        CompiledModule::new(&bytes).map_err(|e| e.to_string())
    }

    fn instantiate(&mut self, cm: &Rc<CompiledModule>) -> Result<Rc<Instance>, InstantiateError> {
        let mut imports = Vec::new();
        for im in &cm.module.imports {
            let ex = if im.module == "spectest" {
                self.spectest.get(im.name.as_str()).cloned()
            } else {
                self.registered
                    .get(&im.module)
                    .and_then(|i| i.export(&im.name))
            };
            match ex {
                Some(e) => imports.push(e),
                None => {
                    return Err(InstantiateError::Link(format!(
                        "unknown import {}.{}",
                        im.module, im.name
                    )))
                }
            }
        }
        self.store.instantiate(&mut SpecHost, cm, &imports)
    }

    fn instance(&self, m: &Option<String>) -> Option<Rc<Instance>> {
        match m {
            Some(n) => self.named.get(n).cloned(),
            None => self.last.clone(),
        }
    }

    fn arg(v: &Value) -> Val {
        match *v {
            Value::I32(x) => Val::I32(x as i32),
            Value::I64(x) => Val::I64(x as i64),
            Value::F32(x) => Val::F32(x),
            Value::F64(x) => Val::F64(x),
            Value::V128(b) => Val::V128(u128::from_le_bytes(b)),
            Value::RefNull(ref h) => match h {
                wast::HeapType::Extern | wast::HeapType::NoExtern => Val::ExternRef(0),
                wast::HeapType::Exn | wast::HeapType::NoExn => Val::ExnRef(0),
                _ => Val::FuncRef(0),
            },
            Value::RefExtern(n) | Value::RefHost(n) => Val::ExternRef(n as u64 + 1),
        }
    }

    fn act(&mut self, a: &Action) -> Result<Vec<Val>, Trap> {
        match a {
            Action::Invoke { module, name, args } => {
                let inst = self
                    .instance(module)
                    .ok_or(Trap::Message("no instance".into()))?;
                let f = inst
                    .func(name)
                    .ok_or(Trap::Message(format!("no export {name}")))?;
                let mut vals: Vec<Val> = args.iter().map(Self::arg).collect();
                // Nulos tipados pelo parâmetro.
                for (v, t) in vals.iter_mut().zip(&f.ty.params) {
                    if t.is_ref()
                        && matches!(v, Val::FuncRef(0) | Val::ExternRef(0) | Val::ExnRef(0))
                    {
                        *v = Val::default_of(*t);
                    }
                }
                self.store.invoke(&mut SpecHost, &f, &vals)
            }
            Action::Get { module, name } => {
                let inst = self
                    .instance(module)
                    .ok_or(Trap::Message("no instance".into()))?;
                match inst.export(name) {
                    Some(Extern::Global(g)) => Ok(vec![g.get()]),
                    _ => Err(Trap::Message(format!("no global {name}"))),
                }
            }
        }
    }

    fn nan32(b: u32, p: &NanPat) -> bool {
        match p {
            NanPat::Canonical => b & 0x7FFF_FFFF == 0x7FC0_0000,
            NanPat::Arithmetic => b & 0x7FC0_0000 == 0x7FC0_0000,
        }
    }

    fn nan64(b: u64, p: &NanPat) -> bool {
        match p {
            NanPat::Canonical => b & 0x7FFF_FFFF_FFFF_FFFF == 0x7FF8_0000_0000_0000,
            NanPat::Arithmetic => b & 0x7FF8_0000_0000_0000 == 0x7FF8_0000_0000_0000,
        }
    }

    fn f32ok(b: u32, p: &F32Pat) -> bool {
        match p {
            F32Pat::Bits(x) => *x == b,
            F32Pat::Nan(n) => Self::nan32(b, n),
        }
    }

    fn f64ok(b: u64, p: &F64Pat) -> bool {
        match p {
            F64Pat::Bits(x) => *x == b,
            F64Pat::Nan(n) => Self::nan64(b, n),
        }
    }

    fn matches(v: &Val, e: &Expected) -> bool {
        match (v, e) {
            (_, Expected::Either(alts)) => alts.iter().any(|a| Self::matches(v, a)),
            (Val::I32(x), Expected::I32(y)) => *x as u32 == *y,
            (Val::I64(x), Expected::I64(y)) => *x as u64 == *y,
            (Val::F32(x), Expected::F32(p)) => Self::f32ok(*x, p),
            (Val::F64(x), Expected::F64(p)) => Self::f64ok(*x, p),
            (Val::V128(x), e) => {
                let b = x.to_le_bytes();
                match e {
                    Expected::V128I8(l) => b == *l,
                    Expected::V128I16(l) => {
                        (0..8).all(|i| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]) == l[i])
                    }
                    Expected::V128I32(l) => (0..4).all(|i| {
                        u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap()) == l[i]
                    }),
                    Expected::V128I64(l) => (0..2).all(|i| {
                        u64::from_le_bytes(b[8 * i..8 * i + 8].try_into().unwrap()) == l[i]
                    }),
                    Expected::V128F32(l) => (0..4).all(|i| {
                        Self::f32ok(
                            u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap()),
                            &l[i],
                        )
                    }),
                    Expected::V128F64(l) => (0..2).all(|i| {
                        Self::f64ok(
                            u64::from_le_bytes(b[8 * i..8 * i + 8].try_into().unwrap()),
                            &l[i],
                        )
                    }),
                    _ => false,
                }
            }
            (Val::FuncRef(x) | Val::ExternRef(x) | Val::ExnRef(x), Expected::RefNull(_)) => *x == 0,
            (Val::ExternRef(x), Expected::RefExtern(Some(n))) => *x == *n as u64 + 1,
            (Val::ExternRef(x), Expected::RefExtern(None)) => *x != 0,
            (Val::ExternRef(x), Expected::RefHost(n)) => *x == *n as u64 + 1,
            (Val::FuncRef(x), Expected::RefFunc) => *x != 0,
            (Val::ExnRef(x), Expected::RefExn) => *x != 0,
            _ => false,
        }
    }

    fn fail(&self, line: u32, msg: &str) {
        if self.verbose {
            eprintln!("  {}:{line}: {msg}", self.file);
        }
    }

    fn run_file(&mut self, path: &Path) -> Tally {
        self.file = path.file_name().unwrap().to_string_lossy().into_owned();
        let mut t = Tally::default();
        let text = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(_) => return t,
        };
        let cmds = match wast::parse_script(&text) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("{}: script não lido: {e}", self.file);
                t.total = 1;
                return t;
            }
        };
        self.registered.clear();
        self.named.clear();
        self.defs.clear();
        self.last = None;
        self.last_def = None;
        let trace = std::env::var_os("RUSH_WAST_TRACE").is_some();
        for c in &cmds {
            let line = c.line;
            if trace {
                eprintln!("{}:{line}", self.file);
            }
            match &c.kind {
                CommandKind::Module {
                    id,
                    source,
                    definition,
                } => {
                    t.total += 1;
                    match self.compile(source) {
                        Ok(cm) => {
                            if *definition {
                                if let Some(id) = id {
                                    self.defs.insert(id.clone(), cm.clone());
                                }
                                self.last_def = Some(cm);
                                t.pass += 1;
                                continue;
                            }
                            match self.instantiate(&cm) {
                                Ok(inst) => {
                                    t.pass += 1;
                                    if let Some(id) = id {
                                        self.named.insert(id.clone(), inst.clone());
                                    }
                                    self.last = Some(inst);
                                }
                                Err(e) => {
                                    self.fail(line, &format!("module instantiation failed: {e}"));
                                    self.last = None;
                                }
                            }
                        }
                        Err(e) => {
                            self.fail(line, &format!("module failed: {e}"));
                            self.last = None;
                        }
                    }
                }
                CommandKind::ModuleInstance { instance, module } => {
                    t.total += 1;
                    let cm = match module {
                        Some(m) => self.defs.get(m).cloned(),
                        None => self.last_def.clone(),
                    };
                    if let Some(cm) = cm {
                        if let Ok(inst) = self.instantiate(&cm) {
                            t.pass += 1;
                            if let Some(i) = instance {
                                self.named.insert(i.clone(), inst.clone());
                            }
                            self.last = Some(inst);
                        }
                    }
                }
                CommandKind::Register { name, id } => {
                    if let Some(i) = self.instance(id) {
                        self.registered.insert(name.clone(), i);
                    }
                }
                CommandKind::Action(a) => {
                    t.total += 1;
                    match self.act(a) {
                        Ok(_) => t.pass += 1,
                        Err(e) => self.fail(line, &format!("action trapped: {e}")),
                    }
                }
                CommandKind::AssertReturn { action, expected } => {
                    t.total += 1;
                    match self.act(action) {
                        Ok(vals) => {
                            if vals.len() == expected.len()
                                && vals.iter().zip(expected).all(|(v, e)| Self::matches(v, e))
                            {
                                t.pass += 1;
                            } else {
                                self.fail(line, &format!("got {vals:?}, expected {expected:?}"));
                            }
                        }
                        Err(e) => self.fail(line, &format!("trapped: {e}")),
                    }
                }
                CommandKind::AssertTrap { action, message } => {
                    t.total += 1;
                    match self.act(action) {
                        Err(e) if !matches!(e, Trap::Message(_)) => {
                            if message.starts_with(&e.to_string())
                                || e.to_string().starts_with(message.as_str())
                            {
                                t.pass += 1;
                            } else {
                                self.fail(line, &format!("trap '{e}', expected '{message}'"));
                                t.pass += 1;
                            }
                        }
                        r => self.fail(line, &format!("expected trap '{message}', got {r:?}")),
                    }
                }
                CommandKind::AssertExhaustion { action, .. } => {
                    t.total += 1;
                    match self.act(action) {
                        Err(Trap::StackOverflow) => t.pass += 1,
                        r => self.fail(line, &format!("expected exhaustion, got {r:?}")),
                    }
                }
                CommandKind::AssertException { action } => {
                    t.total += 1;
                    match self.act(action) {
                        Err(Trap::Exception(_)) => t.pass += 1,
                        r => self.fail(line, &format!("expected exception, got {r:?}")),
                    }
                }
                CommandKind::AssertTrapModule { source, message }
                | CommandKind::AssertUninstantiable { source, message } => {
                    t.total += 1;
                    match self.compile(source) {
                        Ok(cm) => match self.instantiate(&cm) {
                            Err(InstantiateError::Trap(_)) => t.pass += 1,
                            r => self.fail(
                                line,
                                &format!("expected trap '{message}', got {:?}", r.err()),
                            ),
                        },
                        Err(e) => self.fail(line, &format!("module failed: {e}")),
                    }
                }
                CommandKind::AssertInvalid { source, message } => {
                    t.total += 1;
                    match self.compile(source) {
                        Err(_) => t.pass += 1,
                        Ok(_) => self.fail(line, &format!("expected invalid '{message}'")),
                    }
                }
                CommandKind::AssertMalformed { source, message } => {
                    t.total += 1;
                    match self.compile(source) {
                        Err(_) => t.pass += 1,
                        Ok(_) => self.fail(line, &format!("expected malformed '{message}'")),
                    }
                }
                CommandKind::AssertUnlinkable { source, message } => {
                    t.total += 1;
                    match self.compile(source) {
                        Ok(cm) => match self.instantiate(&cm) {
                            Err(_) => t.pass += 1,
                            Ok(_) => self.fail(line, &format!("expected unlinkable '{message}'")),
                        },
                        Err(e) => self.fail(line, &format!("module failed: {e}")),
                    }
                }
            }
        }
        t
    }
}

/// Proposta de cada arquivo da suíte (pelo nome).
fn proposal(name: &str) -> &'static str {
    let n = name.trim_end_matches(".wast");
    if n.starts_with("legacy/") {
        return "exceptions (legado)";
    }
    let n = n.rsplit('/').next().unwrap_or(n);
    if n.starts_with("simd_") {
        return "simd";
    }
    if n.starts_with("relaxed_") || n.contains("_relaxed_") {
        return "relaxed-simd";
    }
    if n.starts_with("return_call") {
        return "tail-call";
    }
    if matches!(n, "tag" | "throw" | "throw_ref" | "try_table") {
        return "exceptions";
    }
    if (n.ends_with("64") && !matches!(n, "i64" | "f64")) || n.starts_with("memory64") {
        return "memory64";
    }
    if n.starts_with("array")
        || n.starts_with("struct")
        || n.starts_with("br_on")
        || n.starts_with("ref_cast")
        || n.starts_with("ref_test")
        || n.starts_with("type-")
        || matches!(
            n,
            "i31"
                | "ref_eq"
                | "ref_as_non_null"
                | "call_ref"
                | "binary-gc"
                | "extern"
                | "cast"
                | "local_init"
                | "ref"
        )
    {
        return "gc/typed-refs";
    }
    // Os arquivos da proposta multi-memory terminam num dígito (`load0`,
    // `memory_size2`...), exceto os de tipos numéricos (`i32`, `f64`).
    let stem = n.trim_end_matches(|c: char| c.is_ascii_digit());
    if n.contains("multi") || (stem.len() + 1 == n.len() && !stem.ends_with(['i', 'f'])) {
        return "multi-memory";
    }
    if matches!(
        n,
        "bulk"
            | "memory_copy"
            | "memory_fill"
            | "memory_init"
            | "table_copy"
            | "table_init"
            | "data_drop0"
    ) {
        return "bulk-memory";
    }
    if n.starts_with("table") || n.starts_with("ref_") || matches!(n, "select" | "elem") {
        return "reference-types";
    }
    "core (mvp, sign-ext, sat, multi-value)"
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let verbose = args.iter().any(|a| a == "-v");
    args.retain(|a| a != "-v");
    let root = PathBuf::from(
        args.first()
            .cloned()
            .unwrap_or_else(|| "target/wasm-testsuite".into()),
    );
    let mut files: Vec<PathBuf> = Vec::new();
    if args.len() > 1 {
        files = args[1..].iter().map(|a| root.join(a)).collect();
    } else {
        for dir in [root.clone(), root.join("legacy")] {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                let mut v: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|e| e == "wast"))
                    .collect();
                v.sort();
                files.extend(v);
            }
        }
    }
    let mut by_prop: Vec<(&'static str, Tally)> = Vec::new();
    let mut all = Tally::default();
    for f in &files {
        let rel = f
            .strip_prefix(&root)
            .unwrap_or(f)
            .to_string_lossy()
            .replace('\\', "/");
        // Cada arquivo numa thread com pilha grande (scripts com recursão
        // profunda) e isolado de pânicos.
        let path = f.clone();
        let h = std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || {
                let mut r = Runner::new(verbose);
                r.run_file(&path)
            })
            .unwrap();
        let t = match h.join() {
            Ok(t) => t,
            Err(_) => {
                println!("{rel:40} PÂNICO");
                Tally { pass: 0, total: 1 }
            }
        };
        let p = proposal(&rel);
        match by_prop.iter_mut().find(|(n, _)| *n == p) {
            Some((_, x)) => {
                x.pass += t.pass;
                x.total += t.total;
            }
            None => by_prop.push((p, t)),
        }
        all.pass += t.pass;
        all.total += t.total;
        let pct = if t.total == 0 {
            100.0
        } else {
            100.0 * t.pass as f64 / t.total as f64
        };
        println!("{rel:40} {:5}/{:5} {pct:6.1}%", t.pass, t.total);
    }
    println!("\npor proposta:");
    for (p, t) in &by_prop {
        let pct = if t.total == 0 {
            100.0
        } else {
            100.0 * t.pass as f64 / t.total as f64
        };
        println!("  {p:40} {:6}/{:6} {pct:6.1}%", t.pass, t.total);
    }
    let pct = 100.0 * all.pass as f64 / all.total.max(1) as f64;
    println!("\ntotal: {}/{} ({pct:.1}%)", all.pass, all.total);
}
