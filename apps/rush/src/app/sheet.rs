//! Cartão com que o navegador pergunta algo por cima da página: título,
//! texto, campos, caixa de marcar e um ou dois botões, com teclado e mouse.
//!
//! O título é sempre do Rush. O texto pode ser da página: passa por
//! [`clean`] e fica numa área própria, com altura limitada.

use rush_gfx::Rect;
use rush_text::Fonts;
use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use super::panels::{panel_bg, Field};
use super::*;

const WIDTH: f32 = 440.0;
const PAD: f32 = 20.0;
const LINE: f32 = 19.0;
/// Linhas de texto à vista; o resto rola.
const MAX_LINES: usize = 10;
const FIELD_H: f32 = 34.0;
const TEXT: f32 = 13.0;
/// O que cabe num campo, em caracteres.
const MAX_INPUT: usize = 4096;

/// Parte do cartão que o teclado ou o mouse alcança.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stop {
    Field(usize),
    Check,
    Ok,
    Cancel,
}

/// O que a pessoa decidiu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Ok,
    Cancel,
}

/// Campo de uma linha. `all`: tudo selecionado, como ao chegar nele.
pub(super) struct Input {
    label: &'static str,
    pub field: Field,
    all: bool,
    secret: bool,
}

impl Input {
    pub fn new(label: &'static str, text: &str, secret: bool) -> Input {
        Input {
            label,
            field: Field::new(text),
            all: !text.is_empty(),
            secret,
        }
    }

    fn insert(&mut self, s: &str) {
        if std::mem::take(&mut self.all) {
            self.field = Field::default();
        }
        let room = MAX_INPUT.saturating_sub(self.field.text.chars().count());
        let s: String = s.chars().filter(|c| !c.is_control()).take(room).collect();
        self.field.text.insert_str(self.field.cursor, &s);
        self.field.cursor += s.len();
    }

    /// `true` se a tecla era do campo.
    fn key(&mut self, ev: &KeyEvent, ctrl: bool) -> bool {
        if let (true, Key::Character(c)) = (ctrl, &ev.logical_key) {
            match c.to_ascii_lowercase().as_str() {
                "a" => self.all = !self.field.text.is_empty(),
                "v" => {
                    if let Some(t) = rush_sys::clipboard_get() {
                        self.insert(&t);
                    }
                }
                k @ ("c" | "x") => {
                    if self.all && !self.secret {
                        rush_sys::clipboard_set(&self.field.text);
                        if k == "x" {
                            self.insert("");
                        }
                    }
                }
                _ => return false,
            }
            return true;
        }
        match &ev.logical_key {
            Key::Named(NamedKey::Backspace | NamedKey::Delete) if self.all => self.insert(""),
            Key::Named(NamedKey::ArrowLeft) if self.all => {
                self.all = false;
                self.field.cursor = 0;
            }
            Key::Named(
                NamedKey::Backspace
                | NamedKey::Delete
                | NamedKey::ArrowLeft
                | NamedKey::ArrowRight
                | NamedKey::Home
                | NamedKey::End,
            ) => {
                self.all = false;
                self.field.key(ev, false);
            }
            Key::Named(NamedKey::Space) => self.insert(" "),
            Key::Named(_) => return false,
            _ => match ev.text.as_ref().filter(|_| !ctrl) {
                Some(t) => self.insert(t),
                None => return false,
            },
        }
        true
    }

    fn paint(&self, p: &mut Painter, r: Rect, focus: bool) {
        let bullets = |s: &str| "•".repeat(s.chars().count());
        let shown = if self.secret {
            Field {
                text: bullets(&self.field.text),
                cursor: bullets(&self.field.text[..self.field.cursor]).len(),
            }
        } else {
            self.field.clone()
        };
        shown.paint(p, r, focus, self.label);
        if self.all && focus {
            let w = p.measure(&shown.text, FontSpec::new(TEXT));
            let sel = Rect::new(r.x + 9.0, r.y + 7.0, (w + 2.0).min(r.w - 18.0), r.h - 14.0);
            p.rrect(sel, 3.0, crate::theme::current().accent.fade(0.32));
        }
    }
}

pub(super) struct Sheet {
    pub icon: Icon,
    pub title: String,
    /// Já limpo; `\n` separa os parágrafos.
    pub text: String,
    /// Aviso do Rush, com ícone, entre o texto e os campos.
    pub note: Option<String>,
    pub inputs: Vec<Input>,
    /// Caixa "não mostrar mais": marcada?
    pub check: Option<bool>,
    pub ok: &'static str,
    pub cancel: Option<&'static str>,
    pub focus: Stop,
    hover: Option<Stop>,
    /// Primeira linha à vista.
    scroll: usize,
    /// Até onde rola, conforme o último desenho.
    end: std::cell::Cell<usize>,
}

