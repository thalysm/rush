//! Controles do navegador em `<video controls>` (ponteiro, teclado, menu e
//! quando somem), legendas (`<track>`, `addTextTrack`) e a carga. O motor de
//! mídia é este teste: ele recebe os comandos e conta o estado, como o
//! processo do navegador.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use rush_engine::{Credentials, Page, Request, RequestMode, Resource, ResourceLoader, Response};
use rush_gfx::{FontSpec, LineMetrics, Rect, TextMeasurer};
use rush_layout::media_ui::{self, place, MediaUi, Part};
use rush_webapi::{Button, MediaCmd, Modifiers, Options, WebRuntime};

/// Endereço, modo e credenciais de um pedido.
type Asked = (String, RequestMode, Credentials);

/// Responde `/pt.vtt`, `/en.vtt` e `/ruim.vtt`; anota os pedidos.
#[derive(Default)]
struct Fake(Mutex<Vec<Asked>>);

const PT: &str = "WEBVTT\n\num\n00:01.000 --> 00:03.000\n<i>Olá</i>\n\n\
                  00:03.000 --> 00:04.000\ndois\n\n00:03.500 --> 00:06.000 line:0\ntrês";

impl ResourceLoader for Fake {
    fn fetch(&self, url: &str) -> Result<Resource, String> {
        let body = match url.rsplit('/').next() {
            Some("pt.vtt") => PT.to_string(),
            Some("en.vtt") => PT.replace("Olá", "Hello"),
            Some("ruim.vtt") => "<!doctype html>".into(),
            _ => return Err(format!("sem rede: {url}")),
        };
        Ok(Resource {
            url: url.into(),
            status: 200,
            content_type: "text/vtt".into(),
            body: body.into_bytes(),
        })
    }

