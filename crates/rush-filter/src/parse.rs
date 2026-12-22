//! Leitor da sintaxe das listas.

use std::borrow::Cow;

use crate::cosmetic::{CosRule, CosmeticsBuilder};
use crate::net::{flag, types, Kind, NetBuilder, NetRule};

/// Cabeçalho de uma lista (`! Title:`, `! Expires:`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListInfo {
    pub title: Option<String>,
    /// Horas até a próxima atualização, se a lista diz.
    pub expires_hours: Option<u32>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    /// Parece mesmo uma lista de filtros (e não uma página HTML de erro).
    pub valid: bool,
}

/// Lê o cabeçalho de `text`.
pub fn list_info(text: &str) -> ListInfo {
    let mut info = ListInfo::default();
    let start = text.trim_start_matches('\u{feff}').trim_start();
    info.valid = !start.is_empty() && !start.starts_with('<') && !text.contains('\0');
    for line in start.lines().take(60) {
        let Some((k, v)) = line.trim_start_matches(['!', '#', ' ']).split_once(':') else {
            continue;
        };
        if !line.starts_with(['!', '#']) {
            continue;
        }
        let v: String = v.trim().chars().take(200).collect();
        match k.trim().to_ascii_lowercase().as_str() {
            "title" => info.title = Some(v),
            "homepage" => info.homepage = Some(v),
            "licence" | "license" => info.license = Some(v),
            "expires" => {
                let n: u32 = v
                    .split(|c: char| !c.is_ascii_digit())
                    .find(|s| !s.is_empty())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let h = if v.contains("hour") {
                    n
                } else {
                    n.saturating_mul(24)
                };
                if h > 0 {
                    info.expires_hours = Some(h);
                }
            }
            _ => {}
        }
    }
    info
}

/// Condições de `!#if`: como o uBlock num Chromium de mesa.
fn condition(expr: &str) -> bool {
    let e = expr.trim();
    if let Some((a, b)) = e.split_once("||") {
        return condition(a) || condition(b);
    }
    if let Some((a, b)) = e.split_once("&&") {
        return condition(a) && condition(b);
    }
    if let Some(r) = e.strip_prefix('!') {
        return !condition(r);
    }
    let e = e.trim_matches(['(', ')', ' ']);
    matches!(
        e,
        "ext_ublock" | "env_chromium" | "cap_user_stylesheet" | "true"
    )
}

/// Lê uma lista inteira para os construtores.
pub fn parse_list(
    text: &str,
    net: &mut NetBuilder,
    cos: &mut CosmeticsBuilder,
    skipped: &mut usize,
) -> Vec<String> {
    let mut includes = Vec::new();
    // Blocos `!#if` abertos: se o ramo atual vale.
    let mut ifs: Vec<bool> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(d) = line.strip_prefix("!#") {
            if let Some(e) = d.strip_prefix("if ") {
                ifs.push(condition(e));
            } else if d.starts_with("else") {
                if let Some(l) = ifs.last_mut() {
                    *l = !*l;
                }
            } else if d.starts_with("endif") {
                ifs.pop();
            } else if let Some(p) = d.strip_prefix("include ") {
                if ifs.iter().all(|b| *b) && includes.len() < 32 {
                    includes.push(p.trim().to_string());
                }
            }
            continue;
        }
        if line.is_empty() || line.starts_with('!') || ifs.contains(&false) {
            continue;
        }
        if !parse_line(line, net, cos) {
            *skipped += 1;
        }
    }
    includes
}

fn parse_line(line: &str, net: &mut NetBuilder, cos: &mut CosmeticsBuilder) -> bool {
    if line.starts_with('[') && line.ends_with(']') {
        return true; // [Adblock Plus 2.0]
    }
    if let Some((at, sep)) = cosmetic_separator(line) {
        return cosmetic(line, at, sep, cos);
    }
    if line.starts_with('#') {
        return true; // comentário de arquivo hosts
    }
    network(line, net)
}

