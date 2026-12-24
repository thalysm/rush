//! Interfaces de arquivos, formulários e desempenho, e o que as páginas
//! fazem com elas (cada caso saiu de um site que quebrava).

use rush_engine::{Page, Resource, ResourceLoader};
use rush_webapi::{Options, WebRuntime};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

fn pump(
    web: &mut WebRuntime,
    page: &mut Page,
    mut done: impl FnMut(&mut WebRuntime, &mut Page) -> bool,
) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end && !done(web, page) {
        web.run_tasks(page, Duration::from_millis(20));
        web.run_timers(page);
        web.run_animation_frame(page);
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// `eval` de uma lista de `[expressão, esperado]`.
fn check(html: &str, setup: &str, cases: &[(&str, &str)]) {
    let (mut p, mut w) = page(html);
    eval(&mut w, &mut p, setup);
    for (src, want) in cases {
        assert_eq!(eval(&mut w, &mut p, src), *want, "{src}");
    }
}

#[test]
fn file_list_e_data_transfer() {
    check(
        "<input id=f type=file multiple><input id=t>",
        "globalThis.throwsType = (f) => { try { f(); return 'nada'; } catch (e) { return e.constructor.name; } };
         globalThis.dt = new DataTransfer();
         dt.items.add(new File(['oi'], 'a.txt', { type: 'text/plain', lastModified: 5 }));
         dt.items.add(new File(['tchau'], 'b.bin'));
         dt.setData('Text', 'x'); 0",
        &[
            ("typeof FileList", "function"),
            ("throwsType(() => new FileList())", "TypeError"),
            ("throwsType(() => FileList())", "TypeError"),
            ("String(f.files)", "[object FileList]"),
            ("f.files instanceof FileList && f.files === f.files", "true"),
            ("f.files.length", "0"),
            ("f.files.item(0)", "null"),
            ("t.files", "null"),
            ("throwsType(() => FileList.prototype.length)", "TypeError"),
            ("dt.files instanceof FileList", "true"),
            ("[...dt.files].map(x => x.name).join()", "a.txt,b.bin"),
            ("dt.files[1] === dt.files.item(1)", "true"),
            ("dt.files[2]", "undefined"),
            ("Object.keys(dt.files).join()", "0,1"),
            ("dt.types.join()", "text/plain,Files"),
            ("dt.getData('text/plain') + dt.getData('text') + dt.getData('url')", "xx"),
            ("dt.items[0].kind + dt.items[0].getAsFile().name", "filea.txt"),
            ("f.files = dt.files; f.files === dt.files && f.files[0].lastModified", "5"),
            ("f.value", "C:\\fakepath\\a.txt"),
            ("f.files = null; f.files.length", "2"),
            ("throwsType(() => { f.files = [] })", "TypeError"),
            ("f.value = ''; f.files.length", "0"),
            ("dt.items.remove(0); dt.items.length + ',' + dt.files.length + ',' + dt.files[0].name", "2,1,b.bin"),
            ("dt.effectAllowed = 'copy'; dt.effectAllowed = 'zzz'; dt.effectAllowed", "copy"),
        ],
    );
}

#[test]
fn arquivos_do_input_vao_no_form_data() {
    let (mut p, mut w) = page("<form id=g><input id=f name=arq type=file></form>");
    eval(
        &mut w,
        &mut p,
        "const d = new DataTransfer(); d.items.add(new File(['conteudo'], 'c.txt', { type: 'text/plain' }));
         f.files = d.files; const x = new FormData(g).get('arq');
         x.text().then(t => { globalThis.r = x.name + ':' + x.type + ':' + t; }); 0",
    );
    pump(&mut w, &mut p, |w, p| {
        eval(w, p, "String(globalThis.r)") != "undefined"
    });
    assert_eq!(eval(&mut w, &mut p, "r"), "c.txt:text/plain:conteudo");
}

#[test]
fn fragmento_de_um_intervalo_do_documento() {
    // OneTrust: o fragmento vinha vazio e `querySelectorAll` caía em null.
    check(
        "<div id=a></div>",
        "globalThis.frag = document.createRange().createContextualFragment('<p class=x>1</p><p class=x>2</p>'); 0",
        &[
            ("frag.querySelectorAll('.x').length", "2"),
            ("a.appendChild(frag); a.innerHTML", "<p class=\"x\">1</p><p class=\"x\">2</p>"),
        ],
    );
}

#[test]
fn xhr_tem_os_acessores_no_prototipo() {
    // Os analisadores de tráfego embrulham os acessores do protótipo.
    check(
        "",
        "globalThis.d = (k) => typeof Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, k)?.get; 0",
        &[
            ("['status','response','responseText','responseType','timeout','onreadystatechange'].map(d).join()", "function,function,function,function,function,function"),
            ("const x = new XMLHttpRequest(); x.responseType = 'json'; x.responseType + x.readyState + x.status", "json00"),
            ("Object.keys(new XMLHttpRequest()).length", "0"),
            ("new XMLHttpRequest().upload instanceof XMLHttpRequestUpload", "true"),
        ],
    );
}

#[test]
fn validacao_de_formularios() {
    check(
        "<form id=g><input id=a required><input id=e type=email value='x'><input id=n type=number min=0 max=10 step=5 value=7>\
         <input id=p pattern='[a-z]+' value='AB'><input id=c type=checkbox required><button id=b>ok</button></form>",
        "globalThis.inv = []; document.querySelectorAll('input').forEach(i => i.addEventListener('invalid', () => inv.push(i.id))); 0",
        &[
            ("a.validity.valueMissing && !a.validity.valid && String(a.validity)", "[object ValidityState]"),
            ("e.validity.typeMismatch", "true"),
            ("n.validity.stepMismatch", "true"),
            ("p.validity.patternMismatch", "true"),
            ("c.validity.valueMissing", "true"),
            ("g.checkValidity() + ':' + inv.join()", "false:a,e,n,p,c"),
            ("a.value = 'x'; e.value = 'a@b.co'; n.value = 5; p.value = 'ab'; c.checked = true; g.checkValidity()", "true"),
            ("a.setCustomValidity('ruim'); a.validationMessage + a.checkValidity()", "ruimfalse"),
            ("a.disabled = true; a.willValidate + ',' + g.checkValidity()", "false,true"),
            ("n.stepUp(); n.value", "10"),
            ("n.valueAsNumber", "10"),
        ],
    );
}

#[test]
fn enviar_formulario_invalido_nao_dispara_submit() {
    check(
        "<form id=g><input id=a required><button id=b>ok</button></form>",
        "globalThis.n = 0; g.addEventListener('submit', e => { e.preventDefault(); n++; }); 0",
        &[
            ("b.click(); n", "0"),
            ("document.activeElement === a", "true"),
            ("g.noValidate = true; b.click(); n", "1"),
            (
                "g.noValidate = false; a.value = 'x'; g.requestSubmit(b); n",
                "2",
            ),
        ],
    );
}

#[test]
fn medidas_de_desempenho() {
    let (mut p, mut w) = page("");
    eval(
        &mut w,
        &mut p,
        "globalThis.got = []; new PerformanceObserver((l) => got.push(...l.getEntries().map(e => e.name))).observe({ entryTypes: ['mark', 'measure'] });
         performance.mark('a', { startTime: 10, detail: { k: 1 } }); performance.mark('b', { startTime: 30 }); 0",
    );
    for (src, want) in [
        ("const m = performance.measure('m', 'a', 'b'); m.duration + ',' + (m instanceof PerformanceMeasure)", "20,true"),
        ("performance.getEntriesByName('a')[0].detail.k", "1"),
        ("performance.measure('z', { start: 5, duration: 7 }).duration", "7"),
        ("try { performance.measure('q', 'inexistente') } catch (e) { e.name }", "SyntaxError"),
        ("performance.clearMarks(); performance.getEntriesByType('mark').length", "0"),
        ("performance instanceof Performance && performance instanceof EventTarget", "true"),
    ] {
        assert_eq!(eval(&mut w, &mut p, src), want, "{src}");
    }
    pump(&mut w, &mut p, |w, p| eval(w, p, "got.length") == "4");
    assert_eq!(eval(&mut w, &mut p, "got.join()"), "z,a,m,b");
}

#[test]
fn ocioso_acaba() {
    // `while (prazo.timeRemaining() > 0)` prendia a página para sempre.
    let (mut p, mut w) = page("");
    eval(
        &mut w,
        &mut p,
        "requestIdleCallback((d) => { let n = 0; while (d.timeRemaining() > 0) n++; globalThis.fim = n > 0 && d instanceof IdleDeadline; }); 0",
    );
    pump(&mut w, &mut p, |w, p| {
        eval(w, p, "String(globalThis.fim)") != "undefined"
    });
    assert_eq!(eval(&mut w, &mut p, "fim"), "true");
}

#[test]
fn script_e_imagem_de_url_blob() {
    let (mut p, mut w) = page("<div id=d></div>");
    eval(
        &mut w,
        &mut p,
        "const s = document.createElement('script');
         s.src = URL.createObjectURL(new Blob(['globalThis.rodou = document.currentScript.src.slice(0, 5)'], { type: 'text/javascript' }));
         document.head.append(s);
         const c = document.createElement('canvas'); c.width = 3; c.height = 2;
         c.getContext('2d').fillStyle = '#f00'; c.getContext('2d').fillRect(0, 0, 3, 2);
         c.toBlob((b) => createImageBitmap(b).then((i) => {
           const k = document.createElement('canvas').getContext('2d'); k.drawImage(i, 0, 0);
           globalThis.img = [i.width, i.height, ...k.getImageData(1, 1, 1, 1).data].join();
         }, (e) => { globalThis.img = String(e); })); 0",
    );
    pump(&mut w, &mut p, |w, p| {
        eval(w, p, "String(globalThis.rodou && globalThis.img)") != "undefined"
    });
    assert_eq!(eval(&mut w, &mut p, "rodou"), "blob:");
    assert_eq!(eval(&mut w, &mut p, "img"), "3,2,255,0,0,255");
}

/// `img.onload = () => URL.revokeObjectURL(url)` é o padrão dos sites (as
/// telhas do Google Maps): a imagem já lida continua valendo.
#[test]
fn imagem_sobrevive_ao_revoke_da_url_blob() {
    let (mut p, mut w) = page("");
    eval(
        &mut w,
        &mut p,
        "const c = document.createElement('canvas'); c.width = 3; c.height = 2;
         c.getContext('2d').fillStyle = '#0f0'; c.getContext('2d').fillRect(0, 0, 3, 2);
         globalThis.log = [];
         c.toBlob((b) => {
           const u = URL.createObjectURL(b), i = new Image();
           i.onload = () => {
             URL.revokeObjectURL(u);
             setTimeout(() => {
               const k = document.createElement('canvas').getContext('2d'); k.drawImage(i, 0, 0);
               log.push(i.naturalWidth, ...k.getImageData(1, 1, 1, 1).data);
               const j = new Image(); j.onload = () => log.push('load'); j.onerror = () => log.push('error');
               j.src = URL.createObjectURL(new Blob([], { type: 'image/png' }));
             }, 0);
           };
           i.src = u;
         }); 0",
    );
    pump(&mut w, &mut p, |w, p| eval(w, p, "log.length") == "6");
    assert_eq!(eval(&mut w, &mut p, "log.join()"), "3,0,255,0,255,error");
}

#[test]
fn faixas_de_texto() {
    check(
        "<video id=v><track id=t kind=captions srclang=pt label=PT></video>",
        "globalThis.k = v.addTextTrack('metadata'); k.addCue(new VTTCue(5, 6, 'b')); k.addCue(new VTTCue(1, 2, 'a')); 0",
        &[
            ("v.textTracks.length + v.textTracks[0].label", "2PT"),
            ("t.track === v.textTracks[0] && t.track.cues", "null"),
            ("[...k.cues].map(c => c.text).join()", "a,b"),
            ("k.cues[0].track === k", "true"),
        ],
    );
}

#[test]
fn nenhuma_interface_marca_os_objetos_comuns() {
    // Um `Symbol.toStringTag` no protótipo errado mudava `[object Object]`
    // de tudo, e o `cloneDeep` do lodash devolvia `{}` (login da Netflix).
    check(
        "",
        "",
        &[
            ("Object.prototype.toString.call({})", "[object Object]"),
            ("Object.prototype.toString.call(() => 1)", "[object Function]"),
            ("Object.getOwnPropertySymbols(Object.prototype).length", "0"),
            ("String(history) + String(location instanceof Location)", "[object History]true"),
            ("'use strict'; history.scrollRestoration = 'manual'; history.scrollRestoration = 'x'; history.scrollRestoration", "manual"),
            (
                "Object.getOwnPropertyNames(window).filter(k => /^[A-Z]/.test(k) && k !== 'Object' && window[k]?.prototype === Object.prototype).join()",
                "",
            ),
        ],
    );
}

#[test]
fn codifica_e_decodifica_texto() {
    check(
        "",
        "var b = new TextEncoder().encode('aé🎉'); function erro(f) { try { f() } catch (e) { return e.name } }",
        &[
            ("b instanceof Uint8Array && b.length", "7"),
            // Um caractere partido em três pedaços.
            (
                "var d = new TextDecoder(); d.decode(b.subarray(0, 2), {stream: true}) + '|' + d.decode(b.subarray(2, 5), {stream: true}) + '|' + d.decode(b.subarray(5))",
                "a|é|🎉",
            ),
            ("d.decode(new Uint8Array([97, 195]), {stream: true}) + d.decode()", "a\u{fffd}"),
            ("d.decode(new DataView(b.buffer, 1, 2))", "é"),
            ("d.decode(new Uint8Array([239, 187, 191, 97])).length", "1"),
            ("new TextDecoder('utf-8', {ignoreBOM: true}).decode(new Uint8Array([239, 187, 191, 97])).length", "2"),
            ("erro(() => new TextDecoder('utf-8', {fatal: true}).decode(new Uint8Array([255])))", "TypeError"),
            ("erro(() => new TextDecoder('zz'))", "RangeError"),
            ("erro(() => d.decode('a'))", "TypeError"),
            ("new TextDecoder(' Latin1 ').encoding", "windows-1252"),
            ("new TextDecoder('windows-1251').decode(new Uint8Array([0xcc, 0xe8, 0xf0]))", "Мир"),
            // Um caractere cortado entre dois pedaços.
            ("var d = new TextDecoder('shift_jis'); d.decode(new Uint8Array([0x93, 0xfa, 0x96]), {stream: true}) + '|' + d.decode(new Uint8Array([0x7b]))", "日|本"),
            ("new TextDecoder('utf-16be').decode(new Uint8Array([0, 65]))", "A"),
            ("var u = new Uint8Array(4), r = new TextEncoder().encodeInto('aé🎉', u); [r.read, r.written, u].join()", "2,3,97,195,169,0"),
        ],
    );
}
