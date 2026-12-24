//! Sessão salva (`<perfil>/session.json`) para "continuar de onde parei":
//! as abas, a ordem, a ativa e o histórico de cada uma. O navegador manda
//! um retrato a cada mudança; uma thread grava (no máximo uma vez por
//! segundo, de forma atômica) e a saída grava o último na hora. Vão junto
//! as abas fixadas, silenciadas e o espaço de trabalho de cada aba.
//!
//! Desde a versão 2 o arquivo guarda uma lista de janelas ([`State`]), com
//! posição e tamanho; o da versão 1 (uma janela só) continua sendo lido.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use crate::json::Json;
use crate::workspaces::Workspaces;

const VERSION: f64 = 2.0;
/// Janelas restauradas no máximo.
const MAX_WINDOWS: usize = 20;
/// Entradas de histórico guardadas por aba (em volta da atual).
const MAX_HISTORY: usize = 50;
const MAX_TABS: usize = 200;
const SAVE_DELAY: Duration = Duration::from_millis(1000);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedTab {
    pub title: String,
    pub history: Vec<String>,
    /// Rolagem de cada entrada de `history`.
    pub scrolls: Vec<f32>,
    /// Posição atual em `history`.
    pub index: usize,
    pub pinned: bool,
    pub muted: bool,
    /// Espaço de trabalho (ver `workspaces.rs`).
    pub group: u64,
}

/// Posição e tamanho de uma janela na tela (px físicos; tamanho da área
/// interna), fora do estado "maximizada".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
}

/// Uma janela salva.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub tabs: Vec<SavedTab>,
    pub active: usize,
    pub workspaces: Workspaces,
    pub bounds: Option<Bounds>,
}

/// Todas as janelas, na ordem em que foram abertas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub windows: Vec<Session>,
    /// A que estava na frente.
    pub focused: usize,
}

fn url_ok(u: &str) -> bool {
    !u.is_empty() && u.len() <= 8192 && !u.chars().any(char::is_control)
}

impl SavedTab {
    /// Aba com o histórico cortado em volta da posição atual.
    pub fn new(title: &str, entries: &[String], scrolls: &[f32], index: usize) -> SavedTab {
        let index = index.min(entries.len().saturating_sub(1));
        let start = index.saturating_sub(MAX_HISTORY - 1);
        let end = (start + MAX_HISTORY).min(entries.len());
        SavedTab {
            title: title.chars().take(300).collect(),
            history: entries[start..end].to_vec(),
            scrolls: (start..end)
                .map(|i| scrolls.get(i).map_or(0.0, |y| y.round()))
                .collect(),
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
        if let Some(b) = self.bounds {
            let mut j = Json::obj();
            j.set("x", Json::Num(b.x as f64));
            j.set("y", Json::Num(b.y as f64));
            j.set("w", Json::Num(b.w as f64));
            j.set("h", Json::Num(b.h as f64));
            j.set("maximized", Json::Bool(b.maximized));
            o.set("bounds", j);
        }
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
                if t.scrolls.iter().any(|y| *y > 0.0) {
                    let y = t.scrolls.iter().map(|y| Json::Num(*y as f64));
                    j.set("scroll", Json::Arr(y.collect()));
                }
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
            let list = |k: &str| t.get(k).and_then(Json::as_array).unwrap_or(&[]);
            let ys = list("scroll");
            let (history, scrolls): (Vec<String>, Vec<f32>) = list("history")
                .iter()
                .enumerate()
                .filter_map(|(i, u)| {
                    let u = u.as_str().filter(|u| url_ok(u))?;
                    let y = ys.get(i).and_then(Json::as_f64).unwrap_or(0.0) as f32;
                    let y = if y.is_finite() { y.max(0.0) } else { 0.0 };
                    Some((u.to_string(), y))
                })
                .unzip();
            if history.is_empty() {
                continue;
            }
            let index = t
                .get("index")
                .and_then(Json::as_f64)
                .unwrap_or(0.0)
                .max(0.0) as usize;
            let title = t.get("title").and_then(Json::as_str).unwrap_or("");
            let mut saved = SavedTab::new(title, &history, &scrolls, index);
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
            bounds: j.get("bounds").and_then(Bounds::from_json),
        }
    }
}

