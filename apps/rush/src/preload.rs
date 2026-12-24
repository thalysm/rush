//! Leitura adiantada do documento que ainda está chegando.
//!
//! O renderer só recebe o documento inteiro, e só depois de montá-lo pede as
//! folhas de estilo: o primeiro quadro esperaria duas viagens de rede em
//! fila. Aqui o navegador olha o `<head>` assim que os primeiros pedaços
//! chegam e já busca as folhas e os scripts que seguram a página. O resultado
//! vai para o cache da rede; quando a página pedir, a resposta está lá (ou a
//! caminho, e os dois pedidos viram um).
//!
//! É só uma dica: nada do que se lê aqui vira documento, e o que o bloqueador,
//! a CSP ou um Service Worker decidiriam de outro jeito não é pedido.

use std::collections::HashSet;

use rush_engine::{Destination, Request, ResourceLoader, Response};
use rush_net::csp::{Asker, Kind, Policy};

/// Até onde se procura (o `<head>` de um site grande cabe em muito menos).
const MAX_SCAN: usize = 512 << 10;
/// Pedidos adiantados por documento.
const MAX_REQUESTS: usize = 32;

pub struct Scanner {
    page: String,
    base: String,
    policy: Policy,
    /// Até onde os marcadores já foram lidos.
    pos: usize,
    asked: HashSet<String>,
    done: bool,
}

impl Scanner {
    /// Para a resposta `head` de uma navegação; `None` se não há o que
    /// adiantar nela.
    pub fn new(head: &Response) -> Option<Scanner> {
        let html = head
            .header("content-type")
            .is_some_and(|t| t.to_ascii_lowercase().contains("text/html"));
        if !html || !head.url.starts_with("http") || crate::sw::controller_for(&head.url).is_some()
        {
            return None;
        }
        Some(Scanner {
            page: head.url.clone(),
            base: head.url.clone(),
            policy: Policy::with(&head.url, &Policy::from_headers(&head.headers)),
            pos: 0,
            asked: HashSet::new(),
            done: false,
        })
    }

    /// Mais um pedaço chegou; `body` é tudo até aqui.
    pub fn feed(&mut self, body: &[u8]) {
        for (url, kind) in self.scan(body) {
            let req = Request::subresource(&url, kind, Some(&self.page));
            let lock = self.page.clone();
            let ok = crate::host::police(Some(&lock), req)
                .and_then(crate::policy::content_filter)
                .ok()
                .filter(|r| !crate::adblock::would_block(&lock, &r.url, r.destination));
            let Some(req) = ok else { continue };
            crate::navlog::mark(|| format!("navegador: adianta {}", req.url));
            let _ = std::thread::Builder::new()
                .name("rush-preload".into())
                .spawn(move || drop(crate::internal::AppLoader::shared().request(&req)));
        }
    }

    /// Os pedidos novos que `body` traz.
    fn scan(&mut self, body: &[u8]) -> Vec<(String, Destination)> {
        let mut out = Vec::new();
        while !self.done {
            let Some(i) = find(body, self.pos, b"<") else {
                self.pos = body.len();
                break;
            };
            self.pos = i;
            if body[i..].starts_with(b"<!--") {
                let Some(end) = find(body, i + 4, b"-->") else {
                    break;
                };
                self.pos = end + 3;
                continue;
            }
            let Some(tag) = Tag::read(body, i) else { break };
            let mut next = tag.end;
            // Dentro destes nada é marcador até o fechamento.
            if matches!(
                &*tag.name,
                "script" | "style" | "noscript" | "template" | "textarea" | "title"
            ) {
                let close = format!("</{}", tag.name);
                let Some(end) = find(body, tag.end, close.as_bytes()) else {
                    break;
                };
                next = end + close.len();
            }
            self.pos = next;
            if let Some((href, kind)) = self.wanted(&tag) {
                let nonce = tag.attr("nonce").unwrap_or("");
                self.ask(&href, kind, nonce, &mut out);
            }
            self.done |= self.pos > MAX_SCAN || self.asked.len() >= MAX_REQUESTS;
        }
        // Preso num marcador que não fecha: não relê o documento para sempre.
        self.done |= body.len() > 2 * MAX_SCAN;
        out
    }

