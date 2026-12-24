//! Núcleo do navegador: regras de navegação independentes de interface e motor.
//!
//! `Tabs<C>` é genérico no conteúdo da aba, então este crate não depende do
//! motor de renderização nem da janela, e as regras de navegação podem ser
//! testadas isoladamente.

pub mod motion;

use std::sync::atomic::{AtomicU64, Ordering};

pub use motion::{FrameClock, SmoothScroll};

/// Entradas que uma aba guarda.
const MAX_ENTRIES: usize = 100;

/// Uma entrada do histórico além do endereço.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Entry {
    /// A navegação que criou o documento dela. Entradas com o mesmo número
    /// (as do `pushState` e as de `#âncora`) se alcançam sem carregar nada.
    /// 0: ainda não carregada (sessão restaurada).
    pub doc: u64,
    /// Rolagem ao sair dela.
    pub scroll: f32,
}

/// Histórico de uma aba (voltar/avançar).
///
/// `index` é para onde a aba vai; `shown`, a entrada do documento na tela.
/// Só diferem com uma navegação em andamento, que a pessoa pode desistir de
/// fazer e durante a qual a página antiga ainda mexe na entrada dela.
#[derive(Clone, Debug, Default)]
pub struct History {
    urls: Vec<String>,
    /// Na mesma ordem de `urls`.
    entries: Vec<Entry>,
    index: usize,
    shown: usize,
    /// Endereço do documento na tela (o de `urls` já pode ser o do que vem).
    shown_url: String,
}

impl History {
    pub fn current(&self) -> Option<&str> {
        self.urls.get(self.index).map(String::as_str)
    }

    /// Nova navegação: descarta o "avançar". Para o endereço que já está
    /// aberto, fica a mesma entrada, que abre do começo.
    pub fn push(&mut self, url: &str) {
        if self.current() == Some(url) {
            self.entries[self.index].scroll = 0.0;
            return;
        }
        // A que estava a caminho nunca apareceu: "voltar" não passa por ela.
        if self.leaving() {
            self.cancel();
        }
        if !self.urls.is_empty() {
            self.urls.truncate(self.index + 1);
            self.entries.truncate(self.index + 1);
        }
        self.insert(self.urls.len(), url, Entry::default());
        self.index = self.urls.len() - 1;
    }

    /// Entrada nova do documento na tela (`history.pushState`, `#âncora`),
    /// mesmo com o endereço igual. Se outra navegação está a caminho, entra
    /// antes dela.
    pub fn push_state(&mut self, url: &str) {
        let doc = self.entries.get(self.shown).map_or(0, |e| e.doc);
        let pending = self.index != self.shown;
        if !pending {
            self.urls.truncate(self.shown + 1);
            self.entries.truncate(self.shown + 1);
        }
        let at = (self.shown + 1).min(self.urls.len());
        self.insert(at, url, Entry { doc, scroll: 0.0 });
        if !pending {
            self.index = self.shown + 1;
        } else if self.index >= at {
            self.index += 1;
        }
        self.shown += 1;
        self.shown_url = url.to_string();
        self.trim();
    }

    fn insert(&mut self, at: usize, url: &str, e: Entry) {
        self.urls.insert(at, url.to_string());
        self.entries.insert(at, e);
    }

    /// Descarta as entradas mais antigas além do limite.
    fn trim(&mut self) {
        let extra = self.urls.len().saturating_sub(MAX_ENTRIES);
        let extra = extra.min(self.index).min(self.shown);
        self.urls.drain(..extra);
        self.entries.drain(..extra);
        self.index -= extra;
        self.shown -= extra;
    }

    /// O documento da navegação `doc` está na tela, na entrada atual.
    pub fn commit(&mut self, doc: u64) {
        if let Some(e) = self.entries.get_mut(self.index) {
            e.doc = doc;
        }
        self.shown = self.index;
        self.shown_url = self.current().unwrap_or("").to_string();
        self.trim();
    }

    /// Endereço do documento na tela.
    pub fn shown_url(&self) -> &str {
        &self.shown_url
    }

    /// O documento na tela trocou de endereço (`history.replaceState`).
    pub fn replace_shown(&mut self, url: &str) {
        if let Some(e) = self.urls.get_mut(self.shown) {
            if *e == self.shown_url {
                *e = url.to_string();
            }
        }
        self.shown_url = url.to_string();
    }

