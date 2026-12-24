//! `Intl` pelos dados do sistema (porta `intl_host`): monta os pedidos dos
//! idiomas que o motor não sabe sozinho e guarda na configuração do objeto o
//! que for preciso para repetir a formatação (`__host`: o idioma pedido).

use crate::heap::DEFAULT_ATTRS;
use crate::intl_host::{host, DatePattern, IntlHost};
use crate::value::{ObjRef, Value};
use crate::vm::Runtime;

use super::intl::{cfg_get, cfg_string, put, put_str, Lang};

/// Idioma resolvido de um objeto `Intl`.
pub(super) struct Loc {
    /// Qual dos dois idiomas próprios, ou o mais próximo.
    pub(super) lang: Lang,
    /// Sem extensão `-u-` (é o que `resolvedOptions` mostra).
    pub(super) tag: String,
    /// A tag como veio.
    pub(super) full: String,
    /// O motor formata sozinho.
    pub(super) native: bool,
}

impl Loc {
    /// `tag` já canônica. `None`: idioma sem dados.
    pub(super) fn new(tag: &str) -> Option<Loc> {
        let base = tag.split("-u-").next().unwrap_or(tag);
        let lang = match base.split('-').next() {
            Some("pt") => Lang::Pt,
            _ => Lang::En,
        };
        let own = matches!(base, "en" | "en-US" | "pt" | "pt-BR");
        // Outro calendário ou outros algarismos são com o sistema.
        let special = tag.contains("-ca-") || tag.contains("-nu-");
        let known = base.starts_with("en") || base.starts_with("pt");
        let native = match host() {
            Some(_) if own && !special => true,
            Some(h) if h.supports(base) => false,
            // Sem dados, português e inglês de outros países usam os nossos.
            _ if known => true,
            _ => return None,
        };
        Some(Loc {
            lang,
            tag: match base {
                "pt" => "pt-BR".into(),
                "en" => "en-US".into(),
                b => b.into(),
            },
            full: tag.into(),
            native,
        })
    }

    /// Grava `locale` e, se for o caso, manda formatar pelo sistema.
    pub(super) fn store(&self, rt: &mut Runtime, cfg: ObjRef) {
        put_str(rt, cfg, "locale", &self.tag);
        if !self.native {
            put_str(rt, cfg, "__host", &self.full);
        }
    }

    /// Passa para o sistema um pedido que o código próprio não cobre.
    pub(super) fn force_host(&self, rt: &mut Runtime, cfg: ObjRef) {
        if host().is_some() {
            put_str(rt, cfg, "__host", &self.full);
        }
    }
}

/// Junta `ca` ou `nu` à extensão da tag.
pub(super) fn with_keyword(full: &str, key: &str, value: &str) -> String {
    let (base, ext) = full.split_once("-u-").unwrap_or((full, ""));
    let mut out = format!("{base}-u-{key}-{value}");
    // O que já estava lá, menos a mesma chave.
    let mut skip = false;
    for p in ext.split('-').filter(|p| !p.is_empty()) {
        if p.len() == 2 {
            skip = p == key;
        }
        if !skip {
            out.push('-');
            out.push_str(p);
        }
    }
    out
}

/// O idioma a pedir ao sistema, se este objeto depende dele.
pub(super) fn of(rt: &mut Runtime, cfg: ObjRef) -> Option<(&'static dyn IntlHost, String)> {
    Some((host()?, cfg_string(rt, cfg, "__host")?))
}

// ---------------------------------------------------------------- datas

/// Opções de data já lidas.
pub(super) struct DateWant<'a> {
    pub(super) vals: &'a [(&'a str, Option<String>)],
    pub(super) frac: Option<u32>,
    pub(super) tz_name: Option<&'a str>,
    pub(super) date_style: Option<&'a str>,
    pub(super) time_style: Option<&'a str>,
    pub(super) hour12: Option<bool>,
    pub(super) hour_cycle: Option<&'a str>,
}

