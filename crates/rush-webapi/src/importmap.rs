//! `<script type="importmap">`: especificadores nus (`import "react"`) e
//! remapeamentos por prefixo, como no HTML (resolução de especificadores
//! de módulo, com `imports` e `scopes`).
//!
//! Vários mapas se somam na ordem do documento; uma chave que já existe
//! não é sobrescrita (regra de "merge" do HTML).

use crate::url::{self, Url};

/// Destino de uma entrada: `None` é uma entrada inválida, que bloqueia o
/// especificador (o HTML lança TypeError nesse caso).
type Entry = (String, Option<String>);

#[derive(Default)]
pub(crate) struct ImportMap {
    imports: Vec<Entry>,
    /// (prefixo do escopo, entradas), do prefixo mais longo ao mais curto.
    scopes: Vec<(String, Vec<Entry>)>,
}

impl ImportMap {
    /// Junta o mapa em JSON `text`, com URLs relativas a `base`.
    pub fn add(&mut self, text: &str, base: &str) -> Result<(), String> {
        let json = Json::parse(text).ok_or("Failed to parse import map: invalid JSON")?;
        let Json::Obj(top) = json else {
            return Err("Failed to parse import map: top-level value must be a JSON object".into());
        };
        for (k, v) in &top {
            match (k.as_str(), v) {
                ("imports", Json::Obj(m)) => {
                    let add = entries(m, base);
                    merge(&mut self.imports, add);
                }
                ("scopes", Json::Obj(scopes)) => {
                    for (prefix, m) in scopes {
                        let Json::Obj(m) = m else { continue };
                        let Some(prefix) = url::resolve(base, prefix) else {
                            continue;
                        };
                        let add = entries(m, base);
                        match self.scopes.iter_mut().find(|(p, _)| *p == prefix) {
                            Some((_, list)) => merge(list, add),
                            None => self.scopes.push((prefix, add)),
                        }
                    }
                    self.scopes.sort_by(|a, b| b.0.cmp(&a.0));
                }
                ("imports" | "scopes", _) => {
                    return Err(format!(
                        "Failed to parse import map: \"{k}\" must be a JSON object"
                    ));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// URL de `spec` importado por `referrer`.
    pub fn resolve(&self, spec: &str, referrer: &str) -> Result<String, String> {
        let as_url = url_like(spec, referrer);
        let normalized = as_url.as_deref().unwrap_or(spec);
        for (prefix, list) in &self.scopes {
            if *prefix == referrer
                || (prefix.ends_with('/') && referrer.starts_with(prefix.as_str()))
            {
                if let Some(r) = matches(normalized, as_url.is_some(), list) {
                    return r;
                }
            }
        }
        if let Some(r) = matches(normalized, as_url.is_some(), &self.imports) {
            return r;
        }
        as_url.ok_or_else(|| {
            format!(
                "Failed to resolve module specifier \"{spec}\". Relative references must start with either \"/\", \"./\", or \"../\"."
            )
        })
    }
}

/// Junta `add` em `list` sem sobrescrever chaves; mantém a ordem
/// decrescente (prefixos mais longos primeiro).
fn merge(list: &mut Vec<Entry>, add: Vec<Entry>) {
    for e in add {
        if !list.iter().any(|(k, _)| *k == e.0) {
            list.push(e);
        }
    }
    list.sort_by(|a, b| b.0.cmp(&a.0));
}

/// Entradas de um mapa `{ especificador: url }` já normalizadas.
fn entries(m: &[(String, Json)], base: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    for (k, v) in m {
        if k.is_empty() {
            continue;
        }
        let key = url_like(k, base).unwrap_or_else(|| k.clone());
        let target = match v {
            Json::Str(s) => url_like(s, base),
            _ => None,
        };
        // `"pkg/": "./x"` sem a barra final no destino é inválido.
        let target = target.filter(|t| !key.ends_with('/') || t.ends_with('/'));
        out.push((key, target));
    }
    out
}

/// Especificador com cara de URL: relativo (`/`, `./`, `../`) resolvido
/// contra `base`, ou absoluto. `None` para nus (`react`).
fn url_like(spec: &str, base: &str) -> Option<String> {
    if spec.starts_with('/') || spec.starts_with("./") || spec.starts_with("../") {
        return url::resolve(base, spec);
    }
    Url::parse(spec).map(|u| u.href())
}

/// Procura `normalized` nas entradas: igual, ou o prefixo mais longo
/// terminado em `/`.
fn matches(normalized: &str, is_url: bool, list: &[Entry]) -> Option<Result<String, String>> {
    let blocked = |k: &str| Err(format!("Import map entry for \"{k}\" is invalid"));
    for (k, v) in list {
        if k == normalized {
            return Some(v.clone().map_or_else(|| blocked(k), Ok));
        }
    }
    for (k, v) in list {
        if !k.ends_with('/') || !normalized.starts_with(k.as_str()) {
            continue;
        }
        // URLs só casam por prefixo quando o esquema é especial (http...).
        if is_url && !Url::parse(normalized).is_some_and(|u| url::is_special(&u.scheme)) {
            continue;
        }
        let Some(base) = v else {
            return Some(blocked(k));
        };
        let rest = &normalized[k.len()..];
        let r = url::resolve(base, &format!("./{rest}"))
            .filter(|u| u.starts_with(base.as_str()))
            .ok_or_else(|| format!("Import map entry for \"{k}\" backtracks above its prefix"));
        return Some(r);
    }
    None
}

/// JSON só com o que o import map usa: objetos e strings (o resto é
/// aceito e ignorado).
enum Json {
    Obj(Vec<(String, Json)>),
    Str(String),
    Other,
}

impl Json {
    fn parse(text: &str) -> Option<Json> {
        let b = text.as_bytes();
        let mut i = 0;
        let v = value(b, &mut i, 0)?;
        ws(b, &mut i);
        (i == b.len()).then_some(v)
    }
}

fn ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
        *i += 1;
    }
}

fn value(b: &[u8], i: &mut usize, depth: u32) -> Option<Json> {
    if depth > 64 {
        return None;
    }
    ws(b, i);
    match *b.get(*i)? {
        b'{' => {
            *i += 1;
            let mut out = Vec::new();
            ws(b, i);
            if b.get(*i) == Some(&b'}') {
                *i += 1;
                return Some(Json::Obj(out));
            }
            loop {
                ws(b, i);
                let k = string(b, i)?;
                ws(b, i);
                if b.get(*i) != Some(&b':') {
                    return None;
                }
                *i += 1;
                let v = value(b, i, depth + 1)?;
                out.push((k, v));
                ws(b, i);
                match b.get(*i)? {
                    b',' => *i += 1,
                    b'}' => {
                        *i += 1;
                        return Some(Json::Obj(out));
                    }
                    _ => return None,
                }
            }
        }
        b'[' => {
            *i += 1;
            ws(b, i);
            if b.get(*i) == Some(&b']') {
                *i += 1;
                return Some(Json::Other);
            }
            loop {
                value(b, i, depth + 1)?;
                ws(b, i);
                match b.get(*i)? {
                    b',' => *i += 1,
                    b']' => {
                        *i += 1;
                        return Some(Json::Other);
                    }
                    _ => return None,
                }
            }
        }
        b'"' => string(b, i).map(Json::Str),
        _ => {
            // Número, true, false, null.
            let start = *i;
            while *i < b.len()
                && (b[*i].is_ascii_alphanumeric() || matches!(b[*i], b'-' | b'+' | b'.'))
            {
                *i += 1;
            }
            (*i > start).then_some(Json::Other)
        }
    }
}

fn string(b: &[u8], i: &mut usize) -> Option<String> {
    if b.get(*i) != Some(&b'"') {
        return None;
    }
    *i += 1;
    let mut units: Vec<u16> = Vec::new();
    let mut out = String::new();
    let flush = |units: &mut Vec<u16>, out: &mut String| {
        if !units.is_empty() {
            out.push_str(&String::from_utf16_lossy(units));
            units.clear();
        }
    };
    loop {
        let c = *b.get(*i)?;
        match c {
            b'"' => {
                *i += 1;
                flush(&mut units, &mut out);
                return Some(out);
            }
            b'\\' => {
                *i += 1;
                let e = *b.get(*i)?;
                *i += 1;
                let ch = match e {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{8}',
                    b'f' => '\u{c}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    b'u' => {
                        let hex = std::str::from_utf8(b.get(*i..*i + 4)?).ok()?;
                        units.push(u16::from_str_radix(hex, 16).ok()?);
                        *i += 4;
                        continue;
                    }
                    _ => return None,
                };
                flush(&mut units, &mut out);
                out.push(ch);
            }
            c if c < 0x20 => return None,
            _ => {
                flush(&mut units, &mut out);
                // Copia um caractere UTF-8 inteiro.
                let len = match c {
                    0..=0x7f => 1,
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    _ => 4,
                };
                out.push_str(std::str::from_utf8(b.get(*i..*i + len)?).ok()?);
                *i += len;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://ex.com/app/index.html";

    fn map(json: &str) -> ImportMap {
        let mut m = ImportMap::default();
        m.add(json, BASE).unwrap();
        m
    }

    #[test]
    fn bare_and_prefix_specifiers() {
        let m = map(r#"{"imports": {
            "react": "/vendor/react.js",
            "react-dom/": "https://cdn.ex/react-dom/",
            "lodash/": "./lib/lodash/",
            "./old.js": "./new.js"
        }}"#);
        let r = |s: &str| m.resolve(s, "https://ex.com/app/main.js");
        assert_eq!(r("react").unwrap(), "https://ex.com/vendor/react.js");
        assert_eq!(
            r("react-dom/client").unwrap(),
            "https://cdn.ex/react-dom/client"
        );
        assert_eq!(
            r("lodash/fp/map.js").unwrap(),
            "https://ex.com/app/lib/lodash/fp/map.js"
        );
        assert_eq!(r("./old.js").unwrap(), "https://ex.com/app/new.js");
        assert_eq!(r("./other.js").unwrap(), "https://ex.com/app/other.js");
        assert!(r("vue")
            .unwrap_err()
            .contains("Failed to resolve module specifier \"vue\""));
    }

    #[test]
    fn scopes_win_for_their_referrers() {
        let m = map(r#"{
            "imports": {"x": "/x-v1.js"},
            "scopes": {"/legacy/": {"x": "/x-v0.js"}}
        }"#);
        assert_eq!(
            m.resolve("x", "https://ex.com/main.js").unwrap(),
            "https://ex.com/x-v1.js"
        );
        assert_eq!(
            m.resolve("x", "https://ex.com/legacy/a.js").unwrap(),
            "https://ex.com/x-v0.js"
        );
    }

    #[test]
    fn invalid_entries_block_and_maps_merge() {
        let mut m = map(r#"{"imports": {"a": "not-a-url", "pkg/": "/pkg"}}"#);
        assert!(m.resolve("a", BASE).is_err());
        assert!(m.resolve("pkg/x.js", BASE).is_err());
        // O segundo mapa não sobrescreve "a", mas acrescenta "b".
        m.add(r#"{"imports": {"a": "/a.js", "b": "/b.js"}}"#, BASE)
            .unwrap();
        assert!(m.resolve("a", BASE).is_err());
        assert_eq!(m.resolve("b", BASE).unwrap(), "https://ex.com/b.js");
        assert!(ImportMap::default().add("[1]", BASE).is_err());
        assert!(ImportMap::default().add("{bad", BASE).is_err());
    }
}
