//! Campos do módulo e montagem do binário.
//!
//! O texto permite referências adiante (`call $f` antes de `(func $f)`,
//! `(type $t)` usado antes de definido), então o módulo é lido em passes:
//!
//! 1. [`Module::collect`]: percorre os campos de topo, registra os `$id` de
//!    cada espaço de índices e confere a regra do texto de que imports vêm
//!    antes de qualquer definição;
//! 2. os campos `type`/`rec` são lidos por inteiro (os tipos ficam
//!    conhecidos para conferir `typeuse` e numerar parâmetros);
//! 3. os demais campos são lidos em ordem de texto, já com todos os nomes
//!    resolvidos, codificando direto para bytes. Tipos implícitos de
//!    `typeuse` sem `(type x)` são acrescentados ao fim da seção de tipos
//!    nessa mesma ordem, como manda a especificação.

use std::collections::HashMap;

use crate::encode as enc;
use crate::lexer::{Tok, Token};
use crate::num;
use crate::parser::Parser;
use crate::Error;

/// Tipo de valor já codificado (`0x7f`, `0x63 ht` etc.).
pub(crate) type ValType = Vec<u8>;

/// Espaço de índices: nomes declarados e quantidade.
#[derive(Default)]
pub(crate) struct Space {
    pub names: HashMap<String, u32>,
    pub count: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Sp {
    Type,
    Func,
    Table,
    Mem,
    Global,
    Tag,
    Elem,
    Data,
}

impl Sp {
    fn name(self) -> &'static str {
        match self {
            Sp::Type => "type",
            Sp::Func => "function",
            Sp::Table => "table",
            Sp::Mem => "memory",
            Sp::Global => "global",
            Sp::Tag => "tag",
            Sp::Elem => "elem segment",
            Sp::Data => "data segment",
        }
    }
}

/// O que se sabe de cada tipo definido.
#[derive(Default)]
pub(crate) struct TypeInfo {
    /// Assinatura, se for tipo de função.
    pub func: Option<(Vec<ValType>, Vec<ValType>)>,
    /// Sozinho no grupo, final e sem supertipos: candidato a casar com um
    /// `typeuse` implícito.
    pub plain: bool,
    /// Nomes dos campos (`struct`).
    pub fields: HashMap<String, u32>,
}

/// `typeuse`: `(type x)? (param ...)* (result ...)*`.
#[derive(Default)]
pub(crate) struct TypeUse {
    pub idx: Option<u32>,
    pub params: Vec<ValType>,
    pub names: Vec<Option<String>>,
    pub results: Vec<ValType>,
}

impl TypeUse {
    fn inline(&self) -> bool {
        !self.params.is_empty() || !self.results.is_empty()
    }
}

/// Referência crua a um índice, antes de saber o espaço.
pub(crate) enum IdxRef {
    Num(u32),
    Id(String),
}

/// Contexto de corpo: locais nomeados e pilha de rótulos.
#[derive(Default)]
pub(crate) struct Body {
    pub locals: HashMap<String, u32>,
    pub labels: Vec<Option<String>>,
}

enum ElemItems {
    Funcs(Vec<u32>),
    Exprs(Vec<Vec<u8>>),
}

enum ElemMode {
    Passive,
    Declarative,
    Active { table: u32, offset: Vec<u8> },
}

pub(crate) struct Module<'a> {
    pub p: Parser<'a>,
    pub types: Space,
    pub funcs: Space,
    pub tables: Space,
    pub mems: Space,
    pub globals: Space,
    pub tags: Space,
    pub elems: Space,
    pub datas: Space,
    pub type_info: Vec<TypeInfo>,
    type_entries: Vec<Vec<u8>>,
    imports: Vec<Vec<u8>>,
    func_decls: Vec<Vec<u8>>,
    table_defs: Vec<Vec<u8>>,
    mem_defs: Vec<Vec<u8>>,
    tag_defs: Vec<Vec<u8>>,
    global_defs: Vec<Vec<u8>>,
    exports: Vec<Vec<u8>>,
    start: Option<u32>,
    elem_defs: Vec<Vec<u8>>,
    data_defs: Vec<Vec<u8>>,
    codes: Vec<Vec<u8>>,
    pub uses_datacount: bool,
    /// Contadores do pass 3 (índice do próximo item de cada espaço).
    next: [u32; 8],
    module_name: Option<String>,
    func_names: Vec<(u32, String)>,
    local_names: Vec<(u32, Vec<(u32, String)>)>,
}

/// Codifica os campos `toks` (o conteúdo de um `(module ...)`, sem os
/// parênteses e o id) para o binário.
pub(crate) fn encode(toks: &[Token], name: Option<String>) -> Result<Vec<u8>, Error> {
    let mut m = Module {
        p: Parser::new(toks),
        types: Space::default(),
        funcs: Space::default(),
        tables: Space::default(),
        mems: Space::default(),
        globals: Space::default(),
        tags: Space::default(),
        elems: Space::default(),
        datas: Space::default(),
        type_info: Vec::new(),
        type_entries: Vec::new(),
        imports: Vec::new(),
        func_decls: Vec::new(),
        table_defs: Vec::new(),
        mem_defs: Vec::new(),
        tag_defs: Vec::new(),
        global_defs: Vec::new(),
        exports: Vec::new(),
        start: None,
        elem_defs: Vec::new(),
        data_defs: Vec::new(),
        codes: Vec::new(),
        uses_datacount: false,
        next: [0; 8],
        module_name: name,
        func_names: Vec::new(),
        local_names: Vec::new(),
    };
    let fields = m.collect()?;
    for &(pos, kind) in &fields {
        if kind == "type" || kind == "rec" {
            m.p.set_pos(pos);
            m.type_field()?;
        }
    }
    for &(pos, kind) in &fields {
        m.p.set_pos(pos);
        match kind {
            "type" | "rec" => {}
            "func" => m.func_field()?,
            "table" => m.table_field()?,
            "memory" => m.memory_field()?,
            "global" => m.global_field()?,
            "tag" => m.tag_field()?,
            "import" => m.import_field()?,
            "export" => m.export_field()?,
            "start" => m.start_field()?,
            "elem" => m.elem_field()?,
            "data" => m.data_field()?,
            _ => return Err(m.p.err(format!("unknown module field `{kind}`"))),
        }
    }
    Ok(m.finish())
}

fn is_num_atom(t: Option<&Tok>) -> bool {
    matches!(t, Some(Tok::Atom(a)) if a.starts_with(|c: char| c.is_ascii_digit()))
}

