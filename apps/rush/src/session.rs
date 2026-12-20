//! Sessão salva (`<perfil>/session.json`) para "continuar de onde parei":
//! as abas, a ordem, a ativa e o histórico de cada uma. O navegador manda
//! um retrato a cada mudança; uma thread grava (no máximo uma vez por
//! segundo, de forma atômica) e a saída grava o último na hora. Vão junto
//! as abas fixadas, silenciadas e o espaço de trabalho de cada aba.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use crate::json::Json;
use crate::workspaces::Workspaces;

const VERSION: f64 = 1.0;
/// Entradas de histórico guardadas por aba (em volta da atual).
const MAX_HISTORY: usize = 50;
const MAX_TABS: usize = 200;
const SAVE_DELAY: Duration = Duration::from_millis(1000);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedTab {
    pub title: String,
    pub history: Vec<String>,
    /// Posição atual em `history`.
    pub index: usize,
    pub pinned: bool,
    pub muted: bool,
    /// Espaço de trabalho (ver `workspaces.rs`).
    pub group: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub tabs: Vec<SavedTab>,
    pub active: usize,
    pub workspaces: Workspaces,
}

fn url_ok(u: &str) -> bool {
    !u.is_empty() && u.len() <= 8192 && !u.chars().any(char::is_control)
}

impl SavedTab {
    /// Aba com o histórico cortado em volta da posição atual.
    pub fn new(title: &str, entries: &[String], index: usize) -> SavedTab {
        let index = index.min(entries.len().saturating_sub(1));
        let start = index.saturating_sub(MAX_HISTORY - 1);
        let end = (start + MAX_HISTORY).min(entries.len());
        SavedTab {
            title: title.chars().take(300).collect(),
            history: entries[start..end].to_vec(),
            index: index - start,
            ..SavedTab::default()
        }
    }

    pub fn url(&self) -> Option<&str> {
        self.history.get(self.index).map(String::as_str)
    }
}

impl Session {
    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        o.set("version", Json::Num(VERSION));
        o.set("active", Json::Num(self.active as f64));
        let tabs = self
            .tabs
            .iter()
            .map(|t| {
                let mut j = Json::obj();
                j.set("title", Json::str(t.title.as_str()));
                j.set("index", Json::Num(t.index as f64));
                j.set(
                    "history",
                    Json::Arr(t.history.iter().map(|u| Json::str(u.as_str())).collect()),
                );
                if t.pinned {
                    j.set("pinned", Json::Bool(true));
                }
                if t.muted {
                    j.set("muted", Json::Bool(true));
                }
                j.set("group", Json::Num(t.group as f64));
                j
            })
            .collect();
        o.set("tabs", Json::Arr(tabs));
        o.set("workspaces", self.workspaces.to_json());
        o
    }

    /// Lê com tolerância: abas sem endereço válido somem.
    pub fn from_json(j: &Json) -> Session {
        let mut tabs = Vec::new();
        for t in j.get("tabs").and_then(Json::as_array).unwrap_or(&[]) {
            let history: Vec<String> = t
                .get("history")
                .and_then(Json::as_array)
                .unwrap_or(&[])
                .iter()
                .filter_map(Json::as_str)
                .filter(|u| url_ok(u))
                .map(str::to_string)
                .collect();
            if history.is_empty() {
                continue;
            }
            let index = t
                .get("index")
                .and_then(Json::as_f64)
                .unwrap_or(0.0)
                .max(0.0) as usize;
            let title = t.get("title").and_then(Json::as_str).unwrap_or("");
            let mut saved = SavedTab::new(title, &history, index);
            saved.pinned = t.bool("pinned").unwrap_or(false);
            saved.muted = t.bool("muted").unwrap_or(false);
            saved.group = t.u64("group").unwrap_or(0);
            tabs.push(saved);
            if tabs.len() >= MAX_TABS {
                break;
            }
        }
        let active = j
            .get("active")
            .and_then(Json::as_f64)
            .unwrap_or(0.0)
            .max(0.0) as usize;
        let workspaces = j
            .get("workspaces")
            .map(Workspaces::from_json)
            .unwrap_or_default();
        for t in &mut tabs {
            t.group = workspaces.fix(t.group);
        }
        Session {
            active: active.min(tabs.len().saturating_sub(1)),
            tabs,
            workspaces,
        }
    }
}

pub fn path() -> Option<PathBuf> {
    crate::internal::profile_dir().map(|d| d.join("session.json"))
}

pub fn load(path: &Path) -> Option<Session> {
    let text = std::fs::read_to_string(path).ok()?;
    let s = Session::from_json(&Json::parse(&text).ok()?);
    (!s.tabs.is_empty()).then_some(s)
}

