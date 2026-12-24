//! O menu de contexto visto da página: `contextmenu`, o cursor no ponto do
//! botão direito, o estado de edição e os comandos.

use std::rc::Rc;
use std::sync::Arc;

use rush_dom::NodeId;
use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{FontSpec, LineMetrics, TextMeasurer};
use rush_ipc::{MediaOp, MenuEdit};
use rush_webapi::{Button, EditCmd, Modifiers, Options, WebRuntime};

/// Cada letra tem 10 px.
struct Tens;
impl TextMeasurer for Tens {
    fn advance(&self, text: &str, _: &FontSpec) -> f32 {
        text.chars().count() as f32 * 10.0
    }
    fn line_metrics(&self, _: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: 15.0,
            descent: 5.0,
            line_gap: 0.0,
        }
    }
}

struct NoNet;
impl ResourceLoader for NoNet {
    fn fetch(&self, _: &str) -> Result<Resource, String> {
        Err("sem rede".into())
    }
    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

struct T {
    page: Page,
    web: WebRuntime,
}

const NONE: Modifiers = Modifiers {
    shift: false,
    ctrl: false,
    alt: false,
    meta: false,
};
const SHIFT: Modifiers = Modifiers {
    shift: true,
    ..NONE
};

impl T {
    fn new(html: &str) -> T {
        let net = Arc::new(NoNet);
        let html = format!(
            "<!doctype html><style>body{{margin:0}}input,textarea,div,p{{display:block;margin:0;\
             border:0;padding:0;width:300px;height:20px}}</style>{html}"
        );
        let mut page = Page::from_html("https://site.test/", &html, net.as_ref());
        let opts = Options {
            measurer: Some(Rc::new(Tens)),
            ..Options::default()
        };
        let web = WebRuntime::new(&mut page, net, opts);
        let mut t = T { page, web };
        t.layout();
        t
    }

    fn layout(&mut self) {
        let _ = self.web.layout(&mut self.page, 800.0, 600.0, &Tens);
    }

    fn js(&mut self, code: &str) -> String {
        self.web
            .eval(&mut self.page, code)
            .unwrap_or_else(|e| panic!("{code}: {e}"))
    }

    /// Aperta e solta o botão direito; `false` se a página cancelou.
    fn right(&mut self, x: f32, y: f32, m: Modifiers) -> bool {
        self.web.mouse_down(&mut self.page, x, y, Button::Right, m);
        let ok = self.web.mouse_up(&mut self.page, x, y, Button::Right, m);
        self.layout();
        ok
    }

    fn id(&self, name: &str) -> NodeId {
        let doc = &self.page.doc;
        doc.descendants(NodeId::ROOT)
            .find(|&n| doc.element(n).is_some_and(|e| e.attr("id") == Some(name)))
            .unwrap()
    }

    fn state(&mut self, name: &str) -> (String, Option<MenuEdit>) {
        let id = self.id(name);
        self.web.menu_state(&mut self.page, id)
    }

