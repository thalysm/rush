//! Tipos do WebAssembly: valores, funções, limites, tabelas, memórias,
//! globais e tipos de bloco.

use std::fmt;

/// Tipo de valor. As referências cobertas são as abstratas anuláveis das
/// propostas *reference types* e *exception handling* (`funcref`,
/// `externref`, `exnref`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
    V128,
    FuncRef,
    ExternRef,
    ExnRef,
}

impl ValType {
    /// Quantos slots de 64 bits o valor ocupa no quadro do interpretador.
    #[inline]
    pub fn slots(self) -> u32 {
        if self == ValType::V128 {
            2
        } else {
            1
        }
    }

    pub fn is_ref(self) -> bool {
        matches!(
            self,
            ValType::FuncRef | ValType::ExternRef | ValType::ExnRef
        )
    }

    pub fn is_num(self) -> bool {
        matches!(
            self,
            ValType::I32 | ValType::I64 | ValType::F32 | ValType::F64
        )
    }

    /// Byte do tipo no binário.
    pub fn code(self) -> u8 {
        match self {
            ValType::I32 => 0x7F,
            ValType::I64 => 0x7E,
            ValType::F32 => 0x7D,
            ValType::F64 => 0x7C,
            ValType::V128 => 0x7B,
            ValType::FuncRef => 0x70,
            ValType::ExternRef => 0x6F,
            ValType::ExnRef => 0x69,
        }
    }
}

impl fmt::Display for ValType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ValType::I32 => "i32",
            ValType::I64 => "i64",
            ValType::F32 => "f32",
            ValType::F64 => "f64",
            ValType::V128 => "v128",
            ValType::FuncRef => "funcref",
            ValType::ExternRef => "externref",
            ValType::ExnRef => "exnref",
        })
    }
}

/// Assinatura de função (multi-valor: vários resultados).
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct FuncType {
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
}

impl FuncType {
    pub fn new(params: Vec<ValType>, results: Vec<ValType>) -> FuncType {
        FuncType { params, results }
    }

    pub fn param_slots(&self) -> u32 {
        self.params.iter().map(|t| t.slots()).sum()
    }

    pub fn result_slots(&self) -> u32 {
        self.results.iter().map(|t| t.slots()).sum()
    }
}

impl fmt::Display for FuncType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[")?;
        for (i, t) in self.params.iter().enumerate() {
            if i > 0 {
                write!(f, " ")?;
            }
            write!(f, "{t}")?;
        }
        write!(f, "] -> [")?;
        for (i, t) in self.results.iter().enumerate() {
            if i > 0 {
                write!(f, " ")?;
            }
            write!(f, "{t}")?;
        }
        write!(f, "]")
    }
}

/// Limites de tabela ou memória (em elementos ou páginas de 64 KiB).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    pub min: u64,
    pub max: Option<u64>,
}

impl Limits {
    /// Casamento de import: o importado tem de caber no declarado.
    pub fn matches(&self, declared: &Limits) -> bool {
        if self.min < declared.min {
            return false;
        }
        match (self.max, declared.max) {
            (_, None) => true,
            (Some(a), Some(b)) => a <= b,
            (None, Some(_)) => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TableType {
    pub elem: ValType,
    pub limits: Limits,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MemType {
    pub limits: Limits,
    pub shared: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GlobalType {
    pub ty: ValType,
    pub mutable: bool,
}

/// Tipo de uma tag de exceção (proposta *exception handling*): o índice do
/// tipo de função (os parâmetros são a carga; os resultados são vazios).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TagType {
    pub type_index: u32,
}

/// Tipo de bloco: vazio, um valor ou um tipo de função (multi-valor).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BlockType {
    Empty,
    Value(ValType),
    Func(u32),
}

/// Página de memória linear.
pub const PAGE_SIZE: u64 = 65536;
/// Máximo de páginas de uma memória de 32 bits (4 GiB).
pub const MAX_PAGES: u64 = 65536;
/// Teto de elementos de uma tabela (o mesmo dos navegadores).
pub const MAX_TABLE: u64 = 10_000_000;
