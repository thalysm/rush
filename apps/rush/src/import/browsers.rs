//! Onde cada navegador guarda favoritos e histórico, e como lê-los.
//!
//! Só estes arquivos são tocados: `Bookmarks` e `History` (família Chromium)
//! e `places.sqlite` (Firefox). O histórico é copiado antes de ler e nada é
//! escrito na pasta do outro navegador. Senhas, cookies e chaves de outros
//! navegadores não são lidos, em nenhuma hipótese: senhas entram só pelo CSV
//! que a própria pessoa exportou.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::sqlite::{Db, Value};
use crate::bookmarks::{Parsed, Special};
use crate::history::Visit;
use crate::json::Json;

/// Maior arquivo `Bookmarks` aceito.
const MAX_JSON: u64 = 64 << 20;
/// Mais que o histórico do Rush guarda não adianta ler.
pub const MAX_VISITS: usize = 50_000;
const MAX_BOOKMARKS: usize = 50_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Chromium,
    /// Como Chromium, mas a pasta do navegador pode ser o próprio perfil.
    Opera,
    Firefox,
}

struct Browser {
    key: &'static str,
    name: &'static str,
    family: Family,
    /// `Local` ou `Roaming`, e o caminho dentro dela.
    dir: (&'static str, &'static str),
}

const BROWSERS: [Browser; 7] = [
    Browser {
        key: "chrome",
        name: "Google Chrome",
        family: Family::Chromium,
        dir: ("Local", "Google/Chrome/User Data"),
    },
    Browser {
        key: "edge",
        name: "Microsoft Edge",
        family: Family::Chromium,
        dir: ("Local", "Microsoft/Edge/User Data"),
    },
    Browser {
        key: "brave",
        name: "Brave",
        family: Family::Chromium,
        dir: ("Local", "BraveSoftware/Brave-Browser/User Data"),
    },
    Browser {
        key: "opera",
        name: "Opera",
        family: Family::Opera,
        dir: ("Roaming", "Opera Software/Opera Stable"),
    },
    Browser {
        key: "opera-gx",
        name: "Opera GX",
        family: Family::Opera,
        dir: ("Roaming", "Opera Software/Opera GX Stable"),
    },
    Browser {
        key: "vivaldi",
        name: "Vivaldi",
        family: Family::Chromium,
        dir: ("Local", "Vivaldi/User Data"),
    },
    Browser {
        key: "firefox",
        name: "Mozilla Firefox",
        family: Family::Firefox,
        dir: ("Roaming", "Mozilla/Firefox/Profiles"),
    },
];

/// Um perfil que dá para importar.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub browser: &'static str,
    pub name: &'static str,
    /// Nome da pasta (vazio: a do navegador).
    pub profile: String,
    /// Como a página mostra o perfil.
    pub label: String,
    dir: PathBuf,
    firefox: bool,
}

/// Pastas de dados do usuário. `RUSH_IMPORT_ROOT=<pasta>` troca as duas por
/// `<pasta>/Local` e `<pasta>/Roaming` (testes).
fn root(which: &str) -> Option<PathBuf> {
    if let Some(r) = std::env::var_os("RUSH_IMPORT_ROOT") {
        return Some(PathBuf::from(r).join(which));
    }
    let var = if which == "Local" {
        "LOCALAPPDATA"
    } else {
        "APPDATA"
    };
    std::env::var_os(var).map(PathBuf::from)
}

fn has_data(dir: &Path, firefox: bool) -> bool {
    let names: &[&str] = if firefox {
        &["places.sqlite"]
    } else {
        &["Bookmarks", "History"]
    };
    names.iter().any(|n| dir.join(n).is_file())
}

fn label(family: Family, profile: &str) -> String {
    match profile {
        "" | "Default" => "Perfil principal".into(),
        // `abcd1234.default-release`: o que vem depois do ponto.
        p if family == Family::Firefox => p.split_once('.').map_or(p, |(_, n)| n).into(),
        p => match p.strip_prefix("Profile ") {
            Some(n) => format!("Perfil {n}"),
            None => p.into(),
        },
    }
}

