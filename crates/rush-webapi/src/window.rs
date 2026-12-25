//! Nativas do objeto global: timers, `requestAnimationFrame`, base64,
//! codificação de texto, URL, `localStorage`, `matchMedia`, rede, `crypto`
//! e o necessário para o prelúdio montar `location`, `history` e cia.

use std::cmp::Reverse;

use rush_css::MediaEnv;
use rush_dom::NodeId;
use rush_js::embed as E;
use rush_js::{Runtime, Value};

use crate::dom::{arg, js_str, num_arg, opt_str, rt_bool, str_arg, to_str, R};
use crate::motion::Behavior;
use crate::state::{with, HistoryOp, NavRequest, Purpose, State, Timer, WindowOp};
use crate::url::{self, Url};
use crate::wrap::{node_of, wrap_opt};
use rush_engine::encoding::{self, Encoding};

// ------------------------------------------------------------------ timers

/// Atraso mínimo para timers aninhados (como o Chrome, a partir do 5º nível).
const NESTED_MIN_MS: f64 = 4.0;

fn add_timer(rt: &mut Runtime, args: &[Value], repeat: bool) -> R {
    let mut cb = arg(args, 0);
    if !E::is_callable(rt, cb) {
        // `setTimeout("código", ms)`: avalia o texto no escopo global.
        let src = to_str(rt, cb)?;
        let f = rt.get(rt.global(), "Function").map_err(|e| e.value)?;
        let s = rt.new_string(&src);
        cb = rt.construct(f, &[s]).map_err(|e| e.value)?;
    }
    let ms = match arg(args, 1) {
        Value::Undefined => 0.0,
        v => rt.to_f64(v).map_err(|e| e.value)?,
    };
    let ms = if ms.is_finite() { ms.max(0.0) } else { 0.0 };
    let callback = rt.root(cb);
    let extra: Vec<_> = args.iter().skip(2).map(|&v| rt.root(v)).collect();
    let id = with(|s| {
        let t = &mut s.timers;
        let nesting = t.nesting + 1;
        let delay = if nesting > 5 {
            ms.max(NESTED_MIN_MS)
        } else {
            ms
        };
        t.next_id += 1;
        let id = t.next_id;
        t.seq += 1;
        let due = s.now() + delay;
        let t = &mut s.timers;
        t.heap.push(Reverse(((due * 1000.0) as u64, t.seq, id)));
        t.map.insert(
            id,
            Timer {
                callback,
                args: extra,
                interval: repeat.then_some(delay),
                nesting,
            },
        );
        id
    });
    Ok(Value::Number(id as f64))
}

fn set_timeout(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    add_timer(rt, args, false)
}

fn set_interval(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    add_timer(rt, args, true)
}

fn clear_timer(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = match arg(args, 0) {
        Value::Number(n) => n as u32,
        _ => return Ok(Value::Undefined),
    };
    if let Some(t) = with(|s| s.timers.map.remove(&id)) {
        rt.unroot(t.callback);
        for a in t.args {
            rt.unroot(a);
        }
    }
    Ok(Value::Undefined)
}

fn request_animation_frame(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let cb = arg(args, 0);
    if !E::is_callable(rt, cb) {
        return Err(rt.type_error(
            "Failed to execute 'requestAnimationFrame': parameter 1 is not of type 'Function'.",
        ));
    }
    let r = rt.root(cb);
    let id = with(|s| {
        let id = s.raf_next;
        s.raf_next += 1;
        s.raf.push((id, r));
        id
    });
    Ok(Value::Number(id as f64))
}

fn cancel_animation_frame(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let removed = with(|s| {
        let i = s.raf.iter().position(|(k, _)| *k == id)?;
        Some(s.raf.remove(i).1)
    });
    if let Some(r) = removed {
        rt.unroot(r);
    }
    Ok(Value::Undefined)
}

fn request_idle_callback(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let cb = arg(args, 0);
    if !E::is_callable(rt, cb) {
        return Err(rt.type_error("parameter 1 is not of type 'Function'."));
    }
    let r = rt.root(cb);
    let id = with(|s| {
        let id = s.raf_next;
        s.raf_next += 1;
        s.idle.push((id, r));
        id
    });
    Ok(Value::Number(id as f64))
}

fn cancel_idle_callback(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let removed = with(|s| {
        let i = s.idle.iter().position(|(k, _)| *k == id)?;
        Some(s.idle.remove(i).1)
    });
    if let Some(r) = removed {
        rt.unroot(r);
    }
    Ok(Value::Undefined)
}

fn queue_microtask(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let cb = arg(args, 0);
    if !E::is_callable(rt, cb) {
        return Err(rt.type_error(
            "Failed to execute 'queueMicrotask': parameter 1 is not of type 'Function'.",
        ));
    }
    rt.queue_microtask(cb);
    Ok(Value::Undefined)
}

fn now(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Number(with(|s| s.now())))
}

// ------------------------------------------------------------------ base64

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Decodifica base64 "perdoando" espaços (como `atob`). `None` se inválido.
pub(crate) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.len() % 4 == 0 {
        while clean.last() == Some(&b'=') {
            clean.pop();
        }
    }
    if clean.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for b in clean {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn btoa(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let v = arg(args, 0);
    let s = rt.to_rust_string(v).map_err(|e| e.value)?;
    let mut bytes = Vec::with_capacity(s.len());
    for c in s.chars() {
        if c as u32 > 255 {
            return Err(crate::dom::dom_err(
                rt,
                "InvalidCharacterError",
                "Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.",
            ));
        }
        bytes.push(c as u8);
    }
    Ok(js_str(rt, &base64_encode(&bytes)))
}

fn atob(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let s = str_arg(rt, args, 0)?;
    match base64_decode(&s) {
        Some(b) => {
            let t: String = b.iter().map(|&c| c as char).collect();
            Ok(js_str(rt, &t))
        }
        None => Err(crate::dom::dom_err(
            rt,
            "InvalidCharacterError",
            "Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.",
        )),
    }
}

// ------------------------------------------------------------------- texto

/// Bytes de um array/typed array JS (cada item & 0xff).
pub(crate) fn bytes_of(rt: &mut Runtime, v: Value) -> Result<Vec<u8>, Value> {
    if !v.is_object() {
        return Ok(Vec::new());
    }
    // ArrayBuffer / array tipado / DataView: cópia direta da memória.
    if let Some(b) = E::buffer_bytes(rt, v) {
        return Ok(b);
    }
    // ArrayBuffer: lê por uma visão de bytes, se existir.
    let len = rt.get(v, "length").map_err(|e| e.value)?;
    let (src, len) = if len.is_undefined() {
        let bl = rt.get(v, "byteLength").map_err(|e| e.value)?;
        let g = rt.global();
        let u8c = rt.get(g, "Uint8Array").map_err(|e| e.value)?;
        if bl.is_undefined() || !E::is_callable(rt, u8c) {
            return Ok(Vec::new());
        }
        let view = rt.construct(u8c, &[v]).map_err(|e| e.value)?;
        (view, rt.to_f64(bl).map_err(|e| e.value)?)
    } else {
        (v, rt.to_f64(len).map_err(|e| e.value)?)
    };
    let n = if len.is_finite() {
        len.max(0.0) as u32
    } else {
        0
    };
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let x = rt.get_index(src, i).map_err(|e| e.value)?;
        out.push(rt.to_f64(x).map_err(|e| e.value)? as i64 as u8);
    }
    Ok(out)
}

