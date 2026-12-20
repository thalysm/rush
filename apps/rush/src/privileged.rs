//! Páginas internas privilegiadas (`about:settings`, `about:welcome`,
//! `about:https-only`) e o canal delas com o navegador.
//!
//! As páginas são HTML/CSS/JS comuns, renderizados pelo próprio Rush. O que
//! elas têm a mais é `window.rushSettings`, instalado pelo renderer só no
//! documento principal destas páginas (nunca em iframes, workers nem em
//! qualquer outra URL). As mensagens vão como [`ToBrowser::Privileged`] e o
//! navegador confere, pela trava de origem do processo, que vieram de uma
//! destas páginas; de qualquer outro documento a mensagem é violação de
//! protocolo e o processo é encerrado.
//!
//! [`ToBrowser::Privileged`]: rush_ipc::ToBrowser::Privileged

use crate::json::Json;
use crate::settings::{self, Settings};
use crate::theme::Theme;

pub const SETTINGS: &str = "about:settings";
pub const WELCOME: &str = "about:welcome";
pub const HTTPS_ONLY: &str = "about:https-only";

/// Páginas com o canal (sem `?`/`#`). Histórico, favoritos e downloads usam
/// o canal para as chamadas de dados (`call`, ver `internal_api.rs`).
const PAGES: &[&str] = &[
    SETTINGS,
    WELCOME,
    HTTPS_ONLY,
    "about:history",
    "about:bookmarks",
    "about:downloads",
];

const BRIDGE_JS: &str = include_str!("pages/bridge.js");
const COMMON_CSS: &str = include_str!("pages/common.css");
const SETTINGS_HTML: &str = include_str!("pages/settings.html");
const SETTINGS_JS: &str = include_str!("pages/settings.js");
const WELCOME_HTML: &str = include_str!("pages/welcome.html");
const HTTPS_ONLY_HTML: &str = include_str!("pages/https_only.html");

/// A URL (do documento travado no processo) é de uma página privilegiada?
pub fn is_privileged(url: &str) -> bool {
    let base = url.split(['?', '#']).next().unwrap_or("");
    PAGES.contains(&base)
}

/// O navegador aceita mensagens do canal de um processo travado em `lock`?
pub fn allowed(lock: Option<&str>) -> bool {
    lock.is_some_and(is_privileged)
}

/// Script de instalação do canal (ver `WebRuntime::install_embedder_channel`).
pub fn bootstrap() -> &'static str {
    BRIDGE_JS
}

/// HTML de uma página privilegiada (`None` se `url` não é uma).
pub fn page_html(url: &str) -> Option<String> {
    let base = url.split(['?', '#']).next().unwrap_or("");
    let html = match base {
        SETTINGS => SETTINGS_HTML.replacen("/*SETTINGS_JS*/", SETTINGS_JS, 1),
        WELCOME => WELCOME_HTML.to_string(),
        HTTPS_ONLY => {
            let target = https_target(url).unwrap_or_default();
            HTTPS_ONLY_HTML
                .replacen("<!--URL-->", &escape_html(&target), 1)
                .replacen("/*URL_JS*/", &escape_js(&target), 1)
        }
        _ => return None,
    };
    Some(html.replacen("/*COMMON_CSS*/", COMMON_CSS, 1))
}

/// Endereço HTTP do aviso do modo só HTTPS (`about:https-only?u=...`):
/// só `http://`, o resto é ignorado.
pub fn https_target(url: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    let q = q.split('#').next().unwrap_or("");
    let v = q
        .split('&')
        .find_map(|kv| kv.strip_prefix("u="))
        .map(rush_core::percent_decode)?;
    (v.starts_with("http://") && v.len() <= 8192 && !v.chars().any(char::is_control)).then_some(v)
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Conteúdo seguro para dentro de `'...'` num `<script>`.
fn escape_js(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '\'' | '"' | '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Cor CSS: `#rrggbb` opaca, `rgba()` com transparência.
fn hex(c: rush_gfx::Color) -> Json {
    if c.a == 255 {
        Json::str(format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b))
    } else {
        let a = (c.a as f32 / 255.0 * 1000.0).round() / 1000.0;
        Json::str(format!("rgba({}, {}, {}, {a})", c.r, c.g, c.b))
    }
}

/// Cores do tema (a página se pinta com elas e mostra a prévia).
pub fn theme_json(t: &Theme) -> Json {
    let mut o = Json::obj();
    for (k, c) in [
        ("top", t.top),
        ("bottom", t.bottom),
        ("text", t.text),
        ("dim", t.dim),
        ("hover", t.hover),
        ("active", t.active),
        ("accent", t.accent),
        ("field", t.field),
        ("fieldFocus", t.field_focus),
        ("outline", t.outline),
        ("popup", t.popup),
        ("onAccent", t.on_accent),
        ("secure", t.secure),
    ] {
        o.set(k, hex(c));
    }
    o.set("dark", Json::Bool(t.dark));
    o
}

/// O que a página precisa além dos valores: opções, nomes e ambiente.
pub struct Meta<'a> {
    pub fonts: &'a [String],
    pub first_run: bool,
    pub profile: Option<std::path::PathBuf>,
}

