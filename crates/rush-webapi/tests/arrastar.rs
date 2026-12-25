//! Arrastar e soltar visto da página: o que se pega, a ordem dos eventos, o
//! que o `DataTransfer` mostra em cada um e o que acontece quando a página
//! não trata nada. A colagem com html e imagem usa os mesmos dados.

use std::rc::Rc;
use std::sync::Arc;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{FontSpec, LineMetrics, TextMeasurer};
use rush_webapi::{
    Button, DragContent, DragPicture, DragReply, DragStart, Modifiers, Options, PickedFileData,
    WebRuntime,
};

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

const NONE: Modifiers = Modifiers {
    shift: false,
    ctrl: false,
    alt: false,
    meta: false,
};
const CTRL: Modifiers = Modifiers { ctrl: true, ..NONE };
/// `effectAllowed` que ninguém mexeu.
const UNSET: u8 = 15;

struct T {
    page: Page,
    web: WebRuntime,
}

/// Anota os eventos em `log`, com o que o `DataTransfer` mostra.
const WATCH: &str = "log = []; kept = null; \
    'dragstart drag dragenter dragover dragleave drop dragend pointercancel mouseup click'.split(' ')\
    .forEach(t => addEventListener(t, e => { \
      var d = e.dataTransfer, s = t + ':' + (e.target.id || e.target.localName || 'doc'); \
      if (d) { s += ' ' + [...d.types] + '|' + d.getData('text/plain') + '|' + d.files.length + '|' + d.dropEffect + '|' + d.effectAllowed; kept = d; } \
      log.push(s); }, true)); 0";

