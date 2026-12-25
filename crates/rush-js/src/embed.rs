//! Ajudas para o embutidor (o navegador, em `rush-webapi`): definir
//! acessores e construtores nativos, mexer em protótipos e consultar
//! objetos. São funções livres (não métodos do `Runtime`) para não colidir
//! com a API principal.

use crate::heap::{NativeFn, ObjKind, Object, CONFIGURABLE, ENUMERABLE, HIDDEN, WRITABLE};
use crate::value::{Key, Value};
use crate::vm::Runtime;

pub use crate::heap::ExoticOps;

fn key(rt: &mut Runtime, name: &str) -> Key {
    rt.heap.key_from_rust(name)
}

/// Define um acessor nativo (`get`/`set`), enumerável e configurável, como
/// os atributos WebIDL nos protótipos.
/// Agora no fuso da pessoa (o mesmo do `Date`), em ms contados como se fosse
/// UTC.
pub fn local_now(rt: &mut Runtime) -> f64 {
    crate::builtins::intl::local_now(rt)
}

pub fn define_accessor(
    rt: &mut Runtime,
    obj: Value,
    name: &str,
    get: Option<NativeFn>,
    set: Option<NativeFn>,
) {
    let Value::Object(o) = obj else { return };
    let g = get.map(|f| {
        Value::Object(rt.make_native(&format!("get {name}"), f, 0, false, Value::Undefined))
    });
    let s = set.map(|f| {
        Value::Object(rt.make_native(&format!("set {name}"), f, 1, false, Value::Undefined))
    });
    let k = key(rt, name);
    rt.define_accessor(o, k, g, s, ENUMERABLE | CONFIGURABLE);
}

/// Função nativa `name` que sempre devolve `v`: o `get` de um atributo fixo
/// (`window.document`). A leitura pelo nome global não chega a chamá-la.
pub fn constant_function(rt: &mut Runtime, name: &str, v: Value) -> Value {
    Value::Object(rt.make_native(name, constant, 0, false, v))
}

pub(crate) fn constant(rt: &mut Runtime, _: Value, _: &[Value]) -> Result<Value, Value> {
    Ok(rt.callee_data())
}

/// Como [`define_accessor`], com um dado associado às duas funções (lido
/// por `Runtime::callee_data`): um acessor genérico serve a várias
/// propriedades (atributos refletidos, propriedades CSS).
pub fn define_accessor_data(
    rt: &mut Runtime,
    obj: Value,
    name: &str,
    get: NativeFn,
    set: Option<NativeFn>,
    data: Value,
) {
    let Value::Object(o) = obj else { return };
    let g = Value::Object(rt.make_native(&format!("get {name}"), get, 0, false, data));
    let s = set.map(|f| Value::Object(rt.make_native(&format!("set {name}"), f, 1, false, data)));
    let k = key(rt, name);
    rt.define_accessor(o, k, Some(g), s, ENUMERABLE | CONFIGURABLE);
}

/// Define um acessor com funções já criadas (JS ou nativas).
pub fn define_accessor_values(rt: &mut Runtime, obj: Value, name: &str, get: Value, set: Value) {
    let Value::Object(o) = obj else { return };
    let k = key(rt, name);
    let g = (!get.is_undefined()).then_some(get);
    let s = (!set.is_undefined()).then_some(set);
    rt.define_accessor(o, k, g, s, ENUMERABLE | CONFIGURABLE);
}

/// Propriedade de dados gravável e configurável (enumerável ou não).
pub fn define_value(rt: &mut Runtime, obj: Value, name: &str, v: Value, enumerable: bool) {
    let Value::Object(o) = obj else { return };
    let k = key(rt, name);
    let attrs = if enumerable {
        WRITABLE | ENUMERABLE | CONFIGURABLE
    } else {
        HIDDEN
    };
    rt.define_data(o, k, v, attrs);
}

/// Constante (não gravável, não enumerável, não configurável).
pub fn define_const(rt: &mut Runtime, obj: Value, name: &str, v: Value) {
    let Value::Object(o) = obj else { return };
    let k = key(rt, name);
    rt.define_data(o, k, v, ENUMERABLE);
}

/// Fixa o tamanho e os elementos do array `obj` (atribuir a eles não muda nada).
pub fn lock_length(rt: &mut Runtime, obj: Value) {
    let Value::Object(o) = obj else { return };
    rt.heap.obj_mut(o).set_elems_frozen(true);
}

