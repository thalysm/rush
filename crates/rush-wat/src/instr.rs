//! Instruções: tabela de opcodes e leitura do corpo das funções nas formas
//! plana (`local.get 0 i32.const 1 i32.add`) e dobrada
//! (`(i32.add (local.get 0) (i32.const 1))`).
//!
//! Cobre MVP, extensão de sinal, conversões saturadas, multi-valor, memória
//! em bloco, tipos de referência, SIMD (inclusive relaxed), chamadas de
//! cauda, exceções (nova e legada), multi-memória, memory64, referências
//! de função tipadas, GC, atômicos (threads) e aritmética larga.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::encode as enc;
use crate::lexer::Tok;
use crate::module::{Body, Module, Sp};
use crate::num;
use crate::parser::Parser;
use crate::Error;

/// Formato dos imediatos de uma instrução.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Imm {
    None,
    Label,
    BrTable,
    Func,
    Local,
    Global,
    /// Tabela opcional (padrão 0).
    Table,
    TableInit,
    TableCopy,
    Elem,
    Data,
    /// Memória opcional (padrão 0).
    Mem,
    MemInit,
    MemCopy,
    Type,
    Tag,
    CallIndirect,
    /// memarg com alinhamento natural em bytes.
    MemArg(u32),
    /// memarg + índice de lane (SIMD `*_lane`).
    MemArgLane(u32),
    Lane,
    I32,
    I64,
    F32,
    F64,
    V128,
    Shuffle,
    Select,
    RefNull,
    /// `ref.test`/`ref.cast`: opcode base, +1 se anulável.
    RefTest,
    /// `br_on_cast`/`br_on_cast_fail`.
    BrOnCast,
    StructField,
    TypeType,
    TypeData,
    TypeElem,
    TypeU32,
    /// `atomic.fence`: um byte 0.
    Fence,
}

/// (prefixo, código, imediatos). Prefixo 0: opcode de um byte só.
type OpInfo = (u8, u32, Imm);

/// Instruções numéricas de 0x45 a 0xC4, em ordem de opcode.
const NUMERIC: [&str; 128] = [
    "i32.eqz",
    "i32.eq",
    "i32.ne",
    "i32.lt_s",
    "i32.lt_u",
    "i32.gt_s",
    "i32.gt_u",
    "i32.le_s",
    "i32.le_u",
    "i32.ge_s",
    "i32.ge_u",
    "i64.eqz",
    "i64.eq",
    "i64.ne",
    "i64.lt_s",
    "i64.lt_u",
    "i64.gt_s",
    "i64.gt_u",
    "i64.le_s",
    "i64.le_u",
    "i64.ge_s",
    "i64.ge_u",
    "f32.eq",
    "f32.ne",
    "f32.lt",
    "f32.gt",
    "f32.le",
    "f32.ge",
    "f64.eq",
    "f64.ne",
    "f64.lt",
    "f64.gt",
    "f64.le",
    "f64.ge",
    "i32.clz",
    "i32.ctz",
    "i32.popcnt",
    "i32.add",
    "i32.sub",
    "i32.mul",
    "i32.div_s",
    "i32.div_u",
    "i32.rem_s",
    "i32.rem_u",
    "i32.and",
    "i32.or",
    "i32.xor",
    "i32.shl",
    "i32.shr_s",
    "i32.shr_u",
    "i32.rotl",
    "i32.rotr",
    "i64.clz",
    "i64.ctz",
    "i64.popcnt",
    "i64.add",
    "i64.sub",
    "i64.mul",
    "i64.div_s",
    "i64.div_u",
    "i64.rem_s",
    "i64.rem_u",
    "i64.and",
    "i64.or",
    "i64.xor",
    "i64.shl",
    "i64.shr_s",
    "i64.shr_u",
    "i64.rotl",
    "i64.rotr",
    "f32.abs",
    "f32.neg",
    "f32.ceil",
    "f32.floor",
    "f32.trunc",
    "f32.nearest",
    "f32.sqrt",
    "f32.add",
    "f32.sub",
    "f32.mul",
    "f32.div",
    "f32.min",
    "f32.max",
    "f32.copysign",
    "f64.abs",
    "f64.neg",
    "f64.ceil",
    "f64.floor",
    "f64.trunc",
    "f64.nearest",
    "f64.sqrt",
    "f64.add",
    "f64.sub",
    "f64.mul",
    "f64.div",
    "f64.min",
    "f64.max",
    "f64.copysign",
    "i32.wrap_i64",
    "i32.trunc_f32_s",
    "i32.trunc_f32_u",
    "i32.trunc_f64_s",
    "i32.trunc_f64_u",
    "i64.extend_i32_s",
    "i64.extend_i32_u",
    "i64.trunc_f32_s",
    "i64.trunc_f32_u",
    "i64.trunc_f64_s",
    "i64.trunc_f64_u",
    "f32.convert_i32_s",
    "f32.convert_i32_u",
    "f32.convert_i64_s",
    "f32.convert_i64_u",
    "f32.demote_f64",
    "f64.convert_i32_s",
    "f64.convert_i32_u",
    "f64.convert_i64_s",
    "f64.convert_i64_u",
    "f64.promote_f32",
    "i32.reinterpret_f32",
    "i64.reinterpret_f64",
    "f32.reinterpret_i32",
    "f64.reinterpret_i64",
    "i32.extend8_s",
    "i32.extend16_s",
    "i64.extend8_s",
    "i64.extend16_s",
    "i64.extend32_s",
];

