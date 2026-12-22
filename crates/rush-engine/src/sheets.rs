//! Folhas de estilo já analisadas.
//!
//! As páginas de um site usam as mesmas folhas: na segunda, analisá-las de
//! novo atrasaria o primeiro quadro em dezenas de milissegundos. As regras
//! são repartidas (`Arc`), então devolver uma folha guardada não copia nada
//! que pese.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::{Mutex, OnceLock};

use rush_css::Stylesheet;

/// Texto CSS cujas folhas ficam guardadas, ao todo.
const MAX_BYTES: usize = 3 << 20;
/// Abaixo disto analisar custa quase nada.
const MIN_BYTES: usize = 1024;

struct Entry {
    hash: u64,
    len: usize,
    base: Box<str>,
    sheet: Stylesheet,
}

/// Da usada há mais tempo para a mais recente.
static CACHE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// A folha de `css`, guardada de antes ou feita por `make`. `base` separa as
/// cópias do mesmo texto que dão folhas diferentes (`url()` relativas).
pub fn parsed(css: &str, base: &str, make: impl FnOnce() -> Stylesheet) -> Stylesheet {
    if !(MIN_BYTES..=MAX_BYTES / 2).contains(&css.len()) {
        return make();
    }
    // Chave sorteada por processo: uma página não consegue montar um texto
    // que se passe por outro.
    static KEY: OnceLock<RandomState> = OnceLock::new();
    let hash = KEY.get_or_init(RandomState::new).hash_one(css);
    let is = |e: &Entry| e.hash == hash && e.len == css.len() && *e.base == *base;
    if let Ok(mut c) = CACHE.lock() {
        if let Some(i) = c.iter().position(is) {
            let e = c.remove(i);
            let sheet = e.sheet.clone();
            c.push(e);
            return sheet;
        }
    }
    let sheet = make();
    if let Ok(mut c) = CACHE.lock() {
        c.retain(|e| !is(e));
        c.push(Entry {
            hash,
            len: css.len(),
            base: base.into(),
            sheet: sheet.clone(),
        });
        let mut total: usize = c.iter().map(|e| e.len).sum();
        while total > MAX_BYTES {
            total -= c.remove(0).len;
        }
    }
    sheet
}

/// A parte de `base` que muda as `url()` de `css`: entre as páginas de uma
/// mesma pasta, só as que apontam para a própria página (`url(#id)`).
pub fn base_key<'a>(css: &str, base: &'a str) -> &'a str {
    let own = |rest: &str| {
        let r = rest.trim_start_matches([' ', '"', '\'']);
        r.starts_with(['#', '?', ')'])
    };
    if css.split("url(").skip(1).any(own) {
        return base;
    }
    let path = &base[..base.find(['?', '#']).unwrap_or(base.len())];
    &path[..path.rfind('/').map_or(path.len(), |i| i + 1)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn pages_of_a_folder_share_sheets() {
        let page = "https://a.test/wiki/Brasil?x=/1#y";
        assert_eq!(base_key("p{color:red}", page), "https://a.test/wiki/");
        assert_eq!(
            base_key("p{background:url(/i.png)}", page),
            "https://a.test/wiki/"
        );
        assert_eq!(base_key("p{background:url( '#g')}", page), page);
    }

    #[test]
    fn the_same_text_is_parsed_once_per_base() {
        let css = format!("p{{color:red}}/*{}*/", "x".repeat(MIN_BYTES));
        let make = || rush_css::parse_stylesheet(&css);
        let a = parsed(&css, "https://a.test/1.css", make);
        let b = parsed(&css, "https://a.test/1.css", || panic!("guardada"));
        assert!(Arc::ptr_eq(&a.rules, &b.rules));
        let c = parsed(&css, "https://a.test/2.css", make);
        assert!(!Arc::ptr_eq(&a.rules, &c.rules));
    }
}
