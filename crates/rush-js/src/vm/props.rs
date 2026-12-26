//! Operações de propriedade com a semântica completa: cadeia de protótipos,
//! getters/setters, atributos e propriedades "virtuais" (`length` de array,
//! índices de string, `prototype` criado sob demanda).

use crate::bytecode::{Ic, PropSite, IC_ADD};
use crate::heap::{
    Accessor, Chain, ObjKind, Object, PropLoc, ACCESSOR, CONFIGURABLE, DEFAULT_ATTRS, DICT_SHAPE,
    ENUMERABLE, HIDDEN, WRITABLE,
};
use crate::string::JsString;
use crate::value::{Key, ObjRef, StrRef, Value};

use super::{JsResult, Runtime};

/// Descritor de propriedade (campos ausentes = `None`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PropDesc {
    pub(crate) value: Option<Value>,
    pub(crate) get: Option<Value>,
    pub(crate) set: Option<Value>,
    pub(crate) writable: Option<bool>,
    pub(crate) enumerable: Option<bool>,
    pub(crate) configurable: Option<bool>,
}

impl PropDesc {
    pub(crate) fn data(v: Value, attrs: u8) -> PropDesc {
        PropDesc {
            value: Some(v),
            get: None,
            set: None,
            writable: Some(attrs & WRITABLE != 0),
            enumerable: Some(attrs & ENUMERABLE != 0),
            configurable: Some(attrs & CONFIGURABLE != 0),
        }
    }

    pub(crate) fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }

    pub(crate) fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }
}

/// Propriedade própria lida: valor (ou par get/set) e atributos.
#[derive(Clone, Copy, Debug)]
pub(crate) enum OwnProp {
    Data(Value, u8),
    Accessor(Value, Value, u8),
}

/// Lê uma propriedade de dados pela cadeia sem chamar getters (para montar
/// mensagens de erro sem efeitos colaterais).
pub(crate) fn get_data_quiet(rt: &Runtime, o: ObjRef, key: Key) -> Option<Value> {
    let mut cur = Some(o);
    let mut n = 0;
    while let Some(c) = cur {
        if let Some((loc, attrs)) = rt.heap.find_own(c, key) {
            if attrs & ACCESSOR != 0 {
                return None;
            }
            return Some(rt.heap.read_loc(c, loc));
        }
        cur = rt.heap.obj(c).proto();
        n += 1;
        if n > 1000 {
            break;
        }
    }
    None
}

use super::proxy::Held as _;

impl Runtime {
    /// Define propriedade de dados nova ou sobrescreve (sem checagens).
    pub(crate) fn define_data(&mut self, o: ObjRef, key: Key, v: Value, attrs: u8) {
        match self.heap.find_own(o, key) {
            Some((loc, a)) => {
                if a != attrs {
                    self.heap.set_attrs(o, key, attrs);
                    if let Some((loc, _)) = self.heap.find_own(o, key) {
                        self.heap.write_loc(o, loc, v);
                    }
                } else {
                    self.heap.write_loc(o, loc, v);
                }
            }
            None => self.heap.add_prop(o, key, v, attrs),
        }
    }

    /// Define acessor (getter/setter); mescla com o par existente.
    pub(crate) fn define_accessor(
        &mut self,
        o: ObjRef,
        key: Key,
        get: Option<Value>,
        set: Option<Value>,
        attrs: u8,
    ) {
        if let Some((loc, a)) = self.heap.find_own(o, key) {
            if a & ACCESSOR != 0 {
                if let Value::Object(acc) = self.heap.read_loc(o, loc) {
                    if let ObjKind::Accessor(p) = &mut self.heap.obj_mut(acc).kind {
                        if let Some(g) = get {
                            p.get = g;
                        }
                        if let Some(s) = set {
                            p.set = s;
                        }
                    }
                    if a != attrs | ACCESSOR {
                        self.heap.set_attrs(o, key, attrs | ACCESSOR);
                    }
                    return;
                }
            }
        }
        let acc = self.alloc_obj(Object::new(
            None,
            ObjKind::Accessor(Box::new(Accessor {
                get: get.unwrap_or(Value::Undefined),
                set: set.unwrap_or(Value::Undefined),
            })),
        ));
        self.define_data(o, key, Value::Object(acc), attrs | ACCESSOR);
    }

    /// Troca valor e atributos de uma propriedade própria existente sem
    /// mudar sua posição na ordem de enumeração (dado <-> acessor).
    fn replace_prop(&mut self, o: ObjRef, key: Key, v: Value, attrs: u8) {
        self.heap.set_attrs(o, key, attrs);
        match self.heap.find_own(o, key) {
            Some((loc, _)) => self.heap.write_loc(o, loc, v),
            None => self.heap.add_prop(o, key, v, attrs),
        }
    }

    fn accessor_pair(&self, v: Value) -> (Value, Value) {
        if let Value::Object(a) = v {
            if let ObjKind::Accessor(p) = &self.heap.obj(a).kind {
                return (p.get, p.set);
            }
        }
        (Value::Undefined, Value::Undefined)
    }

    /// Valor de um slot, materializando o `prototype` preguiçoso.
    fn slot_value(&mut self, o: ObjRef, loc: PropLoc) -> Value {
        let v = self.heap.read_loc(o, loc);
        if v.is_empty() {
            if let PropLoc::Slot(_) | PropLoc::Dict(_) = loc {
                return self.materialize_prototype(o, loc);
            }
        }
        v
    }

