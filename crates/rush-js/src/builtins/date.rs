//! `Date`: valor de tempo em milissegundos desde a época (UTC), com as
//! conversões de calendário da especificação, `Date.parse` (ISO 8601, o
//! formato de `toString`/`toUTCString` e as formas soltas mais comuns) e
//! `toLocale*` via `Intl`.
//!
//! Fuso local: o que o embutidor fixar (`set_timezone_offset`), a variável
//! `TZ` ou o do sistema, por data (ver `tz` e `intl_host`).

use std::sync::Arc;

use crate::heap::{ObjKind, Object};
use crate::tz::{Span, Zone};
use crate::value::{Key, ObjRef, Value};
use crate::vm::Runtime;

use super::{arg, constructor, method, NResult};

const MS_PER_DAY: f64 = 86_400_000.0;
const MAX_TIME: f64 = 8.64e15;

pub(crate) const MONTHS_EN: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
pub(crate) const DAYS_EN: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

pub(crate) fn init(rt: &mut Runtime) {
    let op = rt.realm.object_proto;
    let dp = rt.alloc_obj(Object::new(op, ObjKind::Ordinary));
    rt.realm.date_proto = Some(dp);
    let c = constructor(rt, "Date", date_ctor, 7, dp);
    method(rt, c, "now", now, 0);
    method(rt, c, "parse", parse, 1);
    method(rt, c, "UTC", utc, 7);

    method(rt, dp, "getTime", get_time, 0);
    method(rt, dp, "valueOf", get_time, 0);
    method(rt, dp, "setTime", set_time, 1);
    method(rt, dp, "getTimezoneOffset", get_tz_offset, 0);
    let getters: [(&str, u8); 8] = [
        ("FullYear", F_YEAR),
        ("Month", F_MONTH),
        ("Date", F_DATE),
        ("Day", F_DAY),
        ("Hours", F_HOURS),
        ("Minutes", F_MINUTES),
        ("Seconds", F_SECONDS),
        ("Milliseconds", F_MS),
    ];
    for (name, f) in getters {
        let g = rt.make_native(
            &format!("get{name}"),
            get_field,
            0,
            false,
            Value::Number(f as f64),
        );
        let k = super::key(rt, &format!("get{name}"));
        rt.define_data(dp, k, Value::Object(g), crate::heap::HIDDEN);
        let g = rt.make_native(
            &format!("getUTC{name}"),
            get_field,
            0,
            false,
            Value::Number((f | UTC_BIT) as f64),
        );
        let k = super::key(rt, &format!("getUTC{name}"));
        rt.define_data(dp, k, Value::Object(g), crate::heap::HIDDEN);
    }
    method(rt, dp, "getYear", get_year, 0);
    let setters: [(&str, u8, u32); 7] = [
        ("FullYear", F_YEAR, 3),
        ("Month", F_MONTH, 2),
        ("Date", F_DATE, 1),
        ("Hours", F_HOURS, 4),
        ("Minutes", F_MINUTES, 3),
        ("Seconds", F_SECONDS, 2),
        ("Milliseconds", F_MS, 1),
    ];
    for (name, f, len) in setters {
        let s = rt.make_native(
            &format!("set{name}"),
            set_field,
            len,
            false,
            Value::Number(f as f64),
        );
        let k = super::key(rt, &format!("set{name}"));
        rt.define_data(dp, k, Value::Object(s), crate::heap::HIDDEN);
        let s = rt.make_native(
            &format!("setUTC{name}"),
            set_field,
            len,
            false,
            Value::Number((f | UTC_BIT) as f64),
        );
        let k = super::key(rt, &format!("setUTC{name}"));
        rt.define_data(dp, k, Value::Object(s), crate::heap::HIDDEN);
    }
    method(rt, dp, "setYear", set_year, 1);
    method(rt, dp, "toISOString", to_iso_string, 0);
    method(rt, dp, "toJSON", to_json, 1);
    method(rt, dp, "toString", to_string, 0);
    method(rt, dp, "toDateString", to_date_string, 0);
    method(rt, dp, "toTimeString", to_time_string, 0);
    let u = method(rt, dp, "toUTCString", to_utc_string, 0);
    let gk = super::key(rt, "toGMTString");
    rt.define_data(dp, gk, Value::Object(u), crate::heap::HIDDEN);
    method(rt, dp, "toLocaleString", to_locale_string, 0);
    method(rt, dp, "toLocaleDateString", to_locale_date_string, 0);
    method(rt, dp, "toLocaleTimeString", to_locale_time_string, 0);
    let tp = rt.syms.to_primitive;
    let f = rt.make_native(
        "[Symbol.toPrimitive]",
        to_primitive,
        1,
        false,
        Value::Undefined,
    );
    rt.define_data(
        dp,
        Key::Sym(tp),
        Value::Object(f),
        crate::heap::CONFIGURABLE,
    );
}