pub(super) const CHECK: &str = "Não mostrar mais avisos desta página";

/// Onde fica cada parte, na janela.
struct Layout {
    r: Rect,
    title: Vec<String>,
    lines: Vec<String>,
    shown: usize,
    text_y: f32,
    note: Option<(f32, Vec<String>)>,
    stops: Vec<(Stop, Rect)>,
}

impl Sheet {
    pub fn new(
        title: String,
        text: String,
        ok: &'static str,
        cancel: Option<&'static str>,
    ) -> Sheet {
        Sheet {
            icon: Icon::Globe,
            title,
            text,
            note: None,
            inputs: Vec::new(),
            check: None,
            ok,
            cancel,
            focus: Stop::Ok,
            hover: None,
            scroll: 0,
            end: Default::default(),
        }
    }

    /// Mais um campo; o primeiro já nasce com o foco.
    pub fn ask(&mut self, input: Input) {
        if self.inputs.is_empty() {
            self.focus = Stop::Field(0);
        }
        self.inputs.push(input);
    }

    fn layout(&self, card: Rect, fonts: &Fonts) -> Layout {
        let w = WIDTH.min(card.w - 24.0).max(120.0);
        let inner = w - 2.0 * PAD;
        let measure = |f: FontSpec| move |s: &str| fonts.advance(s, &f);
        let title = wrap(&self.title, inner - 30.0, &measure(title_font()));
        let lines = wrap(&self.text, inner - 8.0, &measure(FontSpec::new(TEXT)));
        let mut h = PAD + title.len() as f32 * 20.0 + 8.0;
        let note = self
            .note
            .as_ref()
            .map(|n| wrap(n, inner - 26.0, &measure(FontSpec::new(12.5))));
        let below = note.as_ref().map_or(0.0, |n| n.len() as f32 * 18.0 + 10.0)
            + self.inputs.len() as f32 * (FIELD_H + 8.0)
            + if self.check.is_some() { 32.0 } else { 0.0 }
            + 32.0
            + PAD
            + 10.0;
        // Numa janela baixa o texto cede: os botões ficam sempre à vista.
        let room = ((card.h - 24.0 - h - below) / LINE).max(1.0) as usize;
        let shown = lines.len().min(MAX_LINES).min(room);
        let text_at = h;
        h += shown as f32 * LINE + 10.0;
        let total = h + below - 10.0;
        let y = card.y + (card.h * 0.12).min(card.h - total - 12.0).max(12.0);
        let r = Rect::new(card.x + (card.w - w) / 2.0, y, w, total);
        let x = r.x + PAD;
        let mut y = r.y + h;
        let note = note.map(|n| {
            let at = y;
            y += n.len() as f32 * 18.0 + 10.0;
            (at, n)
        });
        let mut stops = Vec::new();
        for i in 0..self.inputs.len() {
            stops.push((Stop::Field(i), Rect::new(x, y, inner, FIELD_H)));
            y += FIELD_H + 8.0;
        }
        if self.check.is_some() {
            stops.push((Stop::Check, Rect::new(x, y, inner, 24.0)));
            y += 32.0;
        }
        // Do principal, à direita, para o outro.
        let labels = [(Stop::Ok, Some(self.ok)), (Stop::Cancel, self.cancel)];
        let mut right = r.right() - PAD;
        for (stop, label) in labels {
            let Some(label) = label else { continue };
            let bw = (fonts.advance(label, &button_font(true)) + 28.0).max(104.0);
            stops.push((stop, Rect::new(right - bw, y, bw, 32.0)));
            right -= bw + 8.0;
        }
        Layout {
            r,
            title,
            shown,
            text_y: r.y + text_at,
            lines,
            note,
            stops,
        }
    }

    fn can_scroll(&self, l: &Layout) -> usize {
        l.lines.len() - l.shown
    }

    /// Todos os controles, na ordem do `Tab`.
    fn order(&self) -> Vec<Stop> {
        (0..self.inputs.len())
            .map(Stop::Field)
            .chain(self.check.map(|_| Stop::Check))
            .chain([Stop::Ok])
            .chain(self.cancel.map(|_| Stop::Cancel))
            .collect()
    }

    fn step(&mut self, by: isize) {
        let order = self.order();
        let at = order.iter().position(|s| *s == self.focus).unwrap_or(0);
        let next = (at as isize + by).rem_euclid(order.len() as isize);
        self.focus(order[next as usize]);
    }

