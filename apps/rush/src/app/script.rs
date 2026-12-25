//! Depuração: `RUSH_UI_SCRIPT=<arquivo>` conduz a interface de verdade, por
//! dentro, para conferir janelas, menus e arrastos sem tomar o mouse e o
//! teclado de quem usa a máquina. Vai com `RUSH_WINDOW_SHOT`.
//!
//! Uma ação por linha; `N` é a ordem da janela (1 é a mais antiga aberta):
//!
//! ```text
//! sleep 800            espera (ms)
//! N move X Y           ponteiro (px lógicos da janela)
//! N click X Y [mods]   clique (mods: ctrl, shift, alt)
//! N rclick X Y         botão direito;  N mclick X Y: do meio
//! N bclick X Y         lateral de voltar;  N fclick X Y: de avançar
//! N drag X Y X2 Y2     arrasta com o botão esquerdo
//! N wheel DY [DX] [mods]  roda do mouse (dentes)
//! N action NOME        ação de atalho (`new_window`; ver `shortcuts.rs`)
//! N vk CÓDIGO          tecla por código virtual do Windows (13: Enter)
//! N over X Y [arq:C:\\x.png]  algo arrastado de fora passa por ali
//! N drop X Y ENDEREÇO  solta um link, ou um arquivo (`arq:C:\\x.html`)
//! N down X Y           aperta o botão esquerdo e segura;  N up X Y: solta
//! N key COMBINAÇÃO     tecla ou atalho (`Ctrl+Shift+S`; `Insert` vale Esc)
//! N type TEXTO         digita tecla por tecla na página ou no painel F12
//! N size L A           tamanho da janela (px lógicos)
//! N text TEXTO         digita no campo em foco (barra ou página)
//! N shot ARQUIVO       grava o quadro da janela
//! pip move|click X Y   ponteiro na janela de picture-in-picture
//! pip size L A         tamanho dela;  pip shot ARQUIVO: grava o quadro
//! dump                 janelas e abas, no stderr
//! quit                 fecha o Rush
//! ```

use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{
    DeviceId, ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent,
};
use winit::event_loop::EventLoopProxy;
use winit::keyboard::{Key, ModifiersState, NamedKey, SmolStr};

use rush_ipc::InputEvent;

use super::{key_name, window_hwnd, App, UserEvent};
use crate::shortcuts::Chord;

/// Tecla do winit de uma combinação (`Enter`, setas, letras).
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
        "F6" => NamedKey::F6,
        "F8" => NamedKey::F8,
        "F10" => NamedKey::F10,
        "F11" => NamedKey::F11,
        "F12" => NamedKey::F12,
        // `Chord` não tem `Escape` (nunca é atalho): o roteiro usa `Insert`.
        "Insert" => NamedKey::Escape,
        k => return Key::Character(SmolStr::new(k.to_lowercase())),
    })
}

/// Há um roteiro? Com ele a janela desenha mesmo coberta por outras.
pub(super) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSH_UI_SCRIPT").is_some())
}

