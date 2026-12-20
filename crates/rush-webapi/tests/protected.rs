//! MSE no caminho protegido (EME com CDM do sistema, como o PlayReady):
//! com um `MediaKeys` de caminho `protected`, os `appendBuffer`s seguem
//! inteiros para o navegador (`MediaCmd::Protected*`) em vez de demuxados.
//! O `setMediaKeys` pode vir antes de ligar o `MediaSource` (Shaka) ou
//! depois do segmento de inicialização, no `encrypted` (dash.js): no
//! segundo caso o que já foi anexado é repassado na ordem.
//!
//! O CDM aqui é de mentira: só responde ao acesso e à criação de
//! `MediaKeys` (com caminho `protected`), que é o que o MSE enxerga.

use std::sync::Arc;
use std::time::Duration;

use rush_cdm::pack::{encrypt_fmp4, PackOptions};
use rush_engine::{Page, Resource, ResourceLoader};
use rush_ipc::eme::{CdmReply, CdmRequest, CdmValue};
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

const CONFIG: &str = r#"{"label":"","initDataTypes":["cenc"],"audioCapabilities":[],"videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.4d400a\"","encryptionScheme":null,"robustness":"2000"}],"distinctiveIdentifier":"not-allowed","persistentState":"not-allowed","sessionTypes":["temporary"]}"#;

/// Roda tarefas e timers; o "CDM do sistema" aceita tudo como protegido.
fn pump(page: &mut Page, web: &mut WebRuntime) {
    for _ in 0..200 {
        web.run_tasks(page, Duration::from_secs(1));
        web.run_timers(page);
        let reqs = web.take_cdm_requests();
        let busy = !reqs.is_empty();
        for r in reqs {
            let reply = match r {
                CdmRequest::Access { req, .. } => CdmReply::Done {
                    req,
                    value: CdmValue::Text(CONFIG.into()),
                },
                CdmRequest::CreateKeys { req, .. } => CdmReply::Done {
                    req,
                    value: CdmValue::Text("protected".into()),
                },
                _ => continue,
            };
            web.apply_cdm_reply(reply);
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

fn source(encrypted: bool) -> Vec<u8> {
    let src = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../rush-media/tests/data/frag.mp4"
    ))
    .unwrap();
    if !encrypted {
        return src;
    }
    encrypt_fmp4(
        &src,
        &PackOptions {
            scheme: Scheme::Cenc,
            kid: *b"0123456789abcdef",
            key: *b"chave-de-teste!!",
            pssh: true,
        },
    )
    .unwrap()
}

/// O que a página faz: `keys()` pede o `MediaKeys` protegido e liga ao
/// elemento; `attach()` liga o `MediaSource` e anexa `DATA` (com
/// `timestampOffset` = `OFFSET`, se houver).
const PAGE: &str = r#"
  globalThis.log = [];
  var v = document.getElementById('v');
  v.addEventListener('encrypted', function (e) { log.push('encrypted:' + e.initDataType); if (globalThis.LATE) keys(); });
  function keys() {
    if (globalThis.asked) return;
    globalThis.asked = true;
    navigator.requestMediaKeySystemAccess('com.example.protegido', [{
      initDataTypes: ['cenc'],
      videoCapabilities: [{ contentType: 'video/mp4; codecs="avc1.4d400a"', robustness: '2000' }]
    }]).then(function (a) { return a.createMediaKeys(); }).then(function (mk) {
      log.push('path:' + mk._path);
      return v.setMediaKeys(mk);
    }).then(function () { log.push('set'); if (globalThis.EARLY) attach(); })
      .catch(function (err) { log.push('erro:' + err.name + ':' + err.message); });
  }
  function attach() {
    var bin = atob(DATA), u8 = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i++) u8[i] = bin.charCodeAt(i);
    var ms = new MediaSource();
    v.src = URL.createObjectURL(ms);
    ms.addEventListener('sourceopen', function () {
      var sb = ms.addSourceBuffer('video/mp4; codecs="avc1.4d400a, mp4a.40.2"');
      globalThis.sb = sb;
      sb.addEventListener('updateend', function () { log.push('appended:' + sb.buffered.length); });
      if (globalThis.OFFSET) sb.timestampOffset = OFFSET;
      sb.appendBuffer(u8);
    });
  }
  if (globalThis.EARLY) keys(); else attach();
"#;

fn run(mode: &str, data: &[u8]) -> (Vec<String>, Vec<MediaCmd>, Page, WebRuntime) {
    let (mut page, mut web) = new_page();
    let js = format!("var DATA = '{}'; {mode}\n{PAGE}", b64(data));
    eval(&mut page, &mut web, &js);
    pump(&mut page, &mut web);
    let log = eval(&mut page, &mut web, "log.join('\\n')");
    let cmds = web
        .take_media_commands()
        .into_iter()
        .map(|(_, c)| c)
        .collect();
    (log.lines().map(String::from).collect(), cmds, page, web)
}

fn appended(cmds: &[MediaCmd]) -> Vec<u8> {
    let mut out = Vec::new();
    for c in cmds {
        if let MediaCmd::ProtectedAppend { data, .. } = c {
            out.extend_from_slice(data);
        }
    }
    out
}

