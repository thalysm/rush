//! Reconhecer, preencher e notar logins e endereços em formulários reais.

use std::sync::Arc;

use rush_dom::{Document, NodeId};
use rush_engine::{Page, Resource, ResourceLoader};
use rush_ipc::fill::{FieldInfo, FieldKind as K, FillCmd, Hidden};
use rush_webapi::{Modifiers, NavRequest, Options, Polled, WebRuntime};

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

/// Visível: tudo que não tem a classe `oculto` (nele ou acima).
fn see(d: &Document, id: NodeId) -> Option<[f32; 4]> {
    let mut cur = Some(id);
    while let Some(n) = cur {
        if d.element(n)
            .and_then(|e| e.attr("class"))
            .is_some_and(|c| c.contains("oculto"))
        {
            return None;
        }
        cur = d.parent(n);
    }
    Some([10.0, 20.0, 200.0, 30.0])
}

impl T {
    fn new(html: &str) -> T {
        let net = Arc::new(NoNet);
        let mut page = Page::from_html("https://site.test/entrar", html, net.as_ref());
        let web = WebRuntime::new(&mut page, net, Options::default());
        let mut t = T { page, web };
        // Atalhos por `id` (o Rush ainda não tem o acesso nomeado).
        t.js(
            "for (const id of ['u','p','a','b','c','f','app']) Object.defineProperty(window, id,\
              { get: () => document.getElementById(id), configurable: true })",
        );
        t
    }

    fn js(&mut self, code: &str) -> String {
        self.web
            .eval(&mut self.page, code)
            .unwrap_or_else(|e| panic!("{e}"))
    }

    fn focus(&mut self, id: &str) -> Option<FieldInfo> {
        self.js(&format!("document.getElementById('{id}').focus()"));
        self.web.autofill_focus(&mut self.page, &see)
    }

    fn fill(&mut self, c: &FillCmd) -> bool {
        self.web.autofill_fill(&mut self.page, c, &see)
    }

    fn login(&mut self, form: u32, user: &str, pass: &str) -> bool {
        self.fill(&FillCmd::Login {
            nav: 1,
            form,
            username: user.into(),
            password: Hidden(pass.into()),
        })
    }

    fn val(&mut self, id: &str) -> String {
        self.js(&format!("document.getElementById('{id}').value"))
    }

    fn poll(&mut self, leaving: bool) -> Polled {
        self.web.autofill_poll(&mut self.page, Some(&see), leaving)
    }

    fn enter(&mut self) {
        self.web
            .key(&mut self.page, "Enter", "Enter", true, Modifiers::default());
    }
}

fn sent(u: &str, p: &str, new: bool) -> Option<(String, Hidden, bool)> {
    Some((u.into(), Hidden(p.into()), new))
}

const LOGIN: &str = "<form id=f action=/entrar method=post>\
  <input id=u name=email type=email><input id=p name=senha type=password>\
  <button>Entrar</button></form>";

#[test]
fn login_form_is_recognized_and_filled_like_typing() {
    let mut t = T::new(LOGIN);
    assert_eq!(t.web.autofill_focus(&mut t.page, &see), None);
    t.js("window.log=[]; for (const id of ['u','p']) for (const k of ['input','change'])\
          document.getElementById(id).addEventListener(k, e => log.push(id+k+e.isTrusted+(e.inputType||'')))");
    let i = t.focus("p").unwrap();
    assert_eq!(i.kind, K::CurrentPassword);
    assert_eq!(i.group, [K::Username, K::CurrentPassword]);
    let i = t.focus("u").unwrap();
    assert_eq!((i.kind, i.empty), (K::Username, true));
    assert_eq!(i.rect, [10.0, 20.0, 200.0, 30.0]);
    assert!(t.login(i.form, "ana@x.test", "s3nha"));
    assert_eq!(
        (t.val("u"), t.val("p")),
        ("ana@x.test".into(), "s3nha".into())
    );
    assert_eq!(
        t.js("log.join()"),
        "uinputtrueinsertReplacementText,uchangetrue,pinputtrueinsertReplacementText,pchangetrue"
    );
}

