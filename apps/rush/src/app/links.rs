//! O cartão "Abrir em outro programa?" dos links de fora do navegador (ver
//! `crate::external`).

use super::sheet::{clean, tail, Sheet};
use super::*;
use crate::external::{self, Link, System, Verdict};

/// Nome de site no texto, em caracteres.
const MAX_SITE: usize = 60;
/// Trecho do endereço mostrado, em caracteres.
const MAX_SHOWN: usize = 160;

/// Um pedido à espera na aba.
pub(super) struct Outside {
    pub sheet: Sheet,
    link: Link,
    /// Há programa para abrir; senão, o botão copia.
    program: bool,
}

/// `origin`: a do documento que pediu, travada pelo navegador.
fn card(link: &Link, program: Option<&str>, origin: Option<&str>, frame: bool) -> Sheet {
    let site = origin
        .and_then(|o| o.strip_prefix("https://").or(o.strip_prefix("http://")))
        .map(|h| tail(h, MAX_SITE));
    let who = match (site, frame) {
        (Some(h), false) => h,
        (Some(h), true) => format!("Um quadro de {h}, dentro desta página,"),
        (None, false) => "Esta página".into(),
        (None, true) => "Um quadro sem endereço, dentro desta página,".into(),
    };
    let mut shown: String = link.url.chars().take(MAX_SHOWN).collect();
    if shown.len() < link.url.len() {
        shown.push('…');
    }
    let mut s = match program {
        Some(p) => {
            let p: String = clean(p).replace('\n', " ").chars().take(60).collect();
            let text = format!("{who} quer abrir este link fora do Rush:\n{shown}");
            Sheet::new(format!("Abrir com {p}?"), text, "Abrir", Some("Cancelar"))
        }
        None => {
            let text = format!(
                "{who} quer abrir um link do tipo “{}:”, e nenhum programa deste computador abre:\n{shown}",
                link.scheme
            );
            let title = "Nenhum programa abre este link".into();
            Sheet::new(title, text, "Copiar link", Some("Fechar"))
        }
    };
    s.icon = Icon::NewWindow;
    // Um Enter que a pessoa já ia apertar não abre nada.
    s.focus = super::sheet::Stop::Cancel;
    s
}

/// O gesto feito em `when` autoriza um pedido? Cada um vale por uma vez só:
/// cancelar o cartão não traz outro atrás.
fn counts(when: Option<Instant>, used: Option<Instant>) -> bool {
    when.is_some_and(|t| t.elapsed() <= crate::policy::TRANSIENT) && when != used
}

impl App {
    /// Uma página (ou quadro, `hid`) quer abrir um link que não é do
    /// navegador. `true`: era um, e já foi tratado.
    pub(super) fn on_outside(&mut self, id: TabId, hid: u64, url: &str) -> bool {
        if external::parse(url).is_none() {
            return false;
        }
        let when = crate::policy::last_gesture(hid);
        let root = self.host_of_tab(id).is_some_and(|h| h.id == hid);
        let origin = self.host_in_tab(id, hid).and_then(|h| h.origin());
        let active = self.is_active(id);
        let Some(d) = self.dialogs_mut(id) else {
            return true;
        };
        let gesture = active && d.outside.is_none() && counts(when, d.outside_used);
        let (link, program) = match external::weigh(url, gesture, &external::Windows) {
            Verdict::Ignore => return true,
            Verdict::NoProgram(l) => (l, None),
            Verdict::Ask(l, p) => (l, Some(p)),
        };
        d.outside_used = when;
        d.outside = Some(Outside {
            sheet: card(&link, program.as_deref(), origin.as_deref(), !root),
            link,
            program: program.is_some(),
        });
        self.sheet_opened();
        true
    }

    pub(super) fn answer_outside(&mut self, o: Outside, ok: bool) {
        if ok && !o.program {
            rush_sys::clipboard_set(&o.link.url);
        } else if ok {
            // Um programa pode demorar a abrir: a janela não espera.
            let _ = std::thread::Builder::new()
                .name("rush-open-link".into())
                .spawn(move || {
                    if let Err(e) = external::Windows.open(&o.link) {
                        eprintln!("rush: link {}: não abriu: {e}", o.link.scheme);
                    }
                });
        }
        self.redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_gesture_is_worth_one_card() {
        let now = Some(Instant::now());
        assert!(!counts(None, None), "um script sozinho não pergunta");
        assert!(counts(now, None));
        assert!(!counts(now, now), "nem duas vezes pelo mesmo clique");
        let old = Instant::now().checked_sub(crate::policy::TRANSIENT * 2);
        assert!(!counts(old, None) || old.is_none());
        assert!(counts(now, old));
    }

    #[test]
    fn the_card_says_who_asks_and_what_opens() {
        let l = external::parse("mailto:ana@x.test").unwrap();
        let s = card(&l, Some("Correio"), Some("https://loja.test"), false);
        assert_eq!(s.title, "Abrir com Correio?");
        assert!(s.text.starts_with("loja.test quer abrir"), "{}", s.text);
        assert!(s.text.ends_with("mailto:ana@x.test"));
        assert!(s.focus == super::super::sheet::Stop::Cancel);
        let s = card(&l, Some("Correio"), Some("https://anuncio.test"), true);
        assert!(s.text.starts_with("Um quadro de anuncio.test,"));
        let s = card(&l, None, None, false);
        assert_eq!(s.ok, "Copiar link");
        assert!(s.text.starts_with("Esta página"));
        // Um endereço enorme não empurra os botões para fora.
        let l = external::parse(&format!("tel:{}", "9".repeat(2000))).unwrap();
        let s = card(&l, Some("x"), None, false);
        assert!(s.text.ends_with('…') && s.text.len() < 300);
    }
}
