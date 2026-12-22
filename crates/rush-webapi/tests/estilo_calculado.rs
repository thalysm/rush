//! `getComputedStyle`: valores como o Chrome os serializa (conferidos com o
//! Edge) e recálculo só do que mudou.

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};
use std::sync::Arc;

const URL: &str = "https://exemplo.test/pasta/pagina.html";

struct NoNet;

impl ResourceLoader for NoNet {
    fn fetch(&self, _url: &str) -> Result<Resource, String> {
        Err("sem rede".into())
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

fn page(html: &str) -> (Page, WebRuntime) {
    let mut page = Page::from_html(URL, html, &NoNet);
    let opts = Options {
        log: Some(Box::new(|m| eprintln!("{m}"))),
        ..Options::default()
    };
    let mut web = WebRuntime::new(&mut page, Arc::new(NoNet), opts);
    web.set_image_decoder(Arc::new(rush_image::Decoder));
    (page, web)
}

fn eval(web: &mut WebRuntime, page: &mut Page, src: &str) -> String {
    web.eval(page, src)
        .unwrap_or_else(|e| panic!("eval `{src}` falhou: {e}"))
}

/// `eval` de uma lista de `[expressão, esperado]`.
fn check(html: &str, setup: &str, cases: &[(&str, &str)]) {
    let (mut p, mut w) = page(html);
    eval(&mut w, &mut p, setup);
    for (src, want) in cases {
        assert_eq!(eval(&mut w, &mut p, src), *want, "{src}");
    }
}

/// `cs(el, propriedade, pseudo)`.
const CS: &str = "function cs(el, p, q) { return getComputedStyle(el, q)[p] }";

#[test]
fn atalhos_e_valores_da_cascata() {
    check(
        "<style>body { font: 16px/1.5 'Open Sans', serif; --g: 12px }
         #a { margin: 10px 20px; border: 2px dashed red; background: #eee url(x.png) no-repeat center / cover;
              box-shadow: 0 1px 2px rgba(0,0,0,.5); transition: opacity .3s ease-in-out .1s, transform 1s;
              gap: var(--g); overflow: hidden auto; padding-inline: 4px 8px; transform: translate(10px, 5px) scale(2) }
         div.x { cursor: move } .x { cursor: help }
         #c { animation: gira 2s linear infinite; outline: 1em dotted; margin: 1em 0 }</style>
         <div id=a></div><div id=b class=x></div><div id=c></div><ul><li id=li>",
        CS,
        &[
            ("cs(a, 'margin')", "10px 20px"),
            ("cs(a, 'marginInlineStart')", "20px"),
            ("cs(a, 'padding')", "0px 8px 0px 4px"),
            ("cs(a, 'border')", "2px dashed rgb(255, 0, 0)"),
            ("cs(a, 'borderTopStyle')", "dashed"),
            ("cs(a, 'backgroundImage')", "url(\"https://exemplo.test/pasta/x.png\")"),
            ("cs(a, 'backgroundPosition') + '/' + cs(a, 'backgroundSize')", "50% 50%/cover"),
            ("cs(a, 'boxShadow')", "rgba(0, 0, 0, 0.5) 0px 1px 2px 0px"),
            ("cs(a, 'transitionProperty') + '|' + cs(a, 'transitionDelay')", "opacity, transform|0.1s, 0s"),
            ("cs(a, 'gap')", "12px"),
            ("cs(a, 'overflowX') + cs(a, 'overflowY')", "hiddenauto"),
            ("cs(a, 'transform')", "matrix(2, 0, 0, 2, 10, 5)"),
            // A especificidade vale mais que a ordem.
            ("cs(b, 'cursor')", "move"),
            ("cs(b, 'fontFamily')", "\"Open Sans\", serif"),
            ("cs(b, 'font')", "16px / 24px \"Open Sans\", serif"),
            ("cs(c, 'animationName') + cs(c, 'animationIterationCount')", "girainfinite"),
            ("cs(c, 'outlineWidth')", "16px"),
            ("cs(c, 'minWidth') + cs(c, 'zIndex') + cs(c, 'marginTop')", "0pxauto16px"),
            ("cs(li, 'listStyleType')", "disc"),
            ("getComputedStyle(a).getPropertyValue('--g')", "12px"),
            // A largura é a de antes do `scale(2)`.
            ("parseFloat(cs(a, 'width')) < innerWidth", "true"),
            // Fora do documento não há estilo.
            ("cs(document.createElement('p'), 'display')", ""),
        ],
    );
}

#[test]
fn pseudo_elementos_e_subarvore_escondida() {
    check(
        "<style>#a::before { content: 'md'; color: blue; display: block } #n { display: none; font-size: 20px }
         #n b { font-size: 2em; margin-top: 1em }</style>
         <p id=a>x</p><div id=n><b id=b>y</b></div>",
        CS,
        &[
            ("cs(a, 'content', '::before')", "\"md\""),
            ("cs(a, 'color', ':before') + cs(a, 'display', '::before')", "rgb(0, 0, 255)block"),
            ("cs(a, 'content', '::after')", "none"),
            ("cs(a, 'color', '::nada')", ""),
            ("cs(a, 'content')", "normal"),
            // Dentro de `display: none` cada elemento tem o seu valor.
            ("cs(n, 'display') + cs(b, 'display')", "noneinline"),
            ("cs(b, 'fontSize') + cs(b, 'marginTop')", "40px40px"),
        ],
    );
}

#[test]
fn acompanha_as_mudancas() {
    check(
        "<style>.on { color: red } .g.on p { color: blue } input:focus { color: lime }</style>
         <div id=g class=g><p id=p>x</p></div><i id=i></i><input id=f>",
        CS,
        &[
            ("cs(p, 'color')", "rgb(0, 0, 0)"),
            ("g.classList.add('on'); cs(p, 'color')", "rgb(0, 0, 255)"),
            ("g.classList.remove('on'); cs(p, 'color')", "rgb(0, 0, 0)"),
            ("i.innerHTML = '<b class=on>1</b>'; cs(i.firstChild, 'color')", "rgb(255, 0, 0)"),
            ("i.style.cssText = 'color: green'; cs(i, 'color') + cs(i.firstChild, 'color')", "rgb(0, 128, 0)rgb(255, 0, 0)"),
            ("f.focus(); cs(f, 'color')", "rgb(0, 255, 0)"),
            ("f.blur(); cs(f, 'color')", "rgb(0, 0, 0)"),
            ("document.head.insertAdjacentHTML('beforeend', '<style>p { color: teal }</style>'); cs(p, 'color')", "rgb(0, 128, 128)"),
        ],
    );
}

#[test]
fn listas_de_tokens_sao_a_mesma_interface() {
    check(
        "<link id=l rel='preload x'><p id=p class='a b a'>",
        CS,
        &[
            ("p.classList.length + p.classList[1] + (2 in p.classList)", "2bfalse"),
            ("DOMTokenList.prototype.contains.call(l.relList, 'preload')", "true"),
            ("Object.getOwnPropertyDescriptor(DOMTokenList.prototype, 'length').get.call(l.relList)", "2"),
            ("l.relList.supports('preload')", "true"),
            ("try { p.classList.supports('a') } catch (e) { e.name }", "TypeError"),
            ("[...p.classList.entries()].join('|')", "0,a|1,b"),
        ],
    );
}

#[test]
fn medidas_dos_elementos() {
    check(
        "<style>body { margin: 0 } #r { position: relative; margin: 20px; border: 5px solid; width: 200px; height: 80px }
         #e { width: 50px; height: 20px; border: 2px solid; margin-left: 10px; transform: scale(2) } #f { position: fixed }</style>
         <div id=r><div id=m><div id=e></div></div><span id=s>x</span></div><div id=f></div><p id=p></p>
         <table><tr><td><b id=b>1</b></table>",
        "",
        &[
            // `scale(2)` muda o retângulo na tela, não as medidas do layout.
            ("[e.offsetWidth, e.offsetHeight, e.clientWidth, e.clientHeight].join()", "54,24,50,20"),
            ("Math.round(e.getBoundingClientRect().width)", "108"),
            ("e.offsetParent.id + [e.offsetLeft, e.offsetTop].join()", "r10,0"),
            ("r.offsetParent.tagName + [r.offsetLeft, r.offsetTop].join()", "BODY20,20"),
            ("[r.scrollWidth, r.scrollHeight].join()", "200,80"),
            ("s.clientWidth + '|' + (s.offsetWidth > 0)", "0|true"),
            ("f.offsetParent + '|' + p.offsetParent.tagName + '|' + b.offsetParent.tagName", "null|BODY|TD"),
        ],
    );
}
