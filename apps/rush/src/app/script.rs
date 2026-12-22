//! `RUSH_UI_SCRIPT`: dirige a janela por passos, sem tocar no mouse nem no
//! teclado de quem está usando o computador. Serve para conferir a interface
//! de verdade (junto de `RUSH_WINDOW_SHOT`) em testes manuais e no CI.
//!
//! Passos separados por `;` (ou um por linha, com `@arquivo`), em
//! coordenadas lógicas da janela:
//!
//! ```text
//! wait 1500; key Ctrl+Shift+S; move 600 300; click 600 300;
//! down; up; rclick 500 400; wheel 300; key Shift+Right; type div;
//! size 1280 820; shot C:/tmp/a.png; quit
//! ```

use winit::keyboard::SmolStr;

use super::*;
use crate::shortcuts::Chord;

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Wait(Duration),
    Move(f32, f32),
    Button(MouseButton, bool),
    Wheel(f32),
    Key(Chord),
    Type(String),
    Shot(String),
    Size(f32, f32),
    Quit,
}

pub(super) struct Script {
    steps: VecDeque<Step>,
    at: Instant,
    /// Arquivo a gravar depois do próximo quadro.
    shot: Option<String>,
    /// Tamanho da janela mantido durante o roteiro: as coordenadas dele
    /// dependem disso (há gerenciadores que maximizam janelas novas).
    size: (f32, f32),
    pub(super) quit: bool,
}

impl Script {
    pub(super) fn from_env() -> Option<Script> {
        let v = std::env::var("RUSH_UI_SCRIPT").ok()?;
        let text = match v.strip_prefix('@') {
            Some(path) => std::fs::read_to_string(path).ok()?,
            None => v,
        };
        Some(Script {
            steps: parse(&text)?,
            at: Instant::now(),
            shot: None,
            size: (1280.0, 820.0),
            quit: false,
        })
    }
}

fn parse(text: &str) -> Option<VecDeque<Step>> {
    let mut out = VecDeque::new();
    for raw in text.split([';', '\n']).map(str::trim) {
        if raw.is_empty() || raw.starts_with('#') {
            continue;
        }
        let (verb, rest) = raw.split_once(' ').unwrap_or((raw, ""));
        let rest = rest.trim();
        let mut nums = rest.split_whitespace().map(|n| n.parse::<f32>().ok());
        let mut num = || nums.next().flatten();
        let steps = match verb {
            "wait" => vec![Step::Wait(Duration::from_millis(num()? as u64))],
            "move" => vec![Step::Move(num()?, num()?)],
            "down" => vec![Step::Button(MouseButton::Left, true)],
            "up" => vec![Step::Button(MouseButton::Left, false)],
            "click" | "rclick" => {
                let b = if verb == "click" {
                    MouseButton::Left
                } else {
                    MouseButton::Right
                };
                vec![
                    Step::Move(num()?, num()?),
                    Step::Wait(Duration::from_millis(120)),
                    Step::Button(b, true),
                    Step::Button(b, false),
                ]
            }
            "wheel" => vec![Step::Wheel(num()?)],
            "key" => vec![Step::Key(Chord::parse(rest)?)],
            "type" => vec![Step::Type(rest.to_string())],
            "shot" => vec![Step::Shot(rest.to_string())],
            "size" => vec![Step::Size(num()?, num()?)],
            "quit" => vec![Step::Quit],
            _ => {
                eprintln!("rush: passo desconhecido em RUSH_UI_SCRIPT: {raw}");
                return None;
            }
        };
        out.extend(steps);
    }
    Some(out)
}

/// Tecla do winit de uma combinação (`Escape`, `Enter`, setas, letras).
fn key_of(c: &Chord) -> Key {
    Key::Named(match c.key.as_str() {
        "Left" => NamedKey::ArrowLeft,
        "Right" => NamedKey::ArrowRight,
        "Up" => NamedKey::ArrowUp,
        "Down" => NamedKey::ArrowDown,
        "Enter" => NamedKey::Enter,
        "Tab" => NamedKey::Tab,
        "Backspace" => NamedKey::Backspace,
        "Delete" => NamedKey::Delete,
        "Home" => NamedKey::Home,
        "End" => NamedKey::End,
        "PageUp" => NamedKey::PageUp,
        "PageDown" => NamedKey::PageDown,
        "F2" => NamedKey::F2,
        "F8" => NamedKey::F8,
        "F10" => NamedKey::F10,
        "F11" => NamedKey::F11,
        "F12" => NamedKey::F12,
        // `Chord` não tem `Escape` (nunca é atalho): o roteiro usa `Insert`.
        "Insert" => NamedKey::Escape,
        k => return Key::Character(SmolStr::new(k.to_lowercase())),
    })
}

