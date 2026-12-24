//! Campo de texto de uma linha da interface: busca na página, editor de
//! favorito, nome do espaço, busca de abas. Seleção, área de transferência e
//! andar por palavra como em qualquer campo do Windows.

use rush_gfx::{FontSpec, Rect};
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::ui::Painter;

#[derive(Clone, Debug, Default)]
pub(super) struct Field {
    pub text: String,
    pub cursor: usize,
    /// A outra ponta da seleção; igual ao cursor: nada selecionado.
    anchor: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FieldKey {
    Changed,
    Moved,
    Enter,
    Escape,
    Ignored,
}

/// Fim da palavra (e do espaço em volta) a partir de `from`.
fn word_right(t: &str, from: usize) -> usize {
    let rest = &t[from..];
    let word = rest.trim_start_matches(|c: char| !c.is_whitespace());
    from + rest.len() - word.trim_start().len()
}

fn word_left(t: &str, from: usize) -> usize {
    t[..from]
        .trim_end()
        .trim_end_matches(|c: char| !c.is_whitespace())
        .len()
}

impl Field {
    pub fn new(t: &str) -> Field {
        Field {
            text: t.to_string(),
            cursor: t.len(),
            anchor: t.len(),
        }
    }

    /// Com o texto selecionado: digitar substitui o que já estava.
    pub fn selected(t: &str) -> Field {
        Field {
            anchor: 0,
            ..Field::new(t)
        }
    }

