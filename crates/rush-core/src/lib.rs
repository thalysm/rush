//! Núcleo do navegador: regras de navegação independentes de interface e motor.
//!
//! `Tabs<C>` é genérico no conteúdo da aba, então este crate não depende do
//! motor de renderização nem da janela, e as regras de navegação podem ser
//! testadas isoladamente.

pub mod motion;

pub use motion::{FrameClock, SmoothScroll};

/// Histórico de uma aba (voltar/avançar).
#[derive(Clone, Debug, Default)]
pub struct History {
    entries: Vec<String>,
    index: usize,
}

impl History {
    pub fn current(&self) -> Option<&str> {
        self.entries.get(self.index).map(String::as_str)
    }

    /// Nova navegação: descarta o "avançar".
    pub fn push(&mut self, url: &str) {
        if self.current() == Some(url) {
            return;
        }
        if !self.entries.is_empty() {
            self.entries.truncate(self.index + 1);
        }
        self.entries.push(url.to_string());
        self.index = self.entries.len() - 1;
    }

    /// Substitui a entrada atual (ex.: URL final depois de redirecionamento).
    pub fn replace(&mut self, url: &str) {
        match self.entries.get_mut(self.index) {
            Some(e) => *e = url.to_string(),
            None => self.push(url),
        }
    }

    pub fn can_back(&self) -> bool {
        self.index > 0
    }

    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    pub fn back(&mut self) -> Option<&str> {
        if !self.can_back() {
            return None;
        }
        self.index -= 1;
        self.current()
    }

    pub fn forward(&mut self) -> Option<&str> {
        if !self.can_forward() {
            return None;
        }
        self.index += 1;
        self.current()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Entradas e posição atual (para gravar a sessão).
    pub fn entries(&self) -> (&[String], usize) {
        (&self.entries, self.index)
    }

    /// Histórico restaurado (sessão anterior). Posição fora da lista vai
    /// para a última entrada.
    pub fn from_entries(entries: Vec<String>, index: usize) -> History {
        let index = index.min(entries.len().saturating_sub(1));
        History { entries, index }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(pub u64);

#[derive(Debug)]
pub struct Tab<C> {
    pub id: TabId,
    pub history: History,
    pub title: String,
    pub loading: bool,
    /// Incrementado a cada navegação; respostas atrasadas de navegações antigas são descartadas.
    pub nav_seq: u64,
    pub scroll_y: f32,
    pub content: Option<C>,
}

impl<C> Tab<C> {
    pub fn url(&self) -> &str {
        self.history.current().unwrap_or("")
    }
}

#[derive(Debug)]
pub struct Tabs<C> {
    tabs: Vec<Tab<C>>,
    active: usize,
    next_id: u64,
}

impl<C> Default for Tabs<C> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
        }
    }
}

