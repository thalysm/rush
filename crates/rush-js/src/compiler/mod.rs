//! Compilador AST → bytecode.
//!
//! Um `Compiler` compila **uma** função (ou o topo de um script). Funções
//! internas viram `FuncInfo` com a AST e a descrição estática dos ambientes
//! externos; o corpo delas só é compilado na primeira chamada.
//!
//! Variáveis ficam em registradores do frame, a menos que alguma função
//! interna as capture (ver `scope.rs`): essas vão para ambientes no heap,
//! criados na entrada do escopo (`PushEnv`) e endereçados por (saltos, slot).

pub(crate) mod scope;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::ast::*;
use crate::bytecode::*;
use crate::heap::Heap;
use crate::lexer::{Atom, FastBuild};
use crate::value::{Key, StrRef};
use crate::vm::debug::DebugSite;
use scope::{
    analyze_function, analyze_program, case_stmts, fn_decls, lexical_decls, lexical_decls_refs,
    pattern_names, private_name, scope_key, var_names, Analysis, LexKind, FN_SCOPE, TAG_BLOCK,
    TAG_CATCH, TAG_CLASS, TAG_LOOP,
};

#[derive(Debug, Clone)]
pub(crate) struct CompileError {
    pub(crate) msg: String,
    pub(crate) pos: u32,
}

type CResult<T> = Result<T, CompileError>;

type AtomMap<V> = HashMap<Atom, V, FastBuild>;

/// Tipos de conclusão de `finally`.
const FIN_NORMAL: i32 = 0;
const FIN_THROW: i32 = 1;
const FIN_RETURN: i32 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Script,
    Module,
    Function,
    /// Código de `eval` direto.
    Eval,
}

#[derive(Clone, Copy, Debug)]
enum Loc {
    Reg(u32),
    Env(u32),
}

#[derive(Clone)]
struct CBinding {
    loc: Loc,
    kind: BindKind,
    initialized: bool,
    always_check: bool,
}

struct CScope {
    names: AtomMap<CBinding>,
    env_slots: Vec<(Atom, u32, BindKind)>,
    has_env: bool,
    static_cache: Option<Arc<StaticScope>>,
    reg_mark: u32,
    /// Escopo de `with` (ambiente de 1 slot com o objeto).
    is_with: bool,
}

enum CtlKind {
    /// Laço; `iter_reg` para `for-of` (fechar o iterador ao sair);
    /// `is_async` para `for await` (o fechamento espera o `return`).
    Loop {
        iter_reg: Option<u32>,
        is_async: bool,
    },
    /// Instrução rotulada que não é laço, ou `switch`.
    Breakable,
    /// Escopo com ambiente no heap (sair = `PopEnv`).
    Env,
    /// Região com handler de exceção ativo (sair = `TryEnd`).
    Try,
    Finally {
        kind_reg: u32,
        val_reg: u32,
        entries: Vec<usize>,
        jumps: Vec<(usize, bool)>,
        has_return: bool,
    },
}

struct Ctl {
    kind: CtlKind,
    labels: Vec<Atom>,
    /// `switch` aceita `break` sem rótulo.
    is_switch: bool,
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

enum Resolved {
    Reg(u32, BindKind, bool),
    Env(u16, u16, BindKind, bool),
    /// Ligação importada (módulos): índice em `ModuleInfo.imports`.
    Import(u32),
    Global,
}

/// Referência a um alvo de atribuição já avaliado na pilha.
enum LRef {
    Name(Atom),
    /// `[obj]`
    Prop(u32),
    /// `[obj chave]`
    Elem,
    /// `[obj sym]`
    Private,
    /// `[home this]`
    SuperProp(u32),
    /// `[home this chave]`
    SuperElem,
}

impl LRef {
    fn depth(&self) -> usize {
        match self {
            LRef::Name(_) => 0,
            LRef::Prop(_) => 1,
            LRef::Elem | LRef::Private | LRef::SuperProp(_) => 2,
            LRef::SuperElem => 3,
        }
    }
}

pub(crate) struct Compiler<'h> {
    heap: &'h mut Heap,
    script: Rc<ScriptInfo>,
    ops: Vec<Op>,
    strs: Vec<StrRef>,
    str_idx: HashMap<StrRef, u32, FastBuild>,
    nums: Vec<f64>,
    funcs: Vec<Rc<FuncInfo>>,
    sites: Vec<PropSite>,
    globals: Vec<GlobalDecls>,
    templates: Vec<(Vec<Option<StrRef>>, Vec<StrRef>)>,
    regexps: Vec<RegExpLit>,
    module_info: Option<ModuleInfo>,
    /// Topo de módulo: todas as ligações vão para o ambiente (criado pelo
    /// runtime antes da execução, para os imports de outros módulos).
    force_env: bool,
    positions: Vec<(u32, u32)>,
    call_names: Vec<(u32, u32)>,
    cur_pos: u32,
    /// Último alvo de salto conhecido (limite do olho mágico).
    barrier: usize,
    next_reg: u32,
    max_reg: u32,
    scopes: Vec<CScope>,
    outer: Option<Arc<StaticScope>>,
    analysis: Analysis,
    ctl: Vec<Ctl>,
    chain_exits: Vec<Vec<usize>>,
    strict: bool,
    mode: Mode,
    flags: FnFlags,
    completion: Option<u32>,
    /// Profundidade de blocos no topo do script (0 = topo do programa).
    block_depth: u32,
    /// `with` abertos nesta função; `outer_with`: há `with` na cadeia
    /// estática externa. Sem nenhum dos dois, nomes não precisam de checagem
    /// dinâmica.
    with_count: u32,
    outer_with: bool,
    withs: Vec<WithRef>,
    evals: Vec<EvalSite>,
    debug: Vec<DebugSite>,
    /// `eval` direto não estrito em código global: `var` vai para o global.
    eval_var_global: bool,
}

/// Compila o topo de um script ou módulo.
pub(crate) fn compile_program(
    heap: &mut Heap,
    prog: &Program,
    script: Rc<ScriptInfo>,
) -> CResult<Rc<Code>> {
    let analysis = analyze_program(&prog.body, prog.module, prog.strict);
    let mode = if prog.module {
        Mode::Module
    } else {
        Mode::Script
    };
    let mut c = Compiler::new(heap, script, None, analysis, prog.strict, mode);
    c.program(prog)?;
    Ok(c.finish(Atom::from(""), 0, None, None))
}

/// Compila o código de um `eval` direto. `outer` é a cadeia estática do
/// ponto da chamada (os ambientes do chamador, em tempo de execução).
pub(crate) fn compile_eval(
    heap: &mut Heap,
    prog: &Program,
    script: Rc<ScriptInfo>,
    outer: Option<Arc<StaticScope>>,
    var_global: bool,
    derived_this: bool,
) -> CResult<Rc<Code>> {
    // Todos os nomes declarados no topo entram na análise (como num módulo),
    // para que closures internas capturem as ligações locais do `eval`.
    let analysis = analyze_program(&prog.body, true, prog.strict);
    let mut c = Compiler::new(heap, script, outer, analysis, prog.strict, Mode::Eval);
    c.eval_var_global = var_global && !prog.strict;
    c.flags.derived_this = derived_this;
    c.eval_program(prog)?;
    Ok(c.finish(Atom::from(""), 0, None, None))
}

/// Compila o corpo de uma função (na primeira chamada).
pub(crate) fn compile_function(heap: &mut Heap, info: &FuncInfo) -> CResult<Rc<Code>> {
    if let Some(r) = &info.ready {
        let code = crate::code_cache::decode_at(r, heap, info.script.clone());
        return Ok(code.expect("bytecode pronto inválido"));
    }
    let f = info
        .ast
        .borrow()
        .as_ref()
        .expect("AST já liberada sem bytecode")
        .clone();
    let analysis = analyze_function(&f);
    let mut c = Compiler::new(
        heap,
        info.script.clone(),
        info.scope.clone(),
        analysis,
        f.flags.strict,
        Mode::Function,
    );
    c.flags = f.flags;
    let (rest, args) = c.function(&f)?;
    let n_params = f.params.len() as u32;
    Ok(c.finish(info.name.clone(), n_params, rest, args))
}

/// Cria a `FuncInfo` de uma função.
pub(crate) fn make_func_info(
    f: Arc<Function>,
    script: Rc<ScriptInfo>,
    scope: Option<Arc<StaticScope>>,
    name: Atom,
    src_range: (u32, u32),
) -> Rc<FuncInfo> {
    let flags = f.flags;
    let length = f
        .params
        .iter()
        .take_while(|p| !matches!(p, Pattern::Default(..)))
        .count() as u32;
    Rc::new(FuncInfo {
        ast: RefCell::new(Some(f)),
        flags,
        script,
        scope,
        name,
        name_str: std::cell::Cell::new(None),
        code: RefCell::new(None),
        ready: None,
        length,
        src_range,
    })
}

fn err<T>(pos: u32, msg: impl Into<String>) -> CResult<T> {
    Err(CompileError {
        msg: msg.into(),
        pos,
    })
}

fn lex_bind_kind(k: LexKind) -> BindKind {
    match k {
        LexKind::Let | LexKind::Class => BindKind::Let,
        LexKind::Const => BindKind::Const,
        LexKind::Func => BindKind::Var,
    }
}

fn is_anon_fn(e: &Expr) -> bool {
    match &e.unparen().kind {
        ExprKind::Function(f) => f.name.is_none(),
        ExprKind::Arrow(_) => true,
        ExprKind::Class(c) => c.name.is_none(),
        _ => false,
    }
}

/// Nome de exibição de uma expressão simples (`a.b.c`), para mensagens.
fn expr_name(e: &Expr) -> Option<String> {
    match &e.unparen().kind {
        ExprKind::Ident(n) => Some(n.to_string()),
        ExprKind::This => Some("this".into()),
        ExprKind::Super => Some("super".into()),
        ExprKind::Member {
            obj,
            prop: MemberProp::Name(n),
            ..
        } => Some(format!("{}.{n}", expr_name(obj)?)),
        ExprKind::Member {
            obj,
            prop: MemberProp::Private(n),
            ..
        } => Some(format!("{}.#{n}", expr_name(obj)?)),
        ExprKind::Member {
            obj,
            prop: MemberProp::Computed(_),
            ..
        } => Some(format!("{}[...]", expr_name(obj)?)),
        ExprKind::OptionalChain(x) => expr_name(x),
        _ => None,
    }
}

fn prop_key_static(k: &PropKey) -> Option<String> {
    match k {
        PropKey::Name(n) => Some(n.to_string()),
        PropKey::Str(s) => Some(String::from_utf16_lossy(s)),
        PropKey::Num(n) => Some(crate::numconv::number_to_string(*n)),
        _ => None,
    }
}

fn is_loop(s: &Stmt) -> bool {
    matches!(
        s.kind,
        StmtKind::For { .. }
            | StmtKind::ForIn { .. }
            | StmtKind::ForOf { .. }
            | StmtKind::While(..)
            | StmtKind::DoWhile(..)
    )
}

impl<'h> Compiler<'h> {
    fn new(
        heap: &'h mut Heap,
        script: Rc<ScriptInfo>,
        outer: Option<Arc<StaticScope>>,
        analysis: Analysis,
        strict: bool,
        mode: Mode,
    ) -> Self {
        let mut outer_with = false;
        let mut cur = outer.as_ref();
        while let Some(s) = cur {
            outer_with |= s.is_with;
            cur = s.parent.as_ref();
        }
        let mut analysis = analysis;
        analysis.all |= script.debug.get();
        Compiler {
            heap,
            script,
            ops: Vec::new(),
            strs: Vec::new(),
            str_idx: HashMap::default(),
            nums: Vec::new(),
            funcs: Vec::new(),
            sites: Vec::new(),
            globals: Vec::new(),
            templates: Vec::new(),
            regexps: Vec::new(),
            module_info: None,
            force_env: false,
            positions: Vec::new(),
            call_names: Vec::new(),
            cur_pos: 0,
            barrier: 0,
            next_reg: 0,
            max_reg: 0,
            scopes: Vec::new(),
            outer,
            analysis,
            ctl: Vec::new(),
            chain_exits: Vec::new(),
            strict,
            mode,
            flags: FnFlags::default(),
            completion: None,
            block_depth: 0,
            with_count: 0,
            outer_with,
            withs: Vec::new(),
            evals: Vec::new(),
            debug: Vec::new(),
            eval_var_global: false,
        }
    }

    fn finish(
        self,
        name: Atom,
        n_params: u32,
        rest_reg: Option<u32>,
        args_reg: Option<u32>,
    ) -> Rc<Code> {
        let mut ops = self.ops;
        ops.shrink_to_fit();
        Rc::new(Code {
            ops,
            strs: self.strs,
            nums: self.nums,
            funcs: self.funcs,
            sites: self.sites,
            globals: self.globals,
            templates: self.templates,
            regexps: self.regexps,
            n_regs: self.max_reg,
            n_params,
            rest_reg,
            args_reg,
            strict: self.strict,
            positions: crate::bytecode::encode_positions(&self.positions),
            call_names: self.call_names,
            name,
            script: self.script,
            module: self.module_info.map(Rc::new),
            withs: self.withs,
            evals: self.evals,
            debug: self.debug,
        })
    }

    // ------------------------------------------------------------ emissão

    fn emit(&mut self, op: Op) -> usize {
        let pc = self.ops.len();
        // Olho mágico: `Dup; Set*; Pop` (atribuição cujo valor é
        // descartado) vira só `Set*`, se nenhum salto cai no meio.
        if op == Op::Pop && pc >= 2 && self.barrier + 2 <= pc && self.ops[pc - 2] == Op::Dup {
            if let Op::SetReg(_) | Op::SetEnv(..) | Op::SetGlobal(_) = self.ops[pc - 1] {
                let set = self.ops[pc - 1];
                self.ops.truncate(pc - 2);
                self.ops.push(set);
                while self
                    .positions
                    .last()
                    .is_some_and(|p| p.0 as usize >= pc - 1)
                {
                    self.positions.pop();
                }
                // `GetReg r; Inc; SetReg r` (incremento descartado) → `IncReg r`.
                let n = self.ops.len();
                if n >= 3 && self.barrier + 3 <= n {
                    if let (Op::GetReg(a), step, Op::SetReg(b)) =
                        (self.ops[n - 3], self.ops[n - 2], self.ops[n - 1])
                    {
                        if a == b && (step == Op::Inc || step == Op::Dec) {
                            self.ops.truncate(n - 3);
                            self.ops.push(if step == Op::Inc {
                                Op::IncReg(a)
                            } else {
                                Op::DecReg(a)
                            });
                            while self.positions.last().is_some_and(|p| p.0 as usize >= n - 2) {
                                self.positions.pop();
                            }
                            return n - 3;
                        }
                    }
                }
                return pc - 2;
            }
        }
        // `Lt; JumpIfFalse t` → `JumpIfNot(CMP_LT, t)`; `Lt; JumpIfTrue t`
        // → `JumpIfCmp(CMP_LT, t)`.
        if let Op::JumpIfFalse(t) | Op::JumpIfTrue(t) = op {
            if pc >= 1 && self.barrier < pc {
                if let Some(c) = crate::bytecode::cmp_code(self.ops[pc - 1]) {
                    self.ops[pc - 1] = if matches!(op, Op::JumpIfTrue(_)) {
                        Op::JumpIfCmp(c, t)
                    } else {
                        Op::JumpIfNot(c, t)
                    };
                    return pc - 1;
                }
            }
        }
        if self.positions.last().map(|p| p.1) != Some(self.cur_pos) {
            self.positions.push((pc as u32, self.cur_pos));
        }
        self.ops.push(op);
        pc
    }

