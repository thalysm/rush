//! APIs de plataforma (IndexedDB, Cache API, BroadcastChannel, permissões,
//! armazenamento, visibilidade, tela cheia) com o serviço de verdade
//! (`rush-storage`) ligado direto, sem IPC.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_engine::{Page, Resource, ResourceLoader};
use rush_storage::StorageService;
use rush_webapi::{
    Options, PVal, PermissionKind, PermissionState, PlatformPort, PlatformReply, WebRuntime,
};

struct Stub;
impl ResourceLoader for Stub {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        if url.ends_with("/asset.txt") {
            return Ok(Resource {
                url: url.to_string(),
                status: 200,
                content_type: "text/plain".into(),
                body: b"conteudo".to_vec(),
            });
        }
        Err(format!("stub: {url}"))
    }
    fn resolve(&self, _base: &str, rel: &str) -> Option<String> {
        Some(rel.to_string())
    }
}

/// Porta direta: armazenamento no serviço, o resto registrado.
struct Port {
    svc: Arc<StorageService>,
    client: u64,
    calls: Mutex<Vec<String>>,
    grant: Vec<PermissionKind>,
}

impl PlatformPort for Port {
    fn call(&self, method: &str, args: PVal, reply: PlatformReply) {
        self.calls.lock().unwrap().push(method.to_string());
        if method.starts_with("idb.")
            || method.starts_with("cache.")
            || method.starts_with("bc.")
            || method == "storage.estimate"
            || method == "storage.persisted"
        {
            self.svc.call(self.client, method, args, reply);
        } else if method == "clipboard.read" {
            reply(Ok(PVal::from("da área de transferência")));
        } else {
            reply(Ok(PVal::Null));
        }
    }
    fn permission(
        &self,
        kind: PermissionKind,
        _prompt: bool,
        _gesture: bool,
        reply: Box<dyn FnOnce(PermissionState) + Send>,
    ) {
        reply(if self.grant.contains(&kind) {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        });
    }
}

struct Doc {
    page: Page,
    web: WebRuntime,
    port: Arc<Port>,
}

fn doc(svc: &Arc<StorageService>, client: u64, url: &str, grant: Vec<PermissionKind>) -> Doc {
    let origin = {
        let (scheme, rest) = url.split_once("://").unwrap();
        format!("{scheme}://{}", rest.split('/').next().unwrap())
    };
    let mut page = Page::from_html(url, "<!doctype html><body><div id=v>x</div></body>", &Stub);
    let port = Arc::new(Port {
        svc: svc.clone(),
        client,
        calls: Mutex::new(Vec::new()),
        grant,
    });
    let p2 = port.clone();
    let inbox_slot: Arc<Mutex<Option<Arc<rush_webapi::Inbox>>>> = Arc::new(Mutex::new(None));
    let slot = inbox_slot.clone();
    svc.attach(
        client,
        &origin,
        Arc::new(move |name: &str, data: PVal| {
            if let Some(i) = slot.lock().unwrap().as_ref() {
                i.push_event(name, data);
            }
        }),
    );
    let web = WebRuntime::new(
        &mut page,
        Arc::new(Stub),
        Options {
            platform: Some(p2 as Arc<dyn PlatformPort>),
            ..Options::default()
        },
    );
    *inbox_slot.lock().unwrap() = Some(web.platform_inbox());
    Doc { page, web, port }
}