#[test]
fn hidden_and_locked_fields_get_nothing() {
    let mut t = T::new(
        "<form><input id=u name=user><div class=oculto><input id=p2 type=password></div>\
         <input id=p type=password><input id=e name=email class=oculto>\
         <input id=r type=password readonly></form>",
    );
    let i = t.focus("u").unwrap();
    assert!(t.login(i.form, "ana", "s"));
    assert_eq!(t.val("p2"), "");
    assert_eq!(t.val("e"), "");
    assert_eq!(t.val("r"), "");
    // O campo em foco que a pessoa não vê também não conta.
    assert_eq!(t.focus("p2"), None);
}

#[test]
fn fill_to_a_field_that_does_not_exist_is_ignored() {
    let mut t = T::new(LOGIN);
    assert!(!t.login(9999, "ana", "s"));
    assert!(!t.login(0, "ana", "s"));
    let i = t.focus("u").unwrap();
    t.js("document.getElementById('f').remove()");
    assert!(!t.login(i.form, "ana", "s"));
}

#[test]
fn signup_and_change_password() {
    let mut t = T::new(
        "<form><input id=n name=nome><input id=e type=email><input id=a type=password name=senha>\
         <input id=b type=password name=confirmar><button>Criar conta</button></form>",
    );
    let i = t.focus("a").unwrap();
    assert_eq!(i.kind, K::NewPassword);
    assert_eq!(i.group, [K::Email, K::NewPassword, K::NewPassword]);
    assert!(t.fill(&FillCmd::NewPassword {
        nav: 1,
        form: i.form,
        password: Hidden("G-9x".into())
    }));
    assert_eq!((t.val("a"), t.val("b")), ("G-9x".into(), "G-9x".into()));
    assert_eq!(t.val("e"), "");
    // Troca: atual, nova e confirmação.
    let mut t = T::new(
        "<form><input id=a type=password><input id=b type=password><input id=c type=password></form>",
    );
    assert_eq!(t.focus("a").unwrap().kind, K::CurrentPassword);
    assert_eq!(t.focus("b").unwrap().kind, K::NewPassword);
    let mut t =
        T::new("<form><input id=a type=password autocomplete=new-password maxlength=12></form>");
    let i = t.focus("a").unwrap();
    assert_eq!((i.kind, i.max_len), (K::NewPassword, 12));
}

#[test]
fn cards_and_codes_are_left_alone() {
    let mut t = T::new(
        "<form><input id=a autocomplete=cc-number><input id=b name=cartao><input id=c type=password name=cvv>\
         <input id=d autocomplete=one-time-code><input id=g type=search name=email></form>",
    );
    for id in ["a", "b", "c", "d", "g"] {
        assert_eq!(t.focus(id), None, "{id}");
    }
}

#[test]
fn address_by_attribute_and_by_portuguese_labels() {
    let mut t = T::new(
        "<form><label for=n>Nome completo</label><input id=n><label>CEP <input id=c></label>\
         <span>Rua</span><input id=r><input id=num placeholder='Número'><input id=b name=bairro>\
         <input id=cid name=cidade><select id=uf name=uf><option value=''>-<option>PE<option value=SP>São Paulo</select>\
         <input id=esc class=oculto name=telefone></form>",
    );
    let i = t.focus("c").unwrap();
    assert_eq!(i.kind, K::PostalCode);
    assert_eq!(
        i.group,
        [
            K::Name,
            K::PostalCode,
            K::Line1,
            K::StreetNumber,
            K::District,
            K::City,
            K::State
        ]
    );
    assert!(t.fill(&FillCmd::Address {
        nav: 1,
        form: i.form,
        values: vec![
            (K::Name, "Ana Lima".into()),
            (K::PostalCode, "50000-000".into()),
            (K::Line1, "Rua Um".into()),
            (K::StreetNumber, "7".into()),
            (K::City, "São Paulo".into()),
            (K::State, "sp".into()),
            (K::State, "São Paulo".into()),
            (K::Tel, "8199".into()),
        ],
    }));
    let got: Vec<String> = ["n", "c", "r", "num", "b", "cid", "uf", "esc"]
        .iter()
        .map(|x| t.val(x))
        .collect();
    assert_eq!(
        got,
        [
            "Ana Lima",
            "50000-000",
            "Rua Um",
            "7",
            "",
            "São Paulo",
            "SP",
            ""
        ]
    );
    let mut t = T::new("<form><input id=a autocomplete='shipping address-line1'></form>");
    assert_eq!(t.focus("a").unwrap().kind, K::Line1);
    // Um "nome" sozinho pode ser qualquer coisa.
    let mut t = T::new("<form><input id=a name=nome></form>");
    assert_eq!(t.focus("a"), None);
}

