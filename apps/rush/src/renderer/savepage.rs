//! "Salvar página" no processo dela: o documento como está na tela, com as
//! folhas, imagens e fontes que ele usa.
//!
//! Os scripts não vão: a cópia já é o resultado deles, e rodar de novo sobre
//! ele, sem o site por perto, só a estragaria. As folhas saem com o que o
//! CSSOM mudou, e os shadow roots como `<template shadowrootmode>`.
//!
//! Cada arquivo segue para o navegador, que confere e grava
//! (`crate::savepage`); aqui não se sabe em que pasta.

use std::collections::HashMap;

use rush_dom::{Document, NodeId};
use rush_ipc::{SavedPage, MAX_BODY};
use rush_webapi::SheetTexts;

use super::*;
use crate::savepage::kind_of;

/// Arquivos por página, no máximo.
const MAX_FILES: usize = 2000;
/// `<link>` que não serve para nada numa cópia parada.
const DEAD_LINKS: &[&str] = &[
    "preload",
    "modulepreload",
    "prefetch",
    "prerender",
    "preconnect",
    "dns-prefetch",
    "manifest",
];

/// Onde guardar o arquivo de um endereço.
enum Slot {
    /// Atributo de um elemento.
    Attr(NodeId, &'static str),
    /// `style="…"`, com `url()` dentro.
    Style(NodeId),
    /// Texto de um `<style>`.
    Sheet(NodeId),
    /// `<link rel=stylesheet>`: vira um `<style>` se não vier do cache.
    Link(NodeId),
}

struct Copy {
    doc: Document,
    /// Endereço do documento, e a base dos relativos.
    page: String,
    base: String,
    /// Nome da pasta, como entra num endereço.
    dir: String,
    slots: Vec<Slot>,
}

impl Renderer {
    /// Responde com os arquivos e, por último, o documento.
    pub(super) fn save_page(&mut self, id: u32, dir: &str) {
        let copy = self.page.as_mut().map(|p| {
            let texts =
                p.js.as_mut()
                    .map(|js| js.web().sheet_texts(&mut p.page))
                    .unwrap_or_default();
            Copy::new(&p.page, texts, dir, &*self.loader)
        });
        let (out, loader) = (self.out.clone(), self.loader.clone());
        let work = move || {
            let html = copy.map(|c| {
                c.finish(&*loader, &mut |name, data| {
                    out.send(&ToBrowser::SavedPage(SavedPage {
                        id,
                        name: name.into(),
                        data,
                    }))
                })
            });
            // Sem nome é o documento; vazio, uma falha.
            out.send(&ToBrowser::SavedPage(SavedPage {
                id,
                name: String::new(),
                data: html
                    .map(String::into_bytes)
                    .filter(|h| h.len() <= MAX_BODY)
                    .unwrap_or_default(),
            }));
        };
        let _ = std::thread::Builder::new()
            .name("rush-save-page".into())
            .spawn(work);
    }
}

fn rel_has(e: &rush_dom::ElementData, names: &[&str]) -> bool {
    let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
    rel.split_ascii_whitespace().any(|r| names.contains(&r))
}

impl Copy {
    fn new(
        p: &rush_engine::Page,
        texts: SheetTexts,
        dir: &str,
        loader: &dyn ResourceLoader,
    ) -> Copy {
        let mut c = Copy {
            doc: p.doc.clone(),
            page: p.url.clone(),
            base: p.base().to_string(),
            dir: dir.into(),
            slots: Vec::new(),
        };
        // Um `<link>` mudado pelo CSSOM leva o texto dele, não o do arquivo.
        for (n, css) in texts.edited {
            let to = if c.doc.is_tag(n, "link") {
                let style = c.doc.create_element("style");
                if let Some(m) = p.doc.element(n).and_then(|e| e.attr("media")) {
                    c.doc.set_attr(style, "media", m);
                }
                c.doc.replace(n, style);
                style
            } else {
                for t in c.doc.children(n).collect::<Vec<_>>() {
                    c.doc.detach(t);
                }
                n
            };
            c.doc.append_text(to, &css);
        }
        for n in texts.disabled {
            c.doc.detach(n);
        }
        let head = c.doc.find_element("head");
        if let (Some(head), false) = (head, texts.adopted.is_empty()) {
            let style = c.doc.create_element("style");
            c.doc.append_text(style, &texts.adopted);
            c.doc.append(head, style);
        }
        for n in c.doc.deep_nodes() {
            c.element(n, loader);
        }
        // A codificação vem antes de tudo.
        if let Some(head) = head {
            let meta = c.doc.create_element("meta");
            c.doc.set_attr(meta, "charset", "utf-8");
            let first = c.doc.first_child(head);
            c.doc.insert_before(head, meta, first);
        }
        c.shadows();
        c
    }