    fn at(&mut self, pos: u32) {
        self.cur_pos = pos;
    }

    /// Posição atual (alvo de salto): impede o olho mágico de juntar
    /// instruções através dela.
    fn here(&mut self) -> usize {
        self.barrier = self.ops.len();
        self.ops.len()
    }

    fn patch(&mut self, at: usize, to: usize) {
        let t = to as u32;
        self.ops[at] = match self.ops[at] {
            Op::Jump(_) => Op::Jump(t),
            Op::JumpIfTrue(_) => Op::JumpIfTrue(t),
            Op::JumpIfFalse(_) => Op::JumpIfFalse(t),
            Op::JumpIfTrueKeep(_) => Op::JumpIfTrueKeep(t),
            Op::JumpIfFalseKeep(_) => Op::JumpIfFalseKeep(t),
            Op::JumpIfNotNullish(_) => Op::JumpIfNotNullish(t),
            Op::JumpIfNotNullishKeep(_) => Op::JumpIfNotNullishKeep(t),
            Op::JumpIfNotUndefined(_) => Op::JumpIfNotUndefined(t),
            Op::JumpIfNot(c, _) => Op::JumpIfNot(c, t),
            Op::JumpIfCmp(c, _) => Op::JumpIfCmp(c, t),
            Op::TryStart(_) => Op::TryStart(t),
            other => other,
        };
    }

    fn patch_here(&mut self, at: usize) {
        let h = self.here();
        self.patch(at, h);
    }

    fn str_idx(&mut self, s: StrRef) -> u32 {
        if let Some(&i) = self.str_idx.get(&s) {
            return i;
        }
        let i = self.strs.len() as u32;
        self.strs.push(s);
        self.str_idx.insert(s, i);
        i
    }

    fn str_const(&mut self, s: &str) -> u32 {
        let r = self.heap.intern_pinned(s);
        self.str_idx(r)
    }

    fn units_const(&mut self, u: &[u16]) -> u32 {
        let r = self.heap.intern_units_pinned(u);
        self.str_idx(r)
    }

    fn num_const(&mut self, n: f64) -> u32 {
        if let Some(i) = self.nums.iter().position(|x| x.to_bits() == n.to_bits()) {
            return i as u32;
        }
        self.nums.push(n);
        (self.nums.len() - 1) as u32
    }

    fn key_of(&mut self, s: &str) -> Key {
        if let Some(i) = crate::value::canonical_index(s.encode_utf16(), s.encode_utf16().count()) {
            return Key::Index(i);
        }
        Key::Str(self.heap.intern_pinned(s))
    }

    fn site(&mut self, name: &str) -> u32 {
        let key = self.key_of(name);
        self.sites.push(PropSite {
            key,
            ic: Cell::new(Ic::default()),
        });
        (self.sites.len() - 1) as u32
    }

    fn alloc_reg(&mut self) -> u32 {
        let r = self.next_reg;
        self.next_reg += 1;
        self.max_reg = self.max_reg.max(self.next_reg);
        r
    }

    fn push_num(&mut self, n: f64) {
        if n.fract() == 0.0 && n.abs() < 2147483647.0 && !(n == 0.0 && n.is_sign_negative()) {
            self.emit(Op::Int(n as i32));
        } else {
            let i = self.num_const(n);
            self.emit(Op::Num(i));
        }
    }

    fn push_str(&mut self, s: &str) {
        let i = self.str_const(s);
        self.emit(Op::Str(i));
    }

    // ------------------------------------------------------------ escopos

    /// Entra num escopo e declara os nomes. Ligações capturadas vão para um
    /// ambiente no heap; as outras recebem registradores. `fixed` permite
    /// fixar o registrador de uma ligação (parâmetros).
    fn enter_scope(
        &mut self,
        key: usize,
        decls: &[(Atom, BindKind)],
        fixed: &AtomMap<u32>,
        always_check: bool,
    ) {
        let reg_mark = self.next_reg;
        let force = self.force_env && self.scopes.is_empty();
        let mut names: AtomMap<CBinding> = AtomMap::default();
        let mut env_slots = Vec::new();
        for (n, k) in decls {
            if let Some(b) = names.get_mut(n) {
                // Redeclaração (`var` repetido, parâmetro e `var`): mantém a
                // primeira, mas uma função vence um `var`.
                if *k != BindKind::Var {
                    b.kind = *k;
                }
                continue;
            }
            let loc = if force || self.analysis.is_captured(key, n) {
                let slot = env_slots.len() as u32;
                env_slots.push((n.clone(), slot, *k));
                Loc::Env(slot)
            } else if let Some(&r) = fixed.get(n) {
                Loc::Reg(r)
            } else {
                Loc::Reg(self.alloc_reg())
            };
            names.insert(
                n.clone(),
                CBinding {
                    loc,
                    kind: *k,
                    initialized: *k == BindKind::Var || *k == BindKind::FuncName,
                    always_check,
                },
            );
        }
        // O tipo final de cada slot (depois de redeclarações).
        for s in env_slots.iter_mut() {
            if let Some(b) = names.get(&s.0) {
                s.2 = b.kind;
            }
        }
        let has_env = !env_slots.is_empty() || force;
        if has_env && !force {
            self.emit(Op::PushEnv(env_slots.len() as u32));
            self.ctl.push(Ctl {
                kind: CtlKind::Env,
                labels: Vec::new(),
                is_switch: false,
                breaks: Vec::new(),
                continues: Vec::new(),
            });
        }
        self.scopes.push(CScope {
            names,
            env_slots,
            has_env,
            static_cache: None,
            reg_mark,
            is_with: false,
        });
        // TDZ: ligações léxicas começam vazias.
        let lex: Vec<(Atom, Loc)> = self
            .scopes
            .last()
            .map(|s| {
                s.names
                    .iter()
                    .filter(|(_, b)| matches!(b.kind, BindKind::Let | BindKind::Const))
                    .map(|(n, b)| (n.clone(), b.loc))
                    .collect()
            })
            .unwrap_or_default();
        for (_, loc) in lex {
            self.emit(Op::Empty);
            match loc {
                Loc::Reg(r) => self.emit(Op::SetReg(r)),
                Loc::Env(s) => self.emit(Op::SetEnv(0, s as u16)),
            };
        }
    }

    fn exit_scope(&mut self) {
        let Some(s) = self.scopes.pop() else { return };
        if s.has_env && !(self.force_env && self.scopes.is_empty()) {
            self.emit(Op::PopEnv);
            self.ctl.pop();
        }
        self.next_reg = s.reg_mark;
    }

    /// Cadeia estática de ambientes no ponto atual (para funções internas).
    fn static_chain(&mut self) -> Option<Arc<StaticScope>> {
        let mut parent = self.outer.clone();
        for s in self.scopes.iter_mut() {
            if !s.has_env {
                continue;
            }
            if let Some(c) = &s.static_cache {
                parent = Some(c.clone());
                continue;
            }
            let st = Arc::new(StaticScope {
                names: s
                    .env_slots
                    .iter()
                    .map(|(n, slot, k)| StaticBinding {
                        name: n.clone(),
                        slot: *slot,
                        kind: *k,
                    })
                    .collect(),
                parent: parent.clone(),
                is_with: s.is_with,
                index: Default::default(),
            });
            s.static_cache = Some(st.clone());
            parent = Some(st);
        }
        parent
    }

    fn resolve(&self, name: &Atom) -> Resolved {
        let mut hops: u32 = 0;
        for s in self.scopes.iter().rev() {
            if let Some(b) = s.names.get(name) {
                let check = matches!(b.kind, BindKind::Let | BindKind::Const)
                    && (!b.initialized || b.always_check);
                return match b.loc {
                    Loc::Reg(r) => Resolved::Reg(r, b.kind, check),
                    Loc::Env(slot) => Resolved::Env(hops as u16, slot as u16, b.kind, check),
                };
            }
            if s.has_env {
                hops += 1;
            }
        }
        let mut cur = self.outer.as_ref();
        while let Some(s) = cur {
            if let Some(b) = s.find(name) {
                let check = matches!(b.kind, BindKind::Let | BindKind::Const);
                return Resolved::Env(hops as u16, b.slot as u16, b.kind, check);
            }
            hops += 1;
            cur = s.parent.as_ref();
        }
        if let Some(k) = self.script.imports.borrow().iter().position(|n| n == name) {
            return Resolved::Import(k as u32);
        }
        Resolved::Global
    }

    /// Ambiente (saltos, slot) de uma ligação interna do construtor derivado
    /// que envolve este código, se ela foi capturada.
    fn captured_this(&self, name: &str) -> Option<(u16, u16)> {
        if !(self.flags.is_derived_constructor || self.flags.derived_this) {
            return None;
        }
        match self.resolve(&Atom::from(name)) {
            Resolved::Env(h, s, ..) => Some((h, s)),
            _ => None,
        }
    }

    /// Traz para o frame o `this` que `super()` ligou em outra função.
    fn sync_this(&mut self) {
        if let Some((h, s)) = self.captured_this(scope::THIS_BINDING) {
            self.emit(Op::SyncThis(h, s));
        }
    }

    /// Antes de um construtor derivado retornar (o retorno lê o `this` do
    /// frame, e uma arrow pode ter chamado `super()`).
    fn sync_ctor_this(&mut self) {
        if self.flags.is_derived_constructor {
            self.sync_this();
        }
    }

    fn emit_this(&mut self) {
        self.sync_this();
        self.emit(Op::This);
    }

    /// Empilha a função do construtor ativo (para `super()`).
    fn emit_ctor(&mut self) {
        match self.captured_this(scope::CTOR_BINDING) {
            Some((h, s)) => self.emit(Op::GetEnv(h, s)),
            None => self.emit(Op::Callee),
        };
    }

    fn mark_initialized(&mut self, name: &Atom) {
        for s in self.scopes.iter_mut().rev() {
            if let Some(b) = s.names.get_mut(name) {
                b.initialized = true;
                return;
            }
        }
    }

    /// Saltos até os ambientes de `with` atravessados antes de achar a
    /// ligação de `name` (do mais interno para fora). Vazio fora de `with`.
    fn with_hops(&self, name: &Atom) -> Vec<u16> {
        let mut out = Vec::new();
        if self.with_count == 0 && !self.outer_with {
            return out;
        }
        let mut hops: u32 = 0;
        for s in self.scopes.iter().rev() {
            if s.names.contains_key(name) {
                return out;
            }
            if s.is_with {
                out.push(hops as u16);
            }
            if s.has_env {
                hops += 1;
            }
        }
        let mut cur = self.outer.as_ref();
        while let Some(s) = cur {
            if s.find(name).is_some() {
                return out;
            }
            if s.is_with {
                out.push(hops as u16);
            }
            hops += 1;
            cur = s.parent.as_ref();
        }
        out
    }

    /// Começa uma referência a `name` que pode cair num objeto de `with`:
    /// emite as consultas (`WithHas`) e devolve os índices a ligar ao caminho
    /// do objeto. `None` = resolução só estática.
    fn with_begin(&mut self, name: &Atom) -> Option<(Vec<usize>, u32)> {
        let hops = self.with_hops(name);
        if hops.is_empty() {
            return None;
        }
        let site = self.site(name);
        let mut refs = Vec::with_capacity(hops.len());
        for h in hops {
            refs.push(self.withs.len());
            self.withs.push(WithRef {
                hops: h,
                site,
                target: 0,
            });
            self.emit(Op::WithHas((self.withs.len() - 1) as u32));
        }
        Some((refs, site))
    }

    /// Fim do caminho estático: salta o caminho do objeto, que começa aqui
    /// (com o objeto do `with` no topo). Devolve o salto a remendar no fim.
    fn with_object_path(&mut self, refs: Vec<usize>) -> usize {
        let j = self.emit(Op::Jump(0));
        let t = self.here() as u32;
        for i in refs {
            self.withs[i].target = t;
        }
        j
    }

    fn load_name(&mut self, name: &Atom) {
        let Some((refs, site)) = self.with_begin(name) else {
            return self.load_name_static(name);
        };
        self.load_name_static(name);
        let j = self.with_object_path(refs);
        self.emit(Op::GetProp(site));
        self.patch_here(j);
    }

    /// Guarda o topo da pilha (consumindo-o) na variável. `init` é a
    /// inicialização da declaração (sem checagem de `const`/TDZ).
    fn store_name(&mut self, name: &Atom, init: bool) {
        let Some((refs, site)) = self.with_begin(name) else {
            return self.store_name_static(name, init);
        };
        self.store_name_static(name, init);
        let j = self.with_object_path(refs);
        // `[valor obj]` → `[obj valor]` → `SetProp` → descarta.
        self.emit(Op::Swap);
        self.emit(Op::SetProp(site));
        self.emit(Op::Pop);
        self.patch_here(j);
    }

    fn load_name_static(&mut self, name: &Atom) {
        match self.resolve(name) {
            Resolved::Reg(r, _, check) => {
                self.emit(Op::GetReg(r));
                if check {
                    let n = self.str_const(name);
                    self.emit(Op::CheckTdz(n));
                }
            }
            Resolved::Env(h, s, _, check) => {
                self.emit(Op::GetEnv(h, s));
                if check {
                    let n = self.str_const(name);
                    self.emit(Op::CheckTdz(n));
                }
            }
            Resolved::Import(k) => {
                self.emit(Op::GetImport(k));
            }
            Resolved::Global => {
                if &**name == "undefined" {
                    self.emit(Op::Undef);
                } else {
                    let s = self.site(name);
                    self.emit(Op::GetGlobal(s));
                }
            }
        }
    }

