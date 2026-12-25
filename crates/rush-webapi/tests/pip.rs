//! Picture-in-picture do lado da página: quem pode pedir, os eventos, o que
//! a janela do navegador manda de volta e quando ela fecha. E o que vai aos
//! controles de mídia do sistema. O navegador é
//! este teste: ele aceita todo `pip.open`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rush_dom::NodeId;
use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{FontSpec, LineMetrics, Rect, TextMeasurer};
use rush_ipc::eme::{CdmReply, CdmRequest, CdmValue};
use rush_ipc::MediaOp;
use rush_layout::media_ui::{self, place, Part};
use rush_webapi::{
    Button, MediaCmd, Modifiers, Options, PVal, PermissionKind, PermissionState, PlatformPort,
    PlatformReply, WebRuntime,
};

struct Stub;

impl ResourceLoader for Stub {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        Err(format!("sem rede: {url}"))
    }

    fn resolve(&self, base: &str, href: &str) -> Option<String> {
        rush_webapi::url::resolve(base, href)
    }
}

struct Fixed;

impl TextMeasurer for Fixed {
    fn advance(&self, text: &str, _: &FontSpec) -> f32 {
        8.0 * text.chars().count() as f32
    }

    fn line_metrics(&self, _: &FontSpec) -> LineMetrics {
        LineMetrics {
            ascent: 12.0,
            descent: 4.0,
            line_gap: 0.0,
        }
    }
}

/// Anota os pedidos `pip.*` e o último `media.session`.
#[derive(Default)]
struct Port(Mutex<Vec<String>>, Mutex<String>);

impl PlatformPort for Port {
    fn call(&self, method: &str, args: PVal, reply: PlatformReply) {
        if let Some(m) = method.strip_prefix("pip.") {
            let on: String = (0..args.size())
                .filter_map(|i| args.at(i).as_bool())
                .map(|b| if b { '1' } else { '0' })
                .collect();
            self.0.lock().unwrap().push(format!("{m}{on}"));
        }
        if method == "media.session" {
            let n = |i: usize| args.at(i).as_num().unwrap().round();
            let s = |i: usize| args.at(i).as_str().unwrap().to_string();
            *self.1.lock().unwrap() = format!("{}|{} {}/{} {}", s(0), s(4), n(7), n(6), n(8));
        }
        reply(Ok(if method == "pip.open" {
            PVal::list([400.0.into(), 225.0.into()])
        } else {
            PVal::Null
        }));
    }

    fn permission(
        &self,
        _: PermissionKind,
        _: bool,
        _: bool,
        reply: Box<dyn FnOnce(PermissionState) + Send>,
    ) {
        reply(PermissionState::Denied);
    }
}

struct Doc {
    page: Page,
    web: WebRuntime,
    port: Arc<Port>,
    id: u32,
}

const WIDE: Rect = Rect::new(0.0, 0.0, 640.0, 360.0);

impl Doc {
    fn new() -> Doc {
        let port = Arc::new(Port::default());
        let mut d = Doc::with(Some(port.clone() as Arc<dyn PlatformPort>));
        d.port = port;
        d
    }

