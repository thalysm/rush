//! Funções do navegador para as páginas internas (`about:history`,
//! `about:bookmarks`, `about:downloads`).
//!
//! As páginas usam o mesmo canal das configurações (`window.rushSettings`,
//! ver `privileged.rs`): `rushSettings.call(método, args)` vira uma mensagem
//! `{op: "call", method, args}`. O `Host` confere a trava de origem do
//! processo (de outro documento, o renderer é encerrado como hostil) e chama
//! [`handle_call`] numa thread própria; a resposta volta pelo canal.

use crate::bookmarks;
use crate::downloads;
use crate::history;
use crate::internal::AppLoader;
use crate::json::{self, Json};
use crate::notify::{self, Notice};
use crate::permissions;

/// Páginas internas que falam com o navegador.
pub const PAGES: [&str; 3] = ["about:history", "about:bookmarks", "about:downloads"];

/// `url` é uma das páginas internas com ponte?
pub fn is_internal(url: &str) -> bool {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    PAGES.contains(&base)
}

/// Leva a chamada a quem atende a página `at` (a da trava do processo
/// `who`). As do cofre e as da importação têm métodos próprios, que as
/// outras páginas não alcançam.
pub fn route(loader: &AppLoader, who: u64, at: &str, text: &str) -> Option<String> {
    let base = at.split(['?', '#']).next().unwrap_or(at);
    let import = || {
        crate::privileged::Request::parse(text)
            .is_some_and(|r| r.str("method").is_some_and(|m| m.starts_with("import.")))
    };
    if crate::newtab::is_home(at) {
        crate::newtab::handle_call(text)
    } else if base == crate::passwords::page::PAGE {
        crate::passwords::page::handle_call(who, text)
    } else if crate::import::PAGES.contains(&base) && import() {
        crate::import::handle_call(text)
    } else {
        handle_call(loader, text)
    }
}

/// Início do período de "limpar dados" (segundos Unix); `None` é tudo.
pub fn range_start(range: &str, now: u64) -> Option<u64> {
    let span = match range {
        "hour" => 3600,
        "day" => 86_400,
        "week" => 7 * 86_400,
        "month" => 28 * 86_400,
        _ => return None,
    };
    Some(now.saturating_sub(span))
}

/// O que "Limpar dados de navegação" apagou.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cleared {
    pub history: usize,
    pub cookies: usize,
    pub cache: usize,
    pub downloads: usize,
}

/// Apaga os dados escolhidos do período.
pub fn clear_data(
    loader: &AppLoader,
    range: &str,
    history_too: bool,
    cookies: bool,
    cache: bool,
    downloads_too: bool,
) -> Cleared {
    let now = json::now_secs();
    let from = range_start(range, now);
    let since_ms = from.map(|s| s as i64 * 1000);
    let mut c = Cleared::default();
    if history_too {
        c.history = history::lock().remove_range(from.unwrap_or(0), u64::MAX);
        crate::import::history_cleared();
        crate::favicons::forget(None);
        if from.is_none() {
            crate::newtab::history_cleared();
        }
        notify::send(Notice::History);
    }
    if cookies {
        c.cookies = loader.net.clear_cookies_where(since_ms, None);
        crate::site_data::clear(from, None);
    }
    if cache {
        c.cache = loader.net.clear_cache_where(since_ms, None);
    }
    if downloads_too {
        c.downloads = downloads::lock().clear_range(from.unwrap_or(0), u64::MAX);
    }
    notify::send(Notice::DataCleared);
    c
}

/// Apaga tudo de um site: cookies, cache, o que ele guardou, permissões e zoom.
pub fn clear_site(loader: &AppLoader, host: &str) -> (usize, usize) {
    let cookies = loader.net.clear_cookies_where(None, Some(host));
    let cache = loader.net.clear_cache_where(None, Some(host));
    crate::favicons::forget(Some(host));
    crate::site_data::clear(None, Some(host));
    let mut p = permissions::lock();
    for scheme in ["https", "http"] {
        p.reset_origin(&format!("{scheme}://{host}"));
    }
    drop(p);
    crate::site_zoom::forget(host);
    notify::send(Notice::Permissions);
    notify::send(Notice::DataCleared);
    (cookies, cache)
}

fn need_u64(a: &Json, k: &str) -> Result<u64, String> {
    a.u64(k).ok_or_else(|| format!("argumento `{k}` ausente"))
}