impl Bounds {
    /// Recusa medidas absurdas (arquivo mexido à mão).
    fn from_json(j: &Json) -> Option<Bounds> {
        let n = |k: &str| j.get(k).and_then(Json::as_f64).filter(|v| v.is_finite());
        let (x, y, w, h) = (n("x")?, n("y")?, n("w")?, n("h")?);
        let ok = x.abs() < 100_000.0
            && y.abs() < 100_000.0
            && (200.0..=32_000.0).contains(&w)
            && (150.0..=32_000.0).contains(&h);
        ok.then_some(Bounds {
            x: x as i32,
            y: y as i32,
            w: w as u32,
            h: h as u32,
            maximized: j.bool("maximized").unwrap_or(false),
        })
    }
}

impl State {
    pub fn to_json(&self) -> Json {
        let mut o = Json::obj();
        o.set("version", Json::Num(VERSION));
        o.set("focused", Json::Num(self.focused as f64));
        o.set(
            "windows",
            Json::Arr(self.windows.iter().map(Session::to_json).collect()),
        );
        o
    }

    /// Lê com tolerância; janelas sem abas somem. A versão 1 tinha as abas
    /// na raiz.
    pub fn from_json(j: &Json) -> State {
        let windows: Vec<Session> = match j.get("windows").and_then(Json::as_array) {
            Some(list) => list
                .iter()
                .take(MAX_WINDOWS)
                .map(Session::from_json)
                .collect(),
            None => vec![Session::from_json(j)],
        };
        let focused = j.u64("focused").unwrap_or(0) as usize;
        let mut out = State::default();
        for (i, w) in windows.into_iter().enumerate() {
            if w.tabs.is_empty() {
                continue;
            }
            if i == focused {
                out.focused = out.windows.len();
            }
            out.windows.push(w);
        }
        out
    }

    pub fn tab_count(&self) -> usize {
        self.windows.iter().map(|w| w.tabs.len()).sum()
    }

    /// Há alguma aba além das em branco?
    pub fn worth_restoring(&self) -> bool {
        let mut tabs = self.windows.iter().flat_map(|w| &w.tabs);
        tabs.any(|t| {
            t.history
                .get(t.index)
                .is_some_and(|u| u != crate::internal::HOME)
        })
    }
}

/// O retrato de antes de uma queda, enquanto a pessoa não decide.
pub fn recover_path() -> Option<PathBuf> {
    crate::internal::profile_dir().map(|d| d.join("session-recover.json"))
}

pub fn forget_recover() {
    if let Some(p) = recover_path() {
        let _ = std::fs::remove_file(p);
    }
}

fn previous_path() -> Option<PathBuf> {
    crate::internal::profile_dir().map(|d| d.join("session-previous.json"))
}

/// O Rush abriu sem restaurar `saved`: guarda-o à parte, porque o
/// `session.json` vai ser regravado com a janela nova, e devolve a última
/// sessão que vale a pena oferecer.
pub fn keep_previous(saved: Option<&State>) -> Option<State> {
    keep_previous_at(&previous_path()?, saved)
}

fn keep_previous_at(path: &Path, saved: Option<&State>) -> Option<State> {
    match saved.filter(|s| s.worth_restoring()) {
        Some(s) => {
            let _ = save(path, s);
            Some(s.clone())
        }
        // Da última vez só houve abas em branco: vale a de antes.
        None => load(path),
    }
}

pub fn forget_previous() {
    if let Some(p) = previous_path() {
        let _ = std::fs::remove_file(p);
    }
}

pub fn path() -> Option<PathBuf> {
    crate::internal::profile_dir().map(|d| d.join("session.json"))
}

pub fn load(path: &Path) -> Option<State> {
    let text = std::fs::read_to_string(path).ok()?;
    let s = State::from_json(&Json::parse(&text).ok()?);
    (!s.windows.is_empty()).then_some(s)
}

pub fn save(path: &Path, s: &State) -> std::io::Result<()> {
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
    tx: Option<Sender<State>>,
    path: Option<PathBuf>,
    last: Option<State>,
}

impl Writer {
    pub fn new(path: Option<PathBuf>) -> Writer {
        Writer {
            tx: path.clone().and_then(spawn_writer),
            path,
            last: None,
        }
    }

