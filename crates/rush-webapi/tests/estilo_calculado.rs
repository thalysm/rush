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

struct Mono;

impl rush_gfx::TextMeasurer for Mono {
    fn advance(&self, text: &str, font: &rush_gfx::FontSpec) -> f32 {
        text.chars().count() as f32 * font.size * 0.5
    }

    fn line_metrics(&self, font: &rush_gfx::FontSpec) -> rush_gfx::LineMetrics {
        rush_gfx::LineMetrics {
            ascent: font.size * 0.8,
            descent: font.size * 0.2,
            line_gap: 0.0,
        }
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

/// As palavras-chave de tamanho medem como no Edge.
#[test]
fn tamanhos_pelo_conteudo() {
    let html = "<style>body{margin:0;font:16px serif} .w{width:100px} i{display:inline-block;width:60px;height:10px}</style>
        <div id=ref><i></i><i></i></div>
        <div class=w><div id=a style='width:max-content'><i></i><i></i></div></div>
        <div class=w><div id=b style='width:min-content'><i></i> <i></i></div></div>
        <div class=w><div id=c style='width:fit-content'><i></i> <i></i></div></div>
        <div class=w><div id=d style='min-width:max-content'><i></i><i></i></div></div>
        <div class=w><div id=e style='max-width:min-content'><i></i></div></div>
        <div class=w style='display:flex'><div id=f style='width:stretch;margin:0 5px'><i></i></div></div>
        <div class=w style='position:relative;height:60px'><div id=g style='position:absolute;inset:0;margin:auto;width:fit-content;height:fit-content'><i style='display:block'></i></div></div>
        <div class=w style='height:60px'><div id=h style='height:-webkit-fill-available'></div></div>";
    check(
        html,
        "function q(id) { const r = document.getElementById(id).getBoundingClientRect(); return Math.round(r.width) }
         function v(id) { const e = document.getElementById(id), r = e.getBoundingClientRect(), p = e.parentNode.getBoundingClientRect(); return [r.left, r.top - p.top, r.width, r.height].map(Math.round).join() }",
        &[
            ("q('a')", "120"),
            ("q('b')", "60"),
            ("q('c')", "100"),
            ("q('d')", "120"),
            ("q('e')", "60"),
            ("q('f')", "90"),
            ("v('g')", "20,25,60,10"),
            ("v('h')", "0,0,100,60"),
        ],
    );
}

/// Ler medidas logo depois de mudar a página devolve o valor novo, mesmo
/// várias vezes seguidas.
#[test]
fn medidas_seguem_cada_mudanca() {
    check(
        "<style>body{margin:0} #a{height:10px} .g{height:40px!important} .t{color:red}</style>
         <div id=a></div><div id=b>b</div>",
        "var a = document.getElementById('a'), b = document.getElementById('b'), onde = () => b.getBoundingClientRect().top",
        &[
            ("onde()", "10"),
            ("a.style.height = '20px'; onde()", "20"),
            ("a.style.height = '30px'; b.offsetTop", "30"),
            ("a.className = 'g'; onde()", "40"),
            ("a.className = 't'; onde()", "30"),
            ("b.before(Object.assign(document.createElement('p'), { style: 'margin:0;height:5px' })); onde()", "35"),
            ("a.remove(); onde()", "5"),
        ],
    );
}

/// Sem caixa, `img.width` segue o atributo; `naturalWidth` é o da imagem.
#[test]
fn tamanho_natural_ignora_o_atributo() {
    check(
        "<img id=i width=12 height=7>",
        "var i = document.getElementById('i'), s = Object.assign(new Image(), { width: 30 })",
        &[
            ("i.width + ',' + i.naturalWidth", "12,0"),
            ("i.height + ',' + i.naturalHeight", "7,0"),
            ("s.width + ',' + s.naturalWidth", "30,0"),
        ],
    );
}

/// O estilo calculado mostra o valor do momento da animação.
#[test]
fn estilo_calculado_durante_a_animacao() {
    let (mut p, mut w) = page(
        "<style>@keyframes s { from { opacity: 0 } to { opacity: 1 } }
         #a { animation: s 1s linear }</style><div id=a>x</div>",
    );
    let js = "getComputedStyle(document.getElementById('a')).opacity";
    let mut l = rush_engine::live::Live::new(&p, 400.0, 300.0, &Mono, 0.0);
    let view = rush_gfx::Rect::new(0.0, 0.0, 400.0, 300.0);
    l.frame(&p, 250.0, view, &Mono);
    w.sync_tracks(&mut l, 250.0);
    assert_eq!(eval(&mut w, &mut p, js), "0.25");
    w.sync_tracks(&mut l, 1000.0);
    assert_eq!(eval(&mut w, &mut p, js), "1");
}

/// Filtros de anúncio trocam `contentWindow`/`contentDocument` por versões
/// que leem uma pela outra: as ligações internas não passam por elas.
#[test]
fn propriedades_do_iframe_trocadas_pela_pagina() {
    check(
        "<iframe id=f></iframe>",
        "var P = HTMLIFrameElement.prototype;
         for (const k of ['contentWindow', 'contentDocument']) {
           const get = Object.getOwnPropertyDescriptor(P, k).get;
           Object.defineProperty(P, k, { get() { const v = get.call(this); void (v.document || v.defaultView.document); return v } });
         }
         var f = document.getElementById('f')",
        &[
            ("f.contentWindow.document === f.contentDocument", "true"),
            ("f.contentDocument.defaultView === f.contentWindow", "true"),
        ],
    );
}

#[test]
fn conteineres_valem_na_mesma_leitura() {
    check(
        "<style>.c { container-type: inline-size; width: 400px } .d { container-type: inline-size; width: 50% }
         .c p { width: 50cqi; height: 10px; color: red }
         @container (max-width: 100px) { .d { width: 100% } #q { color: blue } }
         @container (min-width: 300px) { .c p { color: lime } }</style>
         <div class=c id=c><div class=d id=d><p id=p></div><p id=q></div><p id=fora>",
        "",
        &[
            // Medido na primeira leitura, sem nenhum quadro antes.
            ("getComputedStyle(q).color", "rgb(0, 255, 0)"),
            ("p.offsetWidth + ' ' + q.offsetWidth", "100 200"),
            ("c.style.width = '100px'; getComputedStyle(q).color", "rgb(0, 0, 255)"),
            // Contêiner dentro de contêiner: dois níveis na mesma leitura.
            ("d.offsetWidth + ' ' + p.offsetWidth", "100 50"),
            ("getComputedStyle(p).color", "rgb(255, 0, 0)"),
            ("getComputedStyle(c).containerType + getComputedStyle(fora).containerName", "inline-sizenone"),
            ("c.style.containerType = 'normal'; getComputedStyle(q).color", "rgb(255, 0, 0)"),
        ],
    );
}

#[test]
fn conteiner_que_e_item_de_flex_ou_de_grade() {
    check(
        "<style>.c { container-type: inline-size; width: 100px } i { width: 50cqi; display: block }</style>
         <div style='display:grid'><span class=c><i id=a></i></span></div>
         <div style='display:flex'><span class=c><i id=b></i></span></div>
         <span class=c style='float:left'><i id=c></i></span>",
        "",
        &[("[a, b, c].map(x => x.offsetWidth).join()", "50,50,50")],
    );
}

#[test]
fn match_media_com_a_gramatica_inteira() {
    check(
        "<p>",
        "const m = q => matchMedia(q).matches + '|' + matchMedia(q).media",
        &[
            ("m('(min-width:1px)')", "true|(min-width: 1px)"),
            (
                "m('(min-width:9999px) or (min-width:1px)')",
                "true|(min-width: 9999px) or (min-width: 1px)",
            ),
            ("m('not all and (nada:1)')", "false|not all and (nada: 1)"),
            ("m('(1px) and')", "false|not all"),
            ("m('(scripting: enabled)')", "true|(scripting: enabled)"),
            (
                "m('(max-width: calc(1px + 1em * 1000))')",
                "true|(max-width: calc(1px + 1em * 1000))",
            ),
            ("m('')", "true|"),
        ],
    );
}

#[test]
fn valor_invalido_e_recusado() {
    check(
        "<!DOCTYPE html><style id=st>#a { color: red; color: nada; width: 10px; width: 12 }</style>
         <div id=a style='top: 1px; top: x'></div>",
        "var a = document.getElementById('a'), s = a.style;
         function erro(f) { try { f(); return 'passou'; } catch (e) { return e.name; } }",
        &[
            ("getComputedStyle(a).color + getComputedStyle(a).width", "rgb(255, 0, 0)10px"),
            ("s.top", "1px"),
            ("s.width = '5px'; s.width = 'nada'; s.width = '7'; s.width", "5px"),
            ("s.setProperty('width', '1px 2px'); s.setProperty('opa', '1'); s.cssText", "top: 1px; width: 5px;"),
            ("s.setProperty('--x', 'qualquer (coisa)'); s.getPropertyValue('--x')", "qualquer (coisa)"),
            ("s.cssText = 'left: 3px; left: x; -webkit-transform: none'; s.cssText", "left: 3px; transform: none;"),
            ("s.left = ''; s.left", ""),
            ("CSS.supports('display', 'grid') + ' ' + CSS.supports('display', 'nada')", "true false"),
            ("CSS.supports('selector(:has(a))') + ' ' + CSS.supports('selector(:nada)')", "true false"),
            ("CSS.supports('(display: grid) and (not (width: 3))')", "true"),
            ("CSS.supports('--qualquer', 'x')", "true"),
            ("erro(() => document.querySelector('a, :nada'))", "SyntaxError"),
            ("erro(() => a.matches('::nada'))", "SyntaxError"),
            ("erro(() => a.closest('> b'))", "SyntaxError"),
            ("document.querySelector(':visited, ::before') === null", "true"),
            ("st.sheet.insertRule('b { top: 0 }') + erro(() => st.sheet.insertRule('b:nada { top: 0 }'))", "0SyntaxError"),
            ("st.sheet.cssRules[0].selectorText = 'c:nada'; st.sheet.cssRules[0].selectorText", "b"),
            ("st.sheet.insertRule('@font-face { font-family: x; src: url(a.woff2) }'); st.sheet.cssRules[0].style.getPropertyValue('src')", "url(a.woff2)"),
        ],
    );
}

#[test]
fn contas_em_qualquer_propriedade() {
    let cases = [
        ("z-index", "calc(-10)", "-10"),
        ("z-index", "calc(10 * -1)", "-10"),
        ("z-index", "var(--z)", "-3"),
        ("z-index", "max(1, 3)", "3"),
        ("order", "calc(2 + 1)", "3"),
        ("opacity", "calc(1 / 2)", "0.5"),
        ("opacity", "calc(25% * 2)", "0.5"),
        ("flex-grow", "calc(1 + 1)", "2"),
        ("flex-shrink", "calc(0 + 0)", "0"),
        ("font-weight", "calc(500 + 200)", "700"),
        ("column-count", "calc(1 + 1)", "2"),
        ("grid-column-start", "calc(1 + 1)", "2"),
        ("scale", "calc(1 + .5)", "1.5"),
        ("animation-iteration-count", "calc(1 + 1)", "2"),
        ("tab-size", "calc(2*2)", "4"),
        ("width", "round(up, 101px, 25px)", "125px"),
        ("width", "calc(100px * cos(60deg))", "50px"),
        ("width", "mod(18px, 5px)", "3px"),
        ("width", "rem(18px, -5px)", "3px"),
        ("width", "calc(1px * sqrt(pow(3, 2) + pow(4, 2)))", "5px"),
        ("width", "calc(1px * round(exp(log(8))))", "8px"),
        ("margin-top", "calc(sign(-3px) * abs(-7px))", "-7px"),
    ];
    let expr = |(p, v, _): &(&str, &str, &str)| {
        format!(
            "(() => {{ const e = document.createElement('div'); \
             e.style.cssText = '--z:calc(3 * -1);position:relative;{p}:{v}'; document.body.append(e); \
             return getComputedStyle(e).getPropertyValue('{p}') }})()"
        )
    };
    let exprs: Vec<String> = cases.iter().map(expr).collect();
    let pairs: Vec<(&str, &str)> = exprs.iter().zip(&cases).map(|(e, c)| (&**e, c.2)).collect();
    check("<!DOCTYPE html><body>", "", &pairs);
}

#[test]
fn propriedades_registradas() {
    check(
        "<!DOCTYPE html><style>@property --l { syntax: '<length>'; inherits: true; initial-value: 7px }
         @property --c { syntax: '<color>'; inherits: false; initial-value: red }
         @property --i { syntax: '<integer>'; inherits: true; initial-value: 1 }
         @property --livre { syntax: '*'; inherits: false }
         #a { font-size: 20px; --l: 2em; --c: blue; --i: calc(5 / 2); --livre: x }
         #b { font-size: 10px; width: var(--l); --i: azul }
         #d { --l: azul; width: var(--l) }</style>
         <div id=a><div id=b></div></div><div id=d></div>",
        "const v = (e, k) => getComputedStyle(e).getPropertyValue(k);
         const erro = d => { try { CSS.registerProperty(d); return 'ok' } catch (e) { return e.name } }",
        &[
            ("v(a, '--l')", "40px"),
            ("v(b, '--l')", "40px"),
            ("v(b, 'width')", "40px"),
            ("v(d, 'width')", "7px"),
            ("v(a, '--c')", "rgb(0, 0, 255)"),
            ("v(b, '--c')", "rgb(255, 0, 0)"),
            ("v(a, '--i') + v(b, '--i')", "33"),
            ("v(a, '--livre') + '|' + v(b, '--livre')", "x|"),
            ("erro({ name: '--n', syntax: '<length>', inherits: true })", "SyntaxError"),
            ("erro({ name: '--n' })", "TypeError"),
            ("d.style.setProperty('--n', '1em'); erro({ name: '--n', syntax: '<length>', inherits: true, initialValue: '1px' })", "ok"),
            ("v(d, '--n') + v(a, '--n')", "16px1px"),
            ("erro({ name: '--n', inherits: true })", "InvalidModificationError"),
        ],
    );
}

#[test]
fn zoom_aumenta_a_caixa_e_nao_o_valor_lido() {
    check(
        "<!DOCTYPE html><style>html { font-size: 10px } body { margin: 0; line-height: 20px }
         #a { zoom: 2; width: 50px; height: 10px; border: solid 1px; overflow: auto }
         #b { zoom: 150%; width: 2rem; font-size: 1em; height: 2em; margin-left: calc(10% + 5px) }
         #c { zoom: 0; width: 5px }</style>
         <div id=a><div id=b></div><p style='height:50px'></p></div><div id=c></div>",
        "const r = e => e.getBoundingClientRect(); const v = (e, k) => getComputedStyle(e)[k]",
        &[
            ("r(a).width + ',' + r(a).height", "104,24"),
            ("r(b).width + ',' + r(b).height", "60,60"),
            ("r(c).width", "5"),
            (
                "a.offsetWidth + ',' + a.clientHeight + ',' + b.offsetWidth",
                "52,10,20",
            ),
            (
                "v(a, 'width') + v(a, 'borderTopWidth') + v(a, 'lineHeight')",
                "50px1px20px",
            ),
            (
                "v(b, 'width') + v(b, 'fontSize') + v(b, 'height')",
                "20px10px20px",
            ),
            ("a.scrollTop = 7, a.scrollTop", "7"),
            ("v(a, 'zoom') + v(document.body, 'zoom')", "21"),
        ],
    );
}

#[test]
fn rolagem_com_zoom_encaixa_e_respeita_as_margens() {
    check(
        "<!DOCTYPE html><style>body { margin: 0 } .c { zoom: 2; width: 50px; height: 50px; overflow: auto }
         .c div { height: 100px } #s { scroll-snap-type: y mandatory } #s div { scroll-snap-align: start }
         #m { scroll-padding-top: 5px } #d { scroll-margin-top: 10px }</style>
         <div class=c id=s><div></div><div></div><div></div><div></div></div>
         <div class=c id=m><div></div><div></div><div id=d></div><div></div></div>",
        "",
        &[
            ("s.scrollTop = 80, s.scrollTop", "100"),
            ("s.scrollBy(0, 10), s.scrollTop", "200"),
            ("s.scrollTo({ top: 310 }), s.scrollTop", "300"),
            ("s.scrollTo(0, 9999), s.scrollTop", "300"),
            ("m.scrollTo(0, 30), m.scrollBy(0, 12), m.scrollTop", "42"),
            ("d.scrollIntoView(), m.scrollTop", "185"),
        ],
    );
}

#[test]
fn decoracao_do_texto_e_aceita_e_lida() {
    check(
        "<style>#a { zoom: 2; word-spacing: 3px; text-underline-offset: 4px;
         text-decoration: underline wavy 2px; text-align-last: center }</style><p id=a>x</p>",
        "const v = k => getComputedStyle(a)[k]; const ok = (p, x) => CSS.supports(p, x) + ''",
        &[
            ("v('wordSpacing') + v('textUnderlineOffset')", "3px4px"),
            (
                "v('textDecorationThickness') + v('textDecorationStyle')",
                "2pxwavy",
            ),
            ("ok('text-decoration-style', 'wavy')", "true"),
            ("ok('text-decoration', 'underline dotted red 2px')", "true"),
            ("ok('text-decoration-thickness', 'from-font')", "true"),
            (
                "ok('text-underline-offset', '10%') + ok('word-spacing', '-1px')",
                "truetrue",
            ),
            (
                "ok('text-decoration-style', 'zigzag') + ok('word-spacing', 'auto')",
                "falsefalse",
            ),
        ],
    );
}

#[test]
fn propriedade_animada_vale_para_quem_a_usa() {
    let (mut p, mut w) = page(
        "<style>#a { --l: 5 } #b { z-index: var(--l) }</style><div id=a><div id=b></div></div>",
    );
    let read = "getComputedStyle(b).zIndex";
    assert_eq!(eval(&mut w, &mut p, read), "5");
    let start = "window.an = a.animate({ '--l': ['30', '30'] }, 1000); an.pause(); 0";
    eval(&mut w, &mut p, start);
    assert_eq!(eval(&mut w, &mut p, read), "30");
    eval(&mut w, &mut p, "an.cancel(); 0");
    assert_eq!(eval(&mut w, &mut p, read), "5");
}

/// Copiar os estilos de um elemento percorre-os por posição.
#[test]
fn estilos_por_posicao() {
    check(
        "<div id=d style='color:red;top:1px'></div>",
        "var s = d.style, c = getComputedStyle(d)",
        &[
            (
                "[s[0], s[1], s[2], 1 in s, 2 in s].join()",
                "color,top,,true,false",
            ),
            (
                "[...s].join() + '|' + [].slice.call(s).join()",
                "color,top|color,top",
            ),
            ("[...c].length === c.length && c[0] === c.item(0)", "true"),
            (
                "[...c].includes('color') && c[c.length] === undefined",
                "true",
            ),
            (
                "[].map.call(c, k => c.getPropertyValue(k)).includes('rgb(255, 0, 0)')",
                "true",
            ),
            (
                "s.left = '2px'; s[2] + Object.prototype.hasOwnProperty.call(s, 2)",
                "lefttrue",
            ),
        ],
    );
}
