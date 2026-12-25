//! `ArrayBuffer`, `SharedArrayBuffer` (sem threads: só a interface),
//! arrays tipados (`%TypedArray%` e os 12 construtores) e `DataView`.
//!
//! Os bytes moram no `ArrayBuffer` (`Vec<u8>`, little-endian); o array
//! tipado guarda buffer, tipo, deslocamento e comprimento. Os índices são
//! propriedades virtuais (ver `virtual_own` em `vm/props.rs`).

use crate::bigint::BigInt;
use crate::heap::{
    BufData, IterKind, ObjKind, Object, TaKind, TypedArrayData, CONFIGURABLE, ENUMERABLE, WRITABLE,
};
use crate::value::{Key, ObjRef, Value};
use crate::vm::props::{OwnProp, PropDesc};
use crate::vm::{JsResult, Runtime};

use super::{
    arg, constant, constructor, getter, getter_sym, key, method, new_plain, relative_index,
    require_callable, NResult,
};

const KINDS: [TaKind; 12] = [
    TaKind::Int8,
    TaKind::Uint8,
    TaKind::Uint8Clamped,
    TaKind::Int16,
    TaKind::Uint16,
    TaKind::Int32,
    TaKind::Uint32,
    TaKind::Float16,
    TaKind::Float32,
    TaKind::Float64,
    TaKind::BigInt64,
    TaKind::BigUint64,
];

const NAMES: [&str; 12] = [
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float16Array",
    "Float32Array",
    "Float64Array",
    "BigInt64Array",
    "BigUint64Array",
];

/// Maior buffer aceito (evita abortar o processo por falta de memória).
const MAX_BUFFER: usize = 1 << 31;

fn kind_index(k: TaKind) -> usize {
    KINDS.iter().position(|&x| x == k).unwrap_or(0)
}

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let tag = Key::Sym(rt.syms.to_string_tag);
    let species = rt.syms.species;

    // ArrayBuffer.
    let abp = new_plain(rt, op);
    rt.realm.array_buffer_proto = Some(abp);
    let ab = constructor(rt, "ArrayBuffer", ab_ctor, 1, abp);
    method(rt, ab, "isView", ab_is_view, 1);
    getter_sym(rt, ab, species, "[Symbol.species]", return_this);
    getter(rt, abp, "byteLength", ab_byte_length);
    getter(rt, abp, "maxByteLength", ab_max_byte_length);
    getter(rt, abp, "resizable", ab_resizable);
    getter(rt, abp, "detached", ab_detached);
    method(rt, abp, "slice", ab_slice, 2);
    method(rt, abp, "resize", ab_resize, 1);
    method(rt, abp, "transfer", ab_transfer, 0);
    method(rt, abp, "transferToFixedLength", ab_transfer_fixed, 0);
    let v = rt.str_value("ArrayBuffer");
    rt.define_data(abp, tag, v, CONFIGURABLE);

    // SharedArrayBuffer (mesma representação, sem compartilhamento real).
    let sbp = new_plain(rt, op);
    rt.realm.shared_array_buffer_proto = Some(sbp);
    let sb = constructor(rt, "SharedArrayBuffer", sab_ctor, 1, sbp);
    getter_sym(rt, sb, species, "[Symbol.species]", return_this);
    getter(rt, sbp, "byteLength", ab_byte_length);
    getter(rt, sbp, "growable", ab_resizable);
    getter(rt, sbp, "maxByteLength", ab_max_byte_length);
    method(rt, sbp, "slice", ab_slice, 2);
    method(rt, sbp, "grow", ab_resize, 1);
    let v = rt.str_value("SharedArrayBuffer");
    rt.define_data(sbp, tag, v, CONFIGURABLE);

    // %TypedArray%.
    let tap = new_plain(rt, op);
    rt.realm.typed_array_proto = Some(tap);
    let ta = rt.make_native("TypedArray", abstract_ctor, 0, true, Value::Undefined);
    rt.realm.typed_array_ctor = Some(ta);
    let pk = rt.atoms.prototype;
    rt.define_data(ta, pk, Value::Object(tap), 0);
    let ck = rt.atoms.constructor;
    rt.define_data(tap, ck, Value::Object(ta), crate::heap::HIDDEN);
    method(rt, ta, "from", ta_from, 1);
    method(rt, ta, "of", ta_of, 0);
    getter_sym(rt, ta, species, "[Symbol.species]", return_this);
    getter(rt, tap, "buffer", ta_buffer);
    getter(rt, tap, "byteLength", ta_byte_length);
    getter(rt, tap, "byteOffset", ta_byte_offset);
    getter(rt, tap, "length", ta_length);
    getter_sym(
        rt,
        tap,
        rt.syms.to_string_tag,
        "[Symbol.toStringTag]",
        ta_tag,
    );
    method(rt, tap, "set", ta_set, 1);
    method(rt, tap, "subarray", ta_subarray, 2);
    method(rt, tap, "slice", ta_slice, 2);
    method(rt, tap, "map", ta_map, 1);
    method(rt, tap, "filter", ta_filter, 1);
    method(rt, tap, "fill", ta_fill, 1);
    method(rt, tap, "sort", ta_sort, 1);
    method(rt, tap, "toSorted", ta_to_sorted, 1);
    method(rt, tap, "toReversed", ta_to_reversed, 0);
    method(rt, tap, "with", ta_with, 2);
    method(rt, tap, "keys", ta_keys, 0);
    method(rt, tap, "entries", ta_entries, 0);
    let values = method(rt, tap, "values", ta_values, 0);
    let it = rt.syms.iterator;
    rt.define_data(
        tap,
        Key::Sym(it),
        Value::Object(values),
        crate::heap::HIDDEN,
    );
    // Métodos genéricos: as versões de Array.prototype funcionam sobre o
    // array tipado (lêem `length` e índices pelas propriedades virtuais).
    if let Some(ap) = rt.realm.array_proto {
        for name in [
            "forEach",
            "join",
            "indexOf",
            "lastIndexOf",
            "includes",
            "find",
            "findIndex",
            "findLast",
            "findLastIndex",
            "every",
            "some",
            "reduce",
            "reduceRight",
            "reverse",
            "copyWithin",
            "at",
            "toLocaleString",
            "toString",
        ] {
            let k = key(rt, name);
            if let Some(f) = crate::vm::props::get_data_quiet(rt, ap, k) {
                rt.define_data(tap, k, f, crate::heap::HIDDEN);
            }
        }
    }

    for (i, name) in NAMES.iter().enumerate() {
        let p = new_plain(rt, Some(tap));
        rt.realm.typed_array_protos[i] = Some(p);
        let c = rt.make_native(name, ta_ctor, 3, true, Value::Number(i as f64));
        rt.heap.obj_mut(c).set_proto(Some(ta));
        let pk = rt.atoms.prototype;
        rt.define_data(c, pk, Value::Object(p), 0);
        let ck = rt.atoms.constructor;
        rt.define_data(p, ck, Value::Object(c), crate::heap::HIDDEN);
        let bpe = Value::Number(KINDS[i].size() as f64);
        constant(rt, c, "BYTES_PER_ELEMENT", bpe);
        constant(rt, p, "BYTES_PER_ELEMENT", bpe);
        let g = rt.global_obj();
        super::hidden(rt, g, name, Value::Object(c));
    }

    // DataView.
    let dvp = new_plain(rt, op);
    rt.realm.data_view_proto = Some(dvp);
    constructor(rt, "DataView", dv_ctor, 1, dvp);
    getter(rt, dvp, "buffer", dv_buffer);
    getter(rt, dvp, "byteLength", dv_byte_length);
    getter(rt, dvp, "byteOffset", dv_byte_offset);
    let v = rt.str_value("DataView");
    rt.define_data(dvp, tag, v, CONFIGURABLE);
    for (i, k) in KINDS.iter().enumerate() {
        if *k == TaKind::Uint8Clamped {
            continue;
        }
        let base = NAMES[i].trim_end_matches("Array");
        let g = rt.make_native(
            &format!("get{base}"),
            dv_get,
            1,
            false,
            Value::Number(i as f64),
        );
        let gk = key(rt, &format!("get{base}"));
        rt.define_data(dvp, gk, Value::Object(g), crate::heap::HIDDEN);
        let s = rt.make_native(
            &format!("set{base}"),
            dv_set,
            2,
            false,
            Value::Number(i as f64),
        );
        let sk = key(rt, &format!("set{base}"));
        rt.define_data(dvp, sk, Value::Object(s), crate::heap::HIDDEN);
    }
}

