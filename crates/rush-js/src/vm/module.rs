//! Módulos ES: registros, carregador do embutidor, ligações vivas, `import()`
//! e `import.meta`.
//!
//! Cada módulo compila para um código de topo cujo ambiente (todas as
//! ligações do topo) é criado aqui, antes da execução: assim os imports dos
//! outros módulos apontam direto para os slots do exportador (ligações
//! vivas, com TDZ). O prólogo (funções içadas) roda na instanciação e para
//! num `InitialYield(2)`; a avaliação retoma a corrotina como uma função
//! async, o que dá `await` no topo (TLA) de graça.

use std::collections::HashMap;
use std::rc::Rc;

use crate::bytecode::{Code, ImportName, ModuleInfo};
use crate::heap::{ObjKind, Object, PState};
use crate::value::{EnvRef, Key, ObjRef, Value};

use super::jobs::RESUME_NEXT;
use super::{Frame, JsError, JsResult, Runtime, MAX_FRAMES};

/// Carregador do embutidor: `(especificador, url de quem importa)` →
/// `(url final, fonte)`. A url final identifica o módulo (sem repetição).
pub type ModuleLoader = Box<dyn FnMut(&str, &str) -> Result<(String, String), String>>;

/// Carregador assíncrono para `import()` dinâmico: `(spec, referrer, promise)` →
/// `Ok(Some((url, src)))` se já disponível, `Ok(None)` se a busca segue em
/// segundo plano (o embutidor chamará [`Runtime::finish_dynamic_import`]),
/// ou `Err(msg)`.
pub type AsyncModuleLoader =
    Box<dyn FnMut(&str, &str, super::Root) -> Result<Option<(String, String)>, String>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    New,
    Linking,
    Linked,
    /// Corpo começou (pode estar esperando um `await` do topo).
    Evaluating,
    Evaluated,
}

/// Para onde aponta uma ligação importada.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cell {
    Unresolved,
    Binding(EnvRef, u32),
    Namespace(u32),
}

pub(crate) struct Record {
    url: Rc<str>,
    code: Rc<Code>,
    info: Rc<ModuleInfo>,
    requested: Vec<u32>,
    env: Option<EnvRef>,
    co: Option<ObjRef>,
    cells: Vec<Cell>,
    status: Status,
    error: Option<Value>,
    namespace: Option<ObjRef>,
    ns_exports: Rc<Vec<(Key, Cell)>>,
    meta: Option<ObjRef>,
}

#[derive(Default)]
pub(crate) struct Modules {
    list: Vec<Record>,
    by_url: HashMap<Rc<str>, u32>,
    loader: Option<ModuleLoader>,
    async_loader: Option<AsyncModuleLoader>,
}

impl Modules {
    pub(crate) fn roots(&self, vals: &mut Vec<Value>, envs: &mut Vec<EnvRef>) {
        for r in &self.list {
            envs.extend(r.env);
            vals.extend(r.co.map(Value::Object));
            vals.extend(r.error);
            vals.extend(r.namespace.map(Value::Object));
            vals.extend(r.meta.map(Value::Object));
        }
    }
}

