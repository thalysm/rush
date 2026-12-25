//! Proxy: as armadilhas do manipulador e as versões "falíveis" das
//! operações internas de objeto ([[Get]], [[HasProperty]], [[OwnKeys]]...)
//! que despacham para elas.
//!
//! As operações infalíveis antigas (`has_property`, `get_own`...) continuam
//! existindo para o código interno; diante de um Proxy elas chamam a versão
//! falível e engolem o erro. Os caminhos visíveis ao JS (`in`, `delete`,
//! `Object.keys`, `Reflect`...) usam as versões `_r`, que propagam.

use crate::heap::{ExoticOps, ObjKind, CONFIGURABLE, ENUMERABLE, WRITABLE};
use crate::value::{Key, ObjRef, Value};

use super::props::{OwnProp, PropDesc};
use super::{JsResult, Runtime};

/// Resultado que carrega valores do heap (ver [`Runtime::guarded`]).
pub(crate) trait Held {
    fn held(&self, out: &mut Vec<Value>);
}

impl Held for Value {
    fn held(&self, out: &mut Vec<Value>) {
        out.push(*self);
    }
}

impl Held for bool {
    fn held(&self, _: &mut Vec<Value>) {}
}

impl Held for () {
    fn held(&self, _: &mut Vec<Value>) {}
}

impl Held for ObjRef {
    fn held(&self, out: &mut Vec<Value>) {
        out.push(Value::Object(*self));
    }
}

impl Held for Key {
    fn held(&self, out: &mut Vec<Value>) {
        match self {
            Key::Str(s) => out.push(Value::String(*s)),
            Key::Sym(s) => out.push(Value::Symbol(*s)),
            Key::Index(_) => {}
        }
    }
}

impl Held for OwnProp {
    fn held(&self, out: &mut Vec<Value>) {
        match self {
            OwnProp::Data(v, _) => out.push(*v),
            OwnProp::Accessor(g, s, _) => out.extend([*g, *s]),
        }
    }
}

impl<T: Held> Held for Option<T> {
    fn held(&self, out: &mut Vec<Value>) {
        if let Some(v) = self {
            v.held(out);
        }
    }
}

impl<T: Held> Held for Vec<T> {
    fn held(&self, out: &mut Vec<Value>) {
        for v in self {
            v.held(out);
        }
    }
}

impl<T: Held> Held for JsResult<T> {
    fn held(&self, out: &mut Vec<Value>) {
        match self {
            Ok(v) => v.held(out),
            Err(e) => out.push(*e),
        }
    }
}

impl Runtime {
    /// O contrário de [`Runtime::guarded`]: um trecho nativo longo que não
    /// chama JS (e por isso não vê coleta) não precisa anotar cada valor que
    /// cria; só o resultado.
    pub(crate) fn unrooted<R: Held>(&mut self, f: impl FnOnce(&mut Runtime) -> R) -> R {
        let was = std::mem::replace(&mut self.in_native, false);
        let r = f(self);
        self.in_native = was;
        if was {
            r.held(&mut self.temp_roots);
        }
        r
    }

    /// Uma operação do motor que chama JS no meio e guarda valores em
    /// variáveis do Rust: até ela terminar, `inputs` e tudo que ela criar
    /// ficam vivos. O resultado passa para quem chamou, se for nativo (o
    /// interpretador o põe na própria pilha).
    pub(crate) fn guarded<R: Held>(
        &mut self,
        inputs: &[&dyn Held],
        f: impl FnOnce(&mut Runtime) -> R,
    ) -> R {
        let mark = self.temp_roots.len();
        for i in inputs {
            i.held(&mut self.temp_roots);
        }
        let was = std::mem::replace(&mut self.in_native, true);
        let r = f(self);
        self.in_native = was;
        self.temp_roots.truncate(mark);
        if was {
            r.held(&mut self.temp_roots);
        }
        r
    }

    /// IsCompatiblePropertyDescriptor: `d` poderia ser aplicado sobre `cur`?
    fn compatible(&self, extensible: bool, d: &PropDesc, cur: Option<OwnProp>) -> bool {
        let Some(cur) = cur else { return extensible };
        let a = match cur {
            OwnProp::Data(_, a) | OwnProp::Accessor(_, _, a) => a,
        };
        if a & CONFIGURABLE != 0 {
            return true;
        }
        if d.configurable == Some(true) || d.enumerable.is_some_and(|e| e != (a & ENUMERABLE != 0))
        {
            return false;
        }
        match cur {
            OwnProp::Data(v, _) => {
                !d.is_accessor()
                    && (a & WRITABLE != 0
                        || (d.writable != Some(true)
                            && d.value.map_or(true, |x| self.same_value(x, v))))
            }
            OwnProp::Accessor(g, st, _) => {
                !d.is_data()
                    && d.get.map_or(true, |x| x.same_ref(g))
                    && d.set.map_or(true, |x| x.same_ref(st))
            }
        }
    }

