//! Menu da interface (principal, da aba, do espaço, de uma pasta): medidas,
//! rolagem quando não cabe na janela e desenho. O que cada item faz fica em
//! `sidebar.rs`.

use std::time::Instant;

use rush_gfx::{FontSpec, Rect, TextMeasurer};
use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use super::panels::{panel_bg, MenuAction, MenuItem};
use super::App;
use crate::icons::{self, IconState};
use crate::ui::Painter;

const ROW: f32 = 30.0;
/// Linha que só separa grupos.
const SEP: f32 = 9.0;
const PAD: f32 = 6.0;
/// Distância mínima às bordas da janela.
const EDGE: f32 = 4.0;
const MIN_W: f32 = 236.0;
const MAX_W: f32 = 420.0;

pub(super) struct Menu {
    x: f32,
    y: f32,
    w: f32,
    /// Altura na tela; menor que a do conteúdo, o menu rola.
    h: f32,
    scroll: f32,
    pub items: Vec<MenuItem>,
    pub hover: Option<usize>,
}

fn separator(it: &MenuItem) -> bool {
    it.action.is_none() && it.label.is_empty()
}

fn row_h(it: &MenuItem) -> f32 {
    if separator(it) {
        SEP
    } else {
        ROW
    }
}

impl Menu {
    /// Perto de `(x, y)`, dentro de uma janela de `win` px.
    fn place(x: f32, y: f32, w: f32, win: (f32, f32), items: Vec<MenuItem>) -> Menu {
        let w = w.min(win.0 - 2.0 * EDGE);
        let full = 2.0 * PAD + items.iter().map(row_h).sum::<f32>();
        let h = full.min(win.1 - 2.0 * EDGE).max(ROW);
        Menu {
            x: x.min(win.0 - w - EDGE).max(EDGE),
            y: y.min(win.1 - h - EDGE).max(EDGE),
            w,
            h,
            scroll: 0.0,
            items,
            hover: None,
        }
    }

    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.w, self.h)
    }

    /// Topo do item `i` no conteúdo, sem a rolagem.
    fn top(&self, i: usize) -> f32 {
        PAD + self.items[..i].iter().map(row_h).sum::<f32>()
    }

    fn max_scroll(&self) -> f32 {
        (self.top(self.items.len()) + PAD - self.h).max(0.0)
    }

    fn row(&self, i: usize) -> Rect {
        let y = self.y + self.top(i) - self.scroll;
        Rect::new(self.x + 5.0, y, self.w - 10.0, row_h(&self.items[i]) - 2.0)
    }

    /// O item clicável no ponto.
    pub fn at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.rect().contains(x, y) {
            return None;
        }
        (0..self.items.len()).find(|&i| {
            let r = self.row(i);
            self.items[i].action.is_some() && y >= r.y && y < r.y + ROW
        })
    }

    fn scroll_by(&mut self, dy: f32) {
        self.scroll = (self.scroll + dy).clamp(0.0, self.max_scroll());
    }

    /// Rola até o item `i` aparecer inteiro.
    fn reveal(&mut self, i: usize) {
        let top = self.top(i);
        let lo = top + row_h(&self.items[i]) + PAD - self.h;
        self.scroll = self.scroll.clamp(lo.min(top - PAD), top - PAD);
        self.scroll_by(0.0);
    }

    /// O próximo item clicável depois (ou antes) do escolhido, dando a volta.
    fn step(&mut self, down: bool) {
        let n = self.items.len();
        let from = match (self.hover, down) {
            (Some(h), true) => h + 1,
            (Some(h), false) => h + n - 1,
            (None, true) => 0,
            (None, false) => n.max(1) - 1,
        };
        let next = (0..n)
            .map(|k| (if down { from + k } else { from + n - k }) % n)
            .find(|&i| self.items[i].action.is_some());
        self.hover = next;
        if let Some(i) = next {
            self.reveal(i);
        }
    }
}

impl App {
    pub(super) fn open_menu(&mut self, x: f32, y: f32, items: Vec<MenuItem>) {
        self.close_panels();
        let g = self.geom();
        let (f, small) = (g.m.font(12.5), g.m.font(11.5));
        // Cabe o rótulo mais comprido, com o atalho à direita.
        let w = items.iter().fold(MIN_W, |w, it| {
            let hint = match &it.action {
                Some(MenuAction::Act(a)) => self.cfg.keymap.hint(*a),
                _ => None,
            };
            let hint = hint.map_or(0.0, |h| self.fonts.advance(&h, &small) + 24.0);
            w.max(self.fonts.advance(&it.label, &f).ceil() + hint + 56.0)
        });
        let win = self.logical_size();
        self.x.menu = Some(Menu::place(x, y, w.min(MAX_W), win, items));
        self.redraw();
    }

    /// `true` se o menu está aberto (a página não rola embaixo dele).
    pub(super) fn menu_wheel(&mut self, dy: f32) -> bool {
        let at = self.mouse;
        let Some(m) = self.x.menu.as_mut() else {
            return false;
        };
        m.scroll_by(dy * 0.6);
        m.hover = m.at(at.0, at.1);
        self.redraw();
        true
    }

