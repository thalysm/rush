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

use rush_ipc::{PermissionKind, PermissionState};

use crate::json::Json;
use crate::settings::{self, Settings};
use crate::theme::Theme;

pub const SETTINGS: &str = "about:settings";
pub const WELCOME: &str = "about:welcome";
pub const HTTPS_ONLY: &str = "about:https-only";

/// Páginas com o canal (sem `?`/`#`). Histórico, favoritos e downloads usam
/// o canal para as chamadas de dados (`call`, ver `internal_api.rs`). A nova
/// aba também tem o canal, mas só para o que é dela (`newtab::may_send`).
const PAGES: &[&str] = &[
    SETTINGS,
    WELCOME,
    HTTPS_ONLY,
    "about:history",
    "about:bookmarks",
    "about:downloads",
    "about:print",
    crate::passwords::page::PAGE,
    DEVTOOLS,
    crate::reader::URL,
];

const BRIDGE_JS: &str = include_str!("pages/bridge.js");
pub const COMMON_CSS: &str = include_str!("pages/common.css");
const SETTINGS_HTML: &str = include_str!("pages/settings.html");
const SETTINGS_JS: &str = include_str!("pages/settings.js");
const WELCOME_HTML: &str = include_str!("pages/welcome.html");
const IMPORT_JS: &str = include_str!("pages/import.js");
const PASSWORDS_HTML: &str = include_str!("pages/passwords.html");
const PASSWORDS_JS: &str = include_str!("pages/passwords.js");
const HTTPS_ONLY_HTML: &str = include_str!("pages/https_only.html");
const PRINT_HTML: &str = include_str!("pages/print.html");
const DEVTOOLS_HTML: &str = include_str!("pages/devtools.html");
#[cfg(debug_assertions)]
const DEVTOOLS_FILES: [&str; 3] = ["devtools_css.js", "devtools_src.js", "devtools.js"];
const DEVTOOLS_JS: &str = concat!(
    include_str!("pages/devtools_css.js"),
    "\n",
    include_str!("pages/devtools_src.js"),
    "\n",
    include_str!("pages/devtools.js")
);
/// Ferramentas de desenvolvedor (o painel encaixado; ver `app/devtools.rs`).
pub const DEVTOOLS: &str = "about:devtools";