fn position(cmds: &[MediaCmd], f: impl Fn(&MediaCmd) -> bool) -> Option<usize> {
    cmds.iter().position(f)
}

#[test]
fn keys_before_source_go_straight_to_the_system() {
    let data = source(true);
    let (log, cmds, _, _) = run("globalThis.EARLY = true; globalThis.OFFSET = 10;", &data);
    assert!(log.contains(&"path:protected".to_string()), "{log:#?}");
    assert!(log.contains(&"encrypted:cenc".to_string()), "{log:#?}");
    // A contabilidade da página continua (buffered do demux local).
    assert!(log.contains(&"appended:1".to_string()), "{log:#?}");
    let open = position(&cmds, |c| matches!(c, MediaCmd::ProtectedOpen)).expect("ProtectedOpen");
    let mse = position(&cmds, |c| matches!(c, MediaCmd::MseOpen)).expect("MseOpen");
    assert!(mse < open);
    let add = position(
        &cmds,
        |c| matches!(c, MediaCmd::ProtectedAddBuffer { mime, .. } if mime.contains("avc1.4d400a")),
    )
    .expect("ProtectedAddBuffer");
    let offset = position(
        &cmds,
        |c| matches!(c, MediaCmd::ProtectedTimestampOffset { offset, .. } if *offset == 10.0),
    )
    .expect("timestampOffset");
    let app = position(&cmds, |c| matches!(c, MediaCmd::ProtectedAppend { .. })).unwrap();
    assert!(
        open < add && add < offset && offset < app,
        "{:?}",
        (open, add, offset, app)
    );
    // O segmento vai inteiro, sem demux para o navegador.
    assert_eq!(appended(&cmds), data);
    assert!(!cmds
        .iter()
        .any(|c| matches!(c, MediaCmd::MseTracks(_) | MediaCmd::MseSamples(_))));
    // Tudo cabe nos tetos do IPC.
    for c in cmds {
        if matches!(
            c,
            MediaCmd::ProtectedOpen
                | MediaCmd::ProtectedAddBuffer { .. }
                | MediaCmd::ProtectedAppend { .. }
        ) {
            assert!(c.into_protected_ipc().is_some());
        }
    }
}

#[test]
fn keys_after_init_replay_what_was_appended() {
    let data = source(true);
    let (log, cmds, mut page, mut web) = run("globalThis.LATE = true;", &data);
    assert!(log.contains(&"set".to_string()), "{log:#?}");
    let open = position(&cmds, |c| matches!(c, MediaCmd::ProtectedOpen)).expect("ProtectedOpen");
    // Antes das chaves, o caminho de sempre (demux local).
    let samples = position(&cmds, |c| matches!(c, MediaCmd::MseSamples(_))).expect("MseSamples");
    let keys = position(&cmds, |c| matches!(c, MediaCmd::SetMediaKeys(Some(_)))).unwrap();
    assert!(samples < keys && keys < open);
    // Depois: o `SourceBuffer` é recriado no sistema e recebe o que já
    // tinha sido anexado, igual.
    assert!(matches!(
        cmds[open + 1..]
            .iter()
            .find(|c| !matches!(c, MediaCmd::MseDuration(_))),
        Some(MediaCmd::ProtectedAddBuffer { .. })
    ));
    assert_eq!(appended(&cmds[open..]), data);
    // Um `appendBuffer` novo vai direto.
    let more = format!(
        "var bin = atob('{}'), u8 = new Uint8Array(bin.length); for (var i = 0; i < bin.length; i++) u8[i] = bin.charCodeAt(i); sb.appendBuffer(u8.slice(0, 64));",
        b64(&data)
    );
    eval(&mut page, &mut web, &more);
    pump(&mut page, &mut web);
    let cmds: Vec<MediaCmd> = web
        .take_media_commands()
        .into_iter()
        .map(|(_, c)| c)
        .collect();
    assert_eq!(appended(&cmds), data[..64].to_vec());
    assert!(!cmds.iter().any(|c| matches!(c, MediaCmd::MseSamples(_))));
    // `remove()` e `abort()` também vão ao sistema.
    eval(
        &mut page,
        &mut web,
        "sb.remove(0, 1); setTimeout(function () { sb.abort(); }, 0);",
    );
    pump(&mut page, &mut web);
    let cmds: Vec<MediaCmd> = web
        .take_media_commands()
        .into_iter()
        .map(|(_, c)| c)
        .collect();
    assert!(cmds.iter().any(|c| matches!(c, MediaCmd::ProtectedRemove { start, end, .. } if *start == 0.0 && *end == 1.0)), "{cmds:?}");
    assert!(
        cmds.iter()
            .any(|c| matches!(c, MediaCmd::ProtectedAbort { .. })),
        "{cmds:?}"
    );
}

#[test]
fn clear_content_never_takes_the_protected_path() {
    let data = source(false);
    let (_, cmds, _, _) = run("", &data);
    assert!(cmds.iter().any(|c| matches!(c, MediaCmd::MseSamples(_))));
    assert!(!cmds
        .iter()
        .any(|c| c.clone().into_protected_ipc().is_some()));
}