impl<'a> Module<'a> {
    pub(crate) fn space_mut(&mut self, sp: Sp) -> &mut Space {
        match sp {
            Sp::Type => &mut self.types,
            Sp::Func => &mut self.funcs,
            Sp::Table => &mut self.tables,
            Sp::Mem => &mut self.mems,
            Sp::Global => &mut self.globals,
            Sp::Tag => &mut self.tags,
            Sp::Elem => &mut self.elems,
            Sp::Data => &mut self.datas,
        }
    }

    fn space(&self, sp: Sp) -> &Space {
        match sp {
            Sp::Type => &self.types,
            Sp::Func => &self.funcs,
            Sp::Table => &self.tables,
            Sp::Mem => &self.mems,
            Sp::Global => &self.globals,
            Sp::Tag => &self.tags,
            Sp::Elem => &self.elems,
            Sp::Data => &self.datas,
        }
    }

    /// Registra um item (com `$id` opcional) no espaço `sp`.
    fn add(&mut self, sp: Sp, id: Option<String>) -> Result<u32, Error> {
        let space = self.space_mut(sp);
        let idx = space.count;
        space.count += 1;
        if let Some(id) = id {
            if space.names.insert(id.clone(), idx).is_some() {
                return Err(self.p.err(format!("duplicate {} ${id}", sp.name())));
            }
        }
        Ok(idx)
    }

    fn take_next(&mut self, sp: Sp) -> u32 {
        let i = sp as usize;
        let v = self.next[i];
        self.next[i] += 1;
        v
    }

    // ---------------------------------------------------------------
    // Pass 1: nomes e ordem dos campos
    // ---------------------------------------------------------------

    fn collect(&mut self) -> Result<Vec<(usize, &'a str)>, Error> {
        let mut fields = Vec::new();
        let mut first_def: Option<&'static str> = None;
        while !self.p.eof() {
            let pos = self.p.pos();
            let Some(kw) = self.p.lparen_kw() else {
                return Err(self.p.unexpected());
            };
            self.p.bump();
            self.p.bump();
            let end = self.p.matching_end(pos + 1)?;
            match kw {
                "type" => {
                    let id = self.p.opt_id()?;
                    self.add(Sp::Type, id)?;
                }
                "rec" => {
                    while self.p.is_lparen_kw("type") {
                        let tpos = self.p.pos();
                        self.p.bump();
                        self.p.bump();
                        let id = self.p.opt_id()?;
                        self.add(Sp::Type, id)?;
                        let tend = self.p.matching_end(tpos + 1)?;
                        self.p.set_pos(tend + 1);
                    }
                    if !self.p.is_rparen() {
                        return Err(self.p.unexpected());
                    }
                }
                "func" | "table" | "memory" | "global" | "tag" => {
                    let sp = match kw {
                        "func" => Sp::Func,
                        "table" => Sp::Table,
                        "memory" => Sp::Mem,
                        "global" => Sp::Global,
                        _ => Sp::Tag,
                    };
                    let id = self.p.opt_id()?;
                    let mut import = false;
                    while self.p.is_lparen_kw("export") {
                        self.p.skip_sexpr()?;
                    }
                    if self.p.is_lparen_kw("import") {
                        import = true;
                    }
                    if import {
                        if let Some(d) = first_def {
                            return Err(self.p.err(format!("import after {d}")));
                        }
                    } else if first_def.is_none() {
                        first_def = Some(sp.name());
                    }
                    self.add(sp, id)?;
                    if !import && (sp == Sp::Table || sp == Sp::Mem) {
                        let inner = if sp == Sp::Table { "elem" } else { "data" };
                        while !self.p.is_rparen() && !self.p.eof() {
                            if self.p.is_lparen() {
                                if self.p.is_lparen_kw(inner) {
                                    let s = if sp == Sp::Table { Sp::Elem } else { Sp::Data };
                                    self.space_mut(s).count += 1;
                                }
                                self.p.skip_sexpr()?;
                            } else {
                                self.p.bump();
                            }
                        }
                    }
                }
                "import" => {
                    if let Some(d) = first_def {
                        return Err(self.p.err(format!("import after {d}")));
                    }
                    self.p.expect_string()?;
                    if !matches!(self.p.peek(), Some(Tok::Str(_))) {
                        // Seção de imports compacta: `(item "n" desc?)*` e,
                        // se faltou descrição nos itens, uma comum no fim.
                        let mut pending = 0;
                        while self.p.is_lparen_kw("item") {
                            let ipos = self.p.pos();
                            self.p.bump();
                            self.p.bump();
                            self.p.expect_string()?;
                            if self.p.is_lparen() {
                                self.collect_import_desc(1, true)?;
                            } else {
                                pending += 1;
                            }
                            let iend = self.p.matching_end(ipos + 1)?;
                            self.p.set_pos(iend + 1);
                        }
                        if pending > 0 {
                            self.collect_import_desc(pending, false)?;
                        }
                        // Grupo vazio (`(import "m")` ou `(import "m" desc)`):
                        // não declara nada.
                    } else {
                        self.p.expect_string()?;
                        self.collect_import_desc(1, true)?;
                    }
                }
                "elem" => {
                    let id = self.p.opt_id()?;
                    self.add(Sp::Elem, id)?;
                }
                "data" => {
                    let id = self.p.opt_id()?;
                    self.add(Sp::Data, id)?;
                }
                "export" | "start" => {}
                _ => return Err(self.p.err(format!("unknown module field `{kw}`"))),
            }
            fields.push((pos, kw));
            self.p.set_pos(end + 1);
        }
        Ok(fields)
    }

    /// Pass 1: registra `n` itens do tipo do descritor de import atual.
    /// Um descritor comum a vários itens não pode ter `$id`.
    fn collect_import_desc(&mut self, n: u32, allow_id: bool) -> Result<(), Error> {
        let Some(k) = self.p.lparen_kw() else {
            return Err(self.p.unexpected());
        };
        let sp = match k {
            "func" => Sp::Func,
            "table" => Sp::Table,
            "memory" => Sp::Mem,
            "global" => Sp::Global,
            "tag" => Sp::Tag,
            _ => return Err(self.p.err(format!("unknown import kind `{k}`"))),
        };
        self.p.bump();
        self.p.bump();
        let id = self.p.opt_id()?;
        if id.is_some() && !allow_id {
            return Err(self.p.err("identifier not allowed in import group"));
        }
        self.add(sp, id)?;
        for _ in 1..n {
            self.add(sp, None)?;
        }
        Ok(())
    }

    // ---------------------------------------------------------------
    // Índices e tipos
    // ---------------------------------------------------------------

