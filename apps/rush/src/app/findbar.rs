//! Barra "localizar na página" (`Ctrl+F`). A busca é feita no processo da
//! página (`renderer/find.rs`); daqui saem os pedidos.

use std::time::Instant;

use rush_gfx::{FontSpec, Rect, TextMeasurer};
use rush_ipc::{FindCmd, FindNote, ToRenderer, MAX_FIND_QUERY};
use winit::event::KeyEvent;
use winit::keyboard::Key;

use super::field::{Field, FieldKey};
use super::App;
use crate::hud::Target;
use crate::icons::{self, Icon};
use crate::ui::Painter;

/// A barra com tudo; numa página estreita ela encolhe.
const W: f32 = 400.0;
/// Abaixo disto as opções saem para o texto caber.
const OPTIONS_W: f32 = 290.0;

#[derive(Default)]
pub(super) struct FindBar {
    pub open: bool,
    /// O teclado é da barra; um clique na página o devolve a ela.
    pub focus: bool,
    field: Field,
    current: u32,
    total: u32,
    /// Diferencia maiúsculas.
    case: bool,
    /// Só palavras inteiras.
    word: bool,
    marks: Vec<u16>,
    /// Acabou de abrir: o texto selecionado na página ainda pode chegar.
    seed: bool,
}

struct Layout {
    text: Rect,
    /// "Aa" e palavra inteira.
    options: Option<[Rect; 2]>,
    prev: Rect,
    next: Rect,
    close: Rect,
}

fn layout(fb: Rect) -> Layout {
    let at = |dx: f32, w: f32| Rect::new(fb.right() - dx, fb.y + 6.0, w, 26.0);
    let options = (fb.w >= OPTIONS_W).then(|| [at(140.0, 28.0), at(110.0, 28.0)]);
    let end = if options.is_some() { 146.0 } else { 84.0 };
    let x = fb.x + 32.0;
    Layout {
        text: Rect::new(x, fb.y, (fb.right() - end - x).max(20.0), fb.h),
        options,
        prev: at(78.0, 22.0),
        next: at(54.0, 22.0),
        close: at(28.0, 22.0),
    }
}

const FONT: f32 = 12.5;

impl FindBar {
    /// O teclado está nela?
    pub fn typing(&self) -> bool {
        self.open && self.focus
    }

    fn count(&self) -> String {
        if self.field.text.is_empty() {
            return String::new();
        }
        format!("{} / {}", self.current, self.total)
    }

    /// A área do texto, descontada a contagem.
    fn text_area(&self, l: &Layout, measure: &dyn Fn(&str) -> f32) -> Rect {
        let n = self.count();
        let w = if n.is_empty() {
            0.0
        } else {
            measure(&n) + 10.0
        };
        Rect::new(l.text.x, l.text.y, (l.text.w - w).max(20.0), l.text.h)
    }
}

impl App {
    pub(super) fn find_bar_rect(&self) -> Option<Rect> {
        if !self.find.open {
            return None;
        }
        let card = self.geom().card;
        let w = W.min((card.w - 24.0).max(180.0));
        Some(Rect::new(card.right() - w - 12.0, card.y + 12.0, w, 38.0))
    }

    pub(super) fn open_find(&mut self) {
        self.ctx_menu = None;
        self.blur_url();
        self.find.open = true;
        self.find.focus = true;
        self.find.seed = true;
        self.find.field.select_all();
        self.find_to_page(FindCmd::Open);
        self.send_find(true, false);
        self.redraw();
    }

    fn find_to_page(&self, c: FindCmd) {
        if self.tabs.is_empty() {
            return;
        }
        if let Some(h) = self.host_of_tab(self.tabs.active().id) {
            h.send(&ToRenderer::Find(c));
        }
    }

    pub(super) fn send_find(&mut self, forward: bool, step: bool) {
        let f = &self.find;
        self.find_to_page(FindCmd::Query {
            query: f.field.text.clone(),
            forward,
            step,
            case: f.case,
            word: f.word,
        });
    }