    /// Guarda o topo da pilha (consumindo-o) na variável. `init` é a
    /// inicialização da declaração (sem checagem de `const`/TDZ).
    fn store_name_static(&mut self, name: &Atom, init: bool) {
        let r = self.resolve(name);
        if !init {
            let (kind, check) = match &r {
                Resolved::Reg(_, k, c) | Resolved::Env(_, _, k, c) => (*k, *c),
                Resolved::Import(_) => (BindKind::Const, true),
                Resolved::Global => (BindKind::Var, false),
            };
            if check {
                self.load_name_static(name);
                self.emit(Op::Pop);
            }
            match kind {
                BindKind::Const => {
                    let n = self.str_const(name);
                    self.emit(Op::ThrowConst(n));
                    return;
                }
                BindKind::FuncName => {
                    if self.strict {
                        let n = self.str_const(name);
                        self.emit(Op::ThrowConst(n));
                    } else {
                        self.emit(Op::Pop);
                    }
                    return;
                }
                _ => {}
            }
        }
        match r {
            Resolved::Reg(reg, _, _) => {
                self.emit(Op::SetReg(reg));
            }
            Resolved::Env(h, s, _, _) => {
                self.emit(Op::SetEnv(h, s));
            }
            Resolved::Import(_) => {
                // Inicialização não acontece: imports são ligados pelo runtime.
                self.emit(Op::Pop);
            }
            Resolved::Global => {
                let s = self.site(name);
                if init && self.mode == Mode::Script && self.is_global_lexical(name) {
                    self.emit(Op::InitGlobalLex(s));
                } else {
                    self.emit(Op::SetGlobal(s));
                }
            }
        }
        if init {
            self.mark_initialized(name);
        }
    }

    fn is_global_lexical(&self, name: &Atom) -> bool {
        self.globals.first().is_some_and(|g| {
            g.lexicals.iter().any(|(k, _)| match k {
                Key::Str(s) => self.heap.str(*s).eq_str(name),
                _ => false,
            })
        })
    }

    // ----------------------------------------------------------- funções

    fn add_func(&mut self, f: &Arc<Function>, name: Option<&Atom>) -> u32 {
        let scope = self.static_chain();
        let name = f
            .name
            .clone()
            .or_else(|| name.cloned())
            .unwrap_or_else(|| Atom::from(""));
        let info = make_func_info(
            f.clone(),
            self.script.clone(),
            scope,
            name,
            (f.start, f.end),
        );
        self.funcs.push(info);
        (self.funcs.len() - 1) as u32
    }

    fn closure(&mut self, f: &Arc<Function>, name: Option<&Atom>) {
        let i = self.add_func(f, name);
        self.emit(Op::Closure(i));
    }

    /// Cria as funções declaradas numa lista e guarda nas ligações.
    fn hoist_functions(&mut self, stmts: &[Stmt], in_block: bool) -> CResult<()> {
        for f in fn_decls(stmts) {
            let Some(name) = f.name.clone() else { continue };
            self.at(f.start);
            self.closure(f, None);
            if self.global_vars() && self.scopes.len() <= 1 && !in_block {
                let s = self.site(&name);
                self.emit(Op::SetGlobal(s));
                continue;
            }
            if in_block && !self.strict {
                // Anexo B: também atribui ao `var` da função.
                self.emit(Op::Dup);
                self.store_name(&name, true);
                self.store_to_fn_scope(&name);
            } else {
                self.store_name(&name, true);
            }
        }
        Ok(())
    }

    /// Guarda no `var` de mesmo nome do escopo de função (Anexo B).
    fn store_to_fn_scope(&mut self, name: &Atom) {
        if self.global_vars() {
            let s = self.site(name);
            self.emit(Op::SetGlobal(s));
            return;
        }
        let mut hops = 0u16;
        for s in self.scopes.iter().skip(1).rev() {
            if s.has_env {
                hops += 1;
            }
        }
        match self.scopes.first().and_then(|s| s.names.get(name)) {
            Some(b) if b.kind == BindKind::Var => match b.loc {
                Loc::Reg(r) => {
                    self.emit(Op::SetReg(r));
                }
                Loc::Env(slot) => {
                    self.emit(Op::SetEnv(hops, slot as u16));
                }
            },
            _ => {
                self.emit(Op::Pop);
            }
        }
    }

    /// Prólogo e corpo de uma função. Devolve os registradores de rest e
    /// `arguments`.
    fn function(&mut self, f: &Function) -> CResult<(Option<u32>, Option<u32>)> {
        self.at(f.start);
        let n_params = f.params.len() as u32;
        self.next_reg = n_params;
        self.max_reg = n_params;
        let rest_reg = f.rest.as_ref().map(|_| self.alloc_reg());
        let args_reg = if self.analysis.uses_arguments && !f.flags.is_arrow {
            Some(self.alloc_reg())
        } else {
            None
        };
        let mut decls: Vec<(Atom, BindKind)> = Vec::new();
        let mut fixed: AtomMap<u32> = AtomMap::default();
        for (i, p) in f.params.iter().enumerate() {
            let mut names = Vec::new();
            pattern_names(p, &mut names);
            if let Pattern::Ident(n, _) = p {
                fixed.insert(n.clone(), i as u32);
            }
            decls.extend(names.into_iter().map(|n| (n, BindKind::Var)));
        }
        if let Some(r) = &f.rest {
            let mut names = Vec::new();
            pattern_names(r, &mut names);
            if let (Pattern::Ident(n, _), Some(rr)) = (r, rest_reg) {
                fixed.insert(n.clone(), rr);
            }
            decls.extend(names.into_iter().map(|n| (n, BindKind::Var)));
        }
        let mut has_args_binding = false;
        if let Some(ar) = args_reg {
            let arguments = Atom::from("arguments");
            if !decls.iter().any(|(n, _)| *n == arguments) {
                fixed.insert(arguments.clone(), ar);
                decls.push((arguments, BindKind::Var));
                has_args_binding = true;
            }
        }
        let body: &[Stmt] = match &f.body {
            FnBody::Block(b) => b,
            FnBody::Expr(_) => &[],
        };
        let mut vars = Vec::new();
        var_names(body, self.strict, &mut vars);
        decls.extend(vars.into_iter().map(|n| (n, BindKind::Var)));
        for fd in fn_decls(body) {
            if let Some(n) = &fd.name {
                decls.push((n.clone(), BindKind::Var));
            }
        }
        let mut lx = Vec::new();
        lexical_decls(body, true, &mut lx);
        decls.extend(lx.into_iter().map(|(n, k)| (n, lex_bind_kind(k))));
        let mut fname = None;
        if f.flags.named_expr {
            if let Some(n) = &f.name {
                if !decls.iter().any(|(d, _)| d == n) {
                    decls.push((n.clone(), BindKind::FuncName));
                    fname = Some(n.clone());
                }
            }
        }
        // `this` capturado por arrows de um construtor derivado: começa vazio
        // (como numa TDZ) e é ligado por `super()`.
        let this_name = Atom::from(scope::THIS_BINDING);
        let captured_this =
            f.flags.is_derived_constructor && self.analysis.is_captured(FN_SCOPE, &this_name);
        if captured_this {
            decls.push((this_name, BindKind::Let));
            decls.push((Atom::from(scope::CTOR_BINDING), BindKind::Var));
        }
        self.enter_scope(FN_SCOPE, &decls, &fixed, false);
        if captured_this {
            self.emit(Op::Callee);
            self.store_name_static(&Atom::from(scope::CTOR_BINDING), true);
        }
        // Parâmetros simples capturados: copia do registrador para o ambiente.
        let copies: Vec<(u32, Atom)> = f
            .params
            .iter()
            .enumerate()
            .filter_map(|(i, p)| match p {
                Pattern::Ident(n, _) => Some((i as u32, n.clone())),
                _ => None,
            })
            .chain(match (&f.rest, rest_reg) {
                (Some(Pattern::Ident(n, _)), Some(r)) => Some((r, n.clone())),
                _ => None,
            })
            .chain(if has_args_binding {
                args_reg.map(|r| (r, Atom::from("arguments")))
            } else {
                None
            })
            .collect();
        for (reg, n) in copies {
            if let Some(Loc::Env(slot)) = self.scopes[0].names.get(&n).map(|b| b.loc) {
                self.emit(Op::GetReg(reg));
                self.emit(Op::SetEnv(0, slot as u16));
            }
        }
        if let Some(n) = fname {
            self.emit(Op::Callee);
            self.store_name(&n, true);
        }
        if f.flags.is_constructor && !f.flags.is_derived_constructor {
            self.emit(Op::InitFields);
        }
        // Parâmetros com padrão ou desestruturação.
        for (i, p) in f.params.iter().enumerate() {
            if matches!(p, Pattern::Ident(..)) {
                continue;
            }
            self.emit(Op::GetReg(i as u32));
            self.bind_pattern(p, true)?;
        }
        if let (Some(r), Some(rr)) = (&f.rest, rest_reg) {
            if !matches!(r, Pattern::Ident(..)) {
                self.emit(Op::GetReg(rr));
                self.bind_pattern(r, true)?;
            }
        }
        self.hoist_functions(body, false)?;
        if f.flags.is_generator {
            // O objeto gerador nasce depois do prólogo (parâmetros já ligados).
            self.emit(Op::InitialYield(f.flags.is_async as u8));
        }
        match &f.body {
            FnBody::Block(b) => {
                self.stmts(b)?;
                self.sync_ctor_this();
                self.emit(Op::Undef);
                self.emit(Op::Return);
            }
            FnBody::Expr(e) => {
                self.stop_here(e.pos, false);
                self.expr(e)?;
                self.emit(Op::Return);
            }
        }
        Ok((rest_reg, args_reg))
    }

    fn program(&mut self, prog: &Program) -> CResult<()> {
        let body = &prog.body;
        if self.mode == Mode::Module {
            return self.module_program(body);
        }
        // Script: declarações do topo são globais.
        let mut g = GlobalDecls::default();
        let mut vars = Vec::new();
        var_names(body, self.strict, &mut vars);
        for v in scope::dedup(vars) {
            let k = self.key_of(&v);
            g.vars.push(k);
        }
        for fd in fn_decls(body) {
            if let Some(n) = &fd.name {
                let k = self.key_of(n);
                g.funcs.push(k);
            }
        }
        let mut lx = Vec::new();
        lexical_decls(body, true, &mut lx);
        for (n, k) in lx {
            let key = self.key_of(&n);
            g.lexicals.push((key, k == LexKind::Const));
        }
        self.globals.push(g);
        self.emit(Op::DeclareGlobals(0));
        // Escopo vazio do topo (só para registradores e temporários).
        self.enter_scope(FN_SCOPE, &[], &AtomMap::default(), false);
        let c = self.alloc_reg();
        self.completion = Some(c);
        self.hoist_functions(body, false)?;
        self.stmts(body)?;
        self.emit(Op::GetReg(c));
        self.emit(Op::Return);
        Ok(())
    }

    /// `var` e funções do topo vão para o objeto global.
    fn global_vars(&self) -> bool {
        self.mode == Mode::Script || (self.mode == Mode::Eval && self.eval_var_global)
    }

    /// Topo do código de um `eval` direto. Declarações léxicas ficam num
    /// escopo próprio; `var`/funções vão para o global (código global não
    /// estrito) ou também ficam locais. Limitação conhecida: um `eval` não
    /// estrito dentro de função não cria `var` visível no resto da função.
    fn eval_program(&mut self, prog: &Program) -> CResult<()> {
        let body = &prog.body;
        let mut decls: Vec<(Atom, BindKind)> = Vec::new();
        if self.eval_var_global {
            let mut g = GlobalDecls {
                from_eval: true,
                ..GlobalDecls::default()
            };
            let mut vars = Vec::new();
            var_names(body, self.strict, &mut vars);
            for v in scope::dedup(vars) {
                let k = self.key_of(&v);
                g.vars.push(k);
            }
            for fd in fn_decls(body) {
                if let Some(n) = &fd.name {
                    let k = self.key_of(n);
                    g.funcs.push(k);
                }
            }
            self.globals.push(g);
            self.emit(Op::DeclareGlobals(0));
        } else {
            let mut vars = Vec::new();
            var_names(body, self.strict, &mut vars);
            decls.extend(vars.into_iter().map(|n| (n, BindKind::Var)));
            for fd in fn_decls(body) {
                if let Some(n) = &fd.name {
                    decls.push((n.clone(), BindKind::Var));
                }
            }
        }
        let mut lx = Vec::new();
        lexical_decls(body, true, &mut lx);
        decls.extend(lx.into_iter().map(|(n, k)| (n, lex_bind_kind(k))));
        self.enter_scope(FN_SCOPE, &decls, &AtomMap::default(), false);
        let c = self.alloc_reg();
        self.completion = Some(c);
        self.hoist_functions(body, false)?;
        self.stmts(body)?;
        self.emit(Op::GetReg(c));
        self.emit(Op::Return);
        Ok(())
    }