    /// Cria o objeto `prototype` de uma função na primeira leitura.
    fn materialize_prototype(&mut self, f: ObjRef, loc: PropLoc) -> Value {
        let gen = match &self.heap.obj(f).kind {
            ObjKind::Function(c) if c.info.flags.is_generator => Some(c.info.flags.is_async),
            _ => None,
        };
        if let Some(is_async) = gen {
            // Geradores: o protótipo herda de %GeneratorPrototype% e não
            // tem `constructor`.
            let parent = if is_async {
                self.realm.async_generator_proto
            } else {
                self.realm.generator_proto
            };
            let p = self.alloc_obj(Object::new(parent, ObjKind::Ordinary));
            self.heap.write_loc(f, loc, Value::Object(p));
            return Value::Object(p);
        }
        let p = self.alloc_obj(Object::new(self.realm.object_proto, ObjKind::Ordinary));
        let ck = self.atoms.constructor;
        self.heap.add_prop(p, ck, Value::Object(f), HIDDEN);
        self.heap.write_loc(f, loc, Value::Object(p));
        Value::Object(p)
    }

    /// Propriedade própria virtual (comprimento de array, índices de
    /// string), sem consultar slots.
    fn virtual_own(&self, o: ObjRef, key: Key) -> Option<OwnProp> {
        let ob = self.heap.obj(o);
        match &ob.kind {
            ObjKind::Array if key == self.atoms.length => {
                let w = if ob.elems_frozen() { 0 } else { WRITABLE };
                Some(OwnProp::Data(Value::Number(ob.elements().len() as f64), w))
            }
            ObjKind::String(s) => {
                let js = self.heap.str(*s);
                if key == self.atoms.length {
                    return Some(OwnProp::Data(Value::Number(js.len() as f64), 0));
                }
                match key {
                    Key::Index(i) if (i as usize) < js.len() => {
                        Some(OwnProp::Data(Value::Empty, ENUMERABLE))
                    }
                    _ => None,
                }
            }
            ObjKind::Namespace(id) => self
                .namespace_get(*id, key)
                .map(|v| OwnProp::Data(v, ENUMERABLE | WRITABLE)),
            ObjKind::TypedArray(_) => self.typed_array_virtual(o, key),
            _ => None,
        }
    }

    /// Lê a propriedade própria (sem protótipo).
    pub(crate) fn get_own(&mut self, o: ObjRef, key: Key) -> Option<OwnProp> {
        if self.is_proxy(o) {
            return self.proxy_get_own(o, key).ok().flatten();
        }
        if let Some(p) = self.virtual_own(o, key) {
            if let (OwnProp::Data(Value::Empty, a), Key::Index(i)) = (p, key) {
                // Índice de String: o caractere.
                match self.heap.obj(o).kind {
                    ObjKind::String(s) => {
                        let c = self.heap.str(s).at(i as usize);
                        let v = self.char_string(c);
                        return Some(OwnProp::Data(v, a));
                    }
                    // Elemento de array tipado (pode alocar um BigInt).
                    ObjKind::TypedArray(_) => {
                        let v = self.typed_array_get(o, i as usize);
                        return Some(OwnProp::Data(v, a));
                    }
                    _ => {}
                }
            }
            return Some(p);
        }
        let Some((loc, attrs)) = self.heap.find_own(o, key) else {
            let v = self.host_index(o, key)?;
            return Some(OwnProp::Data(v, CONFIGURABLE | ENUMERABLE));
        };
        let v = self.slot_value(o, loc);
        if attrs & ACCESSOR != 0 {
            let (g, s) = self.accessor_pair(v);
            Some(OwnProp::Accessor(g, s, attrs & !ACCESSOR))
        } else {
            Some(OwnProp::Data(v, attrs))
        }
    }

    /// String de um caractere ASCII já criada antes.
    #[inline]
    pub(crate) fn char_cached(&self, c: u16) -> Option<Value> {
        let s = *self.heap.ascii.get(c as usize)?;
        s.map(Value::String)
    }

    pub(crate) fn char_string(&mut self, c: u16) -> Value {
        if let Some(v) = self.char_cached(c) {
            return v;
        }
        if c < 0x80 {
            // Fixa: são no máximo 128, e assim o cache nunca fica pendurado.
            let s = self
                .heap
                .intern_js_pinned(JsString::Latin1(Box::new([c as u8])));
            self.heap.ascii[c as usize] = Some(s);
            return Value::String(s);
        }
        Value::String(self.alloc_str(JsString::from_units(vec![c])))
    }