/// A URL (do documento travado no processo) é de uma página privilegiada?
pub fn is_privileged(url: &str) -> bool {
    let base = url.split(['?', '#']).next().unwrap_or("");
    PAGES.contains(&base) || crate::newtab::is_home(url)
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
    // Em compilações de depuração, `RUSH_PAGES_DIR` lê o painel do disco:
    // mexer nele não pede recompilar.
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os("RUSH_PAGES_DIR").filter(|_| base == DEVTOOLS) {
        let read = |n: &str| std::fs::read_to_string(std::path::Path::new(&dir).join(n)).ok();
        let js: Vec<String> = DEVTOOLS_FILES.iter().filter_map(|n| read(n)).collect();
        return Some(
            read("devtools.html")?
                .replacen("/*DEVTOOLS_JS*/", &js.join("\n"), 1)
                .replacen("/*COMMON_CSS*/", COMMON_CSS, 1),
        );
    }
    let html = match base {
        SETTINGS => SETTINGS_HTML
            .replacen("/*IMPORT_JS*/", IMPORT_JS, 1)
            .replacen("/*SETTINGS_JS*/", SETTINGS_JS, 1),
        WELCOME => WELCOME_HTML.replacen("/*IMPORT_JS*/", IMPORT_JS, 1),
        crate::passwords::page::PAGE => {
            PASSWORDS_HTML.replacen("/*PASSWORDS_JS*/", PASSWORDS_JS, 1)
        }
        "about:print" => PRINT_HTML.to_string(),
        DEVTOOLS => DEVTOOLS_HTML.replacen("/*DEVTOOLS_JS*/", DEVTOOLS_JS, 1),
        HTTPS_ONLY => {
            let target = https_target(url).unwrap_or_default();
            HTTPS_ONLY_HTML
                .replacen("<!--URL-->", &escape_html(&target), 1)
                .replacen("/*URL_JS*/", &escape_js(&target), 1)
        }
        // Conteúdo já montado: sem outras trocas no texto do artigo.
        crate::reader::URL => crate::reader::page_html(url)?,
        _ => return None,
    };
    Some(
        html.replacen("/*COMMON_CSS*/", COMMON_CSS, 1)
            .replacen("<!--LOGO-->", &crate::internal::logo_svg(26), 1)
            .replacen("<!--LOGO-GRANDE-->", &crate::internal::logo_svg(44), 1),
    )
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

pub fn escape_html(s: &str) -> String {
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
        ("danger", t.danger()),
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
        let mut search = settings::Settings::default().search;
        search.engine = (*k).to_string();
        let suggest = crate::omnibox::remote::template(&search).is_some();
        e.set("suggest", Json::Bool(suggest));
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
/// Aviso sem pedido para a página (`rushSettings.on(name, cb)`).
pub fn event(name: &str, data: Json) -> String {
    Json::obj()
        .with("type", "event")
        .with("name", name)
        .with("data", data)
        .to_compact()
}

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

// ------------------------------------------------ permissões dos sites

/// Nome de uma permissão na interface.
pub fn permission_label(k: PermissionKind) -> &'static str {
    match k {
        PermissionKind::Notifications => "Notificações",
        PermissionKind::Geolocation => "Localização",
        PermissionKind::Camera => "Câmera",
        PermissionKind::Microphone => "Microfone",
        PermissionKind::ClipboardRead => "Ler a área de transferência",
        PermissionKind::ClipboardWrite => "Escrever na área de transferência",
        PermissionKind::PersistentStorage => "Armazenamento persistente",
        PermissionKind::ScreenWakeLock => "Manter a tela ligada",
        PermissionKind::Midi => "Dispositivos MIDI",
        PermissionKind::StorageAccess => "Acesso a cookies de terceiros",
        PermissionKind::LocalFonts => "Fontes instaladas",
        PermissionKind::WindowManagement => "Gerenciar janelas",
        PermissionKind::IdleDetection => "Detectar inatividade",
        PermissionKind::DisplayCapture => "Captura de tela",
    }
}

/// As decisões gravadas, para a seção "Permissões dos sites":
/// `[{origin, permissions: [{kind, label, state}]}]`.
pub fn permissions_json(d: &crate::platform::Decisions) -> Json {
    let sites = d
        .iter()
        .map(|(origin, kinds)| {
            let list = kinds
                .iter()
                .map(|(k, st)| {
                    let mut e = Json::obj();
                    e.set("kind", Json::str(k.name()));
                    e.set("label", Json::str(permission_label(*k)));
                    e.set("state", Json::str(st.name()));
                    e
                })
                .collect();
            let mut o = Json::obj();
            o.set("origin", Json::str(origin.as_str()));
            o.set("permissions", Json::Arr(list));
            o
        })
        .collect();
    Json::Arr(sites)
}

/// Pedidos da seção "Permissões dos sites". `lock` é o documento travado
/// no processo que mandou: além da conferência do `Host`, nada aqui
/// atende quem não é página privilegiada. `None` se o pedido é de outro
/// tipo.
///
/// - `permissions`: a lista;
/// - `setPermission {origin, kind, state}`: `"granted"`, `"denied"` ou
///   `null` (revogar: volta a perguntar);
/// - `clearPermissions {origin}`: revoga tudo da origem.
pub fn handle_permissions_op(lock: Option<&str>, req: &Request) -> Option<String> {
    use crate::platform;
    if !matches!(
        req.op.as_str(),
        "permissions" | "setPermission" | "clearPermissions"
    ) {
        return None;
    }
    if !allowed(lock) || lock.is_some_and(crate::newtab::is_home) {
        return Some(reply(req.id, Err("não permitido".into())));
    }
    let origin = req.str("origin").unwrap_or("");
    let res = match req.op.as_str() {
        "permissions" => Ok(()),
        _ if !platform::origin_ok(origin) => Err("origem inválida".to_string()),
        "setPermission" => {
            let kind = req.str("kind").and_then(PermissionKind::from_name);
            let state = match req.body.get("state") {
                None | Some(Json::Null) => Ok(None),
                Some(v) => match v.as_str().and_then(PermissionState::from_name) {
                    Some(PermissionState::Prompt) => Ok(None),
                    Some(s) => Ok(Some(s)),
                    None => Err("estado inválido".to_string()),
                },
            };
            match (kind, state) {
                (Some(k), Ok(st)) => {
                    platform::set_decision(origin, k, st);
                    Ok(())
                }
                (None, _) => Err("permissão desconhecida".to_string()),
                (_, Err(e)) => Err(e),
            }
        }
        _ => {
            let kinds: Vec<PermissionKind> = platform::decisions()
                .get(origin)
                .map(|k| k.keys().copied().collect())
                .unwrap_or_default();
            for k in kinds {
                platform::set_decision(origin, k, None);
            }
            Ok(())
        }
    };
    Some(reply(
        req.id,
        res.map(|()| permissions_json(&platform::decisions())),
    ))
}

/// Pedidos da lista "Zoom por site": `zooms` devolve `[{site, percent}]`;
/// `forgetZoom {site}` volta o site ao padrão. Mesmas regras de
/// [`handle_permissions_op`].
pub fn handle_zoom_op(lock: Option<&str>, req: &Request) -> Option<String> {
    use crate::site_zoom;
    match req.op.as_str() {
        _ if !matches!(req.op.as_str(), "zooms" | "forgetZoom") => return None,
        _ if !allowed(lock) => return Some(reply(req.id, Err("não permitido".into()))),
        "forgetZoom" => site_zoom::forget(req.str("site").unwrap_or("")),
        _ => {}
    }
    let list = site_zoom::lock()
        .sites()
        .map(|(site, p)| {
            let o = Json::obj().with("site", site.as_str());
            o.with("percent", *p as f64)
        })
        .collect();
    Some(reply(req.id, Ok(Json::Arr(list))))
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
            if let Some(r) = handle_permissions_op(Some(page.url.as_str()), &req) {
                web.dispatch_embedder_message(page, &r);
                continue;
            }
            if let Some(r) = handle_zoom_op(Some(page.url.as_str()), &req) {
                web.dispatch_embedder_message(page, &r);
                continue;
            }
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
        assert!(is_privileged("about:home"));
        for url in [
            "about:homes",
            "https://about:home/",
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
        let dt = page_html("about:devtools#con").unwrap();
        assert!(dt.contains("rushSettings") && !dt.contains("/*DEVTOOLS_JS*/"));
        assert!(is_privileged("about:devtools"));
        assert!(page_html("about:home").is_none());
        let print = page_html("about:print").unwrap();
        assert!(print.contains("print.layout") && !print.contains("/*COMMON_CSS*/"));
        assert!(is_privileged("about:print"));
        for p in ["about:settings", "about:welcome", "about:print"] {
            let html = page_html(p).unwrap();
            assert!(
                html.contains("rush-") && html.contains("<svg width="),
                "{p}"
            );
            assert!(!html.contains("<!--LOGO"), "{p}");
        }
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
    fn permission_ops_only_for_privileged_pages() {
        let list = Request::parse(r#"{"op":"permissions","id":1}"#).unwrap();
        let set = Request::parse(
            r#"{"op":"setPermission","id":2,"origin":"https://iso.test","kind":"geolocation","state":"granted"}"#,
        )
        .unwrap();
        // De qualquer outro documento: recusado, e nada muda.
        for lock in [
            None,
            Some("https://iso.test/"),
            Some("https://evil.test/about:settings"),
            Some("about:home"),
        ] {
            for r in [&list, &set] {
                let out = handle_permissions_op(lock, r).unwrap();
                assert!(out.contains(r#""ok":false"#), "{lock:?}: {out}");
            }
        }
        assert!(!crate::platform::decisions().contains_key("https://iso.test"));
        // Outro tipo de pedido não é desta seção.
        let other = Request::parse(r#"{"op":"set","id":3}"#).unwrap();
        assert!(handle_permissions_op(Some(SETTINGS), &other).is_none());
    }

    #[test]
    fn permission_ops_list_set_and_revoke() {
        let o = "https://perm-ops.test";
        let run = |text: &str| {
            let r = Request::parse(text).unwrap();
            Json::parse(&handle_permissions_op(Some(SETTINGS), &r).unwrap()).unwrap()
        };
        let j = run(&format!(
            r#"{{"op":"setPermission","id":1,"origin":"{o}","kind":"notifications","state":"denied"}}"#
        ));
        assert_eq!(j.path("ok").and_then(Json::as_bool), Some(true), "{j:?}");
        let site = j
            .path("value")
            .and_then(Json::as_array)
            .and_then(|a| {
                a.iter()
                    .find(|s| s.path("origin").and_then(Json::as_str) == Some(o))
            })
            .cloned()
            .unwrap();
        assert_eq!(
            site.path("permissions")
                .and_then(Json::as_array)
                .and_then(|p| p.first())
                .and_then(|p| p.path("label"))
                .and_then(Json::as_str),
            Some("Notificações")
        );
        assert_eq!(
            crate::platform::query_state(o, PermissionKind::Notifications, true),
            PermissionState::Denied
        );
        // Origem, permissão e estado inválidos.
        for bad in [
            r#"{"op":"setPermission","id":2,"origin":"https://a.test/caminho","kind":"camera","state":"granted"}"#,
            r#"{"op":"setPermission","id":2,"origin":"javascript:alert(1)","kind":"camera","state":"granted"}"#,
            r#"{"op":"setPermission","id":2,"origin":"https://a.test","kind":"nada","state":"granted"}"#,
            r#"{"op":"setPermission","id":2,"origin":"https://a.test","kind":"camera","state":"sim"}"#,
        ] {
            assert_eq!(
                run(bad).path("ok").and_then(Json::as_bool),
                Some(false),
                "{bad}"
            );
        }
        // Revogar volta a perguntar.
        run(&format!(
            r#"{{"op":"clearPermissions","id":3,"origin":"{o}"}}"#
        ));
        assert!(!crate::platform::decisions().contains_key(o));
        assert_eq!(
            crate::platform::query_state(o, PermissionKind::Notifications, true),
            PermissionState::Prompt
        );
    }

    #[test]
    fn zoom_list_is_only_for_our_pages() {
        crate::site_zoom::remember("https://lista.test/x", 1.5, 1.0);
        let run = |lock: &str, m: &str| {
            let r = handle_zoom_op(Some(lock), &Request::parse(m).unwrap()).unwrap();
            Json::parse(&r).unwrap()
        };
        let list = r#"{"op":"zooms","id":1}"#;
        let has = |r: &Json| r.to_compact().contains("lista.test");
        assert!(!has(&run("https://lista.test/", list)));
        assert!(has(&run("about:settings", list)));
        let gone = r#"{"op":"forgetZoom","id":2,"site":"lista.test"}"#;
        assert!(!has(&run("about:settings", gone)));
        assert_eq!(crate::site_zoom::lock().of("http://lista.test/", 1.0), 1.0);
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