const F_YEAR: u8 = 0;
const F_MONTH: u8 = 1;
const F_DATE: u8 = 2;
const F_DAY: u8 = 3;
const F_HOURS: u8 = 4;
const F_MINUTES: u8 = 5;
const F_SECONDS: u8 = 6;
const F_MS: u8 = 7;
const UTC_BIT: u8 = 16;

// ----------------------------------------------------------- calendário

pub(crate) fn day(t: f64) -> f64 {
    (t / MS_PER_DAY).floor()
}

/// Dias desde a época → (ano, mês 0-11, dia 1-31) (algoritmo de Hinnant).
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m - 1, d)
}

/// (ano, mês 0-11, dia) → dias desde a época.
pub(crate) fn days_from_civil(y: i64, m0: u32, d: u32) -> i64 {
    let m = m0 as i64 + 1;
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Campos de um tempo (já em hora local, se for o caso).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Fields {
    pub(crate) year: i64,
    pub(crate) month: u32,
    pub(crate) day: u32,
    pub(crate) weekday: u32,
    pub(crate) hour: u32,
    pub(crate) minute: u32,
    pub(crate) second: u32,
    pub(crate) ms: u32,
}

pub(crate) fn fields(t: f64) -> Fields {
    let d = day(t);
    let (year, month, dd) = civil_from_days(d as i64);
    let tod = t - d * MS_PER_DAY;
    let tod = tod as i64;
    Fields {
        year,
        month,
        day: dd,
        weekday: ((d as i64 + 4).rem_euclid(7)) as u32,
        hour: (tod / 3_600_000) as u32,
        minute: (tod / 60_000 % 60) as u32,
        second: (tod / 1000 % 60) as u32,
        ms: (tod % 1000) as u32,
    }
}

/// MakeDay(year, month, date): meses fora de 0..11 rolam o ano.
pub(crate) fn make_day(year: f64, month: f64, date: f64) -> f64 {
    if !year.is_finite() || !month.is_finite() || !date.is_finite() {
        return f64::NAN;
    }
    let (y, m, dt) = (year.trunc(), month.trunc(), date.trunc());
    let ym = y + (m / 12.0).floor();
    if ym.abs() > 400_000.0 {
        return f64::NAN;
    }
    let mn = m.rem_euclid(12.0) as u32;
    let days = days_from_civil(ym as i64, mn, 1) as f64;
    days + dt - 1.0
}

pub(crate) fn make_time(h: f64, m: f64, s: f64, ms: f64) -> f64 {
    if !h.is_finite() || !m.is_finite() || !s.is_finite() || !ms.is_finite() {
        return f64::NAN;
    }
    h.trunc() * 3_600_000.0 + m.trunc() * 60_000.0 + s.trunc() * 1000.0 + ms.trunc()
}

pub(crate) fn make_date(day: f64, time: f64) -> f64 {
    if !day.is_finite() || !time.is_finite() {
        return f64::NAN;
    }
    let tv = day * MS_PER_DAY + time;
    if !tv.is_finite() {
        return f64::NAN;
    }
    tv
}

pub(crate) fn time_clip(t: f64) -> f64 {
    if !t.is_finite() || t.abs() > MAX_TIME {
        return f64::NAN;
    }
    t.trunc() + 0.0
}

// ------------------------------------------------------------ fuso local

/// O fuso local e o último trecho consultado: datas vizinhas caem quase
/// sempre no mesmo, e aí a conversão é uma soma.
pub(crate) struct LocalTz {
    zone: Option<Arc<Zone>>,
    span: Span,
}

impl Default for LocalTz {
    fn default() -> Self {
        LocalTz {
            zone: None,
            span: Span {
                offset_ms: 0.0,
                from: 0.0,
                until: 0.0,
            },
        }
    }
}

pub(crate) fn local_zone(rt: &mut Runtime) -> Arc<Zone> {
    rt.tz
        .zone
        .get_or_insert_with(crate::intl_host::local_zone)
        .clone()
}

/// Deslocamento local em `t`, em ms.
pub(crate) fn offset_ms(rt: &mut Runtime, t: f64) -> f64 {
    let s = rt.tz.span;
    if t >= s.from && t < s.until {
        return s.offset_ms;
    }
    if !t.is_finite() {
        return 0.0;
    }
    rt.tz.span = local_zone(rt).at(t);
    rt.tz.span.offset_ms
}

/// Fuso pelo nome IANA ou por um deslocamento (`+05:30`, `UTC-3`).
pub(crate) fn zone_named(s: &str) -> Option<Arc<Zone>> {
    let t = s.trim();
    const UTC: [&str; 12] = [
        "UTC",
        "Etc/UTC",
        "GMT",
        "Etc/GMT",
        "Z",
        "UCT",
        "Etc/UCT",
        "Zulu",
        "Etc/Zulu",
        "Universal",
        "Etc/Universal",
        "Etc/Greenwich",
    ];
    if UTC.iter().any(|n| t.eq_ignore_ascii_case(n)) {
        return Some(Arc::new(Zone::fixed("UTC", 0)));
    }
    if let Some(z) = crate::intl_host::zone(t) {
        return Some(z);
    }
    let min = parse_tz_name(t)?;
    let name = if t.starts_with(['+', '-']) {
        let sign = if min < 0 { '-' } else { '+' };
        format!("{sign}{:02}:{:02}", min.abs() / 60, min.abs() % 60)
    } else {
        t.to_string()
    };
    Some(Arc::new(Zone::fixed(&name, min * 60)))
}

/// Deslocamento fixo (`+05:30`, `UTC±H[:MM]`, `Etc/GMT±H`) em minutos. Sem a
/// base do sistema, vale também para os fusos do Brasil.
fn parse_tz_name(t: &str) -> Option<i32> {
    let fixed = [
        ("America/Sao_Paulo", -180),
        ("America/Fortaleza", -180),
        ("America/Recife", -180),
        ("America/Bahia", -180),
        ("America/Belem", -180),
        ("America/Maceio", -180),
        ("America/Manaus", -240),
        ("America/Cuiaba", -240),
        ("America/Campo_Grande", -240),
        ("America/Porto_Velho", -240),
        ("America/Rio_Branco", -300),
        ("America/Noronha", -120),
    ];
    for (n, o) in fixed {
        if t.eq_ignore_ascii_case(n) {
            return Some(o);
        }
    }
    let (r, sign_mul) = t
        .strip_prefix("Etc/GMT")
        .map(|r| (r, -1))
        .or_else(|| t.strip_prefix("UTC").map(|r| (r, 1)))
        .or_else(|| t.strip_prefix("GMT").map(|r| (r, 1)))
        .unwrap_or((t, 1));
    let (sign, r) = match r.as_bytes().first() {
        Some(b'+') => (1, &r[1..]),
        Some(b'-') => (-1, &r[1..]),
        _ => return None,
    };
    let (h, m) = match r.split_once(':') {
        Some(p) => p,
        None if r.len() == 4 && r.is_ascii() => r.split_at(2),
        None => (r, "0"),
    };
    let num = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<i32>().ok())
            .flatten()
    };
    let (h, m) = (num(h)?, num(m)?);
    (h < 24 && m < 60).then_some(sign * sign_mul * (h * 60 + m))
}