/// Esqueleto do CLDR para as opções (as letras do `DateTimeFormat` no V8).
fn date_skeleton(w: &DateWant, hour: Option<char>) -> String {
    let mut s = String::new();
    let mut add = |c: char, n: usize| s.extend(std::iter::repeat(c).take(n));
    for (name, v) in w.vals {
        let Some(v) = v.as_deref() else { continue };
        // Nome abreviado, por extenso ou de uma letra.
        let text = match v {
            "long" => 4,
            "narrow" => 5,
            _ => 3,
        };
        let digits = if v == "2-digit" { 2 } else { 1 };
        match *name {
            "weekday" => add('E', text),
            "era" => add('G', text),
            "year" => add('y', digits),
            "month" if v == "numeric" || v == "2-digit" => add('M', digits),
            "month" => add('M', text),
            "day" => add('d', digits),
            "dayPeriod" => add('B', if text == 3 { 1 } else { text }),
            "hour" => add(
                match hour {
                    Some('h' | 'K') => 'h',
                    Some(_) => 'H',
                    None => 'j',
                },
                digits,
            ),
            "minute" => add('m', digits),
            "second" => add('s', digits),
            _ => {}
        }
    }
    if let Some(n) = w.frac {
        add('S', n as usize);
    }
    match w.tz_name {
        Some("long") => add('z', 4),
        Some("short") => add('z', 1),
        Some("longOffset") => add('O', 4),
        Some("shortOffset") => add('O', 1),
        Some("longGeneric") => add('v', 4),
        Some(_) => add('v', 1),
        None => {}
    }
    s
}

fn style_code(s: &str) -> u8 {
    match s {
        "full" => 0,
        "long" => 1,
        "medium" => 2,
        _ => 3,
    }
}

/// Resolve o padrão da data e grava `__pattern` e o que ele revela
/// (`hourCycle`, `2-digit`...). Falso: o sistema não sabe; segue o próprio.
pub(super) fn date_setup(rt: &mut Runtime, cfg: ObjRef, w: &DateWant) -> bool {
    let Some((h, loc)) = of(rt, cfg) else {
        return false;
    };
    let hour = match (w.hour12, w.hour_cycle) {
        // No Japão o meio-dia é 0 nas 12 horas.
        (Some(true), _) if loc.starts_with("ja") => Some('K'),
        (Some(true), _) => Some('h'),
        (Some(false), _) => Some('H'),
        (None, Some(c)) => Some(match c {
            "h11" => 'K',
            "h12" => 'h',
            "h24" => 'k',
            _ => 'H',
        }),
        (None, None) => None,
    };
    let styled = w.date_style.is_some() || w.time_style.is_some();
    let want = DatePattern {
        skeleton: if styled {
            String::new()
        } else {
            date_skeleton(w, hour)
        },
        date_style: w.date_style.map(style_code),
        time_style: w.time_style.map(style_code),
        hour,
    };
    let Some(pattern) = h.date_pattern(&loc, &want) else {
        return false;
    };
    let put_text = |rt: &mut Runtime, name: &str, n: usize| {
        let v = match n {
            4 => "long",
            5 => "narrow",
            _ => "short",
        };
        put_str(rt, cfg, name, v);
    };
    for (c, n) in pattern_fields(&pattern) {
        let digits = if n == 2 { "2-digit" } else { "numeric" };
        if let 'h' | 'H' | 'K' | 'k' = c {
            let hc = match c {
                'h' => "h12",
                'K' => "h11",
                'k' => "h24",
                _ => "h23",
            };
            put_str(rt, cfg, "hourCycle", hc);
            put(rt, cfg, "hour12", Value::Bool(c == 'h' || c == 'K'));
        }
        if styled {
            continue;
        }
        match c {
            'E' | 'c' | 'e' => put_text(rt, "weekday", n),
            'G' => put_text(rt, "era", n),
            'y' => put_str(rt, cfg, "year", digits),
            'M' | 'L' if n > 2 => put_text(rt, "month", n),
            'M' | 'L' => put_str(rt, cfg, "month", digits),
            'd' => put_str(rt, cfg, "day", digits),
            'B' => put_text(rt, "dayPeriod", n),
            'h' | 'H' | 'K' | 'k' => put_str(rt, cfg, "hour", digits),
            'm' => put_str(rt, cfg, "minute", digits),
            's' => put_str(rt, cfg, "second", digits),
            _ => {}
        }
    }
    put_str(rt, cfg, "__pattern", &pattern);
    true
}