fn need_str<'a>(a: &'a Json, k: &str) -> Result<&'a str, String> {
    a.get_str(k)
        .ok_or_else(|| format!("argumento `{k}` ausente"))
}

/// Endereço que pode virar favorito (nada de `javascript:` e afins).
fn bookmarkable(url: &str) -> bool {
    ["http://", "https://", "file://", "about:"]
        .iter()
        .any(|p| url.starts_with(p))
}

fn done(changed: bool) -> Json {
    Json::Bool(changed)
}

/// A mensagem do canal é uma chamada às funções de dados que a página `url`
/// pode fazer? As configurações só falam com o bloqueador e com a
/// importação.
pub fn may_call(url: &str, text: &str) -> bool {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    if crate::reader::is_reader(url) {
        // `reader.exit` navega: quem trata é a janela.
        return crate::privileged::Request::parse(text).is_some_and(|r| {
            r.op == "call"
                && r.str("method")
                    .is_some_and(|m| m.starts_with("reader.") && m != "reader.exit")
        });
    }
    if base == crate::passwords::page::PAGE {
        return crate::privileged::Request::parse(text).is_some_and(|r| r.op == "call");
    }
    if crate::newtab::is_home(url) {
        return crate::privileged::Request::parse(text)
            .is_some_and(|r| r.op == "call" && crate::newtab::may_send(&r));
    }
    let settings = base == crate::privileged::SETTINGS || base == crate::privileged::WELCOME;
    (is_internal(url) || settings)
        && crate::privileged::Request::parse(text).is_some_and(|r| {
            let method = r.str("method").unwrap_or("");
            r.op == "call"
                && (!settings || method.starts_with("adblock.") || method.starts_with("import."))
        })
}

/// Atende uma mensagem `call` do canal; devolve a resposta para a página.
pub fn handle_call(loader: &AppLoader, text: &str) -> Option<String> {
    let req = crate::privileged::Request::parse(text)?;
    let method = req.str("method").unwrap_or("");
    let result = if valid_method(method) {
        let args = req.body.get("args").cloned().unwrap_or_else(Json::obj);
        call(loader, method, &args)
    } else {
        Err("método inválido".into())
    };
    Some(crate::privileged::reply(req.id, result))
}

fn valid_method(m: &str) -> bool {
    !m.is_empty()
        && m.len() <= 64
        && m.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
}

