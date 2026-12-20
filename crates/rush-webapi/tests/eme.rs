//! Encrypted Media Extensions de ponta a ponta no `rush-webapi`: a página
//! faz o fluxo inteiro do Clear Key (`encrypted` → `requestMediaKeySystemAccess`
//! → `MediaKeys` → sessão → `message` → licença JWK → `keystatuseschange`)
//! sobre um fMP4 cifrado aqui mesmo (`rush_cdm::pack`), e o CDM de verdade
//! (`rush_cdm::host::CdmHost`) responde como o processo do navegador.
//! No fim, as amostras que seguem para o player decifram de volta para as do
//! arquivo em claro.

use std::sync::Arc;
use std::time::Duration;

use rush_cdm::host::{lock, CdmHost};
use rush_cdm::pack::{encrypt_fmp4, PackOptions};
use rush_cdm::Registry;
use rush_engine::{Page, Resource, ResourceLoader};
use rush_media::cenc::Scheme;
use rush_webapi::{MediaCmd, Options, WebRuntime};

struct Fake;

impl ResourceLoader for Fake {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

const KID: [u8; 16] = *b"0123456789abcdef";
const KEY: [u8; 16] = *b"chave-de-teste!!";

/// Roda tarefas e timers e leva os pedidos de EME ao CDM, até parar.
fn pump(page: &mut Page, web: &mut WebRuntime, host: &mut CdmHost) {
    for _ in 0..200 {
        web.run_tasks(page, Duration::from_secs(1));
        web.run_timers(page);
        let reqs = web.take_cdm_requests();
        let busy = !reqs.is_empty();
        for r in reqs {
            for reply in host.handle(r) {
                web.apply_cdm_reply(reply);
            }
        }
        if !busy && web.is_quiet() && web.next_wake_time().is_none() {
            break;
        }
        if let Some(t) = web.next_wake_time() {
            let now = web.now();
            web.advance_clock((t - now).max(0.0));
        }
    }
}

fn eval(page: &mut Page, web: &mut WebRuntime, src: &str) -> String {
    match web.eval(page, src) {
        Ok(v) => v,
        Err(e) => panic!("erro JS: {e}\nfonte: {src}"),
    }
}

fn b64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn new_page() -> (Page, WebRuntime) {
    let loader = Arc::new(Fake);
    let mut page = Page::from_html(
        "https://exemplo.test/",
        "<body><video id=v></video></body>",
        loader.as_ref(),
    );
    let opts = Options {
        log: Some(Box::new(|m| eprintln!("{m}"))),
        ..Options::default()
    };
    let web = WebRuntime::new(&mut page, loader.clone(), opts);
    (page, web)
}

/// O fluxo da página: o mesmo que os players (Shaka, dash.js) fazem.
const PAGE_FLOW: &str = r#"
  globalThis.log = [];
  var v = document.getElementById('v');
  var KEYS = {}; KEYS[KID] = KEYV;
  function b64url(u8) {
    var s = ''; for (var i = 0; i < u8.length; i++) s += String.fromCharCode(u8[i]);
    return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }
  var started = false;
  v.onwaitingforkey = function () { log.push('waitingforkey'); };
  v.addEventListener('encrypted', function (e) {
    log.push('encrypted:' + e.initDataType + ':' + (e.initData instanceof ArrayBuffer) + ':' + e.isTrusted);
    if (started) return;
    started = true;
    navigator.requestMediaKeySystemAccess('org.w3.clearkey', [{
      initDataTypes: [e.initDataType],
      videoCapabilities: [{ contentType: 'video/mp4; codecs="avc1.4d400a"' }],
      audioCapabilities: [{ contentType: 'audio/mp4; codecs="mp4a.40.2"' }]
    }]).then(function (access) {
      log.push('access:' + access.keySystem + ':' + JSON.stringify(access.getConfiguration().sessionTypes));
      return access.createMediaKeys();
    }).then(function (mk) {
      log.push('keys:' + (mk instanceof MediaKeys));
      return v.setMediaKeys(mk).then(function () { return mk; });
    }).then(function (mk) {
      log.push('set:' + (v.mediaKeys === mk));
      var s = mk.createSession();
      s.addEventListener('message', function (m) {
        var req = JSON.parse(new TextDecoder().decode(m.message));
        log.push('message:' + m.messageType + ':' + req.kids.length + ':' + req.type);
        var keys = req.kids.map(function (k) { return { kty: 'oct', kid: k, k: KEYS[k] }; });
        s.update(new TextEncoder().encode(JSON.stringify({ keys: keys }))).then(function () {
          log.push('updated');
        }, function (err) { log.push('update-err:' + err.name); });
      });
      s.onkeystatuseschange = function () {
        var out = [];
        s.keyStatuses.forEach(function (st, kid) { out.push(b64url(new Uint8Array(kid)) + '=' + st); });
        log.push('statuses:' + s.keyStatuses.size + ':' + out.join(','));
      };
      return s.generateRequest(e.initDataType, e.initData).then(function () {
        log.push('generated:' + (s.sessionId.length > 0));
      });
    }).catch(function (err) { log.push('erro:' + err.name + ':' + err.message); });
  });
  var bin = atob(DATA), u8 = new Uint8Array(bin.length);
  for (var i = 0; i < bin.length; i++) u8[i] = bin.charCodeAt(i);
  var ms = new MediaSource();
  v.src = URL.createObjectURL(ms);
  ms.addEventListener('sourceopen', function () {
    var sb = ms.addSourceBuffer('video/mp4; codecs="avc1.4d400a, mp4a.40.2"');
    sb.addEventListener('updateend', function () { log.push('appended'); });
    sb.appendBuffer(u8);
  });
"#;

fn run_flow(scheme: Scheme, pssh: bool) -> (Vec<String>, Vec<(u32, MediaCmd)>, CdmHost) {
    let src = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../rush-media/tests/data/frag.mp4"
    ))
    .unwrap();
    let enc = encrypt_fmp4(
        &src,
        &PackOptions {
            scheme,
            kid: KID,
            key: KEY,
            pssh,
        },
    )
    .unwrap();
    let (mut page, mut web) = new_page();
    let mut host = CdmHost::new(Registry::with_platform());
    let kid = rush_cdm::text::b64url_encode(&KID);
    let key = rush_cdm::text::b64url_encode(&KEY);
    let js = format!(
        "var KID = '{kid}', KEYV = '{key}', DATA = '{}';\n{PAGE_FLOW}",
        b64(&enc)
    );
    eval(&mut page, &mut web, &js);
    pump(&mut page, &mut web, &mut host);
    let log = eval(&mut page, &mut web, "log.join('\\n')");
    let cmds = web.take_media_commands();
    (log.lines().map(String::from).collect(), cmds, host)
}