/// Os perfis instalados. Só confere que os arquivos existem; não abre
/// nenhum.
pub fn sources_in(root: &dyn Fn(&str) -> Option<PathBuf>) -> Vec<Source> {
    let mut out = Vec::new();
    for b in &BROWSERS {
        let Some(dir) = root(b.dir.0).map(|r| r.join(b.dir.1)) else {
            continue;
        };
        let firefox = b.family == Family::Firefox;
        let mut push = |profile: String, dir: PathBuf| {
            if has_data(&dir, firefox) {
                out.push(Source {
                    browser: b.key,
                    name: b.name,
                    label: label(b.family, &profile),
                    profile,
                    dir,
                    firefox,
                });
            }
        };
        if b.family == Family::Opera {
            push(String::new(), dir.clone());
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<String> = rd
            .flatten()
            .take(4096)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| firefox || n == "Default" || n.starts_with("Profile "))
            .collect();
        names.sort_by_key(|n| (n != "Default", n.len(), n.clone()));
        for n in names.into_iter().take(64) {
            let d = dir.join(&n);
            push(n, d);
        }
    }
    out
}

pub fn sources() -> Vec<Source> {
    sources_in(&root)
}

/// O que um perfil tem.
#[derive(Debug, Default)]
pub struct Found {
    /// Pastas de cima marcadas como barra ou outros.
    pub bookmarks: Vec<Parsed>,
    /// Do mais antigo para o mais novo.
    pub visits: Vec<Visit>,
}

impl Source {
    pub fn read(&self) -> Result<Found, String> {
        if self.firefox {
            let db = Copied::new(&self.dir.join("places.sqlite"))?;
            return firefox(&db.path);
        }
        let mut f = Found::default();
        let b = self.dir.join("Bookmarks");
        if b.is_file() {
            f.bookmarks = chromium_bookmarks(&read_text(&b)?)?;
        }
        let h = self.dir.join("History");
        if h.is_file() {
            f.visits = chromium_history(&Copied::new(&h)?.path)?;
        }
        Ok(f)
    }
}

