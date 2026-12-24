//! Folhas de estilo com o que elas importam (`@import`).

use std::sync::Arc;

use crate::{decode_in, decode_text, Destination, Encoding, Request, ResourceLoader};

/// Quantos níveis de `@import` são seguidos.
const DEPTH: usize = 8;

/// Uma folha pronta para a análise em qualquer lugar: `url()` absolutas e as
/// importadas no lugar dos `@import`. `page` é o documento que a pede.
pub fn flatten(css: &str, base: &str, page: &str, loader: &dyn ResourceLoader) -> String {
    flat(css, base, page, loader, &mut vec![base.to_string()])
}

/// As folhas que `css` importa (endereço e texto pronto, já dentro das
/// condições do `@import`), na ordem da cascata.
pub fn imported(
    css: &str,
    base: &str,
    page: &str,
    loader: &dyn ResourceLoader,
) -> Vec<(String, String)> {
    follow(css, base, page, loader, &mut vec![base.to_string()])
}

fn flat(
    css: &str,
    base: &str,
    page: &str,
    loader: &dyn ResourceLoader,
    path: &mut Vec<String>,
) -> String {
    let mut out: String = follow(css, base, page, loader, path)
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    out.push_str(&rush_css::absolute_urls(css, &|u| loader.resolve(base, u)));
    out
}

fn follow(
    css: &str,
    base: &str,
    page: &str,
    loader: &dyn ResourceLoader,
    path: &mut Vec<String>,
) -> Vec<(String, String)> {
    let list = rush_css::imports(css);
    if list.is_empty() || path.len() > DEPTH {
        return Vec::new();
    }
    let get = |url: &str, path: &mut Vec<String>| -> Option<String> {
        let mut req = Request::subresource(url, Destination::Style, Some(page));
        req.initiator = "css";
        let res = loader.request(&req).ok().filter(|r| r.ok())?;
        let text = decode_text(&res.body, &res.content_type());
        path.push(url.to_string());
        let t = flat(&text, url, page, loader, path);
        path.pop();
        Some(t)
    };
    let urls: Vec<Option<String>> = list
        .iter()
        .map(|i| loader.resolve(base, &i.url).filter(|u| !path.contains(u)))
        .collect();
    let texts: Vec<Option<String>> = if urls.len() < 2 {
        urls.iter().map(|u| get(u.as_ref()?, path)).collect()
    } else {
        // Em paralelo; a ordem é a da folha.
        std::thread::scope(|scope| {
            let running: Vec<_> = urls
                .iter()
                .map(|u| {
                    let mut path = path.clone();
                    let get = &get;
                    u.as_ref().map(|u| scope.spawn(move || get(u, &mut path)))
                })
                .collect();
            running
                .into_iter()
                .map(|h| h.and_then(|h| h.join().ok().flatten()))
                .collect()
        })
    };
    list.iter()
        .zip(urls)
        .zip(texts)
        // Uma folha que não veio ainda conta: o `@layer` antes dela vale.
        .filter_map(|((i, u), t)| Some((u?, i.wrap(&t.unwrap_or_default()))))
        .collect()
}

/// Busca as folhas dos `<link>` que estão em shadow roots (e o que os
/// `<style>` deles importam) e as entrega ao documento.
pub(crate) fn load_shadow_sheets(
    doc: &mut rush_dom::Document,
    base: &str,
    encoding: &'static Encoding,
    loader: &dyn ResourceLoader,
) {
    if !doc.has_shadows() {
        return;
    }
    let mut got = Vec::new();
    for n in doc.deep_nodes() {
        let Some(e) = doc.element(n).filter(|_| doc.in_shadow_tree(n)) else {
            continue;
        };
        let text = match &*e.tag {
            "style" => {
                let css = doc.text_content(n);
                let v = imported(&css, base, base, loader);
                v.into_iter().map(|(_, t)| t).collect::<String>()
            }
            "link" => {
                let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
                let sheet = rel.split_ascii_whitespace().any(|r| r == "stylesheet")
                    && e.attr("disabled").is_none();
                let Some(url) = e
                    .attr("href")
                    .filter(|_| sheet)
                    .and_then(|h| loader.resolve(base, h))
                else {
                    continue;
                };
                let mut req = Request::subresource(&url, Destination::Style, Some(base));
                req.asker = crate::asker_of(e, true);
                let Some(res) = loader.request(&req).ok().filter(|r| r.ok()) else {
                    continue;
                };
                let css = decode_in(&res.body, &res.content_type(), Some(encoding)).0;
                rush_css::with_media(&flatten(&css, &url, base, loader), e.attr("media"))
            }
            _ => continue,
        };
        if !text.is_empty() {
            got.push((
                n,
                rush_dom::LinkedCss {
                    css: Arc::from(text),
                    whole: doc.is_tag(n, "link"),
                },
            ));
        }
    }
    for (n, t) in got {
        doc.set_linked_css(n, Some(t));
    }
}