    /// Chegar num campo pelo teclado seleciona o que há nele.
    fn focus(&mut self, s: Stop) {
        self.focus = s;
        if let Stop::Field(i) = s {
            if let Some(f) = self.inputs.get_mut(i) {
                f.all = !f.field.text.is_empty();
            }
        }
    }

    fn press(&mut self, s: Stop) -> Option<Choice> {
        match s {
            Stop::Ok => Some(Choice::Ok),
            Stop::Cancel => Some(Choice::Cancel),
            Stop::Check => {
                self.check = self.check.map(|c| !c);
                None
            }
            Stop::Field(_) => None,
        }
    }

    /// Uma tecla. `None`: não é do cartão (um atalho do navegador).
    pub fn key(
        &mut self,
        ev: &KeyEvent,
        ctrl: bool,
        alt: bool,
        shift: bool,
    ) -> Option<Option<Choice>> {
        // `AltGr` chega como Ctrl+Alt e escreve texto.
        let ctrl = ctrl && !alt;
        if let Stop::Field(i) = self.focus {
            if self.inputs.get_mut(i).is_some_and(|f| f.key(ev, ctrl)) {
                return Some(None);
            }
        }
        match &ev.logical_key {
            _ if ctrl || (alt && ev.text.is_none()) => return None,
            // Uma tecla que já vinha apertada não decide nada.
            Key::Named(NamedKey::Enter | NamedKey::Escape | NamedKey::Space) if ev.repeat => {}
            Key::Named(NamedKey::Enter) => {
                return Some(self.press(match self.focus {
                    Stop::Cancel => Stop::Cancel,
                    _ => Stop::Ok,
                }))
            }
            Key::Named(NamedKey::Escape) => return Some(Some(Choice::Cancel)),
            Key::Named(NamedKey::Space) => return Some(self.press(self.focus)),
            Key::Named(NamedKey::Tab) => self.step(if shift { -1 } else { 1 }),
            // Os botões vão da direita para a esquerda.
            Key::Named(NamedKey::ArrowRight) => self.step(-1),
            Key::Named(NamedKey::ArrowLeft) => self.step(1),
            Key::Named(NamedKey::ArrowDown) => self.scroll = (self.scroll + 1).min(self.end.get()),
            Key::Named(NamedKey::ArrowUp) => self.scroll = self.scroll.saturating_sub(1),
            Key::Named(NamedKey::PageDown) => {
                self.scroll = (self.scroll + MAX_LINES).min(self.end.get())
            }
            Key::Named(NamedKey::PageUp) => self.scroll = self.scroll.saturating_sub(MAX_LINES),
            // Teclas de função e de mídia seguem para o navegador.
            Key::Named(_) => return None,
            _ => {}
        }
        Some(None)
    }

    pub fn typing(&self) -> bool {
        matches!(self.focus, Stop::Field(_))
    }

    /// Texto do IME.
    pub fn insert(&mut self, s: &str) -> bool {
        match self.focus {
            Stop::Field(i) => self.inputs.get_mut(i).map(|f| f.insert(s)).is_some(),
            _ => false,
        }
    }

    pub fn contains(&self, card: Rect, fonts: &Fonts, x: f32, y: f32) -> bool {
        self.layout(card, fonts).r.contains(x, y)
    }

    fn at(&self, card: Rect, fonts: &Fonts, x: f32, y: f32) -> Option<Stop> {
        let l = self.layout(card, fonts);
        let hit = l.stops.iter().find(|(_, r)| r.contains(x, y))?;
        Some(hit.0)
    }

    /// `true` se algo mudou de aparência.
    pub fn point(&mut self, card: Rect, fonts: &Fonts, x: f32, y: f32) -> bool {
        let hover = self.at(card, fonts, x, y);
        std::mem::replace(&mut self.hover, hover) != hover
    }

    pub fn click(&mut self, card: Rect, fonts: &Fonts, x: f32, y: f32) -> Option<Choice> {
        let s = self.at(card, fonts, x, y)?;
        self.focus = s;
        if let Stop::Field(i) = s {
            if let Some(f) = self.inputs.get_mut(i) {
                f.all = false;
                f.field.cursor = f.field.text.len();
            }
        }
        self.press(s)
    }

    pub fn wheel(&mut self, card: Rect, fonts: &Fonts, dy: f32) {
        let max = self.can_scroll(&self.layout(card, fonts));
        let by = (dy.abs() / LINE).clamp(1.0, 5.0) as usize;
        self.scroll = if dy > 0.0 {
            (self.scroll + by).min(max)
        } else {
            self.scroll.min(max).saturating_sub(by)
        };
    }