/// Instruções simples (sem imediatos) do prefixo 0xFD.
const SIMD_PLAIN: &[(u32, &str)] = &[
    (14, "i8x16.swizzle"),
    (15, "i8x16.splat"),
    (16, "i16x8.splat"),
    (17, "i32x4.splat"),
    (18, "i64x2.splat"),
    (19, "f32x4.splat"),
    (20, "f64x2.splat"),
    (35, "i8x16.eq"),
    (36, "i8x16.ne"),
    (37, "i8x16.lt_s"),
    (38, "i8x16.lt_u"),
    (39, "i8x16.gt_s"),
    (40, "i8x16.gt_u"),
    (41, "i8x16.le_s"),
    (42, "i8x16.le_u"),
    (43, "i8x16.ge_s"),
    (44, "i8x16.ge_u"),
    (45, "i16x8.eq"),
    (46, "i16x8.ne"),
    (47, "i16x8.lt_s"),
    (48, "i16x8.lt_u"),
    (49, "i16x8.gt_s"),
    (50, "i16x8.gt_u"),
    (51, "i16x8.le_s"),
    (52, "i16x8.le_u"),
    (53, "i16x8.ge_s"),
    (54, "i16x8.ge_u"),
    (55, "i32x4.eq"),
    (56, "i32x4.ne"),
    (57, "i32x4.lt_s"),
    (58, "i32x4.lt_u"),
    (59, "i32x4.gt_s"),
    (60, "i32x4.gt_u"),
    (61, "i32x4.le_s"),
    (62, "i32x4.le_u"),
    (63, "i32x4.ge_s"),
    (64, "i32x4.ge_u"),
    (65, "f32x4.eq"),
    (66, "f32x4.ne"),
    (67, "f32x4.lt"),
    (68, "f32x4.gt"),
    (69, "f32x4.le"),
    (70, "f32x4.ge"),
    (71, "f64x2.eq"),
    (72, "f64x2.ne"),
    (73, "f64x2.lt"),
    (74, "f64x2.gt"),
    (75, "f64x2.le"),
    (76, "f64x2.ge"),
    (77, "v128.not"),
    (78, "v128.and"),
    (79, "v128.andnot"),
    (80, "v128.or"),
    (81, "v128.xor"),
    (82, "v128.bitselect"),
    (83, "v128.any_true"),
    (94, "f32x4.demote_f64x2_zero"),
    (95, "f64x2.promote_low_f32x4"),
    (96, "i8x16.abs"),
    (97, "i8x16.neg"),
    (98, "i8x16.popcnt"),
    (99, "i8x16.all_true"),
    (100, "i8x16.bitmask"),
    (101, "i8x16.narrow_i16x8_s"),
    (102, "i8x16.narrow_i16x8_u"),
    (103, "f32x4.ceil"),
    (104, "f32x4.floor"),
    (105, "f32x4.trunc"),
    (106, "f32x4.nearest"),
    (107, "i8x16.shl"),
    (108, "i8x16.shr_s"),
    (109, "i8x16.shr_u"),
    (110, "i8x16.add"),
    (111, "i8x16.add_sat_s"),
    (112, "i8x16.add_sat_u"),
    (113, "i8x16.sub"),
    (114, "i8x16.sub_sat_s"),
    (115, "i8x16.sub_sat_u"),
    (116, "f64x2.ceil"),
    (117, "f64x2.floor"),
    (118, "i8x16.min_s"),
    (119, "i8x16.min_u"),
    (120, "i8x16.max_s"),
    (121, "i8x16.max_u"),
    (122, "f64x2.trunc"),
    (123, "i8x16.avgr_u"),
    (124, "i16x8.extadd_pairwise_i8x16_s"),
    (125, "i16x8.extadd_pairwise_i8x16_u"),
    (126, "i32x4.extadd_pairwise_i16x8_s"),
    (127, "i32x4.extadd_pairwise_i16x8_u"),
    (128, "i16x8.abs"),
    (129, "i16x8.neg"),
    (130, "i16x8.q15mulr_sat_s"),
    (131, "i16x8.all_true"),
    (132, "i16x8.bitmask"),
    (133, "i16x8.narrow_i32x4_s"),
    (134, "i16x8.narrow_i32x4_u"),
    (135, "i16x8.extend_low_i8x16_s"),
    (136, "i16x8.extend_high_i8x16_s"),
    (137, "i16x8.extend_low_i8x16_u"),
    (138, "i16x8.extend_high_i8x16_u"),
    (139, "i16x8.shl"),
    (140, "i16x8.shr_s"),
    (141, "i16x8.shr_u"),
    (142, "i16x8.add"),
    (143, "i16x8.add_sat_s"),
    (144, "i16x8.add_sat_u"),
    (145, "i16x8.sub"),
    (146, "i16x8.sub_sat_s"),
    (147, "i16x8.sub_sat_u"),
    (148, "f64x2.nearest"),
    (149, "i16x8.mul"),
    (150, "i16x8.min_s"),
    (151, "i16x8.min_u"),
    (152, "i16x8.max_s"),
    (153, "i16x8.max_u"),
    (155, "i16x8.avgr_u"),
    (156, "i16x8.extmul_low_i8x16_s"),
    (157, "i16x8.extmul_high_i8x16_s"),
    (158, "i16x8.extmul_low_i8x16_u"),
    (159, "i16x8.extmul_high_i8x16_u"),
    (160, "i32x4.abs"),
    (161, "i32x4.neg"),
    (163, "i32x4.all_true"),
    (164, "i32x4.bitmask"),
    (167, "i32x4.extend_low_i16x8_s"),
    (168, "i32x4.extend_high_i16x8_s"),
    (169, "i32x4.extend_low_i16x8_u"),
    (170, "i32x4.extend_high_i16x8_u"),
    (171, "i32x4.shl"),
    (172, "i32x4.shr_s"),
    (173, "i32x4.shr_u"),
    (174, "i32x4.add"),
    (177, "i32x4.sub"),
    (181, "i32x4.mul"),
    (182, "i32x4.min_s"),
    (183, "i32x4.min_u"),
    (184, "i32x4.max_s"),
    (185, "i32x4.max_u"),
    (186, "i32x4.dot_i16x8_s"),
    (188, "i32x4.extmul_low_i16x8_s"),
    (189, "i32x4.extmul_high_i16x8_s"),
    (190, "i32x4.extmul_low_i16x8_u"),
    (191, "i32x4.extmul_high_i16x8_u"),
    (192, "i64x2.abs"),
    (193, "i64x2.neg"),
    (195, "i64x2.all_true"),
    (196, "i64x2.bitmask"),
    (199, "i64x2.extend_low_i32x4_s"),
    (200, "i64x2.extend_high_i32x4_s"),
    (201, "i64x2.extend_low_i32x4_u"),
    (202, "i64x2.extend_high_i32x4_u"),
    (203, "i64x2.shl"),
    (204, "i64x2.shr_s"),
    (205, "i64x2.shr_u"),
    (206, "i64x2.add"),
    (209, "i64x2.sub"),
    (213, "i64x2.mul"),
    (214, "i64x2.eq"),
    (215, "i64x2.ne"),
    (216, "i64x2.lt_s"),
    (217, "i64x2.gt_s"),
    (218, "i64x2.le_s"),
    (219, "i64x2.ge_s"),
    (220, "i64x2.extmul_low_i32x4_s"),
    (221, "i64x2.extmul_high_i32x4_s"),
    (222, "i64x2.extmul_low_i32x4_u"),
    (223, "i64x2.extmul_high_i32x4_u"),
    (224, "f32x4.abs"),
    (225, "f32x4.neg"),
    (227, "f32x4.sqrt"),
    (228, "f32x4.add"),
    (229, "f32x4.sub"),
    (230, "f32x4.mul"),
    (231, "f32x4.div"),
    (232, "f32x4.min"),
    (233, "f32x4.max"),
    (234, "f32x4.pmin"),
    (235, "f32x4.pmax"),
    (236, "f64x2.abs"),
    (237, "f64x2.neg"),
    (239, "f64x2.sqrt"),
    (240, "f64x2.add"),
    (241, "f64x2.sub"),
    (242, "f64x2.mul"),
    (243, "f64x2.div"),
    (244, "f64x2.min"),
    (245, "f64x2.max"),
    (246, "f64x2.pmin"),
    (247, "f64x2.pmax"),
    (248, "i32x4.trunc_sat_f32x4_s"),
    (249, "i32x4.trunc_sat_f32x4_u"),
    (250, "f32x4.convert_i32x4_s"),
    (251, "f32x4.convert_i32x4_u"),
    (252, "i32x4.trunc_sat_f64x2_s_zero"),
    (253, "i32x4.trunc_sat_f64x2_u_zero"),
    (254, "f64x2.convert_low_i32x4_s"),
    (255, "f64x2.convert_low_i32x4_u"),
    // relaxed SIMD
    (0x100, "i8x16.relaxed_swizzle"),
    (0x101, "i32x4.relaxed_trunc_f32x4_s"),
    (0x102, "i32x4.relaxed_trunc_f32x4_u"),
    (0x103, "i32x4.relaxed_trunc_f64x2_s_zero"),
    (0x104, "i32x4.relaxed_trunc_f64x2_u_zero"),
    (0x105, "f32x4.relaxed_madd"),
    (0x106, "f32x4.relaxed_nmadd"),
    (0x107, "f64x2.relaxed_madd"),
    (0x108, "f64x2.relaxed_nmadd"),
    (0x109, "i8x16.relaxed_laneselect"),
    (0x10a, "i16x8.relaxed_laneselect"),
    (0x10b, "i32x4.relaxed_laneselect"),
    (0x10c, "i64x2.relaxed_laneselect"),
    (0x10d, "f32x4.relaxed_min"),
    (0x10e, "f32x4.relaxed_max"),
    (0x10f, "f64x2.relaxed_min"),
    (0x110, "f64x2.relaxed_max"),
    (0x111, "i16x8.relaxed_q15mulr_s"),
    (0x112, "i16x8.relaxed_dot_i8x16_i7x16_s"),
    (0x113, "i32x4.relaxed_dot_i8x16_i7x16_add_s"),
];