    fn wanted(&mut self, tag: &Tag) -> Option<(String, Destination)> {
        match &*tag.name {
            "body" => self.done = true,
            // Uma política no próprio documento: daqui em diante só o
            // renderer sabe o que pode.
            "meta" if tag.attr("http-equiv").is_some() => {
                let v = tag.attr("http-equiv")?.to_ascii_lowercase();
                self.done |= v == "content-security-policy";
            }
            "base" => {
                if let Some(b) = rush_net::resolve_url(&self.page, tag.attr("href")?) {
                    self.base = b;
                }
            }
            "link" => {
                let rel = tag.attr("rel")?.to_ascii_lowercase();
                let has = |r: &str| rel.split_ascii_whitespace().any(|x| x == r);
                let sheet = has("stylesheet") && !has("alternate")
                    || has("preload") && tag.attr("as").is_some_and(|a| a == "style");
                let media = tag.attr("media").unwrap_or("all").to_ascii_lowercase();
                let screen = !media.contains("print") || media.contains("screen");
                if sheet && screen && tag.attr("disabled").is_none() {
                    return Some((tag.attr("href")?.into(), Destination::Style));
                }
            }
            "script" => {
                let kind = tag.attr("type").unwrap_or("").to_ascii_lowercase();
                let classic = kind.is_empty() || kind.contains("javascript");
                let later = ["async", "defer", "nomodule"];
                if classic && later.iter().all(|a| tag.attr(a).is_none()) {
                    return Some((tag.attr("src")?.into(), Destination::Script));
                }
            }
            _ => {}
        }
        None
    }

    fn ask(
        &mut self,
        href: &str,
        kind: Destination,
        nonce: &str,
        out: &mut Vec<(String, Destination)>,
    ) {
        let Some(mut url) = rush_net::resolve_url(&self.base, href) else {
            return;
        };
        url.truncate(url.find('#').unwrap_or(url.len()));
        let what = match kind {
            Destination::Style => Kind::Style,
            _ => Kind::Script,
        };
        let by = Asker {
            nonce: nonce.into(),
            parser_inserted: true,
            ..Asker::default()
        };
        url = self.policy.upgraded(&url).unwrap_or(url);
        if url.starts_with("http")
            && self.policy.allows(what, &url, &by)
            && self.asked.insert(url.clone())
        {
            out.push((url, kind));
        }
    }
}

struct Tag {
    /// Em minúsculas, com a barra se for de fechamento.
    name: String,
    attrs: Vec<(String, String)>,
    /// Depois do `>`.
    end: usize,
}

impl Tag {
    /// O marcador que começa em `at`; `None` se ainda não chegou inteiro.
    fn read(b: &[u8], at: usize) -> Option<Tag> {
        let word = |mut i: usize, stop: &dyn Fn(u8) -> bool| {
            while i < b.len() && !stop(b[i]) {
                i += 1;
            }
            i
        };
        let text = |r: &[u8]| String::from_utf8_lossy(r).into_owned();
        let space = |c: u8| c.is_ascii_whitespace();
        let mut i = word(at + 1, &|c| space(c) || c == b'>');
        let name = text(&b[at + 1..i]).to_ascii_lowercase();
        let mut attrs = Vec::new();
        loop {
            i = word(i, &|c| !space(c) && c != b'/');
            if *b.get(i)? == b'>' {
                return Some(Tag {
                    name: name.trim_end_matches('/').into(),
                    attrs,
                    end: i + 1,
                });
            }
            let n = i;
            i = word(i + 1, &|c| space(c) || matches!(c, b'=' | b'>' | b'/'));
            let key = text(&b[n..i]).to_ascii_lowercase();
            i = word(i, &|c| !space(c));
            let mut value = String::new();
            if *b.get(i)? == b'=' {
                i = word(i + 1, &|c| !space(c));
                let q = *b.get(i)?;
                let end;
                if q == b'"' || q == b'\'' {
                    i += 1;
                    end = word(i, &|c| c == q);
                    b.get(end)?;
                } else {
                    end = word(i, &|c| space(c) || c == b'>');
                }
                value = text(&b[i..end]).replace("&amp;", "&");
                i = end + usize::from(q == b'"' || q == b'\'');
            }
            attrs.push((key, value));
        }
    }