/// `Uint8Array` novo com os bytes.
pub(crate) fn bytes_value(rt: &mut Runtime, b: &[u8]) -> Value {
    bytes_vec(rt, b.to_vec())
}

/// [`bytes_value`] sem copiar.
pub(crate) fn bytes_vec(rt: &mut Runtime, b: Vec<u8>) -> Value {
    E::uint8_array_from(rt, b).unwrap_or(Value::Undefined)
}

/// `blobPut(url, bytes, tipo)`.
fn blob_put(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    let bytes = bytes_of(rt, arg(args, 1))?;
    let ty = str_arg(rt, args, 2)?;
    with(|s| s.blobs.put(&url, bytes, &ty));
    Ok(Value::Undefined)
}

fn blob_drop(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    with(|s| s.blobs.remove(&url));
    Ok(Value::Undefined)
}

fn text_encode(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let v = arg(args, 0);
    let s = if v.is_undefined() {
        String::new()
    } else {
        rt.to_rust_string(v).map_err(|e| e.value)?
    };
    Ok(bytes_value(rt, s.as_bytes()))
}

/// `textDecode(bytes, rótulo)`: texto inteiro, sem a marca de ordem. Rótulo
/// ausente ou desconhecido: UTF-8.
fn text_decode(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let b = bytes_of(rt, arg(args, 0))?;
    let enc = match arg(args, 1) {
        Value::Undefined => None,
        v => Encoding::from_label(&to_str(rt, v)?),
    }
    .unwrap_or(&encoding::UTF_8);
    // A marca vale mais que o rótulo.
    let (enc, skip) = Encoding::bom(&b).unwrap_or((enc, 0));
    Ok(js_str(rt, &enc.decode(&b[skip..])))
}

/// Nome da codificação de um rótulo, ou `null`.
fn encoding_name(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let l = str_arg(rt, args, 0)?;
    let known = Encoding::from_label(&l).filter(|e| **e != encoding::REPLACEMENT);
    Ok(known.map_or(Value::Null, |e| js_str(rt, &e.name().to_ascii_lowercase())))
}

/// `docEncoding()`: a do documento da página.
fn doc_encoding(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let e = with(|s| s.net.encoding);
    Ok(js_str(rt, e.name()))
}

/// `decodeStep(bytes, codificação, opções)`: um passo do `TextDecoder`.
/// Opções: 1 = `fatal`, 2 = vem mais (`stream`), 4 = tira a marca de ordem.
/// Devolve `[texto, começo de caractere que sobrou]` (nada: `null`), ou `null` se `fatal` achou erro.
fn decode_step(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let b = bytes_of(rt, arg(args, 0))?;
    let l = str_arg(rt, args, 1)?;
    let flags = num_arg(rt, args, 2)? as u32;
    let enc = Encoding::from_label(&l).unwrap_or(&encoding::UTF_8);
    let bom = Encoding::bom(&b).filter(|(e, _)| flags & 4 != 0 && *e == enc);
    let d = enc.decode_part(&b[bom.map_or(0, |(_, n)| n)..], flags & 2 == 0);
    if d.errors && flags & 1 != 0 {
        return Ok(Value::Null);
    }
    let t = js_str(rt, &d.text);
    let rest = if d.rest.is_empty() {
        Value::Null
    } else {
        bytes_value(rt, &d.rest)
    };
    Ok(rt.new_array(&[t, rest]))
}

// --------------------------------------------------------------------- URL

fn url_parts(rt: &mut Runtime, u: &Url) -> Value {
    let parts = [
        u.href(),
        u.protocol(),
        u.username.clone(),
        u.password.clone(),
        u.host_port(),
        u.hostname(),
        u.port_str(),
        u.pathname(),
        u.search(),
        u.hash(),
        u.origin(),
    ];
    let vals: Vec<Value> = parts.iter().map(|p| rt.new_string(p)).collect();
    rt.new_array(&vals)
}

/// `N.urlParse(input, base?)` → `[href, protocol, username, password, host,
/// hostname, port, pathname, search, hash, origin]` ou `null`.
fn url_parse(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let input = str_arg(rt, args, 0)?;
    let base = match arg(args, 1) {
        Value::Undefined | Value::Null => None,
        v => Some(to_str(rt, v)?),
    };
    let base = match base {
        Some(b) => match Url::parse(&b) {
            Some(u) => Some(u),
            None => return Ok(Value::Null),
        },
        None => None,
    };
    match url::Url::parse_with(&input, base.as_ref()) {
        Some(u) => Ok(url_parts(rt, &u)),
        None => Ok(Value::Null),
    }
}

/// `N.urlSet(href, parte, valor)` → partes novas (ou `null`).
fn url_set(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let href = str_arg(rt, args, 0)?;
    let part = str_arg(rt, args, 1)?;
    let value = str_arg(rt, args, 2)?;
    let Some(mut u) = Url::parse(&href) else {
        return Ok(Value::Null);
    };
    if part == "href" {
        return match Url::parse(&value) {
            Some(n) => Ok(url_parts(rt, &n)),
            None => Err(rt.type_error(&format!(
                "Failed to set the 'href' property on 'URL': Invalid URL '{value}'"
            ))),
        };
    }
    u.set(&part, &value);
    Ok(url_parts(rt, &u))
}

/// `N.formParse(texto)` → `[k1, v1, k2, v2, ...]`.
fn form_parse(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let s = str_arg(rt, args, 0)?;
    let s = s.strip_prefix('?').unwrap_or(&s);
    let mut vals = Vec::new();
    for (k, v) in url::parse_form(s) {
        vals.push(rt.new_string(&k));
        vals.push(rt.new_string(&v));
    }
    Ok(rt.new_array(&vals))
}

/// A codificação pelo nome em `v`; sem nome, UTF-8.
fn encoding_arg(rt: &mut Runtime, v: Value) -> Result<&'static Encoding, Value> {
    let label = opt_str(rt, v)?;
    Ok(label
        .and_then(|l| Encoding::from_label(&l))
        .unwrap_or(&encoding::UTF_8))
}

