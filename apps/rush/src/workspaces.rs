//! Espaços de trabalho: grupos de abas com nome e cor. A barra lateral
//! mostra só as abas do espaço atual (mais as fixadas, que valem para
//! todos). Os espaços e o espaço de cada aba vão junto com a sessão
//! (`session.json`, ver `session.rs`).

use crate::json::Json;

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

/// A lista de espaços e o atual.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspaces {
    pub list: Vec<Workspace>,
    pub active: u64,
}

impl Default for Workspaces {
    fn default() -> Self {
        Workspaces {
            list: vec![Workspace {
                id: 0,
                name: "Pessoal".into(),
                color: COLORS[0],
            }],
            active: 0,
        }
    }
}

impl Workspaces {
    pub fn get(&self, id: u64) -> Option<&Workspace> {
        self.list.iter().find(|w| w.id == id)
    }

    /// O espaço existe? (Senão, abas dele vão para o primeiro.)
    pub fn fix(&self, id: u64) -> u64 {
        if self.get(id).is_some() {
            id
        } else {
            self.list[0].id
        }
    }

    /// Cria um espaço com a próxima cor livre.
    pub fn add(&mut self, name: &str) -> u64 {
        let id = self.list.iter().map(|w| w.id).max().unwrap_or(0) + 1;
        let used: Vec<u32> = self.list.iter().map(|w| w.color).collect();
        let color = COLORS
            .iter()
            .copied()
            .find(|c| !used.contains(c))
            .unwrap_or(COLORS[id as usize % COLORS.len()]);
        let name = if name.trim().is_empty() {
            format!("Espaço {}", self.list.len() + 1)
        } else {
            name.trim().chars().take(40).collect()
        };
        self.list.push(Workspace { id, name, color });
        id
    }

    pub fn rename(&mut self, id: u64, name: &str) {
        if let Some(w) = self.list.iter_mut().find(|w| w.id == id) {
            let n: String = name.trim().chars().take(40).collect();
            if !n.is_empty() {
                w.name = n;
            }
        }
    }

    /// Passa para a próxima cor da paleta.
    pub fn cycle_color(&mut self, id: u64) {
        if let Some(w) = self.list.iter_mut().find(|w| w.id == id) {
            let i = COLORS.iter().position(|c| *c == w.color).unwrap_or(0);
            w.color = COLORS[(i + 1) % COLORS.len()];
        }
    }

    /// Apaga um espaço (nunca o último). Devolve o espaço que herda as abas.
    pub fn remove(&mut self, id: u64) -> Option<u64> {
        if self.list.len() <= 1 {
            return None;
        }
        let i = self.list.iter().position(|w| w.id == id)?;
        self.list.remove(i);
        let heir = self.list[i.saturating_sub(1).min(self.list.len() - 1)].id;
        if self.active == id {
            self.active = heir;
        }
        Some(heir)
    }

    /// Índice do espaço na lista (para atalhos e a barra de pontos).
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.list.iter().position(|w| w.id == id)
    }

    pub fn to_json(&self) -> Json {
        let list = self
            .list
            .iter()
            .map(|w| {
                Json::obj()
                    .with("id", w.id)
                    .with("name", w.name.as_str())
                    .with("color", w.color as u64)
            })
            .collect();
        Json::obj()
            .with("active", self.active)
            .with("list", Json::Arr(list))
    }

    /// Lê com tolerância (sem nenhum espaço válido, fica o padrão).
    pub fn from_json(j: &Json) -> Workspaces {
        let mut w = Workspaces::default();
        let list: Vec<Workspace> = j
            .arr("list")
            .iter()
            .filter_map(|x| {
                Some(Workspace {
                    id: x.u64("id")?,
                    name: x
                        .get_str("name")
                        .unwrap_or("Espaço")
                        .chars()
                        .take(40)
                        .collect(),
                    color: x.u64("color").map_or(COLORS[0], |c| c as u32 & 0xff_ffff),
                })
            })
            .take(32)
            .collect();
        if !list.is_empty() {
            w.list = list;
        }
        w.active = w.fix(j.u64("active").unwrap_or(0));
        w
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspaces_add_rename_remove() {
        let mut s = Workspaces::default();
        let a = s.add("");
        assert_eq!(s.get(a).unwrap().name, "Espaço 2");
        assert_ne!(s.get(a).unwrap().color, s.get(0).unwrap().color);
        s.rename(a, "  Trabalho ");
        assert_eq!(s.get(a).unwrap().name, "Trabalho");
        s.active = a;
        assert_eq!(s.remove(a), Some(0));
        assert_eq!(s.active, 0);
        assert_eq!(s.remove(0), None, "o último espaço fica");
    }

    #[test]
    fn workspaces_roundtrip_json() {
        let mut s = Workspaces::default();
        let w = s.add("Estudos");
        s.cycle_color(w);
        s.active = w;
        let r = Workspaces::from_json(&Json::parse(&s.to_json().to_compact()).unwrap());
        assert_eq!(r, s);
        let empty = Workspaces::from_json(&Json::obj().with("active", 9u64));
        assert_eq!(empty, Workspaces::default());
    }
}