    /// Guarda onde estava o documento na tela.
    pub fn save_scroll(&mut self, y: f32) {
        if let Some(e) = self.entries.get_mut(self.shown) {
            e.scroll = y;
        }
    }

    /// Há outra navegação a caminho da entrada atual.
    pub fn leaving(&self) -> bool {
        self.index != self.shown
    }

    /// Desiste da navegação em andamento: volta à entrada na tela.
    pub fn cancel(&mut self) {
        if self.shown_url.is_empty() {
            return;
        }
        // A que ela criou, no fim da lista, nunca abriu.
        if self.index == self.shown + 1 && self.entry().doc == 0 && !self.can_forward() {
            self.urls.pop();
            self.entries.pop();
        }
        self.index = self.shown;
        if let Some(u) = self.urls.get_mut(self.shown) {
            u.clone_from(&self.shown_url);
        }
    }

    /// Anda `delta` passos dentro do documento na tela, desistindo da
    /// navegação em andamento. Devolve quantos passos o próprio documento dá;
    /// `None`: a entrada de lá não é dele (ou não há), nada mudou.
    pub fn go_within(&mut self, delta: i32) -> Option<i32> {
        let (_, to) = self.peek(delta)?;
        let doc = self.entries.get(self.shown)?.doc;
        if doc == 0 || to.doc != doc {
            return None;
        }
        let to = self.index.checked_add_signed(delta as isize)?;
        let steps = to as i32 - self.shown as i32;
        if let Some(u) = self.urls.get_mut(self.shown) {
            u.clone_from(&self.shown_url);
        }
        self.index = to;
        self.shown = to;
        self.shown_url.clone_from(&self.urls[to]);
        Some(steps)
    }

    /// Substitui a entrada atual (ex.: URL final depois de redirecionamento).
    pub fn replace(&mut self, url: &str) {
        match self.urls.get_mut(self.index) {
            Some(e) => *e = url.to_string(),
            None => self.push(url),
        }
    }

    /// Outra página no lugar da entrada atual (`location.replace`): abre do
    /// começo.
    pub fn replace_page(&mut self, url: &str) {
        self.replace(url);
        if let Some(e) = self.entries.get_mut(self.index) {
            e.scroll = 0.0;
        }
    }

    /// A entrada atual.
    pub fn entry(&self) -> Entry {
        self.entries.get(self.index).copied().unwrap_or_default()
    }

    /// A entrada do documento na tela.
    pub fn shown_entry(&self) -> Entry {
        self.entries.get(self.shown).copied().unwrap_or_default()
    }

    /// A entrada a `delta` passos daqui.
    pub fn peek(&self, delta: i32) -> Option<(&str, Entry)> {
        let i = self.index.checked_add_signed(delta as isize)?;
        Some((self.urls.get(i)?, self.entries[i]))
    }

    /// Anda `delta` passos; `false` se não há entrada lá.
    pub fn go(&mut self, delta: i32) -> bool {
        if self.peek(delta).is_none() {
            return false;
        }
        self.index = self.index.saturating_add_signed(delta as isize);
        true
    }