fn check_flow(scheme: Scheme, pssh: bool, init_type: &str) {
    let (log, cmds, host) = run_flow(scheme, pssh);
    let kid = rush_cdm::text::b64url_encode(&KID);
    let want = [
        format!("encrypted:{init_type}:true:true"),
        "appended".to_string(),
        "access:org.w3.clearkey:[\"temporary\"]".to_string(),
        "keys:true".to_string(),
        "set:true".to_string(),
        "generated:true".to_string(),
        "message:license-request:1:temporary".to_string(),
        "updated".to_string(),
        format!("statuses:1:{kid}=usable"),
    ];
    for w in &want {
        assert!(log.contains(w), "{scheme:?}: falta {w:?} em {log:#?}");
    }
    // `encrypted` uma vez só por dados de inicialização iguais.
    assert_eq!(
        log.iter().filter(|l| l.starts_with("encrypted")).count(),
        1,
        "{log:#?}"
    );
    // O elemento ganhou o MediaKeys no player.
    let keys = cmds
        .iter()
        .find_map(|(_, c)| match c {
            MediaCmd::SetMediaKeys(k) => *k,
            _ => None,
        })
        .expect("SetMediaKeys");
    let cdm = host.instance(keys).expect("instância do CDM");
    // As amostras seguem cifradas, com a cifragem, e o CDM as decifra.
    let src = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../rush-media/tests/data/frag.mp4"
    ))
    .unwrap();
    let (_, plain) = rush_media::demux_file(&src).unwrap();
    let mut got = Vec::new();
    for (_, c) in cmds {
        if let MediaCmd::MseSamples(list) = c {
            got.extend(list);
        }
    }
    assert_eq!(got.len(), plain.len());
    let cdm = lock(&cdm);
    let mut changed = 0;
    for s in &mut got {
        let e = s.enc.clone().expect("amostra sem cifragem");
        assert_eq!(e.scheme, scheme);
        let orig = plain
            .iter()
            .find(|p| {
                (p.pts - s.pts).abs() < 1e-9
                    && p.data.len() == s.data.len()
                    && p.keyframe == s.keyframe
            })
            .expect("amostra correspondente");
        changed += usize::from(s.data != orig.data);
        cdm.decrypt(&e, &mut s.data).unwrap();
        assert_eq!(s.data, orig.data);
    }
    assert!(changed > got.len() / 2);
}

