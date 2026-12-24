//! Barra superior flutuante: a janela não tem barra de título, e a página
//! fica com todo o espaço. Encostar o mouse no topo faz descer uma faixa
//! com navegação (no modo compacto), endereço, minimizar, maximizar e
//! fechar; ao afastar o mouse ela some. A faixa também arrasta a janela
//! (clique duplo maximiza, botão direito abre o menu do sistema).
//!
//! `appearance.top_bar = "system"` devolve a barra de título do Windows.

use std::time::{Duration, Instant};

use rush_core::display_host;
use rush_gfx::{Color, Radii, Rect, Shadow};
use winit::event::MouseButton;
use winit::window::{Window, WindowAttributes};

use super::{App, FullscreenMode, Hit, HOME};
use crate::hud::Target;
use crate::icons::{self, Icon};
use crate::settings::{Settings, TopBar};
use crate::ui::Painter;

/// Altura da faixa e folga até as bordas do cartão (px lógicos).
const BAR_H: f32 = 44.0;
const INSET: f32 = 6.0;
/// O mouse a esta distância do topo da janela abre a faixa.
const OPEN_AT: f32 = 6.0;
/// Ela só some quando o mouse passa disto abaixo dela.
const KEEP: f32 = 12.0;
/// Borda que redimensiona a janela (px lógicos; menor que o respiro de
/// 8 px em volta do cartão, para nunca tomar espaço da página).
const EDGE: f32 = 5.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(450);

/// Parte da faixa sob o ponteiro.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TopHit {
    /// Fundo da faixa: arrasta a janela.
    Drag,
    Sidebar,
    Back,
    Forward,
    Reload,
    Url,
    Minimize,
    Maximize,
    Close,
}

/// Estado da faixa numa janela.
#[derive(Default)]
pub struct TopState {
    pub open: bool,
    /// Botão da janela apertado (age ao soltar em cima dele).
    pressed: Option<TopHit>,
    last_click: Option<(Instant, (f32, f32))>,
    /// Última moldura passada ao sistema.
    frame: Option<rush_sys::FrameState>,
    /// O usuário mandou fechar a janela.
    pub close: bool,
}

/// Retângulos da faixa (px lógicos).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TopGeom {
    pub bar: Rect,
    /// Barra lateral, voltar, avançar e recarregar (só no modo compacto:
    /// fora dele esses botões já estão na barra lateral).
    pub nav: Option<[Rect; 4]>,
    pub url: Rect,
    /// Minimizar, maximizar e fechar.
    pub win: [Rect; 3],
}

impl TopGeom {
    pub fn new(card: Rect, nav: bool) -> TopGeom {
        let bar = Rect::new(
            card.x + INSET,
            card.y + INSET,
            (card.w - 2.0 * INSET).max(1.0),
            BAR_H,
        );
        let cy = bar.y + BAR_H / 2.0;
        let (bw, bh) = (38.0, 30.0);
        let win = [2.0, 1.0, 0.0].map(|i| {
            Rect::new(
                bar.right() - 7.0 - bw - i * (bw + 2.0),
                cy - bh / 2.0,
                bw,
                bh,
            )
        });
        let nav = nav.then(|| {
            [0.0, 1.0, 2.0, 3.0].map(|i| Rect::new(bar.x + 8.0 + i * 34.0, cy - 15.0, 32.0, 30.0))
        });
        let left = nav.map_or(bar.x + 12.0, |n| n[3].right() + 12.0);
        let right = win[0].x - 12.0;
        let w = (right - left).clamp(60.0, 420.0);
        // Centrado na faixa, sem encostar nos botões dos lados.
        let x = (bar.x + (bar.w - w) / 2.0).min(right - w).max(left);
        TopGeom {
            bar,
            nav,
            url: Rect::new(x, cy - 15.0, w, 30.0),
            win,
        }
    }

