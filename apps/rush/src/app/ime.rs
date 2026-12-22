//! Texto que não vem tecla a tecla: o método de entrada do sistema (IME —
//! japonês, chinês, coreano, emoji pelo `Win+.`).
//!
//! Vai para o campo que está com o foco: barra de endereço, busca na
//! página, campos dos painéis ou a página. Enquanto a pessoa compõe, o texto
//! provisório ([`ImeState::preedit`]) aparece sublinhado na barra; na página
//! ele entra no próprio campo ([`InputEvent::Compose`]), com os eventos de
//! composição. Acentos de tecla morta (`´` + `e`) já chegam montados na
//! tecla seguinte.

use rush_gfx::{Rect, TextMeasurer};
use rush_ipc::InputEvent;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::event::Ime;

use super::App;

#[derive(Default)]
pub(super) struct ImeState {
    /// O que está sendo composto num campo da interface.
    pub preedit: String,
    /// A página tem um texto provisório.
    in_page: bool,
    /// Último lugar informado ao sistema (px lógicos).
    area: Option<Rect>,
}

impl App {
    /// O teclado é da interface (e não da página)?
    fn typing_in_ui(&self) -> bool {
        self.url_focus || self.find_open || self.x_has_field()
    }

    pub(super) fn on_ime(&mut self, ev: Ime) {
        match ev {
            Ime::Enabled => self.place_ime(),
            Ime::Preedit(text, _) => {
                if self.typing_in_ui() {
                    self.ime.preedit = text;
                    if self.url_focus && !self.ime.preedit.is_empty() {
                        // O provisório entra no lugar da seleção.
                        self.url_delete_selection();
                    }
                    if self.url_focus {
                        self.update_autocomplete(false);
                    }
                    self.place_ime();
                    self.redraw();
                } else if !text.is_empty() {
                    self.ime.in_page = true;
                    self.note_activation();
                    self.send_composed(InputEvent::Compose {
                        text,
                        commit: false,
                    });
                }
                // Vazio: o `Commit` ou o `Disabled` vem logo em seguida; se
                // não vier, a composição foi apagada tecla a tecla.
                else if self.ime.in_page {
                    self.send_composed(InputEvent::Compose {
                        text,
                        commit: false,
                    });
                }
            }
            Ime::Commit(text) => {
                self.ime.preedit.clear();
                self.commit_text(&text);
            }
            Ime::Disabled => self.end_compose(),
        }
    }

    /// O teclado é do painel F12 (se ele está em foco) ou da página.
    fn send_composed(&mut self, ev: InputEvent) {
        // Digitou pelo IME: a escolha agora é da pessoa.
        self.close_fill_menu();
        self.close_picker();
        if !self.devtools_type(ev.clone()) {
            self.send_input(ev, true);
        }
    }

    /// Composição abandonada (outro campo, outra aba, Esc).
    pub(super) fn end_compose(&mut self) {
        if !self.ime.preedit.is_empty() {
            self.ime.preedit.clear();
            self.redraw();
        }
        if std::mem::take(&mut self.ime.in_page) {
            self.send_composed(InputEvent::Compose {
                text: String::new(),
                commit: true,
            });
        }
    }

    /// Põe `text` no campo em foco, como se tivesse sido digitado.
    pub(super) fn commit_text(&mut self, text: &str) {
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return;
        }
        if self.x_commit_text(&clean) {
            self.redraw();
        } else if self.url_focus {
            self.url_insert(&clean);
            self.redraw();
        } else if self.find_open {
            self.find_query.insert_str(self.find_cursor, &clean);
            self.find_cursor += clean.len();
            self.send_find(true, false);
            self.redraw();
        } else {
            self.ime.in_page = false;
            self.note_activation();
            self.send_composed(InputEvent::Compose {
                text: clean,
                commit: true,
            });
        }
    }

    /// Insere na barra de endereço, no lugar da seleção.
    pub(super) fn url_insert(&mut self, text: &str) {
        self.url_delete_selection();
        self.url_text.insert_str(self.url_cursor, text);
        self.url_cursor += text.len();
        self.url_anchor = self.url_cursor;
        self.update_autocomplete(true);
    }

    /// Diz ao sistema onde está o cursor de texto da interface, para a lista
    /// de candidatos abrir ao lado.
    fn place_ime(&mut self) {
        if !self.typing_in_ui() {
            return;
        }
        let g = self.geom();
        let r = if self.url_focus {
            let f = g.m.font(13.0);
            let w = self
                .fonts
                .advance(&self.url_text[..self.url_cursor], &f)
                .min(g.url.w - 24.0);
            Rect::new(g.url.x + 12.0 + w, g.url.y, 2.0, g.url.h)
        } else {
            self.find_bar_rect().unwrap_or(g.url)
        };
        self.set_ime_area(r);
    }

    /// O campo da página em que se compõe (px CSS dela).
    pub(super) fn on_compose_area(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let (card, z) = (self.geom().card, self.active_zoom());
        self.set_ime_area(Rect::new(card.x + x * z, card.y + y * z, w * z, h * z));
    }

    fn set_ime_area(&mut self, r: Rect) {
        if self.ime.area == Some(r) {
            return;
        }
        self.ime.area = Some(r);
        if let Some(w) = &self.win {
            w.window
                .set_ime_cursor_area(LogicalPosition::new(r.x, r.y), LogicalSize::new(r.w, r.h));
        }
    }

    /// Roteiro de teste: `text p:<provisório>`, `text c:<definitivo>` ou o
    /// texto direto.
    pub(super) fn script_text(&mut self, text: &str) {
        if let Some(p) = text.strip_prefix("p:") {
            self.on_ime(Ime::Preedit(p.into(), None));
        } else if let Some(c) = text.strip_prefix("c:") {
            self.on_ime(Ime::Preedit(String::new(), None));
            self.on_ime(Ime::Commit(c.into()));
        } else {
            self.commit_text(text);
        }
    }
}
