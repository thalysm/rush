//! O que uma página alcança, visto do processo principal: todo pedido que
//! nasce num renderer passa por aqui antes de tocar a rede ou o disco. O
//! renderer não é confiável: endereço, origem e referenciador que ele diz só
//! valem depois de conferidos com o documento da trava.

use std::sync::{Arc, Weak};

use rush_engine::{
    origin_of, BodySink, Destination, Request, RequestMode, Resource, ResourceLoader, Response,
};
use rush_ipc::MediaLoadMsg;
use rush_net::csp::{landing_ok, Referrer};

use super::{FrameLock, Shared};
use crate::internal::AppLoader;

/// Ajusta um pedido do renderer às regras do processo, ou recusa.
pub fn police(lock: Option<&str>, mut req: Request) -> Result<Request, String> {
    let lock = lock.ok_or("nenhum documento neste processo")?;
    if req.destination == Destination::Document || req.mode == RequestMode::Navigate {
        return Err("navegações são feitas pelo navegador".into());
    }
    if !method_ok(&req.method) {
        return Err("método recusado para a página".into());
    }
    // Daqui em diante só a forma normalizada: a que se confere é a mesma que
    // a rede abre.
    req.url = rush_net::normal_url(&req.url).ok_or("endereço inválido")?;
    let scheme = req.url.split(':').next().unwrap_or_default();
    match scheme {
        "http" | "https" => {}
        // `fetch` não lê arquivos nem de uma página que é um arquivo (como
        // nos outros navegadores): um HTML baixado leria o disco.
        "file"
            if matches!(
                req.destination,
                Destination::Fetch | Destination::EventSource
            ) =>
        {
            return Err("fetch não lê arquivos do computador".into())
        }
        "file" if lock.starts_with("file:") && same_machine(lock, &req.url) => {}
        _ => return Err(format!("esquema recusado para a página: {scheme}")),
    }
    // A origem e o referenciador são os do documento, não os que o
    // renderer diz. Um documento sem origem (arquivo, página interna) é de
    // origem opaca, e não "do próprio navegador" (`None`), que teria os
    // cookies e a leitura de qualquer site.
    let origin = document_origin(lock);
    let referrer_ok = req
        .referrer
        .as_deref()
        .map_or(true, |r| document_origin(r) == origin);
    if !referrer_ok {
        req.referrer = Some(lock.to_string());
    }
    req.origin = Some(origin);
    Ok(req)
}

/// [`police`] num processo de `<iframe>`: a origem é a que o navegador deu
/// (talvez opaca) e o pedido leva o contexto de fora.
pub fn police_frame(
    lock: Option<&str>,
    frame: &FrameLock,
    req: Request,
) -> Result<Request, String> {
    let lock = lock.ok_or("nenhum documento neste processo")?;
    let mut req = police(Some(lock), req)?;
    if !req.url.starts_with("http:") && !req.url.starts_with("https:") {
        return Err("esquema recusado para um quadro".into());
    }
    req.origin = Some(frame.origin.clone().unwrap_or_else(|| "null".into()));
    if !lock.starts_with("http") {
        req.referrer = None;
    }
    req.top_site = Some(frame.context.clone());
    Ok(req)
}

/// Origem do documento `url` para a rede: `null` se ele não tem uma.
pub fn document_origin(url: &str) -> String {
    origin_of(url).unwrap_or_else(|| "null".into())
}

/// O documento da trava pode dizer que agora está em `url` (`pushState`)?
/// Mesma origem ou, sem origem, o mesmo endereço fora a consulta e o
/// fragmento.
pub fn same_document(lock: &str, url: &str) -> bool {
    match (origin_of(lock), origin_of(url)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => {
            let base = |u: &str| u.split(['?', '#']).next().unwrap_or(u).to_string();
            base(lock) == base(url)
        }
        _ => false,
    }
}

/// Método que uma página pode pedir (Fetch: um token, fora os proibidos).
fn method_ok(m: &str) -> bool {
    token(m) && !["CONNECT", "TRACE", "TRACK"].contains(&m.to_ascii_uppercase().as_str())
}

/// Um token do HTTP (método, subprotocolo de WebSocket).
pub fn token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Um arquivo só alcança os da mesma máquina: abrir `file://outra/x` manda o
/// login do Windows para ela.
fn same_machine(a: &str, b: &str) -> bool {
    let host = |u: &str| {
        let rest = u.get(5..).unwrap_or_default();
        let rest = rest.strip_prefix("//").unwrap_or_default();
        rest.split('/').next().unwrap_or_default().to_string()
    };
    let b = host(b);
    b.is_empty() || b == host(a)
}

