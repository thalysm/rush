//! `Intl` mínimo: `NumberFormat`, `DateTimeFormat`, `Collator`,
//! `PluralRules`, `RelativeTimeFormat` e `ListFormat`. As regras de en-US e
//! pt-BR estão escritas à mão, seguindo a saída do Chrome, para o caso comum
//! não carregar nada; os outros idiomas vêm dos dados do sistema (`intl_ext`)
//! e, sem eles, caem em en-US.
//!
//! Cada objeto `Intl.*` guarda suas opções resolvidas num objeto comum,
//! sob um símbolo privado (`realm.intl_slot`); `resolvedOptions()` devolve
//! uma cópia dele.

use std::cmp::Ordering;

use crate::heap::{ObjKind, Object, CONFIGURABLE, DEFAULT_ATTRS};
use crate::tz::Zone;
use crate::value::{Key, ObjRef, Value};
use crate::vm::Runtime;

use super::date::{fields, local_time, Fields};
use super::intl_ext::{self as ext, Loc};
use super::{arg, getter, method, new_plain, NResult};

const NF: usize = 0;
const DTF: usize = 1;
const COLL: usize = 2;
const PR: usize = 3;
const RTF: usize = 4;
const LF: usize = 5;
const SEG: usize = 6;

/// Componentes exigidos por `toLocale*` (ToDateTimeOptions).
pub(crate) const REQ_ANY: u8 = 0;
pub(crate) const REQ_DATE: u8 = 1;
pub(crate) const REQ_TIME: u8 = 2;

const NBSP: char = '\u{A0}';

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Lang {
    En,
    Pt,
}

pub(crate) fn init(rt: &mut Runtime) {
    let slot = rt.heap.alloc_symbol(None, true);
    rt.realm.intl_slot = Some(slot);
    let op = rt.realm.object_proto;
    let intl = new_plain(rt, op);
    let tk = Key::Sym(rt.syms.to_string_tag);
    let tv = rt.str_value("Intl");
    rt.define_data(intl, tk, tv, CONFIGURABLE);
    method(rt, intl, "getCanonicalLocales", get_canonical_locales, 1);
    let g = rt.global_obj();
    super::hidden(rt, g, "Intl", Value::Object(intl));

    let classes: [(usize, &str, crate::heap::NativeFn, &str); 7] = [
        (NF, "NumberFormat", nf_ctor, "Intl.NumberFormat"),
        (DTF, "DateTimeFormat", dtf_ctor, "Intl.DateTimeFormat"),
        (COLL, "Collator", coll_ctor, "Intl.Collator"),
        (PR, "PluralRules", pr_ctor, "Intl.PluralRules"),
        (
            RTF,
            "RelativeTimeFormat",
            rtf_ctor,
            "Intl.RelativeTimeFormat",
        ),
        (LF, "ListFormat", lf_ctor, "Intl.ListFormat"),
        (SEG, "Segmenter", seg_ctor, "Intl.Segmenter"),
    ];
    for (i, name, f, tag) in classes {
        let p = new_plain(rt, op);
        rt.realm.intl_protos[i] = Some(p);
        let c = rt.make_native(name, f, 0, true, Value::Undefined);
        let pk = rt.atoms.prototype;
        rt.define_data(c, pk, Value::Object(p), 0);
        let ck = rt.atoms.constructor;
        rt.define_data(p, ck, Value::Object(c), crate::heap::HIDDEN);
        method(rt, c, "supportedLocalesOf", supported_locales_of, 1);
        let tv = rt.str_value(tag);
        rt.define_data(p, tk, tv, CONFIGURABLE);
        method(rt, p, "resolvedOptions", resolved_options, 0);
        super::hidden(rt, intl, name, Value::Object(c));
    }
    let nfp = rt.realm.intl_protos[NF].expect("proto");
    getter(rt, nfp, "format", nf_format_getter);
    method(rt, nfp, "formatToParts", nf_format_to_parts, 1);
    let dfp = rt.realm.intl_protos[DTF].expect("proto");
    getter(rt, dfp, "format", dtf_format_getter);
    method(rt, dfp, "formatToParts", dtf_format_to_parts, 1);
    method(rt, dfp, "formatRange", dtf_format_range, 2);
    let cp = rt.realm.intl_protos[COLL].expect("proto");
    getter(rt, cp, "compare", coll_compare_getter);
    let pp = rt.realm.intl_protos[PR].expect("proto");
    method(rt, pp, "select", pr_select, 1);
    let rp = rt.realm.intl_protos[RTF].expect("proto");
    method(rt, rp, "format", rtf_format, 2);
    method(rt, rp, "formatToParts", rtf_format_to_parts, 2);
    let lp = rt.realm.intl_protos[LF].expect("proto");
    method(rt, lp, "format", lf_format, 1);
    let sp = rt.realm.intl_protos[SEG].expect("proto");
    method(rt, sp, "segment", seg_segment, 1);
}

// ------------------------------------------------------------- locales

/// Lista de locales pedida (string ou array).
fn requested_locales(rt: &mut Runtime, v: Value) -> Result<Vec<String>, Value> {
    if v.is_undefined() {
        return Ok(Vec::new());
    }
    if let Value::String(s) = v {
        return Ok(vec![rt.heap.str(s).to_rust()]);
    }
    if let Some(t) = super::extras::locale_tag(rt, v) {
        return Ok(vec![t]);
    }
    let o = rt.to_object(v)?;
    let n = super::length_of(rt, Value::Object(o))?;
    let mut out = Vec::new();
    for i in 0..n {
        let e = super::get_index(rt, Value::Object(o), i)?;
        if !matches!(e, Value::String(_) | Value::Object(_)) {
            return Err(rt.type_error("Language ID should be string or object."));
        }
        out.push(rt.to_rust(e)?);
    }
    Ok(out)
}

fn canonicalize_tag(rt: &mut Runtime, t: &str) -> Result<String, Value> {
    let parts: Vec<&str> = t.split(['-', '_']).collect();
    let ok = !t.is_empty()
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 8 && p.chars().all(|c| c.is_ascii_alphanumeric()))
        && (2..=8).contains(&parts[0].len())
        && parts[0].chars().all(|c| c.is_ascii_alphabetic());
    if !ok {
        return Err(rt.range_error(&format!("Incorrect locale information provided: {t}")));
    }
    let mut out = parts[0].to_ascii_lowercase();
    for p in &parts[1..] {
        out.push('-');
        if p.len() == 2 && p.chars().all(|c| c.is_ascii_alphabetic()) {
            out.push_str(&p.to_ascii_uppercase());
        } else if p.len() == 4 && p.chars().all(|c| c.is_ascii_alphabetic()) {
            let mut c = p.chars();
            out.extend(c.next().map(|x| x.to_ascii_uppercase()));
            out.push_str(&c.as_str().to_ascii_lowercase());
        } else {
            out.push_str(&p.to_ascii_lowercase());
        }
    }
    Ok(out)
}

/// O primeiro idioma pedido que se sabe formatar, ou o do navegador.
fn resolve_locale(rt: &mut Runtime, v: Value) -> Result<Loc, Value> {
    let req = requested_locales(rt, v)?;
    for t in &req {
        let c = canonicalize_tag(rt, t)?;
        if let Some(l) = Loc::new(&c) {
            return Ok(l);
        }
    }
    let own = rt.default_locale.clone();
    Ok(Loc::new(&own)
        .or_else(|| Loc::new("en-US"))
        .expect("en-US é do próprio motor"))
}

fn get_canonical_locales(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let req = requested_locales(rt, arg(args, 0))?;
    let mut out: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for t in req {
        let c = canonicalize_tag(rt, &t)?;
        if !seen.contains(&c) {
            out.push(rt.str_value(&c));
            seen.push(c);
        }
    }
    Ok(Value::Object(rt.alloc_array(out)))
}

fn supported_locales_of(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let req = requested_locales(rt, arg(args, 0))?;
    let mut out = Vec::new();
    for t in req {
        let c = canonicalize_tag(rt, &t)?;
        if Loc::new(&c).is_some() {
            out.push(rt.str_value(&c));
        }
    }
    Ok(Value::Object(rt.alloc_array(out)))
}

// -------------------------------------------------------------- opções

/// GetOption para strings (com valores permitidos).
fn opt_str(
    rt: &mut Runtime,
    opts: Value,
    name: &str,
    allowed: &[&str],
) -> Result<Option<String>, Value> {
    if !opts.is_object() {
        return Ok(None);
    }
    let k = super::key(rt, name);
    let v = rt.get_prop(opts, k)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let s = rt.to_rust(v)?;
    if !allowed.is_empty() && !allowed.contains(&s.as_str()) {
        return Err(rt.range_error(&format!(
            "Value {s} out of range for Intl options property {name}"
        )));
    }
    Ok(Some(s))
}

fn opt_bool(rt: &mut Runtime, opts: Value, name: &str) -> Result<Option<bool>, Value> {
    if !opts.is_object() {
        return Ok(None);
    }
    let k = super::key(rt, name);
    let v = rt.get_prop(opts, k)?;
    if v.is_undefined() {
        return Ok(None);
    }
    Ok(Some(rt.to_boolean(v)))
}

fn opt_num(
    rt: &mut Runtime,
    opts: Value,
    name: &str,
    min: f64,
    max: f64,
) -> Result<Option<u32>, Value> {
    if !opts.is_object() {
        return Ok(None);
    }
    let k = super::key(rt, name);
    let v = rt.get_prop(opts, k)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let n = rt.to_number(v)?;
    if n.is_nan() || n < min || n > max {
        return Err(rt.range_error(&format!("{name} value is out of range.")));
    }
    Ok(Some(n.floor() as u32))
}

/// Objeto de configuração guardado no slot privado.
fn store(rt: &mut Runtime, o: ObjRef, cfg: ObjRef) {
    let slot = rt.realm.intl_slot.expect("intl slot");
    rt.define_data(o, Key::Sym(slot), Value::Object(cfg), 0);
}

pub(super) fn put(rt: &mut Runtime, cfg: ObjRef, name: &str, v: Value) {
    let k = super::key(rt, name);
    rt.define_data(cfg, k, v, DEFAULT_ATTRS);
}

pub(super) fn put_str(rt: &mut Runtime, cfg: ObjRef, name: &str, v: &str) {
    let sv = rt.str_value(v);
    put(rt, cfg, name, sv);
}

fn cfg_of(rt: &mut Runtime, this: Value, kind: usize, what: &str) -> Result<ObjRef, Value> {
    if let Value::Object(o) = this {
        if let Some(slot) = rt.realm.intl_slot {
            if let Some(Value::Object(c)) = crate::vm::props::get_data_quiet(rt, o, Key::Sym(slot))
            {
                let tag = super::key(rt, "__kind");
                if matches!(crate::vm::props::get_data_quiet(rt, c, tag), Some(Value::Number(n)) if n == kind as f64)
                {
                    return Ok(c);
                }
            }
        }
    }
    Err(rt.type_error(&format!("Method {what} called on incompatible receiver")))
}

