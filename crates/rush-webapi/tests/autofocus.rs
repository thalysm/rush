//! `autofocus`: vale uma vez, e nunca por cima do que a pessoa já fez.

use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_ipc::frames::{Allowed, FrameContext};
use rush_webapi::frames::FrameSelf;
use rush_webapi::{Button, Modifiers, Options, WebRuntime};

struct NoNet;
impl ResourceLoader for NoNet {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }
    fn resolve(&self, _: &str, _: &str) -> Option<String> {
        None
    }
}

struct T(Page, WebRuntime);

impl T {
    fn open(url: &str, html: &str, frame: FrameSelf) -> T {
        let mut page = Page::from_html(url, html, &NoNet);
        let opts = Options {
            frame: Some(frame),
            ..Options::default()
        };
        let web = WebRuntime::new(&mut page, Arc::new(NoNet), opts);
        T(page, web)
    }

    fn new(html: &str) -> T {
        T::open("https://a.test/", html, FrameSelf::root())
    }

    /// Um quadro da página, e o `id` de quem ficou com o foco.
    fn frame(&mut self) -> String {
        self.1.run_tasks(&mut self.0, Duration::from_millis(100));
        self.1.flush_autofocus(&mut self.0);
        self.js("document.activeElement.id")
    }

    fn js(&mut self, code: &str) -> String {
        let r = self.1.eval(&mut self.0, code);
        r.unwrap_or_else(|e| panic!("{e}"))
    }
}

#[test]
fn the_first_field_that_can_take_it_gets_the_focus_once() {
    let mut t = T::new(
        "<body><input id=a><input id=b autofocus disabled><div hidden><input id=c autofocus></div>\
         <input id=d autofocus><input id=e autofocus>\
         <script>var n = ''; addEventListener('focusin', e => n += e.target.id)</script>",
    );
    assert_eq!(t.frame(), "d");
    assert_eq!(t.js("n"), "d");
    t.js("document.activeElement.blur();\
          document.body.insertAdjacentHTML('beforeend', '<input id=f autofocus>')");
    assert_eq!(t.frame(), "", "uma vez por documento");
}

#[test]
fn a_field_created_by_a_script_counts() {
    let mut t = T::new("<body><p>oi</p>");
    assert_eq!(t.frame(), "");
    t.js("document.body.innerHTML = '<input id=a autofocus>'");
    assert_eq!(t.frame(), "a");
}

#[test]
fn it_does_not_take_what_the_person_or_the_page_chose() {
    const HTML: &str = "<body><input id=a><input id=b autofocus>";
    let mut t = T::new(HTML);
    t.js("document.getElementById('a').focus()");
    assert_eq!(t.frame(), "a");

    let mut t = T::new(HTML);
    let m = Modifiers::default();
    t.1.mouse_down(&mut t.0, 300.0, 300.0, Button::Left, m);
    assert_eq!(t.frame(), "", "a pessoa clicou na página");

    let mut t = T::new(HTML);
    t.1.key(&mut t.0, "PageDown", "PageDown", true, m);
    assert_eq!(t.frame(), "", "a pessoa já está lendo");

    let html = format!("{HTML}<p id=x>");
    let mut t = T::open("https://a.test/#x", &html, FrameSelf::root());
    assert_eq!(t.frame(), "", "o endereço aponta outro lugar");
}

#[test]
fn a_frame_from_another_site_does_not_pull_the_keyboard() {
    let inner = |opaque_origin, outer: &[&str]| FrameSelf {
        ctx: FrameContext {
            id: 5,
            name: String::new(),
            allowed: Allowed::ALL,
            opaque_origin,
            ancestors: outer.iter().map(|a| a.to_string()).collect(),
            referrer: String::new(),
        },
        tree: Vec::new(),
    };
    for (frame, got) in [
        (inner(false, &["https://a.test"]), "b"),
        (inner(false, &["https://site.test"]), ""),
        (inner(false, &["https://a.test", "https://site.test"]), ""),
        (inner(true, &["https://a.test"]), ""),
    ] {
        let mut t = T::open("https://a.test/", "<body><input id=b autofocus>", frame);
        assert_eq!(t.frame(), got);
    }
}
