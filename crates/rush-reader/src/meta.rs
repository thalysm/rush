//! Título, autoria, data, site e idioma: `<meta>`, JSON-LD e, na falta
//! deles, o que está na página.

use rush_dom::{Document, NodeId};

use crate::Article;

/// Conteúdo do primeiro `<meta>` com um dos nomes (na ordem de `names`).
fn meta(metas: &[(String, String)], names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| {
        metas
            .iter()
            .find(|m| m.0 == *n && !m.1.is_empty())
            .map(|m| m.1.clone())
    })
}

fn squeeze(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn read(doc: &Document, root: NodeId) -> Article {
    let mut metas = Vec::new();
    let mut ld = String::new();
    let mut h1: Vec<String> = Vec::new();
    let (mut author, mut time) = (None, None);
    for id in (0..doc.len() as u32).map(NodeId) {
        let Some(e) = doc.element(id) else { continue };
        match &*e.tag {
            "meta" => {
                let k = e.attr("property").or(e.attr("name")).or(e.attr("itemprop"));
                if let (Some(k), Some(v)) = (k, e.attr("content")) {
                    if metas.len() < 400 {
                        metas.push((k.to_ascii_lowercase(), squeeze(v)));
                    }
                }
            }
            "script" if e.attr("type") == Some("application/ld+json") => {
                if ld.len() < 1 << 20 {
                    ld.push_str(&doc.text_content(id));
                }
            }
            "h1" if doc.is_connected(id) => h1.push(squeeze(&doc.text_content(id))),
            "time" if time.is_none() => {
                time = e
                    .attr("datetime")
                    .map(str::to_string)
                    .filter(|t| t.len() >= 8);
            }
            _ => {}
        }
        if author.is_none()
            && doc.is_connected(id)
            && (e.attr("rel") == Some("author") || e.attr("itemprop") == Some("author"))
        {
            author =
                Some(squeeze(&doc.text_content(id))).filter(|a| !a.is_empty() && a.len() < 120);
        }
    }
    h1.retain(|h| !h.is_empty() && h.len() < 400);

    let site = meta(&metas, &["og:site_name", "application-name"]).unwrap_or_default();
    let raw = squeeze(&doc.title().unwrap_or_default());
    let mut title = meta(&metas, &["og:title", "twitter:title", "title"])
        .or_else(|| ld_str(&ld, "headline"))
        .unwrap_or_else(|| raw.clone());
    // O `<h1>` que é parte do título é o título sem o nome do site.
    if let Some(h) = h1
        .iter()
        .find(|h| h.chars().count() >= 8 && title.len() > h.len() && title.starts_with(h.as_str()))
    {
        title = h.clone();
    } else if h1.len() == 1 && title.is_empty() {
        title = h1[0].clone();
    } else {
        title = strip_site(&title, &site);
    }

    let person = |s: String| -> Option<String> {
        let s = s
            .trim_start_matches("Por ")
            .trim_start_matches("By ")
            .trim_start_matches("by ")
            .trim()
            .to_string();
        (!s.is_empty() && s.len() < 160 && !s.contains("://")).then_some(s)
    };
    let byline = meta(
        &metas,
        &["author", "article:author", "dc.creator", "parsely-author"],
    )
    .and_then(person)
    .or_else(|| ld_author(&ld).and_then(person))
    .or_else(|| author.and_then(person))
    .unwrap_or_default();
    let published = meta(
        &metas,
        &[
            "article:published_time",
            "datepublished",
            "date",
            "dc.date",
            "parsely-pub-date",
        ],
    )
    .or_else(|| ld_str(&ld, "datePublished"))
    .or(time)
    .unwrap_or_default();

    let html = doc.document_element().and_then(|h| doc.element(h));
    let mut lang = String::new();
    let mut rtl = false;
    let mut at = Some(root);
    while let Some(id) = at {
        if let Some(e) = doc.element(id) {
            if lang.is_empty() {
                lang = e.attr("lang").unwrap_or("").trim().to_string();
            }
            rtl |= e.attr("dir") == Some("rtl");
        }
        at = doc.parent(id);
    }
    if lang.is_empty() {
        lang = html.and_then(|h| h.attr("lang")).unwrap_or("").to_string();
    }
    if lang.len() > 20 || !lang.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        lang.clear();
    }
    Article {
        title,
        byline,
        site,
        published,
        lang,
        rtl,
        excerpt: meta(
            &metas,
            &["og:description", "description", "twitter:description"],
        )
        .filter(|d| d.len() < 600)
        .unwrap_or_default(),
        ..Article::default()
    }
}

/// Tira " - Nome do site" do fim do título.
fn strip_site(t: &str, site: &str) -> String {
    for sep in [" | ", " - ", " — ", " – ", " · ", " :: "] {
        if let Some((a, b)) = t.rsplit_once(sep) {
            let few = if sep == " | " { 2 } else { 4 };
            let known = !site.is_empty() && b.trim().eq_ignore_ascii_case(site.trim());
            if known || (a.split_whitespace().count() >= few && b.split_whitespace().count() <= 3) {
                return a.trim().to_string();
            }
        }
    }
    t.to_string()
}

/// Valor texto da primeira chave `key` num JSON (sem montar a árvore: o
/// JSON-LD dos sites às vezes nem é JSON válido).
pub fn ld_str(s: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let mut from = 0;
    while let Some(i) = s[from..].find(&pat) {
        let at = from + i + pat.len();
        let rest = s[at..].trim_start();
        if let Some(v) = rest.strip_prefix(':') {
            if let Some(v) = v.trim_start().strip_prefix('"') {
                return Some(squeeze(&unescape(v))).filter(|v| !v.is_empty() && v.len() < 600);
            }
        }
        from = at;
    }
    None
}

fn ld_author(s: &str) -> Option<String> {
    let i = s.find("\"author\"")?;
    let rest = s[i + 8..].trim_start().strip_prefix(':')?.trim_start();
    if rest.starts_with('"') {
        return ld_str(&s[i..], "author");
    }
    // O objeto (ou lista) do autor: o `name` dele, sem sair do trecho.
    let end = rest.char_indices().nth(600).map_or(rest.len(), |p| p.0);
    let close = rest[..end].find('}').unwrap_or(end);
    ld_str(&rest[..close], "name")
}

/// Texto JSON até a aspa que fecha.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '"' => break,
            '\\' => match it.next() {
                Some('n' | 't' | 'r') => out.push(' '),
                Some('u') => {
                    let h: String = it.by_ref().take(4).collect();
                    let n = u32::from_str_radix(&h, 16).unwrap_or(0xfffd);
                    // Par substituto: o segundo meio vem em seguida.
                    if (0xd800..0xdc00).contains(&n) {
                        let low: String = it.by_ref().take(6).collect();
                        let l = low
                            .get(2..)
                            .and_then(|l| u32::from_str_radix(l, 16).ok())
                            .unwrap_or(0);
                        let v = 0x10000 + ((n - 0xd800) << 10) + (l.wrapping_sub(0xdc00) & 0x3ff);
                        out.extend(char::from_u32(v));
                    } else {
                        out.push(char::from_u32(n).unwrap_or('\u{fffd}'));
                    }
                }
                Some(c) => out.push(c),
                None => break,
            },
            c => out.push(c),
        }
        if out.len() > 2000 {
            break;
        }
    }
    out
}
