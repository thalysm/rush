//! Decodificador do binário `.wasm`: todas as seções, na ordem da
//! especificação, com os corpos das funções já lidos em [`Op`] (opcode e
//! imediatos), prontos para o validador e o compilador.

use std::collections::HashMap;
use std::rc::Rc;

use crate::reader::{Reader, R};
use crate::types::*;
use crate::Error;

/// Tipo de uma importação ou exportação.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExternKind {
    Func,
    Table,
    Memory,
    Global,
    Tag,
}

impl ExternKind {
    pub fn name(self) -> &'static str {
        match self {
            ExternKind::Func => "function",
            ExternKind::Table => "table",
            ExternKind::Memory => "memory",
            ExternKind::Global => "global",
            ExternKind::Tag => "tag",
        }
    }
}

#[derive(Clone, Debug)]
pub enum ImportDesc {
    Func(u32),
    Table(TableType),
    Memory(MemType),
    Global(GlobalType),
    Tag(TagType),
}

impl ImportDesc {
    pub fn kind(&self) -> ExternKind {
        match self {
            ImportDesc::Func(_) => ExternKind::Func,
            ImportDesc::Table(_) => ExternKind::Table,
            ImportDesc::Memory(_) => ExternKind::Memory,
            ImportDesc::Global(_) => ExternKind::Global,
            ImportDesc::Tag(_) => ExternKind::Tag,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Import {
    pub module: String,
    pub name: String,
    pub desc: ImportDesc,
}

#[derive(Clone, Debug)]
pub struct Export {
    pub name: String,
    pub kind: ExternKind,
    pub index: u32,
}

/// Argumento de acesso à memória.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MemArg {
    /// log2 do alinhamento.
    pub align: u32,
    pub offset: u64,
    pub mem: u32,
}

/// Cláusula de captura do `try_table`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Catch {
    /// 0 `catch`, 1 `catch_ref`, 2 `catch_all`, 3 `catch_all_ref`.
    pub kind: u8,
    pub tag: u32,
    pub label: u32,
}

/// Imediatos de uma instrução.
#[derive(Clone, Debug, PartialEq)]
pub enum Imm {
    None,
    Idx(u32),
    Idx2(u32, u32),
    Block(BlockType),
    Mem(MemArg),
    MemLane(MemArg, u8),
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
    V128(u128),
    Shuffle(Box<[u8; 16]>),
    Lane(u8),
    /// Alvos e, no fim, o padrão.
    BrTable(Box<[u32]>),
    /// `select` com tipos explícitos.
    SelectT(Box<[ValType]>),
    Ref(ValType),
    TryTable(BlockType, Box<[Catch]>),
}

/// Instrução decodificada. `code`: o byte do opcode; os prefixados são
/// `0xFC00 | sub` e `0xD000 + sub` (SIMD, até 0xD113).
#[derive(Clone, Debug, PartialEq)]
pub struct Op {
    pub code: u16,
    pub imm: Imm,
}

pub const FC: u16 = 0xFC00;
pub const FD: u16 = 0xD000;

/// Expressão constante (inicializadores e deslocamentos).
pub type ConstExpr = Vec<Op>;

#[derive(Clone, Debug)]
pub struct TableDef {
    pub ty: TableType,
    pub init: Option<ConstExpr>,
}

#[derive(Clone, Debug)]
pub struct GlobalDef {
    pub ty: GlobalType,
    pub init: ConstExpr,
}

#[derive(Clone, Debug)]
pub enum SegMode {
    Passive,
    Active { index: u32, offset: ConstExpr },
    Declarative,
}

#[derive(Clone, Debug)]
pub struct ElemSeg {
    pub ty: ValType,
    pub mode: SegMode,
    pub items: Vec<ConstExpr>,
}

#[derive(Clone, Debug)]
pub struct DataSeg {
    pub mode: SegMode,
    pub bytes: Rc<[u8]>,
}

#[derive(Clone, Debug, Default)]
pub struct FuncBody {
    pub locals: Vec<ValType>,
    pub ops: Vec<Op>,
}

/// Nomes da seção `name` (só para mensagens e pilhas).
#[derive(Clone, Debug, Default)]
pub struct Names {
    pub module: Option<String>,
    pub funcs: HashMap<u32, String>,
}

/// Módulo decodificado (ainda não validado).
#[derive(Clone, Debug, Default)]
pub struct Module {
    pub types: Vec<FuncType>,
    pub imports: Vec<Import>,
    /// Tipo de cada função definida.
    pub funcs: Vec<u32>,
    pub tables: Vec<TableDef>,
    pub memories: Vec<MemType>,
    pub globals: Vec<GlobalDef>,
    pub tags: Vec<TagType>,
    pub exports: Vec<Export>,
    pub start: Option<u32>,
    pub elems: Vec<ElemSeg>,
    pub datas: Vec<DataSeg>,
    pub data_count: Option<u32>,
    pub codes: Vec<FuncBody>,
    pub customs: Vec<(String, Rc<[u8]>)>,
    pub names: Names,
    // Contagens de importados por tipo (os índices de cada espaço começam
    // pelos importados).
    pub n_func_imports: u32,
    pub n_table_imports: u32,
    pub n_mem_imports: u32,
    pub n_global_imports: u32,
    pub n_tag_imports: u32,
}

impl Module {
    /// Tipo da função `i` (importada ou definida).
    pub fn func_type_index(&self, i: u32) -> Option<u32> {
        if i < self.n_func_imports {
            self.imports
                .iter()
                .filter_map(|im| match im.desc {
                    ImportDesc::Func(t) => Some(t),
                    _ => None,
                })
                .nth(i as usize)
        } else {
            self.funcs.get((i - self.n_func_imports) as usize).copied()
        }
    }

