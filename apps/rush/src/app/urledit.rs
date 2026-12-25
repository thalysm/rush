//! Editar o texto da barra de endereço: andar e apagar por palavra,
//! desfazer, seleção por clique duplo e triplo, e as teclas do campo.

use std::ops::Range;
use std::time::{Duration, Instant};

use winit::keyboard::{Key, NamedKey};

use super::App;
use crate::omnibox::keyword::{self, Scope};
use crate::omnibox::Source;

/// Cliques dentro deste tempo e desta distância contam juntos.
const CLICK_TIME: Duration = Duration::from_millis(500);
const CLICK_SLOP: f32 = 4.0;
/// Passos que `Ctrl+Z` lembra.
const MAX_STEPS: usize = 100;

/// O texto e a seleção num momento.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Snap {
    text: String,
    cursor: usize,
    anchor: usize,
    scope: Option<Scope>,
}

/// O que uma mudança fez: as iguais em seguida se desfazem juntas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Type,
    Erase,
    Other,
}

/// Desfazer e refazer do campo.
#[derive(Default)]
struct Past {
    undo: Vec<Snap>,
    redo: Vec<Snap>,
    last: Option<Step>,
}

impl Past {
    /// Vai mudar: guarda como estava, se começa um passo novo.
    fn note(&mut self, now: Snap, step: Step) {
        self.redo.clear();
        // Cada palavra é um passo.
        let word_over = step == Step::Type && now.text[..now.cursor].ends_with(' ');
        if self.last.replace(step) == Some(step) && step != Step::Other && !word_over {
            return;
        }
        if self.undo.len() >= MAX_STEPS {
            self.undo.remove(0);
        }
        self.undo.push(now);
    }

    fn go(&mut self, now: Snap, back: bool) -> Option<Snap> {
        self.last = None;
        let (from, to) = if back {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let snap = from.pop()?;
        to.push(now);
        Some(snap)
    }
}

/// O que a barra lembra enquanto se edita nela.
#[derive(Default)]
pub(super) struct Edit {
    past: Past,
    /// Último clique (quando, onde) e quantos seguidos.
    click: Option<(Instant, f32, u8)>,
    /// A palavra do clique duplo: o arrasto estende por palavras.
    word: Option<Range<usize>>,
    /// O atalho de busca escolhido: aparece como uma ficha no campo.
    pub scope: Option<Scope>,
    /// A pessoa desfez o atalho: `yt gatos` é para buscar assim mesmo.
    pub literal: bool,
    /// Há texto colado no campo.
    pub pasted: bool,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Começo da palavra antes de `at`. Num endereço, `/`, `.` e `-` separam.
fn word_left(t: &str, at: usize) -> usize {
    t[..at]
        .trim_end_matches(|c| !is_word(c))
        .trim_end_matches(is_word)
        .len()
}

/// Começo da palavra seguinte.
fn word_right(t: &str, at: usize) -> usize {
    let rest = t[at..]
        .trim_start_matches(is_word)
        .trim_start_matches(|c| !is_word(c));
    t.len() - rest.len()
}

/// A palavra (ou a sequência de sinais) em volta de `at`.
fn word_at(t: &str, at: usize) -> Range<usize> {
    let kind = |c: char| (is_word(c), c.is_whitespace());
    // No fim do texto vale a última.
    let here = t[at..]
        .chars()
        .next()
        .or_else(|| t[..at].chars().next_back());
    let Some(k) = here.map(kind) else {
        return at..at;
    };
    let start = t[..at].trim_end_matches(|c| kind(c) == k).len();
    let end = t.len() - t[at..].trim_start_matches(|c| kind(c) == k).len();
    start..end
}

/// `Ctrl+Enter` numa palavra solta: `exemplo` vira `https://www.exemplo.com/`.
fn dot_com(text: &str) -> Option<String> {
    let t = text.trim();
    let ok = !t.is_empty()
        && t.len() <= 63
        && t.chars().all(|c| c.is_alphanumeric() || c == '-')
        && !t.starts_with('-')
        && !t.ends_with('-');
    ok.then(|| format!("https://www.{}.com/", t.to_lowercase()))
}

impl Edit {
    /// O campo ganhou o foco: começa do zero.
    pub fn start(&mut self) {
        *self = Edit {
            click: self.click,
            ..Edit::default()
        };
    }
}

impl App {
    fn url_snap(&self) -> Snap {
        // O pedaço completado não foi digitado: não volta com o desfazer.
        let text = match self.omni.inline {
            Some(_) => self.url_text[..self.url_cursor].to_string(),
            None => self.url_text.clone(),
        };
        Snap {
            anchor: self.url_anchor.min(text.len()),
            cursor: self.url_cursor,
            scope: self.url_ed.scope.clone(),
            text,
        }
    }