/// Nome de um deslocamento fixado pelo embutidor.
fn fixed_zone_name(min: i32) -> String {
    match min {
        0 => "UTC".into(),
        -180 => "America/Sao_Paulo".into(),
        o if o % 60 == 0 => format!("Etc/GMT{}{}", if o > 0 { '-' } else { '+' }, (o / 60).abs()),
        o => format!(
            "{}{:02}:{:02}",
            if o >= 0 { '+' } else { '-' },
            o.abs() / 60,
            o.abs() % 60
        ),
    }
}

/// Nome por extenso do fuso em inglês (o do `toString`). Brasil e UTC sem
/// abrir os dados de idioma do sistema: é o caminho de todo `new Date() + ''`.
pub(crate) fn zone_long_name(zone: &Zone, t: f64, locale: &str) -> Option<String> {
    let off = zone.at(t).offset_ms / 3_600_000.0;
    let pt = locale.starts_with("pt");
    let known = match (zone.name.as_str(), off as i32) {
        ("UTC", _) if pt => "Tempo Universal Coordenado",
        ("UTC", _) => "Coordinated Universal Time",
        (
            "America/Sao_Paulo" | "America/Fortaleza" | "America/Recife" | "America/Bahia"
            | "America/Belem" | "America/Maceio",
            -3,
        ) => {
            if pt {
                "Horário Padrão de Brasília"
            } else {
                "Brasilia Standard Time"
            }
        }
        _ => {
            let parts = crate::intl_host::host()?.date_parts(locale, &zone.name, "zzzz", t)?;
            return Some(parts.into_iter().map(|p| p.1).collect());
        }
    };
    Some(known.into())
}

pub(crate) fn local_time(rt: &mut Runtime, t: f64) -> f64 {
    t + offset_ms(rt, t)
}

fn utc_from_local(rt: &mut Runtime, t: f64) -> f64 {
    if !t.is_finite() || t.abs() > MAX_TIME + MS_PER_DAY {
        return f64::NAN;
    }
    // Longe de uma troca, basta o trecho em que se está.
    let s = rt.tz.span;
    let margin = 2.0 * MS_PER_DAY;
    if t > s.from + margin && t < s.until - margin {
        return t - s.offset_ms;
    }
    local_zone(rt).local_to_utc(t)
}

// ----------------------------------------------------------- utilidades

pub(crate) fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_millis() as f64)
}

