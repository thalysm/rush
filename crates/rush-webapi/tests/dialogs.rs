//! `alert()`, `confirm()`, `prompt()` e `beforeunload` com um embutidor de
//! mentira no lugar do cartão.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_ipc::frames::Allowed;
use rush_webapi::frames::FrameSelf;
use rush_webapi::{DialogKind, Options, WebRuntime};

struct Nothing;

impl ResourceLoader for Nothing {
    fn fetch(&self, _: &str) -> Result<Resource, String> {
        Err("sem rede".into())
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

type Seen = Rc<RefCell<Vec<(DialogKind, String, String)>>>;

/// Página cujos diálogos recebem sempre `answer`.
fn open(html: &str, frame: Option<FrameSelf>, answer: Option<&str>) -> (Page, WebRuntime, Seen) {
    let mut page = Page::from_html("https://exemplo.test/", html, &Nothing);
    let opts = Options {
        frame,
        ..Options::default()
    };
    let mut web = WebRuntime::new(&mut page, Arc::new(Nothing), opts);
    let (seen, answer) = (Seen::default(), answer.map(str::to_string));
    let log = seen.clone();
    web.set_dialogs(Rc::new(move |k, t, d| {
        log.borrow_mut().push((k, t.into(), d.into()));
        answer.clone()
    }));
    for _ in 0..4 {
        web.run_tasks(&mut page, Duration::from_millis(200));
    }
    (page, web, seen)
}

fn eval(page: &mut Page, web: &mut WebRuntime, src: &str) -> String {
    web.eval(page, src).unwrap_or_else(|e| format!("erro: {e}"))
}

const ALL: &str = "JSON.stringify([alert(), alert(undefined), alert('a\\nb'), confirm('Sair?'), \
                   confirm(), prompt('Nome'), prompt('Nome', 'Ana'), prompt()])";

#[test]
fn the_three_answers() {
    let (mut p, mut w, seen) = open("<p>oi", None, Some("Bia"));
    assert_eq!(
        eval(&mut p, &mut w, ALL),
        r#"[null,null,null,true,true,"Bia","Bia","Bia"]"#
    );
    let seen: Vec<_> = seen
        .borrow()
        .iter()
        .map(|(k, t, d)| format!("{k:?}/{t}/{d}"))
        .collect();
    assert_eq!(
        seen,
        [
            "Alert//",
            "Alert/undefined/",
            "Alert/a\nb/",
            "Confirm/Sair?/",
            "Confirm//",
            "Prompt/Nome/",
            "Prompt/Nome/Ana",
            "Prompt//"
        ]
    );
    let (mut p, mut w, _) = open("<p>oi", None, None);
    assert_eq!(
        eval(&mut p, &mut w, ALL),
        "[null,null,null,false,false,null,null,null]"
    );
}

#[test]
fn long_text_is_cut() {
    let (mut p, mut w, seen) = open("<p>oi", None, None);
    eval(
        &mut p,
        &mut w,
        "prompt('\u{1F600}'.repeat(5000), 'y'.repeat(99999))",
    );
    let seen = seen.borrow();
    assert!(seen[0].1.len() <= rush_ipc::MAX_DIALOG_TEXT);
    assert!(seen[0].2.len() <= rush_ipc::MAX_DIALOG_TEXT);
}

#[test]
fn sandbox_without_allow_modals() {
    let mut frame = FrameSelf::root();
    frame.ctx.allowed = Allowed::SCRIPTS;
    let (mut p, mut w, seen) = open("<p>oi", Some(frame), Some("Bia"));
    assert_eq!(
        eval(&mut p, &mut w, ALL),
        "[null,null,null,false,false,null,null,null]"
    );
    assert!(seen.borrow().is_empty());
    // O evento acontece, o aviso não.
    eval(
        &mut p,
        &mut w,
        "onbeforeunload = e => { window.n = 1; return 'x' }",
    );
    assert!(!w.before_unload(&mut p));
    assert_eq!(eval(&mut p, &mut w, "String(window.n)"), "1");
}

#[test]
fn before_unload_blocks_only_when_asked() {
    for (js, guard, block) in [
        ("0", false, false),
        ("onbeforeunload = () => {}", true, false),
        ("onbeforeunload = () => 'texto'", true, true),
        ("onbeforeunload = () => ''", true, true),
        ("onbeforeunload = () => false", true, true),
        (
            "onbeforeunload = () => 'texto'; onbeforeunload = null",
            false,
            false,
        ),
        (
            "addEventListener('beforeunload', e => e.preventDefault())",
            true,
            true,
        ),
        (
            "addEventListener('beforeunload', e => { e.returnValue = 'x' })",
            true,
            true,
        ),
        (
            // Só o retorno de um manipulador `on*` conta.
            "addEventListener('beforeunload', () => 'x')",
            true,
            false,
        ),
        (
            "{ const f = e => e.preventDefault(); addEventListener('beforeunload', f); \
             removeEventListener('beforeunload', f) }",
            false,
            false,
        ),
    ] {
        let (mut p, mut w, _) = open("<p>oi", None, None);
        eval(&mut p, &mut w, js);
        assert_eq!(w.unload_guard(&p), guard, "{js}");
        assert_eq!(w.before_unload(&mut p), block, "{js}");
    }
}

#[test]
fn no_dialogs_nor_new_destinations_while_leaving() {
    let (mut p, mut w, seen) = open("<p>oi", None, Some("Bia"));
    eval(
        &mut p,
        &mut w,
        "onbeforeunload = () => { window.r = [confirm('fica?'), prompt('?')]; \
         location.href = '/outra' }",
    );
    assert!(!w.before_unload(&mut p));
    assert!(seen.borrow().is_empty());
    assert!(w.take_nav_requests().is_empty());
    assert_eq!(eval(&mut p, &mut w, "JSON.stringify(r)"), "[false,null]");
    // Quem ficou na página volta a ter diálogos.
    assert_eq!(eval(&mut p, &mut w, "String(confirm('e agora?'))"), "true");
}

#[test]
fn body_attributes_are_the_window_handlers() {
    let (mut p, mut w, _) = open(
        "<body onload=\"window.quem = this === window; window.tipo = event.type\" \
         onbeforeunload=\"return 'x'\"><p>oi",
        None,
        None,
    );
    assert_eq!(
        eval(
            &mut p,
            &mut w,
            "[quem, tipo, document.body.onload === onload].join()"
        ),
        "true,load,true"
    );
    assert!(w.unload_guard(&p));
    assert!(w.before_unload(&mut p));
    eval(
        &mut p,
        &mut w,
        "document.body.onhashchange = f = () => 1; document.body.onbeforeunload = null",
    );
    assert_eq!(eval(&mut p, &mut w, "String(onhashchange === f)"), "true");
    assert!(!w.before_unload(&mut p));
}