/// `N.formEncoding(form)` → em que codificação os campos vão.
fn form_encoding(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let form = crate::wrap::this_node(rt, arg(args, 0))?;
    let name = with(|s| crate::dom::form_encoding(s, form).name());
    Ok(js_str(rt, name))
}

/// `N.encodeAs(texto, codificação)` → `Uint8Array`.
fn encode_as(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let text = to_str(rt, arg(args, 0))?;
    let enc = encoding_arg(rt, arg(args, 1))?;
    Ok(bytes_value(rt, &enc.encode(&text)))
}

/// `N.formSerialize([k1, v1, ...], codificação?)` → `k1=v1&...`.
fn form_serialize(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let items = E::array_values(rt, arg(args, 0));
    let enc = encoding_arg(rt, arg(args, 1))?;
    let mut out = String::new();
    for pair in items.chunks(2) {
        let k = to_str(rt, pair[0])?;
        let v = match pair.get(1) {
            Some(&v) => to_str(rt, v)?,
            None => String::new(),
        };
        if !out.is_empty() {
            out.push('&');
        }
        out.push_str(&url::form_encode_bytes(&enc.encode(&k)));
        out.push('=');
        out.push_str(&url::form_encode_bytes(&enc.encode(&v)));
    }
    Ok(js_str(rt, &out))
}

// ---------------------------------------------------------------- location

fn loc_href(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let h = with(|s| s.url.href());
    Ok(js_str(rt, &h))
}

/// `N.navigate(url, replace)`: pede ao embutidor para navegar. Só o
/// fragmento mudando vira `hashchange` (o prelúdio cuida).
fn navigate(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let target = str_arg(rt, args, 0)?;
    let replace = rt_bool(rt, arg(args, 1));
    let abs = with(|s| Url::parse_with(&target, Some(&s.url)));
    let Some(abs) = abs else {
        return Err(crate::dom::dom_err(
            rt,
            "SyntaxError",
            &format!("'{target}' is not a valid URL."),
        ));
    };
    let href = abs.href();
    with(|s| {
        s.log(&format!("[js] navegação pedida: {href}"));
        s.nav_requests.push(NavRequest::Load {
            url: href.clone(),
            replace,
        });
    });
    Ok(js_str(rt, &href))
}

/// `N.download(url, nome)`: `click()` da página num link com `download`.
fn download(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let url = str_arg(rt, args, 0)?;
    let name = str_arg(rt, args, 1)?.trim().to_string();
    let made = rush_engine::blob::get(&url).map(|b| (b.bytes, b.content_type));
    with(|s| {
        s.nav_requests.push(NavRequest::Download {
            url,
            name: (!name.is_empty()).then_some(name),
            made,
        });
    });
    Ok(Value::Undefined)
}

fn reload(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    with(|s| s.nav_requests.push(NavRequest::Reload));
    Ok(Value::Undefined)
}

/// `N.setUrl(url, push)` (history.pushState/replaceState e mudança de hash):
/// troca a URL do documento sem navegar. Exige a mesma origem.
fn set_url(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let target = str_arg(rt, args, 0)?;
    let push = rt_bool(rt, arg(args, 1));
    let r = with(|s| {
        let u = Url::parse_with(&target, Some(&s.url))?;
        if u.origin() != s.url.origin() {
            return Some(Err(u.href()));
        }
        s.url = u;
        let href = s.url.href();
        s.history_ops.push(if push {
            if let Some((_, after)) = s.history_around.as_mut() {
                *after = 0;
            }
            HistoryOp::Push(href.clone())
        } else {
            HistoryOp::Replace(href.clone())
        });
        Some(Ok(href))
    });
    match r {
        Some(Ok(h)) => Ok(js_str(rt, &h)),
        Some(Err(h)) => Err(crate::dom::dom_err(
            rt,
            "SecurityError",
            &format!("A history state object with URL '{h}' cannot be created in a document with a different origin."),
        )),
        None => Err(crate::dom::dom_err(rt, "SyntaxError", "Invalid URL")),
    }
}

/// `N.historyGo(delta)`: pede ao navegador; `false` se não há um.
fn history_go(_: &mut Runtime, _: Value, args: &[Value]) -> R {
    let delta = arg(args, 0).as_number().unwrap_or(0.0) as i32;
    Ok(Value::Bool(with(|s| {
        let hosted = s.history_around.is_some();
        if hosted {
            s.history_ops.push(HistoryOp::Go(delta));
        }
        hosted
    })))
}

/// `N.historyOthers()`: entradas da aba que não são deste documento.
fn history_others(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    let (a, b) = with(|s| s.history_around.unwrap_or_default());
    Ok(Value::Number(a as f64 + b as f64))
}

/// `N.historyScroll(y)`: rolagem de uma entrada deste documento.
fn history_scroll(_: &mut Runtime, _: Value, args: &[Value]) -> R {
    let y = arg(args, 0).as_number().unwrap_or(0.0) as f32;
    with(|s| s.history_ops.push(HistoryOp::Scroll(y)));
    Ok(Value::Undefined)
}

/// `N.scrollManual(sim)`: `history.scrollRestoration`.
fn scroll_manual(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let on = rt_bool(rt, arg(args, 0));
    with(|s| s.scroll_manual = on);
    Ok(Value::Undefined)
}

/// `N.toFragment()`: rola até o elemento do `#fragmento` do endereço, que
/// passa a ser o `:target` (com `true`, só isso).
fn to_fragment(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let mark_only = rt_bool(rt, arg(args, 0));
    with(|s| {
        crate::geom::mark_target(s);
        if !mark_only {
            crate::geom::to_fragment(s, Behavior::Auto);
        }
    });
    Ok(Value::Undefined)
}

// ----------------------------------------------------------------- storage

fn store(s: &mut State, kind: u32) -> &mut Vec<(String, String)> {
    if kind == 0 {
        &mut s.local_storage
    } else {
        &mut s.session_storage
    }
}

fn kind_arg(rt: &mut Runtime, args: &[Value]) -> Result<u32, Value> {
    Ok(num_arg(rt, args, 0)? as u32)
}

fn storage_get(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = kind_arg(rt, args)?;
    let key = str_arg(rt, args, 1)?;
    let v = with(|s| {
        store(s, kind)
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
    });
    Ok(match v {
        Some(v) => js_str(rt, &v),
        None => Value::Null,
    })
}

/// Teto por origem, como os navegadores (≈5 MB de texto).
const STORAGE_QUOTA: usize = 5 * 1024 * 1024;