/// Letras de um padrão, fora das aspas, com o tamanho de cada sequência.
fn pattern_fields(p: &str) -> Vec<(char, usize)> {
    let mut out: Vec<(char, usize)> = Vec::new();
    let (mut quoted, mut last) = (false, ' ');
    for c in p.chars() {
        if c == '\'' {
            quoted = !quoted;
        } else if !quoted && c.is_ascii_alphabetic() {
            match out.last_mut() {
                Some(l) if last == c => l.1 += 1,
                _ => out.push((c, 1)),
            }
        }
        last = c;
    }
    out
}

/// Partes de uma data pelo sistema; `None`: é com o código próprio.
pub(super) fn date_parts(rt: &mut Runtime, cfg: ObjRef, t: f64) -> Option<crate::intl_host::Parts> {
    let (h, loc) = of(rt, cfg)?;
    let pattern = cfg_string(rt, cfg, "__pattern")?;
    let zone = cfg_string(rt, cfg, "timeZone")?;
    // Sem nome de fuso no texto, a hora local vai pronta: a conta é a mesma
    // do `Date`, e um formatador serve a todos os fusos.
    if !pattern_fields(&pattern)
        .iter()
        .any(|(c, _)| "zZOvVxX".contains(*c))
    {
        let local = super::date::zone_named(&zone)?.at(t).offset_ms + t;
        return h.date_parts(&loc, "UTC", &pattern, local);
    }
    h.date_parts(&loc, &zone, &pattern, t)
}

pub(super) fn date_range(rt: &mut Runtime, cfg: ObjRef, a: f64, b: f64) -> Option<String> {
    let (h, loc) = of(rt, cfg)?;
    let pattern = cfg_string(rt, cfg, "__pattern")?;
    let zone = super::date::zone_named(&cfg_string(rt, cfg, "timeZone")?)?;
    let local = |t: f64| t + zone.at(t).offset_ms;
    h.date_range(&loc, "UTC", &pattern, local(a), local(b))
}

/// Calendário e algarismos do idioma, para `resolvedOptions`.
pub(super) fn put_defaults(rt: &mut Runtime, cfg: ObjRef, calendar: bool) {
    let d = of(rt, cfg).and_then(|(h, loc)| h.defaults(&loc));
    let (ca, nu) = d.unwrap_or_else(|| ("gregory".into(), "latn".into()));
    if calendar {
        put_str(rt, cfg, "calendar", &ca);
    }
    put_str(rt, cfg, "numberingSystem", &nu);
}

// -------------------------------------------------------------- números