impl T {
    fn new(html: &str) -> T {
        let net = Arc::new(NoNet);
        let html = format!(
            "<!doctype html><style>body{{margin:0}}input,textarea,div,p,img{{display:block;\
             margin:0;border:0;padding:0;width:300px;height:20px}}</style>{html}"
        );
        let mut page = Page::from_html("https://site.test/a/", &html, net.as_ref());
        let opts = Options {
            measurer: Some(Rc::new(Tens)),
            ..Options::default()
        };
        let web = WebRuntime::new(&mut page, net, opts);
        let mut t = T { page, web };
        t.layout();
        t.js(WATCH);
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

    fn log(&mut self) -> Vec<String> {
        let l = self.js("var l = log.join('\\n'); log = []; l");
        l.lines().map(str::to_string).collect()
    }

    fn down(&mut self, x: f32, y: f32) {
        self.layout();
        self.web
            .mouse_down(&mut self.page, x, y, Button::Left, NONE);
    }

    fn up(&mut self, x: f32, y: f32) {
        self.web.mouse_up(&mut self.page, x, y, Button::Left, NONE);
    }

    /// Aperta em `a` e anda até `b`.
    fn pull(&mut self, a: (f32, f32), b: (f32, f32)) -> Option<DragStart> {
        self.down(a.0, a.1);
        self.go(b.0, b.1)
    }

    fn go(&mut self, x: f32, y: f32) -> Option<DragStart> {
        self.web.mouse_move(&mut self.page, x, y);
        self.web.drag_begin(&mut self.page, x, y, NONE)
    }

    fn over(&mut self, x: f32, y: f32, m: Modifiers, kinds: &[(bool, &str)], a: u8) -> DragReply {
        self.layout();
        let kinds: Vec<(bool, String)> = kinds.iter().map(|k| (k.0, k.1.to_string())).collect();
        self.web.drag_over(&mut self.page, (x, y), m, &kinds, a)
    }

    fn drop(&mut self, x: f32, y: f32, effect: u8, content: DragContent) -> bool {
        self.layout();
        self.web
            .drag_drop(&mut self.page, (x, y), NONE, (effect, UNSET), content)
    }
}

const TEXT: &[(bool, &str)] = &[(false, "text/plain")];

fn text(t: &str) -> DragContent {
    DragContent {
        items: vec![("text/plain".into(), t.into())],
        files: Vec::new(),
    }
}

fn file(name: &str) -> PickedFileData {
    PickedFileData {
        name: name.into(),
        mime: "image/png".into(),
        bytes: vec![1, 2, 250],
        last_modified: 77,
    }
}

#[test]
fn the_whole_trip_inside_a_page() {
    let mut t = T::new("<div id=a draggable=true>item</div><div id=b>alvo</div>");
    t.js(
        "a.ondragstart = e => { e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('Text', 'um'); }; \
         b.ondragover = e => { e.preventDefault(); e.dataTransfer.dropEffect = 'move'; e.dataTransfer.setData('text/plain', 'x'); }; 0",
    );
    // Dois px ainda é uma mão que treme.
    assert!(t.pull((5.0, 5.0), (7.0, 5.0)).is_none());
    let d = t.go(12.0, 5.0).expect("começou");
    assert_eq!(d.items, [("text/plain".to_string(), "um".to_string())]);
    assert_eq!(d.allowed, 4);
    assert!(matches!(d.image, DragPicture::Source(_)));
    assert_eq!(
        t.log(),
        [
            "dragstart:a ||0|none|uninitialized",
            // Quem arrasta por ponteiro fica sabendo que perdeu o dele.
            "pointercancel:a"
        ]
    );
    // O que se guardou do evento não serve para mais nada.
    assert_eq!(t.js("kept.setData('a','b'); kept.types.length"), "0");
    assert_eq!(t.over(12.0, 5.0, NONE, TEXT, 4), DragReply::Unwanted);
    assert_eq!(t.over(12.0, 25.0, NONE, TEXT, 4), DragReply::Take(4));
    assert_eq!(
        t.log(),
        [
            "dragenter:a text/plain||0|move|move",
            "dragover:a text/plain||0|move|move",
            "dragenter:b text/plain||0|move|move",
            "dragleave:a text/plain||0|none|move",
            "dragover:b text/plain||0|move|move",
        ]
    );
    t.js("b.ondrop = e => { e.preventDefault(); got = e.dataTransfer.getData('text'); }; 0");
    assert!(t.drop(12.0, 25.0, 4, text("um")));
    assert_eq!(t.js("got + kept.getData('text')"), "um");
    t.web.drag_end(&mut t.page, 12.0, 25.0, NONE, 4);
    assert_eq!(
        t.log(),
        [
            "drop:b text/plain|um|0|move|uninitialized",
            "dragend:a ||0|move|move"
        ]
    );
    // O botão solto depois não vira clique, e o próximo clique funciona.
    t.up(12.0, 25.0);
    assert!(!t.log().contains(&"click:b".to_string()));
    t.down(12.0, 25.0);
    t.up(12.0, 25.0);
    assert!(t.log().contains(&"click:b".to_string()));
}

#[test]
fn what_can_be_dragged_by_default() {
    let mut t = T::new(
        "<div><a id=l href=b.html>link</a></div><img id=i src=c.png><p>texto</p>\
         <div><a href=x draggable=false>fixo</a></div><div draggable=true id=d><a href=y>dentro</a></div>",
    );
    // Um link só começa longe: a mão que treme ainda clica.
    assert!(t.pull((5.0, 5.0), (30.0, 5.0)).is_none());
    let d = t.go(60.0, 5.0).unwrap();
    let get = |d: &DragStart, k: &str| {
        let i = d.items.iter().find(|i| i.0 == k);
        i.map(|i| i.1.clone()).unwrap_or_default()
    };
    assert_eq!(get(&d, "text/uri-list"), "https://site.test/a/b.html");
    assert_eq!(get(&d, "text/plain"), "https://site.test/a/b.html");
    assert!(get(&d, "text/html").contains("href=\"https://site.test/a/b.html\""));
    t.up(0.0, 0.0);
    let d = t.pull((5.0, 25.0), (30.0, 25.0)).unwrap();
    assert_eq!(get(&d, "text/uri-list"), "https://site.test/a/c.png");
    t.up(0.0, 0.0);
    assert!(t.pull((5.0, 45.0), (90.0, 45.0)).is_none());
    t.up(0.0, 0.0);
    assert!(t.pull((5.0, 65.0), (90.0, 65.0)).is_none());
    t.up(0.0, 0.0);
    // O mais perto do ponteiro vence.
    t.log();
    assert!(t.pull((5.0, 85.0), (90.0, 85.0)).is_some());
    assert!(t.log()[0].starts_with("dragstart:a "));
}

#[test]
fn a_page_can_refuse_to_start() {
    let mut t = T::new("<div id=a draggable=true>item</div>");
    t.js("a.ondragstart = e => e.preventDefault(); 0");
    assert!(t.pull((5.0, 5.0), (30.0, 5.0)).is_none());
    assert!(t.go(60.0, 5.0).is_none());
    t.up(60.0, 5.0);
    let log = t.log();
    assert_eq!(log[0], "dragstart:a ||0|none|uninitialized");
    assert!(!log.iter().any(|l| l.starts_with("pointercancel")));
    // Cancelar o apertar também impede (bibliotecas que usam o ponteiro).
    t.js("a.ondragstart = null; a.onpointerdown = e => e.preventDefault(); 0");
    assert!(t.pull((5.0, 5.0), (30.0, 5.0)).is_none());
}

#[test]
fn the_page_picks_the_picture() {
    let mut t = T::new("<div id=a draggable=true>item</div><div id=g>x</div>");
    t.js("a.ondragstart = e => e.dataTransfer.setDragImage(g, 7, 9); 0");
    let d = t.pull((5.0, 5.0), (30.0, 5.0)).unwrap();
    assert!(matches!(d.image, DragPicture::Given(_, 7, 9)));
}

#[test]
fn a_file_is_only_a_kind_until_it_is_dropped() {
    let mut t = T::new("<div id=z>zona</div><input type=file id=f><input type=file id=m multiple>");
    let one = [(true, "image/png")];
    // Ninguém quis: o navegador abre o arquivo.
    assert_eq!(t.over(5.0, 5.0, NONE, &one, 7), DragReply::Unwanted);
    t.js(
        "z.ondragover = e => { e.preventDefault(); var i = e.dataTransfer.items[0]; \
           seen = [i.kind, i.type, i.getAsFile(), e.dataTransfer.items.length].join(); }; \
         z.ondrop = async e => { e.preventDefault(); var f = e.dataTransfer.files[0]; \
           got = [f.name, f.type, f.size, f.lastModified, 'path' in f, f.webkitRelativePath].join(); \
           bytes = [...new Uint8Array(await f.arrayBuffer())].join(); }; 0",
    );
    t.log();
    assert_eq!(t.over(5.0, 5.0, NONE, &one, 7), DragReply::Take(1));
    assert_eq!(t.js("seen"), "file,image/png,,1");
    assert_eq!(t.log(), ["dragover:z Files||0|copy|all"]);
    let content = DragContent {
        items: Vec::new(),
        files: vec![file("foto.png")],
    };
    assert!(t.drop(5.0, 5.0, 1, content));
    assert_eq!(t.js("got"), "foto.png,image/png,3,77,false,");
    assert_eq!(t.js("bytes"), "1,2,250");
    // Dizer `none` é recusar: não abre aba nenhuma.
    t.js("z.ondragover = e => { e.preventDefault(); e.dataTransfer.dropEffect = 'none'; }; 0");
    assert_eq!(t.over(5.0, 5.0, NONE, &one, 7), DragReply::Refused);
    // Um campo de arquivo fica com eles sem script nenhum.
    t.js("n = 0; f.onchange = m.onchange = () => n++; 0");
    for (y, want) in [(25.0, "a.png"), (45.0, "a.png,b.png")] {
        assert_eq!(t.over(5.0, y, NONE, &one, 7), DragReply::Take(1));
        let content = DragContent {
            items: Vec::new(),
            files: vec![file("a.png"), file("b.png")],
        };
        assert!(t.drop(5.0, y, 1, content));
        let id = if y < 40.0 { "f" } else { "m" };
        assert_eq!(
            t.js(&format!("[...{id}.files].map(f => f.name).join()")),
            want
        );
    }
    assert_eq!(t.js("n"), "2");
    // Um campo de texto não recebe arquivo.
    t.js("f.type = 'text'; 0");
    assert_eq!(t.over(5.0, 25.0, NONE, &one, 7), DragReply::Unwanted);
}

#[test]
fn text_moves_inside_a_field_and_copies_with_ctrl() {
    let mut t = T::new("<input id=a value='um dois tres'><input id=b value='xy'>");
    t.js("ev = []; for (let i of [a, b]) i.oninput = e => ev.push(i.id + e.inputType); a.focus(); a.setSelectionRange(3, 7); 0");
    // Apertar em cima da seleção não a desfaz.
    let d = t.pull((45.0, 10.0), (60.0, 10.0)).unwrap();
    assert_eq!(
        d.items,
        [("text/plain".to_string(), "dois".to_string())],
        "sem html de campo"
    );
    assert_eq!(d.image, DragPicture::Text);
    // Soltar dentro da própria seleção não faz nada.
    assert_eq!(t.over(55.0, 10.0, NONE, TEXT, UNSET), DragReply::Take(4));
    assert!(!t.drop(55.0, 10.0, 4, text("dois")));
    assert_eq!(t.js("a.value"), "um dois tres");
    assert!(t.drop(120.0, 10.0, 4, text("dois")));
    assert_eq!(t.js("a.value"), "um  tresdois");
    assert_eq!(
        t.js("a.value.slice(a.selectionStart, a.selectionEnd)"),
        "dois"
    );
    // Para outro campo: mover tira daqui; com Ctrl, fica.
    t.web.drag_end(&mut t.page, 0.0, 0.0, NONE, 4);
    t.pull((95.0, 10.0), (110.0, 10.0)).unwrap();
    assert_eq!(t.over(10.0, 30.0, CTRL, TEXT, UNSET), DragReply::Take(1));
    assert_eq!(t.over(10.0, 30.0, NONE, TEXT, UNSET), DragReply::Take(4));
    assert!(t.drop(10.0, 30.0, 4, text("dois")));
    assert_eq!(t.js("a.value + '|' + b.value"), "um  tres|xdoisy");
    assert_eq!(
        t.js("ev.join()"),
        "adeleteByDrag,ainsertFromDrop,adeleteByDrag,binsertFromDrop"
    );
    // Só leitura não aceita.
    t.js("b.readOnly = true; 0");
    assert_eq!(t.over(10.0, 30.0, NONE, TEXT, UNSET), DragReply::Unwanted);
}

#[test]
fn a_password_does_not_leave_by_dragging() {
    let mut t = T::new("<input id=a type=password value=segredo>");
    t.js("a.focus(); a.select(); 0");
    assert!(t.pull((25.0, 10.0), (90.0, 10.0)).is_none());
}

#[test]
fn a_click_on_the_selection_still_undoes_it() {
    let mut t = T::new("<input id=a value='um dois tres'>");
    t.js("a.focus(); a.setSelectionRange(3, 7); 0");
    t.down(45.0, 10.0);
    assert_eq!(t.js("a.selectionStart + ',' + a.selectionEnd"), "3,7");
    t.up(45.0, 10.0);
    assert_eq!(
        t.js("a.selectionStart === a.selectionEnd && a.selectionEnd > 3"),
        "true"
    );
}

#[test]
fn rich_text_moves_and_foreign_html_is_cleaned() {
    let mut t = T::new("<div id=e contenteditable>um <b>dois</b> tres</div>");
    t.js("kinds = []; e.oninput = v => kinds.push(v.inputType); e.focus(); getSelection().selectAllChildren(e.querySelector('b')); 0");
    let d = t.pull((45.0, 10.0), (60.0, 10.0)).unwrap();
    assert_eq!(d.items[0].1, "dois");
    assert_eq!(d.items[1].0, "text/html");
    let content = DragContent {
        items: d.items,
        files: Vec::new(),
    };
    assert_eq!(t.over(125.0, 10.0, NONE, TEXT, UNSET), DragReply::Take(4));
    assert!(t.drop(125.0, 10.0, 4, content));
    assert_eq!(
        t.js("e.textContent.replace(/\\u00a0/g, ' ')"),
        "um  tresdois"
    );
    assert_eq!(t.js("kinds.join()"), "deleteByDrag,insertFromDrop");
    // De fora: nada do que vem roda na página.
    let evil = "<b onclick='x()' style='color:red'>oi</b><img src=x onerror='hit=1'>\
        <script>hit=1</script><a href=' javascript:hit=1'>l</a><a href='java&#9;scr&#10;ipt:hit=1'>m</a><iframe srcdoc='<script>1</script>'></iframe><svg onload=hit=1>";
    t.js("hit = 0; e.innerHTML = 'z'; 0");
    t.web.paste_clip(&mut t.page, "oi", Some(evil), None);
    let out = t.js("e.innerHTML");
    for no in ["on", "script", "iframe", "svg", "java"] {
        assert!(!out.contains(no), "{no}: {out}");
    }
    assert!(out.contains("<b") && out.contains(">oi</b>"), "{out}");
    assert_eq!(t.js("hit"), "0");
}

#[test]
fn a_pasted_image_is_a_file() {
    let mut t = T::new("<textarea id=a></textarea><div id=e contenteditable>.</div>");
    t.js(
        "a.focus(); onpaste = async v => { var i = [...v.clipboardData.items].find(i => i.type == 'image/png'); \
           var f = i.getAsFile(); got = [[...v.clipboardData.types], f.name, f.size].join('|'); }; 0",
    );
    let png = [1u8, 2, 3, 4];
    t.web.paste_clip(&mut t.page, "", None, Some(&png));
    assert_eq!(t.js("got + a.value"), "Files|image.png|4");
    t.web
        .paste_clip(&mut t.page, "txt", Some("<b>txt</b>"), Some(&png));
    assert_eq!(
        t.js("got + '|' + a.value"),
        "text/plain,text/html,Files|image.png|4|txt"
    );
    t.js("e.focus(); 0");
    t.web.paste_clip(&mut t.page, "", None, Some(&png));
    assert_eq!(
        t.js("e.querySelector('img').src"),
        "data:image/png;base64,AQIDBA=="
    );
}
