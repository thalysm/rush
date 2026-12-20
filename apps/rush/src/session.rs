//! Espaços de trabalho e abas guardadas (`tabs.json` no perfil).
//!
//! Um espaço de trabalho é um grupo de abas com nome e cor; a barra lateral
//! mostra só as abas do espaço atual (mais as fixadas, que valem para
//! todos). Ao fechar, o navegador guarda os espaços, as abas fixadas e as
//! abas de cada espaço; ao abrir, elas voltam "dormindo" (carregam só
//! quando ativadas).

use std::path::{Path, PathBuf};

use crate::json::{self, Json};

/// Cores dos espaços (as mesmas do tema).
pub const COLORS: [u32; 8] = [
    0xa58cf6, 0x5fa8f5, 0x48c3a4, 0xf0a35e, 0xe9739a, 0xd9c45a, 0x8fe3e0, 0x9aa4b8,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub id: u64,
    pub name: String,
    pub color: u32,
}

/// Uma aba guardada.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
    pub pinned: bool,
    pub group: u64,
    pub muted: bool,
}

#[derive(Debug)]
pub struct Session {
    pub workspaces: Vec<Workspace>,
    pub active: u64,
    pub tabs: Vec<SavedTab>,
    path: Option<PathBuf>,
}

impl Session {
    pub fn new(path: Option<PathBuf>) -> Session {
        Session {
            workspaces: vec![Workspace {
                id: 0,
                name: "Pessoal".into(),
                color: COLORS[0],
            }],
            active: 0,
            tabs: Vec::new(),
            path,
        }
    }

    /// Lê `tabs.json` do perfil.
    pub fn load(profile: Option<&Path>) -> Session {
        let mut s = Session::new(profile.map(|p| p.join("tabs.json")));
        let Some(v) = s.path.as_deref().and_then(json::read_file) else {
            return s;
        };
        let ws: Vec<Workspace> = v
            .arr("workspaces")
            .iter()
            .filter_map(|w| {
                Some(Workspace {
                    id: w.u64("id")?,
                    name: w.str("name").unwrap_or("Espaço").to_string(),
                    color: w.u64("color").map_or(COLORS[0], |c| c as u32),
                })
            })
            .collect();
        if !ws.is_empty() {
            s.workspaces = ws;
        }
        s.active = v.u64("active").unwrap_or(0);
        if !s.workspaces.iter().any(|w| w.id == s.active) {
            s.active = s.workspaces[0].id;
        }
        let ids: Vec<u64> = s.workspaces.iter().map(|w| w.id).collect();
        s.tabs = v
            .arr("tabs")
            .iter()
            .filter_map(|t| {
                let url = t.str("url")?.to_string();
                let group = t.u64("group").unwrap_or(0);
                Some(SavedTab {
                    url,
                    title: t.str("title").unwrap_or("").to_string(),
                    pinned: t.bool("pinned").unwrap_or(false),
                    group: if ids.contains(&group) { group } else { ids[0] },
                    muted: t.bool("muted").unwrap_or(false),
                })
            })
            .filter(|t| !t.url.is_empty())
            .collect();
        s
    }

    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("version", 1u64)
            .with("active", self.active)
            .with(
                "workspaces",
                Json::Arr(
                    self.workspaces
                        .iter()
                        .map(|w| {
                            Json::obj()
                                .with("id", w.id)
                                .with("name", w.name.as_str())
                                .with("color", w.color as u64)
                        })
                        .collect(),
                ),
            )
            .with(
                "tabs",
                Json::Arr(
                    self.tabs
                        .iter()
                        .map(|t| {
                            Json::obj()
                                .with("url", t.url.as_str())
                                .with("title", t.title.as_str())
                                .with("pinned", t.pinned)
                                .with("group", t.group)
                                .with("muted", t.muted)
                        })
                        .collect(),
                ),
            )
    }

    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Err(e) = json::write_atomic(path, &self.to_json().dump_pretty()) {
            eprintln!("rush: não foi possível gravar as abas: {e}");
        }
    }

    pub fn get(&self, id: u64) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    /// Cria um espaço com a próxima cor livre.
    pub fn add(&mut self, name: &str) -> u64 {
        let id = self.workspaces.iter().map(|w| w.id).max().unwrap_or(0) + 1;
        let used: Vec<u32> = self.workspaces.iter().map(|w| w.color).collect();
        let color = COLORS
            .iter()
            .copied()
            .find(|c| !used.contains(c))
            .unwrap_or(COLORS[id as usize % COLORS.len()]);
        let name = if name.trim().is_empty() {
            format!("Espaço {}", self.workspaces.len() + 1)
        } else {
            name.trim().to_string()
        };
        self.workspaces.push(Workspace { id, name, color });
        id
    }

    pub fn rename(&mut self, id: u64, name: &str) {
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) {
            let n: String = name.trim().chars().take(40).collect();
            if !n.is_empty() {
                w.name = n;
            }
        }
    }

    /// Passa para a próxima cor da paleta.
    pub fn cycle_color(&mut self, id: u64) {
        if let Some(w) = self.workspaces.iter_mut().find(|w| w.id == id) {
            let i = COLORS.iter().position(|c| *c == w.color).unwrap_or(0);
            w.color = COLORS[(i + 1) % COLORS.len()];
        }
    }

    /// Apaga um espaço (nunca o último). Devolve o espaço que herda as abas.
    pub fn remove(&mut self, id: u64) -> Option<u64> {
        if self.workspaces.len() <= 1 {
            return None;
        }
        let i = self.workspaces.iter().position(|w| w.id == id)?;
        self.workspaces.remove(i);
        let heir = self.workspaces[i.saturating_sub(1).min(self.workspaces.len() - 1)].id;
        if self.active == id {
            self.active = heir;
        }
        for t in &mut self.tabs {
            if t.group == id {
                t.group = heir;
            }
        }
        Some(heir)
    }

    /// Índice do espaço na lista (para atalhos e a barra de pontos).
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.workspaces.iter().position(|w| w.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspaces_add_rename_remove() {
        let mut s = Session::new(None);
        let a = s.add("");
        assert_eq!(s.get(a).unwrap().name, "Espaço 2");
        assert_ne!(s.get(a).unwrap().color, s.get(0).unwrap().color);
        s.rename(a, "  Trabalho ");
        assert_eq!(s.get(a).unwrap().name, "Trabalho");
        s.active = a;
        s.tabs.push(SavedTab {
            url: "https://a.test/".into(),
            title: "A".into(),
            pinned: false,
            group: a,
            muted: false,
        });
        assert_eq!(s.remove(a), Some(0));
        assert_eq!(s.active, 0);
        assert_eq!(s.tabs[0].group, 0, "abas vão para o vizinho");
        assert_eq!(s.remove(0), None, "o último espaço fica");
    }

    #[test]
    fn persists_tabs_and_workspaces() {
        let dir = std::env::temp_dir().join(format!("rush-session-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = Session::load(Some(&dir));
        let w = s.add("Estudos");
        s.cycle_color(w);
        s.active = w;
        s.tabs = vec![
            SavedTab {
                url: "https://fixa.test/".into(),
                title: "Fixa".into(),
                pinned: true,
                group: 0,
                muted: true,
            },
            SavedTab {
                url: "https://b.test/".into(),
                title: "B".into(),
                pinned: false,
                group: w,
                muted: false,
            },
        ];
        s.save();
        let r = Session::load(Some(&dir));
        assert_eq!(r.workspaces, s.workspaces);
        assert_eq!(r.active, w);
        assert_eq!(r.tabs, s.tabs);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
