//! Agente das ferramentas de desenvolvedor no runtime da página: console
//! guardado antes de o painel abrir, objetos expansíveis, avaliação com
//! `$0`, edição do DOM e isolamento (a página não alcança o agente).

use std::sync::Arc;
use std::time::Duration;

use rush_dom::NodeId;
use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};

struct Nada;

impl ResourceLoader for Nada {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

fn page_with(html: &str) -> (Page, WebRuntime) {
    let loader = Arc::new(Nada);
    let mut page = Page::from_html("https://exemplo.test/", html, loader.as_ref());
    let web = WebRuntime::new(&mut page, loader, Options::default());
    (page, web)
}

fn settle(page: &mut Page, web: &mut WebRuntime) {
    for _ in 0..20 {
        web.run_tasks(page, Duration::from_millis(200));
        web.run_timers(page);
        if web.is_quiet() {
            break;
        }
    }
}

fn find(page: &Page, id: &str) -> NodeId {
    page.doc
        .descendants(NodeId::ROOT)
        .find(|&n| {
            page.doc
                .element(n)
                .is_some_and(|e| e.attr("id") == Some(id))
        })
        .expect("elemento")
}

#[test]
fn console_is_kept_before_the_panel_opens() {
    let (mut page, mut web) = page_with(
        "<body><script>
            console.log('olá', 42, {a: 1, b: [1, 2]});
            console.warn('cuidado');
            setTimeout(function () { throw new TypeError('quebrou'); }, 0);
            Promise.resolve().then(function () { throw new Error('rejeitada'); });
         </script></body>",
    );
    settle(&mut page, &mut web);
    let all = web.devtools_messages(&mut page, 0);
    assert!(all.contains("\"text\":\"olá 42"), "{all}");
    assert!(all.contains("\"level\":\"warn\""), "{all}");
    assert!(all.contains("Uncaught TypeError: quebrou"), "{all}");
    assert!(all.contains("\"kind\":\"rejection\""), "{all}");
    // O objeto vem com número e pré-visualização das propriedades.
    assert!(all.contains("\"cn\":\"Object\""), "{all}");
    assert!(all.contains("\"n\":\"a\""), "{all}");
    // Expandir: propriedades sob demanda.
    let id: u32 = all
        .split("\"id\":")
        .nth(1)
        .and_then(|s| s.split([',', '}']).next())
        .and_then(|s| s.parse().ok())
        .expect("número do objeto");
    let props = web.devtools_props(&mut page, id).expect("props");
    assert!(props.contains("\"n\":\"b\""), "{props}");
    assert!(props.contains("Array(2)"), "{props}");
    assert!(props.contains("[[Prototype]]"), "{props}");
}

#[test]
fn new_messages_become_events_only_when_attached() {
    let (mut page, mut web) = page_with("<body><script>console.log('antes')</script></body>");
    settle(&mut page, &mut web);
    assert!(web.devtools_take_new(&mut page).is_none());
    web.devtools_attach(&mut page, true);
    assert!(web.devtools_take_new(&mut page).is_none());
    web.eval(&mut page, "console.info('depois')").unwrap();
    let ev = web.devtools_take_new(&mut page).expect("evento");
    assert!(ev.contains("depois") && !ev.contains("antes"), "{ev}");
    web.devtools_clear(&mut page);
    assert_eq!(web.devtools_messages(&mut page, 0), "[]");
}

#[test]
fn eval_has_dollar_zero_and_does_not_leak_helpers() {
    let (mut page, mut web) = page_with("<body><p id=alvo class='a b'>oi</p></body>");
    settle(&mut page, &mut web);
    let p = find(&page, "alvo");
    let r = web.devtools_eval(&mut page, "$0.textContent + '!'", Some(p));
    assert!(r.contains("\"d\":\"oi!\""), "{r}");
    let r = web.devtools_eval(&mut page, "$0", Some(p));
    assert!(
        r.contains("\"st\":\"node\"") && r.contains("p#alvo.a.b"),
        "{r}"
    );
    let r = web.devtools_eval(&mut page, "$$('p').length", None);
    assert!(r.contains("\"d\":\"1\""), "{r}");
    // Depois da avaliação, nada fica no global.
    let r = web.devtools_eval(&mut page, "typeof $0 + typeof $$", None);
    assert!(
        r.contains("undefinedundefined") || r.contains("objectfunction"),
        "{r}"
    );
    assert_eq!(web.eval(&mut page, "typeof $$").unwrap(), "undefined");
    assert_eq!(web.eval(&mut page, "typeof $0").unwrap(), "undefined");
    // Objeto literal, erro com texto.
    let r = web.devtools_eval(&mut page, "{x: 1}", None);
    assert!(r.contains("\"cn\":\"Object\""), "{r}");
    let r = web.devtools_eval(&mut page, "nao_existe.y", None);
    assert!(
        r.contains("\"exception\"") && r.contains("ReferenceError"),
        "{r}"
    );
    // Autocompletar.
    let c = web.devtools_complete(&mut page, "document");
    assert!(c.contains("\"querySelector\""), "{c}");
    // A página não alcança nada do agente.
    let leak = web
        .eval(
            &mut page,
            "Object.getOwnPropertyNames(window).filter(function(n){return /devtools/i.test(n)}).join(',')",
        )
        .unwrap();
    assert_eq!(leak, "");
}

#[test]
fn dom_edits_go_through_the_js_paths() {
    let (mut page, mut web) = page_with(
        "<body><div id=d title=t>texto</div><script>
            window.vistos = 0;
            new MutationObserver(function (l) { window.vistos += l.length; })
                .observe(document.body, {subtree: true, attributes: true, childList: true, characterData: true});
         </script></body>",
    );
    settle(&mut page, &mut web);
    let d = find(&page, "d");
    web.devtools_set_attr(&mut page, d, "title", Some("novo"));
    web.devtools_set_attr(&mut page, d, "data-x", Some("1"));
    settle(&mut page, &mut web);
    assert_eq!(
        web.eval(&mut page, "document.getElementById('d').title")
            .unwrap(),
        "novo"
    );
    web.devtools_set_attr(&mut page, d, "title", None);
    web.devtools_set_text(&mut page, d, "outro");
    settle(&mut page, &mut web);
    assert_eq!(
        web.eval(&mut page, "document.getElementById('d').textContent")
            .unwrap(),
        "outro"
    );
    web.devtools_remove(&mut page, d);
    settle(&mut page, &mut web);
    assert_eq!(
        web.eval(&mut page, "String(document.getElementById('d'))")
            .unwrap(),
        "null"
    );
    let seen: f64 = web.eval(&mut page, "vistos").unwrap().parse().unwrap();
    assert!(seen >= 4.0, "observador viu {seen}");
}

/// O depurador para no script da página, mostra pilha e escopos com valores
/// descritos, avalia no quadro e segue.
#[test]
fn debugger_pauses_page_scripts_and_describes_scopes() {
    use rush_webapi::debugger::{DebugConfig, Resume};
    use std::cell::RefCell;
    use std::rc::Rc;

    let (mut page, mut web) = page_with(
        "<p id=a>x</p><script>\nfunction f(n) {\n  var lista = [n, 2];\n  return lista.length;\n}\nwindow.r = f(5);\n</script>",
    );
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    let l = log.clone();
    web.keep_sources(true);
    web.set_debug(
        &DebugConfig {
            on: true,
            breakpoints: vec![("https://exemplo.test/#inline-1".into(), 4, "n > 4".into())],
            pause_on: "never".into(),
        },
        Rc::new(move |p| {
            let mut l = l.borrow_mut();
            l.push(p.json());
            l.push(p.scopes(0));
            l.push(p.eval(
                0,
                "lista.push(9), document.getElementById('a').textContent + n",
            ));
            l.push(p.eval(0, "naoexiste"));
            Resume::Run
        }),
    );
    settle(&mut page, &mut web);
    let l = log.borrow();
    assert_eq!(l.len(), 4, "{l:?}");
    assert!(l[0].contains("\"reason\":\"breakpoint\""), "{}", l[0]);
    assert!(
        l[0].contains("\"fn\":\"f\"") && l[0].contains("\"line\":4"),
        "{}",
        l[0]
    );
    assert!(
        l[0].contains("\"fn\":null") && l[0].contains("\"line\":6"),
        "{}",
        l[0]
    );
    assert!(
        l[1].contains("\"kind\":\"local\"") && l[1].contains("Array(2)"),
        "{}",
        l[1]
    );
    assert!(l[2].contains("\"d\":\"x5\""), "{}", l[2]);
    assert!(
        l[3].contains("exception") && l[3].contains("ReferenceError"),
        "{}",
        l[3]
    );
    let r = web.devtools_eval(&mut page, "r", None);
    assert!(r.contains("\"d\":\"3\""), "{r}");
    let s = web.debug_scripts();
    assert!(
        s.contains("#inline-1") && s.contains("\"debug\":true"),
        "{s}"
    );
}
