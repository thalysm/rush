//! Barra de endereço na janela: sugestões, texto completado no campo, site
//! em destaque e o texto provisório do IME. As regras ficam em
//! [`crate::omnibox`].

use std::time::Instant;

use rush_core::TabId;
use rush_gfx::{FontSpec, Rect};

use super::{windows, App};
use crate::icons::{self, Icon};
use crate::omnibox::{self, HostName, OpenTab, Source, Suggestion};
use crate::ui::Painter;

const ROW: f32 = 38.0;

/// O que a barra sugere agora.
#[derive(Default)]
pub(super) struct Omni {
    pub items: Vec<Suggestion>,
    /// Linha escolhida com as setas ou o mouse; sem ela vale o Enter normal.
    pub sel: Option<usize>,
    /// Endereço inteiro do que foi completado no campo. O pedaço completado
    /// é a seleção, do cursor até o fim.
    pub inline: Option<String>,
    /// O ponteiro está no × da linha escolhida.
    over_x: bool,
}

impl Omni {
    pub fn clear(&mut self) {
        *self = Omni::default();
    }
}

impl App {
    /// Refaz as sugestões. `typing`: a pessoa acrescentou texto (apagar não
    /// completa de novo o que ela acabou de tirar).
    pub(super) fn update_autocomplete(&mut self, typing: bool) {
        self.omni.clear();
        if !self.url_focus || !self.ime.preedit.is_empty() {
            return;
        }
        let typed = self.url_text.trim().to_string();
        if typed.is_empty() {
            return;
        }
        let marks: Vec<(String, String)> = crate::bookmarks::lock()
            .search(&typed)
            .into_iter()
            .take(8)
            .map(|b| (b.url, b.title))
            .collect();
        let past: Vec<(String, String)> = crate::history::lock()
            .suggest(&typed, 8)
            .into_iter()
            .map(|v| (v.url, v.title))
            .collect();
        let at_end = self.url_cursor == self.url_text.len() && self.url_sel_range().is_none();
        if typing && at_end && typed == self.url_text {
            let known: Vec<String> = past.iter().chain(&marks).map(|(u, _)| u.clone()).collect();
            if let Some((rest, full)) = omnibox::complete(&typed, &known) {
                self.url_text.push_str(&rest);
                self.url_anchor = self.url_text.len();
                self.omni.inline = Some(full);
            }
        }
        let target = match &self.omni.inline {
            Some(u) => u.clone(),
            None => self.resolve_typed(&typed),
        };
        let is_search = self.omni.inline.is_none() && self.is_search(&typed);
        let mine = (!self.tabs.is_empty()).then(|| self.tabs.active().id);
        let tabs: Vec<OpenTab> = self
            .shared
            .list
            .borrow()
            .iter()
            .flat_map(|w| w.tabs.iter())
            .filter(|t| Some(t.id) != mine)
            .cloned()
            .collect();
        self.omni.items = omnibox::suggest(
            &typed,
            &target,
            is_search,
            &self.cfg.s.search_name(),
            &tabs,
            &marks,
            &past,
        );
    }

    /// O texto vira busca (e não endereço)?
    pub(super) fn is_search(&self, text: &str) -> bool {
        let t = text.trim();
        !t.is_empty() && self.resolve_typed(t) == self.cfg.s.search_url(t)
    }

    /// Sai da barra e faz o que a linha escolhida (ou o Enter) manda;
    /// `new_tab` deixa a página atual onde está.
    pub(super) fn url_go(&mut self, sel: Option<usize>, new_tab: bool) {
        let pick = sel.and_then(|i| self.omni.items.get(i)).cloned();
        let typed = match self.omni.inline.take() {
            Some(full) => full,
            None => self.resolve_typed(&self.url_text),
        };
        self.url_focus = false;
        self.url_drag = false;
        self.omni.clear();
        match pick {
            Some(Suggestion {
                source: Source::Tab(id),
                ..
            }) => {
                self.sync_url_text();
                self.redraw();
                self.go_to_tab(id);
            }
            other => {
                let url = other.map_or(typed, |s| s.url);
                if new_tab {
                    self.sync_url_text();
                    self.new_tab(&url, false);
                } else {
                    self.navigate(url);
                }
            }
        }
    }

    /// Mostra uma aba aberta, desta janela ou de outra.
    pub(super) fn go_to_tab(&mut self, id: TabId) {
        match self.tabs.index_of(id) {
            Some(i) => {
                self.tabs.activate(i);
                self.after_switch();
            }
            None => self.shared.ask(windows::Request::ShowTab(id)),
        }
    }