fn storage_set(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = kind_arg(rt, args)?;
    let key = str_arg(rt, args, 1)?;
    let val = str_arg(rt, args, 2)?;
    let ok = with(|s| {
        let st = store(s, kind);
        let used: usize = st
            .iter()
            .filter(|(k, _)| *k != key)
            .map(|(k, v)| k.len() + v.len())
            .sum();
        if used + key.len() + val.len() > STORAGE_QUOTA {
            return false;
        }
        match st.iter_mut().find(|(k, _)| *k == key) {
            Some(e) => e.1 = val,
            None => st.push((key, val)),
        }
        if kind == 0 {
            s.storage_dirty = true;
        }
        true
    });
    if !ok {
        return Err(crate::dom::dom_err(
            rt,
            "QuotaExceededError",
            "Failed to execute 'setItem' on 'Storage': Setting the value exceeded the quota.",
        ));
    }
    Ok(Value::Undefined)
}

fn storage_remove(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = kind_arg(rt, args)?;
    let key = str_arg(rt, args, 1)?;
    with(|s| {
        store(s, kind).retain(|(k, _)| *k != key);
        if kind == 0 {
            s.storage_dirty = true;
        }
    });
    Ok(Value::Undefined)
}

fn storage_clear(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = kind_arg(rt, args)?;
    with(|s| {
        store(s, kind).clear();
        if kind == 0 {
            s.storage_dirty = true;
        }
    });
    Ok(Value::Undefined)
}

fn storage_key(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = kind_arg(rt, args)?;
    let i = num_arg(rt, args, 1)?;
    let k = with(|s| {
        if i < 0.0 {
            return None;
        }
        store(s, kind).get(i as usize).map(|(k, _)| k.clone())
    });
    Ok(match k {
        Some(k) => js_str(rt, &k),
        None => Value::Null,
    })
}

fn storage_len(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let kind = kind_arg(rt, args)?;
    Ok(Value::Number(with(|s| store(s, kind).len()) as f64))
}

// ------------------------------------------------------------- matchMedia

pub(crate) fn media_matches(s: &State, q: &str) -> bool {
    let q = q.trim();
    if q.is_empty() || q.eq_ignore_ascii_case("all") || q.eq_ignore_ascii_case("screen") {
        return true;
    }
    let env = MediaEnv {
        width: s.viewport.0,
        height: s.viewport.1,
        dark: s.dark,
    };
    rush_css::parse_media_attr(q).map_or(true, |m| m.matches(&env))
}

/// `N.mediaText(consulta)`: o texto normalizado (`MediaQueryList.media`).
fn media_text(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let q = str_arg(rt, args, 0)?;
    Ok(js_str(rt, &rush_css::media_text(&q)))
}

/// `N.cssSelectors(texto)`: a lista de seletores de uma regra é válida?
fn css_selectors(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let text = str_arg(rt, args, 0)?;
    Ok(Value::Bool(rush_css::valid_selectors(&text)))
}

/// `CSS.supports(condição)` e `CSS.supports(propriedade, valor)`.
fn css_supports(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let a = str_arg(rt, args, 0)?;
    Ok(Value::Bool(match args.get(1) {
        Some(_) => rush_css::accepts(&a, &str_arg(rt, args, 1)?, false),
        None => rush_css::supports_text(&a),
    }))
}

fn match_media(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let q = str_arg(rt, args, 0)?;
    Ok(Value::Bool(with(|s| media_matches(s, &q))))
}

// ------------------------------------------------------------------- rede

/// `N.fetch(url, método, [k, v, ...], corpo, "modo credenciais redirect
/// cache", callback)` → id do pedido. Busca pela porta do motor numa thread
/// de rede; `callback(erro, status, statusText, urlFinal, cabeçalhos,
/// idDoCorpo, redirecionado, tipo)` roda como tarefa (`cabeçalhos` no
/// formato de `getAllResponseHeaders`). O corpo é texto (UTF-8) ou bytes.
fn fetch(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    use rush_engine::{CacheMode, Credentials, Destination, RedirectMode, Request, RequestMode};
    let target = str_arg(rt, args, 0)?;
    let method = match arg(args, 1) {
        Value::Undefined | Value::Null => "GET".to_string(),
        v => to_str(rt, v)?,
    };
    let cb = arg(args, 5);
    if !E::is_callable(rt, cb) {
        return Err(rt.type_error("fetch: callback"));
    }
    let doc = with(|s| s.url.clone());
    let Some(abs) = Url::parse_with(&target, Some(&doc)).map(|u| u.href()) else {
        return Err(rt.type_error(&format!(
            "Failed to execute 'fetch' on 'Window': Failed to parse URL from {target}"
        )));
    };
    let mut req = Request::new(&method, &abs);
    // Métodos padronizados vão em maiúsculas; os outros, como vieram.
    if !matches!(
        req.method.as_str(),
        "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT" | "PATCH"
    ) {
        req.method = method.clone();
    }
    if matches!(req.method.as_str(), "CONNECT" | "TRACE" | "TRACK") {
        return Err(rt.type_error(&format!(
            "Failed to execute 'fetch' on 'Window': '{method}' HTTP method is unsupported."
        )));
    }
    let hv = arg(args, 2);
    if hv.is_object() {
        let items = E::array_values(rt, hv);
        for pair in items.chunks(2) {
            let k = to_str(rt, pair[0])?;
            let v = match pair.get(1) {
                Some(&v) => to_str(rt, v)?,
                None => String::new(),
            };
            if !rush_engine::forbidden_request_header(&k) {
                req.headers.push((k, v));
            }
        }
    }
    let body = arg(args, 3);
    if !matches!(body, Value::Undefined | Value::Null) {
        if req.method == "GET" || req.method == "HEAD" {
            return Err(rt.type_error(
                "Failed to execute 'fetch' on 'Window': Request with GET/HEAD method cannot have body.",
            ));
        }
        req.body = Some(if body.is_object() {
            bytes_of(rt, body)?
        } else {
            to_str(rt, body)?.into_bytes()
        });
    }
    let opts = match arg(args, 4) {
        Value::Undefined | Value::Null => String::new(),
        v => to_str(rt, v)?,
    };
    let mut o = opts.split(' ');
    req.mode = match o.next().unwrap_or("") {
        "no-cors" => RequestMode::NoCors,
        "same-origin" => RequestMode::SameOrigin,
        "navigate" => RequestMode::Navigate,
        _ => RequestMode::Cors,
    };
    req.credentials = match o.next().unwrap_or("") {
        "omit" => Credentials::Omit,
        "include" => Credentials::Include,
        _ => Credentials::SameOrigin,
    };
    req.redirect = match o.next().unwrap_or("") {
        "error" => RedirectMode::Error,
        "manual" => RedirectMode::Manual,
        _ => RedirectMode::Follow,
    };
    req.cache = match o.next().unwrap_or("") {
        "no-store" => CacheMode::NoStore,
        "reload" => CacheMode::Reload,
        "no-cache" => CacheMode::NoCache,
        "force-cache" => CacheMode::ForceCache,
        "only-if-cached" => CacheMode::OnlyIfCached,
        _ => CacheMode::Default,
    };
    // Último item: `sync` (XHR síncrono) ou `stream` (corpo em fluxo; o
    // callback recebe partes, ver `net::run_feed`).
    let last = o.next();
    let sync = last == Some("sync");
    let stream = last == Some("stream");
    (req.initiator, req.destination) = match o.next() {
        Some("xhr") => ("xmlhttprequest", Destination::Fetch),
        Some("eventsource") => ("other", Destination::EventSource),
        _ => ("fetch", Destination::Fetch),
    };
    req.asker.referrer = rush_csp::Referrer::parse(o.next().unwrap_or(""));
    // `integrity` tem espaços entre os valores: é o resto do texto.
    req.asker.integrity = o.collect::<Vec<_>>().join(" ");
    let doc_href = doc.href();
    req.origin = rush_engine::origin_of(&doc_href);
    req.referrer = Some(doc_href);
    let r = rt.root(cb);
    let id = with(|s| {
        s.stats.fetches += 1;
        if stream {
            let loader = s.loader.clone();
            let id = s.net.start_stream(req, crate::net::PRIO_HIGH, loader);
            s.requests.insert(id, Purpose::Stream(r));
            id
        } else {
            s.send(req, crate::net::PRIO_HIGH, Purpose::Callback(r))
        }
    });
    if sync {
        fetch_wait(rt, id, r);
    }
    Ok(Value::Number(id as f64))
}

