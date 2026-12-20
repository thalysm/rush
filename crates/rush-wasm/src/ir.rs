//! Forma interna pré-decodificada que o interpretador executa.
//!
//! Cada função vira um vetor de [`Instr`] com operandos que são **slots**
//! do quadro (`u64`, relativos à base do quadro) em vez de uma pilha: o
//! quadro tem `[parâmetros e locais][constantes][pilha de operandos]` e a
//! altura da pilha de operandos é conhecida em cada ponto do código, então
//! cada valor tem um slot fixo. O compilador dobra `local.get` e constantes
//! nos operandos (`local.get a; local.get b; i32.add; local.set c` vira um
//! único `I32Add(c, a, b)`), resolve os alvos de desvio e lê os imediatos
//! uma vez só.
//!
//! Convenções dos slots: `i32`/`f32` moram nos 32 bits de baixo (os de cima
//! são lixo e quem lê usa `as u32`); `i64`/`f64` nos 64 bits; `v128` em
//! dois slots seguidos (baixo, alto); referências são `0` para nulo e
//! `endereço + 1` no resto (ver `runtime`).

/// Comparação dobrada num desvio condicional.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Cmp {
    Eq,
    Ne,
    LtS,
    LtU,
    GtS,
    GtU,
    LeS,
    LeU,
    GeS,
    GeU,
}

impl Cmp {
    pub fn negate(self) -> Cmp {
        match self {
            Cmp::Eq => Cmp::Ne,
            Cmp::Ne => Cmp::Eq,
            Cmp::LtS => Cmp::GeS,
            Cmp::LtU => Cmp::GeU,
            Cmp::GtS => Cmp::LeS,
            Cmp::GtU => Cmp::LeU,
            Cmp::LeS => Cmp::GtS,
            Cmp::LeU => Cmp::GtU,
            Cmp::GeS => Cmp::LtS,
            Cmp::GeU => Cmp::LtU,
        }
    }

    #[inline(always)]
    pub fn eval32(self, a: u32, b: u32) -> bool {
        match self {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            Cmp::LtS => (a as i32) < (b as i32),
            Cmp::LtU => a < b,
            Cmp::GtS => (a as i32) > (b as i32),
            Cmp::GtU => a > b,
            Cmp::LeS => (a as i32) <= (b as i32),
            Cmp::LeU => a <= b,
            Cmp::GeS => (a as i32) >= (b as i32),
            Cmp::GeU => a >= b,
        }
    }

    #[inline(always)]
    pub fn eval64(self, a: u64, b: u64) -> bool {
        match self {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            Cmp::LtS => (a as i64) < (b as i64),
            Cmp::LtU => a < b,
            Cmp::GtS => (a as i64) > (b as i64),
            Cmp::GtU => a > b,
            Cmp::LeS => (a as i64) <= (b as i64),
            Cmp::LeU => a <= b,
            Cmp::GeS => (a as i64) >= (b as i64),
            Cmp::GeU => a >= b,
        }
    }
}

/// Entrada de `br_table`: alvo e os valores a mover (de `src` para `dst`,
/// `n` slots).
#[derive(Clone, Copy, Debug)]
pub struct BrEntry {
    pub pc: u32,
    pub dst: u32,
    pub src: u32,
    pub n: u32,
}

