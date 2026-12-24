//! O que a barra de endereço e o painel do site dizem da conexão da página.
//! Cadeado, só para uma página que chegou inteira por uma conexão
//! conferida: página de erro, certificado recusado e exceção aberta pela
//! pessoa nunca ganham um.

use rush_gfx::Color;

use super::panels::SitePanel;
use super::{App, TabContent};
use crate::icons::Icon;
use crate::internal_pages::{classify, NetError};
use crate::theme::Theme;

/// Por que a página da aba não é a do site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    /// Certificado recusado: a aba mostra o aviso.
    Cert,
    /// Rede, DNS, tempo esgotado.
    Net,
    /// O servidor respondeu com um erro (404, 500 sem corpo). A conexão
    /// funcionou; só não há o que guardar no histórico.
    Http,
}

/// O que ficou de uma navegação que terminou: `None` se deu certo.
pub(super) fn failure(r: &Result<rush_engine::Resource, String>) -> Option<Failure> {
    match r {
        Err(e) => Some(match classify(e) {
            NetError::Cert => Failure::Cert,
            NetError::Http(_) => Failure::Http,
            _ => Failure::Net,
        }),
        Ok(r) if r.status == 404 => Some(Failure::Http),
        Ok(_) => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Conn {
    /// Página do próprio navegador (ou de arquivo): sem ícone.
    Internal,
    /// O documento ainda não chegou.
    Loading,
    Secure,
    /// HTTP.
    Insecure,
    /// A pessoa mandou continuar com o certificado inválido.
    Exception,
    BadCert,
    /// Página de erro do Rush.
    Failed,
}

/// `trusted`: o que a rede sabe do certificado do site.
fn conn(
    url: &str,
    arriving: bool,
    failed: Option<Failure>,
    trusted: Option<bool>,
    exception: bool,
) -> Conn {
    let https = url.starts_with("https://");
    if !https && !url.starts_with("http://") {
        return Conn::Internal;
    }
    match failed {
        _ if arriving => Conn::Loading,
        Some(Failure::Cert) => Conn::BadCert,
        Some(Failure::Net) => Conn::Failed,
        _ if !https => Conn::Insecure,
        _ if exception => Conn::Exception,
        _ if trusted == Some(false) => Conn::BadCert,
        _ => Conn::Secure,
    }
}

impl Conn {
    pub fn icon(self) -> Option<Icon> {
        match self {
            Conn::Internal => None,
            Conn::Loading | Conn::Failed => Some(Icon::Globe),
            Conn::Secure => Some(Icon::Lock),
            Conn::Insecure | Conn::Exception | Conn::BadCert => Some(Icon::Warning),
        }
    }

    pub fn color(self, th: &Theme) -> Color {
        match self {
            Conn::Internal | Conn::Loading | Conn::Failed => th.dim,
            Conn::Secure => th.secure,
            Conn::Insecure => th.warning(),
            Conn::Exception | Conn::BadCert => th.danger(),
        }
    }

    /// Título e explicação do painel do site.
    pub fn describe(self) -> (&'static str, &'static str) {
        match self {
            Conn::Internal | Conn::Loading => (
                "Carregando",
                "A segurança da conexão aparece quando a página chegar.",
            ),
            Conn::Secure => (
                "Conexão segura",
                "As informações enviadas são criptografadas.",
            ),
            Conn::Insecure => (
                "Conexão não segura",
                "Não envie senhas ou cartões: o que você digita pode ser lido no caminho.",
            ),
            Conn::Exception => (
                "Certificado não confiável",
                "Você abriu uma exceção para este site até fechar o Rush.",
            ),
            Conn::BadCert => (
                "Certificado não confiável",
                "O site não provou que é quem diz ser.",
            ),
            Conn::Failed => (
                "Página não carregada",
                "Sem conexão com o site, não há segurança a conferir.",
            ),
        }
    }
}

impl App {
    /// A conexão da página que a aba mostra.
    pub(super) fn connection(&self, t: &rush_core::Tab<TabContent>) -> Conn {
        let url = t.url();
        let host = super::panels::bare_host(url);
        conn(
            url,
            t.loading && t.history.leaving(),
            t.content.as_ref().and_then(|c| c.failed),
            rush_net::certs::trusted(&host),
            rush_net::certs::is_allowed_invalid(&host),
        )
    }
}

/// Quebra `text` em linhas de até `w`; a última ganha reticências.
pub(super) fn wrap(text: &str, w: f32, lines: usize, measure: &dyn Fn(&str) -> f32) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let full = out.len() == lines;
        match out.last_mut() {
            Some(l) if measure(&format!("{l} {word}")) <= w => {
                l.push(' ');
                l.push_str(word);
            }
            Some(l) if full => {
                l.push('…');
                break;
            }
            _ => out.push(word.to_string()),
        }
    }
    out
}

impl SitePanel {
    /// Cor, ícone, título e explicação do quadro de segurança.
    pub fn verdict(&self, th: &Theme) -> (Color, Icon, &str, String) {
        if let Some(w) = &self.suspect {
            return (th.danger(), Icon::Warning, "Endereço suspeito", w.short());
        }
        let (title, detail) = self.conn.describe();
        let icon = match self.conn {
            Conn::Insecure => Icon::LockOpen,
            c => c.icon().unwrap_or(Icon::Globe),
        };
        (self.conn.color(th), icon, title, detail.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "https://a.test/";

    #[test]
    fn the_lock_is_only_for_a_page_that_arrived_safely() {
        assert_eq!(conn(S, false, None, Some(true), false), Conn::Secure);
        // Do cache em disco: a conexão não chegou a ser aberta.
        assert_eq!(conn(S, false, None, None, false), Conn::Secure);
        for (failed, trusted, exception) in [
            (Some(Failure::Cert), Some(false), false),
            (Some(Failure::Cert), None, false),
            (Some(Failure::Net), Some(true), false),
            (None, Some(false), true),
            (None, Some(false), false),
        ] {
            let c = conn(S, false, failed, trusted, exception);
            assert_ne!(c.icon(), Some(Icon::Lock), "{failed:?} {trusted:?}");
        }
        assert_ne!(conn(S, true, None, Some(true), false), Conn::Secure);
        let http = conn("http://a.test/", false, None, None, false);
        assert_eq!(http, Conn::Insecure);
        assert_eq!(conn("about:home", false, None, None, false).icon(), None);
    }

    #[test]
    fn a_missing_page_is_not_a_connection_problem() {
        assert_eq!(
            conn(S, false, Some(Failure::Http), Some(true), false),
            Conn::Secure
        );
        let page = |status| {
            Ok(rush_engine::Resource {
                url: S.into(),
                status,
                content_type: String::new(),
                body: b"x".to_vec(),
            })
        };
        assert_eq!(failure(&page(200)), None);
        assert_eq!(failure(&page(404)), Some(Failure::Http));
        assert_eq!(failure(&Err("HTTP 500".into())), Some(Failure::Http));
        assert_eq!(
            failure(&Err("DNS: a.test: não é conhecido".into())),
            Some(Failure::Net)
        );
    }

    #[test]
    fn long_warnings_wrap_instead_of_being_cut() {
        let w = |s: &str| s.chars().count() as f32;
        let text = Conn::Insecure.describe().1;
        let lines = wrap(text, 45.0, 2, &w);
        assert_eq!(lines.join(" "), text);
        assert_eq!(
            wrap("um dois três quatro", 8.0, 2, &w),
            ["um dois", "três…"]
        );
    }
}
