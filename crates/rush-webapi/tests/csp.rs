//! A política de segurança (CSP) e o `integrity` vistos pela página.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_csp::{Policy, Referrer};
use rush_engine::{Guarded, Page, Request, Resource, ResourceLoader, Response};
use rush_webapi::{Options, WebRuntime};

/// `.js` anota o próprio nome em `window.ran`; o resto é vazio.
#[derive(Default)]
struct Net(Mutex<Vec<String>>);

impl ResourceLoader for Net {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }
    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
    fn request(&self, req: &Request) -> Result<Response, String> {
        self.0.lock().unwrap().push(format!(
            "{} {} {:?} {}",
            req.method,
            req.url,
            req.destination,
            req.asker.referrer.map_or("-", Referrer::name)
        ));
        let name = req.url.rsplit('/').next().unwrap_or("");
        let data = rush_engine::data_url(&req.url);
        let (kind, body) = match name.rsplit_once('.') {
            Some((_, "js")) => ("text/javascript", script(name)),
            Some((_, "css")) => ("text/css", String::new()),
            _ => ("text/plain", "oi".into()),
        };
        Ok(Response {
            url: req.url.clone(),
            status: 200,
            headers: vec![(
                "content-type".into(),
                data.as_ref().map_or(kind.into(), |d| d.0.clone()),
            )],
            body: data.map_or(body.into_bytes(), |d| d.1),
            ..Response::default()
        })
    }
}

fn script(name: &str) -> String {
    format!("(window.ran = window.ran || []).push('{name}');")
}

struct Tab {
    page: Page,
    web: WebRuntime,
    net: Arc<Net>,
}

impl Tab {
    fn open(rules: &[(bool, &str)], html: &str) -> Tab {
        let net = Arc::new(Net::default());
        let rules: Vec<(bool, String)> = rules.iter().map(|(r, p)| (*r, p.to_string())).collect();
        let guard = Guarded::new(net.clone(), Policy::with("https://a.test/", &rules));
        let mut page = Page::from_html("https://a.test/", html, &*guard);
        let web = WebRuntime::new(&mut page, guard, Options::default());
        let mut t = Tab { page, web, net };
        t.settle();
        t
    }

