//! Quadros vivos (`<iframe>`) de ponta a ponta: o binário `rush --drive`
//! com processos e sandbox de verdade, contra um servidor local visto por
//! duas origens (`127.0.0.1` e `localhost`).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

type Log = Arc<Mutex<Vec<String>>>;

/// Serve `pages` (caminho, cabeçalhos, corpo). No corpo, `@A` é
/// `http://127.0.0.1:porta` e `@B`, `http://localhost:porta`. O registro
/// guarda `caminho cookie`.
fn serve(pages: &'static [(&'static str, &'static str, &'static str)]) -> (String, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log: Log = Arc::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).is_err() {
                    return;
                }
                let mut cookie = String::new();
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some(c) = h.to_ascii_lowercase().strip_prefix("cookie:") {
                        cookie = c.trim().to_string();
                    }
                }
                let path = line.split(' ').nth(1).unwrap_or("/").to_string();
                let bare = path.split('?').next().unwrap_or("/");
                let page = pages.iter().find(|p| p.0 == bare);
                seen.lock().unwrap().push(format!("{path} {cookie}"));
                let (status, head, body) = match page {
                    Some(p) => ("200 OK", p.1, p.2),
                    None => ("404 Not Found", "", "nada"),
                };
                let put = |s: &str| {
                    s.replace("@A", &format!("http://127.0.0.1:{port}"))
                        .replace("@B", &format!("http://localhost:{port}"))
                };
                let (mut head, body) = (put(head), put(body));
                if !head.contains("Content-Type") {
                    head.push_str("Content-Type: text/html; charset=utf-8\r\n");
                }
                if !head.contains("Cache-Control") {
                    head.push_str("Cache-Control: no-store\r\n");
                }
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\n{head}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    (format!("127.0.0.1:{port}"), log)
}

/// Roda um roteiro (ver `isolated/drive.rs`) e devolve o que ele escreveu.
fn drive(name: &str, url: &str, script: &str) -> String {
    let dir = std::env::temp_dir().join(format!("rush-quadros-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("roteiro.txt");
    std::fs::write(&path, script).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_rush"))
        // Perfil descartável: o teste não toca nos dados do usuário.
        .env("RUSH_PROFILE", dir.join("perfil"))
        .env_remove("RUSH_SINGLE_PROCESS")
        .env_remove("RUSH_NO_SANDBOX")
        .env_remove("RUSH_JS")
        .args(["--drive", url])
        .arg(&path)
        .args(["600", "500", "--isolated", "--js"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&o.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&o.stderr);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(o.status.success(), "{name}:\n{stdout}\n{stderr}");
    stdout
}

fn has(out: &str, all: &[&str]) {
    for t in all {
        assert!(out.contains(t), "falta «{t}» em:\n{out}");
    }
}

/// Junta o que acontece na página no título dela.
macro_rules! title_log {
    () => {
        "<script>var l=[];function L(t){l.push(t);document.title=l.join(' ')}\
         onmessage=function(e){L('q:'+e.data)}</script>"
    };
}

/// Um formulário enviado por script ainda durante a carga (o pedido vem como
/// troca, não como visita nova) leva a página, com ou sem roteiro no meio.
#[test]
fn a_form_sent_while_loading_navigates() {
    let (host, _) = serve(&[(
        "/",
        "",
        "<!doctype html><title>x</title><script>
        const n = +new URLSearchParams(location.search).get('n');
        document.title = 'n' + n + '.';
        document.addEventListener('DOMContentLoaded', async () => {
          await 0; if (n >= 25) return;
          document.forms[0].n.value = n + 1; document.forms[0].requestSubmit() })
        </script><form hidden><input name=n></form>",
    )]);
    let script = format!("{}until n25.\ntitle\n", "js 1\n".repeat(12));
    let out = drive("envio", &format!("http://{host}/"), &script);
    has(&out, &["n25."]);
}

#[test]
fn wheel_and_side_buttons_ask_the_page_first() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            concat!(
                "<!doctype html><body style='margin:0;width:1500px;height:3000px'>",
                title_log!(),
                "<div id=mapa style='width:200px;height:200px'></div>
                <iframe src='@B/dentro' style='border:0;display:block;width:300px;height:100px'></iframe>
                <script>
                mapa.addEventListener('wheel',function(e){
                  e.preventDefault();L('mapa:'+e.deltaX+','+e.deltaY+','+e.ctrlKey+','+e.defaultPrevented)});
                addEventListener('wheel',function(e){if(e.target!==mapa)L('w:'+e.deltaX+','+e.deltaY+','+e.deltaMode)});
                addEventListener('scroll',function(){L('em:'+scrollX+','+scrollY)});
                addEventListener('auxclick',function(e){L('aux:'+e.button)});
                mapa.onmouseup=function(e){L('solto:'+e.button);e.preventDefault()};
                L('ok')
                </script>"
            ),
        ),
        ("/dentro", "", "<!doctype html><body style='margin:0'>oi"),
    ]);
    let out = drive(
        "roda",
        &format!("http://{host}/"),
        "until ok
wait 300
move 100 100
wheel 100
until mapa:0,100,false,true
wheel -100 0 ctrl
until mapa:0,-100,true,true
title
move 400 400
wheel 100
until em:0,100
until w:0,100,0
wheel 0 50
until em:50,100
wait 600
wheel -100 0 ctrl
wait 300
bclick 400 400
until aux:3
wait 200
wheel -100 -50
until em:0,0
wait 600
fclick 100 100
until solto:4
wait 200
move 100 250
wheel 100 0 ctrl
wait 400
title
",
    );
    has(
        &out,
        &[
            "janela: Zoom(-100.0)",
            "janela: Side { canceled: false }",
            "janela: Side { canceled: true }",
            // Do quadro, que não tem ouvinte nenhum.
            "janela: Zoom(100.0)",
        ],
    );
    let first = out.lines().find(|l| l.contains("mapa:")).unwrap();
    assert!(
        !first.contains("em:"),
        "rolou apesar do cancelamento: {out}"
    );
    assert_eq!(out.matches("Zoom(-100.0)").count(), 1, "{out}");
}