    fn proxy_broke<T>(&mut self, trap: &str, what: &str) -> JsResult<T> {
        Err(self.type_error(&format!("'{trap}' on proxy: {what}")))
    }

    pub(crate) fn is_proxy(&self, o: ObjRef) -> bool {
        matches!(self.heap.obj(o).kind, ObjKind::Proxy(_))
    }

    /// `(alvo, manipulador)`; TypeError se revogado.
    fn proxy_parts(&mut self, o: ObjRef, op: &str) -> JsResult<(ObjRef, Value)> {
        let (t, h) = match &self.heap.obj(o).kind {
            ObjKind::Proxy(p) => (p.target, p.handler),
            _ => return Err(self.type_error("not a proxy")),
        };
        match t {
            Value::Object(t) if h.is_object() || self.host_data(Value::Object(o)).is_some() => {
                Ok((t, h))
            }
            _ => Err(self.type_error(&format!(
                "Cannot perform '{op}' on a proxy that has been revoked"
            ))),
        }
    }

    /// A armadilha `name` do manipulador (ou `None`).
    fn trap(&mut self, handler: Value, name: &str) -> JsResult<Option<Value>> {
        if !handler.is_object() {
            return Ok(None);
        }
        let k = self.heap.key_from_rust(name);
        let mark = self.temp_roots.len();
        self.temp_roots.push(handler);
        let t = self.get_prop(handler, k);
        self.temp_roots.truncate(mark);
        if self.in_native {
            t.held(&mut self.temp_roots);
        }
        let t = t?;
        if t.is_nullish() {
            return Ok(None);
        }
        if !self.is_callable(t) {
            return Err(self.type_error(&format!("'{name}' on proxy: trap is not a function")));
        }
        Ok(Some(t))
    }

    /// Objeto exótico do embutidor: `(alvo, id, operações)`.
    fn exotic(&self, o: ObjRef) -> Option<(ObjRef, u64, ExoticOps)> {
        let ObjKind::Proxy(p) = &self.heap.obj(o).kind else {
            return None;
        };
        let (tag, id) = p.native?;
        let Value::Object(t) = p.target else {
            return None;
        };
        let ops = self.exotics.iter().find(|(x, _)| *x == tag)?.1;
        Some((t, id, ops))
    }

    /// Posição `key` de um objeto simples do embutidor cuja etiqueta tem
    /// [`ExoticOps`]: só os índices são virtuais, e o resto dele continua
    /// no caminho rápido.
    pub(crate) fn host_index(&mut self, o: ObjRef, key: Key) -> Option<Value> {
        let (Key::Index(_), &ObjKind::Host { tag, id }) = (key, &self.heap.obj(o).kind) else {
            return None;
        };
        let ops = self.exotics.iter().find(|(x, _)| *x == tag)?.1;
        let id = id[0] as u64 | (id[1] as u64) << 32;
        self.guarded(&[&o, &key], |rt| {
            Ok(rt.exotic_own(o, id, &ops, key).map(|(v, _)| v))
        })
        .ok()
        .flatten()
    }

    /// Propriedade virtual `key` de um objeto exótico.
    fn exotic_own(
        &mut self,
        t: ObjRef,
        id: u64,
        ops: &ExoticOps,
        key: Key,
    ) -> Option<(Value, bool)> {
        let was = std::mem::replace(&mut self.in_native, true);
        let mark = self.temp_roots.len();
        let r = match key {
            Key::Index(i) => (ops.index)(self, id, i).map(|v| (v, true)),
            Key::Str(s) => ops.named.and_then(|f| {
                if self.has_property(t, key) {
                    return None;
                }
                let name = self.heap.str(s).to_rust();
                f(self, id, &name).map(|v| (v, false))
            }),
            Key::Sym(_) => None,
        };
        self.in_native = was;
        self.temp_roots.truncate(mark);
        if let (true, Some((v, _))) = (was, r) {
            self.temp_roots.push(v);
        }
        r
    }

    fn call_trap(&mut self, f: Value, handler: Value, args: &[Value]) -> JsResult<Value> {
        let mark = self.temp_roots.len();
        self.temp_roots.push(f);
        self.temp_roots.push(handler);
        self.temp_roots.extend_from_slice(args);
        let r = self.call_function(f, handler, args);
        self.temp_roots.truncate(mark);
        if self.in_native {
            r.held(&mut self.temp_roots);
        }
        r
    }

    pub(crate) fn proxy_get(&mut self, o: ObjRef, key: Key, receiver: Value) -> JsResult<Value> {
        self.guarded(&[&o, &key, &receiver], |rt| {
            rt.proxy_get_in(o, key, receiver)
        })
    }