/// Executa um método (o documento que chamou já foi conferido).
pub fn call(loader: &AppLoader, method: &str, a: &Json) -> Result<Json, String> {
    Ok(match method {
        m if m.starts_with("reader.") => crate::reader::call(m, a)?,
        // --------------------------------------------------- bloqueador
        "adblock.status" => crate::adblock::status_json(),
        "adblock.refresh" => {
            crate::adblock::refresh_now();
            Json::Bool(true)
        }
        // ---------------------------------------------------- histórico
        "history.query" => {
            let q = a.get_str("q").unwrap_or("");
            let limit = a.u64("limit").unwrap_or(150).clamp(1, 1000) as usize;
            history::lock().days_json(q, a.u64("before"), limit)
        }
        "history.remove" => {
            let mut h = history::lock();
            let mut n = 0;
            for it in a.arr("items") {
                if let (Some(u), Some(ts)) = (it.get_str("url"), it.u64("ts")) {
                    n += usize::from(h.remove_visit(u, ts));
                }
            }
            drop(h);
            notify::send(Notice::History);
            Json::from(n)
        }
        "history.removeUrl" => {
            let n = history::lock().remove_url(need_str(a, "url")?);
            notify::send(Notice::History);
            Json::from(n)
        }
        "history.removeHost" => {
            let n = history::lock().remove_host(need_str(a, "host")?);
            notify::send(Notice::History);
            Json::from(n)
        }
        "data.clear" => {
            let c = clear_data(
                loader,
                a.get_str("range").unwrap_or("all"),
                a.bool("history").unwrap_or(false),
                a.bool("cookies").unwrap_or(false),
                a.bool("cache").unwrap_or(false),
                a.bool("downloads").unwrap_or(false),
            );
            Json::obj()
                .with("history", c.history)
                .with("cookies", c.cookies)
                .with("cache", c.cache)
                .with("downloads", c.downloads)
        }
        // ---------------------------------------------------- favoritos
        "bookmarks.tree" => {
            let b = bookmarks::lock();
            Json::obj().with("tree", b.tree_json()).with(
                "folders",
                Json::Arr(
                    b.folders()
                        .into_iter()
                        .map(|(id, title, depth)| {
                            Json::obj()
                                .with("id", id)
                                .with("title", title)
                                .with("depth", depth)
                        })
                        .collect(),
                ),
            )
        }
        "bookmarks.search" => Json::Arr(
            bookmarks::lock()
                .search(a.get_str("q").unwrap_or(""))
                .into_iter()
                .map(|f| {
                    Json::obj()
                        .with("id", f.id)
                        .with("title", f.title)
                        .with("url", f.url)
                        .with("folder", f.folder)
                })
                .collect(),
        ),
        "bookmarks.add" => {
            let url = need_str(a, "url")?.trim();
            if !bookmarkable(url) {
                return Err("endereço inválido para favorito".into());
            }
            let parent = a.u64("parent").unwrap_or(bookmarks::BAR);
            let id = bookmarks::lock().add(parent, a.get_str("title").unwrap_or(""), url, None);
            notify::send(Notice::Bookmarks);
            Json::from(id.ok_or("pasta inexistente")?)
        }
        "bookmarks.addFolder" => {
            let parent = a.u64("parent").unwrap_or(bookmarks::OTHER);
            let title = a.get_str("title").unwrap_or("Nova pasta");
            let id = bookmarks::lock().add_folder(parent, title, None);
            notify::send(Notice::Bookmarks);
            Json::from(id.ok_or("pasta inexistente")?)
        }
        "bookmarks.update" => {
            let url = a.get_str("url").map(str::trim);
            if url.is_some_and(|u| !bookmarkable(u)) {
                return Err("endereço inválido para favorito".into());
            }
            let ok = bookmarks::lock().update(need_u64(a, "id")?, a.get_str("title"), url);
            notify::send(Notice::Bookmarks);
            done(ok)
        }
        "bookmarks.move" => {
            let index = a.u64("index").map(|i| i as usize);
            let ok = bookmarks::lock().move_to(need_u64(a, "id")?, need_u64(a, "parent")?, index);
            notify::send(Notice::Bookmarks);
            done(ok)
        }
        "bookmarks.remove" => {
            let ok = bookmarks::lock().remove(need_u64(a, "id")?);
            notify::send(Notice::Bookmarks);
            done(ok)
        }
        "bookmarks.export" => {
            let html = bookmarks::lock().export_netscape();
            let filter = [("Favoritos em HTML (*.html)", "*.html;*.htm")];
            match rush_sys::save_file_dialog_filtered("favoritos.html", &filter) {
                Some(path) => {
                    std::fs::write(&path, html)
                        .map_err(|e| format!("não foi possível gravar: {e}"))?;
                    Json::from(path.to_string_lossy().as_ref())
                }
                None => Json::Null,
            }
        }
        "bookmarks.import" => {
            let Some(path) = rush_sys::open_file_dialog(".html,.htm", false)
                .into_iter()
                .next()
            else {
                return Ok(Json::Null);
            };
            let bytes = std::fs::read(&path).map_err(|e| format!("não foi possível ler: {e}"))?;
            let n = bookmarks::lock().import_netscape(&String::from_utf8_lossy(&bytes));
            notify::send(Notice::Bookmarks);
            Json::from(n)
        }
        // ---------------------------------------------------- downloads
        "downloads.list" => {
            let m = downloads::lock();
            Json::obj()
                .with("items", m.items_json())
                .with("dir", m.dir().to_string_lossy().as_ref())
        }
        "downloads.pause" => done(downloads::pause(need_u64(a, "id")?)),
        "downloads.resume" => done(downloads::resume(need_u64(a, "id")?)),
        "downloads.cancel" => done(downloads::cancel(need_u64(a, "id")?)),
        "downloads.retry" => done(downloads::retry(need_u64(a, "id")?)),
        "downloads.remove" => done(downloads::lock().remove(need_u64(a, "id")?)),
        "downloads.clear" => {
            downloads::lock().clear_finished();
            done(true)
        }
        "downloads.open" => {
            downloads::lock().open(need_u64(a, "id")?)?;
            done(true)
        }
        "downloads.reveal" => {
            downloads::lock().reveal(need_u64(a, "id")?)?;
            done(true)
        }
        "downloads.openFolder" => {
            let dir = downloads::lock().dir();
            let _ = std::fs::create_dir_all(&dir);
            rush_sys::open_path(&dir).map_err(|e| e.to_string())?;
            done(true)
        }
        "site.clear" => {
            let (cookies, cache) = clear_site(loader, need_str(a, "host")?);
            Json::obj().with("cookies", cookies).with("cache", cache)
        }
        // ---------------------------------------------------- navegação
        "open" => {
            let url = need_str(a, "url")?;
            if !(bookmarkable(url)) {
                return Err("endereço inválido".into());
            }
            notify::send(Notice::Open(
                url.to_string(),
                a.bool("newTab").unwrap_or(false),
            ));
            done(true)
        }
        _ => return Err(format!("método desconhecido: {method}")),
    })
}

