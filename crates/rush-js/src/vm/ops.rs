//! Conversões e operadores com a semântica do ECMAScript (ToPrimitive,
//! ToNumber, ToString, igualdades, `+`, comparação, `instanceof`).

use crate::heap::{ObjKind, Object};
use crate::numconv;
use crate::string::JsString;
use crate::value::{number_index, Key, ObjRef, StrRef, Value};

use super::{JsResult, Runtime};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hint {
    Default,
    Number,
    String,
}

impl Runtime {
    pub(crate) fn to_boolean(&self, v: Value) -> bool {
        match v {
            Value::Undefined | Value::Null | Value::Empty => false,
            Value::Bool(b) => b,
            Value::Number(n) => !(n == 0.0 || n.is_nan()),
            Value::String(s) => !self.heap.str(s).is_empty(),
            Value::Symbol(_) | Value::Object(_) => true,
        }
    }

    pub(crate) fn is_callable(&self, v: Value) -> bool {
        match v {
            Value::Object(o) => self.heap.obj(o).is_callable(),
            _ => false,
        }
    }

    pub(crate) fn is_constructor(&self, v: Value) -> bool {
        match v {
            Value::Object(o) => match &self.heap.obj(o).kind {
                ObjKind::Function(c) => matches!(
                    c.ctor,
                    crate::heap::CtorKind::Normal
                        | crate::heap::CtorKind::Base
                        | crate::heap::CtorKind::Derived
                ),
                ObjKind::Native(n) => n.ctor,
                ObjKind::Bound(b) => self.is_constructor(Value::Object(b.target)),
                _ => false,
            },
            _ => false,
        }
    }

    pub(crate) fn typeof_str(&self, v: Value) -> StrRef {
        let i = match v {
            Value::Undefined | Value::Empty => 0,
            Value::Null => 1,
            Value::Bool(_) => 2,
            Value::Number(_) => 3,
            Value::String(_) => 4,
            Value::Symbol(_) => 5,
            Value::Object(o) => {
                if self.heap.obj(o).is_callable() {
                    6
                } else {
                    1
                }
            }
        };
        self.atoms.typeofs[i]
    }

    /// ToPrimitive.
    pub(crate) fn to_primitive(&mut self, v: Value, hint: Hint) -> JsResult<Value> {
        let Value::Object(_) = v else { return Ok(v) };
        let tp = Key::Sym(self.syms.to_primitive);
        let exotic = self.get_prop(v, tp)?;
        if !exotic.is_nullish() {
            let h = match hint {
                Hint::Default => "default",
                Hint::Number => "number",
                Hint::String => "string",
            };
            let hs = self.str_value(h);
            let r = self.call_function(exotic, v, &[hs])?;
            if r.is_object() {
                return Err(self.type_error("Cannot convert object to primitive value"));
            }
            return Ok(r);
        }
        let order = if hint == Hint::String {
            [self.atoms.to_string, self.atoms.value_of]
        } else {
            [self.atoms.value_of, self.atoms.to_string]
        };
        for k in order {
            let m = self.get_prop(v, k)?;
            if self.is_callable(m) {
                let r = self.call_function(m, v, &[])?;
                if !r.is_object() {
                    return Ok(r);
                }
            }
        }
        Err(self.type_error("Cannot convert object to primitive value"))
    }

    pub(crate) fn to_number(&mut self, v: Value) -> JsResult<f64> {
        Ok(match v {
            Value::Number(n) => n,
            Value::Undefined | Value::Empty => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(b) => b as u8 as f64,
            Value::String(s) => self.string_to_number(s),
            Value::Symbol(_) => {
                return Err(self.type_error("Cannot convert a Symbol value to a number"))
            }
            Value::Object(_) => {
                let p = self.to_primitive(v, Hint::Number)?;
                return self.to_number(p);
            }
        })
    }

    pub(crate) fn string_to_number(&self, s: StrRef) -> f64 {
        let js = self.heap.str(s);
        if let Some(a) = js.as_ascii() {
            // Caminho rápido: inteiro decimal curto.
            let b = a.as_bytes();
            if !b.is_empty() && b.len() <= 9 && b.iter().all(|c| c.is_ascii_digit()) {
                return b.iter().fold(0u32, |n, c| n * 10 + (c - b'0') as u32) as f64;
            }
        }
        numconv::string_to_number(&js.to_units())
    }

    pub(crate) fn to_int32(&mut self, v: Value) -> JsResult<i32> {
        match v {
            Value::Number(n) => Ok(numconv::to_int32(n)),
            _ => Ok(numconv::to_int32(self.to_number(v)?)),
        }
    }

    pub(crate) fn to_uint32(&mut self, v: Value) -> JsResult<u32> {
        Ok(numconv::to_uint32(self.to_number(v)?))
    }

    /// ToIntegerOrInfinity.
    pub(crate) fn to_integer(&mut self, v: Value) -> JsResult<f64> {
        let n = self.to_number(v)?;
        if n.is_nan() {
            return Ok(0.0);
        }
        Ok(n.trunc())
    }