pub(super) fn cfg_get(rt: &mut Runtime, cfg: ObjRef, name: &str) -> Value {
    let k = super::key(rt, name);
    crate::vm::props::get_data_quiet(rt, cfg, k).unwrap_or(Value::Undefined)
}

pub(super) fn cfg_string(rt: &mut Runtime, cfg: ObjRef, name: &str) -> Option<String> {
    match cfg_get(rt, cfg, name) {
        Value::String(s) => Some(rt.heap.str(s).to_rust()),
        _ => None,
    }
}

fn cfg_u32(rt: &mut Runtime, cfg: ObjRef, name: &str) -> Option<u32> {
    match cfg_get(rt, cfg, name) {
        Value::Number(n) => Some(n as u32),
        _ => None,
    }
}

fn cfg_lang(rt: &mut Runtime, cfg: ObjRef) -> Lang {
    match cfg_string(rt, cfg, "locale") {
        Some(l) if l.starts_with("pt") => Lang::Pt,
        _ => Lang::En,
    }
}

fn new_intl_object(rt: &mut Runtime, kind: usize) -> Result<(ObjRef, ObjRef), Value> {
    let nt = rt.native_new_target;
    let dp = rt.realm.intl_protos[kind];
    let proto = if nt.is_undefined() {
        dp
    } else {
        rt.proto_from_ctor(nt, dp)?
    };
    let o = rt.alloc_obj(Object::new(proto, ObjKind::Ordinary));
    let cfg = new_plain(rt, None);
    put(rt, cfg, "__kind", Value::Number(kind as f64));
    store(rt, o, cfg);
    Ok((o, cfg))
}

fn resolved_options(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let Value::Object(o) = this else {
        return Err(rt.type_error("resolvedOptions called on incompatible receiver"));
    };
    let slot = rt.realm.intl_slot.expect("intl slot");
    let Some(Value::Object(cfg)) = crate::vm::props::get_data_quiet(rt, o, Key::Sym(slot)) else {
        return Err(rt.type_error("resolvedOptions called on incompatible receiver"));
    };
    let op = rt.realm.object_proto;
    let r = new_plain(rt, op);
    for (k, _) in rt.own_keys_attrs(cfg) {
        if let Key::Str(_) = k {
            let name = rt.key_display(k);
            if name.starts_with("__") {
                continue;
            }
            if let Some(v) = crate::vm::props::get_data_quiet(rt, cfg, k) {
                rt.define_data(r, k, v, DEFAULT_ATTRS);
            }
        }
    }
    Ok(Value::Object(r))
}

// -------------------------------------------------------- NumberFormat

struct NumOpts {
    lang: Lang,
    style: String,
    currency: Option<String>,
    currency_display: String,
    unit: Option<String>,
    notation: String,
    min_int: u32,
    min_frac: u32,
    max_frac: u32,
    max_sig: Option<u32>,
    min_sig: Option<u32>,
    grouping: bool,
    sign: String,
    unit_display: String,
    compact_long: bool,
}

fn currency_digits(c: &str) -> u32 {
    match c {
        "JPY" | "KRW" | "CLP" | "VND" | "ISK" | "PYG" => 0,
        "BHD" | "KWD" | "OMR" | "JOD" | "TND" => 3,
        _ => 2,
    }
}

/// Lê as opções do usuário e grava a configuração resolvida em `cfg`.
fn nf_setup(rt: &mut Runtime, cfg: ObjRef, locales: Value, options: Value) -> Result<(), Value> {
    let mut loc = resolve_locale(rt, locales)?;
    let opts = if options.is_undefined() {
        Value::Undefined
    } else {
        Value::Object(rt.to_object(options)?)
    };
    let nu = opt_str(rt, opts, "numberingSystem", &[])?;
    if let Some(n) = nu.filter(|n| n != "latn" || !loc.native) {
        loc.full = ext::with_keyword(&loc.full, "nu", &n);
        loc.native = false;
    }
    loc.store(rt, cfg);
    ext::put_defaults(rt, cfg, false);
    let style = opt_str(
        rt,
        opts,
        "style",
        &["decimal", "percent", "currency", "unit"],
    )?
    .unwrap_or_else(|| "decimal".into());
    put_str(rt, cfg, "style", &style);
    let currency = opt_str(rt, opts, "currency", &[])?.map(|c| c.to_ascii_uppercase());
    let cdisp = opt_str(
        rt,
        opts,
        "currencyDisplay",
        &["code", "symbol", "narrowSymbol", "name"],
    )?
    .unwrap_or_else(|| "symbol".into());
    let unit = opt_str(rt, opts, "unit", &[])?;
    let udisp = opt_str(rt, opts, "unitDisplay", &["short", "narrow", "long"])?
        .unwrap_or_else(|| "short".into());
    if style == "currency" {
        let Some(c) = &currency else {
            return Err(rt.type_error("Currency code is required with currency style."));
        };
        put_str(rt, cfg, "currency", c);
        put_str(rt, cfg, "currencyDisplay", &cdisp);
    }
    if style == "unit" {
        let Some(u) = &unit else {
            return Err(rt.type_error("Unit is required with unit style."));
        };
        put_str(rt, cfg, "unit", u);
        put_str(rt, cfg, "unitDisplay", &udisp);
    }
    let notation = opt_str(
        rt,
        opts,
        "notation",
        &["standard", "scientific", "engineering", "compact"],
    )?
    .unwrap_or_else(|| "standard".into());
    let cdisplay = opt_str(rt, opts, "compactDisplay", &["short", "long"])?;
    if notation == "compact" {
        put_str(
            rt,
            cfg,
            "compactDisplay",
            cdisplay.as_deref().unwrap_or("short"),
        );
    }
    let min_int = opt_num(rt, opts, "minimumIntegerDigits", 1.0, 21.0)?.unwrap_or(1);
    let mnfd = opt_num(rt, opts, "minimumFractionDigits", 0.0, 100.0)?;
    let mxfd = opt_num(rt, opts, "maximumFractionDigits", 0.0, 100.0)?;
    let mnsd = opt_num(rt, opts, "minimumSignificantDigits", 1.0, 21.0)?;
    let mxsd = opt_num(rt, opts, "maximumSignificantDigits", 1.0, 21.0)?;
    let (dmin, dmax) = match style.as_str() {
        "currency" => {
            let d = currency_digits(currency.as_deref().unwrap_or(""));
            (d, d)
        }
        "percent" => (0, 0),
        _ if notation == "compact" => (0, 0),
        _ => (0, 3),
    };
    let min_frac = mnfd.unwrap_or_else(|| dmin.min(mxfd.unwrap_or(dmin)));
    let max_frac = mxfd.unwrap_or_else(|| dmax.max(min_frac));
    if min_frac > max_frac {
        return Err(rt.range_error("maximumFractionDigits value is out of range."));
    }
    put(
        rt,
        cfg,
        "minimumIntegerDigits",
        Value::Number(min_int as f64),
    );
    if mnsd.is_some() || mxsd.is_some() {
        let a = mnsd.unwrap_or(1);
        let b = mxsd.unwrap_or(21);
        if a > b {
            return Err(rt.range_error("maximumSignificantDigits value is out of range."));
        }
        put(rt, cfg, "minimumSignificantDigits", Value::Number(a as f64));
        put(rt, cfg, "maximumSignificantDigits", Value::Number(b as f64));
    } else {
        put(
            rt,
            cfg,
            "minimumFractionDigits",
            Value::Number(min_frac as f64),
        );
        put(
            rt,
            cfg,
            "maximumFractionDigits",
            Value::Number(max_frac as f64),
        );
    }
    let grouping = if opts.is_object() {
        let k = super::key(rt, "useGrouping");
        let v = rt.get_prop(opts, k)?;
        match v {
            Value::Undefined => true,
            Value::String(s) => {
                let t = rt.heap.str(s).to_rust();
                t != "false"
            }
            v => rt.to_boolean(v),
        }
    } else {
        true
    };
    let ug = if grouping {
        rt.str_value("auto")
    } else {
        Value::Bool(false)
    };
    put(rt, cfg, "useGrouping", ug);
    put_str(rt, cfg, "notation", &notation);
    let sign = opt_str(
        rt,
        opts,
        "signDisplay",
        &["auto", "never", "always", "exceptZero", "negative"],
    )?
    .unwrap_or_else(|| "auto".into());
    put_str(rt, cfg, "signDisplay", &sign);
    let accounting = opt_str(rt, opts, "currencySign", &["standard", "accounting"])?.as_deref()
        == Some("accounting")
        && style == "currency";
    let rounding = opt_str(
        rt,
        opts,
        "roundingMode",
        &[
            "ceil",
            "floor",
            "expand",
            "trunc",
            "halfCeil",
            "halfFloor",
            "halfExpand",
            "halfTrunc",
            "halfEven",
        ],
    )?;
    let strip = opt_str(rt, opts, "trailingZeroDisplay", &["auto", "stripIfInteger"])?.as_deref()
        == Some("stripIfInteger");
    // O que as regras próprias não cobrem.
    let own_currency = matches!(
        currency.as_deref(),
        Some("BRL" | "USD" | "EUR" | "GBP" | "JPY" | "INR")
    ) && cdisp != "name";
    if accounting
        || strip
        || (style == "currency" && !own_currency)
        || rounding.as_deref().is_some_and(|r| r != "halfExpand")
        || matches!(notation.as_str(), "scientific" | "engineering")
    {
        loc.force_host(rt, cfg);
    }
    if ext::of(rt, cfg).is_some() {
        let auto = mnfd.is_none() && mxfd.is_none() && mnsd.is_none() && mxsd.is_none();
        let sk = ext::number_skeleton(rt, cfg, auto, accounting, rounding.as_deref(), strip);
        put_str(rt, cfg, "__skeleton", &sk);
    }
    Ok(())
}

fn nf_load(rt: &mut Runtime, cfg: ObjRef) -> NumOpts {
    let grouping = !matches!(cfg_get(rt, cfg, "useGrouping"), Value::Bool(false));
    NumOpts {
        lang: cfg_lang(rt, cfg),
        style: cfg_string(rt, cfg, "style").unwrap_or_default(),
        currency: cfg_string(rt, cfg, "currency"),
        currency_display: cfg_string(rt, cfg, "currencyDisplay").unwrap_or_default(),
        unit: cfg_string(rt, cfg, "unit"),
        notation: cfg_string(rt, cfg, "notation").unwrap_or_default(),
        min_int: cfg_u32(rt, cfg, "minimumIntegerDigits").unwrap_or(1),
        min_frac: cfg_u32(rt, cfg, "minimumFractionDigits").unwrap_or(0),
        max_frac: cfg_u32(rt, cfg, "maximumFractionDigits").unwrap_or(3),
        max_sig: cfg_u32(rt, cfg, "maximumSignificantDigits"),
        min_sig: cfg_u32(rt, cfg, "minimumSignificantDigits"),
        grouping,
        sign: cfg_string(rt, cfg, "signDisplay").unwrap_or_default(),
        unit_display: cfg_string(rt, cfg, "unitDisplay").unwrap_or_default(),
        compact_long: cfg_string(rt, cfg, "compactDisplay").as_deref() == Some("long"),
    }
}

