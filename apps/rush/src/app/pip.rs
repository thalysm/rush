//! A janela de picture-in-picture: um vídeo da página sempre por cima das
//! outras janelas, com tocar, voltar 10 s, som, voltar à aba e fechar.
//!
//! O vídeo é decodificado neste processo, então os quadros chegam aqui
//! mesmo com a aba escondida. O que a pessoa faz vai à página como evento
//! (`pip.event`, ver `pip.js`): quem manda no elemento é ela.

use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use rush_core::TabId;
use rush_gfx::{Color, FontSpec, Image, Radii, Rect};
use rush_ipc::{PVal, ToRenderer};
use rush_layout::media_ui::Glyph;
use rush_paint::Canvas;
use rush_text::Fonts;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, ResizeDirection, Window, WindowId, WindowLevel};

use super::windows::{Browser, Request, Shared};
use super::{App, TabContent};
use crate::pip::{self, Part};
use crate::platform::Sender;
use crate::ui::Painter;

/// Quanto um gesto da pessoa autoriza a abrir a janela.
const GESTURE: Duration = Duration::from_secs(5);
/// Folga até a borda da tela ao nascer (px lógicos).
const MARGIN: f32 = 24.0;
/// A barra de tarefas, que o winit não desconta do monitor.
const TASKBAR: f32 = 48.0;

/// O que a página diz do vídeo.
#[derive(Clone, Copy, Default)]
struct Playing {
    paused: bool,
    muted: bool,
    ended: bool,
}

impl Playing {
    fn read(a: &PVal, from: usize) -> Playing {
        let on = |i: usize| a.at(from + i).as_bool().unwrap_or(false);
        Playing {
            paused: on(0),
            muted: on(1),
            ended: on(2),
        }
    }
}

/// Um pedido já conferido, à espera do laço de eventos (só ele cria
/// janelas).
pub(super) struct Ask {
    tab: TabId,
    host: u64,
    /// Documento que pediu: outro no mesmo processo fecha a janela.
    nav: u64,
    media: u32,
    site: String,
    reply: u32,
    send: Sender,
    now: Playing,
    frame: Option<Arc<Image>>,
    /// Janela do navegador, para nascer no mesmo monitor.
    near: Option<WindowId>,
}

pub(super) struct Pip {
    ask: Ask,
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    _context: softbuffer::Context<Rc<Window>>,
    fonts: Rc<Fonts>,
    scale: f32,
    /// Ponteiro (px lógicos), se está sobre a janela.
    mouse: Option<(f32, f32)>,
    px: Vec<u32>,
    /// Tamanho que a página já sabe (px lógicos).
    told: (f32, f32),
}

impl Pip {
    fn open(
        el: &ActiveEventLoop,
        ask: Ask,
        near: Option<&Window>,
        last: Option<Place>,
        fonts: Rc<Fonts>,
    ) -> Result<Pip, String> {
        let monitor = near
            .and_then(Window::current_monitor)
            .or_else(|| el.primary_monitor())
            .or_else(|| el.available_monitors().next());
        let scale = monitor.as_ref().map_or(1.0, |m| m.scale_factor()) as f32;
        let area = last.map_or(400.0 * 225.0 * scale * scale, |l| l.area);
        let shape = ask.frame.as_ref().map(|f| (f.width, f.height));
        let (w, h) = pip::start_size(area, shape, scale);
        let corner = last.map(|l| l.corner).or_else(|| {
            let m = monitor.as_ref()?;
            let (p, s) = (m.position(), m.size());
            Some((
                p.x + s.width as i32 - (MARGIN * scale) as i32,
                p.y + s.height as i32 - ((MARGIN + TASKBAR) * scale) as i32,
            ))
        });
        let mut attrs = Window::default_attributes()
            .with_title(format!("Picture-in-picture · {}", ask.site))
            .with_decorations(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_min_inner_size(LogicalSize::new(pip::MIN.0, pip::MIN.1))
            .with_inner_size(PhysicalSize::new(w as u32, h as u32))
            .with_active(!super::script::on());
        if let Some((x, y)) = corner {
            // O canto de baixo à direita fica onde a pessoa o deixou.
            attrs = attrs.with_position(PhysicalPosition::new(x - w as i32, y - h as i32));
        }
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs.with_skip_taskbar(true).with_drag_and_drop(false);
        }
        let window = el
            .create_window(attrs)
            .map(Rc::new)
            .map_err(|e| e.to_string())?;
        let context = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
        let surface =
            softbuffer::Surface::new(&context, window.clone()).map_err(|e| e.to_string())?;
        pip::set_owner(Some(ask.host));
        window.request_redraw();
        Ok(Pip {
            scale: window.scale_factor() as f32,
            ask,
            window,
            surface,
            _context: context,
            fonts,
            mouse: None,
            px: Vec::new(),
            told: (0.0, 0.0),
        })
    }

