//! A roda do mouse: o evento `wheel` da página sem travar a rolagem.
//!
//! Só um ouvinte não passivo embaixo do ponteiro pode segurar a página:
//!
//! - ninguém ouve, ou só ouvintes passivos: a página rola na hora, e quem
//!   ouve fica sabendo depois do quadro ([`Renderer::tell_wheels`]), com os
//!   passos somados;
//! - alguém pode cancelar: ele é perguntado no primeiro passo do gesto. Se
//!   deixar rolar, o resto do gesto não espera mais por ele (o evento vai com
//!   `cancelable: false`, como no Chrome); se cancelar, cada passo pergunta;
//! - quem pode cancelar e não responde em [`PATIENCE`], porque um script
//!   ocupa a página ou porque o próprio ouvinte demora, perde a vez: a página
//!   rola e o evento chega depois, sem poder ser cancelado (o prazo é o do
//!   Firefox).
//!
//! `Ctrl`+roda é sempre perguntado: mapas e editores o usam para o zoom
//! deles. Sem quem cancele, o navegador dá zoom na página.

use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use rush_core::motion::SCROLL_MS;
use rush_dom::NodeId;
use rush_engine::Page;
use rush_ipc::{Button, Mods, ToBrowser, Unhandled, Wheel};
use rush_webapi::{breathe, WheelListening};

use super::{devtools, mods, PageState, Renderer};
use crate::js::PageJs;

/// Quanto esperar por quem pode cancelar.
const PATIENCE: Duration = Duration::from_millis(400);
/// Sem passos por este tempo, o gesto acabou.
const GESTURE_GAP: Duration = Duration::from_millis(500);
/// O ponteiro andou mais que isto (px): outro gesto.
const GESTURE_SLOP: f32 = 10.0;

/// Gesto que a página já deixou rolar.
struct Free {
    at: (f32, f32),
    last: Instant,
    mods: Mods,
    /// Alguém ouve. Sem ninguém, nada a contar (achar o elemento sob o
    /// ponteiro a cada passo custa ~1 ms numa página grande).
    heard: bool,
    /// Quem recebe os passos: o gesto fica com o elemento em que começou,
    /// como no Chrome.
    target: Option<NodeId>,
}

#[derive(Default)]
pub(super) struct Wheels {
    free: Option<Free>,
    /// Passos já rolados que a página ainda não viu, e onde.
    untold: Option<(Wheel, (f32, f32))>,
    /// Passo que um ouvinte está decidindo agora.
    asking: Option<Wheel>,
    /// Desde quando a página deve uma resposta.
    since: Option<Instant>,
    /// Quem ouve, para decidir com o documento emprestado ao JS.
    heard: bool,
    /// Elementos que podem cancelar (`None`: a página toda).
    cancelers: Option<Vec<NodeId>>,
    /// Acorda o motor quando [`PATIENCE`] acaba.
    alarm: Option<Sender<Instant>>,
    /// A página cancelou o apertar do botão lateral.
    pub side_kept: bool,
}

impl Wheels {
    /// Há passos que a página ainda não viu.
    pub fn untold(&self) -> bool {
        self.untold.is_some()
    }

    /// Outro documento: o gesto e o elemento dele eram do anterior.
    pub fn new_page(&mut self) {
        (self.free, self.untold) = (None, None);
    }

    /// Antes de o documento ir para o JS.
    pub fn note_listeners(&mut self, js: &mut PageJs, page: &Page) {
        let most = js.web().wheel_heard();
        self.heard = most != WheelListening::Nobody;
        self.cancelers = match most {
            WheelListening::Active => js.web().wheel_cancelers(page),
            _ => Some(Vec::new()),
        };
    }