    pub fn paint(&self, p: &mut Painter, card: Rect) {
        let th = crate::theme::current();
        let l = self.layout(card, p.fonts);
        panel_bg(p, l.r, 14.0);
        let x = l.r.x + PAD;
        let warn = self.icon == Icon::Warning;
        let tone = if warn { th.warning() } else { th.accent };
        let ir = Rect::new(x, l.r.y + PAD - 2.0, 20.0, 20.0);
        icons::draw(
            p,
            self.icon,
            ir,
            tone,
            &icons::IconState::IDLE,
            Instant::now(),
        );
        for (i, t) in l.title.iter().enumerate() {
            let y = l.r.y + PAD + 13.0 + i as f32 * 20.0;
            p.text(x + 30.0, y, t, title_font(), th.text);
        }
        let max = self.can_scroll(&l);
        self.end.set(max);
        let first = self.scroll.min(max);
        let f = FontSpec::new(TEXT);
        for (i, t) in l.lines.iter().skip(first).take(l.shown).enumerate() {
            p.text(x, l.text_y + 14.0 + i as f32 * LINE, t, f, th.text);
        }
        if max > 0 {
            let track = l.shown as f32 * LINE;
            let th_h = (track * l.shown as f32 / l.lines.len() as f32).max(18.0);
            let y = l.text_y + (track - th_h) * first as f32 / max as f32;
            p.rrect(
                Rect::new(l.r.right() - PAD, y, 4.0, th_h),
                2.0,
                th.dim.fade(0.5),
            );
        }
        if let Some((y, lines)) = &l.note {
            let ir = Rect::new(x, *y + 1.0, 16.0, 16.0);
            icons::draw(
                p,
                Icon::Warning,
                ir,
                th.warning(),
                &icons::IconState::IDLE,
                Instant::now(),
            );
            for (i, t) in lines.iter().enumerate() {
                let y = y + 13.0 + i as f32 * 18.0;
                p.text(x + 26.0, y, t, FontSpec::new(12.5), th.text);
            }
        }
        for (s, r) in &l.stops {
            let (focus, hover) = (self.focus == *s, self.hover == Some(*s));
            match *s {
                Stop::Field(i) => self.inputs[i].paint(p, *r, focus),
                Stop::Check => {
                    let b = Rect::new(r.x, r.y + 4.0, 16.0, 16.0);
                    let on = self.check == Some(true);
                    p.rrect(b, 4.0, if on { th.accent } else { th.field });
                    if !on {
                        p.stroke_rrect(b, 4.0, 1.0, th.dim.fade(0.6));
                    }
                    if on {
                        let at = |x: f32, y: f32| (b.x + x, b.y + y);
                        let tick = [at(4.0, 8.2), at(7.0, 11.2), at(12.2, 5.0)];
                        p.polyline(&tick, 1.8, th.on_accent);
                    }
                    let ink = if hover { th.text } else { th.dim };
                    p.text_in(*r, r.x + 26.0, CHECK, FontSpec::new(12.5), ink);
                    if focus {
                        p.stroke_rrect(grow(b, 3.0), 6.0, 1.6, th.accent.fade(0.6));
                    }
                }
                Stop::Ok | Stop::Cancel => {
                    let main = *s == Stop::Ok;
                    let label = if main {
                        self.ok
                    } else {
                        self.cancel.unwrap_or("")
                    };
                    let (bg, ink) = match (main, hover) {
                        (true, true) => (ui::lerp_color(th.accent, th.tint, 0.18), th.on_accent),
                        (true, false) => (th.accent, th.on_accent),
                        (false, true) => (th.active, th.text),
                        (false, false) => (th.field, th.text),
                    };
                    p.rrect(*r, 8.0, bg);
                    let bf = button_font(main);
                    let w = p.measure(label, bf);
                    p.text_in(*r, r.x + (r.w - w) / 2.0, label, bf, ink);
                    if focus {
                        p.stroke_rrect(grow(*r, 2.5), 10.0, 1.6, th.accent.fade(0.6));
                    }
                }
            }
        }
    }
}

fn grow(r: Rect, by: f32) -> Rect {
    Rect::new(r.x - by, r.y - by, r.w + 2.0 * by, r.h + 2.0 * by)
}

fn title_font() -> FontSpec {
    FontSpec::new(14.5).bold()
}

fn button_font(main: bool) -> FontSpec {
    let f = FontSpec::new(12.5);
    if main {
        f.bold()
    } else {
        f
    }
}

