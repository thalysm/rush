//! Análise de escopo: descobre quais variáveis de uma função são capturadas
//! por funções internas (essas vão para ambientes no heap; as demais ficam
//! em registradores do frame).
//!
//! A análise percorre a função inteira, inclusive as funções internas (só
//! para ver os nomes livres delas). Funções internas são compiladas depois,
//! sob demanda, e repetem a análise do próprio corpo.
//!
//! Os escopos são identificados pelo endereço do nó da AST (estável, pois a
//! AST é imutável e fica viva num `Arc` enquanto houver código que a use).

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::lexer::{Atom, FastBuild};

/// Chave do escopo de função da função analisada.
pub(crate) const FN_SCOPE: usize = 1;

pub(crate) const TAG_BLOCK: usize = 0;
pub(crate) const TAG_LOOP: usize = 1;
pub(crate) const TAG_CLASS: usize = 2;
pub(crate) const TAG_CATCH: usize = 3;

/// Ligação interna com o `this` de um construtor derivado (só existe quando
/// alguma arrow ou `eval` dele a captura).
pub(crate) const THIS_BINDING: &str = "%this";
/// Ligação interna com a própria função do construtor derivado (`super()` em
/// arrows parte dela).
pub(crate) const CTOR_BINDING: &str = "%ctor";

/// Identidade de um escopo: endereço do nó + etiqueta.
pub(crate) fn scope_key<T>(node: &T, tag: usize) -> usize {
    (node as *const T as usize)
        .wrapping_mul(4)
        .wrapping_add(tag)
        | 2usize.pow(62)
}

#[derive(Default)]
pub(crate) struct Analysis {
    /// (escopo, nome) capturados por alguma função interna.
    pub(crate) captured: HashSet<(usize, Atom), FastBuild>,
    /// A função usa o objeto `arguments` (direto ou por arrows internas).
    pub(crate) uses_arguments: bool,
    /// Depurador ligado: toda variável vai para um ambiente, onde o painel a
    /// acha pelo nome.
    pub(crate) all: bool,
}

impl Analysis {
    pub(crate) fn is_captured(&self, key: usize, name: &Atom) -> bool {
        self.all || self.captured.contains(&(key, name.clone()))
    }
}

/// Tipo de declaração léxica.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LexKind {
    Let,
    Const,
    Class,
    /// Função declarada num bloco (escopo de bloco, já inicializada).
    Func,
}

// ------------------------------------------------- coleta de declarações

pub(crate) fn pattern_names(p: &Pattern, out: &mut Vec<Atom>) {
    match p {
        Pattern::Ident(n, _) => out.push(n.clone()),
        Pattern::Object { props, rest } => {
            for pp in props {
                pattern_names(&pp.value, out);
            }
            if let Some(r) = rest {
                pattern_names(r, out);
            }
        }
        Pattern::Array { elems, rest } => {
            for e in elems.iter().flatten() {
                pattern_names(e, out);
            }
            if let Some(r) = rest {
                pattern_names(r, out);
            }
        }
        Pattern::Default(p, _) => pattern_names(p, out),
        Pattern::Expr(_) => {}
    }
}

/// Desembrulha `export` e rótulos para achar a declaração.
pub(crate) fn unwrap_decl(s: &Stmt) -> &Stmt {
    match &s.kind {
        StmtKind::Export(ExportDecl::Decl(d)) | StmtKind::Export(ExportDecl::DefaultDecl(d)) => {
            unwrap_decl(d)
        }
        StmtKind::Labeled(_, b) if matches!(b.kind, StmtKind::Func(_)) => b,
        _ => s,
    }
}

/// Nomes `var` içados (sem entrar em funções). Em modo não estrito, funções
/// declaradas em blocos também criam um `var` (Anexo B).
pub(crate) fn var_names(stmts: &[Stmt], strict: bool, out: &mut Vec<Atom>) {
    for s in stmts {
        var_names_stmt(s, strict, out, true);
    }
}