fn this_time(rt: &mut Runtime, this: Value) -> Result<f64, Value> {
    if let Value::Object(o) = this {
        if let ObjKind::Date(t) = rt.heap.obj(o).kind {
            return Ok(t);
        }
    }
    Err(rt.type_error("this is not a Date object."))
}

fn this_date(rt: &mut Runtime, this: Value) -> Result<ObjRef, Value> {
    if let Value::Object(o) = this {
        if matches!(rt.heap.obj(o).kind, ObjKind::Date(_)) {
            return Ok(o);
        }
    }
    Err(rt.type_error("this is not a Date object."))
}

fn set_tv(rt: &mut Runtime, o: ObjRef, t: f64) -> Value {
    if let ObjKind::Date(v) = &mut rt.heap.obj_mut(o).kind {
        *v = t;
    }
    Value::Number(t)
}

/// Tempo de um `Date` (para o console, JSON e structuredClone).
pub(crate) fn date_value(rt: &Runtime, o: ObjRef) -> Option<f64> {
    match rt.heap.obj(o).kind {
        ObjKind::Date(t) => Some(t),
        _ => None,
    }
}

// ---------------------------------------------------------- construtor

fn date_ctor(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let nt = rt.native_new_target;
    if nt.is_undefined() {
        let t = now_ms();
        let s = date_to_string(rt, t);
        return Ok(rt.str_value(&s));
    }
    let tv = match args.len() {
        0 => now_ms(),
        1 => {
            let v = args[0];
            let prev = match v {
                Value::Object(o) => date_value(rt, o),
                _ => None,
            };
            match prev {
                Some(t) => t,
                None => {
                    let p = rt.to_primitive(v, crate::vm::ops::Hint::Default)?;
                    if let Value::String(s) = p {
                        let txt = rt.heap.str(s).to_rust();
                        parse_date(rt, &txt)
                    } else {
                        rt.to_number(p)?
                    }
                }
            }
        }
        _ => {
            let t = components_to_time(rt, args)?;
            utc_from_local(rt, t)
        }
    };
    let dp = rt.realm.date_proto;
    let proto = rt.proto_from_ctor(nt, dp)?;
    Ok(Value::Object(rt.alloc_obj(Object::new(
        proto,
        ObjKind::Date(time_clip(tv)),
    ))))
}

/// (ano, mês[, dia, h, min, s, ms]) → tempo (sem ajuste de fuso).
fn components_to_time(rt: &mut Runtime, args: &[Value]) -> Result<f64, Value> {
    let mut n = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (i, slot) in n.iter_mut().enumerate().take(args.len().min(7)) {
        *slot = rt.to_number(args[i])?;
    }
    let mut y = n[0];
    if y.is_finite() {
        let yi = y.trunc();
        if (0.0..=99.0).contains(&yi) {
            y = 1900.0 + yi;
        }
    }
    Ok(make_date(
        make_day(y, n[1], n[2]),
        make_time(n[3], n[4], n[5], n[6]),
    ))
}

fn now(_: &mut Runtime, _: Value, _: &[Value]) -> NResult {
    Ok(Value::Number(now_ms()))
}

fn parse(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let s = rt.to_rust(arg(args, 0))?;
    Ok(Value::Number(time_clip(parse_date(rt, &s))))
}

fn utc(rt: &mut Runtime, _: Value, args: &[Value]) -> NResult {
    let t = components_to_time(rt, args)?;
    Ok(Value::Number(time_clip(t)))
}

// --------------------------------------------------------------- leitura

fn get_time(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    Ok(Value::Number(this_time(rt, this)?))
}

fn set_time(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_date(rt, this)?;
    let t = rt.to_number(arg(args, 0))?;
    Ok(set_tv(rt, o, time_clip(t)))
}

fn get_tz_offset(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let t = this_time(rt, this)?;
    if t.is_nan() {
        return Ok(Value::Number(f64::NAN));
    }
    // Minutos inteiros, como nos outros navegadores (antes de 1914 o fuso
    // tinha segundos).
    let min = (offset_ms(rt, t) / 60_000.0).trunc();
    Ok(Value::Number(0.0 - min))
}

fn field_code(rt: &Runtime) -> u8 {
    match rt.callee_data() {
        Value::Number(n) => n as u8,
        _ => 0,
    }
}

fn get_field(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let code = field_code(rt);
    let t = this_time(rt, this)?;
    if t.is_nan() {
        return Ok(Value::Number(f64::NAN));
    }
    let t = if code & UTC_BIT != 0 {
        t
    } else {
        local_time(rt, t)
    };
    let f = fields(t);
    Ok(Value::Number(match code & !UTC_BIT {
        F_YEAR => f.year as f64,
        F_MONTH => f.month as f64,
        F_DATE => f.day as f64,
        F_DAY => f.weekday as f64,
        F_HOURS => f.hour as f64,
        F_MINUTES => f.minute as f64,
        F_SECONDS => f.second as f64,
        _ => f.ms as f64,
    }))
}

