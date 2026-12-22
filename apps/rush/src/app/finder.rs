//! Menu principal (os três pontos no rodapé da barra lateral, `Alt+F`) e a
//! busca de abas (`Ctrl+Shift+A`): uma caixa no meio da janela que acha
//! pelo título ou endereço, em todas as janelas.

use rush_core::display_host;

use super::panels::{panel_bg, Field, FieldKey, MenuAction, MenuItem};
use super::*;
use crate::omnibox::{fold, OpenTab};

const FIELD_H: f32 = 34.0;
const ROW: f32 = 42.0;
/// Linhas visíveis de uma vez.
const ROWS: usize = 8;

/// A busca de abas aberta.
pub(super) struct Finder {
    pub field: Field,
    sel: usize,
    /// Primeira linha à mostra.
    top: usize,
}

impl Finder {
    pub fn insert(&mut self, s: &str) {
        self.field.text.insert_str(self.field.cursor, s);
        self.field.cursor += s.len();
        (self.sel, self.top) = (0, 0);
    }
}

impl App {
    // ============================================================ menu

    /// `at`: canto do botão; sem ele (atalho), embaixo do canto do cartão.
    pub(super) fn open_main_menu(&mut self, at: Option<(f32, f32)>) {
        use crate::shortcuts::Action as A;
        let act = |a: A, label: &str| MenuItem {
            label: label.to_string(),
            action: Some(MenuAction::Act(a)),
        };
        let sep = || MenuItem {
            label: String::new(),
            action: None,
        };
        let url = (!self.tabs.is_empty()).then(|| self.tabs.active().url().to_string());
        let zoom = (self.active_zoom() * 100.0).round() as u32;
        let mut items = vec![
            act(A::NewTab, "Nova aba"),
            act(A::NewWindow, "Nova janela"),
            act(A::NewPrivateWindow, "Nova janela privada"),
            sep(),
            act(A::SearchTabs, "Buscar abas…"),
            act(A::ReopenTab, "Reabrir aba fechada"),
            sep(),
            act(A::Bookmarks, "Favoritos"),
            act(A::History, "Histórico"),
            act(A::Downloads, "Downloads"),
            sep(),
            act(A::Find, "Localizar na página…"),
            act(A::Print, "Imprimir…"),
            act(A::ZoomIn, "Aumentar o zoom"),
            act(A::ZoomOut, "Diminuir o zoom"),
        ];
        if zoom != 100 {
            items.push(act(A::ZoomReset, &format!("Zoom normal ({zoom}%)")));
        }
        items.push(act(A::Fullscreen, "Tela cheia"));
        if self.can_shot() {
            items.push(act(A::Screenshot, "Capturar tela"));
        }
        items.push(sep());
        if url.is_some_and(|u| crate::view_source::available(&u)) {
            items.push(act(A::ViewSource, "Ver código-fonte"));
        }
        items.push(act(A::Devtools, "Ferramentas de desenvolvedor"));
        items.push(act(A::Passwords, "Senhas e endereços"));
        items.push(act(A::ClearData, "Limpar dados de navegação…"));
        items.push(act(A::Settings, "Configurações"));
        items.push(sep());
        items.push(MenuItem {
            label: "Sair do Rush".into(),
            action: Some(MenuAction::Quit),
        });
        let (x, y) = at.unwrap_or_else(|| {
            let c = self.geom().card;
            (c.x + 8.0, c.y + 8.0)
        });
        self.open_menu(x, y, items);
    }

    /// Mostra o código da página da aba ativa numa aba ao lado.
    pub(super) fn open_view_source(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let url = self.tabs.active().url().to_string();
        if crate::view_source::available(&url) {
            self.new_tab(&format!("{}{url}", crate::view_source::SCHEME), false);
        }
    }

    // ============================================================ busca

    pub(super) fn toggle_tab_search(&mut self) {
        let open = self.x.finder.is_some();
        self.close_panels();
        if self.url_focus {
            self.blur_url();
        }
        self.ctx_menu = None;
        if !open {
            self.x.finder = Some(Finder {
                field: Field::new(""),
                sel: 0,
                top: 0,
            });
        }
        self.redraw();
    }