    fn attr(&self, name: &str) -> Option<&str> {
        let a = self.attrs.iter().find(|(k, _)| k == name)?;
        Some(a.1.trim())
    }
}

/// `what` em `b` a partir de `from`, sem ligar para maiúsculas.
fn find(b: &[u8], from: usize, what: &[u8]) -> Option<usize> {
    let rest = b.get(from..)?;
    rest.windows(what.len())
        .position(|w| w.eq_ignore_ascii_case(what))
        .map(|i| from + i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanner(csp: &str) -> Scanner {
        let mut r = Response::from_resource(rush_engine::Resource {
            url: "https://a.test/x/pagina".into(),
            status: 200,
            content_type: "text/html; charset=utf-8".into(),
            body: Vec::new(),
        });
        if !csp.is_empty() {
            r.headers
                .push(("content-security-policy".into(), csp.into()));
        }
        Scanner::new(&r).unwrap()
    }

    fn urls(s: &mut Scanner, html: &str) -> Vec<String> {
        s.scan(html.as_bytes()).into_iter().map(|u| u.0).collect()
    }

    const HEAD: &str = "<!DOCTYPE html><html><head><!-- <link rel=stylesheet href=no.css> -->\
        <title><link rel=stylesheet href=no2.css></title>\
        <LINK REL='preconnect stylesheet' href='/w/load.php?a=1&amp;b=2'>\
        <link rel=\"alternate stylesheet\" href=no3.css><link rel=stylesheet media=print href=no4.css>\
        <script>var a = '<link rel=stylesheet href=no5.css>'</script>\
        <script src=a.js></script><script defer src=no.js></script><script type=module src=no.js></script>\
        <link href=//b.test/c.css rel=stylesheet /></head><body><link rel=stylesheet href=no6.css>";

    #[test]
    fn finds_what_blocks_the_first_paint() {
        let want = [
            "https://a.test/w/load.php?a=1&b=2",
            "https://a.test/x/a.js",
            "https://b.test/c.css",
        ];
        assert_eq!(urls(&mut scanner(""), HEAD), want);
        // Cortado em qualquer ponto, o resultado é o mesmo.
        for cut in 0..HEAD.len() {
            let mut s = scanner("");
            let mut got = urls(&mut s, &HEAD[..cut]);
            got.extend(urls(&mut s, HEAD));
            assert_eq!(got, want, "corte em {cut}");
        }
    }

    #[test]
    fn follows_the_base_and_the_policy() {
        let html = "<base href=/z/><link rel=stylesheet href=a.css>\
                    <link rel=stylesheet href=https://c.test/b.css>";
        let got = urls(&mut scanner("style-src 'self'"), html);
        assert_eq!(got, ["https://a.test/z/a.css"]);
        let html = "<script src=a.js></script><script nonce=n src=b.js></script>";
        let got = urls(&mut scanner("script-src 'nonce-n' 'strict-dynamic'"), html);
        assert_eq!(got, ["https://a.test/x/b.js"]);
        let html = "<meta http-equiv=Content-Security-Policy content=\"style-src 'none'\">\
                    <link rel=stylesheet href=a.css>";
        assert!(urls(&mut scanner(""), html).is_empty());
    }
}