/// Dígitos decimais mais curtos de `x` (> 0): (dígitos, posição do ponto).
fn shortest_digits(x: f64) -> (Vec<u8>, i32) {
    let s = format!("{x:e}");
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    let digits: Vec<u8> = m
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    (digits, e + 1)
}

/// Arredonda (meio para longe do zero) mantendo `keep` dígitos.
fn round_digits(d: &mut Vec<u8>, point: &mut i32, keep: i32) {
    if keep < 0 {
        d.clear();
        return;
    }
    let keep = keep as usize;
    if d.len() <= keep {
        return;
    }
    let up = d[keep] >= 5;
    d.truncate(keep);
    if up {
        let mut i = keep;
        loop {
            if i == 0 {
                d.insert(0, 1);
                *point += 1;
                break;
            }
            i -= 1;
            if d[i] == 9 {
                d[i] = 0;
            } else {
                d[i] += 1;
                break;
            }
        }
    }
}

/// Parte inteira e fração (texto em ASCII) de |x| conforme as opções.
fn digits_of(x: f64, o: &NumOpts) -> (String, String) {
    if x == 0.0 {
        let int = "0".repeat(o.min_int.max(1) as usize);
        let frac = match (o.min_sig, o.max_sig) {
            (Some(s), _) => "0".repeat(s.saturating_sub(1) as usize),
            _ => "0".repeat(o.min_frac as usize),
        };
        return (int, frac);
    }
    let (mut d, mut point) = shortest_digits(x);
    let (min_frac, keep) = match o.max_sig {
        Some(ms) => (0, ms as i32),
        None => (o.min_frac, point + o.max_frac as i32),
    };
    round_digits(&mut d, &mut point, keep);
    let mut int = String::new();
    let mut frac = String::new();
    for i in 0..point.max(0) {
        int.push((b'0' + d.get(i as usize).copied().unwrap_or(0)) as char);
    }
    if point < 0 {
        for _ in 0..(-point) {
            frac.push('0');
        }
    }
    for (i, &dig) in d.iter().enumerate() {
        if (i as i32) >= point {
            frac.push((b'0' + dig) as char);
        }
    }
    let min_frac = match o.min_sig {
        Some(s) => {
            let sig_int = int.trim_start_matches('0').len() as u32;
            s.saturating_sub(sig_int).max(min_frac)
        }
        None => min_frac,
    };
    while frac.len() > min_frac as usize && frac.ends_with('0') {
        frac.pop();
    }
    while frac.len() < min_frac as usize {
        frac.push('0');
    }
    if int.is_empty() {
        int.push('0');
    }
    while int.len() < o.min_int as usize {
        int.insert(0, '0');
    }
    (int, frac)
}

fn group_int(int: &str, min2: bool) -> Vec<String> {
    if int.len() <= 3 || (min2 && int.len() == 4) {
        return vec![int.to_string()];
    }
    let mut out = Vec::new();
    let first = int.len() % 3;
    if first > 0 {
        out.push(int[..first].to_string());
    }
    let mut i = first;
    while i < int.len() {
        out.push(int[i..i + 3].to_string());
        i += 3;
    }
    out
}

fn currency_symbol(lang: Lang, c: &str, display: &str) -> String {
    if display == "code" || display == "name" {
        return c.to_string();
    }
    match (lang, c) {
        (_, "BRL") => "R$".into(),
        (Lang::En, "USD") => "$".into(),
        (Lang::Pt, "USD") => "US$".into(),
        (_, "EUR") => "€".into(),
        (_, "GBP") => "£".into(),
        (_, "JPY") => "¥".into(),
        (Lang::En, "CAD") => "CA$".into(),
        (Lang::En, "AUD") => "A$".into(),
        (_, "INR") => "₹".into(),
        _ if display == "narrowSymbol" && c == "USD" => "$".into(),
        _ => c.to_string(),
    }
}

/// Nome por extenso de uma unidade (`unitDisplay: "long"`).
fn unit_long(lang: Lang, unit: &str, plural: bool) -> Option<String> {
    let (en, en_pl, pt, pt_pl) = match unit {
        "byte" => ("byte", "bytes", "byte", "bytes"),
        "kilobyte" => ("kilobyte", "kilobytes", "kilobyte", "kilobytes"),
        "megabyte" => ("megabyte", "megabytes", "megabyte", "megabytes"),
        "gigabyte" => ("gigabyte", "gigabytes", "gigabyte", "gigabytes"),
        "terabyte" => ("terabyte", "terabytes", "terabyte", "terabytes"),
        "kilometer" => ("kilometer", "kilometers", "quilômetro", "quilômetros"),
        "meter" => ("meter", "meters", "metro", "metros"),
        "centimeter" => ("centimeter", "centimeters", "centímetro", "centímetros"),
        "millimeter" => ("millimeter", "millimeters", "milímetro", "milímetros"),
        "kilogram" => ("kilogram", "kilograms", "quilograma", "quilogramas"),
        "gram" => ("gram", "grams", "grama", "gramas"),
        "liter" => ("liter", "liters", "litro", "litros"),
        "milliliter" => ("milliliter", "milliliters", "mililitro", "mililitros"),
        "celsius" => (
            "degree Celsius",
            "degrees Celsius",
            "grau Celsius",
            "graus Celsius",
        ),
        "fahrenheit" => (
            "degree Fahrenheit",
            "degrees Fahrenheit",
            "grau Fahrenheit",
            "graus Fahrenheit",
        ),
        "percent" => ("percent", "percent", "por cento", "por cento"),
        "second" => ("second", "seconds", "segundo", "segundos"),
        "minute" => ("minute", "minutes", "minuto", "minutos"),
        "hour" => ("hour", "hours", "hora", "horas"),
        "day" => ("day", "days", "dia", "dias"),
        "week" => ("week", "weeks", "semana", "semanas"),
        "month" => ("month", "months", "mês", "meses"),
        "year" => ("year", "years", "ano", "anos"),
        "kilometer-per-hour" => (
            "kilometer per hour",
            "kilometers per hour",
            "quilômetro por hora",
            "quilômetros por hora",
        ),
        _ => return None,
    };
    Some(
        match (lang, plural) {
            (Lang::En, false) => en,
            (Lang::En, true) => en_pl,
            (Lang::Pt, false) => pt,
            (Lang::Pt, true) => pt_pl,
        }
        .to_string(),
    )
}

fn unit_label(lang: Lang, unit: &str, plural: bool) -> String {
    let short = match unit {
        "byte" => "byte",
        "kilobyte" => "kB",
        "megabyte" => "MB",
        "gigabyte" => "GB",
        "terabyte" => "TB",
        "kilometer" => "km",
        "meter" => "m",
        "centimeter" => "cm",
        "millimeter" => "mm",
        "kilogram" => "kg",
        "gram" => "g",
        "liter" => "L",
        "milliliter" => "mL",
        "celsius" => "°C",
        "fahrenheit" => "°F",
        "percent" => "%",
        "kilometer-per-hour" => "km/h",
        "second" => match lang {
            Lang::En => "sec",
            Lang::Pt => "s",
        },
        "minute" => "min",
        "hour" => match lang {
            Lang::En => "hr",
            Lang::Pt => "h",
        },
        "day" => {
            return match (lang, plural) {
                (Lang::En, false) => "day".into(),
                (Lang::En, true) => "days".into(),
                (Lang::Pt, false) => "dia".into(),
                (Lang::Pt, true) => "dias".into(),
            }
        }
        "week" => {
            return match (lang, plural) {
                (Lang::En, false) => "wk".into(),
                (Lang::En, true) => "wks".into(),
                (Lang::Pt, false) => "sem.".into(),
                (Lang::Pt, true) => "sem.".into(),
            }
        }
        other => other,
    };
    short.to_string()
}

/// Partes de `x` com a configuração de um `NumberFormat`.
fn nf_format(rt: &mut Runtime, cfg: ObjRef, x: f64) -> Vec<(&'static str, String)> {
    if let Some(p) = ext::number_parts(rt, cfg, x) {
        return p;
    }
    let o = nf_load(rt, cfg);
    nf_parts(&o, x)
}

