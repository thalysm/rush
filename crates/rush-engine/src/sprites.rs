//! Desenhos de outros arquivos: `<use href="icones.svg#nome">`.
//!
//! O arquivo é buscado uma vez e fica no documento da página
//! ([`rush_dom::Document::resource`]); quem desenha o `<svg>` tira o elemento
//! de lá. Como nos outros navegadores, só vale um arquivo da mesma origem.

use std::collections::HashSet;
use std::sync::Arc;

use rush_dom::{Document, NodeId};

use crate::{decode_in, same_origin, Destination, Page, Request, RequestMode, ResourceLoader};

/// Teto de arquivos por página e de bytes de cada um.
const MAX_FILES: usize = 32;
const MAX_BYTES: usize = 8 << 20;

/// Um arquivo de desenhos a buscar.
#[derive(Clone, Debug, PartialEq)]
pub struct SpriteRequest {
    /// Endereço como está na página: é por ele que o `<use>` o acha.
    pub file: String,
    pub url: String,
    pub referrer: String,
}

impl SpriteRequest {
    /// Identifica o pedido entre os já feitos pela página (como
    /// [`crate::FontRequest::key`]).
    pub fn key(&self) -> String {
        key(&self.file)
    }
}

fn key(file: &str) -> String {
    format!("use:{file}")
}

impl Page {
    /// Arquivos usados pela página que ainda não estão em `seen`.
    pub fn sprite_requests(
        &self,
        loader: &dyn ResourceLoader,
        seen: &HashSet<String>,
    ) -> Vec<SpriteRequest> {
        let mut out: Vec<SpriteRequest> = Vec::new();
        for n in self.doc.deep_nodes() {
            let Some((file, _)) = self.doc.element(n).and_then(rush_svg::outside) else {
                continue;
            };
            if out.iter().any(|r| r.file == file) || seen.contains(&key(file)) {
                continue;
            }
            let Some(url) = loader.resolve(self.base(), file) else {
                continue;
            };
            if same_origin(&url, &self.url) && out.len() < MAX_FILES {
                out.push(SpriteRequest {
                    file: file.to_string(),
                    url,
                    referrer: self.url.clone(),
                });
            }
        }
        out
    }

    /// Chegou um arquivo pedido: os `<svg>` que o usam são refeitos.
    pub fn add_sprite(&mut self, file: &str, sprite: Arc<Document>) {
        let doc = &self.doc;
        let mut users: Vec<NodeId> = Vec::new();
        for n in doc.deep_nodes() {
            let of = doc.element(n).and_then(rush_svg::outside);
            if !of.is_some_and(|(f, _)| f == file) {
                continue;
            }
            // O `<svg>` de fora é a caixa que a página pinta.
            let up = std::iter::successors(doc.parent(n), |&p| doc.parent(p));
            let svg = up.filter(|&p| doc.is_tag(p, "svg")).last();
            users.extend(svg.filter(|s| !users.contains(s)));
        }
        self.doc.set_resource(file, sprite, &users);
    }
}

/// Busca os arquivos, entregando cada um assim que chega.
pub fn fetch_sprites(
    reqs: &[SpriteRequest],
    loader: &dyn ResourceLoader,
    emit: &mut dyn FnMut(String, Arc<Document>),
) {
    for r in reqs {
        let mut req = Request::subresource(&r.url, Destination::Image, Some(&r.referrer));
        // Nem um redirecionamento leva a outra origem.
        req.mode = RequestMode::SameOrigin;
        let Ok(res) = loader.request(&req) else {
            continue;
        };
        let ct = res.content_type();
        if !res.ok() || res.body.len() > MAX_BYTES || !ct.to_ascii_lowercase().contains("xml") {
            continue;
        }
        let text = decode_in(&res.body, &ct, None).0;
        emit(r.file.clone(), Arc::new(rush_html::parse(&text)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Resource;

    struct Site;

    impl ResourceLoader for Site {
        fn fetch(&self, url: &str) -> Result<Resource, String> {
            let svg =
                "<?xml version='1.0'?><svg><symbol id='a'><path d='M0 0h1v1z'/></symbol></svg>";
            match url {
                "https://a.com/i.svg" => Ok(Resource {
                    url: url.into(),
                    status: 200,
                    content_type: "image/svg+xml".into(),
                    body: svg.into(),
                }),
                _ => Err("não existe".into()),
            }
        }

        fn resolve(&self, base: &str, href: &str) -> Option<String> {
            Some(match href.contains("://") {
                true => href.to_string(),
                false => format!("{}{href}", &base[..base.rfind('/')? + 1]),
            })
        }
    }

    #[test]
    fn sprites_come_from_the_same_origin_once() {
        let html = r##"<svg id=s><g><use href="i.svg#a"/><use href="i.svg#b"/></g></svg>
            <svg><use href="https://b.com/i.svg#a"/><use href="#c"/></svg>"##;
        let mut page = Page::from_html("https://a.com/", html, &Site);
        let mut seen = HashSet::new();
        let reqs = page.sprite_requests(&Site, &seen);
        assert_eq!(reqs.len(), 1, "{reqs:?}");
        let from = page.doc.journal_pos();
        fetch_sprites(&reqs, &Site, &mut |f, d| page.add_sprite(&f, d));
        assert!(page.doc.resource("i.svg").is_some());
        let svg = page.doc.find_element("svg").unwrap();
        let ch = page.doc.changes_since(from).unwrap();
        assert_eq!(ch, [rush_dom::Change::Subtree(svg)]);
        seen.extend(reqs.iter().map(SpriteRequest::key));
        assert!(page.sprite_requests(&Site, &seen).is_empty());
    }
}
