//! Favoritos com pastas.
//!
//! O modelo é uma árvore: a raiz (invisível) tem duas pastas fixas, a
//! **Barra de favoritos** (a que aparece na barra lateral) e **Outros
//! favoritos**. Cada item tem um id estável. O perfil guarda tudo em
//! `bookmarks.json` (gravação atômica); o `bookmarks.jsonl` antigo (lista
//! plana do `Ctrl+D`) é migrado para a barra na primeira leitura.
//!
//! Importar e exportar usam o formato HTML "Netscape Bookmark File", o que
//! Chrome, Firefox, Edge e Safari exportam e importam.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::json::{self, Json};

/// Id da pasta "Barra de favoritos".
pub const BAR: u64 = 1;
/// Id da pasta "Outros favoritos".
pub const OTHER: u64 = 2;
const ROOT: u64 = 0;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Folder(Vec<Node>),
    Url(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: u64,
    pub title: String,
    /// Criação (segundos Unix).
    pub added: u64,
    pub kind: Kind,
}

impl Node {
    pub fn url(&self) -> Option<&str> {
        match &self.kind {
            Kind::Url(u) => Some(u),
            Kind::Folder(_) => None,
        }
    }

    pub fn children(&self) -> &[Node] {
        match &self.kind {
            Kind::Folder(c) => c,
            Kind::Url(_) => &[],
        }
    }

    fn children_mut(&mut self) -> Option<&mut Vec<Node>> {
        match &mut self.kind {
            Kind::Folder(c) => Some(c),
            Kind::Url(_) => None,
        }
    }

    pub fn is_folder(&self) -> bool {
        matches!(self.kind, Kind::Folder(_))
    }

    fn find(&self, id: u64) -> Option<&Node> {
        if self.id == id {
            return Some(self);
        }
        self.children().iter().find_map(|c| c.find(id))
    }

    fn find_mut(&mut self, id: u64) -> Option<&mut Node> {
        if self.id == id {
            return Some(self);
        }
        self.children_mut()?.iter_mut().find_map(|c| c.find_mut(id))
    }

    /// Tira o nó `id` da subárvore e o devolve.
    fn take(&mut self, id: u64) -> Option<Node> {
        let kids = self.children_mut()?;
        if let Some(i) = kids.iter().position(|c| c.id == id) {
            return Some(kids.remove(i));
        }
        kids.iter_mut().find_map(|c| c.take(id))
    }

    fn contains(&self, id: u64) -> bool {
        self.find(id).is_some()
    }

    fn walk<'a>(&'a self, out: &mut Vec<&'a Node>) {
        out.push(self);
        for c in self.children() {
            c.walk(out);
        }
    }

    fn to_json(&self) -> Json {
        let mut o = Json::obj()
            .with("id", self.id)
            .with("title", self.title.as_str())
            .with("added", self.added);
        match &self.kind {
            Kind::Url(u) => {
                o.put("url", u.as_str());
            }
            Kind::Folder(c) => {
                o.put("children", Json::Arr(c.iter().map(Node::to_json).collect()));
            }
        }
        o
    }

    fn from_json(v: &Json) -> Option<Node> {
        let id = v.u64("id")?;
        let title = v.get_str("title").unwrap_or("").to_string();
        let added = v.u64("added").unwrap_or(0);
        let kind = match v.get_str("url") {
            Some(u) => Kind::Url(u.to_string()),
            None => Kind::Folder(
                v.arr("children")
                    .iter()
                    .filter_map(Node::from_json)
                    .collect(),
            ),
        };
        Some(Node {
            id,
            title,
            added,
            kind,
        })
    }
}

/// Um favorito achado numa busca, com o caminho de pastas.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub folder: String,
}

#[derive(Debug)]
pub struct Bookmarks {
    root: Node,
    next_id: u64,
    path: Option<PathBuf>,
    /// Muda a cada alteração (a interface redesenha quando muda).
    pub version: u64,
}

impl Bookmarks {
    /// Modelo vazio, só com as duas pastas fixas.
    pub fn empty(path: Option<PathBuf>) -> Bookmarks {
        let now = json::now_secs();
        let folder = |id, title: &str| Node {
            id,
            title: title.into(),
            added: now,
            kind: Kind::Folder(Vec::new()),
        };
        Bookmarks {
            root: Node {
                id: ROOT,
                title: String::new(),
                added: now,
                kind: Kind::Folder(vec![
                    folder(BAR, "Barra de favoritos"),
                    folder(OTHER, "Outros favoritos"),
                ]),
            },
            next_id: 3,
            path,
            version: 1,
        }
    }

