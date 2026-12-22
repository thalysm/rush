//! URLs `blob:` da página: os bytes ficam aqui, no processo da página, e os
//! carregadores respondem por eles sem ir à rede (imagens, scripts, folhas
//! de estilo e mídia apontando para `URL.createObjectURL`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::{Resource, Response};

/// Conteúdo de um `Blob` com URL.
#[derive(Clone, Debug)]
pub struct Blob {
    pub bytes: Arc<[u8]>,
    pub content_type: String,
}

fn table() -> &'static Mutex<HashMap<String, Blob>> {
    static T: OnceLock<Mutex<HashMap<String, Blob>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

pub fn put(url: &str, bytes: Vec<u8>, content_type: &str) {
    if let Ok(mut t) = table().lock() {
        t.insert(
            url.to_string(),
            Blob {
                bytes: bytes.into(),
                content_type: content_type.to_string(),
            },
        );
    }
}

pub fn get(url: &str) -> Option<Blob> {
    table().lock().ok()?.get(url).cloned()
}

pub fn remove(url: &str) {
    if let Ok(mut t) = table().lock() {
        t.remove(url);
    }
}

/// `None`: não é uma URL `blob:`. Um blob revogado é erro de rede.
pub fn resource(url: &str) -> Option<Result<Resource, String>> {
    if !url.starts_with("blob:") {
        return None;
    }
    let key = url.split('#').next().unwrap_or(url);
    Some(match get(key) {
        Some(b) => Ok(Resource {
            url: url.to_string(),
            status: 200,
            content_type: b.content_type,
            body: b.bytes.to_vec(),
        }),
        None => Err(format!("blob inexistente: {url}")),
    })
}

/// Como [`resource`], em forma de resposta completa.
pub fn response(url: &str) -> Option<Result<Response, String>> {
    resource(url).map(|r| r.map(Response::from_resource))
}

/// As URLs criadas por uma página: somem com ela.
#[derive(Default)]
pub struct Owned(Vec<String>);

impl Owned {
    pub fn put(&mut self, url: &str, bytes: Vec<u8>, content_type: &str) {
        put(url, bytes, content_type);
        self.0.push(url.to_string());
    }

    pub fn remove(&mut self, url: &str) {
        remove(url);
        self.0.retain(|u| u != url);
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        for u in &self.0 {
            remove(u);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn some_com_a_pagina() {
        let u = "blob:https://exemplo.test/1";
        let mut o = Owned::default();
        o.put(u, b"abc".to_vec(), "text/plain");
        assert_eq!(resource(u).unwrap().unwrap().body, b"abc");
        assert!(resource("https://exemplo.test/").is_none());
        drop(o);
        assert!(resource(u).unwrap().is_err());
    }
}
