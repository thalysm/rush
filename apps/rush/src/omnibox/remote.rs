//! Sugestões do buscador enquanto se digita. Desligadas de fábrica: ligadas,
//! o texto da barra vai ao buscador escolhido, e só ele. Aqui fica o que
//! pode ir, o pedido (sem cookies, idioma nem página de origem) e a leitura
//! da resposta.

use rush_engine::{CacheMode, Credentials, Destination, RedirectMode, Request, ResourceLoader};

use super::fold;
use crate::json::Json;
use crate::settings::{search_template_ok, Search};

/// Espera depois da última tecla.
pub const WAIT: std::time::Duration = std::time::Duration::from_millis(150);
/// Linhas que entram na lista.
const MAX: usize = 6;
/// Tamanho do que se pergunta e de cada resposta, em caracteres.
const MAX_ASK: usize = 80;
const MAX_LINE: usize = 100;
const MAX_BODY: usize = 256 << 10;

/// Endereço das sugestões do buscador escolhido (`None`: ele não tem um que
/// atenda o Rush).
pub fn template(s: &Search) -> Option<&str> {
    match s.engine.as_str() {
        "duckduckgo" => Some("https://duckduckgo.com/ac/?q=%s&type=list"),
        "bing" => Some("https://www.bing.com/osjson.aspx?query=%s"),
        "custom" => Some(s.custom_suggest_url.as_str()).filter(|u| search_template_ok(u)),
        _ => None,
    }
}

/// `text` pode ir ao buscador antes do Enter? Não vai o que parece endereço,
/// caminho de arquivo, e-mail, senha, chave ou documento.
pub fn may_ask(text: &str) -> bool {
    let t = text.trim();
    let n = t.chars().count();
    if !(2..=MAX_ASK).contains(&n) || t.chars().any(char::is_control) {
        return false;
    }
    if t.starts_with(['/', '~', '.', '@', '-']) || t.contains(['\\', '@']) || t.contains("://") {
        return false;
    }
    // CPF, cartão, telefone.
    if t.chars().filter(char::is_ascii_digit).count() >= 8 {
        return false;
    }
    let one = !t.contains(char::is_whitespace);
    // `exemplo.c`, `localhost:80`, `site/pag`, `c:`: endereço pela metade.
    if one && t.contains(['.', ':', '/', '?', '#', '=', '&']) || t.starts_with("localhost") {
        return false;
    }
    !t.split_whitespace().any(secret)
}

/// A palavra parece senha ou chave: longa e misturando tipos de letra.
fn secret(w: &str) -> bool {
    // A pontuação da frase não conta.
    let w = w.trim_matches(|c: char| !c.is_alphanumeric());
    let has = |f: fn(char) -> bool| usize::from(w.chars().any(f));
    let digits = has(|c| c.is_ascii_digit());
    let odd_case = w.chars().skip(1).any(char::is_uppercase) && w != w.to_uppercase();
    let kinds = digits
        + has(char::is_lowercase)
        + has(|c| !c.is_alphanumeric() && !matches!(c, '-' | '\''))
        + usize::from(odd_case);
    let n = w.chars().count();
    n > 30 || (n >= 6 && kinds >= 3) || (n >= 10 && kinds >= 2 && digits > 0)
}

/// Pergunta ao buscador. Bloqueia: chamar fora da thread da janela.
pub fn fetch(net: &dyn ResourceLoader, template: &str, text: &str) -> Result<Vec<String>, String> {
    let text = text.trim();
    let mut req = Request::get(&rush_core::search_url_with(template, text));
    req.destination = Destination::Other;
    req.credentials = Credentials::Omit;
    req.cache = CacheMode::NoStore;
    // Um redirecionamento levaria o texto a quem não foi escolhido.
    req.redirect = RedirectMode::Error;
    req.headers = vec![("accept-language".into(), "*".into())];
    let r = net.request(&req)?;
    if r.status != 200 || r.body.len() > MAX_BODY {
        return Err(format!("resposta {}", r.status));
    }
    Ok(parse(&String::from_utf8_lossy(&r.body), text))
}

