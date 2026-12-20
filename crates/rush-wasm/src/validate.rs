//! Validação do módulo (tudo o que não é corpo de função) e compilação de
//! cada função.

use std::collections::HashSet;

use crate::compile::{compile_func, Env};
use crate::ir::Compiled;
use crate::module::{ConstExpr, ExternKind, Imm, ImportDesc, Module, SegMode, FD};
use crate::types::*;
use crate::Error;

fn invalid<T>(msg: impl Into<String>) -> Result<T, Error> {
    Err(Error::invalid(msg))
}

fn check_mem_type(t: &MemType) -> Result<(), Error> {
    let l = t.limits;
    if l.min > MAX_PAGES {
        return invalid("memory size must be at most 65536 pages (4GiB)");
    }
    if let Some(max) = l.max {
        if max > MAX_PAGES {
            return invalid("memory size must be at most 65536 pages (4GiB)");
        }
        if l.min > max {
            return invalid("size minimum must not be greater than maximum");
        }
    }
    if t.shared && l.max.is_none() {
        return invalid("shared memory must have maximum");
    }
    Ok(())
}

fn check_table_type(t: &TableType) -> Result<(), Error> {
    let l = t.limits;
    if l.min > u32::MAX as u64 || l.max.is_some_and(|m| m > u32::MAX as u64) {
        return invalid("table size must be at most 2^32-1");
    }
    if let Some(max) = l.max {
        if l.min > max {
            return invalid("size minimum must not be greater than maximum");
        }
    }
    Ok(())
}

/// Confere uma expressão constante do tipo `want`. `globals`: quantos
/// globais ela pode ler.
fn check_const(
    m: &Module,
    e: &ConstExpr,
    want: ValType,
    globals: u32,
    refs: &mut HashSet<u32>,
) -> Result<(), Error> {
    let mut st: Vec<ValType> = Vec::new();
    for op in e {
        match (op.code, &op.imm) {
            (0x41, _) => st.push(ValType::I32),
            (0x42, _) => st.push(ValType::I64),
            (0x43, _) => st.push(ValType::F32),
            (0x44, _) => st.push(ValType::F64),
            (c, _) if c == FD + 12 => st.push(ValType::V128),
            (0xD0, Imm::Ref(t)) => st.push(*t),
            (0xD2, Imm::Idx(f)) => {
                if *f >= m.total_funcs() {
                    return invalid(format!("unknown function {f}"));
                }
                refs.insert(*f);
                st.push(ValType::FuncRef);
            }
            (0x23, Imm::Idx(g)) => {
                if *g >= globals {
                    return invalid(format!("unknown global {g}"));
                }
                let gt = m.global_type(*g).unwrap();
                if gt.mutable {
                    return invalid("constant expression required");
                }
                st.push(gt.ty);
            }
            (0x6A..=0x6C, _) | (0x7C..=0x7E, _) => {
                let t = if op.code < 0x70 {
                    ValType::I32
                } else {
                    ValType::I64
                };
                for _ in 0..2 {
                    match st.pop() {
                        Some(x) if x == t => {}
                        _ => return invalid("type mismatch"),
                    }
                }
                st.push(t);
            }
            _ => return invalid("constant expression required"),
        }
    }
    if st.len() != 1 || st[0] != want {
        return invalid("type mismatch in constant expression");
    }
    Ok(())
}

pub(crate) fn validate_module(m: &Module) -> Result<Vec<Compiled>, Error> {
    let mut refs = HashSet::new();
    for im in &m.imports {
        match &im.desc {
            ImportDesc::Func(t) => {
                if *t as usize >= m.types.len() {
                    return invalid("unknown type");
                }
            }
            ImportDesc::Table(t) => check_table_type(t)?,
            ImportDesc::Memory(t) => check_mem_type(t)?,
            ImportDesc::Global(_) => {}
            ImportDesc::Tag(t) => check_tag(m, t)?,
        }
    }
    for &t in &m.funcs {
        if t as usize >= m.types.len() {
            return invalid("unknown type");
        }
    }
    let n_globals = m.total_globals();
    for t in &m.tables {
        check_table_type(&t.ty)?;
        if let Some(init) = &t.init {
            check_const(m, init, t.ty.elem, m.n_global_imports, &mut refs)?;
        }
    }
    for t in &m.memories {
        check_mem_type(t)?;
    }
    for t in &m.tags {
        check_tag(m, t)?;
    }
    for (i, g) in m.globals.iter().enumerate() {
        let visible = m.n_global_imports + i as u32;
        check_const(m, &g.init, g.ty.ty, visible, &mut refs)?;
    }
    let mut names = HashSet::new();
    for e in &m.exports {
        if !names.insert(e.name.as_str()) {
            return invalid("duplicate export name");
        }
        let ok = match e.kind {
            ExternKind::Func => {
                refs.insert(e.index);
                e.index < m.total_funcs()
            }
            ExternKind::Table => e.index < m.total_tables(),
            ExternKind::Memory => e.index < m.total_mems(),
            ExternKind::Global => e.index < m.total_globals(),
            ExternKind::Tag => e.index < m.total_tags(),
        };
        if !ok {
            return invalid(format!("unknown {} {}", e.kind.name(), e.index));
        }
    }
    if let Some(s) = m.start {
        let Some(t) = m.func_type_index(s) else {
            return invalid(format!("unknown function {s}"));
        };
        let ft = &m.types[t as usize];
        if !ft.params.is_empty() || !ft.results.is_empty() {
            return invalid("start function must have type [] -> []");
        }
    }
    for e in &m.elems {
        for item in &e.items {
            check_const(m, item, e.ty, n_globals, &mut refs)?;
        }
        if let SegMode::Active { index, offset } = &e.mode {
            let Some(tt) = m.table_type(*index) else {
                return invalid(format!("unknown table {index}"));
            };
            if tt.elem != e.ty {
                return invalid("type mismatch: element segment type");
            }
            check_const(m, offset, ValType::I32, n_globals, &mut refs)?;
        }
    }
    for d in &m.datas {
        if let SegMode::Active { index, offset } = &d.mode {
            if *index >= m.total_mems() {
                return invalid(format!("unknown memory {index}"));
            }
            if *index != 0 {
                return invalid("multiple memories are not supported");
            }
            check_const(m, offset, ValType::I32, n_globals, &mut refs)?;
        }
    }
    let env = Env { m, refs };
    let mut out = Vec::with_capacity(m.codes.len());
    for (i, body) in m.codes.iter().enumerate() {
        let fi = m.n_func_imports + i as u32;
        let c = compile_func(&env, fi, m.funcs[i], &body.locals, &body.ops).map_err(|e| {
            let name = m
                .names
                .funcs
                .get(&fi)
                .cloned()
                .unwrap_or_else(|| fi.to_string());
            e.context(format!("function {name}"))
        })?;
        out.push(c);
    }
    Ok(out)
}

fn check_tag(m: &Module, t: &TagType) -> Result<(), Error> {
    match m.types.get(t.type_index as usize) {
        None => invalid("unknown type"),
        Some(ft) if !ft.results.is_empty() => invalid("non-empty tag result type"),
        Some(_) => Ok(()),
    }
}