    /// Referência crua (`3` ou `$x`), se houver.
    pub(crate) fn opt_ref(&mut self) -> Result<Option<IdxRef>, Error> {
        match self.p.peek() {
            Some(Tok::Atom(a)) if a.starts_with(|c: char| c.is_ascii_digit()) => {
                let v = num::parse_u32(a)
                    .ok_or_else(|| self.p.err(format!("malformed index `{a}`")))?;
                self.p.bump();
                Ok(Some(IdxRef::Num(v)))
            }
            Some(Tok::Id(s)) => {
                self.p.bump();
                Ok(Some(IdxRef::Id(s.clone())))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn resolve(&self, sp: Sp, r: IdxRef) -> Result<u32, Error> {
        match r {
            IdxRef::Num(n) => Ok(n),
            IdxRef::Id(s) => self
                .space(sp)
                .names
                .get(&s)
                .copied()
                .ok_or_else(|| self.p.err(format!("unknown {} ${s}", sp.name()))),
        }
    }

    pub(crate) fn opt_idx(&mut self, sp: Sp) -> Result<Option<u32>, Error> {
        match self.opt_ref()? {
            Some(r) => self.resolve(sp, r).map(Some),
            None => Ok(None),
        }
    }

    pub(crate) fn idx(&mut self, sp: Sp) -> Result<u32, Error> {
        match self.opt_ref()? {
            Some(r) => self.resolve(sp, r),
            None => Err(self.p.unexpected()),
        }
    }

    /// Tipo de heap: abstrato ou índice de tipo (s33).
    pub(crate) fn heap_type(&mut self) -> Result<Vec<u8>, Error> {
        if let Some(a) = self.p.atom() {
            let b = match a {
                "func" => 0x70,
                "extern" => 0x6f,
                "any" => 0x6e,
                "eq" => 0x6d,
                "i31" => 0x6c,
                "struct" => 0x6b,
                "array" => 0x6a,
                "exn" => 0x69,
                "noexn" => 0x74,
                "nofunc" => 0x73,
                "noextern" => 0x72,
                "none" => 0x71,
                _ if a.starts_with(|c: char| c.is_ascii_digit()) => {
                    let i = self.idx(Sp::Type)?;
                    let mut v = Vec::new();
                    enc::s64(&mut v, i as i64);
                    return Ok(v);
                }
                _ => return Err(self.p.err(format!("unknown heap type `{a}`"))),
            };
            self.p.bump();
            return Ok(vec![b]);
        }
        if matches!(self.p.peek(), Some(Tok::Id(_))) {
            let i = self.idx(Sp::Type)?;
            let mut v = Vec::new();
            enc::s64(&mut v, i as i64);
            return Ok(v);
        }
        Err(self.p.unexpected())
    }

    /// Tipo de referência separado em (anulável, tipo de heap).
    pub(crate) fn ref_type_parts(&mut self) -> Result<(bool, Vec<u8>), Error> {
        if self.p.is_lparen_kw("ref") {
            self.p.bump();
            self.p.bump();
            let null = self.p.eat_kw("null");
            let ht = self.heap_type()?;
            self.p.expect_rparen()?;
            return Ok((null, ht));
        }
        let b = match self.p.atom() {
            Some("funcref") => 0x70,
            Some("externref") => 0x6f,
            Some("anyref") => 0x6e,
            Some("eqref") => 0x6d,
            Some("i31ref") => 0x6c,
            Some("structref") => 0x6b,
            Some("arrayref") => 0x6a,
            Some("exnref") => 0x69,
            Some("nullexnref") => 0x74,
            Some("nullfuncref") => 0x73,
            Some("nullexternref") => 0x72,
            Some("nullref") => 0x71,
            _ => return Err(self.p.unexpected()),
        };
        self.p.bump();
        Ok((true, vec![b]))
    }

    pub(crate) fn is_ref_type(&self) -> bool {
        if self.p.is_lparen_kw("ref") {
            return true;
        }
        matches!(
            self.p.atom(),
            Some(
                "funcref"
                    | "externref"
                    | "anyref"
                    | "eqref"
                    | "i31ref"
                    | "structref"
                    | "arrayref"
                    | "exnref"
                    | "nullexnref"
                    | "nullfuncref"
                    | "nullexternref"
                    | "nullref"
            )
        )
    }

    /// Tipo de referência codificado (forma curta quando anulável e abstrato).
    pub(crate) fn ref_type(&mut self) -> Result<ValType, Error> {
        let (null, ht) = self.ref_type_parts()?;
        Ok(encode_ref(null, ht))
    }

    pub(crate) fn val_type(&mut self) -> Result<ValType, Error> {
        let b = match self.p.atom() {
            Some("i32") => 0x7f,
            Some("i64") => 0x7e,
            Some("f32") => 0x7d,
            Some("f64") => 0x7c,
            Some("v128") => 0x7b,
            _ => return self.ref_type(),
        };
        self.p.bump();
        Ok(vec![b])
    }

    fn storage_type(&mut self) -> Result<ValType, Error> {
        match self.p.atom() {
            Some("i8") => {
                self.p.bump();
                Ok(vec![0x78])
            }
            Some("i16") => {
                self.p.bump();
                Ok(vec![0x77])
            }
            _ => self.val_type(),
        }
    }

    fn field_type(&mut self) -> Result<Vec<u8>, Error> {
        if self.p.is_lparen_kw("mut") {
            self.p.bump();
            self.p.bump();
            let mut t = self.storage_type()?;
            self.p.expect_rparen()?;
            t.push(1);
            Ok(t)
        } else {
            let mut t = self.storage_type()?;
            t.push(0);
            Ok(t)
        }
    }

    /// `typeuse`. `names`: se parâmetros podem ter nome (funções e tipos
    /// sim; blocos e `call_indirect`, não).
    pub(crate) fn type_use(&mut self, names: bool) -> Result<TypeUse, Error> {
        let mut tu = TypeUse::default();
        if self.p.is_lparen_kw("type") {
            self.p.bump();
            self.p.bump();
            tu.idx = Some(self.idx(Sp::Type)?);
            self.p.expect_rparen()?;
        }
        while self.p.is_lparen_kw("param") {
            self.p.bump();
            self.p.bump();
            if let Some(Tok::Id(id)) = self.p.peek() {
                if !names {
                    return Err(self.p.unexpected());
                }
                self.p.bump();
                tu.params.push(self.val_type()?);
                tu.names.push(Some(id.clone()));
            } else {
                while !self.p.is_rparen() {
                    tu.params.push(self.val_type()?);
                    tu.names.push(None);
                }
            }
            self.p.expect_rparen()?;
        }
        while self.p.is_lparen_kw("result") {
            self.p.bump();
            self.p.bump();
            while !self.p.is_rparen() {
                tu.results.push(self.val_type()?);
            }
            self.p.expect_rparen()?;
        }
        Ok(tu)
    }

    /// Índice de tipo de um `typeuse`, conferindo a assinatura inline contra
    /// `(type x)` ou acrescentando o tipo implícito.
    pub(crate) fn resolve_type_use(&mut self, tu: &TypeUse) -> Result<u32, Error> {
        if let Some(i) = tu.idx {
            if tu.inline() && i as usize >= self.type_info.len() {
                return Err(self.p.err(format!("unknown type {i}")));
            }
            if tu.inline() {
                if let Some(TypeInfo {
                    func: Some((ps, rs)),
                    ..
                }) = self.type_info.get(i as usize)
                {
                    if *ps != tu.params || *rs != tu.results {
                        return Err(self.p.err("inline function type does not match"));
                    }
                }
            }
            return Ok(i);
        }
        for (j, t) in self.type_info.iter().enumerate() {
            if let Some((ps, rs)) = &t.func {
                if t.plain && *ps == tu.params && *rs == tu.results {
                    return Ok(j as u32);
                }
            }
        }
        let j = self.type_info.len() as u32;
        self.type_entries
            .push(encode_func_type(&tu.params, &tu.results));
        self.type_info.push(TypeInfo {
            func: Some((tu.params.clone(), tu.results.clone())),
            plain: true,
            fields: HashMap::new(),
        });
        self.types.count = self.types.count.max(j + 1);
        Ok(j)
    }

    /// Tipos dos parâmetros de uma função (inline ou do tipo referido).
    fn param_types(&self, tu: &TypeUse, ti: u32) -> Vec<ValType> {
        if tu.inline() || tu.idx.is_none() {
            return tu.params.clone();
        }
        match self.type_info.get(ti as usize) {
            Some(TypeInfo {
                func: Some((ps, _)),
                ..
            }) => ps.clone(),
            _ => Vec::new(),
        }
    }

    // ---------------------------------------------------------------
    // Tipos
    // ---------------------------------------------------------------

    fn type_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        if self.p.eat_kw("rec") {
            let first = self.type_info.len();
            let mut group = Vec::new();
            while self.p.is_lparen_kw("type") {
                let (bytes, simple) = self.sub_type()?;
                group.push((bytes, simple));
            }
            self.p.expect_rparen()?;
            if group.len() == 1 {
                let (bytes, simple) = group.pop().unwrap_or_default();
                self.type_info[first].plain = simple;
                self.type_entries.push(bytes);
            } else {
                let mut e = vec![0x4e];
                enc::u32(&mut e, group.len() as u32);
                for (b, _) in group {
                    e.extend_from_slice(&b);
                }
                self.type_entries.push(e);
            }
        } else {
            self.p.set_pos(self.p.pos() - 1);
            let idx = self.type_info.len();
            let (bytes, simple) = self.sub_type()?;
            self.type_info[idx].plain = simple;
            self.type_entries.push(bytes);
        }
        Ok(())
    }

    /// `(type $id? subtype)`; registra o [`TypeInfo`] e devolve os bytes do
    /// subtipo e se ele é final sem supertipos.
    fn sub_type(&mut self) -> Result<(Vec<u8>, bool), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("type")?;
        self.p.opt_id()?;
        let idx = self.type_info.len();
        self.type_info.push(TypeInfo::default());
        let (fin, supers, comp) = if self.p.is_lparen_kw("sub") {
            self.p.bump();
            self.p.bump();
            let fin = self.p.eat_kw("final");
            let mut supers = Vec::new();
            while let Some(s) = self.opt_idx(Sp::Type)? {
                supers.push(s);
            }
            let comp = self.comp_type(idx)?;
            self.p.expect_rparen()?;
            (fin, supers, comp)
        } else {
            (true, Vec::new(), self.comp_type(idx)?)
        };
        self.p.expect_rparen()?;
        if fin && supers.is_empty() {
            return Ok((comp, true));
        }
        let mut out = vec![if fin { 0x4f } else { 0x50 }];
        enc::u32(&mut out, supers.len() as u32);
        for s in supers {
            enc::u32(&mut out, s);
        }
        out.extend_from_slice(&comp);
        Ok((out, false))
    }

    fn comp_type(&mut self, idx: usize) -> Result<Vec<u8>, Error> {
        self.p.expect_lparen()?;
        let kw = self.p.expect_atom()?;
        let out = match kw {
            "func" => {
                let tu = self.type_use(true)?;
                if tu.idx.is_some() {
                    return Err(self.p.err("unexpected type use in function type"));
                }
                self.type_info[idx].func = Some((tu.params.clone(), tu.results.clone()));
                encode_func_type(&tu.params, &tu.results)
            }
            "struct" => {
                let mut fields = Vec::new();
                while self.p.is_lparen_kw("field") {
                    self.p.bump();
                    self.p.bump();
                    if let Some(id) = self.p.opt_id()? {
                        let n = fields.len() as u32;
                        if self.type_info[idx].fields.insert(id.clone(), n).is_some() {
                            return Err(self.p.err(format!("duplicate field ${id}")));
                        }
                        fields.push(self.field_type()?);
                    } else {
                        while !self.p.is_rparen() {
                            fields.push(self.field_type()?);
                        }
                    }
                    self.p.expect_rparen()?;
                }
                let mut out = vec![0x5f];
                enc::u32(&mut out, fields.len() as u32);
                for f in fields {
                    out.extend_from_slice(&f);
                }
                out
            }
            "array" => {
                let mut out = vec![0x5e];
                out.extend_from_slice(&self.field_type()?);
                out
            }
            _ => return Err(self.p.err(format!("unknown composite type `{kw}`"))),
        };
        self.p.expect_rparen()?;
        Ok(out)
    }

    // ---------------------------------------------------------------
    // Campos
    // ---------------------------------------------------------------

    /// `(export "n")*` inline.
    fn inline_exports(&mut self, kind: u8, idx: u32) -> Result<(), Error> {
        while self.p.is_lparen_kw("export") {
            self.p.bump();
            self.p.bump();
            let name = self.p.expect_name()?;
            self.p.expect_rparen()?;
            self.push_export(&name, kind, idx);
        }
        Ok(())
    }

    fn push_export(&mut self, name: &str, kind: u8, idx: u32) {
        let mut e = Vec::new();
        enc::bytes(&mut e, name.as_bytes());
        e.push(kind);
        enc::u32(&mut e, idx);
        self.exports.push(e);
    }

    /// `(import "m" "n")` inline, se houver.
    fn inline_import(&mut self) -> Result<Option<Vec<u8>>, Error> {
        if !self.p.is_lparen_kw("import") {
            return Ok(None);
        }
        self.p.bump();
        self.p.bump();
        let m = self.p.expect_name()?;
        let n = self.p.expect_name()?;
        self.p.expect_rparen()?;
        let mut e = Vec::new();
        enc::bytes(&mut e, m.as_bytes());
        enc::bytes(&mut e, n.as_bytes());
        Ok(Some(e))
    }

    fn func_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("func")?;
        let id = self.p.opt_id()?;
        let idx = self.take_next(Sp::Func);
        if let Some(id) = &id {
            self.func_names.push((idx, id.clone()));
        }
        self.inline_exports(0, idx)?;
        if let Some(mut imp) = self.inline_import()? {
            let tu = self.type_use(true)?;
            let ti = self.resolve_type_use(&tu)?;
            self.p.expect_rparen()?;
            imp.push(0x00);
            enc::u32(&mut imp, ti);
            self.imports.push(imp);
            return Ok(());
        }
        let tu = self.type_use(true)?;
        let ti = self.resolve_type_use(&tu)?;
        let mut decl = Vec::new();
        enc::u32(&mut decl, ti);
        self.func_decls.push(decl);

        let params = self.param_types(&tu, ti);
        let mut body = Body::default();
        let mut names = Vec::new();
        for (i, n) in tu.names.iter().enumerate() {
            if let Some(n) = n {
                if body.locals.insert(n.clone(), i as u32).is_some() {
                    return Err(self.p.err(format!("duplicate local ${n}")));
                }
                names.push((i as u32, n.clone()));
            }
        }
        let mut locals: Vec<ValType> = Vec::new();
        while self.p.is_lparen_kw("local") {
            self.p.bump();
            self.p.bump();
            if let Some(n) = self.p.opt_id()? {
                let i = (params.len() + locals.len()) as u32;
                if body.locals.insert(n.clone(), i).is_some() {
                    return Err(self.p.err(format!("duplicate local ${n}")));
                }
                names.push((i, n));
                locals.push(self.val_type()?);
            } else {
                while !self.p.is_rparen() {
                    locals.push(self.val_type()?);
                }
            }
            self.p.expect_rparen()?;
        }
        if !names.is_empty() {
            self.local_names.push((idx, names));
        }
        let mut code = Vec::new();
        self.instrs(&mut body, &mut code)?;
        self.p.expect_rparen()?;
        code.push(0x0b);

        // Locais comprimidos: tipos iguais consecutivos viram (n, t).
        let mut groups: Vec<(u32, &ValType)> = Vec::new();
        for t in &locals {
            match groups.last_mut() {
                Some((n, lt)) if *lt == t => *n += 1,
                _ => groups.push((1, t)),
            }
        }
        let mut f = Vec::new();
        enc::u32(&mut f, groups.len() as u32);
        for (n, t) in groups {
            enc::u32(&mut f, n);
            f.extend_from_slice(t);
        }
        f.extend_from_slice(&code);
        let mut entry = Vec::new();
        enc::bytes(&mut entry, &f);
        self.codes.push(entry);
        Ok(())
    }