    /// Lê `bookmarks.json` da pasta do perfil (ou migra o `bookmarks.jsonl`).
    pub fn load(profile: Option<&Path>) -> Bookmarks {
        let path = profile.map(|p| p.join("bookmarks.json"));
        let mut b = Bookmarks::empty(path.clone());
        let Some(path) = path else { return b };
        if let Some(v) = json::read_file(&path) {
            if let Some(root) = v.get("root").and_then(Node::from_json) {
                if root.find(BAR).is_some_and(Node::is_folder)
                    && root.find(OTHER).is_some_and(Node::is_folder)
                {
                    let mut all = Vec::new();
                    root.walk(&mut all);
                    let max = all.iter().map(|n| n.id).max().unwrap_or(2);
                    b.next_id = v.u64("next_id").unwrap_or(0).max(max + 1);
                    b.root = root;
                }
            }
            return b;
        }
        // Migração da lista plana antiga.
        if let Some(old) = profile.map(|p| p.join("bookmarks.jsonl")) {
            if let Ok(text) = std::fs::read_to_string(&old) {
                for line in text.lines() {
                    if let Ok(v) = Json::parse(line.trim()) {
                        if let Some(url) = v.get_str("url") {
                            let title = v.get_str("title").unwrap_or("").to_string();
                            let id = b.add(BAR, &title, url, None);
                            if let (Some(id), Some(ts)) = (id, v.u64("ts")) {
                                if let Some(n) = b.root.find_mut(id) {
                                    n.added = ts;
                                }
                            }
                        }
                    }
                }
                b.save();
            }
        }
        b
    }

    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        let v = Json::obj()
            .with("version", 1u64)
            .with("next_id", self.next_id)
            .with("root", self.root.to_json());
        if let Err(e) = json::write_atomic(path, &v.to_pretty()) {
            eprintln!("rush: não foi possível gravar os favoritos: {e}");
        }
    }

    fn changed(&mut self) {
        self.version += 1;
        self.save();
    }

    pub fn get(&self, id: u64) -> Option<&Node> {
        self.root.find(id)
    }

    /// Conteúdo da barra de favoritos (a seção da barra lateral).
    pub fn bar(&self) -> &[Node] {
        self.root.find(BAR).map_or(&[], Node::children)
    }

    /// Pastas (id, título com recuo) para os seletores de pasta.
    pub fn folders(&self) -> Vec<(u64, String, usize)> {
        fn go(n: &Node, depth: usize, out: &mut Vec<(u64, String, usize)>) {
            for c in n.children() {
                if c.is_folder() {
                    out.push((c.id, c.title.clone(), depth));
                    go(c, depth + 1, out);
                }
            }
        }
        let mut out = Vec::new();
        go(&self.root, 0, &mut out);
        out
    }

    /// Pasta que contém `id`.
    pub fn parent_of(&self, id: u64) -> Option<u64> {
        fn go(n: &Node, id: u64) -> Option<u64> {
            for c in n.children() {
                if c.id == id {
                    return Some(n.id);
                }
                if let Some(p) = go(c, id) {
                    return Some(p);
                }
            }
            None
        }
        go(&self.root, id)
    }

    fn alloc(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn insert(&mut self, parent: u64, index: Option<usize>, node: Node) -> Option<u64> {
        let id = node.id;
        let kids = self.root.find_mut(parent)?.children_mut()?;
        let at = index.unwrap_or(kids.len()).min(kids.len());
        kids.insert(at, node);
        self.changed();
        Some(id)
    }

    /// Novo favorito em `parent` (no fim, ou em `index`).
    pub fn add(
        &mut self,
        parent: u64,
        title: &str,
        url: &str,
        index: Option<usize>,
    ) -> Option<u64> {
        if url.is_empty() {
            return None;
        }
        let node = Node {
            id: self.alloc(),
            title: clean_title(title, url),
            added: json::now_secs(),
            kind: Kind::Url(url.to_string()),
        };
        self.insert(parent, index, node)
    }

    pub fn add_folder(&mut self, parent: u64, title: &str, index: Option<usize>) -> Option<u64> {
        let title = if title.trim().is_empty() {
            "Nova pasta"
        } else {
            title.trim()
        };
        let node = Node {
            id: self.alloc(),
            title: title.to_string(),
            added: json::now_secs(),
            kind: Kind::Folder(Vec::new()),
        };
        self.insert(parent, index, node)
    }

    /// Muda o título (e o endereço, se for favorito). As pastas fixas só
    /// podem ser renomeadas de volta pelo código.
    pub fn update(&mut self, id: u64, title: Option<&str>, url: Option<&str>) -> bool {
        if id == ROOT || id == BAR || id == OTHER {
            return false;
        }
        let Some(n) = self.root.find_mut(id) else {
            return false;
        };
        if let Some(t) = title {
            let t = t.trim();
            if !t.is_empty() {
                n.title = t.to_string();
            }
        }
        if let (Some(u), Kind::Url(cur)) = (url, &mut n.kind) {
            if !u.trim().is_empty() {
                *cur = u.trim().to_string();
            }
        }
        self.changed();
        true
    }

    /// Move `id` para `parent`, na posição `index` (fim se `None`). Uma pasta
    /// não entra nela mesma nem numa subpasta.
    pub fn move_to(&mut self, id: u64, parent: u64, index: Option<usize>) -> bool {
        if matches!(id, ROOT | BAR | OTHER) {
            return false;
        }
        let Some(node) = self.root.find(id) else {
            return false;
        };
        if node.contains(parent) || !self.root.find(parent).is_some_and(Node::is_folder) {
            return false;
        }
        let old_parent = self.parent_of(id);
        let old_index = old_parent
            .and_then(|p| self.root.find(p))
            .and_then(|p| p.children().iter().position(|c| c.id == id));
        let Some(node) = self.root.take(id) else {
            return false;
        };
        // Mover para baixo na mesma pasta: a remoção já deslocou o índice.
        let index = match (index, old_parent, old_index) {
            (Some(i), Some(p), Some(oi)) if p == parent && oi < i => Some(i - 1),
            (i, _, _) => i,
        };
        self.insert(parent, index, node).is_some()
    }

    pub fn remove(&mut self, id: u64) -> bool {
        if matches!(id, ROOT | BAR | OTHER) {
            return false;
        }
        let ok = self.root.take(id).is_some();
        if ok {
            self.changed();
        }
        ok
    }

    /// Primeiro favorito com este endereço.
    pub fn find_url(&self, url: &str) -> Option<u64> {
        let mut all = Vec::new();
        self.root.walk(&mut all);
        all.into_iter().find(|n| n.url() == Some(url)).map(|n| n.id)
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        !url.is_empty() && self.find_url(url).is_some()
    }

    /// Busca por título ou endereço (sem diferenciar maiúsculas e acentos simples).
    pub fn search(&self, query: &str) -> Vec<Found> {
        let q = fold(query.trim());
        let mut out = Vec::new();
        fn go(n: &Node, path: &str, q: &str, out: &mut Vec<Found>) {
            for c in n.children() {
                match &c.kind {
                    Kind::Url(u) => {
                        if q.is_empty() || fold(&c.title).contains(q) || fold(u).contains(q) {
                            out.push(Found {
                                id: c.id,
                                title: c.title.clone(),
                                url: u.clone(),
                                folder: path.to_string(),
                            });
                        }
                    }
                    Kind::Folder(_) => {
                        let p = if path.is_empty() {
                            c.title.clone()
                        } else {
                            format!("{path} › {}", c.title)
                        };
                        go(c, &p, q, out);
                    }
                }
            }
        }
        go(&self.root, "", &q, &mut out);
        out
    }

    /// A árvore inteira para as páginas internas.
    pub fn tree_json(&self) -> Json {
        Json::Arr(self.root.children().iter().map(Node::to_json).collect())
    }

    // ------------------------------------------------------ Netscape HTML

    /// Exporta no formato "Netscape Bookmark File".
    pub fn export_netscape(&self) -> String {
        let mut out = String::from(
            "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n\
             <!-- This is an automatically generated file.\n     \
             It will be read and overwritten.\n     DO NOT EDIT! -->\n\
             <META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n\
             <TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n",
        );
        fn go(n: &Node, depth: usize, out: &mut String) {
            let pad = "    ".repeat(depth);
            for c in n.children() {
                match &c.kind {
                    Kind::Url(u) => out.push_str(&format!(
                        "{pad}<DT><A HREF=\"{}\" ADD_DATE=\"{}\">{}</A>\n",
                        escape_html(u),
                        c.added,
                        escape_html(&c.title)
                    )),
                    Kind::Folder(_) => {
                        let special = match c.id {
                            BAR => " PERSONAL_TOOLBAR_FOLDER=\"true\"",
                            OTHER => " UNFILED_BOOKMARKS_FOLDER=\"true\"",
                            _ => "",
                        };
                        out.push_str(&format!(
                            "{pad}<DT><H3 ADD_DATE=\"{}\"{special}>{}</H3>\n{pad}<DL><p>\n",
                            c.added,
                            escape_html(&c.title)
                        ));
                        go(c, depth + 1, out);
                        out.push_str(&format!("{pad}</DL><p>\n"));
                    }
                }
            }
        }
        go(&self.root, 1, &mut out);
        out.push_str("</DL><p>\n");
        out
    }

    /// Importa um arquivo "Netscape Bookmark File". A barra do arquivo
    /// (`PERSONAL_TOOLBAR_FOLDER`) vai para a nossa barra se ela estiver
    /// vazia, e os "outros favoritos" (`UNFILED_BOOKMARKS_FOLDER`) para os
    /// nossos se eles estiverem vazios; o resto entra na pasta "Importados"
    /// de "Outros favoritos". O que já é favorito não entra de novo. Devolve
    /// quantos entraram.
    pub fn import_netscape(&mut self, html: &str) -> usize {
        let seen = self.urls();
        let bar_empty = self.bar().is_empty();
        let other_empty = self.get(OTHER).is_some_and(|n| n.children().is_empty());
        let mut m = Merge::default();
        let mut rest = Vec::new();
        for item in parse_netscape(html) {
            match item {
                Parsed::Folder {
                    special: Special::Toolbar,
                    children,
                    ..
                } if bar_empty => self.merge_into(BAR, children, &seen, &mut m),
                Parsed::Folder {
                    special: Special::Unfiled,
                    children,
                    ..
                } if other_empty => self.merge_into(OTHER, children, &seen, &mut m),
                other => rest.push(other),
            }
        }
        if !rest.is_empty() {
            let folder = Parsed::Folder {
                title: "Importados".into(),
                added: None,
                special: Special::None,
                children: rest,
            };
            self.merge_into(OTHER, vec![folder], &seen, &mut m);
        }
        self.changed();
        m.links
    }

    /// Junta uma lista lida de outro navegador: a barra na nossa barra, o
    /// resto em "Outros favoritos". Pastas de mesmo nome no mesmo lugar viram
    /// uma só e um endereço que já é favorito, em qualquer pasta, não entra
    /// de novo.
    pub fn merge(&mut self, items: Vec<Parsed>) -> Merge {
        let seen = self.urls();
        let mut m = Merge::default();
        for item in items {
            match item {
                Parsed::Folder {
                    special: Special::Toolbar,
                    children,
                    ..
                } => self.merge_into(BAR, children, &seen, &mut m),
                Parsed::Folder {
                    special: Special::Unfiled,
                    children,
                    ..
                } => self.merge_into(OTHER, children, &seen, &mut m),
                other => self.merge_into(OTHER, vec![other], &seen, &mut m),
            }
        }
        if !m.ids.is_empty() {
            self.changed();
        }
        m
    }

    /// Tira o que [`Bookmarks::merge`] pôs e ainda está aqui. Uma pasta que
    /// a pessoa usou depois fica. Devolve quantos favoritos saíram.
    pub fn unmerge(&mut self, ids: &HashSet<u64>) -> usize {
        fn go(n: &mut Node, ids: &HashSet<u64>) -> usize {
            let Some(kids) = n.children_mut() else {
                return 0;
            };
            let mut out: usize = kids.iter_mut().map(|k| go(k, ids)).sum();
            kids.retain(|k| {
                let drop = ids.contains(&k.id) && k.children().is_empty();
                out += usize::from(drop && !k.is_folder());
                !drop
            });
            out
        }
        let n = go(&mut self.root, ids);
        self.changed();
        n
    }

    fn urls(&self) -> HashSet<String> {
        let mut all = Vec::new();
        self.root.walk(&mut all);
        all.iter()
            .filter_map(|n| n.url().map(str::to_string))
            .collect()
    }

    fn merge_into(
        &mut self,
        parent: u64,
        items: Vec<Parsed>,
        seen: &HashSet<String>,
        m: &mut Merge,
    ) {
        let next = &mut self.next_id;
        if let Some(n) = self.root.find_mut(parent) {
            merge_node(n, items, seen, next, m, 2);
        }
    }
}