    fn element(&mut self, n: NodeId, loader: &dyn ResourceLoader) {
        let Some(e) = self.doc.element(n) else {
            return;
        };
        let tag = e.tag.to_string();
        let gone = match &*tag {
            "script" | "noscript" | "base" => true,
            "link" => rel_has(e, DEAD_LINKS),
            "meta" => {
                e.attr("charset").is_some()
                    || e.attr("http-equiv").is_some_and(|v| {
                        let v = v.trim().to_ascii_lowercase();
                        matches!(&*v, "content-security-policy" | "refresh" | "content-type")
                    })
            }
            // `<img>` já leva a escolhida.
            "source" => self
                .doc
                .parent(n)
                .is_some_and(|p| self.doc.is_tag(p, "picture")),
            _ => false,
        };
        if gone {
            self.doc.detach(n);
            return;
        }
        let script = |v: &str| history::script_url(v);
        let mut dead: Vec<String> = Vec::new();
        for a in &e.attrs {
            let url = matches!(&*a.name, "href" | "xlink:href" | "action" | "formaction");
            if a.name.starts_with("on") || (url && script(&a.value)) {
                dead.push(a.name.to_string());
            }
        }
        let shown = (tag == "img")
            .then(|| rush_layout::img_key(e).map(str::to_string))
            .flatten();
        let sheet = tag == "link" && rel_has(e, &["stylesheet"]);
        let icon = tag == "link" && rel_has(e, &["icon", "apple-touch-icon"]);
        let styled = e.attr("style").is_some_and(|s| s.contains("url("));
        for a in ["integrity", "crossorigin", "nonce", "ping"] {
            dead.push(a.into());
        }
        if tag == "img" {
            dead.extend(["srcset", "sizes", "loading"].map(String::from));
        }
        for a in dead {
            self.doc.remove_attr(n, &a);
        }
        if let Some(src) = shown {
            self.doc.set_attr(n, "src", &src);
        }
        // Os endereços passam a ser completos: a cópia mora noutro lugar.
        for a in [
            "href",
            "src",
            "action",
            "formaction",
            "poster",
            "data",
            "xlink:href",
        ] {
            let Some(v) = self.doc.element(n).and_then(|e| e.attr(a)) else {
                continue;
            };
            let v = v.trim();
            if v.is_empty() || v.starts_with('#') || v.starts_with("data:") {
                continue;
            }
            if let Some(abs) = loader.resolve(&self.base, v) {
                // `página#seção` continua dentro da cópia.
                let same = abs
                    .split_once('#')
                    .filter(|(u, _)| *u == self.page.split('#').next().unwrap_or(""));
                let abs = match same {
                    Some((_, h)) if a == "href" => format!("#{h}"),
                    _ => abs,
                };
                self.doc.set_attr(n, a, &abs);
            }
        }
        match &*tag {
            "img" | "input" => self.slots.push(Slot::Attr(n, "src")),
            "video" => self.slots.push(Slot::Attr(n, "poster")),
            "image" => {
                self.slots.push(Slot::Attr(n, "href"));
                self.slots.push(Slot::Attr(n, "xlink:href"));
            }
            "style" => self.slots.push(Slot::Sheet(n)),
            "link" if sheet => self.slots.push(Slot::Link(n)),
            "link" if icon => self.slots.push(Slot::Attr(n, "href")),
            _ => {}
        }
        if styled {
            self.slots.push(Slot::Style(n));
        }
    }