    /// Topo de um módulo: o ambiente (todas as ligações) é criado pelo
    /// runtime; o prólogo (funções içadas, TDZ) roda na instanciação e para
    /// no `InitialYield(2)`; o corpo roda como uma função async (TLA).
    fn module_program(&mut self, body: &[Stmt]) -> CResult<()> {
        let mut mi = ModuleInfo::default();
        let req = |mi: &mut ModuleInfo, src: &[u16]| -> u32 {
            let s: Arc<str> = Arc::from(String::from_utf16_lossy(src));
            match mi.requests.iter().position(|r| *r == s) {
                Some(i) => i as u32,
                None => {
                    mi.requests.push(s);
                    (mi.requests.len() - 1) as u32
                }
            }
        };
        // Imports e pedidos, na ordem do fonte.
        let mut import_locals: Vec<Atom> = Vec::new();
        for s in body {
            match &s.kind {
                StmtKind::Import(d) => {
                    let r = req(&mut mi, &d.source);
                    if let Some(n) = &d.default {
                        import_locals.push(n.clone());
                        mi.imports
                            .push((r, ImportName::Name(Atom::from("default"))));
                    }
                    if let Some(n) = &d.namespace {
                        import_locals.push(n.clone());
                        mi.imports.push((r, ImportName::Namespace));
                    }
                    for (imp, local) in &d.named {
                        import_locals.push(local.clone());
                        mi.imports.push((r, ImportName::Name(imp.clone())));
                    }
                }
                StmtKind::Export(ExportDecl::Named {
                    source: Some(src), ..
                })
                | StmtKind::Export(ExportDecl::All { source: src, .. }) => {
                    req(&mut mi, src);
                }
                _ => {}
            }
        }
        *self.script.imports.borrow_mut() = import_locals.clone();
        let default_name = Atom::from("*default*");
        let mut decls: Vec<(Atom, BindKind)> = Vec::new();
        let mut vars = Vec::new();
        var_names(body, true, &mut vars);
        decls.extend(vars.into_iter().map(|n| (n, BindKind::Var)));
        for fd in fn_decls(body) {
            if let Some(n) = &fd.name {
                decls.push((n.clone(), BindKind::Var));
            }
        }
        let mut lx = Vec::new();
        lexical_decls(body, true, &mut lx);
        decls.extend(
            lx.into_iter()
                .filter(|(n, _)| !import_locals.contains(n))
                .map(|(n, k)| (n, lex_bind_kind(k))),
        );
        let has_default_expr = body.iter().any(|s| match &s.kind {
            StmtKind::Export(ExportDecl::Default(_)) => true,
            StmtKind::Export(ExportDecl::DefaultDecl(d)) => match &d.kind {
                StmtKind::Func(f) => f.name.is_none(),
                StmtKind::Class(c) => c.name.is_none(),
                _ => false,
            },
            _ => false,
        });
        if has_default_expr {
            decls.push((default_name.clone(), BindKind::Const));
        }
        self.force_env = true;
        self.enter_scope(FN_SCOPE, &decls, &AtomMap::default(), false);
        let slot_of = |c: &Self, n: &Atom| -> Option<u32> {
            match c.scopes[0].names.get(n).map(|b| b.loc) {
                Some(Loc::Env(s)) => Some(s),
                _ => None,
            }
        };
        // Exports.
        for s in body {
            let StmtKind::Export(d) = &s.kind else {
                continue;
            };
            match d {
                ExportDecl::Decl(st) => {
                    let mut names = Vec::new();
                    match &st.kind {
                        StmtKind::Var(v) => {
                            for d in &v.decls {
                                pattern_names(&d.target, &mut names);
                            }
                        }
                        StmtKind::Func(f) => names.extend(f.name.clone()),
                        StmtKind::Class(c) => names.extend(c.name.clone()),
                        _ => {}
                    }
                    for n in names {
                        if let Some(sl) = slot_of(self, &n) {
                            mi.local_exports.push((n, sl));
                        }
                    }
                }
                ExportDecl::DefaultDecl(st) => {
                    let n = match &st.kind {
                        StmtKind::Func(f) => f.name.clone(),
                        StmtKind::Class(c) => c.name.clone(),
                        _ => None,
                    }
                    .unwrap_or_else(|| default_name.clone());
                    if let Some(sl) = slot_of(self, &n) {
                        mi.local_exports.push((Atom::from("default"), sl));
                    }
                }
                ExportDecl::Default(_) => {
                    if let Some(sl) = slot_of(self, &default_name) {
                        mi.local_exports.push((Atom::from("default"), sl));
                    }
                }
                ExportDecl::Named {
                    specs,
                    source: None,
                } => {
                    for (local, exported) in specs {
                        if let Some(k) = import_locals.iter().position(|n| n == local) {
                            let (r, name) = mi.imports[k].clone();
                            mi.indirect_exports.push((exported.clone(), r, name));
                        } else if let Some(sl) = slot_of(self, local) {
                            mi.local_exports.push((exported.clone(), sl));
                        } else {
                            return err(
                                s.pos,
                                format!("Export '{local}' is not defined in module"),
                            );
                        }
                    }
                }
                ExportDecl::Named {
                    specs,
                    source: Some(src),
                } => {
                    let r = req(&mut mi, src);
                    for (imp, exported) in specs {
                        mi.indirect_exports.push((
                            exported.clone(),
                            r,
                            ImportName::Name(imp.clone()),
                        ));
                    }
                }
                ExportDecl::All { alias, source } => {
                    let r = req(&mut mi, source);
                    match alias {
                        Some(a) => mi
                            .indirect_exports
                            .push((a.clone(), r, ImportName::Namespace)),
                        None => mi.star_exports.push(r),
                    }
                }
            }
        }
        mi.env_size = self.scopes[0].env_slots.len() as u32;
        self.module_info = Some(mi);
        self.hoist_functions(body, false)?;
        self.emit(Op::InitialYield(2));
        self.stmts(body)?;
        self.emit(Op::Undef);
        self.emit(Op::Return);
        Ok(())
    }

    // ------------------------------------------------------- instruções

    fn stmts(&mut self, list: &[Stmt]) -> CResult<()> {
        for s in list {
            self.stmt(s)?;
        }
        Ok(())
    }

    fn block(&mut self, key: usize, list: &[Stmt]) -> CResult<()> {
        let mut lx = Vec::new();
        lexical_decls(list, false, &mut lx);
        if lx.is_empty() {
            self.block_depth += 1;
            let r = self.stmts(list);
            self.block_depth -= 1;
            return r;
        }
        let decls: Vec<(Atom, BindKind)> =
            lx.into_iter().map(|(n, k)| (n, lex_bind_kind(k))).collect();
        self.enter_scope(key, &decls, &AtomMap::default(), false);
        self.block_depth += 1;
        self.hoist_functions(list, true)?;
        let r = self.stmts(list);
        self.block_depth -= 1;
        r?;
        self.exit_scope();
        Ok(())
    }

    /// Valor de conclusão (`eval`/script): `if`, laços, `switch`, `try` e
    /// `with` produzem `undefined` quando o corpo termina vazio
    /// (UpdateEmpty(C, undefined)), então zeram o registrador antes.
    fn reset_completion(&mut self, s: &Stmt) {
        let Some(c) = self.completion else { return };
        let mut cur = s;
        while let StmtKind::Labeled(_, b) = &cur.kind {
            cur = b;
        }
        if matches!(
            cur.kind,
            StmtKind::If(..)
                | StmtKind::For { .. }
                | StmtKind::ForIn { .. }
                | StmtKind::ForOf { .. }
                | StmtKind::While(..)
                | StmtKind::DoWhile(..)
                | StmtKind::Try { .. }
                | StmtKind::Switch(..)
                | StmtKind::With(..)
        ) {
            self.emit(Op::Undef);
            self.emit(Op::SetReg(c));
        }
    }

    /// Marca o começo de um comando para o depurador (nada com ele
    /// desligado).
    fn stop_here(&mut self, pos: u32, statement: bool) {
        if !self.script.debug.get() {
            return;
        }
        self.at(pos);
        let scope = self.static_chain();
        self.debug.push(DebugSite {
            pos,
            statement,
            scope,
        });
        self.emit(Op::Debug((self.debug.len() - 1) as u32));
    }

    fn stmt(&mut self, s: &Stmt) -> CResult<()> {
        self.at(s.pos);
        if !matches!(
            s.kind,
            StmtKind::Block(_) | StmtKind::Empty | StmtKind::Func(_) | StmtKind::Labeled(..)
        ) {
            self.stop_here(s.pos, matches!(s.kind, StmtKind::Debugger));
        }
        self.reset_completion(s);
        match &s.kind {
            StmtKind::Expr(e) => match self.completion {
                Some(c) => {
                    self.expr(e)?;
                    self.emit(Op::SetReg(c));
                }
                None => self.expr_discard(e)?,
            },
            StmtKind::Var(d) => self.var_decl(d)?,
            StmtKind::Func(_) => {}
            StmtKind::Class(c) => {
                self.class(c, None)?;
                match &c.name {
                    Some(n) => self.store_name(n, true),
                    None => {
                        self.emit(Op::Pop);
                    }
                }
            }
            StmtKind::Block(b) => self.block(scope_key(s, TAG_BLOCK), b)?,
            StmtKind::Empty | StmtKind::Debugger => {}
            StmtKind::If(t, a, b) => {
                self.expr(t)?;
                let j = self.emit(Op::JumpIfFalse(0));
                self.stmt(a)?;
                if let Some(b) = b {
                    let j2 = self.emit(Op::Jump(0));
                    self.patch_here(j);
                    self.stmt(b)?;
                    self.patch_here(j2);
                } else {
                    self.patch_here(j);
                }
            }
            StmtKind::For { .. }
            | StmtKind::ForIn { .. }
            | StmtKind::ForOf { .. }
            | StmtKind::While(..)
            | StmtKind::DoWhile(..) => self.loop_stmt(s, Vec::new())?,
            StmtKind::Return(e) => {
                match e {
                    Some(e) => {
                        self.expr(e)?;
                        if self.flags.is_async && self.flags.is_generator {
                            self.emit(Op::Await);
                        }
                    }
                    None => {
                        self.emit(Op::Undef);
                    }
                }
                self.emit_return();
            }
            StmtKind::Break(label) => self.break_continue(label.as_ref(), false, s.pos)?,
            StmtKind::Continue(label) => self.break_continue(label.as_ref(), true, s.pos)?,
            StmtKind::Throw(e) => {
                self.expr(e)?;
                self.at(s.pos);
                self.emit(Op::Throw);
            }
            StmtKind::Try {
                block,
                param,
                handler,
                finalizer,
            } => {
                let keys = (
                    scope_key(block, TAG_BLOCK),
                    handler.as_ref().map_or(0, |h| scope_key(h, TAG_CATCH)),
                    finalizer.as_ref().map_or(0, |f| scope_key(f, TAG_BLOCK)),
                );
                self.try_stmt(
                    keys,
                    block,
                    param.as_ref(),
                    handler.as_deref(),
                    finalizer.as_deref(),
                )?
            }
            StmtKind::Switch(d, cases) => self.switch(s, d, cases, Vec::new())?,
            StmtKind::Labeled(..) => {
                let mut labels = Vec::new();
                let mut cur = s;
                while let StmtKind::Labeled(l, b) = &cur.kind {
                    labels.push(l.clone());
                    cur = b;
                }
                if is_loop(cur) {
                    self.at(cur.pos);
                    self.loop_stmt(cur, labels)?;
                } else if let StmtKind::Switch(d, cases) = &cur.kind {
                    self.switch(cur, d, cases, labels)?;
                } else {
                    self.ctl.push(Ctl {
                        kind: CtlKind::Breakable,
                        labels,
                        is_switch: false,
                        breaks: Vec::new(),
                        continues: Vec::new(),
                    });
                    self.stmt(cur)?;
                    let c = self.ctl.pop().expect("ctl");
                    for b in c.breaks {
                        self.patch_here(b);
                    }
                }
            }
            StmtKind::With(o, body) => {
                // O objeto vai para um ambiente de 1 slot; nomes resolvidos
                // dentro do corpo (inclusive em funções internas, pela cadeia
                // estática) consultam o objeto antes da ligação estática.
                self.expr(o)?;
                self.at(s.pos);
                self.emit(Op::EnterWith);
                self.ctl.push(Ctl {
                    kind: CtlKind::Env,
                    labels: Vec::new(),
                    is_switch: false,
                    breaks: Vec::new(),
                    continues: Vec::new(),
                });
                self.scopes.push(CScope {
                    names: AtomMap::default(),
                    env_slots: vec![(Atom::from(" with"), 0, BindKind::Var)],
                    has_env: true,
                    static_cache: None,
                    reg_mark: self.next_reg,
                    is_with: true,
                });
                self.with_count += 1;
                let r = self.stmt(body);
                self.with_count -= 1;
                r?;
                self.exit_scope();
            }
            StmtKind::Import(_) => {}
            StmtKind::Export(d) => match d {
                ExportDecl::Decl(s) => self.stmt(s)?,
                ExportDecl::DefaultDecl(st) => {
                    let dn = Atom::from("default");
                    match &st.kind {
                        StmtKind::Func(f) if f.name.is_none() => {
                            self.closure(f, Some(&dn));
                            self.store_name(&Atom::from("*default*"), true);
                        }
                        StmtKind::Class(c) if c.name.is_none() => {
                            self.class(c, Some(&dn))?;
                            self.store_name(&Atom::from("*default*"), true);
                        }
                        _ => self.stmt(st)?,
                    }
                }
                ExportDecl::Default(e) => {
                    self.expr_named(e, &Atom::from("default"))?;
                    if self.mode == Mode::Module {
                        self.store_name(&Atom::from("*default*"), true);
                    } else {
                        self.emit(Op::Pop);
                    }
                }
                _ => {}
            },
        }
        Ok(())
    }