    /// [[Get]] em um objeto, com `receiver` como `this` dos getters.
    pub(crate) fn get_from(&mut self, o: ObjRef, key: Key, receiver: Value) -> JsResult<Value> {
        let mut cur = o;
        loop {
            let ob = self.heap.obj(cur);
            let has_virtual = match ob.kind {
                ObjKind::Array
                | ObjKind::String(_)
                | ObjKind::Namespace(_)
                | ObjKind::TypedArray(_) => true,
                ObjKind::Proxy(_) => return self.proxy_get(cur, key, receiver),
                _ => false,
            };
            if has_virtual {
                if let Some(p) = self.get_own(cur, key) {
                    return self.own_value(p, receiver);
                }
                if matches!(self.heap.obj(cur).kind, ObjKind::TypedArray(_))
                    && self.ta_numeric_key(key)
                {
                    return Ok(Value::Undefined);
                }
            } else if let Some((loc, attrs)) = self.heap.find_own(cur, key) {
                let v = self.slot_value(cur, loc);
                if attrs & ACCESSOR != 0 {
                    let (g, _) = self.accessor_pair(v);
                    return self.call_getter(g, receiver);
                }
                return Ok(v);
            } else if let Some(v) = self.host_index(cur, key) {
                return Ok(v);
            }
            let Some(p) = self.heap.obj(cur).proto() else {
                return Ok(Value::Undefined);
            };
            match self.heap.find_in_chain(p, key, self.atoms.length) {
                Chain::Found(holder, loc, attrs) => {
                    let v = self.slot_value(holder, loc);
                    if attrs & ACCESSOR != 0 {
                        let (g, _) = self.accessor_pair(v);
                        return self.call_getter(g, receiver);
                    }
                    return Ok(v);
                }
                Chain::Absent => return Ok(Value::Undefined),
                Chain::Unknown => cur = p,
            }
        }
    }

    fn own_value(&mut self, p: OwnProp, receiver: Value) -> JsResult<Value> {
        match p {
            OwnProp::Data(v, _) => Ok(v),
            OwnProp::Accessor(g, _, _) => self.call_getter(g, receiver),
        }
    }

    fn call_getter(&mut self, g: Value, receiver: Value) -> JsResult<Value> {
        if g.is_undefined() {
            return Ok(Value::Undefined);
        }
        self.call_function(g, receiver, &[])
    }

    /// [[Get]] em qualquer valor (primitivos usam o protótipo do tipo).
    pub(crate) fn get_prop(&mut self, v: Value, key: Key) -> JsResult<Value> {
        match v {
            Value::Object(o) => self.get_from(o, key, v),
            Value::String(s) => {
                if key == self.atoms.length {
                    return Ok(Value::Number(self.heap.str_len(s) as f64));
                }
                let js = self.heap.str(s);
                if let Key::Index(i) = key {
                    if (i as usize) < js.len() {
                        let c = js.at(i as usize);
                        return Ok(self.char_string(c));
                    }
                }
                let p = self.realm.string_proto.expect("String.prototype");
                self.get_from(p, key, v)
            }
            Value::Number(_) => {
                let p = self.realm.number_proto.expect("Number.prototype");
                self.get_from(p, key, v)
            }
            Value::Bool(_) => {
                let p = self.realm.boolean_proto.expect("Boolean.prototype");
                self.get_from(p, key, v)
            }
            Value::Symbol(_) => {
                let p = self.realm.symbol_proto.expect("Symbol.prototype");
                self.get_from(p, key, v)
            }
            Value::BigInt(_) => match self.realm.bigint_proto {
                Some(p) => self.get_from(p, key, v),
                None => Ok(Value::Undefined),
            },
            Value::Undefined | Value::Null | Value::Empty => {
                let what = if matches!(v, Value::Null) {
                    "null"
                } else {
                    "undefined"
                };
                let k = self.key_display(key);
                Err(self.type_error(&format!("Cannot read properties of {what} (reading '{k}')")))
            }
        }
    }

    /// Leitura com cache inline: guarda onde a propriedade foi achada.
    pub(crate) fn get_prop_ic(
        &mut self,
        v: Value,
        key: Key,
        ic: &std::cell::Cell<Ic>,
    ) -> JsResult<Value> {
        if let Value::Object(o) = v {
            let ob = self.heap.obj(o);
            if matches!(
                ob.kind,
                ObjKind::Proxy(_) | ObjKind::Namespace(_) | ObjKind::TypedArray(_)
            ) {
                return self.get_from(o, key, v);
            }
            if !matches!(ob.kind, ObjKind::Array | ObjKind::String(_))
                || !matches!(key, Key::Index(_))
            {
                if let Some(entry) = self.ic_lookup(o, key) {
                    ic.set(entry);
                }
            }
            return self.get_from(o, key, v);
        }
        // Métodos de string: o cache vale para o protótipo.
        if let (Value::String(_), Key::Str(_), Some(p)) = (v, key, self.realm.string_proto) {
            if key != self.atoms.length {
                if let Some(entry) = self.ic_lookup(p, key) {
                    ic.set(entry);
                }
            }
        }
        self.get_prop(v, key)
    }

    /// Calcula a entrada de cache para (objeto, chave), se cacheável.
    fn ic_lookup(&self, o: ObjRef, key: Key) -> Option<Ic> {
        let ob = self.heap.obj(o);
        if matches!(ob.kind, ObjKind::Array | ObjKind::String(_)) && key == self.atoms.length {
            return None;
        }
        let epoch = self.heap.epoch;
        match self.heap.find_own(o, key) {
            Some((PropLoc::Slot(s), a)) if a & ACCESSOR == 0 => Some(Ic {
                shape: ob.shape,
                slot: s,
                holder: u32::MAX,
                holder_shape: 0,
                epoch,
            }),
            Some((PropLoc::Dict(i), a)) if a & ACCESSOR == 0 => Some(Ic {
                shape: DICT_SHAPE,
                slot: i,
                holder: u32::MAX,
                holder_shape: 0,
                epoch,
            }),
            Some(_) => None,
            None => {
                if ob.shape == DICT_SHAPE {
                    return None;
                }
                let p = ob.proto()?;
                let pb = self.heap.obj(p);
                if matches!(pb.kind, ObjKind::Array | ObjKind::String(_)) {
                    return None;
                }
                match self.heap.find_own(p, key) {
                    Some((PropLoc::Slot(s), a)) if a & ACCESSOR == 0 => Some(Ic {
                        shape: ob.shape,
                        slot: s,
                        holder: p.0,
                        holder_shape: pb.shape,
                        epoch,
                    }),
                    Some((PropLoc::Dict(i), a)) if a & ACCESSOR == 0 => Some(Ic {
                        shape: ob.shape,
                        slot: i,
                        holder: p.0,
                        holder_shape: DICT_SHAPE,
                        epoch,
                    }),
                    _ => None,
                }
            }
        }
    }