fn return_this(_: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(this)
}

fn abstract_ctor(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    Err(rt.type_error("Abstract class TypedArray not directly constructable"))
}

// ------------------------------------------------------------ conversões

/// ToIndex.
fn to_index(rt: &mut Runtime, v: Value, what: &str) -> Result<usize, Value> {
    if v.is_undefined() {
        return Ok(0);
    }
    let n = rt.to_integer(v)?;
    if !(0.0..=9_007_199_254_740_991.0).contains(&n) {
        return Err(rt.range_error(&format!(
            "Invalid {what}: {}",
            crate::numconv::number_to_string(n)
        )));
    }
    Ok(n as usize)
}

/// Valor já convertido para o tipo do elemento.
enum Elem {
    Num(f64),
    Big(BigInt),
}

fn convert(rt: &mut Runtime, kind: TaKind, v: Value) -> Result<Elem, Value> {
    if kind.is_big() {
        Ok(Elem::Big(rt.to_bigint(v)?))
    } else {
        Ok(Elem::Num(rt.to_number(v)?))
    }
}

fn wrap_bits(n: f64, bits: i32) -> u64 {
    if !n.is_finite() {
        return 0;
    }
    n.trunc().rem_euclid(2f64.powi(bits)) as u64
}

fn clamp_u8(n: f64) -> u8 {
    if n.is_nan() || n <= 0.0 {
        return 0;
    }
    if n >= 255.0 {
        return 255;
    }
    let f = n.floor();
    // Arredonda para o par mais próximo (empate vai para o par).
    let r = if f + 0.5 < n || (n == f + 0.5 && f % 2.0 != 0.0) {
        f + 1.0
    } else {
        f
    };
    r as u8
}

/// Double → meia precisão (binary16), com empate para o par.
fn to_half(x: f64) -> u16 {
    let sign = if x.is_sign_negative() { 0x8000 } else { 0 };
    let a = x.abs();
    if a.is_nan() {
        return 0x7e00;
    }
    // A partir da metade entre o maior finito (65504) e 65536: infinito.
    if a >= 65520.0 {
        return sign | 0x7c00;
    }
    // Passo entre vizinhos nesta faixa; abaixo de 2^-14 ele é fixo.
    let e = (((a.to_bits() >> 52) as i32) - 1023).max(-14);
    let m = (a / 2f64.powi(e - 10)).round_ties_even() as u32;
    // `m` traz o bit implícito (1024) quando normal; a soma cuida do vai-um.
    sign | (((e + 14) as u32) * 1024 + m) as u16
}

fn from_half(h: u16) -> f64 {
    let m = f64::from(h & 0x3ff);
    let v = match (h >> 10) & 0x1f {
        0 => m * 2f64.powi(-24),
        31 if m == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        e => (1024.0 + m) * 2f64.powi(i32::from(e) - 25),
    };
    if h & 0x8000 != 0 {
        -v
    } else {
        v
    }
}

fn encode(kind: TaKind, e: &Elem, out: &mut [u8; 8]) {
    match (kind, e) {
        (TaKind::Int8 | TaKind::Uint8, Elem::Num(n)) => out[0] = wrap_bits(*n, 8) as u8,
        (TaKind::Uint8Clamped, Elem::Num(n)) => out[0] = clamp_u8(*n),
        (TaKind::Int16 | TaKind::Uint16, Elem::Num(n)) => {
            out[..2].copy_from_slice(&(wrap_bits(*n, 16) as u16).to_le_bytes())
        }
        (TaKind::Int32 | TaKind::Uint32, Elem::Num(n)) => {
            out[..4].copy_from_slice(&(wrap_bits(*n, 32) as u32).to_le_bytes())
        }
        (TaKind::Float16, Elem::Num(n)) => out[..2].copy_from_slice(&to_half(*n).to_le_bytes()),
        (TaKind::Float32, Elem::Num(n)) => out[..4].copy_from_slice(&(*n as f32).to_le_bytes()),
        (TaKind::Float64, Elem::Num(n)) => out.copy_from_slice(&n.to_le_bytes()),
        (_, Elem::Big(b)) => {
            let v = b.as_int_n(64).to_i64().unwrap_or(0);
            out.copy_from_slice(&v.to_le_bytes());
        }
        _ => {}
    }
}

fn decode(rt: &mut Runtime, kind: TaKind, b: &[u8]) -> Value {
    let mut w = [0u8; 8];
    w[..b.len()].copy_from_slice(b);
    match kind {
        TaKind::Int8 => Value::Number(b[0] as i8 as f64),
        TaKind::Uint8 | TaKind::Uint8Clamped => Value::Number(b[0] as f64),
        TaKind::Int16 => Value::Number(i16::from_le_bytes([w[0], w[1]]) as f64),
        TaKind::Uint16 => Value::Number(u16::from_le_bytes([w[0], w[1]]) as f64),
        TaKind::Int32 => Value::Number(i32::from_le_bytes([w[0], w[1], w[2], w[3]]) as f64),
        TaKind::Uint32 => Value::Number(u32::from_le_bytes([w[0], w[1], w[2], w[3]]) as f64),
        TaKind::Float16 => Value::Number(from_half(u16::from_le_bytes([w[0], w[1]]))),
        TaKind::Float32 => Value::Number(f32::from_le_bytes([w[0], w[1], w[2], w[3]]) as f64),
        TaKind::Float64 => Value::Number(f64::from_le_bytes(w)),
        TaKind::BigInt64 => rt.new_bigint(BigInt::from_i64(i64::from_le_bytes(w))),
        TaKind::BigUint64 => rt.new_bigint(BigInt::from_u64(u64::from_le_bytes(w))),
    }
}

// ------------------------------------------------------- acesso interno

fn buf_len(rt: &Runtime, b: ObjRef) -> Option<usize> {
    match &rt.heap.obj(b).kind {
        ObjKind::ArrayBuffer(d) if !d.is_detached() => Some(d.byte_len()),
        _ => None,
    }
}