    pub fn table_type(&self, i: u32) -> Option<TableType> {
        if i < self.n_table_imports {
            self.imports
                .iter()
                .filter_map(|im| match im.desc {
                    ImportDesc::Table(t) => Some(t),
                    _ => None,
                })
                .nth(i as usize)
        } else {
            self.tables
                .get((i - self.n_table_imports) as usize)
                .map(|t| t.ty)
        }
    }

    pub fn mem_type(&self, i: u32) -> Option<MemType> {
        if i < self.n_mem_imports {
            self.imports
                .iter()
                .filter_map(|im| match im.desc {
                    ImportDesc::Memory(t) => Some(t),
                    _ => None,
                })
                .nth(i as usize)
        } else {
            self.memories
                .get((i - self.n_mem_imports) as usize)
                .copied()
        }
    }

    pub fn global_type(&self, i: u32) -> Option<GlobalType> {
        if i < self.n_global_imports {
            self.imports
                .iter()
                .filter_map(|im| match im.desc {
                    ImportDesc::Global(t) => Some(t),
                    _ => None,
                })
                .nth(i as usize)
        } else {
            self.globals
                .get((i - self.n_global_imports) as usize)
                .map(|g| g.ty)
        }
    }

    pub fn tag_type(&self, i: u32) -> Option<TagType> {
        if i < self.n_tag_imports {
            self.imports
                .iter()
                .filter_map(|im| match im.desc {
                    ImportDesc::Tag(t) => Some(t),
                    _ => None,
                })
                .nth(i as usize)
        } else {
            self.tags.get((i - self.n_tag_imports) as usize).copied()
        }
    }

