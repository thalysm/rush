//! Árvore sintática de JavaScript.
//!
//! `pos` é o deslocamento em bytes no código-fonte (para mensagens de erro e
//! pilhas de chamada). Funções guardam o intervalo do código, para
//! `Function.prototype.toString` e para compilar sob demanda.

use std::sync::Arc;

pub use crate::lexer::{Atom, JsStr};

#[derive(Debug)]
pub struct Program {
    pub body: Vec<Stmt>,
    pub module: bool,
    pub strict: bool,
}

#[derive(Debug)]
pub struct Stmt {
    pub pos: u32,
    pub kind: StmtKind,
}

#[derive(Debug)]
pub enum StmtKind {
    Expr(Box<Expr>),
    Var(VarDecl),
    Func(Arc<Function>),
    Class(Arc<Class>),
    Block(Vec<Stmt>),
    Empty,
    If(Box<Expr>, Box<Stmt>, Option<Box<Stmt>>),
    For {
        init: Option<ForInit>,
        test: Option<Box<Expr>>,
        update: Option<Box<Expr>>,
        body: Box<Stmt>,
    },
    ForIn {
        left: ForHead,
        right: Box<Expr>,
        body: Box<Stmt>,
    },
    ForOf {
        left: ForHead,
        right: Box<Expr>,
        body: Box<Stmt>,
        is_await: bool,
    },
    While(Box<Expr>, Box<Stmt>),
    DoWhile(Box<Stmt>, Box<Expr>),
    Return(Option<Box<Expr>>),
    Break(Option<Atom>),
    Continue(Option<Atom>),
    Throw(Box<Expr>),
    Try {
        block: Vec<Stmt>,
        param: Option<Pattern>,
        handler: Option<Vec<Stmt>>,
        finalizer: Option<Vec<Stmt>>,
    },
    Switch(Box<Expr>, Vec<Case>),
    Labeled(Atom, Box<Stmt>),
    With(Box<Expr>, Box<Stmt>),
    Debugger,
    Import(ImportDecl),
    Export(ExportDecl),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Var,
    Let,
    Const,
    Using,
}

#[derive(Debug)]
pub struct VarDecl {
    pub kind: VarKind,
    pub decls: Vec<Declarator>,
}

#[derive(Debug)]
pub struct Declarator {
    pub target: Pattern,
    pub init: Option<Box<Expr>>,
}

#[derive(Debug)]
pub enum ForInit {
    Var(VarDecl),
    Expr(Box<Expr>),
}

#[derive(Debug)]
pub enum ForHead {
    Var(VarKind, Pattern),
    Pattern(Pattern),
}

#[derive(Debug)]
pub struct Case {
    /// `None` para `default`.
    pub test: Option<Box<Expr>>,
    pub body: Vec<Stmt>,
}

// ------------------------------------------------------------------ módulos

#[derive(Debug)]
pub struct ImportDecl {
    pub default: Option<Atom>,
    /// `* as ns`
    pub namespace: Option<Atom>,
    /// (nome exportado, nome local)
    pub named: Vec<(Atom, Atom)>,
    pub source: JsStr,
}

#[derive(Debug)]
pub enum ExportDecl {
    /// `export { a as b }` ou `export { a } from "m"`.
    Named {
        /// (nome local ou no módulo de origem, nome exportado)
        specs: Vec<(Atom, Atom)>,
        source: Option<JsStr>,
    },
    /// `export * from "m"` / `export * as ns from "m"`.
    All {
        alias: Option<Atom>,
        source: JsStr,
    },
    /// `export var/let/const/function/class`.
    Decl(Box<Stmt>),
    /// `export default <expressão>`; função/classe com nome vira `Decl`.
    Default(Box<Expr>),
    DefaultDecl(Box<Stmt>),
}

// -------------------------------------------------------------- expressões

#[derive(Debug)]
pub struct Expr {
    pub pos: u32,
    pub kind: ExprKind,
}

#[derive(Debug)]
pub enum ExprKind {
    Ident(Atom),
    This,
    Super,
    Num(f64),
    BigInt(Box<str>),
    Str(JsStr),
    Bool(bool),
    Null,
    Regex {
        pattern: Box<str>,
        flags: Box<str>,
    },
    Template(Template),
    TaggedTemplate(Box<Expr>, Template),
    Array(Vec<Option<ArrayElem>>),
    Object(Vec<ObjProp>),
    Function(Arc<Function>),
    Arrow(Arc<Function>),
    Class(Arc<Class>),
    Unary(UnaryOp, Box<Expr>),
    Update {
        inc: bool,
        prefix: bool,
        target: Box<Expr>,
    },
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Logical(LogicalOp, Box<Expr>, Box<Expr>),
    Assign {
        op: AssignOp,
        target: Box<Pattern>,
        value: Box<Expr>,
    },
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Call {
        callee: Box<Expr>,
        args: Vec<ArrayElem>,
        optional: bool,
    },
    New {
        callee: Box<Expr>,
        args: Vec<ArrayElem>,
    },
    Member {
        obj: Box<Expr>,
        prop: MemberProp,
        optional: bool,
    },
    /// Limite de uma cadeia com `?.`: um `?.` que encontra `null`/`undefined`
    /// devolve `undefined` para a cadeia inteira até aqui.
    OptionalChain(Box<Expr>),
    Seq(Vec<Expr>),
    Yield {
        arg: Option<Box<Expr>>,
        delegate: bool,
    },
    Await(Box<Expr>),
    NewTarget,
    ImportMeta,
    /// `import(especificador, opções?)`
    DynamicImport(Box<Expr>, Option<Box<Expr>>),
    /// `#x in obj`
    PrivateIn(Atom, Box<Expr>),
    /// `(expr)`: necessário para distinguir `(a) = 1` de `({a}) = 1` e
    /// para o nome inferido de funções.
    Paren(Box<Expr>),
    /// Lista entre parênteses que só pode ser parâmetro de arrow (`()`,
    /// `(a, ...b)`, `(a,)`). Existe só durante o parsing: o parser sempre a
    /// converte, então nunca aparece numa AST devolvida.
    ArrowParams(Vec<ArrayElem>),
}