    fn settle(&mut self) {
        // Quieto: a rede parada por várias voltas (a máquina pode estar
        // ocupada).
        let end = Instant::now() + Duration::from_secs(20);
        let mut quiet = 0;
        while quiet < 20 && Instant::now() < end {
            self.web
                .run_tasks(&mut self.page, Duration::from_millis(100));
            self.web.run_timers(&mut self.page);
            quiet = match self.web.network_pending() {
                0 => quiet + 1,
                _ => 0,
            };
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn eval(&mut self, src: &str) -> String {
        self.web
            .eval(&mut self.page, src)
            .unwrap_or_else(|e| panic!("{src}: {e}"))
    }

    fn asked(&self, what: &str) -> bool {
        self.net.0.lock().unwrap().iter().any(|u| u.contains(what))
    }
}

const LISTEN: &str = "window.seen = []; document.addEventListener('securitypolicyviolation', \
    e => seen.push(e.effectiveDirective + ' ' + e.blockedURI + ' ' + e.disposition));";

#[test]
fn only_scripts_with_the_nonce_run() {
    let html = format!(
        "<script nonce=n>{LISTEN} window.ran = ['inline']</script><script>ran.push('mau')</script>\
         <script async></script><script src=fora.js></script><script nonce=n src=dentro.js></script>\
         <body onload=\"ran.push('onload')\"><p id=p onclick=\"ran.push('clique')\">"
    );
    let mut t = Tab::open(&[(false, "script-src 'nonce-n'")], &html);
    assert_eq!(t.eval("ran.join()"), "inline,dentro.js");
    assert!(!t.asked("fora.js"));
    t.eval("p.click(); 0");
    // O `nonce` é de todo elemento, não só de quem carrega código.
    assert_eq!(
        t.eval("p.nonce = 'z'; [p.nonce, p.getAttribute('nonce'), document.scripts[0].nonce, document.createElement('x-y').nonce === '', document.createElementNS('http://www.w3.org/2000/svg', 'g').nonce === ''].join()"),
        "z,z,n,true,true"
    );
    // Criado por script: a mesma regra.
    t.eval(
        "for (const [n, s] of [['', 'x.js'], ['n', 'y.js']]) { const e = document.createElement('script');\
         e.nonce = n; e.src = s; e.onerror = () => ran.push('erro ' + s); document.head.append(e) }\
         const i = document.createElement('script'); i.text = \"ran.push('texto')\"; document.head.append(i);\
         location.href = \"javascript:ran.push('url')\"; 0",
    );
    t.settle();
    assert_eq!(t.eval("ran.join()"), "inline,dentro.js,erro x.js,y.js");
    let seen = t.eval("seen.join('|')");
    for want in [
        "script-src-elem inline enforce",
        "script-src-elem https://a.test/fora.js enforce",
        "script-src-attr inline enforce",
    ] {
        assert!(seen.contains(want), "{want}: {seen}");
    }
}

/// Pré-cargas e folhas postas por script levam o `nonce` do elemento, e a
/// recusada avisa com `error` em vez de ficar esperando.
#[test]
fn links_added_by_script_obey_the_policy() {
    let rules = "script-src 'nonce-n'; style-src 'nonce-n'; img-src 'self'";
    let mut t = Tab::open(
        &[(false, rules)],
        "<script nonce=n>window.ran = []</script>",
    );
    t.eval(
        "for (const [rel, as, href, nonce] of [['stylesheet', '', 'sim.css', 'n'],\
           ['stylesheet', '', 'mau.css', ''], ['preload', 'script', 'https://b.test/mau.js', ''],\
           ['preload', 'style', 'pre.css', 'n']]) {\
           const l = document.createElement('link'); l.rel = rel; if (as) l.as = as; l.nonce = nonce;\
           l.onload = () => ran.push(href + ' load'); l.onerror = () => ran.push(href + ' error');\
           l.href = href; document.head.append(l) }\
         const i = new Image(); i.onload = () => ran.push('img load'); i.onerror = () => ran.push('img error');\
         i.src = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7'; 0",
    );
    t.settle();
    let mut got: Vec<String> = t.eval("ran.join()").split(',').map(String::from).collect();
    got.sort();
    let want = [
        "https://b.test/mau.js error",
        "img error",
        "mau.css error",
        "pre.css load",
        "sim.css load",
    ];
    assert_eq!(got, want);
    assert!(!t.asked("mau"));
}

/// Ler as regras de uma folha aceita não conta como outro pedido, sem nonce.
#[test]
fn rules_of_an_allowed_sheet_can_be_read() {
    let html = format!("<script nonce=n>{LISTEN}</script><link nonce=n rel=stylesheet href=a.css>");
    let rules = "script-src 'nonce-n'; style-src 'nonce-n'";
    let mut t = Tab::open(&[(false, rules)], &html);
    assert_eq!(t.eval("document.styleSheets[0].cssRules.length"), "0");
    t.settle();
    assert_eq!(t.eval("seen.join()"), "");
}

/// `data:` se responde sem rede, mas conta como o que o pediu: script é
/// script, e só `fetch` é conexão.
#[test]
fn data_urls_count_as_what_asks_for_them() {
    let html = "<base href=https://b.test/x/><script nonce=n>window.ran = []</script>\
         <script nonce=n src=\"data:text/javascript,ran.push('sim')\"></script>\
         <script src=\"data:text/javascript,ran.push('mau')\"></script>\
         <link rel=stylesheet href='data:text/css,body{top:5px}'>";
    let rules = "script-src 'nonce-n'; connect-src 'none'; style-src data:; base-uri 'self'";
    let mut t = Tab::open(&[(false, rules)], html);
    assert_eq!(t.eval("ran.join()"), "sim");
    assert_eq!(t.eval("getComputedStyle(document.body).top"), "5px");
    t.eval("fetch('data:,x').then(() => ran.push('mau'), () => ran.push('erro')); 0");
    t.settle();
    assert_eq!(t.eval("ran.join()"), "sim,erro");
    assert_eq!(t.eval("document.baseURI"), "https://a.test/");
    let mut free = Tab::open(&[], "<base href=/x/>");
    assert_eq!(free.eval("document.baseURI"), "https://a.test/x/");
}

#[test]
fn strict_dynamic_trusts_what_a_trusted_script_creates() {
    let html = "<script nonce=n>window.ran = []; const s = document.createElement('script');\
         s.src = 'https://b.test/z.js'; document.head.append(s);\
         document.write('<script src=https://b.test/w.js></scr' + 'ipt>')</script>";
    let mut t = Tab::open(&[(false, "script-src 'nonce-n' 'strict-dynamic'")], html);
    assert_eq!(t.eval("ran.join()"), "z.js");
    assert!(!t.asked("w.js"), "document.write conta como o HTML");
}

#[test]
fn eval_needs_unsafe_eval() {
    let probe = "(() => { const r = []; for (const f of [() => eval('1'), () => (0, eval)('1'),\
         () => new Function('return 1')(), () => Object.getPrototypeOf(function* () {}).constructor('')])\
         try { f(); r.push('ok') } catch (e) { r.push(e.name) } return r.join() })()";
    let run = |rules: &str| {
        let html = format!("<script nonce=n>window.got = {probe}</script>");
        Tab::open(&[(false, rules)], &html).eval("got")
    };
    let no = "EvalError,EvalError,EvalError,EvalError";
    assert_eq!(run("script-src 'nonce-n'"), no);
    assert_eq!(run("script-src 'nonce-n' 'unsafe-eval'"), "ok,ok,ok,ok");
    assert_eq!(run("img-src 'self'"), "ok,ok,ok,ok");
}

#[test]
fn styles_follow_the_policy() {
    let html = "<style>#a { color: rgb(1, 2, 3) }</style><style nonce=n>#a { top: 5px }</style>\
         <p id=a style='left: 7px'>";
    let mut t = Tab::open(&[(false, "style-src 'nonce-n'")], html);
    let css =
        "(() => { const s = getComputedStyle(a); return [s.color, s.top, s.left].join('|') })()";
    assert_eq!(t.eval(css), "rgb(0, 0, 0)|5px|auto");
    t.eval(
        "a.setAttribute('style', 'left: 9px'); const s = document.createElement('style');\
         s.textContent = '#a { color: red }'; document.head.append(s); 0",
    );
    t.settle();
    assert_eq!(t.eval(css), "rgb(0, 0, 0)|5px|auto");
    // O CSSOM não é texto da página: vale.
    t.eval("a.style.left = '4px'; s.nonce = 'n'; s.textContent = '#a { color: rgb(4, 5, 6) }'; 0");
    t.settle();
    assert_eq!(t.eval(css), "rgb(4, 5, 6)|5px|4px");
}

#[test]
fn connections_frames_and_forms_follow_the_policy() {
    let rules = "connect-src 'self'; frame-src 'none'; form-action 'none'; worker-src 'none'; \
         media-src 'none'; report-uri /r";
    let html = format!("<script>{LISTEN}</script><form id=f action=/envia><input name=q></form>");
    let mut t = Tab::open(&[(false, rules)], &html);
    t.eval(
        "window.got = []; const say = n => [() => got.push(n + ' ok'), () => got.push(n + ' erro')];\
         fetch('/x').then(...say('a')); fetch('https://b.test/x').then(...say('b'));\
         fetch(URL.createObjectURL(new Blob(['1']))).then(...say('blob'));\
         new Worker('/w.js').onerror = say('worker')[1];\
         const v = document.createElement('video'); v.onerror = say('video')[1];\
         document.body.append(v); v.src = '/v.mp4';\
         f.submit(); 0",
    );
    t.settle();
    let got = t.eval("got.sort().join()");
    assert_eq!(got, "a ok,b erro,blob erro,video erro,worker erro");
    assert!(!t.asked("b.test") && !t.asked("w.js"));
    assert!(t.web.take_nav_requests().is_empty());
    let seen = t.eval("seen.join('|')");
    for want in ["connect-src", "worker-src", "media-src", "form-action"] {
        assert!(seen.contains(want), "{want}: {seen}");
    }
    assert!(t.asked("POST https://a.test/r"));
}

#[test]
fn requests_say_what_they_are_and_how_much_to_tell() {
    let html =
        "<meta name=referrer content=same-origin><script src=a.js referrerpolicy=origin></script>";
    let mut t = Tab::open(&[], html);
    t.eval(
        "fetch('/1'); fetch('/2', { referrerPolicy: 'unsafe-url' }); fetch('/3', { referrer: '' });\
         const r = new Request('/4', { referrerPolicy: 'origin' }); fetch(new Request(r));\
         new EventSource('https://b.test/5'); 0",
    );
    t.settle();
    for want in [
        "a.js Script origin",
        "/1 Fetch same-origin",
        "/2 Fetch unsafe-url",
        "/3 Fetch no-referrer",
        "/4 Fetch origin",
        "/5 EventSource same-origin",
    ] {
        assert!(t.asked(want), "{want}: {:?}", t.net.0.lock().unwrap());
    }
}

#[test]
fn report_only_warns_and_lets_through() {
    let html = format!("<script>{LISTEN} window.ran = ['inline']</script>");
    let mut t = Tab::open(&[(true, "script-src 'none'")], &html);
    assert_eq!(t.eval("ran.join()"), "inline");
    t.eval("eval('1'); 0");
    t.settle();
    assert!(t.eval("seen.join('|')").contains("eval report"));
}

#[test]
#[cfg(windows)]
fn integrity_is_checked_per_element() {
    let hash = |n: &str| {
        let d = rush_csp::digest(rush_csp::Alg::Sha384, script(n).as_bytes()).unwrap();
        format!("sha384-{d}")
    };
    let html = format!(
        "<script>window.ran = []</script>\
         <script src=a.js integrity='{}'></script>\
         <script src=b.js integrity='{}' onerror=\"ran.push('erro b')\"></script>\
         <script src=b.js></script>",
        hash("a.js"),
        hash("a.js"),
    );
    let mut t = Tab::open(&[], &html);
    assert_eq!(t.eval("ran.join()"), "a.js,erro b,b.js");
    t.eval(&format!(
        "window.got = []; for (const i of ['{}', '{0} sha256-x', 'sha256-x'])\
         fetch('a.js', {{ integrity: i }}).then(() => got.push('ok'), () => got.push('erro')); 0",
        hash("a.js")
    ));
    t.settle();
    assert_eq!(t.eval("got.sort().join()"), "erro,ok,ok");
}

/// Quem busca a mídia é outro processo: a carga leva as regras dela.
#[test]
fn a_media_load_carries_the_rules_of_the_page() {
    let load = |html: &str| {
        let rules = [
            (false, "media-src 'self' https://cdn.test"),
            (false, "img-src 'none'"),
        ];
        let html = format!("<meta name=referrer content=no-referrer>{html}");
        let cmds = Tab::open(&rules, &html).web.take_media_commands();
        cmds.into_iter().find_map(|c| match c.1 {
            rush_webapi::MediaCmd::Load(l) => Some(l),
            _ => None,
        })
    };
    let l = load("<video src=a.mp4></video>").unwrap();
    assert_eq!(l.sources, ["'self' https://cdn.test"]);
    assert_eq!(
        (l.url.as_str(), l.page.as_str()),
        ("https://a.test/a.mp4", "https://a.test/")
    );
    assert_eq!(l.referrer, Referrer::code(Some(Referrer::NoReferrer)));
    assert!(load("<video src=https://fora.test/a.mp4></video>").is_none());
}