/// Texto de uma página, pronto para um cartão do Rush: sem controles nem
/// marcas de direção (inverteriam o que está ao lado) e com as quebras de
/// linha que os scripts usam.
pub(super) fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut blank = 0;
    for c in s.replace("\r\n", "\n").chars() {
        let c = match c {
            '\r' | '\u{85}' | '\u{2028}' | '\u{2029}' => '\n',
            '\t' => ' ',
            c => c,
        };
        if c == '\n' {
            // Uma pilha de linhas vazias só empurra o texto para longe.
            blank += 1;
            if blank > 2 {
                continue;
            }
        } else if c.is_control() || is_invisible(c) {
            continue;
        } else if !c.is_whitespace() {
            blank = 0;
        }
        out.push(c);
    }
    out.trim_end().to_string()
}

/// Muda a ordem ou esconde o texto em volta sem aparecer.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}'
    )
}

/// Quebra `text` em linhas de até `w`; uma palavra maior que a linha é
/// partida.
fn wrap(text: &str, w: f32, measure: &dyn Fn(&str) -> f32) -> Vec<String> {
    let mut out = Vec::new();
    if text.is_empty() {
        return out;
    }
    for par in text.split('\n') {
        let mut line = String::new();
        for word in par.split(' ') {
            let glue = if line.is_empty() { "" } else { " " };
            if measure(&format!("{line}{glue}{word}")) <= w {
                line.push_str(glue);
                line.push_str(word);
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            let mut at = 0.0;
            for c in word.chars() {
                let cw = measure(c.encode_utf8(&mut [0; 4]));
                if at + cw > w && !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                    at = 0.0;
                }
                line.push(c);
                at += cw;
            }
        }
        out.push(line);
    }
    out
}

/// Endereço curto para um título: de um nome comprido fica o fim, que diz
/// de quem é (`…exemplo.com.br`).
pub(super) fn tail(host: &str, max: usize) -> String {
    let n = host.chars().count();
    if n <= max {
        return host.to_string();
    }
    let end: String = host.chars().skip(n + 1 - max).collect();
    format!("…{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_text_cannot_play_tricks() {
        assert_eq!(clean("a\r\nb\rc\u{2028}d"), "a\nb\nc\nd");
        assert_eq!(clean("x\ty\u{0}\u{1b}[1mz"), "x y[1mz");
        assert_eq!(
            clean("ok\u{202e}moc.ocnab\u{202c}\u{2066}!"),
            "okmoc.ocnab!"
        );
        assert_eq!(clean("a\n\n\n\n\n\n\nb\n\n\n"), "a\n\nb");
        assert_eq!(clean("ação 日本 😀"), "ação 日本 😀");
    }

    #[test]
    fn long_words_and_paragraphs_wrap() {
        let ten = |s: &str| s.chars().count() as f32;
        assert_eq!(
            wrap("um dois três quatro", 10.0, &ten),
            ["um dois", "três", "quatro"]
        );
        assert_eq!(wrap("abcdefghijklmno", 10.0, &ten), ["abcdefghij", "klmno"]);
        assert_eq!(wrap("a\n\nb", 10.0, &ten), ["a", "", "b"]);
        assert!(wrap("", 10.0, &ten).is_empty());
    }

    #[test]
    fn the_end_of_a_long_host_stays() {
        assert_eq!(tail("exemplo.com", 20), "exemplo.com");
        let evil = format!("banco.com.br.{}.exemplo.com", "a".repeat(60));
        let t = tail(&evil, 40);
        assert_eq!(t.chars().count(), 40);
        assert!(t.starts_with('…') && t.ends_with(".exemplo.com"));
    }

    #[test]
    fn tab_goes_around_every_control() {
        let mut s = Sheet::new("t".into(), "x".into(), "OK", Some("Cancelar"));
        s.inputs.push(Input::new("", "Ana", false));
        s.check = Some(false);
        s.focus = Stop::Field(0);
        let mut seen = Vec::new();
        for _ in 0..4 {
            s.step(1);
            seen.push(s.focus);
        }
        assert_eq!(seen, [Stop::Check, Stop::Ok, Stop::Cancel, Stop::Field(0)]);
        s.step(-1);
        assert_eq!(s.focus, Stop::Cancel);
        assert_eq!(s.press(Stop::Check), None);
        assert_eq!(s.check, Some(true));
    }

    #[test]
    fn selected_text_is_replaced() {
        let mut i = Input::new("", "Ana", false);
        i.insert("B");
        i.insert("ia\n");
        assert_eq!(i.field.text, "Bia");
    }
}