/// Formata um número em partes (`type`, valor).
fn nf_parts(o: &NumOpts, x: f64) -> Vec<(&'static str, String)> {
    let (gsep, dsep) = match o.lang {
        Lang::En => (",", "."),
        Lang::Pt => (".", ","),
    };
    let mut parts: Vec<(&'static str, String)> = Vec::new();
    let neg = x < 0.0 || (x == 0.0 && x.is_sign_negative());
    let mut v = x.abs();
    if o.style == "percent" {
        v *= 100.0;
    }
    let show_minus = match o.sign.as_str() {
        "never" => false,
        "exceptZero" | "negative" => neg && v != 0.0,
        _ => neg,
    };
    let show_plus = match o.sign.as_str() {
        "always" => !neg,
        "exceptZero" => !neg && v != 0.0,
        _ => false,
    };
    let mut prefix_currency = None;
    if o.style == "currency" {
        let c = o.currency.clone().unwrap_or_default();
        prefix_currency = Some(currency_symbol(o.lang, &c, &o.currency_display));
    }
    let sign_part = |parts: &mut Vec<(&'static str, String)>| {
        if show_minus {
            parts.push(("minusSign", "-".into()));
        } else if show_plus {
            parts.push(("plusSign", "+".into()));
        }
    };
    sign_part(&mut parts);
    if let Some(sym) = &prefix_currency {
        parts.push(("currency", sym.clone()));
        let needs_space = o.lang == Lang::Pt || sym.chars().all(|c| c.is_ascii_uppercase());
        if needs_space {
            parts.push(("literal", NBSP.to_string()));
        }
    }
    if v.is_nan() {
        parts.push(("nan", "NaN".into()));
    } else if v.is_infinite() {
        parts.push(("infinity", "∞".into()));
    } else {
        let mut compact = None;
        let mut opts_eff = NumOpts { ..clone_opts(o) };
        if o.notation == "compact" && v >= 1000.0 {
            let (div, en, pt) = match (o.compact_long, v) {
                (false, v) if v >= 1e12 => (1e12, "T", " tri"),
                (false, v) if v >= 1e9 => (1e9, "B", " bi"),
                (false, v) if v >= 1e6 => (1e6, "M", " mi"),
                (false, _) => (1e3, "K", " mil"),
                (true, v) if v >= 1e12 => (1e12, " trillion", " trilhões"),
                (true, v) if v >= 1e9 => (1e9, " billion", " bilhões"),
                (true, v) if v >= 1e6 => (1e6, " million", " milhões"),
                (true, _) => (1e3, " thousand", " mil"),
            };
            v /= div;
            compact = Some(match o.lang {
                Lang::En => en,
                Lang::Pt => pt,
            });
            if opts_eff.max_sig.is_none() && o.max_frac == 0 && o.min_frac == 0 {
                if v < 100.0 {
                    opts_eff.max_sig = Some(2);
                } else {
                    opts_eff.max_frac = 0;
                }
            }
        } else if o.notation == "compact" && opts_eff.max_sig.is_none() && o.max_frac == 0 {
            opts_eff.max_sig = Some(2);
            if v >= 100.0 {
                opts_eff.max_sig = None;
            }
        }
        let (int, frac) = digits_of(v, &opts_eff);
        let groups = if o.grouping {
            group_int(&int, o.notation == "compact")
        } else {
            vec![int]
        };
        for (i, g) in groups.into_iter().enumerate() {
            if i > 0 {
                parts.push(("group", gsep.into()));
            }
            parts.push(("integer", g));
        }
        if !frac.is_empty() {
            parts.push(("decimal", dsep.into()));
            parts.push(("fraction", frac));
        }
        if let Some(c) = compact {
            if let Some(stripped) = c.strip_prefix(' ') {
                let sp = if o.compact_long { ' ' } else { NBSP };
                parts.push(("literal", sp.to_string()));
                parts.push(("compact", stripped.into()));
            } else {
                parts.push(("compact", c.into()));
            }
        }
    }
    if o.style == "percent" {
        parts.push(("percentSign", "%".into()));
    }
    if o.style == "unit" {
        let u = o.unit.clone().unwrap_or_default();
        let plural = (x.abs() - 1.0).abs() > f64::EPSILON;
        let long = if o.unit_display == "long" {
            unit_long(o.lang, &u, plural)
        } else {
            None
        };
        let label = long.unwrap_or_else(|| unit_label(o.lang, &u, plural));
        if label != "%" || o.unit_display == "long" {
            parts.push(("literal", " ".into()));
        }
        parts.push(("unit", label));
    }
    parts.retain(|(_, s)| !s.is_empty());
    parts
}

fn clone_opts(o: &NumOpts) -> NumOpts {
    NumOpts {
        lang: o.lang,
        style: o.style.clone(),
        currency: o.currency.clone(),
        currency_display: o.currency_display.clone(),
        unit: o.unit.clone(),
        notation: o.notation.clone(),
        min_int: o.min_int,
        min_frac: o.min_frac,
        max_frac: o.max_frac,
        max_sig: o.max_sig,
        min_sig: o.min_sig,
        grouping: o.grouping,
        sign: o.sign.clone(),
        unit_display: o.unit_display.clone(),
        compact_long: o.compact_long,
    }
}

fn join_parts(parts: &[(&'static str, String)]) -> String {
    parts.iter().map(|(_, s)| s.as_str()).collect()
}

/// Valor numérico a formatar (Number ou BigInt aproximado).
fn numeric_arg(rt: &mut Runtime, v: Value) -> Result<f64, Value> {
    let n = rt.to_numeric(v)?;
    Ok(match n {
        Value::BigInt(b) => rt.heap.big(b).to_f64(),
        Value::Number(x) => x,
        _ => f64::NAN,
    })
}

fn nf_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let (o, cfg) = new_intl_object(rt, NF)?;
    nf_setup(rt, cfg, arg(args, 0), arg(args, 1))?;
    Ok(Value::Object(o))
}

fn nf_bound_format(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let Value::Object(cfg) = rt.callee_data() else {
        return Ok(Value::Undefined);
    };
    let x = numeric_arg(rt, arg(args, 0))?;
    let s = join_parts(&nf_format(rt, cfg, x));
    Ok(rt.str_value(&s))
}

fn bound_getter(
    rt: &mut Runtime,
    this: Value,
    kind: usize,
    what: &str,
    f: crate::heap::NativeFn,
    len: u32,
) -> NResult {
    let cfg = cfg_of(rt, this, kind, what)?;
    let cached = cfg_get(rt, cfg, "__bound");
    if cached.is_object() {
        return Ok(cached);
    }
    let b = rt.make_native("", f, len, false, Value::Object(cfg));
    put(rt, cfg, "__bound", Value::Object(b));
    Ok(Value::Object(b))
}

fn nf_format_getter(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    bound_getter(
        rt,
        this,
        NF,
        "Intl.NumberFormat.prototype.format",
        nf_bound_format,
        1,
    )
}

fn parts_array(rt: &mut Runtime, parts: Vec<(&'static str, String)>) -> Value {
    let mut items = Vec::with_capacity(parts.len());
    let op = rt.realm.object_proto;
    for (t, v) in parts {
        let o = new_plain(rt, op);
        put_str(rt, o, "type", t);
        put_str(rt, o, "value", &v);
        items.push(Value::Object(o));
    }
    Value::Object(rt.alloc_array(items))
}

fn nf_format_to_parts(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cfg = cfg_of(rt, this, NF, "Intl.NumberFormat.prototype.formatToParts")?;
    let x = numeric_arg(rt, arg(args, 0))?;
    let parts = nf_format(rt, cfg, x);
    Ok(parts_array(rt, parts))
}

/// `Number.prototype.toLocaleString` / `BigInt.prototype.toLocaleString`.
pub(crate) fn format_number_with(
    rt: &mut Runtime,
    x: f64,
    locales: Value,
    options: Value,
) -> Result<String, Value> {
    let cfg = new_plain(rt, None);
    nf_setup(rt, cfg, locales, options)?;
    Ok(join_parts(&nf_format(rt, cfg, x)))
}

// ------------------------------------------------------ DateTimeFormat

const MONTHS_PT: [&str; 12] = [
    "janeiro",
    "fevereiro",
    "março",
    "abril",
    "maio",
    "junho",
    "julho",
    "agosto",
    "setembro",
    "outubro",
    "novembro",
    "dezembro",
];
const DAYS_PT: [&str; 7] = [
    "domingo",
    "segunda-feira",
    "terça-feira",
    "quarta-feira",
    "quinta-feira",
    "sexta-feira",
    "sábado",
];

struct DateOpts {
    lang: Lang,
    /// Deslocamento do fuso nesta data, em minutos.
    tz: i32,
    /// Nome do fuso para `timeZoneName`, já no estilo pedido.
    tz_text: String,
    weekday: Option<String>,
    year: Option<String>,
    month: Option<String>,
    day: Option<String>,
    hour: Option<String>,
    minute: Option<String>,
    second: Option<String>,
    frac: Option<u32>,
    tz_name: Option<String>,
    hour12: bool,
    date_style: Option<String>,
    time_style: Option<String>,
}

const COMPONENTS: [&str; 9] = [
    "weekday",
    "era",
    "year",
    "month",
    "day",
    "dayPeriod",
    "hour",
    "minute",
    "second",
];

fn dtf_setup(
    rt: &mut Runtime,
    cfg: ObjRef,
    locales: Value,
    options: Value,
    required: u8,
    defaults: u8,
) -> Result<(), Value> {
    let mut loc = resolve_locale(rt, locales)?;
    let opts = if options.is_undefined() {
        Value::Undefined
    } else {
        Value::Object(rt.to_object(options)?)
    };
    for (key, name, own) in [
        ("ca", "calendar", "gregory"),
        ("nu", "numberingSystem", "latn"),
    ] {
        let v = opt_str(rt, opts, name, &[])?;
        if let Some(v) = v.filter(|v| v != own || !loc.native) {
            loc.full = ext::with_keyword(&loc.full, key, &v);
            loc.native = false;
        }
    }
    loc.store(rt, cfg);
    ext::put_defaults(rt, cfg, true);
    let lang = loc.lang;
    let h12 = opt_bool(rt, opts, "hour12")?;
    let hc = opt_str(rt, opts, "hourCycle", &["h11", "h12", "h23", "h24"])?;
    let zone = match opt_str(rt, opts, "timeZone", &[])? {
        Some(t) => match super::date::zone_named(&t) {
            Some(z) => z,
            None => return Err(rt.range_error(&format!("Invalid time zone specified: {t}"))),
        },
        None => super::date::local_zone(rt),
    };
    put_str(rt, cfg, "timeZone", &zone.name);
    let mut any = false;
    let mut vals: Vec<(&str, Option<String>)> = Vec::new();
    for c in COMPONENTS {
        let allowed: &[&str] = match c {
            "weekday" | "era" | "dayPeriod" => &["narrow", "short", "long"],
            "month" => &["numeric", "2-digit", "narrow", "short", "long"],
            _ => &["numeric", "2-digit"],
        };
        let v = opt_str(rt, opts, c, allowed)?;
        if v.is_some() {
            any = true;
        }
        vals.push((c, v));
    }
    let frac = opt_num(rt, opts, "fractionalSecondDigits", 1.0, 3.0)?;
    let tzn = opt_str(
        rt,
        opts,
        "timeZoneName",
        &[
            "short",
            "long",
            "shortOffset",
            "longOffset",
            "shortGeneric",
            "longGeneric",
        ],
    )?;
    let ds = opt_str(rt, opts, "dateStyle", &["full", "long", "medium", "short"])?;
    let ts = opt_str(rt, opts, "timeStyle", &["full", "long", "medium", "short"])?;
    if (ds.is_some() || ts.is_some()) && (any || frac.is_some() || tzn.is_some()) {
        return Err(
            rt.type_error("Can't set option dateStyle/timeStyle with other date-time components")
        );
    }
    if ds.is_none() && ts.is_none() {
        let has = |names: &[&str]| vals.iter().any(|(n, v)| names.contains(n) && v.is_some());
        let need_defaults = match required {
            REQ_DATE => !has(&["weekday", "year", "month", "day"]),
            REQ_TIME => !has(&["dayPeriod", "hour", "minute", "second"]) && frac.is_none(),
            _ => frac.is_none() && !vals.iter().any(|(n, v)| *n != "era" && v.is_some()),
        };
        if need_defaults {
            let set: &[&str] = match defaults {
                REQ_DATE => &["year", "month", "day"],
                REQ_TIME => &["hour", "minute", "second"],
                _ => &["year", "month", "day", "hour", "minute", "second"],
            };
            for (n, v) in vals.iter_mut() {
                if set.contains(n) {
                    *v = Some("numeric".into());
                }
            }
        }
    }
    // Era, período do dia e as contagens 0–11 e 1–24 são com o sistema.
    if vals
        .iter()
        .any(|(n, v)| matches!(*n, "era" | "dayPeriod") && v.is_some())
        || (h12.is_none() && matches!(hc.as_deref(), Some("h11" | "h24")))
    {
        loc.force_host(rt, cfg);
    }
    let want = ext::DateWant {
        vals: &vals,
        frac,
        tz_name: tzn.as_deref(),
        date_style: ds.as_deref(),
        time_style: ts.as_deref(),
        hour12: h12,
        hour_cycle: hc.as_deref(),
    };
    let done = ext::date_setup(rt, cfg, &want);
    let has_hour = !done && (vals.iter().any(|(n, v)| *n == "hour" && v.is_some()) || ts.is_some());
    if has_hour {
        let hour12 = match (h12, hc.as_deref()) {
            (Some(b), _) => b,
            (None, Some(c)) => c == "h11" || c == "h12",
            (None, None) => lang == Lang::En,
        };
        put_str(rt, cfg, "hourCycle", if hour12 { "h12" } else { "h23" });
        put(rt, cfg, "hour12", Value::Bool(hour12));
    }
    for (n, v) in vals {
        if let Some(v) = v.filter(|_| !done) {
            put_str(rt, cfg, n, &v);
        }
    }
    if let Some(f) = frac {
        put(rt, cfg, "fractionalSecondDigits", Value::Number(f as f64));
    }
    if let Some(t) = tzn {
        put_str(rt, cfg, "timeZoneName", &t);
    }
    if let Some(d) = ds {
        put_str(rt, cfg, "dateStyle", &d);
    }
    if let Some(t) = ts {
        put_str(rt, cfg, "timeStyle", &t);
    }
    Ok(())
}

fn dtf_load(rt: &mut Runtime, cfg: ObjRef, t: f64) -> DateOpts {
    let lang = cfg_lang(rt, cfg);
    let zone = match cfg_string(rt, cfg, "timeZone") {
        Some(n) => super::date::zone_named(&n),
        None => None,
    }
    .unwrap_or_else(|| super::date::local_zone(rt));
    let tz_name = cfg_string(rt, cfg, "timeZoneName");
    let time_style = cfg_string(rt, cfg, "timeStyle");
    let shown = tz_name.as_deref().or(match time_style.as_deref() {
        Some("full") => Some("long"),
        Some("long") => Some("short"),
        _ => None,
    });
    let tag = cfg_string(rt, cfg, "locale").unwrap_or_default();
    DateOpts {
        lang,
        tz: (zone.at(t).offset_ms / 60_000.0) as i32,
        tz_text: shown.map_or_else(String::new, |s| tz_label(&zone, t, s, &tag)),
        weekday: cfg_string(rt, cfg, "weekday"),
        year: cfg_string(rt, cfg, "year"),
        month: cfg_string(rt, cfg, "month"),
        day: cfg_string(rt, cfg, "day"),
        hour: cfg_string(rt, cfg, "hour"),
        minute: cfg_string(rt, cfg, "minute"),
        second: cfg_string(rt, cfg, "second"),
        frac: cfg_u32(rt, cfg, "fractionalSecondDigits"),
        tz_name,
        hour12: matches!(cfg_get(rt, cfg, "hour12"), Value::Bool(true)),
        date_style: cfg_string(rt, cfg, "dateStyle"),
        time_style,
    }
}

/// `timeZoneName` de um instante no estilo pedido.
fn tz_label(zone: &Zone, t: f64, style: &str, locale: &str) -> String {
    let off = (zone.at(t).offset_ms / 60_000.0) as i32;
    let sign = if off < 0 { '-' } else { '+' };
    let (h, m) = (off.abs() / 60, off.abs() % 60);
    // Só alguns fusos têm sigla ("EDT"), e ela depende do idioma. Os do
    // Brasil não têm: não é preciso perguntar ao sistema.
    let brazil = zone.name == "America/Sao_Paulo";
    let named = match style {
        "long" => super::date::zone_long_name(zone, t, locale),
        "short" if zone.name == "UTC" => Some("UTC".into()),
        "short" | "shortGeneric" | "longGeneric" if !(brazil && style == "short") => {
            let p = match style {
                "short" => "z",
                "shortGeneric" => "v",
                _ => "vvvv",
            };
            crate::intl_host::host()
                .and_then(|h| h.date_parts(locale, &zone.name, p, t))
                .map(|p| join_parts(&p))
        }
        _ => None,
    };
    match named {
        Some(n) => n,
        None if off == 0 => "GMT".into(),
        None if style == "longOffset" => format!("GMT{sign}{h:02}:{m:02}"),
        None if m == 0 => format!("GMT{sign}{h}"),
        None => format!("GMT{sign}{h}:{m:02}"),
    }
}

fn month_name(lang: Lang, m: u32, style: &str) -> String {
    let long = match lang {
        Lang::En => super::date::MONTHS_EN[m as usize],
        Lang::Pt => MONTHS_PT[m as usize],
    };
    match style {
        "long" => long.into(),
        "narrow" => long
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default(),
        _ => match lang {
            Lang::En => long.chars().take(3).collect(),
            Lang::Pt => {
                let s: String = long.chars().take(3).collect();
                format!("{s}.")
            }
        },
    }
}

fn weekday_name(lang: Lang, d: u32, style: &str) -> String {
    let long = match lang {
        Lang::En => super::date::DAYS_EN[d as usize],
        Lang::Pt => DAYS_PT[d as usize],
    };
    match style {
        "long" => long.into(),
        "narrow" => long
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default(),
        _ => match lang {
            Lang::En => long.chars().take(3).collect(),
            Lang::Pt => {
                let s: String = long.chars().take(3).collect();
                format!("{s}.")
            }
        },
    }
}

fn num2(v: u32, style: &str) -> String {
    if style == "2-digit" {
        format!("{:02}", v % 100)
    } else {
        v.to_string()
    }
}

/// Formata em partes.
fn dtf_parts(o: &DateOpts, t: f64) -> Vec<(&'static str, String)> {
    let f: Fields = fields(t + o.tz as f64 * 60_000.0);
    let mut d = DateOpts {
        lang: o.lang,
        tz: o.tz,
        tz_text: String::new(),
        weekday: o.weekday.clone(),
        year: o.year.clone(),
        month: o.month.clone(),
        day: o.day.clone(),
        hour: o.hour.clone(),
        minute: o.minute.clone(),
        second: o.second.clone(),
        frac: o.frac,
        tz_name: o.tz_name.clone(),
        hour12: o.hour12,
        date_style: None,
        time_style: None,
    };
    let s = |x: &str| Some(x.to_string());
    if let Some(ds) = &o.date_style {
        match (ds.as_str(), o.lang) {
            ("full", _) => {
                d.weekday = s("long");
                d.month = s("long");
                d.day = s("numeric");
                d.year = s("numeric");
            }
            ("long", _) => {
                d.month = s("long");
                d.day = s("numeric");
                d.year = s("numeric");
            }
            ("medium", _) => {
                d.month = s("short");
                d.day = s("numeric");
                d.year = s("numeric");
            }
            (_, Lang::En) => {
                d.month = s("numeric");
                d.day = s("numeric");
                d.year = s("2-digit");
            }
            (_, Lang::Pt) => {
                d.month = s("2-digit");
                d.day = s("2-digit");
                d.year = s("numeric");
            }
        }
    }
    if let Some(ts) = &o.time_style {
        d.hour = s("numeric");
        d.minute = s("2-digit");
        if ts != "short" {
            d.second = s("2-digit");
        }
        match ts.as_str() {
            "full" => d.tz_name = s("long"),
            "long" => d.tz_name = s("short"),
            _ => {}
        }
    }
    let lang = o.lang;
    let mut date: Vec<(&'static str, String)> = Vec::new();
    let textual = d
        .month
        .as_deref()
        .is_some_and(|m| m != "numeric" && m != "2-digit");
    let wd = d.weekday.as_ref().map(|w| weekday_name(lang, f.weekday, w));
    let yr = d.year.as_ref().map(|y| {
        if y == "2-digit" {
            format!("{:02}", f.year.rem_euclid(100))
        } else {
            f.year.to_string()
        }
    });
    if textual {
        let mname = month_name(lang, f.month, d.month.as_deref().unwrap_or("long"));
        let dy = d.day.as_ref().map(|s| num2(f.day, s));
        match lang {
            Lang::En => {
                if let Some(w) = wd {
                    date.push(("weekday", w));
                    date.push(("literal", ", ".into()));
                }
                date.push(("month", mname));
                if let Some(dy) = dy {
                    date.push(("literal", " ".into()));
                    date.push(("day", dy));
                }
                if let Some(y) = yr {
                    date.push(("literal", if d.day.is_some() { ", " } else { " " }.into()));
                    date.push(("year", y));
                }
            }
            Lang::Pt => {
                if let Some(w) = wd {
                    date.push(("weekday", w));
                    date.push(("literal", ", ".into()));
                }
                if let Some(dy) = dy {
                    date.push(("day", dy));
                    date.push(("literal", " de ".into()));
                }
                date.push(("month", mname));
                if let Some(y) = yr {
                    date.push(("literal", " de ".into()));
                    date.push(("year", y));
                }
            }
        }
    } else if d.month.is_some() || d.day.is_some() || d.year.is_some() {
        if let Some(w) = wd {
            date.push(("weekday", w));
            date.push(("literal", ", ".into()));
        }
        // pt-BR: "dd/MM/y", mas um componente sozinho fica sem zero ("d").
        let several = [&d.month, &d.day, &d.year]
            .iter()
            .filter(|x| x.is_some())
            .count()
            > 1;
        let pt_pad = |st: &Option<String>| -> String {
            match st.as_deref() {
                Some("numeric") if lang == Lang::Pt && several => "2-digit".into(),
                Some(x) => x.into(),
                None => String::new(),
            }
        };
        let mo = d
            .month
            .as_ref()
            .map(|_| num2(f.month + 1, &pt_pad(&d.month)));
        let dy = d.day.as_ref().map(|_| num2(f.day, &pt_pad(&d.day)));
        let order: Vec<(&'static str, Option<String>)> = match lang {
            Lang::En => vec![("month", mo), ("day", dy), ("year", yr)],
            Lang::Pt => vec![("day", dy), ("month", mo), ("year", yr)],
        };
        let mut first = true;
        for (name, v) in order {
            if let Some(v) = v {
                if !first {
                    date.push(("literal", "/".into()));
                }
                first = false;
                date.push((name, v));
            }
        }
    } else if let Some(w) = wd {
        date.push(("weekday", w));
    }
    let mut time: Vec<(&'static str, String)> = Vec::new();
    if d.hour.is_some() || d.minute.is_some() || d.second.is_some() {
        let hstyle = d.hour.clone().unwrap_or_default();
        if let Some(_h) = &d.hour {
            let hv = if d.hour12 {
                let h = f.hour % 12;
                if h == 0 {
                    12
                } else {
                    h
                }
            } else {
                f.hour
            };
            let pad =
                hstyle == "2-digit" || (!d.hour12 && (d.minute.is_some() || lang == Lang::Pt));
            time.push((
                "hour",
                if pad {
                    format!("{hv:02}")
                } else {
                    hv.to_string()
                },
            ));
        }
        if d.minute.is_some() {
            if !time.is_empty() {
                time.push(("literal", ":".into()));
            }
            let pad = d.hour.is_some() || d.minute.as_deref() == Some("2-digit");
            time.push((
                "minute",
                if pad {
                    format!("{:02}", f.minute)
                } else {
                    f.minute.to_string()
                },
            ));
        }
        if d.second.is_some() {
            if !time.is_empty() {
                time.push(("literal", ":".into()));
            }
            let pad = d.minute.is_some() || d.second.as_deref() == Some("2-digit");
            time.push((
                "second",
                if pad {
                    format!("{:02}", f.second)
                } else {
                    f.second.to_string()
                },
            ));
            if let Some(n) = d.frac {
                time.push((
                    "literal",
                    match lang {
                        Lang::En => ".",
                        Lang::Pt => ",",
                    }
                    .into(),
                ));
                let ms = format!("{:03}", f.ms);
                time.push(("fractionalSecond", ms[..n as usize].into()));
            }
        }
        if d.hour.is_some() && d.hour12 {
            // O CLDR usa U+202F aqui; Chrome e Firefox trocaram por um
            // espaço comum porque muitos sites leem este texto.
            time.push(("literal", " ".into()));
            time.push(("dayPeriod", if f.hour < 12 { "AM" } else { "PM" }.into()));
        }
        if d.tz_name.is_some() {
            time.push(("literal", " ".into()));
            time.push(("timeZoneName", o.tz_text.clone()));
        }
    }
    let mut out = date;
    if !out.is_empty() && !time.is_empty() {
        let long_join = match &o.date_style {
            Some(ds) => ds == "full" || ds == "long",
            None => textual,
        };
        let sep = match (lang, long_join) {
            (Lang::En, true) => " at ",
            (Lang::Pt, true) => " às ",
            _ => ", ",
        };
        out.push(("literal", sep.into()));
    }
    out.extend(time);
    out
}

/// Partes de uma data com a configuração de um `DateTimeFormat`.
fn dtf_format(rt: &mut Runtime, cfg: ObjRef, t: f64) -> Vec<(&'static str, String)> {
    if let Some(p) = ext::date_parts(rt, cfg, t) {
        return p;
    }
    let o = dtf_load(rt, cfg, t);
    dtf_parts(&o, t)
}

fn dtf_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let (o, cfg) = new_intl_object(rt, DTF)?;
    dtf_setup(rt, cfg, arg(args, 0), arg(args, 1), REQ_ANY, REQ_DATE)?;
    Ok(Value::Object(o))
}

fn date_arg(rt: &mut Runtime, v: Value) -> Result<f64, Value> {
    let t = if v.is_undefined() {
        super::date::now_ms()
    } else if let Value::Object(o) = v {
        match super::date::date_value(rt, o) {
            Some(t) => t,
            None => rt.to_number(v)?,
        }
    } else {
        rt.to_number(v)?
    };
    let t = super::date::time_clip(t);
    if t.is_nan() {
        return Err(rt.range_error("Invalid time value"));
    }
    Ok(t)
}

fn dtf_bound_format(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let Value::Object(cfg) = rt.callee_data() else {
        return Ok(Value::Undefined);
    };
    let t = date_arg(rt, arg(args, 0))?;
    let s = join_parts(&dtf_format(rt, cfg, t));
    Ok(rt.str_value(&s))
}

fn dtf_format_getter(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    bound_getter(
        rt,
        this,
        DTF,
        "Intl.DateTimeFormat.prototype.format",
        dtf_bound_format,
        1,
    )
}

fn dtf_format_to_parts(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cfg = cfg_of(rt, this, DTF, "Intl.DateTimeFormat.prototype.formatToParts")?;
    let t = date_arg(rt, arg(args, 0))?;
    let parts = dtf_format(rt, cfg, t);
    Ok(parts_array(rt, parts))
}

fn dtf_format_range(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cfg = cfg_of(rt, this, DTF, "Intl.DateTimeFormat.prototype.formatRange")?;
    let a = date_arg(rt, arg(args, 0))?;
    let b = date_arg(rt, arg(args, 1))?;
    if let Some(s) = ext::date_range(rt, cfg, a, b) {
        return Ok(rt.str_value(&s));
    }
    let sa = join_parts(&dtf_format(rt, cfg, a));
    let sb = join_parts(&dtf_format(rt, cfg, b));
    let s = if sa == sb {
        sa
    } else {
        format!("{sa} – {sb}")
    };
    Ok(rt.str_value(&s))
}

/// `Date.prototype.toLocale*String`.
pub(crate) fn format_date_with(
    rt: &mut Runtime,
    t: f64,
    locales: Value,
    options: Value,
    required: u8,
) -> Result<String, Value> {
    let cfg = new_plain(rt, None);
    dtf_setup(rt, cfg, locales, options, required, required)?;
    Ok(join_parts(&dtf_format(rt, cfg, t)))
}

/// Hora local atual, em ms contados como se fosse UTC.
pub(crate) fn local_now(rt: &mut Runtime) -> f64 {
    let t = super::date::now_ms();
    local_time(rt, t)
}

// ------------------------------------------------------------ Collator

/// Peso primário: espaços/pontuação < dígitos < letras; sem caixa.
fn primary(c: char) -> (u8, u32) {
    let cls = if c.is_alphabetic() {
        2
    } else if c.is_numeric() {
        1
    } else {
        0
    };
    let l = c.to_lowercase().next().unwrap_or(c);
    (cls, l as u32)
}

/// Unidade de colação: caractere base, marcas que o seguem.
fn coll_units(s: &[u16]) -> Vec<(char, Vec<char>)> {
    let d = crate::unicode::normalize_utf16(s, false, true);
    let mut out: Vec<(char, Vec<char>)> = Vec::new();
    for c in char::decode_utf16(d.iter().copied()) {
        let c = c.unwrap_or('\u{FFFD}');
        if crate::unicode::ccc(c as u32) != 0 {
            if let Some(last) = out.last_mut() {
                last.1.push(c);
                continue;
            }
        }
        out.push((c, Vec::new()));
    }
    out
}

/// Comparação no estilo da colação raiz do ICU (aproximação). Nível:
/// 1 = base, 2 = acentos, 3 = caixa, 4 = tudo. `numeric`: sequências de
/// dígitos comparam pelo valor.
pub(crate) fn collate(
    a: &[u16],
    b: &[u16],
    level: u8,
    numeric: bool,
    case_level: bool,
) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let ua = coll_units(a);
    let ub = coll_units(b);
    // Nível primário.
    let key = |u: &[(char, Vec<char>)]| -> Vec<(u8, u32, u64)> {
        let mut out = Vec::with_capacity(u.len());
        let mut i = 0;
        while i < u.len() {
            let c = u[i].0;
            if numeric && c.is_ascii_digit() {
                let mut v: u64 = 0;
                while i < u.len() && u[i].0.is_ascii_digit() {
                    v = v
                        .saturating_mul(10)
                        .saturating_add(u[i].0 as u64 - '0' as u64);
                    i += 1;
                }
                out.push((1, 0, v));
                continue;
            }
            let (cls, w) = primary(c);
            out.push((cls, w, 0));
            i += 1;
        }
        out
    };
    match key(&ua).cmp(&key(&ub)) {
        Ordering::Equal => {}
        o => return o,
    }
    if level >= 2 {
        let ma: Vec<&Vec<char>> = ua.iter().map(|u| &u.1).collect();
        let mb: Vec<&Vec<char>> = ub.iter().map(|u| &u.1).collect();
        match ma.cmp(&mb) {
            Ordering::Equal => {}
            o => return o,
        }
    }
    if level >= 3 || case_level {
        let ca: Vec<bool> = ua.iter().map(|u| u.0.is_uppercase()).collect();
        let cb: Vec<bool> = ub.iter().map(|u| u.0.is_uppercase()).collect();
        match ca.cmp(&cb) {
            Ordering::Equal => {}
            o => return o,
        }
    }
    if level >= 4 {
        return a.cmp(b);
    }
    Ordering::Equal
}

fn coll_setup(rt: &mut Runtime, cfg: ObjRef, locales: Value, options: Value) -> Result<(), Value> {
    let loc = resolve_locale(rt, locales)?;
    let opts = if options.is_undefined() {
        Value::Undefined
    } else {
        Value::Object(rt.to_object(options)?)
    };
    loc.store(rt, cfg);
    let usage = opt_str(rt, opts, "usage", &["sort", "search"])?.unwrap_or_else(|| "sort".into());
    put_str(rt, cfg, "usage", &usage);
    let sens = opt_str(
        rt,
        opts,
        "sensitivity",
        &["base", "accent", "case", "variant"],
    )?
    .unwrap_or_else(|| "variant".into());
    put_str(rt, cfg, "sensitivity", &sens);
    let ip = opt_bool(rt, opts, "ignorePunctuation")?.unwrap_or(false);
    put(rt, cfg, "ignorePunctuation", Value::Bool(ip));
    put_str(rt, cfg, "collation", "default");
    let numeric = opt_bool(rt, opts, "numeric")?.unwrap_or(false);
    put(rt, cfg, "numeric", Value::Bool(numeric));
    let cf = opt_str(rt, opts, "caseFirst", &["upper", "lower", "false"])?
        .unwrap_or_else(|| "false".into());
    put_str(rt, cfg, "caseFirst", &cf);
    Ok(())
}

fn coll_compare_cfg(rt: &mut Runtime, cfg: ObjRef, a: Value, b: Value) -> NResult {
    let sa = rt.to_string(a)?;
    let sb = rt.to_string(b)?;
    let ua = rt.heap.str(sa).to_units();
    let ub = rt.heap.str(sb).to_units();
    let sens = cfg_string(rt, cfg, "sensitivity").unwrap_or_default();
    let numeric = matches!(cfg_get(rt, cfg, "numeric"), Value::Bool(true));
    let ip = matches!(cfg_get(rt, cfg, "ignorePunctuation"), Value::Bool(true));
    if let Some((h, loc)) = ext::of(rt, cfg) {
        let how = crate::intl_host::Collation {
            level: match sens.as_str() {
                "base" | "case" => 1,
                "accent" => 2,
                _ => 3,
            },
            case_level: sens == "case",
            numeric,
            ignore_punctuation: ip,
            upper_first: match cfg_string(rt, cfg, "caseFirst").as_deref() {
                Some("upper") => Some(true),
                Some("lower") => Some(false),
                _ => None,
            },
        };
        if let Some(o) = h.compare(&loc, &how, &ua, &ub) {
            return Ok(Value::Number(o as i8 as f64));
        }
    }
    let strip = |u: Vec<u16>| -> Vec<u16> {
        if !ip {
            return u;
        }
        u.into_iter()
            .filter(|&c| {
                let ch = char::from_u32(c as u32).unwrap_or('a');
                ch.is_alphanumeric() || c > 0x7F
            })
            .collect()
    };
    let (ua, ub) = (strip(ua), strip(ub));
    let (level, case_level) = match sens.as_str() {
        "base" => (1, false),
        "accent" => (2, false),
        "case" => (1, true),
        _ => (4, false),
    };
    Ok(Value::Number(
        match collate(&ua, &ub, level, numeric, case_level) {
            Ordering::Less => -1.0,
            Ordering::Equal => 0.0,
            Ordering::Greater => 1.0,
        },
    ))
}

fn coll_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let (o, cfg) = new_intl_object(rt, COLL)?;
    coll_setup(rt, cfg, arg(args, 0), arg(args, 1))?;
    Ok(Value::Object(o))
}

fn coll_bound_compare(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let Value::Object(cfg) = rt.callee_data() else {
        return Ok(Value::Undefined);
    };
    coll_compare_cfg(rt, cfg, arg(args, 0), arg(args, 1))
}

fn coll_compare_getter(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    bound_getter(
        rt,
        this,
        COLL,
        "Intl.Collator.prototype.compare",
        coll_bound_compare,
        2,
    )
}

/// `String.prototype.localeCompare(that, locales, options)`.
pub(crate) fn locale_compare(
    rt: &mut Runtime,
    a: Value,
    b: Value,
    locales: Value,
    options: Value,
) -> NResult {
    let cfg = new_plain(rt, None);
    coll_setup(rt, cfg, locales, options)?;
    coll_compare_cfg(rt, cfg, a, b)
}

// --------------------------------------------------------- PluralRules

fn plural_category(lang: Lang, ordinal: bool, n: f64) -> &'static str {
    let int = n.fract() == 0.0;
    let i = n.abs().trunc() as u64;
    match (lang, ordinal) {
        (Lang::En, false) => {
            if int && i == 1 {
                "one"
            } else {
                "other"
            }
        }
        (Lang::En, true) => {
            let (m10, m100) = (i % 10, i % 100);
            if m10 == 1 && m100 != 11 {
                "one"
            } else if m10 == 2 && m100 != 12 {
                "two"
            } else if m10 == 3 && m100 != 13 {
                "few"
            } else {
                "other"
            }
        }
        (Lang::Pt, false) => {
            if i <= 1 {
                "one"
            } else if int && i != 0 && i % 1_000_000 == 0 {
                "many"
            } else {
                "other"
            }
        }
        (Lang::Pt, true) => "other",
    }
}

fn pr_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    if rt.native_new_target.is_undefined() {
        return Err(rt.type_error("Constructor Intl.PluralRules requires 'new'"));
    }
    let (o, cfg) = new_intl_object(rt, PR)?;
    let loc = resolve_locale(rt, arg(args, 0))?;
    loc.store(rt, cfg);
    let opts = arg(args, 1);
    let opts = if opts.is_undefined() {
        Value::Undefined
    } else {
        Value::Object(rt.to_object(opts)?)
    };
    let ty =
        opt_str(rt, opts, "type", &["cardinal", "ordinal"])?.unwrap_or_else(|| "cardinal".into());
    put_str(rt, cfg, "type", &ty);
    put(rt, cfg, "minimumIntegerDigits", Value::Number(1.0));
    put(rt, cfg, "minimumFractionDigits", Value::Number(0.0));
    put(rt, cfg, "maximumFractionDigits", Value::Number(3.0));
    let cats: Vec<Value> = {
        let lang = cfg_lang(rt, cfg);
        let list: &[&str] = match (lang, ty.as_str()) {
            (Lang::En, "ordinal") => &["few", "one", "other", "two"],
            (Lang::Pt, "ordinal") => &["other"],
            (Lang::Pt, _) => &["many", "one", "other"],
            _ => &["one", "other"],
        };
        list.iter().map(|c| rt.str_value(c)).collect()
    };
    let a = rt.alloc_array(cats);
    put(rt, cfg, "pluralCategories", Value::Object(a));
    let host = ext::of(rt, cfg).and_then(|(h, l)| h.plural_categories(&l, ty == "ordinal"));
    if let Some(list) = host {
        ext::put_list(rt, cfg, "pluralCategories", &list);
    }
    Ok(Value::Object(o))
}