    fn with(platform: Option<Arc<dyn PlatformPort>>) -> Doc {
        let html = "<body style='margin:0'><video controls width=640 height=360 \
                    style='display:block' src=/a.mp4></video><p id=fora>fora</p></body>";
        let mut page = Page::from_html("https://exemplo.test/", html, &Stub);
        let opts = Options {
            platform,
            ..Options::default()
        };
        let web = WebRuntime::new(&mut page, Arc::new(Stub), opts);
        let mut d = Doc {
            page,
            web,
            port: Arc::default(),
            id: 0,
        };
        d.js("var log = [], v = document.querySelector('video');
             ['enterpictureinpicture', 'leavepictureinpicture', 'pause'].forEach(k =>
               document.addEventListener(k, e => log.push(k.slice(0, 5)), true));
             function ask(m) { (m || v).requestPictureInPicture().then(
               w => log.push('ok ' + w.width + 'x' + w.height), e => log.push(e.name)); } 0");
        d.id = d.web.take_media_commands()[0].0;
        d
    }

    /// O motor abriu o arquivo.
    fn ready(mut self) -> Doc {
        self.web
            .apply_media_state(&mut self.page, self.id, 4, 100.0, 30.0, true, false, false);
        self.web.set_video_size(&mut self.page, self.id, 1280, 720);
        self.settle();
        self
    }

    fn js(&mut self, src: &str) -> String {
        self.web
            .eval(&mut self.page, src)
            .unwrap_or_else(|e| panic!("erro JS: {e}\nfonte: {src}"))
    }

    fn settle(&mut self) {
        for _ in 0..20 {
            self.web.run_tasks(&mut self.page, Duration::from_secs(1));
            self.web.run_timers(&mut self.page);
            for r in self.web.take_cdm_requests() {
                let (req, text) = match r {
                    CdmRequest::Access { req, .. } => (req, KEYS),
                    CdmRequest::CreateKeys { req, .. } => (req, "clear"),
                    _ => continue,
                };
                let value = CdmValue::Text(text.into());
                self.web.apply_cdm_reply(CdmReply::Done { req, value });
            }
            if self.web.is_dirty(&self.page) {
                let _ = self.web.layout(&mut self.page, 800.0, 600.0, &Fixed);
            }
        }
    }

    fn log(&mut self) -> String {
        self.settle();
        self.js("log.splice(0).join(', ')")
    }

    fn calls(&self) -> String {
        self.port
            .0
            .lock()
            .unwrap()
            .drain(..)
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn click(&mut self, x: f32, y: f32) {
        self.web.mouse_move(&mut self.page, x, y);
        self.settle();
        let m = Modifiers::default();
        self.web.click(&mut self.page, x, y, Button::Left, m);
        self.settle();
    }

    /// Pede com um gesto da pessoa (fora do vídeo).
    fn enter(&mut self) {
        self.click(10.0, 380.0);
        self.js("ask(); 0");
        assert_eq!(self.log(), "enter, ok 400x225");
        assert_eq!(self.calls(), "open100 state100");
        // Pausado: o quadro de agora é pedido, sem a página ver uma busca.
        let cmds = self.web.take_media_commands();
        assert!(matches!(cmds.last(), Some((_, MediaCmd::Seek(_)))));
    }

    fn event(&mut self, items: impl IntoIterator<Item = PVal>) {
        self.web
            .platform_event(&mut self.page, "pip.event", PVal::list(items));
        self.settle();
    }

    fn inside(&mut self) -> bool {
        self.js("document.pictureInPictureElement === v") == "true"
    }
}

const KEYS: &str = r#"{"label":"","initDataTypes":["cenc"],"audioCapabilities":[],"videoCapabilities":[{"contentType":"video/mp4; codecs=\"avc1.4d400a\"","encryptionScheme":null,"robustness":""}],"distinctiveIdentifier":"not-allowed","persistentState":"not-allowed","sessionTypes":["temporary"]}"#;

#[test]
fn refuses_without_metadata_picture_or_gesture() {
    let mut d = Doc::new();
    assert_eq!(d.js("document.pictureInPictureEnabled"), "true");
    d.click(10.0, 380.0);
    d.js("ask(); 0");
    assert_eq!(d.log(), "InvalidStateError");
    // Só som.
    let id = d.id;
    d.web
        .apply_media_state(&mut d.page, id, 4, 100.0, 0.0, true, false, false);
    d.js("ask(); 0");
    assert_eq!(d.log(), "InvalidStateError");

    let mut d = Doc::new().ready();
    d.js("ask(); 0");
    assert_eq!(d.log(), "NotAllowedError");
    d.js("v.disablePictureInPicture = true; 0");
    assert_eq!(d.js("v.hasAttribute('disablepictureinpicture')"), "true");
    d.click(10.0, 380.0);
    d.js("ask(); 0");
    assert_eq!(d.log(), "InvalidStateError");
    d.js("document.exitPictureInPicture().catch(e => log.push(e.name)); 0");
    assert_eq!(d.log(), "InvalidStateError");
    assert_eq!(d.calls(), "");
}

#[test]
fn enters_leaves_and_follows_the_window() {
    let mut d = Doc::new().ready();
    d.enter();
    assert!(d.inside());
    // A página toca; a janela fica sabendo.
    d.js("v.play(); v.muted = true; 0");
    d.settle();
    assert_eq!(d.calls(), "state010 state010");
    d.event(["back".into()]);
    assert_eq!(d.js("Math.floor(v.currentTime)"), "20");
    d.event(["mute".into()]);
    assert_eq!(d.js("v.muted"), "false");
    d.event(["toggle".into()]);
    assert_eq!(d.js("v.paused"), "true");
    d.js("var w; v.requestPictureInPicture().then(x => { w = x; w.onresize = () => log.push('resize'); }); 0");
    d.settle();
    d.event(["size".into(), 500.0.into(), 281.0.into()]);
    assert_eq!(d.log(), "pause, resize");
    assert_eq!(d.js("w.width + 'x' + w.height"), "500x281");
    d.calls();
    // De volta à aba: segue tocando. No X: para.
    d.js("v.play(); 0");
    d.event(["closed".into(), false.into()]);
    assert_eq!(d.log(), "leave");
    assert_eq!(d.js("v.paused + ' ' + w.width"), "false 0");
    assert!(!d.inside());
    d.js("v.pause(); 0");
    d.settle();
    d.js("log = []; 0");
    d.calls();
    d.enter();
    d.js("v.play(); 0");
    d.event(["closed".into(), true.into()]);
    assert_eq!(d.log(), "leave, pause");
    // Pela página.
    d.calls();
    d.enter();
    d.js("document.exitPictureInPicture().then(() => log.push('fora')); 0");
    assert_eq!(d.log(), "leave, fora");
    assert_eq!(d.calls(), "close");
}

#[test]
fn leaving_the_document_closes_but_moving_does_not() {
    let mut d = Doc::new().ready();
    d.enter();
    d.js("document.body.append(v); 0");
    assert_eq!(d.log(), "");
    assert!(d.inside());
    d.js("v.remove(); v.addEventListener('leavepictureinpicture', () => log.push('saiu')); 0");
    assert_eq!(d.log(), "saiu");
    assert_eq!(d.calls(), "close");
}

#[test]
fn protected_video_is_refused_and_leaves() {
    let keys = "navigator.requestMediaKeySystemAccess('org.w3.clearkey', [{
        initDataTypes: ['cenc'],
        videoCapabilities: [{contentType: 'video/mp4; codecs=\"avc1.4d400a\"'}]
      }]).then(a => a.createMediaKeys()).then(k => v.setMediaKeys(k))
        .catch(e => log.push('chaves: ' + e)); 0";
    let mut d = Doc::new().ready();
    d.js(keys);
    d.settle();
    d.click(10.0, 380.0);
    d.js("ask(); 0");
    assert_eq!(d.log(), "NotSupportedError");
    assert_eq!(d.calls(), "");
    assert_eq!(media_ui::shown(NodeId(d.id)).pip, None);

    let mut d = Doc::new().ready();
    d.enter();
    d.js(keys);
    assert_eq!(d.log(), "leave");
    assert_eq!(d.calls(), "close");
}