fn get_year(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let t = this_time(rt, this)?;
    if t.is_nan() {
        return Ok(Value::Number(f64::NAN));
    }
    let lt = local_time(rt, t);
    Ok(Value::Number(fields(lt).year as f64 - 1900.0))
}

fn set_field(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let code = field_code(rt);
    let is_utc = code & UTC_BIT != 0;
    let field = code & !UTC_BIT;
    let o = this_date(rt, this)?;
    let t0 = this_time(rt, this)?;
    let mut nums = Vec::with_capacity(args.len().max(1));
    for &a in args.iter().take(4) {
        nums.push(rt.to_number(a)?);
    }
    if nums.is_empty() {
        nums.push(f64::NAN);
    }
    // setFullYear em data inválida parte de +0.
    let base = if t0.is_nan() {
        if field != F_YEAR {
            return Ok(Value::Number(f64::NAN));
        }
        0.0
    } else if is_utc {
        t0
    } else {
        local_time(rt, t0)
    };
    let f = fields(base);
    let (mut y, mut mo, mut d) = (f.year as f64, f.month as f64, f.day as f64);
    let (mut h, mut mi, mut s, mut ms) =
        (f.hour as f64, f.minute as f64, f.second as f64, f.ms as f64);
    let a = |i: usize, cur: f64| nums.get(i).copied().unwrap_or(cur);
    match field {
        F_YEAR => {
            y = a(0, y);
            mo = a(1, mo);
            d = a(2, d);
        }
        F_MONTH => {
            mo = a(0, mo);
            d = a(1, d);
        }
        F_DATE => d = a(0, d),
        F_HOURS => {
            h = a(0, h);
            mi = a(1, mi);
            s = a(2, s);
            ms = a(3, ms);
        }
        F_MINUTES => {
            mi = a(0, mi);
            s = a(1, s);
            ms = a(2, ms);
        }
        F_SECONDS => {
            s = a(0, s);
            ms = a(1, ms);
        }
        _ => ms = a(0, ms),
    }
    let nt = make_date(make_day(y, mo, d), make_time(h, mi, s, ms));
    let nt = if is_utc { nt } else { utc_from_local(rt, nt) };
    Ok(set_tv(rt, o, time_clip(nt)))
}

fn set_year(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    let o = this_date(rt, this)?;
    let t0 = this_time(rt, this)?;
    let y = rt.to_number(arg(args, 0))?;
    if y.is_nan() {
        return Ok(set_tv(rt, o, f64::NAN));
    }
    let yi = y.trunc();
    let yyyy = if (0.0..=99.0).contains(&yi) {
        1900.0 + yi
    } else {
        y
    };
    let base = if t0.is_nan() { 0.0 } else { local_time(rt, t0) };
    let f = fields(base);
    let d = make_day(yyyy, f.month as f64, f.day as f64);
    let nt = make_date(d, base - day(base) * MS_PER_DAY);
    let nt = utc_from_local(rt, nt);
    Ok(set_tv(rt, o, time_clip(nt)))
}

// ------------------------------------------------------------- formatação

fn year_str(y: i64) -> String {
    if y < 0 {
        format!("-{:06}", -y)
    } else if y > 9999 {
        format!("+{y:06}")
    } else {
        format!("{y:04}")
    }
}

fn plain_year(y: i64) -> String {
    if y < 0 {
        format!("-{:06}", -y)
    } else {
        format!("{y:04}")
    }
}

pub(crate) fn iso_string(t: f64) -> String {
    let f = fields(t);
    format!(
        "{}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year_str(f.year),
        f.month + 1,
        f.day,
        f.hour,
        f.minute,
        f.second,
        f.ms
    )
}

fn tz_suffix(rt: &mut Runtime, t: f64) -> String {
    let off = (offset_ms(rt, t) / 60_000.0) as i32;
    let sign = if off >= 0 { '+' } else { '-' };
    let name =
        zone_long_name(&local_zone(rt), t, "en-US").map_or_else(String::new, |n| format!(" ({n})"));
    format!("GMT{sign}{:02}{:02}{name}", off.abs() / 60, off.abs() % 60)
}

fn date_part(f: &Fields) -> String {
    format!(
        "{} {} {:02} {}",
        &DAYS_EN[f.weekday as usize][..3],
        &MONTHS_EN[f.month as usize][..3],
        f.day,
        plain_year(f.year)
    )
}

/// `f`: campos locais do instante `t`.
fn time_part(rt: &mut Runtime, f: &Fields, t: f64) -> String {
    let tz = tz_suffix(rt, t);
    format!("{:02}:{:02}:{:02} {tz}", f.hour, f.minute, f.second)
}