    /// Tamanho em px lógicos.
    fn size(&self) -> (f32, f32) {
        let s = self.window.inner_size();
        (s.width as f32 / self.scale, s.height as f32 / self.scale)
    }

    fn tell(&self, items: impl IntoIterator<Item = PVal>) {
        crate::platform::event(self.ask.host, "pip.event", PVal::list(items));
    }

    fn part(&self) -> Option<Part> {
        let (x, y) = self.mouse?;
        let (w, h) = self.size();
        pip::hit(w, h, x, y)
    }

    fn edge(&self) -> Option<pip::Edge> {
        let (x, y) = self.mouse?;
        let (w, h) = self.size();
        pip::edge(w, h, x, y)
    }

    fn moved(&mut self, to: Option<(f32, f32)>) {
        let before = (self.mouse.is_some(), self.part());
        self.mouse = to;
        let cursor = match self.edge() {
            Some((0, _)) => CursorIcon::NsResize,
            Some((_, 0)) => CursorIcon::EwResize,
            Some((a, b)) if a == b => CursorIcon::NwseResize,
            Some(_) => CursorIcon::NeswResize,
            None if self.part().is_some() => CursorIcon::Pointer,
            None => CursorIcon::Default,
        };
        self.window.set_cursor(cursor);
        if before != (self.mouse.is_some(), self.part()) {
            self.window.request_redraw();
        }
    }

    /// Botão apertado: um dos controles, ou a janela que anda ou cresce.
    fn press(&self) -> Option<Part> {
        if let Some(e) = self.edge() {
            let _ = self.window.drag_resize_window(match e {
                (-1, -1) => ResizeDirection::NorthWest,
                (0, -1) => ResizeDirection::North,
                (1, -1) => ResizeDirection::NorthEast,
                (-1, 0) => ResizeDirection::West,
                (-1, 1) => ResizeDirection::SouthWest,
                (0, 1) => ResizeDirection::South,
                (1, 1) => ResizeDirection::SouthEast,
                _ => ResizeDirection::East,
            });
            return None;
        }
        let part = self.part();
        if part.is_none() {
            let _ = self.window.drag_window();
        }
        part
    }

    /// `shot`: também grava o quadro neste arquivo (roteiros de teste).
    fn paint(&mut self, shot: Option<&str>) {
        let size = self.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        let (pw, ph) = (size.width as f32, size.height as f32);
        let mut px = std::mem::take(&mut self.px);
        px.resize(size.width as usize * size.height as usize, 0);
        let mut canvas = Canvas::new(&mut px, size.width, size.height);
        canvas.clear(Color::rgb(0, 0, 0));
        let whole = Rect::new(0.0, 0.0, pw, ph);
        if let Some(f) = &self.ask.frame {
            let at = pip::fit(pw, ph, (f.width, f.height));
            canvas.draw_image(f, at, whole, &Radii::default(), 1.0);
        }
        if self.mouse.is_some() {
            self.paint_controls(&mut canvas);
        }
        if let Some(path) = shot {
            let png = crate::headless::encode_png(&px, size.width, size.height);
            if let Err(e) = std::fs::write(path, png) {
                eprintln!("roteiro: {e}");
            }
        }
        if self.surface.resize(w, h).is_ok() {
            if let Ok(mut b) = self.surface.buffer_mut() {
                let n = b.len().min(px.len());
                b[..n].copy_from_slice(&px[..n]);
                let _ = b.present();
            }
        }
        self.px = px;
    }

