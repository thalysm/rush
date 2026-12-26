//! Parser de JavaScript (ECMAScript 2024): descida recursiva com
//! precedência de operadores, inserção automática de ponto e vírgula e
//! gramática de cobertura para arrow functions e desestruturação.
//!
//! O parser é tolerante em alguns erros que só o modo estrito ou validações
//! raras detectariam (o objetivo é executar o código real da web); erros que
//! mudam o significado do programa são sempre recusados.

use std::sync::Arc;

use crate::ast::*;
use crate::lexer::{Lexer, SyntaxError, Tok, TplChunk, P};

type PResult<T> = Result<T, SyntaxError>;

#[derive(Clone, Copy, Default)]
struct Ctx {
    strict: bool,
    module: bool,
    in_function: bool,
    /// `yield` é palavra-chave (dentro de gerador).
    yield_kw: bool,
    /// `await` é palavra-chave (função async ou topo de módulo).
    await_kw: bool,
    /// Dentro da lista de parâmetros (onde `await`/`yield` são proibidos).
    in_params: bool,
    /// O `this` léxico é o de um construtor derivado.
    in_derived: bool,
}

pub struct Parser<'s> {
    lx: Lexer<'s>,
    ctx: Ctx,
    /// Posição da última chamada `async(...)` sem quebra de linha, candidata
    /// a virar `async (...) => ...`.
    async_call_pos: Option<u32>,
    /// Pilha no começo da análise e quanto ela pode gastar.
    stack_base: usize,
    stack_max: usize,
}

/// Analisa um script clássico.
pub fn parse_script(src: &str) -> PResult<Program> {
    Parser::new(src, false).parse_program()
}

/// Analisa o código de um `eval` direto (estrito se o chamador é estrito).
pub(crate) fn parse_eval(src: &str, strict: bool, in_derived: bool) -> PResult<Program> {
    let mut p = Parser::new(src, false);
    p.ctx.in_derived = in_derived;
    p.ctx.strict = strict;
    p.parse_program()
}

/// Analisa um módulo ES (estrito, `import`/`export`, `await` no topo).
pub fn parse_module(src: &str) -> PResult<Program> {
    Parser::new(src, true).parse_program()
}

const RESERVED: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
];

const STRICT_RESERVED: &[&str] = &[
    "implements",
    "interface",
    "let",
    "package",
    "private",
    "protected",
    "public",
    "static",
    "yield",
];

/// Mensagem de token inesperado, na redação do V8.
fn describe(t: &Tok) -> String {
    match t {
        Tok::Eof => "Unexpected end of input".into(),
        Tok::Ident { name, .. } => {
            if is_reserved_word(name) {
                format!("Unexpected token '{name}'")
            } else {
                format!("Unexpected identifier '{name}'")
            }
        }
        Tok::Private(n) => format!("Unexpected identifier '#{n}'"),
        Tok::Str { .. } => "Unexpected string".into(),
        Tok::Num(_) | Tok::BigInt(_) => "Unexpected number".into(),
        Tok::Template(_) => "Unexpected template string".into(),
        Tok::Regex { .. } => "Unexpected regular expression".into(),
        Tok::P(p) => format!("Unexpected token '{}'", punct_text(*p)),
    }
}

fn is_reserved_word(n: &str) -> bool {
    matches!(
        n,
        "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "export"
            | "extends"
            | "false"
            | "finally"
            | "for"
            | "function"
            | "if"
            | "import"
            | "in"
            | "instanceof"
            | "new"
            | "null"
            | "return"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "true"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "with"
    )
}

/// Texto-fonte de um pontuador.
fn punct_text(p: P) -> &'static str {
    match p {
        P::LBrace => "{",
        P::RBrace => "}",
        P::LParen => "(",
        P::RParen => ")",
        P::LBracket => "[",
        P::RBracket => "]",
        P::Dot => ".",
        P::Ellipsis => "...",
        P::Semi => ";",
        P::Comma => ",",
        P::Lt => "<",
        P::Gt => ">",
        P::Le => "<=",
        P::Ge => ">=",
        P::Eq => "==",
        P::Ne => "!=",
        P::StrictEq => "===",
        P::StrictNe => "!==",
        P::Plus => "+",
        P::Minus => "-",
        P::Star => "*",
        P::Slash => "/",
        P::Percent => "%",
        P::StarStar => "**",
        P::PlusPlus => "++",
        P::MinusMinus => "--",
        P::Shl => "<<",
        P::Shr => ">>",
        P::UShr => ">>>",
        P::Amp => "&",
        P::Pipe => "|",
        P::Caret => "^",
        P::Bang => "!",
        P::Tilde => "~",
        P::AndAnd => "&&",
        P::OrOr => "||",
        P::Nullish => "??",
        P::Question => "?",
        P::QuestionDot => "?.",
        P::Colon => ":",
        P::Assign => "=",
        P::PlusAssign => "+=",
        P::MinusAssign => "-=",
        P::StarAssign => "*=",
        P::SlashAssign => "/=",
        P::PercentAssign => "%=",
        P::StarStarAssign => "**=",
        P::ShlAssign => "<<=",
        P::ShrAssign => ">>=",
        P::UShrAssign => ">>>=",
        P::AmpAssign => "&=",
        P::PipeAssign => "|=",
        P::CaretAssign => "^=",
        P::AndAssign => "&&=",
        P::OrAssign => "||=",
        P::NullishAssign => "??=",
        P::Arrow => "=>",
        P::At => "@",
    }
}

fn utf16_to_string(s: &[u16]) -> String {
    String::from_utf16_lossy(s)
}

impl<'s> Parser<'s> {
    pub fn new(src: &'s str, module: bool) -> Self {
        let mut lx = Lexer::new(src);
        lx.html_comments = !module;
        Parser {
            lx,
            ctx: Ctx {
                strict: module,
                module,
                in_function: false,
                yield_kw: false,
                await_kw: module,
                in_params: false,
                in_derived: false,
            },
            async_call_pos: None,
            stack_base: crate::vm::stack_here(),
            stack_max: crate::vm::stack_budget() / 4,
        }
    }

    pub fn parse_program(mut self) -> PResult<Program> {
        self.bump()?;
        let body = self.parse_stmt_list(true, false)?;
        Ok(Program {
            body,
            module: self.ctx.module,
            strict: self.ctx.strict,
        })
    }

    // ------------------------------------------------------------ utilidades

    #[inline]
    fn pos(&self) -> u32 {
        self.lx.start as u32
    }

    #[inline]
    fn bump(&mut self) -> PResult<()> {
        self.lx.next()
    }

    #[inline]
    fn is(&self, p: P) -> bool {
        matches!(self.lx.tok, Tok::P(q) if q == p)
    }

