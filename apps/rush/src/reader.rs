//! Modo leitura: guarda os artigos extraídos e serve `about:reader?url=…`.
//!
//! Quem extrai é o renderer da página (`rush-reader`, sobre o documento já
//! montado). O navegador guarda o resultado e navega a aba para
//! `about:reader`, que roda noutro processo. O artigo continua sendo dado
//! não confiável: a página só tem do canal o que está em [`may_send`].

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use crate::json::Json;
use crate::privileged::{self, escape_html, Request};

pub const URL: &str = "about:reader";
const HTML: &str = include_str!("pages/reader.html");
/// Artigos guardados (os mais antigos saem).
const KEEP: usize = 24;

struct Saved {
    url: String,
    page: String,
}

fn saved() -> &'static Mutex<VecDeque<Saved>> {
    static S: OnceLock<Mutex<VecDeque<Saved>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

pub fn is_reader(url: &str) -> bool {
    url.split(['?', '#']).next() == Some(URL)
}

/// Endereço do modo leitura de `page`.
pub fn url_for(page: &str) -> String {
    format!("{URL}?url={}", rush_core::percent_encode(page))
}

/// A página original de um endereço do modo leitura (só `http(s)`).
pub fn original(url: &str) -> Option<String> {
    let q = url.strip_prefix(URL)?.strip_prefix('?')?;
    let q = q.split('#').next().unwrap_or("");
    q.split('&')
        .find_map(|kv| kv.strip_prefix("url="))
        .map(rush_core::percent_decode)
        .filter(|u| {
            (u.starts_with("https://") || u.starts_with("http://"))
                && !u.chars().any(char::is_control)
        })
}

/// Lado do renderer: o artigo como JSON.
pub fn article_json(a: &rush_reader::Article) -> Json {
    Json::obj()
        .with("title", a.title.as_str())
        .with("byline", a.byline.as_str())
        .with("site", a.site.as_str())
        .with("published", a.published.as_str())
        .with("lang", a.lang.as_str())
        .with("rtl", Json::Bool(a.rtl))
        .with("excerpt", a.excerpt.as_str())
        .with("html", a.html.as_str())
        .with("words", Json::Num(a.words as f64))
        .with("minutes", Json::Num(a.minutes as f64))
}

/// Guarda o artigo de `url` (o endereço que o navegador conhece) e devolve
/// o endereço do modo leitura.
pub fn store(url: &str, a: &Json) -> Option<String> {
    let s = |k: &str| a.get_str(k).unwrap_or("").trim().to_string();
    let body = s("html");
    if body.is_empty() {
        return None;
    }
    let host = rush_core::display_host(url);
    let site = Some(s("site")).filter(|v| !v.is_empty() && v.len() < 80);
    let site = match site {
        Some(n) if !n.eq_ignore_ascii_case(host) => format!("{n} · {host}"),
        _ => host.to_string(),
    };
    let title = Some(s("title"))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| host.to_string());
    let minutes = a.u64("minutes").unwrap_or(1).clamp(1, 6000);
    let mut meta = Vec::new();
    if !s("byline").is_empty() {
        meta.push(escape_html(&s("byline")));
    }
    meta.push(if minutes == 1 {
        "1 minuto de leitura".to_string()
    } else {
        format!("{minutes} minutos de leitura")
    });
    let lang: String = s("lang")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(20)
        .collect();
    let lead = s("excerpt");
    let lead = if lead.is_empty() {
        String::new()
    } else {
        format!("<p class=\"lead\">{}</p>", escape_html(&lead))
    };
    // O corpo entra por último: as marcas do modelo dentro dele não valem.
    let (top, bottom) = HTML.split_once("<!--BODY-->")?;
    let top = top
        .replace("<!--LANG-->", if lang.is_empty() { "pt-BR" } else { &lang })
        .replace(
            "<!--DIR-->",
            if a.bool("rtl") == Some(true) {
                "rtl"
            } else {
                "ltr"
            },
        )
        .replace("<!--URL-->", &escape_html(url))
        .replace("<!--DATE-->", &escape_html(&s("published")))
        .replacen("<!--LEAD-->", &lead, 1)
        .replacen("<!--META-->", &meta.join(" · "), 1)
        .replacen("<!--SITE-->", &escape_html(&site), 1)
        .replace("<!--TITLE-->", &escape_html(&title));
    let page = [&top, body.as_str(), bottom].concat();
    let mut v = saved().lock().unwrap_or_else(|e| e.into_inner());
    v.retain(|s| s.url != url);
    v.push_back(Saved {
        url: url.to_string(),
        page,
    });
    while v.len() > KEEP {
        v.pop_front();
    }
    Some(url_for(url))
}