    /// Um dado (não um getter) achado sem chamar ninguém, por buscas já
    /// feitas: serve aos sítios que veem muitas formas e às hierarquias
    /// fundas, que o cache do sítio não alcança.
    pub(crate) fn memo_get(&self, o: ObjRef, site: &PropSite) -> Option<Value> {
        let key = site.key;
        let ob = self.heap.obj(o);
        if matches!(key, Key::Index(_)) || key == self.atoms.length || ob.kind.answers_alone() {
            return None;
        }
        let epoch = self.heap.epoch;
        let entry = |shape, loc, holder: Option<ObjRef>| {
            let (slot, dict) = match loc {
                PropLoc::Slot(s) => (s, false),
                PropLoc::Dict(i) => (i, true),
                PropLoc::Elem(_) => return,
            };
            let of = |h: ObjRef| self.heap.obj(h).shape;
            site.ic.set(Ic {
                shape,
                slot,
                holder: holder.map_or(u32::MAX, |h| h.0),
                holder_shape: match (holder, dict) {
                    (None, _) => 0,
                    (Some(_), true) => DICT_SHAPE,
                    (Some(h), false) => of(h),
                },
                epoch,
            });
        };
        let (holder, loc, attrs) = match self.heap.find_own(o, key) {
            Some((loc, attrs)) => (o, loc, attrs),
            None => match self.heap.peek_chain(ob.proto()?, key)? {
                Chain::Found(h, loc, attrs) => (h, loc, attrs),
                Chain::Absent => return Some(Value::Undefined),
                Chain::Unknown => return None,
            },
        };
        let v = self.heap.read_loc(holder, loc);
        // Vazio: o `prototype` de uma função que ninguém leu ainda.
        if attrs & ACCESSOR != 0 || v.is_empty() {
            return None;
        }
        if holder == o {
            entry(ob.shape, loc, None);
        } else if ob.proto() == Some(holder) && ob.shape != DICT_SHAPE {
            entry(ob.shape, loc, Some(holder));
        }
        Some(v)
    }

    /// Tenta o cache inline; `None` = falha (caminho lento).
    #[inline]
    pub(crate) fn ic_get(&self, o: ObjRef, key: Key, ic: Ic) -> Option<Value> {
        if ic.epoch != self.heap.epoch {
            return None;
        }
        let ob = self.heap.obj(o);
        if ic.holder == u32::MAX {
            if ic.shape == DICT_SHAPE {
                let d = ob.dict()?;
                let e = d.entries.get(ic.slot as usize)?;
                let v = e.value();
                if e.live() && e.key() == key && e.attrs() & ACCESSOR == 0 && !v.is_empty() {
                    return Some(v);
                }
                return None;
            }
            if ob.shape != ic.shape {
                return None;
            }
            let v = ob.slot(ic.slot as usize);
            return if v.is_empty() { None } else { Some(v) };
        }
        if ob.shape != ic.shape || ob.proto().map(|p| p.0) != Some(ic.holder) {
            return None;
        }
        let h = self.heap.obj(ObjRef(ic.holder));
        if ic.holder_shape == DICT_SHAPE {
            let d = h.dict()?;
            let e = d.entries.get(ic.slot as usize)?;
            let v = e.value();
            if e.live() && e.key() == key && e.attrs() & ACCESSOR == 0 && !v.is_empty() {
                return Some(v);
            }
            return None;
        }
        if h.shape != ic.holder_shape {
            return None;
        }
        let v = h.slot(ic.slot as usize);
        if v.is_empty() {
            None
        } else {
            Some(v)
        }
    }

    /// Escrita via cache: só propriedade própria de dados gravável já
    /// existente.
    #[inline]
    pub(crate) fn ic_set(&mut self, o: ObjRef, ic: Ic, v: Value) -> bool {
        if ic.epoch != self.heap.epoch || ic.holder != u32::MAX || ic.shape == DICT_SHAPE {
            return false;
        }
        let ob = self.heap.obj_mut(o);
        if ob.shape != ic.shape {
            return false;
        }
        ob.set_slot(ic.slot as usize, v);
        true
    }

    /// Escrita que cria a propriedade (`this.x = v` num construtor), se o
    /// cache já viu um objeto igual: a chave não pode existir protótipos
    /// acima (lá pode haver um setter, ou ela só de leitura).
    #[inline]
    pub(crate) fn add_by_ic(&mut self, o: ObjRef, key: Key, ic: Ic, v: Value) -> bool {
        if ic.holder != IC_ADD || ic.epoch != self.heap.epoch {
            return false;
        }
        let ob = self.heap.obj(o);
        if ob.shape != ic.shape
            || !ob.extensible()
            || key == self.atoms.length
            || ob.kind.answers_alone()
        {
            return false;
        }
        if let Some(p) = ob.proto() {
            if !matches!(self.heap.peek_chain(p, key), Some(Chain::Absent)) {
                return false;
            }
        }
        self.heap.add_prop_transition(o, ic.holder_shape, v);
        true
    }

