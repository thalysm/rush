//! Login HTTP (`Basic`): quem busca pergunta à pessoa, pela janela, e tenta
//! de novo com a resposta. O nome e a senha ficam em `rush-net`, só na
//! memória e só para quem pediu.

use std::sync::mpsc::{channel, Sender};

use rush_net::{Challenge, LoginAsk};

use crate::host::{self, NavFetch};
use crate::internal::AppLoader;

/// Uma busca parada à espera do nome e da senha. Largar `reply` é cancelar:
/// a busca segue com a resposta que o servidor já deu.
pub struct Wanted {
    pub ask: LoginAsk,
    /// O que a pessoa acabou de dar não serviu.
    pub retry: bool,
    pub reply: Sender<(String, String)>,
}

/// Pergunta com `show` e espera. `true`: a pessoa respondeu; tente de novo.
pub fn ask(
    loader: &AppLoader,
    url: &str,
    ask: LoginAsk,
    retry: bool,
    show: impl FnOnce(Wanted),
) -> bool {
    let (reply, answer) = channel();
    show(Wanted {
        ask: ask.clone(),
        retry,
        reply,
    });
    let Ok((user, password)) = answer.recv() else {
        return false;
    };
    loader.net.set_login(url, &ask, &user, &password);
    true
}

/// Busca o documento de uma aba, pedindo login quantas vezes for preciso.
/// `form`: corpo de um `POST`, com o endereço e a origem de quem enviou.
/// `fresh`: nada do que está guardado serve.
/// `on_download`: ver [`host::fetch_document_or_download`].
pub fn fetch_page(
    loader: &AppLoader,
    url: &str,
    form: Option<(rush_ipc::PostBody, (String, Option<String>))>,
    fresh: bool,
    show: impl Fn(Wanted),
    on_download: &mut dyn FnMut(NavFetch),
) -> Result<NavFetch, String> {
    let mut at = url.to_string();
    let mut form = form;
    let mut last = None;
    loop {
        let r = match &form {
            Some((body, from)) => {
                host::fetch_form(loader, &at, body.clone(), from.clone(), on_download)
            }
            None => host::fetch_document_or_download(loader, &at, fresh, on_download),
        };
        let (from, wanted) = match &r {
            Ok(n) if !n.attachment => {
                let r = &n.resource;
                (
                    r.url.clone(),
                    loader.net.login_wanted(&r.url, r.status, &n.headers),
                )
            }
            Ok(_) => return r,
            Err(e) => (at.clone(), loader.net.login_wanted_by_tunnel(&at, e)),
        };
        let Some(wanted) = wanted else {
            return r;
        };
        let retry = last.as_ref() == Some(&wanted);
        if !ask(loader, &from, wanted.clone(), retry, &show) {
            return r.map_err(|_| match &wanted.challenge {
                Challenge::Basic(_) => format!("o proxy {} pede nome e senha", wanted.place),
                Challenge::Other(s) => format!(
                    "o proxy {} pede um login que o Rush ainda não faz ({s})",
                    wanted.place
                ),
            });
        }
        last = Some(wanted);
        // Depois de redirecionar já não é o formulário que se pede.
        if from != at {
            at = from;
            form = None;
        }
    }
}