    pub(super) fn omni_move(&mut self, down: bool) {
        let n = self.omni.items.len();
        if n == 0 {
            return;
        }
        let i = self.omni.sel.unwrap_or(0);
        self.omni.sel = Some(if down { (i + 1) % n } else { (i + n - 1) % n });
    }

    /// Tira do histórico a linha `i` (só as que vieram dele).
    pub(super) fn omni_forget(&mut self, i: usize) -> bool {
        let Some(s) = self.omni.items.get(i) else {
            return false;
        };
        if s.source != Source::History {
            return false;
        }
        crate::history::lock().remove_url(&s.url);
        crate::notify::send(crate::notify::Notice::History);
        self.update_autocomplete(false);
        let n = self.omni.items.len();
        self.omni.sel = (n > 0).then(|| i.min(n - 1));
        self.redraw();
        true
    }

    /// O × que esquece a linha `i`, na lista em `r`.
    fn omni_x(&self, i: usize, r: Rect) -> Option<Rect> {
        let mine = self.omni.items.get(i)?.source == Source::History;
        let y = r.y + 4.0 + i as f32 * ROW + (ROW - 2.0) / 2.0 - 11.0;
        mine.then(|| Rect::new(r.right() - 34.0, y, 22.0, 22.0))
    }

    /// O ponteiro anda sobre a lista em `r`.
    pub(super) fn omni_hover(&mut self, x: f32, y: f32, r: Rect) {
        let sel = self.omni_row_at(y, r);
        let over_x = sel
            .and_then(|i| self.omni_x(i, r))
            .is_some_and(|b| b.contains(x, y));
        if (sel, over_x) != (self.omni.sel, self.omni.over_x) {
            (self.omni.sel, self.omni.over_x) = (sel, over_x);
            self.redraw();
        }
    }

    /// Clique em (`x`, `y`) sobre a lista em `r`.
    pub(super) fn omni_click(&mut self, x: f32, y: f32, r: Rect) {
        let Some(i) = self.omni_row_at(y, r) else {
            return;
        };
        if self.omni_x(i, r).is_some_and(|b| b.contains(x, y)) {
            self.omni_forget(i);
        } else {
            self.url_go(Some(i), self.mods.control_key());
        }
    }

    pub(super) fn omni_row_at(&self, y: f32, r: Rect) -> Option<usize> {
        let i = ((y - (r.y + 4.0)) / ROW).max(0.0) as usize;
        (i < self.omni.items.len()).then_some(i)
    }

    pub(super) fn autocomplete_rect(&self) -> Option<Rect> {
        if !self.url_focus || self.omni.items.is_empty() {
            return None;
        }
        let g = self.geom();
        let (lw, _) = self.logical_size();
        let h = self.omni.items.len() as f32 * ROW + 8.0;
        let w = g.url.w.max(440.0).min(lw - 16.0);
        Some(self.fit_panel(Rect::new(g.url.x, g.url.bottom() + 4.0, w, h)))
    }

    pub(super) fn paint_omnibox(&self, p: &mut Painter) {
        let Some(r) = self.autocomplete_rect() else {
            return;
        };
        let th = self.cfg.theme;
        let now = Instant::now();
        p.rrect(
            Rect::new(r.x - 1.0, r.y - 1.0, r.w + 2.0, r.h + 2.0),
            11.0,
            th.outline,
        );
        p.rrect(r, 10.0, th.popup);
        let (tf, uf) = (FontSpec::new(12.5), FontSpec::new(11.0));
        for (i, s) in self.omni.items.iter().enumerate() {
            let row = Rect::new(r.x + 4.0, r.y + 4.0 + i as f32 * ROW, r.w - 8.0, ROW - 2.0);
            let on = self.omni.sel.unwrap_or(0) == i;
            if on {
                p.rrect(row, 7.0, th.active);
            }
            let icon = match s.source {
                Source::Search => Icon::Search,
                Source::Typed => Icon::Globe,
                Source::Tab(_) => Icon::NewWindow,
                Source::Bookmark => Icon::Star,
                Source::History => Icon::History,
            };
            icons::draw(
                p,
                icon,
                Rect::new(row.x + 9.0, row.y + row.h / 2.0 - 8.0, 16.0, 16.0),
                if on { th.text } else { th.dim },
                &icons::IconState::IDLE,
                now,
            );
            let x = row.x + 34.0;
            let mut right = row.right() - 10.0;
            if matches!(s.source, Source::Tab(_)) {
                let label = "Ir para a aba";
                let w = p.measure(label, uf) + 16.0;
                let chip = Rect::new(right - w, row.y + row.h / 2.0 - 10.0, w, 20.0);
                p.rrect(chip, 10.0, th.accent.with_alpha(46));
                p.text_in(chip, chip.x + 8.0, label, uf, th.text);
                right = chip.x - 8.0;
            }
            if let Some(b) = self.omni_x(i, r).filter(|_| on) {
                let over = self.omni.over_x;
                if over {
                    p.rrect(b, 6.0, th.hover);
                }
                let c = if over { th.text } else { th.dim };
                let at = Rect::new(b.x + 4.0, b.y + 4.0, 14.0, 14.0);
                icons::draw(p, Icon::Close, at, c, &icons::IconState::IDLE, now);
                right = b.x - 6.0;
            }
            let url = self.readable(&s.url);
            // Um endereço digitado é uma linha só, sem título.
            let single = matches!(s.source, Source::Search | Source::Typed);
            let no_title = s.title.is_empty() || s.source == Source::Typed;
            let title = if no_title { &url } else { &s.title };
            let title = p.ellipsize(title, tf, right - x);
            if single {
                p.text_in(row, x, &title, tf, th.text);
                continue;
            }
            p.text(x, row.y + 15.0, &title, tf, th.text);
            let u = p.ellipsize(&url, uf, right - x);
            p.text(x, row.y + 30.0, &u, uf, th.dim);
        }
    }