/// (buffer, tipo, deslocamento, comprimento efetivo) de um array tipado ou
/// DataView (comprimento em bytes no DataView).
fn view_parts(rt: &Runtime, o: ObjRef) -> Option<(ObjRef, TaKind, usize, usize)> {
    let t = match &rt.heap.obj(o).kind {
        ObjKind::TypedArray(t) | ObjKind::DataView(t) => t,
        _ => return None,
    };
    let size = t.kind.size();
    let len = match buf_len(rt, t.buffer) {
        None => 0,
        Some(bl) if t.tracking => {
            if t.offset > bl {
                0
            } else {
                (bl - t.offset) / size
            }
        }
        Some(bl) => {
            if t.offset + t.length * size > bl {
                0
            } else {
                t.length
            }
        }
    };
    Some((t.buffer, t.kind, t.offset, len))
}

fn ta_get_index(rt: &mut Runtime, o: ObjRef, i: usize) -> Value {
    let Some((b, k, off, len)) = view_parts(rt, o) else {
        return Value::Undefined;
    };
    if i >= len {
        return Value::Undefined;
    }
    let size = k.size();
    let mut tmp = [0u8; 8];
    if let ObjKind::ArrayBuffer(d) = &rt.heap.obj(b).kind {
        let at = off + i * size;
        d.read(at, &mut tmp[..size]);
    }
    decode(rt, k, &tmp[..size])
}

fn ta_put(rt: &mut Runtime, o: ObjRef, i: usize, e: &Elem) {
    let Some((b, k, off, len)) = view_parts(rt, o) else {
        return;
    };
    if i >= len {
        return;
    }
    let size = k.size();
    let mut tmp = [0u8; 8];
    encode(k, e, &mut tmp);
    if let ObjKind::ArrayBuffer(d) = &mut rt.heap.obj_mut(b).kind {
        let at = off + i * size;
        d.write(at, &tmp[..size]);
    }
}

impl Runtime {
    /// Comprimento atual de um array tipado (0 se o buffer foi desligado).
    pub(crate) fn typed_array_len(&self, o: ObjRef) -> usize {
        view_parts(self, o).map_or(0, |p| p.3)
    }

    /// Índice virtual: o valor é lido em `typed_array_get` (pode alocar).
    /// Chave numérica para arrays tipados: índice ou string numérica
    /// canônica (`"-1"`, `"1.5"`, `"-0"`), que nunca vai ao protótipo.
    pub(crate) fn ta_numeric_key(&self, key: Key) -> bool {
        match key {
            Key::Index(_) => true,
            Key::Sym(_) => false,
            Key::Str(s) => {
                let js = self.heap.str(s);
                if js.is_empty() {
                    return false;
                }
                let c = js.at(0);
                // Corte rápido: só dígitos, '-', 'I'nfinity e 'N'aN.
                if !(c == b'-' as u16
                    || c == b'I' as u16
                    || c == b'N' as u16
                    || (0x30..=0x39).contains(&c))
                {
                    return false;
                }
                let u = js.to_units();
                if u == [b'-' as u16, b'0' as u16] {
                    return true;
                }
                let n = crate::numconv::string_to_number(&u);
                let back: Vec<u16> = crate::numconv::number_to_string(n).encode_utf16().collect();
                back == u
            }
        }
    }

    pub(crate) fn typed_array_virtual(&self, o: ObjRef, key: Key) -> Option<OwnProp> {
        match key {
            Key::Index(i) if (i as usize) < self.typed_array_len(o) => Some(OwnProp::Data(
                Value::Empty,
                ENUMERABLE | WRITABLE | CONFIGURABLE,
            )),
            _ => None,
        }
    }

    pub(crate) fn typed_array_get(&mut self, o: ObjRef, i: usize) -> Value {
        let v = ta_get_index(self, o, i);
        self.root_if_native(v)
    }

    /// [[Set]] de array tipado: `None` para chaves não numéricas.
    pub(crate) fn typed_array_set(
        &mut self,
        o: ObjRef,
        key: Key,
        v: Value,
        receiver: Value,
    ) -> JsResult<Option<bool>> {
        let Key::Index(i) = key else {
            // String numérica que não é índice: nunca é um elemento válido.
            return Ok(self.ta_numeric_key(key).then_some(true));
        };
        if receiver.same_ref(Value::Object(o)) {
            let kind = match &self.heap.obj(o).kind {
                ObjKind::TypedArray(t) => t.kind,
                _ => return Ok(None),
            };
            let e = convert(self, kind, v)?;
            ta_put(self, o, i as usize, &e);
            return Ok(Some(true));
        }
        if (i as usize) >= self.typed_array_len(o) {
            return Ok(Some(true));
        }
        Ok(None)
    }

    /// [[DefineOwnProperty]] de array tipado: `None` para chaves não numéricas.
    pub(crate) fn typed_array_define(
        &mut self,
        o: ObjRef,
        key: Key,
        d: &PropDesc,
    ) -> JsResult<Option<bool>> {
        let Key::Index(i) = key else {
            return Ok(self.ta_numeric_key(key).then_some(false));
        };
        if (i as usize) >= self.typed_array_len(o) {
            return Ok(Some(false));
        }
        if d.configurable == Some(false)
            || d.enumerable == Some(false)
            || d.get.is_some()
            || d.set.is_some()
            || d.writable == Some(false)
        {
            return Ok(Some(false));
        }
        if let Some(v) = d.value {
            let kind = match &self.heap.obj(o).kind {
                ObjKind::TypedArray(t) => t.kind,
                _ => return Ok(None),
            };
            let e = convert(self, kind, v)?;
            ta_put(self, o, i as usize, &e);
        }
        Ok(Some(true))
    }
}

// ----------------------------------------------------------- ArrayBuffer

fn alloc_buffer(
    rt: &mut Runtime,
    proto: Option<ObjRef>,
    len: usize,
    max: Option<usize>,
    shared: bool,
) -> Result<ObjRef, Value> {
    if len > MAX_BUFFER || max.is_some_and(|m| m > MAX_BUFFER) {
        return Err(rt.range_error("Array buffer allocation failed"));
    }
    Ok(rt.alloc_obj(Object::new(
        proto,
        ObjKind::ArrayBuffer(Box::new(BufData {
            data: vec![0; len],
            detached: false,
            shared,
            max_len: max,
            ext: None,
        })),
    )))
}

fn buffer_ctor(rt: &mut Runtime, args: &[Value], shared: bool) -> NResult {
    let nt = rt.native_new_target;
    let name = if shared {
        "SharedArrayBuffer"
    } else {
        "ArrayBuffer"
    };
    if nt.is_undefined() {
        return Err(rt.type_error(&format!("Constructor {name} requires 'new'")));
    }
    let len = to_index(rt, arg(args, 0), "array buffer length")?;
    let mut max = None;
    let opts = arg(args, 1);
    if opts.is_object() {
        let mk = key(rt, "maxByteLength");
        let m = rt.get_prop(opts, mk)?;
        if !m.is_undefined() {
            let m = to_index(rt, m, "array buffer max length")?;
            if len > m {
                return Err(rt.range_error("Invalid array buffer max length"));
            }
            max = Some(m);
        }
    }
    let dp = if shared {
        rt.realm.shared_array_buffer_proto
    } else {
        rt.realm.array_buffer_proto
    };
    let proto = rt.proto_from_ctor(nt, dp)?;
    Ok(Value::Object(alloc_buffer(rt, proto, len, max, shared)?))
}

fn ab_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    buffer_ctor(rt, args, false)
}

fn sab_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    buffer_ctor(rt, args, true)
}