/// Instrução interna. Nomes dos campos: `d` destino, `a`/`b`/`c`/`s`
/// operandos, `t` alvo (índice no vetor de instruções), `base` primeiro
/// slot de operandos seguidos (convenção de pilha, para as instruções raras).
#[derive(Clone, Copy, Debug)]
pub enum Instr {
    Unreachable,
    Trap(u32),
    Br {
        t: u32,
    },
    BrIfNez {
        c: u32,
        t: u32,
    },
    BrIfEqz {
        c: u32,
        t: u32,
    },
    BrIf32 {
        cmp: Cmp,
        a: u32,
        b: u32,
        t: u32,
    },
    BrIf64 {
        cmp: Cmp,
        a: u32,
        b: u32,
        t: u32,
    },
    BrTable {
        s: u32,
        start: u32,
        len: u32,
    },
    Copy {
        d: u32,
        s: u32,
    },
    Copy2 {
        d: u32,
        s: u32,
    },
    CopyN {
        d: u32,
        s: u32,
        n: u32,
    },
    Return0,
    Return1 {
        s: u32,
    },
    ReturnN {
        s: u32,
        n: u32,
    },
    /// Função definida no próprio módulo (índice entre as definidas).
    Call {
        f: u32,
        base: u32,
    },
    /// Função importada (índice no espaço de funções).
    CallImport {
        f: u32,
        base: u32,
    },
    CallIndirect {
        ty: u32,
        table: u32,
        i: u32,
        base: u32,
    },
    ReturnCall {
        f: u32,
        base: u32,
    },
    ReturnCallImport {
        f: u32,
        base: u32,
    },
    ReturnCallIndirect {
        ty: u32,
        table: u32,
        i: u32,
        base: u32,
    },
    Select {
        d: u32,
        a: u32,
        b: u32,
        c: u32,
    },
    Select2 {
        d: u32,
        a: u32,
        b: u32,
        c: u32,
    },
    GlobalGet {
        d: u32,
        g: u32,
    },
    GlobalSet {
        g: u32,
        s: u32,
    },
    GlobalGet2 {
        d: u32,
        g: u32,
    },
    GlobalSet2 {
        g: u32,
        s: u32,
    },
    Const32 {
        d: u32,
        v: u32,
    },
    Const64 {
        d: u32,
        lo: u32,
        hi: u32,
    },
    RefIsNull {
        d: u32,
        s: u32,
    },
    RefFunc {
        d: u32,
        f: u32,
    },
    TableGet {
        table: u32,
        d: u32,
        i: u32,
    },
    TableSet {
        table: u32,
        i: u32,
        v: u32,
    },
    TableSize {
        table: u32,
        d: u32,
    },
    TableGrow {
        table: u32,
        base: u32,
    },
    TableFill {
        table: u32,
        base: u32,
    },
    TableCopy {
        dst: u32,
        src: u32,
        base: u32,
    },
    TableInit {
        table: u32,
        seg: u32,
        base: u32,
    },
    ElemDrop {
        seg: u32,
    },
    MemorySize {
        d: u32,
    },
    MemoryGrow {
        d: u32,
        s: u32,
    },
    MemoryFill {
        base: u32,
    },
    MemoryCopy {
        base: u32,
    },
    MemoryInit {
        seg: u32,
        base: u32,
    },
    DataDrop {
        seg: u32,
    },

    // Acessos à memória: (destino/valor, endereço, deslocamento).
    Load8S(u32, u32, u32),
    Load8U(u32, u32, u32),
    Load16S(u32, u32, u32),
    Load16U(u32, u32, u32),
    Load32S(u32, u32, u32),
    Load32U(u32, u32, u32),
    Load64(u32, u32, u32),
    /// (endereço, valor, deslocamento).
    Store8(u32, u32, u32),
    Store16(u32, u32, u32),
    Store32(u32, u32, u32),
    Store64(u32, u32, u32),