/// Demais instruções, com imediatos.
const OTHERS: &[(&str, u8, u32, Imm)] = &[
    ("unreachable", 0, 0x00, Imm::None),
    ("nop", 0, 0x01, Imm::None),
    ("throw", 0, 0x08, Imm::Tag),
    ("rethrow", 0, 0x09, Imm::Label),
    ("throw_ref", 0, 0x0a, Imm::None),
    ("br", 0, 0x0c, Imm::Label),
    ("br_if", 0, 0x0d, Imm::Label),
    ("br_table", 0, 0x0e, Imm::BrTable),
    ("return", 0, 0x0f, Imm::None),
    ("call", 0, 0x10, Imm::Func),
    ("call_indirect", 0, 0x11, Imm::CallIndirect),
    ("return_call", 0, 0x12, Imm::Func),
    ("return_call_indirect", 0, 0x13, Imm::CallIndirect),
    ("call_ref", 0, 0x14, Imm::Type),
    ("return_call_ref", 0, 0x15, Imm::Type),
    ("drop", 0, 0x1a, Imm::None),
    ("select", 0, 0x1b, Imm::Select),
    ("local.get", 0, 0x20, Imm::Local),
    ("local.set", 0, 0x21, Imm::Local),
    ("local.tee", 0, 0x22, Imm::Local),
    ("global.get", 0, 0x23, Imm::Global),
    ("global.set", 0, 0x24, Imm::Global),
    ("table.get", 0, 0x25, Imm::Table),
    ("table.set", 0, 0x26, Imm::Table),
    ("i32.load", 0, 0x28, Imm::MemArg(4)),
    ("i64.load", 0, 0x29, Imm::MemArg(8)),
    ("f32.load", 0, 0x2a, Imm::MemArg(4)),
    ("f64.load", 0, 0x2b, Imm::MemArg(8)),
    ("i32.load8_s", 0, 0x2c, Imm::MemArg(1)),
    ("i32.load8_u", 0, 0x2d, Imm::MemArg(1)),
    ("i32.load16_s", 0, 0x2e, Imm::MemArg(2)),
    ("i32.load16_u", 0, 0x2f, Imm::MemArg(2)),
    ("i64.load8_s", 0, 0x30, Imm::MemArg(1)),
    ("i64.load8_u", 0, 0x31, Imm::MemArg(1)),
    ("i64.load16_s", 0, 0x32, Imm::MemArg(2)),
    ("i64.load16_u", 0, 0x33, Imm::MemArg(2)),
    ("i64.load32_s", 0, 0x34, Imm::MemArg(4)),
    ("i64.load32_u", 0, 0x35, Imm::MemArg(4)),
    ("i32.store", 0, 0x36, Imm::MemArg(4)),
    ("i64.store", 0, 0x37, Imm::MemArg(8)),
    ("f32.store", 0, 0x38, Imm::MemArg(4)),
    ("f64.store", 0, 0x39, Imm::MemArg(8)),
    ("i32.store8", 0, 0x3a, Imm::MemArg(1)),
    ("i32.store16", 0, 0x3b, Imm::MemArg(2)),
    ("i64.store8", 0, 0x3c, Imm::MemArg(1)),
    ("i64.store16", 0, 0x3d, Imm::MemArg(2)),
    ("i64.store32", 0, 0x3e, Imm::MemArg(4)),
    ("memory.size", 0, 0x3f, Imm::Mem),
    ("memory.grow", 0, 0x40, Imm::Mem),
    ("i32.const", 0, 0x41, Imm::I32),
    ("i64.const", 0, 0x42, Imm::I64),
    ("f32.const", 0, 0x43, Imm::F32),
    ("f64.const", 0, 0x44, Imm::F64),
    ("ref.null", 0, 0xd0, Imm::RefNull),
    ("ref.is_null", 0, 0xd1, Imm::None),
    ("ref.func", 0, 0xd2, Imm::Func),
    ("ref.eq", 0, 0xd3, Imm::None),
    ("ref.as_non_null", 0, 0xd4, Imm::None),
    ("br_on_null", 0, 0xd5, Imm::Label),
    ("br_on_non_null", 0, 0xd6, Imm::Label),
    // GC (0xFB)
    ("struct.new", 0xfb, 0, Imm::Type),
    ("struct.new_default", 0xfb, 1, Imm::Type),
    ("struct.get", 0xfb, 2, Imm::StructField),
    ("struct.get_s", 0xfb, 3, Imm::StructField),
    ("struct.get_u", 0xfb, 4, Imm::StructField),
    ("struct.set", 0xfb, 5, Imm::StructField),
    ("array.new", 0xfb, 6, Imm::Type),
    ("array.new_default", 0xfb, 7, Imm::Type),
    ("array.new_fixed", 0xfb, 8, Imm::TypeU32),
    ("array.new_data", 0xfb, 9, Imm::TypeData),
    ("array.new_elem", 0xfb, 10, Imm::TypeElem),
    ("array.get", 0xfb, 11, Imm::Type),
    ("array.get_s", 0xfb, 12, Imm::Type),
    ("array.get_u", 0xfb, 13, Imm::Type),
    ("array.set", 0xfb, 14, Imm::Type),
    ("array.len", 0xfb, 15, Imm::None),
    ("array.fill", 0xfb, 16, Imm::Type),
    ("array.copy", 0xfb, 17, Imm::TypeType),
    ("array.init_data", 0xfb, 18, Imm::TypeData),
    ("array.init_elem", 0xfb, 19, Imm::TypeElem),
    ("ref.test", 0xfb, 20, Imm::RefTest),
    ("ref.cast", 0xfb, 22, Imm::RefTest),
    ("br_on_cast", 0xfb, 24, Imm::BrOnCast),
    ("br_on_cast_fail", 0xfb, 25, Imm::BrOnCast),
    ("any.convert_extern", 0xfb, 26, Imm::None),
    ("extern.convert_any", 0xfb, 27, Imm::None),
    ("ref.i31", 0xfb, 28, Imm::None),
    ("i31.get_s", 0xfb, 29, Imm::None),
    ("i31.get_u", 0xfb, 30, Imm::None),
    // 0xFC
    ("i32.trunc_sat_f32_s", 0xfc, 0, Imm::None),
    ("i32.trunc_sat_f32_u", 0xfc, 1, Imm::None),
    ("i32.trunc_sat_f64_s", 0xfc, 2, Imm::None),
    ("i32.trunc_sat_f64_u", 0xfc, 3, Imm::None),
    ("i64.trunc_sat_f32_s", 0xfc, 4, Imm::None),
    ("i64.trunc_sat_f32_u", 0xfc, 5, Imm::None),
    ("i64.trunc_sat_f64_s", 0xfc, 6, Imm::None),
    ("i64.trunc_sat_f64_u", 0xfc, 7, Imm::None),
    ("memory.init", 0xfc, 8, Imm::MemInit),
    ("data.drop", 0xfc, 9, Imm::Data),
    ("memory.copy", 0xfc, 10, Imm::MemCopy),
    ("memory.fill", 0xfc, 11, Imm::Mem),
    ("table.init", 0xfc, 12, Imm::TableInit),
    ("elem.drop", 0xfc, 13, Imm::Elem),
    ("table.copy", 0xfc, 14, Imm::TableCopy),
    ("table.grow", 0xfc, 15, Imm::Table),
    ("table.size", 0xfc, 16, Imm::Table),
    ("table.fill", 0xfc, 17, Imm::Table),
    ("i64.add128", 0xfc, 19, Imm::None),
    ("i64.sub128", 0xfc, 20, Imm::None),
    ("i64.mul_wide_s", 0xfc, 21, Imm::None),
    ("i64.mul_wide_u", 0xfc, 22, Imm::None),
    // SIMD com imediatos
    ("v128.load", 0xfd, 0, Imm::MemArg(16)),
    ("v128.load8x8_s", 0xfd, 1, Imm::MemArg(8)),
    ("v128.load8x8_u", 0xfd, 2, Imm::MemArg(8)),
    ("v128.load16x4_s", 0xfd, 3, Imm::MemArg(8)),
    ("v128.load16x4_u", 0xfd, 4, Imm::MemArg(8)),
    ("v128.load32x2_s", 0xfd, 5, Imm::MemArg(8)),
    ("v128.load32x2_u", 0xfd, 6, Imm::MemArg(8)),
    ("v128.load8_splat", 0xfd, 7, Imm::MemArg(1)),
    ("v128.load16_splat", 0xfd, 8, Imm::MemArg(2)),
    ("v128.load32_splat", 0xfd, 9, Imm::MemArg(4)),
    ("v128.load64_splat", 0xfd, 10, Imm::MemArg(8)),
    ("v128.store", 0xfd, 11, Imm::MemArg(16)),
    ("v128.const", 0xfd, 12, Imm::V128),
    ("i8x16.shuffle", 0xfd, 13, Imm::Shuffle),
    ("i8x16.extract_lane_s", 0xfd, 21, Imm::Lane),
    ("i8x16.extract_lane_u", 0xfd, 22, Imm::Lane),
    ("i8x16.replace_lane", 0xfd, 23, Imm::Lane),
    ("i16x8.extract_lane_s", 0xfd, 24, Imm::Lane),
    ("i16x8.extract_lane_u", 0xfd, 25, Imm::Lane),
    ("i16x8.replace_lane", 0xfd, 26, Imm::Lane),
    ("i32x4.extract_lane", 0xfd, 27, Imm::Lane),
    ("i32x4.replace_lane", 0xfd, 28, Imm::Lane),
    ("i64x2.extract_lane", 0xfd, 29, Imm::Lane),
    ("i64x2.replace_lane", 0xfd, 30, Imm::Lane),
    ("f32x4.extract_lane", 0xfd, 31, Imm::Lane),
    ("f32x4.replace_lane", 0xfd, 32, Imm::Lane),
    ("f64x2.extract_lane", 0xfd, 33, Imm::Lane),
    ("f64x2.replace_lane", 0xfd, 34, Imm::Lane),
    ("v128.load8_lane", 0xfd, 84, Imm::MemArgLane(1)),
    ("v128.load16_lane", 0xfd, 85, Imm::MemArgLane(2)),
    ("v128.load32_lane", 0xfd, 86, Imm::MemArgLane(4)),
    ("v128.load64_lane", 0xfd, 87, Imm::MemArgLane(8)),
    ("v128.store8_lane", 0xfd, 88, Imm::MemArgLane(1)),
    ("v128.store16_lane", 0xfd, 89, Imm::MemArgLane(2)),
    ("v128.store32_lane", 0xfd, 90, Imm::MemArgLane(4)),
    ("v128.store64_lane", 0xfd, 91, Imm::MemArgLane(8)),
    ("v128.load32_zero", 0xfd, 92, Imm::MemArg(4)),
    ("v128.load64_zero", 0xfd, 93, Imm::MemArg(8)),
    // Atômicos (0xFE)
    ("memory.atomic.notify", 0xfe, 0x00, Imm::MemArg(4)),
    ("memory.atomic.wait32", 0xfe, 0x01, Imm::MemArg(4)),
    ("memory.atomic.wait64", 0xfe, 0x02, Imm::MemArg(8)),
    ("atomic.fence", 0xfe, 0x03, Imm::Fence),
    ("i32.atomic.load", 0xfe, 0x10, Imm::MemArg(4)),
    ("i64.atomic.load", 0xfe, 0x11, Imm::MemArg(8)),
    ("i32.atomic.load8_u", 0xfe, 0x12, Imm::MemArg(1)),
    ("i32.atomic.load16_u", 0xfe, 0x13, Imm::MemArg(2)),
    ("i64.atomic.load8_u", 0xfe, 0x14, Imm::MemArg(1)),
    ("i64.atomic.load16_u", 0xfe, 0x15, Imm::MemArg(2)),
    ("i64.atomic.load32_u", 0xfe, 0x16, Imm::MemArg(4)),
    ("i32.atomic.store", 0xfe, 0x17, Imm::MemArg(4)),
    ("i64.atomic.store", 0xfe, 0x18, Imm::MemArg(8)),
    ("i32.atomic.store8", 0xfe, 0x19, Imm::MemArg(1)),
    ("i32.atomic.store16", 0xfe, 0x1a, Imm::MemArg(2)),
    ("i64.atomic.store8", 0xfe, 0x1b, Imm::MemArg(1)),
    ("i64.atomic.store16", 0xfe, 0x1c, Imm::MemArg(2)),
    ("i64.atomic.store32", 0xfe, 0x1d, Imm::MemArg(4)),
];