    fn request(&self, req: &Request) -> Result<Response, String> {
        let asked = (req.url.clone(), req.mode, req.credentials);
        self.0.lock().unwrap().push(asked);
        Ok(Response::from_resource(self.fetch(&req.url)?))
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

struct Tab {
    page: Page,
    web: WebRuntime,
    net: Arc<Fake>,
    /// O que o elemento toca, segundo o motor.
    id: u32,
    time: f64,
    paused: bool,
    cmds: Vec<MediaCmd>,
}

const VIDEO: Rect = Rect::new(0.0, 0.0, 640.0, 360.0);

impl Tab {
    fn new(html: &str) -> Tab {
        let net = Arc::new(Fake::default());
        let mut page = Page::from_html("https://exemplo.test/", html, net.as_ref());
        let web = WebRuntime::new(&mut page, net.clone(), Options::default());
        let mut t = Tab {
            page,
            web,
            net,
            id: 0,
            time: 0.0,
            paused: true,
            cmds: Vec::new(),
        };
        t.settle();
        t.js(
            "window.seen = []; var v = document.querySelector('video,audio');
             ['play','pause','volumechange','ratechange','seeked'].forEach(k =>
               v.addEventListener(k, () => seen.push(k)));",
        );
        let load = t.take();
        t.id = load.0;
        t.report();
        t
    }

    /// Um `<video controls>` de 640×360 com 100 s, já carregado.
    fn video() -> Tab {
        Tab::new(
            "<body style='margin:0'><video controls width=640 height=360 \
             style='display:block' src=/a.mp4></video><p id=fora>fora</p></body>",
        )
    }

    fn js(&mut self, src: &str) -> String {
        self.web
            .eval(&mut self.page, src)
            .unwrap_or_else(|e| panic!("erro JS: {e}\nfonte: {src}"))
    }

    fn seen(&mut self) -> String {
        self.settle();
        self.js("seen.splice(0).join(' ')")
    }

    fn settle(&mut self) {
        for _ in 0..20 {
            self.web.run_tasks(&mut self.page, Duration::from_secs(1));
            self.web.run_timers(&mut self.page);
            if self.web.is_dirty(&self.page) {
                let _ = self.web.layout(&mut self.page, 800.0, 600.0, &Fixed);
            }
            if self.web.is_quiet() {
                break;
            }
        }
    }

    fn take(&mut self) -> (u32, Vec<MediaCmd>) {
        let c = self.web.take_media_commands();
        let id = c.first().map_or(self.id, |c| c.0);
        (id, c.into_iter().map(|c| c.1).collect())
    }

    /// O motor obedece aos comandos e conta como ficou.
    fn engine(&mut self) {
        for c in self.take().1 {
            match &c {
                MediaCmd::Play => self.paused = false,
                MediaCmd::Pause => self.paused = true,
                MediaCmd::Seek(t) => self.time = *t,
                _ => {}
            }
            self.cmds.push(c);
        }
        self.report();
    }

    fn report(&mut self) {
        let (t, p) = (self.time, self.paused);
        self.web
            .apply_media_state(&mut self.page, self.id, 4, 100.0, t, p, false, false);
        self.settle();
    }

    fn ui(&self) -> std::rc::Rc<MediaUi> {
        media_ui::shown(rush_dom::NodeId(self.id))
    }

    fn at(&self, p: Part) -> (f32, f32) {
        let c = place(VIDEO, true, &self.ui());
        let r = c.rect(p).unwrap_or_else(|| panic!("sem {p:?}"));
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    fn move_to(&mut self, x: f32, y: f32) {
        self.web.mouse_move(&mut self.page, x, y);
        self.settle();
    }

    fn click_at(&mut self, (x, y): (f32, f32)) {
        self.move_to(x, y);
        let m = Modifiers::default();
        self.web.click(&mut self.page, x, y, Button::Left, m);
        self.engine();
    }

    fn click(&mut self, p: Part) {
        self.click_at(self.at(p));
    }

    fn key(&mut self, k: &str) -> bool {
        let m = Modifiers::default();
        let free = self.web.key(&mut self.page, k, k, true, m);
        self.engine();
        !free
    }

    /// Passa o tempo, com o motor contando a posição.
    fn wait(&mut self, ms: f64) {
        let mut left = ms;
        while left > 0.0 {
            let d = left.min(100.0);
            left -= d;
            self.web.advance_clock(d);
            if !self.paused {
                self.time += d / 1000.0;
            }
            self.web.run_timers(&mut self.page);
            self.report();
        }
    }
}

#[test]
fn mouse_works_every_control() {
    let mut t = Tab::video();
    t.click(Part::Play);
    assert!(!t.paused);
    assert_eq!(t.seen(), "play");
    t.click(Part::Mute);
    assert_eq!(t.js("v.muted"), "true");
    // Arrastar a barra do volume traz o som de volta.
    let (x, y) = t.at(Part::Volume);
    t.click_at((x, y));
    assert_eq!(t.js("v.muted + ' ' + v.volume.toFixed(1)"), "false 0.5");
    assert_eq!(t.seen(), "volumechange volumechange");
    // A linha do tempo segue o ponteiro enquanto o botão está preso.
    let (x, y) = t.at(Part::Track);
    let m = Modifiers::default();
    t.move_to(x, y);
    t.web.mouse_down(&mut t.page, x, y, Button::Left, m);
    t.move_to(x + 156.0, y + 200.0);
    t.web
        .mouse_up(&mut t.page, x + 156.0, y + 200.0, Button::Left, m);
    t.engine();
    assert!((t.time - 75.0).abs() < 1.0, "{}", t.time);
    assert!(!t.paused, "arrastar não pausa");
    // No meio do vídeo, tocar e pausar.
    t.click_at((300.0, 100.0));
    assert!(t.paused);
    t.click(Part::Fullscreen);
    assert_eq!(t.js("document.fullscreenElement === v"), "true");
    assert_eq!(t.web.take_fullscreen_request(), Some(true));
    assert!(t.ui().fullscreen);
}

#[test]
fn muted_in_the_html_reaches_the_engine() {
    let html = "<video muted src=/a.mp4></video>";
    let mut page = Page::from_html("https://exemplo.test/", html, &Fake::default());
    let mut web = WebRuntime::new(&mut page, Arc::new(Fake::default()), Options::default());
    let c: Vec<MediaCmd> = web.take_media_commands().into_iter().map(|c| c.1).collect();
    assert!(
        matches!(c[..], [MediaCmd::Load(_), MediaCmd::SetVolume(_, true)]),
        "{c:?}"
    );
}

#[test]
fn settings_menu_changes_the_speed() {
    let mut t = Tab::video();
    t.click(Part::Settings);
    let ask = t.web.take_picker().expect("menu");
    assert_eq!(ask.kind, "select");
    let labels: Vec<&str> = ask.options.iter().map(|o| &*o.label).collect();
    assert!(labels.contains(&"1,5×"), "{labels:?}");
    let on: Vec<&str> = ask
        .options
        .iter()
        .filter(|o| o.selected)
        .map(|o| &*o.label)
        .collect();
    assert_eq!(on, ["Normal"]);
    let pick = ask.options.iter().find(|o| o.label == "1,5×").unwrap().id;
    t.web
        .picker_value(&mut t.page, ask.node, &pick.to_string(), true);
    t.engine();
    assert_eq!(t.js("v.playbackRate"), "1.5");
    assert_eq!(t.seen(), "ratechange");
    assert!(t
        .cmds
        .iter()
        .any(|c| matches!(c, MediaCmd::SetPlaybackRate(r) if *r == 1.5)));
}

#[test]
fn keyboard_works_the_focused_video() {
    let mut t = Tab::video();
    t.js("v.focus()");
    assert!(t.key(" "));
    assert!(!t.paused);
    t.key("ArrowRight");
    t.key("ArrowRight");
    t.key("ArrowLeft");
    assert_eq!(t.time, 5.0);
    t.key("End");
    assert_eq!(t.time, 100.0);
    t.key("Home");
    assert_eq!(t.time, 0.0);
    t.key("ArrowDown");
    t.key("ArrowDown");
    assert_eq!(t.js("v.volume.toFixed(2)"), "0.90");
    assert!(t.ui().volume_open);
    t.key("m");
    assert_eq!(t.js("v.muted"), "true");
    // Baixar o volume não acorda o som; aumentar, sim.
    t.key("ArrowDown");
    assert_eq!(t.js("v.muted"), "true");
    t.key("ArrowUp");
    assert_eq!(t.js("v.muted"), "false");
    t.key("m");
    t.key("f");
    assert_eq!(t.js("document.fullscreenElement === v"), "true");
    t.key("f");
    assert_eq!(t.js("document.fullscreenElement"), "null");
    // Com Ctrl, ou se a página trata a tecla, não é dos controles.
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    t.web.key(&mut t.page, "m", "KeyM", true, ctrl);
    t.js("v.addEventListener('keydown', e => e.preventDefault())");
    t.key("m");
    assert_eq!(t.js("v.muted"), "true");
}

#[test]
fn controls_leave_after_three_idle_seconds_and_come_back() {
    let mut t = Tab::video();
    t.move_to(300.0, 100.0);
    t.wait(5000.0);
    assert_eq!(t.ui().alpha, 1.0, "pausado, ficam");
    t.click_at((300.0, 100.0));
    t.wait(2500.0);
    assert_eq!(t.ui().alpha, 1.0);
    // A página refeita manda o ponteiro de novo, no mesmo lugar.
    t.move_to(300.0, 100.0);
    t.wait(1000.0);
    assert_eq!(t.ui().alpha, 0.0);
    // Escondidos, o tempo que passa não refaz nada na página.
    let before = t.page.doc.epoch();
    t.wait(1000.0);
    assert_eq!(t.page.doc.epoch(), before);
    t.move_to(310.0, 110.0);
    t.wait(300.0);
    assert_eq!(t.ui().alpha, 1.0);
    // Sobre um botão, ficam; fora da página, somem.
    let (x, y) = t.at(Part::Mute);
    t.move_to(x, y);
    t.wait(5000.0);
    assert_eq!(t.ui().alpha, 1.0);
    t.web.mouse_leave(&mut t.page);
    t.wait(1000.0);
    assert_eq!(t.ui().alpha, 0.0);
    t.click_at((300.0, 100.0));
    t.wait(300.0);
    assert_eq!(t.ui().alpha, 1.0, "pausar mostra de novo");
}

#[test]
fn hovering_the_line_shows_the_time_there() {
    let mut t = Tab::video();
    let (x, y) = t.at(Part::Track);
    t.move_to(x, y);
    assert!((t.ui().aim.unwrap() - 0.5).abs() < 0.01);
    assert_eq!(t.ui().buffered, [(0.0, 100.0)]);
    let tree = t.web.layout(&mut t.page, 800.0, 600.0, &Fixed);
    let texts: Vec<String> = tree
        .items
        .iter()
        .filter_map(|i| match i {
            rush_gfx::DisplayItem::Text { text, .. } => Some(text.to_string()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|s| s == "0:50"), "{texts:?}");
    assert!(texts.iter().any(|s| s == "0:00 / 1:40"), "{texts:?}");
    t.move_to(300.0, 100.0);
    assert_eq!(t.ui().aim, None);
}

#[test]
fn the_timeline_does_not_drag_the_card_around_it() {
    let mut t = Tab::new(
        "<body style='margin:0'><div draggable=true><video controls width=640 height=360 \
         style='display:block' src=/a.mp4></video></div></body>",
    );
    let m = Modifiers::default();
    let (x, y) = t.at(Part::Track);
    t.move_to(x, y);
    t.web.mouse_down(&mut t.page, x, y, Button::Left, m);
    assert_eq!(t.web.drag_armed(), None);
    t.move_to(x + 156.0, y);
    assert!(t.web.drag_begin(&mut t.page, x + 156.0, y, m).is_none());
    t.web.mouse_up(&mut t.page, x + 156.0, y, Button::Left, m);
    t.engine();
    assert!(t.time > 50.0, "{}", t.time);
    // Pela imagem o cartão vai junto.
    t.web.mouse_down(&mut t.page, 300.0, 100.0, Button::Left, m);
    assert!(t.web.drag_armed().is_some());
}

#[test]
fn a_video_without_controls_is_left_alone() {
    let mut t = Tab::new("<body style='margin:0'><video width=640 height=360 src=/a.mp4></video>");
    t.click_at((300.0, 340.0));
    assert!(t.paused);
    let before = t.page.doc.epoch();
    t.wait(1000.0);
    assert_eq!(t.page.doc.epoch(), before);
}

// ---------------------------------------------------------------- legendas

impl Tab {
    /// O vídeo com `tracks` dentro.
    fn captioned(tracks: &str) -> Tab {
        let mut t = Tab::new(&format!(
            "<body style='margin:0'><video controls width=640 height=360 \
             style='display:block' src=/a.mp4>{tracks}</video></body>"
        ));
        t.net_idle();
        t
    }

    /// Espera os pedidos à rede (outra thread) acabarem.
    fn net_idle(&mut self) {
        for _ in 0..200 {
            self.settle();
            if self.web.is_quiet() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("a rede não acabou");
    }

    /// O texto de cada legenda na tela.
    fn cues(&self) -> Vec<String> {
        rush_layout::cues::shown(rush_dom::NodeId(self.id))
            .iter()
            .map(|c| {
                let l: Vec<String> = c
                    .lines
                    .iter()
                    .map(|l| l.iter().map(|r| &*r.text).collect())
                    .collect();
                l.join("|")
            })
            .collect()
    }

    fn play_from(&mut self, t: f64) {
        self.js(&format!("v.currentTime = {t}; v.play(); 0"));
        self.engine();
    }

    fn asked(&self) -> Vec<Asked> {
        self.net.0.lock().unwrap().clone()
    }
}

#[test]
fn default_track_shows_each_cue_on_time() {
    let mut t = Tab::captioned("<track default src=pt.vtt srclang=pt label=Português>");
    t.js("window.log = []; var k = v.textTracks[0];
         k.oncuechange = () => log.push([...k.activeCues].map(c => c.text).join('+') || '-');
         k.cues[0].onenter = () => log.push('entra'); k.cues[0].onexit = () => log.push('sai'); 0");
    assert_eq!(t.js("k.mode + k.cues.length + k.language"), "showing3pt");
    assert_eq!(t.js("document.querySelector('track').readyState"), "2");
    assert_eq!(t.ui().captions, Some(true));
    assert!(t.cues().is_empty());
    t.play_from(0.0);
    t.wait(900.0);
    assert!(t.cues().is_empty(), "{:?}", t.cues());
    t.wait(200.0);
    assert_eq!(t.cues(), ["Olá"]);
    t.wait(1700.0);
    assert_eq!(t.cues(), ["Olá"]);
    t.wait(300.0);
    assert_eq!(t.cues(), ["dois"]);
    t.wait(500.0);
    assert_eq!(t.cues(), ["dois", "três"]);
    t.wait(3000.0);
    assert!(t.cues().is_empty());
    assert_eq!(
        t.js("log.join(' ')"),
        "entra <i>Olá</i> sai dois dois+três três -"
    );
}

#[test]
fn cue_times_follow_the_playback_rate_and_seeks() {
    let mut t = Tab::captioned("<track default src=pt.vtt>");
    // Pausado, a busca já troca a fala.
    t.js("v.currentTime = 1.5");
    t.engine();
    assert_eq!(t.cues(), ["Olá"]);
    t.js("v.currentTime = 50");
    t.engine();
    assert!(t.cues().is_empty());
    // O relógio entre um aviso e outro do motor conta a velocidade.
    t.js("v.playbackRate = 2; v.currentTime = 0.6; v.play(); 0");
    t.engine();
    t.web.advance_clock(150.0);
    t.settle();
    assert!(t.cues().is_empty());
    t.web.advance_clock(70.0);
    t.settle();
    assert_eq!(t.cues(), ["Olá"]);
}

#[test]
fn only_what_is_turned_on_is_fetched_with_the_media_cors() {
    let two = "<track src=https://outra.test/pt.vtt label=PT><track src=/en.vtt label=EN>";
    let mut t = Tab::captioned(two);
    assert!(t.asked().is_empty(), "desligadas não carregam");
    t.js("v.textTracks[0].mode = 'hidden'");
    t.net_idle();
    // Sem `crossorigin`, a rede recusa o que não é da mesma origem.
    assert_eq!(
        t.asked(),
        [(
            "https://outra.test/pt.vtt".into(),
            RequestMode::SameOrigin,
            Credentials::SameOrigin
        )]
    );
    for (attr, cred) in [
        ("anonymous", Credentials::SameOrigin),
        ("use-credentials", Credentials::Include),
    ] {
        let mut t = Tab::new(&format!(
            "<video crossorigin={attr} src=/a.mp4>\
             <track default src=https://outra.test/pt.vtt></video>"
        ));
        t.net_idle();
        let a = t.asked();
        assert_eq!((a.len(), a[0].1, a[0].2), (1, RequestMode::Cors, cred));
    }
}

#[test]
fn menu_button_and_key_choose_the_caption() {
    let mut t = Tab::captioned(
        "<track src=pt.vtt label=Português><track src=en.vtt srclang=en>\
         <track kind=metadata src=pt.vtt>",
    );
    t.play_from(1.5);
    assert_eq!(t.ui().captions, Some(false));
    t.click(Part::Captions);
    let ask = t.web.take_picker().expect("menu");
    let labels: Vec<&str> = ask.options.iter().map(|o| &*o.label).collect();
    assert_eq!(labels, ["Desativada", "Português", "Inglês"]);
    let id = ask.options[2].id.to_string();
    t.web.picker_value(&mut t.page, ask.node, &id, true);
    t.net_idle();
    assert_eq!(t.cues(), ["Hello"]);
    assert_eq!(
        t.js("[...v.textTracks].map(t => t.mode).join(' ')"),
        "disabled showing disabled"
    );
    // A tecla C desliga e volta com a mesma.
    t.js("v.focus()");
    assert!(t.key("c"));
    assert!(t.cues().is_empty());
    t.key("c");
    assert_eq!(t.cues(), ["Hello"]);
    // Com os controles escondidos, o clique que chega junto com o ponteiro
    // também vale.
    let at = t.at(Part::Captions);
    t.move_to(300.0, 100.0);
    t.wait(3500.0);
    assert_eq!(t.ui().alpha, 0.0);
    t.click_at(at);
    let ask = t.web.take_picker().expect("menu");
    t.web.picker_value(&mut t.page, ask.node, &id, true);
    // Com uma só, o botão liga e desliga.
    t.js("document.querySelector('track').remove()");
    t.net_idle();
    t.click(Part::Captions);
    assert!(t.web.take_picker().is_none());
    assert_eq!(t.ui().captions, Some(false));
}

#[test]
fn broken_file_fires_error_and_leaves_the_menu() {
    let mut t = Tab::captioned("<track src=ruim.vtt><track src=nada.vtt>");
    t.js(
        "window.bad = 0; document.querySelectorAll('track').forEach(k => {
           k.onerror = () => bad++; k.track.mode = 'showing'; }); 0",
    );
    t.net_idle();
    assert_eq!(t.js("bad"), "2");
    assert_eq!(t.js("document.querySelector('track').readyState"), "3");
    assert_eq!(t.ui().captions, None);
    // Trocar o endereço carrega de novo.
    t.js("document.querySelector('track').src = 'pt.vtt'");
    t.net_idle();
    assert_eq!(t.js("v.textTracks[0].cues.length"), "3");
    assert_eq!(t.ui().captions, Some(true));
}

#[test]
fn script_made_cues_show_change_and_go() {
    let mut t = Tab::captioned("");
    t.js(
        "window.log = []; v.textTracks.onaddtrack = e => log.push('add ' + e.track.label);
         v.textTracks.onchange = () => log.push('change');
         var k = v.addTextTrack('captions', 'Feita'); k.mode = 'showing';
         var c = new VTTCue(0, 10, 'a\\n<b>b</b>'); k.addCue(c); 0",
    );
    t.net_idle();
    assert_eq!(t.cues(), ["a|b"]);
    assert_eq!(t.js("log.join(', ')"), "add Feita, change");
    t.js("c.text = 'outra'");
    t.settle();
    assert_eq!(t.cues(), ["outra"]);
    t.js("c.line = 0; c.align = 'nada'; c.pauseOnExit = true; c.endTime = 1; 0");
    assert_eq!(t.js("c.line + c.align"), "0center");
    t.play_from(0.5);
    t.wait(400.0);
    assert!(!t.paused);
    t.wait(300.0);
    t.engine();
    assert!(t.paused, "pauseOnExit");
    t.js("k.removeCue(c); v.currentTime = 0.5; 0");
    t.engine();
    assert!(t.cues().is_empty());
    assert_eq!(
        t.js(
            "var h = new VTTCue(0, 1, '<v Ana>oi <c.x>&lt;</c></v>').getCueAsHTML();
              h.firstChild.title + h.textContent + h.querySelector('.x').localName"
        ),
        "Anaoi <span"
    );
    assert_eq!(
        t.js("try { k.addCue(new VTTCue(NaN, 1, '')) } catch (e) { e.name }"),
        "TypeError"
    );
}

// ------------------------------------------------------------------- carga

const LOG: &str = "window.log = []; ['loadstart', 'durationchange', 'loadedmetadata', \
    'loadeddata', 'canplay', 'play', 'playing', 'pause', 'ended'].forEach(k => \
    document.querySelectorAll('video,audio').forEach(m => \
    m.addEventListener(k, () => log.push(k + ':' + m.duration)))); 0";

#[test]
fn metadata_waits_for_the_real_duration() {
    let mut page = Page::from_html(
        "https://exemplo.test/",
        "<video src=/a.mp4></video>",
        &Fake::default(),
    );
    let mut web = WebRuntime::new(&mut page, Arc::new(Fake::default()), Options::default());
    let step = |page: &mut Page, web: &mut WebRuntime, js: &str| {
        web.run_tasks(page, Duration::from_secs(1));
        let r = web.eval(page, js).unwrap();
        web.run_tasks(page, Duration::from_secs(1));
        r
    };
    web.eval(&mut page, LOG).unwrap();
    let id = web.take_media_commands()[0].0;
    let now = "log.splice(0).join(' ') + '|' + document.querySelector('video').duration";
    assert_eq!(step(&mut page, &mut web, now), "loadstart:NaN|NaN");
    // `play()` durante a carga: o motor ainda não sabe dele.
    step(
        &mut page,
        &mut web,
        "document.querySelector('video').play(); 0",
    );
    web.apply_media_state(&mut page, id, 4, f64::NAN, 0.0, true, false, false);
    assert_eq!(step(&mut page, &mut web, now), "play:NaN|NaN");
    web.apply_media_state(&mut page, id, 4, 7.5, 0.0, true, false, false);
    assert_eq!(
        step(&mut page, &mut web, now),
        "durationchange:7.5 loadedmetadata:7.5 loadeddata:7.5 canplay:7.5 playing:7.5|7.5"
    );
    web.apply_media_state(&mut page, id, 4, 7.5, 0.1, false, false, false);
    web.apply_media_state(&mut page, id, 4, 7.5, 7.5, true, true, false);
    assert_eq!(step(&mut page, &mut web, now), "pause:7.5 ended:7.5|7.5");
}

#[test]
fn play_answers_when_there_is_something_to_play() {
    let mut t = Tab::video();
    let id = t.take().0;
    t.js(
        "window.r = []; window.go = () => v.play().then(() => r.push('ok ' + v.duration),
        e => r.push(e.name)); v.addEventListener('pause', () => r.push('pause')); 0",
    );
    let step = |t: &mut Tab, js: &str| {
        t.js(js);
        t.settle();
        t.js("r.splice(0).join()")
    };
    // Fonte nova: a promessa espera os metadados, e o "pausado" que o motor
    // manda antes de receber a ordem não vira `pause`.
    assert_eq!(step(&mut t, "v.src = '/b.mp4'; go(); 0"), "");
    let say = |t: &mut Tab, ready, dur, paused, error| {
        t.web
            .apply_media_state(&mut t.page, id, ready, dur, 0.0, paused, false, error);
    };
    say(&mut t, 4, 9.0, true, false);
    say(&mut t, 4, 9.0, true, false);
    assert_eq!(step(&mut t, "0"), "ok 9");
    say(&mut t, 4, 9.0, false, false);
    assert_eq!(step(&mut t, "go(); 0"), "ok 9");
    // Já tocando, quem para é o motor.
    say(&mut t, 4, 9.0, true, false);
    assert_eq!(step(&mut t, "0"), "pause");
    assert_eq!(
        step(&mut t, "v.src = '/c.mp4'; go(); v.pause(); 0"),
        "pause,AbortError"
    );
    assert_eq!(step(&mut t, "go(); v.src = '/d.mp4'; 0"), "AbortError");
    assert_eq!(step(&mut t, "go(); 0"), "");
    // Reprodução automática bloqueada, ainda durante a carga.
    t.web.refuse_play(id);
    assert_eq!(step(&mut t, "0"), "NotAllowedError,pause");
    assert_eq!(step(&mut t, "go(); 0"), "");
    say(&mut t, 0, f64::NAN, true, true);
    assert!(step(&mut t, "0").ends_with("NotSupportedError"));
}

#[test]
fn media_loads_from_source_children_and_out_of_the_page() {
    let loads = |html: &str, js: &str| -> Vec<String> {
        let mut page = Page::from_html("https://exemplo.test/", html, &Fake::default());
        let mut web = WebRuntime::new(&mut page, Arc::new(Fake::default()), Options::default());
        web.eval(&mut page, js).unwrap();
        web.run_tasks(&mut page, Duration::from_secs(1));
        let cmds = web.take_media_commands().into_iter();
        cmds.filter_map(|c| match c.1 {
            MediaCmd::Load(l) => Some(l.url.replace("https://exemplo.test/", "")),
            _ => None,
        })
        .collect()
    };
    let pick = "<source src=a.flv type=video/x-flv><source src=b.mp4 type=video/mp4>";
    assert_eq!(loads(&format!("<video>{pick}</video>"), "0"), ["b.mp4"]);
    assert_eq!(loads("", "new Audio('c.mp3'); 0"), ["c.mp3"]);
    // Fora da página e depois dentro: uma carga só.
    let put =
        "var v = document.createElement('video'); v.src = 'd.mp4'; document.body.append(v); 0";
    assert_eq!(loads("", put), ["d.mp4"]);
    let late = "document.querySelector('video').append(Object.assign(
        document.createElement('source'), {src: 'e.mp4'})); 0";
    assert_eq!(loads("<video></video>", late), ["e.mp4"]);
    // `preload=none` espera o `play()`.
    let html = "<video preload=none src=f.mp4></video>";
    assert!(loads(html, "0").is_empty());
    assert_eq!(
        loads(html, "document.querySelector('video').play(); 0"),
        ["f.mp4"]
    );
}

/// O arquivo chega aos poucos: os eventos e o `readyState` contam o que há.
#[test]
fn a_file_that_arrives_in_parts_tells_the_page_how_it_goes() {
    use rush_ipc::MediaFileMsg;
    let mut t = Tab::new("<body><video src=/a.mp4></video>");
    t.js("v.src = '/b.mp4'; 0");
    t.settle();
    let Some(MediaCmd::Load(load)) = t.take().1.pop() else {
        panic!("sem carga");
    };
    t.js(
        "['loadstart', 'progress', 'suspend', 'stalled', 'loadedmetadata', 'loadeddata',
          'canplay', 'canplaythrough', 'waiting', 'playing', 'seeking', 'error', 'resize',
          'pause', 'emptied'].forEach(k => v.addEventListener(k, () => seen.push(k)));
         seen.length = 0;
         window.st = () => [v.readyState, v.networkState, v.buffered.length &&
           v.buffered.start(0) + '-' + v.buffered.end(0), v.videoWidth, v.error && v.error.code].join();",
    );
    let file = |load: u32, end: f64| MediaFileMsg {
        load,
        loading: true,
        progress: true,
        buffered: if end > 0.0 { vec![(0.0, end)] } else { vec![] },
        ..MediaFileMsg::default()
    };
    // Conta um estado; devolve os eventos que saíram e o que a página lê.
    let say = |t: &mut Tab, f: MediaFileMsg, ready: u8, at: f64, paused: bool| {
        t.web.advance_clock(400.0);
        let error = f.failure > 0;
        let d = if ready > 0 { 60.0 } else { f64::NAN };
        let id = t.id;
        if t.web.apply_media_file(id, f) {
            t.web
                .apply_media_state(&mut t.page, id, ready, d, at, paused, false, error);
        }
        let seen = t.seen();
        format!("{seen}|{}", t.js("st()"))
    };
    let n = load.load;
    // Da carga anterior: não vale nada.
    assert_eq!(say(&mut t, file(n - 1, 9.0), 4, 0.0, true), "|0,2,0,0,");
    let f = MediaFileMsg {
        size: Some((640, 360)),
        ..file(n, 0.0)
    };
    assert_eq!(
        say(&mut t, f, 1, 0.0, true),
        "progress resize loadedmetadata|1,2,0,640,"
    );
    assert_eq!(
        say(&mut t, file(n, 2.0), 3, 0.0, true),
        "progress loadeddata canplay|3,2,0-2,640,"
    );
    t.js("v.play(); 0");
    say(&mut t, file(n, 5.0), 3, 0.1, false);
    // Faltou no meio, a rede parou, e voltou.
    let f = MediaFileMsg {
        stalled: true,
        progress: false,
        ..file(n, 5.0)
    };
    assert_eq!(
        say(&mut t, f, 2, 5.0, false),
        "stalled waiting|2,2,0-5,640,"
    );
    assert_eq!(
        say(&mut t, file(n, 30.0), 4, 5.1, false),
        "progress canplay canplaythrough playing|4,2,0-30,640,"
    );
    // A busca só acaba quando há o que mostrar lá.
    t.take();
    t.js("v.currentTime = 50; 0");
    let id = t.id;
    assert!(matches!(t.take().1[..], [MediaCmd::Seek(s)] if s == 50.0));
    say(&mut t, file(n, 30.0), 4, 5.2, false);
    assert_eq!(t.js("v.currentTime + ',' + v.seeking"), "50,true");
    let f = |seeking| MediaFileMsg {
        seeks: 1,
        seeking,
        loading: seeking,
        buffered: vec![(0.0, 30.0), (49.0, 60.0)],
        ..file(n, 0.0)
    };
    say(&mut t, f(true), 1, 50.0, false);
    assert_eq!(t.js("v.seeking"), "true");
    let r = say(&mut t, f(false), 4, 50.1, false);
    assert!(r.contains("suspend") && r.contains("seeked"), "{r}");
    assert_eq!(t.js("v.seeking + ',' + v.networkState"), "false,1");
    // A rede caiu.
    let f = MediaFileMsg {
        failure: 2,
        ..f(false)
    };
    let r = say(&mut t, f, 2, 50.2, true);
    assert!(r.contains("error") && r.ends_with(",2"), "{r}");
    assert_eq!(
        t.js("(v.error instanceof MediaError) + ',' + (v.error === v.error)"),
        "true,true"
    );
    let _ = id;
}

#[test]
fn preload_and_autoplay_decide_how_much_to_load() {
    let load = |html: &str| {
        let mut page = Page::from_html("https://exemplo.test/x", html, &Fake::default());
        let mut web = WebRuntime::new(&mut page, Arc::new(Fake::default()), Options::default());
        web.run_tasks(&mut page, Duration::from_secs(1));
        let cmds = web.take_media_commands();
        cmds.into_iter().find_map(|c| match c.1 {
            MediaCmd::Load(l) => Some(l.metadata_only),
            _ => None,
        })
    };
    assert_eq!(load("<video src=a.mp4></video>"), Some(true));
    assert_eq!(load("<video preload=none src=a.mp4></video>"), None);
    for attr in [
        "preload=auto",
        "preload",
        "autoplay",
        "preload=metadata autoplay",
    ] {
        let l = load(&format!("<video {attr} src=a.mp4></video>"));
        assert_eq!(l, Some(false), "{attr}");
    }
}
