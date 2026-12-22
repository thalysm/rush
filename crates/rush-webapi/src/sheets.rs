//! Folhas de estilo que mudam com o JS.
//!
//! As folhas do carregamento (`Page::sheets`) ficam como base, na ordem do
//! documento. Depois delas entram as folhas dinâmicas, recalculadas quando
//! algo muda (`sheets_dirty`): `<style>` inseridos ou alterados por JS (e o
//! texto de `insertRule`) e `<link rel=stylesheet>` inseridos ou ativados
//! por JS (o truque `media=print` + `onload="this.media='all'"`). As folhas
//! analisadas ficam em cache pelo texto ou pela URL.

use std::rc::Rc;

use rush_css::{FontSrc, Stylesheet, Value as Css};
use rush_dom::{Document, NodeId};
use rush_engine::ResourceLoader;
use rush_js::Runtime;

use crate::state::{with, Purpose, State, Target, Task};

/// `media` de `<link>`/`<style>` que vale para a tela (o mesmo critério
/// do motor no carregamento).
pub(crate) fn media_ok(m: Option<&str>) -> bool {
    m.map_or(true, |m| {
        let m = m.to_ascii_lowercase();
        !(m.contains("print") || m.contains("speech")) || m.contains("screen") || m.contains("all")
    })
}

fn is_stylesheet_link(doc: &Document, id: NodeId) -> bool {
    doc.element(id).is_some_and(|e| {
        let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
        rel.split_ascii_whitespace().any(|r| r == "stylesheet")
            && !rel.split_ascii_whitespace().any(|r| r == "alternate")
    })
}

/// Anota o que já está nas folhas base (chamado ao criar o runtime).
pub(crate) fn init(s: &mut State, base_count: usize) {
    s.base_sheets = base_count;
    let mut links = Vec::new();
    let mut styles = Vec::new();
    for n in s.doc.descendants(NodeId::ROOT) {
        let Some(e) = s.doc.element(n) else { continue };
        if !media_ok(e.attr("media")) {
            continue;
        }
        match &*e.tag {
            "style" => styles.push(n),
            "link" if is_stylesheet_link(&s.doc, n) => {
                if let Some(u) = e
                    .attr("href")
                    .and_then(|h| crate::url::resolve(&s.base_url(), h))
                {
                    links.push((n, u));
                }
            }
            _ => {}
        }
    }
    s.initial_styles = styles;
    s.initial_links = links;
}

/// Um `<link>` entrou no documento ou mudou (`href`, `rel`, `media`).
pub(crate) fn on_link_connected(_rt: &mut Runtime, id: NodeId) {
    with(|s| {
        if !s.doc.is_connected(id) {
            return;
        }
        let Some(e) = s.doc.element(id) else { return };
        let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
        let href = e.attr("href").unwrap_or("").trim().to_string();
        if href.is_empty() {
            return;
        }
        let Some(url) = crate::url::resolve(&s.base_url(), &href) else {
            return;
        };
        let rels: Vec<&str> = rel.split_ascii_whitespace().collect();
        let as_ = e.attr("as").unwrap_or("").to_ascii_lowercase();
        if rels.contains(&"modulepreload") || (rels.contains(&"preload") && as_ == "script") {
            crate::scripts::prefetch(s, &url);
            return;
        }
        if !is_stylesheet_link(&s.doc, id) {
            return;
        }
        s.sheets_dirty = true;
        if s.initial_links.iter().any(|(n, u)| *n == id && *u == url) {
            return;
        }
        let key = format!("url:{url}");
        if s.sheet_cache.contains_key(&key) {
            s.tasks.push_back(Task::Event {
                target: Target::Node(id),
                kind: "load",
                bubbles: false,
            });
            return;
        }
        if s.pending_links.iter().any(|(_, u)| *u == url) {
            s.pending_links.push((id, url));
            return;
        }
        s.pending_links.push((id, url.clone()));
        s.pending_sheets += 1;
        s.request(&url, Purpose::Sheet(id));
    });
}

/// Resposta de uma folha externa pedida por [`on_link_connected`].
pub(crate) fn on_sheet_response(
    s: &mut State,
    id: NodeId,
    result: Result<rush_engine::Resource, String>,
) {
    s.pending_sheets = s.pending_sheets.saturating_sub(1);
    let Some(url) = s
        .pending_links
        .iter()
        .find(|(n, _)| *n == id)
        .map(|(_, u)| u.clone())
    else {
        return;
    };
    let waiting: Vec<NodeId> = s
        .pending_links
        .iter()
        .filter(|(_, u)| *u == url)
        .map(|(n, _)| *n)
        .collect();
    s.pending_links.retain(|(_, u)| *u != url);
    let ok = match result {
        Ok(res) if (200..300).contains(&res.status) => {
            let css = rush_engine::decode_text(&res.body, &res.content_type);
            let mut sheet = rush_css::parse_stylesheet(&css);
            sheet.href = Some(res.url.as_str().into());
            let loader = s.loader.clone();
            absolutize_urls(&mut sheet, &res.url, loader.as_ref());
            s.sheet_cache.insert(format!("url:{url}"), Rc::new(sheet));
            s.sheets_dirty = true;
            true
        }
        Ok(res) => {
            s.log(&format!("[js] folha {url}: HTTP {}", res.status));
            false
        }
        Err(e) => {
            s.log(&format!("[js] folha {url}: {e}"));
            false
        }
    };
    for n in waiting {
        s.tasks.push_back(Task::Event {
            target: Target::Node(n),
            kind: if ok { "load" } else { "error" },
            bubbles: false,
        });
    }
}