    /// As abas que combinam, das usadas há menos tempo nesta janela para as
    /// das outras.
    fn finder_hits(&self) -> Vec<OpenTab> {
        let Some(f) = &self.x.finder else {
            return Vec::new();
        };
        let q = fold(&f.field.text);
        let words: Vec<&str> = q.split_whitespace().collect();
        let mut mine: Vec<(u64, OpenTab)> = self
            .tabs
            .iter()
            .map(|t| {
                let used = t.content.as_ref().map_or(0, |c| c.last_active);
                (used, OpenTab::of(t))
            })
            .collect();
        mine.sort_by_key(|(used, _)| std::cmp::Reverse(*used));
        let me = self.window_id();
        let list = self.shared.list.borrow();
        let others = list
            .iter()
            .filter(|w| Some(w.id) != me)
            .flat_map(|w| w.tabs.iter().cloned());
        mine.into_iter()
            .map(|(_, t)| t)
            .chain(others)
            .filter(|t| {
                let text = fold(&format!("{} {}", t.title, t.url));
                words.iter().all(|w| text.contains(w))
            })
            .collect()
    }

    fn finder_rect(&self, hits: usize) -> Rect {
        let (lw, lh) = self.logical_size();
        let w = 560.0f32.min(lw - 24.0);
        let rows = hits.clamp(1, ROWS) as f32;
        let h = 12.0 + FIELD_H + 8.0 + rows * ROW + 6.0;
        let y = (lh * 0.16).min(lh - h - 8.0).max(8.0);
        Rect::new((lw - w) / 2.0, y, w, h)
    }

    fn finder_row_at(&self, x: f32, y: f32) -> (bool, Option<usize>) {
        let n = self.finder_hits().len();
        let r = self.finder_rect(n);
        if !r.contains(x, y) {
            return (false, None);
        }
        let k = (y - (r.y + 12.0 + FIELD_H + 8.0)) / ROW;
        let top = self.x.finder.as_ref().map_or(0, |f| f.top);
        let i = (k >= 0.0).then_some(k as usize).filter(|k| *k < ROWS);
        (true, i.map(|k| k + top).filter(|i| *i < n))
    }

    /// `true` se o ponteiro está na caixa.
    pub(super) fn finder_move(&mut self, x: f32, y: f32) -> bool {
        if self.x.finder.is_none() {
            return false;
        }
        let (over, row) = self.finder_row_at(x, y);
        if let (Some(i), Some(f)) = (row, self.x.finder.as_mut()) {
            if f.sel != i {
                f.sel = i;
                self.redraw();
            }
        }
        over
    }

    pub(super) fn finder_click(&mut self, button: MouseButton) -> bool {
        if self.x.finder.is_none() {
            return false;
        }
        let (x, y) = self.mouse;
        let (over, row) = self.finder_row_at(x, y);
        if !over {
            self.x.finder = None;
            self.redraw();
            // O clique que fecha não chega à página.
            return true;
        }
        let Some(t) = row.and_then(|i| self.finder_hits().into_iter().nth(i)) else {
            return true;
        };
        match button {
            MouseButton::Left => {
                self.x.finder = None;
                self.redraw();
                self.go_to_tab(t.id);
            }
            // O botão do meio fecha a aba (as desta janela).
            MouseButton::Middle => {
                if let Some(i) = self.tabs.index_of(t.id) {
                    self.close_tab(i);
                }
            }
            _ => {}
        }
        true
    }

    pub(super) fn finder_wheel(&mut self, dy: f32) -> bool {
        if self.x.finder.is_none() {
            return false;
        }
        self.finder_step(if dy > 0.0 { 1 } else { -1 }, false);
        true
    }

