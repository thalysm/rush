//! Quadros vivos do lado da página: o que sai para o navegador e o que uma
//! janela vê da outra. O navegador é imitado aqui (as regras de verdade
//! estão em `apps/rush/src/frames.rs`, com testes próprios).

use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_ipc::frames::{
    Allowed, FocusMove, FrameContext, FrameInfo, FrameMessage, FrameOut, FrameRef, FrameSource,
};
use rush_webapi::frames::FrameSelf;
use rush_webapi::{NavRequest, Options, WebRuntime};

struct NullLoader;
impl ResourceLoader for NullLoader {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }
    fn resolve(&self, _: &str, _: &str) -> Option<String> {
        None
    }
}

fn info(id: u32, parent: u32, node: u32, doc: u32, name: &str) -> FrameInfo {
    FrameInfo {
        id,
        parent,
        node,
        doc,
        name: name.into(),
        url: None,
    }
}

fn open(url: &str, html: &str, me: FrameSelf) -> (Page, WebRuntime) {
    let mut page = Page::from_html(url, html, &NullLoader);
    let mut web = WebRuntime::new(
        &mut page,
        Arc::new(NullLoader),
        Options {
            frame: Some(me),
            ..Options::default()
        },
    );
    settle(&mut page, &mut web);
    (page, web)
}

fn settle(page: &mut Page, web: &mut WebRuntime) {
    for _ in 0..4 {
        web.run_tasks(page, Duration::from_millis(100));
        web.run_timers(page);
    }
}

fn inner(id: u32, name: &str, allowed: Allowed, opaque: bool, tree: Vec<FrameInfo>) -> FrameSelf {
    FrameSelf {
        ctx: FrameContext {
            id,
            name: name.into(),
            allowed,
            opaque_origin: opaque,
            ancestors: vec!["https://a.test".into()],
            referrer: "https://a.test/".into(),
        },
        tree,
    }
}

