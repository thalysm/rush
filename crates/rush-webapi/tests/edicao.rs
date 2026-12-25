//! Edição: `execCommand` e `innerText` contra o que o Edge faz, e o caminho
//! do teclado, da área de transferência e do histórico.

use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{FontSpec, LineMetrics, TextMeasurer};
use rush_webapi::{Button, Modifiers, Options, WebRuntime};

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

struct Nada;

impl ResourceLoader for Nada {
    fn fetch(&self, _: &str) -> Result<Resource, String> {
        Err("sem rede".into())
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

fn open(html: &str) -> (Page, WebRuntime) {
    let l = Arc::new(Nada);
    let mut page = Page::from_html("https://exemplo.test/", html, l.as_ref());
    let opts = Options {
        log: Some(Box::new(|m| eprintln!("{m}"))),
        ..Options::default()
    };
    let mut web = WebRuntime::new(&mut page, l, opts);
    web.run_tasks(&mut page, Duration::from_secs(1));
    (page, web)
}

fn eval(page: &mut Page, web: &mut WebRuntime, src: &str) -> String {
    let r = web.eval(page, src);
    web.run_tasks(page, Duration::from_millis(5));
    match r {
        Ok(v) => v,
        Err(e) => panic!("{src}: {e:?}"),
    }
}

/// Pares «entrada», «resultado» de um arquivo de casos.
fn cases(text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with("# ")).collect();
    let pair = |c: &[&str]| {
        let want = c[1].strip_prefix("    => ").expect("resultado");
        (c[0].replace("\\n", "\n"), want.replace("\\n", "\n"))
    };
    lines.chunks(2).map(pair).collect()
}

fn quote(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\'' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out + "'"
}

/// Põe o HTML com o cursor nas marcas, roda os comandos e devolve o HTML com
/// as marcas de novo.
const HARNESS: &str = r#"
var e = document.getElementById('e');
function put(h) {
  e.innerHTML = h;
  var w = document.createTreeWalker(e, 4), n, a, b;
  while (n = w.nextNode()) {
    var i = n.data.indexOf('{'); if (i >= 0) { a = [n, i]; n.deleteData(i, 1); }
    i = n.data.indexOf('}'); if (i >= 0) { b = [n, i]; n.deleteData(i, 1); }
  }
  function fix(p) { if (p[0].length) return p; var q = p[0].parentNode; return [q, [].indexOf.call(q.childNodes, p[0]), p[0]]; }
  a = fix(a); b = fix(b);
  [a, b].forEach(function (p) { if (p[2] && p[2].parentNode) p[2].remove(); });
  if (b[0] === a[0] && a[2] !== b[2] && b[2] && b[1] > a[1] && a[2]) b[1]--;
  e.focus();
  getSelection().setBaseAndExtent(a[0], a[1], b[0], b[1]);
}
function show() {
  var s = getSelection();
  if (!s.rangeCount) return e.innerHTML;
  var r = s.getRangeAt(0), h = e.cloneNode(true);
  function at(n, o, m) {
    var p = [];
    while (n && n !== e) { p.unshift([].indexOf.call(n.parentNode.childNodes, n)); n = n.parentNode; }
    var x = h;
    p.forEach(function (i) { x = x.childNodes[i]; });
    return [x, o, m];
  }
  var A = at(r.startContainer, r.startOffset, '{'), B = at(r.endContainer, r.endOffset, '}');
  [B, A].forEach(function (q) {
    if (q[0].nodeType === 3) q[0].insertData(q[1], q[2]);
    else q[0].insertBefore(document.createTextNode(q[2]), q[0].childNodes[q[1]] || null);
  });
  return h.innerHTML;
}
function run(line) {
  var c = line.split(' | ');
  put(c[0]);
  document.execCommand('defaultParagraphSeparator', false, 'div');
  c.slice(1).forEach(function (k) {
    var j = k.indexOf(':');
    document.execCommand(j < 0 ? k : k.slice(0, j), false, j < 0 ? null : k.slice(j + 1));
  });
  return show();
}
"#;

fn editor(html: &str) -> (Page, WebRuntime) {
    open(&format!(
        "<style>body{{margin:0;font:16px Arial}}</style><div id=e contenteditable>{html}</div>\
         <input id=i value='um dois'><script>{HARNESS}</script>"
    ))
}

#[test]
fn exec_command_matches_the_reference() {
    let (mut page, mut web) = editor("");
    let mut bad = Vec::new();
    for (input, want) in cases(include_str!("dados/edicao.txt")) {
        let got = eval(&mut page, &mut web, &format!("run({})", quote(&input)));
        if got != want {
            bad.push(format!("{input}\n  esperado {want}\n  veio     {got}"));
        }
    }
    assert!(bad.is_empty(), "{} casos:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn inner_text_matches_the_reference() {
    let (mut page, mut web) = open("<div id=e></div>");
    let mut bad = Vec::new();
    for (html, want) in cases(include_str!("dados/inner-text.txt")) {
        let src = format!("e.innerHTML={};JSON.stringify(e.innerText)", quote(&html));
        let got = eval(&mut page, &mut web, &src);
        // Aqui o arquivo já traz `\n` como quebra de verdade.
        let got = got.replace("\\n", "\n");
        if got != want {
            bad.push(format!("{html}\n  esperado {want}\n  veio     {got}"));
        }
    }
    assert!(bad.is_empty(), "{} casos:\n{}", bad.len(), bad.join("\n"));
}

struct Keys<'a>(&'a mut Page, &'a mut WebRuntime);

impl Keys<'_> {
    fn key(&mut self, k: &str) {
        let (mut m, mut key) = (Modifiers::default(), k);
        while let Some((name, rest)) = key.split_once('+') {
            match name {
                "Ctrl" => m.ctrl = true,
                "Shift" => m.shift = true,
                _ => break,
            }
            key = rest;
        }
        self.1.key(self.0, key, "", true, m);
        self.1.key(self.0, key, "", false, m);
    }

    fn write(&mut self, t: &str) {
        for c in t.chars() {
            self.key(&c.to_string());
        }
    }

    fn js(&mut self, src: &str) -> String {
        eval(self.0, self.1, src)
    }
}

#[test]
fn typing_in_a_rich_editor() {
    let (mut page, mut web) = editor("<p>abc def</p><p>fim</p>");
    let mut k = Keys(&mut page, &mut web);
    k.js("window.L=[];['keypress','beforeinput','input'].forEach(t=>addEventListener(t,x=>L.push(t+':'+(x.inputType||x.charCode)+(x.data?'='+x.data:''))));e.focus()");
    // O foco põe o cursor no começo.
    assert_eq!(k.js("show()"), "<p>{}abc def</p><p>fim</p>");
    k.key("Ctrl+ArrowRight");
    k.write("x");
    assert_eq!(k.js("show()"), "<p>abc x{}def</p><p>fim</p>");
    assert_eq!(
        k.js("L.splice(0).join(' ')"),
        "keypress:120 beforeinput:insertText=x input:insertText=x"
    );
    k.key("End");
    k.key("Enter");
    k.write("y");
    k.key("Ctrl+b");
    k.write("z");
    assert_eq!(
        k.js("show()"),
        "<p>abc xdef</p><p>y<b>z{}</b></p><p>fim</p>"
    );
    k.key("Shift+ArrowUp");
    k.key("Delete");
    k.key("Ctrl+z");
    assert_eq!(
        k.js("e.innerHTML"),
        "<p>abc xdef</p><p>y<b>z</b></p><p>fim</p>"
    );
    // A palavra digitada sai inteira, mesmo com o negrito no meio.
    k.key("Ctrl+z");
    assert_eq!(k.js("e.innerHTML"), "<p>abc xdef</p><p><br></p><p>fim</p>");
    k.key("Ctrl+a");
    k.key("Backspace");
    assert_eq!(k.js("show()"), "<p>{}<br></p>");
}

#[test]
fn the_page_can_take_over_an_edit() {
    let (mut page, mut web) = editor("<p>abc</p>");
    let mut k = Keys(&mut page, &mut web);
    k.js("e.addEventListener('beforeinput',x=>{var r=x.getTargetRanges()[0];window.T=x.inputType+r.startOffset+r.endOffset;x.preventDefault()});e.focus();getSelection().collapse(e.firstChild.firstChild,2)");
    k.key("Backspace");
    assert_eq!(k.js("T+e.innerHTML"), "deleteContentBackward12<p>abc</p>");
    // O caractere cancelado em `keypress` não entra num campo.
    k.js("i.focus();i.onkeypress=x=>x.key!=='q'");
    k.write("qr");
    assert_eq!(k.js("i.value"), "um doisr");
}

#[test]
fn clipboard_events_and_text() {
    let (mut page, mut web) = editor("<p>um <b>dois</b></p><p>tres</p>");
    let mut k = Keys(&mut page, &mut web);
    k.js("e.focus();document.execCommand('selectAll')");
    k.key("Ctrl+c");
    assert_eq!(k.1.take_clipboard().as_deref(), Some("um dois\n\ntres"));
    k.key("Ctrl+x");
    assert_eq!(k.1.take_clipboard().as_deref(), Some("um dois\n\ntres"));
    assert_eq!(k.js("e.innerHTML"), "<p><br></p>");
    k.1.paste(k.0, "a\nb");
    assert_eq!(k.js("show()"), "<p>a</p><p>b{}</p>");
    // A página escreve outra coisa, ou recebe o que foi colado.
    k.js("e.oncopy=x=>{x.clipboardData.setData('text/plain','outra');x.preventDefault()};e.onpaste=x=>{window.P=x.clipboardData.getData('text/plain');x.preventDefault()};document.execCommand('selectAll')");
    k.key("Ctrl+c");
    assert_eq!(k.1.take_clipboard().as_deref(), Some("outra"));
    k.1.paste(k.0, "colado");
    assert_eq!(k.js("P+e.innerHTML"), "colado<p>a</p><p>b</p>");
}

#[test]
fn fields_undo_and_tell_the_input_type() {
    let (mut page, mut web) = editor("");
    let mut k = Keys(&mut page, &mut web);
    k.js("window.L=[];i.oninput=x=>L.push(x.inputType);i.focus()");
    k.write(" tres quatro");
    k.key("Backspace");
    k.key("Ctrl+Backspace");
    assert_eq!(k.js("i.value"), "um dois tres ");
    k.key("Ctrl+z");
    k.key("Ctrl+z");
    assert_eq!(k.js("i.value"), "um dois tres quatro");
    k.key("Ctrl+z");
    assert_eq!(k.js("i.value"), "um dois tres ");
    k.key("Ctrl+y");
    k.key("Ctrl+a");
    k.key("Ctrl+x");
    assert_eq!(k.1.take_clipboard().as_deref(), Some("um dois tres quatro"));
    assert_eq!(
        k.js("[...new Set(L)].join(' ')"),
        "insertText deleteContentBackward deleteWordBackward historyUndo historyRedo deleteByCut"
    );
    // Um valor posto por script começa outro histórico.
    k.js("i.value='novo'");
    k.key("Ctrl+z");
    assert_eq!(k.js("i.value"), "novo");
}

#[test]
fn a_button_keeps_the_selection_and_the_page_clears_it() {
    let (mut page, mut web) = open(
        "<style>body{margin:0}button,p{display:block;margin:0;height:20px;width:100px}</style>\
         <p id=p>texto</p><button id=b>b</button><p style='user-select:none'>nada</p>",
    );
    let sel = "getSelection().toString()";
    eval(&mut page, &mut web, "getSelection().selectAllChildren(p)");
    web.layout(&mut page, 400.0, 300.0, &Tens);
    let m = Modifiers::default();
    web.mouse_down(&mut page, 10.0, 30.0, Button::Left, m);
    assert!(web.click_keeps_selection());
    web.mouse_up(&mut page, 10.0, 30.0, Button::Left, m);
    assert_eq!(eval(&mut page, &mut web, sel), "texto");
    web.mouse_down(&mut page, 10.0, 50.0, Button::Left, m);
    assert!(web.click_keeps_selection());
    web.mouse_down(&mut page, 10.0, 10.0, Button::Left, m);
    assert!(!web.click_keeps_selection());
    web.select_text(&mut page, String::new(), None);
    assert_eq!(eval(&mut page, &mut web, sel), "");
}

/// O segundo negrito desliga o primeiro, e o botão da página sabe disso.
#[test]
fn bold_toggles_and_reports_its_state() {
    let (mut page, mut web) = editor("<p>abc</p>");
    let src = "(() => { const r = [], d = document;
        e.focus();
        d.execCommand('selectAll');
        for (let i = 0; i < 3; i++) {
            r.push(d.queryCommandState('bold'), d.queryCommandValue('bold'));
            d.execCommand('bold');
        }
        return r.join(' ');
    })()";
    assert_eq!(
        eval(&mut page, &mut web, src),
        "false false true true false false"
    );
}