    /// `o[k]` com `k` texto: o mesmo que o caminho completo quando é um valor
    /// comum. `None`: não resolveu (getter, Proxy, texto não internado...).
    #[inline]
    pub(crate) fn elem_by_name(&self, o: ObjRef, k: StrRef) -> Option<Value> {
        let key = self.heap.plain_key(k)?;
        let ob = self.heap.obj(o);
        if key == self.atoms.length || ob.kind.answers_alone() {
            return None;
        }
        let (holder, loc, attrs) = match self.heap.find_own(o, key) {
            Some((loc, attrs)) => (o, loc, attrs),
            None => match self.heap.peek_chain(ob.proto()?, key)? {
                Chain::Found(h, loc, attrs) => (h, loc, attrs),
                Chain::Absent if super::interp::miss_trace_filter().is_none() => {
                    return Some(Value::Undefined)
                }
                _ => return None,
            },
        };
        let v = self.heap.read_loc(holder, loc);
        (attrs & ACCESSOR == 0 && !v.is_empty()).then_some(v)
    }

    /// `o[k] = v` com `k` texto e a propriedade já no objeto, gravável.
    #[inline]
    pub(crate) fn store_by_name(&mut self, o: ObjRef, k: StrRef, v: Value) -> bool {
        let Some(key) = self.heap.plain_key(k) else {
            return false;
        };
        if key == self.atoms.length || self.heap.obj(o).kind.answers_alone() {
            return false;
        }
        match self.heap.find_own(o, key) {
            Some((loc, a)) if a & ACCESSOR == 0 && a & WRITABLE != 0 => {
                self.heap.write_loc(o, loc, v);
                true
            }
            _ => false,
        }
    }

    /// Entrada de cache para escrita (propriedade própria gravável).
    pub(crate) fn ic_for_set(&self, o: ObjRef, key: Key) -> Option<Ic> {
        let ob = self.heap.obj(o);
        if ob.shape == DICT_SHAPE || matches!(ob.kind, ObjKind::Array | ObjKind::String(_)) {
            return None;
        }
        match self.heap.find_own(o, key) {
            Some((PropLoc::Slot(s), a)) if a & ACCESSOR == 0 && a & WRITABLE != 0 => Some(Ic {
                shape: ob.shape,
                slot: s,
                holder: u32::MAX,
                holder_shape: 0,
                epoch: self.heap.epoch,
            }),
            _ => None,
        }
    }

    /// [[Set]]; `strict` decide se falha silenciosa vira TypeError.
    pub(crate) fn set_prop(
        &mut self,
        target: Value,
        key: Key,
        v: Value,
        strict: bool,
    ) -> JsResult<()> {
        let ok = match target {
            Value::Object(o) => self.set_on(o, key, v, target)?,
            Value::Undefined | Value::Null | Value::Empty => {
                let what = if matches!(target, Value::Null) {
                    "null"
                } else {
                    "undefined"
                };
                let k = self.key_display(key);
                return Err(
                    self.type_error(&format!("Cannot set properties of {what} (setting '{k}')"))
                );
            }
            _ => {
                // Primitivo: só setters do protótipo têm efeito.
                let proto = match target {
                    Value::String(_) => self.realm.string_proto,
                    Value::Number(_) => self.realm.number_proto,
                    Value::Bool(_) => self.realm.boolean_proto,
                    Value::BigInt(_) => self.realm.bigint_proto,
                    _ => self.realm.symbol_proto,
                };
                let mut cur = proto;
                let mut done = false;
                while let Some(c) = cur {
                    if let Some(p) = self.get_own(c, key) {
                        if let OwnProp::Accessor(_, s, _) = p {
                            if !s.is_undefined() {
                                self.call_function(s, target, &[v])?;
                                done = true;
                            }
                        }
                        break;
                    }
                    cur = self.heap.obj(c).proto();
                }
                done
            }
        };
        if !ok && strict {
            let k = self.key_display(key);
            return Err(self.type_error(&format!(
                "Cannot assign to read only property '{k}' of object"
            )));
        }
        Ok(())
    }