    fn finder_step(&mut self, by: isize, wrap: bool) {
        let n = self.finder_hits().len();
        let Some(f) = self.x.finder.as_mut().filter(|_| n > 0) else {
            return;
        };
        let to = f.sel as isize + by;
        f.sel = if wrap {
            to.rem_euclid(n as isize) as usize
        } else {
            to.clamp(0, n as isize - 1) as usize
        };
        f.top = f.top.clamp((f.sel + 1).saturating_sub(ROWS), f.sel);
        self.redraw();
    }

    pub(super) fn finder_key(&mut self, ev: &KeyEvent) -> bool {
        let ctrl = self.mods.control_key() || self.mods.super_key();
        let Some(f) = self.x.finder.as_mut() else {
            return false;
        };
        match f.field.key(ev, ctrl) {
            FieldKey::Escape => self.x.finder = None,
            FieldKey::Enter => {
                let i = f.sel;
                let pick = self.finder_hits().into_iter().nth(i);
                self.x.finder = None;
                if let Some(t) = pick {
                    self.go_to_tab(t.id);
                }
            }
            FieldKey::Changed => (f.sel, f.top) = (0, 0),
            FieldKey::Moved => {}
            FieldKey::Ignored => match &ev.logical_key {
                Key::Named(NamedKey::ArrowDown) => self.finder_step(1, true),
                Key::Named(NamedKey::ArrowUp) => self.finder_step(-1, true),
                Key::Named(NamedKey::PageDown) => self.finder_step(ROWS as isize, false),
                Key::Named(NamedKey::PageUp) => self.finder_step(-(ROWS as isize), false),
                Key::Named(NamedKey::Tab) => {
                    let back = self.mods.shift_key();
                    self.finder_step(if back { -1 } else { 1 }, true);
                }
                // O próprio atalho fecha; os outros seguem.
                _ => return false,
            },
        }
        self.redraw();
        true
    }

    pub(super) fn paint_finder(&self, p: &mut Painter) {
        let Some(f) = &self.x.finder else { return };
        let th = self.cfg.theme;
        let hits = self.finder_hits();
        let r = self.finder_rect(hits.len());
        panel_bg(p, r, 14.0);
        let field = Rect::new(r.x + 12.0, r.y + 12.0, r.w - 24.0, FIELD_H);
        f.field.paint(p, field, true, "Buscar nas abas abertas");
        let (tf, uf) = (FontSpec::new(13.0), FontSpec::new(11.0));
        let y0 = field.bottom() + 8.0;
        if hits.is_empty() {
            let row = Rect::new(field.x, y0, field.w, ROW);
            p.text_in(row, row.x + 10.0, "Nenhuma aba combina", tf, th.dim);
            return;
        }
        let active = (!self.tabs.is_empty()).then(|| self.tabs.active().id);
        for (k, t) in hits.iter().skip(f.top).take(ROWS).enumerate() {
            let row = Rect::new(r.x + 6.0, y0 + k as f32 * ROW, r.w - 12.0, ROW - 2.0);
            if f.sel == f.top + k {
                p.rrect(row, 8.0, th.active);
            }
            let internal = t.url.starts_with("about:");
            let host = if internal {
                "rush"
            } else {
                display_host(&t.url)
            };
            ui::site_badge(p, row.x + 10.0, row.y + row.h / 2.0, host);
            let x = row.x + 38.0;
            let mut right = row.right() - 12.0;
            let note = if active == Some(t.id) {
                "Aba atual"
            } else if self.tabs.index_of(t.id).is_none() {
                "Outra janela"
            } else {
                ""
            };
            if !note.is_empty() {
                let w = p.measure(note, uf);
                p.text_in(row, right - w, note, uf, th.dim);
                right -= w + 12.0;
            }
            let title = if t.title.is_empty() { host } else { &t.title };
            let title = p.ellipsize(title, tf, right - x);
            p.text(x, row.y + 17.0, &title, tf, th.text);
            let sub = if internal { "Página do Rush" } else { &t.url };
            let sub = p.ellipsize(sub, uf, right - x);
            p.text(x, row.y + 33.0, &sub, uf, th.dim);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn search_ignores_accents_and_case() {
        assert_eq!(super::fold("Ação É Ñ"), "acao e n");
    }
}
