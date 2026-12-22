//! EME de ponta a ponta, com as peças de verdade do navegador num processo
//! só: a página (`rush-webapi`, com o fluxo do Clear Key e o MSE) fala com
//! o `MediaManager` (CDM e player com Media Foundation) por mensagens do
//! `rush-ipc` codificadas e decodificadas como no cano entre os processos.
//!
//! O fMP4 de teste (H.264 + AAC) é cifrado aqui mesmo (`rush_cdm::pack`):
//! sem a licença, o player para esperando chave (`waitingforkey`) e não sai
//! quadro nenhum; com ela, os quadros saem, e o primeiro é idêntico ao do
//! mesmo arquivo em claro.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rush_cdm::pack::{encrypt_fmp4, PackOptions};
use rush_engine::{Page, Resource, ResourceLoader};
use rush_ipc::{MediaCommandKind, MseSampleMsg, MseTrackMsg, ToBrowser, ToRenderer};
use rush_media::cenc::Scheme;
use rush_webapi::{MediaCmd, Options, WebRuntime};

use crate::media::MediaManager;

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

/// A página: MSE com o arquivo, `play()` mudo e, se cifrado, o fluxo do
/// Clear Key com a licença guardada em `globalThis.license` até o teste
/// mandá-la.
const PAGE: &str = r#"
  globalThis.log = [];
  var v = document.getElementById('v');
  v.muted = true;
  v.onwaitingforkey = function () { log.push('waitingforkey'); };
  v.addEventListener('encrypted', function (e) {
    if (globalThis.started) return;
    globalThis.started = true;
    log.push('encrypted:' + e.initDataType);
    navigator.requestMediaKeySystemAccess('org.w3.clearkey', [{
      initDataTypes: [e.initDataType],
      videoCapabilities: [{ contentType: 'video/mp4; codecs="avc1.4d400a"' }],
      audioCapabilities: [{ contentType: 'audio/mp4; codecs="mp4a.40.2"' }]
    }]).then(function (a) { return a.createMediaKeys(); }).then(function (mk) {
      return v.setMediaKeys(mk).then(function () { return mk; });
    }).then(function (mk) {
      var s = mk.createSession();
      s.onmessage = function (m) {
        var req = JSON.parse(new TextDecoder().decode(m.message));
        log.push('message:' + req.kids.join(','));
        globalThis.license = function () {
          var keys = req.kids.map(function (k) { return { kty: 'oct', kid: k, k: KEYV }; });
          return s.update(new TextEncoder().encode(JSON.stringify({ keys: keys })));
        };
      };
      s.onkeystatuseschange = function () {
        s.keyStatuses.forEach(function (st) { log.push('status:' + st); });
      };
      return s.generateRequest(e.initDataType, e.initData);
    }).catch(function (err) { log.push('erro:' + err.name + ':' + err.message); });
  });
  var bin = atob(DATA), u8 = new Uint8Array(bin.length);
  for (var i = 0; i < bin.length; i++) u8[i] = bin.charCodeAt(i);
  var ms = new MediaSource();
  v.src = URL.createObjectURL(ms);
  ms.addEventListener('sourceopen', function () {
    var sb = ms.addSourceBuffer('video/mp4; codecs="avc1.4d400a, mp4a.40.2"');
    sb.addEventListener('updateend', function () {
      log.push('appended');
      ms.endOfStream();
      v.play();
    });
    sb.appendBuffer(u8);
  });
"#;

/// O que o "processo do navegador" mandou de volta.
#[derive(Default)]
struct Seen {
    frames: Vec<Vec<u8>>,
    waiting: Vec<bool>,
}

struct Rig {
    page: Page,
    web: WebRuntime,
    media: Arc<MediaManager>,
    loader: Arc<dyn ResourceLoader>,
    inbox: Arc<Mutex<Vec<ToRenderer>>>,
    seen: Seen,
}