/// `takeTimings()`: pedidos terminados desde a última vez, cada um
/// `[url, quem pediu, início, cabeçalho, fim, status, bytes na rede, bytes
/// do corpo, veio do cache, detalhes liberados]` (tempos do `performance`).
fn take_timings(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let list = with(|s| {
        let mut l = std::mem::take(&mut s.timings);
        l.extend(s.loader.take_timings());
        let (now, clock) = (std::time::Instant::now(), s.now());
        let at = move |t| {
            let ago = now.saturating_duration_since(t).as_secs_f64() * 1000.0;
            Value::Number((clock - ago).max(0.0))
        };
        l.into_iter()
            .map(|t| {
                let times = [t.start, t.head, t.end].map(at);
                (t, times)
            })
            .collect::<Vec<_>>()
    });
    let mut out = Vec::with_capacity(list.len());
    for (t, [start, head, end]) in list {
        let item = [
            js_str(rt, &t.url),
            js_str(rt, t.initiator),
            start,
            head,
            end,
            Value::Number(t.status as f64),
            Value::Number(t.encoded as f64),
            Value::Number(t.decoded as f64),
            Value::Bool(t.from_cache),
            Value::Bool(t.open),
        ];
        out.push(rt.new_array(&item));
    }
    Ok(rt.new_array(&out))
}

/// XHR síncrono: espera o pedido `id` (as outras respostas seguem o
/// caminho normal) e chama o callback já, antes de voltar.
fn fetch_wait(rt: &mut Runtime, id: u32, cb: rush_js::Root) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let result = loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let got = with(|s| match s.net.wait(left)? {
            crate::net::Event::Done(d) if d.id == id => {
                s.requests.remove(&id);
                Some(Some(d.result))
            }
            ev => {
                crate::net::route(s, ev);
                Some(None)
            }
        });
        match got {
            Some(Some(r)) => break r,
            Some(None) => {}
            None => {
                with(|s| {
                    s.requests.remove(&id);
                    s.net.abort(id);
                });
                break Err("tempo esgotado".to_string());
            }
        }
    };
    let f = rt.rooted(cb);
    rt.unroot(cb);
    let f = rt.temp_root(f);
    let args = crate::net_args(rt, result);
    for v in &args {
        rt.temp_root(*v);
    }
    if let Err(e) = rt.call(f, Value::Undefined, &args) {
        crate::report_error(rt, &e);
    }
}

/// `N.fetchAbort(id)`: o pedido que ainda não saiu nem vai à rede (quem
/// rejeita a promessa é o JS).
fn fetch_abort(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    with(|s| s.net.abort(id));
    Ok(Value::Undefined)
}

fn body_bytes(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let b = with(|s| s.bodies.iter().find(|b| b.0 == id).map(|b| b.2.clone()));
    Ok(bytes_vec(rt, b.unwrap_or_default()))
}

fn body_free(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    with(|s| s.bodies.retain(|b| b.0 != id));
    Ok(Value::Undefined)
}

// ----------------------------------------------------------------- crypto