impl<C> Tabs<C> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Abre uma aba logo após a ativa e a torna ativa.
    pub fn open(&mut self) -> TabId {
        let id = TabId(self.next_id);
        self.next_id += 1;
        let tab = Tab {
            id,
            history: History::default(),
            title: "Nova aba".into(),
            loading: false,
            nav_seq: 0,
            scroll_y: 0.0,
            content: None,
        };
        let at = if self.tabs.is_empty() {
            0
        } else {
            self.active + 1
        };
        self.tabs.insert(at, tab);
        self.active = at;
        id
    }

    /// Fecha a aba. Retorna `false` se era a última (quem chama decide o que fazer).
    pub fn close(&mut self, id: TabId) -> bool {
        let Some(i) = self.index_of(id) else {
            return true;
        };
        if self.tabs.len() == 1 {
            return false;
        }
        self.tabs.remove(i);
        if self.active > i || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        true
    }

    pub fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn activate(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
        }
    }

    pub fn activate_next(&mut self, step: isize) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            self.active = (self.active as isize + step).rem_euclid(n) as usize;
        }
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active(&self) -> &Tab<C> {
        &self.tabs[self.active]
    }

    pub fn active_mut(&mut self) -> &mut Tab<C> {
        &mut self.tabs[self.active]
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab<C>> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Tab<C>> {
        self.tabs.iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Tab<C>> {
        self.tabs.iter_mut()
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }
}

const SCHEMES: &[&str] = &["http://", "https://", "file://", "about:", "data:"];

/// Codifica para a parte de busca de uma URL (`application/x-www-form-urlencoded`).
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Desfaz [`percent_encode`] (`+` vira espaço; UTF-8 inválido é trocado).
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// URL de busca padrão (versão HTML do DuckDuckGo, que funciona sem JavaScript).
pub fn search_url(query: &str) -> String {
    format!(
        "https://html.duckduckgo.com/html/?q={}",
        percent_encode(query)
    )
}

/// URL de busca de um modelo com `%s` no lugar dos termos.
pub fn search_url_with(template: &str, query: &str) -> String {
    template.replacen("%s", &percent_encode(query), 1)
}

/// Interpreta o que foi digitado na barra de endereço.
pub fn resolve_input(input: &str) -> String {
    resolve_input_with(input, search_url)
}

/// Como [`resolve_input`], com o buscador escolhido (`search` recebe os
/// termos e devolve a URL).
pub fn resolve_input_with(input: &str, search: impl Fn(&str) -> String) -> String {
    let s = input.trim();
    if s.is_empty() {
        return "about:home".into();
    }
    let lower = s.to_ascii_lowercase();
    if SCHEMES.iter().any(|p| lower.starts_with(p)) {
        return s.to_string();
    }
    // Caminho local do Windows (C:\...) ou Unix (/...).
    let b = s.as_bytes();
    if (b.len() > 2
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/'))
        || s.starts_with('/')
    {
        return format!("file:///{}", s.trim_start_matches('/').replace('\\', "/"));
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    let host_no_port = host.split(':').next().unwrap_or("");
    let looks_like_host = !s.contains(char::is_whitespace)
        && (host_no_port == "localhost"
            || host_no_port.parse::<std::net::Ipv4Addr>().is_ok()
            || (host_no_port.contains('.')
                && !host_no_port.starts_with('.')
                && !host_no_port.ends_with('.')
                && host_no_port.rsplit('.').next().is_some_and(|tld| {
                    tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())
                })));
    if looks_like_host {
        let scheme =
            if host_no_port == "localhost" || host_no_port.parse::<std::net::Ipv4Addr>().is_ok() {
                "http"
            } else {
                "https"
            };
        return format!("{scheme}://{s}");
    }
    search(s)
}

/// Texto curto para exibir uma URL (domínio, sem `www.`).
pub fn display_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = host.strip_prefix("www.").unwrap_or(host);
    if host.is_empty() {
        url
    } else {
        host
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_templates_and_percent_coding() {
        assert_eq!(
            search_url_with("https://www.google.com/search?q=%s", "rust & c++"),
            "https://www.google.com/search?q=rust+%26+c%2B%2B"
        );
        assert_eq!(percent_decode("rust+%26+c%2B%2B"), "rust & c++");
        assert_eq!(percent_decode(&percent_encode("ação/ü?")), "ação/ü?");
        assert_eq!(percent_decode("100%"), "100%");
        let go = |q: &str| format!("https://busca.test/?q={q}");
        assert_eq!(
            resolve_input_with("gatos fofos", go),
            "https://busca.test/?q=gatos fofos"
        );
        assert_eq!(resolve_input_with("exemplo.com", go), "https://exemplo.com");
        let mut h = History::from_entries(vec!["a".into(), "b".into()], 9);
        assert_eq!(h.entries(), (&["a".to_string(), "b".to_string()][..], 1));
        assert_eq!(h.back(), Some("a"));
    }

    #[test]
    fn history_back_forward() {
        let mut h = History::default();
        h.push("a");
        h.push("b");
        h.push("c");
        assert_eq!(h.back(), Some("b"));
        assert_eq!(h.back(), Some("a"));
        assert!(!h.can_back());
        assert_eq!(h.forward(), Some("b"));
        h.push("d");
        assert!(!h.can_forward(), "nova navegação descarta o avançar");
        assert_eq!(h.len(), 3);
        h.replace("d2");
        assert_eq!(h.current(), Some("d2"));
    }

    #[test]
    fn tabs_open_close() {
        let mut t: Tabs<()> = Tabs::new();
        let a = t.open();
        let b = t.open();
        let c = t.open();
        assert_eq!(t.active().id, c);
        t.activate(0);
        let d = t.open();
        assert_eq!(t.index_of(d), Some(1), "nova aba abre ao lado da ativa");
        assert!(t.close(d));
        assert_eq!(
            t.active().id,
            b,
            "ao fechar a ativa, a vizinha da direita assume"
        );
        assert!(t.close(a));
        assert!(t.close(b));
        assert!(!t.close(c), "a última aba não é fechada aqui");
        t.activate_next(1);
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn address_bar_input() {
        assert_eq!(resolve_input("example.com"), "https://example.com");
        assert_eq!(resolve_input("localhost:8080/x"), "http://localhost:8080/x");
        assert_eq!(resolve_input("https://a.b/c"), "https://a.b/c");
        assert_eq!(resolve_input("about:home"), "about:home");
        assert_eq!(
            resolve_input("rust lang"),
            "https://html.duckduckgo.com/html/?q=rust+lang"
        );
        assert_eq!(
            resolve_input("versão 1.0"),
            "https://html.duckduckgo.com/html/?q=vers%C3%A3o+1.0"
        );
        assert_eq!(resolve_input(r"C:\site\a.html"), "file:///C:/site/a.html");
        assert_eq!(
            resolve_input("arquivo.c"),
            search_url("arquivo.c"),
            "TLD de 1 letra é busca"
        );
    }

    #[test]
    fn host_display() {
        assert_eq!(
            display_host("https://www.rust-lang.org/learn"),
            "rust-lang.org"
        );
        assert_eq!(display_host("about:home"), "about:home");
    }
}