    /// Endereçamento opcional `i32`/`i64` (memory64/table64).
    fn addr_type(&mut self) -> bool {
        if self.p.eat_kw("i64") {
            true
        } else {
            self.p.eat_kw("i32");
            false
        }
    }

    fn limits(&mut self, is64: bool, extra_flags: &mut u8) -> Result<Vec<u8>, Error> {
        let min = self.u64_lit()?;
        let max = if is_num_atom(self.p.peek()) {
            Some(self.u64_lit()?)
        } else {
            None
        };
        let mut flags = 0u8;
        if max.is_some() {
            flags |= 0x01;
        }
        if is64 {
            flags |= 0x04;
        }
        if self.p.eat_kw("shared") {
            flags |= 0x02;
        }
        flags |= *extra_flags;
        *extra_flags = flags;
        let mut out = Vec::new();
        enc::u64(&mut out, min);
        if let Some(m) = max {
            enc::u64(&mut out, m);
        }
        Ok(out)
    }

    fn u64_lit(&mut self) -> Result<u64, Error> {
        match self.p.atom() {
            Some(a) => {
                let v = num::parse_u64(a)
                    .ok_or_else(|| self.p.err(format!("malformed number `{a}`")))?;
                self.p.bump();
                Ok(v)
            }
            None => Err(self.p.unexpected()),
        }
    }