    fn proxy_get_in(&mut self, o: ObjRef, key: Key, receiver: Value) -> JsResult<Value> {
        if let Some((t, id, ops)) = self.exotic(o) {
            return match self.exotic_own(t, id, &ops, key) {
                Some((v, _)) => Ok(v),
                None => self.get_from(t, key, receiver),
            };
        }
        let (t, h) = self.proxy_parts(o, "get")?;
        match self.trap(h, "get")? {
            None => self.get_from(t, key, receiver),
            Some(f) => {
                let k = self.key_to_value(key);
                let v = self.call_trap(f, h, &[Value::Object(t), k, receiver])?;
                // Invariantes: propriedade fixa do alvo não pode "mudar".
                match self.get_own_r(t, key)? {
                    Some(OwnProp::Data(tv, a))
                        if a & (CONFIGURABLE | WRITABLE) == 0 && !self.same_value(v, tv) =>
                    {
                        Err(self.type_error(&format!(
                            "'get' on proxy: property '{}' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value",
                            self.key_display(key)
                        )))
                    }
                    Some(OwnProp::Accessor(g, _, a))
                        if a & CONFIGURABLE == 0 && g.is_undefined() && !v.is_undefined() =>
                    {
                        Err(self.type_error(&format!(
                            "'get' on proxy: property '{}' is a non-configurable accessor property on the proxy target and does not have a getter function, but the trap did not return 'undefined'",
                            self.key_display(key)
                        )))
                    }
                    _ => Ok(v),
                }
            }
        }
    }

    pub(crate) fn proxy_set(
        &mut self,
        o: ObjRef,
        key: Key,
        v: Value,
        receiver: Value,
    ) -> JsResult<bool> {
        self.guarded(&[&o, &key, &v, &receiver], |rt| {
            rt.proxy_set_in(o, key, v, receiver)
        })
    }

    fn proxy_set_in(&mut self, o: ObjRef, key: Key, v: Value, receiver: Value) -> JsResult<bool> {
        if let Some((t, _, _)) = self.exotic(o) {
            // Chegou aqui pela cadeia de protótipos de outro objeto.
            if !matches!(receiver, Value::Object(r) if r == o) {
                return self.set_on(t, key, v, receiver);
            }
            if matches!(key, Key::Index(_)) {
                return Ok(false);
            }
            // Um setter do protótipo recebe o próprio objeto como `this`; a
            // propriedade nova fica no alvo.
            if !self.has_own(t, key) && self.has_property(t, key) {
                let mut cur = Some(t);
                while let Some(c) = cur {
                    if let Some(OwnProp::Accessor(_, s, _)) = self.get_own(c, key) {
                        if s.is_undefined() {
                            return Ok(false);
                        }
                        self.call_function(s, receiver, &[v])?;
                        return Ok(true);
                    }
                    cur = self.heap.obj(c).proto();
                }
            }
            return self.set_on(t, key, v, Value::Object(t));
        }
        let (t, h) = self.proxy_parts(o, "set")?;
        match self.trap(h, "set")? {
            None => self.set_on(t, key, v, receiver),
            Some(f) => {
                let k = self.key_to_value(key);
                let r = self.call_trap(f, h, &[Value::Object(t), k, v, receiver])?;
                if !self.to_boolean(r) {
                    return Ok(false);
                }
                let bad = match self.get_own_r(t, key)? {
                    Some(OwnProp::Data(tv, a)) => {
                        a & (CONFIGURABLE | WRITABLE) == 0 && !self.same_value(v, tv)
                    }
                    Some(OwnProp::Accessor(_, s, a)) => a & CONFIGURABLE == 0 && s.is_undefined(),
                    None => false,
                };
                if bad {
                    return Err(self.type_error(&format!(
                        "'set' on proxy: trap returned truish for property '{}' which exists in the proxy target as a non-configurable and non-writable property",
                        self.key_display(key)
                    )));
                }
                Ok(true)
            }
        }
    }

    pub(crate) fn proxy_has(&mut self, o: ObjRef, key: Key) -> JsResult<bool> {
        self.guarded(&[&o, &key], |rt| rt.proxy_has_in(o, key))
    }

    fn proxy_has_in(&mut self, o: ObjRef, key: Key) -> JsResult<bool> {
        if let Some((t, id, ops)) = self.exotic(o) {
            return Ok(self.exotic_own(t, id, &ops, key).is_some() || self.has_property_r(t, key)?);
        }
        let (t, h) = self.proxy_parts(o, "has")?;
        match self.trap(h, "has")? {
            None => self.has_property_r(t, key),
            Some(f) => {
                let k = self.key_to_value(key);
                let r = self.call_trap(f, h, &[Value::Object(t), k])?;
                if self.to_boolean(r) {
                    return Ok(true);
                }
                if let Some(p) = self.get_own_r(t, key)? {
                    let a = match p {
                        OwnProp::Data(_, a) | OwnProp::Accessor(_, _, a) => a,
                    };
                    if a & CONFIGURABLE == 0 || !self.is_extensible_r(t)? {
                        return Err(self.type_error(&format!(
                            "'has' on proxy: trap returned falsish for property '{}' which exists in the proxy target as non-configurable",
                            self.key_display(key)
                        )));
                    }
                }
                Ok(false)
            }
        }
    }

