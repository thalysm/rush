//! De quem são as pastas: no disco o nome da origem vira um hash, e para
//! apagar os dados de um site é preciso saber quais são dele.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// O que apagar do que os sites guardaram.
#[derive(Clone, Copy, Default)]
pub struct Pick<'a> {
    /// Só o que mudou desde então (`None`: tudo).
    pub since: Option<SystemTime>,
    /// Só destas chaves (`None`: de todas).
    pub of: Option<&'a dyn Fn(&str) -> bool>,
    /// Chaves que podem ter dados de antes de existir a lista de nomes.
    pub old: &'a [String],
}

impl Pick<'_> {
    pub fn wants(&self, key: &str) -> bool {
        self.of.map_or(true, |f| f(key))
    }

    /// `path` (um arquivo, ou uma pasta de arquivos) está no período?
    pub fn recent(&self, path: &Path) -> bool {
        let Some(since) = self.since else { return true };
        let at = |p: &Path| p.metadata().and_then(|m| m.modified()).ok();
        let inner = std::fs::read_dir(path).into_iter().flatten().flatten();
        inner
            .filter_map(|e| at(&e.path()))
            .chain(at(path))
            .any(|t| t >= since)
    }
}

/// As chaves de armazenamento que já guardaram algo, uma por linha.
pub struct Names {
    path: Option<PathBuf>,
    seen: BTreeSet<String>,
}

impl Names {
    /// `path`: o arquivo da lista (`None`: só na memória).
    pub fn open(path: Option<PathBuf>) -> Names {
        let text = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
        let seen = text
            .iter()
            .flat_map(|t| t.lines())
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        Names { path, seen }
    }

    /// `key` vai guardar algo.
    pub fn note(&mut self, key: &str) {
        if self.seen.contains(key) || key.contains(['\n', '\r']) {
            return;
        }
        self.seen.insert(key.to_string());
        let Some(p) = &self.path else { return };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p);
        let _ = file.and_then(|mut f| f.write_all(format!("{key}\n").as_bytes()));
    }

    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.seen.iter()
    }

    /// Tira as chaves de `gone` da lista.
    pub fn forget(&mut self, gone: &BTreeSet<String>) {
        let n = self.seen.len();
        self.seen.retain(|k| !gone.contains(k));
        let Some(p) = self.path.as_ref().filter(|_| self.seen.len() != n) else {
            return;
        };
        let text: String = self.seen.iter().map(|k| format!("{k}\n")).collect();
        let _ = crate::log::write_atomic(p, text.as_bytes());
    }
}