    fn paint_controls(&self, canvas: &mut Canvas) {
        let (w, h) = self.size();
        let mut p = Painter {
            c: canvas,
            s: self.scale,
            fonts: &self.fonts,
        };
        p.rect(Rect::new(0.0, 0.0, w, h), Color::rgba(0, 0, 0, 120));
        let hot = self.part();
        let now = self.ask.now;
        for (part, r) in pip::buttons(w, h) {
            let round = matches!(part, Part::Play);
            if hot == Some(part) || round {
                let a = if hot == Some(part) { 64 } else { 34 };
                let k = if round { r.w / 2.0 } else { 10.0 };
                p.rrect(r, k, Color::rgba(255, 255, 255, a));
            }
            let g = match part {
                Part::Play if now.ended => Glyph::Replay,
                Part::Play if now.paused => Glyph::Play,
                Part::Play => Glyph::Pause,
                Part::Back => Glyph::Back10,
                Part::Mute if now.muted => Glyph::Muted,
                Part::Mute => Glyph::Loud,
                Part::Tab => Glyph::ExitPip,
                Part::Close => Glyph::Close,
            };
            let k = if round { 28.0 } else { 22.0 };
            let s = self.scale;
            let at = Rect::new(
                ((r.x + (r.w - k) / 2.0) * s).round(),
                ((r.y + (r.h - k) / 2.0) * s).round(),
                k * s,
                k * s,
            );
            let img = g.image(Color::WHITE);
            p.c.draw_image(&img, at, at, &Radii::default(), 1.0);
        }
        // De onde vem o vídeo: a página não escreve nada nesta janela.
        let f = FontSpec::new(12.0);
        let site = p.ellipsize(&self.ask.site, f, w - 24.0);
        let x = (w - p.measure(&site, f)) / 2.0;
        p.text(x, h - 12.0, &site, f, Color::WHITE);
    }
}

/// Onde a janela estava da última vez.
#[derive(Clone, Copy)]
pub(super) struct Place {
    /// Canto de baixo à direita (px físicos da tela).
    corner: (i32, i32),
    area: f32,
}

impl Shared {
    /// Um quadro do vídeo `media` do processo `host`.
    pub(super) fn pip_frame(&self, host: u64, media: u32, image: &Arc<Image>) {
        if let Some(p) = self.pip.borrow_mut().as_mut() {
            if (p.ask.host, p.ask.media) == (host, media) {
                p.ask.frame = Some(Arc::clone(image));
                p.window.request_redraw();
            }
        }
    }

    /// Fecha a janela. Quem fecha avisa a página, se ela não sabe.
    fn pip_close(&self) {
        let Some(p) = self.pip.borrow_mut().take() else {
            return;
        };
        pip::set_owner(None);
        if let Ok(at) = p.window.outer_position() {
            let s = p.window.inner_size();
            self.pip_place.set(Some(Place {
                corner: (at.x + s.width as i32, at.y + s.height as i32),
                area: s.width as f32 * s.height as f32,
            }));
        }
    }
}

impl TabContent {
    /// O último quadro de `media`, para a janela não nascer preta.
    fn last_frame(&self, host: u64, media: u32) -> Option<Arc<Image>> {
        if self.host.as_ref().is_some_and(|h| h.id == host) {
            let v = self.videos.iter().find(|v| v.id == media)?;
            return v.frame.clone();
        }
        self.frames.video_frame(host, media)
    }
}