#[test]
fn messages_input_and_composition_across_origins() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            concat!(
                "<!doctype html><body style='margin:0;height:1500px;background:#fff'>",
                title_log!(),
                "<iframe id=f src='@B/dentro' style='border:0;display:block;width:300px;height:200px'></iframe>
                <input id=depois style='display:block;margin:0;width:200px;height:20px'>
                <div id=cima style='position:absolute;left:200px;top:100px;width:50px;height:50px;background:rgba(255,0,0,.5)'></div>
                <script>
                var f=document.getElementById('f');
                f.onload=function(){L('load-f')};
                addEventListener('load',function(){L('load')});
                cima.onclick=function(){L('p:cima')};
                depois.onfocus=function(){L('p:depois')};
                addEventListener('scroll',function(){if(!window.r){r=1;L('p:rolou')}});
                onmessage=function(e){
                  L('q:'+e.data+(e.origin==='@B'?'':'!ORIGEM')+(e.source===f.contentWindow?'':'!FONTE'));
                  if(e.data==='pronto'){
                    var c=new MessageChannel();c.port1.onmessage=function(m){L('porta:'+m.data)};
                    f.contentWindow.postMessage({n:1},'@B',[c.port2]);
                    f.contentWindow.postMessage('errada','http://outro.test');
                    f.contentWindow.postMessage('errada','@A');
                  }};
                try{f.contentWindow.document;L('ACESSO')}catch(e){L(e.name)}
                </script>"
            ),
        ),
        (
            "/dentro",
            "",
            "<!doctype html><body style='margin:0;background:#0000ff;height:300px'>
             <input id=i style='display:block;margin:0;width:100px;height:20px;border:0'>
             <button id=b style='display:block;margin:0;width:100px;height:20px'>b</button>
             <iframe src='@A/neto' style='position:absolute;left:10px;top:60px;width:50px;height:40px;border:0'></iframe>
             <script>
             function P(t){parent.postMessage(t,'@A')}
             onmessage=function(e){if(e.source!==parent)return P(e.data);P(typeof e.data==='object'?'obj'+e.data.n:e.data);
               if(e.ports[0]){e.ports[0].postMessage('oi');}};
             i.oninput=function(){P('='+i.value)};
             b.onclick=function(e){P('clique'+e.clientX+','+e.clientY+e.isTrusted)};
             onscroll=function(){P('rolou'+scrollY)};
             try{parent.document;P('ACESSO')}catch(e){P('dentro-'+e.name)}
             P('pronto');
             </script>",
        ),
        (
            "/neto",
            "",
            "<body style='margin:0;background:#00ff00'><script>
             parent.postMessage('neto'+(top!==parent)+top.length+(frameElement===null)+location.ancestorOrigins.length,'*')
             </script>",
        ),
    ]);
    let out = drive(
        "entrada",
        &format!("http://{host}/"),
        "until porta:oi
until netotrue1true2
until load-f load
frames
wait 1500
pixel 5 180
pixel 30 80
pixel 220 120
pixel 400 50
click 50 10
type ab
until =ab
click 20 30
until clique20,30true
click 220 120
until p:cima
click 50 10
key Tab
key Tab
until p:depois
move 150 150
wheel 60
until rolou60
wheel 500
until rolou100
wheel 60
until p:rolou
title
",
    );
    has(
        &out,
        &[
            "SecurityError",
            "q:dentro-SecurityError",
            "q:obj1",
            "quadro 2 em 1 300×200 http://localhost:",
            "quadro 3 em 2 50×40 http://127.0.0.1:",
            "pixel 5 180: #0000ff",
            "pixel 30 80: #00ff00",
            "pixel 400 50: #ffffff",
        ],
    );
    // Meio transparente, por cima do quadro azul.
    assert!(
        ["#80007f", "#7f0080", "#80007e", "#7f007f"]
            .iter()
            .any(|c| out.contains(&format!("pixel 220 120: {c}"))),
        "{out}"
    );
    for bad in ["errada", "ACESSO", "!ORIGEM", "!FONTE"] {
        assert!(!out.contains(bad), "«{bad}» em:\n{out}");
    }
}