    /// O texto vai mudar (chamar antes de mexer nele).
    pub(super) fn url_note(&mut self, step: Step) {
        let now = self.url_snap();
        self.url_ed.past.note(now, step);
    }

    fn url_undo(&mut self, back: bool) {
        let now = self.url_snap();
        if let Some(s) = self.url_ed.past.go(now, back) {
            self.url_text = s.text;
            self.url_cursor = s.cursor;
            self.url_anchor = s.anchor;
            self.url_ed.scope = s.scope;
            self.update_autocomplete(false);
        }
    }

    /// Entra num atalho de busca; `rest` é o que fica no campo.
    pub(super) fn scope_enter(&mut self, scope: Scope, rest: String) {
        self.url_note(Step::Other);
        self.url_ed.scope = Some(scope);
        self.url_ed.literal = false;
        self.url_text = rest;
        self.url_cursor = 0;
        self.url_anchor = 0;
        self.update_autocomplete(false);
    }

    /// Sai do atalho e devolve o texto dele ao campo.
    fn scope_leave(&mut self) -> bool {
        let Some(scope) = self.url_ed.scope.clone() else {
            return false;
        };
        self.url_note(Step::Other);
        self.url_ed.scope = None;
        self.url_ed.literal = true;
        self.url_cursor = scope.key().len();
        self.url_anchor = self.url_cursor;
        let rest = std::mem::take(&mut self.url_text);
        self.url_text = match rest.as_str() {
            "" => scope.key().to_string(),
            rest => format!("{} {rest}", scope.key()),
        };
        self.update_autocomplete(false);
        true
    }

    /// O atalho que o texto antes do cursor é, por inteiro.
    fn scope_typed(&self) -> Option<Scope> {
        let e = &self.url_ed;
        if e.scope.is_some() || self.url_sel_range().is_some() {
            return None;
        }
        let word = self.url_text[..self.url_cursor].trim();
        keyword::find(word, &self.cfg.s.search.keywords)
    }

    /// Tab: entra no atalho escrito ou escolhido; sem um, anda na lista.
    fn url_tab(&mut self, back: bool) -> bool {
        let row = |i: usize| self.omni.items.get(i).filter(|s| s.source == Source::Scope);
        let picked = match self.omni.sel {
            Some(i) => row(i),
            // `@fa`: o convite que sobrou.
            None => {
                let mut all = (0..self.omni.items.len()).filter_map(row);
                all.next().filter(|_| all.next().is_none())
            }
        };
        let list = &self.cfg.s.search.keywords;
        let picked = picked.and_then(|s| keyword::find(&s.url, list));
        match picked.filter(|_| !back) {
            Some(s) => {
                self.scope_enter(s, String::new());
                true
            }
            None => self.omni_move(!back),
        }
    }

    fn url_to(&mut self, at: usize, select: bool) {
        self.url_ed.past.last = None;
        self.url_cursor = at;
        if !select {
            self.url_anchor = at;
        }
    }

    pub(super) fn url_select_all(&mut self) {
        self.url_ed.past.last = None;
        self.url_anchor = 0;
        self.url_cursor = self.url_text.len();
    }

    /// Botão apertado sobre o campo.
    pub(super) fn url_press_mouse(&mut self, x: f32, shift: bool) {
        let now = Instant::now();
        let n = match self.url_ed.click {
            Some((t, at, n)) if now - t < CLICK_TIME && (at - x).abs() < CLICK_SLOP => n % 3 + 1,
            _ => 1,
        };
        self.url_ed.click = Some((now, x, n));
        self.url_ed.word = None;
        if !self.url_focus {
            return self.focus_url();
        }
        let at = self.url_index_at_x(x);
        match n {
            1 => {
                self.url_to(at, shift);
                self.url_drag = true;
            }
            2 => {
                let w = word_at(&self.url_text, at);
                self.url_to(w.start, false);
                self.url_to(w.end, true);
                self.url_ed.word = Some(w);
                self.url_drag = true;
            }
            _ => self.url_select_all(),
        }
        self.redraw();
    }

