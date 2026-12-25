//! Modelo de pedido e resposta da porta de rede ([`crate::ResourceLoader`]),
//! no formato do padrão Fetch (simplificado): método, cabeçalhos, corpo,
//! modo de credenciais, de redirecionamento e de CORS, referenciador e o
//! destino (que dá a prioridade do pedido). O motor só descreve o pedido;
//! quem executa (cookies, cache, CORS, redirecionamentos) é o adaptador.

use std::time::Instant;

use crate::Resource;

/// Para que serve o recurso (`Request.destination`). Define a prioridade e
/// o `Accept` que o adaptador envia.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Destination {
    /// Documento de nível superior (navegação).
    #[default]
    Document,
    Style,
    Script,
    Font,
    Image,
    /// `fetch()`/XHR (destino vazio no padrão).
    Fetch,
    /// `EventSource`: o navegador põe os cabeçalhos dele, sem pré-voo.
    EventSource,
    Other,
    /// Documento de um `<iframe>` (navegação aninhada).
    Iframe,
}

impl Destination {
    /// Prioridade de rede (maior primeiro), como o Chrome: documento, CSS e
    /// scripts bloqueiam a renderização; fontes seguram o texto; `fetch`
    /// costuma alimentar o conteúdo; imagens por último.
    pub fn priority(self) -> u8 {
        match self {
            Destination::Document => 5,
            Destination::Style | Destination::Script | Destination::Iframe => 4,
            Destination::Font => 3,
            Destination::Fetch | Destination::EventSource => 2,
            Destination::Other => 1,
            Destination::Image => 0,
        }
    }

    /// Valor de `Sec-Fetch-Dest`.
    pub fn as_str(self) -> &'static str {
        match self {
            Destination::Document => "document",
            Destination::Iframe => "iframe",
            Destination::Style => "style",
            Destination::Script => "script",
            Destination::Font => "font",
            Destination::Image => "image",
            Destination::Fetch | Destination::EventSource | Destination::Other => "empty",
        }
    }
}

/// `Request.mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RequestMode {
    Navigate,
    SameOrigin,
    /// Sub-recursos clássicos (`<img>`, `<link>`, `<script>` sem
    /// `crossorigin`): respostas de outra origem ficam opacas para scripts.
    #[default]
    NoCors,
    /// `fetch()`/XHR: outra origem exige `Access-Control-Allow-Origin`.
    Cors,
}

impl RequestMode {
    /// Valor de `Sec-Fetch-Mode`.
    pub fn as_str(self) -> &'static str {
        match self {
            RequestMode::Navigate => "navigate",
            RequestMode::SameOrigin => "same-origin",
            RequestMode::NoCors => "no-cors",
            RequestMode::Cors => "cors",
        }
    }
}

/// `Request.credentials`: quando enviar e aceitar cookies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Credentials {
    Omit,
    /// Só para a mesma origem do pedido (padrão do `fetch`).
    SameOrigin,
    /// Sempre (navegações, sub-recursos sem CORS, XHR `withCredentials`).
    #[default]
    Include,
}

/// `Request.redirect`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RedirectMode {
    #[default]
    Follow,
    /// Redirecionamento vira erro de rede.
    Error,
    /// Devolve a resposta de redirecionamento opaca (`opaqueredirect`).
    Manual,
}

/// `Request.cache`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CacheMode {
    /// Fresco do cache; velho é revalidado.
    #[default]
    Default,
    /// Nem lê nem grava o cache.
    NoStore,
    /// Ignora o que há no cache, mas grava a resposta.
    Reload,
    /// Sempre revalida o que há no cache.
    NoCache,
    /// Usa o que houver no cache, mesmo velho.
    ForceCache,
    /// Só o cache (sem rede); falta vira erro.
    OnlyIfCached,
}