    fn var_decl(&mut self, d: &VarDecl) -> CResult<()> {
        for decl in &d.decls {
            match &decl.init {
                Some(init) => {
                    match &decl.target {
                        Pattern::Ident(n, _) => self.expr_named(init, n)?,
                        _ => self.expr(init)?,
                    }
                    self.bind_pattern(&decl.target, true)?;
                }
                None => {
                    if d.kind != VarKind::Var {
                        self.emit(Op::Undef);
                        self.bind_pattern(&decl.target, true)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn push_ctl(&mut self, kind: CtlKind, labels: Vec<Atom>) {
        self.ctl.push(Ctl {
            kind,
            labels,
            is_switch: false,
            breaks: Vec::new(),
            continues: Vec::new(),
        });
    }

    fn loop_stmt(&mut self, s: &Stmt, labels: Vec<Atom>) -> CResult<()> {
        match &s.kind {
            StmtKind::While(t, body) => {
                // Laço rotacionado: `Jump teste; corpo; teste: t; JumpIfTrue
                // corpo` (o teste roda uma vez por volta, sem `Jump` extra).
                let always = is_true_literal(t);
                let jtest = if always {
                    None
                } else {
                    Some(self.emit(Op::Jump(0)))
                };
                let top = self.here();
                self.push_ctl(
                    CtlKind::Loop {
                        iter_reg: None,
                        is_async: false,
                    },
                    labels,
                );
                self.stmt(body)?;
                let c = self.ctl.pop().expect("ctl");
                let test_at = self.here();
                for j in c.continues {
                    self.patch(j, test_at);
                }
                match jtest {
                    Some(j) => {
                        self.patch(j, test_at);
                        self.stop_here(t.pos, false);
                        self.expr(t)?;
                        self.emit(Op::JumpIfTrue(top as u32));
                    }
                    None => {
                        self.emit(Op::Jump(top as u32));
                    }
                }
                for b in c.breaks {
                    self.patch_here(b);
                }
            }
            StmtKind::DoWhile(body, t) => {
                let top = self.here();
                self.push_ctl(
                    CtlKind::Loop {
                        iter_reg: None,
                        is_async: false,
                    },
                    labels,
                );
                self.stmt(body)?;
                let c = self.ctl.pop().expect("ctl");
                for j in c.continues {
                    self.patch_here(j);
                }
                self.stop_here(t.pos, false);
                self.expr(t)?;
                self.emit(Op::JumpIfTrue(top as u32));
                for b in c.breaks {
                    self.patch_here(b);
                }
            }
            StmtKind::For {
                init,
                test,
                update,
                body,
            } => {
                let mut decls = Vec::new();
                if let Some(ForInit::Var(d)) = init {
                    if d.kind != VarKind::Var {
                        let k = if d.kind == VarKind::Let {
                            BindKind::Let
                        } else {
                            BindKind::Const
                        };
                        let mut names = Vec::new();
                        for decl in &d.decls {
                            pattern_names(&decl.target, &mut names);
                        }
                        decls.extend(names.into_iter().map(|n| (n, k)));
                    }
                }
                let scoped = !decls.is_empty();
                if scoped {
                    self.enter_scope(scope_key(s, TAG_LOOP), &decls, &AtomMap::default(), false);
                }
                let per_iter = scoped && self.scopes.last().is_some_and(|sc| sc.has_env);
                match init {
                    Some(ForInit::Var(d)) => self.var_decl(d)?,
                    Some(ForInit::Expr(e)) => {
                        self.expr(e)?;
                        self.emit(Op::Pop);
                    }
                    None => {}
                }
                if per_iter {
                    self.emit(Op::CopyEnv);
                }
                // Rotacionado como o `while`: o teste fica no fim.
                let test = test.as_ref().filter(|t| !is_true_literal(t));
                let jtest = test.map(|_| self.emit(Op::Jump(0)));
                let top = self.here();
                self.push_ctl(
                    CtlKind::Loop {
                        iter_reg: None,
                        is_async: false,
                    },
                    labels,
                );
                self.stmt(body)?;
                let c = self.ctl.pop().expect("ctl");
                for j in c.continues {
                    self.patch_here(j);
                }
                if per_iter {
                    self.emit(Op::CopyEnv);
                }
                if let Some(u) = update {
                    self.stop_here(u.pos, false);
                    self.expr_discard(u)?;
                }
                match (jtest, test) {
                    (Some(j), Some(t)) => {
                        self.patch_here(j);
                        self.stop_here(t.pos, false);
                        self.expr(t)?;
                        self.emit(Op::JumpIfTrue(top as u32));
                    }
                    _ => {
                        self.emit(Op::Jump(top as u32));
                    }
                }
                for b in c.breaks {
                    self.patch_here(b);
                }
                if scoped {
                    self.exit_scope();
                }
            }
            StmtKind::ForIn { left, right, body } => {
                let (decls, is_decl) = self.for_head_decls(left);
                let scoped = !decls.is_empty();
                if scoped {
                    self.enter_scope(scope_key(s, TAG_LOOP), &decls, &AtomMap::default(), false);
                }
                let per_iter = scoped && self.scopes.last().is_some_and(|sc| sc.has_env);
                self.expr(right)?;
                self.emit(Op::ForInStart);
                let it = self.alloc_reg();
                self.emit(Op::SetReg(it));
                let top = self.here();
                self.emit(Op::ForInNext(it));
                let jdone = self.emit(Op::JumpIfTrue(0));
                if per_iter {
                    self.emit(Op::CopyEnv);
                }
                self.bind_for_head(left, is_decl)?;
                self.push_ctl(
                    CtlKind::Loop {
                        iter_reg: None,
                        is_async: false,
                    },
                    labels,
                );
                self.stmt(body)?;
                let c = self.ctl.pop().expect("ctl");
                for j in c.continues {
                    self.patch(j, top);
                }
                self.emit(Op::Jump(top as u32));
                self.patch_here(jdone);
                self.emit(Op::Pop);
                for b in c.breaks {
                    self.patch_here(b);
                }
                if scoped {
                    self.exit_scope();
                }
            }
            StmtKind::ForOf {
                left,
                right,
                body,
                is_await,
            } => {
                let is_async = *is_await;
                let (decls, is_decl) = self.for_head_decls(left);
                let scoped = !decls.is_empty();
                if scoped {
                    self.enter_scope(scope_key(s, TAG_LOOP), &decls, &AtomMap::default(), false);
                }
                let per_iter = scoped && self.scopes.last().is_some_and(|sc| sc.has_env);
                self.expr(right)?;
                self.at(s.pos);
                let it = self.alloc_reg();
                self.alloc_reg();
                self.alloc_reg();
                self.emit(if is_async {
                    Op::GetAsyncIterator
                } else {
                    Op::GetIterator
                });
                self.emit(Op::SetReg(it + 1));
                self.emit(Op::SetReg(it));
                self.emit(Op::False);
                self.emit(Op::SetReg(it + 2));
                let top = self.here();
                if is_async {
                    self.emit(Op::CallIterNext(it));
                    self.emit(Op::Await);
                    self.emit(Op::IterResultUnpack(it));
                } else {
                    self.emit(Op::IterNext(it));
                }
                let jdone = self.emit(Op::JumpIfTrue(0));
                self.push_ctl(
                    CtlKind::Loop {
                        iter_reg: Some(it),
                        is_async,
                    },
                    labels,
                );
                let tstart = self.emit(Op::TryStart(0));
                self.push_ctl(CtlKind::Try, Vec::new());
                if per_iter {
                    self.emit(Op::CopyEnv);
                }
                self.bind_for_head(left, is_decl)?;
                self.stmt(body)?;
                self.ctl.pop();
                self.emit(Op::TryEnd);
                let c = self.ctl.pop().expect("ctl");
                for j in c.continues {
                    self.patch(j, top);
                }
                self.emit(Op::Jump(top as u32));
                // Exceção no corpo: fecha o iterador e relança.
                self.patch_here(tstart);
                self.emit(Op::IterCloseQuiet(it));
                self.emit(Op::Throw);
                // `break`: fecha o iterador.
                for b in c.breaks {
                    self.patch_here(b);
                }
                self.emit_iter_close(it, is_async);
                let jend = self.emit(Op::Jump(0));
                self.patch_here(jdone);
                self.emit(Op::Pop);
                self.patch_here(jend);
                if scoped {
                    self.exit_scope();
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn for_head_decls(&self, left: &ForHead) -> (Vec<(Atom, BindKind)>, bool) {
        match left {
            ForHead::Var(k, p) if *k != VarKind::Var => {
                let bk = if *k == VarKind::Let {
                    BindKind::Let
                } else {
                    BindKind::Const
                };
                let mut names = Vec::new();
                pattern_names(p, &mut names);
                (names.into_iter().map(|n| (n, bk)).collect(), true)
            }
            ForHead::Var(..) => (Vec::new(), true),
            ForHead::Pattern(_) => (Vec::new(), false),
        }
    }

    fn bind_for_head(&mut self, left: &ForHead, is_decl: bool) -> CResult<()> {
        match left {
            ForHead::Var(_, p) | ForHead::Pattern(p) => self.bind_pattern(p, is_decl),
        }
    }

    fn switch(&mut self, s: &Stmt, d: &Expr, cases: &[Case], labels: Vec<Atom>) -> CResult<()> {
        self.expr(d)?;
        let disc = self.alloc_reg();
        self.emit(Op::SetReg(disc));
        let mut lx = Vec::new();
        let all = case_stmts(cases);
        lexical_decls_refs(&all, &mut lx);
        let decls: Vec<(Atom, BindKind)> =
            lx.into_iter().map(|(n, k)| (n, lex_bind_kind(k))).collect();
        let scoped = !decls.is_empty();
        if scoped {
            self.enter_scope(scope_key(s, TAG_BLOCK), &decls, &AtomMap::default(), true);
            for c in cases {
                self.hoist_functions(&c.body, true)?;
            }
        }
        self.ctl.push(Ctl {
            kind: CtlKind::Breakable,
            labels,
            is_switch: true,
            breaks: Vec::new(),
            continues: Vec::new(),
        });
        let mut jumps = Vec::new();
        for c in cases {
            if let Some(t) = &c.test {
                self.emit(Op::GetReg(disc));
                self.expr(t)?;
                self.emit(Op::StrictEq);
                jumps.push(Some(self.emit(Op::JumpIfTrue(0))));
            } else {
                jumps.push(None);
            }
        }
        let jdefault = self.emit(Op::Jump(0));
        let mut default_target = None;
        for (i, c) in cases.iter().enumerate() {
            let h = self.here();
            match jumps[i] {
                Some(j) => self.patch(j, h),
                None => default_target = Some(h),
            }
            self.stmts(&c.body)?;
        }
        let ctl = self.ctl.pop().expect("ctl");
        let end = self.here();
        self.patch(jdefault, default_target.unwrap_or(end));
        for b in ctl.breaks {
            self.patch(b, end);
        }
        if scoped {
            self.exit_scope();
        }
        Ok(())
    }

    fn try_stmt(
        &mut self,
        (kblock, kcatch, kfin): (usize, usize, usize),
        block: &[Stmt],
        param: Option<&Pattern>,
        handler: Option<&[Stmt]>,
        finalizer: Option<&[Stmt]>,
    ) -> CResult<()> {
        let fin_regs = finalizer.map(|_| (self.alloc_reg(), self.alloc_reg()));
        if let Some((k, v)) = fin_regs {
            self.ctl.push(Ctl {
                kind: CtlKind::Finally {
                    kind_reg: k,
                    val_reg: v,
                    entries: Vec::new(),
                    jumps: Vec::new(),
                    has_return: false,
                },
                labels: Vec::new(),
                is_switch: false,
                breaks: Vec::new(),
                continues: Vec::new(),
            });
        }
        let t1 = self.emit(Op::TryStart(0));
        self.push_ctl(CtlKind::Try, Vec::new());
        self.block(kblock, block)?;
        self.ctl.pop();
        self.emit(Op::TryEnd);
        let mut to_fin = Vec::new();
        let mut to_end = Vec::new();
        if let Some((k, _)) = fin_regs {
            self.emit(Op::Int(FIN_NORMAL));
            self.emit(Op::SetReg(k));
            to_fin.push(self.emit(Op::Jump(0)));
        } else {
            to_end.push(self.emit(Op::Jump(0)));
        }
        self.patch_here(t1);
        if let Some(h) = handler {
            // Bloco catch, com o valor da exceção na pilha.
            let t2 = fin_regs.map(|_| {
                let t = self.emit(Op::TryStart(0));
                self.push_ctl(CtlKind::Try, Vec::new());
                t
            });
            let mut decls: Vec<(Atom, BindKind)> = Vec::new();
            if let Some(p) = param {
                let mut names = Vec::new();
                pattern_names(p, &mut names);
                decls.extend(names.into_iter().map(|n| (n, BindKind::Let)));
            }
            let mut lx = Vec::new();
            lexical_decls(h, false, &mut lx);
            decls.extend(lx.into_iter().map(|(n, k)| (n, lex_bind_kind(k))));
            self.enter_scope(kcatch, &decls, &AtomMap::default(), false);
            match param {
                Some(p) => self.bind_pattern(p, true)?,
                None => {
                    self.emit(Op::Pop);
                }
            }
            self.hoist_functions(h, true)?;
            self.stmts(h)?;
            self.exit_scope();
            if let Some(t2) = t2 {
                self.ctl.pop();
                self.emit(Op::TryEnd);
                if let Some((k, _)) = fin_regs {
                    self.emit(Op::Int(FIN_NORMAL));
                    self.emit(Op::SetReg(k));
                }
                to_fin.push(self.emit(Op::Jump(0)));
                self.patch_here(t2);
            } else {
                to_end.push(self.emit(Op::Jump(0)));
            }
        }
        if let Some(fin) = finalizer {
            let Some(Ctl {
                kind:
                    CtlKind::Finally {
                        kind_reg,
                        val_reg,
                        entries,
                        jumps,
                        has_return,
                    },
                ..
            }) = self.ctl.pop()
            else {
                unreachable!()
            };
            // Caminho de exceção: guarda o valor e marca THROW.
            self.emit(Op::SetReg(val_reg));
            self.emit(Op::Int(FIN_THROW));
            self.emit(Op::SetReg(kind_reg));
            for j in to_fin.into_iter().chain(entries) {
                self.patch_here(j);
            }
            // O valor do `finally` só vale se ele sair de forma abrupta;
            // ao terminar normalmente, volta o valor do try/catch.
            let saved_cptn = self.completion.map(|c| {
                let r = self.alloc_reg();
                self.emit(Op::GetReg(c));
                self.emit(Op::SetReg(r));
                self.emit(Op::Undef);
                self.emit(Op::SetReg(c));
                (c, r)
            });
            self.block(kfin, fin)?;
            if let Some((c, r)) = saved_cptn {
                self.emit(Op::GetReg(r));
                self.emit(Op::SetReg(c));
            }
            // Despacho conforme o motivo de entrada no finally.
            self.emit(Op::GetReg(kind_reg));
            self.emit(Op::Int(FIN_THROW));
            self.emit(Op::StrictEq);
            let j = self.emit(Op::JumpIfFalse(0));
            self.emit(Op::GetReg(val_reg));
            self.emit(Op::Throw);
            self.patch_here(j);
            if has_return {
                self.emit(Op::GetReg(kind_reg));
                self.emit(Op::Int(FIN_RETURN));
                self.emit(Op::StrictEq);
                let j = self.emit(Op::JumpIfFalse(0));
                self.emit(Op::GetReg(val_reg));
                self.emit_return();
                self.patch_here(j);
            }
            for (i, (target, is_cont)) in jumps.into_iter().enumerate() {
                self.emit(Op::GetReg(kind_reg));
                self.emit(Op::Int(3 + i as i32));
                self.emit(Op::StrictEq);
                let j = self.emit(Op::JumpIfFalse(0));
                self.jump_out(target, is_cont);
                self.patch_here(j);
            }
        } else if handler.is_none() {
            return err(self.cur_pos, "Missing catch or finally after try");
        }
        for j in to_end {
            self.patch_here(j);
        }
        Ok(())
    }

    /// Fecha o iterador do `for-of` em `r` (no `for await`, espera o
    /// resultado do `return`).
    fn emit_iter_close(&mut self, r: u32, is_async: bool) {
        if is_async {
            self.emit(Op::AsyncCloseCall(r));
            self.emit(Op::Await);
            self.emit(Op::Pop);
        } else {
            self.emit(Op::IterClose(r));
        }
    }

    /// `return` com o valor no topo da pilha, passando pelos `finally`.
    fn emit_return(&mut self) {
        self.sync_ctor_this();
        for i in (0..self.ctl.len()).rev() {
            match &mut self.ctl[i].kind {
                CtlKind::Env => {
                    self.emit(Op::PopEnv);
                }
                CtlKind::Try => {
                    self.emit(Op::TryEnd);
                }
                CtlKind::Loop {
                    iter_reg: Some(r),
                    is_async,
                } => {
                    let (r, a) = (*r, *is_async);
                    self.emit_iter_close(r, a);
                }
                CtlKind::Finally {
                    kind_reg,
                    val_reg,
                    has_return,
                    ..
                } => {
                    *has_return = true;
                    let (k, v) = (*kind_reg, *val_reg);
                    self.emit(Op::SetReg(v));
                    self.emit(Op::Int(FIN_RETURN));
                    self.emit(Op::SetReg(k));
                    let j = self.emit(Op::Jump(0));
                    if let CtlKind::Finally { entries, .. } = &mut self.ctl[i].kind {
                        entries.push(j);
                    }
                    return;
                }
                _ => {}
            }
        }
        self.emit(Op::Return);
    }

    /// Sai das estruturas até `target` e salta para o break/continue dele.
    fn jump_out(&mut self, target: usize, is_cont: bool) {
        for i in (target + 1..self.ctl.len()).rev() {
            match &mut self.ctl[i].kind {
                CtlKind::Env => {
                    self.emit(Op::PopEnv);
                }
                CtlKind::Try => {
                    self.emit(Op::TryEnd);
                }
                CtlKind::Loop {
                    iter_reg: Some(r),
                    is_async,
                } => {
                    let (r, a) = (*r, *is_async);
                    self.emit_iter_close(r, a);
                }
                CtlKind::Finally {
                    kind_reg, jumps, ..
                } => {
                    let k = *kind_reg;
                    let id = jumps.len() as i32 + 3;
                    jumps.push((target, is_cont));
                    self.emit(Op::Int(id));
                    self.emit(Op::SetReg(k));
                    let j = self.emit(Op::Jump(0));
                    if let CtlKind::Finally { entries, .. } = &mut self.ctl[i].kind {
                        entries.push(j);
                    }
                    return;
                }
                _ => {}
            }
        }
        let j = self.emit(Op::Jump(0));
        if is_cont {
            self.ctl[target].continues.push(j);
        } else {
            self.ctl[target].breaks.push(j);
        }
    }

    fn break_continue(&mut self, label: Option<&Atom>, is_cont: bool, pos: u32) -> CResult<()> {
        let target = (0..self.ctl.len()).rev().find(|&i| {
            let c = &self.ctl[i];
            match label {
                Some(l) => {
                    c.labels.contains(l) && (!is_cont || matches!(c.kind, CtlKind::Loop { .. }))
                }
                None => matches!(c.kind, CtlKind::Loop { .. }) || (!is_cont && c.is_switch),
            }
        });
        match target {
            Some(t) => {
                self.jump_out(t, is_cont);
                Ok(())
            }
            None => err(pos, "Illegal break statement"),
        }
    }

    // ----------------------------------------------------------- classes

    fn class(&mut self, c: &Arc<Class>, name_hint: Option<&Atom>) -> CResult<()> {
        let key = scope_key(&**c, TAG_CLASS);
        let mut decls: Vec<(Atom, BindKind)> = Vec::new();
        if let Some(n) = &c.name {
            decls.push((n.clone(), BindKind::Const));
        }
        let mut privs: Vec<Atom> = Vec::new();
        for m in &c.members {
            if let PropKey::Private(n) = &m.key {
                let pn = private_name(n);
                if !privs.contains(&pn) {
                    privs.push(pn.clone());
                    decls.push((pn, BindKind::Var));
                }
            }
        }
        self.enter_scope(key, &decls, &AtomMap::default(), false);
        for pn in &privs {
            let s = self.str_const(pn);
            self.emit(Op::NewPrivateName(s));
            self.store_name(pn, true);
        }
        match &c.superclass {
            Some(e) => self.expr(e)?,
            None => {
                self.emit(Op::Empty);
            }
        }
        let cname = c
            .name
            .clone()
            .or_else(|| name_hint.cloned())
            .unwrap_or_else(|| Atom::from(""));
        let ctor_fn = match &c.constructor {
            Some(f) => f.clone(),
            None => synth_ctor(c, &cname),
        };
        let scope = self.static_chain();
        let info = make_func_info(ctor_fn, self.script.clone(), scope, cname, (c.start, c.end));
        self.funcs.push(info);
        let fi = (self.funcs.len() - 1) as u32;
        self.at(c.start);
        self.emit(Op::CreateClass(fi));
        let p_reg = self.alloc_reg();
        let f_reg = self.alloc_reg();
        self.emit(Op::SetReg(p_reg));
        self.emit(Op::SetReg(f_reg));
        // Elementos estáticos (campos e blocos), avaliados depois.
        let mut statics: Vec<(&ClassMember, Option<u32>)> = Vec::new();
        // Os métodos privados da instância existem antes de qualquer campo
        // ser inicializado (`#f = this.#metodo.bind(this)`), venham onde
        // vierem no corpo da classe.
        let private_method = |m: &&ClassMember| {
            !m.is_static
                && matches!(m.kind, ClassMemberKind::Method(..))
                && matches!(m.key, PropKey::Private(_))
        };
        let ordered = c
            .members
            .iter()
            .filter(private_method)
            .chain(c.members.iter().filter(|m| !private_method(m)));
        for m in ordered {
            let target = if m.is_static { f_reg } else { p_reg };
            match &m.kind {
                ClassMemberKind::Method(kind, f) => {
                    let flags = match kind {
                        MethodKind::Method => 0,
                        MethodKind::Get => METHOD_GETTER,
                        MethodKind::Set => METHOD_SETTER,
                    };
                    match &m.key {
                        PropKey::Private(n) => {
                            let pk = match kind {
                                MethodKind::Method => PRIV_METHOD,
                                MethodKind::Get => PRIV_GETTER,
                                MethodKind::Set => PRIV_SETTER,
                            };
                            self.emit(Op::GetReg(f_reg));
                            self.load_name(&private_name(n));
                            self.closure(f, None);
                            self.emit(Op::GetReg(target));
                            self.emit(Op::SetHome);
                            if m.is_static {
                                self.emit(Op::DefinePrivate(pk));
                            } else {
                                self.emit(Op::DefineClassField(pk));
                            }
                            self.emit(Op::Pop);
                        }
                        PropKey::Computed(k) => {
                            self.emit(Op::GetReg(target));
                            self.expr(k)?;
                            self.emit(Op::ToPropertyKey);
                            self.closure(f, None);
                            self.emit(Op::DefineMethodComputed(flags));
                            self.emit(Op::Pop);
                        }
                        k => {
                            let name = prop_key_static(k).unwrap_or_default();
                            self.emit(Op::GetReg(target));
                            let a = Atom::from(name.as_str());
                            self.closure(f, Some(&a));
                            let site = self.site(&name);
                            self.emit(Op::DefineMethod(site, flags));
                            self.emit(Op::Pop);
                        }
                    }
                }
                ClassMemberKind::Field(init) | ClassMemberKind::Accessor(init) => {
                    // TODO: `accessor` vira campo comum.
                    let is_priv = matches!(m.key, PropKey::Private(_));
                    if m.is_static {
                        let kr = self.alloc_reg();
                        self.class_key(&m.key)?;
                        self.emit(Op::SetReg(kr));
                        statics.push((m, Some(kr)));
                        continue;
                    }
                    self.emit(Op::GetReg(f_reg));
                    self.class_key(&m.key)?;
                    match init {
                        Some(f) => {
                            self.closure(f, None);
                            self.emit(Op::GetReg(p_reg));
                            self.emit(Op::SetHome);
                        }
                        None => {
                            self.emit(Op::Undef);
                        }
                    }
                    self.emit(Op::DefineClassField(if is_priv {
                        PRIV_FIELD
                    } else {
                        FIELD_PUBLIC
                    }));
                    self.emit(Op::Pop);
                }
                ClassMemberKind::StaticBlock(_) => statics.push((m, None)),
            }
        }
        if let Some(n) = &c.name {
            self.emit(Op::GetReg(f_reg));
            self.store_name(n, true);
        }
        for (m, kr) in statics {
            match (&m.kind, kr) {
                (ClassMemberKind::StaticBlock(f), _) => {
                    self.closure(f, None);
                    self.emit(Op::GetReg(f_reg));
                    self.emit(Op::SetHome);
                    self.emit(Op::GetReg(f_reg));
                    self.emit(Op::Call(0));
                    self.emit(Op::Pop);
                }
                (ClassMemberKind::Field(init) | ClassMemberKind::Accessor(init), Some(kr)) => {
                    self.emit(Op::GetReg(f_reg));
                    self.emit(Op::GetReg(kr));
                    match init {
                        Some(f) => {
                            self.closure(f, None);
                            self.emit(Op::GetReg(f_reg));
                            self.emit(Op::SetHome);
                            self.emit(Op::GetReg(f_reg));
                            self.emit(Op::Call(0));
                        }
                        None => {
                            self.emit(Op::Undef);
                        }
                    }
                    if matches!(m.key, PropKey::Private(_)) {
                        self.emit(Op::DefinePrivate(PRIV_FIELD));
                    } else {
                        self.emit(Op::DefineFieldComputed);
                    }
                    self.emit(Op::Pop);
                }
                _ => {}
            }
        }
        self.emit(Op::GetReg(f_reg));
        self.exit_scope();
        Ok(())
    }

    /// Chave de um membro de classe na pilha (string, símbolo ou privado).
    fn class_key(&mut self, k: &PropKey) -> CResult<()> {
        match k {
            PropKey::Private(n) => self.load_name(&private_name(n)),
            PropKey::Computed(e) => {
                self.expr(e)?;
                self.emit(Op::ToPropertyKey);
            }
            PropKey::BigInt(b) => self.push_str(b),
            k => {
                let s = prop_key_static(k).unwrap_or_default();
                self.push_str(&s);
            }
        }
        Ok(())
    }

    // -------------------------------------------------------- padrões

    /// Atribui o topo da pilha (consumido) ao padrão.
    fn bind_pattern(&mut self, p: &Pattern, init: bool) -> CResult<()> {
        match p {
            Pattern::Ident(n, pos) => {
                self.at(*pos);
                self.store_name(n, init);
            }
            Pattern::Default(inner, d) => {
                self.emit(Op::Dup);
                let j = self.emit(Op::JumpIfNotUndefined(0));
                self.emit(Op::Pop);
                match &**inner {
                    Pattern::Ident(n, _) => self.expr_named(d, n)?,
                    _ => self.expr(d)?,
                }
                self.patch_here(j);
                self.bind_pattern(inner, init)?;
            }
            Pattern::Expr(e) => {
                let r = self.lref(e)?;
                match r.depth() {
                    0 => {}
                    1 => {
                        self.emit(Op::Swap);
                    }
                    2 => {
                        self.emit(Op::Rot3);
                        self.emit(Op::Rot3);
                    }
                    _ => {
                        self.emit(Op::Rot4);
                        self.emit(Op::Rot4);
                        self.emit(Op::Rot4);
                    }
                }
                self.lref_set(&r);
                self.emit(Op::Pop);
            }
            Pattern::Object { props, rest } => {
                self.emit(Op::RequireObjectCoercible);
                let keys_reg = if rest.is_some() {
                    let r = self.alloc_reg();
                    self.emit(Op::NewArray(0));
                    self.emit(Op::SetReg(r));
                    Some(r)
                } else {
                    None
                };
                for pp in props {
                    self.emit(Op::Dup);
                    match &pp.key {
                        PropKey::Computed(k) => {
                            self.expr(k)?;
                            self.emit(Op::ToPropertyKey);
                            if let Some(r) = keys_reg {
                                self.emit(Op::Dup);
                                self.emit(Op::GetReg(r));
                                self.emit(Op::Swap);
                                self.emit(Op::ArrayPush);
                                self.emit(Op::Pop);
                            }
                            self.emit(Op::GetElem);
                        }
                        k => {
                            let name = prop_key_static(k).unwrap_or_default();
                            if let Some(r) = keys_reg {
                                self.emit(Op::GetReg(r));
                                self.push_str(&name);
                                self.emit(Op::ArrayPush);
                                self.emit(Op::Pop);
                            }
                            let site = self.site(&name);
                            self.emit(Op::GetProp(site));
                        }
                    }
                    self.bind_pattern(&pp.value, init)?;
                }
                match (rest, keys_reg) {
                    (Some(r), Some(kr)) => {
                        self.emit(Op::GetReg(kr));
                        self.emit(Op::ObjectRest);
                        self.bind_pattern(r, init)?;
                    }
                    _ => {
                        self.emit(Op::Pop);
                    }
                }
            }
            Pattern::Array { elems, rest } => {
                let it = self.alloc_reg();
                self.alloc_reg();
                self.alloc_reg();
                self.emit(Op::GetIterator);
                self.emit(Op::SetReg(it + 1));
                self.emit(Op::SetReg(it));
                self.emit(Op::False);
                self.emit(Op::SetReg(it + 2));
                for e in elems {
                    self.emit(Op::IterStep(it));
                    match e {
                        Some(p) => self.bind_pattern(p, init)?,
                        None => {
                            self.emit(Op::Pop);
                        }
                    }
                }
                if let Some(r) = rest {
                    self.emit(Op::IterRest(it));
                    self.bind_pattern(r, init)?;
                }
                self.emit(Op::IterClose(it));
            }
        }
        Ok(())
    }

    // ------------------------------------------------------- referências

    /// Avalia a base de um alvo de atribuição e devolve a referência.
    fn lref(&mut self, e: &Expr) -> CResult<LRef> {
        let e = e.unparen();
        match &e.kind {
            ExprKind::Ident(n) => Ok(LRef::Name(n.clone())),
            ExprKind::Member { obj, prop, .. } => {
                if matches!(obj.kind, ExprKind::Super) {
                    self.emit(Op::LoadHome);
                    self.emit_this();
                    return match prop {
                        MemberProp::Name(n) => Ok(LRef::SuperProp(self.site(n))),
                        MemberProp::Computed(k) => {
                            self.expr(k)?;
                            self.emit(Op::ToPropertyKey);
                            Ok(LRef::SuperElem)
                        }
                        MemberProp::Private(_) => err(e.pos, "Unexpected private field"),
                    };
                }
                self.expr(obj)?;
                match prop {
                    MemberProp::Name(n) => Ok(LRef::Prop(self.site(n))),
                    MemberProp::Computed(k) => {
                        self.expr(k)?;
                        self.emit(Op::ToPropertyKey);
                        Ok(LRef::Elem)
                    }
                    MemberProp::Private(n) => {
                        self.load_name(&private_name(n));
                        Ok(LRef::Private)
                    }
                }
            }
            _ => err(e.pos, "Invalid left-hand side in assignment"),
        }
    }

    /// Duplica a base e lê o valor atual: `[base]` → `[base valor]`.
    fn lref_get(&mut self, r: &LRef) {
        match r {
            LRef::Name(n) => self.load_name(n),
            LRef::Prop(s) => {
                self.emit(Op::Dup);
                self.emit(Op::GetProp(*s));
            }
            LRef::Elem => {
                self.emit(Op::Dup2);
                self.emit(Op::GetElem);
            }
            LRef::Private => {
                self.emit(Op::Dup2);
                self.emit(Op::GetPrivate);
            }
            LRef::SuperProp(s) => {
                self.emit(Op::Dup2);
                self.emit(Op::GetSuper(*s));
            }
            LRef::SuperElem => {
                self.emit(Op::Dup3);
                self.emit(Op::GetSuperElem);
            }
        }
    }

    /// `[base valor]` → `[valor]` (guarda).
    fn lref_set(&mut self, r: &LRef) {
        match r {
            LRef::Name(n) => {
                self.emit(Op::Dup);
                self.store_name(n, false);
            }
            LRef::Prop(s) => {
                self.emit(Op::SetProp(*s));
            }
            LRef::Elem => {
                self.emit(Op::SetElem);
            }
            LRef::Private => {
                self.emit(Op::SetPrivate);
            }
            LRef::SuperProp(s) => {
                self.emit(Op::SetSuper(*s));
            }
            LRef::SuperElem => {
                self.emit(Op::SetSuperElem);
            }
        }
    }

    /// Tira a base de debaixo do valor: `[base valor]` → `[valor]`.
    fn drop_base(&mut self, depth: usize) {
        match depth {
            0 => {}
            1 => {
                self.emit(Op::Swap);
                self.emit(Op::Pop);
            }
            2 => {
                self.emit(Op::Rot3);
                self.emit(Op::Pop);
                self.emit(Op::Pop);
            }
            _ => {
                self.emit(Op::Rot4);
                self.emit(Op::Pop);
                self.emit(Op::Pop);
                self.emit(Op::Pop);
            }
        }
    }

    // ------------------------------------------------------- expressões

    fn expr_named(&mut self, e: &Expr, name: &Atom) -> CResult<()> {
        if !is_anon_fn(e) {
            return self.expr(e);
        }
        match &e.unparen().kind {
            ExprKind::Function(f) | ExprKind::Arrow(f) => {
                self.at(e.pos);
                self.closure(f, Some(name));
                Ok(())
            }
            ExprKind::Class(c) => self.class(c, Some(name)),
            _ => self.expr(e),
        }
    }

    fn binop(op: BinOp) -> Op {
        match op {
            BinOp::Add => Op::Add,
            BinOp::Sub => Op::Sub,
            BinOp::Mul => Op::Mul,
            BinOp::Div => Op::Div,
            BinOp::Rem => Op::Rem,
            BinOp::Exp => Op::Exp,
            BinOp::Shl => Op::Shl,
            BinOp::Shr => Op::Shr,
            BinOp::UShr => Op::UShr,
            BinOp::BitAnd => Op::BitAnd,
            BinOp::BitOr => Op::BitOr,
            BinOp::BitXor => Op::BitXor,
            BinOp::Eq => Op::Eq,
            BinOp::Ne => Op::Ne,
            BinOp::StrictEq => Op::StrictEq,
            BinOp::StrictNe => Op::StrictNe,
            BinOp::Lt => Op::Lt,
            BinOp::Gt => Op::Gt,
            BinOp::Le => Op::Le,
            BinOp::Ge => Op::Ge,
            BinOp::In => Op::In,
            BinOp::InstanceOf => Op::InstanceOf,
        }
    }

    /// Corpo de `delete` dentro de uma cadeia opcional (`delete a?.b.c`):
    /// deixa o booleano no topo; os `?.` saem por `chain_exits`.
    fn delete_in_chain(&mut self, x: &Expr, pos: u32) -> CResult<()> {
        match &x.unparen().kind {
            ExprKind::Member {
                obj,
                prop,
                optional,
            } if !matches!(obj.kind, ExprKind::Super) => {
                self.expr(obj)?;
                if *optional {
                    self.optional_check(1);
                }
                self.at(pos);
                match prop {
                    MemberProp::Name(n) => {
                        let s = self.site(n);
                        self.emit(Op::DeleteProp(s));
                    }
                    MemberProp::Computed(k) => {
                        self.expr(k)?;
                        self.emit(Op::DeleteElem);
                    }
                    MemberProp::Private(_) => return err(pos, "Private fields can not be deleted"),
                }
            }
            _ => {
                self.expr(x)?;
                self.emit(Op::Pop);
                self.emit(Op::True);
            }
        }
        Ok(())
    }

    /// Checagem de `?.`: `[...n valores]` com o objeto testado no topo; se
    /// for null/undefined, descarta `n` valores e sai da cadeia com
    /// `undefined`.
    fn optional_check(&mut self, n: usize) {
        self.emit(Op::Dup);
        let ok = self.emit(Op::JumpIfNotNullish(0));
        for _ in 0..n {
            self.emit(Op::Pop);
        }
        self.emit(Op::Undef);
        let j = self.emit(Op::Jump(0));
        if let Some(v) = self.chain_exits.last_mut() {
            v.push(j);
        }
        self.patch_here(ok);
    }

    fn args(&mut self, args: &[ArrayElem]) -> CResult<Option<u32>> {
        if args.iter().any(|a| matches!(a, ArrayElem::Spread(_))) {
            self.emit(Op::NewArray(args.len() as u32));
            for a in args {
                match a {
                    ArrayElem::Expr(e) => {
                        self.expr(e)?;
                        self.emit(Op::ArrayPush);
                    }
                    ArrayElem::Spread(e) => {
                        self.expr(e)?;
                        self.emit(Op::ArraySpread);
                    }
                }
            }
            return Ok(None);
        }
        for a in args {
            if let ArrayElem::Expr(e) = a {
                self.expr(e)?;
            }
        }
        Ok(Some(args.len() as u32))
    }

    /// Avalia o alvo de uma chamada: `[f this]`.
    fn callee(&mut self, callee: &Expr) -> CResult<()> {
        let c = callee.unparen();
        match &c.kind {
            ExprKind::Member {
                obj,
                prop,
                optional,
            } => {
                if matches!(obj.kind, ExprKind::Super) {
                    self.emit(Op::LoadHome);
                    self.emit_this();
                    match prop {
                        MemberProp::Name(n) => {
                            let s = self.site(n);
                            self.emit(Op::GetSuper(s));
                        }
                        MemberProp::Computed(k) => {
                            self.expr(k)?;
                            self.emit(Op::ToPropertyKey);
                            self.emit(Op::GetSuperElem);
                        }
                        MemberProp::Private(_) => return err(c.pos, "Unexpected private field"),
                    }
                    self.emit_this();
                    return Ok(());
                }
                self.expr(obj)?;
                if *optional {
                    self.optional_check(1);
                }
                self.at(c.pos);
                match prop {
                    MemberProp::Name(n) => {
                        let s = self.site(n);
                        self.emit(Op::GetMethod(s));
                    }
                    MemberProp::Computed(k) => {
                        self.expr(k)?;
                        self.emit(Op::GetElemMethod);
                    }
                    MemberProp::Private(n) => {
                        self.emit(Op::Dup);
                        self.load_name(&private_name(n));
                        self.emit(Op::GetPrivate);
                        self.emit(Op::Swap);
                    }
                }
            }
            ExprKind::Ident(n) => {
                // Dentro de `with`, `f()` achado no objeto recebe o objeto
                // como `this`.
                let with = self.with_begin(n);
                self.load_name_static(n);
                self.emit(Op::Undef);
                if let Some((refs, site)) = with {
                    let j = self.with_object_path(refs);
                    self.emit(Op::GetMethod(site));
                    self.patch_here(j);
                }
            }
            _ => {
                self.expr(callee)?;
                self.emit(Op::Undef);
            }
        }
        Ok(())
    }

    fn record_call_name(&mut self, pc: usize, callee: &Expr) {
        if let Some(n) = expr_name(callee) {
            let s = self.str_const(&n);
            self.call_names.push((pc as u32, s));
        }
    }

    /// Expressão cujo valor é descartado (`x++;`, atualização do `for`):
    /// incremento pós-fixo vira pré-fixo, que é mais curto.
    fn expr_discard(&mut self, e: &Expr) -> CResult<()> {
        match &e.unparen().kind {
            ExprKind::Update {
                inc,
                prefix: false,
                target,
            } => self.update(e.pos, target, *inc, true)?,
            ExprKind::Seq(list) => {
                for x in list {
                    self.expr_discard(x)?;
                }
                return Ok(());
            }
            _ => self.expr(e)?,
        }
        self.emit(Op::Pop);
        Ok(())
    }

    /// `++x`, `x--`...
    fn update(&mut self, pos: u32, target: &Expr, inc: bool, prefix: bool) -> CResult<()> {
        let r = self.lref(target)?;
        self.lref_get(&r);
        self.at(pos);
        let step = if inc { Op::Inc } else { Op::Dec };
        if prefix {
            self.emit(step);
            self.lref_set(&r);
            return Ok(());
        }
        self.emit(Op::ToNumeric);
        self.emit(Op::Dup);
        if r.depth() == 3 {
            // `super[k]++`: guarda o valor antigo num registrador.
            let tmp = self.alloc_reg();
            self.emit(Op::SetReg(tmp));
            self.emit(step);
            self.lref_set(&r);
            self.emit(Op::Pop);
            self.emit(Op::GetReg(tmp));
            return Ok(());
        }
        match r.depth() {
            0 => {}
            1 => {
                self.emit(Op::Rot3);
            }
            _ => {
                self.emit(Op::Rot4);
            }
        }
        self.emit(step);
        self.lref_set(&r);
        self.emit(Op::Pop);
        Ok(())
    }

    fn expr(&mut self, e: &Expr) -> CResult<()> {
        self.at(e.pos);
        match &e.kind {
            ExprKind::Ident(n) => self.load_name(n),
            ExprKind::This => {
                self.emit_this();
            }
            ExprKind::Super => return err(e.pos, "'super' keyword unexpected here"),
            ExprKind::Num(n) => self.push_num(*n),
            ExprKind::BigInt(b) => {
                let i = self.str_const(b);
                self.emit(Op::BigInt(i));
            }
            ExprKind::Str(s) => {
                let i = self.units_const(s);
                self.emit(Op::Str(i));
            }
            ExprKind::Bool(b) => {
                self.emit(if *b { Op::True } else { Op::False });
            }
            ExprKind::Null => {
                self.emit(Op::Null);
            }
            ExprKind::Regex { pattern, flags } => {
                let pattern = self.heap.intern_pinned(pattern);
                let flags = self.heap.intern_pinned(flags);
                self.regexps.push(RegExpLit {
                    pattern,
                    flags,
                    prog: std::cell::OnceCell::new(),
                });
                self.emit(Op::RegExp((self.regexps.len() - 1) as u32));
            }
            ExprKind::Template(t) => {
                let first = t.quasis[0].0.clone().unwrap_or_else(|| Arc::from(&[][..]));
                let i = self.units_const(&first);
                self.emit(Op::Str(i));
                for (k, x) in t.exprs.iter().enumerate() {
                    self.expr(x)?;
                    self.emit(Op::ToStr);
                    self.emit(Op::Add);
                    if let Some((Some(q), _)) = t.quasis.get(k + 1) {
                        if !q.is_empty() {
                            let i = self.units_const(q);
                            self.emit(Op::Str(i));
                            self.emit(Op::Add);
                        }
                    }
                }
            }
            ExprKind::TaggedTemplate(tag, t) => {
                self.callee(tag)?;
                let cooked: Vec<Option<StrRef>> = t
                    .quasis
                    .iter()
                    .map(|(c, _)| c.as_ref().map(|c| self.heap.intern_units_pinned(c)))
                    .collect();
                let raw: Vec<StrRef> = t
                    .quasis
                    .iter()
                    .map(|(_, r)| self.heap.intern_pinned(r))
                    .collect();
                self.templates.push((cooked, raw));
                self.emit(Op::TemplateObject((self.templates.len() - 1) as u32));
                for x in &t.exprs {
                    self.expr(x)?;
                }
                self.at(e.pos);
                let pc = self.emit(Op::Call(t.exprs.len() as u32 + 1));
                self.record_call_name(pc, tag);
            }
            ExprKind::Array(items) => {
                self.emit(Op::NewArray(items.len() as u32));
                for it in items {
                    match it {
                        None => {
                            self.emit(Op::ArrayHole);
                        }
                        Some(ArrayElem::Expr(x)) => {
                            self.expr(x)?;
                            self.emit(Op::ArrayPush);
                        }
                        Some(ArrayElem::Spread(x)) => {
                            self.expr(x)?;
                            self.emit(Op::ArraySpread);
                        }
                    }
                }
            }
            ExprKind::Object(props) => self.object_lit(props)?,
            ExprKind::Function(f) | ExprKind::Arrow(f) => self.closure(f, None),
            ExprKind::Class(c) => self.class(c, None)?,
            ExprKind::Unary(op, x) => self.unary(*op, x, e.pos)?,
            ExprKind::Update {
                inc,
                prefix,
                target,
            } => self.update(e.pos, target, *inc, *prefix)?,
            ExprKind::Binary(op, a, b) => {
                self.expr(a)?;
                self.expr(b)?;
                self.at(e.pos);
                self.emit(Self::binop(*op));
            }
            ExprKind::Logical(op, a, b) => {
                self.expr(a)?;
                let j = self.emit(match op {
                    LogicalOp::And => Op::JumpIfFalseKeep(0),
                    LogicalOp::Or => Op::JumpIfTrueKeep(0),
                    LogicalOp::Nullish => Op::JumpIfNotNullishKeep(0),
                });
                self.expr(b)?;
                self.patch_here(j);
            }
            ExprKind::Assign { op, target, value } => self.assign(*op, target, value, e.pos)?,
            ExprKind::Cond(t, a, b) => {
                self.expr(t)?;
                let j = self.emit(Op::JumpIfFalse(0));
                self.expr(a)?;
                let j2 = self.emit(Op::Jump(0));
                self.patch_here(j);
                self.expr(b)?;
                self.patch_here(j2);
            }
            ExprKind::Call {
                callee,
                args,
                optional,
            } => {
                if matches!(callee.kind, ExprKind::Super) {
                    self.emit_ctor();
                    self.emit(Op::SuperParent);
                    let argc = self.args(args)?;
                    self.at(e.pos);
                    match argc {
                        Some(n) => self.emit(Op::SuperCall(n)),
                        None => self.emit(Op::SuperCallSpread),
                    };
                    self.sync_this();
                    self.emit(Op::SuperBind);
                    if let Some((h, slot)) = self.captured_this(scope::THIS_BINDING) {
                        self.emit(Op::This);
                        self.emit(Op::SetEnv(h, slot));
                    }
                    self.emit_ctor();
                    self.emit(Op::SuperFields);
                    return Ok(());
                }
                self.callee(callee)?;
                if *optional {
                    // `[f this]`: testa f.
                    self.emit(Op::Swap);
                    self.optional_check(2);
                    self.emit(Op::Swap);
                }
                let argc = self.args(args)?;
                self.at(e.pos);
                if let (Some(n), false) = (argc, *optional) {
                    if scope::is_direct_eval(callee) {
                        let scope = self.static_chain();
                        let var_global = !self.strict
                            && (self.mode == Mode::Script
                                || (self.mode == Mode::Eval && self.eval_var_global));
                        self.evals.push(EvalSite {
                            argc: n,
                            scope,
                            var_global,
                            derived_this: self.flags.is_derived_constructor
                                || self.flags.derived_this,
                        });
                        self.emit(Op::DirectEval((self.evals.len() - 1) as u32));
                    }
                }
                let pc = match argc {
                    Some(n) => self.emit(Op::Call(n)),
                    None => self.emit(Op::CallSpread),
                };
                self.record_call_name(pc, callee);
            }
            ExprKind::New { callee, args } => {
                self.expr(callee)?;
                self.emit(Op::Undef);
                let argc = self.args(args)?;
                self.at(e.pos);
                let pc = match argc {
                    Some(n) => self.emit(Op::New(n)),
                    None => self.emit(Op::NewSpread),
                };
                self.record_call_name(pc, callee);
            }
            ExprKind::Member {
                obj,
                prop,
                optional,
            } => {
                if matches!(obj.kind, ExprKind::Super) {
                    self.emit(Op::LoadHome);
                    self.emit_this();
                    match prop {
                        MemberProp::Name(n) => {
                            let s = self.site(n);
                            self.emit(Op::GetSuper(s));
                        }
                        MemberProp::Computed(k) => {
                            self.expr(k)?;
                            self.emit(Op::ToPropertyKey);
                            self.emit(Op::GetSuperElem);
                        }
                        MemberProp::Private(_) => return err(e.pos, "Unexpected private field"),
                    }
                    return Ok(());
                }
                self.expr(obj)?;
                if *optional {
                    self.optional_check(1);
                }
                self.at(e.pos);
                match prop {
                    MemberProp::Name(n) => {
                        let s = self.site(n);
                        self.emit(Op::GetProp(s));
                    }
                    MemberProp::Computed(k) => {
                        self.expr(k)?;
                        self.at(e.pos);
                        self.emit(Op::GetElem);
                    }
                    MemberProp::Private(n) => {
                        self.load_name(&private_name(n));
                        self.emit(Op::GetPrivate);
                    }
                }
            }
            ExprKind::OptionalChain(x) => {
                self.chain_exits.push(Vec::new());
                let r = self.expr(x);
                let exits = self.chain_exits.pop().unwrap_or_default();
                r?;
                for j in exits {
                    self.patch_here(j);
                }
            }
            ExprKind::Seq(list) => {
                for (i, x) in list.iter().enumerate() {
                    if i + 1 < list.len() {
                        self.expr_discard(x)?;
                    } else {
                        self.expr(x)?;
                    }
                }
            }
            ExprKind::Yield { arg, delegate } => {
                match arg {
                    Some(a) => self.expr(a)?,
                    None => {
                        self.emit(Op::Undef);
                    }
                }
                self.at(e.pos);
                if *delegate {
                    self.yield_delegate()?;
                } else {
                    self.yield_value();
                }
            }
            ExprKind::Await(a) => {
                self.expr(a)?;
                self.at(e.pos);
                self.emit(Op::Await);
            }
            ExprKind::NewTarget => {
                self.emit(Op::NewTarget);
            }
            ExprKind::ImportMeta => {
                self.emit(Op::ImportMeta);
            }
            ExprKind::DynamicImport(a, b) => {
                self.expr(a)?;
                if let Some(b) = b {
                    self.expr(b)?;
                    self.emit(Op::Pop);
                }
                self.at(e.pos);
                self.emit(Op::DynamicImport);
            }
            ExprKind::PrivateIn(n, x) => {
                self.load_name(&private_name(n));
                self.expr(x)?;
                self.emit(Op::HasPrivate);
            }
            ExprKind::Paren(x) => self.expr(x)?,
            ExprKind::ArrowParams(_) => {
                return err(e.pos, "Malformed arrow function parameter list")
            }
        }
        Ok(())
    }

    /// `yield v` (v no topo). Retomado com `next(x)`, salta para depois com
    /// `x` na pilha; com `return(x)`, cai na sequência de retorno.
    fn yield_value(&mut self) {
        let is_async = self.flags.is_async;
        if is_async {
            self.emit(Op::Await);
        }
        let j = self.emit(Op::Yield(0));
        if is_async {
            self.emit(Op::Await);
        }
        self.emit_return();
        let h = self.here();
        self.ops[j] = Op::Yield(h as u32);
    }

    /// `yield* iterável` (iterável no topo).
    fn yield_delegate(&mut self) -> CResult<()> {
        let is_async = self.flags.is_async;
        let r = self.alloc_reg();
        self.alloc_reg();
        self.alloc_reg();
        self.emit(if is_async {
            Op::GetAsyncIterator
        } else {
            Op::GetIterator
        });
        self.emit(Op::SetReg(r + 1));
        self.emit(Op::SetReg(r));
        self.emit(Op::Int(0));
        self.emit(Op::SetReg(r + 2));
        self.emit(Op::Undef);
        self.here();
        if is_async {
            self.emit(Op::AsyncDelegateCall(r));
            self.emit(Op::Await);
            self.emit(Op::AsyncDelegateStep(r));
        } else {
            self.emit(Op::YieldDelegate(r));
        }
        let j = self.emit(Op::Jump(0));
        self.here();
        self.emit_return();
        self.patch_here(j);
        Ok(())
    }

    fn unary(&mut self, op: UnaryOp, x: &Expr, pos: u32) -> CResult<()> {
        match op {
            UnaryOp::Typeof => {
                if let ExprKind::Ident(n) = &x.unparen().kind {
                    let with = self.with_begin(n);
                    if let Resolved::Global = self.resolve(n) {
                        let s = self.site(n);
                        self.emit(Op::TypeofGlobal(s));
                    } else {
                        self.load_name_static(n);
                        self.emit(Op::Typeof);
                    }
                    if let Some((refs, site)) = with {
                        let j = self.with_object_path(refs);
                        self.emit(Op::GetProp(site));
                        self.emit(Op::Typeof);
                        self.patch_here(j);
                    }
                    return Ok(());
                }
                self.expr(x)?;
                self.emit(Op::Typeof);
            }
            UnaryOp::Void => {
                self.expr(x)?;
                self.emit(Op::Pop);
                self.emit(Op::Undef);
            }
            UnaryOp::Delete => {
                let ux = x.unparen();
                match &ux.kind {
                    ExprKind::Member { obj, prop, .. } if !matches!(obj.kind, ExprKind::Super) => {
                        self.expr(obj)?;
                        self.at(pos);
                        match prop {
                            MemberProp::Name(n) => {
                                let s = self.site(n);
                                self.emit(Op::DeleteProp(s));
                            }
                            MemberProp::Computed(k) => {
                                self.expr(k)?;
                                self.emit(Op::DeleteElem);
                            }
                            MemberProp::Private(_) => {
                                return err(pos, "Private fields can not be deleted")
                            }
                        }
                    }
                    ExprKind::Ident(n) => {
                        let with = self.with_begin(n);
                        if let Resolved::Global = self.resolve(n) {
                            let s = self.site(n);
                            self.emit(Op::DeleteGlobal(s));
                        } else {
                            self.emit(Op::False);
                        }
                        if let Some((refs, site)) = with {
                            let j = self.with_object_path(refs);
                            self.emit(Op::DeleteProp(site));
                            self.patch_here(j);
                        }
                    }
                    ExprKind::OptionalChain(inner) => {
                        // `delete a?.b`: apaga a última propriedade da
                        // cadeia; se a cadeia parar num null/undefined, dá
                        // `true` sem apagar nada.
                        self.chain_exits.push(Vec::new());
                        let r = self.delete_in_chain(inner, pos);
                        let exits = self.chain_exits.pop().unwrap_or_default();
                        r?;
                        let end = self.emit(Op::Jump(0));
                        for j in exits {
                            self.patch_here(j);
                        }
                        self.emit(Op::Pop);
                        self.emit(Op::True);
                        self.patch_here(end);
                    }
                    _ => {
                        self.expr(x)?;
                        self.emit(Op::Pop);
                        self.emit(Op::True);
                    }
                }
            }
            _ => {
                self.expr(x)?;
                self.at(pos);
                self.emit(match op {
                    UnaryOp::Neg => Op::Neg,
                    UnaryOp::Plus => Op::Plus,
                    UnaryOp::Not => Op::Not,
                    UnaryOp::BitNot => Op::BitNot,
                    _ => unreachable!(),
                });
            }
        }
        Ok(())
    }

    fn assign(&mut self, op: AssignOp, target: &Pattern, value: &Expr, pos: u32) -> CResult<()> {
        match op {
            AssignOp::Assign => match target {
                Pattern::Ident(n, _) => {
                    self.expr_named(value, n)?;
                    self.emit(Op::Dup);
                    self.at(pos);
                    self.store_name(n, false);
                }
                Pattern::Expr(t) => {
                    let r = self.lref(t)?;
                    self.expr(value)?;
                    self.at(pos);
                    self.lref_set(&r);
                }
                p => {
                    self.expr(value)?;
                    self.emit(Op::Dup);
                    self.bind_pattern(p, false)?;
                }
            },
            AssignOp::Op(b) => {
                let r = self.lref_pattern(target, pos)?;
                self.lref_get(&r);
                self.expr(value)?;
                self.at(pos);
                self.emit(Self::binop(b));
                self.lref_set(&r);
            }
            AssignOp::Logical(l) => {
                let r = self.lref_pattern(target, pos)?;
                self.lref_get(&r);
                let j = self.emit(match l {
                    LogicalOp::And => Op::JumpIfFalseKeep(0),
                    LogicalOp::Or => Op::JumpIfTrueKeep(0),
                    LogicalOp::Nullish => Op::JumpIfNotNullishKeep(0),
                });
                match &r {
                    LRef::Name(n) => {
                        let n = n.clone();
                        self.expr_named(value, &n)?
                    }
                    _ => self.expr(value)?,
                }
                self.lref_set(&r);
                let jend = self.emit(Op::Jump(0));
                self.patch_here(j);
                self.drop_base(r.depth());
                self.patch_here(jend);
            }
        }
        Ok(())
    }

    /// Referência para o alvo simples de uma atribuição composta.
    fn lref_pattern(&mut self, target: &Pattern, pos: u32) -> CResult<LRef> {
        match target {
            Pattern::Ident(n, _) => Ok(LRef::Name(n.clone())),
            Pattern::Expr(e) => self.lref(e),
            _ => err(pos, "Invalid left-hand side in assignment"),
        }
    }

    fn object_lit(&mut self, props: &[ObjProp]) -> CResult<()> {
        self.emit(Op::NewObject);
        for p in props {
            match p {
                ObjProp::KeyValue(PropKey::Computed(k), v) => {
                    self.expr(k)?;
                    self.emit(Op::ToPropertyKey);
                    self.expr(v)?;
                    self.emit(Op::DefineFieldComputed);
                }
                ObjProp::KeyValue(k, v) => {
                    let name = match k {
                        PropKey::BigInt(b) => b.to_string(),
                        k => prop_key_static(k).unwrap_or_default(),
                    };
                    let is_proto =
                        name == "__proto__" && matches!(k, PropKey::Name(_) | PropKey::Str(_));
                    if is_proto {
                        self.expr(v)?;
                        self.emit(Op::SetProtoLit);
                        continue;
                    }
                    let a = Atom::from(name.as_str());
                    self.expr_named(v, &a)?;
                    let s = self.site(&name);
                    self.emit(Op::DefineField(s));
                }
                ObjProp::Shorthand(n, pos) => {
                    self.at(*pos);
                    self.load_name(n);
                    let s = self.site(n);
                    self.emit(Op::DefineField(s));
                }
                ObjProp::CoverInit(_, _, pos) => {
                    return err(*pos, "Invalid shorthand property initializer")
                }
                ObjProp::Method(k, kind, f) => {
                    let flags = METHOD_ENUMERABLE
                        | match kind {
                            MethodKind::Method => 0,
                            MethodKind::Get => METHOD_GETTER,
                            MethodKind::Set => METHOD_SETTER,
                        };
                    match k {
                        PropKey::Computed(x) => {
                            self.expr(x)?;
                            self.emit(Op::ToPropertyKey);
                            self.closure(f, None);
                            self.emit(Op::DefineMethodComputed(flags));
                        }
                        k => {
                            let name = prop_key_static(k).unwrap_or_default();
                            let a = Atom::from(name.as_str());
                            self.closure(f, Some(&a));
                            let s = self.site(&name);
                            self.emit(Op::DefineMethod(s, flags));
                        }
                    }
                }
                ObjProp::Spread(x) => {
                    self.expr(x)?;
                    self.emit(Op::CopyProps);
                }
            }
        }
        Ok(())
    }
}

/// Construtor sintético: `constructor(...args) { super(...args) }` em
/// classes derivadas, ou vazio.
fn synth_ctor(c: &Class, name: &Atom) -> Arc<Function> {
    let derived = c.superclass.is_some();
    let args = Atom::from("args");
    let body = if derived {
        vec![Stmt {
            pos: c.start,
            kind: StmtKind::Expr(Box::new(Expr::new(
                c.start,
                ExprKind::Call {
                    callee: Box::new(Expr::new(c.start, ExprKind::Super)),
                    args: vec![ArrayElem::Spread(Expr::new(
                        c.start,
                        ExprKind::Ident(args.clone()),
                    ))],
                    optional: false,
                },
            ))),
        }]
    } else {
        Vec::new()
    };
    Arc::new(Function {
        name: Some(name.clone()),
        params: Vec::new(),
        rest: if derived {
            Some(Pattern::Ident(args, c.start))
        } else {
            None
        },
        body: FnBody::Block(body),
        flags: FnFlags {
            is_method: true,
            is_constructor: true,
            is_derived_constructor: derived,
            strict: true,
            simple_params: !derived,
            ..Default::default()
        },
        start: c.start,
        end: c.end,
    })
}

/// `true` literal (`while (true)`, `for (;;)` com teste constante).
fn is_true_literal(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Bool(true))
}