#[test]
fn frames_come_and_go_and_survive_a_crash() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            concat!(
                "<!doctype html><body style='margin:0;background:#fff'>",
                title_log!(),
                "<script>
                var f=document.createElement('iframe');f.src='@B/a?1';
                f.style='border:0;display:block;width:200px;height:100px';
                f.onload=function(){L('load'+f.src.slice(-1))};
                document.body.append(f);
                onmessage=function(e){
                  L('q:'+e.data);
                  if(e.data==='a?1')setTimeout(function(){f.src='@B/a?2'},50);
                  if(e.data==='a?2'){window.g=document.createElement('iframe');g.src='@B/a?3';g.id='g';g.style='border:0;display:block;width:200px;height:100px';document.body.append(g);}
                  if(e.data==='a?3')setTimeout(function(){var w=g.contentWindow;g.remove();L('fechada:'+w.closed+window.length)},50);
                };
                </script>
                <iframe loading=lazy src='@B/longe' style='position:absolute;top:9000px'></iframe>"
            ),
        ),
        (
            "/a",
            "",
            "<body style='background:#00f'><script>parent.postMessage('a'+location.search,'*')</script>",
        ),
        ("/longe", "", "<script>parent.postMessage('LONGE','*')</script>"),
    ]);
    let out = drive(
        "ciclo",
        &format!("http://{host}/"),
        "until fechada:true2
until load2
wait 400
frames
pixel 100 90
pixel 100 150
kill 2
wait 1500
frames
title
pixel 300 90
",
    );
    has(
        &out,
        &[
            "q:a?1",
            "/a?2\n",
            "pixel 100 90: #0000ff",
            "pixel 100 150: #ffffff",
            "falhou",
            "pixel 300 90: #ffffff",
        ],
    );
    assert!(!out.contains("a?3\n") && !out.contains("LONGE"), "{out}");
    assert_eq!(out.matches("quadro 2 em 1").count(), 2, "{out}");
}

#[test]
fn lazy_frames_open_when_they_get_near() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            concat!(
                "<!doctype html><body style='margin:0;height:20000px'>",
                title_log!(),
                "<iframe loading=lazy src='@B/f?perto'></iframe>
                 <iframe loading=lazy src='@B/f?meio' style='position:absolute;top:6000px'></iframe>
                 <iframe loading=lazy src='@B/f?longe' style='position:absolute;top:15000px'></iframe>
                 <iframe loading=lazy src='@B/f?solto' style='position:absolute;top:18000px' id=solto></iframe>
                 <script>onmessage=function(e){L('q:'+e.data);if(e.data==='?meio')solto.loading='eager'}</script>"
            ),
        ),
        (
            "/f",
            "",
            "<script>parent.postMessage(location.search,'*')</script>",
        ),
    ]);
    let out = drive(
        "lazy",
        &format!("http://{host}/"),
        "until q:?perto
wait 500
title
wheel 5500
until q:?meio
until q:?solto
wait 300
title
",
    );
    let titles: Vec<&str> = out.lines().filter(|l| l.starts_with("título")).collect();
    assert!(!titles[0].contains("meio"), "{out}");
    assert!(!titles[1].contains("longe"), "{out}");
}

