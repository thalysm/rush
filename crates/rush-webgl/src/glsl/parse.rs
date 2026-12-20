//! Árvore sintática e analisador (descida recursiva) do GLSL ES 1.00/3.00.

use std::collections::HashSet;
use std::rc::Rc;

use super::lex::{Tok, Token, P};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prec {
    Low,
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Storage {
    #[default]
    None,
    Const,
    Attribute,
    Varying,
    Uniform,
    In,
    Out,
    InOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interp {
    Smooth,
    Flat,
}

#[derive(Clone, Debug, Default)]
pub struct Qual {
    pub storage: Storage,
    pub interp: Option<Interp>,
    pub invariant: bool,
    pub centroid: bool,
    pub layout: Vec<(Rc<str>, Option<i64>)>,
}

/// Tamanho de array na declaração: `[]` ou `[expr]`.
#[derive(Clone, Debug)]
pub enum ArrSize {
    Unsized,
    Sized(Box<Expr>),
}

#[derive(Clone, Debug)]
pub enum TypeSpec {
    /// Nome de tipo embutido ou de struct.
    Name(Rc<str>),
    Struct(Rc<StructDecl>),
}

#[derive(Clone, Debug)]
pub struct StructDecl {
    pub name: Option<Rc<str>>,
    pub fields: Vec<(FullType, Vec<(Rc<str>, Option<ArrSize>, u32)>)>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub struct FullType {
    pub qual: Qual,
    pub prec: Option<Prec>,
    pub spec: TypeSpec,
    /// `float[3] x` (GLSL ES 3.00).
    pub array: Option<ArrSize>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub struct VarDecl {
    pub name: Rc<str>,
    pub array: Option<ArrSize>,
    pub init: Option<Expr>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub ty: FullType,
    pub name: Option<Rc<str>>,
    pub array: Option<ArrSize>,
}

#[derive(Clone, Debug)]
pub struct FuncProto {
    pub ret: FullType,
    pub name: Rc<str>,
    pub params: Vec<Param>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub struct FuncDef {
    pub proto: FuncProto,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub struct Block {
    pub qual: Qual,
    pub name: Rc<str>,
    pub members: Vec<(FullType, Vec<(Rc<str>, Option<ArrSize>, u32)>)>,
    pub inst: Option<(Rc<str>, Option<ArrSize>)>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub enum Ext {
    Precision(Prec, Rc<str>, u32),
    Decl(Decl),
    Block(Block),
    Func(Rc<FuncDef>),
    Proto(FuncProto),
    /// `invariant gl_Position;`
    Invariant(Vec<Rc<str>>, u32),
}

#[derive(Clone, Debug)]
pub struct Decl {
    pub ty: FullType,
    pub vars: Vec<VarDecl>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Decl(Decl),
    Expr(Expr),
    Block(Vec<Stmt>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    For {
        init: Option<Box<Stmt>>,
        cond: Option<ForCond>,
        step: Option<Expr>,
        body: Box<Stmt>,
        line: u32,
    },
    While(ForCond, Box<Stmt>, u32),
    DoWhile(Box<Stmt>, Expr),
    Switch(Expr, Vec<Stmt>),
    Case(Expr),
    Default(u32),
    Break(u32),
    Continue(u32),
    Return(Option<Expr>, u32),
    Discard(u32),
    Empty,
    /// `precision mediump float;` dentro de função.
    Precision(Prec, Rc<str>, u32),
}

/// Condição de `for`/`while`: expressão ou declaração com inicializador.
#[derive(Clone, Debug)]
pub enum ForCond {
    Expr(Expr),
    Decl(FullType, Rc<str>, Expr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Un {
    Neg,
    Plus,
    Not,
    BitNot,
    PreInc,
    PreDec,
    PostInc,
    PostDec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Shl,
    Shr,
    And,
    Or,
    Xor,
    LAnd,
    LOr,
    LXor,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Ident(Rc<str>),
    Int(u32, bool),
    Float(f32),
    Bool(bool),
    Unary(Un, Box<Expr>),
    Binary(Bin, Box<Expr>, Box<Expr>),
    /// Atribuição (`None` = `=`, senão a operação composta).
    Assign(Option<Bin>, Box<Expr>, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Comma(Box<Expr>, Box<Expr>),
    /// Chamada de função ou construtor (`float[2](..)`: `array`).
    Call {
        name: Rc<str>,
        array: Option<Option<Box<Expr>>>,
        args: Vec<Expr>,
    },
    /// `T[n](...)` onde T é struct anônima não existe; struct nomeada usa `Call`.
    Field(Box<Expr>, Rc<str>),
    Index(Box<Expr>, Box<Expr>),
    /// `a.length()` (GLSL ES 3.00).
    Length(Box<Expr>),
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub line: u32,
}

/// Palavras reservadas (erro se usadas).
const RESERVED_COMMON: &[&str] = &[
    "asm",
    "class",
    "union",
    "enum",
    "typedef",
    "template",
    "this",
    "goto",
    "inline",
    "noinline",
    "volatile",
    "public",
    "static",
    "extern",
    "external",
    "interface",
    "long",
    "short",
    "double",
    "half",
    "fixed",
    "unsigned",
    "superp",
    "input",
    "output",
    "hvec2",
    "hvec3",
    "hvec4",
    "dvec2",
    "dvec3",
    "dvec4",
    "fvec2",
    "fvec3",
    "fvec4",
    "sampler1D",
    "sampler1DShadow",
    "sampler2DRect",
    "sampler3DRect",
    "sampler2DRectShadow",
    "sizeof",
    "cast",
    "namespace",
    "using",
];
const RESERVED_100: &[&str] = &[
    "packed",
    "switch",
    "default",
    "flat",
    "sampler3D",
    "sampler2DShadow",
];
const RESERVED_300: &[&str] = &[
    "attribute",
    "varying",
    "coherent",
    "restrict",
    "readonly",
    "writeonly",
    "resource",
    "atomic_uint",
    "noperspective",
    "patch",
    "sample",
    "subroutine",
    "common",
    "partition",
    "active",
    "filter",
    "image1D",
    "image2D",
    "image3D",
    "imageCube",
    "iimage1D",
    "iimage2D",
    "iimage3D",
    "iimageCube",
    "uimage1D",
    "uimage2D",
    "uimage3D",
    "uimageCube",
    "image1DArray",
    "image2DArray",
    "iimage1DArray",
    "iimage2DArray",
    "uimage1DArray",
    "uimage2DArray",
    "imageBuffer",
    "iimageBuffer",
    "uimageBuffer",
    "sampler1DArray",
    "sampler1DArrayShadow",
    "isampler1D",
    "isampler1DArray",
    "usampler1D",
    "usampler1DArray",
    "isampler2DRect",
    "usampler2DRect",
    "samplerBuffer",
    "isamplerBuffer",
    "usamplerBuffer",
    "sampler2DMS",
    "isampler2DMS",
    "usampler2DMS",
    "sampler2DMSArray",
    "isampler2DMSArray",
    "usampler2DMSArray",
    "trunc",
    "packed",
];

const TYPES_100: &[&str] = &[
    "void",
    "bool",
    "int",
    "float",
    "vec2",
    "vec3",
    "vec4",
    "bvec2",
    "bvec3",
    "bvec4",
    "ivec2",
    "ivec3",
    "ivec4",
    "mat2",
    "mat3",
    "mat4",
    "sampler2D",
    "samplerCube",
];
const TYPES_300: &[&str] = &[
    "uint",
    "uvec2",
    "uvec3",
    "uvec4",
    "mat2x2",
    "mat2x3",
    "mat2x4",
    "mat3x2",
    "mat3x3",
    "mat3x4",
    "mat4x2",
    "mat4x3",
    "mat4x4",
    "sampler3D",
    "sampler2DArray",
    "sampler2DShadow",
    "samplerCubeShadow",
    "sampler2DArrayShadow",
    "isampler2D",
    "isampler3D",
    "isamplerCube",
    "isampler2DArray",
    "usampler2D",
    "usampler3D",
    "usamplerCube",
    "usampler2DArray",
];

pub type PErr = (u32, String);

pub struct Parser {
    toks: Vec<Token>,
    i: usize,
    pub version: u32,
    structs: Vec<HashSet<Rc<str>>>,
    /// Extensão `GL_EXT_shader_texture_lod`... não afeta a sintaxe.
    last_line: u32,
}

fn perr<T>(line: u32, m: impl Into<String>) -> Result<T, PErr> {
    Err((line, m.into()))
}

impl Parser {
    pub fn new(toks: Vec<Token>, version: u32) -> Parser {
        let last_line = toks.last().map_or(1, |t| t.line);
        Parser {
            toks,
            i: 0,
            version,
            structs: vec![HashSet::new()],
            last_line,
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.toks.get(self.i)
    }

    fn peek_at(&self, k: usize) -> Option<&Token> {
        self.toks.get(self.i + k)
    }

    fn line(&self) -> u32 {
        self.peek().map_or(self.last_line, |t| t.line)
    }

    fn is(&self, p: P) -> bool {
        self.peek().is_some_and(|t| t.is(p))
    }

    fn is_kw(&self, k: &str) -> bool {
        self.peek()
            .and_then(|t| t.ident())
            .is_some_and(|s| &**s == k)
    }

    fn eat(&mut self, p: P) -> bool {
        if self.is(p) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, k: &str) -> bool {
        if self.is_kw(k) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, p: P) -> Result<(), PErr> {
        if self.eat(p) {
            Ok(())
        } else {
            let got = self.peek().map_or("end of file".to_string(), Token::text);
            perr(
                self.line(),
                format!("'{got}' : syntax error, expected '{}'", p.text()),
            )
        }
    }

    pub fn is_type_name(&self, s: &str) -> bool {
        TYPES_100.contains(&s)
            || (self.version >= 300 && TYPES_300.contains(&s))
            || self.structs.iter().any(|sc| sc.contains(s))
    }

    fn is_qual_kw(&self, s: &str) -> bool {
        matches!(
            s,
            "const"
                | "uniform"
                | "invariant"
                | "highp"
                | "mediump"
                | "lowp"
                | "in"
                | "out"
                | "inout"
        ) || (self.version < 300 && matches!(s, "attribute" | "varying"))
            || (self.version >= 300 && matches!(s, "centroid" | "flat" | "smooth" | "layout"))
    }

    fn check_reserved(&self, s: &str, line: u32) -> Result<(), PErr> {
        let res = RESERVED_COMMON.contains(&s)
            || (self.version < 300 && RESERVED_100.contains(&s))
            || (self.version >= 300 && RESERVED_300.contains(&s));
        if res {
            return perr(line, format!("'{s}' : Illegal use of reserved word"));
        }
        if s.starts_with("gl_") {
            return perr(
                line,
                format!("'{s}' : identifiers starting with \"gl_\" are reserved"),
            );
        }
        if s.starts_with("webgl_") || s.starts_with("_webgl_") {
            return perr(
                line,
                format!("'{s}' : identifiers starting with \"webgl_\" are reserved"),
            );
        }
        if s.contains("__") {
            return perr(
                line,
                format!(
                    "'{s}' : identifiers containing two consecutive underscores (__) are reserved"
                ),
            );
        }
        let max = if self.version >= 300 { 1024 } else { 256 };
        if s.len() > max {
            return perr(
                line,
                format!("'{s}' : identifier exceeds the maximum length"),
            );
        }
        Ok(())
    }

    /// Identificador novo (nome declarado).
    fn decl_ident(&mut self) -> Result<Rc<str>, PErr> {
        let line = self.line();
        let Some(id) = self.peek().and_then(|t| t.ident()).cloned() else {
            let got = self.peek().map_or("end of file".to_string(), Token::text);
            return perr(line, format!("'{got}' : syntax error, expected identifier"));
        };
        if is_keyword(&id, self.version)
            || self.is_type_name(&id) && !self.structs.iter().any(|s| s.contains(&id))
        {
            return perr(line, format!("'{id}' : syntax error"));
        }
        self.check_reserved(&id, line)?;
        self.i += 1;
        Ok(id)
    }

    // --------------------------------------------------------- topo

    pub fn translation_unit(&mut self) -> Result<Vec<Ext>, PErr> {
        let mut out = Vec::new();
        while self.peek().is_some() {
            if self.eat(P::Semi) {
                continue;
            }
            out.push(self.external()?);
        }
        Ok(out)
    }

    fn external(&mut self) -> Result<Ext, PErr> {
        let line = self.line();
        if self.is_kw("precision") {
            let (p, t, l) = self.precision_stmt()?;
            return Ok(Ext::Precision(p, t, l));
        }
        // `invariant gl_Position;`
        if self.is_kw("invariant")
            && self
                .peek_at(1)
                .and_then(|t| t.ident())
                .is_some_and(|s| !self.is_type_name(s) && !self.is_qual_kw(s))
        {
            self.i += 1;
            let mut names = Vec::new();
            loop {
                let id = self
                    .peek()
                    .and_then(|t| t.ident())
                    .cloned()
                    .ok_or((line, "'invariant' : syntax error".to_string()))?;
                self.i += 1;
                names.push(id);
                if !self.eat(P::Comma) {
                    break;
                }
            }
            self.expect(P::Semi)?;
            return Ok(Ext::Invariant(names, line));
        }
        let ty = self.full_type()?;
        // Bloco de uniforms: `uniform Nome { ... } inst;`
        if ty.qual.storage == Storage::Uniform
            && matches!(&ty.spec, TypeSpec::Name(n) if !self.is_type_name(n))
            && self.is(P::LBrace)
        {
            let TypeSpec::Name(name) = ty.spec.clone() else {
                unreachable!()
            };
            if self.version < 300 {
                return perr(
                    line,
                    format!("'{name}' : uniform blocks require GLSL ES 3.00"),
                );
            }
            self.i += 1;
            let mut members = Vec::new();
            while !self.eat(P::RBrace) {
                let mt = self.full_type()?;
                let mut names = Vec::new();
                loop {
                    let l = self.line();
                    let id = self.decl_ident()?;
                    let arr = self.opt_array()?;
                    names.push((id, arr, l));
                    if !self.eat(P::Comma) {
                        break;
                    }
                }
                self.expect(P::Semi)?;
                members.push((mt, names));
            }
            let inst = if let Some(id) = self.peek().and_then(|t| t.ident()).cloned() {
                self.check_reserved(&id, line)?;
                self.i += 1;
                let arr = self.opt_array()?;
                Some((id, arr))
            } else {
                None
            };
            self.expect(P::Semi)?;
            return Ok(Ext::Block(Block {
                qual: ty.qual,
                name,
                members,
                inst,
                line,
            }));
        }
        if let TypeSpec::Name(n) = &ty.spec {
            if !self.is_type_name(n) {
                return perr(ty.line, format!("'{n}' : syntax error"));
            }
        }
        // Só a declaração de struct: `struct S { ... };`
        if self.eat(P::Semi) {
            return Ok(Ext::Decl(Decl {
                ty,
                vars: Vec::new(),
                line,
            }));
        }
        let name_line = self.line();
        let name = self.decl_ident()?;
        if self.is(P::LParen) {
            let proto = self.func_proto_rest(ty, name, name_line)?;
            if self.eat(P::Semi) {
                return Ok(Ext::Proto(proto));
            }
            if !self.is(P::LBrace) {
                return perr(self.line(), "syntax error, expected '{' or ';'");
            }
            self.structs.push(HashSet::new());
            self.i += 1;
            let body = self.stmts_until_rbrace()?;
            self.structs.pop();
            return Ok(Ext::Func(Rc::new(FuncDef { proto, body })));
        }
        let d = self.decl_rest(ty, name, name_line)?;
        Ok(Ext::Decl(d))
    }

    fn precision_stmt(&mut self) -> Result<(Prec, Rc<str>, u32), PErr> {
        let line = self.line();
        self.i += 1;
        let p = self.prec_kw().ok_or((
            line,
            "'precision' : syntax error, expected precision qualifier".to_string(),
        ))?;
        let t = self
            .peek()
            .and_then(|t| t.ident())
            .cloned()
            .ok_or((line, "'precision' : syntax error".to_string()))?;
        self.i += 1;
        self.expect(P::Semi)?;
        Ok((p, t, line))
    }

    fn prec_kw(&mut self) -> Option<Prec> {
        let p = match self.peek().and_then(|t| t.ident()).map(|s| &**s) {
            Some("highp") => Prec::High,
            Some("mediump") => Prec::Medium,
            Some("lowp") => Prec::Low,
            _ => return None,
        };
        self.i += 1;
        Some(p)
    }

    fn func_proto_rest(
        &mut self,
        ret: FullType,
        name: Rc<str>,
        line: u32,
    ) -> Result<FuncProto, PErr> {
        self.expect(P::LParen)?;
        let mut params = Vec::new();
        if self.is_kw("void") && self.peek_at(1).is_some_and(|t| t.is(P::RParen)) {
            self.i += 1;
        }
        if !self.eat(P::RParen) {
            loop {
                let ty = self.full_type()?;
                let (pname, arr) = if let Some(id) = self.peek().and_then(|t| t.ident()).cloned() {
                    let l = self.line();
                    self.check_reserved(&id, l)?;
                    self.i += 1;
                    (Some(id), self.opt_array()?)
                } else {
                    (None, self.opt_array()?)
                };
                params.push(Param {
                    ty,
                    name: pname,
                    array: arr,
                });
                if self.eat(P::RParen) {
                    break;
                }
                self.expect(P::Comma)?;
            }
        }
        Ok(FuncProto {
            ret,
            name,
            params,
            line,
        })
    }

    fn opt_array(&mut self) -> Result<Option<ArrSize>, PErr> {
        if !self.eat(P::LBracket) {
            return Ok(None);
        }
        if self.eat(P::RBracket) {
            return Ok(Some(ArrSize::Unsized));
        }
        let e = self.expr()?;
        self.expect(P::RBracket)?;
        if self.is(P::LBracket) {
            return perr(self.line(), "'[' : arrays of arrays are not supported");
        }
        Ok(Some(ArrSize::Sized(Box::new(e))))
    }

    fn decl_rest(&mut self, ty: FullType, first: Rc<str>, line: u32) -> Result<Decl, PErr> {
        let mut vars = Vec::new();
        let mut name = first;
        let mut l = line;
        loop {
            let arr = self.opt_array()?;
            let init = if self.eat(P::Assign) {
                Some(self.assign_expr()?)
            } else {
                None
            };
            vars.push(VarDecl {
                name,
                array: arr,
                init,
                line: l,
            });
            if !self.eat(P::Comma) {
                break;
            }
            l = self.line();
            name = self.decl_ident()?;
        }
        self.expect(P::Semi)?;
        Ok(Decl { ty, vars, line })
    }

    /// Qualificadores + precisão + especificador de tipo (+ `[n]` no 3.00).
    fn full_type(&mut self) -> Result<FullType, PErr> {
        let line = self.line();
        let mut q = Qual::default();
        let mut prec = None;
        while let Some(id) = self.peek().and_then(|t| t.ident()).cloned() {
            let set_storage = |q: &mut Qual, s: Storage| -> Result<(), PErr> {
                if q.storage != Storage::None {
                    return perr(line, format!("'{id}' : multiple storage qualifiers"));
                }
                q.storage = s;
                Ok(())
            };
            match &*id {
                "const" => set_storage(&mut q, Storage::Const)?,
                "uniform" => set_storage(&mut q, Storage::Uniform)?,
                "attribute" if self.version < 300 => set_storage(&mut q, Storage::Attribute)?,
                "varying" if self.version < 300 => set_storage(&mut q, Storage::Varying)?,
                // `const in` (parâmetro): `in` é o padrão, fica `const`.
                "in" if q.storage == Storage::Const => {}
                "in" => set_storage(&mut q, Storage::In)?,
                "out" => set_storage(&mut q, Storage::Out)?,
                "inout" => set_storage(&mut q, Storage::InOut)?,
                "invariant" => q.invariant = true,
                "centroid" if self.version >= 300 => q.centroid = true,
                "flat" if self.version >= 300 => q.interp = Some(Interp::Flat),
                "smooth" if self.version >= 300 => q.interp = Some(Interp::Smooth),
                "highp" | "mediump" | "lowp" => {
                    prec = self.prec_kw();
                    continue;
                }
                "layout" if self.version >= 300 => {
                    self.i += 1;
                    self.expect(P::LParen)?;
                    loop {
                        let k = self
                            .peek()
                            .and_then(|t| t.ident())
                            .cloned()
                            .ok_or((line, "'layout' : syntax error".to_string()))?;
                        self.i += 1;
                        let v = if self.eat(P::Assign) {
                            match self.peek().map(|t| &t.tok) {
                                Some(Tok::Int(v, _)) => {
                                    let v = *v as i64;
                                    self.i += 1;
                                    Some(v)
                                }
                                _ => return perr(line, "'layout' : expected integer value"),
                            }
                        } else {
                            None
                        };
                        q.layout.push((k, v));
                        if self.eat(P::RParen) {
                            break;
                        }
                        self.expect(P::Comma)?;
                    }
                    continue;
                }
                _ => break,
            }
            self.i += 1;
        }
        let spec_line = self.line();
        let spec = if self.eat_kw("struct") {
            TypeSpec::Struct(Rc::new(self.struct_body(spec_line)?))
        } else {
            let Some(id) = self.peek().and_then(|t| t.ident()).cloned() else {
                let got = self.peek().map_or("end of file".to_string(), Token::text);
                return perr(spec_line, format!("'{got}' : syntax error"));
            };
            // Nome de bloco de uniforms: aceito aqui, checado pelo chamador.
            if !self.is_type_name(&id)
                && !(q.storage == Storage::Uniform
                    && self.peek_at(1).is_some_and(|t| t.is(P::LBrace)))
            {
                if is_keyword(&id, self.version) || RESERVED_COMMON.contains(&&*id) {
                    return perr(spec_line, format!("'{id}' : syntax error"));
                }
                return perr(
                    spec_line,
                    format!("'{id}' : no matching type found (syntax error)"),
                );
            }
            self.i += 1;
            TypeSpec::Name(id)
        };
        let array = if self.version >= 300 && self.is(P::LBracket) {
            self.opt_array()?
        } else {
            None
        };
        Ok(FullType {
            qual: q,
            prec,
            spec,
            array,
            line,
        })
    }

    fn struct_body(&mut self, line: u32) -> Result<StructDecl, PErr> {
        let name = if self.peek().and_then(|t| t.ident()).is_some() {
            let id = self.decl_ident()?;
            Some(id)
        } else {
            None
        };
        self.expect(P::LBrace)?;
        let mut fields = Vec::new();
        while !self.eat(P::RBrace) {
            let ft = self.full_type()?;
            if ft.qual.storage != Storage::None || ft.qual.invariant || !ft.qual.layout.is_empty() {
                return perr(ft.line, "'struct' : struct members can't have qualifiers");
            }
            let mut names = Vec::new();
            loop {
                let l = self.line();
                let id = self.decl_ident()?;
                let arr = self.opt_array()?;
                names.push((id, arr, l));
                if !self.eat(P::Comma) {
                    break;
                }
            }
            self.expect(P::Semi)?;
            fields.push((ft, names));
        }
        if fields.is_empty() {
            return perr(line, "'struct' : structure has no fields");
        }
        if let Some(n) = &name {
            self.structs.last_mut().unwrap().insert(n.clone());
        }
        Ok(StructDecl { name, fields, line })
    }

    // --------------------------------------------------------- comandos

    fn stmts_until_rbrace(&mut self) -> Result<Vec<Stmt>, PErr> {
        let mut out = Vec::new();
        loop {
            if self.eat(P::RBrace) {
                return Ok(out);
            }
            if self.peek().is_none() {
                return perr(self.line(), "'' : syntax error, unexpected end of file");
            }
            out.push(self.stmt()?);
        }
    }

    /// Começo de declaração: qualificador, tipo seguido de identificador ou
    /// de `[` (array de tipo), ou `struct`.
    fn starts_decl(&self) -> bool {
        let Some(id) = self.peek().and_then(|t| t.ident()) else {
            return false;
        };
        if self.is_qual_kw(id) || &**id == "struct" {
            return true;
        }
        if !self.is_type_name(id) {
            return false;
        }
        match self.peek_at(1) {
            Some(t) if t.ident().is_some() => true,
            Some(t) if t.is(P::LBracket) => {
                // `float[2] a` (declaração) vs `float[2](..)` (construtor).
                let mut k = 2;
                let mut depth = 1;
                while let Some(t) = self.peek_at(k) {
                    if t.is(P::LBracket) {
                        depth += 1;
                    } else if t.is(P::RBracket) {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    k += 1;
                }
                self.peek_at(k + 1).is_some_and(|t| t.ident().is_some())
            }
            _ => false,
        }
    }

    fn stmt(&mut self) -> Result<Stmt, PErr> {
        let line = self.line();
        if self.eat(P::LBrace) {
            self.structs.push(HashSet::new());
            let b = self.stmts_until_rbrace();
            self.structs.pop();
            return Ok(Stmt::Block(b?));
        }
        if self.eat(P::Semi) {
            return Ok(Stmt::Empty);
        }
        if self.is_kw("precision") {
            let (p, t, l) = self.precision_stmt()?;
            return Ok(Stmt::Precision(p, t, l));
        }
        let kw = self.peek().and_then(|t| t.ident()).map(|s| s.to_string());
        match kw.as_deref() {
            Some("if") => {
                self.i += 1;
                self.expect(P::LParen)?;
                let c = self.expr()?;
                self.expect(P::RParen)?;
                let t = self.scoped_stmt()?;
                let e = if self.eat_kw("else") {
                    Some(Box::new(self.scoped_stmt()?))
                } else {
                    None
                };
                return Ok(Stmt::If(c, Box::new(t), e));
            }
            Some("for") => {
                self.i += 1;
                self.expect(P::LParen)?;
                self.structs.push(HashSet::new());
                let r = (|| {
                    let init = if self.eat(P::Semi) {
                        None
                    } else if self.starts_decl() {
                        let ty = self.full_type()?;
                        let l = self.line();
                        let name = self.decl_ident()?;
                        Some(Box::new(Stmt::Decl(self.decl_rest(ty, name, l)?)))
                    } else {
                        let e = self.expr()?;
                        self.expect(P::Semi)?;
                        Some(Box::new(Stmt::Expr(e)))
                    };
                    let cond = if self.is(P::Semi) {
                        None
                    } else {
                        Some(self.cond()?)
                    };
                    self.expect(P::Semi)?;
                    let step = if self.is(P::RParen) {
                        None
                    } else {
                        Some(self.expr()?)
                    };
                    self.expect(P::RParen)?;
                    let body = self.scoped_stmt()?;
                    Ok(Stmt::For {
                        init,
                        cond,
                        step,
                        body: Box::new(body),
                        line,
                    })
                })();
                self.structs.pop();
                return r;
            }
            Some("while") => {
                self.i += 1;
                self.expect(P::LParen)?;
                let c = self.cond()?;
                self.expect(P::RParen)?;
                let b = self.scoped_stmt()?;
                return Ok(Stmt::While(c, Box::new(b), line));
            }
            Some("do") => {
                self.i += 1;
                let b = self.scoped_stmt()?;
                if !self.eat_kw("while") {
                    return perr(self.line(), "syntax error, expected 'while'");
                }
                self.expect(P::LParen)?;
                let c = self.expr()?;
                self.expect(P::RParen)?;
                self.expect(P::Semi)?;
                return Ok(Stmt::DoWhile(Box::new(b), c));
            }
            Some("switch") if self.version >= 300 => {
                self.i += 1;
                self.expect(P::LParen)?;
                let e = self.expr()?;
                self.expect(P::RParen)?;
                self.expect(P::LBrace)?;
                self.structs.push(HashSet::new());
                let b = self.stmts_until_rbrace();
                self.structs.pop();
                return Ok(Stmt::Switch(e, b?));
            }
            Some("case") if self.version >= 300 => {
                self.i += 1;
                let e = self.expr()?;
                self.expect(P::Colon)?;
                return Ok(Stmt::Case(e));
            }
            Some("default") if self.version >= 300 => {
                self.i += 1;
                self.expect(P::Colon)?;
                return Ok(Stmt::Default(line));
            }
            Some("break") => {
                self.i += 1;
                self.expect(P::Semi)?;
                return Ok(Stmt::Break(line));
            }
            Some("continue") => {
                self.i += 1;
                self.expect(P::Semi)?;
                return Ok(Stmt::Continue(line));
            }
            Some("discard") => {
                self.i += 1;
                self.expect(P::Semi)?;
                return Ok(Stmt::Discard(line));
            }
            Some("return") => {
                self.i += 1;
                let e = if self.is(P::Semi) {
                    None
                } else {
                    Some(self.expr()?)
                };
                self.expect(P::Semi)?;
                return Ok(Stmt::Return(e, line));
            }
            _ => {}
        }
        if self.starts_decl() {
            let ty = self.full_type()?;
            if self.eat(P::Semi) {
                return Ok(Stmt::Decl(Decl {
                    ty,
                    vars: Vec::new(),
                    line,
                }));
            }
            let l = self.line();
            let name = self.decl_ident()?;
            return Ok(Stmt::Decl(self.decl_rest(ty, name, l)?));
        }
        let e = self.expr()?;
        self.expect(P::Semi)?;
        Ok(Stmt::Expr(e))
    }

    /// Corpo de if/for/while: um escopo novo mesmo sem chaves.
    fn scoped_stmt(&mut self) -> Result<Stmt, PErr> {
        self.structs.push(HashSet::new());
        let r = self.stmt();
        self.structs.pop();
        r
    }

    fn cond(&mut self) -> Result<ForCond, PErr> {
        if self.starts_decl() {
            let ty = self.full_type()?;
            let name = self.decl_ident()?;
            self.expect(P::Assign)?;
            let e = self.assign_expr()?;
            return Ok(ForCond::Decl(ty, name, e));
        }
        Ok(ForCond::Expr(self.expr()?))
    }

    // --------------------------------------------------------- expressões

    pub fn expr(&mut self) -> Result<Expr, PErr> {
        let mut e = self.assign_expr()?;
        while self.is(P::Comma) {
            let line = self.line();
            self.i += 1;
            let r = self.assign_expr()?;
            e = Expr {
                kind: ExprKind::Comma(Box::new(e), Box::new(r)),
                line,
            };
        }
        Ok(e)
    }

    fn assign_expr(&mut self) -> Result<Expr, PErr> {
        let lhs = self.cond_expr()?;
        let line = self.line();
        let op = match self.peek().map(|t| &t.tok) {
            Some(Tok::Punct(p)) => match p {
                P::Assign => Some(None),
                P::AddAssign => Some(Some(Bin::Add)),
                P::SubAssign => Some(Some(Bin::Sub)),
                P::MulAssign => Some(Some(Bin::Mul)),
                P::DivAssign => Some(Some(Bin::Div)),
                P::ModAssign => Some(Some(Bin::Mod)),
                P::ShlAssign => Some(Some(Bin::Shl)),
                P::ShrAssign => Some(Some(Bin::Shr)),
                P::AndAssign => Some(Some(Bin::And)),
                P::XorAssign => Some(Some(Bin::Xor)),
                P::OrAssign => Some(Some(Bin::Or)),
                _ => None,
            },
            _ => None,
        };
        if let Some(op) = op {
            self.i += 1;
            let rhs = self.assign_expr()?;
            return Ok(Expr {
                kind: ExprKind::Assign(op, Box::new(lhs), Box::new(rhs)),
                line,
            });
        }
        Ok(lhs)
    }

    fn cond_expr(&mut self) -> Result<Expr, PErr> {
        let c = self.bin_expr(0)?;
        if self.is(P::Question) {
            let line = self.line();
            self.i += 1;
            let a = self.expr()?;
            self.expect(P::Colon)?;
            let b = self.assign_expr()?;
            return Ok(Expr {
                kind: ExprKind::Ternary(Box::new(c), Box::new(a), Box::new(b)),
                line,
            });
        }
        Ok(c)
    }

    fn bin_op(&self) -> Option<(Bin, u8)> {
        let Some(Tok::Punct(p)) = self.peek().map(|t| &t.tok) else {
            return None;
        };
        Some(match p {
            P::OrOr => (Bin::LOr, 1),
            P::XorXor => (Bin::LXor, 2),
            P::AndAnd => (Bin::LAnd, 3),
            P::Pipe => (Bin::Or, 4),
            P::Caret => (Bin::Xor, 5),
            P::Amp => (Bin::And, 6),
            P::EqEq => (Bin::Eq, 7),
            P::Ne => (Bin::Ne, 7),
            P::Lt => (Bin::Lt, 8),
            P::Gt => (Bin::Gt, 8),
            P::Le => (Bin::Le, 8),
            P::Ge => (Bin::Ge, 8),
            P::Shl => (Bin::Shl, 9),
            P::Shr => (Bin::Shr, 9),
            P::Plus => (Bin::Add, 10),
            P::Minus => (Bin::Sub, 10),
            P::Star => (Bin::Mul, 11),
            P::Slash => (Bin::Div, 11),
            P::Percent => (Bin::Mod, 11),
            _ => return None,
        })
    }

    fn bin_expr(&mut self, min: u8) -> Result<Expr, PErr> {
        let mut lhs = self.unary()?;
        while let Some((op, pr)) = self.bin_op() {
            if pr <= min {
                break;
            }
            let line = self.line();
            self.i += 1;
            let rhs = self.bin_expr(pr)?;
            lhs = Expr {
                kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)),
                line,
            };
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr, PErr> {
        let line = self.line();
        let op = match self.peek().map(|t| &t.tok) {
            Some(Tok::Punct(P::Minus)) => Some(Un::Neg),
            Some(Tok::Punct(P::Plus)) => Some(Un::Plus),
            Some(Tok::Punct(P::Not)) => Some(Un::Not),
            Some(Tok::Punct(P::Tilde)) => Some(Un::BitNot),
            Some(Tok::Punct(P::Inc)) => Some(Un::PreInc),
            Some(Tok::Punct(P::Dec)) => Some(Un::PreDec),
            _ => None,
        };
        if let Some(op) = op {
            self.i += 1;
            let e = self.unary()?;
            return Ok(Expr {
                kind: ExprKind::Unary(op, Box::new(e)),
                line,
            });
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, PErr> {
        let mut e = self.primary()?;
        loop {
            let line = self.line();
            if self.eat(P::LBracket) {
                let i = self.expr()?;
                self.expect(P::RBracket)?;
                e = Expr {
                    kind: ExprKind::Index(Box::new(e), Box::new(i)),
                    line,
                };
            } else if self.eat(P::Dot) {
                let Some(f) = self.peek().and_then(|t| t.ident()).cloned() else {
                    return perr(line, "'.' : syntax error, expected field name");
                };
                self.i += 1;
                if &*f == "length" && self.is(P::LParen) && self.version >= 300 {
                    self.i += 1;
                    self.expect(P::RParen)?;
                    e = Expr {
                        kind: ExprKind::Length(Box::new(e)),
                        line,
                    };
                } else {
                    e = Expr {
                        kind: ExprKind::Field(Box::new(e), f),
                        line,
                    };
                }
            } else if self.eat(P::Inc) {
                e = Expr {
                    kind: ExprKind::Unary(Un::PostInc, Box::new(e)),
                    line,
                };
            } else if self.eat(P::Dec) {
                e = Expr {
                    kind: ExprKind::Unary(Un::PostDec, Box::new(e)),
                    line,
                };
            } else {
                return Ok(e);
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, PErr> {
        let line = self.line();
        let Some(t) = self.peek().cloned() else {
            return perr(line, "'' : syntax error, unexpected end of file");
        };
        match t.tok {
            Tok::Int(v, u) => {
                self.i += 1;
                if u && self.version < 300 {
                    return perr(line, "'u' : unsigned integer literals require GLSL ES 3.00");
                }
                Ok(Expr {
                    kind: ExprKind::Int(v as u32, u),
                    line,
                })
            }
            Tok::Float(f) => {
                self.i += 1;
                Ok(Expr {
                    kind: ExprKind::Float(f),
                    line,
                })
            }
            Tok::Punct(P::LParen) => {
                self.i += 1;
                let e = self.expr()?;
                self.expect(P::RParen)?;
                Ok(e)
            }
            Tok::Ident(id) => {
                self.i += 1;
                match &*id {
                    "true" => {
                        return Ok(Expr {
                            kind: ExprKind::Bool(true),
                            line,
                        })
                    }
                    "false" => {
                        return Ok(Expr {
                            kind: ExprKind::Bool(false),
                            line,
                        })
                    }
                    _ => {}
                }
                // Construtor de array: `float[3](...)` / `float[](...)`.
                if self.is_type_name(&id) && self.is(P::LBracket) && self.version >= 300 {
                    self.i += 1;
                    let size = if self.eat(P::RBracket) {
                        None
                    } else {
                        let e = self.expr()?;
                        self.expect(P::RBracket)?;
                        Some(Box::new(e))
                    };
                    if !self.is(P::LParen) {
                        return perr(line, format!("'{id}' : syntax error"));
                    }
                    let args = self.call_args()?;
                    return Ok(Expr {
                        kind: ExprKind::Call {
                            name: id,
                            array: Some(size),
                            args,
                        },
                        line,
                    });
                }
                if self.is(P::LParen) {
                    let args = self.call_args()?;
                    return Ok(Expr {
                        kind: ExprKind::Call {
                            name: id,
                            array: None,
                            args,
                        },
                        line,
                    });
                }
                if is_keyword(&id, self.version) || self.is_type_name(&id) {
                    return perr(line, format!("'{id}' : syntax error"));
                }
                if RESERVED_COMMON.contains(&&*id) {
                    return perr(line, format!("'{id}' : Illegal use of reserved word"));
                }
                Ok(Expr {
                    kind: ExprKind::Ident(id),
                    line,
                })
            }
            _ => perr(line, format!("'{}' : syntax error", t.text())),
        }
    }

    fn call_args(&mut self) -> Result<Vec<Expr>, PErr> {
        self.expect(P::LParen)?;
        let mut args = Vec::new();
        if self.is_kw("void") && self.peek_at(1).is_some_and(|t| t.is(P::RParen)) {
            self.i += 2;
            return Ok(args);
        }
        if self.eat(P::RParen) {
            return Ok(args);
        }
        loop {
            args.push(self.assign_expr()?);
            if self.eat(P::RParen) {
                return Ok(args);
            }
            self.expect(P::Comma)?;
        }
    }
}

/// Palavras-chave que não podem ser identificadores.
pub fn is_keyword(s: &str, version: u32) -> bool {
    matches!(
        s,
        "attribute"
            | "const"
            | "uniform"
            | "varying"
            | "break"
            | "continue"
            | "do"
            | "for"
            | "while"
            | "if"
            | "else"
            | "in"
            | "out"
            | "inout"
            | "true"
            | "false"
            | "lowp"
            | "mediump"
            | "highp"
            | "precision"
            | "invariant"
            | "discard"
            | "return"
            | "struct"
    ) || (version >= 300
        && matches!(
            s,
            "layout" | "centroid" | "flat" | "smooth" | "switch" | "case" | "default"
        ))
}

#[cfg(test)]
mod tests {
    use super::super::lex::lex;
    use super::*;

    fn parse(src: &str, v: u32) -> Result<Vec<Ext>, PErr> {
        let mut t = lex(src).unwrap();
        t.retain(|t| t.tok != Tok::Newline);
        Parser::new(t, v).translation_unit()
    }

    #[test]
    fn parses_basic_shader() {
        let u = parse(
            "precision mediump float;\nattribute vec3 p;\nuniform mat4 m[2];\nvarying vec2 uv;\n\
             struct L { vec3 c; float i; };\nuniform L lights[4];\n\
             float f(in float x, out vec2 y) { y = vec2(x); return x * 2.0; }\n\
             void main() { vec2 t; for (int i = 0; i < 4; i++) { if (i == 2) break; } \
             gl_Position = m[0] * vec4(p, 1.0); uv = p.xy * f(1.0, t); }",
            100,
        )
        .unwrap();
        assert_eq!(u.len(), 8);
        assert!(matches!(u[7], Ext::Func(_)));
    }

    #[test]
    fn es3_features() {
        let u = parse(
            "#version 300 es\nprecision highp float;\nlayout(location = 0) out vec4 o;\n\
             uniform B { mat4 v; vec4 c[2]; } b;\nflat in int k;\n\
             void main() { float a[3] = float[3](1.0, 2.0, 3.0); switch (k) { case 0: o = b.c[0]; break; default: o = vec4(a.length()); } }",
            300,
        );
        // A primeira linha é a diretiva (só o pré-processador a remove).
        assert!(u.is_err());
        let u = parse(
            "precision highp float;\nlayout(location = 0) out vec4 o;\n\
             uniform B { mat4 v; vec4 c[2]; } b;\nflat in int k;\n\
             void main() { float a[3] = float[3](1.0, 2.0, 3.0); switch (k) { case 0: o = b.c[0]; break; default: o = vec4(a.length()); } }",
            300,
        )
        .unwrap();
        assert!(matches!(u[2], Ext::Block(_)));
    }

    #[test]
    fn rejects_reserved() {
        assert!(parse("float gl_x;", 100).is_err());
        assert!(parse("float a__b;", 100).is_err());
        assert!(parse("float webgl_x;", 100).is_err());
        assert!(parse("void main() { goto x; }", 100).is_err());
    }
}