pub fn save(path: &Path, s: &Session) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, s.to_json().to_compact())?;
    std::fs::rename(&tmp, path)
}

/// Gravação em segundo plano: o navegador manda retratos, a thread grava o
/// último depois de `SAVE_DELAY` sem mudanças novas.
pub struct Writer {
    tx: Option<Sender<Session>>,
    path: Option<PathBuf>,
    last: Option<Session>,
}

impl Writer {
    pub fn new(path: Option<PathBuf>) -> Writer {
        Writer {
            tx: path.clone().and_then(spawn_writer),
            path,
            last: None,
        }
    }

    pub fn update(&mut self, s: Session) {
        if self.last.as_ref() == Some(&s) {
            return;
        }
        if let Some(tx) = &self.tx {
            let _ = tx.send(s.clone());
        }
        self.last = Some(s);
    }

    /// Grava já (saída do navegador).
    pub fn flush(&mut self) {
        if let (Some(p), Some(s)) = (&self.path, &self.last) {
            if let Err(e) = save(p, s) {
                eprintln!("rush: não foi possível gravar a sessão: {e}");
            }
        }
    }

    /// Apaga a sessão gravada (por exemplo, ao limpar o histórico).
    pub fn forget(&mut self) {
        self.last = None;
        // A thread antiga larga o retrato pendente ao ver o canal fechado.
        self.tx = None;
        if let Some(p) = &self.path {
            let _ = std::fs::remove_file(p);
        }
        self.tx = self.path.clone().and_then(spawn_writer);
    }
}

fn spawn_writer(p: PathBuf) -> Option<Sender<Session>> {
    let (tx, rx) = std::sync::mpsc::channel::<Session>();
    std::thread::Builder::new()
        .name("rush-session".into())
        .spawn(move || writer_loop(&p, &rx))
        .ok()
        .map(|_| tx)
}

fn writer_loop(path: &Path, rx: &Receiver<Session>) {
    while let Ok(mut s) = rx.recv() {
        loop {
            match rx.recv_timeout(SAVE_DELAY) {
                Ok(next) => s = next,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
        if let Err(e) = save(path, &s) {
            eprintln!("rush: não foi possível gravar a sessão: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_roundtrip_trims_history_and_drops_bad_tabs() {
        let long: Vec<String> = (0..80).map(|i| format!("https://a.test/{i}")).collect();
        let s = Session {
            tabs: vec![
                SavedTab::new("Longa", &long, 70),
                SavedTab::new("Curta", &["about:home".to_string()], 5),
            ],
            active: 1,
            ..Session::default()
        };
        assert_eq!(s.tabs[0].history.len(), MAX_HISTORY);
        assert_eq!(s.tabs[0].url(), Some("https://a.test/70"));
        assert_eq!(s.tabs[1].index, 0);
        let back = Session::from_json(&Json::parse(&s.to_json().to_compact()).unwrap());
        assert_eq!(back, s);
        let j = Json::parse(
            r#"{"active":9,"tabs":[{"history":[]},{"title":"x","index":3,"history":["https://b.test/"]}]}"#,
        )
        .unwrap();
        let s = Session::from_json(&j);
        assert_eq!(s.tabs.len(), 1);
        assert_eq!((s.active, s.tabs[0].index), (0, 0));
    }

    #[test]
    fn writer_saves_and_flushes_atomically() {
        let dir = std::env::temp_dir().join(format!("rush-sessao-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("session.json");
        let mut w = Writer::new(Some(p.clone()));
        let s = Session {
            tabs: vec![SavedTab::new("t", &["https://c.test/".to_string()], 0)],
            active: 0,
            ..Session::default()
        };
        w.update(s.clone());
        w.flush();
        assert_eq!(load(&p), Some(s));
        assert!(!dir.join("session.json.tmp").exists());
        w.forget();
        assert!(load(&p).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_muted_and_workspaces_survive() {
        let mut s = Session::default();
        let w = s.workspaces.add("Trabalho");
        s.workspaces.active = w;
        let mut a = SavedTab::new("Fixa", &["https://fixa.test/".to_string()], 0);
        a.pinned = true;
        a.muted = true;
        let mut b = SavedTab::new("B", &["https://b.test/".to_string()], 0);
        b.group = w;
        s.tabs = vec![a, b];
        let back = Session::from_json(&Json::parse(&s.to_json().to_compact()).unwrap());
        assert_eq!(back, s);
        // Espaço que sumiu: a aba volta para o primeiro.
        let j = Json::parse(r#"{"tabs":[{"group":7,"history":["https://c.test/"]}]}"#).unwrap();
        assert_eq!(Session::from_json(&j).tabs[0].group, 0);
    }
}