    // Unários: (destino, operando).
    I32Eqz(u32, u32),
    I64Eqz(u32, u32),
    I32Clz(u32, u32),
    I32Ctz(u32, u32),
    I32Popcnt(u32, u32),
    I64Clz(u32, u32),
    I64Ctz(u32, u32),
    I64Popcnt(u32, u32),
    F32Abs(u32, u32),
    F32Neg(u32, u32),
    F32Ceil(u32, u32),
    F32Floor(u32, u32),
    F32Trunc(u32, u32),
    F32Nearest(u32, u32),
    F32Sqrt(u32, u32),
    F64Abs(u32, u32),
    F64Neg(u32, u32),
    F64Ceil(u32, u32),
    F64Floor(u32, u32),
    F64Trunc(u32, u32),
    F64Nearest(u32, u32),
    F64Sqrt(u32, u32),
    I32TruncF32S(u32, u32),
    I32TruncF32U(u32, u32),
    I32TruncF64S(u32, u32),
    I32TruncF64U(u32, u32),
    I64ExtendI32S(u32, u32),
    I64ExtendI32U(u32, u32),
    I64TruncF32S(u32, u32),
    I64TruncF32U(u32, u32),
    I64TruncF64S(u32, u32),
    I64TruncF64U(u32, u32),
    F32ConvertI32S(u32, u32),
    F32ConvertI32U(u32, u32),
    F32ConvertI64S(u32, u32),
    F32ConvertI64U(u32, u32),
    F32DemoteF64(u32, u32),
    F64ConvertI32S(u32, u32),
    F64ConvertI32U(u32, u32),
    F64ConvertI64S(u32, u32),
    F64ConvertI64U(u32, u32),
    F64PromoteF32(u32, u32),
    I32Extend8S(u32, u32),
    I32Extend16S(u32, u32),
    I64Extend8S(u32, u32),
    I64Extend16S(u32, u32),
    I64Extend32S(u32, u32),
    I32TruncSatF32S(u32, u32),
    I32TruncSatF32U(u32, u32),
    I32TruncSatF64S(u32, u32),
    I32TruncSatF64U(u32, u32),
    I64TruncSatF32S(u32, u32),
    I64TruncSatF32U(u32, u32),
    I64TruncSatF64S(u32, u32),
    I64TruncSatF64U(u32, u32),

    // Binários: (destino, a, b).
    I32Eq(u32, u32, u32),
    I32Ne(u32, u32, u32),
    I32LtS(u32, u32, u32),
    I32LtU(u32, u32, u32),
    I32GtS(u32, u32, u32),
    I32GtU(u32, u32, u32),
    I32LeS(u32, u32, u32),
    I32LeU(u32, u32, u32),
    I32GeS(u32, u32, u32),
    I32GeU(u32, u32, u32),
    I64Eq(u32, u32, u32),
    I64Ne(u32, u32, u32),
    I64LtS(u32, u32, u32),
    I64LtU(u32, u32, u32),
    I64GtS(u32, u32, u32),
    I64GtU(u32, u32, u32),
    I64LeS(u32, u32, u32),
    I64LeU(u32, u32, u32),
    I64GeS(u32, u32, u32),
    I64GeU(u32, u32, u32),
    F32Eq(u32, u32, u32),
    F32Ne(u32, u32, u32),
    F32Lt(u32, u32, u32),
    F32Gt(u32, u32, u32),
    F32Le(u32, u32, u32),
    F32Ge(u32, u32, u32),
    F64Eq(u32, u32, u32),
    F64Ne(u32, u32, u32),
    F64Lt(u32, u32, u32),
    F64Gt(u32, u32, u32),
    F64Le(u32, u32, u32),
    F64Ge(u32, u32, u32),
    I32Add(u32, u32, u32),
    I32Sub(u32, u32, u32),
    I32Mul(u32, u32, u32),
    I32DivS(u32, u32, u32),
    I32DivU(u32, u32, u32),
    I32RemS(u32, u32, u32),
    I32RemU(u32, u32, u32),
    I32And(u32, u32, u32),
    I32Or(u32, u32, u32),
    I32Xor(u32, u32, u32),
    I32Shl(u32, u32, u32),
    I32ShrS(u32, u32, u32),
    I32ShrU(u32, u32, u32),
    I32Rotl(u32, u32, u32),
    I32Rotr(u32, u32, u32),
    I64Add(u32, u32, u32),
    I64Sub(u32, u32, u32),
    I64Mul(u32, u32, u32),
    I64DivS(u32, u32, u32),
    I64DivU(u32, u32, u32),
    I64RemS(u32, u32, u32),
    I64RemU(u32, u32, u32),
    I64And(u32, u32, u32),
    I64Or(u32, u32, u32),
    I64Xor(u32, u32, u32),
    I64Shl(u32, u32, u32),
    I64ShrS(u32, u32, u32),
    I64ShrU(u32, u32, u32),
    I64Rotl(u32, u32, u32),
    I64Rotr(u32, u32, u32),
    F32Add(u32, u32, u32),
    F32Sub(u32, u32, u32),
    F32Mul(u32, u32, u32),
    F32Div(u32, u32, u32),
    F32Min(u32, u32, u32),
    F32Max(u32, u32, u32),
    F32Copysign(u32, u32, u32),
    F64Add(u32, u32, u32),
    F64Sub(u32, u32, u32),
    F64Mul(u32, u32, u32),
    F64Div(u32, u32, u32),
    F64Min(u32, u32, u32),
    F64Max(u32, u32, u32),
    F64Copysign(u32, u32, u32),