/// Um pedido de rede.
#[derive(Clone, Debug, Default)]
pub struct Request {
    /// URL absoluta.
    pub url: String,
    /// Método em maiúsculas (`GET`, `POST`...).
    pub method: String,
    /// Cabeçalhos do autor (o adaptador acrescenta os do navegador).
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub mode: RequestMode,
    pub credentials: Credentials,
    pub redirect: RedirectMode,
    pub cache: CacheMode,
    /// URL do documento que pediu; quanto dela vai no `Referer` é com
    /// `asker.referrer`. `None`: sem referenciador (navegação digitada).
    pub referrer: Option<String>,
    /// Origem de quem pediu (`https://exemplo.com`). Decide mesma origem
    /// (CORS, credenciais), o contexto `SameSite` dos cookies e a partição do
    /// cache. `None`: pedido do próprio navegador.
    pub origin: Option<String>,
    /// Documento de nível superior (a URL ou a origem dele) quando quem pede
    /// é um `<iframe>`: um pedido só é "do mesmo site" se o topo também for,
    /// e o cache é repartido por ele. `None`: quem pede é o próprio topo.
    pub top_site: Option<String>,
    pub destination: Destination,
    /// O elemento que pede (nonce, integrity), para a política da página.
    pub asker: rush_csp::Asker,
    /// Quem pediu, nas palavras do Resource Timing (`img`, `css`, `fetch`).
    /// Vazio: não é da página, e ela não fica sabendo.
    pub initiator: &'static str,
}

impl Request {
    /// `GET` de um documento (navegação).
    pub fn get(url: &str) -> Request {
        Request::new("GET", url)
    }

    pub fn new(method: &str, url: &str) -> Request {
        Request {
            url: url.to_string(),
            method: method.to_ascii_uppercase(),
            ..Request::default()
        }
    }

    /// Sub-recurso de um documento: mesmo `Referer` e origem do documento.
    pub fn subresource(url: &str, destination: Destination, document: Option<&str>) -> Request {
        let mut r = Request::get(url);
        r.destination = destination;
        r.initiator = match destination {
            Destination::Style => "link",
            Destination::Script => "script",
            Destination::Image => "img",
            Destination::Font => "css",
            Destination::Fetch => "fetch",
            _ => "",
        };
        r.mode = RequestMode::NoCors;
        if let Some(d) = document {
            r.referrer = Some(d.to_string());
            r.origin = origin_of(d);
        }
        r
    }

    /// Fonte de um `@font-face`. O CSS Fonts manda buscar com CORS: a de outra
    /// origem só vale se o servidor dela deixar, e então o tipo que ele
    /// declara não importa.
    pub fn font(url: &str, document: Option<&str>) -> Request {
        let mut r = Request::subresource(url, Destination::Font, document);
        r.mode = RequestMode::Cors;
        r.credentials = Credentials::SameOrigin;
        r
    }

    pub fn with_destination(mut self, d: Destination) -> Request {
        self.destination = d;
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Request {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    pub fn with_body(mut self, body: Vec<u8>) -> Request {
        self.body = Some(body);
        self
    }

    /// Primeiro valor do cabeçalho `name` (sem diferenciar caixa).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// `Response.type`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResponseType {
    /// Mesma origem.
    #[default]
    Basic,
    /// Outra origem liberada por CORS (cabeçalhos filtrados).
    Cors,
    /// Outra origem sem CORS: status 0, sem cabeçalhos nem corpo.
    Opaque,
    /// Redirecionamento com `redirect: "manual"`.
    OpaqueRedirect,
}

impl ResponseType {
    pub fn as_str(self) -> &'static str {
        match self {
            ResponseType::Basic => "basic",
            ResponseType::Cors => "cors",
            ResponseType::Opaque => "opaque",
            ResponseType::OpaqueRedirect => "opaqueredirect",
        }
    }
}

/// Resposta de um pedido.
#[derive(Clone, Debug, Default)]
pub struct Response {
    /// URL final, depois de redirecionamentos.
    pub url: String,
    pub status: u16,
    pub status_text: String,
    /// Cabeçalhos com nomes em minúsculas, na ordem recebida (valores
    /// repetidos ficam em entradas separadas).
    pub headers: Vec<(String, String)>,
    /// Corpo já sem `Content-Encoding` (gzip/br).
    pub body: Vec<u8>,
    /// Houve ao menos um redirecionamento.
    pub redirected: bool,
    pub kind: ResponseType,
    /// Veio do cache HTTP (fresco ou revalidado com 304).
    pub from_cache: bool,
}

impl Response {
    /// Valor do cabeçalho `name`; repetidos são unidos com ", " (como
    /// `Headers.get`).
    pub fn header(&self, name: &str) -> Option<String> {
        let mut out: Option<String> = None;
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case(name) {
                match &mut out {
                    Some(o) => {
                        o.push_str(", ");
                        o.push_str(v);
                    }
                    None => out = Some(v.clone()),
                }
            }
        }
        out
    }

    pub fn content_type(&self) -> String {
        self.header("content-type").unwrap_or_default()
    }