impl App {
    /// Um pedido `pip.*` do processo `hid` (a página ou um quadro dela).
    /// Devolve `false` se não era um.
    pub(super) fn on_pip_call(
        &self,
        id: TabId,
        hid: u64,
        rid: u32,
        method: &str,
        args: &PVal,
    ) -> bool {
        let Some(what) = method.strip_prefix("pip.") else {
            return false;
        };
        let Some(h) = self.host_in_tab(id, hid) else {
            return true;
        };
        let mine = pip::owns(hid);
        let send = h.sender();
        let answer = |result| {
            send(&ToRenderer::PlatformReply { id: rid, result });
        };
        match what {
            "open" => {
                let media = args.at(0).as_num().unwrap_or(-1.0);
                if !(0.0..=f64::from(u32::MAX)).contains(&media) || media.fract() != 0.0 {
                    answer(Err("TypeError: mídia desconhecida".into()));
                    return true;
                }
                let media = media as u32;
                if !mine && !crate::policy::activated(hid, Some(GESTURE)) {
                    answer(Err("NotAllowedError: é preciso um gesto da pessoa".into()));
                    return true;
                }
                if pip::is_protected(hid, media) {
                    let why = "NotSupportedError: vídeo protegido não abre em picture-in-picture";
                    answer(Err(why.into()));
                    return true;
                }
                let site = h.origin().map_or_else(
                    || "página sem endereço".to_string(),
                    |o| o.strip_prefix("https://").unwrap_or(&o).to_string(),
                );
                let content = self.tabs.get(id).and_then(|t| t.content.as_ref());
                self.shared.ask(Request::Pip(Box::new(Ask {
                    tab: id,
                    host: hid,
                    nav: h.nav(),
                    media,
                    site,
                    reply: rid,
                    now: Playing::read(args, 1),
                    frame: content.and_then(|c| c.last_frame(hid, media)),
                    near: self.window_id(),
                    send: send.clone(),
                })));
            }
            "close" => {
                if mine {
                    self.shared.pip_close();
                }
                answer(Ok(PVal::Null));
            }
            "state" => {
                if let Some(p) = self.shared.pip.borrow_mut().as_mut().filter(|_| mine) {
                    p.ask.now = Playing::read(args, 0);
                    p.window.request_redraw();
                }
                answer(Ok(PVal::Null));
            }
            _ => answer(Err("NotSupportedError: método desconhecido".into())),
        }
        true
    }
}

impl Browser {
    pub(super) fn open_pip(&mut self, el: &ActiveEventLoop, ask: Ask) {
        let shared = Rc::clone(&self.ctx.shared);
        // Uma janela só: outra página que estava nela é avisada.
        if let Some(p) = shared.pip.borrow().as_ref() {
            if p.ask.host != ask.host {
                p.tell(["closed".into(), false.into()]);
            }
        }
        shared.pip_close();
        let (rid, send) = (ask.reply, ask.send.clone());
        let near = ask.near.and_then(|n| self.index_of(n));
        let near = near.and_then(|i| self.wins[i].win.as_ref().map(|w| Rc::clone(&w.window)));
        let fonts = Rc::clone(&shared.fonts);
        let made = Pip::open(el, ask, near.as_deref(), shared.pip_place.get(), fonts);
        let result = made
            .map(|mut p| {
                let (w, h) = p.size();
                p.told = (w.round(), h.round());
                *shared.pip.borrow_mut() = Some(p);
                PVal::list([f64::from(w).round().into(), f64::from(h).round().into()])
            })
            .map_err(|e| format!("UnknownError: {e}"));
        send(&ToRenderer::PlatformReply { id: rid, result });
    }

    /// O documento do vídeo acabou (aba fechada, outra página, processo
    /// caído)? A janela vai junto.
    pub(super) fn check_pip(&mut self) {
        let shared = Rc::clone(&self.ctx.shared);
        let gone = shared.pip.borrow().as_ref().is_some_and(|p| {
            let w = self.index_of_tab(p.ask.tab).map(|i| &self.wins[i]);
            let h = w.and_then(|w| w.host_in_tab(p.ask.tab, p.ask.host));
            !h.is_some_and(|h| h.nav() == p.ask.nav)
        });
        if gone {
            shared.pip_close();
        }
    }