#[test]
fn clear_key_flow_cenc_with_pssh() {
    check_flow(Scheme::Cenc, true, "cenc");
}

#[test]
fn clear_key_flow_cbcs_keyids() {
    check_flow(Scheme::Cbcs, false, "keyids");
}

#[test]
fn eme_api_errors_and_shapes() {
    let (mut page, mut web) = new_page();
    let mut host = CdmHost::new(Registry::with_platform());
    eval(
        &mut page,
        &mut web,
        r#"
      globalThis.log = [];
      function rec(tag) { return [function (v) { log.push(tag + ':ok'); return v; }, function (e) { log.push(tag + ':' + e.name); }]; }
      var cap = [{ videoCapabilities: [{ contentType: 'video/mp4; codecs="avc1.42E01E"' }] }];
      log.push('fn:' + typeof navigator.requestMediaKeySystemAccess + ':' + typeof MediaKeySession + ':' + typeof MediaKeyMessageEvent + ':' + typeof MediaEncryptedEvent);
      log.push('ctor:' + (function () { try { new MediaKeys(); return 'no'; } catch (e) { return e.name; } })());
      var r;
      r = rec('widevine'); navigator.requestMediaKeySystemAccess('com.widevine.alpha', cap).then(r[0], r[1]);
      r = rec('playready'); navigator.requestMediaKeySystemAccess('com.microsoft.playready', cap).then(r[0], r[1]);
      r = rec('vazio'); navigator.requestMediaKeySystemAccess('', cap).then(r[0], r[1]);
      r = rec('semcfg'); navigator.requestMediaKeySystemAccess('org.w3.clearkey', []).then(r[0], r[1]);
      r = rec('webm'); navigator.requestMediaKeySystemAccess('org.w3.clearkey', [{ videoCapabilities: [{ contentType: 'video/webm; codecs="vp9"' }] }]).then(r[0], r[1]);
      r = rec('persist'); navigator.requestMediaKeySystemAccess('org.w3.clearkey', [{ persistentState: 'required', videoCapabilities: cap[0].videoCapabilities }]).then(r[0], r[1]);
      r = rec('enum'); navigator.requestMediaKeySystemAccess('org.w3.clearkey', [{ persistentState: 'talvez' }]).then(r[0], r[1]);
      navigator.requestMediaKeySystemAccess('org.w3.clearkey', cap).then(function (a) {
        var c = a.getConfiguration();
        log.push('cfg:' + c.distinctiveIdentifier + ':' + c.persistentState + ':' + c.videoCapabilities.length + ':' + (a.getConfiguration() !== c));
        return a.createMediaKeys();
      }).then(function (mk) {
        try { mk.createSession('persistent-license'); } catch (e) { log.push('persistent:' + e.name); }
        try { mk.createSession('xyz'); } catch (e) { log.push('xyz:' + e.name); }
        var r2 = rec('cert'); mk.setServerCertificate(new Uint8Array([1, 2, 3])).then(function (b) { log.push('cert:' + b); }, r2[1]);
        mk.getStatusForPolicy({ minHdcpVersion: '2.2' }).then(function (s) { log.push('policy:' + s); });
        mk.getStatusForPolicy().then(function (s) { log.push('policy0:' + s); });
        var s = mk.createSession();
        log.push('sess:' + s.sessionId + ':' + isNaN(s.expiration) + ':' + s.keyStatuses.size);
        r = rec('upd0'); s.update(new Uint8Array([1])).then(r[0], r[1]);
        r = rec('close0'); s.close().then(r[0], r[1]);
        r = rec('load'); s.load('1').then(r[0], r[1]);
        r = rec('gen-vazio'); s.generateRequest('keyids', new Uint8Array(0)).then(r[0], r[1]);
        r = rec('gen-outro'); s.generateRequest('fps', new Uint8Array([1])).then(r[0], r[1]);
        var s2 = mk.createSession();
        var kids = JSON.stringify({ kids: ['AAECAwQFBgcICQoLDA0ODw'] });
        s2.generateRequest('keyids', new TextEncoder().encode(kids)).then(function () {
          r = rec('upd-ruim'); s2.update(new TextEncoder().encode('{"keys":[]}')).then(r[0], r[1]);
          s2.update(new TextEncoder().encode(JSON.stringify({ keys: [{ kty: 'oct', kid: 'AAECAwQFBgcICQoLDA0ODw', k: 'AAAAAAAAAAAAAAAAAAAAAA' }] }))).then(function () {
            var it = s2.keyStatuses.entries().next().value;
            log.push('map:' + (it[0] instanceof ArrayBuffer) + ':' + it[1] + ':' + s2.keyStatuses.get(new Uint8Array([0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15])) + ':' + s2.keyStatuses.has(new Uint8Array(16)));
            s2.closed.then(function (why) { log.push('closed:' + why + ':' + s2.keyStatuses.size); });
            return s2.close();
          }).then(function () { log.push('close:ok'); });
        });
      });
    "#,
    );
    pump(&mut page, &mut web, &mut host);
    let log = eval(&mut page, &mut web, "log.join('\\n')");
    let log: Vec<&str> = log.lines().collect();
    for w in [
        "fn:function:function:function:function",
        "ctor:TypeError",
        "widevine:NotSupportedError",
        "playready:NotSupportedError",
        "vazio:TypeError",
        "semcfg:TypeError",
        "webm:NotSupportedError",
        "persist:NotSupportedError",
        "enum:TypeError",
        "cfg:not-allowed:not-allowed:1:true",
        "persistent:NotSupportedError",
        "xyz:TypeError",
        "cert:false",
        "policy:output-restricted",
        "policy0:usable",
        "sess::true:0",
        "upd0:InvalidStateError",
        "close0:InvalidStateError",
        "load:TypeError",
        "gen-vazio:TypeError",
        "gen-outro:NotSupportedError",
        "upd-ruim:TypeError",
        "map:true:usable:usable:false",
        "closed:closed-by-application:0",
        "close:ok",
    ] {
        assert!(log.contains(&w), "falta {w:?} em {log:#?}");
    }
}

#[test]
fn waiting_for_key_fires_event() {
    let (mut page, mut web) = new_page();
    eval(
        &mut page,
        &mut web,
        "globalThis.n = 0; var v = document.getElementById('v'); v.onwaitingforkey = function (e) { n++; globalThis.t = e.isTrusted; }; v.play();",
    );
    let id = eval(&mut page, &mut web, "1");
    let _ = id;
    // O elemento existe no estado de mídia depois do play().
    let cmds = web.take_media_commands();
    let el = cmds.first().map(|(e, _)| *e).expect("comando do play");
    web.apply_waiting_for_key(el, true);
    web.apply_waiting_for_key(el, true);
    web.apply_waiting_for_key(el, false);
    web.apply_waiting_for_key(el, true);
    let mut host = CdmHost::new(Registry::with_platform());
    pump(&mut page, &mut web, &mut host);
    assert_eq!(eval(&mut page, &mut web, "n + ':' + t"), "2:true");
}
