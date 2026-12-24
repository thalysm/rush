//! Nova aba (`about:home`): busca, atalhos e "continuar de onde parei".
//!
//! Tudo sai do computador: os sites vêm do histórico, os ícones da pasta do
//! perfil, e nada é pedido à rede para montar a página. Os dados vão
//! embutidos no HTML, para ela aparecer pronta. O que a pessoa fixou, tirou
//! ou reordenou fica em `newtab.json`. A janela privada tem outra página
//! (`internal.rs`), sem nada daqui.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use crate::history::Visit;
use crate::json::{self, Json};
use crate::privileged::{self, escape_html, Request};
use crate::session;
use crate::settings::Settings;

pub use crate::internal::HOME;

const HTML: &str = include_str!("pages/newtab.html");
const JS: &str = include_str!("pages/newtab.js");
/// Atalhos mostrados quando nem todos são fixos.
const SHOWN: usize = 9;
const MAX_PINS: usize = 19;
/// Sites removidos lembrados.
const MAX_HIDDEN: usize = 500;

/// `url` é a nova aba?
pub fn is_home(url: &str) -> bool {
    matches!(
        url.split(['?', '#']).next(),
        Some(HOME) | Some("about:newtab")
    )
}

/// O que a nova aba pode pedir pelo canal: nada além do que é dela.
pub fn may_send(req: &Request) -> bool {
    if crate::profile::is_private() {
        return req.op == "hello";
    }
    match req.op.as_str() {
        "hello" | "search" | "resume" => true,
        // O campo de busca: ver `app/suggest.rs`.
        "omni" | "omniGo" | "omniCopy" | "omniForget" | "omniAsk" => true,
        "set" => req.str("key").is_some_and(|k| k.starts_with("newtab.")),
        "call" => req.str("method").is_some_and(|m| m.starts_with("newtab.")),
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Pin {
    url: String,
    title: String,
}

/// O que a pessoa mudou nos atalhos.
#[derive(Clone, Debug, Default, PartialEq)]
struct State {
    pins: Vec<Pin>,
    /// Sites removidos: não voltam sozinhos.
    hidden: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Tile {
    url: String,
    title: String,
    pinned: bool,
}

#[derive(Default)]
struct Store {
    state: State,
    /// Antes da última mudança ("Desfazer").
    before: Option<State>,
    path: Option<PathBuf>,
}

fn lock() -> MutexGuard<'static, Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            let path = crate::internal::profile_dir().map(|d| d.join("newtab.json"));
            Mutex::new(Store::open(path))
        })
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn site(url: &str) -> String {
    rush_core::display_host(url).to_ascii_lowercase()
}

fn web(url: &str) -> bool {
    let l = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    (l.starts_with("http://") || l.starts_with("https://"))
        && url.len() <= 2048
        && !url.chars().any(char::is_control)
        && !site(url).is_empty()
}

impl Pin {
    fn new(url: &str, title: &str) -> Option<Pin> {
        let title: String = title.trim().chars().take(120).collect();
        web(url).then(|| Pin {
            url: url.to_string(),
            title: if title.is_empty() { site(url) } else { title },
        })
    }

    fn read(j: &Json) -> Option<Pin> {
        Pin::new(j.get_str("url")?, j.get_str("title").unwrap_or(""))
    }

    fn json(&self) -> Json {
        Json::obj()
            .with("url", self.url.as_str())
            .with("title", self.title.as_str())
    }
}

impl State {
    fn from_json(j: &Json) -> State {
        let mut s = State::default();
        for p in j.arr("pins").iter().filter_map(Pin::read) {
            s.push(p);
        }
        let hidden = j.arr("hidden").iter().filter_map(Json::as_str);
        s.hidden = hidden.take(MAX_HIDDEN).map(str::to_string).collect();
        s
    }

    fn json(&self) -> Json {
        let hidden = self.hidden.iter().map(|h| Json::str(h.as_str())).collect();
        Json::obj()
            .with("pins", Json::Arr(self.pins.iter().map(Pin::json).collect()))
            .with("hidden", Json::Arr(hidden))
    }

    /// Fixa no fim, sem repetir endereço.
    fn push(&mut self, p: Pin) {
        if self.pins.len() < MAX_PINS && !self.pins.iter().any(|o| o.url == p.url) {
            self.pins.push(p);
        }
    }

    fn hide(&mut self, host: String) {
        if !self.hidden.contains(&host) {
            if self.hidden.len() >= MAX_HIDDEN {
                self.hidden.remove(0);
            }
            self.hidden.push(host);
        }
    }

    /// Os fixos, na ordem da pessoa, e os mais visitados até completar.
    fn tiles(&self, visits: &[Visit], now: u64) -> Vec<Tile> {
        let mut out: Vec<Tile> = self
            .pins
            .iter()
            .map(|p| Tile {
                url: p.url.clone(),
                title: p.title.clone(),
                pinned: true,
            })
            .collect();
        let taken: Vec<String> = self.pins.iter().map(|p| site(&p.url)).collect();
        let free = SHOWN.saturating_sub(out.len());
        let skip = |h: &str| self.hidden.iter().chain(&taken).any(|x| x == h);
        out.extend(top_sites(visits, now, free, skip));
        out
    }
}

/// Quantas visitas entram na conta: as antigas quase não pesam, e somar um
/// histórico inteiro atrasaria a abertura da página.
const COUNTED: usize = 10_000;

/// Os sites mais visitados, com as visitas recentes valendo mais.
fn top_sites(visits: &[Visit], now: u64, limit: usize, skip: impl Fn(&str) -> bool) -> Vec<Tile> {
    if limit == 0 {
        return Vec::new();
    }
    let visits = &visits[visits.len().saturating_sub(COUNTED)..];
    let mut hosts: HashMap<&str, (f64, Vec<&Visit>)> = HashMap::new();
    let weight = |v: &Visit| 1.0 / (1.0 + now.saturating_sub(v.ts) as f64 / (30.0 * 86_400.0));
    for v in visits {
        let e = hosts.entry(rush_core::display_host(&v.url)).or_default();
        e.0 += weight(v);
        e.1.push(v);
    }
    let mut order: Vec<_> = hosts.into_iter().collect();
    order.sort_by(|(ha, a), (hb, b)| b.0.total_cmp(&a.0).then_with(|| ha.cmp(hb)));
    order
        .into_iter()
        .filter(|(h, _)| !skip(&h.to_ascii_lowercase()))
        .filter_map(|(_, (total, visits))| best_page(&visits, total, weight))
        .take(limit)
        .collect()
}

/// A página que representa um site: a que concentra as visitas ou, se elas
/// se espalham, a inicial dele.
fn best_page(visits: &[&Visit], total: f64, weight: impl Fn(&Visit) -> f64) -> Option<Tile> {
    let mut pages: HashMap<&str, (f64, &Visit)> = HashMap::new();
    for v in visits.iter().copied() {
        if web(&v.url) {
            let e = pages.entry(v.url.as_str()).or_insert((0.0, v));
            e.0 += weight(v);
            e.1 = v;
        }
    }
    let last = pages.values().map(|p| p.1).max_by_key(|v| v.ts)?;
    let main = pages
        .values()
        .filter(|(w, v)| *w >= total / 2.0 && !v.url.contains(['?', '#']))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|p| p.1);
    let (url, seen) = match main {
        Some(v) => (v.url.clone(), Some(v)),
        None => {
            let (scheme, rest) = last.url.split_once("://")?;
            let authority = rest.split(['/', '?', '#']).next()?;
            let authority = authority.rsplit('@').next()?;
            let root = format!("{scheme}://{authority}/");
            let seen = pages.get(root.as_str()).map(|p| p.1);
            (root, seen)
        }
    };
    let title = seen.map_or("", |v| v.title.as_str());
    let p = Pin::new(&url, title)?;
    Some(Tile {
        url: p.url,
        title: p.title,
        pinned: false,
    })
}

