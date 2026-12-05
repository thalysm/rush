//! Roda bundles reais com um "navegador de mentira" (window = globalThis,
//! document/localStorage/timers mínimos) e diz até onde cada um chega. Não
//! é o DOM de verdade (isso é o `embed` + rush-dom): serve para achar
//! lacunas do motor em código de produção.
//!
//! Scripts clássicos rodam em ordem num mesmo `Runtime` (como numa página);
//! cada arquivo com `module` no nome é um módulo de entrada, num `Runtime`
//! próprio, com um carregador que acha as dependências no mesmo diretório
//! (pelo nome do arquivo, com ou sem o prefixo `m_`).
//!
//! Uso: `cargo run -p rush-js --release --example bundles -- DIR [URL-base]`

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use rush_js::{resolve_specifier, Root, Runtime, Value};

/// Ambiente mínimo de navegador, em JS.
const PRELUDE: &str = r#"
var window = globalThis;
globalThis.self = globalThis;
globalThis.top = globalThis;
globalThis.parent = globalThis;
globalThis.frames = globalThis;
(function () {
  function EventTarget() { this.__l = {}; }
  EventTarget.prototype.addEventListener = function (t, f) { (this.__l[t] = this.__l[t] || []).push(f); };
  EventTarget.prototype.removeEventListener = function (t, f) {
    var a = this.__l[t]; if (a) { var i = a.indexOf(f); if (i >= 0) a.splice(i, 1); }
  };
  EventTarget.prototype.dispatchEvent = function (e) {
    var a = (this.__l[e.type] || []).slice();
    for (var i = 0; i < a.length; i++) { typeof a[i] === 'function' ? a[i].call(this, e) : a[i].handleEvent(e); }
    return true;
  };
  globalThis.EventTarget = EventTarget;
  globalThis.__l = {};
  globalThis.addEventListener = EventTarget.prototype.addEventListener;
  globalThis.removeEventListener = EventTarget.prototype.removeEventListener;
  globalThis.dispatchEvent = EventTarget.prototype.dispatchEvent;
  function Event(type, init) { this.type = type; this.bubbles = !!(init && init.bubbles); this.defaultPrevented = false; }
  Event.prototype.preventDefault = function () { this.defaultPrevented = true; };
  Event.prototype.stopPropagation = function () {};
  globalThis.Event = Event;
  globalThis.CustomEvent = class CustomEvent extends Event { constructor(t, i) { super(t, i); this.detail = i && i.detail; } };

  function Node() { EventTarget.call(this); this.childNodes = []; this.parentNode = null; }
  Node.prototype = Object.create(EventTarget.prototype);
  Node.prototype.appendChild = function (c) { this.childNodes.push(c); c.parentNode = this; return c; };
  Node.prototype.insertBefore = function (c) { return this.appendChild(c); };
  Node.prototype.removeChild = function (c) { var i = this.childNodes.indexOf(c); if (i >= 0) this.childNodes.splice(i, 1); return c; };
  Node.prototype.contains = function () { return false; };
  Object.defineProperty(Node.prototype, 'firstChild', { get: function () { return this.childNodes[0] || null; } });
  Object.defineProperty(Node.prototype, 'lastChild', { get: function () { return this.childNodes[this.childNodes.length - 1] || null; } });
  globalThis.Node = Node;
  function Element(tag) {
    Node.call(this);
    this.tagName = this.nodeName = String(tag).toUpperCase();
    this.nodeType = 1;
    this.style = {};
    this.attributes = {};
    this.dataset = {};
    this.classList = { add: function () {}, remove: function () {}, contains: function () { return false; }, toggle: function () {} };
    this.ownerDocument = globalThis.document;
    this.namespaceURI = 'http://www.w3.org/1999/xhtml';
  }
  Element.prototype = Object.create(Node.prototype);
  Element.prototype.setAttribute = function (k, v) { this.attributes[k] = String(v); };
  Element.prototype.getAttribute = function (k) { return k in this.attributes ? this.attributes[k] : null; };
  Element.prototype.hasAttribute = function (k) { return k in this.attributes; };
  Element.prototype.removeAttribute = function (k) { delete this.attributes[k]; };
  Element.prototype.querySelector = function () { return null; };
  Element.prototype.querySelectorAll = function () { return []; };
  Element.prototype.getElementsByTagName = function () { return []; };
  Element.prototype.getBoundingClientRect = function () { return { x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 }; };
  Element.prototype.closest = function () { return null; };
  Element.prototype.matches = function () { return false; };
  globalThis.Element = Element;
  globalThis.HTMLElement = Element;
  globalThis.SVGElement = Element;
  ['HTMLIFrameElement', 'HTMLScriptElement', 'HTMLAnchorElement', 'HTMLInputElement', 'HTMLFormElement',
   'HTMLImageElement', 'HTMLButtonElement', 'HTMLDivElement', 'HTMLTemplateElement', 'HTMLStyleElement',
   'HTMLLinkElement', 'HTMLMetaElement', 'HTMLCanvasElement', 'HTMLVideoElement', 'HTMLSelectElement',
   'HTMLTextAreaElement', 'HTMLBodyElement', 'HTMLHtmlElement', 'HTMLDocument', 'Document', 'DocumentFragment',
   'ShadowRoot'].forEach(function (n) { globalThis[n] = Element; });
  function Text(t) { Node.call(this); this.nodeType = 3; this.data = this.textContent = t; }
  Text.prototype = Object.create(Node.prototype);
  globalThis.Text = Text;

  var html = new Element('html'), head = new Element('head'), body = new Element('body');
  html.appendChild(head); html.appendChild(body);
  var document = new Node();
  document.nodeType = 9;
  document.documentElement = html;
  document.head = head;
  document.body = body;
  document.readyState = 'complete';
  document.visibilityState = 'visible';
  document.hidden = false;
  document.cookie = '';
  document.referrer = '';
  document.title = '';
  document.currentScript = null;
  document.createElement = function (t) { return new Element(t); };
  document.createElementNS = function (ns, t) { return new Element(t); };
  document.createTextNode = function (t) { return new Text(t); };
  document.createComment = function (t) { return new Text(t); };
  document.createDocumentFragment = function () { return new Node(); };
  var byId = {};
  document.getElementById = function (id) {
    if (!byId[id]) { byId[id] = new Element('div'); byId[id].id = id; body.appendChild(byId[id]); }
    return byId[id];
  };
  document.querySelector = function () { return null; };
  document.querySelectorAll = function () { return []; };
  document.getElementsByTagName = function (t) { return t === 'head' ? [head] : t === 'body' ? [body] : []; };
  document.getElementsByClassName = function () { return []; };
  globalThis.document = document;
  document.ownerDocument = null;
  document.defaultView = globalThis;
  html.ownerDocument = head.ownerDocument = body.ownerDocument = document;
  Object.defineProperty(Node.prototype, 'textContent', { get: function () { return ''; }, set: function () { this.childNodes = []; }, configurable: true });

  globalThis.location = {
    href: __BASE__, origin: new URL(__BASE__).origin, protocol: 'https:', host: new URL(__BASE__).host,
    hostname: new URL(__BASE__).host, pathname: '/', search: '', hash: '', port: '',
    assign: function () {}, replace: function () {}, reload: function () {},
  };
  globalThis.history = { length: 1, state: null, pushState: function () {}, replaceState: function () {}, back: function () {} };
  globalThis.navigator = { userAgent: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Rush', language: 'pt-BR', languages: ['pt-BR', 'en-US'], onLine: true, cookieEnabled: true, platform: 'Win32', hardwareConcurrency: 4 };
  function Storage() { this.__d = {}; }
  Storage.prototype.getItem = function (k) { return k in this.__d ? this.__d[k] : null; };
  Storage.prototype.setItem = function (k, v) { this.__d[k] = String(v); };
  Storage.prototype.removeItem = function (k) { delete this.__d[k]; };
  Storage.prototype.clear = function () { this.__d = {}; };
  globalThis.localStorage = new Storage();
  globalThis.sessionStorage = new Storage();
  globalThis.innerWidth = 1280; globalThis.innerHeight = 800; globalThis.devicePixelRatio = 1;
  globalThis.screen = { width: 1280, height: 800 };
  globalThis.scrollX = 0; globalThis.scrollY = 0; globalThis.pageYOffset = 0;
  globalThis.scrollTo = function () {};
  globalThis.matchMedia = function (q) { return { matches: false, media: q, addListener: function () {}, removeListener: function () {}, addEventListener: function () {}, removeEventListener: function () {} }; };
  globalThis.getComputedStyle = function () { return { getPropertyValue: function () { return ''; } }; };
  function Observer(cb) { this.cb = cb; }
  Observer.prototype.observe = function () {};
  Observer.prototype.unobserve = function () {};
  Observer.prototype.disconnect = function () {};
  Observer.prototype.takeRecords = function () { return []; };
  globalThis.MutationObserver = Observer;
  globalThis.IntersectionObserver = Observer;
  globalThis.ResizeObserver = Observer;
  globalThis.PerformanceObserver = Observer;
  var t0 = Date.now();
  globalThis.performance = { now: function () { return Date.now() - t0; }, mark: function () {}, measure: function () {}, getEntriesByType: function () { return []; }, timeOrigin: t0 };
  globalThis.requestAnimationFrame = function (f) { return setTimeout(function () { f(performance.now()); }, 16); };
  globalThis.cancelAnimationFrame = function (id) { clearTimeout(id); };
  globalThis.requestIdleCallback = function (f) { return setTimeout(function () { f({ didTimeout: false, timeRemaining: function () { return 50; } }); }, 1); };
  globalThis.cancelIdleCallback = function (id) { clearTimeout(id); };
  globalThis.fetch = function (u) { return Promise.reject(new TypeError('fetch indisponível no harness: ' + u)); };
  globalThis.XMLHttpRequest = function () { this.open = function () {}; this.send = function () {}; this.setRequestHeader = function () {}; };
  globalThis.Image = function () { return new Element('img'); };
  globalThis.crypto = { getRandomValues: function (a) { for (var i = 0; i < a.length; i++) a[i] = (Math.random() * 256) | 0; return a; }, randomUUID: function () { return '00000000-0000-4000-8000-000000000000'; } };
  globalThis.TextEncoder = function TextEncoder() {};
  TextEncoder.prototype.encoding = 'utf-8';
  TextEncoder.prototype.encode = function (s) {
    var e = unescape(encodeURIComponent(String(s === undefined ? '' : s))), a = new Uint8Array(e.length);
    for (var i = 0; i < e.length; i++) a[i] = e.charCodeAt(i);
    return a;
  };
  globalThis.TextDecoder = function TextDecoder() {};
  TextDecoder.prototype.decode = function (a) {
    if (!a) return '';
    var u = new Uint8Array(a.buffer || a, a.byteOffset || 0, a.byteLength), s = '';
    for (var i = 0; i < u.length; i++) s += String.fromCharCode(u[i]);
    try { return decodeURIComponent(escape(s)); } catch (e) { return s; }
  };
  globalThis.btoa = function (s) { return s; };
  globalThis.atob = function (s) { return s; };
})();
"#;

/// URL mínima (só o que o prelúdio usa).
const URL_SHIM: &str = r#"
globalThis.URL = globalThis.URL || function URL(u, base) {
  var s = String(u);
  if (!/^[a-z]+:/i.test(s) && base !== undefined) s = String(base).replace(/\/[^\/]*$/, '/') + s.replace(/^\.\//, '');
  var m = /^([a-z]+:)\/\/([^\/?#]*)([^?#]*)(\?[^#]*)?(#.*)?$/i.exec(s);
  if (!m) throw new TypeError('Invalid URL: ' + s);
  this.href = s; this.protocol = m[1]; this.host = this.hostname = m[2];
  this.origin = m[1] + '//' + m[2]; this.pathname = m[3] || '/'; this.search = m[4] || ''; this.hash = m[5] || '';
  this.searchParams = { get: function () { return null; }, has: function () { return false; } };
  this.toString = function () { return this.href; };
};
"#;

struct Timer {
    id: u32,
    at: f64,
    f: Root,
    args: Vec<Root>,
}

thread_local! {
    static TIMERS: RefCell<(u32, f64, Vec<Timer>)> = const { RefCell::new((0, 0.0, Vec::new())) };
}

fn set_timeout(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let f = args.first().copied().unwrap_or(Value::Undefined);
    let ms = match args.get(1) {
        Some(v) => rt.to_f64(*v).unwrap_or(0.0),
        None => 0.0,
    };
    let fr = rt.root(f);
    let extra: Vec<Root> = args.iter().skip(2).map(|v| rt.root(*v)).collect();
    let id = TIMERS.with(|t| {
        let mut t = t.borrow_mut();
        t.0 += 1;
        let id = t.0;
        let at = t.1 + ms.max(0.0);
        t.2.push(Timer {
            id,
            at,
            f: fr,
            args: extra,
        });
        id
    });
    Ok(Value::Number(id as f64))
}

fn clear_timeout(rt: &mut Runtime, _: Value, args: &[Value]) -> Result<Value, Value> {
    let id = match args.first() {
        Some(v) => rt.to_f64(*v).unwrap_or(-1.0) as u32,
        None => return Ok(Value::Undefined),
    };
    let removed = TIMERS.with(|t| {
        let mut t = t.borrow_mut();
        let pos = t.2.iter().position(|x| x.id == id);
        pos.map(|p| t.2.remove(p))
    });
    if let Some(tm) = removed {
        rt.unroot(tm.f);
        for a in tm.args {
            rt.unroot(a);
        }
    }
    Ok(Value::Undefined)
}

/// Roda os timers pendentes (tempo virtual), até `max` disparos.
fn run_timers(rt: &mut Runtime, max: usize) -> usize {
    let mut n = 0;
    let mut freq: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    while n < max {
        let next = TIMERS.with(|t| {
            let mut t = t.borrow_mut();
            let i = (0..t.2.len()).min_by(|&a, &b| t.2[a].at.total_cmp(&t.2[b].at))?;
            let tm = t.2.remove(i);
            t.1 = t.1.max(tm.at);
            Some(tm)
        });
        let Some(tm) = next else { break };
        let f = rt.rooted(tm.f);
        if n + 200 >= max {
            let d: String = rt.display(f).chars().take(90).collect();
            *freq.entry(d).or_default() += 1;
        }
        let args: Vec<Value> = tm.args.iter().map(|r| rt.rooted(*r)).collect();
        rt.unroot(tm.f);
        for a in tm.args {
            rt.unroot(a);
        }
        if let Err(e) = rt.call(f, Value::Undefined, &args) {
            println!("     erro em timer: {}: {}", e.name, e.message);
        }
        n += 1;
    }
    if n >= max {
        // Laço de timers sem fim: mostra quem mais se reagenda.
        let mut v: Vec<_> = freq.into_iter().collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.1));
        for (d, c) in v.into_iter().take(3) {
            println!("     timer repetido {c}x: {d}");
        }
    }
    n
}

fn new_runtime(base: &str) -> Runtime {
    TIMERS.with(|t| *t.borrow_mut() = (0, 0.0, Vec::new()));
    let mut rt = Runtime::new();
    rt.set_timezone_offset(-180);
    rt.set_console(|_, _| {});
    rt.set_exception_handler(|_, e| println!("     exceção em job: {}: {}", e.name, e.message));
    rt.set_rejection_handler(|rt, _, r| {
        let d = rt.display(r);
        let d: String = d.lines().next().unwrap_or("").chars().take(160).collect();
        println!("     rejeição sem tratamento: {d}");
    });
    let g = rt.global();
    rt.define_function(g, "setTimeout", set_timeout, 2);
    rt.define_function(g, "setInterval", set_timeout, 2);
    rt.define_function(g, "clearTimeout", clear_timeout, 1);
    rt.define_function(g, "clearInterval", clear_timeout, 1);
    rt.eval_script(URL_SHIM, "url-shim.js").expect("url shim");
    let pre = PRELUDE.replace("__BASE__", &format!("{base:?}"));
    if let Err(e) = rt.eval_script(&pre, "prelude.js") {
        panic!("prelúdio: {e}");
    }
    rt
}

fn report(rt: &mut Runtime, label: &str, t: Instant, r: Result<(), rush_js::JsError>) {
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    match r {
        Ok(()) => println!("ok   {label} ({ms:.1} ms)"),
        Err(e) => {
            let at = e
                .stack
                .lines()
                .find(|l| l.trim_start().starts_with("at "))
                .unwrap_or("")
                .trim();
            let msg: String = e.message.chars().take(200).collect();
            println!("ERRO {label} ({ms:.1} ms): {}: {msg} {at}", e.name);
        }
    }
    let _ = rt;
}

fn finish(rt: &mut Runtime) {
    let max = std::env::var("RUSH_TIMERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(5000);
    let fired = run_timers(rt, max);
    rt.run_microtasks();
    // Sonda opcional: `RUSH_PROBE='expr'` mostra o valor no fim.
    if let Ok(expr) = std::env::var("RUSH_PROBE") {
        match rt.eval_script(&expr, "probe.js") {
            Ok(v) => {
                let d = rt.display(v);
                println!("     sonda: {d}");
            }
            Err(e) => println!("     sonda: erro {e}"),
        }
    }
    rt.gc();
    let st = rt.heap_stats();
    if std::env::var("RUSH_BREAKDOWN").is_ok() {
        for (k, v) in rt.heap_breakdown() {
            if k.starts_with('(') {
                println!("       {k:<28} {v:>8}");
            } else {
                println!("       {k:<28} {:>8} KiB", v / 1024);
            }
        }
    }
    println!(
        "     {fired} timers; heap após GC {} KiB ({} objetos, {} strings)",
        st.bytes / 1024,
        st.objects,
        st.strings
    );
}

fn main() {
    let child = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(real_main)
        .expect("thread");
    std::process::exit(child.join().unwrap_or(1));
}

fn real_main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dir) = args.first().map(PathBuf::from) else {
        eprintln!("uso: bundles DIR [URL-base]");
        return 2;
    };
    let base = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "https://example.test/".into());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("diretório")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "js"))
        .filter(|p| !name_of(p).starts_with("m_"))
        .collect();
    files.sort();
    let (modules, scripts): (Vec<_>, Vec<_>) = files
        .into_iter()
        .partition(|p| name_of(p).contains("module"));

    if !scripts.is_empty() {
        println!(
            "== scripts clássicos ({} arquivos, um Runtime)",
            scripts.len()
        );
        let mut rt = new_runtime(&base);
        let t_all = Instant::now();
        for p in &scripts {
            let src = std::fs::read_to_string(p).unwrap_or_default();
            // `document.currentScript` com o `src` (o turbopack lê dele).
            let file = name_of(p);
            let real = file.split_once('_').map_or(file.as_str(), |(_, r)| r);
            let cs = format!(
                "document.currentScript = document.createElement('script');                  document.currentScript.setAttribute('src', {:?});                  document.currentScript.src = {:?};",
                format!("/_next/static/chunks/{real}"),
                format!("{base}_next/static/chunks/{real}")
            );
            rt.eval_script(&cs, "currentScript.js")
                .expect("currentScript");
            let t = Instant::now();
            let r = rt.eval_script(&src, &name_of(p)).map(|_| ());
            report(&mut rt, &name_of(p), t, r);
        }
        finish(&mut rt);
        println!(
            "     total {:.1} ms",
            t_all.elapsed().as_secs_f64() * 1000.0
        );
    }
    for p in &modules {
        println!("== módulo {}", name_of(p));
        let mut rt = new_runtime(&base);
        let d = dir.clone();
        let loaded = Rc::new(RefCell::new(0usize));
        let l2 = loaded.clone();
        rt.set_module_loader(move |spec, referrer| {
            let url = resolve_specifier(spec, referrer);
            let file = url.rsplit('/').next().unwrap_or("").to_string();
            for cand in [format!("m_{file}"), file.clone()] {
                if let Ok(s) = std::fs::read_to_string(d.join(&cand)) {
                    *l2.borrow_mut() += 1;
                    return Ok((url, s));
                }
            }
            Err(format!("arquivo não baixado: {file}"))
        });
        let src = std::fs::read_to_string(p).unwrap_or_default();
        let url = format!("{}assets/{}", base, name_of(p));
        let t = Instant::now();
        let r = rt.eval_module(&url, &src);
        let r = match r {
            Ok(pr) => {
                rt.run_microtasks();
                match rt.promise_result(pr) {
                    Some(Err(e)) => {
                        let d = rt.display(e);
                        Err(rush_js::JsError {
                            name: "Rejeição".into(),
                            message: d.lines().next().unwrap_or("").to_string(),
                            stack: d,
                            value: Value::Undefined,
                        })
                    }
                    _ => Ok(()),
                }
            }
            Err(e) => Err(e),
        };
        report(&mut rt, &name_of(p), t, r);
        println!("     {} módulos carregados do disco", loaded.borrow());
        finish(&mut rt);
    }
    0
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
