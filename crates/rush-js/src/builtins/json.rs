//! `JSON.parse` e `JSON.stringify`.

use crate::heap::{ObjKind, CONFIGURABLE, ENUMERABLE};
use crate::numconv;
use crate::string::JsString;
use crate::value::{Key, ObjRef, Value};
use crate::vm::Runtime;

use super::{arg, method, new_plain, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let j = new_plain(rt, op);
    method(rt, j, "parse", parse, 2);
    method(rt, j, "stringify", stringify, 3);
    let tag = Key::Sym(rt.syms.to_string_tag);
    let tv = rt.heap.intern_pinned("JSON");
    rt.define_data(j, tag, Value::String(tv), CONFIGURABLE);
    let g = rt.global_obj();
    super::hidden(rt, g, "JSON", Value::Object(j));
}

// ------------------------------------------------------------------ parse

struct Parser<'a> {
    s: &'a [u16],
    i: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while let Some(&c) = self.s.get(self.i) {
            if c == 0x20 || c == 0x09 || c == 0x0A || c == 0x0D {
                self.i += 1;
            } else {
                break;
            }
        }
    }

    fn err(&self, rt: &mut Runtime) -> Value {
        match self.s.get(self.i) {
            None => rt.syntax_error("Unexpected end of JSON input"),
            Some(&c) => {
                let ch = char::from_u32(c as u32).unwrap_or('\u{FFFD}');
                rt.syntax_error(&format!(
                    "Unexpected token '{ch}' in JSON at position {}",
                    self.i
                ))
            }
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.s.get(self.i) == Some(&(c as u16)) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn lit(&mut self, word: &str) -> bool {
        let w: Vec<u16> = word.encode_utf16().collect();
        if self.s.len() >= self.i + w.len() && self.s[self.i..self.i + w.len()] == w[..] {
            self.i += w.len();
            true
        } else {
            false
        }
    }

    fn value(&mut self, rt: &mut Runtime, depth: u32) -> Result<Value, Value> {
        if depth > 5000 {
            return Err(rt.range_error("Maximum call stack size exceeded"));
        }
        self.ws();
        let Some(&c) = self.s.get(self.i) else {
            return Err(self.err(rt));
        };
        match c {
            0x7B => {
                self.i += 1;
                let op = rt.realm.object_proto;
                let o = new_plain(rt, op);
                self.ws();
                if self.eat(b'}') {
                    return Ok(Value::Object(o));
                }
                loop {
                    self.ws();
                    if self.s.get(self.i) != Some(&0x22) {
                        return Err(self.err(rt));
                    }
                    let k = self.string(rt)?;
                    let key = match k {
                        Value::String(s) => rt.heap.key_from_str(s),
                        _ => unreachable!(),
                    };
                    self.ws();
                    if !self.eat(b':') {
                        return Err(self.err(rt));
                    }
                    let v = self.value(rt, depth + 1)?;
                    rt.create_data_prop(o, key, v)?;
                    self.ws();
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b'}') {
                        return Ok(Value::Object(o));
                    }
                    return Err(self.err(rt));
                }
            }
            0x5B => {
                self.i += 1;
                let a = rt.alloc_array(Vec::new());
                self.ws();
                if self.eat(b']') {
                    return Ok(Value::Object(a));
                }
                loop {
                    let v = self.value(rt, depth + 1)?;
                    rt.heap.obj_mut(a).elements_mut().push(v);
                    self.ws();
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b']') {
                        return Ok(Value::Object(a));
                    }
                    return Err(self.err(rt));
                }
            }
            0x22 => self.string(rt),
            0x74 if self.lit("true") => Ok(Value::Bool(true)),
            0x66 if self.lit("false") => Ok(Value::Bool(false)),
            0x6E if self.lit("null") => Ok(Value::Null),
            0x2D | 0x30..=0x39 => self.number(rt),
            _ => Err(self.err(rt)),
        }
    }

    fn number(&mut self, rt: &mut Runtime) -> Result<Value, Value> {
        let start = self.i;
        self.eat(b'-');
        let digit = |p: &Self| p.s.get(p.i).is_some_and(|&c| (0x30..=0x39).contains(&c));
        if self.eat(b'0') {
            // Zero à esquerda não pode ter mais dígitos.
        } else if digit(self) {
            while digit(self) {
                self.i += 1;
            }
        } else {
            return Err(self.err(rt));
        }
        if self.eat(b'.') {
            if !digit(self) {
                return Err(self.err(rt));
            }
            while digit(self) {
                self.i += 1;
            }
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if !digit(self) {
                return Err(self.err(rt));
            }
            while digit(self) {
                self.i += 1;
            }
        }
        let txt: String = self.s[start..self.i]
            .iter()
            .map(|&c| c as u8 as char)
            .collect();
        Ok(Value::Number(txt.parse::<f64>().unwrap_or(f64::NAN)))
    }

    fn string(&mut self, rt: &mut Runtime) -> Result<Value, Value> {
        self.i += 1;
        let mut out: Vec<u16> = Vec::new();
        loop {
            let Some(&c) = self.s.get(self.i) else {
                return Err(rt.syntax_error("Unterminated string in JSON"));
            };
            self.i += 1;
            match c {
                0x22 => break,
                0x5C => {
                    let Some(&e) = self.s.get(self.i) else {
                        return Err(self.err(rt));
                    };
                    self.i += 1;
                    match e {
                        0x22 | 0x5C | 0x2F => out.push(e),
                        0x62 => out.push(8),
                        0x66 => out.push(12),
                        0x6E => out.push(10),
                        0x72 => out.push(13),
                        0x74 => out.push(9),
                        0x75 => {
                            let mut v = 0u16;
                            for _ in 0..4 {
                                let d = self
                                    .s
                                    .get(self.i)
                                    .and_then(|&h| char::from_u32(h as u32))
                                    .and_then(|h| h.to_digit(16));
                                let Some(d) = d else {
                                    return Err(self.err(rt));
                                };
                                v = v * 16 + d as u16;
                                self.i += 1;
                            }
                            out.push(v);
                        }
                        _ => {
                            self.i -= 1;
                            return Err(self.err(rt));
                        }
                    }
                }
                c if c < 0x20 => {
                    self.i -= 1;
                    return Err(self.err(rt));
                }
                c => out.push(c),
            }
        }
        if out.is_empty() {
            return Ok(Value::String(rt.atoms.empty));
        }
        Ok(Value::String(rt.alloc_str(JsString::from_units(out))))
    }
}