fn pr_select(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cfg = cfg_of(rt, this, PR, "Intl.PluralRules.prototype.select")?;
    let n = rt.to_number(arg(args, 0))?;
    let lang = cfg_lang(rt, cfg);
    let ordinal = cfg_string(rt, cfg, "type").as_deref() == Some("ordinal");
    if let Some(c) = ext::of(rt, cfg).and_then(|(h, l)| h.plural(&l, ordinal, n)) {
        return Ok(rt.str_value(&c));
    }
    let c = plural_category(lang, ordinal, n);
    Ok(rt.str_value(c))
}

// -------------------------------------------------- RelativeTimeFormat

fn rtf_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    if rt.native_new_target.is_undefined() {
        return Err(rt.type_error("Constructor Intl.RelativeTimeFormat requires 'new'"));
    }
    let (o, cfg) = new_intl_object(rt, RTF)?;
    let loc = resolve_locale(rt, arg(args, 0))?;
    loc.store(rt, cfg);
    let opts = arg(args, 1);
    let opts = if opts.is_undefined() {
        Value::Undefined
    } else {
        Value::Object(rt.to_object(opts)?)
    };
    let style =
        opt_str(rt, opts, "style", &["long", "short", "narrow"])?.unwrap_or_else(|| "long".into());
    let numeric =
        opt_str(rt, opts, "numeric", &["always", "auto"])?.unwrap_or_else(|| "always".into());
    put_str(rt, cfg, "style", &style);
    put_str(rt, cfg, "numeric", &numeric);
    put_str(rt, cfg, "numberingSystem", "latn");
    Ok(Value::Object(o))
}