pub fn meta_json(m: &Meta) -> Json {
    let mut o = Json::obj();
    let mut engines = Vec::new();
    for (k, name, url) in settings::SEARCH_ENGINES {
        let mut e = Json::obj();
        e.set("key", Json::str(*k));
        e.set("name", Json::str(*name));
        e.set("url", Json::str(*url));
        engines.push(e);
    }
    o.set("engines", Json::Arr(engines));
    let accents = settings::ACCENTS
        .iter()
        .map(|(name, c)| {
            let mut e = Json::obj();
            e.set("name", Json::str(*name));
            e.set("color", Json::str(*c));
            e
        })
        .collect();
    o.set("accents", Json::Arr(accents));
    let presets = crate::theme::PRESETS
        .iter()
        .map(|(k, name, dark, light)| {
            let mut e = Json::obj();
            e.set("key", Json::str(*k));
            e.set("name", Json::str(*name));
            let pair = |p: (u32, u32)| {
                Json::Arr(vec![
                    Json::str(format!("#{:06x}", p.0)),
                    Json::str(format!("#{:06x}", p.1)),
                ])
            };
            e.set("dark", pair(*dark));
            e.set("light", pair(*light));
            e
        })
        .collect();
    o.set("presets", Json::Arr(presets));
    let actions = crate::shortcuts::ACTIONS
        .iter()
        .map(|(_, k, label, d)| {
            let mut e = Json::obj();
            e.set("key", Json::str(*k));
            e.set("label", Json::str(*label));
            e.set(
                "defaults",
                Json::Arr(d.iter().map(|s| Json::str(*s)).collect()),
            );
            e
        })
        .collect();
    o.set("actions", Json::Arr(actions));
    o.set(
        "fonts",
        Json::Arr(m.fonts.iter().map(|f| Json::str(f.as_str())).collect()),
    );
    o.set(
        "systemLight",
        rush_sys::system_prefers_light().map_or(Json::Null, Json::Bool),
    );
    o.set("firstRun", Json::Bool(m.first_run));
    o.set(
        "defaultDownloads",
        Json::str(settings::default_downloads_dir().display().to_string()),
    );
    o.set(
        "profile",
        Json::str(m.profile.as_ref().map_or_else(
            || "(sem perfil: só memória)".to_string(),
            |p| p.display().to_string(),
        )),
    );
    o.set("version", Json::str(env!("CARGO_PKG_VERSION")));
    o
}

/// Mensagem `state` (valores, tema e meta) para as páginas.
pub fn state_message(s: &Settings, theme: &Theme, meta: &Meta) -> String {
    let mut o = Json::obj();
    o.set("type", Json::str("state"));
    o.set("settings", s.to_json());
    o.set("theme", theme_json(theme));
    o.set("meta", meta_json(meta));
    o.to_compact()
}

/// Resposta a um pedido (`id`) da página.
pub fn reply(id: f64, result: Result<Json, String>) -> String {
    let mut o = Json::obj();
    o.set("type", Json::str("reply"));
    o.set("id", Json::Num(id));
    match result {
        Ok(v) => {
            o.set("ok", Json::Bool(true));
            o.set("value", v);
        }
        Err(e) => {
            o.set("ok", Json::Bool(false));
            o.set("error", Json::str(e));
        }
    }
    o.to_compact()
}

