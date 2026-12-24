//! O zoom que a pessoa escolheu em cada site, em `zoom.json` do perfil (só o
//! que difere do padrão). Sem perfil (janela privada) fica só na memória.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::json::{self, Json};
use crate::notify::{self, Notice};

/// Os degraus (%) dos outros navegadores.
const STEPS: [u32; 17] = [
    25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];
pub const MIN: f32 = 0.25;
pub const MAX: f32 = 5.0;

fn percent(zoom: f32) -> u32 {
    (zoom * 100.0).round() as u32
}

/// `n` degraus acima (ou abaixo) de `zoom`.
pub fn step(zoom: f32, n: i32) -> f32 {
    let mut p = percent(zoom);
    for _ in 0..n.unsigned_abs() {
        let next = if n > 0 {
            STEPS.iter().find(|s| **s > p)
        } else {
            STEPS.iter().rev().find(|s| **s < p)
        };
        p = next.copied().unwrap_or(p);
    }
    p as f32 / 100.0
}

/// De quem é o zoom de `url`: o nome do site, `file://` para os arquivos do
/// computador e o endereço da página interna. `None`: não se guarda.
pub fn key(url: &str) -> Option<String> {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    if base.starts_with("about:") {
        return (base != "about:blank").then(|| base.to_string());
    }
    if base.starts_with("file:") {
        return Some("file://".into());
    }
    let origin = rush_engine::origin_of(url)?;
    let (_, host) = origin.split_once("://")?;
    // Sem a porta; um endereço IPv6 fica com os colchetes.
    let end = match host.rfind(':') {
        Some(i) if !host[i..].contains(']') => i,
        _ => host.len(),
    };
    (end > 0).then(|| host[..end].to_string())
}

#[derive(Default)]
pub struct SiteZoom {
    sites: BTreeMap<String, u32>,
    path: Option<PathBuf>,
}

impl SiteZoom {
    fn open(path: Option<PathBuf>) -> SiteZoom {
        let mut sites = BTreeMap::new();
        if let Some(Json::Obj(all)) = path.as_deref().and_then(json::read_file) {
            for (site, v) in &all {
                let ok = |p: &f64| (25.0..=500.0).contains(p);
                if let Some(p) = v.as_f64().filter(ok) {
                    sites.insert(site.clone(), p as u32);
                }
            }
        }
        SiteZoom { sites, path }
    }

    /// O zoom de `url`; `default`: o das configurações.
    pub fn of(&self, url: &str, default: f32) -> f32 {
        key(url)
            .and_then(|k| self.sites.get(&k))
            .map_or(default, |p| *p as f32 / 100.0)
    }

    /// Guarda para o site; o padrão não precisa ser lembrado.
    fn put(&mut self, site: String, zoom: f32, default: f32) {
        if percent(zoom) == percent(default) {
            self.sites.remove(&site);
        } else {
            self.sites.insert(site, percent(zoom));
        }
        self.save();
    }

    pub fn sites(&self) -> impl Iterator<Item = (&String, &u32)> {
        self.sites.iter()
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let mut all = Json::obj();
        for (site, p) in &self.sites {
            all.set(site, Json::Num(*p as f64));
        }
        if let Err(e) = json::write_atomic(path, &all.to_pretty()) {
            eprintln!("rush: não foi possível gravar o zoom dos sites: {e}");
        }
    }
}

pub fn lock() -> MutexGuard<'static, SiteZoom> {
    static STORE: OnceLock<Mutex<SiteZoom>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            // Os testes nunca leem nem gravam o perfil de verdade.
            let path = if cfg!(test) {
                None
            } else {
                crate::internal::profile_dir().map(|d| d.join("zoom.json"))
            };
            Mutex::new(SiteZoom::open(path))
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Guarda o zoom do site de `url` e avisa as janelas. `false`: o endereço não
/// tem site (o zoom fica só na aba).
pub fn remember(url: &str, zoom: f32, default: f32) -> bool {
    let Some(k) = key(url) else { return false };
    lock().put(k, zoom, default);
    notify::send(Notice::Zoom);
    true
}

/// Volta o site (como em [`key`]) ao padrão.
pub fn forget(site: &str) {
    let mut z = lock();
    if z.sites.remove(site).is_some() {
        z.save();
        drop(z);
        notify::send(Notice::Zoom);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_the_usual_ones() {
        assert_eq!(step(1.0, 1), 1.1);
        assert_eq!(step(1.0, 2), 1.25);
        assert_eq!(step(1.0, -1), 0.9);
        assert_eq!(step(5.0, 1), 5.0);
        assert_eq!(step(0.25, -3), 0.25);
        // Um padrão fora dos degraus (120%) vai ao vizinho.
        assert_eq!(step(1.2, 1), 1.25);
        assert_eq!(step(1.2, -1), 1.1);
        assert_eq!(step(1.0, 0), 1.0);
    }

    #[test]
    fn a_site_is_its_name() {
        let k = |u| key(u).unwrap_or_default();
        assert_eq!(k("https://a.com/x?y#z"), "a.com");
        assert_eq!(k("http://a.com:8080/"), "a.com");
        assert_eq!(k("http://[::1]:8080/"), "[::1]");
        assert_eq!(k("https://b.a.com/"), "b.a.com");
        assert_eq!(k("file:///C:/x.html"), "file://");
        assert_eq!(k("about:settings#zoom"), "about:settings");
        assert_eq!(k("about:blank"), "");
        assert_eq!(k("data:text/html,oi"), "");
        assert_eq!(k(""), "");
    }

    #[test]
    fn each_site_keeps_its_own_across_restarts() {
        let dir = std::env::temp_dir().join(format!("rush-zoom-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("zoom.json");
        let mut z = SiteZoom::open(Some(path.clone()));
        z.put("a.com".into(), 1.25, 1.0);
        z.put("c.com".into(), 0.9, 1.0);
        z.put("c.com".into(), 1.0, 1.0);
        let z = SiteZoom::open(Some(path.clone()));
        assert_eq!(z.of("https://a.com/outra", 1.0), 1.25);
        assert_eq!(z.of("https://b.com/", 1.0), 1.0);
        assert_eq!(z.sites().count(), 1);
        // Arquivo mexido à mão: o que não faz sentido fica de fora.
        std::fs::write(&path, r#"{"a.com": 9000, "b.com": "x", "d.com": 150}"#).unwrap();
        let z = SiteZoom::open(Some(path));
        assert_eq!(
            z.sites().collect::<Vec<_>>(),
            [(&"d.com".to_string(), &150)]
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