    pub fn total_funcs(&self) -> u32 {
        self.n_func_imports + self.funcs.len() as u32
    }
    pub fn total_tables(&self) -> u32 {
        self.n_table_imports + self.tables.len() as u32
    }
    pub fn total_mems(&self) -> u32 {
        self.n_mem_imports + self.memories.len() as u32
    }
    pub fn total_globals(&self) -> u32 {
        self.n_global_imports + self.globals.len() as u32
    }
    pub fn total_tags(&self) -> u32 {
        self.n_tag_imports + self.tags.len() as u32
    }
}

/// Teto de locais por função (o mesmo dos navegadores).
const MAX_LOCALS: u64 = 50_000;

/// Decodifica o binário inteiro.
pub fn decode(bytes: &[u8]) -> Result<Module, Error> {
    let mut r = Reader::new(bytes, 0);
    if r.remaining() < 4 || r.bytes(4)? != b"\0asm" {
        return Err(Error::malformed("magic header not detected"));
    }
    if r.remaining() < 4 {
        return Err(Error::malformed("unexpected end"));
    }
    if r.bytes(4)? != [1, 0, 0, 0] {
        return Err(Error::malformed("unknown binary version"));
    }
    let mut m = Module::default();
    let mut last_order = 0u8;
    let mut func_count: Option<u32> = None;
    let mut saw_code = false;
    while !r.eof() {
        let id = r.byte()?;
        let size = r.u32()? as usize;
        if size > r.remaining() {
            return r.err("unexpected end of section or function");
        }
        let start = r.pos;
        let body = r.bytes(size)?;
        let mut s = Reader::new(body, start);
        // Ordem das seções: a tag (13) fica entre memória e global, e a
        // contagem de dados (12) entre elem e código.
        let order = match id {
            0 => 0,
            1 => 1,
            2 => 2,
            3 => 3,
            4 => 4,
            5 => 5,
            13 => 6,
            6 => 7,
            7 => 8,
            8 => 9,
            9 => 10,
            12 => 11,
            10 => 12,
            11 => 13,
            _ => return Err(Error::malformed(format!("malformed section id {id}"))),
        };
        if order != 0 {
            if order <= last_order {
                return Err(Error::malformed("unexpected content after last section"));
            }
            last_order = order;
        }
        match id {
            0 => {
                let name = s.name()?;
                let data: Rc<[u8]> = s.data[s.pos..].into();
                s.pos = s.data.len();
                if name == "name" {
                    // Seção `name` malformada não invalida o módulo.
                    let _ = parse_names(&data, &mut m.names);
                }
                m.customs.push((name, data));
            }
            1 => {
                let n = s.count()?;
                for _ in 0..n {
                    let form = s.byte()?;
                    match form {
                        0x60 => {}
                        0x4E | 0x4F | 0x50 | 0x5E | 0x5F => {
                            return s.err("unsupported GC type");
                        }
                        _ => return s.err("malformed functype"),
                    }
                    let np = s.count()?;
                    let mut params = Vec::with_capacity(np as usize);
                    for _ in 0..np {
                        params.push(val_type(&mut s)?);
                    }
                    let nr = s.count()?;
                    let mut results = Vec::with_capacity(nr as usize);
                    for _ in 0..nr {
                        results.push(val_type(&mut s)?);
                    }
                    m.types.push(FuncType { params, results });
                }
            }
            2 => {
                let n = s.count()?;
                for _ in 0..n {
                    let module = s.name()?;
                    let name = s.name()?;
                    let kind = s.byte()?;
                    let desc = match kind {
                        0 => {
                            m.n_func_imports += 1;
                            ImportDesc::Func(s.u32()?)
                        }
                        1 => {
                            m.n_table_imports += 1;
                            ImportDesc::Table(table_type(&mut s)?)
                        }
                        2 => {
                            m.n_mem_imports += 1;
                            ImportDesc::Memory(mem_type(&mut s)?)
                        }
                        3 => {
                            m.n_global_imports += 1;
                            ImportDesc::Global(global_type(&mut s)?)
                        }
                        4 => {
                            m.n_tag_imports += 1;
                            ImportDesc::Tag(tag_type(&mut s)?)
                        }
                        _ => return s.err("malformed import kind"),
                    };
                    m.imports.push(Import { module, name, desc });
                }
            }
            3 => {
                let n = s.count()?;
                func_count = Some(n);
                for _ in 0..n {
                    m.funcs.push(s.u32()?);
                }
            }
            4 => {
                let n = s.count()?;
                for _ in 0..n {
                    if s.peek() == Some(0x40) {
                        s.byte()?;
                        if s.byte()? != 0 {
                            return s.err("malformed table");
                        }
                        let ty = table_type(&mut s)?;
                        let init = const_expr(&mut s)?;
                        m.tables.push(TableDef {
                            ty,
                            init: Some(init),
                        });
                    } else {
                        let ty = table_type(&mut s)?;
                        m.tables.push(TableDef { ty, init: None });
                    }
                }
            }
            5 => {
                let n = s.count()?;
                for _ in 0..n {
                    m.memories.push(mem_type(&mut s)?);
                }
            }
            13 => {
                let n = s.count()?;
                for _ in 0..n {
                    m.tags.push(tag_type(&mut s)?);
                }
            }
            6 => {
                let n = s.count()?;
                for _ in 0..n {
                    let ty = global_type(&mut s)?;
                    let init = const_expr(&mut s)?;
                    m.globals.push(GlobalDef { ty, init });
                }
            }
            7 => {
                let n = s.count()?;
                for _ in 0..n {
                    let name = s.name()?;
                    let kind = match s.byte()? {
                        0 => ExternKind::Func,
                        1 => ExternKind::Table,
                        2 => ExternKind::Memory,
                        3 => ExternKind::Global,
                        4 => ExternKind::Tag,
                        _ => return s.err("malformed export kind"),
                    };
                    let index = s.u32()?;
                    m.exports.push(Export { name, kind, index });
                }
            }
            8 => {
                m.start = Some(s.u32()?);
            }
            9 => {
                let n = s.count()?;
                for _ in 0..n {
                    m.elems.push(elem_seg(&mut s)?);
                }
            }
            12 => {
                m.data_count = Some(s.u32()?);
            }
            10 => {
                saw_code = true;
                let n = s.count()?;
                if func_count.unwrap_or(0) != n {
                    return Err(Error::malformed(
                        "function and code section have inconsistent lengths",
                    ));
                }
                for _ in 0..n {
                    let size = s.u32()? as usize;
                    let at = s.base + s.pos;
                    let b = s.bytes(size)?;
                    let mut f = Reader::new(b, at);
                    let body = func_body(&mut f, m.data_count.is_some())?;
                    m.codes.push(body);
                }
            }
            11 => {
                let n = s.count()?;
                if let Some(c) = m.data_count {
                    if c != n {
                        return Err(Error::malformed(
                            "data count and data section have inconsistent lengths",
                        ));
                    }
                }
                for _ in 0..n {
                    m.datas.push(data_seg(&mut s)?);
                }
            }
            _ => unreachable!(),
        }
        if !s.eof() {
            return Err(Error::malformed("section size mismatch"));
        }
    }
    if !saw_code && func_count.unwrap_or(0) != 0 {
        return Err(Error::malformed(
            "function and code section have inconsistent lengths",
        ));
    }
    if m.datas.is_empty() {
        if let Some(c) = m.data_count {
            if c != 0 {
                return Err(Error::malformed(
                    "data count and data section have inconsistent lengths",
                ));
            }
        }
    }
    Ok(m)
}

fn heap_type(r: &mut Reader) -> R<ValType> {
    match r.peek() {
        Some(0x70) => {
            r.byte()?;
            Ok(ValType::FuncRef)
        }
        Some(0x6F) => {
            r.byte()?;
            Ok(ValType::ExternRef)
        }
        Some(0x69) => {
            r.byte()?;
            Ok(ValType::ExnRef)
        }
        _ => {
            let _ = r.s33()?;
            r.err("unsupported heap type")
        }
    }
}

pub(crate) fn val_type(r: &mut Reader) -> R<ValType> {
    let b = r.byte()?;
    Ok(match b {
        0x7F => ValType::I32,
        0x7E => ValType::I64,
        0x7D => ValType::F32,
        0x7C => ValType::F64,
        0x7B => ValType::V128,
        0x70 => ValType::FuncRef,
        0x6F => ValType::ExternRef,
        0x69 => ValType::ExnRef,
        // `(ref null ht)`: as abstratas anuláveis equivalem às curtas.
        0x63 => heap_type(r)?,
        0x64 => {
            let _ = heap_type(r)?;
            return r.err("unsupported non-nullable reference type");
        }
        _ => {
            r.pos -= 1;
            return r.err("malformed value type");
        }
    })
}

fn ref_type(r: &mut Reader) -> R<ValType> {
    let t = val_type(r)?;
    if !t.is_ref() {
        return r.err("malformed reference type");
    }
    Ok(t)
}

fn limits(r: &mut Reader) -> R<(Limits, bool, bool)> {
    let flags = r.byte()?;
    if flags > 7 {
        return r.err("integer too large");
    }
    let shared = flags & 2 != 0;
    let is64 = flags & 4 != 0;
    let min = r.u64()?;
    let max = if flags & 1 != 0 { Some(r.u64()?) } else { None };
    Ok((Limits { min, max }, shared, is64))
}

fn table_type(r: &mut Reader) -> R<TableType> {
    let elem = ref_type(r)?;
    let (limits, shared, is64) = limits(r)?;
    if shared || is64 {
        return r.err("unsupported table type");
    }
    Ok(TableType { elem, limits })
}

fn mem_type(r: &mut Reader) -> R<MemType> {
    let (limits, shared, is64) = limits(r)?;
    if is64 {
        return Err(Error::invalid("memory64 is not supported"));
    }
    Ok(MemType { limits, shared })
}

fn global_type(r: &mut Reader) -> R<GlobalType> {
    let ty = val_type(r)?;
    let mutable = match r.byte()? {
        0 => false,
        1 => true,
        _ => return r.err("malformed mutability"),
    };
    Ok(GlobalType { ty, mutable })
}

fn tag_type(r: &mut Reader) -> R<TagType> {
    if r.byte()? != 0 {
        return r.err("malformed tag attribute");
    }
    Ok(TagType {
        type_index: r.u32()?,
    })
}

/// Expressão constante até o `end` (a validação de constância é do
/// validador).
fn const_expr(r: &mut Reader) -> R<ConstExpr> {
    let mut ops = Vec::new();
    loop {
        let op = read_op(r, true)?;
        if op.code == 0x0B {
            return Ok(ops);
        }
        ops.push(op);
    }
}

fn elem_seg(r: &mut Reader) -> R<ElemSeg> {
    let flags = r.u32()?;
    if flags > 7 {
        return r.err("malformed elements segment kind");
    }
    let passive_or_decl = flags & 1 != 0;
    let explicit_table = flags & 2 != 0;
    let exprs = flags & 4 != 0;
    let mode = if !passive_or_decl {
        let index = if explicit_table { r.u32()? } else { 0 };
        let offset = const_expr(r)?;
        SegMode::Active { index, offset }
    } else if explicit_table {
        SegMode::Declarative
    } else {
        SegMode::Passive
    };
    // Tipo: implícito (funcref) nas formas 0 e 4; senão elemkind (formas
    // de índices) ou reftype (formas de expressões).
    let ty = if flags == 0 || flags == 4 {
        ValType::FuncRef
    } else if exprs {
        ref_type(r)?
    } else {
        if r.byte()? != 0 {
            return r.err("malformed element kind");
        }
        ValType::FuncRef
    };
    let n = r.count()?;
    let mut items = Vec::with_capacity(n as usize);
    for _ in 0..n {
        if exprs {
            items.push(const_expr(r)?);
        } else {
            let f = r.u32()?;
            items.push(vec![Op {
                code: 0xD2,
                imm: Imm::Idx(f),
            }]);
        }
    }
    Ok(ElemSeg { ty, mode, items })
}

fn data_seg(r: &mut Reader) -> R<DataSeg> {
    let flags = r.u32()?;
    let mode = match flags {
        0 => SegMode::Active {
            index: 0,
            offset: const_expr(r)?,
        },
        1 => SegMode::Passive,
        2 => {
            let index = r.u32()?;
            SegMode::Active {
                index,
                offset: const_expr(r)?,
            }
        }
        _ => return r.err("malformed data segment kind"),
    };
    let n = r.u32()? as usize;
    let bytes = r.bytes(n)?.into();
    Ok(DataSeg { mode, bytes })
}

fn func_body(r: &mut Reader, has_data_count: bool) -> R<FuncBody> {
    let groups = r.count()?;
    let mut total: u64 = 0;
    let mut decl = Vec::new();
    for _ in 0..groups {
        let n = r.u32()?;
        total += n as u64;
        if total > MAX_LOCALS {
            return r.err("too many locals");
        }
        let t = val_type(r)?;
        decl.push((n, t));
    }
    let mut locals = Vec::with_capacity(total as usize);
    for (n, t) in decl {
        for _ in 0..n {
            locals.push(t);
        }
    }
    let mut ops = Vec::with_capacity(r.remaining() / 2);
    let mut depth = 1u32;
    loop {
        if r.eof() {
            return r.err("unexpected end of section or function");
        }
        let op = read_op(r, false)?;
        match op.code {
            0x02 | 0x03 | 0x04 | 0x06 | 0x1F => depth += 1,
            0x0B => {
                depth -= 1;
                if depth == 0 {
                    ops.push(op);
                    break;
                }
            }
            // `delegate` fecha o `try`.
            0x18 => depth -= 1,
            _ => {}
        }
        if !has_data_count && (op.code == FC | 8 || op.code == FC | 9) {
            return r.err("data count section required");
        }
        ops.push(op);
    }
    if !r.eof() {
        return Err(Error::malformed("section size mismatch"));
    }
    Ok(FuncBody { locals, ops })
}

fn memarg(r: &mut Reader) -> R<MemArg> {
    let flags = r.u32()?;
    if flags >= 128 {
        return r.err("malformed memop flags");
    }
    let mem = if flags & 0x40 != 0 { r.u32()? } else { 0 };
    let offset = r.u64()?;
    Ok(MemArg {
        align: flags & 0x3F,
        offset,
        mem,
    })
}

fn block_type(r: &mut Reader) -> R<BlockType> {
    match r.peek() {
        Some(0x40) => {
            r.byte()?;
            Ok(BlockType::Empty)
        }
        Some(0x7F | 0x7E | 0x7D | 0x7C | 0x7B | 0x70 | 0x6F | 0x69 | 0x63 | 0x64) => {
            Ok(BlockType::Value(val_type(r)?))
        }
        _ => {
            let i = r.s33()?;
            if i < 0 {
                return r.err("malformed block type");
            }
            Ok(BlockType::Func(i as u32))
        }
    }
}

/// Lê uma instrução. `in_const`: só para mensagens (as expressões
/// constantes usam o mesmo decodificador).
pub(crate) fn read_op(r: &mut Reader, _in_const: bool) -> R<Op> {
    let b = r.byte()?;
    let imm = match b {
        0x00 | 0x01 | 0x05 | 0x0A | 0x0B | 0x0F | 0x19 | 0x1A | 0x1B | 0xD1 => Imm::None,
        0x02 | 0x03 | 0x04 | 0x06 => Imm::Block(block_type(r)?),
        0x07 | 0x08 | 0x09 | 0x0C | 0x0D | 0x10 | 0x12 | 0x18 | 0x20 | 0x21 | 0x22 | 0x23
        | 0x24 | 0x25 | 0x26 | 0xD2 => Imm::Idx(r.u32()?),
        0x0E => {
            let n = r.count()?;
            let mut v = Vec::with_capacity(n as usize + 1);
            for _ in 0..=n {
                v.push(r.u32()?);
            }
            Imm::BrTable(v.into_boxed_slice())
        }
        0x11 | 0x13 => {
            let t = r.u32()?;
            let tab = r.u32()?;
            Imm::Idx2(t, tab)
        }
        0x1C => {
            let n = r.count()?;
            let mut v = Vec::with_capacity(n as usize);
            for _ in 0..n {
                v.push(val_type(r)?);
            }
            Imm::SelectT(v.into_boxed_slice())
        }
        0x1F => {
            let bt = block_type(r)?;
            let n = r.count()?;
            let mut v = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let kind = r.byte()?;
                if kind > 3 {
                    return r.err("malformed catch clause");
                }
                let tag = if kind < 2 { r.u32()? } else { 0 };
                let label = r.u32()?;
                v.push(Catch { kind, tag, label });
            }
            Imm::TryTable(bt, v.into_boxed_slice())
        }
        0x28..=0x3E => Imm::Mem(memarg(r)?),
        0x3F | 0x40 => Imm::Idx(r.u32()?),
        0x41 => Imm::I32(r.s32()?),
        0x42 => Imm::I64(r.s64()?),
        0x43 => Imm::F32(r.f32()?),
        0x44 => Imm::F64(r.f64()?),
        0x45..=0xC4 => Imm::None,
        0xD0 => Imm::Ref(heap_type(r)?),
        0xFC => {
            let sub = r.u32()?;
            let imm = match sub {
                0..=7 => Imm::None,
                8 => {
                    let d = r.u32()?;
                    let m = r.u32()?;
                    Imm::Idx2(d, m)
                }
                9 | 13 | 15 | 16 | 17 => Imm::Idx(r.u32()?),
                10 => {
                    let a = r.u32()?;
                    let b = r.u32()?;
                    Imm::Idx2(a, b)
                }
                11 => Imm::Idx(r.u32()?),
                12 | 14 => {
                    let a = r.u32()?;
                    let b = r.u32()?;
                    Imm::Idx2(a, b)
                }
                _ => return r.err("illegal opcode"),
            };
            return Ok(Op {
                code: FC | sub as u16,
                imm,
            });
        }
        0xFD => {
            let sub = r.u32()?;
            let imm = match sub {
                0..=11 | 92 | 93 => Imm::Mem(memarg(r)?),
                12 => {
                    let b = r.bytes(16)?;
                    let mut a = [0u8; 16];
                    a.copy_from_slice(b);
                    Imm::V128(u128::from_le_bytes(a))
                }
                13 => {
                    let b = r.bytes(16)?;
                    let mut a = [0u8; 16];
                    a.copy_from_slice(b);
                    Imm::Shuffle(Box::new(a))
                }
                21..=34 => Imm::Lane(r.byte()?),
                84..=91 => {
                    let m = memarg(r)?;
                    Imm::MemLane(m, r.byte()?)
                }
                14..=20
                | 35..=83
                | 94..=153
                | 155..=161
                | 163
                | 164
                | 167..=174
                | 177
                | 181..=186
                | 188..=193
                | 195
                | 196
                | 199..=206
                | 209
                | 213..=225
                | 227..=237
                | 239..=255
                | 0x100..=0x113 => Imm::None,
                _ => return r.err("illegal opcode"),
            };
            return Ok(Op {
                code: FD + sub as u16,
                imm,
            });
        }
        _ => {
            r.pos -= 1;
            return r.err("illegal opcode");
        }
    };
    Ok(Op {
        code: b as u16,
        imm,
    })
}

fn parse_names(data: &[u8], names: &mut Names) -> R<()> {
    let mut r = Reader::new(data, 0);
    while !r.eof() {
        let id = r.byte()?;
        let size = r.u32()? as usize;
        let sub = r.bytes(size)?;
        let mut s = Reader::new(sub, 0);
        match id {
            0 => names.module = Some(s.name()?),
            1 => {
                let n = s.count()?;
                for _ in 0..n {
                    let i = s.u32()?;
                    let name = s.name()?;
                    names.funcs.insert(i, name);
                }
            }
            _ => {}
        }
    }
    Ok(())
}