    /// O texto do campo em edição: o site em destaque e o que o IME está
    /// compondo, sublinhado no lugar do cursor.
    pub(super) fn paint_url_text(&self, p: &mut Painter, url: Rect, x: f32, f: FontSpec) {
        let th = self.cfg.theme;
        let t = &self.url_text;
        if !self.ime.preedit.is_empty() {
            let (a, b) = t.split_at(self.url_cursor);
            let mut at = x;
            for (s, under) in [(a, false), (self.ime.preedit.as_str(), true), (b, false)] {
                p.text_in(url, at, s, f, th.text);
                let w = p.measure(s, f);
                if under {
                    p.rect(Rect::new(at, url.y + url.h / 2.0 + 8.0, w, 1.2), th.accent);
                }
                at += w;
            }
            return;
        }
        // Só com o endereço de verdade no campo: o que está sendo digitado
        // fica todo na cor normal.
        let whole = !self.tabs.is_empty() && self.tabs.active().url() == t;
        match omnibox::domain_range(t).filter(|_| whole) {
            Some(r) => {
                let mut at = x;
                for (s, c) in [
                    (&t[..r.start], th.dim),
                    (&t[r.clone()], th.text),
                    (&t[r.end..], th.dim),
                ] {
                    p.text_in(url, at, s, f, c);
                    at += p.measure(s, f);
                }
            }
            None => p.text_in(url, x, t, f, th.text),
        }
    }

    /// O nome do site da aba, para mostrar (guardado: só muda com ele).
    pub(super) fn host_name(&self, url: &str) -> HostName {
        let host = rush_core::display_host(url);
        if host.is_ascii() && !host.to_ascii_lowercase().contains("xn--") {
            return HostName {
                shown: host.to_string(),
                suspect: None,
            };
        }
        if let Some((h, n)) = &*self.host_name_cache.borrow() {
            if h == host {
                return n.clone();
            }
        }
        // O "visitado" exclui o próprio site ([`omnibox::host_name`]).
        let visited = crate::history::lock().hosts(4000);
        let n = omnibox::host_name(host, &visited);
        *self.host_name_cache.borrow_mut() = Some((host.to_string(), n.clone()));
        n
    }

    /// Endereço para ler: sem o esquema seguro, com acentos no lugar de
    /// `%C3%A7` e o nome do site por extenso, se ele não engana.
    fn readable(&self, url: &str) -> String {
        let u = url.strip_prefix("https://").unwrap_or(url);
        let u = rush_core::percent_decode(u);
        let host = rush_core::display_host(url);
        if host.contains("xn--") {
            return u.replacen(host, &self.host_name(url).shown, 1);
        }
        u
    }

    /// A aba abriu um site cujo nome imita outro: avisa uma vez por visita.
    pub(super) fn warn_lookalike(&mut self, id: TabId, url: &str) {
        if !url.starts_with("http") {
            return;
        }
        if let Some(s) = self.host_name(url).suspect {
            self.push_toast("Confira o endereço".into(), s.explain(), Some(id), true);
        }
    }
}