    /// Tipo de tabela: `addr? limits reftype` → bytes (reftype + limites).
    fn table_type(&mut self) -> Result<Vec<u8>, Error> {
        let is64 = self.addr_type();
        let mut flags = 0;
        let lim = self.limits(is64, &mut flags)?;
        let rt = self.ref_type()?;
        let mut out = rt;
        out.push(flags);
        out.extend_from_slice(&lim);
        Ok(out)
    }

    /// Tipo de memória: `addr? limits shared? (pagesize n)?`.
    fn mem_type(&mut self) -> Result<Vec<u8>, Error> {
        let is64 = self.addr_type();
        let mut flags = 0;
        let lim = self.limits(is64, &mut flags)?;
        let mut page = None;
        if self.p.is_lparen_kw("pagesize") {
            self.p.bump();
            self.p.bump();
            let v = self.u64_lit()?;
            if !v.is_power_of_two() {
                return Err(self.p.err("invalid custom page size"));
            }
            page = Some(v.trailing_zeros());
            self.p.expect_rparen()?;
            flags |= 0x08;
        }
        let mut out = vec![flags];
        out.extend_from_slice(&lim);
        if let Some(pg) = page {
            enc::u32(&mut out, pg);
        }
        Ok(out)
    }

    fn global_type(&mut self) -> Result<Vec<u8>, Error> {
        if self.p.is_lparen_kw("mut") {
            self.p.bump();
            self.p.bump();
            let mut t = self.val_type()?;
            self.p.expect_rparen()?;
            t.push(1);
            Ok(t)
        } else {
            let mut t = self.val_type()?;
            t.push(0);
            Ok(t)
        }
    }

    /// Expressão constante até o `)` (sem consumi-lo), com `end`.
    fn const_expr(&mut self) -> Result<Vec<u8>, Error> {
        let mut b = Body::default();
        let mut out = Vec::new();
        self.instrs(&mut b, &mut out)?;
        out.push(0x0b);
        Ok(out)
    }

    /// `(offset instr*)` ou uma instrução dobrada sozinha.
    fn offset_expr(&mut self) -> Result<Vec<u8>, Error> {
        if self.p.is_lparen_kw("offset") {
            self.p.bump();
            self.p.bump();
            let e = self.const_expr()?;
            self.p.expect_rparen()?;
            Ok(e)
        } else {
            let mut b = Body::default();
            let mut out = Vec::new();
            self.folded(&mut b, &mut out)?;
            out.push(0x0b);
            Ok(out)
        }
    }