impl Shared {
    /// [`police`] com o documento deste processo.
    pub(super) fn police(&self, req: Request) -> Result<Request, String> {
        let lock = self.lock.lock().ok().and_then(|l| l.clone());
        match self.frame() {
            Some(f) => police_frame(lock.as_deref(), &f, req),
            None => police(lock.as_deref(), req),
        }
        .and_then(crate::policy::content_filter)
    }
}

/// Quem busca o arquivo de um `<audio>`/`<video>`: o player roda aqui no
/// navegador, mas cada pedido (de cada faixa do arquivo) é da página e segue
/// as regras dela.
pub struct MediaLoader {
    shared: Weak<Shared>,
    loader: Arc<AppLoader>,
    /// O documento que pediu a carga.
    page: Option<String>,
    /// O que ele diz da carga: `media-src` e `Referrer-Policy`.
    rules: MediaLoadMsg,
}

impl MediaLoader {
    pub(super) fn new(shared: &Arc<Shared>, loader: &Arc<AppLoader>, rules: MediaLoadMsg) -> Self {
        MediaLoader {
            shared: Arc::downgrade(shared),
            loader: Arc::clone(loader),
            page: shared.lock.lock().ok().and_then(|l| l.clone()),
            rules,
        }
    }
}

/// O fim de um redirecionamento também tem de estar no `media-src`.
struct Landing<'a> {
    rules: &'a MediaLoadMsg,
    sink: &'a mut dyn BodySink,
    refused: bool,
}

impl BodySink for Landing<'_> {
    fn head(&mut self, r: &Response) -> bool {
        let m = self.rules;
        self.refused = r.redirected && !landing_ok(&m.sources, &r.url, &m.page);
        !self.refused && self.sink.head(r)
    }

    fn data(&mut self, chunk: &[u8]) -> bool {
        self.sink.data(chunk)
    }
}

impl ResourceLoader for MediaLoader {
    fn fetch(&self, _: &str) -> Result<Resource, String> {
        Err("a mídia vem em partes".into())
    }

    /// Do pedido só valem o endereço e a faixa; o resto é daqui.
    fn request_streaming(&self, ask: &Request, sink: &mut dyn BodySink) -> Result<(), String> {
        let gone = "a página já saiu";
        let shared = self.shared.upgrade().ok_or(gone)?;
        let page = shared.lock.lock().ok().and_then(|l| l.clone());
        // Uma carga não continua em nome do documento seguinte.
        match (&self.page, &page) {
            (Some(a), Some(b)) if same_document(a, b) => {}
            _ => return Err(gone.into()),
        }
        // Só acha algo quando o renderer divide o processo com o navegador.
        if ask.url.starts_with("blob:") {
            let mut r = Response::from_resource(self.loader.fetch_subresource(&ask.url)?);
            let body = std::mem::take(&mut r.body);
            if sink.head(&r) {
                sink.data(&body);
            }
            return Ok(());
        }
        let mut req = Request::subresource(&ask.url, Destination::Other, page.as_deref());
        if let Some(r) = ask.header("range") {
            req = req.with_header("Range", r);
        }
        req.asker.referrer = Referrer::from_code(self.rules.referrer);
        let req = shared.police(req)?;
        let mut landing = Landing {
            rules: &self.rules,
            sink,
            refused: false,
        };
        self.loader.request_streaming(&req, &mut landing)?;
        match landing.refused {
            true => Err("recusado pela política da página".into()),
            false => Ok(()),
        }
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        self.loader.resolve(base, href)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Destination; 7] = [
        Destination::EventSource,
        Destination::Style,
        Destination::Script,
        Destination::Font,
        Destination::Image,
        Destination::Fetch,
        Destination::Other,
    ];

    fn ask(lock: &str, url: &str, d: Destination) -> Result<Request, String> {
        police(Some(lock), Request::subresource(url, d, None))
    }