/// HTML de `about:reader?url=…`.
pub fn page_html(url: &str) -> Option<String> {
    if !is_reader(url) {
        return None;
    }
    let target = original(url).unwrap_or_default();
    let v = saved().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = v.iter().rev().find(|s| s.url == target) {
        return Some(s.page.clone());
    }
    drop(v);
    // Sessão restaurada: o artigo só existe a partir da página original.
    let link = escape_html(&target);
    Some(format!(
        "<!doctype html><html lang=pt-BR><meta charset=utf-8><title>Modo leitura</title>\
         <style>/*COMMON_CSS*/ body {{ padding: 15vh 24px; text-align: center }} p {{ margin: 14px 0 22px }}</style>\
         <h2>Este artigo não está mais guardado</h2>\
         <p class=dim>Abra a página original e entre de novo no modo leitura (F9).</p>{}",
        if target.is_empty() {
            String::new()
        } else {
            format!("<a class=\"btn primary\" href=\"{link}\">Abrir a página original</a>")
        }
    ))
}

/// O que `about:reader` pode pedir ao navegador: ler e mudar as opções do
/// modo leitura, a voz e sair.
pub fn may_send(req: &Request) -> bool {
    match req.op.as_str() {
        "hello" => true,
        "set" => req.str("key").is_some_and(|k| k.starts_with("reader.")),
        "call" => req.str("method").is_some_and(|m| m.starts_with("reader.")),
        _ => false,
    }
}

/// Estado que `about:reader` recebe: só as opções dele e o tema.
pub fn state_message(s: &crate::settings::Settings, theme: &crate::theme::Theme) -> String {
    let mut only = Json::obj();
    only.set(
        "reader",
        s.to_json().get("reader").cloned().unwrap_or_else(Json::obj),
    );
    Json::obj()
        .with("type", "state")
        .with("settings", only)
        .with("theme", privileged::theme_json(theme))
        .to_compact()
}

/// `reader.say`, `reader.speaking` e `reader.stop`.
pub fn call(method: &str, a: &Json) -> Result<Json, String> {
    #[cfg(windows)]
    {
        use rush_codec::speech;
        match method {
            "reader.say" => {
                let text: String = a
                    .get_str("text")
                    .unwrap_or("")
                    .chars()
                    .take(20_000)
                    .collect();
                let lang = a.get_str("lang").unwrap_or("");
                let rate = a.num("rate").unwrap_or(0.0).clamp(-10.0, 10.0) as i32;
                speech::say(&text, lang, rate).map(|()| Json::Bool(true))
            }
            "reader.speaking" => Ok(Json::Bool(speech::speaking())),
            "reader.stop" => {
                speech::stop();
                Ok(Json::Bool(true))
            }
            _ => Err("método desconhecido".into()),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (method, a);
        Err("leitura em voz alta só no Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_and_serves_the_article() {
        let url = "https://a.test/m?x=1&y=2#z";
        let a = Json::obj()
            .with("title", "T <i> & <!--BODY-->")
            .with("html", "<p>corpo <!--META--></p>")
            .with("lang", "pt-BR\"><script>")
            .with("byline", "Ana <b>")
            .with("minutes", Json::Num(3.0));
        let r = store(url, &a).unwrap();
        assert!(is_reader(&r) && privileged::is_privileged(&r));
        assert_eq!(original(&r).as_deref(), Some(url));
        let h = page_html(&r).unwrap();
        assert!(h.contains("<p>corpo <!--META--></p>"));
        assert!(h.contains("<title>T &lt;i&gt; &amp; &lt;!--BODY--&gt;</title>"));
        assert!(h.contains("Ana &lt;b&gt; · 3 minutos de leitura"));
        assert!(h.contains("lang=\"pt-BRscript\""), "sem aspas nem sinais");
        let lost = page_html(&url_for("https://b.test/")).unwrap();
        assert!(lost.contains("href=\"https://b.test/\""));
        assert_eq!(original("about:reader?url=javascript%3Aalert(1)"), None);
        assert!(store(url, &Json::obj()).is_none());
    }

    #[test]
    fn channel_is_limited() {
        let ok = |t: &str| may_send(&Request::parse(t).unwrap());
        assert!(ok(r#"{"op":"set","id":1,"key":"reader.size","value":20}"#));
        assert!(ok(r#"{"op":"call","id":1,"method":"reader.say"}"#));
        for t in [
            r#"{"op":"set","id":1,"key":"privacy.adblock","value":"off"}"#,
            r#"{"op":"call","id":1,"method":"history.query"}"#,
            r#"{"op":"reset","id":1}"#,
            r#"{"op":"clearNow","id":1,"what":["cookies"]}"#,
            r#"{"op":"open","id":1,"url":"about:settings"}"#,
            r#"{"op":"permissions","id":1}"#,
        ] {
            assert!(!ok(t), "{t}");
        }
        let s = crate::settings::Settings::default();
        let m = state_message(&s, &crate::theme::Theme::from_settings(&s, true));
        assert!(m.contains("\"reader\"") && !m.contains("startup") && !m.contains("profile"));
    }
}