    /// Status 200–299.
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// A forma simples ([`Resource`]) usada pelo motor.
    pub fn into_resource(self) -> Resource {
        let content_type = self.content_type();
        Resource {
            url: self.url,
            status: self.status,
            content_type,
            body: self.body,
        }
    }

    /// Resposta a partir de um [`Resource`] (carregadores que só fazem GET).
    pub fn from_resource(r: Resource) -> Response {
        let mut headers = Vec::new();
        if !r.content_type.is_empty() {
            headers.push(("content-type".to_string(), r.content_type));
        }
        Response {
            status_text: status_text(r.status).to_string(),
            url: r.url,
            status: r.status,
            headers,
            body: r.body,
            ..Response::default()
        }
    }
}

/// Um pedido da página que já terminou, como o Resource Timing o conta.
#[derive(Clone, Debug)]
pub struct FetchTiming {
    pub url: String,
    pub initiator: &'static str,
    pub start: Instant,
    /// Chegou o cabeçalho (a resposta inteira, quando ela vem de uma vez).
    pub head: Instant,
    pub end: Instant,
    pub status: u16,
    /// Bytes do corpo na rede e depois de descomprimido.
    pub encoded: usize,
    pub decoded: usize,
    pub from_cache: bool,
    /// Os detalhes podem ir para a página: mesma origem, ou o servidor deixou
    /// (`Timing-Allow-Origin`).
    pub open: bool,
}

impl FetchTiming {
    /// `res` acabou de chegar (o corpo conta se já estiver nela).
    pub fn new(req: &Request, res: &Response, start: Instant) -> FetchTiming {
        let now = Instant::now();
        let decoded = res.body.len();
        let own = req.origin.as_deref().unwrap_or("");
        let allowed = res.header("timing-allow-origin").is_some_and(|v| {
            v.split(',')
                .map(str::trim)
                .any(|o| o == "*" || (!own.is_empty() && o == own))
        });
        FetchTiming {
            url: req.url.clone(),
            initiator: req.initiator,
            start,
            head: now,
            end: now,
            status: res.status,
            encoded: res
                .header("content-length")
                .and_then(|v| v.parse().ok())
                .unwrap_or(decoded),
            decoded,
            from_cache: res.from_cache,
            // Um redirecionamento pode ter passado por quem não deixou.
            open: !res.redirected && (same_origin(own, &res.url) || allowed),
        }
    }
}

/// Quem recebe uma resposta em partes, à medida que chega
/// ([`crate::ResourceLoader::request_streaming`]).
pub trait BodySink {
    /// Cabeçalho da resposta (com `body` vazio; o corpo vem em
    /// [`BodySink::data`]). `false` cancela o pedido.
    fn head(&mut self, resp: &Response) -> bool;
    /// Um pedaço do corpo (já sem `Content-Encoding`). `false` cancela.
    /// Pode demorar: enquanto não volta, nada mais é lido da rede.
    fn data(&mut self, chunk: &[u8]) -> bool;
    /// Quem busca deixa aqui como interrompê-lo no meio de uma espera (o
    /// padrão só cancela no próximo pedaço).
    fn on_cancel(&mut self, stop: Box<dyn Fn() + Send>) {
        drop(stop);
    }
}

/// Pedido de abertura de um WebSocket.
#[derive(Clone, Debug, Default)]
pub struct SocketRequest {
    /// `ws://` ou `wss://`.
    pub url: String,
    /// Subprotocolos oferecidos (`Sec-WebSocket-Protocol`).
    pub protocols: Vec<String>,
    /// Origem do documento (`Origin`); também decide os cookies.
    pub origin: Option<String>,
    /// Topo da página, quando quem pede é um quadro ([`Request::top_site`]).
    pub top_site: Option<String>,
}

/// Evento de um WebSocket (entregue de outra thread).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketEvent {
    /// Aperto de mão aceito: subprotocolo e extensões escolhidos.
    Open {
        protocol: String,
        extensions: String,
    },
    Text(String),
    Binary(Vec<u8>),
    /// Falha (antes ou depois de abrir); vem seguido de `Closed`.
    Error(String),
    /// Fechou: código, motivo e se o fechamento foi limpo.
    Closed {
        code: u16,
        reason: String,
        clean: bool,
    },
}