/// `style` como número: 0 long, 1 short, 2 narrow.
fn style_index(rt: &mut Runtime, cfg: ObjRef) -> u8 {
    match cfg_string(rt, cfg, "style").as_deref() {
        Some("short") => 1,
        Some("narrow") => 2,
        _ => 0,
    }
}

fn rtf_text(rt: &mut Runtime, this: Value, args: &[Value]) -> Result<String, Value> {
    let cfg = cfg_of(rt, this, RTF, "Intl.RelativeTimeFormat.prototype.format")?;
    let v = rt.to_number(arg(args, 0))?;
    if !v.is_finite() {
        return Err(rt.range_error("Invalid value"));
    }
    let unit = rt.to_rust(arg(args, 1))?;
    let unit = unit.trim_end_matches('s').to_string();
    let units = [
        "second", "minute", "hour", "day", "week", "month", "quarter", "year",
    ];
    if !units.contains(&unit.as_str()) {
        return Err(rt.range_error(&format!("Invalid unit argument for format() '{unit}'")));
    }
    let lang = cfg_lang(rt, cfg);
    let auto = cfg_string(rt, cfg, "numeric").as_deref() == Some("auto");
    if let Some((h, loc)) = ext::of(rt, cfg) {
        let style = style_index(rt, cfg);
        if let Some(s) = h.relative(&loc, style, auto, &unit, v) {
            return Ok(s);
        }
    }
    if auto && v.fract() == 0.0 && v.abs() <= 1.0 {
        let special = match (lang, unit.as_str(), v as i64) {
            (Lang::En, "day", 0) => Some("today"),
            (Lang::En, "day", 1) => Some("tomorrow"),
            (Lang::En, "day", -1) => Some("yesterday"),
            (Lang::En, "second", 0) => Some("now"),
            (Lang::En, u, 0) => Some(match u {
                "minute" => "this minute",
                "hour" => "this hour",
                "week" => "this week",
                "month" => "this month",
                "quarter" => "this quarter",
                _ => "this year",
            }),
            (Lang::En, u, 1) if u != "minute" && u != "hour" => Some(match u {
                "week" => "next week",
                "month" => "next month",
                "quarter" => "next quarter",
                _ => "next year",
            }),
            (Lang::En, u, -1) if u != "minute" && u != "hour" => Some(match u {
                "week" => "last week",
                "month" => "last month",
                "quarter" => "last quarter",
                _ => "last year",
            }),
            (Lang::Pt, "day", 0) => Some("hoje"),
            (Lang::Pt, "day", 1) => Some("amanhã"),
            (Lang::Pt, "day", -1) => Some("ontem"),
            (Lang::Pt, "second", 0) => Some("agora"),
            (Lang::Pt, u, 0) => Some(match u {
                "minute" => "este minuto",
                "hour" => "esta hora",
                "week" => "esta semana",
                "month" => "este mês",
                "quarter" => "este trimestre",
                _ => "este ano",
            }),
            (Lang::Pt, u, 1) if u != "minute" && u != "hour" => Some(match u {
                "week" => "próxima semana",
                "month" => "próximo mês",
                "quarter" => "próximo trimestre",
                _ => "próximo ano",
            }),
            (Lang::Pt, u, -1) if u != "minute" && u != "hour" => Some(match u {
                "week" => "semana passada",
                "month" => "mês passado",
                "quarter" => "último trimestre",
                _ => "ano passado",
            }),
            _ => None,
        };
        if let Some(s) = special {
            return Ok(s.into());
        }
    }
    let n = v.abs();
    let plural = !(n == 1.0 || (lang == Lang::Pt && n < 2.0 && n.fract() == 0.0 && n <= 1.0));
    let name = match lang {
        Lang::En => {
            if plural {
                format!("{unit}s")
            } else {
                unit.clone()
            }
        }
        Lang::Pt => {
            let (s, p) = match unit.as_str() {
                "second" => ("segundo", "segundos"),
                "minute" => ("minuto", "minutos"),
                "hour" => ("hora", "horas"),
                "day" => ("dia", "dias"),
                "week" => ("semana", "semanas"),
                "month" => ("mês", "meses"),
                "quarter" => ("trimestre", "trimestres"),
                _ => ("ano", "anos"),
            };
            if plural { p } else { s }.to_string()
        }
    };
    let nopts = NumOpts {
        lang,
        style: "decimal".into(),
        currency: None,
        currency_display: String::new(),
        unit: None,
        notation: "standard".into(),
        min_int: 1,
        min_frac: 0,
        max_frac: 3,
        max_sig: None,
        min_sig: None,
        grouping: true,
        sign: "never".into(),
        unit_display: String::new(),
        compact_long: false,
    };
    let num = join_parts(&nf_parts(&nopts, n));
    let future = v > 0.0 || (v == 0.0 && !v.is_sign_negative());
    Ok(match (lang, future) {
        (Lang::En, true) => format!("in {num} {name}"),
        (Lang::En, false) => format!("{num} {name} ago"),
        (Lang::Pt, true) => format!("em {num} {name}"),
        (Lang::Pt, false) => format!("há {num} {name}"),
    })
}