pub(crate) fn date_to_string(rt: &mut Runtime, t: f64) -> String {
    if t.is_nan() {
        return "Invalid Date".into();
    }
    let lt = local_time(rt, t);
    let f = fields(lt);
    let tp = time_part(rt, &f, t);
    format!("{} {}", date_part(&f), tp)
}

fn to_iso_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let t = this_time(rt, this)?;
    if t.is_nan() {
        return Err(rt.range_error("Invalid time value"));
    }
    let s = iso_string(t);
    Ok(rt.str_value(&s))
}

fn to_json(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let o = rt.to_object(this)?;
    let tv = rt.to_primitive(Value::Object(o), crate::vm::ops::Hint::Number)?;
    if let Value::Number(n) = tv {
        if !n.is_finite() {
            return Ok(Value::Null);
        }
    }
    let k = super::key(rt, "toISOString");
    let f = rt.get_prop(Value::Object(o), k)?;
    let f = super::require_callable(rt, f)?;
    rt.call_function(f, Value::Object(o), &[])
}

fn to_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let t = this_time(rt, this)?;
    let s = date_to_string(rt, t);
    Ok(rt.str_value(&s))
}

fn to_date_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let t = this_time(rt, this)?;
    if t.is_nan() {
        return Ok(rt.str_value("Invalid Date"));
    }
    let lt = local_time(rt, t);
    let s = date_part(&fields(lt));
    Ok(rt.str_value(&s))
}

fn to_time_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let t = this_time(rt, this)?;
    if t.is_nan() {
        return Ok(rt.str_value("Invalid Date"));
    }
    let lt = local_time(rt, t);
    let s = time_part(rt, &fields(lt), t);
    Ok(rt.str_value(&s))
}

fn to_utc_string(rt: &mut Runtime, this: Value, _: &[Value]) -> NResult {
    let t = this_time(rt, this)?;
    if t.is_nan() {
        return Ok(rt.str_value("Invalid Date"));
    }
    let f = fields(t);
    let s = format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        &DAYS_EN[f.weekday as usize][..3],
        f.day,
        &MONTHS_EN[f.month as usize][..3],
        plain_year(f.year),
        f.hour,
        f.minute,
        f.second
    );
    Ok(rt.str_value(&s))
}

fn locale_fmt(rt: &mut Runtime, this: Value, args: &[Value], required: u8) -> NResult {
    let t = this_time(rt, this)?;
    if t.is_nan() {
        return Ok(rt.str_value("Invalid Date"));
    }
    let s = super::intl::format_date_with(rt, t, arg(args, 0), arg(args, 1), required)?;
    Ok(rt.str_value(&s))
}

fn to_locale_string(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    locale_fmt(rt, this, args, super::intl::REQ_ANY)
}

fn to_locale_date_string(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    locale_fmt(rt, this, args, super::intl::REQ_DATE)
}

fn to_locale_time_string(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    locale_fmt(rt, this, args, super::intl::REQ_TIME)
}

fn to_primitive(rt: &mut Runtime, this: Value, args: &[Value]) -> NResult {
    if !this.is_object() {
        return Err(rt.type_error("Date.prototype[Symbol.toPrimitive] called on non-object"));
    }
    let h = arg(args, 0);
    let hs = match h {
        Value::String(s) => rt.heap.str(s).to_rust(),
        _ => String::new(),
    };
    let order = match hs.as_str() {
        "string" | "default" => [rt.atoms.to_string, rt.atoms.value_of],
        "number" => [rt.atoms.value_of, rt.atoms.to_string],
        _ => return Err(rt.type_error("Invalid hint")),
    };
    for k in order {
        let m = rt.get_prop(this, k)?;
        if rt.is_callable(m) {
            let r = rt.call_function(m, this, &[])?;
            if !r.is_object() {
                return Ok(r);
            }
        }
    }
    Err(rt.type_error("Cannot convert object to primitive value"))
}

// --------------------------------------------------------------- análise

/// Date.parse: ISO 8601 primeiro; depois o formato solto (nomes de mês,
/// `GMT±hhmm`, AM/PM, `M/D/Y`).
pub(crate) fn parse_date(rt: &mut Runtime, s: &str) -> f64 {
    let s = s.trim();
    if let Some(r) = parse_iso(s) {
        return match r {
            (t, true) => t,
            (t, false) => utc_from_local(rt, t),
        };
    }
    match parse_loose(s) {
        Some((t, true)) => t,
        Some((t, false)) => utc_from_local(rt, t),
        None => f64::NAN,
    }
}