impl Store {
    fn open(path: Option<PathBuf>) -> Store {
        let read = |p: &Path| Json::parse(&std::fs::read_to_string(p).ok()?).ok();
        Store {
            state: path
                .as_deref()
                .and_then(read)
                .map_or_else(State::default, |j| State::from_json(&j)),
            before: None,
            path,
        }
    }

    fn save(&self) -> Result<(), String> {
        let Some(p) = &self.path else { return Ok(()) };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        json::write_atomic(p, &self.state.json().to_pretty())
            .map_err(|e| format!("não foi possível gravar: {e}"))
    }

    /// Aplica uma mudança pedida pela página.
    fn edit(&mut self, method: &str, a: &Json) -> Result<(), String> {
        let bad = || "endereço inválido".to_string();
        let mut s = self.state.clone();
        match method {
            // A ordem da tela até o último atalho mexido: todos ficam fixos.
            "newtab.order" => {
                s.pins.clear();
                for p in a.arr("items").iter().filter_map(Pin::read) {
                    s.push(p);
                }
            }
            "newtab.unpin" => {
                let url = a.get_str("url").ok_or_else(bad)?;
                s.pins.retain(|p| p.url != url);
            }
            "newtab.remove" => {
                let url = a.get_str("url").filter(|u| web(u)).ok_or_else(bad)?;
                s.pins.retain(|p| p.url != url);
                s.hide(site(url));
            }
            // Atalho novo, ou no lugar de `old`.
            "newtab.save" => {
                let typed = a.get_str("url").unwrap_or("").trim();
                let url = if web(typed) {
                    typed.to_string()
                } else {
                    // `exemplo.com` completa o esquema; texto solto não é site.
                    rush_core::resolve_input_with(typed, |_| String::new())
                };
                let p = Pin::new(&url, a.get_str("title").unwrap_or("")).ok_or_else(bad)?;
                s.hidden.retain(|h| *h != site(&p.url));
                let old = a.get_str("old").unwrap_or("");
                let at = s.pins.iter().position(|o| o.url == old);
                if s.pins
                    .iter()
                    .enumerate()
                    .any(|(i, o)| o.url == p.url && Some(i) != at)
                {
                    return Err("este atalho já existe".into());
                }
                match at {
                    Some(i) => s.pins[i] = p,
                    None if s.pins.len() >= MAX_PINS => {
                        return Err("não cabem mais atalhos: remova um antes".into())
                    }
                    None => {
                        if !old.is_empty() && site(old) != site(&p.url) {
                            s.hide(site(old));
                        }
                        s.pins.push(p);
                    }
                }
            }
            "newtab.restore" => s.hidden.clear(),
            "newtab.undo" => s = self.before.take().ok_or("nada a desfazer")?,
            _ => return Err(format!("método desconhecido: {method}")),
        }
        if s != self.state {
            self.before = Some(std::mem::replace(&mut self.state, s));
            self.save()?;
        }
        Ok(())
    }
}