fn rtf_format(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = rtf_text(rt, this, args)?;
    Ok(rt.str_value(&s))
}

fn rtf_format_to_parts(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let s = rtf_text(rt, this, args)?;
    Ok(parts_array(rt, vec![("literal", s)]))
}

// ------------------------------------------------------------ ListFormat

fn lf_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    if rt.native_new_target.is_undefined() {
        return Err(rt.type_error("Constructor Intl.ListFormat requires 'new'"));
    }
    let (o, cfg) = new_intl_object(rt, LF)?;
    let loc = resolve_locale(rt, arg(args, 0))?;
    loc.store(rt, cfg);
    let opts = arg(args, 1);
    let opts = if opts.is_undefined() {
        Value::Undefined
    } else {
        Value::Object(rt.to_object(opts)?)
    };
    let ty = opt_str(rt, opts, "type", &["conjunction", "disjunction", "unit"])?
        .unwrap_or_else(|| "conjunction".into());
    let style =
        opt_str(rt, opts, "style", &["long", "short", "narrow"])?.unwrap_or_else(|| "long".into());
    put_str(rt, cfg, "type", &ty);
    put_str(rt, cfg, "style", &style);
    Ok(Value::Object(o))
}

fn lf_format(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cfg = cfg_of(rt, this, LF, "Intl.ListFormat.prototype.format")?;
    let items = rt.iterate_to_vec(arg(args, 0))?;
    let mut list = Vec::with_capacity(items.len());
    for v in items {
        let Value::String(s) = v else {
            return Err(rt.type_error("Iterable yielded a non-String value"));
        };
        list.push(rt.heap.str(s).to_rust());
    }
    let lang = cfg_lang(rt, cfg);
    let ty = cfg_string(rt, cfg, "type").unwrap_or_default();
    if let Some((h, loc)) = ext::of(rt, cfg) {
        let kind = match ty.as_str() {
            "disjunction" => 1,
            "unit" => 2,
            _ => 0,
        };
        let style = style_index(rt, cfg);
        if let Some(s) = h.list(&loc, kind, style, &list) {
            return Ok(rt.str_value(&s));
        }
    }
    let word = match (lang, ty.as_str()) {
        (Lang::En, "disjunction") => Some(" or "),
        (Lang::En, "unit") => None,
        (Lang::En, _) => Some(" and "),
        (Lang::Pt, "disjunction") => Some(" ou "),
        (Lang::Pt, "unit") => None,
        (Lang::Pt, _) => Some(" e "),
    };
    let s = match list.len() {
        0 => String::new(),
        1 => list[0].clone(),
        n => {
            let head = list[..n - 1].join(", ");
            match word {
                Some(w) if lang == Lang::En && n > 2 => format!("{head},{w}{}", list[n - 1]),
                Some(w) => format!("{head}{w}{}", list[n - 1]),
                None => format!("{head}, {}", list[n - 1]),
            }
        }
    };
    Ok(rt.str_value(&s))
}