/// Dados iniciais embutidos na página interna (para ela aparecer pronta,
/// sem esperar a primeira chamada).
pub fn initial_data(url: &str) -> Json {
    let base = url.split(['?', '#']).next().unwrap_or(url);
    let loader = crate::internal::AppLoader::shared();
    let get = |m: &str, a: Json| call(&loader, m, &a).unwrap_or(Json::Null);
    let theme = crate::privileged::theme_json(&crate::theme::shared());
    let data = match base {
        "about:history" => Json::obj().with("history", get("history.query", Json::obj())),
        "about:bookmarks" => Json::obj().with("bookmarks", get("bookmarks.tree", Json::obj())),
        "about:downloads" => Json::obj().with("downloads", get("downloads.list", Json::obj())),
        _ => return Json::Null,
    };
    data.with("theme", theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_bridge_pages_are_internal() {
        assert!(is_internal("about:history"));
        assert!(is_internal("about:downloads#x"));
        assert!(is_internal("about:bookmarks?q=a"));
        assert!(!is_internal("about:home"));
        assert!(!is_internal("about:historyx"));
        assert!(!is_internal("https://about:history"));
    }

    #[test]
    fn ranges() {
        assert_eq!(range_start("hour", 10_000), Some(6_400));
        assert_eq!(range_start("all", 10_000), None);
        assert_eq!(range_start("day", 10), Some(0));
    }

    #[test]
    fn the_new_tab_only_reaches_its_shortcuts() {
        let m = |x: &str| format!(r#"{{"id":1,"op":"call","method":"{x}","args":{{}}}}"#);
        assert!(may_call("about:home", &m("newtab.data")));
        for x in [
            "history.query",
            "bookmarks.tree",
            "data.clear",
            "import.run",
        ] {
            assert!(!may_call("about:home", &m(x)), "{x}");
        }
        for page in ["https://about:home/", "about:history", "about:settings"] {
            let got = may_call(page, &m("newtab.data"));
            // O histórico aceita a chamada, mas não conhece o método.
            assert_eq!(got, page == "about:history", "{page}");
        }
    }

    #[test]
    fn settings_pages_only_reach_the_blocker() {
        let m = |x: &str| format!(r#"{{"id":1,"op":"call","method":"{x}","args":{{}}}}"#);
        for page in [
            "about:settings",
            "about:settings#bloqueador",
            "about:welcome",
        ] {
            assert!(may_call(page, &m("adblock.status")), "{page}");
            assert!(may_call(page, &m("import.sources")), "{page}");
            assert!(!may_call(page, &m("history.list")), "{page}");
            assert!(!may_call(page, &m("vault.list")), "{page}");
        }
        assert!(!may_call("https://a.com/", &m("adblock.status")));
        assert!(!may_call(
            "about:settings",
            r#"{"id":1,"op":"set","key":"x"}"#
        ));
    }

    #[test]
    fn rejects_unknown_methods_and_bad_urls() {
        let l = AppLoader {
            net: rush_net::NetLoader::new(),
        };
        let args = |t: &str| Json::parse(t).unwrap();
        assert!(call(&l, "nada", &args("{}")).is_err());
        assert!(call(
            &l,
            "bookmarks.add",
            &args(r#"{"url":"javascript:alert(1)"}"#)
        )
        .is_err());
        assert!(call(&l, "open", &args(r#"{"url":"data:text/html,x"}"#)).is_err());
        // Pela ponte: método fora da lista volta como erro, com o mesmo id.
        let r = handle_call(&l, r#"{"id":7,"op":"call","method":"nada","args":{}}"#);
        assert!(r.is_some_and(|r| r.contains("\"id\":7") && r.contains("\"ok\":false")));
    }
}
