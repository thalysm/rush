//! Voltar a uma página devolve o que estava preenchido.

use std::sync::Arc;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_ipc::FormState;
use rush_webapi::{Options, WebRuntime};

struct NoNet;
impl ResourceLoader for NoNet {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }
    fn resolve(&self, _: &str, _: &str) -> Option<String> {
        None
    }
}

struct T {
    page: Page,
    web: WebRuntime,
}

impl T {
    fn new(html: &str) -> T {
        let net = Arc::new(NoNet);
        let mut page = Page::from_html("https://site.test/", html, net.as_ref());
        let web = WebRuntime::new(&mut page, net, Options::default());
        T { page, web }
    }

    fn js(&mut self, code: &str) -> String {
        let r = self.web.eval(&mut self.page, code);
        r.unwrap_or_else(|e| panic!("{e}"))
    }

    fn state(&mut self) -> FormState {
        self.web.form_state(&mut self.page)
    }
}

const FORM: &str = "<form>\
  <input name=nome value=Ana><input name=nome><input type=password name=senha>\
  <input name=cupom autocomplete=off><input name=cartao autocomplete='section-a cc-number'>\
  <input type=hidden name=token value=1><textarea name=msg>oi</textarea>\
  <input type=checkbox name=ok checked><input type=radio name=cor value=a><input type=radio name=cor value=b>\
  <select name=uf><option>AC<option selected>SP<option>RJ</select></form>\
  <form autocomplete=off><input name=busca></form>";

const FILL: &str = "const q = s => document.querySelectorAll(s);
  q('[name=nome]')[1].value = 'Zé'; q('[name=senha]')[0].value = 'segredo';
  q('[name=cupom]')[0].value = 'X'; q('[name=cartao]')[0].value = '4111';
  q('[name=token]')[0].value = '2'; q('[name=busca]')[0].value = 'y';
  q('textarea')[0].value = 'linha 1\\nlinha 2'; q('[name=ok]')[0].checked = false;
  q('[name=cor]')[1].checked = true; q('select')[0].value = 'RJ'; ''";

const SHOW: &str = "[...document.querySelectorAll('input,textarea,select')].map(e =>
  /checkbox|radio/.test(e.type) ? e.checked : e.value).join('|')";

#[test]
fn what_was_filled_comes_back_but_never_secrets() {
    let mut t = T::new(FORM);
    assert_eq!(t.state(), FormState::default(), "nada mudou ainda");
    t.js(FILL);
    let saved = t.state();
    let all = format!("{saved:?}");
    for secret in ["segredo", "4111", "cupom", "token", "busca"] {
        assert!(!all.contains(secret), "{secret} em {all}");
    }
    let mut t = T::new(FORM);
    let rest = t.web.restore_form(&mut t.page, saved.clone());
    assert_eq!(rest, FormState::default());
    assert_eq!(
        t.js(SHOW),
        "Ana|Zé||||1|linha 1\nlinha 2|false|false|true|RJ|"
    );
    assert_eq!(t.state(), saved, "e pode ser guardado outra vez");
}

#[test]
fn fields_the_page_creates_later_wait_for_it() {
    let saved = FormState(vec![
        ("text|a|0".into(), "um".into()),
        ("text|b|0".into(), "dois".into()),
    ]);
    let mut t = T::new("<input name=a><div></div>");
    let rest = t.web.restore_form(&mut t.page, saved);
    assert_eq!(rest.0.len(), 1);
    t.js("document.querySelector('div').innerHTML = '<input name=b>'; ''");
    let rest = t.web.restore_form(&mut t.page, rest);
    assert!(rest.0.is_empty());
    assert_eq!(t.js(SHOW), "um|dois");
}

/// O que volta não vira atributo: `form.reset()` devolve o do HTML.
#[test]
fn what_comes_back_is_not_the_default() {
    let mut t = T::new(FORM);
    let saved = FormState(vec![("text|nome|0".into(), "Bia".into())]);
    t.web.restore_form(&mut t.page, saved);
    let see = "(i => i.value + i.getAttribute('value'))(document.querySelector('input'))";
    assert_eq!(t.js(see), "BiaAna");
    t.js("document.forms[0].reset(); ''");
    assert_eq!(t.js(see), "AnaAna");
    assert_eq!(t.state(), FormState::default());
}

#[test]
fn a_field_already_filled_is_left_alone() {
    let mut t = T::new("<input name=a>");
    t.js("document.querySelector('input').value = 'novo'; ''");
    let saved = FormState(vec![("text|a|0".into(), "velho".into())]);
    t.web.restore_form(&mut t.page, saved);
    assert_eq!(t.js(SHOW), "novo");
}