    pub fn update(&mut self, s: State) {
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

fn spawn_writer(p: PathBuf) -> Option<Sender<State>> {
    let (tx, rx) = std::sync::mpsc::channel::<State>();
    std::thread::Builder::new()
        .name("rush-session".into())
        .spawn(move || writer_loop(&p, &rx))
        .ok()
        .map(|_| tx)
}

fn writer_loop(path: &Path, rx: &Receiver<State>) {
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
        let ys: Vec<f32> = (0..80).map(|i| i as f32 * 10.0).collect();
        let s = Session {
            tabs: vec![
                SavedTab::new("Longa", &long, &ys, 70),
                SavedTab::new("Curta", &["about:home".to_string()], &[], 5),
            ],
            active: 1,
            ..Session::default()
        };
        assert_eq!(s.tabs[0].history.len(), MAX_HISTORY);
        assert_eq!(s.tabs[0].url(), Some("https://a.test/70"));
        assert_eq!(s.tabs[0].scrolls[s.tabs[0].index], 700.0);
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
    fn a_blank_start_keeps_the_previous_session() {
        let dir = std::env::temp_dir().join(format!("rush-anterior-{}", std::process::id()));
        let p = dir.join("session-previous.json");
        let with = |url: &str| State {
            windows: vec![Session {
                tabs: vec![SavedTab::new("t", &[url.to_string()], &[], 0)],
                ..Session::default()
            }],
            focused: 0,
        };
        assert!(keep_previous_at(&p, None).is_none());
        let (good, blank) = (with("https://a.test/"), with(crate::internal::HOME));
        assert_eq!(keep_previous_at(&p, Some(&good)), Some(good.clone()));
        // Aberto e fechado em branco no meio: a boa continua lá.
        assert_eq!(keep_previous_at(&p, Some(&blank)), Some(good.clone()));
        assert_eq!(keep_previous_at(&p, None), Some(good));
        let newer = with("https://b.test/");
        assert_eq!(keep_previous_at(&p, Some(&newer)), Some(newer));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writer_saves_and_flushes_atomically() {
        let dir = std::env::temp_dir().join(format!("rush-sessao-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("session.json");
        let mut w = Writer::new(Some(p.clone()));
        let s = State {
            windows: vec![Session {
                tabs: vec![SavedTab::new("t", &["https://c.test/".to_string()], &[], 0)],
                active: 0,
                ..Session::default()
            }],
            focused: 0,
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
    fn several_windows_survive_and_version_1_still_loads() {
        let win = |u: &str, b: Option<Bounds>| Session {
            tabs: vec![SavedTab::new("t", &[u.to_string()], &[], 0)],
            bounds: b,
            ..Session::default()
        };
        let b = Bounds {
            x: -1200,
            y: 40,
            w: 900,
            h: 700,
            maximized: true,
        };
        let s = State {
            windows: vec![
                win("https://a.test/", Some(b)),
                win("https://b.test/", None),
            ],
            focused: 1,
        };
        let back = State::from_json(&Json::parse(&s.to_json().to_compact()).unwrap());
        assert_eq!(back, s);
        assert_eq!(back.tab_count(), 2);
        // Versão 1: as abas na raiz viram a única janela.
        let v1 = r#"{"version":1,"active":1,"tabs":[{"history":["https://x.test/"]},{"history":["https://y.test/"]}]}"#;
        let s = State::from_json(&Json::parse(v1).unwrap());
        assert_eq!((s.windows.len(), s.focused), (1, 0));
        assert_eq!((s.windows[0].tabs.len(), s.windows[0].active), (2, 1));
        // Janela vazia some e o foco acompanha; medida absurda é ignorada.
        let v2 = r#"{"focused":1,"windows":[{"tabs":[]},{"bounds":{"x":0,"y":0,"w":1,"h":9e9},"tabs":[{"history":["https://z.test/"]}]}]}"#;
        let s = State::from_json(&Json::parse(v2).unwrap());
        assert_eq!((s.windows.len(), s.focused), (1, 0));
        assert_eq!(s.windows[0].bounds, None);
    }

    #[test]
    fn pinned_muted_and_workspaces_survive() {
        let mut s = Session::default();
        let w = s.workspaces.add("Trabalho");
        s.workspaces.active = w;
        let mut a = SavedTab::new("Fixa", &["https://fixa.test/".to_string()], &[], 0);
        a.pinned = true;
        a.muted = true;
        let mut b = SavedTab::new("B", &["https://b.test/".to_string()], &[], 0);
        b.group = w;
        s.tabs = vec![a, b];
        let back = Session::from_json(&Json::parse(&s.to_json().to_compact()).unwrap());
        assert_eq!(back, s);
        // Espaço que sumiu: a aba volta para o primeiro.
        let j = Json::parse(r#"{"tabs":[{"group":7,"history":["https://c.test/"]}]}"#).unwrap();
        assert_eq!(Session::from_json(&j).tabs[0].group, 0);
    }
}