/// O histórico inteiro foi apagado: a lista de removidos também diria por
/// onde se passou. O que foi fixado fica, porque foi escolha da pessoa.
pub fn history_cleared() {
    let mut s = lock();
    s.before = None;
    if !s.state.hidden.is_empty() {
        s.state.hidden.clear();
        let _ = s.save();
    }
}

// --------------------------------------------------- sessão anterior

fn previous() -> MutexGuard<'static, Option<session::State>> {
    static P: Mutex<Option<session::State>> = Mutex::new(None);
    P.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A sessão de antes, que não voltou sozinha.
pub fn offer_previous(s: &session::State) {
    *previous() = s.worth_restoring().then(|| s.clone());
}

pub fn take_previous() -> Option<session::State> {
    previous().take()
}

/// Uma janela voltou por outro caminho (`Ctrl+Shift+T`).
pub fn reopened(w: &session::Session) {
    let mut p = previous();
    if let Some(s) = p.as_mut() {
        s.windows.retain(|o| o != w);
        s.focused = 0;
        if !s.worth_restoring() {
            *p = None;
        }
    }
}

/// O que "continuar de onde parei" traria (`4 abas: Uma, Outra…`).
fn resume_text() -> Option<String> {
    let p = previous();
    let s = p.as_ref()?;
    let tabs = || s.windows.iter().flat_map(|w| &w.tabs);
    let names: Vec<&str> = tabs()
        .filter(|t| t.url().is_some_and(web))
        .take(3)
        .map(|t| match t.title.trim() {
            "" => rush_core::display_host(t.url().unwrap_or("")),
            name => name,
        })
        .collect();
    let n = tabs().count();
    let many = if n == 1 { "" } else { "s" };
    let mut out = format!("{n} aba{many}: {}", names.join(", "));
    if n > names.len() {
        out.push_str(&format!(" e mais {}", n - names.len()));
    }
    Some(out)
}