/// O que uma junção pôs.
#[derive(Debug, Default, PartialEq)]
pub struct Merge {
    pub links: usize,
    /// Já eram favoritos.
    pub same: usize,
    /// Ids novos (favoritos e pastas).
    pub ids: Vec<u64>,
}

/// Mais fundo que isto o arquivo do perfil não se lê de volta (o JSON tem
/// teto de aninhamento): o que vier abaixo fica nesta pasta.
const MAX_DEPTH: usize = 24;

fn merge_node(
    at: &mut Node,
    items: Vec<Parsed>,
    seen: &HashSet<String>,
    next: &mut u64,
    m: &mut Merge,
    depth: usize,
) {
    /// Sobra algo desta pasta? (Vazia no arquivo, ela vem vazia.)
    fn worth(items: &[Parsed], seen: &HashSet<String>) -> bool {
        items.is_empty()
            || items.iter().any(|i| match i {
                Parsed::Link { url, .. } => !seen.contains(url),
                Parsed::Folder { children, .. } => worth(children, seen),
            })
    }
    let mut deeper: Vec<Parsed> = Vec::new();
    let Some(kids) = at.children_mut() else {
        return;
    };
    for item in items {
        match item {
            Parsed::Link { title, url, added } => {
                if seen.contains(&url) {
                    m.same += 1;
                    continue;
                }
                let n = Node {
                    id: take_id(next),
                    title: clean_title(&title, &url),
                    added: added.unwrap_or_else(json::now_secs),
                    kind: Kind::Url(url),
                };
                m.ids.push(n.id);
                m.links += 1;
                kids.push(n);
            }
            Parsed::Folder {
                title,
                added,
                children,
                ..
            } => {
                if depth >= MAX_DEPTH {
                    deeper.extend(children);
                    continue;
                }
                let title: String = title.trim().chars().take(500).collect();
                let title = if title.is_empty() {
                    "Pasta".to_string()
                } else {
                    title
                };
                let old = kids
                    .iter()
                    .position(|k| k.is_folder() && k.title == title);
                let i = match old {
                    Some(i) => i,
                    None if !worth(&children, seen) => {
                        m.same += links_in(&children);
                        continue;
                    }
                    None => {
                        let n = Node {
                            id: take_id(next),
                            title,
                            added: added.unwrap_or_else(json::now_secs),
                            kind: Kind::Folder(Vec::new()),
                        };
                        m.ids.push(n.id);
                        kids.push(n);
                        kids.len() - 1
                    }
                };
                merge_node(&mut kids[i], children, seen, next, m, depth + 1);
            }
        }
    }
    if !deeper.is_empty() {
        merge_node(at, deeper, seen, next, m, depth);
    }
}