    /// Setas, Enter e Tab num menu aberto.
    pub(super) fn menu_key(&mut self, ev: &KeyEvent) -> bool {
        let shift = self.mods.shift_key();
        let Some(m) = self.x.menu.as_mut() else {
            return false;
        };
        match &ev.logical_key {
            Key::Named(NamedKey::ArrowDown) => m.step(true),
            Key::Named(NamedKey::ArrowUp) => m.step(false),
            Key::Named(NamedKey::Tab) => m.step(!shift),
            Key::Named(NamedKey::Enter) => {
                let a = m.hover.and_then(|h| m.items[h].action.clone());
                self.x.menu = None;
                self.redraw();
                if let Some(a) = a {
                    self.run_menu_action(a);
                }
                return true;
            }
            _ => return false,
        }
        self.redraw();
        true
    }

    pub(super) fn paint_menu(&self, p: &mut Painter, m: &Menu, now: Instant) {
        let th = self.cfg.theme;
        let base = &self.cfg.metrics;
        let (f, small): (FontSpec, FontSpec) = (base.font(12.5), base.font(11.5));
        let r = m.rect();
        panel_bg(p, r, 10.0);
        // As linhas somem na borda, sem encostar nos cantos arredondados.
        let clip = Rect::new(r.x, r.y + 3.0, r.w, r.h - 6.0);
        p.c.set_clip(Rect::new(
            clip.x * p.s,
            clip.y * p.s,
            clip.w * p.s,
            clip.h * p.s,
        ));
        for (i, it) in m.items.iter().enumerate() {
            let row = m.row(i);
            if row.bottom() < clip.y || row.y > clip.bottom() {
                continue;
            }
            if separator(it) {
                p.rect(
                    Rect::new(row.x + 6.0, row.y + 3.0, row.w - 12.0, 1.0),
                    th.outline,
                );
                continue;
            }
            let on = m.hover == Some(i) && it.action.is_some();
            if on {
                p.rrect(row, 6.0, th.active);
            }
            let col = if it.action.is_some() {
                th.text
            } else {
                th.dim.fade(0.6)
            };
            if let Some(icon) = it.action.as_ref().map(MenuAction::icon) {
                let st = IconState {
                    hover: if on { 1.0 } else { 0.0 },
                    ..IconState::IDLE
                };
                let ir = Rect::new(row.x + 9.0, row.y + row.h / 2.0 - 8.0, 16.0, 16.0);
                icons::draw(p, icon, ir, th.dim, &st, now);
            }
            let mut room = row.w - 44.0;
            if let Some(MenuAction::Act(a)) = &it.action {
                if let Some(h) = self.cfg.keymap.hint(*a) {
                    let hw = p.measure(&h, small);
                    p.text_in(row, row.right() - 10.0 - hw, &h, small, th.dim);
                    room -= hw + 12.0;
                }
            }
            let label = p.ellipsize(&it.label, f, room);
            p.text_in(row, row.x + 34.0, &label, f, col);
        }
        if m.max_scroll() > 0.0 {
            // Há mais do que aparece: o polegar diz onde se está.
            let track = clip.h - 8.0;
            let full = m.h + m.max_scroll();
            let h = (track * m.h / full).max(24.0);
            let y = clip.y + 4.0 + (track - h) * m.scroll / m.max_scroll();
            p.rrect(
                Rect::new(r.right() - 4.5, y, 3.0, h),
                1.5,
                th.dim.with_alpha(140),
            );
        }
        p.c.reset_clip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(label: &str) -> MenuItem {
        MenuItem {
            label: label.into(),
            action: (!label.is_empty()).then_some(MenuAction::Quit),
        }
    }

    fn long(win_h: f32) -> Menu {
        let items = (0..27).map(|i| item(if i % 7 == 6 { "" } else { "x" }));
        Menu::place(900.0, 690.0, 300.0, (1100.0, win_h), items.collect())
    }

    #[test]
    fn a_long_menu_fits_and_every_item_is_reachable() {
        let mut m = long(500.0);
        let r = m.rect();
        assert!(r.y >= EDGE && r.bottom() <= 500.0 - EDGE && r.right() <= 1100.0 - EDGE);
        m.step(false);
        assert_eq!(m.hover, Some(26));
        let last = m.row(26);
        assert!(last.bottom() <= m.rect().bottom(), "o último item aparece");
        assert_eq!(m.at(last.x + 5.0, last.y + 5.0), Some(26));
        m.step(true);
        assert_eq!((m.hover, m.scroll), (Some(0), 0.0));
        // Fora do que aparece não há item.
        assert_eq!(m.at(r.x + 10.0, r.bottom() + 5.0), None);
    }

    #[test]
    fn separators_are_thin_and_skipped() {
        let mut m = long(2000.0);
        assert_eq!(m.rect().h, 2.0 * PAD + 24.0 * ROW + 3.0 * SEP);
        assert_eq!(m.max_scroll(), 0.0);
        m.hover = Some(5);
        m.step(true);
        assert_eq!(m.hover, Some(7));
        let sep = m.row(6);
        assert_eq!(m.at(sep.x + 5.0, sep.y + 2.0), None);
    }
}