/// Operações read-modify-write atômicas, a partir de 0xFE 0x1E, em grupos
/// de sete (i32, i64, i32 8u, i32 16u, i64 8u, i64 16u, i64 32u).
const ATOMIC_RMW: [&str; 7] = ["add", "sub", "and", "or", "xor", "xchg", "cmpxchg"];

fn table() -> &'static HashMap<String, OpInfo> {
    static TABLE: OnceLock<HashMap<String, OpInfo>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut m = HashMap::new();
        for (i, n) in NUMERIC.iter().enumerate() {
            m.insert(n.to_string(), (0, 0x45 + i as u32, Imm::None));
        }
        for &(c, n) in SIMD_PLAIN {
            m.insert(n.to_string(), (0xfd, c, Imm::None));
        }
        for &(n, pre, c, imm) in OTHERS {
            m.insert(n.to_string(), (pre, c, imm));
        }
        let mut code = 0x1e;
        for op in ATOMIC_RMW {
            let suf = op;
            let forms = [
                (format!("i32.atomic.rmw.{suf}"), 4),
                (format!("i64.atomic.rmw.{suf}"), 8),
                (format!("i32.atomic.rmw8.{suf}_u"), 1),
                (format!("i32.atomic.rmw16.{suf}_u"), 2),
                (format!("i64.atomic.rmw8.{suf}_u"), 1),
                (format!("i64.atomic.rmw16.{suf}_u"), 2),
                (format!("i64.atomic.rmw32.{suf}_u"), 4),
            ];
            for (n, a) in forms {
                m.insert(n, (0xfe, code, Imm::MemArg(a)));
                code += 1;
            }
        }
        m
    })
}

