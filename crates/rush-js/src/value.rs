//! Valores de JavaScript e alças (handles) para o heap.
//!
//! Um [`Value`] é `Copy` e ocupa 16 bytes: os dados que não cabem nele
//! (strings, símbolos, objetos) moram no heap e são apontados por índices.
//! Uma alça só é válida enquanto o valor for alcançável pelo coletor: quem
//! guarda valores fora da VM precisa enraizá-los (ver `Runtime::root`).

/// Objeto no heap.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct ObjRef(pub(crate) u32);

/// String no heap.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct StrRef(pub(crate) u32);

/// Símbolo no heap.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct SymRef(pub(crate) u32);

/// Inteiro grande (`BigInt`) no heap.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct BigRef(pub(crate) u32);

/// Ambiente léxico (variáveis capturadas por closures).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EnvRef(pub(crate) u32);

impl ObjRef {
    /// Índice bruto (para o embutidor usar como identidade estável enquanto
    /// o objeto estiver vivo).
    pub fn index(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub enum Value {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(StrRef),
    Symbol(SymRef),
    Object(ObjRef),
    /// `BigInt` (primitivo; o número mora no heap).
    BigInt(BigRef),
    /// Interno, nunca visível ao JS: variável na zona morta temporal (TDZ),
    /// buraco de array e "propriedade ainda não materializada".
    Empty,
}

impl Value {
    #[inline]
    pub fn is_undefined(self) -> bool {
        matches!(self, Value::Undefined)
    }

    #[inline]
    pub fn is_nullish(self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }

    #[inline]
    pub fn is_object(self) -> bool {
        matches!(self, Value::Object(_))
    }

    #[inline]
    pub fn as_object(self) -> Option<ObjRef> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }

    #[inline]
    pub fn as_number(self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(n),
            _ => None,
        }
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        matches!(self, Value::Empty)
    }

    /// Igualdade de identidade (SameValue para objetos/símbolos; strings
    /// comparam por alça, então quem precisa de conteúdo usa o runtime).
    #[inline]
    pub(crate) fn same_ref(self, other: Value) -> bool {
        match (self, other) {
            (Value::Object(a), Value::Object(b)) => a == b,
            (Value::Symbol(a), Value::Symbol(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::BigInt(a), Value::BigInt(b)) => a == b,
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Empty, Value::Empty) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => a.to_bits() == b.to_bits(),
            _ => false,
        }
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Value {
        Value::Number(n)
    }
}

impl From<i32> for Value {
    fn from(n: i32) -> Value {
        Value::Number(n as f64)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl From<ObjRef> for Value {
    fn from(o: ObjRef) -> Value {
        Value::Object(o)
    }
}

/// Chave de propriedade. Strings são sempre internadas, então a igualdade é
/// por alça. Índices de array (`"0"`..`"4294967294"`) viram `Index`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    Index(u32),
    Str(StrRef),
    Sym(SymRef),
}

impl Key {
    #[inline]
    pub(crate) fn is_symbol(self) -> bool {
        matches!(self, Key::Sym(_))
    }
}

/// Converte índice canônico: `"12"` sim, `"012"`, `"-1"`, `"1.0"` não.
pub(crate) fn canonical_index(units: impl Iterator<Item = u16>, len: usize) -> Option<u32> {
    if len == 0 || len > 10 {
        return None;
    }
    let mut n: u64 = 0;
    for (i, c) in units.enumerate() {
        if !(b'0' as u16..=b'9' as u16).contains(&c) {
            return None;
        }
        if i == 0 && c == b'0' as u16 && len > 1 {
            return None;
        }
        n = n * 10 + (c - b'0' as u16) as u64;
    }
    if n < u32::MAX as u64 {
        Some(n as u32)
    } else {
        None
    }
}

/// Índice de array a partir de número, se for inteiro em `0..2^32-1`.
#[inline]
pub(crate) fn number_index(n: f64) -> Option<u32> {
    let i = n as u32;
    // -0 também vira 0 (ToString(-0) é "0").
    if i as f64 == n && i != u32::MAX {
        Some(i)
    } else {
        None
    }
}