fn take_id(next: &mut u64) -> u64 {
    *next += 1;
    *next - 1
}

fn links_in(items: &[Parsed]) -> usize {
    items
        .iter()
        .map(|i| match i {
            Parsed::Link { .. } => 1,
            Parsed::Folder { children, .. } => links_in(children),
        })
        .sum()
}

fn clean_title(title: &str, url: &str) -> String {
    let t: String = title.trim().chars().take(500).collect();
    if t.is_empty() {
        rush_core::display_host(url).to_string()
    } else {
        t
    }
}

/// Minúsculas e sem os acentos mais comuns, para a busca.
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn unescape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.bytes().take(12).position(|b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16)
                .ok()
                .and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Pasta especial do outro navegador.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Special {
    None,
    Toolbar,
    Unfiled,
}

/// Favoritos de fora, antes de entrar na árvore.
#[derive(Debug, PartialEq)]
pub enum Parsed {
    Link {
        title: String,
        url: String,
        added: Option<u64>,
    },
    Folder {
        title: String,
        added: Option<u64>,
        special: Special,
        children: Vec<Parsed>,
    },
}

/// Valor de um atributo numa tag (`<A HREF="..." ADD_DATE=...>`).
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let pat = name.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(&pat) {
        let at = from + i;
        from = at + pat.len();
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace();
        let rest = lower[at + pat.len()..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let off = tag.len() - rest.len() + 1;
        let v = tag[off..].trim_start();
        let val = match v.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let body = &v[1..];
                body.find(q).map_or(body, |e| &body[..e])
            }
            _ => v
                .find(|c: char| c.is_whitespace() || c == '>')
                .map_or(v, |e| &v[..e]),
        };
        return Some(unescape_html(val));
    }
    None
}