/// O comando do `rush-webapi` no formato do IPC (como o renderer faz).
fn to_ipc(cmd: MediaCmd) -> MediaCommandKind {
    match cmd {
        MediaCmd::Load(url) => MediaCommandKind::Load { url },
        MediaCmd::Play => MediaCommandKind::Play,
        MediaCmd::Pause => MediaCommandKind::Pause,
        MediaCmd::Seek(time_secs) => MediaCommandKind::Seek { time_secs },
        MediaCmd::SetVolume(volume, muted) => MediaCommandKind::SetVolume { volume, muted },
        MediaCmd::Dispose => MediaCommandKind::Dispose,
        MediaCmd::MseOpen => MediaCommandKind::MseOpen,
        MediaCmd::MseTracks(t) => MediaCommandKind::MseTracks(
            t.into_iter()
                .map(|t| MseTrackMsg {
                    key: t.key,
                    video: t.video,
                    codec: t.codec,
                    config: t.config,
                    width: t.width,
                    height: t.height,
                    sample_rate: t.sample_rate,
                    channels: t.channels,
                })
                .collect(),
        ),
        MediaCmd::MseSamples(s) => MediaCommandKind::MseSamples(
            s.into_iter()
                .map(|s| MseSampleMsg {
                    key: s.key,
                    pts: s.pts,
                    dts: s.dts,
                    duration: s.duration,
                    keyframe: s.keyframe,
                    enc: s.enc.as_ref().map(rush_cdm::encryption_to_msg),
                    data: s.data,
                })
                .collect(),
        ),
        MediaCmd::MseRemove { keys, start, end } => {
            MediaCommandKind::MseRemove { keys, start, end }
        }
        MediaCmd::MseDuration(d) => MediaCommandKind::MseDuration(d),
        MediaCmd::MseEnd(b) => MediaCommandKind::MseEnd(b),
        MediaCmd::SetPlaybackRate(r) => MediaCommandKind::SetPlaybackRate(r),
        MediaCmd::SetMediaKeys(k) => MediaCommandKind::SetMediaKeys(k),
        other => other
            .into_protected_ipc()
            .expect("comando do caminho protegido"),
    }
}

/// Passa a mensagem pelo codec do IPC (ida e volta; `encode` põe o
/// prefixo de tamanho de 4 bytes do canal).
fn wire_b(m: ToBrowser) -> ToBrowser {
    ToBrowser::decode(&m.encode()[4..]).expect("mensagem válida")
}

fn wire_r(m: ToRenderer) -> ToRenderer {
    ToRenderer::decode(&m.encode()[4..]).expect("mensagem válida")
}

impl Rig {
    fn new(data: &[u8]) -> Rig {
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
        let js = format!(
            "var KEYV = '{}', DATA = '{}';\n{PAGE}",
            rush_cdm::text::b64url_encode(&KEY),
            b64(data)
        );
        web.eval(&mut page, &js).expect("página");
        Rig {
            page,
            web,
            media: MediaManager::new(),
            loader,
            inbox: Arc::new(Mutex::new(Vec::new())),
            seen: Seen::default(),
        }
    }

    /// Uma volta do laço do renderer e do navegador.
    fn turn(&mut self) {
        self.web
            .run_tasks(&mut self.page, Duration::from_millis(50));
        self.web.run_timers(&mut self.page);
        for req in self.web.take_cdm_requests() {
            let ToBrowser::Cdm(req) = wire_b(ToBrowser::Cdm(req)) else {
                unreachable!()
            };
            for r in self.media.handle_cdm(req) {
                let ToRenderer::Cdm(r) = wire_r(ToRenderer::Cdm(r)) else {
                    unreachable!()
                };
                self.web.apply_cdm_reply(r);
            }
        }
        for (id, cmd) in self.web.take_media_commands() {
            let ToBrowser::MediaCommand { id, cmd } = wire_b(ToBrowser::MediaCommand {
                id,
                cmd: to_ipc(cmd),
            }) else {
                unreachable!()
            };
            let inbox = Arc::clone(&self.inbox);
            self.media
                .handle_command(id, cmd, &self.loader, &move |m: ToRenderer| {
                    if let Ok(mut v) = inbox.lock() {
                        v.push(m);
                    }
                });
        }
        let got: Vec<ToRenderer> = std::mem::take(&mut *self.inbox.lock().unwrap());
        for m in got {
            match wire_r(m) {
                ToRenderer::MediaState(st) => {
                    self.web.apply_media_state(
                        &mut self.page,
                        st.id,
                        st.ready_state,
                        st.duration,
                        st.current_time,
                        st.paused,
                        st.ended,
                        st.error,
                    );
                    self.web.apply_waiting_for_key(st.id, st.waiting_for_key);
                    self.seen.waiting.push(st.waiting_for_key);
                }
                ToRenderer::MediaFrame { rgba, .. } => self.seen.frames.push(rgba),
                _ => {}
            }
        }
    }

