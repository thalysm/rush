//! A política de segurança de um documento (CSP) na porta de rede dele e no
//! HTML que chegou.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use rush_csp::{Asker, Inline, Kind, Policy, Referrer};
use rush_dom::{Document, ElementData, NodeId};

use crate::{
    BodySink, Destination, FetchTiming, Request, Resource, ResourceLoader, Response, SocketEvent,
    SocketHandle, SocketRequest,
};

const REFUSED: &str = "a política de segurança (CSP) da página não deixa buscar isto";
const TAMPERED: &str = "o arquivo não é o que a página espera (integrity)";

fn kind_of(d: Destination) -> Option<Kind> {
    match d {
        Destination::Style => Some(Kind::Style),
        Destination::Script => Some(Kind::Script),
        Destination::Font => Some(Kind::Font),
        Destination::Image => Some(Kind::Image),
        Destination::Fetch | Destination::EventSource => Some(Kind::Connect),
        Destination::Document | Destination::Iframe | Destination::Other => None,
    }
}

/// A política deixa fazer este pedido?
pub fn may_request(policy: &Policy, req: &Request) -> Result<(), String> {
    match kind_of(req.destination) {
        Some(k) if !policy.fetch(k, &req.url, false, &req.asker) => Err(REFUSED.into()),
        _ => Ok(()),
    }
}

/// Porta de rede de um documento: recusa o que a política dele não deixa e
/// confere o `integrity` do que chega.
pub struct Guarded {
    inner: Arc<dyn ResourceLoader>,
    policy: Arc<Policy>,
}

impl Guarded {
    pub fn new(inner: Arc<dyn ResourceLoader>, policy: Policy) -> Arc<Guarded> {
        let policy = Arc::new(policy);
        Arc::new(Guarded { inner, policy })
    }

    /// Política do documento; as regras podem entrar depois de criada.
    pub fn rules(&self) -> &Policy {
        &self.policy
    }

    fn before<'a>(&self, req: &'a Request) -> Result<Cow<'a, Request>, String> {
        let mut req = Cow::Borrowed(req);
        if let Some(url) = self.policy.upgraded(&req.url) {
            req.to_mut().url = url;
        }
        if let Some(p) = self
            .policy
            .referrer()
            .filter(|_| req.asker.referrer.is_none())
        {
            req.to_mut().asker.referrer = Some(p);
        }
        may_request(&self.policy, &req)?;
        Ok(req)
    }

    /// O fim de um redirecionamento passa pelas mesmas regras.
    fn landed(&self, req: &Request, resp: &Response) -> Result<(), String> {
        match kind_of(req.destination).filter(|_| resp.redirected) {
            Some(k) if !self.policy.fetch(k, &resp.url, true, &req.asker) => Err(REFUSED.into()),
            _ => Ok(()),
        }
    }
}

/// O começo de uma resposta em partes ainda pode ser recusado.
struct Watch<'a> {
    guard: &'a Guarded,
    req: &'a Request,
    sink: &'a mut dyn BodySink,
    refused: bool,
}

impl BodySink for Watch<'_> {
    fn head(&mut self, resp: &Response) -> bool {
        self.refused = self.guard.landed(self.req, resp).is_err();
        !self.refused && self.sink.head(resp)
    }

    fn data(&mut self, chunk: &[u8]) -> bool {
        self.sink.data(chunk)
    }

    fn on_cancel(&mut self, stop: Box<dyn Fn() + Send>) {
        self.sink.on_cancel(stop);
    }
}