    pub(crate) fn number_to_str(&mut self, n: f64) -> StrRef {
        if let Some(i) = number_index(n) {
            if i < 10 {
                let s = self.heap.intern_str(&i.to_string());
                self.root_if_native(Value::String(s));
                return s;
            }
        }
        let s = numconv::number_to_string(n);
        self.alloc_str(JsString::from_latin1(s.into_bytes()))
    }

    /// ToString.
    pub(crate) fn to_string(&mut self, v: Value) -> JsResult<StrRef> {
        Ok(match v {
            Value::String(s) => s,
            Value::Number(n) => self.number_to_str(n),
            Value::Undefined | Value::Empty => self.atoms.typeofs[0],
            Value::Null => self.heap.intern_pinned("null"),
            Value::Bool(true) => self.heap.intern_pinned("true"),
            Value::Bool(false) => self.heap.intern_pinned("false"),
            Value::Symbol(_) => {
                return Err(self.type_error("Cannot convert a Symbol value to a string"))
            }
            Value::Object(_) => {
                let p = self.to_primitive(v, Hint::String)?;
                return self.to_string(p);
            }
        })
    }

    /// ToString para texto Rust.
    pub(crate) fn to_rust(&mut self, v: Value) -> JsResult<String> {
        let s = self.to_string(v)?;
        Ok(self.heap.str(s).to_rust())
    }

    pub(crate) fn to_object(&mut self, v: Value) -> JsResult<ObjRef> {
        let (proto, kind) = match v {
            Value::Object(o) => return Ok(o),
            Value::Undefined | Value::Null | Value::Empty => {
                return Err(self.type_error("Cannot convert undefined or null to object"))
            }
            Value::Bool(b) => (self.realm.boolean_proto, ObjKind::Boolean(b)),
            Value::Number(n) => (self.realm.number_proto, ObjKind::Number(n)),
            Value::String(s) => (self.realm.string_proto, ObjKind::String(s)),
            Value::Symbol(s) => (self.realm.symbol_proto, ObjKind::Symbol(s)),
        };
        Ok(self.alloc_obj(Object::new(proto, kind)))
    }

    pub(crate) fn to_property_key(&mut self, v: Value) -> JsResult<Key> {
        Ok(match v {
            Value::String(s) => self.heap.key_from_str(s),
            Value::Number(n) => match number_index(n) {
                Some(i) => Key::Index(i),
                None => {
                    let s = numconv::number_to_string(n);
                    Key::Str(self.heap.intern_str(&s))
                }
            },
            Value::Symbol(s) => Key::Sym(s),
            Value::Object(_) => {
                let p = self.to_primitive(v, Hint::String)?;
                return self.to_property_key(p);
            }
            _ => {
                let s = self.to_string(v)?;
                self.heap.key_from_str(s)
            }
        })
    }