    pub fn can_back(&self) -> bool {
        self.index > 0
    }

    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.urls.len()
    }

    /// Quantas entradas há antes e depois da atual.
    pub fn around(&self) -> (usize, usize) {
        (self.index, self.urls.len().saturating_sub(self.index + 1))
    }

    pub fn back(&mut self) -> Option<&str> {
        self.go(-1).then_some(())?;
        self.current()
    }

    pub fn forward(&mut self) -> Option<&str> {
        self.go(1).then_some(())?;
        self.current()
    }

    pub fn len(&self) -> usize {
        self.urls.len()
    }

    pub fn is_empty(&self) -> bool {
        self.urls.is_empty()
    }

    /// Endereços e posição atual (para gravar a sessão).
    pub fn entries(&self) -> (&[String], usize) {
        (&self.urls, self.index)
    }

    /// A rolagem de cada entrada. `shown`: a do documento na tela, se ele
    /// está carregado.
    pub fn scrolls(&self, shown: Option<f32>) -> Vec<f32> {
        let mut out: Vec<f32> = self.entries.iter().map(|e| e.scroll).collect();
        if let (Some(y), Some(e)) = (shown, out.get_mut(self.shown)) {
            *e = y;
        }
        out
    }

    /// Com a rolagem que cada entrada tinha.
    pub fn with_scrolls(mut self, scrolls: &[f32]) -> History {
        for (e, y) in self.entries.iter_mut().zip(scrolls) {
            e.scroll = *y;
        }
        self
    }

    /// Histórico restaurado (sessão anterior). Posição fora da lista vai
    /// para a última entrada.
    pub fn from_entries(urls: Vec<String>, index: usize) -> History {
        let index = index.min(urls.len().saturating_sub(1));
        History {
            entries: vec![Entry::default(); urls.len()],
            urls,
            index,
            shown: index,
            shown_url: String::new(),
        }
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
    /// Aba fixada: só o ícone, no topo, em todos os espaços de trabalho.
    pub pinned: bool,
    /// Som silenciado pela pessoa.
    pub muted: bool,
    /// A página está tocando som agora (ícone de alto-falante).
    pub audible: bool,
    /// Espaço de trabalho (grupo de abas) a que pertence.
    pub group: u64,
}

impl<C> Tab<C> {
    pub fn url(&self) -> &str {
        self.history.current().unwrap_or("")
    }
}

/// Números de aba únicos no processo: a aba guarda o seu ao mudar de janela.
static NEXT_TAB: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub struct Tabs<C> {
    tabs: Vec<Tab<C>>,
    active: usize,
    /// Espaço de trabalho visível: só as abas dele (e as fixadas) aparecem.
    group: u64,
    /// Última aba ativa de cada espaço, para voltar a ela ao trocar.
    last_active: Vec<(u64, TabId)>,
}

impl<C> Default for Tabs<C> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active: 0,
            group: 0,
            last_active: Vec::new(),
        }
    }
}