    /// O mesmo campo com bolinhas no lugar das letras.
    pub fn masked(&self) -> Field {
        const DOT: &str = "•";
        let at = |i: usize| self.text[..i].chars().count() * DOT.len();
        Field {
            text: DOT.repeat(self.text.chars().count()),
            cursor: at(self.cursor),
            anchor: at(self.anchor),
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        let (a, b) = (self.anchor.min(self.cursor), self.anchor.max(self.cursor));
        (a != b).then_some((a, b))
    }

    /// Põe `s` no cursor, no lugar da seleção.
    pub fn insert(&mut self, s: &str) {
        self.cut();
        self.text.insert_str(self.cursor, s);
        self.go(self.cursor + s.len(), false);
    }

    fn cut(&mut self) -> bool {
        let Some((a, b)) = self.selection() else {
            return false;
        };
        self.text.replace_range(a..b, "");
        self.go(a, false);
        true
    }

    fn go(&mut self, to: usize, select: bool) {
        self.cursor = to;
        if !select {
            self.anchor = to;
        }
    }

    fn left(&self) -> usize {
        let before = self.text[..self.cursor].char_indices().next_back();
        before.map_or(0, |(i, _)| i)
    }

    fn right(&self) -> usize {
        let next = self.text[self.cursor..].chars().next();
        self.cursor + next.map_or(0, char::len_utf8)
    }

    pub fn key(&mut self, ev: &KeyEvent, m: ModifiersState) -> FieldKey {
        self.press(&ev.logical_key, ev.text.as_deref(), m)
    }

    /// Uma tecla. `text`: o que ela escreve.
    pub fn press(&mut self, key: &Key, text: Option<&str>, m: ModifiersState) -> FieldKey {
        // Alt Gr chega como Ctrl+Alt e escreve (`/`, `°`).
        let ctrl = (m.control_key() || m.super_key()) && !m.alt_key();
        let shift = m.shift_key();
        match key {
            Key::Named(NamedKey::Enter) => return FieldKey::Enter,
            Key::Named(NamedKey::Escape) => return FieldKey::Escape,
            Key::Named(k @ (NamedKey::Backspace | NamedKey::Delete)) => {
                if self.selection().is_none() {
                    self.cursor = match (k, ctrl) {
                        (NamedKey::Backspace, false) => self.left(),
                        (NamedKey::Backspace, true) => word_left(&self.text, self.cursor),
                        (_, false) => self.right(),
                        (_, true) => word_right(&self.text, self.cursor),
                    };
                }
                self.cut();
                return FieldKey::Changed;
            }
            Key::Named(NamedKey::ArrowLeft) => {
                let to = match self.selection() {
                    Some((a, _)) if !shift && !ctrl => a,
                    _ if ctrl => word_left(&self.text, self.cursor),
                    _ => self.left(),
                };
                self.go(to, shift);
            }
            Key::Named(NamedKey::ArrowRight) => {
                let to = match self.selection() {
                    Some((_, b)) if !shift && !ctrl => b,
                    _ if ctrl => word_right(&self.text, self.cursor),
                    _ => self.right(),
                };
                self.go(to, shift);
            }
            Key::Named(NamedKey::Home) => self.go(0, shift),
            Key::Named(NamedKey::End) => self.go(self.text.len(), shift),
            Key::Character(c) if ctrl => match c.to_ascii_lowercase().as_str() {
                "a" => self.select_all(),
                "c" | "x" => {
                    let Some((a, b)) = self.selection() else {
                        return FieldKey::Moved;
                    };
                    rush_sys::clipboard_set(&self.text[a..b]);
                    if c.eq_ignore_ascii_case("x") {
                        self.cut();
                        return FieldKey::Changed;
                    }
                }
                "v" => {
                    if let Some(clip) = rush_sys::clipboard_get() {
                        let clean: String = clip.chars().filter(|c| !c.is_control()).collect();
                        self.insert(&clean);
                    }
                    return FieldKey::Changed;
                }
                _ => return FieldKey::Ignored,
            },
            _ => {
                let text = text.filter(|_| !ctrl).unwrap_or("");
                let insert: String = text.chars().filter(|c| !c.is_control()).collect();
                if insert.is_empty() {
                    return FieldKey::Ignored;
                }
                self.insert(&insert);
                return FieldKey::Changed;
            }
        }
        FieldKey::Moved
    }

    /// Quanto o texto está rolado para o cursor caber em `inner` px.
    fn shift(&self, inner: f32, width: &dyn Fn(&str) -> f32) -> f32 {
        (width(&self.text[..self.cursor]) - inner + 2.0).max(0.0)
    }

    /// Clique a `x` px do começo da área de texto: põe o cursor lá.
    /// `select`: estende a seleção (Shift ou arrasto).
    pub fn click(&mut self, x: f32, inner: f32, select: bool, width: &dyn Fn(&str) -> f32) {
        let x = x + self.shift(inner, width);
        let mut to = 0;
        let mut before = 0.0;
        for (i, c) in self.text.char_indices() {
            let end = i + c.len_utf8();
            let w = width(&self.text[..end]);
            if x < (before + w) / 2.0 {
                break;
            }
            (to, before) = (end, w);
        }
        self.go(to, select);
    }

    /// Margem do texto dentro da caixa de [`Field::paint`].
    pub const PAD: f32 = 10.0;

    /// Desenha o campo (com cursor) em `r`.
    pub fn paint(&self, p: &mut Painter, r: Rect, focus: bool, placeholder: &str) {
        let th = crate::theme::current();
        p.rrect(r, 8.0, if focus { th.field_focus } else { th.field });
        if focus {
            p.stroke_rrect(r, 8.0, 1.2, th.accent.with_alpha(150));
        }
        let text = Rect::new(r.x + Self::PAD, r.y, r.w - 2.0 * Self::PAD, r.h);
        self.paint_text(p, text, FontSpec::new(13.0), focus, placeholder);
    }

    /// Só o texto, a seleção e o cursor, na área `r`.
    pub fn paint_text(&self, p: &mut Painter, r: Rect, f: FontSpec, focus: bool, hint: &str) {
        let th = crate::theme::current();
        let fonts = p.fonts;
        let width = |s: &str| rush_gfx::TextMeasurer::advance(fonts, s, &f);
        let x = r.x - self.shift(r.w, &width);
        p.c.set_clip(Rect::new(
            (r.x - 2.0) * p.s,
            r.y * p.s,
            (r.w + 4.0) * p.s,
            r.h * p.s,
        ));
        let bar = |x: f32, w: f32| Rect::new(x, r.y + r.h / 2.0 - 9.0, w, 18.0);
        if let Some((a, b)) = self.selection().filter(|_| focus) {
            let (x0, x1) = (width(&self.text[..a]), width(&self.text[..b]));
            p.rrect(bar(x + x0, x1 - x0), 3.0, th.accent.with_alpha(110));
        }
        if self.text.is_empty() {
            p.text_in(r, r.x, hint, f, th.dim);
        } else {
            p.text_in(r, x, &self.text, f, th.text);
        }
        if focus && self.selection().is_none() {
            p.rect(bar(x + width(&self.text[..self.cursor]), 1.2), th.accent);
        }
        p.c.reset_clip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(f: &mut Field, k: NamedKey, m: ModifiersState) -> FieldKey {
        f.press(&Key::Named(k), None, m)
    }

    fn typed(f: &mut Field, s: &str) {
        for c in s.chars() {
            let s = c.to_string();
            f.press(
                &Key::Character(s.as_str().into()),
                Some(&s),
                ModifiersState::empty(),
            );
        }
    }

    #[test]
    fn typing_replaces_the_suggested_name() {
        let mut f = Field::selected("Espaço 2");
        typed(&mut f, "Trabalho é");
        assert_eq!(f.text, "Trabalho é");
        assert_eq!(f.selection(), None);
        let mut f = Field::selected("Espaço 2");
        named(&mut f, NamedKey::Backspace, ModifiersState::empty());
        assert_eq!((f.text.as_str(), f.cursor), ("", 0));
    }

    #[test]
    fn select_move_and_delete_by_word() {
        let (none, ctrl, shift) = (
            ModifiersState::empty(),
            ModifiersState::CONTROL,
            ModifiersState::SHIFT,
        );
        let mut f = Field::new("São João del Rei");
        named(&mut f, NamedKey::ArrowLeft, ctrl | shift);
        assert_eq!(f.selection().map(|(a, b)| &f.text[a..b]), Some("Rei"));
        // Sem Shift, a seta vai para a ponta da seleção.
        named(&mut f, NamedKey::ArrowLeft, none);
        assert_eq!((f.cursor, f.selection()), ("São João del ".len(), None));
        named(&mut f, NamedKey::Backspace, ctrl);
        assert_eq!(f.text, "São João Rei");
        named(&mut f, NamedKey::Home, none);
        named(&mut f, NamedKey::Delete, ctrl);
        assert_eq!(f.text, "João Rei");
        assert_eq!(
            f.press(&Key::Character("a".into()), None, ctrl),
            FieldKey::Moved
        );
        assert_eq!(f.selection(), Some((0, f.text.len())));
        typed(&mut f, "x");
        assert_eq!(f.text, "x");
    }

    #[test]
    fn alt_gr_writes_and_ctrl_shortcuts_do_not() {
        let mut f = Field::new("a");
        let altgr = ModifiersState::CONTROL | ModifiersState::ALT;
        f.press(&Key::Character("/".into()), Some("/"), altgr);
        assert_eq!(f.text, "a/");
        let k = Key::Character("t".into());
        assert_eq!(
            f.press(&k, Some("t"), ModifiersState::CONTROL),
            FieldKey::Ignored
        );
        assert_eq!(f.text, "a/");
    }

    #[test]
    fn a_click_puts_the_caret_between_letters() {
        let w = |s: &str| s.chars().count() as f32 * 10.0;
        let mut f = Field::new("ação");
        f.click(21.0, 200.0, false, &w);
        assert_eq!(f.cursor, "aç".len());
        f.click(500.0, 200.0, true, &w);
        assert_eq!(f.selection(), Some(("aç".len(), "ação".len())));
    }
}