#[test]
fn embedding_rules_are_enforced() {
    let ok = "<body><script>parent.postMessage('ok'+location.search,'*')</script>";
    let pages: Vec<(&'static str, &'static str, &'static str)> = vec![
        (
            "/",
            // `file:`: a política deixa, quem recusa é o navegador.
            "Content-Security-Policy: frame-src http: data: file:\r\n",
            concat!(
                "<!doctype html><body>",
                title_log!(),
                "<iframe src='@B/deny?1'></iframe><iframe src='@A/same?2'></iframe>
                 <iframe src='@B/same?3'></iframe><iframe src='@B/anc?4'></iframe>
                 <iframe src='@B/anc2?5'></iframe><iframe src='file:///C:/Windows/win.ini'></iframe>
                 <iframe src='about:config'></iframe><iframe src='@B/livre?8'></iframe>
                 <iframe src='@B/pula?9'></iframe>
                 <script>addEventListener('load',function(){L('load')})</script>"
            ),
        ),
        ("/deny", "X-Frame-Options: DENY\r\n", ok),
        ("/same", "X-Frame-Options: SAMEORIGIN\r\n", ok),
        (
            "/anc",
            "Content-Security-Policy: frame-ancestors 'none'\r\n",
            ok,
        ),
        // Com `frame-ancestors`, o `X-Frame-Options` não vale.
        (
            "/anc2",
            "Content-Security-Policy: frame-ancestors @A\r\nX-Frame-Options: DENY\r\n",
            ok,
        ),
        ("/livre", "", ok),
        ("/pula", "", "<script>location.href='file:///C:/Windows/win.ini';setTimeout(function(){parent.postMessage('fica','*')},500)</script>"),
        (
            "/bloqueia",
            "Content-Security-Policy: frame-src 'self'\r\n",
            concat!(
                "<!doctype html><body>",
                title_log!(),
                "<iframe src='@A/livre?a'></iframe><iframe src='@B/livre?b'></iframe>
                 <script>addEventListener('load',function(){L('load')})</script>"
            ),
        ),
    ];
    let (host, _) = serve(Box::leak(pages.into_boxed_slice()));
    let out = drive(
        "regras",
        &format!("http://{host}/"),
        &format!(
            "until load
until q:fica
wait 300
title
frames
url http://{host}/bloqueia
until load
wait 300
title
"
        ),
    );
    has(&out, &["q:ok?2", "q:ok?5", "q:ok?8", "q:ok?a", "q:fica"]);
    for bad in ["ok?1", "ok?3", "ok?4", "ok?b"] {
        assert!(!out.contains(bad), "«{bad}» em:\n{out}");
    }
    let failed = out.lines().filter(|l| l.contains(" falhou")).count();
    // deny, same de outra origem, frame-ancestors e file:. O que tentou ir
    // a um arquivo ficou onde estava, e `about:config` nem vira quadro.
    assert_eq!(failed, 4, "{out}");
    assert!(!out.contains("about:config"), "{out}");
}

#[test]
fn sandbox_restricts_the_document() {
    let (host, log) = serve(&[
        (
            "/",
            "",
            concat!(
                "<!doctype html><body style='margin:0'>",
                title_log!(),
                "<style>iframe{border:0;display:block;width:200px;height:50px}</style>
                <iframe sandbox src='@B/probe?semjs'></iframe>
                <iframe sandbox='allow-scripts' src='@A/probe?js'></iframe>
                <iframe sandbox='allow-scripts allow-same-origin allow-forms allow-top-navigation-by-user-activation' src='@B/probe?mais'></iframe>
                <iframe src='@B/probe?livre'></iframe>
                <script>addEventListener('load',function(){L('load')})</script>"
            ),
        ),
        (
            "/probe",
            "",
            "<body style='margin:0'><button id=b style='width:100px;height:40px;display:block;margin:0'>x</button><form action=/enviado></form><script>
             var q=location.search.slice(1),r=[q,origin];
             try{localStorage.x=1;r.push('grava')}catch(e){r.push(e.name)}
             try{document.cookie='x=1';r.push('cookie')}catch(e){r.push(e.name)}
             b.onclick=function(){top.location.href='@A/topo?'+q};
             top.location.href='@A/semgesto?'+q;
             if(q!=='livre')document.forms[0].submit();
             parent.postMessage(r.join('|'),'*')</script>",
        ),
        ("/enviado", "", "<script>parent.postMessage('enviado','*')</script>"),
    ]);
    let out = drive(
        "sandbox",
        &format!("http://{host}/"),
        "until load
until q:enviado
wait 300
title
click 50 60
wait 200
click 50 160
wait 300
",
    );
    has(
        &out,
        &[
            "q:js|null|SecurityError|SecurityError",
            &format!("q:mais|http://localhost:{}|grava|cookie", &host[10..]),
            &format!("q:livre|http://localhost:{}|grava|cookie", &host[10..]),
        ],
    );
    assert!(!out.contains("semjs") && !out.contains("semgesto"), "{out}");
    let top: Vec<&str> = out.lines().filter(|l| l.starts_with("topo:")).collect();
    assert_eq!(top, [format!("topo: http://{host}/topo?livre")], "{out}");
    let sent = log
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("/enviado"))
        .count();
    assert_eq!(sent, 1);
}