impl<C> Tabs<C> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Abre uma aba logo após a ativa e a torna ativa.
    pub fn open(&mut self) -> TabId {
        let id = TabId(NEXT_TAB.fetch_add(1, Ordering::Relaxed));
        let tab = Tab {
            id,
            history: History::default(),
            title: "Nova aba".into(),
            loading: false,
            nav_seq: 0,
            scroll_y: 0.0,
            content: None,
            pinned: false,
            muted: false,
            audible: false,
            group: self.group,
        };
        // Abas novas nunca entram no meio das fixadas.
        let at = if self.tabs.is_empty() {
            0
        } else {
            (self.active + 1).max(self.pinned_count())
        };
        self.tabs.insert(at, tab);
        self.active = at;
        id
    }

    /// Quantas abas fixadas há (elas ficam sempre no começo da lista).
    pub fn pinned_count(&self) -> usize {
        self.tabs.iter().take_while(|t| t.pinned).count()
    }

    /// A aba aparece no espaço de trabalho atual?
    pub fn is_visible(&self, tab: &Tab<C>) -> bool {
        tab.pinned || tab.group == self.group
    }

    /// Índices das abas visíveis, na ordem da lista.
    pub fn visible_indices(&self) -> Vec<usize> {
        (0..self.tabs.len())
            .filter(|&i| self.is_visible(&self.tabs[i]))
            .collect()
    }

    /// Move a aba `id` para a posição `to` (na lista inteira). Fixadas ficam
    /// entre as fixadas e as outras depois delas. A aba ativa continua ativa.
    pub fn move_tab(&mut self, id: TabId, to: usize) -> bool {
        let Some(from) = self.index_of(id) else {
            return false;
        };
        let active = self.tabs[self.active].id;
        let tab = self.tabs.remove(from);
        let pins = self.pinned_count();
        let to = if tab.pinned {
            to.min(pins)
        } else {
            to.clamp(pins, self.tabs.len())
        };
        self.tabs.insert(to, tab);
        self.active = self.index_of(active).unwrap_or(0);
        from != to
    }

    /// Fixa ou solta uma aba. Fixar leva para o fim das fixadas; soltar,
    /// para logo depois delas.
    pub fn set_pinned(&mut self, id: TabId, pinned: bool) {
        let Some(i) = self.index_of(id) else { return };
        if self.tabs[i].pinned == pinned {
            return;
        }
        let pins = self.pinned_count();
        self.tabs[i].pinned = pinned;
        // A aba solta continua no espaço que está à vista.
        if !pinned {
            self.tabs[i].group = self.group;
        }
        let to = if pinned { pins } else { pins - 1 };
        self.move_tab(id, to);
    }

    /// Espaço de trabalho atual.
    pub fn group(&self) -> u64 {
        self.group
    }

    /// Mostra outro espaço de trabalho e volta à última aba ativa dele.
    /// Devolve `false` se o espaço não tem abas (quem chama abre uma).
    pub fn switch_group(&mut self, group: u64) -> bool {
        if !self.tabs.is_empty() {
            let cur = self.tabs[self.active].id;
            self.remember_active(cur);
        }
        self.group = group;
        let remembered = self
            .last_active
            .iter()
            .find(|(g, _)| *g == group)
            .and_then(|(_, id)| self.index_of(*id))
            .filter(|&i| self.tabs[i].group == group || self.tabs[i].pinned);
        let first =
            (0..self.tabs.len()).find(|&i| self.tabs[i].group == group && !self.tabs[i].pinned);
        match remembered.or(first) {
            Some(i) => {
                self.active = i;
                true
            }
            None => false,
        }
    }

    fn remember_active(&mut self, id: TabId) {
        let g = self.group;
        self.last_active.retain(|(x, _)| *x != g);
        self.last_active.push((g, id));
    }

    /// Passa a aba para outro espaço de trabalho (solta se fixada).
    pub fn set_group(&mut self, id: TabId, group: u64) {
        if let Some(t) = self.get_mut(id) {
            t.group = group;
        }
        if self.tabs.iter().any(|t| t.id == id && t.pinned) {
            self.set_pinned(id, false);
            if let Some(t) = self.get_mut(id) {
                t.group = group;
            }
        }
        self.fix_active();
    }

    /// Ativa uma aba visível perto da ativa, se a ativa saiu de vista.
    fn fix_active(&mut self) {
        if self.tabs.is_empty() || self.is_visible(&self.tabs[self.active]) {
            return;
        }
        let vis = self.visible_indices();
        if let Some(&i) = vis
            .iter()
            .find(|&&i| i > self.active)
            .or_else(|| vis.iter().rev().find(|&&i| i < self.active))
        {
            self.active = i;
        }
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
        self.fix_active();
        true
    }

    /// Tira a aba da lista com tudo dentro (vai para outra janela). Ao
    /// contrário de [`Tabs::close`], vale também para a última: a lista
    /// fica vazia e quem chama fecha a janela.
    pub fn take(&mut self, id: TabId) -> Option<Tab<C>> {
        let i = self.index_of(id)?;
        let tab = self.tabs.remove(i);
        if self.active > i || (self.active >= self.tabs.len() && self.active > 0) {
            self.active -= 1;
        }
        self.fix_active();
        Some(tab)
    }

    /// Recebe uma aba de outra janela na posição `at` da lista (`None`:
    /// depois da ativa), no espaço de trabalho à vista, e a torna ativa.
    pub fn adopt(&mut self, mut tab: Tab<C>, at: Option<usize>) {
        tab.group = self.group;
        let pins = self.pinned_count();
        let at = match at {
            _ if self.tabs.is_empty() => 0,
            Some(i) if tab.pinned => i.min(pins),
            Some(i) => i.clamp(pins, self.tabs.len()),
            None if tab.pinned => pins,
            None => (self.active + 1).max(pins),
        };
        self.tabs.insert(at, tab);
        self.active = at;
    }

    pub fn get(&self, id: TabId) -> Option<&Tab<C>> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// A aba na posição `i` da lista inteira.
    pub fn at(&self, i: usize) -> Option<&Tab<C>> {
        self.tabs.get(i)
    }

    pub fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn activate(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
        }
    }

    /// Próxima (ou anterior) aba visível, dando a volta.
    pub fn activate_next(&mut self, step: isize) {
        let vis = self.visible_indices();
        let n = vis.len() as isize;
        if n == 0 {
            return;
        }
        let pos = vis.iter().position(|&i| i == self.active).unwrap_or(0) as isize;
        self.active = vis[(pos + step).rem_euclid(n) as usize];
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
                    tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic)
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
    // `https://banco.com@golpe.test`: o site é o que vem depois do `@`.
    let host = host.rsplit('@').next().unwrap_or(host);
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
    fn a_tab_moves_between_windows_with_its_id_and_content() {
        let mut a: Tabs<&str> = Tabs::new();
        let mut b: Tabs<&str> = Tabs::new();
        let a1 = a.open();
        let a2 = a.open();
        let b1 = b.open();
        let b2 = b.open();
        assert!(![a1, a2].contains(&b1), "ids únicos entre janelas");
        a.get_mut(a2).unwrap().content = Some("vivo");
        a.get_mut(a2).unwrap().group = 9;
        b.set_pinned(b1, true);
        let t = a.take(a2).unwrap();
        assert_eq!((a.len(), a.active().id), (1, a1));
        b.adopt(t, Some(0));
        // Nunca antes das fixadas; ativa e no espaço da janela nova.
        assert_eq!(b.index_of(a2), Some(1));
        assert_eq!(b.active().id, a2);
        assert_eq!(b.active().content, Some("vivo"));
        assert_eq!(b.active().group, b.group());
        assert_eq!(b.index_of(b2), Some(2));
        // A última aba também sai (a janela fecha).
        assert!(a.take(a1).is_some());
        assert!(a.is_empty() && a.take(a1).is_none());
        a.adopt(b.take(b2).unwrap(), None);
        assert_eq!(a.active().id, b2);
    }

    #[test]
    fn an_address_that_never_opened_is_not_in_the_way_back() {
        let mut h = History::default();
        h.push("https://a.test/");
        h.commit(1);
        // Demorou, e a pessoa pediu outro endereço.
        h.push("https://lento.test/");
        h.push("https://b.test/");
        h.commit(3);
        assert_eq!(h.len(), 2);
        assert_eq!(h.back(), Some("https://a.test/"));
        h.commit(4);
        // Avançando, mudou de ideia: o que havia à frente sai.
        assert!(h.go(1));
        h.push("https://c.test/");
        h.commit(6);
        assert_eq!(h.entries().0, ["https://a.test/", "https://c.test/"]);
    }

    #[test]
    fn a_restored_history_keeps_the_scroll_of_each_entry() {
        let mut h = History::default();
        h.push("https://a.test/");
        h.commit(1);
        h.save_scroll(300.0);
        h.push("https://b.test/");
        h.commit(2);
        assert_eq!(h.scrolls(Some(40.0)), [300.0, 40.0]);
        let (urls, i) = h.entries();
        let mut r = History::from_entries(urls.to_vec(), i).with_scrolls(&h.scrolls(Some(40.0)));
        assert_eq!(r.entry().scroll, 40.0);
        r.back();
        assert_eq!(r.entry().scroll, 300.0);
    }

    #[test]
    fn pinned_tabs_stay_first_and_moves_keep_active() {
        let mut t: Tabs<()> = Tabs::new();
        let a = t.open();
        let b = t.open();
        let c = t.open();
        let d = t.open();
        t.set_pinned(c, true);
        let order = |t: &Tabs<()>| t.iter().map(|x| x.id).collect::<Vec<_>>();
        assert_eq!(order(&t), [c, a, b, d]);
        assert_eq!(t.active().id, d);
        t.set_pinned(d, true);
        assert_eq!(order(&t), [c, d, a, b]);
        assert_eq!(t.pinned_count(), 2);
        // Aba comum não entra entre as fixadas, nem fixada sai delas.
        t.move_tab(b, 0);
        assert_eq!(order(&t), [c, d, b, a]);
        t.move_tab(c, 9);
        assert_eq!(order(&t), [d, c, b, a]);
        assert_eq!(t.active().id, d, "a ativa continua ativa");
        t.move_tab(b, 9);
        assert_eq!(order(&t), [d, c, a, b]);
        // Nova aba depois das fixadas, mesmo com uma fixada ativa.
        t.activate(0);
        let e = t.open();
        assert_eq!(order(&t), [d, c, e, a, b]);
        t.set_pinned(d, false);
        assert_eq!(order(&t), [c, d, e, a, b]);
        assert!(!t.get(d).unwrap().pinned);
    }

    #[test]
    fn workspaces_hide_other_groups() {
        let mut t: Tabs<()> = Tabs::new();
        let a = t.open();
        let p = t.open();
        t.set_pinned(p, true);
        assert!(!t.switch_group(7), "espaço vazio");
        let b = t.open();
        assert_eq!(t.get(b).unwrap().group, 7);
        let vis: Vec<_> = t
            .visible_indices()
            .iter()
            .map(|&i| t.at(i).unwrap().id)
            .collect();
        assert_eq!(vis, [p, b], "fixadas aparecem em todos os espaços");
        t.activate_next(1);
        assert_eq!(t.active().id, p);
        t.activate_next(1);
        assert_eq!(t.active().id, b);
        assert!(t.switch_group(0));
        assert_eq!(t.active().id, p, "a fixada era a ativa ao sair do espaço 0");
        t.activate(t.index_of(a).unwrap());
        assert!(t.switch_group(7));
        assert_eq!(t.active().id, b, "volta à última ativa do espaço");
        t.set_group(b, 0);
        assert_ne!(t.active().id, b, "a aba saiu de vista");
        assert_eq!(t.active().id, p);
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

    #[test]
    fn history_knows_which_document_each_entry_belongs_to() {
        let mut h = History::default();
        h.push("https://a.test/1");
        h.commit(1);
        h.save_scroll(40.0);
        h.push_state("https://a.test/1#x");
        h.save_scroll(90.0);
        h.push_state("https://a.test/1#x");
        assert_eq!(h.len(), 3, "pushState com o mesmo endereço também conta");
        h.push("https://a.test/2");
        h.commit(2);
        h.push("https://a.test/2");
        assert_eq!((h.len(), h.around()), (4, (3, 0)));
        let docs = |h: &History| [-3, -2, -1, 0].map(|d| h.peek(d).unwrap().1.doc);
        assert_eq!(docs(&h), [1, 1, 1, 2]);
        assert!(!h.go(-4) && !h.go(1));
        // As do outro documento precisam carregar.
        assert_eq!(h.go_within(-1), None);
        assert!(h.go(-2));
        assert_eq!(h.current(), Some("https://a.test/1#x"));
        assert_eq!((h.entry().scroll, h.leaving()), (90.0, true));
        h.commit(3);
        h.push("https://b.test/");
        assert_eq!((h.len(), h.can_forward()), (3, false));
        h.commit(4);
        for i in 0..300 {
            h.push_state(&format!("https://b.test/#{i}"));
        }
        assert_eq!(h.len(), MAX_ENTRIES);
        assert_eq!(h.current(), Some("https://b.test/#299"));
        assert_eq!(h.go_within(-99), Some(-99));
    }

    #[test]
    fn history_with_a_navigation_on_its_way() {
        let mut h = History::default();
        h.push("https://a.test/");
        h.commit(1);
        h.push_state("https://a.test/#1");
        // A pessoa clicou num link e desistiu.
        h.push("https://b.test/");
        assert_eq!(h.shown_url(), "https://a.test/#1");
        assert_eq!(h.go_within(-1), Some(0), "a página já está lá");
        assert_eq!(h.current(), Some("https://a.test/#1"));
        h.push("https://b.test/");
        assert_eq!(h.go_within(-2), Some(-1));
        assert_eq!(h.current(), Some("https://a.test/"));
        h.push("https://b.test/");
        h.cancel();
        assert_eq!((h.len(), h.current()), (1, Some("https://a.test/")));
        // A página antiga mexe na entrada dela com a outra a caminho.
        h.push("https://c.test/");
        h.push_state("https://a.test/#2");
        h.replace_shown("https://a.test/#3");
        assert_eq!(h.current(), Some("https://c.test/"));
        assert_eq!(h.peek(-1).unwrap().0, "https://a.test/#3");
        h.commit(2);
        assert_eq!(h.around(), (2, 0));
        // `location.replace` que não chegou a abrir.
        h.replace("https://d.test/");
        h.cancel();
        assert_eq!(h.current(), Some("https://c.test/"));
        // Sessão restaurada: nada foi carregado ainda.
        let mut h = History::from_entries(vec!["a".into(), "b".into()], 1);
        assert_eq!(h.go_within(-1), None);
        h.cancel();
        assert_eq!(h.current(), Some("b"));
    }
}