fn read_text(p: &Path) -> Result<String, String> {
    let io = |e: std::io::Error| format!("não foi possível ler os favoritos: {e}");
    let mut b = Vec::new();
    std::fs::File::open(p)
        .map_err(io)?
        .take(MAX_JSON + 1)
        .read_to_end(&mut b)
        .map_err(io)?;
    if b.len() as u64 > MAX_JSON {
        return Err("o arquivo de favoritos é grande demais".into());
    }
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// Cópia temporária de um banco e do WAL dele; some ao soltar.
struct Copied {
    dir: PathBuf,
    path: PathBuf,
}

impl Copied {
    fn new(src: &Path) -> Result<Copied, String> {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("rush-importa-{}-{n}", std::process::id()));
        let c = Copied {
            path: dir.join("banco"),
            dir,
        };
        let busy = || {
            "o outro navegador está usando o histórico agora: feche-o e tente de novo".to_string()
        };
        std::fs::create_dir_all(&c.dir).map_err(|e| e.to_string())?;
        let side = |s: &str| {
            let mut p = src.as_os_str().to_owned();
            p.push(s);
            PathBuf::from(p)
        };
        let stamp = || {
            [src.to_path_buf(), side("-wal")].map(|p| {
                std::fs::metadata(p)
                    .ok()
                    .map(|m| (m.len(), m.modified().ok()))
            })
        };
        for _ in 0..4 {
            let before = stamp();
            let len = |i: usize| before[i].map_or(0, |(n, _)| n);
            if len(0) > super::sqlite::MAX_FILE || len(1) > super::sqlite::MAX_FILE {
                return Err("o histórico é grande demais".into());
            }
            // Transação pela metade no próprio arquivo: espera ela acabar.
            let open = std::fs::metadata(side("-journal")).is_ok_and(|m| m.len() > 0)
                && !journal_is_done(&side("-journal"));
            if !open {
                std::fs::copy(src, &c.path).map_err(|_| busy())?;
                let wal = c.dir.join("banco-wal");
                let _ = std::fs::remove_file(&wal);
                if before[1].is_some() {
                    std::fs::copy(side("-wal"), wal).map_err(|_| busy())?;
                }
                if stamp() == before {
                    return Ok(c);
                }
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Err(busy())
    }
}

/// Um diário com o começo zerado é o de uma transação que já terminou.
fn journal_is_done(p: &Path) -> bool {
    let mut h = [0u8; 8];
    std::fs::File::open(p)
        .and_then(|mut f| f.read_exact(&mut h))
        .map_or(true, |()| h == [0; 8])
}

impl Drop for Copied {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Só páginas: nada de `javascript:`, `chrome:` ou consultas do Firefox.
pub fn importable(url: &str) -> bool {
    let l = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    url.len() <= 8192
        && (l.starts_with("http://") || l == "https://")
        && !url.chars().any(char::is_control)
}

// ---------------------------------------------------------------- Chromium

/// De microssegundos desde 1601 para segundos Unix.
fn chrome_time(us: i64) -> Option<u64> {
    u64::try_from(us / 1_000_000 - 11_644_473_600)
        .ok()
        .filter(|s| *s > 0)
}

pub fn chromium_bookmarks(text: &str) -> Result<Vec<Parsed>, String> {
    fn nodes(list: &[Json], left: &mut usize) -> Vec<Parsed> {
        let mut out = Vec::new();
        for n in list {
            if *left == 0 {
                break;
            }
            let title = n.get_str("name").unwrap_or("").to_string();
            let added = n
                .get_str("date_added")
                .and_then(|s| s.parse().ok())
                .and_then(chrome_time);
            match n.get_str("url") {
                Some(u) if importable(u) => {
                    *left -= 1;
                    out.push(Parsed::Link {
                        title,
                        url: u.into(),
                        added,
                    });
                }
                Some(_) => {}
                None => out.push(Parsed::Folder {
                    title,
                    added,
                    special: Special::None,
                    children: nodes(n.arr("children"), left),
                }),
            }
        }
        out
    }
    let j = Json::parse(text).map_err(|e| format!("favoritos ilegíveis: {e}"))?;
    let mut left = MAX_BOOKMARKS;
    let mut out = Vec::new();
    for (key, special) in [
        ("bookmark_bar", Special::Toolbar),
        ("other", Special::Unfiled),
        ("synced", Special::Unfiled),
    ] {
        if let Some(r) = j.path(&format!("roots.{key}")) {
            out.push(Parsed::Folder {
                title: String::new(),
                added: None,
                special,
                children: nodes(r.arr("children"), &mut left),
            });
        }
    }
    Ok(out)
}

/// Junta endereços e visitas, guardando as mais novas.
fn visits(pages: HashMap<i64, (String, String)>, mut hits: Vec<(i64, u64)>) -> Vec<Visit> {
    hits.sort_by_key(|h| h.1);
    let from = hits.len().saturating_sub(MAX_VISITS);
    hits[from..]
        .iter()
        .filter_map(|(id, ts)| {
            let (url, title) = pages.get(id)?;
            Some(Visit {
                url: url.clone(),
                title: title.trim().chars().take(300).collect(),
                ts: *ts,
            })
        })
        .collect()
}

/// Lê os endereços que valem: `id`, `url`, `title`, `hidden`.
fn pages(db: &mut Db, table: &str) -> Result<HashMap<i64, (String, String)>, String> {
    let mut out = HashMap::new();
    db.rows(table, &["id", "url", "title", "hidden"], |r| {
        if let (Some(id), Some(url)) = (r[0].int(), r[1].text()) {
            if importable(url) && r[3].int().unwrap_or(0) == 0 {
                let title = r[2].text().unwrap_or("");
                out.insert(id, (url.to_string(), title.to_string()));
            }
        }
        true
    })?;
    Ok(out)
}

pub fn chromium_history(path: &Path) -> Result<Vec<Visit>, String> {
    /// Fim de uma cadeia de redirecionamentos: a página que ficou na tela.
    const CHAIN_END: i64 = 0x2000_0000;
    let mut db = Db::open(path)?;
    let urls = pages(&mut db, "urls")?;
    let mut hits = Vec::new();
    db.rows("visits", &["url", "visit_time", "transition"], |r| {
        let kind = r[2].int();
        // Quadros (3 e 4) e palavras-chave de busca (10) não são visitas.
        let shown = kind.map_or(true, |k| {
            k & CHAIN_END != 0 && !matches!(k & 0xff, 3 | 4 | 10)
        });
        if let (Some(id), Some(ts), true) = (r[0].int(), r[1].int().and_then(chrome_time), shown) {
            if urls.contains_key(&id) {
                hits.push((id, ts));
            }
        }
        true
    })?;
    Ok(visits(urls, hits))
}

// ----------------------------------------------------------------- Firefox

/// De microssegundos desde 1970 para segundos Unix.
fn firefox_time(v: &Value) -> Option<u64> {
    v.int()
        .and_then(|us| u64::try_from(us / 1_000_000).ok())
        .filter(|s| *s > 0)
}

pub fn firefox(path: &Path) -> Result<Found, String> {
    let mut db = Db::open(path)?;
    let places = pages(&mut db, "moz_places")?;
    let mut hits = Vec::new();
    db.rows(
        "moz_historyvisits",
        &["place_id", "visit_date", "visit_type"],
        |r| {
            // Embutido (4), download (7) e quadro (8) não são páginas vistas.
            let shown = !matches!(r[2].int(), Some(4 | 7 | 8));
            if let (Some(id), Some(ts), true) = (r[0].int(), firefox_time(&r[1]), shown) {
                if places.contains_key(&id) {
                    hits.push((id, ts));
                }
            }
            true
        },
    )?;

    struct Row {
        id: i64,
        folder: bool,
        place: Option<i64>,
        position: i64,
        title: String,
        added: Option<u64>,
        guid: String,
    }
    let mut kids: HashMap<i64, Vec<Row>> = HashMap::new();
    let mut n = 0usize;
    db.rows(
        "moz_bookmarks",
        &[
            "id",
            "type",
            "fk",
            "parent",
            "position",
            "title",
            "dateAdded",
            "guid",
        ],
        |r| {
            let (Some(id), Some(kind @ (1 | 2)), Some(parent)) =
                (r[0].int(), r[1].int(), r[3].int())
            else {
                return true;
            };
            n += 1;
            kids.entry(parent).or_default().push(Row {
                id,
                folder: kind == 2,
                place: r[2].int(),
                position: r[4].int().unwrap_or(0),
                title: r[5].text().unwrap_or("").to_string(),
                added: firefox_time(&r[6]),
                guid: r[7].text().unwrap_or("").to_string(),
            });
            n < MAX_BOOKMARKS
        },
    )?;

    /// Tira os filhos do mapa ao passar: um laço nos dados acaba.
    fn build(
        kids: &mut HashMap<i64, Vec<Row>>,
        places: &HashMap<i64, (String, String)>,
        id: i64,
        depth: usize,
    ) -> Vec<Parsed> {
        let mut list = kids.remove(&id).unwrap_or_default();
        list.sort_by_key(|r| r.position);
        let mut out = Vec::new();
        for r in list {
            if r.folder {
                if depth < 64 {
                    out.push(Parsed::Folder {
                        title: r.title,
                        added: r.added,
                        special: Special::None,
                        children: build(kids, places, r.id, depth + 1),
                    });
                }
            } else if let Some((url, page)) = r.place.and_then(|p| places.get(&p)) {
                out.push(Parsed::Link {
                    title: if r.title.is_empty() {
                        page.clone()
                    } else {
                        r.title
                    },
                    url: url.clone(),
                    added: r.added,
                });
            }
        }
        out
    }
    let tops: Vec<(i64, String)> = kids
        .values()
        .flatten()
        .filter(|r| r.folder)
        .map(|r| (r.id, r.guid.clone()))
        .collect();
    let mut bookmarks = Vec::new();
    // Etiquetas (`tags________`) são outra coisa: ficam de fora.
    for (guid, special) in [
        ("toolbar_____", Special::Toolbar),
        ("menu________", Special::Unfiled),
        ("unfiled_____", Special::Unfiled),
        ("mobile______", Special::Unfiled),
    ] {
        if let Some((id, _)) = tops.iter().find(|t| t.1 == guid) {
            bookmarks.push(Parsed::Folder {
                title: String::new(),
                added: None,
                special,
                children: build(&mut kids, &places, *id, 0),
            });
        }
    }
    Ok(Found {
        bookmarks,
        visits: visits(places, hits),
    })
}