#[test]
fn dialogs_answer_the_script_and_a_sandboxed_frame_has_none() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            "<body style='margin:0;height:100px' onclick=\"document.title=\
             [alert('a'),confirm('c'),prompt('p','x')].map(String).join('|')\">\
             <iframe src='/f' sandbox='allow-scripts' style='position:absolute;top:200px'\
             onload=\"document.title='pronto'\"></iframe>\
             <script>addEventListener('beforeunload',function(e){alert('sai');e.preventDefault()});\
             onmessage=function(e){document.title=e.data}</script>",
        ),
        (
            "/f",
            "",
            "<body style='margin:0;height:100px' onclick=\"\
             parent.postMessage('quadro '+confirm('f'),'*')\">\
             <script>onload=function(){parent.postMessage('pronto','*')}</script>",
        ),
    ]);
    let out = drive(
        "dialogos",
        &format!("http://{host}/"),
        // O quadro avisa que chegou: um tempo fixo não basta em máquina cheia.
        "until pronto\nleave\n\
         click 50 50\nuntil undefined|false|null\n\
         dialog accept Bia\n\
         click 50 50\nuntil undefined|true|Bia\n\
         click 50 250\nuntil quadro false\n\
         leave\n",
    );
    has(
        &out,
        &[
            "diálogo: Prompt \"p\" cancelado",
            "diálogo: Prompt \"p\" aceito",
        ],
    );
    let left: Vec<&str> = out.lines().filter(|l| l.starts_with("saída")).collect();
    assert_eq!(left, ["saída: livre", "saída: avisa"], "{out}");
    // O quadro preso e o `alert` de quem está saindo não perguntam.
    assert!(!out.contains("\"f\"") && !out.contains("\"sai\""), "{out}");
}

#[test]
fn the_menu_of_a_frame_comes_in_the_page_coordinates() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            "<body style='margin:0'><a href='/fora' style='display:block;height:100px'>x</a>\
             <script>onmessage=function(e){document.title=e.data}</script>\
             <iframe src='@B/f' style='position:absolute;top:200px;left:100px;border:0'></iframe>",
        ),
        (
            "/f",
            "",
            "<body style='margin:0'><a href='/dentro' style='display:block;height:50px'>x</a>\
             <input style='display:block;height:40px;width:100px'>\
             <p id=p style='height:40px;margin:0'>meu</p><script>\
             p.oncontextmenu=function(e){e.preventDefault();parent.postMessage('cancelou','*')};\
             parent.postMessage('pronto','*')\
             </script>",
        ),
    ]);
    let out = drive(
        "menu",
        &format!("http://{host}/"),
        "until pronto\nwait 800\nmenu 20 20\nwait 500\nmenu 120 220\nwait 500\nmenu 120 270\nwait 500\n\
         menu 120 310\nuntil cancelou\n",
    );
    let menus: Vec<&str> = out.lines().filter(|l| l.starts_with("menu em")).collect();
    assert_eq!(menus.len(), 3, "{out}");
    assert!(menus[0].starts_with("menu em 20 20:") && menus[0].contains("/fora"));
    assert!(menus[1].starts_with("menu em 120 220:") && menus[1].contains("/dentro"));
    assert!(menus[2].starts_with("menu em 120 270:") && menus[2].ends_with("campo true"));
}

#[test]
fn links_of_other_programs_ask_and_do_not_navigate() {
    const PAGE: &str = "<body style='margin:0'>\
        <a href='mailto:ana@x.test' style='display:block;height:50px'>x</a>\
        <a href='search-ms:query=x' style='display:block;height:50px'>x</a>\
        <script>parent.postMessage(1,'*')</script>";
    let (host, _) = serve(&[
        (
            "/",
            "",
            "<body style='margin:0'>\
             <script>var n=0;onmessage=function(){if(++n==2)document.title='fica'}</script>\
             <a href='mailto:ana@x.test?subject=oi' style='display:block;height:50px'>x</a>\
             <a href='ms-msdt:/id' style='display:block;height:50px'>x</a>\
             <button onclick=\"open('zoommtg:1')\" style='display:block;height:50px;width:99px'>x</button>\
             <iframe src='@B/f' style='position:absolute;top:200px;left:0;border:0'></iframe>\
             <iframe src='@B/f' sandbox='allow-scripts' style='position:absolute;top:400px;left:0;border:0'></iframe>",
        ),
        ("/f", "", PAGE),
    ]);
    let out = drive(
        "fora",
        &format!("http://{host}/"),
        "until fica\nwait 800\nclick 10 20\nwait 300\nclick 10 70\nwait 300\nclick 10 120\nwait 300\n\
         click 10 220\nwait 500\nclick 10 270\nwait 300\nclick 10 420\nwait 500\ntitle\n",
    );
    let asked: Vec<&str> = out
        .lines()
        .filter(|l| l.starts_with("link de fora"))
        .collect();
    // Nem os recusados nem o quadro com `sandbox` chegam a perguntar.
    let want = [
        "link de fora: mailto:ana@x.test?subject=oi",
        "link de fora: mailto:ana@x.test",
    ];
    assert_eq!(asked, want, "{out}");
    assert!(out.contains("fica"), "a página continua: {out}");
}