/// Um WebSocket aberto.
pub trait SocketHandle: Send + Sync {
    /// Envia texto; `false` se já não está aberto.
    fn send_text(&self, text: &str) -> bool;
    fn send_binary(&self, data: &[u8]) -> bool;
    /// Começa o fechamento (código 1000 ou 3000–4999).
    fn close(&self, code: u16, reason: &str);
    /// Bytes na fila de envio (`bufferedAmount`).
    fn buffered(&self) -> usize;
}

/// Frase de status padrão (`statusText`), como o Chrome mostra em HTTP/1.1.
pub fn status_text(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Payload Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        422 => "Unprocessable Entity",
        425 => "Too Early",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

/// Origem (`esquema://host[:porta]`) de uma URL absoluta já normalizada
/// (minúsculas, porta padrão omitida). `None` para esquemas sem origem
/// (`data:`, `about:`, `file:`), que contam como origem opaca.
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "ws" | "wss") {
        return None;
    }
    // A barra invertida fecha o nome como a outra: o leitor de URLs a trata
    // igual, e `https://b.com\@a.com/` é de `b.com`.
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let mut auth = &rest[..end];
    if let Some(i) = auth.rfind('@') {
        auth = &auth[i + 1..];
    }
    if auth.is_empty() {
        return None;
    }
    let auth = auth.to_ascii_lowercase();
    let auth = match (
        scheme.as_str(),
        auth.strip_suffix(":80"),
        auth.strip_suffix(":443"),
    ) {
        ("http" | "ws", Some(h), _) => h.to_string(),
        ("https" | "wss", _, Some(h)) => h.to_string(),
        _ => auth,
    };
    Some(format!("{scheme}://{auth}"))
}

/// As duas URLs (ou origens) têm a mesma origem?
pub fn same_origin(a: &str, b: &str) -> bool {
    match (origin_of(a), origin_of(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Cabeçalho que o autor (JS) não controla: Fetch, "forbidden request-header".
pub fn forbidden_request_header(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(
        n.as_str(),
        "accept-charset"
            | "accept-encoding"
            | "access-control-request-headers"
            | "access-control-request-method"
            | "connection"
            | "content-length"
            | "cookie"
            | "cookie2"
            | "date"
            | "dnt"
            | "expect"
            | "host"
            | "keep-alive"
            | "origin"
            | "referer"
            | "set-cookie"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "via"
            | "user-agent"
    ) || n.starts_with("proxy-")
        || n.starts_with("sec-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins() {
        assert_eq!(
            origin_of("https://A.com:443/x?y").as_deref(),
            Some("https://a.com")
        );
        assert_eq!(
            origin_of("http://u:p@a.com:8080/").as_deref(),
            Some("http://a.com:8080")
        );
        assert_eq!(origin_of("data:text/plain,x"), None);
        assert!(same_origin("https://a.com/x", "https://a.com"));
        assert!(!same_origin("https://a.com/x", "http://a.com/x"));
    }

    #[test]
    fn timing_details_need_permission() {
        let page = Some("https://a.com/p");
        let open = |url: &str, tao: &str, redirected| {
            let req = Request::subresource(url, Destination::Image, page);
            let mut res = Response {
                url: url.into(),
                redirected,
                ..Response::default()
            };
            if !tao.is_empty() {
                res.headers.push(("timing-allow-origin".into(), tao.into()));
            }
            FetchTiming::new(&req, &res, Instant::now()).open
        };
        assert!(open("https://a.com/x", "", false));
        assert!(!open("https://a.com/x", "", true));
        assert!(!open("https://b.com/x", "", false));
        assert!(!open("https://b.com/x", "https://c.com", false));
        assert!(open(
            "https://b.com/x",
            "https://c.com, https://a.com",
            false
        ));
        assert!(open("https://b.com/x", "*", false));
    }

    #[test]
    fn fonts_ask_for_cors() {
        let r = Request::font("https://cdn.b/f.woff2", Some("https://a.com/x"));
        assert_eq!(r.mode, RequestMode::Cors);
        assert_eq!(r.credentials, Credentials::SameOrigin);
        assert_eq!(r.origin.as_deref(), Some("https://a.com"));
        assert_eq!(r.destination, Destination::Font);
    }

    #[test]
    fn response_helpers() {
        let r = Response {
            headers: vec![
                ("content-type".into(), "text/html".into()),
                ("x".into(), "1".into()),
                ("x".into(), "2".into()),
            ],
            status: 204,
            ..Response::default()
        };
        assert_eq!(r.header("X").as_deref(), Some("1, 2"));
        assert!(r.ok());
        assert_eq!(r.into_resource().content_type, "text/html");
    }
}