/// Pasta lida num `<H3>` esperando a `<DL>` dela: título, data, tipo.
type PendingFolder = (String, Option<u64>, Special);

/// Lê o HTML "Netscape Bookmark File" numa árvore. Tolerante: ignora o
/// que não é `<DL>`, `<H3>` ou `<A>`.
fn parse_netscape(html: &str) -> Vec<Parsed> {
    // Pilha de listas abertas; a pasta pendente (de um `<H3>`) recebe a
    // próxima `<DL>`.
    let mut stack: Vec<(Option<PendingFolder>, Vec<Parsed>)> = vec![(None, Vec::new())];
    let mut pending: Option<PendingFolder> = None;
    let mut i = 0;
    let mut opened_root = false;
    // Listas abertas além do teto: o que têm fica na última pasta.
    let mut flat = 0usize;
    while let Some(off) = html[i..].find('<') {
        let start = i + off;
        let Some(end_off) = html[start..].find('>') else {
            break;
        };
        let end = start + end_off;
        let tag = &html[start + 1..end];
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase();
        let closing = tag.starts_with('/');
        i = end + 1;
        match (name.as_str(), closing) {
            ("dl", false) => {
                if !opened_root && pending.is_none() {
                    // A `<DL>` de fora: a própria raiz.
                    opened_root = true;
                } else if stack.len() >= 64 {
                    flat += 1;
                    pending = None;
                } else {
                    stack.push((pending.take(), Vec::new()));
                }
            }
            ("dl", true) => {
                if flat > 0 {
                    flat -= 1;
                } else if stack.len() > 1 {
                    if let Some((Some((title, added, special)), children)) = stack.pop() {
                        if let Some(top) = stack.last_mut() {
                            top.1.push(Parsed::Folder {
                                title,
                                added,
                                special,
                                children,
                            });
                        }
                    }
                }
            }
            ("h3", false) => {
                let text_end = html[i..].find('<').map_or(html.len(), |e| i + e);
                let title = unescape_html(html[i..text_end].trim());
                let special = if attr(tag, "PERSONAL_TOOLBAR_FOLDER").is_some() {
                    Special::Toolbar
                } else if attr(tag, "UNFILED_BOOKMARKS_FOLDER").is_some() {
                    Special::Unfiled
                } else {
                    Special::None
                };
                let added = attr(tag, "ADD_DATE").and_then(|v| v.parse().ok());
                // Pasta sem `<DL>` a seguir (vazia e malformada) ainda vale.
                if let Some((t, a, s)) = pending.replace((title, added, special)) {
                    if let Some(top) = stack.last_mut() {
                        top.1.push(Parsed::Folder {
                            title: t,
                            added: a,
                            special: s,
                            children: Vec::new(),
                        });
                    }
                }
            }
            ("a", false) => {
                let text_end = html[i..].find("</").map_or(html.len(), |e| i + e);
                let title = unescape_html(html[i..text_end].trim());
                if let Some(url) = attr(tag, "HREF").filter(|u| from_file(u)) {
                    let added = attr(tag, "ADD_DATE").and_then(|v| v.parse().ok());
                    if let Some(top) = stack.last_mut() {
                        top.1.push(Parsed::Link { title, url, added });
                    }
                }
            }
            _ => {}
        }
    }
    // Pastas que não fecharam.
    while stack.len() > 1 {
        if let Some((head, children)) = stack.pop() {
            let (title, added, special) = head.unwrap_or_default_folder();
            if let Some(top) = stack.last_mut() {
                top.1.push(Parsed::Folder {
                    title,
                    added,
                    special,
                    children,
                });
            }
        }
    }
    stack.pop().map(|(_, v)| v).unwrap_or_default()
}

