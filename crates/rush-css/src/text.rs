//! Operações sobre o texto de uma folha, antes da análise: `@import` e
//! `url()` relativas.
//!
//! Uma folha importada vale como se o texto dela estivesse no lugar do
//! `@import`, dentro das condições (`layer`, `supports()`, mídia).

/// Um `@import` do começo de uma folha.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    pub url: String,
    /// `@layer a, b;` entre este `@import` e o anterior: fixam a ordem das
    /// camadas antes do que é importado.
    before: String,
    /// Abre e fecha as condições.
    open: String,
    close: String,
}

impl Import {
    /// O texto importado, com as condições em volta.
    pub fn wrap(&self, css: &str) -> String {
        let mut out = String::with_capacity(self.before.len() + css.len() + 64);
        out.push_str(&self.before);
        out.push_str(&self.open);
        balance(css, &mut out);
        out.push('\n');
        out.push_str(&self.close);
        out.push('\n');
        out
    }
}

fn is_name(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'\\') || c >= 0x80
}

/// Fim (depois) do comentário que começa em `i`, se há um.
fn comment(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i) != Some(&b'/') || b.get(i + 1) != Some(&b'*') {
        return None;
    }
    let end = b[i + 2..].windows(2).position(|w| w == b"*/");
    Some(end.map_or(b.len(), |e| i + 2 + e + 2))
}

/// Fim (depois da aspa) do texto entre aspas que começa em `i`. Uma quebra
/// de linha também encerra.
fn string(b: &[u8], i: usize) -> usize {
    let q = b[i];
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 1,
            b'\n' => return j,
            c if c == q => return j + 1,
            _ => {}
        }
        j += 1;
    }
    b.len()
}

fn skip_space(b: &[u8], mut i: usize) -> usize {
    loop {
        if let Some(e) = comment(b, i) {
            i = e;
        } else if b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        } else {
            return i;
        }
    }
}

/// Conteúdo de um texto CSS (sem as aspas), com os escapes resolvidos.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut n = 0u32;
        let mut digits = 0;
        while let Some(d) = it.peek().and_then(|c| c.to_digit(16)) {
            if digits == 6 {
                break;
            }
            n = n * 16 + d;
            digits += 1;
            it.next();
        }
        if digits > 0 {
            if it.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                it.next();
            }
            out.push(
                char::from_u32(n)
                    .filter(|&c| c != '\0')
                    .unwrap_or('\u{fffd}'),
            );
        } else if let Some(c) = it.next().filter(|&c| c != '\n') {
            out.push(c);
        }
    }
    out
}

/// A `url(` que começa em `i`: endereço e fim (depois do parêntese).
fn url_at(css: &str, i: usize) -> Option<(String, usize)> {
    let b = css.as_bytes();
    if !b.get(i..i + 4)?.eq_ignore_ascii_case(b"url(") {
        return None;
    }
    let mut j = i + 4;
    while b.get(j).is_some_and(u8::is_ascii_whitespace) {
        j += 1;
    }
    let (from, to) = match b.get(j)? {
        b'"' | b'\'' => {
            let e = string(b, j);
            let r = (j + 1, e.saturating_sub(1).max(j + 1));
            j = e;
            r
        }
        _ => {
            let s = j;
            while j < b.len() && b[j] != b')' && !b[j].is_ascii_whitespace() {
                if b[j] != b'\\' {
                    j += 1;
                    continue;
                }
                let d = j + 1;
                let hex = b[d.min(b.len())..].iter().take(6);
                let n = hex.take_while(|c| c.is_ascii_hexdigit()).count();
                j = d + n.max(1);
                // O espaço que encerra um escape numérico faz parte dele.
                if n > 0 && b.get(j).is_some_and(u8::is_ascii_whitespace) {
                    j += 1;
                }
            }
            let e = j.min(b.len());
            (s, e)
        }
    };
    while b.get(j).is_some_and(u8::is_ascii_whitespace) {
        j += 1;
    }
    (b.get(j) == Some(&b')')).then(|| (unescape(css.get(from..to).unwrap_or("")), j + 1))
}