    fn eat(&mut self, p: P) -> PResult<bool> {
        if self.is(p) {
            self.bump()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn expect(&mut self, p: P) -> PResult<()> {
        if self.is(p) {
            self.bump()
        } else {
            Err(self.unexpected_expecting(&format!("{p:?}")))
        }
    }

    fn is_kw(&self, kw: &str) -> bool {
        matches!(&self.lx.tok, Tok::Ident { name, escaped: false } if &**name == kw)
    }

    fn eat_kw(&mut self, kw: &str) -> PResult<bool> {
        if self.is_kw(kw) {
            self.bump()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn expect_kw(&mut self, kw: &str) -> PResult<()> {
        if self.is_kw(kw) {
            self.bump()
        } else {
            Err(self.unexpected_expecting(&format!("'{kw}'")))
        }
    }

    fn unexpected(&self) -> SyntaxError {
        self.lx.error_at(self.lx.start, describe(&self.lx.tok))
    }

    /// Como o V8, a mensagem não diz o que era esperado.
    fn unexpected_expecting(&self, _what: &str) -> SyntaxError {
        self.unexpected()
    }

    fn err_at(&self, pos: u32, msg: &str) -> SyntaxError {
        self.lx.error_at(pos as usize, msg)
    }

    /// Próximo token e se há quebra de linha antes dele, sem consumir.
    fn peek(&mut self) -> (Tok, bool) {
        let saved = self.lx.save();
        let r = match self.lx.next() {
            Ok(()) => (self.lx.tok.clone(), self.lx.nl_before),
            Err(_) => (Tok::Eof, false),
        };
        self.lx.restore(saved);
        r
    }

    fn peek_is(&mut self, p: P) -> bool {
        matches!(self.peek().0, Tok::P(q) if q == p)
    }

    fn peek_is_kw_same_line(&mut self, kw: &str) -> bool {
        let (t, nl) = self.peek();
        !nl && matches!(&t, Tok::Ident { name, escaped: false } if &**name == kw)
    }

    /// Ponto e vírgula, explícito ou inserido (ASI).
    fn semicolon(&mut self) -> PResult<()> {
        if self.eat(P::Semi)? {
            return Ok(());
        }
        if self.is(P::RBrace) || self.lx.tok == Tok::Eof || self.lx.nl_before {
            return Ok(());
        }
        Err(self.unexpected_expecting("';'"))
    }

    fn is_reserved(&self, name: &str) -> bool {
        RESERVED.contains(&name)
            || (self.ctx.strict && STRICT_RESERVED.contains(&name))
            || (self.ctx.yield_kw && name == "yield")
            || ((self.ctx.await_kw || self.ctx.module) && name == "await")
    }

    /// Nome usado como referência ou ligação (não pode ser reservado).
    fn binding_ident(&mut self) -> PResult<Atom> {
        match &self.lx.tok {
            Tok::Ident { name, .. } if !self.is_reserved(name) => {
                let n = name.clone();
                self.bump()?;
                Ok(n)
            }
            _ => Err(self.unexpected_expecting("um nome")),
        }
    }

    /// Qualquer IdentifierName (inclusive reservados), para propriedades.
    fn ident_name(&mut self) -> PResult<Atom> {
        match &self.lx.tok {
            Tok::Ident { name, .. } => {
                let n = name.clone();
                self.bump()?;
                Ok(n)
            }
            _ => Err(self.unexpected_expecting("um nome")),
        }
    }

    fn take_tok(&mut self) -> Tok {
        std::mem::replace(&mut self.lx.tok, Tok::Eof)
    }

    // ------------------------------------------------------------ comandos

    fn parse_stmt_list(&mut self, directives: bool, until_rbrace: bool) -> PResult<Vec<Stmt>> {
        let mut out = Vec::new();
        let mut prologue = directives;
        loop {
            if until_rbrace && self.is(P::RBrace) {
                break;
            }
            if self.lx.tok == Tok::Eof {
                if until_rbrace {
                    return Err(self.unexpected_expecting("'}'"));
                }
                break;
            }
            if prologue {
                if let Tok::Str { .. } = &self.lx.tok {
                    let raw = &self.lx.src()[self.lx.start..self.lx.end];
                    let use_strict = raw == "'use strict'" || raw == "\"use strict\"";
                    let st = self.parse_stmt_item()?;
                    let is_directive = matches!(&st.kind,
                        StmtKind::Expr(e) if matches!(e.kind, ExprKind::Str(_)));
                    if is_directive {
                        if use_strict {
                            self.ctx.strict = true;
                        }
                    } else {
                        prologue = false;
                    }
                    out.push(st);
                    continue;
                }
                prologue = false;
            }
            out.push(self.parse_stmt_item()?);
        }
        Ok(out)
    }

    fn st(pos: u32, kind: StmtKind) -> Stmt {
        Stmt { pos, kind }
    }

    /// Declaração ou comando.
    fn parse_stmt_item(&mut self) -> PResult<Stmt> {
        let pos = self.pos();
        let kw = match &self.lx.tok {
            Tok::Ident {
                name,
                escaped: false,
            } => Some(name.clone()),
            _ => None,
        };
        if let Some(name) = kw {
            match &*name {
                "function" => {
                    let f = self.parse_function(pos, false, false)?;
                    return Ok(Self::st(pos, StmtKind::Func(f)));
                }
                "async" if self.peek_is_kw_same_line("function") => {
                    let f = self.parse_function(pos, true, false)?;
                    return Ok(Self::st(pos, StmtKind::Func(f)));
                }
                "class" => {
                    let c = self.parse_class(pos, true)?;
                    return Ok(Self::st(pos, StmtKind::Class(c)));
                }
                "const" => {
                    self.bump()?;
                    let d = self.parse_var_decls(VarKind::Const, false)?;
                    self.semicolon()?;
                    return Ok(Self::st(pos, StmtKind::Var(d)));
                }
                "let" if self.let_starts_decl() => {
                    self.bump()?;
                    let d = self.parse_var_decls(VarKind::Let, false)?;
                    self.semicolon()?;
                    return Ok(Self::st(pos, StmtKind::Var(d)));
                }
                "import" if self.ctx.module => {
                    let (t, _) = self.peek();
                    if !matches!(t, Tok::P(P::LParen | P::Dot)) {
                        return self.parse_import_decl(pos);
                    }
                }
                "export" if self.ctx.module => return self.parse_export_decl(pos),
                _ => {}
            }
        }
        self.parse_statement()
    }

    fn let_starts_decl(&mut self) -> bool {
        let (t, _) = self.peek();
        match t {
            Tok::P(P::LBracket | P::LBrace) => true,
            // `let of = 1` e `for (let of of xs)` são declarações: `of` é um
            // nome comum (`for (let of xs)` é erro de sintaxe de todo jeito).
            Tok::Ident { name, .. } => !matches!(&*name, "in" | "instanceof"),
            _ => false,
        }
    }

    /// Código aninhado além do que a pilha da thread aguenta. Sobra o resto
    /// do orçamento para o compilador, que desce a mesma árvore.
    fn check_nesting(&self) -> PResult<()> {
        if self.stack_base.abs_diff(crate::vm::stack_here()) > self.stack_max {
            return Err(self.err_at(self.pos(), "Maximum call stack size exceeded"));
        }
        Ok(())
    }

    fn parse_statement(&mut self) -> PResult<Stmt> {
        self.check_nesting()?;
        let pos = self.pos();
        match &self.lx.tok {
            Tok::P(P::LBrace) => {
                let b = self.parse_block()?;
                return Ok(Self::st(pos, StmtKind::Block(b)));
            }
            Tok::P(P::Semi) => {
                self.bump()?;
                return Ok(Self::st(pos, StmtKind::Empty));
            }
            Tok::Ident {
                name,
                escaped: false,
            } => {
                let name = name.clone();
                match &*name {
                    "var" => {
                        self.bump()?;
                        let d = self.parse_var_decls(VarKind::Var, false)?;
                        self.semicolon()?;
                        return Ok(Self::st(pos, StmtKind::Var(d)));
                    }
                    "if" => return self.parse_if(pos),
                    "for" => return self.parse_for(pos),
                    "while" => {
                        self.bump()?;
                        self.expect(P::LParen)?;
                        let test = self.parse_expression(false)?;
                        self.expect(P::RParen)?;
                        let body = self.parse_statement()?;
                        return Ok(Self::st(
                            pos,
                            StmtKind::While(Box::new(test), Box::new(body)),
                        ));
                    }
                    "do" => {
                        self.bump()?;
                        let body = self.parse_statement()?;
                        self.expect_kw("while")?;
                        self.expect(P::LParen)?;
                        let test = self.parse_expression(false)?;
                        self.expect(P::RParen)?;
                        self.eat(P::Semi)?;
                        return Ok(Self::st(
                            pos,
                            StmtKind::DoWhile(Box::new(body), Box::new(test)),
                        ));
                    }
                    "continue" | "break" => {
                        self.bump()?;
                        let label = match &self.lx.tok {
                            Tok::Ident { name, .. }
                                if !self.lx.nl_before && !self.is_reserved(name) =>
                            {
                                let n = name.clone();
                                self.bump()?;
                                Some(n)
                            }
                            _ => None,
                        };
                        self.semicolon()?;
                        let kind = if &*name == "break" {
                            StmtKind::Break(label)
                        } else {
                            StmtKind::Continue(label)
                        };
                        return Ok(Self::st(pos, kind));
                    }
                    "return" => {
                        if !self.ctx.in_function {
                            return Err(self.err_at(pos, "Illegal return statement"));
                        }
                        self.bump()?;
                        let arg = if self.is(P::Semi)
                            || self.is(P::RBrace)
                            || self.lx.tok == Tok::Eof
                            || self.lx.nl_before
                        {
                            None
                        } else {
                            Some(Box::new(self.parse_expression(false)?))
                        };
                        self.semicolon()?;
                        return Ok(Self::st(pos, StmtKind::Return(arg)));
                    }
                    "throw" => {
                        self.bump()?;
                        if self.lx.nl_before {
                            return Err(self.err_at(pos, "Illegal newline after throw"));
                        }
                        let arg = self.parse_expression(false)?;
                        self.semicolon()?;
                        return Ok(Self::st(pos, StmtKind::Throw(Box::new(arg))));
                    }
                    "try" => return self.parse_try(pos),
                    "switch" => return self.parse_switch(pos),
                    "with" => {
                        if self.ctx.strict {
                            return Err(self
                                .err_at(pos, "Strict mode code may not include a with statement"));
                        }
                        self.bump()?;
                        self.expect(P::LParen)?;
                        let obj = self.parse_expression(false)?;
                        self.expect(P::RParen)?;
                        let body = self.parse_statement()?;
                        return Ok(Self::st(pos, StmtKind::With(Box::new(obj), Box::new(body))));
                    }
                    "debugger" => {
                        self.bump()?;
                        self.semicolon()?;
                        return Ok(Self::st(pos, StmtKind::Debugger));
                    }
                    // Anexo B: `if (x) function f() {}` em modo não estrito.
                    "function" => {
                        let f = self.parse_function(pos, false, false)?;
                        return Ok(Self::st(pos, StmtKind::Func(f)));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        let e = self.parse_expression(false)?;
        // Rótulo: `nome: comando` (a expressão parou no `:`).
        if self.is(P::Colon) {
            if let ExprKind::Ident(name) = e.kind {
                self.bump()?;
                let body = if self.is_kw("function") {
                    let p = self.pos();
                    let f = self.parse_function(p, false, false)?;
                    Self::st(p, StmtKind::Func(f))
                } else {
                    self.parse_statement()?
                };
                return Ok(Self::st(pos, StmtKind::Labeled(name, Box::new(body))));
            }
        }
        self.semicolon()?;
        Ok(Self::st(pos, StmtKind::Expr(Box::new(e))))
    }

    fn parse_block(&mut self) -> PResult<Vec<Stmt>> {
        self.expect(P::LBrace)?;
        let body = self.parse_stmt_list(false, true)?;
        self.expect(P::RBrace)?;
        Ok(body)
    }

    fn parse_var_decls(&mut self, kind: VarKind, no_in: bool) -> PResult<VarDecl> {
        let mut decls = Vec::new();
        loop {
            let target = self.parse_binding_target()?;
            let init = if self.eat(P::Assign)? {
                Some(Box::new(self.parse_assign(no_in)?))
            } else {
                None
            };
            decls.push(Declarator { target, init });
            if !self.eat(P::Comma)? {
                break;
            }
        }
        Ok(VarDecl { kind, decls })
    }

    fn parse_if(&mut self, pos: u32) -> PResult<Stmt> {
        self.bump()?;
        self.expect(P::LParen)?;
        let test = self.parse_expression(false)?;
        self.expect(P::RParen)?;
        let cons = self.parse_statement()?;
        let alt = if self.eat_kw("else")? {
            Some(Box::new(self.parse_statement()?))
        } else {
            None
        };
        Ok(Self::st(
            pos,
            StmtKind::If(Box::new(test), Box::new(cons), alt),
        ))
    }

    fn parse_for(&mut self, pos: u32) -> PResult<Stmt> {
        self.bump()?;
        let is_await = if self.is_kw("await") && self.ctx.await_kw {
            self.bump()?;
            true
        } else {
            false
        };
        self.expect(P::LParen)?;
        let mut init = None;
        if !self.is(P::Semi) {
            let decl_kind = if self.is_kw("var") {
                Some(VarKind::Var)
            } else if self.is_kw("const") {
                Some(VarKind::Const)
            } else if self.is_kw("let") && self.let_starts_decl() {
                Some(VarKind::Let)
            } else {
                None
            };
            if let Some(kind) = decl_kind {
                self.bump()?;
                let target = self.parse_binding_target()?;
                if self.is_kw("of") || self.is_kw("in") {
                    return self.parse_for_in_of(pos, ForHead::Var(kind, target), is_await);
                }
                let first_init = if self.eat(P::Assign)? {
                    Some(Box::new(self.parse_assign(true)?))
                } else {
                    None
                };
                let mut decl = VarDecl {
                    kind,
                    decls: vec![Declarator {
                        target,
                        init: first_init,
                    }],
                };
                // Anexo B: `for (var x = 1 in o)`.
                if kind == VarKind::Var && self.is_kw("in") && decl.decls.len() == 1 {
                    let Declarator { target, .. } = decl.decls.pop().unwrap();
                    return self.parse_for_in_of(pos, ForHead::Var(kind, target), is_await);
                }
                if self.eat(P::Comma)? {
                    decl.decls.extend(self.parse_var_decls(kind, true)?.decls);
                }
                init = Some(ForInit::Var(decl));
            } else {
                let e = self.parse_expression(true)?;
                if self.is_kw("of") || self.is_kw("in") {
                    let pat = self.to_pattern(e, false)?;
                    return self.parse_for_in_of(pos, ForHead::Pattern(pat), is_await);
                }
                init = Some(ForInit::Expr(Box::new(e)));
            }
        }
        self.expect(P::Semi)?;
        let test = if self.is(P::Semi) {
            None
        } else {
            Some(Box::new(self.parse_expression(false)?))
        };
        self.expect(P::Semi)?;
        let update = if self.is(P::RParen) {
            None
        } else {
            Some(Box::new(self.parse_expression(false)?))
        };
        self.expect(P::RParen)?;
        let body = Box::new(self.parse_statement()?);
        Ok(Self::st(
            pos,
            StmtKind::For {
                init,
                test,
                update,
                body,
            },
        ))
    }

    fn parse_for_in_of(&mut self, pos: u32, left: ForHead, is_await: bool) -> PResult<Stmt> {
        let of = self.is_kw("of");
        self.bump()?;
        let right = if of {
            self.parse_assign(false)?
        } else {
            self.parse_expression(false)?
        };
        self.expect(P::RParen)?;
        let body = Box::new(self.parse_statement()?);
        let right = Box::new(right);
        Ok(Self::st(
            pos,
            if of {
                StmtKind::ForOf {
                    left,
                    right,
                    body,
                    is_await,
                }
            } else {
                StmtKind::ForIn { left, right, body }
            },
        ))
    }

    fn parse_try(&mut self, pos: u32) -> PResult<Stmt> {
        self.bump()?;
        let block = self.parse_block()?;
        let mut param = None;
        let mut handler = None;
        if self.eat_kw("catch")? {
            if self.eat(P::LParen)? {
                param = Some(self.parse_binding_target()?);
                self.expect(P::RParen)?;
            }
            handler = Some(self.parse_block()?);
        }
        let finalizer = if self.eat_kw("finally")? {
            Some(self.parse_block()?)
        } else {
            None
        };
        if handler.is_none() && finalizer.is_none() {
            return Err(self.unexpected_expecting("'catch' ou 'finally'"));
        }
        Ok(Self::st(
            pos,
            StmtKind::Try {
                block,
                param,
                handler,
                finalizer,
            },
        ))
    }

    fn parse_switch(&mut self, pos: u32) -> PResult<Stmt> {
        self.bump()?;
        self.expect(P::LParen)?;
        let disc = self.parse_expression(false)?;
        self.expect(P::RParen)?;
        self.expect(P::LBrace)?;
        let mut cases = Vec::new();
        while !self.eat(P::RBrace)? {
            let test = if self.eat_kw("case")? {
                Some(Box::new(self.parse_expression(false)?))
            } else {
                self.expect_kw("default")?;
                None
            };
            self.expect(P::Colon)?;
            let mut body = Vec::new();
            while !(self.is(P::RBrace) || self.is_kw("case") || self.is_kw("default")) {
                if self.lx.tok == Tok::Eof {
                    return Err(self.unexpected_expecting("'}'"));
                }
                body.push(self.parse_stmt_item()?);
            }
            cases.push(Case { test, body });
        }
        Ok(Self::st(pos, StmtKind::Switch(Box::new(disc), cases)))
    }

    // ------------------------------------------------------------- módulos

    fn module_export_name(&mut self) -> PResult<Atom> {
        match self.take_tok() {
            Tok::Ident { name, .. } => {
                self.bump()?;
                Ok(name)
            }
            Tok::Str { value, .. } => {
                self.bump()?;
                Ok(self.lx.atoms.intern(&utf16_to_string(&value)))
            }
            t => {
                self.lx.tok = t;
                Err(self.unexpected_expecting("um nome"))
            }
        }
    }

    fn module_source(&mut self) -> PResult<JsStr> {
        match self.take_tok() {
            Tok::Str { value, .. } => {
                self.bump()?;
                // Atributos de import: `with { type: "json" }`.
                if self.is_kw("with") || (self.is_kw("assert") && !self.lx.nl_before) {
                    self.bump()?;
                    let p = self.pos();
                    self.parse_object(p)?;
                }
                Ok(value)
            }
            t => {
                self.lx.tok = t;
                Err(self.unexpected_expecting("o nome do módulo"))
            }
        }
    }

    fn parse_import_decl(&mut self, pos: u32) -> PResult<Stmt> {
        self.bump()?;
        let mut d = ImportDecl {
            default: None,
            namespace: None,
            named: Vec::new(),
            source: Arc::from(Vec::new()),
        };
        if !matches!(self.lx.tok, Tok::Str { .. }) {
            let mut need_more = true;
            if matches!(self.lx.tok, Tok::Ident { .. }) {
                d.default = Some(self.binding_ident()?);
                need_more = self.eat(P::Comma)?;
            }
            if need_more {
                if self.eat(P::Star)? {
                    self.expect_kw("as")?;
                    d.namespace = Some(self.binding_ident()?);
                } else {
                    self.expect(P::LBrace)?;
                    while !self.is(P::RBrace) {
                        let is_str = matches!(self.lx.tok, Tok::Str { .. });
                        let imported = self.module_export_name()?;
                        let local = if self.eat_kw("as")? {
                            self.binding_ident()?
                        } else if is_str || self.is_reserved(&imported) {
                            return Err(self.unexpected_expecting("'as'"));
                        } else {
                            imported.clone()
                        };
                        d.named.push((imported, local));
                        if !self.eat(P::Comma)? {
                            break;
                        }
                    }
                    self.expect(P::RBrace)?;
                }
            }
            self.expect_kw("from")?;
        }
        d.source = self.module_source()?;
        self.semicolon()?;
        Ok(Self::st(pos, StmtKind::Import(d)))
    }

    fn parse_export_decl(&mut self, pos: u32) -> PResult<Stmt> {
        self.bump()?;
        let decl = if self.eat(P::Star)? {
            let alias = if self.eat_kw("as")? {
                Some(self.module_export_name()?)
            } else {
                None
            };
            self.expect_kw("from")?;
            let source = self.module_source()?;
            self.semicolon()?;
            ExportDecl::All { alias, source }
        } else if self.eat_kw("default")? {
            let p = self.pos();
            if self.is_kw("function") {
                let f = self.parse_function(p, false, true)?;
                ExportDecl::DefaultDecl(Box::new(Self::st(p, StmtKind::Func(f))))
            } else if self.is_kw("async") && self.peek_is_kw_same_line("function") {
                let f = self.parse_function(p, true, true)?;
                ExportDecl::DefaultDecl(Box::new(Self::st(p, StmtKind::Func(f))))
            } else if self.is_kw("class") {
                let c = self.parse_class(p, false)?;
                ExportDecl::DefaultDecl(Box::new(Self::st(p, StmtKind::Class(c))))
            } else {
                let e = self.parse_assign(false)?;
                self.semicolon()?;
                ExportDecl::Default(Box::new(e))
            }
        } else if self.eat(P::LBrace)? {
            let mut specs = Vec::new();
            while !self.is(P::RBrace) {
                let local = self.module_export_name()?;
                let exported = if self.eat_kw("as")? {
                    self.module_export_name()?
                } else {
                    local.clone()
                };
                specs.push((local, exported));
                if !self.eat(P::Comma)? {
                    break;
                }
            }
            self.expect(P::RBrace)?;
            let source = if self.eat_kw("from")? {
                Some(self.module_source()?)
            } else {
                None
            };
            self.semicolon()?;
            ExportDecl::Named { specs, source }
        } else {
            let st = self.parse_stmt_item()?;
            match st.kind {
                StmtKind::Var(_) | StmtKind::Func(_) | StmtKind::Class(_) => {}
                _ => return Err(self.err_at(st.pos, "Unexpected token 'export'")),
            }
            ExportDecl::Decl(Box::new(st))
        };
        Ok(Self::st(pos, StmtKind::Export(decl)))
    }

    // ---------------------------------------------------------- expressões

    pub fn parse_expression(&mut self, no_in: bool) -> PResult<Expr> {
        let pos = self.pos();
        let first = self.parse_assign(no_in)?;
        if !self.is(P::Comma) {
            return Ok(first);
        }
        let mut list = vec![first];
        while self.eat(P::Comma)? {
            list.push(self.parse_assign(no_in)?);
        }
        Ok(Expr::new(pos, ExprKind::Seq(list)))
    }

    fn parse_assign(&mut self, no_in: bool) -> PResult<Expr> {
        self.check_nesting()?;
        if self.ctx.yield_kw && self.is_kw("yield") {
            if self.ctx.in_params {
                let pos = self.pos();
                return Err(self.err_at(pos, "Yield expression not allowed in formal parameter"));
            }
            return self.parse_yield(no_in);
        }
        let start = self.pos();
        let lhs = self.parse_conditional(no_in)?;
        if self.is(P::Arrow) {
            if self.lx.nl_before {
                return Err(self.err_at(self.pos(), "Unexpected token '=>'"));
            }
            return self.arrow_from(lhs, start, no_in);
        }
        use crate::ast::BinOp as B;
        let op = match self.lx.tok {
            Tok::P(p) => match p {
                P::Assign => AssignOp::Assign,
                P::PlusAssign => AssignOp::Op(B::Add),
                P::MinusAssign => AssignOp::Op(B::Sub),
                P::StarAssign => AssignOp::Op(B::Mul),
                P::SlashAssign => AssignOp::Op(B::Div),
                P::PercentAssign => AssignOp::Op(B::Rem),
                P::StarStarAssign => AssignOp::Op(B::Exp),
                P::ShlAssign => AssignOp::Op(B::Shl),
                P::ShrAssign => AssignOp::Op(B::Shr),
                P::UShrAssign => AssignOp::Op(B::UShr),
                P::AmpAssign => AssignOp::Op(B::BitAnd),
                P::PipeAssign => AssignOp::Op(B::BitOr),
                P::CaretAssign => AssignOp::Op(B::BitXor),
                P::AndAssign => AssignOp::Logical(LogicalOp::And),
                P::OrAssign => AssignOp::Logical(LogicalOp::Or),
                P::NullishAssign => AssignOp::Logical(LogicalOp::Nullish),
                _ => return Ok(lhs),
            },
            _ => return Ok(lhs),
        };
        let target = if op == AssignOp::Assign {
            self.to_pattern(lhs, false)?
        } else {
            self.simple_target(lhs)?
        };
        self.bump()?;
        let value = self.parse_assign(no_in)?;
        Ok(Expr::new(
            start,
            ExprKind::Assign {
                op,
                target: Box::new(target),
                value: Box::new(value),
            },
        ))
    }

    fn parse_yield(&mut self, no_in: bool) -> PResult<Expr> {
        let pos = self.pos();
        self.bump()?;
        let no_arg = self.lx.nl_before
            || matches!(
                self.lx.tok,
                Tok::Eof
                    | Tok::P(P::RParen | P::RBracket | P::RBrace | P::Comma | P::Semi | P::Colon)
            )
            || self.is_kw("in");
        if no_arg && !self.is(P::Star) {
            return Ok(Expr::new(
                pos,
                ExprKind::Yield {
                    arg: None,
                    delegate: false,
                },
            ));
        }
        let delegate = self.eat(P::Star)?;
        let arg = self.parse_assign(no_in)?;
        Ok(Expr::new(
            pos,
            ExprKind::Yield {
                arg: Some(Box::new(arg)),
                delegate,
            },
        ))
    }

    fn parse_conditional(&mut self, no_in: bool) -> PResult<Expr> {
        let pos = self.pos();
        let test = self.parse_binary(0, no_in)?;
        if !self.is(P::Question) {
            return Ok(test);
        }
        self.bump()?;
        let cons = self.parse_assign(false)?;
        self.expect(P::Colon)?;
        let alt = self.parse_assign(no_in)?;
        Ok(Expr::new(
            pos,
            ExprKind::Cond(Box::new(test), Box::new(cons), Box::new(alt)),
        ))
    }

    /// Operador binário atual e sua precedência.
    fn binop(&self, no_in: bool) -> Option<(u8, BinKind)> {
        use crate::ast::BinOp as B;
        let k = match &self.lx.tok {
            Tok::P(p) => match p {
                P::Nullish => (1, BinKind::L(LogicalOp::Nullish)),
                P::OrOr => (2, BinKind::L(LogicalOp::Or)),
                P::AndAnd => (3, BinKind::L(LogicalOp::And)),
                P::Pipe => (4, BinKind::B(B::BitOr)),
                P::Caret => (5, BinKind::B(B::BitXor)),
                P::Amp => (6, BinKind::B(B::BitAnd)),
                P::Eq => (7, BinKind::B(B::Eq)),
                P::Ne => (7, BinKind::B(B::Ne)),
                P::StrictEq => (7, BinKind::B(B::StrictEq)),
                P::StrictNe => (7, BinKind::B(B::StrictNe)),
                P::Lt => (8, BinKind::B(B::Lt)),
                P::Gt => (8, BinKind::B(B::Gt)),
                P::Le => (8, BinKind::B(B::Le)),
                P::Ge => (8, BinKind::B(B::Ge)),
                P::Shl => (9, BinKind::B(B::Shl)),
                P::Shr => (9, BinKind::B(B::Shr)),
                P::UShr => (9, BinKind::B(B::UShr)),
                P::Plus => (10, BinKind::B(B::Add)),
                P::Minus => (10, BinKind::B(B::Sub)),
                P::Star => (11, BinKind::B(B::Mul)),
                P::Slash => (11, BinKind::B(B::Div)),
                P::Percent => (11, BinKind::B(B::Rem)),
                P::StarStar => (12, BinKind::B(B::Exp)),
                _ => return None,
            },
            Tok::Ident {
                name,
                escaped: false,
            } => match &**name {
                "instanceof" => (8, BinKind::B(B::InstanceOf)),
                "in" if !no_in => (8, BinKind::B(B::In)),
                _ => return None,
            },
            _ => return None,
        };
        Some(k)
    }

    fn parse_binary(&mut self, min_prec: u8, no_in: bool) -> PResult<Expr> {
        let start = self.pos();
        let mut left = if let Tok::Private(name) = &self.lx.tok {
            // `#x in obj`
            let name = name.clone();
            self.bump()?;
            if !self.is_kw("in") || no_in {
                return Err(self.unexpected_expecting("'in'"));
            }
            self.bump()?;
            let right = self.parse_binary(9, no_in)?;
            Expr::new(start, ExprKind::PrivateIn(name, Box::new(right)))
        } else {
            self.parse_unary()?
        };
        while let Some((prec, kind)) = self.binop(no_in) {
            if prec < min_prec.max(1) {
                break;
            }
            let is_exp = matches!(kind, BinKind::B(BinOp::Exp));
            if is_exp && matches!(left.kind, ExprKind::Unary(..)) {
                return Err(self.err_at(
                    self.pos(),
                    "operador unário antes de '**' precisa de parênteses",
                ));
            }
            self.bump()?;
            let right = self.parse_binary(if is_exp { prec } else { prec + 1 }, no_in)?;
            left = Expr::new(
                start,
                match kind {
                    BinKind::B(op) => ExprKind::Binary(op, Box::new(left), Box::new(right)),
                    BinKind::L(op) => ExprKind::Logical(op, Box::new(left), Box::new(right)),
                },
            );
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> PResult<Expr> {
        self.check_nesting()?;
        let pos = self.pos();
        let op = match &self.lx.tok {
            Tok::P(P::Bang) => Some(UnaryOp::Not),
            Tok::P(P::Tilde) => Some(UnaryOp::BitNot),
            Tok::P(P::Plus) => Some(UnaryOp::Plus),
            Tok::P(P::Minus) => Some(UnaryOp::Neg),
            Tok::P(P::PlusPlus | P::MinusMinus) => {
                let inc = self.is(P::PlusPlus);
                self.bump()?;
                let target = self.parse_unary()?;
                self.check_simple_target(&target)?;
                return Ok(Expr::new(
                    pos,
                    ExprKind::Update {
                        inc,
                        prefix: true,
                        target: Box::new(target),
                    },
                ));
            }
            Tok::Ident {
                name,
                escaped: false,
            } => match &**name {
                "typeof" => Some(UnaryOp::Typeof),
                "void" => Some(UnaryOp::Void),
                "delete" => Some(UnaryOp::Delete),
                "await" if self.ctx.await_kw => {
                    if self.ctx.in_params {
                        return Err(self.err_at(
                            pos,
                            "Illegal await-expression in formal parameters of async function",
                        ));
                    }
                    self.bump()?;
                    let arg = self.parse_unary()?;
                    return Ok(Expr::new(pos, ExprKind::Await(Box::new(arg))));
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(op) = op {
            self.bump()?;
            let arg = self.parse_unary()?;
            return Ok(Expr::new(pos, ExprKind::Unary(op, Box::new(arg))));
        }
        let e = self.parse_lhs()?;
        if (self.is(P::PlusPlus) || self.is(P::MinusMinus)) && !self.lx.nl_before {
            self.check_simple_target(&e)?;
            let inc = self.is(P::PlusPlus);
            self.bump()?;
            return Ok(Expr::new(
                pos,
                ExprKind::Update {
                    inc,
                    prefix: false,
                    target: Box::new(e),
                },
            ));
        }
        Ok(e)
    }

    /// Expressão de membro/chamada (LeftHandSideExpression).
    fn parse_lhs(&mut self) -> PResult<Expr> {
        let start = self.pos();
        let e = if self.is_kw("new") {
            self.parse_new()?
        } else if self.is_kw("super") {
            self.parse_super()?
        } else if self.is_kw("import") {
            self.parse_import_expr()?
        } else {
            self.parse_primary()?
        };
        self.parse_tail(e, start, true)
    }

    fn parse_super(&mut self) -> PResult<Expr> {
        let pos = self.pos();
        self.bump()?;
        if !(self.is(P::LParen) || self.is(P::Dot) || self.is(P::LBracket)) {
            return Err(self.unexpected_expecting("'(', '.' ou '[' depois de 'super'"));
        }
        Ok(Expr::new(pos, ExprKind::Super))
    }

    fn parse_import_expr(&mut self) -> PResult<Expr> {
        let pos = self.pos();
        self.bump()?;
        if self.eat(P::Dot)? {
            self.expect_kw("meta")?;
            return Ok(Expr::new(pos, ExprKind::ImportMeta));
        }
        self.expect(P::LParen)?;
        let spec = self.parse_assign(false)?;
        let mut opts = None;
        if self.eat(P::Comma)? && !self.is(P::RParen) {
            opts = Some(Box::new(self.parse_assign(false)?));
            self.eat(P::Comma)?;
        }
        self.expect(P::RParen)?;
        Ok(Expr::new(
            pos,
            ExprKind::DynamicImport(Box::new(spec), opts),
        ))
    }

    fn parse_new(&mut self) -> PResult<Expr> {
        let pos = self.pos();
        self.bump()?;
        if self.eat(P::Dot)? {
            self.expect_kw("target")?;
            return Ok(Expr::new(pos, ExprKind::NewTarget));
        }
        let cstart = self.pos();
        let callee = if self.is_kw("new") {
            self.parse_new()?
        } else if self.is_kw("super") {
            self.parse_super()?
        } else if self.is_kw("import") {
            return Err(self.unexpected());
        } else {
            self.parse_primary()?
        };
        let callee = self.parse_tail(callee, cstart, false)?;
        let args = if self.is(P::LParen) {
            self.parse_args()?
        } else {
            Vec::new()
        };
        Ok(Expr::new(
            pos,
            ExprKind::New {
                callee: Box::new(callee),
                args,
            },
        ))
    }

    /// `.x`, `[x]`, `(args)`, `?.`, templates com tag.
    fn parse_tail(&mut self, mut e: Expr, start: u32, allow_call: bool) -> PResult<Expr> {
        let mut chain = false;
        loop {
            match &self.lx.tok {
                Tok::P(P::Dot) => {
                    self.bump()?;
                    let prop = self.member_name()?;
                    e = Expr::new(
                        start,
                        ExprKind::Member {
                            obj: Box::new(e),
                            prop,
                            optional: false,
                        },
                    );
                }
                Tok::P(P::QuestionDot) if allow_call => {
                    self.bump()?;
                    chain = true;
                    e = if self.is(P::LParen) {
                        let args = self.parse_args()?;
                        Expr::new(
                            start,
                            ExprKind::Call {
                                callee: Box::new(e),
                                args,
                                optional: true,
                            },
                        )
                    } else if self.eat(P::LBracket)? {
                        let p = self.parse_expression(false)?;
                        self.expect(P::RBracket)?;
                        Expr::new(
                            start,
                            ExprKind::Member {
                                obj: Box::new(e),
                                prop: MemberProp::Computed(Box::new(p)),
                                optional: true,
                            },
                        )
                    } else {
                        let prop = self.member_name()?;
                        Expr::new(
                            start,
                            ExprKind::Member {
                                obj: Box::new(e),
                                prop,
                                optional: true,
                            },
                        )
                    };
                }
                Tok::P(P::LBracket) => {
                    self.bump()?;
                    let p = self.parse_expression(false)?;
                    self.expect(P::RBracket)?;
                    e = Expr::new(
                        start,
                        ExprKind::Member {
                            obj: Box::new(e),
                            prop: MemberProp::Computed(Box::new(p)),
                            optional: false,
                        },
                    );
                }
                Tok::P(P::LParen) if allow_call => {
                    let async_cand = !self.lx.nl_before
                        && e.pos == start
                        && matches!(&e.kind, ExprKind::Ident(n) if &**n == "async")
                        && self.lx.src()[start as usize..].starts_with("async");
                    let args = self.parse_args()?;
                    e = Expr::new(
                        start,
                        ExprKind::Call {
                            callee: Box::new(e),
                            args,
                            optional: false,
                        },
                    );
                    if async_cand {
                        self.async_call_pos = Some(start);
                    }
                }
                Tok::Template(_) => {
                    if chain {
                        return Err(
                            self.err_at(self.pos(), "Invalid tagged template on optional chain")
                        );
                    }
                    let Tok::Template(chunk) = self.take_tok() else {
                        unreachable!()
                    };
                    let tpl = self.parse_template(chunk, true)?;
                    e = Expr::new(start, ExprKind::TaggedTemplate(Box::new(e), tpl));
                }
                _ => break,
            }
        }
        if chain {
            e = Expr::new(start, ExprKind::OptionalChain(Box::new(e)));
        }
        Ok(e)
    }

    fn member_name(&mut self) -> PResult<MemberProp> {
        match &self.lx.tok {
            Tok::Private(n) => {
                let n = n.clone();
                self.bump()?;
                Ok(MemberProp::Private(n))
            }
            _ => Ok(MemberProp::Name(self.ident_name()?)),
        }
    }

    fn parse_args(&mut self) -> PResult<Vec<ArrayElem>> {
        self.expect(P::LParen)?;
        let mut args = Vec::new();
        while !self.is(P::RParen) {
            if self.eat(P::Ellipsis)? {
                args.push(ArrayElem::Spread(self.parse_assign(false)?));
            } else {
                args.push(ArrayElem::Expr(self.parse_assign(false)?));
            }
            if !self.eat(P::Comma)? {
                break;
            }
        }
        self.expect(P::RParen)?;
        Ok(args)
    }

    fn parse_template(&mut self, first: TplChunk, tagged: bool) -> PResult<Template> {
        let mut quasis = Vec::new();
        let mut exprs = Vec::new();
        let mut chunk = first;
        loop {
            if !tagged && chunk.cooked.is_none() {
                return Err(self.err_at(self.pos(), "Invalid escape sequence in template"));
            }
            let tail = chunk.tail;
            quasis.push((chunk.cooked, chunk.raw));
            self.bump()?;
            if tail {
                break;
            }
            exprs.push(self.parse_expression(false)?);
            if !self.is(P::RBrace) {
                return Err(self.unexpected_expecting("'}' no template"));
            }
            chunk = self.lx.rescan_template_continuation()?;
        }
        Ok(Template { quasis, exprs })
    }

    fn parse_primary(&mut self) -> PResult<Expr> {
        let pos = self.pos();
        if self.is(P::Slash) || self.is(P::SlashAssign) {
            self.lx.rescan_regex()?;
        }
        match &self.lx.tok {
            Tok::Ident { name, escaped } => {
                let (name, escaped) = (name.clone(), *escaped);
                if !escaped {
                    match &*name {
                        "this" => {
                            self.bump()?;
                            return Ok(Expr::new(pos, ExprKind::This));
                        }
                        "null" => {
                            self.bump()?;
                            return Ok(Expr::new(pos, ExprKind::Null));
                        }
                        "true" | "false" => {
                            self.bump()?;
                            return Ok(Expr::new(pos, ExprKind::Bool(&*name == "true")));
                        }
                        "function" => {
                            let f = self.parse_function(pos, false, true)?;
                            return Ok(Expr::new(pos, ExprKind::Function(f)));
                        }
                        "class" => {
                            let c = self.parse_class(pos, false)?;
                            return Ok(Expr::new(pos, ExprKind::Class(c)));
                        }
                        "async" => {
                            let (t, nl) = self.peek();
                            if !nl {
                                match &t {
                                    Tok::Ident {
                                        name: n,
                                        escaped: false,
                                    } if &**n == "function" => {
                                        let f = self.parse_function(pos, true, true)?;
                                        return Ok(Expr::new(pos, ExprKind::Function(f)));
                                    }
                                    // `async x => ...`
                                    Tok::Ident { .. } => {
                                        self.bump()?;
                                        let ppos = self.pos();
                                        let saved = self.ctx;
                                        self.ctx.await_kw = true;
                                        let p = self.binding_ident();
                                        self.ctx = saved;
                                        let p = p?;
                                        if !self.is(P::Arrow) || self.lx.nl_before {
                                            return Err(self.unexpected_expecting("'=>'"));
                                        }
                                        return self.arrow_body(
                                            pos,
                                            vec![Pattern::Ident(p, ppos)],
                                            None,
                                            true,
                                            false,
                                        );
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if self.is_reserved(&name) {
                    return Err(self.unexpected());
                }
                self.bump()?;
                Ok(Expr::new(pos, ExprKind::Ident(name)))
            }
            Tok::Num(n) => {
                let n = *n;
                self.bump()?;
                Ok(Expr::new(pos, ExprKind::Num(n)))
            }
            Tok::Str { .. } => {
                let Tok::Str {
                    value,
                    legacy_octal,
                } = self.take_tok()
                else {
                    unreachable!()
                };
                if legacy_octal && self.ctx.strict {
                    return Err(self.err_at(
                        pos,
                        "Octal escape sequences are not allowed in strict mode.",
                    ));
                }
                self.bump()?;
                Ok(Expr::new(pos, ExprKind::Str(value)))
            }
            Tok::BigInt(_) => {
                let Tok::BigInt(b) = self.take_tok() else {
                    unreachable!()
                };
                self.bump()?;
                Ok(Expr::new(pos, ExprKind::BigInt(b)))
            }
            Tok::Regex { .. } => {
                let Tok::Regex { pattern, flags } = self.take_tok() else {
                    unreachable!()
                };
                self.bump()?;
                Ok(Expr::new(pos, ExprKind::Regex { pattern, flags }))
            }
            Tok::Template(_) => {
                let Tok::Template(chunk) = self.take_tok() else {
                    unreachable!()
                };
                let t = self.parse_template(chunk, false)?;
                Ok(Expr::new(pos, ExprKind::Template(t)))
            }
            Tok::P(P::LBracket) => self.parse_array(pos),
            Tok::P(P::LBrace) => self.parse_object(pos),
            Tok::P(P::LParen) => self.parse_paren(pos),
            _ => Err(self.unexpected()),
        }
    }

    fn parse_array(&mut self, pos: u32) -> PResult<Expr> {
        self.bump()?;
        let mut elems = Vec::new();
        loop {
            if self.eat(P::RBracket)? {
                break;
            }
            if self.eat(P::Comma)? {
                elems.push(None);
                continue;
            }
            let el = if self.eat(P::Ellipsis)? {
                ArrayElem::Spread(self.parse_assign(false)?)
            } else {
                ArrayElem::Expr(self.parse_assign(false)?)
            };
            elems.push(Some(el));
            if !self.eat(P::Comma)? {
                self.expect(P::RBracket)?;
                break;
            }
        }
        Ok(Expr::new(pos, ExprKind::Array(elems)))
    }

    fn parse_object(&mut self, pos: u32) -> PResult<Expr> {
        self.expect(P::LBrace)?;
        let mut props = Vec::new();
        while !self.is(P::RBrace) {
            if self.eat(P::Ellipsis)? {
                props.push(ObjProp::Spread(self.parse_assign(false)?));
            } else {
                props.push(self.parse_obj_member()?);
            }
            if !self.eat(P::Comma)? {
                break;
            }
        }
        self.expect(P::RBrace)?;
        Ok(Expr::new(pos, ExprKind::Object(props)))
    }

    /// O nome atual é um modificador (`get`, `set`, `async`, `static`) e não
    /// a própria chave?
    fn is_modifier(&mut self, kw: &str, class: bool) -> bool {
        if !self.is_kw(kw) {
            return false;
        }
        let (t, nl) = self.peek();
        if kw == "async" && nl {
            return false;
        }
        if class && nl && kw == "accessor" {
            return false;
        }
        !matches!(
            t,
            Tok::Eof | Tok::P(P::Comma | P::Colon | P::LParen | P::RBrace | P::Assign | P::Semi)
        )
    }

    fn parse_prop_key(&mut self, allow_private: bool) -> PResult<PropKey> {
        match self.take_tok() {
            Tok::Ident { name, .. } => {
                self.bump()?;
                Ok(PropKey::Name(name))
            }
            Tok::Str { value, .. } => {
                self.bump()?;
                Ok(PropKey::Str(value))
            }
            Tok::Num(n) => {
                self.bump()?;
                Ok(PropKey::Num(n))
            }
            Tok::BigInt(b) => {
                self.bump()?;
                Ok(PropKey::BigInt(b))
            }
            Tok::Private(n) if allow_private => {
                self.bump()?;
                Ok(PropKey::Private(n))
            }
            Tok::P(P::LBracket) => {
                self.bump()?;
                let e = self.parse_assign(false)?;
                self.expect(P::RBracket)?;
                Ok(PropKey::Computed(Box::new(e)))
            }
            t => {
                self.lx.tok = t;
                Err(self.unexpected_expecting("nome de propriedade"))
            }
        }
    }

    fn key_fn_name(&self, key: &PropKey) -> Option<Atom> {
        match key {
            PropKey::Name(n) => Some(n.clone()),
            PropKey::Private(n) => Some(Arc::from(format!("#{n}"))),
            _ => None,
        }
    }

    fn parse_obj_member(&mut self) -> PResult<ObjProp> {
        let start = self.pos();
        let mut is_async = false;
        let mut is_gen = false;
        let mut kind = MethodKind::Method;
        if self.is_modifier("async", false) {
            self.bump()?;
            is_async = true;
        }
        if self.eat(P::Star)? {
            is_gen = true;
        }
        if !is_async && !is_gen {
            if self.is_modifier("get", false) {
                self.bump()?;
                kind = MethodKind::Get;
            } else if self.is_modifier("set", false) {
                self.bump()?;
                kind = MethodKind::Set;
            }
        }
        let key_is_ident = matches!(self.lx.tok, Tok::Ident { .. });
        let key = self.parse_prop_key(false)?;
        if is_async || is_gen || kind != MethodKind::Method || self.is(P::LParen) {
            let flags = FnFlags {
                is_async,
                is_generator: is_gen,
                is_method: true,
                is_getter: kind == MethodKind::Get,
                is_setter: kind == MethodKind::Set,
                ..Default::default()
            };
            let name = self.key_fn_name(&key);
            let f = self.parse_function_rest(start, name, flags)?;
            return Ok(ObjProp::Method(key, kind, f));
        }
        if self.eat(P::Colon)? {
            let v = self.parse_assign(false)?;
            return Ok(ObjProp::KeyValue(key, v));
        }
        if let (PropKey::Name(n), true) = (&key, key_is_ident) {
            if self.is_reserved(n) {
                return Err(self.err_at(start, "Unexpected reserved word"));
            }
            let n = n.clone();
            if self.eat(P::Assign)? {
                let d = self.parse_assign(false)?;
                return Ok(ObjProp::CoverInit(n, Box::new(d), start));
            }
            return Ok(ObjProp::Shorthand(n, start));
        }
        Err(self.unexpected_expecting("':'"))
    }

    fn parse_paren(&mut self, pos: u32) -> PResult<Expr> {
        self.bump()?;
        let mut items: Vec<ArrayElem> = Vec::new();
        let mut params_only = false;
        if self.eat(P::RParen)? {
            params_only = true;
        } else {
            loop {
                if self.eat(P::Ellipsis)? {
                    items.push(ArrayElem::Spread(self.parse_assign(false)?));
                    params_only = true;
                    self.expect(P::RParen)?;
                    break;
                }
                items.push(ArrayElem::Expr(self.parse_assign(false)?));
                if self.eat(P::Comma)? {
                    if self.eat(P::RParen)? {
                        params_only = true;
                        break;
                    }
                    continue;
                }
                self.expect(P::RParen)?;
                break;
            }
        }
        if params_only {
            if !self.is(P::Arrow) {
                return Err(self.unexpected_expecting("'=>'"));
            }
            return Ok(Expr::new(pos, ExprKind::ArrowParams(items)));
        }
        let mut exprs: Vec<Expr> = items
            .into_iter()
            .map(|i| match i {
                ArrayElem::Expr(e) => e,
                ArrayElem::Spread(e) => e,
            })
            .collect();
        let inner = if exprs.len() == 1 {
            exprs.pop().unwrap()
        } else {
            let p = exprs[0].pos;
            Expr::new(p, ExprKind::Seq(exprs))
        };
        Ok(Expr::new(pos, ExprKind::Paren(Box::new(inner))))
    }

    // --------------------------------------------------------------- arrows

    fn arrow_from(&mut self, lhs: Expr, start: u32, no_in: bool) -> PResult<Expr> {
        let _ = no_in;
        let mut is_async = false;
        let items: Vec<ArrayElem> = match lhs.kind {
            ExprKind::Ident(n) => {
                if self.is_reserved(&n) {
                    return Err(self.err_at(lhs.pos, "Unexpected eval or arguments in strict mode"));
                }
                vec![ArrayElem::Expr(Expr::new(lhs.pos, ExprKind::Ident(n)))]
            }
            ExprKind::Paren(inner) => match inner.kind {
                ExprKind::Seq(list) => list.into_iter().map(ArrayElem::Expr).collect(),
                _ => vec![ArrayElem::Expr(*inner)],
            },
            ExprKind::ArrowParams(items) => items,
            ExprKind::Call {
                callee,
                args,
                optional: false,
            } if self.async_call_pos == Some(lhs.pos)
                && matches!(&callee.kind, ExprKind::Ident(n) if &**n == "async") =>
            {
                is_async = true;
                args
            }
            _ => return Err(self.err_at(lhs.pos, "Malformed arrow function parameter list")),
        };
        let mut params = Vec::new();
        let mut rest = None;
        let n = items.len();
        for (i, it) in items.into_iter().enumerate() {
            match it {
                ArrayElem::Expr(e) => params.push(self.to_pattern(e, true)?),
                ArrayElem::Spread(e) => {
                    if i + 1 != n {
                        return Err(
                            self.err_at(e.pos, "Rest parameter must be last formal parameter")
                        );
                    }
                    rest = Some(self.to_pattern(e, true)?);
                }
            }
        }
        self.arrow_body(start, params, rest, is_async, no_in)
    }

    fn arrow_body(
        &mut self,
        start: u32,
        params: Vec<Pattern>,
        rest: Option<Pattern>,
        is_async: bool,
        no_in: bool,
    ) -> PResult<Expr> {
        self.expect(P::Arrow)?;
        let saved = self.ctx;
        self.ctx.await_kw = is_async;
        self.ctx.yield_kw = false;
        self.ctx.in_function = true;
        self.ctx.in_params = false;
        let simple = rest.is_none() && params.iter().all(|p| matches!(p, Pattern::Ident(..)));
        let body = if self.is(P::LBrace) {
            self.bump()?;
            let b = self.parse_stmt_list(true, true);
            let b = match b {
                Ok(b) => b,
                Err(e) => {
                    self.ctx = saved;
                    return Err(e);
                }
            };
            let r = self.expect(P::RBrace);
            if let Err(e) = r {
                self.ctx = saved;
                return Err(e);
            }
            FnBody::Block(b)
        } else {
            match self.parse_assign(no_in) {
                Ok(e) => FnBody::Expr(Box::new(e)),
                Err(e) => {
                    self.ctx = saved;
                    return Err(e);
                }
            }
        };
        let strict = self.ctx.strict;
        self.ctx = saved;
        let f = Function {
            name: None,
            params,
            rest,
            body,
            flags: FnFlags {
                is_async,
                is_arrow: true,
                strict,
                simple_params: simple,
                derived_this: saved.in_derived,
                ..Default::default()
            },
            start,
            end: self.lx.prev_end as u32,
        };
        Ok(Expr::new(start, ExprKind::Arrow(Arc::new(f))))
    }

    // -------------------------------------------------------------- padrões

    /// Converte expressão (gramática de cobertura) em padrão.
    fn to_pattern(&self, e: Expr, binding: bool) -> PResult<Pattern> {
        let pos = e.pos;
        match e.kind {
            ExprKind::Ident(n) => {
                if binding && self.is_reserved(&n) {
                    return Err(self.err_at(pos, "Unexpected eval or arguments in strict mode"));
                }
                Ok(Pattern::Ident(n, pos))
            }
            ExprKind::Paren(inner) if !binding => match inner.kind {
                ExprKind::Ident(_) | ExprKind::Member { .. } | ExprKind::Paren(_) => {
                    self.to_pattern(*inner, false)
                }
                _ => Err(self.err_at(pos, "Invalid left-hand side in assignment")),
            },
            ExprKind::Member {
                optional: false, ..
            } if !binding => Ok(Pattern::Expr(Box::new(Expr::new(pos, e.kind)))),
            ExprKind::Array(elems) => {
                let mut out = Vec::new();
                let mut rest = None;
                let n = elems.len();
                for (i, el) in elems.into_iter().enumerate() {
                    match el {
                        None => out.push(None),
                        Some(ArrayElem::Expr(e)) => out.push(Some(self.to_pattern(e, binding)?)),
                        Some(ArrayElem::Spread(e)) => {
                            if i + 1 != n {
                                return Err(self.err_at(e.pos, "Rest element must be last element"));
                            }
                            rest = Some(Box::new(self.to_pattern(e, binding)?));
                        }
                    }
                }
                Ok(Pattern::Array { elems: out, rest })
            }
            ExprKind::Object(props) => {
                let mut out = Vec::new();
                let mut rest = None;
                let n = props.len();
                for (i, p) in props.into_iter().enumerate() {
                    match p {
                        ObjProp::KeyValue(key, v) => out.push(PatProp {
                            key,
                            value: self.to_pattern(v, binding)?,
                        }),
                        ObjProp::Shorthand(name, p) => out.push(PatProp {
                            key: PropKey::Name(name.clone()),
                            value: Pattern::Ident(name, p),
                        }),
                        ObjProp::CoverInit(name, d, p) => out.push(PatProp {
                            key: PropKey::Name(name.clone()),
                            value: Pattern::Default(Box::new(Pattern::Ident(name, p)), d),
                        }),
                        ObjProp::Spread(e) => {
                            if i + 1 != n {
                                return Err(self.err_at(e.pos, "Rest element must be last element"));
                            }
                            rest = Some(Box::new(self.to_pattern(e, binding)?));
                        }
                        ObjProp::Method(..) => {
                            return Err(self.err_at(pos, "Invalid destructuring assignment target"))
                        }
                    }
                }
                Ok(Pattern::Object { props: out, rest })
            }
            ExprKind::Assign {
                op: AssignOp::Assign,
                target,
                value,
            } => Ok(Pattern::Default(target, value)),
            _ => Err(self.err_at(pos, "Invalid left-hand side in assignment")),
        }
    }

    fn check_simple_target(&self, e: &Expr) -> PResult<()> {
        match &e.unparen().kind {
            ExprKind::Ident(_)
            | ExprKind::Member {
                optional: false, ..
            } => Ok(()),
            _ => Err(self.err_at(e.pos, "Invalid left-hand side in assignment")),
        }
    }

    fn simple_target(&self, e: Expr) -> PResult<Pattern> {
        self.check_simple_target(&e)?;
        let mut e = e;
        while let ExprKind::Paren(inner) = e.kind {
            e = *inner;
        }
        match e.kind {
            ExprKind::Ident(n) => Ok(Pattern::Ident(n, e.pos)),
            kind => Ok(Pattern::Expr(Box::new(Expr::new(e.pos, kind)))),
        }
    }

    fn parse_binding_target(&mut self) -> PResult<Pattern> {
        self.check_nesting()?;
        let pos = self.pos();
        match self.lx.tok {
            Tok::P(P::LBracket) => {
                self.bump()?;
                let mut elems = Vec::new();
                let mut rest = None;
                loop {
                    if self.is(P::RBracket) {
                        break;
                    }
                    if self.eat(P::Comma)? {
                        elems.push(None);
                        continue;
                    }
                    if self.eat(P::Ellipsis)? {
                        rest = Some(Box::new(self.parse_binding_target()?));
                        break;
                    }
                    elems.push(Some(self.parse_binding_element()?));
                    if !self.eat(P::Comma)? {
                        break;
                    }
                }
                self.expect(P::RBracket)?;
                Ok(Pattern::Array { elems, rest })
            }
            Tok::P(P::LBrace) => {
                self.bump()?;
                let mut props = Vec::new();
                let mut rest = None;
                loop {
                    if self.is(P::RBrace) {
                        break;
                    }
                    if self.eat(P::Ellipsis)? {
                        let p = self.pos();
                        rest = Some(Box::new(Pattern::Ident(self.binding_ident()?, p)));
                        break;
                    }
                    let kpos = self.pos();
                    let key_is_ident = matches!(self.lx.tok, Tok::Ident { .. });
                    let key = self.parse_prop_key(false)?;
                    let value = if self.eat(P::Colon)? {
                        self.parse_binding_element()?
                    } else {
                        let PropKey::Name(n) = &key else {
                            return Err(self.unexpected_expecting("':'"));
                        };
                        if !key_is_ident || self.is_reserved(n) {
                            return Err(
                                self.err_at(kpos, "Unexpected eval or arguments in strict mode")
                            );
                        }
                        let target = Pattern::Ident(n.clone(), kpos);
                        if self.eat(P::Assign)? {
                            Pattern::Default(Box::new(target), Box::new(self.parse_assign(false)?))
                        } else {
                            target
                        }
                    };
                    props.push(PatProp { key, value });
                    if !self.eat(P::Comma)? {
                        break;
                    }
                }
                self.expect(P::RBrace)?;
                Ok(Pattern::Object { props, rest })
            }
            _ => Ok(Pattern::Ident(self.binding_ident()?, pos)),
        }
    }

    fn parse_binding_element(&mut self) -> PResult<Pattern> {
        let t = self.parse_binding_target()?;
        if self.eat(P::Assign)? {
            let d = self.parse_assign(false)?;
            return Ok(Pattern::Default(Box::new(t), Box::new(d)));
        }
        Ok(t)
    }

    // -------------------------------------------------------------- funções

    /// `[async] function [*] [nome] (...) {...}` a partir do token atual.
    fn parse_function(
        &mut self,
        start: u32,
        is_async: bool,
        name_optional: bool,
    ) -> PResult<Arc<Function>> {
        if is_async {
            self.bump()?;
        }
        self.expect_kw("function")?;
        let is_generator = self.eat(P::Star)?;
        let name = if matches!(self.lx.tok, Tok::Ident { .. }) {
            // O nome de uma expressão de função usa o contexto dela.
            let saved = self.ctx;
            if name_optional {
                self.ctx.yield_kw = is_generator;
                self.ctx.await_kw = is_async;
            }
            let n = self.binding_ident();
            self.ctx = saved;
            Some(n?)
        } else if name_optional {
            None
        } else {
            return Err(self.unexpected_expecting("nome da função"));
        };
        let flags = FnFlags {
            is_async,
            is_generator,
            named_expr: name_optional && name.is_some(),
            ..Default::default()
        };
        self.parse_function_rest(start, name, flags)
    }

    /// Parâmetros e corpo, com o contexto da nova função.
    fn parse_function_rest(
        &mut self,
        start: u32,
        name: Option<Atom>,
        mut flags: FnFlags,
    ) -> PResult<Arc<Function>> {
        let saved = self.ctx;
        self.ctx.yield_kw = flags.is_generator;
        self.ctx.await_kw = flags.is_async;
        self.ctx.in_function = true;
        self.ctx.in_derived = flags.is_derived_constructor;
        let r = (|| {
            self.expect(P::LParen)?;
            let mut params = Vec::new();
            let mut rest = None;
            self.ctx.in_params = true;
            while !self.is(P::RParen) {
                if self.eat(P::Ellipsis)? {
                    rest = Some(self.parse_binding_target()?);
                    break;
                }
                params.push(self.parse_binding_element()?);
                if !self.eat(P::Comma)? {
                    break;
                }
            }
            self.ctx.in_params = false;
            self.expect(P::RParen)?;
            self.expect(P::LBrace)?;
            let body = self.parse_stmt_list(true, true)?;
            if !self.is(P::RBrace) {
                return Err(self.unexpected_expecting("'}'"));
            }
            Ok((params, rest, body))
        })();
        let strict = self.ctx.strict;
        self.ctx = saved;
        let (params, rest, body) = r?;
        let end = self.lx.end as u32;
        self.bump()?; // `}`
        flags.strict = strict;
        flags.simple_params =
            rest.is_none() && params.iter().all(|p| matches!(p, Pattern::Ident(..)));
        Ok(Arc::new(Function {
            name,
            params,
            rest,
            body: FnBody::Block(body),
            flags,
            start,
            end,
        }))
    }

    // -------------------------------------------------------------- classes

    fn parse_class(&mut self, start: u32, name_required: bool) -> PResult<Arc<Class>> {
        self.bump()?; // `class`
        let saved_strict = self.ctx.strict;
        self.ctx.strict = true;
        let r = self.parse_class_inner(start, name_required);
        self.ctx.strict = saved_strict;
        r
    }

    fn parse_class_inner(&mut self, start: u32, name_required: bool) -> PResult<Arc<Class>> {
        let name = if matches!(self.lx.tok, Tok::Ident { .. }) && !self.is_kw("extends") {
            Some(self.binding_ident()?)
        } else if name_required {
            return Err(self.unexpected_expecting("nome da classe"));
        } else {
            None
        };
        let superclass = if self.eat_kw("extends")? {
            Some(Box::new(self.parse_lhs()?))
        } else {
            None
        };
        self.expect(P::LBrace)?;
        let mut constructor = None;
        let mut members = Vec::new();
        while !self.is(P::RBrace) {
            if self.eat(P::Semi)? {
                continue;
            }
            let mut mstart = self.pos();
            let mut is_static = false;
            if self.is_modifier("static", true) || (self.is_kw("static") && self.peek_is(P::LBrace))
            {
                self.bump()?;
                is_static = true;
                if self.is(P::LBrace) {
                    let f = self.parse_static_block(mstart)?;
                    members.push(ClassMember {
                        is_static: true,
                        key: PropKey::Name(Arc::from("")),
                        kind: ClassMemberKind::StaticBlock(f),
                    });
                    continue;
                }
                // O texto do método (toString) começa depois de `static`.
                mstart = self.pos();
            }
            let mut is_async = false;
            let mut is_gen = false;
            let mut kind = MethodKind::Method;
            let mut accessor = false;
            if self.is_modifier("async", true) {
                self.bump()?;
                is_async = true;
            }
            if self.eat(P::Star)? {
                is_gen = true;
            }
            if !is_async && !is_gen {
                if self.is_modifier("get", true) {
                    self.bump()?;
                    kind = MethodKind::Get;
                } else if self.is_modifier("set", true) {
                    self.bump()?;
                    kind = MethodKind::Set;
                } else if self.is_modifier("accessor", true) {
                    self.bump()?;
                    accessor = true;
                }
            }
            let key = self.parse_prop_key(true)?;
            if is_async || is_gen || kind != MethodKind::Method || self.is(P::LParen) {
                let is_ctor = !is_static
                    && kind == MethodKind::Method
                    && !is_async
                    && !is_gen
                    && match &key {
                        PropKey::Name(n) => &**n == "constructor",
                        PropKey::Str(s) => utf16_to_string(s) == "constructor",
                        _ => false,
                    };
                let flags = FnFlags {
                    is_async,
                    is_generator: is_gen,
                    is_method: true,
                    is_getter: kind == MethodKind::Get,
                    is_setter: kind == MethodKind::Set,
                    is_constructor: is_ctor,
                    is_derived_constructor: is_ctor && superclass.is_some(),
                    ..Default::default()
                };
                let fname = if is_ctor {
                    name.clone()
                } else {
                    self.key_fn_name(&key)
                };
                let f = self.parse_function_rest(mstart, fname, flags)?;
                if is_ctor {
                    constructor = Some(f);
                } else {
                    members.push(ClassMember {
                        is_static,
                        key,
                        kind: ClassMemberKind::Method(kind, f),
                    });
                }
                continue;
            }
            // Campo: `x = valor;`
            let init = if self.eat(P::Assign)? {
                let saved = self.ctx;
                self.ctx.in_function = true;
                self.ctx.in_derived = false;
                self.ctx.yield_kw = false;
                self.ctx.await_kw = false;
                let fstart = self.pos();
                let e = self.parse_assign(false);
                self.ctx = saved;
                let e = e?;
                Some(Arc::new(Function {
                    name: self.key_fn_name(&key),
                    params: Vec::new(),
                    rest: None,
                    body: FnBody::Expr(Box::new(e)),
                    flags: FnFlags {
                        is_method: true,
                        is_class_field_init: true,
                        strict: true,
                        simple_params: true,
                        ..Default::default()
                    },
                    start: fstart,
                    end: self.lx.prev_end as u32,
                }))
            } else {
                None
            };
            self.semicolon()?;
            members.push(ClassMember {
                is_static,
                key,
                kind: if accessor {
                    ClassMemberKind::Accessor(init)
                } else {
                    ClassMemberKind::Field(init)
                },
            });
        }
        let end = self.lx.end as u32;
        self.bump()?; // `}`
        Ok(Arc::new(Class {
            name,
            superclass,
            constructor,
            members,
            start,
            end,
        }))
    }

    fn parse_static_block(&mut self, start: u32) -> PResult<Arc<Function>> {
        let saved = self.ctx;
        self.ctx.in_function = false; // `return` é proibido
        self.ctx.in_derived = false;
        self.ctx.yield_kw = false;
        self.ctx.await_kw = false;
        let r = self.parse_block();
        self.ctx = saved;
        let body = r?;
        Ok(Arc::new(Function {
            name: None,
            params: Vec::new(),
            rest: None,
            body: FnBody::Block(body),
            flags: FnFlags {
                is_method: true,
                strict: true,
                simple_params: true,
                ..Default::default()
            },
            start,
            end: self.lx.prev_end as u32,
        }))
    }
}

#[derive(Clone, Copy)]
enum BinKind {
    B(BinOp),
    L(LogicalOp),
}