    /// Item de elemento: `(item instr*)` ou uma instrução dobrada.
    fn elem_item(&mut self) -> Result<Vec<u8>, Error> {
        if self.p.is_lparen_kw("item") {
            self.p.bump();
            self.p.bump();
            let e = self.const_expr()?;
            self.p.expect_rparen()?;
            Ok(e)
        } else {
            let mut b = Body::default();
            let mut out = Vec::new();
            self.folded(&mut b, &mut out)?;
            out.push(0x0b);
            Ok(out)
        }
    }

    fn table_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("table")?;
        self.p.opt_id()?;
        let idx = self.take_next(Sp::Table);
        self.inline_exports(1, idx)?;
        if let Some(mut imp) = self.inline_import()? {
            let tt = self.table_type()?;
            self.p.expect_rparen()?;
            imp.push(0x01);
            imp.extend_from_slice(&tt);
            self.imports.push(imp);
            return Ok(());
        }
        let is64 = self.addr_type();
        if is_num_atom(self.p.peek()) {
            let mut flags = 0;
            let lim = self.limits(is64, &mut flags)?;
            let rt = self.ref_type()?;
            let mut tt = rt;
            tt.push(flags);
            tt.extend_from_slice(&lim);
            let def = if self.p.is_rparen() {
                tt
            } else {
                let e = self.const_expr()?;
                let mut d = vec![0x40, 0x00];
                d.extend_from_slice(&tt);
                d.extend_from_slice(&e);
                d
            };
            self.p.expect_rparen()?;
            self.table_defs.push(def);
            return Ok(());
        }
        // `(table reftype (elem ...))`: tamanho = número de itens.
        let rt = self.ref_type()?;
        self.p.expect_lparen()?;
        self.p.expect_kw("elem")?;
        let items = if self.p.is_lparen() {
            let mut v = Vec::new();
            while self.p.is_lparen() {
                v.push(self.elem_item()?);
            }
            ElemItems::Exprs(v)
        } else {
            let mut v = Vec::new();
            while let Some(f) = self.opt_idx(Sp::Func)? {
                v.push(f);
            }
            ElemItems::Funcs(v)
        };
        self.p.expect_rparen()?;
        self.p.expect_rparen()?;
        let n = match &items {
            ElemItems::Funcs(v) => v.len(),
            ElemItems::Exprs(v) => v.len(),
        } as u64;
        let mut tt = rt.clone();
        tt.push(0x01 | if is64 { 0x04 } else { 0 });
        enc::u64(&mut tt, n);
        enc::u64(&mut tt, n);
        self.table_defs.push(tt);
        let offset = if is64 {
            vec![0x42, 0x00, 0x0b]
        } else {
            vec![0x41, 0x00, 0x0b]
        };
        self.take_next(Sp::Elem);
        let seg = encode_elem(ElemMode::Active { table: idx, offset }, &rt, items);
        self.elem_defs.push(seg);
        Ok(())
    }

    fn memory_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("memory")?;
        self.p.opt_id()?;
        let idx = self.take_next(Sp::Mem);
        self.inline_exports(2, idx)?;
        if let Some(mut imp) = self.inline_import()? {
            let mt = self.mem_type()?;
            self.p.expect_rparen()?;
            imp.push(0x02);
            imp.extend_from_slice(&mt);
            self.imports.push(imp);
            return Ok(());
        }
        if is_num_atom(self.p.peek_at(1)) && matches!(self.p.atom(), Some("i32" | "i64"))
            || is_num_atom(self.p.peek())
        {
            let mt = self.mem_type()?;
            self.p.expect_rparen()?;
            self.mem_defs.push(mt);
            return Ok(());
        }
        // `(memory (pagesize n)? (data "..."))`: tamanho em páginas cobre os dados.
        let is64 = self.addr_type();
        let mut page_log = None;
        if self.p.is_lparen_kw("pagesize") {
            self.p.bump();
            self.p.bump();
            let v = self.u64_lit()?;
            if !v.is_power_of_two() {
                return Err(self.p.err("invalid custom page size"));
            }
            page_log = Some(v.trailing_zeros());
            self.p.expect_rparen()?;
        }
        self.p.expect_lparen()?;
        self.p.expect_kw("data")?;
        let mut bytes = Vec::new();
        while let Some(s) = self.p.opt_string() {
            bytes.extend_from_slice(&s);
        }
        self.p.expect_rparen()?;
        self.p.expect_rparen()?;
        let page = 1u64 << page_log.unwrap_or(16);
        let pages = (bytes.len() as u64).div_ceil(page);
        let mut mt =
            vec![0x01 | if is64 { 0x04 } else { 0 } | if page_log.is_some() { 0x08 } else { 0 }];
        enc::u64(&mut mt, pages);
        enc::u64(&mut mt, pages);
        if let Some(l) = page_log {
            enc::u32(&mut mt, l);
        }
        self.mem_defs.push(mt);
        self.take_next(Sp::Data);
        let offset = if is64 {
            vec![0x42, 0x00, 0x0b]
        } else {
            vec![0x41, 0x00, 0x0b]
        };
        self.data_defs
            .push(encode_data(Some((idx, offset)), &bytes));
        Ok(())
    }

    fn global_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("global")?;
        self.p.opt_id()?;
        let idx = self.take_next(Sp::Global);
        self.inline_exports(3, idx)?;
        if let Some(mut imp) = self.inline_import()? {
            let gt = self.global_type()?;
            self.p.expect_rparen()?;
            imp.push(0x03);
            imp.extend_from_slice(&gt);
            self.imports.push(imp);
            return Ok(());
        }
        let mut g = self.global_type()?;
        g.extend_from_slice(&self.const_expr()?);
        self.p.expect_rparen()?;
        self.global_defs.push(g);
        Ok(())
    }

    fn tag_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("tag")?;
        self.p.opt_id()?;
        let idx = self.take_next(Sp::Tag);
        self.inline_exports(4, idx)?;
        let imp = self.inline_import()?;
        let tu = self.type_use(true)?;
        let ti = self.resolve_type_use(&tu)?;
        self.p.expect_rparen()?;
        let mut t = vec![0x00];
        enc::u32(&mut t, ti);
        match imp {
            Some(mut imp) => {
                imp.push(0x04);
                imp.extend_from_slice(&t);
                self.imports.push(imp);
            }
            None => self.tag_defs.push(t),
        }
        Ok(())
    }

    fn import_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("import")?;
        let m = self.p.expect_name()?;
        if !matches!(self.p.peek(), Some(Tok::Str(_))) {
            let mut shared = Vec::new();
            while self.p.is_lparen_kw("item") {
                self.p.bump();
                self.p.bump();
                let n = self.p.expect_name()?;
                if self.p.is_lparen() {
                    let desc = self.import_desc()?;
                    self.push_import(&m, &n, &desc);
                } else {
                    shared.push(n);
                }
                self.p.expect_rparen()?;
            }
            if shared.is_empty() {
                // Grupo vazio: não importa nada, mas um `typeuse` ainda
                // acrescenta o tipo implícito.
                if matches!(self.p.lparen_kw(), Some("func" | "tag")) {
                    self.p.bump();
                    self.p.bump();
                    if self.p.opt_id()?.is_some() {
                        return Err(self.p.err("identifier not allowed in import group"));
                    }
                    let tu = self.type_use(true)?;
                    self.resolve_type_use(&tu)?;
                    self.p.expect_rparen()?;
                } else if self.p.is_lparen() {
                    self.p.skip_sexpr()?;
                }
            } else {
                let start = self.p.pos();
                for n in &shared {
                    self.p.set_pos(start);
                    let desc = self.import_desc()?;
                    self.push_import(&m, n, &desc);
                }
            }
        } else {
            let n = self.p.expect_name()?;
            let desc = self.import_desc()?;
            self.push_import(&m, &n, &desc);
        }
        self.p.expect_rparen()?;
        Ok(())
    }

    fn push_import(&mut self, m: &str, n: &str, desc: &[u8]) {
        let mut imp = Vec::new();
        enc::bytes(&mut imp, m.as_bytes());
        enc::bytes(&mut imp, n.as_bytes());
        imp.extend_from_slice(desc);
        self.imports.push(imp);
    }

    /// Descritor de import `(func ...)`, `(table ...)` etc. → bytes.
    fn import_desc(&mut self) -> Result<Vec<u8>, Error> {
        self.p.expect_lparen()?;
        let kind = self.p.expect_atom()?;
        let id = self.p.opt_id()?;
        let mut imp = Vec::new();
        match kind {
            "func" => {
                let idx = self.take_next(Sp::Func);
                if let Some(id) = id {
                    self.func_names.push((idx, id));
                }
                let tu = self.type_use(true)?;
                let ti = self.resolve_type_use(&tu)?;
                imp.push(0x00);
                enc::u32(&mut imp, ti);
            }
            "table" => {
                self.take_next(Sp::Table);
                let tt = self.table_type()?;
                imp.push(0x01);
                imp.extend_from_slice(&tt);
            }
            "memory" => {
                self.take_next(Sp::Mem);
                let mt = self.mem_type()?;
                imp.push(0x02);
                imp.extend_from_slice(&mt);
            }
            "global" => {
                self.take_next(Sp::Global);
                let gt = self.global_type()?;
                imp.push(0x03);
                imp.extend_from_slice(&gt);
            }
            "tag" => {
                self.take_next(Sp::Tag);
                let tu = self.type_use(true)?;
                let ti = self.resolve_type_use(&tu)?;
                imp.push(0x04);
                imp.push(0x00);
                enc::u32(&mut imp, ti);
            }
            _ => return Err(self.p.err(format!("unknown import kind `{kind}`"))),
        }
        self.p.expect_rparen()?;
        Ok(imp)
    }

    fn export_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("export")?;
        let name = self.p.expect_name()?;
        self.p.expect_lparen()?;
        let kind = self.p.expect_atom()?;
        let (k, sp) = match kind {
            "func" => (0, Sp::Func),
            "table" => (1, Sp::Table),
            "memory" => (2, Sp::Mem),
            "global" => (3, Sp::Global),
            "tag" => (4, Sp::Tag),
            _ => return Err(self.p.err(format!("unknown export kind `{kind}`"))),
        };
        let idx = self.idx(sp)?;
        self.p.expect_rparen()?;
        self.p.expect_rparen()?;
        self.push_export(&name, k, idx);
        Ok(())
    }

    fn start_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("start")?;
        let f = self.idx(Sp::Func)?;
        self.p.expect_rparen()?;
        if self.start.is_some() {
            return Err(self.p.err("multiple start sections"));
        }
        self.start = Some(f);
        Ok(())
    }

    /// Há uma instrução dobrada (que não seja `item`/`ref`) no `(` atual?
    fn at_folded_instr(&self) -> bool {
        matches!(self.p.lparen_kw(), Some(k) if !matches!(k, "item" | "ref" | "table" | "memory" | "offset"))
    }

    fn elem_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("elem")?;
        self.p.opt_id()?;
        self.take_next(Sp::Elem);
        let mut explicit_table = false;
        let mode = if self.p.eat_kw("declare") {
            ElemMode::Declarative
        } else if self.p.is_lparen_kw("table") {
            explicit_table = true;
            self.p.bump();
            self.p.bump();
            let table = self.idx(Sp::Table)?;
            self.p.expect_rparen()?;
            let offset = self.offset_expr()?;
            ElemMode::Active { table, offset }
        } else if self.p.is_lparen_kw("offset") || self.at_folded_instr() {
            let offset = self.offset_expr()?;
            ElemMode::Active { table: 0, offset }
        } else if (is_num_atom(self.p.peek()) || matches!(self.p.peek(), Some(Tok::Id(_))))
            && matches!(self.p.peek_at(1), Some(Tok::LParen))
        {
            let table = self.idx(Sp::Table)?;
            let offset = self.offset_expr()?;
            ElemMode::Active { table, offset }
        } else {
            ElemMode::Passive
        };
        let (rt, items) = if self.p.eat_kw("func") {
            let mut v = Vec::new();
            while let Some(f) = self.opt_idx(Sp::Func)? {
                v.push(f);
            }
            (vec![0x70], ElemItems::Funcs(v))
        } else if self.is_ref_type() {
            let rt = self.ref_type()?;
            let mut v = Vec::new();
            while self.p.is_lparen() {
                v.push(self.elem_item()?);
            }
            (rt, ElemItems::Exprs(v))
        } else {
            // Forma antiga `(elem offset funcidx*)`: só ativo na tabela 0,
            // sem `(table x)`.
            if explicit_table || !matches!(mode, ElemMode::Active { .. }) {
                return Err(self.p.unexpected());
            }
            let mut v = Vec::new();
            while let Some(f) = self.opt_idx(Sp::Func)? {
                v.push(f);
            }
            (vec![0x70], ElemItems::Funcs(v))
        };
        self.p.expect_rparen()?;
        self.elem_defs.push(encode_elem(mode, &rt, items));
        Ok(())
    }

    fn data_field(&mut self) -> Result<(), Error> {
        self.p.expect_lparen()?;
        self.p.expect_kw("data")?;
        self.p.opt_id()?;
        self.take_next(Sp::Data);
        let active = if self.p.is_lparen_kw("memory") {
            self.p.bump();
            self.p.bump();
            let mem = self.idx(Sp::Mem)?;
            self.p.expect_rparen()?;
            Some((mem, self.offset_expr()?))
        } else if self.p.is_lparen_kw("offset") || self.at_folded_instr() {
            Some((0, self.offset_expr()?))
        } else if (is_num_atom(self.p.peek()) || matches!(self.p.peek(), Some(Tok::Id(_))))
            && matches!(self.p.peek_at(1), Some(Tok::LParen))
        {
            let mem = self.idx(Sp::Mem)?;
            Some((mem, self.offset_expr()?))
        } else {
            None
        };
        let mut bytes = Vec::new();
        while let Some(s) = self.p.opt_string() {
            bytes.extend_from_slice(&s);
        }
        self.p.expect_rparen()?;
        self.data_defs.push(encode_data(active, &bytes));
        Ok(())
    }

    // ---------------------------------------------------------------
    // Montagem
    // ---------------------------------------------------------------

    fn finish(self) -> Vec<u8> {
        let mut out = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
        enc::vec_section(&mut out, 1, &self.type_entries);
        enc::vec_section(&mut out, 2, &self.imports);
        enc::vec_section(&mut out, 3, &self.func_decls);
        enc::vec_section(&mut out, 4, &self.table_defs);
        enc::vec_section(&mut out, 5, &self.mem_defs);
        enc::vec_section(&mut out, 13, &self.tag_defs);
        enc::vec_section(&mut out, 6, &self.global_defs);
        enc::vec_section(&mut out, 7, &self.exports);
        if let Some(s) = self.start {
            let mut b = Vec::new();
            enc::u32(&mut b, s);
            enc::section(&mut out, 8, &b);
        }
        enc::vec_section(&mut out, 9, &self.elem_defs);
        if !self.data_defs.is_empty() || self.uses_datacount {
            let mut b = Vec::new();
            enc::u32(&mut b, self.data_defs.len() as u32);
            enc::section(&mut out, 12, &b);
        }
        enc::vec_section(&mut out, 10, &self.codes);
        enc::vec_section(&mut out, 11, &self.data_defs);
        self.name_section(&mut out);
        out
    }

    /// Seção customizada `name`: nome do módulo, das funções e dos locais.
    fn name_section(&self, out: &mut Vec<u8>) {
        if self.module_name.is_none() && self.func_names.is_empty() && self.local_names.is_empty() {
            return;
        }
        let mut body = Vec::new();
        enc::bytes(&mut body, b"name");
        if let Some(n) = &self.module_name {
            let mut sub = Vec::new();
            enc::bytes(&mut sub, n.as_bytes());
            body.push(0);
            enc::bytes(&mut body, &sub);
        }
        if !self.func_names.is_empty() {
            let mut names = self.func_names.clone();
            names.sort_by_key(|(i, _)| *i);
            let mut sub = Vec::new();
            enc::u32(&mut sub, names.len() as u32);
            for (i, n) in names {
                enc::u32(&mut sub, i);
                enc::bytes(&mut sub, n.as_bytes());
            }
            body.push(1);
            enc::bytes(&mut body, &sub);
        }
        if !self.local_names.is_empty() {
            let mut funcs = self.local_names.clone();
            funcs.sort_by_key(|(i, _)| *i);
            let mut sub = Vec::new();
            enc::u32(&mut sub, funcs.len() as u32);
            for (f, mut locals) in funcs {
                locals.sort_by_key(|(i, _)| *i);
                enc::u32(&mut sub, f);
                enc::u32(&mut sub, locals.len() as u32);
                for (i, n) in locals {
                    enc::u32(&mut sub, i);
                    enc::bytes(&mut sub, n.as_bytes());
                }
            }
            body.push(2);
            enc::bytes(&mut body, &sub);
        }
        enc::section(out, 0, &body);
    }
}