    // SIMD (código `sub` do prefixo 0xFD).
    /// (destino, operando) e (destino, a, b).
    SimdUn {
        op: u16,
        d: u32,
        s: u32,
    },
    SimdBin {
        op: u16,
        d: u32,
        a: u32,
        b: u32,
    },
    /// Três operandos v128 seguidos em `base`, resultado em `base`.
    SimdTer {
        op: u16,
        base: u32,
    },
    SimdLoad {
        op: u16,
        d: u32,
        a: u32,
        off: u32,
    },
    SimdStore {
        a: u32,
        v: u32,
        off: u32,
    },
    /// Endereço em `base`, vetor em `base+1`; resultado em `base`.
    SimdLoadLane {
        op: u16,
        base: u32,
        off: u32,
        lane: u32,
    },
    SimdStoreLane {
        op: u16,
        base: u32,
        off: u32,
        lane: u32,
    },
    SimdExtract {
        op: u16,
        d: u32,
        s: u32,
        lane: u32,
    },
    SimdReplace {
        op: u16,
        d: u32,
        a: u32,
        b: u32,
        lane: u32,
    },
    /// Embaralhamento: máscara no vetor de imediatos da função.
    SimdShuffle {
        d: u32,
        a: u32,
        b: u32,
        imm: u32,
    },

    // Exceções: tag e carga a partir de `base`.
    Throw {
        tag: u32,
        base: u32,
    },
    ThrowRef {
        s: u32,
    },
    /// `rethrow` legado: a exceção guardada no slot `s`.
    Rethrow {
        s: u32,
    },
}

