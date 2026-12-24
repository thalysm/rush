//! Controles do navegador em `<video controls>`: ponteiro, teclado, menu e
//! quando somem. O motor de mídia é este teste: ele recebe os comandos e
//! conta o estado, como o processo do navegador.

use std::sync::Arc;
use std::time::Duration;

use rush_engine::{Page, Resource, ResourceLoader};
use rush_gfx::{FontSpec, LineMetrics, Rect, TextMeasurer};
use rush_layout::media_ui::{self, place, MediaUi, Part};
use rush_webapi::{Button, MediaCmd, Modifiers, Options, WebRuntime};

struct Fake;

impl ResourceLoader for Fake {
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

struct Tab {
    page: Page,
    web: WebRuntime,
    /// O que o elemento toca, segundo o motor.
    id: u32,
    time: f64,
    paused: bool,
    cmds: Vec<MediaCmd>,
}

const VIDEO: Rect = Rect::new(0.0, 0.0, 640.0, 360.0);

impl Tab {
    fn new(html: &str) -> Tab {
        let loader = Arc::new(Fake);
        let mut page = Page::from_html("https://exemplo.test/", html, loader.as_ref());
        let web = WebRuntime::new(&mut page, loader, Options::default());
        let mut t = Tab {
            page,
            web,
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
fn a_video_without_controls_is_left_alone() {
    let mut t = Tab::new("<body style='margin:0'><video width=640 height=360 src=/a.mp4></video>");
    t.click_at((300.0, 340.0));
    assert!(t.paused);
    let before = t.page.doc.epoch();
    t.wait(1000.0);
    assert_eq!(t.page.doc.epoch(), before);
}
