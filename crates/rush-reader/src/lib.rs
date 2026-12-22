//! Modo leitura: acha o artigo de uma página e o devolve como HTML limpo.
//!
//! O algoritmo é próprio e tem três passos:
//!
//! 1. **Descarte.** Navegação, rodapés, formulários, blocos escondidos,
//!    comentários, compartilhamento, "leia também" e afins saem pelo elemento,
//!    pelo `role` e pelas palavras das classes e do id.
//! 2. **Peso.** Cada bloco de texto vale o quanto parece prosa: tamanho,
//!    pontuação e pouca parte dentro de links. O peso sobe para os
//!    ancestrais, sem decair.
//! 3. **Descida.** Do `<body>`, desce para o filho que guarda a maior parte do
//!    peso e para quando ele se divide: ali está o artigo.
//!
//! A saída é escrita do zero a partir de uma lista fechada de elementos e
//! atributos ([`clean`]). Nada do documento original passa cru: sem scripts, estilos,
//! manipuladores de evento nem endereços que não sejam `http(s)`.

mod clean;
mod meta;
mod score;
#[cfg(test)]
mod tests;

use rush_dom::Document;

/// Palavras por minuto numa leitura comum de texto na tela.
const WORDS_PER_MINUTE: u32 = 220;
/// Ideogramas por minuto (chinês e japonês).
const CJK_PER_MINUTE: u32 = 450;

/// Artigo extraído.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Article {
    pub title: String,
    pub byline: String,
    pub site: String,
    /// Data de publicação como o site a escreveu (de preferência ISO 8601).
    pub published: String,
    /// Idioma do documento (`pt-BR`), ou vazio.
    pub lang: String,
    pub rtl: bool,
    /// Resumo do próprio site (linha fina), quando não repete o texto.
    pub excerpt: String,
    /// Corpo em HTML limpo.
    pub html: String,
    pub words: u32,
    pub minutes: u32,
}

/// Resolve um endereço relativo ao documento.
pub type Resolve<'a> = &'a dyn Fn(&str) -> Option<String>;

/// A página parece um artigo? (Uma passada pela árvore; decide se o ícone
/// aparece.)
pub fn readable(doc: &Document, url: &str) -> bool {
    // A raiz de um site é uma capa.
    let rest = url.split_once("://").map_or(url, |p| p.1);
    let path = rest.find('/').map_or("", |i| &rest[i + 1..]);
    if path.split(['?', '#']).next().unwrap_or("").is_empty() && !path.contains('?') {
        return false;
    }
    let hint = dated(path) || declared(doc);
    score::Scores::new(doc)
        .article(hint)
        .is_some_and(|a| a.confident)
}

/// Data no caminho (`/2024/11/28/`, `/2026/12/`), como nos blogs e jornais.
fn dated(path: &str) -> bool {
    let num = |s: &str, lo: u32, hi: u32| s.parse().is_ok_and(|n: u32| (lo..=hi).contains(&n));
    let p: Vec<&str> = path.split('/').collect();
    p.windows(3)
        .any(|w| num(w[0], 1990, 2100) && num(w[1], 1, 12) && !w[2].is_empty())
}

/// `<meta property="og:type" content="article">`.
fn declared(doc: &Document) -> bool {
    (0..doc.len() as u32)
        .filter_map(|i| doc.element(rush_dom::NodeId(i)))
        .any(|e| {
            &*e.tag == "meta"
                && e.attr("property") == Some("og:type")
                && e.attr("content") == Some("article")
        })
}

/// Extrai o artigo. `None` se a página não tem texto corrido que chegue.
pub fn extract(doc: &Document, resolve: Resolve) -> Option<Article> {
    let scores = score::Scores::new(doc);
    let found = scores.article(false)?;
    let mut art = meta::read(doc, found.root);
    let out = clean::write(doc, &scores, found.root, &art.title, resolve);
    if out.chars < 200 {
        return None;
    }
    art.html = out.html;
    art.words = out.words;
    art.minutes = (out.words.div_ceil(WORDS_PER_MINUTE) + out.cjk.div_ceil(CJK_PER_MINUTE)).max(1);
    if !art.excerpt.is_empty() && repeats(&out.head, &art.excerpt) {
        art.excerpt.clear();
    }
    Some(art)
}

/// O começo do texto já diz o resumo?
fn repeats(head: &str, excerpt: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .take(60)
            .collect()
    };
    let e = norm(excerpt);
    let h: String = head
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    e.len() < 12 || h.contains(&e)
}
