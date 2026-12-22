//! Importar favoritos e histórico de outros navegadores (assistente de
//! `about:settings` e `about:welcome`).
//!
//! Nada é lido até a pessoa escolher o navegador e o perfil; a prévia mostra
//! o que entra e a importação junta com o que já existe, sem repetir. A
//! última fica anotada (só números, sem endereços) para poder ser desfeita.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::bookmarks::{self, Parsed};
use crate::history;
use crate::json::{self, Json};
use crate::notify::{self, Notice};
use crate::privileged::{self, Request};

pub mod browsers;
pub mod sqlite;

use browsers::Found;

/// Páginas que podem importar.
pub const PAGES: [&str; 2] = [privileged::SETTINGS, privileged::WELCOME];

/// O que a prévia leu, à espera do "Importar".
struct Ready {
    token: u64,
    name: String,
    found: Found,
}

fn ready() -> &'static Mutex<Option<Ready>> {
    static READY: Mutex<Option<Ready>> = Mutex::new(None);
    &READY
}

/// O que a última importação pôs.
#[derive(Clone, Debug, Default, PartialEq)]
struct Last {
    name: String,
    when: u64,
    /// Ids dos favoritos e pastas.
    bookmarks: Vec<u64>,
    /// Resumos das visitas (`history::mark`): não dizem o endereço.
    visits: Vec<u64>,
}

impl Last {
    fn to_json(&self) -> Json {
        let hex = |v: &[u64]| {
            let mut s = String::with_capacity(v.len() * 16);
            for x in v {
                s.push_str(&format!("{x:016x}"));
            }
            s
        };
        Json::obj()
            .with("name", self.name.as_str())
            .with("when", self.when)
            .with("bookmarks", hex(&self.bookmarks))
            .with("visits", hex(&self.visits))
    }

    /// Só as visitas que ainda estão no histórico.
    fn keep_visits(mut self, there: &HashSet<u64>) -> Option<Last> {
        self.visits.retain(|v| there.contains(v));
        (!(self.bookmarks.is_empty() && self.visits.is_empty())).then_some(self)
    }

    fn from_json(j: &Json) -> Option<Last> {
        let list = |k: &str| -> Vec<u64> {
            let b = j.get_str(k).unwrap_or("").as_bytes();
            b.chunks_exact(16)
                .filter_map(|c| u64::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok())
                .collect()
        };
        Some(Last {
            name: j.get_str("name")?.into(),
            when: j.u64("when")?,
            bookmarks: list("bookmarks"),
            visits: list("visits"),
        })
    }
}

fn last_path() -> Option<PathBuf> {
    Some(crate::internal::profile_dir()?.join("importacao.json"))
}

fn last() -> &'static Mutex<Option<Last>> {
    static LAST: OnceLock<Mutex<Option<Last>>> = OnceLock::new();
    LAST.get_or_init(|| {
        let l = last_path()
            .and_then(|p| json::read_file(&p))
            .and_then(|j| Last::from_json(&j));
        Mutex::new(l)
    })
}