    /// Imagem, fonte, folha, script (também de worker e módulo), `fetch`
    /// (`EventSource`, WASM, legendas) e mídia: ninguém sai da web.
    #[test]
    fn no_kind_of_request_reaches_the_disk_or_internal_pages() {
        let frame = FrameLock {
            origin: Some("https://a.com".into()),
            context: "https://b.com/".into(),
        };
        for d in ALL {
            for u in [
                "file:///C:/Windows/win.ini",
                "FILE:///C:/x",
                " file:///C:/x",
                "fi\tle:///C:/x",
                "file://servidor/pasta/x",
                "about:settings",
                "about:blank",
                "view-source:https://a.com/",
                "data:text/plain,x",
                "blob:https://a.com/1",
                "ftp://a.com/x",
                "javascript:1",
                "",
            ] {
                assert!(ask("https://a.com/", u, d).is_err(), "{u:?} {d:?}");
                let r = Request::subresource(u, d, None);
                let r = police_frame(Some("https://a.com/"), &frame, r);
                assert!(r.is_err(), "quadro {u:?} {d:?}");
            }
        }
    }

    #[test]
    fn a_local_page_is_nobody_on_the_web() {
        let lock = "file:///C:/pagina.html";
        for lock in [lock, "about:reader", "about:blank"] {
            let r = ask(lock, "https://banco.test/conta", Destination::Fetch).unwrap();
            assert_eq!(r.origin.as_deref(), Some("null"), "{lock}");
        }
        assert!(ask(lock, "file:///C:/estilo.css", Destination::Style).is_ok());
        for d in [Destination::Fetch, Destination::EventSource] {
            assert!(ask(lock, "file:///C:/segredo.txt", d).is_err());
        }
        assert!(ask(lock, "file://outra/x.png", Destination::Image).is_err());
        assert!(ask("file://srv/a.html", "file://srv/x.png", Destination::Image).is_ok());
    }

    /// O endereço conferido é o que a rede vai abrir.
    #[test]
    fn addresses_cannot_pretend_another_origin() {
        let r = ask(
            "https://a.com/",
            r"https://b.com\@a.com/x",
            Destination::Fetch,
        )
        .unwrap();
        assert_eq!(r.url, "https://b.com/@a.com/x");
        assert!(!rush_engine::same_origin("https://a.com/", &r.url));
        assert_eq!(
            origin_of(r"https://b.com\@a.com/x").as_deref(),
            Some("https://b.com")
        );
        let mut r = Request::subresource("https://a.com/", Destination::Fetch, None);
        r.method = "GET / HTTP/1.1\r\nX: 1\r\n\r\nGET".into();
        assert!(police(Some("https://a.com/"), r.clone()).is_err());
        r.method = "TRACE".into();
        assert!(police(Some("https://a.com/"), r).is_err());
    }

    /// Fonte (CORS) e desenho do `<use>` (só a mesma origem): o renderer
    /// escolhe o modo, mas quem pede é sempre o documento da trava. Sem
    /// CORS, os dados de outra origem não chegam a ele.
    #[test]
    fn fonts_and_sprites_ask_as_the_locked_document() {
        let lie = Some("https://banco.test/");
        let font = Request::font("https://banco.test/conta.json", lie);
        let mut sprite = Request::subresource("https://banco.test/i.svg", Destination::Image, lie);
        sprite.mode = RequestMode::SameOrigin;
        for r in [font.clone(), sprite] {
            let mode = r.mode;
            let r = police(Some("https://a.com/x"), r).unwrap();
            assert_eq!(r.origin.as_deref(), Some("https://a.com"));
            assert_eq!(r.referrer.as_deref(), Some("https://a.com/x"));
            assert_eq!(r.mode, mode);
        }
        for u in ["file:///C:/x.ttf", "about:settings"] {
            assert!(police(Some("https://a.com/"), Request::font(u, None)).is_err());
        }
        let mut r = font;
        r.mode = RequestMode::NoCors;
        let r = police(Some("https://a.com/"), r).unwrap();
        let res = rush_engine::Response {
            url: r.url.clone(),
            headers: vec![("content-type".into(), "application/json".into())],
            ..Default::default()
        };
        assert!(crate::host::orb_should_strip(&r, &res));
    }

    #[test]
    fn a_document_only_moves_inside_itself() {
        assert!(same_document("https://a.com/x", "https://a.com/y?z"));
        assert!(!same_document("https://a.com/x", "https://b.a.com/x"));
        assert!(!same_document("https://a.com/x", "file:///C:/x"));
        assert!(!same_document("https://a.com/x", "about:settings"));
        assert!(same_document("file:///C:/a.html", "file:///C:/a.html#b"));
        assert!(!same_document("file:///C:/a.html", "file:///C:/b.html"));
        assert!(same_document("about:history", "about:history?q=a"));
        assert!(!same_document("about:blank", "about:settings"));
    }
}