/// Cria um construtor nativo ligado a `proto` (`prototype`/`constructor`).
/// A função recebe `this = undefined` quando chamada com `new` e devolve o
/// objeto criado; [`new_target`] dá o `new.target`.
pub fn new_constructor(rt: &mut Runtime, name: &str, f: NativeFn, len: u32, proto: Value) -> Value {
    let c = rt.make_native(name, f, len, true, Value::Undefined);
    if let Value::Object(p) = proto {
        let pk = rt.atoms.prototype;
        rt.define_data(c, pk, proto, 0);
        let ck = rt.atoms.constructor;
        rt.define_data(p, ck, Value::Object(c), HIDDEN);
    }
    Value::Object(c)
}

/// `new.target` da chamada nativa em curso (`undefined` fora de `new`).
pub fn new_target(rt: &Runtime) -> Value {
    rt.native_new_target
}

/// Troca o `[[Prototype]]` de um objeto.
pub fn set_prototype(rt: &mut Runtime, obj: Value, proto: Value) {
    if let Value::Object(o) = obj {
        rt.heap.obj_mut(o).set_proto(proto.as_object());
    }
}

pub fn get_prototype(rt: &Runtime, obj: Value) -> Value {
    match obj {
        Value::Object(o) => rt.heap.obj(o).proto().map_or(Value::Null, Value::Object),
        _ => Value::Null,
    }
}

/// Objeto comum com o protótipo dado (`Object.create(proto)`).
pub fn new_object_with_proto(rt: &mut Runtime, proto: Value) -> Value {
    Value::Object(rt.alloc_obj(Object::new(proto.as_object(), ObjKind::Ordinary)))
}

pub fn is_callable(rt: &Runtime, v: Value) -> bool {
    rt.is_callable(v)
}

pub fn is_array(rt: &Runtime, v: Value) -> bool {
    matches!(v, Value::Object(o) if rt.heap.obj(o).is_array())
}

/// `true` se `v` é um objeto de erro (`Error` e derivados).
pub fn is_error(rt: &Runtime, v: Value) -> bool {
    matches!(v, Value::Object(o) if matches!(rt.heap.obj(o).kind, ObjKind::Error))
}

/// Elementos de um array denso (buracos viram `undefined`). Para outros
/// objetos, lê `length` e os índices.
pub fn array_values(rt: &mut Runtime, v: Value) -> Vec<Value> {
    if let Value::Object(o) = v {
        let ob = rt.heap.obj(o);
        if ob.is_array() {
            return ob.elements().to_vec_filled();
        }
        let Ok(n) = crate::builtins::length_of(rt, v) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(n.min(1 << 16));
        for i in 0..n.min(1 << 20) {
            out.push(crate::builtins::get_index(rt, v, i).unwrap_or_default());
        }
        return out;
    }
    Vec::new()
}

/// Chaves próprias enumeráveis do tipo string (`Object.keys`).
pub fn own_keys(rt: &mut Runtime, v: Value) -> Vec<String> {
    let Value::Object(o) = v else {
        return Vec::new();
    };
    let keys = rt.own_enum_string_keys(o);
    keys.into_iter().map(|k| rt.key_display(k)).collect()
}

/// Apaga uma propriedade própria.
pub fn delete(rt: &mut Runtime, obj: Value, name: &str) -> bool {
    let Value::Object(o) = obj else { return false };
    let k = key(rt, name);
    rt.delete_prop(o, k)
}

/// `name in obj`.
pub fn has_property(rt: &mut Runtime, obj: Value, name: &str) -> bool {
    let Value::Object(o) = obj else { return false };
    let k = key(rt, name);
    rt.has_property(o, k)
}

/// O objeto de índice `index` ainda existe no heap (depois de um
/// `Runtime::gc`, um objeto inalcançável some). Serve para referências
/// fracas do embutidor: guardar só o índice, coletar, e perguntar.
pub fn object_alive(rt: &Runtime, index: u32) -> bool {
    rt.heap
        .objects
        .items
        .get(index as usize)
        .is_some_and(Option::is_some)
        // Morto numa coleta automática e ainda não destruído (varredura
        // preguiçosa): não existe mais.
        && !rt.heap.objects.is_pending(index)
}

/// Há código JS na pilha (a nativa atual foi chamada de dentro do JS). O
/// ponto de verificação de microtarefas do HTML só roda com a pilha vazia.
pub fn js_running(rt: &Runtime) -> bool {
    !rt.frames.is_empty()
}