#[derive(Debug)]
pub struct Template {
    /// Trechos cozidos (`None` se tem escape inválido) e crus.
    pub quasis: Vec<(Option<JsStr>, Box<str>)>,
    pub exprs: Vec<Expr>,
}

#[derive(Debug)]
pub enum ArrayElem {
    Expr(Expr),
    Spread(Expr),
}

#[derive(Debug)]
pub enum MemberProp {
    Name(Atom),
    Computed(Box<Expr>),
    Private(Atom),
}

#[derive(Debug)]
pub enum PropKey {
    Name(Atom),
    Str(JsStr),
    Num(f64),
    BigInt(Box<str>),
    Computed(Box<Expr>),
    Private(Atom),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MethodKind {
    Method,
    Get,
    Set,
}

#[derive(Debug)]
pub enum ObjProp {
    KeyValue(PropKey, Expr),
    /// `{ a }`
    Shorthand(Atom, u32),
    /// `{ a = 1 }`: só válido se a expressão virar padrão de desestruturação.
    CoverInit(Atom, Box<Expr>, u32),
    Method(PropKey, MethodKind, Arc<Function>),
    Spread(Expr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    Void,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Exp,
    Shl,
    Shr,
    UShr,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Gt,
    Le,
    Ge,
    In,
    InstanceOf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogicalOp {
    And,
    Or,
    Nullish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    /// `a op= b`
    Op(BinOp),
    /// `&&=`, `||=`, `??=`
    Logical(LogicalOp),
}

// ----------------------------------------------------------------- padrões

#[derive(Debug)]
pub enum Pattern {
    Ident(Atom, u32),
    Object {
        props: Vec<PatProp>,
        rest: Option<Box<Pattern>>,
    },
    Array {
        elems: Vec<Option<Pattern>>,
        rest: Option<Box<Pattern>>,
    },
    /// `alvo = padrão`
    Default(Box<Pattern>, Box<Expr>),
    /// Alvo de atribuição que não é nome (`a.b`, `a[0]`).
    Expr(Box<Expr>),
}

#[derive(Debug)]
pub struct PatProp {
    pub key: PropKey,
    pub value: Pattern,
}

// ----------------------------------------------------------------- funções

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FnFlags {
    pub is_async: bool,
    pub is_generator: bool,
    pub is_arrow: bool,
    pub is_method: bool,
    pub is_getter: bool,
    pub is_setter: bool,
    pub is_constructor: bool,
    pub is_derived_constructor: bool,
    pub is_class_field_init: bool,
    pub strict: bool,
    /// Lista de parâmetros simples (sem padrões, padrões padrão ou rest).
    pub simple_params: bool,
    /// Expressão de função com nome (o nome é visível dentro dela).
    pub named_expr: bool,
    /// Arrow dentro de um construtor derivado (só através de arrows): o
    /// `this` dela é a ligação viva do construtor, que pode ainda estar vazia
    /// (`super()` não chamado) e pode ser ligada por ela (`() => super()`).
    pub derived_this: bool,
}

#[derive(Debug)]
pub struct Function {
    pub name: Option<Atom>,
    pub params: Vec<Pattern>,
    pub rest: Option<Pattern>,
    pub body: FnBody,
    pub flags: FnFlags,
    /// Intervalo do código (bytes) da função inteira.
    pub start: u32,
    pub end: u32,
}

#[derive(Debug)]
pub enum FnBody {
    Block(Vec<Stmt>),
    /// Corpo conciso de arrow: `x => x + 1`.
    Expr(Box<Expr>),
}

#[derive(Debug)]
pub struct Class {
    pub name: Option<Atom>,
    pub superclass: Option<Box<Expr>>,
    pub constructor: Option<Arc<Function>>,
    pub members: Vec<ClassMember>,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug)]
pub struct ClassMember {
    pub is_static: bool,
    pub key: PropKey,
    pub kind: ClassMemberKind,
}

#[derive(Debug)]
pub enum ClassMemberKind {
    Method(MethodKind, Arc<Function>),
    /// Inicializador do campo, compilado como função sem parâmetros.
    Field(Option<Arc<Function>>),
    /// `accessor x = 1`
    Accessor(Option<Arc<Function>>),
    StaticBlock(Arc<Function>),
}

impl Expr {
    pub fn new(pos: u32, kind: ExprKind) -> Expr {
        Expr { pos, kind }
    }

    /// Tira parênteses: `((a))` → `a`.
    pub fn unparen(&self) -> &Expr {
        match &self.kind {
            ExprKind::Paren(e) => e.unparen(),
            _ => self,
        }
    }
}