/// Endereço que um arquivo de fora pode trazer (nada de `javascript:`).
fn from_file(url: &str) -> bool {
    let l = url.to_ascii_lowercase();
    l.starts_with("file:") || crate::import::browsers::importable(url)
}

trait FolderHead {
    fn unwrap_or_default_folder(self) -> (String, Option<u64>, Special);
}

impl FolderHead for Option<(String, Option<u64>, Special)> {
    fn unwrap_or_default_folder(self) -> (String, Option<u64>, Special) {
        self.unwrap_or_else(|| ("Pasta".into(), None, Special::None))
    }
}

// ------------------------------------------------------------ instância global

/// Favoritos do perfil, compartilhados pela janela e pelas páginas internas.
pub fn store() -> &'static Mutex<Bookmarks> {
    static STORE: OnceLock<Mutex<Bookmarks>> = OnceLock::new();
    STORE.get_or_init(|| {
        if crate::profile::is_private() {
            // Os do perfil, só para ler: sem caminho, nada é gravado.
            let dir = crate::profile::real_dir();
            let has = dir.as_ref().is_some_and(|d| d.join("bookmarks.json").is_file());
            let mut b = Bookmarks::load(dir.as_deref().filter(|_| has));
            b.path = None;
            return Mutex::new(b);
        }
        let dir = crate::internal::profile_dir();
        Mutex::new(Bookmarks::load(dir.as_deref()))
    })
}