#[test]
fn cookies_and_storage_are_separate_by_origin_and_top_site() {
    let (host, log) = serve(&[
        (
            "/",
            "Set-Cookie: deA=1\r\n",
            concat!(
                "<!doctype html><body>",
                title_log!(),
                "<script>localStorage.v=(localStorage.v||'')+'A';L('topo:'+document.cookie+':'+localStorage.v)</script>
                <iframe src='@B/dentro'></iframe><iframe src='@A/mesma'></iframe>
                <script>addEventListener('load',function(){L('load')})</script>"
            ),
        ),
        (
            "/b",
            "Set-Cookie: deB=1\r\nSet-Cookie: lax=1; SameSite=Lax\r\n",
            "<script>localStorage.v='B1';document.title='b:'+document.cookie+':'+localStorage.v</script>",
        ),
        (
            "/dentro",
            "Set-Cookie: posto=1\r\n",
            "<script>var v=localStorage.v;localStorage.v='dentro';document.cookie='js=1';
             parent.postMessage('dentro['+document.cookie+']['+v+']','*')</script>",
        ),
        (
            "/mesma",
            "",
            "<script>parent.postMessage('mesma['+document.cookie+']['+localStorage.v+']','*')</script>",
        ),
    ]);
    let port = &host[10..];
    let out = drive(
        "dados",
        &format!("http://localhost:{port}/b"),
        &format!(
            "until b:
title
url http://{host}/
until load
wait 300
title
url http://localhost:{port}/b
until b:
wait 300
title
"
        ),
    );
    has(
        &out,
        &[
            "b:deB=1; lax=1:B1",
            "topo:deA=1:A",
            // Noutro site, sem os cookies nem o armazenamento de lá.
            "q:dentro[][undefined]",
            // Mesma origem da página: os mesmos dados.
            "q:mesma[deA=1][A]",
        ],
    );
    assert_eq!(out.matches("b:deB=1; lax=1:B1").count(), 2, "{out}");
    let log = log.lock().unwrap();
    assert!(log.iter().any(|l| l == "/dentro "), "{log:?}");
    assert!(log.iter().any(|l| l == "/mesma dea=1"), "{log:?}");
}

const KEEP: &str = "Content-Type: text/css\r\nCache-Control: max-age=600\r\n";

#[test]
fn a_fresh_reload_does_not_use_what_is_stored() {
    let (host, log) = serve(&[
        (
            "/",
            "",
            "<link rel=stylesheet href='/a.css'><iframe src='/f'></iframe>\
             <script>onmessage=function(){document.title='pronto'}</script>",
        ),
        (
            "/f",
            "Cache-Control: max-age=600\r\n",
            "<link rel=stylesheet href='/b.css'><script>onload=function(){parent.postMessage(1,'*')}</script>",
        ),
        ("/a.css", KEEP, "p{color:red}"),
        ("/b.css", KEEP, "p{color:blue}"),
    ]);
    let url = format!("http://{host}/");
    let again = "until pronto\nwait 500\n";
    drive(
        "guardado",
        &url,
        &format!("{again}url {url}\n{again}fresh\n{again}url {url}\n{again}"),
    );
    let log = log.lock().unwrap();
    let count = |p: &str| {
        log.iter()
            .filter(|l| l.split(' ').next() == Some(p))
            .count()
    };
    // Quatro cargas; o que está guardado só é pedido na primeira e na nova.
    assert_eq!(count("/"), 4, "{log:?}");
    for p in ["/a.css", "/f", "/b.css"] {
        assert_eq!(count(p), 2, "{p}: {log:?}");
    }
}