// ------------------------------------------------------------- página

/// Atende uma mensagem `call` do canal, já conferida por [`may_send`].
pub fn handle_call(text: &str) -> Option<String> {
    let req = Request::parse(text)?;
    let args = req.body.get("args").cloned().unwrap_or_else(Json::obj);
    let result = call(req.str("method").unwrap_or(""), &args);
    Some(privileged::reply(req.id, result))
}

/// Cores das letras de quem não tem ícone (legíveis no claro e no escuro).
const LETTERS: [&str; 7] = [
    "#8f74ea", "#3f8fd0", "#2f9e74", "#c98a1e", "#d1607a", "#5b8a9a", "#b8693f",
];
const DOTS: &str = r#"<svg viewBox="0 0 16 16" fill="currentColor"><circle cx="3" cy="8" r="1.4"/><circle cx="8" cy="8" r="1.4"/><circle cx="13" cy="8" r="1.4"/></svg>"#;

/// O que muda na página.
struct Data {
    tiles: Vec<Tile>,
    hidden: usize,
    resume: Option<String>,
}

impl Data {
    fn now() -> Data {
        let state = lock().state.clone();
        let tiles = state.tiles(crate::history::lock().visits(), json::now_secs());
        Data {
            tiles,
            hidden: state.hidden.len(),
            resume: resume_text(),
        }
    }

    fn json(&self) -> Json {
        let tiles = self.tiles.iter().map(|t| {
            Json::obj()
                .with("url", t.url.as_str())
                .with("title", t.title.as_str())
                .with("pinned", Json::Bool(t.pinned))
        });
        Json::obj()
            .with("tiles", Json::Arr(tiles.collect()))
            .with("hidden", self.hidden)
            .with(
                "resume",
                self.resume.as_deref().map_or(Json::Null, Json::from),
            )
    }
}

