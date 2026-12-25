//! Media Source Extensions: `MediaSource`/`SourceBuffer` sobre um fMP4 real
//! (o mesmo do `rush-media`), do `sourceopen` até as amostras que seguem
//! para o motor de mídia.

use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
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

fn settle(page: &mut Page, web: &mut WebRuntime) {
    for _ in 0..50 {
        web.run_tasks(page, Duration::from_secs(1));
        web.run_timers(page);
        if web.is_quiet() && web.next_wake_time().is_none() {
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

#[test]
fn media_source_appends_fragmented_mp4() {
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
    let mut web = WebRuntime::new(&mut page, loader.clone(), opts);
    let data = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../rush-media/tests/data/frag.mp4"
    ))
    .unwrap();
    let src = format!(
        r#"globalThis.log = [];
        var bin = atob('{}'), u8 = new Uint8Array(bin.length);
        for (var i = 0; i < bin.length; i++) u8[i] = bin.charCodeAt(i);
        var v = document.getElementById('v');
        ['loadedmetadata', 'canplay', 'seeking', 'seeked', 'durationchange'].forEach(function (k) {{
          v.addEventListener(k, function () {{ log.push(k); }});
        }});
        log.push(String(MediaSource.isTypeSupported('video/mp4; codecs="avc1.4d400a, mp4a.40.2"')) + '/' +
          MediaSource.isTypeSupported('video/webm; codecs="vp9"'));
        var ms = new MediaSource();
        log.push(ms.readyState);
        ms.addEventListener('sourceopen', function () {{
          log.push('open:' + ms.readyState);
          URL.revokeObjectURL(v.src);
          ms.duration = 2;
          var sb = ms.addSourceBuffer('video/mp4; codecs="avc1.4d400a, mp4a.40.2"');
          sb.addEventListener('updateend', function () {{
            log.push('updateend:' + sb.updating + ':' + sb.buffered.length + ':' + sb.buffered.end(0).toFixed(1));
            ms.endOfStream();
            log.push(ms.readyState + ':' + v.readyState + ':' + v.videoWidth + 'x' + v.videoHeight);
          }});
          sb.appendBuffer(u8);
          log.push('updating:' + sb.updating);
        }});
        v.src = URL.createObjectURL(ms);
        log.push(Object.prototype.toString.call(ms));"#,
        b64(&data)
    );
    eval(&mut page, &mut web, &src);
    // Os pedaços de vídeo não mexem no documento: marcá-lo refaria o estilo
    // da página inteira a cada um.
    let before = page.doc.journal_pos();
    settle(&mut page, &mut web);
    let full = |c: &rush_dom::Change| matches!(c, rush_dom::Change::Full);
    let log = page.doc.changes_since(before).expect("diário");
    assert!(!log.iter().any(full), "{log:?}");
    let log = eval(&mut page, &mut web, "log.join(' | ')");
    assert_eq!(
        log,
        "true/false | closed | [object MediaSource] | open:open | updating:true | durationchange | loadedmetadata | canplay | updateend:false:1:2.0 | ended:4:64x36 | durationchange"
    );
    let cmds = web.take_media_commands();
    let mut kinds: Vec<&str> = cmds
        .iter()
        .map(|(_, c)| match c {
            MediaCmd::MseOpen => "open",
            MediaCmd::MseTracks(_) => "tracks",
            MediaCmd::MseSamples(_) => "samples",
            MediaCmd::MseDuration(_) => "duration",
            MediaCmd::MseEnd(_) => "end",
            _ => "outro",
        })
        .collect();
    kinds.dedup();
    assert_eq!(
        kinds,
        ["open", "duration", "tracks", "samples", "duration", "end"]
    );
    let n: usize = cmds
        .iter()
        .map(|(_, c)| match c {
            MediaCmd::MseSamples(s) => s.len(),
            _ => 0,
        })
        .sum();
    assert!(n > 20, "amostras de vídeo e áudio: {n}");

    // Busca dentro do que está armazenado: `seeking` e depois `seeked`.
    eval(
        &mut page,
        &mut web,
        "log = []; v.currentTime = 1; log.push('s:' + v.seeking);",
    );
    settle(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "log.join(' | ') + ' | ' + v.seeking"),
        "s:true | seeking | seeked | canplay | false"
    );

    // Pausar e voltar com os dados já na página: `playing` a cada volta (o
    // player do YouTube ficava no modo pausado e não pausava mais).
    eval(
        &mut page,
        &mut web,
        "log = []; ['play', 'playing', 'pause', 'waiting'].forEach(k => \
         v.addEventListener(k, () => log.push(k))); v.play()",
    );
    let state = |page: &mut Page, web: &mut WebRuntime, at: f64, paused: bool| {
        let id = page
            .doc
            .descendants(rush_dom::NodeId::ROOT)
            .find(|&n| page.doc.tag(n) == Some("video"))
            .expect("vídeo")
            .0;
        web.apply_media_state(page, id, 4, 2.0, at, paused, false, false);
        settle(page, web);
    };
    state(&mut page, &mut web, 1.0, false);
    state(&mut page, &mut web, 1.1, false);
    for _ in 0..2 {
        eval(&mut page, &mut web, "v.pause()");
        state(&mut page, &mut web, 1.2, true);
        eval(&mut page, &mut web, "v.play()");
        state(&mut page, &mut web, 1.3, false);
    }
    settle(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "log.join()"),
        "play,playing,pause,play,playing,pause,play,playing"
    );
}

/// A página não disse a duração: vale a do segmento de inicialização.
#[test]
fn the_duration_comes_from_the_init_segment() {
    let mut page = Page::from_html("https://exemplo.test/", "<video id=v></video>", &Fake);
    let mut web = WebRuntime::new(&mut page, Arc::new(Fake), Options::default());
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../rush-media/tests/data/");
    let data = std::fs::read(format!("{dir}frag.mp4")).unwrap();
    let src = format!(
        r#"var log = [], v = document.getElementById('v'), ms = new MediaSource();
        v.ondurationchange = v.onloadedmetadata = function (e) {{ log.push(e.type + ':' + isNaN(v.duration)); }};
        ms.onsourceopen = function () {{
          var sb = ms.addSourceBuffer('video/mp4; codecs="avc1.4d400a, mp4a.40.2"');
          log.push(String(ms.duration));
          sb.onupdateend = function () {{ log.push(String(ms.duration === v.duration && ms.duration > 0)); }};
          sb.appendBuffer(Uint8Array.from(atob('{}'), function (c) {{ return c.charCodeAt(0); }}));
        }};
        v.src = URL.createObjectURL(ms); 0"#,
        b64(&data)
    );
    eval(&mut page, &mut web, &src);
    settle(&mut page, &mut web);
    assert_eq!(
        eval(&mut page, &mut web, "log.join(' ')"),
        "NaN durationchange:false loadedmetadata:false true"
    );
}