#[test]
fn a_saved_page_is_what_was_on_the_screen() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            "<title>x</title><link rel=stylesheet href='/a.css'><p id=p>antes</p><img src='/i.svg'>\
             <div id=h></div><script>p.textContent='depois';\
             h.attachShadow({mode:'open'}).innerHTML='<b>sombra</b>';\
             var s=new CSSStyleSheet();s.replaceSync('i{color:green}');document.adoptedStyleSheets=[s];\
             document.title='pronto'</script>",
        ),
        ("/a.css", KEEP, "p{background:url(i.svg)}"),
        (
            "/i.svg",
            "Content-Type: image/svg+xml\r\n",
            "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>",
        ),
    ]);
    let dir = std::env::temp_dir().join(format!("rush-salva-pagina-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Minha página.html");
    let url = format!("http://{host}/");
    let script = format!("until pronto\nwait 500\nsave {}\n", file.display());
    drive("salvar", &url, &script);
    let html = std::fs::read_to_string(&file).unwrap();
    has(
        &html,
        &[
            "depois",
            "<template shadowrootmode=\"open\"><b>sombra</b></template>",
            "i{color:green}",
            "src=\"Minha%20p%C3%A1gina_arquivos/",
        ],
    );
    assert!(!html.contains("<script") && !html.contains(&host), "{html}");
    let mut files: Vec<String> = std::fs::read_dir(dir.join("Minha página_arquivos"))
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    let ends: Vec<&str> = files.iter().filter_map(|f| f.split('-').nth(1)).collect();
    assert_eq!(files.len(), 2, "{files:?}");
    assert!(
        ends.contains(&"a.css") && ends.contains(&"i.svg"),
        "{files:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_page_can_keep_a_browser_shortcut() {
    let (host, _) = serve(&[(
        "/",
        "",
        "<script>onkeydown=function(e){if(e.key=='s')e.preventDefault();document.title=e.key};document.title='pronto'</script>",
    )]);
    let url = format!("http://{host}/");
    let script =
        "until pronto\nkey Ctrl+s\nuntil s\nwait 200\nkey Ctrl+o\nuntil o\nwait 200\nkey o\nwait 200\n";
    let out = drive("atalhos", &url, script);
    assert_eq!(out.matches("tecla livre").count(), 1, "{out}");
}

#[test]
fn hints_come_from_what_is_under_the_pointer() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            "<body style='margin:0'><div title='da página' style='height:100px'><b>x</b></div>\
             <div style='height:100px'></div>\
             <iframe src='@B/f' title='quadro' style='border:0'></iframe>\
             <script>onmessage=function(e){document.title=e.data}</script>",
        ),
        (
            "/f",
            "",
            "<body style='margin:0'><p title='do quadro' style='margin:0;height:50px'>x</p>\
             <script>parent.postMessage('pronto','*')</script>",
        ),
    ]);
    let out = drive(
        "dicas",
        &format!("http://{host}/"),
        "until pronto\nwait 300\nmove 50 50\nwait 300\nmove 50 150\nwait 300\n\
         move 50 220\nwait 500\nmove 50 150\nwait 300\n",
    );
    let hints: Vec<&str> = out.lines().filter(|l| l.starts_with("dica")).collect();
    let page = hints.iter().position(|h| *h == "dica [da página]");
    let frame = hints.iter().position(|h| *h == "dica [do quadro]");
    assert!(page.is_some() && page < frame, "{out}");
    assert_eq!(hints.last(), Some(&"dica []"), "{out}");
    assert!(!out.contains("[quadro]"), "{out}");
}

#[test]
fn the_page_chooses_the_pointer() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            "<style>body{margin:0;font:20px/40px sans-serif}div{height:40px}.g{cursor:grab}\
             .g:active{cursor:grabbing}</style><div>texto</div><div class=g><b>x</b></div>\
             <div style='cursor:none'></div><div><a href='/x'>link</a></div>\
             <div style='user-select:none'>texto</div>\
             <div id=t style='cursor:url(x.cur) 2 2,zoom-in'></div><div contenteditable>e</div>\
             <iframe src='@B/f' style='border:0'></iframe>\
             <script>onmessage=function(e){document.title=e.data}</script>",
        ),
        (
            "/f",
            "",
            "<body style='margin:0;height:100px;cursor:not-allowed'>\
             <script>parent.postMessage('pronto','*')</script>",
        ),
    ]);
    let mut script = String::from("until pronto\nwait 300\n");
    for (x, y) in [
        (10, 20),
        (500, 20),
        (10, 60),
        (10, 100),
        (10, 140),
        (10, 180),
        (10, 220),
        (300, 260),
        (10, 300),
    ] {
        script += &format!("js document.title='{x} {y}'\nmove {x} {y}\nwait 250\n");
    }
    // A página muda o ponteiro com ele parado.
    script += "move 10 220\nwait 300\njs t.style.cursor='wait'\nwait 600\n";
    // `:active`, do apertar ao soltar.
    script += "drag 10 60 12 60\nwait 300\n";
    let out = drive("ponteiros", &format!("http://{host}/"), &script);
    let mut seen: Vec<&str> = out
        .lines()
        .filter_map(|l| l.strip_prefix("cursor "))
        .collect();
    seen.dedup();
    let want = [
        "text",
        "default",
        "grab",
        "none",
        "pointer",
        "default",
        "zoom-in",
        "text",
        "default",
        "not-allowed",
        "default",
        "zoom-in",
        "wait",
        "grab",
        "grabbing",
        "grab",
    ];
    assert_eq!(seen, want, "{out}");
}