    /// O passo é do gesto que a página já deixou rolar?
    fn goes_free(&mut self, at: (f32, f32), w: &Wheel) -> bool {
        let same = self.free.as_ref().is_some_and(|f| {
            f.last.elapsed() < GESTURE_GAP
                && f.mods == w.mods
                && (f.at.0 - at.0).hypot(f.at.1 - at.1) <= GESTURE_SLOP
        });
        match self.free.as_mut().filter(|_| same && !w.mods.ctrl) {
            Some(f) => f.last = Instant::now(),
            None => self.free = None,
        }
        self.free.is_some()
    }

    fn free_heard(&self) -> bool {
        self.free.as_ref().is_some_and(|f| f.heard)
    }

    fn set_free(&mut self, at: (f32, f32), w: &Wheel, heard: bool) {
        let target = self.free.as_ref().and_then(|f| f.target);
        self.free = (!w.mods.ctrl).then(|| Free {
            at,
            last: Instant::now(),
            mods: w.mods,
            heard,
            target,
        });
    }

    fn tell_later(&mut self, w: &Wheel, at: (f32, f32)) {
        match self.untold.as_mut() {
            // Outras teclas: fica o passo mais novo.
            Some((old, pos)) if old.joins(w) => {
                old.join(w);
                *pos = at;
            }
            _ => self.untold = Some((*w, at)),
        }
    }

    /// Começa a contar o prazo da página.
    fn wait(&mut self) {
        if self.since.is_some() {
            return;
        }
        let now = Instant::now();
        self.since = Some(now);
        let alarm = self.alarm.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Instant>();
            let _ = std::thread::Builder::new()
                .name("rush-wheel".into())
                .spawn(move || {
                    for t in rx {
                        std::thread::sleep(t.saturating_duration_since(Instant::now()));
                        breathe::ask();
                    }
                });
            tx
        });
        let _ = alarm.send(now + PATIENCE);
    }

    fn overdue(&self) -> bool {
        self.since.is_some_and(|t| t.elapsed() >= PATIENCE)
    }
}

/// Botão lateral: voltar ou avançar, se a página não o usar.
pub(super) fn is_side(b: Button) -> bool {
    matches!(b, Button::Back | Button::Forward)
}

pub(super) fn js_button(b: Button) -> rush_webapi::Button {
    match b {
        Button::Left => rush_webapi::Button::Left,
        Button::Middle => rush_webapi::Button::Middle,
        Button::Right => rush_webapi::Button::Right,
        Button::Back => rush_webapi::Button::Back,
        Button::Forward => rush_webapi::Button::Forward,
    }
}

impl PageState {
    /// Até onde a página rola para a direita numa janela de `vw`.
    pub(super) fn max_x(&self, vw: f32) -> f32 {
        let w = self.live.as_ref().map_or(0.0, |l| l.tree.scroll_width);
        (w - vw).max(0.0)
    }

    /// A rolagem suave está andando.
    pub(super) fn moving(&self) -> bool {
        self.scroll.animating() || self.across.animating()
    }

    /// Rolagem em px de dispositivo.
    pub(super) fn scroll_px(&self, scale: f32) -> (i32, i32) {
        let px = |v: f32| (v * scale).round() as i32;
        (px(self.scroll_x), px(self.scroll_y))
    }

    /// Ponto da janela em coordenadas do documento.
    pub(super) fn on_page(&self, (x, y): (f32, f32)) -> (f32, f32) {
        (x + self.scroll_x, y + self.scroll_y)
    }
}

impl Renderer {
    pub(super) fn wheel(&mut self, w: Wheel) {
        self.wheels.since = None;
        let has_js = self.page.as_ref().is_some_and(|p| p.js.is_some());
        if w.silent || self.shot.frozen() || !has_js {
            self.wheel_default(&w);
            return;
        }
        let at = self.mouse.unwrap_or_default();
        let level = if self.wheels.goes_free(at, &w) {
            match self.wheels.free_heard() || self.wheel_heard() != WheelListening::Nobody {
                true => WheelListening::Passive,
                false => WheelListening::Nobody,
            }
        } else {
            self.wheel_level(at)
        };
        if level == WheelListening::Active {
            self.ask_wheel(w, at);
            return;
        }
        self.wheel_default(&w);
        let heard = level == WheelListening::Passive;
        self.wheels.set_free(at, &w, heard);
        if heard {
            self.wheels.tell_later(&w, at);
        }
    }