    /// Põe cada shadow root no HTML, com as folhas adotadas dele.
    fn shadows(&mut self) {
        let all: Vec<(NodeId, NodeId)> = self.doc.shadows().iter().map(|(h, r)| (*h, *r)).collect();
        for (host, root) in all {
            if let Some(css) = self.doc.adopted_css(root).cloned() {
                let style = self.doc.create_element("style");
                self.doc.append_text(style, &css);
                self.doc.append(root, style);
                self.slots.push(Slot::Sheet(style));
            }
            let t = self.doc.create_element("template");
            self.doc.set_attr(t, "shadowrootmode", "open");
            self.doc.set_template_content(t, root);
            let first = self.doc.first_child(host);
            self.doc.insert_before(host, t, first);
        }
    }

    /// Busca o que falta (quase tudo sai do cache), entrega cada arquivo a
    /// `put` e devolve o HTML.
    fn finish(
        mut self,
        loader: &dyn ResourceLoader,
        put: &mut dyn FnMut(&str, Vec<u8>) -> bool,
    ) -> String {
        let (page, base) = (self.page.clone(), self.base.clone());
        let mut files = Files {
            loader,
            page: &page,
            put,
            known: HashMap::new(),
            count: 0,
        };
        let dir = self.dir.clone();
        for slot in std::mem::take(&mut self.slots) {
            match slot {
                Slot::Attr(n, a) => {
                    let url = self.doc.element(n).and_then(|e| e.attr(a));
                    let Some(url) = url.filter(|u| !u.starts_with("data:")).map(str::to_string)
                    else {
                        continue;
                    };
                    if let Some(name) = files.get(&url) {
                        self.doc.set_attr(n, a, &format!("{dir}/{name}"));
                    }
                }
                Slot::Style(n) => {
                    let css = self.doc.element(n).and_then(|e| e.attr("style"));
                    let css = css.unwrap_or("").to_string();
                    let css = files.css(&css, &base, &format!("{dir}/"));
                    self.doc.set_attr(n, "style", &css);
                }
                Slot::Sheet(n) => {
                    let css = self.doc.text_content(n);
                    let css = files.css(&css, &base, &format!("{dir}/"));
                    // `</style` dentro de um texto do CSS fecharia a folha.
                    let css = css.replace("</", "<\\/");
                    for t in self.doc.children(n).collect::<Vec<_>>() {
                        self.doc.detach(t);
                    }
                    self.doc.append_text(n, &css);
                }
                Slot::Link(n) => {
                    let url = self.doc.element(n).and_then(|e| e.attr("href"));
                    let Some(url) = url.map(str::to_string) else {
                        continue;
                    };
                    if let Some(name) = files.sheet(&url) {
                        self.doc.set_attr(n, "href", &format!("{dir}/{name}"));
                    }
                }
            }
        }
        rush_html::serialize_children(&self.doc, NodeId::ROOT)
    }
}

/// Os arquivos já entregues.
struct Files<'a> {
    loader: &'a dyn ResourceLoader,
    page: &'a str,
    put: &'a mut dyn FnMut(&str, Vec<u8>) -> bool,
    known: HashMap<String, Option<String>>,
    count: usize,
}