/// Lê `["gatos",["gatos fofos",…]]` (OpenSearch).
fn parse(body: &str, asked: &str) -> Vec<String> {
    let Ok(j) = Json::parse(body.trim_start_matches('\u{feff}')) else {
        return Vec::new();
    };
    let list = j.as_array().and_then(|a| a.get(1)?.as_array());
    let mut out: Vec<String> = Vec::new();
    for s in list.unwrap_or(&[]).iter().filter_map(Json::as_str) {
        let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
        // Marcas invisíveis poderiam mudar a ordem do que se lê.
        let plain = !line.chars().any(|c| {
            c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        });
        let fits = (1..=MAX_LINE).contains(&line.chars().count());
        let new = fold(&line) != fold(asked) && !out.contains(&line);
        if plain && fits && new && out.len() < MAX {
            out.push(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rush_engine::{Resource, Response};
    use std::sync::Mutex;

    #[test]
    fn addresses_files_and_secrets_stay_here() {
        for t in [
            "gatos",
            "como fazer pão",
            "iPhone 15",
            "o que é covid-19?",
            "preço do dólar hoje",
            "USB-C",
            "São Paulo 2026",
        ] {
            assert!(may_ask(t), "{t}");
        }
        for t in [
            "g",
            "",
            "https://a.test/x",
            "exemplo.com",
            "exemplo.c",
            "localhost",
            "localhost:3000",
            "about:settings",
            "192.168.0.1",
            "site/pagina",
            "/etc/passwd",
            "C:",
            "C:\\Users\\ana",
            "C:/Users/ana maria/x.txt",
            "\\\\servidor\\pasta",
            "~/notas",
            "@joana",
            "ana@exemplo.com",
            "fale com ana@exemplo.com",
            "Abc123!x",
            "Senha@2026",
            "minha senha é Xy7#kQ2p",
            "hunter2hunter2",
            "sk-abcDEF123456ghi",
            "4f9a8c7e6b5d4f3a2b1c",
            "123.456.789-09",
            "4111 1111 1111 1111",
            "--opcao",
        ] {
            assert!(!may_ask(t), "{t}");
        }
        assert!(!may_ask(&"a ".repeat(60)));
    }

    #[test]
    fn the_answer_is_only_text() {
        let got = parse(
            r#"["ga",["Ga","gatos","gatos","  gatos\n fofos ","\u202egatos","",5,"a1","a2","a3","a4","a5"],[],[]]"#,
            "ga",
        );
        assert_eq!(got, ["gatos", "gatos fofos", "a1", "a2", "a3", "a4"]);
        for bad in ["", "<html>", "{}", "[]", r#"["a"]"#, r#"["a",{"b":1}]"#] {
            assert!(parse(bad, "a").is_empty(), "{bad}");
        }
    }

    /// Guarda o pedido e responde.
    struct Fake(Mutex<Option<Request>>);

    impl ResourceLoader for Fake {
        fn fetch(&self, _: &str) -> Result<Resource, String> {
            Err("só `request`".into())
        }
        fn resolve(&self, _: &str, _: &str) -> Option<String> {
            None
        }
        fn request(&self, r: &Request) -> Result<Response, String> {
            *self.0.lock().unwrap() = Some(r.clone());
            Ok(Response {
                status: 200,
                body: br#"["x",["gatos fofos"]]"#.to_vec(),
                ..Response::default()
            })
        }
    }

    #[test]
    fn the_request_carries_only_the_text() {
        let f = Fake(Mutex::new(None));
        let got = fetch(&f, "https://busca.test/ac?q=%s", " gatos f ").unwrap();
        assert_eq!(got, ["gatos fofos"]);
        let r = f.0.lock().unwrap().take().unwrap();
        assert_eq!(r.url, "https://busca.test/ac?q=gatos+f");
        assert_eq!(r.credentials, Credentials::Omit);
        assert_eq!(r.cache, CacheMode::NoStore);
        assert_eq!(r.redirect, RedirectMode::Error);
        assert!(r.referrer.is_none() && r.body.is_none());
        assert_eq!(
            r.headers,
            [("accept-language".to_string(), "*".to_string())]
        );
    }
}