/// Pedido da página, já lido.
#[derive(Debug, PartialEq)]
pub struct Request {
    pub op: String,
    pub id: f64,
    pub body: Json,
}

impl Request {
    pub fn parse(text: &str) -> Option<Request> {
        let body = Json::parse(text).ok()?;
        let op = body.get("op")?.as_str()?.to_string();
        let id = body.get("id").and_then(Json::as_f64).unwrap_or(0.0);
        Some(Request { op, id, body })
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.body.get(key).and_then(Json::as_str)
    }
}

/// Lado do navegador comum à janela e ao `--shot`: os pedidos que só mexem
/// nas configurações. Devolve as mensagens para a página, ou `None` se o
/// pedido é de outro tipo (o chamador trata).
pub fn handle_settings_op(
    store: &settings::Store,
    req: &Request,
    state: impl Fn(&Settings) -> String,
) -> Option<Vec<String>> {
    let out = match req.op.as_str() {
        "hello" => vec![state(&store.get())],
        "set" => {
            let key = req.str("key").unwrap_or("");
            let value = req.body.get("value").cloned().unwrap_or(Json::Null);
            match store.set(key, value) {
                Ok(s) => vec![reply(req.id, Ok(Json::Bool(true))), state(&s)],
                Err(e) => vec![reply(req.id, Err(e))],
            }
        }
        "reset" => match store.reset(req.str("key")) {
            Ok(s) => vec![reply(req.id, Ok(Json::Bool(true))), state(&s)],
            Err(e) => vec![reply(req.id, Err(e))],
        },
        _ => return None,
    };
    Some(out)
}

// ------------------------------------------------------------- --shot

/// `--shot --js` de uma página privilegiada: instala o canal com um
/// respondedor no próprio processo (configurações em memória, nada vai
/// para o disco), para conferir as páginas sem janela.
pub struct ShotBridge {
    store: settings::Store,
    fonts: Vec<String>,
}

impl ShotBridge {
    pub fn install(
        web: &mut rush_webapi::WebRuntime,
        page: &mut rush_engine::Page,
    ) -> Option<ShotBridge> {
        if !is_privileged(&page.url) {
            return None;
        }
        if let Err(e) = web.install_embedder_channel(page, bootstrap()) {
            eprintln!("[js] canal interno: {e}");
            return None;
        }
        // Valores do perfil (se houver), mas sem gravar nada.
        let store = settings::Store::open(None);
        store.update(|s| *s = (*settings::get()).clone());
        // `RUSH_SHOT_SETTINGS='{"appearance":{"theme":"light"}}'`: valores para a
        // captura (conferir temas sem mexer no perfil).
        if let Ok(over) = std::env::var("RUSH_SHOT_SETTINGS") {
            if let Ok(j) = Json::parse(&over) {
                let mut base = store.get().to_json();
                merge(&mut base, &j);
                store.update(|s| *s = Settings::from_json(&base));
            }
        }
        Some(ShotBridge {
            store,
            fonts: rush_text::Fonts::system()
                .map(|f| f.installed_families())
                .unwrap_or_default(),
        })
    }

    /// Responde o que a página mandou. Devolve se houve mensagem.
    pub fn pump(
        &mut self,
        web: &mut rush_webapi::WebRuntime,
        page: &mut rush_engine::Page,
    ) -> bool {
        let msgs = web.take_embedder_messages();
        let any = !msgs.is_empty();
        for m in msgs {
            let Some(req) = Request::parse(&m) else {
                continue;
            };
            let fonts = &self.fonts;
            let state = |s: &Settings| {
                let theme = Theme::from_settings(s, s.dark());
                state_message(
                    s,
                    &theme,
                    &Meta {
                        fonts,
                        first_run: false,
                        profile: crate::internal::profile_dir(),
                    },
                )
            };
            let out = handle_settings_op(&self.store, &req, state).unwrap_or_else(|| {
                vec![reply(
                    req.id,
                    Err("indisponível na captura (--shot)".into()),
                )]
            });
            for o in out {
                web.dispatch_embedder_message(page, &o);
            }
        }
        any
    }
}