/// Onde começa o separador de uma regra cosmética (`##`, `#@#`, `#?#`...).
fn cosmetic_separator(line: &str) -> Option<(usize, &'static str)> {
    let mut from = 0;
    while let Some(i) = line[from..].find('#').map(|i| i + from) {
        let rest = &line[i..];
        for s in ["##", "#@#", "#?#", "#@?#", "#$#", "#@$#", "#%#", "#@%#"] {
            if rest.starts_with(s) {
                // Os domínios antes não têm espaço, `/` nem `$`... numa regra
                // de rede com `##` na URL.
                let dom = &line[..i];
                let ok = !dom.contains(['/', '$', ' ', '|', '^']) || dom.starts_with("/^");
                // `# comentário` de hosts não chega aqui (`##` só).
                return ok.then_some((i, s));
            }
        }
        from = i + 1;
    }
    None
}

fn domain_ok(d: &str) -> bool {
    !d.is_empty()
        && d.len() < 256
        && d.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'.' | b'-' | b'_' | b'*' | b':' | b'[' | b']')
                || b >= 0x80
        })
}

/// Domínio de uma opção/cosmética: minúsculas exigidas; Unicode vira o que
/// a URL teria só se já vier em punycode (como as listas fazem).
fn split_domains(s: &str, sep: char) -> Option<Vec<(&str, bool)>> {
    let mut out = Vec::new();
    for d in s.split(sep) {
        let d = d.trim();
        if d.is_empty() {
            continue;
        }
        let (d, neg) = d.strip_prefix('~').map_or((d, false), |r| (r, true));
        // Regex de domínio (`/.../`): fora. `*` puro vale em todo lugar.
        if d == "*" {
            continue;
        }
        if !domain_ok(d) || (d.contains('*') && !(d.ends_with(".*") && d.matches('*').count() == 1))
        {
            return None;
        }
        out.push((d, neg));
    }
    Some(out)
}

// -------------------------------------------------------------- cosméticas

/// Procedurais e afins, que não são CSS.
const PROCEDURAL: &[&str] = &[
    ":has-text(",
    ":contains(",
    ":-abp-contains(",
    ":-abp-properties(",
    ":matches-css",
    ":matches-attr(",
    ":matches-path(",
    ":matches-media(",
    ":matches-prop(",
    ":min-text-length(",
    ":others(",
    ":upward(",
    ":nth-ancestor(",
    ":watch-attr(",
    ":xpath(",
    ":remove-attr(",
    ":remove-class(",
    ":if(",
    ":if-not(",
    ":shadow(",
];

fn cosmetic(line: &str, at: usize, sep: &str, cos: &mut CosmeticsBuilder) -> bool {
    let exception = sep.contains('@');
    if sep.contains(['$', '%']) {
        return false; // trechos de JS e CSS do AdGuard/ABP
    }
    let body = line[at + sep.len()..].trim();
    if body.is_empty() || body.starts_with(['^', '+']) {
        return false; // filtros de HTML e scriptlets
    }
    let lower;
    let doms = &line[..at];
    let doms = if doms.bytes().any(|b| b.is_ascii_uppercase()) {
        lower = doms.to_ascii_lowercase();
        lower.as_str()
    } else {
        doms
    };
    let Some(domains) = split_domains(doms, ',') else {
        return false;
    };
    // Só citar domínios inválidos não pode virar regra genérica.
    if domains.is_empty() && !doms.trim().is_empty() && doms.trim() != "*" {
        return false;
    }
    if PROCEDURAL.iter().any(|p| body.contains(p)) {
        return false;
    }
    let has;
    let body = if body.contains(":-abp-has(") {
        has = body.replace(":-abp-has(", ":has(");
        has.as_str()
    } else {
        body
    };
    let (selector, style) = match body.find(":style(") {
        Some(i) if body.ends_with(')') => (&body[..i], Some(body[i + 7..body.len() - 1].trim())),
        Some(_) => return false,
        None => (body.strip_suffix(":remove()").unwrap_or(body), None),
    };
    let selector = selector.trim();
    if selector.is_empty() || !balanced(selector) {
        return false;
    }
    // A lista não pode sair da própria regra nem pedir nada à rede.
    if let Some(s) = style {
        let l = s.to_ascii_lowercase();
        if s.is_empty()
            || !balanced(s)
            || ["url(", "image-set(", "expression(", "\\", "@", "//"]
                .iter()
                .any(|x| l.contains(x))
        {
            return false;
        }
    }
    cos.add(&CosRule {
        domains,
        selector,
        style,
        exception,
    })
}