fn var_names_stmt(s: &Stmt, strict: bool, out: &mut Vec<Atom>, top: bool) {
    match &s.kind {
        StmtKind::Var(d) if d.kind == VarKind::Var => {
            for decl in &d.decls {
                pattern_names(&decl.target, out);
            }
        }
        StmtKind::Func(f) if !top && !strict => {
            if let Some(n) = &f.name {
                out.push(n.clone());
            }
        }
        StmtKind::Block(b) => {
            for s in b {
                var_names_stmt(s, strict, out, false);
            }
        }
        StmtKind::If(_, a, b) => {
            var_names_stmt(a, strict, out, false);
            if let Some(b) = b {
                var_names_stmt(b, strict, out, false);
            }
        }
        StmtKind::For { init, body, .. } => {
            if let Some(ForInit::Var(d)) = init {
                if d.kind == VarKind::Var {
                    for decl in &d.decls {
                        pattern_names(&decl.target, out);
                    }
                }
            }
            var_names_stmt(body, strict, out, false);
        }
        StmtKind::ForIn { left, body, .. } | StmtKind::ForOf { left, body, .. } => {
            if let ForHead::Var(VarKind::Var, p) = left {
                pattern_names(p, out);
            }
            var_names_stmt(body, strict, out, false);
        }
        StmtKind::While(_, b) | StmtKind::DoWhile(b, _) | StmtKind::With(_, b) => {
            var_names_stmt(b, strict, out, false)
        }
        StmtKind::Labeled(_, b) => var_names_stmt(b, strict, out, top),
        StmtKind::Try {
            block,
            handler,
            finalizer,
            ..
        } => {
            for s in block {
                var_names_stmt(s, strict, out, false);
            }
            for s in handler.iter().flatten() {
                var_names_stmt(s, strict, out, false);
            }
            for s in finalizer.iter().flatten() {
                var_names_stmt(s, strict, out, false);
            }
        }
        StmtKind::Switch(_, cases) => {
            for c in cases {
                for s in &c.body {
                    var_names_stmt(s, strict, out, false);
                }
            }
        }
        StmtKind::Export(ExportDecl::Decl(d)) => var_names_stmt(d, strict, out, top),
        _ => {}
    }
}

/// Declarações léxicas diretas de uma lista. `fn_top`: lista do topo de uma
/// função (lá funções são como `var`, não léxicas).
pub(crate) fn lexical_decls(stmts: &[Stmt], fn_top: bool, out: &mut Vec<(Atom, LexKind)>) {
    for s in stmts {
        let s = unwrap_decl(s);
        match &s.kind {
            StmtKind::Var(d) if d.kind != VarKind::Var => {
                let k = if d.kind == VarKind::Let {
                    LexKind::Let
                } else {
                    LexKind::Const
                };
                let mut names = Vec::new();
                for decl in &d.decls {
                    pattern_names(&decl.target, &mut names);
                }
                out.extend(names.into_iter().map(|n| (n, k)));
            }
            StmtKind::Class(c) => {
                if let Some(n) = &c.name {
                    out.push((n.clone(), LexKind::Class));
                }
            }
            StmtKind::Func(f) if !fn_top => {
                if let Some(n) = &f.name {
                    out.push((n.clone(), LexKind::Func));
                }
            }
            StmtKind::Import(d) => {
                if let Some(n) = &d.default {
                    out.push((n.clone(), LexKind::Const));
                }
                if let Some(n) = &d.namespace {
                    out.push((n.clone(), LexKind::Const));
                }
                for (_, l) in &d.named {
                    out.push((l.clone(), LexKind::Const));
                }
            }
            _ => {}
        }
    }
}

/// Funções declaradas diretamente na lista (para criar na entrada do escopo).
pub(crate) fn fn_decls(stmts: &[Stmt]) -> Vec<&std::sync::Arc<Function>> {
    let mut v = Vec::new();
    for s in stmts {
        if let StmtKind::Func(f) = &unwrap_decl(s).kind {
            v.push(f);
        }
    }
    v
}

pub(crate) fn case_stmts(cases: &[Case]) -> Vec<&Stmt> {
    cases.iter().flat_map(|c| c.body.iter()).collect()
}