    /// O mais que alguém ouve a roda na página toda.
    fn wheel_heard(&mut self) -> WheelListening {
        let js = self.page.as_mut().and_then(|p| p.js.as_mut());
        js.map_or(WheelListening::Nobody, |js| js.web().wheel_heard())
    }

    /// Quem ouve a roda em `at` (px CSS da janela).
    fn wheel_level(&mut self, at: (f32, f32)) -> WheelListening {
        if self.wheel_heard() == WheelListening::Active {
            // Achar o elemento custa; só quando faz diferença.
            self.aim(at.0, at.1);
        }
        let Some(p) = self.page.as_mut() else {
            return WheelListening::Nobody;
        };
        let Some(js) = p.js.as_mut() else {
            return WheelListening::Nobody;
        };
        js.web().wheel_listening(&p.page)
    }

    /// Pergunta à página; ela tem [`PATIENCE`] para responder.
    fn ask_wheel(&mut self, w: Wheel, at: (f32, f32)) {
        self.wheels.asking = Some(w);
        self.wheels.wait();
        let ok = self
            .run_js(|js, page| js.wheel(page, at, (w.dx, w.dy), mods(w.mods), true))
            .unwrap_or(true);
        self.wheels.since = None;
        // Já rolou, enquanto o ouvinte pensava.
        if self.wheels.asking.take().is_none() {
            return;
        }
        if ok {
            self.wheel_default(&w);
            self.wheels.set_free(at, &w, true);
        }
    }

    /// O que a roda faz quando a página não a cancela.
    pub(super) fn wheel_default(&mut self, w: &Wheel) {
        if w.mods.ctrl && !w.silent {
            if w.dy != 0.0 {
                self.out.send(&ToBrowser::Unhandled(Unhandled::Zoom(w.dy)));
            }
            return;
        }
        self.scroll_by(rail(w), if w.smooth { SCROLL_MS } else { 0.0 });
    }

    /// Conta à página os passos que já rolaram.
    pub(super) fn tell_wheels(&mut self) {
        let Some((w, at)) = self.wheels.untold.take() else {
            return;
        };
        let now = self.now();
        let Some(p) = self.page.as_mut() else { return };
        let latched = self.wheels.free.as_ref().and_then(|f| f.target);
        let target = latched
            .filter(|n| n.index() < p.page.doc.len() && p.page.doc.is_connected(*n))
            .or_else(|| devtools::element_at(p, now, at.0, at.1));
        if let Some(f) = self.wheels.free.as_mut() {
            f.target = target;
        }
        self.run_js(|js, page| {
            js.aim(target);
            if js.web().wheel_listening(page) != WheelListening::Nobody {
                js.wheel(page, at, (w.dx, w.dy), mods(w.mods), false);
            }
        });
    }

    /// Um passo chegou com um script rodando. `false`: espera a página.
    pub(super) fn wheel_in_breath(&mut self, w: &Wheel) -> bool {
        let at = self.mouse.unwrap_or_default();
        if !w.silent && !self.wheels.goes_free(at, w) && self.may_cancel(at) {
            self.wheels.wait();
            return false;
        }
        self.wheel_now(w, at);
        true
    }

    /// Rola sem o documento, e conta à página depois.
    fn wheel_now(&mut self, w: &Wheel, at: (f32, f32)) {
        self.scroll_page(rail(w), if w.smooth { SCROLL_MS } else { 0.0 });
        if !w.silent {
            let heard = self.wheels.heard || self.wheels.free_heard();
            self.wheels.set_free(at, w, heard);
            if heard {
                self.wheels.tell_later(w, at);
            }
        }
    }

