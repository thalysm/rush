//! Atalhos de busca da barra de endereço: `yt gatos` busca no YouTube, e
//! `@favoritos`, `@historico` e `@abas` procuram só no que é da pessoa.

use super::fold;
use crate::json::Json;

/// Onde procurar, escolhido por um atalho.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Num site, com o endereço de busca dele.
    Site(Keyword),
    /// No que há neste computador.
    Local(Local),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Local {
    Bookmarks,
    History,
    Tabs,
}

/// Um atalho de busca das configurações.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keyword {
    /// O que se digita (`yt`).
    pub key: String,
    /// O nome que aparece (`YouTube`).
    pub name: String,
    /// Modelo do endereço, com `%s`.
    pub url: String,
}

/// Atalhos guardados.
pub const MAX: usize = 60;

const LOCALS: [(Local, &str, &str, &[&str]); 3] = [
    (Local::Bookmarks, "@favoritos", "Favoritos", &["@bookmarks"]),
    (Local::History, "@historico", "Histórico", &["@history"]),
    (Local::Tabs, "@abas", "Abas", &["@tabs"]),
];

impl Local {
    fn row(self) -> &'static (Local, &'static str, &'static str, &'static [&'static str]) {
        LOCALS.iter().find(|l| l.0 == self).unwrap_or(&LOCALS[0])
    }

    /// O que se digita para entrar nele.
    pub fn key(self) -> &'static str {
        self.row().1
    }
}

impl Scope {
    pub fn name(&self) -> &str {
        match self {
            Scope::Site(k) => &k.name,
            Scope::Local(l) => l.row().2,
        }
    }

    pub fn key(&self) -> &str {
        match self {
            Scope::Site(k) => &k.key,
            Scope::Local(l) => l.key(),
        }
    }

    /// O convite na lista.
    pub fn invite(&self) -> String {
        match self {
            Scope::Site(k) => format!("Buscar em {}", k.name),
            Scope::Local(Local::Bookmarks) => "Procurar nos favoritos".into(),
            Scope::Local(Local::History) => "Procurar no histórico".into(),
            Scope::Local(Local::Tabs) => "Procurar nas abas abertas".into(),
        }
    }
}

impl Keyword {
    pub fn new(key: &str, name: &str, url: &str) -> Keyword {
        Keyword {
            key: key.into(),
            name: name.into(),
            url: url.into(),
        }
    }

    /// Lê das configurações; o que não serve não entra.
    pub fn read(j: &Json) -> Option<Keyword> {
        let k = Keyword::new(j.get_str("key")?, j.get_str("name")?, j.get_str("url")?);
        let name = k.name.trim();
        // Um atalho não pode passar por um endereço, nem por `@favoritos`.
        let key_ok = (1..=20).contains(&k.key.chars().count())
            && !k
                .key
                .contains(|c: char| c.is_whitespace() || c.is_control() || "./:\\?#".contains(c))
            && local(&k.key).is_none();
        let name_ok = name == k.name
            && (1..=40).contains(&name.chars().count())
            && !name.contains(char::is_control);
        (key_ok && name_ok && crate::settings::search_template_ok(&k.url)).then_some(k)
    }

    pub fn json(&self) -> Json {
        Json::obj()
            .with("key", self.key.as_str())
            .with("name", self.name.as_str())
            .with("url", self.url.as_str())
    }

    /// O endereço da busca por `q`; sem nada, o começo do site.
    pub fn search(&self, q: &str) -> String {
        if q.trim().is_empty() {
            let (scheme, rest) = self.url.split_once("://").unwrap_or(("https", &self.url));
            let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
            return format!("{scheme}://{host}/");
        }
        rush_core::search_url_with(&self.url, q.trim())
    }
}

