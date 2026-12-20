//! Formato de script `.wast` da suíte oficial de testes.
//!
//! Cada comando vira um [`Command`]. Módulos em texto já saem codificados
//! em binário; `(module quote ...)` fica como texto cru para quem roda o
//! script chamar [`crate::parse_module`] e conferir o erro esperado.

use crate::lexer::{self, Tok};
use crate::num;
use crate::parser::Parser;
use crate::Error;

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    /// Linha do `(` que abre o comando.
    pub line: u32,
    pub kind: CommandKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ModuleSource {
    /// Binário: de um módulo em texto já codificado ou de `(module binary ...)`.
    Binary(Vec<u8>),
    /// Texto cru de `(module quote ...)` (as strings concatenadas com espaço).
    Quote(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum CommandKind {
    /// `(module $id? ...)`; com `definition`, só define (não instancia).
    Module {
        id: Option<String>,
        source: ModuleSource,
        definition: bool,
    },
    /// `(module instance $i? $m?)`.
    ModuleInstance {
        instance: Option<String>,
        module: Option<String>,
    },
    Register {
        name: String,
        id: Option<String>,
    },
    Action(Action),
    AssertReturn {
        action: Action,
        expected: Vec<Expected>,
    },
    AssertTrap {
        action: Action,
        message: String,
    },
    /// `assert_trap` com módulo: trap no start ou na instanciação.
    AssertTrapModule {
        source: ModuleSource,
        message: String,
    },
    AssertExhaustion {
        action: Action,
        message: String,
    },
    AssertException {
        action: Action,
    },
    AssertInvalid {
        source: ModuleSource,
        message: String,
    },
    AssertMalformed {
        source: ModuleSource,
        message: String,
    },
    AssertUnlinkable {
        source: ModuleSource,
        message: String,
    },
    AssertUninstantiable {
        source: ModuleSource,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Invoke {
        module: Option<String>,
        name: String,
        args: Vec<Value>,
    },
    Get {
        module: Option<String>,
        name: String,
    },
}

/// Argumento de uma chamada (floats como padrão de bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Value {
    I32(u32),
    I64(u64),
    F32(u32),
    F64(u64),
    V128([u8; 16]),
    RefNull(HeapType),
    RefExtern(u32),
    RefHost(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeapType {
    Func,
    Extern,
    Any,
    Eq,
    I31,
    Struct,
    Array,
    None,
    NoFunc,
    NoExtern,
    Exn,
    NoExn,
    Index(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NanPat {
    Canonical,
    Arithmetic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum F32Pat {
    Bits(u32),
    Nan(NanPat),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum F64Pat {
    Bits(u64),
    Nan(NanPat),
}

/// Resultado esperado de um `assert_return`.
#[derive(Debug, Clone, PartialEq)]
pub enum Expected {
    I32(u32),
    I64(u64),
    F32(F32Pat),
    F64(F64Pat),
    V128I8([u8; 16]),
    V128I16([u16; 8]),
    V128I32([u32; 4]),
    V128I64([u64; 2]),
    V128F32([F32Pat; 4]),
    V128F64([F64Pat; 2]),
    /// `(ref.null ht)`; `(ref.null)` sem tipo → `None`.
    RefNull(Option<HeapType>),
    /// `(ref.extern N)`; sem número → `None` (qualquer externref não nulo).
    RefExtern(Option<u32>),
    RefHost(u32),
    RefFunc,
    RefAny,
    RefEq,
    RefI31,
    RefStruct,
    RefArray,
    RefExn,
    /// `(either ...)`: qualquer uma das alternativas.
    Either(Vec<Expected>),
}

/// Lê um script `.wast` inteiro.
pub fn parse_script(text: &str) -> Result<Vec<Command>, Error> {
    let toks = lexer::lex(text)?;
    let mut s = Script {
        p: Parser::new(&toks),
        toks: &toks,
    };
    // Script que é só campos de módulo: um módulo inline sem `(module)`.
    if matches!(
        s.p.lparen_kw(),
        Some(
            "type"
                | "rec"
                | "func"
                | "table"
                | "memory"
                | "global"
                | "tag"
                | "import"
                | "export"
                | "start"
                | "elem"
                | "data"
        )
    ) {
        let source = ModuleSource::Binary(crate::module::encode(&toks, None)?);
        return Ok(vec![Command {
            line: s.p.line(),
            kind: CommandKind::Module {
                id: None,
                source,
                definition: false,
            },
        }]);
    }
    let mut cmds = Vec::new();
    while !s.p.eof() {
        if let Some(c) = s.command()? {
            cmds.push(c);
        }
    }
    Ok(cmds)
}

/// Converte o texto de um `(module quote ...)` para `String`. Sequências
/// que não são UTF-8 viram U+FFFF, que o léxico rejeita em qualquer posição
/// (inclusive comentários e strings) como "malformed UTF-8 encoding".
pub(crate) fn quote_text(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    loop {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let ok = e.valid_up_to();
                out.push_str(std::str::from_utf8(&rest[..ok]).unwrap_or(""));
                out.push('\u{ffff}');
                let skip = e.error_len().unwrap_or(rest.len() - ok);
                rest = &rest[ok + skip..];
            }
        }
    }
}

struct Script<'a> {
    p: Parser<'a>,
    toks: &'a [lexer::Token],
}

impl Script<'_> {
    /// Próximo comando; `None` para os que são pulados (asserções sobre
    /// seções customizadas geradas de anotações, que este crate descarta).
    fn command(&mut self) -> Result<Option<Command>, Error> {
        let line = self.p.line();
        let Some(kw) = self.p.lparen_kw() else {
            return Err(self.p.unexpected());
        };
        let kind = match kw {
            "module" => self.module_cmd()?,
            "register" => {
                self.p.bump();
                self.p.bump();
                let name = self.p.expect_name()?;
                let id = self.p.opt_id()?;
                self.p.expect_rparen()?;
                CommandKind::Register { name, id }
            }
            "invoke" | "get" => CommandKind::Action(self.action()?),
            "assert_malformed_custom" | "assert_invalid_custom" => {
                self.p.skip_sexpr()?;
                return Ok(None);
            }
            _ => {
                self.p.bump();
                self.p.bump();
                let kind = match kw {
                    "assert_return" => {
                        let action = self.action()?;
                        let mut expected = Vec::new();
                        while !self.p.is_rparen() {
                            expected.push(self.expected()?);
                        }
                        CommandKind::AssertReturn { action, expected }
                    }
                    "assert_trap" => {
                        if self.p.is_lparen_kw("module") {
                            let (_, source, _) = self.module()?;
                            let message = self.message()?;
                            CommandKind::AssertTrapModule { source, message }
                        } else {
                            let action = self.action()?;
                            let message = self.message()?;
                            CommandKind::AssertTrap { action, message }
                        }
                    }
                    "assert_exhaustion" => {
                        let action = self.action()?;
                        let message = self.message()?;
                        CommandKind::AssertExhaustion { action, message }
                    }
                    "assert_exception" => CommandKind::AssertException {
                        action: self.action()?,
                    },
                    "assert_invalid"
                    | "assert_malformed"
                    | "assert_unlinkable"
                    | "assert_uninstantiable" => {
                        let (_, source, _) = self.module()?;
                        let message = self.message()?;
                        match kw {
                            "assert_invalid" => CommandKind::AssertInvalid { source, message },
                            "assert_malformed" => CommandKind::AssertMalformed { source, message },
                            "assert_unlinkable" => {
                                CommandKind::AssertUnlinkable { source, message }
                            }
                            _ => CommandKind::AssertUninstantiable { source, message },
                        }
                    }
                    _ => return Err(self.p.err(format!("unknown script command `{kw}`"))),
                };
                self.p.expect_rparen()?;
                kind
            }
        };
        Ok(Some(Command { line, kind }))
    }

    fn message(&mut self) -> Result<String, Error> {
        let s = self.p.expect_string()?;
        Ok(String::from_utf8_lossy(&s).into_owned())
    }

    /// `(module ...)` como comando de topo (aceita `instance`).
    fn module_cmd(&mut self) -> Result<CommandKind, Error> {
        if matches!(self.p.peek_at(2), Some(Tok::Atom(a)) if a == "instance") {
            self.p.bump();
            self.p.bump();
            self.p.bump();
            let instance = self.p.opt_id()?;
            let module = self.p.opt_id()?;
            self.p.expect_rparen()?;
            return Ok(CommandKind::ModuleInstance { instance, module });
        }
        let (id, source, definition) = self.module()?;
        Ok(CommandKind::Module {
            id,
            source,
            definition,
        })
    }

    /// `(module definition? $id? (binary|quote)? ...)`.
    fn module(&mut self) -> Result<(Option<String>, ModuleSource, bool), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("module")?;
        let definition = self.p.eat_kw("definition");
        let id = self.p.opt_id()?;
        let source = if self.p.eat_kw("binary") {
            let mut out = Vec::new();
            while let Some(s) = self.p.opt_string() {
                out.extend_from_slice(&s);
            }
            ModuleSource::Binary(out)
        } else if self.p.eat_kw("quote") {
            let mut src = Vec::new();
            while let Some(s) = self.p.opt_string() {
                src.extend_from_slice(&s);
                src.push(b' ');
            }
            ModuleSource::Quote(quote_text(&src))
        } else {
            let start = self.p.pos();
            let end = self.p.matching_end(start)?;
            let bytes = crate::module::encode(&self.toks[start..end], id.clone())?;
            self.p.set_pos(end);
            ModuleSource::Binary(bytes)
        };
        self.p.expect_rparen()?;
        Ok((id, source, definition))
    }

    fn action(&mut self) -> Result<Action, Error> {
        self.p.expect_lparen()?;
        let kw = self.p.expect_atom()?;
        let module = self.p.opt_id()?;
        let name = self.p.expect_name()?;
        let a = match kw {
            "invoke" => {
                let mut args = Vec::new();
                while !self.p.is_rparen() {
                    args.push(self.value()?);
                }
                Action::Invoke { module, name, args }
            }
            "get" => Action::Get { module, name },
            _ => return Err(self.p.err(format!("unknown action `{kw}`"))),
        };
        self.p.expect_rparen()?;
        Ok(a)
    }

    fn heap_type(&mut self) -> Result<HeapType, Error> {
        let a = match self.p.peek() {
            Some(Tok::Atom(a)) => a.as_str(),
            _ => return Err(self.p.unexpected()),
        };
        let ht = match a {
            "func" => HeapType::Func,
            "extern" => HeapType::Extern,
            "any" => HeapType::Any,
            "eq" => HeapType::Eq,
            "i31" => HeapType::I31,
            "struct" => HeapType::Struct,
            "array" => HeapType::Array,
            "none" => HeapType::None,
            "nofunc" => HeapType::NoFunc,
            "noextern" => HeapType::NoExtern,
            "exn" => HeapType::Exn,
            "noexn" => HeapType::NoExn,
            _ => match num::parse_u32(a) {
                Some(i) => HeapType::Index(i),
                None => return Err(self.p.err(format!("unknown heap type `{a}`"))),
            },
        };
        self.p.bump();
        Ok(ht)
    }

    fn int(&mut self, bits: u32) -> Result<u64, Error> {
        let a = self.p.expect_atom()?;
        num::parse_int(a, bits).map_err(|_| self.p.err(format!("malformed i{bits} constant `{a}`")))
    }

    fn f32(&mut self) -> Result<u32, Error> {
        let a = self.p.expect_atom()?;
        num::parse_f32(a).ok_or_else(|| self.p.err(format!("malformed f32 constant `{a}`")))
    }

    fn f64(&mut self) -> Result<u64, Error> {
        let a = self.p.expect_atom()?;
        num::parse_f64(a).ok_or_else(|| self.p.err(format!("malformed f64 constant `{a}`")))
    }

    fn value(&mut self) -> Result<Value, Error> {
        self.p.expect_lparen()?;
        let kw = self.p.expect_atom()?;
        let v = match kw {
            "i32.const" => Value::I32(self.int(32)? as u32),
            "i64.const" => Value::I64(self.int(64)?),
            "f32.const" => Value::F32(self.f32()?),
            "f64.const" => Value::F64(self.f64()?),
            "v128.const" => {
                let shape = self.p.expect_atom()?;
                Value::V128(crate::instr::v128_lanes(&mut self.p, shape)?)
            }
            "ref.null" => Value::RefNull(self.heap_type()?),
            "ref.extern" => Value::RefExtern(self.int(32)? as u32),
            "ref.host" => Value::RefHost(self.int(32)? as u32),
            _ => return Err(self.p.err(format!("unknown constant `{kw}`"))),
        };
        self.p.expect_rparen()?;
        Ok(v)
    }

    fn nan_pat(&self) -> Option<NanPat> {
        match self.p.atom() {
            Some("nan:canonical") => Some(NanPat::Canonical),
            Some("nan:arithmetic") => Some(NanPat::Arithmetic),
            _ => None,
        }
    }

    fn f32_pat(&mut self) -> Result<F32Pat, Error> {
        if let Some(n) = self.nan_pat() {
            self.p.bump();
            return Ok(F32Pat::Nan(n));
        }
        Ok(F32Pat::Bits(self.f32()?))
    }

    fn f64_pat(&mut self) -> Result<F64Pat, Error> {
        if let Some(n) = self.nan_pat() {
            self.p.bump();
            return Ok(F64Pat::Nan(n));
        }
        Ok(F64Pat::Bits(self.f64()?))
    }

    /// Pula um argumento opcional (ex.: `(ref.func $f)` em resultados).
    fn skip_rest(&mut self) {
        while !self.p.is_rparen() && !self.p.eof() {
            self.p.bump();
        }
    }

    fn expected(&mut self) -> Result<Expected, Error> {
        self.p.expect_lparen()?;
        let kw = self.p.expect_atom()?;
        let e = match kw {
            "i32.const" => Expected::I32(self.int(32)? as u32),
            "i64.const" => Expected::I64(self.int(64)?),
            "f32.const" => Expected::F32(self.f32_pat()?),
            "f64.const" => Expected::F64(self.f64_pat()?),
            "v128.const" => {
                let shape = self.p.expect_atom()?;
                match shape {
                    "i8x16" => {
                        let mut v = [0u8; 16];
                        for x in &mut v {
                            *x = self.int(8)? as u8;
                        }
                        Expected::V128I8(v)
                    }
                    "i16x8" => {
                        let mut v = [0u16; 8];
                        for x in &mut v {
                            *x = self.int(16)? as u16;
                        }
                        Expected::V128I16(v)
                    }
                    "i32x4" => {
                        let mut v = [0u32; 4];
                        for x in &mut v {
                            *x = self.int(32)? as u32;
                        }
                        Expected::V128I32(v)
                    }
                    "i64x2" => {
                        let mut v = [0u64; 2];
                        for x in &mut v {
                            *x = self.int(64)?;
                        }
                        Expected::V128I64(v)
                    }
                    "f32x4" => {
                        let mut v = [F32Pat::Bits(0); 4];
                        for x in &mut v {
                            *x = self.f32_pat()?;
                        }
                        Expected::V128F32(v)
                    }
                    "f64x2" => {
                        let mut v = [F64Pat::Bits(0); 2];
                        for x in &mut v {
                            *x = self.f64_pat()?;
                        }
                        Expected::V128F64(v)
                    }
                    _ => return Err(self.p.err(format!("unknown v128 shape `{shape}`"))),
                }
            }
            "ref.null" => {
                if self.p.is_rparen() {
                    Expected::RefNull(None)
                } else if let Some(Tok::Id(_)) = self.p.peek() {
                    // `$t` não é resolvível no script: qualquer nulo serve.
                    self.p.bump();
                    Expected::RefNull(None)
                } else {
                    Expected::RefNull(Some(self.heap_type()?))
                }
            }
            "ref.extern" => {
                if self.p.is_rparen() {
                    Expected::RefExtern(None)
                } else {
                    Expected::RefExtern(Some(self.int(32)? as u32))
                }
            }
            "ref.host" => Expected::RefHost(self.int(32)? as u32),
            "ref.func" | "ref.any" | "ref.eq" | "ref.i31" | "ref.struct" | "ref.array"
            | "ref.exn" => {
                self.skip_rest();
                match kw {
                    "ref.func" => Expected::RefFunc,
                    "ref.any" => Expected::RefAny,
                    "ref.eq" => Expected::RefEq,
                    "ref.i31" => Expected::RefI31,
                    "ref.struct" => Expected::RefStruct,
                    "ref.array" => Expected::RefArray,
                    _ => Expected::RefExn,
                }
            }
            "either" => {
                let mut alts = Vec::new();
                while !self.p.is_rparen() {
                    alts.push(self.expected()?);
                }
                Expected::Either(alts)
            }
            _ => return Err(self.p.err(format!("unknown result `{kw}`"))),
        };
        self.p.expect_rparen()?;
        Ok(e)
    }
}