    pub(crate) fn proxy_delete(&mut self, o: ObjRef, key: Key) -> JsResult<bool> {
        self.guarded(&[&o, &key], |rt| rt.proxy_delete_in(o, key))
    }

    fn proxy_delete_in(&mut self, o: ObjRef, key: Key) -> JsResult<bool> {
        if let Some((t, id, ops)) = self.exotic(o) {
            if self.exotic_own(t, id, &ops, key).is_some() {
                return Ok(false);
            }
            return self.delete_prop_r(t, key);
        }
        let (t, h) = self.proxy_parts(o, "deleteProperty")?;
        match self.trap(h, "deleteProperty")? {
            None => self.delete_prop_r(t, key),
            Some(f) => {
                let k = self.key_to_value(key);
                let r = self.call_trap(f, h, &[Value::Object(t), k])?;
                if !self.to_boolean(r) {
                    return Ok(false);
                }
                if let Some(OwnProp::Data(_, a) | OwnProp::Accessor(_, _, a)) =
                    self.get_own_r(t, key)?
                {
                    if a & CONFIGURABLE == 0 {
                        return Err(self.type_error(&format!(
                            "'deleteProperty' on proxy: trap returned truish for property '{}' which is non-configurable in the proxy target",
                            self.key_display(key)
                        )));
                    }
                    if !self.is_extensible_r(t)? {
                        return Err(self.type_error(&format!(
                            "'deleteProperty' on proxy: trap returned truish for property '{}' but the proxy target is non-extensible",
                            self.key_display(key)
                        )));
                    }
                }
                Ok(true)
            }
        }
    }

    pub(crate) fn proxy_define(&mut self, o: ObjRef, key: Key, d: PropDesc) -> JsResult<bool> {
        self.guarded(&[&o, &key, &d.get, &d.set, &d.value], |rt| {
            rt.proxy_define_in(o, key, d)
        })
    }

    fn proxy_define_in(&mut self, o: ObjRef, key: Key, d: PropDesc) -> JsResult<bool> {
        if let Some((t, _, _)) = self.exotic(o) {
            if matches!(key, Key::Index(_)) {
                return Ok(false);
            }
            return self.define_own(t, key, d);
        }
        let (t, h) = self.proxy_parts(o, "defineProperty")?;
        match self.trap(h, "defineProperty")? {
            None => self.define_own(t, key, d),
            Some(f) => {
                let k = self.key_to_value(key);
                let dv = self.from_prop_desc(&d);
                let r = self.call_trap(f, h, &[Value::Object(t), k, dv])?;
                if !self.to_boolean(r) {
                    return Ok(false);
                }
                let cur = self.get_own_r(t, key)?;
                let extensible = self.is_extensible_r(t)?;
                let fixing = d.configurable == Some(false);
                let what = match cur {
                    None if !extensible => "for adding a property to the non-extensible proxy target",
                    _ if !self.compatible(extensible, &d, cur) => {
                        "for a property which is incompatible with the existing one in the proxy target"
                    }
                    Some(OwnProp::Data(_, a) | OwnProp::Accessor(_, _, a))
                        if fixing && a & CONFIGURABLE != 0 =>
                    {
                        "for defining a non-configurable property which is configurable in the proxy target"
                    }
                    None if fixing => {
                        "for defining a non-configurable property which is non-existent in the proxy target"
                    }
                    Some(OwnProp::Data(_, a))
                        if a & (CONFIGURABLE | WRITABLE) == WRITABLE
                            && d.writable == Some(false) =>
                    {
                        "for defining a non-writable property which is writable in the proxy target"
                    }
                    _ => return Ok(true),
                };
                self.proxy_broke("defineProperty", &format!("trap returned truish {what}"))
            }
        }
    }

    pub(crate) fn proxy_get_own(&mut self, o: ObjRef, key: Key) -> JsResult<Option<OwnProp>> {
        self.guarded(&[&o, &key], |rt| rt.proxy_get_own_in(o, key))
    }