    /// Outra aba ou outro documento à mostra: a busca recomeça nele.
    pub(super) fn find_again(&mut self) {
        self.find.current = 0;
        self.find.total = 0;
        self.find.marks.clear();
        if self.find.open && !self.find.field.text.is_empty() {
            self.send_find(true, false);
        }
    }

    pub(super) fn close_find(&mut self) {
        self.find.open = false;
        self.find.focus = false;
        self.find.current = 0;
        self.find.total = 0;
        self.find.marks.clear();
        // Também nas abas por onde a busca passou.
        for t in self.tabs.iter() {
            if let Some(h) = t.content.as_ref().and_then(|c| c.host.as_ref()) {
                h.send(&ToRenderer::Find(FindCmd::Close));
            }
        }
        self.redraw();
    }

    /// O que a página da frente respondeu.
    pub(super) fn on_find_note(&mut self, n: FindNote) {
        if !self.find.open {
            return;
        }
        match n {
            FindNote::Seed(text) => {
                if !std::mem::take(&mut self.find.seed) {
                    return;
                }
                let clean = text.chars().filter(|c| !c.is_control()).take(200);
                self.find.field = Field::selected(&clean.collect::<String>());
                self.send_find(true, false);
            }
            FindNote::Count {
                current,
                total,
                marks,
            } => {
                self.find.current = current.min(total);
                self.find.total = total;
                self.find.marks = marks;
            }
        }
        self.redraw();
    }

    pub(super) fn find_key(&mut self, ev: &KeyEvent) -> bool {
        self.find_press(&ev.logical_key, ev.text.as_deref())
    }

    pub(super) fn find_press(&mut self, key: &Key, text: Option<&str>) -> bool {
        match self.find.field.press(key, text, self.mods) {
            FieldKey::Enter => self.send_find(!self.mods.shift_key(), true),
            FieldKey::Escape => self.close_find(),
            FieldKey::Changed => self.find_changed(),
            FieldKey::Moved => {}
            FieldKey::Ignored => return false,
        }
        true
    }

    /// Texto vindo do sistema (IME).
    pub(super) fn find_insert(&mut self, text: &str) {
        self.find.field.insert(text);
        self.find_changed();
    }

    fn find_changed(&mut self) {
        self.find.seed = false;
        let t = &self.find.field.text;
        if t.len() > MAX_FIND_QUERY {
            let end = (0..=MAX_FIND_QUERY).rev().find(|&i| t.is_char_boundary(i));
            self.find.field = Field::new(&t[..end.unwrap_or(0)]);
        }
        self.send_find(true, false);
    }

    /// Clique na barra. `false`: foi fora dela.
    pub(super) fn find_click(&mut self, x: f32, y: f32) -> bool {
        let Some(fb) = self.find_bar_rect().filter(|r| r.contains(x, y)) else {
            // A barra continua, mas a página volta a ter o teclado.
            if std::mem::take(&mut self.find.focus) {
                self.redraw();
            }
            return false;
        };
        let l = layout(fb);
        let option = l
            .options
            .and_then(|o| o.iter().position(|r| r.contains(x, y)));
        if l.prev.contains(x, y) {
            self.send_find(false, true);
        } else if l.next.contains(x, y) {
            self.send_find(true, true);
        } else if l.close.contains(x, y) {
            self.close_find();
        } else if let Some(i) = option {
            let on = if i == 0 {
                &mut self.find.case
            } else {
                &mut self.find.word
            };
            *on = !*on;
            self.send_find(true, false);
        } else {
            let f = FontSpec::new(FONT);
            let measure = |s: &str| self.fonts.advance(s, &f);
            let area = self.find.text_area(&l, &measure);
            let extend = self.find.focus && self.mods.shift_key();
            self.find
                .field
                .click(x - area.x, area.w, extend, &|s| self.fonts.advance(s, &f));
            self.find.focus = true;
            self.url_focus = false;
        }
        self.redraw();
        true
    }