fn this_buffer(rt: &mut Runtime, this: Value, name: &str) -> Result<ObjRef, Value> {
    if let Value::Object(o) = this {
        if matches!(rt.heap.obj(o).kind, ObjKind::ArrayBuffer(_)) {
            return Ok(o);
        }
    }
    Err(rt.type_error(&format!(
        "Method ArrayBuffer.prototype.{name} called on incompatible receiver"
    )))
}

fn buf_data(rt: &Runtime, o: ObjRef) -> &BufData {
    match &rt.heap.obj(o).kind {
        ObjKind::ArrayBuffer(d) => d,
        _ => unreachable!("não é ArrayBuffer"),
    }
}

fn ab_is_view(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(match arg(args, 0) {
        Value::Object(o) => matches!(
            rt.heap.obj(o).kind,
            ObjKind::TypedArray(_) | ObjKind::DataView(_)
        ),
        _ => false,
    }))
}

fn ab_byte_length(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_buffer(rt, this, "byteLength")?;
    Ok(Value::Number(buf_len(rt, o).unwrap_or(0) as f64))
}

fn ab_max_byte_length(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_buffer(rt, this, "maxByteLength")?;
    let d = buf_data(rt, o);
    let n = if d.is_detached() {
        0
    } else {
        d.max_len.unwrap_or(d.byte_len())
    };
    Ok(Value::Number(n as f64))
}

fn ab_resizable(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_buffer(rt, this, "resizable")?;
    Ok(Value::Bool(buf_data(rt, o).max_len.is_some()))
}

fn ab_detached(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_buffer(rt, this, "detached")?;
    Ok(Value::Bool(buf_data(rt, o).is_detached()))
}

fn ab_slice(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_buffer(rt, this, "slice")?;
    let Some(len) = buf_len(rt, o) else {
        return Err(
            rt.type_error("Cannot perform ArrayBuffer.prototype.slice on a detached ArrayBuffer")
        );
    };
    let a = relative_index(rt, arg(args, 0), len, 0)?;
    let b = relative_index(rt, arg(args, 1), len, len)?;
    let n = b.saturating_sub(a);
    let (shared, proto) = {
        let d = buf_data(rt, o);
        (d.shared, rt.heap.obj(o).proto())
    };
    let nb = alloc_buffer(rt, proto, n, None, shared)?;
    if n > 0 {
        let bytes = buf_data(rt, o).copy_range(a, a + n).unwrap_or_default();
        if let ObjKind::ArrayBuffer(d) = &mut rt.heap.obj_mut(nb).kind {
            d.data.copy_from_slice(&bytes);
        }
    }
    Ok(Value::Object(nb))
}

fn ab_resize(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_buffer(rt, this, "resize")?;
    let n = to_index(rt, arg(args, 0), "length")?;
    let d = buf_data(rt, o);
    let Some(max) = d.max_len else {
        return Err(
            rt.type_error("Method ArrayBuffer.prototype.resize called on incompatible receiver")
        );
    };
    if d.is_detached() {
        return Err(rt.type_error("Cannot resize a detached ArrayBuffer"));
    }
    if n > max {
        return Err(rt.range_error("Invalid length parameter"));
    }
    if let ObjKind::ArrayBuffer(d) = &mut rt.heap.obj_mut(o).kind {
        if d.shared && n < d.data.len() {
            return Err(rt.range_error("Invalid length parameter"));
        }
        d.data.resize(n, 0);
    }
    Ok(Value::Undefined)
}

fn transfer(rt: &mut Runtime, this: Value, args: &[Value], keep_resizable: bool) -> NResult {
    let o = this_buffer(rt, this, "transfer")?;
    let Some(len) = buf_len(rt, o) else {
        return Err(rt.type_error("Cannot transfer a detached ArrayBuffer"));
    };
    let n = if arg(args, 0).is_undefined() {
        len
    } else {
        to_index(rt, arg(args, 0), "length")?
    };
    if buf_data(rt, o).ext.is_some() {
        return Err(rt.type_error("Cannot transfer a WebAssembly.Memory buffer"));
    }
    let max = if keep_resizable {
        buf_data(rt, o).max_len
    } else {
        None
    };
    let mut data = match &mut rt.heap.obj_mut(o).kind {
        ObjKind::ArrayBuffer(d) => {
            d.detached = true;
            std::mem::take(&mut d.data)
        }
        _ => unreachable!(),
    };
    data.resize(n, 0);
    let proto = rt.realm.array_buffer_proto;
    let nb = alloc_buffer(rt, proto, 0, max, false)?;
    if let ObjKind::ArrayBuffer(d) = &mut rt.heap.obj_mut(nb).kind {
        d.data = data;
    }
    Ok(Value::Object(nb))
}

fn ab_transfer(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    transfer(rt, this, args, true)
}

fn ab_transfer_fixed(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    transfer(rt, this, args, false)
}

/// Cópia de um ArrayBuffer (para `structuredClone`).
pub(crate) fn clone_buffer(rt: &mut Runtime, o: ObjRef) -> Result<ObjRef, Value> {
    let (data, max, shared) = {
        let d = buf_data(rt, o);
        if d.is_detached() {
            return Err(rt.type_error("Cannot clone a detached ArrayBuffer"));
        }
        let n = d.byte_len();
        (d.copy_range(0, n).unwrap_or_default(), d.max_len, d.shared)
    };
    let proto = if shared {
        rt.realm.shared_array_buffer_proto
    } else {
        rt.realm.array_buffer_proto
    };
    let nb = alloc_buffer(rt, proto, 0, max, shared)?;
    if let ObjKind::ArrayBuffer(d) = &mut rt.heap.obj_mut(nb).kind {
        d.data = data;
    }
    Ok(nb)
}

// ------------------------------------------------------- arrays tipados

fn new_typed(
    rt: &mut Runtime,
    proto: Option<ObjRef>,
    kind: TaKind,
    buffer: ObjRef,
    offset: usize,
    length: usize,
    tracking: bool,
) -> ObjRef {
    rt.alloc_obj(Object::new(
        proto,
        ObjKind::TypedArray(Box::new(TypedArrayData {
            buffer,
            kind,
            offset,
            length,
            tracking,
        })),
    ))
}

/// Array tipado novo (com buffer zerado) do tipo `kind`.
fn alloc_typed(
    rt: &mut Runtime,
    proto: Option<ObjRef>,
    kind: TaKind,
    len: usize,
) -> Result<ObjRef, Value> {
    let Some(bytes) = len.checked_mul(kind.size()) else {
        return Err(rt.range_error("Invalid typed array length"));
    };
    let bp = rt.realm.array_buffer_proto;
    let b = alloc_buffer(rt, bp, bytes, None, false)?;
    Ok(new_typed(rt, proto, kind, b, 0, len, false))
}

/// Cópia de um array tipado (para `structuredClone`).
pub(crate) fn clone_typed(rt: &mut Runtime, o: ObjRef) -> Result<ObjRef, Value> {
    let kind = ta_kind(rt, o).expect("typed array");
    let len = rt.typed_array_len(o);
    let proto = rt.heap.obj(o).proto();
    let n = alloc_typed(rt, proto, kind, len)?;
    copy_elements(rt, o, n, len);
    Ok(n)
}

fn ta_kind(rt: &Runtime, o: ObjRef) -> Option<TaKind> {
    match &rt.heap.obj(o).kind {
        ObjKind::TypedArray(t) => Some(t.kind),
        _ => None,
    }
}