/// ISO 8601 (formato da especificação). Devolve (tempo, já é UTC?).
fn parse_iso(s: &str) -> Option<(f64, bool)> {
    let b = s.as_bytes();
    let mut i = 0;
    let num = |i: &mut usize, n: usize| -> Option<i64> {
        if *i + n > b.len() || !b[*i..*i + n].iter().all(u8::is_ascii_digit) {
            return None;
        }
        let v = std::str::from_utf8(&b[*i..*i + n]).ok()?.parse().ok()?;
        *i += n;
        Some(v)
    };
    let year = match b.first()? {
        b'+' | b'-' => {
            let neg = b[0] == b'-';
            i = 1;
            let y = num(&mut i, 6)?;
            if neg && y == 0 {
                return None;
            }
            if neg {
                -y
            } else {
                y
            }
        }
        _ => num(&mut i, 4)?,
    };
    let (mut month, mut dayn) = (1, 1);
    if i < b.len() && b[i] == b'-' {
        i += 1;
        month = num(&mut i, 2)?;
        if i < b.len() && b[i] == b'-' {
            i += 1;
            dayn = num(&mut i, 2)?;
        }
    }
    if !(1..=12).contains(&month) || !(1..=31).contains(&dayn) {
        return None;
    }
    let (mut h, mut mi, mut sec, mut ms) = (0, 0, 0, 0.0);
    let mut has_time = false;
    let mut utc = true;
    if i < b.len() && (b[i] == b'T' || b[i] == b't' || b[i] == b' ') {
        i += 1;
        has_time = true;
        h = num(&mut i, 2)?;
        if i >= b.len() || b[i] != b':' {
            return None;
        }
        i += 1;
        mi = num(&mut i, 2)?;
        if i < b.len() && b[i] == b':' {
            i += 1;
            sec = num(&mut i, 2)?;
            if i < b.len() && (b[i] == b'.' || b[i] == b',') {
                i += 1;
                let st = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i == st {
                    return None;
                }
                let frac = &s[st..i.min(st + 3)];
                let v: f64 = frac.parse().ok()?;
                ms = v * 10f64.powi(3 - frac.len() as i32);
            }
        }
        if h > 24 || mi > 59 || sec > 59 || (h == 24 && (mi > 0 || sec > 0 || ms > 0.0)) {
            return None;
        }
        utc = false;
    }
    let mut off = 0i64;
    if i < b.len() {
        match b[i] {
            b'Z' | b'z' => {
                i += 1;
                utc = true;
            }
            b'+' | b'-' if has_time => {
                let sign = if b[i] == b'-' { -1 } else { 1 };
                i += 1;
                let oh = num(&mut i, 2)?;
                if i < b.len() && b[i] == b':' {
                    i += 1;
                }
                let om = num(&mut i, 2).unwrap_or(0);
                off = sign * (oh * 60 + om);
                utc = true;
            }
            _ => return None,
        }
    }
    if i != b.len() {
        return None;
    }
    let d = make_day(year as f64, (month - 1) as f64, dayn as f64);
    let t = make_date(d, make_time(h as f64, mi as f64, sec as f64, ms)) - off as f64 * 60_000.0;
    Some((t, utc))
}

fn month_from_name(w: &str) -> Option<u32> {
    let w = w.to_ascii_lowercase();
    if w.len() < 3 {
        return None;
    }
    const PT: [&str; 12] = [
        "jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez",
    ];
    let p3 = w.get(..3)?;
    for (i, m) in MONTHS_EN.iter().enumerate() {
        if m.to_ascii_lowercase().starts_with(p3) {
            return Some(i as u32);
        }
    }
    PT.iter().position(|p| w.starts_with(p)).map(|i| i as u32)
}