/// Posição do primeiro `;` ou `{` fora de textos e parênteses.
fn statement_end(b: &[u8], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < b.len() {
        if let Some(e) = comment(b, i) {
            i = e;
            continue;
        }
        match b[i] {
            b'"' | b'\'' => {
                i = string(b, i);
                continue;
            }
            b'\\' => i += 1,
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b';' | b'{' if depth == 0 => return i,
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Fim (depois) do parêntese que abre em `i`.
fn paren_end(b: &[u8], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' => {
                i = string(b, i);
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    b.len()
}

/// Os `@import` válidos de uma folha: só os do começo, antes de qualquer
/// regra que não seja `@charset` ou `@layer nome;`.
pub fn imports(css: &str) -> Vec<Import> {
    let b = css.as_bytes();
    let mut out = Vec::new();
    let mut before = String::new();
    let mut i = 0;
    loop {
        i = skip_space(b, i);
        let rest = &b[i..];
        if rest.starts_with(b"<!--") || rest.starts_with(b"-->") {
            i += if rest[0] == b'<' { 4 } else { 3 };
            continue;
        }
        if rest.first() == Some(&b';') {
            i += 1;
            continue;
        }
        if rest.first() != Some(&b'@') {
            return out;
        }
        let name_end = (i + 1..b.len())
            .find(|&j| !is_name(b[j]))
            .unwrap_or(b.len());
        let name = css[i + 1..name_end].to_ascii_lowercase();
        let end = statement_end(b, name_end);
        if b.get(end) == Some(&b'{') {
            return out;
        }
        match name.as_str() {
            "charset" => {}
            "layer" => {
                before.push_str(&css[i..end]);
                before.push_str(";\n");
            }
            "import" => out.extend(import(css, name_end, end, &mut before)),
            _ => return out,
        }
        i = (end + 1).min(b.len());
    }
}

/// O `@import` cujo prelúdio é `css[from..end]`.
fn import(css: &str, from: usize, end: usize, before: &mut String) -> Option<Import> {
    let b = &css.as_bytes()[..end];
    let mut i = skip_space(b, from);
    let url = match b.get(i)? {
        b'"' | b'\'' => {
            let e = string(b, i);
            let u = unescape(css.get(i + 1..e.saturating_sub(1)).unwrap_or(""));
            i = e;
            u
        }
        _ => {
            let (u, e) = url_at(&css[..end], i)?;
            i = e;
            u
        }
    };
    let (mut layer, mut supports) = (None, None);
    loop {
        i = skip_space(b, i);
        let e = (i..end).find(|&j| !is_name(b[j])).unwrap_or(end);
        let word = css[i..e].to_ascii_lowercase();
        let call = b.get(e) == Some(&b'(');
        let args = |e: usize| {
            let close = paren_end(b, e);
            (
                css[e + 1..close.saturating_sub(1).max(e + 1)].to_string(),
                close,
            )
        };
        match word.as_str() {
            "layer" if layer.is_none() && supports.is_none() => {
                if call {
                    let (a, c) = args(e);
                    layer = Some(a);
                    i = c;
                } else {
                    layer = Some(String::new());
                    i = e;
                }
            }
            "supports" if supports.is_none() && call => {
                let (a, c) = args(e);
                supports = Some(a);
                i = c;
            }
            _ => break,
        }
    }
    let (mut open, mut close) = (String::new(), String::new());
    let mut add = |s: String| {
        open.push_str(&s);
        open.push_str(" {\n");
        close.push('}');
    };
    let media = css[i..end].trim();
    if !media.is_empty() {
        add(format!("@media {media}"));
    }
    if let Some(s) = supports {
        add(format!("@supports ({s})"));
    }
    if let Some(l) = layer {
        add(format!("@layer {}", l.trim()));
    }
    (!url.is_empty()).then(|| Import {
        url,
        before: std::mem::take(before),
        open,
        close,
    })
}

/// Copia `css` fechando o que ficou aberto e sem as chaves que sobram:
/// dentro de outra regra, elas mudariam o resto.
fn balance(css: &str, out: &mut String) {
    let b = css.as_bytes();
    let mut open: Vec<u8> = Vec::new();
    let (mut i, mut start) = (0, 0);
    while i < b.len() {
        if let Some(e) = comment(b, i) {
            if !b[i..e].ends_with(b"*/") || e - i < 4 {
                // Comentário sem fim: vai até o fim da folha.
                out.push_str(&css[start..i]);
                start = b.len();
            }
            i = e;
            continue;
        }
        match b[i] {
            b'"' | b'\'' => {
                i = string(b, i);
                continue;
            }
            b'\\' => i += 1,
            b'{' => open.push(b'}'),
            b'(' => open.push(b')'),
            b'[' => open.push(b']'),
            c @ (b'}' | b')' | b']') => {
                if open.last() == Some(&c) {
                    open.pop();
                } else if c == b'}' {
                    match open.iter().rposition(|&o| o == b'}') {
                        Some(k) => open.truncate(k),
                        None => {
                            out.push_str(&css[start..i]);
                            start = i + 1;
                        }
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    out.push_str(css.get(start..).unwrap_or(""));
    if !open.is_empty() {
        out.push('\n');
        out.extend(open.iter().rev().map(|&c| c as char));
    }
}

/// A folha restrita ao atributo `media` de um `<link>` ou `<style>`.
pub fn with_media(css: &str, media: Option<&str>) -> String {
    let Some(m) = media.map(str::trim).filter(|m| !m.is_empty()) else {
        return css.to_string();
    };
    // O atributo é uma lista de media queries e nada mais.
    let m = m.replace(['{', '}', ';'], " ");
    let mut out = format!("@media {m} {{\n");
    balance(css, &mut out);
    out.push_str("\n}");
    out
}

/// Troca as `url()` relativas pelo que `resolve` devolver.
pub fn absolute_urls(css: &str, resolve: &dyn Fn(&str) -> Option<String>) -> String {
    let b = css.as_bytes();
    let mut out = String::with_capacity(css.len() + css.len() / 8);
    let (mut i, mut start) = (0, 0);
    while i < b.len() {
        if let Some(e) = comment(b, i) {
            i = e;
            continue;
        }
        match b[i] {
            b'"' | b'\'' => {
                i = string(b, i);
                continue;
            }
            b'\\' => i += 1,
            b'u' | b'U' if i == 0 || !is_name(b[i - 1]) => {
                if let Some((u, e)) = url_at(css, i) {
                    let fixed = u.is_empty() || u.starts_with('#') || u.starts_with("data:");
                    if let Some(abs) = (!fixed).then(|| resolve(&u)).flatten() {
                        out.push_str(&css[start..i]);
                        out.push_str("url(\"");
                        for c in abs.chars() {
                            match c {
                                '"' | '\\' => out.extend(['\\', c]),
                                '\n' => {}
                                _ => out.push(c),
                            }
                        }
                        out.push_str("\")");
                        start = e;
                    }
                    i = e;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out.push_str(&css[start.min(css.len())..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_carry_their_conditions() {
        let css = "/* a */ @charset \"utf-8\"; @layer base, theme;\n@import 'a.css';\
            @import url(b.css) layer(theme) supports(display: grid) screen and (min-width: 1px);\
            @IMPORT url( \"c;d.css\" ) layer; p{} @import 'tarde.css';";
        let v = imports(css);
        let urls: Vec<&str> = v.iter().map(|i| &*i.url).collect();
        assert_eq!(urls, ["a.css", "b.css", "c;d.css"]);
        assert_eq!(v[0].wrap("x{}"), "@layer base, theme;\nx{}\n\n");
        let s = crate::parse_stylesheet(&v[1].wrap("a{top:0} } b{top:1"));
        assert_eq!(s.rules.len(), 2, "{s:?}");
        assert_eq!(&*s.layers[0], "theme");
        assert!(s.rules.iter().all(|r| r.media.is_some() && r.layer == 1));
        assert!(imports("a{} @import 'x';").is_empty());
        assert!(imports("@media print{} @import 'x';").is_empty());
        assert!(imports("@import").is_empty());
        assert!(imports("@import 'x").len() <= 1);
        assert!(imports("@import url(x) supports(").len() <= 1);
    }

    #[test]
    fn urls_become_absolute() {
        let f = |u: &str| Some(format!("https://e.x/{u}"));
        let got = absolute_urls(
            "a{background:url(a.png) , URL( 'b (1).png' );content:\"url(não)\"}/*url(c)*/\
             b{mask:url(#m) url(data:x) url();--curl(x):1;src:url(d\\29 .woff2)}é",
            &f,
        );
        assert_eq!(
            got,
            "a{background:url(\"https://e.x/a.png\") , url(\"https://e.x/b (1).png\");\
             content:\"url(não)\"}/*url(c)*/b{mask:url(#m) url(data:x) url();--curl(x):1;\
             src:url(\"https://e.x/d).woff2\")}é"
        );
        assert_eq!(absolute_urls("a{b:url(x", &f), "a{b:url(x");
        assert_eq!(absolute_urls("url('", &f), "url('");
    }
}