/// Tratador de exceção de um `try_table` (ou `try` legado): uma exceção
/// lançada com o `pc` em `[start, end)` desvia para a primeira captura que
/// casar. Regiões aninhadas vêm depois das de fora no vetor, então a busca
/// é do fim para o começo (a mais interna primeiro).
#[derive(Clone, Debug)]
pub struct Handler {
    pub start: u32,
    pub end: u32,
    pub catches: Vec<HandlerCatch>,
    /// `delegate` legado: repassa ao tratador de índice dado (ou ao
    /// chamador, com `u32::MAX`) em vez de capturar.
    pub delegate: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
pub struct HandlerCatch {
    /// `None` para `catch_all`.
    pub tag: Option<u32>,
    /// Põe a referência à exceção depois da carga.
    pub with_ref: bool,
    pub pc: u32,
    /// Slot onde a carga é escrita.
    pub dst: u32,
    /// Para o `rethrow` legado: slot onde a exceção fica guardada.
    pub save: Option<u32>,
}

/// Função compilada.
#[derive(Debug, Default)]
pub struct Compiled {
    pub code: Vec<Instr>,
    /// Slots de parâmetros.
    pub n_params: u32,
    /// Slots de parâmetros + locais declarados.
    pub n_locals: u32,
    /// Constantes copiadas para `[n_locals, n_locals + consts.len())` na
    /// entrada.
    pub consts: Vec<u64>,
    /// Tamanho do quadro em slots (locais, constantes e a pilha máxima).
    pub frame_size: u32,
    pub br_tables: Vec<BrEntry>,
    pub shuffles: Vec<[u8; 16]>,
    pub handlers: Vec<Handler>,
    /// Slots dos resultados.
    pub n_results: u32,
}

/// Unários numéricos: (tipo do operando, tipo do resultado, construtor).
/// Construtor de uma instrução unária (`d`, `s`).
pub(crate) type MkUn = fn(u32, u32) -> Instr;
/// Construtor de uma instrução binária (`d`, `a`, `b`).
pub(crate) type MkBin = fn(u32, u32, u32) -> Instr;

pub(crate) fn unop(code: u16) -> Option<(crate::ValType, crate::ValType, MkUn)> {
    use crate::ValType::*;
    use Instr as I;
    let r: (crate::ValType, crate::ValType, fn(u32, u32) -> Instr) = match code {
        0x45 => (I32, I32, I::I32Eqz),
        0x50 => (I64, I32, I::I64Eqz),
        0x67 => (I32, I32, I::I32Clz),
        0x68 => (I32, I32, I::I32Ctz),
        0x69 => (I32, I32, I::I32Popcnt),
        0x79 => (I64, I64, I::I64Clz),
        0x7A => (I64, I64, I::I64Ctz),
        0x7B => (I64, I64, I::I64Popcnt),
        0x8B => (F32, F32, I::F32Abs),
        0x8C => (F32, F32, I::F32Neg),
        0x8D => (F32, F32, I::F32Ceil),
        0x8E => (F32, F32, I::F32Floor),
        0x8F => (F32, F32, I::F32Trunc),
        0x90 => (F32, F32, I::F32Nearest),
        0x91 => (F32, F32, I::F32Sqrt),
        0x99 => (F64, F64, I::F64Abs),
        0x9A => (F64, F64, I::F64Neg),
        0x9B => (F64, F64, I::F64Ceil),
        0x9C => (F64, F64, I::F64Floor),
        0x9D => (F64, F64, I::F64Trunc),
        0x9E => (F64, F64, I::F64Nearest),
        0x9F => (F64, F64, I::F64Sqrt),
        0xA8 => (F32, I32, I::I32TruncF32S),
        0xA9 => (F32, I32, I::I32TruncF32U),
        0xAA => (F64, I32, I::I32TruncF64S),
        0xAB => (F64, I32, I::I32TruncF64U),
        0xAC => (I32, I64, I::I64ExtendI32S),
        0xAD => (I32, I64, I::I64ExtendI32U),
        0xAE => (F32, I64, I::I64TruncF32S),
        0xAF => (F32, I64, I::I64TruncF32U),
        0xB0 => (F64, I64, I::I64TruncF64S),
        0xB1 => (F64, I64, I::I64TruncF64U),
        0xB2 => (I32, F32, I::F32ConvertI32S),
        0xB3 => (I32, F32, I::F32ConvertI32U),
        0xB4 => (I64, F32, I::F32ConvertI64S),
        0xB5 => (I64, F32, I::F32ConvertI64U),
        0xB6 => (F64, F32, I::F32DemoteF64),
        0xB7 => (I32, F64, I::F64ConvertI32S),
        0xB8 => (I32, F64, I::F64ConvertI32U),
        0xB9 => (I64, F64, I::F64ConvertI64S),
        0xBA => (I64, F64, I::F64ConvertI64U),
        0xBB => (F32, F64, I::F64PromoteF32),
        0xC0 => (I32, I32, I::I32Extend8S),
        0xC1 => (I32, I32, I::I32Extend16S),
        0xC2 => (I64, I64, I::I64Extend8S),
        0xC3 => (I64, I64, I::I64Extend16S),
        0xC4 => (I64, I64, I::I64Extend32S),
        0xFC00 => (F32, I32, I::I32TruncSatF32S),
        0xFC01 => (F32, I32, I::I32TruncSatF32U),
        0xFC02 => (F64, I32, I::I32TruncSatF64S),
        0xFC03 => (F64, I32, I::I32TruncSatF64U),
        0xFC04 => (F32, I64, I::I64TruncSatF32S),
        0xFC05 => (F32, I64, I::I64TruncSatF32U),
        0xFC06 => (F64, I64, I::I64TruncSatF64S),
        0xFC07 => (F64, I64, I::I64TruncSatF64U),
        _ => return None,
    };
    Some(r)
}

/// Binários numéricos: (tipo dos operandos, tipo do resultado, construtor).
pub(crate) fn binop(
    code: u16,
) -> Option<(crate::ValType, crate::ValType, MkBin)> {
    use crate::ValType::*;
    use Instr as I;
    let r: (crate::ValType, crate::ValType, MkBin) = match code {
        0x46 => (I32, I32, I::I32Eq),
        0x47 => (I32, I32, I::I32Ne),
        0x48 => (I32, I32, I::I32LtS),
        0x49 => (I32, I32, I::I32LtU),
        0x4A => (I32, I32, I::I32GtS),
        0x4B => (I32, I32, I::I32GtU),
        0x4C => (I32, I32, I::I32LeS),
        0x4D => (I32, I32, I::I32LeU),
        0x4E => (I32, I32, I::I32GeS),
        0x4F => (I32, I32, I::I32GeU),
        0x51 => (I64, I32, I::I64Eq),
        0x52 => (I64, I32, I::I64Ne),
        0x53 => (I64, I32, I::I64LtS),
        0x54 => (I64, I32, I::I64LtU),
        0x55 => (I64, I32, I::I64GtS),
        0x56 => (I64, I32, I::I64GtU),
        0x57 => (I64, I32, I::I64LeS),
        0x58 => (I64, I32, I::I64LeU),
        0x59 => (I64, I32, I::I64GeS),
        0x5A => (I64, I32, I::I64GeU),
        0x5B => (F32, I32, I::F32Eq),
        0x5C => (F32, I32, I::F32Ne),
        0x5D => (F32, I32, I::F32Lt),
        0x5E => (F32, I32, I::F32Gt),
        0x5F => (F32, I32, I::F32Le),
        0x60 => (F32, I32, I::F32Ge),
        0x61 => (F64, I32, I::F64Eq),
        0x62 => (F64, I32, I::F64Ne),
        0x63 => (F64, I32, I::F64Lt),
        0x64 => (F64, I32, I::F64Gt),
        0x65 => (F64, I32, I::F64Le),
        0x66 => (F64, I32, I::F64Ge),
        0x6A => (I32, I32, I::I32Add),
        0x6B => (I32, I32, I::I32Sub),
        0x6C => (I32, I32, I::I32Mul),
        0x6D => (I32, I32, I::I32DivS),
        0x6E => (I32, I32, I::I32DivU),
        0x6F => (I32, I32, I::I32RemS),
        0x70 => (I32, I32, I::I32RemU),
        0x71 => (I32, I32, I::I32And),
        0x72 => (I32, I32, I::I32Or),
        0x73 => (I32, I32, I::I32Xor),
        0x74 => (I32, I32, I::I32Shl),
        0x75 => (I32, I32, I::I32ShrS),
        0x76 => (I32, I32, I::I32ShrU),
        0x77 => (I32, I32, I::I32Rotl),
        0x78 => (I32, I32, I::I32Rotr),
        0x7C => (I64, I64, I::I64Add),
        0x7D => (I64, I64, I::I64Sub),
        0x7E => (I64, I64, I::I64Mul),
        0x7F => (I64, I64, I::I64DivS),
        0x80 => (I64, I64, I::I64DivU),
        0x81 => (I64, I64, I::I64RemS),
        0x82 => (I64, I64, I::I64RemU),
        0x83 => (I64, I64, I::I64And),
        0x84 => (I64, I64, I::I64Or),
        0x85 => (I64, I64, I::I64Xor),
        0x86 => (I64, I64, I::I64Shl),
        0x87 => (I64, I64, I::I64ShrS),
        0x88 => (I64, I64, I::I64ShrU),
        0x89 => (I64, I64, I::I64Rotl),
        0x8A => (I64, I64, I::I64Rotr),
        0x92 => (F32, F32, I::F32Add),
        0x93 => (F32, F32, I::F32Sub),
        0x94 => (F32, F32, I::F32Mul),
        0x95 => (F32, F32, I::F32Div),
        0x96 => (F32, F32, I::F32Min),
        0x97 => (F32, F32, I::F32Max),
        0x98 => (F32, F32, I::F32Copysign),
        0xA0 => (F64, F64, I::F64Add),
        0xA1 => (F64, F64, I::F64Sub),
        0xA2 => (F64, F64, I::F64Mul),
        0xA3 => (F64, F64, I::F64Div),
        0xA4 => (F64, F64, I::F64Min),
        0xA5 => (F64, F64, I::F64Max),
        0xA6 => (F64, F64, I::F64Copysign),
        _ => return None,
    };
    Some(r)
}