fn this_ta(rt: &mut Runtime, this: Value, name: &str) -> Result<ObjRef, Value> {
    if let Value::Object(o) = this {
        if ta_kind(rt, o).is_some() {
            return Ok(o);
        }
    }
    Err(rt.type_error(&format!(
        "Method %TypedArray%.prototype.{name} called on incompatible receiver"
    )))
}

/// Bytes por vez nas cópias entre buffers.
const BLOCK: usize = 64 << 10;

/// Copia os bytes de `n` elementos, cada lado a partir do seu índice, se o
/// valor tem os mesmos bytes nos dois tipos. `false`: precisa converter (nada
/// foi copiado). Elemento a elemento, um corpo de 60 MB levava segundos.
fn copy_bytes(rt: &mut Runtime, src: (ObjRef, usize), dst: (ObjRef, usize), n: usize) -> bool {
    let (Some(s), Some(d)) = (view_parts(rt, src.0), view_parts(rt, dst.0)) else {
        return false;
    };
    let ((from, sk, soff, slen), (to, dk, doff, dlen)) = (s, d);
    let float = |k| matches!(k, TaKind::Float16 | TaKind::Float32 | TaKind::Float64);
    // Inteiros do mesmo tamanho dão a volta; o "clamped" corta os negativos.
    let same = sk == dk
        || (sk.size() == dk.size()
            && sk.is_big() == dk.is_big()
            && !float(sk)
            && !float(dk)
            && (sk, dk) != (TaKind::Int8, TaKind::Uint8Clamped));
    if !same {
        return false;
    }
    let size = sk.size();
    let n = n
        .min(slen.saturating_sub(src.1))
        .min(dlen.saturating_sub(dst.1))
        * size;
    // No mesmo buffer as faixas podem se cruzar: lê tudo antes.
    let mut block = vec![0u8; if from == to { n } else { n.min(BLOCK) }];
    let mut at = 0;
    while at < n {
        let part = (n - at).min(block.len());
        if let ObjKind::ArrayBuffer(b) = &rt.heap.obj(from).kind {
            b.read(soff + src.1 * size + at, &mut block[..part]);
        }
        if let ObjKind::ArrayBuffer(b) = &mut rt.heap.obj_mut(to).kind {
            b.write(doff + dst.1 * size + at, &block[..part]);
        }
        at += part;
    }
    true
}

/// Copia `n` elementos de `src` para `dst` (mesmo tipo: bytes; senão
/// converte valor a valor).
fn copy_elements(rt: &mut Runtime, src: ObjRef, dst: ObjRef, n: usize) {
    if copy_bytes(rt, (src, 0), (dst, 0), n) {
        return;
    }
    for i in 0..n {
        let v = ta_get_index(rt, src, i);
        let k = ta_kind(rt, dst).expect("typed array");
        let e = match v {
            Value::BigInt(b) => Elem::Big(rt.heap.big(b).clone()),
            Value::Number(x) => Elem::Num(x),
            _ => continue,
        };
        if k.is_big() != matches!(e, Elem::Big(_)) {
            continue;
        }
        ta_put(rt, dst, i, &e);
    }
}

fn ta_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let ki = match rt.callee_data() {
        Value::Number(n) => n as usize,
        _ => 0,
    };
    let kind = KINDS[ki];
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Err(rt.type_error(&format!("Constructor {} requires 'new'", NAMES[ki])));
    }
    let dp = rt.realm.typed_array_protos[ki];
    let proto = rt.proto_from_ctor(nt, dp)?;
    let a0 = arg(args, 0);
    let Value::Object(src) = a0 else {
        let len = to_index(rt, a0, "typed array length")?;
        return Ok(Value::Object(alloc_typed(rt, proto, kind, len)?));
    };
    let size = kind.size();
    if matches!(rt.heap.obj(src).kind, ObjKind::ArrayBuffer(_)) {
        let off = to_index(rt, arg(args, 1), "typed array offset")?;
        if off % size != 0 {
            return Err(rt.range_error(&format!(
                "start offset of {} should be a multiple of {size}",
                NAMES[ki]
            )));
        }
        let lv = arg(args, 2);
        let new_len = if lv.is_undefined() {
            None
        } else {
            Some(to_index(rt, lv, "typed array length")?)
        };
        let Some(bl) = buf_len(rt, src) else {
            return Err(rt.type_error("Cannot perform Construct on a detached ArrayBuffer"));
        };
        let resizable = buf_data(rt, src).max_len.is_some();
        return match new_len {
            None if resizable => {
                if off > bl {
                    return Err(rt.range_error(&format!(
                        "Start offset {off} is outside the bounds of the buffer"
                    )));
                }
                Ok(Value::Object(new_typed(rt, proto, kind, src, off, 0, true)))
            }
            None => {
                if bl % size != 0 {
                    return Err(rt.range_error(&format!(
                        "byte length of {} should be a multiple of {size}",
                        NAMES[ki]
                    )));
                }
                if off > bl {
                    return Err(rt.range_error(&format!(
                        "Start offset {off} is outside the bounds of the buffer"
                    )));
                }
                let n = (bl - off) / size;
                Ok(Value::Object(new_typed(
                    rt, proto, kind, src, off, n, false,
                )))
            }
            Some(n) => {
                if off + n * size > bl {
                    return Err(rt.range_error(&format!("Invalid typed array length: {n}")));
                }
                Ok(Value::Object(new_typed(
                    rt, proto, kind, src, off, n, false,
                )))
            }
        };
    }
    if let Some(sk) = ta_kind(rt, src) {
        if sk.is_big() != kind.is_big() {
            return Err(rt.type_error("Content type mismatch (BigInt vs Number)"));
        }
        let n = rt.typed_array_len(src);
        let t = alloc_typed(rt, proto, kind, n)?;
        copy_elements(rt, src, t, n);
        return Ok(Value::Object(t));
    }
    // Iterável ou array-like.
    let values = collect_source(rt, a0)?;
    let t = alloc_typed(rt, proto, kind, values.len())?;
    for (i, v) in values.into_iter().enumerate() {
        let e = convert(rt, kind, v)?;
        ta_put(rt, t, i, &e);
    }
    Ok(Value::Object(t))
}

/// Valores de um iterável (ou array-like, se não tiver `@@iterator`).
fn collect_source(rt: &mut Runtime, v: Value) -> Result<Vec<Value>, Value> {
    if let Value::Object(o) = v {
        if rt.is_plain_array(v) {
            return Ok(rt.heap.obj(o).elements().to_vec_filled());
        }
    }
    let ik = Key::Sym(rt.syms.iterator);
    let m = rt.get_prop(v, ik)?;
    if !m.is_nullish() {
        return rt.iterate_to_vec(v);
    }
    let n = super::length_of(rt, v)?;
    let mut out = Vec::with_capacity(n.min(1 << 20));
    for i in 0..n {
        out.push(super::get_index(rt, v, i)?);
    }
    Ok(out)
}

/// TypedArrayCreate(C, [len]) com validação.
fn create_from_ctor(rt: &mut Runtime, c: Value, len: usize) -> Result<ObjRef, Value> {
    let r = rt.construct_with(c, &[Value::Number(len as f64)], c)?;
    let Value::Object(o) = r else {
        return Err(rt.type_error("result is not a typed array"));
    };
    if ta_kind(rt, o).is_none() {
        return Err(rt.type_error("result is not a typed array"));
    }
    if rt.typed_array_len(o) < len {
        return Err(
            rt.type_error("Derived TypedArray constructor created an array which was too small")
        );
    }
    Ok(o)
}