    fn proxy_get_own_in(&mut self, o: ObjRef, key: Key) -> JsResult<Option<OwnProp>> {
        if let Some((t, id, ops)) = self.exotic(o) {
            return match self.exotic_own(t, id, &ops, key) {
                Some((v, indexed)) => Ok(Some(OwnProp::Data(
                    v,
                    if indexed {
                        CONFIGURABLE | ENUMERABLE
                    } else {
                        CONFIGURABLE
                    },
                ))),
                None => self.get_own_r(t, key),
            };
        }
        let (t, h) = self.proxy_parts(o, "getOwnPropertyDescriptor")?;
        match self.trap(h, "getOwnPropertyDescriptor")? {
            None => self.get_own_r(t, key),
            Some(f) => {
                let k = self.key_to_value(key);
                let r = self.call_trap(f, h, &[Value::Object(t), k])?;
                if r.is_undefined() {
                    let a = match self.get_own_r(t, key)? {
                        None => return Ok(None),
                        Some(OwnProp::Data(_, a) | OwnProp::Accessor(_, _, a)) => a,
                    };
                    if a & CONFIGURABLE == 0 || !self.is_extensible_r(t)? {
                        return Err(self.type_error(&format!(
                            "'getOwnPropertyDescriptor' on proxy: trap returned undefined for property '{}' which cannot be missing in the proxy target",
                            self.key_display(key)
                        )));
                    }
                    return Ok(None);
                }
                if !r.is_object() {
                    return Err(self.type_error(
                        "'getOwnPropertyDescriptor' on proxy: trap returned neither object nor undefined",
                    ));
                }
                let cur = self.get_own_r(t, key)?;
                let extensible = self.is_extensible_r(t)?;
                let mut d = self.to_prop_desc(r)?;
                // CompletePropertyDescriptor: o que falta é falso.
                d.enumerable.get_or_insert(false);
                d.configurable.get_or_insert(false);
                if d.is_accessor() {
                    d.get.get_or_insert(Value::Undefined);
                    d.set.get_or_insert(Value::Undefined);
                } else {
                    d.value.get_or_insert(Value::Undefined);
                    d.writable.get_or_insert(false);
                }
                let fake = d.configurable == Some(false)
                    && match cur {
                        None => true,
                        Some(OwnProp::Accessor(_, _, a)) => a & CONFIGURABLE != 0,
                        Some(OwnProp::Data(_, a)) => {
                            a & CONFIGURABLE != 0
                                || (a & WRITABLE != 0 && d.writable == Some(false))
                        }
                    };
                if fake || !self.compatible(extensible, &d, cur) {
                    return Err(self.type_error(&format!(
                        "'getOwnPropertyDescriptor' on proxy: trap returned descriptor for property '{}' that is incompatible with the existing property in the proxy target",
                        self.key_display(key)
                    )));
                }
                let mut a = 0;
                if d.enumerable == Some(true) {
                    a |= ENUMERABLE;
                }
                if d.configurable == Some(true) {
                    a |= CONFIGURABLE;
                }
                if d.is_accessor() {
                    Ok(Some(OwnProp::Accessor(
                        d.get.unwrap_or(Value::Undefined),
                        d.set.unwrap_or(Value::Undefined),
                        a,
                    )))
                } else {
                    if d.writable == Some(true) {
                        a |= WRITABLE;
                    }
                    Ok(Some(OwnProp::Data(d.value.unwrap_or(Value::Undefined), a)))
                }
            }
        }
    }

    pub(crate) fn proxy_own_keys(&mut self, o: ObjRef) -> JsResult<Vec<Key>> {
        self.guarded(&[&o], |rt| rt.proxy_own_keys_in(o))
    }