fn emit_op(out: &mut Vec<u8>, pre: u8, code: u32) {
    if pre == 0 {
        out.push(code as u8);
    } else {
        out.push(pre);
        enc::u32(out, code);
    }
}

/// Lanes de um `v128.const` já com o formato lido (`i8x16` etc.).
pub(crate) fn v128_lanes(p: &mut Parser, shape: &str) -> Result<[u8; 16], Error> {
    let mut out = [0u8; 16];
    let (n, w): (usize, usize) = match shape {
        "i8x16" => (16, 1),
        "i16x8" => (8, 2),
        "i32x4" | "f32x4" => (4, 4),
        "i64x2" | "f64x2" => (2, 8),
        _ => return Err(p.err(format!("unexpected token `{shape}`"))),
    };
    for i in 0..n {
        let a = p.expect_atom()?;
        let bits: u64 = match shape {
            "f32x4" => num::parse_f32(a).ok_or_else(|| p.err("constant out of range"))? as u64,
            "f64x2" => num::parse_f64(a).ok_or_else(|| p.err("constant out of range"))?,
            _ => num::parse_int(a, (w * 8) as u32).map_err(|_| p.err("constant out of range"))?,
        };
        out[i * w..(i + 1) * w].copy_from_slice(&bits.to_le_bytes()[..w]);
    }
    Ok(out)
}