/// Formato solto (o que o V8 aceita na prática).
fn parse_loose(s: &str) -> Option<(f64, bool)> {
    let mut nums: Vec<i64> = Vec::new();
    let mut month: Option<u32> = None;
    let mut time: Option<(i64, i64, i64, f64)> = None;
    let mut pm: Option<bool> = None;
    let mut off: Option<i64> = None;
    let mut slash_date: Option<(i64, i64, Option<i64>)> = None;
    let mut iso_date: Option<(i64, i64, i64)> = None;
    // Comentários entre parênteses (nome do fuso) são ignorados.
    let mut clean = String::with_capacity(s.len());
    let mut depth = 0;
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => clean.push(c),
            _ => {}
        }
    }
    let toks: Vec<&str> = clean
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
        .collect();
    let mut k = 0;
    while k < toks.len() {
        let t = toks[k];
        k += 1;
        let lower = t.to_ascii_lowercase();
        if lower == "am" || lower == "a.m." {
            pm = Some(false);
            continue;
        }
        if lower == "pm" || lower == "p.m." {
            pm = Some(true);
            continue;
        }
        if lower == "z" || lower == "utc" || lower == "gmt" || lower == "ut" {
            off.get_or_insert(0);
            continue;
        }
        let tz_rest = lower
            .strip_prefix("gmt")
            .or_else(|| lower.strip_prefix("utc"))
            .unwrap_or(&lower);
        if (tz_rest.starts_with('+') || tz_rest.starts_with('-'))
            && (time.is_some() || tz_rest.len() >= 3)
            && tz_rest[1..].chars().all(|c| c.is_ascii_digit() || c == ':')
        {
            let sign = if tz_rest.starts_with('-') { -1 } else { 1 };
            let body: String = tz_rest[1..].chars().filter(|c| *c != ':').collect();
            let v: i64 = body.parse().ok()?;
            let mins = if body.len() <= 2 {
                v * 60
            } else {
                (v / 100) * 60 + v % 100
            };
            off = Some(sign * mins);
            continue;
        }
        if t.contains(':') {
            let parts: Vec<&str> = t.split(':').collect();
            let h: i64 = parts.first()?.parse().ok()?;
            let m: i64 = parts.get(1).map_or(Some(0), |p| p.parse().ok())?;
            let (sec, ms) = match parts.get(2) {
                Some(p) => {
                    let (a, b) = p.split_once('.').unwrap_or((p, ""));
                    let ms = if b.is_empty() {
                        0.0
                    } else {
                        let f: f64 = format!("0.{b}").parse().ok()?;
                        (f * 1000.0).trunc()
                    };
                    (a.parse::<i64>().ok()?, ms)
                }
                None => (0, 0.0),
            };
            time = Some((h, m, sec, ms));
            continue;
        }
        if t.contains('/') {
            let p: Vec<&str> = t.split('/').collect();
            let a: i64 = p.first()?.parse().ok()?;
            let b: i64 = p.get(1)?.parse().ok()?;
            let c: Option<i64> = match p.get(2) {
                Some(x) => Some(x.parse().ok()?),
                None => None,
            };
            slash_date = Some((a, b, c));
            continue;
        }
        if t.len() >= 8 && t.matches('-').count() == 2 && t.as_bytes()[0].is_ascii_digit() {
            let p: Vec<&str> = t.split('-').collect();
            iso_date = Some((p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?));
            continue;
        }
        if let Ok(n) = t.trim_end_matches('.').parse::<i64>() {
            nums.push(n);
            continue;
        }
        if let Some(m) = month_from_name(t.trim_end_matches('.')) {
            month = Some(m);
            continue;
        }
        // Dias da semana e palavras como "de"/"at" são ignorados.
        let skip = ["de", "at", "às", "the", "of"];
        if skip.contains(&lower.as_str())
            || DAYS_EN
                .iter()
                .any(|d| d.to_ascii_lowercase().starts_with(&lower) && lower.len() >= 3)
        {
            continue;
        }
        return None;
    }
    let (y, m0, d) = if let Some((y, m, d)) = iso_date {
        (y, m - 1, d)
    } else if let Some((a, b, c)) = slash_date {
        match c {
            // Y/M/D se o primeiro tiver 4 dígitos; senão M/D/Y.
            Some(c) if a > 31 => (a, b - 1, c),
            Some(c) => (c, a - 1, b),
            None => (*nums.first()?, a - 1, b),
        }
    } else {
        // "March 7, 2021" / "7 March 2021" / "Mar 7 2021".
        let m = month?;
        if nums.len() < 2 {
            if nums.len() == 1 && nums[0] > 31 {
                (nums[0], m as i64, 1)
            } else {
                return None;
            }
        } else {
            let (a, b) = (nums[0], nums[1]);
            if a > 31 {
                (a, m as i64, b)
            } else {
                (b, m as i64, a)
            }
        }
    };
    let y = if (0..50).contains(&y) && slash_date.is_some() {
        y + 2000
    } else if (50..100).contains(&y) {
        y + 1900
    } else {
        y
    };
    if !(0..12).contains(&m0) || !(1..=31).contains(&d) {
        return None;
    }
    let (mut h, mi, sec, ms) = time.unwrap_or((0, 0, 0, 0.0));
    match pm {
        Some(true) if h < 12 => h += 12,
        Some(false) if h == 12 => h = 0,
        _ => {}
    }
    if h > 24 || mi > 59 || sec > 59 {
        return None;
    }
    let t = make_date(
        make_day(y as f64, m0 as f64, d as f64),
        make_time(h as f64, mi as f64, sec as f64, ms),
    );
    match off {
        Some(o) => Some((t - o as f64 * 60_000.0, true)),
        None => Some((t, false)),
    }
}

impl Runtime {
    /// Fixa o fuso local (minutos a leste de UTC; -180 = Brasília).
    pub fn set_timezone_offset(&mut self, minutes_east: i32) {
        self.tz = LocalTz {
            zone: Some(Arc::new(Zone::fixed(
                &fixed_zone_name(minutes_east),
                minutes_east * 60,
            ))),
            ..Default::default()
        };
    }

    /// Idioma de `Intl` e `toLocale*` quando a página não pede nenhum.
    pub fn set_default_locale(&mut self, tag: &str) {
        self.default_locale = tag.into();
    }
}