    /// OrdinarySet; devolve `false` se a escrita foi recusada.
    pub(crate) fn set_on(
        &mut self,
        o: ObjRef,
        key: Key,
        v: Value,
        receiver: Value,
    ) -> JsResult<bool> {
        // Quem recebe é outro objeto (`super.x = v`, `Reflect.set` com um
        // Proxy): o valor vai para ele, não para onde a propriedade foi achada.
        let own = matches!(receiver, Value::Object(r) if r == o);
        // Caminho rápido: elemento de array denso.
        if let (Key::Index(i), true) = (key, own) {
            let ob = self.heap.obj_mut(o);
            if !ob.elems_frozen() && ob.elements_mut().set_existing(i as usize, v) {
                return Ok(true);
            }
        }
        let mut cur = o;
        loop {
            let ob = self.heap.obj(cur);
            match ob.kind {
                ObjKind::Proxy(_) => return self.proxy_set(cur, key, v, receiver),
                ObjKind::Namespace(_) if cur == o => return Ok(false),
                ObjKind::TypedArray(_) => {
                    if let Some(r) = self.typed_array_set(cur, key, v, receiver)? {
                        return Ok(r);
                    }
                }
                _ => {}
            }
            let ob = self.heap.obj(cur);
            if matches!(ob.kind, ObjKind::Array) && key == self.atoms.length {
                if cur != o || !own {
                    break;
                }
                // `length` só de leitura recusa até o valor que já tem.
                if ob.elems_frozen() {
                    return Ok(false);
                }
                return self.set_array_length(o, v);
            }
            if let ObjKind::String(s) = ob.kind {
                let len = self.heap.str_len(s);
                if key == self.atoms.length {
                    return Ok(false);
                }
                if let Key::Index(i) = key {
                    if (i as usize) < len {
                        return Ok(false);
                    }
                }
            }
            if let Some((loc, attrs)) = self.heap.find_own(cur, key) {
                if attrs & ACCESSOR != 0 {
                    let acc = self.heap.read_loc(cur, loc);
                    let (_, s) = self.accessor_pair(acc);
                    if s.is_undefined() {
                        return Ok(false);
                    }
                    self.call_function(s, receiver, &[v])?;
                    return Ok(true);
                }
                if attrs & WRITABLE == 0 {
                    return Ok(false);
                }
                if cur == o && own {
                    if let PropLoc::Elem(_) = loc {
                        if self.heap.obj(o).elems_frozen() {
                            return Ok(false);
                        }
                    }
                    self.heap.write_loc(o, loc, v);
                    return Ok(true);
                }
                break;
            }
            let Some(p) = self.heap.obj(cur).proto() else {
                break;
            };
            match self.heap.find_in_chain(p, key, self.atoms.length) {
                Chain::Found(holder, loc, attrs) => {
                    if attrs & ACCESSOR != 0 {
                        let acc = self.heap.read_loc(holder, loc);
                        let (_, s) = self.accessor_pair(acc);
                        if s.is_undefined() {
                            return Ok(false);
                        }
                        self.call_function(s, receiver, &[v])?;
                        return Ok(true);
                    }
                    if attrs & WRITABLE == 0 {
                        return Ok(false);
                    }
                    break;
                }
                Chain::Absent => break,
                Chain::Unknown => cur = p,
            }
        }
        // Propriedade nova no receptor.
        let Value::Object(r) = receiver else {
            return Ok(false);
        };
        if self.is_proxy(r) {
            return match self.get_own_r(r, key)? {
                Some(OwnProp::Accessor(..)) => Ok(false),
                Some(OwnProp::Data(_, a)) if a & WRITABLE == 0 => Ok(false),
                Some(OwnProp::Data(..)) => {
                    let d = PropDesc {
                        value: Some(v),
                        ..PropDesc::default()
                    };
                    self.define_own(r, key, d)
                }
                None => self.define_own(r, key, PropDesc::data(v, DEFAULT_ATTRS)),
            };
        }
        if r != o {
            if let Some(p) = self.get_own(r, key) {
                return match p {
                    OwnProp::Accessor(..) => Ok(false),
                    OwnProp::Data(_, a) if a & WRITABLE == 0 => Ok(false),
                    OwnProp::Data(_, a) => {
                        self.define_data(r, key, v, a);
                        Ok(true)
                    }
                };
            }
        }
        let rb = self.heap.obj(r);
        if !rb.extensible() {
            return Ok(false);
        }
        if let Key::Index(i) = key {
            if rb.is_array() && i as usize >= (1 << 26) {
                return Err(self.range_error("Invalid array length"));
            }
        }
        self.heap.add_prop(r, key, v, DEFAULT_ATTRS);
        Ok(true)
    }

    /// `array.length = v`.
    pub(crate) fn set_array_length(&mut self, o: ObjRef, v: Value) -> JsResult<bool> {
        let n = self.to_number(v)?;
        let len = crate::numconv::to_uint32(n);
        if len as f64 != n {
            return Err(self.range_error("Invalid array length"));
        }
        if len as usize >= (1 << 26) {
            return Err(self.range_error("Invalid array length"));
        }
        let ob = self.heap.obj_mut(o);
        if ob.elems_frozen() {
            return Ok(ob.elements().len() == len as usize);
        }
        let old = ob.elements().len();
        ob.elements_mut().resize(len as usize, Value::Empty);
        if (len as usize) < old {
            // Índices especiais (com atributos) acima do novo comprimento.
            let extra: Vec<Key> = self
                .heap
                .own_keys(o)
                .into_iter()
                .filter_map(|(k, _)| match k {
                    Key::Index(i) if i >= len => Some(k),
                    _ => None,
                })
                .collect();
            for k in extra {
                self.heap.remove_prop(o, k);
            }
        }
        Ok(true)
    }

