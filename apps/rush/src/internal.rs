//! Páginas internas (`about:`) e páginas de erro. São HTML/CSS comuns,
//! renderizados pelo próprio motor (servem também de teste visual).

use rush_engine::{Resource, ResourceLoader};
use rush_net::NetLoader;

pub const HOME: &str = "about:home";

/// O logo completo e a versão para tamanhos pequenos (uma onda só, vãos
/// maiores). Os dois saem de `tools/logo.py`.
const LOGO_SVG: &str = include_str!("../../../rush-logo.svg");
const LOGO_SMALL_SVG: &str = include_str!("../../../rush-logo-pequeno.svg");

/// O desenho do logo certo para `px` pixels de lado.
pub fn logo_source(px: u32) -> &'static str {
    if px <= 32 {
        LOGO_SMALL_SVG
    } else {
        LOGO_SVG
    }
}

/// O logo como `<svg>` embutido numa página interna.
pub fn logo_svg(px: u32) -> String {
    logo_source(px).replacen(
        r#"width="512" height="512""#,
        &format!(r#"width="{px}" height="{px}""#),
        1,
    )
}

fn home_html() -> &'static str {
    if crate::profile::is_private() {
        static PRIVATE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return PRIVATE.get_or_init(|| PRIVATE_HTML.replacen("<!--LOGO-->", &logo_svg(56), 1));
    }
    static HTML: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HTML.get_or_init(|| HOME_HTML.replacen("<!--LOGO-->", &logo_svg(48), 1))
}