/// Preenche `out` com bytes aleatórios criptográficos do sistema operacional
/// (`BCryptGenRandom` no Windows; `/dev/urandom` nos demais).
pub(crate) fn fill_os_random(out: &mut [u8]) -> Result<(), ()> {
    if out.is_empty() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut core::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        for chunk in out.chunks_mut(u32::MAX as usize) {
            let status = unsafe {
                BCryptGenRandom(
                    core::ptr::null_mut(),
                    chunk.as_mut_ptr(),
                    chunk.len() as u32,
                    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
                )
            };
            if status != 0 {
                return Err(());
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        let mut f = std::fs::File::open("/dev/urandom").map_err(|_| ())?;
        f.read_exact(out).map_err(|_| ())
    }
}

/// Bytes aleatórios criptográficos (`crypto.getRandomValues` / `randomUUID`).
fn random_bytes(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = num_arg(rt, args, 0)?.clamp(0.0, 65536.0) as usize;
    let mut bytes = vec![0u8; n];
    if fill_os_random(&mut bytes).is_err() {
        return Err(rt.type_error("CSPRNG do sistema indisponível"));
    }
    Ok(bytes_value(rt, &bytes))
}

fn subtle_alg(rt: &mut Runtime, v: Value) -> Result<Option<crate::subtle::Alg>, Value> {
    let s = to_str(rt, v)?;
    Ok(crate::subtle::Alg::from_name(&s))
}

fn subtle_digest(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(alg) = subtle_alg(rt, arg(args, 0))? else {
        return Ok(Value::Null);
    };
    let data = bytes_of(rt, arg(args, 1))?;
    Ok(bytes_value(rt, &crate::subtle::digest(alg, &data)))
}

fn subtle_hmac(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(alg) = subtle_alg(rt, arg(args, 0))? else {
        return Ok(Value::Null);
    };
    let key = bytes_of(rt, arg(args, 1))?;
    let data = bytes_of(rt, arg(args, 2))?;
    Ok(bytes_value(rt, &crate::subtle::hmac(alg, &key, &data)))
}

fn subtle_verify_hmac(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(alg) = subtle_alg(rt, arg(args, 0))? else {
        return Ok(Value::Null);
    };
    let key = bytes_of(rt, arg(args, 1))?;
    let sig = bytes_of(rt, arg(args, 2))?;
    let data = bytes_of(rt, arg(args, 3))?;
    let expected = crate::subtle::hmac(alg, &key, &data);
    Ok(Value::Bool(crate::subtle::constant_eq(&sig, &expected)))
}

fn subtle_pbkdf2(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(alg) = subtle_alg(rt, arg(args, 0))? else {
        return Ok(Value::Null);
    };
    let pass = bytes_of(rt, arg(args, 1))?;
    let salt = bytes_of(rt, arg(args, 2))?;
    let iters = num_arg(rt, args, 3)?.clamp(1.0, 10_000_000.0) as u32;
    let out_len = num_arg(rt, args, 4)?.clamp(0.0, 65536.0) as usize;
    Ok(bytes_value(
        rt,
        &crate::subtle::pbkdf2(alg, &pass, &salt, iters, out_len),
    ))
}

fn subtle_hkdf(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(alg) = subtle_alg(rt, arg(args, 0))? else {
        return Ok(Value::Null);
    };
    let ikm = bytes_of(rt, arg(args, 1))?;
    let salt = bytes_of(rt, arg(args, 2))?;
    let info = bytes_of(rt, arg(args, 3))?;
    let out_len = num_arg(rt, args, 4)?.clamp(0.0, 65536.0) as usize;
    if out_len > 255 * alg.output_len() {
        return Ok(Value::Null);
    }
    Ok(bytes_value(
        rt,
        &crate::subtle::hkdf(alg, &ikm, &salt, &info, out_len),
    ))
}

// ---------------------------------------------------------------- geometria

/// `N.rect(el)` → `[x, y, w, h]` na janela, ou `null` sem caixa.
fn rect(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(id) = node_of(rt, arg(args, 0)) else {
        return Ok(Value::Null);
    };
    let r = with(|s| {
        s.geometry_used = true;
        crate::geom::rect_in(s, id).map(|b| (b, s.scroll))
    });
    Ok(match r {
        Some((b, sc)) => {
            let (dx, dy) = if b.fixed { (0.0, 0.0) } else { sc };
            let v = [b.x - dx, b.y - dy, b.w, b.h].map(|x| Value::Number(x as f64));
            rt.new_array(&v)
        }
        None => Value::Null,
    })
}

/// `N.watchGeo(há)`: a página observa a posição de elementos.
fn watch_geo(_: &mut Runtime, _: Value, args: &[Value]) -> R {
    let on = matches!(arg(args, 0), Value::Bool(true));
    with(|s| s.geo_watch = on);
    Ok(Value::Undefined)
}

/// `N.layoutState()`: 0 = ainda sem layout, 1 = layout de um documento que
/// já mudou (nós novos ainda sem caixa), 2 = layout em dia.
fn layout_state(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    let st = with(|s| match &s.boxes {
        None => 0,
        Some((e, _)) if *e != s.doc.epoch() => 1,
        Some(_) => 2,
    });
    Ok(Value::Number(f64::from(st)))
}

/// `N.viewport()` → `[largura, altura, scrollX, scrollY, alturaDoDocumento]`.
/// `N.device()` → [imitando uma tela, px físicos por px, toque].
fn device(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let d = rush_css::device();
    let vals = [
        Value::Bool(d.is_some()),
        Value::Number(d.map_or(1.0, |d| ((d.dpr as f64) * 1000.0).round() / 1000.0)),
        Value::Bool(d.is_some_and(|d| d.touch)),
    ];
    Ok(rt.new_array(&vals))
}

fn viewport(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let v = with(|s| {
        [
            s.viewport.0,
            s.viewport.1,
            s.scroll.0,
            s.scroll.1,
            s.doc_height.max(s.viewport.1),
        ]
    });
    let vals = v.map(|x| Value::Number(x as f64));
    Ok(rt.new_array(&vals))
}

/// `N.imgState(img)`: ver [`crate::imgs::state_of`].
fn img_state(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = crate::wrap::this_node(rt, arg(args, 0))?;
    let n = with(|s| crate::imgs::state_of(s, id));
    Ok(Value::Number(f64::from(n)))
}

fn hit(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let x = num_arg(rt, args, 0)? as f32;
    let y = num_arg(rt, args, 1)? as f32;
    let id = with(|s| {
        s.geometry_used = true;
        crate::geom::hits_now(s, x, y).into_iter().next()
    });
    Ok(crate::wrap::wrap_opt(rt, id))
}

fn hits(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let x = num_arg(rt, args, 0)? as f32;
    let y = num_arg(rt, args, 1)? as f32;
    let ids = with(|s| {
        s.geometry_used = true;
        crate::geom::hits_now(s, x, y)
    });
    let vals: Vec<Value> = ids
        .into_iter()
        .map(|id| crate::wrap::wrap(rt, id))
        .collect();
    Ok(rt.new_array(&vals))
}

/// `constant(nome, valor)`: função que sempre devolve `valor`.
fn constant(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let name = str_arg(rt, args, 0)?;
    Ok(E::constant_function(rt, &name, arg(args, 1)))
}

/// `N.openTab(url, id, features)`; `false`: endereço inválido.
fn open_tab(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let u = str_arg(rt, args, 0)?;
    let id = num_arg(rt, args, 1)? as u32;
    let features = str_arg(rt, args, 2)?.chars().take(1000).collect();
    let ok = with(|s| {
        let base = s.base_url();
        let url = if u.is_empty() {
            Some("about:blank".to_string())
        } else {
            crate::url::resolve(&base, &u)
        };
        let Some(url) = url else { return false };
        s.nav_requests
            .push(NavRequest::Window { id, url, features });
        true
    });
    Ok(Value::Bool(ok))
}

/// `N.windowOp(id, "close" | "focus" | "navigate", url)`.
fn window_op(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let id = num_arg(rt, args, 0)? as u32;
    let op = str_arg(rt, args, 1)?;
    let url = if op == "navigate" {
        str_arg(rt, args, 2)?
    } else {
        String::new()
    };
    with(|s| {
        let op = match op.as_str() {
            "close" => WindowOp::Close,
            "focus" => WindowOp::Focus,
            _ => {
                let base = s.base_url();
                match crate::url::resolve(&base, &url) {
                    Some(u) => WindowOp::Navigate(u),
                    None => return,
                }
            }
        };
        s.nav_requests.push(NavRequest::WindowOp { id, op });
    });
    Ok(Value::Undefined)
}

fn scroll_to(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let cur = with(|s| s.scroll);
    let (x, y, how) = crate::geom::scroll_args(rt, args, cur)?;
    let changed = with(|s| scroll_page(s, [x, y], how, false));
    if changed {
        crate::dom::call_hook(rt, "scrolled", &[]);
    }
    Ok(Value::Undefined)
}

/// Rola a janela até `to`; `false` se ela (ainda) não saiu do lugar.
fn scroll_page(s: &mut State, to: [f32; 2], how: Behavior, by: bool) -> bool {
    let before = s.scroll;
    match s.doc.document_element() {
        Some(root) => {
            crate::motion::go(s, root, to, how, by);
        }
        None => crate::geom::request_scroll(s, to[0], to[1]),
    }
    s.scroll != before
}

fn scroll_by(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let (dx, dy, how) = crate::geom::scroll_args(rt, args, (0.0, 0.0))?;
    let changed = with(|s| {
        let to = [s.scroll.0 + dx, s.scroll.1 + dy];
        scroll_page(s, to, how, true)
    });
    if changed {
        crate::dom::call_hook(rt, "scrolled", &[]);
    }
    Ok(Value::Undefined)
}

// ------------------------------------------------------------------ outros

fn log(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let m = str_arg(rt, args, 0)?;
    with(|s| s.log(&m));
    Ok(Value::Undefined)
}

/// `N.error(texto)`: erro não capturado (já formatado com a pilha).
fn error(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let m = str_arg(rt, args, 0)?;
    // Com o valor (erro de callback ou rejeição sem tratador): vai também
    // para o console das ferramentas de desenvolvedor.
    if args.len() > 1 {
        let v = args[1];
        let kind = if m.starts_with("Uncaught (in promise)") {
            "rejection"
        } else {
            "exception"
        };
        let stack = match v {
            Value::Object(_) => rt
                .get(v, "stack")
                .ok()
                .filter(|s| matches!(s, Value::String(_)))
                .map(|s| rt.display(s))
                .unwrap_or_default(),
            _ => String::new(),
        };
        crate::devtools::record_error(rt, kind, &m, v, &stack);
    }
    with(|s| {
        s.log(&format!("[js] {m}"));
        if s.stats.errors.len() < 200 {
            s.stats.errors.push(m);
        }
    });
    Ok(Value::Undefined)
}

fn is_dark(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Bool(with(|s| s.dark)))
}