pub(crate) fn lexical_decls_refs(stmts: &[&Stmt], out: &mut Vec<(Atom, LexKind)>) {
    for s in stmts {
        lexical_decls(std::slice::from_ref(*s), false, out);
    }
}

// --------------------------------------------------------------- resolvedor

struct RScope {
    key: usize,
    level: u32,
    names: HashSet<Atom, FastBuild>,
    implicit_args: bool,
}

struct Resolver {
    scopes: Vec<RScope>,
    level: u32,
    out: Analysis,
    strict: bool,
    /// A função corrente é uma arrow com o `this` de um construtor derivado.
    derived_arrow: bool,
}

/// Analisa a função `f` (ou o programa, se `body` for de script/módulo).
pub(crate) fn analyze_function(f: &Function) -> Analysis {
    let mut r = Resolver {
        scopes: Vec::new(),
        level: 0,
        out: Analysis::default(),
        strict: f.flags.strict,
        derived_arrow: false,
    };
    r.function_body(f, FN_SCOPE);
    r.out
}

/// Analisa o topo de um script (`module = false`) ou módulo.
pub(crate) fn analyze_program(body: &[Stmt], module: bool, strict: bool) -> Analysis {
    let mut r = Resolver {
        scopes: Vec::new(),
        level: 0,
        out: Analysis::default(),
        strict,
        derived_arrow: false,
    };
    let mut names = HashSet::default();
    if module {
        let mut v = Vec::new();
        var_names(body, strict, &mut v);
        let mut lx = Vec::new();
        lexical_decls(body, true, &mut lx);
        names.extend(v);
        names.extend(lx.into_iter().map(|(n, _)| n));
        for f in fn_decls(body) {
            if let Some(n) = &f.name {
                names.insert(n.clone());
            }
        }
    }
    r.scopes.push(RScope {
        key: FN_SCOPE,
        level: 0,
        names,
        implicit_args: false,
    });
    r.stmts(body);
    r.pop();
    r.out
}