/// TypedArraySpeciesCreate(exemplar, [len]).
fn species_create(rt: &mut Runtime, ex: ObjRef, len: usize) -> Result<ObjRef, Value> {
    let kind = ta_kind(rt, ex).expect("typed array");
    let ki = kind_index(kind);
    let proto = rt.realm.typed_array_protos[ki];
    // Caminho rápido: sem subclasse nem `constructor` próprio.
    let ck = rt.atoms.constructor;
    if rt.heap.obj(ex).proto() == proto && rt.heap.find_own(ex, ck).is_none() {
        if let Some(p) = proto {
            if let Some(Value::Object(c)) = crate::vm::props::get_data_quiet(rt, p, ck) {
                if rt.heap.obj(c).proto() == rt.realm.typed_array_ctor {
                    let sk = Key::Sym(rt.syms.species);
                    let s = rt.get_prop(Value::Object(c), sk)?;
                    if s.same_ref(Value::Object(c)) {
                        return alloc_typed(rt, proto, kind, len);
                    }
                }
            }
        }
    }
    let default = proto
        .and_then(|p| crate::vm::props::get_data_quiet(rt, p, ck))
        .unwrap_or(Value::Undefined);
    let c = super::species_constructor(rt, Value::Object(ex), default)?;
    let r = create_from_ctor(rt, c, len)?;
    if ta_kind(rt, r).is_some_and(|k| k.is_big() != kind.is_big()) {
        return Err(rt.type_error("Content type mismatch (BigInt vs Number)"));
    }
    Ok(r)
}

fn ta_from(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !rt.is_constructor(this) {
        return Err(rt.type_error("TypedArray.from: this is not a constructor"));
    }
    let f = arg(args, 1);
    if !f.is_undefined() {
        require_callable(rt, f)?;
    }
    let values = collect_source(rt, arg(args, 0))?;
    let t = create_from_ctor(rt, this, values.len())?;
    let this_arg = arg(args, 2);
    for (i, v) in values.into_iter().enumerate() {
        let v = if f.is_undefined() {
            v
        } else {
            rt.call_function(f, this_arg, &[v, Value::Number(i as f64)])?
        };
        rt.set_prop(Value::Object(t), Key::Index(i as u32), v, true)?;
    }
    Ok(Value::Object(t))
}

fn ta_of(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !rt.is_constructor(this) {
        return Err(rt.type_error("TypedArray.of: this is not a constructor"));
    }
    let t = create_from_ctor(rt, this, args.len())?;
    for (i, &v) in args.iter().enumerate() {
        rt.set_prop(Value::Object(t), Key::Index(i as u32), v, true)?;
    }
    Ok(Value::Object(t))
}

fn ta_buffer(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_ta(rt, this, "buffer")?;
    match &rt.heap.obj(o).kind {
        ObjKind::TypedArray(t) => Ok(Value::Object(t.buffer)),
        _ => Ok(Value::Undefined),
    }
}

fn ta_byte_length(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_ta(rt, this, "byteLength")?;
    let (_, k, _, len) = view_parts(rt, o).expect("typed array");
    Ok(Value::Number((len * k.size()) as f64))
}

fn ta_byte_offset(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_ta(rt, this, "byteOffset")?;
    let (b, _, off, _) = view_parts(rt, o).expect("typed array");
    Ok(Value::Number(if buf_len(rt, b).is_some() {
        off as f64
    } else {
        0.0
    }))
}

fn ta_length(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_ta(rt, this, "length")?;
    Ok(Value::Number(rt.typed_array_len(o) as f64))
}

fn ta_tag(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    if let Value::Object(o) = this {
        if let Some(k) = ta_kind(rt, o) {
            return Ok(rt.str_value(NAMES[kind_index(k)]));
        }
    }
    Ok(Value::Undefined)
}

fn ta_set(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let t = this_ta(rt, this, "set")?;
    let off = rt.to_integer(arg(args, 1))?;
    if off < 0.0 {
        return Err(rt.range_error("offset is out of bounds"));
    }
    let off = off as usize;
    let len = rt.typed_array_len(t);
    let kind = ta_kind(rt, t).expect("typed array");
    let src = arg(args, 0);
    if let Value::Object(so) = src {
        if let Some(sk) = ta_kind(rt, so) {
            if sk.is_big() != kind.is_big() {
                return Err(rt.type_error("Content type mismatch (BigInt vs Number)"));
            }
            let n = rt.typed_array_len(so);
            if n + off > len {
                return Err(rt.range_error("offset is out of bounds"));
            }
            if copy_bytes(rt, (so, 0), (t, off), n) {
                return Ok(Value::Undefined);
            }
            // Lê tudo antes (fonte e destino podem dividir o buffer).
            let vals: Vec<Value> = (0..n).map(|i| ta_get_index(rt, so, i)).collect();
            for (i, v) in vals.into_iter().enumerate() {
                let e = match v {
                    Value::BigInt(b) => Elem::Big(rt.heap.big(b).clone()),
                    Value::Number(x) => Elem::Num(x),
                    _ => continue,
                };
                ta_put(rt, t, off + i, &e);
            }
            return Ok(Value::Undefined);
        }
    }
    let so = rt.to_object(src)?;
    let n = super::length_of(rt, Value::Object(so))?;
    if n + off > len {
        return Err(rt.range_error("offset is out of bounds"));
    }
    for i in 0..n {
        let v = super::get_index(rt, Value::Object(so), i)?;
        let e = convert(rt, kind, v)?;
        ta_put(rt, t, off + i, &e);
    }
    Ok(Value::Undefined)
}

fn ta_subarray(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let t = this_ta(rt, this, "subarray")?;
    let (buf, kind, off, len) = view_parts(rt, t).expect("typed array");
    let a = relative_index(rt, arg(args, 0), len, 0)?;
    let b = relative_index(rt, arg(args, 1), len, len)?;
    let n = b.saturating_sub(a);
    let ki = kind_index(kind);
    let proto = rt.realm.typed_array_protos[ki];
    let ck = rt.atoms.constructor;
    let default = proto
        .and_then(|p| crate::vm::props::get_data_quiet(rt, p, ck))
        .unwrap_or(Value::Undefined);
    let c = super::species_constructor(rt, this, default)?;
    let begin = off + a * kind.size();
    if c.same_ref(default) {
        return Ok(Value::Object(new_typed(
            rt, proto, kind, buf, begin, n, false,
        )));
    }
    rt.construct_with(
        c,
        &[
            Value::Object(buf),
            Value::Number(begin as f64),
            Value::Number(n as f64),
        ],
        c,
    )
}

fn ta_slice(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let t = this_ta(rt, this, "slice")?;
    let len = rt.typed_array_len(t);
    let a = relative_index(rt, arg(args, 0), len, 0)?;
    let b = relative_index(rt, arg(args, 1), len, len)?;
    let n = b.saturating_sub(a);
    let r = species_create(rt, t, n)?;
    if ta_kind(rt, r) == ta_kind(rt, t) && copy_bytes(rt, (t, a), (r, 0), n) {
        return Ok(Value::Object(r));
    }
    let vals: Vec<Value> = (a..a + n).map(|i| ta_get_index(rt, t, i)).collect();
    for (i, v) in vals.into_iter().enumerate() {
        rt.set_prop(Value::Object(r), Key::Index(i as u32), v, true)?;
    }
    Ok(Value::Object(r))
}