#[test]
fn classic_submit_is_noticed_before_leaving() {
    let mut t = T::new(LOGIN);
    // Endereço inválido num `type=email`: a validação segura o envio.
    t.js("u.value='ana'; p.value='s3'; document.getElementById('p').focus()");
    t.enter();
    assert!(t.web.take_nav_requests().is_empty());
    t.js("u.value='ana@x.com'; p.value='s3'");
    t.js("document.getElementById('p').focus()");
    t.enter();
    let nav = t.web.take_nav_requests();
    assert!(
        matches!(&nav[..], [NavRequest::Post { body, .. }] if body == b"email=ana%40x.com&senha=s3"),
        "{nav:?}"
    );
    assert_eq!(t.poll(true).submitted, sent("ana@x.com", "s3", false));
    // Uma vez só.
    assert_eq!(t.poll(true).submitted, None);
}

#[test]
fn fetch_login_is_noticed_when_the_form_goes_away() {
    let mut t = T::new(
        "<div id=app><input id=u placeholder=Usuário><input id=p type=password>\
         <div role=button id=go>Entrar</div></div>",
    );
    t.js("u.value='ana'; p.value='s3'; p.focus()");
    t.enter();
    let r = t.poll(false);
    assert_eq!((r.submitted, r.login_form), (None, true));
    // Deu errado: a página limpa o campo e continua mostrando.
    t.js("p.value=''");
    assert_eq!(t.poll(false).submitted, None);
    t.js("p.value='certa'");
    t.enter();
    t.js("app.innerHTML='<h1>Oi, Ana</h1>'");
    let r = t.poll(false);
    assert_eq!(r.submitted, sent("ana", "certa", false));
    assert!(!r.login_form);
}

#[test]
fn canceled_submit_waits_for_the_outcome() {
    let mut t = T::new(LOGIN);
    t.js("f.addEventListener('submit', e => { e.preventDefault(); p.type='text' }); u.value='ana'; p.value='s3'; p.focus()");
    t.enter();
    assert!(t.web.take_nav_requests().is_empty());
    // "Mostrar senha" não engana: o campo ainda está lá.
    let r = t.poll(false);
    assert_eq!((r.submitted, r.login_form), (None, true));
    t.js("f.className='oculto'");
    assert_eq!(t.poll(false).submitted, sent("ana", "s3", false));
}

#[test]
fn change_password_reports_the_new_one() {
    let mut t = T::new(
        "<form action=/x><input type=text name=user value=ana autocomplete=username class=oculto>\
         <input id=a type=password autocomplete=current-password value=velha>\
         <input id=b type=password autocomplete=new-password value=nova>\
         <input id=c type=password autocomplete=new-password value=nova></form>",
    );
    t.js("c.focus()");
    t.enter();
    assert_eq!(t.poll(true).submitted, sent("ana", "nova", true));
}

#[test]
fn two_step_login_remembers_the_user() {
    let mut t = T::new("<div id=app><form><input id=u type=email autocomplete=username value=ana@x.test></form></div>");
    t.js("const w=document.forms[0]; w.addEventListener('submit', e => { e.preventDefault(); app.innerHTML='<form action=/s><input id=p type=password></form>' }); u.focus()");
    t.enter();
    assert_eq!(t.poll(false).submitted, None);
    t.js("p.value='s3'; p.focus()");
    t.enter();
    assert_eq!(t.poll(true).submitted, sent("ana@x.test", "s3", false));
}

#[test]
fn oversized_values_are_not_reported() {
    let mut t = T::new(LOGIN);
    t.js("u.value='ana'; p.value='x'.repeat(5000); p.focus()");
    t.enter();
    assert_eq!(t.poll(true).submitted, None);
}

#[test]
fn enter_on_a_button_reaches_the_page_as_a_click() {
    let mut t = T::new("<button type=button id=b>Salvar</button><input id=c type=checkbox>");
    t.js("window.n = 0; b.onclick = () => n++; c.onclick = e => e.preventDefault(); b.focus()");
    t.enter();
    assert_eq!(t.js("String(n)"), "1");
    t.js("c.focus()");
    t.web
        .key(&mut t.page, " ", "Space", true, Modifiers::default());
    assert_eq!(t.js("String(c.checked)"), "false");
}