/// `N.nodeId(v)`: número do nó (para mapas no prelúdio) ou -1.
fn node_id(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    Ok(Value::Number(
        node_of(rt, arg(args, 0)).map_or(-1.0, |n| n.0 as f64),
    ))
}

/// `N.nodeById(n)`: o objeto do nó `n` (se ainda for válido).
fn node_by_id(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let n = num_arg(rt, args, 0)?;
    if n < 0.0 {
        return Ok(Value::Null);
    }
    let id = NodeId(n as u32);
    let ok = with(|s| id.index() < s.doc.len());
    Ok(if ok {
        wrap_opt(rt, Some(id))
    } else {
        Value::Null
    })
}

fn eval_text(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let src = str_arg(rt, args, 0)?;
    let name = str_arg(rt, args, 1)?;
    rt.eval_script(&src, &name).map_err(|e| e.value)
}

/// `N.postTask(f)`: tarefa sem o atraso mínimo dos timers (usada por
/// `MessageChannel`, de que o agendador do React depende).
fn post_task(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let f = arg(args, 0);
    if !E::is_callable(rt, f) {
        return Err(rt.type_error("postTask: callback"));
    }
    let r = rt.root(f);
    with(|s| s.tasks.push_back(crate::state::Task::Call(r, Vec::new())));
    Ok(Value::Undefined)
}

fn cookie_enabled(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(Value::Bool(true))
}

fn iframe_set_html(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let Some(node) = node_of(rt, arg(args, 0)) else {
        return Ok(Value::Undefined);
    };
    let html = str_arg(rt, args, 1)?;
    with(|s| {
        s.iframe_docs.remove(&node);
        s.iframe_pending.insert(node, html);
    });
    Ok(Value::Undefined)
}

/// Resumo do HTML de um documento de `<iframe>`.
pub(crate) fn frame_digest(html: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    html.hash(&mut h);
    h.finish()
}

/// `N.iframeBind(iframe, documento)`: o que mudar no documento aparece no
/// quadro.
fn iframe_bind(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    if let (Some(n), Some(root)) = (node_of(rt, arg(args, 0)), node_of(rt, arg(args, 1))) {
        with(|s| {
            let now = frame_digest(&rush_html::serialize_children(&s.doc, root));
            s.iframe_docs.insert(n, (root, now));
        });
    }
    Ok(Value::Undefined)
}

/// Realm novo (outro `Object`, `Array`...) para o `window` de um iframe da
/// mesma origem; devolve o objeto global dele (`null` se passou do teto).
fn new_realm(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    Ok(match rt.create_realm() {
        Some((_, g)) => Value::Object(g),
        None => Value::Null,
    })
}

fn post_message_opener(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let data = str_arg(rt, args, 0)?;
    let target_origin = if args.len() > 1 {
        str_arg(rt, args, 1)?
    } else {
        "*".to_string()
    };
    with(|s| {
        s.post_messages.push((target_origin, data, true));
    });
    Ok(Value::Undefined)
}

fn post_message_child(rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let data = str_arg(rt, args, 0)?;
    let target_origin = if args.len() > 1 {
        str_arg(rt, args, 1)?
    } else {
        "*".to_string()
    };
    with(|s| {
        s.post_messages.push((target_origin, data, false));
    });
    Ok(Value::Undefined)
}

/// Instala as nativas no objeto `N` (para o prelúdio) e as globais diretas.
fn get_selection_text(rt: &mut Runtime, _: Value, _: &[Value]) -> R {
    let (text, seq) = with(|s| (s.selection_text.clone(), s.selection_seq));
    let text = rt.new_string(&text);
    Ok(rt.new_array(&[Value::Number(seq as f64), text]))
}

fn set_fullscreen_js(_rt: &mut Runtime, _: Value, args: &[Value]) -> R {
    let on = matches!(args.first().copied(), Some(Value::Bool(true)));
    with(|s| {
        s.fullscreen_req = Some(on);
    });
    Ok(Value::Undefined)
}

fn clear_selection(_: &mut Runtime, _: Value, _: &[Value]) -> R {
    with(|s| {
        if !s.selection_text.is_empty() {
            s.selection_text.clear();
        }
        s.selection_cleared = true;
    });
    Ok(Value::Undefined)
}