fn ta_map(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let t = this_ta(rt, this, "map")?;
    let f = require_callable(rt, arg(args, 0))?;
    let len = rt.typed_array_len(t);
    let r = species_create(rt, t, len)?;
    for i in 0..len {
        let v = ta_get_index(rt, t, i);
        let m = rt.call_function(f, arg(args, 1), &[v, Value::Number(i as f64), this])?;
        rt.set_prop(Value::Object(r), Key::Index(i as u32), m, true)?;
    }
    Ok(Value::Object(r))
}

fn ta_filter(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let t = this_ta(rt, this, "filter")?;
    let f = require_callable(rt, arg(args, 0))?;
    let len = rt.typed_array_len(t);
    let mut kept = Vec::new();
    for i in 0..len {
        let v = ta_get_index(rt, t, i);
        let keep = rt.call_function(f, arg(args, 1), &[v, Value::Number(i as f64), this])?;
        if rt.to_boolean(keep) {
            kept.push(v);
        }
    }
    let r = species_create(rt, t, kept.len())?;
    for (i, v) in kept.into_iter().enumerate() {
        rt.set_prop(Value::Object(r), Key::Index(i as u32), v, true)?;
    }
    Ok(Value::Object(r))
}

fn ta_fill(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let t = this_ta(rt, this, "fill")?;
    let kind = ta_kind(rt, t).expect("typed array");
    let e = convert(rt, kind, arg(args, 0))?;
    let len = rt.typed_array_len(t);
    let a = relative_index(rt, arg(args, 1), len, 0)?;
    let b = relative_index(rt, arg(args, 2), len, len)?;
    let Some((buf, _, off, len)) = view_parts(rt, t) else {
        return Ok(this);
    };
    let size = kind.size();
    let mut one = [0u8; 8];
    encode(kind, &e, &mut one);
    let (mut at, end) = (off + a * size, off + b.min(len) * size);
    let block = one[..size].repeat(end.saturating_sub(at).min(BLOCK) / size);
    if let ObjKind::ArrayBuffer(d) = &mut rt.heap.obj_mut(buf).kind {
        while at < end {
            let part = (end - at).min(block.len());
            d.write(at, &block[..part]);
            at += part;
        }
    }
    Ok(this)
}

fn sorted_values(rt: &mut Runtime, t: ObjRef, cmp: Value) -> Result<Vec<Value>, Value> {
    let len = rt.typed_array_len(t);
    let mut vals: Vec<Value> = (0..len).map(|i| ta_get_index(rt, t, i)).collect();
    if cmp.is_undefined() {
        let mut nums: Vec<(f64, Value)> = Vec::with_capacity(vals.len());
        let mut bigs: Vec<(BigInt, Value)> = Vec::new();
        for v in &vals {
            match *v {
                Value::Number(n) => nums.push((n, *v)),
                Value::BigInt(b) => bigs.push((rt.heap.big(b).clone(), *v)),
                _ => {}
            }
        }
        if !bigs.is_empty() {
            bigs.sort_by(|a, b| a.0.cmp(&b.0));
            return Ok(bigs.into_iter().map(|x| x.1).collect());
        }
        nums.sort_by(|a, b| {
            let (x, y) = (a.0, b.0);
            match (x.is_nan(), y.is_nan()) {
                (true, true) => std::cmp::Ordering::Equal,
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                _ if x == 0.0 && y == 0.0 => y.is_sign_negative().cmp(&x.is_sign_negative()),
                _ => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
            }
        });
        return Ok(nums.into_iter().map(|x| x.1).collect());
    }
    // Comparador do usuário: merge sort estável (o comparador pode lançar).
    let mut err = None;
    let mut tmp = vals.clone();
    merge_sort(rt, &mut vals, &mut tmp, cmp, &mut err);
    if let Some(e) = err {
        return Err(e);
    }
    Ok(vals)
}

fn merge_sort(
    rt: &mut Runtime,
    v: &mut [Value],
    tmp: &mut [Value],
    cmp: Value,
    err: &mut Option<Value>,
) {
    let n = v.len();
    if n <= 1 || err.is_some() {
        return;
    }
    let mid = n / 2;
    {
        let (l, r) = v.split_at_mut(mid);
        let (tl, tr) = tmp.split_at_mut(mid);
        merge_sort(rt, l, tl, cmp, err);
        merge_sort(rt, r, tr, cmp, err);
    }
    let (mut i, mut j, mut k) = (0, mid, 0);
    while i < mid && j < n {
        let take_right = if err.is_some() {
            false
        } else {
            match rt.call_function(cmp, Value::Undefined, &[v[j], v[i]]) {
                Ok(r) => match rt.to_number(r) {
                    Ok(x) => x < 0.0,
                    Err(e) => {
                        *err = Some(e);
                        false
                    }
                },
                Err(e) => {
                    *err = Some(e);
                    false
                }
            }
        };
        if take_right {
            tmp[k] = v[j];
            j += 1;
        } else {
            tmp[k] = v[i];
            i += 1;
        }
        k += 1;
    }
    while i < mid {
        tmp[k] = v[i];
        i += 1;
        k += 1;
    }
    while j < n {
        tmp[k] = v[j];
        j += 1;
        k += 1;
    }
    v.copy_from_slice(&tmp[..n]);
}

fn ta_sort(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cmp = arg(args, 0);
    if !cmp.is_undefined() {
        require_callable(rt, cmp)?;
    }
    let t = this_ta(rt, this, "sort")?;
    let vals = sorted_values(rt, t, cmp)?;
    write_values(rt, t, &vals);
    Ok(this)
}

fn write_values(rt: &mut Runtime, t: ObjRef, vals: &[Value]) {
    for (i, v) in vals.iter().enumerate() {
        let e = match *v {
            Value::BigInt(b) => Elem::Big(rt.heap.big(b).clone()),
            Value::Number(x) => Elem::Num(x),
            _ => continue,
        };
        ta_put(rt, t, i, &e);
    }
}

fn same_kind_copy(rt: &mut Runtime, t: ObjRef) -> Result<ObjRef, Value> {
    let kind = ta_kind(rt, t).expect("typed array");
    let proto = rt.realm.typed_array_protos[kind_index(kind)];
    let len = rt.typed_array_len(t);
    alloc_typed(rt, proto, kind, len)
}

fn ta_to_sorted(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cmp = arg(args, 0);
    if !cmp.is_undefined() {
        require_callable(rt, cmp)?;
    }
    let t = this_ta(rt, this, "toSorted")?;
    let vals = sorted_values(rt, t, cmp)?;
    let r = same_kind_copy(rt, t)?;
    write_values(rt, r, &vals);
    Ok(Value::Object(r))
}

fn ta_to_reversed(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let t = this_ta(rt, this, "toReversed")?;
    let len = rt.typed_array_len(t);
    let mut vals: Vec<Value> = (0..len).map(|i| ta_get_index(rt, t, i)).collect();
    vals.reverse();
    let r = same_kind_copy(rt, t)?;
    write_values(rt, r, &vals);
    Ok(Value::Object(r))
}

fn ta_with(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let t = this_ta(rt, this, "with")?;
    let len = rt.typed_array_len(t);
    let rel = rt.to_integer(arg(args, 0))?;
    let idx = if rel < 0.0 { len as f64 + rel } else { rel };
    let kind = ta_kind(rt, t).expect("typed array");
    let e = convert(rt, kind, arg(args, 1))?;
    if idx < 0.0 || idx >= rt.typed_array_len(t) as f64 {
        return Err(rt.range_error("Invalid typed array index"));
    }
    let r = same_kind_copy(rt, t)?;
    copy_elements(rt, t, r, len);
    ta_put(rt, r, idx as usize, &e);
    Ok(Value::Object(r))
}