fn parse(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let s = rt.to_string(arg(args, 0))?;
    let units = rt.heap.str(s).to_units();
    let mut p = Parser { s: &units, i: 0 };
    let v = p.value(rt, 0)?;
    p.ws();
    if p.i < units.len() {
        return Err(p.err(rt));
    }
    let reviver = arg(args, 1);
    if rt.is_callable(reviver) {
        let op = rt.realm.object_proto;
        let root = new_plain(rt, op);
        let ek = Key::Str(rt.atoms.empty);
        rt.create_data_prop(root, ek, v)?;
        return internalize(rt, root, ek, reviver);
    }
    Ok(v)
}

fn internalize(rt: &mut Runtime, holder: ObjRef, key: Key, reviver: Value) -> NResult {
    let val = rt.get_from(holder, key, Value::Object(holder))?;
    if let Value::Object(o) = val {
        let keys: Vec<Key> = if rt.heap.obj(o).is_array() {
            let n = rt.heap.obj(o).elements().len();
            (0..n as u32).map(Key::Index).collect()
        } else {
            rt.own_enum_string_keys(o)
        };
        for k in keys {
            let nv = internalize(rt, o, k, reviver)?;
            if nv.is_undefined() {
                rt.delete_prop(o, k);
            } else {
                rt.create_data_prop(o, k, nv)?;
            }
        }
    }
    let kv = rt.key_to_value(key);
    rt.call_function(reviver, Value::Object(holder), &[kv, val])
}

// -------------------------------------------------------------- stringify

struct Ser {
    out: Vec<u16>,
    stack: Vec<ObjRef>,
    indent: Vec<u16>,
    gap: Vec<u16>,
    replacer: Value,
    allow: Option<Vec<Key>>,
}