pub(crate) fn install(rt: &mut Runtime, n: Value) {
    let g = rt.global();
    for (name, f, len) in [
        ("setTimeout", set_timeout as rush_js::NativeFn, 2),
        ("setInterval", set_interval, 2),
        ("clearTimeout", clear_timer, 1),
        ("clearInterval", clear_timer, 1),
        ("requestAnimationFrame", request_animation_frame, 1),
        ("cancelAnimationFrame", cancel_animation_frame, 1),
        ("requestIdleCallback", request_idle_callback, 1),
        ("cancelIdleCallback", cancel_idle_callback, 1),
        ("queueMicrotask", queue_microtask, 1),
        ("atob", atob, 1),
        ("btoa", btoa, 1),
        ("scrollTo", scroll_to, 2),
        ("scroll", scroll_to, 2),
        ("scrollBy", scroll_by, 2),
    ] {
        rt.define_function(g, name, f, len);
    }
    for (name, f, len) in [
        ("now", now as rush_js::NativeFn, 0),
        ("textEncode", text_encode, 1),
        ("textDecode", text_decode, 2),
        ("encodingName", encoding_name, 1),
        ("docEncoding", doc_encoding, 0),
        ("takeTimings", take_timings, 0),
        ("decodeStep", decode_step, 3),
        ("urlParse", url_parse, 2),
        ("urlSet", url_set, 3),
        ("formParse", form_parse, 1),
        ("formSerialize", form_serialize, 2),
        ("formEncoding", form_encoding, 1),
        ("encodeAs", encode_as, 2),
        ("locHref", loc_href, 0),
        ("download", download, 2),
        ("navigate", navigate, 2),
        ("openTab", open_tab, 3),
        ("dialog", crate::dialogs::dialog, 3),
        ("unloadGuard", crate::dialogs::unload_guard, 1),
        ("typed", crate::typed::marked, 1),
        ("constant", constant, 2),
        ("windowOp", window_op, 3),
        ("reload", reload, 0),
        ("setUrl", set_url, 2),
        ("historyGo", history_go, 1),
        ("historyOthers", history_others, 0),
        ("historyScroll", history_scroll, 1),
        ("scrollManual", scroll_manual, 1),
        ("toFragment", to_fragment, 0),
        ("storageGet", storage_get, 2),
        ("storageSet", storage_set, 3),
        ("storageRemove", storage_remove, 2),
        ("storageClear", storage_clear, 1),
        ("storageKey", storage_key, 2),
        ("storageLen", storage_len, 1),
        ("matchMedia", match_media, 1),
        ("mediaText", media_text, 1),
        ("cssSelectors", css_selectors, 1),
        ("registerProperty", crate::sheets::js_register_property, 4),
        ("cssSupports", css_supports, 2),
        ("device", device, 0),
        ("fetch", fetch, 6),
        ("fetchAbort", fetch_abort, 1),
        ("bodyBytes", body_bytes, 1),
        ("bodyFree", body_free, 1),
        ("randomBytes", random_bytes, 1),
        ("subtleDigest", subtle_digest, 2),
        ("subtleHmac", subtle_hmac, 3),
        ("subtleVerifyHmac", subtle_verify_hmac, 4),
        ("subtlePbkdf2", subtle_pbkdf2, 5),
        ("subtleHkdf", subtle_hkdf, 5),
        ("rect", rect, 1),
        ("layoutState", layout_state, 0),
        ("watchAnim", crate::anims::watch, 1),
        ("watchGeo", watch_geo, 1),
        ("cssAnims", crate::anims::list, 0),
        ("animTiming", crate::anims::css_timing, 1),
        ("animFrames", crate::anims::css_frames, 1),
        ("animNow", crate::anims::now, 0),
        ("animId", crate::anims::new_id, 0),
        ("animEasing", crate::anims::easing, 2),
        ("animClock", crate::anims::clock, 1),
        ("animClockSet", crate::anims::clock_set, 5),
        ("animEffect", crate::anims::effect, 4),
        ("animCancel", crate::anims::cancel, 1),
        ("animWatch", crate::anims::watch_one, 2),
        ("animForget", crate::anims::forget, 1),
        ("imgState", img_state, 1),
        ("pointerCapture", crate::pointer::capture, 1),
        ("pointerRelease", crate::pointer::release, 1),
        ("pointerHeld", crate::pointer::has, 1),
        ("hit", hit, 2),
        ("hits", hits, 2),
        ("viewport", viewport, 0),
        ("log", log, 1),
        ("error", error, 1),
        ("wheelListens", crate::wheel::js_listens, 2),
        ("isDark", is_dark, 0),
        ("nodeId", node_id, 1),
        ("tokenList", crate::dom::native_token_list, 2),
        ("nodeById", node_by_id, 1),
        ("evalText", eval_text, 2),
        ("cookieEnabled", cookie_enabled, 0),
        ("postTask", post_task, 1),
        ("computedStyle", crate::computed::get_computed_style, 2),
        ("moObserve", crate::mo::observe, 3),
        ("moDisconnect", crate::mo::disconnect, 1),
        ("moTake", crate::mo::take_records, 1),
        ("iframeSetHtml", iframe_set_html, 2),
        ("newRealm", new_realm, 0),
        ("iframeBind", iframe_bind, 2),
        ("postMessageOpener", post_message_opener, 2),
        ("postMessageChild", post_message_child, 2),
        ("pickFile", crate::dom::pick_file, 1),
        ("openPicker", crate::fields::js_open_picker, 1),
        ("isDisabled", crate::select::js_disabled, 1),
        ("validity", crate::fields::js_validity, 1),
        ("willValidate", crate::fields::js_will_validate, 1),
        ("hasControl", crate::fields::js_has_control, 2),
        ("setControl", crate::fields::js_set_control, 3),
        ("fieldDefault", crate::fields::js_default, 1),
        ("setFieldDefault", crate::fields::js_set_default, 2),
        ("inputFiles", crate::dom::input_files, 1),
        ("inputFilesSeq", crate::dom::input_files_seq, 1),
        ("setInputFiles", crate::dom::set_input_files, 2),
        ("dropInField", crate::drag::drop_in_field, 5),
        ("eraseDragged", crate::drag::erase_dragged, 1),
        ("formSubmit", crate::dom::form_submit_native, 2),
        ("formSubmitting", crate::dom::form_submitting, 1),
        ("blobPut", blob_put, 3),
        ("blobDrop", blob_drop, 1),
        ("contentBox", crate::computed::content_box, 1),
        ("mediaPlay", crate::dom::media_play_js, 1),
        ("mediaSetRate", crate::dom::media_set_rate_js, 2),
        ("setFullscreen", set_fullscreen_js, 1),
        ("getSelectionText", get_selection_text, 0),
        ("clearSelection", clear_selection, 0),
    ]
    .into_iter()
    .chain(crate::crypto::NATIVES)
    {
        rt.define_function(n, name, f, len);
    }
    crate::net::install(rt, n);
    crate::mse::install(rt, n);
    crate::flate::install(rt, n);
    crate::tracks::install(rt, n);
    crate::pip::install(rt, n);
    crate::intersect::install(rt, n);
    crate::fontset::install(rt, n);
    crate::eme::install(rt, n);
    crate::canvas::install(rt, n);
    crate::webgl::install(rt, n);
    crate::worker::install(rt, n);
    crate::platform::install(rt, n);
    let origin = with(|s| s.time_origin_epoch_ms);
    E::define_value(rt, n, "timeOrigin", Value::Number(origin), false);
}