fn ta_iter(rt: &mut Runtime, this: Value, kind: IterKind, name: &str) -> NResult {
    this_ta(rt, this, name)?;
    Ok(rt.new_array_iter(this, kind))
}

fn ta_keys(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    ta_iter(rt, this, IterKind::Keys, "keys")
}

fn ta_values(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    ta_iter(rt, this, IterKind::Values, "values")
}

fn ta_entries(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    ta_iter(rt, this, IterKind::Entries, "entries")
}

// -------------------------------------------------------------- DataView

fn dv_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        return Err(rt.type_error("Constructor DataView requires 'new'"));
    }
    let b = match arg(args, 0) {
        Value::Object(o) if matches!(rt.heap.obj(o).kind, ObjKind::ArrayBuffer(_)) => o,
        _ => {
            return Err(
                rt.type_error("First argument to DataView constructor must be an ArrayBuffer")
            )
        }
    };
    let off = to_index(rt, arg(args, 1), "DataView offset")?;
    let Some(bl) = buf_len(rt, b) else {
        return Err(rt.type_error("Cannot perform DataView constructor on a detached ArrayBuffer"));
    };
    if off > bl {
        return Err(rt.range_error(&format!(
            "Start offset {off} is outside the bounds of the buffer"
        )));
    }
    let lv = arg(args, 2);
    let resizable = buf_data(rt, b).max_len.is_some();
    let (len, tracking) = if lv.is_undefined() {
        (bl - off, resizable)
    } else {
        let l = to_index(rt, lv, "DataView length")?;
        if off + l > bl {
            return Err(rt.range_error(&format!("Invalid DataView length {l}")));
        }
        (l, false)
    };
    let dp = rt.realm.data_view_proto;
    let proto = rt.proto_from_ctor(nt, dp)?;
    let o = rt.alloc_obj(Object::new(
        proto,
        ObjKind::DataView(Box::new(TypedArrayData {
            buffer: b,
            kind: TaKind::Uint8,
            offset: off,
            length: len,
            tracking,
        })),
    ));
    Ok(Value::Object(o))
}

fn this_dv(rt: &mut Runtime, this: Value) -> Result<ObjRef, Value> {
    if let Value::Object(o) = this {
        if matches!(rt.heap.obj(o).kind, ObjKind::DataView(_)) {
            return Ok(o);
        }
    }
    Err(rt.type_error("Receiver is not a DataView"))
}

fn dv_buffer(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_dv(rt, this)?;
    let (b, _, _, _) = view_parts(rt, o).expect("dataview");
    Ok(Value::Object(b))
}

fn dv_byte_length(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_dv(rt, this)?;
    let (b, _, _, len) = view_parts(rt, o).expect("dataview");
    if buf_len(rt, b).is_none() {
        return Err(
            rt.type_error("Cannot perform DataView.prototype.byteLength on a detached ArrayBuffer")
        );
    }
    Ok(Value::Number(len as f64))
}

fn dv_byte_offset(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = this_dv(rt, this)?;
    let (_, _, off, _) = view_parts(rt, o).expect("dataview");
    Ok(Value::Number(off as f64))
}

/// Posição em bytes no buffer para `size` bytes no índice pedido.
fn dv_pos(rt: &mut Runtime, o: ObjRef, idx: Value, size: usize) -> Result<(ObjRef, usize), Value> {
    let i = to_index(rt, idx, "DataView index")?;
    let (b, _, off, len) = view_parts(rt, o).expect("dataview");
    if buf_len(rt, b).is_none() {
        return Err(rt.type_error("Cannot perform DataView operation on a detached ArrayBuffer"));
    }
    if i + size > len {
        return Err(rt.range_error("Offset is outside the bounds of the DataView"));
    }
    Ok((b, off + i))
}

fn dv_get(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let ki = match rt.callee_data() {
        Value::Number(n) => n as usize,
        _ => 0,
    };
    let kind = KINDS[ki];
    let o = this_dv(rt, this)?;
    let size = kind.size();
    let (b, at) = dv_pos(rt, o, arg(args, 0), size)?;
    let little = rt.to_boolean(arg(args, 1));
    let mut tmp = buf_data(rt, b)
        .copy_range(at, at + size)
        .unwrap_or_else(|| vec![0; size]);
    if !little {
        tmp.reverse();
    }
    Ok(decode(rt, kind, &tmp))
}

fn dv_set(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let ki = match rt.callee_data() {
        Value::Number(n) => n as usize,
        _ => 0,
    };
    let kind = KINDS[ki];
    let o = this_dv(rt, this)?;
    let size = kind.size();
    let idx = arg(args, 0);
    let e = convert(rt, kind, arg(args, 1))?;
    let little = rt.to_boolean(arg(args, 2));
    let (b, at) = dv_pos(rt, o, idx, size)?;
    let mut tmp = [0u8; 8];
    encode(kind, &e, &mut tmp);
    let bytes = &mut tmp[..size];
    if !little {
        bytes.reverse();
    }
    if let ObjKind::ArrayBuffer(d) = &mut rt.heap.obj_mut(b).kind {
        d.write(at, bytes);
    }
    Ok(Value::Undefined)
}

// ------------------------------------------------- acesso do embutidor

/// Cópia dos bytes vistos por um `ArrayBuffer`, array tipado ou
/// `DataView` (`None` para outros valores ou buffer desligado). Lê direto
/// da memória do buffer: o embutidor usa isto para corpos grandes (MSE,
/// `fetch`), em que ler índice a índice seria lento demais.
pub(crate) fn view_bytes(rt: &Runtime, v: Value) -> Option<Vec<u8>> {
    let o = v.as_object()?;
    match &rt.heap.obj(o).kind {
        ObjKind::ArrayBuffer(d) => (!d.is_detached()).then(|| d.copy_range(0, d.byte_len()))?,
        ObjKind::TypedArray(_) | ObjKind::DataView(_) => {
            let (b, k, off, len) = view_parts(rt, o)?;
            let d = buf_data(rt, b);
            if d.is_detached() {
                return None;
            }
            let bytes = match &rt.heap.obj(o).kind {
                ObjKind::DataView(_) => len,
                _ => len * k.size(),
            };
            d.copy_range(off, off + bytes)
        }
        _ => None,
    }
}

/// `Uint8Array` novo com uma cópia de `bytes`.
pub(crate) fn uint8_array_from(rt: &mut Runtime, bytes: Vec<u8>) -> Result<Value, Value> {
    let bp = rt.realm.array_buffer_proto;
    let len = bytes.len();
    if len > MAX_BUFFER {
        return Err(rt.range_error("Array buffer allocation failed"));
    }
    // Nasce com os bytes: o coletor conta o tamanho ao alocar.
    let b = rt.alloc_obj(Object::new(
        bp,
        ObjKind::ArrayBuffer(Box::new(BufData {
            data: bytes,
            detached: false,
            shared: false,
            max_len: None,
            ext: None,
        })),
    ));
    let i = NAMES.iter().position(|n| *n == "Uint8Array").unwrap_or(1);
    let proto = rt.realm.typed_array_protos[i];
    Ok(Value::Object(new_typed(
        rt,
        proto,
        TaKind::Uint8,
        b,
        0,
        len,
        false,
    )))
}