    /// O botão da barra sob o ponteiro, para a animação dele.
    pub(super) fn find_target(&self, fb: Rect, x: f32, y: f32) -> Target {
        let l = layout(fb);
        if l.prev.contains(x, y) {
            Target::FindPrev
        } else if l.next.contains(x, y) {
            Target::FindNext
        } else if l.close.contains(x, y) {
            Target::FindClose
        } else {
            Target::None
        }
    }

    pub(super) fn paint_find(&self, p: &mut Painter, now: Instant) {
        let Some(fb) = self.find_bar_rect() else {
            return;
        };
        let th = self.cfg.theme;
        let h = &self.ui_anim;
        let l = layout(fb);
        p.rrect(
            Rect::new(fb.x - 1.0, fb.y - 1.0, fb.w + 2.0, fb.h + 2.0),
            11.0,
            th.outline,
        );
        p.rrect(fb, 10.0, th.popup);
        icons::draw(
            p,
            Icon::Search,
            Rect::new(fb.x + 10.0, fb.y + fb.h / 2.0 - 7.5, 15.0, 15.0),
            th.dim,
            &h.find_search.state(now),
            now,
        );
        let small = FontSpec::new(11.5);
        let fonts = p.fonts;
        let area = self
            .find
            .text_area(&l, &|s| TextMeasurer::advance(fonts, s, &small));
        let hint = "Localizar na página…";
        let focus = self.find.focus && !self.url_focus;
        self.find
            .field
            .paint_text(p, area, FontSpec::new(FONT), focus, hint);
        let count = self.find.count();
        let none = self.find.total == 0;
        let color = if none { th.danger() } else { th.dim };
        p.text_in(fb, area.right() + 8.0, &count, small, color);
        if let Some([case, word]) = l.options {
            for (r, label, on) in [(case, "Aa", self.find.case), (word, "ab", self.find.word)] {
                let ink = if on { th.accent } else { th.dim };
                if on {
                    p.rrect(r, 7.0, th.accent.with_alpha(45));
                }
                let f = FontSpec::new(12.0).bold();
                let w = p.measure(label, f);
                let x = r.x + (r.w - w) / 2.0;
                p.text_in(r, x, label, f, ink);
                if label == "ab" {
                    // As barrinhas dos lados: a palavra inteira.
                    let y = r.y + 7.0;
                    p.rect(Rect::new(x - 4.0, y, 1.2, 12.0), ink);
                    p.rect(Rect::new(x + w + 3.0, y, 1.2, 12.0), ink);
                }
            }
        }
        let buttons = [
            (Icon::ChevronUp, l.prev, 16.0, th.text, &h.find_prev),
            (Icon::ChevronDown, l.next, 16.0, th.text, &h.find_next),
            (Icon::Close, l.close, 14.0, th.dim, &h.find_close),
        ];
        for (icon, r, size, color, anim) in buttons {
            icons::draw_button(p, icon, r, size, color, &anim.state(now), now);
        }
    }

    /// Onde estão as ocorrências, na faixa da barra de rolagem.
    pub(super) fn paint_find_marks(&self, p: &mut Painter, card: Rect) {
        if !self.find.open {
            return;
        }
        for m in &self.find.marks {
            let y = card.y + 3.0 + (card.h - 8.0) * *m as f32 / 65535.0;
            p.rect(
                Rect::new(card.right() - 8.0, y, 6.0, 2.0),
                rush_gfx::Color::rgb(0xf0, 0x9a, 0x1a),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_page_keeps_room_for_the_text() {
        for w in [180.0, 289.0, 400.0] {
            let l = layout(Rect::new(10.0, 10.0, w, 38.0));
            let first = l.options.map_or(l.prev, |o| o[0]);
            assert!(l.text.w >= 60.0 && l.text.right() <= first.x, "{w}");
            assert!(l.close.right() <= 10.0 + w);
        }
    }
}