/// Monta o "number skeleton" a partir da configuração resolvida.
/// `auto_digits`: a página não disse quantas casas quer.
pub(super) fn number_skeleton(
    rt: &mut Runtime,
    cfg: ObjRef,
    auto_digits: bool,
    accounting: bool,
    rounding: Option<&str>,
    strip_zeros: bool,
) -> String {
    let mut s: Vec<String> = Vec::new();
    let get = |rt: &mut Runtime, n: &str| cfg_string(rt, cfg, n).unwrap_or_default();
    let num = |rt: &mut Runtime, n: &str| match cfg_get(rt, cfg, n) {
        Value::Number(v) => Some(v as usize),
        _ => None,
    };
    let width = |w: &str| match w {
        "code" => "unit-width-iso-code",
        "narrow" | "narrowSymbol" => "unit-width-narrow",
        "name" | "long" => "unit-width-full-name",
        _ => "unit-width-short",
    };
    match get(rt, "style").as_str() {
        "percent" => s.push("percent scale/100".into()),
        "currency" => {
            s.push(format!("currency/{}", get(rt, "currency")));
            s.push(width(&get(rt, "currencyDisplay")).into());
        }
        "unit" => {
            s.push(format!("unit/{}", get(rt, "unit")));
            s.push(width(&get(rt, "unitDisplay")).into());
        }
        _ => {}
    }
    let compact = match get(rt, "notation").as_str() {
        "scientific" => {
            s.push("scientific".into());
            false
        }
        "engineering" => {
            s.push("engineering".into());
            false
        }
        "compact" => {
            s.push(format!("compact-{}", get(rt, "compactDisplay")));
            true
        }
        _ => false,
    };
    let int = num(rt, "minimumIntegerDigits").unwrap_or(1);
    if int > 1 {
        s.push(format!("integer-width/+{}", "0".repeat(int)));
    }
    if !(auto_digits && compact) {
        let zeros = if strip_zeros { "/w" } else { "" };
        let (sig, max_sig) = (
            num(rt, "minimumSignificantDigits"),
            num(rt, "maximumSignificantDigits"),
        );
        if let (Some(a), Some(b)) = (sig, max_sig) {
            s.push(format!("{}{}{zeros}", "@".repeat(a), "#".repeat(b - a)));
        } else {
            let a = num(rt, "minimumFractionDigits").unwrap_or(0);
            let b = num(rt, "maximumFractionDigits").unwrap_or(a).max(a);
            s.push(if b == 0 {
                "precision-integer".into()
            } else {
                format!(".{}{}{zeros}", "0".repeat(a), "#".repeat(b - a))
            });
        }
    }
    if matches!(cfg_get(rt, cfg, "useGrouping"), Value::Bool(false)) {
        s.push("group-off".into());
    }
    let sign = match (get(rt, "signDisplay").as_str(), accounting) {
        ("never", _) => "sign-never",
        ("always", false) => "sign-always",
        ("exceptZero", false) => "sign-except-zero",
        ("always", true) => "sign-accounting-always",
        ("exceptZero", true) => "sign-accounting-except-zero",
        (_, true) => "sign-accounting",
        _ => "",
    };
    if !sign.is_empty() {
        s.push(sign.into());
    }
    s.push(
        match rounding.unwrap_or("halfExpand") {
            "ceil" => "rounding-mode-ceiling",
            "floor" => "rounding-mode-floor",
            "expand" => "rounding-mode-up",
            "trunc" => "rounding-mode-down",
            "halfTrunc" => "rounding-mode-half-down",
            "halfEven" => "rounding-mode-half-even",
            _ => "rounding-mode-half-up",
        }
        .into(),
    );
    s.join(" ")
}

pub(super) fn number_parts(
    rt: &mut Runtime,
    cfg: ObjRef,
    x: f64,
) -> Option<crate::intl_host::Parts> {
    let (h, loc) = of(rt, cfg)?;
    let sk = cfg_string(rt, cfg, "__skeleton")?;
    h.number_parts(&loc, &sk, x)
}

/// Lista de textos como array JS.
pub(super) fn put_list(rt: &mut Runtime, cfg: ObjRef, name: &str, items: &[String]) {
    let vals = items.iter().map(|s| rt.str_value(s)).collect();
    let a = rt.alloc_array(vals);
    let k = super::key(rt, name);
    rt.define_data(cfg, k, Value::Object(a), DEFAULT_ATTRS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letras_do_padrao() {
        assert_eq!(
            pattern_fields("d 'de' MMM 'de' y, HH:mm"),
            [('d', 1), ('M', 3), ('y', 1), ('H', 2), ('m', 2)]
        );
    }

    #[test]
    fn junta_extensao() {
        assert_eq!(with_keyword("de-DE", "nu", "latn"), "de-DE-u-nu-latn");
        assert_eq!(
            with_keyword("ar-EG-u-ca-islamic-nu-arab", "nu", "latn"),
            "ar-EG-u-nu-latn-ca-islamic"
        );
    }

    #[test]
    fn esqueleto_das_opcoes() {
        let vals = [
            ("weekday", Some("short".to_string())),
            ("year", Some("numeric".into())),
            ("month", Some("long".into())),
            ("day", Some("2-digit".into())),
            ("hour", Some("numeric".into())),
            ("minute", None),
        ];
        let w = DateWant {
            vals: &vals,
            frac: None,
            tz_name: Some("short"),
            date_style: None,
            time_style: None,
            hour12: None,
            hour_cycle: None,
        };
        assert_eq!(date_skeleton(&w, None), "EEEyMMMMddjz");
        assert_eq!(date_skeleton(&w, Some('K')), "EEEyMMMMddhz");
    }
}