fn eval(page: &mut Page, web: &mut WebRuntime, src: &str) -> String {
    web.eval(page, src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

/// Leva as mensagens de `from` (quadro `id`, documento 1) a `to`.
fn carry(
    from: &mut WebRuntime,
    id: u32,
    origin: &str,
    page: &mut Page,
    to: &mut WebRuntime,
) -> Vec<FrameOut> {
    let mut rest = Vec::new();
    for m in from.take_frame_out() {
        match m {
            FrameOut::Post {
                target_origin,
                data,
                ..
            } => {
                assert!(!target_origin.is_empty());
                to.frame_message(
                    page,
                    &FrameMessage {
                        from: id,
                        doc: 1,
                        origin: origin.into(),
                        data,
                    },
                );
            }
            FrameOut::Port { data, .. } => to.frame_port_message(page, id, 1, &data),
            m => rest.push(m),
        }
    }
    settle(page, to);
    rest
}

#[test]
fn iframes_open_reload_and_close() {
    let (mut page, mut web) = open(
        "https://a.test/dir/",
        "<body><iframe id=um name=x src='../b' sandbox='allow-scripts' allow='camera'></iframe>\
         <iframe id=local></iframe><iframe id=doc srcdoc='<p>oi'></iframe>\
         <iframe id=isolado sandbox srcdoc='<p>oi'></iframe>\
         <script>window.log=[];addEventListener('load',()=>log.push('janela'));\
         for (const f of document.querySelectorAll('iframe')) f.addEventListener('load',()=>log.push(f.id));</script>",
        FrameSelf::root(),
    );
    let out = web.take_frame_out();
    assert_eq!(out.len(), 2, "{out:?}");
    let FrameOut::Open {
        node,
        gen,
        name,
        source,
        sandbox,
        allow,
        ..
    } = &out[0]
    else {
        panic!("{out:?}")
    };
    assert_eq!(
        (name.as_str(), source, sandbox.as_deref(), allow.as_str()),
        (
            "x",
            &FrameSource::Url("https://a.test/b".into()),
            Some("allow-scripts"),
            "camera"
        )
    );
    let FrameOut::Open {
        node: n2,
        gen: g2,
        source: FrameSource::Inline { url, body, .. },
        ..
    } = &out[1]
    else {
        panic!("{out:?}")
    };
    assert_eq!(url, "about:srcdoc");
    assert!(String::from_utf8_lossy(body).ends_with("<p>oi"));
    assert!(page.frames[&rush_dom::NodeId(*node)].live.is_some());
    // O `load` da janela espera os quadros do HTML.
    let log = |page: &mut Page, web: &mut WebRuntime| eval(page, web, "log.join()");
    assert_eq!(log(&mut page, &mut web), "local,doc");
    web.frame_loaded(&mut page, *node, *gen);
    assert_eq!(log(&mut page, &mut web), "local,doc,um");
    web.frame_loaded(&mut page, *n2, *g2);
    assert_eq!(log(&mut page, &mut web), "local,doc,um,isolado,janela");

    // Criado por script, trocado e tirado.
    eval(
        &mut page,
        &mut web,
        "f=document.createElement('iframe');f.src='https://b.test/1';w0=f.contentWindow;\
         document.body.append(f);w1=f.contentWindow;f.src='https://b.test/2';same=w1===f.contentWindow",
    );
    let out = web.take_frame_out();
    assert!(
        matches!(&out[..], [
            FrameOut::Open { source: FrameSource::Url(a), gen: g1, node: n1, .. },
            FrameOut::Open { source: FrameSource::Url(b), gen: g2, node: n2, .. },
        ] if a == "https://b.test/1" && b == "https://b.test/2" && g1 != g2 && n1 == n2),
        "{out:?}"
    );
    assert_eq!(
        eval(
            &mut page,
            &mut web,
            "[w0,same,f.contentDocument,w1.closed].join()"
        ),
        ",true,,false"
    );
    eval(&mut page, &mut web, "f.remove()");
    let out = web.take_frame_out();
    assert!(matches!(&out[..], [FrameOut::Close(_)]), "{out:?}");
    assert_eq!(
        eval(&mut page, &mut web, "''+w1.closed+f.contentWindow"),
        "truenull"
    );
    assert_eq!(page.frames.values().filter(|f| f.live.is_some()).count(), 2);
}

/// `srcdoc` com script vira um quadro com processo e JavaScript; sem script,
/// ou com os scripts proibidos, fica dentro da página.
#[test]
fn srcdoc_with_a_script_is_a_live_frame() {
    let (_, mut web) = open(
        "https://a.test/",
        "<body><iframe srcdoc='<p>oi<SCRIPT>x=1</SCRIPT>'></iframe><iframe srcdoc='<p>oi'></iframe>\
         <iframe sandbox=allow-same-origin srcdoc='<script>x=1</script>'></iframe>",
        FrameSelf::root(),
    );
    let out = web.take_frame_out();
    let [FrameOut::Open {
        source: FrameSource::Inline { url, body, .. },
        ..
    }] = &out[..]
    else {
        panic!("{out:?}")
    };
    assert_eq!(url, "about:srcdoc");
    assert!(String::from_utf8_lossy(body).ends_with("<SCRIPT>x=1</SCRIPT>"));
}

/// `a.click()` baixa, e o arquivo de um `blob:` é o do clique, mesmo que a
/// página revogue a URL em seguida.
#[test]
fn a_click_from_script_downloads() {
    let (mut page, mut web) = open("https://a.test/", "<body>", FrameSelf::root());
    eval(
        &mut page,
        &mut web,
        "a=document.createElement('a');a.download=' notas.csv ';\
         a.href=URL.createObjectURL(new Blob(['a,b'],{type:'text/csv'}));a.click();\
         URL.revokeObjectURL(a.href);a.download='';a.href='https://a.test/x.zip';a.click()",
    );
    let nav = web.take_nav_requests();
    let [NavRequest::Download {
        name,
        made: Some(m),
        ..
    }, NavRequest::Download {
        url,
        name: None,
        made: None,
    }] = &nav[..]
    else {
        panic!("{nav:?}")
    };
    assert_eq!(name.as_deref(), Some("notas.csv"));
    assert_eq!((&m.0[..], m.1.as_str()), (&b"a,b"[..], "text/csv"));
    assert_eq!(url, "https://a.test/x.zip");
}

#[test]
fn messages_and_ports_cross_both_ways() {
    let (mut pa, mut a) = open(
        "https://a.test/",
        "<body><iframe id=f name=dentro src='https://b.test/'></iframe>",
        FrameSelf::root(),
    );
    let node = match &a.take_frame_out()[..] {
        [FrameOut::Open { node, .. }] => *node,
        o => panic!("{o:?}"),
    };
    let tree = |for_a: bool| {
        vec![
            info(1, 0, 0, 1, ""),
            info(2, 1, if for_a { node } else { 0 }, 1, "dentro"),
            info(3, 1, 0, 1, "outro"),
        ]
    };
    a.set_frame_tree(&mut pa, tree(true));
    let (mut pb, mut b) = open(
        "https://b.test/",
        "<body>",
        inner(2, "dentro", Allowed::ALL, false, tree(false)),
    );
    eval(
        &mut pb,
        &mut b,
        "log=[];onmessage=e=>{log.push(e.origin+':'+JSON.stringify(e.data)+':'+(e.source===parent)+':'+e.ports.length);\
         porta=e.ports[0];porta.onmessage=m=>{log.push('porta:'+m.data.n);porta.postMessage([m.data.n+1])};\
         e.source.postMessage('volta', e.origin)}",
    );
    eval(
        &mut pa,
        &mut a,
        "log=[];onmessage=e=>log.push(e.origin+':'+e.data+':'+(e.source===f.contentWindow)+':'+(e.source===frames['dentro'])+':'+(e.source===window[0]));\
         c=new MessageChannel();c.port1.onmessage=m=>log.push('porta:'+m.data);\
         f=document.getElementById('f');f.contentWindow.postMessage({v:[1,new Date(0)]},'https://b.test/x',[c.port2]);c.port1.postMessage({n:41})",
    );
    // O navegador confere a origem pedida: ela vai junto, já limpa.
    for _ in 0..4 {
        carry(&mut a, 1, "https://a.test", &mut pb, &mut b);
        carry(&mut b, 2, "https://b.test", &mut pa, &mut a);
    }
    assert_eq!(
        eval(&mut pb, &mut b, "log.join('|')"),
        "https://a.test:{\"v\":[1,\"1970-01-01T00:00:00.000Z\"]}:true:1|porta:41"
    );
    assert_eq!(
        eval(&mut pa, &mut a, "log.join('|')"),
        "https://b.test:volta:true:true:true|porta:42"
    );
    // Origem errada vai como foi pedida (quem recusa é o navegador); uma
    // que não é endereço é erro na hora.
    eval(
        &mut pa,
        &mut a,
        "f.contentWindow.postMessage(1,'https://outra.test')",
    );
    assert!(matches!(
        &a.take_frame_out()[..],
        [FrameOut::Post { target_origin, to: FrameRef::Node(n), .. }] if target_origin == "https://outra.test" && *n == node
    ));
    assert_eq!(
        eval(
            &mut pa,
            &mut a,
            "try{f.contentWindow.postMessage(1,'nada')}catch(e){e.name}"
        ),
        "SyntaxError"
    );
}

#[test]
fn a_frame_sees_only_the_cross_origin_surface() {
    let tree = vec![
        info(1, 0, 0, 1, ""),
        info(2, 1, 0, 1, "eu"),
        info(3, 1, 0, 1, "a-1"),
    ];
    let (mut page, mut web) = open(
        "https://b.test/",
        "<body>",
        inner(2, "eu", Allowed::SCRIPTS, true, tree),
    );
    for (src, want) in [
        (
            "parent!==window && parent===top && top.top===top && top.parent===top",
            "true",
        ),
        (
            "frameElement===null && window.length===0 && self===window",
            "true",
        ),
        ("document.referrer", "https://a.test/"),
        (
            "name+location.ancestorOrigins[0]+location.ancestorOrigins.length",
            "euhttps://a.test1",
        ),
        (
            "parent.length+':'+(parent.frames['a-1']===parent[1])+':'+(parent[0]===window)",
            "2:true:true",
        ),
        ("parent.frames['a-1'].closed+''+parent.closed", "falsefalse"),
        ("Object.prototype.toString.call(parent)", "[object Object]"),
        (
            "Object.getPrototypeOf(parent)===null && Object.keys(parent).length===0",
            "true",
        ),
        ("'postMessage' in parent", "true"),
    ] {
        assert_eq!(eval(&mut page, &mut web, src), want, "{src}");
    }
    for src in [
        "parent.document",
        "parent.location.href",
        "parent.location.reload()",
        "parent.foo",
        "parent.foo = 1",
        "'document' in parent",
        "delete parent.x",
        "Object.defineProperty(parent,'x',{value:1})",
        "localStorage",
        "sessionStorage",
        "document.cookie",
        "document.cookie='a=b'",
        "parent.eval('1')",
    ] {
        let got = eval(
            &mut page,
            &mut web,
            &format!("try{{{src};'passou'}}catch(e){{e.name}}"),
        );
        assert_eq!(got, "SecurityError", "{src}");
    }
    web.take_frame_out();
    eval(
        &mut page,
        &mut web,
        "top.location='/x';parent.frames['a-1'].location.replace('https://c.test/');\
         a=document.createElement('a');a.href='/y';a.target='a-1';document.body.append(a);a.click();\
         window.open('/z','_parent')",
    );
    let got: Vec<(FrameRef, String, bool)> = web
        .take_frame_out()
        .into_iter()
        .map(|m| match m {
            FrameOut::Navigate {
                to, url, replace, ..
            } => (to, url, replace),
            m => panic!("{m:?}"),
        })
        .collect();
    let id = FrameRef::Id;
    assert_eq!(
        got,
        vec![
            (id(1), "https://b.test/x".into(), false),
            (id(3), "https://c.test/".into(), true),
            (id(3), "https://b.test/y".into(), false),
            (id(1), "https://b.test/z".into(), false),
        ]
    );
    // Sem `allow-popups` nem `allow-forms`.
    assert_eq!(
        eval(&mut page, &mut web, "''+window.open('/n','_blank')"),
        "null"
    );
    eval(
        &mut page,
        &mut web,
        "fm=document.createElement('form');fm.action='/f';document.body.append(fm);fm.submit()",
    );
    assert!(web.take_nav_requests().is_empty());
    assert!(web.take_frame_out().is_empty());
}

#[test]
fn forms_post_with_the_body_and_tab_moves_between_frames() {
    let (mut page, mut web) = open(
        "https://a.test/",
        "<body><form method=post action=/ir><input id=i name=q value='a b'></form>\
         <iframe id=f src='https://b.test/'></iframe><input id=j>",
        FrameSelf::root(),
    );
    web.take_frame_out();
    eval(&mut page, &mut web, "document.forms[0].submit()");
    // A página de cima navega como sempre, sem passar pelos quadros.
    assert!(web.take_frame_out().is_empty());
    match &web.take_nav_requests()[..] {
        [NavRequest::Post { url, body, .. }] => assert_eq!(
            (url.as_str(), &body[..]),
            ("https://a.test/ir", &b"q=a+b"[..])
        ),
        o => panic!("{o:?}"),
    }
    // Um quadro pede ao navegador, que confere o que ele pode.
    let (mut p, mut w) = open(
        "https://b.test/",
        "<body><form method=post action=/ir><input name=q value=c></form>",
        inner(2, "", Allowed::ALL, false, vec![info(1, 0, 0, 1, "")]),
    );
    w.take_frame_out();
    eval(&mut p, &mut w, "document.forms[0].submit()");
    assert!(w.take_nav_requests().is_empty());
    match &w.take_frame_out()[..] {
        [FrameOut::Navigate {
            to: FrameRef::Id(2),
            url,
            post: Some(p),
            ..
        }] => assert_eq!(
            (url.as_str(), &p.body[..]),
            ("https://b.test/ir", &b"q=c"[..])
        ),
        o => panic!("{o:?}"),
    }
    let tab = |page: &mut Page, web: &mut WebRuntime, back: bool| {
        let mods = rush_webapi::Modifiers {
            shift: back,
            ..Default::default()
        };
        web.key(page, "Tab", "Tab", true, mods);
        web.take_frame_out()
    };
    let active = |page: &mut Page, web: &mut WebRuntime| {
        web.eval(page, "document.activeElement.id").unwrap()
    };
    assert!(tab(&mut page, &mut web, false).is_empty());
    assert_eq!(active(&mut page, &mut web), "i");
    let out = tab(&mut page, &mut web, false);
    assert!(
        matches!(&out[..], [FrameOut::Focus { node, enter: Some(false) }] if *node != 0),
        "{out:?}"
    );
    assert_eq!(active(&mut page, &mut web), "f");
    let FrameOut::Focus { node, .. } = out[0] else {
        unreachable!()
    };
    // Saiu do quadro pelo fim: o próximo elemento daqui.
    web.frame_focus(&mut page, FocusMove::After { node, back: false });
    assert_eq!(active(&mut page, &mut web), "j");

    // Dentro de um quadro, a ponta devolve o foco.
    let (mut p, mut w) = open(
        "https://b.test/",
        "<body><input id=a><input id=b>",
        inner(2, "", Allowed::ALL, false, vec![info(1, 0, 0, 1, "")]),
    );
    w.frame_focus(&mut p, FocusMove::Enter { back: true });
    assert_eq!(active(&mut p, &mut w), "b");
    assert!(matches!(
        &tab(&mut p, &mut w, false)[..],
        [FrameOut::TabOut { back: false }]
    ));
}

/// Um documento vazio da mesma origem mora na página: a janela que o script
/// já tinha na mão passa a abrir, com os objetos da linguagem dela.
#[test]
fn a_blank_frame_of_the_same_origin_opens_to_the_page() {
    let (mut page, mut web) = open(
        "https://a.test/",
        "<iframe id=f src=/vazio></iframe><script>
         var w = f.contentWindow, log = [];
         try { w.eval; } catch (e) { log.push(e.name); }
         f.onload = function () { log.push('load ' + typeof w.eval); };
         </script>",
        FrameSelf::root(),
    );
    let (node, gen) = match &web.take_frame_out()[..] {
        [FrameOut::Open { node, gen, .. }] => (*node, *gen),
        o => panic!("{o:?}"),
    };
    let url = "https://a.test/vazio?x=1";
    let html = "<!doctype html><title>nada</title>";
    // A resposta de um pedido antigo não conta.
    web.frame_here(&mut page, node, gen + 9, url, html);
    assert_eq!(eval(&mut page, &mut web, "f.contentDocument"), "null");
    web.frame_here(&mut page, node, gen, url, html);
    web.frame_loaded(&mut page, node, gen);
    settle(&mut page, &mut web);
    for (src, want) in [
        ("log.join()", "SecurityError,load function"),
        ("w.eval('1 + 1')", "2"),
        (
            "w.Array !== Array && w.eval('[]') instanceof w.Array",
            "true",
        ),
        ("f.contentWindow.self === f.contentWindow", "true"),
        (
            "f.contentDocument.title + f.contentDocument.URL",
            "nadahttps://a.test/vazio?x=1",
        ),
        (
            "w.location.href + w.location.pathname",
            "https://a.test/vazio?x=1/vazio",
        ),
        (
            "w.document === f.contentDocument && w.frameElement === f",
            "true",
        ),
        ("w.marca = 7, f.contentWindow.marca", "7"),
        (
            "'marca' in w && Object.keys(w).indexOf('marca') >= 0",
            "true",
        ),
    ] {
        assert_eq!(eval(&mut page, &mut web, src), want, "{src}");
    }
    // Ir para outro endereço fecha de novo.
    eval(&mut page, &mut web, "w.location = '/outro'");
    match &web.take_frame_out()[..] {
        [FrameOut::Navigate { url, .. }] => assert_eq!(url, "https://a.test/outro"),
        o => panic!("{o:?}"),
    }
    eval(&mut page, &mut web, "f.src = 'https://b.test/'");
    assert_eq!(eval(&mut page, &mut web, "f.contentDocument"), "null");
    let shut = "try { w.eval; 'abriu' } catch (e) { e.name }";
    assert_eq!(eval(&mut page, &mut web, shut), "SecurityError");
    eval(&mut page, &mut web, "f.remove()");
    let out = web.take_frame_out();
    assert!(
        matches!(out.last(), Some(FrameOut::Close(n)) if *n == node),
        "{out:?}"
    );
}

/// O que um script põe num quadro vazio aparece nele, e muda com ele.
#[test]
fn what_a_script_builds_inside_a_frame_is_drawn() {
    let (mut page, mut web) = open(
        "https://a.test/",
        "<iframe id=f></iframe><script>f.contentDocument.body.innerHTML = '<b>um</b>';</script>",
        FrameSelf::root(),
    );
    let drawn = |page: &Page| {
        let f = page.frames.values().next().expect("nada no quadro");
        rush_html::serialize_children(&f.doc, rush_dom::NodeId::ROOT)
    };
    assert!(drawn(&page).contains("<b>um</b>"), "{}", drawn(&page));
    let set = "f.contentDocument.querySelector('b').textContent = 'dois'";
    eval(&mut page, &mut web, set);
    settle(&mut page, &mut web);
    assert!(drawn(&page).contains("<b>dois</b>"), "{}", drawn(&page));
    let write = "var d = f.contentDocument; d.open(); d.write('<i>tres</i>'); d.close()";
    eval(&mut page, &mut web, write);
    settle(&mut page, &mut web);
    assert!(drawn(&page).contains("<i>tres</i>"), "{}", drawn(&page));
}
