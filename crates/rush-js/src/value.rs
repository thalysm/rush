//! Valores de JavaScript e alças (handles) para o heap.
//!
//! Um [`Value`] é `Copy` e ocupa 16 bytes: os dados que não cabem nele
//! (strings, símbolos, objetos) moram no heap e são apontados por índices.
//! Uma alça só é válida enquanto o valor for alcançável pelo coletor: quem
//! guarda valores fora da VM precisa enraizá-los (ver `Runtime::root`).
//!
//! `Value` é o tipo de trabalho (registradores, pilha da VM, API pública):
//! um `enum` que o Rust casa por padrão. Tudo o que *mora* no heap (slots de
//! objetos, elementos, ambientes, dicionários, entradas de `Map`) usa
//! [`Packed`], a mesma informação em 8 bytes (NaN-boxing). A conversão é
//! barata (um teste e um deslocamento) e só acontece na borda do heap.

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

// ------------------------------------------------------------ Packed

/// NaN canônico: todo NaN guardado vira este (o JS não distingue NaNs).
const CANON_NAN: u64 = 0x7FF8_0000_0000_0000;
/// Etiquetas nos 16 bits altos. Um `f64` canônico nunca começa com
/// `0xFFF9..=0xFFFF` (seriam NaNs negativos com carga), então o espaço é
/// livre para os outros tipos, com a alça `u32` nos bits baixos.
const TAG_IMM: u64 = 0xFFF9;
const TAG_STR: u64 = 0xFFFA;
const TAG_SYM: u64 = 0xFFFB;
const TAG_OBJ: u64 = 0xFFFC;
const TAG_BIG: u64 = 0xFFFD;
// Cargas de `TAG_IMM`.
const IMM_UNDEF: u64 = 0;
const IMM_NULL: u64 = 1;
const IMM_FALSE: u64 = 2;
const IMM_TRUE: u64 = 3;
const IMM_EMPTY: u64 = 4;

/// [`Value`] em 8 bytes, para o que fica guardado no heap.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Packed(u64);

impl Default for Packed {
    fn default() -> Packed {
        Packed::UNDEFINED
    }
}

impl std::fmt::Debug for Packed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.get().fmt(f)
    }
}

impl Packed {
    pub(crate) const UNDEFINED: Packed = Packed(TAG_IMM << 48 | IMM_UNDEF);
    pub(crate) const EMPTY: Packed = Packed(TAG_IMM << 48 | IMM_EMPTY);

    #[inline]
    pub(crate) fn new(v: Value) -> Packed {
        Packed(match v {
            Value::Number(n) => {
                if n.is_nan() {
                    CANON_NAN
                } else {
                    n.to_bits()
                }
            }
            Value::Undefined => TAG_IMM << 48 | IMM_UNDEF,
            Value::Null => TAG_IMM << 48 | IMM_NULL,
            Value::Bool(false) => TAG_IMM << 48 | IMM_FALSE,
            Value::Bool(true) => TAG_IMM << 48 | IMM_TRUE,
            Value::Empty => TAG_IMM << 48 | IMM_EMPTY,
            Value::String(s) => TAG_STR << 48 | s.0 as u64,
            Value::Symbol(s) => TAG_SYM << 48 | s.0 as u64,
            Value::Object(o) => TAG_OBJ << 48 | o.0 as u64,
            Value::BigInt(b) => TAG_BIG << 48 | b.0 as u64,
        })
    }

    #[inline]
    pub(crate) fn get(self) -> Value {
        let tag = self.0 >> 48;
        if tag < TAG_IMM {
            return Value::Number(f64::from_bits(self.0));
        }
        let p = self.0 as u32;
        match tag {
            TAG_IMM => match p as u64 {
                IMM_UNDEF => Value::Undefined,
                IMM_NULL => Value::Null,
                IMM_FALSE => Value::Bool(false),
                IMM_TRUE => Value::Bool(true),
                _ => Value::Empty,
            },
            TAG_STR => Value::String(StrRef(p)),
            TAG_SYM => Value::Symbol(SymRef(p)),
            TAG_OBJ => Value::Object(ObjRef(p)),
            _ => Value::BigInt(BigRef(p)),
        }
    }

    #[inline]
    pub(crate) fn is_empty(self) -> bool {
        self == Packed::EMPTY
    }

    /// `true` para alças (string, símbolo, objeto, BigInt): o que o
    /// coletor precisa visitar.
    #[inline]
    pub(crate) fn is_ref(self) -> bool {
        self.0 >> 48 >= TAG_STR
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn as_object(self) -> Option<ObjRef> {
        (self.0 >> 48 == TAG_OBJ).then_some(ObjRef(self.0 as u32))
    }
}

impl From<Value> for Packed {
    #[inline]
    fn from(v: Value) -> Packed {
        Packed::new(v)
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

    /// `(tipo, carga)`: 0 = índice, 1 = string, 2 = símbolo.
    #[inline]
    pub(crate) fn split(self) -> (u8, u32) {
        match self {
            Key::Index(i) => (0, i),
            Key::Str(s) => (1, s.0),
            Key::Sym(s) => (2, s.0),
        }
    }

    #[inline]
    pub(crate) fn join(kind: u8, v: u32) -> Key {
        match kind {
            0 => Key::Index(v),
            1 => Key::Str(StrRef(v)),
            _ => Key::Sym(SymRef(v)),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_ida_e_volta() {
        assert_eq!(std::mem::size_of::<Packed>(), 8);
        let vals = [
            Value::Undefined,
            Value::Null,
            Value::Bool(true),
            Value::Bool(false),
            Value::Empty,
            Value::Number(0.0),
            Value::Number(-0.0),
            Value::Number(1.5),
            Value::Number(f64::INFINITY),
            Value::Number(f64::NEG_INFINITY),
            Value::Number(f64::MIN_POSITIVE),
            Value::Number(-1e300),
            Value::String(StrRef(7)),
            Value::Symbol(SymRef(u32::MAX)),
            Value::Object(ObjRef(0)),
            Value::BigInt(BigRef(3)),
        ];
        for v in vals {
            assert!(Packed::new(v).get().same_ref(v), "{v:?}");
        }
        // Qualquer NaN (inclusive negativo, com carga) vira o canônico.
        let weird = f64::from_bits(0xFFFF_0000_0000_0001);
        assert!(weird.is_nan());
        match Packed::new(Value::Number(weird)).get() {
            Value::Number(n) => assert!(n.is_nan()),
            v => panic!("{v:?}"),
        }
        assert!(Packed::new(Value::Number(-0.0))
            .get()
            .same_ref(Value::Number(-0.0)));
        assert!(!Packed::new(Value::Number(1.0)).is_ref());
        assert!(Packed::new(Value::Object(ObjRef(1))).is_ref());
        assert!(!Packed::EMPTY.is_ref());
    }
}