/// Sem chaves e com parênteses, colchetes e aspas fechados.
fn balanced(s: &str) -> bool {
    let mut stack = Vec::new();
    let mut quote = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (_, '\\') => {
                if chars.next().is_none() {
                    return false;
                }
            }
            (Some(q), c) if c == q => quote = None,
            (Some(_), '\n') => return false,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => stack.push(')'),
            (None, '[') => stack.push(']'),
            (None, ')' | ']') => {
                if stack.pop() != Some(c) {
                    return false;
                }
            }
            (None, '{' | '}' | ';' | '<') if c != ';' => return false,
            _ => {}
        }
    }
    let comment = s.contains("/*");
    quote.is_none() && stack.is_empty() && !comment
}

// -------------------------------------------------------------------- rede

fn network(line: &str, net: &mut NetBuilder) -> bool {
    let (body, except) = line.strip_prefix("@@").map_or((line, false), |r| (r, true));
    // Linha de arquivo hosts: `0.0.0.0 dominio`.
    if let Some((ip, rest)) = body.split_once([' ', '\t']) {
        if matches!(ip, "0.0.0.0" | "127.0.0.1" | "::" | "::1") {
            let host = rest.split('#').next().unwrap_or("").trim();
            if host == "localhost" || !host.contains('.') || host == ip {
                return true;
            }
            return add_host(host, net);
        }
        if !body.starts_with('/') {
            return false; // espaço numa regra: não é uma regra
        }
    }
    // As opções começam no último `$` que não é parte de uma regex.
    let (pattern, opts) = split_options(body);
    if opts.is_none() && plain_host(pattern) && !except {
        return add_host(pattern, net);
    }
    let mut r = NetRule {
        pattern: Cow::Borrowed(""),
        flags: if except { flag::EXCEPT } else { 0 },
        important: false,
        types: 0,
        domains: Vec::new(),
        deny: Vec::new(),
    };
    let mut bad = false;
    let lower_opts = opts.map(str::to_ascii_lowercase);
    if let Some(o) = &lower_opts {
        match options(o, &mut r) {
            Some(b) => bad = b,
            None => return false,
        }
    }
    if r.types == 0 {
        r.types = types::RESOURCES;
    }
    // Só as exceções falam da página inteira.
    if !except {
        r.types &= !types::PAGE;
        if r.types == 0 {
            return false;
        }
    }
    if pattern.len() > 2 && pattern.starts_with('/') && pattern.ends_with('/') {
        r.flags |= flag::REGEX;
        r.pattern = Cow::Borrowed(&pattern[1..pattern.len() - 1]);
        if crate::regex::Regex::new(&r.pattern, false).is_none() {
            return false;
        }
    } else {
        let mut p = pattern;
        if let Some(x) = p.strip_prefix("||") {
            p = x;
            r.flags |= flag::HOST;
        } else if let Some(x) = p.strip_prefix('|') {
            p = x;
            r.flags |= flag::START;
        }
        if let Some(x) = p.strip_suffix('|') {
            p = x;
            r.flags |= flag::END;
        }
        // `*` nas pontas não muda nada (e solta a âncora do lado dele).
        while let Some(x) = p.strip_prefix('*') {
            p = x;
            r.flags &= !(flag::HOST | flag::START);
        }
        while let Some(x) = p.strip_suffix('*') {
            p = x;
            r.flags &= !flag::END;
        }
        // Um padrão vazio sem domínio nem tipo bloquearia a web inteira.
        if p.is_empty() && !except && r.domains.iter().all(|(_, n)| *n) && r.deny.is_empty() {
            return false;
        }
        if p.contains("**") || !p.is_ascii() {
            return false;
        }
        // Âncora de host sem fim (`||exemplo.com`): casa também
        // `exemplo.com.br`, como manda a sintaxe.
        r.pattern = if r.flags & flag::CASE != 0 {
            Cow::Borrowed(p)
        } else if p.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(p.to_ascii_lowercase())
        } else {
            Cow::Borrowed(p)
        };
    }
    if bad {
        net.cancel(&r);
        true
    } else {
        net.add(&r)
    }
}

/// `exemplo.com` sozinho na linha: um host.
fn plain_host(s: &str) -> bool {
    s.contains('.')
        && !s.starts_with('.')
        && !s.ends_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        && s.rsplit('.')
            .next()
            .is_some_and(|t| t.len() > 1 && t.bytes().all(|b| b.is_ascii_alphabetic()))
        && !matches!(
            s.rsplit('.').next(),
            Some("js" | "gif" | "png" | "jpg" | "php" | "html" | "css" | "swf")
        )
}