const HOME_HTML: &str = r#"<!doctype html>
<title>Nova aba</title>
<style>
body { margin: 0; background: #f5f3fa; color: #2a2737; font-family: "Segoe UI", system-ui, sans-serif; }
.wrap { max-width: 640px; margin: 0 auto; padding: 96px 28px 40px; }
.brand { display: flex; align-items: center; gap: 14px; }
.brand svg { width: 48px; height: 48px; flex-shrink: 0; }
h1 { font-size: 48px; margin: 0; letter-spacing: -1px; color: #2a2737; }
.sub { color: #77738a; margin: 6px 0 34px; font-size: 15px; }
.grid { display: flex; flex-wrap: wrap; gap: 12px; }
.card { display: block; width: 178px; padding: 14px 16px; background: #ffffff; border-radius: 12px;
        border: 1px solid #e7e3f1; color: #2a2737; text-decoration: none; }
.card b { display: block; margin-bottom: 3px; }
.card span { color: #8b87a1; font-size: 13px; }
.keys { margin-top: 44px; color: #77738a; font-size: 13px; line-height: 2; }
kbd { font-family: monospace; font-size: 12px; background: #ebe7f5; color: #4a4660; border-radius: 4px; margin-right: 4px; }
</style>
<div class="wrap">
  <div class="brand"><!--LOGO--><h1>rush</h1></div>
  <p class="sub">Navegador leve com motor próprio, escrito do zero em Rust.</p>
  <div class="grid">
    <a class="card" href="https://en.wikipedia.org/wiki/Web_browser"><b>Wikipedia</b><span>en.wikipedia.org</span></a>
    <a class="card" href="https://news.ycombinator.com/"><b>Hacker News</b><span>news.ycombinator.com</span></a>
    <a class="card" href="https://html.duckduckgo.com/html/"><b>DuckDuckGo</b><span>busca sem JavaScript</span></a>
    <a class="card" href="https://doc.rust-lang.org/book/"><b>The Rust Book</b><span>doc.rust-lang.org</span></a>
    <a class="card" href="https://lite.cnn.com/"><b>CNN Lite</b><span>lite.cnn.com</span></a>
    <a class="card" href="https://text.npr.org/"><b>NPR Text</b><span>text.npr.org</span></a>
  </div>
  <div class="keys">
    <kbd>&nbsp;Ctrl L&nbsp;</kbd> endereço &nbsp; <kbd>&nbsp;Ctrl T&nbsp;</kbd> nova aba &nbsp; <kbd>&nbsp;Ctrl W&nbsp;</kbd> fechar aba<br>
    <kbd>&nbsp;Ctrl B&nbsp;</kbd> modo compacto &nbsp; <kbd>&nbsp;Alt ←&nbsp;</kbd> <kbd>&nbsp;Alt →&nbsp;</kbd> voltar e avançar<br>
    <kbd>&nbsp;F5&nbsp;</kbd> recarregar &nbsp; <kbd>&nbsp;Ctrl Tab&nbsp;</kbd> próxima aba
  </div>
</div>
"#;

/// Nova aba da janela privada: o que ela faz e o que não faz.
const PRIVATE_HTML: &str = r##"<!doctype html>
<title>Janela privada</title>
<style>
body { margin: 0; background: #1b0f31; color: #ece4fb; font-family: "Segoe UI", system-ui, sans-serif; }
.wrap { max-width: 640px; margin: 0 auto; padding: 84px 28px 40px; }
.wrap > svg { width: 64px; height: 64px; }
h1 { font-size: 32px; margin: 18px 0 8px; letter-spacing: -0.5px; }
.sub { color: #b9a9d9; margin: 0 0 30px; font-size: 15px; line-height: 1.6; }
.cols { display: flex; flex-wrap: wrap; gap: 14px; }
.card { flex: 1 1 260px; background: #281845; border: 1px solid #3d2a63; border-radius: 14px; padding: 16px 20px; }
.card b { font-size: 14px; }
ul { margin: 10px 0 4px; padding-left: 18px; color: #cfc2e8; font-size: 14px; line-height: 1.8; }
</style>
<div class="wrap">
  <!--LOGO-->
  <h1>Janela privada</h1>
  <p class="sub">O que você faz aqui fica só na memória e some ao fechar a última janela privada.</p>
  <div class="cols">
    <div class="card"><b>O Rush não guarda</b><ul><li>histórico e abas abertas</li><li>cookies, contas e dados de sites</li><li>cache, permissões e a lista de downloads</li></ul></div>
    <div class="card"><b>Continua existindo</b><ul><li>arquivos baixados, no seu disco</li><li>o que os sites e sua conta neles registram</li><li>o que sua rede ou provedor consegue ver</li></ul></div>
  </div>
</div>
"##;

/// Página de erro de uma navegação (rede, DNS, certificado): ver
/// `internal_pages::error_page`.
pub fn error_page(url: &str, message: &str) -> String {
    crate::internal_pages::error_page(url, message)
}

/// Pasta onde este processo grava (cookies, cache, histórico…): a do perfil
/// ou `None` (só memória) numa sessão privada e com `RUSH_PROFILE=` vazio.
pub fn profile_dir() -> Option<std::path::PathBuf> {
    if crate::profile::is_private() {
        return None;
    }
    crate::profile::real_dir()
}

/// A rede do processo: uma só, para que páginas, JS e sub-recursos dividam
/// conexões vivas, cookies e cache.
fn shared_net() -> NetLoader {
    static NET: std::sync::OnceLock<NetLoader> = std::sync::OnceLock::new();
    NET.get_or_init(|| match profile_dir() {
        Some(dir) => NetLoader::with_profile(dir),
        None => NetLoader::new(),
    })
    .clone()
}

/// Carregador da aplicação: páginas internas + rede.
#[derive(Clone)]
pub struct AppLoader {
    pub net: NetLoader,
}

impl AppLoader {
    /// Carregador sobre a rede compartilhada do processo.
    pub fn shared() -> AppLoader {
        AppLoader { net: shared_net() }
    }
}

impl ResourceLoader for AppLoader {
    fn fetch_subresource(&self, url: &str) -> Result<Resource, String> {
        if let Some(r) = rush_engine::blob::resource(url) {
            return r;
        }
        self.net.fetch_subresource(url)
    }

    fn request(&self, req: &rush_engine::Request) -> Result<rush_engine::Response, String> {
        if req.url.starts_with("about:") {
            return self
                .fetch(&req.url)
                .map(rush_engine::Response::from_resource);
        }
        if let Some(r) = rush_engine::blob::response(&req.url) {
            return r;
        }
        self.net.request(req)
    }

    fn document_cookie(&self, url: &str) -> Option<String> {
        self.net.document_cookie(url)
    }

    fn set_document_cookie(&self, url: &str, cookie: &str) -> bool {
        self.net.set_document_cookie(url, cookie)
    }

    fn fetch(&self, url: &str) -> Result<Resource, String> {
        // Configurações, boas-vindas e aviso do modo só HTTPS; histórico,
        // favoritos e downloads (com os dados embutidos).
        // A pré-visualização de impressão só existe no modal sobre a aba.
        if url.split(['?', '#']).next() == Some("about:print") {
            return Err("about:print abre pela impressão (Ctrl+P)".into());
        }
        let page = crate::privileged::page_html(url).or_else(|| crate::internal_pages::page(url));
        if let Some(html) = page {
            return Ok(Resource {
                url: url.into(),
                status: 200,
                content_type: "text/html; charset=utf-8".into(),
                body: html.into_bytes(),
            });
        }
        let html = match url {
            "about:home" | "about:newtab" => home_html(),
            "about:blank" => "",
            u if u.starts_with("about:") => {
                return Err(format!("página interna desconhecida: {u}"))
            }
            _ => return self.net.fetch(url),
        };
        Ok(Resource {
            url: url.into(),
            status: 200,
            content_type: "text/html".into(),
            body: html.as_bytes().to_vec(),
        })
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        self.net.resolve(base, href)
    }

    fn request_streaming(
        &self,
        req: &rush_engine::Request,
        sink: &mut dyn rush_engine::BodySink,
    ) -> Result<(), String> {
        if req.url.starts_with("about:") {
            let mut r = self
                .fetch(&req.url)
                .map(rush_engine::Response::from_resource)?;
            let body = std::mem::take(&mut r.body);
            if sink.head(&r) && !body.is_empty() {
                sink.data(&body);
            }
            return Ok(());
        }
        self.net.request_streaming(req, sink)
    }

    fn open_socket(
        &self,
        req: &rush_engine::SocketRequest,
        on_event: Box<dyn FnMut(rush_engine::SocketEvent) + Send>,
    ) -> Result<std::sync::Arc<dyn rush_engine::SocketHandle>, String> {
        self.net.open_socket(req, on_event)
    }
}