/// Recalcula as folhas dinâmicas se algo mudou.
pub(crate) fn ensure(s: &mut State) {
    if s.sheets_dirty {
        rebuild(s);
    }
}

fn rebuild(s: &mut State) {
    s.sheets_dirty = false;
    s.sheets_gen += 1;
    s.sheets.truncate(s.base_sheets);
    let mut add: Vec<Rc<Stylesheet>> = Vec::new();
    let base = s.base_url();
    for n in s.doc.descendants(NodeId::ROOT) {
        let Some(e) = s.doc.element(n) else { continue };
        let mut in_noscript = false;
        let mut cur = s.doc.parent(n);
        while let Some(p) = cur {
            if s.doc.is_tag(p, "noscript") {
                in_noscript = true;
                break;
            }
            cur = s.doc.parent(p);
        }
        if in_noscript {
            continue;
        }
        match &*e.tag {
            "style" => {
                if !media_ok(e.attr("media")) {
                    continue;
                }
                let text = match s.cssom_text.get(&n) {
                    Some(t) => t.clone(),
                    None if s.initial_styles.contains(&n) => continue,
                    None => s.doc.text_content(n),
                };
                if text.trim().is_empty() {
                    continue;
                }
                let key = format!("text:{text}");
                let sheet = match s.sheet_cache.get(&key) {
                    Some(sh) => sh.clone(),
                    None => {
                        let mut sh = rush_css::parse_stylesheet(&text);
                        let loader = s.loader.clone();
                        absolutize_urls(&mut sh, &base, loader.as_ref());
                        let sh = Rc::new(sh);
                        s.sheet_cache.insert(key, sh.clone());
                        sh
                    }
                };
                add.push(sheet);
            }
            "link" if is_stylesheet_link(&s.doc, n) => {
                if !media_ok(e.attr("media")) || e.attr("disabled").is_some() {
                    continue;
                }
                let Some(url) = e.attr("href").and_then(|h| crate::url::resolve(&base, h)) else {
                    continue;
                };
                if s.initial_links.iter().any(|(i, u)| *i == n && *u == url) {
                    continue;
                }
                if let Some(sh) = s.sheet_cache.get(&format!("url:{url}")) {
                    add.push(sh.clone());
                }
            }
            _ => {}
        }
    }
    // O cache não cresce sem limite: guarda só o que está em uso.
    if s.sheet_cache.len() > 64 + add.len() {
        let used: Vec<*const Stylesheet> = add.iter().map(Rc::as_ptr).collect();
        s.sheet_cache
            .retain(|k, v| k.starts_with("url:") || used.contains(&Rc::as_ptr(v)));
    }
    for sh in add {
        s.sheets.push((*sh).clone());
    }
}

/// Torna absolutas as `url()` de uma folha (como o motor faz no
/// carregamento), para que as imagens tenham a mesma chave no layout e na
/// busca.
pub(crate) fn absolutize_urls(sheet: &mut Stylesheet, base: &str, loader: &dyn ResourceLoader) {
    fn walk(vals: &mut [Css], base: &str, loader: &dyn ResourceLoader) {
        for v in vals.iter_mut() {
            let url = match v {
                Css::Url(u) => Some(u.to_string()),
                Css::Func(f, args) if f.eq_ignore_ascii_case("url") => match args.first() {
                    Some(Css::Str(u)) => Some(u.to_string()),
                    _ => None,
                },
                Css::Func(_, args) => {
                    walk(args, base, loader);
                    None
                }
                _ => None,
            };
            if let Some(u) = url {
                if !u.starts_with("data:") {
                    if let Some(abs) = loader.resolve(base, &u) {
                        *v = Css::Url(abs.into());
                    }
                }
            }
        }
    }
    for rule in &mut sheet.rules {
        for d in &mut rule.declarations {
            if d.name.contains("background") || d.name.contains("image") || d.name.starts_with("--")
            {
                walk(&mut d.value, base, loader);
            }
        }
    }
    for ff in &mut sheet.font_faces {
        for s in &mut ff.src {
            if let FontSrc::Url { url, .. } = s {
                if !url.starts_with("data:") {
                    if let Some(abs) = loader.resolve(base, url) {
                        *url = abs.into();
                    }
                }
            }
        }
    }
}
