//! `view-source:`: o código que o servidor mandou, numerado e colorido.
//!
//! Vira uma página parada: o texto da outra entra todo escapado, e nela não
//! há script. Só a pessoa abre (`Ctrl+U`, menu, endereço digitado): um link
//! ou script de página não chega aqui (`navigable` recusa o esquema).

use rush_engine::Resource;

pub const SCHEME: &str = "view-source:";
/// Acima disto o texto sai sem cores (e, bem acima, cortado).
const MAX_COLOR: usize = 1_500_000;
const MAX_TEXT: usize = 6_000_000;

/// O endereço cujo código se quer ver, se for um que se pode mostrar.
pub fn target(url: &str) -> Option<&str> {
    let head = url.get(..SCHEME.len())?;
    let t = url.get(SCHEME.len()..)?.trim();
    let l = t.to_ascii_lowercase();
    let ok = l.starts_with("https://") || l.starts_with("http://") || l.starts_with("file:");
    (head.eq_ignore_ascii_case(SCHEME) && ok).then_some(t)
}

/// Pode ver o código desta página?
pub fn available(url: &str) -> bool {
    target(&format!("{SCHEME}{url}")).is_some()
}

/// A página que mostra o código de `r`.
pub fn page(r: &Resource) -> Resource {
    let mime = r.content_type.to_ascii_lowercase();
    let binary = [
        "image/",
        "audio/",
        "video/",
        "font/",
        "application/pdf",
        "application/zip",
    ]
    .iter()
    .any(|m| mime.starts_with(m) && !mime.contains("svg"));
    let body = if binary {
        "<p class=\"aviso\">Este endereço não é um texto.</p>".to_string()
    } else {
        // A codificação é a do cabeçalho, do BOM ou do `<meta charset>`.
        let text = rush_engine::decode_text(&r.body, &r.content_type);
        let cut = text.len() > MAX_TEXT;
        let mut end = text.len().min(MAX_TEXT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let text = &text[..end];
        let html = mime.contains("html") || mime.contains("xml") || mime.is_empty();
        let mut out = lines(&if html && text.len() <= MAX_COLOR {
            color_html(text, &r.url)
        } else {
            esc(text)
        });
        if cut {
            out.push_str("<p class=\"aviso\">O arquivo é muito grande: só o começo aparece.</p>");
        }
        out
    };
    let html = format!(
        "<!doctype html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>Código-fonte de {}</title>\
         <style>{}</style></head><body>{body}</body></html>",
        esc(&r.url),
        CSS,
    );
    Resource {
        url: format!("{SCHEME}{}", r.url),
        status: 200,
        content_type: "text/html; charset=utf-8".into(),
        body: html.into_bytes(),
    }
}

const CSS: &str = "
body { margin: 0; padding: 10px 0 40px; font: 13px/19px Consolas, 'Cascadia Mono', monospace; }
.l { display: flex; }
.n { flex: 0 0 56px; box-sizing: border-box; padding-right: 14px; text-align: right; user-select: none; }
.c { flex: 1 1 0; min-width: 0; white-space: pre-wrap; overflow-wrap: anywhere; padding-right: 16px; }
.aviso { font-family: sans-serif; padding: 20px; }
a { color: inherit; }
body { background: #fff; color: #24212e; }
.n { color: #a5a0b3; }
.t { color: #7a3ec8; } .a { color: #9a5b00; } .v { color: #1a5fb4; }
.k { color: #7d8590; font-style: italic; } .d { color: #7d8590; } .e { color: #b3261e; }
@media (prefers-color-scheme: dark) {
body { background: #16141d; color: #ddd8ea; }
.n { color: #5f596f; }
.t { color: #c8a6ff; } .a { color: #f0b866; } .v { color: #86c1ff; }
.k { color: #7f7892; } .d { color: #7f7892; } .e { color: #ff9b94; }
}
";

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + s.len() / 8);
    push_esc(&mut o, s);
    o
}

fn push_esc(o: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\r' | '\0' => {}
            c => o.push(c),
        }
    }
}

/// Parte o HTML já colorido em linhas numeradas; um trecho colorido que
/// passa de uma linha fecha e reabre.
fn lines(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + html.len() / 2);
    let mut open: Vec<&str> = Vec::new();
    for (i, line) in html.split('\n').enumerate() {
        out.push_str(&format!(
            "<div class=\"l\"><span class=\"n\">{}</span><span class=\"c\">",
            i + 1
        ));
        for t in &open {
            out.push_str(t);
        }
        out.push_str(line);
        // Só há `<span …>`/`<a …>` nossos: todo `<` do texto foi escapado.
        let mut rest = line;
        while let Some(at) = rest.find('<') {
            let end = rest[at..].find('>').map_or(rest.len(), |e| at + e + 1);
            if rest[at..].starts_with("</") {
                open.pop();
            } else {
                open.push(&rest[at..end]);
            }
            rest = &rest[end..];
        }
        for t in open.iter().rev() {
            out.push_str(if t.starts_with("<a") {
                "</a>"
            } else {
                "</span>"
            });
        }
        out.push_str("</span></div>");
    }
    out
}

fn span(o: &mut String, class: &str, s: &str) {
    if s.is_empty() {
        return;
    }
    o.push_str(&format!("<span class=\"{class}\">"));
    push_esc(o, s);
    o.push_str("</span>");
}

/// Texto comum, com as entidades (`&nbsp;`) à parte.
fn text(o: &mut String, mut s: &str) {
    while let Some(i) = s.find('&') {
        push_esc(o, &s[..i]);
        s = &s[i..];
        let n = s[1..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '#'))
            .map_or(s.len(), |n| n + 1);
        if n > 1 && s[n..].starts_with(';') {
            span(o, "e", &s[..=n]);
            s = &s[n + 1..];
        } else {
            o.push_str("&amp;");
            s = &s[1..];
        }
    }
    push_esc(o, s);
}

/// Onde `needle` (ASCII, minúsculo) aparece em `s`, sem diferenciar caixa.
fn find_ci(s: &str, needle: &str) -> Option<usize> {
    s.as_bytes()
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Colore marcação HTML ou XML. Endereços em `href`/`src` viram links para
/// o código deles.
fn color_html(src: &str, base: &str) -> String {
    let mut o = String::with_capacity(src.len() * 2);
    let mut s = src;
    while !s.is_empty() {
        let Some(at) = s.find('<') else {
            text(&mut o, s);
            break;
        };
        text(&mut o, &s[..at]);
        s = &s[at..];
        if s.starts_with("<!--") {
            let end = s[4..].find("-->").map_or(s.len(), |e| e + 7);
            span(&mut o, "k", &s[..end]);
            s = &s[end..];
        } else if s.starts_with("<!") || s.starts_with("<?") {
            let end = s.find('>').map_or(s.len(), |e| e + 1);
            span(&mut o, "d", &s[..end]);
            s = &s[end..];
        } else {
            let close = s.starts_with("</");
            let n0 = if close { 2 } else { 1 };
            let is_name = |c: char| c.is_alphanumeric() || matches!(c, '-' | ':' | '_' | '.');
            let n = s[n0..].find(|c| !is_name(c)).map_or(s.len(), |n| n0 + n);
            if n == n0 {
                o.push_str("&lt;");
                s = &s[1..];
                continue;
            }
            let name = &s[n0..n];
            span(&mut o, "t", &s[..n]);
            let used = attrs(&mut o, &s[n..], base);
            s = &s[n + used..];
            // O miolo destes não é marcação.
            let raw = ["script", "style", "textarea", "title"]
                .into_iter()
                .find(|r| !close && name.eq_ignore_ascii_case(r));
            if let Some(r) = raw {
                let end = find_ci(s, &format!("</{r}")).unwrap_or(s.len());
                push_esc(&mut o, &s[..end]);
                s = &s[end..];
            }
        }
    }
    o
}

/// Do fim do nome da marca até o `>` (incluído). Devolve quantos bytes leu.
fn attrs(o: &mut String, s: &str, base: &str) -> usize {
    let mut i = 0;
    loop {
        let Some(c) = s[i..].chars().next() else {
            return s.len();
        };
        if c == '>' {
            span(o, "t", ">");
            return i + 1;
        }
        if c.is_whitespace() || matches!(c, '/' | '=' | '"' | '\'') {
            if c == '/' {
                span(o, "t", "/");
            } else {
                push_esc(o, &s[i..i + c.len_utf8()]);
            }
            i += c.len_utf8();
            continue;
        }
        let end = |s: &str, stop: &dyn Fn(char) -> bool| s.find(stop).unwrap_or(s.len());
        let n = end(&s[i..], &|c| {
            c.is_whitespace() || matches!(c, '=' | '>' | '/' | '"' | '\'')
        });
        let name = &s[i..i + n];
        span(o, "a", name);
        i += n;
        // `nome = "valor"`
        let gap = s[i..].len() - s[i..].trim_start().len();
        if !s[i + gap..].starts_with('=') {
            continue;
        }
        let gap2 = {
            let r = &s[i + gap + 1..];
            r.len() - r.trim_start().len()
        };
        let v = i + gap + 1 + gap2;
        push_esc(o, &s[i..v]);
        let (quote, inner) = match s[v..].chars().next() {
            Some(q @ ('"' | '\'')) => {
                let e = s[v + 1..].find(q).unwrap_or(s.len() - v - 1);
                (Some(q), v + 1..v + 1 + e)
            }
            _ => {
                let e = end(&s[v..], &|c| c.is_whitespace() || c == '>');
                (None, v..v + e)
            }
        };
        let q = quote.map(String::from).unwrap_or_default();
        push_esc(o, &q);
        let value = &s[inner.clone()];
        let link = ["href", "src", "action"]
            .iter()
            .any(|a| name.eq_ignore_ascii_case(a))
            .then(|| rush_net::resolve_url(base, value.trim()))
            .flatten()
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"));
        match link {
            Some(u) => {
                o.push_str("<a class=\"v\" href=\"");
                push_esc(o, &u);
                o.push_str("\">");
                push_esc(o, value);
                o.push_str("</a>");
            }
            None => span(o, "v", value),
        }
        i = inner.end;
        if quote.is_some() && i < s.len() {
            push_esc(o, &q);
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shows_real_addresses() {
        assert_eq!(
            target("view-source:https://a.test/x"),
            Some("https://a.test/x")
        );
        assert_eq!(target("VIEW-SOURCE: http://a.test"), Some("http://a.test"));
        for no in [
            "view-source:javascript:alert(1)",
            "view-source:view-source:https://a.test",
            "view-source:about:settings",
            "https://a.test",
            "ação",
        ] {
            assert_eq!(target(no), None, "{no}");
        }
        assert!(!super::super::app::navigable_for_test(
            "view-source:https://a.test/"
        ));
    }

    fn page_of(src: &str) -> String {
        let r = page(&Resource {
            url: "https://a.test/d/".into(),
            status: 200,
            content_type: "text/html; charset=utf-8".into(),
            body: src.as_bytes().to_vec(),
        });
        assert_eq!(r.url, "view-source:https://a.test/d/");
        String::from_utf8(r.body).unwrap()
    }

    #[test]
    fn nothing_from_the_page_becomes_markup() {
        let evil = "<script>alert('</div>')</script>\n<img src=x onerror=\"alert(1)\"><!-- a\nb -->\n\
                    <a href=\"javascript:alert(1)\">x</a><b title='\"><script>x</script>'>&nbsp; & <";
        let p = page_of(evil);
        let body = p.split_once("<body").unwrap().1;
        for bad in ["<script", "<img", "<b ", "<!--", "href=\"javascript"] {
            assert!(!body.contains(bad), "{bad}: {body}");
        }
        // E o texto continua o mesmo, linha a linha.
        struct Nothing;
        impl rush_engine::ResourceLoader for Nothing {
            fn fetch(&self, _: &str) -> Result<Resource, String> {
                Err(String::new())
            }
            fn resolve(&self, _: &str, _: &str) -> Option<String> {
                None
            }
        }
        let doc = rush_engine::Page::from_html("https://x.test/", &p, &Nothing);
        let text: Vec<String> = doc
            .doc
            .descendants(rush_dom::NodeId::ROOT)
            .filter(|n| {
                doc.doc
                    .element(*n)
                    .is_some_and(|e| e.attr("class") == Some("c"))
            })
            .map(|n| doc.doc.text_content(n))
            .collect();
        assert_eq!(text.join("\n"), evil);
    }

    #[test]
    fn colors_and_links() {
        let p = page_of("<p class=x>\n<a href='../y?a=1&b=2'>é</a>");
        assert!(p.contains("<span class=\"t\">&lt;p</span> <span class=\"a\">class</span>=<span class=\"v\">x</span>"));
        assert!(
            p.contains("<a class=\"v\" href=\"https://a.test/y?a=1&amp;b=2\">../y?a=1&amp;b=2</a>")
        );
        assert!(p.contains("<span class=\"n\">2</span>"));
    }
}