fn set_last(l: Option<Last>) {
    if let Some(p) = last_path() {
        match &l {
            Some(l) => {
                if let Err(e) = json::write_atomic(&p, &l.to_json().to_compact()) {
                    eprintln!("rush: não foi possível anotar a importação: {e}");
                }
            }
            None => {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    *last().lock().unwrap_or_else(|e| e.into_inner()) = l;
}

/// O histórico foi apagado (todo ou em parte): as marcas das visitas que
/// saíram vão junto. O resto da importação ainda pode ser desfeito.
pub fn history_cleared() {
    let l = last().lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(l) = l.filter(|l| !l.visits.is_empty()) {
        let there = history::lock().marks();
        set_last(l.keep_visits(&there));
    }
}

pub fn handle_call(text: &str) -> Option<String> {
    let req = Request::parse(text)?;
    let args = req.body.get("args").cloned().unwrap_or_else(Json::obj);
    Some(privileged::reply(
        req.id,
        call(req.str("method").unwrap_or(""), &args),
    ))
}

fn count(items: &[Parsed]) -> usize {
    items
        .iter()
        .map(|i| match i {
            Parsed::Link { .. } => 1,
            Parsed::Folder { children, .. } => count(children),
        })
        .sum()
}

/// Nomes dos primeiros favoritos e pastas, para a pessoa reconhecer.
fn sample(items: &[Parsed]) -> Vec<Json> {
    items
        .iter()
        .flat_map(|top| match top {
            Parsed::Folder { children, .. } => children.as_slice(),
            Parsed::Link { .. } => &[],
        })
        .take(6)
        .map(|i| match i {
            Parsed::Link { title, url, .. } => Json::obj().with(
                "title",
                if title.is_empty() {
                    rush_core::display_host(url)
                } else {
                    title.as_str()
                },
            ),
            Parsed::Folder {
                title, children, ..
            } => Json::obj()
                .with("title", title.as_str())
                .with("count", count(children)),
        })
        .collect()
}

pub fn call(method: &str, a: &Json) -> Result<Json, String> {
    if crate::profile::is_private() {
        return Err("a janela privada não grava nada: importe por uma janela normal".into());
    }
    Ok(match method {
        "import.sources" => {
            let list = browsers::sources()
                .into_iter()
                .map(|s| {
                    Json::obj()
                        .with("browser", s.browser)
                        .with("name", s.name)
                        .with("profile", s.profile)
                        .with("label", s.label)
                })
                .collect();
            let l = last().lock().unwrap_or_else(|e| e.into_inner()).clone();
            Json::obj().with("sources", Json::Arr(list)).with(
                "last",
                l.map_or(Json::Null, |l| {
                    Json::obj()
                        .with("name", l.name.as_str())
                        .with("bookmarks", l.bookmarks.len())
                        .with("visits", l.visits.len())
                }),
            )
        }
        "import.preview" => {
            let (b, p) = (a.get_str("browser"), a.get_str("profile"));
            // Só um perfil da lista: a página não escolhe caminhos.
            let s = browsers::sources()
                .into_iter()
                .find(|s| Some(s.browser) == b && Some(s.profile.as_str()) == p)
                .ok_or("esse perfil não está mais aqui")?;
            let found = s.read()?;
            let token = json::now_secs() << 20 | u64::from(std::process::id() & 0xfffff);
            let out = Json::obj()
                .with("token", token)
                .with("name", s.name)
                .with("label", s.label)
                .with("bookmarks", count(&found.bookmarks))
                .with("sample", Json::Arr(sample(&found.bookmarks)))
                .with("visits", found.visits.len())
                .with("from", found.visits.first().map(|v| v.ts))
                .with("to", found.visits.last().map(|v| v.ts));
            *ready().lock().unwrap_or_else(|e| e.into_inner()) = Some(Ready {
                token,
                name: s.name.into(),
                found,
            });
            out
        }
        "import.cancel" => {
            *ready().lock().unwrap_or_else(|e| e.into_inner()) = None;
            Json::Bool(true)
        }
        "import.run" => {
            let r = ready()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .filter(|r| Some(r.token) == a.u64("token"))
                .ok_or("a prévia não vale mais: escolha o navegador de novo")?;
            let mut l = Last {
                name: r.name,
                when: json::now_secs(),
                ..Last::default()
            };
            let (mut links, mut visits) = (0, 0);
            if a.bool("bookmarks") == Some(true) {
                let m = bookmarks::lock().merge(r.found.bookmarks);
                links = m.links;
                l.bookmarks = m.ids;
                notify::send(Notice::Bookmarks);
            }
            if a.bool("history") == Some(true) {
                l.visits = history::lock().merge(r.found.visits);
                visits = l.visits.len();
                notify::send(Notice::History);
            }
            if !(l.bookmarks.is_empty() && l.visits.is_empty()) {
                set_last(Some(l));
            }
            Json::obj().with("bookmarks", links).with("visits", visits)
        }
        "import.undo" => {
            let l = last()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or("não há importação para desfazer")?;
            let ids: HashSet<u64> = l.bookmarks.iter().copied().collect();
            let marks: HashSet<u64> = l.visits.iter().copied().collect();
            let b = bookmarks::lock().unmerge(&ids);
            let v = history::lock().unmerge(&marks);
            set_last(None);
            notify::send(Notice::Bookmarks);
            notify::send(Notice::History);
            Json::obj().with("bookmarks", b).with("visits", v)
        }
        _ => return Err(format!("método desconhecido: {method}")),
    })
}

#[cfg(test)]
mod tests;
