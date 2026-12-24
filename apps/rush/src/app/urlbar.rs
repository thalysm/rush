//! Barra de endereço na janela: sugestões, texto completado no campo, site
//! em destaque e o texto provisório do IME. As regras ficam em
//! [`crate::omnibox`].

use std::time::Instant;

use rush_core::TabId;
use rush_gfx::{FontSpec, Rect, TextMeasurer};

use super::suggest::{self, Known, Typed};
use super::{windows, App};
use crate::icons::{self, Icon};
use crate::omnibox::keyword::{self, Local, Scope};
use crate::omnibox::{self, HostName, Page, Source, Suggestion};
use crate::ui::Painter;

const ROW: f32 = 38.0;
/// A pergunta "mostrar sugestões do buscador?", no pé da lista.
const OFFER: f32 = 88.0;

/// O desenho de um atalho na lista.
fn scope_icon(key: &str) -> Icon {
    match keyword::find(key, &[]) {
        Some(Scope::Local(Local::Bookmarks)) => Icon::Star,
        Some(Scope::Local(Local::History)) => Icon::History,
        Some(Scope::Local(Local::Tabs)) => Icon::NewWindow,
        _ => Icon::Search,
    }
}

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
    /// O que o buscador já sugeriu.
    remote: Vec<Page>,
    /// Pergunta no pé da lista se é para sugerir; `sel` passa por "Ativar" e
    /// "Agora não" depois das linhas.
    offer: bool,
    /// O resultado da conta acabou de ser copiado.
    copied: bool,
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
        let old = std::mem::take(&mut self.omni.remote);
        self.omni.clear();
        if !self.url_focus || !self.ime.preedit.is_empty() {
            return self.suggest_for_bar(None);
        }
        let typed = self.url_text.trim().to_string();
        let scope = self.url_ed.scope.clone();
        if typed.is_empty() {
            self.url_ed.literal = false;
            self.url_ed.pasted = false;
            if scope.is_none() {
                return self.suggest_for_bar(None);
            }
        }
        let keywords = &self.cfg.s.search.keywords;
        let split = keyword::split(&self.url_text, keywords).filter(|_| !self.url_ed.literal);
        let known = match &split {
            Some((_, q)) if scope.is_none() => Known::of(q, true),
            _ => Known::of(&typed, scope.is_some()),
        };
        let at_end = self.url_cursor == self.url_text.len() && self.url_sel_range().is_none();
        if typing && at_end && typed == self.url_text && scope.is_none() && split.is_none() {
            let all = known.past.iter().chain(&known.marks);
            let known: Vec<String> = all.map(|(u, _)| u.clone()).collect();
            if let Some((rest, full)) = omnibox::complete(&typed, &known) {
                self.url_text.push_str(&rest);
                self.url_anchor = self.url_text.len();
                self.omni.inline = Some(full);
            }
        }
        let t = Typed {
            // Com o que foi completado, o texto do campo não é o digitado.
            text: match self.omni.inline {
                Some(_) => &typed,
                None => &self.url_text,
            },
            scope: scope.as_ref(),
            literal: self.url_ed.literal,
            inline: self.omni.inline.as_deref(),
            pasted: self.url_ed.pasted,
        };
        let old = omnibox::still_fit(&old, &typed);
        let rows = self.omni_rows(&t, &known, &old);
        self.omni.items = rows.items;
        self.omni.offer = rows.offer;
        self.omni.remote = if rows.ask { old } else { Vec::new() };
        self.suggest_for_bar(rows.ask.then_some(&typed));
    }

    /// As sugestões do buscador chegaram: entram no fim, sem mexer na linha
    /// em que a pessoa está.
    pub(super) fn omni_late(&mut self, pages: Vec<Page>) {
        let mine = |s: &Suggestion| s.source != Source::Remote;
        let head = self.omni.items.iter().take_while(|s| mine(s)).count();
        if !self.url_focus || self.omni.sel.is_some_and(|i| i >= head) {
            return;
        }
        self.omni.items.truncate(head);
        let rows = pages.iter().map(|(u, t)| omnibox::remote_row(u, t));
        self.omni.items.extend(rows);
        self.omni.remote = pages;
        self.redraw();
    }

    /// O texto vira busca (e não endereço)?
    pub(super) fn is_search(&self, text: &str) -> bool {
        let t = text.trim();
        !t.is_empty() && self.resolve_typed(t) == self.cfg.s.search_url(t)
    }

    /// Sai da barra e faz o que a linha escolhida (ou o Enter) manda;
    /// `new_tab` deixa a página atual onde está.
    pub(super) fn url_go(&mut self, sel: Option<usize>, new_tab: bool) {
        if let Some(b) = sel.and_then(|i| i.checked_sub(self.omni.items.len())) {
            self.suggest_choose(b == 0);
            return self.update_autocomplete(false);
        }
        // Sem linha escolhida vale o que foi completado ou a primeira.
        let inline = self.omni.inline.clone().filter(|_| sel.is_none());
        let row = sel.unwrap_or(0);
        let pick = self.omni.items.get(row).filter(|_| inline.is_none());
        match pick.cloned() {
            Some(s) if s.source == Source::Calc => {
                rush_sys::clipboard_set(&s.url);
                self.omni.copied = true;
            }
            Some(s) if s.source == Source::Scope => {
                let list = &self.cfg.s.search.keywords;
                if let Some(scope) = keyword::find(&s.url, list) {
                    self.scope_enter(scope, String::new());
                }
            }
            Some(s) => match s.source {
                Source::Tab(id) => {
                    self.url_leave();
                    self.sync_url_text();
                    self.redraw();
                    self.go_to_tab(id);
                }
                _ => self.url_open(s.url, new_tab),
            },
            // `@historico` sem nada achado: não vira uma busca na web.
            None if inline.is_none() && self.url_ed.scope.is_some() => {}
            None => {
                let url = inline.unwrap_or_else(|| self.resolve_typed(&self.url_text));
                self.url_open(url, new_tab);
            }
        }
    }

    fn url_leave(&mut self) {
        self.url_focus = false;
        self.url_drag = false;
        self.omni.clear();
    }

    /// Sai da barra e abre `url`.
    pub(super) fn url_open(&mut self, url: String, new_tab: bool) {
        self.url_leave();
        if new_tab {
            self.sync_url_text();
            self.new_tab(&url, false);
        } else {
            self.navigate(url);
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

    /// Anda uma linha na lista, dando a volta. `false`: não há lista.
    pub(super) fn omni_move(&mut self, down: bool) -> bool {
        let n = self.omni.items.len() + if self.omni.offer { 2 } else { 0 };
        if n == 0 {
            return false;
        }
        self.omni.sel = Some(match (self.omni.sel, down) {
            // A primeira já vale sem escolher; num atalho local, escolhe-a.
            (sel, true) => (sel.unwrap_or(0) + 1) % n,
            (sel, false) => (sel.unwrap_or(0) + n - 1) % n,
        });
        true
    }

    /// Tira do histórico a linha `i` (só as que vieram dele).
    pub(super) fn omni_forget(&mut self, i: usize) -> bool {
        let Some(s) = self.omni.items.get(i) else {
            return false;
        };
        if s.source != Source::History {
            return false;
        }
        suggest::forget(&s.url);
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
        let button = self.offer_buttons(r).iter().position(|b| b.contains(x, y));
        let sel = match button {
            Some(b) => Some(self.omni.items.len() + b),
            None => self.omni_row_at(y, r),
        };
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
        self.omni_hover(x, y, r);
        let Some(i) = self.omni.sel else {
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
        let offer = if self.omni.offer { OFFER } else { 0.0 };
        let h = self.omni.items.len() as f32 * ROW + 8.0 + offer;
        let w = g.url.w.max(440.0).min(lw - 16.0);
        Some(self.fit_panel(Rect::new(g.url.x, g.url.bottom() + 4.0, w, h)))
    }

    /// "Ativar" e "Agora não", com a lista em `r`.
    fn offer_buttons(&self, r: Rect) -> Vec<Rect> {
        if !self.omni.offer {
            return Vec::new();
        }
        let y = r.bottom() - 38.0;
        let no = Rect::new(r.right() - 110.0, y, 98.0, 28.0);
        vec![Rect::new(no.x - 88.0, y, 80.0, 28.0), no]
    }

    fn paint_suggest_offer(&self, p: &mut Painter, r: Rect) {
        let th = self.cfg.theme;
        let top = r.bottom() - OFFER;
        p.rect(Rect::new(r.x + 12.0, top, r.w - 24.0, 1.0), th.outline);
        let engine = self.cfg.s.search_name();
        let (tf, uf) = (FontSpec::new(12.5), FontSpec::new(11.0));
        let w = r.w - 26.0;
        let ask = format!("Mostrar sugestões do {engine} enquanto você digita?");
        let why = format!("O que for digitado na barra vai para o {engine}, sem cookies.");
        let ask = p.ellipsize(&ask, tf, w);
        p.text(r.x + 13.0, top + 20.0, &ask, tf, th.text);
        let why = p.ellipsize(&why, uf, w);
        p.text(r.x + 13.0, top + 37.0, &why, uf, th.dim);
        let labels = ["Ativar", "Agora não"];
        for (i, (b, label)) in self.offer_buttons(r).into_iter().zip(labels).enumerate() {
            if self.omni.sel == Some(self.omni.items.len() + i) {
                let ring = Rect::new(b.x - 2.0, b.y - 2.0, b.w + 4.0, b.h + 4.0);
                p.rrect(ring, 10.0, th.text);
                p.rrect(b, 8.0, th.popup);
            }
            let (bg, fg) = match i {
                0 => (th.accent, th.on_accent),
                _ => (th.active, th.text),
            };
            p.rrect(b, 8.0, bg);
            let tw = p.measure(label, tf);
            p.text_in(b, b.x + (b.w - tw) / 2.0, label, tf, fg);
        }
    }

    // ------------------------------------------------- atalho de busca

    /// Largura da ficha do atalho escolhido.
    fn scope_width(&self, scope: &Scope) -> f32 {
        let g = self.geom();
        let w = self.fonts.advance(scope.name(), &g.m.font(12.0).bold());
        (w + 18.0).min(g.url.w * 0.5)
    }

    /// Onde o texto do campo começa.
    pub(super) fn url_lead(&self) -> f32 {
        let scope = self.url_ed.scope.as_ref().filter(|_| self.url_focus);
        scope.map_or(12.0, |s| 6.0 + self.scope_width(s) + 8.0)
    }

    /// O que o campo vazio convida a escrever.
    pub(super) fn url_hint(&self) -> String {
        match &self.url_ed.scope {
            Some(s) => s.invite(),
            None => "Pesquise ou digite um endereço".into(),
        }
    }

    pub(super) fn paint_scope(&self, p: &mut Painter, url: Rect) {
        let Some(s) = &self.url_ed.scope else { return };
        let th = self.cfg.theme;
        let f = self.geom().m.font(12.0).bold();
        let h = (url.h - 12.0).min(26.0);
        let y = url.y + (url.h - h) / 2.0;
        let chip = Rect::new(url.x + 6.0, y, self.scope_width(s), h);
        p.rrect(chip, 7.0, th.accent);
        let name = p.ellipsize(s.name(), f, chip.w - 16.0);
        p.text_in(chip, chip.x + 9.0, &name, f, th.on_accent);
    }

    /// O estado da barra, para o roteiro (`script.rs`).
    pub(super) fn dump_omnibox(&self) {
        let sel = self.url_sel_range();
        let scope = self.url_ed.scope.as_ref().map(Scope::name);
        eprintln!(
            "  barra «{}» cursor={} seleção={sel:?} atalho={scope:?} linha={:?} pergunta={}",
            self.url_text, self.url_cursor, self.omni.sel, self.omni.offer
        );
        for s in &self.omni.items {
            eprintln!("    {} «{}» {}", s.source.name(), s.title, s.url);
        }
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
                Source::Remote | Source::Calc => Icon::Search,
                Source::Scope => scope_icon(&s.url),
            };
            let at = Rect::new(row.x + 9.0, row.y + row.h / 2.0 - 8.0, 16.0, 16.0);
            let color = if on { th.text } else { th.dim };
            if s.source == Source::Calc {
                let f = FontSpec::new(17.0).bold();
                let w = p.measure("=", f);
                p.text_in(at, at.x + (at.w - w) / 2.0, "=", f, th.accent);
            } else {
                icons::draw(p, icon, at, color, &icons::IconState::IDLE, now);
            }
            let x = row.x + 34.0;
            let mut right = row.right() - 10.0;
            let label = match s.source {
                Source::Tab(_) => "Ir para a aba",
                Source::Calc if self.omni.copied && on => "Copiado",
                Source::Calc if on => "Enter copia",
                Source::Scope => "Tab",
                _ => "",
            };
            if !label.is_empty() {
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
            let url = match s.source {
                Source::Calc => s.note.clone(),
                Source::Scope => format!("Digite {} e um espaço", s.url),
                _ => self.readable(&s.url),
            };
            // Um endereço digitado é uma linha só, sem título.
            let single = matches!(s.source, Source::Search | Source::Typed | Source::Remote);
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
        if self.omni.offer {
            self.paint_suggest_offer(p, r);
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
    pub(super) fn readable(&self, url: &str) -> String {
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