    /// Alguém que pode cancelar está embaixo do ponto, pelo layout pronto?
    fn may_cancel(&self, at: (f32, f32)) -> bool {
        let Some(list) = &self.wheels.cancelers else {
            return true;
        };
        let Some(p) = self.page.as_ref() else {
            return false;
        };
        let (x, y) = p.on_page(at);
        let over = |&n: &NodeId| {
            let a = p.live.as_ref().and_then(|l| l.anchor(n));
            a.is_some_and(|a| match a.fixed {
                true => a.rect.contains(at.0, at.1),
                false => a.rect.contains(x, y),
            })
        };
        list.iter().any(over)
    }

    /// O prazo da página acabou: o que estava com ela rola.
    pub(super) fn overdue_wheels(&mut self) {
        if !self.wheels.overdue() {
            return;
        }
        self.wheels.since = None;
        let at = self.mouse.unwrap_or_default();
        // Uma caixa com rolagem própria, ou o zoom, espera o script.
        if let Some(w) = self
            .wheels
            .asking
            .filter(|w| !w.mods.ctrl && self.wheel_is_ours(w))
        {
            self.wheels.asking = None;
            self.wheels.set_free(at, &w, true);
            self.scroll_page(rail(&w), if w.smooth { SCROLL_MS } else { 0.0 });
        }
        for (seq, w) in self.debug.take_wheels() {
            self.wheel_taken(seq);
            self.wheel_now(&w, at);
        }
    }

    /// Botão lateral solto: o navegador volta ou avança se a página deixar.
    pub(super) fn side_released(&mut self, ok: bool) {
        let canceled = !ok || std::mem::take(&mut self.wheels.side_kept);
        self.out
            .send(&ToBrowser::Unhandled(Unhandled::Side { canceled }));
    }
}

