//! Quando algo dá errado: "esta página não responde" (esperar ou encerrar)
//! e "o Rush fechou sem avisar" (restaurar as abas). Cartões por cima da
//! página, um de cada vez.

use rush_gfx::Rect;

use super::panels::panel_bg;
use super::*;

/// Botão apertável de um cartão.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Act {
    Wait,
    Kill,
    Restore,
    Dismiss,
}

struct Card {
    r: Rect,
    icon: Icon,
    title: &'static str,
    lines: Vec<String>,
    /// Do principal (à direita) para o outro.
    buttons: [(Rect, &'static str, Act); 2],
}

impl App {
    fn rescue_card(&self) -> Option<Card> {
        if self.tabs.is_empty() {
            return None;
        }
        let t = self.tabs.active();
        let hung = t.content.as_ref().is_some_and(|c| c.hung);
        let (icon, title, lines, main, other) = if hung {
            (
                Icon::Warning,
                "Esta página não responde",
                vec![
                    format!("A página de {} está ocupada.", display_host(t.url())),
                    "Você pode esperar ou encerrar só esta aba.".to_string(),
                ],
                ("Esperar", Act::Wait),
                ("Encerrar", Act::Kill),
            )
        } else if self.x.offer_restore {
            let n = self
                .shared
                .recover
                .borrow()
                .as_ref()
                .map_or(0, crate::session::State::tab_count);
            let what = if n == 1 {
                "A aba que estava aberta pode voltar.".to_string()
            } else {
                format!("As {n} abas que estavam abertas podem voltar.")
            };
            (
                Icon::History,
                "O Rush fechou sem avisar",
                vec![
                    what,
                    "O registro da falha fica só no seu computador.".into(),
                ],
                ("Restaurar", Act::Restore),
                ("Agora não", Act::Dismiss),
            )
        } else {
            return None;
        };
        let c = self.geom().card;
        let w = 380.0f32.min(c.w - 24.0);
        let h = 132.0;
        // A pergunta sobre a página fica no meio; a oferta, no canto.
        let r = if hung {
            Rect::new(c.x + (c.w - w) / 2.0, c.y + (c.h * 0.12).max(12.0), w, h)
        } else {
            Rect::new(c.right() - w - 16.0, c.y + 16.0, w, h)
        };
        let b = |i: f32| {
            Rect::new(
                r.right() - 16.0 - 104.0 - i * 112.0,
                r.bottom() - 46.0,
                104.0,
                32.0,
            )
        };
        Some(Card {
            r,
            icon,
            title,
            lines,
            buttons: [(b(0.0), main.0, main.1), (b(1.0), other.0, other.1)],
        })
    }

    pub(super) fn rescue_shown(&self) -> bool {
        self.rescue_card().is_some()
    }

    /// O ponteiro está no cartão? (o resto da janela não vê o movimento)
    pub(super) fn rescue_move(&mut self, x: f32, y: f32) -> bool {
        let c = self.rescue_card();
        let over = c.as_ref().is_some_and(|c| c.r.contains(x, y));
        let hover = c.and_then(|c| {
            let b = c.buttons.iter().find(|b| b.0.contains(x, y))?;
            Some(b.2)
        });
        if hover != self.x.rescue_hover {
            self.x.rescue_hover = hover;
            self.redraw();
        }
        over
    }

    pub(super) fn rescue_click(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.mouse;
        let Some(c) = self.rescue_card().filter(|c| c.r.contains(x, y)) else {
            return false;
        };
        let hit = c.buttons.iter().find(|b| b.0.contains(x, y));
        if let (MouseButton::Left, Some(b)) = (button, hit) {
            self.run_rescue(b.2);
        }
        true
    }

    pub(super) fn run_rescue(&mut self, a: Act) {
        self.x.rescue_hover = None;
        match a {
            Act::Wait => {
                if let Some(c) = self.tabs.active_mut().content.as_mut() {
                    c.hung = false;
                    if let Some(h) = &c.host {
                        h.keep_waiting();
                    }
                }
            }
            Act::Kill => {
                let id = self.tabs.active().id;
                if let Some(h) = self.host_of_tab(id) {
                    h.kill_hung();
                }
            }
            Act::Restore => {
                self.x.offer_restore = false;
                self.shared.ask(windows::Request::Recover);
            }
            Act::Dismiss => {
                self.x.offer_restore = false;
                *self.shared.recover.borrow_mut() = None;
                crate::session::forget_recover();
            }
        }
        self.redraw();
    }

    /// Guarda a queda da página no registro local: o motivo, o site (nunca o
    /// endereço inteiro) e a pilha, se o processo chegou a contá-la.
    pub(super) fn record_page_crash(&self, id: TabId, reason: &str) {
        let Some(t) = self.tabs.get(id) else { return };
        let host = t.content.as_ref().and_then(|c| c.host.as_ref());
        let detail = host.and_then(Host::panic_text).unwrap_or_default();
        let text = format!("{reason}\nsite: {}\n{detail}\n", display_host(t.url()));
        crate::crashes::record("pagina", &text);
    }

    /// O vigia avisou que a página travou, ou que voltou.
    pub(super) fn on_hung(&mut self, id: TabId, on: bool) {
        if let Some(c) = self.tabs.get_mut(id).and_then(|t| t.content.as_mut()) {
            c.hung = on;
        }
        if self.is_active(id) {
            self.redraw();
        }
    }

    pub(super) fn paint_rescue(&self, p: &mut Painter) {
        let Some(c) = self.rescue_card() else { return };
        let th = self.cfg.theme;
        panel_bg(p, c.r, 14.0);
        let ir = Rect::new(c.r.x + 16.0, c.r.y + 17.0, 20.0, 20.0);
        let tone = if c.icon == Icon::Warning {
            th.warning()
        } else {
            th.accent
        };
        icons::draw(p, c.icon, ir, tone, &icons::IconState::IDLE, Instant::now());
        let title = FontSpec::new(14.5).bold();
        p.text(c.r.x + 46.0, c.r.y + 32.0, c.title, title, th.text);
        let f = FontSpec::new(12.5);
        for (i, l) in c.lines.iter().enumerate() {
            let l = p.ellipsize(l, f, c.r.w - 62.0);
            p.text(c.r.x + 46.0, c.r.y + 52.0 + i as f32 * 18.0, &l, f, th.dim);
        }
        for (i, (r, label, act)) in c.buttons.iter().enumerate() {
            let hover = self.x.rescue_hover == Some(*act);
            let (bg, ink, bf) = if i == 0 {
                let bg = if hover {
                    ui::lerp_color(th.accent, th.tint, 0.18)
                } else {
                    th.accent
                };
                (bg, th.on_accent, FontSpec::new(12.5).bold())
            } else {
                (if hover { th.active } else { th.field }, th.text, f)
            };
            p.rrect(*r, 8.0, bg);
            let w = p.measure(label, bf);
            p.text_in(*r, r.x + (r.w - w) / 2.0, label, bf, ink);
        }
    }
}