// ------------------------------------------------------------- Segmenter

fn seg_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    if rt.native_new_target.is_undefined() {
        return Err(rt.type_error("Constructor Intl.Segmenter requires 'new'"));
    }
    let (o, cfg) = new_intl_object(rt, SEG)?;
    let loc = resolve_locale(rt, arg(args, 0))?;
    loc.store(rt, cfg);
    let opts = arg(args, 1);
    let opts = if opts.is_undefined() {
        Value::Undefined
    } else {
        Value::Object(rt.to_object(opts)?)
    };
    let gran = opt_str(rt, opts, "granularity", &["grapheme", "word", "sentence"])?
        .unwrap_or_else(|| "grapheme".into());
    put_str(rt, cfg, "granularity", &gran);
    Ok(Value::Object(o))
}

fn is_combining_mark(ch: char) -> bool {
    let c = ch as u32;
    matches!(
        c,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xE0100..=0xE01EF
            | 0x1F3FB..=0x1F3FF
    )
}

fn is_regional_indicator(ch: char) -> bool {
    matches!(ch as u32, 0x1F1E6..=0x1F1FF)
}

/// Segmenta `text` retornando `(segmento, indice_utf16, is_word_like)`.
fn compute_segments(text: &str, granularity: &str) -> Vec<(String, usize, Option<bool>)> {
    let mut out = Vec::new();
    if text.is_empty() {
        return out;
    }
    match granularity {
        "word" => {
            let chars: Vec<char> = text.chars().collect();
            let mut i = 0;
            let mut utf16 = 0usize;
            while i < chars.len() {
                let start_u16 = utf16;
                let mut seg = String::new();
                if chars[i].is_alphanumeric() || chars[i] == '_' {
                    while i < chars.len()
                        && (chars[i].is_alphanumeric()
                            || chars[i] == '_'
                            || is_combining_mark(chars[i]))
                    {
                        seg.push(chars[i]);
                        utf16 += chars[i].len_utf16();
                        i += 1;
                    }
                    out.push((seg, start_u16, Some(true)));
                } else if chars[i].is_whitespace() {
                    while i < chars.len() && chars[i].is_whitespace() {
                        seg.push(chars[i]);
                        utf16 += chars[i].len_utf16();
                        i += 1;
                    }
                    out.push((seg, start_u16, Some(false)));
                } else {
                    seg.push(chars[i]);
                    utf16 += chars[i].len_utf16();
                    i += 1;
                    out.push((seg, start_u16, Some(false)));
                }
            }
        }
        "sentence" => {
            let chars: Vec<char> = text.chars().collect();
            let mut i = 0;
            let mut utf16 = 0usize;
            while i < chars.len() {
                let start_u16 = utf16;
                let mut seg = String::new();
                while i < chars.len() {
                    let ch = chars[i];
                    seg.push(ch);
                    utf16 += ch.len_utf16();
                    i += 1;
                    if matches!(ch, '.' | '!' | '?' | '\u{3002}' | '\u{FF01}' | '\u{FF1F}') {
                        while i < chars.len() && matches!(chars[i], '"' | '\'' | ')' | ']' | ' ') {
                            seg.push(chars[i]);
                            utf16 += chars[i].len_utf16();
                            i += 1;
                            if chars[i - 1] == ' ' {
                                while i < chars.len() && chars[i] == ' ' {
                                    seg.push(chars[i]);
                                    utf16 += chars[i].len_utf16();
                                    i += 1;
                                }
                                break;
                            }
                        }
                        break;
                    }
                }
                out.push((seg, start_u16, None));
            }
        }
        _ => {
            // grapheme
            let chars: Vec<char> = text.chars().collect();
            let mut i = 0;
            let mut utf16 = 0usize;
            while i < chars.len() {
                let start_u16 = utf16;
                let mut seg = String::new();
                let ch = chars[i];
                seg.push(ch);
                utf16 += ch.len_utf16();
                i += 1;
                if ch == '\r' && i < chars.len() && chars[i] == '\n' {
                    seg.push('\n');
                    utf16 += 1;
                    i += 1;
                } else if is_regional_indicator(ch)
                    && i < chars.len()
                    && is_regional_indicator(chars[i])
                {
                    seg.push(chars[i]);
                    utf16 += chars[i].len_utf16();
                    i += 1;
                } else {
                    while i < chars.len() {
                        if is_combining_mark(chars[i]) {
                            seg.push(chars[i]);
                            utf16 += chars[i].len_utf16();
                            i += 1;
                        } else if chars[i] == '\u{200D}' && i + 1 < chars.len() {
                            seg.push(chars[i]);
                            utf16 += 1;
                            i += 1;
                            seg.push(chars[i]);
                            utf16 += chars[i].len_utf16();
                            i += 1;
                        } else {
                            break;
                        }
                    }
                }
                out.push((seg, start_u16, None));
            }
        }
    }
    out
}

fn make_segment_data(
    rt: &mut Runtime,
    seg: &str,
    index: usize,
    input: Value,
    word_like: Option<bool>,
) -> Value {
    let op = rt.realm.object_proto;
    let o = new_plain(rt, op);
    let mark = rt.temp_roots.len();
    rt.temp_roots.push(Value::Object(o));
    let k_seg = rt.heap.key_from_rust("segment");
    let v_seg = rt.str_value(seg);
    rt.define_data(o, k_seg, v_seg, DEFAULT_ATTRS);
    let k_idx = rt.heap.key_from_rust("index");
    rt.define_data(o, k_idx, Value::Number(index as f64), DEFAULT_ATTRS);
    let k_in = rt.heap.key_from_rust("input");
    rt.define_data(o, k_in, input, DEFAULT_ATTRS);
    if let Some(wl) = word_like {
        let k_wl = rt.heap.key_from_rust("isWordLike");
        rt.define_data(o, k_wl, Value::Bool(wl), DEFAULT_ATTRS);
    }
    rt.temp_roots.truncate(mark);
    Value::Object(o)
}

fn seg_segment(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let cfg = cfg_of(rt, this, SEG, "Intl.Segmenter.prototype.segment")?;
    let gran = cfg_string(rt, cfg, "granularity").unwrap_or_else(|| "grapheme".into());
    let input_str = rt.to_rust(arg(args, 0))?;
    let input_val = rt.str_value(&input_str);
    let mark = rt.temp_roots.len();
    rt.temp_roots.push(input_val);

    let segs = compute_segments(&input_str, &gran);
    let mut vals = Vec::with_capacity(segs.len());
    for (seg, idx, wl) in &segs {
        let obj = make_segment_data(rt, seg, *idx, input_val, *wl);
        rt.temp_roots.push(obj);
        vals.push(obj);
    }
    let arr = rt.alloc_array(vals);
    rt.temp_roots.push(Value::Object(arr));

    let op = rt.realm.object_proto;
    let segments_obj = new_plain(rt, op);
    rt.temp_roots.push(Value::Object(segments_obj));

    let containing_fn = rt.make_native("containing", seg_containing, 1, false, Value::Object(arr));
    let k_cont = rt.heap.key_from_rust("containing");
    rt.define_data(
        segments_obj,
        k_cont,
        Value::Object(containing_fn),
        crate::heap::HIDDEN,
    );

    let iter_fn = rt.make_native("[Symbol.iterator]", seg_iter, 0, false, Value::Object(arr));
    let k_iter = Key::Sym(rt.syms.iterator);
    rt.define_data(
        segments_obj,
        k_iter,
        Value::Object(iter_fn),
        crate::heap::HIDDEN,
    );

    rt.temp_roots.truncate(mark);
    Ok(Value::Object(segments_obj))
}

fn seg_containing(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let Value::Object(arr) = rt.callee_data() else {
        return Ok(Value::Undefined);
    };
    let idx = rt.to_number(arg(args, 0))?;
    if !idx.is_finite() || idx < 0.0 {
        return Ok(Value::Undefined);
    }
    let target = idx.trunc() as usize;
    let len = rt.heap.obj(arr).elements().len();
    for i in 0..len {
        let Some(v @ Value::Object(o)) = rt.heap.obj(arr).elements().get(i) else {
            continue;
        };
        let k_idx = rt.heap.key_from_rust("index");
        let k_seg = rt.heap.key_from_rust("segment");
        let start = match rt.get_prop(Value::Object(o), k_idx)? {
            Value::Number(n) => n as usize,
            _ => continue,
        };
        let seg_len = match rt.get_prop(Value::Object(o), k_seg)? {
            Value::String(s) => rt.heap.str(s).len(),
            _ => 0,
        };
        if target >= start && target < start + seg_len {
            return Ok(v);
        }
    }
    Ok(Value::Undefined)
}

fn seg_iter(rt: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    let Value::Object(arr) = rt.callee_data() else {
        return Err(rt.type_error("Invalid Segments iterator"));
    };
    let k_iter = Key::Sym(rt.syms.iterator);
    let f = rt.get_prop(Value::Object(arr), k_iter)?;
    rt.call(f, Value::Object(arr), &[]).map_err(|e| e.value)
}