impl ResourceLoader for Guarded {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        self.inner.fetch(url)
    }

    fn fetch_subresource(&self, url: &str) -> Result<Resource, String> {
        self.inner.fetch_subresource(url)
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        self.inner.resolve(base, href)
    }

    fn compiled(&self, key: &str) -> Option<Vec<u8>> {
        self.inner.compiled(key)
    }

    fn compile_later(&self, key: &str, src: &str) {
        self.inner.compile_later(key, src)
    }

    fn prepare_code(&self, src: &str) {
        self.inner.prepare_code(src)
    }

    fn request(&self, req: &Request) -> Result<Response, String> {
        let req = self.before(req)?;
        let resp = self.inner.request(&req)?;
        self.landed(&req, &resp)?;
        // O de um script é conferido por elemento: vários dividem a resposta.
        let whole = req.destination == Destination::Script
            || rush_csp::integrity_ok(&req.asker.integrity, &resp.body);
        whole.then_some(resp).ok_or_else(|| TAMPERED.into())
    }

    fn request_streaming(&self, req: &Request, sink: &mut dyn BodySink) -> Result<(), String> {
        if !req.asker.integrity.is_empty() {
            // Só dá para conferir inteiro.
            let mut resp = self.request(req)?;
            let body = std::mem::take(&mut resp.body);
            if sink.head(&resp) && !body.is_empty() {
                sink.data(&body);
            }
            return Ok(());
        }
        let req = self.before(req)?;
        let mut watch = Watch {
            guard: self,
            req: &req,
            sink,
            refused: false,
        };
        let r = self.inner.request_streaming(&req, &mut watch);
        if watch.refused {
            return Err(REFUSED.into());
        }
        r
    }

    fn take_timings(&self) -> Vec<FetchTiming> {
        self.inner.take_timings()
    }

    fn document_cookie(&self, url: &str) -> Option<String> {
        self.inner.document_cookie(url)
    }

    fn set_document_cookie(&self, url: &str, cookie: &str) -> bool {
        self.inner.set_document_cookie(url, cookie)
    }

    fn open_socket(
        &self,
        req: &SocketRequest,
        on_event: Box<dyn FnMut(SocketEvent) + Send>,
    ) -> Result<Arc<dyn SocketHandle>, String> {
        let mut req = Cow::Borrowed(req);
        if let Some(url) = self.policy.upgraded(&req.url) {
            req.to_mut().url = url;
        }
        let by = Asker::default();
        if !self.policy.fetch(Kind::Connect, &req.url, false, &by) {
            return Err(REFUSED.into());
        }
        self.inner.open_socket(&req, on_event)
    }

    fn policy(&self) -> Option<Arc<Policy>> {
        Some(self.policy.clone())
    }

    fn unguarded(&self) -> Option<Arc<dyn ResourceLoader>> {
        Some(self.inner.clone())
    }
}

/// O que o elemento diz de si para a política.
pub fn asker_of(e: &ElementData, parser_inserted: bool) -> Asker {
    let text = |k: &str| e.attr(k).unwrap_or("").to_string();
    Asker {
        nonce: text("nonce"),
        integrity: text("integrity"),
        parser_inserted,
        referrer: e.attr("referrerpolicy").and_then(Referrer::parse),
    }
}

/// O `type` de um `<script>` que roda (ou muda como os outros rodam).
fn is_code(e: &ElementData) -> bool {
    let t = e.attr("type").unwrap_or("").trim().to_ascii_lowercase();
    matches!(&*t, "" | "module" | "importmap")
        || rush_csp::is_javascript(t.split(';').next().unwrap_or("").trim())
}

/// Os `<meta>` com uma política (HTML § 4.2.5.3).
fn meta_policy(e: &ElementData) -> Option<&str> {
    let what = e.attr("http-equiv").filter(|_| &*e.tag == "meta")?;
    what.trim()
        .eq_ignore_ascii_case("content-security-policy")
        .then(|| e.attr("content"))
        .flatten()
}

/// As políticas dos `<meta>` de `doc`, para um documento feito por ele.
pub fn meta_policies(doc: &Document) -> Vec<String> {
    doc.descendants(NodeId::ROOT)
        .filter_map(|n| meta_policy(doc.element(n)?).map(str::to_string))
        .collect()
}