    /// [[DefineOwnProperty]] (versão simplificada do
    /// ValidateAndApplyPropertyDescriptor).
    pub(crate) fn define_own(&mut self, o: ObjRef, key: Key, d: PropDesc) -> JsResult<bool> {
        match self.heap.obj(o).kind {
            ObjKind::Proxy(_) => return self.proxy_define(o, key, d),
            ObjKind::Namespace(_) => return Ok(false),
            ObjKind::TypedArray(_) => {
                if let Some(r) = self.typed_array_define(o, key, &d)? {
                    return Ok(r);
                }
            }
            _ => {}
        }
        let ob = self.heap.obj(o);
        if matches!(ob.kind, ObjKind::Array) && key == self.atoms.length {
            let fixed = ob.elems_frozen();
            if fixed && d.writable == Some(true) {
                return Ok(false);
            }
            if let Some(v) = d.value {
                if fixed {
                    return Ok(self.to_number(v)? == self.heap.obj(o).elements().len() as f64);
                }
                self.set_array_length(o, v)?;
            }
            if d.writable == Some(false) {
                self.heap.obj_mut(o).set_elems_frozen(true);
            }
            return Ok(true);
        }
        let existing = self.get_own(o, key);
        let Some(cur) = existing else {
            if !self.heap.obj(o).extensible() {
                return Ok(false);
            }
            let mut attrs = 0;
            if d.enumerable == Some(true) {
                attrs |= ENUMERABLE;
            }
            if d.configurable == Some(true) {
                attrs |= CONFIGURABLE;
            }
            if d.is_accessor() {
                self.define_accessor(o, key, d.get, d.set, attrs);
            } else {
                if d.writable == Some(true) {
                    attrs |= WRITABLE;
                }
                if let (Key::Index(i), true) = (key, self.heap.obj(o).is_array()) {
                    if i as usize >= (1 << 26) {
                        return Err(self.range_error("Invalid array length"));
                    }
                }
                self.heap
                    .add_prop(o, key, d.value.unwrap_or(Value::Undefined), attrs);
            }
            return Ok(true);
        };
        let cur_attrs = match cur {
            OwnProp::Data(_, a) | OwnProp::Accessor(_, _, a) => a,
        };
        if cur_attrs & CONFIGURABLE == 0 {
            // Não configurável: só pode baixar `writable` ou trocar o valor
            // se for gravável.
            if d.configurable == Some(true) {
                return Ok(false);
            }
            if let Some(e) = d.enumerable {
                if e != (cur_attrs & ENUMERABLE != 0) {
                    return Ok(false);
                }
            }
            match cur {
                OwnProp::Data(v, a) => {
                    if d.is_accessor() {
                        return Ok(false);
                    }
                    if a & WRITABLE == 0 {
                        if d.writable == Some(true) {
                            return Ok(false);
                        }
                        if let Some(nv) = d.value {
                            return Ok(self.same_value(nv, v));
                        }
                        return Ok(true);
                    }
                }
                OwnProp::Accessor(g, s, _) => {
                    if d.value.is_some() || d.writable.is_some() {
                        return Ok(false);
                    }
                    if d.get.is_some_and(|x| !x.same_ref(g))
                        || d.set.is_some_and(|x| !x.same_ref(s))
                    {
                        return Ok(false);
                    }
                    return Ok(true);
                }
            }
        }
        let mut attrs = cur_attrs;
        if let Some(e) = d.enumerable {
            attrs = if e {
                attrs | ENUMERABLE
            } else {
                attrs & !ENUMERABLE
            };
        }
        if let Some(c) = d.configurable {
            attrs = if c {
                attrs | CONFIGURABLE
            } else {
                attrs & !CONFIGURABLE
            };
        }
        // Descritor genérico (sem value/writable nem get/set) preserva o tipo
        // atual da propriedade, incluindo getters/setters já existentes.
        if d.is_accessor() || (!d.is_data() && matches!(cur, OwnProp::Accessor(..))) {
            let (mut g, mut s) = match cur {
                OwnProp::Accessor(g, s, _) => (g, s),
                _ => (Value::Undefined, Value::Undefined),
            };
            if let Some(x) = d.get {
                g = x;
            }
            if let Some(x) = d.set {
                s = x;
            }
            if let OwnProp::Data(..) = cur {
                // Troca de tipo no lugar: a ordem das chaves não muda.
                let acc = self.alloc_obj(Object::new(
                    None,
                    ObjKind::Accessor(Box::new(Accessor { get: g, set: s })),
                ));
                self.replace_prop(o, key, Value::Object(acc), (attrs & !WRITABLE) | ACCESSOR);
                return Ok(true);
            }
            self.define_accessor(o, key, Some(g), Some(s), attrs & !WRITABLE);
            return Ok(true);
        }
        let (mut v, was_accessor) = match cur {
            OwnProp::Data(v, _) => (v, false),
            OwnProp::Accessor(..) => (Value::Undefined, true),
        };
        if was_accessor {
            attrs &= !WRITABLE;
        }
        if let Some(w) = d.writable {
            attrs = if w {
                attrs | WRITABLE
            } else {
                attrs & !WRITABLE
            };
        }
        if let Some(nv) = d.value {
            v = nv;
        }
        if was_accessor {
            self.replace_prop(o, key, v, attrs);
        } else {
            self.define_data(o, key, v, attrs);
        }
        Ok(true)
    }

    /// CreateDataProperty (literais, `JSON.parse`, etc.).
    pub(crate) fn create_data_prop(&mut self, o: ObjRef, key: Key, v: Value) -> JsResult<()> {
        let ob = self.heap.obj(o);
        if !ob.is_dict() && !ob.is_array() {
            if let Key::Str(_) | Key::Sym(_) = key {
                if self.heap.find_own(o, key).is_none() && ob.extensible() {
                    self.heap.add_prop(o, key, v, DEFAULT_ATTRS);
                    return Ok(());
                }
            }
        }
        let d = PropDesc::data(v, DEFAULT_ATTRS);
        if !self.define_own(o, key, d)? {
            let k = self.key_display(key);
            return Err(self.type_error(&format!("Cannot define property {k}")));
        }
        Ok(())
    }