    /// O que está em `(x, y)` numa janela de largura `w`. Os botões da
    /// janela vão até a borda de cima, e o de fechar até o canto: com a
    /// janela maximizada, basta jogar o mouse no canto.
    pub fn hit(&self, x: f32, y: f32, w: f32) -> Option<TopHit> {
        if y > self.bar.bottom() || x < self.bar.x {
            return None;
        }
        for (i, h) in [TopHit::Minimize, TopHit::Maximize, TopHit::Close]
            .into_iter()
            .enumerate()
        {
            let r = self.win[i];
            let end = if h == TopHit::Close {
                w
            } else {
                r.right() + 1.0
            };
            if x >= r.x - 1.0 && x < end && y <= r.bottom() + 2.0 {
                return Some(h);
            }
        }
        if x > self.bar.right() {
            return None;
        }
        if let Some(nav) = self.nav {
            let hits = [
                TopHit::Sidebar,
                TopHit::Back,
                TopHit::Forward,
                TopHit::Reload,
            ];
            for (r, h) in nav.into_iter().zip(hits) {
                if r.contains(x, y) {
                    return Some(h);
                }
            }
        }
        if self.url.contains(x, y) {
            return Some(TopHit::Url);
        }
        Some(TopHit::Drag)
    }
}

/// A janela usa a faixa flutuante (sem a moldura do sistema)?
pub fn enabled(s: &Settings) -> bool {
    // Fora do Windows ainda não tratamos as bordas de redimensionar.
    cfg!(windows) && s.appearance.top_bar == TopBar::Auto
}

/// A faixa abre com o mouse encostado no topo (sem nada sendo arrastado)
/// e fica até ele se afastar dela.
fn stays_open(open: bool, y: f32, card_y: f32, busy: bool) -> bool {
    if open {
        y < card_y + INSET + BAR_H + KEEP
    } else {
        y < OPEN_AT && !busy
    }
}

/// Depuração: `RUSH_TOPBAR=1` mantém a faixa aberta depois do primeiro
/// movimento do mouse (para capturas com `RUSH_WINDOW_SHOT`).
fn pinned() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_TOPBAR").is_some_and(|v| v != "0"))
}

/// Atributos da janela conforme a configuração.
pub fn attributes(attrs: WindowAttributes, s: &Settings) -> WindowAttributes {
    let own = enabled(s);
    #[cfg(windows)]
    let attrs = {
        use winit::platform::windows::WindowAttributesExtWindows;
        attrs.with_undecorated_shadow(own)
    };
    attrs.with_decorations(!own)
}

#[cfg(windows)]
fn hwnd(w: &Window) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match w.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(windows))]
fn hwnd(_w: &Window) -> Option<isize> {
    None
}

impl App {
    /// A faixa existe agora? (Não com a barra do sistema nem com a página
    /// em tela cheia; com `F11` sim, para dar como sair pelo mouse. Durante
    /// a captura de tela o topo é da seleção.)
    fn top_allowed(&self) -> bool {
        self.shot.is_none()
            && enabled(&self.cfg.s)
            && !matches!(self.fullscreen, Some(FullscreenMode::Page(_)))
    }

    pub(super) fn top_geom(&self) -> TopGeom {
        TopGeom::new(self.geom().stage, self.compact || self.fullscreen.is_some())
    }

    pub(super) fn top_hit(&self, x: f32, y: f32) -> Option<TopHit> {
        (self.top.open && self.top_allowed())
            .then(|| self.top_geom().hit(x, y, self.logical_size().0))
            .flatten()
    }