impl Resolver {
    fn push(&mut self, key: usize, names: impl IntoIterator<Item = Atom>) {
        self.scopes.push(RScope {
            key,
            level: self.level,
            names: names.into_iter().collect(),
            implicit_args: false,
        });
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn reference(&mut self, name: &Atom) {
        for s in self.scopes.iter().rev() {
            if s.names.contains(name) {
                if s.level == 0 {
                    if s.level < self.level {
                        self.out.captured.insert((s.key, name.clone()));
                    }
                    if s.implicit_args && &**name == "arguments" {
                        self.out.uses_arguments = true;
                    }
                }
                return;
            }
        }
    }

    /// `eval` direto: o código avaliado pode ler qualquer nome visível, então
    /// todas as ligações dos escopos da função analisada vão para ambientes
    /// (e o objeto `arguments` passa a existir).
    fn eval_capture(&mut self) {
        for s in &self.scopes {
            if s.level != 0 {
                continue;
            }
            for n in &s.names {
                self.out.captured.insert((s.key, n.clone()));
            }
            if s.implicit_args {
                self.out.uses_arguments = true;
            }
        }
    }

    /// Declarações do escopo de função.
    fn function_body(&mut self, f: &Function, key: usize) {
        let saved_strict = self.strict;
        self.strict = f.flags.strict;
        let mut names: Vec<Atom> = Vec::new();
        for p in &f.params {
            pattern_names(p, &mut names);
        }
        if let Some(r) = &f.rest {
            pattern_names(r, &mut names);
        }
        let n_params = names.len();
        let mut lexical_or_fn = Vec::new();
        if let FnBody::Block(body) = &f.body {
            var_names(body, f.flags.strict, &mut names);
            let mut lx = Vec::new();
            lexical_decls(body, true, &mut lx);
            for (n, _) in lx {
                lexical_or_fn.push(n.clone());
                names.push(n);
            }
            for fd in fn_decls(body) {
                if let Some(n) = &fd.name {
                    lexical_or_fn.push(n.clone());
                    names.push(n.clone());
                }
            }
        }
        let mut implicit_args = false;
        if !f.flags.is_arrow {
            let declared = names[..n_params].iter().any(|n| &**n == "arguments")
                || lexical_or_fn.iter().any(|n| &**n == "arguments");
            if !declared {
                names.push(Atom::from("arguments"));
                implicit_args = true;
            }
        }
        if f.flags.named_expr {
            if let Some(n) = &f.name {
                if !names.contains(n) {
                    names.push(n.clone());
                }
            }
        }
        if f.flags.is_derived_constructor {
            names.push(Atom::from(THIS_BINDING));
            names.push(Atom::from(CTOR_BINDING));
        }
        let saved_derived = std::mem::replace(
            &mut self.derived_arrow,
            f.flags.is_arrow && f.flags.derived_this,
        );
        self.push(key, names);
        if let Some(s) = self.scopes.last_mut() {
            s.implicit_args = implicit_args;
        }
        for p in &f.params {
            self.pattern(p);
        }
        if let Some(r) = &f.rest {
            self.pattern(r);
        }
        match &f.body {
            FnBody::Block(b) => self.stmts(b),
            FnBody::Expr(e) => self.expr(e),
        }
        self.pop();
        self.derived_arrow = saved_derived;
        self.strict = saved_strict;
    }

    /// Uso de `this` (ou `super`): numa arrow de construtor derivado, captura
    /// a ligação viva do construtor.
    fn this_reference(&mut self) {
        if self.derived_arrow {
            self.reference(&Atom::from(THIS_BINDING));
            self.reference(&Atom::from(CTOR_BINDING));
        }
    }

    fn nested_function(&mut self, f: &Function) {
        self.level += 1;
        // A chave de escopos internos não importa (não são registrados).
        self.function_body(f, scope_key(f, TAG_BLOCK));
        self.level -= 1;
    }

    fn stmts(&mut self, list: &[Stmt]) {
        for s in list {
            self.stmt(s);
        }
    }

    fn block_scope(&mut self, key: usize, list: &[Stmt]) {
        let mut lx = Vec::new();
        lexical_decls(list, false, &mut lx);
        self.push(key, lx.into_iter().map(|(n, _)| n));
        self.stmts(list);
        self.pop();
    }

    fn var_decl(&mut self, d: &VarDecl) {
        for decl in &d.decls {
            self.pattern(&decl.target);
            if let Some(e) = &decl.init {
                self.expr(e);
            }
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Expr(e) | StmtKind::Throw(e) => self.expr(e),
            StmtKind::Var(d) => self.var_decl(d),
            StmtKind::Func(f) => self.nested_function(f),
            StmtKind::Class(c) => self.class(c),
            StmtKind::Block(b) => self.block_scope(scope_key(s, TAG_BLOCK), b),
            StmtKind::Empty | StmtKind::Debugger => {}
            StmtKind::If(t, a, b) => {
                self.expr(t);
                self.stmt(a);
                if let Some(b) = b {
                    self.stmt(b);
                }
            }
            StmtKind::For {
                init,
                test,
                update,
                body,
            } => {
                let mut names = Vec::new();
                if let Some(ForInit::Var(d)) = init {
                    if d.kind != VarKind::Var {
                        for decl in &d.decls {
                            pattern_names(&decl.target, &mut names);
                        }
                    }
                }
                self.push(scope_key(s, TAG_LOOP), names);
                match init {
                    Some(ForInit::Var(d)) => self.var_decl(d),
                    Some(ForInit::Expr(e)) => self.expr(e),
                    None => {}
                }
                if let Some(t) = test {
                    self.expr(t);
                }
                if let Some(u) = update {
                    self.expr(u);
                }
                self.stmt(body);
                self.pop();
            }
            StmtKind::ForIn { left, right, body }
            | StmtKind::ForOf {
                left, right, body, ..
            } => {
                let mut names = Vec::new();
                if let ForHead::Var(k, p) = left {
                    if *k != VarKind::Var {
                        pattern_names(p, &mut names);
                    }
                }
                self.push(scope_key(s, TAG_LOOP), names);
                self.expr(right);
                match left {
                    ForHead::Var(_, p) | ForHead::Pattern(p) => self.pattern(p),
                }
                self.stmt(body);
                self.pop();
            }
            StmtKind::While(t, b) | StmtKind::DoWhile(b, t) => {
                self.expr(t);
                self.stmt(b);
            }
            StmtKind::Return(e) => {
                if let Some(e) = e {
                    self.expr(e);
                }
            }
            StmtKind::Break(_) | StmtKind::Continue(_) => {}
            StmtKind::Try {
                block,
                param,
                handler,
                finalizer,
            } => {
                self.block_scope(scope_key(block, TAG_BLOCK), block);
                if let Some(h) = handler {
                    let mut names = Vec::new();
                    if let Some(p) = param {
                        pattern_names(p, &mut names);
                    }
                    let mut lx = Vec::new();
                    lexical_decls(h, false, &mut lx);
                    names.extend(lx.into_iter().map(|(n, _)| n));
                    self.push(scope_key(h, TAG_CATCH), names);
                    if let Some(p) = param {
                        self.pattern(p);
                    }
                    self.stmts(h);
                    self.pop();
                }
                if let Some(f) = finalizer {
                    self.block_scope(scope_key(f, TAG_BLOCK), f);
                }
            }
            StmtKind::Switch(d, cases) => {
                self.expr(d);
                let mut lx = Vec::new();
                lexical_decls_refs(&case_stmts(cases), &mut lx);
                self.push(scope_key(s, TAG_BLOCK), lx.into_iter().map(|(n, _)| n));
                for c in cases {
                    if let Some(t) = &c.test {
                        self.expr(t);
                    }
                    self.stmts(&c.body);
                }
                self.pop();
            }
            StmtKind::Labeled(_, b) => self.stmt(b),
            StmtKind::With(o, b) => {
                self.expr(o);
                self.stmt(b);
            }
            StmtKind::Import(_) => {}
            StmtKind::Export(d) => match d {
                ExportDecl::Named { specs, source } => {
                    if source.is_none() {
                        for (l, _) in specs {
                            self.reference(l);
                        }
                    }
                }
                ExportDecl::All { .. } => {}
                ExportDecl::Decl(s) | ExportDecl::DefaultDecl(s) => self.stmt(s),
                ExportDecl::Default(e) => self.expr(e),
            },
        }
    }

    fn class(&mut self, c: &std::sync::Arc<Class>) {
        let mut names = Vec::new();
        if let Some(n) = &c.name {
            names.push(n.clone());
        }
        for m in &c.members {
            if let PropKey::Private(n) = &m.key {
                names.push(private_name(n));
            }
        }
        self.push(scope_key(&**c, TAG_CLASS), names);
        if let Some(s) = &c.superclass {
            self.expr(s);
        }
        if let Some(f) = &c.constructor {
            self.nested_function(f);
        }
        for m in &c.members {
            self.prop_key(&m.key);
            match &m.kind {
                ClassMemberKind::Method(_, f) | ClassMemberKind::StaticBlock(f) => {
                    self.nested_function(f)
                }
                ClassMemberKind::Field(Some(f)) | ClassMemberKind::Accessor(Some(f)) => {
                    self.nested_function(f)
                }
                _ => {}
            }
        }
        self.pop();
    }

    fn prop_key(&mut self, k: &PropKey) {
        if let PropKey::Computed(e) = k {
            self.expr(e);
        }
    }

    fn pattern(&mut self, p: &Pattern) {
        match p {
            Pattern::Ident(n, _) => self.reference(n),
            Pattern::Object { props, rest } => {
                for pp in props {
                    self.prop_key(&pp.key);
                    self.pattern(&pp.value);
                }
                if let Some(r) = rest {
                    self.pattern(r);
                }
            }
            Pattern::Array { elems, rest } => {
                for e in elems.iter().flatten() {
                    self.pattern(e);
                }
                if let Some(r) = rest {
                    self.pattern(r);
                }
            }
            Pattern::Default(p, d) => {
                self.pattern(p);
                self.expr(d);
            }
            Pattern::Expr(e) => self.expr(e),
        }
    }

    fn args(&mut self, args: &[ArrayElem]) {
        for a in args {
            match a {
                ArrayElem::Expr(e) | ArrayElem::Spread(e) => self.expr(e),
            }
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Ident(n) => self.reference(n),
            ExprKind::This | ExprKind::Super => self.this_reference(),
            ExprKind::Num(_)
            | ExprKind::BigInt(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::Regex { .. }
            | ExprKind::NewTarget
            | ExprKind::ImportMeta => {}
            ExprKind::Template(t) => {
                for x in &t.exprs {
                    self.expr(x);
                }
            }
            ExprKind::TaggedTemplate(tag, t) => {
                self.expr(tag);
                for x in &t.exprs {
                    self.expr(x);
                }
            }
            ExprKind::Array(items) => {
                for it in items.iter().flatten() {
                    match it {
                        ArrayElem::Expr(e) | ArrayElem::Spread(e) => self.expr(e),
                    }
                }
            }
            ExprKind::Object(props) => {
                for p in props {
                    match p {
                        ObjProp::KeyValue(k, v) => {
                            self.prop_key(k);
                            self.expr(v);
                        }
                        ObjProp::Shorthand(n, _) => self.reference(n),
                        ObjProp::CoverInit(n, d, _) => {
                            self.reference(n);
                            self.expr(d);
                        }
                        ObjProp::Method(k, _, f) => {
                            self.prop_key(k);
                            self.nested_function(f);
                        }
                        ObjProp::Spread(e) => self.expr(e),
                    }
                }
            }
            ExprKind::Function(f) | ExprKind::Arrow(f) => self.nested_function(f),
            ExprKind::Class(c) => self.class(c),
            ExprKind::Unary(_, x)
            | ExprKind::Await(x)
            | ExprKind::OptionalChain(x)
            | ExprKind::Paren(x) => self.expr(x),
            ExprKind::Update { target, .. } => self.expr(target),
            ExprKind::Binary(_, a, b) | ExprKind::Logical(_, a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Assign { target, value, .. } => {
                self.pattern(target);
                self.expr(value);
            }
            ExprKind::Cond(a, b, c) => {
                self.expr(a);
                self.expr(b);
                self.expr(c);
            }
            ExprKind::Call { callee, args, .. } => {
                if is_direct_eval(callee) {
                    self.eval_capture();
                }
                self.expr(callee);
                self.args(args);
            }
            ExprKind::New { callee, args } => {
                self.expr(callee);
                self.args(args);
            }
            ExprKind::Member { obj, prop, .. } => {
                self.expr(obj);
                match prop {
                    MemberProp::Computed(k) => self.expr(k),
                    MemberProp::Private(n) => self.reference(&private_name(n)),
                    MemberProp::Name(_) => {}
                }
            }
            ExprKind::Seq(list) => {
                for x in list {
                    self.expr(x);
                }
            }
            ExprKind::Yield { arg, .. } => {
                if let Some(a) = arg {
                    self.expr(a);
                }
            }
            ExprKind::DynamicImport(a, b) => {
                self.expr(a);
                if let Some(b) = b {
                    self.expr(b);
                }
            }
            ExprKind::PrivateIn(n, x) => {
                self.reference(&private_name(n));
                self.expr(x);
            }
            ExprKind::ArrowParams(items) => self.args(items),
        }
    }
}

/// Chamada `eval(...)` (ou `(eval)(...)`) que pode ser um `eval` direto.
pub(crate) fn is_direct_eval(callee: &Expr) -> bool {
    matches!(&callee.unparen().kind, ExprKind::Ident(n) if &**n == "eval")
}

/// Nome interno da ligação de um nome privado (`#x`).
pub(crate) fn private_name(n: &Atom) -> Atom {
    Atom::from(format!("#{n}"))
}

/// Mapa auxiliar de nomes declarados mais de uma vez.
pub(crate) fn dedup(names: Vec<Atom>) -> Vec<Atom> {
    let mut seen: HashMap<Atom, (), FastBuild> = HashMap::default();
    let mut out = Vec::new();
    for n in names {
        if seen.insert(n.clone(), ()).is_none() {
            out.push(n);
        }
    }
    out
}