/// Resolve um especificador relativo (`./`, `../`, `/`) contra a url de
/// quem importa. Urls absolutas e especificadores "nus" voltam iguais.
pub fn resolve_specifier(spec: &str, referrer: &str) -> String {
    let is_rel = spec.starts_with("./") || spec.starts_with("../") || spec.starts_with('/');
    if !is_rel {
        return spec.to_string();
    }
    // Origem (esquema://host) e caminho de quem importa.
    let (origin, path) = match referrer.find("://") {
        Some(i) => {
            let rest = &referrer[i + 3..];
            match rest.find('/') {
                Some(j) => (&referrer[..i + 3 + j], &rest[j..]),
                None => (referrer, "/"),
            }
        }
        None => ("", referrer),
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut parts: Vec<&str> = if spec.starts_with('/') {
        Vec::new()
    } else {
        let mut p: Vec<&str> = path.split('/').collect();
        p.pop();
        p
    };
    let (spec_path, suffix) = match spec.find(['?', '#']) {
        Some(i) => (&spec[..i], &spec[i..]),
        None => (spec, ""),
    };
    for seg in spec_path.split('/') {
        match seg {
            "." => {}
            ".." => {
                if parts.len() > 1 || (parts.len() == 1 && !parts[0].is_empty()) {
                    parts.pop();
                }
            }
            s => parts.push(s),
        }
    }
    let mut out = parts.join("/");
    if !out.starts_with('/') && (!origin.is_empty() || path.starts_with('/')) {
        out.insert(0, '/');
    }
    format!("{origin}{out}{suffix}")
}

/// Callback de `import()`: devolve o namespace do módulo (dados = id).
fn import_fulfilled(rt: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
    let id = match rt.callee_data() {
        Value::Number(n) => n as u32,
        _ => return Ok(Value::Undefined),
    };
    Ok(rt.module_namespace(id))
}

/// Callback de `finish_dynamic_import`: resolve a promise `cap` com o namespace do módulo.
/// Dados: array `[cap, id]`.
fn import_pipe_ok(rt: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
    let Value::Object(d) = rt.callee_data() else {
        return Ok(Value::Undefined);
    };
    let el = rt.heap.obj(d).elements();
    let (Some(Value::Object(cap)), Some(Value::Number(id))) = (el.get(0), el.get(1)) else {
        return Ok(Value::Undefined);
    };
    let ns = rt.module_namespace(id as u32);
    rt.resolve_promise(cap, ns);
    Ok(Value::Undefined)
}

/// Callback de `finish_dynamic_import`: rejeita a promise `cap` com o erro da avaliação.
/// Dados: `cap`.
fn import_pipe_err(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let Value::Object(cap) = rt.callee_data() else {
        return Ok(Value::Undefined);
    };
    let e = args.first().copied().unwrap_or(Value::Undefined);
    rt.reject_promise(cap, e);
    Ok(Value::Undefined)
}

/// Continuação da avaliação depois do `await` de topo de um módulo.
/// Dados: array `[cap, i, ids...]`.
fn eval_continue(rt: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
    if let Some((cap, i, order)) = take_eval_state(rt) {
        rt.module_run_from(order, i, cap);
    }
    Ok(Value::Undefined)
}

fn eval_failed(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let e = args.first().copied().unwrap_or(Value::Undefined);
    if let Some((cap, i, order)) = take_eval_state(rt) {
        rt.module_fail(&order, i.saturating_sub(1), cap, e);
    }
    Ok(Value::Undefined)
}

fn take_eval_state(rt: &mut Runtime) -> Option<(ObjRef, usize, Vec<u32>)> {
    let Value::Object(d) = rt.callee_data() else {
        return None;
    };
    let el = rt.heap.obj(d).elements();
    let Some(Value::Object(cap)) = el.get(0) else {
        return None;
    };
    let i = match el.get(1) {
        Some(Value::Number(n)) => n as usize,
        _ => return None,
    };
    let order = el
        .iter()
        .skip(2)
        .map(|v| match v {
            Value::Number(n) => n as u32,
            _ => 0,
        })
        .collect();
    Some((cap, i, order))
}

impl Runtime {
    /// Define o carregador de módulos (ver [`ModuleLoader`]).
    pub fn set_module_loader(
        &mut self,
        f: impl FnMut(&str, &str) -> Result<(String, String), String> + 'static,
    ) {
        self.modules.loader = Some(Box::new(f));
    }

    /// Define o carregador assíncrono de `import()` (ver [`AsyncModuleLoader`]).
    pub fn set_async_module_loader(
        &mut self,
        f: impl FnMut(&str, &str, super::Root) -> Result<Option<(String, String)>, String> + 'static,
    ) {
        self.modules.async_loader = Some(Box::new(f));
    }

    /// Conclui um `import()` pendente iniciado por [`Self::set_async_module_loader`].
    pub fn finish_dynamic_import(
        &mut self,
        promise: super::Root,
        result: Result<(String, String), String>,
    ) {
        let cap_val = self.rooted(promise);
        self.unroot(promise);
        let Value::Object(cap) = cap_val else {
            return;
        };
        let mark = self.temp_roots.len();
        self.temp_roots.push(Value::Object(cap));
        self.complete_dynamic_import_into(cap, result);
        self.temp_roots.truncate(mark);
        let _ = self.finish_outer(Ok(Value::Undefined));
    }

    fn complete_dynamic_import_into(
        &mut self,
        cap: ObjRef,
        result: Result<(String, String), String>,
    ) {
        let r: JsResult<u32> = (|| {
            let (url, src) =
                result.map_err(|m| self.type_error(&format!("Failed to load module: {m}")))?;
            let id = match self.modules.by_url.get(url.as_str()) {
                Some(&id) => id,
                None => self.load_module(&url, Some(&src))?,
            };
            self.link_module(id)?;
            Ok(id)
        })();
        match r {
            Ok(id) => {
                let p = self.evaluate_module(id);
                let mark = self.temp_roots.len();
                self.temp_roots.push(Value::Object(p));
                let data = self.alloc_array(vec![Value::Object(cap), Value::Number(id as f64)]);
                self.temp_roots.push(Value::Object(data));
                let ok_fn = self.make_native("", import_pipe_ok, 1, false, Value::Object(data));
                self.temp_roots.push(Value::Object(ok_fn));
                let err_fn = self.make_native("", import_pipe_err, 1, false, Value::Object(cap));
                self.temp_roots.push(Value::Object(err_fn));
                self.then_internal(p, Value::Object(ok_fn), Value::Object(err_fn));
                self.temp_roots.truncate(mark);
            }
            Err(e) => {
                self.reject_promise(cap, e);
            }
        }
    }

    /// Carrega, liga e avalia um módulo (e as dependências, pelo
    /// carregador). Devolve a promise da avaliação; erros de sintaxe e de
    /// ligação voltam como `Err`. As microtarefas rodam no fim (como em
    /// `eval_script`).
    pub fn eval_module(&mut self, url: &str, src: &str) -> Result<Value, JsError> {
        let r = (|| {
            let id = self.load_module(url, Some(src))?;
            self.link_module(id)?;
            Ok(Value::Object(self.evaluate_module(id)))
        })();
        let r = self.finish_outer(r);
        r.map_err(|e| self.to_js_error(e))
    }

    /// Como [`Self::eval_module`], para um módulo escrito na própria página:
    /// `url` é só a base dele (a da página, igual para todos). Cada um é um
    /// módulo novo, que ninguém importa pelo endereço.
    pub fn eval_inline_module(&mut self, url: &str, src: &str) -> Result<Value, JsError> {
        let r = (|| {
            let id = self.add_module(url, src, false)?;
            self.link_module(id)?;
            Ok(Value::Object(self.evaluate_module(id)))
        })();
        let r = self.finish_outer(r);
        r.map_err(|e| self.to_js_error(e))
    }

    /// Namespace de um módulo já carregado (pela url), se houver.
    pub fn module_namespace_of(&mut self, url: &str) -> Option<Value> {
        let id = *self.modules.by_url.get(url)?;
        Some(self.module_namespace(id))
    }

    /// Resultado de uma promise: `Some(Ok(v))` cumprida, `Some(Err(e))`
    /// rejeitada, `None` pendente (ou não é promise).
    pub fn promise_result(&self, p: Value) -> Option<Result<Value, Value>> {
        let Value::Object(o) = p else { return None };
        match self.promise_state(o)? {
            (PState::Fulfilled, v) => Some(Ok(v)),
            (PState::Rejected, e) => Some(Err(e)),
            _ => None,
        }
    }

    fn call_loader(&mut self, spec: &str, referrer: &str) -> JsResult<(String, String)> {
        let Some(mut l) = self.modules.loader.take() else {
            return Err(self.type_error(&format!(
                "Failed to resolve module specifier '{spec}': no module loader"
            )));
        };
        let r = l(spec, referrer);
        self.modules.loader = Some(l);
        r.map_err(|m| self.type_error(&format!("Failed to load module '{spec}': {m}")))
    }

    /// Compila e registra o módulo `url` (e, recursivamente, os pedidos).
    fn load_module(&mut self, url: &str, src: Option<&str>) -> JsResult<u32> {
        if let Some(&id) = self.modules.by_url.get(url) {
            return Ok(id);
        }
        match src {
            Some(s) => self.add_module(url, s, true),
            None => Err(self.type_error(&format!("Module '{url}' not loaded"))),
        }
    }

    /// `shared`: outros módulos o encontram pelo endereço.
    fn add_module(&mut self, url: &str, src: &str, shared: bool) -> JsResult<u32> {
        let t0 = std::time::Instant::now();
        let prog = crate::parser::parse_module(src);
        crate::perf::update(|p| {
            p.parse_us += crate::perf::us(t0);
            p.parse_bytes += src.len() as u64;
        });
        let prog = match prog {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("{} ({}:{}:{})", e.msg, url, e.line, e.col);
                return Err(self.syntax_error(&msg));
            }
        };
        let script = Rc::new(crate::bytecode::ScriptInfo::new(url, Rc::from(src)));
        let id = self.modules.list.len() as u32;
        script.module_id.set(id);
        self.debug_new_script(&script);
        let t0 = std::time::Instant::now();
        let compiled = crate::compiler::compile_program(&mut self.heap, &prog, script.clone());
        crate::perf::update(|p| p.compile_us += crate::perf::us(t0));
        let code = match compiled {
            Ok(c) => c,
            Err(e) => {
                let (l, c) = script.line_col(e.pos);
                let msg = format!("{} ({}:{}:{})", e.msg, url, l, c);
                return Err(self.syntax_error(&msg));
            }
        };
        let info = code.module.clone().unwrap_or_default();
        let key: Rc<str> = Rc::from(url);
        self.modules.list.push(Record {
            url: key.clone(),
            code,
            info: info.clone(),
            requested: Vec::new(),
            env: None,
            co: None,
            cells: vec![Cell::Unresolved; info.imports.len()],
            status: Status::New,
            error: None,
            namespace: None,
            ns_exports: Rc::new(Vec::new()),
            meta: None,
        });
        if shared {
            self.modules.by_url.insert(key, id);
        }
        let mut req = Vec::with_capacity(info.requests.len());
        for spec in info.requests.iter() {
            let loaded = match self.call_loader(spec, url) {
                Ok((rurl, rsrc)) => match self.modules.by_url.get(rurl.as_str()) {
                    Some(&r) => Ok(r),
                    None => self.load_module(&rurl, Some(&rsrc)),
                },
                Err(e) => Err(e),
            };
            match loaded {
                Ok(rid) => req.push(rid),
                Err(e) => {
                    // O registro fica no mapa (outros módulos do grafo já
                    // podem apontar para ele), mas com o erro: quem o
                    // importar depois falha igual, em vez de ligar um
                    // módulo sem os pedidos resolvidos.
                    self.modules.list[id as usize].error = Some(e);
                    return Err(e);
                }
            }
        }
        self.modules.list[id as usize].requested = req;
        Ok(id)
    }

    /// Instancia o grafo de `root` (ambientes e prólogos) e resolve imports.
    fn link_module(&mut self, root: u32) -> JsResult<()> {
        let mut fresh = Vec::new();
        self.instantiate(root, &mut fresh)?;
        for id in fresh {
            let info = self.modules.list[id as usize].info.clone();
            for (k, (req, name)) in info.imports.iter().enumerate() {
                let target = self.modules.list[id as usize].requested[*req as usize];
                let cell = match name {
                    ImportName::Namespace => Cell::Namespace(target),
                    ImportName::Name(n) => {
                        let mut seen = Vec::new();
                        match self.resolve_export(target, n, &mut seen) {
                            Some(c) => c,
                            None => {
                                let u = self.modules.list[target as usize].url.clone();
                                return Err(self.syntax_error(&format!(
                                    "The requested module '{u}' does not provide an export named '{n}'"
                                )));
                            }
                        }
                    }
                };
                self.modules.list[id as usize].cells[k] = cell;
            }
        }
        Ok(())
    }

    fn instantiate(&mut self, id: u32, fresh: &mut Vec<u32>) -> JsResult<()> {
        let r = &self.modules.list[id as usize];
        if r.status == Status::New {
            if let Some(e) = r.error {
                // Falhou ao carregar (um pedido não veio).
                return Err(e);
            }
        }
        if self.modules.list[id as usize].status != Status::New {
            return Ok(());
        }
        self.modules.list[id as usize].status = Status::Linking;
        let req = self.modules.list[id as usize].requested.clone();
        for r in req {
            self.instantiate(r, fresh)?;
        }
        let (code, size) = {
            let r = &self.modules.list[id as usize];
            (r.code.clone(), r.info.env_size)
        };
        let env = self.heap.alloc_env(None, size as usize);
        self.modules.list[id as usize].env = Some(env);
        // Prólogo: funções içadas e TDZ, até o `InitialYield(2)`.
        let co = self.run_module_code(code, env)?;
        let r = &mut self.modules.list[id as usize];
        r.co = co.as_object();
        r.status = Status::Linked;
        fresh.push(id);
        Ok(())
    }

    fn run_module_code(&mut self, code: Rc<Code>, env: EnvRef) -> JsResult<Value> {
        self.stack.push(Value::Undefined);
        self.stack.push(Value::Undefined);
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
            env: Some(env),
            this: Value::Undefined,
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

    /// ResolveExport: `None` se não existe, circular ou ambíguo.
    fn resolve_export(&self, id: u32, name: &str, seen: &mut Vec<(u32, Rc<str>)>) -> Option<Cell> {
        if seen.iter().any(|(m, n)| *m == id && &**n == name) {
            return None;
        }
        seen.push((id, Rc::from(name)));
        let r = &self.modules.list[id as usize];
        for (en, slot) in &r.info.local_exports {
            if &**en == name {
                return r.env.map(|e| Cell::Binding(e, *slot));
            }
        }
        for (en, req, iname) in &r.info.indirect_exports {
            if &**en == name {
                let target = r.requested[*req as usize];
                return match iname {
                    ImportName::Namespace => Some(Cell::Namespace(target)),
                    ImportName::Name(n) => self.resolve_export(target, n, seen),
                };
            }
        }
        if name == "default" {
            return None;
        }
        let mut found: Option<Cell> = None;
        for req in &r.info.star_exports {
            let target = r.requested[*req as usize];
            if let Some(c) = self.resolve_export(target, name, seen) {
                match found {
                    Some(f) if f != c => return None,
                    _ => found = Some(c),
                }
            }
        }
        found
    }

    fn exported_names(&self, id: u32, seen: &mut Vec<u32>, out: &mut Vec<Rc<str>>) {
        if seen.contains(&id) {
            return;
        }
        seen.push(id);
        let r = &self.modules.list[id as usize];
        for (en, _) in &r.info.local_exports {
            out.push(Rc::from(&**en));
        }
        for (en, _, _) in &r.info.indirect_exports {
            out.push(Rc::from(&**en));
        }
        for req in &r.info.star_exports {
            let target = r.requested[*req as usize];
            let mut sub = Vec::new();
            self.exported_names(target, seen, &mut sub);
            out.extend(sub.into_iter().filter(|n| &**n != "default"));
        }
    }

    /// Objeto namespace do módulo (criado na primeira vez).
    pub(crate) fn module_namespace(&mut self, id: u32) -> Value {
        if let Some(ns) = self.modules.list[id as usize].namespace {
            return Value::Object(ns);
        }
        let mut o = Object::new(None, ObjKind::Namespace(id));
        o.set_extensible(false);
        let ns = self.alloc_obj(o);
        self.modules.list[id as usize].namespace = Some(ns);
        let tk = Key::Sym(self.syms.to_string_tag);
        let mv = self.str_value("Module");
        self.heap.add_prop(ns, tk, mv, 0);
        let mut names = Vec::new();
        self.exported_names(id, &mut Vec::new(), &mut names);
        names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        names.dedup();
        let mut exports = Vec::with_capacity(names.len());
        for n in names {
            if let Some(c) = self.resolve_export(id, &n, &mut Vec::new()) {
                if let Cell::Namespace(m) = c {
                    self.module_namespace(m);
                }
                let k = match crate::value::canonical_index(n.encode_utf16(), n.len()) {
                    Some(i) => Key::Index(i),
                    None => Key::Str(self.heap.intern_pinned(&n)),
                };
                exports.push((k, c));
            }
        }
        self.modules.list[id as usize].ns_exports = Rc::new(exports);
        Value::Object(ns)
    }

    fn cell_value(&self, c: Cell) -> Value {
        match c {
            Cell::Binding(e, slot) => self
                .heap
                .env(e)
                .get_opt(slot as usize)
                .unwrap_or(Value::Undefined),
            Cell::Namespace(m) => self.modules.list[m as usize]
                .namespace
                .map_or(Value::Undefined, Value::Object),
            Cell::Unresolved => Value::Undefined,
        }
    }

    /// Propriedade de um namespace (para `get_own` e afins).
    pub(crate) fn namespace_get(&self, id: u32, key: Key) -> Option<Value> {
        let r = self.modules.list.get(id as usize)?;
        let (_, c) = r.ns_exports.iter().find(|(k, _)| *k == key)?;
        let v = self.cell_value(*c);
        Some(if v.is_empty() { Value::Undefined } else { v })
    }

    pub(crate) fn namespace_keys(&self, id: u32) -> Vec<Key> {
        match self.modules.list.get(id as usize) {
            Some(r) => r.ns_exports.iter().map(|(k, _)| *k).collect(),
            None => Vec::new(),
        }
    }

    /// `GetImport(k)` no código `code`.
    pub(crate) fn read_import(&mut self, code: &Code, k: u32) -> JsResult<Value> {
        let mid = code.script.module_id.get();
        let cell = self
            .modules
            .list
            .get(mid as usize)
            .and_then(|r| r.cells.get(k as usize).copied())
            .unwrap_or(Cell::Unresolved);
        let v = match cell {
            Cell::Namespace(m) => self.module_namespace(m),
            c => self.cell_value(c),
        };
        if v.is_empty() || cell == Cell::Unresolved {
            let name = code
                .script
                .imports
                .borrow()
                .get(k as usize)
                .map(|a| a.to_string())
                .unwrap_or_default();
            return Err(
                self.reference_error(&format!("Cannot access '{name}' before initialization"))
            );
        }
        Ok(v)
    }

    /// Avalia o grafo de `root`; devolve a promise do resultado.
    fn evaluate_module(&mut self, root: u32) -> ObjRef {
        let cap = self.new_promise();
        let mut order = Vec::new();
        let mut seen = Vec::new();
        self.eval_order(root, &mut seen, &mut order);
        self.module_run_from(order, 0, cap);
        cap
    }

    fn eval_order(&self, id: u32, seen: &mut Vec<u32>, out: &mut Vec<u32>) {
        if seen.contains(&id) {
            return;
        }
        seen.push(id);
        for &r in &self.modules.list[id as usize].requested {
            self.eval_order(r, seen, out);
        }
        out.push(id);
    }

    /// Roda (em ordem) os corpos a partir de `i`; pausa no primeiro módulo
    /// com `await` pendente e continua quando ele terminar.
    pub(crate) fn module_run_from(&mut self, order: Vec<u32>, mut i: usize, cap: ObjRef) {
        let mark = self.temp_roots.len();
        self.temp_roots.push(Value::Object(cap));
        while i < order.len() {
            let m = order[i];
            let status = self.modules.list[m as usize].status;
            if status == Status::Evaluated {
                if let Some(e) = self.modules.list[m as usize].error {
                    self.reject_promise(cap, e);
                    self.temp_roots.truncate(mark);
                    return;
                }
                i += 1;
                continue;
            }
            let Some(co) = self.modules.list[m as usize].co else {
                i += 1;
                continue;
            };
            if status == Status::Linked {
                self.modules.list[m as usize].status = Status::Evaluating;
                // Erros já rejeitam a promise da corrotina.
                let _ = self.co_resume(co, Value::Undefined, RESUME_NEXT);
            }
            let p = self.co_ref(co).and_then(|c| c.promise.as_object());
            let Some(p) = p else {
                i += 1;
                continue;
            };
            self.mark_handled(p);
            match self.promise_state(p) {
                Some((PState::Fulfilled, _)) => {
                    self.modules.list[m as usize].status = Status::Evaluated;
                    i += 1;
                }
                Some((PState::Rejected, e)) => {
                    self.module_fail(&order, i, cap, e);
                    self.temp_roots.truncate(mark);
                    return;
                }
                _ => {
                    // `await` no topo: continua quando a promise assentar.
                    let mut st = vec![Value::Object(cap), Value::Number((i + 1) as f64)];
                    st.extend(order.iter().map(|&x| Value::Number(x as f64)));
                    let data = Value::Object(self.alloc_array(st));
                    self.temp_roots.push(data);
                    let ok = self.make_native("", eval_continue, 1, false, data);
                    self.temp_roots.push(Value::Object(ok));
                    let fail = self.make_native("", eval_failed, 1, false, data);
                    self.temp_roots.push(Value::Object(fail));
                    let d = self.then_internal(p, Value::Object(ok), Value::Object(fail));
                    self.mark_handled(d);
                    self.temp_roots.truncate(mark);
                    return;
                }
            }
        }
        self.fulfill_promise(cap, Value::Undefined);
        self.temp_roots.truncate(mark);
    }

    /// O módulo `order[i]` falhou com `e`: ele e os seguintes ficam com o
    /// erro; a promise da avaliação é rejeitada.
    pub(crate) fn module_fail(&mut self, order: &[u32], i: usize, cap: ObjRef, e: Value) {
        for &m in &order[i.min(order.len())..] {
            let r = &mut self.modules.list[m as usize];
            if r.status != Status::Evaluated || r.error.is_none() {
                r.status = Status::Evaluated;
                r.error = Some(e);
            }
        }
        self.reject_promise(cap, e);
    }

    fn mark_handled(&mut self, p: ObjRef) {
        if let ObjKind::Promise(d) = &mut self.heap.obj_mut(p).kind {
            d.handled = true;
        }
    }

    /// `import(spec)` a partir do código `code`.
    pub(crate) fn dynamic_import(&mut self, code: &Code, spec: Value) -> Value {
        let mid = code.script.module_id.get();
        let referrer = match self.modules.list.get(mid as usize) {
            Some(r) => r.url.to_string(),
            None => code.script.name.clone(),
        };
        let cap = self.new_promise();
        let mark = self.temp_roots.len();
        self.temp_roots.push(Value::Object(cap));
        let s = match self.to_rust(spec) {
            Ok(s) => s,
            Err(e) => {
                self.reject_promise(cap, e);
                self.temp_roots.truncate(mark);
                return Value::Object(cap);
            }
        };
        if let Some(&id) = self.modules.by_url.get(s.as_str()) {
            let out = match self.link_module(id) {
                Ok(()) => {
                    let p = self.evaluate_module(id);
                    self.temp_roots.push(Value::Object(p));
                    let f =
                        self.make_native("", import_fulfilled, 1, false, Value::Number(id as f64));
                    self.temp_roots.push(Value::Object(f));
                    Value::Object(self.then_internal(p, Value::Object(f), Value::Undefined))
                }
                Err(e) => {
                    self.reject_promise(cap, e);
                    Value::Object(cap)
                }
            };
            self.temp_roots.truncate(mark);
            return out;
        }
        if let Some(mut async_loader) = self.modules.async_loader.take() {
            let root = self.root(Value::Object(cap));
            let res = async_loader(&s, &referrer, root);
            self.modules.async_loader = Some(async_loader);
            match res {
                Ok(None) => {
                    // Em andamento assíncrono: devolve a Promise pendente sem bloquear!
                    self.temp_roots.truncate(mark);
                    return Value::Object(cap);
                }
                Ok(Some((url, src))) => {
                    self.unroot(root);
                    self.complete_dynamic_import_into(cap, Ok((url, src)));
                    self.temp_roots.truncate(mark);
                    return Value::Object(cap);
                }
                Err(msg) => {
                    self.unroot(root);
                    let err = self.type_error(&format!("Failed to load module '{s}': {msg}"));
                    self.reject_promise(cap, err);
                    self.temp_roots.truncate(mark);
                    return Value::Object(cap);
                }
            }
        }
        let r = (|| {
            let (url, src) = self.call_loader(&s, &referrer)?;
            let id = match self.modules.by_url.get(url.as_str()) {
                Some(&id) => id,
                None => self.load_module(&url, Some(&src))?,
            };
            self.link_module(id)?;
            Ok(id)
        })();
        let out = match r {
            Ok(id) => {
                let p = self.evaluate_module(id);
                self.temp_roots.push(Value::Object(p));
                let f = self.make_native("", import_fulfilled, 1, false, Value::Number(id as f64));
                self.temp_roots.push(Value::Object(f));
                Value::Object(self.then_internal(p, Value::Object(f), Value::Undefined))
            }
            Err(e) => {
                self.reject_promise(cap, e);
                Value::Object(cap)
            }
        };
        self.temp_roots.truncate(mark);
        out
    }

    /// `import.meta` do módulo de `code`.
    pub(crate) fn import_meta(&mut self, code: &Code) -> Value {
        let mid = code.script.module_id.get();
        let Some(r) = self.modules.list.get(mid as usize) else {
            let o = self.alloc_obj(Object::new(None, ObjKind::Ordinary));
            return Value::Object(o);
        };
        if let Some(m) = r.meta {
            return Value::Object(m);
        }
        let url = r.url.clone();
        let o = self.alloc_obj(Object::new(None, ObjKind::Ordinary));
        let uk = self.heap.key_from_rust("url");
        let uv = self.str_value(&url);
        self.heap.add_prop(o, uk, uv, crate::heap::DEFAULT_ATTRS);
        self.modules.list[mid as usize].meta = Some(o);
        Value::Object(o)
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_specifier;

    #[test]
    fn resolve() {
        assert_eq!(
            resolve_specifier("./b.js", "https://x.com/a/c.js"),
            "https://x.com/a/b.js"
        );
        assert_eq!(
            resolve_specifier("../b.js", "https://x.com/a/c.js"),
            "https://x.com/b.js"
        );
        assert_eq!(
            resolve_specifier("/z/b.js", "https://x.com/a/c.js"),
            "https://x.com/z/b.js"
        );
        assert_eq!(resolve_specifier("react", "https://x.com/a.js"), "react");
        assert_eq!(resolve_specifier("./b.js", "dir/a.js"), "dir/b.js");
        assert_eq!(resolve_specifier("../b.js", "/r/dir/a.js"), "/r/b.js");
    }

    #[test]
    fn async_dynamic_import_does_not_block() {
        use std::cell::RefCell;
        use std::rc::Rc;

        let mut rt = super::Runtime::new();
        let pending: Rc<RefCell<Option<(String, super::super::Root)>>> =
            Rc::new(RefCell::new(None));
        let p2 = pending.clone();
        rt.set_async_module_loader(move |spec, _referrer, promise| {
            *p2.borrow_mut() = Some((spec.to_string(), promise));
            Ok(None)
        });
        rt.eval_script(
            "var log = []; \
             import('./lazy.js').then(m => { log.push('got:' + m.val); }); \
             log.push('sync');",
            "test.js",
        )
        .unwrap();
        // Código síncrono já rodou sem esperar o módulo chegar.
        let before = rt.eval_script("log.join(',')", "test.js").unwrap();
        assert_eq!(rt.to_rust(before).unwrap(), "sync");

        // Agora o módulo chega e resolve a Promise pendente.
        let (url, promise) = pending.borrow_mut().take().expect("pending import");
        rt.finish_dynamic_import(promise, Ok((url, "export const val = 99;".into())));

        let after = rt.eval_script("log.join(',')", "test.js").unwrap();
        assert_eq!(rt.to_rust(after).unwrap(), "sync,got:99");
    }
}