fn add_host(host: &str, net: &mut NetBuilder) -> bool {
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return false;
    }
    net.add(&NetRule {
        pattern: Cow::Owned(format!("{}^", host.to_ascii_lowercase())),
        flags: flag::HOST,
        important: false,
        types: types::RESOURCES,
        domains: Vec::new(),
        deny: Vec::new(),
    })
}

fn split_options(s: &str) -> (&str, Option<&str>) {
    let from = if s.starts_with('/') {
        // Regex: as opções vêm depois de `/$`.
        match s.rfind("/$") {
            Some(i) if i > 0 => return (&s[..=i], Some(&s[i + 2..])),
            _ if s.len() > 1 && s.ends_with('/') => return (s, None),
            _ => s.rfind('$'),
        }
    } else {
        s.rfind('$')
    };
    match from {
        Some(i)
            if s[i + 1..]
                .starts_with(|c: char| c.is_ascii_alphanumeric() || matches!(c, '~' | '_')) =>
        {
            (&s[..i], Some(&s[i + 1..]))
        }
        _ => (s, None),
    }
}

/// Lê as opções em `r`. `Some(true)` é `badfilter`; `None`, uma opção que
/// o motor não entende (a regra inteira é ignorada).
fn options<'a>(opts: &'a str, r: &mut NetRule<'a>) -> Option<bool> {
    let mut bad = false;
    let mut neg_types = 0u32;
    for o in opts.split(',') {
        let o = o.trim();
        if o.is_empty() || o.bytes().all(|b| b == b'_') {
            continue; // enchimento do uBlock
        }
        let (name, value) = o.split_once('=').map_or((o, None), |(n, v)| (n, Some(v)));
        let (name, neg) = name.strip_prefix('~').map_or((name, false), |n| (n, true));
        let t = |k: Kind| types::of(k);
        let ty = match name {
            "script" => t(Kind::Script),
            "image" | "background" => t(Kind::Image),
            "stylesheet" | "css" => t(Kind::Style),
            "font" => t(Kind::Font),
            "media" => t(Kind::Media),
            "object" | "object-subrequest" => t(Kind::Object),
            "xmlhttprequest" | "xhr" => t(Kind::Xhr),
            "subdocument" | "frame" => t(Kind::Frame),
            "websocket" => t(Kind::Websocket),
            "ping" | "beacon" => t(Kind::Ping),
            "other" => t(Kind::Other),
            "document" | "doc" => t(Kind::Document),
            "popup" | "popunder" => t(Kind::Popup),
            "all" => types::ALL,
            "elemhide" | "ehide" => types::ELEMHIDE,
            "generichide" | "ghide" => types::GENERICHIDE,
            "specifichide" | "shide" => types::SPECIFICHIDE,
            "genericblock" => types::GENERICBLOCK,
            _ => 0,
        };
        if ty != 0 {
            if value.is_some() {
                return None;
            }
            if neg {
                neg_types |= ty;
            } else {
                r.types |= ty;
            }
            continue;
        }
        match (name, value) {
            ("third-party" | "3p", None) => r.flags |= if neg { flag::FIRST } else { flag::THIRD },
            ("first-party" | "1p", None) => r.flags |= if neg { flag::THIRD } else { flag::FIRST },
            ("strict3p", None) => r.flags |= flag::THIRD,
            ("strict1p", None) => r.flags |= flag::FIRST,
            ("match-case", None) => r.flags |= flag::CASE,
            ("important", None) => r.important = true,
            ("badfilter", None) => bad = true,
            ("domain" | "from", Some(v)) => {
                let d = split_domains(v, '|')?;
                if d.is_empty() {
                    return None;
                }
                r.domains.extend(d);
            }
            ("denyallow", Some(v)) => {
                for (d, neg) in split_domains(v, '|')? {
                    if neg {
                        return None;
                    }
                    r.deny.push(d);
                }
            }
            // Bloqueia sem o recurso substituto.
            ("redirect" | "rewrite", Some(_)) => {}
            ("empty" | "mp4", None) => {}
            _ => return None,
        }
    }
    if neg_types != 0 && r.types == 0 {
        r.types = types::RESOURCES & !neg_types;
        if r.types == 0 {
            return None;
        }
    }
    Some(bad)
}