    pub(crate) fn strict_equals(&self, a: Value, b: Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => x == y,
            (Value::String(x), Value::String(y)) => self.heap.strings_equal(x, y),
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Object(x), Value::Object(y)) => x == y,
            (Value::Symbol(x), Value::Symbol(y)) => x == y,
            _ => false,
        }
    }

    pub(crate) fn same_value_zero(&self, a: Value, b: Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => x == y || (x.is_nan() && y.is_nan()),
            _ => self.strict_equals(a, b),
        }
    }

    pub(crate) fn same_value(&self, a: Value, b: Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => {
                if x.is_nan() && y.is_nan() {
                    return true;
                }
                x == y && x.is_sign_negative() == y.is_sign_negative()
            }
            _ => self.strict_equals(a, b),
        }
    }

    pub(crate) fn loose_equals(&mut self, a: Value, b: Value) -> JsResult<bool> {
        Ok(match (a, b) {
            (Value::Undefined | Value::Null, Value::Undefined | Value::Null) => true,
            (Value::Undefined | Value::Null, _) | (_, Value::Undefined | Value::Null) => false,
            (Value::Number(x), Value::String(s)) => x == self.string_to_number(s),
            (Value::String(s), Value::Number(y)) => self.string_to_number(s) == y,
            (Value::Bool(x), _) => return self.loose_equals(Value::Number(x as u8 as f64), b),
            (_, Value::Bool(y)) => return self.loose_equals(a, Value::Number(y as u8 as f64)),
            (Value::Object(_), Value::Object(_)) => self.strict_equals(a, b),
            (Value::Object(_), _) => {
                let mark = self.temp_roots.len();
                let p = self.to_primitive(a, Hint::Default);
                let r = match p {
                    Ok(p) => {
                        self.temp_roots.push(p);
                        self.loose_equals(p, b)
                    }
                    Err(e) => Err(e),
                };
                self.temp_roots.truncate(mark);
                return r;
            }
            (_, Value::Object(_)) => {
                let mark = self.temp_roots.len();
                let p = self.to_primitive(b, Hint::Default);
                let r = match p {
                    Ok(p) => {
                        self.temp_roots.push(p);
                        self.loose_equals(a, p)
                    }
                    Err(e) => Err(e),
                };
                self.temp_roots.truncate(mark);
                return r;
            }
            _ => self.strict_equals(a, b),
        })
    }

    pub(crate) fn concat_strings(&mut self, a: StrRef, b: StrRef) -> Value {
        let ja = self.heap.str(a);
        if ja.is_empty() {
            return Value::String(b);
        }
        let jb = self.heap.str(b);
        if jb.is_empty() {
            return Value::String(a);
        }
        let s = ja.concat(jb);
        Value::String(self.alloc_str(s))
    }

    /// Operador `+`.
    pub(crate) fn add(&mut self, a: Value, b: Value) -> JsResult<Value> {
        if let (Value::Number(x), Value::Number(y)) = (a, b) {
            return Ok(Value::Number(x + y));
        }
        if let (Value::String(x), Value::String(y)) = (a, b) {
            return Ok(self.concat_strings(x, y));
        }
        let mark = self.temp_roots.len();
        let r = self.add_slow(a, b);
        self.temp_roots.truncate(mark);
        r
    }

    fn add_slow(&mut self, a: Value, b: Value) -> JsResult<Value> {
        let pa = self.to_primitive(a, Hint::Default)?;
        self.temp_roots.push(pa);
        let pb = self.to_primitive(b, Hint::Default)?;
        self.temp_roots.push(pb);
        if matches!(pa, Value::String(_)) || matches!(pb, Value::String(_)) {
            let sa = self.to_string(pa)?;
            self.temp_roots.push(Value::String(sa));
            let sb = self.to_string(pb)?;
            return Ok(self.concat_strings(sa, sb));
        }
        let x = self.to_number(pa)?;
        let y = self.to_number(pb)?;
        Ok(Value::Number(x + y))
    }

    /// Comparação abstrata `a < b`; `None` = undefined (NaN envolvido).
    pub(crate) fn less_than(
        &mut self,
        a: Value,
        b: Value,
        left_first: bool,
    ) -> JsResult<Option<bool>> {
        if let (Value::Number(x), Value::Number(y)) = (a, b) {
            return Ok(if x.is_nan() || y.is_nan() {
                None
            } else {
                Some(x < y)
            });
        }
        let mark = self.temp_roots.len();
        let r = self.less_than_slow(a, b, left_first);
        self.temp_roots.truncate(mark);
        r
    }

    fn less_than_slow(&mut self, a: Value, b: Value, left_first: bool) -> JsResult<Option<bool>> {
        let (pa, pb) = if left_first {
            let pa = self.to_primitive(a, Hint::Number)?;
            self.temp_roots.push(pa);
            let pb = self.to_primitive(b, Hint::Number)?;
            (pa, pb)
        } else {
            let pb = self.to_primitive(b, Hint::Number)?;
            self.temp_roots.push(pb);
            let pa = self.to_primitive(a, Hint::Number)?;
            (pa, pb)
        };
        if let (Value::String(x), Value::String(y)) = (pa, pb) {
            let o = self.heap.str(x).compare(self.heap.str(y));
            return Ok(Some(o == std::cmp::Ordering::Less));
        }
        let x = self.to_number(pa)?;
        let y = self.to_number(pb)?;
        Ok(if x.is_nan() || y.is_nan() {
            None
        } else {
            Some(x < y)
        })
    }

    /// `v instanceof target`.
    pub(crate) fn instance_of(&mut self, v: Value, target: Value) -> JsResult<bool> {
        if !target.is_object() {
            return Err(self.type_error("Right-hand side of 'instanceof' is not an object"));
        }
        let hi = Key::Sym(self.syms.has_instance);
        let h = self.get_prop(target, hi)?;
        if !h.is_nullish() {
            let r = self.call_function(h, target, &[v])?;
            return Ok(self.to_boolean(r));
        }
        if !self.is_callable(target) {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        }
        self.ordinary_has_instance(target, v)
    }

    pub(crate) fn ordinary_has_instance(&mut self, c: Value, v: Value) -> JsResult<bool> {
        let Value::Object(co) = c else {
            return Ok(false);
        };
        if let ObjKind::Bound(b) = &self.heap.obj(co).kind {
            let t = Value::Object(b.target);
            return self.instance_of(v, t);
        }
        let Value::Object(mut o) = v else {
            return Ok(false);
        };
        let pk = self.atoms.prototype;
        let proto = self.get_prop(c, pk)?;
        let Value::Object(p) = proto else {
            return Err(self.type_error("Function has non-object prototype in instanceof check"));
        };
        loop {
            match self.heap.obj(o).proto {
                Some(x) if x == p => return Ok(true),
                Some(x) => o = x,
                None => return Ok(false),
            }
        }
    }
}