impl App {
    /// Devolve a janela ao tamanho do roteiro, se algo a mudou.
    pub(super) fn script_keep_size(&self) {
        let (Some(s), Some(w)) = (&self.script, &self.win) else {
            return;
        };
        let now = self.logical_size();
        if (now.0 - s.size.0).abs() > 1.0 || (now.1 - s.size.1).abs() > 1.0 {
            w.window.set_maximized(false);
            let _ = w
                .window
                .request_inner_size(LogicalSize::new(s.size.0, s.size.1));
        }
    }

    /// Roda os passos vencidos; devolve quando acordar para o próximo.
    pub(super) fn script_deadline(&mut self) -> Option<Instant> {
        loop {
            let s = self.script.as_mut()?;
            // Uma foto pedida espera o quadro.
            if s.shot.is_some() {
                return Some(Instant::now() + Duration::from_millis(30));
            }
            let now = Instant::now();
            if s.at > now {
                return Some(s.at);
            }
            let Some(step) = s.steps.pop_front() else {
                self.script = None;
                return None;
            };
            match step {
                Step::Wait(d) => s.at = now + d,
                Step::Shot(path) => {
                    s.shot = Some(path);
                    self.redraw();
                }
                Step::Size(w, h) => {
                    s.size = (w, h);
                    self.script_keep_size();
                }
                Step::Quit => {
                    s.quit = true;
                    return None;
                }
                Step::Move(x, y) => self.on_mouse_move(x, y),
                Step::Button(b, true) => self.on_click(b),
                Step::Button(b, false) => self.on_mouse_release(b),
                Step::Wheel(dy) => self.on_wheel(dy, false),
                Step::Key(c) => self.script_key(&c),
                Step::Type(t) => {
                    for ch in t.chars() {
                        self.script_input(&ch.to_string(), &ch.to_string());
                    }
                }
            }
        }
    }

    fn script_key(&mut self, c: &Chord) {
        let mut m = ModifiersState::empty();
        m.set(ModifiersState::CONTROL, c.ctrl);
        m.set(ModifiersState::SHIFT, c.shift);
        m.set(ModifiersState::ALT, c.alt);
        let old = std::mem::replace(&mut self.mods, m);
        let key = key_of(c);
        if !self.shot_key(&key) {
            if let Some(a) = self.cfg.keymap.lookup(c) {
                self.run_action(a);
            } else if let Some(k) = key_name(&key) {
                let text = if k.chars().count() == 1 && !c.ctrl {
                    k.clone()
                } else {
                    String::new()
                };
                self.script_input(&k, &text);
            }
        }
        self.mods = old;
    }

    /// Tecla para o painel das ferramentas (se em foco) ou para a página.
    fn script_input(&mut self, key: &str, text: &str) {
        let mods = self.page_mods();
        let ev = InputEvent::KeyDown {
            key: key.to_string(),
            code: String::new(),
            text: text.to_string(),
            mods,
            repeat: false,
        };
        if !self.devtools_type(ev.clone()) {
            self.send_input(ev, true);
        }
    }

    /// Depois de um quadro: grava a foto pedida.
    pub(super) fn script_after_render(&mut self) {
        let Some(path) = self.script.as_mut().and_then(|s| s.shot.take()) else {
            return;
        };
        let (w, h) = self.frame_size;
        match rush_image::encode_png(&self.frame, w, h) {
            Ok(png) => {
                let _ = std::fs::write(path, png);
            }
            Err(e) => eprintln!("rush: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_parsed() {
        let s = parse("wait 10; move 1 2.5\nkey Ctrl+Shift+S; # nota\n type a b; shot x.png;quit").unwrap();
        assert_eq!(s.len(), 6);
        assert_eq!(s[1], Step::Move(1.0, 2.5));
        assert_eq!(s[3], Step::Type("a b".into()));
        assert_eq!(parse("click 3 4").unwrap().len(), 4);
        assert!(parse("voar 3").is_none());
        assert!(parse("move 3").is_none());
    }
}