/// Um gesto quase reto no touchpad treme para o lado: vale o eixo dele.
pub(super) fn rail(w: &Wheel) -> (f32, f32) {
    let (ax, ay) = (w.dx.abs(), w.dy.abs());
    if ax * 4.0 < ay {
        (0.0, w.dy)
    } else if ay * 4.0 < ax {
        (w.dx, 0.0)
    } else {
        (w.dx, w.dy)
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use super::super::tests::{decode_sent, test_renderer};
    use super::super::Event;
    use super::*;
    use rush_ipc::{InputEvent, ToRenderer};

    type Sent = Arc<Mutex<Vec<u8>>>;

    /// Título e o que ficou para a janela.
    fn told(sent: &Sent) -> Vec<String> {
        let buf = std::mem::take(&mut *sent.lock().unwrap());
        decode_sent(&buf)
            .into_iter()
            .filter_map(|m| match m {
                ToBrowser::Title(t) => Some(t),
                ToBrowser::Unhandled(u) => Some(format!("{u:?}")),
                _ => None,
            })
            .collect()
    }

    fn page(script: &str) -> (Renderer, Sent) {
        let html = format!(
            "<style>body{{margin:0;width:2000px;height:5000px}} #a{{height:300px;background:#eee}}</style>
             <div id=a></div><script>var n=0;function T(e){{document.title=
             ++n+' '+e.deltaX+','+e.deltaY+' '+e.cancelable}}{script}</script>"
        );
        let (mut r, sent) = test_renderer(&html, true);
        r.render(0.0);
        r.input(InputEvent::MouseMove { x: 50.0, y: 50.0 });
        r.pump_js();
        told(&sent);
        (r, sent)
    }

    /// Depois de a rolagem parar (nela, os scripts esperam os quadros).
    fn settle(r: &mut Renderer) {
        std::thread::sleep(Duration::from_millis(200));
        r.pump_js();
    }

    fn step(dx: f32, dy: f32) -> Wheel {
        Wheel {
            dx,
            dy,
            ..Wheel::default()
        }
    }

    fn at(r: &Renderer) -> (f32, f32) {
        let p = r.page.as_ref().unwrap();
        (p.scroll_x, p.scroll_y)
    }

    #[test]
    fn nobody_listening_costs_nothing() {
        let (mut r, _sent) = page("");
        for _ in 0..3 {
            r.wheel(step(0.0, 40.0));
            assert!(!r.wheels.untold());
        }
        assert_eq!(at(&r), (0.0, 120.0));
        // Quem chega no meio do gesto ouve os passos seguintes.
        r.run_js(|js, page| {
            let _ = js.web().eval(page, "addEventListener('wheel',T)");
        });
        r.wheel(step(0.0, 40.0));
        assert!(r.wheels.untold());
    }

    #[test]
    fn a_gesture_stays_with_the_element_it_started_on() {
        let (mut r, sent) =
            page("addEventListener('wheel',e=>{document.title=++n+' '+(e.target.id||'corpo')})");
        // A página anda e `#a` sai de baixo do ponteiro.
        r.wheel(step(0.0, 280.0));
        settle(&mut r);
        let first = told(&sent);
        r.wheel(step(0.0, 40.0));
        settle(&mut r);
        assert_eq!(
            (first, told(&sent)),
            (vec!["1 corpo".into()], vec!["2 corpo".into()])
        );
        r.wheels.free = None;
        r.wheel(step(0.0, -320.0));
        settle(&mut r);
        assert_eq!(told(&sent), ["3 a"]);
        r.wheel(step(0.0, 320.0));
        settle(&mut r);
        assert_eq!(told(&sent), ["4 a"]);
    }

    #[test]
    fn a_hidden_tab_sleeps_with_steps_to_tell() {
        let (mut r, _sent) = page("addEventListener('wheel',T)");
        r.wheel(step(0.0, 40.0));
        assert!(r.wheels.untold());
        assert!(r.wait_time() <= Duration::from_millis(150));
        r.visible = false;
        r.last_hidden_pump = Instant::now();
        assert!(r.wait_time() > Duration::from_millis(500));
        r.wheels.new_page();
        assert!(!r.wheels.untold() && r.wheels.free.is_none());
    }

    #[test]
    fn a_passive_listener_hears_after_the_scroll() {
        // Na janela, o ouvinte é passivo: `preventDefault` não vale.
        let (mut r, sent) = page("addEventListener('wheel',e=>{e.preventDefault();T(e)})");
        r.wheel(step(0.0, 100.0));
        r.wheel(step(0.0, 40.0));
        assert_eq!(at(&r), (0.0, 140.0));
        assert!(told(&sent).is_empty(), "a rolagem não espera o script");
        settle(&mut r);
        assert_eq!(told(&sent), ["1 0,140 false"]);
        // Para o lado, até o fim da página.
        r.wheel(step(5000.0, 0.0));
        assert_eq!(at(&r), (1200.0, 140.0));
    }

    #[test]
    fn a_canceled_wheel_holds_the_page() {
        let (mut r, sent) = page("a.addEventListener('wheel',e=>{e.preventDefault();T(e)})");
        r.wheel(step(0.0, 100.0));
        r.wheel(step(0.0, 100.0));
        settle(&mut r);
        assert_eq!(at(&r), (0.0, 0.0));
        assert_eq!(told(&sent).last().unwrap(), "2 0,100 true");
        // Fora do elemento ninguém ouve.
        r.input(InputEvent::MouseMove { x: 50.0, y: 400.0 });
        r.wheel(step(0.0, 100.0));
        assert_eq!(at(&r), (0.0, 100.0));
    }

    #[test]
    fn a_gesture_let_go_is_not_asked_again() {
        let (mut r, sent) = page("a.addEventListener('wheel',T)");
        r.wheel(step(0.0, 10.0));
        settle(&mut r);
        r.wheel(step(0.0, 10.0));
        assert_eq!(at(&r), (0.0, 20.0));
        settle(&mut r);
        assert_eq!(told(&sent), ["1 0,10 true", "2 0,10 false"]);
    }

    #[test]
    fn ctrl_wheel_is_a_zoom_unless_the_page_takes_it() {
        let ctrl = Wheel {
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
            ..step(0.0, -100.0)
        };
        let (mut r, sent) = page("a.addEventListener('wheel',e=>e.ctrlKey&&e.preventDefault())");
        r.wheel(ctrl);
        assert!(told(&sent).is_empty());
        r.input(InputEvent::MouseMove { x: 50.0, y: 400.0 });
        r.wheel(ctrl);
        assert_eq!(told(&sent), ["Zoom(-100.0)"]);
        assert_eq!(at(&r), (0.0, 0.0));
    }

    #[test]
    fn side_buttons_go_back_unless_the_page_takes_them() {
        let (mut r, sent) = page(
            "document.title='x';onauxclick=e=>{document.title='aux '+e.button};
             a.onmousedown=e=>e.preventDefault()",
        );
        let m = Mods::default();
        r.mouse_down(50.0, 400.0, Button::Back, m);
        r.mouse_up(50.0, 400.0, Button::Back, m);
        settle(&mut r);
        let all = told(&sent);
        assert!(
            all.contains(&"Side { canceled: false }".to_string()),
            "{all:?}"
        );
        assert!(all.contains(&"aux 3".to_string()), "{all:?}");
        r.mouse_down(50.0, 50.0, Button::Forward, m);
        r.mouse_up(50.0, 50.0, Button::Forward, m);
        settle(&mut r);
        assert!(told(&sent).contains(&"Side { canceled: true }".to_string()));
    }

    /// O pedido de respiro é um só para o processo, e os outros testes o
    /// consomem: insiste.
    fn keep_asking() {
        for _ in 0..200 {
            breathe::ask();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Um passo da roda chega com um script de `ms` rodando.
    fn while_busy(script: &str, ms: u32) -> (Renderer, Sent) {
        let (mut r, sent) = page(script);
        let (tx, rx) = mpsc::channel();
        r.debug.rx = Some(Rc::new(rx));
        let _ = tx.send(Event::Msg(ToRenderer::Input {
            seq: 9,
            event: InputEvent::Wheel(step(0.0, 100.0)),
        }));
        std::thread::spawn(keep_asking);
        let busy = format!("var t=performance.now();while(performance.now()-t<{ms});");
        r.run_js(|js, page| js.web().eval(page, &busy).unwrap());
        (r, sent)
    }

    #[test]
    fn a_busy_script_only_delays_who_may_cancel() {
        let (r, _) = while_busy("", 900);
        assert_eq!(at(&r), (0.0, 100.0), "ninguém ouve");
        let (mut r, sent) = while_busy("addEventListener('wheel',T)", 900);
        assert_eq!(at(&r), (0.0, 100.0), "ouvinte passivo");
        settle(&mut r);
        assert_eq!(told(&sent), ["1 0,100 false"]);
        let (r, _) = while_busy("a.addEventListener('wheel',T)", 250);
        assert_eq!(at(&r), (0.0, 0.0), "pode cancelar: espera um pouco");
        let (mut r, sent) = while_busy("a.addEventListener('wheel',T)", 900);
        assert_eq!(at(&r), (0.0, 100.0), "e não mais que o prazo");
        settle(&mut r);
        assert_eq!(told(&sent), ["1 0,100 false"]);
    }

    #[test]
    fn a_slow_listener_loses_its_turn() {
        let (mut r, sent) = page(
            "a.addEventListener('wheel',e=>{var t=performance.now();
             while(performance.now()-t<900);e.preventDefault();T(e)})",
        );
        let (_tx, rx) = mpsc::channel();
        r.debug.rx = Some(Rc::new(rx));
        std::thread::spawn(keep_asking);
        r.wheel(step(0.0, 100.0));
        assert_eq!(at(&r), (0.0, 100.0));
        settle(&mut r);
        assert_eq!(told(&sent).len(), 1, "o passo não se repete");
    }
}