    /// Movimento do mouse: abre, mantém ou fecha a faixa. `true` se o
    /// ponteiro está nela (o resto da janela não vê o movimento).
    pub(super) fn top_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let busy = self.page_mouse_down
            || self.scroll_drag.is_some()
            || self.url_drag
            || self.x.menu.is_some();
        let open = self.top_allowed()
            && (pinned() || stays_open(self.top.open, y, self.geom().stage.y, busy));
        if open != self.top.open {
            self.top.open = open;
            self.top.pressed = None;
            self.redraw();
        }
        let Some(h) = self.top_hit(x, y).filter(|_| !busy) else {
            return false;
        };
        if self.mouse_in_page {
            self.mouse_in_page = false;
            self.send_input(rush_ipc::InputEvent::MouseLeave, false);
            self.hover_link = None;
        }
        if self.peek && !self.cfg.metrics.peek_zone(x, self.logical_size().0, true) {
            self.peek = false;
            self.redraw();
        }
        if self.hover != Hit::Top(h) {
            self.hover = Hit::Top(h);
            self.update_cursor();
            self.redraw();
        }
        true
    }

    /// O mouse saiu da janela.
    pub(super) fn top_mouse_left(&mut self) {
        if self.top.open && !pinned() {
            self.top.open = false;
            self.top.pressed = None;
            self.redraw();
        }
    }

    /// Clique na faixa. `true` se era dela.
    pub(super) fn top_click(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.mouse;
        // Com um menu aberto, o clique é dele: escolhe ou fecha.
        let Some(h) = self.top_hit(x, y).filter(|_| self.x.menu.is_none()) else {
            return false;
        };
        match button {
            MouseButton::Left => {}
            MouseButton::Right if h == TopHit::Drag => {
                self.system_menu();
                return true;
            }
            MouseButton::Right if h == TopHit::Url => {
                self.top.open = false;
                self.open_url_menu();
                return true;
            }
            _ => return true,
        }
        match h {
            TopHit::Drag => self.drag_window(),
            TopHit::Sidebar => {
                self.compact = !self.compact;
                self.peek = false;
                self.redraw();
            }
            TopHit::Back => self.back(),
            TopHit::Forward => self.forward(),
            TopHit::Reload => {
                if !self.tabs.is_empty() && self.tabs.active().loading {
                    self.stop_loading();
                } else {
                    self.ui_anim.trigger_reload_spin();
                    self.reload();
                }
            }
            TopHit::Url => {
                self.focus_url();
                self.top.open = false;
            }
            TopHit::Minimize | TopHit::Maximize | TopHit::Close => self.top.pressed = Some(h),
        }
        true
    }

    /// Soltou o botão: os da janela só agem se o ponteiro ainda está neles.
    pub(super) fn top_release(&mut self, button: MouseButton) -> bool {
        if button != MouseButton::Left {
            return false;
        }
        let Some(p) = self.top.pressed.take() else {
            return false;
        };
        let (x, y) = self.mouse;
        if self.top_hit(x, y) == Some(p) {
            match p {
                TopHit::Minimize => {
                    self.top.open = false;
                    if let Some(w) = &self.win {
                        w.window.set_minimized(true);
                    }
                }
                TopHit::Maximize => self.toggle_maximized(),
                TopHit::Close => self.top.close = true,
                _ => {}
            }
        }
        true
    }

    fn toggle_maximized(&mut self) {
        if self.fullscreen.is_some() {
            self.set_fullscreen(None);
        } else if let Some(w) = &self.win {
            w.window.set_maximized(!w.window.is_maximized());
        }
        self.redraw();
    }

    fn system_menu(&self) {
        #[cfg(windows)]
        if let Some(w) = &self.win {
            let (x, y) = self.mouse;
            w.window
                .show_window_menu(winit::dpi::LogicalPosition::new(x, y));
        }
    }

    /// Arrasta a janela pela área livre (faixa, vazio da barra lateral,
    /// respiro em volta do cartão); o segundo clique maximiza.
    pub(super) fn drag_window(&mut self) {
        if !enabled(&self.cfg.s) {
            return;
        }
        let now = Instant::now();
        let (x, y) = self.mouse;
        let double = self.top.last_click.is_some_and(|(at, (px, py))| {
            now.duration_since(at) < DOUBLE_CLICK && (px - x).abs() < 4.0 && (py - y).abs() < 4.0
        });
        if double {
            self.top.last_click = None;
            self.toggle_maximized();
            return;
        }
        self.top.last_click = Some((now, (x, y)));
        if self.fullscreen.is_none() {
            if let Some(w) = &self.win {
                let _ = w.window.drag_window();
            }
        }
    }

    /// Conta ao sistema onde estão as bordas e o botão maximizar (só
    /// quando muda).
    pub(super) fn sync_frame(&mut self) {
        let own = enabled(&self.cfg.s);
        let want = own.then(|| {
            let s = self.scale;
            let edge = if self.fullscreen.is_some() {
                0
            } else {
                (EDGE * s).round() as i32
            };
            let max_button = (self.top.open && self.top_allowed()).then(|| {
                let r = self.top_geom().win[1];
                [
                    ((r.x - 1.0) * s) as i32,
                    0,
                    ((r.w + 2.0) * s) as i32,
                    ((r.bottom() + 2.0) * s) as i32,
                ]
            });
            rush_sys::FrameState { edge, max_button }
        });
        if want == self.top.frame {
            return;
        }
        let Some(id) = self.win.as_ref().and_then(|w| hwnd(&w.window)) else {
            return;
        };
        match want {
            Some(st) => {
                if !rush_sys::set_frame(id, st) {
                    // Sem as bordas próprias a janela não redimensionaria:
                    // melhor a moldura do sistema.
                    eprintln!("rush: moldura própria indisponível; usando a do sistema");
                    if let Some(w) = &self.win {
                        w.window.set_decorations(true);
                    }
                }
            }
            None => rush_sys::clear_frame(id),
        }
        self.top.frame = want;
    }

    /// A configuração mudou com a janela aberta.
    pub(super) fn apply_top_bar(&mut self) {
        let own = enabled(&self.cfg.s);
        if let Some(w) = &self.win {
            if w.window.is_decorated() == own {
                w.window.set_decorations(!own);
                #[cfg(windows)]
                {
                    use winit::platform::windows::WindowExtWindows;
                    w.window.set_undecorated_shadow(own);
                }
            }
        }
        self.top.open = false;
        self.sync_frame();
    }

    /// Desenha a faixa na posição animada, por cima de tudo.
    pub(super) fn paint_top_bar(&self, p: &mut Painter, now: Instant) {
        let t = self.ui_anim.top_amount();
        if t <= 0.01 || !self.top_allowed() {
            return;
        }
        let th = self.cfg.theme;
        let g = self.top_geom();
        let dy = -(1.0 - t) * (g.bar.bottom() + 14.0);
        let mv = |r: Rect| r.translate(0.0, dy);
        let bar = mv(g.bar);
        let s = p.s;
        p.c.draw_box_shadow(
            Rect::new(bar.x * s, bar.y * s, bar.w * s, bar.h * s),
            &Radii::uniform(13.0 * s),
            &Shadow {
                x: 0.0,
                y: 6.0 * s,
                blur: 22.0 * s,
                spread: 0.0,
                color: Color::rgba(0, 0, 0, if th.dark { 110 } else { 60 }),
                inset: false,
            },
        );
        p.rrect(
            Rect::new(bar.x - 1.0, bar.y - 1.0, bar.w + 2.0, bar.h + 2.0),
            14.0,
            th.outline,
        );
        p.rrect(bar, 13.0, th.popup);

        let h = &self.ui_anim;
        let tab = (!self.tabs.is_empty()).then(|| self.tabs.active());
        if let Some(nav) = g.nav {
            let off = th.dim.with_alpha(90);
            let ink = |on: bool| if on { th.text } else { off };
            let back = tab.is_some_and(|t| t.history.can_back());
            let fwd = tab.is_some_and(|t| t.history.can_forward());
            for (r, icon, a, c) in [
                (nav[0], Icon::Sidebar, &h.compact, th.text),
                (nav[1], Icon::Back, &h.back, ink(back)),
                (nav[2], Icon::Forward, &h.forward, ink(fwd)),
                (nav[3], Icon::Reload, &h.reload, th.text),
            ] {
                icons::draw_button(p, icon, mv(r), 18.0, c, &a.state(now), now);
            }
        }

        // Endereço: só o domínio, centrado; o clique abre o campo.
        let url = mv(g.url);
        if crate::profile::is_private() {
            // O sinal da janela privada, entre a navegação e o endereço.
            let left = g.nav.map_or(g.bar.x, |n| n[3].right()) + 12.0;
            let bf = self.cfg.metrics.font(10.5).bold();
            let bw = p.measure("PRIVADO", bf) + 16.0;
            if left + bw < url.x - 4.0 {
                let r = Rect::new(left, url.y + url.h / 2.0 - 9.0, bw, 18.0);
                p.rrect(r, 9.0, th.accent);
                p.text_in(r, r.x + 8.0, "PRIVADO", bf, th.on_accent);
            }
        }
        let field = if self.hover == Hit::Top(TopHit::Url) {
            th.active
        } else {
            th.field
        };
        p.rrect(url, 9.0, field);
        let f = self.cfg.metrics.font(13.0);
        let full = tab.map_or("", |t| t.url());
        let (text, secure) = match full {
            "" | HOME => ("Pesquise ou digite um endereço", false),
            u => (display_host(u), u.starts_with("https:")),
        };
        let lock = if secure { 19.0 } else { 0.0 };
        let text = p.ellipsize(text, f, url.w - 24.0 - lock);
        let w = {
            use rush_gfx::TextMeasurer;
            p.fonts.advance(&text, &f)
        };
        let x = url.x + (url.w - w - lock) / 2.0;
        if secure {
            self.paint_lock(p, x, url.y + url.h / 2.0, now);
        }
        let ink = if full.is_empty() || full == HOME {
            th.dim
        } else {
            th.text
        };
        p.text_in(url, x + lock, &text, f, ink);

        // Minimizar, maximizar/restaurar e fechar.
        for (r, icon, a) in [
            (g.win[0], Icon::Minimize, &h.win_min),
            (g.win[1], Icon::Maximize, &h.win_max),
            (g.win[2], Icon::Close, &h.win_close),
        ] {
            let st = a.state(now);
            let r = mv(r);
            if icon == Icon::Close && st.hover > 0.01 {
                // Fechar fica vermelho, como o usuário do Windows espera.
                p.rrect(r, 8.0, Color::hex(0xe5484d).fade(st.hover));
                let c = crate::ui::lerp_color(th.text, Color::WHITE, st.hover);
                let q = Rect::new(r.x + r.w / 2.0 - 8.0, r.y + r.h / 2.0 - 8.0, 16.0, 16.0);
                icons::draw(p, icon, q, c, &st, now);
            } else {
                icons::draw_button(p, icon, r, 16.0, th.text, &st, now);
            }
        }
    }
}