impl Doc {
    fn eval(&mut self, src: &str) -> String {
        self.web.eval(&mut self.page, src).unwrap()
    }
    /// Roda até `cond` (expressão JS) dar "true".
    fn until(&mut self, cond: &str) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(10) {
            self.web
                .run_tasks(&mut self.page, Duration::from_millis(50));
            self.web.run_timers(&mut self.page);
            if self.eval(cond) == "true" {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }
}

fn svc() -> Arc<StorageService> {
    Arc::new(StorageService::new(None))
}

#[test]
fn indexeddb_upgrade_put_get_index_cursor() {
    let s = svc();
    let mut d = doc(&s, 1, "https://a.test/", vec![]);
    d.eval(
        r#"
        window.log = [];
        const req = indexedDB.open('app', 2);
        req.onupgradeneeded = (e) => {
          log.push('up:' + e.oldVersion + '>' + e.newVersion);
          const db = req.result;
          const os = db.createObjectStore('people', { keyPath: 'id', autoIncrement: true });
          os.createIndex('by_name', 'name', { unique: true });
          os.createIndex('by_tag', 'tags', { multiEntry: true });
          os.put({ name: 'Ana', tags: ['a', 'b'], born: new Date(5), bin: new Uint8Array([1,2,3]), m: new Map([[1, 'x']]) });
          os.put({ name: 'Bia', tags: ['b'] });
          os.put({ id: 10, name: 'Caio', tags: [] });
        };
        req.onsuccess = () => {
          const db = req.result;
          log.push('ok:' + db.version + ':' + [...db.objectStoreNames].join());
          const tx = db.transaction('people', 'readwrite');
          const os = tx.objectStore('people');
          os.add({ name: 'Ana' }).onerror = (e) => { log.push('dup:' + e.target.error.name); e.preventDefault(); };
          os.put({ name: 'Duda', tags: ['b', 'c', 'b'] }).onsuccess = (e) => log.push('key:' + e.target.result);
          os.get(1).onsuccess = (e) => {
            const v = e.target.result;
            log.push('get:' + v.name + ':' + (v.born instanceof Date) + ':' + v.bin[2] + ':' + v.m.get(1));
          };
          os.index('by_name').get('Bia').onsuccess = (e) => log.push('idx:' + e.target.result.id);
          os.index('by_tag').getAllKeys('b').onsuccess = (e) => log.push('multi:' + e.target.result.join());
          os.count().onsuccess = (e) => log.push('count:' + e.target.result);
          const seen = [];
          os.openCursor(IDBKeyRange.lowerBound(2), 'prev').onsuccess = (e) => {
            const c = e.target.result;
            if (c) { seen.push(c.key); c.continue(); } else log.push('cur:' + seen.join());
          };
          tx.oncomplete = () => { log.push('done'); window.fin = true; };
          tx.onerror = () => log.push('txerr');
        };
        req.onerror = () => { log.push('err:' + req.error); window.fin = true; };
        "#,
    );
    assert!(
        d.until("window.fin === true"),
        "{}",
        d.eval("log.join(' | ')")
    );
    let log = d.eval("log.join(' | ')");
    assert_eq!(
        log,
        // O `add` que falhou já tinha consumido a chave 11 do gerador.
        "up:0>2 | ok:2:people | dup:ConstraintError | txerr | key:12 | get:Ana:true:3:x | idx:2 | multi:1,2,12 | count:4 | cur:12,10,2 | done"
    );

    // Outra página da mesma origem vê os dados; outra origem não.
    let mut d2 = doc(&s, 2, "https://a.test/outra", vec![]);
    d2.eval(
        r#"
        window.r = null;
        indexedDB.open('app').onsuccess = (e) => {
          const db = e.target.result;
          db.transaction('people').objectStore('people').getAll().onsuccess = (ev) => {
            r = ev.target.result.map(p => p.name).join(); db.close();
          };
        };
        indexedDB.databases().then(l => window.dbs = JSON.stringify(l));
        "#,
    );
    assert!(d2.until("window.r !== null && window.dbs !== undefined"));
    assert_eq!(d2.eval("r"), "Ana,Bia,Caio,Duda");
    assert_eq!(d2.eval("dbs"), r#"[{"name":"app","version":2}]"#);
    let mut d3 = doc(&s, 3, "https://b.test/", vec![]);
    d3.eval("indexedDB.databases().then(l => window.n = l.length)");
    assert!(d3.until("window.n === 0"));
}

#[test]
fn indexeddb_versionchange_blocked_and_abort() {
    let s = svc();
    let mut a = doc(&s, 1, "https://a.test/", vec![]);
    a.eval(
        r#"
        window.ev = [];
        const r = indexedDB.open('db', 1);
        r.onupgradeneeded = () => r.result.createObjectStore('s');
        r.onsuccess = () => { window.db = r.result; db.onversionchange = (e) => ev.push('vc:' + e.oldVersion + '>' + e.newVersion); };
        "#,
    );
    assert!(a.until("window.db !== undefined"));
    let mut b = doc(&s, 2, "https://a.test/", vec![]);
    b.eval(
        r#"
        window.ev = [];
        const r = indexedDB.open('db', 2);
        r.onblocked = (e) => ev.push('blocked:' + e.oldVersion + '>' + e.newVersion);
        r.onupgradeneeded = (e) => {
          ev.push('up');
          r.result.createObjectStore('t');
          r.transaction.abort();
        };
        r.onerror = (e) => { ev.push('err:' + r.error.name); e.preventDefault(); window.fin = true; };
        r.onsuccess = () => { ev.push('ok?'); window.fin = true; };
        "#,
    );
    // B fica bloqueado até A fechar.
    for _ in 0..20 {
        a.web.run_tasks(&mut a.page, Duration::from_millis(5));
        b.web.run_tasks(&mut b.page, Duration::from_millis(5));
    }
    assert_eq!(a.eval("ev.join()"), "vc:1>2");
    assert_eq!(b.eval("ev.join()"), "blocked:1>2");
    a.eval("db.close()");
    for _ in 0..5 {
        a.web.run_tasks(&mut a.page, Duration::from_millis(5));
    }
    assert!(b.until("window.fin === true"), "{}", b.eval("ev.join()"));
    assert_eq!(b.eval("ev.join()"), "blocked:1>2,up,err:AbortError");
    // A versão não mudou e o depósito criado foi desfeito.
    b.eval(
        "indexedDB.open('db').onsuccess = (e) => { const db = e.target.result; window.v = db.version + ':' + [...db.objectStoreNames].join(); }",
    );
    assert!(b.until("window.v !== undefined"));
    assert_eq!(b.eval("v"), "1:s");
}

#[test]
fn indexeddb_promise_chains_keep_transaction_alive() {
    // O padrão da biblioteca `idb`: await entre pedidos da mesma transação.
    let s = svc();
    let mut d = doc(&s, 1, "https://a.test/", vec![]);
    d.eval(
        r#"
        const p = (r) => new Promise((res, rej) => { r.onsuccess = () => res(r.result); r.onerror = () => rej(r.error); });
        (async () => {
          const o = indexedDB.open('kv', 1);
          o.onupgradeneeded = () => o.result.createObjectStore('keyval');
          const db = await p(o);
          const tx = db.transaction('keyval', 'readwrite');
          const st = tx.objectStore('keyval');
          await p(st.put('v1', 'k1'));
          const v = await p(st.get('k1'));
          await p(st.put(v + '!', 'k2'));
          await new Promise(r => tx.oncomplete = r);
          const keys = await p(db.transaction('keyval').objectStore('keyval').getAllKeys());
          window.out = keys.join() + '=' + v;
          // Fora da transação: TransactionInactiveError.
          const st2 = db.transaction('keyval').objectStore('keyval');
          await new Promise(r => setTimeout(r, 5));
          try { st2.get('k1'); window.late = 'sem erro'; } catch (e) { window.late = e.name; }
        })().catch(e => window.out = 'erro: ' + e);
        "#,
    );
    assert!(
        d.until("window.late !== undefined || (window.out || '').startsWith('erro')"),
        "{}",
        d.eval("String(window.out)")
    );
    assert_eq!(d.eval("out"), "k1,k2=v1");
    assert_eq!(d.eval("late"), "TransactionInactiveError");
}

#[test]
fn cache_api_put_match_keys_delete() {
    let s = svc();
    let mut d = doc(&s, 1, "https://a.test/", vec![]);
    d.eval(
        r#"
        (async () => {
          const c = await caches.open('v1');
          await c.put('/a', new Response('olá', { headers: { 'content-type': 'text/plain' } }));
          await c.put(new Request('/b?x=1'), new Response(new Uint8Array([1, 2])));
          const r = await c.match('/a');
          const t = await r.text();
          const miss = await c.match('/b');
          const loose = await c.match('/b', { ignoreSearch: true });
          const keys = (await c.keys()).map(k => new URL(k.url).pathname).join();
          const any = await caches.match('/a');
          const del = await c.delete('/a');
          const names = await caches.keys();
          window.out = [t, r.status, miss === undefined, (await loose.arrayBuffer()).byteLength, keys, !!any, del, names.join(), await caches.has('v2')].join('|');
        })().catch(e => window.out = 'erro: ' + e);
        "#,
    );
    assert!(d.until("window.out !== undefined"));
    assert_eq!(d.eval("out"), "olá|200|true|2|/a,/b|true|true|v1|false");
    // http: não é contexto seguro: sem `caches`.
    let mut ins = doc(&s, 2, "http://insecure.test/", vec![]);
    assert_eq!(
        ins.eval("typeof caches + ',' + ('caches' in window)"),
        "undefined,false"
    );
}

#[test]
fn broadcast_channel_between_documents() {
    let s = svc();
    let mut a = doc(&s, 1, "https://a.test/", vec![]);
    let mut b = doc(&s, 2, "https://a.test/x", vec![]);
    let mut c = doc(&s, 3, "https://c.test/", vec![]);
    b.eval("window.got = []; new BroadcastChannel('ch').onmessage = (e) => got.push(JSON.stringify(e.data));");
    c.eval("window.got = []; new BroadcastChannel('ch').onmessage = (e) => got.push(e.data);");
    a.eval(
        "window.self_got = []; const ch = new BroadcastChannel('ch'); const ch2 = new BroadcastChannel('ch'); ch2.onmessage = (e) => self_got.push(e.data.n); ch.onmessage = () => self_got.push('eco'); ch.postMessage({ n: 1, d: [1, 'x'] });",
    );
    a.web.run_tasks(&mut a.page, Duration::from_millis(20));
    assert!(b.until("got.length === 1"));
    assert_eq!(b.eval("got[0]"), r#"{"n":1,"d":[1,"x"]}"#);
    assert_eq!(a.eval("self_got.join()"), "1");
    c.web.run_tasks(&mut c.page, Duration::from_millis(20));
    assert_eq!(c.eval("got.length"), "0");
}

#[test]
fn permissions_notifications_clipboard_storage() {
    let s = svc();
    let mut d = doc(
        &s,
        1,
        "https://a.test/",
        vec![
            PermissionKind::ClipboardRead,
            PermissionKind::PersistentStorage,
        ],
    );
    d.eval(
        r#"
        (async () => {
          const out = [];
          out.push((await navigator.permissions.query({ name: 'notifications' })).state);
          out.push((await navigator.permissions.query({ name: 'clipboard-read' })).state);
          out.push(Notification.permission);
          out.push(await Notification.requestPermission());
          out.push(await navigator.clipboard.readText());
          try { await navigator.clipboard.writeText('x'); out.push('escreveu'); } catch (e) { out.push(e.name); }
          const est = await navigator.storage.estimate();
          out.push(est.quota > 0, typeof est.usage);
          out.push(await navigator.storage.persisted());
          try { await navigator.permissions.query({ name: 'nada' }); } catch (e) { out.push(e.name); }
          window.out = out.join('|');
        })().catch(e => window.out = 'erro: ' + e);
        "#,
    );
    assert!(d.until("window.out !== undefined"));
    // Sem gesto, escrever pede permissão (negada pela porta deste teste).
    assert_eq!(
        d.eval("out"),
        "denied|granted|denied|denied|da área de transferência|NotAllowedError|true|number|false|TypeError"
    );
    let calls = d.port.calls.lock().unwrap().clone();
    assert!(calls.iter().any(|c| c == "clipboard.read"));
    assert!(!calls.iter().any(|c| c == "clipboard.write"));
}

#[test]
fn geolocation_and_user_media_ask_permission() {
    let s = svc();
    let mut d = doc(&s, 1, "https://a.test/", vec![PermissionKind::Geolocation]);
    d.eval(
        r#"
        (async () => {
          const out = [];
          out.push(await new Promise(res => navigator.geolocation.getCurrentPosition(() => res('pos'), e => res(e.code + ':' + (e instanceof GeolocationPositionError)))));
          try { await navigator.mediaDevices.getUserMedia({ video: true }); out.push('cam'); } catch (e) { out.push(e.name); }
          try { await navigator.mediaDevices.getUserMedia({}); } catch (e) { out.push(e.name); }
          out.push((await navigator.mediaDevices.enumerateDevices()).length);
          window.out = out.join('|');
        })().catch(e => window.out = 'erro: ' + e);
        "#,
    );
    assert!(d.until("window.out !== undefined"));
    // Localização concedida sem fonte de posição: POSITION_UNAVAILABLE (2);
    // câmera negada pela porta: NotAllowedError.
    assert_eq!(d.eval("out"), "2:true|NotAllowedError|TypeError|0");
}

#[test]
fn visibility_and_fullscreen_follow_the_browser() {
    let s = svc();
    let mut d = doc(&s, 1, "https://a.test/", vec![]);
    d.eval("window.ev = []; document.addEventListener('visibilitychange', () => ev.push(document.visibilityState + ':' + document.hidden));");
    d.web.set_visible(&mut d.page, false);
    d.web.set_visible(&mut d.page, true);
    assert_eq!(d.eval("ev.join()"), "hidden:true,visible:false");
    // Sem gesto do usuário, requestFullscreen é recusado.
    d.eval("document.getElementById('v').requestFullscreen().catch(e => window.fe = e.name)");
    assert!(d.until("window.fe !== undefined"));
    assert_eq!(
        d.eval("fe + ':' + document.fullscreenElement"),
        "TypeError:null"
    );
    // Saída pelo navegador (Esc) avisa a página.
    d.eval("window.fc = 0; document.onfullscreenchange = () => fc++;");
    d.web.fullscreen_changed(&mut d.page, false);
    assert_eq!(d.eval("fc"), "0");
}

#[test]
fn no_platform_means_no_api() {
    let mut page = Page::from_html("https://a.test/", "<body></body>", &Stub);
    let mut web = WebRuntime::new(&mut page, Arc::new(Stub), Options::default());
    let r = web
        .eval(
            &mut page,
            "[typeof indexedDB, typeof caches, typeof BroadcastChannel, typeof Notification, typeof navigator.clipboard, typeof navigator.wakeLock, typeof navigator.mediaSession, typeof document.hidden].join()",
        )
        .unwrap();
    assert_eq!(
        r,
        "undefined,undefined,undefined,undefined,undefined,undefined,undefined,boolean"
    );
}

/// Porta que faz o papel do gerenciador de Service Worker do navegador.
struct SwPort {
    sticky: Option<PVal>,
    calls: Mutex<Vec<(String, PVal)>>,
}

impl PlatformPort for SwPort {
    fn call(&self, method: &str, args: PVal, reply: PlatformReply) {
        self.calls
            .lock()
            .unwrap()
            .push((method.to_string(), args.clone()));
        let reg = PVal::list([
            7.0.into(),
            "https://a.test/app/".into(),
            "imports".into(),
            PVal::list([
                3.0.into(),
                "https://a.test/app/sw.js".into(),
                "installing".into(),
            ]),
            PVal::Null,
            PVal::Null,
        ]);
        match method {
            "sw.register" | "sw.getreg" => reply(Ok(reg)),
            _ => reply(Ok(PVal::Null)),
        }
    }
    fn permission(
        &self,
        _: PermissionKind,
        _: bool,
        _: bool,
        reply: Box<dyn FnOnce(PermissionState) + Send>,
    ) {
        reply(PermissionState::Denied)
    }
    fn sticky(&self, name: &str) -> Option<PVal> {
        (name == "sw.init").then(|| self.sticky.clone()).flatten()
    }
}

fn sw_doc(url: &str, worker: bool, sticky: Option<PVal>) -> (Page, WebRuntime, Arc<SwPort>) {
    let mut page = Page::from_html(url, "<!doctype html>", &Stub);
    let port = Arc::new(SwPort {
        sticky,
        calls: Mutex::new(Vec::new()),
    });
    let web = WebRuntime::new(
        &mut page,
        Arc::new(Stub),
        Options {
            platform: Some(port.clone() as Arc<dyn PlatformPort>),
            service_worker: worker,
            ..Options::default()
        },
    );
    (page, web, port)
}

#[test]
fn service_worker_page_side_register_and_state() {
    let (mut page, mut web, port) = sw_doc("https://a.test/app/index.html", false, None);
    web.eval(
        &mut page,
        r#"
        window.ev = [];
        navigator.serviceWorker.register('sw.js', { scope: './' }).then(reg => {
          window.reg = reg;
          ev.push(reg.scope + ':' + reg.installing.state + ':' + reg.installing.scriptURL);
          reg.installing.onstatechange = (e) => ev.push('state:' + e.target.state);
        });
        navigator.serviceWorker.oncontrollerchange = () => ev.push('controller:' + navigator.serviceWorker.controller.state);
        ev.push(String(navigator.serviceWorker.controller));
        "#,
    )
    .unwrap();
    web.run_tasks(&mut page, Duration::from_millis(20));
    let inbox = web.platform_inbox();
    inbox.push_event(
        "sw.update",
        PVal::list([
            7.0.into(),
            "https://a.test/app/".into(),
            "imports".into(),
            PVal::Null,
            PVal::Null,
            PVal::list([
                3.0.into(),
                "https://a.test/app/sw.js".into(),
                "activated".into(),
            ]),
        ]),
    );
    web.run_tasks(&mut page, Duration::from_millis(20));
    inbox.push_event(
        "sw.controller",
        PVal::list([
            3.0.into(),
            "https://a.test/app/sw.js".into(),
            "activated".into(),
        ]),
    );
    web.run_tasks(&mut page, Duration::from_millis(20));
    assert_eq!(
        web.eval(&mut page, "ev.join('|')").unwrap(),
        "null|https://a.test/app/:installing:https://a.test/app/sw.js|state:activated|controller:activated"
    );
    let calls = port.calls.lock().unwrap();
    let (m, a) = &calls[0];
    assert_eq!(m, "sw.register");
    assert_eq!(a.at(0).as_str(), Some("https://a.test/app/sw.js"));
    assert_eq!(a.at(1).as_str(), Some("https://a.test/app/"));
}

#[test]
fn service_worker_global_scope_fetch_and_lifecycle() {
    let init = PVal::list([
        PVal::list([
            7.0.into(),
            "https://a.test/app/".into(),
            "imports".into(),
            PVal::list([
                3.0.into(),
                "https://a.test/app/sw.js".into(),
                "installing".into(),
            ]),
            PVal::Null,
            PVal::Null,
        ]),
        PVal::list([
            3.0.into(),
            "https://a.test/app/sw.js".into(),
            "installing".into(),
        ]),
    ]);
    let (mut page, mut web, port) = sw_doc("https://a.test/app/sw.js", true, Some(init));
    web.run_worker_script(
        &mut page,
        r#"
        self.addEventListener('install', (e) => {
          e.waitUntil(new Promise(r => setTimeout(r, 1)).then(() => { self.installed = true; }));
        });
        self.addEventListener('fetch', (e) => {
          const u = new URL(e.request.url);
          if (u.pathname.endsWith('/hello')) e.respondWith(new Response('oi ' + e.request.mode, { status: 201, headers: { 'x-sw': '1' } }));
        });
        self.kind = [typeof window, typeof document, self instanceof ServiceWorkerGlobalScope, registration.scope, serviceWorker.state].join();
        "#,
        "https://a.test/app/sw.js",
    )
    .unwrap();
    assert_eq!(
        web.eval(&mut page, "self.kind").unwrap(),
        "undefined,undefined,true,https://a.test/app/,installing"
    );
    let inbox = web.platform_inbox();
    inbox.push_event("sw.lifecycle", PVal::list([1.0.into(), "install".into()]));
    let fetch = |id: f64, path: &str| {
        PVal::list([
            id.into(),
            format!("https://a.test/app/{path}").into(),
            "GET".into(),
            PVal::List(Vec::new()),
            PVal::Null,
            "navigate".into(),
            "include".into(),
            "document".into(),
            "follow".into(),
            "".into(),
            "9".into(),
        ])
    };
    inbox.push_event("sw.fetch", fetch(2.0, "hello"));
    inbox.push_event("sw.fetch", fetch(3.0, "other"));
    for _ in 0..20 {
        web.run_tasks(&mut page, Duration::from_millis(5));
        web.run_timers(&mut page);
        std::thread::sleep(Duration::from_millis(2));
    }
    let calls = port.calls.lock().unwrap().clone();
    let done = calls.iter().find(|(m, _)| m == "sw.done").expect("sw.done");
    assert_eq!(done.1, PVal::list([1.0.into(), true.into()]));
    let resp: Vec<&PVal> = calls
        .iter()
        .filter(|(m, _)| m == "sw.respond")
        .map(|(_, a)| a)
        .collect();
    assert_eq!(resp.len(), 2);
    let hello = resp.iter().find(|a| a.at(0).as_num() == Some(2.0)).unwrap();
    let r = hello.at(1);
    assert_eq!(r.at(0).as_num(), Some(201.0));
    assert_eq!(r.at(3).as_bytes(), Some(&b"oi navigate"[..]));
    let other = resp.iter().find(|a| a.at(0).as_num() == Some(3.0)).unwrap();
    assert!(other.at(1).is_null(), "sem respondWith: rede");
    assert_eq!(
        web.eval(&mut page, "String(self.installed)").unwrap(),
        "true"
    );
}