/// Passa o HTML recebido pela política, na ordem do documento: um `<meta>` só
/// vale para o que vem depois. `own`: o documento é o dono da política (e não
/// um `srcdoc`). Devolve os `<script>` e `<style>` barrados; `style="…"` e
/// `<base>` barrados saem do documento.
pub(crate) fn screen(
    doc: &mut Document,
    url: &str,
    loader: &dyn ResourceLoader,
    own: bool,
) -> HashSet<NodeId> {
    let mut blocked = HashSet::new();
    let Some(policy) = loader.policy() else {
        return blocked;
    };
    if own {
        let named = |e: &&ElementData| {
            let name = e.attr("name").filter(|_| &*e.tag == "meta");
            name.is_some_and(|n| n.trim().eq_ignore_ascii_case("referrer"))
        };
        doc.descendants(NodeId::ROOT)
            .filter_map(|n| doc.element(n).filter(named)?.attr("content"))
            .filter_map(Referrer::meta)
            .for_each(|p| policy.set_referrer(p));
    }
    if !policy.any() && (!own || meta_policies(doc).is_empty()) {
        return blocked;
    }
    let nodes: Vec<NodeId> = doc.descendants(NodeId::ROOT).collect();
    let mut base: Option<String> = None;
    for n in nodes {
        let Some(e) = doc.element(n) else { continue };
        if let Some(rules) = meta_policy(e).filter(|_| own) {
            policy.add_meta(rules);
            continue;
        }
        // Sem código não há o que barrar (nem do que avisar).
        let inline = |what: Inline, nonce: &str| {
            let code = doc.text_content(n);
            code.is_empty() || policy.inline(what, nonce, &code)
        };
        let ok = match &*e.tag {
            "base" if base.is_none() && e.attr("href").is_some() => {
                let to = e.attr("href").and_then(|h| loader.resolve(url, h));
                if to.as_ref().is_some_and(|u| !policy.base(u)) {
                    doc.remove_attr(n, "href");
                } else {
                    base = to;
                }
                continue;
            }
            "script" if is_code(e) => {
                let by = asker_of(e, true);
                let from = base.as_deref().unwrap_or(url);
                match e.attr("src").map(str::trim).filter(|s| !s.is_empty()) {
                    Some(src) => loader
                        .resolve(from, src)
                        .map_or(true, |u| policy.fetch(Kind::Script, &u, false, &by)),
                    None => inline(Inline::Script, &by.nonce),
                }
            }
            "style" => inline(Inline::Style, e.attr("nonce").unwrap_or("")),
            _ => true,
        };
        let plain = e
            .attr("style")
            .map_or(true, |s| policy.inline(Inline::StyleAttr, "", s));
        if !ok {
            blocked.insert(n);
        }
        if !plain {
            doc.remove_attr(n, "style");
        }
    }
    blocked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Page;

    /// Devolve o endereço pedido como corpo; `/go` redireciona a `b.test`.
    struct Echo;
    impl ResourceLoader for Echo {
        fn fetch(&self, url: &str) -> Result<Resource, String> {
            Err(url.into())
        }
        fn resolve(&self, base: &str, href: &str) -> Option<String> {
            Some(match href.contains(':') {
                true => href.into(),
                false => format!("{}/{href}", base.rsplit_once('/')?.0),
            })
        }
        fn request(&self, req: &Request) -> Result<Response, String> {
            let gone = req.url.ends_with("/go");
            Ok(Response {
                url: if gone { "https://b.test/x" } else { &req.url }.into(),
                status: 200,
                redirected: gone,
                body: req.url.clone().into_bytes(),
                ..Response::default()
            })
        }
    }

    fn guard(rules: &str) -> Arc<Guarded> {
        let p = Policy::with("https://a.test/", &[(false, rules.into())]);
        Guarded::new(Arc::new(Echo), p)
    }

    struct Keep(Vec<u8>);
    impl BodySink for Keep {
        fn head(&mut self, _: &Response) -> bool {
            true
        }
        fn data(&mut self, c: &[u8]) -> bool {
            self.0.extend_from_slice(c);
            true
        }
    }

    #[test]
    fn requests_follow_the_policy_to_the_end() {
        let g = guard("default-src 'self'; img-src https://c.test; upgrade-insecure-requests");
        let ask = |url: &str, d: Destination| {
            let req = Request::subresource(url, d, Some("https://a.test/"));
            let mut keep = Keep(Vec::new());
            let streamed = g.request_streaming(&req, &mut keep).is_ok();
            let whole = g.request(&req);
            assert_eq!(whole.is_ok(), streamed, "{url}");
            whole.ok().map(|r| String::from_utf8(r.body).unwrap())
        };
        assert!(ask("https://a.test/d", Destination::Fetch).is_some());
        assert!(ask("https://b.test/d", Destination::Fetch).is_none());
        assert!(ask("https://a.test/go", Destination::Fetch).is_none());
        assert!(ask("https://a.test/i", Destination::Image).is_none());
        assert!(ask("https://b.test/", Destination::Other).is_some());
        let up = ask("http://a.test/f", Destination::Font);
        assert_eq!(up.as_deref(), Some("https://a.test/f"));
        let ws = SocketRequest {
            url: "wss://b.test/".into(),
            ..SocketRequest::default()
        };
        assert_eq!(g.open_socket(&ws, Box::new(|_| {})).err().unwrap(), REFUSED);
        assert!(!g.rules().take_violations().is_empty());
    }

    /// As fontes e os desenhos de outro arquivo (`<use>`): pedidos à rede,
    /// `data:` e `blob:`.
    #[test]
    fn fonts_and_sprites_follow_the_policy() {
        use crate::{fetch_fonts, fetch_sprites, FontRequest, SpriteRequest};
        let given = format!("{}1/1", crate::blob::FONT_BYTES);
        for url in ["blob:https://a.test/f", &given] {
            crate::blob::put(url, b"nada".to_vec(), "");
        }
        let seen = |rules: &str| {
            let g = guard(rules);
            for url in [
                "https://b.test/f.woff2",
                "data:font/woff2,nada",
                "blob:https://a.test/f",
                &given,
            ] {
                let css = format!("@font-face{{font-family:F;src:url({url})}}");
                let face = rush_css::parse_stylesheet(&css).font_faces.remove(0);
                let req = FontRequest::new(&face, "https://a.test/").unwrap();
                fetch_fonts(&[req], &*g);
            }
            let sprite = SpriteRequest {
                file: "i.svg".into(),
                url: "https://a.test/i.svg".into(),
                referrer: "https://a.test/".into(),
            };
            fetch_sprites(&[sprite], &*g, &mut |_, _| {});
            let v = g.rules().take_violations();
            v.into_iter().map(|v| v.directive).collect::<Vec<_>>()
        };
        let font = "font-src";
        assert_eq!(seen("default-src 'none'"), [font, font, font, "img-src"]);
        assert!(seen("font-src https://b.test data: blob:; img-src 'self'").is_empty());
        assert_eq!(seen("font-src data:; img-src *"), [font, font]);
    }

    #[test]
    #[cfg(windows)]
    fn a_changed_file_is_refused() {
        let g = guard("");
        let mut req = Request::subresource("https://a.test/a", Destination::Style, None);
        let hash = rush_csp::digest(rush_csp::Alg::Sha256, b"https://a.test/a").unwrap();
        req.asker.integrity = format!("sha256-{hash}");
        assert!(g.request(&req).is_ok());
        req.url = "https://a.test/b".into();
        assert_eq!(g.request(&req).unwrap_err(), TAMPERED);
        assert!(g.request_streaming(&req, &mut Keep(Vec::new())).is_err());
    }

    #[test]
    fn requests_carry_the_referrer_policy() {
        struct Tell;
        impl ResourceLoader for Tell {
            fn fetch(&self, url: &str) -> Result<Resource, String> {
                Err(url.into())
            }
            fn resolve(&self, _: &str, href: &str) -> Option<String> {
                Some(href.into())
            }
            fn request(&self, req: &Request) -> Result<Response, String> {
                Err(req.asker.referrer.map_or("nada", Referrer::name).into())
            }
        }
        let g = Guarded::new(Arc::new(Tell), Policy::new("https://a.test/"));
        let mut req = Request::subresource("https://b.test/", Destination::Image, None);
        assert_eq!(g.request(&req).unwrap_err(), "nada");
        let html = "<meta name=referrer content=never><meta name=Referrer content=origin>";
        Page::from_html("https://a.test/", html, &*g);
        assert_eq!(g.request(&req).unwrap_err(), "origin");
        req.asker.referrer = Some(Referrer::UnsafeUrl);
        assert_eq!(g.request(&req).unwrap_err(), "unsafe-url");
    }

    #[test]
    fn the_page_is_screened_in_document_order() {
        let g = guard("base-uri 'self'");
        let html = "<head><base href='https://b.test/'><script id=a>1</script>\
             <meta http-equiv=Content-Security-Policy content=\"script-src 'nonce-n'; style-src 'none'\">\
             <script id=b>1</script><script id=c nonce=n>1</script><script id=d src=x.js></script>\
             <script id=e type=application/json>1</script><style id=f>p{}</style></head>\
             <body><p id=g style='color:red'>";
        let page = Page::from_html("https://a.test/", html, &*g);
        let id = |s: &str| {
            page.doc
                .descendants(NodeId::ROOT)
                .find(|&n| page.doc.element(n).is_some_and(|e| e.attr("id") == Some(s)))
                .unwrap()
        };
        let mut got: Vec<_> = page.blocked.iter().copied().collect();
        got.sort_unstable();
        assert_eq!(got, [id("b"), id("d"), id("f")]);
        assert_eq!(page.base(), "https://a.test/");
        assert_eq!(page.doc.element(id("g")).unwrap().attr("style"), None);
        assert_eq!(page.sheets.len(), 1, "a folha barrada fica, vazia");
        assert!(page.sheets[0].rules.is_empty());
        // A regra do `<base>`, os dois scripts, o `<style>` e o `style=`.
        assert_eq!(g.rules().take_violations().len(), 5);
    }
}