/// Trava o modelo (um envenenamento não derruba a interface).
pub fn lock() -> std::sync::MutexGuard<'static, Bookmarks> {
    store().lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(n: &[Node]) -> Vec<String> {
        n.iter().map(|n| n.title.clone()).collect()
    }

    #[test]
    fn folders_add_move_remove() {
        let mut b = Bookmarks::empty(None);
        let a = b.add(BAR, "A", "https://a.test/", None).unwrap();
        let f = b.add_folder(BAR, "Pasta", None).unwrap();
        let c = b.add(f, "C", "https://c.test/", None).unwrap();
        assert_eq!(titles(b.bar()), ["A", "Pasta"]);
        assert!(b.move_to(a, f, Some(0)));
        assert_eq!(titles(b.bar()), ["Pasta"]);
        assert_eq!(titles(b.get(f).unwrap().children()), ["A", "C"]);
        // Reordenar na mesma pasta: A desce para depois de C.
        assert!(b.move_to(a, f, Some(2)));
        assert_eq!(titles(b.get(f).unwrap().children()), ["C", "A"]);
        // Uma pasta não entra nela mesma.
        let sub = b.add_folder(f, "Sub", None).unwrap();
        assert!(!b.move_to(f, sub, None));
        assert!(!b.move_to(BAR, OTHER, None));
        assert!(b.update(c, Some("Cê"), Some("https://c2.test/")));
        assert_eq!(b.get(c).unwrap().url(), Some("https://c2.test/"));
        assert_eq!(b.find_url("https://c2.test/"), Some(c));
        assert!(b.remove(f));
        assert!(b.get(c).is_none() && b.get(a).is_none());
        assert!(!b.remove(BAR));
    }

    #[test]
    fn search_folds_case_and_accents() {
        let mut b = Bookmarks::empty(None);
        let f = b.add_folder(OTHER, "Notícias", None).unwrap();
        b.add(f, "Página de Ciência", "https://ciencia.test/", None);
        b.add(BAR, "Rust", "https://rust-lang.org/", None);
        let r = b.search("CIENCIA");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].folder, "Outros favoritos › Notícias");
        assert_eq!(b.search("rust-lang").len(), 1);
        assert_eq!(b.search("").len(), 2);
    }

    #[test]
    fn netscape_roundtrip_keeps_structure() {
        let mut b = Bookmarks::empty(None);
        b.add(BAR, "Rust & <Co>", "https://rust-lang.org/?a=1&b=2", None);
        let f = b.add_folder(BAR, "Trabalho", None).unwrap();
        b.add(f, "Docs", "https://docs.test/", None);
        let sub = b.add_folder(f, "Fundo \"aspas\"", None).unwrap();
        b.add(sub, "Fundo", "https://deep.test/", None);
        b.add(OTHER, "Outro", "https://other.test/", None);
        b.add_folder(OTHER, "Vazia", None);
        let html = b.export_netscape();
        assert!(html.starts_with("<!DOCTYPE NETSCAPE-Bookmark-file-1>"));

        let mut c = Bookmarks::empty(None);
        assert_eq!(c.import_netscape(&html), 4, "quatro links");
        let strip = |n: &Node| -> Json {
            fn go(n: &Node) -> Json {
                let mut o = Json::obj().with("title", n.title.as_str());
                match &n.kind {
                    Kind::Url(u) => o.put("url", u.as_str()),
                    Kind::Folder(k) => o.put("children", Json::Arr(k.iter().map(go).collect())),
                };
                o
            }
            go(n)
        };
        assert_eq!(strip(&b.root), strip(&c.root));
        assert_eq!(c.bar()[0].title, "Rust & <Co>");
        assert_eq!(c.bar()[0].url(), Some("https://rust-lang.org/?a=1&b=2"));
    }

    #[test]
    fn imports_chrome_and_firefox_exports() {
        let chrome = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<!-- This is an automatically generated file. -->
<META HTTP-EQUIV="Content-Type" CONTENT="text/html; charset=UTF-8">
<TITLE>Bookmarks</TITLE>
<H1>Bookmarks</H1>
<DL><p>
    <DT><H3 ADD_DATE="1700000000" LAST_MODIFIED="1700000001" PERSONAL_TOOLBAR_FOLDER="true">Bookmarks bar</H3>
    <DL><p>
        <DT><A HREF="https://example.com/" ADD_DATE="1700000002" ICON="data:image/png;base64,AAA">Example</A>
        <DT><H3 ADD_DATE="1700000003">Dev</H3>
        <DL><p>
            <DT><A HREF="https://github.com/">GitHub</A>
        </DL><p>
    </DL><p>
    <DT><H3>Other bookmarks</H3>
    <DL><p>
        <DT><A HREF="https://news.test/">News &amp; more</A>
    </DL><p>
</DL><p>"#;
        let mut b = Bookmarks::empty(None);
        assert_eq!(b.import_netscape(chrome), 3);
        assert_eq!(titles(b.bar()), ["Example", "Dev"]);
        assert_eq!(b.bar()[0].added, 1700000002);
        let other = b.get(OTHER).unwrap().children();
        assert_eq!(titles(other), ["Importados"]);
        assert_eq!(other[0].children()[0].children()[0].title, "News & more");

        // Firefox: menu no topo, barra e "outros" marcados; `<DD>` e `<HR>`.
        let firefox = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<DL><p>
    <DT><A HREF="https://menu.test/">Menu item</A>
    <HR>
    <DT><H3 PERSONAL_TOOLBAR_FOLDER="true">Bookmarks Toolbar</H3>
    <DD>Add bookmarks to this folder
    <DL><p>
        <DT><A HREF="https://bar.test/" ADD_DATE='1600000000'>Bar</A>
    </DL><p>
    <DT><H3 UNFILED_BOOKMARKS_FOLDER="true">Other Bookmarks</H3>
    <DL><p>
    </DL><p>
</DL>"#;
        let mut f = Bookmarks::empty(None);
        f.add(BAR, "Já existia", "https://old.test/", None);
        assert_eq!(f.import_netscape(firefox), 2);
        // A barra já tinha itens: a do Firefox vira pasta em "Importados".
        assert_eq!(titles(f.bar()), ["Já existia"]);
        let imported = &f.get(OTHER).unwrap().children()[0];
        assert_eq!(imported.title, "Importados");
        assert_eq!(
            titles(imported.children()),
            ["Menu item", "Bookmarks Toolbar"]
        );
    }

    #[test]
    fn persists_and_migrates_old_list() {
        let dir = std::env::temp_dir().join(format!("rush-bm-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("bookmarks.jsonl"),
            "{\"url\":\"https://a.test/\",\"title\":\"A\",\"ts\":5}\n",
        )
        .unwrap();
        let b = Bookmarks::load(Some(&dir));
        assert_eq!(titles(b.bar()), ["A"]);
        assert_eq!(b.bar()[0].added, 5);
        assert!(dir.join("bookmarks.json").exists());
        let mut b2 = Bookmarks::load(Some(&dir));
        let f = b2.add_folder(OTHER, "X", None).unwrap();
        let b3 = Bookmarks::load(Some(&dir));
        assert!(b3.get(f).is_some());
        // Ids novos não colidem com os gravados.
        let mut b3 = b3;
        assert!(b3.add(BAR, "B", "https://b.test/", None).unwrap() > f);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