/// Índice do objeto (identidade estável enquanto vivo).
pub fn object_index(v: Value) -> Option<u32> {
    v.as_object().map(|o| o.index())
}

/// Reconstrói o valor de um objeto a partir do índice (só para objetos que
/// [`object_alive`] confirmou).
pub fn object_from_index(rt: &Runtime, index: u32) -> Option<Value> {
    object_alive(rt, index).then_some(Value::Object(crate::value::ObjRef(index)))
}

/// Texto UTF-16 cru de uma string JS (sem perder surrogates isolados).
pub fn string_units(rt: &Runtime, v: Value) -> Option<Vec<u16>> {
    match v {
        Value::String(s) => Some(rt.heap.str(s).to_units()),
        _ => None,
    }
}

/// Cria uma string JS a partir de unidades UTF-16.
pub fn string_from_units(rt: &mut Runtime, u: Vec<u16>) -> Value {
    rt.units_value(u)
}

/// Bytes de um `ArrayBuffer`, array tipado ou `DataView` (cópia direta da
/// memória do buffer; `None` para outros valores).
pub fn buffer_bytes(rt: &Runtime, v: Value) -> Option<Vec<u8>> {
    crate::builtins::typed::view_bytes(rt, v)
}

/// Cria um `Uint8Array` com uma cópia de `bytes`.
pub fn new_uint8_array(rt: &mut Runtime, bytes: &[u8]) -> Result<Value, Value> {
    uint8_array_from(rt, bytes.to_vec())
}

/// [`new_uint8_array`] que fica com os bytes, sem copiar.
pub fn uint8_array_from(rt: &mut Runtime, bytes: Vec<u8>) -> Result<Value, Value> {
    crate::builtins::typed::uint8_array_from(rt, bytes)
}

// ------------------------------------------------- WebAssembly

/// `ArrayBuffer` sobre memória de fora do heap (a memória linear do
/// WebAssembly). O tamanho é o de agora; se o dono mudar o tamanho do
/// vetor, o buffer passa a se comportar como desligado.
pub fn new_external_array_buffer(
    rt: &mut Runtime,
    mem: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
) -> Value {
    let len = mem.borrow().len();
    let proto = rt.realm.array_buffer_proto;
    let data = crate::heap::BufData {
        data: Vec::new(),
        detached: false,
        shared: false,
        max_len: None,
        ext: Some(Box::new(crate::heap::ExtBuf { mem, len })),
    };
    Value::Object(rt.alloc_obj(Object::new(proto, ObjKind::ArrayBuffer(Box::new(data)))))
}

/// Desliga um `ArrayBuffer` (o `Memory.prototype.grow` faz isso com o
/// buffer antigo). Devolve falso se não for um `ArrayBuffer`.
pub fn detach_array_buffer(rt: &mut Runtime, v: Value) -> bool {
    let Value::Object(o) = v else { return false };
    match &mut rt.heap.obj_mut(o).kind {
        ObjKind::ArrayBuffer(d) => {
            d.detached = true;
            d.data = Vec::new();
            d.ext = None;
            true
        }
        _ => false,
    }
}

/// O valor é um `ArrayBuffer` sobre esta memória externa e ainda vale
/// (não foi desligado nem ficou com o tamanho velho).
pub fn external_buffer_is(
    rt: &Runtime,
    v: Value,
    mem: &std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
) -> bool {
    let Value::Object(o) = v else { return false };
    match &rt.heap.obj(o).kind {
        ObjKind::ArrayBuffer(d) => {
            !d.is_detached()
                && d.ext
                    .as_ref()
                    .is_some_and(|e| std::rc::Rc::ptr_eq(&e.mem, mem))
        }
        _ => false,
    }
}

/// `BigInt` a partir de um `i64`.
pub fn bigint_from_i64(rt: &mut Runtime, n: i64) -> Value {
    rt.new_bigint(crate::bigint::BigInt::from_i64(n))
}

/// `ToBigInt64` (ToBigInt seguido de módulo 2^64, com sinal).
pub fn to_big_int64(rt: &mut Runtime, v: Value) -> Result<i64, Value> {
    let b = rt.to_bigint(v)?;
    Ok(b.as_int_n(64).to_i64().unwrap_or(0))
}

/// `ToNumber`.
pub fn to_number(rt: &mut Runtime, v: Value) -> Result<f64, Value> {
    rt.to_number(v)
}

/// `ToInt32`.
pub fn to_int32(rt: &mut Runtime, v: Value) -> Result<i32, Value> {
    rt.to_int32(v)
}