    /// O botão segue apertado: a seleção acompanha o ponteiro.
    pub(super) fn url_drag_to(&mut self, x: f32) {
        let at = self.url_index_at_x(x);
        match self.url_ed.word.clone() {
            Some(from) => {
                let w = word_at(&self.url_text, at);
                if w.start < from.start {
                    self.url_to(from.end, false);
                    self.url_to(w.start, true);
                } else {
                    self.url_to(from.start, false);
                    self.url_to(w.end.max(from.end), true);
                }
            }
            None => self.url_to(at, true),
        }
        self.redraw();
    }

    /// Uma tecla com a barra em foco. `text`: o que ela escreve. Devolve se
    /// algo mudou na tela.
    pub(super) fn url_press(&mut self, key: &Key, text: Option<&str>) -> bool {
        // Alt Gr chega como Ctrl+Alt e escreve (`/`, `°`).
        let alt = self.mods.alt_key();
        let ctrl = (self.mods.control_key() || self.mods.super_key()) && !alt;
        let shift = self.mods.shift_key();
        // `Some(true)`: entrou texto; `Some(false)`: só saiu.
        let mut changed: Option<bool> = None;
        let left = |s: &App| {
            let t = &s.url_text[..s.url_cursor];
            match ctrl {
                true => word_left(&s.url_text, s.url_cursor),
                false => t.char_indices().next_back().map_or(0, |(i, _)| i),
            }
        };
        let right = |s: &App| {
            let next = s.url_text[s.url_cursor..].chars().next();
            match ctrl {
                true => word_right(&s.url_text, s.url_cursor),
                false => s.url_cursor + next.map_or(0, char::len_utf8),
            }
        };
        match key {
            Key::Named(NamedKey::Enter) => {
                let com = (ctrl && self.omni.sel.is_none())
                    .then(|| dot_com(&self.url_snap().text))
                    .flatten();
                match com.filter(|_| self.url_ed.scope.is_none()) {
                    Some(url) => self.url_open(url, false),
                    // Alt+Enter abre numa aba nova, como nos outros
                    // navegadores.
                    None => self.url_go(self.omni.sel, alt),
                }
            }
            Key::Named(NamedKey::Escape) => {
                self.blur_url();
                return false;
            }
            Key::Named(NamedKey::ArrowDown) => return self.omni_move(true),
            Key::Named(NamedKey::ArrowUp) => return self.omni_move(false),
            Key::Named(NamedKey::Tab) => return !ctrl && !alt && self.url_tab(shift),
            // No começo do campo não há o que apagar além da ficha.
            Key::Named(NamedKey::Backspace)
                if self.url_cursor == 0 && self.url_sel_range().is_none() && self.scope_leave() => {
            }
            // Numa linha do histórico, esquece o endereço; no texto, recorta.
            Key::Named(NamedKey::Delete) if shift && !ctrl => {
                // Sem escolha vale a primeira linha, que já está realçada.
                let first = self.url_sel_range().is_none().then_some(0);
                let row = self.omni.sel.or(first);
                if !row.is_some_and(|i| self.omni_forget(i)) {
                    self.url_copy(true);
                }
            }
            Key::Named(k @ (NamedKey::Backspace | NamedKey::Delete)) => {
                self.url_note(Step::Erase);
                if !self.url_delete_selection() {
                    let to = match k {
                        NamedKey::Backspace => left(self),
                        _ => right(self),
                    };
                    self.url_anchor = to;
                    self.url_delete_selection();
                }
                changed = Some(false);
            }
            Key::Named(k @ (NamedKey::ArrowLeft | NamedKey::ArrowRight)) => {
                let back = *k == NamedKey::ArrowLeft;
                let to = match self.url_sel_range() {
                    // Sem Shift, a seta vai para a ponta da seleção.
                    Some((a, b)) if !shift && !ctrl => [b, a][usize::from(back)],
                    _ if back => left(self),
                    _ => right(self),
                };
                self.url_to(to, shift);
            }
            Key::Named(NamedKey::Home) => self.url_to(0, shift),
            Key::Named(NamedKey::End) => self.url_to(self.url_text.len(), shift),
            Key::Named(NamedKey::Insert) if ctrl => self.url_copy(false),
            Key::Named(NamedKey::Insert) if shift => self.url_paste(),
            Key::Character(c) if ctrl => match c.to_lowercase().as_str() {
                "a" => self.url_select_all(),
                "c" => {
                    self.url_copy(false);
                    return false;
                }
                "x" => self.url_copy(true),
                "v" => self.url_paste(),
                "z" => self.url_undo(!shift),
                "y" => self.url_undo(false),
                _ => return false,
            },
            _ => {
                let insert: String = text
                    .filter(|_| !ctrl)
                    .unwrap_or("")
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect();
                if insert.is_empty() {
                    return false;
                }
                self.url_insert(&insert);
            }
        }
        if let Some(typing) = changed {
            self.update_autocomplete(typing);
        }
        true
    }

