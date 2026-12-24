//! O cartão "Entrar em…" de um 401 ou 407 (ver `crate::login`).
//!
//! O nome no título é o de quem vai receber a senha, tirado do endereço que
//! respondeu. O `realm`, que é texto do servidor, não aparece.

use std::sync::mpsc::Sender;

use rush_net::{Challenge, LoginAsk};

use super::sheet::{tail, Input, Sheet};
use super::*;
use crate::login::Wanted;

/// Nome do site no título, em caracteres.
const MAX_PLACE: usize = 60;

/// Um pedido de login à espera na aba.
pub(super) struct Login {
    /// Navegação que ele segura; `None`: um recurso da página à vista.
    pub nav: Option<u64>,
    pub sheet: Sheet,
    reply: Sender<(String, String)>,
}

fn card(ask: &LoginAsk, retry: bool) -> Sheet {
    let place = ask.place.split_once("://").map_or(&*ask.place, |(_, h)| h);
    let place = tail(place, MAX_PLACE);
    let (title, who) = if ask.proxy {
        (format!("Entrar no proxy {place}"), "O proxy da sua rede")
    } else {
        (format!("Entrar em {place}"), "Este site")
    };
    let text = if retry {
        "O nome ou a senha não foram aceitos. Tente de novo.".into()
    } else {
        format!("{who} pede um nome e uma senha.")
    };
    let mut s = Sheet::new(title, text, "Entrar", Some("Cancelar"));
    s.icon = Icon::Key;
    s.note = (!ask.secure).then(|| {
        "A conexão não é cifrada: quem estiver na mesma rede pode ler a senha.".to_string()
    });
    s.ask(Input::new("Nome", "", false));
    s.ask(Input::new("Senha", "", true));
    s
}

impl App {
    /// `nav`: a navegação que o servidor respondeu com o desafio (`None`: um
    /// recurso da página). Largar `w` é responder que não.
    pub(super) fn on_login(&mut self, id: TabId, nav: Option<u64>, w: Wanted) {
        let active = self.is_active(id);
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if nav.is_some_and(|n| n != tab.nav_seq) {
            return;
        }
        if let Challenge::Other(schemes) = &w.ask.challenge {
            let body = format!("O servidor só aceita {schemes}.");
            let title = "O Rush ainda não faz este tipo de login".into();
            self.push_toast(title, body, Some(id), true);
            return;
        }
        let Some(c) = tab.content.as_mut() else {
            return;
        };
        // A página está de saída: o que ela pede já não importa.
        if nav.is_none() && c.dialogs.login.as_ref().is_some_and(|l| l.nav.is_some()) {
            return;
        }
        c.dialogs.login = Some(Login {
            nav,
            sheet: card(&w.ask, w.retry),
            reply: w.reply,
        });
        if active {
            self.sheet_opened();
        } else {
            self.push_toast("Um site pede login".into(), w.ask.place, Some(id), false);
        }
    }

    /// A resposta da pessoa. Cancelar mostra o que o servidor mandou.
    pub(super) fn answer_login(&mut self, l: Login, ok: bool) {
        if ok {
            let mut typed = l.sheet.inputs.into_iter().map(|i| i.field.text);
            let user = typed.next().unwrap_or_default();
            let _ = l.reply.send((user, typed.next().unwrap_or_default()));
        }
        self.redraw();
    }

    /// Outro site pede login no lugar da página: ela não aparece atrás do
    /// cartão, como se fosse dela.
    pub(super) fn page_covered(&self) -> bool {
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        tab.and_then(|t| t.content.as_ref())
            .and_then(|c| c.dialogs.login.as_ref())
            .is_some_and(|l| l.nav.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(place: &str, proxy: bool, secure: bool) -> LoginAsk {
        LoginAsk {
            place: place.into(),
            proxy,
            secure,
            challenge: Challenge::Basic("Digite a senha do seu banco".into()),
        }
    }

    #[test]
    fn the_card_names_who_gets_the_password() {
        let c = card(&ask("https://exemplo.com:8443", false, true), false);
        assert_eq!(c.title, "Entrar em exemplo.com:8443");
        assert_eq!(c.note, None);
        assert_eq!(c.inputs.len(), 2);
        assert!(!c.text.contains("banco"), "texto do servidor não entra");
        let c = card(&ask("http://exemplo.com", false, false), true);
        assert!(c.note.unwrap().contains("não é cifrada"));
        assert!(c.text.contains("não foram aceitos"));
        let c = card(&ask("10.0.0.1:3128", true, false), false);
        assert_eq!(c.title, "Entrar no proxy 10.0.0.1:3128");
        assert!(c.note.is_some());
    }
}