/// Aspas e escapes do JSON (sobre UTF-16, com surrogates soltos escapados).
pub(crate) fn quote_units(units: &[u16], out: &mut Vec<u16>) {
    out.push(0x22);
    let n = units.len();
    let mut i = 0;
    while i < n {
        let c = units[i];
        match c {
            0x22 => out.extend_from_slice(&[0x5C, 0x22]),
            0x5C => out.extend_from_slice(&[0x5C, 0x5C]),
            0x08 => out.extend_from_slice(&[0x5C, b'b' as u16]),
            0x0C => out.extend_from_slice(&[0x5C, b'f' as u16]),
            0x0A => out.extend_from_slice(&[0x5C, b'n' as u16]),
            0x0D => out.extend_from_slice(&[0x5C, b'r' as u16]),
            0x09 => out.extend_from_slice(&[0x5C, b't' as u16]),
            c if c < 0x20 => push_hex(c, out),
            0xD800..=0xDBFF => {
                if i + 1 < n && (0xDC00..=0xDFFF).contains(&units[i + 1]) {
                    out.push(c);
                    out.push(units[i + 1]);
                    i += 1;
                } else {
                    push_hex(c, out);
                }
            }
            0xDC00..=0xDFFF => push_hex(c, out),
            c => out.push(c),
        }
        i += 1;
    }
    out.push(0x22);
}

fn push_hex(c: u16, out: &mut Vec<u16>) {
    let s = format!("\\u{:04x}", c);
    out.extend(s.encode_utf16());
}

fn push_str(out: &mut Vec<u16>, s: &str) {
    out.extend(s.encode_utf16());
}

