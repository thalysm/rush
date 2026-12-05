//! Propriedades e funções do objeto global (`globalThis`, `isNaN`, `eval`,
//! `encodeURIComponent`...).

use crate::value::Value;
use crate::vm::Runtime;

use super::{arg, constant, hidden, method, NResult};

pub(crate) fn init(rt: &mut Runtime) {
    let g = rt.global_obj();
    hidden(rt, g, "globalThis", Value::Object(g));
    constant(rt, g, "undefined", Value::Undefined);
    constant(rt, g, "NaN", Value::Number(f64::NAN));
    constant(rt, g, "Infinity", Value::Number(f64::INFINITY));
    method(rt, g, "isNaN", is_nan, 1);
    method(rt, g, "isFinite", is_finite, 1);
    method(rt, g, "eval", eval, 1);
    method(rt, g, "encodeURIComponent", encode_uri_component, 1);
    method(rt, g, "encodeURI", encode_uri, 1);
    method(rt, g, "decodeURIComponent", decode_uri_component, 1);
    method(rt, g, "decodeURI", decode_uri, 1);
}

fn is_nan(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(rt.to_number(arg(args, 0))?.is_nan()))
}

fn is_finite(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    Ok(Value::Bool(rt.to_number(arg(args, 0))?.is_finite()))
}

/// `eval` indireto: roda no escopo global.
// TODO: eval direto (escopo local) não é suportado; vira indireto.
fn eval(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let Value::String(s) = arg(args, 0) else {
        return Ok(arg(args, 0));
    };
    let src = rt.heap.str(s).to_rust();
    let code = rt.compile_script(&src, "eval")?;
    rt.run_code(code)
}

const URI_RESERVED: &str = ";/?:@&=+$,#";
const URI_UNESCAPED_EXTRA: &str = "-_.!~*'()";

fn encode(rt: &mut Runtime, v: Value, keep: &str) -> NResult {
    let s = rt.to_string(v)?;
    let u = rt.heap.str(s).to_units();
    let mut out = String::with_capacity(u.len());
    let mut i = 0;
    while i < u.len() {
        let c = u[i];
        if c < 0x80 {
            let ch = c as u8 as char;
            if ch.is_ascii_alphanumeric() || URI_UNESCAPED_EXTRA.contains(ch) || keep.contains(ch) {
                out.push(ch);
                i += 1;
                continue;
            }
        }
        let cp = if (0xD800..0xDC00).contains(&c) {
            match u.get(i + 1) {
                Some(&d) if (0xDC00..0xE000).contains(&d) => {
                    i += 1;
                    0x10000 + (((c as u32) - 0xD800) << 10) + ((d as u32) - 0xDC00)
                }
                _ => return Err(uri_error(rt)),
            }
        } else if (0xDC00..0xE000).contains(&c) {
            return Err(uri_error(rt));
        } else {
            c as u32
        };
        let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
        let mut buf = [0u8; 4];
        for b in ch.encode_utf8(&mut buf).bytes() {
            out.push_str(&format!("%{b:02X}"));
        }
        i += 1;
    }
    Ok(rt.str_value(&out))
}

fn uri_error(rt: &mut Runtime) -> Value {
    let p = rt.realm.uri_error_proto;
    rt.make_error(p, "URI malformed")
}

fn decode(rt: &mut Runtime, v: Value, reserved: &str) -> NResult {
    let s = rt.to_string(v)?;
    let u = rt.heap.str(s).to_units();
    let mut out: Vec<u16> = Vec::with_capacity(u.len());
    let hex = |c: u16| char::from_u32(c as u32).and_then(|c| c.to_digit(16));
    let mut i = 0;
    while i < u.len() {
        if u[i] != b'%' as u16 {
            out.push(u[i]);
            i += 1;
            continue;
        }
        let byte_at = |j: usize| -> Option<u8> {
            let h = hex(*u.get(j + 1)?)?;
            let l = hex(*u.get(j + 2)?)?;
            Some((h * 16 + l) as u8)
        };
        let Some(b0) = byte_at(i) else {
            return Err(uri_error(rt));
        };
        if b0 < 0x80 {
            let ch = b0 as char;
            if reserved.contains(ch) {
                out.extend_from_slice(&u[i..i + 3]);
            } else {
                out.push(b0 as u16);
            }
            i += 3;
            continue;
        }
        let n = if b0 & 0xE0 == 0xC0 {
            2
        } else if b0 & 0xF0 == 0xE0 {
            3
        } else if b0 & 0xF8 == 0xF0 {
            4
        } else {
            return Err(uri_error(rt));
        };
        let mut bytes = vec![b0];
        for k in 1..n {
            let j = i + 3 * k;
            if u.get(j) != Some(&(b'%' as u16)) {
                return Err(uri_error(rt));
            }
            let Some(b) = byte_at(j) else {
                return Err(uri_error(rt));
            };
            bytes.push(b);
        }
        let Ok(t) = std::str::from_utf8(&bytes) else {
            return Err(uri_error(rt));
        };
        out.extend(t.encode_utf16());
        i += 3 * n;
    }
    Ok(rt.units_value(out))
}

fn encode_uri_component(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    encode(rt, arg(args, 0), "")
}

fn encode_uri(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    encode(rt, arg(args, 0), URI_RESERVED)
}

fn decode_uri_component(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    decode(rt, arg(args, 0), "")
}

fn decode_uri(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    decode(rt, arg(args, 0), URI_RESERVED)
}