    fn pip_use(&mut self, part: Part) {
        let shared = Rc::clone(&self.ctx.shared);
        let tab = {
            let pip = shared.pip.borrow();
            let Some(p) = pip.as_ref() else { return };
            match part {
                Part::Play => p.tell(["toggle".into()]),
                Part::Back => p.tell(["back".into()]),
                Part::Mute => p.tell(["mute".into()]),
                Part::Tab => p.tell(["closed".into(), false.into()]),
                Part::Close => p.tell(["closed".into(), true.into()]),
            }
            p.ask.tab
        };
        if matches!(part, Part::Tab | Part::Close) {
            shared.pip_close();
        }
        if part == Part::Tab {
            shared.ask(Request::ShowTab(tab));
        }
    }

    /// Eventos da janela flutuante. `false`: não eram dela.
    pub(super) fn pip_event(&mut self, id: WindowId, ev: &WindowEvent) -> bool {
        let shared = Rc::clone(&self.ctx.shared);
        let used = {
            let mut pip = shared.pip.borrow_mut();
            let Some(p) = pip.as_mut().filter(|p| p.window.id() == id) else {
                return false;
            };
            // Num roteiro de teste, o mouse de quem usa a máquina não entra.
            let real = !super::script::on();
            match ev {
                WindowEvent::RedrawRequested => {
                    p.paint(None);
                    None
                }
                WindowEvent::Resized(_) => {
                    let (w, h) = p.size();
                    let now = (w.round(), h.round());
                    if std::mem::replace(&mut p.told, now) != now {
                        p.tell([
                            "size".into(),
                            f64::from(now.0).into(),
                            f64::from(now.1).into(),
                        ]);
                    }
                    p.window.request_redraw();
                    None
                }
                WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                    p.scale = *scale_factor as f32;
                    p.window.request_redraw();
                    None
                }
                WindowEvent::CursorMoved { position: at, .. } if real => {
                    p.moved(Some((at.x as f32 / p.scale, at.y as f32 / p.scale)));
                    None
                }
                WindowEvent::CursorLeft { .. } if real => {
                    p.moved(None);
                    None
                }
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Left,
                    ..
                } if real => p.press(),
                WindowEvent::KeyboardInput { event, .. }
                    if event.state == ElementState::Pressed && !event.repeat =>
                {
                    match &event.logical_key {
                        Key::Named(NamedKey::Space) => Some(Part::Play),
                        Key::Named(NamedKey::ArrowLeft) => Some(Part::Back),
                        Key::Named(NamedKey::Enter) => Some(Part::Tab),
                        Key::Named(NamedKey::Escape) => Some(Part::Close),
                        Key::Character(c) if c.eq_ignore_ascii_case("m") => Some(Part::Mute),
                        _ => None,
                    }
                }
                WindowEvent::CloseRequested => Some(Part::Close),
                _ => None,
            }
        };
        if let Some(part) = used {
            self.pip_use(part);
        }
        true
    }

    /// `pip move X Y`, `pip click X Y`, `pip size L A`, `pip shot ARQUIVO`
    /// num roteiro de teste.
    pub(super) fn pip_script(&mut self, line: &str) {
        let (op, rest) = line.split_once(' ').unwrap_or((line, ""));
        let mut n = rest.split(' ').filter_map(|v| v.parse::<f32>().ok());
        let (x, y) = (n.next().unwrap_or(0.0), n.next().unwrap_or(0.0));
        let shared = Rc::clone(&self.ctx.shared);
        let part = {
            let mut pip = shared.pip.borrow_mut();
            let Some(p) = pip.as_mut() else {
                eprintln!("roteiro: não há janela flutuante");
                return;
            };
            match op {
                "move" => p.moved(Some((x, y))),
                "leave" => p.moved(None),
                "click" => p.moved(Some((x, y))),
                "size" => {
                    let _ = p.window.request_inner_size(LogicalSize::new(x, y));
                }
                "shot" => p.paint(Some(rest.trim())),
                _ => eprintln!("roteiro: operação desconhecida: {op}"),
            }
            p.part().filter(|_| op == "click")
        };
        if let Some(part) = part {
            self.pip_use(part);
        }
    }
}