impl Ser {
    /// Serializa `holder[key]`; `false` = undefined (omitir).
    fn prop(
        &mut self,
        rt: &mut Runtime,
        holder: ObjRef,
        key: Key,
        mut v: Value,
    ) -> Result<bool, Value> {
        if let Value::Object(_) | Value::BigInt(_) = v {
            let tk = rt.atoms.to_json;
            let f = rt.get_prop(v, tk)?;
            if rt.is_callable(f) {
                let kv = rt.key_to_value(key);
                v = rt.call_function(f, v, &[kv])?;
            }
        }
        if !self.replacer.is_undefined() {
            let kv = rt.key_to_value(key);
            v = rt.call_function(self.replacer, Value::Object(holder), &[kv, v])?;
        }
        if let Value::Object(o) = v {
            match rt.heap.obj(o).kind {
                ObjKind::Number(_) => v = Value::Number(rt.to_number(v)?),
                ObjKind::String(_) => v = Value::String(rt.to_string(v)?),
                ObjKind::Boolean(b) => v = Value::Bool(b),
                ObjKind::BigInt(b) => v = Value::BigInt(b),
                _ => {}
            }
        }
        match v {
            Value::BigInt(_) => return Err(rt.type_error("Do not know how to serialize a BigInt")),
            Value::Null => push_str(&mut self.out, "null"),
            Value::Bool(b) => push_str(&mut self.out, if b { "true" } else { "false" }),
            Value::String(s) => {
                let u = rt.heap.str(s).to_units();
                quote_units(&u, &mut self.out);
            }
            Value::Number(n) => {
                if n.is_finite() {
                    push_str(&mut self.out, &numconv::number_to_string(n));
                } else {
                    push_str(&mut self.out, "null");
                }
            }
            Value::Object(o) if !rt.is_callable(v) => {
                if self.stack.contains(&o) {
                    return Err(rt.type_error("Converting circular structure to JSON"));
                }
                if self.stack.len() > 5000 {
                    return Err(rt.range_error("Maximum call stack size exceeded"));
                }
                self.stack.push(o);
                let r = if rt.is_array_r(v)? {
                    self.array(rt, o)
                } else {
                    self.object(rt, o)
                };
                self.stack.pop();
                r?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn newline(&mut self) {
        if !self.gap.is_empty() {
            self.out.push(0x0A);
            self.out.extend_from_slice(&self.indent);
        }
    }

    fn object(&mut self, rt: &mut Runtime, o: ObjRef) -> Result<(), Value> {
        let keys: Vec<Key> = match &self.allow {
            Some(k) => k.clone(),
            None if rt.is_proxy(o) => rt
                .own_keys_r(o)?
                .into_iter()
                .filter(|(k, a)| a & ENUMERABLE != 0 && !k.is_symbol())
                .map(|(k, _)| k)
                .collect(),
            None => rt
                .own_keys_attrs(o)
                .into_iter()
                .filter(|(k, a)| a & ENUMERABLE != 0 && !k.is_symbol())
                .map(|(k, _)| k)
                .collect(),
        };
        let saved = self.indent.len();
        self.indent.extend_from_slice(&self.gap.clone());
        self.out.push(b'{' as u16);
        let mut any = false;
        for k in keys {
            let v = rt.get_from(o, k, Value::Object(o))?;
            let mark = self.out.len();
            if any {
                self.out.push(b',' as u16);
            }
            self.newline();
            let kv = rt.key_to_value(k);
            let ks = rt.to_string(kv)?;
            let ku = rt.heap.str(ks).to_units();
            quote_units(&ku, &mut self.out);
            self.out.push(b':' as u16);
            if !self.gap.is_empty() {
                self.out.push(b' ' as u16);
            }
            if self.prop(rt, o, k, v)? {
                any = true;
            } else {
                self.out.truncate(mark);
            }
        }
        self.indent.truncate(saved);
        if any {
            self.newline();
        }
        self.out.push(b'}' as u16);
        Ok(())
    }

    fn array(&mut self, rt: &mut Runtime, o: ObjRef) -> Result<(), Value> {
        let n = super::length_of(rt, Value::Object(o))?;
        let saved = self.indent.len();
        self.indent.extend_from_slice(&self.gap.clone());
        self.out.push(b'[' as u16);
        for i in 0..n {
            if i > 0 {
                self.out.push(b',' as u16);
            }
            self.newline();
            let v = super::get_index(rt, Value::Object(o), i)?;
            if !self.prop(rt, o, Key::Index(i as u32), v)? {
                push_str(&mut self.out, "null");
            }
        }
        self.indent.truncate(saved);
        if n > 0 {
            self.newline();
        }
        self.out.push(b']' as u16);
        Ok(())
    }
}

fn stringify(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let v = arg(args, 0);
    let rep = arg(args, 1);
    let mut replacer = Value::Undefined;
    let mut allow = None;
    if rt.is_callable(rep) {
        replacer = rep;
    } else if let Value::Object(ro) = rep {
        if rt.heap.obj(ro).is_array() {
            let mut keys = Vec::new();
            let n = super::length_of(rt, rep)?;
            for i in 0..n {
                let e = super::get_index(rt, rep, i)?;
                let k = match e {
                    Value::String(_) | Value::Number(_) => Some(rt.to_property_key(e)?),
                    Value::Object(eo)
                        if matches!(
                            rt.heap.obj(eo).kind,
                            ObjKind::String(_) | ObjKind::Number(_)
                        ) =>
                    {
                        let s = rt.to_string(e)?;
                        Some(rt.heap.key_from_str(s))
                    }
                    _ => None,
                };
                if let Some(k) = k {
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
            }
            allow = Some(keys);
        }
    }
    let mut space = arg(args, 2);
    if let Value::Object(so) = space {
        match rt.heap.obj(so).kind {
            ObjKind::Number(_) => space = Value::Number(rt.to_number(space)?),
            ObjKind::String(_) => space = Value::String(rt.to_string(space)?),
            _ => {}
        }
    }
    let gap: Vec<u16> = match space {
        Value::Number(n) => {
            let k = n.clamp(0.0, 10.0) as usize;
            vec![b' ' as u16; k]
        }
        Value::String(s) => {
            let u = rt.heap.str(s).to_units();
            u[..u.len().min(10)].to_vec()
        }
        _ => Vec::new(),
    };
    let op = rt.realm.object_proto;
    let wrapper = new_plain(rt, op);
    let ek = Key::Str(rt.atoms.empty);
    rt.create_data_prop(wrapper, ek, v)?;
    let mut ser = Ser {
        out: Vec::new(),
        stack: Vec::new(),
        indent: Vec::new(),
        gap,
        replacer,
        allow,
    };
    if !ser.prop(rt, wrapper, ek, v)? {
        return Ok(Value::Undefined);
    }
    let out = std::mem::take(&mut ser.out);
    Ok(rt.units_value(out))
}
