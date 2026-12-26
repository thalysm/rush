//! Chamadas e construção: funções de JS (frame novo), nativas, ligadas;
//! criação de closures e classes; compilação sob demanda; protocolo de
//! iteração.

use std::rc::Rc;

use crate::bytecode::{
    Code, FuncInfo, FIELD_PUBLIC, PRIV_FIELD, PRIV_GETTER, PRIV_METHOD, PRIV_SETTER,
};
use crate::heap::{
    ArrayIter, Closure, CtorKind, IterKind, Native, NativeFn, ObjKind, Object, CONFIGURABLE,
    HIDDEN, WRITABLE,
};
use crate::value::{Key, ObjRef, Value};

use super::{Frame, JsResult, Runtime, MAX_FRAMES};

pub(crate) enum Setup {
    /// Frame de JS empilhado: o interpretador continua nele.
    Frame,
    /// Função nativa já executada.
    Done(Value),
}

impl Runtime {
    /// Chama `f` com `this` e argumentos (de Rust ou de funções nativas).
    pub(crate) fn call_function(
        &mut self,
        f: Value,
        this: Value,
        args: &[Value],
    ) -> JsResult<Value> {
        if self.stack_spent() {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        self.native_depth += 1;
        let fidx = self.stack.len();
        self.stack.push(f);
        self.stack.push(this);
        self.stack.extend_from_slice(args);
        let r = match self.setup_call(fidx, args.len(), None) {
            Ok(Setup::Frame) => self.run_from_native(self.frames.len() - 1),
            Ok(Setup::Done(v)) => {
                self.stack.truncate(fidx);
                Ok(v)
            }
            Err(e) => {
                self.stack.truncate(fidx);
                Err(e)
            }
        };
        self.native_depth -= 1;
        r
    }

    /// `new f(...args)` com `new.target` explícito.
    pub(crate) fn construct_with(
        &mut self,
        f: Value,
        args: &[Value],
        nt: Value,
    ) -> JsResult<Value> {
        if !self.is_constructor(f) {
            let d = crate::builtins::console::inspect(self, f);
            return Err(self.type_error(&format!("{d} is not a constructor")));
        }
        if self.stack_spent() {
            return Err(self.range_error("Maximum call stack size exceeded"));
        }
        self.native_depth += 1;
        let fidx = self.stack.len();
        self.stack.push(f);
        self.stack.push(Value::Undefined);
        self.stack.extend_from_slice(args);
        self.stack.push(nt);
        self.stack.pop();
        let r = match self.setup_call(fidx, args.len(), Some(nt)) {
            Ok(Setup::Frame) => self.run_from_native(self.frames.len() - 1),
            Ok(Setup::Done(v)) => {
                self.stack.truncate(fidx);
                Ok(v)
            }
            Err(e) => {
                self.stack.truncate(fidx);
                Err(e)
            }
        };
        self.native_depth -= 1;
        r
    }

    fn fn_display_name(&self, o: ObjRef) -> String {
        match &self.heap.obj(o).kind {
            ObjKind::Function(c) => c.info.name.to_string(),
            _ => {
                let nk = self.atoms.name;
                match super::props::get_data_quiet(self, o, nk) {
                    Some(Value::String(s)) => self.heap.str(s).to_rust(),
                    _ => String::new(),
                }
            }
        }
    }

    /// Prepara a chamada com `[f this args...]` a partir de `fidx` na pilha.
    pub(crate) fn setup_call(
        &mut self,
        fidx: usize,
        argc: usize,
        new_target: Option<Value>,
    ) -> JsResult<Setup> {
        let fv = self.stack[fidx];
        let Value::Object(fo) = fv else {
            let d = crate::builtins::console::inspect(self, fv);
            return Err(self.type_error(&format!("{d} is not a function")));
        };
        if new_target.is_none() && self.enter_plain(fidx, argc, self.pc) {
            self.pc = 0;
            return Ok(Setup::Frame);
        }
        match &self.heap.obj(fo).kind {
            ObjKind::Function(c) => {
                let info = c.info.clone();
                let env = c.env;
                let ctor = c.ctor;
                let realm = c.realm;
                let (athis, ant) = (c.this_val(), c.new_target());
                let flags = info.flags;
                match new_target {
                    Some(_) if ctor == CtorKind::None => {
                        let n = self.fn_display_name(fo);
                        return Err(self.type_error(&format!("{n} is not a constructor")));
                    }
                    None if matches!(ctor, CtorKind::Base | CtorKind::Derived) => {
                        let n = self.fn_display_name(fo);
                        return Err(self.type_error(&format!(
                            "Class constructor {n} cannot be invoked without 'new'"
                        )));
                    }
                    _ => {}
                }
                let code = self.ensure_compiled(&info)?;
                let base = fidx + 2;
                let this = if flags.is_arrow {
                    athis
                } else if let Some(nt) = new_target {
                    if ctor == CtorKind::Derived {
                        Value::Empty
                    } else {
                        let op = self.realm_ref(realm).object_proto;
                        let proto = self.proto_from_ctor(nt, op)?;
                        Value::Object(self.alloc_obj(Object::new(proto, ObjKind::Ordinary)))
                    }
                } else {
                    let t = self.stack[fidx + 1];
                    if code.strict {
                        t
                    } else {
                        match t {
                            Value::Undefined | Value::Null => match self.realm_ref(realm).global {
                                Some(g) => Value::Object(g),
                                None => Value::Object(self.global_obj()),
                            },
                            Value::Object(_) => t,
                            _ => Value::Object(self.to_object(t)?),
                        }
                    }
                };
                // Daqui em diante (rest, arguments, corrotina, corpo) é o
                // realm da função.
                let saved_realm = self.cur_realm;
                self.enter_realm(realm);
                let nparams = code.n_params as usize;
                let rest = match code.rest_reg {
                    Some(_) => {
                        let extra: Vec<Value> = if argc > nparams {
                            self.stack[base + nparams..base + argc].to_vec()
                        } else {
                            Vec::new()
                        };
                        Some(Value::Object(self.alloc_array(extra)))
                    }
                    None => None,
                };
                let arguments = match code.args_reg {
                    Some(_) => {
                        let args = self.stack[base..base + argc].to_vec();
                        Some(Value::Object(self.create_arguments(args, fo, code.strict)))
                    }
                    None => None,
                };
                self.stack.truncate(base + argc.min(nparams));
                self.stack
                    .resize(base + code.n_regs as usize, Value::Undefined);
                if let (Some(r), Some(v)) = (code.rest_reg, rest) {
                    self.stack[base + r as usize] = v;
                }
                if let (Some(r), Some(v)) = (code.args_reg, arguments) {
                    self.stack[base + r as usize] = v;
                }
                if self.frames.len() >= MAX_FRAMES {
                    self.enter_realm(saved_realm);
                    return Err(self.range_error("Maximum call stack size exceeded"));
                }
                // Função async: a corrotina (com a promise do resultado)
                // existe desde o início; geradores criam a sua no
                // `InitialYield`, depois do prólogo.
                let co = if flags.is_async && !flags.is_generator {
                    let c = self.new_coroutine(crate::heap::CoKind::Async, None);
                    let p = self.new_promise();
                    if let Some(cm) = self.co_mut(c) {
                        cm.promise = Value::Object(p);
                    }
                    Some(c)
                } else {
                    None
                };
                if let Some(top) = self.frames.last_mut() {
                    top.pc = self.pc;
                }
                self.frames.push(Frame {
                    co,
                    code,
                    pc: 0,
                    base,
                    env,
                    this,
                    callee: Some(fo),
                    new_target: if flags.is_arrow {
                        ant
                    } else {
                        new_target.unwrap_or(Value::Undefined)
                    },
                    construct: new_target.is_some(),
                    derived: ctor == CtorKind::Derived,
                    saved_realm,
                });
                self.pc = 0;
                Ok(Setup::Frame)
            }
            ObjKind::Native(n) => {
                let f = n.f;
                let realm = n.realm;
                if new_target.is_some() && !n.ctor {
                    let name = self.fn_display_name(fo);
                    return Err(self.type_error(&format!("{name} is not a constructor")));
                }
                if self.stack_spent() {
                    return Err(self.range_error("Maximum call stack size exceeded"));
                }
                let this = if new_target.is_some() {
                    Value::Undefined
                } else {
                    self.stack[fidx + 1]
                };
                let r = self.call_native(f, fo, realm, this, fidx + 2, argc, new_target);
                Ok(Setup::Done(r?))
            }
            ObjKind::Bound(b) => {
                let target = b.target;
                let bthis = b.this;
                let bargs = b.args.clone();
                let n = bargs.len();
                self.stack[fidx] = Value::Object(target);
                if new_target.is_none() {
                    self.stack[fidx + 1] = bthis;
                }
                if n > 0 {
                    self.stack.splice(fidx + 2..fidx + 2, bargs);
                }
                let nt = new_target.map(|nt| {
                    if nt.same_ref(Value::Object(fo)) {
                        Value::Object(target)
                    } else {
                        nt
                    }
                });
                self.setup_call(fidx, argc + n, nt)
            }
            ObjKind::Proxy(p) if p.callable => {
                let this = self.stack[fidx + 1];
                let args = self.stack[fidx + 2..fidx + 2 + argc].to_vec();
                if self.stack_spent() {
                    return Err(self.range_error("Maximum call stack size exceeded"));
                }
                self.native_depth += 1;
                let r = match new_target {
                    Some(nt) => {
                        if !self.is_constructor(fv) {
                            self.native_depth -= 1;
                            let d = crate::builtins::console::inspect(self, fv);
                            return Err(self.type_error(&format!("{d} is not a constructor")));
                        }
                        self.proxy_construct(fo, &args, nt)
                    }
                    None => self.proxy_call(fo, this, &args),
                };
                self.native_depth -= 1;
                Ok(Setup::Done(r?))
            }
            _ => {
                let d = crate::builtins::console::inspect(self, fv);
                Err(self.type_error(&format!("{d} is not a function")))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call_native(
        &mut self,
        f: NativeFn,
        fo: ObjRef,
        realm: super::RealmId,
        this: Value,
        args_at: usize,
        argc: usize,
        new_target: Option<Value>,
    ) -> JsResult<Value> {
        let saved_nt = self.native_new_target;
        let saved_callee = self.native_callee;
        self.native_new_target = new_target.unwrap_or(Value::Undefined);
        self.native_callee = Some(fo);
        let mark = self.temp_roots.len();
        let saved_in = std::mem::replace(&mut self.in_native, true);
        let saved_realm = self.cur_realm;
        self.enter_realm(realm);
        // No nível zero, isto só marca onde a pilha começa.
        if self.native_depth == 0 {
            self.stack_spent();
        }
        self.native_depth += 1;
        let r = if argc <= 8 {
            let mut buf = [Value::Undefined; 8];
            buf[..argc].copy_from_slice(&self.stack[args_at..args_at + argc]);
            f(self, this, &buf[..argc])
        } else {
            let v = self.stack[args_at..args_at + argc].to_vec();
            f(self, this, &v)
        };
        #[cfg(feature = "perfil")]
        self.sample(Some(fo), "");
        self.native_depth -= 1;
        self.enter_realm(saved_realm);
        self.temp_roots.truncate(mark);
        self.native_new_target = saved_nt;
        self.native_callee = saved_callee;
        self.in_native = saved_in;
        // O resultado só estava enraizado nos temporários do nativo.
        if self.in_native {
            match r {
                Ok(v) | Err(v) => self.temp_roots.push(v),
            }
        }
        r
    }

    /// Roda JS chamado a partir de Rust/nativo: as alocações do JS não vão
    /// para `temp_roots` (o JS mantém seus valores na própria pilha) e o
    /// resultado é enraizado se quem chamou é nativo.
    pub(crate) fn run_from_native(&mut self, depth: usize) -> JsResult<Value> {
        let saved = std::mem::replace(&mut self.in_native, false);
        let r = self.run(depth);
        self.in_native = saved;
        if saved {
            match r {
                Ok(v) | Err(v) => self.temp_roots.push(v),
            }
        }
        r
    }

    /// Protótipo para objetos criados por `new` (`newTarget.prototype`).
    pub(crate) fn proto_from_ctor(
        &mut self,
        nt: Value,
        default: Option<ObjRef>,
    ) -> JsResult<Option<ObjRef>> {
        let pk = self.atoms.prototype;
        match self.get_prop(nt, pk)? {
            Value::Object(p) => Ok(Some(p)),
            _ => Ok(default),
        }
    }

    /// Compila a função na primeira chamada.
    pub(crate) fn ensure_compiled(&mut self, info: &Rc<FuncInfo>) -> JsResult<Rc<Code>> {
        if let Some(c) = info.code.borrow().as_ref() {
            return Ok(c.clone());
        }
        let t0 = std::time::Instant::now();
        let compiled = crate::compiler::compile_function(&mut self.heap, info);
        crate::perf::update(|p| {
            p.lazy_compile_us += crate::perf::us(t0);
            p.lazy_compiles += 1;
        });
        match compiled {
            Ok(c) => {
                *info.code.borrow_mut() = Some(c.clone());
                // Libera a AST da função assim que o bytecode está pronto.
                *info.ast.borrow_mut() = None;
                Ok(c)
            }
            Err(e) => {
                let (l, c) = info.script.line_col(e.pos);
                let msg = Self::syntax_msg(&e.msg, &info.script.name, l, c);
                Err(self.syntax_error(&msg))
            }
        }
    }

    fn create_arguments(&mut self, args: Vec<Value>, callee: ObjRef, strict: bool) -> ObjRef {
        let n = args.len();
        let o = Object::with_elements(self.realm.object_proto, ObjKind::Arguments, args);
        let a = self.alloc_obj(o);
        let lk = self.atoms.length;
        self.heap.add_prop(a, lk, Value::Number(n as f64), HIDDEN);
        let ik = Key::Sym(self.syms.iterator);
        if let Some(v) = self.realm.array_values {
            self.heap.add_prop(a, ik, Value::Object(v), HIDDEN);
        }
        let ck = self.atoms.callee;
        if !strict {
            self.heap.add_prop(a, ck, Value::Object(callee), HIDDEN);
        } else if let Some(acc) = self.realm.strict_callee {
            self.heap
                .add_prop(a, ck, Value::Object(acc), crate::heap::ACCESSOR);
        }
        a
    }

    // ------------------------------------------------------- funções

    /// Objeto de função com `length`, `name` e (opcional) `prototype`
    /// preguiçoso.
    fn function_object(
        &mut self,
        kind: ObjKind,
        proto: Option<ObjRef>,
        name: Value,
        length: u32,
        lazy_prototype: bool,
    ) -> ObjRef {
        let n = 2 + lazy_prototype as usize;
        let f = self.alloc_obj(Object::with_slots(proto, kind, n));
        let lk = self.atoms.length;
        let nk = self.atoms.name;
        self.heap
            .add_prop(f, lk, Value::Number(length as f64), CONFIGURABLE);
        self.heap.add_prop(f, nk, name, CONFIGURABLE);
        if lazy_prototype {
            let pk = self.atoms.prototype;
            self.heap.add_prop(f, pk, Value::Empty, WRITABLE);
        }
        f
    }

    pub(crate) fn make_closure(
        &mut self,
        info: Rc<FuncInfo>,
        env: Option<crate::value::EnvRef>,
        this_val: Value,
        new_target: Value,
        home: Option<ObjRef>,
    ) -> ObjRef {
        let fl = info.flags;
        let ctor = if fl.is_arrow
            || fl.is_method
            || fl.is_getter
            || fl.is_setter
            || fl.is_async
            || fl.is_generator
            || fl.is_class_field_init
        {
            CtorKind::None
        } else {
            CtorKind::Normal
        };
        let name = match info.name_str.get() {
            Some(s) => s,
            None => {
                let s = self.heap.intern_pinned(&info.name);
                info.name_str.set(Some(s));
                s
            }
        };
        let length = info.length;
        let (this_val, new_target) = if fl.is_arrow {
            (this_val, new_target)
        } else {
            (Value::Undefined, Value::Undefined)
        };
        let kind = ObjKind::Function(Box::new(Closure::new(
            info,
            env,
            home,
            ctor,
            this_val,
            new_target,
            self.cur_realm,
        )));
        let fp = match (fl.is_async, fl.is_generator) {
            (true, true) => self.realm.async_generator_function_proto,
            (false, true) => self.realm.generator_function_proto,
            (true, false) => self.realm.async_function_proto,
            _ => None,
        }
        .or(self.realm.function_proto);
        self.function_object(
            kind,
            fp,
            Value::String(name),
            length,
            ctor == CtorKind::Normal || fl.is_generator,
        )
    }

    pub(crate) fn make_native(
        &mut self,
        name: &str,
        f: NativeFn,
        length: u32,
        ctor: bool,
        data: Value,
    ) -> ObjRef {
        let fp = self.realm.function_proto;
        let nv = Value::String(self.heap.intern_str(name));
        self.function_object(
            ObjKind::Native(Box::new(Native {
                f,
                leaf: None,
                ctor,
                data,
                realm: self.cur_realm,
            })),
            fp,
            nv,
            length,
            false,
        )
    }

    /// Cria a classe: `(F, P)` = construtor e protótipo.
    pub(crate) fn create_class(
        &mut self,
        superclass: Value,
        info: Rc<FuncInfo>,
        env: Option<crate::value::EnvRef>,
    ) -> JsResult<(ObjRef, ObjRef)> {
        let (proto_parent, ctor_parent, derived) = match superclass {
            Value::Empty => (self.realm.object_proto, self.realm.function_proto, false),
            Value::Null => (None, self.realm.function_proto, true),
            v => {
                if !self.is_constructor(v) {
                    let d = crate::builtins::console::inspect(self, v);
                    return Err(self.type_error(&format!(
                        "Class extends value {d} is not a constructor or null"
                    )));
                }
                let pk = self.atoms.prototype;
                let pp = match self.get_prop(v, pk)? {
                    Value::Object(p) => Some(p),
                    Value::Null => None,
                    _ => {
                        return Err(self.type_error(
                            "Class extends value does not have valid prototype property",
                        ))
                    }
                };
                (pp, v.as_object(), true)
            }
        };
        let p = self.alloc_obj(Object::new(proto_parent, ObjKind::Ordinary));
        let name = info.name.clone();
        let length = info.length;
        let ctor = if derived {
            CtorKind::Derived
        } else {
            CtorKind::Base
        };
        let kind = ObjKind::Function(Box::new(Closure::new(
            info,
            env,
            Some(p),
            ctor,
            Value::Undefined,
            Value::Undefined,
            self.cur_realm,
        )));
        let nv = self.str_value(&name);
        let f = self.function_object(kind, ctor_parent, nv, length, false);
        let pk = self.atoms.prototype;
        self.heap.add_prop(f, pk, Value::Object(p), 0);
        let ck = self.atoms.constructor;
        self.heap.add_prop(p, ck, Value::Object(f), HIDDEN);
        Ok((f, p))
    }

    /// Inicializa os campos de classe de `ctor` em `this`.
    pub(crate) fn init_fields(&mut self, ctor: ObjRef, this: Value) -> JsResult<()> {
        let fields = match &self.heap.obj(ctor).kind {
            ObjKind::Function(c) if !c.fields.is_empty() => c.fields.to_vec(),
            _ => return Ok(()),
        };
        let Value::Object(t) = this else {
            return Ok(());
        };
        for (key, init, kind) in fields {
            match kind {
                FIELD_PUBLIC | PRIV_FIELD => {
                    let v = if self.is_callable(init) {
                        self.call_function(init, this, &[])?
                    } else {
                        Value::Undefined
                    };
                    if kind == FIELD_PUBLIC {
                        let k = self.to_property_key(key)?;
                        self.create_data_prop(t, k, v)?;
                    } else {
                        self.define_private(t, key, v, PRIV_FIELD)?;
                    }
                }
                _ => self.define_private(t, key, init, kind)?,
            }
        }
        Ok(())
    }

    /// Define membro privado (`#x`) num objeto.
    pub(crate) fn define_private(
        &mut self,
        o: ObjRef,
        sym: Value,
        v: Value,
        kind: u8,
    ) -> JsResult<()> {
        let Value::Symbol(s) = sym else {
            return Err(self.type_error("Invalid private name"));
        };
        let k = Key::Sym(s);
        let existing = self.heap.find_own(o, k).is_some();
        match kind {
            PRIV_GETTER | PRIV_SETTER => {
                let (g, st) = if kind == PRIV_GETTER {
                    (Some(v), None)
                } else {
                    (None, Some(v))
                };
                self.define_accessor(o, k, g, st, 0);
            }
            _ => {
                if existing {
                    let n = self.key_display(k);
                    return Err(
                        self.type_error(&format!("Cannot initialize {n} twice on the same object"))
                    );
                }
                let attrs = if kind == PRIV_METHOD { 0 } else { WRITABLE };
                self.heap.add_prop(o, k, v, attrs);
            }
        }
        Ok(())
    }

    // ------------------------------------------------------ iteração

    fn array_iter_intact(&mut self, o: ObjRef) -> bool {
        let ik = Key::Sym(self.syms.iterator);
        if self.heap.find_own(o, ik).is_some() {
            return false;
        }
        let (Some(ap), Some(av), Some(aip), Some(an)) = (
            self.realm.array_proto,
            self.realm.array_values,
            self.realm.array_iter_proto,
            self.realm.array_iter_next,
        ) else {
            return false;
        };
        if self.heap.obj(o).proto() != Some(ap) {
            return false;
        }
        let nk = self.atoms.next;
        let a = super::props::get_data_quiet(self, ap, ik);
        let b = super::props::get_data_quiet(self, aip, nk);
        matches!(a, Some(Value::Object(x)) if x == av)
            && matches!(b, Some(Value::Object(x)) if x == an)
    }

    /// Array comum com o iterador padrão (espalhar sem protocolo).
    pub(crate) fn is_plain_array(&mut self, v: Value) -> bool {
        match v {
            Value::Object(o) => self.heap.obj(o).is_array() && self.array_iter_intact(o),
            _ => false,
        }
    }

    /// Coleção do embutidor (`HTMLCollection`, `NodeList`...) percorrida pelo
    /// iterador de `Array` intacto: dá para ler pelos índices, sem criar o
    /// iterador nem passar por `next`.
    fn is_plain_list(&mut self, v: Value) -> JsResult<bool> {
        let Value::Object(o) = v else {
            return Ok(false);
        };
        if !matches!(&self.heap.obj(o).kind, ObjKind::Proxy(p) if p.native.is_some()) {
            return Ok(false);
        }
        let (Some(av), Some(aip), Some(an)) = (
            self.realm.array_values,
            self.realm.array_iter_proto,
            self.realm.array_iter_next,
        ) else {
            return Ok(false);
        };
        let nk = self.atoms.next;
        let next = super::props::get_data_quiet(self, aip, nk);
        if !matches!(next, Some(Value::Object(x)) if x == an) {
            return Ok(false);
        }
        let ik = Key::Sym(self.syms.iterator);
        Ok(matches!(self.get_prop(v, ik)?, Value::Object(x) if x == av))
    }

    pub(crate) fn new_array_iter(&mut self, target: Value, kind: IterKind) -> Value {
        let proto = self.realm.array_iter_proto;
        Value::Object(self.alloc_obj(Object::new(
            proto,
            ObjKind::ArrayIter(Box::new(ArrayIter {
                target,
                index: 0,
                kind,
                done: false,
            })),
        )))
    }

    /// GetIterator: `(iterador, next)`.
    pub(crate) fn get_iterator(&mut self, v: Value) -> JsResult<(Value, Value)> {
        if self.is_plain_array(v) {
            let it = self.new_array_iter(v, IterKind::Values);
            let next = Value::Object(self.realm.array_iter_next.expect("next"));
            return Ok((it, next));
        }
        let ik = Key::Sym(self.syms.iterator);
        let m = self.get_prop(v, ik)?;
        if !self.is_callable(m) {
            let d = crate::builtins::console::inspect(self, v);
            return Err(self.type_error(&format!("{d} is not iterable")));
        }
        let it = self.call_function(m, v, &[])?;
        if !it.is_object() {
            return Err(self.type_error("Result of the Symbol.iterator method is not an object"));
        }
        let mark = self.temp_roots.len();
        self.temp_roots.push(it);
        let nk = self.atoms.next;
        let next = self.get_prop(it, nk);
        self.temp_roots.truncate(mark);
        Ok((it, next?))
    }

    /// Um passo do iterador de array (sem chamar `next` pelo protocolo).
    pub(crate) fn array_iter_step(&mut self, it: ObjRef) -> JsResult<Option<Value>> {
        let (target, index, kind, done) = match &self.heap.obj(it).kind {
            ObjKind::ArrayIter(a) => (a.target, a.index, a.kind, a.done),
            _ => return Ok(None),
        };
        if done {
            return Ok(None);
        }
        let len = match target {
            Value::Object(o) if self.heap.obj(o).is_array() => self.heap.obj(o).elements().len(),
            Value::Object(o) if matches!(self.heap.obj(o).kind, ObjKind::Arguments) => {
                let lk = self.atoms.length;
                let l = self.get_prop(Value::Object(o), lk)?;
                self.to_number(l)? as usize
            }
            _ => {
                let lk = self.atoms.length;
                let l = self.get_prop(target, lk)?;
                let n = self.to_integer(l)?;
                n.max(0.0) as usize
            }
        };
        if index as usize >= len {
            if let ObjKind::ArrayIter(a) = &mut self.heap.obj_mut(it).kind {
                a.done = true;
            }
            return Ok(None);
        }
        if let ObjKind::ArrayIter(a) = &mut self.heap.obj_mut(it).kind {
            a.index += 1;
        }
        Ok(Some(match kind {
            IterKind::Keys => Value::Number(index as f64),
            IterKind::Values => {
                let v = match target {
                    Value::Object(o) => self
                        .heap
                        .obj(o)
                        .elements()
                        .get(index as usize)
                        .filter(|v| !v.is_empty()),
                    _ => None,
                };
                match v {
                    Some(v) => v,
                    None => self.get_prop(target, Key::Index(index))?,
                }
            }
            IterKind::Entries => {
                let v = self.get_prop(target, Key::Index(index))?;
                let pair = self.alloc_array(vec![Value::Number(index as f64), v]);
                Value::Object(pair)
            }
        }))
    }

    /// IteratorStep + IteratorValue: `None` quando acabou.
    pub(crate) fn iter_step(&mut self, it: Value, next: Value) -> JsResult<Option<Value>> {
        if let (Value::Object(io), Value::Object(n)) = (it, next) {
            if Some(n) == self.realm.array_iter_next
                && matches!(self.heap.obj(io).kind, ObjKind::ArrayIter(_))
            {
                return self.array_iter_step(io);
            }
        }
        let r = self.call_function(next, it, &[])?;
        if !r.is_object() {
            return Err(self.type_error("Iterator result is not an object"));
        }
        let mark = self.temp_roots.len();
        self.temp_roots.push(r);
        let dk = self.atoms.done;
        let res = (|| {
            let d = self.get_prop(r, dk)?;
            if self.to_boolean(d) {
                return Ok(None);
            }
            let vk = self.atoms.value;
            Ok(Some(self.get_prop(r, vk)?))
        })();
        self.temp_roots.truncate(mark);
        res
    }

    /// IteratorClose (chama `return`, se houver).
    pub(crate) fn iter_close(&mut self, it: Value) -> JsResult<()> {
        if let Value::Object(o) = it {
            if matches!(self.heap.obj(o).kind, ObjKind::ArrayIter(_)) {
                return Ok(());
            }
        }
        let rk = self.atoms.return_;
        let m = self.get_prop(it, rk)?;
        if m.is_nullish() {
            return Ok(());
        }
        let r = self.call_function(m, it, &[])?;
        if !r.is_object() {
            return Err(self.type_error("Iterator result is not an object"));
        }
        Ok(())
    }

    /// Chama `f` com cada item de um iterável; se ela falhar, o iterador é
    /// fechado (`return`) antes de o erro seguir.
    pub(crate) fn for_each_item(
        &mut self,
        v: Value,
        mut f: impl FnMut(&mut Runtime, Value) -> JsResult<()>,
    ) -> JsResult<()> {
        if self.is_plain_array(v) {
            // Array comum: os índices direto, com o tamanho de cada momento.
            let mut i = 0;
            return self.guarded(&[&v], |rt| {
                let mark = rt.temp_roots.len();
                while i < crate::builtins::length_of(rt, v)? {
                    let x = crate::builtins::get_index(rt, v, i)?;
                    f(rt, x)?;
                    rt.temp_roots.truncate(mark);
                    i += 1;
                }
                Ok(())
            });
        }
        let (it, next) = self.get_iterator(v)?;
        self.guarded(&[&it, &next], |rt| {
            let mark = rt.temp_roots.len();
            while let Some(x) = rt.iter_step(it, next)? {
                rt.temp_roots.push(x);
                if let Err(e) = f(rt, x) {
                    // O erro de `f` vale mais que um do fechamento.
                    rt.temp_roots.push(e);
                    let _ = rt.iter_close(it);
                    return Err(e);
                }
                // O que `f` quis guardar já está num objeto.
                rt.temp_roots.truncate(mark);
            }
            Ok(())
        })
    }

    /// Esgota um iterável num vetor (os valores ficam enraizados em
    /// `temp_roots` até o chamador soltar).
    pub(crate) fn iterate_to_vec(&mut self, v: Value) -> JsResult<Vec<Value>> {
        if self.is_plain_array(v) {
            if let Value::Object(o) = v {
                let els: Vec<Value> = self.heap.obj(o).elements().to_vec_filled();
                return Ok(els);
            }
        }
        if self.is_plain_list(v)? {
            let n = crate::builtins::length_of(self, v)?;
            let mut out = Vec::new();
            for i in 0..n {
                let x = crate::builtins::get_index(self, v, i)?;
                self.temp_roots.push(x);
                out.push(x);
            }
            return Ok(out);
        }
        let (it, next) = self.get_iterator(v)?;
        let mark = self.temp_roots.len();
        self.temp_roots.push(it);
        self.temp_roots.push(next);
        let mut out = Vec::new();
        loop {
            match self.iter_step(it, next) {
                Ok(Some(x)) => {
                    self.temp_roots.push(x);
                    out.push(x);
                    if out.len() == 2_000_000 && std::env::var_os("RUSH_JS_GC_STACK").is_some() {
                        let (a, b) = (self.debug_summary(v), self.debug_summary(it));
                        let c = crate::builtins::console::inspect(self, next);
                        let d = self.debug_summary(x);
                        eprintln!(
                            "[rush-js spread] 2M itens: fonte {a} iter {b} next {c} item {d}"
                        );
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    self.temp_roots.truncate(mark);
                    return Err(e);
                }
            }
        }
        // Mantém os valores enraizados (o chamador decide quando soltar).
        self.temp_roots.drain(mark..mark + 2);
        Ok(out)
    }
}
