//! Texto que não vem tecla a tecla: o método de entrada do sistema (IME —
//! japonês, chinês, emoji pelo `Win+.`) e acentos montados por ele.
//!
//! Vai para o campo que está com o foco: barra de endereço, busca na
//! página, campos dos painéis ou a página. Enquanto a pessoa compõe
//! ([`App::ime_preedit`]), o texto provisório aparece na barra sublinhado;
//! na página, a janela de composição do sistema fica junto do cursor.

use rush_ipc::InputEvent;

use super::App;

impl App {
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
            self.note_activation();
            self.send_input(InputEvent::TextInput(clean), true);
        }
    }

    /// Insere na barra de endereço, no lugar da seleção.
    pub(super) fn url_insert(&mut self, text: &str) {
        self.url_delete_selection();
        self.url_text.insert_str(self.url_cursor, text);
        self.url_cursor += text.len();
        self.url_anchor = self.url_cursor;
        self.update_autocomplete();
    }

    pub(super) fn script_text(&mut self, text: &str) {
        self.commit_text(text);
    }
}