impl Files<'_> {
    fn fetch(&self, url: &str, to: Destination) -> Option<Response> {
        let req = Request::subresource(url, to, Some(self.page));
        let r = self.loader.request(&req).ok()?;
        r.ok().then_some(r)
    }

    /// Entrega `data` com um nome novo, parecido com o do endereço.
    fn store(&mut self, url: &str, ext: &str, data: Vec<u8>) -> Option<String> {
        if self.count >= MAX_FILES || data.len() > MAX_BODY {
            return None;
        }
        self.count += 1;
        let path = url.split(['?', '#']).next().unwrap_or("");
        let last = path.rsplit('/').next().unwrap_or("");
        let stem: String = last
            .rsplit_once('.')
            .map_or(last, |(s, _)| s)
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .take(40)
            .collect();
        let name = if stem.is_empty() || url.starts_with("data:") {
            format!("{}.{ext}", self.count)
        } else {
            format!("{}-{stem}.{ext}", self.count)
        };
        (self.put)(&name, data).then_some(name)
    }

    /// Imagem ou fonte: o nome dela na pasta, se veio.
    fn get(&mut self, url: &str) -> Option<String> {
        let url = url.split('#').next().unwrap_or("");
        if let Some(k) = self.known.get(url) {
            return k.clone();
        }
        let name = self.fetch(url, Destination::Image).and_then(|r| {
            let ext = kind_of(&r.body)?;
            self.store(url, ext, r.body)
        });
        self.known.insert(url.into(), name.clone());
        name
    }

    /// Uma folha de um arquivo, com as que ela importa dentro.
    fn sheet(&mut self, url: &str) -> Option<String> {
        if let Some(k) = self.known.get(url) {
            return k.clone();
        }
        let name = self.fetch(url, Destination::Style).and_then(|r| {
            let text = rush_engine::decode_text(&r.body, &r.content_type());
            // Dentro da pasta, os vizinhos não levam o nome dela.
            let css = format!("@charset \"utf-8\";\n{}", self.css(&text, url, ""));
            self.store(url, "css", css.into_bytes())
        });
        self.known.insert(url.into(), name.clone());
        name
    }

    /// Resolve os `@import` e troca cada `url()` pelo arquivo guardado.
    fn css(&mut self, css: &str, base: &str, prefix: &str) -> String {
        let flat = rush_engine::css::flatten(css, base, self.page, self.loader);
        // Primeiro busca; a troca só lê o que já se sabe.
        let urls = std::cell::RefCell::new(Vec::new());
        rush_css::absolute_urls(&flat, &|u| {
            urls.borrow_mut().push(u.to_string());
            None
        });
        for u in urls.into_inner() {
            self.get(&u);
        }
        rush_css::absolute_urls(&flat, &|u| {
            let (at, hash) = u.split_once('#').map_or((u, ""), |(a, h)| (a, h));
            let name = self.known.get(at)?.as_ref()?;
            Some(if hash.is_empty() {
                format!("{prefix}{name}")
            } else {
                format!("{prefix}{name}#{hash}")
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Site;

    impl ResourceLoader for Site {
        fn fetch(&self, url: &str) -> Result<Resource, String> {
            let (content_type, body): (&str, &[u8]) = match url {
                "https://a.test/i.png" | "https://a.test/css/f.png" => {
                    ("image/png", b"\x89PNG\r\n\x1a\nx")
                }
                "https://a.test/css/t.woff2" => ("font/woff2", b"wOF2x"),
                "https://a.test/css/a.css" => (
                    "text/css",
                    b"@import 'b.css';@font-face{font-family:T;src:url(t.woff2)}",
                ),
                "https://a.test/css/b.css" => ("text/css", b"p{background:url(f.png)}"),
                "https://a.test/mal.png" => ("image/png", b"MZ\x90"),
                _ => return Err(format!("sem {url}")),
            };
            Ok(Resource {
                url: url.into(),
                status: 200,
                content_type: content_type.into(),
                body: body.to_vec(),
            })
        }
        fn resolve(&self, base: &str, href: &str) -> Option<String> {
            rush_net::resolve_url(base, href)
        }
    }

    fn save(html: &str, texts: SheetTexts) -> (String, HashMap<String, Vec<u8>>) {
        let p = rush_engine::Page::from_html("https://a.test/pasta/p.html", html, &Site);
        let mut files = HashMap::new();
        let out = Copy::new(&p, texts, "p_arquivos", &Site).finish(&Site, &mut |n, d| {
            files.insert(n.to_string(), d);
            true
        });
        (out, files)
    }

    #[test]
    fn the_copy_brings_styles_images_and_fonts() {
        let (html, files) = save(
            "<!doctype html><head><base href='https://a.test/'>\
             <meta charset=latin1><meta http-equiv=refresh content='0;url=/x'>\
             <link rel=stylesheet href=css/a.css><link rel=preload href=x.js as=script>\
             <script>document.write('x')</script></head>\
             <body onload=f() style='background:url(i.png)'><img src=i.png srcset='i.png 2x' onerror=g()>\
             <img src=mal.png><a href=outra>o</a><a href='pasta/p.html#fim'>f</a>\
             <a href='javascript:x()'>j</a><noscript>n</noscript>",
            SheetTexts::default(),
        );
        for bad in [
            "<script",
            "onload",
            "onerror",
            "srcset",
            "javascript:",
            "<base",
            "refresh",
            "latin1",
            "preload",
            "noscript",
        ] {
            assert!(!html.contains(bad), "{bad}: {html}");
        }
        assert!(html.starts_with("<!DOCTYPE html><html><head><meta charset=\"utf-8\">"));
        assert!(html.contains("href=\"https://a.test/outra\""));
        assert!(html.contains("href=\"#fim\""));
        // O que não é imagem fica no site: aqui não vira arquivo.
        assert!(html.contains("src=\"https://a.test/mal.png\""));
        let of = |ext: &str| {
            let mut n: Vec<&String> = files.keys().filter(|n| n.ends_with(ext)).collect();
            n.sort();
            n
        };
        assert_eq!(
            (of("png").len(), of("woff2").len(), of("css").len()),
            (2, 1, 1)
        );
        let css = String::from_utf8(files[of("css")[0]].clone()).unwrap();
        assert!(html.contains(&format!("href=\"p_arquivos/{}\"", of("css")[0])));
        assert!(
            css.contains(&format!("url(\"{}\")", of("woff2")[0])),
            "{css}"
        );
        // A importada vem dentro, antes; o `@import`, depois dela, não vale.
        let (inner, import) = (css.find("-f.png\")"), css.find("@import"));
        assert!(
            inner.is_some() && (import.is_none() || inner < import),
            "{css}"
        );
        let i = of("png")
            .into_iter()
            .find(|n| n.ends_with("-i.png"))
            .unwrap();
        // Uma vez só, nos dois lugares.
        assert_eq!(
            html.matches(&format!("p_arquivos/{i}")).count(),
            2,
            "{html}"
        );
    }

    #[test]
    fn what_scripts_changed_in_the_styles_goes_along() {
        let html = "<head><style id=s>p{color:red}</style><style id=d>b{}</style></head><p>x";
        let p = rush_engine::Page::from_html("https://a.test/", html, &Site);
        let at = |id: &str| {
            let d = &p.doc;
            d.descendants(NodeId::ROOT)
                .find(|n| d.element(*n).is_some_and(|e| e.id() == Some(id)))
                .unwrap()
        };
        let texts = SheetTexts {
            edited: vec![(at("s"), "p{color:blue;content:'</style>'}".into())],
            disabled: vec![at("d")],
            adopted: "i{color:green}".into(),
        };
        let (out, _) = save(html, texts);
        assert!(out.contains("color:blue") && out.contains("i{color:green}"));
        assert!(!out.contains("color:red") && !out.contains("id=\"d\""));
        assert_eq!(out.matches("</style>").count(), 2, "{out}");
    }

    #[test]
    fn a_shadow_root_becomes_a_template() {
        let html = "<div><template shadowrootmode=open><b>dentro</b></template>fora</div>";
        let (out, _) = save(html, SheetTexts::default());
        let want = "<div><template shadowrootmode=\"open\"><b>dentro</b></template>fora</div>";
        assert!(out.contains(want), "{out}");
    }
}