/// Lê o roteiro numa thread, uma linha de cada vez.
pub(super) fn start(proxy: EventLoopProxy<UserEvent>) {
    let Some(path) = std::env::var_os("RUSH_UI_SCRIPT") else {
        return;
    };
    std::thread::spawn(move || {
        let Ok(text) = std::fs::read_to_string(&path) else {
            eprintln!("rush: roteiro ilegível: {}", path.to_string_lossy());
            return;
        };
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(ms) = line.strip_prefix("sleep ") {
                let ms = ms.trim().parse().unwrap_or(0);
                std::thread::sleep(std::time::Duration::from_millis(ms));
                continue;
            }
            if proxy
                .send_event(UserEvent::Script(line.to_string()))
                .is_err()
            {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    });
}

impl App {
    fn script_event(&mut self, e: WindowEvent) {
        self.on_window_event(e);
    }

    fn script_move(&mut self, x: f32, y: f32) {
        let s = self.scale;
        self.script_event(WindowEvent::CursorMoved {
            device_id: DeviceId::dummy(),
            position: PhysicalPosition::new(f64::from(x * s), f64::from(y * s)),
        });
    }

    fn script_button(&mut self, button: MouseButton, down: bool) {
        self.script_event(WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            state: if down {
                ElementState::Pressed
            } else {
                ElementState::Released
            },
            button,
        });
    }

    /// Uma ação do roteiro nesta janela.
    pub(super) fn script(&mut self, op: &str, rest: &str) {
        let words: Vec<&str> = rest.split_whitespace().collect();
        let n = |i: usize| {
            words
                .get(i)
                .and_then(|w| w.parse::<f32>().ok())
                .unwrap_or(0.0)
        };
        let held = || {
            words.iter().fold(ModifiersState::empty(), |m, w| match *w {
                "ctrl" => m | ModifiersState::CONTROL,
                "shift" => m | ModifiersState::SHIFT,
                "alt" => m | ModifiersState::ALT,
                _ => m,
            })
        };
        match op {
            "move" => self.script_move(n(0), n(1)),
            "click" | "rclick" | "mclick" | "bclick" | "fclick" => {
                let b = match op {
                    "click" => MouseButton::Left,
                    "rclick" => MouseButton::Right,
                    "bclick" => MouseButton::Back,
                    "fclick" => MouseButton::Forward,
                    _ => MouseButton::Middle,
                };
                self.script_move(n(0), n(1));
                let old = std::mem::replace(&mut self.mods, held());
                self.script_button(b, true);
                self.script_button(b, false);
                self.mods = old;
            }
            "down" | "up" => {
                self.script_move(n(0), n(1));
                self.script_button(MouseButton::Left, op == "down");
            }
            "key" => match Chord::parse(rest.trim()) {
                Some(c) => self.script_key(&c),
                None => eprintln!("roteiro: tecla desconhecida: {rest}"),
            },
            "type" => {
                for ch in rest.chars() {
                    self.script_input(&ch.to_string(), &ch.to_string());
                }
            }
            "size" => {
                if let Some(w) = &self.win {
                    w.window.set_maximized(false);
                    let _ = w.window.request_inner_size(LogicalSize::new(n(0), n(1)));
                }
            }
            "drag" => {
                let (a, b) = ((n(0), n(1)), (n(2), n(3)));
                self.script_move(a.0, a.1);
                self.script_button(MouseButton::Left, true);
                for i in 1..=8 {
                    let t = i as f32 / 8.0;
                    self.script_move(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                }
                if words.get(4) != Some(&"hold") {
                    self.script_button(MouseButton::Left, false);
                }
            }
            "wheel" => {
                let old = std::mem::replace(&mut self.mods, held());
                self.script_event(WindowEvent::MouseWheel {
                    device_id: DeviceId::dummy(),
                    delta: MouseScrollDelta::LineDelta(-n(1), -n(0)),
                    phase: TouchPhase::Moved,
                });
                self.mods = old;
            }
            "action" => match crate::shortcuts::Action::from_key(rest.trim()) {
                Some(a) => self.run_action(a),
                None => eprintln!("roteiro: ação desconhecida: {rest}"),
            },
            "vk" => {
                if let Some(h) = self.win.as_ref().and_then(|w| window_hwnd(&w.window)) {
                    rush_sys::post_key(h, n(0) as u16);
                }
            }
            "text" => self.script_text(rest),
            "over" | "drop" => {
                let Some(o) = self
                    .win
                    .as_ref()
                    .and_then(|w| w.window.inner_position().ok())
                else {
                    return;
                };
                let (x, y) = (
                    o.x + (n(0) * self.scale) as i32,
                    o.y + (n(1) * self.scale) as i32,
                );
                // `over x y [arq:caminho…]` começa um arrasto de fora;
                // `drop x y arq:caminho…` ou `drop x y endereço` solta.
                let paths: Vec<std::path::PathBuf> = words
                    .iter()
                    .skip(2)
                    .filter_map(|w| Some(w.strip_prefix("arq:")?.into()))
                    .collect();
                let keys = rush_sys::DropKeys::default();
                if op == "over" {
                    if words.len() > 2 {
                        let ext = |p: &std::path::PathBuf| {
                            let e = p.extension().unwrap_or_default();
                            e.to_string_lossy().into_owned()
                        };
                        self.on_drop_event(rush_sys::DropEvent::Enter(match paths.is_empty() {
                            true => rush_sys::Offer::Url,
                            false => rush_sys::Offer::Files(paths.iter().map(ext).collect()),
                        }));
                    }
                    return self.on_drop_event(rush_sys::DropEvent::Over(x, y, keys));
                }
                self.on_drop_event(match words.get(2) {
                    None => rush_sys::DropEvent::Leave,
                    Some(u) => {
                        let what = match paths.is_empty() {
                            false => rush_sys::Dropped::Files(paths),
                            true => rush_sys::Dropped::Url((*u).into()),
                        };
                        rush_sys::DropEvent::Drop(x, y, keys, what)
                    }
                });
            }
            "shot" => {
                let (w, h) = self.frame_size;
                let png = crate::headless::encode_png(&self.frame, w, h);
                if let Err(e) = std::fs::write(rest.trim(), png) {
                    eprintln!("roteiro: {e}");
                }
            }
            _ => eprintln!("roteiro: operação desconhecida: {op}"),
        }
    }

    fn script_key(&mut self, c: &Chord) {
        let mut m = ModifiersState::empty();
        m.set(ModifiersState::CONTROL, c.ctrl);
        m.set(ModifiersState::SHIFT, c.shift);
        m.set(ModifiersState::ALT, c.alt);
        let old = std::mem::replace(&mut self.mods, m);
        let key = key_of(c);
        if self.page_dragging() {
            if let Some(k) = key_name(&key) {
                self.drag_key_named(k, true);
            }
            self.mods = old;
            return;
        }
        // O menu aberto fica com o teclado, como em `x_key`.
        let menu = self.x.menu.is_some();
        if menu && key == Key::Named(NamedKey::Escape) {
            self.x.menu = None;
            self.redraw();
        }
        let taken = (menu && (self.x.menu.is_none() || self.menu_key(&key)))
            || (self.find.typing() && self.find_press(&key, None));
        if !taken && !self.picker_key(&key) && !self.fill_key(&key) && !self.shot_key(&key) {
            let action = self.cfg.keymap.lookup(c);
            if let Some(a) = action.filter(|a| !self.offer_shortcut(*a)) {
                self.run_action(a);
            } else if self.ring_key(&key) {
            } else if self.url_focus {
                let text = key.to_text().filter(|_| !c.ctrl);
                self.url_press(&key, text);
                self.redraw();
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
        let ev = InputEvent::KeyDown {
            key: key.to_string(),
            code: String::new(),
            text: text.to_string(),
            mods: self.page_mods(),
            repeat: false,
        };
        if !self.devtools_type(ev.clone()) {
            self.send_input(ev, true);
        }
    }

    pub(super) fn script_dump(&self, i: usize) {
        eprintln!(
            "janela {i}: popup={} compacta={} {:?}",
            self.popup, self.compact, self.bounds
        );
        if self.url_focus {
            self.dump_omnibox();
        }
        for (k, t) in self.tabs.iter().enumerate() {
            let mark = if k == self.tabs.active_index() {
                '*'
            } else {
                ' '
            };
            let c = t.content.as_ref();
            eprintln!(
                "  {mark} aba {} fixada={} processo={:?} {} «{}»",
                t.id.0,
                t.pinned,
                c.and_then(|c| c.host.as_ref()).and_then(|h| h.pid()),
                t.url(),
                t.title
            );
        }
    }
}