    fn run_for(&mut self, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            self.turn();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Roda até `done` valer. O prazo é largo: abrir o decodificador do
    /// sistema passa de 1 s com a máquina ocupada.
    fn run_until(&mut self, what: &str, done: impl Fn(&mut Rig) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(
                Instant::now() < end,
                "esperando {what}: {} quadros; log {:?}",
                self.seen.frames.len(),
                self.log()
            );
            self.turn();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn log(&mut self) -> Vec<String> {
        let l = self.web.eval(&mut self.page, "log.join('\\n')").unwrap();
        l.lines().map(String::from).collect()
    }

    fn eval(&mut self, src: &str) {
        self.web.eval(&mut self.page, src).unwrap();
    }

    fn dispose(mut self) {
        self.web.dispose_all_media();
        self.turn();
    }
}

fn frag() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/rush-media/tests/data/frag.mp4"
    ))
    .unwrap()
}

/// O primeiro quadro do arquivo em claro, pelo mesmo caminho.
fn clear_first_frame() -> Vec<u8> {
    let mut rig = Rig::new(&frag());
    rig.run_until("o arquivo em claro", |r| r.seen.frames.len() >= 5);
    let f = rig.seen.frames[0].clone();
    rig.dispose();
    f
}

fn encrypted_plays(scheme: Scheme, pssh: bool, first: &[u8]) {
    let data = encrypt_fmp4(
        &frag(),
        &PackOptions {
            scheme,
            kid: KID,
            key: KEY,
            pssh,
        },
    )
    .unwrap();
    let mut rig = Rig::new(&data);
    // Sem licença: o player espera a chave e não sai quadro.
    rig.run_until("o pedido de chave", |r| {
        let log = r.log();
        r.seen.waiting.contains(&true)
            && log.iter().any(|l| l.starts_with("message:"))
            && log.iter().any(|l| l == "waitingforkey")
    });
    rig.run_for(500);
    let log = rig.log();
    assert!(log.iter().any(|l| l.starts_with("encrypted:")), "{log:#?}");
    assert!(log.iter().any(|l| l.starts_with("message:")), "{log:#?}");
    assert!(
        log.contains(&"waitingforkey".to_string()),
        "{scheme:?}: {log:#?}"
    );
    assert!(rig.seen.waiting.contains(&true));
    assert!(
        rig.seen.frames.is_empty(),
        "quadro decodificado sem a chave"
    );
    // Com a licença, toca.
    rig.eval("license()");
    // Com a máquina cheia, o player pula quadros atrasados e o clipe (curto)
    // acaba antes de mostrar os cinco: toca de novo.
    rig.run_until("os quadros decifrados", |r| {
        r.eval(
            "var v = document.getElementById('v'); if (v.ended) { v.currentTime = 0; v.play(); }",
        );
        r.seen.frames.len() >= 5 && r.seen.waiting.last() == Some(&false)
    });
    let log = rig.log();
    assert!(log.contains(&"status:usable".to_string()), "{log:#?}");
    assert_eq!(rig.seen.waiting.last(), Some(&false));
    let n = rig.seen.frames.len();
    eprintln!("[eme e2e] {scheme:?}: {n} quadros decifrados e decodificados; log: {log:?}");
    assert!(n >= 5, "{scheme:?}: só {n} quadros");
    assert_eq!(rig.seen.frames[0].len(), first.len());
    assert!(
        rig.seen.frames[0] == first,
        "{scheme:?}: o primeiro quadro difere do arquivo em claro"
    );
    rig.dispose();
}

#[test]
fn clear_key_cenc_and_cbcs_play_through_the_player() {
    let first = clear_first_frame();
    encrypted_plays(Scheme::Cenc, true, &first);
    encrypted_plays(Scheme::Cbcs, false, &first);
}