/// Alvo da HUD (animação) de uma parte da faixa.
pub fn target(h: TopHit) -> Target {
    match h {
        TopHit::Drag | TopHit::Url => Target::None,
        TopHit::Sidebar => Target::Compact,
        TopHit::Back => Target::Back,
        TopHit::Forward => Target::Forward,
        TopHit::Reload => Target::Reload,
        TopHit::Minimize => Target::WinMinimize,
        TopHit::Maximize => Target::WinMaximize,
        TopHit::Close => Target::WinClose,
    }
}

// A borda de redimensionar cabe no respiro em volta do cartão.
const _: () = assert!(EDGE < crate::ui::GAP);

#[cfg(test)]
mod tests {
    use super::*;

    fn card(w: f32) -> Rect {
        Rect::new(8.0, 8.0, w - 16.0, 700.0)
    }

    #[test]
    fn parts_do_not_overlap_from_minimum_to_wide() {
        for w in [520.0, 800.0, 1280.0, 2560.0] {
            for nav in [false, true] {
                let g = TopGeom::new(card(w), nav);
                let mut all = vec![g.url, g.win[0], g.win[1], g.win[2]];
                all.extend(g.nav.into_iter().flatten());
                for (i, a) in all.iter().enumerate() {
                    assert!(
                        a.x >= g.bar.x && a.right() <= g.bar.right(),
                        "{w} {nav}: {a:?} fora da faixa"
                    );
                    for b in &all[i + 1..] {
                        let k = a.intersect(b);
                        assert!(k.w <= 0.0 || k.h <= 0.0, "{w} {nav}: {a:?} × {b:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn corner_closes_and_empty_area_drags() {
        let w = 1280.0;
        let g = TopGeom::new(card(w), true);
        assert_eq!(g.hit(w - 1.0, 0.0, w), Some(TopHit::Close));
        assert_eq!(g.hit(g.win[1].x + 5.0, 0.0, w), Some(TopHit::Maximize));
        assert_eq!(g.hit(g.url.x + 5.0, g.url.y + 5.0, w), Some(TopHit::Url));
        assert_eq!(g.hit(g.url.x - 6.0, g.url.y + 5.0, w), Some(TopHit::Drag));
        assert_eq!(g.hit(600.0, g.bar.bottom() + 1.0, w), None);
        let nav = g.nav.unwrap();
        assert_eq!(g.hit(nav[1].x + 3.0, nav[1].y + 3.0, w), Some(TopHit::Back));
    }

    #[test]
    fn opens_at_the_top_and_closes_when_the_mouse_leaves() {
        assert!(!stays_open(false, 300.0, 8.0, false), "página: escondida");
        assert!(
            !stays_open(false, 20.0, 8.0, false),
            "topo da página é dela"
        );
        assert!(stays_open(false, 2.0, 8.0, false));
        assert!(!stays_open(false, 2.0, 8.0, true), "arrastando: não abre");
        assert!(stays_open(true, 40.0, 8.0, false), "sobre a faixa: fica");
        assert!(!stays_open(true, 90.0, 8.0, false), "afastou: some");
    }
}