    /// Insere na barra de endereço, no lugar da seleção.
    pub(super) fn url_insert(&mut self, text: &str) {
        // `yt` e um espaço: entra no atalho.
        if text == " " && !self.url_ed.literal {
            if let Some(s) = self.scope_typed() {
                let rest = self.url_text[self.url_cursor..].trim_start().to_string();
                return self.scope_enter(s, rest);
            }
        }
        self.url_note(Step::Type);
        self.url_delete_selection();
        self.url_text.insert_str(self.url_cursor, text);
        self.url_cursor += text.len();
        self.url_anchor = self.url_cursor;
        self.update_autocomplete(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_of_an_address_stop_at_its_parts() {
        let t = "https://www.exemplo.com.br/ação-já?q=um dois";
        let mut at = t.len();
        let mut seen = Vec::new();
        while at > 0 {
            at = word_left(t, at);
            seen.push(t[at..].split(|c| !is_word(c)).next().unwrap_or(""));
        }
        let want = [
            "dois", "um", "q", "já", "ação", "br", "com", "exemplo", "www", "https",
        ];
        assert_eq!(seen, want);
        assert_eq!(word_right(t, 0), "https://".len());
        assert_eq!(word_right(t, t.len() - 4), t.len());
        assert_eq!(word_right("a  ", 0), 3);
        assert_eq!(word_left("://", 3), 0);
    }

    #[test]
    fn a_double_click_takes_the_word() {
        let t = "https://ação.test/ x";
        let of = |at: usize| &t[word_at(t, at)];
        assert_eq!(of(2), "https");
        assert_eq!(of(6), "://");
        assert_eq!(of("https://aç".len()), "ação");
        assert_eq!(of(t.len()), "x");
        assert_eq!(word_at("", 0), 0..0);
    }

    fn snap(t: &str) -> Snap {
        Snap {
            text: t.into(),
            cursor: t.len(),
            anchor: t.len(),
            scope: None,
        }
    }

    #[test]
    fn undo_goes_word_by_word_and_redo_comes_back() {
        let mut p = Past::default();
        let mut t = String::new();
        for c in "um dois".chars() {
            p.note(snap(&t), Step::Type);
            t.push(c);
        }
        p.note(snap(&t), Step::Erase);
        t.pop();
        p.note(snap(&t), Step::Erase);
        t.pop();
        let mut now = snap(&t);
        for want in ["um dois", "um ", ""] {
            now = p.go(now, true).unwrap();
            assert_eq!(now.text, want);
        }
        assert!(p.go(now.clone(), true).is_none());
        for want in ["um ", "um dois", "um do"] {
            now = p.go(now, false).unwrap();
            assert_eq!(now.text, want);
        }
        // Uma mudança nova esquece o que se podia refazer.
        now = p.go(now, true).unwrap();
        p.note(now.clone(), Step::Type);
        assert!(p.go(now, false).is_none());
    }

    #[test]
    fn ctrl_enter_only_completes_a_bare_name() {
        assert_eq!(
            dot_com(" Exemplo ").as_deref(),
            Some("https://www.exemplo.com/")
        );
        for t in ["", "a b", "a.com", "-a", "a/b", "about:home"] {
            assert_eq!(dot_com(t), None, "{t}");
        }
    }
}