    fn cmd(&mut self, c: EditCmd) -> bool {
        let done = self.web.edit_command(&mut self.page, c);
        self.layout();
        done
    }
}

#[test]
fn the_page_can_cancel_the_menu_but_not_with_shift() {
    let mut t = T::new("<p id=a>oi</p>");
    assert!(t.right(5.0, 5.0, NONE));
    t.js("window.n = 0; a.addEventListener('contextmenu', e => { n++; e.preventDefault() })");
    assert!(!t.right(5.0, 5.0, NONE));
    assert_eq!(t.js("n"), "1");
    // Com Shift a página nem fica sabendo.
    assert!(t.right(5.0, 5.0, SHIFT));
    assert_eq!(t.js("n"), "1");
}

#[test]
fn right_click_places_the_caret_outside_the_selection_only() {
    let mut t = T::new("<input id=a value='abcdefghij'><p>fora</p>");
    let sel = "a.selectionStart + ',' + a.selectionEnd + ',' + (document.activeElement === a)";
    t.right(31.0, 10.0, NONE);
    assert_eq!(t.js(sel), "3,3,true");
    t.js("a.setSelectionRange(2, 6)");
    t.right(41.0, 10.0, NONE);
    assert_eq!(t.js(sel), "2,6,true", "sobre a seleção ela fica");
    assert_eq!(t.state("a").0, "cdef");
    t.right(91.0, 10.0, NONE);
    assert_eq!(t.js(sel), "9,9,true");
    // Fora do campo o foco sai, e com `preventDefault` nada muda.
    t.right(5.0, 25.0, NONE);
    assert_eq!(t.js("document.activeElement === document.body"), "true");
    t.js("a.addEventListener('mousedown', e => e.preventDefault())");
    t.right(31.0, 10.0, NONE);
    assert_eq!(t.js("document.activeElement === document.body"), "true");
}

#[test]
fn right_click_places_the_caret_in_rich_text() {
    let mut t = T::new("<div id=a contenteditable>abcdefghij</div>");
    let at = "getSelection().anchorOffset + ',' + getSelection().focusOffset";
    t.right(31.0, 10.0, NONE);
    assert_eq!(t.js(at), "3,3");
    t.js("getSelection().setBaseAndExtent(a.firstChild, 6, a.firstChild, 2)");
    t.right(41.0, 10.0, NONE);
    assert_eq!(t.js(at), "6,2");
    let (text, edit) = t.state("a");
    assert_eq!(text, "cdef");
    let edit = edit.unwrap();
    assert!(edit.rich && edit.copy && edit.write && edit.select_all && !edit.undo);
    assert!(t.cmd(EditCmd::Cut));
    assert_eq!(t.web.take_clipboard().as_deref(), Some("cdef"));
    assert_eq!(t.js("a.textContent"), "abghij");
    let edit = t.state("a").1.unwrap();
    assert!(edit.undo && !edit.redo && !edit.copy);
    t.cmd(EditCmd::Undo);
    assert_eq!(t.js("a.textContent"), "abcdefghij");
    assert!(t.state("a").1.unwrap().redo);
}

#[test]
fn field_commands_follow_the_state() {
    let mut t = T::new(
        "<input id=a value='abc'><input id=b type=password value=segredo>\
         <input id=c readonly value=fixo><input id=d disabled value=x><p id=p>texto</p>",
    );
    t.right(5.0, 10.0, NONE);
    let e = t.state("a").1.unwrap();
    let want = MenuEdit {
        write: true,
        select_all: true,
        ..MenuEdit::default()
    };
    assert_eq!(e, want);
    // O menu fala do que está sob o ponteiro: fora do campo, nada de editar.
    assert_eq!(t.state("p").1, None);

    assert!(t.cmd(EditCmd::SelectAll));
    assert!(t.cmd(EditCmd::Copy));
    assert_eq!(t.web.take_clipboard().as_deref(), Some("abc"));
    assert!(t.cmd(EditCmd::Delete));
    assert_eq!(t.js("a.value"), "");
    let e = t.state("a").1.unwrap();
    assert!(e.undo && !e.select_all && !e.copy);
    assert!(t.cmd(EditCmd::Undo));
    assert_eq!(t.js("a.value"), "abc");
    assert!(t.cmd(EditCmd::Redo));
    assert_eq!(t.js("a.value"), "");
    t.cmd(EditCmd::Undo);

    // Senha não se copia.
    t.right(5.0, 30.0, NONE);
    t.cmd(EditCmd::SelectAll);
    let (text, e) = t.state("b");
    assert_eq!((text.as_str(), e.unwrap().copy), ("", false));
    t.cmd(EditCmd::Copy);
    assert_eq!(t.web.take_clipboard(), None);

    // Só para leitura: copia, não muda.
    t.right(5.0, 50.0, NONE);
    t.cmd(EditCmd::SelectAll);
    let e = t.state("c").1.unwrap();
    assert!(e.copy && !e.write);
    t.right(5.0, 70.0, NONE);
    assert_eq!(t.state("d").1, None);
}

#[test]
fn the_menu_key_asks_the_focused_element() {
    let mut t = T::new("<p>x</p><input id=a value=abc>");
    let (_, at) = t.web.menu_key(&mut t.page, NONE).unwrap();
    assert_eq!(at, (0.0, 0.0));
    t.js("a.focus(); window.who = ''; document.addEventListener('contextmenu', e => {\
          who = e.target.id + ',' + e.clientX + ',' + e.clientY; if (window.hold) e.preventDefault() })");
    let (n, at) = t.web.menu_key(&mut t.page, NONE).unwrap();
    assert_eq!((n, at), (t.id("a"), (12.0, 38.0)));
    assert_eq!(t.js("who"), "a,12,38");
    t.js("window.hold = true");
    assert!(t.web.menu_key(&mut t.page, NONE).is_none());
}

#[test]
fn media_items_change_the_element() {
    let mut t = T::new("<video id=v src='https://site.test/v.mp4'></video><p id=p>x</p>");
    let v = t.id("v");
    let m = t.web.menu_media(&mut t.page, v).unwrap();
    assert_eq!(m.url, "https://site.test/v.mp4");
    assert!(m.video && m.paused && !m.muted && !m.looped && !m.controls);
    for op in [
        MediaOp::PlayPause,
        MediaOp::Mute,
        MediaOp::Loop,
        MediaOp::Controls,
    ] {
        t.web.media_command(&mut t.page, v, op);
    }
    let m = t.web.menu_media(&mut t.page, v).unwrap();
    assert!(!m.paused && m.muted && m.looped && m.controls);
    assert_eq!(
        t.js("v.paused + ',' + v.loop + ',' + v.controls"),
        "false,true,true"
    );
    // Outro elemento, ou nenhum: nada acontece.
    let p = t.id("p");
    assert!(t.web.menu_media(&mut t.page, p).is_none());
    t.web.media_command(&mut t.page, p, MediaOp::Loop);
    t.web
        .media_command(&mut t.page, NodeId(99_999), MediaOp::Loop);
    assert_eq!(t.js("p.outerHTML"), "<p id=\"p\">x</p>");
}