/// Junta `over` em `base` (objetos recursivamente).
fn merge(base: &mut Json, over: &Json) {
    if let (Json::Obj(_), Json::Obj(items)) = (&*base, over) {
        for (k, v) in items {
            match base.get(k) {
                Some(Json::Obj(_)) if matches!(v, Json::Obj(_)) => {
                    let mut child = base.get(k).cloned().unwrap_or(Json::Null);
                    merge(&mut child, v);
                    base.set(k, child);
                }
                _ => base.set(k, v.clone()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_internal_pages_are_privileged() {
        assert!(is_privileged("about:settings"));
        assert!(is_privileged("about:settings#atalhos"));
        assert!(is_privileged("about:https-only?u=http%3A%2F%2Fa.b%2F"));
        assert!(is_privileged("about:welcome"));
        for url in [
            "about:home",
            "about:blank",
            "about:settingsx",
            "https://about:settings@evil.test/",
            "https://evil.test/about:settings",
            "file:///C:/about:settings",
            "data:text/html,about:settings",
            "",
        ] {
            assert!(!is_privileged(url), "{url}");
        }
        assert!(!allowed(None));
        assert!(!allowed(Some("https://exemplo.com/")));
        assert!(allowed(Some("about:settings")));
    }

    #[test]
    fn pages_are_served_with_their_scripts() {
        let html = page_html("about:settings").unwrap();
        assert!(html.contains("rushSettings") && !html.contains("/*SETTINGS_JS*/"));
        assert!(!html.contains("/*COMMON_CSS*/"));
        assert!(page_html("about:welcome?x").is_some());
        assert!(page_html("about:home").is_none());
    }

    #[test]
    fn https_warning_page_escapes_target() {
        let url = crate::policy::https_warning_url("http://a.test/?x=</script><b>'\"");
        assert_eq!(
            https_target(&url).as_deref(),
            Some("http://a.test/?x=</script><b>'\"")
        );
        let html = page_html(&url).unwrap();
        assert!(!html.contains("</script><b>"));
        assert!(html.contains("http://a.test/?x=&lt;/script&gt;"));
        assert!(html.contains("\\u003c/script\\u003e"));
        assert_eq!(
            https_target("about:https-only?u=javascript%3Aalert(1)"),
            None
        );
        assert_eq!(https_target("about:https-only"), None);
    }

    #[test]
    fn settings_ops_validate_and_reply() {
        let store = settings::Store::open(None);
        let st = |s: &Settings| format!("state:{}", s.appearance.theme.as_str());
        let req = Request::parse(r#"{"op":"set","id":3,"key":"appearance.theme","value":"light"}"#)
            .unwrap();
        let out = handle_settings_op(&store, &req, st).unwrap();
        assert_eq!(out[0], r#"{"type":"reply","id":3,"ok":true,"value":true}"#);
        assert_eq!(out[1], "state:light");
        let bad =
            Request::parse(r#"{"op":"set","id":4,"key":"appearance.card_radius","value":99}"#)
                .unwrap();
        let out = handle_settings_op(&store, &bad, st).unwrap();
        assert_eq!(out.len(), 1);
        assert!(out[0].contains(r#""ok":false"#));
        let reset = Request::parse(r#"{"op":"reset","id":5,"key":"appearance"}"#).unwrap();
        let out = handle_settings_op(&store, &reset, st).unwrap();
        assert_eq!(out[1], "state:dark");
        let other = Request::parse(r#"{"op":"pickFolder","id":6}"#).unwrap();
        assert!(handle_settings_op(&store, &other, st).is_none());
        assert!(Request::parse("nada").is_none());
    }

    #[test]
    fn state_message_carries_theme_and_meta() {
        let s = Settings::default();
        let t = Theme::from_settings(&s, true);
        let fonts = vec!["Arial".to_string()];
        let m = state_message(
            &s,
            &t,
            &Meta {
                fonts: &fonts,
                first_run: true,
                profile: None,
            },
        );
        let j = Json::parse(&m).unwrap();
        assert_eq!(j.path("type").and_then(Json::as_str), Some("state"));
        assert_eq!(j.path("theme.dark").and_then(Json::as_bool), Some(true));
        assert_eq!(j.path("meta.firstRun").and_then(Json::as_bool), Some(true));
        assert!(j.path("settings.appearance.accent").is_some());
        assert_eq!(
            j.path("meta.engines")
                .and_then(Json::as_array)
                .map(<[Json]>::len),
            Some(settings::SEARCH_ENGINES.len())
        );
    }
}