/// Os atalhos em HTML: a página aparece pronta, sem esperar o script.
fn tiles_html(tiles: &[Tile]) -> String {
    let mut out = String::new();
    for t in tiles {
        let host = rush_core::display_host(&t.url);
        let (icon, plate) = match crate::favicons::data_url(host) {
            Some((src, dark)) => (
                format!(r#"<img src="{src}" alt="" draggable="false">"#),
                if dark { " plate" } else { "" },
            ),
            None => {
                let sum: usize = host.bytes().map(usize::from).sum();
                let first: String = host.chars().take(1).flat_map(char::to_uppercase).collect();
                let color = LETTERS[sum % LETTERS.len()];
                let first = escape_html(&first);
                (format!(r#"<span style="color:{color}">{first}</span>"#), "")
            }
        };
        let (url, title) = (escape_html(&t.url), escape_html(&t.title));
        let pinned = if t.pinned { " pinned" } else { "" };
        out.push_str(&format!(
            "<a class=\"tile{pinned}\" role=\"listitem\" draggable=\"false\" href=\"{url}\" \
             title=\"{title}\n{url}\"><span class=\"box{plate}\">{icon}</span>\
             <span class=\"name\">{title}</span><button class=\"more\" type=\"button\" \
             aria-label=\"Opções de {title}\">{DOTS}</button></a>"
        ));
    }
    out.push_str(
        "<button class=\"tile add\" type=\"button\"><span class=\"box\">+</span>\
         <span class=\"name\">Adicionar</span></button>",
    );
    out
}

/// Chamadas `newtab.*` da página; devolvem os dados já com a mudança.
fn call(method: &str, a: &Json) -> Result<Json, String> {
    if crate::profile::is_private() {
        return Err("não permitido".into());
    }
    if method != "newtab.data" {
        lock().edit(method, a)?;
    }
    let d = Data::now();
    Ok(d.json().with("html", tiles_html(&d.tiles)))
}

/// O que a página precisa saber das configurações: só o que é dela.
fn prefs(s: &Settings) -> Json {
    Json::obj()
        .with("shortcuts", Json::Bool(s.newtab.shortcuts))
        .with("resume", Json::Bool(s.newtab.resume))
        .with("engine", s.search_name())
        .with("still", Json::Bool(s.appearance.reduced_motion))
}

/// Estado que a nova aba recebe: as opções dela e o tema.
pub fn state_message(s: &Settings, theme: &crate::theme::Theme) -> String {
    Json::obj()
        .with("type", "state")
        .with("settings", Json::obj().with("newtab", prefs(s)))
        .with("meta", Json::obj().with("colors", colors(theme)))
        .to_compact()
}

/// Conteúdo que não fecha o `<script>` em que vai: título de site é texto de
/// terceiros.
fn in_script(j: &Json) -> String {
    j.to_compact().replace('<', "\\u003c")
}

/// O HTML pronto, com os dados e as cores do tema.
pub fn page_html() -> String {
    let s = crate::settings::get();
    render(&s, &crate::theme::shared(), &Data::now())
}

fn render(s: &Settings, theme: &crate::theme::Theme, d: &Data) -> String {
    let boot = d.json().with("prefs", prefs(s));
    let hidden = |on: bool| if on { "" } else { "hidden" };
    let resume = d.resume.as_deref().filter(|_| s.newtab.resume);
    let parts = [
        ("/*COMMON_CSS*/", privileged::COMMON_CSS.to_string()),
        ("/*COLORS*/", colors(theme)),
        (
            "/*STILL*/",
            if s.appearance.reduced_motion {
                "still".into()
            } else {
                String::new()
            },
        ),
        ("<!--LOGO-->", crate::internal::logo_svg(44)),
        ("/*ENGINE*/", escape_html(&s.search_name())),
        ("/*NO-TILES*/", hidden(s.newtab.shortcuts).into()),
        ("<!--TILES-->", tiles_html(&d.tiles)),
        ("/*NO-RESUME*/", hidden(resume.is_some()).into()),
        ("<!--RESUME-->", escape_html(resume.unwrap_or(""))),
        ("/*DATA*/null", in_script(&boot)),
        ("/*NEWTAB_JS*/", JS.to_string()),
    ];
    // Uma passada só: nada é trocado dentro de um texto que já entrou.
    let mut out = String::with_capacity(48 * 1024);
    let mut rest = HTML;
    for (mark, text) in &parts {
        let Some((before, after)) = rest.split_once(mark) else {
            debug_assert!(false, "falta {mark}");
            continue;
        };
        out.push_str(before);
        out.push_str(text);
        rest = after;
    }
    out.push_str(rest);
    out
}

/// As variáveis do tema na folha: a primeira pintura já sai nas cores certas.
fn colors(theme: &crate::theme::Theme) -> String {
    let t = privileged::theme_json(theme);
    let mut out = String::new();
    for (key, var) in [
        ("top", "--top"),
        ("bottom", "--bottom"),
        ("text", "--text"),
        ("dim", "--dim"),
        ("hover", "--hover"),
        ("active", "--active"),
        ("accent", "--accent"),
        ("onAccent", "--on-accent"),
        ("field", "--field"),
        ("fieldFocus", "--field-focus"),
        ("outline", "--outline"),
        ("popup", "--popup"),
        ("danger", "--danger"),
    ] {
        if let Some(v) = t.get_str(key) {
            out.push_str(&format!("{var}:{v};"));
        }
    }
    let a = theme.accent;
    let glow = if theme.dark { 0.13 } else { 0.10 };
    // Ícone escuro some no fundo escuro: vai sobre um claro.
    let plate = if theme.dark { "#e6e2f1" } else { "var(--card)" };
    out.push_str(&format!(
        "--glow:rgba({},{},{},{glow});--plate:{plate};",
        a.r, a.g, a.b
    ));
    // Página escura no degradê da janela; a clara, mais clara que ela.
    let (a, b, search) = if theme.dark {
        ("top", "bottom", "field")
    } else {
        ("popup", "top", "popup")
    };
    for (var, key) in [("--page-a", a), ("--page-b", b), ("--search", search)] {
        out.push_str(&format!("{var}:{};", t.get_str(key).unwrap_or("")));
    }
    if !theme.dark {
        out.push_str("--card:rgba(255,255,255,.72);--card-line:rgba(30,20,60,.09);--soft:rgba(30,20,60,.05);");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;
    const NOW: u64 = 1_000 * DAY;

    fn v(url: &str, title: &str, days: u64) -> Visit {
        Visit {
            url: url.into(),
            title: title.into(),
            ts: NOW - days * DAY,
        }
    }

    fn urls(t: &[Tile]) -> Vec<&str> {
        t.iter().map(|t| t.url.as_str()).collect()
    }

    fn arg(text: &str) -> Json {
        Json::parse(text).unwrap()
    }

    #[test]
    fn most_visited_sites_come_first_and_recent_visits_weigh_more() {
        let visits = [
            v("https://velho.test/", "Velho", 900),
            v("https://velho.test/", "Velho", 899),
            v("https://novo.test/", "Novo", 1),
            v("https://muito.test/", "Muito", 3),
            v("https://muito.test/", "Muito", 2),
            v("file:///C:/x.html", "arquivo", 0),
        ];
        let t = State::default().tiles(&visits, NOW);
        assert_eq!(
            urls(&t),
            [
                "https://muito.test/",
                "https://novo.test/",
                "https://velho.test/"
            ]
        );
        assert!(!t[0].pinned && t[0].title == "Muito");
    }

    #[test]
    fn a_site_is_one_tile_pointing_to_its_main_page() {
        // As visitas se espalham (buscas): vale a página inicial.
        let search = [
            v("https://busca.test/?q=a", "a", 1),
            v("https://busca.test/?q=b", "b", 1),
            v("https://www.busca.test/?q=c", "c", 0),
        ];
        let t = State::default().tiles(&search, NOW);
        assert_eq!(urls(&t), ["https://www.busca.test/"]);
        assert_eq!(t[0].title, "busca.test");
        // Uma página concentra as visitas: é ela.
        let app = [
            v("https://site.test/painel", "Painel", 2),
            v("https://site.test/painel", "Painel", 1),
            v("https://site.test/", "Início", 1),
        ];
        assert_eq!(
            urls(&State::default().tiles(&app, NOW)),
            ["https://site.test/painel"]
        );
    }

    #[test]
    fn removed_sites_do_not_come_back_until_restored() {
        let visits = [v("https://a.test/", "A", 1), v("https://b.test/", "B", 1)];
        let mut s = Store::default();
        s.edit("newtab.remove", &arg(r#"{"url":"https://a.test/"}"#))
            .unwrap();
        assert_eq!(urls(&s.state.tiles(&visits, NOW)), ["https://b.test/"]);
        // Nem por outra página do mesmo site.
        let more = [v("https://www.a.test/outra", "A2", 0)];
        assert!(s.state.tiles(&more, NOW).is_empty());
        s.edit("newtab.undo", &Json::obj()).unwrap();
        assert_eq!(s.state.tiles(&visits, NOW).len(), 2);
        s.edit("newtab.remove", &arg(r#"{"url":"https://a.test/"}"#))
            .unwrap();
        s.edit("newtab.restore", &Json::obj()).unwrap();
        assert_eq!(s.state.tiles(&visits, NOW).len(), 2);
    }

    #[test]
    fn pins_keep_the_order_and_survive_the_file() {
        let dir = std::env::temp_dir().join(format!("rush-newtab-{}", std::process::id()));
        let path = dir.join("newtab.json");
        let mut s = Store::open(Some(path.clone()));
        s.edit(
            "newtab.order",
            &arg(r#"{"items":[{"url":"https://b.test/","title":"B"},{"url":"https://a.test/","title":""},{"url":"javascript:1","title":"x"},{"url":"https://b.test/","title":"de novo"}]}"#),
        )
        .unwrap();
        let back = Store::open(Some(path)).state;
        assert_eq!(back, s.state);
        let t = back.tiles(
            &[v("https://a.test/x", "A", 0), v("https://c.test/", "C", 0)],
            NOW,
        );
        assert_eq!(
            urls(&t),
            ["https://b.test/", "https://a.test/", "https://c.test/"]
        );
        assert_eq!(t[1].title, "a.test");
        assert!(t[1].pinned && !t[2].pinned);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn saving_a_shortcut_checks_the_address() {
        let mut s = Store::default();
        let save = |s: &mut Store, text: &str| s.edit("newtab.save", &arg(text));
        save(&mut s, r#"{"url":"exemplo.com","title":"Ex"}"#).unwrap();
        assert_eq!(s.state.pins[0].url, "https://exemplo.com");
        for bad in [
            "",
            "texto solto",
            "javascript:alert(1)",
            "about:settings",
            "file:///C:/x",
        ] {
            let a = Json::obj().with("url", bad);
            assert!(s.edit("newtab.save", &a).is_err(), "{bad}");
        }
        assert!(save(&mut s, r#"{"url":"https://exemplo.com"}"#).is_err());
        save(
            &mut s,
            r#"{"old":"https://exemplo.com","url":"https://outro.test/","title":"O"}"#,
        )
        .unwrap();
        assert_eq!(s.state.pins.len(), 1);
        assert_eq!(s.state.pins[0].title, "O");
    }

    #[test]
    fn the_page_only_asks_for_its_own_things() {
        let ok = |t: &str| may_send(&Request::parse(t).unwrap());
        assert!(ok(r#"{"op":"hello"}"#));
        assert!(ok(r#"{"op":"call","method":"newtab.remove"}"#));
        assert!(ok(r#"{"op":"set","key":"newtab.shortcuts"}"#));
        assert!(ok(r#"{"op":"omni","text":"a"}"#));
        for t in [
            r#"{"op":"set","key":"search.suggest"}"#,
            r#"{"op":"set","key":"privacy.send_gpc"}"#,
            r#"{"op":"call","method":"history.query"}"#,
            r#"{"op":"permissions"}"#,
            r#"{"op":"clearNow"}"#,
            r#"{"op":"open","url":"https://a.test/"}"#,
        ] {
            assert!(!ok(t), "{t}");
        }
    }

    #[test]
    fn titles_from_sites_stay_text() {
        let s = Settings::default();
        let th = crate::theme::Theme::from_settings(&s, false);
        let bad = "</script><b>\"/*NEWTAB_JS*/";
        let d = Data {
            tiles: vec![Tile {
                url: "https://a.test/?\"onclick=x".into(),
                title: bad.into(),
                pinned: true,
            }],
            hidden: 0,
            resume: Some(bad.into()),
        };
        let html = render(&s, &th, &d);
        assert!(!html.contains("<b>\"") && !html.contains("?\"onclick"));
        assert!(html.contains("&lt;/script&gt;&lt;b&gt;&quot;/*NEWTAB_JS*/"));
        assert!(html.contains("\\u003c/script>\\u003cb>"));
        // Só o marcador do título ficou.
        assert!(!html.contains("/*COLORS*/") && !html.contains("<!--"));
        assert_eq!(html.matches("</script>").count(), 2);
        assert!(html.contains("--bottom:#"));
    }

    #[test]
    fn the_offer_goes_away_with_the_windows() {
        let tab = session::SavedTab::new("Um", &["https://um.test/".to_string()], &[], 0);
        let w = session::Session {
            tabs: vec![tab],
            ..Default::default()
        };
        let st = session::State {
            windows: vec![w.clone()],
            focused: 0,
        };
        offer_previous(&st);
        assert_eq!(resume_text().as_deref(), Some("1 aba: Um"));
        reopened(&w);
        assert_eq!(resume_text(), None);
        assert!(take_previous().is_none());
    }
}
