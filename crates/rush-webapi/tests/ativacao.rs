//! Clique e teclado reais nos controles, popovers, `<details>`, atributos
//! refletidos e as propriedades da janela que são acessores.

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Button, Modifiers, Options, WebRuntime};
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

impl Tab {
    fn new(html: &str) -> Tab {
        let mut page = Page::from_html("https://exemplo.test/pasta/p.html", html, &NoNet);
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

    fn settle(&mut self) {
        for _ in 0..5 {
            self.web
                .run_tasks(&mut self.page, std::time::Duration::from_millis(5));
            self.web.run_timers(&mut self.page);
        }
    }

    /// Clique real no meio do elemento `#id`.
    fn click(&mut self, id: &str) {
        let at = self.eval(&format!(
            "(() => {{ const r = document.getElementById('{id}').getBoundingClientRect(); return (r.left + r.width / 2) + ' ' + (r.top + r.height / 2) }})()"
        ));
        let (x, y) = at.split_once(' ').unwrap();
        self.web.click(
            &mut self.page,
            x.parse().unwrap(),
            y.parse().unwrap(),
            Button::Left,
            Modifiers::default(),
        );
        self.settle();
    }

    fn key(&mut self, key: &str) {
        self.web
            .key(&mut self.page, key, key, true, Modifiers::default());
        self.settle();
    }
}

/// O React decide o `onChange` da caixa pelo `checked` durante o `click`: ela
/// precisa já estar marcada, e voltar atrás se alguém cancelar.
#[test]
fn caixa_marca_antes_do_clique() {
    let mut t = Tab::new(
        "<input type=checkbox id=c><label id=l for=d>rótulo</label><input type=checkbox id=d>\
         <input type=checkbox id=n>",
    );
    t.eval(
        "var log = []; for (const e of ['click', 'input', 'change']) document.addEventListener(e, ev => log.push(e + ':' + ev.target.id + ':' + ev.target.checked + ':' + ev.isTrusted)); \
         n.addEventListener('click', e => e.preventDefault())",
    );
    t.click("c");
    assert_eq!(
        t.eval("log.join(' ')"),
        "click:c:true:true input:c:true:true change:c:true:true"
    );
    t.eval("log = []");
    t.click("l");
    assert_eq!(
        t.eval("log.join(' ')"),
        "click:l:undefined:true click:d:true:true input:d:true:true change:d:true:true"
    );
    t.click("n");
    assert_eq!(t.eval("n.checked"), "false");
    t.eval("log = []; c.focus()");
    t.key(" ");
    assert_eq!(
        t.eval("log.join(' ')"),
        "click:c:false:true input:c:false:true change:c:false:true"
    );
}

#[test]
fn botoes_enviam_com_submitter_e_limpam() {
    let mut t = Tab::new(
        "<form id=f><input id=i name=q value=a><input id=r required value=x><button id=s name=b value=1>vai</button>\
         <button type=reset id=z>limpa</button></form>",
    );
    t.eval("var log = []; f.addEventListener('submit', e => { e.preventDefault(); log.push(e.submitter && e.submitter.id) }); s.addEventListener('click', () => log.push('clique'))");
    t.click("s");
    assert_eq!(t.eval("log.join()"), "clique,s");
    // Enter num campo clica no botão padrão.
    t.eval("log = []; i.focus()");
    t.key("Enter");
    assert_eq!(t.eval("log.join()"), "clique,s");
    // Campo inválido segura o envio.
    t.eval("log = []; r.value = ''");
    t.click("s");
    assert_eq!(t.eval("log.join()"), "clique");
    t.eval("s.disabled = true; log = []");
    t.click("s");
    assert_eq!(t.eval("log.join()"), "");
    t.eval("s.disabled = false; s.type = 'button'; s.focus()");
    t.key("Enter");
    assert_eq!(t.eval("log.join()"), "clique");
}

#[test]
fn details_abre_pelo_summary() {
    let mut t = Tab::new(
        "<details id=a name=g><summary id=s>a</summary>texto</details><details id=b name=g open><summary>b</summary>x</details>",
    );
    t.settle();
    t.eval("var log = []; for (const d of [a, b]) d.addEventListener('toggle', e => log.push(d.id + ':' + e.oldState + '>' + e.newState))");
    t.click("s");
    assert_eq!(t.eval("a.open + ' ' + b.open"), "true false");
    assert_eq!(
        t.eval("log.sort().join(' ')"),
        "a:closed>open b:open>closed"
    );
}

#[test]
fn popover_abre_fecha_e_avisa() {
    let mut t = Tab::new(
        "<button id=btn popovertarget=p>menu</button><p id=fora>fora</p><div id=p popover>oi</div>\
         <button id=bd commandfor=d command=show-modal>dialogo</button><dialog id=d>x</dialog>",
    );
    t.eval("var log = []; for (const k of ['beforetoggle', 'toggle']) p.addEventListener(k, e => log.push(k + ':' + e.newState))");
    t.click("btn");
    assert_eq!(t.eval("p.matches(':popover-open')"), "true");
    assert_eq!(t.eval("log.join(' ')"), "beforetoggle:open toggle:open");
    t.click("btn");
    assert_eq!(t.eval("p.matches(':popover-open')"), "false");
    t.click("btn");
    t.click("fora");
    assert_eq!(t.eval("p.matches(':popover-open')"), "false");
    t.click("btn");
    t.key("Escape");
    assert_eq!(t.eval("p.matches(':popover-open')"), "false");
    t.eval("p.popover = 'manual'; p.showPopover()");
    t.click("fora");
    assert_eq!(t.eval("p.togglePopover()"), "false");
    assert_eq!(
        t.eval("(() => { try { fora.showPopover() } catch (e) { return e.name } })()"),
        "NotSupportedError"
    );
    t.click("bd");
    assert_eq!(t.eval("d.open"), "true");
    assert_eq!(t.eval("d.matches(':modal')"), "true");
    assert_eq!(
        t.eval("[getComputedStyle(d).position, getComputedStyle(d, '::backdrop').backgroundColor].join(' ')"),
        "fixed rgba(0, 0, 0, 0.1)"
    );
    // O resto da página fica fora de alcance enquanto ele está aberto.
    assert_eq!(
        t.eval("btn.focus(), document.activeElement === btn"),
        "false"
    );
    t.key("Escape");
    assert_eq!(t.eval("d.open"), "false");
    assert_eq!(t.eval("d.matches(':modal')"), "false");
    assert_eq!(t.eval("document.activeElement.id"), "bd", "o foco volta");
    assert_eq!(
        t.eval("btn.inert = true, btn.focus(), document.activeElement === btn"),
        "false"
    );
}

#[test]
fn atributos_refletidos() {
    let mut t = Tab::new(
        "<a id=a href='/x?y#z' rel='noopener x'>a</a><img id=i><input id=n><div id=d translate=no><b id=b>b</b></div><iframe id=f sandbox='allow-forms'></iframe>",
    );
    for (src, want) in [
        ("i.crossOrigin + ''", "null"),
        ("i.crossOrigin = ''; i.crossOrigin", "anonymous"),
        ("i.crossOrigin = null; i.hasAttribute('crossorigin')", "false"),
        ("i.referrerPolicy = 'Origin'; i.referrerPolicy", "origin"),
        ("i.setAttribute('width', '12px'); i.width", "12"),
        ("n.formMethod = 'zz'; n.formMethod", "get"),
        ("(() => { try { n.maxLength = -3 } catch (e) { return e.name } })()", "IndexSizeError"),
        ("d.popover + ''", "null"),
        ("d.popover = ''; d.popover", "auto"),
        ("b.translate", "false"),
        ("b.spellcheck", "true"),
        ("a.draggable + ' ' + b.draggable", "true false"),
        ("b.contentEditable = 'TRUE'; b.getAttribute('contenteditable')", "true"),
        ("(() => { try { b.contentEditable = 'zz' } catch (e) { return e.name } })()", "SyntaxError"),
        ("a.relList.length + a.relList[1] + a.relList.contains('x')", "2xtrue"),
        ("a.relList === a.relList && a.relList instanceof DOMTokenList", "true"),
        ("a.relList.add('y', 'x'); a.relList.remove('noopener'); a.rel", "x y"),
        ("[...a.relList].join() + a.relList.toggle('y') + a.rel", "x,yfalsex"),
        ("a.relList.supports('noopener')", "true"),
        ("document.querySelector('iframe').sandbox.value + document.querySelector('iframe').sandbox.supports('allow-scripts')", "allow-formstrue"),
        ("a.hash = '#q'; a.pathname = '/w'; a.href", "https://exemplo.test/w?y#q"),
        ("document.createElement('form').action", "https://exemplo.test/pasta/p.html"),
        ("document.createElement('td').noWrap", "false"),
    ] {
        assert_eq!(t.eval(src), want, "{src}");
    }
}

/// Scripts de consentimento guardam `getOwnPropertyDescriptor(window,
/// "document").get` e o chamam depois.
#[test]
fn janela_tem_acessores() {
    let mut t = Tab::new("<p>a</p>");
    for (src, want) in [
        (
            "Object.getOwnPropertyDescriptor(window, 'document').get.call(window) === document",
            "true",
        ),
        (
            "Object.getOwnPropertyDescriptor(window, 'document').get.name",
            "get document",
        ),
        (
            "Object.getOwnPropertyDescriptor(window, 'navigator').get.call(window) === navigator",
            "true",
        ),
        (
            "document = 1; window = 2; document.nodeType + ' ' + (window === self)",
            "9 true",
        ),
        ("typeof document + typeof navigator", "objectobject"),
        ("self = 5; self", "5"),
        ("var screen = 7; screen", "7"),
    ] {
        assert_eq!(t.eval(src), want, "{src}");
    }
}

/// O ponteiro parado sobre uma página que muda troca de elemento, mas não se
/// mexeu: nada de `mousemove`.
#[test]
fn a_still_pointer_does_not_move() {
    let mut t = Tab::new(
        "<style>body{margin:0}div{height:20px}</style><div id=a></div><div id=b></div>\
         <script>var log = [];\
         for (const k of ['pointermove', 'mousemove', 'mouseover'])\
           addEventListener(k, e => log.push(k + ' ' + e.target.id));</script>",
    );
    t.settle();
    t.eval("b.getBoundingClientRect().top");
    t.web.mouse_move(&mut t.page, 5.0, 10.0);
    assert_eq!(
        t.eval("log.splice(0).join()"),
        "mouseover a,pointermove a,mousemove a"
    );
    t.eval("a.style.display = 'none'; b.getBoundingClientRect().top");
    t.web.mouse_move(&mut t.page, 5.0, 10.0);
    assert_eq!(t.eval("log.splice(0).join()"), "mouseover b");
    t.web.mouse_move(&mut t.page, 6.0, 10.0);
    assert_eq!(t.eval("log.splice(0).join()"), "pointermove b,mousemove b");
}