#[test]
fn button_and_context_menu_use_it() {
    let mut d = Doc::new().ready();
    let button = |d: &Doc| {
        let ui = media_ui::shown(NodeId(d.id));
        (place(WIDE, true, &ui).rect(Part::Pip).unwrap(), ui.pip)
    };
    let (r, on) = button(&d);
    assert_eq!(on, Some(false));
    d.click(r.x + 5.0, r.y + 5.0);
    assert_eq!(d.log(), "enter");
    assert!(d.inside());
    let (r, on) = button(&d);
    assert_eq!(on, Some(true));
    d.click(r.x + 5.0, r.y + 5.0);
    assert_eq!(d.log(), "leave");

    let v = NodeId(d.id);
    let m = d.web.menu_media(&mut d.page, v).unwrap();
    assert!(m.can_pip && !m.pip);
    // O menu é do navegador: a página não precisa ter visto um gesto.
    d.web.advance_clock(60_000.0);
    d.web.media_command(&mut d.page, v, MediaOp::Pip);
    assert_eq!(d.log(), "enter");
    let m = d.web.menu_media(&mut d.page, v).unwrap();
    assert!(m.pip);
    d.web.media_command(&mut d.page, v, MediaOp::Pip);
    assert_eq!(d.log(), "leave");
}

#[test]
fn system_controls_follow_plain_media() {
    let mut d = Doc::new().ready();
    let system = |d: &mut Doc| {
        d.settle();
        d.port.1.lock().unwrap().clone()
    };
    d.js("document.title = 'Filme'; v.play(); 0");
    assert_eq!(system(&mut d), "Filme|playing 30/100 1");
    // O sistema não conta o tempo: o Rush o corrige de vez em quando.
    let id = d.id;
    d.web.advance_clock(6_000.0);
    d.web
        .apply_media_state(&mut d.page, id, 4, 100.0, 36.0, false, false, false);
    assert_eq!(system(&mut d), "Filme|playing 36/100 1");
    // Pausada, a tecla de tocar ainda a encontra.
    let key = |d: &mut Doc, k: &str| {
        let data = PVal::list([k.into()]);
        d.web.platform_event(&mut d.page, "media.action", data);
    };
    key(&mut d, "pause");
    assert_eq!(system(&mut d), "Filme|paused 36/100 1");
    key(&mut d, "play");
    assert!(system(&mut d).starts_with("Filme|playing"));
    // O que a página diz vale mais.
    d.js("navigator.mediaSession.setPositionState({duration: 50, position: 5}); 0");
    assert!(system(&mut d).ends_with(" 5/50 1"));
    d.js("navigator.mediaSession.setPositionState(); v.src = '/b.mp4'; 0");
    assert_eq!(system(&mut d), "|none -1/-1 1");
}

#[test]
fn without_the_browser_there_is_no_window() {
    let mut d = Doc::with(None).ready();
    assert_eq!(d.js("document.pictureInPictureEnabled"), "false");
    d.click(10.0, 380.0);
    d.js("ask(); 0");
    assert_eq!(d.log(), "NotSupportedError");
    assert_eq!(media_ui::shown(NodeId(d.id)).pip, None);
}