    /// [[Delete]].
    pub(crate) fn delete_prop(&mut self, o: ObjRef, key: Key) -> bool {
        if self.is_proxy(o) {
            return self.proxy_delete(o, key).unwrap_or(false);
        }
        if let Some(p) = self.virtual_own(o, key) {
            let _ = p;
            return false;
        }
        match self.heap.find_own(o, key) {
            None => true,
            Some((loc, a)) => {
                if a & CONFIGURABLE == 0 {
                    return false;
                }
                if let PropLoc::Elem(_) = loc {
                    if self.heap.obj(o).elems_sealed() {
                        return false;
                    }
                }
                self.heap.remove_prop(o, key)
            }
        }
    }

    /// [[HasProperty]].
    pub(crate) fn has_property(&mut self, o: ObjRef, key: Key) -> bool {
        let mut cur = Some(o);
        while let Some(c) = cur {
            if self.is_proxy(c) {
                return self.proxy_has(c, key).unwrap_or(false);
            }
            if self.virtual_own(c, key).is_some()
                || self.heap.find_own(c, key).is_some()
                || self.host_index(c, key).is_some()
            {
                return true;
            }
            cur = self.heap.obj(c).proto();
        }
        false
    }

    pub(crate) fn has_own(&mut self, o: ObjRef, key: Key) -> bool {
        if self.is_proxy(o) {
            return self.proxy_get_own(o, key).ok().flatten().is_some();
        }
        self.virtual_own(o, key).is_some()
            || self.heap.find_own(o, key).is_some()
            || self.host_index(o, key).is_some()
    }

    /// [[OwnPropertyKeys]] com atributos (inclui virtuais).
    pub(crate) fn own_keys_attrs(&mut self, o: ObjRef) -> Vec<(Key, u8)> {
        if self.is_proxy(o) {
            return self.own_keys_r(o).unwrap_or_default();
        }
        let mut keys = self.heap.own_keys(o);
        // Nomes privados (`#x`) não são visíveis por reflexão.
        keys.retain(|(k, _)| match k {
            Key::Sym(s) => !self.heap.symbol(*s).private,
            _ => true,
        });
        let ob = self.heap.obj(o);
        match &ob.kind {
            ObjKind::Array => {
                let w = if ob.elems_frozen() { 0 } else { WRITABLE };
                let pos = keys.iter().position(|(k, _)| !matches!(k, Key::Index(_)));
                let at = pos.unwrap_or(keys.len());
                keys.insert(at, (self.atoms.length, w));
            }
            ObjKind::String(s) => {
                let n = self.heap.str(*s).len();
                let mut v: Vec<(Key, u8)> =
                    (0..n as u32).map(|i| (Key::Index(i), ENUMERABLE)).collect();
                v.push((self.atoms.length, 0));
                v.extend(keys);
                keys = v;
            }
            ObjKind::Namespace(id) => {
                let mut v: Vec<(Key, u8)> = self
                    .namespace_keys(*id)
                    .into_iter()
                    .map(|k| (k, ENUMERABLE | WRITABLE))
                    .collect();
                v.extend(keys);
                keys = v;
            }
            ObjKind::TypedArray(_) => {
                let n = self.typed_array_len(o);
                let mut v: Vec<(Key, u8)> = (0..n as u32)
                    .map(|i| (Key::Index(i), ENUMERABLE | WRITABLE))
                    .collect();
                v.extend(keys);
                keys = v;
            }
            _ => {}
        }
        // Um getter chamado no meio de uma volta pelas chaves pode apagar as
        // que ainda faltam.
        if self.in_native {
            for (k, _) in &keys {
                k.held(&mut self.temp_roots);
            }
        }
        keys
    }

    /// Chaves próprias enumeráveis do tipo string (Object.keys, for-in).
    pub(crate) fn own_enum_string_keys(&mut self, o: ObjRef) -> Vec<Key> {
        self.own_keys_attrs(o)
            .into_iter()
            .filter(|(k, a)| a & ENUMERABLE != 0 && !k.is_symbol() && !self.is_private_key(*k))
            .map(|(k, _)| k)
            .collect()
    }

    pub(crate) fn is_private_key(&self, k: Key) -> bool {
        match k {
            Key::Sym(s) => self.heap.symbol(s).private,
            _ => false,
        }
    }

    /// Chave como texto (para mensagens).
    pub(crate) fn key_display(&self, k: Key) -> String {
        match k {
            Key::Index(i) => i.to_string(),
            Key::Str(s) => self.heap.str(s).to_rust(),
            Key::Sym(s) => {
                let d = self
                    .heap
                    .symbol(s)
                    .desc
                    .map(|d| self.heap.str(d).to_rust())
                    .unwrap_or_default();
                format!("Symbol({d})")
            }
        }
    }

    /// Chave como valor JS (string ou símbolo).
    pub(crate) fn key_to_value(&mut self, k: Key) -> Value {
        match k {
            Key::Index(i) => {
                let s = i.to_string();
                let r = self.heap.intern_str(&s);
                self.root_if_native(Value::String(r))
            }
            Key::Str(s) => Value::String(s),
            Key::Sym(s) => Value::Symbol(s),
        }
    }

    /// Enraíza temporariamente se estiver dentro de uma função nativa.
    #[inline]
    pub(crate) fn root_if_native(&mut self, v: Value) -> Value {
        if self.in_native {
            self.temp_roots.push(v);
        }
        v
    }
}