#[test]
fn drags_cross_frames_and_only_the_target_reads() {
    let (host, _) = serve(&[
        (
            "/",
            "",
            concat!(
                "<!doctype html><body style='margin:0;font:16px/20px Arial'>",
                title_log!(),
                "<div id=a draggable=true style='width:200px;height:40px;background:#08f'>item</div>
                <iframe src='@B/dentro' style='border:0;display:block;width:300px;height:100px'></iframe>
                <div id=z style='width:300px;height:60px'>zona</div>
                <script>
                a.ondragstart=function(e){e.dataTransfer.setData('text/plain','segredo');
                  e.dataTransfer.effectAllowed='copyMove';L('inicio')};
                a.ondragend=function(e){L('fim:'+e.dataTransfer.dropEffect+','+e.dataTransfer.types.length)};
                a.addEventListener('pointercancel',function(){L('cancelou')});
                a.onclick=function(){L('clique')};
                z.ondragover=function(e){e.preventDefault();e.dataTransfer.dropEffect='move'};
                z.ondragleave=function(){L('saiu')};
                z.ondrop=function(e){e.preventDefault();L('z:'+e.dataTransfer.getData('text'));
                  var f=e.dataTransfer.files[0];if(f)f.text().then(function(t){L([f.name,f.type,f.size,t].join(','))})};
                L('ok')
                </script>"
            ),
        ),
        (
            "/dentro",
            "",
            "<!doctype html><body style='margin:0'><div id=d style='width:300px;height:50px'>alvo</div>
                <div id=fora draggable=true style='width:300px;height:50px'>leva</div>
                <script>
                function L(t){parent.postMessage(t,'*')}
                var visto=[];
                d.ondragover=function(e){e.preventDefault();e.dataTransfer.dropEffect='copy';
                  visto=[e.dataTransfer.types.join(),e.dataTransfer.getData('text/plain').length]};
                d.ondrop=function(e){e.preventDefault();var f=e.dataTransfer.files[0];
                  L('d:'+visto.join('/')+'/'+e.dataTransfer.getData('text/plain')+'/'+e.clientX+','+e.clientY+(f?'/'+f.name:''))};
                fora.ondragstart=function(e){e.dataTransfer.setData('text/plain','do-quadro')};
                fora.ondragend=function(e){L('fora:'+e.dataTransfer.dropEffect)};
                L('pronto')
                </script>",
        ),
    ]);
    let dir = std::env::temp_dir().join(format!("rush-soltos-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("nota.txt"), "conteudo").unwrap();
    let file = dir.join("nota.txt");
    let file = file.to_str().unwrap();
    let out = drive(
        "arrastar",
        &format!("http://{host}/"),
        &format!(
            "until ok
until q:pronto
wait 300
move 20 20
down 20 20
move 40 20
until inicio
until cancelou
move 100 60
wait 400
pointer
up 100 60
until q:d:text/plain/0/segredo/100,20
until fim:copy,0
wait 200
click 20 20
until clique
move 20 100
down 20 100
move 40 110
wait 200
move 60 170
wait 300
pointer
up 60 170
until z:do-quadro
until q:fora:move
drag 20 20 60 170
until z:segredo
move 20 20
down 20 20
move 60 170
wait 200
key Escape
until saiu
until fim:none,0
move 70 170
up 70 170
drop 60 170 {file}
until nota.txt,text/plain,8,conteudo
drop 60 60 {file}
until q:d:Files/0//60,20/nota.txt
drop 400 300 {file}
wait 200
title
"
        ),
    );
    let _ = std::fs::remove_dir_all(&dir);
    has(
        &out,
        &[
            "ponteiro: copy",
            "ponteiro: move",
            "soltou: Some(Take(Effects(4)))",
            "soltou: Some(Take(Effects(1)))",
            // Onde ninguém quis, o navegador abre o arquivo.
            "soltou: Some(Unwanted)",
        ],
    );
    assert_eq!(out.matches("nota.txt,").count(), 1, "{out}");
}

#[test]
fn a_click_reaches_what_slid_into_place() {
    let (host, _) = serve(&[(
        "/",
        "",
        concat!(
            "<!doctype html><style>body{margin:0}#m{width:50px;height:20px;overflow:hidden;\
             transition:transform .2s linear}#m.x{transform:translateX(300px)}\
             #b{height:20px}</style><div id=m><div id=b>b</div></div>",
            title_log!(),
            "<script>onclick=e=>L('em:'+(e.target.id||'fora'));\
             ontransitionend=()=>L('parou');setTimeout(()=>m.className='x',100)</script>"
        ),
    )]);
    let out = drive(
        "deslizou",
        &format!("http://{host}/"),
        "until parou
wait 200
click 320 10
until em:b
click 20 10
until em:fora
title
",
    );
    has(&out, &["parou em:b em:fora"]);
}
