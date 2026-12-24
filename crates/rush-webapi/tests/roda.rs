//! `wheel` para a página, quem o ouve e os botões laterais do mouse.

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Button, Modifiers, Options, WebRuntime, WheelListening};
use std::sync::Arc;

struct NoNet;

impl ResourceLoader for NoNet {
    fn fetch(&self, _url: &str) -> Result<Resource, String> {
        Err("sem rede".into())
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

struct Tab {
    page: Page,
    web: WebRuntime,
}

const HTML: &str = "<style>body{margin:0} div{width:200px;height:100px}</style>\
    <div id=a><p id=dentro>oi</p></div><div id=b></div>";
/// Dentro de `#a` e dentro de `#b`.
const A: (f32, f32) = (20.0, 20.0);
const B: (f32, f32) = (20.0, 150.0);
const NONE: Modifiers = Modifiers {
    ctrl: false,
    shift: false,
    alt: false,
    meta: false,
};

impl Tab {
    fn new(html: &str) -> Tab {
        let mut page = Page::from_html("https://exemplo.test/", html, &NoNet);
        let opts = Options {
            log: Some(Box::new(|m| eprintln!("{m}"))),
            ..Options::default()
        };
        let web = WebRuntime::new(&mut page, Arc::new(NoNet), opts);
        Tab { page, web }
    }

    fn eval(&mut self, src: &str) -> String {
        self.web
            .eval(&mut self.page, src)
            .unwrap_or_else(|e| panic!("eval `{src}` falhou: {e}"))
    }

    /// Geometria em dia: sem ela não há o que acertar com o ponteiro.
    fn at(&mut self, p: (f32, f32)) -> WheelListening {
        self.eval("document.body.offsetWidth");
        self.web.aim(None);
        let target = self.web.hit_test(&self.page, p.0, p.1);
        self.web.aim(target);
        let level = self.web.wheel_listening(&self.page);
        self.web.aim(None);
        level
    }

    fn wheel(&mut self, p: (f32, f32), d: (f32, f32), mods: Modifiers, cancelable: bool) -> bool {
        self.eval("document.body.offsetWidth");
        self.web.wheel(&mut self.page, p, d, mods, cancelable)
    }
}

#[test]
fn the_page_gets_the_deltas_and_the_keys() {
    let mut t = Tab::new(HTML);
    t.eval(
        "var got = []; a.addEventListener('wheel', e => { got.push([e.type, e.target.id, e.deltaX, \
         e.deltaY, e.deltaMode, e.ctrlKey, e.shiftKey, e.clientX, e.cancelable, e.isTrusted, \
         e.wheelDelta, e instanceof WheelEvent].join()); }); 0",
    );
    let ctrl = Modifiers { ctrl: true, ..NONE };
    assert!(t.wheel(A, (5.0, -100.0), ctrl, true));
    assert_eq!(
        t.eval("got.join('|')"),
        "wheel,dentro,5,-100,0,true,false,20,true,true,120,true"
    );
}

#[test]
fn only_an_active_listener_can_hold_the_scroll() {
    let mut t = Tab::new(HTML);
    assert_eq!(t.at(A), WheelListening::Nobody);
    t.eval("var f = e => e.preventDefault(); a.addEventListener('wheel', f); 0");
    assert_eq!(t.at(A), WheelListening::Active);
    assert_eq!(t.at(B), WheelListening::Nobody);
    assert!(!t.wheel(A, (0.0, 100.0), NONE, true));
    // Quando a página já rolou, cancelar não tem efeito.
    assert!(t.wheel(A, (0.0, 100.0), NONE, false));
    t.eval("a.removeEventListener('wheel', f); 0");
    assert_eq!(t.at(A), WheelListening::Nobody);
    t.eval("a.addEventListener('wheel', f, { passive: true }); 0");
    assert_eq!(t.at(A), WheelListening::Passive);
    assert!(t.wheel(A, (0.0, 100.0), NONE, true));
}

#[test]
fn window_document_and_body_are_passive_by_default() {
    for on in [
        "window",
        "document",
        "document.documentElement",
        "document.body",
    ] {
        let mut t = Tab::new(HTML);
        t.eval(&format!(
            "{on}.addEventListener('wheel', e => e.preventDefault()); 0"
        ));
        assert_eq!(t.at(B), WheelListening::Passive, "{on}");
        assert!(t.wheel(B, (0.0, 100.0), NONE, true), "{on}");
        t.eval(&format!(
            "{on}.addEventListener('wheel', e => e.preventDefault(), {{ passive: false }}); 0"
        ));
        assert_eq!(t.at(B), WheelListening::Active, "{on}");
        assert!(!t.wheel(B, (0.0, 100.0), NONE, true), "{on}");
    }
}

#[test]
fn handlers_and_the_old_name_count() {
    let mut t = Tab::new(HTML);
    t.eval("b.onwheel = () => false; 0");
    assert_eq!(t.at(B), WheelListening::Active);
    assert!(!t.wheel(B, (0.0, 1.0), NONE, true));
    t.eval("b.onwheel = null; b.setAttribute('onwheel', 'return false'); 0");
    assert_eq!(t.at(B), WheelListening::Active);
    t.eval("window.onwheel = () => false; 0");
    assert_eq!(t.at(A), WheelListening::Passive);
    assert!(t.wheel(A, (0.0, 1.0), NONE, true));

    let mut t = Tab::new(HTML);
    t.eval("var n = []; a.addEventListener('mousewheel', e => { n.push(e.type); e.preventDefault(); }); 0");
    assert_eq!(t.at(A), WheelListening::Active);
    assert!(!t.wheel(A, (0.0, 1.0), NONE, true));
    // Quem ouve o nome novo não recebe também o antigo.
    t.eval("a.addEventListener('wheel', e => n.push(e.type)); 0");
    assert!(t.wheel(A, (0.0, 1.0), NONE, true));
    assert_eq!(t.eval("n.join()"), "mousewheel,wheel");
}

#[test]
fn listeners_inside_a_component_count() {
    let mut t = Tab::new(HTML);
    t.eval(
        "var r = b.attachShadow({ mode: 'open' }); r.innerHTML = '<p style=height:90px></p>'; \
         r.addEventListener('wheel', e => e.preventDefault()); 0",
    );
    assert_eq!(t.at(B), WheelListening::Active);
    assert!(!t.wheel(B, (0.0, 1.0), NONE, true));
    let host: usize = t.web.wheel_cancelers(&t.page).unwrap().len();
    assert_eq!(host, 1);
}

#[test]
fn side_buttons_tell_the_page_first() {
    let mut t = Tab::new(HTML);
    t.eval(
        "var got = []; for (const k of ['pointerdown', 'mousedown', 'mouseup', 'auxclick', 'click']) \
         a.addEventListener(k, e => got.push([k, e.button, e.buttons].join(':'))); 0",
    );
    t.eval("document.body.offsetWidth");
    assert!(t.web.click(&mut t.page, A.0, A.1, Button::Back, NONE));
    assert_eq!(
        t.eval("got.join()"),
        "pointerdown:3:8,mousedown:3:8,mouseup:3:0,auxclick:3:0"
    );
    t.eval("got = []; a.addEventListener('mouseup', e => e.preventDefault()); 0");
    assert!(!t.web.click(&mut t.page, A.0, A.1, Button::Forward, NONE));
    assert_eq!(t.eval("got[0]"), "pointerdown:4:16");
    // O do meio e o direito têm os bits deles, e o segundo botão se soma ao
    // primeiro sem outro `pointerdown`.
    t.eval("got = []; 0");
    t.web
        .mouse_down(&mut t.page, A.0, A.1, Button::Middle, NONE);
    t.web.mouse_down(&mut t.page, A.0, A.1, Button::Right, NONE);
    assert_eq!(
        t.eval("got[1] + ' ' + got[2]"),
        "mousedown:1:4 mousedown:2:6"
    );
}

#[test]
fn a_wide_page_scrolls_sideways() {
    let mut t = Tab::new(
        "<style>body{margin:0} div{width:3000px;height:10px;background:red}</style><div></div>",
    );
    t.eval("document.body.offsetWidth");
    assert_eq!(
        t.eval(
            "[document.documentElement.scrollWidth, document.documentElement.clientWidth].join()"
        ),
        "3000,1280"
    );
    t.eval("scrollTo(500, 0); 0");
    assert_eq!(t.eval("scrollX + ''"), "500");
    t.eval("scrollTo(9999, 0); 0");
    assert_eq!(t.eval("scrollX + ''"), "1720");
}