    fn proxy_own_keys_in(&mut self, o: ObjRef) -> JsResult<Vec<Key>> {
        if let Some((t, id, ops)) = self.exotic(o) {
            let n = (ops.len)(self, id);
            let mut keys: Vec<Key> = (0..n).map(Key::Index).collect();
            if let Some(f) = ops.names {
                for name in f(self, id) {
                    let k = self.heap.key_from_rust(&name);
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
            }
            for (k, _) in self.own_keys_r(t)? {
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
            return Ok(keys);
        }
        let (t, h) = self.proxy_parts(o, "ownKeys")?;
        match self.trap(h, "ownKeys")? {
            None => self.own_keys_only_r(t),
            Some(f) => {
                let r = self.call_trap(f, h, &[Value::Object(t)])?;
                let Value::Object(arr) = r else {
                    return Err(self.type_error("CreateListFromArrayLike called on non-object"));
                };
                let n = crate::builtins::length_of(self, r)? as u32;
                // Lista curta: a busca simples ganha da tabela.
                let mut seen = std::collections::HashSet::new();
                let mut keys: Vec<Key> = Vec::with_capacity((n as usize).min(1 << 16));
                {
                    for i in 0..n {
                        let v = self.get_from(arr, Key::Index(i), r)?;
                        match v {
                            Value::String(_) | Value::Symbol(_) => {
                                let k = self.to_property_key(v)?;
                                let again = match n {
                                    0..=16 => keys.contains(&k),
                                    _ => !seen.insert(k),
                                };
                                if again {
                                    return Err(self.type_error(
                                        "'ownKeys' on proxy: trap returned duplicate entries",
                                    ));
                                }
                                keys.push(k);
                            }
                            _ => {
                                let d = crate::builtins::console::inspect(self, v);
                                return Err(
                                    self.type_error(&format!("{d} is not a valid property name"))
                                );
                            }
                        }
                    }
                }
                self.check_own_keys(t, &keys, &seen)?;
                Ok(keys)
            }
        }
    }

    /// As regras de `ownKeys`: nada fixo do alvo pode faltar e, se ele não
    /// aceita propriedades novas, a lista tem de ser exatamente a dele.
    fn check_own_keys(
        &mut self,
        t: ObjRef,
        keys: &[Key],
        seen: &std::collections::HashSet<Key>,
    ) -> JsResult<()> {
        let extensible = self.is_extensible_r(t)?;
        let mine = self.own_keys_r(t)?;
        let missing = mine.iter().find(|(k, a)| {
            (!extensible || a & CONFIGURABLE == 0)
                && !(if seen.is_empty() {
                    keys.contains(k)
                } else {
                    seen.contains(k)
                })
        });
        if let Some(&(k, _)) = missing {
            let k = self.key_display(k);
            return self.proxy_broke("ownKeys", &format!("trap result did not include '{k}'"));
        }
        if !extensible && keys.len() != mine.len() {
            return self.proxy_broke(
                "ownKeys",
                "trap returned extra keys but proxy target is non-extensible",
            );
        }
        Ok(())
    }

    pub(crate) fn proxy_get_proto(&mut self, o: ObjRef) -> JsResult<Option<ObjRef>> {
        self.guarded(&[&o], |rt| rt.proxy_get_proto_in(o))
    }

    fn proxy_get_proto_in(&mut self, o: ObjRef) -> JsResult<Option<ObjRef>> {
        let (t, h) = self.proxy_parts(o, "getPrototypeOf")?;
        match self.trap(h, "getPrototypeOf")? {
            None => self.get_proto_r(t),
            Some(f) => {
                let p = match self.call_trap(f, h, &[Value::Object(t)])? {
                    Value::Object(p) => Some(p),
                    Value::Null => None,
                    _ => {
                        return self
                            .proxy_broke("getPrototypeOf", "trap returned neither object nor null")
                    }
                };
                if !self.is_extensible_r(t)? && self.get_proto_r(t)? != p {
                    return self.proxy_broke(
                        "getPrototypeOf",
                        "proxy target is non-extensible but the trap did not return its actual prototype",
                    );
                }
                Ok(p)
            }
        }
    }

    pub(crate) fn proxy_set_proto(&mut self, o: ObjRef, p: Value) -> JsResult<bool> {
        self.guarded(&[&o, &p], |rt| rt.proxy_set_proto_in(o, p))
    }

    fn proxy_set_proto_in(&mut self, o: ObjRef, p: Value) -> JsResult<bool> {
        let (t, h) = self.proxy_parts(o, "setPrototypeOf")?;
        match self.trap(h, "setPrototypeOf")? {
            None => self.set_proto_r(t, p),
            Some(f) => {
                let r = self.call_trap(f, h, &[Value::Object(t), p])?;
                if !self.to_boolean(r) {
                    return Ok(false);
                }
                if !self.is_extensible_r(t)? && self.get_proto_r(t)? != p.as_object() {
                    return self.proxy_broke(
                        "setPrototypeOf",
                        "trap returned truish for setting a new prototype on the non-extensible proxy target",
                    );
                }
                Ok(true)
            }
        }
    }

    pub(crate) fn proxy_is_extensible(&mut self, o: ObjRef) -> JsResult<bool> {
        self.guarded(&[&o], |rt| rt.proxy_is_extensible_in(o))
    }

    fn proxy_is_extensible_in(&mut self, o: ObjRef) -> JsResult<bool> {
        let (t, h) = self.proxy_parts(o, "isExtensible")?;
        match self.trap(h, "isExtensible")? {
            None => self.is_extensible_r(t),
            Some(f) => {
                let r = self.call_trap(f, h, &[Value::Object(t)])?;
                let r = self.to_boolean(r);
                if self.is_extensible_r(t)? != r {
                    return self.proxy_broke(
                        "isExtensible",
                        &format!("trap result does not reflect extensibility of proxy target (which is '{}')", !r),
                    );
                }
                Ok(r)
            }
        }
    }

    pub(crate) fn proxy_prevent_extensions(&mut self, o: ObjRef) -> JsResult<bool> {
        self.guarded(&[&o], |rt| rt.proxy_prevent_extensions_in(o))
    }

    fn proxy_prevent_extensions_in(&mut self, o: ObjRef) -> JsResult<bool> {
        let (t, h) = self.proxy_parts(o, "preventExtensions")?;
        match self.trap(h, "preventExtensions")? {
            None => self.prevent_extensions_r(t),
            Some(f) => {
                let r = self.call_trap(f, h, &[Value::Object(t)])?;
                let r = self.to_boolean(r);
                if r && self.is_extensible_r(t)? {
                    return self.proxy_broke(
                        "preventExtensions",
                        "trap returned truish but the proxy target is extensible",
                    );
                }
                Ok(r)
            }
        }
    }

    pub(crate) fn proxy_call(&mut self, o: ObjRef, this: Value, args: &[Value]) -> JsResult<Value> {
        self.guarded(&[&o, &this], |rt| rt.proxy_call_in(o, this, args))
    }

    fn proxy_call_in(&mut self, o: ObjRef, this: Value, args: &[Value]) -> JsResult<Value> {
        let (t, h) = self.proxy_parts(o, "apply")?;
        match self.trap(h, "apply")? {
            None => self.call_function(Value::Object(t), this, args),
            Some(f) => {
                let arr = Value::Object(self.alloc_array(args.to_vec()));
                self.call_trap(f, h, &[Value::Object(t), this, arr])
            }
        }
    }

    pub(crate) fn proxy_construct(
        &mut self,
        o: ObjRef,
        args: &[Value],
        nt: Value,
    ) -> JsResult<Value> {
        self.guarded(&[&o, &nt], |rt| rt.proxy_construct_in(o, args, nt))
    }

    fn proxy_construct_in(&mut self, o: ObjRef, args: &[Value], nt: Value) -> JsResult<Value> {
        let (t, h) = self.proxy_parts(o, "construct")?;
        match self.trap(h, "construct")? {
            None => self.construct_with(Value::Object(t), args, nt),
            Some(f) => {
                let arr = Value::Object(self.alloc_array(args.to_vec()));
                let r = self.call_trap(f, h, &[Value::Object(t), arr, nt])?;
                if !r.is_object() {
                    return Err(self.type_error("proxy [[Construct]] must return an object"));
                }
                Ok(r)
            }
        }
    }

    // ------------------------------------------- operações falíveis

    /// [[GetOwnProperty]].
    /// `IsArray`: atravessa proxies (TypeError se revogado).
    pub(crate) fn is_array_r(&mut self, v: Value) -> JsResult<bool> {
        let Value::Object(mut o) = v else {
            return Ok(false);
        };
        loop {
            match &self.heap.obj(o).kind {
                ObjKind::Array => return Ok(true),
                ObjKind::Proxy(p) if p.native.is_some() => return Ok(false),
                ObjKind::Proxy(_) => o = self.proxy_parts(o, "IsArray")?.0,
                _ => return Ok(false),
            }
        }
    }

    pub(crate) fn get_own_r(&mut self, o: ObjRef, key: Key) -> JsResult<Option<OwnProp>> {
        if self.is_proxy(o) {
            return self.proxy_get_own(o, key);
        }
        Ok(self.get_own(o, key))
    }

    /// [[HasProperty]].
    pub(crate) fn has_property_r(&mut self, o: ObjRef, key: Key) -> JsResult<bool> {
        let mut cur = Some(o);
        while let Some(c) = cur {
            if self.is_proxy(c) {
                return self.proxy_has(c, key);
            }
            if self.has_own(c, key) {
                return Ok(true);
            }
            cur = self.heap.obj(c).proto();
        }
        Ok(false)
    }

    /// [[Delete]].
    pub(crate) fn delete_prop_r(&mut self, o: ObjRef, key: Key) -> JsResult<bool> {
        if self.is_proxy(o) {
            return self.proxy_delete(o, key);
        }
        Ok(self.delete_prop(o, key))
    }

    /// [[OwnPropertyKeys]] com atributos (num Proxy, os atributos vêm da
    /// armadilha `getOwnPropertyDescriptor`; chaves sem descritor saem).
    pub(crate) fn own_keys_r(&mut self, o: ObjRef) -> JsResult<Vec<(Key, u8)>> {
        if !self.is_proxy(o) {
            return Ok(self.own_keys_attrs(o));
        }
        let mut attrs = Vec::new();
        let keys = self.guarded(&[&o], |rt| {
            let keys = rt.proxy_own_keys(o)?;
            let mut kept = Vec::with_capacity(keys.len());
            for k in keys {
                match rt.proxy_get_own(o, k)? {
                    Some(OwnProp::Data(_, a)) | Some(OwnProp::Accessor(_, _, a)) => {
                        kept.push(k);
                        attrs.push(a);
                    }
                    None => {}
                }
            }
            Ok(kept)
        })?;
        Ok(keys.into_iter().zip(attrs).collect())
    }

    /// Só as chaves (sem consultar descritores num Proxy).
    pub(crate) fn own_keys_only_r(&mut self, o: ObjRef) -> JsResult<Vec<Key>> {
        if self.is_proxy(o) {
            return self.proxy_own_keys(o);
        }
        Ok(self.own_keys_attrs(o).into_iter().map(|(k, _)| k).collect())
    }

    /// O valor de uma propriedade própria, se ela ainda existir e for
    /// enumerável (um getter anterior pode tê-la apagado).
    pub(crate) fn read_enumerable(&mut self, o: ObjRef, key: Key) -> JsResult<Option<Value>> {
        let (a, data) = match self.get_own_r(o, key)? {
            Some(OwnProp::Data(v, a)) => (a, Some(v)),
            Some(OwnProp::Accessor(_, _, a)) => (a, None),
            None => return Ok(None),
        };
        if a & ENUMERABLE == 0 {
            return Ok(None);
        }
        match data {
            Some(v) if !self.is_proxy(o) => Ok(Some(v)),
            _ => self.get_from(o, key, Value::Object(o)).map(Some),
        }
    }

    /// [[GetPrototypeOf]].
    pub(crate) fn get_proto_r(&mut self, o: ObjRef) -> JsResult<Option<ObjRef>> {
        if self.is_proxy(o) {
            return self.proxy_get_proto(o);
        }
        Ok(self.heap.obj(o).proto())
    }

    /// [[SetPrototypeOf]] (recusa ciclos e objetos não extensíveis).
    pub(crate) fn set_proto_r(&mut self, o: ObjRef, p: Value) -> JsResult<bool> {
        if self.is_proxy(o) {
            return self.proxy_set_proto(o, p);
        }
        let np = match p {
            Value::Object(x) => Some(x),
            Value::Null => None,
            _ => return Err(self.type_error("Object prototype may only be an Object or null")),
        };
        if self.heap.obj(o).proto() == np {
            return Ok(true);
        }
        if !self.heap.obj(o).extensible() {
            return Ok(false);
        }
        let mut cur = np;
        while let Some(c) = cur {
            if c == o {
                return Ok(false);
            }
            if self.is_proxy(c) {
                break;
            }
            cur = self.heap.obj(c).proto();
        }
        self.heap.obj_mut(o).set_proto(np);
        self.heap.epoch = self.heap.epoch.wrapping_add(1);
        Ok(true)
    }

    pub(crate) fn is_extensible_r(&mut self, o: ObjRef) -> JsResult<bool> {
        if self.is_proxy(o) {
            return self.proxy_is_extensible(o);
        }
        Ok(self.heap.obj(o).extensible())
    }

    pub(crate) fn prevent_extensions_r(&mut self, o: ObjRef) -> JsResult<bool> {
        if self.is_proxy(o) {
            return self.proxy_prevent_extensions(o);
        }
        self.heap.obj_mut(o).set_extensible(false);
        Ok(true)
    }

    /// Descritor JS → `PropDesc` (ToPropertyDescriptor).
    pub(crate) fn to_prop_desc(&mut self, v: Value) -> JsResult<PropDesc> {
        if !v.is_object() {
            let d = crate::builtins::console::inspect(self, v);
            return Err(self.type_error(&format!("Property description must be an object: {d}")));
        }
        let mut d = PropDesc::default();
        let Value::Object(o) = v else {
            return Ok(d);
        };
        for (name, field) in [
            ("enumerable", 0),
            ("configurable", 1),
            ("value", 2),
            ("writable", 3),
            ("get", 4),
            ("set", 5),
        ] {
            let k = self.heap.key_from_rust(name);
            if !self.has_property_r(o, k)? {
                continue;
            }
            let x = self.get_prop(v, k)?;
            match field {
                0 => d.enumerable = Some(self.to_boolean(x)),
                1 => d.configurable = Some(self.to_boolean(x)),
                2 => d.value = Some(x),
                3 => d.writable = Some(self.to_boolean(x)),
                4 | 5 => {
                    if !x.is_undefined() && !self.is_callable(x) {
                        let what = if field == 4 { "Getter" } else { "Setter" };
                        let ds = crate::builtins::console::inspect(self, x);
                        return Err(self.type_error(&format!("{what} must be a function: {ds}")));
                    }
                    if field == 4 {
                        d.get = Some(x);
                    } else {
                        d.set = Some(x);
                    }
                }
                _ => {}
            }
        }
        if (d.get.is_some() || d.set.is_some()) && (d.value.is_some() || d.writable.is_some()) {
            return Err(self.type_error(
                "Invalid property descriptor. Cannot both specify accessors and a value or writable attribute",
            ));
        }
        Ok(d)
    }

    /// `PropDesc` → objeto descritor (FromPropertyDescriptor).
    pub(crate) fn from_prop_desc(&mut self, d: &PropDesc) -> Value {
        let o = self.alloc_obj(crate::heap::Object::new(
            self.realm.object_proto,
            ObjKind::Ordinary,
        ));
        let put = |rt: &mut Runtime, name: &str, v: Value| {
            let k = rt.heap.key_from_rust(name);
            rt.heap.add_prop(o, k, v, crate::heap::DEFAULT_ATTRS);
        };
        if let Some(v) = d.value {
            put(self, "value", v);
        }
        if let Some(w) = d.writable {
            put(self, "writable", Value::Bool(w));
        }
        if let Some(g) = d.get {
            put(self, "get", g);
        }
        if let Some(s) = d.set {
            put(self, "set", s);
        }
        if let Some(e) = d.enumerable {
            put(self, "enumerable", Value::Bool(e));
        }
        if let Some(c) = d.configurable {
            put(self, "configurable", Value::Bool(c));
        }
        Value::Object(o)
    }

    /// `OwnProp` → objeto descritor.
    pub(crate) fn own_prop_to_desc(&mut self, p: OwnProp) -> Value {
        let d = match p {
            OwnProp::Data(v, a) => PropDesc::data(v, a),
            OwnProp::Accessor(g, s, a) => PropDesc {
                get: Some(g),
                set: Some(s),
                enumerable: Some(a & ENUMERABLE != 0),
                configurable: Some(a & CONFIGURABLE != 0),
                ..PropDesc::default()
            },
        };
        self.from_prop_desc(&d)
    }
}