impl Module<'_> {
    /// Sequência de instruções até `)`, fim, ou uma palavra de fechamento
    /// de bloco (`end`, `else`, `catch`, `catch_all`, `delegate`).
    pub(crate) fn instrs(&mut self, b: &mut Body, out: &mut Vec<u8>) -> Result<(), Error> {
        loop {
            match self.p.peek() {
                None | Some(Tok::RParen) => return Ok(()),
                Some(Tok::LParen) => self.folded(b, out)?,
                Some(Tok::Atom(a)) => match a.as_str() {
                    "end" | "else" | "catch" | "catch_all" | "delegate" => return Ok(()),
                    "block" | "loop" | "if" | "try_table" | "try" => self.block_plain(b, out)?,
                    _ => {
                        self.p.bump();
                        self.op(a, b, out)?;
                    }
                },
                Some(_) => return Err(self.p.unexpected()),
            }
        }
    }

    /// `end $l?` / `else $l?`: o rótulo, se houver, tem de ser o do bloco.
    fn check_label(&mut self, label: &Option<String>) -> Result<(), Error> {
        if let Some(Tok::Id(id)) = self.p.peek() {
            if label.as_deref() != Some(id.as_str()) {
                return Err(self.p.err(format!("mismatching label ${id}")));
            }
            self.p.bump();
        }
        Ok(())
    }

    fn block_type(&mut self) -> Result<Vec<u8>, Error> {
        let mut tu = self.type_use(false)?;
        if tu.idx.is_none() && tu.params.is_empty() && tu.results.len() <= 1 {
            return Ok(tu.results.pop().unwrap_or_else(|| vec![0x40]));
        }
        let ti = self.resolve_type_use(&tu)?;
        let mut v = Vec::new();
        enc::s64(&mut v, ti as i64);
        Ok(v)
    }

    /// Cláusulas `(catch ...)` do `try_table`, resolvidas no contexto de
    /// fora do bloco.
    fn catches(&mut self, b: &mut Body) -> Result<Vec<u8>, Error> {
        let mut n = 0u32;
        let mut buf = Vec::new();
        while let Some(k) = self.p.lparen_kw() {
            let code = match k {
                "catch" => 0,
                "catch_ref" => 1,
                "catch_all" => 2,
                "catch_all_ref" => 3,
                _ => break,
            };
            self.p.bump();
            self.p.bump();
            buf.push(code);
            if code < 2 {
                let t = self.idx(Sp::Tag)?;
                enc::u32(&mut buf, t);
            }
            let l = self.label(b)?;
            enc::u32(&mut buf, l);
            self.p.expect_rparen()?;
            n += 1;
        }
        let mut out = Vec::new();
        enc::u32(&mut out, n);
        out.extend_from_slice(&buf);
        Ok(out)
    }

    /// Bloco na forma plana: `block`, `loop`, `if`, `try_table`, `try`.
    fn block_plain(&mut self, b: &mut Body, out: &mut Vec<u8>) -> Result<(), Error> {
        let kw = self.p.expect_atom()?;
        let label = self.p.opt_id()?;
        let bt = self.block_type()?;
        match kw {
            "block" | "loop" | "if" => {
                out.push(match kw {
                    "block" => 0x02,
                    "loop" => 0x03,
                    _ => 0x04,
                });
                out.extend_from_slice(&bt);
                b.labels.push(label.clone());
                self.instrs(b, out)?;
                if kw == "if" && self.p.eat_kw("else") {
                    self.check_label(&label)?;
                    out.push(0x05);
                    self.instrs(b, out)?;
                }
            }
            "try_table" => {
                let cs = self.catches(b)?;
                out.push(0x1f);
                out.extend_from_slice(&bt);
                out.extend_from_slice(&cs);
                b.labels.push(label.clone());
                self.instrs(b, out)?;
            }
            _ => {
                // `try` legado
                out.push(0x06);
                out.extend_from_slice(&bt);
                b.labels.push(label.clone());
                self.instrs(b, out)?;
                // `catch*`, no máximo um `catch_all` no fim; `delegate` só
                // sem nenhum `catch`.
                let mut caught = false;
                loop {
                    if self.p.eat_kw("catch") {
                        let t = self.idx(Sp::Tag)?;
                        out.push(0x07);
                        enc::u32(out, t);
                        self.instrs(b, out)?;
                        caught = true;
                    } else if self.p.eat_kw("catch_all") {
                        out.push(0x19);
                        self.instrs(b, out)?;
                        caught = true;
                        break;
                    } else {
                        break;
                    }
                }
                if !caught && self.p.eat_kw("delegate") {
                    b.labels.pop();
                    let l = self.label(b)?;
                    out.push(0x18);
                    enc::u32(out, l);
                    return Ok(());
                }
            }
        }
        self.p.expect_kw("end")?;
        self.check_label(&label)?;
        b.labels.pop();
        out.push(0x0b);
        Ok(())
    }

    /// Instrução dobrada `( ... )`.
    pub(crate) fn folded(&mut self, b: &mut Body, out: &mut Vec<u8>) -> Result<(), Error> {
        self.p.expect_lparen()?;
        let kw = self.p.expect_atom()?;
        match kw {
            "block" | "loop" => {
                let label = self.p.opt_id()?;
                let bt = self.block_type()?;
                out.push(if kw == "block" { 0x02 } else { 0x03 });
                out.extend_from_slice(&bt);
                b.labels.push(label);
                self.instrs(b, out)?;
                b.labels.pop();
                out.push(0x0b);
            }
            "if" => {
                let label = self.p.opt_id()?;
                let bt = self.block_type()?;
                while self.p.is_lparen() && !self.p.is_lparen_kw("then") {
                    self.folded(b, out)?;
                }
                out.push(0x04);
                out.extend_from_slice(&bt);
                b.labels.push(label);
                self.p.expect_lparen()?;
                self.p.expect_kw("then")?;
                self.instrs(b, out)?;
                self.p.expect_rparen()?;
                if self.p.is_lparen_kw("else") {
                    self.p.bump();
                    self.p.bump();
                    out.push(0x05);
                    self.instrs(b, out)?;
                    self.p.expect_rparen()?;
                }
                b.labels.pop();
                out.push(0x0b);
            }
            "try_table" => {
                let label = self.p.opt_id()?;
                let bt = self.block_type()?;
                let cs = self.catches(b)?;
                out.push(0x1f);
                out.extend_from_slice(&bt);
                out.extend_from_slice(&cs);
                b.labels.push(label);
                self.instrs(b, out)?;
                b.labels.pop();
                out.push(0x0b);
            }
            "try" => {
                let label = self.p.opt_id()?;
                let bt = self.block_type()?;
                out.push(0x06);
                out.extend_from_slice(&bt);
                b.labels.push(label);
                self.p.expect_lparen()?;
                self.p.expect_kw("do")?;
                self.instrs(b, out)?;
                self.p.expect_rparen()?;
                let mut delegated = false;
                let mut caught = false;
                let mut caught_all = false;
                while let Some(k) = self.p.lparen_kw() {
                    if caught_all {
                        return Err(self.p.unexpected());
                    }
                    match k {
                        "catch" => {
                            caught = true;
                            self.p.bump();
                            self.p.bump();
                            let t = self.idx(Sp::Tag)?;
                            out.push(0x07);
                            enc::u32(out, t);
                        }
                        "catch_all" => {
                            caught_all = true;
                            self.p.bump();
                            self.p.bump();
                            out.push(0x19);
                        }
                        "delegate" if !caught => {
                            self.p.bump();
                            self.p.bump();
                            b.labels.pop();
                            let l = self.label(b)?;
                            self.p.expect_rparen()?;
                            out.push(0x18);
                            enc::u32(out, l);
                            delegated = true;
                            break;
                        }
                        _ => return Err(self.p.unexpected()),
                    }
                    self.instrs(b, out)?;
                    self.p.expect_rparen()?;
                }
                if !delegated {
                    b.labels.pop();
                    out.push(0x0b);
                }
            }
            _ => {
                let mut tmp = Vec::new();
                self.op(kw, b, &mut tmp)?;
                while self.p.is_lparen() {
                    self.folded(b, out)?;
                }
                out.extend_from_slice(&tmp);
            }
        }
        self.p.expect_rparen()
    }

    /// Rótulo de desvio: número ou `$nome` (procurado de dentro para fora).
    fn label(&mut self, b: &Body) -> Result<u32, Error> {
        match self.p.peek() {
            Some(Tok::Id(id)) => {
                let pos = b
                    .labels
                    .iter()
                    .rposition(|l| l.as_deref() == Some(id.as_str()));
                match pos {
                    Some(i) => {
                        self.p.bump();
                        Ok((b.labels.len() - 1 - i) as u32)
                    }
                    None => Err(self.p.err(format!("unknown label ${id}"))),
                }
            }
            Some(Tok::Atom(a)) if a.starts_with(|c: char| c.is_ascii_digit()) => {
                let v = num::parse_u32(a)
                    .ok_or_else(|| self.p.err(format!("malformed label `{a}`")))?;
                self.p.bump();
                Ok(v)
            }
            _ => Err(self.p.unexpected()),
        }
    }

    fn is_index_tok(&self, k: usize) -> bool {
        match self.p.peek_at(k) {
            Some(Tok::Id(_)) => true,
            Some(Tok::Atom(a)) => a.starts_with(|c: char| c.is_ascii_digit()),
            _ => false,
        }
    }

    fn u8_lit(&mut self) -> Result<u8, Error> {
        match self.p.atom() {
            Some(a) if a.starts_with(|c: char| c.is_ascii_digit()) => {
                let v = num::parse_u32(a)
                    .filter(|&v| v <= 255)
                    .ok_or_else(|| self.p.err("i8 constant out of range"))?;
                self.p.bump();
                Ok(v as u8)
            }
            _ => Err(self.p.unexpected()),
        }
    }

    /// `memarg`: `memidx? offset=N? align=N?`. Com `lane`, o índice de
    /// memória só é lido se vier seguido de outro número ou de `offset=`/
    /// `align=` (senão o número é a lane).
    fn mem_arg(&mut self, natural: u32, lane: bool, out: &mut Vec<u8>) -> Result<(), Error> {
        let has_mem = match self.p.peek() {
            Some(Tok::Id(_)) => true,
            Some(Tok::Atom(a)) if a.starts_with(|c: char| c.is_ascii_digit()) => {
                !lane
                    || self.is_index_tok(1)
                    || matches!(self.p.peek_at(1), Some(Tok::Atom(n)) if n.starts_with("offset=") || n.starts_with("align="))
            }
            _ => false,
        };
        let mem = if has_mem { self.idx(Sp::Mem)? } else { 0 };
        let mut offset = 0u64;
        if let Some(v) = self.p.atom().and_then(|a| a.strip_prefix("offset=")) {
            offset = num::parse_u64(v).ok_or_else(|| self.p.err("malformed memory offset"))?;
            self.p.bump();
        }
        let mut align = natural.trailing_zeros();
        if let Some(v) = self.p.atom().and_then(|a| a.strip_prefix("align=")) {
            let v = num::parse_u64(v).ok_or_else(|| self.p.err("malformed alignment"))?;
            if !v.is_power_of_two() {
                return Err(self.p.err("alignment must be a power of two"));
            }
            align = v.trailing_zeros();
            self.p.bump();
        }
        if mem != 0 {
            align |= 0x40;
        }
        enc::u32(out, align);
        if mem != 0 {
            enc::u32(out, mem);
        }
        enc::u64(out, offset);
        Ok(())
    }

    /// Instrução plana `name` (já consumida) com seus imediatos.
    fn op(&mut self, name: &str, b: &mut Body, out: &mut Vec<u8>) -> Result<(), Error> {
        let Some(&(pre, code, imm)) = table().get(name) else {
            return Err(self.p.err(format!("unknown operator `{name}`")));
        };
        match imm {
            Imm::Select => {
                let mut types = Vec::new();
                let mut typed = false;
                while self.p.is_lparen_kw("result") {
                    self.p.bump();
                    self.p.bump();
                    typed = true;
                    while !self.p.is_rparen() {
                        types.push(self.val_type()?);
                    }
                    self.p.expect_rparen()?;
                }
                if typed {
                    out.push(0x1c);
                    enc::u32(out, types.len() as u32);
                    for t in types {
                        out.extend_from_slice(&t);
                    }
                } else {
                    out.push(0x1b);
                }
                return Ok(());
            }
            Imm::RefTest => {
                let (null, ht) = self.ref_type_parts()?;
                emit_op(out, pre, code + null as u32);
                out.extend_from_slice(&ht);
                return Ok(());
            }
            Imm::BrOnCast => {
                emit_op(out, pre, code);
                let l = self.label(b)?;
                let (n1, h1) = self.ref_type_parts()?;
                let (n2, h2) = self.ref_type_parts()?;
                out.push(n1 as u8 | (n2 as u8) << 1);
                enc::u32(out, l);
                out.extend_from_slice(&h1);
                out.extend_from_slice(&h2);
                return Ok(());
            }
            _ => emit_op(out, pre, code),
        }
        match imm {
            Imm::None | Imm::Select | Imm::RefTest | Imm::BrOnCast => {}
            Imm::Label => {
                let l = self.label(b)?;
                enc::u32(out, l);
            }
            Imm::BrTable => {
                let mut ls = Vec::new();
                while self.is_index_tok(0) {
                    ls.push(self.label(b)?);
                }
                let Some(default) = ls.pop() else {
                    return Err(self.p.unexpected());
                };
                enc::u32(out, ls.len() as u32);
                for l in ls {
                    enc::u32(out, l);
                }
                enc::u32(out, default);
            }
            Imm::Func => {
                let f = self.idx(Sp::Func)?;
                enc::u32(out, f);
            }
            Imm::Local => {
                let i = match self.p.peek() {
                    Some(Tok::Id(id)) => {
                        let v = b
                            .locals
                            .get(id)
                            .copied()
                            .ok_or_else(|| self.p.err(format!("unknown local ${id}")))?;
                        self.p.bump();
                        v
                    }
                    Some(Tok::Atom(a)) if a.starts_with(|c: char| c.is_ascii_digit()) => {
                        let v = num::parse_u32(a)
                            .ok_or_else(|| self.p.err(format!("malformed local `{a}`")))?;
                        self.p.bump();
                        v
                    }
                    _ => return Err(self.p.unexpected()),
                };
                enc::u32(out, i);
            }
            Imm::Global => {
                let g = self.idx(Sp::Global)?;
                enc::u32(out, g);
            }
            Imm::Table => {
                let t = self.opt_idx(Sp::Table)?.unwrap_or(0);
                enc::u32(out, t);
            }
            Imm::TableInit => {
                let a = self.opt_ref()?;
                let bref = self.opt_ref()?;
                let (t, e) = match (a, bref) {
                    (Some(t), Some(e)) => (self.resolve(Sp::Table, t)?, self.resolve(Sp::Elem, e)?),
                    (Some(e), None) => (0, self.resolve(Sp::Elem, e)?),
                    _ => return Err(self.p.unexpected()),
                };
                enc::u32(out, e);
                enc::u32(out, t);
            }
            Imm::TableCopy => {
                let d = self.opt_idx(Sp::Table)?;
                let s = self.opt_idx(Sp::Table)?;
                let (d, s) = match (d, s) {
                    (Some(d), Some(s)) => (d, s),
                    (None, None) => (0, 0),
                    _ => return Err(self.p.unexpected()),
                };
                enc::u32(out, d);
                enc::u32(out, s);
            }
            Imm::Elem => {
                let e = self.idx(Sp::Elem)?;
                enc::u32(out, e);
            }
            Imm::Data => {
                self.uses_datacount = true;
                let d = self.idx(Sp::Data)?;
                enc::u32(out, d);
            }
            Imm::Mem => {
                let m = self.opt_idx(Sp::Mem)?.unwrap_or(0);
                enc::u32(out, m);
            }
            Imm::MemInit => {
                self.uses_datacount = true;
                let a = self.opt_ref()?;
                let bref = self.opt_ref()?;
                let (m, d) = match (a, bref) {
                    (Some(m), Some(d)) => (self.resolve(Sp::Mem, m)?, self.resolve(Sp::Data, d)?),
                    (Some(d), None) => (0, self.resolve(Sp::Data, d)?),
                    _ => return Err(self.p.unexpected()),
                };
                enc::u32(out, d);
                enc::u32(out, m);
            }
            Imm::MemCopy => {
                let d = self.opt_idx(Sp::Mem)?;
                let s = self.opt_idx(Sp::Mem)?;
                let (d, s) = match (d, s) {
                    (Some(d), Some(s)) => (d, s),
                    (None, None) => (0, 0),
                    _ => return Err(self.p.unexpected()),
                };
                enc::u32(out, d);
                enc::u32(out, s);
            }
            Imm::Type => {
                let t = self.idx(Sp::Type)?;
                enc::u32(out, t);
            }
            Imm::Tag => {
                let t = self.idx(Sp::Tag)?;
                enc::u32(out, t);
            }
            Imm::CallIndirect => {
                let t = self.opt_idx(Sp::Table)?.unwrap_or(0);
                let tu = self.type_use(false)?;
                let ti = self.resolve_type_use(&tu)?;
                enc::u32(out, ti);
                enc::u32(out, t);
            }
            Imm::MemArg(n) => self.mem_arg(n, false, out)?,
            Imm::MemArgLane(n) => {
                self.mem_arg(n, true, out)?;
                let l = self.u8_lit()?;
                out.push(l);
            }
            Imm::Lane => {
                let l = self.u8_lit()?;
                out.push(l);
            }
            Imm::I32 => {
                let a = self.p.expect_atom()?;
                let v = num::parse_int(a, 32).map_err(|e| self.int_err(e, "i32"))?;
                enc::s32(out, v as u32 as i32);
            }
            Imm::I64 => {
                let a = self.p.expect_atom()?;
                let v = num::parse_int(a, 64).map_err(|e| self.int_err(e, "i64"))?;
                enc::s64(out, v as i64);
            }
            Imm::F32 => {
                let a = self.p.expect_atom()?;
                let v = num::parse_f32(a)
                    .ok_or_else(|| self.p.err("f32 constant out of range or malformed"))?;
                out.extend_from_slice(&v.to_le_bytes());
            }
            Imm::F64 => {
                let a = self.p.expect_atom()?;
                let v = num::parse_f64(a)
                    .ok_or_else(|| self.p.err("f64 constant out of range or malformed"))?;
                out.extend_from_slice(&v.to_le_bytes());
            }
            Imm::V128 => {
                let shape = self.p.expect_atom()?;
                let lanes = v128_lanes(&mut self.p, shape)?;
                out.extend_from_slice(&lanes);
            }
            Imm::Shuffle => {
                for _ in 0..16 {
                    let l = self.u8_lit()?;
                    out.push(l);
                }
                if matches!(self.p.peek(), Some(Tok::Atom(_))) && self.is_index_tok(0) {
                    return Err(self.p.err("wrong number of lane indices"));
                }
            }
            Imm::RefNull => {
                let ht = self.heap_type()?;
                out.extend_from_slice(&ht);
            }
            Imm::StructField => {
                let t = self.idx(Sp::Type)?;
                enc::u32(out, t);
                let f = match self.p.peek() {
                    Some(Tok::Id(id)) => {
                        let v = self
                            .type_info
                            .get(t as usize)
                            .and_then(|ti| ti.fields.get(id))
                            .copied()
                            .ok_or_else(|| self.p.err(format!("unknown field ${id}")))?;
                        self.p.bump();
                        v
                    }
                    Some(Tok::Atom(a)) if a.starts_with(|c: char| c.is_ascii_digit()) => {
                        let v = num::parse_u32(a)
                            .ok_or_else(|| self.p.err(format!("malformed field `{a}`")))?;
                        self.p.bump();
                        v
                    }
                    _ => return Err(self.p.unexpected()),
                };
                enc::u32(out, f);
            }
            Imm::TypeType => {
                let a = self.idx(Sp::Type)?;
                let c = self.idx(Sp::Type)?;
                enc::u32(out, a);
                enc::u32(out, c);
            }
            Imm::TypeData => {
                self.uses_datacount = true;
                let t = self.idx(Sp::Type)?;
                let d = self.idx(Sp::Data)?;
                enc::u32(out, t);
                enc::u32(out, d);
            }
            Imm::TypeElem => {
                let t = self.idx(Sp::Type)?;
                let e = self.idx(Sp::Elem)?;
                enc::u32(out, t);
                enc::u32(out, e);
            }
            Imm::TypeU32 => {
                let t = self.idx(Sp::Type)?;
                enc::u32(out, t);
                let a = self.p.expect_atom()?;
                let n = num::parse_u32(a)
                    .ok_or_else(|| self.p.err(format!("malformed count `{a}`")))?;
                enc::u32(out, n);
            }
            Imm::Fence => out.push(0),
        }
        Ok(())
    }

    fn int_err(&self, e: num::IntErr, ty: &str) -> Error {
        match e {
            num::IntErr::OutOfRange => self.p.err(format!("{ty} constant out of range")),
            num::IntErr::NotNumber => self
                .p
                .err(format!("unexpected token (expected {ty} literal)")),
        }
    }
}