pub(crate) fn encode_ref(null: bool, ht: Vec<u8>) -> ValType {
    // Forma curta para tipos anuláveis abstratos (`funcref` etc.).
    if null && ht.len() == 1 && (0x69..=0x74).contains(&ht[0]) {
        return ht;
    }
    let mut v = vec![if null { 0x63 } else { 0x64 }];
    v.extend_from_slice(&ht);
    v
}

fn encode_func_type(params: &[ValType], results: &[ValType]) -> Vec<u8> {
    let mut out = vec![0x60];
    enc::u32(&mut out, params.len() as u32);
    for p in params {
        out.extend_from_slice(p);
    }
    enc::u32(&mut out, results.len() as u32);
    for r in results {
        out.extend_from_slice(r);
    }
    out
}

fn encode_elem(mode: ElemMode, rt: &[u8], items: ElemItems) -> Vec<u8> {
    let mut out = Vec::new();
    let funcref = rt == [0x70];
    match items {
        ElemItems::Funcs(fs) => {
            match mode {
                ElemMode::Active { table: 0, offset } => {
                    out.push(0x00);
                    out.extend_from_slice(&offset);
                }
                ElemMode::Active { table, offset } => {
                    out.push(0x02);
                    enc::u32(&mut out, table);
                    out.extend_from_slice(&offset);
                    out.push(0x00);
                }
                ElemMode::Passive => out.extend_from_slice(&[0x01, 0x00]),
                ElemMode::Declarative => out.extend_from_slice(&[0x03, 0x00]),
            }
            enc::u32(&mut out, fs.len() as u32);
            for f in fs {
                enc::u32(&mut out, f);
            }
        }
        ElemItems::Exprs(es) => {
            match mode {
                ElemMode::Active { table: 0, offset } if funcref => {
                    out.push(0x04);
                    out.extend_from_slice(&offset);
                }
                ElemMode::Active { table, offset } => {
                    out.push(0x06);
                    enc::u32(&mut out, table);
                    out.extend_from_slice(&offset);
                    out.extend_from_slice(rt);
                }
                ElemMode::Passive => {
                    out.push(0x05);
                    out.extend_from_slice(rt);
                }
                ElemMode::Declarative => {
                    out.push(0x07);
                    out.extend_from_slice(rt);
                }
            }
            enc::u32(&mut out, es.len() as u32);
            for e in es {
                out.extend_from_slice(&e);
            }
        }
    }
    out
}

fn encode_data(active: Option<(u32, Vec<u8>)>, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    match active {
        None => out.push(0x01),
        Some((0, off)) => {
            out.push(0x00);
            out.extend_from_slice(&off);
        }
        Some((m, off)) => {
            out.push(0x02);
            enc::u32(&mut out, m);
            out.extend_from_slice(&off);
        }
    }
    enc::bytes(&mut out, bytes);
    out
}