/// Os que vêm de fábrica.
pub fn defaults() -> Vec<Keyword> {
    [
        (
            "yt",
            "YouTube",
            "https://www.youtube.com/results?search_query=%s",
        ),
        (
            "w",
            "Wikipédia",
            "https://pt.wikipedia.org/w/index.php?search=%s",
        ),
    ]
    .map(|(k, n, u)| Keyword::new(k, n, u))
    .to_vec()
}

fn local(word: &str) -> Option<Local> {
    let w = fold(word);
    LOCALS
        .iter()
        .find(|(_, key, _, more)| *key == w || more.contains(&w.as_str()))
        .map(|l| l.0)
}

/// O atalho que `word` é, por inteiro.
pub fn find(word: &str, list: &[Keyword]) -> Option<Scope> {
    if let Some(l) = local(word) {
        return Some(Scope::Local(l));
    }
    let w = fold(word);
    let k = list.iter().find(|k| !w.is_empty() && fold(&k.key) == w)?;
    Some(Scope::Site(k.clone()))
}

/// `yt gatos` → YouTube e `gatos`. O atalho precisa de um espaço depois.
pub fn split<'a>(text: &'a str, list: &[Keyword]) -> Option<(Scope, &'a str)> {
    let t = text.trim_start();
    let end = t.find(char::is_whitespace)?;
    Some((find(&t[..end], list)?, t[end..].trim_start()))
}

/// Os locais que `text` começa a escrever (`@`, `@fa`).
pub fn starting(text: &str) -> Vec<Local> {
    let t = fold(text.trim());
    if !t.starts_with('@') {
        return Vec::new();
    }
    let hit = |keys: &[&str], key: &str| key.starts_with(&t) || keys.iter().any(|k| *k == t);
    LOCALS
        .iter()
        .filter(|l| hit(l.3, l.1))
        .map(|l| l.0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_needs_a_space_and_the_whole_word() {
        let list = defaults();
        let of = |t: &'static str| split(t, &list).map(|(s, q)| (s.name().to_string(), q));
        assert_eq!(
            of("yt gatos fofos"),
            Some(("YouTube".into(), "gatos fofos"))
        );
        assert_eq!(of("  YT  gatos"), Some(("YouTube".into(), "gatos")));
        assert_eq!(of("yt "), Some(("YouTube".into(), "")));
        assert_eq!(of("@histórico banco"), Some(("Histórico".into(), "banco")));
        assert_eq!(of("@tabs x"), Some(("Abas".into(), "x")));
        for t in ["yt", "ytx gatos", "gatos yt", "", "@fav x"] {
            assert_eq!(of(t), None, "{t}");
        }
        assert_eq!(starting("@").len(), 3);
        assert_eq!(starting("@HIS"), [Local::History]);
        assert!(starting("fav").is_empty() && starting("@joana").is_empty());
    }

    #[test]
    fn the_search_goes_to_the_site() {
        let yt = &defaults()[0];
        assert_eq!(
            yt.search("ação & reação"),
            "https://www.youtube.com/results?search_query=a%C3%A7%C3%A3o+%26+rea%C3%A7%C3%A3o"
        );
        assert_eq!(yt.search("  "), "https://www.youtube.com/");
    }

    #[test]
    fn bad_shortcuts_do_not_get_in() {
        let ok = |key: &str, name: &str, url: &str| {
            let j = Keyword::new(key, name, url).json();
            Keyword::read(&j).is_some()
        };
        assert!(ok("g", "GitHub", "https://github.com/search?q=%s"));
        for (key, name, url) in [
            ("", "x", "https://a.test/%s"),
            ("a b", "x", "https://a.test/%s"),
            ("a.com", "x", "https://a.test/%s"),
            ("@favoritos", "x", "https://a.test/%s"),
            ("x", " ", "https://a.test/%s"),
            ("x", "x", "https://a.test/"),
            ("x", "x", "javascript:alert(%s)"),
        ] {
            assert!(!ok(key, name, url), "{key} {url}");
        }
    }
}
